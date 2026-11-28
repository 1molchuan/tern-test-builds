//! A discrete horizontal slider (`.sld`): a thin bar with a knob over a
//! fixed list of steps, the current step's text beside it. Small enough for
//! a menu's control row ([`super::MenuItem::row`]).
//!
//! Keys on the focused slider: ←/→ move one step, Home/End go to the ends;
//! every other key (↑/↓, Esc, ⏎) goes on to what holds it, such as the menu.
//! A press on the track sets the step under the pointer and a drag follows
//! it (pointer capture). Clicks stop at the slider, so using one inside a
//! menu leaves the menu open.

mod range;

use std::rc::Rc;

pub use range::{RangeFormat, RangeSlider, RangeSpec, slider_decimals, slider_default_step};
use stencil_ui::{
	Component, Event, EventKind, Handle, HasUi, IntoChild, Key, NodeId, PointerButton, Props, Tag,
	Ui,
	css::{Length, Property as P},
};

/// Step callback, with the step's index.
type OnStep<A> = Rc<dyn Fn(&mut A, &usize)>;

/// A discrete slider over a fixed list of steps.
///
/// `<span class="sld"><span class="sld-track" role="slider" tabindex="0"
/// aria-valuemin="0" aria-valuemax aria-valuenow aria-valuetext><span
/// class="sld-bar"><span class="sld-fill"></span><span
/// class="sld-thumb"></span></span></span><span class="sld-v"
/// aria-hidden="true">…</span></span>`.
#[derive(Props)]
pub struct Slider<A: 'static> {
	/// Accessible name.
	#[prop(skip)]
	label:     String,
	/// Each step's text, low to high (shown beside the track and spoken as
	/// `aria-valuetext`).
	#[prop(skip)]
	steps:     Vec<String>,
	/// Sets the current step (clamped to the last).
	value:     usize,
	/// Sets the tooltip (`title`).
	#[prop(into)]
	title:     Option<String>,
	/// Disables the slider (`.dis`, `aria-disabled`): dimmed, out of the Tab
	/// order, ignoring the pointer and the keys.
	disabled:  bool,
	/// Sets the callback run with each new step while the slider moves.
	#[prop(skip)]
	on_input:  Option<OnStep<A>>,
	/// Sets the callback run with the step a change ended on: on release
	/// after a press or drag, at once for a key.
	#[prop(skip)]
	on_commit: Option<OnStep<A>>,
}

impl<A: 'static> Slider<A> {
	/// Sets the callback run with each new step while the slider moves.
	#[must_use]
	pub fn on_input(mut self, f: impl Fn(&mut A, &usize) + 'static) -> Self {
		self.on_input = Some(Rc::new(f));
		self
	}

	/// Sets the callback run with the step a change ended on.
	#[must_use]
	pub fn on_commit(mut self, f: impl Fn(&mut A, &usize) + 'static) -> Self {
		self.on_commit = Some(Rc::new(f));
		self
	}

	/// A slider named `label` over `steps` (each step's text, low to high),
	/// on the first step.
	pub fn new(label: impl Into<String>, steps: Vec<String>) -> Self {
		Self { label: label.into(), steps, ..Self::default() }
	}

	/// A continuous slider over the inclusive interval `min..=max`.
	pub fn continuous(
		label: impl Into<String>,
		min: f64,
		max: f64,
		value: f64,
	) -> ContinuousSlider<A> {
		ContinuousSlider {
			label: label.into(),
			min,
			max: max.max(min),
			value,
			on_input: None,
			on_commit: None,
		}
	}
}

/// A mounted [`Slider`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SliderHandle {
	/// The `.sld` container.
	pub root:  NodeId,
	/// The `.sld-track` (`role=slider`): focus, keys and the pointer.
	pub track: NodeId,
}

impl Handle for SliderHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl SliderHandle {
	/// The current step.
	pub fn value<A: 'static>(self, ui: &Ui<A>) -> usize {
		ui.attr(self.track, "aria-valuenow")
			.and_then(|v| v.text())
			.and_then(|v| v.parse().ok())
			.unwrap_or(0)
	}
}

