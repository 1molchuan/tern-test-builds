//! Tier 1 instant in-process Rust completion engine.
//!
//! Produces [`stencil_term::completion::Request`] candidates directly from the
//! command line and pane environment with zero shell hooks:
//! - Command position: aliases, functions, dialect builtins, and `PATH`
//!   executables (or path-qualified executables & directories).
//! - Environment variables: `$VAR`, `${VAR`, `$env:VAR`, `$env.VAR`.
//! - `tern` CLI: in-process completion via [`crate::completion`], recursively
//!   handling `:files`, `:dirs`, and `:line N`.
//! - `git`: subcommands, fast zero-subprocess ref reads from `.git/refs`,
//!   `packed-refs`, and `config` (local branches, remote branches, tags,
//!   remotes), plus changed worktree files for `add`/`restore`/`diff`.
//! - Default argument position: directories only for `cd`/`pushd`/`rmdir`,
//!   otherwise naturally sorted files, directories, symlinks, and executables.
//!
//! For external CLIs without specialized Tier 1 completions (e.g. `kubectl`,
//! `cargo`, `docker`, `gh`), [`CompletionResult::needs_shell_fallback`] is set
//! to `true` so the caller can also issue a non-blocking Tier 2 shell-bridge
//! query.

#[cfg(native)]
use std::collections::BTreeSet;
use std::{
	collections::BTreeMap,
	path::{Path, PathBuf},
};

use stencil_files::sort::natural_cmp;
use stencil_hash::HashSet;
use stencil_term::completion::{Group, Item, ItemKind, Request};
#[cfg(native)]
use stencil_vcs::{FileStatus, git::GitRepo, types::GitRepoInfo};

/// Maximum number of candidates returned in a single [`Request`].
const MAX_ITEMS: usize = 2000;

/// Maximum recursion depth for `:line N` nested command completions.
const MAX_RECURSION_DEPTH: usize = 4;

/// Maximum loose ref entries scanned per ref namespace.
#[cfg(native)]
const MAX_GIT_REFS: usize = 4000;

/// Maximum directory recursion depth when walking `.git/refs`.
#[cfg(native)]
const MAX_GIT_REF_DEPTH: usize = 8;

/// Shell environment snapshot used by Tier 1 completion.
#[derive(Clone, Copy, Debug)]
pub struct Context<'a> {
	/// Current working directory of the pane.
	pub cwd:       &'a Path,
	/// Shell dialect (`"zsh"`, `"bash"`, `"fish"`, `"pwsh"`, `"nu"`, `"xonsh"`).
	pub dialect:   &'a str,
	/// `PATH` variable value for scanning executables; `None` skips `PATH`.
	pub path_env:  Option<&'a str>,
	/// Known environment variable names.
	pub env_keys:  &'a [String],
	/// Shell aliases (`name -> expansion`).
	pub aliases:   &'a BTreeMap<String, String>,
	/// Shell functions (`name -> signature/description`).
	pub functions: &'a BTreeMap<String, String>,
}

/// Output of Tier 1 in-process completion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionResult {
	/// Byte offset in `line` of the start of the word being completed.
	pub word_start:           usize,
	/// The word being completed, unquoted.
	pub prefix:               String,
	/// Candidates formatted for Tern's completion UI.
	pub request:              Request,
	/// `true` when completing arguments of an external CLI that Tier 1 does
	/// not specialize, signaling the caller to also issue a non-blocking
	/// Tier 2 shell-bridge query.
	pub needs_shell_fallback: bool,
}

/// Computes instant Tier 1 completions for `line` at byte offset `cursor`.
#[must_use]
pub fn complete(id: u64, line: &str, cursor: usize, ctx: &Context<'_>) -> CompletionResult {
	complete_with_tern(id, line, cursor, ctx, &default_tern_completer)
}

/// Computes Tier 1 completions using a custom `tern_completer` callback for
/// `tern` CLI lines (returning `GROUP\tWORD\tDESCRIPTION` lines and optional
/// `:files` / `:dirs` / `:line N` directives).
#[must_use]
pub fn complete_with_tern(
	id: u64,
	line: &str,
	cursor: usize,
	ctx: &Context<'_>,
	tern_completer: &dyn Fn(&[String]) -> String,
) -> CompletionResult {
	let cursor = line.floor_char_boundary(cursor.min(line.len()));
	let split = split_line(&line[..cursor], cursor);
	let mut state = CompleteState { id, line, cursor, ctx, tern_completer };
	complete_tokens(
		&mut state,
		&split.preceding,
		split.word_start,
		split.prefix,
		split.single_quoted,
		0,
	)
}

/// Shared immutable parameters carried through recursive completion calls.
struct CompleteState<'a> {
	id:             u64,
	line:           &'a str,
	cursor:         usize,
	ctx:            &'a Context<'a>,
	tern_completer: &'a dyn Fn(&[String]) -> String,
}

/// Calls `crate::completion` in-process on desktop targets.
#[cfg(desktop)]
fn default_tern_completer(words: &[String]) -> String {
	crate::completion::complete_words(words)
}

/// Non-desktop fallback when `crate::completion` is unavailable.
#[cfg(not(desktop))]
const fn default_tern_completer(_words: &[String]) -> String {
	String::new()
}

/// One completed token before the word under the cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Token {
	text:          String,
	single_quoted: bool,
	quoted:        bool,
	is_redir:      bool,
}

/// Result of splitting `line[..cursor]` into the active command's preceding
/// tokens and the current word being completed.
#[derive(Debug)]
struct SplitLine {
	preceding:     Vec<Token>,
	word_start:    usize,
	prefix:        String,
	single_quoted: bool,
}

/// Splits `before` (`line[..cursor]`) into the tokens of the active simple
/// command (resetting at unquoted `|`, `||`, `|&`, `&&`, `;`, `&`) and the
/// current word under `cursor`.
fn split_line(before: &str, cursor: usize) -> SplitLine {
	let mut tokens: Vec<Token> = Vec::new();
	let mut cur_text = String::new();
	let mut cur_start: Option<usize> = None;
	let mut cur_quoted = false;
	let mut cur_single_quoted = false;
	let mut in_single = false;
	let mut in_double = false;

	let mut chars = before.char_indices().peekable();
	while let Some((idx, ch)) = chars.next() {
		if in_single {
			if ch == '\'' {
				in_single = false;
			} else {
				cur_text.push(ch);
			}
			continue;
		}
		if in_double {
			if ch == '\\' {
				if let Some(&(_, next)) = chars.peek()
					&& matches!(next, '"' | '\\' | '$' | '`')
				{
					chars.next();
					cur_text.push(next);
				} else {
					cur_text.push('\\');
				}
			} else if ch == '"' {
				in_double = false;
			} else {
				cur_text.push(ch);
			}
			continue;
		}

		match ch {
			'\\' => {
				cur_start.get_or_insert(idx);
				if let Some((_, next)) = chars.next() {
					cur_text.push(next);
				}
			},
			'\'' => {
				cur_start.get_or_insert(idx);
				in_single = true;
				cur_quoted = true;
				cur_single_quoted = true;
			},
			'"' => {
				cur_start.get_or_insert(idx);
				in_double = true;
				cur_quoted = true;
			},
			c if c.is_whitespace() => {
				flush_token(
					&mut tokens,
					&mut cur_text,
					&mut cur_start,
					&mut cur_quoted,
					&mut cur_single_quoted,
				);
			},
			';' => {
				flush_token(
					&mut tokens,
					&mut cur_text,
					&mut cur_start,
					&mut cur_quoted,
					&mut cur_single_quoted,
				);
				tokens.clear();
			},
			'|' => {
				flush_token(
					&mut tokens,
					&mut cur_text,
					&mut cur_start,
					&mut cur_quoted,
					&mut cur_single_quoted,
				);
				if let Some(&(_, next)) = chars.peek()
					&& matches!(next, '|' | '&')
				{
					chars.next();
				}
				tokens.clear();
			},
			'&' => {
				flush_token(
					&mut tokens,
					&mut cur_text,
					&mut cur_start,
					&mut cur_quoted,
					&mut cur_single_quoted,
				);
				if let Some(&(_, '>')) = chars.peek() {
					chars.next();
					if let Some(&(_, '>')) = chars.peek() {
						chars.next();
					}
					tokens.push(Token {
						text:          String::from("&>"),
						single_quoted: false,
						quoted:        false,
						is_redir:      true,
					});
				} else {
					if let Some(&(_, '&')) = chars.peek() {
						chars.next();
					}
					tokens.clear();
				}
			},
			'<' | '>' => {
				let fd_prefix =
					!cur_quoted && !cur_text.is_empty() && cur_text.bytes().all(|b| b.is_ascii_digit());
				if fd_prefix {
					cur_text.clear();
					cur_start = None;
					cur_quoted = false;
					cur_single_quoted = false;
				} else {
					flush_token(
						&mut tokens,
						&mut cur_text,
						&mut cur_start,
						&mut cur_quoted,
						&mut cur_single_quoted,
					);
				}
				if let Some(&(_, next)) = chars.peek()
					&& (next == ch || next == '&' || (ch == '<' && next == '>'))
				{
					chars.next();
				}
				tokens.push(Token {
					text:          ch.to_string(),
					single_quoted: false,
					quoted:        false,
					is_redir:      true,
				});
			},
			_ => {
				cur_start.get_or_insert(idx);
				cur_text.push(ch);
			},
		}
	}

	if let Some(word_start) = cur_start {
		SplitLine {
			preceding: tokens,
			word_start,
			prefix: cur_text,
			single_quoted: cur_single_quoted,
		}
	} else {
		SplitLine {
			preceding:     tokens,
			word_start:    cursor,
			prefix:        String::new(),
			single_quoted: false,
		}
	}
}

