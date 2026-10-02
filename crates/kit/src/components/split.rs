//! Resizable split view (`.sv`): two panes and a thin grip between them.
//!
//! ```text
//! <div class="sv [col]">
//!   <div class="sv-pane a" style="flex-basis:F%"/>
//!   <div class="sv-grip" role="separator" tabindex="0" aria-valuenow="…"/>
//!   <div class="sv-pane b"/>
//! </div>
//! ```
//!
//! The first pane takes fraction F of the split; dragging the grip (a 1px
//! hairline with a 7px hit strip, accent while hovered or held) moves it
//! within the panes' minimum sizes, a double-click puts it back to the
//! default, and the keys move it too (←→ or ↑↓ by 2%, ⇧ by 10%, Home/End to
//! the limits, ⏎ to the default). The app persists what `on_resize`
//! reports.

use std::{cell::Cell, rc::Rc};

use stencil_ui::{Component, Event, EventKind, Handle, HasUi, Key, NodeId, PointerButton, Tag, Ui};

/// Resize callback: the first pane's new fraction.
type OnResize<A> = Rc<dyn Fn(&mut A, f32)>;

/// How a [`Split`] divides its box.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Axis {
	/// Side by side (a vertical grip).
	#[default]
	Row,
	/// Stacked (a horizontal grip).
	Column,
}

/// A two-pane split view.
pub struct Split<A: 'static> {
	/// Direction.
	axis:      Axis,
	/// The first pane's fraction.
	fraction:  f32,
	/// Where a double-click or ⏎ puts it.
	default:   Option<f32>,
	/// Minimum sizes of the first and second pane (px).
	min:       [f32; 2],
	/// The grip's accessible name.
	label:     String,
	/// Called with the new fraction after a drag, reset or key.
	on_resize: Option<OnResize<A>>,
}

impl<A: 'static> Default for Split<A> {
	fn default() -> Self {
		Self {
			axis:      Axis::Row,
			fraction:  0.5,
			default:   None,
			min:       [80.0, 80.0],
			label:     "Resize".into(),
			on_resize: None,
		}
	}
}

impl<A: 'static> Split<A> {
	/// Sets the direction.
	#[must_use]
	pub const fn axis(mut self, axis: Axis) -> Self {
		self.axis = axis;
		self
	}

	/// Sets the first pane's fraction of the split (`0..=1`).
	#[must_use]
	pub const fn fraction(mut self, fraction: f32) -> Self {
		self.fraction = fraction;
		self
	}

	/// Sets where a double-click or ⏎ puts the grip (default: the initial
	/// fraction).
	#[must_use]
	pub const fn default_fraction(mut self, fraction: f32) -> Self {
		self.default = Some(fraction);
		self
	}

	/// Sets the panes' minimum sizes in px.
	#[must_use]
	pub const fn min(mut self, first: f32, second: f32) -> Self {
		self.min = [first, second];
		self
	}

	/// Names the grip (`"Resize editor and results"`).
	#[must_use]
	pub fn label(mut self, label: impl Into<String>) -> Self {
		self.label = label.into();
		self
	}

	/// Sets the callback run with the new fraction after a drag, a reset or
	/// a key (for the app to persist).
	#[must_use]
	pub fn on_resize(mut self, f: impl Fn(&mut A, f32) + 'static) -> Self {
		self.on_resize = Some(Rc::new(f));
		self
	}
}

/// A mounted [`Split`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SplitHandle {
	/// The `.sv` container.
	pub root:   NodeId,
	/// The first pane (left or top): mount content here.
	pub first:  NodeId,
	/// The second pane (right or bottom).
	pub second: NodeId,
	/// The grip.
	pub grip:   NodeId,
}

impl Handle for SplitHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl SplitHandle {
	/// The first pane's fraction.
	pub fn fraction<A: 'static>(self, ui: &Ui<A>) -> f32 {
		ui.attr(self.grip, "data-f")
			.and_then(|v| v.text().and_then(|t| t.parse().ok()))
			.unwrap_or(0.5)
	}

	/// Moves the grip to `fraction` (clamped to `0..=1`; the panes' minimum
	/// sizes still hold in layout). No callback runs.
	pub fn set_fraction<A: 'static>(self, ui: &mut Ui<A>, fraction: f32) {
		let f = fraction.clamp(0.0, 1.0);
		ui.set_style_prop(self.first, "flex-basis", &format!("{:.3}%", f * 100.0));
		ui.set_attr(self.grip, "data-f", format!("{f:.4}"));
		ui.set_attr(self.grip, "aria-valuenow", format!("{:.0}", f * 100.0));
	}

	/// Shows or hides the second pane (and the grip): a drawer folded away
	/// gives the first pane the whole split.
	pub fn set_second_shown<A: 'static>(self, ui: &mut Ui<A>, shown: bool) {
		for n in [self.grip, self.second] {
			if shown {
				ui.remove_attr(n, "hidden");
			} else {
				ui.set_attr(n, "hidden", true);
			}
		}
		ui.toggle_class(self.root, "solo", !shown);
	}
}

/// The fraction the grip may take in a split `size` px long with pane
/// minimums `min`: `f` clamped so both panes keep their minimum (the middle
/// when they cannot).
pub fn clamp_fraction(f: f32, size: f32, min: [f32; 2]) -> f32 {
	if size <= 0.0 {
		return f.clamp(0.0, 1.0);
	}
	let lo = (min[0] / size).clamp(0.0, 1.0);
	let hi = (1.0 - min[1] / size).clamp(0.0, 1.0);
	if lo > hi {
		0.5_f32.clamp(hi, lo)
	} else {
		f.clamp(lo, hi)
	}
}

