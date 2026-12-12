//! Unified command analysis, quoting, multiline completeness detection and
//! command resolution for Tern's shell bridge.
//!
//! Replaces the per-shell `tern-acp*` lexers/ASTs, `_ksi_hints` lens pager
//! parsers and `ssh()` shell wrappers with one Rust implementation shared
//! across zsh, bash, fish, PowerShell, nushell and xonsh.

use std::collections::BTreeMap;

use stencil_hash::HashSet;

/// Built-in agent CLI names intercepted by ACP capture by default.
const DEFAULT_ACP_CLIS: [&str; 4] = ["claude", "codex", "copilot", "agy"];

/// Maximum alias / wrapper-function expansion depth before aborting.
const MAX_EXPANSION_DEPTH: usize = 8;

/// Shell syntax dialect handled by the command engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShellDialect {
	/// Zsh.
	Zsh,
	/// Bash.
	Bash,
	/// Fish.
	Fish,
	/// PowerShell (`pwsh` or Windows PowerShell 5.1).
	PowerShell,
	/// Nushell.
	Nu,
	/// Xonsh.
	Xonsh,
}

impl ShellDialect {
	/// Parses a shell name reported by the bridge (`"zsh"`, `"bash"`, `"fish"`,
	/// `"pwsh"`, `"powershell"`, `"nu"`, `"nushell"`, `"xonsh"`).
	pub fn parse_name(name: &str) -> Option<Self> {
		match name.to_ascii_lowercase().as_str() {
			"zsh" => Some(Self::Zsh),
			"bash" => Some(Self::Bash),
			"fish" => Some(Self::Fish),
			"pwsh" | "powershell" => Some(Self::PowerShell),
			"nu" | "nushell" => Some(Self::Nu),
			"xonsh" => Some(Self::Xonsh),
			_ => None,
		}
	}

	/// The name [`ShellDialect::parse_name`] reads back.
	#[must_use]
	pub const fn name(self) -> &'static str {
		match self {
			Self::Zsh => "zsh",
			Self::Bash => "bash",
			Self::Fish => "fish",
			Self::PowerShell => "pwsh",
			Self::Nu => "nu",
			Self::Xonsh => "xonsh",
		}
	}
}

/// Active shell definitions reported by the bridge for command resolution.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShellDefs {
	/// Shell aliases (`name` → raw expansion body).
	pub aliases:  BTreeMap<String, String>,
	/// Shell functions (`name` → raw function body).
	pub wrappers: BTreeMap<String, String>,
}

/// Options controlling how [`resolve`] rewrites a typed command line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolveOptions {
	/// Path to Tern's executable for `tern acp` rewriting, when ACP capture is
	/// active.
	pub acp_exe:           Option<String>,
	/// Built-in agent CLI names intercepted by ACP capture.
	pub acp_clis:          Vec<String>,
	/// Whether command-lens pager and progress environment hints are enabled.
	pub lenses:            bool,
	/// Path to Tern's executable for `tern ssh` routing, when SSH terminfo
	/// handling is active.
	pub ssh_exe:           Option<String>,
	/// Whether `TERN_TSP=0` is set in the shell environment, disabling ACP
	/// capture.
	pub no_tsp:            bool,
	/// Whether `git diff` uses an external diff driver (`GIT_EXTERNAL_DIFF` or
	/// `diff.external`), in which case `GIT_PAGER=cat` is skipped unless
	/// `--no-ext-diff` is passed.
	pub git_external_diff: bool,
}

impl Default for ResolveOptions {
	fn default() -> Self {
		Self {
			acp_exe:           None,
			acp_clis:          DEFAULT_ACP_CLIS.iter().map(|s| (*s).to_owned()).collect(),
			lenses:            false,
			ssh_exe:           None,
			no_tsp:            false,
			git_external_diff: false,
		}
	}
}

/// The outcome of resolving a typed command line for execution over the shell
/// bridge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedCommand {
	/// The verbatim original typed line, recorded in history and shown on screen
	/// so alias expansions and secrets never leak.
	pub history_line: String,
	/// The command line the shell bridge actually executes (identical to
	/// `history_line` when untouched).
	pub exec_line:    String,
	/// `true` when rewritten so the shell disables alias re-expansion while
	/// preserving all other user shell options.
	pub no_aliases:   bool,
	/// `true` when `exec_line` was rewritten from `history_line`.
	pub rewritten:    bool,
	/// Alias-expanded command line for command-lens matching when aliases were
	/// expanded.
	pub lens_cmdline: Option<String>,
}

impl ResolvedCommand {
	fn untouched(line: &str, lens_cmdline: Option<String>) -> Self {
		Self {
			history_line: line.to_owned(),
			exec_line: line.to_owned(),
			no_aliases: false,
			rewritten: false,
			lens_cmdline,
		}
	}
}

/// Reports whether `input` is syntactically complete enough to submit on Enter,
/// or incomplete and expecting another line of input.
///
/// Returns `false` for unclosed single or double quotes, trailing unescaped
/// line-continuation characters (`\` or PowerShell `` ` ``), trailing pipe or
/// boolean operators (`|`, `||`, `&&`, `|&`), unclosed heredocs (`<<EOF`), and
/// unclosed blocks or delimiters (`if`/`for`/`while`/`case`/`{`/`(`, fish
/// `begin`/`function`/`switch`, PowerShell/nu/xonsh `[...]`).
pub fn is_complete(dialect: ShellDialect, input: &str) -> bool {
	if input.trim().is_empty() {
		return true;
	}
	match dialect {
		ShellDialect::Zsh | ShellDialect::Bash => is_complete_posix(input),
		ShellDialect::Fish => is_complete_fish(input),
		ShellDialect::PowerShell => is_complete_powershell(input),
		ShellDialect::Nu => is_complete_brackets(input, false),
		ShellDialect::Xonsh => is_complete_xonsh(input),
	}
}

/// Tokenizes a single simple command line while preserving original quoting on
/// each token.
///
/// Returns `None` when `line` is empty, spans multiple lines, has an unclosed
/// quote or trailing escape, or contains an unquoted control operator or
/// redirection (`|`, `||`, `|&`, `&`, `&&`, `&|`, `&!`, `;`, `;;`, `;&`, `;|`,
/// `(`, `)`, `{`, `}`, `[[`, `]]`, `<`, `>`, `&>`, `[0-9]*<`, `[0-9]*>`).
///
/// For [`ShellDialect::PowerShell`], also accepts leading `$env:VAR = <expr>;`
/// assignment statements before a single simple command and `& (Get-Command
/// ...)` (or `gcm` / `[0]`) call targets.
pub fn tokenize(
	dialect: ShellDialect,
	line: &str,
	interactive_comments: bool,
) -> Option<Vec<String>> {
	if dialect == ShellDialect::PowerShell {
		return tokenize_powershell(line, interactive_comments);
	}
	tokenize_unix(dialect, line, interactive_comments)
}

/// Removes outer shell quotes and escape characters from a single token.
pub fn unquote(dialect: ShellDialect, token: &str) -> String {
	match dialect {
		ShellDialect::PowerShell => unquote_powershell(token),
		ShellDialect::Fish => unquote_unix(token, true),
		ShellDialect::Zsh | ShellDialect::Bash | ShellDialect::Nu | ShellDialect::Xonsh => {
			unquote_unix(token, false)
		},
	}
}

/// Quotes `arg` as a single literal word for `dialect`.
pub fn shell_quote(dialect: ShellDialect, arg: &str) -> String {
	if arg.is_empty() {
		return "''".to_owned();
	}
	if is_safe_unquoted(arg) {
		return arg.to_owned();
	}
	match dialect {
		ShellDialect::Zsh | ShellDialect::Bash | ShellDialect::Xonsh => {
			let mut out = String::with_capacity(arg.len() + 2);
			out.push('\'');
			for ch in arg.chars() {
				if ch == '\'' {
					out.push_str("'\\''");
				} else {
					out.push(ch);
				}
			}
			out.push('\'');
			out
		},
		ShellDialect::Fish => {
			let mut out = String::with_capacity(arg.len() + 2);
			out.push('\'');
			for ch in arg.chars() {
				match ch {
					'\\' => out.push_str("\\\\"),
					'\'' => out.push_str("\\'"),
					_ => out.push(ch),
				}
			}
			out.push('\'');
			out
		},
		ShellDialect::PowerShell => {
			let mut out = String::with_capacity(arg.len() + 2);
			out.push('\'');
			for ch in arg.chars() {
				if ch == '\'' {
					out.push_str("''");
				} else {
					out.push(ch);
				}
			}
			out.push('\'');
			out
		},
		ShellDialect::Nu => {
			if !arg.contains('\'') {
				let mut out = String::with_capacity(arg.len() + 2);
				out.push('\'');
				out.push_str(arg);
				out.push('\'');
				return out;
			}
			let mut out = String::with_capacity(arg.len() + 4);
			out.push('"');
			for ch in arg.chars() {
				match ch {
					'\\' => out.push_str("\\\\"),
					'"' => out.push_str("\\\""),
					'\n' => out.push_str("\\n"),
					'\r' => out.push_str("\\r"),
					'\t' => out.push_str("\\t"),
					_ => out.push(ch),
				}
			}
			out.push('"');
			out
		},
	}
}

/// Resolves a typed command line through ACP interception, SSH routing and
/// command-lens environment hints.
///
/// The original `line` is always preserved verbatim in
/// [`ResolvedCommand::history_line`].
pub fn resolve(
	dialect: ShellDialect,
	line: &str,
	defs: &ShellDefs,
	opts: &ResolveOptions,
) -> ResolvedCommand {
	// Step A: ACP agent CLI interception.
	if !opts.no_tsp
		&& let Some(acp_exe) = opts.acp_exe.as_deref().filter(|s| !s.is_empty())
		&& !opts.acp_clis.is_empty()
		&& let Some(resolved) = resolve_acp(dialect, line, defs, acp_exe, &opts.acp_clis)
	{
		return resolved;
	}

	// Step B: SSH routing.
	if let Some(ssh_exe) = opts.ssh_exe.as_deref().filter(|s| !s.is_empty())
		&& let Some(resolved) = resolve_ssh(dialect, line, defs, ssh_exe)
	{
		return resolved;
	}

	// Step C: Lens pager and progress environment hints.
	if opts.lenses {
		return resolve_lenses(dialect, line, defs, opts.git_external_diff);
	}

	ResolvedCommand::untouched(line, None)
}

// ---------------------------------------------------------------------------
// Quoting helpers
// ---------------------------------------------------------------------------

fn is_safe_unquoted(arg: &str) -> bool {
	arg.bytes()
		.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'/' | b'-'))
}

fn unquote_unix(token: &str, fish_sq_escape: bool) -> String {
	let mut out = String::with_capacity(token.len());
	let mut in_sq = false;
	let mut in_dq = false;
	let mut esc = false;
	for ch in token.chars() {
		if esc {
			out.push(ch);
			esc = false;
		} else if in_sq {
			if fish_sq_escape && ch == '\\' {
				esc = true;
			} else if ch == '\'' {
				in_sq = false;
			} else {
				out.push(ch);
			}
		} else if in_dq {
			if ch == '\\' {
				esc = true;
			} else if ch == '"' {
				in_dq = false;
			} else {
				out.push(ch);
			}
		} else {
			match ch {
				'\'' => in_sq = true,
				'"' => in_dq = true,
				'\\' => esc = true,
				_ => out.push(ch),
			}
		}
	}
	out
}

fn unquote_powershell(token: &str) -> String {
	let mut out = String::with_capacity(token.len());
	let mut chars = token.chars().peekable();
	let mut in_sq = false;
	let mut in_dq = false;
	while let Some(ch) = chars.next() {
		if in_sq {
			if ch == '\'' {
				if chars.peek() == Some(&'\'') {
					chars.next();
					out.push('\'');
				} else {
					in_sq = false;
				}
			} else {
				out.push(ch);
			}
		} else if in_dq {
			if ch == '`' {
				if let Some(next) = chars.next() {
					out.push(ps_escape_char(next));
				}
			} else if ch == '"' {
				in_dq = false;
			} else {
				out.push(ch);
			}
		} else {
			match ch {
				'\'' => in_sq = true,
				'"' => in_dq = true,
				'`' => {
					if let Some(next) = chars.next() {
						out.push(ps_escape_char(next));
					}
				},
				_ => out.push(ch),
			}
		}
	}
	out
}

const fn ps_escape_char(ch: char) -> char {
	match ch {
		'n' => '\n',
		'r' => '\r',
		't' => '\t',
		'0' => '\0',
		other => other,
	}
}

// ---------------------------------------------------------------------------
// Tokenization
// ---------------------------------------------------------------------------

