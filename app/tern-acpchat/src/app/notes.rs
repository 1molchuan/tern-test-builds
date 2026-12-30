//! What the model is told ahead of a prompt, for it alone.
//!
//! An agent written for a terminal tells its model that it writes for one,
//! and the model then spells formulas out in plain text and code blocks. The
//! chat is no terminal: the first prompt of a session from here says what it
//! draws, and so does the first one after the agent compacted the context,
//! which may have dropped it. With it goes how to use the secrets the
//! conversation names ([`super::guard`]).
//!
//! Every note starts as one of [`crate::model::NOTES`] does: Claude Code and
//! Codex replay a session's prompts without the blocks' annotations, and
//! the transcript knows a note of its own by how it begins.

use stencil_acp::acp;

use super::App;

/// What the chat draws of a reply, after [`crate::model::OURS`].
const DRAWS: &str = "Your replies are shown in Tern's chat, not in a plain terminal. It renders \
                     Markdown (headings, lists, tables, fenced code with syntax highlighting, \
                     Mermaid diagrams in ```mermaid fences) and typesets LaTeX math. Write \
                     formulas as LaTeX, `$…$` inline and `$$…$$` on lines of their own, not as \
                     plain text or in code blocks. Tern renders SVG figures, including inline UI \
                     mockups, only in Markdown fences. For each figure, put ```svg on its own \
                     line, then one complete <svg>...</svg> document with a viewBox, then ``` on \
                     its own line. Keep captions outside the fence.";

/// `text` as a block the agent reads and no transcript shows.
pub(super) fn for_the_model(text: String) -> acp::ContentBlock {
	acp::ContentBlock::Text(
		acp::TextContent::new(text)
			.annotations(acp::Annotations::new().audience(vec![acp::Role::Assistant])),
	)
}

impl App {
	/// The notes a prompt of `text` goes out behind, in the order the model
	/// reads them.
	pub(super) fn notes(&mut self, text: &str) -> Vec<acp::ContentBlock> {
		let stand = (self.session.id.clone(), self.transcript.compactions());
		let first = self.briefed.as_ref() != Some(&stand);
		self.briefed = Some(stand);
		let mut notes = Vec::new();
		if first && self.launch.draws {
			notes.push(for_the_model(format!("{}{DRAWS}", crate::model::OURS)));
		}
		notes.extend(self.brief_secrets(text, first).map(for_the_model));
		notes
	}
}
