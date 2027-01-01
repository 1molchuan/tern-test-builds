//! The chat's name, asked of the agent itself.
//!
//! An agent names a session once, from its first prompt (Claude Code, Codex,
//! `OpenCode` from 2.5), or not at all, and the conversation moves on from
//! there. So the chat asks: once the first turn is answered and the session
//! has no name but its first prompt's, and again every [`EVERY`] prompts,
//! whether the name still fits. `/rename` asks at once.
//!
//! The question goes to a session of its own ([`super::errand`]): what the
//! user asked for, quoted, and the name so far. Nothing of it enters the
//! conversation or its usage.
//!
//! The name is stored where the sessions list reads it: at the agent
//! (`session/set_title`), else in Tern's marks. A session the user named
//! themselves is left alone.

use std::fmt::Write as _;

use stencil_acp::acp;

use super::{
	App,
	errand::{Ask, What},
	requests::Pending,
};
use crate::sessions::marks::Change;

/// How many prompts go by before the name is looked at again.
pub(super) const EVERY: usize = 5;

/// The most of one request quoted, in characters.
const QUOTED: usize = 240;

/// How many of the latest requests are quoted after the first.
const LATEST: usize = 6;

/// The longest name taken, in characters.
const NAME_MAX: usize = 60;

/// The agent's instructions for the session asked in, where it takes them.
/// The model reads them, so they aren't translated.
const SYSTEM: &str =
	"You name conversations. You reply with a short title and nothing else. You never use tools.";

/// What goes ahead of the requests. The model reads it, so it isn't
/// translated.
const ASK: &str = "This is not a task: use no tools, read no files and run no commands.\nName the \
                   conversation below for a list of chats. Reply with the title alone: at most 6 \
                   words (16 characters in Chinese, Japanese or Korean), in the language of the \
                   requests, without quotes or a full stop.";

/// The reply that leaves the name as it is.
const KEEP: &str = "KEEP";

/// The chat's name for its session.
#[derive(Default)]
pub(super) struct Titles {
	/// The session `since` and `asked` count for.
	of:     Option<acp::SessionId>,
	/// The prompts sent since its name was last asked about.
	since:  usize,
	/// It was asked about once.
	asked:  bool,
	/// The question out.
	asking: Option<Asking>,
}

/// A question about a session's name.
struct Asking {
	/// The session being named.
	of:      acp::SessionId,
	/// Its name when asked; `None` when it had none of its own.
	current: Option<String>,
	/// The user asked (`/rename`) and hears how it went.
	told:    bool,
}

impl Titles {
	/// Counts for `open` from here on: another session starts over.
	fn follow(&mut self, open: &acp::SessionId) {
		if self.of.as_ref() != Some(open) {
			self.of = Some(open.clone());
			self.since = 0;
			self.asked = false;
		}
	}
}

/// What a model said about the name.
#[derive(Debug, PartialEq, Eq)]
enum Said {
	/// The name still fits.
	Keep,
	/// A name.
	Name(String),
	/// Nothing to take for one.
	Nothing,
}

/// Reads a model's `reply`: its first line, without the quotes, marks and
/// labels models put around a title.
fn said(reply: &str) -> Said {
	let Some(line) = reply.lines().map(str::trim).find(|line| !line.is_empty()) else {
		return Said::Nothing;
	};
	let marks = |c: char| {
		c.is_whitespace()
			|| matches!(c, '"' | '\'' | '`' | '*' | '#' | '“' | '”' | '‘' | '’' | '「' | '」')
	};
	let ends = |c: char| marks(c) || matches!(c, '.' | '。');
	let mut name = line.trim_start_matches(marks).trim_end_matches(ends);
	for label in ["Title:", "title:", "标题：", "标题:"] {
		name = name
			.strip_prefix(label)
			.unwrap_or(name)
			.trim_start_matches(marks);
	}
	if name.eq_ignore_ascii_case(KEEP) {
		return Said::Keep;
	}
	if name.is_empty() || name.chars().count() > NAME_MAX || name.chars().any(char::is_control) {
		return Said::Nothing;
	}
	Said::Name(name.to_owned())
}

