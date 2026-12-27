//! `/copy pick`: a prompt, an answer or one of its code blocks to the
//! clipboard, laid out as omp's `/copy` (a `timeline` picker, the message
//! beside it in blocks). Typing searches what was said; → steps into the
//! blocks, ← back.

use jiff::{Timestamp, tz::TimeZone};
use serde_json::{Value, json};
use tern_sdk::{Key, Node, ui};

use crate::{
	model::Entry,
	msg::Msg,
	overlay::{Action, Effect, Overlay, Step},
	search,
	transcript::Transcript,
};

/// A code block of a message.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Code {
	/// Its language, as the fence names it.
	lang: String,
	/// Its lines.
	text: String,
}

/// A prompt or an answer.
struct Message {
	/// The picker item id.
	id:   String,
	/// Whether the user said it.
	user: bool,
	/// When it was sent, for a prompt.
	at:   Option<String>,
	/// All of it.
	text: String,
	/// Its code blocks.
	code: Vec<Code>,
}

impl Message {
	/// Its first line.
	fn label(&self) -> &str {
		self.text.trim().lines().next().unwrap_or_default()
	}
}

/// The chooser.
pub struct Copy {
	/// What was said, oldest first.
	messages: Vec<Message>,
	/// The search.
	query:    String,
	/// The highlighted message's place.
	at:       usize,
	/// The highlighted code block, while the keys are in the blocks (0: the
	/// whole message).
	block:    Option<usize>,
}

impl Copy {
	/// The overlay key.
	const KEY: &'static str = "copy";

	/// The chooser over `transcript`, on the last answer, searching for
	/// `query`; `None` when nothing was said.
	pub fn new(transcript: &Transcript, query: String) -> Option<Self> {
		let zone = TimeZone::system();
		let messages: Vec<Message> = transcript
			.items()
			.iter()
			.filter_map(|item| {
				let (user, at, text) = match &item.entry {
					Entry::User(user) => {
						let at = i64::try_from(user.at)
							.ok()
							.filter(|&at| at > 0)
							.and_then(|at| Timestamp::from_millisecond(at).ok())
							.map(|at| at.to_zoned(zone.clone()).strftime("%H:%M").to_string());
						(true, at, user.visible().to_owned())
					},
					Entry::Turn(_) => (false, None, transcript.reply_text(item.id)?),
					_ => return None,
				};
				(!text.trim().is_empty()).then(|| Message {
					id: item.id.to_string(),
					user,
					at,
					code: code_blocks(&text),
					text,
				})
			})
			.collect();
		let last = messages.len().checked_sub(1)?;
		let at = messages.iter().rposition(|m| !m.user).unwrap_or(last);
		let mut copy = Self { messages, query, at, block: None };
		copy.settle();
		Some(copy)
	}

	/// The places of the messages that match the search, oldest first.
	fn shown(&self) -> Vec<usize> {
		let query = self.query.trim().to_lowercase();
		(0..self.messages.len())
			.filter(|&i| query.is_empty() || self.messages[i].text.to_lowercase().contains(&query))
			.collect()
	}

	/// Keeps the highlight among the messages shown, on the last one else.
	fn settle(&mut self) {
		let shown = self.shown();
		if !shown.contains(&self.at) {
			self.block = None;
			self.at = shown.last().copied().unwrap_or(self.at);
		}
	}

	/// Copies the highlighted message, or the block the keys are in.
	fn copy(&self, block: usize) -> Step {
		if !self.shown().contains(&self.at) {
			return Step::Stay;
		}
		let message = &self.messages[self.at];
		let text = match block.checked_sub(1).and_then(|i| message.code.get(i)) {
			Some(code) => code.text.clone(),
			None => message.text.clone(),
		};
		Step::Finish(Effect::Copy(text))
	}

