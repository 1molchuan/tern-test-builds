//! The glass HUD (palette: Change opacity…, Change blur…), which sets the
//! window glass's [`Knob`]s live.
//!
//! A glass card at the top of the window, in the manner of macOS's
//! brightness HUD, with one slider each for the opacity
//! ([`Settings::opacity`]) and the blur ([`Settings::blur`]).
//!
//! ←/→ step the focused slider (5 % or 4 pt, ⌥ by 1), Home/End go to its
//! ends and ↑/↓ move between the sliders; a press on a track sets it and a
//! drag follows the pointer. Each change shows at once and is saved (a drag
//! when it ends); Esc, ↵ or a press outside the HUD dismisses it.
//!
//! Liquid Glass blurs through the system vibrancy, which has no radius, so
//! a blur change there switches the material to [`Material::Clear`], whose
//! window-server blur takes it.

use stencil_i18n::tr;
use stencil_kit::{Popover, PopoverDismiss, PopoverFocus, PopoverHandle};
use stencil_ui::{
	Event, InlineStyle, Key, NodeId, PointerButton,
	css::{Length, Property as P},
	ui,
};

use super::{Tern, palette, picker, stage};
use crate::settings::{DEFAULT_BLUR, FIXED_BLUR, MAX_BLUR, Material, Settings};

/// Tick marks under each bar: every tenth of its range.
const TICKS: usize = 11;

/// A glass setting the HUD slides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Knob {
	/// [`Settings::opacity`], 0–100 %.
	Opacity,
	/// [`Settings::blur`], 0–[`MAX_BLUR`] pt; off/on ([`DEFAULT_BLUR`]) where
	/// [`FIXED_BLUR`].
	Blur,
}

impl Knob {
	/// The sliders, top to bottom.
	const ALL: [Self; 2] = [Self::Opacity, Self::Blur];

	fn label(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::Opacity => tr!("stage.glass.opacity"),
			Self::Blur => tr!("stage.glass.blur"),
		}
	}

	/// The largest value.
	const fn max(self) -> u8 {
		match self {
			Self::Opacity => 100,
			Self::Blur if FIXED_BLUR => DEFAULT_BLUR,
			Self::Blur => MAX_BLUR,
		}
	}

	/// Whether the slider only has its two ends (on/off).
	const fn binary(self) -> bool {
		matches!(self, Self::Blur) && FIXED_BLUR
	}

	/// A keyboard step (⌥ steps by 1).
	fn step(self) -> i16 {
		match self {
			Self::Opacity => 5,
			Self::Blur if FIXED_BLUR => i16::from(DEFAULT_BLUR),
			Self::Blur => 4,
		}
	}

	/// The setting's value.
	const fn get(self, s: &Settings) -> u8 {
		match self {
			Self::Opacity => s.opacity,
			Self::Blur if FIXED_BLUR && s.blur > 0 => DEFAULT_BLUR,
			Self::Blur => s.blur,
		}
	}

	/// The value as the HUD reads it: `60%`, `64 pt`, `Off`.
	fn text(self, v: u8) -> String {
		match self {
			Self::Opacity => format!("{v}%"),
			Self::Blur if v == 0 => tr!("stage.glass.off").into_owned(),
			Self::Blur if FIXED_BLUR => tr!("stage.glass.on").into_owned(),
			Self::Blur => format!("{v} pt"),
		}
	}

	/// The knob's slider in [`Hud::sliders`].
	const fn index(self) -> usize {
		self as usize
	}
}

/// The mounted HUD and its state.
#[derive(Default)]
pub struct Hud {
	/// `#glass`, the click-away layer; `[hidden]` while closed.
	root:     NodeId,
	/// The head's chip naming the material.
	material: NodeId,
	/// The note under the blur slider while Liquid Glass would hand it to
	/// Clear.
	note:     NodeId,
	/// One per knob, in [`Knob::ALL`] order.
	sliders:  [Slider; 2],
	/// The slider the keys go to (`.on`).
	focus:    Option<Knob>,
	/// Showing.
	open:     bool,
	/// A press on a track is being dragged.
	dragging: bool,
	/// The registered overlay.
	layer:    Option<PopoverHandle>,
}

/// One knob's slider.
#[derive(Clone, Copy, Default)]
struct Slider {
	/// `.tn-op-knob`: `.on` while focused, `.off` while the material
	/// ignores the knob.
	root:  NodeId,
	/// The slider (bar and ticks): focus, keys and the pointer.
	track: NodeId,
	/// The bar the value is measured along.
	bar:   NodeId,
	/// The bar's filled part.
	fill:  NodeId,
	/// The label's value (`60%`).
	value: NodeId,
}

