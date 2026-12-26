//! What the user marked in an agent's sessions list and the agent doesn't
//! keep itself: names, pins and the sessions put away, and the names Tern
//! gave sessions of an agent that can't be told one. One file per agent,
//! `<state dir>/session-marks/<agent>.json`, by session id.

use std::{
	collections::BTreeMap,
	path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use stencil_acp::acp;

use crate::store::{self, Error};

/// The marks of an agent's sessions, by session id.
pub type Map = BTreeMap<String, Mark>;

/// What the user marked on one session.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Mark {
	/// The name it got here, for an agent that can't rename its sessions:
	/// the user's, or the one Tern gave it.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub name:     Option<String>,
	/// The user named it themselves, here or at the agent: Tern gives it no
	/// other name.
	#[serde(skip_serializing_if = "std::ops::Not::not")]
	pub chosen:   bool,
	/// It stays on top of the list.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub pinned:   Option<Pinned>,
	/// It is put away: out of the list, still the agent's.
	#[serde(skip_serializing_if = "std::ops::Not::not")]
	pub archived: bool,
}

/// A pinned session as it was listed, so it can lead the list before the
/// page holding it loads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pinned {
	/// Its folder.
	pub cwd:        PathBuf,
	/// Its additional workspace roots.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub add_dirs:   Vec<PathBuf>,
	/// Its title.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub title:      Option<String>,
	/// When it was last used.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub updated_at: Option<String>,
}

impl Pinned {
	/// `info` as listed.
	pub fn of(info: &acp::SessionInfo) -> Self {
		Self {
			cwd:        info.cwd.clone(),
			add_dirs:   info.additional_directories.clone(),
			title:      info.title.clone(),
			updated_at: info.updated_at.clone(),
		}
	}

	/// The session `id` it pins.
	pub fn info(&self, id: &str) -> acp::SessionInfo {
		acp::SessionInfo::new(acp::SessionId::new(id), self.cwd.clone())
			.additional_directories(self.add_dirs.clone())
			.title(self.title.clone())
			.updated_at(self.updated_at.clone())
	}
}

/// A change to one session's mark.
#[derive(Clone, Debug)]
pub enum Change {
	/// The user names it, or takes its name here away.
	Name(Option<String>),
	/// The user named it at the agent (`true`), or leaves naming it to Tern
	/// again.
	Chosen(bool),
	/// Tern names it, unless the user did.
	Title(String),
	/// Pins or unpins it.
	Pin(Option<Pinned>),
	/// Puts it away or back.
	Archive(bool),
	/// Forgets everything: the session is gone.
	Forget,
}

/// The file of `agent`'s marks.
#[derive(Debug)]
pub struct Marks {
	path: PathBuf,
}

impl Marks {
	/// `agent`'s marks under `state_dir`.
	pub fn new(state_dir: &Path, agent: &str) -> Self {
		Self { path: store::file_path(state_dir, "session-marks", agent) }
	}

	/// The marks as they are now.
	pub fn read(&self) -> Map {
		store::read(&self.path)
	}

	/// Applies `change` to session `id`'s mark; every mark after it.
	pub fn change(&self, id: &str, change: Change) -> Result<Map, Error> {
		store::update(&self.path, |marks: &mut Map| {
			let old = marks.remove(id).unwrap_or_default();
			let mut mark = old.clone();
			match change {
				Change::Name(name) => {
					mark.chosen = name.is_some();
					mark.name = name;
				},
				Change::Chosen(chosen) => mark.chosen = chosen,
				Change::Title(title) => {
					if !mark.chosen {
						mark.name = Some(title);
					}
				},
				Change::Pin(pinned) => mark.pinned = pinned,
				Change::Archive(archived) => mark.archived = archived,
				Change::Forget => mark = Mark::default(),
			}
			let changed = mark != old;
			if mark != Mark::default() {
				marks.insert(id.to_owned(), mark);
			}
			changed
		})
	}
}
