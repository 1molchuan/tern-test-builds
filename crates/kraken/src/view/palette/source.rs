//! What the palette lists and how a query ranks it, independent of the DOM.
//!
//! [`Context`] is a borrowed snapshot of the app state the palette reads;
//! [`search`] turns it, a [`Scope`] and the typed query into ranked
//! [`Section`]s of [`Item`]s. Choosing an item runs its [`Action`] (see the
//! parent module); actions are plain data so the registry can be tested.

use std::path::PathBuf;

use stencil_icons::Icon;
use stencil_kit::{fuzzy::fuzzy, prefs::Page as _};

use super::Scope;
use crate::{
	git::model::{
		Branch, Commit, DiffRequest, Head, LfsOp, Oid, PullMode, ResetMode, Scope as DiffScope,
		WorkingFile,
	},
	session::repo::{OpenMode, RowAction, Travel},
	settings::ThemePref,
	view::{diff::Zoom, prefs::Page},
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
	/// App and git commands.
	Commands,
	/// Branches to check out.
	Branches,
	/// Open tabs and recent repositories.
	Tabs,
	/// Loaded commits to jump to.
	Commits,
	/// Changed working-tree files to open.
	Files,
}

impl Group {
	/// The section header.
	pub const fn title(self) -> &'static str {
		match self {
			Self::Editor => "Diff",
			Self::Commands => "Commands",
			Self::Branches => "Branches",
			Self::Tabs => "Tabs & recent repositories",
			Self::Commits => "Commits",
			Self::Files => "Changed files",
		}
	}

	/// Rows shown in `scope`, with or without a query.
	const fn cap(self, scope: Scope, querying: bool) -> usize {
		match (scope, querying) {
			(Scope::All, false) => match self {
				Self::Editor => 8,
				Self::Commands => 6,
				Self::Branches | Self::Tabs | Self::Commits => 5,
				Self::Files => 6,
			},
			(Scope::All, true) => match self {
				Self::Editor => 5,
				Self::Commands | Self::Branches | Self::Files => 8,
				Self::Tabs => 6,
				Self::Commits => 10,
			},
			_ => SCOPED_CAP,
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
	/// A shortcut, one key cap per entry.
	Keys(&'static [&'static str]),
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
	EditOpen,
	/// Edit the open working-tree file in place.
	EditFile,
	/// Save the edited file.
	SaveFile,
	/// Revert the edited file to its saved text.
	RevertFile,
	/// Stop editing.
	DoneEditing,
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
	/// Select the working tree.
	SelectWip,
	/// Undo the newest operation.
	Undo,
	/// Redo the newest undone operation.
	Redo,
	/// Show or hide the terminal drawer.
	ToggleTerminal,
	/// Open the repository in the external editor.
	ExternalEditor,
	/// Open the repository in the external terminal.
	ExternalTerminal,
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
	/// Open a welcome tab.
	NewTab,
	/// Close the active tab.
	CloseTab,
	/// The open-repository form.
	OpenRepo,
	/// The clone form.
	CloneRepo,
	/// The create-repository form.
	InitRepo,
	/// Collapse or expand the sidebar.
	ToggleSidebar,
	/// Set the theme.
	Theme(ThemePref),
	/// Open preferences (at a page).
	Prefs(Option<Page>),
	/// Quit.
	Quit,
	/// Re-open the palette at another scope.
	Scope(Scope),
	/// Check out a branch (`origin/x` makes a tracking branch).
	Checkout(String),
	/// Switch to tab `i`.
	SelectTab(usize),
	/// Open a repository by path.
	OpenPath(PathBuf),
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
	/// Extra words matched last (synonyms, the kraken-rs command name).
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

	/// Sets a shortcut hint.
	fn kbd(mut self, keys: &'static [&'static str]) -> Self {
		self.hint = Hint::Keys(keys);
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
	/// The working-tree file can be edited here.
	pub can_edit: bool,
	/// It is being edited.
	pub editing:  bool,
}

