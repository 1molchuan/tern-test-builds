//! What Tern draws over a pane running plain `tmux`
//! ([`crate::session::tmux`]).
//!
//! The native surfaces of the tmux panes whose programs speak TSP (omp),
//! each an overlay grid over the cells tmux draws that pane in, and tmux's
//! status line as a native strip.
//!
//! An overlay is a [`Grid`] of the pane's mirror ([`Mirror`]) positioned
//! over the host grid's cells at exactly the tmux pane's columns and rows
//! (no padding), shown while its program draws a live surface, the host
//! grid has the size the tmux client has (a resize on its way lines
//! nothing up) and the host is not scrolled back. Its surface views run the
//! pane machinery ([`super::surface`]): synced, fitted, ticked and hidden
//! like a pane's. Overlay grids are keyless ([`Grid::set_keyless`]): the
//! keyboard stays on the host grid, whose tmux client takes the keys; a
//! press into an overlay focuses the host pane and makes its tmux pane the
//! active one ([`Session::tmux_select`]), while the pointer and the wheel go
//! to the overlay's surfaces (their actions, scrolling).
//!
//! The status strip covers tmux's status rows (Settings › Appearance ›
//! Panes › tmux status line) in the pane headers' look: the session's name
//! and its windows, the current one lit, tmux's zoom, bell and activity
//! flags marked; a click shows that window ([`Session::tmux_window`]).
//!
//! [`Mirror`]: crate::session::tmux::Mirror
//! [`Session::tmux_select`]: crate::session::Session::tmux_select
//! [`Session::tmux_window`]: crate::session::Session::tmux_window

use stencil_i18n::tr;
use stencil_math::{Rect, Size, Vec2};
use stencil_termview::{Grid, Options};
use stencil_tern_icons::Icon;
use stencil_ui::{
	EventKind, InlineStyle, NodeId, Ui,
	css::{Length, Property},
	ui,
};

use super::{
	Tern,
	surface::{self, Ask, Cx, PaneCx, Views},
};
use crate::{daemon::wire::TmuxWindow, session::Pane};

/// Slack added to an overlay's box (px), so the whole cells its grid fits
/// ([`Grid::fit`]) are the tmux pane's however the cell's width rounds.
const SLACK: f32 = 0.25;

/// How far the status line reaches past tmux's last status cell (px): the
/// cells' background bleeds into the device pixel after them.
const BLEED: f32 = 1.0;

/// What a pane shows over its grid for the tmux client running in it.
#[derive(Default)]
pub struct Layer {
	/// One per overlay the view lists.
	overlays: Vec<Overlay>,
	/// The native status line, mounted once it first shows.
	status:   Option<Status>,
}

/// One overlay: a mirror's grid over the host grid's cells.
struct Overlay {
	/// The mirror's id (the grid's key).
	id:       u64,
	/// `.tn-tmux-ov`, the positioned box the grid fills.
	root:     NodeId,
	/// The mirror's grid.
	grid:     Grid,
	/// Its surfaces' views.
	surfaces: Views,
	/// It shows.
	shown:    bool,
	/// Where it was last placed in the host's body (left, top, width,
	/// height; px).
	at:       Option<Rect>,
}

/// The native status line.
struct Status {
	/// `.tn-tmux-st`.
	root:  NodeId,
	/// The session's name.
	name:  NodeId,
	/// The window buttons' row.
	list:  NodeId,
	/// What it shows: the session's name and windows.
	shown: Option<(String, Vec<TmuxWindow>)>,
	/// Where it was last placed in the host's body.
	at:    Option<Rect>,
	/// It shows.
	on:    bool,
}

impl Layer {
	/// Overlay `id`.
	fn overlay(&self, id: u64) -> Option<&Overlay> {
		self.overlays.iter().find(|o| o.id == id)
	}

	/// Overlay `id`, mutably.
	fn overlay_mut(&mut self, id: u64) -> Option<&mut Overlay> {
		self.overlays.iter_mut().find(|o| o.id == id)
	}

	/// Overlay `id`'s grid.
	pub(super) fn grid(&self, id: u64) -> Option<&Grid> {
		self.overlay(id).map(|o| &o.grid)
	}

	/// Overlay `id`'s grid, mutably.
	pub(super) fn grid_mut(&mut self, id: u64) -> Option<&mut Grid> {
		self.overlay_mut(id).map(|o| &mut o.grid)
	}

	/// Overlay `id`'s surface views.
	pub(super) fn surfaces(&self, id: u64) -> Option<&Views> {
		self.overlay(id).map(|o| &o.surfaces)
	}

