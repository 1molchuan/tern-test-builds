//! A profile block's pointer and keys: the graph (select, zoom, scroll,
//! pinch, hover card, box menu), the functions sheet (pick, sort), the
//! search, the thread picker and the bar's switches.

use stencil_i18n::tr;
use stencil_kit::MenuItem;
use stencil_math::Vec2;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, Key, PointerButton, ScrollBlock};

use super::{ProfilerView, Show, Sort, Tern, functions};
use crate::{
	profiling::{Label, short},
	session::Pane,
	view::menus,
};

/// How far a ⌘-scroll step zooms (per px of travel).
const WHEEL_ZOOM: f64 = 0.01;
/// The hover card's offset from the pointer (px).
const TIP_GAP: f32 = 14.0;

/// Whether `ev` is a secondary press (a ⌃-click on macOS).
fn secondary(ev: &Event) -> bool {
	ev.button == PointerButton::Secondary || (cfg!(target_os = "macos") && ev.mods.secondary)
}

/// Block `id`'s view, when it shows its graph.
fn ready(app: &mut Tern, id: u64) -> Option<&mut ProfilerView> {
	app.stage.profiler_mut(id).filter(|v| v.show == Show::Ready)
}

/// Brings block `id`'s view up to date after a change of its own and
/// repaints the graph.
pub fn resync(app: &mut Tern, id: u64) {
	let Some(block) = app.session.pane(id).and_then(Pane::profile).cloned() else {
		return;
	};
	let Tern { ui, stage, profiles, .. } = app;
	if let Some(view) = stage.profiler_mut(id) {
		let show = view.show.clone();
		super::sync_view(ui, view, &block, show, profiles);
		ui.mark_paint(view.canvas);
	}
}

/// A press anywhere in block `id`: the secondary button off the graph's
/// boxes and the fields opens the pane menu.
pub fn pressed(app: &mut Tern, id: u64, ev: &mut Event) {
	if secondary(ev) && app.ui.closest(ev.target, "input").is_none() {
		ev.prevent();
		ev.stop();
		menus::pane_menu(app, id, stencil_termview::GridMenu {
			x: ev.x,
			y: ev.y,
			..Default::default()
		});
	}
}

/// The graph point under `ev` (window px from the canvas's top left), the
/// graph's span brought up to now.
fn local(app: &mut Tern, id: u64, ev: &Event) -> Option<Vec2> {
	let view = app.stage.profiler(id)?;
	view.flame.borrow_mut().advance(app.ui.now);
	let canvas = view.canvas;
	let r = app.ui.rect(canvas);
	Some(Vec2::new(ev.x, ev.y) - r.origin())
}

/// Selects `node` in block `id` (none: clears the selection).
pub fn select(app: &mut Tern, id: u64, node: Option<u32>) {
	let Some(view) = ready(app, id) else {
		return;
	};
	view.flame.borrow_mut().selected = node.filter(|&n| n != 0);
	resync(app, id);
}

/// Zooms block `id` into `node` (the root: everything); it is selected.
pub fn zoom(app: &mut Tern, id: u64, node: u32) {
	let now = app.ui.now;
	let Some(view) = ready(app, id) else {
		return;
	};
	{
		let mut flame = view.flame.borrow_mut();
		flame.zoom_to(node, now);
		if node != 0 {
			flame.selected = Some(node);
		}
	}
	resync(app, id);
}

/// Zooms block `id` into its selected box.
pub fn zoom_selected(app: &mut Tern, id: u64) {
	let selected = app
		.stage
		.profiler(id)
		.and_then(|v| v.flame.borrow().selected);
	if let Some(node) = selected {
		zoom(app, id, node);
	}
}