fn tokenize_unix(
	dialect: ShellDialect,
	line: &str,
	interactive_comments: bool,
) -> Option<Vec<String>> {
	let fish_sq_escape = dialect == ShellDialect::Fish;
	let mut toks = Vec::new();
	let mut cur = String::new();
	let mut in_sq = false;
	let mut in_dq = false;
	let mut esc = false;
	let mut has_tok = false;

	for ch in line.chars() {
		if esc {
			if ch == '\n' || ch == '\r' {
				return None;
			}
			cur.push(ch);
			esc = false;
			continue;
		}
		if in_sq {
			if ch == '\n' || ch == '\r' {
				return None;
			}
			cur.push(ch);
			if fish_sq_escape && ch == '\\' {
				esc = true;
			} else if ch == '\'' {
				in_sq = false;
			}
			continue;
		}
		if in_dq {
			if ch == '\n' || ch == '\r' {
				return None;
			}
			cur.push(ch);
			if ch == '\\' {
				esc = true;
			} else if ch == '"' {
				in_dq = false;
			}
			continue;
		}
		match ch {
			' ' | '\t' => {
				if has_tok {
					toks.push(std::mem::take(&mut cur));
					has_tok = false;
				}
			},
			'\n' | '\r' | '|' | '&' | ';' | '<' | '>' | '(' | ')' | '{' | '}' => {
				return None;
			},
			'#' => {
				if !has_tok && interactive_comments {
					break;
				}
				cur.push('#');
				has_tok = true;
			},
			'\'' => {
				in_sq = true;
				cur.push('\'');
				has_tok = true;
			},
			'"' => {
				in_dq = true;
				cur.push('"');
				has_tok = true;
			},
			'\\' => {
				esc = true;
				cur.push('\\');
				has_tok = true;
			},
			_ => {
				cur.push(ch);
				has_tok = true;
			},
		}
	}

	if in_sq || in_dq || esc {
		return None;
	}
	if has_tok {
		toks.push(cur);
	}
	if toks.is_empty() || toks.iter().any(|t| matches!(t.as_str(), "[[" | "]]")) {
		return None;
	}
	Some(toks)
}

/// Tokenizes a PowerShell command line consisting of zero or more leading
/// `$env:VAR = <expr>;` statements followed by a single simple command.
fn tokenize_powershell(line: &str, interactive_comments: bool) -> Option<Vec<String>> {
	if line.contains('\n') || line.contains('\r') {
		return None;
	}
	let stmts = split_ps_statements(line, interactive_comments)?;
	if stmts.is_empty() {
		return None;
	}

	let mut out = Vec::new();
	for stmt in &stmts[..stmts.len() - 1] {
		let trimmed = stmt.trim();
		parse_ps_env_assignment(trimmed)?;
		out.push(trimmed.to_owned());
	}

	let cmd_stmt = stmts[stmts.len() - 1].trim();
	if cmd_stmt.is_empty() {
		return None;
	}
	let cmd_toks = tokenize_ps_command(cmd_stmt)?;
	out.extend(cmd_toks);
	Some(out)
}

/// Splits a single-line PowerShell input on top-level `;` outside quotes and
/// parentheses, rejecting unclosed quotes/parens/escapes, comments and
/// disallowed operators (`|`, `<`, `>`, `{`, `}`).
fn split_ps_statements(line: &str, interactive_comments: bool) -> Option<Vec<String>> {
	let mut stmts = Vec::new();
	let mut cur = String::new();
	let mut chars = line.chars().peekable();
	let mut in_sq = false;
	let mut in_dq = false;
	let mut paren_depth: usize = 0;

	while let Some(ch) = chars.next() {
		if in_sq {
			cur.push(ch);
			if ch == '\'' {
				if chars.peek() == Some(&'\'') {
					cur.push(chars.next()?);
				} else {
					in_sq = false;
				}
			}
			continue;
		}
		if in_dq {
			cur.push(ch);
			if ch == '`' {
				cur.push(chars.next()?);
			} else if ch == '"' {
				in_dq = false;
			}
			continue;
		}
		match ch {
			'\'' => {
				in_sq = true;
				cur.push('\'');
			},
			'"' => {
				in_dq = true;
				cur.push('"');
			},
			'`' => {
				cur.push('`');
				cur.push(chars.next()?);
			},
			'#' if interactive_comments && (cur.is_empty() || cur.ends_with([' ', '\t', ';'])) => {
				break;
			},
			'(' => {
				paren_depth += 1;
				cur.push('(');
			},
			')' => {
				paren_depth = paren_depth.checked_sub(1)?;
				cur.push(')');
			},
			';' if paren_depth == 0 => {
				let trimmed = cur.trim();
				if trimmed.is_empty() {
					return None;
				}
				stmts.push(std::mem::take(&mut cur));
			},
			'|' | '<' | '>' | '{' | '}' => return None,
			_ => cur.push(ch),
		}
	}

	if in_sq || in_dq || paren_depth != 0 {
		return None;
	}
	if !cur.trim().is_empty() {
		stmts.push(cur);
	} else if !stmts.is_empty() {
		// Trailing `;` with no command after `$env:` statements.
		return None;
	}
	Some(stmts)
}

/// Tokenizes one PowerShell simple command (no `;`, `|`, `<`, `>`, `{`, `}`).
///
/// Permits a leading call operator `&` and a single balanced parenthesized call
/// target (with optional `[0]` index) immediately after `&` (e.g.
/// `& (Get-Command claude -CommandType Application)[0] --help`).
fn tokenize_ps_command(stmt: &str) -> Option<Vec<String>> {
	let mut toks = Vec::new();
	let mut cur = String::new();
	let mut chars = stmt.chars().peekable();
	let mut in_sq = false;
	let mut in_dq = false;
	let mut has_tok = false;

	while let Some(ch) = chars.next() {
		if in_sq {
			cur.push(ch);
			if ch == '\'' {
				if chars.peek() == Some(&'\'') {
					cur.push(chars.next()?);
				} else {
					in_sq = false;
				}
			}
			continue;
		}
		if in_dq {
			cur.push(ch);
			if ch == '`' {
				cur.push(chars.next()?);
			} else if ch == '"' {
				in_dq = false;
			}
			continue;
		}
		match ch {
			' ' | '\t' => {
				if has_tok {
					toks.push(std::mem::take(&mut cur));
					has_tok = false;
				}
			},
			'&' => {
				// Only allow `&` as a standalone call operator at position 0.
				if has_tok || !toks.is_empty() || chars.peek() == Some(&'&') {
					return None;
				}
				toks.push("&".to_owned());
			},
			'(' => {
				// Allow a balanced parenthesized expression only as the target of
				// `&`.
				if has_tok || toks.len() != 1 || toks[0] != "&" {
					return None;
				}
				let mut expr = String::from("(");
				let mut depth: usize = 1;
				let mut inner_sq = false;
				let mut inner_dq = false;
				while let Some(c) = chars.next() {
					expr.push(c);
					if inner_sq {
						if c == '\'' {
							if chars.peek() == Some(&'\'') {
								expr.push(chars.next()?);
							} else {
								inner_sq = false;
							}
						}
					} else if inner_dq {
						if c == '`' {
							expr.push(chars.next()?);
						} else if c == '"' {
							inner_dq = false;
						}
					} else {
						match c {
							'\'' => inner_sq = true,
							'"' => inner_dq = true,
							'`' => expr.push(chars.next()?),
							'(' => depth += 1,
							')' => {
								depth -= 1;
								if depth == 0 {
									break;
								}
							},
							'|' | ';' | '<' | '>' | '{' | '}' | '&' => return None,
							_ => {},
						}
					}
				}
				if depth != 0 || inner_sq || inner_dq {
					return None;
				}
				// Optional `[0]` (or similar index) suffix right after `)`.
				if chars.peek() == Some(&'[') {
					for c in chars.by_ref() {
						expr.push(c);
						if c == ']' {
							break;
						}
					}
					if !expr.ends_with(']') {
						return None;
					}
				}
				if let Some(&next) = chars.peek()
					&& next != ' '
					&& next != '\t'
				{
					return None;
				}
				toks.push(expr);
			},
			')' | '|' | ';' | '<' | '>' | '{' | '}' => return None,
			'\'' => {
				in_sq = true;
				cur.push('\'');
				has_tok = true;
			},
			'"' => {
				in_dq = true;
				cur.push('"');
				has_tok = true;
			},
			'`' => {
				cur.push('`');
				cur.push(chars.next()?);
				has_tok = true;
			},
			_ => {
				cur.push(ch);
				has_tok = true;
			},
		}
	}

	if in_sq || in_dq {
		return None;
	}
	if has_tok {
		toks.push(cur);
	}
	if toks.is_empty() {
		return None;
	}
	// Reject dot-sourcing (`. script.ps1`) and bare `&`.
	if toks[0] == "." || (toks[0] == "&" && toks.len() < 2) {
		return None;
	}
	Some(toks)
}

/// Parses a PowerShell `$env:NAME = <rhs>` assignment, returning `(name, rhs)`.
fn parse_ps_env_assignment(stmt: &str) -> Option<(&str, &str)> {
	let rest = stmt.strip_prefix('$')?;
	if rest.len() < 5 || !rest[..4].eq_ignore_ascii_case("env:") {
		return None;
	}
	let after_drive = &rest[4..];
	let eq_idx = after_drive.find('=')?;
	// Reject `==`, `+=`, etc. (note `+=` wouldn't have valid var name anyway).
	if after_drive.as_bytes().get(eq_idx + 1) == Some(&b'=') {
		return None;
	}
	let name = after_drive[..eq_idx].trim_end();
	if !is_valid_env_name(name) {
		return None;
	}
	let rhs = after_drive[eq_idx + 1..].trim();
	if rhs.is_empty() {
		return None;
	}
	Some((name, rhs))
}

// ---------------------------------------------------------------------------
// Multiline completeness detection (`is_complete`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PosixBlock {
	If,
	Loop,
	Case { in_pattern: bool },
	Brace,
	Paren,
	DoubleBracket,
}

