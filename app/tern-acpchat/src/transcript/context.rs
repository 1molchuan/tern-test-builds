//! The conversation before a rewind, for a session that starts without it: the
//! agent couldn't copy its own up to there, so the next prompt brings the
//! messages, the tool calls with their results and the attachments. So does
//! the first prompt after a branch or a conversation carried here
//! ([`Transcript::recall`]), which have only the messages.
//!
//! It goes as one model-only text, never as a sequence of prompts to run, with
//! the images and other binary attachments after it. Each record is a line, its
//! content quoted as JSON, so even multiline messages stay within their own.

use std::{borrow::Cow, fmt::Write as _};

use serde_json::{Map, Value, json};
use stencil_acp::{acp, ext};

use super::{Item, Transcript};
use crate::{
	carry::{Said, Speaker},
	model::{self, Block, Entry, PRIOR, Tool},
};

/// How the text's last line starts; its first one is [`PRIOR`].
const END: &str = "End of prior conversation.";
/// What that line says around the number of attachments after it.
const ATTACHED: &str = " Its attachments 1 to ";
const FOLLOW: &str = " follow.";
/// How the record of a prompt starts.
const USER: &str = "User: ";
/// How the record of a reply starts.
const ASSISTANT: &str = "Assistant: ";
/// How the record of a tool call starts.
const CALL: &str = "Tool: ";
/// How the record of a command the user ran starts.
const RAN: &str = "The user ran: ";
/// How the record of an attachment starts.
const FILE: &str = "Attachment: ";
/// How the record of an attachment sent after the text starts.
const SENT: &str = "Attachment: {\"attached\":";

/// The most bytes of tool calls and attached text files that go along besides
/// the messages: the agent reads all of it before its first answer.
const RESULTS_MAX: usize = 256 << 10;
/// The most bytes one call takes, so one long log doesn't push out the rest.
const CALL_MAX: usize = 32 << 10;
/// The most bytes one attached text file takes.
const FILE_MAX: usize = 64 << 10;
/// Less room than this isn't worth the part of a call or file that fits.
const PART_MIN: usize = 2 << 10;
/// The most bytes of images and other attachments the chat keeps for this, and
/// sends along.
const MEDIA_MAX: usize = 8 << 20;

/// What the agent takes along with a session's first prompt.
pub struct Carry<'a> {
	/// The most bytes of text.
	pub room:     usize,
	/// The kinds of content its prompts may hold.
	pub caps:     &'a acp::PromptCapabilities,
	/// The largest image, and how many the prompt still has room for.
	pub images:   ext::ImageLimits,
	/// What client terminal `id` printed.
	pub terminal: &'a dyn Fn(&str) -> Option<String>,
}

impl Carry<'_> {
	/// Whether the agent takes `file` itself, `images` others going before it.
	fn takes(&self, file: &acp::ContentBlock, images: usize) -> bool {
		match file {
			acp::ContentBlock::Image(image) => {
				let bytes = u64::try_from(image.data.len() / 4 * 3).unwrap_or(u64::MAX);
				self.caps.image
					&& self.images.max_bytes.is_none_or(|max| bytes <= max)
					&& self.images.max_images.is_none_or(|max| images < max)
			},
			acp::ContentBlock::Audio(_) => self.caps.audio,
			acp::ContentBlock::Resource(file) => {
				self.caps.embedded_context
					&& matches!(file.resource, acp::EmbeddedResourceResource::BlobResourceContents(_))
			},
			_ => false,
		}
	}
}

