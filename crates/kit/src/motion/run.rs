//! Retargetable analytic springs and lifecycle-owned choreography callbacks.

use std::{
	cell::{Cell, RefCell},
	rc::Rc,
};

use stencil_ui::{
	HasUi, NodeId, Ui,
	anim::{AnimId, Fill, KeyframeSpec},
	css::TimingFunction,
};

use super::{Frame, Spring, fling::SpringParams, timing};

/// A scalar spring track. Positions may be progress or CSS pixels; velocity
/// uses the same units per second. Keep the returned [`SpringRun`] to retarget.
#[derive(Clone, Copy, Debug)]
pub struct SpringAnimation {
	/// Physical constants, shared with gesture-release springs.
	pub params:   SpringParams,
	/// Perceptual duration in seconds (distinct from physical settling).
	pub duration: f64,
	/// Initial position and velocity.
	pub state:    Spring,
	/// Destination.
	pub target:   f64,
}

impl SpringAnimation {
	/// A 0→1 spring using modern `SwiftUI` duration/bounce parameters.
	/// Negative bounce uses ζ = 1/(1+b); see [`SpringParams::from_duration`].
	pub fn new(duration: f64, bounce: f64) -> Self {
		Self {
			params: SpringParams::from_duration(duration, bounce),
			duration,
			state: Spring::at(0.0),
			target: 1.0,
		}
	}

	/// Smooth: duration .5 s, bounce 0.
	pub fn smooth() -> Self {
		Self::new(0.5, 0.0)
	}

	/// Snappy: duration .5 s, bounce .15.
	pub fn snappy() -> Self {
		Self::new(0.5, 0.15)
	}

	/// Bouncy: duration .5 s, bounce .3.
	pub fn bouncy() -> Self {
		Self::new(0.5, 0.3)
	}

	/// Modern interactive: duration .15 s, bounce .15 (not legacy ζ .86).
	pub fn interactive() -> Self {
		Self::new(0.15, 0.15)
	}

	/// Starts from a retained state, including a gesture's release velocity.
	#[must_use]
	pub const fn from_state(mut self, state: Spring, target: f64) -> Self {
		self.state = state;
		self.target = target;
		self
	}

	/// The live analytic state at `seconds` after this track started.
	pub fn sample(self, seconds: f64) -> Spring {
		let (x, v) = self
			.params
			.eval(self.state.x - self.target, self.state.v, seconds.max(0.0));
		Spring { x: self.target + x, v }
	}

	/// Settling time in seconds. Mechanical energy bounds both all future
	/// displacement (< .0015 units) and speed (< .02 units/s), so a crossing
	/// of the target is never mistaken for rest. No arbitrary timeout snap.
	pub fn settling_duration(self) -> f64 {
		assert!(self.params.k.is_finite() && self.params.k > 0.0);
		assert!(self.params.c.is_finite() && self.params.c > 0.0);
		assert!(self.duration.is_finite() && self.duration > 0.0);
		assert!(self.state.x.is_finite() && self.state.v.is_finite() && self.target.is_finite());
		let rest = |t| {
			let s = self.sample(t);
			let energy = s.v * s.v + self.params.k * (s.x - self.target).powi(2);
			energy <= (self.params.k * 0.0015_f64.powi(2)).min(0.02_f64.powi(2))
		};
		if rest(0.0) {
			return 0.0;
		}
		let mut hi = self.duration;
		while !rest(hi) {
			hi *= 2.0;
		}
		let mut lo = 0.0;
		for _ in 0..32 {
			let mid = f64::midpoint(lo, hi);
			if rest(mid) {
				hi = mid;
			} else {
				lo = mid;
			}
		}
		(hi * 120.0).ceil() / 120.0
	}

	pub(super) fn frames(
		self,
		seconds: f64,
		mut at: impl FnMut(f64, f64, f64) -> Frame,
	) -> Vec<KeyframeSpec> {
		if seconds == 0.0 {
			return vec![at(self.target, 0.0, self.settling_duration()).into()];
		}
		// Very slow or very lightly damped tracks still settle honestly, but
		// do not allocate an unbounded keyframe list.
		#[expect(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			reason = "bounded sample count"
		)]
		let count = (seconds * 120.0).ceil().clamp(1.0, 4096.0) as u32;
		let mut frames = Vec::with_capacity(count as usize + 1);
		for i in 0..count {
			let t = seconds * f64::from(i) / f64::from(count);
			let s = self.sample(t);
			frames.push(at(s.x, s.v, t).into());
		}
		frames.push(at(self.target, 0.0, seconds).into());
		frames
	}
}

