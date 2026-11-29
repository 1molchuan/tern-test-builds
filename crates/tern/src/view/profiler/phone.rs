//! The profiler on the phone (`styles/profiler-phone.css`): a full-width
//! flame graph pushed over the process monitor it came from.
//!
//! A page header names it (`Profile · tern`, the pid and samples under) with
//! Fit 100% (the pinch's twin) and ⋯ (top down or bottom up, idle samples,
//! profile again); the thread chip and the search sit under it. A tap on a
//! box outlines it ([`tap`], a selection haptic) and pins the frame readout
//! at the foot: the full, untruncated symbol, its share and samples, its
//! thread or binary, Zoom Subtree and Copy Symbol; the readout cross-fades
//! from blur when the frame changes. With nothing picked a hint says how.
//! Back ([`crumbs`]) names where it came from: the process's page, or
//! Processes.

use stencil_i18n::tr;
use stencil_kit::{MenuItem, ToastLevel};
use stencil_tern_icons::Icon;
use stencil_ui::{Event, NodeId, Ui, ui};

use super::{ProfilerView, Show, functions, input};
use crate::{
	profiling::Label,
	session::{Pane, profiler::ProfileBlock},
	view::{
		Tern, menus,
		phone_nav::Crumb,
		touch::{self, Haptic},
	},
};

/// How much taller the graph's rows are on the phone, for a finger.
pub const ROWS: f32 = 1.3;

/// A profile block's phone parts.
pub struct Parts {
	/// The page header's title.
	title: NodeId,
	/// The line under it.
	sub:   NodeId,
	/// `.fl-ph-read`: the pinned frame's readout.
	read:  NodeId,
	/// Its full symbol.
	sym:   NodeId,
	/// Its share and samples.
	share: NodeId,
	/// Its thread or binary.
	from:  NodeId,
	/// The hint while nothing is picked.
	hint:  NodeId,
	/// The node the readout shows.
	shown: Option<u32>,
	/// Which of the two cross-fades ran last.
	flip:  bool,
}

/// Mounts block `id`'s page header over `root`'s first child and the
/// readout at its foot (both hidden off the phone by CSS).
pub fn mount(ui: &mut Ui<Tern>, root: NodeId, id: u64) -> Parts {
	let first = ui.children(root).first().copied();
	let h = ui!(ui, root =>
		<div class="fl-ph">
			<span class="fl-ph-sp"/>
			<div class="fl-ph-t">
				<span ref=title class="fl-ph-n"/>
				<span ref=sub class="fl-ph-s"/>
			</div>
			<button class="fl-ph-fit tp-press tp-btn" type="button" data-key="fit"
				on:click={move |app: &mut Tern, _| fit(app, id)}>{tr!("widgets.profiler_phone.fit_100")}</button>
			<button class="fl-ph-more tp-press tp-btn" type="button" aria-label={tr!("widgets.profiler_phone.more")}
				on:click={move |app: &mut Tern, ev| more(app, id, ev.current)}><i:more/></button>
		</div>
	);
	ui.insert_before(root, h.root, first);
	let r = ui!(ui, root =>
		<div class="fl-ph-foot">
			<div ref=hint class="fl-ph-hint">{tr!("widgets.profiler_phone.pinch_to_zoom_tap_any_bar_to_inspect")}</div>
			<div ref=read class="fl-ph-read" role="status" aria-live="polite" hidden>
				<div ref=sym class="fl-ph-sym"/>
				<div class="fl-ph-meta">
					<span ref=share class="fl-ph-share"/>
					<span ref=from class="fl-ph-from"/>
				</div>
				<div class="fl-ph-acts">
					<button class="fl-ph-btn tp-press tp-btn" type="button" data-key="zoom-subtree"
						on:click={move |app: &mut Tern, _| input::zoom_selected(app, id)}>
						<i:zoom-in/><span>{tr!("widgets.profiler_phone.zoom_subtree")}</span>
					</button>
					<button class="fl-ph-btn tp-press tp-btn" type="button" data-key="copy-symbol"
						on:click={move |app: &mut Tern, _| copy(app, id)}>
						<i:copy/><span>{tr!("widgets.profiler_phone.copy_symbol")}</span>
					</button>
				</div>
			</div>
		</div>
	);
	Parts {
		title: h.title,
		sub:   h.sub,
		read:  r.read,
		sym:   r.sym,
		share: r.share,
		from:  r.from,
		hint:  r.hint,
		shown: None,
		flip:  false,
	}
}

/// The header's title and line for `block`.
pub fn head(ui: &mut Ui<Tern>, view: &ProfilerView, block: &ProfileBlock) {
	ui.set_text(
		view.phone.title,
		&tr!("widgets.profiler_phone.profile", value = stencil_i18n::Arg::display(&block.process),),
	);
	let mut sub = Vec::new();
	if block.pid != 0 {
		sub.push(tr!("widgets.profiler_phone.pid", value = stencil_i18n::Arg::display(&block.pid)));
	}
	if view.show == Show::Ready {
		let whole = view.whole();
		sub.push(tr!("widgets.profiler_phone.samples", whole = stencil_i18n::Arg::display(&whole)));
	}
	ui.set_text(view.phone.sub, &sub.join(" · "));
}