/// One line of the text.
enum Record<'a> {
	/// What the user or the agent said, and how its line starts.
	Message(&'static str, &'a str),
	/// A line the open session got the same way.
	Prior(&'a str),
	/// A tool call.
	Call(&'a Tool),
	/// A command the user ran and shared.
	Ran(&'a Tool),
	/// An attachment of a prompt, or an image a call returned.
	File(&'a acp::ContentBlock),
	/// This many images of a prompt the chat no longer has.
	Lost(usize),
}

impl Transcript {
	/// What the first prompt of a session that replaced another brings from it:
	/// nothing when there is nothing to bring.
	///
	/// Messages go first in the room there is, the newest before the older: the
	/// first one that doesn't fit loses its middle, those before it are left
	/// out. Tool calls and attachments share what is left, newest first too, up
	/// to a limit of their own. Thoughts stay out.
	pub fn rewind_context(&self, carry: &Carry<'_>) -> Vec<acp::ContentBlock> {
		if !self.awaits_context() {
			return Vec::new();
		}
		let records = self.records();
		if records.is_empty() {
			return Vec::new();
		}
		let mut lines: Vec<Option<String>> = vec![None; records.len()];
		let mut room = carry.room;
		let mut older = 0;
		for (record, line) in records.iter().zip(&mut lines).rev() {
			let written = match record {
				Record::Message(start, text) => message(start, text, room),
				Record::Prior(prior) if !is_result(prior) => again(prior, room),
				_ => continue,
			};
			if let Some((text, left)) = written {
				*line = Some(text);
				room = left;
			} else {
				older += 1;
				room = 0;
			}
		}

		let mut room = room.min(RESULTS_MAX);
		let mut media = Vec::new();
		let (mut images, mut media_room) = (0, MEDIA_MAX);
		let mut dropped = 0;
		for (record, line) in records.iter().zip(&mut lines).rev() {
			let part = room >= PART_MIN;
			let mut sends = None;
			let text = match record {
				Record::Message(..) => continue,
				Record::Prior(prior) if !is_result(prior) => continue,
				Record::Prior(prior) => Some(format!("{prior}\n")),
				Record::Call(tool) => {
					part.then(|| call(CALL, tool, room.min(CALL_MAX), carry.terminal))
				},
				Record::Ran(tool) => part.then(|| call(RAN, tool, room.min(CALL_MAX), carry.terminal)),
				Record::File(file) if size(file) <= media_room && carry.takes(file, images) => {
					sends = Some(*file);
					Some(format!("{SENT}{},\"type\":{}}}\n", media.len() + 1, json!(mime(file))))
				},
				Record::File(file) => part.then(|| attachment(file, room.min(FILE_MAX))),
				Record::Lost(count) => Some(format!("{FILE}{}\n", json!({ "images left out": count }))),
			};
			let Some(text) = text.filter(|text| text.len() <= room) else {
				dropped += 1;
				continue;
			};
			room -= text.len();
			*line = Some(text);
			if let Some(file) = sends {
				media_room -= size(file);
				images += usize::from(matches!(file, acp::ContentBlock::Image(_)));
				media.push(file.clone());
			}
		}

		let mut text = format!("{PRIOR}\n");
		if older > 0 {
			_ = writeln!(text, "({older} older messages are left out.)");
		}
		if dropped > 0 {
			_ = writeln!(text, "({dropped} tool calls and attachments are left out.)");
		}
		text.extend(lines.into_iter().flatten());
		text.push_str(END);
		if !media.is_empty() {
			_ = write!(text, "{ATTACHED}{}{FOLLOW}", media.len());
		}
		text.push('\n');
		let text = acp::TextContent::new(text)
			.annotations(acp::Annotations::new().audience(vec![acp::Role::Assistant]));
		media.insert(0, acp::ContentBlock::Text(text));
		media
	}

	/// The conversation the next prompt brings, oldest first.
	fn records(&self) -> Vec<Record<'_>> {
		let kept = self.rewind_prefix.min(self.items.len());
		let from = self.context_start.min(kept);
		let mut records = Vec::new();
		let mut at = from;
		for (before, prior) in &self.prior {
			if !(from..=kept).contains(before) {
				continue;
			}
			record(&self.items[at..*before], &mut records);
			at = *before;
			// Those sent along came back as the prompt's own attachments.
			let lines = prior.lines();
			let kept = lines.filter(|line| !line.starts_with('(') && !line.starts_with(SENT));
			records.extend(kept.map(Record::Prior));
		}
		record(&self.items[at..kept], &mut records);
		records
	}

	/// Keeps what the last prompt took along besides its text, for a rewind
	/// that has to bring it to a new session.
	pub fn keep_files(&mut self, sent: impl IntoIterator<Item = acp::ContentBlock>) {
		let user = self
			.items
			.iter_mut()
			.rev()
			.find_map(|item| match &mut item.entry {
				Entry::User(user) => Some(user),
				_ => None,
			});
		if let Some(user) = user {
			user.files = sent
				.into_iter()
				.filter(|block| !matches!(block, acp::ContentBlock::Text(_)))
				.collect();
			self.trim_files();
		}
	}

	/// Bounds what the prompts' files take in memory: past [`MEDIA_MAX`] an
	/// older one is only a link, and gone when it has no address.
	pub(super) fn trim_files(&mut self) {
		let mut room = MEDIA_MAX;
		for Item { entry, .. } in self.items.iter_mut().rev() {
			let Entry::User(user) = entry else {
				continue;
			};
			user.files.retain_mut(|file| {
				if let Some(left) = room.checked_sub(size(file)) {
					room = left;
					return true;
				}
				let link = match file {
					acp::ContentBlock::Resource(file) => model::Attachment::of_resource(&file.resource),
					_ => None,
				};
				let Some(link) = link else {
					return false;
				};
				*file = acp::ContentBlock::ResourceLink(acp::ResourceLink::new(link.name, link.uri));
				true
			});
		}
	}
}

/// Adds what `items` hold of the conversation to `records`.
fn record<'a>(items: &'a [Item], records: &mut Vec<Record<'a>>) {
	for item in items {
		match &item.entry {
			Entry::User(user) => {
				records.push(Record::Message(USER, &user.text));
				records.extend(user.files.iter().map(Record::File));
				let images = user
					.files
					.iter()
					.filter(|file| matches!(file, acp::ContentBlock::Image(_)))
					.count();
				if user.images > images {
					records.push(Record::Lost(user.images - images));
				}
			},
			Entry::Turn(turn) => {
				for block in &turn.blocks {
					match block {
						Block::Text(text, _) => records.push(Record::Message(ASSISTANT, text)),
						Block::Tool(tool) => {
							records.push(Record::Call(tool));
							records.extend(pictures(tool).map(Record::File));
						},
						_ => {},
					}
				}
			},
			Entry::Shell(tool) if !tool.private() => records.push(Record::Ran(tool)),
			_ => {},
		}
	}
}

/// What a replayed prompt brought to the session
/// ([`Transcript::rewind_context`]).
pub(super) struct Brought<'a> {
	/// The records.
	pub(super) records: &'a str,
	/// How many of the attachments that come after the text are theirs.
	pub(super) files:   usize,
	/// What follows them in the text: the prompt's own.
	pub(super) rest:    &'a str,
}

