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
	let sec = section(app, &stencil_i18n::tr!("prefs.carly.agent"));
	text(
		app,
		sec,
		&stencil_i18n::tr!("prefs.carly.model"),
		&stencil_i18n::tr!("prefs.carly.the_omp_model_carly_thinks_with_a"),
		DEFAULT_MODEL,
		|s| s.carly.model.clone(),
		|s, v| v.trim().clone_into(&mut s.carly.model),
	);
	let ctl = actions(
		app,
		sec,
		&stencil_i18n::tr!("prefs.carly.memory"),
		&stencil_i18n::tr!("prefs.carly.markdown_carly_reads_at_the_start_of"),
	);
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<button class="btn sm" on:click={|app: &mut Tern, _| open_memory(app)}><i:folder/>{stencil_i18n::tr!("prefs.carly.open_memory")}</button>
	);
	ui!(ui, ctl =>
		<button class="btn sm" title={Command::CarlyNewConversation.title()}
			on:click={|app: &mut Tern, _| Command::CarlyNewConversation.run(app)}><i:sparkle/>{stencil_i18n::tr!("prefs.carly.new_conversation")}</button>
	);

	// The realtime voice runs on omp's machine: only a Carly in this process
	// has it.
	if super::super::carly::thinks_here(app) {
		voice(app);
	}

	let sec = section(app, &stencil_i18n::tr!("prefs.carly.scheduled"));
	app.ui.set_attr(sec, "id", "carly-scheduled");
	scheduled(app, sec);
}

/// Builds the Voice section.
fn voice(app: &mut Tern) {
	let sec = section(app, &stencil_i18n::tr!("prefs.carly.voice"));
	text(
		app,
		sec,
		&stencil_i18n::tr!("prefs.carly.voice"),
		&stencil_i18n::tr!("prefs.carly.the_realtime_voice_the_microphone_talks_to"),
		&stencil_i18n::tr!("prefs.carly.omp_s_voice"),
		|s| s.carly.voice.clone(),
		|s, v| v.trim().clone_into(&mut s.carly.voice),
	);
	switch(
		app,
		sec,
		&stencil_i18n::tr!("prefs.carly.start_with_voice"),
		&stencil_i18n::tr!("prefs.carly.opening_carly_turns_the_microphone_on_so"),
		|s| s.carly.voice_on_open,
		|s, v| s.carly.voice_on_open = v,
	);
}

/// Builds the heartbeat's existing interval setting inside its task.
fn heartbeat(app: &mut Tern, sec: NodeId) {
	stepper(
		app,
		sec,
		&stencil_i18n::tr!("prefs.carly.every"),
		&stencil_i18n::tr!("prefs.carly.carly_goes_through_heartbeat_md_this_often"),
		|s| i64::from(s.carly.heartbeat),
		|s, v| s.carly.heartbeat = u32::try_from(v.max(0)).unwrap_or(0),
		Steps::new(0, i64::from(MAX_HEARTBEAT_MINUTES), 5)
			.unit(stencil_i18n::tr!("prefs.units.min"))
			.zero(stencil_i18n::tr!("prefs.zero.off")),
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
			&stencil_i18n::tr!("prefs.carly.ask_carly_to_schedule_a_reminder_or"),
		);
	}
}

