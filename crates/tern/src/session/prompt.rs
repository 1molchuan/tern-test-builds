//! Tern's prompt engine next to the pseudoterminals: the session daemon
//! keeps one for its panes, and a session for the panes whose programs run
//! in its own process (headless sessions, a window without a daemon).
//!
//! A pane whose shell runs Tern's native prompt bridge is opened with the
//! configured [`stencil_prompt::Layout`] elements. Its directory changes
//! (OSC 7) and shell-bridge prompt-ready reports
//! ([`stencil_term::Event::BridgeReady`]) are observed; the [`Values`] the
//! engine computes off the UI thread are stored directly on each [`Pane`] (and
//! broadcast by the daemon via `Reply::PromptValues`).

use std::{collections::HashMap, path::Path, sync::Arc};

use stencil_prompt::{Engine, ShellState, Values};

use super::Session;

/// The environment variable telling a shell which variables to report in
/// its bridge ready payload (`BridgeReady::env`), colon-separated.
#[cfg(native)]
pub const PROMPT_ENV: &str = "TERN_PROMPT_ENV";

/// `TERN_PROMPT_ENV` for a native-prompt shell: every variable any segment
/// of the catalog watches (plus `PATH` and `HOME`), so a later layout
/// change needs no new shell.
#[cfg(native)]
pub fn prompt_env() -> (String, String) {
	(String::from(PROMPT_ENV), Engine::env_keys().join(":"))
}

/// One prompt segment engine and the panes it tracks.
///
/// The engine (its worker threads) starts with the first pane opened.
#[derive(Default)]
pub struct Prompts {
	/// The engine, once a pane was opened.
	engine: Option<Engine>,
	/// The panes it tracks, with the shell state each last reported
	/// (default before its first prompt).
	panes:  HashMap<u64, ShellState>,
}

impl Prompts {
	/// Starts tracking `pane`, which works in `cwd`, computing `elements`;
	/// `wake` is called (from a worker thread) whenever [`Prompts::drain`]
	/// has values. Opening a tracked pane again (its program restarted)
	/// starts it afresh.
	#[cfg(native)]
	pub fn open(
		&mut self,
		wake: stencil_thread::Wake,
		pane: u64,
		elements: Vec<String>,
		cwd: &Path,
	) {
		let engine = self.engine.get_or_insert_with(|| Engine::new(wake));
		if self.panes.insert(pane, ShellState::default()).is_some() {
			engine.close(pane);
		}
		engine.open(pane, elements);
		engine.observe(pane, cwd, &ShellState::default(), false);
	}

	/// Whether `pane` is tracked.
	pub fn tracks(&self, pane: u64) -> bool {
		self.panes.contains_key(&pane)
	}

	/// The panes tracked.
	pub fn panes(&self) -> impl Iterator<Item = u64> + '_ {
		self.panes.keys().copied()
	}

	/// `pane` works in `cwd` now, or (`state`) its shell reported its state
	/// — at a new prompt (`new_prompt`) or while one is up. Untracked panes
	/// are ignored.
	pub fn observe(&mut self, pane: u64, cwd: &Path, state: Option<ShellState>, new_prompt: bool) {
		let (Some(engine), Some(known)) = (&self.engine, self.panes.get_mut(&pane)) else {
			return;
		};
		if let Some(state) = state {
			*known = state;
		}
		engine.observe(pane, cwd, known, new_prompt);
	}

	/// Updates the segment elements computed for `pane`.
	pub fn set_elements(&self, pane: u64, elements: Vec<String>) {
		if !self.panes.contains_key(&pane) {
			return;
		}
		if let Some(engine) = &self.engine {
			engine.set_elements(pane, elements);
		}
	}

	/// Stops tracking `pane` (its program ended, it closed, or it never
	/// started).
	pub fn close(&mut self, pane: u64) {
		if self.panes.remove(&pane).is_some()
			&& let Some(engine) = &self.engine
		{
			engine.close(pane);
		}
	}

	/// Fresh values of the tracked panes whose values changed since the
	/// last call.
	pub fn drain(&self) -> Vec<(u64, Arc<Values>)> {
		let Some(engine) = &self.engine else {
			return Vec::new();
		};
		let mut fresh = engine.drain();
		fresh.retain(|(pane, _)| self.panes.contains_key(pane));
		fresh
	}
}

impl Session {
	/// Applies a changed
	/// [`Settings::prompt_layout`](crate::settings::Settings::prompt_layout):
	/// updates every daemon's prompt engine and the local engine for panes
	/// running in this process.
	pub(super) fn apply_prompt_layout(&mut self) {
		let layout = &self.settings.prompt_layout;
		if *layout == self.looks.prompt_layout {
			return;
		}
		self.looks.prompt_layout = layout.clone();
		let elements = self.looks.prompt_layout.elements();
		for client in self.clients() {
			client.prompt_layout(elements.clone());
		}
		for pane in &self.panes {
			if pane.term.is_some() && self.prompts.tracks(pane.id) {
				self.prompts.set_elements(pane.id, elements.clone());
			}
		}
		self.touch();
	}

	/// Stores the engine's fresh values on the panes running here, and stops
	/// computing for those whose programs ended; true when any pane changed.
	pub(super) fn poll_prompts(&mut self) -> bool {
		let ended: Vec<u64> = self
			.prompts
			.panes()
			.filter(|&id| !self.panes.iter().any(|p| p.id == id && p.term.is_some()))
			.collect();
		for id in ended {
			self.prompts.close(id);
		}
		let mut changed = false;
		for (id, values) in self.prompts.drain() {
			let pane = self.panes.iter_mut().find(|p| p.id == id);
			if let Some(pane) = pane {
				pane.prompt_values = Some((*values).clone());
				changed = true;
			}
		}
		changed
	}
}

#[cfg(all(test, native))]
mod tests {
	use super::*;

	#[test]
	fn prompt_env_lists_catalog_keys_including_path() {
		let (key, val) = prompt_env();
		assert_eq!(key, PROMPT_ENV);
		assert!(val.split(':').any(|k| k == "PATH"), "{val}");
		assert!(val.split(':').any(|k| k == "HOME"), "{val}");
	}

	#[test]
	fn prompts_tracks_opens_updates_and_closes_panes() {
		let mut prompts = Prompts::default();
		let elements = stencil_prompt::Layout::default_layout().elements();
		prompts.open(stencil_thread::Wake::Noop, 7, elements, Path::new("/"));
		assert!(prompts.tracks(7));
		prompts.set_elements(7, vec![String::from("dir")]);
		assert!(prompts.tracks(7));
		prompts.close(7);
		assert!(!prompts.tracks(7));
	}
}
