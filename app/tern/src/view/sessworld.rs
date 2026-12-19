//! World commands for sessions and blocks (see `world`).

use stencil_harness::{CommandError, Settle};
use stencil_i18n::tr;
use stencil_window::grammar::Grammar;

use super::{Tern, palette, world};
use crate::settings::{BlockKind, ConfirmClose, NewBlocks};

/// Settle after a command (ms).
const SETTLED_MS: f64 = 450.0;

/// A sessions and blocks world command.
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
pub enum Sess {
	/// Creates a session, switches to it and opens its first tab.
	///
	/// Without a name it gets a random one.
	#[op("session new [{name}]")]
	New(Option<String>),
	/// Switches to the session of that name.
	#[op("session switch {name}")]
	Switch(String),
	/// Renames the current session.
	#[op("session rename {name}")]
	Rename(String),
	/// Closes the current session.
	///
	/// Through [`super::guard`]: a locked session refuses, and Confirm before
	/// closing may ask.
	#[op("session close")]
	Close,
	/// Locks or unlocks the current session.
	///
	/// Doesn't wait for the session's programs to show their prompts.
	#[op("session lock")]
	Lock,
	/// Makes the focused block end its session once its program exits with
	/// status 0.
	///
	/// As `tern new … --end-on-success` starts one; the window then shows
	/// the session it showed before.
	#[op("session end-on-success")]
	EndOnSuccess,
	/// Sets Confirm before closing.
	#[op("confirm-close {policy}")]
	ConfirmClose(ConfirmClose),
	/// Opens the session switcher with the query typed.
	///
	/// The palette's Sessions scope; the query's words are joined.
	#[op("sessions {query...}")]
	Switcher(String),
	/// Opens a shell or agent block beside the focused pane (⇧⌘T, ⇧⌘A).
	#[op("block {kind}")]
	Block(BlockKind),
	/// Sets what agent blocks run.
	///
	/// Headless runs use something deterministic, such as `printf`.
	/// `{fixtures}` is the file fixtures' directory, as `run` writes it.
	#[op("agent-command {command}")]
	AgentCommand(String),
	/// Sets what new tabs and splits open.
	///
	/// `ask` opens a chooser block listing the block types.
	#[op("new-blocks {kind}")]
	NewBlocks(NewBlocks),
}

impl Sess {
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
			Self::Lock => {
				// Locking starts nothing: no prompt to wait for, and the
				// session it guards usually runs a program.
				super::guard::toggle_lock(app);
				return Ok(Settle::After(SETTLED_MS));
			},
			Self::EndOnSuccess => {
				let pane = s.focus_id().and_then(|id| s.pane_mut(id)).ok_or_else(|| {
					CommandError::Failed(tr!("stage.sessworld.no_focused_block").into_owned())
				})?;
				pane.end_on_success = true;
			},
			Self::ConfirmClose(policy) => s.settings.confirm_close = *policy,
			Self::Switcher(query) => {
				palette::open_scope(app, palette::Scope::Sessions);
				palette::set_query(app, query);
				return Ok(Settle::After(SETTLED_MS));
			},
			Self::Block(kind) => s.new_block(*kind),
			Self::AgentCommand(command) => world::with_fixtures(command)?
				.as_ref()
				.clone_into(&mut s.settings.agent_command),
			Self::NewBlocks(kind) => s.settings.new_blocks = *kind,
		}
		app.render();
		Ok(Settle::Until { done: world::ready, then: SETTLED_MS })
	}
}
