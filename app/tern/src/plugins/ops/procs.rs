//! A host's process inventory and signals: Carly's `processes` tool and
//! `inspect object=processes`, read from `app.procs`'s feed for the host.

use std::time::Duration;

use serde_json::{Value, json};
use stencil_os::process::Signal;
use tern_carly::Answer;
use web_time::Instant;

use crate::{
	session::hosts::{self, HostId},
	view::{Tern, procs, read::Caps},
};

/// What an inventory request gives now.
pub enum Inventory {
	/// Its answer.
	Now(Answer),
	/// It waits for a sample with per-process rates ([`procs::Rated`]).
	Wait(ProcessWait),
}

/// A direct tool waiting for a sample with per-process rates.
pub struct ProcessWait {
	host:     HostId,
	caps:     Caps,
	rated:    procs::Rated,
	deadline: Instant,
	next:     Instant,
}

impl ProcessWait {
	/// Answers when the inventory arrives or the ten-second deadline expires.
	pub fn step(&mut self, app: &mut Tern, now: Instant) -> Option<Answer> {
		if self.rated.ready(app, self.host, now) {
			Some(Answer::ok(procs::inspect(app, self.host, &self.caps).to_string()))
		} else if now >= self.deadline {
			Some(Answer::err("The process sampler did not produce a sample within 10 seconds."))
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
	let now = Instant::now();
	let mut rated = procs::Rated::default();
	if rated.ready(app, host, now) {
		return Inventory::Now(Answer::ok(procs::inspect(app, host, &caps).to_string()));
	}
	Inventory::Wait(ProcessWait {
		host,
		caps,
		rated,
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
			stencil_i18n::tr!("cli.plugins_ops_procs.signal_requires_a_positive_u32_process_id")
				.into_owned(),
			None,
			None,
		));
	};
	let name = args
		.get("signal")
		.and_then(Value::as_str)
		.unwrap_or_default();
	let signal = match name {
		"terminate" => Signal::Terminate,
		"kill" => Signal::Kill,
		"interrupt" => Signal::Interrupt,
		"hangup" => Signal::Hangup,
		"stop" => Signal::Stop,
		"continue" => Signal::Continue,
		_ => {
			return Err(process_error(
				"invalid_input",
				stencil_i18n::tr!(
					"cli.plugins_ops_procs.unknown_process_signal",
					name = stencil_i18n::Arg::display(&name),
				),
				Some(pid),
				Some(name),
			));
		},
	};
	if !hosts::on_this_machine(host) {
		if let Err(why) = procs::request(app, host) {
			return Err(process_error("unsupported", why, Some(pid), Some(name)));
		}
		// The process the host's latest sample shows under that id, by its
		// birth too: an id reused since names another and is left alone. One
		// the sample doesn't show can't be confirmed there.
		let Some(target) = app
			.procs
			.latest_snapshot(host)
			.and_then(|s| s.procs.iter().find(|p| p.pid == pid).map(procs::Target::of))
		else {
			return Err(process_error(
				"not_found",
				stencil_i18n::tr!(
					"cli.plugins_ops_procs.the_host_s_latest_sample_doesn_t_show_process",
					pid = stencil_i18n::Arg::display(&pid),
				),
				Some(pid),
				Some(name),
			));
		};
		procs::signal(app, host, vec![target], signal);
		return Ok(json!({ "pid": pid, "signal": name, "signaled": true }));
	}
	// A process this machine's latest sample shows is bound to the birth it
	// shows (an id reused since is left alone; one whose birth wasn't read
	// is refused); an id no sample holds is the caller's own to name, by id.
	#[cfg(desktop)]
	let result = match app.procs.latest_snapshot(host).and_then(|s| {
		s.procs
			.iter()
			.find(|p| p.pid == pid)
			.map(stencil_procs::Identity::of)
	}) {
		Some(who) => stencil_procs::signal_exact(who, signal),
		None => stencil_procs::signal(pid, signal),
	};
	#[cfg(not(desktop))]
	let result: std::io::Result<()> = {
		let _ = signal;
		Err(std::io::Error::new(
			std::io::ErrorKind::Unsupported,
			stencil_i18n::tr!(
				"cli.plugins_ops_procs.process_signaling_is_unavailable_on_this_platform"
			)
			.into_owned(),
		))
	};
	match result {
		Ok(()) => {
			crate::view::procs::Procs::request_snapshot(app);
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

#[cfg(not(desktop))]
fn unsupported() -> Answer {
	Answer::err(
		process_error(
			"unsupported",
			String::from("Process inspection is unavailable on this platform."),
			None,
			None,
		)
		.to_string(),
	)
}

#[cfg(desktop)]
fn clip(text: &str, remaining: &mut usize) -> String {
	let text = crate::view::read::prefix(text, *remaining).to_owned();
	*remaining = remaining.saturating_sub(text.chars().count());
	text
}

#[cfg(desktop)]
const fn proto_str(proto: stencil_procs::SocketProto) -> &'static str {
	match proto {
		stencil_procs::SocketProto::Tcp => "tcp",
		stencil_procs::SocketProto::Tcp6 => "tcp6",
		stencil_procs::SocketProto::Udp => "udp",
		stencil_procs::SocketProto::Udp6 => "udp6",
	}
}

#[cfg(desktop)]
const fn state_str(state: stencil_procs::SocketState) -> &'static str {
	match state {
		stencil_procs::SocketState::Listen => "listen",
		stencil_procs::SocketState::Established => "established",
		stencil_procs::SocketState::CloseWait => "close_wait",
		stencil_procs::SocketState::TimeWait => "time_wait",
		stencil_procs::SocketState::SynSent => "syn_sent",
		stencil_procs::SocketState::FinWait => "fin_wait",
		stencil_procs::SocketState::Other => "other",
	}
}

#[cfg(desktop)]
const fn file_kind_str(kind: stencil_procs::FileKind) -> &'static str {
	match kind {
		stencil_procs::FileKind::File => "file",
		stencil_procs::FileKind::Dir => "dir",
		stencil_procs::FileKind::Socket => "socket",
		stencil_procs::FileKind::Pipe => "pipe",
		stencil_procs::FileKind::Device => "device",
		stencil_procs::FileKind::Other => "other",
	}
}

#[cfg(desktop)]
const fn event_kind_str(kind: stencil_procs::EventKind) -> &'static str {
	match kind {
		stencil_procs::EventKind::CpuSpike => "cpu_spike",
		stencil_procs::EventKind::MemoryPressure => "memory_pressure",
		stencil_procs::EventKind::MemoryJump => "memory_jump",
	}
}

