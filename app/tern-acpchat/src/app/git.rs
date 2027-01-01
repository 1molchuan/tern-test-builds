//! `/git`: the changes of the chat's repository on a page over the chat, as
//! omp's: a file's diff beside the changed files, to read, stage and commit.
//!
//! The repository is a [`RepoSession`], as a Git block's is; what the page
//! adds is which row is selected and how the diff looks ([`view::git`]). It
//! reads the repository again every [`REFRESH`], so what the agent does
//! meanwhile shows. The chat goes on under it.

use std::{
	path::PathBuf,
	sync::Arc,
	time::{Duration, Instant},
};

use stencil_git::{
	ai::{self, AiReply, AiTask},
	model::{Change, DiffDoc, DiffRequest, RefVisibility},
	notes::{Level, Notes},
	ops::Op,
	repo::{AiState, OpenMode, Quiet, RepoSession},
};
use stencil_hash::HashSet;
use stencil_i18n::tr;
use tern_sdk::{Key, Surface, SurfaceOptions, View as Sheet, wire};

use super::{
	App, Ui,
	errand::{Ask, What},
};
use crate::{
	composer::Composer,
	history::History,
	store,
	view::git::{
		self as view, Act, Action, Field, Focus, Look, Tone, View,
		patch::{self, Patch},
		rows::{Area, File, Lists, Row},
	},
};

/// How often the repository is read again while the page is open.
const REFRESH: Duration = Duration::from_secs(2);

/// How long a line about something done stays.
const STATUS_STAY: Duration = Duration::from_secs(6);

/// Where the page's look is kept, in the chats' state directory.
const LOOK: &str = "git-page.json";

/// The change to go to once a file's diff is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Land {
	First,
	Last,
}

/// What a second press discards.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Doomed {
	/// The files of a row.
	Row(Row),
	/// A hunk of the file shown.
	Hunk(usize),
}

/// A line about what happened.
struct Status {
	tone:  Tone,
	text:  String,
	since: Instant,
}

/// The diff's text as last written.
struct Drawn {
	/// The diff it is of.
	doc:   Arc<DiffDoc>,
	/// It has the whole file.
	whole: bool,
	patch: Patch,
}

/// The Git page.
pub(super) struct GitPage {
	pub(super) repo:  RepoSession,
	notes:            Notes,
	/// The page's surface, once drawn.
	page:             Option<Surface>,
	/// The field holding the caret, as last sent.
	caret:            Option<String>,
	/// It changed since it was drawn.
	dirty:            bool,
	/// The agent waited on the user when it was drawn.
	waiting:          bool,
	/// The [`RepoSession::version`] the lists are of.
	seen:             u64,
	pub(super) lists: Lists,
	folded:           HashSet<Row>,
	/// The selected row.
	at:               Row,
	/// The file shown: the last one selected.
	pub(super) shown: Option<Row>,
	pub(super) focus: Focus,
	look:             Look,
	drawn:            Option<Drawn>,
	/// The change, or in the hunks view the hunk, last gone to.
	change:           Option<usize>,
	jumps:            u64,
	land:             Option<Land>,
	/// The hunk to bring into view with the next drawing.
	reveal:           Option<usize>,
	doomed:           Option<Doomed>,
	status:           Option<Status>,
	summary:          Composer,
	body:             Composer,
	/// The [`stencil_git::repo::Composer::stamp`] the fields are of.
	stamp:            u64,
	help:             bool,
	refreshed:        Instant,
}

impl GitPage {
	fn new(repo: RepoSession, look: Look) -> Self {
		let field = || Composer::new(History::default());
		let mut repo = repo;
		repo.set_whitespace(look.whitespace);
		Self {
			seen: 0,
			stamp: repo.composer.stamp,
			repo,
			notes: Notes::default(),
			page: None,
			caret: None,
			dirty: true,
			waiting: false,
			lists: Lists::default(),
			folded: HashSet::default(),
			at: Row::Head(Area::Unstaged),
			shown: None,
			focus: Focus::Changes,
			look,
			drawn: None,
			change: None,
			jumps: 0,
			land: None,
			reveal: None,
			doomed: None,
			status: None,
			summary: field(),
			body: field(),
			help: false,
			refreshed: Instant::now(),
		}
	}

	/// The file shown.
	fn file(&self) -> Option<&File> {
		self.lists.file(self.shown.as_ref()?)
	}

	/// The diff shown, once read.
	fn doc(&self) -> Option<&Arc<DiffDoc>> {
		self.repo.open.as_ref().and_then(|open| open.diff())
	}

