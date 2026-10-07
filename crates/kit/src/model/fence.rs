//! Model fences: the OBJ, PLY and VRML models an assistant writes in
//! ```` ```obj ````, ```` ```ply ```` and ```` ```wrl ```` fences, drawn as 3D
//! figures in place of their source (kit markdown's `figure.m3d`). Images the
//! source embeds (VRML `PixelTexture`) texture the model; a fence loads no
//! files, so maps naming image files leave their materials untextured.
//!
//! A fence's state outlives the DOM rebuilt on each append: it is kept per
//! markdown view root and fence position, like an SVG figure's
//! ([`crate::figure`]), and owns the [`ModelStage`] each rebuild mounts on its
//! new element, so the camera stays where the user left it.
//!
//! - Streaming: a fence still being written parses ([`Input::Partial`]) and
//!   builds its GPU model on a worker thread, at most one job in flight per
//!   fence, the newest source replacing a queued one, and no more often than
//!   every [`STREAM_MS`] once something shows; the last model stays until the
//!   next lands, and a partial that yields nothing keeps it.
//! - Finished: a fence is decided once per source (cached by hash): one that
//!   does not parse, or holds no geometry, is code; one that does shows the
//!   model parsed for that decision, never parsed again.
//! - Results land in the fence's state; a UI timer polling while a job is in
//!   flight shows them on the stage and in the header's facts.
//!   [`settle_models`] waits for pending jobs (offscreen captures): run the
//!   app's callbacks afterwards to show them. wasm32 has no threads: there a
//!   job runs when the poll collects it, one frame after the request.

#[cfg(not(target_arch = "wasm32"))]
use std::thread;
use std::{
	cell::RefCell,
	collections::VecDeque,
	rc::{Rc, Weak},
	sync::Arc,
};

use rustc_hash::FxHashMap;
use stencil_mesh::{Format, Input, Stats, Viewpoint};
use stencil_ui::{HasUi, NodeId, Ui, gfx};

use super::{ModelStage, Wheel, build};
use crate::figure::{STREAM_MS, hash};

/// Height of a model fence's stage, CSS px: `.md .m3d-stage` in
/// `markdown.css` (the window estimates unbuilt fences with it).
pub const HEIGHT: f32 = 320.0;

/// Finished fences' decisions kept for fences mounted again (a view
/// scrolled back into its window, a transcript rebuilt).
const KEEP: usize = 48;

/// A model ready to show: its GPU model and what it holds.
#[derive(Clone)]
struct Shape {
	/// The GPU model.
	model:     Arc<gfx::Model>,
	/// Its primitive counts.
	stats:     Stats,
	/// The author's camera, when the source names one.
	viewpoint: Option<Viewpoint>,
}

/// The model of `text` parsed as `format`, textured by the images it
/// embeds; `None` when it does not parse or holds no geometry.
fn shape(format: Format, text: &str, input: Input) -> Option<Shape> {
	let mesh = stencil_mesh::parse(format, text.as_bytes(), input)
		.inspect_err(
			|e| tracing::debug!(error = %e, bytes = text.len(), "a model fence does not parse"),
		)
		.ok()?;
	(!mesh.is_empty()).then(|| Shape {
		model:     Arc::new(build(&mesh, Vec::new())),
		stats:     mesh.stats,
		viewpoint: mesh.viewpoint,
	})
}

/// One fence's state, kept across rebuilds.
pub struct State {
	/// The fence text it was last built from.
	text:    String,
	/// Its hash with the format: the key of what it shows.
	key:     u64,
	/// The fence's format.
	format:  Format,
	/// The fence is still being written.
	partial: bool,
	/// The stage drawing it.
	stage:   ModelStage,
	/// The header's `span.m3d-facts`.
	facts:   Option<NodeId>,
	/// Key of the source whose model is shown.
	shown:   Option<u64>,
	/// What the shown model holds.
	stats:   Stats,
	/// Id of the job in flight.
	flying:  Option<u64>,
	/// The model a finished job built, not shown yet, and its source's key.
	landed:  Option<(u64, Shape)>,
	/// Key of the last source sent (not sent again).
	tried:   Option<u64>,
	/// When the last job was sent (document ms).
	sent:    f64,
	/// A poll timer is scheduled.
	polling: bool,
}

