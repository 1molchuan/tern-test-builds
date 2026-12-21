//! The rows: a scroller over a uniform virtual container (`.kd-space`) whose
//! demand includes the viewport and any held rows. The slot belongs to the
//! document; its keyed row keeps its controls while cursor, picks and hits
//! move.
//!
//! Lines are split into spans at token, intraline-mark and find-hit
//! boundaries; tokens come from a background highlight [`Job`], so rows
//! first show plain and re-render as their spans land. While a diff streams
//! in, the new side shows as a provisional whole-file view, unless the same
//! file and trees showed a diff already (a reload, or another whitespace
//! mode): that one stays until the new one arrives. The whole file
//! itself (File mode) is the read-only code view
//! ([`crate::view::git::editor`]), shown in place of the rows. Long lines
//! scroll sideways together (a shared offset applied to every row's text)
//! while the gutters stay put — or, with wrap on, split into fixed-width
//! segments that each take a visual row. Media changes show their sides
//! ([`super::media`]) instead of rows. Presses on a gutter pick rows (Shift
//! extends, ⌘ toggles, dragging picks a range) for line staging in a
//! working-tree diff, and to copy or send to an agent anywhere; a
//! right-click on picked rows opens the rows menu. [`selected`] reads which
//! rows and sides the text selection covers.
//!
//! The unchanged lines outside the hunks fold into gap rows whose buttons
//! (and Z / ⇧Z around the current hunk) reveal them, read from the diff's
//! streamed sides (the worktree file, index or commit blobs, local or on a
//! remote host) once they agree with the diff; the revealed lines stay
//! while the same file and trees reload.
//!
//! A review (`git::review`) reads with a line cursor (`.kc`): one visual
//! row of the open file's diff that ↓ / ↑ move ([`move_cursor`]) and a
//! press puts under the pointer. A file it opens lands the cursor where the
//! review asks ([`land`], [`Land`]) once its diff shows; the cursor stays on
//! its row while the same file and side reload, and goes with them.

use std::{
	collections::{BTreeMap, BTreeSet},
	hash::{Hash, Hasher},
	rc::Rc,
	sync::Arc,
	time::Duration,
};

use stencil_diff::layout::{self, Expand, Layout, Region, Reveal, STEP, Side, Vis};
use stencil_git::{
	model::{DiffDoc, FileDoc, Hunk, Line, Rev, RowKind, Scope, short},
	repo::{Lines, Open, OpenMode, RowAction},
};
use stencil_highlight::{Grammar, Job, Spans};
use stencil_i18n::tr;
use stencil_kit::{IconButton, MenuItem};
use stencil_math::{Size, Vec2};
use stencil_ui::{
	Document, Event, ItemSelection, NodeId, PointerButton, ScrollBehavior, Tag,
	css::{Length, Property as P, Transform},
	ui,
};
use tern_icons::Icon;

use super::{comments, font, minimap, model, snippet::Picked, split, surface, surface_mut};
use crate::{
	reviews::{self, Comment, Lines as Target},
	view::{
		Tern,
		git::{self, Origin, dialog, editor, fmt, menus, patch_view},
		touch::{self, Haptic},
	},
};

/// Glyph advance of the mono font per px of font size.
const ADVANCE: f32 = 0.6;

/// What the body shows.
#[derive(Clone, Debug)]
enum Show {
	/// Waiting for the worker.
	Loading,
	/// Loading failed.
	Error(String),
	/// Binary content: nothing to compare.
	Binary,
	/// Nothing to show: title and hint.
	Empty(std::borrow::Cow<'static, str>, std::borrow::Cow<'static, str>),
	/// A diff.
	Diff(Rc<DiffDoc>),
	/// A whole file.
	File(Rc<FileDoc>),
	/// The new side of the diff streaming in under this job ticket and run
	/// ([`stencil_git::repo::Sides::key`]; provisional whole-file view).
	Stream((u64, u32)),
	/// A media or binary change: its sides as previews and cards.
	Assets(Rc<DiffDoc>),
}

impl Show {
	/// A diff and a file are immutable revisions. Keep the actual source
	/// alive, not just its address (which a subsequent load could reuse).
	fn same_source(&self, other: &Self) -> bool {
		match (self, other) {
			(Self::Loading, Self::Loading) | (Self::Binary, Self::Binary) => true,
			(Self::Error(a), Self::Error(b)) => a == b,
			(Self::Empty(a, b), Self::Empty(c, d)) => a == c && b == d,
			(Self::Diff(a), Self::Diff(b)) | (Self::Assets(a), Self::Assets(b)) => Rc::ptr_eq(a, b),
			(Self::File(a), Self::File(b)) => Rc::ptr_eq(a, b),
			(Self::Stream(a), Self::Stream(b)) => a == b,
			_ => false,
		}
	}
}

/// The file and side a diff shows (`DiffRequest`'s path and scope): what a
/// line cursor and a landing belong to.
type Owner = (String, Scope);

/// Where a line cursor lands once its file's diff shows ([`land`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Land {
	/// The first row.
	Top,
	/// The last row.
	Bottom,
	/// The first changed line of hunk `.0` (clamped to the last).
	Change(usize),
	/// The first changed line of the last hunk.
	LastChange,
}

/// What a step of the line cursor did ([`move_cursor`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
	/// It moved (or, there being none, started on the first row in view).
	Moved,
	/// It would leave the rows (or the change shows none: media, binary,
	/// metadata only).
	Off,
	/// The diff is still loading.
	Waiting,
}

/// The line cursor: a visual row of one file's diff.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Cursor {
	/// The file and side it is in.
	owner: Owner,
	/// Its visual row.
	vis:   usize,
}

/// A text run per rendered side. These are the selection and horizontal
/// pan targets of the mounted slot, not a second list of mounted rows.
#[derive(Clone, Copy, Default)]
struct Runs {
	old: Option<NodeId>,
	new: Option<NodeId>,
}

/// The layout, text and spans read by the viewport.
#[derive(Default)]
struct RowData {
	/// The loaded revision or provisional stream.
	source:      Option<Show>,
	/// Changes when a different source is installed. Hunk actions refer
	/// to this revision's diff rows, never a visual position.
	revision:    u64,
	/// A reshape may re-segment lines or rewrap a comment without
	/// replacing the underlying file.
	shape:       u64,
	/// Visual rows.
	layout:      Layout,
	/// How to interpret revealed context and measure the two halves.
	split:       bool,
	/// Measured width when wrapping code or comment text.
	width:       Option<u32>,
	/// Revision of the review comments placed in this layout.
	annotations: Option<u64>,
	/// The new side of the streaming diff shown (provisional file view).
	stream:      Option<Lines>,
	/// Background highlighting of what is shown.
	hl:          Option<Hl>,
	/// Row height (px).
	rh:          f32,
	/// Glyph advance (px).
	cw:          f32,
	/// The text size over the default (`--tn-zoom`, which the rows' paddings,
	/// markers and hunk buttons multiply in the sheet): the constants
	/// mirroring them scale by it.
	pad:         f32,
	/// Longest line (bytes).
	wide:        usize,
	/// Word wrap: characters per visual row (0: no wrap).
	cols:        usize,
	/// Word wrap: each visual row's segment of its line.
	seg:         Vec<u32>,
	/// The comments under the lines ([`Vis::Note`] rows), by note index.
	notes:       Vec<NoteRow>,
}

/// Row state.
#[derive(Default)]
pub struct Body {
	/// The rows' render inputs.
	data:    RowData,
	/// A gutter drag: its anchor diff row and the row last reached.
	drag:    Option<(usize, usize)>,
	/// The unchanged lines revealed around the hunks, and for which file.
	fold:    Fold,
	/// The diff's whole sides (old, new) once they agree with it: the text
	/// of revealed context.
	sides:   Option<[Lines; 2]>,
	/// The diff's unchanged regions (none without `sides`).
	regions: Vec<Region>,
	/// The line cursor (a review's).
	cursor:  Option<Cursor>,
	/// Where the cursor lands once this file's diff shows.
	land:    Option<(Owner, Land)>,
}

/// A review's comment shown under its lines ([`Vis::Note`] rows): its
/// header row, then a row per line of its text.
#[derive(Clone, Debug)]
struct NoteRow {
	/// Its id ([`Comment::id`]).
	id:       u64,
	/// The lines it is on now ([`Comment::locate`]).
	lines:    (u32, u32),
	/// Its text, wrapped to the rows.
	text:     Vec<String>,
	/// When it was written (Unix seconds).
	at:       i64,
	/// Its line reads otherwise now and was not found nearby.
	outdated: bool,
}

/// Expanded context: the lines revealed around one file's hunks.
#[derive(Default)]
struct Fold {
	/// The file and trees they belong to (another one starts folded).
	owner:   Option<(String, Scope)>,
	/// The revealed lines.
	reveal:  Reveal,
	/// A reveal changed the set of visual rows since layout.
	changed: bool,
}

impl Body {
	/// Row height (px).
	pub const fn row_height(&self) -> f32 {
		self.data.rh
	}

	/// Changes when a different source is installed.
	pub(super) const fn revision(&self) -> u64 {
		self.data.revision
	}

	/// Visual rows.
	pub const fn layout(&self) -> &Layout {
		&self.data.layout
	}

	/// The diff shown.
	pub fn doc_ref(&self) -> Option<&DiffDoc> {
		match self.data.source.as_ref()? {
			Show::Diff(doc) => Some(doc),
			_ => None,
		}
	}

	/// The lines comment `id` shows on, while it shows.
	pub(super) fn note_lines(&self, id: u64) -> Option<(u32, u32)> {
		self.data.notes.iter().find(|n| n.id == id).map(|n| n.lines)
	}
}

/// What a highlight job was fed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HlSource {
	/// Both whole sides of the diff streamed under this ticket and run
	/// (stream 0 old, 1 new, by line number).
	Sides((u64, u32)),
	/// A source revision's hunks, each side restarting at every hunk.
	Hunks(u64),
}

/// The background highlighting of what the body shows.
struct Hl {
	/// The job.
	job:    Job,
	/// What it was fed.
	source: HlSource,
	/// `Sides`: the lines fed so far, old and new.
	sides:  [Lines; 2],
	/// `Hunks`: each diff row's line index on the old and new stream
	/// (`u32::MAX` without a line).
	rows:   Vec<[u32; 2]>,
}

impl Hl {
	/// Starts a job for `path`.
	fn start(app: &Tern, path: &str, source: HlSource) -> Self {
		Self {
			job: {
				let wake = stencil_thread::Wake::Later(app.session.repos.waker().clone());
				Job::start(Grammar::Path(path.to_owned()), wake)
			},
			source,
			sides: [Lines::default(), Lines::default()],
			rows: Vec::new(),
		}
	}

	/// Feeds the chunks of `old` and `new` not fed yet (a `Sides` job).
	fn feed_sides(&mut self, old: &Lines, new: &Lines) {
		for (stream, (fed, now)) in self.sides.iter_mut().zip([old, new]).enumerate() {
			if fed.len() == now.len() {
				continue;
			}
			for chunk in &now.chunks()[fed.chunks().len()..] {
				self.job.push(stream, Arc::clone(chunk));
			}
			fed.clone_from(now);
		}
	}

	/// Feeds `doc`'s hunks (a `Hunks` job) and indexes its rows.
	fn feed_hunks(&mut self, doc: &DiffDoc) {
		let mut next = [0u32; 2];
		let mut lines: [Vec<String>; 2] = [Vec::new(), Vec::new()];
		self.rows = Vec::with_capacity(doc.rows.len());
		for row in &doc.rows {
			if row.kind == RowKind::Hunk {
				for (stream, lines) in lines.iter_mut().enumerate() {
					self.job.push(stream, Arc::from(std::mem::take(lines)));
					self.job.reset(stream);
				}
			}
			let mut index = [u32::MAX; 2];
			for (stream, line) in [&row.old, &row.new].into_iter().enumerate() {
				if let Some(line) = line {
					index[stream] = next[stream];
					next[stream] += 1;
					lines[stream].push(line.text.clone());
				}
			}
			self.rows.push(index);
		}
		for (stream, lines) in lines.into_iter().enumerate() {
			self.job.push(stream, Arc::from(lines));
		}
	}

