//! World commands for git blocks (see `world`): the screens scenarios stage
//! over a repository. Commands other than `git open` act on the focused
//! git block, else the newest git block of the current tab.
//!
//! - `git open [fixture|media|"<dir>"]`: a git block on the repository
//!   containing `<dir>` (a relative path resolves like other fixtures), on
//!   [`fixture::repo`] (`orbit`, the default) or on [`fixture::media`]
//!   (`brand-kit`, changed images); one already in the tab takes focus instead.
//!   Settles once the repository was read.
//! - `git select wip|none|<n>|<a>..<b>|"<rev>"`: the working tree (the Files
//!   pane's Changes tab shows it), nothing, graph row `n` (0-based, scrolled
//!   to), rows `a` through `b` (a range), or a revision: `HEAD`, a branch, a
//!   tag, `stash@{n}` or a commit id prefix with a letter in it (all-digit
//!   words are rows). Settles once the detail loaded.
//! - `git search "<query>"`: the graph's search, focused, with `query`.
//! - `git loading`: the repository as if not read yet (the snapshot emptied,
//!   the selection cleared).
//! - `git diff ["<path>"] [file|history]`: opens `path` on the diff surface
//!   (default: the first changed working-tree file, else the selected commit's
//!   first file) as its change, its whole file or its history; a working-tree
//!   path selects the working tree. Settles once loaded.
//! - `git find "<query>"`: find in the open diff, or in the whole file.
//! - `git pick <n>`: picks the open diff's first `n` changed rows.
//! - `git context more|all`: reveals unchanged lines around the open diff's
//!   current hunk (Z), or every one of them / folds them again (⇧Z).
//! - `git set split|hunk|wrap|tree on|off`: side-by-side diffs, the hunk view,
//!   wrapped lines, file lists as a tree (Preferences › Git).
//! - `git whitespace exact|ignore-space|ignore-formatting`: how diffs treat
//!   whitespace.
//! - `git ai explain|message|staging|staged`: a canned AI answer on `HEAD`
//!   (prose, or a proposed message), or the working tree's AI staging banner
//!   running or finished.
//! - `git tab files|changes|refs`: the Files pane on that tab.
//! - `git refs fold <kind>|unfold <kind>|filter ["<text>"]`: the Refs tab's
//!   sections (`branches`, `remotes`, `tags`, `stashes`, `worktrees`,
//!   `submodules`) folded or unfolded, or its filter.
//! - `git dialog <form>`: a partly filled form dialog ([`git::dialog::demo`]:
//!   `branch`, `rename`, `tag`, `message`, `remote`, `remote-url`, `init`,
//!   `clone`, `patch`, `stash`, `confirm`, `discard`, `ai-stage`).
//! - `git menu commit|branch|tag|stash|file|rows`: the context menu of the
//!   selected commit (else `HEAD`), the current branch, the first tag, the
//!   newest stash, the first changed file, or the picked diff rows.
//! - `git peek`: the peek of the selected commit (else `HEAD`), as Space or a
//!   force click opens it.
//! - `git wait`: settles once the repository was read, the selection's detail
//!   and the open file loaded (highlighted, images shown).
//!
//! `state.git_blocks.blocks[]` describes the blocks ([`state`]).

use std::{fmt, path::PathBuf, rc::Rc};

use serde_json::{Value, json};
use stencil_git::{
	ai_stage::Outcome,
	fixture,
	model::{DiffDoc, DiffRequest, Head, RowKind, Scope, Snapshot, Whitespace},
	repo::{AiAsk, AiPanel, AiStaging, AiState, Open, OpenMode, RepoSession, Selection, Travel},
};
use stencil_window::{CommandError, Settle};

use super::{
	Tern,
	git::{self, GitView, Origin, changes, dialog, diff, editor, graph, menus, peek, refs},
};
use crate::{filetree::FilesTab, session::Pane};

/// Settle after a command (ms): animations, then the theme.
const SETTLED_MS: f64 = 450.0;

/// A `git` world command (see the module docs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Git {
	/// `git open [fixture|media|"<dir>"]`.
	Open(Repo),
	/// `git select …`.
	Select(Target),
	/// `git search "<query>"`.
	Search(String),
	/// `git loading`.
	Loading,
	/// `git diff ["<path>"] [file|history]`.
	Diff(Option<String>, OpenMode),
	/// `git find "<query>"`.
	Find(String),
	/// `git pick <n>`.
	Pick(usize),
	/// `git context more|all` (`true`: all).
	Context(bool),
	/// `git set <option> on|off`.
	Set(Toggle, bool),
	/// `git whitespace <mode>`.
	Whitespace(Whitespace),
	/// `git ai <canned>`.
	Ai(Ai),
	/// `git tab files|changes|refs`.
	Tab(Tab),
	/// `git refs …`.
	Refs(RefsOp),
	/// `git dialog <form>`.
	Dialog(String),
	/// `git menu <kind>`.
	Menu(MenuKind),
	/// `git peek`.
	Peek,
	/// `git wait`.
	Wait,
}

/// Which repository `git open` shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Repo {
	/// [`fixture::repo`].
	Fixture,
	/// [`fixture::media`].
	Media,
	/// The repository containing a directory.
	Dir {
		/// The directory as written.
		spec: String,
		/// The resolved directory.
		path: PathBuf,
	},
}

/// What `git select` selects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
	/// The working tree.
	Wip,
	/// Nothing.
	None,
	/// Graph row `n`.
	Row(usize),
	/// Graph rows `a` through `b`.
	Rows(usize, usize),
	/// A revision.
	Rev(String),
}

