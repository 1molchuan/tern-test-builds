//! The tasks agents of this machine's chats gave other agents
//! ([`Request::Tasks`]): the daemon keeps them and decides on every change
//! ([`Ledger::apply`]), so they outlast windows, a restart and an upgrade.
//!
//! The windows do the work, one at a time for each parent chat: the one
//! that claimed it ([`Ask::Claim`]) while its [`LEASE`] lasts and its
//! connection stands. Claims are not kept across a restart, whose windows
//! all come back on new connections.
//!
//! The file holds prompts still to be sent: it is the user's alone (mode
//! 0600, [`state::write`]), and nothing it holds is ever logged.

use std::{io, path::PathBuf};

use stencil_hash::HashMap;

use super::*;
#[cfg(hosts)]
use crate::session::orchestration::ledger::Start;
use crate::session::orchestration::{
	api::ChatRef,
	ledger::{Ask, Change, LEASE, Ledger, Op, Refused, Told},
};

/// The ledger, its file and who works for whom.
pub(super) struct Tasks {
	/// The tasks.
	ledger: Ledger,
	/// Where they are kept (`None`: nowhere).
	path:   Option<PathBuf>,
	/// The connection working for each parent, and until when.
	leases: HashMap<ChatRef, (u64, Instant)>,
}

impl Tasks {
	/// No tasks yet, kept at `path`.
	pub(super) fn new(path: Option<PathBuf>) -> Self {
		Self { ledger: Ledger::default(), path, leases: HashMap::default() }
	}

	/// Whether the program started with `args` is an agent at work for another
	/// one of this machine, which hears how that ends: its user did not go on in
	/// its chat.
	#[cfg(hosts)]
	pub(super) fn leads(&self, args: &[String]) -> bool {
		args
			.iter()
			.filter_map(|arg| arg.split_once(" --delegated=")?.1.split_whitespace().next())
			.filter_map(Start::decode)
			.any(|start| {
				self.ledger.tasks.iter().any(|task| {
					task.chat.as_str() == start.chat
						&& task.watched
						&& !task.state.ended()
						&& !task.taken
				})
			})
	}

	/// Reads what the daemon before this one kept. A file that does not read
	/// is set aside, so nothing overwrites it.
	pub(super) fn load(&mut self) {
		let Some(path) = &self.path else {
			return;
		};
		let read = std::fs::read(path)
			.and_then(|bytes| serde_json::from_slice(&bytes).map_err(io::Error::other));
		match read {
			Ok(ledger) => {
				self.ledger = ledger;
				self.ledger.prune(state::unix_now_ms());
				tracing::info!(count = self.ledger.tasks.len(), "agent tasks loaded");
			},
			Err(error) if error.kind() == io::ErrorKind::NotFound => {},
			Err(error) => {
				tracing::warn!(path = %path.display(), %error, "cannot load the agent tasks");
				let _ = std::fs::rename(path, path.with_added_extension("bad"));
			},
		}
	}

	/// Writes the file. A failure is logged and mended by the next change.
	fn save(&self) {
		let Some(path) = &self.path else {
			return;
		};
		let saved = serde_json::to_vec(&self.ledger)
			.map_err(io::Error::other)
			.and_then(|bytes| state::write(path, &bytes));
		if let Err(error) = saved {
			tracing::error!(path = %path.display(), %error, "cannot save the agent tasks");
		}
	}

	/// Whether connection `conn` works for `parent` at `now`.
	fn holds(&self, parent: &ChatRef, conn: u64, now: Instant) -> bool {
		self
			.leases
			.get(parent)
			.is_some_and(|&(holder, until)| holder == conn && now < until)
	}

	/// Whether a task of `parent` is yet to be started with what only windows
	/// from [`wire::SETUP_LEVEL`] on read of it.
	fn needs_setups(&self, parent: &ChatRef) -> bool {
		self.ledger.tasks.iter().any(|task| {
			let told = !task.setup.is_empty() || task.resume.is_some();
			task.parent == *parent && !task.state.ended() && task.opens() && !task.delivered && told
		})
	}

	/// Connection `conn` asks to work for `parent` at `now`.
	fn claim(&mut self, parent: ChatRef, conn: u64, now: Instant) -> Result<(), Refused> {
		match self.leases.get(&parent) {
			Some(&(holder, until)) if holder != conn && now < until => Err(Refused::Claimed),
			_ => {
				self.leases.insert(parent, (conn, now + LEASE));
				Ok(())
			},
		}
	}

