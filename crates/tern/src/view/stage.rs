//! The panel: the active tab's panes, laid out by its split tree.
//!
//! Every pane of every tab keeps one mounted `.tn-pane` (a header shown
//! once a tab has several panes, a `stencil_termview::Grid`, a progress
//! bar and the exit/error card), so switching tabs never rebuilds a grid;
//! panes outside the active tab are hidden. Panes sit at percentages of the
//! stage, so the panel's resizes need no layout pass here; dividers are
//! 7 px grips over the split lines, dragged to change a split's ratio
//! (double-click: back to even). Unfocused panes are veiled; the zoomed
//! pane fills the stage. With no tab open the stage shows the empty state.

use stencil_kit::{DotState, Kbds, StatusDot};
use stencil_term::ProgressState;
use stencil_termview::Grid;
use stencil_ui::{Component, Event, NodeId, ui};

use super::{Tern, commands::Command, find, menus, palette};
use crate::{
	layout::{Axis, Rect},
	profile,
	session::{Pane, display_path},
};

/// How long the bell flash stays on a pane (ms).
const BELL_MS: f64 = 650.0;

/// What a pane's header shows.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Head {
	/// Program title or label.
	title:   String,
	/// Working directory, `~`-abbreviated.
	cwd:     String,
	/// Grid size.
	size:    (u16, u16),
	/// A command runs.
	running: bool,
	/// The last command's failing status.
	failed:  Option<i32>,
	/// The pane is zoomed.
	zoomed:  bool,
}

/// What a pane's card shows over the grid.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Card {
	/// The program runs: no card.
	None,
	/// The program exited with a status.
	Exited(i32, String),
	/// The program could not start.
	Error(String),
}

/// One mounted pane.
struct PaneView {
	/// Pane id.
	id:       u64,
	/// `.tn-pane`.
	root:     NodeId,
	/// Header title.
	title:    NodeId,
	/// Header working directory.
	cwd:      NodeId,
	/// Header status (running dot, failed exit).
	status:   NodeId,
	/// Header grid size.
	size:     NodeId,
	/// Header zoom button.
	zoom:     NodeId,
	/// `.tn-prog`, the progress bar.
	progress: NodeId,
	/// `.tn-card` host.
	card:     NodeId,
	/// The terminal grid.
	grid:     Grid,
	/// Bells already flashed.
	bells:    u32,
	/// The header last shown.
	head:     Option<Head>,
	/// The card last shown.
	shown:    Option<Card>,
	/// Progress last shown (the bar mounts hidden: none).
	prog:     Option<(ProgressState, u8)>,
}

/// A divider being dragged.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Drag {
	/// The split.
	split: u64,
	/// Its axis.
	axis:  Axis,
	/// Its area (fractions of the stage).
	area:  Rect,
}

/// The mounted stage.
#[derive(Default)]
pub struct Stage {
	/// `.tn-stage`.
	root:     NodeId,
	/// Every pane of every tab.
	panes:    Vec<PaneView>,
	/// Divider grips by split id.
	dividers: Vec<(u64, NodeId)>,
	/// A divider drag in progress.
	drag:     Option<Drag>,
}

impl Stage {
	/// `.tn-stage`, the panes' positioning box.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// Pane `id`'s grid.
	pub fn grid_mut(&mut self, id: u64) -> Option<&mut Grid> {
		self.panes.iter_mut().find(|v| v.id == id).map(|v| &mut v.grid)
	}

	/// Pane `id`'s grid.
	pub fn grid(&self, id: u64) -> Option<&Grid> {
		self.panes.iter().find(|v| v.id == id).map(|v| &v.grid)
	}
}

