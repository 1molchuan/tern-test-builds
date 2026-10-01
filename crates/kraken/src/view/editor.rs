//! Kraken's file views on `stencil-editor`: the diff surface's whole file
//! and Edit.
//!
//! **Whole file.** File mode shows the revision's text in one read-only
//! [`FileView`] (block [`BLOCK`], its toolbar hidden: the surface's header
//! is its chrome), a painted code view over a rope the worker decoded from
//! the blob. Its changes show against the scope's old side through the
//! code view's own git machinery ([`FileBases`] as `code::git::Bases`):
//! tinted lines, word marks, the deleted lines inline, the gutter lane and
//! the hover bar (Stage on worktree files). Find is the code view's (⌘F);
//! the header's change navigation, ⌥↑ / ⌥↓ and the minimap step and scrub
//! through its hunks, rolling into the adjacent file at either end.
//!
//! **Edit.** Worktree files open editable in the same view ([`start`]:
//! the header's Edit, `E`, the file menu, the palette): the document is
//! read from disk on a `kraken-io` thread and saved there with `std::fs`
//! (no hub): encoded as it was stored, written to a sibling temporary file
//! and renamed over, refused when the disk changed since it was read. The
//! header shows the unsaved dot, Revert (one undoable edit back to the
//! saved text), Save (⌘S) and Done. The disk is watched on each status
//! poll ([`DISK_CHECK_MS`]): a clean buffer follows it, an edited one gets
//! the conflict bar (Compare, Keep mine, Use disk version), a deleted file
//! the deleted bar. Leaving with unsaved changes — another file or mode,
//! Done, Esc, ⌘Q — asks Save / Don't Save / Cancel (Cancel returns to the
//! file with its buffer).
//!
//! The editor crate stays host-agnostic: Kraken is its [`EditorHost`] and
//! owns the documents, the I/O and the prompts.

use std::{
	path::{Path, PathBuf},
	rc::Rc,
	sync::Arc,
	time::SystemTime,
};

use parking_lot::Mutex;
use serde_json::{Value, json};
use stencil_editor::{
	Bar, ContextCommand, DocMut, Document, EditorHost, EditorMut, FileAction, FileMeta, FileView,
	ImageMut, Kind, MenuContext, Mode, Position, Prefs, SaveFailed, SaveRequest, Status, Waker,
	code::git::{self, Bases},
	context_command,
};
use stencil_icons::Icon;
use stencil_kit::{MenuHandle, MenuItem};
use stencil_platform::{DialogId, DialogResult, MessageBox, MessageKind};
use stencil_textbuf::{ChangeSet, EditKind, Rope, Transaction, encoding};
use stencil_ui::{Key, KeyPress, NodeId};

use super::{Kraken, diff, menus};
use crate::{
	git::{
		Encoding,
		model::{Change, FileBases, FileDoc, Rev},
		ops::Op,
	},
	session::{notes::Level, repo::OpenMode},
	settings::{EDITOR_FONT_MAX, EDITOR_FONT_MIN},
};

/// The id of the diff surface's file block (other ids are not Kraken's
/// text views).
pub const BLOCK: u64 = 1;

/// How often an edited file's disk stamp is checked, at most (ms; on the
/// wakes of the status poll).
const DISK_CHECK_MS: f64 = 1_000.0;

/// A save running longer than this shows as saving (ms).
const SAVING_MS: f64 = 250.0;

/// Row height per px of font: the diff rows' (`body.rs`: `font * 5 / 3`).
const LINE_HEIGHT: f32 = 5.0 / 3.0;

/// A file on disk as a save or a read left it: modified time and size.
type Stamp = (SystemTime, u64);

/// What the block shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Shows {
	/// Nothing (another mode, or not mounted).
	#[default]
	None,
	/// The read-only whole file.
	File,
	/// The edited file.
	Edit,
}

/// The file views and their I/O (see the module docs).
#[derive(Default)]
pub struct Editors {
	/// The block, mounted into the diff surface on first use.
	view:         Option<FileView>,
	/// What it shows.
	shows:        Shows,
	/// The read-only document and the [`FileDoc`] it was made from.
	file:         Option<(Rc<FileDoc>, Document)>,
	/// The edit session.
	edit:         Option<Edit>,
	/// Results of the I/O threads, drained by [`poll`].
	inbox:        Arc<Mutex<Vec<Io>>>,
	/// The open Save / Don't Save / Cancel prompt and what follows it.
	prompt:       Option<(DialogId, Then)>,
	/// What follows the running save (the prompt's Save).
	prompt_after: Option<Then>,
	/// The context menu's Paste waits for the clipboard ([`paste`]).
	pub paste:    bool,
	/// The read-only hint was shown for this file.
	told:         Option<String>,
	/// When the disk was last checked (ms).
	checked:      f64,
	/// What the minimap and the column header last showed.
	marks:        Option<Marks>,
}

/// The edited worktree file.
struct Edit {
	/// Repository-relative path.
	path:        String,
	/// Absolute path.
	abs:         PathBuf,
	/// The document (`None` while it loads).
	doc:         Option<Document>,
	/// The load failed: why.
	failed:      Option<String>,
	/// The text as last read from or written to disk.
	saved:       Rope,
	/// The document version `saved` matches.
	saved_at:    u64,
	/// The disk stamp the buffer is based on (`None`: the file is missing).
	stamp:       Option<Stamp>,
	/// The disk stamp last seen by a check.
	seen:        Option<Stamp>,
	/// The buffer differs from `saved`.
	dirty:       bool,
	/// A save is running: since when (ms).
	saving:      Option<f64>,
	/// The last save failed.
	save_failed: Option<SaveFailed>,
	/// The bar under the toolbar.
	bar:         Bar,
	/// The disk's text when it changed under an edited buffer.
	disk:        Option<Rope>,
	/// Keep mine: the next save overwrites whatever the disk holds.
	over:        bool,
	/// A disk read is running.
	reading:     bool,
	/// The session left the file; the edit waits for the prompt's answer.
	parked:      bool,
	/// The [`FileDoc`] whose bases the view shows.
	bases:       Option<Rc<FileDoc>>,
}

impl Edit {
	/// Recomputes `dirty`; true when it changed.
	fn recheck(&mut self) -> bool {
		let Some(doc) = &self.doc else {
			return false;
		};
		let dirty = doc.version != self.saved_at
			&& (doc.text.len() != self.saved.len() || doc.text != self.saved);
		std::mem::replace(&mut self.dirty, dirty) != dirty
	}

	/// The file's name.
	fn name(&self) -> &str {
		self.path.rsplit('/').next().unwrap_or(&self.path)
	}
}

/// What follows a prompt's Save or Don't Save.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Then {
	/// The session left the file: drop the edit.
	Leave,
	/// Quit the app.
	Quit,
}

