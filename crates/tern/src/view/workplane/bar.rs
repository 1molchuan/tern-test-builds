//! The dispatcher: a glass prompt bar that starts an agent at a place on a
//! Workplane's plane.
//!
//! A double-click on the plane (or `N`) opens it there; Return dispatches
//! the prompt as a new sheet at that place ([`dispatch`]), the bar
//! condensing onto the sheet's head while the camera flies to it. Escape
//! or input outside it closes it. Its material and arrival are CSS
//! (`.tn-wp-bar`, workplane.css).

use stencil_i18n::tr;
use stencil_kit::{
	Composer, KeyHandled, ToastLevel,
	motion::{Frame, frames, plane::Cam, spring_animate, timing},
};
use stencil_math::Vec2;
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, InlineStyle, Key, NodeId, Ui,
	anim::Fill,
	css::{Length, Position, Property, TimingFunction, Value as Css},
	ui,
};

use super::Tern;
use crate::session::Toast;

/// The bar's height (`.tn-wp-bar`).
const H: f32 = 58.0;
/// Its width, where the surface has the room.
const W: f32 = 600.0;
/// The margin it keeps to the surface's edges.
const EDGE: f32 = 20.0;
/// How long it takes to fade once dismissed (ms; `tn-wp-dismiss`).
const DISMISS_MS: f64 = 140.0;
/// How long it takes to condense onto its sheet and go (ms).
const CONDENSE_MS: f64 = 880.0;
/// Where a sheet's head line starts from its corner (plane px): the bar's
/// text lands there.
const HEAD: Vec2 = Vec2::new(14.0, 15.0);
/// The size of the text it lands on, to the bar's own (13px to 17px).
const HEAD_TEXT: f32 = 13.0 / 17.0;

/// The open dispatcher.
#[derive(Clone, Copy, Debug)]
pub(super) struct Open {
	/// `.tn-wp-bar`.
	node:  NodeId,
	/// Its prompt field.
	input: NodeId,
	/// The plane point it was opened at: the new sheet's place.
	at:    Vec2,
}

/// Opens Workplane `id`'s dispatcher centered on surface point `at` (px
/// from its corner; kept inside the surface), holding `preset`, and gives
/// it the keys. One already open is replaced at once.
pub(super) fn open(app: &mut Tern, id: u64, at: Vec2, preset: &str) {
	close(app, id, true);
	let sheets = super::tab_of(app, id).is_some_and(|tab| !tab.sheets.is_empty());
	let Some(view) = app.stage.workplane_mut(id) else {
		return;
	};
	let ui = &mut app.ui;
	let w = W.min(view.v.w - 2.0 * EDGE).round();
	// The far edge gives way to the near one on a surface too small.
	let inside = |v: f32, len: f32, room: f32| v.min(room - len - EDGE).max(EDGE);
	let left = inside(at.x - w / 2.0, w, view.v.w) + view.origin.x;
	let top = inside(at.y - H / 2.0, H, view.v.h) + view.origin.y;
	let bar = mount(ui, view.over, id, preset, sheets);
	ui.set_style(
		bar.node,
		InlineStyle::new()
			.with(Property::Left, Length::Px(left.round()))
			.with(Property::Top, Length::Px(top.round()))
			.with(Property::Width, Length::Px(w)),
	);
	ui.focus(bar.input);
	let node = bar.node;
	ui.light_dismiss(node, None, move |app: &mut Tern| {
		let open = app.stage.workplane(id).and_then(|v| v.bar);
		if open.is_some_and(|open| open.node == node) {
			close(app, id, false);
		}
	});
	view.bar = Some(Open { at: view.to_plane(at), ..bar });
	super::hint(app, id);
}