	/// The message beside the list: all of it, then each code block.
	fn preview(&self, message: &Message) -> Vec<Node<Msg>> {
		let mut blocks = Vec::with_capacity(message.code.len() + 1);
		blocks.push((
			stencil_i18n::tr!("overlays_copy.whole_message").into_owned(),
			ui::md(message.text.as_str()).key("text").into(),
		));
		for code in &message.code {
			let lines = code.text.lines().count();
			let count = stencil_i18n::tr!("overlays_copy.lines", count = lines);
			let head = if code.lang.is_empty() {
				count
			} else {
				format!("{} · {count}", code.lang)
			};
			let mut text = ui::code(code.text.as_str()).key("text").prop("wrap", true);
			if !code.lang.is_empty() {
				text = text.prop("lang", &code.lang);
			}
			blocks.push((head, text.into()));
		}
		blocks
			.into_iter()
			.enumerate()
			.map(|(i, (head, body)): (usize, (String, Node<Msg>))| {
				let focused = self.block == Some(i);
				let section = ui::section()
					.key(format!("b{i}"))
					.role(if focused {
						"omp.picker.block.focused"
					} else {
						"omp.picker.block"
					})
					.prop("head", head)
					.actions(ui::Actions::new().click("copy"))
					.on_click(Msg::Overlay(Self::KEY.to_owned(), Action::Act(format!("block:{i}"))))
					.child(body);
				if focused {
					section.tone("accent")
				} else {
					section
				}
				.into()
			})
			.collect()
	}
}

impl Overlay for Copy {
	fn key(&self) -> &str {
		Self::KEY
	}

	fn node(&self, _id: &str) -> Node<Msg> {
		let shown = self.shown();
		let items: Vec<Value> = self
			.messages
			.iter()
			.map(|m| {
				let mut item = json!({
					"id": m.id,
					"label": m.label(),
					"node": if m.user { "user" } else { "assistant" },
				});
				if let Some(at) = &m.at {
					item["facts"] = json!({"at": at});
				}
				item
			})
			.collect();
		let order: Vec<&str> = shown
			.iter()
			.map(|&i| self.messages[i].id.as_str())
			.collect();
		let action = |id: &str, label: std::borrow::Cow<'static, str>, key: &str| json!({"id": id, "label": label, "keys": [key]});
		let mut actions = vec![action("pick", stencil_i18n::tr!("overlays_copy.copy"), "enter")];
		actions[0]["primary"] = json!(true);
		let picked = shown.contains(&self.at).then(|| &self.messages[self.at]);
		if self.block.is_none() && picked.is_some_and(|m| !m.code.is_empty()) {
			actions.push(action("blocks", stencil_i18n::tr!("overlays_copy.blocks"), "right"));
		}
		let close = if self.block.is_some() {
			stencil_i18n::tr!("overlays_copy.back")
		} else {
			stencil_i18n::tr!("overlays_copy.close")
		};
		let mut close = action("close", close, "esc");
		close["end"] = json!(true);
		actions.push(close);
		let on = |action: Action| Msg::Overlay(Self::KEY.to_owned(), action);
		let mut picker = ui::picker()
			.key(Self::KEY)
			.prop("title", stencil_i18n::tr!("overlays_copy.title"))
			.prop("subtitle", stencil_i18n::tr!("overlays_copy.pick_what_to_copy"))
			.prop("icon", "clipboard")
			.prop("noun", stencil_i18n::tr!("overlays_copy.messages"))
			.prop("placeholder", stencil_i18n::tr!("overlays_copy.search"))
			.prop("size", "lg")
			.prop("layout", "timeline")
			.prop("preview", "side")
			.prop("columns", json!([{"id": "at", "format": "dim", "priority": 1}]))
			.prop("items", items)
			.prop("order", order)
			.prop("query", &self.query)
			.prop("total", self.messages.len())
			.prop("empty", stencil_i18n::tr!("overlays_copy.nothing_found"))
			.prop(
				"focus",
				if self.block.is_some() {
					"preview"
				} else {
					"list"
				},
			)
			.prop("actions", actions)
			.on_select(move |item| on(Action::Select(item.to_owned())))
			.on_activate(move |item| on(Action::Activate(item.to_owned())));
		for act in ["pick", "blocks", "close"] {
			picker = picker.on_action(act, on(Action::Act(act.to_owned())));
		}
		if let Some(message) = picked {
			picker = picker
				.prop("selected", &message.id)
				.children(self.preview(message));
		}
		picker.into()
	}

	fn key_press(&mut self, key: &Key) -> Step {
		let blocks = self.messages[self.at].code.len();
		if let Some(block) = self.block {
			match key.name.as_str() {
				"enter" => return self.copy(block),
				"escape" | "left" => self.block = None,
				"up" => self.block = Some(block.saturating_sub(1)),
				"down" => self.block = Some((block + 1).min(blocks)),
				_ => {},
			}
			return Step::Stay;
		}
		if key.is("escape") {
			return Step::Close;
		}
		if key.is("enter") {
			return self.copy(0);
		}
		if key.is("right") {
			if blocks > 0 {
				self.block = Some(1);
			}
			return Step::Stay;
		}
		let shown = self.shown();
		let ids: Vec<&str> = shown
			.iter()
			.map(|&i| self.messages[i].id.as_str())
			.collect();
		if let Some(to) = search::move_selection(key, &ids, Some(&self.messages[self.at].id)) {
			return self.action(Action::Select(to));
		}
		if let Some(query) = search::edit_query(key, &self.query) {
			self.query = query;
			self.settle();
		}
		Step::Stay
	}