/// A decoded file read from disk.
struct Disk {
	/// The text.
	text:   Rope,
	/// How it is stored.
	stored: encoding::Meta,
	/// Bytes were replaced.
	lossy:  bool,
	/// Its stamp.
	stamp:  Stamp,
}

/// Why a save did not write.
enum SaveError {
	/// The disk changed since the buffer was read.
	Conflict,
	/// The write failed.
	Failed(SaveFailed),
}

/// A result of the I/O threads.
enum Io {
	/// An edit's first read.
	Loaded {
		/// The file.
		abs:    PathBuf,
		/// The text, or why not.
		result: Result<Disk, String>,
	},
	/// A re-read after the disk stamp changed (`None`: deleted).
	Read {
		/// The file.
		abs:    PathBuf,
		/// The text, or why not.
		result: Result<Option<Disk>, String>,
	},
	/// A save finished.
	Saved {
		/// The file.
		abs:     PathBuf,
		/// The document version written.
		version: u64,
		/// The text written.
		text:    Rope,
		/// The new stamp, or why not.
		result:  Result<Stamp, SaveError>,
	},
}

/// What the column header and the minimap last showed.
#[derive(Clone, Debug, PartialEq)]
struct Marks {
	/// Lines.
	lines: usize,
	/// Lines as people count them (a final line break ends the last line).
	label: usize,
	/// Hunks as `(first line, lines, kind)`.
	hunks: Vec<(usize, usize, git::Kind)>,
	/// The hunk at the caret.
	cur:   Option<usize>,
	/// The caret's line.
	line:  usize,
	/// The viewport as fractions of the content (top, height).
	view:  (f32, f32),
}

// ----------------------------------------------------------------- showing

/// Shows `file` (File mode): the edit when the session edits it, else the
/// read-only text. Mounts the block on first use.
pub fn show_file(app: &mut Kraken, file: &Rc<FileDoc>) {
	let parent = diff::view_node(app);
	let editing = app
		.session
		.repo()
		.and_then(|r| r.open.as_ref())
		.is_some_and(|o| {
			o.edit
				&& o.mode == OpenMode::File
				&& o.request.path == file.path
				&& file.rev == Rev::Worktree
		});
	let waker = waker(app);
	let prefs = prefs(app);
	{
		let Kraken { ui, editor, .. } = app;
		let view = editor.view.get_or_insert_with(|| {
			FileView::mount(ui, parent, BLOCK, Kind::Code, Mode::Text, false, waker.clone())
		});
		ui.remove_class(view.root(), "kd-off");
	}
	// The edit once its text arrived; until then the read-only text (the
	// same bytes) stands in.
	let edit_ready = editing
		&& app
			.editor
			.edit
			.as_ref()
			.is_some_and(|x| x.path == file.path && x.doc.is_some());
	let target = if edit_ready { Shows::Edit } else { Shows::File };
	let fresh = target == Shows::File
		&& app
			.editor
			.file
			.as_ref()
			.is_none_or(|(f, _)| !Rc::ptr_eq(f, file));
	let mut rebase = false;
	if fresh {
		let mut meta =
			FileMeta::new(file.path.clone(), Kind::Code, file.size, file.stored, file.lossy);
		meta.read_only = Some(read_only_reason(&file.rev));
		if let Some(indent) = encoding::Indent::detect(&file.text) {
			meta.indent = indent;
		}
		let same_path = app
			.editor
			.file
			.as_ref()
			.is_some_and(|(f, _)| f.path == file.path);
		// A reload of the same file keeps its place.
		let keep = if same_path && app.editor.shows == Shows::File {
			position(app)
		} else {
			None
		};
		app.editor.file = Some((Rc::clone(file), Document::new(file.text.clone(), meta, &waker)));
		switch(app, Shows::File, keep);
		rebase = true;
	} else if app.editor.shows != target {
		let keep = position(app);
		switch(app, target, keep);
		rebase = true;
	}
	if target == Shows::Edit
		&& app
			.editor
			.edit
			.as_ref()
			.and_then(|x| x.bases.as_ref())
			.is_none_or(|b| !Rc::ptr_eq(b, file))
	{
		rebase = true;
	}
	if rebase {
		let stage = file.rev == Rev::Worktree && tracked(app, &file.path);
		let Kraken { ui, editor, .. } = app;
		if let Some(edit) = editor.edit.as_mut().filter(|_| target == Shows::Edit) {
			edit.bases = Some(Rc::clone(file));
		}
		if let Some(view) = editor.view.as_mut() {
			let doc = shown_doc(editor.shows, editor.file.as_ref(), editor.edit.as_ref());
			view.set_git_bases(ui, doc, Some(bases_of(&file.bases, stage)));
		}
	}
	{
		let Kraken { ui, editor, .. } = app;
		if let Some(view) = editor.view.as_mut() {
			let doc = shown_doc(editor.shows, editor.file.as_ref(), editor.edit.as_ref());
			view.set_prefs(ui, doc, prefs);
			view.show(ui, doc);
			// The diff rows' rhythm, so Diff ⇄ File keeps its lines.
			if let Some(code) = view.code_mut(0) {
				code.set_line_height(ui, LINE_HEIGHT);
				let name = if editor.shows == Shows::Edit {
					format!("{}, editing", file.path)
				} else {
					format!("{}, read-only", file.path)
				};
				if ui
					.attr(code.root(), "aria-label")
					.and_then(|v| v.text())
					.as_deref()
					!= Some(name.as_str())
				{
					ui.set_attr(code.root(), "aria-label", name);
				}
			}
		}
	}
	status(app);
	marks(app);
}

/// Forgets what the column header and minimap show (they were rebuilt).
pub fn remark(app: &mut Kraken) {
	app.editor.marks = None;
}

/// Hides the block (the surface shows no whole file) and drops the
/// read-only document; an edit stays until the session leaves it.
pub fn hide(app: &mut Kraken) {
	let Kraken { ui, editor, .. } = app;
	if let Some(view) = editor.view.as_mut() {
		if editor.shows != Shows::None {
			view.reset(ui);
		}
		ui.add_class(view.root(), "kd-off");
	}
	editor.shows = Shows::None;
	editor.file = None;
	editor.marks = None;
}

/// The document `shows` names.
fn shown_doc<'a>(
	shows: Shows,
	file: Option<&'a (Rc<FileDoc>, Document)>,
	edit: Option<&'a Edit>,
) -> Option<&'a Document> {
	match shows {
		Shows::None => None,
		Shows::File => file.map(|(_, d)| d),
		Shows::Edit => edit.and_then(|e| e.doc.as_ref()),
	}
}