/// Initializes the HUD, which is mounted when opened.
pub fn mount(app: &mut Tern) {
	app.glass = Hud::default();
}

/// Mounts the HUD in a registered overlay.
fn build(app: &mut Tern) {
	let ui = &mut app.ui;
	let layer = Popover::new()
		.dismiss(PopoverDismiss::Modal)
		.focus(PopoverFocus::Restore)
		.role("dialog", tr!("stage.glass.glass"))
		.on_close(close)
		.open(ui);
	let root = layer.root;
	ui.add_class(root, "tn-op");
	if let Some(backdrop) = ui.parent(root) {
		ui.set_attr(backdrop, "id", "glass");
		ui.add_class(backdrop, "tn-op-layer");
	}
	let r = ui!(ui, root =>
		<div class="tn-op-head">
			<span class="tn-op-t">{tr!("stage.glass.glass")}</span>
			<span ref=material class="tn-op-chip"/>
		</div>
	);
	let mut sliders = [Slider::default(); 2];
	for knob in Knob::ALL {
		let label = knob.label();
		let s = ui!(ui, root =>
			<div class="tn-op-knob" class:blur={knob == Knob::Blur}>
				<div class="tn-op-label"><span class="nm">{&*label}</span><span ref=value class="v"/></div>
				<div class="tn-op-row">
					<i class="tn-op-end lo" aria-hidden="true"/>
					<div ref=track class="tn-op-track" role="slider" tabindex="0" aria-label={label}
						aria-valuemin="0" aria-valuemax={knob.max().to_string()}
						on:keydown={move |app: &mut Tern, ev: &mut Event| keydown(app, ev, knob)}
						on:pointerdown={move |app: &mut Tern, ev: &mut Event| press(app, ev, knob)}
						on:pointermove={move |app: &mut Tern, ev: &mut Event| drag(app, ev, knob)}
						on:pointerup={release}>
						<div ref=bar class="tn-op-bar"><div ref=fill class="tn-op-fill"/></div>
						<div ref=ticks class="tn-op-ticks" aria-hidden="true"/>
					</div>
					<i class="tn-op-end hi" aria-hidden="true"/>
				</div>
			</div>
		);
		for _ in 0..TICKS {
			ui!(ui, s.ticks => <i/>);
		}
		sliders[knob.index()] =
			Slider { root: s.root, track: s.track, bar: s.bar, fill: s.fill, value: s.value };
	}
	let note = ui!(ui, root =>
		<div class="tn-op-note">{tr!("stage.glass.liquid_glass_blurs_on_its_own_moving")}</div>
	)
	.root;
	stencil_kit::focus::contain(ui, root);
	app.glass =
		Hud { root, material: r.material, note, sliders, layer: Some(layer), ..Hud::default() };
}

/// Whether the HUD shows.
pub const fn is_open(app: &Tern) -> bool {
	app.glass.open
}

/// Shows the HUD on the current settings, `knob`'s slider focused.
pub fn open(app: &mut Tern, knob: Knob) {
	super::menus::close(app);
	palette::close(app);
	if !app.glass.open {
		build(app);
		app.glass.open = true;
	}
	show(app);
	focus(app, knob);
}

/// Hides the HUD and gives the focus back to the terminal.
pub fn close(app: &mut Tern) {
	if !app.glass.open {
		return;
	}
	app.glass.open = false;
	app.glass.dragging = false;
	if let Some(layer) = app.glass.layer.take() {
		layer.close(&mut app.ui);
	}
	app.render();
	let focused = app.ui.focused();
	stage::return_focus(app, focused);
}

/// Moves the keys to `knob`'s slider.
fn focus(app: &mut Tern, knob: Knob) {
	let h = &mut app.glass;
	if h.focus != Some(knob) {
		h.focus = Some(knob);
		for k in Knob::ALL {
			app.ui
				.toggle_class(h.sliders[k.index()].root, "on", k == knob);
		}
	}
	app.ui.focus(h.sliders[knob.index()].track);
}