	/// What it last said happened.
	#[cfg(test)]
	pub(super) fn said(&self) -> Option<&str> {
		self.status.as_ref().map(|status| status.text.as_str())
	}

	/// Has it drawn again.
	pub(super) const fn stale(&mut self) {
		self.dirty = true;
	}

	fn say(&mut self, tone: Tone, text: impl Into<String>) {
		self.status = Some(Status { tone, text: text.into(), since: Instant::now() });
		self.dirty = true;
	}

	/// Runs `op`; what it did is said once it is done.
	fn run(&mut self, op: Op) {
		self.doomed = None;
		self.repo.run(op, &mut self.notes);
	}

	/// Takes what the repository's worker did; the patch to have a message
	/// written for, when one was asked for.
	fn poll(&mut self) -> Option<String> {
		self.hand_over();
		let patches = self.repo.poll(&mut self.notes, Quiet::default());
		// The page has no field for a password.
		self.repo.refuse_auth_prompt(&mut self.notes);
		for note in self.notes.take_fresh() {
			let tone = match note.level {
				Level::Success => Tone::Success,
				Level::Info => Tone::Muted,
				Level::Error => Tone::Error,
			};
			let mut text = note.text;
			for line in note
				.sub
				.lines()
				.map(str::trim)
				.filter(|line| !line.is_empty())
			{
				text.push_str(" · ");
				text.push_str(line);
			}
			self.say(tone, text);
		}
		if self.seen != self.repo.version {
			self.settle();
		}
		patches.into_iter().last().map(|patch| patch.text)
	}

	/// Tells the repository what the commit form says: it fills an empty one in
	/// by itself (a merge's message, the last commit's to amend).
	fn hand_over(&mut self) {
		if self.repo.composer.summary != self.summary.text {
			self.repo.set_summary(&self.summary.text);
		}
		if self.repo.composer.body != self.body.text {
			self.repo.set_body(&self.body.text);
		}
	}

	/// Follows the repository: its lists, the row selected, the file shown
	/// and the commit form.
	fn settle(&mut self) {
		self.dirty = true;
		if self.stamp != self.repo.composer.stamp {
			self.stamp = self.repo.composer.stamp;
			self.summary.set(self.repo.composer.summary.clone(), None);
			self.body.set(self.repo.composer.body.clone(), None);
		}
		if self.repo.ready {
			let head = self.repo.snap.head.oid().map(|id| id.to_owned());
			let commit = self.repo.sel.commit().map(str::to_owned);
			if self.repo.snap.working.is_dirty() {
				if commit.is_some() {
					self.repo.select_wip();
				}
			} else if let Some(head) = head.filter(|head| commit.as_ref() != Some(head)) {
				self.repo.select_commit(&head, false, false);
			}
			self.relist();
			self.show();
		}
		self.draw_patch();
		self.seen = self.repo.version;
	}

	/// Takes the lists again, keeping a row that is gone near its place.
	fn relist(&mut self) {
		let was = self.lists.position(&self.at);
		self.lists = Lists::of(&self.repo, self.look.tree, &self.folded);
		if self.lists.position(&self.at).is_none()
			// Nothing was selected yet: the first file, not its head.
			|| self.shown.is_none() && matches!(self.at, Row::Head(_)) && self.focus == Focus::Changes
		{
			let near = self.lists.near(&self.at, was.unwrap_or(0));
			self.at = near.unwrap_or(Row::Head(Area::Unstaged));
		}
		if self.doomed.as_ref().is_some_and(
			|doomed| matches!(doomed, Doomed::Row(row) if self.lists.position(row).is_none()),
		) {
			self.doomed = None;
		}
	}

	/// Shows the file selected; a head or folder leaves the one shown, while
	/// it is still there.
	fn show(&mut self) {
		if matches!(self.at, Row::File(..)) {
			self.open(self.at.clone());
		} else if self.file().is_none() {
			self.shown = None;
			let next = self.lists.near(&self.at, 0);
			if let Some(next @ Row::File(..)) = next {
				self.open(next);
			}
		} else if let Some(shown) = self.shown.clone() {
			self.open(shown);
		}
		if self.shown.is_none() && self.repo.open.is_some() {
			self.repo.close_file();
		}
	}

