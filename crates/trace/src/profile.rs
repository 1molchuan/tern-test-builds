//! Profiles: spans and events recorded as a Chrome trace (JSON array
//! format), for <https://ui.perfetto.dev> or `chrome://tracing`.
//!
//! [`start`] opens `<log dir>/<role>-<time>-<pid>.trace.json` and lets the
//! recorder see what its directives allow (by default every span and event
//! of our targets, `stencil_*` and the app's, with the app's extra
//! directives, [`Config::with_profile`](crate::Config::with_profile));
//! [`stop`] closes it. `STENCIL_TRACE` starts one at
//! [`init`](crate::init), the control protocol's `trace start` and
//! `trace stop` around an interaction.
//!
//! While nothing records, the recorder's filter declines every callsite, so
//! spans cost what they cost without it. While recording, entering or leaving
//! a span appends a mark to the thread's own buffer (an uncontended lock and
//! a push; a span's fields are formatted once, when it is created); the
//! `stencil-profile` thread turns the marks into JSON every 100 ms. A
//! profile stops by itself at 1 GiB. The ten newest profiles are kept.

use std::{
	fmt::{self, Write as _},
	fs::{self, File},
	io::{self, BufWriter, Write},
	path::{Path, PathBuf},
	sync::{
		Arc, LazyLock,
		atomic::{AtomicU64, Ordering},
	},
	thread,
	time::{Duration, Instant},
};

use parking_lot::{Mutex, RwLock};
use stencil_thread::{Builder, Qos};
use tracing::{
	Metadata, Subscriber,
	field::{Field, Visit},
	level_filters::LevelFilter,
	span::{Attributes, Id, Record},
	subscriber::Interest,
};
use tracing_subscriber::{
	Layer,
	filter::Targets,
	layer::{Context, Filter},
	registry::LookupSpan,
};

use crate::{dependency_level, max_level, native::HOME};

/// Bytes after which a profile stops by itself.
const LIMIT: u64 = 1 << 30;
/// Profiles kept in the log directory (the oldest go when one starts).
const KEEP: usize = 10;
/// How often the writer turns marks into JSON.
const INTERVAL: Duration = Duration::from_millis(100);

/// What a stopped profile wrote.
#[derive(Clone, Debug)]
pub struct Recorded {
	/// The trace file.
	pub path:   PathBuf,
	/// Entries written (span begins and ends, events).
	pub events: u64,
	/// Its size.
	pub bytes:  u64,
}

/// Starts recording what `directives` allow, returning the trace file's
/// path.
///
/// `None` (`STENCIL_TRACE=1`, a bare `trace start`) records every span
/// and event of our targets, the app's extra profile directives and
/// dependencies' warnings.
///
/// # Errors
/// [`init`](crate::init) has not run, there is no log directory, the
/// directives do not parse, a profile is already recording, or the file
/// cannot be created.
pub fn start(directives: Option<&str>) -> Result<PathBuf, String> {
	let home = HOME
		.get()
		.ok_or("diagnostics are not set up (`stencil_trace::init`)")?;
	let dir = home
		.dir
		.as_deref()
		.ok_or_else(|| format!("no log directory (set {})", home.dir_var))?;
	let directives = directives.unwrap_or(home.profile.as_str());
	let filter = directives
		.parse::<Targets>()
		.map_err(|e| format!("{directives:?}: {e}"))?;
	let mut capture = CAPTURE.lock();
	if let Some(open) = capture.as_ref() {
		return Err(format!("already recording to {}", open.path.display()));
	}
	fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
	prune(dir);
	let stamp = jiff::Zoned::now().strftime("%Y%m%d-%H%M%S");
	let path = dir.join(format!("{}-{stamp}-{}.trace.json", home.role, std::process::id()));
	let generation = GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
	let open = Capture::create(path.clone(), &home.role, generation)
		.map_err(|e| format!("{}: {e}", path.display()))?;
	*capture = Some(open);
	drop(capture);
	let dependencies = dependency_level(&filter, &home.ours);
	set_filter(Some(filter));
	crate::native::set_profile_dependencies(Some(dependencies));
	let spawned = Builder::new("stencil-profile", Qos::Background)
		.spawn(move || write_until_stopped(generation));
	if let Err(e) = spawned {
		stop();
		return Err(format!("no writer thread: {e}"));
	}
	Ok(path)
}