/// Mounts the bar in `over`: the glass, its prompt field, the orb before
/// it (and the "new agent" chip once `sheets` lie on the plane) and the
/// send button after it.
fn mount(ui: &mut Ui<Tern>, over: NodeId, id: u64, preset: &str, sheets: bool) -> Open {
	let r = ui!(ui, over =>
		<div class="tn-wp-bar refract"
			on:pointermove={|app: &mut Tern, ev: &mut Event| glint(app, ev)}
			on:pointerdown={|_: &mut Tern, ev: &mut Event| ev.stop()}
			on:dblclick={|_: &mut Tern, ev: &mut Event| ev.stop()}>
			<div class="tn-wp-wash" aria-hidden="true"/>
			<div class="tn-wp-spec" aria-hidden="true"/>
		</div>
	);
	let handle = Composer::<Tern>::default()
		.value(preset)
		.label(tr!("stage.workplane.prompt"))
		.placeholder(tr!("stage.workplane.prompt_placeholder"))
		.spellcheck(false)
		.on_input(move |app: &mut Tern, text| typed(app, id, text))
		.on_submit(move |app: &mut Tern, _| submit(app, id))
		.on_key(move |app: &mut Tern, ev| {
			if ev.key == Some(Key::Escape) {
				close(app, id, false);
				KeyHandled::Handled
			} else {
				KeyHandled::Continue
			}
		})
		.mount(ui, r.root);
	ui!(ui, handle.area.prefix => <i class="tn-wp-orb" aria-hidden="true"></i>);
	if sheets {
		ui!(ui, handle.area.prefix =>
			<span class="tn-wp-to">{tr!("stage.workplane.new_agent")}</span>
		);
	}
	ui!(ui, handle.area.suffix =>
		<button class="tn-wp-send" aria-label={tr!("stage.workplane.dispatch")}
			title={tr!("stage.workplane.dispatch_hint")}
			on:click={move |app: &mut Tern, _| submit(app, id)}><i:send/></button>
	);
	ui.add_class(handle.area.root, "row");
	ui.toggle_class(r.root, "empty", preset.is_empty());
	Open { node: r.root, input: handle.area.input, at: Vec2::ZERO }
}

/// Moves the bar's highlight under the pointer (`--mx`).
fn glint(app: &mut Tern, ev: &Event) {
	let r = app.ui.rect_now(ev.current);
	if r.w > 0.0 {
		let at = ((ev.x - r.x) / r.w * 1000.0).round() / 10.0;
		app.ui.style(ev.current).var("--mx", Length::Percent(at));
	}
}

/// The prompt changed: the send button follows whether there is one, and
/// a complaint about an empty prompt goes.
fn typed(app: &mut Tern, id: u64, text: &str) {
	let Some(bar) = app.stage.workplane(id).and_then(|v| v.bar) else {
		return;
	};
	app.ui.toggle_class(bar.node, "empty", text.is_empty());
	if app.ui.attr(bar.input, "aria-invalid").is_some() {
		app.ui.remove_attr(bar.input, "aria-invalid");
		app.ui
			.set_attr(bar.input, "placeholder", tr!("stage.workplane.prompt_placeholder"));
	}
}

/// Dismisses Workplane `id`'s dispatcher with a brief fade, or at once.
pub(super) fn close(app: &mut Tern, id: u64, instant: bool) {
	let Some(bar) = app.stage.workplane_mut(id).and_then(|v| v.bar.take()) else {
		return;
	};
	let node = bar.node;
	if instant {
		app.ui.remove(node);
		return;
	}
	app.ui.add_class(node, "closing");
	app.ui.after(DISMISS_MS, move |app: &mut Tern| {
		if app.ui.contains(node) {
			app.ui.remove(node);
		}
	});
	super::hint(app, id);
	hand_keys_back(app, bar.input);
}

/// Gives the keys the bar's field `input` holds back to the focused block.
fn hand_keys_back(app: &mut Tern, input: NodeId) {
	if app.ui.focused() == Some(input) {
		app.ui.blur();
	}
	crate::view::stage::focus_grid(app);
}

