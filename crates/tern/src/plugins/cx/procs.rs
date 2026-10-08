//! Local-machine process inventory, signals and sampled profiles for every
//! window VM.

use std::{
	collections::HashSet,
	time::{Duration, Instant},
};

use mlua::{Lua, Table, UserData, UserDataMethods};
use serde_json::{Value, json};
use stencil_carly::Answer;
use stencil_plugins::api::json as lua_json;
use stencil_procs::Proc;

use super::{Shared, borrow, lua_id};
use crate::{
	plugins::pending,
	session::procs::{Column, ProcsBlock},
	view::{
		Tern,
		carly::tools::{Outcome, Pending},
		procs, profiler,
		read::Caps,
	},
};

/// The scoped local process manager exposed as `cx.procs`.
pub(super) struct ProcsCx<'a> {
	/// The window whose sampler and profile blocks the call uses.
	pub(super) app: Shared<'a>,
}

/// A direct tool waiting for the shared sampler's first snapshot.
pub struct ProcessWait {
	caps:     Caps,
	deadline: Instant,
	next:     Instant,
}

impl ProcessWait {
	/// Answers when the inventory arrives or the ten-second deadline expires.
	pub(crate) fn step(&mut self, app: &mut Tern, now: Instant) -> Option<Answer> {
		let value = procs::inspect(app, &self.caps);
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
	pub(crate) fn due(&self, now: Instant) -> bool {
		now >= self.next
	}

	/// The next sample poll.
	#[expect(
		clippy::misnamed_getters,
		reason = "the caller's wake-up deadline is the next poll, not the inventory's expiry"
	)]
	pub(crate) const fn deadline(&self) -> Instant {
		self.next
	}
}

/// The direct `processes` and `inspect processes` inventory, unchanged.
pub fn inspect_processes(app: &mut Tern, args: &Value) -> Outcome {
	if !app.procs.request_snapshot() {
		return Answer::err("Process sampling is unavailable on this platform.").into();
	}
	let caps = Caps::clamp(args);
	let value = procs::inspect(app, &caps);
	if value["sampled"] == true {
		return Answer::ok(value.to_string()).into();
	}
	let now = Instant::now();
	Outcome::Wait(Pending::Processes(ProcessWait {
		caps,
		deadline: now + Duration::from_secs(10),
		next: now + Duration::from_millis(50),
	}))
}

/// Stable machine-readable functional errors shared with the direct tool.
pub fn process_error(kind: &str, message: String, pid: Option<u32>, signal: Option<&str>) -> Value {
	json!({ "kind": kind, "message": message, "pid": pid, "signal": signal })
}