/// Switches the block to `to`'s document (a fresh view: its caches follow
/// one document), put at `keep`.
fn switch(app: &mut Kraken, to: Shows, keep: Option<Position>) {
	let Kraken { ui, editor, .. } = app;
	let Some(view) = editor.view.as_mut() else {
		return;
	};
	if editor.shows != Shows::None {
		view.reset(ui);
	}
	editor.shows = to;
	editor.marks = None;
	let doc = shown_doc(to, editor.file.as_ref(), editor.edit.as_ref());
	view.show(ui, doc);
	restore(app, keep);
}

/// The shown view's position.
fn position(app: &mut Kraken) -> Option<Position> {
	let Kraken { ui, editor, .. } = app;
	let doc = shown_doc(editor.shows, editor.file.as_ref(), editor.edit.as_ref())?;
	editor.view.as_mut()?.position(ui, doc)
}

/// Puts the shown view back at `position`.
fn restore(app: &mut Kraken, position: Option<Position>) {
	let Some(position) = position else {
		return;
	};
	let Kraken { ui, editor, .. } = app;
	let doc = shown_doc(editor.shows, editor.file.as_ref(), editor.edit.as_ref());
	if let Some(view) = editor.view.as_mut() {
		view.restore(ui, doc, position);
	}
}

/// Why a revision's text is read-only (the lock's title).
fn read_only_reason(rev: &Rev) -> String {
	match rev {
		Rev::Worktree => String::from("Read-only here: Edit (E) to change it"),
		Rev::Index => String::from("The staged version is read-only"),
		Rev::Commit(id) => format!("Read-only: the file at {}", crate::git::model::short(id)),
	}
}

/// The code view's git bases for `bases` (`stage`: the hover bar stages).
fn bases_of(bases: &FileBases, stage: bool) -> Bases {
	Bases { index: bases.index.clone(), head: bases.head.clone(), stage }
}

/// Whether `path` is tracked and unconflicted (its changes can be staged
/// hunk by hunk).
fn tracked(app: &Kraken, path: &str) -> bool {
	app.session.repo().is_some_and(|r| {
		r.snap
			.working
			.files
			.iter()
			.find(|f| f.path == path)
			.is_none_or(|f| {
				f.unstaged != Some(Change::Untracked)
					&& f.conflict.is_none()
					&& f.unstaged != Some(Change::Conflicted)
			})
	})
}

/// The text settings: the editor font size, wrap, line numbers.
fn prefs(app: &Kraken) -> Prefs {
	let s = &app.session.settings;
	Prefs {
		font:         s.editor_font_size.clamp(EDITOR_FONT_MIN, EDITOR_FONT_MAX),
		wrap:         s.diff_wrap,
		line_numbers: true,
	}
}

/// The window's waker for the views' background work.
fn waker(app: &Kraken) -> Waker {
	Arc::new(app.session.waker.callback())
}

/// Pushes the file's status (dirty, saving, bars, read-only) to the view.
fn status(app: &mut Kraken) {
	let now = app.ui.now;
	let Kraken { ui, editor, .. } = app;
	let Some(view) = editor.view.as_mut() else {
		return;
	};
	let status = match editor.shows {
		Shows::None => return,
		Shows::File => {
			let Some((file, _)) = &editor.file else {
				return;
			};
			Status {
				path: file.path.clone(),
				load: stencil_editor::Load::Ready,
				read_only: Some(read_only_reason(&file.rev)),
				size: Some(file.size),
				..Status::default()
			}
		},
		Shows::Edit => {
			let Some(edit) = &editor.edit else {
				return;
			};
			Status {
				path: edit.path.clone(),
				load: stencil_editor::Load::Ready,
				bar: edit.bar,
				read_only: edit.doc.as_ref().and_then(|d| d.meta.read_only.clone()),
				dirty: edit.dirty,
				saving: edit.saving.is_some_and(|at| now - at >= SAVING_MS),
				save_failed: edit.save_failed.clone(),
				..Status::default()
			}
		},
	};
	view.status(ui, &status, now);
}

// ------------------------------------------------------------------- ticks

/// Advances the shown view (carets, highlighting, git diffs); keeps the
/// column header's counts and the minimap in step. True while frames are
/// needed.
pub fn tick(app: &mut Kraken, now: f64) -> bool {
	let window = app.focused;
	let more = {
		let Kraken { ui, editor, .. } = app;
		let Some(view) = editor.view.as_mut() else {
			return false;
		};
		let doc = match editor.shows {
			Shows::None => return false,
			Shows::File => editor.file.as_mut().map(|(_, d)| d),
			Shows::Edit => editor.edit.as_mut().and_then(|e| e.doc.as_mut()),
		};
		view.tick(ui, doc, now, window)
	};
	let saving = app
		.editor
		.edit
		.as_ref()
		.and_then(|e| e.saving)
		.is_some_and(|at| now - at < SAVING_MS);
	if app.editor.edit.as_ref().is_some_and(|e| e.saving.is_some()) {
		status(app);
	}
	marks(app);
	more || saving
}

/// Recomputes the column header's counts and the minimap's bands, window
/// and current hunk; tells them only when something changed.
fn marks(app: &mut Kraken) {
	let now = {
		let Kraken { ui, editor, .. } = app;
		let Some(view) = editor.view.as_mut() else {
			return;
		};
		let Some(doc) = shown_doc(editor.shows, editor.file.as_ref(), editor.edit.as_ref()) else {
			return;
		};
		let Some(code) = view.code_mut(0) else {
			return;
		};
		let lines = doc.text.len_lines();
		let label = lines - usize::from(lines > 1 && doc.text.line_range(lines - 1).is_empty());
		let hunks: Vec<(usize, usize, git::Kind)> = code
			.hunks()
			.iter()
			.map(|h| (h.new.start, h.new.len().max(1), h.kind))
			.collect();
		let line = doc.text.byte_to_line(code.selections().primary().head);
		let cur = git::find(code.hunks(), line);
		let total = code.total().max(1.0);
		let height = f64::from(ui.rect(code.root()).h);
		#[expect(clippy::cast_possible_truncation, reason = "fractions of the content")]
		let view = ((code.offset() / total) as f32, (height / total).min(1.0) as f32);
		Marks { lines, label, hunks, cur, line, view }
	};
	if app.editor.marks.as_ref() == Some(&now) {
		return;
	}
	let counts_changed = app
		.editor
		.marks
		.as_ref()
		.is_none_or(|m| m.lines != now.lines || m.hunks.len() != now.hunks.len());
	let before = change_position(app);
	diff::file_marks(app, now.lines, &now.hunks, now.cur, now.view);
	app.editor.marks = Some(now);
	if counts_changed {
		diff::file_counts(app);
	}
	if change_position(app) != before {
		diff::sync_head(app);
	}
}

