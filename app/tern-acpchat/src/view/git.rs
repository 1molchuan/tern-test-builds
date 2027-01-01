//! The Git page, as omp's (`omp.app.git`): the diff of one file under its
//! toolbar, and beside it the changes sheet with the commit form, or the last
//! commit while the working tree is clean. A narrow pane has the sheet under
//! the diff.

pub mod patch;
pub mod rows;

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::json;
use stencil_git::{
	asset::Side,
	model::{Branch, Change, CommitDetail, DiffDoc, Oid, Whitespace, short},
	ops::AuthPromptKind,
	repo::RepoSession,
};
use stencil_i18n::tr;
use tern_sdk::{
	Node,
	ui::{self, Actions, Span},
	wire::{self, Edit},
};

use self::{
	patch::Patch,
	rows::{Area, File, Lists, Row, Shown},
};
use crate::{composer::Composer, msg::Msg, overlay::item_key};

/// The node every other of the page is in.
pub const ROOT: &str = "main.git";
/// The hunks' scroller.
pub const HUNKS: &str = "main.git.main.hunks";
/// The most hunks shown one by one; the other views show any number.
pub const HUNKS_MAX: usize = 100;
/// Columns under which the sheet goes below the diff.
pub const NARROW: u32 = 100;
/// The summary's length to keep to.
const SUMMARY: usize = 72;
/// The deepest indent the stylesheet knows.
const DEEPEST: usize = 8;

/// How a diff is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum View {
	/// The whole file with its changes.
	File,
	/// Old and new side by side.
	#[default]
	Split,
	/// Removed lines over added ones.
	Inline,
	/// Hunk by hunk, each with its buttons.
	Hunks,
}

impl View {
	/// Every view, as the keys 1 to 4 pick them.
	pub const ALL: [Self; 4] = [Self::File, Self::Split, Self::Inline, Self::Hunks];

	const fn id(self) -> &'static str {
		match self {
			Self::File => "file",
			Self::Split => "split",
			Self::Inline => "inline",
			Self::Hunks => "hunks",
		}
	}

	/// The view named `id`.
	pub fn of(id: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|view| view.id() == id)
	}

	/// The view after this one.
	pub const fn next(self) -> Self {
		match self {
			Self::File => Self::Split,
			Self::Split => Self::Inline,
			Self::Inline => Self::Hunks,
			Self::Hunks => Self::File,
		}
	}
}

/// How the page looks, kept for the next one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
	/// How diffs are shown.
	pub view:       View,
	/// Long lines wrap.
	pub wrap:       bool,
	/// The files are a folder tree.
	pub tree:       bool,
	/// How whitespace counts.
	pub whitespace: Whitespace,
}

impl Default for Look {
	fn default() -> Self {
		Self {
			view:       View::Split,
			wrap:       true,
			tree:       true,
			whitespace: Whitespace::Exact,
		}
	}
}

/// What the sheet lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
	/// What the working tree has changed.
	Changes,
	/// The branch's commits, and what the one picked changed.
	Commits,
}

/// A field of the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
	/// The commit's subject line.
	Summary,
	/// The rest of its message.
	Body,
	/// What to tell the agent.
	Ask,
	/// The name to sign in with.
	Username,
	/// The password, token or passphrase.
	Secret,
}

/// A line of the diff that was clicked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineHit {
	/// Its number in the file before, unless it was added.
	pub old:   Option<u32>,
	/// Its number in the file after, unless it was removed.
	pub new:   Option<u32>,
	/// Everything from the line before is meant too.
	pub range: bool,
}

impl LineHit {
	fn of(action: &wire::Action) -> Self {
		let line = |side: &str| {
			let number = action.raw.get(side)?.as_u64()?;
			u32::try_from(number).ok()
		};
		Self { old: line("old"), new: line("new"), range: !action.mods.is_empty() }
	}
}

/// What holds the keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
	/// The files of the sheet.
	Changes,
	/// Its commits.
	Commits,
	/// The diff.
	Diff,
	/// A field.
	Field(Field),
}

/// What a button or key of the page does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
	/// The change before.
	Previous,
	/// The change after.
	Next,
	/// The next way whitespace counts.
	Whitespace,
	/// Wraps long lines or not.
	Wrap,
	/// Stages the file shown, or takes it out of the index.
	StageFile,
	/// Shows or hides the shortcuts.
	Help,
	/// Opens the repository in a Git block.
	Block,
	/// Back to the chat.
	Close,
	/// Folds or unfolds a section.
	Fold(Area),
	/// Stages every change.
	StageAll,
	/// Unstages every change.
	UnstageAll,
	/// Stages or unstages this hunk.
	Hunk(usize),
	/// Discards this hunk, once asked twice.
	Discard(usize),
	/// Amends the last commit or not.
	Amend,
	/// Commits, or has the message written while there is none.
	Commit,
	/// Commits, then pushes.
	CommitPush,
	/// The files as a folder tree or as paths.
	Tree,
	/// Takes back the last thing done here.
	Undo,
	/// Does again what was taken back.
	Redo,
	/// Takes the upstream's commits in.
	Pull,
	/// Pushes the branch.
	Push,
	/// Reads what the remotes have.
	Fetch,
	/// Lists older commits.
	MoreCommits,
	/// Opens the field for the agent.
	Ask,
	/// Sends the agent what it says.
	Send,
	/// Stages the lines picked, or takes them out of the index.
	StagePicked,
	/// Discards the lines picked, once asked twice.
	DiscardPicked,
	/// Lets the lines picked go.
	Unpick,
	/// Runs what asked for a password again with it.
	SignIn,
	/// Gives that up.
	RefuseSignIn,
	/// Leaves a rejected push be.
	LeaveRejected,
}

/// What a node of the page reported.
#[derive(Clone, Debug)]
pub enum Action {
	/// A button.
	Act(Act),
	/// The row with this key was picked.
	Pick(String),
	/// The row with this key was double-clicked.
	Open(String),
	/// The view with this id was picked.
	View(String),
	/// A tab was picked.
	Tab(Tab),
	/// This commit was picked.
	Commit(Oid),
	/// This commit was double-clicked: on to its files.
	Files(Oid),
	/// A line of the diff was clicked.
	Line(LineHit),
	/// A field asked for the keys.
	Focus(Field),
	/// A field was edited.
	Edit(Field, Edit),
	/// Undo in a field.
	Undo(Field),
}

/// How a line about what happened reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
	/// It worked.
	Success,
	/// It waits for the user.
	Warning,
	/// It failed.
	Error,
	/// Anything else.
	Muted,
}

impl Tone {
	const fn style(self) -> &'static str {
		match self {
			Self::Success => "success",
			Self::Warning => "warning",
			Self::Error => "error",
			Self::Muted => "muted",
		}
	}
}