/// The active repository, as the palette sees it.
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
}

/// One open tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabCtx {
	/// Title (repository name or `New Tab`).
	pub title:  String,
	/// Worktree root.
	pub path:   Option<PathBuf>,
	/// The active tab.
	pub active: bool,
}

/// One recent repository not open in a tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentCtx {
	/// Directory name.
	pub name:   String,
	/// Worktree root.
	pub path:   PathBuf,
	/// Last opened, Unix epoch seconds.
	pub opened: i64,
}

/// Everything the palette lists, borrowed from the app.
#[derive(Clone, Debug)]
pub struct Context<'a> {
	/// The active repository.
	pub repo:      Option<RepoCtx<'a>>,
	/// Open tabs.
	pub tabs:      Vec<TabCtx>,
	/// Recent repositories not open.
	pub recent:    Vec<RecentCtx>,
	/// Preferred theme.
	pub theme:     ThemePref,
	/// The sidebar is collapsed.
	pub collapsed: bool,
	/// The terminal drawer shows.
	pub terminal:  bool,
	/// Diffs render side by side.
	pub split:     bool,
	/// File lists render as trees.
	pub tree:      bool,
	/// Unix seconds (for ages).
	pub now:       i64,
}

/// The ranked sections for `query` in `scope`.
pub fn search(ctx: &Context<'_>, scope: Scope, query: &str) -> Vec<Section> {
	let q = query.trim();
	let querying = !q.is_empty();
	let groups: &[Group] = match scope {
		Scope::All => &[
			Group::Editor,
			Group::Commands,
			Group::Branches,
			Group::Tabs,
			Group::Commits,
			Group::Files,
		],
		Scope::Commands => &[Group::Editor, Group::Commands],
		Scope::Branches => &[Group::Branches],
		Scope::Tabs => &[Group::Tabs],
		Scope::Commits => &[Group::Commits],
		Scope::Files => &[Group::Files],
	};
	let mut sections: Vec<Section> = groups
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
		.collect();
	if querying {
		sections.sort_by(|a, b| best(b).total_cmp(&best(a)));
	}
	sections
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

/// A section's top score.
fn best(section: &Section) -> f64 {
	section.hits.first().map_or(f64::MIN, |h| h.score)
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
		Group::Editor => editor(ctx),
		Group::Commands => commands(ctx),
		Group::Branches => branches(ctx),
		Group::Tabs => tabs(ctx),
		Group::Files => files(ctx),
		Group::Commits => Vec::new(),
	}
}