type Callback<A> = Box<dyn FnOnce(&mut A)>;

/// Independent choreography milestones, each called at most once.
///
/// Perceptual
/// completion runs first even if one long frame crosses both milestones.
/// Cancellation and node removal drop pending callbacks, never call them.
pub struct SpringCallbacks<A> {
	perceptual: Option<Callback<A>>,
	settled:    Option<Callback<A>>,
}

impl<A> Default for SpringCallbacks<A> {
	fn default() -> Self {
		Self { perceptual: None, settled: None }
	}
}

impl<A> SpringCallbacks<A> {
	/// Starts the next independent beat at the spring's perceptual duration.
	#[must_use]
	pub fn perceptual(mut self, callback: impl FnOnce(&mut A) + 'static) -> Self {
		self.perceptual = Some(Box::new(callback));
		self
	}

	/// Runs once the position and velocity have settled.
	#[must_use]
	pub fn settled(mut self, callback: impl FnOnce(&mut A) + 'static) -> Self {
		self.settled = Some(Box::new(callback));
		self
	}
}

/// A running scalar or multi-part morph.
///
/// Explicitly cancel before replacing a
/// track; dropping the handle leaves the animation running, like [`AnimId`].
/// All milestones use node-owned WAAPI clocks and the existing document-time
/// callback queue: no wall-clock timers, detached callbacks, or polling loops.
pub struct SpringRun {
	pub(super) animations: Vec<AnimId>,
	marker:                Option<AnimId>,
	active:                Option<Rc<Cell<bool>>>,
	track:                 SpringAnimation,
	seconds:               f64,
}

impl SpringRun {
	/// Main animation, for inspection. Use this handle's `cancel`/`retarget`
	/// rather than canceling one member of a multi-part track individually.
	pub fn animation(&self) -> AnimId {
		self.animations[0]
	}

	/// The track's full settling duration (milliseconds).
	pub fn duration_ms(&self) -> f64 {
		self.seconds * 1000.0
	}

	/// Whether the main track is still running or paused in the document.
	/// False after cancellation, node removal, or natural completion.
	pub fn is_active<A>(&self, ui: &Ui<A>) -> bool {
		matches!(
			ui.anim_state(self.animation()),
			Some(stencil_ui::anim::AnimPlayState::Running | stencil_ui::anim::AnimPlayState::Paused)
		)
	}

	/// Current position and velocity; retargeting takes this state before
	/// removing the old animations, so neither quantity resets.
	pub fn sample<A>(&self, ui: &Ui<A>) -> Spring {
		let seconds = ui
			.anim_current_time(self.animation())
			.unwrap_or_else(|| self.duration_ms())
			/ 1000.0;
		if seconds >= self.seconds {
			Spring::at(self.track.target)
		} else {
			self.track.sample(seconds)
		}
	}

	/// Cancels every part and both callbacks, including callbacks already
	/// queued in this frame. The underlying authored style is revealed.
	pub fn cancel<A>(&mut self, ui: &mut Ui<A>) {
		if let Some(active) = &self.active {
			active.set(false);
		}
		for id in &self.animations {
			ui.anim_cancel(*id);
		}
		if let Some(id) = self.marker.take() {
			ui.anim_cancel(id);
		}
	}

	/// Replaces a scalar track without a position/velocity discontinuity.
	/// `next.target` and parameters are honored; its initial state is replaced
	/// by the live state. Frame mapping must use the same position units.
	pub fn retarget<A: HasUi>(
		&mut self,
		ui: &mut Ui<A>,
		node: NodeId,
		next: SpringAnimation,
		fill: Fill,
		frame_at: impl FnMut(f64, f64, f64) -> Frame,
		callbacks: SpringCallbacks<A>,
	) {
		let state = self.sample(ui);
		self.cancel(ui);
		*self = next
			.from_state(state, next.target)
			.run(ui, node, fill, frame_at, callbacks);
	}
}

