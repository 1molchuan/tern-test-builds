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
use stencil_kit::{
	Popover, PopoverDismiss, PopoverFocus, PopoverHandle, Slider, SliderAction, SliderHandle,
};
use stencil_ui::{Document, Event, EventKind, Key, NodeId, PointerButton, RetainedComponent, ui};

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

	/// Kit steps are one unit apart, except for a platform's off/on blur.
	fn step_value(self, step: usize) -> u8 {
		if self.binary() && step != 0 {
			DEFAULT_BLUR
		} else {
			u8::try_from(step).expect("glass slider step")
		}
	}
}

/// The overlay owns focus restoration and the lifetime of both controls.
#[derive(Default)]
pub struct Hud {
	layer: Option<PopoverHandle>,
}

/// The HUD supplies its own skin and keyboard increments. The kit owns
/// pointer capture, stepping on the bar, and ending or cancelling a drag.
struct GlassSlider;

struct Slide<'a> {
	knob:  Knob,
	value: u8,
	chip:  &'a str,
	focus: bool,
}

impl Slide<'_> {
	fn step(&self) -> usize {
		if self.knob.binary() {
			usize::from(self.value != 0)
		} else {
			usize::from(self.value)
		}
	}

	fn apply(&self, doc: &mut Document, handle: SliderHandle) {
		handle.set_value(doc, self.step());
		let text = self.knob.text(self.value);
		doc.set_attr(handle.track, "aria-valuetext", format!("{text}, {}", self.chip));
		if self.focus {
			doc.focus(handle.track);
		}
	}
}

impl RetainedComponent for GlassSlider {
	type Action = SliderAction;
	type Props<'a> = Slide<'a>;
	type State = SliderHandle;

	fn mount(doc: &mut Document, parent: NodeId, props: Slide<'_>) -> (NodeId, SliderHandle) {
		let knob = props.knob;
		let max = if knob.binary() {
			1
		} else {
			usize::from(knob.max())
		};
		let steps = (0..=max).map(|i| knob.text(knob.step_value(i))).collect();
		let mut slider: Slider = Slider::new(knob.label(), steps).value(props.step());
		if knob.binary() {
			slider = slider.values(vec!["0".to_owned(), DEFAULT_BLUR.to_string()]);
		}
		let handle = slider.render(doc, parent);
		doc.on_capture(handle.root, EventKind::KeyDown, move |doc, ev| keydown(doc, ev, knob));
		if knob == Knob::Blur {
			// A press on the existing step emits no Input, but still takes
			// blur away from Liquid Glass immediately, before the lift.
			doc.on_capture(handle.root, EventKind::PointerDown, move |doc, ev| {
				if ev.button == PointerButton::Primary {
					super::defer(doc, move |app| {
						if app.session.settings.material == Material::Glass {
							let value = knob.step_value(handle.value(&app.ui));
							preview(app, knob, value);
						}
					});
				}
			});
		}
		props.apply(doc, handle);
		(handle.root, handle)
	}

	fn patch(doc: &mut Document, _: NodeId, handle: &mut SliderHandle, props: Slide<'_>) {
		props.apply(doc, *handle);
	}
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
		.open_window_with(ui, |doc| super::defer(doc, close));
	let root = layer.root;
	if let Some(backdrop) = ui.parent(root) {
		ui.set_attr(backdrop, "id", "glass");
		ui.add_class(backdrop, "tn-op-layer");
	}
	ui.set_focus_boundary(root, true);
	app.glass.layer = Some(layer);
}

/// Whether the HUD shows.
pub const fn is_open(app: &Tern) -> bool {
	app.glass.layer.is_some()
}

/// Shows the HUD on the current settings, `knob`'s slider focused.
pub fn open(app: &mut Tern, knob: Knob) {
	super::menus::close(app);
	palette::close(app);
	if !is_open(app) {
		build(app);
	}
	show(app, Some(knob));
}