/// A press on the graph: selects the box under it (or clears); the
/// secondary button opens the box's menu.
pub fn graph_press(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some(at) = local(app, id, ev) else {
		return;
	};
	let Some(view) = ready(app, id) else {
		return;
	};
	let canvas = view.canvas;
	let hit = view.flame.borrow().hit(at.x, at.y);
	app.ui.focus(canvas);
	if secondary(ev) {
		// Off the boxes the press goes on to the pane menu.
		let Some(node) = hit else {
			return;
		};
		ev.prevent();
		ev.stop();
		select(app, id, Some(node));
		node_menu(app, id, node, ev.x, ev.y);
		return;
	}
	// On the phone a tap selects ([`super::phone::tap`]): a press may be
	// a scroll's start.
	if ev.button == PointerButton::Primary && !super::super::phone::on(app) {
		select(app, id, hit);
	}
}

/// A double click on the graph zooms into the box under it (off the
/// boxes: out to everything).
pub fn graph_double(app: &mut Tern, id: u64, ev: &Event) {
	let Some(at) = local(app, id, ev) else {
		return;
	};
	let Some(view) = ready(app, id) else {
		return;
	};
	let hit = view.flame.borrow().hit(at.x, at.y);
	zoom(app, id, hit.unwrap_or(0));
}

/// The pointer moved over the graph: the box under it lights and the
/// hover card follows.
pub fn graph_move(app: &mut Tern, id: u64, ev: &Event) {
	hover_at(app, id, ev.x, ev.y);
}

/// The pointer is at viewport (`vx`, `vy`) over block `id`'s graph: the
/// box under it lights and the hover card shows beside it.
pub fn hover_at(app: &mut Tern, id: u64, vx: f32, vy: f32) {
	let Some(view) = app.stage.profiler(id) else {
		return;
	};
	view.flame.borrow_mut().advance(app.ui.now);
	let canvas = view.canvas;
	let r = app.ui.rect(canvas);
	let (x, y) = (vx - r.x, vy - r.y);
	let Some(view) = ready(app, id) else {
		return;
	};
	let hit = view.flame.borrow().hit(x, y);
	let changed = {
		let mut flame = view.flame.borrow_mut();
		let changed = flame.hover != hit;
		flame.hover = hit;
		changed
	};
	if changed {
		app.ui.mark_paint(canvas);
	}
	tip(app, id, hit, vx, vy);
}

/// The pointer left the graph: nothing is hovered.
pub fn graph_leave(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.profiler_mut(id) else {
		return;
	};
	view.flame.borrow_mut().hover = None;
	let (canvas, card) = (view.canvas, view.tip.root);
	app.ui.mark_paint(canvas);
	app.ui.toggle_class(card, "on", false);
}

/// Shows the hover card for `node` by the pointer (viewport `vx`, `vy`),
/// or hides it.
fn tip(app: &mut Tern, id: u64, node: Option<u32>, vx: f32, vy: f32) {
	let Some(view) = app.stage.profiler(id) else {
		return;
	};
	let card = view.tip.root;
	let (Some(node), Some(profile), Some(tree)) = (node, view.profile.clone(), view.tree.clone())
	else {
		app.ui.toggle_class(card, "on", false);
		return;
	};
	let n = &tree.nodes[node as usize];
	let whole = tree.nodes[0].total;
	let name = view.label(node);
	let from = match n.label {
		Label::Frame(f) => profile.module(f).unwrap_or("").to_owned(),
		Label::Thread(_) => String::from("thread"),
		Label::Root => String::new(),
	};
	let total = format!(
		"{}  {}",
		functions::share(n.total, whole),
		functions::weight(n.total, profile.meta.time_weighted)
	);
	let own = format!(
		"{}  {}",
		functions::share(n.own, whole),
		functions::weight(n.own, profile.meta.time_weighted)
	);
	let (tname, tfrom, ttotal, town, graph) =
		(view.tip.name, view.tip.from, view.tip.total, view.tip.own, view.graph);
	let ui = &mut app.ui;
	ui.set_text(tname, &short(&name));
	ui.set_text(tfrom, &from);
	ui.toggle_class(tfrom, "none", from.is_empty());
	ui.set_text(ttotal, &total);
	ui.set_text(town, &own);
	ui.toggle_class(card, "on", true);
	let area = ui.rect(graph);
	let size = ui.box_size(card);
	let (x, y) = (vx - area.x, vy - area.y);
	let left = if x + TIP_GAP + size.w > area.w {
		(x - TIP_GAP - size.w).max(4.0)
	} else {
		x + TIP_GAP
	};
	let top = if y + TIP_GAP + size.h > area.h {
		(y - TIP_GAP - size.h).max(4.0)
	} else {
		y + TIP_GAP
	};
	super::place(ui, card, left, top);
}