	/// The spans of `line` at diff row `row` on the old (`new == false`)
	/// or new side, once highlighted.
	fn row_spans(&self, row: usize, line: &Line, new: bool) -> Option<&Spans> {
		let stream = usize::from(new);
		match self.source {
			HlSource::Sides(_) => {
				let at = (line.no as usize).checked_sub(1)?;
				// A side that differs from the diff's text (a clean filter,
				// an LFS pointer) is left plain.
				(self.sides[stream].get(at) == Some(line.text.as_str()))
					.then(|| self.job.spans(stream, at))
					.flatten()
			},
			HlSource::Hunks(_) => {
				let at = *self.rows.get(row)?.get(stream)?;
				self.job.spans(stream, at as usize)
			},
		}
	}

	/// Whether it highlights the whole sides (lines outside the hunks get
	/// spans too).
	const fn whole(&self) -> bool {
		matches!(self.source, HlSource::Sides(_))
	}

	/// The spans of line `line` (0-based) of the whole old (`new == false`)
	/// or new side, once highlighted.
	fn line_spans(&self, line: usize, new: bool) -> Option<&Spans> {
		match self.source {
			HlSource::Sides(_) => self.job.spans(usize::from(new), line),
			HlSource::Hunks(_) => None,
		}
	}
}

/// One pull and one typed action receiver for the lifetime of the surface.
/// Borrow the session once per demand, not once per row: picks and search
/// hits stay in the repository even for a selection spanning the whole file.
pub(super) fn install(ui: &mut Document, root: NodeId, space: NodeId, id: u64) {
	ui.set_uniform_items(space, ItemSelection::Widget, 0, 0.0);
	ui.on_item_demand(space, move |doc, space| {
		// A source-only refresh was already bound by sync. A new demand
		// needs the repository borrow after the current document pass.
		if !doc.items_pending(space) {
			return;
		}
		// The fill patches only the rows asked for.
		crate::view::defer_tracked(doc, move |app| {
			if app.ui.contains(space) && app.ui.items_pending(space) {
				fill(app, id);
			}
		});
	});
	ui.on_action::<RowsAction>(root, move |doc, action| {
		let action = action.clone();
		crate::view::defer(doc, move |app| match action {
			RowsAction::ExpandGap { revision, run, how } => {
				if surface(app, id).is_some_and(|d| d.body.data.revision == revision) {
					expand_gap(app, id, run, how);
				}
			},
			RowsAction::ApplyHunk { revision, header, action } => {
				apply_hunk(app, id, revision, header, action);
			},
			RowsAction::NoteMenu { comment, anchor } => note_menu(app, id, comment, anchor),
			RowsAction::Comment { shape, idx, old } => {
				if surface(app, id).is_some_and(|d| d.body.data.shape == shape) {
					comments::on_row(app, id, idx, old);
				}
			},
			RowsAction::OpenFile => {
				if let (Some(origin), Some(o)) = (Origin::block(app, id), super::open(app, id)) {
					let path = o.request.path.clone();
					menus::open_default(app, &origin, &path);
				}
			},
		});
		true
	});
}

/// A closed surface has no demand. The uniform model and its renderer
/// survive closing and reopening a file.
pub fn reset(app: &mut Tern, id: u64) {
	super::media::clear(app, id);
	super::rendered::reset(app, id);
	let Some((ui, diff)) = split(app, id) else {
		return;
	};
	let n = diff.n;
	let data = RowData {
		revision: diff.body.data.revision + 1,
		shape: diff.body.data.shape + 1,
		..RowData::default()
	};
	diff.body = Body { data, ..Body::default() };
	ui.set_uniform_items(n.space, ItemSelection::Widget, 0, 0.0);
	let _ = ui.take_state::<ScrollData>(n.scroll);
	minimap::clear(ui, diff);
	fill(app, id);
	state(app, id, None);
	cols(app, id);
}

/// Inline controls and the phone's pinned hunk share the same receiver.
#[derive(Clone, Debug)]
pub(super) enum RowsAction {
	/// Open the binary card in the default application.
	OpenFile,
	/// Reveal `how` of the folded run of new lines `run`.
	ExpandGap { revision: u64, run: std::ops::Range<u32>, how: Expand },
	/// Stage, unstage or discard the changed rows of hunk `header`.
	ApplyHunk { revision: u64, header: usize, action: RowAction },
	/// Compose on a line of this visual layout.
	Comment { shape: u64, idx: usize, old: bool },
	/// Open the saved comment's action menu under `anchor`.
	NoteMenu { comment: u64, anchor: NodeId },
}

fn note_menu(app: &mut Tern, id: u64, comment: u64, anchor: NodeId) {
	if !app.ui.contains(anchor) {
		return;
	}
	let run = |action: fn(&mut Tern, u64, u64)| {
		move |doc: &mut Document| crate::view::defer(doc, move |app| action(app, id, comment))
	};
	menus::toggle_below(app, anchor, vec![
		MenuItem::new(tr!("git.diff_body.ask_an_agent_about_it"))
			.lead(Icon::Sparkle)
			.on_click(run(comments::ask_comment)),
		MenuItem::new(tr!("git.diff_body.edit_comment"))
			.lead(Icon::Pen)
			.on_click(run(comments::edit)),
		MenuItem::separator(),
		MenuItem::new(tr!("git.diff_body.delete_comment"))
			.lead(Icon::Trash)
			.danger()
			.on_click(run(comments::delete)),
	]);
}

/// What block `id`'s open file's body shows.
fn show(app: &Tern, id: u64) -> Option<Show> {
	let open = super::open(app, id)?;
	if let Some(error) = &open.error {
		return Some(Show::Error(error.clone()));
	}
	// The phone has no column bar to say the changes are still loading, and
	// a provisional file there reads as one without changes: it keeps the
	// skeleton until the diff arrives.
	let phone = crate::view::phone::on(app);
	let pending = || {
		if phone {
			Show::Loading
		} else {
			streaming(open)
		}
	};
	let of_doc = |doc: &Rc<DiffDoc>| {
		if doc.assets.is_some() {
			Show::Assets(Rc::clone(doc))
		} else if doc.binary {
			Show::Binary
		} else if doc.rows.is_empty() {
			Show::Empty(
				tr!("git.diff_body.no_textual_changes"),
				tr!("git.diff_body.only_the_file_mode_or_metadata"),
			)
		} else {
			Show::Diff(Rc::clone(doc))
		}
	};
	Some(match open.mode {
		OpenMode::Diff => open.diff().map_or_else(pending, of_doc),
		OpenMode::File => open.file.as_ref().map_or(Show::Loading, |f| {
			if f.binary {
				Show::Binary
			} else if f.text.is_empty() {
				Show::Empty(
					tr!("git.diff_body.empty_file"),
					tr!("git.diff_body.this_revision_of_the_file_has"),
				)
			} else {
				Show::File(Rc::clone(f))
			}
		}),
		OpenMode::History => match (&open.history, &open.picked) {
			(Some(h), _) if h.is_empty() => Show::Empty(
				tr!("git.diff_body.no_history"),
				tr!("git.diff_body.no_commit_touches_this_file_yet"),
			),
			(Some(_), Some(commit)) => open
				.doc
				.as_ref()
				.filter(|d| {
					d.request.path == open.request.path
						&& d.request.scope == Scope::Commit(commit.clone())
				})
				.map_or_else(pending, of_doc),
			_ => Show::Loading,
		},
	})
}

/// While the open diff streams in: its new side so far (provisional file
/// view), else the skeleton (nothing yet, or binary / oversized content).
const fn streaming(open: &Open) -> Show {
	match &open.sides {
		Some(s) if !s.doc && !s.progress.binary && !s.progress.too_large && !s.new.is_empty() => {
			Show::Stream(s.key())
		},
		_ => Show::Loading,
	}
}

/// Block `id`'s open diff's whole sides (old, new) and the unchanged regions
/// they give `doc`: once they finished streaming for it and read as its
/// lines do.
fn whole_sides(app: &Tern, id: u64, doc: &DiffDoc) -> Option<([Lines; 2], Vec<Region>)> {
	let s = super::open(app, id)?.sides.as_ref()?;
	let p = s.progress;
	if !s.doc || !p.done() || p.binary || p.too_large {
		return None;
	}
	if !model::agrees(doc, |i| s.old.get(i), |i| s.new.get(i)) {
		tracing::debug!(path = %doc.request.path, "diff sides differ from the diff: no context to expand");
		return None;
	}
	let len = |lines: &Lines| u32::try_from(lines.len()).unwrap_or(u32::MAX);
	let regions = model::regions(doc, len(&s.old), len(&s.new));
	Some(([s.old.clone(), s.new.clone()], regions))
}

/// Whether block `id`'s body last showed decided content: not the loading
/// skeleton nor a diff still streaming in.
pub fn decided(app: &Tern, id: u64) -> bool {
	surface(app, id)
		.and_then(|d| d.body.data.source.as_ref())
		.is_some_and(|s| !matches!(s, Show::Loading | Show::Stream(_)))
}

/// Rebuilds block `id`'s rows when their content changed, then applies a
/// pending seek and fills the viewport.
pub fn sync(app: &mut Tern, id: u64) {
	let Some(show) = show(app, id) else {
		return;
	};
	let Some(open) = super::open(app, id) else {
		return;
	};
	let Some(diff) = surface(app, id) else {
		return;
	};
	let b = &diff.body;
	let n = diff.n;
	let changed_file = b
		.fold
		.owner
		.as_ref()
		.is_none_or(|(path, scope)| *path != open.request.path || *scope != open.request.scope);
	let content_changed = b
		.data
		.source
		.as_ref()
		.is_none_or(|old| !old.same_source(&show));
	let is_diff = matches!(show, Show::Diff(_));
	let split_rows = is_diff && super::splits(app);
	let wrap = is_diff && super::wraps(app);
	let annotations = is_diff.then(|| annotations(app, id)).flatten();
	let width = (wrap || annotations.is_some()).then(|| wrap_width(app.ui.client_size(n.scroll)));
	let size = font(app);
	let pick = picks(open, crate::view::phone::on(app));
	let rebuilt = content_changed
		|| changed_file
		|| b.fold.changed
		|| b.data.split != split_rows
		|| b.data.annotations != annotations
		|| b.data.width != width
		|| (b.data.cols > 0) != wrap
		|| b.data.cw != f32::from(size) * ADVANCE;
	if changed_file {
		let owner = (open.request.path.clone(), open.request.scope.clone());
		if let Some(diff) = surface_mut(app, id) {
			diff.body.fold = Fold { owner: Some(owner), ..Fold::default() };
		}
	}
	if rebuilt {
		rebuild(app, id, &show, content_changed, width, annotations);
	}
	if let Show::Stream(_) = show {
		grow(app, id);
	}
	update_scroll(app, id, pick, content_changed);
	highlight(app, id, &show, content_changed);
	super::rendered::sync(app, id, matches!(show, Show::Diff(_)));
	if let Show::File(file) = &show {
		if rebuilt {
			// Release the old demand even if the scroller is now hidden.
			fill(app, id);
			editor::remark(app, id);
		}
		editor::show_file(app, id, file);
		// The code view keeps its own place.
		if let Some(open) = git::repo_mut(app, id).and_then(|r| r.open.as_mut()) {
			open.seek = None;
		}
		return;
	}
	if editor::shown(app, id) {
		editor::hide(app, id);
	}
	seek(app, id);
	land_now(app, id);
	fill(app, id);
	minimap::marks(app, id);
}

/// Comments are repository data and may change in a sibling review. Hash
/// the borrowed file subset, never a copy of the comment texts.
fn annotations(app: &Tern, id: u64) -> Option<u64> {
	if !git::review::is(app, id) {
		return None;
	}
	let view = git::view(app, id)?;
	let notes = app.session.reviews.get(&view.root)?;
	let source = git::review::notes_source(app, id);
	let path = &super::open(app, id)?.request.path;
	let mut comments = notes
		.on(&source, path)
		.filter(|c| c.lines.is_some())
		.peekable();
	comments.peek()?;
	let mut h = stencil_hash::hasher();
	for comment in comments {
		comment.hash(&mut h);
	}
	Some(h.finish())
}

