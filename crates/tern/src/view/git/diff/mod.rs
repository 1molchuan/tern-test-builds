//! The diff surface: one file's change, whole content or history, expanded
//! over the graph inside a git block while the repository's
//! `RepoSession::open` is set.
//!
//! - [`head`]: the header (path, stats, Diff / File / History, staged /
//!   unstaged, split / unified, hunk navigation, find, stage, Edit, close), the
//!   find bar and the floating bar for picked lines.
//! - [`body`]: the virtualized rows (unified, split, or the provisional file
//!   view of a diff still streaming in; the whole file is the read-only code
//!   view, [`super::editor`]) with background syntax highlighting
//!   ([`stencil_highlight::Job`]), intraline marks, find hits, line picking,
//!   the unchanged lines folded into gap rows around the hunks (and revealed on
//!   demand) and the load / binary / error states; [`model`] maps visual rows
//!   to diff rows.
//! - [`media`]: old / new sides of media changes in two linked media viewers
//!   (pictures, 3D models, PDF, video, audio) and the text, too-large and
//!   missing-LFS cards.
//! - [`minimap`]: the change rail beside the rows, their scrollbar.
//! - [`history`]: the file's commits (History mode).
//! - [`phone`]: the page it is on the phone: one control row, a pinned hunk bar
//!   and a floating thumb bar instead of the header and the floating
//!   picked-lines bar; [`sheets`]: its View and changed-files sheets.
//! - [`snippet`]: the selected or picked lines as a patch of just them, for
//!   Send Selection to Agent ([`crate::view::file::send`]).
//! - [`comments`]: a review's comments on lines: the composer, and what the
//!   comments' buttons and the comment key do (the rows under the lines are
//!   [`body`]'s).
//!
//! Every part keeps a key of what it last rendered and rebuilds only when
//! it changes, so [`sync`] is cheap on unrelated renders. The text size is
//! the file blocks' (Tern's font size setting), so a diff and a file block
//! read alike.

mod body;
mod comments;
mod head;
mod history;
pub mod media;
mod minimap;
mod model;
mod phone;
mod sheets;
mod snippet;

use stencil_i18n::tr;
use stencil_git::{
	model::Scope,
	repo::{Open, OpenMode},
};
use stencil_math::Vec2;
use stencil_ui::{Event, EventKind, NodeId, ScrollBehavior, ScrollPhase, Ui, ui};

pub use self::{
	body::{
		Land, Step, cursor_hunk, decided, expand_context, land, landing, move_cursor,
		toggle_all_context,
	},
	comments::comment,
	head::{cycle_whitespace, hunk, step_file, toggle_wrap},
	sheets::{files_sheet, view_sheet},
	snippet::DiffSnippet,
};
use super::editor;
use crate::{
	session::hosts,
	settings::Settings,
	view::{Tern, file::FileRef},
};

/// Mounted nodes of the surface.
#[derive(Clone, Copy, Debug, Default)]
struct Nodes {
	/// `.kd`, the surface root.
	root:   NodeId,
	/// `.kd-head`.
	head:   NodeId,
	/// `.kd-find`, the find bar.
	find:   NodeId,
	/// The find input.
	input:  NodeId,
	/// The find hit count.
	count:  NodeId,
	/// `.kd-body`: history list, rows and minimap side by side.
	body:   NodeId,
	/// The history list scroller.
	hscr:   NodeId,
	/// `.kd-hlist`, the history list's virtual row container.
	hspace: NodeId,
	/// `.kd-view`: the column header, rows and state card.
	view:   NodeId,
	/// `.kd-cols`: old / new labels.
	cols:   NodeId,
	/// `.kd-scroll`, the row scroller.
	scroll: NodeId,
	/// `.kd-space`, the full-height spacer holding the rows.
	space:  NodeId,
	/// `.kd-state`: loading, binary, error and empty cards.
	state:  NodeId,
	/// `.kd-mini`, the minimap rail (the rows' scrollbar).
	mini:   NodeId,
	/// `.kd-foot`: the picked-lines bar host.
	foot:   NodeId,
	/// `.kd-cmt`: the comment composer's host.
	cmt:    NodeId,
	/// `.kp-hpin`: the phone's pinned hunk bar.
	pin:    NodeId,
}