	fn action(&mut self, action: Action) -> Step {
		let place = |id: &str| self.messages.iter().position(|m| m.id == id);
		match action {
			Action::Select(id) => {
				if let Some(at) = place(&id) {
					self.at = at;
					self.block = None;
				}
				Step::Stay
			},
			Action::Activate(id) => match place(&id) {
				Some(at) => {
					self.at = at;
					self.copy(0)
				},
				None => Step::Stay,
			},
			Action::Act(act) => match act.as_str() {
				"pick" => self.copy(self.block.unwrap_or(0)),
				"blocks" => self.key_press(&Key::named("right")),
				"close" => self.key_press(&Key::named("escape")),
				_ => match act.strip_prefix("block:").and_then(|i| i.parse().ok()) {
					Some(block) => self.copy(block),
					None => Step::Stay,
				},
			},
			_ => Step::Stay,
		}
	}
}

/// The fenced code blocks of Markdown `text`, in order; one left open runs
/// to the end.
fn code_blocks(text: &str) -> Vec<Code> {
	let mut out = Vec::new();
	let mut lines = text.lines();
	while let Some(line) = lines.next() {
		let body = line.trim_start();
		let Some(mark) = body.chars().next().filter(|c| matches!(c, '`' | '~')) else {
			continue;
		};
		let fence = body.len() - body.trim_start_matches(mark).len();
		let info = body[fence..].trim();
		if fence < 3 || (mark == '`' && info.contains('`')) {
			continue;
		}
		let indent = line.len() - body.len();
		let mut code = String::new();
		for line in lines.by_ref() {
			let rest = line.trim();
			if rest.len() >= fence && rest.chars().all(|c| c == mark) {
				break;
			}
			if !code.is_empty() {
				code.push('\n');
			}
			// The fence's own indent (a list's) isn't the code's.
			let own = line.len() - line.trim_start_matches([' ', '\t']).len();
			code.push_str(&line[own.min(indent)..]);
		}
		if !code.trim().is_empty() {
			let lang = info.split_whitespace().next().unwrap_or_default();
			out.push(Code { lang: lang.to_owned(), text: code });
		}
	}
	out
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::model::{Block, Turn, TurnStatus, User};

	fn chat() -> Transcript {
		let mut chat = Transcript::new();
		let turn = |text: &str| {
			let mut turn = Turn::new(TurnStatus::Done, 0);
			turn.blocks.push(Block::Text(text.into(), None));
			Entry::Turn(Box::new(turn))
		};
		chat.push(Entry::User(User::new("How do I build it?".into(), 0, 0)));
		chat.push(turn(
			"1. Build:\n\n   ````sh\n   just build\n     --fast\n   ```\n   ````\n\n2. Run \
			 `it`:\n\n~~~\n./it\n~~~",
		));
		chat.push(Entry::User(User::new("Thanks".into(), 0, 0)));
		chat.push(turn("Anytime."));
		chat
	}

	fn copied(copy: &mut Copy, keys: &[&str]) -> Option<String> {
		let (last, before) = keys.split_last()?;
		for key in before {
			copy.key_press(&Key { text: (key.len() == 1).then(|| (*key).into()), ..Key::named(*key) });
		}
		match copy.key_press(&Key::named(*last)) {
			Step::Finish(Effect::Copy(text)) => Some(text),
			_ => None,
		}
	}

	#[test]
	fn the_last_answer_another_message_or_a_code_block_is_copied() {
		let chat = chat();
		let open = || Copy::new(&chat, String::new()).expect("messages");
		assert_eq!(copied(&mut open(), &["enter"]).as_deref(), Some("Anytime."));
		assert_eq!(copied(&mut open(), &["up", "enter"]).as_deref(), Some("Thanks"));
		assert_eq!(
			copied(&mut open(), &["up", "up", "right", "enter"]).as_deref(),
			Some("just build\n  --fast\n```")
		);
		// Typing searches everything said, code too.
		assert_eq!(
			copied(&mut open(), &["f", "a", "s", "t", "right", "down", "enter"]).as_deref(),
			Some("./it")
		);
		assert!(Copy::new(&Transcript::new(), String::new()).is_none());
	}
}