	/// Shows the diff of file `row`.
	fn open(&mut self, row: Row) {
		let Some(file) = self.lists.file(&row) else {
			return;
		};
		let head = self.repo.snap.head.oid().map_or_default(|id| id.to_owned());
		let scope = file.area.scope(&head);
		let request = DiffRequest {
			path: file.path.clone(),
			old_path: file.old_path.clone(),
			scope,
			whitespace: self.repo.whitespace,
		};
		let same = self.repo.open.as_ref().is_some_and(|open| {
			open.request.path == request.path && open.request.scope == request.scope
		});
		if self.shown.as_ref() != Some(&row) {
			self.shown = Some(row);
			self.change = None;
			self.doomed = None;
			self.land.get_or_insert(Land::First);
		}
		if !same {
			self.repo.open_file(request, OpenMode::Diff);
		}
	}

	/// Writes the diff's text again when the diff or how it is shown changed.
	fn draw_patch(&mut self) {
		let Some(doc) = self.doc().cloned() else {
			self.drawn = None;
			return;
		};
		let file = self.look.view == View::File;
		let fresh = self
			.drawn
			.as_ref()
			.is_none_or(|drawn| !Arc::ptr_eq(&drawn.doc, &doc));
		if fresh && file && !doc.binary && doc.assets.is_none() {
			self.repo.load_whole_file();
		}
		let whole = self
			.repo
			.open
			.as_ref()
			.filter(|_| file)
			.and_then(|open| open.whole.as_ref()?.as_ref().ok());
		let read = whole.is_some();
		if fresh || self.drawn.as_ref().is_some_and(|drawn| drawn.whole != read) {
			let patch = match whole {
				Some(whole) => patch::whole(&doc, &whole.text.to_string()),
				None => patch::hunks(&doc),
			};
			self.drawn = Some(Drawn { doc, whole: read, patch });
		}
		// The whole file is still being read: its changes are elsewhere.
		let failed = || {
			let open = self.repo.open.as_ref();
			open.is_some_and(|open| matches!(open.whole, Some(Err(_))))
		};
		if (!file || read || failed())
			&& let Some(land) = self.land.take()
		{
			let last = self.stops().checked_sub(1);
			match land {
				Land::Last => self.go(last),
				Land::First if file => self.go(last.map(|_| 0)),
				Land::First => {},
			}
		}
		let stops = self.stops();
		self.change = self.change.filter(|&change| change < stops);
	}

	/// How many changes, or hunks in their view, there are to go to.
	fn stops(&self) -> usize {
		if self.look.view == View::Hunks {
			self
				.doc()
				.map_or(0, |doc| doc.hunks.len().min(view::HUNKS_MAX))
		} else {
			self.drawn.as_ref().map_or(0, |drawn| drawn.patch.changes)
		}
	}

	/// Goes to change (or hunk) `to`.
	fn go(&mut self, to: Option<usize>) {
		let Some(to) = to else {
			return;
		};
		self.change = Some(to);
		self.jumps += 1;
		if self.look.view == View::Hunks {
			self.reveal = Some(to);
		}
		self.dirty = true;
	}

	/// The change after or before the last one gone to, on into the next
	/// file.
	fn step(&mut self, forward: bool) {
		let stops = self.stops();
		let to = match (self.change, forward) {
			(None, true) => Some(0),
			(None, false) => None,
			(Some(at), true) => Some(at + 1),
			(Some(at), false) => at.checked_sub(1),
		};
		if let Some(to) = to.filter(|&to| to < stops) {
			return self.go(Some(to));
		}
		self.step_file(forward, if forward { Land::First } else { Land::Last });
	}

	/// The next or previous file, folded away or not.
	fn step_file(&mut self, forward: bool, land: Land) {
		let from = self.shown.as_ref().unwrap_or(&self.at);
		let Some(next) = self.lists.next_file(from, forward) else {
			return;
		};
		if self.lists.position(&next).is_none() {
			self.folded.retain(|folded| {
				!matches!((folded, &next), (Row::Head(area), next) if *area == next.area())
					&& !matches!((folded, &next), (Row::Folder(area, folder), Row::File(of, path))
						if area == of && path.starts_with(&format!("{folder}/")))
			});
		}
		self.land = Some(land);
		self.select(next);
	}

	/// Selects `row`, showing its file.
	fn select(&mut self, row: Row) {
		self.at = row;
		self.doomed = None;
		self.settle();
	}

	/// Folds or unfolds `row`.
	fn fold(&mut self, row: Row) {
		if !self.folded.remove(&row) {
			self.folded.insert(row.clone());
		}
		self.select(row);
	}

	/// The row with key `key`.
	fn row(&self, key: &str) -> Option<Row> {
		let found = self.lists.rows.iter().find(|shown| shown.row.key() == key);
		found.map(|shown| shown.row.clone())
	}

