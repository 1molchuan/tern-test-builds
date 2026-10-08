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
	/// Bubble text.
	pub speech:      String,
	/// Bubble style.
	pub bubble_kind: SpeechKind,
}

impl AgentReaction {
	/// Reaction for `agent` finishing a turn: the session title leads
	/// (`"Fix tests" finished.`), else the agent's name.
	pub fn finished(agent: &str, title: Option<&str>) -> Self {
		let speech = match trimmed(title) {
			Some(title) => format!("\"{title}\" finished."),
			None => format!("{agent} finished."),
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
	pub fn waiting(agent: &str, ask: Ask, title: Option<&str>) -> Self {
		let (animation, verb) = match ask {
			Ask::Question => (Animation::Tilt, "has a question"),
			Ask::Plan => (Animation::Pop, "wants plan approval"),
			Ask::Permission => (Animation::None, "needs your permission"),
		};
		let speech = match trimmed(title) {
			Some(title) => format!("{agent} {verb}: {title}."),
			None => format!("{agent} {verb}."),
		};
		Self { animation, sound: Sound::Alert, speech, bubble_kind: SpeechKind::Alert }
	}
}

/// `title` trimmed and cut to [`TITLE_MAX_CHARS`]; `None` when absent or
/// blank.
fn trimmed(title: Option<&str>) -> Option<String> {
	let title = title?.trim();
	(!title.is_empty()).then(|| title.chars().take(TITLE_MAX_CHARS).collect())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn finishing_quotes_the_trimmed_capped_title_else_names_the_agent() {
		assert_eq!(
			AgentReaction::finished("omp", Some("  Ship it \n")).speech,
			"\"Ship it\" finished."
		);
		assert_eq!(AgentReaction::finished("omp", Some("   ")).speech, "omp finished.");
		let long = AgentReaction::finished("omp", Some(&"x".repeat(100))).speech;
		assert_eq!(long.chars().count(), TITLE_MAX_CHARS + "\"\" finished.".len());
	}

	#[test]
	fn waiting_routes_each_ask() {
		let ask = AgentReaction::waiting("omp", Ask::Question, None);
		assert_eq!((ask.animation, ask.sound), (Animation::Tilt, Sound::Alert));
		assert_eq!(ask.speech, "omp has a question.");
		assert_eq!(ask.bubble_kind, SpeechKind::Alert);
		let plan = AgentReaction::waiting("omp", Ask::Plan, Some("ship-it"));
		assert_eq!(plan.animation, Animation::Pop);
		assert_eq!(plan.speech, "omp wants plan approval: ship-it.");
		let permission = AgentReaction::waiting("Hermes", Ask::Permission, None);
		assert_eq!(permission.animation, Animation::None);
		assert_eq!(permission.speech, "Hermes needs your permission.");
	}
}
