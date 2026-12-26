//! Following the files the agent edited: what is wrong with one shows on the
//! card of the newest edit of it, whenever it arrives.

use std::path::PathBuf;

use flume::{Receiver, Sender};
use stencil_acp::acp;
use stencil_hash::HashMap;

use super::App;
use crate::{
	diagnostics::{Problem, Watch},
	model::ToolStatus,
	view::tools::edited,
};

/// Most files followed at once; an edit past it ends the oldest's.
const MAX: usize = 8;

/// The problems of the file an [`Edit`] is followed for, by its id.
type Found = (u64, Vec<Problem>);

/// The files the agent edited.
pub(super) struct Diagnostics {
	/// What was found.
	found: (Sender<Found>, Receiver<Found>),
	/// The newest edit of each file.
	edits: HashMap<PathBuf, Edit>,
	/// The last id given out.
	last:  u64,
}

/// The newest edit of a file.
struct Edit {
	/// Newer edits have higher ones.
	id:    u64,
	/// Its call.
	call:  String,
	/// Dropped to stop following the file.
	alive: Option<Sender<()>>,
}

impl Diagnostics {
	/// Nothing edited yet.
	pub(super) fn new() -> Self {
		Self { found: flume::unbounded(), edits: HashMap::default(), last: 0 }
	}
}

impl App {
	/// The call `update` may finish, for [`Self::follow_edit`]; `None` for
	/// one that already finished and for a session's replay, whose files have
	/// moved on.
	pub(super) fn finishing(&self, update: &acp::SessionUpdate) -> Option<String> {
		if self.launch.diagnostics.is_none() || self.session.opening.is_some() {
			return None;
		}
		let id = match update {
			acp::SessionUpdate::ToolCall(call) => &call.tool_call_id,
			acp::SessionUpdate::ToolCallUpdate(update) => &update.tool_call_id,
			_ => return None,
		};
		let finished = self
			.transcript
			.tool(&id.0)
			.is_some_and(|tool| tool.status.settled());
		(!finished).then(|| id.0.to_string())
	}

	/// Follows the files `call` edited, if it is an edit that just worked.
	/// What earlier edits' cards said about them goes: it was about text that
	/// is gone.
	pub(super) fn follow_edit(&mut self, call: Option<String>) {
		let (Some(call), Some(follow)) = (call, &self.launch.diagnostics) else {
			return;
		};
		let Some(tool) = self.transcript.tool(&call) else {
			return;
		};
		if tool.status != ToolStatus::Done || !matches!(tool.name.as_str(), "edit" | "write") {
			return;
		}
		for path in edited(tool, &self.launch.cwd) {
			let Diagnostics { found, edits, last } = &mut self.diagnostics;
			*last += 1;
			let id = *last;
			let (alive, stop) = flume::bounded(0);
			let edit = Edit { id, call: call.clone(), alive: Some(alive) };
			if let Some(old) = edits.insert(path.clone(), edit) {
				self
					.transcript
					.with_tool(&old.call, |tool| tool.problems.retain(|(file, _)| *file != path));
			}
			let followed = edits.values_mut().filter(|edit| edit.alive.is_some());
			if followed.count() > MAX
				&& let Some(oldest) = edits
					.values_mut()
					.filter(|edit| edit.alive.is_some())
					.min_by_key(|edit| edit.id)
			{
				oldest.alive = None;
			}
			let (found, wake) = (found.0.clone(), stencil_thread::Wake::Later(self.tsp.waker.clone()));
			follow(Watch {
				path,
				report: Box::new(move |problems| {
					if found.send((id, problems)).is_ok() {
						wake.wake();
					}
				}),
				stop,
			});
		}
	}

	/// Puts what was found on the edits' cards; what an edit since replaced
	/// is dropped.
	pub(super) fn drain_diagnostics(&mut self) {
		for (id, problems) in self.diagnostics.found.1.try_iter() {
			let Some((path, edit)) = self
				.diagnostics
				.edits
				.iter()
				.find(|(_, edit)| edit.id == id)
			else {
				continue;
			};
			self.transcript.with_tool(&edit.call, |tool| {
				tool.problems.retain(|(file, _)| file != path);
				if !problems.is_empty() {
					tool.problems.push((path.clone(), problems));
				}
			});
			self.screen.dirty = true;
		}
	}
}
