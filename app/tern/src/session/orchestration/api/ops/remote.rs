//! What the agents of a remote machine may ask of this window.
//!
//! A machine the window is attached to is not this one: whoever has it, or
//! any program there that reaches its daemon, can say anything. Its control
//! lines are dropped (`session::control`); this is the one thing it may ask,
//! an [`Operation`] about its own agents' tasks, and nothing in it is taken
//! at its word:
//!
//! - The machine is the one whose link the question came over. It names a pane
//!   by its own number, which can mean no other machine's.
//! - What it may do is decided on the operation as it was read
//!   ([`Session::remote_operation`]), each named, so a new one is refused until
//!   someone decides on it.
//! - A caller's tasks are those its own machine's ledger has under its chat. Of
//!   anything else it does not even learn whether it exists.
//! - Other machines, this one included, are the user's to allow, and those kept
//!   from other devices are not there at all ([`Session::may_reach`]).
//!
//! Its ledger can still be written past all of this, so what the window does
//! for a task is checked again as it does it (`orchestration::tasks`).

use serde_json::{Value, json};

use super::*;
use crate::daemon::{agents::Operation, client::Client};

/// A question of an agent on another machine.
pub(in crate::session) struct Inquiry {
	/// The daemon's id for it.
	pub call: u64,
	/// The pane the agent runs in, by the daemon's number.
	pub pane: u64,
	/// The [`Operation`], as JSON.
	pub op:   String,
	/// The connection it came over.
	pub conn: u64,
}

impl Session {
	/// Tells remote host `host`'s daemon, as the window attaches, that the
	/// window answers its agents.
	#[cfg(desktop)]
	pub(in crate::session) fn offer_delegates(host: HostId, client: &Client) {
		if host != LOCAL {
			client.take_delegates();
		}
	}

	/// Answers `question`, which came over `client`, host `host`'s link.
	pub(in crate::session) fn answer_delegate(
		&mut self,
		host: HostId,
		client: &Client,
		question: Inquiry,
	) {
		let Inquiry { call, pane, op, conn } = question;
		if client.conn_id() != conn {
			return;
		}
		let reply = match self.remote_operation(host, pane, &op) {
			Ok(result) => json!({ "ok": true, "result": result }),
			Err(error) => {
				tracing::debug!(host, pane, "refused a remote agent");
				json!({ "ok": false, "error": error })
			},
		};
		client.answer_delegate(call, reply.to_string());
	}

	/// Carries out `op` (JSON) for the agent in pane `pane` of remote host
	/// `host`, as far as it may.
	///
	/// # Errors
	/// Why not, for the agent.
	pub(in crate::session::orchestration) fn remote_operation(
		&mut self,
		host: HostId,
		pane: u64,
		op: &str,
	) -> Result<Value, String> {
		// This machine's agents ask over the control relay, which knows them.
		if host == LOCAL || hosts::native(pane) != pane {
			return Err(Error::NoChat.to_string());
		}
		let op: Operation = serde_json::from_str(op).map_err(|error| error.to_string())?;
		op.check()?;
		let me = chat_ref(self, hosts::tagged(host, pane)).map_err(|error| error.to_string())?;
		operate(self, host, &me, op).map_err(|error| error.to_string())
	}
}