#[cfg(desktop)]
const fn pressure_str(pressure: stencil_procs::Pressure) -> &'static str {
	match pressure {
		stencil_procs::Pressure::Normal => "normal",
		stencil_procs::Pressure::Elevated => "elevated",
		stencil_procs::Pressure::Critical => "critical",
	}
}

#[cfg(desktop)]
fn top_procs_json(top: &[stencil_procs::TopProc], remaining: &mut usize) -> Vec<Value> {
	top.iter()
		.map(|proc| {
			json!({
				"pid": proc.pid,
				"name": clip(&proc.name, remaining),
				"cpu": proc.cpu,
				"memory": proc.memory,
			})
		})
		.collect()
}

/// Lists active TCP and UDP ports on this machine, optionally filtered by
/// `port`, `pid`, `proto`, or `state`, and capped by [`Caps`].
pub fn ports(args: &Value) -> Answer {
	#[cfg(not(desktop))]
	{
		let _ = args;
		unsupported()
	}
	#[cfg(desktop)]
	{
		let port_filter = if let Some(value) = args.get("port").filter(|v| !v.is_null()) {
			let Some(port) = value.as_u64().and_then(|port| u16::try_from(port).ok()) else {
				return Answer::err(
					process_error(
						"invalid_input",
						String::from("ports filter `port` must be an integer between 0 and 65535."),
						None,
						None,
					)
					.to_string(),
				);
			};
			Some(port)
		} else {
			None
		};
		let pid_filter = if let Some(value) = args.get("pid").filter(|v| !v.is_null()) {
			let Some(pid) = value
				.as_u64()
				.and_then(|pid| u32::try_from(pid).ok())
				.filter(|pid| *pid > 0)
			else {
				return Answer::err(
					process_error(
						"invalid_input",
						String::from("ports filter `pid` must be a positive u32 process id."),
						None,
						None,
					)
					.to_string(),
				);
			};
			Some(pid)
		} else {
			None
		};
		let proto_filter = args
			.get("proto")
			.and_then(Value::as_str)
			.map(str::trim)
			.filter(|s| !s.is_empty());
		let state_filter = args
			.get("state")
			.and_then(Value::as_str)
			.map(str::trim)
			.filter(|s| !s.is_empty());

		let caps = Caps::clamp(args);
		let filtered: Vec<_> = stencil_procs::list_ports()
			.into_iter()
			.filter(|entry| {
				port_filter
					.is_none_or(|port| entry.local_port == port || entry.remote_port == Some(port))
					&& pid_filter.is_none_or(|pid| entry.pid == pid)
					&& proto_filter
						.is_none_or(|proto| proto_str(entry.proto).eq_ignore_ascii_case(proto))
					&& state_filter
						.is_none_or(|state| state_str(entry.state).eq_ignore_ascii_case(state))
			})
			.collect();
		let total = filtered.len();
		let from = caps.from.unwrap_or(1).saturating_sub(1).min(total);
		let mut remaining = caps.chars;
		let rows: Vec<_> = filtered
			.into_iter()
			.skip(from)
			.take(caps.rows)
			.map(|entry| {
				json!({
					"pid": entry.pid,
					"proc_name": clip(&entry.proc_name, &mut remaining),
					"proto": proto_str(entry.proto),
					"local_addr": clip(&entry.local_addr, &mut remaining),
					"local_port": entry.local_port,
					"remote_addr": entry.remote_addr.as_deref().map(|addr| clip(addr, &mut remaining)),
					"remote_port": entry.remote_port,
					"state": state_str(entry.state),
				})
			})
			.collect();
		Answer::ok(
			json!({
				"supported": true,
				"first": from + 1,
				"total": total,
				"more": total.saturating_sub(from + rows.len()),
				"ports": rows,
			})
			.to_string(),
		)
	}
}