	/// Moves the selection by `by` rows.
	fn walk(&mut self, by: isize) {
		let at = self.lists.position(&self.at).unwrap_or(0);
		let to = at
			.saturating_add_signed(by)
			.min(self.lists.rows.len().saturating_sub(1));
		if let Some(shown) = self.lists.rows.get(to) {
			self.select(shown.row.clone());
		}
	}

	/// Stages the files of `row`, or takes them out of the index.
	fn stage(&mut self, row: &Row) {
		let files = self.lists.under(row);
		if files.is_empty() {
			return;
		}
		let paths = files.iter().map(|file| file.path.clone());
		let op = match row {
			Row::Head(Area::Unstaged) => Op::StageAll,
			Row::Head(Area::Staged) => Op::UnstageAll,
			_ if row.area() == Area::Unstaged => Op::Stage(paths.collect()),
			_ if row.area() == Area::Staged => {
				// A rename leaves the index with both of its paths.
				let old = files.iter().filter_map(|file| file.old_path.clone());
				Op::Unstage(paths.chain(old).collect())
			},
			_ => return,
		};
		self.run(op);
	}

	/// Stages or unstages hunk `at` of the file shown.
	fn stage_hunk(&mut self, at: usize) {
		let Some((file, doc)) = self.file().zip(self.doc()).filter(|(_, doc)| doc.patchable) else {
			return;
		};
		let (path, lines) = (file.path.clone(), patch::lines(doc, at));
		if lines.is_empty() {
			return;
		}
		match file.area {
			Area::Unstaged => self.run(Op::StageLines { path, lines }),
			Area::Staged => self.run(Op::UnstageLines { path, lines }),
			Area::Commit => {},
		}
	}

	/// Discards `what` when asked a second time, else asks for that.
	fn discard(&mut self, what: Doomed) {
		let area = match &what {
			Doomed::Row(row) => Some(row.area()),
			Doomed::Hunk(_) => self.file().map(|file| file.area),
		};
		match area {
			Some(Area::Unstaged) => {},
			Some(Area::Staged) => return self.say(Tone::Muted, tr!("git.unstage_to_discard")),
			_ => return,
		}
		let sure = self.doomed.as_ref() == Some(&what);
		match &what {
			Doomed::Row(row) => {
				let files = self.lists.under(row);
				let paths: Vec<String> = files.iter().map(|file| file.path.clone()).collect();
				let conflict = files.iter().any(|file| file.change == Change::Conflicted);
				if paths.is_empty() {
					return;
				}
				if conflict {
					return self.say(Tone::Muted, tr!("git.resolve_first"));
				}
				if sure {
					return self.run(Op::Discard(paths));
				}
				let text = match paths.as_slice() {
					[path] => tr!("git.discard_file_again", path = path.as_str()),
					paths => tr!("git.discard_files_again", count = paths.len()),
				};
				self.say(Tone::Warning, text);
			},
			Doomed::Hunk(at) => {
				let found = self.file().zip(self.doc()).filter(|(_, doc)| doc.patchable);
				let Some((file, doc)) = found else {
					return;
				};
				let (path, lines) = (file.path.clone(), patch::lines(doc, *at));
				if lines.is_empty() {
					return;
				}
				if sure {
					return self.run(Op::DiscardLines { path, lines });
				}
				self.say(Tone::Warning, tr!("git.discard_hunk_again"));
			},
		}
		self.doomed = Some(what);
	}

	/// The hunk keys act on: the current one, in the hunks view.
	fn hunk(&self) -> Option<usize> {
		(self.look.view == View::Hunks && self.stops() > 0).then(|| self.change.unwrap_or(0))
	}

	/// Shows diffs as `view`.
	fn set_view(&mut self, view: View) {
		if self.look.view == view {
			return;
		}
		self.look.view = view;
		self.change = None;
		self.doomed = None;
		self.drawn = None;
		self.land = Some(Land::First);
		self.draw_patch();
	}

	pub(super) const fn field(&mut self, field: Field) -> &mut Composer {
		match field {
			Field::Summary => &mut self.summary,
			Field::Body => &mut self.body,
		}
	}

	/// Commits what the form says.
	fn commit(&mut self) {
		self.hand_over();
		if self.repo.can_commit() {
			self.focus = Focus::Changes;
			self.repo.commit(false, &mut self.notes);
		} else {
			self.say(Tone::Muted, tr!("git.stage_first"));
		}
	}