/// Pushes the active token buffer into `tokens` if non-empty.
fn flush_token(
	tokens: &mut Vec<Token>,
	cur_text: &mut String,
	cur_start: &mut Option<usize>,
	cur_quoted: &mut bool,
	cur_single_quoted: &mut bool,
) {
	if cur_start.take().is_some() {
		tokens.push(Token {
			text:          std::mem::take(cur_text),
			single_quoted: *cur_single_quoted,
			quoted:        *cur_quoted,
			is_redir:      false,
		});
		*cur_quoted = false;
		*cur_single_quoted = false;
	}
}

/// What syntactic role the current word occupies in the active command.
enum Role<'a> {
	/// Target path of an I/O redirection (`>`, `>>`, `<`, `2>`, `&>`).
	RedirTarget,
	/// Command position (first word or after
	/// `sudo`/`env`/`command`/assignments).
	Command,
	/// Argument to `command`, with `args` being the preceding completed args.
	Arg { command: &'a str, args: &'a [Token] },
}

/// Determines the syntactic role of the current word from `preceding`.
fn classify_role<'a>(preceding: &'a [Token], prefix: &str) -> Role<'a> {
	if preceding.last().is_some_and(|t| t.is_redir) {
		return Role::RedirTarget;
	}

	let mut i = 0;
	while i < preceding.len() {
		let tok = &preceding[i];
		if tok.is_redir {
			// Skip redirection operator and its target word.
			i += 2;
			continue;
		}
		if !tok.quoted && is_env_assignment(&tok.text) {
			i += 1;
			continue;
		}
		match tok.text.as_str() {
			"sudo" | "doas" => {
				let wrapper_idx = i;
				i += 1;
				while i < preceding.len() {
					let arg = &preceding[i];
					if arg.is_redir {
						i += 2;
						continue;
					}
					if !arg.quoted && is_env_assignment(&arg.text) {
						i += 1;
						continue;
					}
					if arg.text == "--" {
						i += 1;
						break;
					}
					if matches!(
						arg.text.as_str(),
						"-u" | "-g" | "-C" | "-h" | "-p" | "-r" | "-t" | "-T" | "-U"
					) {
						if i + 1 >= preceding.len() {
							// Completing the flag's own value (e.g. `sudo -u <Tab>`).
							return Role::Arg {
								command: &preceding[wrapper_idx].text,
								args:    &preceding[wrapper_idx + 1..],
							};
						}
						i += 2;
						continue;
					}
					if arg.text.starts_with('-') {
						i += 1;
						continue;
					}
					break;
				}
				if i == preceding.len() && prefix.starts_with('-') {
					return Role::Arg {
						command: &preceding[wrapper_idx].text,
						args:    &preceding[wrapper_idx + 1..],
					};
				}
			},
			"env" => {
				let wrapper_idx = i;
				i += 1;
				while i < preceding.len() {
					let arg = &preceding[i];
					if arg.is_redir {
						i += 2;
						continue;
					}
					if !arg.quoted && is_env_assignment(&arg.text) {
						i += 1;
						continue;
					}
					if arg.text == "--" {
						i += 1;
						break;
					}
					if matches!(arg.text.as_str(), "-u" | "-C" | "-S" | "-P") {
						if i + 1 >= preceding.len() {
							return Role::Arg { command: "env", args: &preceding[wrapper_idx + 1..] };
						}
						i += 2;
						continue;
					}
					if arg.text.starts_with('-') {
						i += 1;
						continue;
					}
					break;
				}
				if i == preceding.len() && prefix.starts_with('-') {
					return Role::Arg { command: "env", args: &preceding[wrapper_idx + 1..] };
				}
			},
			"command" | "builtin" | "exec" | "nohup" | "time" => {
				let wrapper_idx = i;
				i += 1;
				while i < preceding.len() {
					let arg = &preceding[i];
					if arg.is_redir {
						i += 2;
						continue;
					}
					if arg.text == "--" {
						i += 1;
						break;
					}
					if arg.text.starts_with('-') {
						i += 1;
						continue;
					}
					break;
				}
				if i == preceding.len() && prefix.starts_with('-') {
					return Role::Arg {
						command: &preceding[wrapper_idx].text,
						args:    &preceding[wrapper_idx + 1..],
					};
				}
			},
			_ => {
				return Role::Arg { command: &tok.text, args: &preceding[i + 1..] };
			},
		}
	}
	Role::Command
}

/// Core completion dispatcher over parsed command tokens.
fn complete_tokens(
	state: &mut CompleteState<'_>,
	preceding: &[Token],
	mut word_start: usize,
	mut prefix: String,
	single_quoted: bool,
	depth: usize,
) -> CompletionResult {
	let role = classify_role(preceding, &prefix);

	// `VAR=value` in command position completes the value portion.
	if matches!(role, Role::Command)
		&& !single_quoted
		&& let Some((lhs, rhs)) = prefix.split_once('=')
		&& is_env_ident(lhs)
	{
		let raw_word = &state.line[word_start..state.cursor];
		if raw_word
			.strip_prefix(lhs)
			.is_some_and(|rest| rest.starts_with('='))
		{
			word_start += lhs.len() + 1;
		}
		let rhs_owned = rhs.to_owned();
		if let Some(env_result) = try_complete_env(state, word_start, &rhs_owned) {
			return env_result;
		}
		return complete_paths_result(state, word_start, rhs_owned, PathMode::All, false);
	}

	// Environment variable reference (`$VAR`, `${VAR`, `$env:VAR`, `$env.VAR`).
	if !single_quoted && let Some(env_result) = try_complete_env(state, word_start, &prefix) {
		return env_result;
	}

	match role {
		Role::RedirTarget => complete_paths_result(state, word_start, prefix, PathMode::All, false),
		Role::Command => {
			if has_path_separator(&prefix) {
				complete_paths_result(state, word_start, prefix, PathMode::ExecAndDirs, false)
			} else {
				complete_command_names(state, word_start, prefix)
			}
		},
		Role::Arg { command, args } => {
			let base = command_basename(command);
			let clean_args: Vec<String> = strip_redirs(args);
			if base == "tern" {
				return complete_tern(state, &clean_args, word_start, prefix, single_quoted, depth);
			}
			if base == "git" {
				return complete_git(state, &clean_args, word_start, prefix);
			}
			if matches!(base, "cd" | "pushd" | "rmdir") {
				return complete_paths_result(state, word_start, prefix, PathMode::DirsOnly, false);
			}
			let fallback = !is_tier1_sufficient_command(base);
			// Ensure prefix is moved cleanly.
			let prefix = std::mem::take(&mut prefix);
			complete_paths_result(state, word_start, prefix, PathMode::All, fallback)
		},
	}
}

/// Whether `base` is an external/builtin command handled completely by Tier 1
/// without needing a Tier 2 shell-bridge fallback.
fn is_tier1_sufficient_command(base: &str) -> bool {
	matches!(
		base,
		"cd" | "pushd" | "ls" | "cat" | "rm" | "cp" | "mv" | "mkdir" | "rmdir" | "tern" | "git"
	)
}

/// Filters out redirection operators and their targets from `args`.
fn strip_redirs(args: &[Token]) -> Vec<String> {
	let mut out = Vec::with_capacity(args.len());
	let mut i = 0;
	while i < args.len() {
		if args[i].is_redir {
			i += 2;
			continue;
		}
		out.push(args[i].text.clone());
		i += 1;
	}
	out
}

/// Extracts the base command name (stripping leading path and `.exe` suffix on
/// Windows).
fn command_basename(cmd: &str) -> &str {
	let name = cmd.rsplit(['/', '\\']).next().unwrap_or(cmd);
	#[cfg(windows)]
	let name = name
		.strip_suffix(".exe")
		.or_else(|| name.strip_suffix(".EXE"))
		.unwrap_or(name);
	name
}

/// Whether `word` is a valid shell identifier (`[A-Za-z_][A-Za-z0-9_]*`).
fn is_env_ident(word: &str) -> bool {
	let mut bytes = word.bytes();
	let Some(first) = bytes.next() else {
		return false;
	};
	(first.is_ascii_alphabetic() || first == b'_')
		&& bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Whether `word` is a `VAR=VALUE` shell assignment.
fn is_env_assignment(word: &str) -> bool {
	word
		.split_once('=')
		.is_some_and(|(lhs, _)| is_env_ident(lhs))
}

/// Whether `text` contains a path separator (`/` on all platforms, plus `\` on
/// Windows).
fn has_path_separator(text: &str) -> bool {
	#[cfg(windows)]
	{
		text.contains('/') || text.contains('\\')
	}
	#[cfg(not(windows))]
	{
		text.contains('/')
	}
}

/// Naturally orders two strings (`file2` before `file10`).
fn cmp_natural(a: &str, b: &str) -> std::cmp::Ordering {
	natural_cmp(a.as_bytes(), b.as_bytes())
}

/// Case-insensitive ASCII prefix match.
fn starts_with_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
	haystack
		.get(..needle.len())
		.is_some_and(|head| head.eq_ignore_ascii_case(needle))
}

/// Builds a [`CompletionResult`] with a properly populated [`Request`].
fn build_result(
	state: &CompleteState<'_>,
	word_start: usize,
	prefix: String,
	groups: Vec<Group>,
	items: Vec<Item>,
	more: bool,
	needs_shell_fallback: bool,
) -> CompletionResult {
	CompletionResult {
		word_start,
		request: Request {
			id: state.id,
			prefix: prefix.clone(),
			line: state.line.to_owned(),
			cursor: state.cursor,
			groups,
			items,
			more,
			finds: false,
		},
		prefix,
		needs_shell_fallback,
	}
}

// ---------------------------------------------------------------------------
// Environment variables
// ---------------------------------------------------------------------------