impl State {
	/// A state with nothing shown.
	fn fresh(format: Format) -> Self {
		Self {
			text: String::new(),
			key: 0,
			format,
			partial: false,
			stage: ModelStage::new(Wheel::Pass),
			facts: None,
			shown: None,
			stats: Stats::default(),
			flying: None,
			landed: None,
			tried: None,
			sent: f64::NEG_INFINITY,
			polling: false,
		}
	}

	/// Shows `shape`, the model of source `key`, on the stage and its counts
	/// in the facts.
	fn show<A: 'static>(&mut self, ui: &mut Ui<A>, key: u64, shape: Shape) {
		self.stage.show(ui, Some(shape.model), shape.viewpoint);
		self.stats = shape.stats;
		self.shown = Some(key);
		if let Some(facts) = self.facts.filter(|&f| ui.contains(f)) {
			ui.set_text(facts, &facts_text(&self.stats));
		}
	}
}

/// A request for the worker.
struct Job {
	/// The job's id.
	id:     u64,
	/// The source's key.
	key:    u64,
	/// The model's format.
	format: Format,
	/// The fence text so far.
	source: Arc<str>,
}

/// A finished job.
struct Done {
	/// The job's id.
	id:    u64,
	/// Its source's key and model; `None` when it yielded nothing.
	shape: Option<(u64, Shape)>,
}

/// Runs a job: parses the partial source and builds its model.
fn run(job: Job) -> Done {
	let _span = tracing::trace_span!("model_fence", bytes = job.source.len()).entered();
	let shape = shape(job.format, &job.source, Input::Partial).map(|s| (job.key, s));
	Done { id: job.id, shape }
}

/// The worker thread's channels.
#[cfg(not(target_arch = "wasm32"))]
struct Worker {
	/// Requests to the worker.
	jobs: kanal::Sender<Job>,
	/// Finished jobs from the worker.
	done: kanal::Receiver<Done>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Worker {
	/// Starts the worker thread.
	fn spawn() -> Self {
		let (jobs, requests) = kanal::unbounded::<Job>();
		let (finished, done) = kanal::unbounded();
		thread::Builder::new()
			.name("stencil-models".to_owned())
			.spawn(move || {
				while let Ok(job) = requests.recv() {
					if finished.send(run(job)).is_err() {
						return;
					}
				}
			})
			.expect("the OS starts the model thread");
		Self { jobs, done }
	}

	/// Queues `job`; `false` when the worker is gone.
	#[expect(clippy::needless_pass_by_ref_mut, reason = "same signature as the wasm32 queue")]
	fn send(&mut self, job: Job) -> bool {
		self.jobs.send(job).is_ok()
	}

	/// The next finished job, waiting for one with `block`.
	#[expect(clippy::needless_pass_by_ref_mut, reason = "same signature as the wasm32 queue")]
	fn recv(&mut self, block: bool) -> Option<Done> {
		if block {
			self.done.recv().ok()
		} else {
			self.done.try_recv().ok().flatten()
		}
	}
}

/// Jobs run on the UI thread when collected (wasm32 has no threads).
#[cfg(target_arch = "wasm32")]
struct Worker {
	/// Jobs not run yet.
	queued: VecDeque<Job>,
}

#[cfg(target_arch = "wasm32")]
impl Worker {
	/// An empty queue.
	const fn spawn() -> Self {
		Self { queued: VecDeque::new() }
	}

	/// Queues `job`.
	fn send(&mut self, job: Job) -> bool {
		self.queued.push_back(job);
		true
	}