/// Wheel and trackpad on the graph: travel scrolls the rows and, zoomed
/// in, pans sideways; with ⌘ (or ⌃) it zooms around the pointer.
pub fn graph_wheel(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some(at) = local(app, id, ev) else {
		return;
	};
	let Some(view) = ready(app, id) else {
		return;
	};
	ev.prevent();
	ev.stop();
	let (canvas, card) = (view.canvas, view.tip.root);
	{
		let mut flame = view.flame.borrow_mut();
		let (mut dx, mut dy) = (ev.delta[0], ev.delta[1]);
		if ev.mods.primary || ev.mods.secondary {
			flame.zoom_at(at.x, (f64::from(dy) * WHEEL_ZOOM).exp());
		} else {
			if ev.mods.shift && dx == 0.0 {
				(dx, dy) = (dy, 0.0);
			}
			flame.pan(dx);
			flame.scroll(dy);
		}
		flame.hover = None;
	}
	app.ui.toggle_class(card, "on", false);
	app.ui.mark_paint(canvas);
}

/// A pinch on the graph zooms around the fingers.
pub fn graph_pinch(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some(at) = local(app, id, ev) else {
		return;
	};
	let Some(view) = ready(app, id) else {
		return;
	};
	if ev.scale <= 0.0 {
		return;
	}
	ev.prevent();
	ev.stop();
	view
		.flame
		.borrow_mut()
		.zoom_at(at.x, 1.0 / f64::from(ev.scale));
	let canvas = view.canvas;
	app.ui.mark_paint(canvas);
}

/// Keys on the graph (the table in the module docs); while this window
/// records, ⏎ stops and Esc cancels.
pub fn graph_key(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some(key) = ev.key else {
		return;
	};
	let m = ev.mods;
	if m.primary || m.secondary || m.alt {
		return;
	}
	let Some(view) = app.stage.profiler_mut(id) else {
		return;
	};
	if view.show == Show::Sampling {
		match key {
			Key::Enter => {
				ev.prevent();
				ev.stop();
				super::stop(app, id);
			},
			Key::Escape => {
				ev.prevent();
				ev.stop();
				super::cancel(app, id);
			},
			_ => {},
		}
		return;
	}
	if view.show != Show::Ready {
		return;
	}
	let Some(tree) = view.tree.clone() else {
		return;
	};
	let (selected, focus) = {
		let f = view.flame.borrow();
		(f.selected, f.focus)
	};
	let first = || tree.nodes[focus as usize].children.first().copied();
	let goto = match key {
		Key::Up => Some(selected.map_or(focus, |s| tree.nodes[s as usize].parent)),
		Key::Down => match selected {
			Some(s) => tree.nodes[s as usize].children.first().copied(),
			None => first(),
		},
		Key::Left | Key::Right => selected.and_then(|s| {
			let siblings = &tree.nodes[tree.nodes[s as usize].parent as usize].children;
			let at = siblings.iter().position(|&c| c == s)?;
			if key == Key::Left {
				at.checked_sub(1).map(|i| siblings[i])
			} else {
				siblings.get(at + 1).copied()
			}
		}),
		_ => None,
	};
	if matches!(key, Key::Up | Key::Down | Key::Left | Key::Right) {
		ev.prevent();
		ev.stop();
		if let Some(node) = goto.filter(|&n| n != 0) {
			view.flame.borrow_mut().reveal(node);
			select(app, id, Some(node));
		}
		return;
	}
	match key {
		Key::Enter => {
			ev.prevent();
			ev.stop();
			zoom_selected(app, id);
		},
		Key::Escape => {
			let picked = view.picked.is_some();
			let searching = !view.query.is_empty();
			if !(picked || searching || focus != 0 || selected.is_some()) {
				return;
			}
			ev.prevent();
			ev.stop();
			if picked {
				pick(app, id, None);
			} else if searching {
				clear_search(app, id);
			} else if focus != 0 {
				zoom(app, id, tree.nodes[focus as usize].parent);
			} else {
				select(app, id, None);
			}
		},
		Key::Char('0') => {
			ev.prevent();
			ev.stop();
			zoom(app, id, 0);
		},
		Key::Char('i') => {
			ev.prevent();
			ev.stop();
			let inverted = app
				.session
				.pane(id)
				.and_then(Pane::profile)
				.is_some_and(|b| b.inverted);
			app.session.set_profile_inverted(id, !inverted);
			app.render();
		},
		Key::Char('/') => {
			ev.prevent();
			ev.stop();
			super::focus_filter(app);
		},
		_ => {},
	}
}