/// The lines picked in the diff, and what is said about them.
#[derive(Clone, Copy)]
pub struct Picks<'a> {
	/// The rows of the diff picked.
	pub rows:    &'a BTreeSet<usize>,
	/// Some of them can be staged and discarded.
	pub changes: bool,
	/// A second press discards them.
	pub doomed:  bool,
	/// The field for the agent is open.
	pub asking:  bool,
	/// Its text.
	pub ask:     &'a Composer,
	/// The agent's name.
	pub agent:   &'a str,
}

/// A password git asks for.
#[derive(Clone, Copy)]
pub struct SignIn<'a> {
	/// What for.
	pub kind:     &'a AuthPromptKind,
	/// What git said.
	pub detail:   &'a str,
	/// The name's field, where one is asked for.
	pub username: Option<&'a Composer>,
	/// The password's.
	pub secret:   &'a Composer,
}

/// The branch and its remote.
#[derive(Clone, Copy)]
pub struct Remote<'a> {
	/// The branch checked out.
	pub branch:   Option<&'a Branch>,
	/// What is under way.
	pub busy:     Option<&'a str>,
	/// A second press pulls though the agent works.
	pub sure:     bool,
	/// The password asked for.
	pub sign_in:  Option<SignIn<'a>>,
	/// The remote rejected the push.
	pub rejected: bool,
}

/// What the page shows.
pub struct Page<'a> {
	/// What the sheet lists.
	pub tab:     Tab,
	/// The commit shown, if not the working tree.
	pub commit:  Option<&'a Oid>,
	/// The commits listed, in the graph.
	pub past:    &'a [usize],
	/// There are older ones.
	pub more:    bool,
	/// The lines picked.
	pub picks:   Picks<'a>,
	/// The branch and its remote.
	pub remote:  Remote<'a>,
	/// The sheet goes under the diff.
	pub narrow:  bool,
	/// Tern shows files itself (`media`).
	pub media:   bool,
	/// The repository can open in a Git block.
	pub blocks:  bool,
	/// The agent waits on the user in the chat.
	pub waiting: bool,
	/// The repository.
	pub repo:    &'a RepoSession,
	/// Its changed files.
	pub lists:   &'a Lists,
	/// The selected row.
	pub at:      &'a Row,
	/// The file shown.
	pub file:    Option<&'a File>,
	/// What holds the keys.
	pub focus:   Focus,
	/// How it looks.
	pub look:    Look,
	/// The diff's text, once read.
	pub patch:   Option<&'a Patch>,
	/// The change (or hunk) last gone to.
	pub change:  Option<usize>,
	/// Counts the changes gone to.
	pub jumps:   u64,
	/// What happened last.
	pub status:  Option<(Tone, &'a str)>,
	/// The hunk a second press discards.
	pub doomed:  Option<usize>,
	/// The commit's subject line.
	pub summary: &'a Composer,
	/// The rest of its message.
	pub body:    &'a Composer,
	/// The agent writes the message.
	pub writing: bool,
	/// The shortcuts are open.
	pub help:    bool,
}

/// The message for `act`.
const fn act(act: Act) -> Msg {
	Msg::Git(Action::Act(act))
}

/// `label` with the key that does the same.
fn tip(label: &str, key: &str) -> String {
	format!("{label}  {key}")
}

/// A button that is an icon.
fn icon(key: &str, name: &str, title: String, on: bool, what: Act) -> Node<Msg> {
	ui::icon(name)
		.key(key)
		.prop("aria", &title)
		.title(title)
		.role(if on {
			"omp.app.ibtn.set"
		} else {
			"omp.app.ibtn"
		})
		.on_click(act(what))
		.into()
}

/// A quiet button that is a word.
fn quiet(key: &str, label: &str, title: &str, what: Act) -> ui::Row<Msg> {
	ui::row()
		.key(key)
		.role("omp.app.qbtn")
		.title(title)
		.on_click(act(what))
		.child(ui::text(label).key("label"))
}

/// A button that is a word.
fn button(key: &str, label: &str, title: &str, what: Act) -> ui::Row<Msg> {
	ui::row()
		.key(key)
		.gap("xs")
		.align("center")
		.role("omp.btn")
		.title(title)
		.on_click(act(what))
		.child(ui::text(label).key("label"))
}

/// What git said as it asked for a password, without one that is in an address.
pub fn why(detail: &str) -> String {
	let lines: Vec<String> = detail
		.lines()
		.filter_map(stencil_git::ops::auth_detail)
		.take(4)
		.collect();
	lines.join(" · ")
}

/// A line about the repository with what can be done about it.
fn notice(key: &str, text: &str, acts: Vec<ui::Row<Msg>>) -> Node<Msg> {
	ui::row()
		.key(key)
		.gap("sm")
		.align("center")
		.justify("between")
		.role("omp.app.git.notice")
		.child(ui::text(text).key("text").wrap("word"))
		.child(
			ui::row()
				.key("acts")
				.gap("xs")
				.align("center")
				.role("omp.app.git.notice-acts")
				.children(acts),
		)
		.into()
}

/// `+a −d`.
fn stat(adds: u32, dels: u32) -> Vec<Span> {
	let mut spans = Vec::new();
	if adds > 0 {
		spans.push(ui::span(format!("+{adds}")).style("ins num"));
	}
	if dels > 0 {
		let space = if adds > 0 { " " } else { "" };
		spans.push(ui::span(format!("{space}−{dels}")).style("del num"));
	}
	spans
}

/// A path with its folders dimmed.
fn path_spans(path: &str) -> Vec<Span> {
	let name = path.rfind('/').map_or(0, |at| at + 1);
	vec![ui::span(&path[..name]).style("dim"), ui::span(&path[name..]).style("strong")]
}

/// The key of the diff of `file` in `view`: another one starts at its top.
fn diff_key(file: &File, view: View) -> String {
	let row = Row::File(file.area, file.path.clone());
	format!("diff-{}-{}", view.id(), row.key())
}

/// The id of what the keys scroll while `file` shows in `view`.
pub fn scroller(file: &File, view: View) -> String {
	if view == View::Hunks {
		HUNKS.to_owned()
	} else {
		format!("{ROOT}.main.{}", diff_key(file, view))
	}
}

/// The id of hunk number `at`.
pub fn hunk_id(at: usize) -> String {
	format!("{HUNKS}.h{at}")
}

/// The id of `field` while it holds the caret.
pub fn field_id(field: Field) -> String {
	match field {
		Field::Summary => format!("{ROOT}.side.commit.summary.field"),
		Field::Body => format!("{ROOT}.side.commit.body"),
		Field::Ask => format!("{ROOT}.main.picks.ask"),
		Field::Username => format!("{ROOT}.side.signin.username"),
		Field::Secret => format!("{ROOT}.side.signin.secret"),
	}
}