/// A diff preference `git set` switches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toggle {
	/// Side-by-side diffs.
	Split,
	/// One hunk at a time.
	Hunk,
	/// Wrapped lines.
	Wrap,
	/// File lists as a tree.
	Tree,
}

impl Toggle {
	/// Every option.
	const ALL: [Self; 4] = [Self::Split, Self::Hunk, Self::Wrap, Self::Tree];

	/// The word for it.
	const fn word(self) -> &'static str {
		match self {
			Self::Split => "split",
			Self::Hunk => "hunk",
			Self::Wrap => "wrap",
			Self::Tree => "tree",
		}
	}
}

/// The words for whitespace modes.
const WHITESPACE: [(Whitespace, &str); 3] = [
	(Whitespace::Exact, "exact"),
	(Whitespace::IgnoreSpace, "ignore-space"),
	(Whitespace::IgnoreFormatting, "ignore-formatting"),
];

/// A canned AI state `git ai` shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ai {
	/// An explanation of `HEAD`.
	Explain,
	/// A proposed message for `HEAD`.
	Message,
	/// The working tree's AI staging, running.
	Staging,
	/// The working tree's AI staging, finished.
	Staged,
}

impl Ai {
	/// Every canned state.
	const ALL: [Self; 4] = [Self::Explain, Self::Message, Self::Staging, Self::Staged];

	/// The word for it.
	const fn word(self) -> &'static str {
		match self {
			Self::Explain => "explain",
			Self::Message => "message",
			Self::Staging => "staging",
			Self::Staged => "staged",
		}
	}
}

/// The Files pane tab `git tab` shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
	/// The file tree.
	Files,
	/// Staging and the commit composer.
	Changes,
	/// The ref digest.
	Refs,
}

impl Tab {
	/// Every tab.
	const ALL: [Self; 3] = [Self::Files, Self::Changes, Self::Refs];

	/// The word for it.
	const fn word(self) -> &'static str {
		match self {
			Self::Files => "files",
			Self::Changes => "changes",
			Self::Refs => "refs",
		}
	}

	/// The Files pane's tab.
	const fn files_tab(self) -> FilesTab {
		match self {
			Self::Files => FilesTab::Files,
			Self::Changes => FilesTab::Changes,
			Self::Refs => FilesTab::Refs,
		}
	}
}

/// What `git refs` does with the Refs tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefsOp {
	/// Folds (`true`) or unfolds a section, by kind key.
	Fold(String, bool),
	/// Filters the refs.
	Filter(String),
}

/// Whose context menu `git menu` opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuKind {
	/// The selected commit (else `HEAD`).
	Commit,
	/// The current branch.
	Branch,
	/// The first tag.
	Tag,
	/// The newest stash.
	Stash,
	/// The first changed working-tree file.
	File,
	/// The picked diff rows.
	Rows,
}

impl MenuKind {
	/// Every menu.
	const ALL: [Self; 6] =
		[Self::Commit, Self::Branch, Self::Tag, Self::Stash, Self::File, Self::Rows];

	/// The word for it.
	const fn word(self) -> &'static str {
		match self {
			Self::Commit => "commit",
			Self::Branch => "branch",
			Self::Tag => "tag",
			Self::Stash => "stash",
			Self::File => "file",
			Self::Rows => "rows",
		}
	}
}

/// `word` without the quotes a scenario may put around it.
fn unquote(word: &str) -> &str {
	word.trim_matches('"')
}

/// The word naming one of `all`, by `word_of`.
fn one_of<T: Copy>(all: &[T], word_of: fn(T) -> &'static str, word: Option<&str>) -> Option<T> {
	all.iter().copied().find(|&t| Some(word_of(t)) == word)
}

/// `on|off`.
fn on_off(word: Option<&str>) -> Option<bool> {
	match word {
		Some("on") => Some(true),
		Some("off") => Some(false),
		_ => None,
	}
}