	/// Overlay `id`'s grid with its surface views.
	pub(super) fn surfaces_mut(&mut self, id: u64) -> Option<(&mut Grid, &mut Views)> {
		self.overlay_mut(id).map(|o| (&mut o.grid, &mut o.surfaces))
	}

	/// Removes every overlay and the status line.
	fn clear(&mut self, ui: &mut Ui<Tern>) {
		for overlay in self.overlays.drain(..) {
			ui.remove(overlay.root);
		}
		if let Some(status) = self.status.take() {
			ui.remove(status.root);
		}
	}
}

/// Mounts overlay `id` of host pane `host` into the host's `body`, hidden.
fn mount_overlay(ui: &mut Ui<Tern>, body: NodeId, host: u64, id: u64) -> Overlay {
	let root = ui!(ui, body => <div class="tn-tmux-ov off"/>).root;
	let mut grid = Grid::mount(ui, root, id);
	grid.set_keyless(true);
	// After the grid's own handlers (bubbling): its press already went to
	// the surfaces or the mirror's cells.
	ui.on(root, EventKind::PointerDown, move |app: &mut Tern, ev| {
		ev.keep_focus();
		press(app, host, id);
	});
	Overlay { id, root, grid, surfaces: Views::default(), shown: false, at: None }
}

/// A press into overlay `id` of host pane `host`: the keyboard goes to the
/// host's grid (its tmux client), and the overlay's tmux pane becomes its
/// window's active pane unless it is already.
fn press(app: &mut Tern, host: u64, id: u64) {
	let Tern { ui, session, stage, .. } = app;
	if session.focus_id() == Some(host)
		&& let Some(grid) = stage.grid_mut(host)
	{
		grid.focus(ui);
	}
	let active = session
		.pane(host)
		.and_then(|p| p.tmux.as_ref()?.overlay(id))
		.is_some_and(|o| o.active);
	if !active {
		session.tmux_select(id);
	}
}

/// Mounts the status line into the host pane `host`'s `body`, hidden.
fn mount_status(ui: &mut Ui<Tern>, body: NodeId) -> Status {
	let r = ui!(ui, body =>
		<div class="tn-tmux-st off" role="toolbar" aria-label={tr!("stage.tmux.tmux_windows")}
			on:pointerdown={|_app: &mut Tern, ev| ev.keep_focus()}>
			<span class="tn-tmux-sess" title={tr!("stage.tmux.tmux_session")}>
				<i:terminal/><span ref=name class="tn-tmux-name"/>
			</span>
			<div ref=list class="tn-tmux-wins"/>
		</div>
	);
	Status { root: r.root, name: r.name, list: r.list, shown: None, at: None, on: false }
}

/// What tmux's window flags say beyond current and last (which the
/// strip's highlight says): zoomed, bell, activity, silence, marked.
fn marks(flags: &str) -> String {
	flags.chars().filter(|c| !matches!(c, '*' | '-')).collect()
}

/// Fills the status line's window row with `windows` of host pane `host`.
fn fill_windows(ui: &mut Ui<Tern>, list: NodeId, host: u64, windows: &[TmuxWindow]) {
	ui.clear_children(list);
	for w in windows {
		let window = w.id;
		let label = format!("{}:{}", w.index, w.name);
		let title = tr!(
			"stage.tmux.window",
			w_index = w.index,
			w_name = AsRef::<str>::as_ref(&w.name),
		);
		let extra = marks(&w.flags);
		let unmarked = extra.is_empty();
		let super::tabrow::Row::Tmux { root, title: label_node, meta } =
			super::tabrow::mount(ui, list, super::tabrow::Layout::Tmux)
		else {
			unreachable!()
		};
		ui.set_attr(root, "title", title.clone());
		ui.set_attr(root, "aria-label", title);
		ui.set_text(label_node, &label);
		ui.set_text(meta, &extra);
		ui.on(root, EventKind::Click, move |app: &mut Tern, _| {
			app.session.tmux_window(host, window);
		});
		ui.toggle_class(root, "on", w.active);
		ui.toggle_class(root, "bell", w.flags.contains('!'));
		ui.toggle_class(root, "act", w.flags.contains(['#', '~']));
		ui.toggle_class(root, "zoom", w.flags.contains('Z'));
		ui.toggle_class(meta, "none", unmarked);
	}
}

/// Places `node` at `at` (left, top, width, height in the host's body)
/// unless it is there already (`was`).
fn place(ui: &mut Ui<Tern>, node: NodeId, at: Rect, was: &mut Option<Rect>) {
	if *was == Some(at) {
		return;
	}
	*was = Some(at);
	ui.set_style(
		node,
		InlineStyle::new()
			.with(Property::Left, Length::Px(at.x))
			.with(Property::Top, Length::Px(at.y))
			.with(Property::Width, Length::Px(at.w))
			.with(Property::Height, Length::Px(at.h)),
	);
}

