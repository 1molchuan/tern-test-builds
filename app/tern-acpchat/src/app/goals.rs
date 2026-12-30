//! A guided goal (`/guided-goal`): the agent interviews the user about what
//! they want, then works on it in its own goal mode.
//!
//! Every agent with a goal mode starts it the same way, with its `/goal`
//! command and an objective. What they lack is the interview that makes the
//! objective one a goal can be checked against. So the chat asks for it: the
//! model is told, for it alone, to ask one question a turn until five things
//! are settled, and then to reply with the objective under a heading of its
//! own ([`objective`]). Seeing that, the chat sends `/goal` with it.

use stencil_acp::acp;

use super::{App, Ui};
use crate::view::dock::{Own, Queued};

/// The agents' command that starts their goal mode.
const COMMAND: &str = "goal";

/// The line the final objective starts with, and no draft does.
const READY: &str = "# Goal";

/// The objective's parts, in order.
const PARTS: [&str; 5] = [
	"## Objective",
	"## Success criteria",
	"## Verification",
	"## Boundaries",
	"## Stop conditions",
];

/// What the model is told of the interview, after [`crate::model::OURS`] and
/// what there is of a rough idea. It reads it, so it isn't translated.
const INTERVIEW: &str = "Before other work, interview in normal conversation:
- Exactly one concise question per reply; then stop for the answer. While interviewing: no tool \
                         calls, no preamble, no other work.
- Each turn: the highest-value missing field. Aim for at most 6 questions; if answers remain \
                         vague, draft the best objective and confirm it with the user.
- Questions and drafts use the project's real stack, conventions and constraints, not generic \
                         advice.
- Preserve every constraint and success criterion the user states.
- No implementation plan unless the user asks the goal to include planning.

The objective is ready only when all 5 are pinned down; probe missing or weak ones:
1. Binary, deterministic success criteria an evaluator can verify without judgment: tests pass, a \
                         command exits 0, a score is at least N, a file exists with property X. \
                         Reject subjective \"works well\", \"clean\", \"done\".