/// Stops the recording profile and finishes its file (`None` when none
/// records).
pub fn stop() -> Option<Recorded> {
	set_filter(None);
	crate::native::set_profile_dependencies(None);
	let capture = CAPTURE.lock().take()?;
	Some(capture.finish())
}

/// The file the recording profile writes to.
pub fn recording() -> Option<PathBuf> {
	CAPTURE.lock().as_ref().map(|c| c.path.clone())
}

/// Writes the recording profile's marks so far (the file stays open).
pub(crate) fn flush() {
	let mut capture = CAPTURE.lock();
	if let Some(open) = capture.as_mut() {
		let _ = open.drain();
		let _ = open.out.flush();
	}
}

/// Finishes the recording profile's file as the process exits, leaving the
/// filters alone.
pub(crate) fn close() {
	let capture = CAPTURE.lock().take();
	if let Some(capture) = capture {
		capture.finish();
	}
}

/// The recorder as a layer, behind its filter.
pub(crate) fn layer<S>() -> impl Layer<S>
where
	S: Subscriber + for<'a> LookupSpan<'a>,
{
	Recorder.with_filter(Gate)
}

/// What the recorder sees (`None`: nothing).
static FILTER: RwLock<Option<Targets>> = RwLock::new(None);

/// The open profile.
static CAPTURE: Mutex<Option<Capture>> = Mutex::new(None);

/// Counts profiles, so a writer thread outliving its profile stops.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// The clock marks are taken on.
static ORIGIN: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Every thread that recorded marks.
static LANES: Mutex<Vec<Arc<Lane>>> = Mutex::new(Vec::new());

/// The next [`Lane::tid`].
static NEXT_TID: AtomicU64 = AtomicU64::new(1);

thread_local! {
	/// This thread's lane.
	static LANE: Arc<Lane> = Lane::register();
}

/// Replaces the recorder's filter and has every callsite ask again.
fn set_filter(filter: Option<Targets>) {
	*FILTER.write() = filter;
	// Not under the lock: rebuilding asks `Gate` about every callsite.
	tracing::callsite::rebuild_interest_cache();
}

/// Whether the recorder's filter allows `meta`.
fn allows(meta: &Metadata<'_>) -> bool {
	FILTER
		.read()
		.as_ref()
		.is_some_and(|filter| filter.would_enable(meta.target(), meta.level()))
}

/// The recorder's filter.
struct Gate;

impl<S> Filter<S> for Gate {
	fn enabled(&self, meta: &Metadata<'_>, _: &Context<'_, S>) -> bool {
		allows(meta)
	}

	fn callsite_enabled(&self, meta: &'static Metadata<'static>) -> Interest {
		if allows(meta) {
			Interest::always()
		} else {
			Interest::never()
		}
	}

	fn max_level_hint(&self) -> Option<LevelFilter> {
		Some(FILTER.read().as_ref().map_or(LevelFilter::OFF, max_level))
	}
}

/// Nanoseconds since [`ORIGIN`].
fn now() -> u64 {
	ORIGIN.elapsed().as_nanos() as u64
}

/// One thread's marks.
struct Lane {
	/// The thread's number in the trace.
	tid:   u64,
	/// Its name.
	name:  Box<str>,
	/// Marks not yet written.
	marks: Mutex<Vec<Mark>>,
}

impl Lane {
	/// A lane for the calling thread, listed in [`LANES`].
	fn register() -> Arc<Self> {
		let tid = NEXT_TID.fetch_add(1, Ordering::Relaxed);
		let name = thread::current()
			.name()
			.map_or_else(|| format!("thread {tid}"), str::to_owned);
		let lane = Arc::new(Self { tid, name: name.into(), marks: Mutex::new(Vec::new()) });
		LANES.lock().push(Arc::clone(&lane));
		lane
	}
}

/// Appends `mark` to the calling thread's lane (nothing while the thread
/// is being torn down).
fn push(mark: Mark) {
	let _ = LANE.try_with(|lane| lane.marks.lock().push(mark));
}

/// A span entered or left, or an event.
struct Mark {
	/// When ([`now`]).
	at:   u64,
	/// The callsite.
	meta: &'static Metadata<'static>,
	/// What happened.
	kind: Kind,
}

/// What a [`Mark`] records.
enum Kind {
	/// A span entered, with its fields as JSON members.
	Begin(Option<Arc<str>>),
	/// A span left.
	End,
	/// An event: its message and its other fields as JSON members.
	Event(Box<str>, Box<str>),
}

