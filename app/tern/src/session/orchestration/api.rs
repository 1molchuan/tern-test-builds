//! What a main agent does with the agents it calls: the operations behind
//! `tern agents`, as functions over the window's [`Session`].
//!
//! A chat is named by its [`ChatRef`], which stays the same as the window
//! reopens, its daemon restarts or its machine reconnects; pane ids do not.
//! A command run in a pane turns that pane into a caller once with
//! [`chat_ref`]. Wherever a function takes a `spec`, a task's id, its chat's
//! reference or an unambiguous start of either names it.
//!
//! Every function answers at once from what the window holds. What it
//! starts (a launch, a prompt, a wake) goes on as the window polls: follow
//! it with [`read`] or [`tasks`], or have the caller woken ([`watch`]).
//!
//! The operations run where commands reach the window ([`ops`]); a browser
//! tab, which none do, only follows the tasks.

use std::fmt;

use serde::{Deserialize, Serialize};

#[cfg(native)]
mod ops;
#[cfg(native)]
pub(crate) use ops::*;

/// A chat's stable reference.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct ChatRef(pub(in crate::session::orchestration) String);

impl fmt::Display for ChatRef {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(&self.0)
	}
}

/// Where a task's current turn stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum State {
	/// Waiting to be launched, or for its chat to be free.
	Queued,
	/// Its program is opening, or its prompt is on the way.
	Starting,
	/// The agent works on it.
	Running,
	/// The agent waits for an approval or an answer.
	AwaitingApproval,
	/// Its machine is out of reach; it may be working there.
	Offline,
	/// The turn ended.
	Done,
	/// The turn failed ([`Task::reason`]).
	Failed,
	/// It was cancelled.
	Cancelled,
}

impl State {
	/// Whether the turn is over: only a new prompt moves the task on.
	pub(crate) const fn ended(self) -> bool {
		matches!(self, Self::Done | Self::Failed | Self::Cancelled)
	}
}

/// Why a turn failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Reason {
	/// Its chat closed or its program ended.
	Gone,
	/// Its program never opened a chat, or the chat never took a prompt.
	LaunchTimeout,
	/// The chat takes no prompts from Tern (its agent needs an update).
	Unsupported,
	/// The turn was cut off, as by a restart or a lost connection.
	Interrupted,
	/// The user stopped the turn in its chat, or took the chat over. A
	/// ledger has it as an [`Self::Interrupted`] with a mark
	/// ([`super::ledger::Record::by_user`]), which older Terns read too.
	UserStopped,
	/// The agent reported an error.
	AgentError,
	/// The agent could not be installed or started, or it opened no session:
	/// [`Reading::error`] says why. A ledger has it as a
	/// [`Self::LaunchTimeout`] with an error, which older Terns read too
	/// ([`super::ledger::Record::why`]).
	NotStarted,
	/// The parent's machine may not use the one it was to run on
	/// ([`crate::session::Session::may_reach`]), or not any more.
	NotAllowed,
}