/// The readout for `selected` (none: the hint), cross-fading on a change.
pub fn read(ui: &mut Ui<Tern>, view: &mut ProfilerView, selected: Option<u32>) {
	if view.phone.shown == selected {
		return;
	}
	view.phone.shown = selected;
	let picked = match (&view.profile, &view.tree, selected) {
		(Some(profile), Some(tree), Some(s)) => tree.nodes.get(s as usize).map(|node| {
			let whole = tree.nodes[0].total;
			let from = match node.label {
				Label::Frame(f) => profile.module(f).unwrap_or("").to_owned(),
				Label::Thread(_) => String::from("thread"),
				Label::Root => String::new(),
			};
			let share = tr!(
				"widgets.profiler_phone.of_total",
				value1 = stencil_i18n::Arg::display(&(functions::share(node.total, whole))),
				value2 = stencil_i18n::Arg::display(
					&(functions::weight(node.total, profile.meta.time_weighted))
				),
			);
			(share, from)
		}),
		_ => None,
	};
	let name = view.label(selected.unwrap_or_default());
	let p = &mut view.phone;
	let Some((share, from)) = picked else {
		ui.set_attr(p.read, "hidden", true);
		ui.remove_attr(p.hint, "hidden");
		return;
	};
	ui.set_text(p.sym, &name);
	ui.set_text(p.share, &share);
	ui.set_text(p.from, &from);
	ui.remove_attr(p.read, "hidden");
	ui.set_attr(p.hint, "hidden", true);
	p.flip = !p.flip;
	ui.toggle_class(p.read, "swap-a", p.flip);
	ui.toggle_class(p.read, "swap-b", !p.flip);
}

/// A tap on the graph on the phone: outlines the box under it and pins its
/// readout (off the boxes: clears), with a selection tick.
pub fn tap(app: &mut Tern, id: u64, ev: &Event) {
	if !super::super::phone::on(app) {
		return;
	}
	let Some(view) = app.stage.profiler(id).filter(|v| v.show == Show::Ready) else {
		return;
	};
	let canvas = view.canvas;
	view.flame.borrow_mut().advance(app.ui.now);
	let r = app.ui.rect(canvas);
	let Some(view) = app.stage.profiler(id) else {
		return;
	};
	let hit = view.flame.borrow().hit(ev.x - r.x, ev.y - r.y);
	let was = view.flame.borrow().selected;
	input::select(app, id, hit);
	if hit.is_some() && hit != was {
		touch::haptic(app, Haptic::Selection);
	}
}

/// Fit 100%: the whole profile, as a pinch out all the way.
fn fit(app: &mut Tern, id: u64) {
	input::zoom(app, id, 0);
	touch::haptic(app, Haptic::Selection);
}

/// Copy Symbol: the picked frame's full name.
fn copy(app: &mut Tern, id: u64) {
	if super::copy(app, id) {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Success,
			&tr!("widgets.profiler_phone.copied_the_symbol"),
			"",
		);
	}
}

/// ⋯ (`anchor`): top down or bottom up, idle samples, profile again.
fn more(app: &mut Tern, id: u64, anchor: NodeId) {
	let Some(block) = app.session.pane(id).and_then(Pane::profile).cloned() else {
		return;
	};
	let check = |item: MenuItem<Tern>, on: bool| if on { item.lead(Icon::Check) } else { item };
	let mut items = vec![
		check(
			MenuItem::new(tr!("widgets.profiler_phone.top_down")).on_click(move |app: &mut Tern| {
				app.session.set_profile_inverted(id, false);
				app.render();
			}),
			!block.inverted,
		),
		check(
			MenuItem::new(tr!("widgets.profiler_phone.bottom_up")).on_click(move |app: &mut Tern| {
				app.session.set_profile_inverted(id, true);
				app.render();
			}),
			block.inverted,
		),
		MenuItem::separator(),
		check(
			MenuItem::new(tr!("widgets.profiler_phone.show_idle"))
				.on_click(move |app: &mut Tern| input::toggle_idle(app, id)),
			block.show_idle,
		),
	];
	if block.pid != 0 {
		items.push(MenuItem::separator());
		items.push(
			MenuItem::new(tr!("widgets.profiler_phone.profile_again"))
				.lead(Icon::Repeat)
				.on_click(move |app: &mut Tern| super::again(app, id)),
		);
	}
	menus::toggle_below(app, anchor, items);
}

/// The levels above profile block `id`: the process monitor it was
/// recorded from and, when one was pushed there, the process's page.
pub fn crumbs(app: &Tern, id: u64) -> Vec<Crumb> {
	let Some(&origin) = app.profiles.origins.get(&id) else {
		return Vec::new();
	};
	if app.session.pane(origin).and_then(Pane::procs).is_none() {
		return Vec::new();
	}
	let mut crumbs = super::super::procs::phone_crumbs(app, origin);
	let here = super::super::procs::phone_page(app, origin)
		.unwrap_or_else(|| String::from(crate::session::procs::TITLE));
	crumbs.push(Crumb { label: here });
	crumbs
}

/// Goes up `levels` from profile block `id`: it closes (a recording is
/// given up) and the process monitor it came from shows again, up as many
/// more levels as asked.
pub fn pop(app: &mut Tern, id: u64, levels: usize) {
	let Some(origin) = app.profiles.origins.remove(&id) else {
		return;
	};
	super::cancel(app, id);
	if app.session.pane(origin).is_none() {
		return;
	}
	app.session.focus(origin);
	if levels > 1 {
		super::super::procs::phone_pop(app, origin, levels - 1);
	}
	app.render();
}
