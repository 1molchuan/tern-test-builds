//! The `tern` module both contexts share.
//!
//! It holds identity, logging, JSON, base64, time, timers, key-value storage,
//! files, processes, HTTP requests, UI builders and parsers. Contexts add their
//! own members (`tern.block`, `tern.command`, …) to the table `install`
//! returns.
//!
//! Processes run on the shared I/O runtime; owners' blocking work
//! ([`awaitable::Awaitable::off_thread`]) runs on threads of its own and
//! requests on a few shared ones ([`off_thread`]). Results wait in
//! `State::finished` until [`finished`] hands them to the callback or
//! awaitable on the VM's thread.

use std::{
	rc::Rc,
	sync::{Arc, LazyLock},
	time::{Duration, Instant},
};

use mlua::{Function, Lua, Table, Value};
use stencil_thread::{Builder, Qos};

#[cfg(not(any(target_os = "ios", target_os = "android")))]
use crate::vm::children::Exit;
use crate::vm::{Cap, ProcessExit, Profile, Ready, State};

pub(crate) mod awaitable;

mod base64;
mod fetch;
mod fs;
pub mod json;
pub(crate) mod kv;
mod log;
mod parse;
mod process;
pub(crate) mod timer;
mod ui;

/// Longest `timeout_ms` honored (a century): longer ones, `math.huge`
/// included, are this, which no clock overflows adding.
const MAX_TIMEOUT: Duration = Duration::from_hours(100 * 365 * 24);

/// A completed process or request waiting for [`finished`].
pub(crate) struct Finished {
	/// Its callback's id.
	id:      u64,
	/// When it ended.
	at:      Instant,
	/// What it ended with.
	outcome: Outcome,
}

impl Finished {
	/// Child `exit`'s end for its callback or awaitable `id`, ending now.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	pub(crate) fn process(id: u64, exit: Exit) -> Self {
		Self { id, at: Instant::now(), outcome: Outcome::Process(exit) }
	}
}

/// What a process or request ended with.
enum Outcome {
	/// `tern.process.run`'s exit.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	Process(Exit),
	/// `tern.fetch`'s whole response, or why none arrived.
	Fetch(Result<fetch::Answer, ureq::Error>),
	/// An owner's blocking work: bytes (a Lua string), nothing (`nil`) or
	/// why it failed.
	Bytes(Result<Option<Vec<u8>>, String>),
}

/// Builds the `tern` table for the VM `state` belongs to.
pub(crate) fn install(lua: &Lua, state: &Rc<State>) -> mlua::Result<Table> {
	let tern = lua.create_table()?;
	tern.set("context", state.context.name())?;

	let plugin = lua.create_table()?;
	plugin.set("id", state.id.as_str())?;
	plugin.set("name", state.name.as_str())?;
	plugin.set("dir", state.dir.display().to_string())?;
	plugin.set("data", state.data.display().to_string())?;
	tern.set("plugin", plugin)?;

	let runtime = lua.create_table()?;
	runtime.set("os", std::env::consts::OS)?;
	runtime.set("jit", state.jit)?;
	tern.set("runtime", runtime)?;

	tern.set("now", lua.create_function(|_, ()| Ok(now_ms()))?)?;
	let gate = Rc::clone(state);
	tern.set(
		"getenv",
		lua.create_function(move |_, name: String| {
			gate.check(Cap::Env)?;
			Ok(std::env::var(name).ok())
		})?,
	)?;

	log::install(lua, &tern, state)?;
	json::install(lua, &tern)?;
	base64::install(lua, &tern)?;
	timer::install(lua, &tern, state)?;
	awaitable::install(lua, &tern, state)?;
	kv::install(lua, &tern, state)?;
	fs::install(lua, &tern, state)?;
	process::install(lua, &tern, state)?;
	fetch::install(lua, &tern, state)?;
	ui::install(lua, &tern)?;
	parse::install(lua, &tern)?;
	Ok(tern)
}

