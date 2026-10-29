//! A discrete horizontal slider (`.sld`): a thin bar with a knob over a
//! fixed list of steps, the current step's text beside it. Small enough for
//! a menu's control row ([`super::MenuItem::row`]).
//!
//! Keys on the focused slider: ←/→ move one step, Home/End go to the ends;
//! every other key (↑/↓, Esc, ⏎) goes on to what holds it, such as the menu.
//! A press on the track sets the step under the pointer and a drag follows
//! it (pointer capture). Clicks stop at the slider, so using one inside a
//! menu leaves the menu open.

use std::{cell::Cell, rc::Rc};

use stencil_ui::{
	Component, Event, EventKind, Handle, HasUi, IntoChild, Key, NodeId, PointerButton, Tag, Ui,
	css::{Length, Property as P},
};

/// Step callback, with the step's index.
type OnStep<A> = Rc<dyn Fn(&mut A, usize)>;

/// A discrete slider over a fixed list of steps.
///
/// `<span class="sld"><span class="sld-track" role="slider" tabindex="0"
/// aria-valuemin="0" aria-valuemax aria-valuenow aria-valuetext><span
/// class="sld-bar"><span class="sld-fill"></span><span
/// class="sld-thumb"></span></span></span><span class="sld-v"
/// aria-hidden="true">…</span></span>`.
pub struct Slider<A: 'static> {
	/// Accessible name.
	label:     String,
	/// Each step's text, low to high (shown beside the track and spoken as
	/// `aria-valuetext`).
	steps:     Vec<String>,
	/// The current step.
	value:     usize,
	/// Tooltip.
	title:     Option<String>,
	/// Dimmed, out of the Tab order, ignoring the pointer and the keys.
	disabled:  bool,
	/// Called with each new step while it changes.
	on_input:  Option<OnStep<A>>,
	/// Called with the step a change ended on (a release, a key).
	on_commit: Option<OnStep<A>>,
}

impl<A: 'static> Slider<A> {
	/// A slider named `label` over `steps` (each step's text, low to high),
	/// on the first step.
	pub fn new(label: impl Into<String>, steps: Vec<String>) -> Self {
		Self {
			label: label.into(),
			steps,
			value: 0,
			title: None,
			disabled: false,
			on_input: None,
			on_commit: None,
		}
	}

	/// Sets the current step (clamped to the last).
	#[must_use]
	pub const fn value(mut self, value: usize) -> Self {
		self.value = value;
		self
	}

	/// Sets the tooltip (`title`).
	#[must_use]
	pub fn title(mut self, title: impl Into<String>) -> Self {
		self.title = Some(title.into());
		self
	}

	/// Disables the slider (`.dis`, `aria-disabled`).
	#[must_use]
	pub const fn disabled(mut self, disabled: bool) -> Self {
		self.disabled = disabled;
		self
	}

	/// Sets the callback run with each new step while the slider moves.
	#[must_use]
	pub fn on_input(mut self, f: impl Fn(&mut A, usize) + 'static) -> Self {
		self.on_input = Some(Rc::new(f));
		self
	}

	/// Sets the callback run with the step a change ended on: on release
	/// after a press or drag, at once for a key.
	#[must_use]
	pub fn on_commit(mut self, f: impl Fn(&mut A, usize) + 'static) -> Self {
		self.on_commit = Some(Rc::new(f));
		self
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

/// What the handlers of one mounted slider share.
struct State<A: 'static> {
	/// Its parts.
	handle:    SliderHandle,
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
	value:     Cell<usize>,
	/// A press is being dragged.
	dragging:  Cell<bool>,
	/// See [`Slider::on_input`].
	on_input:  Option<OnStep<A>>,
	/// See [`Slider::on_commit`].
	on_commit: Option<OnStep<A>>,
}

impl<A: HasUi> State<A> {
	/// The last step's index.
	const fn max(&self) -> usize {
		self.steps.len().saturating_sub(1)
	}

	/// Shows step `i`: the fill and knob, the text, `aria-valuenow` and
	/// `aria-valuetext`, `.min` on the first step.
	fn show(&self, ui: &mut Ui<A>, i: usize) {
		self.value.set(i);
		let text = self.steps.get(i).map_or_default(String::as_str);
		let max = self.max();
		let pct = if max == 0 {
			0.0
		} else {
			fraction(i, max) * 100.0
		};
		ui.style(self.fill).set(P::Width, Length::Percent(pct));
		ui.style(self.thumb).set(P::Left, Length::Percent(pct));
		ui.set_text(self.text, text);
		ui.set_attr(self.handle.track, "aria-valuenow", i.to_string());
		ui.set_attr(self.handle.track, "aria-valuetext", text.to_owned());
		ui.toggle_class(self.handle.root, "min", i == 0);
	}

	/// Moves to step `i` (clamped), telling `on_input` when it changed;
	/// returns whether it did.
	fn input(&self, app: &mut A, i: usize) -> bool {
		let i = i.min(self.max());
		if i == self.value.get() {
			return false;
		}
		self.show(app.ui(), i);
		if let Some(f) = &self.on_input {
			f(app, i);
		}
		true
	}

	/// Tells `on_commit` the current step.
	fn commit(&self, app: &mut A) {
		if let Some(f) = &self.on_commit {
			f(app, self.value.get());
		}
	}

	/// The step nearest window x `x` along the bar.
	fn at(&self, ui: &mut Ui<A>, x: f32) -> usize {
		let r = ui.rect(self.bar);
		let t = ((x - r.x) / r.w.max(1.0)).clamp(0.0, 1.0);
		nearest(t, self.max())
	}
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
		let state = Rc::new(State {
			handle,
			bar,
			fill,
			thumb,
			text,
			value: Cell::new(0),
			dragging: Cell::new(false),
			on_input: self.on_input,
			on_commit: self.on_commit,
			steps: self.steps,
		});
		let start = self.value.min(state.max());
		state.show(ui, start);
		// A click anywhere on it (the track, its text) stays here: a menu
		// around it closes on any click that reaches it.
		ui.on(root, EventKind::Click, |_: &mut A, ev: &mut Event| ev.stop());
		if self.disabled {
			return handle;
		}
		let s = Rc::clone(&state);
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
			s.dragging.set(true);
			let i = s.at(ui, ev.x);
			s.input(app, i);
		});
		let s = Rc::clone(&state);
		ui.on(track, EventKind::PointerMove, move |app: &mut A, ev: &mut Event| {
			if s.dragging.get() {
				let i = s.at(app.ui(), ev.x);
				s.input(app, i);
			}
		});
		let s = Rc::clone(&state);
		let end = move |app: &mut A, _: &mut Event| {
			if s.dragging.replace(false) {
				app.ui().remove_class(root, "drag");
				s.commit(app);
			}
		};
		ui.on(track, EventKind::PointerUp, end.clone());
		ui.on(track, EventKind::PointerCancel, end.clone());
		ui.on(track, EventKind::LostPointerCapture, end);
		let s = state;
		ui.on(track, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
			if ev.mods.meta || ev.mods.ctrl || ev.mods.alt {
				return;
			}
			let now = s.value.get();
			let to = match ev.key {
				Some(Key::Left) => now.saturating_sub(1),
				Some(Key::Right) => now + 1,
				Some(Key::Home) => 0,
				Some(Key::End) => s.max(),
				_ => return,
			};
			ev.prevent();
			ev.stop();
			if s.input(app, to) {
				s.commit(app);
			}
		});
		handle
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
		crate::install(&mut app.ui, &crate::testing::GEIST);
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
		Ui::handle_input(app, |app| &mut app.ui, event);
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