/// Mounts the stage and its empty state into the panel.
pub fn mount(app: &mut Tern) {
	let panel = app.regions.panel;
	let ui = &mut app.ui;
	let r = ui!(ui, panel =>
		<div class="tn-stage">
			<div class="tn-empty">
				<span class="tn-ring"><i:tern/></span>
				<div class="tn-empty-t">"No terminals open"</div>
				<div class="tn-empty-s">"Every tab closed. Open one to start a shell."</div>
				<button class="btn accent" on:click={|app: &mut Tern, _| { app.session.new_tab(); app.render(); }}>
					<i:plus/>"New tab"<Kbds keys={Command::NewTab.keys()}/>
				</button>
			</div>
		</div>
	);
	app.ui.set_style_prop(r.root, "--tv-font", profile::FONT_FAMILY);
	app.stage.root = r.root;
}

/// Sets the grid colour tokens of the dark or light theme on the stage
/// ([`profile::grid_tokens`]).
pub fn apply_theme(app: &mut Tern, dark: bool) {
	let root = app.stage.root;
	for (name, value) in profile::grid_tokens(dark) {
		app.ui.set_style_prop(root, &name, &value);
	}
}

/// Mounts pane `id`'s view.
fn mount_pane(app: &mut Tern, id: u64) {
	let root = app.stage.root;
	let ui = &mut app.ui;
	let r = ui!(ui, root =>
		<section class="tn-pane off" aria-label="Terminal pane">
			<header class="tn-head"
				on:dblclick={move |app: &mut Tern, _| { app.session.focus(id); app.session.toggle_zoom(); app.render(); }}
				on:pointerdown={move |app: &mut Tern, ev| head_press(app, id, ev)}>
				<span ref=status class="tn-st"/>
				<span ref=title class="tn-title"/>
				<span ref=cwd class="tn-cwd"/>
				<span class="tn-sp"/>
				<span ref=size class="tn-size"/>
				<button ref=zoom class="icon-btn tn-hb" title={Command::Zoom.title()} aria-label="Zoom pane"
					on:pointerdown={|_app: &mut Tern, ev| ev.stop()}
					on:click={move |app: &mut Tern, _| { app.session.focus(id); app.session.toggle_zoom(); app.render(); }}><i:expand/></button>
				<button class="icon-btn tn-hb" title={Command::ClosePane.title()} aria-label="Close pane"
					on:pointerdown={|_app: &mut Tern, ev| ev.stop()}
					on:click={move |app: &mut Tern, _| { app.session.close_pane(id); app.render(); }}><i:x/></button>
			</header>
			<div ref=body class="tn-body"/>
			<div ref=progress class="tn-prog"/>
		</section>
	);
	// The grid first: the card and the veil stack over it.
	let mut grid = Grid::mount(ui, r.body, id);
	grid.set_options(ui, profile::GRID);
	let card = ui!(ui, r.body => <div class="tn-card-host"/>).root;
	ui!(ui, r.body => <div class="tn-veil"/>);
	app.stage.panes.push(PaneView {
		id,
		root: r.root,
		title: r.title,
		cwd: r.cwd,
		status: r.status,
		size: r.size,
		zoom: r.zoom,
		progress: r.progress,
		card,
		grid,
		bells: 0,
		head: None,
		shown: None,
		prog: None,
	});
}

/// A press on a pane header: focus, or its menu on the secondary button.
fn head_press(app: &mut Tern, id: u64, ev: &Event) {
	let secondary = ev.button == stencil_ui::PointerButton::Secondary
		|| (cfg!(target_os = "macos") && ev.mods.ctrl);
	app.session.focus(id);
	app.render();
	if secondary {
		let selected = app
			.session
			.pane(id)
			.and_then(|p| p.term.as_ref())
			.and_then(|t| t.screen().selection_text())
			.is_some_and(|t| !t.is_empty());
		menus::pane_menu(app, id, ev.x, ev.y, selected);
	}
}