/// A git block's mounted diff surface and what each part last rendered.
#[derive(Default)]
pub struct Diff {
	/// Mounted nodes.
	n:       Nodes,
	/// Whether a file was open at the last sync (enter animation).
	open:    bool,
	/// Header state.
	head:    head::Head,
	/// Row state.
	body:    body::Body,
	/// History list state.
	history: history::History,
	/// Uploaded image previews.
	media:   media::Media,
	/// What the minimap's marks stand for.
	mini:    minimap::Mini,
	/// The unrounded text size (px) while a pinch is under way.
	pinch:   Option<f32>,
	/// The phone's control row, pinned hunk bar and thumb bar.
	phone:   phone::Phone,
	/// The comment being written (a review's).
	draft:   Option<comments::Draft>,
}

/// A step of the diff text size (⌘+ / ⌘- / ⌘0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zoom {
	/// One pixel larger.
	In,
	/// One pixel smaller.
	Out,
	/// The default size.
	Reset,
}

/// Git block `id`'s diff surface.
fn surface(app: &Tern, id: u64) -> Option<&Diff> {
	super::view(app, id).map(|v| &v.diff)
}

/// Git block `id`'s diff surface, mutably.
fn surface_mut(app: &mut Tern, id: u64) -> Option<&mut Diff> {
	super::view_mut(app, id).map(|v| &mut v.diff)
}

/// The document and git block `id`'s diff surface, borrowed at once.
fn split(app: &mut Tern, id: u64) -> Option<(&mut Ui<Tern>, &mut Diff)> {
	let Tern { ui, stage, .. } = app;
	Some((ui, &mut stage.git_mut(id)?.diff))
}

/// Git block `id`'s mounted surface nodes.
fn nodes(app: &Tern, id: u64) -> Option<Nodes> {
	surface(app, id).map(|d| d.n)
}

/// Mounts block `id`'s (hidden) surface into its surface region.
pub fn mount(app: &mut Tern, id: u64) {
	let Some(surface) = super::view(app, id).map(|v| v.regions.surface) else {
		return;
	};
	let ui = &mut app.ui;
	let r = ui!(ui, surface =>
		<div class="kd">
			<header ref=head class="kd-head"/>
			<div ref=body class="kd-body">
				<aside class="kd-hist">
					<div class="kd-hist-h">{tr!("git.diff.history")}</div>
					<div ref=hscr class="kd-hscr">
						<div ref=hspace class="kd-hlist"/>
					</div>
				</aside>
				<div ref=view class="kd-view">
					<div ref=pin class="kp-hpin none"/>
					<div ref=cols class="kd-cols"/>
					<div ref=scroll class="kd-scroll" tabindex="0" role="document" aria-label={tr!("git.diff.diff")}
						on:scroll={move |app: &mut Tern, _| body::scrolled(app, id)}
						on:wheel={move |app: &mut Tern, ev| body::wheel(app, id, ev)}
						on:pointerdown={move |app: &mut Tern, ev| body::press(app, id, ev)}
						on:pointermove={move |app: &mut Tern, ev| body::drag(app, id, ev)}
						on:pointerup={move |app: &mut Tern, ev| body::release(app, id, ev)}>
						<div ref=space class="kd-space"/>
					</div>
					<div ref=state class="kd-state"/>
				</div>
				<div ref=mini class="kd-mini"
					on:pointerdown={move |app: &mut Tern, ev| minimap::press(app, id, ev)}
					on:pointermove={move |app: &mut Tern, ev| minimap::drag(app, id, ev)}
					on:pointerup={move |app: &mut Tern, ev| minimap::release(app, id, ev)}
					on:pointerleave={move |app: &mut Tern, _| minimap::leave(app, id)}/>
			</div>
			<div ref=foot class="kd-foot"/>
			<div ref=cmt class="kd-cmt"/>
		</div>
	);
	let find = stencil_code::find::FindBar::mount(
		ui,
		r.view,
		id,
		head::DiffFind,
		stencil_code::find::FindSkin {
			root:           "kd-find",
			row:            "kd-find-row",
			input:          "kd-q",
			count:          "kd-n",
			toggle:         "kd-find-toggle",
			button:         "icon-btn",
			replacement:    "kd-find-replace",
			replace_button: "kd-find-replace-button",
		},
	);
	let find = find.nodes();
	ui.set_attr(find.query, "placeholder", tr!("git.diff.find_in_diff"));
	ui.on(find.query, EventKind::KeyDown, move |app: &mut Tern, ev: &mut Event| {
		head::find_arrow(app, id, ev);
	});
	let n = Nodes {
		root:   r.root,
		head:   r.head,
		find:   find.root,
		input:  find.query,
		count:  find.count,
		body:   r.body,
		hscr:   r.hscr,
		hspace: r.hspace,
		view:   r.view,
		cols:   r.cols,
		scroll: r.scroll,
		space:  r.space,
		state:  r.state,
		mini:   r.mini,
		foot:   r.foot,
		cmt:    r.cmt,
		pin:    r.pin,
	};
	if let Some(diff) = surface_mut(app, id) {
		diff.n = n;
	}
	app.ui
		.on(r.root, EventKind::Magnify, move |app: &mut Tern, ev: &mut Event| pinch(app, id, ev));
	minimap::install(app, id);
}