/// The writes of host pane `pane`'s frame, its view mounted in `body`:
/// mounts the overlays its tmux client's view lists (and drops the rest),
/// gives them the host's grid `options` without padding and its `font`,
/// syncs their surfaces' views (`focused`: the host is its tab's focus;
/// an overlay's composer unfolds while it is also its tmux window's active
/// pane) and fills the status line. Where they go is [`fit`]'s.
#[expect(clippy::too_many_arguments, reason = "a pane's parts, borrowed apart")]
pub(super) fn sync(
	ui: &mut Ui<Tern>,
	layer: &mut Layer,
	body: NodeId,
	pane: &mut Pane,
	options: Options,
	font: u16,
	focused: bool,
	status_on: bool,
	cx: &Cx,
) {
	let host = pane.id;
	let caption = pane.label();
	let Some(tmux) = pane.tmux.as_mut() else {
		layer.clear(ui);
		return;
	};
	layer.overlays.retain(|o| {
		let keep = tmux.overlay(o.id).is_some();
		if !keep {
			ui.remove(o.root);
		}
		keep
	});
	for id in tmux.view.overlays.iter().map(|o| o.pane) {
		if layer.overlay(id).is_none() {
			layer.overlays.push(mount_overlay(ui, body, host, id));
		}
	}
	let options = Options { padding: Vec2::ZERO, ..options };
	for overlay in &mut layer.overlays {
		overlay.grid.set_options(ui, options);
		overlay.grid.set_font(ui, font);
		let active = tmux.overlay(overlay.id).is_some_and(|o| o.active);
		let Some(term) = tmux.mirror_mut(overlay.id).and_then(|m| m.term.as_mut()) else {
			continue;
		};
		let me = PaneCx {
			id:       overlay.id,
			dir:      pane.dir.path.clone(),
			focused:  focused && active,
			caption:  &caption,
			place:    None,
			run_code: false,
			attach:   false,
			profile:  "",
			pull:     None,
			git:      None,
			checkout: false,
		};
		surface::sync(ui, &mut overlay.grid, &mut overlay.surfaces, term, &me, cx);
	}
	let view = &tmux.view;
	if !status_on || view.status_rows == 0 {
		// Nothing for [`fit`] to show until it is filled again.
		if let Some(status) = layer.status.as_mut() {
			status.shown = None;
			if status.on {
				status.on = false;
				ui.add_class(status.root, "off");
			}
		}
		return;
	}
	let status = layer.status.get_or_insert_with(|| mount_status(ui, body));
	let same = status
		.shown
		.as_ref()
		.is_some_and(|(name, windows)| *name == view.session && *windows == view.windows);
	if !same {
		ui.set_text(status.name, &view.session);
		fill_windows(ui, status.list, host, &view.windows);
		status.shown = Some((view.session.clone(), view.windows.clone()));
	}
	ui.toggle_class(status.root, "top", view.status_top);
}