/// Inspects one process's network ports, capped open file descriptors, total
/// descriptor count and nice priority on this machine.
pub fn detail(args: &Value) -> Answer {
	let Some(pid) = args
		.get("pid")
		.and_then(Value::as_u64)
		.and_then(|pid| u32::try_from(pid).ok())
		.filter(|pid| *pid > 0)
	else {
		return Answer::err(
			process_error(
				"invalid_input",
				String::from("detail requires a positive u32 process id."),
				None,
				None,
			)
			.to_string(),
		);
	};
	#[cfg(not(desktop))]
	{
		let _ = pid;
		unsupported()
	}
	#[cfg(desktop)]
	{
		let caps = Caps::clamp(args);
		let max_files = caps.rows.min(500);
		let Some(detail) = stencil_procs::inspect_process(pid, 0, max_files) else {
			return Answer::err(
				process_error(
					"not_found",
					format!("Process {pid} was not found or could not be inspected."),
					Some(pid),
					None,
				)
				.to_string(),
			);
		};
		let mut remaining = caps.chars;
		let ports_total = detail.ports.len();
		let ports: Vec<_> = detail
			.ports
			.iter()
			.take(caps.rows)
			.map(|entry| {
				json!({
					"proto": proto_str(entry.proto),
					"local_addr": clip(&entry.local_addr, &mut remaining),
					"local_port": entry.local_port,
					"remote_addr": entry.remote_addr.as_deref().map(|addr| clip(addr, &mut remaining)),
					"remote_port": entry.remote_port,
					"state": state_str(entry.state),
				})
			})
			.collect();
		let open_files: Vec<_> = detail
			.open_files
			.iter()
			.take(caps.rows)
			.map(|file| {
				json!({
					"fd": file.fd,
					"kind": file_kind_str(file.kind),
					"path": clip(&file.path, &mut remaining),
				})
			})
			.collect();
		Answer::ok(
			json!({
				"supported": true,
				"pid": detail.pid,
				"nice": detail.nice,
				"ports": ports,
				"ports_total": ports_total,
				"open_files": open_files,
				"open_files_total": detail.open_files_total,
				"open_files_more": detail.open_files_total.saturating_sub(open_files.len()),
			})
			.to_string(),
		)
	}
}

