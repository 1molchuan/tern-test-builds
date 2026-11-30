//! Capability parts: what a node is to the behaviours Tern shares between
//! programs (`docs/src/protocol/documents.md`).
//!
//! A program names its nodes' parts with props: `composerPart` on the pieces
//! of a dock composer ([`composer`]) and `chatPart` on the pieces of a chat
//! transcript ([`chat`]). The behaviours built on them (composer folding, the
//! work fold, thought chains, prompt marks, the transcript `cx.agents` reads)
//! ask this module what a node is and never read its `role`.
//!
//! omp predates the props and says the same things with its `omp.*` roles.
//! That dialect is read here and nowhere else. A prop the program sets wins
//! over the role, including when it names no part Tern knows.
//!
//! # Example
//!
//! ```ignore
//! use stencil_term::surface::part::{self, Chat};
//!
//! let prompts = doc
//! 	.children(main)
//! 	.filter(|block| part::chat(block) == Some(Chat::Prompt))
//! 	.count();
//! ```

use serde_json::Value;

use super::doc::{Document, Node};

/// `node`'s string prop `key`.
fn text<'n>(node: &'n Node, key: &str) -> Option<&'n str> {
	node.prop(key).and_then(Value::as_str)
}

/// Whether omp's `role` value names a question or permission overlay.
pub(super) fn blocking_overlay_role(value: &Value) -> bool {
	value.as_str().is_some_and(|role| {
		role.starts_with("omp.overlay.ask") || role.starts_with("omp.overlay.permission")
	})
}

/// `node`'s composer capability: its `composerPart`, else what its omp role
/// means.
///
/// The parts are `composer` (the container), `bar`, `fold-row`,
/// `attachments`, `exit`, `crumb`, `actions`, `model`, `rate`, `effort`,
/// `usage` and `extras`. A string `composerPart` is returned as it is, known
/// or not. omp's editor family (`omp.editor…`) is the container and its
/// `omp.composer.*` roles the pieces; its actions row has no role of its own
/// here ([`ask_actions`]).
#[must_use]
pub fn composer(node: &Node) -> Option<&str> {
	text(node, "composerPart").or_else(|| {
		let role = text(node, "role")?;
		if role.starts_with("omp.editor") {
			return Some("composer");
		}
		Some(match role {
			"omp.composer.bar" => "bar",
			"omp.composer.focus" | "omp.composer.line" => "fold-row",
			"omp.composer.chips" => "attachments",
			"omp.composer.exit" => "exit",
			"omp.composer.crumb" => "crumb",
			"omp.composer.model" => "model",
			"omp.composer.rate" => "rate",
			"omp.composer.effort" => "effort",
			"omp.composer.usage" => "usage",
			"omp.composer.extras" => "extras",
			_ => return None,
		})
	})
}

/// Whether composer container `node` shows a question in place of its draft:
/// `ask: true`, else omp's `omp.editor.ask`.
#[must_use]
pub fn asks(node: &Node) -> bool {
	node
		.prop("ask")
		.and_then(Value::as_bool)
		.unwrap_or_else(|| text(node, "role") == Some("omp.editor.ask"))
}

/// Whether a plain Return in composer container `node` keeps the view where
/// it is rather than following the live end.
///
/// Its sends being answered
/// elsewhere: `stay: true`, else omp's `omp.editor.btw` (follow-ups to a side
/// question's note, answered in the note).
#[must_use]
pub fn stays(node: &Node) -> bool {
	node
		.prop("stay")
		.and_then(Value::as_bool)
		.unwrap_or_else(|| text(node, "role") == Some("omp.editor.btw"))
}

/// Whether the field itself or an ancestor is a composer that [`stays`].
#[must_use]
pub fn in_staying_composer(doc: &Document, field: &Node) -> bool {
	std::iter::successors(Some(field), |node| node.parent().and_then(|id| doc.get(id))).any(stays)
}

/// Whether `node`, a child of a composer that [`asks`], is the row of its
/// answer actions: `composerPart: "actions"`, else omp's `omp.actions`.
#[must_use]
pub fn ask_actions(node: &Node) -> bool {
	match text(node, "composerPart") {
		Some(part) => part == "actions",
		None => text(node, "role") == Some("omp.actions"),
	}
}

/// Whether `node` belongs to a composer that takes prompts.
///
/// It does when it carries a `composerPart` and does not [`asks`], or when it
/// is omp's prompt editor (`omp.editor`) or a piece of its composer
/// (`omp.composer.*`). omp's other editors (`omp.editor.ask`, `.bash`,
/// `.python`) take answers and commands.
#[must_use]
pub fn takes_prompts(node: &Node) -> bool {
	if text(node, "composerPart").is_some() {
		return !asks(node);
	}
	text(node, "role").is_some_and(|role| role == "omp.editor" || role.starts_with("omp.composer"))
}

