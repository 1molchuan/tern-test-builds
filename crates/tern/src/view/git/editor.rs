//! A git block's whole file: the diff surface's File mode on
//! `stencil-editor`.
//!
//! File mode shows the revision's text in one read-only [`FileView`] (its
//! block id is the git block's, its toolbar hidden: the surface's header is
//! its chrome), a painted code view over a rope the worker decoded from the
//! blob. Its changes show against the scope's old side through the code
//! view's own git machinery ([`FileBases`] as `code::git::Bases`): tinted
//! lines, word marks, the deleted lines inline, the gutter lane and the
//! hover bar (Stage on worktree files). Find is the code view's (⌘F); the
//! header's change navigation, ⌥↑ / ⌥↓ and the minimap step and scrub
//! through its hunks, rolling into the adjacent file at either end.
//!
//! Editing is Tern's: Edit (the header's button, `E`, the file menu, the
//! palette; [`start`]) opens the worktree file in a file block, beside the
//! git block, at the line the whole file shows.
//!
//! Tern is the views' [`EditorHost`](stencil_editor::EditorHost): its impl
//! (`view/file.rs`) hands the ids [`hosts`] claims to the functions here
//! ([`editor`], [`menu`], [`action`], [`stage`], [`refused`], [`keeps`]).

use std::rc::Rc;

use serde_json::{Value, json};
use stencil_code::{
	DocMut, Document, FileMeta, Kind, MenuContext, Mode,
	git::{self as code_git, Bases},
};
use stencil_editor::{
	ContextCommand, EditorMut, FileAction, FileView, Position, Prefs, Status, context_command,
};
use stencil_git::{
	model::{Change, FileBases, FileDoc, Rev, short},
	notes::Level,
	ops::Op,
};
use stencil_kit::{MenuItem, cell::CellAdjust};
use stencil_tern_icons::Icon;
use stencil_textbuf::encoding;
use stencil_ui::{Key, KeyPress, Ui};

use super::{Origin, diff};
use crate::view::{
	Tern,
	file::{FileRef, Open, Where},
};

/// Row height per px of font: the diff rows' (`body.rs`: `font * 5 / 3`).
const LINE_HEIGHT: f32 = 5.0 / 3.0;

/// A git block's file view and the read-only document it shows (see the
/// module docs).
#[derive(Default)]
pub struct Editors {
	/// The view, mounted into the diff surface on first use.
	view:  Option<FileView>,
	/// It shows the whole file (File mode, text content).
	shows: bool,
	/// The read-only document and the [`FileDoc`] it was made from.
	file:  Option<(Rc<FileDoc>, Document)>,
	/// The read-only hint was shown for this file.
	told:  Option<String>,
	/// What the minimap and the column header last showed.
	marks: Option<Marks>,
}

impl Editors {
	/// The shown document.
	fn doc(&self) -> Option<&Document> {
		self.file.as_ref().filter(|_| self.shows).map(|(_, d)| d)
	}

	/// Fits the shown file view to the frame's layout ([`FileView::fit`]):
	/// its toolbar gives way to the room the frame leaves it. The stage's
	/// post-layout pass calls it for every git block.
	pub fn fit(&mut self, ui: &mut Ui<Tern>) {
		if !self.shows {
			return;
		}
		let doc = self.file.as_ref().map(|(_, d)| d);
		if let Some(view) = self.view.as_mut() {
			view.fit(ui, doc);
		}
	}
}

/// What the column header and the minimap last showed.
#[derive(Clone, Debug, PartialEq)]
struct Marks {
	/// Lines.
	lines: usize,
	/// Lines as people count them (a final line break ends the last line).
	label: usize,
	/// Hunks as `(first line, lines, kind)`.
	hunks: Vec<(usize, usize, code_git::Kind)>,
	/// The hunk at the caret.
	cur:   Option<usize>,
	/// The caret's line.
	line:  usize,
	/// The viewport as fractions of the content (top, height).
	view:  (f32, f32),
}

/// Git block `id`'s file views.
fn editors(app: &Tern, id: u64) -> Option<&Editors> {
	super::view(app, id).map(|v| &v.editor)
}

/// The document and git block `id`'s file views, borrowed at once.
fn split(app: &mut Tern, id: u64) -> Option<(&mut Ui<Tern>, &mut Editors)> {
	let Tern { ui, stage, .. } = app;
	Some((ui, &mut stage.git_mut(id)?.editor))
}

