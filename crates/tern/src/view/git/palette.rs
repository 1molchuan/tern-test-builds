//! The palette's git rows: commands on the focused repository, its
//! branches, loaded commits and changed files, and the diff surface's
//! commands while a file is open.
//!
//! They list while [`super::focused_root`] names a repository (Clone
//! repository… and Create repository… always): a few of each group in the
//! palette's All scope, every branch or loaded commit in its Branches and
//! Commits scopes (the toolbar's branch crumb opens Branches: [`branches`]).
//! The palette opens the focused repository when nothing showed it yet
//! ([`prepare`]).
//!
//! [`Context`] is a borrowed snapshot of the repository the rows read;
//! [`search`] turns it, a [`Scope`] and the typed query into ranked
//! [`Section`]s of [`Item`]s, which the palette lists among its own rows
//! ([`Listed`]). Choosing an item runs its [`Action`] on the repository's
//! [`Origin`] ([`run`]); actions are plain data so the registry can be
//! tested. Actions that show something in a git block (a diff, a commit,
//! the graph's search) use the focused block, else reveal one
//! ([`super::reveal`]).

use stencil_git::{
	model::{
		Branch, Commit, DiffRequest, Head, LfsOp, Oid, PullMode, ResetMode, Scope as DiffScope,
		WorkingFile,
	},
	notes::{Level, Notes},
	ops::Op,
	repo::{OpenMode, RepoSession, RowAction, Selection, Travel},
	repos::Place,
};
use stencil_icons::Icon;
use stencil_kit::fuzzy::fuzzy;
use stencil_ui::{NodeId, Shortcut, ui};

use super::{
	Origin, changes, dialog, dialog::Form, diff::Zoom, editor, graph, menus, toolbar, travel,
};
use crate::view::{
	Tern,
	commands::Command,
	keymap::{self, GitKey},
	palette::Scope,
	prefs,
};

/// Most loaded commits the Commits group scans per keystroke (newest
/// first).
const COMMIT_SCAN: usize = 20_000;
/// Most rows a scoped list shows (bounds the DOM for huge ref lists).
const SCOPED_CAP: usize = 300;
/// Score of a commit whose id starts with the typed hex prefix.
const SHA_SCORE: f64 = 60.0;
/// Least fuzzy score per query char a commit subject or file path needs
/// without containing the query: long texts hold most queries as a
/// scattered subsequence, which is noise (`fetch` in `feat: bound cached
/// …`); word-start runs (`mrs` → `src/main.rs`) stay.
const TIGHT: f64 = 4.5;

/// A palette section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
	/// Diff surface commands (the editor variant), while a diff is open.
	Editor,
	/// Git commands.
	Commands,
	/// Branches to check out.
	Branches,
	/// Loaded commits to jump to.
	Commits,
	/// Changed working-tree files to open.
	Files,
}

impl Group {
	/// The section header (the palette groups its rows by it).
	pub const fn title(self) -> &'static str {
		match self {
			Self::Editor => "Diff",
			Self::Commands => "Git",
			Self::Branches => "Branches",
			Self::Commits => "Commits",
			Self::Files => "Changed files",
		}
	}

	/// Rows shown in `scope`, with or without a query. The All scope lists
	/// every command, as it does the palette's own, and a few refs,
	/// commits and files (their scopes list the rest).
	const fn cap(self, scope: Scope, querying: bool) -> usize {
		match (scope, querying) {
			(Scope::All, false) => match self {
				Self::Editor | Self::Commands => SCOPED_CAP,
				Self::Branches | Self::Commits => 5,
				Self::Files => 6,
			},
			(Scope::All, true) => match self {
				Self::Editor | Self::Commands => SCOPED_CAP,
				Self::Branches | Self::Files => 8,
				Self::Commits => 10,
			},
			_ => SCOPED_CAP,
		}
	}

	/// The scope listing all of the group, when it has one.
	const fn scope(self) -> Option<Scope> {
		match self {
			Self::Branches => Some(Scope::Branches),
			Self::Commits => Some(Scope::Commits),
			Self::Editor | Self::Commands | Self::Files => None,
		}
	}
}

/// What leads a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lead {
	/// An icon tile.
	Icon(Icon),
	/// A change-kind letter pill (`M`, `modified`).
	Status(&'static str, &'static str),
	/// The author's avatar.
	Avatar {
		/// Author name.
		name:  String,
		/// Author email.
		email: String,
	},
}

/// What trails a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hint {
	/// Nothing.
	None,
	/// The keys the keymap runs this keymap action by (rebindable).
	Keys(keymap::Action),
	/// A view's own fixed chord, spelled as keybinds spell it
	/// (`cmd+enter`).
	Chord(&'static str),
	/// Dim mono text (`current`, `3d ago`).
	Text(String),
}

/// What choosing an item does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
	/// Next hunk in the open diff.
	NextChange,
	/// Previous hunk in the open diff.
	PrevChange,
	/// Next changed file in the open diff's list.
	NextFile,
	/// Previous changed file in the open diff's list.
	PrevFile,
	/// Wrap (or stop wrapping) long diff lines.
	ToggleWrap,
	/// Cycle diff whitespace handling.
	CycleWhitespace,
	/// One hunk at a time.
	ToggleHunkView,
	/// Reveal more unchanged lines around the current hunk.
	ExpandContext,
	/// Reveal every unchanged line, or fold them again.
	AllContext,
	/// Stage the unstaged changes a description matches, with AI.
	AiStage,
	/// Flip split / unified diffs.
	ToggleSplit,
	/// Show the open file (or the current context's first file) in a mode.
	View(OpenMode),
	/// Flip the open file between history and diff.
	ToggleHistory,
	/// Close the diff surface.
	CloseDiff,
	/// Step the diff text size.
	Zoom(Zoom),
	/// Back or forward through selections and opened diffs.
	Travel(Travel),
	/// Find in the open diff.
	FindInDiff,
	/// Stage (`true`) or unstage the open working-tree file.
	StageOpen(bool),
	/// Open the open file in the external editor.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	EditOpen,
	/// Edit the open working-tree file in a file block.
	EditFile,
	/// Stage, unstage or discard the picked diff rows.
	Rows(RowAction),
	/// Commit the composer (and push).
	Commit {
		/// Push afterwards.
		push: bool,
	},
	/// The new-branch form.
	CreateBranch,
	/// Fetch every remote.
	Fetch,
	/// Pull (the preferred mode when `None`).
	Pull(Option<PullMode>),
	/// Push the current branch.
	Push,
	/// Force-push the current branch with lease (confirmed).
	ForcePush,
	/// Stage every change.
	StageAll,
	/// Unstage everything.
	UnstageAll,
	/// Stash every change.
	Stash,
	/// Stash with a message (form).
	StashMessage,
	/// Pop the newest stash.
	PopStash,
	/// Apply the newest stash, keeping it.
	ApplyStash,
	/// Toggle amend in the composer.
	ToggleAmend,
	/// Path list / tree in file lists.
	TogglePathTree,
	/// Select the working tree (the Files pane's Changes tab).
	SelectWip,
	/// Undo the newest operation.
	Undo,
	/// Redo the newest undone operation.
	Redo,
	/// Open a shell block in the repository.
	OpenTerminal,
	/// Open the repository in the external editor.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	ExternalEditor,
	/// Search the graph.
	SearchCommits,
	/// Explain (or recompose) the selected commit with AI.
	ExplainAi,
	/// Write a message for the staged changes with AI.
	ComposeAi,
	/// The add-remote form.
	AddRemote,
	/// Continue the in-progress operation.
	Continue,
	/// Abort the in-progress operation.
	Abort,
	/// Check out the selected commit (detached).
	CheckoutCommit(Oid),
	/// New branch at the selected commit.
	BranchHere(Oid),
	/// New tag at the selected commit.
	TagHere(Oid),
	/// Cherry-pick the selected commit.
	CherryPick(Oid),
	/// Revert the selected commit.
	Revert(Oid),
	/// Reset the current branch to the selected commit (hard is confirmed).
	Reset(Oid, ResetMode),
	/// Rewrite `HEAD`'s message (form).
	EditMessage,
	/// Copy a commit id.
	CopySha(Oid),
	/// Copy the current branch name.
	CopyBranch(String),
	/// Save the selected commit as a patch (form).
	SavePatch(Oid),
	/// A `git lfs` subcommand.
	Lfs(LfsOp),
	/// Re-read the repository.
	Refresh,
	/// Select `HEAD` in the graph.
	JumpHead,
	/// The clone form.
	CloneRepo,
	/// The create-repository form.
	InitRepo,
	/// Open Preferences › Git.
	Prefs,
	/// List another palette scope.
	Scope(Scope),
	/// Check out a branch (`origin/x` makes a tracking branch).
	Checkout(String),
	/// Select a commit and scroll the graph to it.
	Jump(Oid),
	/// Open a changed file's diff.
	OpenFile(DiffRequest),
}