/// Carries out `op` for `home`'s chat `me`.
fn operate(
	session: &mut Session,
	home: HostId,
	me: &ChatRef,
	op: Operation,
) -> Result<Value, Error> {
	let task = match op {
		Operation::Hosts => return Ok(json!(nodes_for(session, home))),
		Operation::Tasks { parent } => {
			if let Some(parent) = parent.filter(|p| !names(p, me.as_str())) {
				return Err(Error::NotYours(parent));
			}
			let mut tasks: Vec<Task> = mine(session, home, me)
				.map(|(_, task)| seen_from(session, home, task, session.task_view(home, task)))
				.collect();
			tasks.sort_by(|a, b| (a.created_ms, &a.id).cmp(&(b.created_ms, &b.id)));
			return Ok(json!(tasks));
		},
		Operation::Read(spec) => {
			let task = own(session, home, me, &spec)?;
			let mut read = reading(session, home, &task);
			read.task = seen_from(session, home, &task, read.task);
			return Ok(json!(read));
		},
		Operation::History { spec, turns } => {
			let task = own(session, home, me, &spec)?;
			let mut history = task_history(session, home, &task, turns)?;
			history.task = history
				.task
				.map(|view| seen_from(session, home, &task, view));
			return Ok(json!(history));
		},
		Operation::Archive(spec) => {
			let task = own(session, home, me, &spec)?;
			let view = archive_task(session, home, &task, true)?;
			return Ok(json!(seen_from(session, home, &task, view)));
		},
		Operation::Start { agent, host, cwd, title, prompt, watch } => {
			let at = node_from(session, home, host.as_deref())?;
			let cwd = cwd.map(Into::into);
			let start = Start { agent, node: None, cwd, title, prompt, watch };
			start_at(session, home, me, at, start)?
		},
		Operation::Send { spec, prompt, interrupt, watch } => {
			let task = own(session, home, me, &spec)?;
			let delivery = if interrupt {
				Delivery::Interrupt
			} else {
				Delivery::Queue
			};
			ask(session, home, &task, prompt, delivery, watch).map_err(|error| match error {
				// As though it had gone.
				Error::Private(_) => Error::UnknownNode(task.node.clone()),
				error => error,
			})?
		},
		Operation::Watch { spec, on } => {
			let task = own(session, home, me, &spec)?;
			watch_task(session, home, &task, on)?
		},
		Operation::Model { spec, model } => {
			let task = own(session, home, me, &spec)?;
			switch_model(session, home, &task, &model)?
		},
		Operation::Cancel(spec) => {
			let task = own(session, home, me, &spec)?;
			cancel_task(session, home, &task, true)?
		},
		Operation::Answer { .. } => return Err(Error::UsersToAnswer),
	};
	let record = own(session, home, me, &task.id)?;
	Ok(json!(seen_from(session, home, &record, task)))
}

/// The tasks `home`'s ledger has under `me`.
fn mine<'a>(
	session: &'a Session,
	home: HostId,
	me: &ChatRef,
) -> impl Iterator<Item = (HostId, &'a Record)> {
	session
		.task_records()
		.filter(move |(host, task)| *host == home && task.parent == *me)
}

/// The one of [`mine`] that `spec` names.
fn own(session: &Session, home: HostId, me: &ChatRef, spec: &str) -> Result<Record, Error> {
	pick(mine(session, home, me), |_| true, spec)?
		.map(|(_, task)| task)
		.ok_or_else(|| Error::Unknown(spec.to_owned()))
}

/// `task`, shown to the user as `view`, as its parent on `home` sees it.
fn seen_from(session: &Session, home: HostId, task: &Record, view: Task) -> Task {
	let Some(at) = session.node_host(home, &task.node) else {
		return Task { host: task.node.clone(), node: task.node.clone(), ..view };
	};
	let node = if at == home {
		String::from("local")
	} else {
		session.address_from(home, at)
	};
	Task { host: session.called_from(home, at), node, ..view }
}

/// The machines agents of `home` may start agents on, their own first.
fn nodes_for(session: &Session, home: HostId) -> Vec<Node> {
	let mut hosts: Vec<_> = session.hosts().iter().collect();
	hosts.retain(|h| session.may_reach(home, h.id));
	hosts.sort_by_key(|h| h.id != home);
	hosts
		.into_iter()
		.map(|h| Node {
			host: session.called_from(home, h.id),
			address: if h.id == home {
				String::from("local")
			} else {
				session.address_from(home, h.id)
			},
			local: h.id == home,
			..node(session, h)
		})
		.collect()
}

/// The machine an agent of `home` calls `spec` (none: its own). One that may
/// not go elsewhere is told so whatever it calls, not which names exist; one
/// that may is not told of a machine kept from it.
fn node_from(session: &Session, home: HostId, spec: Option<&str>) -> Result<HostId, Error> {
	let Some(spec) = spec.map(str::trim).filter(|s| *s != "local") else {
		return Ok(home);
	};
	let hosts = session.hosts();
	let own = hosts
		.iter()
		.find(|h| h.id == home)
		.is_some_and(|h| h.address() == spec || h.name.eq_ignore_ascii_case(spec));
	if own {
		return Ok(home);
	}
	leaves(session, home)?;
	session
		.host_called(home, spec)
		.ok_or_else(|| Error::UnknownNode(spec.to_owned()))
}