/// The menu of box `node` in block `id` at (`x`, `y`).
fn node_menu(app: &mut Tern, id: u64, node: u32, x: f32, y: f32) {
	let Some(view) = app.stage.profiler(id) else {
		return;
	};
	let Some(tree) = view.tree.clone() else {
		return;
	};
	let name = view.label(node);
	let label = tree.nodes[node as usize].label;
	let focus = view.flame.borrow().focus;
	let stack: Vec<String> = tree
		.path(node)
		.into_iter()
		.skip(1)
		.map(|n| view.label(n))
		.collect();
	let mut items = vec![
		MenuItem::new(tr!("widgets.profiler_input.zoom_in"))
			.lead(Icon::ZoomIn)
			.sub(crate::view::menus::glyphs("⏎"))
			.on_click(move |app: &mut Tern| zoom(app, id, node)),
	];
	if let Label::Frame(frame) = label {
		items.push(
			MenuItem::new(tr!("widgets.profiler_input.light_every_call"))
				.lead(Icon::Search)
				.on_click(move |app: &mut Tern| pick(app, id, Some(frame))),
		);
	}
	items.push(MenuItem::separator());
	items.push(
		MenuItem::new(tr!("widgets.profiler_input.copy_name"))
			.lead(Icon::Copy)
			.sub(crate::view::menus::glyphs("⌘C"))
			.on_click(move |app: &mut Tern| app.ui.copy(name.clone())),
	);
	items.push(
		MenuItem::new(tr!("widgets.profiler_input.copy_stack"))
			.lead(Icon::Stack)
			.on_click(move |app: &mut Tern| app.ui.copy(stack.join("\n"))),
	);
	if focus != 0 {
		let parent = tree.nodes[focus as usize].parent;
		items.push(MenuItem::separator());
		items.push(
			MenuItem::new(tr!("widgets.profiler_input.zoom_out"))
				.lead(Icon::ZoomOut)
				.sub(crate::view::menus::glyphs("esc"))
				.on_click(move |app: &mut Tern| zoom(app, id, parent)),
		);
		items.push(
			MenuItem::new(tr!("widgets.profiler_input.show_everything"))
				.lead(Icon::Fit)
				.sub(crate::view::menus::glyphs("0"))
				.on_click(move |app: &mut Tern| zoom(app, id, 0)),
		);
	}
	menus::open_at(app, x, y, items);
}