impl Page<'_> {
	/// The page's `main`.
	pub fn main(&self) -> Node<Msg> {
		let main = ui::col()
			.key("main")
			.role("omp.app.git.main")
			.child(self.bar())
			// Under the diff: the sheet has it so, for the diff to stay last.
			.children(self.picks())
			.children(self.status.map(|(tone, text)| {
				ui::text(ui::span(text).style(tone.style()))
					.key("status")
					.role("omp.app.status")
					.truncate("end")
			}))
			.child(self.diff());
		let children = [Node::from(main), self.side()];
		if self.narrow {
			ui::col()
				.key("git")
				.role("omp.app.git-narrow")
				.children(children)
				.into()
		} else {
			ui::row()
				.key("git")
				.role("omp.app.git")
				.children(children)
				.into()
		}
	}

	/// The shortcuts over it, while open.
	pub fn layer(&self) -> Vec<Node<Msg>> {
		if self.help { vec![help()] } else { Vec::new() }
	}

	/// How many changes (in the hunks view, hunks) can be gone to.
	fn stops(&self) -> usize {
		if self.look.view == View::Hunks {
			let doc = self.repo.open.as_ref().and_then(|open| open.diff());
			doc.map_or(0, |doc| doc.hunks.len().min(HUNKS_MAX))
		} else {
			self.patch.map_or(0, |patch| patch.changes)
		}
	}

	/// The toolbar: the file, and what can be done with it.
	fn bar(&self) -> Node<Msg> {
		ui::row()
			.key("bar")
			.justify("between")
			.align("center")
			.role("omp.app.git.bar")
			.child(self.place())
			.child(self.tools())
			.into()
	}

	fn place(&self) -> Node<Msg> {
		let place = ui::row()
			.key("where")
			.gap("sm")
			.align("center")
			.role("omp.app.git.where");
		let Some(file) = self.file else {
			let branch = self
				.repo
				.snap
				.head
				.branch()
				.map_or_else(|| tr!("git.detached").into_owned(), str::to_owned);
			let branch = ui::text(ui::span(branch).style("muted"))
				.key("path")
				.role("omp.app.git.path");
			return place.child(branch).into();
		};
		let (scope, tone) = match (file.area, file.change) {
			(Area::Staged, _) => (tr!("git.staged").into_owned(), "success"),
			(Area::Commit, _) => {
				let id = self.commit.map_or("", String::as_str);
				(short(id).to_owned(), "accent")
			},
			(Area::Unstaged, change @ (Change::Untracked | Change::Conflicted)) => {
				(change.label().into_owned(), "warning")
			},
			(Area::Unstaged, _) => (tr!("git.unstaged").into_owned(), "warning"),
		};
		let title = match &file.old_path {
			Some(old) => format!("{old} → {}", file.path),
			None => file.path.clone(),
		};
		let doc = self.repo.open.as_ref().and_then(|open| open.diff());
		place
			.child(
				ui::text(path_spans(&file.path))
					.key("path")
					.truncate("start")
					.role("omp.app.git.path")
					.title(title),
			)
			.children(doc.filter(|doc| doc.adds + doc.dels > 0).map(|doc| {
				ui::text(stat(doc.adds, doc.dels))
					.key("stat")
					.role("omp.app.git.stat")
			}))
			.child(ui::badge(scope).key("scope").tone(tone))
			.into()
	}

	fn tools(&self) -> Node<Msg> {
		let mut tools: Vec<Node<Msg>> = Vec::new();
		if self.waiting {
			let label = tr!("git.agent_waits");
			tools.push(quiet("waiting", &label, &tr!("git.agent_waits_about"), Act::Close).into());
		}
		let stops = self.stops();
		if stops > 0 {
			let at = self.change.map_or(0, |at| at + 1).min(stops);
			let count = ui::span(format!("{at}/{stops}")).style("num");
			tools.push(
				ui::row()
					.key("changes")
					.gap("none")
					.align("center")
					.child(icon(
						"previous",
						"chev-up",
						tip(&tr!("git.previous_change"), "alt+up"),
						false,
						Act::Previous,
					))
					.child(ui::text(count).key("count").role("omp.app.git.count"))
					.child(icon(
						"next",
						"chev",
						tip(&tr!("git.next_change"), "alt+down"),
						false,
						Act::Next,
					))
					.into(),
			);
		}
		let views = View::ALL.into_iter().fold(ui::tabs(), |tabs, view| {
			let label = tr!(match view {
				View::File => "git.view_file",
				View::Split => "git.view_split",
				View::Inline => "git.view_inline",
				View::Hunks => "git.view_hunks",
			});
			tabs.tab(view.id(), label.into_owned())
		});
		tools.push(
			views
				.key("views")
				.active(self.look.view.id())
				.role("omp.app.seg")
				.on_select(|id| Msg::Git(Action::View(id.to_owned())))
				.into(),
		);
		if !self.narrow {
			let whitespace = self.look.whitespace;
			let about = tr!(match whitespace {
				Whitespace::Exact => "git.ignore_whitespace",
				Whitespace::IgnoreSpace => "git.ignore_formatting",
				Whitespace::IgnoreFormatting => "git.show_every_change",
			});
			let ignores = whitespace != Whitespace::Exact;
			tools.push(icon("whitespace", "type", tip(&about, "b"), ignores, Act::Whitespace));
			tools.push(icon(
				"wrap",
				"corner-down-right",
				tip(&tr!("git.wrap_lines"), "w"),
				self.look.wrap,
				Act::Wrap,
			));
		}
		let stage = self.file.and_then(|file| match file.area {
			Area::Unstaged => Some(tr!("git.stage_file")),
			Area::Staged => Some(tr!("git.unstage_file")),
			Area::Commit => None,
		});
		if let Some(label) = stage {
			tools.push(
				ui::row()
					.key("stage-file")
					.role("omp.btn")
					.gap("xs")
					.align("center")
					.on_click(act(Act::StageFile))
					.child(ui::text(label.into_owned()).key("label"))
					.child(ui::kbd(["s"]).key("keys"))
					.into(),
			);
		}
		if self.file.is_some() {
			let about = tr!("git.ask", agent = self.picks.agent);
			tools.push(icon("ask", "message", tip(&about, "m"), false, Act::Ask));
		}
		if self.blocks {
			tools.push(icon("block", "git", tip(&tr!("git.open_block"), "o"), false, Act::Block));
		}
		tools.push(icon("help", "keyboard", tip(&tr!("git.shortcuts"), "?"), false, Act::Help));
		tools.push(icon("close", "x", tip(&tr!("git.close"), "q"), false, Act::Close));
		ui::row()
			.key("tools")
			.gap("sm")
			.align("center")
			.role("omp.app.git.tools")
			.children(tools)
			.into()
	}

	/// The diff, or why there is none.
	fn diff(&self) -> Node<Msg> {
		let open = self.repo.open.as_ref();
		if let Some(error) = open.and_then(|open| open.error.as_deref()) {
			return empty(&tr!("git.no_diff"), Some(error));
		}
		let Some(file) = self.file else {
			if !self.repo.ready {
				return loading(&tr!("git.reading"));
			}
			let about = if self.repo.snap.working.is_dirty() {
				tr!("git.pick_a_file")
			} else {
				tr!("git.clean")
			};
			return empty(&tr!("git.no_changes"), Some(&about));
		};
		let Some(doc) = open.and_then(|open| open.diff()) else {
			return loading(&tr!("git.loading", path = file.path.as_str()));
		};
		if doc.binary || doc.assets.is_some() {
			return self.assets(doc, file);
		}
		if doc.hunks.is_empty() && self.look.view != View::File {
			let about =
				(self.look.whitespace != Whitespace::Exact).then(|| tr!("git.only_whitespace"));
			return empty(&tr!("git.no_lines"), about.as_deref());
		}
		if self.look.view == View::Hunks {
			return self.hunks(doc, file);
		}
		let Some(patch) = self.patch else {
			return loading(&tr!("git.loading", path = file.path.as_str()));
		};
		let diff = self
			.text(&patch.text, file)
			.key(diff_key(file, self.look.view))
			.role("omp.app.git.diff");
		match self.change {
			Some(change) => diff.prop("jump", json!({"change": change, "n": self.jumps})),
			None => diff,
		}
	}

	/// A `diff` of `text`, as the page's look has it.
	fn text(&self, text: &str, file: &File) -> Node<Msg> {
		let mode = if self.look.view == View::Split {
			"split"
		} else {
			"unified"
		};
		let node = ui::node("diff")
			.prop("text", text)
			.prop("path", &file.path)
			.prop("mode", mode)
			.prop("wrap", self.look.wrap)
			.prop("actions", json!({"line": "line"}))
			.on_action_with("line", |action| Msg::Git(Action::Line(LineHit::of(action))));
		let doc = self.repo.open.as_ref().and_then(|open| open.diff());
		match doc.filter(|_| !self.picks.rows.is_empty()) {
			Some(doc) => {
				let [old, new] = patch::numbers(doc, self.picks.rows);
				node.prop("picked", json!({"old": old, "new": new}))
			},
			None => node,
		}
	}

	/// What can be done with the lines picked, and the field for the agent.
	fn picks(&self) -> Option<Node<Msg>> {
		let Picks { rows, changes, doomed, asking, ask, agent } = self.picks;
		let file = self.file?;
		if rows.is_empty() && !asking {
			return None;
		}
		let about = if rows.is_empty() {
			let name = file.path.rsplit('/').next().unwrap_or(&file.path);
			name.to_owned()
		} else {
			tr!("git.picked", count = rows.len())
		};
		let mut acts = Vec::new();
		if changes {
			let stage = if file.area == Area::Staged {
				tr!("git.unstage_hunk")
			} else {
				tr!("git.stage_hunk")
			};
			acts.push(quiet("stage", &stage, &tip(&stage, "s"), Act::StagePicked));
			if file.area == Area::Unstaged {
				let label = if doomed {
					tr!("git.discard_really")
				} else {
					tr!("git.discard_hunk")
				};
				let discard = quiet("discard", &label, &tip(&label, "x"), Act::DiscardPicked);
				acts.push(if doomed {
					discard.tone("error")
				} else {
					discard
				});
			}
		}
		let hint = tr!("git.ask_hint", agent = agent);
		let field: Node<Msg> = if self.focus == Focus::Field(Field::Ask) {
			ui::input()
				.key("ask")
				.text(ask.text.as_str())
				.cursor(ask.cursor)
				.placeholder(hint)
				.grow(1.0)
				.role("omp.app.git.field.on")
				.on_edit(|edit| Msg::Git(Action::Edit(Field::Ask, edit.clone())))
				.on_undo(Msg::Git(Action::Undo(Field::Ask)))
				.into()
		} else {
			still("ask", &ask.text, &hint, Field::Ask)
		};
		let send = (!ask.text.trim().is_empty())
			.then(|| icon("send", "send", tip(&tr!("git.ask_send"), "enter"), false, Act::Send));
		Some(
			ui::row()
				.key("picks")
				.gap("sm")
				.align("center")
				.role("omp.app.git.picks")
				.child(
					ui::text(about)
						.key("about")
						.role("omp.app.git.picks-about")
						.truncate("middle"),
				)
				.children(acts)
				.child(field)
				.children(send)
				.child(icon("leave", "x", tip(&tr!("git.unpick"), "esc"), false, Act::Unpick))
				.into(),
		)
	}

	/// The hunks one by one, each under its range and buttons.
	fn hunks(&self, doc: &DiffDoc, file: &File) -> Node<Msg> {
		let verb = match file.area {
			_ if !doc.patchable => None,
			Area::Unstaged => Some(tr!("git.stage_hunk")),
			Area::Staged => Some(tr!("git.unstage_hunk")),
			Area::Commit => None,
		};
		let hunks = doc.hunks.iter().take(HUNKS_MAX).enumerate();
		let shown = hunks.map(|(at, hunk)| {
			let discard = (verb.is_some() && file.area == Area::Unstaged).then(|| {
				let doomed = self.doomed == Some(at);
				let label = if doomed {
					tr!("git.discard_really")
				} else {
					tr!("git.discard_hunk")
				};
				let button = quiet("discard", &label, &tip(&label, "x"), Act::Discard(at));
				if doomed { button.tone("error") } else { button }
			});
			let stage = verb
				.as_ref()
				.map(|label| quiet("stage", label, &tip(label, "s"), Act::Hunk(at)));
			let head = ui::row()
				.key("head")
				.justify("between")
				.align("center")
				.role("omp.app.git.hunk-head")
				.child(
					ui::text(ui::span(hunk.header.as_str()).style("mono dim"))
						.key("range")
						.truncate("end"),
				)
				.child(
					ui::row()
						.key("acts")
						.gap("xs")
						.align("center")
						.children(stage)
						.children(discard),
				);
			let on = self.focus == Focus::Diff && self.change.unwrap_or(0) == at;
			ui::col()
				.key(format!("h{at}"))
				.gap("none")
				.role(if on {
					"omp.app.git.hunk.on"
				} else {
					"omp.app.git.hunk"
				})
				.child(head)
				.child(
					self
						.text(&patch::hunk(doc, at).text, file)
						.key("diff")
						.role("omp.app.git.hunk-diff"),
				)
		});
		let left = doc.hunks.len().saturating_sub(HUNKS_MAX);
		let more = (left > 0).then(|| {
			ui::text(ui::span(tr!("git.more_hunks", count = left)).style("muted"))
				.key("more")
				.role("omp.app.git.hunks-more")
		});
		ui::col()
			.key("hunks")
			.gap("none")
			.role("omp.app.git.hunks")
			.children(shown)
			.children(more)
			.into()
	}

	/// Both sides of a file that is no text.
	fn assets(&self, doc: &DiffDoc, file: &File) -> Node<Msg> {
		let path = self.repo.root.join(&file.path);
		let old_path = file.old_path.as_ref().map(|old| self.repo.root.join(old));
		// Where each side is stored; the worktree has no revision.
		let (old_rev, new_rev) = match file.area {
			Area::Unstaged => (Some(":0".to_owned()), None),
			Area::Staged => (Some("HEAD".to_owned()), Some(":0".to_owned())),
			Area::Commit => {
				let commit = self.commit.map_or("HEAD", String::as_str);
				(Some(format!("{commit}^")), Some(commit.to_owned()))
			},
		};
		let side = |key: &str, title: &str, side: Option<&Side>, path: &std::path::Path, rev| {
			let shown = match side {
				Some(Side::Media { .. }) if self.media => {
					let media = ui::media(path.to_string_lossy())
						.key("media")
						.link("git-compare")
						.role("omp.app.git.media");
					let media: Node<Msg> = match rev {
						Some(rev) => media.rev(rev).into(),
						None => media.into(),
					};
					media
				},
				_ => ui::text(ui::span(side_text(side)).style("muted"))
					.key("none")
					.role("omp.app.git.media-none")
					.into(),
			};
			ui::col()
				.key(key)
				.gap("xs")
				.role("omp.app.git.media-side")
				.child(ui::text(ui::span(title).style("strong")).key("title"))
				.child(shown)
		};
		let assets = doc.assets.as_deref();
		let old = assets.map(|assets| &assets.old);
		let new = assets.map(|assets| &assets.new);
		let before = old_path.as_deref().unwrap_or(&path);
		ui::row()
			.key("compare")
			.gap("sm")
			.align("stretch")
			.role("omp.app.git.compare")
			.child(side("old", &tr!("git.before"), old, before, old_rev))
			.child(side("new", &tr!("git.after"), new, &path, new_rev))
			.into()
	}

	/// The sheet: the branch, then the changes or the commits.
	fn side(&self) -> Node<Msg> {
		let side = ui::col().key("side").role("omp.app.git.side");
		if !self.repo.ready {
			return side.into();
		}
		let side = side.child(self.remote()).child(self.tabs());
		let side = match self.commit {
			None if self.repo.snap.working.is_dirty() => side.child(
				ui::col()
					.key("changes")
					.gap("sm")
					.role("omp.app.git.changes")
					.children(self.section(Area::Unstaged))
					.children(self.section(Area::Staged)),
			),
			None => {
				let none = ui::text(ui::span(tr!("git.no_commits")).style("muted"));
				side.child(none.key("empty").role("omp.app.git.empty"))
			},
			Some(commit) => side
				.children((self.tab == Tab::Commits).then(|| self.commits(commit)))
				.children(self.commit(commit)),
		};
		side.children(self.foot()).into()
	}

	/// The branch, what its remote is ahead and behind by, and undo.
	fn remote(&self) -> Node<Msg> {
		let snap = &self.repo.snap;
		let Remote { branch, busy, sure, .. } = self.remote;
		let name = snap
			.head
			.branch()
			.map_or_else(|| tr!("git.detached").into_owned(), str::to_owned);
		let mut acts: Vec<Node<Msg>> = Vec::new();
		let counted = |label: &str, arrow: char, count: u32| {
			if count > 0 {
				format!("{label} {arrow}{count}")
			} else {
				label.to_owned()
			}
		};
		if let Some(busy) = busy {
			acts.push(
				ui::row()
					.key("busy")
					.gap("xs")
					.align("center")
					.role("omp.app.git.busy")
					.child(ui::spinner().key("spinner").style("dots"))
					.child(ui::text(busy).key("text"))
					.into(),
			);
		} else if let Some(branch) = branch.filter(|_| !snap.remotes.is_empty()) {
			let upstream = branch.upstream.as_deref().filter(|_| !branch.gone);
			if let Some(upstream) = upstream {
				let label = if sure {
					tr!("git.pull_really").into_owned()
				} else {
					counted(&tr!("git.pull"), '↓', branch.behind)
				};
				let about = tr!("git.pull_about", upstream = upstream);
				let pull = quiet("pull", &label, &tip(&about, "p"), Act::Pull);
				acts.push(if sure { pull.tone("warning") } else { pull }.into());
			}
			let (label, about) = match upstream {
				Some(upstream) => (
					counted(&tr!("git.push"), '↑', branch.ahead),
					tr!("git.push_about", upstream = upstream),
				),
				None => (tr!("git.publish").into_owned(), tr!("git.publish_about").into_owned()),
			};
			acts.push(quiet("push", &label, &tip(&about, "shift+p"), Act::Push).into());
		}
		if busy.is_none() {
			if self.repo.can_undo() {
				let about = self.repo.undo_preview().unwrap_or_default();
				acts.push(icon("undo", "undo", tip(&about, "z"), false, Act::Undo));
			}
			if self.repo.can_redo() {
				let about = self.repo.redo_preview().unwrap_or_default();
				acts.push(icon("redo", "redo", tip(&about, "shift+z"), false, Act::Redo));
			}
		}
		ui::row()
			.key("remote")
			.justify("between")
			.align("center")
			.role("omp.app.git.remote")
			.child(
				ui::text(ui::span(name).style("strong"))
					.key("branch")
					.truncate("middle")
					.role("omp.app.git.remote-name"),
			)
			.child(
				ui::row()
					.key("acts")
					.gap("xs")
					.align("center")
					.role("omp.app.git.remote-acts")
					.children(acts),
			)
			.into()
	}

	/// Changes or commits, and the files as a tree or as paths.
	fn tabs(&self) -> Node<Msg> {
		let changed = self.repo.snap.working.files.len();
		let changes = if changed > 0 {
			format!("{} {changed}", tr!("git.changes"))
		} else {
			tr!("git.changes").into_owned()
		};
		ui::row()
			.key("head")
			.justify("between")
			.align("center")
			.role("omp.app.git.head")
			.child(
				ui::tabs()
					.key("tabs")
					.tab("changes", changes)
					.tab("commits", tr!("git.commits").into_owned())
					.active(if self.tab == Tab::Commits {
						"commits"
					} else {
						"changes"
					})
					.role("omp.app.seg")
					.on_select(|id| {
						Msg::Git(Action::Tab(if id == "commits" {
							Tab::Commits
						} else {
							Tab::Changes
						}))
					}),
			)
			.child(icon(
				"tree",
				"list-tree",
				tip(&tr!("git.key_tree"), "t"),
				self.look.tree,
				Act::Tree,
			))
			.into()
	}

	/// The branch's commits, newest first, `picked` among them.
	fn commits(&self, picked: &Oid) -> Node<Msg> {
		let snap = &self.repo.snap;
		let now = jiff::Timestamp::now().as_second();
		let key = |id: &str| format!("c{id}");
		let items = self.past.iter().filter_map(|&at| snap.commits.get(at));
		let items = items.map(|commit| {
			let when = stencil_time::ago(now, commit.time, stencil_time::Format::COMPACT);
			let unpushed = commit.local && !snap.remotes.is_empty();
			let title = if unpushed {
				format!("{} · {} · {}", commit.short(), commit.author, tr!("git.unpushed"))
			} else {
				format!("{} · {}", commit.short(), commit.author)
			};
			ui::item(commit.subject.as_str())
				.key(key(&commit.id))
				.icon(if unpushed { "push" } else { "commit" })
				.value(vec![ui::span(when).style("dim")])
				.title(title)
				.role("omp.app.git.commit-row")
		});
		let of = |item: &str| item_key(item).trim_start_matches('c').to_owned();
		ui::col()
			.key("commits")
			.gap("none")
			.role("omp.app.git.commits")
			.child(
				ui::list()
					.key("list")
					.role("omp.app.git.files")
					.on_select(move |item| Msg::Git(Action::Commit(of(item))))
					.on_activate(move |item| Msg::Git(Action::Files(of(item))))
					.selected(format!("{ROOT}.side.commits.list.{}", key(picked)))
					.children(items),
			)
			.children(self.more.then(|| {
				let label = tr!("git.more_commits");
				quiet("more", &label, &label, Act::MoreCommits)
			}))
			.into()
	}

	/// What commit `id` says and the files it changed.
	fn commit(&self, id: &Oid) -> Vec<Node<Msg>> {
		let detail = self.repo.detail.as_deref();
		let Some(detail) = detail.filter(|detail| detail.id == *id) else {
			return vec![loading(&tr!("git.reading"))];
		};
		let (adds, dels) = detail
			.files
			.iter()
			.fold((0, 0), |(adds, dels), file| (adds + file.adds, dels + file.dels));
		let mut title = vec![ui::span(tr!("git.files", count = detail.files.len())), ui::span("  ")];
		title.extend(stat(adds, dels));
		let title = ui::text(title).key("title").role("omp.app.git.title");
		let files = ui::col()
			.key("changes")
			.gap("sm")
			.role("omp.app.git.changes")
			.child(self.list(Area::Commit));
		// Little height is left under the diff, and the list has its subject.
		let listed = self.narrow && self.tab == Tab::Commits;
		let mut nodes = Vec::new();
		if !listed {
			nodes.push(commit(detail));
		}
		nodes.extend([title.into(), files.into()]);
		nodes
	}

	/// Under the lists: what git waits for, and the commit form.
	fn foot(&self) -> Vec<Node<Msg>> {
		if let Some(sign_in) = &self.remote.sign_in {
			return vec![sign_in_form(sign_in)];
		}
		let mut foot = Vec::new();
		if self.remote.rejected {
			let pull = tr!("git.pull_and_push");
			foot.push(notice("rejected", &tr!("git.rejected"), vec![
				quiet("leave", &tr!("git.not_now"), &tr!("git.not_now"), Act::LeaveRejected),
				quiet("pull", &pull, &tip(&pull, "p"), Act::Pull),
			]));
		}
		if let Some(operation) = &self.repo.snap.operation {
			let kind = operation.kind.label();
			let text = if operation.conflicts.is_empty() {
				tr!("git.operation", kind = kind)
			} else {
				tr!("git.conflicts", kind = kind, count = operation.conflicts.len())
			};
			let open = tr!("git.open_block");
			let acts = self
				.blocks
				.then(|| quiet("open", &open, &tip(&open, "o"), Act::Block));
			foot.push(notice("operation", &text, acts.into_iter().collect()));
		}
		if self.tab == Tab::Changes && self.repo.snap.working.is_dirty() {
			foot.push(self.form());
		}
		foot
	}

	/// A section: its head, and its files unless folded.
	fn section(&self, area: Area) -> Vec<Node<Msg>> {
		let row = Row::Head(area);
		let folded = self
			.lists
			.position(&row)
			.is_some_and(|at| self.lists.rows[at].folded);
		let count = self.lists.count(area);
		let (label, all, about, what) = if area == Area::Staged {
			let all = (tr!("git.unstage_all"), tr!("git.unstage_all_about"));
			(tr!("git.staged"), all.0, all.1, Act::UnstageAll)
		} else {
			let all = (tr!("git.stage_all"), tr!("git.stage_all_about"));
			(tr!("git.unstaged"), all.0, all.1, Act::StageAll)
		};
		let on = self.focus == Focus::Changes && *self.at == row;
		let head = ui::row()
			.key(format!("{}-head", area.id()))
			.justify("between")
			.align("center")
			.role(if on {
				"omp.app.git.sechead.on"
			} else {
				"omp.app.git.sechead"
			})
			.child(
				ui::row()
					.key("fold")
					.gap("xs")
					.align("center")
					.on_click(act(Act::Fold(area)))
					.child(ui::icon(if folded { "chev-r" } else { "chev" }).key("chev"))
					.child(ui::text(label.into_owned()).key("label"))
					.child(
						ui::text(ui::span(count.to_string()).style("num"))
							.key("count")
							.role("omp.app.git.count"),
					),
			)
			.children((count > 0).then(|| {
				ui::row()
					.key("acts")
					.gap("xs")
					.align("center")
					.role("omp.app.git.acts")
					.child(quiet("all", &all, &about, what))
			}));
		let mut nodes = vec![Node::from(head)];
		if !folded {
			nodes.push(self.list(area));
		}
		nodes
	}

	/// The files of `area`.
	fn list(&self, area: Area) -> Node<Msg> {
		let own = |shown: &&Shown| shown.row.area() == area && !matches!(shown.row, Row::Head(_));
		let empty = tr!(if area == Area::Staged {
			"git.nothing_staged"
		} else {
			"git.nothing_to_stage"
		});
		let list = ui::list()
			.key(area.id())
			.role("omp.app.git.files")
			.empty(empty.into_owned())
			.on_select(|item| Msg::Git(Action::Pick(item_key(item).to_owned())))
			.on_activate(|item| Msg::Git(Action::Open(item_key(item).to_owned())))
			.children(self.lists.rows.iter().filter(own).map(|row| self.item(row)));
		if self.at.area() == area && !matches!(self.at, Row::Head(_)) {
			let id = format!("{ROOT}.side.changes.{}.{}", area.id(), self.at.key());
			list.selected(id).into()
		} else {
			list.into()
		}
	}

	fn item(&self, shown: &Shown) -> ui::Item<Msg> {
		let depth = shown.depth.min(DEEPEST);
		let Some(file) = shown.file.and_then(|at| self.lists.files.get(at)) else {
			let item = ui::item(shown.label.as_str())
				.key(shown.row.key())
				.icon("folder")
				.role(format!("omp.app.git.dir-d{depth}"));
			return if shown.folded {
				item.tone("muted")
			} else {
				item
			};
		};
		let label = if self.look.tree {
			vec![ui::span(shown.label.as_str())]
		} else {
			path_spans(&shown.label)
		};
		let (mark, tone) = match file.change {
			Change::Added | Change::Copied => (file.change.marker(), "success"),
			// Tern's Git block marks a new file with an A in either list; here
			// the letter is all there is to tell them apart.
			Change::Untracked => ("?", "muted"),
			Change::Deleted | Change::Conflicted => (file.change.marker(), "error"),
			Change::Renamed => (file.change.marker(), "accent"),
			Change::Modified | Change::TypeChanged => (file.change.marker(), "warning"),
		};
		let item = ui::item(label)
			.key(shown.row.key())
			.hint(vec![mark.to_owned()])
			.tone(tone)
			.role(format!("omp.app.git.file-d{depth}"))
			.title(format!("{}: {}", file.change.label(), file.path));
		let item = match &file.old_path {
			Some(old) => item.detail(ui::span(format!("← {old}")).style("dim")),
			None => item,
		};
		match file.stat {
			Some((adds, dels)) if adds + dels > 0 => item.value(stat(adds, dels)),
			_ => item,
		}
	}

	/// The commit form.
	fn form(&self) -> Node<Msg> {
		let staged = self.lists.count(Area::Staged) > 0;
		let amend = self.repo.composer.amend;
		let summary = !self.summary.text.trim().is_empty();
		let (label, about, ready) = if self.writing {
			(tr!("git.writing"), tr!("git.writing"), false)
		} else if !summary {
			(tr!("git.write_message"), tr!("git.write_message_about"), true)
		} else if amend {
			(tr!("git.amend"), tr!("git.amend_about"), true)
		} else {
			let about = if staged {
				tr!("git.commit_about")
			} else {
				tr!("git.stage_first")
			};
			(tr!("git.commit"), about, staged)
		};
		let shade = |button: ui::Row<Msg>| if ready { button } else { button.tone("muted") };
		let commit = shade(button("submit", &label, &tip(&about, "ctrl+enter"), Act::Commit));
		// An amended commit that was pushed is rejected: that is for the user to
		// push by itself.
		let pushes = summary
			&& !self.writing
			&& !amend
			&& !self.repo.snap.remotes.is_empty()
			&& self.remote.branch.is_some();
		let push = pushes.then(|| {
			let label = tr!("git.commit_push");
			let about = if staged {
				tr!("git.commit_push_about")
			} else {
				tr!("git.stage_first")
			};
			shade(button("push", &label, &tip(&about, "ctrl+shift+enter"), Act::CommitPush))
		});
		ui::col()
			.key("commit")
			.gap("sm")
			.role("omp.app.git.commit")
			.child(self.summary())
			.child(self.message())
			.child(
				ui::row()
					.key("foot")
					.justify("between")
					.align("center")
					.role("omp.app.git.foot")
					.child(
						ui::row()
							.key("amend")
							.gap("xs")
							.align("center")
							.role(if amend {
								"omp.app.git.toggle.set"
							} else {
								"omp.app.git.toggle"
							})
							.title(tip(&tr!("git.amend_about"), "a"))
							.on_click(act(Act::Amend))
							.child(ui::icon(if amend { "check" } else { "commit" }).key("icon"))
							.child(ui::text(tr!("git.amend").into_owned()).key("label")),
					)
					.child(
						ui::row()
							.key("acts")
							.gap("xs")
							.align("center")
							.child(commit)
							.children(push),
					),
			)
			.into()
	}

	fn summary(&self) -> Node<Msg> {
		let hint = tr!("git.summary");
		if self.focus != Focus::Field(Field::Summary) {
			return still("summary", &self.summary.text, &hint, Field::Summary);
		}
		let long = self.summary.text.chars().count();
		let (left, style) = if long > SUMMARY {
			(format!("−{}", long - SUMMARY), "warning num")
		} else {
			((SUMMARY - long).to_string(), "num")
		};
		ui::row()
			.key("summary")
			.gap("sm")
			.align("center")
			.role("omp.app.git.summary.on")
			.child(
				ui::input()
					.key("field")
					.text(self.summary.text.as_str())
					.cursor(self.summary.cursor)
					.placeholder(hint.into_owned())
					.grow(1.0)
					.on_edit(|edit| Msg::Git(Action::Edit(Field::Summary, edit.clone())))
					.on_undo(Msg::Git(Action::Undo(Field::Summary))),
			)
			.child(
				ui::text(ui::span(left).style(style))
					.key("left")
					.role("omp.app.git.count"),
			)
			.into()
	}

	fn message(&self) -> Node<Msg> {
		let hint = tr!("git.description");
		if self.focus != Focus::Field(Field::Body) {
			let text = &self.body.text;
			let line = match text.split_once('\n') {
				Some((first, _)) => format!("{first} …"),
				None => text.clone(),
			};
			return still("body", &line, &hint, Field::Body);
		}
		ui::editor()
			.key("body")
			.text(self.body.text.as_str())
			.cursor(self.body.cursor)
			.placeholder(hint.into_owned())
			.max_lines(5_u32)
			.role("omp.app.git.body.on")
			.on_edit(|edit| Msg::Git(Action::Edit(Field::Body, edit.clone())))
			.on_undo(Msg::Git(Action::Undo(Field::Body)))
			.into()
	}
}

