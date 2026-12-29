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
//! - What it asks is read as an [`Operation`] and nothing else, and carried out
//!   as for this machine's own agents ([`operate`]).
//! - It is told of its own machine's tasks and chats, and of those on others
//!   the user lets it use ([`Session::may_reach`]); of anything else it does
//!   not even learn whether it exists.
//! - Other machines, this one included, are the user's to allow, and those kept
//!   from other devices are not there at all.
//!
//! Its ledger can still be written past all of this, so what the window does
//! for a task is checked again as it does it (`orchestration::tasks`).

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
		operate(self, host, Some(&me), op).map_err(|error| error.to_string())
	}
}