/// File comments live above the body: a binary diff has no visual rows.
pub(super) fn file_notes(app: &mut Tern, id: u64) {
	let source = git::review::is(app, id).then(|| git::review::notes_source(app, id));
	let Tern { ui, stage, session, .. } = app;
	let Some(view) = stage.registered_mut::<git::GitView>(id) else {
		return;
	};
	let slot = super::child(ui, view.diff.n.root, "kd-file-notes");
	let notes = source.as_ref().and_then(|source| {
		let open = session.repos.get(&view.root)?.open.as_ref()?;
		let notes = session.reviews.get(&view.root)?;
		(open.mode == OpenMode::Diff).then(|| notes.on(source, &open.request.path))
	});
	let comments = notes.into_iter().flatten().filter(|c| c.lines.is_none());
	ui!(patch ui, slot =>
		<div class="kd-file-notes">
			for (comment, c) in comments.map(|c| (c.id, c)), key = comment {
				<div class="kd-file-note">
					<div class="kd-nh">
						<i:message class="kd-ni"/>
						<span class="kd-nw">{tr!("git.diff_sheets.whole_file")}</span>
						<span class="kd-nd">{fmt::short_date(c.at, fmt::now())}</span>
						<button class="icon-btn kd-nb" type="button" aria-haspopup="menu"
							aria-label={tr!("git.toolbar.more_actions")}
							title={tr!("git.toolbar.more_actions")}
							on:click={move |doc: &mut Document, ev: &mut Event| {
								doc.emit(ev.current, RowsAction::NoteMenu { comment, anchor: ev.current });
							}}><i:more/></button>
					</div>
					<div class="kd-file-text">{c.text.as_str()}</div>
				</div>
			}
		</div>
	);
}

/// The file and side block `id` has open.
fn owner(app: &Tern, id: u64) -> Option<Owner> {
	super::open(app, id).map(|o| (o.request.path.clone(), o.request.scope.clone()))
}

/// Lands block `id`'s line cursor at `land` once the open file's diff
/// shows (now, when it does): the review's way into a file, and to a
/// change in it.
pub fn land(app: &mut Tern, id: u64, land: Land) {
	let Some(owner) = owner(app, id) else {
		return;
	};
	if let Some(diff) = surface_mut(app, id) {
		diff.body.land = Some((owner, land));
	}
}

/// Whether a landing waits for block `id`'s open file.
pub fn landing(app: &Tern, id: u64) -> bool {
	let owner = owner(app, id);
	surface(app, id)
		.and_then(|d| d.body.land.as_ref())
		.is_some_and(|(o, _)| Some(o) == owner.as_ref())
}

/// Applies block `id`'s pending landing once the diff it waits for shows
/// (one for a file no longer open is dropped): the cursor goes to its row
/// and the rows scroll to it; a change becomes the current hunk.
fn land_now(app: &mut Tern, id: u64) {
	let owner = owner(app, id);
	let Some(b) = surface_mut(app, id).map(|d| &mut d.body) else {
		return;
	};
	let Some((who, land)) = b.land.clone() else {
		return;
	};
	if Some(&who) != owner.as_ref() {
		b.land = None;
		return;
	}
	let Some(hunks) = b
		.doc_ref()
		.filter(|d| d.request.path == who.0 && d.request.scope == who.1)
		.map(|d| d.hunks.len())
	else {
		return;
	};
	b.land = None;
	let len = b.data.layout.len();
	if len == 0 {
		b.cursor = None;
		return;
	}
	let change = match land {
		Land::Change(h) => Some(h.min(hunks.saturating_sub(1))),
		Land::LastChange => Some(hunks.saturating_sub(1)),
		Land::Top | Land::Bottom => None,
	};
	let header = change.and_then(|h| {
		b.data
			.layout
			.vis
			.iter()
			.position(|v| matches!(v, Vis::Hunk { hunk, .. } if *hunk == h))
	});
	let vis = match (land, header) {
		(Land::Bottom, _) => len - 1,
		(_, Some(header)) => first_change(b, header),
		_ => 0,
	};
	b.cursor = Some(Cursor { owner: who, vis });
	if let (Some(h), Some(_)) = (change, header)
		&& let Some(open) = git::repo_mut(app, id).and_then(|r| r.open.as_mut())
	{
		open.hunk = h;
	}
	match (land, header) {
		(Land::Top, _) => {
			if let Some(scroll) = surface(app, id).map(|d| d.n.scroll) {
				app.ui.scroll_to(scroll, 0.0, 0.0, ScrollBehavior::Instant);
			}
		},
		(_, Some(header)) => scroll_to_vis(app, id, header),
		_ => reveal(app, id, vis),
	}
}

/// The first changed row of the hunk whose header is visual row `header`
/// (the header itself when it shows none).
fn first_change(b: &Body, header: usize) -> usize {
	let Some(doc) = b.doc_ref() else {
		return header;
	};
	b.data.layout.vis[header + 1..]
		.iter()
		.take_while(|v| !matches!(v, Vis::Hunk { .. }))
		.position(|v| v.row().is_some_and(|r| model::is_change(doc.rows[r].kind)))
		.map_or(header, |at| header + 1 + at)
}

/// Moves block `id`'s line cursor `delta` rows, keeping it in view; one
/// not on the open file starts on the first row in view instead. The hunk
/// it enters becomes the current one.
pub fn move_cursor(app: &mut Tern, id: u64, delta: isize) -> Step {
	let Some(owner) = owner(app, id) else {
		return Step::Waiting;
	};
	if !decided(app, id) {
		return Step::Waiting;
	}
	let Some(diff) = surface(app, id) else {
		return Step::Waiting;
	};
	let (scroll, b) = (diff.n.scroll, &diff.body);
	let len = b.data.layout.len();
	if b.doc_ref().is_none() || len == 0 {
		return Step::Off;
	}
	let at = b
		.cursor
		.as_ref()
		.filter(|c| c.owner == owner)
		.map(|c| c.vis.min(len - 1));
	let vis = match at {
		Some(at) => match at.checked_add_signed(delta).filter(|&to| to < len) {
			Some(to) => to,
			None => return Step::Off,
		},
		None if b.data.rh > 0.0 => {
			let top = app.ui.node(scroll).scroll[1] / b.data.rh;
			#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a row index")]
			let row = top.max(0.0).ceil() as usize;
			row.min(len - 1)
		},
		None => 0,
	};
	let hunk = b.data.layout.vis[..=vis]
		.iter()
		.rev()
		.find_map(|v| match v {
			Vis::Hunk { hunk, .. } => Some(*hunk),
			_ => None,
		});
	if let Some(diff) = surface_mut(app, id) {
		diff.body.cursor = Some(Cursor { owner, vis });
	}
	if let Some(h) = hunk
		&& let Some(open) = git::repo_mut(app, id).and_then(|r| r.open.as_mut())
	{
		open.hunk = h;
	}
	reveal(app, id, vis);
	Step::Moved
}

/// The hunk block `id`'s line cursor is in or past (`Some(None)`: above
/// the first); `None` without a cursor on the open file.
pub fn cursor_hunk(app: &Tern, id: u64) -> Option<Option<usize>> {
	let owner = owner(app, id)?;
	let b = &surface(app, id)?.body;
	let at = b.cursor.as_ref().filter(|c| c.owner == owner)?.vis;
	let vis = b.data.layout.vis.get(..=at)?;
	Some(vis.iter().rev().find_map(|v| match v {
		Vis::Hunk { hunk, .. } => Some(*hunk),
		_ => None,
	}))
}

/// Scrolls block `id`'s rows the least that shows visual row `vis` with a
/// few rows around it.
fn reveal(app: &mut Tern, id: u64, vis: usize) {
	let Some(diff) = surface(app, id) else {
		return;
	};
	let (scroll, rh) = (diff.n.scroll, diff.body.data.rh);
	app.ui.after_layout(scroll, move |doc| {
		if !doc.contains(scroll) || rh <= 0.0 {
			return;
		}
		let h = doc.rect_now(scroll).raw().h;
		let top = doc.node(scroll).scroll[1];
		let y = vis as f32 * rh;
		let margin = (rh * 3.0).min(h / 3.0);
		let to = if y < top + margin {
			(y - margin).max(0.0)
		} else if y + rh > top + h - margin {
			y + rh - h + margin
		} else {
			return;
		};
		doc.scroll_to(scroll, 0.0, to, ScrollBehavior::Instant);
	});
}

/// Pulls newly highlighted batches of block `id` and re-renders the rows
/// they light.
pub fn poll(app: &mut Tern, id: u64) {
	let landed = surface_mut(app, id)
		.and_then(|d| d.body.data.hl.as_mut())
		.is_some_and(|h| h.job.sync());
	if landed {
		fill(app, id);
	}
}

/// Whether every row of block `id` in view has its syntax spans (or will
/// get none); `None` while no row shows.
pub fn lit(app: &Tern, id: u64) -> Option<bool> {
	let diff = surface(app, id)?;
	let space = diff.n.space;
	let band = app.ui.item_band(space, app.ui.mounted_items(space));
	let mut rows = band.indices().peekable();
	rows.peek()?;
	Some(rows.all(|i| {
		diff
			.body
			.data
			.layout
			.vis
			.get(i)
			.is_some_and(|&v| syntax(&diff.body, v) == (true, true))
	}))
}

/// Block `id`'s streaming diff gained lines: extends the provisional file
/// view.
fn grow(app: &mut Tern, id: u64) {
	let Tern { ui, stage, session, .. } = app;
	let Some(view) = stage.registered_mut::<git::GitView>(id) else {
		return;
	};
	let Some(new) = session
		.repos
		.get(&view.root)
		.and_then(|r| r.open.as_ref()?.sides.as_ref())
		.map(|s| &s.new)
	else {
		return;
	};
	let n = view.diff.n;
	let b = &mut view.diff.body;
	let Some(shown) = b.data.stream.as_mut() else {
		return;
	};
	if new.len() <= shown.len() {
		return;
	}
	let wide = new.chunks()[shown.chunks().len()..]
		.iter()
		.flat_map(|chunk| chunk.iter())
		.map(String::len)
		.fold(b.data.wide, usize::max);
	b.data.wide = wide;
	b.data
		.layout
		.vis
		.extend((shown.len()..new.len()).map(|line| Vis::File { line }));
	shown.clone_from(new);
	let gw = (b.layout_digits() as f32)
		.mul_add(b.data.cw, 14.0 * b.data.pad)
		.round();
	ui.style(n.root).var("--kd-gw", Length::Px(gw));
	ui.set_uniform_items(n.space, ItemSelection::Widget, b.data.layout.len(), b.data.rh);
	cols(app, id);
	minimap::rebuild(app, id);
}

/// Starts (or keeps) the highlight job for what `show` shows in block `id`
/// and feeds it the streamed lines it lacks. A diff aligned from the
/// streamed sides keeps the job that highlighted them while streaming, so
/// its rows light up with whole-file context and without starting over.
fn highlight(app: &mut Tern, id: u64, show: &Show, content_changed: bool) {
	let Some(open) = super::open(app, id) else {
		return;
	};
	let sides = open.sides.as_ref().map(|s| (s.key(), s.doc));
	let Some(data) = surface(app, id).map(|d| &d.body.data) else {
		return;
	};
	let current = data.hl.as_ref().map(|h| h.source);
	let want = if content_changed || current.is_none() {
		match show {
			Show::Stream(stream) => Some(HlSource::Sides(*stream)),
			Show::Diff(_) => Some(match sides {
				Some((stream, true)) => HlSource::Sides(stream),
				_ => HlSource::Hunks(data.revision),
			}),
			_ => None,
		}
	} else {
		current
	};
	let Some(want) = want else {
		if let Some(diff) = surface_mut(app, id) {
			diff.body.data.hl = None;
		}
		return;
	};
	if current != Some(want) {
		let mut hl = Hl::start(app, &open.request.path, want);
		if let (HlSource::Hunks(_), Show::Diff(doc)) = (want, show) {
			hl.feed_hunks(doc);
		}
		if let Some(diff) = surface_mut(app, id) {
			diff.body.data.hl = Some(hl);
		}
	}
	if let HlSource::Sides(stream) = want
		&& let Some(view) = app.stage.registered_mut::<git::GitView>(id)
		&& let Some(sides) = app
			.session
			.repos
			.get(&view.root)
			.and_then(|r| r.open.as_ref()?.sides.as_ref())
			.filter(|s| s.key() == stream)
		&& let Some(hl) = view.diff.body.data.hl.as_mut()
	{
		hl.feed_sides(&sides.old, &sides.new);
	}
}

