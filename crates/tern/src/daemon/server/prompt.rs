//! The daemon's prompt engine ([`crate::session::prompt`]): it computes
//! the prompt segment values of the panes whose shells started with Tern's
//! native prompt bridge, next to their pseudoterminals (on a remote host, that
//! host's files and programs), and broadcasts them to every attached window
//! ([`Reply::PromptValues`]) — never as bytes in the program's output.

use std::{path::Path, sync::Arc};

use stencil_prompt::ShellState;

use super::{Daemon, Note, Reply};

impl Daemon {
	/// Starts computing pane `id`'s prompt segments when native prompts are
	/// enabled. A pane already tracked (a program restarted in place) starts
	/// afresh.
	pub(super) fn prompt_open(&mut self, id: u64) {
		if !self.defaults.looks.native_prompt {
			return;
		}
		let Some(pane) = self.panes.get(&id).filter(|p| p.exited.is_none()) else {
			return;
		};
		let elements = self.defaults.looks.prompt_layout.elements();
		let notes = Arc::clone(&self.notes);
		let cwd = pane.term.screen().cwd().unwrap_or(&pane.cwd).to_path_buf();
		self.prompts.open(
			stencil_thread::Wake::new(move || {
				notes.send(Note::Prompt);
			}),
			id,
			elements,
			&cwd,
		);
	}

	/// Pane `id`'s directory changed, or (`state`) its bridged shell reported
	/// its prompt-ready state: the engine recomputes what that makes stale.
	pub(super) fn prompt_observe(
		&mut self,
		id: u64,
		cwd: Option<&Path>,
		state: Option<ShellState>,
		new_prompt: bool,
	) {
		let Some(pane) = self.panes.get(&id) else {
			return;
		};
		let dir = cwd
			.or_else(|| pane.term.screen().cwd())
			.unwrap_or(&pane.cwd)
			.to_path_buf();
		if state.is_some() && !self.prompts.tracks(id) {
			let elements = self.defaults.looks.prompt_layout.elements();
			let notes = Arc::clone(&self.notes);
			self.prompts.open(
				stencil_thread::Wake::new(move || {
					notes.send(Note::Prompt);
				}),
				id,
				elements,
				&dir,
			);
		}
		self.prompts.observe(id, &dir, state, new_prompt);
	}

	/// The engine computed fresh values: broadcast them to every window
	/// showing each pane.
	pub(super) fn prompt_values(&mut self) {
		for (id, values) in self.prompts.drain() {
			if !self.panes.contains_key(&id) {
				continue;
			}
			self.tell_pane(id, &Reply::PromptValues { pane: id, values });
		}
	}

	/// Updates the prompt segments computed by the engine for every tracked
	/// pane and for panes started afterwards
	/// ([`Request::PromptLayout`](super::Request)).
	pub(super) fn set_prompt_layout(&mut self, elements: Vec<String>) {
		let layout = stencil_prompt::Layout { left: elements.clone(), right: Vec::new() };
		if self.defaults.looks.prompt_layout.elements() == elements {
			return;
		}
		self.defaults.looks.prompt_layout = layout;
		let ids: Vec<u64> = self.prompts.panes().collect();
		for id in ids {
			self.prompts.set_elements(id, elements.clone());
		}
	}
}