/// The form for the password git asks for.
fn sign_in_form(sign_in: &SignIn<'_>) -> Node<Msg> {
	let (title, hint) = match sign_in.kind {
		AuthPromptKind::Credentials { host, .. } => {
			let title = match host {
				Some(host) => tr!("git.sign_in_to", host = host),
				None => tr!("git.sign_in").into_owned(),
			};
			(title, tr!("git.password"))
		},
		AuthPromptKind::SshPassphrase { key } => {
			let title = match key {
				Some(key) => tr!("git.ssh_key", key = key),
				None => tr!("git.ssh").into_owned(),
			};
			(title, tr!("git.passphrase"))
		},
		AuthPromptKind::GpgPassphrase => (tr!("git.signing").into_owned(), tr!("git.passphrase")),
	};
	let field = |key: &str, text: &Composer, hint: &str, field: Field, secret: bool| -> Node<Msg> {
		ui::input()
			.key(key)
			.text(text.text.as_str())
			.cursor(text.cursor)
			.placeholder(hint)
			.secret(secret)
			.role("omp.app.git.signin-field")
			.actions(Actions::new().click("edit"))
			.on_click(Msg::Git(Action::Focus(field)))
			.on_edit(move |edit| Msg::Git(Action::Edit(field, edit.clone())))
			.on_undo(Msg::Git(Action::Undo(field)))
			.into()
	};
	let why = why(sign_in.detail);
	ui::col()
		.key("signin")
		.gap("sm")
		.role("omp.app.git.commit")
		.child(
			ui::text(ui::span(title).style("strong"))
				.key("title")
				.wrap("word"),
		)
		.child(
			ui::text(ui::span(why).style("muted"))
				.key("why")
				.wrap("word")
				.prop("lines", 3),
		)
		.children(
			sign_in
				.username
				.map(|name| field("username", name, &tr!("git.username"), Field::Username, false)),
		)
		.child(field("secret", sign_in.secret, &hint, Field::Secret, true))
		.child(
			ui::text(ui::span(tr!("git.used_once")).style("dim"))
				.key("once")
				.wrap("word"),
		)
		.child(
			ui::row()
				.key("foot")
				.gap("sm")
				.justify("end")
				.align("center")
				.role("omp.app.git.foot")
				.child(button(
					"refuse",
					&tr!("git.cancel"),
					&tip(&tr!("git.cancel"), "esc"),
					Act::RefuseSignIn,
				))
				.child(button(
					"submit",
					&tr!("git.continue"),
					&tip(&tr!("git.continue"), "enter"),
					Act::SignIn,
				)),
		)
		.into()
}