/// One palette row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
	/// Its section.
	pub group:    Group,
	/// Fuzzy-matched, highlighted label.
	pub label:    String,
	/// Secondary mono text, matched when the label is not.
	pub sub:      Option<String>,
	/// Extra words matched last (synonyms, the git command name).
	pub keywords: &'static str,
	/// Leading visual.
	pub lead:     Lead,
	/// Trailing hint.
	pub hint:     Hint,
	/// Destructive (tinted).
	pub danger:   bool,
	/// What choosing it does.
	pub action:   Action,
}

impl Item {
	/// An item with an icon and no sub, hint or keywords.
	fn new(group: Group, label: impl Into<String>, icon: Icon, action: Action) -> Self {
		Self {
			group,
			label: label.into(),
			sub: None,
			keywords: "",
			lead: Lead::Icon(icon),
			hint: Hint::None,
			danger: false,
			action,
		}
	}

	/// Sets the sub text.
	fn sub(mut self, sub: impl Into<String>) -> Self {
		self.sub = Some(sub.into());
		self
	}

	/// Sets the keywords.
	const fn keys(mut self, keywords: &'static str) -> Self {
		self.keywords = keywords;
		self
	}

	/// Shows the keys of git keymap action `key`.
	fn kbd(mut self, key: GitKey) -> Self {
		self.hint = Hint::Keys(keymap::Action::Git(key));
		self
	}

	/// Shows the keys of palette command `command`.
	fn command(mut self, command: Command) -> Self {
		self.hint = Hint::Keys(keymap::Action::Run(command));
		self
	}

	/// Shows a view's own fixed chord.
	fn chord(mut self, spelled: &'static str) -> Self {
		self.hint = Hint::Chord(spelled);
		self
	}

	/// Sets a text hint.
	fn note(mut self, text: impl Into<String>) -> Self {
		self.hint = Hint::Text(text.into());
		self
	}

	/// Marks it destructive.
	const fn danger(mut self) -> Self {
		self.danger = true;
		self
	}

	/// The icon the palette's row tile shows (status pills and avatars
	/// replace it: [`decorate`]).
	pub const fn icon(&self) -> Icon {
		match self.lead {
			Lead::Icon(icon) => icon,
			Lead::Status(..) => Icon::File,
			Lead::Avatar { .. } => Icon::Commit,
		}
	}
}

/// A ranked item: the item and its highlighted label chars.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
	/// The item.
	pub item:  Item,
	/// Rank (higher first).
	pub score: f64,
	/// Label char indices to highlight.
	pub marks: Vec<usize>,
}

/// One shown section.
#[derive(Clone, Debug, PartialEq)]
pub struct Section {
	/// Which.
	pub group: Group,
	/// Shown rows, best first while querying.
	pub hits:  Vec<Hit>,
	/// Matches beyond the shown rows.
	pub more:  usize,
}

/// The rows the palette lists now: its `Action::Git(n)` rows are
/// `hits[n]`; `more` counts each group's matches beyond them.
#[derive(Debug, Default)]
pub struct Listed {
	/// The listed rows, in listing order.
	pub hits: Vec<Hit>,
	/// Matches beyond the shown rows, per group.
	pub more: Vec<(Group, usize)>,
}

/// The open diff, as the editor commands see it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenCtx {
	/// Diff, file or history.
	pub mode:     OpenMode,
	/// Working-tree side (`Some(true)` staged, `Some(false)` unstaged).
	pub wip:      Option<bool>,
	/// Rows are picked (line staging).
	pub picked:   bool,
	/// The diff has hunks to step through.
	pub has_hunk: bool,
	/// The working-tree file can be edited (in a file block).
	pub can_edit: bool,
}

/// The focused repository, as the palette sees it.
#[derive(Clone, Debug)]
pub struct RepoCtx<'a> {
	/// `HEAD`.
	pub head:      &'a Head,
	/// Local and remote-tracking branches.
	pub branches:  &'a [Branch],
	/// Loaded commits, newest first.
	pub commits:   &'a [Commit],
	/// Changed working-tree files.
	pub files:     &'a [WorkingFile],
	/// Stash entries.
	pub stashes:   usize,
	/// An in-progress merge / rebase / cherry-pick / revert (its name).
	pub operation: Option<&'static str>,
	/// The open diff.
	pub open:      Option<OpenCtx>,
	/// The single selected commit.
	pub selected:  Option<&'a str>,
	/// The composer amends.
	pub amend:     bool,
	/// Label of the operation undo would revert.
	pub undo:      Option<String>,
	/// Label of the operation redo would re-apply.
	pub redo:      Option<String>,
	/// There is a selection or diff to go back to.
	pub back:      bool,
	/// There is a step back to undo.
	pub forward:   bool,
	/// The file View diff / View file / File history open without a diff
	/// open (the first changed file, or the selected commit's first file).
	pub file:      Option<DiffRequest>,
	/// The repository is on this machine: the external editor opens it.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	pub here:      bool,
}

/// Everything the git rows list, borrowed from the app.
#[derive(Clone, Debug)]
pub struct Context<'a> {
	/// The focused repository, once open.
	pub repo:  Option<RepoCtx<'a>>,
	/// Diffs render side by side.
	pub split: bool,
	/// File lists render as trees.
	pub tree:  bool,
	/// Unix seconds (for ages).
	pub now:   i64,
}

/// The ranked sections for `query` in `scope`.
pub fn search(ctx: &Context<'_>, scope: Scope, query: &str) -> Vec<Section> {
	let _span = tracing::trace_span!("git_palette_search").entered();
	let q = query.trim();
	let querying = !q.is_empty();
	let groups: &[Group] = match scope {
		Scope::All => {
			&[Group::Editor, Group::Commands, Group::Branches, Group::Commits, Group::Files]
		},
		Scope::Commands => &[Group::Editor, Group::Commands],
		Scope::Branches => &[Group::Branches],
		Scope::Commits => &[Group::Commits],
		_ => &[],
	};
	groups
		.iter()
		.filter_map(|&group| {
			let cap = group.cap(scope, querying);
			let mut hits = match group {
				Group::Commits => commits(ctx, q),
				Group::Files => rank_long(items(ctx, group), q),
				_ => rank(items(ctx, group), q),
			};
			if hits.is_empty() {
				return None;
			}
			let more = hits.len().saturating_sub(cap);
			hits.truncate(cap);
			Some(Section { group, hits, more })
		})
		.collect()
}

/// `c` lowercased to one char (indices stay aligned with the text).
fn lower(c: char) -> char {
	c.to_lowercase().next().unwrap_or(c)
}

/// Matches `query` against a long text (a commit subject, a path): a
/// case-insensitive substring scores like a fuzzy run of consecutive hits
/// (a little under a short label with the same run, so commands stay
/// first; higher at a word start, earlier better); otherwise only a tight
/// fuzzy match counts.
fn long_match(query: &str, text: &str) -> Option<(f64, Vec<usize>)> {
	let q: Vec<char> = query.chars().map(lower).collect();
	if q.is_empty() {
		return Some((0.0, Vec::new()));
	}
	let t: Vec<char> = text.chars().map(lower).collect();
	if let Some(at) = t.windows(q.len()).position(|w| w == q.as_slice()) {
		let start = at == 0 || !t[at - 1].is_alphanumeric();
		let score = 6.0 * q.len() as f64 - if start { 1.5 } else { 5.5 } - at as f64 * 0.01;
		return Some((score, (at..at + q.len()).collect()));
	}
	let chars = q.iter().filter(|c| !c.is_whitespace()).count() as f64;
	fuzzy(query, text)
		.filter(|m| m.score >= TIGHT * chars)
		.map(|m| (m.score, m.hits))
}

/// [`rank`] for items with long labels: [`long_match`] on the label, else
/// the sub line.
fn rank_long(items: Vec<Item>, query: &str) -> Vec<Hit> {
	let mut hits: Vec<Hit> = items
		.into_iter()
		.filter_map(|item| {
			let (score, marks) = long_match(query, &item.label).or_else(|| {
				let (score, _) = long_match(query, item.sub.as_deref()?)?;
				Some((score - 3.0, Vec::new()))
			})?;
			Some(Hit { item, score, marks })
		})
		.collect();
	if !query.is_empty() {
		hits.sort_by(|a, b| b.score.total_cmp(&a.score));
	}
	hits
}

