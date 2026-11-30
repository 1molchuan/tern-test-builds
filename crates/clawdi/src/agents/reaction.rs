//! What the pet does when a session finishes or waits for the user.
//!
//! A port of `AgentReaction.swift`: pure routing of those moments to an
//! animation, a sound, speech and a bubble style.

use super::Ask;
use crate::state::SpeechKind;

/// Longest session title quoted in a bubble, in characters.
pub const TITLE_MAX_CHARS: usize = 80;

/// Body animation played for a reaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Animation {
	/// The celebratory jump.
	Jump,
	/// A curious head tilt (a question).
	Tilt,
	/// A scale pop (plan approval).
	Pop,
	/// A shake.
	Shake,
	/// No body animation.
	None,
}

/// Sound played for a reaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sound {
	/// The completion meow.
	Completion,
	/// The alert meow.
	Alert,
	/// Silence.
	None,
}

/// A routed reaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentReaction {
	/// Body animation.
	pub animation:   Animation,
	/// Sound.
	pub sound:       Sound,
	/// The bubble's source and interpolation values.
	pub speech:      ReactionSpeech,
	/// Bubble style.
	pub bubble_kind: SpeechKind,
}

/// Session data retained so the visible bubble can be translated on a locale
/// change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReactionSpeech {
	/// A named agent finished.
	Finished(String),
	/// A session with a title finished.
	FinishedTitle(String),
	/// The agent is waiting for the user.
	Waiting {
		/// Name of the agent.
		agent: String,
		/// What the agent is waiting for.
		ask:   Ask,
		/// The session's title, if any.
		title: Option<String>,
	},
}

impl ReactionSpeech {
	/// Formats this bubble for the active locale, preserving agent names and
	/// session titles.
	pub fn text(&self) -> String {
		use stencil_i18n::tr;
		match self {
			Self::Finished(agent) => tr!("reaction.finished", agent = agent.as_str()),
			Self::FinishedTitle(title) => tr!("reaction.finished_title", title = title.as_str()),
			Self::Waiting { agent, ask, title } => {
				let agent = agent.as_str();
				match (ask, title.as_deref()) {
					(Ask::Question, None) => tr!("reaction.question", agent = agent),
					(Ask::Question, Some(title)) => {
						tr!("reaction.question_title", agent = agent, title = title)
					},
					(Ask::Plan, None) => tr!("reaction.plan", agent = agent),
					(Ask::Plan, Some(title)) => tr!("reaction.plan_title", agent = agent, title = title),
					(Ask::Permission, None) => tr!("reaction.permission", agent = agent),
					(Ask::Permission, Some(title)) => {
						tr!("reaction.permission_title", agent = agent, title = title)
					},
				}
			},
		}
	}
}

impl AgentReaction {
	/// Reaction for `agent` finishing a turn: the session title leads
	/// (`"Fix tests" finished.`), else the agent's name.
	pub fn finished(agent: String, title: Option<String>) -> Self {
		let speech = match title.and_then(trimmed) {
			Some(title) => ReactionSpeech::FinishedTitle(title),
			None => ReactionSpeech::Finished(agent),
		};
		Self {
			animation: Animation::Jump,
			sound: Sound::Completion,
			speech,
			bubble_kind: SpeechKind::Notice,
		}
	}

	/// Reaction for `agent` waiting for the user: a question tilts, plan
	/// approval pops, a permission request is a plain nudge.
	pub fn waiting(agent: String, ask: Ask, title: Option<String>) -> Self {
		let animation = match ask {
			Ask::Question => Animation::Tilt,
			Ask::Plan => Animation::Pop,
			Ask::Permission => Animation::None,
		};
		let speech = ReactionSpeech::Waiting { agent, ask, title: title.and_then(trimmed) };
		Self { animation, sound: Sound::Alert, speech, bubble_kind: SpeechKind::Alert }
	}
}

/// `title` trimmed and cut to [`TITLE_MAX_CHARS`]; `None` when absent or
/// blank.
fn trimmed(mut title: String) -> Option<String> {
	let leading = title.len() - title.trim_start().len();
	let trimmed = title[leading..].trim_end();
	if trimmed.is_empty() {
		return None;
	}
	let len = trimmed
		.char_indices()
		.nth(TITLE_MAX_CHARS)
		.map_or(trimmed.len(), |(i, _)| i);
	title.truncate(leading + len);
	if leading > 0 {
		title.drain(..leading);
	}
	Some(title)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn finishing_quotes_the_trimmed_capped_title_else_names_the_agent() {
		assert_eq!(
			AgentReaction::finished("omp".into(), Some("  Ship it \n".into()))
				.speech
				.text(),
			"\"Ship it\" finished."
		);
		assert_eq!(
			AgentReaction::finished("omp".into(), Some("   ".into()))
				.speech
				.text(),
			"omp finished."
		);
		let long = AgentReaction::finished("omp".into(), Some("x".repeat(100)))
			.speech
			.text();
		assert_eq!(long.chars().count(), TITLE_MAX_CHARS + "\"\" finished.".len());
	}

	#[test]
	fn waiting_routes_each_ask() {
		let ask = AgentReaction::waiting("omp".into(), Ask::Question, None);
		assert_eq!((ask.animation, ask.sound), (Animation::Tilt, Sound::Alert));
		assert_eq!(ask.speech.text(), "omp has a question.");
		assert_eq!(ask.bubble_kind, SpeechKind::Alert);
		let plan = AgentReaction::waiting("omp".into(), Ask::Plan, Some("ship-it".into()));
		assert_eq!(plan.animation, Animation::Pop);
		assert_eq!(plan.speech.text(), "omp wants plan approval: ship-it.");
		let permission = AgentReaction::waiting("Hermes".into(), Ask::Permission, None);
		assert_eq!(permission.animation, Animation::None);
		assert_eq!(permission.speech.text(), "Hermes needs your permission.");
	}
}
