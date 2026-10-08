//! What the pet hears about coding agents.
//!
//! Tern watches the omp sessions in its panes (their TSP surfaces: progress,
//! overlays, tool cards) and tells the pet what changed ([`AgentNews`],
//! through [`crate::pet::Pet::feed`]); the pet turns it into thinking dots,
//! provider badges, edit pops and reactions ([`reaction`]).

pub mod reaction;

/// News about the agents in Tern's panes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentNews {
	/// The models of the sessions working now, `""` where unknown; empty
	/// when every session is idle.
	Working(Vec<String>),
	/// A session finished its turn.
	Finished {
		/// The agent's name (`omp`).
		agent: String,
		/// The session's title.
		title: Option<String>,
	},
	/// A session waits for the user.
	Waiting {
		/// The agent's name (`omp`).
		agent: String,
		/// What it waits for.
		ask:   Ask,
		/// The session's title.
		title: Option<String>,
	},
	/// A session edited files.
	Edited {
		/// The session's working directory (names the project on the pops).
		cwd:   Option<String>,
		/// The files and their line counts.
		edits: Vec<FileEdit>,
	},
}

/// What a waiting session asks of the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ask {
	/// A question (omp's ask overlay).
	Question,
	/// Approval of its plan (omp's plan review).
	Plan,
	/// Permission to go on (omp's permission overlay).
	Permission,
}

/// One file an agent edited, shown as a flying `project>file +a -r` pill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEdit {
	/// The file.
	pub path:    String,
	/// Lines added.
	pub added:   u32,
	/// Lines removed.
	pub removed: u32,
}

/// The model vendor whose mark represents a working session in the
/// thinking bubble.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AgentProvider {
	/// `OpenAI` (GPT / Codex).
	OpenAi,
	/// Anthropic (Claude).
	Anthropic,
}

impl AgentProvider {
	/// Best-effort vendor from a model identifier such as
	/// `anthropic/claude-sonnet-4-5` or `openai-codex/gpt-5.3-codex`.
	pub fn from_model(model: &str) -> Option<Self> {
		let id = model.to_lowercase();
		let has = |tokens: &[&str]| tokens.iter().any(|token| id.contains(token));
		if has(&["anthropic", "claude", "sonnet", "opus", "haiku"]) {
			Some(Self::Anthropic)
		} else if has(&["openai", "gpt", "codex"]) {
			Some(Self::OpenAi)
		} else {
			None
		}
	}
}

/// Working sessions split by model vendor, rendered as `<openai>
/// <anthropic>`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AgentProviderCounts {
	/// Sessions running an `OpenAI` model.
	pub openai:    usize,
	/// Sessions running an Anthropic model.
	pub anthropic: usize,
}

impl AgentProviderCounts {
	/// The vendors of `models`; models naming neither count for none.
	pub fn of(models: &[String]) -> Self {
		let mut counts = Self::default();
		for model in models {
			match AgentProvider::from_model(model) {
				Some(AgentProvider::OpenAi) => counts.openai += 1,
				Some(AgentProvider::Anthropic) => counts.anthropic += 1,
				None => {},
			}
		}
		counts
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn models_count_by_vendor() {
		let models = [
			"anthropic/claude-opus-4-5",
			"openai-codex/gpt-5.3-codex",
			"Claude Sonnet 4.5",
			"",
			"llama-3",
		]
		.map(str::to_owned);
		assert_eq!(AgentProviderCounts::of(&models), AgentProviderCounts {
			openai:    1,
			anthropic: 2,
		});
	}
}
