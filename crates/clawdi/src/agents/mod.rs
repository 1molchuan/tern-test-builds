//! What the pet hears about coding agents.
//!
//! Tern watches the omp sessions in its panes (their TSP surfaces: progress,
//! overlays, tool cards) and tells the pet what changed ([`AgentNews`],
//! through [`crate::pet::Pet::feed`]); the pet turns it into thinking dots,
//! provider badges, edit pops and reactions ([`reaction`]).

pub mod reaction;

use stencil_tern_icons::Icon;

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

/// A model vendor shown in the thinking bubble.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AgentProvider {
	/// `OpenAI` (GPT and Codex).
	OpenAi,
	/// Anthropic (Claude).
	Anthropic,
	/// Google (Gemini and Gemma).
	Google,
	/// Z.ai (GLM).
	Zai,
	/// Moonshot AI (Kimi).
	Kimi,
	/// `DeepSeek`.
	DeepSeek,
	/// Alibaba (Qwen).
	Qwen,
	/// xAI (Grok).
	Xai,
	/// Mistral AI.
	Mistral,
	/// `MiniMax`.
	MiniMax,
}

impl AgentProvider {
	/// Providers in badge order.
	pub const ALL: [Self; 10] = [
		Self::OpenAi,
		Self::Anthropic,
		Self::Google,
		Self::Zai,
		Self::Kimi,
		Self::DeepSeek,
		Self::Qwen,
		Self::Xai,
		Self::Mistral,
		Self::MiniMax,
	];

	/// Stable name for the provider.
	pub const fn name(self) -> &'static str {
		match self {
			Self::OpenAi => "openai",
			Self::Anthropic => "anthropic",
			Self::Google => "google",
			Self::Zai => "zai",
			Self::Kimi => "kimi",
			Self::DeepSeek => "deepseek",
			Self::Qwen => "qwen",
			Self::Xai => "xai",
			Self::Mistral => "mistral",
			Self::MiniMax => "minimax",
		}
	}

	/// The provider's logo in Tern's icon set, shown on its badge.
	pub const fn icon(self) -> Icon {
		match self {
			Self::OpenAi => Icon::ProviderOpenai,
			Self::Anthropic => Icon::ProviderAnthropic,
			Self::Google => Icon::ProviderGemini,
			Self::Zai => Icon::ProviderZai,
			Self::Kimi => Icon::ProviderKimiCode,
			Self::DeepSeek => Icon::ProviderDeepseek,
			Self::Qwen => Icon::ProviderQwenPortal,
			Self::Xai => Icon::ProviderXai,
			Self::Mistral => Icon::ProviderMistral,
			Self::MiniMax => Icon::ProviderMinimax,
		}
	}

	/// Best-effort model vendor, preferring the model name over its host.
	pub fn from_model(model: &str) -> Option<Self> {
		let id = model.to_ascii_lowercase();
		fn identify(id: &str) -> Option<AgentProvider> {
			let has = |tokens: &[&str]| tokens.iter().any(|token| id.contains(token));
			if has(&["anthropic", "claude", "sonnet", "opus", "haiku"]) {
				Some(AgentProvider::Anthropic)
			} else if has(&["deepseek"]) {
				Some(AgentProvider::DeepSeek)
			} else if has(&["qwen", "alibaba", "dashscope"]) {
				Some(AgentProvider::Qwen)
			} else if has(&["gemini", "gemma", "google"]) {
				Some(AgentProvider::Google)
			} else if has(&["z.ai", "z-ai", "zai", "zhipu", "glm"]) {
				Some(AgentProvider::Zai)
			} else if has(&["kimi", "moonshot"]) {
				Some(AgentProvider::Kimi)
			} else if has(&["grok", "xai", "x-ai"]) {
				Some(AgentProvider::Xai)
			} else if has(&["mistral", "codestral", "devstral", "ministral", "pixtral", "magistral"]) {
				Some(AgentProvider::Mistral)
			} else if has(&["minimax"]) {
				Some(AgentProvider::MiniMax)
			} else if has(&["openai", "gpt", "codex"]) {
				Some(AgentProvider::OpenAi)
			} else {
				None
			}
		}
		identify(id.rsplit('/').next().unwrap_or(&id)).or_else(|| identify(&id))
	}
}

/// Counts of working models in provider badge order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AgentProviderCounts([u32; AgentProvider::ALL.len()]);

impl AgentProviderCounts {
	/// Tally the recognized vendors of `models`.
	pub fn of(models: &[String]) -> Self {
		let mut counts = Self::default();
		for model in models {
			if let Some(provider) = AgentProvider::from_model(model)
				&& let Some(index) = AgentProvider::ALL.iter().position(|p| *p == provider)
			{
				counts.0[index] = counts.0[index].saturating_add(1);
			}
		}
		counts
	}

	/// Number of working models for `provider`.
	pub fn get(self, provider: AgentProvider) -> u32 {
		AgentProvider::ALL
			.iter()
			.position(|p| *p == provider)
			.map_or(0, |i| self.0[i])
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn models_count_by_vendor_and_not_host() {
		let models = [
			"anthropic/claude-opus-4-5",
			"openai-codex/gpt-5.3-codex",
			"Claude Sonnet 4.5",
			"google/gemini-3-pro",
			"z-ai/glm-5",
			"moonshot/kimi-k2",
			"openai-compatible/deepseek-v3",
			"qwen3-coder",
			"xai/grok-4",
			"mistral/devstral",
			"minimax-m2",
			"",
			"llama-3",
		]
		.map(str::to_owned);
		let counts = AgentProviderCounts::of(&models);
		for provider in AgentProvider::ALL {
			assert_eq!(
				counts.get(provider),
				if provider == AgentProvider::Anthropic {
					2
				} else {
					1
				},
				"{provider:?}"
			);
		}
	}
}