/// Recompute geometry on a new document, fold edit or measurement. Search,
/// cursor and pick changes never invalidate this potentially large layout.
fn rebuild(
	app: &mut Tern,
	id: u64,
	show: &Show,
	content_changed: bool,
	width: Option<u32>,
	annotations: Option<u64>,
) {
	let _span = tracing::trace_span!("diff_layout", id).entered();
	let context = match show {
		Show::Diff(doc) if content_changed => whole_sides(app, id, doc),
		_ => None,
	};
	if content_changed
		&& surface(app, id).is_some_and(|d| matches!(d.body.data.source, Some(Show::Assets(_))))
	{
		super::media::clear(app, id);
	}
	let font = f32::from(font(app));
	let split_rows = matches!(show, Show::Diff(_)) && super::splits(app);
	let wrap = width.filter(|_| super::wraps(app));
	let source = annotations.map(|_| git::review::notes_source(app, id));
	let Tern { ui, stage, session, .. } = app;
	let Some(view) = stage.registered_mut::<git::GitView>(id) else {
		return;
	};
	let n = view.diff.n;
	let b = &mut view.diff.body;
	let split_changed = b.data.split != split_rows;
	b.data.rh = (font * 5.0 / 3.0).round();
	b.data.cw = font * ADVANCE;
	b.data.pad = font / f32::from(crate::settings::DEFAULT_FONT);
	b.data.width = width;
	b.data.annotations = annotations;
	b.data.split = split_rows;
	b.fold.changed = false;
	b.data.shape += 1;
	if content_changed {
		b.data.revision += 1;
		b.data.source = Some(show.clone());
		b.drag = None;
		(b.sides, b.regions) = context.map_or_default(|(sides, regions)| (Some(sides), regions));
		b.data.stream = None;
		b.data.wide = 0;
		b.data.layout = Layout::default();
		if let Show::Stream(_) = show
			&& let Some(lines) = session
				.repos
				.get(&view.root)
				.and_then(|r| r.open.as_ref()?.sides.as_ref())
				.map(|s| &s.new)
		{
			b.data.layout = layout::file(lines.len());
			b.data.wide = lines
				.chunks()
				.iter()
				.flat_map(|chunk| chunk.iter())
				.map(String::len)
				.max()
				.unwrap_or_default();
			b.data.stream = Some(lines.clone());
		}
	}
	b.data.seg.clear();
	b.data.cols = 0;
	b.data.notes.clear();
	if let Show::Diff(doc) = show {
		shape(b, doc, wrap);
		if let (Some(source), Some(notes), Some(width)) =
			(source, session.reviews.get(&view.root), width)
		{
			place_notes(b, doc, notes.on(&source, &doc.request.path), width);
		}
	}
	let rows = b.data.layout.len();
	let digits = b.layout_digits();
	let gw = (digits as f32)
		.mul_add(b.data.cw, 14.0 * b.data.pad)
		.round();
	ui.style(n.root)
		.var("--kd-fs", Length::Px(font))
		.var("--kd-rh", Length::Px(b.data.rh))
		.var("--kd-gw", Length::Px(gw));
	ui.set_uniform_items(n.space, ItemSelection::Widget, rows, b.data.rh);
	let text = matches!(show, Show::Diff(_) | Show::File(_) | Show::Stream(_));
	let view = n.view(ui);
	ui.toggle_class(view, "st", !text);
	ui.toggle_class(view, "split", split_rows);
	ui.toggle_class(view, "file", matches!(show, Show::File(_) | Show::Stream(_)));
	ui.toggle_class(view, "whole", matches!(show, Show::File(_)));
	// The whole file shows the code view's own rail.
	ui.toggle_class(n.body(ui), "nomini", !text || matches!(show, Show::File(_)));
	if content_changed {
		state(app, id, Some(show));
	}
	if content_changed || split_changed {
		cols(app, id);
	}
	minimap::rebuild(app, id);
}

fn update_scroll(app: &mut Tern, id: u64, pick: bool, reset: bool) {
	let Some((ui, diff)) = split(app, id) else {
		return;
	};
	let n = diff.n;
	let data = &diff.body.data;
	let kx = if reset || data.cols > 0 {
		0.0
	} else {
		ui.state::<ScrollData>(n.scroll).map_or_default(|s| s.kx)
	};
	ui.toggle_class(n.root, "wip", pick);
	ui.set_state(n.scroll, ScrollData {
		pick,
		wrapped: data.cols > 0,
		wide: data.wide,
		cw: data.cw,
		pad: data.pad,
		kx,
	});
}

/// The width (px) rows wrap to in a scroller of `size`.
#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a clamped px width")]
const fn wrap_width(size: Size) -> u32 {
	size.w.max(0.0).round() as u32
}

/// Apply folds and wrapping to the full layout, measuring the longest line
/// across both the diff and revealed context.
fn shape(b: &mut Body, doc: &DiffDoc, wrap: Option<u32>) {
	let split = b.data.split;
	let base = if split {
		model::split(doc)
	} else {
		model::unified(doc)
	};
	let base = if b.regions.is_empty() {
		base
	} else {
		model::unfold(doc, &base, &b.regions, &b.fold.reveal)
	};
	b.data.wide = doc
		.rows
		.iter()
		.flat_map(|r| [&r.old, &r.new])
		.flatten()
		.map(|l| l.text.len())
		.chain(
			base
				.vis
				.iter()
				.filter_map(|&v| b.ctx_text(v).map(|[o, n]| o.len().max(n.len()))),
		)
		.max()
		.unwrap_or_default();
	let Some(width) = wrap else {
		b.data.layout = base;
		return;
	};
	#[expect(clippy::cast_precision_loss, reason = "line-number digits and px widths are small")]
	let (gw, width) =
		((b.layout_digits() as f32).mul_add(b.data.cw, 14.0 * b.data.pad), width as f32);
	let (text, gutters) = if split {
		(width / 2.0, 18.0f32.mul_add(b.data.pad, gw))
	} else {
		(width, gw.mul_add(2.0, 18.0 * b.data.pad))
	};
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "clamped to at least 8"
	)]
	let cols = (24.0f32.mul_add(-b.data.pad, text - gutters) / b.data.cw.max(1.0))
		.floor()
		.max(8.0) as usize;
	let (layout, seg) = layout::wrap(&base, |v| match b.ctx_text(v) {
		Some([old, new]) if split => model::wrap_rows(old, cols).max(model::wrap_rows(new, cols)),
		Some([_, new]) => model::wrap_rows(new, cols),
		None => model::vis_rows(doc, v, cols),
	});
	b.data.layout = layout;
	b.data.seg = seg;
	b.data.cols = cols;
}

/// Puts `comments` under their lines ([`Vis::Note`] rows, [`NoteRow`]):
/// each under the last row showing a line up to the one it ends on now
/// ([`Target::locate`]; a folded gap holding it, when hidden), its text
/// wrapped to the available width.
fn place_notes<'a>(
	b: &mut Body,
	doc: &DiffDoc,
	comments: impl Iterator<Item = &'a Comment>,
	width: u32,
) {
	let known = model::known_lines(doc);
	let cols = note_cols(b, width, b.data.split);
	let mut inserts = Vec::new();
	for c in comments {
		let Some(lines) = &c.lines else { continue };
		let now = lines.locate(|no| side_text(b.sides.as_ref(), &known, lines.side, no));
		let (start, end) = now.unwrap_or((lines.start, lines.end));
		let after = b
			.data
			.layout
			.vis
			.iter()
			.rposition(|&v| model::side_line(doc, v, lines.side).is_some_and(|no| no <= end))
			.unwrap_or(0);
		let text = model::wrap_note(&c.text, cols);
		let rows = u32::try_from(text.len() + 1).unwrap_or(u32::MAX);
		inserts.push(layout::Insert { after, note: b.data.notes.len(), rows });
		b.data.notes.push(NoteRow {
			id: c.id,
			lines: (start, end),
			text,
			at: c.at,
			outdated: now.is_none(),
		});
	}
	inserts.sort_by_key(|i| i.after);
	(b.data.layout, b.data.seg) = layout::annotate(&b.data.layout, &b.data.seg, &inserts);
}

/// The text of line `no` on `side`: from the whole `sides` once they
/// streamed in, else the diff's own lines (`known`, [`model::known_lines`]).
fn side_text<'a>(
	sides: Option<&'a [Lines; 2]>,
	known: &[BTreeMap<u32, &'a str>; 2],
	side: reviews::Side,
	no: u32,
) -> Option<&'a str> {
	let new = usize::from(side == reviews::Side::New);
	match sides {
		Some(sides) => sides[new].get((no as usize).checked_sub(1)?),
		None => known[new].get(&no).copied(),
	}
}

/// Characters per row of a comment's text in rows `width` px wide: its
/// card starts past the gutters and pads its text.
#[expect(
	clippy::cast_precision_loss,
	clippy::cast_possible_truncation,
	clippy::cast_sign_loss,
	reason = "px widths and a clamped column count"
)]
fn note_cols(b: &Body, width: u32, split: bool) -> usize {
	let gw = (b.layout_digits() as f32).mul_add(b.data.cw, 14.0 * b.data.pad);
	let gutters = if split { gw } else { gw * 2.0 };
	let left = 20.0f32.mul_add(b.data.pad, gutters);
	let text = 40.0f32.mul_add(-b.data.pad, width as f32 - left);
	(text / b.data.cw.max(1.0)).floor().max(16.0) as usize
}

impl Body {
	/// The byte range of `text` visual row `idx` shows (all of it without
	/// wrap); a wrapped row's hanging indent goes on `cell` (`--kd-hang`,
	/// cells).
	fn span(
		&self,
		ui: &mut Document,
		cell: NodeId,
		text: &str,
		idx: usize,
	) -> std::ops::Range<usize> {
		match self.data.seg.get(idx) {
			Some(&seg) if self.data.cols > 0 => {
				let (range, indent) = model::segment(text, self.data.cols, seg as usize);
				if indent > 0 {
					ui.style(cell).var("--kd-hang", indent);
				} else {
					ui.style(cell).clear_var("--kd-hang");
				}
				range
			},
			_ => {
				ui.style(cell).clear_var("--kd-hang");
				0..text.len()
			},
		}
	}

	/// Digits of the largest line number shown (at least 3; the sides'
	/// lengths while unchanged lines can be revealed).
	fn layout_digits(&self) -> usize {
		let most = match self.doc_ref() {
			Some(doc) => doc
				.rows
				.iter()
				.rev()
				.find_map(|r| {
					let o = r.old.as_ref().map_or_default(|l| l.no);
					let n = r.new.as_ref().map_or_default(|l| l.no);
					(o > 0 || n > 0).then_some(o.max(n) as usize)
				})
				.unwrap_or(0)
				.max(
					self
						.sides
						.as_ref()
						.filter(|_| !self.regions.is_empty())
						.map_or_default(|[old, new]| old.len().max(new.len())),
				),
			None => self.data.stream.as_ref().map_or_default(Lines::len),
		};
		most.to_string().len().max(3)
	}

