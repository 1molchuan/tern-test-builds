//! The prompt a chat sends to an agent and the part its author wrote.
//! The window also reads the original wake id to acknowledge delivery.
//! And what the window and the chat both know of the agents.

use std::ops::Range;

/// The dock property in which a chat tells the window that keeps the task it
/// works on how it stands, an object:
///
/// - `own`: its transcript is the open session's own; neither a subagent's
///   conversation nor a session still loading stands in its place.
/// - `was`: the sessions (`<agent>:<session>`) this one took the place of as
///   its user went back in the conversation, which an agent does in a session
///   of its own. It is the same chat.
/// - `session`: the one that is open, which this tells of. The terminal hears
///   its name first.
pub const STANDING: &str = "ternChat";

/// Whether agent `id` goes on by itself with what it left at work.
///
/// Once a subagent or a command that still ran as its turn ended is done, it
/// starts a turn nobody asked for. Others take that up only with their next
/// prompt.
#[must_use]
pub fn goes_on_by_itself(id: &str) -> bool {
	matches!(id, "claude" | "opencode")
}

/// The boundary before the instructions appended by the window.
pub const INSTRUCTIONS: &str = "\n\n[tern orchestration]";

/// A handoff travels after the actual draft and any orchestration note.
/// The byte count distinguishes the generated trailer from a quoted example.
const HANDOFF: &str = "\n\n[tern handoff ";
/// Maximum UTF-8 bytes of historical context per transfer.
pub const HANDOFF_LIMIT: usize = 16_000;

/// Add the one-time historical context to the new prompt.
#[must_use]
pub fn with_handoff(prompt: &str, context: &str) -> String {
	format!("{prompt}{HANDOFF}{}]\n{context}", context.len())
}

/// Separate history before parsing file mentions, commands or other notes.
#[must_use]
pub fn split_handoff(text: &str) -> (&str, Option<&str>) {
	if let Some((draft, trailer)) = text.rsplit_once(HANDOFF)
		&& let Some((size, context)) = trailer.split_once("]\n")
		&& context.len() <= HANDOFF_LIMIT
		&& size.parse::<usize>() == Ok(context.len())
		&& context.starts_with("[Tern] <handoff_context>\n")
		&& context.ends_with("\n</handoff_context>")
	{
		return (draft, Some(context));
	}
	(text, None)
}

/// A wake carries a 12-hex-digit receipt and the watched tasks.
#[must_use]
pub fn wake(text: &str) -> Option<&str> {
	let (text, _) = split_handoff(text);
	let (id, rest) = text
		.trim_start()
		.strip_prefix("[tern wake ")?
		.split_once(']')?;
	(id.len() == 12
		&& id.bytes().all(|b| b.is_ascii_hexdigit())
		&& rest.contains("\n- ")
		&& rest.contains("agents read"))
	.then_some(id)
}

/// What an agent's word to the chat it works for starts with
/// (`stage.tasks.message`).
const MESSAGE: &str = "[tern message ";

/// Whether `text` is what an agent has to say to the chat it works for.
#[must_use]
pub fn is_message(text: &str) -> bool {
	text.trim_start().starts_with(MESSAGE)
}

/// The tasks the wake `text` tells of, by name and id.
#[must_use]
pub fn news(text: &str) -> Vec<(&str, &str)> {
	if wake(text).is_none() {
		return Vec::new();
	}
	text.lines().filter_map(news_of).collect()
}

/// The task a wake's `line` tells of: `- TITLE (ID): …`, whatever parentheses
/// the title has of its own.
fn news_of(line: &str) -> Option<(&str, &str)> {
	let line = line.strip_prefix("- ")?;
	line.match_indices("): ").find_map(|(end, _)| {
		let (title, id) = line.split_at_checked(end.checked_sub(12)?)?;
		let id = id.get(..12)?;
		let title = title.strip_suffix(" (")?;
		id.bytes()
			.all(|b| b.is_ascii_hexdigit())
			.then_some((title, id))
	})
}