	/// Connection `conn` asks for change `op` at `now`: saved once made.
	fn change(&mut self, op: Op, conn: u64, now: Instant) -> Result<Change, Refused> {
		if let Some(parent) = op.claimed(&self.ledger)
			&& !self.holds(&parent, conn, now)
		{
			return Err(Refused::Claimed);
		}
		let change = self.ledger.apply(op, state::unix_now_ms())?;
		self.save();
		Ok(change)
	}

	/// Connection `conn` left: the parents it worked for, free again.
	fn left(&mut self, conn: u64) -> Vec<ChatRef> {
		self
			.leases
			.extract_if(|_, (holder, _)| *holder == conn)
			.map(|(parent, _)| parent)
			.collect()
	}
}

impl Daemon {
	/// Client `from`'s request `id` about the tasks. Windows only: a script
	/// asks a window, which knows whose pane it runs in.
	pub(super) fn tasks_request(&mut self, from: u64, id: u64, json: &str) {
		let Some(client) = self
			.clients
			.get_mut(&from)
			.filter(|c| c.conn.ready && c.conn.kind.is_window())
		else {
			return;
		};
		client.offers.tasks = true;
		let older = client.conn.orchestration < wire::SETUP_LEVEL;
		let now = Instant::now();
		let told = match serde_json::from_str::<Ask>(json) {
			Ok(Ask::List) => Ok(Told::All {
				ledger: self.tasks.ledger.clone(),
				os:     Some(std::env::consts::OS.into()),
			}),
			// It would start them without.
			Ok(Ask::Claim { parent }) if older && self.tasks.needs_setups(&parent) => {
				Err(Refused::Claimed)
			},
			Ok(Ask::Claim { parent }) => self.tasks.claim(parent, from, now).map(|()| Told::Done),
			Ok(Ask::Change { change }) => self.tasks.change(change, from, now).map(|change| {
				// Before the answer: who asked holds the outcome once it
				// comes.
				self.tell_tasks(&Told::Changed { change });
				Told::Done
			}),
			Err(error) => {
				tracing::warn!(client = from, line = error.line(), "malformed agent task request");
				Err(Refused::Malformed)
			},
		};
		let told = told.unwrap_or_else(|why| {
			tracing::debug!(client = from, ?why, "agent task change refused");
			Told::Refused { why }
		});
		self.answer_tasks(from, id, &told);
	}

	/// Client `id` left: another window may work in its place at once.
	pub(super) fn tasks_left(&mut self, id: u64) {
		for parent in self.tasks.left(id) {
			self.tell_tasks(&Told::Freed { parent });
		}
	}

	/// Tells every window that asked about the tasks `told`: one of Stencil's
	/// never does, and knows nothing of them ([`wire::ORCHESTRATION`]).
	fn tell_tasks(&self, told: &Told) {
		for (&id, client) in &self.clients {
			if client.conn.ready && client.conn.kind.is_window() && client.offers.tasks {
				self.answer_tasks(id, 0, told);
			}
		}
	}