	/// The old and new text of revealed context row `v` (`None` for other
	/// rows).
	fn ctx_text(&self, v: Vis) -> Option<[&str; 2]> {
		let Vis::Ctx { old, new } = v else {
			return None;
		};
		let [o, n] = self.sides.as_ref()?;
		fn line(side: &Lines, no: u32) -> &str {
			side.get((no as usize).saturating_sub(1)).unwrap_or("")
		}
		Some([line(o, old), line(n, new)])
	}
}

/// Block `id`'s loading skeleton, or the binary / error / empty card, or a
/// media change's sides.
fn state(app: &mut Tern, id: u64, show: Option<&Show>) {
	let Some(diff) = surface(app, id) else {
		return;
	};
	let n = diff.n;
	let revision = diff.body.data.revision;
	let open_here = matches!(show, Some(Show::Binary))
		&& Origin::block(app, id).as_ref().is_some_and(menus::here);
	let mut media_host = None;
	let state = super::child(&app.ui, n.view(&app.ui), "kd-state");
	ui!(patch &mut app.ui, state =>
		<div>
		match show {
			Some(Show::Assets(_)) => {
				for _ in [()], key = revision {
					<div ref={&mut media_host} class="kd-media"/>
				}
			},
			Some(Show::Loading) => {
				<div class="kd-skel" aria-label={tr!("git.diff_body.loading")}>
					for (i, w) in
						[62.0, 38.0, 74.0, 55.0, 0.0, 46.0, 68.0, 30.0, 58.0, 0.0, 71.0, 44.0, 36.0, 63.0, 52.0]
							.into_iter()
							.enumerate(),
						key = i
					{
						<div class="kd-sk-r" style:animation-delay={Duration::from_millis(i as u64 * 40)}>
							<span class="g"/>
							<span class="b" style:width={Length::Percent(w)}/>
						</div>
					}
				</div>
			},
			Some(Show::Error(message)) => {
				<div class="kd-card err">
					<span class="kd-card-ic"><i:warn/></span>
					<div class="kd-card-t">{tr!("git.diff_body.couldn_t_load_this_file")}</div>
					<pre class="kd-card-m">{message}</pre>
				</div>
			},
			Some(Show::Binary) => {
				<div class="kd-card">
					<span class="kd-card-ic"><i:box/></span>
					<div class="kd-card-t">{tr!("git.diff_body.binary_file")}</div>
					<div class="kd-card-s">{tr!("git.diff_body.there_is_no_text_to_compare")}</div>
					if open_here {
						<button class="btn sm" on:click={RowsAction::OpenFile}>
							<i:open/>{tr!("git.diff_body.open_file")}
						</button>
					}
				</div>
			},
			Some(Show::Empty(title, hint)) => {
				<div class="kd-card">
					<span class="kd-card-ic"><i:check/></span>
					<div class="kd-card-t">{title.as_ref()}</div>
					<div class="kd-card-s">{hint.as_ref()}</div>
				</div>
			},
			_ => {},
		}
		</div>
	);
	if let (Some(Show::Assets(doc)), Some(host)) = (show, media_host)
		&& let Some(assets) = &doc.assets
	{
		let labels = (side_label(&doc.old_label), side_label(&doc.new_label));
		super::media::mount(app, id, host, assets, labels);
	}
}

/// Block `id`'s column header: old / new labels, or the file's revision.
fn cols(app: &mut Tern, id: u64) {
	let counts = editor::counts(app, id);
	let Some((ui, diff)) = split(app, id) else {
		return;
	};
	let data = &diff.body.data;
	let lines = data.stream.as_ref().map_or_default(Lines::len);
	let cols = super::child(ui, diff.n.view(ui), "kd-cols");
	ui!(patch ui, cols =>
		<div>
		match data.source.as_ref() {
			Some(Show::Diff(doc)) if data.split => {
				<div class="kd-w">
					<div class="kd-col o">
						<span class="pm">"−"</span>
						<span class="lb">{side_label(&doc.old_label)}</span>
						<span class="ct">{tr!("git.diff_body.count_plural_one_deletion_other_deletions", count = doc.dels as usize)}</span>
					</div>
					<div class="kd-col n">
						<span class="pm">"+"</span>
						<span class="lb">{side_label(&doc.new_label)}</span>
						<span class="ct">{tr!("git.diff_body.count_plural_one_addition_other_additions", count = doc.adds as usize)}</span>
					</div>
				</div>
			},
			Some(Show::Diff(doc)) => {
				<div class="kd-col u">
					<span class="lb o">{side_label(&doc.old_label)}</span>
					<i:chev-r/>
					<span class="lb n">{side_label(&doc.new_label)}</span>
					<span class="spacer"/>
					<span class="ct">{format!(
						"{} · {}",
						tr!("git.diff_body.count_plural_one_change_other_changes", count = doc.hunks.len()),
						tr!("git.diff_body.count_plural_one_row_other_rows", count = doc.rows.len())
					)}</span>
				</div>
			},
			Some(Show::File(file)) => {
				<div class="kd-col u">
					<span class="lb">{rev_label(file)}</span>
					<span class="spacer"/>
					<span class="ct">
						if let Some((lines, changes)) = counts {
							{tr!("git.diff_body.count_plural_one_line_other_lines", count = lines)}
							if changes > 0 {
								<span class="chg">{format!(
									" · {}",
									tr!("git.diff_body.count_plural_one_change_other_changes", count = changes)
								)}</span>
							}
						}
					</span>
				</div>
			},
			Some(Show::Stream(_)) => {
				<div class="kd-col u">
					<span class="lb">{tr!("git.diff_body.loading_changes")}</span>
					<span class="spacer"/>
					<span class="ct">{tr!("git.diff_body.count_plural_one_line_other_lines", count = lines)}</span>
				</div>
			},
			_ => {},
		}
		</div>
	);
}

/// The revision label of a whole-file header.
fn rev_label(file: &FileDoc) -> String {
	match &file.rev {
		Rev::Worktree => tr!("git.diff_body.working_tree").into_owned(),
		Rev::Index => tr!("git.diff_body.index").into_owned(),
		Rev::Commit(commit) => tr!("git.diff_body.at_value", value = short(commit)),
	}
}

/// A friendly name for a diff side label.
fn side_label(label: &str) -> String {
	match label {
		"index" => tr!("git.diff_body.index").into_owned(),
		"worktree" | "working tree" => tr!("git.diff_body.working_tree").into_owned(),
		"HEAD" => String::from("HEAD"),
		"/dev/null" => tr!("git.diff_body.nothing").into_owned(),
		other if other.len() >= 7 && other.bytes().all(|b| b.is_ascii_hexdigit()) => {
			short(other).to_owned()
		},
		other => other.to_owned(),
	}
}

/// Scrolls block `id` to the row the repository asked for, once the
/// content shows.
fn seek(app: &mut Tern, id: u64) {
	let Some(b) = surface(app, id).map(|d| &d.body) else {
		return;
	};
	// A provisional stream keeps the seek for the diff that follows.
	if b.data.layout.is_empty() || b.data.stream.is_some() {
		return;
	}
	let Some(row) = git::repo_mut(app, id)
		.and_then(|r| r.open.as_mut())
		.and_then(|o| o.seek.take())
	else {
		return;
	};
	let Some(b) = surface(app, id).map(|d| &d.body) else {
		return;
	};
	let vis = if b.doc_ref().is_some() {
		b.data.layout.at(row)
	} else {
		0
	};
	scroll_to_vis(app, id, vis);
}

/// Shows block `id`'s whole file's line and change counts in the column
/// header. The counts land as the file's highlight progresses, so the cell's
/// text and change span are patched under the surviving nodes rather than
/// cleared and rebuilt each time.
pub fn file_counts(app: &mut Tern, id: u64) {
	if surface(app, id).is_some_and(|d| matches!(d.body.data.source, Some(Show::File(_)))) {
		cols(app, id);
	}
}

/// Scrolls block `id`'s visual row `vis` to a third of the viewport (the
/// top for the first rows), smoothly when near.
pub fn scroll_to_vis(app: &mut Tern, id: u64, vis: usize) {
	let Some(diff) = surface(app, id) else {
		return;
	};
	let (scroll, rh) = (diff.n.scroll, diff.body.data.rh);
	app.ui.after_layout(scroll, move |doc| {
		if !doc.contains(scroll) || rh <= 0.0 {
			return;
		}
		let h = doc.rect_now(scroll).raw().h;
		let y = (vis as f32).mul_add(rh, -(h / 3.0)).max(0.0);
		let y = if vis < 4 { 0.0 } else { y };
		let top = doc.node(scroll).scroll[1];
		let behavior = if (y - top).abs() < h * 3.0 {
			ScrollBehavior::Smooth
		} else {
			ScrollBehavior::Instant
		};
		doc.scroll_to(scroll, 0.0, y, behavior);
	});
}

/// Block `id`'s scroller moved: moves the minimap's thumb.
pub fn scrolled(app: &mut Tern, id: u64) {
	if surface(app, id).is_none_or(|d| d.body.data.rh <= 0.0) {
		return;
	}
	minimap::view(app, id);
	if crate::view::phone::on(app) {
		super::phone::sync_pin(app, id);
	}
}

/// A patchable working-tree diff picks lines. Elsewhere only the desktop
/// offers selection for Send Selection to Agent and Copy.
pub(super) fn picks(open: &Open, phone: bool) -> bool {
	open.mode == OpenMode::Diff
		&& match open.request.scope {
			Scope::Staged | Scope::Unstaged => open.doc.as_ref().is_none_or(|d| d.patchable),
			Scope::Commit(_) | Scope::Range { .. } | Scope::Compare { .. } => !phone,
		}
}

/// The diff rows of block `id` the document's text selection covers, each
/// with the sides it covers (a unified row its side, a split row the
/// halves); empty without a selection in its rows. Only the rows in view
/// hold text to select.
pub(super) fn selected(app: &Tern, id: u64) -> BTreeMap<usize, Picked> {
	let mut out = BTreeMap::new();
	let Some(diff) = surface(app, id) else {
		return out;
	};
	if diff.body.doc_ref().is_none() || app.ui.input().selection().is_none() {
		return out;
	}
	let space = diff.n.space;
	for idx in app
		.ui
		.item_band(space, app.ui.mounted_items(space))
		.indices()
	{
		let Some(slot) = app.ui.item_element(space, idx) else {
			continue;
		};
		let Some(runs) = app.ui.state::<Runs>(slot) else {
			continue;
		};
		let Some(&vis) = diff.body.data.layout.vis.get(idx) else {
			continue;
		};
		let Some(row) = vis.row() else {
			continue;
		};
		let new = runs.new.is_some_and(|t| covered(&app.ui, t));
		let old = runs.old.is_some_and(|t| covered(&app.ui, t))
			|| (new && matches!(vis, Vis::Line { side: Side::Both, .. }));
		if old || new {
			let p: &mut Picked = out.entry(row).or_default();
			p.old |= old;
			p.new |= new;
		}
	}
	out
}

/// Whether the document selection covers any text under `node`.
fn covered(ui: &Document, node: NodeId) -> bool {
	ui.contains(node)
		&& (stencil_ui::input::selection_range(ui, node).is_some()
			|| ui.children(node).iter().any(|&child| covered(ui, child)))
}

/// The first hunk above the viewport (or the file's first), in the same
/// source revision as the mounted rows.
pub(super) fn top_hunk<'a>(ui: &Document, diff: &'a super::Diff) -> Option<(u64, &'a Hunk)> {
	let b = &diff.body;
	let doc = b.doc_ref()?;
	if b.data.rh <= 0.0 || b.data.layout.is_empty() || doc.hunks.is_empty() {
		return None;
	}
	let top = ui.node(diff.n.scroll).scroll[1];
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a row index")]
	let at = ((top / b.data.rh).max(0.0) as usize).min(b.data.layout.len() - 1);
	let hunk = doc
		.hunks
		.partition_point(|h| b.data.layout.at(h.row) <= at)
		.saturating_sub(1);
	Some((b.data.revision, doc.hunks.get(hunk)?))
}