/// Dispatches the prompt in Workplane `id`'s dispatcher: an agent starts
/// as a new sheet where the bar was opened, and the bar condenses onto it.
/// An empty prompt, or an agent that cannot start, is said in the field.
fn submit(app: &mut Tern, id: u64) {
	let Some(bar) = app.stage.workplane(id).and_then(|v| v.bar) else {
		return;
	};
	let text = app.ui.input_value(bar.input).trim().to_owned();
	if text.is_empty() {
		// Said in the field itself, which keeps the keys.
		app.ui.set_attr(bar.input, "aria-invalid", "true");
		app.ui
			.set_attr(bar.input, "placeholder", tr!("stage.workplane.prompt_missing"));
		app.ui.focus(bar.input);
		return;
	}
	match dispatch(app, id, bar.at, &text) {
		Ok(pane) => {
			if let Some(view) = app.stage.workplane_mut(id) {
				view.bar = None;
			}
			condense(app, id, bar, pane);
		},
		// The prompt stays for another try.
		Err(why) => app.session.out.toast(Toast {
			level: ToastLevel::Error,
			text:  tr!("stage.workplane.cannot_dispatch").into_owned(),
			sub:   why,
			pane:  Some(id),
		}),
	}
}

/// Dispatches an agent on `prompt` from Workplane `id`: a new sheet at the
/// free place nearest plane point `at`, which takes the focus and which
/// the camera flies to ([`super::sync`]). Its pane.
///
/// # Errors
/// A blank prompt or agent command.
pub(super) fn dispatch(app: &mut Tern, id: u64, at: Vec2, prompt: &str) -> Result<u64, String> {
	let pane = crate::plugins::ops::agents::dispatch(app, id, at, prompt.to_owned())?;
	if let Some(view) = app.stage.workplane_mut(id) {
		view.used = true;
	}
	app.render();
	Ok(pane)
}

/// The bar condenses onto the head of the sheet `pane` it started while
/// the camera flies there: it springs to where the sheet's head line shows
/// once the camera arrives, shrinking to that line's size, and fades. The
/// keys go to the sheet.
fn condense(app: &mut Tern, id: u64, bar: Open, pane: u64) {
	let Open { node, input, .. } = bar;
	let corner = super::tab_of(app, id)
		.and_then(|tab| tab.sheet(pane))
		.map(|sheet| sheet.frame().origin());
	let stage = app.ui.rect_now(app.stage.root());
	let Some((view, corner)) = app.stage.workplane(id).zip(corner) else {
		app.ui.remove(node);
		return;
	};
	// Where the head line shows once the camera has arrived.
	let to: Cam = view.heading();
	let land = view.stage_point(&to, corner) + HEAD * to.k;
	let ui = &mut app.ui;
	ui.add_class(node, "submitted");
	ui.set_attr(input, "readonly", true);
	let (bar_at, text_at) = (ui.rect_now(node), ui.rect_now(input));
	let by =
		Vec2::new(land.x - (text_at.x - stage.x), land.y - (text_at.y - stage.y + text_at.h / 2.0));
	let shrink = to.k * HEAD_TEXT;
	ui.style(node).set(
		Property::TransformOrigin,
		Css::Position(Position { x: Length::Px(text_at.x - bar_at.x), y: Length::Percent(50.0) }),
	);
	spring_animate(ui, node, 110.0, 17.0, Fill::Forwards, move |x, _, _| {
		let (x, s) = (x as f32, 1.0 + (shrink - 1.0) * (x as f32).clamp(0.0, 1.1));
		Frame::new().set(
			Property::Transform,
			format!("translate({:.2}px,{:.2}px) scale({s:.4})", by.x * x, by.y * x),
		)
	});
	ui.animate(
		node,
		frames([
			Frame::new().set(Property::Opacity, "1"),
			Frame::new().at(0.5).set(Property::Opacity, "1"),
			Frame::new().set(Property::Opacity, "0"),
		]),
		timing(820.0, TimingFunction::CubicBezier(0.4, 0.0, 0.8, 0.6), Fill::Forwards),
	);
	ui.after(CONDENSE_MS, move |app: &mut Tern| {
		if app.ui.contains(node) {
			app.ui.remove(node);
		}
	});
	hand_keys_back(app, input);
}