/// A mounted slider's live state, on its `.sld`.
struct SliderState<A: 'static> {
	/// The `.sld-track`.
	track:     NodeId,
	/// `.sld-bar`, which steps are measured along.
	bar:       NodeId,
	/// `.sld-fill`.
	fill:      NodeId,
	/// `.sld-thumb`.
	thumb:     NodeId,
	/// `.sld-v`.
	text:      NodeId,
	/// Each step's text.
	steps:     Vec<String>,
	/// The current step.
	value:     usize,
	/// A press is being dragged.
	dragging:  bool,
	/// See [`Slider::on_input`].
	on_input:  Option<OnStep<A>>,
	/// See [`Slider::on_commit`].
	on_commit: Option<OnStep<A>>,
}

impl<A: 'static> SliderState<A> {
	/// The last step's index.
	const fn max(&self) -> usize {
		self.steps.len().saturating_sub(1)
	}
}

/// Shows step `i` on the slider at `root`: the fill and knob, the text,
/// `aria-valuenow` and `aria-valuetext`, `.min` on the first step.
fn show<A: 'static>(ui: &mut Ui<A>, root: NodeId, i: usize) {
	let Some(s) = ui.state_mut::<SliderState<A>>(root) else {
		return;
	};
	s.value = i;
	let text = s.steps.get(i).cloned().unwrap_or_default();
	let max = s.max();
	let (track, fill, thumb, label) = (s.track, s.fill, s.thumb, s.text);
	let pct = if max == 0 {
		0.0
	} else {
		fraction(i, max) * 100.0
	};
	// A full-width fill scaled from its leading edge: a value change never
	// re-lays-out (`.sld-fill`, controls.css).
	ui.style(fill).var("--v", pct / 100.0);
	ui.style(thumb).set(P::Left, Length::Percent(pct));
	ui.set_text(label, &text);
	ui.set_attr(track, "aria-valuenow", i.to_string());
	ui.set_attr(track, "aria-valuetext", text);
	ui.toggle_class(root, "min", i == 0);
}

/// Moves the slider at `root` to step `i` (clamped), telling `on_input`
/// when it changed; returns whether it did.
fn input<A: HasUi>(app: &mut A, root: NodeId, i: usize) -> bool {
	let ui = app.ui();
	let Some(s) = ui.state::<SliderState<A>>(root) else {
		return false;
	};
	let i = i.min(s.max());
	if i == s.value {
		return false;
	}
	let on_input = s.on_input.clone();
	show(ui, root, i);
	if let Some(f) = on_input {
		f(app, &i);
	}
	true
}

/// Tells the `on_commit` of the slider at `root` its current step.
fn commit<A: HasUi>(app: &mut A, root: NodeId) {
	let Some((Some(f), value)) = app
		.ui()
		.state::<SliderState<A>>(root)
		.map(|s| (s.on_commit.clone(), s.value))
	else {
		return;
	};
	f(app, &value);
}

/// The step of the slider at `root` nearest window x `x` along its bar.
fn at<A: 'static>(ui: &mut Ui<A>, root: NodeId, x: f32) -> usize {
	let Some((bar, max)) = ui.state::<SliderState<A>>(root).map(|s| (s.bar, s.max())) else {
		return 0;
	};
	let r = ui.rect(bar);
	let t = ((x - r.x) / r.w.max(1.0)).clamp(0.0, 1.0);
	nearest(t, max)
}

/// Step `i` of `0..=max` as a fraction of the bar (`max` > 0).
#[expect(clippy::cast_precision_loss, reason = "a slider has far fewer than 2^24 steps")]
fn fraction(i: usize, max: usize) -> f32 {
	i as f32 / max as f32
}

/// The step of `0..=max` nearest fraction `t` (0–1) of the bar.
#[expect(
	clippy::cast_precision_loss,
	clippy::cast_possible_truncation,
	clippy::cast_sign_loss,
	reason = "t is in 0..=1, so the product is in 0..=max"
)]
fn nearest(t: f32, max: usize) -> usize {
	((t * max as f32).round() as usize).min(max)
}