/// Re-wraps block `id`'s rows when the scroller's width changed.
pub fn refit(app: &mut Tern, id: u64) {
	let Some(diff) = surface(app, id) else {
		return;
	};
	if diff
		.body
		.data
		.width
		.is_some_and(|w| w != wrap_width(app.ui.client_size(diff.n.scroll)))
	{
		sync(app, id);
	}
}

/// Mounted geometry/scroll snapshot held on `.kd-scroll` so synchronous wheel
/// and pointer handlers know wrap/pick state without `&mut Tern`.
#[derive(Clone, Copy, Default)]
struct ScrollData {
	pick:    bool,
	wrapped: bool,
	wide:    usize,
	cw:      f32,
	pad:     f32,
	kx:      f32,
}

/// One binding pass borrows the open file and visits only rows requested
/// by the document (including held selection ends). The document releases
/// the other slots and owns their lifetime, including on an empty model.
fn fill(app: &mut Tern, id: u64) {
	let _span = tracing::trace_span!("diff_fill", id).entered();
	let review = git::review::is(app, id);
	let draft = comments::draft_lines(app, id);
	let Tern { ui, stage, session, .. } = app;
	let Some(view) = stage.registered::<git::GitView>(id) else {
		return;
	};
	let n = view.diff.n;
	let b = &view.diff.body;
	let open = session.repos.get(&view.root).and_then(|r| r.open.as_ref());
	let search = open.and_then(|o| o.search.as_ref());
	let cursor = b
		.cursor
		.as_ref()
		.filter(|c| open.is_some_and(|o| c.owner.0 == o.request.path && c.owner.1 == o.request.scope))
		.map(|c| c.vis);
	let scroll = ui
		.state::<ScrollData>(n.scroll)
		.copied()
		.unwrap_or_default();
	let mut pattern: Option<Rc<str>> = None;
	ui.bind_item_rows(n.space, |ui, idx, _, old| {
		let slot = old.unwrap_or_else(|| ui.create(Tag::Div));
		let vis = b.data.layout.vis[idx];
		let row = vis.row();
		let change = row
			.zip(b.doc_ref())
			.is_some_and(|(r, doc)| model::is_change(doc.rows[r].kind));
		let picked = change && row.zip(open).is_some_and(|(r, o)| o.rows.contains(&r));
		let hit = row
			.zip(search)
			.filter(|(r, s)| s.hits.binary_search(r).is_ok());
		let current = hit.is_some_and(|(r, s)| s.hits.get(s.cur) == Some(&r))
			|| matches!(vis, Vis::Hunk { hunk, .. } if open.is_some_and(|o| o.hunk == hunk));
		let commenting = draft
			.zip(b.doc_ref())
			.is_some_and(|((side, start, end), doc)| model::on_lines(doc, vis, side, start, end));
		let seg = b.data.seg.get(idx).copied().unwrap_or_default();
		let note = match vis {
			Vis::Note { note, .. } => Some(b.data.notes[note].id),
			_ => None,
		};
		let mut node = NodeId::default();
		ui!(patch ui, slot =>
			<div class="kd-slot">
				for _ in [()], key = (b.data.revision, vis, seg, note, b.data.split) {
					<div ref={&mut node} class="kd-r" class:wc={seg > 0}
						class:pickable={change} class:pk={picked} class:hit={hit.is_some()}
						class:cur={current} class:kc={cursor == Some(idx)} class:cm={commenting}/>
				}
			</div>
		);
		// Share the query only among actual hits in the demand. A change of
		// current hit, cursor or pick updates classes without touching text.
		let query = hit.map_or("", |(_, s)| s.query.as_str());
		let pattern =
			(!query.is_empty()).then(|| Rc::clone(pattern.get_or_insert_with(|| Rc::from(query))));
		let content = (b.data.shape, syntax(b, vis), pattern, review, scroll.pick);
		ui.memo::<RowData, _>(node, content, |ui, node| {
			let mut row = Row { idx, node, runs: Runs::default(), kx: scroll.kx, review };
			match vis {
				Vis::Hunk { row, hunk } => hunk_row(ui, b, node, row, hunk, scroll.pick),
				Vis::Line { row: r, side } => unified_row(ui, b, &mut row, r, side, query),
				Vis::Pair { row: r } => split_row(ui, b, &mut row, r, query),
				Vis::File { line } => file_row(ui, b, &mut row, line),
				Vis::Gap { .. } => gap_row(ui, b.data.revision, node, vis),
				Vis::Ctx { old, new } => ctx_row(ui, b, &mut row, old, new),
				Vis::Note { note, line } => note_row(ui, b, node, note, line),
			}
			ui.set_state(slot, row.runs);
		});
		slot
	});
	scrolled(app, id);
}

/// Which sides have their syntax spans (or need none). The two streams
/// can land in different batches, including on a split row.
fn syntax(b: &Body, vis: Vis) -> (bool, bool) {
	let Some(hl) = &b.data.hl else {
		return (true, true);
	};
	let side = |row: usize, new: bool| {
		b.doc_ref().is_none_or(|doc| {
			let r = &doc.rows[row];
			let line = if new { r.new.as_ref() } else { r.old.as_ref() };
			line.is_none_or(|l| hl.row_spans(row, l, new).is_some())
		})
	};
	let ctx = |no: u32, new: bool| hl.line_spans(no as usize - 1, new).is_some();
	match vis {
		Vis::Line { row, side: Side::Old } => (side(row, false), true),
		Vis::Line { row, .. } => (true, side(row, true)),
		Vis::Pair { row } => (side(row, false), side(row, true)),
		Vis::File { line } => (true, hl.line_spans(line, true).is_some()),
		Vis::Ctx { old, new } if hl.whole() => (!b.data.split || ctx(old, false), ctx(new, true)),
		Vis::Hunk { .. } | Vis::Gap { .. } | Vis::Note { .. } | Vis::Ctx { .. } => (true, true),
	}
}

/// Temporary projection of one demanded row; only its text runs need to
/// survive the call (selection and synchronous horizontal scrolling).
struct Row {
	idx:    usize,
	node:   NodeId,
	runs:   Runs,
	kx:     f32,
	review: bool,
}

fn comment_button(ui: &mut Document, parent: NodeId, b: &Body, row: &Row, old: bool) -> NodeId {
	let title = tr!("git.diff_body.comment_on_this_line");
	ui!(retain ui, parent =>
		<button class="icon-btn kd-ca" tabindex="-1" aria-label={title.clone()} title={title}
			on:click={RowsAction::Comment { shape: b.data.shape, idx: row.idx, old }}>
			<i:plus/>
		</button>
	)
}

/// A gap row of block `id` ([`Vis::Gap`]): unchanged lines folded away, with
/// buttons that reveal [`STEP`] of them down from the lines above,
/// up from the lines below, or all (one button when that is few).
fn gap_row(ui: &mut Document, revision: u64, node: NodeId, gap: Vis) {
	let Vis::Gap { old, new, len, above, below } = gap else {
		return;
	};
	let lines = tr!("git.diff_body.count_plural_one_unchanged_line_other", count = len as usize);
	let last = len - 1;
	let span = if old == new {
		tr!("git.diff_body.lines_new_value", new = new, value = new + last)
	} else {
		tr!(
			"git.diff_body.old_lines_old_value_new_lines",
			old = old,
			value = old + last,
			new = new,
			value4 = new + last
		)
	};
	let (start, end) = (new, new + len);
	let mut buttons: Vec<(Expand, String)> = Vec::new();
	if len <= STEP {
		buttons.push((Expand::All, tr!("git.diff_body.expand_count", count = len as usize)));
	} else {
		if above {
			buttons.push((Expand::Down, tr!("git.diff_body.expand_down_step_lines", step = STEP)));
		}
		if below {
			buttons.push((Expand::Up, tr!("git.diff_body.expand_up_step_lines", step = STEP)));
		}
		buttons.push((Expand::All, tr!("git.diff_body.expand_all_len_lines", len = len)));
	}
	ui!(patch ui, node =>
		<div class="gp">
			<span class="kd-w">
				<span class="kd-gx">
					for (how, label) in buttons, key = how as u8 {
						<IconButton class="kd-xb" icon={match how {
							Expand::Up => Icon::ChevUp,
							Expand::Down => Icon::Chev,
							Expand::All => Icon::Unfold,
						}} label={label}
							on:click={RowsAction::ExpandGap { revision, run: start..end, how }}/>
					}
				</span>
				<span class="kd-gl" title={span}>{lines}</span>
			</span>
		</div>
	);
}

/// Row `line` of comment `note` under its lines in review `id`: its
/// header (the lines, when, Ask agent, Edit and Delete), else a row of its
/// text.
fn note_row(ui: &mut Document, b: &Body, node: NodeId, note: usize, line: u32) {
	let Some(n) = b.data.notes.get(note) else {
		return;
	};
	ui.add_class(node, "nt");
	ui.toggle_class(node, "top", line == 0);
	ui.toggle_class(node, "end", line as usize == n.text.len());
	if line > 0 {
		let text = &n.text[line as usize - 1];
		ui!(patch ui, node =>
			<div>
				<span class="kd-w">
					<span class="kd-nl"/>
					<span class="kd-nc">
						<span class="kd-nt">{text}</span>
					</span>
				</span>
			</div>
		);
		return;
	}
	let (comment, outdated) = (n.id, n.outdated);
	let lines_lbl = Target::lines_label(n.lines.0, n.lines.1);
	let date_str = fmt::short_date(n.at, fmt::now());
	ui!(patch ui, node =>
		<div>
		<span class="kd-w">
			<span class="kd-nl"/>
			<span class="kd-nc">
				<span class="kd-nh">
					<i:message class="kd-ni"/>
					<span class="kd-nw">{lines_lbl}</span>
					if outdated {
						<span class="kd-no" title={tr!("git.diff_body.the_line_reads_otherwise_now")}>{tr!("git.diff_body.outdated")}</span>
					}
					<span class="kd-nd">{date_str}</span>
					<button class="icon-btn kd-nb" type="button" aria-haspopup="menu"
						aria-label={tr!("git.toolbar.more_actions")}
						title={tr!("git.toolbar.more_actions")}
						on:click={move |doc: &mut Document, ev: &mut Event| {
							doc.emit(ev.current, RowsAction::NoteMenu { comment, anchor: ev.current });
						}}><i:more/></button>
				</span>
			</span>
		</span>
		</div>
	);
}

/// A revealed unchanged line (old line `old`, new line `new`): unified,
/// one row with both numbers; split, both halves.
fn ctx_row(ui: &mut Document, b: &Body, slot: &mut Row, old: u32, new: u32) {
	let Some([old_text, new_text]) = b.ctx_text(Vis::Ctx { old, new }) else {
		return;
	};
	let mut c_old = NodeId::default();
	let mut c_new = NodeId::default();
	let split = b.data.split;
	ui!(patch ui, slot.node =>
		<div class="xc" class:sp={split} class:ctx={!split}>
			if split {
				<div class="kd-h o ctx">
					<span class="kd-w">
						<span class="kd-g">{old}</span>
						<span class="kd-pm"/>
						<span ref={&mut c_old} class="kd-c"/>
					</span>
					if slot.review {
						{|ui, parent| comment_button(ui, parent, b, slot, true)}
					}
				</div>
				<div class="kd-h n ctx">
					<span class="kd-w">
						<span class="kd-g">{new}</span>
						<span class="kd-pm"/>
						<span ref={&mut c_new} class="kd-c"/>
					</span>
					if slot.review {
						{|ui, parent| comment_button(ui, parent, b, slot, false)}
					}
				</div>
			} else {
				<span class="kd-w">
					<span class="kd-g o">{old}</span>
					<span class="kd-g n">{new}</span>
					<span class="kd-pm"/>
					<span ref={&mut c_new} class="kd-c"/>
				</span>
				if slot.review {
					{|ui, parent| comment_button(ui, parent, b, slot, false)}
				}
			}
		</div>
	);
	if split {
		ctx_code(ui, b, slot, c_old, old, old_text, false);
	}
	ctx_code(ui, b, slot, c_new, new, new_text, true);
}

