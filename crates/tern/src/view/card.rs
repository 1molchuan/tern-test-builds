//! Floating block cards: retained pane hosts and mounted cards share chrome and
//! hooks.

use stencil_i18n::tr;
use stencil_kit::{AttachedPopover, Kbd, Popover, PopoverDismiss};
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, NodeId, Tag, Ui, ui};

use super::Tern;

/// A mounted card and its host-provided header and content slots.
pub struct Card<H> {
	pub root:   NodeId,
	pub header: H,
	pub body:   NodeId,
	pub foot:   NodeId,
}

/// Classes for a mounted card's shell and content slots.
pub struct Skin<'a> {
	pub root: &'a [&'a str],
	pub body: &'a str,
	pub foot: &'a str,
}

/// Mounts a card shell around caller-provided header, body and footer slots.
pub fn mount<H>(
	ui: &mut Ui<Tern>,
	parent: NodeId,
	role: &str,
	label: &str,
	skin: Skin<'_>,
	header: impl FnOnce(&mut Ui<Tern>, NodeId) -> H,
) -> Card<H> {
	let root = ui.create(Tag::Div);
	ui.add_class(root, "tn-float-card");
	for &class in skin.root {
		ui.add_class(root, class);
	}
	ui.set_attr(root, "role", role.to_owned());
	ui.set_attr(root, "aria-label", label.to_owned());
	ui.append(parent, root);
	let header = header(ui, root);
	let body = ui.create(Tag::Div);
	ui.add_class(body, skin.body);
	ui.append(root, body);
	let foot = ui.create(Tag::Div);
	ui.add_class(foot, skin.foot);
	ui.append(root, foot);
	Card { root, header, body, foot }
}

/// Actions provided by a retained pane's host when it becomes a glimpse
/// (`beside`, `tab`) or is summoned (`later`, `visit`).
pub struct PaneActions {
	pub beside: fn(&mut Tern),
	pub tab:    fn(&mut Tern),
	pub later:  fn(&mut Tern),
	pub visit:  fn(&mut Tern),
}

/// Installs floating chrome in an existing pane, preserving its body and header
/// slots.
pub fn pane(ui: &mut Ui<Tern>, root: NodeId, actions: PaneActions) {
	ui.add_class(root, "tn-float-card");
	let Some(header) = ui
		.children(root)
		.iter()
		.copied()
		.find(|&n| ui.has_class(n, "tn-head"))
	else {
		return;
	};
	let first = ui
		.children(header)
		.iter()
		.copied()
		.find(|&n| ui.has_class(n, "tn-glyph"));
	let close = ui
		.children(header)
		.iter()
		.copied()
		.find(|&n| ui.has_class(n, "tn-close"));
	let grip = ui!(ui, header =>
		<span class="tn-gl-grip" aria-hidden="true"
			title={tr!("stage.card.drag_onto_a_block_a_tab_or")}><i:grip/></span>
	)
	.root;
	ui.insert_before(header, grip, first);
	let beside = actions.beside;
	let button = ui!(ui, header =>
		<button class="icon-btn tn-hb tn-gl" title={tr!("stage.card.keep_beside")} aria-label={tr!("stage.card.keep_beside")}
			on:pointerdown={|_app: &mut Tern, ev: &mut Event| ev.stop()}
			on:click={move |app: &mut Tern, _| beside(app)}><i:split/></button>
	)
	.root;
	ui.insert_before(header, button, close);
	let tab = actions.tab;
	let button = ui!(ui, header =>
		<button class="icon-btn tn-hb tn-gl" title={tr!("stage.card.keep_in_a_new_tab")} aria-label={tr!("stage.card.keep_in_a_new_tab")}
			on:pointerdown={|_app: &mut Tern, ev: &mut Event| ev.stop()}
			on:click={move |app: &mut Tern, _| tab(app)}><i:tabs-h/></button>
	)
	.root;
	ui.insert_before(header, button, close);
	let visit = actions.visit;
	let button = ui!(ui, header =>
		<button class="icon-btn tn-hb tn-sm" title={tr!("stage.card.go_to_its_tab")} aria-label={tr!("stage.card.go_to_its_tab")}
			on:pointerdown={|_app: &mut Tern, ev: &mut Event| ev.stop()}
			on:click={move |app: &mut Tern, _| visit(app)}><i:open/></button>
	)
	.root;
	ui.insert_before(header, button, close);
	let later = actions.later;
	let button = ui!(ui, header =>
		<button class="icon-btn tn-hb tn-sm" title={tr!("stage.card.answer_later")} aria-label={tr!("stage.card.answer_later")}
			on:pointerdown={|_app: &mut Tern, ev: &mut Event| ev.stop()}
			on:click={move |app: &mut Tern, _| later(app)}><i:bell/></button>
	)
	.root;
	ui.insert_before(header, button, close);
	ui!(ui, root =>
		<footer class="tn-gl-foot">{tr!("stage.card.click_outside_or_press")}<Kbd key="esc"/>{tr!("stage.card.to_close_drag_the_header_to_keep")}</footer>
	);
	ui!(ui, root =>
		<footer class="tn-sm-foot">{tr!("stage.card.answer_it_and_it_goes_back_or_press")}<Kbd key="esc"/>{tr!("stage.card.to_leave_it_in_the_inbox")}</footer>
	);
}