impl Git {
	/// Parses the words after `git`; `resolve` finds a directory the way
	/// other world commands find fixtures.
	///
	/// # Errors
	/// An unknown subcommand, or missing or bad arguments.
	pub fn parse(
		words: &[&str],
		resolve: impl Fn(&str) -> Result<PathBuf, String>,
	) -> Result<Self, String> {
		let usage = || {
			String::from(
				"git takes open, select, search, loading, diff, find, pick, context, set, whitespace, \
				 ai, tab, refs, dialog, menu, peek or wait",
			)
		};
		let (head, rest) = words.split_first().ok_or_else(usage)?;
		let text = || unquote(&rest.join(" ")).to_owned();
		let first = rest.first().copied();
		Ok(match *head {
			"open" => Self::Open(match text().as_str() {
				"" | "fixture" => Repo::Fixture,
				"media" => Repo::Media,
				spec => Repo::Dir { spec: spec.to_owned(), path: resolve(spec)? },
			}),
			"select" => Self::Select(target(&text())?),
			"search" => Self::Search(text()),
			"loading" => Self::Loading,
			"diff" => {
				let (mode, path) = match rest.split_last() {
					Some((&"file", path)) => (OpenMode::File, path),
					Some((&"history", path)) => (OpenMode::History, path),
					_ => (OpenMode::Diff, rest),
				};
				let path = unquote(&path.join(" ")).to_owned();
				Self::Diff((!path.is_empty()).then_some(path), mode)
			},
			"find" => Self::Find(text()),
			"pick" => Self::Pick(
				first
					.and_then(|n| n.parse().ok())
					.ok_or_else(|| String::from("git pick takes a number of rows"))?,
			),
			"context" => Self::Context(match first {
				Some("more") => false,
				Some("all") => true,
				_ => return Err(String::from("git context takes more or all")),
			}),
			"set" => {
				let usage = || String::from("git set takes split, hunk, wrap or tree, then on or off");
				let toggle = one_of(&Toggle::ALL, Toggle::word, first).ok_or_else(usage)?;
				Self::Set(toggle, on_off(rest.get(1).copied()).ok_or_else(usage)?)
			},
			"whitespace" => Self::Whitespace(
				WHITESPACE
					.iter()
					.find(|(_, w)| Some(*w) == first)
					.map(|(ws, _)| *ws)
					.ok_or_else(|| {
						String::from("git whitespace takes exact, ignore-space or ignore-formatting")
					})?,
			),
			"ai" => Self::Ai(
				one_of(&Ai::ALL, Ai::word, first)
					.ok_or_else(|| String::from("git ai takes explain, message, staging or staged"))?,
			),
			"tab" => Self::Tab(
				one_of(&Tab::ALL, Tab::word, first)
					.ok_or_else(|| String::from("git tab takes files, changes or refs"))?,
			),
			"refs" => Self::Refs(refs_op(rest)?),
			"dialog" => Self::Dialog(
				first
					.map(str::to_owned)
					.ok_or_else(|| String::from("git dialog takes a form"))?,
			),
			"menu" => Self::Menu(one_of(&MenuKind::ALL, MenuKind::word, first).ok_or_else(|| {
				String::from("git menu takes commit, branch, tag, stash, file or rows")
			})?),
			"peek" => Self::Peek,
			"wait" => Self::Wait,
			_ => return Err(usage()),
		})
	}

	/// Runs it and settles.
	///
	/// # Errors
	/// No git block (or repository) to act on, or nothing for the command
	/// to show.
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		let _span = tracing::trace_span!("git_world_command").entered();
		if let Self::Open(repo) = self {
			return open(app, repo);
		}
		let (id, origin) = need(app)?;
		match self {
			Self::Open(_) => {},
			Self::Select(target) => return select(app, id, &origin, target),
			Self::Search(query) => {
				git::with_repo(app, id, |repo, _| {
					repo.close_file();
					repo.open_search();
					repo.set_search(query);
				});
				app.render();
				graph::focus_search(app, id);
				return Ok(Settle::Until { done: settled, then: SETTLED_MS });
			},
			Self::Loading => {
				git::with_repo(app, id, |repo, _| {
					repo.clear_selection();
					repo.set_snapshot(Rc::new(Snapshot::default()));
					repo.ready = false;
				});
			},
			Self::Diff(path, mode) => {
				let request = git::repo(app, id)
					.ok_or_else(not_open)
					.and_then(|repo| request(repo, path.as_deref()))?;
				let wip = matches!(request.scope, Scope::Staged | Scope::Unstaged);
				git::with_repo(app, id, |repo, _| {
					if wip {
						repo.select_wip();
					}
					repo.open_file(request, *mode);
				});
				app.render();
				return Ok(Settle::Until { done: settled, then: SETTLED_MS });
			},
			Self::Find(query) => {
				let mode = git::repo(app, id)
					.and_then(|r| r.open.as_ref())
					.map(|o| o.mode)
					.ok_or_else(|| CommandError::Failed(String::from("git find: no file is open")))?;
				if mode == OpenMode::File {
					editor::search(app, id, query);
				} else {
					diff::open_search(app, id);
					git::with_repo(app, id, |repo, _| repo.set_diff_search(Some(query.as_str())));
				}
			},
			Self::Pick(n) => {
				let rows = git::repo(app, id)
					.and_then(|r| r.open.as_ref())
					.and_then(|o| o.doc.as_deref())
					.map(|doc| changed_rows(doc, *n))
					.ok_or_else(|| CommandError::Failed(String::from("git pick: no diff is open")))?;
				git::with_repo(app, id, |repo, _| {
					for row in rows {
						repo.pick_row(row, false, true);
					}
				});
			},
			Self::Context(all) => {
				if git::repo(app, id).and_then(|r| r.open.as_ref()).is_none() {
					return Err(CommandError::Failed(String::from("git context: no diff is open")));
				}
				if *all {
					diff::toggle_all_context(app, id);
				} else {
					diff::expand_context(app, id);
				}
				app.render();
				return Ok(Settle::Until { done: settled, then: SETTLED_MS });
			},
			Self::Set(toggle, on) => {
				let prefs = &mut app.session.settings.git;
				let setting = match toggle {
					Toggle::Split => &mut prefs.diff_split,
					Toggle::Hunk => &mut prefs.diff_hunk_view,
					Toggle::Wrap => &mut prefs.diff_wrap,
					Toggle::Tree => &mut prefs.path_tree,
				};
				*setting = *on;
				app.session.save_settings();
				app.render();
				return Ok(Settle::Until { done: settled, then: SETTLED_MS });
			},
			Self::Whitespace(ws) => {
				app.session.settings.git.diff_whitespace = *ws;
				app.session.save_settings();
				app.session.repos.set_whitespace(*ws);
				app.render();
				return Ok(Settle::Until { done: settled, then: SETTLED_MS });
			},
			Self::Ai(canned) => return ai(app, id, &origin, *canned),
			Self::Tab(tab) => {
				super::files::show_tab(app, tab.files_tab());
				return Ok(Settle::After(SETTLED_MS));
			},
			Self::Refs(op) => match op {
				RefsOp::Fold(key, folded) => {
					let kind = refs::Kind::from_key(key)
						.ok_or_else(|| CommandError::Failed(format!("no Refs section {key:?}")))?;
					refs::set_folded(app, kind, *folded);
				},
				RefsOp::Filter(text) => refs::filter(app, text),
			},
			Self::Dialog(name) => {
				if !dialog::demo(app, &origin, name) {
					return Err(CommandError::Failed(format!("no dialog form {name:?}")));
				}
			},
			Self::Menu(kind) => {
				app.render();
				menu(app, id, &origin, *kind)?;
				return Ok(Settle::After(SETTLED_MS));
			},
			Self::Peek => {
				app.render();
				let commit = shown_commit(app, id)
					.ok_or_else(|| CommandError::Failed(String::from("git peek: no commits")))?;
				let row = graph::row_of(app, id, &commit).ok_or_else(|| {
					CommandError::Failed(String::from("git peek: the commit's row is not drawn"))
				})?;
				let r = app.ui.rect(row);
				if !peek::open(app, id, &commit, row, r.x + r.w * 0.3) {
					return Err(CommandError::Failed(String::from(
						"git peek: the commit is not loaded",
					)));
				}
				return Ok(Settle::After(SETTLED_MS));
			},
			Self::Wait => {
				app.render();
				return Ok(Settle::Until { done: settled, then: SETTLED_MS });
			},
		}
		app.render();
		Ok(Settle::After(SETTLED_MS))
	}
}