/// A field without the caret: its `text`, or `hint` while it has none.
fn still(key: &str, text: &str, hint: &str, field: Field) -> Node<Msg> {
	let role = match field {
		Field::Summary => "omp.app.git.summary",
		Field::Body => "omp.app.git.body",
		Field::Ask | Field::Username | Field::Secret => "omp.app.git.field",
	};
	let text = if text.is_empty() {
		ui::text(ui::span(hint).style("dim"))
	} else {
		ui::text(text)
	};
	text
		.key(key)
		.truncate("end")
		.role(role)
		.actions(Actions::new().click("edit"))
		.on_click(Msg::Git(Action::Focus(field)))
		.into()
}

/// What is on one side of a file that is no text.
fn side_text(side: Option<&Side>) -> String {
	#[expect(clippy::cast_precision_loss, reason = "a size to read")]
	let size = |bytes: u64| {
		if bytes < 1024 {
			format!("{bytes} B")
		} else if bytes < 1024 * 1024 {
			format!("{:.1} KB", bytes as f64 / 1024.0)
		} else {
			format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
		}
	};
	match side {
		None => tr!("git.binary").into_owned(),
		Some(Side::Empty) => tr!("git.no_file").into_owned(),
		Some(Side::Text { size: bytes, .. }) => size(*bytes),
		Some(Side::Media { size: bytes, .. }) => {
			format!("{} · {}", tr!("git.binary"), size(*bytes))
		},
		Some(Side::TooLarge { size: bytes, .. }) => tr!("git.too_large", size = size(*bytes)),
		Some(Side::LfsMissing { size: bytes, .. }) => tr!("git.not_fetched", size = size(*bytes)),
	}
}