fn is_complete_posix(input: &str) -> bool {
	let mut in_sq = false;
	let mut in_dq = false;
	let mut esc = false;
	let mut in_comment = false;
	let mut cmd_pos = true;
	let mut word = String::new();
	let mut word_quoted = false;
	let mut blocks: Vec<PosixBlock> = Vec::new();
	let mut pending_heredocs: Vec<(String, bool)> = Vec::new();
	let mut trailing_op = false;

	let bytes = input.as_bytes();
	let mut i = 0;

	let flush_word = |word: &mut String,
	                  word_quoted: &mut bool,
	                  cmd_pos: &mut bool,
	                  blocks: &mut Vec<PosixBlock>,
	                  trailing_op: &mut bool| {
		if word.is_empty() {
			return;
		}
		let w = std::mem::take(word);
		let quoted = std::mem::replace(word_quoted, false);
		*trailing_op = false;

		if !quoted {
			// Check `case ... in` and `esac`.
			if let Some(PosixBlock::Case { in_pattern }) = blocks.last_mut() {
				if w == "in" && !*in_pattern {
					*in_pattern = true;
					*cmd_pos = true;
					return;
				}
				if w == "esac" && (*in_pattern || *cmd_pos) {
					blocks.pop();
					*cmd_pos = false;
					return;
				}
				if *in_pattern {
					return;
				}
			}

			if *cmd_pos {
				match w.as_str() {
					"if" => {
						blocks.push(PosixBlock::If);
						*cmd_pos = true;
						return;
					},
					"then" | "else" | "elif" | "do" | "!" | "time" => {
						*cmd_pos = true;
						return;
					},
					"fi" => {
						if matches!(blocks.last(), Some(PosixBlock::If)) {
							blocks.pop();
						}
						*cmd_pos = false;
						return;
					},
					"for" | "while" | "until" | "select" => {
						blocks.push(PosixBlock::Loop);
						*cmd_pos = matches!(w.as_str(), "while" | "until");
						return;
					},
					"done" => {
						if matches!(blocks.last(), Some(PosixBlock::Loop)) {
							blocks.pop();
						}
						*cmd_pos = false;
						return;
					},
					"case" => {
						blocks.push(PosixBlock::Case { in_pattern: false });
						*cmd_pos = false;
						return;
					},
					"[[" => {
						blocks.push(PosixBlock::DoubleBracket);
						*cmd_pos = false;
						return;
					},
					_ => {},
				}
			} else if w == "]]" && matches!(blocks.last(), Some(PosixBlock::DoubleBracket)) {
				blocks.pop();
				return;
			}
		}

		// Variable assignment at command position keeps command position open.
		if *cmd_pos && !quoted && is_env_assignment(ShellDialect::Bash, &w) {
			return;
		}
		*cmd_pos = false;
	};

	while i < bytes.len() {
		let b = bytes[i];

		if in_comment {
			if b == b'\n' {
				in_comment = false;
				i += 1;
				i = consume_heredocs(input, i, &mut pending_heredocs);
				cmd_pos = true;
			} else {
				i += 1;
			}
			continue;
		}

		if esc {
			esc = false;
			if b == b'\n' {
				// Line continuation (`\<newline>`): does not flush word or end
				// command.
				i += 1;
				continue;
			}
			word.push(b as char);
			word_quoted = true;
			i += 1;
			continue;
		}

		if in_sq {
			if b == b'\'' {
				in_sq = false;
			}
			i += 1;
			continue;
		}

		if in_dq {
			match b {
				b'\\' => esc = true,
				b'"' => in_dq = false,
				_ => {},
			}
			i += 1;
			continue;
		}

		match b {
			b' ' | b'\t' | b'\r' => {
				flush_word(&mut word, &mut word_quoted, &mut cmd_pos, &mut blocks, &mut trailing_op);
				i += 1;
			},
			b'\n' => {
				flush_word(&mut word, &mut word_quoted, &mut cmd_pos, &mut blocks, &mut trailing_op);
				cmd_pos = true;
				i += 1;
				i = consume_heredocs(input, i, &mut pending_heredocs);
			},
			b'#' if word.is_empty() => {
				in_comment = true;
				i += 1;
			},
			b'\'' => {
				in_sq = true;
				word_quoted = true;
				trailing_op = false;
				if word.is_empty() {
					word.push('\'');
				}
				i += 1;
			},
			b'"' => {
				in_dq = true;
				word_quoted = true;
				trailing_op = false;
				if word.is_empty() {
					word.push('"');
				}
				i += 1;
			},
			b'\\' => {
				esc = true;
				word_quoted = true;
				trailing_op = false;
				i += 1;
			},
			b'$' if bytes.get(i + 1) == Some(&b'{') => {
				blocks.push(PosixBlock::Brace);
				trailing_op = false;
				word.push_str("${");
				i += 2;
			},
			b'$' if bytes.get(i + 1) == Some(&b'(') => {
				blocks.push(PosixBlock::Paren);
				trailing_op = false;
				word.push_str("$(");
				i += 2;
			},
			b'{' => {
				if word.is_empty() {
					blocks.push(PosixBlock::Brace);
					cmd_pos = true;
					trailing_op = false;
				} else {
					word.push('{');
				}
				i += 1;
			},
			b'}' => {
				flush_word(&mut word, &mut word_quoted, &mut cmd_pos, &mut blocks, &mut trailing_op);
				if matches!(blocks.last(), Some(PosixBlock::Brace)) {
					blocks.pop();
				}
				cmd_pos = false;
				trailing_op = false;
				i += 1;
			},
			b'(' => {
				flush_word(&mut word, &mut word_quoted, &mut cmd_pos, &mut blocks, &mut trailing_op);
				blocks.push(PosixBlock::Paren);
				cmd_pos = true;
				trailing_op = false;
				i += 1;
			},
			b')' => {
				flush_word(&mut word, &mut word_quoted, &mut cmd_pos, &mut blocks, &mut trailing_op);
				match blocks.last_mut() {
					Some(PosixBlock::Paren) => {
						blocks.pop();
						cmd_pos = false;
					},
					Some(PosixBlock::Case { in_pattern }) if *in_pattern => {
						*in_pattern = false;
						cmd_pos = true;
					},
					_ => {},
				}
				trailing_op = false;
				i += 1;
			},
			b';' => {
				flush_word(&mut word, &mut word_quoted, &mut cmd_pos, &mut blocks, &mut trailing_op);
				let next = bytes.get(i + 1).copied();
				if matches!(next, Some(b';' | b'&' | b'|')) {
					if let Some(PosixBlock::Case { in_pattern }) = blocks.last_mut() {
						*in_pattern = true;
					}
					i += 2;
					if bytes.get(i) == Some(&b'&') {
						i += 1;
					}
				} else {
					i += 1;
				}
				cmd_pos = true;
				trailing_op = false;
			},
			b'|' => {
				flush_word(&mut word, &mut word_quoted, &mut cmd_pos, &mut blocks, &mut trailing_op);
				if matches!(bytes.get(i + 1), Some(b'|' | b'&')) {
					i += 2;
				} else {
					i += 1;
				}
				cmd_pos = true;
				trailing_op = true;
			},
			b'&' => {
				flush_word(&mut word, &mut word_quoted, &mut cmd_pos, &mut blocks, &mut trailing_op);
				if bytes.get(i + 1) == Some(&b'&') {
					i += 2;
					cmd_pos = true;
					trailing_op = true;
				} else {
					i += 1;
					cmd_pos = true;
					trailing_op = false;
				}
			},
			b'<' if bytes.get(i + 1) == Some(&b'<') => {
				flush_word(&mut word, &mut word_quoted, &mut cmd_pos, &mut blocks, &mut trailing_op);
				if bytes.get(i + 2) == Some(&b'<') {
					// Here-string (`<<<`), not a heredoc.
					i += 3;
				} else {
					i += 2;
					let strip_tabs = if bytes.get(i) == Some(&b'-') {
						i += 1;
						true
					} else {
						false
					};
					while matches!(bytes.get(i), Some(b' ' | b'\t')) {
						i += 1;
					}
					let (delim, next_i) = read_heredoc_delim(input, i);
					i = next_i;
					if !delim.is_empty() {
						pending_heredocs.push((delim, strip_tabs));
					}
				}
				trailing_op = false;
			},
			_ => {
				// Advance by one UTF-8 scalar value.
				let ch = input[i..].chars().next().unwrap_or(' ');
				word.push(ch);
				trailing_op = false;
				i += ch.len_utf8();
			},
		}
	}

	flush_word(&mut word, &mut word_quoted, &mut cmd_pos, &mut blocks, &mut trailing_op);

	!in_sq && !in_dq && !esc && blocks.is_empty() && pending_heredocs.is_empty() && !trailing_op
}

fn read_heredoc_delim(input: &str, mut i: usize) -> (String, usize) {
	let bytes = input.as_bytes();
	let mut delim = String::new();
	let mut in_sq = false;
	let mut in_dq = false;
	while i < bytes.len() {
		let b = bytes[i];
		if in_sq {
			if b == b'\'' {
				in_sq = false;
			} else {
				let ch = input[i..].chars().next().unwrap_or(' ');
				delim.push(ch);
				i += ch.len_utf8();
				continue;
			}
			i += 1;
		} else if in_dq {
			if b == b'"' {
				in_dq = false;
				i += 1;
			} else if b == b'\\' && i + 1 < bytes.len() {
				i += 1;
				let ch = input[i..].chars().next().unwrap_or(' ');
				delim.push(ch);
				i += ch.len_utf8();
			} else {
				let ch = input[i..].chars().next().unwrap_or(' ');
				delim.push(ch);
				i += ch.len_utf8();
			}
		} else {
			match b {
				b' ' | b'\t' | b'\n' | b'\r' | b';' | b'|' | b'&' | b'(' | b')' | b'<' | b'>' => {
					break;
				},
				b'\'' => {
					in_sq = true;
					i += 1;
				},
				b'"' => {
					in_dq = true;
					i += 1;
				},
				b'\\' if i + 1 < bytes.len() => {
					i += 1;
					let ch = input[i..].chars().next().unwrap_or(' ');
					delim.push(ch);
					i += ch.len_utf8();
				},
				_ => {
					let ch = input[i..].chars().next().unwrap_or(' ');
					delim.push(ch);
					i += ch.len_utf8();
				},
			}
		}
	}
	(delim, i)
}

fn consume_heredocs(input: &str, mut i: usize, pending: &mut Vec<(String, bool)>) -> usize {
	while !pending.is_empty() && i < input.len() {
		let line_end = input[i..].find('\n').map_or(input.len(), |off| i + off);
		let line_slice = &input[i..line_end];
		let raw_line = line_slice.strip_suffix('\r').unwrap_or(line_slice);
		let (delim, strip_tabs) = &pending[0];
		let candidate = if *strip_tabs {
			raw_line.trim_start_matches('\t')
		} else {
			raw_line
		};
		i = if line_end < input.len() {
			line_end + 1
		} else {
			input.len()
		};
		if candidate == delim {
			pending.remove(0);
		}
	}
	i
}

fn is_complete_fish(input: &str) -> bool {
	let mut in_sq = false;
	let mut in_dq = false;
	let mut esc = false;
	let mut in_comment = false;
	let mut cmd_pos = true;
	let mut prev_was_else = false;
	let mut word = String::new();
	let mut word_quoted = false;
	let mut block_depth: usize = 0;
	let mut paren_depth: usize = 0;
	let mut brace_depth: usize = 0;
	let mut trailing_op = false;

	let flush_word = |word: &mut String,
	                  word_quoted: &mut bool,
	                  cmd_pos: &mut bool,
	                  prev_was_else: &mut bool,
	                  block_depth: &mut usize,
	                  trailing_op: &mut bool| {
		if word.is_empty() {
			return;
		}
		let w = std::mem::take(word);
		let quoted = std::mem::replace(word_quoted, false);
		*trailing_op = false;

		if !quoted && *cmd_pos {
			match w.as_str() {
				"if" => {
					if !*prev_was_else {
						*block_depth += 1;
					}
					*prev_was_else = false;
					*cmd_pos = true;
					return;
				},
				"for" | "while" | "switch" | "begin" | "function" => {
					*block_depth += 1;
					*prev_was_else = false;
					*cmd_pos = w == "begin";
					return;
				},
				"else" => {
					*prev_was_else = true;
					*cmd_pos = true;
					return;
				},
				"end" => {
					*block_depth = block_depth.saturating_sub(1);
					*prev_was_else = false;
					*cmd_pos = false;
					return;
				},
				"and" | "or" | "not" => {
					*prev_was_else = false;
					*cmd_pos = true;
					return;
				},
				_ => {},
			}
		}
		*prev_was_else = false;
		if *cmd_pos && !quoted && is_env_assignment(ShellDialect::Fish, &w) {
			return;
		}
		*cmd_pos = false;
	};

	let mut chars = input.chars().peekable();
	while let Some(ch) = chars.next() {
		if in_comment {
			if ch == '\n' {
				in_comment = false;
				cmd_pos = true;
				prev_was_else = false;
			}
			continue;
		}
		if esc {
			esc = false;
			if ch == '\n' {
				continue;
			}
			word.push(ch);
			word_quoted = true;
			continue;
		}
		if in_sq {
			if ch == '\\' {
				esc = true;
			} else if ch == '\'' {
				in_sq = false;
			}
			continue;
		}
		if in_dq {
			if ch == '\\' {
				esc = true;
			} else if ch == '"' {
				in_dq = false;
			}
			continue;
		}
		match ch {
			' ' | '\t' | '\r' => {
				flush_word(
					&mut word,
					&mut word_quoted,
					&mut cmd_pos,
					&mut prev_was_else,
					&mut block_depth,
					&mut trailing_op,
				);
			},
			'\n' | ';' => {
				flush_word(
					&mut word,
					&mut word_quoted,
					&mut cmd_pos,
					&mut prev_was_else,
					&mut block_depth,
					&mut trailing_op,
				);
				cmd_pos = true;
				prev_was_else = false;
				trailing_op = false;
			},
			'#' if word.is_empty() => in_comment = true,
			'\'' => {
				in_sq = true;
				word_quoted = true;
				trailing_op = false;
			},
			'"' => {
				in_dq = true;
				word_quoted = true;
				trailing_op = false;
			},
			'\\' => {
				esc = true;
				word_quoted = true;
				trailing_op = false;
			},
			'(' => {
				flush_word(
					&mut word,
					&mut word_quoted,
					&mut cmd_pos,
					&mut prev_was_else,
					&mut block_depth,
					&mut trailing_op,
				);
				paren_depth += 1;
				cmd_pos = true;
				trailing_op = false;
			},
			')' => {
				flush_word(
					&mut word,
					&mut word_quoted,
					&mut cmd_pos,
					&mut prev_was_else,
					&mut block_depth,
					&mut trailing_op,
				);
				paren_depth = paren_depth.saturating_sub(1);
				cmd_pos = false;
				trailing_op = false;
			},
			'{' => {
				brace_depth += 1;
				trailing_op = false;
			},
			'}' => {
				brace_depth = brace_depth.saturating_sub(1);
				trailing_op = false;
			},
			'|' => {
				flush_word(
					&mut word,
					&mut word_quoted,
					&mut cmd_pos,
					&mut prev_was_else,
					&mut block_depth,
					&mut trailing_op,
				);
				if chars.peek() == Some(&'|') {
					chars.next();
				}
				cmd_pos = true;
				trailing_op = true;
			},
			'&' => {
				flush_word(
					&mut word,
					&mut word_quoted,
					&mut cmd_pos,
					&mut prev_was_else,
					&mut block_depth,
					&mut trailing_op,
				);
				if chars.peek() == Some(&'&') {
					chars.next();
					cmd_pos = true;
					trailing_op = true;
				} else {
					cmd_pos = true;
					trailing_op = false;
				}
			},
			_ => {
				word.push(ch);
				trailing_op = false;
			},
		}
	}

	flush_word(
		&mut word,
		&mut word_quoted,
		&mut cmd_pos,
		&mut prev_was_else,
		&mut block_depth,
		&mut trailing_op,
	);

	!in_sq
		&& !in_dq
		&& !esc
		&& block_depth == 0
		&& paren_depth == 0
		&& brace_depth == 0
		&& !trailing_op
}