/// Fills `cell` of a revealed context row with line `no` of the old
/// (`new == false`) or new side, reading `text`.
fn ctx_code(
	ui: &mut Document,
	b: &Body,
	slot: &mut Row,
	cell: NodeId,
	no: u32,
	text: &str,
	new: bool,
) {
	let tokens = b
		.data
		.hl
		.as_ref()
		.and_then(|h| h.line_spans(no as usize - 1, new));
	let span = b.span(ui, cell, text, slot.idx);
	let run = code(ui, cell, text, span, tokens, None, "", slot.kx);
	if new {
		slot.runs.new = Some(run);
	} else {
		slot.runs.old = Some(run);
	}
}

/// A `@@` hunk header, whose action names the actual source row.
fn hunk_row(ui: &mut Document, b: &Body, node: NodeId, row: usize, hunk: usize, pick: bool) {
	let Some(doc) = b.doc_ref() else {
		return;
	};
	let Some(h) = doc.hunks.get(hunk) else {
		return;
	};
	let (range, context) = patch_view::hunk_header(&h.header);
	let revision = b.data.revision;
	let stage = pick && matches!(doc.request.scope, Scope::Staged | Scope::Unstaged);
	let staged = doc.request.scope == Scope::Staged;
	let (label, action) = if staged {
		(tr!("git.diff_body.unstage_hunk"), RowAction::Unstage)
	} else {
		(tr!("git.diff_body.stage_hunk"), RowAction::Stage)
	};
	let action_title = tr!(
		"git.diff_body.label_lines_value_value3",
		label = &label,
		value = h.new_start,
		value3 = h.new_start + h.new_lines.saturating_sub(1)
	);
	ui!(patch ui, node =>
		<div class="hk">
		<span class="kd-w">
			<span class="kd-hh">{range}</span>
			<span class="kd-hx">{context}</span>
			<span class="spacer"/>
			<span class="kd-hacts">
				if stage {
					if !staged {
						<button class="kd-hb bad" title={tr!("git.diff_body.discard_this_hunk_from_the_working")}
							on:click={RowsAction::ApplyHunk { revision, header: row, action: RowAction::Discard }}>
							{tr!("git.diff_body.discard")}
						</button>
					}
					<button class="kd-hb" class:un={staged} title={action_title}
						on:click={RowsAction::ApplyHunk { revision, header: row, action }}>
						{label}
					</button>
				}
			</span>
		</span>
		</div>
	);
}

/// A unified row: two gutters, the marker, the line.
fn unified_row(ui: &mut Document, b: &Body, slot: &mut Row, row: usize, side: Side, query: &str) {
	let Some(doc) = b.doc_ref() else {
		return;
	};
	let r = &doc.rows[row];
	let (line, class, pm) = match side {
		Side::Old => (r.old.as_ref(), "del", "−"),
		Side::New => (r.new.as_ref(), "add", "+"),
		Side::Both => (r.new.as_ref(), "ctx", ""),
	};
	let Some(line) = line else {
		return;
	};
	let old_no = r.old.as_ref().filter(|_| side != Side::New).map(|l| l.no);
	let new_no = r.new.as_ref().filter(|_| side != Side::Old).map(|l| l.no);
	let mut c = NodeId::default();
	ui!(patch ui, slot.node =>
		<div class={class}>
			<span class="kd-w">
				<span class="kd-g o">{old_no}</span>
				<span class="kd-g n">{new_no}</span>
				<span class="kd-pm">{pm}</span>
				<span ref={&mut c} class="kd-c"/>
			</span>
			if slot.review {
				{|ui, parent| comment_button(ui, parent, b, slot, side == Side::Old)}
			}
		</div>
	);
	let tokens = b
		.data
		.hl
		.as_ref()
		.and_then(|h| h.row_spans(row, line, side != Side::Old));
	let mark = line.mark.filter(|_| r.kind == RowKind::Changed);
	let span = b.span(ui, c, &line.text, slot.idx);
	let t = code(ui, c, &line.text, span, tokens, mark, query, slot.kx);
	if side == Side::Old {
		slot.runs.old = Some(t);
	} else {
		slot.runs.new = Some(t);
	}
}

/// A split row: old half and new half, the missing side hatched.
fn split_row(ui: &mut Document, b: &Body, slot: &mut Row, row: usize, query: &str) {
	let Some(doc) = b.doc_ref() else {
		return;
	};
	let r = &doc.rows[row];
	let mut old_cell = None;
	let mut new_cell = None;
	let context = r.kind == RowKind::Context;
	ui!(patch ui, slot.node =>
		<div class="sp">
			<div class="kd-h o" class:ctx={context && r.old.is_some()}
				class:del={!context && r.old.is_some()} class:none={r.old.is_none()}>
				if let Some(line) = &r.old {
					<span class="kd-w">
						<span class="kd-g">{line.no}</span>
						<span class="kd-pm">{if context { "" } else { "−" }}</span>
						<span ref={&mut old_cell} class="kd-c"/>
					</span>
					if slot.review {
						{|ui, parent| comment_button(ui, parent, b, slot, true)}
					}
				}
			</div>
			<div class="kd-h n" class:ctx={context && r.new.is_some()}
				class:add={!context && r.new.is_some()} class:none={r.new.is_none()}>
				if let Some(line) = &r.new {
					<span class="kd-w">
						<span class="kd-g">{line.no}</span>
						<span class="kd-pm">{if context { "" } else { "+" }}</span>
						<span ref={&mut new_cell} class="kd-c"/>
					</span>
					if slot.review {
						{|ui, parent| comment_button(ui, parent, b, slot, false)}
					}
				}
			</div>
		</div>
	);
	for (new, line, cell) in [(false, &r.old, old_cell), (true, &r.new, new_cell)] {
		if let (Some(line), Some(c)) = (line, cell) {
			let tokens = b.data.hl.as_ref().and_then(|h| h.row_spans(row, line, new));
			let mark = line.mark.filter(|_| r.kind == RowKind::Changed);
			let span = b.span(ui, c, &line.text, slot.idx);
			let t = code(ui, c, &line.text, span, tokens, mark, query, slot.kx);
			if new {
				slot.runs.new = Some(t);
			} else {
				slot.runs.old = Some(t);
			}
		}
	}
}

/// A streaming diff's new-side line (the provisional file view).
fn file_row(ui: &mut Document, b: &Body, slot: &mut Row, line: usize) {
	let Some(text) = b.data.stream.as_ref().and_then(|lines| lines.get(line)) else {
		return;
	};
	let mut c = NodeId::default();
	ui!(patch ui, slot.node =>
		<div class="fl">
			<span class="kd-w">
				<span class="kd-g">{line + 1}</span>
				<span class="kd-fm"/>
				<span ref={&mut c} class="kd-c"/>
			</span>
		</div>
	);
	let tokens = b.data.hl.as_ref().and_then(|h| h.line_spans(line, true));
	slot.runs.new = Some(code(ui, c, text, 0..text.len(), tokens, None, "", slot.kx));
}

/// Patch the run in its cell, retaining spans by their byte offset. Plain
/// lines need neither a cut list nor an extra span.
#[expect(clippy::too_many_arguments, reason = "one row's rendering inputs")]
fn code(
	ui: &mut Document,
	cell: NodeId,
	text: &str,
	span: std::ops::Range<usize>,
	tokens: Option<&Spans>,
	mark: Option<(usize, usize)>,
	query: &str,
	kx: f32,
) -> NodeId {
	let tokens = tokens.map_or(&[][..], Vec::as_slice);
	let hits = model::find_ranges(text, query);
	let plain = span.is_empty() || (tokens.is_empty() && hits.is_empty() && mark.is_none());
	let mut cuts = Vec::new();
	if !plain {
		cuts.extend([span.start, span.end]);
		cuts.extend(tokens.iter().flat_map(|(_, r)| [r.start, r.end]));
		if let Some((a, z)) = mark {
			cuts.extend([a, z]);
		}
		cuts.extend(hits.iter().flat_map(|&(a, z)| [a, z]));
		cuts.retain(|&c| (span.start..=span.end).contains(&c) && text.is_char_boundary(c));
		cuts.sort_unstable();
		cuts.dedup();
	}
	let mut tok = 0;
	let pieces = cuts.array_windows().map(|&[a, z]| {
		while tok < tokens.len() && tokens[tok].1.end <= a {
			tok += 1;
		}
		let class = tokens
			.get(tok)
			.filter(|(_, r)| r.start <= a)
			.map_or("", |(t, _)| t.class());
		let marked = mark.is_some_and(|(ma, mz)| a >= ma && z <= mz && ma < mz);
		let hit = hits.iter().any(|&(ha, hz)| a >= ha && z <= hz);
		(a, &text[a..z], class, marked, hit)
	});
	let mut run = NodeId::default();
	ui!(patch ui, cell =>
		<span>
			<span ref={&mut run} class="kd-t">
				if plain {
					{&text[span]}
				} else {
					for (a, piece, class, marked, hit) in pieces, key = a {
						<span class={class} class:mk={marked} class:fh={hit}>{piece}</span>
					}
				}
			</span>
		</span>
	);
	if kx > 0.0 {
		ui.style(run).set(P::Transform, Transform::translate_x(-kx));
	} else {
		ui.style(run).clear(P::Transform);
	}
	run
}

// ---------------------------------------------------------------- input

/// The visual row of block `id` under viewport `y`.
fn row_at(app: &mut Tern, id: u64, y: f32) -> Option<usize> {
	let scroll = surface(app, id)?.n.scroll;
	let rect = app.ui.rect_now(scroll).raw();
	let top = app.ui.node(scroll).scroll[1];
	let b = &surface(app, id)?.body;
	if b.data.rh <= 0.0 || b.data.layout.is_empty() {
		return None;
	}
	let at = ((y - rect.y + top) / b.data.rh).floor();
	(at >= 0.0).then(|| (at as usize).min(b.data.layout.len() - 1))
}

/// The diff row of block `id` under viewport `y` and whether it is a
/// change.
fn diff_row_at(app: &mut Tern, id: u64, y: f32) -> Option<(usize, bool)> {
	let idx = row_at(app, id, y)?;
	let b = &surface(app, id)?.body;
	let row = b.data.layout.vis[idx].row()?;
	let doc = b.doc_ref()?;
	Some((row, model::is_change(doc.rows[row].kind)))
}

/// A press in block `id`'s rows: gutter presses pick (and start a drag
/// pick), right-clicks open the rows menu, and a review line's comment
/// button opens its composer. The saved comment's menu handles its own click.
pub fn press(doc: &mut Document, id: u64, ev: &mut Event) {
	if doc.closest(ev.target, ".kd-nb").is_some() {
		return;
	}
	if ev.button == PointerButton::Primary && doc.closest(ev.target, ".kd-ca").is_some() {
		// Its typed click names the rendered side and row, not a later
		// interpretation of the original viewport coordinates.
		ev.prevent();
		ev.stop();
		return;
	}
	let primary = ev.button == PointerButton::Primary;
	let y = ev.y;
	let x = ev.x;
	let pick = doc.state::<ScrollData>(ev.current).is_some_and(|s| s.pick);
	if !pick {
		if primary {
			crate::view::defer(doc, move |app| follow_press(app, id, y));
		}
		return;
	}
	let context = ev.button == PointerButton::Secondary
		|| (primary && ev.mods.secondary && cfg!(target_os = "macos"));
	if context {
		let row_el = doc.closest(ev.target, ".kd-r");
		let on_pick = row_el.is_some_and(|r| doc.has_class(r, "pk") || doc.has_class(r, "pickable"));
		if on_pick {
			ev.stop();
			ev.prevent();
		}
		crate::view::defer(doc, move |app| {
			let Some((row, change)) = diff_row_at(app, id, y) else {
				return;
			};
			let picked = super::open(app, id).is_some_and(|o| o.rows.contains(&row));
			if !picked && change {
				git::with_repo(app, id, |repo, _| repo.pick_row(row, false, false));
				app.render();
			}
			if picked || change {
				menus::rows(app, id, x, y);
			}
		});
		return;
	}
	let on_gutter = primary && doc.closest(ev.target, ".kd-g,.kd-pm").is_some();
	if !on_gutter {
		if primary {
			crate::view::defer(doc, move |app| follow_press(app, id, y));
		}
		return;
	}
	ev.prevent();
	let extend = ev.mods.shift;
	let toggle = ev.mods.primary;
	let can_drag = !extend && !toggle && doc.closest(ev.target, ".kd-r.pickable").is_some();
	if can_drag {
		doc.set_pointer_capture(ev.current);
	}
	crate::view::defer(doc, move |app| {
		follow_press(app, id, y);
		let Some((row, change)) = diff_row_at(app, id, y) else {
			return;
		};
		if !change {
			return;
		}
		git::with_repo(app, id, |repo, _| repo.pick_row(row, extend, toggle));
		touch::haptic(app, Haptic::Selection);
		if !extend && !toggle {
			if let Some(diff) = surface_mut(app, id) {
				diff.body.drag = Some((row, row));
			}
		}
		app.render();
	});
}

