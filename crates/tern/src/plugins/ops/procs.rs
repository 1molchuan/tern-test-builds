//! A host's process inventory and signals: Carly's `processes` tool and
//! `inspect object=processes`, read from `app.procs`'s feed for the host.

use std::time::Duration;

use serde_json::{Value, json};
use stencil_carly::Answer;
use web_time::Instant;

use crate::{
	session::hosts::{self, HostId},
	view::{Tern, procs, read::Caps},
};

/// What an inventory request gives now.
pub enum Inventory {
	/// Its answer.
	Now(Answer),
	/// It waits for the host's sampler's first snapshot.
	Wait(ProcessWait),
}

/// A direct tool waiting for a host sampler's first snapshot.
pub struct ProcessWait {
	host:     HostId,
	caps:     Caps,
	deadline: Instant,
	next:     Instant,
}

impl ProcessWait {
	/// Answers when the inventory arrives or the ten-second deadline expires.
	pub fn step(&mut self, app: &mut Tern, now: Instant) -> Option<Answer> {
		let value = procs::inspect(app, self.host, &self.caps);
		if value["sampled"] == true {
			Some(Answer::ok(value.to_string()))
		} else if now >= self.deadline {
			Some(Answer::err("The process sampler did not produce a snapshot within 10 seconds."))
		} else {
			self.next = (now + Duration::from_millis(50)).min(self.deadline);
			None
		}
	}

	/// Whether this inventory needs another poll now.
	pub fn due(&self, now: Instant) -> bool {
		now >= self.next
	}

	/// The next sample poll.
	#[expect(
		clippy::misnamed_getters,
		reason = "the caller's wake-up deadline is the next poll, not the inventory's expiry"
	)]
	pub const fn deadline(&self) -> Instant {
		self.next
	}
}

/// The direct `processes` and `inspect processes` inventory of host `host`
/// (`LOCAL`: this machine's sampler).
pub fn inspect(app: &mut Tern, host: HostId, args: &Value) -> Inventory {
	if let Err(why) = procs::request(app, host) {
		return Inventory::Now(Answer::err(why));
	}
	let caps = Caps::clamp(args);
	let value = procs::inspect(app, host, &caps);
	if value["sampled"] == true {
		return Inventory::Now(Answer::ok(value.to_string()));
	}
	let now = Instant::now();
	Inventory::Wait(ProcessWait {
		host,
		caps,
		deadline: now + Duration::from_secs(10),
		next: now + Duration::from_millis(50),
	})
}

/// Stable machine-readable functional errors shared with the direct tool.
pub fn process_error(kind: &str, message: String, pid: Option<u32>, signal: Option<&str>) -> Value {
	json!({ "kind": kind, "message": message, "pid": pid, "signal": signal })
}

/// Signals a positive PID on host `host`; errors retain the direct tool's
/// error envelope. A remote host signals through its daemon, which reports
/// how it went as a toast.
pub fn signal(app: &mut Tern, host: HostId, args: &Value) -> Result<Value, Value> {
	let Some(pid) = args
		.get("pid")
		.and_then(Value::as_u64)
		.and_then(|pid| u32::try_from(pid).ok())
		.filter(|pid| *pid > 0)
	else {
		return Err(process_error(
			"invalid_input",
			String::from("signal requires a positive u32 process id."),
			None,
			None,
		));
	};
	let name = args
		.get("signal")
		.and_then(Value::as_str)
		.unwrap_or_default();
	let signal = match name {
		"terminate" => stencil_procs::Signal::Terminate,
		"kill" => stencil_procs::Signal::Kill,
		"interrupt" => stencil_procs::Signal::Interrupt,
		"hangup" => stencil_procs::Signal::Hangup,
		"stop" => stencil_procs::Signal::Stop,
		"continue" => stencil_procs::Signal::Continue,
		_ => {
			return Err(process_error(
				"invalid_input",
				format!("Unknown process signal `{name}`."),
				Some(pid),
				Some(name),
			));
		},
	};
	if !hosts::on_this_machine(host) {
		if let Err(why) = procs::request(app, host) {
			return Err(process_error("unsupported", why, Some(pid), Some(name)));
		}
		let process = app
			.procs
			.latest_snapshot(host)
			.and_then(|s| s.procs.iter().find(|p| p.pid == pid))
			.map_or_else(|| format!("Process {pid}"), |p| p.name.clone());
		procs::signal(app, host, vec![(pid, process)], signal);
		return Ok(json!({ "pid": pid, "signal": name, "signaled": true }));
	}
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	let result = stencil_procs::signal(pid, signal);
	#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
	let result: std::io::Result<()> = {
		let _ = signal;
		Err(std::io::Error::new(
			std::io::ErrorKind::Unsupported,
			"Process signaling is unavailable on this platform.",
		))
	};
	match result {
		Ok(()) => {
			app.procs.request_snapshot();
			Ok(json!({ "pid": pid, "signal": name, "signaled": true }))
		},
		Err(error) => {
			let kind = match error.kind() {
				std::io::ErrorKind::NotFound => "not_found",
				std::io::ErrorKind::PermissionDenied => "permission_denied",
				std::io::ErrorKind::Unsupported => "unsupported",
				std::io::ErrorKind::InvalidInput => "invalid_input",
				_ => "os_error",
			};
			Err(process_error(kind, error.to_string(), Some(pid), Some(name)))
		},
	}
}

/// The direct `processes signal` handler on host `host`, sharing Lua's
/// signaling implementation.
pub fn process_signal(app: &mut Tern, host: HostId, args: &Value) -> Answer {
	match signal(app, host, args) {
		Ok(value) => Answer::ok(value.to_string()),
		Err(value) => Answer::err(value.to_string()),
	}
}