	/// Runs the next queued job.
	fn recv(&mut self, _block: bool) -> Option<Done> {
		self.queued.pop_front().map(run)
	}
}

/// The model fences of this (UI) thread.
struct Models {
	/// Parses and builds streamed models.
	worker:  Worker,
	/// Jobs sent and not received yet.
	pending: usize,
	/// The next job id.
	next:    u64,
	/// Fence states by (markdown root, fence position).
	states:  FxHashMap<(NodeId, usize), Rc<RefCell<State>>>,
	/// Finished sources' models by key, `None` for one that is code.
	checked: FxHashMap<u64, Option<Shape>>,
	/// Keys of [`Self::checked`], oldest first.
	order:   VecDeque<u64>,
}

thread_local! {
	static MODELS: RefCell<Models> = RefCell::new(Models {
		worker:  Worker::spawn(),
		pending: 0,
		next:    0,
		states:  FxHashMap::default(),
		checked: FxHashMap::default(),
		order:   VecDeque::new(),
	});
}

impl Models {
	/// Takes finished jobs into their fences' states; with `block`, waits for
	/// every pending one. Returns whether any arrived.
	fn receive(&mut self, block: bool) -> bool {
		let mut any = false;
		loop {
			let waiting = block && self.pending > 0;
			let Some(done) = self.worker.recv(waiting) else {
				if waiting {
					// The worker is gone: nothing pending will arrive.
					self.pending = 0;
				}
				return any;
			};
			self.pending = self.pending.saturating_sub(1);
			if let Some(state) = self
				.states
				.values()
				.find(|s| s.borrow().flying == Some(done.id))
			{
				let mut st = state.borrow_mut();
				st.flying = None;
				// A source that yielded nothing keeps the model shown.
				if let Some(shape) = done.shape {
					st.landed = Some(shape);
				}
			}
			any = true;
		}
	}

	/// Asks the worker for the model of `source`; its job id, `None` when
	/// the worker is gone.
	fn send(&mut self, key: u64, format: Format, source: Arc<str>) -> Option<u64> {
		let id = self.next;
		self.next += 1;
		if !self.worker.send(Job { id, key, format, source }) {
			return None;
		}
		self.pending += 1;
		Some(id)
	}