impl<A: HasUi> Component<A> for Slider<A> {
	type Handle = SliderHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> SliderHandle {
		let root = ui.create(Tag::Span);
		ui.add_class(root, "sld");
		let track = ui.create(Tag::Span);
		ui.add_class(track, "sld-track");
		ui.set_attr(track, "role", "slider");
		ui.set_attr(track, "aria-label", self.label);
		ui.set_attr(track, "aria-valuemin", "0");
		ui.set_attr(track, "aria-valuemax", self.steps.len().saturating_sub(1).to_string());
		ui.set_attr(track, "tabindex", if self.disabled { "-1" } else { "0" });
		if self.disabled {
			ui.add_class(root, "dis");
			ui.set_attr(track, "aria-disabled", "true");
		}
		if let Some(title) = self.title {
			ui.set_attr(root, "title", title);
		}
		let bar = ui.create(Tag::Span);
		ui.add_class(bar, "sld-bar");
		let fill = ui.create(Tag::Span);
		ui.add_class(fill, "sld-fill");
		let thumb = ui.create(Tag::Span);
		ui.add_class(thumb, "sld-thumb");
		let text = ui.create(Tag::Span);
		ui.add_class(text, "sld-v");
		// The track speaks the step (`aria-valuetext`).
		ui.set_attr(text, "aria-hidden", "true");
		ui.append(bar, fill);
		ui.append(bar, thumb);
		ui.append(track, bar);
		ui.append(root, track);
		ui.append(root, text);
		ui.append(parent, root);
		let handle = SliderHandle { root, track };
		let start = self.value.min(self.steps.len().saturating_sub(1));
		ui.set_state(root, SliderState {
			track,
			bar,
			fill,
			thumb,
			text,
			steps: self.steps,
			value: 0,
			dragging: false,
			on_input: self.on_input,
			on_commit: self.on_commit,
		});
		show(ui, root, start);
		// A click anywhere on it (the track, its text) stays here: a menu
		// around it closes on any click that reaches it.
		ui.on(root, EventKind::Click, |_: &mut A, ev: &mut Event| ev.stop());
		if self.disabled {
			return handle;
		}
		ui.on(track, EventKind::PointerDown, move |app: &mut A, ev: &mut Event| {
			if ev.button != PointerButton::Primary {
				return;
			}
			ev.prevent();
			ev.stop();
			let ui = app.ui();
			ui.focus(track);
			ui.set_pointer_capture(track);
			ui.add_class(root, "drag");
			if let Some(s) = ui.state_mut::<SliderState<A>>(root) {
				s.dragging = true;
			}
			let i = at(ui, root, ev.x);
			input(app, root, i);
		});
		ui.on(track, EventKind::PointerMove, move |app: &mut A, ev: &mut Event| {
			let ui = app.ui();
			if ui.state::<SliderState<A>>(root).is_some_and(|s| s.dragging) {
				let i = at(ui, root, ev.x);
				input(app, root, i);
			}
		});
		let end = move |app: &mut A, _: &mut Event| {
			let ui = app.ui();
			let dragged = ui
				.state_mut::<SliderState<A>>(root)
				.is_some_and(|s| std::mem::take(&mut s.dragging));
			if dragged {
				ui.remove_class(root, "drag");
				commit(app, root);
			}
		};
		ui.on(track, EventKind::PointerUp, end);
		ui.on(track, EventKind::PointerCancel, end);
		ui.on(track, EventKind::LostPointerCapture, end);
		ui.on(track, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
			if ev.mods.primary || ev.mods.secondary || ev.mods.alt {
				return;
			}
			let Some((now, max)) = app
				.ui()
				.state::<SliderState<A>>(root)
				.map(|s| (s.value, s.max()))
			else {
				return;
			};
			let to = match ev.key {
				Some(Key::Left) => now.saturating_sub(1),
				Some(Key::Right) => now + 1,
				Some(Key::Home) => 0,
				Some(Key::End) => max,
				_ => return,
			};
			ev.prevent();
			ev.stop();
			if input(app, root, to) {
				commit(app, root);
			}
		});
		handle
	}
}

/// Callback for a continuous slider value change.
type OnContinuousValue<A> = Rc<dyn Fn(&mut A, &f64)>;

/// A continuous slider with a numeric value.
pub struct ContinuousSlider<A: 'static> {
	label:     String,
	min:       f64,
	max:       f64,
	value:     f64,
	on_input:  Option<OnContinuousValue<A>>,
	on_commit: Option<OnContinuousValue<A>>,
}

impl<A: 'static> ContinuousSlider<A> {
	/// Runs whenever the value changes.
	#[must_use]
	pub fn on_input(mut self, f: impl Fn(&mut A, &f64) + 'static) -> Self {
		self.on_input = Some(Rc::new(f));
		self
	}

	/// Runs when a pointer gesture or keyboard change ends.
	#[must_use]
	pub fn on_commit(mut self, f: impl Fn(&mut A, &f64) + 'static) -> Self {
		self.on_commit = Some(Rc::new(f));
		self
	}
}