/// Whether diffs wrap long lines: on the phone its own setting (on by
/// default), else the desktop's.
pub const fn wraps(app: &Tern) -> bool {
	let git = &app.session.settings.git;
	if crate::view::phone::on(app) {
		git.phone_diff_wrap
	} else {
		git.diff_wrap
	}
}

/// Whether diffs show side by side: on the phone its own setting (off by
/// default), else the desktop's.
pub const fn splits(app: &Tern) -> bool {
	let git = &app.session.settings.git;
	if crate::view::phone::on(app) {
		git.phone_diff_split
	} else {
		git.diff_split
	}
}

/// The text size the diff and the whole file show (px): the file blocks'.
pub fn font(app: &Tern) -> u16 {
	let (min, max) = stencil_termview::FONT_RANGE;
	app.session.settings.font_size.clamp(min, max)
}

/// ⌘+ / ⌘- / ⌘0 over block `id`'s open diff: steps the text size
/// (persisted, shared with the file blocks; the interface's moves with it),
/// or zooms the images of a media change.
pub fn zoom(app: &mut Tern, id: u64, step: Zoom) {
	if media::zoom(app, id, step) {
		return;
	}
	let size = font(app);
	match step {
		Zoom::In => set_font(app, id, None, |s| s.zoom_font(size.saturating_add(1))),
		Zoom::Out => set_font(app, id, None, |s| s.zoom_font(size.saturating_sub(1))),
		Zoom::Reset => set_font(app, id, None, Settings::reset_font),
	}
	app.session.save_settings();
	app.render();
}

/// A pinch over block `id`'s diff scales its text about the fingers, saved
/// when the fingers lift (a phaseless Ctrl+wheel pinch step moves at least
/// 1 px).
fn pinch(app: &mut Tern, id: u64, ev: &mut Event) {
	// An image view zooms under its own pinch.
	if open(app, id).is_none() || ev.is_prevented() {
		return;
	}
	ev.prevent();
	let now = font(app);
	let base = surface(app, id)
		.and_then(|d| d.pinch)
		.unwrap_or_else(|| f32::from(now));
	let (min, max) = stencil_termview::FONT_RANGE;
	let size = (base * ev.scale).clamp(f32::from(min), f32::from(max));
	let live = matches!(ev.phase, ScrollPhase::Began | ScrollPhase::Changed);
	if let Some(diff) = surface_mut(app, id) {
		diff.pinch = live.then_some(size);
	}
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a clamped px size")]
	let mut px = size.round() as u16;
	if ev.phase == ScrollPhase::None && px == now && (ev.scale - 1.0).abs() > f32::EPSILON {
		px = if ev.scale > 1.0 {
			now.saturating_add(1)
		} else {
			now.saturating_sub(1)
		};
	}
	set_font(app, id, Some(ev.y), |s| s.zoom_font(px));
	if !live {
		app.session.save_settings();
	}
	app.render();
}

