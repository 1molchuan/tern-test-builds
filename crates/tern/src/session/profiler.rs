//! Profile blocks: panes showing a process's sampled call stacks as a flame
//! graph, opened from a task-manager block's row menu (Profile).
//!
//! The session keeps what a block is ([`ProfileBlock`]: the process, the
//! profile's file, how far recording got) and how it is shown (inverted,
//! idle samples shown), which every window shows the same and the published
//! structure restores. The recording itself runs in the window that started
//! it, which says here when it ends ([`Take`]); the loaded profile, zoom,
//! selection and search are each window's (`crate::view::profiler`).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::{Body, Pane, Session, hosts};

/// What a profile block calls itself before it knows its process.
pub const TITLE: &str = "Profile";

/// How far a profile block's recording got.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Take {
	/// The window that started it samples the process: since `since` (Unix
	/// ms) for up to `secs` seconds.
	Recording {
		/// When sampling started (Unix ms).
		since: u64,
		/// The longest it samples (s).
		secs:  u32,
	},
	/// The file holds the profile, sampled for `ms` (0: unknown).
	Recorded {
		/// How long it sampled (ms).
		ms: u64,
	},
	/// Recording failed: what happened and the details.
	Failed {
		/// One sentence.
		title:  String,
		/// The tool's message or what to do.
		detail: String,
	},
}

/// A profile block: a process's sampled call stacks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileBlock {
	/// The profile's file (written once recording ends).
	pub path:      PathBuf,
	/// The process's name.
	pub process:   String,
	/// Its id.
	pub pid:       u32,
	/// How far recording got.
	pub take:      Take,
	/// Bottom up: the innermost functions at the top, their callers under
	/// them.
	#[serde(default, skip_serializing_if = "std::ops::Not::not")]
	pub inverted:  bool,
	/// Samples parked in a blocking wait show too.
	#[serde(default, skip_serializing_if = "std::ops::Not::not")]
	pub show_idle: bool,
}

impl ProfileBlock {
	/// A block about to record `process` (`pid`) into `path` for up to
	/// `secs`, starting at `since` (Unix ms).
	pub const fn recording(path: PathBuf, process: String, pid: u32, since: u64, secs: u32) -> Self {
		Self {
			path,
			process,
			pid,
			take: Take::Recording { since, secs },
			inverted: false,
			show_idle: false,
		}
	}
}

impl Pane {
	/// A profile block in `cwd`.
	pub(super) fn profile_block(id: u64, cwd: PathBuf, block: ProfileBlock) -> Self {
		Self { body: Body::Profile(Box::new(block)), ..Self::new(id, cwd, None) }
	}

	/// A profile block's process, file and recording.
	pub fn profile(&self) -> Option<&ProfileBlock> {
		match &self.body {
			Body::Profile(block) => Some(block),
			_ => None,
		}
	}

	/// A profile block's process, file and recording, mutably.
	pub fn profile_mut(&mut self) -> Option<&mut ProfileBlock> {
		match &mut self.body {
			Body::Profile(block) => Some(block),
			_ => None,
		}
	}
}

impl Session {
	/// Opens `block` on `host` (where its file is) beside the focused pane
	/// there; it takes focus. Returns its id.
	pub fn new_profile(&mut self, host: hosts::HostId, block: ProfileBlock) -> u64 {
		tracing::debug!(kind = "profile", pid = block.pid, "profile block requested");
		if self.current_host() != host {
			self.switch_host(host);
		}
		let cwd = self.start_dir();
		let focus = self.focus_id();
		let id = self.id();
		self.panes.push(Pane::profile_block(id, cwd, block));
		self.open_beside(focus, id);
		id
	}

	/// Changes block `id` with `change` and publishes it when that changed
	/// anything.
	fn edit_profile(&mut self, id: u64, change: impl FnOnce(&mut ProfileBlock)) {
		let Some(block) = self.pane_mut(id).and_then(Pane::profile_mut) else {
			return;
		};
		let was = block.clone();
		change(block);
		if *block != was {
			self.touch();
		}
	}

	/// Says how far block `id`'s recording got.
	pub fn set_profile_take(&mut self, id: u64, take: Take) {
		self.edit_profile(id, |block| block.take = take);
	}

	/// Records block `id` again into `path`; returns the file it showed.
	pub fn rerecord_profile(&mut self, id: u64, path: PathBuf, take: Take) -> Option<PathBuf> {
		let old = self
			.pane(id)
			.and_then(Pane::profile)
			.map(|b| b.path.clone());
		self.edit_profile(id, |block| {
			block.path = path;
			block.take = take;
		});
		old
	}

	/// Shows block `id` bottom up (`inverted`) or top down.
	pub fn set_profile_inverted(&mut self, id: u64, inverted: bool) {
		self.edit_profile(id, |block| block.inverted = inverted);
	}

	/// Shows or hides block `id`'s idle samples.
	pub fn set_profile_show_idle(&mut self, id: u64, show: bool) {
		self.edit_profile(id, |block| block.show_idle = show);
	}
}