/// Handle to a continuous slider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContinuousSliderHandle {
	/// The slider container.
	pub root:  NodeId,
	/// The focusable track.
	pub track: NodeId,
	/// The bar whose bounds define the pointer's value.
	pub bar:   NodeId,
}

impl Handle for ContinuousSliderHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

struct ContinuousState<A: 'static> {
	track:     NodeId,
	bar:       NodeId,
	fill:      NodeId,
	thumb:     NodeId,
	text:      NodeId,
	min:       f64,
	max:       f64,
	value:     f64,
	dragging:  bool,
	on_input:  Option<OnContinuousValue<A>>,
	on_commit: Option<OnContinuousValue<A>>,
}

impl ContinuousSliderHandle {
	/// Sets the value without invoking callbacks.
	pub fn set_value<A: 'static>(self, ui: &mut Ui<A>, value: f64) {
		continuous_show(ui, self.root, value);
	}

	/// Replaces the inclusive interval and clamps the current value.
	pub fn set_range<A: 'static>(self, ui: &mut Ui<A>, min: f64, max: f64) {
		let Some(s) = ui.state_mut::<ContinuousState<A>>(self.root) else {
			return;
		};
		s.min = min;
		s.max = max.max(min);
		let value = s.value;
		ui.set_attr(self.track, "aria-valuemin", min.to_string());
		ui.set_attr(self.track, "aria-valuemax", max.max(min).to_string());
		continuous_show(ui, self.root, value);
	}
}

fn continuous_show<A: 'static>(ui: &mut Ui<A>, root: NodeId, value: f64) {
	let Some(s) = ui.state_mut::<ContinuousState<A>>(root) else {
		return;
	};
	let value = value.clamp(s.min, s.max);
	s.value = value;
	let fraction = if s.max > s.min {
		(value - s.min) / (s.max - s.min)
	} else {
		0.0
	};
	let (track, fill, thumb, text, min) = (s.track, s.fill, s.thumb, s.text, s.min);
	let pct = (fraction * 100.0) as f32;
	// A full-width fill scaled from its leading edge: a value change never
	// re-lays-out (`.sld-fill`, controls.css).
	ui.style(fill).var("--v", pct / 100.0);
	ui.style(thumb).set(P::Left, Length::Percent(pct));
	ui.set_text(text, &value.to_string());
	ui.set_attr(track, "aria-valuenow", value.to_string());
	ui.set_attr(track, "aria-valuetext", value.to_string());
	ui.toggle_class(root, "min", value == min);
}

fn continuous_input<A: HasUi>(app: &mut A, root: NodeId, value: f64) -> bool {
	let ui = app.ui();
	let Some(s) = ui.state::<ContinuousState<A>>(root) else {
		return false;
	};
	let value = value.clamp(s.min, s.max);
	if value == s.value {
		return false;
	}
	let callback = s.on_input.clone();
	continuous_show(ui, root, value);
	if let Some(callback) = callback {
		callback(app, &value);
	}
	true
}

fn continuous_commit<A: HasUi>(app: &mut A, root: NodeId) {
	let Some((callback, value)) = app
		.ui()
		.state::<ContinuousState<A>>(root)
		.map(|s| (s.on_commit.clone(), s.value))
	else {
		return;
	};
	if let Some(callback) = callback {
		callback(app, &value);
	}
}

fn continuous_at<A: 'static>(ui: &mut Ui<A>, root: NodeId, x: f32) -> Option<f64> {
	let (bar, min, max) = ui
		.state::<ContinuousState<A>>(root)
		.map(|s| (s.bar, s.min, s.max))?;
	let rect = ui.rect(bar);
	let t = f64::from(((x - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0));
	Some(min + t * (max - min))
}