/// Attempts environment variable completion when `prefix` looks like `$VAR`,
/// `${VAR`, `$env:VAR`, or `$env.VAR`.
fn try_complete_env(
	state: &CompleteState<'_>,
	word_start: usize,
	prefix: &str,
) -> Option<CompletionResult> {
	let (sigil, var_prefix, suffix): (&str, &str, Option<&str>) =
		if let Some(rest) = prefix.strip_prefix("$env:") {
			("$env:", rest, None)
		} else if let Some(rest) = prefix.strip_prefix("$env.") {
			("$env.", rest, None)
		} else if let Some(rest) = prefix.strip_prefix("${") {
			if rest.contains('}') {
				return None;
			}
			("${", rest, Some("}"))
		} else {
			let rest = prefix.strip_prefix('$')?;
			("$", rest, None)
		};

	// Reject things like `$(cmd)` or `$HOME/foo` so path/subshell expressions
	// fall through cleanly.
	if !var_prefix
		.bytes()
		.all(|b| b.is_ascii_alphanumeric() || b == b'_')
	{
		return None;
	}

	let case_insensitive = state.ctx.dialect.eq_ignore_ascii_case("pwsh");
	let mut matched: Vec<&str> = state
		.ctx
		.env_keys
		.iter()
		.map(String::as_str)
		.filter(|key| {
			if case_insensitive {
				starts_with_ignore_ascii_case(key, var_prefix)
			} else {
				key.starts_with(var_prefix)
			}
		})
		.collect();

	if matched.is_empty() && !var_prefix.is_empty() && !case_insensitive {
		matched = state
			.ctx
			.env_keys
			.iter()
			.map(String::as_str)
			.filter(|key| starts_with_ignore_ascii_case(key, var_prefix))
			.collect();
	}

	matched.sort_by(|a, b| natural_cmp(a.as_bytes(), b.as_bytes()));
	matched.dedup();

	let more = matched.len() > MAX_ITEMS;
	matched.truncate(MAX_ITEMS);

	let groups = if matched.is_empty() {
		Vec::new()
	} else {
		vec![Group { name: String::from("environment"), sorted: true }]
	};

	let items = matched
		.into_iter()
		.map(|key| Item {
			word:   format!("{sigil}{key}"),
			desc:   None,
			group:  Some(0),
			kind:   ItemKind::Env,
			suffix: suffix.map(str::to_owned),
		})
		.collect();

	Some(build_result(state, word_start, prefix.to_owned(), groups, items, more, false))
}

// ---------------------------------------------------------------------------
// Command position (aliases, functions, builtins, PATH)
// ---------------------------------------------------------------------------

/// Completes aliases, shell functions, dialect builtins, and executables on
/// `PATH`.
fn complete_command_names(
	state: &CompleteState<'_>,
	word_start: usize,
	prefix: String,
) -> CompletionResult {
	let mut groups: Vec<Group> = Vec::new();
	let mut items: Vec<Item> = Vec::new();
	let mut more = false;
	let case_insensitive = state.ctx.dialect.eq_ignore_ascii_case("pwsh");

	let matches_prefix = |name: &str| -> bool {
		if prefix.is_empty() {
			true
		} else if case_insensitive {
			starts_with_ignore_ascii_case(name, &prefix)
		} else {
			name.starts_with(&prefix)
		}
	};

	// 1. Aliases
	let mut alias_items: Vec<Item> = state
		.ctx
		.aliases
		.iter()
		.filter(|(name, _)| matches_prefix(name))
		.map(|(name, body)| Item {
			word:   name.clone(),
			desc:   (!body.is_empty()).then(|| body.clone()),
			group:  None,
			kind:   ItemKind::Alias,
			suffix: None,
		})
		.collect();
	alias_items.sort_by(|a, b| cmp_natural(&a.word, &b.word));
	push_group(&mut groups, &mut items, &mut more, "aliases", true, alias_items);

	// 2. Shell functions
	let mut fn_items: Vec<Item> = state
		.ctx
		.functions
		.iter()
		.filter(|(name, _)| matches_prefix(name))
		.map(|(name, desc)| Item {
			word:   name.clone(),
			desc:   (!desc.is_empty()).then(|| desc.clone()),
			group:  None,
			kind:   ItemKind::Function,
			suffix: None,
		})
		.collect();
	fn_items.sort_by(|a, b| cmp_natural(&a.word, &b.word));
	push_group(&mut groups, &mut items, &mut more, "functions", true, fn_items);

	// 3. Builtins
	let mut builtin_items: Vec<Item> = dialect_builtins(state.ctx.dialect)
		.iter()
		.copied()
		.filter(|name| matches_prefix(name))
		.map(|name| Item {
			word:   name.to_owned(),
			desc:   None,
			group:  None,
			kind:   ItemKind::Builtin,
			suffix: None,
		})
		.collect();
	builtin_items.sort_by(|a, b| cmp_natural(&a.word, &b.word));
	push_group(&mut groups, &mut items, &mut more, "builtins", true, builtin_items);

	// 4. Executables on PATH (deduplicated)
	if let Some(path_env) = state.ctx.path_env
		&& !path_env.is_empty()
	{
		let mut seen: HashSet<String> = HashSet::default();
		let mut cmds: Vec<String> = Vec::new();
		for dir in std::env::split_paths(path_env) {
			let Ok(entries) = std::fs::read_dir(&dir) else {
				continue;
			};
			for entry in entries.flatten() {
				let name = entry.file_name().to_string_lossy().into_owned();
				if name.starts_with('.') && !prefix.starts_with('.') {
					continue;
				}
				if !matches_prefix(&name) {
					continue;
				}
				let path = entry.path();
				let Ok(meta) = std::fs::metadata(&path) else {
					continue;
				};
				if !meta.is_file() || !is_executable(&path, &meta) {
					continue;
				}
				if seen.insert(name.clone()) {
					cmds.push(name);
				}
			}
		}
		cmds.sort_by(|a, b| natural_cmp(a.as_bytes(), b.as_bytes()));
		let cmd_items: Vec<Item> = cmds
			.into_iter()
			.map(|word| Item { word, desc: None, group: None, kind: ItemKind::Command, suffix: None })
			.collect();
		push_group(&mut groups, &mut items, &mut more, "commands", true, cmd_items);
	}

	build_result(state, word_start, prefix, groups, items, more, false)
}

/// Appends `group_items` under a new named [`Group`] while respecting
/// [`MAX_ITEMS`].
fn push_group(
	groups: &mut Vec<Group>,
	items: &mut Vec<Item>,
	more: &mut bool,
	name: &str,
	sorted: bool,
	mut group_items: Vec<Item>,
) {
	if group_items.is_empty() {
		return;
	}
	let remaining = MAX_ITEMS.saturating_sub(items.len());
	if remaining == 0 {
		*more = true;
		return;
	}
	if group_items.len() > remaining {
		group_items.truncate(remaining);
		*more = true;
	}
	let group_idx = groups.len();
	groups.push(Group { name: name.to_owned(), sorted });
	for mut item in group_items {
		item.group = Some(group_idx);
		items.push(item);
	}
}

/// Builtin command names for a shell dialect.
fn dialect_builtins(dialect: &str) -> &'static [&'static str] {
	match dialect {
		"zsh" => ZSH_BUILTINS,
		"fish" => FISH_BUILTINS,
		"pwsh" | "powershell" => PWSH_BUILTINS,
		"nu" | "nushell" => NU_BUILTINS,
		"xonsh" => XONSH_BUILTINS,
		_ => BASH_BUILTINS,
	}
}

const ZSH_BUILTINS: &[&str] = &[
	".",
	":",
	"[",
	"alias",
	"autoload",
	"bg",
	"bindkey",
	"break",
	"builtin",
	"bye",
	"cd",
	"chdir",
	"command",
	"compdef",
	"continue",
	"declare",
	"dirs",
	"disable",
	"disown",
	"echo",
	"emulate",
	"enable",
	"eval",
	"exec",
	"exit",
	"export",
	"false",
	"fc",
	"fg",
	"functions",
	"getopts",
	"hash",
	"history",
	"integer",
	"jobs",
	"kill",
	"let",
	"limit",
	"local",
	"logout",
	"noglob",
	"popd",
	"print",
	"printf",
	"pushd",
	"pwd",
	"read",
	"readonly",
	"rehash",
	"return",
	"set",
	"setopt",
	"shift",
	"source",
	"suspend",
	"test",
	"times",
	"trap",
	"true",
	"type",
	"typeset",
	"ulimit",
	"umask",
	"unalias",
	"unfunction",
	"unhash",
	"unlimit",
	"unset",
	"unsetopt",
	"vared",
	"wait",
	"whence",
	"where",
	"which",
	"zmodload",
	"zparseopts",
	"zstyle",
];

const BASH_BUILTINS: &[&str] = &[
	".",
	":",
	"[",
	"alias",
	"bg",
	"bind",
	"break",
	"builtin",
	"caller",
	"cd",
	"command",
	"compgen",
	"complete",
	"compopt",
	"continue",
	"declare",
	"dirs",
	"disown",
	"echo",
	"enable",
	"eval",
	"exec",
	"exit",
	"export",
	"false",
	"fc",
	"fg",
	"getopts",
	"hash",
	"help",
	"history",
	"jobs",
	"kill",
	"let",
	"local",
	"logout",
	"mapfile",
	"popd",
	"printf",
	"pushd",
	"pwd",
	"read",
	"readarray",
	"readonly",
	"return",
	"set",
	"shift",
	"shopt",
	"source",
	"suspend",
	"test",
	"times",
	"trap",
	"true",
	"type",
	"typeset",
	"ulimit",
	"umask",
	"unalias",
	"unset",
	"wait",
];

const FISH_BUILTINS: &[&str] = &[
	"abbr",
	"alias",
	"and",
	"argparse",
	"begin",
	"bg",
	"bind",
	"block",
	"break",
	"breakpoint",
	"builtin",
	"case",
	"cd",
	"command",
	"commandline",
	"complete",
	"contains",
	"continue",
	"count",
	"dirh",
	"dirs",
	"disown",
	"echo",
	"else",
	"emit",
	"end",
	"eval",
	"exec",
	"exit",
	"false",
	"fg",
	"fish_add_path",
	"for",
	"function",
	"functions",
	"help",
	"history",
	"if",
	"jobs",
	"math",
	"nextd",
	"not",
	"or",
	"path",
	"popd",
	"prevd",
	"printf",
	"pushd",
	"pwd",
	"random",
	"read",
	"realpath",
	"return",
	"set",
	"set_color",
	"source",
	"status",
	"string",
	"suspend",
	"switch",
	"test",
	"time",
	"true",
	"type",
	"ulimit",
	"umask",
	"wait",
	"while",
];