impl<A: HasUi> Component<A> for Split<A> {
	type Handle = SplitHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> SplitHandle {
		let root = ui.create(Tag::Div);
		ui.add_class(root, "sv");
		let col = self.axis == Axis::Column;
		ui.toggle_class(root, "col", col);
		let pane = |ui: &mut Ui<A>, class: &str| {
			let n = ui.create(Tag::Div);
			ui.add_class(n, "sv-pane");
			ui.add_class(n, class);
			n
		};
		let first = pane(ui, "a");
		let second = pane(ui, "b");
		let grip = ui.create(Tag::Div);
		ui.add_class(grip, "sv-grip");
		ui.set_attr(grip, "role", "separator");
		ui.set_attr(grip, "tabindex", "0");
		ui.set_attr(grip, "aria-label", self.label.clone());
		ui.set_attr(grip, "title", format!("{}  Double-click to reset", self.label));
		ui.set_attr(grip, "aria-orientation", if col { "horizontal" } else { "vertical" });
		ui.set_attr(grip, "aria-valuemin", "0");
		ui.set_attr(grip, "aria-valuemax", "100");
		let dim = if col { "min-height" } else { "min-width" };
		ui.set_style_prop(first, dim, &format!("{}px", self.min[0]));
		ui.set_style_prop(second, dim, &format!("{}px", self.min[1]));
		for n in [first, grip, second] {
			ui.append(root, n);
		}
		ui.append(parent, root);
		let handle = SplitHandle { root, first, second, grip };
		handle.set_fraction(ui, self.fraction);
		let default = self.default.unwrap_or(self.fraction);
		let min = self.min;
		let on_resize = self.on_resize;
		let dragging = Rc::new(Cell::new(false));
		// Where the split starts and how long it is in window px, and that
		// length in its own px (the minimums'): window px over its zoom.
		let along = move |ui: &mut Ui<A>| {
			let r = ui.rect(root);
			let z = ui.current_zoom(root);
			if col {
				(r.y, r.h, r.h / z)
			} else {
				(r.x, r.w, r.w / z)
			}
		};
		let report = move |app: &mut A, f: f32, cb: &Option<OnResize<A>>| {
			handle.set_fraction(app.ui(), f);
			if let Some(cb) = cb {
				cb(app, f);
			}
		};

		let d = Rc::clone(&dragging);
		ui.on(grip, EventKind::PointerDown, move |app: &mut A, ev: &mut Event| {
			if ev.button != PointerButton::Primary {
				return;
			}
			let ui = app.ui();
			ui.set_pointer_capture(grip);
			ui.add_class(grip, "dragging");
			ui.add_class(root, "resizing");
			d.set(true);
			ev.prevent();
		});
		let d = Rc::clone(&dragging);
		ui.on(grip, EventKind::PointerMove, move |app: &mut A, ev: &mut Event| {
			if !d.get() {
				return;
			}
			let ui = app.ui();
			let (start, size, own) = along(ui);
			let at = if col { ev.y } else { ev.x };
			let f = clamp_fraction((at - start) / size.max(1.0), own, min);
			handle.set_fraction(ui, f);
		});
		let d = Rc::clone(&dragging);
		let cb = on_resize.clone();
		let end = move |app: &mut A, _: &mut Event| {
			if !d.replace(false) {
				return;
			}
			let ui = app.ui();
			ui.remove_class(grip, "dragging");
			ui.remove_class(root, "resizing");
			let f = handle.fraction(ui);
			report(app, f, &cb);
		};
		let end2 = end.clone();
		ui.on(grip, EventKind::PointerUp, end);
		ui.on(grip, EventKind::PointerCancel, end2);
		let cb = on_resize.clone();
		ui.on(grip, EventKind::DblClick, move |app: &mut A, ev: &mut Event| {
			ev.prevent();
			let (.., own) = along(app.ui());
			report(app, clamp_fraction(default, own, min), &cb);
		});
		let cb = on_resize;
		ui.on(grip, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
			if ev.mods.meta || ev.mods.ctrl || ev.mods.alt {
				return;
			}
			let step = if ev.mods.shift { 0.1 } else { 0.02 };
			let ui = app.ui();
			let f = handle.fraction(ui);
			let (.., own) = along(ui);
			let next = match (ev.key.clone(), col) {
				(Some(Key::Left), false) | (Some(Key::Up), true) => f - step,
				(Some(Key::Right), false) | (Some(Key::Down), true) => f + step,
				(Some(Key::Home), _) => 0.0,
				(Some(Key::End), _) => 1.0,
				(Some(Key::Enter), _) => default,
				_ => return,
			};
			ev.prevent();
			ev.stop();
			report(app, clamp_fraction(next, own, min), &cb);
		});
		handle
	}
}

#[cfg(test)]
mod tests {
	use super::clamp_fraction;

	#[test]
	fn fraction_keeps_both_minimums() {
		assert!((clamp_fraction(0.05, 1000.0, [120.0, 80.0]) - 0.12).abs() < 1e-6);
		assert!((clamp_fraction(0.99, 1000.0, [120.0, 80.0]) - 0.92).abs() < 1e-6);
		assert!((clamp_fraction(0.4, 1000.0, [120.0, 80.0]) - 0.4).abs() < 1e-6);
		// Too small for both: the middle of what is left.
		let f = clamp_fraction(0.9, 150.0, [100.0, 100.0]);
		assert!((f - 0.5).abs() < 1e-6, "{f}");
	}
}