impl<A: HasUi> Component<A> for ContinuousSlider<A> {
	type Handle = ContinuousSliderHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> Self::Handle {
		let root = ui.create(Tag::Span);
		ui.add_class(root, "sld");
		let track = ui.create(Tag::Span);
		ui.add_class(track, "sld-track");
		ui.set_attr(track, "role", "slider");
		ui.set_attr(track, "aria-label", self.label);
		ui.set_attr(track, "aria-valuemin", self.min.to_string());
		ui.set_attr(track, "aria-valuemax", self.max.to_string());
		ui.set_attr(track, "tabindex", "0");
		let bar = ui.create(Tag::Span);
		ui.add_class(bar, "sld-bar");
		let fill = ui.create(Tag::Span);
		ui.add_class(fill, "sld-fill");
		let thumb = ui.create(Tag::Span);
		ui.add_class(thumb, "sld-thumb");
		let text = ui.create(Tag::Span);
		ui.add_class(text, "sld-v");
		ui.set_attr(text, "aria-hidden", "true");
		ui.append(bar, fill);
		ui.append(bar, thumb);
		ui.append(track, bar);
		ui.append(root, track);
		ui.append(root, text);
		ui.append(parent, root);
		ui.set_state(root, ContinuousState {
			track,
			bar,
			fill,
			thumb,
			text,
			min: self.min,
			max: self.max,
			value: self.min,
			dragging: false,
			on_input: self.on_input,
			on_commit: self.on_commit,
		});
		continuous_show(ui, root, self.value);
		ui.on(root, EventKind::Click, |_: &mut A, ev: &mut Event| ev.stop());
		ui.on(track, EventKind::PointerDown, move |app: &mut A, ev: &mut Event| {
			if ev.button != PointerButton::Primary {
				return;
			}
			ev.prevent();
			ev.stop();
			let ui = app.ui();
			ui.focus(track);
			ui.set_pointer_capture(track);
			ui.add_class(root, "drag");
			if let Some(s) = ui.state_mut::<ContinuousState<A>>(root) {
				s.dragging = true;
			}
			if let Some(value) = continuous_at(ui, root, ev.x)
				&& !continuous_input(app, root, value)
			{
				let callback = app
					.ui()
					.state::<ContinuousState<A>>(root)
					.and_then(|s| s.on_input.clone());
				if let Some(callback) = callback {
					callback(app, &value);
				}
			}
		});
		ui.on(track, EventKind::PointerMove, move |app: &mut A, ev: &mut Event| {
			let ui = app.ui();
			if ui
				.state::<ContinuousState<A>>(root)
				.is_some_and(|s| s.dragging)
				&& let Some(value) = continuous_at(ui, root, ev.x)
			{
				continuous_input(app, root, value);
			}
		});
		let end = move |app: &mut A, _: &mut Event| {
			let ui = app.ui();
			let dragging = ui
				.state_mut::<ContinuousState<A>>(root)
				.is_some_and(|s| std::mem::take(&mut s.dragging));
			if dragging {
				ui.remove_class(root, "drag");
				continuous_commit(app, root);
			}
		};
		ui.on(track, EventKind::PointerUp, end);
		ui.on(track, EventKind::PointerCancel, end);
		ui.on(track, EventKind::LostPointerCapture, end);
		ui.on(track, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
			if ev.mods.primary || ev.mods.secondary || ev.mods.alt {
				return;
			}
			let Some((value, min, max)) = app
				.ui()
				.state::<ContinuousState<A>>(root)
				.map(|s| (s.value, s.min, s.max))
			else {
				return;
			};
			let step = (max - min) * if ev.mods.shift { 0.1 } else { 0.01 };
			let next = match ev.key {
				Some(Key::Left) => value - step,
				Some(Key::Right) => value + step,
				Some(Key::Home) => min,
				Some(Key::End) => max,
				_ => return,
			};
			ev.prevent();
			ev.stop();
			if continuous_input(app, root, next) {
				continuous_commit(app, root);
			} else {
				let callback = app
					.ui()
					.state::<ContinuousState<A>>(root)
					.and_then(|s| s.on_input.clone());
				if let Some(callback) = callback {
					callback(app, &value);
				}
			}
		});
		ContinuousSliderHandle { root, track, bar }
	}
}

/// A slider as a slot's child (a menu's control row,
/// [`super::MenuItem::row`]), its handle dropped.
impl<A: HasUi> IntoChild<A> for Slider<A> {
	fn mount_child(self, ui: &mut Ui<A>, parent: NodeId) {
		Component::mount(self, ui, parent);
	}
}

#[cfg(test)]
mod tests {
	use std::{cell::RefCell, rc::Rc};

	use stencil_ui::{
		Component, HasUi, InputEvent, Key, Modifiers, Pointer, PointerButton, Tag, Ui,
	};

	use super::{Slider, SliderHandle};
	use crate::{Menu, MenuItem};