impl<'a> Brought<'a> {
	/// What prompt `text` brought; `None` for one that brought nothing.
	pub(super) fn of(text: &'a str) -> Option<Self> {
		let text = text.strip_prefix(PRIOR)?.strip_prefix('\n')?;
		let end = if text.starts_with(END) {
			0
		} else {
			text.find(&format!("\n{END}"))? + 1
		};
		let (records, last) = text.split_at(end);
		let (last, rest) = last.split_once('\n').unwrap_or((last, ""));
		let files = last[END.len()..]
			.strip_circumfix(ATTACHED, FOLLOW)
			.and_then(|count| count.parse().ok())
			.unwrap_or(0);
		Some(Self { records, files, rest })
	}
}

/// The messages among `records` ([`Brought`]), in order.
pub(super) fn messages(records: &str) -> impl Iterator<Item = Said> + '_ {
	records.lines().filter_map(|line| {
		let said = |start: &str, by| Some((by, line.strip_prefix(start)?));
		let (by, text) = said(USER, Speaker::User).or_else(|| said(ASSISTANT, Speaker::Agent))?;
		Some(Said { by, text: serde_json::from_str(text).ok()? })
	})
}

/// Whether a record is a tool call's, a command's or an attachment's, not a
/// message.
fn is_result(record: &str) -> bool {
	[CALL, RAN, FILE]
		.iter()
		.any(|start| record.starts_with(start))
}