fn is_complete_powershell(input: &str) -> bool {
	let mut in_sq = false;
	let mut in_dq = false;
	let mut here_quote: Option<char> = None;
	let mut esc = false;
	let mut in_comment = false;
	let mut paren_depth: usize = 0;
	let mut brace_depth: usize = 0;
	let mut bracket_depth: usize = 0;
	let mut trailing_op = false;
	let mut at_line_start = true;
	let mut token_start = true;

	let bytes = input.as_bytes();
	let mut i = 0;

	while i < bytes.len() {
		let b = bytes[i];

		if let Some(q) = here_quote {
			if at_line_start && b == q as u8 && bytes.get(i + 1) == Some(&b'@') {
				here_quote = None;
				at_line_start = false;
				i += 2;
				continue;
			}
			at_line_start = b == b'\n';
			i += 1;
			continue;
		}

		if in_comment {
			if b == b'\n' {
				in_comment = false;
				at_line_start = true;
				token_start = true;
			}
			i += 1;
			continue;
		}

		if esc {
			esc = false;
			if b == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
				at_line_start = true;
				i += 2;
				continue;
			}
			at_line_start = b == b'\n';
			i += 1;
			continue;
		}

		if in_sq {
			if b == b'\'' {
				if bytes.get(i + 1) == Some(&b'\'') {
					i += 2;
					continue;
				}
				in_sq = false;
			}
			at_line_start = b == b'\n';
			i += 1;
			continue;
		}

		if in_dq {
			match b {
				b'`' => esc = true,
				b'"' => in_dq = false,
				_ => {},
			}
			at_line_start = b == b'\n';
			i += 1;
			continue;
		}

		match b {
			b' ' | b'\t' | b'\r' => {
				token_start = true;
				i += 1;
			},
			b'\n' => {
				at_line_start = true;
				token_start = true;
				i += 1;
			},
			b'#' if token_start => {
				in_comment = true;
				i += 1;
			},
			b'@'
				if matches!(bytes.get(i + 1), Some(b'\'' | b'"'))
					&& matches!(bytes.get(i + 2), Some(b'\n' | b'\r')) =>
			{
				here_quote = Some(bytes[i + 1] as char);
				trailing_op = false;
				token_start = false;
				at_line_start = false;
				i += 2;
			},
			b'\'' => {
				in_sq = true;
				trailing_op = false;
				token_start = false;
				at_line_start = false;
				i += 1;
			},
			b'"' => {
				in_dq = true;
				trailing_op = false;
				token_start = false;
				at_line_start = false;
				i += 1;
			},
			b'`' => {
				esc = true;
				trailing_op = false;
				token_start = false;
				at_line_start = false;
				i += 1;
			},
			b'(' => {
				paren_depth += 1;
				trailing_op = false;
				token_start = true;
				at_line_start = false;
				i += 1;
			},
			b')' => {
				paren_depth = paren_depth.saturating_sub(1);
				trailing_op = false;
				token_start = false;
				at_line_start = false;
				i += 1;
			},
			b'{' => {
				brace_depth += 1;
				trailing_op = false;
				token_start = true;
				at_line_start = false;
				i += 1;
			},
			b'}' => {
				brace_depth = brace_depth.saturating_sub(1);
				trailing_op = false;
				token_start = false;
				at_line_start = false;
				i += 1;
			},
			b'[' => {
				bracket_depth += 1;
				trailing_op = false;
				token_start = true;
				at_line_start = false;
				i += 1;
			},
			b']' => {
				bracket_depth = bracket_depth.saturating_sub(1);
				trailing_op = false;
				token_start = false;
				at_line_start = false;
				i += 1;
			},
			b'|' => {
				if bytes.get(i + 1) == Some(&b'|') {
					i += 2;
				} else {
					i += 1;
				}
				trailing_op = true;
				token_start = true;
				at_line_start = false;
			},
			b'&' if bytes.get(i + 1) == Some(&b'&') => {
				i += 2;
				trailing_op = true;
				token_start = true;
				at_line_start = false;
			},
			_ => {
				let ch = input[i..].chars().next().unwrap_or(' ');
				trailing_op = false;
				token_start = false;
				at_line_start = false;
				i += ch.len_utf8();
			},
		}
	}

	!in_sq
		&& !in_dq
		&& here_quote.is_none()
		&& !esc
		&& paren_depth == 0
		&& brace_depth == 0
		&& bracket_depth == 0
		&& !trailing_op
}

fn is_complete_brackets(input: &str, sq_escapes: bool) -> bool {
	let mut in_sq = false;
	let mut in_dq = false;
	let mut esc = false;
	let mut in_comment = false;
	let mut paren_depth: usize = 0;
	let mut brace_depth: usize = 0;
	let mut bracket_depth: usize = 0;
	let mut trailing_op = false;
	let mut token_start = true;

	let mut chars = input.chars().peekable();
	while let Some(ch) = chars.next() {
		if in_comment {
			if ch == '\n' {
				in_comment = false;
				token_start = true;
			}
			continue;
		}
		if esc {
			esc = false;
			continue;
		}
		if in_sq {
			if sq_escapes && ch == '\\' {
				esc = true;
			} else if ch == '\'' {
				in_sq = false;
			}
			continue;
		}
		if in_dq {
			if ch == '\\' {
				esc = true;
			} else if ch == '"' {
				in_dq = false;
			}
			continue;
		}
		match ch {
			' ' | '\t' | '\r' | '\n' => token_start = true,
			'#' if token_start => in_comment = true,
			'\'' => {
				in_sq = true;
				trailing_op = false;
				token_start = false;
			},
			'"' => {
				in_dq = true;
				trailing_op = false;
				token_start = false;
			},
			'\\' => {
				esc = true;
				trailing_op = false;
				token_start = false;
			},
			'(' => {
				paren_depth += 1;
				trailing_op = false;
				token_start = true;
			},
			')' => {
				paren_depth = paren_depth.saturating_sub(1);
				trailing_op = false;
				token_start = false;
			},
			'{' => {
				brace_depth += 1;
				trailing_op = false;
				token_start = true;
			},
			'}' => {
				brace_depth = brace_depth.saturating_sub(1);
				trailing_op = false;
				token_start = false;
			},
			'[' => {
				bracket_depth += 1;
				trailing_op = false;
				token_start = true;
			},
			']' => {
				bracket_depth = bracket_depth.saturating_sub(1);
				trailing_op = false;
				token_start = false;
			},
			'|' => {
				if chars.peek() == Some(&'|') {
					chars.next();
				}
				trailing_op = true;
				token_start = true;
			},
			'&' if chars.peek() == Some(&'&') => {
				chars.next();
				trailing_op = true;
				token_start = true;
			},
			_ => {
				trailing_op = false;
				token_start = false;
			},
		}
	}

	!in_sq
		&& !in_dq
		&& !esc
		&& paren_depth == 0
		&& brace_depth == 0
		&& bracket_depth == 0
		&& !trailing_op
}

fn is_complete_xonsh(input: &str) -> bool {
	if !is_complete_brackets(input, true) {
		return false;
	}
	// Single-line Python/xonsh compound header ending with `:` expects an
	// indented body on the next line.
	let trimmed = input.trim();
	if !trimmed.contains('\n') && trimmed.ends_with(':') {
		let first = trimmed.split_whitespace().next().unwrap_or("");
		if matches!(first, "if" | "for" | "while" | "def" | "class" | "with" | "try") {
			return false;
		}
	}
	true
}

// ---------------------------------------------------------------------------
// Step A: ACP agent CLI resolution
// ---------------------------------------------------------------------------

fn resolve_acp(
	dialect: ShellDialect,
	line: &str,
	defs: &ShellDefs,
	acp_exe: &str,
	acp_clis: &[String],
) -> Option<ResolvedCommand> {
	if dialect == ShellDialect::PowerShell {
		return resolve_acp_powershell(line, defs, acp_exe, acp_clis);
	}
	resolve_acp_unix(dialect, line, defs, acp_exe, acp_clis)
}

fn resolve_acp_unix(
	dialect: ShellDialect,
	line: &str,
	defs: &ShellDefs,
	acp_exe: &str,
	acp_clis: &[String],
) -> Option<ResolvedCommand> {
	let mut words = tokenize(dialect, line, true)?;
	let mut envs: Vec<String> = Vec::new();
	let mut seen: HashSet<String> = HashSet::default();
	let mut no_alias = false;
	let mut no_func = false;
	let mut depth: usize = 0;
	let mut matched_cli: Option<String> = None;

	while !words.is_empty() {
		while !words.is_empty() && is_env_assignment(dialect, &words[0]) {
			if is_tern_tsp_zero(dialect, &words[0]) {
				return None;
			}
			envs.push(words.remove(0));
		}
		if words.is_empty() {
			return None;
		}
		let tok = words[0].clone();

		// `command [--]` bypasses aliases and functions; flags like `-v`/`-p`
		// abort.
		if matches!(dialect, ShellDialect::Zsh | ShellDialect::Bash | ShellDialect::Fish)
			&& tok == "command"
			&& (no_alias || !defs.aliases.contains_key("command"))
		{
			words.remove(0);
			if words.is_empty() {
				return None;
			}
			if words[0] == "--" {
				words.remove(0);
				if words.is_empty() {
					return None;
				}
			} else if words[0].starts_with('-') {
				return None;
			}
			no_alias = true;
			no_func = true;
			continue;
		}

		// `env` bypasses aliases and functions; flags like `env -i` abort.
		if tok == "env"
			&& (no_alias || !defs.aliases.contains_key("env"))
			&& (no_func || !defs.wrappers.contains_key("env"))
		{
			words.remove(0);
			if words.is_empty() || words[0].starts_with('-') {
				return None;
			}
			no_alias = true;
			no_func = true;
			continue;
		}

		// Zsh `nocorrect` precommand modifier.
		if dialect == ShellDialect::Zsh
			&& tok == "nocorrect"
			&& (no_alias || !defs.aliases.contains_key("nocorrect"))
		{
			words.remove(0);
			continue;
		}

		// Alias expansion.
		if !no_alias
			&& depth < MAX_EXPANSION_DEPTH
			&& !has_unix_quote_or_escape(&tok)
			&& !seen.contains(&tok)
			&& let Some(body) = defs.aliases.get(&tok)
		{
			let mut exp = tokenize(dialect, body, false)?;
			seen.insert(tok);
			depth += 1;
			exp.extend(words.drain(1..));
			words = exp;
			continue;
		}

		// Single-command wrapper function unwrapping.
		if !no_func
			&& depth < MAX_EXPANSION_DEPTH
			&& !has_unix_quote_or_escape(&tok)
			&& !seen.contains(&tok)
			&& let Some(body) = defs.wrappers.get(&tok)
		{
			let trimmed = trim_wrapper_body(body)?;
			// Recognize Tern's legacy shell shim if still present in definitions.
			if (trimmed == format!("_ksi_acp {tok} \"$@\"")
				|| trimmed == format!("__ksi_acp {tok} $argv"))
				&& let Some(cli) = match_unix_cli(dialect, &tok, acp_clis)
			{
				matched_cli = Some(cli);
				words.remove(0);
				break;
			}
			let mut exp = tokenize(dialect, trimmed, false)?;
			let forwards_args = is_unix_forwarding_arg(dialect, exp.last()?);
			if forwards_args {
				exp.pop();
				if exp.is_empty() || has_positional_param(&exp) {
					return None;
				}
				exp.extend(words.drain(1..));
			} else if words.len() != 1 || has_positional_param(&exp) {
				return None;
			}
			words = exp;
			seen.insert(tok);
			depth += 1;
			continue;
		}

		// Match unquoted command word against ACP CLIs.
		let cmd = unquote(dialect, &tok);
		let cli = match_unix_cli(dialect, &cmd, acp_clis)?;
		matched_cli = Some(cli);
		words.remove(0);
		break;
	}

	let cli = matched_cli?;
	let quoted_exe = shell_quote(dialect, acp_exe);
	let mut parts = envs;
	match dialect {
		ShellDialect::Zsh | ShellDialect::Bash | ShellDialect::Fish => {
			parts.push("command".to_owned());
			parts.push(quoted_exe);
		},
		ShellDialect::Nu => {
			parts.push(format!("^{quoted_exe}"));
		},
		ShellDialect::Xonsh => {
			parts.push(quoted_exe);
		},
		ShellDialect::PowerShell => unreachable!("handled by resolve_acp_powershell"),
	}
	parts.push("acp".to_owned());
	parts.push(format!("--typed={cli}"));
	parts.extend(words);

	Some(ResolvedCommand {
		history_line: line.to_owned(),
		exec_line:    parts.join(" "),
		no_aliases:   true,
		rewritten:    true,
		lens_cmdline: None,
	})
}

