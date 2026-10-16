//! `tern.process.run(argv, opts?, cb)`: runs a program off the VM's thread
//! and hands `cb({status, stdout, stderr, timed_out})` to the owner through
//! [`crate::vm::Vm::ready`] (after calling the VM's wake). Each stream keeps
//! at most 16 MiB. iOS has no processes: `run` raises there.

use std::rc::Rc;

use mlua::{Function, Lua, Table, Value};

use crate::vm::{Awaitable, Cap, Profile, State};

/// How a process ended.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(super) struct Exit {
	/// Exit status; -1 when killed or signaled.
	pub(super) status:    i32,
	/// Captured standard output.
	stdout:               Vec<u8>,
	/// Captured standard error.
	stderr:               Vec<u8>,
	/// Whether `timeout_ms` killed it.
	pub(super) timed_out: bool,
}

/// Installs `tern.process`.
pub(super) fn install(lua: &Lua, tern: &Table, state: &Rc<State>) -> mlua::Result<()> {
	let process = lua.create_table()?;
	let state = Rc::clone(state);
	process.set(
		"run",
		lua.create_function(move |lua, (argv, opts, cb): (Vec<String>, Value, Option<Function>)| {
			state.check(Cap::Process)?;
			let (opts, cb) = super::opts_and_callback(opts, cb).ok_or_else(|| {
				mlua::Error::runtime("tern.process.run(argv, opts?, cb): bad arguments")
			})?;
			let value = if cb.is_none() {
				Some(super::awaitable::hold(lua, &state, "process")?)
			} else {
				None
			};
			let id = match &value {
				Some(value) => value.borrow::<Awaitable>()?.id,
				None => state.id(),
			};
			spawn(&state, &argv, opts.as_ref(), id, cb)?;
			if state.profile == Profile::Carly {
				state.processes.borrow_mut().push((id, argv));
			}
			Ok(value.map_or(Value::Nil, Value::UserData))
		})?,
	)?;
	tern.set("process", process)
}

/// The callback's argument for `exit`.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(super) fn table(lua: &Lua, exit: &Exit) -> mlua::Result<Table> {
	let t = lua.create_table()?;
	t.set("status", exit.status)?;
	t.set("stdout", lua.create_string(&exit.stdout)?)?;
	t.set("stderr", lua.create_string(&exit.stderr)?)?;
	t.set("timed_out", exit.timed_out)?;
	Ok(t)
}

#[cfg(any(target_os = "ios", target_os = "android"))]
fn spawn(
	_state: &Rc<State>,
	_argv: &[String],
	_opts: Option<&Table>,
	_id: u64,
	_cb: Option<Function>,
) -> mlua::Result<()> {
	Err(mlua::Error::runtime("tern.process is not available on iOS"))
}

/// Applies `opts`' `cwd` and `env` to `cmd`; returns its `stdin` and
/// `timeout_ms`.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn options(
	state: &State,
	cmd: &mut std::process::Command,
	opts: &Table,
) -> mlua::Result<(Option<Vec<u8>>, Option<std::time::Duration>)> {
	if let Some(cwd) = opts.get::<Option<String>>("cwd")? {
		cmd.current_dir(state.resolve(&cwd));
	}
	if let Some(env) = opts.get::<Option<Table>>("env")? {
		for pair in env.pairs::<String, String>() {
			let (k, v) = pair?;
			cmd.env(k, v);
		}
	}
	let stdin = opts
		.get::<Option<mlua::LuaString>>("stdin")?
		.map(|s| s.as_bytes().to_vec());
	Ok((stdin, super::timeout(opts)?))
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn spawn(
	state: &Rc<State>,
	argv: &[String],
	opts: Option<&Table>,
	id: u64,
	cb: Option<Function>,
) -> mlua::Result<()> {
	use std::{
		io::{Read, Write},
		process::{Command, Stdio},
		thread,
		time::{Duration, Instant},
	};

	use stencil_thread::{Builder, Qos};

	/// Most bytes kept per stream.
	const CAP: u64 = 16 << 20;

	let (program, args) = argv
		.split_first()
		.ok_or_else(|| mlua::Error::runtime("tern.process.run: argv is empty"))?;
	let mut cmd = Command::new(program);
	// No console window (or Windows Terminal tab) per run from GUI `tern.exe`.
	stencil_platform::console::windowless(&mut cmd);
	cmd.args(args)
		.stdin(Stdio::piped())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped());
	cmd.current_dir(&state.dir);
	let (stdin, timeout) = match opts {
		None => (None, None),
		Some(opts) => options(state, &mut cmd, opts)?,
	};
	cmd.env("TERN_PLUGIN_DATA", &state.data);
	let mut child = cmd
		.spawn()
		.map_err(|e| mlua::Error::runtime(format!("tern.process.run {program}: {e}")))?;

	let input = child.stdin.take();
	let out = child.stdout.take();
	let err = child.stderr.take();
	let read = |pipe: Option<Box<dyn Read + Send>>| {
		Builder::new("tern-plugin-io", Qos::User).spawn(move || {
			let mut kept = Vec::new();
			if let Some(mut pipe) = pipe {
				let _ = pipe.by_ref().take(CAP).read_to_end(&mut kept);
				let _ = std::io::copy(&mut pipe, &mut std::io::sink());
			}
			kept
		})
	};
	let out =
		read(out.map(|p| Box::new(p) as Box<dyn Read + Send>)).map_err(mlua::Error::external)?;
	let err =
		read(err.map(|p| Box::new(p) as Box<dyn Read + Send>)).map_err(mlua::Error::external)?;
	super::off_thread(state, "tern-plugin-process", id, cb, move || {
		if let Some(mut input) = input {
			let bytes = stdin.unwrap_or_default();
			// Without the thread `input` drops here: the program reads EOF.
			if let Err(error) = Builder::new("tern-plugin-stdin", Qos::User).spawn(move || {
				let _ = input.write_all(&bytes);
			}) {
				tracing::warn!(%error, "tern.process.run: cannot start the stdin writer");
			}
		}
		let deadline = timeout.map(|t| Instant::now() + t);
		let mut timed_out = false;
		let status = loop {
			match child.try_wait() {
				Ok(Some(status)) => break status.code().unwrap_or(-1),
				Ok(None) => {},
				Err(_) => break -1,
			}
			if deadline.is_some_and(|d| Instant::now() >= d) {
				timed_out = true;
				let _ = child.kill();
				let _ = child.wait();
				break -1;
			}
			thread::sleep(Duration::from_millis(5));
		};
		let stdout = out.join().unwrap_or_default();
		let stderr = err.join().unwrap_or_default();
		super::Outcome::Process(Exit { status, stdout, stderr, timed_out })
	})
}