	/// Draws the page; `false` once Tern closed it.
	fn draw(&mut self, ui: &mut Ui, title: &str, blocks: bool, writing: bool) -> bool {
		let page = match self.page {
			Some(page) if ui.tern.is_open(page) => page,
			Some(_) => return false,
			None => {
				let options = SurfaceOptions::screen()
					.role("omp.session")
					.title(title)
					.keep(false);
				match ui.tern.open(options) {
					Ok(page) => *self.page.insert(page),
					Err(err) => {
						tracing::warn!(%err, "opening the Git page failed");
						return false;
					},
				}
			},
		};
		self.dirty = false;
		let caps = ui.tern.caps();
		let shown = view::Page {
			narrow: caps.cols < view::NARROW,
			media: caps.has_kind("media"),
			blocks,
			waiting: self.waiting,
			repo: &self.repo,
			lists: &self.lists,
			at: &self.at,
			file: self.file(),
			focus: self.focus,
			look: self.look,
			patch: self.drawn.as_ref().map(|drawn| &drawn.patch),
			change: self.change,
			jumps: self.jumps,
			status: self
				.status
				.as_ref()
				.map(|status| (status.tone, status.text.as_str())),
			doomed: match self.doomed {
				Some(Doomed::Hunk(at)) => Some(at),
				_ => None,
			},
			summary: &self.summary,
			body: &self.body,
			writing,
			help: self.help,
		};
		let sheet = Sheet::new().main(vec![shown.main()]).layer(shown.layer());
		if let Err(err) = ui.tern.render(page, sheet) {
			tracing::warn!(%err, "drawing the Git page failed");
			return true;
		}
		if let Some(at) = self.reveal.take() {
			let id = view::hunk_id(at);
			if let Err(err) = ui.tern.reveal(page, &id, wire::RevealAt::Start) {
				tracing::warn!(%err, "showing a hunk failed");
			}
		}
		let caret = match self.focus {
			Focus::Field(field) if !self.help => Some(view::field_id(field)),
			_ => None,
		};
		if caret != self.caret {
			if let Err(err) = ui.tern.focus(page, caret.as_deref()) {
				tracing::warn!(%err, "moving the caret failed");
			}
			self.caret = caret;
		}
		true
	}

	/// Scrolls the diff.
	fn scroll(&self, ui: &mut Ui, by: wire::ScrollBy) {
		let Some((page, file)) = self.page.zip(self.file()) else {
			return;
		};
		let id = view::scroller(file, self.look.view);
		if let Err(err) = ui.tern.scroll(page, &id, by) {
			tracing::warn!(%err, "scrolling the diff failed");
		}
	}
}

impl App {
	/// `/git [FOLDER]`: the page on the repository holding `folder`, the
	/// chat's own without one.
	pub(super) fn open_git(&mut self, ui: &mut Ui, folder: &str) {
		let dir = if folder.is_empty() {
			self.launch.cwd.clone()
		} else {
			match self.folder(folder) {
				Some(dir) => dir,
				None => return self.no_folder("/git", folder),
			}
		};
		if !dir.ancestors().any(|dir| dir.join(".git").exists()) {
			let path = dir.display().to_string();
			self.hint(tr!("app_commands.no_repository", path = path));
			return;
		}
		let config = self.launch.git.clone();
		let root = match stencil_git::discover(&dir, &config) {
			Ok(root) => root,
			Err(why) => return self.hint(why),
		};
		self.close_git(ui);
		let repo = RepoSession::open(root, config, None, &self.tsp.waker, RefVisibility::default());
		let look = store::read(&self.look_file());
		self.screen.git = Some(Box::new(GitPage::new(repo, look)));
		self.screen.dirty = true;
	}

	fn look_file(&self) -> PathBuf {
		self.launch.state_dir.join(LOOK)
	}

	/// Changes how the page looks, for the next one too.
	fn relook(&mut self, change: impl FnOnce(&mut GitPage)) {
		let Some(page) = &mut self.screen.git else {
			return;
		};
		change(page);
		page.dirty = true;
		let look = page.look;
		let saved = store::update(&self.look_file(), |saved: &mut Look| {
			*saved = look;
			true
		});
		if let Err(err) = saved {
			tracing::warn!(%err, "saving the Git page's look failed");
		}
	}