const PWSH_BUILTINS: &[&str] = &[
	"cd",
	"clear",
	"cls",
	"cp",
	"dir",
	"echo",
	"exit",
	"foreach",
	"Get-ChildItem",
	"Get-Command",
	"Get-Content",
	"Get-Help",
	"Get-Item",
	"Get-Location",
	"Get-Process",
	"Get-Service",
	"Get-Variable",
	"history",
	"kill",
	"ls",
	"mkdir",
	"mv",
	"popd",
	"ps",
	"pushd",
	"pwd",
	"Remove-Item",
	"rm",
	"Select-Object",
	"Select-String",
	"Set-Content",
	"Set-Location",
	"Set-Variable",
	"Sort-Object",
	"Where-Object",
	"Write-Host",
	"Write-Output",
];

const NU_BUILTINS: &[&str] = &[
	"alias",
	"cal",
	"cd",
	"char",
	"clear",
	"collect",
	"compact",
	"cp",
	"date",
	"def",
	"describe",
	"do",
	"drop",
	"each",
	"echo",
	"error",
	"exec",
	"exit",
	"export",
	"filter",
	"find",
	"first",
	"flatten",
	"for",
	"format",
	"from",
	"get",
	"glob",
	"group-by",
	"help",
	"hide",
	"history",
	"http",
	"if",
	"insert",
	"into",
	"join",
	"last",
	"length",
	"let",
	"lines",
	"ls",
	"match",
	"math",
	"merge",
	"mkdir",
	"mut",
	"mv",
	"open",
	"par-each",
	"parse",
	"path",
	"plugin",
	"print",
	"ps",
	"pwd",
	"random",
	"reduce",
	"reject",
	"rename",
	"return",
	"reverse",
	"rm",
	"run-external",
	"save",
	"schema",
	"select",
	"seq",
	"skip",
	"sleep",
	"sort",
	"sort-by",
	"source",
	"split",
	"str",
	"sys",
	"table",
	"take",
	"to",
	"touch",
	"try",
	"uniq",
	"update",
	"upsert",
	"use",
	"version",
	"watch",
	"where",
	"which",
	"while",
	"with-env",
	"zip",
];

const XONSH_BUILTINS: &[&str] = &[
	"aliases",
	"and",
	"bg",
	"cd",
	"clear",
	"completer",
	"dirs",
	"disown",
	"echo",
	"exec",
	"exit",
	"fg",
	"history",
	"jobs",
	"popd",
	"pushd",
	"pwd",
	"quit",
	"source",
	"source-bash",
	"source-zsh",
	"timethis",
	"trace",
	"ulimit",
	"umask",
	"which",
	"xonfig",
	"xontrib",
];

// ---------------------------------------------------------------------------
// `tern` CLI completion
// ---------------------------------------------------------------------------

/// Completes arguments of `tern` in-process, handling `:files`, `:dirs`, and
/// `:line N` recursively.
fn complete_tern(
	state: &mut CompleteState<'_>,
	cmd_args: &[String],
	word_start: usize,
	prefix: String,
	single_quoted: bool,
	depth: usize,
) -> CompletionResult {
	let mut tern_words = Vec::with_capacity(cmd_args.len() + 1);
	tern_words.extend_from_slice(cmd_args);
	tern_words.push(prefix.clone());
	let raw = (state.tern_completer)(&tern_words);

	let mut groups: Vec<Group> = Vec::new();
	let mut group_indices: BTreeMap<String, usize> = BTreeMap::new();
	let mut items: Vec<Item> = Vec::new();
	let mut more = false;
	let mut add_files = false;
	let mut add_dirs = false;
	let mut line_from: Option<usize> = None;

	for raw_line in raw.lines() {
		if raw_line == ":files" {
			add_files = true;
			continue;
		}
		if raw_line == ":dirs" {
			add_dirs = true;
			continue;
		}
		if let Some(rest) = raw_line.strip_prefix(":line ") {
			if let Ok(at) = rest.trim().parse::<usize>() {
				line_from = Some(at);
			}
			continue;
		}
		let mut parts = raw_line.splitn(3, '\t');
		let (Some(tag), Some(word)) = (parts.next(), parts.next()) else {
			continue;
		};
		let desc = parts.next().unwrap_or_default();
		if !prefix.is_empty() && !word.starts_with(&prefix) {
			continue;
		}
		if items.len() >= MAX_ITEMS {
			more = true;
			continue;
		}
		let group_idx = *group_indices.entry(tag.to_owned()).or_insert_with(|| {
			let idx = groups.len();
			groups.push(Group { name: tag.to_owned(), sorted: false });
			idx
		});
		items.push(Item {
			word:   word.to_owned(),
			desc:   (!desc.is_empty()).then(|| desc.to_owned()),
			group:  Some(group_idx),
			kind:   tern_group_kind(tag),
			suffix: None,
		});
	}

	// `:line N`: recursively complete the nested command line starting at `N`.
	if let Some(at) = line_from
		&& depth < MAX_RECURSION_DEPTH
		&& at <= cmd_args.len()
	{
		let sub_tokens: Vec<Token> = cmd_args[at..]
			.iter()
			.map(|text| Token {
				text:          text.clone(),
				single_quoted: false,
				quoted:        false,
				is_redir:      false,
			})
			.collect();
		// Guard against self-recursion on `tern <program>` when `at == 0`
		// points back at `tern` itself.
		let self_loop = at == 0
			&& sub_tokens
				.first()
				.is_some_and(|t| command_basename(&t.text) == "tern");
		if !self_loop {
			return complete_tokens(state, &sub_tokens, word_start, prefix, single_quoted, depth + 1);
		}
	}

	if add_files {
		let (path_items, path_more) = collect_paths(state.ctx.cwd, &prefix, PathMode::All);
		push_group(&mut groups, &mut items, &mut more, "files", true, path_items);
		more |= path_more;
	} else if add_dirs {
		let (path_items, path_more) = collect_paths(state.ctx.cwd, &prefix, PathMode::DirsOnly);
		push_group(&mut groups, &mut items, &mut more, "directories", true, path_items);
		more |= path_more;
	}

	build_result(state, word_start, prefix, groups, items, more, false)
}

/// Maps a `tern __complete` group tag to an [`ItemKind`].
fn tern_group_kind(tag: &str) -> ItemKind {
	match tag {
		"commands" => ItemKind::Command,
		"options" => ItemKind::Option,
		"values" => ItemKind::Value,
		"hosts" => ItemKind::Host,
		_ => ItemKind::Other,
	}
}

// ---------------------------------------------------------------------------
// `git` completion
// ---------------------------------------------------------------------------

/// Curated `git` subcommands and short descriptions.
const GIT_SUBCOMMANDS: &[(&str, &str)] = &[
	("add", "Add file contents to the index"),
	("am", "Apply a series of patches from a mailbox"),
	("apply", "Apply a patch to files and/or to the index"),
	("archive", "Create an archive of files from a named tree"),
	("bisect", "Use binary search to find the commit that introduced a bug"),
	("blame", "Show what revision and author last modified each line"),
	("branch", "List, create, or delete branches"),
	("bundle", "Move objects and refs by archive"),
	("checkout", "Switch branches or restore working tree files"),
	("cherry-pick", "Apply the changes introduced by some existing commits"),
	("clean", "Remove untracked files from the working tree"),
	("clone", "Clone a repository into a new directory"),
	("commit", "Record changes to the repository"),
	("config", "Get and set repository or global options"),
	("describe", "Give an object a human readable name based on a ref"),
	("diff", "Show changes between commits, commit and working tree, etc."),
	("fetch", "Download objects and refs from another repository"),
	("format-patch", "Prepare patches for e-mail submission"),
	("gc", "Cleanup unnecessary files and optimize the local repository"),
	("grep", "Print lines matching a pattern"),
	("init", "Create an empty Git repository or reinitialize an existing one"),
	("log", "Show commit logs"),
	("merge", "Join two or more development histories together"),
	("mv", "Move or rename a file, a directory, or a symlink"),
	("notes", "Add or inspect object notes"),
	("pull", "Fetch from and integrate with another repository or branch"),
	("push", "Update remote refs along with associated objects"),
	("rebase", "Reapply commits on top of another base tip"),
	("reflog", "Manage reflog information"),
	("remote", "Manage set of tracked repositories"),
	("reset", "Reset current HEAD to the specified state"),
	("restore", "Restore working tree files"),
	("revert", "Revert some existing commits"),
	("rm", "Remove files from the working tree and from the index"),
	("shortlog", "Summarize git log output"),
	("show", "Show various types of objects"),
	("stash", "Stash the changes in a dirty working directory away"),
	("status", "Show the working tree status"),
	("submodule", "Initialize, update or inspect submodules"),
	("switch", "Switch branches"),
	("tag", "Create, list, delete or verify a tag object"),
	("worktree", "Manage multiple working trees"),
];

/// `git stash` actions.
const GIT_STASH_ACTIONS: &[(&str, &str)] = &[
	("push", "Save local modifications to a new stash entry"),
	("pop", "Remove a single stashed state and apply it"),
	("apply", "Apply a stashed state without removing it"),
	("list", "List stash entries"),
	("show", "Show changes recorded in the stash entry"),
	("drop", "Remove a single stash entry"),
	("clear", "Remove all stash entries"),
	("branch", "Create a new branch from a stash entry"),
];