/// A span's fields as JSON members (`"k":v,…`), kept in its extensions.
struct SpanArgs(Arc<str>);

/// The recorder.
struct Recorder;

impl<S> Layer<S> for Recorder
where
	S: Subscriber + for<'a> LookupSpan<'a>,
{
	fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
		if attrs.fields().is_empty() {
			return;
		}
		let mut args = Args::default();
		attrs.record(&mut args);
		if let Some(span) = ctx.span(id) {
			span.extensions_mut().insert(SpanArgs(args.members.into()));
		}
	}

	fn on_record(&self, id: &Id, values: &Record<'_>, ctx: Context<'_, S>) {
		let Some(span) = ctx.span(id) else { return };
		let mut extensions = span.extensions_mut();
		let mut args = Args::default();
		if let Some(SpanArgs(old)) = extensions.remove::<SpanArgs>() {
			args.members.push_str(&old);
		}
		values.record(&mut args);
		extensions.insert(SpanArgs(args.members.into()));
	}

	fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
		let at = now();
		let meta = event.metadata();
		let mut args = Args::default();
		event.record(&mut args);
		args.key("level");
		quote(&mut args.members, meta.level().as_str());
		let message = args.message.unwrap_or_else(|| meta.name().to_owned());
		push(Mark { at, meta, kind: Kind::Event(message.into(), args.members.into()) });
	}

	fn on_enter(&self, id: &Id, ctx: Context<'_, S>) {
		let at = now();
		let Some(span) = ctx.span(id) else { return };
		let args = span
			.extensions()
			.get::<SpanArgs>()
			.map(|a| Arc::clone(&a.0));
		push(Mark { at, meta: span.metadata(), kind: Kind::Begin(args) });
	}

	fn on_exit(&self, id: &Id, ctx: Context<'_, S>) {
		let at = now();
		let Some(span) = ctx.span(id) else { return };
		push(Mark { at, meta: span.metadata(), kind: Kind::End });
	}
}

/// Fields as JSON members; an event's `message` apart.
#[derive(Default)]
struct Args {
	/// `"k":v,…`.
	members: String,
	/// The event's message.
	message: Option<String>,
}

impl Args {
	/// Starts member `key`.
	fn key(&mut self, key: &str) {
		if !self.members.is_empty() {
			self.members.push(',');
		}
		quote(&mut self.members, key);
		self.members.push(':');
	}
}

impl Visit for Args {
	fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
		let text = format!("{value:?}");
		if field.name() == "message" {
			self.message = Some(text);
		} else {
			self.key(field.name());
			quote(&mut self.members, &text);
		}
	}

	fn record_str(&mut self, field: &Field, value: &str) {
		if field.name() == "message" {
			self.message = Some(value.to_owned());
		} else {
			self.key(field.name());
			quote(&mut self.members, value);
		}
	}

	fn record_i64(&mut self, field: &Field, value: i64) {
		self.key(field.name());
		self
			.members
			.push_str(value.format_into(&mut fmt::NumBuffer::new()));
	}

	fn record_u64(&mut self, field: &Field, value: u64) {
		self.key(field.name());
		self
			.members
			.push_str(value.format_into(&mut fmt::NumBuffer::new()));
	}

	fn record_f64(&mut self, field: &Field, value: f64) {
		self.key(field.name());
		if value.is_finite() {
			let _ = write!(self.members, "{value}");
		} else {
			quote(&mut self.members, &value.to_string());
		}
	}

	fn record_bool(&mut self, field: &Field, value: bool) {
		self.key(field.name());
		let _ = write!(self.members, "{value}");
	}
}

/// Appends `text` to `out` as a JSON string.
fn quote(out: &mut String, text: &str) {
	out.push('"');
	for c in text.chars() {
		match c {
			'"' => out.push_str("\\\""),
			'\\' => out.push_str("\\\\"),
			'\n' => out.push_str("\\n"),
			'\r' => out.push_str("\\r"),
			'\t' => out.push_str("\\t"),
			c if c < ' ' => {
				let _ = write!(out, "\\u{:04x}", c as u32);
			},
			c => out.push(c),
		}
	}
	out.push('"');
}