/// Syncs panes, layout, dividers, headers, cards and grids with the
/// session, and gives the focused pane keyboard focus.
pub fn sync(app: &mut Tern) {
	let alive: Vec<u64> = app.session.panes.iter().map(|p| p.id).collect();
	let ui = &mut app.ui;
	app.stage.panes.retain(|v| {
		let keep = alive.contains(&v.id);
		if !keep {
			ui.remove(v.root);
		}
		keep
	});
	for id in alive {
		if app.stage.grid(id).is_none() {
			mount_pane(app, id);
		}
	}
	let tab = app.session.tab().cloned();
	let empty = tab.is_none();
	app.ui.toggle_class(app.stage.root, "empty", empty);
	let visible = tab.as_ref().map(|t| t.visible()).unwrap_or_default();
	let multi = visible.len() > 1;
	app.ui.toggle_class(app.stage.root, "multi", multi);
	let (rects, dividers) = match &tab {
		Some(t) if t.zoomed => (vec![(t.focus, Rect::FULL)], Vec::new()),
		Some(t) => t.root.layout(Rect::FULL),
		None => (Vec::new(), Vec::new()),
	};
	let focus = tab.as_ref().map(|t| t.focus);
	let zoomed = tab.as_ref().is_some_and(|t| t.zoomed);
	sync_dividers(app, &dividers, tab.as_ref().map(|t| &t.root));
	let font = app.session.settings.font_size;
	let Tern { ui, session, stage, .. } = app;
	for view in &mut stage.panes {
		let rect = rects.iter().find(|(id, _)| *id == view.id).map(|(_, r)| *r);
		ui.toggle_class(view.root, "off", rect.is_none());
		let Some(r) = rect else {
			continue;
		};
		let (x, y, w, h) = (r.x * 100.0, r.y * 100.0, r.w * 100.0, r.h * 100.0);
		ui.set_style(view.root, format!("left:{x}%;top:{y}%;width:{w}%;height:{h}%").as_str());
		let on = focus == Some(view.id);
		ui.toggle_class(view.root, "on", on);
		ui.toggle_class(view.root, "dim", multi && !on);
		let Some(pane) = session.pane_mut(view.id) else {
			continue;
		};
		view.grid.set_font(font);
		if let Some(term) = pane.term.as_mut() {
			view.grid.fit(ui, term);
			view.grid.draw(ui, term);
		}
		sync_head(ui, view, pane, zoomed && on);
		sync_card(ui, view, pane);
		sync_progress(ui, view, pane.progress);
		if pane.bells > view.bells {
			view.bells = pane.bells;
			ui.add_class(view.root, "bell");
			let root = view.root;
			ui.after(BELL_MS, move |app: &mut Tern| app.ui.remove_class(root, "bell"));
		}
	}
	focus_grid(app);
}

/// Places the divider grips, rebuilding them when the set of splits
/// changes (never mid-drag: the dragged grip keeps its pointer capture).
fn sync_dividers(app: &mut Tern, dividers: &[crate::layout::Divider], root: Option<&crate::layout::Node>) {
	let ids: Vec<u64> = dividers.iter().map(|d| d.split).collect();
	let shown: Vec<u64> = app.stage.dividers.iter().map(|(id, _)| *id).collect();
	let ui = &mut app.ui;
	if ids != shown {
		for (_, node) in app.stage.dividers.drain(..) {
			ui.remove(node);
		}
		for d in dividers {
			let split = d.split;
			let r = ui!(ui, app.stage.root =>
				<div class="tn-div" title="Drag to resize · double-click to even out"
					on:pointerdown={move |app: &mut Tern, ev| drag_start(app, split, ev)}
					on:pointermove={drag_move}
					on:pointerup={drag_end}
					on:dblclick={move |app: &mut Tern, _| { app.session.set_ratio(split, 0.5); sync(app); }}/>
			);
			ui.add_class(r.root, if d.axis == Axis::Row { "row" } else { "col" });
			app.stage.dividers.push((split, r.root));
		}
	}
	for d in dividers {
		let Some(&(_, node)) = app.stage.dividers.iter().find(|(id, _)| *id == d.split) else {
			continue;
		};
		let at = d.at(root.and_then(|r| r.ratio(d.split)).unwrap_or(0.5)) * 100.0;
		let a = d.area;
		let style = match d.axis {
			Axis::Row => format!("left:{at}%;top:{}%;height:{}%", a.y * 100.0, a.h * 100.0),
			Axis::Column => format!("top:{at}%;left:{}%;width:{}%", a.x * 100.0, a.w * 100.0),
		};
		ui.set_style(node, style.as_str());
	}
}