/// Parses `git select`'s target.
fn target(text: &str) -> Result<Target, String> {
	let row = |w: &str| w.parse::<usize>().ok();
	Ok(match text {
		"" => return Err(String::from("git select takes wip, none, <n>, <a>..<b> or a revision")),
		"wip" => Target::Wip,
		"none" => Target::None,
		_ => {
			if let Some(n) = row(text) {
				Target::Row(n)
			} else if let Some((a, b)) = text.split_once("..")
				&& let (Some(a), Some(b)) = (row(a), row(b))
			{
				Target::Rows(a, b)
			} else {
				Target::Rev(text.to_owned())
			}
		},
	})
}

/// Parses the words after `git refs`.
fn refs_op(rest: &[&str]) -> Result<RefsOp, String> {
	let usage = || String::from("git refs takes fold <kind>, unfold <kind> or filter [\"<text>\"]");
	let (head, args) = rest.split_first().ok_or_else(usage)?;
	let text = unquote(&args.join(" ")).to_owned();
	match *head {
		"fold" | "unfold" => {
			if refs::Kind::from_key(&text).is_none() {
				return Err(String::from(
					"git refs fold takes branches, remotes, tags, stashes, worktrees or submodules",
				));
			}
			Ok(RefsOp::Fold(text, *head == "fold"))
		},
		"filter" => Ok(RefsOp::Filter(text)),
		_ => Err(usage()),
	}
}

/// Canonical DSL spelling; parses back to the same command.
impl fmt::Display for Git {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Open(Repo::Fixture) => write!(f, "git open fixture"),
			Self::Open(Repo::Media) => write!(f, "git open media"),
			Self::Open(Repo::Dir { spec, .. }) => write!(f, "git open {spec:?}"),
			Self::Select(Target::Wip) => write!(f, "git select wip"),
			Self::Select(Target::None) => write!(f, "git select none"),
			Self::Select(Target::Row(n)) => write!(f, "git select {n}"),
			Self::Select(Target::Rows(a, b)) => write!(f, "git select {a}..{b}"),
			Self::Select(Target::Rev(rev)) => write!(f, "git select {rev:?}"),
			Self::Search(query) => write!(f, "git search {query:?}"),
			Self::Loading => write!(f, "git loading"),
			Self::Diff(path, mode) => {
				write!(f, "git diff")?;
				if let Some(path) = path {
					write!(f, " {path:?}")?;
				}
				match mode {
					OpenMode::Diff => Ok(()),
					OpenMode::File => write!(f, " file"),
					OpenMode::History => write!(f, " history"),
				}
			},
			Self::Find(query) => write!(f, "git find {query:?}"),
			Self::Pick(n) => write!(f, "git pick {n}"),
			Self::Context(all) => write!(f, "git context {}", if *all { "all" } else { "more" }),
			Self::Set(toggle, on) => {
				write!(f, "git set {} {}", toggle.word(), if *on { "on" } else { "off" })
			},
			Self::Whitespace(ws) => {
				let word = WHITESPACE
					.iter()
					.find(|(w, _)| w == ws)
					.map_or("exact", |(_, word)| word);
				write!(f, "git whitespace {word}")
			},
			Self::Ai(canned) => write!(f, "git ai {}", canned.word()),
			Self::Tab(tab) => write!(f, "git tab {}", tab.word()),
			Self::Refs(RefsOp::Fold(kind, true)) => write!(f, "git refs fold {kind}"),
			Self::Refs(RefsOp::Fold(kind, false)) => write!(f, "git refs unfold {kind}"),
			Self::Refs(RefsOp::Filter(text)) if text.is_empty() => write!(f, "git refs filter"),
			Self::Refs(RefsOp::Filter(text)) => write!(f, "git refs filter {text:?}"),
			Self::Dialog(name) => write!(f, "git dialog {name}"),
			Self::Menu(kind) => write!(f, "git menu {}", kind.word()),
			Self::Peek => write!(f, "git peek"),
			Self::Wait => write!(f, "git wait"),
		}
	}
}

