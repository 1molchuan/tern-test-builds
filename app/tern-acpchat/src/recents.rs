//! The models used last with an agent, for the model list's Recent group and
//! Ctrl+P: `<state dir>/recent-models/<agent>.json`, newest first. A model
//! counts as used once a prompt goes to it, so stepping through them with
//! Ctrl+P keeps their order.

use std::path::{Path, PathBuf};

use crate::store;

/// The most models kept.
const CAP: usize = 6;

/// The models used last with one agent.
#[derive(Debug, Default)]
pub struct Recents {
	path: PathBuf,
	/// Their ids, newest first.
	ids:  Vec<String>,
}

impl Recents {
	/// `agent`'s under `state_dir`.
	pub fn open(state_dir: &Path, agent: &str) -> Self {
		let path = store::file_path(state_dir, "recent-models", agent);
		let ids = store::read(&path);
		Self { path, ids }
	}

	/// The model ids, newest first.
	pub fn ids(&self) -> &[String] {
		&self.ids
	}

	/// A prompt goes to model `id`.
	pub fn used(&mut self, id: &str) {
		if self.ids.first().is_some_and(|first| first == id) {
			return;
		}
		let first = |ids: &mut Vec<String>| {
			ids.retain(|known| known != id);
			ids.insert(0, id.to_owned());
			ids.truncate(CAP);
			true
		};
		match store::update(&self.path, first) {
			Ok(ids) => self.ids = ids,
			Err(err) => {
				tracing::warn!(%err, "saving the recent models failed");
				first(&mut self.ids);
			},
		}
	}

	/// The recent model after `current`, wrapping, among those `offered`; the
	/// first when `current` isn't a recent one. `None` when there is no other.
	pub fn next(&self, current: &str, offered: impl Fn(&str) -> bool) -> Option<&str> {
		let at = self.ids.iter().position(|id| id == current);
		let start = at.map_or(0, |at| at + 1);
		(0..self.ids.len())
			.map(|step| self.ids[(start + step) % self.ids.len()].as_str())
			.find(|id| *id != current && offered(id))
	}
}
