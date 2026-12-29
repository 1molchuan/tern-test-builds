//! The tasks a chat's agent started, as that chat shows them: its own, and
//! under each what its agent started in turn.

use stencil_hash::HashSet;

use super::{
	api::ChatRef,
	ledger::{MAX_DEPTH, Record},
};
use crate::session::{
	Pane, Session,
	hosts::{self, HostId},
};

/// How many ended tasks of one chat stay beside those at work. The navigator
/// lists them all.
const ENDED: usize = 8;

/// A task under a chat.
pub(crate) struct Delegated<'a> {
	/// The task.
	pub task:  &'a Record,
	/// The pane its chat shows in.
	pub pane:  Option<&'a Pane>,
	/// The machine it runs on, while the window has it.
	pub at:    Option<HostId>,
	/// How many calls below the chat it is (1: the chat's own).
	pub level: u8,
	/// It, its chat or a task its agent started is at work.
	pub busy:  bool,
}

impl Session {
	/// Every task the window knows, but those a machine's ledger has under the
	/// chat of another: only its own chats' are its to keep.
	#[cfg(native)]
	pub(super) fn own_records(&self) -> impl Iterator<Item = (HostId, &Record)> {
		self.task_records().filter(|(host, task)| {
			self.chat_pane(&task.parent).is_none() || self.chat_on(*host, &task.parent).is_some()
		})
	}

	/// The tasks the chat in pane `pane` started, oldest first, each followed
	/// by those its own agent started. Only the latest a chat worked on is
	/// told, and of the ended ones the last few.
	pub(crate) fn delegated(&self, pane: u64) -> Vec<Delegated<'_>> {
		let mut out = Vec::new();
		if self.task_records().next().is_none() {
			return out;
		}
		let host = hosts::host_of(pane);
		let chat = self
			.pane(pane)
			.and_then(|p| p.agent.thread.as_ref())
			.map(|t| ChatRef(t.id.clone()));
		// Another pane there may claim the same chat; it is one's only.
		let chat = chat.filter(|chat| self.chat_on(host, chat).is_some_and(|p| p.id == pane));
		if let Some(chat) = chat {
			let mut seen = HashSet::default();
			seen.insert(chat.clone());
			self.gather_delegated(host, &chat, 1, &mut seen, &mut out);
		}
		out
	}

	/// The pane of the chat that started `task`.
	pub(crate) fn caller_of(&self, task: &Record) -> Option<&Pane> {
		self.chat_pane(&task.parent)
	}

	/// Whether `task`, its chat in `pane` or a task its agent started is at
	/// work.
	pub(super) fn task_busy(&self, task: &Record, pane: Option<&Pane>) -> bool {
		!task.state.ended()
			|| pane.is_some_and(Pane::working)
			|| self
				.task_records()
				.any(|(_, t)| t.parent == task.chat && !t.state.ended())
	}

	fn gather_delegated<'a>(
		&'a self,
		host: HostId,
		parent: &ChatRef,
		level: u8,
		seen: &mut HashSet<ChatRef>,
		out: &mut Vec<Delegated<'a>>,
	) {
		let mut tasks: Vec<&Record> = self
			.task_records()
			.filter(|(at, task)| *at == host && task.parent == *parent)
			.map(|(_, task)| task)
			.collect();
		// The latest of each chat, those at work before those that ended.
		tasks.sort_by_key(|t| std::cmp::Reverse((!t.state.ended(), t.ended_ms, t.created_ms)));
		let mut ended = 0;
		tasks.retain(|t| {
			if !seen.insert(t.chat.clone()) {
				return false;
			}
			ended += usize::from(t.state.ended());
			!t.state.ended() || ended <= ENDED
		});
		tasks.sort_by(|a, b| (a.created_ms, &a.id).cmp(&(b.created_ms, &b.id)));
		for task in tasks {
			let pane = self.task_pane(host, task);
			let at = pane
				.map(|p| hosts::host_of(p.id))
				.or_else(|| self.node_host(host, &task.node));
			let busy = self.task_busy(task, pane);
			out.push(Delegated { task, pane, at, level, busy });
			if let Some(pane) = pane.filter(|_| level < MAX_DEPTH) {
				self.gather_delegated(hosts::host_of(pane.id), &task.chat, level + 1, seen, out);
			}
		}
	}
}