fn loading(text: &str) -> Node<Msg> {
	ui::row()
		.key("loading")
		.gap("sm")
		.align("center")
		.role("omp.app.git.state")
		.child(ui::spinner().key("spinner").style("dots"))
		.child(ui::text(ui::span(text).style("muted")).key("text"))
		.into()
}

fn empty(title: &str, about: Option<&str>) -> Node<Msg> {
	ui::col()
		.key("empty")
		.gap("xs")
		.role("omp.app.git.empty")
		.child(ui::text(ui::span(title).style("strong")).key("title"))
		.children(about.map(|about| ui::text(ui::span(about).style("muted")).key("about")))
		.into()
}

/// The last commit: what it says, who made it and when.
fn commit(detail: &CommitDetail) -> Node<Msg> {
	let initials: String = detail
		.author
		.split_whitespace()
		.filter_map(|word| word.chars().next())
		.take(2)
		.flat_map(char::to_uppercase)
		.collect();
	let now = jiff::Timestamp::now().as_second();
	let when = stencil_time::ago(now, detail.time, stencil_time::Format::PROSE);
	ui::col()
		.key("commit-info")
		.gap("sm")
		.role("omp.app.git.commit-info")
		.child(
			ui::text(detail.subject.as_str())
				.key("subject")
				.wrap("word")
				.role("omp.app.git.subject"),
		)
		.children((!detail.body.is_empty()).then(|| {
			ui::text(detail.body.as_str())
				.key("message")
				.wrap("word")
				.prop("lines", 8)
				.role("omp.app.git.message")
		}))
		.child(
			ui::row()
				.key("author")
				.gap("sm")
				.align("center")
				.role("omp.app.git.author")
				.child(ui::text(initials).key("avatar").role("omp.app.git.avatar"))
				.child(
					ui::col()
						.key("who")
						.gap("none")
						.child(ui::text(detail.author.as_str()).key("name").truncate("end"))
						.child(
							ui::text(ui::span(format!("{} · {when}", short(&detail.id))).style("dim"))
								.key("when"),
						),
				),
		)
		.into()
}