/// Whether the field itself or an ancestor is part of a prompt composer.
#[must_use]
pub fn in_prompt_composer(doc: &Document, field: &Node) -> bool {
	std::iter::successors(Some(field), |node| node.parent().and_then(|id| doc.get(id)))
		.any(takes_prompts)
}

/// Whether `node` names the chat's model: the composer's `model` part, or
/// omp's status bar segment (`omp.status.model`).
#[must_use]
pub fn model(node: &Node) -> bool {
	composer(node) == Some("model") || text(node, "role") == Some("omp.status.model")
}

/// A node's part in a chat transcript (`chatPart`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Chat {
	/// A prompt the user sent (`prompt`).
	Prompt,
	/// A reply (`reply`): a container whose children are what the program
	/// answered.
	Reply,
	/// A thought inside a reply (`thought`): reasoning the reader may fold.
	/// [`live`] while it streams.
	Thought,
	/// A note on the work block before it (`note`): it folds with that block.
	Note,
	/// The dock's row saying a turn runs (`working`).
	Working,
	/// A dock strip of status pills drawn on its own fill (`hud`).
	Hud,
	/// The dock's queued prompts, drawn on their own fill (`queue`).
	Queue,
	/// The card an empty transcript opens with (`welcome`).
	Welcome,
	/// A notice around the transcript (`notice`): no turn.
	Notice,
}

impl Chat {
	/// Every part.
	const ALL: [Self; 9] = [
		Self::Prompt,
		Self::Reply,
		Self::Thought,
		Self::Note,
		Self::Working,
		Self::Hud,
		Self::Queue,
		Self::Welcome,
		Self::Notice,
	];

	/// The `chatPart` value naming it.
	#[must_use]
	pub const fn name(self) -> &'static str {
		match self {
			Self::Prompt => "prompt",
			Self::Reply => "reply",
			Self::Thought => "thought",
			Self::Note => "note",
			Self::Working => "working",
			Self::Hud => "hud",
			Self::Queue => "queue",
			Self::Welcome => "welcome",
			Self::Notice => "notice",
		}
	}

	/// The part a `chatPart` value names.
	fn parse(name: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|part| part.name() == name)
	}
}

/// `node`'s chat part: its `chatPart`, else what its omp role means.
///
/// A string `chatPart` decides alone: one naming no part makes the node no
/// part, whatever its role. omp's roles map as `omp.user` → prompt,
/// `omp.assistant` → reply, `omp.thinking…` → thought, `omp.tool.spotlight`
/// → note, `omp.working`, `omp.hud`, `omp.queue` and `omp.welcome` → their
/// namesakes, `omp.tray` (the cards over the composer, on a fill of their
/// own as the HUD's pills are) → hud, `omp.notice.*` and `omp.status-block`
/// → notice.
#[must_use]
pub fn chat(node: &Node) -> Option<Chat> {
	if let Some(part) = text(node, "chatPart") {
		return Chat::parse(part);
	}
	let role = text(node, "role")?;
	Some(match role {
		"omp.user" => Chat::Prompt,
		"omp.assistant" => Chat::Reply,
		"omp.tool.spotlight" => Chat::Note,
		"omp.working" => Chat::Working,
		"omp.hud" | "omp.tray" => Chat::Hud,
		"omp.queue" => Chat::Queue,
		"omp.welcome" => Chat::Welcome,
		"omp.status-block" => Chat::Notice,
		_ if role.starts_with("omp.thinking") => Chat::Thought,
		_ if role.starts_with("omp.notice.") => Chat::Notice,
		_ => return None,
	})
}

/// Whether thought `node` still streams: `live: true`, else omp's
/// `omp.thinking.live`. A live thought joins no chain until it finishes.
#[must_use]
pub fn live(node: &Node) -> bool {
	node
		.prop("live")
		.and_then(Value::as_bool)
		.unwrap_or_else(|| text(node, "role") == Some("omp.thinking.live"))
}

/// Whether `node` is a reply or keeps a reply's shape: omp's rewound,
/// recovered and aborted replies (`omp.assistant.*`) are no turns, yet their
/// thoughts chain as a reply's do.
#[must_use]
pub fn reply_shaped(node: &Node) -> bool {
	match text(node, "chatPart") {
		Some(part) => part == Chat::Reply.name(),
		None => text(node, "role").is_some_and(|role| role.starts_with("omp.assistant")),
	}
}

/// The tool an omp tool card names (`omp.tool.<name>` on a `card`): the
/// dialect's spelling of a `tool` node, which the work fold counts alike.
#[must_use]
pub fn omp_tool(node: &Node) -> Option<&str> {
	text(node, "role")?.strip_prefix("omp.tool.")
}