/// Hides the HUD and gives the focus back to the terminal.
pub fn close(app: &mut Tern) {
	let Some(layer) = app.glass.layer.take() else {
		return;
	};
	layer.close(&mut app.ui);
	app.render();
	let focused = app.ui.focused();
	stage::return_focus(app, focused);
}

/// Patch both controls in place, moving focus only on a navigation request.
fn show(app: &mut Tern, focus: Option<Knob>) {
	let Some(layer) = app.glass.layer else {
		return;
	};
	let s = &app.session.settings;
	let m = s.material;
	let chip = match m {
		Material::Glass => tr!("stage.glass.liquid_glass"),
		Material::Clear => tr!("stage.glass.clear"),
		Material::Solid => tr!("stage.glass.solid"),
	};
	let ui = &mut app.ui;
	ui!(patch ui, layer.root =>
		<div class:tn-op={true}>
			<div class="tn-op-head">
				<span class="tn-op-t">{tr!("stage.glass.glass")}</span>
				<span class="tn-op-chip">{&*chip}</span>
			</div>
			for knob in Knob::ALL, key = knob as u8 {
				<div class="tn-op-knob" class:blur={knob == Knob::Blur}
					class:off={m == Material::Solid || (knob == Knob::Blur && m == Material::Glass)}>
					<div class="tn-op-label">
						<span class="nm">{knob.label()}</span>
						<span class="v">{knob.text(knob.get(s))}</span>
					</div>
					<div class="tn-op-row">
						<i class="tn-op-end lo" aria-hidden="true"/>
						<div class="tn-op-track">
							<GlassSlider props={Slide { knob, value: knob.get(s), chip: &chip, focus: focus == Some(knob) }}
								on:action={move |doc, _, action: &SliderAction| {
									let action = *action;
									super::defer(doc, move |app| {
										match action {
											SliderAction::Input(i) => preview(app, knob, knob.step_value(i)),
											SliderAction::Commit(_) => commit(app),
										}
									});
									true
								}}/>
							<div class="tn-op-ticks" aria-hidden="true" memo={TICKS}>
								for i in 0..TICKS, key = i {
									<i/>
								}
							</div>
						</div>
						<i class="tn-op-end hi" aria-hidden="true"/>
					</div>
				</div>
			}
			<div class="tn-op-note" hidden={(m != Material::Glass).then_some(true)}>
				{tr!("stage.glass.liquid_glass_blurs_on_its_own_moving")}
			</div>
		</div>
	);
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
	show(app, None);
}

/// Saves the settings and re-renders.
fn commit(app: &mut Tern) {
	app.session.save_settings();
	app.render();
}

/// ←/→ and Home/End set `knob`, ↑/↓ (Tab, ⇧Tab) move to the other slider,
/// Esc and ↵ dismiss.
fn keydown(doc: &mut Document, ev: &mut Event, knob: Knob) {
	let Some(key) = ev.key else {
		return;
	};
	if ev.mods.primary || ev.mods.secondary {
		return;
	}
	if !matches!(
		key,
		Key::Left | Key::Right | Key::Home | Key::End | Key::Up | Key::Down | Key::Enter
	) && !(key == Key::Tab && !ev.mods.alt)
	{
		return;
	}
	ev.prevent();
	ev.stop();
	let alt = ev.mods.alt;
	super::defer(doc, move |app| key_step(app, knob, key, alt));
}

fn key_step(app: &mut Tern, knob: Knob, key: Key, alt: bool) {
	let step = if alt && !knob.binary() {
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
			show(app, Some(Knob::Opacity));
			return;
		},
		Key::Down => {
			show(app, Some(Knob::Blur));
			return;
		},
		Key::Tab => {
			let other = if knob == Knob::Opacity {
				Knob::Blur
			} else {
				Knob::Opacity
			};
			show(app, Some(other));
			return;
		},
		Key::Enter => {
			close(app);
			return;
		},
		_ => return,
	};
	preview(app, knob, u8::try_from(to.clamp(0, max)).unwrap_or(u8::MAX));
	commit(app);
}