/// Starts dragging split `split`'s divider.
fn drag_start(app: &mut Tern, split: u64, ev: &mut Event) {
	let divider = app.session.tab().and_then(|t| {
		let (_, dividers) = t.root.layout(Rect::FULL);
		dividers.into_iter().find(|d| d.split == split)
	});
	let Some(d) = divider else {
		return;
	};
	ev.prevent();
	ev.stop();
	app.ui.set_pointer_capture(ev.current);
	app.ui.add_class(ev.current, "dragging");
	app.stage.drag = Some(Drag { split, axis: d.axis, area: d.area });
}

/// Follows the pointer with the dragged divider.
fn drag_move(app: &mut Tern, ev: &mut Event) {
	let Some(d) = app.stage.drag else {
		return;
	};
	let r = app.ui.rect(app.stage.root);
	if r.w <= 0.0 || r.h <= 0.0 {
		return;
	}
	let ratio = match d.axis {
		Axis::Row => ((ev.x - r.x) / r.w - d.area.x) / d.area.w,
		Axis::Column => ((ev.y - r.y) / r.h - d.area.y) / d.area.h,
	};
	app.session.set_ratio(d.split, ratio);
	sync(app);
}

/// Ends a divider drag.
fn drag_end(app: &mut Tern, ev: &mut Event) {
	if app.stage.drag.take().is_some() {
		app.ui.remove_class(ev.current, "dragging");
		app.render();
	}
}

/// Syncs a pane's header.
fn sync_head(ui: &mut stencil_ui::Ui<Tern>, view: &mut PaneView, pane: &Pane, zoomed: bool) {
	let size = pane
		.term
		.as_ref()
		.map_or((0, 0), |t| (t.screen().cols(), t.screen().rows()));
	let head = Head {
		title: pane.label(),
		cwd: display_path(&pane.cwd),
		size,
		running: pane.running.is_some(),
		failed: pane.last.as_ref().map(|l| l.status).filter(|&s| s != 0 && pane.running.is_none()),
		zoomed,
	};
	if view.head.as_ref() == Some(&head) {
		return;
	}
	ui.set_text(view.title, &head.title);
	let cwd = if head.cwd == head.title { "" } else { head.cwd.as_str() };
	ui.set_text(view.cwd, cwd);
	ui.set_attr(view.cwd, "title", head.cwd.clone());
	let size = if head.size.0 > 0 { format!("{}×{}", head.size.0, head.size.1) } else { String::new() };
	ui.set_text(view.size, &size);
	ui.clear_children(view.status);
	if head.running {
		StatusDot::new(DotState::Live).title("Running").mount(ui, view.status);
	} else if let Some(status) = head.failed {
		ui!(ui, view.status => <span class="tn-exit">{format!("exit {status}")}</span>);
	}
	ui.clear_children(view.zoom);
	let (icon, label) = if head.zoomed {
		(stencil_icons::Icon::Shrink, format!("Restore pane  {}", Command::Zoom.shortcut()))
	} else {
		(stencil_icons::Icon::Expand, Command::Zoom.title())
	};
	Component::<Tern>::mount(icon, ui, view.zoom);
	ui.set_attr(view.zoom, "title", label);
	ui.toggle_class(view.zoom, "on", head.zoomed);
	view.head = Some(head);
}