/// Matches `query` against an item: the label (highlighted), else the sub
/// line, else the keywords, each a little weaker.
fn score(item: &Item, query: &str) -> Option<(f64, Vec<usize>)> {
	if let Some(m) = fuzzy(query, &item.label) {
		return Some((m.score, m.hits));
	}
	if let Some(m) = item.sub.as_deref().and_then(|s| fuzzy(query, s)) {
		return Some((m.score - 3.0, Vec::new()));
	}
	fuzzy(query, item.keywords).map(|m| (m.score - 4.0, Vec::new()))
}

/// Keeps the items matching `query`, best first (registry order breaks
/// ties and orders everything without a query).
fn rank(items: Vec<Item>, query: &str) -> Vec<Hit> {
	let mut hits: Vec<Hit> = items
		.into_iter()
		.filter_map(|item| {
			let (score, marks) = score(&item, query)?;
			Some(Hit { item, score, marks })
		})
		.collect();
	if !query.is_empty() {
		hits.sort_by(|a, b| b.score.total_cmp(&a.score));
	}
	hits
}

/// Every candidate of `group` in registry order.
fn items(ctx: &Context<'_>, group: Group) -> Vec<Item> {
	match group {
		Group::Editor => editor_items(ctx),
		Group::Commands => commands(ctx),
		Group::Branches => branch_items(ctx),
		Group::Files => files(ctx),
		Group::Commits => Vec::new(),
	}
}

/// The editor variant: diff-surface commands while a diff is open.
fn editor_items(ctx: &Context<'_>) -> Vec<Item> {
	let Some(open) = ctx.repo.as_ref().and_then(|r| r.open) else {
		return Vec::new();
	};
	let g = Group::Editor;
	let mut items = Vec::new();
	if open.has_hunk {
		items.push(
			Item::new(g, "Next change", Icon::Chev, Action::NextChange)
				.kbd(GitKey::NextHunk)
				.keys("hunk down"),
		);
		items.push(
			Item::new(g, "Previous change", Icon::ChevUp, Action::PrevChange)
				.kbd(GitKey::PrevHunk)
				.keys("hunk up"),
		);
	}
	items.push(
		Item::new(g, "Next file", Icon::ChevR, Action::NextFile)
			.kbd(GitKey::NextFile)
			.keys("file down"),
	);
	items.push(
		Item::new(g, "Previous file", Icon::Back, Action::PrevFile)
			.kbd(GitKey::PrevFile)
			.keys("file up"),
	);
	if open.mode != OpenMode::History {
		items.push(
			Item::new(g, "Toggle line wrap", Icon::Type, Action::ToggleWrap)
				.kbd(GitKey::Wrap)
				.keys("wrap long lines"),
		);
		items.push(
			Item::new(g, "Cycle whitespace handling", Icon::Funnel, Action::CycleWhitespace)
				.kbd(GitKey::Whitespace)
				.keys("ignore whitespace formatting imports"),
		);
		items.push(
			Item::new(g, "Toggle hunk view", Icon::Layers, Action::ToggleHunkView)
				.kbd(GitKey::HunkView)
				.keys("one change at a time"),
		);
	}
	if open.mode != OpenMode::File {
		items.push(
			Item::new(g, "Expand context", Icon::Unfold, Action::ExpandContext)
				.kbd(GitKey::ExpandContext)
				.keys("show more unchanged lines around the change"),
		);
		items.push(
			Item::new(g, "Toggle all unchanged lines", Icon::Unfold, Action::AllContext)
				.kbd(GitKey::AllContext)
				.keys("expand collapse fold unfold full context"),
		);
	}
	let (split_label, split_icon) = if ctx.split {
		("Unified view", Icon::Unified)
	} else {
		("Split view", Icon::Split)
	};
	items.push(
		Item::new(g, split_label, split_icon, Action::ToggleSplit)
			.keys("toggle split view side by side layout"),
	);
	if open.mode != OpenMode::Diff {
		items.push(
			Item::new(g, "View diff", Icon::Diff, Action::View(OpenMode::Diff))
				.keys("toggle diff view"),
		);
	}
	if open.mode != OpenMode::File {
		items.push(
			Item::new(g, "View file", Icon::File, Action::View(OpenMode::File))
				.keys("toggle file view whole"),
		);
	}
	let history = if open.mode == OpenMode::History {
		"Hide file history"
	} else {
		"File history"
	};
	items.push(
		Item::new(g, history, Icon::History, Action::ToggleHistory).keys("toggle file history log"),
	);
	let find = if open.mode == OpenMode::File {
		"Find in file"
	} else {
		"Find in diff"
	};
	items.push(
		Item::new(g, find, Icon::Search, Action::FindInDiff)
			.kbd(GitKey::Find)
			.keys("search"),
	);
	if open.can_edit {
		items.push(
			Item::new(g, "Edit file", Icon::Pen, Action::EditFile)
				.kbd(GitKey::Edit)
				.keys("change modify write text"),
		);
	}
	items.push(
		Item::new(g, "Larger text", Icon::Plus, Action::Zoom(Zoom::In))
			.command(Command::FontUp)
			.keys("zoom in font size bigger pinch"),
	);
	items.push(
		Item::new(g, "Smaller text", Icon::Minus, Action::Zoom(Zoom::Out))
			.command(Command::FontDown)
			.keys("zoom out font size pinch"),
	);
	items.push(
		Item::new(g, "Default text size", Icon::Type, Action::Zoom(Zoom::Reset))
			.command(Command::FontReset)
			.keys("zoom reset actual font size"),
	);
	match open.wip {
		Some(false) => {
			if open.picked {
				items.push(
					Item::new(g, "Stage selected lines", Icon::Plus, Action::Rows(RowAction::Stage))
						.kbd(GitKey::Stage)
						.keys("add hunk"),
				);
				items.push(
					Item::new(
						g,
						"Discard selected lines…",
						Icon::Trash,
						Action::Rows(RowAction::Discard),
					)
					.kbd(GitKey::DiscardLines)
					.danger()
					.keys("revert"),
				);
			}
			items.push(Item::new(g, "Stage file", Icon::Plus, Action::StageOpen(true)).keys("add"));
		},
		Some(true) => {
			if open.picked {
				items.push(
					Item::new(
						g,
						"Unstage selected lines",
						Icon::Minus,
						Action::Rows(RowAction::Unstage),
					)
					.kbd(GitKey::Stage),
				);
			}
			items.push(Item::new(g, "Unstage file", Icon::Minus, Action::StageOpen(false)));
		},
		None => {},
	}
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	if ctx.repo.as_ref().is_some_and(|r| r.here) {
		items.push(
			Item::new(g, "Open file in external editor", Icon::Open, Action::EditOpen).keys("code"),
		);
	}
	items.push(Item::new(g, "Close diff", Icon::X, Action::CloseDiff).chord("escape"));
	items
}

/// Git commands in suggestion order; only those that apply now.
fn commands(ctx: &Context<'_>) -> Vec<Item> {
	let g = Group::Commands;
	let mut items = Vec::new();
	if let Some(repo) = &ctx.repo {
		repo_commands(ctx, repo, &mut items);
	}
	items.extend([
		Item::new(g, "Clone repository…", Icon::Download, Action::CloneRepo).keys("git clone url"),
		Item::new(g, "Create repository…", Icon::Plus, Action::InitRepo).keys("init new"),
	]);
	items
}