/// The shown file's line count and change count (the column header).
pub fn counts(app: &Kraken) -> Option<(usize, usize)> {
	app.editor.marks.as_ref().map(|m| (m.label, m.hunks.len()))
}

/// Where the caret is among the shown file's changes: `(changes at or
/// above it, changes)` (the header's `3/7`); `None` without a shown file.
pub fn change_position(app: &Kraken) -> Option<(usize, usize)> {
	let m = app.editor.marks.as_ref()?;
	let at = m
		.cur
		.map_or_else(|| m.hunks.iter().take_while(|h| h.0 <= m.line).count(), |i| i + 1);
	Some((at, m.hunks.len()))
}

/// Whether the block shows a text (File mode, text content).
pub fn shown(app: &Kraken) -> bool {
	app.editor.shows != Shows::None
}

/// Moves the caret to the next (`delta > 0`) or previous change and
/// centers it; false at either end (the caller rolls into the adjacent
/// file).
pub fn step_change(app: &mut Kraken, delta: isize) -> bool {
	let moved = {
		let Kraken { ui, editor, .. } = app;
		let Some(view) = editor.view.as_mut() else {
			return false;
		};
		let Some(doc) = shown_doc(editor.shows, editor.file.as_ref(), editor.edit.as_ref()) else {
			return false;
		};
		let Some(code) = view.code_mut(0) else {
			return false;
		};
		let hunks = code.hunks();
		let line = doc.text.byte_to_line(code.selections().primary().head);
		let cur = git::find(hunks, line);
		let target = if delta > 0 {
			match cur {
				Some(i) => hunks.get(i + 1),
				None => hunks.iter().find(|h| h.new.start > line),
			}
		} else {
			match cur {
				Some(i) => i.checked_sub(1).and_then(|i| hunks.get(i)),
				None => hunks.iter().rev().find(|h| h.new.start <= line),
			}
		};
		let Some(target) = target.map(|h| h.new.start.min(doc.text.len_lines().saturating_sub(1)))
		else {
			return false;
		};
		code.goto(ui, doc, target + 1, None);
		true
	};
	if moved {
		app.editor.marks = None;
		marks(app);
	}
	moved
}

/// Scrolls the shown view so the line at `frac` of the file sits mid-view
/// (the minimap).
pub fn scrub(app: &mut Kraken, frac: f32) {
	let Kraken { ui, editor, .. } = app;
	let Some(view) = editor.view.as_mut() else {
		return;
	};
	let Some(doc) = shown_doc(editor.shows, editor.file.as_ref(), editor.edit.as_ref()) else {
		return;
	};
	let Some(code) = view.code_mut(0) else {
		return;
	};
	let lines = doc.text.len_lines();
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a clamped line")]
	let line = ((frac.clamp(0.0, 1.0) * lines as f32) as usize).min(lines.saturating_sub(1));
	let h = ui.rect(code.root()).h;
	code.place(ui, doc, doc.text.line_to_byte(line), h / 2.0);
}

/// Opens the code view's find bar (⌘F over the whole file).
pub fn open_find(app: &mut Kraken) -> bool {
	let Kraken { ui, editor, .. } = app;
	let Some(view) = editor.view.as_mut() else {
		return false;
	};
	let Some(doc) = shown_doc(editor.shows, editor.file.as_ref(), editor.edit.as_ref()) else {
		return false;
	};
	let Some(code) = view.code_mut(0) else {
		return false;
	};
	code.open_find(ui, doc, stencil_editor::find::Mode::Find, false);
	true
}

/// Searches the shown file for `query` (scenarios).
pub fn search(app: &mut Kraken, query: &str) -> bool {
	let Kraken { ui, editor, .. } = app;
	let (Some(view), Some(doc)) =
		(editor.view.as_mut(), shown_doc(editor.shows, editor.file.as_ref(), editor.edit.as_ref()))
	else {
		return false;
	};
	let Some(code) = view.code_mut(0) else {
		return false;
	};
	code.search(ui, doc, query, false, false);
	true
}

/// Gives the shown view keyboard focus.
pub fn focus(app: &mut Kraken) {
	if let Some(view) = app
		.editor
		.view
		.as_mut()
		.filter(|_| app.editor.shows != Shows::None)
	{
		view.focus(&mut app.ui);
	}
}

/// Whether keys pressed on `target` type into the edited file (Kraken's
/// single-letter and ⌘Z keys stand aside).
pub fn typing(app: &Kraken, target: NodeId) -> bool {
	app.editor.shows == Shows::Edit
		&& app.editor.view.as_ref().is_some_and(|v| {
			let root = v.root();
			target == root || app.ui.ancestors(target).any(|a| a == root)
		})
}

// -------------------------------------------------------------------- edit

/// What the header shows about the edit: `(dirty, saving)`; `None` while
/// the open file is not edited.
pub fn editing(app: &Kraken) -> Option<(bool, bool)> {
	let now = app.ui.now;
	app.editor
		.edit
		.as_ref()
		.filter(|e| !e.parked)
		.map(|e| (e.dirty, e.saving.is_some_and(|at| now - at >= SAVING_MS)))
}

/// Whether `path` of the active repository can be edited here: a worktree
/// file that is not deleted there.
pub fn can_edit(app: &Kraken, path: &str) -> bool {
	app.session.repo().is_some_and(|r| {
		r.snap.working.files.iter().find(|f| f.path == path).is_none_or(|f| f.unstaged != Some(Change::Deleted))
			// A binary or image change shown as a diff has nothing to edit as text.
			&& r.open
				.as_ref()
				.filter(|o| o.request.path == path)
				.and_then(|o| o.doc.as_deref())
				.is_none_or(|d| !d.binary && d.assets.is_none())
			&& r.root.join(path).symlink_metadata().is_ok_and(|m| m.is_file())
	})
}

/// Opens worktree file `path` for editing in the diff surface.
pub fn start(app: &mut Kraken, path: &str) {
	if !can_edit(app, path) {
		return;
	}
	app.session.with_repo(|repo, _| repo.edit_file(path));
	app.render();
	focus(app);
}

/// Follows the session: starts reading the file it edits, and when it left
/// an edited file asks what to do with unsaved changes (or drops a clean
/// edit).
pub fn sync(app: &mut Kraken) {
	let want = app.session.repo().and_then(|r| {
		let o = r.open.as_ref()?;
		(o.edit && o.mode == OpenMode::File)
			.then(|| (o.request.path.clone(), r.root.join(&o.request.path)))
	});
	let current = app.editor.edit.as_ref().map(|e| e.abs.clone());
	match (&want, current) {
		(Some((_, abs)), Some(cur)) if *abs == cur => {
			if let Some(edit) = &mut app.editor.edit
				&& edit.parked
			{
				// Cancel returned to the file.
				edit.parked = false;
			}
		},
		(_, Some(_)) => leave(app),
		(None, None) => {},
		(Some(_), None) => {},
	}
	if let Some((path, abs)) = want
		&& app.editor.edit.is_none()
	{
		load(app, path, abs);
	}
}

