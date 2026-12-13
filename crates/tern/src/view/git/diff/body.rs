//! The rows: a scroller over a uniform virtual container (`.kd-space`) whose
//! engine-mounted slots hold the visual rows in view; a row is rebuilt in
//! its slot when its state (picked, find hit, current hunk) changes.
//!
//! Lines are split into spans at token, intraline-mark and find-hit
//! boundaries; tokens come from a background highlight [`Job`], so rows
//! first show plain and re-render as their spans land. While a diff streams
//! in, the new side shows as a provisional whole-file view; the whole file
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
	model::{DiffDoc, FileDoc, Line, Rev, RowKind, Scope, short},
	repo::{Lines, Open, OpenMode, RowAction},
};
use stencil_highlight::{Grammar, Job, Spans, Token};
use stencil_i18n::tr;
use stencil_math::{Size, Vec2};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, Items, NodeId, PointerButton, ScrollBehavior, Tag, Ui,
	css::{Length, Property as P, TransformFn},
	ui,
};

use super::{
	comments::{self, Target},
	font, minimap, model, nodes,
	snippet::Picked,
	split, surface, surface_mut,
};
use crate::{
	reviews::{self, Comment},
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
	/// A comparable identity (documents by pointer).
	fn key(&self) -> ShowKey {
		match self {
			Self::Loading => ShowKey::Loading,
			Self::Error(e) => ShowKey::Error(e.clone()),
			Self::Binary => ShowKey::Binary,
			Self::Empty(t, _) => ShowKey::Empty(t.clone()),
			Self::Diff(d) => ShowKey::Diff(Rc::as_ptr(d).addr()),
			Self::File(f) => ShowKey::File(Rc::as_ptr(f).addr()),
			Self::Stream(stream) => ShowKey::Stream(*stream),
			Self::Assets(d) => ShowKey::Assets(Rc::as_ptr(d).addr()),
		}
	}
}

/// [`Show`] by identity.
#[derive(Clone, Debug, PartialEq, Eq)]
enum ShowKey {
	/// Loading.
	Loading,
	/// Failed with this message.
	Error(String),
	/// Binary.
	Binary,
	/// Empty with this title.
	Empty(std::borrow::Cow<'static, str>),
	/// This diff.
	Diff(usize),
	/// This file.
	File(usize),
	/// This streaming diff (job ticket and run).
	Stream((u64, u32)),
	/// This media diff.
	Assets(usize),
}

/// Everything the built rows depend on besides per-row state.
#[derive(Clone, Debug, PartialEq, Eq)]
struct BodyKey {
	/// Content.
	show:   ShowKey,
	/// Side by side.
	split:  bool,
	/// Text size (px).
	font:   u16,
	/// Rows can be picked (a working-tree diff that can be patched, or off
	/// the phone a commit's or range's, for selection only).
	pick:   bool,
	/// Find query (hit spans).
	query:  String,
	/// Word wrap: the scroller width (px) the rows wrap to.
	wrap:   Option<u32>,
	/// The unchanged lines revealed around the hunks.
	reveal: Reveal,
	/// A review's rows: each line offers a comment.
	review: bool,
	/// The comments under the lines (a fingerprint) and the scroller width
	/// (px) their text wraps to; `None` without any.
	notes:  Option<(u64, u32)>,
}

/// Per-row state a built row reflects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SlotKey {
	/// Its syntax spans had landed.
	lit:    bool,
	/// Picked for line staging.
	picked: bool,
	/// 0 no find hit, 1 a hit, 2 the current hit.
	hit:    u8,
	/// The current hunk's header.
	hunk:   bool,
	/// The line cursor is on it.
	cursor: bool,
	/// It shows a line the comment being written is on.
	draft:  bool,
}