/// Completes `git` subcommands, branches/tags/remotes, changed files, and
/// common subcommand flags.
fn complete_git(
	state: &CompleteState<'_>,
	cmd_args: &[String],
	word_start: usize,
	prefix: String,
) -> CompletionResult {
	let mut git_cwd = state.ctx.cwd.to_path_buf();
	let mut subcommand: Option<&str> = None;
	let mut sub_args_start = 0;

	// Scan global git flags before the subcommand.
	let mut i = 0;
	while i < cmd_args.len() {
		let arg = cmd_args[i].as_str();
		if arg == "-C" {
			if let Some(dir) = cmd_args.get(i + 1) {
				let path = Path::new(dir);
				git_cwd = if path.is_absolute() {
					path.to_path_buf()
				} else {
					git_cwd.join(path)
				};
				i += 2;
				continue;
			}
			// Completing the path after `-C`.
			return complete_paths_result(state, word_start, prefix, PathMode::DirsOnly, false);
		}
		if matches!(arg, "-c" | "--git-dir" | "--work-tree" | "--namespace") {
			i += 2;
			continue;
		}
		if arg.starts_with('-') {
			i += 1;
			continue;
		}
		subcommand = Some(arg);
		sub_args_start = i + 1;
		break;
	}

	let Some(subcmd) = subcommand else {
		let mut items: Vec<Item> = GIT_SUBCOMMANDS
			.iter()
			.filter(|(name, _)| prefix.is_empty() || name.starts_with(&prefix))
			.map(|(name, desc)| Item {
				word:   (*name).to_owned(),
				desc:   Some((*desc).to_owned()),
				group:  Some(0),
				kind:   ItemKind::Command,
				suffix: None,
			})
			.collect();
		items.sort_by(|a, b| cmp_natural(&a.word, &b.word));
		let groups = if items.is_empty() {
			Vec::new()
		} else {
			vec![Group { name: String::from("git commands"), sorted: true }]
		};
		return build_result(state, word_start, prefix, groups, items, false, false);
	};

	let sub_args = &cmd_args[sub_args_start..];

	// Common flags for popular git subcommands when completing `-...`.
	if prefix.starts_with('-') {
		let flags = git_subcommand_flags(subcmd);
		if !flags.is_empty() {
			let items: Vec<Item> = flags
				.iter()
				.filter(|(flag, _)| flag.starts_with(&prefix))
				.map(|(flag, desc)| Item {
					word:   (*flag).to_owned(),
					desc:   Some((*desc).to_owned()),
					group:  Some(0),
					kind:   ItemKind::Option,
					suffix: None,
				})
				.collect();
			let groups = if items.is_empty() {
				Vec::new()
			} else {
				vec![Group { name: String::from("options"), sorted: false }]
			};
			return build_result(state, word_start, prefix, groups, items, false, false);
		}
	}

	if subcmd == "stash" && sub_args.is_empty() {
		let items: Vec<Item> = GIT_STASH_ACTIONS
			.iter()
			.filter(|(name, _)| prefix.is_empty() || name.starts_with(&prefix))
			.map(|(name, desc)| Item {
				word:   (*name).to_owned(),
				desc:   Some((*desc).to_owned()),
				group:  Some(0),
				kind:   ItemKind::Command,
				suffix: None,
			})
			.collect();
		let groups = if items.is_empty() {
			Vec::new()
		} else {
			vec![Group { name: String::from("stash actions"), sorted: false }]
		};
		return build_result(state, word_start, prefix, groups, items, false, false);
	}

	let mut groups: Vec<Group> = Vec::new();
	let mut items: Vec<Item> = Vec::new();
	let mut more = false;

	#[cfg(native)]
	{
		let wants_refs = matches!(
			subcmd,
			"checkout"
				| "switch"
				| "merge"
				| "rebase"
				| "branch"
				| "diff"
				| "log"
				| "show"
				| "cherry-pick"
				| "push"
				| "pull"
				| "fetch"
				| "reset"
				| "revert"
				| "tag"
		);
		let wants_changed_files = matches!(subcmd, "add" | "restore" | "diff");

		if (wants_refs || wants_changed_files)
			&& let Ok(Some(repo)) = GitRepo::discover(&git_cwd)
		{
			if wants_refs {
				let refs = read_git_refs(repo.info());
				let remotes_first = matches!(subcmd, "push" | "pull" | "fetch");
				let tags_first = subcmd == "tag";

				let filter_set = |set: &BTreeSet<String>, kind: ItemKind| -> Vec<Item> {
					set.iter()
						.filter(|name| prefix.is_empty() || name.starts_with(&prefix))
						.map(|name| Item {
							word: name.clone(),
							desc: None,
							group: None,
							kind,
							suffix: None,
						})
						.collect()
				};

				if remotes_first {
					push_group(
						&mut groups,
						&mut items,
						&mut more,
						"remotes",
						true,
						filter_set(&refs.remotes, ItemKind::Remote),
					);
					push_group(
						&mut groups,
						&mut items,
						&mut more,
						"local branches",
						true,
						filter_set(&refs.branches, ItemKind::Branch),
					);
					push_group(
						&mut groups,
						&mut items,
						&mut more,
						"tags",
						true,
						filter_set(&refs.tags, ItemKind::Tag),
					);
				} else if tags_first {
					push_group(
						&mut groups,
						&mut items,
						&mut more,
						"tags",
						true,
						filter_set(&refs.tags, ItemKind::Tag),
					);
					push_group(
						&mut groups,
						&mut items,
						&mut more,
						"local branches",
						true,
						filter_set(&refs.branches, ItemKind::Branch),
					);
				} else {
					push_group(
						&mut groups,
						&mut items,
						&mut more,
						"local branches",
						true,
						filter_set(&refs.branches, ItemKind::Branch),
					);
					push_group(
						&mut groups,
						&mut items,
						&mut more,
						"remote branches",
						true,
						filter_set(&refs.remote_branches, ItemKind::Branch),
					);
					push_group(
						&mut groups,
						&mut items,
						&mut more,
						"tags",
						true,
						filter_set(&refs.tags, ItemKind::Tag),
					);
					push_group(
						&mut groups,
						&mut items,
						&mut more,
						"remotes",
						true,
						filter_set(&refs.remotes, ItemKind::Remote),
					);
				}
			}

			if wants_changed_files {
				let changed = read_git_changed_files(&repo, &git_cwd, subcmd, &prefix);
				let changed_words: HashSet<String> =
					changed.iter().map(|item| item.word.clone()).collect();
				push_group(&mut groups, &mut items, &mut more, "changed files", true, changed);

				let (mut path_items, path_more) = collect_paths(&git_cwd, &prefix, PathMode::All);
				path_items.retain(|item| !changed_words.contains(&item.word));
				push_group(&mut groups, &mut items, &mut more, "files", true, path_items);
				more |= path_more;
				return build_result(state, word_start, prefix, groups, items, more, false);
			}
		}

		if wants_refs && !wants_changed_files {
			// Also include filesystem paths when the user typed a path separator
			// or after `--`.
			let after_dashes = sub_args.iter().any(|a| a == "--");
			if after_dashes || has_path_separator(&prefix) {
				let (path_items, path_more) = collect_paths(&git_cwd, &prefix, PathMode::All);
				push_group(&mut groups, &mut items, &mut more, "files", true, path_items);
				more |= path_more;
			}
			return build_result(state, word_start, prefix, groups, items, more, false);
		}
	}

	// Default for other git subcommands (`status`, `mv`, `rm`, `blame`, etc.)
	// or when outside a git repo: normal filesystem completion.
	let (path_items, path_more) = collect_paths(&git_cwd, &prefix, PathMode::All);
	push_group(&mut groups, &mut items, &mut more, "files", true, path_items);
	more |= path_more;
	build_result(state, word_start, prefix, groups, items, more, false)
}

/// Common flags for popular git subcommands.
fn git_subcommand_flags(subcmd: &str) -> &'static [(&'static str, &'static str)] {
	match subcmd {
		"add" => &[
			("-p", "Interactively choose hunks to stage"),
			("-A", "Stage all changes in the working tree"),
			("-u", "Stage modified and deleted tracked files"),
			("--force", "Allow adding otherwise ignored files"),
		],
		"branch" => &[
			("-a", "List both remote-tracking and local branches"),
			("-r", "List remote-tracking branches"),
			("-d", "Delete a merged branch"),
			("-D", "Force delete a branch"),
			("-m", "Move or rename a branch"),
		],
		"checkout" => &[
			("-b", "Create and switch to a new branch"),
			("-B", "Create or reset a branch and switch to it"),
			("--track", "Set up upstream tracking configuration"),
			("--detach", "Detach HEAD at named commit"),
		],
		"commit" => &[
			("-m", "Use the given message as the commit message"),
			("-a", "Automatically stage modified and deleted files"),
			("--amend", "Amend the previous commit"),
			("--no-edit", "Use the selected commit message without editing"),
			("--no-verify", "Bypass pre-commit and commit-msg hooks"),
		],
		"diff" => &[
			("--staged", "Show changes staged for the next commit"),
			("--cached", "Show changes staged for the next commit"),
			("--stat", "Generate a diffstat"),
			("--name-only", "Show only names of changed files"),
			("--name-status", "Show names and status of changed files"),
		],
		"log" => &[
			("--oneline", "Show each commit on a single line"),
			("--graph", "Draw a text-based graphical commit history"),
			("--stat", "Show diffstat for each commit"),
			("-n", "Limit the number of commits to output"),
			("--all", "Pretend all refs are listed on the command line"),
		],
		"pull" => &[
			("--rebase", "Rebase the current branch on top of upstream"),
			("--ff-only", "Refuse to merge unless fast-forward is possible"),
			("--autostash", "Automatically stash before and pop after"),
		],
		"push" => &[
			("-u", "Set upstream tracking reference"),
			("--set-upstream", "Set upstream tracking reference"),
			("--force-with-lease", "Force push only if remote matches expected ref"),
			("--tags", "Push all refs under refs/tags"),
			("--delete", "Delete listed refs from the remote"),
		],
		"rebase" => &[
			("-i", "Interactive rebase"),
			("--interactive", "Interactive rebase"),
			("--onto", "Starting point at which to create the new commits"),
			("--continue", "Continue the rebase after resolving conflicts"),
			("--abort", "Abort the rebase and restore original branch"),
		],
		"reset" => &[
			("--soft", "Reset HEAD without changing index or working tree"),
			("--mixed", "Reset HEAD and index without changing working tree"),
			("--hard", "Reset HEAD, index, and working tree"),
		],
		"restore" => &[
			("--staged", "Restore the index (unstage)"),
			("--worktree", "Restore the working tree"),
			("--source", "Restore files from a specific tree"),
		],
		"switch" => &[
			("-c", "Create and switch to a new branch"),
			("-C", "Create or reset a branch and switch to it"),
			("--detach", "Switch to a commit for inspection"),
		],
		_ => &[],
	}
}

