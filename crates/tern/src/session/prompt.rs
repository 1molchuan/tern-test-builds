//! Tern's prompt engine next to the pseudoterminals: the session daemon
//! keeps one for its panes, and a session for the panes whose programs run
//! in its own process (headless sessions, a window without a daemon).
//!
//! A pane whose shell starts with a native prompt preset
//! ([`ShellIntegration::NativePrompt`](stencil_term::ShellIntegration)) is
//! opened with its screen's [`PromptConfig`]; its directory changes (OSC 7)
//! and the shell state it reports at each prompt
//! ([`stencil_term::Event::PromptState`]) are observed; the values the
//! engine computes off the loop go back to its screen
//! ([`stencil_term::Screen::set_prompt_values`]) — and, in the daemon, to
//! every window's mirror of it.

use std::{collections::HashMap, path::Path, sync::Arc};

use stencil_prompt::Engine;
use stencil_term::{PromptConfig, PromptStyle, ShellState, Values};

use super::Session;

/// The environment variable telling a shell which variables to report in
/// its state (`ShellState::env`), colon-separated.
pub const PROMPT_ENV: &str = "TERN_PROMPT_ENV";

/// Whether a shell started with native prompt `style` draws nothing of its
/// own, leaving its bar to Tern's engine: every preset but the user's own
/// p10k configuration.
pub fn computed(style: PromptStyle) -> bool {
	style != PromptStyle::Imported
}

/// `TERN_PROMPT_ENV` for a shell with a computed prompt ([`computed`]):
/// every variable any segment of the catalog watches (plus `PATH` and
/// `HOME`), so a later layout change needs no new shell.
pub fn prompt_env() -> (String, String) {
	(String::from(PROMPT_ENV), Engine::env_keys().join(":"))
}

/// The prompt config a pane whose shell started with native prompt style
/// `started` takes when the windows' becomes `config`: its layout and
/// whether past bars collapse always,
/// its style when that prompt takes the same columns the shell prints
/// blank (`TERN_PROMPT_COLUMNS` cannot change under a running shell),
/// else the pane keeps `started`.
pub fn adopt(started: PromptStyle, config: &PromptConfig) -> PromptConfig {
	let style =
		if computed(config.style) && config.style.prompt_columns() == started.prompt_columns() {
			config.style
		} else {
			started
		};
	PromptConfig { style, ..config.clone() }
}

/// One engine and the panes it tracks.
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
	/// Starts tracking `pane`, which works in `cwd`, computing `config`'s
	/// elements; `wake` is called (from a worker thread) whenever
	/// [`Prompts::drain`] has values. Opening a tracked pane again (its
	/// program restarted) starts it afresh.
	pub fn open(
		&mut self,
		wake: impl Fn() + Send + Sync + 'static,
		pane: u64,
		config: &PromptConfig,
		cwd: &Path,
	) {
		let engine = self.engine.get_or_insert_with(|| Engine::new(wake));
		if self.panes.insert(pane, ShellState::default()).is_some() {
			engine.close(pane);
		}
		engine.open(pane, config.elements());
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

	/// `pane`'s config changed: compute its elements instead.
	pub fn set_config(&self, pane: u64, config: &PromptConfig) {
		if let Some(engine) = self
			.engine
			.as_ref()
			.filter(|_| self.panes.contains_key(&pane))
		{
			engine.set_elements(pane, config.elements());
		}
	}

	/// Stops tracking `pane` (its program ended, or it closed).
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
	/// [`Settings::prompt_config`](crate::settings::Settings::prompt_config):
	/// every daemon's panes and those whose programs run here take it as
	/// far as their shells allow ([`adopt`]), their bars re-rendering, and
	/// so do the panes started from now on.
	pub(super) fn apply_prompt_config(&mut self) {
		let config = self.settings.prompt_config();
		if config == self.prompt_config {
			return;
		}
		for client in self.hosts.iter().filter_map(|h| h.client.as_ref()) {
			client.prompt_config(config.clone());
		}
		for pane in &mut self.panes {
			let Some(term) = pane.term.as_mut().filter(|_| self.prompts.tracks(pane.id)) else {
				continue;
			};
			let adopted = adopt(term.screen().prompt_config().style, &config);
			if *term.screen().prompt_config() == adopted {
				continue;
			}
			term.screen_mut().set_prompt_config(adopted.clone());
			self.prompts.set_config(pane.id, &adopted);
		}
		self.prompt_config = config;
	}

	/// Hands the engine's fresh values to the screens of the panes running
	/// here, and stops computing for those whose programs ended; true when
	/// a screen took values.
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
			if let Some(term) = self
				.panes
				.iter_mut()
				.find(|p| p.id == id)
				.and_then(|p| p.term.as_mut())
			{
				term.screen_mut().set_prompt_values(values);
				changed = true;
			}
		}
		changed
	}
}

#[cfg(test)]
mod tests {
	use stencil_term::Layout;

	use super::*;

	#[test]
	fn a_running_shell_takes_a_new_layout_but_only_a_style_printing_the_same_columns() {
		let layout =
			Some(Layout { left: vec![String::from("dir")], right: vec![String::from("time")] });
		let started = PromptStyle::Classic;
		for style in PromptStyle::ALL {
			let config = PromptConfig { style, layout: layout.clone(), collapse: false };
			let adopted = adopt(started, &config);
			assert_eq!(adopted.layout, layout, "{style:?}: the layout always applies");
			assert!(!adopted.collapse, "{style:?}: so does collapsing");
			let same =
				style != PromptStyle::Imported && style.prompt_columns() == started.prompt_columns();
			assert_eq!(adopted.style, if same { style } else { started }, "{style:?}");
		}
	}
}