fn resolve_acp_powershell(
	line: &str,
	defs: &ShellDefs,
	acp_exe: &str,
	acp_clis: &[String],
) -> Option<ResolvedCommand> {
	let mut words = tokenize_powershell(line, true)?;
	let mut envs: Vec<(String, String)> = Vec::new();
	let mut seen: HashSet<String> = HashSet::default();
	let mut depth: usize = 0;
	let mut matched_cli: Option<String> = None;

	while depth <= MAX_EXPANSION_DEPTH && !words.is_empty() {
		while !words.is_empty()
			&& let Some((name, rhs)) = parse_ps_env_assignment(&words[0])
		{
			if name.eq_ignore_ascii_case("TERN_TSP") && matches!(rhs, "0" | "'0'" | "\"0\"") {
				return None;
			}
			let name = name.to_owned();
			let full = words.remove(0);
			envs.push((name, full));
		}
		if words.is_empty() {
			return None;
		}

		if words[0] == "&" {
			words.remove(0);
			if words.is_empty() {
				return None;
			}
		}

		// `& (Get-Command <cli> -CommandType Application)[0]` idiom.
		if let Some(cli) = parse_ps_get_command_cli(&words[0], acp_clis) {
			matched_cli = Some(cli);
			words.remove(0);
			break;
		}

		let name = unquote_powershell(&words[0]);
		if name.is_empty() {
			return None;
		}
		let key = name.to_ascii_lowercase();
		let has_path = name.contains('/') || name.contains('\\') || name.contains(':');

		if !has_path && depth < MAX_EXPANSION_DEPTH && !seen.contains(&key) {
			if let Some(body) = lookup_ci(&defs.aliases, &key) {
				let mut exp = tokenize_powershell(body, false)?;
				seen.insert(key);
				depth += 1;
				exp.extend(words.drain(1..));
				words = exp;
				continue;
			}

			if let Some(body) = lookup_ci(&defs.wrappers, &key) {
				let unwrapped = unwrap_ps_wrapper_body(body)?;
				let mut exp = tokenize_powershell(&unwrapped, false)?;
				let mut fn_envs = Vec::new();
				while !exp.is_empty()
					&& let Some((ename, rhs)) = parse_ps_env_assignment(&exp[0])
				{
					if ename.eq_ignore_ascii_case("TERN_TSP") && matches!(rhs, "0" | "'0'" | "\"0\"") {
						return None;
					}
					let ename = ename.to_owned();
					let full = exp.remove(0);
					fn_envs.push((ename, full));
				}
				if exp.is_empty() {
					return None;
				}
				let forwards_args = exp.last().is_some_and(|t| t.eq_ignore_ascii_case("@args"));
				if forwards_args {
					exp.pop();
					if exp.is_empty() || has_ps_args_ref(&exp) {
						return None;
					}
					exp.extend(words.drain(1..));
				} else if words.len() != 1 || has_ps_args_ref(&exp) {
					return None;
				}
				words = exp;
				envs.extend(fn_envs);
				seen.insert(key);
				depth += 1;
				continue;
			}
		}

		let cli = match_ps_cli(&name, acp_clis)?;
		matched_cli = Some(cli);
		words.remove(0);
		break;
	}

	let cli = matched_cli?;
	let quoted_exe = shell_quote(ShellDialect::PowerShell, acp_exe);
	let mut invoke = format!("& {quoted_exe} acp '--typed={cli}'");
	if !words.is_empty() {
		invoke.push(' ');
		invoke.push_str(&words.join(" "));
	}
	let exec_line = wrap_ps_scoped_envs(&envs, &invoke);

	Some(ResolvedCommand {
		history_line: line.to_owned(),
		exec_line,
		no_aliases: true,
		rewritten: true,
		lens_cmdline: None,
	})
}

/// Recognizes `(Get-Command <cli> -CommandType Application)` (and `[0]`,
/// `gcm`, `-Type`, `-Name`, `-ErrorAction`/`-ea` variants).
fn parse_ps_get_command_cli(expr: &str, acp_clis: &[String]) -> Option<String> {
	let trimmed = expr.trim();
	let inner = trimmed
		.strip_suffix("[0]")
		.unwrap_or(trimmed)
		.strip_prefix('(')?
		.strip_suffix(')')?
		.trim();
	let toks = tokenize_ps_command(inner)?;
	if toks.len() < 2 {
		return None;
	}
	let head = unquote_powershell(&toks[0]).to_ascii_lowercase();
	if head != "get-command" && head != "gcm" {
		return None;
	}

	let mut target: Option<String> = None;
	let mut saw_app = false;
	let mut i = 1;
	while i < toks.len() {
		let tok = &toks[i];
		if let Some(param) = tok.strip_prefix('-') {
			let (pname, inline_arg) = match param.split_once(':') {
				Some((p, a)) => (p.to_ascii_lowercase(), Some(a)),
				None => (param.to_ascii_lowercase(), None),
			};
			match pname.as_str() {
				"commandtype" | "type" => {
					let arg = if let Some(a) = inline_arg {
						unquote_powershell(a)
					} else {
						i += 1;
						unquote_powershell(toks.get(i)?)
					};
					if !arg.eq_ignore_ascii_case("application") {
						return None;
					}
					saw_app = true;
				},
				"name" => {
					if target.is_some() {
						return None;
					}
					let arg = if let Some(a) = inline_arg {
						unquote_powershell(a)
					} else {
						i += 1;
						unquote_powershell(toks.get(i)?)
					};
					target = Some(arg);
				},
				"erroraction" | "ea" => {
					if inline_arg.is_none() {
						i += 1;
						if i >= toks.len() {
							return None;
						}
					}
				},
				_ => return None,
			}
		} else if target.is_none() {
			target = Some(unquote_powershell(tok));
		} else {
			return None;
		}
		i += 1;
	}

	if !saw_app {
		return None;
	}
	match_ps_cli(target.as_deref()?, acp_clis)
}

/// Normalizes a single-command PowerShell wrapper body (including optional
/// `try { <cmd> } finally { ... }` without catch clauses) into a single line
/// suitable for [`tokenize_powershell`].
fn unwrap_ps_wrapper_body(body: &str) -> Option<String> {
	let lines: Vec<&str> = body
		.lines()
		.map(str::trim)
		.filter(|l| !l.is_empty() && !l.starts_with('#'))
		.collect();
	if lines.is_empty() {
		return None;
	}
	let joined = lines.join("; ");
	let trimmed = joined.trim().trim_end_matches(';').trim();
	// Support `$env:FOO = '1'; try { claude @args } finally { ... }`.
	if let Some(try_pos) = find_ps_try_keyword(trimmed) {
		let prefix = trimmed[..try_pos].trim().trim_end_matches(';').trim();
		let rest = trimmed[try_pos + 3..].trim_start();
		let after_open = rest.strip_prefix('{')?;
		let close_idx = after_open.find('}')?;
		let try_body = after_open[..close_idx].trim();
		let after_try = after_open[close_idx + 1..].trim_start();
		// Reject catch clauses; require `finally { ... }`.
		if !after_try.to_ascii_lowercase().starts_with("finally") {
			return None;
		}
		if prefix.is_empty() {
			return Some(try_body.to_owned());
		}
		return Some(format!("{prefix}; {try_body}"));
	}
	Some(trimmed.to_owned())
}

fn find_ps_try_keyword(s: &str) -> Option<usize> {
	let lower = s.to_ascii_lowercase();
	let mut search_from = 0;
	while let Some(rel) = lower[search_from..].find("try") {
		let idx = search_from + rel;
		let before_ok = idx == 0 || matches!(lower.as_bytes()[idx - 1], b';' | b' ' | b'\t');
		let after_idx = idx + 3;
		let after_ok = lower[after_idx..].trim_start().starts_with('{');
		if before_ok && after_ok {
			return Some(idx);
		}
		search_from = after_idx;
	}
	None
}

fn wrap_ps_scoped_envs(envs: &[(String, String)], invoke: &str) -> String {
	if envs.is_empty() {
		return invoke.to_owned();
	}
	let mut unique_names: Vec<&str> = Vec::new();
	let mut seen_lower: HashSet<String> = HashSet::default();
	for (name, _) in envs {
		let lower = name.to_ascii_lowercase();
		if seen_lower.insert(lower) {
			unique_names.push(name);
		}
	}

	let mut save = Vec::with_capacity(unique_names.len());
	let mut restore = Vec::with_capacity(unique_names.len());
	for (k, name) in unique_names.iter().enumerate() {
		let env_lit = format!("'Env:{}'", name.replace('\'', "''"));
		save.push(format!(
			"$__ka_h{k} = Test-Path -LiteralPath {env_lit}; $__ka_v{k} = if ($__ka_h{k}) {{ \
			 (Get-Item -LiteralPath {env_lit}).Value }} else {{ $null }}"
		));
		restore.push(format!(
			"if ($__ka_h{k}) {{ Set-Item -LiteralPath {env_lit} -Value $__ka_v{k} }} else {{ \
			 Remove-Item -LiteralPath {env_lit} -ErrorAction Ignore }}"
		));
	}

	let apply: Vec<&str> = envs.iter().map(|(_, text)| text.as_str()).collect();
	format!(
		"{}; try {{ {}; {invoke} }} finally {{ {} }}",
		save.join("; "),
		apply.join("; "),
		restore.join("; "),
	)
}

fn match_unix_cli(dialect: ShellDialect, cmd: &str, acp_clis: &[String]) -> Option<String> {
	let candidate = if dialect == ShellDialect::Nu {
		cmd.strip_prefix('^').unwrap_or(cmd)
	} else {
		cmd
	};
	for cli in acp_clis {
		if candidate == cli {
			return Some(cli.clone());
		}
		// Absolute path `/*/<cli>` (requires at least one directory component).
		if candidate.starts_with('/')
			&& candidate[1..].contains('/')
			&& candidate.rsplit('/').next() == Some(cli.as_str())
		{
			return Some(cli.clone());
		}
	}
	None
}

fn match_ps_cli(name: &str, acp_clis: &[String]) -> Option<String> {
	let lower = name.to_ascii_lowercase();
	let leaf = if is_rooted_windows_or_unix_path(&lower) {
		lower.rsplit(['/', '\\']).next().unwrap_or(&lower)
	} else if lower.contains('/') || lower.contains('\\') {
		return None;
	} else {
		lower.as_str()
	};
	let stem = leaf
		.strip_suffix(".exe")
		.or_else(|| leaf.strip_suffix(".cmd"))
		.or_else(|| leaf.strip_suffix(".bat"))
		.unwrap_or(leaf);
	for cli in acp_clis {
		if stem.eq_ignore_ascii_case(cli) {
			return Some(cli.clone());
		}
	}
	None
}

fn is_rooted_windows_or_unix_path(path: &str) -> bool {
	let b = path.as_bytes();
	if b.first() == Some(&b'/') {
		return path[1..].contains('/');
	}
	if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/') {
		return true;
	}
	path.starts_with("\\\\")
}

// ---------------------------------------------------------------------------
// Step B: SSH routing
// ---------------------------------------------------------------------------

fn resolve_ssh(
	dialect: ShellDialect,
	line: &str,
	defs: &ShellDefs,
	ssh_exe: &str,
) -> Option<ResolvedCommand> {
	let mut words = tokenize(dialect, line, true)?;
	let mut unix_envs: Vec<String> = Vec::new();
	let mut ps_envs: Vec<(String, String)> = Vec::new();
	let mut seen: HashSet<String> = HashSet::default();
	let mut no_alias = false;
	let mut no_func = false;
	let mut depth: usize = 0;

	while !words.is_empty() {
		if dialect == ShellDialect::PowerShell {
			while !words.is_empty()
				&& let Some((name, _)) = parse_ps_env_assignment(&words[0])
			{
				let name = name.to_owned();
				let full = words.remove(0);
				ps_envs.push((name, full));
			}
			if words.is_empty() {
				return None;
			}
			if words[0] == "&" {
				words.remove(0);
				if words.is_empty() {
					return None;
				}
			}
		} else {
			while !words.is_empty() && is_env_assignment(dialect, &words[0]) {
				unix_envs.push(words.remove(0));
			}
			if words.is_empty() {
				return None;
			}
		}

		let tok = words[0].clone();

		if matches!(dialect, ShellDialect::Zsh | ShellDialect::Bash | ShellDialect::Fish)
			&& tok == "command"
			&& (no_alias || !defs.aliases.contains_key("command"))
		{
			words.remove(0);
			if words.is_empty() {
				return None;
			}
			if words[0] == "--" {
				words.remove(0);
				if words.is_empty() {
					return None;
				}
			} else if words[0].starts_with('-') {
				return None;
			}
			no_alias = true;
			no_func = true;
			continue;
		}

		if dialect == ShellDialect::Zsh
			&& tok == "nocorrect"
			&& (no_alias || !defs.aliases.contains_key("nocorrect"))
		{
			words.remove(0);
			continue;
		}

		// Expand aliases.
		if !no_alias && depth < MAX_EXPANSION_DEPTH {
			let alias_key = if dialect == ShellDialect::PowerShell {
				let unq = unquote_powershell(&tok);
				if unq.contains('/') || unq.contains('\\') || unq.contains(':') {
					None
				} else {
					Some(unq.to_ascii_lowercase())
				}
			} else if !has_unix_quote_or_escape(&tok) {
				Some(tok.clone())
			} else {
				None
			};

			if let Some(key) = alias_key
				&& !seen.contains(&key)
				&& let Some(body) = if dialect == ShellDialect::PowerShell {
					lookup_ci(&defs.aliases, &key)
				} else {
					defs.aliases.get(&key).map(String::as_str)
				} {
				let mut exp = tokenize(dialect, body, false)?;
				seen.insert(key);
				depth += 1;
				exp.extend(words.drain(1..));
				words = exp;
				continue;
			}
		}

		// Respect any custom user `ssh` wrapper function (unless bypassed by
		// `command`).
		if !no_func {
			let has_ssh_wrapper = if dialect == ShellDialect::PowerShell {
				lookup_ci(&defs.wrappers, "ssh").is_some()
			} else {
				defs.wrappers.contains_key("ssh")
			};
			if has_ssh_wrapper {
				return None;
			}
		}

		let cmd = unquote(dialect, &tok);
		let is_bare_ssh = match dialect {
			ShellDialect::PowerShell => cmd.eq_ignore_ascii_case("ssh"),
			ShellDialect::Nu => cmd == "ssh" || cmd == "^ssh",
			_ => cmd == "ssh",
		};
		if !is_bare_ssh {
			return None;
		}
		words.remove(0);

		let quoted_exe = shell_quote(dialect, ssh_exe);
		let exec_line = match dialect {
			ShellDialect::PowerShell => {
				let mut invoke = format!("& {quoted_exe} ssh");
				if !words.is_empty() {
					invoke.push(' ');
					invoke.push_str(&words.join(" "));
				}
				wrap_ps_scoped_envs(&ps_envs, &invoke)
			},
			ShellDialect::Nu => {
				let mut parts = unix_envs;
				parts.push(format!("^{quoted_exe}"));
				parts.push("ssh".to_owned());
				parts.extend(words);
				parts.join(" ")
			},
			_ => {
				let mut parts = unix_envs;
				parts.push(quoted_exe);
				parts.push("ssh".to_owned());
				parts.extend(words);
				parts.join(" ")
			},
		};

		return Some(ResolvedCommand {
			history_line: line.to_owned(),
			exec_line,
			no_aliases: true,
			rewritten: true,
			lens_cmdline: None,
		});
	}

	None
}

