//! Carly's preferences (Settings › Carly): the model she thinks with, her
//! voice and how often her heartbeat runs.

use serde::{Deserialize, Serialize};

/// The model Carly uses by default: omp's fast role.
pub const DEFAULT_MODEL: &str = "@smol";

/// The heartbeat's default interval (minutes).
pub const DEFAULT_HEARTBEAT_MINUTES: u32 = 30;

/// The longest heartbeat interval (minutes): a day.
pub const MAX_HEARTBEAT_MINUTES: u32 = 24 * 60;

/// Carly's preferences.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CarlySettings {
	/// The omp model selector her agent runs on (`@smol`, `@default`, a
	/// model name); empty: [`DEFAULT_MODEL`].
	pub model:     String,
	/// Minutes between heartbeats (0: off; at most
	/// [`MAX_HEARTBEAT_MINUTES`]). A beat runs only while `HEARTBEAT.md`
	/// holds a task.
	pub heartbeat: u32,
	/// The realtime voice (`sol`, `maple`, …); empty: omp's `live.voice`.
	pub voice:     String,
}

impl Default for CarlySettings {
	fn default() -> Self {
		Self {
			model:     String::from(DEFAULT_MODEL),
			heartbeat: DEFAULT_HEARTBEAT_MINUTES,
			voice:     String::new(),
		}
	}
}

impl CarlySettings {
	/// The model selector to run (the default for an empty one).
	pub fn model(&self) -> &str {
		match self.model.trim() {
			"" => DEFAULT_MODEL,
			model => model,
		}
	}

	/// Keeps values in range.
	pub fn clamp(&mut self) {
		self.heartbeat = self.heartbeat.min(MAX_HEARTBEAT_MINUTES);
	}
}
