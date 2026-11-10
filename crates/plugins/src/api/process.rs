//! `tern.process.run(argv, opts?, cb)`: runs a program off the VM's thread
//! and hands `cb({status, stdout, stderr, timed_out})` to the owner through
//! [`crate::vm::Vm::ready`] (after calling the VM's wake). Each stream keeps
//! at most 16 MiB. iOS has no processes: `run` raises there.
//!
//! The child belongs to the plugin's [`Children`](crate::vm::Children), not
//! to the VM: when the VM is gone by the time it ends (a reload, a daemon
//! handover), its end reaches the plugin's newest VM as a `process_exit`
//! event instead.

use std::rc::Rc;

use mlua::{Function, Lua, Table, Value};

#[cfg(not(any(target_os = "ios", target_os = "android")))]
use crate::vm::children::Exit;
use crate::vm::{Awaitable, Cap, Profile, State};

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
	t.set("stdout", lua.create_string(exit.stdout.head())?)?;
	t.set("stderr", lua.create_string(exit.stderr.head())?)?;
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
	use std::process::{Command, Stdio};

	use stencil_thread::Qos;
	use tokio::{io::AsyncWriteExt as _, time::Instant};

	#[cfg(unix)]
	use crate::vm::children::Running;
	use crate::vm::children::{Capture, read};

	/// Most bytes a callback gets of each stream.
	const CAP: usize = 16 << 20;

	let (program, args) = argv
		.split_first()
		.ok_or_else(|| mlua::Error::runtime("tern.process.run: argv is empty"))?;
	let mut cmd = Command::new(program);
	// No console window (or Windows Terminal tab) per run from GUI `tern.exe`.
	stencil_sys::console::windowless(&mut cmd);
	cmd.args(args)
		.stdin(Stdio::piped())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped());
	cmd.current_dir(&state.dir);
	for (name, value) in state.process_env.borrow().iter() {
		cmd.env(name, value);
	}
	let (stdin, timeout) = match opts {
		None => (None, None),
		Some(opts) => options(state, &mut cmd, opts)?,
	};
	cmd.env("TERN_PLUGIN_DATA", &state.data);
	let mut cmd = tokio::process::Command::from(cmd);
	let mut child = {
		let _runtime = stencil_io::io(Qos::User).enter();
		cmd.spawn()
			.map_err(|e| mlua::Error::runtime(format!("tern.process.run {program}: {e}")))?
	};
	let pid = child.id().unwrap_or_default();
	let input = child.stdin.take();
	let mut out = child.stdout.take();
	let mut err = child.stderr.take();
	let deadline = timeout.map(|timeout| Instant::now() + timeout);
	let (children, origin) = state.children();
	#[cfg(unix)]
	let stopped = children.watch(pid);

	stencil_io::io(Qos::User).spawn(async move {
		let (mut out_seen, mut err_seen) = (Capture::new(CAP), Capture::new(CAP));
		let drive = async {
			let write = async move {
				if let Some(mut input) = input {
					let _ = input.write_all(&stdin.unwrap_or_default()).await;
				}
			};
			let wait = async {
				let result = match deadline {
					Some(at) => {
						if let Ok(result) = tokio::time::timeout_at(at, child.wait()).await {
							result
						} else {
							let _ = child.kill().await;
							let _ = child.wait().await;
							return (-1, true);
						}
					},
					None => child.wait().await,
				};
				(result.ok().and_then(|status| status.code()).unwrap_or(-1), false)
			};
			let complete = async {
				tokio::join!(read(out.as_mut(), &mut out_seen), read(err.as_mut(), &mut err_seen), wait)
			};
			tokio::pin!(complete);
			// Cancel pending stdin writes once the child exits and both outputs
			// are drained.
			let ((), (), ended) = tokio::select! {
				() = write => complete.await,
				result = &mut complete => result,
			};
			ended
		};
		#[cfg(unix)]
		let ended = tokio::select! {
			biased;
			Ok(reply) = stopped => Err(reply),
			ended = drive => Ok(ended),
		};
		#[cfg(unix)]
		let (status, timed_out) = match ended {
			Ok(ended) => ended,
			Err(reply) => {
				let _ = reply.send(Running {
					pid,
					stdout: out.and_then(|pipe| pipe.into_owned_fd().ok()),
					stderr: err.and_then(|pipe| pipe.into_owned_fd().ok()),
					timeout: deadline.map(|at| at.saturating_duration_since(Instant::now())),
					stdout_tail: out_seen.tail(),
					stderr_tail: err_seen.tail(),
				});
				// The image the handover `exec`s reaps it: dropped, the child
				// would be tokio's orphan, which it reaps first.
				std::mem::forget(child);
				return;
			},
		};
		#[cfg(not(unix))]
		let (status, timed_out) = drive.await;
		children.finish(origin, id, Exit {
			pid,
			status,
			stdout: out_seen,
			stderr: err_seen,
			timed_out,
		});
	});
	// Only the VM's thread drains `finished`, so registering after the spawn
	// cannot miss the outcome.
	if let Some(cb) = cb {
		state
			.callbacks
			.borrow_mut()
			.insert(id, (cb, state.callback_scope.get()));
	}
	Ok(())
}