/// Split only a generated suffix so an example in the draft stays intact.
#[must_use]
pub fn split(text: &str) -> (&str, Option<&str>) {
	let (text, _) = split_handoff(text);
	if let Some((draft, instructions)) = text.rsplit_once(INSTRUCTIONS)
		&& (instructions
			.starts_with("\nDelegate to the requested agent(s) using \"$TERN_EXE\" agents")
			|| instructions
				.starts_with("\nReferenced chats you can read with \"$TERN_EXE\" agents read"))
	{
		return (draft, Some(instructions));
	}
	(text, None)
}

/// What to show in prompt history, the transcript and a draft taken back for
/// editing.
#[must_use]
pub fn visible(text: &str) -> &str {
	if wake(text).is_some() {
		""
	} else {
		split(text).0
	}
}

fn boundary(before: &str) -> bool {
	!before
		.chars()
		.next_back()
		.is_some_and(|c| c.is_ascii_alphanumeric() || "_/-.:@~\\#＃[".contains(c))
		&& (before.ends_with(char::is_whitespace)
			|| !before
				.split_whitespace()
				.next_back()
				.is_some_and(|word| word.contains("://")))
}

/// A label used more than once in a paragraph can also occur as a
/// substring of a longer name or a URL. Only render entire mentions.
#[must_use]
pub fn standalone(before: &str, after: &str) -> bool {
	boundary(before) && ends_name(after)
}

fn ends_name(after: &str) -> bool {
	after
		.chars()
		.next()
		.is_none_or(|c| !c.is_ascii_alphanumeric() && !"_-/.".contains(c))
}

fn matches_id(tail: &str, id: &str) -> bool {
	!id.is_empty()
		&& tail
			.get(..id.len())
			.is_some_and(|s| s.eq_ignore_ascii_case(id))
		&& ends_name(&tail[id.len()..])
}

/// Fully resolved, unambiguous launch tokens for routing a draft.
#[must_use]
pub fn exact_mentions(text: &str, available: &[String]) -> Vec<Range<usize>> {
	let mut found = Vec::new();
	for (at, mark) in text.match_indices(['#', '＃']) {
		if !boundary(&text[..at]) {
			continue;
		}
		let tail = &text[at + mark.len()..];
		let mut matches = available.iter().filter(|token| matches_id(tail, token));
		if let Some(token) = matches.next()
			&& matches.next().is_none()
		{
			found.push(at..at + mark.len() + token.len());
		}
	}
	found
}

/// Agent and chat names for display. Remote machines need not be available
/// locally, or still connected when a session is reopened.
pub fn mentions<'a>(text: &str, ids: impl Iterator<Item = &'a str> + Clone) -> Vec<Range<usize>> {
	let mut out: Vec<Range<usize>> = Vec::new();
	for (at, mark) in text.match_indices(['#', '＃', '@']) {
		if out.last().is_some_and(|r| at < r.end) || !boundary(&text[..at]) {
			continue;
		}
		let body = &text[at + mark.len()..];
		if let Some(title) = body.strip_prefix('[') {
			if let Some((name, _)) = title.split_once(']')
				&& name.contains(" · ")
				&& !name.contains('\n')
			{
				out.push(at..at + mark.len() + name.len() + 2);
			}
		} else if mark != "@" {
			let end = body
				.find(|c: char| c.is_whitespace() || "[]()#＃，。！？、".contains(c))
				.unwrap_or(body.len());
			let host = body[..end].rfind('/').map_or(0, |i| i + 1);
			if let Some(id) = ids.clone().find(|id| matches_id(&body[host..], id)) {
				out.push(at..at + mark.len() + host + id.len());
			}
		}
	}
	out
}

/// Names from the generated footer, including agents removed since the turn.
#[must_use]
pub fn delegated<'a>(draft: &'a str, instructions: &str) -> Vec<&'a str> {
	let ids = instructions
		.lines()
		.filter_map(|line| line.strip_prefix("- agent=")?.split_whitespace().next());
	mentions(draft, ids)
		.into_iter()
		.map(|r| &draft[r])
		.collect()
}
