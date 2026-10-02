//! World commands for sessions and blocks (see `world`):
//!
//! - `session new ["<name>"]`: create a session (a random name without one),
//!   switch to it and open its first tab.
//! - `session switch "<name>"`, `session rename "<name>"` (the current one),
//!   `session close` (the current one, through [`super::guard`]: a locked
//!   session refuses, and Confirm before closing may ask),
//!   `session lock` (locks or unlocks the current one).
//! - `confirm-close never|running|always`: the Confirm before closing
//!   setting.
//! - `sessions ["<query>"]`: the palette's Sessions scope (the session
//!   switcher) with that query typed.
//! - `block shell|agent`: a shell block or an agent block beside the focused
//!   pane (⇧⌘T, ⇧⌘A).
//! - `agent-command "<command>"`: what agent blocks run (headless runs use
//!   something deterministic, such as `printf`).
//! - `new-blocks shell|agent`: what new tabs and splits open.

use std::fmt;

use stencil_window::{CommandError, Settle};

use super::{Tern, palette, world};
use crate::settings::{BlockKind, ConfirmClose};

/// Settle after a command (ms).
const SETTLED_MS: f64 = 450.0;

/// A sessions and blocks world command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sess {
	/// `session new ["<name>"]`.
	New(Option<String>),
	/// `session switch "<name>"`.
	Switch(String),
	/// `session rename "<name>"`.
	Rename(String),
	/// `session close`.
	Close,
	/// `session lock`.
	Lock,
	/// `confirm-close never|running|always`.
	ConfirmClose(ConfirmClose),
	/// `sessions ["<query>"]`.
	Switcher(String),
	/// `block shell|agent`.
	Block(BlockKind),
	/// `agent-command "<command>"`.
	AgentCommand(String),
	/// `new-blocks shell|agent`.
	NewBlocks(BlockKind),
}

impl Sess {
	/// Parses command `head` with the rest of the line `text`; `None` when
	/// `head` is not one of these.
	pub fn parse(head: &str, text: Option<String>) -> Option<Result<Self, String>> {
		let text = text.unwrap_or_default();
		let text = text.trim();
		let (word, rest) = text
			.split_once(' ')
			.map_or((text, ""), |(w, r)| (w, r.trim()));
		let named = |make: fn(String) -> Self, what: &str| {
			if rest.is_empty() {
				Err(format!("session {what} takes a name"))
			} else {
				Ok(make(rest.to_owned()))
			}
		};
		Some(match head {
			"session" => match word {
				"new" => Ok(Self::New((!rest.is_empty()).then(|| rest.to_owned()))),
				"switch" => named(Self::Switch, "switch"),
				"rename" => named(Self::Rename, "rename"),
				"close" => Ok(Self::Close),
				"lock" => Ok(Self::Lock),
				_ => Err(String::from("session takes new, switch, rename, close or lock")),
			},
			"confirm-close" => match text {
				"never" => Ok(Self::ConfirmClose(ConfirmClose::Never)),
				"running" => Ok(Self::ConfirmClose(ConfirmClose::RunningPrograms)),
				"always" => Ok(Self::ConfirmClose(ConfirmClose::Always)),
				_ => Err(String::from("confirm-close takes never, running or always")),
			},
			"sessions" => Ok(Self::Switcher(text.to_owned())),
			"block" => BlockKind::parse(text)
				.map(Self::Block)
				.ok_or_else(|| String::from("block takes shell or agent")),
			"new-blocks" => BlockKind::parse(text)
				.map(Self::NewBlocks)
				.ok_or_else(|| String::from("new-blocks takes shell or agent")),
			"agent-command" if !text.is_empty() => Ok(Self::AgentCommand(text.to_owned())),
			"agent-command" => Err(String::from("agent-command takes a command")),
			_ => return None,
		})
	}

	/// Runs the command.
	///
	/// # Errors
	/// When `session switch` names no session.
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		let s = &mut app.session;
		match self {
			Self::New(name) => {
				s.new_space(name.clone());
			},
			Self::Switch(name) => {
				let id = s
					.spaces
					.iter()
					.find(|x| x.name.eq_ignore_ascii_case(name))
					.map(|x| x.id)
					.ok_or_else(|| CommandError::Failed(format!("no session named “{name}”")))?;
				s.switch_space(id);
			},
			Self::Rename(name) => {
				let space = s.space;
				s.rename_space(space, name.clone());
			},
			Self::Close => {
				let space = s.space;
				super::guard::close(app, super::guard::Target::Space(space));
				return Ok(Settle::After(SETTLED_MS));
			},
			Self::Lock => super::guard::toggle_lock(app),
			Self::ConfirmClose(policy) => s.settings.confirm_close = *policy,
			Self::Switcher(query) => {
				palette::open_scope(app, palette::Scope::Sessions);
				palette::set_query(app, query);
				return Ok(Settle::After(SETTLED_MS));
			},
			Self::Block(kind) => s.new_block(*kind),
			Self::AgentCommand(command) => command.clone_into(&mut s.settings.agent_command),
			Self::NewBlocks(kind) => s.settings.new_blocks = *kind,
		}
		app.render();
		Ok(Settle::Until { done: world::ready, then: SETTLED_MS })
	}
}

/// Canonical DSL spelling; parses back to the same command.
impl fmt::Display for Sess {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::New(None) => write!(f, "session new"),
			Self::New(Some(name)) => write!(f, "session new {name:?}"),
			Self::Switch(name) => write!(f, "session switch {name:?}"),
			Self::Rename(name) => write!(f, "session rename {name:?}"),
			Self::Close => write!(f, "session close"),
			Self::Lock => write!(f, "session lock"),
			Self::ConfirmClose(ConfirmClose::Never) => write!(f, "confirm-close never"),
			Self::ConfirmClose(ConfirmClose::RunningPrograms) => write!(f, "confirm-close running"),
			Self::ConfirmClose(ConfirmClose::Always) => write!(f, "confirm-close always"),
			Self::Switcher(q) if q.is_empty() => write!(f, "sessions"),
			Self::Switcher(q) => write!(f, "sessions {q:?}"),
			Self::Block(kind) => write!(f, "block {}", kind.name()),
			Self::AgentCommand(command) => write!(f, "agent-command {command:?}"),
			Self::NewBlocks(kind) => write!(f, "new-blocks {}", kind.name()),
		}
	}
}