/// The session left the edited file: park a dirty edit behind a prompt,
/// drop a clean one.
fn leave(app: &mut Kraken) {
	let Some(edit) = &mut app.editor.edit else {
		return;
	};
	if edit.parked {
		return;
	}
	if edit.dirty || edit.saving.is_some() {
		edit.parked = true;
		if app.editor.shows == Shows::Edit {
			app.editor.shows = Shows::None;
		}
		ask(app, Then::Leave);
	} else {
		drop_edit(app);
	}
}

/// Drops the edit session.
fn drop_edit(app: &mut Kraken) {
	app.editor.edit = None;
	if app.editor.shows == Shows::Edit {
		if let Some(view) = app.editor.view.as_mut() {
			view.reset(&mut app.ui);
		}
		app.editor.shows = Shows::None;
	}
}

/// Asks Save / Don't Save / Cancel for the edit's unsaved changes.
fn ask(app: &mut Kraken, then: Then) {
	if app.editor.prompt.is_some() {
		return;
	}
	let Some(name) = app.editor.edit.as_ref().map(|e| e.name().to_owned()) else {
		return;
	};
	let id = app.system.message_box(MessageBox {
		kind:     MessageKind::Warning,
		title:    None,
		message:  format!("Do you want to save the changes you made to {name}?"),
		detail:   Some(String::from("Your changes will be lost if you don't save them.")),
		buttons:  vec![String::from("Save"), String::from("Don't Save"), String::from("Cancel")],
		default:  0,
		cancel:   Some(2),
		checkbox: None,
	});
	app.editor.prompt = Some((id, then));
}

/// A dialog answered; true when it was the edit prompt.
pub fn dialog(app: &mut Kraken, id: DialogId, result: &DialogResult) -> bool {
	let Some((_, then)) = app.editor.prompt.filter(|(p, _)| *p == id) else {
		return false;
	};
	app.editor.prompt = None;
	let button = match result {
		DialogResult::Message { button, .. } => *button,
		_ => 2,
	};
	match button {
		0 => {
			// Save, then leave or quit once it landed.
			if let Some(edit) = &mut app.editor.edit {
				edit.parked = true;
			}
			save_then(app, Some(then));
		},
		1 => {
			drop_edit(app);
			if then == Then::Quit {
				app.quit = true;
			}
		},
		_ => {
			// Cancel: back to the file with its buffer.
			if let Some(path) = app
				.editor
				.edit
				.as_ref()
				.filter(|_| then == Then::Leave)
				.map(|e| e.path.clone())
			{
				app.session.with_repo(|repo, _| repo.edit_file(&path));
			}
		},
	}
	app.render();
	true
}

/// ⌘Q: false when an edit with unsaved changes asks first (the answer
/// quits).
pub fn quit(app: &mut Kraken) -> bool {
	if app
		.editor
		.edit
		.as_ref()
		.is_some_and(|e| e.dirty || e.saving.is_some())
	{
		ask(app, Then::Quit);
		return false;
	}
	true
}

/// Done (Esc while editing): stops editing; the whole file stays shown.
pub fn done(app: &mut Kraken) {
	app.session.with_repo(|repo, _| repo.stop_editing());
	app.render();
}

/// Reads the edited file on an I/O thread.
fn load(app: &mut Kraken, path: String, abs: PathBuf) {
	app.editor.edit = Some(Edit {
		path,
		abs: abs.clone(),
		doc: None,
		failed: None,
		saved: Rope::new(),
		saved_at: 0,
		stamp: None,
		seen: None,
		dirty: false,
		saving: None,
		save_failed: None,
		bar: Bar::None,
		disk: None,
		over: false,
		reading: true,
		parked: false,
		bases: None,
	});
	let encoding = app.session.settings.encoding;
	io(app, move || Io::Loaded {
		result: read(&abs, encoding).and_then(|d| d.ok_or_else(|| String::from("The file is gone"))),
		abs,
	});
}

/// Runs `job` on a `kraken-io` thread; its result lands in the inbox and
/// wakes the window.
fn io(app: &mut Kraken, job: impl FnOnce() -> Io + Send + 'static) {
	let inbox = Arc::clone(&app.editor.inbox);
	let wake = app.session.waker.callback();
	let spawned = std::thread::Builder::new()
		.name(String::from("kraken-io"))
		.spawn(move || {
			let result = job();
			inbox.lock().push(result);
			wake();
		});
	if let Err(error) = spawned {
		app.session
			.notes
			.push(Level::Error, "Couldn't read or write the file", error.to_string());
	}
}

/// Reads and decodes `abs` (`None`: it does not exist).
fn read(abs: &Path, encoding: Encoding) -> Result<Option<Disk>, String> {
	let meta = match std::fs::metadata(abs) {
		Ok(meta) => meta,
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
		Err(e) => return Err(e.to_string()),
	};
	if !meta.is_file() {
		return Err(String::from("Not a regular file"));
	}
	let bytes = std::fs::read(abs).map_err(|e| e.to_string())?;
	if crate::git::diff::is_binary(&bytes) {
		return Err(String::from("Binary files open with their default app"));
	}
	let stamp = (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), bytes.len() as u64);
	let (text, stored, lossy) = crate::git::diff::decode(&bytes, encoding);
	Ok(Some(Disk { text, stored, lossy, stamp }))
}

/// The stamp of `abs` now (`None`: missing).
fn stamp_of(abs: &Path) -> Option<Stamp> {
	let meta = std::fs::metadata(abs).ok()?;
	Some((meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len()))
}

/// Writes `text` stored as `stored` to `abs` unless the disk moved off
/// `expect` (`None`: write whatever is there): into a sibling temporary
/// file, then renamed over, keeping the file's permissions.
fn write(
	abs: &Path,
	text: &Rope,
	stored: &encoding::Meta,
	expect: Option<Option<Stamp>>,
) -> Result<Stamp, SaveError> {
	use std::io::Write as _;
	let failed = |e: std::io::Error| {
		let missing_parent =
			e.kind() == std::io::ErrorKind::NotFound && abs.parent().is_some_and(|p| !p.exists());
		SaveError::Failed(SaveFailed { message: e.to_string(), missing_parent })
	};
	if let Some(expect) = expect
		&& stamp_of(abs) != expect
	{
		return Err(SaveError::Conflict);
	}
	let dir = abs
		.parent()
		.ok_or_else(|| failed(std::io::Error::other("no folder")))?;
	let name = abs
		.file_name()
		.map(|n| n.to_string_lossy().into_owned())
		.unwrap_or_default();
	let tmp = dir.join(format!(".{name}.kraken-{}.tmp", std::process::id()));
	let written = (|| {
		let mut out = std::fs::File::create(&tmp)?;
		for chunk in encoding::encode(text, stored) {
			out.write_all(&chunk)?;
		}
		if let Ok(meta) = std::fs::metadata(abs) {
			out.set_permissions(meta.permissions())?;
		}
		out.sync_all()?;
		std::fs::rename(&tmp, abs)
	})();
	if let Err(e) = written {
		let _ = std::fs::remove_file(&tmp);
		return Err(failed(e));
	}
	stamp_of(abs).ok_or_else(|| failed(std::io::Error::other("the file vanished after saving")))
}