/// A group of shortcuts: its title key and `(keys, what they do)` rows.
type Group = (&'static str, &'static [(&'static [&'static str], &'static str)]);

const SHORTCUTS: &[Group] = &[
	("git.help_move", &[
		(&["up", "down"], "git.key_move"),
		(&["left", "right"], "git.key_fold"),
		(&["tab", "enter"], "git.key_switch"),
		(&["]", "["], "git.key_file"),
		(&["alt+down", "alt+up"], "git.key_change"),
		(&["y"], "git.key_tab"),
		(&["m"], "git.key_ask"),
	]),
	("git.help_stage", &[
		(&["space"], "git.key_stage_row"),
		(&["s"], "git.key_stage"),
		(&["x"], "git.key_discard_hunk"),
		(&["delete"], "git.key_discard"),
		(&["z", "shift+z"], "git.key_undo"),
	]),
	("git.help_view", &[
		(&["v"], "git.key_view"),
		(&["1", "2", "3", "4"], "git.key_views"),
		(&["w"], "git.key_wrap"),
		(&["b"], "git.key_whitespace"),
		(&["t"], "git.key_tree"),
		(&["r"], "git.key_refresh"),
	]),
	("git.help_commit", &[
		(&["c"], "git.key_message"),
		(&["a"], "git.key_amend"),
		(&["ctrl+enter"], "git.key_commit"),
		(&["ctrl+shift+enter"], "git.key_commit_push"),
		(&["p", "shift+p"], "git.key_remote"),
		(&["f"], "git.key_fetch"),
		(&["q", "escape"], "git.key_close"),
	]),
];

/// The page's shortcuts, in omp's hotkeys sheet.
fn help() -> Node<Msg> {
	let groups = SHORTCUTS.iter().map(|(title, rows)| {
		let rows: Vec<_> = rows
			.iter()
			.enumerate()
			.map(|(at, (keys, does))| {
				let mut spans = Vec::new();
				for key in *keys {
					if !spans.is_empty() {
						spans.push(json!({"s": "dim", "t": " "}));
					}
					spans.push(json!({"s": "key", "t": key}));
				}
				json!({"id": at.to_string(), "cells": {"keys": spans, "does": tr!(does)}})
			})
			.collect();
		ui::section()
			.key(title.trim_start_matches("git."))
			.head(tr!(title).into_owned())
			.role("omp.hotkeys.group")
			.child(
				ui::node("table")
					.key("table")
					.role("omp.hotkeys.table")
					.prop(
						"cols",
						json!([
							{"id": "keys", "head": tr!("overlays_help.key"), "grow": 1},
							{"id": "does", "head": tr!("overlays_help.action"), "grow": 1},
						]),
					)
					.prop("rows", rows),
			)
	});
	ui::overlay()
		.key("help")
		.anchor(ui::Anchor::Center)
		.size("lg")
		.modal(true)
		.head(tr!("git.shortcuts").into_owned())
		.role("omp.overlay.hotkeys")
		.child(ui::col().key("body").gap("lg").children(groups))
		.into()
}