// ---------------------------------------------------------------------------
// Step C: Command-lens pager and progress hints
// ---------------------------------------------------------------------------

fn resolve_lenses(
	dialect: ShellDialect,
	line: &str,
	defs: &ShellDefs,
	git_external_diff: bool,
) -> ResolvedCommand {
	let Some(orig_tokens) = tokenize(dialect, line, true) else {
		return ResolvedCommand::untouched(line, None);
	};

	let (expanded, aliases_expanded) = expand_aliases_for_lenses(dialect, &orig_tokens, defs);
	let lens_cmdline = aliases_expanded.then(|| expanded.join(" "));

	// Collect env var names explicitly set on either the original or expanded
	// line.
	let mut explicit_envs: HashSet<String> = HashSet::default();
	collect_explicit_envs(dialect, &orig_tokens, &mut explicit_envs);
	collect_explicit_envs(dialect, &expanded, &mut explicit_envs);

	let Some((var, val)) =
		compute_lens_hint(dialect, &expanded, git_external_diff, &mut explicit_envs)
	else {
		return ResolvedCommand::untouched(line, lens_cmdline);
	};

	let already_set = if dialect == ShellDialect::PowerShell {
		explicit_envs
			.iter()
			.any(|name| name.eq_ignore_ascii_case(var))
	} else {
		explicit_envs.contains(var)
	};
	if already_set {
		return ResolvedCommand::untouched(line, lens_cmdline);
	}

	// When aliases expanded, run the alias-expanded command so prepending a
	// `VAR=val` prefix doesn't defeat alias expansion in zsh/bash.
	let base_cmd = if aliases_expanded {
		expanded.join(" ")
	} else {
		line.trim_start().to_owned()
	};

	let exec_line = if dialect == ShellDialect::PowerShell {
		let assign = format!("$env:{var} = '{}'", val.replace('\'', "''"));
		wrap_ps_scoped_envs(&[(var.to_owned(), assign)], &base_cmd)
	} else if dialect == ShellDialect::Xonsh {
		// xonsh reads `VAR=val cmd` as a command named `VAR=val`: its
		// per-command environment is `$VAR='val' cmd`, the value Python.
		let val = val.replace('\\', "\\\\").replace('\'', "\\'");
		format!("${var}='{val}' {base_cmd}")
	} else {
		let assign = if val.is_empty() {
			format!("{var}=''")
		} else {
			format!("{var}={val}")
		};
		format!("{assign} {base_cmd}")
	};

	ResolvedCommand {
		history_line: line.to_owned(),
		exec_line,
		no_aliases: true,
		rewritten: true,
		lens_cmdline,
	}
}

/// Expands leading aliases on a tokenized simple command for lens matching.
///
/// Returns `(tokens, expanded_any)`. If an alias body cannot be tokenized as a
/// simple command, leaves the tokens as-is so the shell executes them normally.
fn expand_aliases_for_lenses(
	dialect: ShellDialect,
	tokens: &[String],
	defs: &ShellDefs,
) -> (Vec<String>, bool) {
	let mut words = tokens.to_vec();
	let mut seen: HashSet<String> = HashSet::default();
	let mut depth = 0;
	let mut expanded_any = false;
	let mut idx = 0;

	// Skip leading env assignments to reach the command word.
	while idx < words.len() {
		let is_env = if dialect == ShellDialect::PowerShell {
			parse_ps_env_assignment(&words[idx]).is_some()
		} else {
			is_env_assignment(dialect, &words[idx])
		};
		if is_env {
			idx += 1;
		} else {
			break;
		}
	}

	while idx < words.len() && depth < MAX_EXPANSION_DEPTH {
		let tok = &words[idx];
		let lookup_key = if dialect == ShellDialect::PowerShell {
			let unq = unquote_powershell(tok);
			if unq.contains('/') || unq.contains('\\') || unq.contains(':') {
				break;
			}
			unq.to_ascii_lowercase()
		} else {
			if has_unix_quote_or_escape(tok) {
				break;
			}
			tok.clone()
		};

		if seen.contains(&lookup_key) {
			break;
		}
		let Some(body) = (if dialect == ShellDialect::PowerShell {
			lookup_ci(&defs.aliases, &lookup_key)
		} else {
			defs.aliases.get(&lookup_key).map(String::as_str)
		}) else {
			break;
		};
		let Some(exp) = tokenize(dialect, body, false) else {
			break;
		};
		let trailing_space =
			matches!(dialect, ShellDialect::Zsh | ShellDialect::Bash) && body.ends_with([' ', '\t']);
		let exp_len = exp.len();
		seen.insert(lookup_key);
		depth += 1;
		expanded_any = true;
		words.splice(idx..=idx, exp);

		// Advance past any new env assignments introduced by the alias.
		while idx < words.len() {
			let is_env = if dialect == ShellDialect::PowerShell {
				parse_ps_env_assignment(&words[idx]).is_some()
			} else {
				is_env_assignment(dialect, &words[idx])
			};
			if is_env {
				idx += 1;
			} else {
				break;
			}
		}

		// POSIX trailing-space alias chains to the next word.
		if trailing_space && idx + exp_len <= words.len() {
			idx += exp_len;
		}
	}

	(words, expanded_any)
}

fn collect_explicit_envs(dialect: ShellDialect, tokens: &[String], out: &mut HashSet<String>) {
	for tok in tokens {
		if dialect == ShellDialect::PowerShell {
			if let Some((name, _)) = parse_ps_env_assignment(tok) {
				out.insert(name.to_owned());
				continue;
			}
			break;
		}
		if let Some((name, _)) = split_env_assignment(dialect, tok) {
			out.insert(name.to_owned());
			continue;
		}
		break;
	}
}

fn compute_lens_hint(
	dialect: ShellDialect,
	tokens: &[String],
	git_external_diff: bool,
	explicit_envs: &mut HashSet<String>,
) -> Option<(&'static str, &'static str)> {
	let mut i = 0;
	while i < tokens.len() {
		if dialect == ShellDialect::PowerShell {
			if let Some((name, _)) = parse_ps_env_assignment(&tokens[i]) {
				explicit_envs.insert(name.to_owned());
				i += 1;
				continue;
			}
			if tokens[i] == "&" {
				i += 1;
				continue;
			}
		} else if let Some((name, _)) = split_env_assignment(dialect, &tokens[i]) {
			explicit_envs.insert(name.to_owned());
			i += 1;
			continue;
		}

		let word = unquote(dialect, &tokens[i]);
		if matches!(word.as_str(), "sudo" | "env" | "time" | "command" | "nice" | "nohup") {
			i += 1;
			while i < tokens.len() && tokens[i].starts_with('-') {
				let flag = unquote(dialect, &tokens[i]);
				let takes_val = match word.as_str() {
					"sudo" => matches!(
						flag.as_str(),
						"-u" | "-g" | "-C" | "-h" | "-p" | "-r" | "-t" | "-T" | "-U"
					),
					"nice" => flag == "-n",
					"env" => matches!(flag.as_str(), "-u" | "-C" | "-S"),
					_ => false,
				};
				i += if takes_val { 2 } else { 1 };
			}
			continue;
		}
		break;
	}

	let prog_tok = tokens.get(i)?;
	i += 1;
	let prog_unquoted = unquote(dialect, prog_tok);
	let prog_stripped = if dialect == ShellDialect::Nu {
		prog_unquoted.strip_prefix('^').unwrap_or(&prog_unquoted)
	} else {
		prog_unquoted.as_str()
	};
	let mut prog = prog_stripped
		.rsplit(['/', '\\'])
		.next()
		.unwrap_or(prog_stripped)
		.to_owned();
	if dialect == ShellDialect::PowerShell {
		prog.make_ascii_lowercase();
		if let Some(stem) = prog.strip_suffix(".exe") {
			prog = stem.to_owned();
		}
	}

	let rest = &tokens[i..];
	match prog.as_str() {
		"git" => {
			let mut j = 0;
			while j < rest.len() {
				let arg = unquote(dialect, &rest[j]);
				if !arg.starts_with('-') {
					break;
				}
				if arg == "-p" || arg == "--paginate" {
					return None;
				}
				if arg == "-C" || arg == "-c" {
					j += 2;
				} else {
					j += 1;
				}
			}
			let sub = unquote(dialect, rest.get(j)?);
			if sub == "diff" {
				if git_external_diff {
					let has_no_ext = rest[j + 1..]
						.iter()
						.any(|a| unquote(dialect, a) == "--no-ext-diff");
					if !has_no_ext {
						return None;
					}
				}
				Some(("GIT_PAGER", "cat"))
			} else if matches!(
				sub.as_str(),
				"log"
					| "show"
					| "branch"
					| "tag"
					| "stash"
					| "reflog"
					| "blame"
					| "shortlog"
					| "grep"
					| "ls-files"
					| "ls-tree"
			) {
				Some(("GIT_PAGER", "cat"))
			} else {
				None
			}
		},
		"gh" => Some(("GH_PAGER", "cat")),
		"man" => Some(("MANPAGER", "cat")),
		"systemctl" | "journalctl" => Some(("SYSTEMD_PAGER", "cat")),
		"aws" => Some(("AWS_PAGER", "")),
		"bat" => Some(("BAT_PAGING", "never")),
		"psql" => Some(("PSQL_PAGER", "cat")),
		"ls" => Some(("CLICOLOR", "1")),
		"docker" => {
			let sub1 = unquote(dialect, rest.first()?);
			if sub1 == "build" {
				return Some(("BUILDKIT_PROGRESS", "plain"));
			}
			if matches!(sub1.as_str(), "compose" | "buildx")
				&& rest.get(1).is_some_and(|t| unquote(dialect, t) == "build")
			{
				return Some(("BUILDKIT_PROGRESS", "plain"));
			}
			None
		},
		_ => None,
	}
}

// ---------------------------------------------------------------------------
// Shared predicate helpers
// ---------------------------------------------------------------------------