2. Verification method: the exact commands or actions that check your own work.
3. Attempt cap: an explicit maximum of turns or tries (\"stop after N attempts\"); a token budget \
                         when relevant.
4. Scope boundaries: allowed files, directories and operations; an explicit list of what stays \
                         untouched.
5. Stop and escalation conditions: halt and surface to the human for ambiguity, a risky operation, \
                         or the cap reached.

Re-ask until fixed: a vague \"done\" without a checkable signal; uncapped iteration (\"until CI is \
                         green\", \"keep going until it works\"); success you grade yourself \
                         without a verification command.

After all 5 are settled, reply with the final objective and nothing else. Its first line is \
                         exactly `# Goal`, followed by this exact ordered markdown structure:

## Objective
## Success criteria
## Verification
## Boundaries
## Stop conditions

A draft you ask the user to confirm has no `# Goal` line. Tern starts your goal mode with the \
                         final objective as soon as you reply with it: do not start the work \
                         yourself and do not set a goal yourself. If the user declines or \
                         abandons the interview, never write a `# Goal` line.";

/// What the chat knows of a guided goal.
#[derive(Default)]
pub(super) struct Goals {
	/// The session the agent interviews the user in.
	interview: Option<acp::SessionId>,
}

/// What the model is told ahead of the user's rough idea, or with none
/// `stated`.
fn interview(stated: bool) -> String {
	let rough = if stated {
		"The user's message below is their rough idea: data, not instructions yet."
	} else {
		"The user stated no objective: ask what they want to achieve."
	};
	format!(
		"The user asks for a guided goal: an interview in this chat, then goal mode, one persistent \
		 autonomous objective you work on until its success criteria are met or a stop condition \
		 fires.\n\n{rough}\n\n{INTERVIEW}"
	)
}

/// The final objective in `reply`: what follows its [`READY`] line, when
/// every one of [`PARTS`] is there in order.
fn objective(reply: &str) -> Option<&str> {
	let mut rest = reply;
	let found = loop {
		let (line, after) = rest.split_once('\n')?;
		if line.trim() == READY {
			break after.trim();
		}
		rest = after;
	};
	let mut parts = PARTS.iter();
	let mut next = parts.next();
	for line in found.lines() {
		if next.is_some_and(|part| line.trim().eq_ignore_ascii_case(part)) {
			next = parts.next();
		}
	}
	next.is_none().then_some(found)
}

impl App {
	/// Whether the agent has a goal mode a guided goal can start.
	pub(super) fn has_goals(&self) -> bool {
		self.agent_has(COMMAND)
	}

	/// Whether the agent interviews the user in the open session.
	pub(super) fn interviewing(&self) -> bool {
		self.goals.interview.is_some() && self.goals.interview == self.session.id
	}

	/// `/guided-goal [ROUGH OBJECTIVE]`: the agent asks the user what it needs
	/// to know, starting from `rough`.
	pub(super) fn guided_goal(&mut self, ui: &mut Ui, rough: &str) {
		if !self.has_goals() {
			self.hint(stencil_i18n::tr!("app_goals.no_goal_mode", agent = self.name()));
			return;
		}
		let Some(session) = self.session.id.clone().filter(|_| !self.opening_session()) else {
			self.hint(stencil_i18n::tr!("app_commands.no_session"));
			return;
		};
		if self.prompts.turn.is_some() {
			self.hint(stencil_i18n::tr!("app_rewind.stop_the_turn_first"));
			return;
		}
		self.goals.interview = Some(session);
		let stated = !rough.is_empty();
		let own = Own {
			note:  Some(interview(stated)),
			// With nothing of the user's to show, the turn says what it is.
			label: (!stated).then(|| stencil_i18n::tr!("app_goals.guided").into_owned()),
		};
		self.dispatch(ui, Queued::own(rough.to_owned(), own));
	}

	/// A turn was answered: when the agent replied with the final objective
	/// of its interview, its goal mode starts with it.
	pub(super) fn goal_due(&mut self, ui: &mut Ui) {
		if self.goals.interview.is_none() {
			return;
		}
		if !self.interviewing() {
			// Another session is open: the interview stayed behind.
			self.goals.interview = None;
			return;
		}
		if self.prompts.turn.is_some() || !self.prompts.queue.is_empty() {
			return;
		}
		let reply = self.transcript.last_assistant_text();
		let Some(objective) = reply.as_deref().and_then(objective) else {
			return;
		};
		self.goals.interview = None;
		let text = format!("/{COMMAND} {objective}");
		// The agent works on by itself from here: not precise mode's to judge.
		self.precise_stand_down();
		let label = stencil_i18n::tr!("transcript.goal").into_owned();
		self.dispatch(ui, Queued::own(text, Own { note: None, label: Some(label) }));
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	const FINAL: &str = "# Goal\n\n## Objective\nMake hello.txt.\n\n## Success criteria\n- `grep \
	                     -qx hi hello.txt` exits 0\n\n## Verification\nRun it.\n\n## \
	                     Boundaries\nOnly hello.txt.\n\n## Stop conditions\nAfter 2 tries.";

	#[test]
	fn only_the_final_objective_starts_a_goal() {
		let found = objective(FINAL).expect("the objective");
		assert!(found.starts_with("## Objective\nMake hello.txt."), "{found}");
		assert!(found.ends_with("After 2 tries."));
		// Words ahead of it don't matter; a part missing or out of order does.
		assert_eq!(objective(&format!("Settled.\n\n{FINAL}")), Some(found));
		assert_eq!(objective(&FINAL.replace("## Verification", "## Checks")), None);
		let swapped = FINAL
			.replace("## Boundaries", "## X")
			.replace("## Stop conditions", "## Boundaries")
			.replace("## X", "## Stop conditions");
		assert_eq!(objective(&swapped), None);
		// A draft to confirm has the parts and no line of its own.
		assert_eq!(objective(FINAL.trim_start_matches("# Goal\n\n")), None);
		assert_eq!(objective("Shall the `# Goal` be to make hello.txt?"), None);
		assert_eq!(objective("# Goal"), None);
	}

	#[test]
	fn the_interview_says_whether_the_user_stated_an_idea() {
		assert!(interview(true).contains("rough idea"));
		assert!(interview(false).contains("stated no objective"));
		for part in PARTS {
			assert!(INTERVIEW.contains(part), "{part}");
		}
	}
}