/// Builds a task and its management controls.
fn task(app: &mut Tern, list: NodeId, row: TaskRow) {
	let id = row.id;
	let expanded = app.prefs.carly.expanded.contains(&id);
	let editing = app.prefs.carly.editor.as_ref().is_some_and(|e| e.id == id);
	let line = row.state.clone().unwrap_or_else(|| {
		row.next.as_ref().map_or_else(
			|| row.trigger.clone(),
			|n| {
				stencil_i18n::tr!(
					"prefs.carly.trigger_next_n",
					trigger = stencil_i18n::Arg::display(&(row.trigger)),
					n = stencil_i18n::Arg::display(&(n))
				)
			},
		)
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
					title={stencil_i18n::tr!("prefs.carly.run_history_for_title", title = stencil_i18n::Arg::display(&(row.title)))}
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
					stencil_i18n::tr!("prefs.carly.window_window", window = stencil_i18n::Arg::display(&(if row.window.is_empty() { "1" } else { &row.window })))
				}}</span>
			</div>
			<div class="tn-ct-meta">{line}</div>
			<div ref=last class="tn-ct-meta"/>
			<div ref=acts class="tn-ct-acts"/>
			<div ref=details/>
		</li>
	);
	if let Some(last) = row.last {
		app.ui.set_text(r.last, &last);
	}
	let paused = row.paused;
	ui!(&mut app.ui, r.acts =>
		<button class="btn quiet sm" title={stencil_i18n::tr!("prefs.carly.run_this_task_now")}
			on:click={move |app: &mut Tern, _| {
				tasks::run_now(app, id);
				app.render();
			}}>{stencil_i18n::tr!("prefs.carly.run_now")}</button>
	);
	ui!(&mut app.ui, r.acts =>
		<button class="btn quiet sm" title={stencil_i18n::tr!("prefs.carly.pause_or_resume_this_task")}
			on:click={move |app: &mut Tern, _| {
				tasks::set_paused(app, id, !paused);
				app.render();
			}}>
			{if paused { stencil_i18n::tr!("prefs.carly.resume") } else { stencil_i18n::tr!("prefs.carly.pause") }}</button>
	);
	if id == TaskId(0) {
		heartbeat(app, r.details);
	} else {
		ui!(&mut app.ui, r.acts =>
			<button class="btn quiet sm" title={stencil_i18n::tr!("prefs.carly.edit_this_task")}
				on:click={move |app: &mut Tern, _| start_edit(app, id)}>{stencil_i18n::tr!("prefs.carly.edit")}</button>
		);
		ui!(&mut app.ui, r.acts =>
			<button class="btn quiet sm" title={stencil_i18n::tr!("prefs.carly.delete_this_scheduled_task")}
				on:click={move |app: &mut Tern, _| {
					app.prefs.carly.deleting = Some(id);
					stencil_kit::prefs::refresh(app);
					app.render();
				}}>{stencil_i18n::tr!("prefs.carly.delete")}</button>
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
						if failing { <span class="tn-ct-bad">{stencil_i18n::tr!("prefs.carly.failing")}</span> }
					</div>
					<div class="tn-ct-meta">{line.to_owned()}</div>
				</div>
				<button class="pf-sw tn-ct-sw" class:on={active} role="switch"
					aria-checked={active.to_string()} aria-label={stencil_i18n::tr!("prefs.carly.title_active", title = stencil_i18n::Arg::display(&(title)))}
					on:click={move |app: &mut Tern, _| {
						touch::haptic(app, Haptic::Selection);
						tasks::set_paused(app, id, active);
						stencil_kit::prefs::refresh(app);
						app.render();
					}}><i class="knob"/></button>
			</div>
			<div ref=last class="tn-ct-last"/>
			<div class="tn-ct-acts">
				<button class="tn-ct-run tp-press tp-btn" title={stencil_i18n::tr!("prefs.carly.run_this_task_now")}
					on:click={move |app: &mut Tern, _| {
						touch::haptic(app, Haptic::Light);
						tasks::run_now(app, id);
						app.render();
					}}>{stencil_i18n::tr!("prefs.carly.run_now_2")}</button>
				if id != TaskId(0) {
					<button class="tn-ct-edit tp-press tp-btn" title={stencil_i18n::tr!("prefs.carly.edit_this_task")}
						on:click={move |app: &mut Tern, _| start_edit(app, id)}>{stencil_i18n::tr!("prefs.carly.edit_2")}</button>
				}
				<button class="tn-ct-more tp-press tp-btn" aria-label={stencil_i18n::tr!("prefs.carly.more_for_title", title = stencil_i18n::Arg::display(&(title)))}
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
		stencil_i18n::tr!("prefs.carly.hide_run_history")
	} else {
		stencil_i18n::tr!("prefs.carly.show_run_history")
	});
	let mut items = vec![history.on_click(move |app: &mut Tern| {
		if !app.prefs.carly.expanded.remove(&id) {
			app.prefs.carly.expanded.insert(id);
		}
		stencil_kit::prefs::refresh(app);
		app.render();
	})];
	if id != TaskId(0) {
		items.push(
			MenuItem::new(stencil_i18n::tr!(
				"prefs.carly.delete_title_ellipsis",
				title = stencil_i18n::Arg::display(&(title))
			))
			.on_click(move |app: &mut Tern| {
				touch::haptic(app, Haptic::Warning);
				app.prefs.carly.deleting = Some(id);
				stencil_kit::prefs::refresh(app);
				app.render();
			}),
		);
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
			<div class="tn-ct-editor" role="group" aria-label={stencil_i18n::tr!("prefs.carly.confirm_task_deletion")}>
				<p>{stencil_i18n::tr!("prefs.carly.delete_this_task_it_will_no_longer")}</p>
				<div class="tn-ct-acts">
					<button class="btn sm" on:click={move |app: &mut Tern, _| {
						app.prefs.carly.deleting = None;
						if app.prefs.carly.editor.as_ref().is_some_and(|e| e.id == id) {
							app.prefs.carly.editor = None;
						}
						tasks::remove(app, id);
						stencil_kit::prefs::refresh(app);
						app.render();
					}}>{stencil_i18n::tr!("prefs.carly.delete_task")}</button>
					<button class="btn quiet sm" on:click={|app: &mut Tern, _| {
						app.prefs.carly.deleting = None;
						stencil_kit::prefs::refresh(app);
						app.render();
					}}>{stencil_i18n::tr!("prefs.carly.keep_task")}</button>
				</div>
			</div>
		);
	}
	if expanded {
		let history = ui!(&mut app.ui, r_details =>
			<ul class="tn-ct-history" aria-label={stencil_i18n::tr!("prefs.carly.recent_runs")}/>
		)
		.root;
		if runs.is_empty() {
			ui!(&mut app.ui, history => <li class="dim">{stencil_i18n::tr!("prefs.carly.no_runs_yet")}</li>);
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
	for (index, (label, value)) in [
		stencil_i18n::tr!("prefs.carly.title"),
		stencil_i18n::tr!("prefs.carly.when"),
		stencil_i18n::tr!("prefs.carly.prompt"),
		stencil_i18n::tr!("prefs.carly.check"),
	]
	.into_iter()
	.zip(values)
	.enumerate()
	{
		let wrap = ui!(&mut app.ui, form =>
			<label class="tn-ct-field"><span>{label.as_ref()}</span></label>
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
			<button class="btn sm" on:click={|app: &mut Tern, _| save(app)}>{stencil_i18n::tr!("prefs.carly.save")}</button>
			<button class="btn quiet sm" on:click={|app: &mut Tern, _| {
				app.prefs.carly.editor = None;
				stencil_kit::prefs::refresh(app);
				app.render();
			}}>{stencil_i18n::tr!("prefs.carly.cancel")}</button>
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
		#[cfg(native)]
		open_local_memory(app);
	} else {
		match carly::memory(app) {
			Some(dir) => super::super::files::open_dir(app, &dir),
			None => stencil_kit::toast_level(
				&mut app.ui,
				stencil_kit::ToastLevel::Info,
				&stencil_i18n::tr!("prefs.carly.carly_s_memory_is_not_open_yet"),
				&stencil_i18n::tr!("prefs.carly.she_opens_on_her_host_first"),
			),
		}
	}
}

/// Opens this machine's memory folder, seeded first so it is never empty.
#[cfg(native)]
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
			&stencil_i18n::tr!("prefs.carly.could_not_open_carly_s_memory"),
			&e.to_string(),
		),
	}
}
