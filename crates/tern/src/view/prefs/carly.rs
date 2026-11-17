//! The Carly page: the assistant's preferences ([`CarlySettings`]): Agent
//! (her model, her memory folder), Voice and Scheduled.

use std::collections::BTreeSet;

use stencil_carly::schedule::TaskId;
use stencil_kit::{
	MenuItem, SubmitPolicy, TextArea,
	prefs::{Steps, actions, section, stepper, switch, text},
};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, NodeId, ui};

use super::{
	super::{
		carly::tasks::{self, TaskEdit, TaskRow},
		commands::Command,
		menus,
		touch::{self, Haptic},
	},
	Tern,
};
use crate::settings::carly::{CarlySettings, DEFAULT_MODEL, MAX_HEARTBEAT_MINUTES};

/// Scheduled task disclosures and the unsaved inline editor.
#[derive(Default)]
pub(super) struct TaskPrefs {
	expanded: BTreeSet<TaskId>,
	editor:   Option<Editor>,
	deleting: Option<TaskId>,
}

/// One task's unsaved fields and validation error.
struct Editor {
	id:     TaskId,
	title:  String,
	when:   String,
	prompt: String,
	check:  String,
	error:  Option<String>,
}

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

	// The realtime voice runs on omp's machine: only a Carly in this process
	// has it.
	if super::super::carly::thinks_here(app) {
		voice(app);
	}

	let sec = section(app, "Scheduled");
	app.ui.set_attr(sec, "id", "carly-scheduled");
	scheduled(app, sec);
}

/// Builds the Voice section.
fn voice(app: &mut Tern) {
	let sec = section(app, "Voice");
	text(
		app,
		sec,
		"Voice",
		"The realtime voice the microphone talks to (on Codex: arbor, breeze, cove, ember, juniper, \
		 maple, sol, spruce, vale). Empty uses omp's. Voice needs omp signed in to ChatGPT (Codex), \
		 or omp's live.endpoint set to your own realtime server.",
		"omp's voice",
		|s| s.carly.voice.clone(),
		|s, v| v.trim().clone_into(&mut s.carly.voice),
	);
	switch(
		app,
		sec,
		"Start with voice",
		"Opening Carly turns the microphone on, so you can talk right away. Either way, the \
		 microphone or ↵ in an empty field turns it on and off.",
		|s| s.carly.voice_on_open,
		|s, v| s.carly.voice_on_open = v,
	);
}