/// Block `id`'s code view asked for text size `px` (its pinch): the shared
/// text size, persisted.
pub fn set_font_size(app: &mut Tern, id: u64, px: u16) {
	let before = app.session.settings.font_size;
	set_font(app, id, None, |s| s.zoom_font(px));
	if app.session.settings.font_size != before {
		app.session.save_settings();
	}
	app.render();
}

/// Changes the font sizes with `resize`, keeping the row of block `id`'s
/// diff at viewport `anchor` (else the top row) where it was.
fn set_font(app: &mut Tern, id: u64, anchor: Option<f32>, resize: impl FnOnce(&mut Settings)) {
	let before = app.session.settings.font_size;
	resize(&mut app.session.settings);
	if app.session.settings.font_size == before {
		return;
	}
	let Some(diff) = surface(app, id) else {
		return;
	};
	let (scroll, old_rh) = (diff.n.scroll, diff.body.row_height());
	let rect = app.ui.rect(scroll);
	let Vec2 { x, y: top } = app.ui.node(scroll).scroll;
	let ay = anchor.map_or_default(|y| (y - rect.y).clamp(0.0, rect.h));
	sync(app, id);
	let rh = surface(app, id).map_or_default(|d| d.body.row_height());
	if old_rh > 0.0 && rh > 0.0 {
		let y = ((top + ay) * rh / old_rh - ay).max(0.0);
		app.ui.scroll_to(scroll, x, y, ScrollBehavior::Instant);
	}
}

/// Syncs block `id`'s surface with its repository's open file.
pub fn sync(app: &mut Tern, id: u64) {
	let _span = tracing::trace_span!("diff_sync", id).entered();
	let Some(diff) = surface(app, id) else {
		return;
	};
	let (was, root) = (diff.open, diff.n.root);
	comments::sync(app, id);
	if open(app, id).is_none() {
		if was {
			if let Some(diff) = surface_mut(app, id) {
				diff.open = false;
			}
			head::reset(app, id);
			phone::reset(app, id);
			body::reset(app, id);
			editor::hide(app, id);
			history::reset(app, id);
			media::clear(app, id);
		}
		return;
	}
	if !was {
		if let Some(diff) = surface_mut(app, id) {
			diff.open = true;
		}
		app.ui.add_class(root, "enter");
		app.ui
			.after(450.0, move |app: &mut Tern| app.ui.remove_class(root, "enter"));
	}
	head::sync(app, id);
	history::sync(app, id);
	body::sync(app, id);
	head::sync_bar(app, id);
	if crate::view::phone::on(app) {
		phone::sync_pin(app, id);
	}
}

/// Gives block `id`'s rows the keys (a review's focus home).
pub fn focus(app: &mut Tern, id: u64) {
	if let Some(n) = nodes(app, id) {
		stencil_kit::focus::focus(&mut app.ui, n.scroll);
	}
}

/// Block `id`'s `.kd-view`, where the whole file's code view mounts.
pub fn view_node(app: &Tern, id: u64) -> Option<NodeId> {
	nodes(app, id).map(|n| n.view)
}

/// Re-syncs block `id`'s header (the whole file's change position moved).
pub fn sync_head(app: &mut Tern, id: u64) {
	if surface(app, id).is_some_and(|d| d.open) {
		head::sync(app, id);
	}
}

/// Block `id`'s whole file's counts in the column header.
pub fn file_counts(app: &mut Tern, id: u64) {
	body::file_counts(app, id);
}

/// Applies what landed in the background: re-renders the rows of block
/// `id` in view that gained highlighting spans, and answers the sibling
/// files its media viewers asked of git.
pub fn poll(app: &mut Tern, id: u64) {
	if surface(app, id).is_some_and(|d| d.open) {
		body::poll(app, id);
	}
	media::poll(app, id);
}

/// Whether every row of block `id` in view shows its syntax highlighting
/// (or gets none); `None` while no row shows.
pub fn lit(app: &Tern, id: u64) -> Option<bool> {
	body::lit(app, id)
}

/// Re-fills block `id`'s rows when the scroller changed size (window
/// resize, inspector drag, pane resize); cheap when nothing changed.
pub fn refit(app: &mut Tern, id: u64) {
	if surface(app, id).is_some_and(|d| d.open) {
		body::refit(app, id);
		history::refit(app, id);
	}
}