/// The question about a conversation in which the user asked for `prompts`
/// (oldest first), named `current` so far; `None` when nothing was asked
/// for yet.
fn question<'a>(
	prompts: impl DoubleEndedIterator<Item = &'a str>,
	current: Option<&str>,
) -> Option<String> {
	let quote = |text: &str| {
		let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
		match line.char_indices().nth(QUOTED) {
			Some((cut, _)) => format!("- {}…\n", &line[..cut]),
			None => format!("- {line}\n"),
		}
	};
	let all: Vec<&str> = prompts.collect();
	let (first, rest) = all.split_first()?;
	let mut text = format!("{}{ASK}", crate::model::OURS);
	if let Some(current) = current {
		let _ = write!(
			text,
			"\nIts title is now: {current}\nIf that still says what the conversation is about, reply \
			 with exactly: {KEEP}"
		);
	}
	text.push_str("\n\nWhat the user asked for, oldest first:\n");
	text.push_str(&quote(first));
	let skipped = rest.len().saturating_sub(LATEST);
	if skipped > 0 {
		let _ = writeln!(text, "- (… {skipped} more …)");
	}
	for prompt in &rest[skipped..] {
		text.push_str(&quote(prompt));
	}
	Some(text)
}

impl App {
	/// A prompt of the user's went to the agent.
	pub(super) fn title_prompted(&mut self) {
		if let Some(open) = &self.session.id {
			self.titles.follow(open);
			self.titles.since += 1;
		}
	}

	/// A turn was answered: the session's name is asked about when it has
	/// none of its own yet, or when enough was asked for since.
	pub(super) fn title_due(&mut self) {
		if !self.launch.titles || self.titles.asking.is_some() {
			return;
		}
		let Some(open) = self.session.id.clone() else {
			return;
		};
		self.titles.follow(&open);
		let unnamed = self.transcript.makeshift_title() && !self.titles.asked;
		if !unnamed && self.titles.since < EVERY {
			return;
		}
		if self.named_by_user(&open) {
			self.titles.since = 0;
			self.titles.asked = true;
			return;
		}
		self.ask_title(false);
	}

	/// Asks the agent about the open session's name; `told`: the user asked
	/// and hears how it went. Whether it was asked.
	pub(super) fn ask_title(&mut self, told: bool) -> bool {
		let ready = self.titles.asking.is_none();
		let Some(of) = self.session.id.clone().filter(|_| ready) else {
			return false;
		};
		let named = !self.transcript.makeshift_title();
		let current = self.transcript.session.title.clone().filter(|_| named);
		let Some(question) = question(self.transcript.prompts(), current.as_deref()) else {
			return false;
		};
		if !self.errand(What::Title, Ask {
			question,
			system: SYSTEM.into(),
			model: Vec::new(),
			capped: true,
		}) {
			return false;
		}
		self.titles.follow(&of);
		self.titles.since = 0;
		self.titles.asked = true;
		self.titles.asking = Some(Asking { of, current, told });
		true
	}

	/// The agent answered the question with `answer`: the session takes the
	/// name it gave, unless it is no longer the open one or got a name
	/// meanwhile.
	pub(super) fn title_answered(&mut self, answer: &str) {
		let Some(asking) = self.titles.asking.take() else {
			return;
		};
		// Another session is open by now, or the user named this one since.
		let named = !asking.told && self.named_by_user(&asking.of);
		if self.session.id.as_ref() != Some(&asking.of) || named {
			return;
		}
		// The agent's own name came while the first one was asked for.
		let named = asking.current.is_none() && !self.transcript.makeshift_title();
		match said(answer) {
			Said::Name(name) if !named || asking.told => {
				if asking.told {
					self.hint(stencil_i18n::tr!("app_titles.named", name = name.as_str()));
				}
				self.name_session(&asking.of, name);
			},
			Said::Name(_) => {},
			Said::Keep => {
				if asking.told {
					self.hint(stencil_i18n::tr!("app_titles.still_fits"));
				}
			},
			Said::Nothing => {
				tracing::debug!(answer, "no name in the agent's answer");
				if asking.told {
					let agent = self.name();
					self.hint(stencil_i18n::tr!("app_titles.no_name", agent = agent));
				}
			},
		}
	}