	/// The model of finished source `text` (key `key`), parsed once per key.
	fn check(&mut self, key: u64, format: Format, text: &str) -> Option<Shape> {
		if let Some(shape) = self.checked.get(&key) {
			return shape.clone();
		}
		let shape = shape(format, text, Input::Complete);
		self.checked.insert(key, shape.clone());
		self.order.push_back(key);
		while self.order.len() > KEEP {
			if let Some(old) = self.order.pop_front() {
				self.checked.remove(&old);
			}
		}
		shape
	}
}

/// Blocks until every model fence job requested so far is done; hosts call
/// it before capturing a frame so every model is in it.
///
/// Returns whether any was pending: the app's callbacks
/// ([`stencil_ui::run_callbacks`]) then show them.
pub fn settle_models() -> bool {
	MODELS.with_borrow_mut(|m| m.receive(true))
}

/// Whether model fence `text` in `format` draws as its code block: finished
/// (not `partial`) and holding no model, decided as [`fence`] decides it
/// (parsed once per source). The markdown window sizes such a fence as the
/// code it shows, not as a stage.
pub fn is_code(format: Format, text: &str, partial: bool) -> bool {
	!partial && MODELS.with_borrow_mut(|m| m.check(hash((format, text)), format, text).is_none())
}

/// What a fence draws as.
pub enum Fence {
	/// A model figure, its state for [`mount`].
	Model(Rc<RefCell<State>>),
	/// Its source, as code: a finished source without a model.
	Code,
}

/// What model fence `text` (in `format`) at position `at` of the markdown
/// view rooted at `root` draws as, `partial` while the fence is still being
/// written. A finished source is decided (parsed) here, once per source; a
/// partial one asks the worker for its model.
pub fn fence<A: HasUi>(
	ui: &mut Ui<A>,
	root: NodeId,
	at: usize,
	format: Format,
	text: &str,
	partial: bool,
) -> Fence {
	let key = hash((format, text));
	let finished = if partial {
		None
	} else {
		match MODELS.with_borrow_mut(|m| m.check(key, format, text)) {
			Some(shape) => Some(shape),
			None => return Fence::Code,
		}
	};
	let state = MODELS.with_borrow_mut(|m| {
		m.states.retain(|(r, _), _| ui.contains(*r));
		let state = m
			.states
			.entry((root, at))
			.or_insert_with(|| Rc::new(RefCell::new(State::fresh(format))));
		// Another model took this place (the source was replaced, not
		// appended to): nothing of the old one stands in.
		let replaced = {
			let st = state.borrow();
			st.format != format || !text.starts_with(st.text.as_str())
		};
		if replaced {
			*state = Rc::new(RefCell::new(State::fresh(format)));
		}
		Rc::clone(state)
	});
	{
		let mut st = state.borrow_mut();
		text.clone_into(&mut st.text);
		st.key = key;
		st.partial = partial;
		if let Some(shape) = finished
			&& st.shown != Some(key)
		{
			st.show(ui, key, shape);
		}
	}
	if partial {
		step(ui, &state);
	}
	Fence::Model(state)
}

/// Makes `stage` draw the model of `state` and `facts` show its counts.
pub fn mount<A: HasUi>(ui: &mut Ui<A>, state: &RefCell<State>, stage: NodeId, facts: NodeId) {
	let mut st = state.borrow_mut();
	st.stage.mount(ui, stage);
	st.facts = Some(facts);
	ui.set_text(facts, &facts_text(&st.stats));
}

/// The stage of `state` (the header's reset button flies it home).
pub fn stage(state: &RefCell<State>) -> ModelStage {
	state.borrow().stage.clone()
}

/// Shows what landed for `state` and sends its newest partial source when
/// due; polls again while a job is in flight or a send waits for its time.
fn step<A: HasUi>(ui: &mut Ui<A>, state: &Rc<RefCell<State>>) {
	MODELS.with_borrow_mut(|m| m.receive(false));
	let mut st = state.borrow_mut();
	// Only a fence still being written shows what landed: a finished one
	// shows the model it was decided with.
	if let Some((key, shape)) = st.landed.take()
		&& st.partial
	{
		st.show(ui, key, shape);
	}
	if st.partial && st.flying.is_none() && st.tried != Some(st.key) && st.shown != Some(st.key) {
		let now = ui.now;
		let due = if st.shown.is_some() {
			st.sent + STREAM_MS
		} else {
			now
		};
		if now < due {
			drop(st);
			schedule(ui, state, due - now);
			return;
		}
		let (key, format, source) = (st.key, st.format, Arc::from(st.text.as_str()));
		if let Some(id) = MODELS.with_borrow_mut(|m| m.send(key, format, source)) {
			st.flying = Some(id);
			st.tried = Some(key);
			st.sent = now;
		}
	}
	if st.flying.is_some() {
		drop(st);
		schedule(ui, state, 0.0);
	}
}

/// Runs [`step`] for `state` after `delay` ms, unless a poll is scheduled.
fn schedule<A: HasUi>(ui: &mut Ui<A>, state: &Rc<RefCell<State>>, delay: f64) {
	if std::mem::replace(&mut state.borrow_mut().polling, true) {
		return;
	}
	let weak: Weak<RefCell<State>> = Rc::downgrade(state);
	ui.after(delay, move |app: &mut A| {
		// A replaced fence's poll ends with it.
		let Some(state) = weak.upgrade() else {
			return;
		};
		state.borrow_mut().polling = false;
		step(app.ui(), &state);
	});
}

/// What a model holds, as a fence header says it: its most numerous kind of
/// primitive, thousands separated (`1,204 triangles`, `8,000 points`);
/// empty before anything arrived.
fn facts_text(stats: &Stats) -> String {
	// Ties go to the later kind: triangles over lines over points.
	let kinds = [(stats.points, "point"), (stats.lines, "line"), (stats.triangles, "triangle")];
	let Some((n, kind)) = kinds
		.into_iter()
		.filter(|&(n, _)| n > 0)
		.max_by_key(|&(n, _)| n)
	else {
		return String::new();
	};
	let digits = n.to_string();
	let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
	for (at, digit) in digits.chars().enumerate() {
		if at > 0 && (digits.len() - at).is_multiple_of(3) {
			grouped.push(',');
		}
		grouped.push(digit);
	}
	let plural = if n == 1 { "" } else { "s" };
	format!("{grouped} {kind}{plural}")
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn facts_name_the_most_numerous_kind() {
		let stats = |triangles, lines, points| Stats { triangles, lines, points, ..Stats::default() };
		assert_eq!(facts_text(&stats(0, 0, 0)), "");
		assert_eq!(facts_text(&stats(1204, 96, 0)), "1,204 triangles");
		assert_eq!(facts_text(&stats(0, 0, 8000)), "8,000 points");
		assert_eq!(facts_text(&stats(0, 96, 12)), "96 lines");
		assert_eq!(facts_text(&stats(1, 0, 0)), "1 triangle");
		assert_eq!(facts_text(&stats(0, 0, 1_234_567)), "1,234,567 points");
	}
}