/// The git block commands act on: the focused one, else the newest in the
/// current tab.
fn block(app: &Tern) -> Option<u64> {
	let s = &app.session;
	if let Some(pane) = s.focused().filter(|p| p.git().is_some()) {
		return Some(pane.id);
	}
	s.tab()?
		.visible()
		.into_iter()
		.filter(|&id| s.pane(id).and_then(Pane::git).is_some())
		.max()
}

/// The git block commands act on and its repository as an origin.
fn need(app: &Tern) -> Result<(u64, Origin), CommandError> {
	block(app)
		.and_then(|id| Origin::block(app, id).map(|origin| (id, origin)))
		.ok_or_else(|| CommandError::Failed(String::from("no git block (git open first)")))
}

/// The error for a block whose repository is not open.
fn not_open() -> CommandError {
	CommandError::Failed(String::from("the git block's repository is not open"))
}

/// `git open`: a git block on `repo` (one in the tab takes focus).
fn open(app: &mut Tern, repo: &Repo) -> Result<Settle<Tern>, CommandError> {
	let dir = match repo {
		Repo::Fixture => fixture::repo(),
		Repo::Media => fixture::media(),
		Repo::Dir { path, .. } => Ok(path.clone()),
	}
	.map_err(CommandError::Failed)?;
	let dir = stencil_git::repos::Place::local(dir);
	let root = git::block_root(app, &dir).map_err(CommandError::Failed)?;
	match git::block_for(app, &root) {
		Some(id) => app.session.focus(id),
		None => {
			app.session.open_git(root);
		},
	}
	app.render();
	Ok(Settle::Until { done: settled, then: SETTLED_MS })
}

/// `git select`: selects `target` in block `id`'s repository.
fn select(
	app: &mut Tern,
	id: u64,
	origin: &Origin,
	target: &Target,
) -> Result<Settle<Tern>, CommandError> {
	let repo = git::repo(app, id).ok_or_else(not_open)?;
	let row = |n: usize| {
		repo
			.snap
			.commits
			.get(n)
			.map(|c| c.id.clone())
			.ok_or_else(|| CommandError::Failed(format!("git select: no graph row {n}")))
	};
	match target {
		Target::Wip => {
			git::with_repo(app, id, |repo, _| {
				repo.close_file();
				repo.select_wip();
			});
			changes::show(app, origin);
		},
		Target::None => git::with_repo(app, id, |repo, _| repo.clear_selection()),
		Target::Row(n) => {
			let commit = row(*n)?;
			git::with_repo(app, id, |repo, _| {
				repo.close_file();
				repo.jump(&commit);
			});
		},
		Target::Rows(a, b) => {
			let (first, last) = (row(*a)?, row(*b)?);
			git::with_repo(app, id, |repo, _| {
				repo.close_file();
				repo.select_commit(&first, false, false);
				repo.select_commit(&last, true, false);
			});
		},
		Target::Rev(rev) => {
			let (commit, stash) = resolve(repo, rev)
				.ok_or_else(|| CommandError::Failed(format!("git select: no revision {rev:?}")))?;
			git::with_repo(app, id, |repo, _| {
				repo.close_file();
				if stash {
					repo.inspect(&commit);
				} else {
					repo.jump(&commit);
				}
			});
		},
	}
	app.render();
	Ok(Settle::Until { done: settled, then: SETTLED_MS })
}

/// The commit `rev` names in `repo` (`HEAD`, a branch, a tag,
/// `stash@{n}`, an id prefix), and whether it is a stash's (inspected
/// rather than found in the graph).
fn resolve(repo: &RepoSession, rev: &str) -> Option<(String, bool)> {
	let snap = &repo.snap;
	if rev == "HEAD" {
		return snap.head.oid().map(|oid| (oid.to_owned(), false));
	}
	if let Some(n) = rev
		.strip_prefix("stash@{")
		.and_then(|n| n.strip_suffix('}'))
		.and_then(|n| n.parse::<usize>().ok())
	{
		return snap
			.stashes
			.iter()
			.find(|s| s.index == n)
			.map(|s| (s.target.clone(), true));
	}
	let named = snap
		.branches
		.iter()
		.find(|b| b.name == rev)
		.map(|b| b.target.clone())
		.or_else(|| {
			snap
				.tags
				.iter()
				.find(|t| t.name == rev)
				.map(|t| t.target.clone())
		});
	named
		.or_else(|| {
			rev.chars()
				.all(|c| c.is_ascii_hexdigit())
				.then(|| rev.to_owned())
		})
		.map(|commit| (commit, false))
}

/// What `git diff` opens: `path` (or the first changed file) in the
/// working tree, else in the selected commit or range.
fn request(repo: &RepoSession, path: Option<&str>) -> Result<DiffRequest, CommandError> {
	let request = |path: &str, old_path: Option<String>, scope: Scope| DiffRequest {
		path: path.to_owned(),
		old_path,
		scope,
		whitespace: Whitespace::default(),
	};
	let wanted = |p: &str| path.is_none_or(|want| want == p);
	if let Some(f) = repo.snap.working.files.iter().find(|f| wanted(&f.path)) {
		let scope = if f.unstaged.is_some() {
			Scope::Unstaged
		} else {
			Scope::Staged
		};
		return Ok(request(&f.path, f.old_path.clone(), scope));
	}
	if let Some(detail) = &repo.detail
		&& let Some(f) = detail.files.iter().find(|f| wanted(&f.path))
	{
		return Ok(request(&f.path, f.old_path.clone(), Scope::Commit(detail.id.clone())));
	}
	if let Some(range) = &repo.range
		&& let Some(f) = range.files.iter().find(|f| wanted(&f.path))
	{
		let scope = Scope::Range { oldest: range.oldest.clone(), newest: range.newest.clone() };
		return Ok(request(&f.path, f.old_path.clone(), scope));
	}
	Err(CommandError::Failed(match path {
		Some(path) => format!("git diff: {path} is neither changed nor in the selected commits"),
		None => String::from("git diff: nothing changed and no commit selected (git select first)"),
	}))
}