/// Commands that need a repository.
fn repo_commands(ctx: &Context<'_>, repo: &RepoCtx<'_>, items: &mut Vec<Item>) {
	let g = Group::Commands;
	let staged = repo.files.iter().filter(|f| f.staged.is_some()).count();
	let unstaged = repo.files.iter().filter(|f| f.unstaged.is_some()).count();
	let branch = repo.head.branch();
	items.push(
		Item::new(g, "Fetch all", Icon::Fetch, Action::Fetch).keys("fetch all remotes sync update"),
	);
	items.push(
		Item::new(g, "Pull", Icon::Pull, Action::Pull(None)).keys("sync download merge integrate"),
	);
	items.push(Item::new(g, "Push", Icon::Push, Action::Push).keys("upload publish sync"));
	if staged > 0 || repo.amend {
		let label = if repo.amend {
			"Amend last commit"
		} else {
			"Commit"
		};
		items.push(
			Item::new(g, label, Icon::Commit, Action::Commit { push: false })
				.sub(format!("{staged} staged"))
				.chord("cmd+enter")
				.keys("commit staged changes"),
		);
		items.push(Item::new(g, "Commit and push", Icon::Push, Action::Commit { push: true }));
	}
	if unstaged > 0 {
		items.push(
			Item::new(g, "Stage all changes", Icon::Plus, Action::StageAll)
				.sub(format!("{unstaged} unstaged"))
				.keys("add all"),
		);
	}
	if staged > 0 {
		items.push(
			Item::new(g, "Unstage all changes", Icon::Minus, Action::UnstageAll)
				.sub(format!("{staged} staged")),
		);
	}
	if !repo.files.is_empty() {
		items.push(Item::new(g, "Stash changes", Icon::Stash, Action::Stash).keys("stash push save"));
		items.push(Item::new(g, "Stash changes with message…", Icon::Stash, Action::StashMessage));
	}
	if repo.stashes > 0 {
		items.push(
			Item::new(g, "Pop stash", Icon::Stash, Action::PopStash)
				.sub("stash@{0}")
				.keys("stash pop apply drop"),
		);
		items.push(
			Item::new(g, "Apply stash", Icon::Stash, Action::ApplyStash)
				.sub("stash@{0}")
				.keys("keep"),
		);
	}
	items.push(
		Item::new(g, "Create branch…", Icon::Branch, Action::CreateBranch)
			.kbd(GitKey::NewBranch)
			.keys("new branch"),
	);
	items.push(
		Item::new(g, "Switch branch…", Icon::Branch, Action::Scope(Scope::Branches)).keys("checkout"),
	);
	items.push(
		Item::new(g, "View working directory changes", Icon::Diff, Action::SelectWip)
			.kbd(GitKey::SelectWip)
			.keys("wip working tree status"),
	);
	if repo.open.is_none() && repo.file.is_some() {
		items.push(Item::new(g, "View diff", Icon::Diff, Action::View(OpenMode::Diff)));
		items.push(Item::new(g, "View file", Icon::File, Action::View(OpenMode::File)));
		items.push(
			Item::new(g, "File history", Icon::History, Action::ToggleHistory)
				.keys("toggle file history"),
		);
	}
	let amend = if repo.amend {
		"Stop amending"
	} else {
		"Amend last commit…"
	};
	items.push(Item::new(g, amend, Icon::Pen, Action::ToggleAmend).keys("toggle amend"));
	let tree = if ctx.tree {
		"Show files as list"
	} else {
		"Show files as tree"
	};
	items.push(Item::new(g, tree, Icon::Tree, Action::TogglePathTree).keys("toggle path tree"));
	if let Some(label) = &repo.undo {
		items.push(Item::new(g, format!("Undo {label}"), Icon::Undo, Action::Undo).kbd(GitKey::Undo));
	}
	if let Some(label) = &repo.redo {
		items.push(Item::new(g, format!("Redo {label}"), Icon::Redo, Action::Redo).kbd(GitKey::Redo));
	}
	if repo.back {
		items.push(
			Item::new(g, "Go back", Icon::Back, Action::Travel(Travel::Back))
				.kbd(GitKey::Back)
				.keys("previous selection history navigate swipe"),
		);
	}
	if repo.forward {
		items.push(
			Item::new(g, "Go forward", Icon::ChevR, Action::Travel(Travel::Forward))
				.kbd(GitKey::Forward)
				.keys("next selection history navigate swipe"),
		);
	}
	items.push(
		Item::new(g, "Open terminal here", Icon::Terminal, Action::OpenTerminal)
			.keys("shell console external"),
	);
	items.push(
		Item::new(g, "Search commits", Icon::Search, Action::SearchCommits)
			.kbd(GitKey::Find)
			.keys("find graph"),
	);
	if let Some(id) = repo.selected {
		selected_commands(repo, id, items);
	}
	if staged > 0 {
		items.push(
			Item::new(g, "Compose commit message with AI", Icon::Sparkle, Action::ComposeAi)
				.keys("ai write"),
		);
	}
	if unstaged > 0 {
		items.push(
			Item::new(g, "Stage with AI…", Icon::Wand, Action::AiStage).keys("ai filter select stage"),
		);
	}
	if let Some(op) = repo.operation {
		items
			.push(Item::new(g, format!("Continue {op}"), Icon::Play, Action::Continue).keys("resume"));
		items.push(
			Item::new(g, format!("Abort {op}"), Icon::Stop, Action::Abort)
				.danger()
				.keys("cancel"),
		);
	}
	for mode in [PullMode::FastForwardOnly, PullMode::Rebase, PullMode::FastForward] {
		items.push(Item::new(
			g,
			format!("Pull: {}", mode.label()),
			Icon::Pull,
			Action::Pull(Some(mode)),
		));
	}
	items.push(
		Item::new(g, "Force push with lease…", Icon::Push, Action::ForcePush)
			.danger()
			.keys("push force"),
	);
	items.push(Item::new(g, "Add remote…", Icon::Globe, Action::AddRemote).keys("github gitea url"));
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	if repo.here {
		items.push(
			Item::new(g, "Open in external editor", Icon::Open, Action::ExternalEditor).keys("code"),
		);
	}
	for lfs in LfsOp::ALL {
		items.push(
			Item::new(g, format!("LFS: {}", lfs.as_str()), Icon::Database, Action::Lfs(lfs))
				.keys("large files git-lfs"),
		);
	}
	items.push(
		Item::new(g, "LFS: track or untrack patterns…", Icon::Database, Action::Prefs)
			.keys("large files"),
	);
	items.push(Item::new(g, "Initialize git-flow…", Icon::Flow, Action::Prefs).keys("gitflow"));
	items.push(Item::new(g, "Sparse checkout…", Icon::Funnel, Action::Prefs));
	items.push(Item::new(g, "Jump to HEAD", Icon::Commit, Action::JumpHead).keys("reveal current"));
	if let Some(name) = branch {
		items.push(
			Item::new(g, "Copy branch name", Icon::Copy, Action::CopyBranch(name.to_owned()))
				.sub(name.to_owned()),
		);
	}
	items
		.push(Item::new(g, "Refresh repository", Icon::Bolt, Action::Refresh).keys("reload status"));
	items.push(
		Item::new(g, "Git preferences", Icon::Sliders, Action::Prefs)
			.keys("settings options profiles identity ssh signing ai"),
	);
}

/// Commands on the single selected commit.
fn selected_commands(repo: &RepoCtx<'_>, id: &str, items: &mut Vec<Item>) {
	let g = Group::Commands;
	let short = stencil_git::model::short(id).to_owned();
	let oid = || id.to_owned();
	let is_head = repo.head.oid() == Some(id);
	let branch = repo.head.branch().unwrap_or("HEAD");
	items.push(
		Item::new(g, "Explain commit with AI", Icon::Sparkle, Action::ExplainAi)
			.sub(short.clone())
			.keys("ai"),
	);
	items.push(
		Item::new(g, "Checkout this commit", Icon::Commit, Action::CheckoutCommit(oid()))
			.sub(short.clone())
			.keys("detach"),
	);
	items.push(
		Item::new(g, "Create branch here…", Icon::Branch, Action::BranchHere(oid()))
			.sub(short.clone()),
	);
	items
		.push(Item::new(g, "Create tag here…", Icon::Tag, Action::TagHere(oid())).sub(short.clone()));
	items.push(
		Item::new(g, "Cherry-pick commit", Icon::Cherry, Action::CherryPick(oid()))
			.sub(short.clone()),
	);
	items
		.push(Item::new(g, "Revert commit", Icon::Revert, Action::Revert(oid())).sub(short.clone()));
	for (mode, what) in [
		(ResetMode::Soft, "keep all changes"),
		(ResetMode::Mixed, "keep working copy"),
		(ResetMode::Hard, "discard all changes"),
	] {
		let item = Item::new(
			g,
			format!("Reset {branch} here — {what}"),
			Icon::Rewind,
			Action::Reset(oid(), mode),
		)
		.sub(format!("{} {short}", mode.as_str()))
		.keys("reset");
		items.push(if mode == ResetMode::Hard {
			item.danger()
		} else {
			item
		});
	}
	if is_head {
		items
			.push(Item::new(g, "Edit commit message…", Icon::Pen, Action::EditMessage).keys("reword"));
	}
	items.push(
		Item::new(g, "Copy commit SHA", Icon::Hash, Action::CopySha(oid()))
			.sub(short.clone())
			.keys("id hash"),
	);
	items.push(
		Item::new(g, "Save commit as patch…", Icon::Download, Action::SavePatch(oid())).sub(short),
	);
}