/// Picks `frame`'s function in block `id` (none: unpicks): its every call
/// lights, the heaviest is selected and brought into view.
pub fn pick(app: &mut Tern, id: u64, frame: Option<u32>) {
	let Some(view) = ready(app, id) else {
		return;
	};
	view.picked = frame;
	view.cursor = frame.and_then(|f| view.rows.iter().position(|&i| view.functions[i].frame == f));
	super::light(view);
	if let Some(node) = frame.and_then(|f| view.heaviest(f)) {
		let mut flame = view.flame.borrow_mut();
		flame.reveal(node);
		flame.selected = Some(node);
	}
	let cursor = view.cursor;
	let Tern { ui, stage, .. } = app;
	if let Some(view) = stage.profiler_mut(id) {
		// A row out of view (or at its edge, where the foot opening may
		// cover it) comes to the middle.
		let shown = stencil_kit::rows::visible(ui, view.table, view.list);
		if let Some(row) = cursor.filter(|&r| !(shown.start < r && r + 1 < shown.end)) {
			ui.reveal_item(view.table, row, ScrollBlock::Center);
		}
		super::refill(ui, view);
	}
	resync(app, id);
}

/// Sorts block `id`'s functions by `sort`.
pub fn sort(app: &mut Tern, id: u64, sort: Sort) {
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.profiler_mut(id) else {
		return;
	};
	view.sort = sort;
	super::arrange(ui, view);
}

/// The function row under `ev` in block `id`'s sheet: its frame.
fn row_under(app: &Tern, id: u64, ev: &Event) -> Option<(usize, u32)> {
	let view = app.stage.profiler(id)?;
	let row = app.ui.item_index(view.table, ev.target)?;
	let at = *view.rows.get(row)?;
	Some((row, view.functions[at].frame))
}

/// A press in the functions sheet picks the function under it (again:
/// unpicks).
pub fn list_press(app: &mut Tern, id: u64, ev: &Event) {
	if secondary(ev) {
		return;
	}
	let Some((_, frame)) = row_under(app, id, ev) else {
		return;
	};
	let picked = app.stage.profiler(id).and_then(|v| v.picked);
	if let Some(list) = app.stage.profiler(id).map(|v| v.list) {
		app.ui.focus(list);
	}
	pick(app, id, (picked != Some(frame)).then_some(frame));
}

/// A double click on a function zooms into its heaviest call.
pub fn list_double(app: &mut Tern, id: u64, ev: &Event) {
	let Some((_, frame)) = row_under(app, id, ev) else {
		return;
	};
	pick(app, id, Some(frame));
	let node = app.stage.profiler(id).and_then(|v| v.heaviest(frame));
	if let Some(node) = node {
		zoom(app, id, node);
	}
}

/// Keys in the functions sheet: ↑↓ pick the function above or below, ⏎
/// zooms into its heaviest call, Esc unpicks and returns to the graph.
pub fn list_key(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some(key) = ev.key else {
		return;
	};
	let Some(view) = app.stage.profiler_mut(id).filter(|v| v.show == Show::Ready) else {
		return;
	};
	let len = view.rows.len();
	if len == 0 {
		return;
	}
	let row = match key {
		Key::Up => Some(view.cursor.map_or_default(|c| c.saturating_sub(1))),
		Key::Down => Some(view.cursor.map_or_default(|c| (c + 1).min(len - 1))),
		Key::Home => Some(0),
		Key::End => Some(len - 1),
		_ => None,
	};
	if let Some(row) = row {
		ev.prevent();
		ev.stop();
		let frame = view.functions[view.rows[row]].frame;
		// Stepping scrolls as little as it can.
		app.ui.reveal_item(view.table, row, ScrollBlock::Nearest);
		pick(app, id, Some(frame));
		return;
	}
	match key {
		Key::Enter => {
			ev.prevent();
			ev.stop();
			let node = view.picked.and_then(|p| view.heaviest(p));
			if let Some(node) = node {
				zoom(app, id, node);
			}
		},
		Key::Escape => {
			ev.prevent();
			ev.stop();
			let canvas = view.canvas;
			pick(app, id, None);
			app.ui.focus(canvas);
		},
		_ => {},
	}
}