/// Syncs a pane's exit or error card.
fn sync_card(ui: &mut stencil_ui::Ui<Tern>, view: &mut PaneView, pane: &Pane) {
	let card = match (&pane.error, pane.exited) {
		(Some(error), _) => Card::Error(error.clone()),
		(None, Some(status)) => Card::Exited(status, display_path(&pane.cwd)),
		(None, None) => Card::None,
	};
	if view.shown.as_ref() == Some(&card) {
		return;
	}
	ui.clear_children(view.card);
	ui.toggle_class(view.root, "ended", card != Card::None);
	let id = view.id;
	let (title, detail, retry) = match &card {
		Card::None => {
			view.shown = Some(card);
			return;
		},
		Card::Exited(status, cwd) => (format!("Shell exited with {status}"), cwd.clone(), "Restart"),
		Card::Error(error) => (String::from("Could not start the shell"), error.clone(), "Retry"),
	};
	ui!(ui, view.card =>
		<div class="tn-card" role="alert">
			<span class="tn-card-ic"><i:warn/></span>
			<div class="tn-card-t">{title}</div>
			<div class="tn-card-s">{detail}</div>
			<div class="tn-card-row">
				<button class="btn sm" on:click={move |app: &mut Tern, _| { app.session.restart(id); app.render(); }}>
					<i:rewind/>{retry}<Kbds keys={&["↵"]}/>
				</button>
				<button class="btn sm quiet" on:click={move |app: &mut Tern, _| { app.session.close_pane(id); app.render(); }}>
					"Close"<Kbds keys={Command::ClosePane.keys()}/>
				</button>
			</div>
		</div>
	);
	view.shown = Some(card);
}

/// Syncs a pane's progress bar (OSC 9;4).
fn sync_progress(
	ui: &mut stencil_ui::Ui<Tern>,
	view: &mut PaneView,
	progress: Option<(ProgressState, u8)>,
) {
	if view.prog == progress {
		return;
	}
	view.prog = progress;
	let bar = view.progress;
	ui.toggle_class(bar, "on", progress.is_some());
	let state = progress.map(|(s, _)| s);
	ui.toggle_class(bar, "err", state == Some(ProgressState::Error));
	ui.toggle_class(bar, "paused", state == Some(ProgressState::Paused));
	ui.toggle_class(bar, "ind", state == Some(ProgressState::Indeterminate));
	let width = match progress {
		Some((ProgressState::Indeterminate, _)) => 30,
		Some((_, percent)) => percent.min(100),
		None => 0,
	};
	ui.set_style_prop(bar, "width", &format!("{width}%"));
}

/// Gives the focused pane's grid keyboard focus unless an overlay or
/// another text field holds it.
pub fn focus_grid(app: &mut Tern) {
	if palette::is_open(app) || menus::editing(app) || find::has_focus(app) {
		return;
	}
	let Some(id) = app.session.focus_id() else {
		return;
	};
	let typing_elsewhere = app.ui.focused().is_some_and(|f| {
		app.ui.closest(f, "input,textarea").is_some() && !app.ui.has_class(f, "tv-input")
	});
	if typing_elsewhere {
		return;
	}
	let Tern { ui, stage, .. } = app;
	if let Some(grid) = stage.grid_mut(id)
		&& !grid.focused(ui)
	{
		grid.focus(ui);
	}
}

/// Follows pane resizes and blinks the focused cursor; returns whether
/// frames are needed.
pub fn tick(app: &mut Tern) -> bool {
	let visible = app.session.tab().map(|t| t.visible()).unwrap_or_default();
	let window = app.session.window_focused;
	let Tern { ui, session, stage, .. } = app;
	let mut frames = false;
	for view in &mut stage.panes {
		if !visible.contains(&view.id) {
			continue;
		}
		let term = session.pane_mut(view.id).and_then(|p| p.term.as_mut());
		frames |= view.grid.tick(ui, term, window);
	}
	frames
}

/// The grid size of every visible pane (automation state).
pub fn sizes(app: &Tern) -> Vec<(u64, u16, u16)> {
	let visible = app.session.tab().map(|t| t.visible()).unwrap_or_default();
	visible
		.into_iter()
		.filter_map(|id| {
			let t = app.session.pane(id)?.term.as_ref()?;
			Some((id, t.screen().cols(), t.screen().rows()))
		})
		.collect()
}