impl SpringAnimation {
	/// Animates a scalar spring and attaches lifecycle-safe choreography.
	/// Reduced motion installs the final frame immediately and dispatches both
	/// callbacks (perceptual first) on the next normal callback pump.
	///
	/// ```ignore
	/// use stencil_kit::motion::{Frame, SpringAnimation, SpringCallbacks};
	/// use stencil_ui::{anim::Fill, css::Property};
	/// let run = SpringAnimation::snappy().run(ui, card, Fill::Both,
	///     |x, _, _| Frame::new().set(Property::Transform, format!("translateY({}px)", 24.0 * (1.0-x))),
	///     SpringCallbacks::default().perceptual(|app| app.show_content()).settled(|app| app.landed()));
	/// // Store `run`; run.retarget(...) inherits its current position and velocity.
	/// ```
	pub fn run<A: HasUi>(
		self,
		ui: &mut Ui<A>,
		node: NodeId,
		fill: Fill,
		frame_at: impl FnMut(f64, f64, f64) -> Frame,
		callbacks: SpringCallbacks<A>,
	) -> SpringRun {
		let seconds = if ui.reduced_motion {
			0.0
		} else {
			self.settling_duration()
		};
		let keys = self.frames(seconds, frame_at);
		let animation =
			ui.animate_exact(node, keys, timing(seconds * 1000.0, TimingFunction::Linear, fill));
		attach(ui, node, vec![animation], self, seconds, callbacks)
	}
}

pub(super) fn attach<A: HasUi>(
	ui: &mut Ui<A>,
	node: NodeId,
	animations: Vec<AnimId>,
	track: SpringAnimation,
	seconds: f64,
	callbacks: SpringCallbacks<A>,
) -> SpringRun {
	let mut cancellation = None;
	let mut marker = None;
	if callbacks.perceptual.is_some() || callbacks.settled.is_some() {
		let active = Rc::new(Cell::new(true));
		cancellation = Some(active.clone());
		let callbacks = Rc::new(RefCell::new(callbacks));
		if callbacks.borrow().perceptual.is_some() && seconds > track.duration {
			// An empty effect is a document-time timer owned by the same node.
			// It vanishes with that node, unlike Ui::after's app-owned timer.
			let id = ui.animate_exact(
				node,
				Vec::new(),
				timing(track.duration * 1000.0, TimingFunction::Linear, Fill::None),
			);
			marker = Some(id);
			let (active, callbacks) = (active.clone(), callbacks.clone());
			ui.on_finish(id, move |app| {
				if active.get() && app.ui().contains(node) {
					let callback = callbacks.borrow_mut().perceptual.take();
					if let Some(callback) = callback {
						callback(app);
					}
				}
			});
		}
		let (active, callbacks) = (active, callbacks);
		ui.on_finish(animations[0], move |app| {
			if !active.get() || !app.ui().contains(node) {
				return;
			}
			let callback = callbacks.borrow_mut().perceptual.take();
			if let Some(callback) = callback {
				callback(app);
			}
			// The first callback can remove the node or cancel/retarget the run.
			if !active.get() || !app.ui().contains(node) {
				return;
			}
			let callback = callbacks.borrow_mut().settled.take();
			if let Some(callback) = callback {
				callback(app);
			}
		});
	}
	SpringRun { animations, marker, active: cancellation, track, seconds }
}

#[cfg(test)]
mod tests {
	use stencil_ui::{Tag, css::Property, run_callbacks};

	use super::*;

	struct App {
		ui:     Ui<Self>,
		events: Vec<&'static str>,
		run:    Option<SpringRun>,
	}

	impl HasUi for App {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	fn fixture() -> (App, NodeId) {
		let mut app = App { ui: Ui::new(), events: Vec::new(), run: None };
		let node = app.ui.create(Tag::Div);
		let body = app.ui.body();
		app.ui.append(body, node);
		(app, node)
	}

	fn frame(x: f64, _: f64, _: f64) -> Frame {
		Frame::new().set(Property::Opacity, x.to_string())
	}

	fn callbacks() -> SpringCallbacks<App> {
		SpringCallbacks::default()
			.perceptual(|app: &mut App| app.events.push("perceptual"))
			.settled(|app| app.events.push("settled"))
	}

