//! The exchange as plain text, outside Tern: thoughts in dim italics as they
//! stream, questions, replies and proposals in bold, and the user's answers
//! read a line at a time on stdin.

use std::io::{self, BufRead as _, IsTerminal as _, Write};

use crate::transcript::{Ask, Entry, Phase};

/// Prints [`Ask`]'s entries as they come, each once.
#[derive(Debug)]
pub struct Printer {
	/// Entries printed whole.
	shown:   usize,
	/// Bytes of the streaming entry after them printed so far.
	partial: usize,
	/// ANSI styles go out (stdout is a terminal).
	styled:  bool,
}

impl Printer {
	/// A printer to stdout.
	pub fn new() -> Self {
		Self { shown: 0, partial: 0, styled: io::stdout().is_terminal() }
	}

	/// Prints what `ask` added since the last call.
	pub fn print(&mut self, ask: &Ask) {
		let mut out = io::stdout().lock();
		while let Some(entry) = ask.entries.get(self.shown) {
			let live = ask.live(self.shown);
			let streamed = match entry {
				Entry::Thought(thought) => Some(("2;3", thought.text.as_str())),
				Entry::Text(text) => Some(("", text.as_str())),
				_ => None,
			};
			if let Some((style, text)) = streamed {
				let rest = text.get(self.partial..).unwrap_or_default();
				if !rest.is_empty() {
					let _ = write!(out, "{}", self.paint(style, rest));
					self.partial = text.len();
				}
				if live {
					break;
				}
				if self.partial > 0 {
					let _ = writeln!(out);
				}
			} else if let Some(line) = self.line(entry) {
				let _ = writeln!(out, "{line}");
			}
			self.shown += 1;
			self.partial = 0;
		}
		let _ = out.flush();
	}

	/// Asks for the user's line for `phase` on stdin: `None` at its end.
	pub fn read(&self, phase: &Phase) -> Option<String> {
		let prompt = match phase {
			Phase::Prompting => "? ",
			Phase::Deciding { .. } => {
				let hint = self.paint("2", &stencil_i18n::tr!("view.use_plain"));
				let _ = writeln!(io::stdout(), "{hint}");
				"› "
			},
			_ => "› ",
		};
		let mut out = io::stdout();
		let _ = write!(out, "{prompt}");
		let _ = out.flush();
		let mut line = String::new();
		let read = io::stdin().lock().read_line(&mut line);
		match read {
			Ok(0) | Err(_) => {
				let _ = writeln!(out);
				None
			},
			Ok(_) => Some(line),
		}
	}

	/// The line an entry that doesn't stream prints as; `None` for what the
	/// user typed (and for streamed entries, which print as they come).
	fn line(&self, entry: &Entry) -> Option<String> {
		Some(match entry {
			Entry::Prompt(_)
			| Entry::Answer(_)
			| Entry::Change(_)
			| Entry::Thought(_)
			| Entry::Text(_) => return None,
			Entry::Step(step) => self.paint("2", &format!("· {} {}", step.name, step.target)),
			Entry::Asked(question) => self.paint("1", &format!("? {question}")),
			Entry::Proposal(proposal) => format!(
				"{}\n  {}",
				self.paint("1", &format!("$ {}", proposal.command)),
				self.paint("2", &proposal.why)
			),
			Entry::Reply(reply) => self.paint("1", reply),
			Entry::Failed(why) => self.paint("31", why),
			Entry::Stopped => self.paint("2", &stencil_i18n::tr!("view.stopped")),
		})
	}

	/// `text` in SGR `style` when styles go out.
	fn paint(&self, style: &str, text: &str) -> String {
		if self.styled && !style.is_empty() {
			format!("\x1b[{style}m{text}\x1b[0m")
		} else {
			text.to_owned()
		}
	}
}