/// ⌘S: saves the edited file.
pub fn save(app: &mut Kraken) {
	save_then(app, None);
}

/// Saves the edited file; `then` follows a successful save.
fn save_then(app: &mut Kraken, then: Option<Then>) {
	let now = app.ui.now;
	let Some(edit) = &mut app.editor.edit else {
		return;
	};
	let Some(doc) = &edit.doc else {
		return;
	};
	if edit.saving.is_some() || doc.read_only() {
		return;
	}
	if !edit.dirty && edit.bar == Bar::None && then.is_none() {
		return;
	}
	let (abs, text, version, stored) =
		(edit.abs.clone(), doc.text.snapshot(), doc.version, doc.meta.stored);
	let expect = (!edit.over && !matches!(edit.bar, Bar::Deleted { .. })).then_some(edit.stamp);
	edit.saving = Some(now);
	edit.save_failed = None;
	app.editor.prompt_after = then;
	let job_text = text.snapshot();
	io(app, move || Io::Saved {
		result: write(&abs, &job_text, &stored, expect),
		abs,
		version,
		text,
	});
	status(app);
	diff::sync_head(app);
}

/// Revert: the buffer back to the saved text, as one undoable edit.
pub fn revert(app: &mut Kraken) {
	let changes = {
		let Some(edit) = &app.editor.edit else {
			return;
		};
		let Some(doc) = &edit.doc else {
			return;
		};
		if !edit.dirty {
			return;
		}
		changes_to(&doc.text, &edit.saved)
	};
	stencil_editor::apply_edit(app, BLOCK, changes, EditKind::Replace);
}

/// The edits turning `from` into `to`, line hunk by line hunk (a caret
/// outside them keeps its place); one replacement of everything when only
/// line endings differ.
fn changes_to(from: &Rope, to: &Rope) -> ChangeSet {
	let at = |rope: &Rope, line: usize| {
		if line >= rope.len_lines() {
			rope.len()
		} else {
			rope.line_to_byte(line)
		}
	};
	let mut b = ChangeSet::builder(from.len());
	for h in git::hunks(to, from) {
		let theirs = to.text(at(to, h.old.start)..at(to, h.old.end)).into_owned();
		b.replace(at(from, h.new.start)..at(from, h.new.end), theirs);
	}
	let changes = b.finish();
	let mut check = from.snapshot();
	changes.apply(&mut check);
	if check == *to {
		changes
	} else {
		ChangeSet::replace(from.len(), 0..from.len(), to.to_string())
	}
}

/// Applies the I/O results and checks the edited file's disk stamp.
pub fn poll(app: &mut Kraken) {
	let done: Vec<Io> = std::mem::take(&mut *app.editor.inbox.lock());
	let any = !done.is_empty();
	for io in done {
		landed(app, io);
	}
	let now = app.ui.now;
	if now - app.editor.checked >= DISK_CHECK_MS {
		app.editor.checked = now;
		check_disk(app);
	}
	if any {
		status(app);
		app.render();
	}
}

/// One I/O result.
fn landed(app: &mut Kraken, io: Io) {
	match io {
		Io::Loaded { abs, result } => loaded(app, &abs, result),
		Io::Read { abs, result } => read_back(app, &abs, result),
		Io::Saved { abs, version, text, result } => saved(app, &abs, version, text, result),
	}
}

/// The edit's first read landed: its document.
fn loaded(app: &mut Kraken, abs: &Path, result: Result<Disk, String>) {
	let waker = waker(app);
	let Some(edit) = app.editor.edit.as_mut().filter(|e| e.abs == abs) else {
		return;
	};
	edit.reading = false;
	match result {
		Ok(disk) => {
			let size = disk.text.len() as u64;
			let mut meta = FileMeta::new(edit.path.clone(), Kind::Code, size, disk.stored, disk.lossy);
			if let Some(indent) = encoding::Indent::detect(&disk.text) {
				meta.indent = indent;
			}
			meta.read_only = meta
				.tier()
				.reason()
				.filter(|_| !meta.tier().editable())
				.map(str::to_owned);
			edit.saved = disk.text.snapshot();
			edit.stamp = Some(disk.stamp);
			edit.seen = Some(disk.stamp);
			edit.doc = Some(Document::new(disk.text, meta, &waker));
			edit.saved_at = 0;
		},
		Err(error) => {
			let name = edit.name().to_owned();
			edit.failed = Some(error.clone());
			app.editor.edit = None;
			app.session
				.notes
				.push(Level::Error, format!("Couldn't edit {name}"), error);
			app.session.with_repo(|repo, _| repo.stop_editing());
		},
	}
}

/// A re-read after the stamp moved: follow the disk, or bar the edit.
fn read_back(app: &mut Kraken, abs: &Path, result: Result<Option<Disk>, String>) {
	let Some(edit) = app.editor.edit.as_mut().filter(|e| e.abs == abs) else {
		return;
	};
	edit.reading = false;
	let Ok(disk) = result else {
		return;
	};
	let Some(disk) = disk else {
		edit.bar = Bar::Deleted { dirty: edit.dirty };
		edit.stamp = None;
		return;
	};
	if disk.text == edit.saved {
		edit.stamp = Some(disk.stamp);
		if matches!(edit.bar, Bar::Deleted { .. }) {
			edit.bar = Bar::None;
		}
		return;
	}
	if edit.dirty {
		edit.disk = Some(disk.text);
		edit.bar = Bar::Conflict;
		return;
	}
	// A clean buffer follows the disk.
	let Some(doc) = edit.doc.as_mut() else {
		return;
	};
	let changes = changes_to(&doc.text, &disk.text);
	doc.apply_remote(&changes);
	edit.saved = disk.text;
	edit.saved_at = doc.version;
	edit.stamp = Some(disk.stamp);
	edit.bar = Bar::None;
	edit.disk = None;
	let Kraken { ui, editor, .. } = app;
	if editor.shows == Shows::Edit
		&& let (Some(view), Some(edit)) = (editor.view.as_mut(), editor.edit.as_ref())
	{
		view.show(ui, edit.doc.as_ref());
	}
}

