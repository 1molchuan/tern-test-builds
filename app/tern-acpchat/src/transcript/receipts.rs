//! Background commands and subagents: what a followed command wrote, and the
//! receipt either leaves in the conversation once it ends.

use super::*;
use crate::model::Receipt;

impl Transcript {
	/// Command `call` wrote more: `tail` is the end of its output file.
	pub fn job_output(&mut self, call: &str, tail: String) {
		self.with_tool(call, |tool| {
			tool.term.get_or_insert_default().tail = Some(tail);
		});
	}

	/// The user stops command `call`.
	pub fn job_stopped(&mut self, call: &str) {
		self.with_tool(call, |tool| tool.term.get_or_insert_default().stopped = true);
	}

	/// The commands on the tray and Work Tape, with elapsed time for failures.
	pub(crate) fn tray_jobs(&self) -> impl Iterator<Item = (&Tool, Option<u64>)> {
		self
			.jobs()
			.filter(|job| job.backgrounded() || job.detached())
			.map(|job| (job, None))
			.chain(self.failed_jobs().map(|(job, took)| (job, Some(took))))
	}

	/// The background commands that failed, until they are put away, and how
	/// long each ran (ms). One that went well only leaves its receipt.
	pub fn failed_jobs(&self) -> impl Iterator<Item = (&Tool, u64)> {
		self.ended_jobs.iter().filter_map(|(id, ran)| {
			let tool = self.tool(id)?;
			let (ended, took) = command_end(tool);
			(ended == ToolStatus::Error).then(|| (tool, took.unwrap_or(*ran)))
		})
	}

	/// Puts the ended command `call` away, or every one.
	pub fn dismiss_jobs(&mut self, call: Option<&str>) {
		self
			.ended_jobs
			.retain(|(id, _)| call.is_some_and(|call| call != id));
	}

	/// Whether the turn call `id` was made in ended while the chat watched: a
	/// replayed one ran for no time at all.
	pub(super) fn outlived(&self, id: &str) -> bool {
		let Some(loc) = self.tools.get(id) else {
			return false;
		};
		if self.live == Some(loc.entry) || self.segments.contains(&loc.entry) {
			return false;
		}
		// A segment's own `took` is with the turn's last one.
		self.items[loc.entry..]
			.iter()
			.find_map(|item| match &item.entry {
				Entry::Turn(turn) => turn.took,
				_ => None,
			})
			.is_some_and(|took| took > 0)
	}

	/// Background command `call` ended.
	pub(super) fn job_receipt(&mut self, call: &str, now: u64) {
		let Some(tool) = self.tool(call) else {
			return;
		};
		if !(tool.backgrounded() || self.outlived(call)) {
			return;
		}
		let (ended, took) = command_end(tool);
		let receipt = Receipt {
			call: call.to_owned(),
			agent: false,
			name: tool.command_name().to_owned(),
			ended,
			took: took.unwrap_or_else(|| now.saturating_sub(tool.started)),
		};
		self.ended_jobs.push((receipt.call.clone(), receipt.took));
		self.receipt(receipt, now);
	}

	/// The process of background command `call`, which only it told of, is
	/// gone.
	pub fn command_gone(&mut self, call: &str, now: u64) {
		self.with_tool(call, |tool| tool.term.get_or_insert_default().ended = true);
		self.track_job(call, now);
	}

	/// More came of how command `call` ended, maybe after its receipt.
	pub(super) fn correct_receipt(&mut self, call: &str) {
		let Some((ended, took)) = self.tool(call).map(command_end) else {
			return;
		};
		let of_call = |receipt: &Receipt| receipt.call == call;
		for item in self.items.iter_mut().rev() {
			let found = match &mut item.entry {
				Entry::Receipt(receipt) if of_call(receipt) => Some(receipt),
				Entry::Turn(turn) => turn.blocks.iter_mut().rev().find_map(|block| match block {
					Block::Receipt(receipt) if of_call(receipt) => Some(receipt),
					_ => None,
				}),
				_ => None,
			};
			if let Some(receipt) = found {
				receipt.ended = ended;
				receipt.took = took.unwrap_or(receipt.took);
				item.rev += 1;
				return;
			}
		}
	}

	/// The subagent of call `call` ended as `ended`; one its own turn waited
	/// for shows there.
	pub(super) fn agent_receipt(&mut self, call: &str, ended: ToolStatus, now: u64) {
		if !self.outlived(call) {
			return;
		}
		let (Some(tool), Some(name)) = (self.tool(call), self.agent_name(call)) else {
			return;
		};
		self.receipt(
			Receipt {
				call: call.to_owned(),
				agent: true,
				name: name.to_owned(),
				ended,
				took: now.saturating_sub(tool.started),
			},
			now,
		);
	}

	pub(super) fn receipt(&mut self, receipt: Receipt, now: u64) {
		if self.live.is_some() {
			// What the agent writes and retries goes on around it.
			let retrying = self.retrying.take();
			self.push_block(Block::Receipt(receipt), now);
			self.retrying = retrying;
		} else {
			self.push(Entry::Receipt(receipt));
		}
	}
}

/// How command `tool` ended and how long it ran, when its agent said (ms).
fn command_end(tool: &Tool) -> (ToolStatus, Option<u64>) {
	let term = tool.term.as_ref();
	let ended = match (tool.status, term.and_then(|term| term.exit)) {
		_ if term.is_some_and(|term| term.stopped) => ToolStatus::Cancelled,
		(ToolStatus::Done, None | Some(0)) => ToolStatus::Done,
		(ToolStatus::Cancelled, _) => ToolStatus::Cancelled,
		_ => ToolStatus::Error,
	};
	(ended, term.and_then(|term| term.took))
}