/// Finds processes on this machine holding open descriptors matching `path`,
/// capped by [`Caps`].
pub fn file_locks(args: &Value) -> Answer {
	let path = args
		.get("path")
		.and_then(Value::as_str)
		.map(str::trim)
		.unwrap_or_default();
	if path.is_empty() {
		return Answer::err(
			process_error(
				"invalid_input",
				String::from("file_locks requires a non-empty path."),
				None,
				None,
			)
			.to_string(),
		);
	}
	#[cfg(not(desktop))]
	{
		unsupported()
	}
	#[cfg(desktop)]
	{
		let caps = Caps::clamp(args);
		let locks = stencil_procs::find_file_locks(std::path::Path::new(path));
		let total = locks.len();
		let from = caps.from.unwrap_or(1).saturating_sub(1).min(total);
		let mut remaining = caps.chars;
		let rows: Vec<_> = locks
			.into_iter()
			.skip(from)
			.take(caps.rows)
			.map(|lock| {
				json!({
					"pid": lock.pid,
					"proc_name": clip(&lock.proc_name, &mut remaining),
					"path": clip(&lock.path, &mut remaining),
				})
			})
			.collect();
		Answer::ok(
			json!({
				"supported": true,
				"path": path,
				"first": from + 1,
				"total": total,
				"more": total.saturating_sub(from + rows.len()),
				"locks": rows,
			})
			.to_string(),
		)
	}
}

/// Reads tiered utilization history, notable spike/pressure events and live
/// memory-growth anomalies from this machine's shared process hub, capped by
/// [`Caps`].
pub fn history(args: &Value) -> Answer {
	#[cfg(not(desktop))]
	{
		let _ = args;
		unsupported()
	}
	#[cfg(desktop)]
	{
		let window_secs = args
			.get("window_secs")
			.and_then(Value::as_u64)
			.unwrap_or(3600)
			.clamp(60, 604_800);
		let caps = Caps::clamp(args);
		let hub = stencil_procs::Hub::shared();
		let series = if stencil_procs::synthetic() {
			stencil_procs::synthetic_series(1, window_secs)
		} else {
			hub.history_series(window_secs)
		};
		let anomalies = hub.anomalies();

		let points_total = series.points.len();
		let start = caps.from.map_or_else(
			|| points_total.saturating_sub(caps.rows),
			|from| from.saturating_sub(1).min(points_total),
		);
		let mut remaining = caps.chars;
		let points: Vec<_> = series
			.points
			.iter()
			.skip(start)
			.take(caps.rows)
			.map(|point| {
				json!({
					"ts": point.ts,
					"cpu": point.cpu,
					"memory_used": point.memory_used,
					"memory_total": point.memory_total,
					"swap_used": point.swap_used,
					"gpu": point.gpu,
					"net_rx": point.net_rx,
					"net_tx": point.net_tx,
					"disk_read": point.disk_read,
					"disk_write": point.disk_write,
					"pressure": point.pressure.map(pressure_str),
					"top": top_procs_json(&point.top, &mut remaining),
				})
			})
			.collect();
		let events_total = series.events.len();
		let events: Vec<_> = series
			.events
			.iter()
			.take(caps.rows)
			.map(|event| {
				json!({
					"ts": event.ts,
					"kind": event_kind_str(event.kind),
					"peak": event.peak,
					"summary": clip(&event.summary, &mut remaining),
					"top": top_procs_json(&event.top, &mut remaining),
				})
			})
			.collect();
		let anomalies_total = anomalies.len();
		let anomalies: Vec<_> = anomalies
			.iter()
			.take(caps.rows)
			.map(|anomaly| {
				json!({
					"pid": anomaly.pid,
					"mem_rising": anomaly.mem_rising,
					"mem_delta": anomaly.mem_delta,
				})
			})
			.collect();
		Answer::ok(
			json!({
				"supported": true,
				"window_secs": series.window_secs,
				"first": start + 1,
				"points_total": points_total,
				"points_more": points_total.saturating_sub(points.len()),
				"points": points,
				"events_total": events_total,
				"events": events,
				"anomalies_total": anomalies_total,
				"anomalies": anomalies,
			})
			.to_string(),
		)
	}
}