fn is_valid_env_name(name: &str) -> bool {
	let mut bytes = name.bytes();
	let Some(first) = bytes.next() else {
		return false;
	};
	(first.is_ascii_alphabetic() || first == b'_')
		&& bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// The name and value of `token` when it sets a variable for the command
/// after it in `dialect`: `NAME=value`, in xonsh `$NAME=value`.
fn split_env_assignment(dialect: ShellDialect, token: &str) -> Option<(&str, &str)> {
	let token = if dialect == ShellDialect::Xonsh {
		token.strip_prefix('$')?
	} else {
		token
	};
	let (name, val) = token.split_once('=')?;
	is_valid_env_name(name).then_some((name, val))
}

fn is_env_assignment(dialect: ShellDialect, token: &str) -> bool {
	split_env_assignment(dialect, token).is_some()
}

fn is_tern_tsp_zero(dialect: ShellDialect, token: &str) -> bool {
	split_env_assignment(dialect, token)
		.is_some_and(|(name, val)| name == "TERN_TSP" && matches!(val, "0" | "\"0\"" | "'0'"))
}

fn has_unix_quote_or_escape(token: &str) -> bool {
	token.contains(['\'', '"', '\\'])
}

fn trim_wrapper_body(body: &str) -> Option<&str> {
	let trimmed = body.trim().trim_end_matches(';').trim();
	if trimmed.is_empty() || trimmed.contains(['\n', '\r']) {
		return None;
	}
	Some(trimmed)
}

fn is_unix_forwarding_arg(dialect: ShellDialect, token: &str) -> bool {
	match dialect {
		ShellDialect::Fish => matches!(token, "$argv" | "\"$argv\""),
		ShellDialect::Nu => token == "...$args",
		_ => matches!(token, "\"$@\"" | "$@" | "\"${@}\"" | "${@}"),
	}
}

/// Returns `true` when any token references positional parameters (`$0`-`$9`,
/// `$*`, `$@`, `$#`, `${...}`, `argv`, `BASH_ARGV`, `$args`).
fn has_positional_param(tokens: &[String]) -> bool {
	for tok in tokens {
		if tok.contains("argv") || tok.contains("BASH_ARGV") || tok.contains("$args") {
			return true;
		}
		let bytes = tok.as_bytes();
		for i in 0..bytes.len() {
			if bytes[i] != b'$' {
				continue;
			}
			let next = bytes.get(i + 1).copied();
			if matches!(next, Some(b'0'..=b'9' | b'*' | b'@' | b'#')) {
				return true;
			}
			if next == Some(b'{')
				&& matches!(bytes.get(i + 2).copied(), Some(b'0'..=b'9' | b'*' | b'@' | b'#'))
			{
				return true;
			}
		}
	}
	false
}

fn has_ps_args_ref(tokens: &[String]) -> bool {
	for tok in tokens {
		let lower = tok.to_ascii_lowercase();
		for needle in ["$args", "@args"] {
			let mut start = 0;
			while let Some(rel) = lower[start..].find(needle) {
				let end = start + rel + needle.len();
				let next = lower.as_bytes().get(end).copied();
				if !next.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_') {
					return true;
				}
				start = end;
			}
		}
	}
	false
}

fn lookup_ci<'a>(map: &'a BTreeMap<String, String>, key_lower: &str) -> Option<&'a str> {
	if let Some(v) = map.get(key_lower) {
		return Some(v.as_str());
	}
	map.iter()
		.find(|(k, _)| k.eq_ignore_ascii_case(key_lower))
		.map(|(_, v)| v.as_str())
}

#[cfg(test)]
mod tests {
	use super::*;

	fn acp_opts() -> ResolveOptions {
		ResolveOptions {
			acp_exe: Some("/usr/local/bin/tern".to_owned()),
			..ResolveOptions::default()
		}
	}

	fn full_opts() -> ResolveOptions {
		ResolveOptions {
			acp_exe: Some("/Applications/My Tern.app/Contents/MacOS/tern".to_owned()),
			lenses: true,
			ssh_exe: Some("/Applications/My Tern.app/Contents/MacOS/tern".to_owned()),
			..ResolveOptions::default()
		}
	}

	// -----------------------------------------------------------------------
	// Quoting & unquoting
	// -----------------------------------------------------------------------

	#[test]
	fn shell_quote_and_unquote_round_trip_all_dialects() {
		let samples = [
			"simple",
			"/usr/local/bin/tern",
			"hello world",
			"it's a test",
			"path\\with\\backslashes",
			"quote\"and'both",
			"$HOME/dir; rm -rf",
			"",
		];
		let dialects = [
			ShellDialect::Zsh,
			ShellDialect::Bash,
			ShellDialect::Fish,
			ShellDialect::PowerShell,
			ShellDialect::Nu,
			ShellDialect::Xonsh,
		];
		for dialect in dialects {
			for sample in samples {
				let quoted = shell_quote(dialect, sample);
				let round = unquote(dialect, &quoted);
				assert_eq!(round, sample, "dialect={dialect:?}, quoted={quoted}");
			}
		}
	}

	#[test]
	fn shell_quote_specific_dialects() {
		assert_eq!(shell_quote(ShellDialect::Zsh, "it's"), "'it'\\''s'");
		assert_eq!(shell_quote(ShellDialect::Fish, "it's\\x"), "'it\\'s\\\\x'");
		assert_eq!(shell_quote(ShellDialect::PowerShell, "it's"), "'it''s'");
		assert_eq!(shell_quote(ShellDialect::Nu, "a b"), "'a b'");
		assert_eq!(shell_quote(ShellDialect::Nu, "it's"), "\"it's\"");
	}

	// -----------------------------------------------------------------------
	// Tokenization
	// -----------------------------------------------------------------------