/// Builds the heartbeat's existing interval setting inside its task.
fn heartbeat(app: &mut Tern, sec: NodeId) {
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

/// Builds task rows with their inline history and editor.
fn scheduled(app: &mut Tern, sec: NodeId) {
	let rows = tasks::rows(app);
	let list = ui!(&mut app.ui, sec => <ul class="tn-ct-list"/>).root;
	let empty = rows.iter().all(|r| r.id == TaskId(0));
	for row in rows {
		task(app, list, row);
	}
	if empty {
		stencil_kit::prefs::empty(
			&mut app.ui,
			sec,
			"Ask Carly to schedule a reminder or watch for a change.",
		);
	}
}

/// Builds a task and its management controls.
fn task(app: &mut Tern, list: NodeId, row: TaskRow) {
	let id = row.id;
	let expanded = app.prefs.carly.expanded.contains(&id);
	let editing = app.prefs.carly.editor.as_ref().is_some_and(|e| e.id == id);
	let line = row.state.clone().unwrap_or_else(|| {
		row.next
			.as_ref()
			.map_or_else(|| row.trigger.clone(), |n| format!("{} · next {n}", row.trigger))
	});
	if super::super::phone::on(app) {
		let details = phone_card(app, list, &row, &line, expanded);
		if id == TaskId(0) {
			heartbeat(app, details);
		}
		task_details(app, id, details, row.runs, expanded, editing);
		return;
	}
	let r = ui!(&mut app.ui, list =>
		<li class="tn-ct" data-task={id.0.to_string()}>
			<div class="tn-ct-head">
				<button class="tn-ct-title" aria-expanded={expanded.to_string()}
					title={format!("Run history for {}", row.title)}
					on:click={move |app: &mut Tern, _| {
						if !app.prefs.carly.expanded.remove(&id) {
							app.prefs.carly.expanded.insert(id);
						}
						stencil_kit::prefs::refresh(app);
						app.render();
					}}>{row.title.clone()}</button>
				<span class="dim">{format!("· {}", row.by)}</span>
				<span class="dim">{if row.window_here {
					String::new()
				} else {
					format!("· window {}", if row.window.is_empty() { "1" } else { &row.window })
				}}</span>
			</div>
			<div class="tn-ct-meta">{line}</div>
			<div ref=last class="tn-ct-meta mono"/>
			<div ref=acts class="tn-ct-acts"/>
			<div ref=details/>
		</li>
	);
	if let Some(last) = row.last {
		app.ui.set_text(r.last, &last);
	}
	let paused = row.paused;
	ui!(&mut app.ui, r.acts =>
		<button class="btn quiet sm" title="Run this task now"
			on:click={move |app: &mut Tern, _| {
				tasks::run_now(app, id);
				app.render();
			}}>"Run now"</button>
	);
	ui!(&mut app.ui, r.acts =>
		<button class="btn quiet sm" title="Pause or resume this task"
			on:click={move |app: &mut Tern, _| {
				tasks::set_paused(app, id, !paused);
				app.render();
			}}>
			{if paused { "Resume" } else { "Pause" }}</button>
	);
	if id == TaskId(0) {
		heartbeat(app, r.details);
	} else {
		ui!(&mut app.ui, r.acts =>
			<button class="btn quiet sm" title="Edit this task"
				on:click={move |app: &mut Tern, _| start_edit(app, id)}>"Edit"</button>
		);
		ui!(&mut app.ui, r.acts =>
			<button class="btn quiet sm" title="Delete this scheduled task"
				on:click={move |app: &mut Tern, _| {
					app.prefs.carly.deleting = Some(id);
					stencil_kit::prefs::refresh(app);
					app.render();
				}}>"Delete"</button>
		);
	}
	task_details(app, id, r.details, row.runs, expanded, editing);
}

/// The phone's card for task `row` under `list` (status `line`): its title
/// and status over an Active switch, the last run, then Run now, Edit and
/// ⋯ (history, delete). Returns the slot for its details.
fn phone_card(app: &mut Tern, list: NodeId, row: &TaskRow, line: &str, expanded: bool) -> NodeId {
	let id = row.id;
	let active = !row.paused;
	let failing = row
		.state
		.as_deref()
		.is_some_and(|s| s.to_lowercase().contains("fail"));
	let title = row.title.clone();
	let r = ui!(&mut app.ui, list =>
		<li class="tn-ct tn-ct-card" data-task={id.0.to_string()}>
			<div class="tn-ct-top">
				<div class="tn-ct-tx">
					<div class="tn-ct-name">
						<span class="tn-ct-title">{title.clone()}</span>
						if failing { <span class="tn-ct-bad">"Failing"</span> }
					</div>
					<div class="tn-ct-meta">{line.to_owned()}</div>
				</div>
				<button class="pf-sw tn-ct-sw" class:on={active} role="switch"
					aria-checked={active.to_string()} aria-label={format!("{title} active")}
					on:click={move |app: &mut Tern, _| {
						touch::haptic(app, Haptic::Selection);
						tasks::set_paused(app, id, active);
						stencil_kit::prefs::refresh(app);
						app.render();
					}}><i class="knob"/></button>
			</div>
			<div ref=last class="tn-ct-last mono"/>
			<div class="tn-ct-acts">
				<button class="tn-ct-run tp-press tp-btn" title="Run this task now"
					on:click={move |app: &mut Tern, _| {
						touch::haptic(app, Haptic::Light);
						tasks::run_now(app, id);
						app.render();
					}}>"▷ Run now"</button>
				if id != TaskId(0) {
					<button class="tn-ct-edit tp-press tp-btn" title="Edit this task"
						on:click={move |app: &mut Tern, _| start_edit(app, id)}>"Edit ›"</button>
				}
				<button class="tn-ct-more tp-press tp-btn" aria-label={format!("More for {title}")}
					aria-haspopup="menu"
					on:click={move |app: &mut Tern, ev: &mut Event| more_menu(app, ev.current, id, expanded)}>
					<i:more/></button>
			</div>
			<div ref=details/>
		</li>
	);
	match &row.last {
		Some(last) => app.ui.set_text(r.last, last),
		None => app.ui.remove(r.last),
	}
	r.details
}

/// The ⋯ menu of task `id` under `anchor`: its run history (shown or not)
/// and, for a task of its own, Delete.
fn more_menu(app: &mut Tern, anchor: NodeId, id: TaskId, expanded: bool) {
	let title = tasks::rows(app)
		.into_iter()
		.find(|r| r.id == id)
		.map_or_default(|r| r.title);
	let history = MenuItem::new(if expanded {
		"Hide run history"
	} else {
		"Show run history"
	});
	let mut items = vec![history.on_click(move |app: &mut Tern| {
		if !app.prefs.carly.expanded.remove(&id) {
			app.prefs.carly.expanded.insert(id);
		}
		stencil_kit::prefs::refresh(app);
		app.render();
	})];
	if id != TaskId(0) {
		items.push(MenuItem::new(format!("Delete \u{201c}{title}\u{201d}…")).on_click(
			move |app: &mut Tern| {
				touch::haptic(app, Haptic::Warning);
				app.prefs.carly.deleting = Some(id);
				stencil_kit::prefs::refresh(app);
				app.render();
			},
		));
	}
	menus::toggle_below(app, anchor, items);
}

/// Task `id`'s details in `details`: the delete confirmation, its run
/// history (`expanded`) and its editor (`editing`).
fn task_details(
	app: &mut Tern,
	id: TaskId,
	details: NodeId,
	runs: Vec<String>,
	expanded: bool,
	editing: bool,
) {
	let r_details = details;
	if app.prefs.carly.deleting == Some(id) {
		ui!(&mut app.ui, r_details =>
			<div class="tn-ct-editor" role="group" aria-label="Confirm task deletion">
				<p>"Delete this task? It will no longer run."</p>
				<div class="tn-ct-acts">
					<button class="btn sm" on:click={move |app: &mut Tern, _| {
						app.prefs.carly.deleting = None;
						if app.prefs.carly.editor.as_ref().is_some_and(|e| e.id == id) {
							app.prefs.carly.editor = None;
						}
						tasks::remove(app, id);
						stencil_kit::prefs::refresh(app);
						app.render();
					}}>"Delete task"</button>
					<button class="btn quiet sm" on:click={|app: &mut Tern, _| {
						app.prefs.carly.deleting = None;
						stencil_kit::prefs::refresh(app);
						app.render();
					}}>"Keep task"</button>
				</div>
			</div>
		);
	}
	if expanded {
		let history = ui!(&mut app.ui, r_details =>
			<ul class="tn-ct-history" aria-label="Recent runs"/>
		)
		.root;
		if runs.is_empty() {
			ui!(&mut app.ui, history => <li class="dim">"No runs yet."</li>);
		}
		for run in runs {
			ui!(&mut app.ui, history => <li>{run}</li>);
		}
	}
	if editing {
		editor(app, r_details);
	}
}

/// Opens an editor without changing the stored task.
fn start_edit(app: &mut Tern, id: TaskId) {
	let Some(row) = tasks::rows(app).into_iter().find(|row| row.id == id) else {
		return;
	};
	app.prefs.carly.editor = Some(Editor {
		id,
		title: row.title,
		when: row.when,
		prompt: row.prompt.unwrap_or_default(),
		check: row.check.unwrap_or_default(),
		error: None,
	});
	stencil_kit::prefs::refresh(app);
	app.render();
}

/// Builds labeled fields; edits stay intact when a run rebuilds the page.
fn editor(app: &mut Tern, parent: NodeId) {
	let Some(e) = app.prefs.carly.editor.as_ref() else {
		return;
	};
	let values = [e.title.clone(), e.when.clone(), e.prompt.clone(), e.check.clone()];
	let error = e.error.clone();
	let form = ui!(&mut app.ui, parent => <div class="tn-ct-editor"/>).root;
	for (index, (label, value)) in ["Title", "When", "Prompt", "Check"]
		.into_iter()
		.zip(values)
		.enumerate()
	{
		let wrap = ui!(&mut app.ui, form =>
			<label class="tn-ct-field"><span>{label}</span></label>
		)
		.root;
		let input = if index < 2 {
			ui!(&mut app.ui, wrap =>
				<input class="pf-in" aria-label={label} spellcheck="false"
					on:input={move |app: &mut Tern, ev: &mut Event| draft(app, ev.current, index)}/>
			)
			.root
		} else {
			let area = TextArea::default()
				.label(label)
				.spellcheck(index != 3)
				.submit_policy(SubmitPolicy::Never)
				.on_input(move |app: &mut Tern, value| draft_value(app, value, index))
				.mount(&mut app.ui, wrap);
			app.ui.add_class(area.input, "pf-area");
			area.input
		};
		app.ui.set_input_value(input, &value);
	}
	if let Some(error) = error {
		ui!(&mut app.ui, form => <div class="tn-ct-error" role="alert">{error}</div>);
	}
	ui!(&mut app.ui, form =>
		<div class="tn-ct-acts">
			<button class="btn sm" on:click={|app: &mut Tern, _| save(app)}>"Save"</button>
			<button class="btn quiet sm" on:click={|app: &mut Tern, _| {
				app.prefs.carly.editor = None;
				stencil_kit::prefs::refresh(app);
				app.render();
			}}>"Cancel"</button>
		</div>
	);
}

/// Updates one unsaved field without rebuilding a focused input.
fn draft(app: &mut Tern, input: NodeId, index: usize) {
	let value = app.ui.input_value(input).to_owned();
	draft_value(app, &value, index);
}

/// Updates a task draft from a field value.
fn draft_value(app: &mut Tern, value: &str, index: usize) {
	let value = value.to_owned();
	let Some(e) = app.prefs.carly.editor.as_mut() else {
		return;
	};
	match index {
		0 => e.title = value,
		1 => e.when = value,
		2 => e.prompt = value,
		_ => e.check = value,
	}
}

/// Validates and dry-runs the check before committing the editor.
fn save(app: &mut Tern) {
	let Some(e) = app.prefs.carly.editor.as_ref() else {
		return;
	};
	let optional = |s: &str| (!s.trim().is_empty()).then(|| s.to_owned());
	let id = e.id;
	let edit = TaskEdit {
		title:  e.title.clone(),
		when:   e.when.clone(),
		prompt: optional(&e.prompt),
		check:  optional(&e.check),
	};
	let result = tasks::edit(app, id, edit);
	match result {
		Ok(()) => app.prefs.carly.editor = None,
		Err(error) => {
			if let Some(e) = app.prefs.carly.editor.as_mut() {
				e.error = Some(error);
			}
		},
	}
	stencil_kit::prefs::refresh(app);
	app.render();
}

/// `settings` without what the page's text fields change as they are typed:
/// that never rebuilds the page (the field would lose focus).
pub fn discrete(settings: &CarlySettings) -> CarlySettings {
	CarlySettings { model: String::new(), voice: String::new(), ..settings.clone() }
}

/// Opens Carly's memory folder: this machine's (seeded first, so it is never
/// empty) in the system file manager, a hosted Carly's in the Files pane on
/// her host (the host seeded it).
fn open_memory(app: &mut Tern) {
	use super::super::carly;

	if carly::thinks_here(app) {
		#[cfg(not(target_arch = "wasm32"))]
		open_local_memory(app);
	} else {
		match carly::memory(app) {
			Some(dir) => super::super::files::open_dir(app, &dir),
			None => stencil_kit::toast_level(
				&mut app.ui,
				stencil_kit::ToastLevel::Info,
				"Carly's memory is not open yet",
				"She opens on her host first.",
			),
		}
	}
}

/// Opens this machine's memory folder, seeded first so it is never empty.
#[cfg(not(target_arch = "wasm32"))]
fn open_local_memory(app: &mut Tern) {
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
