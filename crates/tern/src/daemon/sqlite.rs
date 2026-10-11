//! SQLite sessions' payloads ([`super::wire::Request::Sqlite`],
//! [`super::wire::Reply::Sqlite`]): JSON, as notebook sessions' are.
//!
//! A SQLite block on another host holds a session with that host's daemon,
//! which runs the block's engine (`stencil_sqlite::Db`): the window sends
//! the same [`Op`]s it would hand an in-process engine and hears their
//! [`Event`]s back numbered ([`SqliteReply::Event`]), with the statement log
//! mirrored ([`SqliteReply::Log`]). An engine outlives its window's
//! connection: when the window goes without closing, the daemon parks it
//! (unwritten changes included) under the window's actor, window key,
//! client nonce and block, keeping its events, and the window's next
//! connection adopts it ([`SqliteRequest::Resume`]). Built on every target:
//! the window side runs everywhere.

use serde::{Deserialize, Serialize};
use stencil_sqlite::{
	conn::Entry,
	ops::{Event, Op, PageCaps, Ticket},
};

/// Bytes of cell data one page carries at most from another host.
pub const REMOTE_PAGE_BYTES: usize = 4 << 20;

/// Bytes of one text or blob cell sent from another host (longer ones are
/// cut, the full value fetched when needed).
pub const REMOTE_CELL_BYTES: usize = 64 << 10;

/// Rows per page at most from another host.
pub const REMOTE_CHUNK: usize = 1000;

/// What a window asks a SQLite session.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum SqliteRequest {
	/// Start the session's engine (any it holds closes) with `caps`, then
	/// run `op` (an [`Op::Open`]) under `ticket`; `nonce` and `block` key it
	/// when it parks.
	Open {
		/// The open's ticket.
		ticket: Ticket,
		/// The [`Op::Open`].
		op:     Box<Op>,
		/// What a page may carry.
		caps:   PageCaps,
		/// The window's client nonce (`Client::nonce`).
		nonce:  u128,
		/// The block.
		block:  u64,
	},
	/// Run `op` under `ticket` after the ops before it.
	Op {
		/// Its ticket.
		ticket: Ticket,
		/// The op.
		op:     Box<Op>,
	},
	/// Interrupt the running statement (out of band).
	Interrupt,
	/// Give up on `ticket` (out of band).
	Cancel {
		/// The ticket.
		ticket: Ticket,
	},
	/// Skip [`Op::Page`]/[`Op::Count`] ops of `model` older than
	/// `generation` (out of band).
	Stale {
		/// The model.
		model:      u32,
		/// Its current generation.
		generation: u64,
	},
	/// Adopt block `block`'s parked engine, keyed by this client's actor,
	/// its window key, `nonce` and `block`, replaying the events after
	/// `seen`. Live engines are never adopted. Answered by
	/// [`SqliteReply::Resumed`] after the replay, or [`SqliteReply::Lost`].
	Resume {
		/// The window's client nonce (`Client::nonce`).
		nonce: u128,
		/// The block.
		block: u64,
		/// The last event number the window applied.
		seen:  u64,
	},
	/// End the session; its engine closes without writing (not parked).
	Close,
}

/// What a SQLite session reports.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum SqliteReply {
	/// One event of the op under `ticket`, numbered from 1 for replay.
	Event {
		/// Its number.
		seq:    u64,
		/// The op's ticket.
		ticket: Ticket,
		/// The event.
		event:  Event,
	},
	/// Statement log entries since the last.
	Log(Vec<Entry>),
	/// The parked engine was adopted and what the window missed replayed;
	/// `ticket` is the last op it received (later ones never reached it and
	/// go again).
	Resumed {
		/// The last ticket received.
		ticket: Ticket,
	},
	/// No parked engine for this key (expired, its backlog overflowed, the
	/// daemon restarted): its unwritten changes are lost.
	Lost(String),
	/// No engine for this session (too many open, too many ops queued, a
	/// malformed request), and why; its ops in flight are lost.
	Failed(String),
}

#[cfg(test)]
mod tests {
	use stencil_sqlite::ops::{Event, Op, Reply};

	use super::{SqliteReply, SqliteRequest};

	#[test]
	fn payloads_round_trip_as_json() {
		let request = SqliteRequest::Op {
			ticket: 7,
			op:     Box::new(Op::Value { sql: String::from("SELECT 1") }),
		};
		let json = serde_json::to_string(&request).unwrap();
		let SqliteRequest::Op { ticket: 7, op } = serde_json::from_str(&json).unwrap() else {
			panic!("{json}");
		};
		assert!(matches!(*op, Op::Value { ref sql } if sql == "SELECT 1"));
		let reply = SqliteReply::Event {
			seq:    3,
			ticket: 7,
			event:  Event::Done(Box::new(Reply::Value(Ok(stencil_sqlite::Value::Integer(1))))),
		};
		let json = serde_json::to_string(&reply).unwrap();
		assert!(matches!(
			serde_json::from_str(&json).unwrap(),
			SqliteReply::Event { seq: 3, ticket: 7, event: Event::Done(_) }
		));
		let resume = SqliteRequest::Resume { nonce: u128::MAX, block: 2, seen: 9 };
		let json = serde_json::to_string(&resume).unwrap();
		assert!(matches!(
			serde_json::from_str(&json).unwrap(),
			SqliteRequest::Resume { nonce: u128::MAX, block: 2, seen: 9 }
		));
	}
}
