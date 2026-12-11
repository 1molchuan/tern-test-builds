//! Deferred app callbacks: timers (DOM `setTimeout`) and animation-finish
//! callbacks (`animation.onfinish`), both on document time.
//!
//! Callbacks receive the whole app mutably, like event handlers. They run in
//! [`run_callbacks`], which the host calls once per frame after
//! [`crate::Document::update`].

use stencil_hash::HashMap;
use stencil_thread::Wake;

use crate::{Ui, anim::AnimId};

/// Access to an app's [`Ui`] from the app itself.
///
/// Library components can attach behavior (a nav group toggling `collapsed`,
/// a toast removing itself) without knowing the app type, and input entry
/// points ([`Ui::handle_input`], [`Ui::dispatch_pending`]) reach the UI
/// between the handlers they run.
pub trait HasUi: Sized + 'static {
	/// The app's UI.
	fn ui(&mut self) -> &mut Ui<Self>;
}

/// Handle to a timer started with [`Ui::after`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TimerId(u64);

/// A boxed one-shot app callback.
type Callback<A> = Box<dyn FnOnce(&mut A)>;

/// A worker-result callback; `true` once handled.
type WorkCallback<A> = Box<dyn FnMut(&mut A) -> bool>;

/// A boxed callback taking a screenshot ([`Ui::screenshot`]).
#[cfg(feature = "capture")]
type ShotCallback<A> = Box<dyn FnOnce(&mut A, crate::gfx::Image)>;

/// Pending timers and finish callbacks of one [`Ui`].
pub(crate) struct Callbacks<A> {
	/// Timers as `(due ms, id, callback)`, unordered.
	timers:   Vec<(f64, u64, Callback<A>)>,
	/// Results to apply on a frame without scheduling frames while they run.
	work:     Vec<WorkCallback<A>>,
	/// Incremental work and the last host refresh on which it ran.
	refresh:  Vec<(u64, WorkCallback<A>)>,
	/// Callbacks waiting for WAAPI animations to finish.
	finish:   HashMap<AnimId, Vec<Callback<A>>>,
	/// Changes waiting for an extension's frame capture
	/// ([`Ui::after_capture`]).
	captured: Vec<Callback<A>>,
	/// Callbacks waiting for a screenshot ([`Ui::screenshot`]).
	#[cfg(feature = "capture")]
	shots:    Vec<ShotCallback<A>>,
	/// Next timer id (ids also order timers that are due at the same time).
	next:     u64,
}

impl<A> Default for Callbacks<A> {
	fn default() -> Self {
		Self {
			timers: Vec::new(),
			work: Vec::new(),
			refresh: Vec::new(),
			finish: HashMap::default(),
			captured: Vec::new(),
			#[cfg(feature = "capture")]
			shots: Vec::new(),
			next: 0,
		}
	}
}