/// The indices of `doc`'s first `n` changed rows.
fn changed_rows(doc: &DiffDoc, n: usize) -> Vec<usize> {
	doc.rows
		.iter()
		.enumerate()
		.filter(|(_, r)| matches!(r.kind, RowKind::Added | RowKind::Deleted | RowKind::Changed))
		.map(|(i, _)| i)
		.take(n)
		.collect()
}

/// `git ai`: a canned AI answer on `HEAD`, or the AI staging banner.
fn ai(app: &mut Tern, id: u64, origin: &Origin, canned: Ai) -> Result<Settle<Tern>, CommandError> {
	let instruction = String::from("the login redirect fix and its tests");
	let (task, state) = match canned {
		Ai::Explain => (
			AiAsk::Explain,
			AiState::Text(String::from(
				"This commit **moves the graph layout** off the UI thread.\n\n- `layout()` now runs \
				 in the worker\n- rows are cached per snapshot\n\nNo behavior changes for users.",
			)),
		),
		Ai::Message => (AiAsk::Recompose, AiState::Message {
			summary: String::from("refactor(graph): compute lane layout on the worker"),
			body:    String::from(
				"Move layout() into the worker so large histories\nno longer block the UI thread.",
			),
		}),
		Ai::Staging | Ai::Staged => {
			let staging = if canned == Ai::Staging {
				AiStaging::shown(instruction, String::from("Judging 7/12 changes…"), None)
			} else {
				let outcome = Outcome {
					matched_files: 2,
					total_files:   5,
					staged_hunks:  3,
					total_hunks:   11,
					whole_files:   1,
				};
				AiStaging::shown(instruction, String::new(), Some(Ok(outcome)))
			};
			git::with_repo(app, id, |repo, _| {
				repo.close_file();
				repo.select_wip();
				repo.staging = Some(staging);
			});
			changes::show(app, origin);
			app.render();
			return Ok(Settle::After(SETTLED_MS));
		},
	};
	let head = git::repo(app, id)
		.and_then(|r| r.snap.head.oid().map(str::to_owned))
		.ok_or_else(|| CommandError::Failed(String::from("git ai: HEAD has no commit")))?;
	git::with_repo(app, id, |repo, _| {
		repo.close_file();
		repo.select_commit(&head, false, false);
		repo.ai = Some(AiPanel { task, commit: Some(head.clone()), state });
	});
	app.render();
	Ok(Settle::Until { done: settled, then: SETTLED_MS })
}

/// The selected commit of block `id`, else `HEAD`'s.
fn shown_commit(app: &Tern, id: u64) -> Option<String> {
	let repo = git::repo(app, id)?;
	match &repo.sel {
		Selection::Commits { ids, .. } => ids.first().cloned(),
		_ => repo.snap.head.oid().map(str::to_owned),
	}
}

/// `git menu`: opens `kind`'s context menu where a right click would.
fn menu(app: &mut Tern, id: u64, origin: &Origin, kind: MenuKind) -> Result<(), CommandError> {
	let missing = |what: &str| CommandError::Failed(format!("git menu: {what}"));
	let repo = git::repo(app, id).ok_or_else(not_open)?;
	let snap = Rc::clone(&repo.snap);
	let block = git::view(app, id).map(|v| v.regions.graph);
	let area = block.map(|b| app.ui.rect(b)).unwrap_or_default();
	let (x, y) = (area.x + area.w * 0.4, area.y + area.h * 0.3);
	match kind {
		MenuKind::Commit => {
			let commit = shown_commit(app, id).ok_or_else(|| missing("no commits"))?;
			let (x, y) = graph::row_of(app, id, &commit)
				.map(|row| app.ui.rect(row))
				.map_or((x, y), |r| (r.x + r.w * 0.4, r.y + r.h));
			menus::commit(app, origin, &commit, x, y);
		},
		MenuKind::Branch => {
			let name = snap
				.head
				.branch()
				.ok_or_else(|| missing("HEAD is detached"))?;
			menus::branch(app, origin, name, None, x, y);
		},
		MenuKind::Tag => {
			let tag = snap.tags.first().ok_or_else(|| missing("no tags"))?;
			menus::tag(app, origin, &tag.name, x, y);
		},
		MenuKind::Stash => {
			let stash = snap.stashes.first().ok_or_else(|| missing("no stashes"))?;
			menus::stash(app, origin, stash.index, x, y);
		},
		MenuKind::File => {
			let file = snap
				.working
				.files
				.first()
				.ok_or_else(|| missing("nothing changed"))?;
			let scope = if file.unstaged.is_some() {
				menus::FileScope::Unstaged
			} else {
				menus::FileScope::Staged
			};
			menus::file(app, origin, &file.path, scope, x, y);
		},
		MenuKind::Rows => {
			let picked = git::repo(app, id)
				.and_then(|r| r.open.as_ref())
				.is_some_and(|o| !o.rows.is_empty());
			if !picked {
				return Err(missing("no diff rows picked (git pick first)"));
			}
			let surface = git::view(app, id).map(|v| v.regions.surface);
			let r = surface.map_or(area, |s| app.ui.rect(s));
			menus::rows(app, id, r.x + r.w * 0.5, r.y + r.h * 0.4);
		},
	}
	Ok(())
}