/// Local branches, then remote branches without a local namesake.
fn branch_items(ctx: &Context<'_>) -> Vec<Item> {
	let Some(repo) = &ctx.repo else {
		return Vec::new();
	};
	let g = Group::Branches;
	let local: Vec<&Branch> = repo
		.branches
		.iter()
		.filter(|b| b.remote.is_none())
		.collect();
	let mut items = Vec::new();
	let mut ordered = local.clone();
	ordered.sort_by_key(|b| !b.current);
	for b in ordered {
		let mut item = if b.current {
			Item::new(g, b.name.clone(), Icon::Check, Action::Jump(b.target.clone())).note("current")
		} else {
			Item::new(g, b.name.clone(), Icon::Branch, Action::Checkout(b.name.clone()))
		};
		if let Some(up) = &b.upstream {
			item = item.sub(up.clone());
		}
		if !b.current && (b.ahead > 0 || b.behind > 0) {
			item = item.note(ahead_behind(b.ahead, b.behind));
		}
		items.push(item.keys("checkout switch"));
	}
	for b in repo.branches.iter().filter(|b| b.remote.is_some()) {
		if b.short() == "HEAD" || local.iter().any(|l| l.name == b.short()) {
			continue;
		}
		items.push(
			Item::new(g, b.name.clone(), Icon::Globe, Action::Checkout(b.name.clone()))
				.note("remote")
				.keys("checkout track remote"),
		);
	}
	items
}

/// `↑2 ↓1`.
fn ahead_behind(ahead: u32, behind: u32) -> String {
	match (ahead, behind) {
		(0, b) => format!("↓{b}"),
		(a, 0) => format!("↑{a}"),
		(a, b) => format!("↑{a} ↓{b}"),
	}
}

/// Changed working-tree files (unstaged side first).
fn files(ctx: &Context<'_>) -> Vec<Item> {
	let Some(repo) = &ctx.repo else {
		return Vec::new();
	};
	repo
		.files
		.iter()
		.filter_map(|f| {
			let (change, scope) = match (f.unstaged, f.staged) {
				(Some(c), _) => (c, DiffScope::Unstaged),
				(None, Some(c)) => (c, DiffScope::Staged),
				(None, None) => return None,
			};
			let side = match (f.staged.is_some(), f.unstaged.is_some()) {
				(true, true) => "partly staged",
				(true, false) => "staged",
				_ => "unstaged",
			};
			let request = DiffRequest {
				path: f.path.clone(),
				old_path: f.old_path.clone(),
				scope,
				whitespace: Default::default(),
			};
			let mut item =
				Item::new(Group::Files, f.path.clone(), Icon::File, Action::OpenFile(request))
					.note(side)
					.keys("open diff file");
			item.lead = Lead::Status(change.marker(), change.as_str());
			if let Some(old) = &f.old_path {
				item = item.sub(format!("from {old}"));
			}
			Some(item)
		})
		.collect()
}

/// Loaded commits matching `query`: an id prefix, else the subject, else
/// the author; the newest few without a query.
fn commits(ctx: &Context<'_>, query: &str) -> Vec<Hit> {
	let Some(repo) = &ctx.repo else {
		return Vec::new();
	};
	let scan = repo.commits.iter().take(COMMIT_SCAN);
	if query.is_empty() {
		return scan
			.take(SCOPED_CAP)
			.map(|c| Hit { item: commit_item(ctx, c), score: 0.0, marks: Vec::new() })
			.collect();
	}
	let hex = query.len() >= 4 && query.chars().all(|c| c.is_ascii_hexdigit());
	let prefix = query.to_ascii_lowercase();
	let mut found: Vec<(f64, usize, Vec<usize>)> = Vec::new();
	for (i, c) in scan.enumerate() {
		if hex && c.id.starts_with(&prefix) {
			found.push((SHA_SCORE, i, Vec::new()));
		} else if let Some((score, marks)) = long_match(query, &c.subject) {
			found.push((score, i, marks));
		} else if let Some((score, _)) = long_match(query, &c.author) {
			found.push((score - 3.0, i, Vec::new()));
		}
	}
	found.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
	found
		.into_iter()
		.map(|(score, i, marks)| Hit { item: commit_item(ctx, &repo.commits[i]), score, marks })
		.collect()
}

/// A commit row: subject, `sha · author`, age.
fn commit_item(ctx: &Context<'_>, c: &Commit) -> Item {
	let mut item =
		Item::new(Group::Commits, c.subject.clone(), Icon::Commit, Action::Jump(c.id.clone()))
			.sub(format!("{} · {}", c.short(), c.author))
			.note(super::fmt::ago(c.time, ctx.now));
	item.lead = Lead::Avatar { name: c.author.clone(), email: c.email.clone() };
	item
}

// ---------------------------------------------------------------- the app

/// The repository the rows act on: [`super::focused_root`]'s, from the
/// focused git block when it shows it, else from a git block drawn on it
/// in the active tab.
pub fn origin(app: &Tern) -> Option<Origin> {
	let root = super::focused_root(app)?;
	let focused = app
		.session
		.focused()
		.filter(|p| super::root(app, p.id).as_ref() == Some(&root))
		.map(|p| p.id);
	let block = focused.or_else(|| super::block_for(app, &root));
	Some(Origin { root, block })
}

/// Opens the focused repository when nothing showed it yet, so its rows
/// list once it is read (the palette opens).
pub fn prepare(app: &mut Tern) {
	if let Some(root) = super::focused_root(app)
		&& app.session.repos.get(&root).is_none()
	{
		app.session.repos.open(&root);
	}
}

/// Version of what the rows show: bumps whenever a repository changes.
pub const fn version(app: &Tern) -> u64 {
	app.session.repos.version
}

/// Opens the palette's Branches scope on `origin`'s repository (the
/// toolbar's branch crumb).
pub fn branches(app: &mut Tern, origin: &Origin) {
	if let Some(id) = origin.block {
		app.session.focus(id);
	}
	crate::view::palette::open_scope(app, Scope::Branches);
}

/// The ranked sections the palette lists for `query` in `scope`.
pub fn rows(app: &Tern, scope: Scope, query: &str) -> Vec<Section> {
	let origin = origin(app);
	let repo = origin
		.as_ref()
		.and_then(|o| Some((o, app.session.repos.get(&o.root)?)));
	let git = &app.session.settings.git;
	let ctx = Context {
		repo:  repo.map(|(o, r)| repo_context(app, o, r)),
		split: git.diff_split,
		tree:  git.path_tree,
		now:   super::fmt::now(),
	};
	search(&ctx, scope, query)
}

/// The palette's view of repository `repo` at `origin`.
fn repo_context<'a>(app: &Tern, origin: &Origin, repo: &'a RepoSession) -> RepoCtx<'a> {
	let open = repo.open.as_ref().map(|o| OpenCtx {
		mode:     o.mode,
		wip:      match o.request.scope {
			DiffScope::Staged => Some(true),
			DiffScope::Unstaged => Some(false),
			_ => None,
		},
		picked:   !o.rows.is_empty(),
		has_hunk: if o.mode == OpenMode::File {
			origin
				.block
				.and_then(|id| editor::counts(app, id))
				.is_some_and(|(_, changes)| changes > 0)
		} else {
			o.doc.as_ref().is_some_and(|d| !d.hunks.is_empty())
		},
		can_edit: o.home == DiffScope::Unstaged
			&& o.mode != OpenMode::History
			&& editor::can_edit(app, origin, &o.request.path),
	});
	RepoCtx {
		head: &repo.snap.head,
		branches: &repo.snap.branches,
		commits: &repo.snap.commits,
		files: &repo.snap.working.files,
		stashes: repo.snap.stashes.len(),
		operation: repo.snap.operation.as_ref().map(|o| o.kind.as_str()),
		open,
		selected: repo.sel.commit(),
		amend: repo.composer.amend,
		undo: repo.undo.last().map(|x| x.undo_label()),
		redo: repo.redo.last().map(|x| x.redo_label()),
		back: repo.can_travel(Travel::Back),
		forward: repo.can_travel(Travel::Forward),
		file: context_file(repo),
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		here: menus::here(origin),
	}
}

/// The file View diff / View file / File history open when no diff is
/// open: the selected commit's first file, else the first changed file.
fn context_file(repo: &RepoSession) -> Option<DiffRequest> {
	if let (Some(id), Some(detail)) = (repo.sel.commit(), &repo.detail)
		&& detail.id == id
		&& let Some(f) = detail.files.first()
	{
		return Some(DiffRequest {
			path:       f.path.clone(),
			old_path:   f.old_path.clone(),
			scope:      DiffScope::Commit(id.to_owned()),
			whitespace: Default::default(),
		});
	}
	let f = repo.snap.working.files.first()?;
	let scope = if f.unstaged.is_some() {
		DiffScope::Unstaged
	} else {
		DiffScope::Staged
	};
	Some(DiffRequest {
		path: f.path.clone(),
		old_path: f.old_path.clone(),
		scope,
		whitespace: Default::default(),
	})
}