/// The processes and requests that ended since the last call and whose
/// callbacks are still registered, each with when it ended.
pub(crate) fn finished(lua: &Lua, state: &State) -> Vec<(Instant, Ready)> {
	let done = std::mem::take(&mut *state.finished.lock());
	let mut ready = Vec::with_capacity(done.len());
	for f in done {
		let callback = state.callbacks.borrow_mut().remove(&f.id);
		#[cfg(not(any(target_os = "ios", target_os = "android")))]
		if state.profile == Profile::Carly
			&& let Outcome::Process(exit) = &f.outcome
		{
			state
				.process_outcomes
				.borrow_mut()
				.push((f.id, exit.status == 0 && !exit.timed_out));
		}
		let (hook, result) = match &f.outcome {
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			Outcome::Process(exit) => ("process", process::table(lua, exit)),
			Outcome::Fetch(response) => ("fetch", fetch::table(lua, response)),
			Outcome::Bytes(result) => {
				let value = match result {
					Ok(Some(bytes)) => lua
						.create_string(bytes)
						.map(Value::String)
						.map_err(|error| error.to_string()),
					Ok(None) => Ok(Value::Nil),
					Err(error) => Err(error.clone()),
				};
				awaitable::settle(lua, state, f.id, value);
				continue;
			},
		};
		match result {
			Ok(t) => match callback {
				Some((func, scope)) => {
					ready.push((f.at, Ready { hook, scope, func, args: vec![Value::Table(t)] }));
				},
				None => awaitable::settle(lua, state, f.id, Ok(Value::Table(t))),
			},
			Err(error) => {
				tracing::warn!(plugin = state.id, hook, %error, "cannot hand a result to Lua");
				if callback.is_none() {
					awaitable::settle(lua, state, f.id, Err(error.to_string()));
				}
			},
		}
	}
	ready
}

/// The ends of the processes among `done`, results a VM never took, as
/// `process_exit` events tell them; requests' results are dropped.
pub(crate) fn orphaned(done: Vec<Finished>) -> Vec<ProcessExit> {
	done
		.into_iter()
		.filter_map(|f| match f.outcome {
			#[cfg(not(any(target_os = "ios", target_os = "android")))]
			Outcome::Process(exit) => Some(exit.orphaned()),
			_ => None,
		})
		.collect()
}

/// Work [`off_thread`] hands to a thread: it runs, queues its outcome and
/// wakes the VM's owner.
type Job = Box<dyn FnOnce() + Send>;

/// Runs `work` on a thread `start` provides and registers `cb` for its
/// outcome: the thread queues it in `State::finished` and wakes the VM's
/// owner, which hands it over through [`finished`].
///
/// # Errors
/// When `start` cannot start a thread (`cb` is dropped).
fn off_thread(
	state: &State,
	start: impl FnOnce(Job) -> std::io::Result<()>,
	id: u64,
	cb: Option<Function>,
	work: impl FnOnce() -> Outcome + Send + 'static,
) -> mlua::Result<()> {
	let finished = Arc::clone(&state.finished);
	let wake = state.wake.clone();
	start(Box::new(move || {
		let outcome = work();
		finished
			.lock()
			.push(Finished { id, at: Instant::now(), outcome });
		wake.wake();
	}))
	.map_err(mlua::Error::external)?;
	// Only the VM's thread drains `finished`, so registering after the
	// spawn cannot miss the outcome.
	if let Some(cb) = cb {
		state
			.callbacks
			.borrow_mut()
			.insert(id, (cb, state.callback_scope.get()));
	}
	Ok(())
}

/// [`off_thread`]'s start on a new thread of its own named `name`.
fn thread(name: &str) -> impl FnOnce(Job) -> std::io::Result<()> + '_ {
	move |job| Builder::new(name, Qos::User).spawn(job).map(drop)
}

/// Optional options and callback of a process or fetch call; rejects other
/// shapes.
fn opts_and_callback(
	opts: Value,
	cb: Option<Function>,
) -> Option<(Option<Table>, Option<Function>)> {
	match (opts, cb) {
		(Value::Function(cb), None) => Some((None, Some(cb))),
		(Value::Table(opts), cb) => Some((Some(opts), cb)),
		(Value::Nil, cb) => Some((None, cb)),
		_ => None,
	}
}

/// `opts.timeout_ms` as a duration of at most [`MAX_TIMEOUT`]; `None` when
/// absent or not positive.
///
/// # Errors
/// When `timeout_ms` is not a number.
fn timeout(opts: &Table) -> mlua::Result<Option<Duration>> {
	Ok(opts
		.get::<Option<f64>>("timeout_ms")?
		.filter(|ms| *ms > 0.0)
		.map(|ms| {
			Duration::try_from_secs_f64(ms / 1000.0).map_or(MAX_TIMEOUT, |t| t.min(MAX_TIMEOUT))
		}))
}

/// Milliseconds on a monotonic clock (since the first call in the process).
fn now_ms() -> f64 {
	static START: LazyLock<Instant> = LazyLock::new(Instant::now);
	START.elapsed().as_secs_f64() * 1000.0
}
