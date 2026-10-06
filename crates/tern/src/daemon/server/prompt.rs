//! The daemon's prompt engine ([`crate::session::prompt`]): it computes
//! the bars of the panes whose shells started with a native prompt preset,
//! next to their pseudoterminals (on a remote host, that host's files and
//! programs), and hands the values to each pane's authoritative screen and
//! to every window's mirror of it ([`Reply::PromptValues`]) — never as
//! bytes in the program's output.

use std::sync::Arc;

use stencil_term::{PromptConfig, ShellState};

use super::{Daemon, Note, Reply};
use crate::session::prompt::{adopt, computed};

impl Daemon {
	/// Starts computing pane `id`'s bar when its shell started with a
	/// computed native prompt ([`computed`]): its screen takes the windows'
	/// config as far as the shell allows ([`adopt`]), and the engine its
	/// elements. A pane already tracked (a program restarted in place)
	/// starts afresh.
	pub(super) fn prompt_open(&mut self, id: u64) {
		let Some(pane) = self.panes.get_mut(&id).filter(|p| p.exited.is_none()) else {
			return;
		};
		let Some(started) = pane.prompt.filter(|&style| computed(style)) else {
			return;
		};
		let config = adopt(started, &self.prompt);
		pane.prompt = Some(config.style);
		pane.term.screen_mut().set_prompt_config(config.clone());
		let notes = Arc::clone(&self.notes);
		let cwd = pane.term.screen().cwd().unwrap_or(&pane.cwd);
		self.prompts.open(
			move || {
				notes.send(Note::Prompt);
			},
			id,
			&config,
			cwd,
		);
	}

	/// Pane `id`'s directory changed, or (`state`) its shell reported its
	/// state, at a new prompt (`new_prompt`) or while one is up: the engine
	/// recomputes what that makes stale.
	pub(super) fn prompt_observe(&mut self, id: u64, state: Option<ShellState>, new_prompt: bool) {
		let Some(pane) = self.panes.get(&id) else {
			return;
		};
		let cwd = pane.term.screen().cwd().unwrap_or(&pane.cwd);
		self.prompts.observe(id, cwd, state, new_prompt);
	}

	/// The engine computed fresh values: each pane's screen takes them, and
	/// so does every window's mirror of it.
	pub(super) fn prompt_values(&mut self) {
		for (id, values) in self.prompts.drain() {
			let Some(pane) = self.panes.get_mut(&id) else {
				continue;
			};
			pane
				.term
				.screen_mut()
				.set_prompt_values(Arc::clone(&values));
			self.tell_pane(id, &Reply::PromptValues { pane: id, values });
		}
	}

	/// A window's prompt config ([`Request::PromptConfig`](super::Request)):
	/// panes started from now on take it, and so does every pane whose bar
	/// the engine computes, as far as its shell allows ([`adopt`]) — its
	/// screen (whose bars re-render), the engine's elements and every
	/// window's mirror ([`Reply::PromptConfig`]).
	pub(super) fn set_prompt_config(&mut self, config: PromptConfig) {
		if self.prompt == config {
			return;
		}
		tracing::debug!(
			style = config.style.name(),
			layout = config.layout.is_some(),
			"prompt config"
		);
		self.prompt = config;
		let ids: Vec<u64> = self.prompts.panes().collect();
		for id in ids {
			let Some(pane) = self.panes.get_mut(&id) else {
				continue;
			};
			let Some(started) = pane.prompt else {
				continue;
			};
			let adopted = adopt(started, &self.prompt);
			if *pane.term.screen().prompt_config() == adopted {
				continue;
			}
			pane.prompt = Some(adopted.style);
			pane.term.screen_mut().set_prompt_config(adopted.clone());
			self.prompts.set_config(id, &adopted);
			self.dirty = true;
			self.tell_pane(id, &Reply::PromptConfig { pane: id, config: adopted });
		}
	}
}