/// The keycaps a row's hint shows (empty for text hints, which
/// [`decorate`] adds).
pub fn keys(hint: &Hint) -> Vec<&'static str> {
	match hint {
		Hint::Keys(action) => keymap::shown_caps(action),
		Hint::Chord(spelled) => spelled
			.parse::<Shortcut>()
			.map_or_default(|chord| keymap::caps(&[chord])),
		Hint::None | Hint::Text(_) => Vec::new(),
	}
}

/// Dresses palette row `root` for listed hit `n`: a change-kind pill or
/// the author's avatar in place of the icon tile, a trailing text hint.
pub fn decorate(app: &mut Tern, root: NodeId, n: usize) {
	let Some(item) = app.palette.git.borrow().hits.get(n).map(|h| h.item.clone()) else {
		return;
	};
	let Some(tile) = app.ui.children(root).first().copied() else {
		return;
	};
	match &item.lead {
		Lead::Icon(_) => {},
		Lead::Status(marker, kind) => {
			app.ui.clear_children(tile);
			app.ui.append_text(tile, marker);
			app.ui.add_class(tile, "tn-pl-st");
			app.ui.add_class(tile, kind);
		},
		Lead::Avatar { name, email } => {
			app.ui.clear_children(tile);
			app.ui.add_class(tile, "tn-pl-avatar");
			super::avatar::mount(app, tile, name, email, "sm");
		},
	}
	if let Hint::Text(text) = &item.hint {
		let ui = &mut app.ui;
		ui!(ui, root => <span class="ck-hint">{text.as_str()}</span>);
	}
}

/// Adds to section header `head` of `group` (a git group's title) how
/// many matches its rows leave out: a link to the scope listing them all
/// where the group has one and it is not the one shown.
pub fn more(app: &mut Tern, head: NodeId, group: &str) {
	let found = app
		.palette
		.git
		.borrow()
		.more
		.iter()
		.find(|(g, n)| g.title() == group && *n > 0)
		.copied();
	let Some((group, n)) = found else {
		return;
	};
	let more = format!("+{n} more");
	let shown = crate::view::palette::scope(app);
	let ui = &mut app.ui;
	ui.add_class(head, "tn-pl-head");
	match group.scope().filter(|&s| s != shown) {
		Some(scope) => {
			ui!(ui, head =>
				<button class="tn-pl-more link" title={format!("Show all {}", group.title().to_lowercase())}
					on:click={move |app: &mut Tern, _| crate::view::palette::set_scope(app, scope)}>{more}<i:chev-r/></button>
			);
		},
		None => {
			ui!(ui, head => <span class="tn-pl-more">{more}</span>);
		},
	}
}

// ---------------------------------------------------------------- actions

/// The git block to show `origin`'s repository in: its own, else one
/// revealed on it.
fn block(app: &mut Tern, origin: &Origin) -> Option<u64> {
	origin
		.block
		.filter(|&id| super::view(app, id).is_some())
		.or_else(|| super::reveal(app, &origin.root))
}

/// Runs `f` on `origin`'s repository and the notifications.
fn with(app: &mut Tern, origin: &Origin, f: impl FnOnce(&mut RepoSession, &mut Notes)) {
	app.session.repos.with(&origin.root, f);
}

/// Opens `request` in `mode` in a git block (selecting the working tree
/// for its scopes).
fn open_file(app: &mut Tern, origin: &Origin, request: DiffRequest, mode: OpenMode) {
	block(app, origin);
	let wip = matches!(request.scope, DiffScope::Staged | DiffScope::Unstaged);
	with(app, origin, |repo, _| {
		if wip && repo.sel != Selection::Wip {
			repo.select_wip();
		}
		repo.open_file(request, mode);
	});
}

/// Shows the open file in `mode`, or opens the context file in it.
fn view(app: &mut Tern, origin: &Origin, mode: OpenMode) {
	let Some(repo) = app.session.repos.get(&origin.root) else {
		return;
	};
	if repo.open.is_some() {
		block(app, origin);
		with(app, origin, |repo, _| repo.set_mode(mode));
	} else if let Some(request) = context_file(repo) {
		open_file(app, origin, request, mode);
	}
}

/// The open file's path and scope.
fn open_path(app: &Tern, origin: &Origin) -> Option<(String, Option<String>, DiffScope)> {
	let open = app.session.repos.get(&origin.root)?.open.as_ref()?;
	let r = &open.request;
	Some((r.path.clone(), r.old_path.clone(), r.scope.clone()))
}

/// Runs `f` with the git block showing `origin`'s open diff.
fn in_block(app: &mut Tern, origin: &Origin, f: impl FnOnce(&mut Tern, u64)) {
	if let Some(id) = block(app, origin) {
		f(app, id);
	}
}

/// Selects the working tree and shows it in the Files pane's Changes tab.
fn show_wip(app: &mut Tern, origin: &Origin) {
	with(app, origin, |repo, _| {
		repo.close_file();
		repo.select_wip();
	});
	changes::show(app, origin);
}

/// Runs a chosen palette action on the focused repository.
pub fn choose(app: &mut Tern, action: Action) {
	match action {
		Action::CloneRepo | Action::InitRepo => {
			// Repositories are made on the focused repository's or pane's
			// host, beside it.
			use crate::session::hosts;
			let place = super::focused_root(app)
				.or_else(|| {
					let pane = app.session.focused()?;
					Some(Place::new(hosts::host_of(pane.id), pane.cwd.clone()))
				})
				.unwrap_or_else(|| Place::local(crate::session::home_dir()));
			let form = if action == Action::CloneRepo {
				Form::Clone
			} else {
				Form::InitRepo
			};
			dialog::open(app, &Origin::repo(place), form);
		},
		Action::Scope(scope) => crate::view::palette::open_scope(app, scope),
		action => {
			if let Some(origin) = origin(app) {
				run(app, &origin, action);
			}
		},
	}
	app.render();
}