	fn tick(app: &mut App, ms: f64) {
		app.ui.update(ms);
		run_callbacks(app);
	}

	#[test]
	fn milestones_are_ordered_and_exactly_once_even_after_a_long_frame() {
		let (mut app, node) = fixture();
		let run = SpringAnimation::snappy().run(&mut app.ui, node, Fill::None, frame, callbacks());
		tick(&mut app, 500.0);
		assert_eq!(app.events, ["perceptual"]);
		tick(&mut app, run.duration_ms() + 1.0);
		tick(&mut app, run.duration_ms() + 1000.0);
		assert_eq!(app.events, ["perceptual", "settled"]);
		assert!(!app.ui.has_callbacks());

		let (mut app, node) = fixture();
		let run = SpringAnimation::snappy().run(&mut app.ui, node, Fill::None, frame, callbacks());
		tick(&mut app, run.duration_ms() + 1.0);
		assert_eq!(app.events, ["perceptual", "settled"]);
	}

	#[test]
	fn cancellation_and_removal_suppress_queued_callbacks() {
		for remove in [false, true] {
			let (mut app, node) = fixture();
			let mut run =
				SpringAnimation::snappy().run(&mut app.ui, node, Fill::Both, frame, callbacks());
			// Queue completion before cancellation: guards must also cover
			// callbacks no longer stored in the animation's live effects.
			app.ui.update(run.duration_ms() + 1.0);
			if remove {
				app.ui.remove(node);
			} else {
				run.cancel(&mut app.ui);
			}
			run_callbacks(&mut app);
			assert!(app.events.is_empty());
			assert!(!app.ui.has_callbacks());
		}
	}

	#[test]
	fn perceptual_callback_can_cancel_settle_in_the_same_frame() {
		let (mut app, node) = fixture();
		let callbacks = callbacks().perceptual(|app: &mut App| {
			app.events.push("perceptual");
			if let Some(mut run) = app.run.take() {
				run.cancel(&mut app.ui);
			}
		});
		let run = SpringAnimation::snappy().run(&mut app.ui, node, Fill::Both, frame, callbacks);
		let end = run.duration_ms() + 1.0;
		app.run = Some(run);
		tick(&mut app, end);
		assert_eq!(app.events, ["perceptual"]);
		assert!(!app.ui.has_callbacks());
	}

	#[test]
	fn retarget_preserves_live_position_and_velocity() {
		let (mut app, node) = fixture();
		let mut run =
			SpringAnimation::snappy().run(&mut app.ui, node, Fill::Both, frame, callbacks());
		tick(&mut app, 140.0);
		let before = run.sample(&app.ui);
		assert!(before.v > 0.0);
		run.retarget(
			&mut app.ui,
			node,
			SpringAnimation::smooth().from_state(Spring::at(0.0), 0.0),
			Fill::Both,
			frame,
			SpringCallbacks::default(),
		);
		let after = run.sample(&app.ui);
		assert!((after.x - before.x).abs() < 1e-12);
		assert!((after.v - before.v).abs() < 1e-12);
		tick(&mut app, 3000.0);
		assert!(app.events.is_empty(), "old milestones must not fire after retarget");
	}

	#[test]
	fn reduced_motion_installs_final_state_and_defers_callbacks() {
		let (mut app, node) = fixture();
		app.ui.reduced_motion = true;
		let run = SpringAnimation::bouncy().run(&mut app.ui, node, Fill::Both, frame, callbacks());
		assert_eq!(run.duration_ms(), 0.0);
		assert_eq!(run.sample(&app.ui), Spring::at(1.0));
		assert!(app.events.is_empty());
		run_callbacks(&mut app);
		assert_eq!(app.events, ["perceptual", "settled"]);
	}

	#[test]
	fn negative_bounce_is_overdamped_and_settle_is_a_future_bound() {
		let track = SpringAnimation::new(0.5, -0.5);
		let expected = SpringParams::from_response(0.5, 2.0);
		assert_eq!(track.params, expected);
		let t = track.settling_duration();
		for i in 0..120 {
			let s = track.sample(t + f64::from(i) / 120.0);
			assert!((s.x - 1.0).abs() <= 0.0015);
			assert!(s.v.abs() <= 0.02);
		}
	}
}