	/// Closes the page.
	pub(super) fn close_git(&mut self, ui: &mut Ui) {
		let Some(page) = self.screen.git.take() else {
			return;
		};
		// The message being written has nowhere to go.
		self.errand_drop(What::Commit);
		if let Some(page) = page.page.filter(|&page| ui.tern.is_open(page))
			&& let Err(err) = ui.tern.close_surface(page, false)
		{
			tracing::warn!(%err, "closing the Git page failed");
		}
		// The caret goes back to the composer.
		ui.focus = None;
		self.screen.dirty = true;
	}

	/// Takes what the page's repository did since.
	pub(super) fn poll_git(&mut self) {
		let waiting = self.requests.blocker().is_some();
		let Some(page) = &mut self.screen.git else {
			return;
		};
		let patch = page.poll();
		if std::mem::replace(&mut page.waiting, waiting) != waiting {
			page.dirty = true;
		}
		if page.dirty {
			self.screen.dirty = true;
		}
		if let Some(patch) = patch {
			self.write_message(patch);
		}
	}

	/// A second passed: reads the repository again when it is due, and takes
	/// down a line that was up long enough.
	pub(super) fn tick_git(&mut self) {
		let Some(page) = &mut self.screen.git else {
			return;
		};
		let now = Instant::now();
		if now.duration_since(page.refreshed) >= REFRESH && page.repo.poll_due(now) {
			page.refreshed = now;
			page.repo.refresh();
		}
		let stale = |status: &mut Status| {
			status.tone != Tone::Error && now.duration_since(status.since) >= STATUS_STAY
		};
		if page.status.take_if(stale).is_some() {
			page.doomed = None;
			page.dirty = true;
			self.screen.dirty = true;
		}
	}

	/// Draws the page over the chat, when it changed.
	pub(super) fn draw_git(&mut self, ui: &mut Ui) {
		let blocks = self.launch.open_git.is_some();
		let writing = self.writes_message();
		let Some(page) = self.screen.git.as_mut().filter(|page| page.dirty) else {
			return;
		};
		if !page.draw(ui, &self.launch.agent.name, blocks, writing) {
			self.close_git(ui);
		}
	}

	/// Has the agent write a message for the staged changes `patch`, in a
	/// session of its own.
	fn write_message(&mut self, patch: String) {
		let task = AiTask::Compose { patch };
		let (system, question) = ai::prompt_with(&task, &self.launch.git_prompts);
		let asked = self.errand(What::Commit, Ask {
			// Not every agent takes instructions of the chat's.
			question: format!("{}{system}\n\n{question}", crate::model::OURS),
			system:   system.into(),
			model:    Vec::new(),
			capped:   false,
		});
		if !asked {
			let why = tr!("git.no_agent", agent = self.name());
			self.message_failed(&why);
		}
	}

	/// Whether a message is being written.
	fn writes_message(&self) -> bool {
		self
			.screen
			.git
			.as_ref()
			.is_some_and(|page| matches!(&page.repo.ai, Some(ai) if ai.state == AiState::Loading))
	}

	/// The agent answered with a commit message.
	pub(super) fn message_written(&mut self, answer: &str) {
		let task = AiTask::Compose { patch: String::new() };
		match ai::parse_reply(&task, answer) {
			Ok(AiReply::Message { summary, body }) => {
				if let Some(page) = &mut self.screen.git {
					page.repo.ai_result(AiState::Message { summary, body });
					page.settle();
					page.focus = Focus::Field(Field::Summary);
					self.screen.dirty = true;
				}
			},
			Ok(AiReply::Explanation(_) | AiReply::ConflictResolutions(_)) => {},
			Err(why) => self.message_failed(&why.to_string()),
		}
	}

	/// No message comes, for `why`.
	pub(super) fn message_failed(&mut self, why: &str) {
		if let Some(page) = &mut self.screen.git {
			page.repo.dismiss_ai();
			page.say(Tone::Error, tr!("git.no_message", error = why));
			self.screen.dirty = true;
		}
	}

	/// Commits, or has the message written while there is none.
	fn submit_git(&mut self) {
		let writing = self.writes_message();
		let Some(page) = self.screen.git.as_mut().filter(|_| !writing) else {
			return;
		};
		if page.summary.text.trim().is_empty() {
			page.repo.ask_ai_compose(&mut page.notes);
			page.dirty = true;
		} else {
			page.commit();
		}
	}

	/// Text pasted while the page is open.
	pub(super) fn paste_git(&mut self, text: &str) {
		if let Some(page) = &mut self.screen.git
			&& let Focus::Field(field) = page.focus
		{
			let text = if field == Field::Summary {
				text.split_whitespace().collect::<Vec<_>>().join(" ")
			} else {
				text.to_owned()
			};
			let composer = page.field(field);
			let at = composer.cursor;
			composer.splice(at, at, &text);
			page.dirty = true;
		}
	}