/// The fits of host pane `pane`'s frame once it is laid out, after its own
/// grid (`host`, in `body`) fitted: places each overlay over the host
/// grid's cells of its tmux pane and fits it there while it shows (its
/// program draws a live surface, the host grid has the tmux client's size
/// and shows the live screen), hiding the rest (a program whose overlay
/// was shown hears it went out of sight); places the status line over
/// tmux's status rows while it shows. Asks for the window go to `asks`.
#[expect(clippy::too_many_arguments, reason = "a pane's parts, borrowed apart")]
pub(super) fn fit(
	ui: &mut Ui<Tern>,
	layer: &mut Layer,
	body: NodeId,
	host: &Grid,
	pane: &mut Pane,
	focused: bool,
	cx: &Cx,
	asks: &mut Vec<Ask>,
) {
	// Only a pane hosting tmux has anything to place, or a caption to name.
	if pane.tmux.is_none() {
		return;
	}
	let caption = pane.label();
	let Pane { term: host_term, tmux, .. } = pane;
	let Some(tmux) = tmux.as_mut() else {
		return;
	};
	let view = &tmux.view;
	let lined = host_term.as_ref().is_some_and(|t| {
		let s = t.screen();
		(s.cols(), s.rows()) == (view.cols, view.rows) && s.display_offset() == 0
	}) && !ui.has_class(host.root(), "scrolled");
	let cell_h = host.cell().map(|c| c.size().h).filter(|_| lined);
	let origin = ui.rect(body);
	// The status line first: overlays never sit on its rows.
	if let Some(status) = layer.status.as_mut() {
		let rows = view.status_rows;
		let row = if view.status_top {
			0
		} else {
			view.rows.saturating_sub(rows)
		};
		let rect = cell_h
			.filter(|_| rows > 0 && status.shown.is_some())
			.and_then(|h| Some((h, host.cell_rect(ui, row, 0, view.cols)?)));
		match rect {
			Some((h, r)) => {
				let at = Rect::from_origin_size(
					r.origin() - origin.origin(),
					Size::new(r.w + BLEED, f32::from(rows) * h),
				);
				place(ui, status.root, at, &mut status.at);
				if !status.on {
					status.on = true;
					ui.remove_class(status.root, "off");
				}
			},
			None if status.on => {
				status.on = false;
				ui.add_class(status.root, "off");
			},
			None => {},
		}
	}
	for overlay in &mut layer.overlays {
		let spot = view.overlays.iter().find(|o| o.pane == overlay.id).copied();
		let term = tmux
			.mirrors
			.iter_mut()
			.find(|m| m.id == overlay.id)
			.and_then(|m| m.term.as_mut());
		let shows = cell_h
			.zip(spot)
			.zip(term)
			.filter(|(_, term)| term.screen().surfaces().live().is_some());
		let Some(((h, spot), term)) = shows else {
			if overlay.shown {
				overlay.shown = false;
				ui.add_class(overlay.root, "off");
				let hidden = tmux
					.mirrors
					.iter_mut()
					.find(|m| m.id == overlay.id)
					.and_then(|m| m.term.as_mut());
				if let Some(term) = hidden {
					surface::hide(&mut overlay.surfaces, term);
				}
			}
			continue;
		};
		let Some(r) = host.cell_rect(ui, spot.row, spot.col, spot.cols) else {
			continue;
		};
		let at = Rect::from_origin_size(
			r.origin() - origin.origin(),
			Size::new(r.w + SLACK, f32::from(spot.rows) * h + SLACK),
		);
		place(ui, overlay.root, at, &mut overlay.at);
		if !overlay.shown {
			overlay.shown = true;
			ui.remove_class(overlay.root, "off");
		}
		let me = PaneCx {
			id:       overlay.id,
			dir:      pane.dir.path.clone(),
			focused:  focused && spot.active,
			caption:  &caption,
			place:    None,
			run_code: false,
			attach:   false,
			profile:  "",
			pull:     None,
			git:      None,
			checkout: false,
		};
		surface::fit(ui, &mut overlay.grid, &mut overlay.surfaces, term, &me, cx, true, asks);
	}
}

/// A frame's writes for host pane `pane`'s shown overlays: steps their
/// grids (`window`: the window has key focus) and diffs their surfaces'
/// views; returns whether frames are needed.
pub(super) fn tick(
	ui: &mut Ui<Tern>,
	layer: &mut Layer,
	pane: &mut Pane,
	focused: bool,
	window: bool,
	cx: &Cx,
) -> bool {
	// A pane without tmux, or with no overlay showing, steps nothing: its
	// caption is not built.
	if pane.tmux.is_none() || !layer.overlays.iter().any(|o| o.shown) {
		return false;
	}
	let caption = pane.label();
	let Some(tmux) = pane.tmux.as_mut() else {
		return false;
	};
	let mut frames = false;
	for overlay in layer.overlays.iter_mut().filter(|o| o.shown) {
		let active = tmux.overlay(overlay.id).is_some_and(|o| o.active);
		let Some(term) = tmux.mirror_mut(overlay.id).and_then(|m| m.term.as_mut()) else {
			continue;
		};
		frames |= overlay.grid.tick(ui, Some(&mut *term), window);
		let me = PaneCx {
			id:       overlay.id,
			dir:      pane.dir.path.clone(),
			focused:  focused && active,
			caption:  &caption,
			place:    None,
			run_code: false,
			attach:   false,
			profile:  "",
			pull:     None,
			git:      None,
			checkout: false,
		};
		frames |= surface::tick(ui, &mut overlay.grid, &mut overlay.surfaces, term, &me, cx);
	}
	frames
}

/// Host pane `pane` went out of sight: the programs of its shown overlays
/// hear it once ([`surface::hide`]).
pub(super) fn hide(layer: &mut Layer, pane: &mut Pane) {
	let Some(tmux) = pane.tmux.as_mut() else {
		return;
	};
	for overlay in layer.overlays.iter_mut().filter(|o| o.shown) {
		if let Some(term) = tmux.mirror_mut(overlay.id).and_then(|m| m.term.as_mut()) {
			surface::hide(&mut overlay.surfaces, term);
		}
	}
}