/// The record of a message in `room` bytes, and the room it leaves: none after
/// one that lost its middle.
fn message(start: &str, text: &str, room: usize) -> Option<(String, usize)> {
	let line = |text: &str| format!("{start}{}\n", json!(text));
	// JSON is never shorter than the text it quotes.
	if text.len() < room {
		let whole = line(text);
		if let Some(left) = room.checked_sub(whole.len()) {
			return Some((whole, left));
		}
	}
	// The role, the quotes and the note of the cut take under 64.
	(room > 1024).then(|| (line(&without_middle(text, room - 64)), 0))
}

/// A record that went along once already, and the room it leaves of `room`.
fn again(record: &str, room: usize) -> Option<(String, usize)> {
	let left = room.checked_sub(record.len() + 1)?;
	Some((format!("{record}\n"), left))
}

/// The record of `tool`, starting with `start`, in about `room` bytes: what it
/// was asked and what came back, each without its middle when long.
fn call(
	start: &str,
	tool: &Tool,
	room: usize,
	terminal: &dyn Fn(&str) -> Option<String>,
) -> String {
	let mut call = Map::new();
	let name = tool.given.as_deref().unwrap_or(&tool.name);
	call.insert("tool".to_owned(), json!(name));
	if !tool.title.is_empty() {
		call.insert("title".to_owned(), json!(fitted(&tool.title, room / 16)));
	}
	let mut asked = 0;
	if let Some(input) = tool
		.raw_input
		.as_ref()
		.filter(|input| !input.is_null() && input.as_object().is_none_or(|input| !input.is_empty()))
	{
		let text = input.to_string();
		asked = text.len();
		let input = if asked <= room / 4 {
			input.clone()
		} else {
			json!(fitted(&text, room / 4))
		};
		call.insert("input".to_owned(), input);
	}
	call.insert("status".to_owned(), json!(tool.status.name()));
	let result = result(tool, asked, terminal);
	if !result.is_empty() {
		call.insert("result".to_owned(), json!(fitted(&result, room / 2)));
	}
	format!("{start}{}\n", Value::Object(call))
}

/// What `tool` returned as text; `asked` is the length of its input. A diff
/// goes along unless the input, long enough to hold the new text, tells it.
fn result<'a>(
	tool: &'a Tool,
	asked: usize,
	terminal: &dyn Fn(&str) -> Option<String>,
) -> Cow<'a, str> {
	if let Some(Value::String(output)) = &tool.raw_output
		&& !output.trim().is_empty()
	{
		return Cow::Borrowed(output);
	}
	let mut parts: Vec<Cow<'a, str>> = Vec::new();
	for content in &tool.content {
		match content {
			acp::ToolCallContent::Content(content) => match &content.content {
				acp::ContentBlock::Text(text) => parts.push(Cow::Borrowed(&text.text)),
				acp::ContentBlock::ResourceLink(link) => parts.push(Cow::Borrowed(&link.uri)),
				acp::ContentBlock::Resource(file) => {
					if let acp::EmbeddedResourceResource::TextResourceContents(file) = &file.resource {
						parts.push(Cow::Borrowed(&file.text));
					}
				},
				_ => {},
			},
			acp::ToolCallContent::Diff(diff) if asked < diff.new_text.len() => {
				let path = diff.path.display();
				let old = diff.old_text.as_deref().unwrap_or_default();
				parts.push(Cow::Owned(format!("--- {path}\n{old}\n+++ {path}\n{}", diff.new_text)));
			},
			acp::ToolCallContent::Terminal(shown) => {
				parts.extend(terminal(&shown.terminal_id.0).map(Cow::Owned));
			},
			_ => {},
		}
	}
	parts.retain(|part| !part.trim().is_empty());
	if parts.is_empty()
		&& let Some(term) = tool.term.as_ref().filter(|term| !term.output.is_empty())
	{
		return Cow::Borrowed(&term.output);
	}
	if parts.is_empty()
		&& let Some(output) = tool.raw_output.as_ref().filter(|output| !output.is_null())
	{
		return Cow::Owned(output.to_string());
	}
	if parts.is_empty() {
		// What a subagent said, for an agent that gives its answer nowhere else.
		return Cow::Borrowed(&tool.said);
	}
	Cow::Owned(parts.join("\n"))
}