// ----------------------------------------------------------------- showing

/// Shows `file` (File mode) in block `id`, mounting the view on first use.
pub fn show_file(app: &mut Tern, id: u64, file: &Rc<FileDoc>) {
	let _span = tracing::trace_span!("git_file_show", id, bytes = file.size).entered();
	let Some(parent) = diff::view_node(app, id) else {
		return;
	};
	let waker = waker(app);
	let prefs = prefs(app);
	{
		let Some((ui, editor)) = split(app, id) else {
			return;
		};
		let view = editor.view.get_or_insert_with(|| {
			FileView::mount(ui, parent, id, Kind::Code, Mode::Text, false, waker.clone())
		});
		ui.remove_class(view.root(), "kd-off");
	}
	let Some(editor) = editors(app, id) else {
		return;
	};
	let fresh = editor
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
		let same_path = editor
			.file
			.as_ref()
			.is_some_and(|(f, _)| f.path == file.path);
		// A reload of the same file keeps its place.
		let keep = if same_path && editor.shows {
			position(app, id)
		} else {
			None
		};
		let doc = Document::new(file.text.clone(), meta, &waker);
		if let Some((_, editor)) = split(app, id) {
			editor.file = Some((Rc::clone(file), doc));
		}
		switch(app, id, keep);
		rebase = true;
	} else if !editor.shows {
		let keep = position(app, id);
		switch(app, id, keep);
		rebase = true;
	}
	if rebase {
		let stage = file.rev == Rev::Worktree && tracked(app, id, &file.path);
		let Some((ui, editor)) = split(app, id) else {
			return;
		};
		let doc = editor.file.as_ref().map(|(_, d)| d);
		if let Some(view) = editor.view.as_mut() {
			view.set_git_bases(ui, doc, Some(bases_of(&file.bases, stage)));
		}
	}
	{
		let Some((ui, editor)) = split(app, id) else {
			return;
		};
		let doc = editor.file.as_ref().map(|(_, d)| d);
		if let Some(view) = editor.view.as_mut() {
			view.set_prefs(ui, doc, prefs);
			view.show(ui, doc);
			// The diff rows' rhythm, so Diff ⇄ File keeps its lines.
			if let Some(code) = view.code_mut() {
				code.set_line_height(ui, LINE_HEIGHT);
				let name = format!("{}, read-only", file.path);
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
	status(app, id);
	marks(app, id);
}

/// Forgets what block `id`'s column header and minimap show (they were
/// rebuilt).
pub fn remark(app: &mut Tern, id: u64) {
	if let Some((_, editor)) = split(app, id) {
		editor.marks = None;
	}
}

/// Hides block `id`'s view (the surface shows no whole file) and drops the
/// read-only document.
pub fn hide(app: &mut Tern, id: u64) {
	let Some((ui, editor)) = split(app, id) else {
		return;
	};
	if let Some(view) = editor.view.as_mut() {
		if editor.shows {
			view.reset(ui);
		}
		ui.add_class(view.root(), "kd-off");
	}
	editor.shows = false;
	editor.file = None;
	editor.marks = None;
}

/// Switches block `id`'s view to the read-only document (a fresh view: its
/// caches follow one document), put at `keep`.
fn switch(app: &mut Tern, id: u64, keep: Option<Position>) {
	let Some((ui, editor)) = split(app, id) else {
		return;
	};
	let Some(view) = editor.view.as_mut() else {
		return;
	};
	if editor.shows {
		view.reset(ui);
	}
	editor.shows = true;
	editor.marks = None;
	let doc = editor.file.as_ref().map(|(_, d)| d);
	view.show(ui, doc);
	restore(app, id, keep);
}

/// Block `id`'s shown view's position.
fn position(app: &mut Tern, id: u64) -> Option<Position> {
	let (ui, editor) = split(app, id)?;
	let doc = editor
		.file
		.as_ref()
		.filter(|_| editor.shows)
		.map(|(_, d)| d)?;
	editor.view.as_mut()?.position(ui, doc)
}

/// Puts block `id`'s shown view back at `position`.
fn restore(app: &mut Tern, id: u64, position: Option<Position>) {
	let Some(position) = position else {
		return;
	};
	let Some((ui, editor)) = split(app, id) else {
		return;
	};
	let doc = editor
		.file
		.as_ref()
		.filter(|_| editor.shows)
		.map(|(_, d)| d);
	if let Some(view) = editor.view.as_mut() {
		view.restore(ui, doc, position);
	}
}

/// Why a revision's text is read-only (the lock's title).
fn read_only_reason(rev: &Rev) -> String {
	match rev {
		Rev::Worktree => String::from("Read-only here: Edit (E) to change it"),
		Rev::Index => String::from("The staged version is read-only"),
		Rev::Commit(commit) => format!("Read-only: the file at {}", short(commit)),
	}
}

/// The code view's git bases for `bases` (`stage`: the hover bar stages).
fn bases_of(bases: &FileBases, stage: bool) -> Bases {
	Bases { index: bases.index.clone(), head: bases.head.clone(), stage }
}

/// Whether `path` of block `id`'s repository is tracked and unconflicted
/// (its changes can be staged hunk by hunk).
fn tracked(app: &Tern, id: u64, path: &str) -> bool {
	super::repo(app, id).is_some_and(|r| {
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

/// The text settings: the file blocks' font size, the diff's wrap, line
/// numbers, the editors' caret and input method. The cells keep the diff
/// rows' rhythm, as the rows do: no Cell width.
fn prefs(app: &Tern) -> Prefs {
	let settings = &app.session.settings;
	let cursor = &settings.cursor;
	Prefs {
		font:         diff::font(app),
		line_height:  LINE_HEIGHT,
		cell_width:   CellAdjust::NONE,
		wrap:         diff::wraps(app),
		line_numbers: true,
		cursor:       cursor.style(cursor.editors),
		ime:          settings.editor_ime,
	}
}

/// The window's waker for the views' background work.
fn waker(app: &Tern) -> stencil_thread::Wake {
	stencil_thread::Wake::Later(app.session.repos.waker().clone())
}

/// Pushes the shown file's status (read-only, size) to block `id`'s view.
fn status(app: &mut Tern, id: u64) {
	let now = app.ui.now;
	let Some((ui, editor)) = split(app, id) else {
		return;
	};
	let (Some(view), Some((file, _))) = (editor.view.as_mut(), editor.file.as_ref()) else {
		return;
	};
	if !editor.shows {
		return;
	}
	let status = Status {
		path: file.path.clone(),
		load: stencil_editor::Load::Ready,
		read_only: Some(read_only_reason(&file.rev)),
		size: Some(file.size),
		..Status::default()
	};
	view.status(ui, &status, now);
}

// ------------------------------------------------------------------- ticks

/// Advances block `id`'s shown view (carets, highlighting, git diffs);
/// keeps the column header's counts and the minimap in step. True while
/// frames are needed.
pub fn tick(app: &mut Tern, id: u64, now: f64) -> bool {
	let _span = tracing::trace_span!("git_file_tick", id).entered();
	let window = app.session.window_focused;
	let more = {
		let Some((ui, editor)) = split(app, id) else {
			return false;
		};
		let Some(view) = editor.view.as_mut() else {
			return false;
		};
		if !editor.shows {
			return false;
		}
		let doc = editor.file.as_mut().map(|(_, d)| d);
		view.tick(ui, doc, now, window)
	};
	marks(app, id);
	more
}

/// Recomputes block `id`'s column header counts and the minimap's bands,
/// window and current hunk; tells them only when something changed.
fn marks(app: &mut Tern, id: u64) {
	let now = {
		let Some((ui, editor)) = split(app, id) else {
			return;
		};
		let Some(doc) = editor
			.file
			.as_ref()
			.filter(|_| editor.shows)
			.map(|(_, d)| d)
		else {
			return;
		};
		let Some(code) = editor.view.as_mut().and_then(|v| v.code_mut()) else {
			return;
		};
		let lines = doc.text.len_lines();
		let label = lines - usize::from(lines > 1 && doc.text.line_range(lines - 1).is_empty());
		let hunks: Vec<(usize, usize, code_git::Kind)> = code
			.hunks()
			.iter()
			.map(|h| (h.new.start, h.new.len().max(1), h.kind))
			.collect();
		let line = doc.text.byte_to_line(code.selections().primary().head);
		let cur = code_git::find(code.hunks(), line);
		let total = code.total().max(1.0);
		let height = f64::from(ui.rect(code.root()).h);
		#[expect(clippy::cast_possible_truncation, reason = "fractions of the content")]
		let view = ((code.offset() / total) as f32, (height / total).min(1.0) as f32);
		Marks { lines, label, hunks, cur, line, view }
	};
	let Some(editor) = editors(app, id) else {
		return;
	};
	if editor.marks.as_ref() == Some(&now) {
		return;
	}
	let counts_changed = editor
		.marks
		.as_ref()
		.is_none_or(|m| m.lines != now.lines || m.hunks.len() != now.hunks.len());
	let before = change_position(app, id);
	diff::file_marks(app, id, now.lines, &now.hunks, now.cur, now.view);
	if let Some((_, editor)) = split(app, id) {
		editor.marks = Some(now);
	}
	if counts_changed {
		diff::file_counts(app, id);
	}
	if change_position(app, id) != before {
		diff::sync_head(app, id);
	}
}

/// Block `id`'s shown file's line count and change count (the column
/// header).
pub fn counts(app: &Tern, id: u64) -> Option<(usize, usize)> {
	editors(app, id)?
		.marks
		.as_ref()
		.map(|m| (m.label, m.hunks.len()))
}

/// Where the caret is among block `id`'s shown file's changes: `(changes
/// at or above it, changes)` (the header's `3/7`); `None` without a shown
/// file.
pub fn change_position(app: &Tern, id: u64) -> Option<(usize, usize)> {
	let m = editors(app, id)?.marks.as_ref()?;
	let at = m
		.cur
		.map_or_else(|| m.hunks.iter().take_while(|h| h.0 <= m.line).count(), |i| i + 1);
	Some((at, m.hunks.len()))
}

/// Whether block `id`'s view shows a text (File mode, text content).
pub fn shown(app: &Tern, id: u64) -> bool {
	editors(app, id).is_some_and(|e| e.shows)
}

/// Moves block `id`'s caret to the next (`delta > 0`) or previous change
/// and centers it; false at either end (the caller rolls into the adjacent
/// file).
pub fn step_change(app: &mut Tern, id: u64, delta: isize) -> bool {
	let moved = {
		let Some((ui, editor)) = split(app, id) else {
			return false;
		};
		let Some(doc) = editor
			.file
			.as_ref()
			.filter(|_| editor.shows)
			.map(|(_, d)| d)
		else {
			return false;
		};
		let Some(code) = editor.view.as_mut().and_then(|v| v.code_mut()) else {
			return false;
		};
		let hunks = code.hunks();
		let line = doc.text.byte_to_line(code.selections().primary().head);
		let cur = code_git::find(hunks, line);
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
		remark(app, id);
		marks(app, id);
	}
	moved
}

/// Scrolls block `id`'s shown view so the line at `frac` of the file sits
/// mid-view (the minimap).
pub fn scrub(app: &mut Tern, id: u64, frac: f32) {
	let Some((ui, editor)) = split(app, id) else {
		return;
	};
	let Some(doc) = editor
		.file
		.as_ref()
		.filter(|_| editor.shows)
		.map(|(_, d)| d)
	else {
		return;
	};
	let Some(code) = editor.view.as_mut().and_then(|v| v.code_mut()) else {
		return;
	};
	let lines = doc.text.len_lines();
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a clamped line")]
	let line = ((frac.clamp(0.0, 1.0) * lines as f32) as usize).min(lines.saturating_sub(1));
	let h = ui.rect(code.root()).h;
	code.place(ui, doc, doc.text.line_to_byte(line), h / 2.0);
}

/// Opens block `id`'s code view's find bar (⌘F over the whole file).
pub fn open_find(app: &mut Tern, id: u64) -> bool {
	let Some((ui, editor)) = split(app, id) else {
		return false;
	};
	let Some(doc) = editor
		.file
		.as_ref()
		.filter(|_| editor.shows)
		.map(|(_, d)| d)
	else {
		return false;
	};
	let Some(code) = editor.view.as_mut().and_then(|v| v.code_mut()) else {
		return false;
	};
	code.open_find(ui, doc, stencil_code::find::Mode::Find, false);
	true
}

/// Searches block `id`'s shown file for `query` (scenarios).
pub fn search(app: &mut Tern, id: u64, query: &str) -> bool {
	let Some((ui, editor)) = split(app, id) else {
		return false;
	};
	let Some(doc) = editor
		.file
		.as_ref()
		.filter(|_| editor.shows)
		.map(|(_, d)| d)
	else {
		return false;
	};
	let Some(code) = editor.view.as_mut().and_then(|v| v.code_mut()) else {
		return false;
	};
	code.search(ui, doc, query, false, false);
	true
}

/// Gives block `id`'s shown view keyboard focus.
pub fn focus(app: &mut Tern, id: u64) {
	let Some((ui, editor)) = split(app, id) else {
		return;
	};
	if let Some(view) = editor.view.as_mut().filter(|_| editor.shows) {
		view.focus(ui);
	}
}

// -------------------------------------------------------------------- edit

/// Whether `path` of `origin`'s repository can be edited: a worktree file
/// that is not deleted there and has text to edit.
pub fn can_edit(app: &Tern, origin: &Origin, path: &str) -> bool {
	app.session.repos.get(&origin.root).is_some_and(|r| {
		r.snap.working.files.iter().find(|f| f.path == path).is_none_or(|f| f.unstaged != Some(Change::Deleted))
			// A binary or image change shown as a diff has nothing to edit as text.
			&& r.open
				.as_ref()
				.filter(|o| o.request.path == path)
				.and_then(|o| o.doc.as_deref())
				.is_none_or(|d| !d.binary && d.assets.is_none())
			// Another host's disk is not here to ask: its working tree
			// said the file is there.
			&& (!crate::session::hosts::on_this_machine(r.host)
				|| r.root.join(path).symlink_metadata().is_ok_and(|m| m.is_file()))
	})
}

/// Edit: opens worktree file `path` of `origin`'s repository in a file
/// block (beside, or the one already showing it), at the line the
/// block's whole file shows when it shows that file.
pub fn start(app: &mut Tern, origin: &Origin, path: &str) {
	if !can_edit(app, origin, path) {
		return;
	}
	let line = origin.block.and_then(|id| {
		let editor = editors(app, id)?;
		let marks = editor
			.marks
			.as_ref()
			.filter(|_| editor.shows && editor.file.as_ref().is_some_and(|(f, _)| f.path == path))?;
		u32::try_from(marks.line + 1).ok()
	});
	let path = stencil_files::proto::join(&origin.root.root, path.as_bytes());
	let file = FileRef { host: origin.root.host, path };
	crate::view::file::open(app, Open { file, line, col: None, how: Where::Default });
	app.render();
}

// --------------------------------------------------------------- scenarios

/// Whether block `id`'s shown file is fully presented: laid out, its
/// highlighting through and its git changes current (scenarios settle on
/// it).
pub fn settled(app: &Tern, id: u64) -> bool {
	let Some(e) = editors(app, id) else {
		return false;
	};
	let (Some(view), Some(doc)) = (e.view.as_ref(), e.doc()) else {
		return false;
	};
	let lit = doc.highlighter().is_none_or(|h| {
		let (known, lines) = h.progress();
		known >= lines
	});
	lit && view.git_settled(doc) && e.marks.is_some()
}

/// Block `id`'s file view's part of the `state` JSON.
pub fn state(app: &Tern, id: u64) -> Value {
	let Some(e) = editors(app, id) else {
		return Value::Null;
	};
	json!({
		"shows": if e.shows { "file" } else { "none" },
		"lines": e.marks.as_ref().map(|m| m.lines),
		"changes": e.marks.as_ref().map(|m| m.hunks.len()),
	})
}

// -------------------------------------------------------------- the host

/// Whether view id `id` is a git block's: its whole file (the block's id)
/// or one side of its media compare ([`diff::media::owner`]). Tern's
/// [`EditorHost`](stencil_editor::EditorHost) impl hands these to this
/// module.
pub fn hosts(app: &Tern, id: u64) -> bool {
	app.stage.git(id).is_some()
		|| diff::media::owner(id).is_some_and(|(block, _)| app.stage.git(block).is_some())
}

/// Block `id`'s view and shown document, for
/// [`EditorHost::editor`](stencil_editor::EditorHost::editor).
pub fn editor(app: &mut Tern, id: u64) -> Option<EditorMut<'_, Tern>> {
	let (ui, editor) = split(app, id)?;
	let shows = editor.shows;
	let view = editor.view.as_mut()?;
	let doc = editor
		.file
		.as_mut()
		.filter(|_| shows)
		.map(|(_, d)| DocMut::from(d));
	Some(EditorMut { ui, view, doc })
}

/// A bar or key action of block `id`'s view: wrap toggles the diff's
/// (the view is read-only; nothing else applies).
pub fn action(app: &mut Tern, id: u64, action: FileAction) {
	if matches!(action, FileAction::ToggleWrap) {
		diff::toggle_wrap(app, id);
	}
}

/// The context menu of view `id` at viewport (`x`, `y`): a media side's
/// image menu, or the whole file's text menu (Copy, Select all, Find
/// selection).
pub fn menu(app: &mut Tern, id: u64, x: f32, y: f32, at: MenuContext) {
	if let MenuContext::Image { pixel } = at {
		diff::media::menu(app, id, x, y, pixel.is_some());
		return;
	}
	let MenuContext::Text { selection, .. } = at else {
		return;
	};
	let run = move |what: ContextCommand| move |app: &mut Tern| context_command(app, id, what);
	let mut items = Vec::new();
	if selection {
		items.push(
			MenuItem::new("Copy")
				.lead(Icon::Copy)
				.sub(crate::view::menus::spelled("cmd+c"))
				.on_click(run(ContextCommand::Copy)),
		);
	}
	items.push(
		MenuItem::new("Select all")
			.sub(crate::view::menus::spelled("cmd+a"))
			.on_click(run(ContextCommand::SelectAll)),
	);
	items.push(MenuItem::separator());
	items.push(
		MenuItem::new("Find selection")
			.lead(Icon::Search)
			.sub(crate::view::menus::spelled("cmd+e"))
			.on_click(run(ContextCommand::FindSelection)),
	);
	crate::view::menus::open_at(app, x, y, items);
}

/// Whether the host keeps `press` from the focused view: ⌥↑ / ⌥↓ over a
/// git block's whole file step through its changes.
pub fn keeps(app: &Tern, press: &KeyPress) -> bool {
	let KeyPress { key, mods, .. } = press;
	mods.alt
		&& !mods.primary
		&& !mods.secondary
		&& matches!(key, Key::Up | Key::Down)
		&& app.stage.gits().any(|(_, v)| {
			v.editor.shows
				&& v
					.editor
					.view
					.as_ref()
					.is_some_and(|f| f.contains_focus(&app.ui))
		})
}

/// Block `id`'s caret or selection moved: the header's change position and
/// the minimap follow.
pub fn selection_changed(app: &mut Tern, id: u64) {
	marks(app, id);
}

/// The hover bar's Stage on block `id`'s worktree file: stages `hunk`.
pub fn stage(app: &mut Tern, id: u64, hunk: String) {
	let Some(path) = editors(app, id)
		.and_then(|e| e.file.as_ref().filter(|_| e.shows))
		.map(|(f, _)| f.path.clone())
	else {
		return;
	};
	if let Some(origin) = Origin::block(app, id) {
		super::run(app, &origin, Op::StageHunk { path, hunk });
		app.render();
	}
}

/// Typing into block `id`'s read-only file: flashes the lock and, once
/// per file, says how to edit it.
pub fn refused(app: &mut Tern, id: u64) {
	let Some((rev, path)) = editors(app, id)
		.and_then(|e| e.file.as_ref())
		.map(|(f, _)| (f.rev.clone(), f.path.clone()))
	else {
		return;
	};
	let Some((ui, editor)) = split(app, id) else {
		return;
	};
	if let Some(view) = &editor.view {
		view.flash_lock(ui);
	}
	if editor.told.as_deref() == Some(path.as_str()) {
		return;
	}
	editor.told = Some(path.clone());
	let worktree = rev == Rev::Worktree;
	let editable = Origin::block(app, id).is_some_and(|o| can_edit(app, &o, &path));
	let (text, sub) = if worktree && editable {
		(String::from("Read-only view"), String::from("Press E to edit the file"))
	} else {
		(String::from("This version is read-only"), read_only_reason(&rev))
	};
	app.session.repos.notes.push(Level::Info, text, sub);
	app.render();
}
