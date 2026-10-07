//! Forking an omp into a block of its own: the JSON script protocol's fork
//! op ([`json::Fork`]), which omp's `/fork` sends from a Tern pane. The
//! daemon splits the omp's block in its window's structure, starts the new
//! block running that omp again on a fork of the session file it reported
//! ([`Reopen::Fork`]: its agent command relaunched with `--fork`, else a
//! login shell typed `omp --fork FILE`), focuses it and publishes the
//! structure as a script's split would, so every window of the block's key
//! adopts it at once. The omp that asked stays on its own session.

use std::path::Path;

use super::{
	Daemon, Note, Spawn,
	json::{self, ForkError},
	state::{self, Reopen},
};
use crate::{
	layout::Axis,
	profile,
	session::attach::{SavedPane, Structure},
};

impl Daemon {
	/// Answers client `from`'s fork op `id`; a client that said no hello
	/// yet is dropped.
	pub(super) fn fork(&mut self, from: u64, id: u64, op: Result<json::Fork, String>) {
		match self.clients.get(&from) {
			None => return,
			Some(client) if !client.ready => {
				tracing::warn!(id = from, "daemon request before hello");
				self.note(Note::Gone(from));
				return;
			},
			Some(_) => {},
		}
		let _span = tracing::debug_span!("pane_fork", client = from).entered();
		let answer = op
			.map_err(ForkError::Invalid)
			.and_then(|op| self.fork_block(from, op));
		if let Err(error) = &answer {
			tracing::debug!(?error, "fork refused");
		}
		let Some(client) = self.clients.get(&from) else {
			return;
		};
		match super::wire::frame(&json::fork_answer(id, &answer)) {
			Ok(frame) => {
				let _ = client.tx.send(frame);
			},
			Err(error) => tracing::warn!(%error, "cannot frame a fork answer"),
		}
	}

	/// Forks block `op.block`'s omp into a new block beside it, started for
	/// client `from`; the new block.
	fn fork_block(&mut self, from: u64, op: json::Fork) -> Result<u64, ForkError> {
		let block = op.block;
		let source = self.panes.get(&block).ok_or(ForkError::NotFound(block))?;
		let file = source
			.omp
			.as_deref()
			.filter(|file| Path::new(file).is_file())
			.ok_or(ForkError::NotAgent(block))?;
		let (args, typed) =
			match state::relaunch(&source.program, &source.args, Some(file), Reopen::Fork) {
				Some(args) => (args, None),
				None => {
					let args = profile::login_args(&source.program);
					let typed = state::typed_reopen(&source.program, &args, Some(file), Reopen::Fork)
						.ok_or(ForkError::Unsupported("Tern cannot hand a session file to this shell"))?;
					(args, Some(typed))
				},
			};
		let window = source.window.clone();
		let mut structure: Structure = self
			.layouts
			.get(&window)
			.and_then(|json| serde_json::from_str(json).ok())
			.ok_or(ForkError::NotFound(block))?;
		let shown = structure
			.panes
			.iter()
			.find(|p| p.id == block)
			.cloned()
			.ok_or(ForkError::NotFound(block))?;
		let client = self
			.clients
			.get_mut(&from)
			.ok_or_else(|| ForkError::Failed(String::from("the script is gone")))?;
		let (pane, split) = (client.next_id, client.next_id + 1);
		client.next_id += 2;
		let cwd = source.dir().to_path_buf();
		let axis = op.dir.axis();
		let fork = SavedPane {
			id: pane,
			cwd: cwd.clone(),
			// A login shell the fork is typed into runs no agent command.
			command: if typed.is_none() {
				shown.command.clone()
			} else {
				None
			},
			restored: false,
			note: None,
			..shown
		};
		let in_tab = structure.tab_of(block).is_some();
		if !structure.split(block, fork, split, axis) {
			return Err(if in_tab {
				ForkError::Unsupported("a picture in picture does not split; dock it first")
			} else {
				ForkError::NotFound(block)
			});
		}
		structure.focus(pane);
		let json = serde_json::to_string(&structure).map_err(|e| ForkError::Failed(e.to_string()))?;
		// Its half of the block, until its windows lay it out.
		let (cols, rows) = (source.term.screen().cols(), source.term.screen().rows());
		let (cols, rows) = match axis {
			Axis::Row => ((cols / 2).max(1), rows),
			Axis::Column => (cols, (rows / 2).max(1)),
		};
		let spawn = Spawn {
			pane,
			cwd: cwd.to_string_lossy().into_owned(),
			program: source.program.clone(),
			args,
			cols,
			rows,
			theme: None,
			keep_open: false,
			prompt: source.prompt,
			plugin: None,
		};
		let identity = source.identity.clone();
		self
			.start(&spawn, identity, window.clone())
			.map_err(ForkError::Failed)?;
		if let Some(p) = self.panes.get_mut(&pane) {
			p.typed = typed;
		}
		self.started(pane, from, None);
		self.relay_layout(from, window, json);
		Ok(pane)
	}
}