/// Refs read directly from `.git/refs`, `packed-refs`, and `config` without
/// spawning `git`.
#[cfg(native)]
#[derive(Default)]
struct GitRefs {
	branches:        BTreeSet<String>,
	remote_branches: BTreeSet<String>,
	tags:            BTreeSet<String>,
	remotes:         BTreeSet<String>,
}

/// Reads local branches, remote branches, tags, and remotes directly from
/// `info.common_dir` (zero subprocesses).
#[cfg(native)]
fn read_git_refs(info: &GitRepoInfo) -> GitRefs {
	let mut refs = GitRefs::default();
	let common = &info.common_dir;

	let mut head_names = Vec::new();
	walk_loose_refs(&common.join("refs/heads"), "", 0, &mut head_names);
	refs.branches.extend(head_names);

	let mut tag_names = Vec::new();
	walk_loose_refs(&common.join("refs/tags"), "", 0, &mut tag_names);
	refs.tags.extend(tag_names);

	let mut remote_names = Vec::new();
	walk_loose_refs(&common.join("refs/remotes"), "", 0, &mut remote_names);
	for name in remote_names {
		if let Some((remote, branch)) = name.split_once('/') {
			refs.remotes.insert(remote.to_owned());
			if branch != "HEAD" {
				refs.remote_branches.insert(name);
			}
		}
	}

	if let Ok(packed) = std::fs::read_to_string(common.join("packed-refs")) {
		for line in packed.lines() {
			let line = line.trim();
			if line.is_empty() || line.starts_with(['#', '^']) {
				continue;
			}
			let Some((_, ref_name)) = line.split_once(' ') else {
				continue;
			};
			if let Some(branch) = ref_name.strip_prefix("refs/heads/") {
				refs.branches.insert(branch.to_owned());
			} else if let Some(tag) = ref_name.strip_prefix("refs/tags/") {
				refs.tags.insert(tag.to_owned());
			} else if let Some(rest) = ref_name.strip_prefix("refs/remotes/")
				&& let Some((remote, branch)) = rest.split_once('/')
			{
				refs.remotes.insert(remote.to_owned());
				if branch != "HEAD" {
					refs.remote_branches.insert(rest.to_owned());
				}
			}
		}
	}

	if let Ok(config) = std::fs::read_to_string(common.join("config")) {
		for line in config.lines() {
			let trimmed = line.trim();
			if let Some(rest) = trimmed.strip_prefix("[remote \"")
				&& let Some(name) = rest.strip_suffix("\"]")
				&& !name.is_empty()
			{
				refs.remotes.insert(name.to_owned());
			}
		}
	}

	refs
}

/// Recursively collects loose ref names under `dir` relative to its namespace.
#[cfg(native)]
fn walk_loose_refs(dir: &Path, prefix: &str, depth: usize, out: &mut Vec<String>) {
	if depth >= MAX_GIT_REF_DEPTH || out.len() >= MAX_GIT_REFS {
		return;
	}
	let Ok(entries) = std::fs::read_dir(dir) else {
		return;
	};
	for entry in entries.flatten() {
		if out.len() >= MAX_GIT_REFS {
			break;
		}
		let name = entry.file_name().to_string_lossy().into_owned();
		if name.starts_with('.') {
			continue;
		}
		let full = if prefix.is_empty() {
			name
		} else {
			format!("{prefix}/{name}")
		};
		let Ok(ft) = entry.file_type() else {
			continue;
		};
		if ft.is_dir() {
			walk_loose_refs(&entry.path(), &full, depth + 1, out);
		} else if ft.is_file() || ft.is_symlink() {
			out.push(full);
		}
	}
}

/// Lists changed files from `repo.status()` formatted relative to `git_cwd`.
#[cfg(native)]
fn read_git_changed_files(repo: &GitRepo, git_cwd: &Path, subcmd: &str, prefix: &str) -> Vec<Item> {
	let Ok(status) = repo.status() else {
		return Vec::new();
	};
	let cwd_abs = std::fs::canonicalize(git_cwd)
		.or_else(|_| std::path::absolute(git_cwd))
		.unwrap_or_else(|_| git_cwd.to_path_buf());
	let root_abs = std::fs::canonicalize(repo.root())
		.or_else(|_| std::path::absolute(repo.root()))
		.unwrap_or_else(|_| repo.root().to_path_buf());
	let rel_cwd = cwd_abs.strip_prefix(&root_abs).ok();

	let mut items = Vec::new();
	for entry in status.entries {
		let keep = match subcmd {
			"add" => matches!(
				entry.status,
				FileStatus::Modified | FileStatus::Untracked | FileStatus::Conflicted
			),
			"restore" | "diff" => matches!(
				entry.status,
				FileStatus::Modified | FileStatus::Staged | FileStatus::Conflicted
			),
			_ => true,
		};
		if !keep {
			continue;
		}
		let repo_rel = String::from_utf8_lossy(&entry.path);
		let word = match rel_cwd {
			Some(sub) if !sub.as_os_str().is_empty() => {
				let sub_str = sub.to_string_lossy().replace('\\', "/");
				let with_slash = format!("{sub_str}/");
				repo_rel
					.strip_prefix(&with_slash)
					.map_or_else(|| relative_from_subdir(&sub_str, &repo_rel), str::to_owned)
			},
			_ => repo_rel.into_owned(),
		};
		if !prefix.is_empty() && !word.starts_with(prefix) {
			continue;
		}
		let desc = match entry.status {
			FileStatus::Modified => "modified",
			FileStatus::Staged => "staged",
			FileStatus::Untracked => "untracked",
			FileStatus::Conflicted => "conflicted",
			FileStatus::Clean => "",
		};
		items.push(Item {
			word,
			desc: (!desc.is_empty()).then(|| desc.to_owned()),
			group: None,
			kind: if entry.dir {
				ItemKind::Dir
			} else {
				ItemKind::File
			},
			suffix: entry.dir.then(|| String::from("/")),
		});
	}
	items.sort_by(|a, b| cmp_natural(&a.word, &b.word));
	items
}

/// Computes a `../`-prefixed path from `from_dir` to `target` (both relative to
/// the same repository root using `/` separators).
#[cfg(native)]
fn relative_from_subdir(from_dir: &str, target: &str) -> String {
	let from_parts: Vec<&str> = from_dir.split('/').filter(|s| !s.is_empty()).collect();
	let to_parts: Vec<&str> = target.split('/').filter(|s| !s.is_empty()).collect();
	let shared = from_parts
		.iter()
		.zip(&to_parts)
		.take_while(|(a, b)| a == b)
		.count();
	let mut out = String::new();
	for _ in shared..from_parts.len() {
		out.push_str("../");
	}
	out.push_str(&to_parts[shared..].join("/"));
	out
}

// ---------------------------------------------------------------------------
// Filesystem paths
// ---------------------------------------------------------------------------

/// Which filesystem entries [`collect_paths`] includes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PathMode {
	/// Files, directories, symlinks, and executables.
	All,
	/// Directories (and symlinks resolving to directories) only.
	DirsOnly,
	/// Executable files and directories (for path-qualified command position).
	ExecAndDirs,
}

/// Builds a [`CompletionResult`] from filesystem entries matching `prefix`.
fn complete_paths_result(
	state: &CompleteState<'_>,
	word_start: usize,
	prefix: String,
	mode: PathMode,
	needs_shell_fallback: bool,
) -> CompletionResult {
	let (items, has_more) = collect_paths(state.ctx.cwd, &prefix, mode);
	let group_name = match mode {
		PathMode::DirsOnly => "directories",
		PathMode::ExecAndDirs => "commands",
		PathMode::All => "files",
	};
	let mut groups = Vec::new();
	let mut out_items = Vec::new();
	let mut truncated = has_more;
	push_group(&mut groups, &mut out_items, &mut truncated, group_name, true, items);
	build_result(state, word_start, prefix, groups, out_items, truncated, needs_shell_fallback)
}

/// Reads and classifies filesystem entries matching `prefix` relative to `cwd`.
fn collect_paths(cwd: &Path, prefix: &str, mode: PathMode) -> (Vec<Item>, bool) {
	if prefix == "~" && home_dir().is_some() {
		return (
			vec![Item {
				word:   String::from("~"),
				desc:   Some(String::from("home directory")),
				group:  None,
				kind:   ItemKind::Dir,
				suffix: Some(String::from("/")),
			}],
			false,
		);
	}

	let (dir_part, name_prefix) = split_dir_and_name(prefix);
	let Some(search_dir) = resolve_search_dir(cwd, dir_part) else {
		return (Vec::new(), false);
	};

	let Ok(read_dir) = std::fs::read_dir(&search_dir) else {
		return (Vec::new(), false);
	};

	let show_hidden = name_prefix.starts_with('.');
	let mut exact: Vec<(String, Item)> = Vec::new();
	let mut ci_fallback: Vec<(String, Item)> = Vec::new();

	for entry in read_dir.flatten() {
		let name = entry.file_name().to_string_lossy().into_owned();
		if name.starts_with('.') && !show_hidden {
			continue;
		}
		let is_exact = name.starts_with(name_prefix);
		let is_ci =
			!is_exact && !name_prefix.is_empty() && starts_with_ignore_ascii_case(&name, name_prefix);
		if !is_exact && !is_ci {
			continue;
		}
		let Some((kind, suffix)) = classify_entry(&entry, mode) else {
			continue;
		};
		let word = format!("{dir_part}{name}");
		let item = Item { word, desc: None, group: None, kind, suffix };
		if is_exact {
			exact.push((name, item));
		} else {
			ci_fallback.push((name, item));
		}
	}

	let mut chosen = if !exact.is_empty() || name_prefix.is_empty() {
		exact
	} else {
		ci_fallback
	};
	chosen.sort_by(|(a, _), (b, _)| natural_cmp(a.as_bytes(), b.as_bytes()));

	let has_more = chosen.len() > MAX_ITEMS;
	chosen.truncate(MAX_ITEMS);
	let items = chosen.into_iter().map(|(_, item)| item).collect();
	(items, has_more)
}