/// Whether the git block commands act on has its repository read, the
/// selection's detail and the open file loaded (highlighted, images on
/// screen), or failed to open it.
fn settled(app: &Tern) -> bool {
	let Some(id) = block(app) else {
		return true;
	};
	if git::view(app, id).and_then(GitView::failed).is_some() {
		return true;
	}
	let Some(repo) = git::repo(app, id) else {
		return false;
	};
	let detail = match &repo.sel {
		Selection::Commits { ids, .. } if ids.len() > 1 => repo.range.is_some(),
		Selection::Commits { .. } => repo.detail.is_some(),
		Selection::None | Selection::Wip => true,
	};
	repo.ready
		&& detail
		&& repo.open.as_ref().is_none_or(|open| {
			open_loaded(open)
				&& match open.mode {
					OpenMode::File => editor::settled(app, id),
					OpenMode::Diff | OpenMode::History => {
						diff::lit(app, id) != Some(false) && diff::media::settled(app, id)
					},
				}
		})
}

/// Whether the open file's current mode has its content (or failed).
fn open_loaded(o: &Open) -> bool {
	o.error.is_some()
		|| match o.mode {
			OpenMode::Diff => o.doc.is_some(),
			OpenMode::File => o.file.is_some(),
			OpenMode::History => {
				o.history.as_ref().is_some_and(|h| h.is_empty())
					|| o.picked.as_ref().is_some_and(|id| {
						o.doc
							.as_ref()
							.is_some_and(|d| d.request.scope == Scope::Commit(id.clone()))
					})
			},
		}
}

/// `commit:<id>`, `range`, `staged`, `unstaged`.
fn scope_name(scope: &Scope) -> String {
	match scope {
		Scope::Commit(id) => format!("commit:{id}"),
		Scope::Range { .. } => String::from("range"),
		Scope::Staged => String::from("staged"),
		Scope::Unstaged => String::from("unstaged"),
	}
}

/// Reads one repository's live status and capped history without scanning other
/// blocks.
pub fn read(app: &Tern, id: u64, caps: &super::read::Caps) -> Value {
	let Some(view) = app.stage.git(id) else {
		return json!({ "ready": false });
	};
	let mut value = json!({ "root": view.root.root, "ready": false });
	let Some(repo) = app.session.repos.get(&view.root) else {
		return value;
	};
	let snap = &repo.snap;
	value["ready"] = json!(repo.ready);
	value["provisional"] = json!(snap.provisional);
	value["running"] = json!(repo.running.iter().map(|p| &p.label).collect::<Vec<_>>());
	if !repo.ready && !snap.provisional {
		return value;
	}
	value["head"] = match &snap.head {
		Head::Branch { name, oid } => json!({ "branch": name, "oid": oid, "detached": false }),
		Head::Detached { oid } => json!({ "branch": null, "oid": oid, "detached": true }),
	};
	value["upstream"] = json!(
		snap
			.branches
			.iter()
			.find(|b| b.remote.is_none() && Some(b.name.as_str()) == snap.head.branch())
			.and_then(|b| b.upstream.as_ref().map(|name| json!({
				"name": name, "ahead": b.ahead, "behind": b.behind,
			})))
	);
	value["operation"] = json!(snap.operation.as_ref().map(|o| o.kind.as_str()));
	value["selection"] = match &repo.sel {
		Selection::None => json!({ "kind": "none" }),
		Selection::Wip => json!({ "kind": "wip" }),
		Selection::Commits { ids, .. } => json!({ "kind": "commits", "ids": ids }),
	};
	value["open"] = json!(repo.open.as_ref().map(|o| json!({
		"path": o.request.path, "mode": format!("{:?}", o.mode).to_lowercase(),
	})));
	#[derive(Clone, Copy)]
	enum Side {
		Staged,
		Unstaged,
	}
	let status = |side: Side| {
		let change = |f: &stencil_git::model::WorkingFile| match side {
			Side::Staged => f.staged,
			Side::Unstaged => f.unstaged,
		};
		let files = snap.working.files.iter().filter(|f| change(f).is_some());
		let total = files.clone().count();
		let rows: Vec<_> = files
			.take(caps.rows)
			.map(|f| {
				json!({
					"path": f.path, "old_path": f.old_path, "change": change(f).map(|c| c.as_str()),
				})
			})
			.collect();
		(rows, total)
	};
	let (staged, staged_total) = status(Side::Staged);
	let (unstaged, unstaged_total) = status(Side::Unstaged);
	value["staged_more"] = json!(staged_total.saturating_sub(staged.len()));
	value["unstaged_more"] = json!(unstaged_total.saturating_sub(unstaged.len()));
	value["staged"] = json!(staged);
	value["unstaged"] = json!(unstaged);
	let conflicts = snap.working.files.iter().filter(|f| {
		f.conflict.is_some()
			|| f.staged == Some(stencil_git::model::Change::Conflicted)
			|| f.unstaged == Some(stencil_git::model::Change::Conflicted)
	});
	let total = conflicts.clone().count();
	let conflicts: Vec<_> = conflicts.take(caps.rows).map(|f| &f.path).collect();
	value["conflicts_more"] = json!(total.saturating_sub(conflicts.len()));
	value["conflicts"] = json!(conflicts);
	let from = caps
		.from
		.unwrap_or(1)
		.saturating_sub(1)
		.min(snap.commits.len());
	let commits: Vec<_> = snap
		.commits
		.iter()
		.skip(from)
		.take(caps.rows)
		.map(|c| {
			json!({
				"id": c.id, "subject": super::read::prefix(&c.subject, caps.chars),
				"author": super::read::prefix(&c.author, caps.chars), "time": c.time,
				"subject_clipped": super::read::prefix(&c.subject, caps.chars).len() < c.subject.len(),
			})
		})
		.collect();
	value["first"] = json!(from + 1);
	value["total"] = json!(snap.commits.len());
	value["more"] = json!(snap.commits.len().saturating_sub(from + commits.len()));
	value["has_more"] = json!(snap.has_more);
	value["commits"] = json!(commits);
	value["stashes"] = json!(snap.stashes.len());
	value
}

