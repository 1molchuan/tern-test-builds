//! The model and thinking level the user last picked with an agent, which its
//! new chats start on: `<state dir>/picks/<agent>.json`. The agent's own
//! settings are never written.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::store::{self, Error};

/// One choice the user made and the agent agreed to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick {
	/// This model.
	Model(String),
	/// This model, whose id names its thinking level too.
	Leveled(String),
	/// This thinking level.
	Effort(String),
}

/// What an agent's new chats start on; `None` leaves it to the agent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picks {
	/// The model's id.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub model:  Option<String>,
	/// The thinking level's id.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub effort: Option<String>,
}

impl Picks {
	/// Agent `agent`'s under `state_dir`; none when missing or unreadable.
	pub fn load(state_dir: &Path, agent: &str) -> Self {
		store::read(&store::file_path(state_dir, "picks", agent))
	}

	/// Takes `pick`, made in a chat now on thinking level `effort`: a model
	/// brings that level along, a level leaves the model.
	fn take(&mut self, pick: Pick, effort: Option<String>) {
		match pick {
			Pick::Model(model) => *self = Self { model: Some(model), effort },
			Pick::Leveled(model) => *self = Self { model: Some(model), effort: None },
			Pick::Effort(effort) => self.effort = Some(effort),
		}
	}

	/// Keeps `pick`, made in a chat now on thinking level `effort`, for agent
	/// `agent`'s new chats, over what other chats picked since. A level leaves
	/// the model, and a model brings the level along.
	///
	/// # Errors
	/// The folder or the file couldn't be read or written.
	pub fn keep(
		state_dir: &Path,
		agent: &str,
		pick: Pick,
		effort: Option<String>,
	) -> Result<(), Error> {
		store::update(&store::file_path(state_dir, "picks", agent), |picks: &mut Self| {
			let before = picks.clone();
			picks.take(pick, effort);
			*picks != before
		})?;
		Ok(())
	}
}
