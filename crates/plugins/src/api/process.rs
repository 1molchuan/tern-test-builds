//! `tern.process.run(argv, opts?, cb)`: runs a program off the VM's thread
//! and hands `cb({status, stdout, stderr, timed_out})` to the owner through
//! [`crate::vm::Vm::ready`] (after calling the VM's wake). Each stream keeps
//! at most 16 MiB. iOS has no processes: `run` raises there.

use std::{rc::Rc, time::Instant};

use mlua::{Function, Lua, Table, Value};

use crate::vm::{Ready, State};

/// A process that ended on its thread.
pub struct Finished {
	/// The callback's id.
	id:        u64,
	/// When it ended.
	at:        Instant,
	/// Exit status; -1 when killed or signaled.
	status:    i32,
	/// Captured standard output.
	stdout:    Vec<u8>,
	/// Captured standard error.
	stderr:    Vec<u8>,
	/// Whether `timeout_ms` killed it.
	timed_out: bool,
}

/// Installs `tern.process`.
pub(super) fn install(lua: &Lua, tern: &Table, state: &Rc<State>) -> mlua::Result<()> {
	let process = lua.create_table()?;
	let state = Rc::clone(state);
	process.set(
		"run",
		lua.create_function(move |_, (argv, opts, cb): (Vec<String>, Value, Option<Function>)| {
			let (opts, cb) = match (opts, cb) {
				(Value::Function(cb), None) => (None, cb),
				(Value::Table(opts), Some(cb)) => (Some(opts), cb),
				(Value::Nil, Some(cb)) => (None, cb),
				_ => {
					return Err(mlua::Error::runtime(
						"tern.process.run(argv, opts?, cb): bad arguments",
					));
				},
			};
			spawn(&state, &argv, opts.as_ref(), cb)
		})?,
	)?;
	tern.set("process", process)
}

/// The finished processes whose callbacks are still registered.
pub fn finished(lua: &Lua, state: &State) -> Vec<(Instant, Ready)> {
	let done = std::mem::take(&mut *state.finished.lock());
	let mut ready = Vec::with_capacity(done.len());
	for f in done {
		let Some(func) = state.processes.borrow_mut().remove(&f.id) else {
			continue;
		};
		let result = (|| {
			let t = lua.create_table()?;
			t.set("status", f.status)?;
			t.set("stdout", lua.create_string(&f.stdout)?)?;
			t.set("stderr", lua.create_string(&f.stderr)?)?;
			t.set("timed_out", f.timed_out)?;
			Ok::<_, mlua::Error>(t)
		})();
		match result {
			Ok(t) => ready.push((f.at, Ready { hook: "process", func, args: vec![Value::Table(t)] })),
			Err(error) => {
				tracing::warn!(plugin = state.id, %error, "cannot hand a process result to Lua");
			},
		}
	}
	ready
}

#[cfg(target_os = "ios")]
fn spawn(
	_state: &Rc<State>,
	_argv: &[String],
	_opts: Option<&Table>,
	_cb: Function,
) -> mlua::Result<()> {
	Err(mlua::Error::runtime("tern.process is not available on iOS"))
}

/// Applies `opts`' `cwd` and `env` to `cmd`; returns its `stdin` and
/// `timeout_ms`.
#[cfg(not(target_os = "ios"))]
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
	let timeout = opts
		.get::<Option<f64>>("timeout_ms")?
		.filter(|ms| *ms > 0.0)
		.map(|ms| std::time::Duration::from_secs_f64(ms / 1000.0));
	Ok((stdin, timeout))
}

#[cfg(not(target_os = "ios"))]
fn spawn(
	state: &Rc<State>,
	argv: &[String],
	opts: Option<&Table>,
	cb: Function,
) -> mlua::Result<()> {
	use std::{
		io::{Read, Write},
		process::{Command, Stdio},
		thread,
		time::Duration,
	};

	/// Most bytes kept per stream.
	const CAP: u64 = 16 << 20;

	let (program, args) = argv
		.split_first()
		.ok_or_else(|| mlua::Error::runtime("tern.process.run: argv is empty"))?;
	let mut cmd = Command::new(program);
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

	let id = state.id();
	state.processes.borrow_mut().insert(id, cb);
	let finished = std::sync::Arc::clone(&state.finished);
	let wake = std::sync::Arc::clone(&state.wake);
	let input = child.stdin.take();
	let out = child.stdout.take();
	let err = child.stderr.take();
	let read = |pipe: Option<Box<dyn Read + Send>>| {
		thread::Builder::new()
			.name("tern-plugin-io".into())
			.spawn(move || {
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
	thread::Builder::new()
		.name("tern-plugin-process".into())
		.spawn(move || {
			if let Some(mut input) = input {
				let bytes = stdin.unwrap_or_default();
				thread::spawn(move || {
					let _ = input.write_all(&bytes);
				});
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
			finished.lock().push(Finished {
				id,
				at: Instant::now(),
				status,
				stdout,
				stderr,
				timed_out,
			});
			wake();
		})
		.map_err(mlua::Error::external)?;
	Ok(())
}
