//! The Carly page: the assistant's preferences ([`CarlySettings`]): Agent
//! (her model, her memory folder), Voice and Heartbeat.

use stencil_kit::prefs::{Steps, actions, section, stepper, text};
use stencil_ui::ui;

use super::{super::commands::Command, Tern};
use crate::settings::carly::{CarlySettings, DEFAULT_MODEL, MAX_HEARTBEAT_MINUTES};

/// Builds the page.
pub fn build(app: &mut Tern) {
	let sec = section(app, "Agent");
	text(
		app,
		sec,
		"Model",
		"The omp model Carly thinks with: a role (@smol, @default) or a model name. She runs on \
		 your omp's sign-ins.",
		DEFAULT_MODEL,
		|s| s.carly.model.clone(),
		|s, v| v.trim().clone_into(&mut s.carly.model),
	);
	let ctl = actions(
		app,
		sec,
		"Memory",
		"Markdown Carly reads at the start of every conversation and writes as she learns: who she \
		 is (SOUL.md), you (USER.md), what lasts (MEMORY.md), daily notes, and the heartbeat's \
		 checklist (HEARTBEAT.md).",
	);
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<button class="btn sm" on:click={|app: &mut Tern, _| open_memory(app)}><i:folder/>"Open memory"</button>
	);
	ui!(ui, ctl =>
		<button class="btn sm" title={Command::CarlyNewConversation.title()}
			on:click={|app: &mut Tern, _| Command::CarlyNewConversation.run(app)}><i:sparkle/>"New conversation"</button>
	);

	let sec = section(app, "Voice");
	text(
		app,
		sec,
		"Voice",
		"The realtime voice the microphone talks to (arbor, breeze, cove, ember, juniper, maple, \
		 sol, spruce, vale). Empty uses omp's. Voice needs omp signed in to ChatGPT (Codex).",
		"omp's voice",
		|s| s.carly.voice.clone(),
		|s, v| v.trim().clone_into(&mut s.carly.voice),
	);

	let sec = section(app, "Heartbeat");
	stepper(
		app,
		sec,
		"Every",
		"Carly goes through HEARTBEAT.md this often and speaks up only when something needs you. \
		 Nothing runs while the checklist is empty.",
		|s| i64::from(s.carly.heartbeat),
		|s, v| s.carly.heartbeat = u32::try_from(v.max(0)).unwrap_or(0),
		Steps {
			min:  0,
			max:  i64::from(MAX_HEARTBEAT_MINUTES),
			step: 5,
			unit: "min",
			zero: Some("Off"),
		},
	);
}

/// `settings` without what the page's text fields change as they are typed:
/// that never rebuilds the page (the field would lose focus).
pub fn discrete(settings: &CarlySettings) -> CarlySettings {
	CarlySettings { model: String::new(), voice: String::new(), ..settings.clone() }
}

/// Opens Carly's memory folder (seeded first, so it is never empty).
fn open_memory(app: &mut Tern) {
	let Some(dir) = super::super::carly::workspace() else {
		return;
	};
	let seeded = stencil_carly::memory::Workspace::new(dir.clone()).ensure();
	match seeded {
		Ok(()) => app.system.open_path(&dir),
		Err(e) => stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Error,
			"Could not open Carly's memory",
			&e.to_string(),
		),
	}
}