	/// Minimal app logging what the slider and the menu report.
	struct App {
		/// The UI under test.
		ui:  Ui<Self>,
		/// What ran.
		log: Rc<RefCell<Vec<String>>>,
	}

	impl HasUi for App {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	/// A menu holding a five-step slider (`Off`, `1`…`4`, on `2`) in a
	/// control row after one item, opened from a focused button.
	fn open() -> (App, SliderHandle) {
		let mut app = App { ui: Ui::new(), log: Rc::default() };
		crate::install(&mut app.ui, &[&crate::testing::GEIST]);
		app.ui.set_viewport(800.0, 600.0, 1.0);
		let body = app.ui.body();
		let opener = app.ui.create(Tag::Button);
		app.ui.append(body, opener);
		app.ui.focus(opener);
		// Mounted detached, then moved into the row.
		let host = app.ui.create(Tag::Span);
		let steps = ["Off", "1", "2", "3", "4"].map(String::from).to_vec();
		let (input, commit) = (Rc::clone(&app.log), Rc::clone(&app.log));
		let slider = Slider::new("vCPU", steps)
			.value(2)
			.on_input(move |_: &mut App, i| input.borrow_mut().push(format!("input {i}")))
			.on_commit(move |_: &mut App, i| commit.borrow_mut().push(format!("commit {i}")));
		let handle = Component::mount(slider, &mut app.ui, host);
		let closed = Rc::clone(&app.log);
		Menu::default()
			.item(MenuItem::new("Rename"))
			.item(MenuItem::row("vCPU", host))
			.on_close(move |_: &mut App| closed.borrow_mut().push("closed".into()))
			.open(&mut app.ui, 10.0, 10.0);
		app.ui.update(0.0);
		(app, handle)
	}

	fn input(app: &mut App, event: InputEvent) {
		Ui::handle_input(app, event);
	}

	fn key(app: &mut App, key: Key, mods: Modifiers) {
		input(app, InputEvent::KeyDown { key, mods, repeat: false, physical: Default::default() });
	}

	fn attr(app: &App, handle: SliderHandle, name: &str) -> String {
		app.ui
			.attr(handle.track, name)
			.and_then(|v| v.text())
			.map_or_default(|v| v.into_owned())
	}

	#[test]
	fn keys_step_and_leave_the_menu_its_own() {
		let (mut app, handle) = open();
		assert_eq!(attr(&app, handle, "aria-valuenow"), "2");
		assert_eq!(attr(&app, handle, "aria-valuemax"), "4");
		// Tab reaches the control row; the items keep ↑/↓.
		key(&mut app, Key::Tab, Modifiers::default());
		assert_eq!(app.ui.focused(), Some(handle.track));
		key(&mut app, Key::Right, Modifiers::default());
		key(&mut app, Key::End, Modifiers::default());
		key(&mut app, Key::End, Modifiers::default());
		key(&mut app, Key::Home, Modifiers::default());
		key(&mut app, Key::Left, Modifiers::default());
		assert_eq!(attr(&app, handle, "aria-valuenow"), "0");
		assert_eq!(attr(&app, handle, "aria-valuetext"), "Off");
		assert_eq!(*app.log.borrow(), [
			"input 3", "commit 3", "input 4", "commit 4", "input 0", "commit 0"
		]);
		key(&mut app, Key::Escape, Modifiers::default());
		assert_eq!(app.log.borrow().last().map(String::as_str), Some("closed"));
	}

	#[test]
	fn a_press_sets_a_drag_follows_and_the_menu_stays_open() {
		let (mut app, handle) = open();
		let bar = app.ui.children(handle.track)[0];
		let r = app.ui.rect(bar);
		let y = r.y + r.h / 2.0;
		let (mods, pointer) = (Modifiers::default(), Pointer::MOUSE);
		let button = PointerButton::Primary;
		input(&mut app, InputEvent::PointerDown { x: r.x, y, button, clicks: 1, pointer, mods });
		assert_eq!(attr(&app, handle, "aria-valuenow"), "0");
		input(&mut app, InputEvent::PointerMove { x: r.x + r.w, y, pointer, mods });
		input(&mut app, InputEvent::PointerUp { x: r.x + r.w, y, button, pointer, mods });
		assert_eq!(attr(&app, handle, "aria-valuenow"), "4");
		assert_eq!(*app.log.borrow(), ["input 0", "input 4", "commit 4"]);
		assert!(app.ui.contains(handle.root), "the menu is still open");
	}
}