/// The editor variant: diff-surface commands while a diff is open.
fn editor(ctx: &Context<'_>) -> Vec<Item> {
	let Some(open) = ctx.repo.as_ref().and_then(|r| r.open) else {
		return Vec::new();
	};
	let g = Group::Editor;
	let mut items = Vec::new();
	if open.has_hunk {
		items.push(Item::new(g, "Next change", Icon::Chev, Action::NextChange).keys("hunk down"));
		items.push(Item::new(g, "Previous change", Icon::ChevUp, Action::PrevChange).keys("hunk up"));
	}
	items.push(
		Item::new(g, "Next file", Icon::ChevR, Action::NextFile)
			.kbd(&["]"])
			.keys("file down"),
	);
	items.push(
		Item::new(g, "Previous file", Icon::Back, Action::PrevFile)
			.kbd(&["["])
			.keys("file up"),
	);
	if open.mode != OpenMode::History {
		items.push(
			Item::new(g, "Toggle line wrap", Icon::Type, Action::ToggleWrap)
				.kbd(&["W"])
				.keys("wrap long lines"),
		);
		items.push(
			Item::new(g, "Cycle whitespace handling", Icon::Funnel, Action::CycleWhitespace)
				.kbd(&["B"])
				.keys("ignore whitespace formatting imports"),
		);
		items.push(
			Item::new(g, "Toggle hunk view", Icon::Layers, Action::ToggleHunkView)
				.kbd(&["V"])
				.keys("one change at a time"),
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
			.kbd(&["⌘", "F"])
			.keys("search"),
	);
	if open.editing {
		items.push(
			Item::new(g, "Save file", Icon::Save, Action::SaveFile)
				.kbd(&["⌘", "S"])
				.keys("write"),
		);
		items.push(
			Item::new(g, "Revert file", Icon::Revert, Action::RevertFile)
				.keys("discard edits unsaved"),
		);
		items.push(
			Item::new(g, "Done editing", Icon::Check, Action::DoneEditing)
				.kbd(&["esc"])
				.keys("stop read-only"),
		);
	} else if open.can_edit {
		items.push(
			Item::new(g, "Edit file", Icon::Pen, Action::EditFile)
				.kbd(&["E"])
				.keys("change modify write text"),
		);
	}
	items.push(
		Item::new(g, "Larger text", Icon::Plus, Action::Zoom(Zoom::In))
			.kbd(&["⌘", "+"])
			.keys("zoom in font size bigger pinch"),
	);
	items.push(
		Item::new(g, "Smaller text", Icon::Minus, Action::Zoom(Zoom::Out))
			.kbd(&["⌘", "-"])
			.keys("zoom out font size pinch"),
	);
	items.push(
		Item::new(g, "Default text size", Icon::Type, Action::Zoom(Zoom::Reset))
			.kbd(&["⌘", "0"])
			.keys("zoom reset actual font size"),
	);
	match open.wip {
		Some(false) => {
			if open.picked {
				items.push(
					Item::new(g, "Stage selected lines", Icon::Plus, Action::Rows(RowAction::Stage))
						.keys("add hunk"),
				);
				items.push(
					Item::new(
						g,
						"Discard selected lines…",
						Icon::Trash,
						Action::Rows(RowAction::Discard),
					)
					.danger()
					.keys("revert"),
				);
			}
			items.push(Item::new(g, "Stage file", Icon::Plus, Action::StageOpen(true)).keys("add"));
		},
		Some(true) => {
			if open.picked {
				items.push(Item::new(
					g,
					"Unstage selected lines",
					Icon::Minus,
					Action::Rows(RowAction::Unstage),
				));
			}
			items.push(Item::new(g, "Unstage file", Icon::Minus, Action::StageOpen(false)));
		},
		None => {},
	}
	items.push(
		Item::new(g, "Open file in external editor", Icon::Open, Action::EditOpen).keys("code"),
	);
	items.push(Item::new(g, "Close diff", Icon::X, Action::CloseDiff).kbd(&["esc"]));
	items
}

/// App and git commands in suggestion order; only those that apply now.
fn commands(ctx: &Context<'_>) -> Vec<Item> {
	let g = Group::Commands;
	let mut items = Vec::new();
	if let Some(repo) = &ctx.repo {
		repo_commands(ctx, repo, &mut items);
	}
	items.extend([
		Item::new(g, "Open repository…", Icon::Folder, Action::OpenRepo).kbd(&["⌘", "O"]),
		Item::new(g, "Clone repository…", Icon::Download, Action::CloneRepo).keys("git clone url"),
		Item::new(g, "Create repository…", Icon::Plus, Action::InitRepo).keys("init new"),
		Item::new(g, "New tab", Icon::Plus, Action::NewTab).kbd(&["⌘", "T"]),
		Item::new(g, "Close tab", Icon::X, Action::CloseTab).kbd(&["⌘", "W"]),
		Item::new(g, "Switch tab…", Icon::Layers, Action::Scope(Scope::Tabs))
			.kbd(&["⇧", "⌘", "A"])
			.keys("recent repositories"),
	]);
	let sidebar = if ctx.collapsed {
		"Expand sidebar"
	} else {
		"Collapse sidebar"
	};
	items.push(
		Item::new(g, sidebar, Icon::Sidebar, Action::ToggleSidebar)
			.kbd(&["["])
			.keys("toggle sidebar rail"),
	);
	for (pref, label, icon) in [
		(ThemePref::Light, "Light theme", Icon::Sun),
		(ThemePref::Dark, "Dark theme", Icon::Moon),
		(ThemePref::System, "System theme", Icon::Laptop),
	] {
		let item =
			Item::new(g, label, icon, Action::Theme(pref)).keys("appearance color scheme mode");
		items.push(if ctx.theme == pref {
			item.note("current")
		} else {
			item
		});
	}
	items.push(
		Item::new(g, "Open preferences", Icon::Sliders, Action::Prefs(None))
			.kbd(&["⌘", ","])
			.keys("settings options"),
	);
	let has_repo = ctx.repo.is_some();
	for page in Page::ALL {
		if page.repo() && !has_repo {
			continue;
		}
		items.push(
			Item::new(
				g,
				format!("Preferences: {}", page.title()),
				Icon::Sliders,
				Action::Prefs(Some(page)),
			)
			.keys("settings"),
		);
	}
	items.push(
		Item::new(g, "Quit Kraken", Icon::X, Action::Quit)
			.kbd(&["⌘", "Q"])
			.keys("exit close"),
	);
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
				.kbd(&["⌘", "↵"])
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
			.kbd(&["⌘", "B"])
			.keys("new branch"),
	);
	items.push(
		Item::new(g, "Switch branch…", Icon::Branch, Action::Scope(Scope::Branches)).keys("checkout"),
	);
	items.push(
		Item::new(g, "View working directory changes", Icon::Diff, Action::SelectWip)
			.kbd(&["W"])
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
		items.push(Item::new(g, format!("Undo {label}"), Icon::Undo, Action::Undo).kbd(&["⌘", "Z"]));
	}
	if let Some(label) = &repo.redo {
		items.push(
			Item::new(g, format!("Redo {label}"), Icon::Redo, Action::Redo).kbd(&["⇧", "⌘", "Z"]),
		);
	}
	if repo.back {
		items.push(
			Item::new(g, "Go back", Icon::Back, Action::Travel(Travel::Back))
				.kbd(&["⌘", "["])
				.keys("previous selection history navigate swipe"),
		);
	}
	if repo.forward {
		items.push(
			Item::new(g, "Go forward", Icon::ChevR, Action::Travel(Travel::Forward))
				.kbd(&["⌘", "]"])
				.keys("next selection history navigate swipe"),
		);
	}
	let terminal = if ctx.terminal {
		"Hide terminal"
	} else {
		"Open terminal"
	};
	items.push(
		Item::new(g, terminal, Icon::Terminal, Action::ToggleTerminal)
			.kbd(&["⌃", "`"])
			.keys("toggle shell console"),
	);
	items.push(
		Item::new(g, "Search commits", Icon::Search, Action::SearchCommits)
			.kbd(&["⌘", "F"])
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
	if repo.files.iter().any(|f| f.unstaged.is_some()) {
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
	items.push(
		Item::new(g, "Open in external editor", Icon::Open, Action::ExternalEditor).keys("code"),
	);
	items.push(
		Item::new(g, "Open in external terminal", Icon::Terminal, Action::ExternalTerminal)
			.keys("shell"),
	);
	for lfs in LfsOp::ALL {
		items.push(
			Item::new(g, format!("LFS: {}", lfs.as_str()), Icon::Database, Action::Lfs(lfs))
				.keys("large files git-lfs"),
		);
	}
	items.push(
		Item::new(
			g,
			"LFS: track or untrack patterns…",
			Icon::Database,
			Action::Prefs(Some(Page::Lfs)),
		)
		.keys("large files"),
	);
	items.push(
		Item::new(g, "Initialize git-flow…", Icon::Flow, Action::Prefs(Some(Page::Gitflow)))
			.keys("gitflow"),
	);
	items.push(Item::new(g, "Sparse checkout…", Icon::Funnel, Action::Prefs(Some(Page::Sparse))));
	items.push(Item::new(g, "Jump to HEAD", Icon::Commit, Action::JumpHead).keys("reveal current"));
	if let Some(name) = branch {
		items.push(
			Item::new(g, "Copy branch name", Icon::Copy, Action::CopyBranch(name.to_owned()))
				.sub(name.to_owned()),
		);
	}
	items
		.push(Item::new(g, "Refresh repository", Icon::Bolt, Action::Refresh).keys("reload status"));
}

/// Commands on the single selected commit.
fn selected_commands(repo: &RepoCtx<'_>, id: &str, items: &mut Vec<Item>) {
	let g = Group::Commands;
	let short = crate::git::model::short(id).to_owned();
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
fn branches(ctx: &Context<'_>) -> Vec<Item> {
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

/// Open tabs, then recent repositories.
fn tabs(ctx: &Context<'_>) -> Vec<Item> {
	let g = Group::Tabs;
	let mut items: Vec<Item> = ctx
		.tabs
		.iter()
		.enumerate()
		.map(|(i, tab)| {
			let icon = if tab.path.is_some() {
				Icon::Folder
			} else {
				Icon::Plus
			};
			let mut item =
				Item::new(g, tab.title.clone(), icon, Action::SelectTab(i)).keys("tab switch");
			if let Some(path) = &tab.path {
				item = item.sub(tilde(path));
			}
			if tab.active {
				item.note("current")
			} else if i < 9 {
				item.kbd(TAB_KEYS[i])
			} else {
				item
			}
		})
		.collect();
	items.extend(ctx.recent.iter().map(|r| {
		Item::new(g, r.name.clone(), Icon::History, Action::OpenPath(r.path.clone()))
			.sub(tilde(&r.path))
			.note(super::super::fmt::ago(r.opened, ctx.now))
			.keys("recent open repository")
	}));
	items
}

/// ⌘1 … ⌘9.
const TAB_KEYS: [&[&str]; 9] = [
	&["⌘", "1"],
	&["⌘", "2"],
	&["⌘", "3"],
	&["⌘", "4"],
	&["⌘", "5"],
	&["⌘", "6"],
	&["⌘", "7"],
	&["⌘", "8"],
	&["⌘", "9"],
];

/// `path` with the home directory as `~`.
fn tilde(path: &std::path::Path) -> String {
	let home = stencil_platform::user::home();
	match home.as_deref().and_then(|h| path.strip_prefix(h).ok()) {
		Some(rest) if rest.as_os_str().is_empty() => String::from("~"),
		Some(rest) => format!("~/{}", rest.display()),
		None => path.display().to_string(),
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
			.note(super::super::fmt::ago(c.time, ctx.now));
	item.lead = Lead::Avatar { name: c.author.clone(), email: c.email.clone() };
	item
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::git::model::Change;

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
				repo:      Some(RepoCtx {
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
				}),
				tabs:      vec![TabCtx {
					title:  String::from("kraken"),
					path:   Some(PathBuf::from("/tmp/kraken")),
					active: true,
				}],
				recent:    vec![RecentCtx {
					name:   String::from("stencil"),
					path:   PathBuf::from("/tmp/stencil"),
					opened: 0,
				}],
				theme:     ThemePref::System,
				collapsed: false,
				terminal:  false,
				split:     false,
				tree:      false,
				now:       0,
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
	fn commands_scope_lists_only_commands_and_every_kraken_command() {
		let f = Fixture::new();
		let ctx = f.ctx(None);
		let sections = search(&ctx, Scope::Commands, "");
		assert!(sections.iter().all(|s| s.group == Group::Commands));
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
			"Open terminal",
			"Open preferences",
			"Open in external editor",
			"Open in external terminal",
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
			editing:  false,
		};
		let ctx = f.ctx(Some(open));
		let sections = search(&ctx, Scope::Commands, "");
		assert_eq!(sections[0].group, Group::Editor);
		let editor = labels(&sections, Group::Editor);
		for want in [
			"Next change",
			"Previous change",
			"Split view",
			"View file",
			"File history",
			"Stage file",
			"Close diff",
		] {
			assert!(editor.iter().any(|l| l == want), "missing {want}: {editor:?}");
		}
		assert!(!editor.iter().any(|l| l == "View diff"), "already in diff mode");
		assert!(
			search(&f.ctx(None), Scope::Commands, "")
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
		let tabs = all_labels(&ctx, Scope::Tabs);
		assert_eq!(tabs, ["kraken", "stencil"]);
		assert!(
			search(&ctx, Scope::Tabs, "")
				.iter()
				.all(|s| s.group == Group::Tabs)
		);
	}

	#[test]
	fn query_ranks_best_match_first_and_orders_sections_by_it() {
		let f = Fixture::new();
		let ctx = f.ctx(None);
		// A branch and a commit subject both hold "login" at a word start;
		// the short label wins, the long one follows in its section.
		let sections = search(&ctx, Scope::All, "login");
		assert_eq!(sections[0].group, Group::Branches, "{sections:?}");
		assert_eq!(sections[0].hits[0].item.label, "feature/login");
		assert_eq!(labels(&sections, Group::Commits), ["Fix login redirect"]);
		let marks = &sections
			.iter()
			.find(|s| s.group == Group::Commits)
			.expect("commits")
			.hits[0]
			.marks;
		assert_eq!(marks, &[4, 5, 6, 7, 8]);
		// Typing a command's name runs the command, not a commit that
		// mentions it.
		let fetch = search(&ctx, Scope::All, "fetch");
		assert_eq!(fetch[0].hits[0].item.action, Action::Fetch);
		let feature = search(&ctx, Scope::All, "feature");
		assert_eq!(feature[0].group, Group::Branches);
		assert_eq!(feature[0].hits[0].marks, [0, 1, 2, 3, 4, 5, 6]);
		let fetch = search(&ctx, Scope::Commands, "fetch");
		assert_eq!(fetch[0].hits[0].item.label, "Fetch all");
		assert_eq!(fetch[0].hits[0].marks, [0, 1, 2, 3, 4]);
	}

	#[test]
	fn keywords_and_sub_match_without_highlights() {
		let f = Fixture::new();
		let ctx = f.ctx(None);
		// "settings" only appears in keywords.
		let hits: Vec<Hit> = search(&ctx, Scope::Commands, "settings")
			.into_iter()
			.flat_map(|s| s.hits)
			.collect();
		assert!(
			hits
				.iter()
				.any(|h| h.item.label == "Open preferences" && h.marks.is_empty())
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
		assert_eq!(search(&ctx, Scope::Files, "mrs")[0].hits[0].item.label, "src/main.rs");
		assert!(search(&ctx, Scope::Files, "sin").is_empty());
	}

	#[test]
	fn all_scope_caps_groups_and_counts_the_rest() {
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
		let scoped = search(&ctx, Scope::Commits, "");
		assert_eq!(scoped[0].hits.len(), 40);
		assert_eq!(scoped[0].more, 0);
	}

	#[test]
	fn files_open_their_unstaged_side_first() {
		let f = Fixture::new();
		let ctx = f.ctx(None);
		let hits: Vec<Hit> = search(&ctx, Scope::Files, "")
			.into_iter()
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
		let labels = all_labels(&ctx, Scope::Commands);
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
	fn no_repository_keeps_app_commands_only() {
		let ctx = Context {
			repo:      None,
			tabs:      Vec::new(),
			recent:    Vec::new(),
			theme:     ThemePref::Dark,
			collapsed: true,
			terminal:  false,
			split:     false,
			tree:      false,
			now:       0,
		};
		let labels = all_labels(&ctx, Scope::Commands);
		assert!(labels.iter().any(|l| l == "Open repository…"));
		assert!(labels.iter().any(|l| l == "Expand sidebar"));
		assert!(!labels.iter().any(|l| l == "Push"));
		assert!(search(&ctx, Scope::Branches, "").is_empty());
	}
}