/// Pointer and gesture hooks supplied by a floating card's host.
pub struct Interactions {
	pub press:        fn(&mut Tern, u64, &mut Event),
	pub drag:         fn(&mut Tern, u64, &mut Event),
	pub release:      fn(&mut Tern, u64, &mut Event),
	pub cancel:       fn(&mut Tern, u64),
	pub double_click: fn(&mut Tern, u64, &mut Event),
	pub enter:        fn(&mut Tern, u64),
	pub leave:        fn(&mut Tern, u64),
	pub magnify:      fn(&mut Tern, u64, &mut Event),
}

/// Binds the shared card pointer lifecycle to host-owned drag and docking
/// behavior.
pub fn interactions(ui: &mut Ui<Tern>, root: NodeId, id: u64, hooks: Interactions) {
	let press = hooks.press;
	ui.on(root, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| press(app, id, ev));
	let drag = hooks.drag;
	ui.on(root, EventKind::PointerMove, move |app: &mut Tern, ev: &mut Event| drag(app, id, ev));
	let release = hooks.release;
	ui.on(root, EventKind::PointerUp, move |app: &mut Tern, ev: &mut Event| release(app, id, ev));
	let cancel = hooks.cancel;
	for kind in [EventKind::PointerCancel, EventKind::LostPointerCapture] {
		ui.on(root, kind, move |app: &mut Tern, _: &mut Event| cancel(app, id));
	}
	let double_click = hooks.double_click;
	ui.on(root, EventKind::DblClick, move |app: &mut Tern, ev: &mut Event| {
		double_click(app, id, ev);
	});
	let enter = hooks.enter;
	ui.on(root, EventKind::PointerEnter, move |app: &mut Tern, _: &mut Event| enter(app, id));
	let leave = hooks.leave;
	ui.on(root, EventKind::PointerLeave, move |app: &mut Tern, _: &mut Event| leave(app, id));
	let magnify = hooks.magnify;
	ui.on(root, EventKind::Magnify, move |app: &mut Tern, ev: &mut Event| magnify(app, id, ev));
}

/// Registers a card as a light-dismissable layer while the host retains its
/// node.
pub fn dismissible(
	ui: &mut Ui<Tern>,
	root: NodeId,
	invoker: Option<NodeId>,
	on_dismiss: impl Fn(&mut Tern) + 'static,
	on_escape: impl Fn(&mut Tern) + 'static,
) -> AttachedPopover {
	Popover::new()
		.dismiss(PopoverDismiss::Light { invoker })
		.on_close(on_escape)
		.attach_with_light(ui, root, Some(std::rc::Rc::new(on_dismiss)))
}