/// A profile being written.
struct Capture {
	/// The trace file.
	path:       PathBuf,
	/// Its writer.
	out:        BufWriter<File>,
	/// When it started ([`now`]): earlier marks belong to a previous one.
	from:       u64,
	/// The process id entries carry.
	pid:        u32,
	/// Threads whose names were written.
	named:      Vec<u64>,
	/// Entries written.
	events:     u64,
	/// Bytes written.
	bytes:      u64,
	/// Which profile this is ([`GENERATION`]).
	generation: u64,
	/// One entry being formatted.
	entry:      String,
}

impl Capture {
	/// Creates the file at `path` and writes its opening and the process's
	/// name, `role`.
	fn create(path: PathBuf, role: &str, generation: u64) -> io::Result<Self> {
		let out = BufWriter::with_capacity(1 << 20, File::create(&path)?);
		let mut capture = Self {
			path,
			out,
			from: now(),
			pid: std::process::id(),
			named: Vec::new(),
			events: 0,
			bytes: 0,
			generation,
			entry: String::new(),
		};
		capture.out.write_all(b"[")?;
		capture.bytes = 1;
		let pid = capture.pid;
		capture.entry(|e| {
			e.push_str(r#"{"ph":"M","name":"process_name","pid":"#);
			let _ = write!(e, r#"{pid},"args":{{"name":"#);
			quote(e, role);
			e.push_str("}}");
		})?;
		Ok(capture)
	}

	/// Writes one entry that `fill` formats.
	fn entry(&mut self, fill: impl FnOnce(&mut String)) -> io::Result<()> {
		self.entry.clear();
		self
			.entry
			.push_str(if self.events == 0 { "\n" } else { ",\n" });
		fill(&mut self.entry);
		self.out.write_all(self.entry.as_bytes())?;
		self.events += 1;
		self.bytes += self.entry.len() as u64;
		Ok(())
	}

	/// Writes every lane's marks since the last drain.
	fn drain(&mut self) -> io::Result<()> {
		let lanes = {
			let mut lanes = LANES.lock();
			// A finished thread's lane goes once it is empty.
			lanes.retain(|lane| Arc::strong_count(lane) > 1 || !lane.marks.lock().is_empty());
			lanes.clone()
		};
		for lane in lanes {
			let marks = std::mem::take(&mut *lane.marks.lock());
			if marks.is_empty() {
				continue;
			}
			let (pid, tid) = (self.pid, lane.tid);
			if !self.named.contains(&tid) {
				self.named.push(tid);
				self.entry(|e| {
					let _ = write!(
						e,
						r#"{{"ph":"M","name":"thread_name","pid":{pid},"tid":{tid},"args":{{"name":"#
					);
					quote(e, &lane.name);
					e.push_str("}}");
				})?;
			}
			let from = self.from;
			for mark in marks.iter().filter(|mark| mark.at >= from) {
				let ts = mark.at - from;
				let (us, ns) = (ts / 1000, ts % 1000);
				self.entry(|e| {
					let phase = match mark.kind {
						Kind::Begin(_) => "B",
						Kind::End => "E",
						Kind::Event(..) => "i",
					};
					let _ = write!(e, r#"{{"ph":"{phase}","pid":{pid},"tid":{tid},"ts":{us}.{ns:03}"#);
					match &mark.kind {
						Kind::Begin(args) => {
							e.push_str(r#","name":"#);
							quote(e, mark.meta.name());
							e.push_str(r#","cat":"#);
							quote(e, mark.meta.target());
							if let Some(args) = args {
								let _ = write!(e, r#","args":{{{args}}}"#);
							}
						},
						Kind::End => {},
						Kind::Event(message, args) => {
							e.push_str(r#","s":"t","name":"#);
							quote(e, message);
							e.push_str(r#","cat":"#);
							quote(e, mark.meta.target());
							let _ = write!(e, r#","args":{{{args}}}"#);
						},
					}
					e.push('}');
				})?;
			}
		}
		Ok(())
	}

	/// Writes the last marks and closes the file.
	fn finish(mut self) -> Recorded {
		let _ = self.drain();
		let _ = self.out.write_all(b"\n]\n");
		let _ = self.out.flush();
		Recorded { path: self.path, events: self.events, bytes: self.bytes + 3 }
	}
}

/// The writer thread of profile `generation`: drains every [`INTERVAL`]
/// until that profile stops, stopping it when its file fails or passes
/// [`LIMIT`].
fn write_until_stopped(generation: u64) {
	loop {
		thread::sleep(INTERVAL);
		let mut capture = CAPTURE.lock();
		let Some(open) = capture.as_mut().filter(|c| c.generation == generation) else {
			return;
		};
		let failed = open.drain().err();
		if failed.is_none() && open.bytes < LIMIT {
			continue;
		}
		let open = capture.take();
		drop(capture);
		set_filter(None);
		crate::native::set_profile_dependencies(None);
		if let Some(open) = open {
			let path = open.path.clone();
			open.finish();
			if let Some(e) = failed {
				tracing::warn!(path = %path.display(), error = %e, "profile stopped");
			} else {
				tracing::warn!(path = %path.display(), "profile stopped at 1 GiB");
			}
		}
		return;
	}
}

/// Deletes all but the newest `KEEP - 1` profiles in `dir`, making room for
/// one more.
fn prune(dir: &Path) {
	let Ok(entries) = fs::read_dir(dir) else {
		return;
	};
	let mut traces: Vec<(std::time::SystemTime, PathBuf)> = entries
		.filter_map(Result::ok)
		.filter(|entry| entry.file_name().to_string_lossy().ends_with(".trace.json"))
		.filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
		.collect();
	traces.sort_unstable_by_key(|(modified, _)| std::cmp::Reverse(*modified));
	for (_, path) in traces.into_iter().skip(KEEP - 1) {
		let _ = fs::remove_file(path);
	}
}

#[cfg(test)]
mod tests {
	use serde_json::Value;
	use tracing_subscriber::layer::SubscriberExt;

	use super::*;

	/// The only test that records: profiles are process-wide.
	#[test]
	fn a_profile_is_valid_chrome_json() {
		let dir = tempfile::tempdir().expect("dir");
		let _ = HOME.set(crate::native::Home::scratch(dir.path()));
		let dispatch = tracing::Dispatch::new(tracing_subscriber::registry().with(layer()));
		let path = tracing::dispatcher::with_default(&dispatch, || {
			let path = start(Some("stencil_trace=trace")).expect("start");
			assert!(start(None).is_err(), "one profile at a time");
			{
				let _frame = tracing::trace_span!("frame", n = 1_u64, label = "a \"b\"").entered();
				tracing::trace!(bytes = 3_u64, "read");
				let _inner = tracing::trace_span!("paint").entered();
			}
			let worker = dispatch.clone();
			Builder::new("worker", Qos::User)
				.spawn(move || {
					tracing::dispatcher::with_default(&worker, || {
						let _job = tracing::debug_span!("job").entered();
					});
				})
				.expect("spawn")
				.join()
				.expect("join");
			// Filtered out by the directives.
			tracing::trace!(target: "elsewhere", "not recorded");
			let recorded = stop().expect("recording");
			assert_eq!(recorded.path, path);
			assert!(stop().is_none());
			// Stopped: nothing more is recorded.
			let _late = tracing::trace_span!("late").entered();
			path
		});
		let text = fs::read_to_string(&path).expect("trace");
		let entries: Vec<Value> = serde_json::from_str(&text).expect("valid JSON");
		let names: Vec<&str> = entries
			.iter()
			.filter(|e| e["ph"] != "M" && e["ph"] != "E")
			.filter_map(|e| e["name"].as_str())
			.collect();
		assert_eq!(names, ["frame", "read", "paint", "job"]);
		let frame = entries
			.iter()
			.find(|e| e["name"] == "frame")
			.expect("frame");
		assert_eq!(frame["args"]["n"], 1);
		assert_eq!(frame["args"]["label"], "a \"b\"");
		let read = entries.iter().find(|e| e["name"] == "read").expect("read");
		assert_eq!((read["ph"].as_str(), read["args"]["bytes"].as_u64()), (Some("i"), Some(3)));
		// Every lane's begins and ends pair up, and threads are named.
		for tid in entries.iter().filter_map(|e| e["tid"].as_u64()) {
			let count = |ph: &str| {
				entries
					.iter()
					.filter(|e| e["tid"] == tid && e["ph"] == ph)
					.count()
			};
			assert_eq!(count("B"), count("E"), "lane {tid}");
		}
		assert!(
			entries
				.iter()
				.any(|e| e["name"] == "thread_name" && e["args"]["name"] == "worker")
		);
	}

	#[test]
	fn quoting_escapes_json() {
		let mut out = String::new();
		quote(&mut out, "a \"b\"\\\n\u{1}é");
		assert_eq!(out, r#""a \"b\"\\\n\u0001é""#);
	}
}