/// Draws the settings: the material chip, each bar's fill and value, and
/// which sliders the material ignores.
fn show(app: &mut Tern) {
	let s = &app.session.settings;
	let m = s.material;
	let chip = match m {
		Material::Glass => tr!("stage.glass.liquid_glass"),
		Material::Clear => tr!("stage.glass.clear"),
		Material::Solid => tr!("stage.glass.solid"),
	};
	let h = &app.glass;
	let ui = &mut app.ui;
	ui.set_text(h.material, &chip);
	ui.set_attr(h.note, "hidden", m != Material::Glass);
	for knob in Knob::ALL {
		let v = knob.get(s);
		let text = knob.text(v);
		let slider = h.sliders[knob.index()];
		let off = m == Material::Solid || (knob == Knob::Blur && m == Material::Glass);
		let pct = u32::from(v) * 100 / u32::from(knob.max());
		#[expect(clippy::cast_precision_loss, reason = "a percentage ≤ 100")]
		let pct = Length::Percent(pct as f32);
		ui.set_style(slider.fill, InlineStyle::new().with(P::Width, pct));
		ui.set_text(slider.value, &text);
		ui.toggle_class(slider.root, "off", off);
		ui.set_attr(slider.track, "aria-valuenow", v.to_string());
		ui.set_attr(slider.track, "aria-valuetext", format!("{text}, {chip}"));
	}
}

/// Sets `knob` to `v` on the window (unsaved); a blur change on Liquid Glass
/// switches the material to Clear.
fn preview(app: &mut Tern, knob: Knob, v: u8) {
	let s = &mut app.session.settings;
	let v = v.min(knob.max());
	let to_clear = knob == Knob::Blur && s.material == Material::Glass;
	if knob.get(s) == v && !to_clear {
		return;
	}
	match knob {
		Knob::Opacity => s.opacity = v,
		Knob::Blur => s.blur = v,
	}
	if to_clear {
		s.material = Material::Clear;
	}
	app.session.settings_changed();
	if to_clear {
		app.render();
	} else {
		picker::sync_style(app);
	}
	show(app);
}

/// Saves the settings and re-renders.
fn commit(app: &mut Tern) {
	app.session.save_settings();
	app.render();
}

/// ←/→ and Home/End set `knob`, ↑/↓ (Tab, ⇧Tab) move to the other slider,
/// Esc and ↵ dismiss.
fn keydown(app: &mut Tern, ev: &mut Event, knob: Knob) {
	let Some(key) = ev.key.clone() else {
		return;
	};
	if ev.mods.primary || ev.mods.secondary {
		return;
	}
	let step = if ev.mods.alt && !knob.binary() {
		1
	} else {
		knob.step()
	};
	let now = i16::from(knob.get(&app.session.settings));
	let max = i16::from(knob.max());
	let to = match key {
		Key::Left => now - step,
		Key::Right => now + step,
		Key::Home => 0,
		Key::End => max,
		Key::Up => {
			focus(app, Knob::Opacity);
			ev.prevent();
			ev.stop();
			return;
		},
		Key::Down => {
			focus(app, Knob::Blur);
			ev.prevent();
			ev.stop();
			return;
		},
		Key::Tab if !ev.mods.alt => {
			let other = if knob == Knob::Opacity {
				Knob::Blur
			} else {
				Knob::Opacity
			};
			focus(app, other);
			ev.prevent();
			ev.stop();
			return;
		},
		Key::Enter => {
			close(app);
			ev.prevent();
			ev.stop();
			return;
		},
		_ => return,
	};
	preview(app, knob, u8::try_from(to.clamp(0, max)).unwrap_or(u8::MAX));
	commit(app);
	ev.prevent();
	ev.stop();
}

/// A press on `knob`'s track: the value under the pointer, and a drag
/// begins.
fn press(app: &mut Tern, ev: &mut Event, knob: Knob) {
	if ev.button != PointerButton::Primary {
		return;
	}
	ev.prevent();
	ev.stop();
	app.ui.set_pointer_capture(ev.current);
	focus(app, knob);
	app.ui.add_class(app.glass.root, "dragging");
	app.glass.dragging = true;
	let v = at(app, knob, ev.x);
	preview(app, knob, v);
}

/// Follows a drag on `knob`'s track.
fn drag(app: &mut Tern, ev: &Event, knob: Knob) {
	if app.glass.dragging {
		let v = at(app, knob, ev.x);
		preview(app, knob, v);
	}
}

/// Ends a drag and keeps its value.
fn release(app: &mut Tern, _ev: &mut Event) {
	if std::mem::take(&mut app.glass.dragging) {
		app.ui.remove_class(app.glass.root, "dragging");
		commit(app);
	}
}

/// `knob`'s value at window x `x` along its bar.
#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped to 0..=max")]
fn at(app: &mut Tern, knob: Knob, x: f32) -> u8 {
	let r = app.ui.rect(app.glass.sliders[knob.index()].bar);
	let t = ((x - r.x) / r.w.max(1.0)).clamp(0.0, 1.0);
	let t = if knob.binary() { t.round() } else { t };
	(t * f32::from(knob.max())).round() as u8
}
