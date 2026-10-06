//! Native shell completion over APC `cmp;`.
//!
//! The shell's Tab widget sends a [`Request`] with its candidates, the
//! terminal shows them and answers with [`ack`], then [`pick`] or
//! [`dismiss`] on the pty's input; a widget that can ([`Request::inline`])
//! shows the candidates the user tabs to in its line meanwhile ([`show`]).
//! A widget that stops waiting on its own says so (`cmp;end;<id>`,
//! [`crate::Event::CompletionEnded`]).

use serde_json::{Map, Value};

/// The APC prefix of completion messages.
pub(crate) const PREFIX: &[u8] = b"cmp;";

/// A completion request (`cmp;q;<json>`): the candidates for the word under
/// the shell's cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
	/// The shell's request id, echoed in every reply.
	pub id:     u64,
	/// The word being completed, as typed.
	pub prefix: String,
	/// The whole command line.
	pub line:   String,
	/// The cursor's offset in `line`.
	pub cursor: usize,
	/// The candidate groups (zsh tags, fish/bash categories).
	pub groups: Vec<Group>,
	/// The candidates, in the shell's order.
	pub items:  Vec<Item>,
	/// The shell truncated the list.
	pub more:   bool,
	/// Whether the widget shows a candidate in its line while the list is
	/// open ([`show`], `inline`).
	pub inline: bool,
}

/// A named group of candidates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
	/// The group's heading.
	pub name:   String,
	/// Whether the shell lists the group's candidates sorted (`o`, default
	/// true); false keeps them in the order they came.
	pub sorted: bool,
}

/// One candidate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
	/// The word to insert (`w`).
	pub word:   String,
	/// Its description (`d`).
	pub desc:   Option<String>,
	/// Its index in [`Request::groups`] (`g`).
	pub group:  Option<usize>,
	/// What it is (`k`).
	pub kind:   ItemKind,
	/// What the shell appends after it (`s`).
	pub suffix: Option<String>,
}

/// What a candidate is, for its icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ItemKind {
	/// A regular file.
	File,
	/// A directory.
	Dir,
	/// A symbolic link.
	Link,
	/// An executable file.
	Exec,
	/// A command on `PATH`.
	Command,
	/// A shell builtin.
	Builtin,
	/// An alias.
	Alias,
	/// A shell function.
	Function,
	/// A command-line option.
	Option,
	/// An option's value.
	Value,
	/// A git branch.
	Branch,
	/// A git tag.
	Tag,
	/// A git remote.
	Remote,
	/// A host name.
	Host,
	/// A user name.
	User,
	/// A process.
	Process,
	/// An environment variable.
	Env,
	/// Anything else (and unknown kinds).
	Other,
}

impl ItemKind {
	fn parse(name: &str) -> Self {
		match name {
			"file" => Self::File,
			"dir" => Self::Dir,
			"link" => Self::Link,
			"exec" => Self::Exec,
			"command" => Self::Command,
			"builtin" => Self::Builtin,
			"alias" => Self::Alias,
			"function" => Self::Function,
			"option" => Self::Option,
			"value" => Self::Value,
			"branch" => Self::Branch,
			"tag" => Self::Tag,
			"remote" => Self::Remote,
			"host" => Self::Host,
			"user" => Self::User,
			"process" => Self::Process,
			"env" => Self::Env,
			_ => Self::Other,
		}
	}
}

impl Request {
	/// Parses a message after the `cmp;` prefix; only `q` carries a request.
	pub(crate) fn parse_message(inner: &[u8]) -> Option<Self> {
		let _span = tracing::trace_span!("completion", bytes = inner.len()).entered();
		let request = Self::parse_json(inner.strip_prefix(b"q;")?);
		if request.is_none() {
			tracing::debug!(kind = "completion", bytes = inner.len(), "malformed completion request");
		}
		request
	}

	/// The request id of a message after the `cmp;` prefix that ends one
	/// (`end;<id>`): the widget stopped waiting on its own, input having
	/// reached it, and answers no more.
	pub(crate) fn parse_end(inner: &[u8]) -> Option<u64> {
		std::str::from_utf8(inner.strip_prefix(b"end;")?)
			.ok()?
			.parse()
			.ok()
	}

	fn parse_json(body: &[u8]) -> Option<Self> {
		let Value::Object(root) = serde_json::from_slice(body).ok()? else {
			return None;
		};
		let string = |map: &Map<String, Value>, key: &str| {
			map.get(key).and_then(Value::as_str).map(str::to_owned)
		};
		let index = |map: &Map<String, Value>, key: &str| {
			map.get(key)
				.and_then(Value::as_u64)
				.and_then(|n| usize::try_from(n).ok())
		};
		let array = |key: &str| {
			root
				.get(key)
				.and_then(Value::as_array)
				.map_or(&[][..], Vec::as_slice)
		};
		let groups = array("groups")
			.iter()
			.map(|group| match group {
				Value::Object(map) => Group {
					name:   string(map, "name").unwrap_or_default(),
					sorted: map.get("o").and_then(Value::as_bool).unwrap_or(true),
				},
				Value::String(name) => Group { name: name.clone(), sorted: true },
				_ => Group { name: String::new(), sorted: true },
			})
			.collect();
		let items = array("items")
			.iter()
			.filter_map(Value::as_object)
			.filter_map(|item| {
				Some(Item {
					word:   string(item, "w")?,
					desc:   string(item, "d").filter(|desc| !desc.is_empty()),
					group:  index(item, "g"),
					kind:   item
						.get("k")
						.and_then(Value::as_str)
						.map_or(ItemKind::Other, ItemKind::parse),
					suffix: string(item, "s"),
				})
			})
			.collect();
		Some(Self {
			id: root.get("id")?.as_u64()?,
			prefix: string(&root, "prefix").unwrap_or_default(),
			line: string(&root, "line").unwrap_or_default(),
			cursor: index(&root, "cursor").unwrap_or_default(),
			groups,
			items,
			more: root.get("more").and_then(Value::as_bool).unwrap_or(false),
			inline: root.get("inline").and_then(Value::as_bool).unwrap_or(false),
		})
	}
}