/// The picked rows' text of block `id`'s diff for copying: one line per
/// picked change or context row (the new side, the old side for
/// deletions).
pub fn picked_text(app: &Tern, id: u64) -> String {
	let Some(open) = open(app, id) else {
		return String::new();
	};
	let Some(doc) = &open.doc else {
		return String::new();
	};
	open
		.rows
		.iter()
		.filter_map(|&i| doc.rows.get(i).and_then(model::row_text))
		.collect::<Vec<_>>()
		.join("\n")
}

/// Block `id`'s diff selection for an agent: the lines its text selection
/// covers, on the sides it covers, else its picked rows; `None` without
/// either, or while no diff shows.
pub fn snippet(app: &Tern, id: u64) -> Option<DiffSnippet> {
	let open = open(app, id)?;
	let diff = surface(app, id)?;
	let doc = diff.body.doc_ref().filter(|_| diff.open)?;
	let mut picked = body::selected(app, id);
	if picked.is_empty() && open.doc.as_deref().is_some_and(|d| std::ptr::eq(d, doc)) {
		let both = snippet::Picked { old: true, new: true };
		picked = open.rows.iter().map(|&row| (row, both)).collect();
	}
	snippet_of(app, id, &picked)
}

/// The hunks of block `id`'s diff holding any of lines `start..=end` on
/// `side`, whole, for an agent asked about those lines; `None` for lines
/// outside the hunks, or while no diff shows.
pub(super) fn hunk_snippet(
	app: &Tern,
	id: u64,
	side: crate::reviews::Side,
	start: u32,
	end: u32,
) -> Option<DiffSnippet> {
	snippet_of(app, id, &body::hunk_rows(app, id, side, start, end))
}

/// Rows `picked` of block `id`'s diff as a [`DiffSnippet`]; `None` for
/// none, or while no diff shows.
fn snippet_of(
	app: &Tern,
	id: u64,
	picked: &std::collections::BTreeMap<usize, snippet::Picked>,
) -> Option<DiffSnippet> {
	let repo = super::repo(app, id)?;
	let diff = surface(app, id)?;
	let doc = diff.body.doc_ref().filter(|_| diff.open)?;
	let runs = snippet::runs(doc, picked);
	if runs.is_empty() {
		return None;
	}
	let request = &doc.request;
	let subject = match &request.scope {
		Scope::Commit(commit) => repo
			.detail
			.as_ref()
			.filter(|d| d.id == *commit)
			.map(|d| d.subject.as_str())
			.or_else(|| {
				repo
					.snap
					.commits
					.iter()
					.find(|c| c.id == *commit)
					.map(|c| c.subject.as_str())
			}),
		_ => None,
	};
	Some(DiffSnippet {
		file: FileRef { host: hosts::host_of(id), path: repo.root.join(&request.path) },
		old: request.old_path.as_ref().map(|old| repo.root.join(old)),
		scope: snippet::scope_label(&request.scope, subject),
		runs,
	})
}

/// Opens find-in-diff in block `id` (switching a whole-file view back to
/// the diff unless the code view finds) and focuses its field.
pub fn open_search(app: &mut Tern, id: u64) {
	let Some(open) = open(app, id) else {
		return;
	};
	let (mode, query) = (open.mode, open.search.as_ref().map(|s| s.query.clone()));
	if mode == OpenMode::File && editor::open_find(app, id) {
		return;
	}
	super::with_repo(app, id, |repo, _| {
		if mode == OpenMode::File {
			repo.set_mode(OpenMode::Diff);
		}
		repo.set_diff_search(Some(query.as_deref().unwrap_or("")));
	});
	app.render();
	let Some(input) = nodes(app, id).map(|n| n.input) else {
		return;
	};
	if let Some(query) = query {
		app.ui.set_input_value(input, &query);
	}
	app.ui.focus(input);
}

/// The open file of block `id`'s repository.
fn open(app: &Tern, id: u64) -> Option<&Open> {
	super::repo(app, id).and_then(|r| r.open.as_ref())
}