impl SlotKey {
	/// Whether a row built for `self` shows what one for `other` would:
	/// the rest of the state is classes on the row ([`mark`]).
	const fn same_content(self, other: Self) -> bool {
		self.lit == other.lit && (self.hit > 0) == (other.hit > 0)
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

/// One built row.
#[derive(Clone, Debug)]
struct Slot {
	/// Visual row index.
	idx:   usize,
	/// The item element holding the row (stays while the row is rebuilt).
	item:  NodeId,
	/// [`Body::epoch`] it was built in.
	epoch: u64,
	/// `.kd-r`.
	node:  NodeId,
	/// State it was built with.
	key:   SlotKey,
	/// Its `.kd-t` text runs (shifted by the sideways offset).
	texts: Vec<NodeId>,
	/// Its `.kd-c` code cells (their width bounds the sideways offset).
	cells: Vec<NodeId>,
}

/// Row state.
#[derive(Default)]
pub struct Body {
	/// What the rows were built from.
	key:     Option<BodyKey>,
	/// Visual rows.
	layout:  Layout,
	/// The diff shown.
	doc:     Option<Rc<DiffDoc>>,
	/// The new side of the streaming diff shown (provisional file view).
	stream:  Option<Lines>,
	/// Background highlighting of what is shown.
	hl:      Option<Hl>,
	/// Whole file: the column header's line and change count.
	file_ct: Option<NodeId>,
	/// Mounted rows.
	slots:   Vec<Slot>,
	/// Bumped by every rebuild: rows built before it rebuild.
	epoch:   u64,
	/// Row height (px).
	rh:      f32,
	/// Glyph advance (px).
	cw:      f32,
	/// The text size over the default (`--tn-zoom`, which the rows' paddings,
	/// markers and hunk buttons multiply in the sheet): the constants
	/// mirroring them scale by it.
	pad:     f32,
	/// Sideways offset of the text (px).
	kx:      f32,
	/// Longest line (bytes).
	wide:    usize,
	/// A gutter drag: its anchor diff row and the row last reached.
	drag:    Option<(usize, usize)>,
	/// Word wrap: characters per visual row (0: no wrap).
	cols:    usize,
	/// Word wrap: each visual row's segment of its line.
	seg:     Vec<u32>,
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
	/// The comments under the lines ([`Vis::Note`] rows), by note index.
	notes:   Vec<NoteRow>,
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
	owner:  Option<(String, Scope)>,
	/// The revealed lines.
	reveal: Reveal,
}

impl Body {
	/// Row height (px).
	pub const fn row_height(&self) -> f32 {
		self.rh
	}

	/// Visual rows.
	pub const fn layout(&self) -> &Layout {
		&self.layout
	}

	/// The diff shown.
	pub fn doc_ref(&self) -> Option<&DiffDoc> {
		self.doc.as_deref()
	}

	/// The lines comment `id` shows on, while it shows.
	pub(super) fn note_lines(&self, id: u64) -> Option<(u32, u32)> {
		self.notes.iter().find(|n| n.id == id).map(|n| n.lines)
	}
}

/// What a highlight job was fed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HlSource {
	/// Both whole sides of the diff streamed under this ticket and run
	/// (stream 0 old, 1 new, by line number).
	Sides((u64, u32)),
	/// The hunks of this diff (by pointer), each side restarting at every
	/// hunk.
	Hunks(usize),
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

/// Drops every row of block `id` (the surface closed).
pub fn reset(app: &mut Tern, id: u64) {
	let Some((ui, diff)) = split(app, id) else {
		return;
	};
	let n = diff.n;
	let b = &mut diff.body;
	b.slots.clear();
	ui.clear_items(n.space);
	ui.clear_children(n.space);
	*b = Body::default();
	ui.clear_children(n.state);
	ui.clear_children(n.cols);
	minimap::clear(ui, diff);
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
		OpenMode::Diff => open
			.doc
			.as_ref()
			.filter(|d| d.request == open.request)
			.map_or_else(pending, of_doc),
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
		.and_then(|d| d.body.key.as_ref())
		.is_some_and(|k| !matches!(k.show, ShowKey::Loading | ShowKey::Stream(_)))
}

/// Rebuilds block `id`'s rows when their content changed, then applies a
/// pending seek and fills the viewport.
pub fn sync(app: &mut Tern, id: u64) {
	let Some(show) = show(app, id) else {
		return;
	};
	let owner = super::open(app, id).map(|o| (o.request.path.clone(), o.request.scope.clone()));
	if let Some(diff) = surface_mut(app, id)
		&& diff.body.fold.owner != owner
	{
		diff.body.fold = Fold { owner, reveal: Reveal::default() };
	}
	let Some(open) = super::open(app, id) else {
		return;
	};
	let Some(n) = nodes(app, id) else {
		return;
	};
	let reveal = surface(app, id).map_or_default(|d| d.body.fold.reveal.clone());
	let review = git::review::is(app, id);
	let notes = notes_key(app, id, &show, n.scroll);
	let key = BodyKey {
		show: show.key(),
		split: super::splits(app) && matches!(show, Show::Diff(_)),
		font: font(app),
		pick: open.mode == OpenMode::Diff
			&& match open.request.scope {
				Scope::Staged | Scope::Unstaged => open.doc.as_ref().is_none_or(|d| d.patchable),
				// Selection only, for Send Selection to Agent and Copy: the
				// phone's thumb bar offers neither.
				Scope::Commit(_) | Scope::Range { .. } | Scope::Compare { .. } => {
					!crate::view::phone::on(app)
				},
			},
		query: open.search.as_ref().map_or_default(|s| s.query.clone()),
		wrap: (super::wraps(app) && matches!(show, Show::Diff(_))).then(|| {
			let s = app.ui.client_size(n.scroll);
			wrap_width(s)
		}),
		reveal,
		review,
		notes,
	};
	let Some(diff) = surface(app, id) else {
		return;
	};
	let content_changed = diff.body.key.as_ref().is_none_or(|k| k.show != key.show);
	let rebuilt = diff.body.key.as_ref() != Some(&key);
	if rebuilt {
		rebuild(app, id, &show, key);
	}
	if let Show::Stream(_) = show {
		grow(app, id, &show);
	}
	highlight(app, id, &show, content_changed);
	if let Show::File(file) = &show {
		if rebuilt {
			// The column header and minimap were rebuilt empty.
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

/// The comments on review `id`'s open file in what it reads, oldest first
/// (none in other blocks).
fn comments_on(app: &Tern, id: u64) -> Vec<Comment> {
	let Some(open) = super::open(app, id) else {
		return Vec::new();
	};
	if !git::review::is(app, id) {
		return Vec::new();
	}
	let source = git::review::notes_source(app, id);
	git::root(app, id)
		.and_then(|root| app.session.reviews.get(&root))
		.map_or_default(|notes| notes.on(&source, &open.request.path).cloned().collect())
}

/// What review `id`'s comments make of its rows ([`BodyKey::notes`]):
/// their fingerprint and the width of `scroll`, which their text wraps
/// to, while a diff shows and the file has any.
fn notes_key(app: &Tern, id: u64, show: &Show, scroll: NodeId) -> Option<(u64, u32)> {
	if !matches!(show, Show::Diff(_)) {
		return None;
	}
	let comments = comments_on(app, id);
	if comments.is_empty() {
		return None;
	}
	let mut h = stencil_hash::hasher();
	comments.hash(&mut h);
	let s = app.ui.client_size(scroll);
	Some((h.finish(), wrap_width(s)))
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
	let Some(doc) = b
		.doc
		.as_ref()
		.filter(|d| d.request.path == who.0 && d.request.scope == who.1)
	else {
		return;
	};
	b.land = None;
	let len = b.layout.len();
	if len == 0 {
		b.cursor = None;
		return;
	}
	let hunks = doc.hunks.len();
	let change = match land {
		Land::Change(h) => Some(h.min(hunks.saturating_sub(1))),
		Land::LastChange => Some(hunks.saturating_sub(1)),
		Land::Top | Land::Bottom => None,
	};
	let header = change.and_then(|h| {
		b.layout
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
	let Some(doc) = &b.doc else {
		return header;
	};
	b.layout.vis[header + 1..]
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
	let len = b.layout.len();
	if b.doc.is_none() || len == 0 {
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
		None if b.rh > 0.0 => {
			let top = app.ui.node(scroll).scroll[1] / b.rh;
			#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a row index")]
			let row = top.max(0.0).ceil() as usize;
			row.min(len - 1)
		},
		None => 0,
	};
	let hunk = b.layout.vis[..=vis].iter().rev().find_map(|v| match v {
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
	let vis = b.layout.vis.get(..=at)?;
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
	let (scroll, rh) = (diff.n.scroll, diff.body.rh);
	let h = app.ui.rect(scroll).h;
	let top = app.ui.node(scroll).scroll[1];
	let y = vis as f32 * rh;
	let margin = (rh * 3.0).min(h / 3.0);
	let to = if y < top + margin {
		(y - margin).max(0.0)
	} else if y + rh > top + h - margin {
		y + rh - h + margin
	} else {
		return;
	};
	app.ui.scroll_to(scroll, 0.0, to, ScrollBehavior::Instant);
}

/// Pulls newly highlighted batches of block `id` and re-renders the rows
/// they light.
pub fn poll(app: &mut Tern, id: u64) {
	let landed = surface_mut(app, id)
		.and_then(|d| d.body.hl.as_mut())
		.is_some_and(|h| h.job.sync());
	if landed {
		fill(app, id);
	}
}

/// Whether every row of block `id` in view has its syntax spans (or will
/// get none); `None` while no row shows.
pub fn lit(app: &Tern, id: u64) -> Option<bool> {
	let slots = &surface(app, id)?.body.slots;
	(!slots.is_empty()).then(|| slots.iter().all(|s| s.key.lit))
}

/// Block `id`'s streaming diff gained lines: extends the provisional file
/// view.
fn grow(app: &mut Tern, id: u64, show: &Show) {
	let Some(new) = super::open(app, id)
		.and_then(|o| o.sides.as_ref())
		.map(|s| s.new.clone())
	else {
		return;
	};
	let Some((ui, diff)) = split(app, id) else {
		return;
	};
	let n = diff.n;
	let b = &mut diff.body;
	let Some(shown) = &b.stream else {
		return;
	};
	if new.len() <= shown.len() {
		return;
	}
	b.wide = new.chunks()[shown.chunks().len()..]
		.iter()
		.flat_map(|chunk| chunk.iter())
		.map(String::len)
		.fold(b.wide, usize::max);
	b.layout = layout::file(new.len());
	b.stream = Some(new);
	let gw = (b.layout_digits() as f32)
		.mul_add(b.cw, 14.0 * b.pad)
		.round();
	ui.style(n.root).var("--kd-gw", Length::Px(gw));
	ui.set_uniform_items(n.space, b.layout.len(), b.rh);
	cols(app, id, show, false);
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
	let path = open.request.path.clone();
	let sides = open
		.sides
		.as_ref()
		.map(|s| (s.key(), s.doc, s.old.clone(), s.new.clone()));
	let current = surface(app, id).and_then(|d| d.body.hl.as_ref().map(|h| h.source));
	let want = if content_changed || current.is_none() {
		match show {
			Show::Stream(stream) => Some(HlSource::Sides(*stream)),
			Show::Diff(doc) => Some(match &sides {
				Some((stream, true, ..)) => HlSource::Sides(*stream),
				_ => HlSource::Hunks(Rc::as_ptr(doc).addr()),
			}),
			_ => None,
		}
	} else {
		current
	};
	let Some(want) = want else {
		if let Some(diff) = surface_mut(app, id) {
			diff.body.hl = None;
		}
		return;
	};
	if current != Some(want) {
		let mut hl = Hl::start(app, &path, want);
		if let (HlSource::Hunks(_), Show::Diff(doc)) = (want, show) {
			hl.feed_hunks(doc);
		}
		if let Some(diff) = surface_mut(app, id) {
			diff.body.hl = Some(hl);
		}
	}
	if let HlSource::Sides(stream) = want
		&& let Some((_, _, old, new)) = sides.filter(|s| s.0 == stream)
		&& let Some(hl) = surface_mut(app, id).and_then(|d| d.body.hl.as_mut())
	{
		hl.feed_sides(&old, &new);
	}
}

/// Rebuilds block `id`'s layout, highlighting, header labels and state
/// card.
fn rebuild(app: &mut Tern, id: u64, show: &Show, key: BodyKey) {
	let _span = tracing::trace_span!("diff_layout", id).entered();
	let stream = match show {
		Show::Stream(_) => super::open(app, id)
			.and_then(|o| o.sides.as_ref())
			.map(|s| s.new.clone()),
		_ => None,
	};
	let content_changed = surface(app, id)
		.and_then(|d| d.body.key.as_ref())
		.is_none_or(|k| k.show != key.show);
	let context = match show {
		Show::Diff(doc) if content_changed => whole_sides(app, id, doc),
		_ => None,
	};
	let comments = if key.notes.is_some() {
		comments_on(app, id)
	} else {
		Vec::new()
	};
	let Some((ui, diff)) = split(app, id) else {
		return;
	};
	let n = diff.n;
	let b = &mut diff.body;
	let same_content = b
		.key
		.as_ref()
		.is_some_and(|k| k.show == key.show && k.split == key.split);
	// Every mounted row rebuilds in its slot on the next fill.
	b.epoch += 1;
	let font = f32::from(key.font);
	b.rh = (font * 5.0 / 3.0).round();
	b.cw = font * ADVANCE;
	b.pad = font / f32::from(crate::settings::DEFAULT_FONT);
	if content_changed {
		b.kx = 0.0;
		(b.sides, b.regions) = context.map_or_default(|(sides, regions)| (Some(sides), regions));
	}
	if !same_content {
		b.doc = None;
		b.stream = None;
		b.file_ct = None;
		b.layout = Layout::default();
		b.wide = 0;
		match show {
			Show::Diff(doc) => {
				b.layout = if key.split {
					model::split(doc)
				} else {
					model::unified(doc)
				};
				b.doc = Some(Rc::clone(doc));
			},
			Show::Stream(_) => {
				if let Some(lines) = stream {
					b.layout = layout::file(lines.len());
					b.wide = lines
						.chunks()
						.iter()
						.flat_map(|chunk| chunk.iter())
						.map(String::len)
						.max()
						.unwrap_or(0);
					b.stream = Some(lines);
				}
			},
			_ => {},
		}
	}
	shape(b, show, &key, &comments);
	let rows = b.layout.len();
	let digits = b.layout_digits();
	let gw = (digits as f32).mul_add(b.cw, 14.0 * b.pad).round();
	ui.style(n.root)
		.var("--kd-fs", Length::Px(font))
		.var("--kd-rh", Length::Px(b.rh))
		.var("--kd-gw", Length::Px(gw));
	ui.set_uniform_items(n.space, rows, b.rh);
	ui.set_items(n.space, Items {
		mount:   Box::new(move |app: &mut Tern, idx| mount_row(app, id, idx)),
		unmount: Box::new(move |app: &mut Tern, _, el| unmount_row(app, id, el)),
	});
	let text = matches!(show, Show::Diff(_) | Show::File(_) | Show::Stream(_));
	ui.toggle_class(n.view, "st", !text);
	ui.toggle_class(n.view, "split", key.split);
	ui.toggle_class(n.view, "file", matches!(show, Show::File(_) | Show::Stream(_)));
	ui.toggle_class(n.view, "whole", matches!(show, Show::File(_)));
	ui.toggle_class(n.root, "wip", key.pick);
	// The whole file shows the code view's own rail.
	ui.toggle_class(n.body, "nomini", !text || matches!(show, Show::File(_)));
	let split_rows = key.split;
	state(app, id, show);
	cols(app, id, show, split_rows);
	minimap::rebuild(app, id);
	if let Some(diff) = surface_mut(app, id) {
		diff.body.key = Some(key);
	}
}

/// The width (px) rows wrap to in a scroller of `size`.
#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a clamped px width")]
const fn wrap_width(size: Size) -> u32 {
	size.w.max(0.0).round() as u32
}

/// Applies the unchanged lines around the hunks (folded or revealed), word
/// wrap and `comments` (rows under their lines) to the layout of a diff or
/// file (recomputed from the full layout, so turning wrap off restores
/// it), and measures its longest line.
fn shape(b: &mut Body, show: &Show, key: &BodyKey, comments: &[Comment]) {
	b.seg.clear();
	b.cols = 0;
	b.notes.clear();
	let base = match show {
		Show::Diff(doc) => {
			let full = if key.split {
				model::split(doc)
			} else {
				model::unified(doc)
			};
			let full = model::unfold(doc, &full, &b.regions, &key.reveal);
			b.wide = doc
				.rows
				.iter()
				.flat_map(|r| [&r.old, &r.new])
				.flatten()
				.map(|l| l.text.len())
				.chain(
					full
						.vis
						.iter()
						.map(|&v| b.ctx_text(v).map_or_default(|[o, n]| o.len().max(n.len()))),
				)
				.max()
				.unwrap_or(0);
			full
		},
		_ => return,
	};
	let Some(width) = key.wrap else {
		b.layout = base;
		place_notes(b, comments, key);
		return;
	};
	b.kx = 0.0;
	#[expect(clippy::cast_precision_loss, reason = "line-number digits and px widths are small")]
	let (gw, width) = ((b.layout_digits() as f32).mul_add(b.cw, 14.0 * b.pad), width as f32);
	let (text, gutters) = match show {
		_ if key.split => (width / 2.0, 18.0f32.mul_add(b.pad, gw)),
		_ => (width, gw.mul_add(2.0, 18.0 * b.pad)),
	};
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "clamped to at least 8"
	)]
	let cols = (24.0f32.mul_add(-b.pad, text - gutters) / b.cw.max(1.0))
		.floor()
		.max(8.0) as usize;
	let Show::Diff(doc) = show else {
		return;
	};
	let (layout, seg) = layout::wrap(&base, |v| match b.ctx_text(v) {
		Some([old, new]) if key.split => model::wrap_rows(old, cols).max(model::wrap_rows(new, cols)),
		Some([_, new]) => model::wrap_rows(new, cols),
		None => model::vis_rows(doc, v, cols),
	});
	b.layout = layout;
	b.seg = seg;
	b.cols = cols;
	place_notes(b, comments, key);
}

/// Puts `comments` under their lines ([`Vis::Note`] rows, [`NoteRow`]):
/// each under the last row showing a line up to the one it ends on now
/// ([`Comment::locate`]; a folded gap holding it, when hidden), its text
/// wrapped to `key`'s notes width.
fn place_notes(b: &mut Body, comments: &[Comment], key: &BodyKey) {
	let (Some(doc), Some((_, width))) = (b.doc.clone(), key.notes) else {
		return;
	};
	let known = model::known_lines(&doc);
	let sides = b.sides.clone();
	let cols = note_cols(b, width, key.split);
	let mut inserts = Vec::with_capacity(comments.len());
	for c in comments {
		let now = c.locate(|no| side_text(sides.as_ref(), &known, c.side, no));
		let (start, end) = now.unwrap_or((c.start, c.end));
		let after = b
			.layout
			.vis
			.iter()
			.rposition(|&v| model::side_line(&doc, v, c.side).is_some_and(|no| no <= end))
			.unwrap_or(0);
		let text = model::wrap_note(&c.text, cols);
		let rows = u32::try_from(text.len() + 1).unwrap_or(u32::MAX);
		inserts.push(layout::Insert { after, note: b.notes.len(), rows });
		b.notes.push(NoteRow {
			id: c.id,
			lines: (start, end),
			text,
			at: c.at,
			outdated: now.is_none(),
		});
	}
	inserts.sort_by_key(|i| i.after);
	(b.layout, b.seg) = layout::annotate(&b.layout, &b.seg, &inserts);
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
	let gw = (b.layout_digits() as f32).mul_add(b.cw, 14.0 * b.pad);
	let gutters = if split { gw } else { gw * 2.0 };
	let left = 20.0f32.mul_add(b.pad, gutters);
	let text = 40.0f32.mul_add(-b.pad, width as f32 - left);
	(text / b.cw.max(1.0)).floor().max(16.0) as usize
}

impl Body {
	/// The byte range of `text` visual row `idx` shows (all of it without
	/// wrap); a wrapped row's hanging indent goes on `cell` (`--kd-hang`,
	/// cells).
	fn span(
		&self,
		ui: &mut Ui<Tern>,
		cell: NodeId,
		text: &str,
		idx: usize,
	) -> std::ops::Range<usize> {
		match self.seg.get(idx) {
			Some(&seg) if self.cols > 0 => {
				let (range, indent) = model::segment(text, self.cols, seg as usize);
				if indent > 0 {
					ui.style(cell).var("--kd-hang", indent);
				}
				range
			},
			_ => 0..text.len(),
		}
	}

	/// Digits of the largest line number shown (at least 3; the sides'
	/// lengths while unchanged lines can be revealed).
	fn layout_digits(&self) -> usize {
		let most = match &self.doc {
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
			None => self.stream.as_ref().map_or_default(Lines::len),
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
fn state(app: &mut Tern, id: u64, show: &Show) {
	let Some(n) = nodes(app, id) else {
		return;
	};
	let origin = Origin::block(app, id);
	let path = super::open(app, id).map_or_default(|o| o.request.path.clone());
	super::media::clear(app, id);
	let ui = &mut app.ui;
	ui.clear_children(n.state);
	match show {
		Show::Assets(doc) => {
			if let Some(assets) = &doc.assets {
				let labels = (side_label(&doc.old_label), side_label(&doc.new_label));
				super::media::mount(app, id, n.state, assets, labels);
			}
		},
		Show::Loading => {
			let sk =
				ui!(ui, n.state => <div class="kd-skel" aria-label={tr!("git.diff_body.loading")}/>)
					.root;
			for (i, w) in
				[62.0, 38.0, 74.0, 55.0, 0.0, 46.0, 68.0, 30.0, 58.0, 0.0, 71.0, 44.0, 36.0, 63.0, 52.0]
					.iter()
					.enumerate()
			{
				let r =
					ui!(ui, sk => <div class="kd-sk-r"><span class="g"/><span ref=bar class="b"/></div>);
				ui.style(r.bar).set(P::Width, Length::Percent(*w));
				ui.style(r.root)
					.set(P::AnimationDelay, Duration::from_millis(i as u64 * 40));
			}
		},
		Show::Error(message) => {
			ui!(ui, n.state =>
				<div class="kd-card err">
					<span class="kd-card-ic"><i:warn/></span>
					<div class="kd-card-t">{tr!("git.diff_body.couldn_t_load_this_file")}</div>
					<pre class="kd-card-m">{message.clone()}</pre>
				</div>
			);
		},
		Show::Binary => {
			let card = ui!(ui, n.state =>
				<div class="kd-card">
					<span class="kd-card-ic"><i:box/></span>
					<div class="kd-card-t">{tr!("git.diff_body.binary_file")}</div>
					<div class="kd-card-s">{tr!("git.diff_body.there_is_no_text_to_compare")}</div>
				</div>
			)
			.root;
			// The default app is this machine's: for its repositories.
			if let Some(origin) = origin.filter(menus::here) {
				ui!(ui, card =>
					<button class="btn sm" on:click={move |app: &mut Tern, _| menus::open_default(app, &origin, &path)}><i:open/>{tr!("git.diff_body.open_file")}</button>
				);
			}
		},
		Show::Empty(title, hint) => {
			ui!(ui, n.state =>
				<div class="kd-card">
					<span class="kd-card-ic"><i:check/></span>
					<div class="kd-card-t">{title.as_ref()}</div>
					<div class="kd-card-s">{hint.as_ref()}</div>
				</div>
			);
		},
		Show::Diff(_) | Show::File(_) | Show::Stream(_) => {},
	}
}

/// Block `id`'s column header: old / new labels, or the file's revision.
fn cols(app: &mut Tern, id: u64, show: &Show, split: bool) {
	let Some(diff) = surface(app, id) else {
		return;
	};
	let n = diff.n;
	let lines = diff.body.stream.as_ref().map_or_default(Lines::len);
	let ui = &mut app.ui;
	ui.clear_children(n.cols);
	match show {
		Show::Diff(doc) => {
			let (old, new) = (side_label(&doc.old_label), side_label(&doc.new_label));
			let stat = stencil_diff::patch::Diffstat {
				added:   doc.adds as usize,
				removed: doc.dels as usize,
			};
			if split {
				ui!(ui, n.cols =>
					<div class="kd-w">
						<div class="kd-col o"><span class="pm">"−"</span><span class="lb">{old}</span><span class="ct">{tr!("git.diff_body.count_plural_one_deletion_other_deletions", count = stat.removed)}</span></div>
						<div class="kd-col n"><span class="pm">"+"</span><span class="lb">{new}</span><span class="ct">{tr!("git.diff_body.count_plural_one_addition_other_additions", count = stat.added)}</span></div>
					</div>
				);
			} else {
				ui!(ui, n.cols =>
					<div class="kd-col u">
						<span class="lb o">{old}</span><i:chev-r/><span class="lb n">{new}</span>
						<span class="spacer"/>
						<span class="ct">{format!("{} · {}", tr!("git.diff_body.count_plural_one_change_other_changes", count = doc.hunks.len()), tr!("git.diff_body.count_plural_one_row_other_rows", count = doc.rows.len()))}</span>
					</div>
				);
			}
		},
		Show::File(file) => {
			let rev = match &file.rev {
				Rev::Worktree => tr!("git.diff_body.working_tree").into_owned(),
				Rev::Index => tr!("git.diff_body.index").into_owned(),
				Rev::Commit(commit) => tr!("git.diff_body.at_value", value = short(commit)),
			};
			let r = ui!(ui, n.cols =>
				<div class="kd-col u">
					<span class="lb">{rev}</span>
					<span class="spacer"/>
					<span ref=ct class="ct"/>
				</div>
			);
			if let Some(diff) = surface_mut(app, id) {
				diff.body.file_ct = Some(r.ct);
			}
			file_counts(app, id);
		},
		Show::Stream(_) => {
			ui!(ui, n.cols =>
				<div class="kd-col u">
					<span class="lb">{tr!("git.diff_body.loading_changes")}</span>
					<span class="spacer"/>
					<span class="ct">{tr!("git.diff_body.count_plural_one_line_other_lines", count = lines)}</span>
				</div>
			);
		},
		_ => {},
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
	if b.layout.is_empty() || b.stream.is_some() {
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
	let vis = if b.doc.is_some() { b.layout.at(row) } else { 0 };
	scroll_to_vis(app, id, vis);
}

/// Shows block `id`'s whole file's line and change counts in the column
/// header.
pub fn file_counts(app: &mut Tern, id: u64) {
	let Some(ct) = surface(app, id).and_then(|d| d.body.file_ct) else {
		return;
	};
	let Some((lines, changes)) = editor::counts(app, id) else {
		return;
	};
	let ui = &mut app.ui;
	ui.clear_children(ct);
	ui.append_text(ct, &tr!("git.diff_body.count_plural_one_line_other_lines", count = lines));
	if changes > 0 {
		ui!(ui, ct => <span class="chg">{format!(" · {}", tr!("git.diff_body.count_plural_one_change_other_changes", count = changes))}</span>);
	}
}

/// Scrolls block `id`'s visual row `vis` to a third of the viewport (the
/// top for the first rows), smoothly when near.
pub fn scroll_to_vis(app: &mut Tern, id: u64, vis: usize) {
	let Some(diff) = surface(app, id) else {
		return;
	};
	let (scroll, rh) = (diff.n.scroll, diff.body.rh);
	let h = app.ui.rect(scroll).h;
	let y = (vis as f32).mul_add(rh, -(h / 3.0)).max(0.0);
	let y = if vis < 4 { 0.0 } else { y };
	let top = app.ui.node(scroll).scroll[1];
	let behavior = if (y - top).abs() < h * 3.0 {
		ScrollBehavior::Smooth
	} else {
		ScrollBehavior::Instant
	};
	app.ui.scroll_to(scroll, 0.0, y, behavior);
}

/// Block `id`'s scroller moved: moves the minimap's thumb.
pub fn scrolled(app: &mut Tern, id: u64) {
	if surface(app, id).is_none_or(|d| d.body.rh <= 0.0) {
		return;
	}
	minimap::view(app, id);
	if crate::view::phone::on(app) {
		super::phone::sync_pin(app, id);
	}
}

/// Whether surface `diff`'s rows pick lines (a working-tree diff that can
/// be patched, or a commit's or range's).
pub(super) fn picks(diff: &super::Diff) -> bool {
	diff.body.key.as_ref().is_some_and(|k| k.pick)
}

/// The diff rows of block `id` the document's text selection covers, each
/// with the sides it covers (a unified row its side, a split row the
/// halves); empty without a selection in its rows. Only the rows in view
/// hold text to select.
pub(super) fn selected(app: &Tern, id: u64) -> BTreeMap<usize, Picked> {
	let mut out = BTreeMap::new();
	let Some(b) = surface(app, id).map(|d| &d.body) else {
		return out;
	};
	let (Some(doc), Some(_)) = (&b.doc, app.ui.input().selection()) else {
		return out;
	};
	for slot in b.slots.iter().filter(|s| s.epoch == b.epoch) {
		// A slot's text runs, one per side its row shows, in order.
		let (row, sides) = match b.layout.vis.get(slot.idx) {
			Some(&Vis::Line { row, side }) => (row, [Some(side), None]),
			Some(&Vis::Pair { row }) => {
				let Some(r) = doc.rows.get(row) else {
					continue;
				};
				let old = r.old.is_some().then_some(Side::Old);
				(row, [old, r.new.is_some().then_some(Side::New)])
			},
			_ => continue,
		};
		for (side, &text) in sides.into_iter().flatten().zip(&slot.texts) {
			if covered(&app.ui, text) {
				let p: &mut Picked = out.entry(row).or_default();
				p.old |= side != Side::New;
				p.new |= side != Side::Old;
			}
		}
	}
	out
}

/// Whether the document selection covers any text under `node`.
fn covered(ui: &Ui<Tern>, node: NodeId) -> bool {
	ui.contains(node)
		&& (stencil_ui::input::selection_range(ui, node).is_some()
			|| ui.children(node).iter().any(|&child| covered(ui, child)))
}

/// The hunk under the top of block `id`'s rows: its index, header row and
/// `@@` header; the first hunk above the first one's header.
pub(super) fn top_hunk(app: &Tern, id: u64) -> Option<(usize, usize, String)> {
	let diff = surface(app, id)?;
	let b = &diff.body;
	let doc = b.doc.as_ref()?;
	if b.rh <= 0.0 || b.layout.is_empty() || doc.hunks.is_empty() {
		return None;
	}
	let top = app.ui.node(diff.n.scroll).scroll[1];
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a row index")]
	let at = ((top / b.rh).max(0.0) as usize).min(b.layout.len() - 1);
	let hunk = b.layout.vis[..=at]
		.iter()
		.rev()
		.find_map(|v| match *v {
			Vis::Hunk { hunk, .. } => Some(hunk),
			Vis::Line { row, .. } | Vis::Pair { row } => {
				doc.hunks.partition_point(|h| h.row <= row).checked_sub(1)
			},
			Vis::File { .. } | Vis::Gap { .. } | Vis::Ctx { .. } | Vis::Note { .. } => None,
		})
		.unwrap_or(0);
	let h = doc.hunks.get(hunk)?;
	Some((hunk, h.row, h.header.clone()))
}

/// Re-wraps block `id`'s rows when the scroller's width changed.
pub fn refit(app: &mut Tern, id: u64) {
	let Some(diff) = surface(app, id) else {
		return;
	};
	let size = app.ui.client_size(diff.n.scroll);
	let width = wrap_width(size);
	let rewrap = diff.body.key.as_ref().is_some_and(|k| {
		k.wrap.is_some_and(|w| w != width) || k.notes.is_some_and(|(_, w)| w != width)
	});
	if rewrap {
		sync(app, id);
	}
}

/// The per-row state inputs of the open file.
struct Marks {
	/// Picked diff rows.
	picked: Vec<usize>,
	/// Find hit rows (sorted).
	hits:   Vec<usize>,
	/// The current hit row.
	cur:    Option<usize>,
	/// The current hunk.
	hunk:   usize,
	/// The line cursor's visual row.
	cursor: Option<usize>,
	/// The lines the comment being written is on.
	draft:  Option<(reviews::Side, u32, u32)>,
}

/// The per-row state inputs of block `id`'s open file.
fn marks(app: &Tern, id: u64) -> Option<Marks> {
	let open = super::open(app, id)?;
	let search = open.search.as_ref();
	let cursor = surface(app, id)
		.and_then(|d| d.body.cursor.as_ref())
		.filter(|c| c.owner.0 == open.request.path && c.owner.1 == open.request.scope)
		.map(|c| c.vis);
	Some(Marks {
		picked: open.rows.iter().copied().collect(),
		hits: search.map_or_default(|s| s.hits.clone()),
		cur: search.and_then(|s| s.hits.get(s.cur).copied()),
		hunk: open.hunk,
		cursor,
		draft: comments::draft_lines(app, id),
	})
}

/// Mounts visual row `idx` of block `id` (detached, in its slot).
fn mount_row(app: &mut Tern, id: u64, idx: usize) -> NodeId {
	let marks = marks(app, id);
	let Tern { ui, stage, .. } = app;
	let slot = ui.create(Tag::Div);
	ui.add_class(slot, "kd-slot");
	let Some(diff) = stage.git_mut(id).map(|g| &mut g.diff) else {
		return slot;
	};
	let b = &mut diff.body;
	let (Some(marks), true) = (marks, idx < b.layout.len()) else {
		return slot;
	};
	let key = slot_key(b, idx, &marks);
	let query = b.key.as_ref().map_or_default(|k| k.query.clone());
	let row = build(ui, b, id, slot, idx, key, &query);
	b.slots.push(row);
	slot
}

/// Releases block `id`'s row slot `el`.
fn unmount_row(app: &mut Tern, id: u64, el: NodeId) {
	if let Some(diff) = surface_mut(app, id) {
		diff.body.slots.retain(|s| s.item != el);
	}
	app.ui.remove(el);
}

/// Rebuilds block `id`'s mounted rows whose state changed and moves the
/// minimap window.
pub fn fill(app: &mut Tern, id: u64) {
	let _span = tracing::trace_span!("diff_fill", id).entered();
	if surface(app, id).is_none_or(|d| d.body.layout.is_empty()) {
		return;
	}
	let Some(marks) = marks(app, id) else {
		return;
	};
	let Some((ui, diff)) = split(app, id) else {
		return;
	};
	let b = &mut diff.body;
	let query = b.key.as_ref().map_or_default(|k| k.query.clone());
	// Rows past the end leave on the next settle.
	let len = b.layout.len();
	for i in 0..b.slots.len() {
		let (idx, slot) = (b.slots[i].idx, b.slots[i].item);
		if idx >= len {
			continue;
		}
		let key = slot_key(b, idx, &marks);
		let s = &mut b.slots[i];
		if s.epoch != b.epoch || !s.key.same_content(key) {
			ui.clear_children(slot);
			let row = build(ui, b, id, slot, idx, key, &query);
			b.slots[i] = row;
		} else if s.key != key {
			// In place: a rebuilt row would drop the press on its buttons
			// that moved the line cursor onto it.
			mark(ui, s.node, key);
			s.key = key;
		}
	}
	scrolled(app, id);
}

/// The state row `idx` shows.
fn slot_key(b: &Body, idx: usize, m: &Marks) -> SlotKey {
	let vis = b.layout.vis[idx];
	let lit = row_lit(b, vis);
	let cursor = m.cursor == Some(idx);
	let draft = m
		.draft
		.zip(b.doc.as_ref())
		.is_some_and(|((side, start, end), doc)| model::on_lines(doc, vis, side, start, end));
	let Some(row) = vis.row() else {
		return SlotKey { lit, picked: false, hit: 0, hunk: false, cursor, draft };
	};
	let change = b
		.doc
		.as_ref()
		.is_some_and(|d| model::is_change(d.rows[row].kind));
	let hit = if m.cur == Some(row) {
		2
	} else {
		u8::from(m.hits.binary_search(&row).is_ok())
	};
	SlotKey {
		lit,
		picked: change && m.picked.binary_search(&row).is_ok(),
		hit,
		hunk: matches!(vis, Vis::Hunk { hunk, .. } if hunk == m.hunk),
		cursor,
		draft,
	}
}

/// Whether visual row `vis` has its syntax spans (or will get none).
fn row_lit(b: &Body, vis: Vis) -> bool {
	let Some(hl) = &b.hl else {
		return true;
	};
	let side = |row: usize, new: bool| {
		b.doc.as_ref().is_none_or(|doc| {
			let r = &doc.rows[row];
			let line = if new { r.new.as_ref() } else { r.old.as_ref() };
			line.is_none_or(|l| hl.row_spans(row, l, new).is_some())
		})
	};
	let ctx = |no: u32, new: bool| hl.line_spans(no as usize - 1, new).is_some();
	let split = b.key.as_ref().is_some_and(|k| k.split);
	match vis {
		Vis::Hunk { .. } | Vis::Gap { .. } | Vis::Note { .. } => true,
		Vis::Line { row, side: s } => side(row, s != Side::Old),
		Vis::Pair { row } => side(row, false) && side(row, true),
		Vis::File { line } => hl.line_spans(line, true).is_some(),
		Vis::Ctx { old, new } => !hl.whole() || (ctx(new, true) && (!split || ctx(old, false))),
	}
}

/// Builds visual row `idx` of block `id`.
fn build(
	ui: &mut Ui<Tern>,
	b: &Body,
	id: u64,
	slot_el: NodeId,
	idx: usize,
	key: SlotKey,
	query: &str,
) -> Slot {
	let node = ui.create(Tag::Div);
	ui.add_class(node, "kd-r");
	mark(ui, node, key);
	ui.toggle_class(node, "wc", b.seg.get(idx).is_some_and(|&s| s > 0));
	let mut slot =
		Slot { idx, item: slot_el, epoch: b.epoch, node, key, texts: Vec::new(), cells: Vec::new() };
	let query = if key.hit > 0 { query } else { "" };
	match b.layout.vis[idx] {
		Vis::Hunk { row, hunk } => hunk_row(ui, b, id, node, row, hunk),
		Vis::Line { row, side } => unified_row(ui, b, &mut slot, row, side, query),
		Vis::Pair { row } => split_row(ui, b, &mut slot, row, query),
		Vis::File { line } => file_row(ui, b, &mut slot, line),
		gap @ Vis::Gap { .. } => gap_row(ui, id, node, gap),
		Vis::Ctx { old, new } => ctx_row(ui, b, &mut slot, old, new),
		Vis::Note { note, line } => note_row(ui, b, id, node, note, line),
	}
	ui.append(slot_el, node);
	slot
}

/// Reflects `key`'s picked, find hit, current, line cursor and comment
/// draft states on row `node`.
fn mark(ui: &mut Ui<Tern>, node: NodeId, key: SlotKey) {
	ui.toggle_class(node, "pk", key.picked);
	ui.toggle_class(node, "hit", key.hit > 0);
	ui.toggle_class(node, "cur", key.hit == 2 || key.hunk);
	ui.toggle_class(node, "kc", key.cursor);
	ui.toggle_class(node, "cm", key.draft);
}

/// A gap row of block `id` ([`Vis::Gap`]): unchanged lines folded away, with
/// buttons that reveal [`STEP`] of them down from the lines above,
/// up from the lines below, or all (one button when that is few).
fn gap_row(ui: &mut Ui<Tern>, id: u64, node: NodeId, gap: Vis) {
	let Vis::Gap { old, new, len, above, below } = gap else {
		return;
	};
	ui.add_class(node, "gp");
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
	let r = ui!(ui, node =>
		<span class="kd-w">
			<span ref=acts class="kd-gx"/>
			<span class="kd-gl" title={span}>{lines}</span>
		</span>
	);
	let (start, end) = (new, new + len);
	let mut button = |how: Expand, label: String| {
		let b = ui!(ui, r.acts =>
			<button class="kd-xb" title={label.clone()} aria-label={label}
				on:click={move |app: &mut Tern, ev| { ev.stop(); expand_gap(app, id, start..end, how); }}/>
		)
		.root;
		match how {
			Expand::Up => {
				ui!(ui, b => <i:chev-up/>);
			},
			Expand::Down => {
				ui!(ui, b => <i:chev/>);
			},
			Expand::All => {
				ui!(ui, b => <i:unfold/>);
			},
		}
	};
	if len <= STEP {
		button(Expand::All, tr!("git.diff_body.expand_count", count = len as usize));
		return;
	}
	if above {
		button(Expand::Down, tr!("git.diff_body.expand_down_step_lines", step = STEP));
	}
	if below {
		button(Expand::Up, tr!("git.diff_body.expand_up_step_lines", step = STEP));
	}
	button(Expand::All, tr!("git.diff_body.expand_all_len_lines", len = len));
}

/// Row `line` of comment `note` under its lines in review `id`: its
/// header (the lines, when, Ask agent, Edit and Delete), else a row of its
/// text.
fn note_row(ui: &mut Ui<Tern>, b: &Body, id: u64, node: NodeId, note: usize, line: u32) {
	let Some(n) = b.notes.get(note) else {
		return;
	};
	ui.add_class(node, "nt");
	ui.toggle_class(node, "top", line == 0);
	ui.toggle_class(node, "end", line as usize == n.text.len());
	let card = ui!(ui, node =>
		<span class="kd-w"><span class="kd-nl"/><span ref=card class="kd-nc"/></span>
	)
	.card;
	if line > 0 {
		let text = n.text.get(line as usize - 1).cloned().unwrap_or_default();
		ui!(ui, card => <span class="kd-nt">{text}</span>);
		return;
	}
	let (comment, outdated) = (n.id, n.outdated);
	ui!(ui, card =>
		<span class="kd-nh">
			<i:message class="kd-ni"/>
			<span class="kd-nw">{Comment::lines_label(n.lines.0, n.lines.1)}</span>
			if outdated {
				<span class="kd-no" title={tr!("git.diff_body.the_line_reads_otherwise_now")}>{tr!("git.diff_body.outdated")}</span>
			}
			<span class="kd-nd">{fmt::short_date(n.at, fmt::now())}</span>
			<span class="spacer"/>
			<button class="kd-nb" title={tr!("git.diff_body.ask_an_agent_in_this_repository")} aria-label={tr!("git.diff_body.ask_an_agent_about_it")}
				on:click={move |app: &mut Tern, ev| { ev.stop(); comments::ask_comment(app, id, comment); }}><i:sparkle/></button>
			<button class="kd-nb" title={tr!("git.diff_body.edit_comment")} aria-label={tr!("git.diff_body.edit_comment")}
				on:click={move |app: &mut Tern, ev| { ev.stop(); comments::edit(app, id, comment); }}><i:pen/></button>
			<button class="kd-nb bad" title={tr!("git.diff_body.delete_comment")} aria-label={tr!("git.diff_body.delete_comment")}
				on:click={move |app: &mut Tern, ev| { ev.stop(); comments::delete(app, id, comment); }}><i:trash/></button>
		</span>
	);
}

/// A review line's comment button in `parent` (a row, or a split row's
/// half), shown on hover: [`press`] takes it.
fn comment_button(ui: &mut Ui<Tern>, b: &Body, parent: NodeId) {
	if b.key.as_ref().is_some_and(|k| k.review) {
		ui!(ui, parent =>
			<button class="kd-ca" tabindex="-1" title={tr!("git.diff_body.comment_on_this_line")} aria-label={tr!("git.diff_body.comment_on_this_line")}><i:plus/></button>
		);
	}
}

/// A revealed unchanged line (old line `old`, new line `new`): unified,
/// one row with both numbers; split, both halves.
fn ctx_row(ui: &mut Ui<Tern>, b: &Body, slot: &mut Slot, old: u32, new: u32) {
	let Some([old_text, new_text]) = b.ctx_text(Vis::Ctx { old, new }) else {
		return;
	};
	let node = slot.node;
	ui.add_class(node, "xc");
	if b.key.as_ref().is_some_and(|k| k.split) {
		ui.add_class(node, "sp");
		for (new_side, no, text) in [(false, old, old_text), (true, new, new_text)] {
			let half = ui.create(Tag::Div);
			ui.add_class(half, "kd-h");
			ui.add_class(half, if new_side { "n" } else { "o" });
			ui.add_class(half, "ctx");
			ui.append(node, half);
			let c = ui!(ui, half =>
				<span class="kd-w">
					<span class="kd-g">{no.to_string()}</span>
					<span class="kd-pm"/>
					<span ref=cell class="kd-c"/>
				</span>
			)
			.cell;
			ctx_code(ui, b, slot, c, no, text, new_side);
			comment_button(ui, b, half);
		}
	} else {
		ui.add_class(node, "ctx");
		let c = ui!(ui, node =>
			<span class="kd-w">
				<span class="kd-g o">{old.to_string()}</span>
				<span class="kd-g n">{new.to_string()}</span>
				<span class="kd-pm"/>
				<span ref=cell class="kd-c"/>
			</span>
		)
		.cell;
		ctx_code(ui, b, slot, c, new, new_text, true);
		comment_button(ui, b, node);
	}
}

/// Fills `cell` of a revealed context row with line `no` of the old
/// (`new == false`) or new side, reading `text`.
fn ctx_code(
	ui: &mut Ui<Tern>,
	b: &Body,
	slot: &mut Slot,
	cell: NodeId,
	no: u32,
	text: &str,
	new: bool,
) {
	let tokens = b
		.hl
		.as_ref()
		.and_then(|h| h.line_spans(no as usize - 1, new))
		.cloned()
		.unwrap_or_default();
	let line = Line { no, text: text.to_owned(), mark: None, raw: None };
	let span = b.span(ui, cell, &line.text, slot.idx);
	let t = code(ui, cell, &line, span, &tokens, None, "", b.kx);
	slot.texts.push(t);
	slot.cells.push(cell);
}

/// Tokens of diff row `row` on the old (`new == false`) or new side
/// (none until highlighted).
fn diff_tokens(b: &Body, doc: &DiffDoc, row: usize, new: bool) -> Spans {
	let r = &doc.rows[row];
	let line = if new { r.new.as_ref() } else { r.old.as_ref() };
	line
		.and_then(|l| b.hl.as_ref()?.row_spans(row, l, new))
		.cloned()
		.unwrap_or_default()
}

/// A `@@` hunk header row of block `id`, with its stage / unstage button.
fn hunk_row(ui: &mut Ui<Tern>, b: &Body, id: u64, node: NodeId, row: usize, hunk: usize) {
	ui.add_class(node, "hk");
	let Some(doc) = &b.doc else {
		return;
	};
	let Some(h) = doc.hunks.get(hunk) else {
		return;
	};
	let (range, context) = patch_view::hunk_header(&h.header);
	let r = ui!(ui, node =>
		<span class="kd-w">
			<span class="kd-hh">{range}</span>
			<span class="kd-hx">{context.to_owned()}</span>
			<span class="spacer"/>
			<span ref=acts class="kd-hacts"/>
		</span>
	);
	// Commits and ranges pick lines without staging them.
	let stage = b.key.as_ref().is_some_and(|k| k.pick)
		&& matches!(doc.request.scope, Scope::Staged | Scope::Unstaged);
	if stage {
		let staged = doc.request.scope == Scope::Staged;
		let (label, action) = if staged {
			(tr!("git.diff_body.unstage_hunk"), RowAction::Unstage)
		} else {
			(tr!("git.diff_body.stage_hunk"), RowAction::Stage)
		};
		if !staged {
			ui!(ui, r.acts =>
				<button class="kd-hb bad" title={tr!("git.diff_body.discard_this_hunk_from_the_working")}
					on:click={move |app: &mut Tern, ev| { ev.stop(); apply_hunk(app, id, row, RowAction::Discard); }}>
					{tr!("git.diff_body.discard")}
				</button>
			);
		}
		let bt = ui!(ui, r.acts =>
			<button class="kd-hb" title={tr!("git.diff_body.label_lines_value_value3", label = &label, value = h.new_start, value3 = h.new_start + h.new_lines.saturating_sub(1))}
				on:click={move |app: &mut Tern, ev| { ev.stop(); apply_hunk(app, id, row, action); }}>
				{label}
			</button>
		)
		.root;
		if staged {
			ui.add_class(bt, "un");
		}
	}
}

/// A unified row: two gutters, the marker, the line.
fn unified_row(ui: &mut Ui<Tern>, b: &Body, slot: &mut Slot, row: usize, side: Side, query: &str) {
	let Some(doc) = b.doc.clone() else {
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
	let node = slot.node;
	ui.add_class(node, class);
	ui.toggle_class(node, "pickable", model::is_change(r.kind));
	let old_no = if side == Side::New {
		String::new()
	} else {
		r.old.as_ref().map_or_default(|l| l.no.to_string())
	};
	let new_no = if side == Side::Old {
		String::new()
	} else {
		r.new.as_ref().map_or_default(|l| l.no.to_string())
	};
	let c = ui!(ui, node =>
		<span class="kd-w">
			<span class="kd-g o">{old_no}</span>
			<span class="kd-g n">{new_no}</span>
			<span class="kd-pm">{pm}</span>
			<span ref=cell class="kd-c"/>
		</span>
	)
	.cell;
	let tokens = diff_tokens(b, &doc, row, side != Side::Old);
	let mark = line.mark.filter(|_| r.kind == RowKind::Changed);
	let span = b.span(ui, c, &line.text, slot.idx);
	let t = code(ui, c, line, span, &tokens, mark, query, b.kx);
	slot.texts.push(t);
	slot.cells.push(c);
	comment_button(ui, b, node);
}

/// A split row: old half and new half, the missing side hatched.
fn split_row(ui: &mut Ui<Tern>, b: &Body, slot: &mut Slot, row: usize, query: &str) {
	let Some(doc) = b.doc.clone() else {
		return;
	};
	let r = &doc.rows[row];
	let node = slot.node;
	ui.add_class(node, "sp");
	ui.toggle_class(node, "pickable", model::is_change(r.kind));
	for new in [false, true] {
		let line = if new { r.new.as_ref() } else { r.old.as_ref() };
		let half = ui.create(Tag::Div);
		ui.add_class(half, "kd-h");
		ui.add_class(half, if new { "n" } else { "o" });
		ui.append(node, half);
		let Some(line) = line else {
			ui.add_class(half, "none");
			continue;
		};
		let (class, pm) = match r.kind {
			RowKind::Context => ("ctx", ""),
			_ if new => ("add", "+"),
			_ => ("del", "−"),
		};
		ui.add_class(half, class);
		let c = ui!(ui, half =>
			<span class="kd-w">
				<span class="kd-g">{line.no.to_string()}</span>
				<span class="kd-pm">{pm}</span>
				<span ref=cell class="kd-c"/>
			</span>
		)
		.cell;
		let tokens = diff_tokens(b, &doc, row, new);
		let mark = line.mark.filter(|_| r.kind == RowKind::Changed);
		let span = b.span(ui, c, &line.text, slot.idx);
		let t = code(ui, c, line, span, &tokens, mark, query, b.kx);
		slot.texts.push(t);
		slot.cells.push(c);
		comment_button(ui, b, half);
	}
}

/// A streaming diff's new-side line (the provisional file view): line
/// number, marker gutter, the line.
fn file_row(ui: &mut Ui<Tern>, b: &Body, slot: &mut Slot, line: usize) {
	let Some(text) = b
		.stream
		.as_ref()
		.and_then(|lines| lines.get(line))
		.map(str::to_owned)
	else {
		return;
	};
	let node = slot.node;
	ui.add_class(node, "fl");
	let c = ui!(ui, node =>
		<span class="kd-w">
			<span class="kd-g">{(line + 1).to_string()}</span>
			<span class="kd-fm"/>
			<span ref=cell class="kd-c"/>
		</span>
	)
	.cell;
	let tokens = b
		.hl
		.as_ref()
		.and_then(|h| h.line_spans(line, true))
		.cloned()
		.unwrap_or_default();
	let l = Line { no: line as u32 + 1, text, mark: None, raw: None };
	let span = b.span(ui, c, &l.text, slot.idx);
	let t = code(ui, c, &l, span, &tokens, None, "", b.kx);
	slot.texts.push(t);
	slot.cells.push(c);
}

/// Appends the `span` bytes of `line`'s text (a wrapped segment, or all
/// of it) to `cell` as spans split at token, mark and find hit
/// boundaries; returns the `.kd-t` run.
#[expect(clippy::too_many_arguments, reason = "one row's rendering inputs")]
fn code(
	ui: &mut Ui<Tern>,
	cell: NodeId,
	line: &Line,
	span: std::ops::Range<usize>,
	tokens: &[(Token, std::ops::Range<usize>)],
	mark: Option<(usize, usize)>,
	query: &str,
	kx: f32,
) -> NodeId {
	let text = line.text.as_str();
	let t = ui.create(Tag::Span);
	ui.add_class(t, "kd-t");
	if kx > 0.0 {
		ui.style(t).set(P::Transform, TransformFn::translate_x(-kx));
	}
	ui.append(cell, t);
	if text.is_empty() || span.is_empty() {
		return t;
	}
	let hits = model::find_ranges(text, query);
	let mut cuts: Vec<usize> = vec![span.start, span.end];
	cuts.extend(tokens.iter().flat_map(|(_, r)| [r.start, r.end]));
	if let Some((a, z)) = mark {
		cuts.extend([a, z]);
	}
	cuts.extend(hits.iter().flat_map(|&(a, z)| [a, z]));
	cuts.retain(|&c| span.contains(&c) || c == span.end);
	cuts.retain(|&c| c <= text.len() && text.is_char_boundary(c));
	cuts.sort_unstable();
	cuts.dedup();
	let mut tok = 0;
	for &[a, z] in cuts.array_windows() {
		while tok < tokens.len() && tokens[tok].1.end <= a {
			tok += 1;
		}
		let token = tokens
			.get(tok)
			.filter(|(_, r)| r.start <= a)
			.map(|(t, _)| *t);
		let marked = mark.is_some_and(|(ma, mz)| a >= ma && z <= mz && ma < mz);
		let hit = hits.iter().any(|&(ha, hz)| a >= ha && z <= hz);
		let piece = &text[a..z];
		if token.is_none() && !marked && !hit {
			ui.append_text(t, piece);
			continue;
		}
		let s = ui.create(Tag::Span);
		if let Some(token) = token {
			ui.add_class(s, token.class());
		}
		ui.toggle_class(s, "mk", marked);
		ui.toggle_class(s, "fh", hit);
		ui.append_text(s, piece);
		ui.append(t, s);
	}
	t
}

// ---------------------------------------------------------------- input

/// The visual row of block `id` under viewport `y`.
fn row_at(app: &mut Tern, id: u64, y: f32) -> Option<usize> {
	let scroll = surface(app, id)?.n.scroll;
	let rect = app.ui.rect(scroll);
	let top = app.ui.node(scroll).scroll[1];
	let b = &surface(app, id)?.body;
	if b.rh <= 0.0 || b.layout.is_empty() {
		return None;
	}
	let at = ((y - rect.y + top) / b.rh).floor();
	(at >= 0.0).then(|| (at as usize).min(b.layout.len() - 1))
}

/// The diff row of block `id` under viewport `y` and whether it is a
/// change.
fn diff_row_at(app: &mut Tern, id: u64, y: f32) -> Option<(usize, bool)> {
	let idx = row_at(app, id, y)?;
	let b = &surface(app, id)?.body;
	let row = b.layout.vis[idx].row()?;
	let doc = b.doc.as_ref()?;
	Some((row, model::is_change(doc.rows[row].kind)))
}

/// A press in block `id`'s rows: gutter presses pick (and start a drag
/// pick), right-clicks open the rows menu, a review line's comment button
/// opens the composer on it (or on the picked lines it is among); a
/// comment's own buttons are left to click.
pub fn press(app: &mut Tern, id: u64, ev: &mut Event) {
	if app.ui.closest(ev.target, ".kd-nb").is_some() {
		return;
	}
	if ev.button == PointerButton::Primary && app.ui.closest(ev.target, ".kd-ca").is_some() {
		ev.prevent();
		ev.stop();
		let old = app.ui.closest(ev.target, ".kd-h.o").is_some();
		if let Some(idx) = row_at(app, id, ev.y) {
			comments::on_row(app, id, idx, old);
		}
		return;
	}
	if ev.button == PointerButton::Primary {
		follow_press(app, id, ev.y);
	}
	let Some(diff) = surface(app, id) else {
		return;
	};
	let pick = diff.body.key.as_ref().is_some_and(|k| k.pick);
	let scroll = diff.n.scroll;
	if !pick {
		return;
	}
	let context = ev.button == PointerButton::Secondary
		|| (ev.button == PointerButton::Primary && ev.mods.secondary && cfg!(target_os = "macos"));
	if context {
		let Some((row, change)) = diff_row_at(app, id, ev.y) else {
			return;
		};
		let picked = super::open(app, id).is_some_and(|o| o.rows.contains(&row));
		if !picked && change {
			git::with_repo(app, id, |repo, _| repo.pick_row(row, false, false));
			app.render();
		}
		if picked || change {
			ev.stop();
			ev.prevent();
			menus::rows(app, id, ev.x, ev.y);
		}
		return;
	}
	if ev.button != PointerButton::Primary || app.ui.closest(ev.target, ".kd-g,.kd-pm").is_none() {
		return;
	}
	ev.prevent();
	let Some((row, change)) = diff_row_at(app, id, ev.y) else {
		return;
	};
	if !change {
		return;
	}
	let (extend, toggle) = (ev.mods.shift, ev.mods.primary);
	git::with_repo(app, id, |repo, _| repo.pick_row(row, extend, toggle));
	touch::haptic(app, Haptic::Selection);
	if !extend && !toggle {
		if let Some(diff) = surface_mut(app, id) {
			diff.body.drag = Some((row, row));
		}
		app.ui.set_pointer_capture(scroll);
	}
	app.render();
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
		.doc
		.as_deref()
		.filter(|d| d.request.path == open.request.path && d.request.scope == open.request.scope)?;
	let picked = &open.rows;
	let (idx, old) = match at {
		Some((idx, old)) => {
			let row = b.layout.vis.get(idx).copied().and_then(Vis::row);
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
	line_target(b, doc, *b.layout.vis.get(idx)?, old)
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
	let Some(doc) = surface(app, id).and_then(|d| d.body.doc.as_deref()) else {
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
	let on = |new: bool| {
		rows
			.iter()
			.filter_map(|&r| doc.rows.get(r))
			.filter_map(|r| if new { r.new.as_ref() } else { r.old.as_ref() })
			.collect::<Vec<&Line>>()
	};
	let (side, lines) = match on(true) {
		lines if !lines.is_empty() => (reviews::Side::New, lines),
		_ => (reviews::Side::Old, on(false)),
	};
	let start = lines.iter().map(|l| l.no).min()?;
	let last = lines.iter().max_by_key(|l| l.no)?;
	Some(Target { side, start, end: last.no, quote: last.text.clone() })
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
pub fn drag(app: &mut Tern, id: u64, ev: &Event) {
	let Some((anchor, last)) = surface(app, id).and_then(|d| d.body.drag) else {
		return;
	};
	let Some((row, _)) = diff_row_at(app, id, ev.y) else {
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
}

/// Ends block `id`'s gutter drag.
pub fn release(app: &mut Tern, id: u64, _: &mut Event) {
	if let Some(diff) = surface_mut(app, id) {
		diff.body.drag = None;
	}
}

/// Sideways wheel (or Shift+wheel) scrolls block `id`'s long lines (not
/// while they wrap). A sideways scroll the lines cannot take (at either
/// end) is left alone, so it can become a back / forward swipe.
pub fn wheel(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some((ui, diff)) = split(app, id) else {
		return;
	};
	let b = &mut diff.body;
	if b.cols > 0 {
		return;
	}
	let Vec2 { x: dx, y: dy } = ev.delta;
	let sideways = dx != 0.0;
	let dx = if ev.mods.shift && dx == 0.0 { dy } else { dx };
	if dx == 0.0 || (dx.abs() < dy.abs() && !ev.mods.shift) {
		return;
	}
	let Some(cell) = b.slots.iter().find_map(|s| s.cells.first().copied()) else {
		return;
	};
	let width = ui.rect(cell).w;
	let max = ((b.wide as f32).mul_add(b.cw, 24.0 * b.pad) - width).max(0.0);
	let kx = (b.kx + dx).clamp(0.0, max);
	if (kx - b.kx).abs() < 0.5 {
		if !sideways {
			ev.prevent();
		}
		return;
	}
	ev.prevent();
	b.kx = kx;
	for s in &b.slots {
		for &t in &s.texts {
			ui.style(t).set(P::Transform, TransformFn::translate_x(-kx));
		}
	}
}

/// Reveals what `how` names of block `id`'s folded run `run` (new lines).
fn expand_gap(app: &mut Tern, id: u64, run: std::ops::Range<u32>, how: Expand) {
	if surface_mut(app, id).is_some_and(|d| d.body.fold.reveal.expand(run, how)) {
		app.render();
	}
}

/// Z: reveals [`STEP`] more unchanged lines above and below block
/// `id`'s current hunk.
pub fn expand_context(app: &mut Tern, id: u64) {
	let Some(hunk) = super::open(app, id).map(|o| o.hunk) else {
		return;
	};
	let grew = surface_mut(app, id).is_some_and(|d| {
		let b = &mut d.body;
		b.fold.reveal.around(&b.regions, hunk)
	});
	if grew {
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
		true
	});
	if changed {
		app.render();
	}
}

/// Picks the change rows of the hunk headed by diff row `header` of block
/// `id` and stages or unstages them, or asks to discard them.
pub(super) fn apply_hunk(app: &mut Tern, id: u64, header: usize, action: RowAction) {
	let Some(doc) = surface(app, id).and_then(|d| d.body.doc.clone()) else {
		return;
	};
	let rows: Vec<usize> = model::hunk_rows(&doc, header)
		.filter(|&r| model::is_change(doc.rows[r].kind))
		.collect();
	if rows.is_empty() {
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
	}
	app.render();
}