impl<A: 'static> Ui<A> {
	/// Installs the driver's wake for callbacks that wait for worker results.
	pub fn set_work_wake(&mut self, wake: Wake) {
		self.doc.work_wake.set(wake);
	}

	/// Wakes this document for a frame when work arrives from another thread.
	pub fn work_wake(&self) -> Wake {
		Wake::Later(self.doc.work_wake.clone())
	}

	/// Tries `f` on app frames until it returns `true`. The worker must wake
	/// the document when its result arrives; waiting alone requests no frames.
	pub fn after_work(&mut self, f: impl FnMut(&mut A) -> bool + 'static) {
		self.callbacks.work.push(Box::new(f));
	}

	/// Runs one slice of `f` on each subsequent host refresh until it returns
	/// `true`. Unlike timers, these slices progress on a frozen document
	/// timeline; input and forced layout cannot spend the same refresh twice.
	pub fn on_refresh(&mut self, f: impl FnMut(&mut A) -> bool + 'static) {
		let stamp = self.refresh_stamp();
		self.callbacks.refresh.push((stamp, Box::new(f)));
		let now = self.now;
		self.wake_at(now);
	}

	/// Whether paced item binding or an incremental callback needs another
	/// host refresh, even when the document's animation timeline is still.
	pub fn refresh_pending(&self) -> bool {
		self.item_frame_pending() || !self.callbacks.refresh.is_empty()
	}

	/// Runs `f` once document time has advanced `ms` past now (DOM
	/// `setTimeout`).
	pub fn after(&mut self, ms: f64, f: impl FnOnce(&mut A) + 'static) -> TimerId {
		let due = self.now + ms.max(0.0);
		let callbacks = &mut self.callbacks;
		let id = callbacks.next;
		callbacks.next += 1;
		callbacks.timers.push((due, id, Box::new(f)));
		TimerId(id)
	}

	/// Cancels a pending timer (no-op when it already ran).
	pub fn cancel_timer(&mut self, timer: TimerId) {
		self.callbacks.timers.retain(|(_, id, _)| *id != timer.0);
	}

	/// Runs `f` when the WAAPI animation `anim` finishes. Dropped if the
	/// animation is canceled instead.
	pub fn on_finish(&mut self, anim: AnimId, f: impl FnOnce(&mut A) + 'static) {
		self
			.callbacks
			.finish
			.entry(anim)
			.or_default()
			.push(Box::new(f));
	}

	/// Document time (ms) of the earliest app timer ([`Ui::after`],
	/// [`crate::Document::wake_at`]), paint or animation sample, the
	/// focused field's next caret blink, the tooltip delay
	/// ([`crate::input::InputState::tooltip_due`]) and a held touch's long
	/// press ([`crate::input::InputState::long_press_due`]).
	pub fn next_timer_due(&self) -> Option<f64> {
		self.timer_due_with(self.doc.wake)
	}

	/// Earliest app or input deadline, excluding internal motion samples.
	pub fn next_app_timer_due(&self) -> Option<f64> {
		self.timer_due_with(self.doc.app_wake())
	}

	fn timer_due_with(&self, wake: Option<f64>) -> Option<f64> {
		self
			.callbacks
			.timers
			.iter()
			.map(|(due, ..)| *due)
			.chain(wake)
			.chain(crate::input::caret_due(&self.doc))
			.chain(self.doc.input.tooltip_due())
			.chain(self.doc.input.long_press_due())
			.reduce(f64::min)
	}

	/// Runs `then` once no extension waits for a paint to capture the frame
	/// ([`crate::ElementExtension::capture_pending`]), in the first
	/// [`run_callbacks`] after that paint: the change a screen transition
	/// requested just now uncovers.
	pub fn after_capture(&mut self, then: impl FnOnce(&mut A) + 'static) {
		self.callbacks.captured.push(Box::new(then));
	}

	/// Takes a screenshot of the document as the next paint shows it, laid
	/// out by `compose` ([`crate::screenshot`];
	/// [`crate::screenshot::Capture::plain`] for the viewport alone), and
	/// runs `then` with it (in the following [`run_callbacks`]). Native only:
	/// on the web `then` never runs.
	#[cfg(feature = "capture")]
	pub fn screenshot(
		&mut self,
		compose: impl FnOnce(crate::screenshot::Capture) -> crate::screenshot::Composed + 'static,
		then: impl FnOnce(&mut A, crate::gfx::Image) + 'static,
	) {
		if cfg!(wasm) {
			return;
		}
		self.doc.request_screenshot(compose);
		self.callbacks.shots.push(Box::new(then));
	}

	/// Whether a frame can deliver callbacks or queued input events now.
	pub fn frame_callbacks_pending(&self) -> bool {
		self.doc.has_finished()
			|| self.doc.item_frame_due()
			|| self
				.callbacks
				.refresh
				.iter()
				.any(|(at, _)| *at != self.refresh_stamp())
			|| !self.callbacks.captured.is_empty()
			|| self.shots_pending()
			|| self.snapshot_callbacks.pending()
			|| crate::input::callbacks_pending(&self.doc)
			|| self.callbacks.timers.iter().any(|(at, ..)| *at <= self.now)
	}

	/// Whether any timer, finish, capture or screenshot callback is pending.
	pub fn has_callbacks(&self) -> bool {
		!self.callbacks.timers.is_empty()
			|| !self.callbacks.refresh.is_empty()
			|| !self.callbacks.finish.is_empty()
			|| !self.callbacks.captured.is_empty()
			|| self.shots_pending()
			|| self.snapshot_callbacks.pending()
	}

	/// Whether a screenshot callback waits ([`Self::screenshot`]).
	#[cfg(feature = "capture")]
	const fn shots_pending(&self) -> bool {
		!self.callbacks.shots.is_empty()
	}

	/// Whether a screenshot callback waits: never without `capture`.
	#[cfg(not(feature = "capture"))]
	const fn shots_pending(&self) -> bool {
		false
	}
}

/// Runs ready worker callbacks, finish callbacks and timers once per frame
/// after `update`.
///
/// After workers, finish callbacks of animations that finished since the last
/// call run, then every timer due at the current document time (in due order,
/// ties in creation order), then the document's due input timer (a held
/// touch's long press) and the events `update` queued (Scroll events of
/// momentum, snap and smooth scrolls). Timers created by these callbacks run
/// on a later call even when already due, like DOM tasks. Returns whether
/// callbacks that request frames remain pending. Worker callbacks wait for a
/// wake.
pub fn run_callbacks<A: HasUi>(app: &mut A) -> bool {
	if !app.ui().callbacks.work.is_empty() {
		let mut work = std::mem::take(&mut app.ui().callbacks.work);
		work.retain_mut(|f| !f(app));
		work.append(&mut app.ui().callbacks.work);
		app.ui().callbacks.work = work;
	}
	if !app.ui().callbacks.refresh.is_empty() {
		let stamp = app.ui().refresh_stamp();
		let mut refresh = std::mem::take(&mut app.ui().callbacks.refresh);
		refresh.retain_mut(|(last, f)| {
			if *last == stamp {
				return true;
			}
			*last = stamp;
			!f(app)
		});
		refresh.append(&mut app.ui().callbacks.refresh);
		app.ui().callbacks.refresh = refresh;
	}
	let finished = app.ui().take_finished();
	for anim in finished {
		let Some(list) = app.ui().callbacks.finish.remove(&anim) else {
			continue;
		};
		for f in list {
			f(app);
		}
	}
	{
		let ui = app.ui();
		let doc = &ui.doc;
		ui.callbacks
			.finish
			.retain(|anim, _| doc.anim_state(*anim).is_some());
	}
	let now = app.ui().now;
	let mut due = Vec::new();
	{
		let timers = &mut app.ui().callbacks.timers;
		let mut i = 0;
		while i < timers.len() {
			if timers[i].0 <= now {
				due.push(timers.swap_remove(i));
			} else {
				i += 1;
			}
		}
	}
	due.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
	for (_, _, f) in due {
		f(app);
	}
	if !crate::extension::capture_pending(&app.ui().doc) {
		for f in std::mem::take(&mut app.ui().callbacks.captured) {
			f(app);
		}
	}
	#[cfg(feature = "capture")]
	if let Some(image) = app.ui().take_screenshot() {
		for f in std::mem::take(&mut app.ui().callbacks.shots) {
			f(app, image.clone());
		}
	}
	crate::snapshot::run_callbacks(app);
	crate::input::run_due(app);
	crate::settle_items(app);
	let ui = app.ui();
	ui.item_frame_pending() || ui.has_callbacks()
}