/// A save landed.
fn saved(app: &mut Kraken, abs: &Path, version: u64, text: Rope, result: Result<Stamp, SaveError>) {
	let then = app.editor.prompt_after.take();
	let Some(edit) = app.editor.edit.as_mut().filter(|e| e.abs == abs) else {
		return;
	};
	edit.saving = None;
	match result {
		Ok(stamp) => {
			edit.saved = text;
			edit.saved_at = version;
			edit.stamp = Some(stamp);
			edit.seen = Some(stamp);
			edit.over = false;
			edit.bar = Bar::None;
			edit.disk = None;
			edit.recheck();
			let name = edit.name().to_owned();
			app.session
				.notes
				.push(Level::Success, format!("Saved {name}"), "");
			app.session.refresh();
			match then {
				Some(Then::Leave) => drop_edit(app),
				Some(Then::Quit) => {
					drop_edit(app);
					app.quit = true;
				},
				None => {},
			}
		},
		Err(SaveError::Conflict) => {
			edit.parked = false;
			edit.reading = true;
			let encoding = app.session.settings.encoding;
			let abs = abs.to_owned();
			io(app, move || Io::Read { result: read(&abs, encoding), abs });
			if then == Some(Then::Leave)
				&& let Some(path) = app.editor.edit.as_ref().map(|e| e.path.clone())
			{
				app.session.with_repo(|repo, _| repo.edit_file(&path));
			}
		},
		Err(SaveError::Failed(failed)) => {
			edit.parked = false;
			edit.save_failed = Some(failed);
			if then == Some(Then::Leave)
				&& let Some(path) = app.editor.edit.as_ref().map(|e| e.path.clone())
			{
				app.session.with_repo(|repo, _| repo.edit_file(&path));
			}
		},
	}
}

/// Checks the edited file's disk stamp; reads it again when it moved.
fn check_disk(app: &mut Kraken) {
	let Some(edit) = app.editor.edit.as_mut() else {
		return;
	};
	if edit.reading || edit.saving.is_some() || edit.doc.is_none() {
		return;
	}
	let now = stamp_of(&edit.abs);
	if now == edit.seen {
		return;
	}
	edit.seen = now;
	edit.reading = true;
	let (abs, encoding) = (edit.abs.clone(), app.session.settings.encoding);
	io(app, move || Io::Read { result: read(&abs, encoding), abs });
}

/// Pastes `text` at the carets of the focused view (the context menu's
/// Paste, once the window read the clipboard).
pub fn paste(app: &mut Kraken, text: &str) {
	let tx = {
		let Kraken { ui, editor, .. } = app;
		let (Some(view), Some(doc)) = (
			editor.view.as_mut(),
			editor
				.edit
				.as_mut()
				.filter(|_| editor.shows == Shows::Edit)
				.and_then(|e| e.doc.as_mut()),
		) else {
			return;
		};
		let Some(code) = view.code_mut(0) else {
			return;
		};
		code.insert_text(ui, doc, text)
	};
	if let Some(tx) = tx {
		app.edited(BLOCK, &tx);
		app.selection_changed(BLOCK);
	}
}

/// Whether the shown file is fully presented: laid out, its highlighting
/// through and its git changes current (scenarios settle on it).
pub fn settled(app: &Kraken) -> bool {
	let e = &app.editor;
	let (Some(view), Some(doc)) =
		(e.view.as_ref(), shown_doc(e.shows, e.file.as_ref(), e.edit.as_ref()))
	else {
		return false;
	};
	let lit = doc.highlighter().is_none_or(|h| {
		let (known, lines) = h.progress();
		known >= lines
	});
	lit && view.git_settled(doc) && e.marks.is_some()
}

/// Whether the edit is loaded and shown.
pub fn edit_shown(app: &Kraken) -> bool {
	app.editor.shows == Shows::Edit
}

/// The edit's bar is the conflict bar.
pub fn conflicted(app: &Kraken) -> bool {
	app.editor
		.edit
		.as_ref()
		.is_some_and(|e| e.bar == Bar::Conflict)
}

/// Types `text` at the start of 1-based `line` of the edited file, as
/// typing would (scenarios).
pub fn type_at(app: &mut Kraken, line: usize, text: &str) {
	{
		let Kraken { ui, editor, .. } = app;
		let (Some(view), Some(doc)) = (
			editor.view.as_mut(),
			editor
				.edit
				.as_ref()
				.filter(|_| editor.shows == Shows::Edit)
				.and_then(|e| e.doc.as_ref()),
		) else {
			return;
		};
		let Some(code) = view.code_mut(0) else {
			return;
		};
		let at = doc
			.text
			.line_to_byte((line.max(1) - 1).min(doc.text.len_lines().saturating_sub(1)));
		code.focus(ui);
		code.set_caret(ui, doc, at);
	}
	paste(app, text);
}

/// Checks the edited file's disk stamp now (scenarios that change it).
pub fn check_now(app: &mut Kraken) {
	app.editor.checked = f64::NEG_INFINITY;
	check_disk(app);
}

/// The editor's part of the `state` JSON.
pub fn state(app: &Kraken) -> Value {
	let e = &app.editor;
	json!({
		"shows": format!("{:?}", e.shows).to_lowercase(),
		"lines": e.marks.as_ref().map(|m| m.lines),
		"changes": e.marks.as_ref().map(|m| m.hunks.len()),
		"edit": e.edit.as_ref().map(|x| json!({
			"path": x.path,
			"loaded": x.doc.is_some(),
			"dirty": x.dirty,
			"saving": x.saving.is_some(),
			"bar": format!("{:?}", x.bar),
			"parked": x.parked,
		})),
		"prompt": e.prompt.is_some(),
	})
}

// -------------------------------------------------------------- the host