/// Every git block for `state.git_blocks.blocks[]`.
///
/// Each has its repository (head,
/// counts, selection, open file, search, running operations, undo and
/// travel), whether it has focus, its file view and image compare; then
/// the window's dialog, peek, Files tab and Refs tab.
pub fn state(app: &Tern) -> Value {
	let focused = block(app);
	let blocks: Vec<Value> = app
		.stage
		.gits()
		.map(|(id, view)| {
			let repo = app.session.repos.get(&view.root).map(|r| {
				let snap = &r.snap;
				let head = match &snap.head {
					Head::Branch { name, oid } => {
						json!({ "branch": name, "oid": oid, "detached": false })
					},
					Head::Detached { oid } => json!({ "branch": null, "oid": oid, "detached": true }),
				};
				let selection = match &r.sel {
					Selection::None => json!({ "kind": "none" }),
					Selection::Wip => json!({ "kind": "wip" }),
					Selection::Commits { ids, .. } => json!({ "kind": "commits", "ids": ids }),
				};
				let open = r.open.as_ref().map(|o| {
					json!({
						"path": o.request.path,
						"scope": scope_name(&o.request.scope),
						"mode": format!("{:?}", o.mode).to_lowercase(),
						"loaded": o.doc.is_some() || o.file.is_some() || o.history.is_some(),
						"error": o.error,
						"picked": o.rows.len(),
					})
				});
				json!({
					"name": snap.name,
					"path": r.root.display().to_string(),
					"ready": r.ready,
					"head": head,
					"commits": snap.commits.len(),
					"has_more": snap.has_more,
					"branches": snap.branches.iter().filter(|b| b.remote.is_none()).count(),
					"remote_branches": snap.branches.iter().filter(|b| b.remote.is_some()).count(),
					"tags": snap.tags.len(),
					"stashes": snap.stashes.len(),
					"staged": snap.working.staged().count(),
					"unstaged": snap.working.unstaged().count(),
					"operation": snap.operation.as_ref().map(|o| o.kind.as_str()),
					"selection": selection,
					"open": open,
					"search": r.search.as_ref().map(|q| q.query.clone()),
					"running": r.running.iter().map(|p| p.label.clone()).collect::<Vec<_>>(),
					"undo": r.undo.len(),
					"redo": r.redo.len(),
					"back": r.can_travel(Travel::Back),
					"forward": r.can_travel(Travel::Forward),
				})
			});
			json!({
				"id": id,
				"focused": focused == Some(id),
				"repo": repo,
				"editor": editor::state(app, id),
				"media": diff::media::state(app, id),
			})
		})
		.collect();
	let tab = match super::files::tab(app) {
		FilesTab::Files => Tab::Files,
		FilesTab::Changes => Tab::Changes,
		FilesTab::Refs => Tab::Refs,
	};
	json!({
		"blocks": blocks,
		"dialog": dialog::is_open(app),
		"peek": peek::root(app).is_some_and(|p| app.ui.contains(p)),
		"files_tab": tab.word(),
		"refs": refs::state(app),
	})
}

#[cfg(test)]
mod tests {
	use std::path::PathBuf;

	use super::Git;

	#[test]
	fn world_commands_print_back_as_they_parse() {
		for text in [
			"git open fixture",
			"git open media",
			"git open \"fixtures/repo\"",
			"git select wip",
			"git select none",
			"git select 3",
			"git select 0..2",
			"git select \"stash@{0}\"",
			"git search \"fix\"",
			"git loading",
			"git diff",
			"git diff \"src/lib.rs\" file",
			"git diff history",
			"git find \"lanes\"",
			"git pick 3",
			"git context more",
			"git context all",
			"git set split on",
			"git set tree off",
			"git whitespace ignore-formatting",
			"git ai staged",
			"git tab changes",
			"git refs fold tags",
			"git refs unfold remotes",
			"git refs filter \"v0\"",
			"git refs filter",
			"git dialog branch",
			"git menu rows",
			"git peek",
			"git wait",
		] {
			let words: Vec<&str> = text.split(' ').skip(1).collect();
			let git = Git::parse(&words, |p: &str| Ok(PathBuf::from(p))).expect(text);
			assert_eq!(git.to_string(), text);
		}
	}

	#[test]
	fn digits_select_rows_and_other_words_revisions() {
		let parse =
			|text: &str| Git::parse(&["select", text], |p: &str| Ok(PathBuf::from(p))).unwrap();
		assert_eq!(parse("12"), Git::Select(super::Target::Row(12)));
		assert_eq!(parse("1..x"), Git::Select(super::Target::Rev(String::from("1..x"))));
		assert_eq!(parse("v0.1.0"), Git::Select(super::Target::Rev(String::from("v0.1.0"))));
	}
}