/// Runs `action` on `origin`'s repository.
pub fn run(app: &mut Tern, origin: &Origin, action: Action) {
	let git = |app: &mut Tern, op: Op| super::run(app, origin, op);
	match action {
		Action::NextChange => with(app, origin, |repo, _| repo.hunk_step(1)),
		Action::PrevChange => with(app, origin, |repo, _| repo.hunk_step(-1)),
		Action::NextFile => in_block(app, origin, |app, id| super::diff::step_file(app, id, 1)),
		Action::PrevFile => in_block(app, origin, |app, id| super::diff::step_file(app, id, -1)),
		Action::ToggleWrap => in_block(app, origin, super::diff::toggle_wrap),
		Action::CycleWhitespace => in_block(app, origin, super::diff::cycle_whitespace),
		Action::ToggleHunkView => in_block(app, origin, super::diff::toggle_hunk_view),
		Action::ExpandContext => in_block(app, origin, super::diff::expand_context),
		Action::AllContext => in_block(app, origin, super::diff::toggle_all_context),
		Action::AiStage => {
			with(app, origin, |repo, _| repo.select_wip());
			dialog::open(app, origin, Form::AiStage);
		},
		Action::ToggleSplit => {
			let git = &mut app.session.settings.git;
			git.diff_split = !git.diff_split;
			app.session.save_settings();
		},
		Action::View(mode) => view(app, origin, mode),
		Action::ToggleHistory => {
			let history = app
				.session
				.repos
				.get(&origin.root)
				.and_then(|r| r.open.as_ref())
				.is_some_and(|o| o.mode == OpenMode::History);
			view(
				app,
				origin,
				if history {
					OpenMode::Diff
				} else {
					OpenMode::History
				},
			);
		},
		Action::CloseDiff => with(app, origin, |repo, _| repo.close_file()),
		Action::Zoom(step) => in_block(app, origin, |app, id| super::diff::zoom(app, id, step)),
		Action::Travel(way) => in_block(app, origin, |app, id| {
			travel::go(app, id, way);
		}),
		Action::FindInDiff => in_block(app, origin, super::diff::open_search),
		Action::StageOpen(stage) => {
			if let Some((path, old, _)) = open_path(app, origin) {
				let op = if stage {
					Op::Stage(vec![path])
				} else {
					Op::Unstage(std::iter::once(path).chain(old).collect())
				};
				git(app, op);
			}
		},
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		Action::EditOpen => {
			if let Some((path, ..)) = open_path(app, origin) {
				menus::external_editor(app, origin, Some(&path));
			}
		},
		Action::EditFile => {
			if let Some((path, ..)) = open_path(app, origin) {
				editor::start(app, origin, &path);
			}
		},
		Action::Rows(RowAction::Discard) => dialog::open(app, origin, Form::DiscardRows),
		Action::Rows(action) => with(app, origin, |repo, notes| repo.apply_rows(action, notes)),
		Action::Commit { push } => commit(app, origin, push),
		Action::CreateBranch => toolbar::new_branch(app, origin),
		Action::Fetch => app.session.repos.fetch(&origin.root),
		Action::Pull(mode) => app.session.repos.pull(&origin.root, mode),
		Action::Push => git(app, Op::Push { force: false }),
		Action::ForcePush => dialog::open(app, origin, Form::Confirm {
			title:  String::from("Force push?"),
			body:   String::from(
				"Overwrites the remote branch, unless someone pushed to it since your last fetch \
				 (--force-with-lease).",
			),
			action: String::from("Force push"),
			danger: true,
			op:     Op::Push { force: true },
		}),
		Action::StageAll => git(app, Op::StageAll),
		Action::UnstageAll => git(app, Op::UnstageAll),
		Action::Stash => git(app, Op::Stash(None)),
		Action::StashMessage => dialog::open(app, origin, Form::Stash),
		Action::PopStash => git(app, Op::StashPop(0)),
		Action::ApplyStash => git(app, Op::StashApply(0)),
		Action::ToggleAmend => {
			with(app, origin, |repo, _| {
				repo.select_wip();
				repo.toggle_amend();
			});
			changes::show(app, origin);
		},
		Action::TogglePathTree => {
			let git = &mut app.session.settings.git;
			git.path_tree = !git.path_tree;
			app.session.save_settings();
		},
		Action::SelectWip => show_wip(app, origin),
		Action::Undo => toolbar::undo(app, origin),
		Action::Redo => toolbar::redo(app, origin),
		Action::OpenTerminal => menus::external_terminal(app, origin),
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		Action::ExternalEditor => menus::external_editor(app, origin, None),
		Action::SearchCommits => in_block(app, origin, |app, id| {
			with(app, origin, |repo, _| {
				repo.close_file();
				repo.open_search();
			});
			app.render();
			graph::focus_search(app, id);
		}),
		Action::ExplainAi => {
			block(app, origin);
			app.session.repos.ask_ai_commit(&origin.root);
		},
		Action::ComposeAi => {
			with(app, origin, |repo, _| repo.select_wip());
			changes::show(app, origin);
			app.session.repos.ask_ai_compose(&origin.root);
		},
		Action::AddRemote => dialog::open(app, origin, Form::AddRemote),
		Action::Continue => git(app, Op::Continue),
		Action::Abort => git(app, Op::Abort),
		Action::CheckoutCommit(id) => git(app, Op::CheckoutDetached(id)),
		Action::BranchHere(id) => dialog::open(app, origin, Form::CreateBranch { at: Some(id) }),
		Action::TagHere(id) => dialog::open(app, origin, Form::CreateTag { at: id }),
		Action::CherryPick(id) => git(app, Op::CherryPick(id)),
		Action::Revert(id) => git(app, Op::Revert(id)),
		Action::Reset(to, ResetMode::Hard) => dialog::open(app, origin, Form::Confirm {
			title:  String::from("Reset hard?"),
			body:   String::from(
				"Every uncommitted change in the working tree and index is discarded.",
			),
			action: String::from("Reset hard"),
			danger: true,
			op:     Op::Reset { to, mode: ResetMode::Hard },
		}),
		Action::Reset(to, mode) => git(app, Op::Reset { to, mode }),
		Action::EditMessage => {
			let detail = app
				.session
				.repos
				.get(&origin.root)
				.and_then(|r| r.detail.clone());
			let (summary, body) = detail.map_or_else(
				|| (String::new(), String::new()),
				|d| (d.subject.clone(), d.body.clone()),
			);
			dialog::open(app, origin, Form::EditMessage { summary, body });
		},
		Action::CopySha(id) => menus::copy(app, &id),
		Action::CopyBranch(name) => menus::copy(app, &name),
		Action::SavePatch(id) => dialog::open(app, origin, Form::SavePatch { id }),
		Action::Lfs(op) => git(app, Op::Lfs(op)),
		Action::Refresh => app.session.repos.refresh(&origin.root),
		Action::JumpHead => {
			let head = app
				.session
				.repos
				.get(&origin.root)
				.and_then(|r| r.snap.head.oid().map(str::to_owned));
			if let Some(id) = head {
				jump(app, origin, &id);
			}
		},
		Action::CloneRepo => dialog::open(app, origin, Form::Clone),
		Action::InitRepo => dialog::open(app, origin, Form::InitRepo),
		Action::Prefs => prefs::open(app, Some(prefs::Page::Git)),
		Action::Scope(scope) => crate::view::palette::open_scope(app, scope),
		Action::Checkout(name) => git(app, Op::Checkout(name)),
		Action::Jump(id) => jump(app, origin, &id),
		Action::OpenFile(request) => open_file(app, origin, request, OpenMode::Diff),
	}
}

/// Selects commit `id` and scrolls a git block's graph to it.
fn jump(app: &mut Tern, origin: &Origin, id: &str) {
	block(app, origin);
	with(app, origin, |repo, _| {
		repo.close_file();
		repo.jump(id);
	});
}

/// Commits the composer, or shows the working tree with a hint when it
/// cannot commit yet.
fn commit(app: &mut Tern, origin: &Origin, push: bool) {
	let ready = app
		.session
		.repos
		.get(&origin.root)
		.is_some_and(RepoSession::can_commit);
	if ready {
		with(app, origin, |repo, notes| repo.commit(push, notes));
		return;
	}
	with(app, origin, |repo, _| repo.close_file());
	changes::focus_composer(app, origin);
	let detail = format!(
		"then run Commit again, or press {} in the composer",
		keymap::chord_label("cmd+enter")
	);
	app.session
		.repos
		.notes
		.push(Level::Info, "Write a commit summary first", detail);
}

#[cfg(test)]
mod tests {
	use stencil_git::model::Change;

	use super::*;

	fn branch(name: &str, remote: Option<&str>, current: bool) -> Branch {
		Branch {
			name: name.to_owned(),
			remote: remote.map(str::to_owned),
			target: format!("{:0>40}", name.len()),
			upstream: None,
			ahead: 0,
			behind: 0,
			gone: false,
			current,
		}
	}

	fn commit(id: &str, subject: &str, author: &str) -> Commit {
		Commit {
			id:      id.to_owned(),
			subject: subject.to_owned(),
			author:  author.to_owned(),
			summary: String::new(),
			email:   format!("{author}@example.com"),
			time:    0,
			parents: Vec::new(),
			refs:    Vec::new(),
			local:   false,
		}
	}

	struct Fixture {
		head:     Head,
		branches: Vec<Branch>,
		commits:  Vec<Commit>,
		files:    Vec<WorkingFile>,
	}

	impl Fixture {
		fn new() -> Self {
			Self {
				head:     Head::Branch { name: String::from("main"), oid: Some("a".repeat(40)) },
				branches: vec![
					branch("main", None, true),
					branch("feature/login", None, false),
					branch("origin/main", Some("origin"), false),
					branch("origin/release", Some("origin"), false),
				],
				commits:  vec![
					commit(&format!("abcd{}", "1".repeat(36)), "Fix login redirect", "Ada"),
					commit(&format!("ef01{}", "2".repeat(36)), "Add palette", "Grace"),
					commit(&format!("9876{}", "3".repeat(36)), "Refactor fetch loop", "Linus"),
				],
				files:    vec![
					WorkingFile {
						path:          String::from("src/main.rs"),
						old_path:      None,
						staged:        Some(Change::Modified),
						unstaged:      None,
						staged_stat:   None,
						unstaged_stat: None,
						conflict:      None,
					},
					WorkingFile {
						path:          String::from("README.md"),
						old_path:      None,
						staged:        None,
						unstaged:      Some(Change::Untracked),
						staged_stat:   None,
						unstaged_stat: None,
						conflict:      None,
					},
				],
			}
		}