/// The images `tool` returned.
fn pictures(tool: &Tool) -> impl Iterator<Item = &acp::ContentBlock> {
	tool.content.iter().filter_map(|content| match content {
		acp::ToolCallContent::Content(content) => {
			matches!(content.content, acp::ContentBlock::Image(_)).then_some(&content.content)
		},
		_ => None,
	})
}

/// The record of an attachment that doesn't go along itself: a text file's
/// content in about `room` bytes, else where it is.
fn attachment(file: &acp::ContentBlock, room: usize) -> String {
	let record = match file {
		acp::ContentBlock::ResourceLink(link) => json!({ "name": link.name, "uri": link.uri }),
		acp::ContentBlock::Resource(file) => match &file.resource {
			acp::EmbeddedResourceResource::TextResourceContents(file) => {
				json!({ "uri": file.uri, "text": fitted(&file.text, room - room / 4) })
			},
			acp::EmbeddedResourceResource::BlobResourceContents(file) => {
				json!({ "uri": file.uri, "type": file.mime_type, "left out": true })
			},
			_ => json!({ "left out": true }),
		},
		_ => json!({ "type": mime(file), "left out": true }),
	};
	format!("{FILE}{record}\n")
}

/// The MIME type of an attachment that isn't text.
fn mime(file: &acp::ContentBlock) -> Option<&str> {
	match file {
		acp::ContentBlock::Image(image) => Some(&image.mime_type),
		acp::ContentBlock::Audio(audio) => Some(&audio.mime_type),
		acp::ContentBlock::Resource(file) => match &file.resource {
			acp::EmbeddedResourceResource::BlobResourceContents(file) => file.mime_type.as_deref(),
			_ => None,
		},
		_ => None,
	}
}

/// The bytes `file` holds, as sent.
const fn size(file: &acp::ContentBlock) -> usize {
	match file {
		acp::ContentBlock::Image(image) => image.data.len(),
		acp::ContentBlock::Audio(audio) => audio.data.len(),
		acp::ContentBlock::Resource(file) => match &file.resource {
			acp::EmbeddedResourceResource::TextResourceContents(file) => file.text.len(),
			acp::EmbeddedResourceResource::BlobResourceContents(file) => file.blob.len(),
			_ => 0,
		},
		_ => 0,
	}
}

/// The bytes `c` takes in a JSON string.
const fn quoted_len(c: char) -> usize {
	match c {
		'"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
		'\0'..' ' => 6,
		_ => c.len_utf8(),
	}
}

/// `text`, without its middle when JSON quotes it in more than `room` bytes.
fn fitted(text: &str, room: usize) -> Cow<'_, str> {
	if text.len() <= room && text.chars().map(quoted_len).sum::<usize>() <= room {
		Cow::Borrowed(text)
	} else {
		// The note of the cut takes under 40.
		Cow::Owned(without_middle(text, room.saturating_sub(40)))
	}
}

/// The start and the end of `text`, each as long as JSON quotes it in half of
/// `room` bytes, around a note of how much is gone.
fn without_middle(text: &str, room: usize) -> String {
	let half = |chars: &mut dyn Iterator<Item = char>| -> usize {
		let mut left = room / 2;
		chars
			.map_while(|c| {
				left = left.checked_sub(quoted_len(c))?;
				Some(c.len_utf8())
			})
			.sum()
	};
	let start = half(&mut text.chars());
	let end = text.len() - half(&mut text.chars().rev());
	format!("{}<truncated {} bytes>{}", &text[..start], end - start, &text[end..])
}