fn apc(body: &str) -> Vec<u8> {
	let mut out = Vec::with_capacity(body.len() + 8);
	out.extend_from_slice(b"\x1b_cmp;");
	out.extend_from_slice(body.as_bytes());
	out.extend_from_slice(b"\x1b\\");
	out
}

/// `ESC _ cmp;ok;<id> ESC \`: the popover for request `id` is open.
#[must_use]
pub fn ack(id: u64) -> Vec<u8> {
	apc(&format!("ok;{id}"))
}

/// `ESC _ cmp;sel;<id>;{"w":…} ESC \`: the user moved to `word` with Tab;
/// the widget shows it in the line as [`pick`] would insert it and keeps
/// waiting for the answer.
#[must_use]
pub fn show(id: u64, word: &str) -> Vec<u8> {
	apc(&format!("sel;{id};{{\"w\":{}}}", Value::from(word)))
}

/// `ESC _ cmp;pick;<id>;{"w":…,"q":…} ESC \`: the user accepted `word`
/// having typed `query` into the filter.
#[must_use]
pub fn pick(id: u64, word: &str, query: &str) -> Vec<u8> {
	apc(&format!("pick;{id};{{\"w\":{},\"q\":{}}}", Value::from(word), Value::from(query)))
}

/// `ESC _ cmp;none;<id>;{"q":…} ESC \`: the popover was dismissed with
/// `query` typed into the filter.
#[must_use]
pub fn dismiss(id: u64, query: &str) -> Vec<u8> {
	apc(&format!("none;{id};{{\"q\":{}}}", Value::from(query)))
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{Event, Screen};

	const BODY: &str = r#"{"v":1,"id":7,"prefix":"fe","line":"git checkout fe","cursor":15,"extra":true,
		"groups":[{"name":"local branch","o":false},{"name":"files"}],
		"items":[{"w":"feature/lens","d":"Lens \"core\" ✓","g":0,"k":"branch"},
			{"w":"fé dir","g":1,"k":"dir","s":"/"},
			{"w":"x","k":"wat"}],"more":true,"inline":true}"#;

	#[test]
	fn parses_a_zsh_request() {
		let request = Request::parse_message(format!("q;{BODY}").as_bytes()).unwrap();
		assert_eq!(request.id, 7);
		assert_eq!(request.prefix, "fe");
		assert_eq!(request.cursor, 15);
		assert!(request.more);
		assert!(request.inline);
		assert_eq!(request.groups, vec![
			Group { name: "local branch".into(), sorted: false },
			Group { name: "files".into(), sorted: true },
		]);
		assert_eq!(request.items, vec![
			Item {
				word:   "feature/lens".into(),
				desc:   Some("Lens \"core\" ✓".into()),
				group:  Some(0),
				kind:   ItemKind::Branch,
				suffix: None,
			},
			Item {
				word:   "fé dir".into(),
				desc:   None,
				group:  Some(1),
				kind:   ItemKind::Dir,
				suffix: Some("/".into()),
			},
			Item {
				word:   "x".into(),
				desc:   None,
				group:  None,
				kind:   ItemKind::Other,
				suffix: None,
			},
		]);
	}

	#[test]
	fn rejects_malformed_and_other_verbs() {
		assert_eq!(Request::parse_message(b"q;{\"id\":1,"), None);
		assert_eq!(Request::parse_message(b"q;{\"prefix\":\"a\"}"), None);
		assert_eq!(Request::parse_message(format!("pick;{BODY}").as_bytes()), None);
		assert_eq!(Request::parse_message(b"end;7"), None);
		assert_eq!(Request::parse_end(b"end;7"), Some(7));
		assert_eq!(Request::parse_end(b"end;"), None);
		assert_eq!(Request::parse_end(format!("q;{BODY}").as_bytes()), None);
	}

	#[test]
	fn encoders_escape_json() {
		assert_eq!(ack(3), b"\x1b_cmp;ok;3\x1b\\");
		assert_eq!(
			pick(3, "a\"b\x1b", "q"),
			b"\x1b_cmp;pick;3;{\"w\":\"a\\\"b\\u001b\",\"q\":\"q\"}\x1b\\".to_vec()
		);
		assert_eq!(dismiss(4, "f\x07"), b"\x1b_cmp;none;4;{\"q\":\"f\\u0007\"}\x1b\\".to_vec());
		assert_eq!(show(5, "a b"), b"\x1b_cmp;sel;5;{\"w\":\"a b\"}\x1b\\".to_vec());
	}

	#[test]
	fn screen_raises_one_event_without_replying() {
		let mut screen = Screen::new(80, 24);
		screen.feed(format!("\x1b_cmp;q;{BODY}\x1b\\").as_bytes());
		screen.feed(b"\x1b_cmp;q;nope\x1b\\");
		let events: Vec<_> = screen
			.take_events()
			.into_iter()
			.filter(|event| matches!(event, Event::Completion(_)))
			.collect();
		assert!(matches!(&events[..], [Event::Completion(request)] if request.items.len() == 3));
		assert!(screen.take_replies().is_empty());
	}
}