	/// The question went nowhere, for `why`: the session keeps its name.
	pub(super) fn title_failed(&mut self, why: &str) {
		let Some(asking) = self.titles.asking.take() else {
			return;
		};
		if asking.told {
			self.hint(stencil_i18n::tr!("app_titles.failed", error = why));
		}
	}

	/// The agent exited: the question went with it.
	pub(super) fn titles_gone(&mut self) {
		self.titles.asking = None;
	}

	/// Gives session `id` the name `title`, Tern's own: on the pane, and
	/// where the sessions list reads it.
	fn name_session(&mut self, id: &acp::SessionId, title: String) {
		self.transcript.session.title = Some(title.clone());
		self.index_session(Some(&title));
		match self.title_method() {
			Some(method) => {
				let request = acp::SetSessionTitleRequest::new(id.clone(), title);
				self.request(method, &request, Pending::TitleStore);
			},
			None => self.mark_quietly(id, Change::Title(title)),
		}
	}

	/// `/rename NAME` names the open session; `/rename` alone has the agent
	/// name it again, from what the conversation is about now.
	pub(super) fn rename_command(&mut self, name: &str) {
		let Some(open) = self.session.id.clone().filter(|_| !self.opening_session()) else {
			return self.hint(stencil_i18n::tr!("app_titles.no_session"));
		};
		if !name.is_empty() {
			return self.rename_session(open, name.to_owned());
		}
		if self.titles.asking.is_some() {
			return self.hint(stencil_i18n::tr!("app_titles.naming"));
		}
		self.mark_quietly(&open, Change::Chosen(false));
		if self.ask_title(true) {
			self.hint(stencil_i18n::tr!("app_titles.naming"));
		} else {
			self.hint(stencil_i18n::tr!("app_titles.nothing_to_name"));
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_reply_is_read_as_a_name_without_what_models_put_around_it() {
		assert_eq!(said("侧栏用量与设置开关"), Said::Name("侧栏用量与设置开关".to_owned()));
		assert_eq!(said("\n \"Fix the build.\"\nIt names…"), Said::Name("Fix the build".to_owned()));
		assert_eq!(said("**Title:** `Sidebar usage`"), Said::Name("Sidebar usage".to_owned()));
		assert_eq!(said("标题：「留数定理」。"), Said::Name("留数定理".to_owned()));
		assert_eq!(said(" keep.\n"), Said::Keep);
		assert_eq!(said("KEEP"), Said::Keep);
		assert_eq!(said("  \n"), Said::Nothing);
		assert_eq!(said(&"word ".repeat(20)), Said::Nothing, "a sentence is no name");
	}

	#[test]
	fn the_question_quotes_the_first_request_and_the_latest_cut_to_a_line_each() {
		let long = format!("first\nline two {}", "x".repeat(400));
		let prompts: Vec<String> = std::iter::once(long)
			.chain((2..=9).map(|n| format!("request {n}")))
			.collect();
		let asked = question(prompts.iter().map(String::as_str), Some("Old name")).expect("asked");
		assert!(asked.starts_with(crate::model::OURS), "hidden where an agent replays it");
		assert!(asked.contains("Its title is now: Old name\n") && asked.contains("exactly: KEEP"));
		let quoted: Vec<&str> = asked
			.lines()
			.filter(|line| line.starts_with("- "))
			.collect();
		assert_eq!(quoted.len(), 8, "the first, what was left out, the latest six: {quoted:?}");
		assert!(quoted[0].starts_with("- first line two xxx") && quoted[0].ends_with('…'));
		assert_eq!(quoted[0].chars().count(), 2 + QUOTED + 1);
		assert_eq!(quoted[1], "- (… 2 more …)");
		assert_eq!((quoted[2], quoted[7]), ("- request 4", "- request 9"));
		let first = question(["only this"].into_iter(), None).expect("asked");
		assert!(!first.contains("KEEP") && first.ends_with("- only this\n"));
		assert_eq!(question(std::iter::empty(), None), None);
	}
}
