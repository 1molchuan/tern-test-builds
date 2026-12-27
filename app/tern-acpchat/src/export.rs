//! `/export`: the conversation as Markdown.

use std::fmt::Write as _;

use jiff::{Timestamp, tz::TimeZone};

use crate::{
	model::{Block, Entry, PlanBody, Tool, ToolStatus},
	transcript::Transcript,
};

/// The file name an export gets: the session's title, else the agent, and
/// the local time.
pub fn file_name(title: Option<&str>, agent: &str, now: Timestamp) -> String {
	let mut stem = String::new();
	for c in title.unwrap_or(agent).chars().take(60) {
		if c.is_alphanumeric() {
			stem.push(c);
		} else if !stem.is_empty() && !stem.ends_with('-') {
			stem.push('-');
		}
	}
	let stem = stem.trim_end_matches('-');
	let stem = if stem.is_empty() { "chat" } else { stem };
	format!("{stem}-{}.md", now.to_zoned(TimeZone::system()).strftime("%Y%m%d-%H%M%S"))
}

/// The conversation: prompts, replies, plans and one line per tool call.
/// Thoughts and tool output are left out. `None` before the first prompt.
pub fn markdown(transcript: &Transcript, agent: &str) -> Option<String> {
	let title = transcript.session.title.as_deref().unwrap_or(agent);
	let mut out = format!("# {}\n", title.trim());
	let mut any = false;
	for item in transcript.items() {
		match &item.entry {
			Entry::User(user) if tern_mentions::wake(&user.text).is_none() => {
				any = true;
				let _ = write!(
					out,
					"\n## {}\n\n{}\n",
					stencil_i18n::tr!("export.you"),
					user.visible().trim()
				);
				for attachment in &user.attachments {
					let _ = writeln!(out, "\n- {}", attachment.name);
				}
			},
			Entry::Turn(turn) => {
				let mut head = false;
				let mut list = false;
				for block in &turn.blocks {
					let (text, line) = match block {
						Block::Text(text, _) if !text.trim().is_empty() => {
							(text.trim().to_owned(), false)
						},
						Block::Tool(tool) => (call(tool), true),
						Block::PlanDoc(doc) if !doc.removed => match &doc.body {
							PlanBody::Markdown(text) | PlanBody::File { text: Some(text), .. } => {
								(text.trim().to_owned(), false)
							},
							_ => continue,
						},
						_ => continue,
					};
					if !head {
						head = true;
						let _ = write!(out, "\n## {agent}\n");
					}
					// Calls in a row make one list.
					if !(line && list) {
						out.push('\n');
					}
					list = line;
					out.push_str(&text);
					out.push('\n');
				}
			},
			_ => {},
		}
	}
	any.then_some(out)
}

/// A call's line: its title as code, marked when it failed or was stopped.
fn call(tool: &Tool) -> String {
	let title = if tool.title.trim().is_empty() {
		&tool.name
	} else {
		&tool.title
	};
	let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
	// A fence longer than any run of backticks inside.
	let longest = title.split(|c| c != '`').map(str::len).max().unwrap_or(0);
	let fence = "`".repeat(longest + 1);
	let pad = if longest > 0 { " " } else { "" };
	let mark = match tool.status {
		ToolStatus::Error => " ✗",
		ToolStatus::Cancelled => " ⊘",
		_ => "",
	};
	format!("- {fence}{pad}{title}{pad}{fence}{mark}")
}