impl EditorHost for Kraken {
	fn editor(&mut self, id: u64) -> Option<EditorMut<'_, Self>> {
		if id != BLOCK {
			return None;
		}
		let Self { ui, editor, .. } = self;
		let view = editor.view.as_mut()?;
		let doc = match editor.shows {
			Shows::None => None,
			Shows::File => editor.file.as_mut().map(|(_, d)| d),
			Shows::Edit => editor.edit.as_mut().and_then(|e| e.doc.as_mut()),
		};
		Some(EditorMut { ui, view, doc: doc.map(DocMut::from) })
	}

	fn edited(&mut self, _id: u64, _tx: &Transaction) {
		let Some(edit) = self.editor.edit.as_mut() else {
			return;
		};
		if edit.recheck() {
			if let Bar::Deleted { .. } = edit.bar {
				edit.bar = Bar::Deleted { dirty: edit.dirty };
			}
			status(self);
			diff::sync_head(self);
		}
	}

	fn save(&mut self, _id: u64, _req: SaveRequest) {
		save(self);
	}

	fn mode(&mut self, _id: u64, _mode: Mode) {}

	fn action(&mut self, _id: u64, action: FileAction) {
		match action {
			FileAction::Save | FileAction::Retry | FileAction::Recreate => save(self),
			FileAction::Revert => revert(self),
			FileAction::Close => done(self),
			FileAction::KeepMine => {
				if let Some(edit) = self.editor.edit.as_mut() {
					edit.over = true;
					edit.bar = Bar::None;
					edit.stamp = edit.seen;
				}
				status(self);
			},
			FileAction::Compare => {
				let Self { ui, editor, .. } = self;
				if let (Some(view), Some(edit)) = (editor.view.as_mut(), editor.edit.as_ref())
					&& let (Some(doc), Some(disk)) = (edit.doc.as_ref(), edit.disk.as_ref())
				{
					view.compare(ui, doc, disk);
				}
			},
			FileAction::UseDisk => use_disk(self),
			FileAction::CreateFolders => {
				let parent = self
					.editor
					.edit
					.as_ref()
					.and_then(|e| e.abs.parent().map(Path::to_owned));
				if let Some(parent) = parent
					&& std::fs::create_dir_all(&parent).is_ok()
				{
					save(self);
				}
			},
			FileAction::ToggleWrap => diff::toggle_wrap(self),
			FileAction::CopyPath => {
				if let Some(abs) = self
					.editor
					.edit
					.as_ref()
					.map(|e| e.abs.display().to_string())
				{
					menus::copy(self, &abs);
				}
			},
			FileAction::Reveal => {
				if let Some(path) = self.editor.edit.as_ref().map(|e| e.path.clone()) {
					menus::reveal_file(self, &path);
				}
			},
			_ => {},
		}
		self.render();
	}

	fn waker(&self) -> Waker {
		waker(self)
	}

	fn image(&mut self, id: u64) -> Option<ImageMut<'_, Self>> {
		diff::media::image(self, id)
	}

	fn copy_image(&mut self, _id: u64, image: &stencil_image::Bitmap) {
		self.system.set_clipboard(stencil_window::ClipboardData {
			image: Some(stencil_window::Image {
				width:    image.width,
				height:   image.height,
				scale:    1.0,
				pixels:   Arc::from(image.pixels.as_slice()),
				template: false,
			}),
			..stencil_window::ClipboardData::default()
		});
	}

	fn menu(&mut self, id: u64, x: f32, y: f32, at: MenuContext) {
		if let MenuContext::Image { pixel } = at {
			diff::media::menu(self, id, x, y, pixel.is_some());
			return;
		}
		let MenuContext::Text { selection, read_only, .. } = at else {
			return;
		};
		let run = move |what: ContextCommand| move |app: &mut Self| context_command(app, id, what);
		let mut items = Vec::new();
		if !read_only {
			items.push(
				MenuItem::new("Cut")
					.sub("⌘X")
					.on_click(run(ContextCommand::Cut)),
			);
		}
		if selection || !read_only {
			items.push(
				MenuItem::new("Copy")
					.lead(Icon::Copy)
					.sub("⌘C")
					.on_click(run(ContextCommand::Copy)),
			);
		}
		if !read_only {
			items.push(
				MenuItem::new("Paste")
					.lead(Icon::Clipboard)
					.sub("⌘V")
					.on_click(run(ContextCommand::Paste)),
			);
		}
		items.push(
			MenuItem::new("Select all")
				.sub("⌘A")
				.on_click(run(ContextCommand::SelectAll)),
		);
		items.push(MenuItem::separator());
		items.push(
			MenuItem::new("Find selection")
				.lead(Icon::Search)
				.sub("⌘E")
				.on_click(run(ContextCommand::FindSelection)),
		);
		menus::open_at(self, x, y, items);
	}

	fn popup(&mut self, _id: u64, x: f32, y: f32, items: Vec<MenuItem<Self>>) -> Option<MenuHandle> {
		menus::open_at(self, x, y, items)
	}

	fn keeps(&self, press: &KeyPress) -> bool {
		// Change navigation, except while editing (there ⌥↑ / ⌥↓ move lines).
		let KeyPress { key, mods, .. } = press;
		mods.alt
			&& !mods.meta
			&& !mods.ctrl
			&& matches!(key, Key::Up | Key::Down)
			&& self.editor.shows == Shows::File
	}

	fn set_font_size(&mut self, _id: u64, px: u16) {
		diff::set_font_size(self, px);
	}

	fn stage(&mut self, _id: u64, hunk: String) {
		let path = match self.editor.shows {
			Shows::Edit => self.editor.edit.as_ref().map(|e| e.path.clone()),
			Shows::File => self.editor.file.as_ref().map(|(f, _)| f.path.clone()),
			Shows::None => None,
		};
		if let Some(path) = path {
			self.session.run(Op::StageHunk { path, hunk });
			self.render();
		}
	}

	fn selection_changed(&mut self, _id: u64) {
		marks(self);
	}

	fn refused(&mut self, _id: u64) {
		let Some((file, _)) = &self.editor.file else {
			return;
		};
		if let Some(view) = &self.editor.view {
			view.flash_lock(&mut self.ui);
		}
		if self.editor.told.as_deref() == Some(file.path.as_str()) {
			return;
		}
		let (path, worktree) = (file.path.clone(), file.rev == Rev::Worktree);
		self.editor.told = Some(path.clone());
		let (text, sub) = if worktree && can_edit(self, &path) {
			(String::from("Read-only view"), String::from("Press E to edit the file"))
		} else {
			(String::from("This version is read-only"), read_only_reason(&file.rev))
		};
		self.session.notes.push(Level::Info, text, sub);
		self.render();
	}

	fn request_paste(&mut self, _id: u64) {
		self.editor.paste = true;
	}
}

/// Use disk version: the buffer becomes the disk's text (one undoable
/// edit), and the saved state follows.
fn use_disk(app: &mut Kraken) {
	let changes = {
		let Some(edit) = app.editor.edit.as_mut() else {
			return;
		};
		let (Some(doc), Some(disk)) = (edit.doc.as_ref(), edit.disk.clone()) else {
			return;
		};
		let changes = changes_to(&doc.text, &disk);
		edit.saved = disk;
		edit.stamp = edit.seen;
		edit.bar = Bar::None;
		edit.disk = None;
		edit.over = false;
		changes
	};
	stencil_editor::apply_edit(app, BLOCK, changes, EditKind::Replace);
	if let Some(edit) = app.editor.edit.as_mut()
		&& let Some(doc) = &edit.doc
	{
		edit.saved_at = doc.version;
		edit.recheck();
	}
	status(app);
}