	#[test]
	fn tokenize_preserves_quoting_and_rejects_ops() {
		assert_eq!(
			tokenize(ShellDialect::Zsh, r#"FOO="a b" claude 'fix bug' --flag"#, true),
			Some(vec![
				r#"FOO="a b""#.to_owned(),
				"claude".to_owned(),
				"'fix bug'".to_owned(),
				"--flag".to_owned(),
			]),
		);
		// Comments respected when interactive_comments is true.
		assert_eq!(
			tokenize(ShellDialect::Zsh, "claude --help # comment | ignored", true),
			Some(vec!["claude".to_owned(), "--help".to_owned()]),
		);
		assert_eq!(tokenize(ShellDialect::Zsh, "claude --help # comment | pipe", false), None,);
		// Unclosed quotes / trailing escape / multiline / ops rejected.
		for bad in [
			"",
			"   ",
			"claude 'unclosed",
			"claude \"unclosed",
			"claude trailing\\",
			"claude\ncodex",
			"claude | cat",
			"claude && echo hi",
			"claude ; echo hi",
			"claude > out.txt",
			"claude 2>&1",
			"claude < in.txt",
			"(claude)",
			"{ claude; }",
			"[[ -n $x ]]",
			"claude &",
		] {
			assert_eq!(tokenize(ShellDialect::Zsh, bad, true), None, "input: {bad}");
		}
	}

	#[test]
	fn tokenize_fish_single_quote_escape() {
		assert_eq!(
			tokenize(ShellDialect::Fish, r"claude 'it\'s ok'", true),
			Some(vec!["claude".to_owned(), r"'it\'s ok'".to_owned()]),
		);
		assert_eq!(tokenize(ShellDialect::Fish, r"claude 'unclosed\'", true), None);
	}

	#[test]
	fn tokenize_powershell_envs_and_get_command() {
		assert_eq!(
			tokenize(
				ShellDialect::PowerShell,
				"$env:FOO = 'bar'; & (Get-Command claude -CommandType Application)[0] --help",
				true,
			),
			Some(vec![
				"$env:FOO = 'bar'".to_owned(),
				"&".to_owned(),
				"(Get-Command claude -CommandType Application)[0]".to_owned(),
				"--help".to_owned(),
			]),
		);
		// Non-$env statement before semicolon rejected.
		assert_eq!(tokenize(ShellDialect::PowerShell, "echo hi; claude", true), None,);
		// Redirection / pipeline / dot-sourcing rejected.
		assert_eq!(tokenize(ShellDialect::PowerShell, "claude | Out-Host", true), None);
		assert_eq!(tokenize(ShellDialect::PowerShell, "claude > out.txt", true), None);
		assert_eq!(tokenize(ShellDialect::PowerShell, ". ./claude.ps1", true), None);
	}

	// -----------------------------------------------------------------------
	// Multiline completeness (`is_complete`)
	// -----------------------------------------------------------------------

	#[test]
	fn is_complete_quotes_escapes_and_blocks() {
		assert!(is_complete(ShellDialect::Zsh, ""));
		assert!(is_complete(ShellDialect::Zsh, "echo hello"));
		assert!(is_complete(ShellDialect::Zsh, "echo 'hello\\'"));
		assert!(!is_complete(ShellDialect::Fish, "echo 'hello\\'"));
		assert!(!is_complete(ShellDialect::Zsh, "echo 'unclosed"));
		assert!(!is_complete(ShellDialect::Zsh, "echo \"unclosed"));
		assert!(!is_complete(ShellDialect::Zsh, "echo hi \\"));
		assert!(is_complete(ShellDialect::Zsh, "echo hi \\\\"));
		assert!(!is_complete(ShellDialect::Zsh, "echo hi |"));
		assert!(!is_complete(ShellDialect::Zsh, "echo hi &&"));
		assert!(is_complete(ShellDialect::Zsh, "echo hi # 'comment quote"));

		// POSIX keyword blocks.
		assert!(is_complete(ShellDialect::Bash, "echo if"));
		assert!(is_complete(ShellDialect::Bash, "git checkout for"));
		assert!(!is_complete(ShellDialect::Bash, "if true; then\n  echo ok"));
		assert!(is_complete(ShellDialect::Bash, "if true; then\n  echo ok\nfi"));
		assert!(!is_complete(ShellDialect::Zsh, "for x in 1 2; do\n  echo $x"));
		assert!(is_complete(ShellDialect::Zsh, "for x in 1 2; do\n  echo $x\ndone"));
		assert!(!is_complete(ShellDialect::Zsh, "case $x in a) echo 1 ;;"));
		assert!(is_complete(ShellDialect::Zsh, "case $x in a) echo 1 ;; esac"));
		assert!(!is_complete(ShellDialect::Zsh, "{ echo hi"));
		assert!(is_complete(ShellDialect::Zsh, "{ echo hi; }"));
		assert!(!is_complete(ShellDialect::Zsh, "(echo hi"));
		assert!(is_complete(ShellDialect::Zsh, "(echo hi)"));

		// Heredocs vs here-strings.
		assert!(!is_complete(ShellDialect::Bash, "cat <<EOF\nhello"));
		assert!(is_complete(ShellDialect::Bash, "cat <<EOF\nhello\nEOF"));
		assert!(is_complete(ShellDialect::Bash, "cat <<-EOF\n\thello\n\tEOF"));
		assert!(is_complete(ShellDialect::Bash, "cat <<< 'hello'"));

		// Fish blocks including `else if`.
		assert!(!is_complete(ShellDialect::Fish, "if test -f foo\n  echo yes"));
		assert!(is_complete(
			ShellDialect::Fish,
			"if test 1\n  echo a\nelse if test 2\n  echo b\nend"
		));

		// PowerShell quotes, backtick, braces, here-strings.
		assert!(is_complete(ShellDialect::PowerShell, "echo 'it''s'"));
		assert!(!is_complete(ShellDialect::PowerShell, "echo 'it''s"));
		assert!(!is_complete(ShellDialect::PowerShell, "echo \"hi`\""));
		assert!(!is_complete(ShellDialect::PowerShell, "echo hi `"));
		assert!(!is_complete(ShellDialect::PowerShell, "if ($x) {"));
		assert!(is_complete(ShellDialect::PowerShell, "if ($x) { 1 }"));
		assert!(!is_complete(ShellDialect::PowerShell, "@'\nhello"));
		assert!(is_complete(ShellDialect::PowerShell, "@'\nhello\n'@"));
	}

	// -----------------------------------------------------------------------
	// Step A: ACP resolution
	// -----------------------------------------------------------------------

	#[test]
	fn acp_resolves_bare_env_command_path_and_preserves_history() {
		let defs = ShellDefs::default();
		let opts = acp_opts();

		let r = resolve(ShellDialect::Zsh, "claude --model sonnet", &defs, &opts);
		assert!(r.rewritten);
		assert!(r.no_aliases);
		assert_eq!(r.history_line, "claude --model sonnet");
		assert_eq!(r.exec_line, "command /usr/local/bin/tern acp --typed=claude --model sonnet");

		let r = resolve(
			ShellDialect::Bash,
			"ANTHROPIC_API_KEY=secret env command -- /opt/bin/codex 'fix bug'",
			&defs,
			&opts,
		);
		assert!(r.rewritten);
		assert_eq!(
			r.history_line,
			"ANTHROPIC_API_KEY=secret env command -- /opt/bin/codex 'fix bug'"
		);
		assert_eq!(
			r.exec_line,
			"ANTHROPIC_API_KEY=secret command /usr/local/bin/tern acp --typed=codex 'fix bug'"
		);

		let r = resolve(ShellDialect::Zsh, "nocorrect agy", &defs, &opts);
		assert!(r.rewritten);
		assert_eq!(r.exec_line, "command /usr/local/bin/tern acp --typed=agy");

		let r = resolve(ShellDialect::Nu, "FOO=1 claude --help", &defs, &opts);
		assert!(r.rewritten);
		assert_eq!(r.exec_line, "FOO=1 ^/usr/local/bin/tern acp --typed=claude --help");
	}

	#[test]
	fn acp_aliases_chaining_self_ref_secrets_and_cycles() {
		let mut defs = ShellDefs::default();
		defs.aliases.insert("c".to_owned(), "c2 --fast".to_owned());
		defs
			.aliases
			.insert("c2".to_owned(), "API_KEY=s3cr3t claude".to_owned());
		defs
			.aliases
			.insert("claude".to_owned(), "claude --verbose".to_owned());
		defs.aliases.insert("a".to_owned(), "b".to_owned());
		defs.aliases.insert("b".to_owned(), "a".to_owned());
		let opts = acp_opts();

		// Chained alias with secret: history_line never leaks API_KEY=s3cr3t!
		let r = resolve(ShellDialect::Zsh, "c hi", &defs, &opts);
		assert!(r.rewritten);
		assert_eq!(r.history_line, "c hi");
		assert_eq!(
			r.exec_line,
			"API_KEY=s3cr3t command /usr/local/bin/tern acp --typed=claude --verbose --fast hi"
		);

		// Self-referential alias expands once.
		let r = resolve(ShellDialect::Zsh, "claude", &defs, &opts);
		assert!(r.rewritten);
		assert_eq!(r.exec_line, "command /usr/local/bin/tern acp --typed=claude --verbose");

		// Cycle aborts cleanly.
		let r = resolve(ShellDialect::Zsh, "a", &defs, &opts);
		assert!(!r.rewritten);
		assert_eq!(r.exec_line, "a");
	}

	#[test]
	fn acp_wrapper_functions_and_positional_rejection() {
		let mut defs = ShellDefs::default();
		defs
			.wrappers
			.insert("myclaude".to_owned(), "FOO=1 claude --model opus \"$@\"".to_owned());
		defs
			.wrappers
			.insert("zeroarg".to_owned(), "claude --resume".to_owned());
		defs
			.wrappers
			.insert("uses_p1".to_owned(), "claude \"$1\" \"$@\"".to_owned());
		defs
			.wrappers
			.insert("fishwrap".to_owned(), "copilot --fast $argv".to_owned());
		let opts = acp_opts();

		let r = resolve(ShellDialect::Zsh, "myclaude hi", &defs, &opts);
		assert!(r.rewritten);
		assert_eq!(r.history_line, "myclaude hi");
		assert_eq!(
			r.exec_line,
			"FOO=1 command /usr/local/bin/tern acp --typed=claude --model opus hi"
		);

		// Zero-arg wrapper succeeds with no args, aborts when args are passed.
		let r = resolve(ShellDialect::Bash, "zeroarg", &defs, &opts);
		assert!(r.rewritten);
		assert_eq!(r.exec_line, "command /usr/local/bin/tern acp --typed=claude --resume");
		let r = resolve(ShellDialect::Bash, "zeroarg extra", &defs, &opts);
		assert!(!r.rewritten);

		// Wrapper referencing $1 is rejected.
		let r = resolve(ShellDialect::Zsh, "uses_p1 foo", &defs, &opts);
		assert!(!r.rewritten);

		// Fish `$argv` wrapper works.
		let r = resolve(ShellDialect::Fish, "fishwrap --help", &defs, &opts);
		assert!(r.rewritten);
		assert_eq!(r.exec_line, "command /usr/local/bin/tern acp --typed=copilot --fast --help");
	}

	#[test]
	fn acp_aborts_on_tern_tsp_zero_flags_and_compound_lines() {
		let defs = ShellDefs::default();
		let opts = acp_opts();

		for line in [
			"TERN_TSP=0 claude",
			"TERN_TSP='0' claude",
			"TERN_TSP=\"0\" claude",
			"command -v claude",
			"command -p claude",
			"env -i claude",
			"claude | tee out.log",
			"claude > out.log",
			"claude && echo done",
			"echo claude",
		] {
			let r = resolve(ShellDialect::Zsh, line, &defs, &opts);
			assert!(!r.rewritten, "should not rewrite: {line}");
			assert_eq!(r.exec_line, line);
		}

		// opts.no_tsp disables ACP globally.
		let mut no_tsp = acp_opts();
		no_tsp.no_tsp = true;
		assert!(!resolve(ShellDialect::Zsh, "claude", &defs, &no_tsp).rewritten);
	}

	#[test]
	fn acp_powershell_env_scoping_get_command_and_paths() {
		let mut defs = ShellDefs::default();
		defs.wrappers.insert(
			"cc".to_owned(),
			"$env:ANTHROPIC_API_KEY = 'sk-secret'; claude.exe --model opus @args".to_owned(),
		);
		let opts = ResolveOptions {
			acp_exe: Some("C:\\Program Files\\Tern\\tern.exe".to_owned()),
			..ResolveOptions::default()
		};

		// Wrapper with $env: wraps in try/finally and preserves verbatim history.
		let r = resolve(ShellDialect::PowerShell, "cc 'fix bug'", &defs, &opts);
		assert!(r.rewritten);
		assert_eq!(r.history_line, "cc 'fix bug'");
		assert!(r.exec_line.contains(
			"try { $env:ANTHROPIC_API_KEY = 'sk-secret'; & 'C:\\Program Files\\Tern\\tern.exe' acp \
			 '--typed=claude' --model opus 'fix bug' } finally {"
		));
		assert!(
			r.exec_line
				.contains("Test-Path -LiteralPath 'Env:ANTHROPIC_API_KEY'")
		);

		// `& (Get-Command claude -CommandType Application)[0]`
		let r = resolve(
			ShellDialect::PowerShell,
			"& (gcm codex -Type Application)[0] --help",
			&defs,
			&opts,
		);
		assert!(r.rewritten);
		assert_eq!(r.exec_line, "& 'C:\\Program Files\\Tern\\tern.exe' acp '--typed=codex' --help");

		// Rooted Windows path with `.cmd`
		let r = resolve(
			ShellDialect::PowerShell,
			"& 'C:\\Users\\me\\AppData\\claude.cmd' hi",
			&defs,
			&opts,
		);
		assert!(r.rewritten);
		assert_eq!(r.exec_line, "& 'C:\\Program Files\\Tern\\tern.exe' acp '--typed=claude' hi");

		// `$env:TERN_TSP = '0'` aborts.
		let r = resolve(ShellDialect::PowerShell, "$env:TERN_TSP = '0'; claude", &defs, &opts);
		assert!(!r.rewritten);
	}

	// -----------------------------------------------------------------------
	// Step B: SSH routing
	// -----------------------------------------------------------------------

	#[test]
	fn ssh_routing_rewrites_bare_ssh_and_respects_custom_wrapper() {
		let mut defs = ShellDefs::default();
		defs.aliases.insert("s".to_owned(), "ssh -A".to_owned());
		let opts = full_opts();

		let r = resolve(ShellDialect::Zsh, "FOO=1 s prod", &defs, &opts);
		assert!(r.rewritten);
		assert!(r.no_aliases);
		assert_eq!(r.history_line, "FOO=1 s prod");
		assert_eq!(r.exec_line, "FOO=1 '/Applications/My Tern.app/Contents/MacOS/tern' ssh -A prod");

		// Custom ssh wrapper function disables routing (unless bypassed by
		// `command`).
		defs
			.wrappers
			.insert("ssh".to_owned(), "custom_ssh \"$@\"".to_owned());
		let r = resolve(ShellDialect::Zsh, "ssh prod", &defs, &opts);
		assert!(!r.rewritten);
		let r = resolve(ShellDialect::Zsh, "command ssh prod", &defs, &opts);
		assert!(r.rewritten);
		assert_eq!(r.exec_line, "'/Applications/My Tern.app/Contents/MacOS/tern' ssh prod");

		// Absolute `/usr/bin/ssh` is not bare `ssh`.
		let r = resolve(ShellDialect::Zsh, "/usr/bin/ssh prod", &defs, &opts);
		assert!(!r.rewritten);
	}

	// -----------------------------------------------------------------------
	// Step C: Lens hints
	// -----------------------------------------------------------------------

	#[test]
	fn xonsh_sets_command_env_its_own_way() {
		let defs = ShellDefs::default();
		let opts = full_opts();
		let x = ShellDialect::Xonsh;
		// xonsh runs `VAR=val cmd` as a command named `VAR=val`.
		assert_eq!(resolve(x, "git log -1", &defs, &opts).exec_line, "$GIT_PAGER='cat' git log -1");
		// Its own assignment is the user's: no hint over it.
		assert!(!resolve(x, "$GIT_PAGER='less' git log", &defs, &opts).rewritten);
		// Agent CLIs and ssh keep an assignment typed ahead of them.
		let r = resolve(x, "$FOO='a b' claude hi", &defs, &opts);
		assert!(r.rewritten, "{r:?}");
		assert!(r.exec_line.starts_with("$FOO='a b' '/Applications/"), "{}", r.exec_line);
		assert!(r.exec_line.ends_with(" acp --typed=claude hi"), "{}", r.exec_line);
		let r = resolve(x, "$FOO=1 ssh host", &defs, &opts);
		assert!(r.exec_line.starts_with("$FOO=1 '/Applications/"), "{}", r.exec_line);
		assert!(r.exec_line.ends_with(" ssh host"), "{}", r.exec_line);
		assert!(!resolve(x, "$TERN_TSP=0 claude", &defs, &opts).rewritten);
	}

	#[test]
	fn lens_hints_cover_all_tools_and_flags() {
		let mut defs = ShellDefs::default();
		defs.aliases.insert("gd".to_owned(), "git diff".to_owned());
		defs
			.aliases
			.insert("gs".to_owned(), "git status".to_owned());
		let opts = ResolveOptions { lenses: true, ..ResolveOptions::default() };

		// git diff via alias: sets GIT_PAGER=cat, preserves history, reports
		// lens_cmdline.
		let r = resolve(ShellDialect::Zsh, "gd --stat", &defs, &opts);
		assert!(r.rewritten);
		assert_eq!(r.history_line, "gd --stat");
		assert_eq!(r.exec_line, "GIT_PAGER=cat git diff --stat");
		assert_eq!(r.lens_cmdline.as_deref(), Some("git diff --stat"));

		// git status via alias: no hint needed, still reports lens_cmdline.
		let r = resolve(ShellDialect::Zsh, "gs", &defs, &opts);
		assert!(!r.rewritten);
		assert_eq!(r.exec_line, "gs");
		assert_eq!(r.lens_cmdline.as_deref(), Some("git status"));

		// git -p / --paginate aborts hint.
		assert!(!resolve(ShellDialect::Zsh, "git -p log", &defs, &opts).rewritten);
		assert!(!resolve(ShellDialect::Zsh, "git --paginate diff", &defs, &opts).rewritten);

		// git -C dir diff consumes arg after -C.
		let r = resolve(ShellDialect::Bash, "sudo -u root git -C /tmp diff", &defs, &opts);
		assert!(r.rewritten);
		assert_eq!(r.exec_line, "GIT_PAGER=cat sudo -u root git -C /tmp diff");

		// External diff skips GIT_PAGER unless --no-ext-diff is given.
		let ext_opts =
			ResolveOptions { lenses: true, git_external_diff: true, ..ResolveOptions::default() };
		assert!(!resolve(ShellDialect::Zsh, "git diff", &defs, &ext_opts).rewritten);
		assert!(resolve(ShellDialect::Zsh, "git diff --no-ext-diff", &defs, &ext_opts).rewritten);

		// Explicit env var on command line is not overridden.
		assert!(!resolve(ShellDialect::Zsh, "GIT_PAGER=less git log", &defs, &opts).rewritten);

		// Other tools.
		assert_eq!(
			resolve(ShellDialect::Zsh, "gh pr list", &defs, &opts).exec_line,
			"GH_PAGER=cat gh pr list"
		);
		assert_eq!(
			resolve(ShellDialect::Zsh, "man ls", &defs, &opts).exec_line,
			"MANPAGER=cat man ls"
		);
		assert_eq!(
			resolve(ShellDialect::Zsh, "journalctl -u foo", &defs, &opts).exec_line,
			"SYSTEMD_PAGER=cat journalctl -u foo"
		);
		assert_eq!(
			resolve(ShellDialect::Zsh, "aws s3 ls", &defs, &opts).exec_line,
			"AWS_PAGER='' aws s3 ls"
		);
		assert_eq!(
			resolve(ShellDialect::Zsh, "bat Cargo.toml", &defs, &opts).exec_line,
			"BAT_PAGING=never bat Cargo.toml"
		);
		assert_eq!(
			resolve(ShellDialect::Zsh, "psql mydb", &defs, &opts).exec_line,
			"PSQL_PAGER=cat psql mydb"
		);
		assert_eq!(resolve(ShellDialect::Zsh, "ls -la", &defs, &opts).exec_line, "CLICOLOR=1 ls -la");
		assert_eq!(
			resolve(ShellDialect::Zsh, "docker build .", &defs, &opts).exec_line,
			"BUILDKIT_PROGRESS=plain docker build ."
		);
		assert_eq!(
			resolve(ShellDialect::Zsh, "docker compose build", &defs, &opts).exec_line,
			"BUILDKIT_PROGRESS=plain docker compose build"
		);
		assert_eq!(
			resolve(ShellDialect::Zsh, "docker buildx build .", &defs, &opts).exec_line,
			"BUILDKIT_PROGRESS=plain docker buildx build ."
		);
		assert!(!resolve(ShellDialect::Zsh, "docker ps", &defs, &opts).rewritten);

		// Pipes/redirects get no hints.
		assert!(!resolve(ShellDialect::Zsh, "git log | head", &defs, &opts).rewritten);
	}
}