/// Splits `prefix` at the last path separator into `(dir_part, name_prefix)`.
fn split_dir_and_name(prefix: &str) -> (&str, &str) {
	#[cfg(windows)]
	let sep = prefix.rfind(['/', '\\']);
	#[cfg(not(windows))]
	let sep = prefix.rfind('/');
	sep.map_or(("", prefix), |at| (&prefix[..=at], &prefix[at + 1..]))
}

/// Resolves the filesystem directory to scan for `dir_part` relative to `cwd`.
fn resolve_search_dir(cwd: &Path, dir_part: &str) -> Option<PathBuf> {
	if dir_part.is_empty() {
		return Some(cwd.to_path_buf());
	}
	if let Some(rest) = dir_part.strip_prefix("~/") {
		let home = home_dir()?;
		return Some(if rest.is_empty() {
			home
		} else {
			home.join(rest)
		});
	}
	#[cfg(windows)]
	if let Some(rest) = dir_part.strip_prefix("~\\") {
		let home = home_dir()?;
		return Some(if rest.is_empty() {
			home
		} else {
			home.join(rest)
		});
	}
	let path = Path::new(dir_part);
	if path.is_absolute() {
		Some(path.to_path_buf())
	} else {
		Some(cwd.join(path))
	}
}

/// Classifies one directory entry into `(ItemKind, suffix)` for `mode`.
fn classify_entry(entry: &std::fs::DirEntry, mode: PathMode) -> Option<(ItemKind, Option<String>)> {
	let ft = entry.file_type().ok()?;
	if ft.is_dir() {
		return Some((ItemKind::Dir, Some(String::from("/"))));
	}
	if ft.is_symlink() {
		let target_meta = std::fs::metadata(entry.path()).ok();
		let target_is_dir = target_meta.as_ref().is_some_and(std::fs::Metadata::is_dir);
		let target_is_exec = target_meta
			.as_ref()
			.is_some_and(|m| m.is_file() && is_executable(&entry.path(), m));
		return match mode {
			PathMode::DirsOnly => target_is_dir.then(|| (ItemKind::Dir, Some(String::from("/")))),
			PathMode::ExecAndDirs => {
				if target_is_dir {
					Some((ItemKind::Dir, Some(String::from("/"))))
				} else if target_is_exec {
					Some((ItemKind::Exec, None))
				} else {
					None
				}
			},
			PathMode::All => Some((ItemKind::Link, target_is_dir.then(|| String::from("/")))),
		};
	}

	match mode {
		PathMode::DirsOnly => None,
		PathMode::ExecAndDirs => {
			let meta = entry.metadata().ok()?;
			(meta.is_file() && is_executable(&entry.path(), &meta)).then_some((ItemKind::Exec, None))
		},
		PathMode::All => {
			let exec = entry
				.metadata()
				.is_ok_and(|m| m.is_file() && is_executable(&entry.path(), &m));
			let kind = if exec { ItemKind::Exec } else { ItemKind::File };
			Some((kind, None))
		},
	}
}

/// Returns the current user's home directory from `HOME` / `USERPROFILE`.
fn home_dir() -> Option<PathBuf> {
	std::env::var_os("HOME")
		.or_else(|| std::env::var_os("USERPROFILE"))
		.filter(|v| !v.is_empty())
		.map(PathBuf::from)
}

/// Whether `path` (with `meta`) is executable on this platform.
fn is_executable(path: &Path, meta: &std::fs::Metadata) -> bool {
	#[cfg(unix)]
	{
		use std::os::unix::fs::PermissionsExt as _;
		let _ = path;
		(meta.permissions().mode() & 0o111) != 0
	}
	#[cfg(windows)]
	{
		let _ = meta;
		let Some(ext) = path.extension().and_then(std::ffi::OsStr::to_str) else {
			return false;
		};
		matches!(ext.to_ascii_lowercase().as_str(), "exe" | "cmd" | "bat" | "com" | "ps1")
	}
	#[cfg(not(any(unix, windows)))]
	{
		let _ = (path, meta);
		false
	}
}

#[cfg(test)]
mod tests {
	use std::{fs, process::Command};

	use super::*;

	fn empty_ctx<'a>(cwd: &'a Path, dialect: &'a str) -> Context<'a> {
		static EMPTY_ENV: &[String] = &[];
		static EMPTY_MAP: std::sync::LazyLock<BTreeMap<String, String>> =
			std::sync::LazyLock::new(BTreeMap::new);
		Context {
			cwd,
			dialect,
			path_env: None,
			env_keys: EMPTY_ENV,
			aliases: &EMPTY_MAP,
			functions: &EMPTY_MAP,
		}
	}

	fn words_of(res: &CompletionResult) -> Vec<&str> {
		res.request
			.items
			.iter()
			.map(|item| item.word.as_str())
			.collect()
	}

	#[cfg(unix)]
	fn make_executable(path: &Path) {
		use std::os::unix::fs::PermissionsExt as _;
		let mut perms = fs::metadata(path).unwrap().permissions();
		perms.set_mode(0o755);
		fs::set_permissions(path, perms).unwrap();
	}

	#[test]
	fn word_splitting_handles_quotes_escapes_and_operators() {
		let dir = tempfile::tempdir().unwrap();
		fs::write(dir.path().join("hello world.txt"), "").unwrap();
		let ctx = empty_ctx(dir.path(), "zsh");

		// Quoted prefix tracks byte offset of opening quote and unquotes prefix.
		let line = "cat \"hello w";
		let res = complete(1, line, line.len(), &ctx);
		assert_eq!(res.word_start, 4);
		assert_eq!(res.prefix, "hello w");
		assert_eq!(words_of(&res), vec!["hello world.txt"]);

		// Escaped space stays in a single word.
		let line = "cat hello\\ w";
		let res = complete(2, line, line.len(), &ctx);
		assert_eq!(res.word_start, 4);
		assert_eq!(res.prefix, "hello w");
		assert_eq!(words_of(&res), vec!["hello world.txt"]);

		// Trailing space starts an empty word at cursor.
		let line = "cat ";
		let res = complete(3, line, line.len(), &ctx);
		assert_eq!(res.word_start, 4);
		assert_eq!(res.prefix, "");
		assert!(!res.needs_shell_fallback);
	}

	#[test]
	fn command_position_completes_aliases_functions_builtins_and_path() {
		let dir = tempfile::tempdir().unwrap();
		let bin = dir.path().join("bin");
		fs::create_dir(&bin).unwrap();
		let tool = bin.join("ztool");
		fs::write(&tool, "#!/bin/sh\n").unwrap();
		let non_exec = bin.join("zdata");
		fs::write(&non_exec, "not executable").unwrap();
		#[cfg(unix)]
		make_executable(&tool);

		let mut aliases = BTreeMap::new();
		aliases.insert("zls".into(), "ls -la".into());
		let mut functions = BTreeMap::new();
		functions.insert("zfn".into(), "helper function".into());
		let path_env = bin.to_string_lossy().into_owned();
		let ctx = Context {
			cwd:       dir.path(),
			dialect:   "zsh",
			path_env:  Some(&path_env),
			env_keys:  &[],
			aliases:   &aliases,
			functions: &functions,
		};

		// First word, after pipe, &&, ||, ;, sudo, env, command, and VAR=val.
		for line in [
			"z",
			"echo hi | z",
			"true && z",
			"false || z",
			"pwd; z",
			"sudo z",
			"sudo -u root z",
			"env FOO=1 z",
			"FOO=1 z",
			"command z",
		] {
			let res = complete(10, line, line.len(), &ctx);
			assert!(!res.needs_shell_fallback, "line={line}");
			assert_eq!(res.prefix, "z", "line={line}");
			assert_eq!(res.word_start, line.len() - 1, "line={line}");

			let has = |word: &str, kind: ItemKind| {
				res.request
					.items
					.iter()
					.any(|item| item.word == word && item.kind == kind)
			};
			assert!(has("zls", ItemKind::Alias), "alias missing for {line}");
			assert!(has("zfn", ItemKind::Function), "function missing for {line}");
			assert!(has("zstyle", ItemKind::Builtin), "zsh builtin missing for {line}");
			#[cfg(unix)]
			{
				assert!(has("ztool", ItemKind::Command), "PATH exec missing for {line}");
				assert!(!has("zdata", ItemKind::Command), "non-exec included for {line}");
			}
		}

		// Alias description carries its body.
		let res = complete(11, "zls", 3, &ctx);
		let alias = res
			.request
			.items
			.iter()
			.find(|i| i.word == "zls")
			.expect("zls alias");
		assert_eq!(alias.desc.as_deref(), Some("ls -la"));
	}

	#[test]
	fn cd_completes_directories_only_with_slash_suffix() {
		let dir = tempfile::tempdir().unwrap();
		fs::create_dir(dir.path().join("alpha")).unwrap();
		fs::create_dir(dir.path().join("beta")).unwrap();
		fs::write(dir.path().join("file.txt"), "hi").unwrap();
		let ctx = empty_ctx(dir.path(), "zsh");

		for cmd in ["cd ", "pushd ", "rmdir "] {
			let res = complete(20, cmd, cmd.len(), &ctx);
			assert!(!res.needs_shell_fallback);
			assert_eq!(words_of(&res), vec!["alpha", "beta"]);
			for item in &res.request.items {
				assert_eq!(item.kind, ItemKind::Dir);
				assert_eq!(item.suffix.as_deref(), Some("/"));
			}
		}
	}