/// Sets block `id`'s search to `text` (lowercase).
pub fn set_query(app: &mut Tern, id: u64, text: String) {
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.profiler_mut(id) else {
		return;
	};
	if view.query == text {
		return;
	}
	view.query = text;
	super::arrange(ui, view);
	super::light(view);
	show_find(app, id);
	resync(app, id);
}

/// Clears block `id`'s search.
fn clear_search(app: &mut Tern, id: u64) {
	if let Some(filter) = app.stage.profiler(id).map(|v| v.filter) {
		app.ui.set_input_value(filter, "");
	}
	set_query(app, id, String::new());
}

/// Keys in the search: ↓ and ⏎ go to the functions (or the graph), Esc
/// clears it, then goes back to the graph.
pub fn search_key(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some(key) = ev.key else {
		return;
	};
	let Some(view) = app.stage.profiler(id) else {
		return;
	};
	let (canvas, list, side, empty) =
		(view.canvas, view.list, view.side_open, view.query.is_empty());
	match key {
		Key::Down | Key::Enter => {
			ev.prevent();
			ev.stop();
			app.ui.focus(if side { list } else { canvas });
		},
		Key::Escape => {
			ev.prevent();
			ev.stop();
			if empty {
				app.ui.focus(canvas);
			} else {
				clear_search(app, id);
			}
		},
		_ => {},
	}
}

/// Marks block `id`'s search pill active while it searches or has focus.
pub fn show_find(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.profiler(id) else {
		return;
	};
	let on = !view.query.is_empty() || app.ui.focused() == Some(view.filter);
	let find = view.find;
	app.ui.toggle_class(find, "on", on);
}

/// Shows or hides block `id`'s idle samples.
pub fn toggle_idle(app: &mut Tern, id: u64) {
	let show = app
		.session
		.pane(id)
		.and_then(Pane::profile)
		.is_some_and(|b| b.show_idle);
	app.session.set_profile_show_idle(id, !show);
	app.render();
}

/// Opens or closes block `id`'s functions sheet.
pub fn toggle_side(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.profiler_mut(id) {
		view.side_open = !view.side_open;
	}
	resync(app, id);
}

/// Shows thread `thread` alone in block `id` (none: every thread).
pub fn set_thread(app: &mut Tern, id: u64, thread: Option<u32>) {
	if let Some(view) = app.stage.profiler_mut(id) {
		view.thread = thread;
	}
	app.render();
}

/// The thread picker's menu under the button `ev` pressed: every thread
/// with a share of the samples shown, the busiest first.
pub fn thread_menu(app: &mut Tern, id: u64, ev: &Event) {
	let Some(view) = ready(app, id) else {
		return;
	};
	let (Some(profile), Some(shape)) = (view.profile.clone(), view.shape) else {
		return;
	};
	let current = view.thread;
	let mut samples = vec![0u64; profile.threads.len()];
	for stack in &profile.stacks {
		let idle = profile
			.calls(stack)
			.last()
			.is_some_and(|&f| profile.frames[f as usize].idle);
		if !(shape.hide_idle && idle) {
			samples[stack.thread as usize] += stack.weight;
		}
	}
	let whole: u64 = samples.iter().sum();
	let mut order: Vec<usize> = (0..samples.len()).filter(|&t| samples[t] > 0).collect();
	order.sort_by_key(|&t| (std::cmp::Reverse(samples[t]), t));
	let mut items = vec![
		MenuItem::new(tr!("widgets.profiler_input.all_threads"))
			.radio(current.is_none())
			.on_click(move |app: &mut Tern| set_thread(app, id, None)),
		MenuItem::separator(),
	];
	for t in order.into_iter().take(40) {
		let thread = u32::try_from(t).unwrap_or(u32::MAX);
		items.push(
			MenuItem::new(profile.threads[t].clone())
				.radio(current == Some(thread))
				.sub(functions::share(samples[t], whole))
				.on_click(move |app: &mut Tern| set_thread(app, id, Some(thread))),
		);
	}
	menus::toggle_below(app, ev.current, items);
}