/// Signals a positive local PID; errors retain the direct tool's error
/// envelope.
fn signal(app: &mut Tern, args: &Value) -> Result<Value, Value> {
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
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	let result = stencil_procs::signal(pid, signal);
	#[cfg(any(target_arch = "wasm32", target_os = "ios"))]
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

/// The direct `processes signal` handler, sharing Lua's signaling
/// implementation.
pub fn process_signal(app: &mut Tern, args: &Value) -> Answer {
	match signal(app, args) {
		Ok(value) => Answer::ok(value.to_string()),
		Err(value) => Answer::err(value.to_string()),
	}
}

/// A checked inventory request; text filters are case-insensitive substrings.
#[derive(Default)]
struct Query {
	block:  ProcsBlock,
	name:   Option<String>,
	user:   Option<String>,
	cwd:    Option<String>,
	limit:  usize,
	pid:    Option<u32>,
	parent: Option<u32>,
}

impl Query {
	fn parse(options: Option<Table>) -> mlua::Result<Self> {
		let mut query = Self { block: ProcsBlock::new(), limit: 100, ..Self::default() };
		if let Some(options) = options {
			if options.contains_key("port")? {
				return Err(mlua::Error::runtime(
					"port filtering is unavailable: the sampler has no ports",
				));
			}
			if let Some(sort) = options.get::<Option<String>>("sort")? {
				query.block.sort = Column::from_code(&sort)
					.ok_or_else(|| mlua::Error::runtime(format!("unknown process sort `{sort}`")))?;
				query.block.descending = query.block.sort.descends();
			}
			query.block.descending = options
				.get::<Option<bool>>("descending")?
				.unwrap_or(query.block.descending);
			query.block.tree = options.get::<Option<bool>>("tree")?.unwrap_or(false);
			query.limit = options.get::<Option<usize>>("limit")?.unwrap_or(100);
			if !(1..=5000).contains(&query.limit) {
				return Err(mlua::Error::runtime("process limit must be 1..5000"));
			}
			query.name = options
				.get::<Option<String>>("name")?
				.map(|s| s.to_lowercase());
			query.user = options
				.get::<Option<String>>("user")?
				.map(|s| s.to_lowercase());
			query.cwd = options
				.get::<Option<String>>("cwd")?
				.map(|s| s.to_lowercase());
		}
		Ok(query)
	}

	fn matches(&self, p: &Proc) -> bool {
		let has = |text: &str, filter: &Option<String>| {
			filter
				.as_ref()
				.is_none_or(|filter| text.to_lowercase().contains(filter))
		};
		self.pid.is_none_or(|pid| pid == p.pid)
			&& self.parent.is_none_or(|parent| p.parent == Some(parent))
			&& has(&p.name, &self.name)
			&& self
				.user
				.as_ref()
				.is_none_or(|_| p.user.as_deref().is_some_and(|s| has(s, &self.user)))
			&& self.cwd.as_ref().is_none_or(|_| {
				p.cwd
					.as_ref()
					.is_some_and(|s| has(&s.to_string_lossy(), &self.cwd))
			})
	}

	fn rows(&self, processes: &[Proc]) -> Vec<procs::table::Row> {
		procs::table::arrange_selected(
			processes,
			self.block,
			procs::table::Selection {
				matched:  processes.iter().map(|p| self.matches(p)).collect(),
				filtered: true,
			},
			&HashSet::new(),
		)
	}
}

/// One process's complete sampled details, without copying its command before
/// serialization.
fn process(p: &Proc) -> Value {
	json!({
		"pid": p.pid, "parent": p.parent, "name": p.name, "executable": p.exe,
		"cwd": p.cwd, "command": p.cmd, "user": p.user,
		"state": format!("{:?}", p.state).to_lowercase(), "cpu": p.cpu,
		"memory": p.memory, "gpu": p.gpu, "gpu_memory": p.gpu_memory,
		"threads": p.threads, "started": p.started,
		"disk_read": p.disk_read, "disk_write": p.disk_write,
	})
}

/// Whether an inventory returns its first match or a capped list.
enum Selection {
	One,
	List,
}

/// Holds a request while the shared background sampler obtains its first
/// inventory.
fn inventory(
	lua: &Lua,
	app: &mut Tern,
	query: Query,
	selection: Selection,
) -> mlua::Result<mlua::AnyUserData> {
	if !app.procs.request_snapshot() {
		return Err(mlua::Error::runtime("Process sampling is unavailable on this platform."));
	}
	pending::hold(
		lua,
		app,
		"process inventory",
		Some(Instant::now() + Duration::from_secs(10)),
		Box::new(move |app, _| {
			let snapshot = app.procs.latest_snapshot()?;
			let rows = query.rows(&snapshot.procs);
			if matches!(selection, Selection::One) {
				return Some(Ok(rows
					.first()
					.map_or(Value::Null, |row| process(&snapshot.procs[row.at]))));
			}
			let total = rows.len();
			let processes: Vec<Value> = rows
				.iter()
				.take(query.limit)
				.map(|row| {
					let mut p = process(&snapshot.procs[row.at]);
					p["depth"] = json!(row.depth);
					p["context"] = json!(row.context);
					p
				})
				.collect();
			Some(Ok(json!({ "local": true, "sample": snapshot.seq, "total": total,
				"more": total.saturating_sub(processes.len()), "processes": processes })))
		}),
	)
}

/// A positive process id, never a process group or truncated Luau number.
fn pid(value: i64) -> mlua::Result<u32> {
	u32::try_from(value)
		.ok()
		.filter(|pid| *pid > 0)
		.ok_or_else(|| mlua::Error::runtime("requires a positive u32 process id"))
}

impl UserData for ProcsCx<'_> {
	fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
		methods.add_method("list", |lua, cx, options: Option<Table>| {
			let query = Query::parse(options)?;
			let mut app = borrow(&cx.app)?;
			inventory(lua, &mut app, query, Selection::List)
		});
		methods.add_method("find", |lua, cx, spec: mlua::Value| {
			let mut query = Query::parse(None)?;
			match spec {
				mlua::Value::Integer(n) => query.pid = Some(pid(n)?),
				mlua::Value::Number(n) if n.fract() == 0.0 && n > 0.0 && n <= f64::from(u32::MAX) => {
					query.pid = Some(n as u32);
				},
				mlua::Value::String(s) => query.name = Some(s.to_str()?.to_lowercase()),
				_ => return Err(mlua::Error::runtime("find takes a process name or positive PID")),
			}
			let mut app = borrow(&cx.app)?;
			inventory(lua, &mut app, query, Selection::One)
		});
		methods.add_method("children", |lua, cx, parent: i64| {
			let mut query = Query::parse(None)?;
			query.parent = Some(pid(parent)?);
			query.limit = 5000;
			let mut app = borrow(&cx.app)?;
			inventory(lua, &mut app, query, Selection::List)
		});
		methods.add_method("signal", |lua, cx, (id, name): (i64, String)| {
			let args = json!({ "pid": id, "signal": name });
			let mut app = borrow(&cx.app)?;
			let value =
				signal(&mut app, &args).map_err(|error| mlua::Error::runtime(error.to_string()))?;
			lua_json::from_json(lua, &value)
		});
		methods.add_method("open", |_, cx, ()| {
			let mut app = borrow(&cx.app)?;
			let id = app.session.new_procs();
			app.render();
			Ok(lua_id(id))
		});
		methods.add_method("profile", |lua, cx, (id, options): (i64, Option<Table>)| {
			let pid = pid(id)?;
			let seconds = options
				.as_ref()
				.map(|o| o.get::<Option<u32>>("seconds"))
				.transpose()?
				.flatten()
				.unwrap_or(profiler::SECONDS);
			if !(1..=3600).contains(&seconds) {
				return Err(mlua::Error::runtime("profile seconds must be 1..3600"));
			}
			let mut app = borrow(&cx.app)?;
			let name = app
				.procs
				.latest_snapshot()
				.and_then(|s| s.procs.iter().find(|p| p.pid == pid))
				.map_or_else(|| format!("Process {pid}"), |p| p.name.clone());
			let pane =
				profiler::record_for(&mut app, pid, &name, seconds).map_err(mlua::Error::runtime)?;
			let deadline = Instant::now() + Duration::from_secs(u64::from(seconds) + 120);
			pending::hold(
				lua,
				&mut app,
				"process profile",
				Some(deadline),
				Box::new(move |app, _| {
					if app.session.pane(pane).is_none() {
						return Some(Err(format!("profile block {pane} closed")));
					}
					let mut value = profiler::read(app, pane, &Caps::default());
					match value["show"].as_str() {
						Some("ready") => {
							value["pane"] = json!(lua_id(pane));
							Some(Ok(value))
						},
						Some("failed") => Some(Err(value["error"].to_string())),
						Some("interrupted") => Some(Err(String::from("profile recording interrupted"))),
						_ => None,
					}
				}),
			)
		});
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn fixture(pid: u32, parent: Option<u32>, name: &str, cpu: f32) -> Proc {
		Proc {
			pid,
			parent,
			name: name.into(),
			exe: None,
			cwd: Some("/work/stencil".into()),
			cmd: vec![],
			user: Some("alice".into()),
			state: stencil_procs::State::Running,
			cpu,
			memory: 0,
			gpu: None,
			gpu_memory: None,
			disk_read: 0,
			disk_write: 0,
			threads: None,
			started: 0,
		}
	}

	#[test]
	fn procs_filters_preserve_ancestors_and_sort_siblings() {
		let processes = vec![
			fixture(1, None, "shell", 0.0),
			fixture(2, Some(1), "rustc", 20.0),
			fixture(3, Some(1), "rustc", 80.0),
		];
		let query = Query {
			block: ProcsBlock { tree: true, ..ProcsBlock::new() },
			name: Some("rust".into()),
			user: Some("ali".into()),
			cwd: Some("stencil".into()),
			limit: 2,
			..Query::default()
		};
		let rows = query.rows(&processes);
		assert_eq!(
			rows
				.iter()
				.map(|r| (processes[r.at].pid, r.depth, r.context))
				.collect::<Vec<_>>(),
			vec![(1, 0, true), (3, 1, false), (2, 1, false)]
		);
	}

	#[test]
	fn procs_children_are_immediate_and_missing_pid_is_empty() {
		let processes = vec![
			fixture(1, None, "shell", 0.0),
			fixture(2, Some(1), "cargo", 1.0),
			fixture(3, Some(2), "rustc", 80.0),
		];
		let query = Query { parent: Some(1), ..Query::default() };
		assert_eq!(
			query
				.rows(&processes)
				.iter()
				.map(|r| processes[r.at].pid)
				.collect::<Vec<_>>(),
			vec![2]
		);
		assert!(
			Query { pid: Some(9), ..Query::default() }
				.rows(&processes)
				.is_empty()
		);
	}

	#[test]
	fn procs_invalid_pid_and_options_are_rejected() {
		assert!(pid(0).is_err());
		assert!(pid(-1).is_err());
		assert!(pid(i64::from(u32::MAX) + 1).is_err());
		let lua = Lua::new();
		for json in [
			json!({ "sort": "bogus" }),
			json!({ "limit": 0 }),
			json!({ "limit": 5001 }),
			json!({ "port": 80 }),
		] {
			let mlua::Value::Table(options) = lua_json::from_json(&lua, &json).unwrap() else {
				panic!("expected table")
			};
			assert!(Query::parse(Some(options)).is_err());
		}
	}
}