/// The lines a comment in block `id` is on: with `at` (a line's comment
/// button: its visual row, and whether on a split row's old half) the
/// picked lines when its row is among them, else its own line; without,
/// the picked lines, else the line cursor's line. `None` while no diff
/// shows, or for rows without a line.
pub(super) fn comment_target(app: &Tern, id: u64, at: Option<(usize, bool)>) -> Option<Target> {
	let open = super::open(app, id)?;
	let b = &surface(app, id)?.body;
	let doc = b
		.doc_ref()
		.filter(|d| d.request.path == open.request.path && d.request.scope == open.request.scope)?;
	let picked = &open.rows;
	let (idx, old) = match at {
		Some((idx, old)) => {
			let row = b.data.layout.vis.get(idx).copied().and_then(Vis::row);
			if row.is_some_and(|row| picked.contains(&row)) {
				return picked_target(doc, picked);
			}
			(idx, old)
		},
		None if !picked.is_empty() => return picked_target(doc, picked),
		None => {
			let owner = (open.request.path.clone(), open.request.scope.clone());
			(b.cursor.as_ref().filter(|c| c.owner == owner)?.vis, false)
		},
	};
	line_target(b, doc, *b.data.layout.vis.get(idx)?, old)
}

/// The rows of the hunks of block `id`'s diff holding any of lines
/// `start..=end` on `side`, both sides of each: what an agent asked about
/// those lines reads. Empty for lines outside the hunks.
pub(super) fn hunk_rows(
	app: &Tern,
	id: u64,
	side: reviews::Side,
	start: u32,
	end: u32,
) -> BTreeMap<usize, Picked> {
	let mut out = BTreeMap::new();
	let Some(doc) = surface(app, id).and_then(|d| d.body.doc_ref()) else {
		return out;
	};
	let both = Picked { old: true, new: true };
	for hunk in &doc.hunks {
		let rows = model::hunk_rows(doc, hunk.row);
		let holds = rows.clone().any(|r| {
			let row = &doc.rows[r];
			let line = match side {
				reviews::Side::Old => row.old.as_ref(),
				reviews::Side::New => row.new.as_ref(),
			};
			line.is_some_and(|l| (start..=end).contains(&l.no))
		});
		if holds {
			out.extend(rows.map(|r| (r, both)));
		}
	}
	out
}

/// The lines diff rows `rows` of `doc` show: on the new side when any
/// shows one there, else on the old side.
fn picked_target(doc: &DiffDoc, rows: &BTreeSet<usize>) -> Option<Target> {
	// Diff rows are in line order on either side. Read the bounds rather
	// than collecting a second copy of a potentially file-sized selection.
	let on = |side: reviews::Side| {
		let mut lines = rows
			.iter()
			.filter_map(|&r| doc.rows.get(r))
			.filter_map(|r| match side {
				reviews::Side::New => r.new.as_ref(),
				reviews::Side::Old => r.old.as_ref(),
			});
		let first = lines.next()?;
		let last = lines.next_back().unwrap_or(first);
		Some(Target { side, start: first.no, end: last.no, quote: last.text.clone() })
	};
	on(reviews::Side::New).or_else(|| on(reviews::Side::Old))
}

/// The line visual row `vis` of `b` shows (a split row's old half's when
/// `old`, or when it has no new one).
fn line_target(b: &Body, doc: &DiffDoc, vis: Vis, old: bool) -> Option<Target> {
	let one =
		|side, line: &Line| Target { side, start: line.no, end: line.no, quote: line.text.clone() };
	match vis {
		Vis::Line { row, side } => {
			let r = doc.rows.get(row)?;
			if side == Side::Old {
				r.old.as_ref().map(|l| one(reviews::Side::Old, l))
			} else {
				r.new.as_ref().map(|l| one(reviews::Side::New, l))
			}
		},
		Vis::Pair { row } => {
			let r = doc.rows.get(row)?;
			match r.old.as_ref().filter(|_| old || r.new.is_none()) {
				Some(l) => Some(one(reviews::Side::Old, l)),
				None => r.new.as_ref().map(|l| one(reviews::Side::New, l)),
			}
		},
		Vis::Ctx { old: o, new: n } => {
			let [old_text, new_text] = b.ctx_text(vis)?;
			let (side, no, text) = if old {
				(reviews::Side::Old, o, old_text)
			} else {
				(reviews::Side::New, n, new_text)
			};
			Some(Target { side, start: no, end: no, quote: text.to_owned() })
		},
		Vis::Hunk { .. } | Vis::File { .. } | Vis::Gap { .. } | Vis::Note { .. } => None,
	}
}

/// A primary press on block `id`'s rows takes a line cursor there with it
/// (a review's; rows without one have none to move).
fn follow_press(app: &mut Tern, id: u64, y: f32) {
	let Some(owner) = owner(app, id) else {
		return;
	};
	let reading = surface(app, id)
		.and_then(|d| d.body.cursor.as_ref())
		.is_some_and(|c| c.owner == owner);
	if !reading {
		return;
	}
	let Some(vis) = row_at(app, id, y) else {
		return;
	};
	if let Some(diff) = surface_mut(app, id) {
		diff.body.cursor = Some(Cursor { owner, vis });
	}
	app.render();
}

/// Extends block `id`'s gutter drag pick to the row under the pointer.
pub fn drag(doc: &mut Document, id: u64, ev: &Event) {
	if ev.target != ev.current || doc.input().pressed() != Some(PointerButton::Primary) {
		return;
	}
	let y = ev.y;
	crate::view::defer(doc, move |app| {
		let Some((anchor, last)) = surface(app, id).and_then(|d| d.body.drag) else {
			return;
		};
		let Some((row, _)) = diff_row_at(app, id, y) else {
			return;
		};
		if row == last {
			return;
		}
		if let Some(diff) = surface_mut(app, id) {
			diff.body.drag = Some((anchor, row));
		}
		git::with_repo(app, id, |repo, _| {
			repo.pick_row(anchor, false, false);
			repo.pick_row(row, true, false);
		});
		// A tick per line the finger crosses.
		touch::haptic(app, Haptic::Selection);
		app.render();
	});
}

/// Ends block `id`'s gutter drag.
pub fn release(doc: &mut Document, id: u64, _: &mut Event) {
	crate::view::defer(doc, move |app| {
		if let Some(diff) = surface_mut(app, id) {
			diff.body.drag = None;
		}
	});
}

/// Sideways wheel (or Shift+wheel) scrolls block `id`'s long lines (not
/// while they wrap). A sideways scroll the lines cannot take (at either
/// end) is left alone, so it can become a back / forward swipe.
pub fn wheel(doc: &mut Document, space: NodeId, ev: &mut Event) {
	let scroll = ev.current;
	let Some(state) = doc.state::<ScrollData>(scroll).copied() else {
		return;
	};
	if state.wrapped {
		return;
	}
	let Vec2 { x: dx, y: dy } = ev.delta;
	let sideways = dx != 0.0;
	let dx = if ev.mods.shift && dx == 0.0 { dy } else { dx };
	if dx == 0.0 || (dx.abs() < dy.abs() && !ev.mods.shift) {
		return;
	}
	let Some(cell) = doc
		.children(space)
		.iter()
		.find_map(|&s| doc.state::<Runs>(s).and_then(|n| n.old.or(n.new)))
		.and_then(|t| doc.parent(t))
	else {
		return;
	};
	let width = doc.rect_now(cell).raw().w;
	let max = ((state.wide as f32).mul_add(state.cw, 24.0 * state.pad) - width).max(0.0);
	let kx = (state.kx + dx).clamp(0.0, max);
	if (kx - state.kx).abs() < 0.5 {
		if !sideways {
			ev.prevent();
		}
		return;
	}
	ev.prevent();
	if let Some(state_mut) = doc.state_mut::<ScrollData>(scroll) {
		state_mut.kx = kx;
	}
	for i in 0..doc.children(space).len() {
		let slot = doc.children(space)[i];
		let Some(runs) = doc.state::<Runs>(slot).copied() else {
			continue;
		};
		for t in runs.old.into_iter().chain(runs.new) {
			doc.style(t).set(P::Transform, Transform::translate_x(-kx));
		}
	}
}

/// Reveals what `how` names of block `id`'s folded run `run` (new lines).
pub(super) fn expand_gap(app: &mut Tern, id: u64, run: std::ops::Range<u32>, how: Expand) {
	if let Some(diff) = surface_mut(app, id)
		&& diff.body.fold.reveal.expand(run, how)
	{
		diff.body.fold.changed = true;
		app.render();
	}
}

/// Z: reveals [`STEP`] more unchanged lines above and below block
/// `id`'s current hunk.
pub fn expand_context(app: &mut Tern, id: u64) {
	let Some(hunk) = super::open(app, id).map(|o| o.hunk) else {
		return;
	};
	if let Some(b) = surface_mut(app, id).map(|d| &mut d.body)
		&& b.fold.reveal.around(&b.regions, hunk)
	{
		b.fold.changed = true;
		app.render();
	}
}

/// ⇧Z: reveals every unchanged line of block `id`'s diff, or folds them all
/// away again once none is hidden.
pub fn toggle_all_context(app: &mut Tern, id: u64) {
	let changed = surface_mut(app, id).is_some_and(|d| {
		let b = &mut d.body;
		if b.regions.is_empty() {
			return false;
		}
		if b.fold.reveal.hides(&b.regions) {
			b.fold.reveal.all(&b.regions);
		} else {
			b.fold.reveal.clear();
		}
		b.fold.changed = true;
		true
	});
	if changed {
		app.render();
	}
}

/// Picks the change rows of the hunk headed by diff row `header` of block
/// `id` and stages or unstages them, or asks to discard them.
fn apply_hunk(app: &mut Tern, id: u64, revision: u64, header: usize, action: RowAction) {
	let Some(b) = surface(app, id).map(|d| &d.body) else {
		return;
	};
	let Some(Show::Diff(doc)) = &b.data.source else {
		return;
	};
	// A deferred action must not stage the same numeric row of a new
	// document. Expanding gaps and wrapping never renumber source rows.
	if b.data.revision != revision
		|| !super::open(app, id)
			.is_some_and(|o| o.mode == OpenMode::Diff && o.diff().is_some_and(|d| Rc::ptr_eq(d, doc)))
	{
		return;
	}
	let doc = Rc::clone(doc);
	let mut rows = model::hunk_rows(&doc, header)
		.filter(|&r| model::is_change(doc.rows[r].kind))
		.peekable();
	if rows.peek().is_none() {
		return;
	}
	git::with_repo(app, id, |repo, notes| {
		repo.clear_rows();
		for r in rows {
			repo.pick_row(r, false, true);
		}
		if action != RowAction::Discard {
			repo.apply_rows(action, notes);
		}
	});
	if action == RowAction::Discard {
		if crate::view::phone::on(app) {
			git::changes::confirm_rows(app, id);
		} else if let Some(origin) = Origin::block(app, id) {
			dialog::open(app, &origin, dialog::Form::DiscardRows);
		}
	} else if crate::view::phone::on(app) {
		touch::haptic(app, Haptic::Light);
	}
	app.render();
}