	/// Sends client `to` `told` as the answer to its request `id` (0: to
	/// none).
	fn answer_tasks(&self, to: u64, id: u64, told: &Told) {
		match serde_json::to_string(told) {
			Ok(json) => self.send(to, &Reply::Tasks { id, json }),
			Err(error) => tracing::error!(%error, "cannot encode the agent tasks"),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::{
		super::tests::{Frames, heard, join},
		*,
	};
	use crate::session::orchestration::{
		api::State,
		ledger::{Mark, Record},
	};

	fn daemon(state: Option<PathBuf>) -> Daemon {
		let (_wakeup, notes) = channel().expect("channel");
		let mut daemon = Daemon::new(Path::new("daemon.sock"), Store::new(state), notes);
		daemon.tasks.load();
		daemon
	}

	fn window(daemon: &mut Daemon, id: u64, version: u32) -> Frames {
		let frames = join(daemon, id);
		daemon.note(Note::Request(id, Request::Hello {
			version,
			identity: None,
			kind: ClientKind::Window,
			window: String::new(),
			fresh: false,
			every: false,
			native: false,
			orchestration: wire::ORCHESTRATION,
		}));
		heard(&frames);
		frames
	}

	fn ask(daemon: &mut Daemon, from: u64, ask: &Ask) {
		let json = serde_json::to_string(ask).unwrap();
		daemon.note(Note::Request(from, Request::Tasks { id: 7, json }));
	}

	fn told(frames: &Frames) -> Vec<(u64, Told)> {
		heard(frames)
			.into_iter()
			.filter_map(|reply| match reply {
				Reply::Tasks { id, json } => Some((id, serde_json::from_str(&json).unwrap())),
				_ => None,
			})
			.collect()
	}

	fn parent() -> ChatRef {
		serde_json::from_str("\"p\"").unwrap()
	}

	fn add() -> Ask {
		let task: Record = serde_json::from_value(serde_json::json!({
			"id": "a", "chat": "c", "parent": "p", "node": "", "cwd": "/work", "agent": "codex",
			"title": "a", "depth": 1, "launch": true, "state": "queued", "turn": 1,
			"prompts": ["go"], "watched": true, "created_ms": 0,
			"updated_ms": state::unix_now_ms(),
		}))
		.unwrap();
		Ask::Change { change: Op::Add { task: Box::new(task) } }
	}

	fn mark() -> Ask {
		Ask::Change { change: Op::Mark { task: "a".into(), turn: 1, mark: Mark::default() } }
	}

	fn claim() -> Ask {
		Ask::Claim { parent: parent() }
	}

	const CLAIMED: Told = Told::Refused { why: Refused::Claimed };

	#[test]
	fn one_window_at_a_time_works_for_a_parent_and_the_next_follows_when_it_leaves() {
		let mut daemon = daemon(None);
		let first = window(&mut daemon, 1, wire::VERSION);
		let second = window(&mut daemon, 2, wire::VERSION);
		// As every window of ours does once it attached.
		ask(&mut daemon, 2, &Ask::List);
		assert!(matches!(&told(&second)[..], [(7, Told::All { .. })]));
		ask(&mut daemon, 1, &add());
		assert!(matches!(&told(&first)[..], [(0, Told::Changed { .. }), (7, Told::Done)]));
		assert!(matches!(&told(&second)[..], [(0, Told::Changed { .. })]));
		ask(&mut daemon, 1, &claim());
		assert_eq!(told(&first), [(7, Told::Done)]);
		ask(&mut daemon, 2, &claim());
		ask(&mut daemon, 2, &mark());
		assert_eq!(told(&second), [(7, CLAIMED), (7, CLAIMED)]);
		assert_eq!(daemon.tasks.ledger.task("a").unwrap().state, State::Queued);
		daemon.note(Note::Gone(1));
		ask(&mut daemon, 2, &claim());
		ask(&mut daemon, 2, &mark());
		assert!(matches!(&told(&second)[..], [
			(0, Told::Freed { .. }),
			(7, Told::Done),
			(0, Told::Changed { .. }),
			(7, Told::Done)
		]));
	}

	#[test]
	fn a_window_that_cannot_read_what_a_task_starts_with_does_not_start_it() {
		let mut daemon = daemon(None);
		let older = window(&mut daemon, 1, wire::VERSION);
		daemon.clients.get_mut(&1).unwrap().conn.orchestration = wire::SETUP_LEVEL - 1;
		let newer = window(&mut daemon, 2, wire::VERSION);
		let Ask::Change { change: Op::Add { mut task } } = add() else {
			unreachable!()
		};
		task.setup.model = Some("large".into());
		ask(&mut daemon, 2, &Ask::Change { change: Op::Add { task } });
		told(&newer);
		ask(&mut daemon, 1, &claim());
		assert_eq!(told(&older), [(7, CLAIMED)]);
		ask(&mut daemon, 2, &claim());
		assert_eq!(told(&newer), [(7, Told::Done)]);
	}

	#[test]
	fn a_called_agent_is_looked_after_until_its_user_goes_on_with_it() {
		let mut daemon = daemon(None);
		let _window = window(&mut daemon, 1, wire::VERSION);
		let start = |chat: &str| {
			let start = Start { chat: chat.into(), ..Start::default() }.encode();
			["-c".to_owned(), format!("tern acp codex --delegated={start}")]
		};
		let leads = |daemon: &Daemon, chat: &str| daemon.tasks.leads(&start(chat));
		assert!(!leads(&daemon, "c"));
		ask(&mut daemon, 1, &add());
		assert!(leads(&daemon, "c") && !leads(&daemon, "d"));
		assert!(
			!daemon
				.tasks
				.leads(&["-c".into(), "tern acp codex --delegated".into()])
		);
		for op in [
			Op::Mark { task: "a".into(), turn: 1, mark: Mark::default() },
			Op::Delivered { task: "a".into(), turn: 1 },
			Op::Follow {
				task:  "a".into(),
				turn:  1,
				mark:  Mark::default(),
				user:  true,
				watch: false,
			},
		] {
			ask(&mut daemon, 1, &claim());
			ask(&mut daemon, 1, &Ask::Change { change: op });
		}
		assert!(!leads(&daemon, "c"));
	}

	#[test]
	fn a_window_is_told_the_machines_system_with_its_tasks() {
		let mut daemon = daemon(None);
		let frames = window(&mut daemon, 1, wire::VERSION);
		ask(&mut daemon, 1, &Ask::List);
		let told = told(&frames);
		let [(7, Told::All { os: Some(os), .. })] = &told[..] else {
			panic!("{told:?}");
		};
		assert_eq!(os, std::env::consts::OS);
	}

	#[test]
	fn a_claim_runs_out_unless_renewed() {
		let mut tasks = Tasks::new(None);
		let start = Instant::now();
		tasks.claim(parent(), 1, start).unwrap();
		tasks.claim(parent(), 1, start + LEASE / 2).unwrap();
		assert_eq!(tasks.claim(parent(), 2, start + LEASE), Err(Refused::Claimed));
		let later = start + LEASE / 2 + LEASE;
		tasks.claim(parent(), 2, later).unwrap();
		assert!(!tasks.holds(&parent(), 1, later));
	}

	#[test]
	fn a_window_that_never_asks_about_tasks_hears_nothing_of_them() {
		let mut daemon = daemon(None);
		// Stencil's, at this very level or a later one.
		let theirs = window(&mut daemon, 1, wire::VERSION);
		let later = window(&mut daemon, 3, wire::VERSION + 7);
		let _ours = window(&mut daemon, 2, wire::VERSION);
		ask(&mut daemon, 2, &add());
		assert!(told(&theirs).is_empty() && told(&later).is_empty());
	}

	#[test]
	fn a_restarted_daemon_keeps_the_tasks_and_frees_the_claims() {
		let dir = tempfile::tempdir().expect("tmp");
		let state = dir.path().join("daemon.state");
		let mut before = daemon(Some(state.clone()));
		let _window = window(&mut before, 1, wire::VERSION);
		ask(&mut before, 1, &add());
		ask(&mut before, 1, &claim());
		ask(&mut before, 1, &mark());
		let kept = before.tasks.ledger.clone();
		assert_eq!(kept.task("a").unwrap().state, State::Starting);
		drop(before);
		let mut after = daemon(Some(state));
		assert_eq!(after.tasks.ledger, kept);
		let next = window(&mut after, 9, wire::VERSION);
		ask(&mut after, 9, &claim());
		assert_eq!(told(&next), [(7, Told::Done)]);
	}

	#[test]
	fn a_file_from_before_tasks_kept_what_was_left_running_loads() {
		let dir = tempfile::tempdir().expect("tmp");
		let path = dir.path().join("tasks");
		// As level 4 wrote a task whose parent was told that it is done.
		let task = serde_json::json!({
			"id": "a", "chat": "c", "parent": "p", "node": "", "cwd": "/work", "agent": "claude",
			"title": "a", "depth": 1, "launch": true, "state": "done", "reason": null, "turn": 1,
			"prompts": [], "interrupt": false,
			"mark": {"prompts": 0, "prompt": null, "reply": null},
			"delivered": true, "stalled": false, "watched": false, "told": "completed",
			"created_ms": state::unix_now_ms(), "updated_ms": state::unix_now_ms(),
			"ended_ms": state::unix_now_ms(),
		});
		let file = serde_json::json!({ "tasks": [task], "wakes": [] });
		std::fs::write(&path, file.to_string()).unwrap();
		let mut tasks = Tasks::new(Some(path.clone()));
		tasks.load();
		let loaded = tasks.ledger.task("a").expect("the task");
		assert_eq!((loaded.state, &loaded.left), (State::Done, &None));
		// Nor does it write what that one would not know.
		tasks.save();
		let saved: serde_json::Value =
			serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
		assert_eq!(saved, file);
	}

	#[test]
	fn an_unreadable_file_is_set_aside() {
		let dir = tempfile::tempdir().expect("tmp");
		let path = dir.path().join("tasks");
		std::fs::write(&path, "{").unwrap();
		let mut tasks = Tasks::new(Some(path.clone()));
		tasks.load();
		assert!(tasks.ledger.tasks.is_empty());
		assert_eq!(std::fs::read(path.with_added_extension("bad")).unwrap(), b"{");
	}

	#[cfg(unix)]
	#[test]
	fn a_daemon_taking_over_in_place_goes_on_with_the_tasks() {
		let dir = tempfile::tempdir().expect("tmp");
		let state = dir.path().join("daemon.state");
		let mut before = daemon(Some(state.clone()));
		let _window = window(&mut before, 1, wire::VERSION);
		ask(&mut before, 1, &add());
		let kept = before.tasks.ledger.clone();
		let packed = before.pack(-1, -1).expect("packs");
		let (_wakeup, notes) = channel().expect("channel");
		let mut next = Daemon::new(Path::new("daemon.sock"), Store::new(Some(state)), notes);
		next.take_over(packed.handoff);
		next.tasks.load();
		assert_eq!(next.tasks.ledger, kept);
	}
}