		fn ctx(&self, open: Option<OpenCtx>) -> Context<'_> {
			Context {
				repo:  Some(RepoCtx {
					head: &self.head,
					branches: &self.branches,
					commits: &self.commits,
					files: &self.files,
					stashes: 0,
					operation: None,
					open,
					selected: None,
					amend: false,
					undo: None,
					redo: None,
					back: false,
					forward: false,
					file: None,
					here: true,
				}),
				split: false,
				tree:  false,
				now:   0,
			}
		}
	}

	fn labels(sections: &[Section], group: Group) -> Vec<String> {
		sections
			.iter()
			.filter(|s| s.group == group)
			.flat_map(|s| s.hits.iter().map(|h| h.item.label.clone()))
			.collect()
	}

	fn all_labels(ctx: &Context<'_>, scope: Scope) -> Vec<String> {
		search(ctx, scope, "")
			.into_iter()
			.flat_map(|s| s.hits)
			.map(|h| h.item.label)
			.collect()
	}

	#[test]
	fn commands_list_what_applies_to_the_repository() {
		let f = Fixture::new();
		let ctx = f.ctx(None);
		let sections = search(&ctx, Scope::All, "");
		let labels = labels(&sections, Group::Commands);
		for want in [
			"Fetch all",
			"Pull",
			"Push",
			"Commit",
			"Stage all changes",
			"Unstage all changes",
			"Stash changes",
			"Create branch…",
			"View working directory changes",
			"Amend last commit…",
			"Show files as tree",
			"Open terminal here",
			"Open in external editor",
			"Clone repository…",
			"Create repository…",
		] {
			assert!(labels.iter().any(|l| l == want), "missing {want}: {labels:?}");
		}
		assert!(!labels.iter().any(|l| l == "Pop stash"), "no stash to pop");
		assert!(!labels.iter().any(|l| l.starts_with("Continue")), "no operation in progress");
	}

	#[test]
	fn editor_variant_leads_while_a_diff_is_open() {
		let f = Fixture::new();
		let open = OpenCtx {
			mode:     OpenMode::Diff,
			wip:      Some(false),
			picked:   false,
			has_hunk: true,
			can_edit: true,
		};
		let ctx = f.ctx(Some(open));
		let sections = search(&ctx, Scope::All, "");
		assert_eq!(sections[0].group, Group::Editor);
		let editor = labels(&sections, Group::Editor);
		for want in [
			"Next change",
			"Previous change",
			"Split view",
			"View file",
			"File history",
			"Edit file",
			"Stage file",
			"Close diff",
		] {
			assert!(editor.iter().any(|l| l == want), "missing {want}: {editor:?}");
		}
		assert!(!editor.iter().any(|l| l == "View diff"), "already in diff mode");
		assert!(
			search(&f.ctx(None), Scope::All, "")
				.iter()
				.all(|s| s.group != Group::Editor)
		);
	}

	#[test]
	fn scoped_palettes_filter_to_their_group() {
		let f = Fixture::new();
		let ctx = f.ctx(None);
		let branches = all_labels(&ctx, Scope::Branches);
		// Current first, then other locals, then remote-only branches;
		// origin/main has a local namesake and is folded into it.
		assert_eq!(branches, ["main", "feature/login", "origin/release"]);
		assert!(
			search(&ctx, Scope::Commits, "")
				.iter()
				.all(|s| s.group == Group::Commits)
		);
		assert!(search(&ctx, Scope::Sessions, "").is_empty(), "the palette's own scopes");
	}

	#[test]
	fn query_ranks_best_match_first() {
		let f = Fixture::new();
		let ctx = f.ctx(None);
		// A branch and a commit subject both hold "login" at a word start.
		let sections = search(&ctx, Scope::All, "login");
		assert_eq!(labels(&sections, Group::Branches)[0], "feature/login");
		assert_eq!(labels(&sections, Group::Commits), ["Fix login redirect"]);
		let commits = sections
			.iter()
			.find(|s| s.group == Group::Commits)
			.expect("commits");
		assert_eq!(commits.hits[0].marks, [4, 5, 6, 7, 8]);
		let branches = sections
			.iter()
			.find(|s| s.group == Group::Branches)
			.expect("branches");
		assert!(branches.hits[0].score > commits.hits[0].score, "the short label wins");
		// Typing a command's name ranks the command over a commit that
		// mentions it.
		let fetch = search(&ctx, Scope::All, "fetch");
		let command = fetch
			.iter()
			.find(|s| s.group == Group::Commands)
			.expect("commands");
		assert_eq!(command.hits[0].item.action, Action::Fetch);
		assert_eq!(command.hits[0].marks, [0, 1, 2, 3, 4]);
		let best_commit = fetch
			.iter()
			.find(|s| s.group == Group::Commits)
			.map_or(f64::MIN, |s| s.hits[0].score);
		assert!(command.hits[0].score > best_commit);
	}

	#[test]
	fn keywords_and_sub_match_without_highlights() {
		let f = Fixture::new();
		let ctx = f.ctx(None);
		// "remotes" only appears in Fetch all's keywords.
		let hits: Vec<Hit> = search(&ctx, Scope::All, "remotes")
			.into_iter()
			.filter(|s| s.group == Group::Commands)
			.flat_map(|s| s.hits)
			.collect();
		assert!(
			hits
				.iter()
				.any(|h| h.item.label == "Fetch all" && h.marks.is_empty())
		);
		assert!(hits.iter().all(|h| h.item.label != "Push"));
	}

	#[test]
	fn commits_match_by_sha_prefix_subject_and_author() {
		let f = Fixture::new();
		let ctx = f.ctx(None);
		let by_sha = search(&ctx, Scope::Commits, "ef01");
		assert_eq!(by_sha[0].hits[0].item.label, "Add palette");
		assert_eq!(by_sha[0].hits[0].item.action, Action::Jump(f.commits[1].id.clone()));
		let by_author = search(&ctx, Scope::Commits, "linus");
		assert_eq!(by_author[0].hits[0].item.label, "Refactor fetch loop");
		assert!(by_author[0].hits[0].marks.is_empty());
	}

	#[test]
	fn scattered_subsequences_in_long_texts_do_not_match() {
		let mut f = Fixture::new();
		f.commits.push(commit(
			&"c".repeat(40),
			"feat(git): bound cached repository snapshots",
			"Ada",
		));
		let ctx = f.ctx(None);
		let fetch: Vec<String> = search(&ctx, Scope::Commits, "fetch")
			.into_iter()
			.flat_map(|s| s.hits)
			.map(|h| h.item.label)
			.collect();
		assert_eq!(fetch, ["Refactor fetch loop"]);
		// Paths too: `mrs` hits word starts in src/main.rs, `sin` scatters.
		let files = |q| labels(&search(&ctx, Scope::All, q), Group::Files);
		assert_eq!(files("mrs"), ["src/main.rs"]);
		assert!(files("sin").is_empty());
	}

	#[test]
	fn all_scope_caps_refs_and_commits_and_counts_the_rest() {
		let mut f = Fixture::new();
		f.commits = (0..40)
			.map(|i| commit(&format!("{i:040x}"), &format!("Change {i}"), "Ada"))
			.collect();
		let ctx = f.ctx(None);
		let sections = search(&ctx, Scope::All, "");
		let commits = sections
			.iter()
			.find(|s| s.group == Group::Commits)
			.expect("commits section");
		assert_eq!(commits.hits.len(), 5);
		assert_eq!(commits.more, 35);
		let commands = sections
			.iter()
			.find(|s| s.group == Group::Commands)
			.expect("commands section");
		assert_eq!(commands.more, 0, "every command lists");
		let scoped = search(&ctx, Scope::Commits, "");
		assert_eq!(scoped[0].hits.len(), 40);
		assert_eq!(scoped[0].more, 0);
	}

	#[test]
	fn files_open_their_unstaged_side_first() {
		let f = Fixture::new();
		let ctx = f.ctx(None);
		let hits: Vec<Hit> = search(&ctx, Scope::All, "")
			.into_iter()
			.filter(|s| s.group == Group::Files)
			.flat_map(|s| s.hits)
			.collect();
		let scopes: Vec<_> = hits
			.iter()
			.map(|h| match &h.item.action {
				Action::OpenFile(r) => (r.path.as_str(), r.scope.clone()),
				other => panic!("unexpected {other:?}"),
			})
			.collect();
		assert_eq!(scopes, [("src/main.rs", DiffScope::Staged), ("README.md", DiffScope::Unstaged)]);
		assert_eq!(hits[1].item.lead, Lead::Status("A", "untracked"));
	}

	#[test]
	fn selected_commit_and_operation_commands_appear_when_they_apply() {
		let f = Fixture::new();
		let mut ctx = f.ctx(None);
		if let Some(repo) = &mut ctx.repo {
			repo.selected = Some(f.commits[0].id.as_str());
			repo.operation = Some("rebase");
			repo.stashes = 2;
		}
		let labels = labels(&search(&ctx, Scope::All, ""), Group::Commands);
		for want in [
			"Cherry-pick commit",
			"Revert commit",
			"Continue rebase",
			"Abort rebase",
			"Pop stash",
			"Explain commit with AI",
		] {
			assert!(labels.iter().any(|l| l == want), "missing {want}");
		}
		assert!(!labels.iter().any(|l| l == "Edit commit message…"), "selection is not HEAD");
	}

	#[test]
	fn no_repository_keeps_clone_and_create_only() {
		let ctx = Context { repo: None, split: false, tree: false, now: 0 };
		let labels = all_labels(&ctx, Scope::All);
		assert_eq!(labels, ["Clone repository…", "Create repository…"]);
		assert!(search(&ctx, Scope::Branches, "").is_empty());
	}
}