	/// What a node of the page reported.
	pub(super) fn git_action(&mut self, ui: &mut Ui, action: Action) {
		let Some(page) = &mut self.screen.git else {
			return;
		};
		page.dirty = true;
		match action {
			Action::Act(act) => self.git_act(ui, act),
			Action::Pick(key) => {
				page.focus = Focus::Changes;
				if let Some(row) = page.row(&key) {
					page.select(row);
				}
			},
			Action::Open(key) => match page.row(&key) {
				Some(row @ Row::File(..)) => {
					page.select(row);
					page.focus = Focus::Diff;
				},
				Some(row) => page.fold(row),
				None => {},
			},
			Action::View(id) => {
				if let Some(view) = View::of(&id) {
					self.relook(|page| page.set_view(view));
				}
			},
			Action::Style(id) => self.relook(|page| {
				page.look.tree = id == "tree";
				page.settle();
			}),
			Action::Focus(field) => page.focus = Focus::Field(field),
			Action::Edit(field, edit) => page.field(field).edit(&edit),
			Action::Undo(field) => page.field(field).undo(),
		}
	}

	/// Does what a button or key asks for.
	fn git_act(&mut self, ui: &mut Ui, act: Act) {
		let Some(page) = &mut self.screen.git else {
			return;
		};
		page.dirty = true;
		match act {
			Act::Previous => page.step(false),
			Act::Next => page.step(true),
			Act::Whitespace => self.relook(|page| {
				page.look.whitespace = page.look.whitespace.next();
				page.repo.set_whitespace(page.look.whitespace);
				page.say(Tone::Muted, page.look.whitespace.label());
			}),
			Act::Wrap => self.relook(|page| page.look.wrap = !page.look.wrap),
			Act::StageFile => {
				if let Some(row) = page.shown.clone() {
					page.stage(&row);
				}
			},
			Act::Help => page.help = !page.help,
			Act::Block => {
				let root = page.repo.root.clone();
				self.open_git_block(ui, root);
			},
			Act::Close => self.close_git(ui),
			Act::Fold(area) => page.fold(Row::Head(area)),
			Act::StageAll => page.stage(&Row::Head(Area::Unstaged)),
			Act::UnstageAll => page.stage(&Row::Head(Area::Staged)),
			Act::Hunk(at) => {
				page.focus = Focus::Diff;
				page.change = Some(at);
				page.stage_hunk(at);
			},
			Act::Discard(at) => {
				page.focus = Focus::Diff;
				page.change = Some(at);
				page.discard(Doomed::Hunk(at));
			},
			Act::Amend => {
				page.hand_over();
				page.repo.toggle_amend();
				page.settle();
			},
			Act::Commit => self.submit_git(),
		}
	}

	/// Opens `root` in Tern's Git block, in place of the page.
	fn open_git_block(&mut self, ui: &mut Ui, root: PathBuf) {
		if let Some(open) = self.launch.open_git.clone() {
			self.close_git(ui);
			self.open_path(open, root, "app_commands.no_git_view");
		}
	}

	/// A key while the page is open.
	pub(super) fn git_key(&mut self, ui: &mut Ui, key: &Key) {
		let Some(page) = &mut self.screen.git else {
			return;
		};
		page.dirty = true;
		if key.is("ctrl+c") {
			return self.close_git(ui);
		}
		if page.help {
			if key.is("escape") || key.is("q") || key.is("enter") || key.typed() == Some("?") {
				page.help = false;
			}
			return;
		}
		if key.is("ctrl+enter") || key.is("meta+enter") {
			return self.submit_git();
		}
		if let Focus::Field(field) = page.focus {
			return self.git_field_key(field, key);
		}
		let act = match key.name.as_str() {
			_ if key.is("alt+down") => Act::Next,
			_ if key.is("alt+up") => Act::Previous,
			"tab" => {
				page.focus = if page.focus == Focus::Diff {
					Focus::Changes
				} else {
					Focus::Diff
				};
				return;
			},
			_ if key.is("escape") || key.is("q") => Act::Close,
			_ => match key.typed() {
				Some("]") => return page.step_file(true, Land::First),
				Some("[") => return page.step_file(false, Land::First),
				Some("?") => Act::Help,
				Some("b") => Act::Whitespace,
				Some("w") => Act::Wrap,
				Some("o") => Act::Block,
				Some("a") => Act::Amend,
				Some("c") => {
					// A clean tree has no form, unless to amend.
					if page.repo.snap.working.is_dirty() {
						page.focus = Focus::Field(Field::Summary);
					}
					return;
				},
				Some("v") => return self.relook(|page| page.set_view(page.look.view.next())),
				Some("t") => {
					return self.relook(|page| {
						page.look.tree = !page.look.tree;
						page.settle();
					});
				},
				Some("r") => {
					page.refreshed = Instant::now();
					return page.repo.refresh();
				},
				Some(digit @ ("1" | "2" | "3" | "4")) => {
					let at = usize::from(digit.as_bytes()[0] - b'1');
					return self.relook(|page| page.set_view(View::ALL[at]));
				},
				_ if page.focus == Focus::Diff => return page.diff_key(ui, key),
				_ => return page.changes_key(key),
			},
		};
		self.git_act(ui, act);
	}