	#[test]
	fn dotfiles_hidden_unless_prefix_starts_with_dot_and_kinds_distinguished() {
		let dir = tempfile::tempdir().unwrap();
		fs::create_dir(dir.path().join("sub")).unwrap();
		fs::write(dir.path().join(".secret"), "").unwrap();
		fs::write(dir.path().join("plain.txt"), "").unwrap();
		let script = dir.path().join("run.sh");
		fs::write(&script, "#!/bin/sh\n").unwrap();
		#[cfg(unix)]
		{
			make_executable(&script);
			std::os::unix::fs::symlink(dir.path().join("plain.txt"), dir.path().join("link_file"))
				.unwrap();
			std::os::unix::fs::symlink(dir.path().join("sub"), dir.path().join("link_dir")).unwrap();
		}

		let ctx = empty_ctx(dir.path(), "bash");
		let res = complete(30, "ls ", 3, &ctx);
		assert!(!res.needs_shell_fallback);
		let words = words_of(&res);
		assert!(!words.contains(&".secret"), "dotfiles hidden by default: {words:?}");
		assert!(words.contains(&"plain.txt"));
		assert!(words.contains(&"sub"));

		let kind_of = |w: &str| {
			res.request
				.items
				.iter()
				.find(|i| i.word == w)
				.map(|i| (i.kind, i.suffix.as_deref()))
		};
		assert_eq!(kind_of("plain.txt"), Some((ItemKind::File, None)));
		assert_eq!(kind_of("sub"), Some((ItemKind::Dir, Some("/"))));
		#[cfg(unix)]
		{
			assert_eq!(kind_of("run.sh"), Some((ItemKind::Exec, None)));
			assert_eq!(kind_of("link_file"), Some((ItemKind::Link, None)));
			assert_eq!(kind_of("link_dir"), Some((ItemKind::Link, Some("/"))));
		}

		// Explicit dot reveals dotfiles.
		let dot_res = complete(31, "ls .", 4, &ctx);
		assert_eq!(words_of(&dot_res), vec![".secret"]);
	}

	#[test]
	fn env_var_completion_supports_dollar_brace_and_pwsh_syntax() {
		let dir = tempfile::tempdir().unwrap();
		let env_keys =
			vec!["HOME".to_owned(), "HOST".to_owned(), "PATH".to_owned(), "TERM".to_owned()];
		let empty_map = BTreeMap::new();
		let ctx = Context {
			cwd:       dir.path(),
			dialect:   "zsh",
			path_env:  None,
			env_keys:  &env_keys,
			aliases:   &empty_map,
			functions: &empty_map,
		};

		let res = complete(40, "echo $HO", 8, &ctx);
		assert!(!res.needs_shell_fallback);
		assert_eq!(res.word_start, 5);
		assert_eq!(words_of(&res), vec!["$HOME", "$HOST"]);
		assert!(
			res.request
				.items
				.iter()
				.all(|i| i.kind == ItemKind::Env && i.suffix.is_none())
		);

		let res = complete(41, "echo ${HO", 9, &ctx);
		assert_eq!(words_of(&res), vec!["${HOME", "${HOST"]);
		assert!(
			res.request
				.items
				.iter()
				.all(|i| i.kind == ItemKind::Env && i.suffix.as_deref() == Some("}"))
		);

		let pwsh_ctx = Context { dialect: "pwsh", ..ctx };
		let res = complete(42, "echo $env:ho", 12, &pwsh_ctx);
		assert_eq!(words_of(&res), vec!["$env:HOME", "$env:HOST"]);

		// Single-quoted `$HO` does not complete env vars.
		let res = complete(43, "echo '$HO", 9, &ctx);
		assert!(res.request.items.is_empty());

		// `VAR=$HO` completes the env var value with word_start after `=`.
		let res = complete(44, "FOO=$HO", 7, &ctx);
		assert_eq!(res.word_start, 4);
		assert_eq!(words_of(&res), vec!["$HOME", "$HOST"]);
	}

	#[test]
	fn git_subcommands_refs_and_changed_files() {
		let dir = tempfile::tempdir().unwrap();
		let root = dir.path();
		let run_git = |args: &[&str]| {
			let out = Command::new("git")
				.current_dir(root)
				.args(args)
				.output()
				.expect("run git");
			assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
		};
		run_git(&["init", "-q", "-b", "main"]);
		run_git(&["config", "user.name", "Test"]);
		run_git(&["config", "user.email", "test@example.com"]);
		fs::write(root.join("README.md"), "hello\n").unwrap();
		run_git(&["add", "README.md"]);
		run_git(&["commit", "-q", "-m", "initial"]);
		run_git(&["branch", "feature/shell"]);
		run_git(&["tag", "v1.0.0"]);
		run_git(&["remote", "add", "origin", "https://example.com/repo.git"]);

		// Modify tracked file and add an untracked file.
		fs::write(root.join("README.md"), "changed\n").unwrap();
		fs::write(root.join("notes.txt"), "new\n").unwrap();

		let ctx = empty_ctx(root, "zsh");

		// Subcommand completion.
		let sub = complete(50, "git ch", 6, &ctx);
		assert!(!sub.needs_shell_fallback);
		let sub_words = words_of(&sub);
		assert!(sub_words.contains(&"checkout"));
		assert!(sub_words.contains(&"cherry-pick"));

		// Branch / tag / remote completion for checkout.
		let co = complete(51, "git checkout ", 13, &ctx);
		assert!(!co.needs_shell_fallback);
		let has = |w: &str, kind: ItemKind| {
			co.request
				.items
				.iter()
				.any(|i| i.word == w && i.kind == kind)
		};
		assert!(has("main", ItemKind::Branch));
		assert!(has("feature/shell", ItemKind::Branch));
		assert!(has("v1.0.0", ItemKind::Tag));
		assert!(has("origin", ItemKind::Remote));

		// Push puts remotes first.
		let push = complete(52, "git push ", 9, &ctx);
		assert_eq!(push.request.groups.first().map(|g| g.name.as_str()), Some("remotes"));

		// `git add` includes modified and untracked files in changed files group.
		let add = complete(53, "git add ", 8, &ctx);
		assert!(!add.needs_shell_fallback);
		assert_eq!(add.request.groups.first().map(|g| g.name.as_str()), Some("changed files"));
		let add_words = words_of(&add);
		assert!(add_words.contains(&"README.md"));
		assert!(add_words.contains(&"notes.txt"));
	}

	#[test]
	fn tern_cli_directives_files_dirs_and_recursive_line() {
		let dir = tempfile::tempdir().unwrap();
		fs::create_dir(dir.path().join("docs")).unwrap();
		fs::write(dir.path().join("app.rs"), "").unwrap();
		let ctx = empty_ctx(dir.path(), "zsh");

		let mock_tern = |words: &[String]| -> String {
			match words.first().map(String::as_str) {
				Some("open") => String::from("options\t--tab\tin a new tab\n:files\n"),
				Some("upload") => String::from(":dirs\n"),
				Some("run") if words.len() >= 3 => String::from(":line 2\n"),
				_ => String::from("commands\topen\topen files\ncommands\trun\trun command\n"),
			}
		};

		// `:files` appends filesystem entries alongside candidates.
		let res = complete_with_tern(60, "tern open ", 10, &ctx, &mock_tern);
		assert!(!res.needs_shell_fallback);
		let words = words_of(&res);
		assert!(words.contains(&"--tab"));
		assert!(words.contains(&"app.rs"));
		assert!(words.contains(&"docs"));

		// `:dirs` appends directories only.
		let res = complete_with_tern(61, "tern upload ", 12, &ctx, &mock_tern);
		assert_eq!(words_of(&res), vec!["docs"]);

		// `:line 2` recurses into the nested command (`kubectl get ` -> shell
		// fallback).
		let res = complete_with_tern(62, "tern run 12 kubectl ", 20, &ctx, &mock_tern);
		assert!(res.needs_shell_fallback);
		assert!(words_of(&res).contains(&"app.rs"));
	}

	#[test]
	fn needs_shell_fallback_for_external_clis_only() {
		let dir = tempfile::tempdir().unwrap();
		fs::write(dir.path().join("Cargo.toml"), "").unwrap();
		let ctx = empty_ctx(dir.path(), "zsh");

		for external in ["kubectl ", "cargo ", "docker ", "gh "] {
			let res = complete(70, external, external.len(), &ctx);
			assert!(res.needs_shell_fallback, "expected fallback for {external:?}");
			assert_eq!(words_of(&res), vec!["Cargo.toml"]);
		}

		for builtin_tier1 in ["cd ", "ls ", "cat ", "rm ", "cp ", "mv ", "mkdir ", "rmdir ", "git "] {
			let res = complete(71, builtin_tier1, builtin_tier1.len(), &ctx);
			assert!(!res.needs_shell_fallback, "unexpected fallback for {builtin_tier1:?}");
		}
	}

	#[test]
	fn path_qualified_commands_and_redirections() {
		let dir = tempfile::tempdir().unwrap();
		fs::create_dir(dir.path().join("scripts")).unwrap();
		let run = dir.path().join("scripts/run.sh");
		fs::write(&run, "#!/bin/sh\n").unwrap();
		fs::write(dir.path().join("scripts/readme.txt"), "doc\n").unwrap();
		#[cfg(unix)]
		make_executable(&run);
		let ctx = empty_ctx(dir.path(), "zsh");

		// Path-qualified command position lists only executables and dirs.
		let res = complete(80, "./scripts/", 10, &ctx);
		assert!(!res.needs_shell_fallback);
		#[cfg(unix)]
		{
			assert_eq!(words_of(&res), vec!["./scripts/run.sh"]);
			assert_eq!(res.request.items[0].kind, ItemKind::Exec);
		}

		// Redirection target completes files even after a command.
		let res = complete(81, "echo hi > scripts/", 18, &ctx);
		assert!(!res.needs_shell_fallback);
		assert!(words_of(&res).contains(&"scripts/readme.txt"));
	}
}