	/// A key in `field` of the commit form.
	fn git_field_key(&mut self, field: Field, key: &Key) {
		let Some(page) = &mut self.screen.git else {
			return;
		};
		if key.is("escape") {
			page.focus = Focus::Changes;
		} else if key.is("tab") || key.is("shift+tab") {
			page.focus = match field {
				Field::Summary => Focus::Field(Field::Body),
				Field::Body => Focus::Field(Field::Summary),
			};
		} else if key.name == "paste" {
			let text = key.text.clone().unwrap_or_default();
			self.paste_git(&text);
		} else if key.name == "enter" {
			match field {
				Field::Summary => self.submit_git(),
				Field::Body => page.body.insert("\n"),
			}
		} else {
			page.field(field).key(key);
		}
	}
}

impl GitPage {
	/// A key while the changes hold them.
	fn changes_key(&mut self, key: &Key) {
		let row = self.at.clone();
		match key.name.as_str() {
			"up" | "k" => self.walk(-1),
			"down" | "j" => self.walk(1),
			"pageup" => self.walk(-10),
			"pagedown" => self.walk(10),
			"home" => self.walk(isize::MIN),
			"end" => self.walk(isize::MAX),
			"left" | "h" => {
				if matches!(row, Row::File(..)) || self.folded.contains(&row) {
					self.leave(&row);
				} else {
					self.fold(row);
				}
			},
			"right" | "l" if self.folded.contains(&row) => self.fold(row),
			"right" | "l" => self.walk(1),
			"enter" if matches!(row, Row::File(..)) => self.focus = Focus::Diff,
			"enter" => self.fold(row),
			"space" | "s" | "u" => self.stage(&row),
			"delete" | "backspace" => self.discard(Doomed::Row(row)),
			_ => {},
		}
	}

	/// Selects what `row` is in.
	fn leave(&mut self, row: &Row) {
		let Some(at) = self.lists.position(row) else {
			return;
		};
		let depth = self.lists.rows[at].depth;
		let outer = self.lists.rows[..at].iter().rfind(|shown| match shown.row {
			Row::Head(_) => true,
			Row::Folder(..) => shown.depth < depth,
			Row::File(..) => false,
		});
		if let Some(outer) = outer {
			self.select(outer.row.clone());
		}
	}

	/// A key while the diff holds them.
	fn diff_key(&mut self, ui: &mut Ui, key: &Key) {
		let by = match key.name.as_str() {
			"up" | "k" => wire::ScrollBy::LineUp,
			"down" | "j" => wire::ScrollBy::LineDown,
			"pageup" => wire::ScrollBy::PageUp,
			"pagedown" => wire::ScrollBy::PageDown,
			"home" => wire::ScrollBy::Start,
			"end" => wire::ScrollBy::End,
			"g" if key.shift || key.typed() == Some("G") => wire::ScrollBy::End,
			"g" => wire::ScrollBy::Start,
			"enter" => return self.step(true),
			"space" | "s" | "u" => {
				match (self.hunk(), self.shown.clone()) {
					(Some(at), _) => self.stage_hunk(at),
					(None, Some(row)) => self.stage(&row),
					(None, None) => {},
				}
				return;
			},
			"x" => {
				match self.hunk() {
					Some(at) => self.discard(Doomed::Hunk(at)),
					None => self.say(Tone::Muted, tr!("git.hunks_to_discard")),
				}
				return;
			},
			"delete" | "backspace" => {
				if let Some(row) = self.shown.clone() {
					self.discard(Doomed::Row(row));
				}
				return;
			},
			_ => return,
		};
		self.scroll(ui, by);
	}
}
