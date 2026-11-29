//! The Recorder panel.
//!
//! A toolbar (start / stop recording ⌘E, replay and
//! its speed, copy as scenario, clear), the steps as editable scenario
//! lines (each with its replay status, its failure inline and buttons to
//! add a `wait` or `shot` after it or delete it), a line to add a step,
//! and the save bar (name, path, Save).
//!
//! ```text
//! ┌ [● Start recording] │ [▶ Replay] [Normal ▾] │ [⧉] [🗑] ───── 4 steps ┐
//! │  1  size 1440 900                                       ⏱ ▣ ✕     │
//! │  2  click "#save"                                    ✓  ⏱ ▣ ✕     │
//! │  3  type "hello"                                     ✖  ⏱ ▣ ✕     │
//! │     no element matches `.missing`                                  │
//! │  +  Add a step…                                                    │
//! ├ Name [recording]  Save to [~/src/stencil/goldens/recording.txt] [Save] ┤
//! └────────────────────────────────────────────────────────────────────┘
//! ```

use std::{path::PathBuf, rc::Rc};

use stencil_i18n::tr;
use stencil_icons::Icon;
use stencil_kit::{Empty, InlineEdit, Menu, MenuItem};
use stencil_ui::{Component, Event, EventKind, Key, NodeId, Ui, ui};

use super::{Request as R, Speed, Status, Step};
use crate::{
	link::{Request, Tab},
	view::{Front, Hosts},
};

/// The mounted Recorder panel.
pub struct Panel {
	/// Its root element.
	pub root:    NodeId,
	/// Start / stop recording.
	record:      NodeId,
	/// Its label.
	record_text: NodeId,
	/// Replay / stop the replay.
	replay:      NodeId,
	/// Its label.
	replay_text: NodeId,
	/// The speed menu's button.
	speed:       NodeId,
	/// Its label.
	speed_text:  NodeId,
	/// The step count.
	count:       NodeId,
	/// The steps.
	list:        NodeId,
	/// Shown without steps.
	empty:       NodeId,
	/// The add-a-step row (last in the list).
	add_row:     NodeId,
	/// The recording's name.
	name:        NodeId,
	/// The file to save to.
	path:        NodeId,
	/// The outcome of copy and save.
	note:        NodeId,
	/// One row per step.
	rows:        Vec<Row>,
	/// The model version last rendered.
	seen:        u64,
	/// The path was typed by hand: the name no longer derives it.
	path_edited: bool,
}

/// A step's row.
struct Row {
	/// `div.dt-rec-step`.
	root:   NodeId,
	/// The line's field.
	line:   NodeId,
	/// The failure message.
	msg:    NodeId,
	/// The line shown.
	shown:  String,
	/// The status shown.
	status: Status,
}

impl Panel {
	/// Mounts the panel into its host.
	pub fn mount(ui: &mut Ui<Front>, hosts: &Hosts) -> Self {
		let host = hosts.panel(Tab::Recorder);
		let name = "recording";
		let path = default_path(name).to_string_lossy().into_owned();
		let r = ui!(ui, host =>
			<div class="dt-rec">
				<div class="dt-toolbar dt-rec-bar" role="toolbar" aria-label={tr!("recorder.toolbar")}>
					<button ref=record class="dt-rec-btn rec" title={tr!("recorder.start_tooltip")}
						aria-label={tr!("recorder.start")} aria-pressed="false"
						on:click={|dt: &mut Front, _| toggle_recording(dt)}>
						<span class="dt-rec-dot" aria-hidden="true"/>
						<span ref=record_text>{tr!("recorder.start")}</span>
					</button>
					<span class="dt-sep" aria-hidden="true"/>
					<button ref=replay class="dt-rec-btn dt-rec-replay" title={tr!("recorder.replay_tooltip")}
						aria-label={tr!("recorder.replay")}
						on:click={|dt: &mut Front, _| toggle_replay(dt)}>
						<i:play class="play"/><i:stop class="stop"/><span ref=replay_text>{tr!("recorder.replay")}</span>
					</button>
					<button ref=speed class="dt-rec-btn" title={tr!("recorder.speed")}
						aria-label={tr!("recorder.speed")} aria-haspopup="menu"
						on:click={|dt: &mut Front, _| speed_menu(dt)}>
						<span ref=speed_text>{tr!("recorder.speed_normal")}</span><i:chev/>
					</button>
					<span class="dt-sep" aria-hidden="true"/>
					<button class="dt-tool" title={tr!("recorder.copy")} aria-label={tr!("recorder.copy")}
						on:click={|dt: &mut Front, _| dt.send(Request::Recorder(R::Copy))}><i:copy/></button>
					<button class="dt-tool" title={tr!("recorder.clear")} aria-label={tr!("recorder.clear")}
						on:click={|dt: &mut Front, _| dt.send(Request::Recorder(R::Clear))}><i:trash/></button>
					<span class="dt-fill"/>
					<span ref=count class="dt-rec-count"/>
				</div>
				<div ref=list class="dt-rec-list" role="list" aria-label={tr!("recorder.steps")}>
					<div ref=empty class="dt-empty dt-rec-empty"/>
					<div ref=add_row class="dt-rec-step dt-rec-add" role="listitem">
						<span class="n" aria-hidden="true">"+"</span>
						<input ref=add class="dt-rec-line" placeholder={tr!("recorder.add_hint")}
							aria-label={tr!("recorder.add")} spellcheck="false" autocomplete="off"/>
					</div>
				</div>
				<div class="dt-toolbar dt-rec-save" role="group" aria-label={tr!("recorder.save")}>
					<label class="dt-rec-fld">{tr!("recorder.name")}
						<input ref=name class="dt-rec-in" aria-label={tr!("recorder.recording_name")}
							spellcheck="false" autocomplete="off"/>
					</label>
					<label class="dt-rec-fld path">{tr!("recorder.save_to")}
						<input ref=path class="dt-rec-in" aria-label={tr!("recorder.save_file")}
							spellcheck="false" autocomplete="off"/>
					</label>
					<button class="dt-rec-btn" title={tr!("recorder.save_tooltip")} aria-label={tr!("recorder.save")}
						on:click={|dt: &mut Front, _| save(dt)}><i:save/>{tr!("recorder.save")}</button>
					<span ref=note class="dt-rec-note" role="status"/>
				</div>
			</div>
		);
		Empty::<Front>::default()
			.body(tr!("recorder.empty"))
			.skin(stencil_kit::EmptySkin { root: "dt-rec-empty", ..Default::default() })
			.mount_into(ui, r.empty);
		let add = r.add;
		ui.on(add, EventKind::KeyDown, move |dt: &mut Front, ev: &mut Event| {
			if ev.key != Some(Key::Enter) || ev.mods.primary || ev.mods.secondary {
				return;
			}
			ev.prevent();
			ev.stop();
			let line = dt.ui.input_value(add).trim().to_owned();
			if line.is_empty() {
				return;
			}
			dt.ui.set_input_value(add, "");
			let index = dt.model().recorder.steps.len();
			dt.send(Request::Recorder(R::Insert { index, line }));
		});
		let (name_in, path_in) = (r.name, r.path);
		ui.set_input_value(name_in, name);
		ui.set_input_value(path_in, &path);
		ui.on(name_in, EventKind::Input, move |dt: &mut Front, _| {
			if !dt.panels.recorder.path_edited {
				let name = dt.ui.input_value(name_in).trim().to_owned();
				dt.ui
					.set_input_value(path_in, &default_path(&name).to_string_lossy());
			}
		});
		ui.on(path_in, EventKind::Input, |dt: &mut Front, _| {
			dt.panels.recorder.path_edited = true;
		});
		for field in [name_in, path_in] {
			ui.on(field, EventKind::KeyDown, |dt: &mut Front, ev: &mut Event| {
				if ev.key == Some(Key::Enter) && !ev.mods.primary && !ev.mods.secondary {
					ev.prevent();
					save(dt);
				}
			});
		}
		ui.on(r.root, EventKind::KeyDown, |dt: &mut Front, ev: &mut Event| keys(dt, ev));
		Self {
			root:        r.root,
			record:      r.record,
			record_text: r.record_text,
			replay:      r.replay,
			replay_text: r.replay_text,
			speed:       r.speed,
			speed_text:  r.speed_text,
			count:       r.count,
			list:        r.list,
			empty:       r.empty,
			add_row:     r.add_row,
			name:        r.name,
			path:        r.path,
			note:        r.note,
			rows:        Vec::new(),
			seen:        u64::MAX,
			path_edited: false,
		}
	}

	/// Renders what the agent published, while the panel shows.
	pub fn render(dt: &mut Front) {
		if dt.view().tab != Tab::Recorder {
			return;
		}
		let link = Rc::clone(&dt.link);
		let link = link.borrow();
		let model = &link.model.recorder;
		let panel = &mut dt.panels.recorder;
		if panel.seen == model.version {
			return;
		}
		panel.seen = model.version;
		let ui = &mut dt.ui;

		let recording = model.recording;
		ui.toggle_class(panel.record, "on", recording);
		ui.set_attr(panel.record, "aria-pressed", if recording { "true" } else { "false" });
		let (label, title) = if recording {
			(tr!("recorder.stop"), tr!("recorder.stop_tooltip"))
		} else {
			(tr!("recorder.start"), tr!("recorder.start_tooltip"))
		};
		ui.set_text(panel.record_text, &label);
		ui.set_attr(panel.record, "aria-label", label);
		ui.set_attr(panel.record, "title", title);
		let (label, title) = if model.replaying {
			(tr!("recorder.stop_replay"), tr!("recorder.stop_replay_tooltip"))
		} else {
			(tr!("recorder.replay"), tr!("recorder.replay_tooltip"))
		};
		ui.set_text(panel.replay_text, &label);
		ui.set_attr(panel.replay, "aria-label", label);
		ui.set_attr(panel.replay, "title", title);
		ui.toggle_class(panel.replay, "on", model.replaying);
		ui.toggle_class(panel.replay, "off", model.steps.is_empty());
		ui.set_text(panel.speed_text, &model.speed.label());
		let n = model.steps.len();
		ui.set_text(panel.count, &tr!("recorder.step_count", count = n));
		ui.toggle_class(panel.empty, "gone", n > 0 || recording);
		ui.toggle_class(panel.root, "recording", recording);

		render_note(ui, panel.note, model);

		let focused = ui.focused();
		for (i, step) in model.steps.iter().enumerate() {
			if i == panel.rows.len() {
				let row = mount_row(ui, panel.list, panel.add_row, i);
				panel.rows.push(row);
			}
			sync_row(ui, &mut panel.rows[i], step, focused);
		}
		for row in panel.rows.drain(n..) {
			ui.remove(row.root);
		}
		if let Some(i) = model.steps.iter().position(|s| s.status == Status::Running) {
			ui.scroll_into_view(panel.rows[i].root, stencil_ui::ScrollBlock::Nearest);
		}
	}
}

/// Shows the outcome of the last copy or save.
fn render_note(ui: &mut Ui<Front>, note: NodeId, model: &super::Model) {
	let (text, class) = match (&model.saved, model.copied) {
		(_, true) => (tr!("recorder.copied").into_owned(), "ok"),
		(Some(Ok(path)), _) => (tr!("recorder.saved", path = path.display().to_string()), "ok"),
		(Some(Err(e)), _) => (e.clone(), "bad"),
		(None, false) => (String::new(), ""),
	};
	ui.set_text(note, &text);
	ui.toggle_class(note, "ok", class == "ok");
	ui.toggle_class(note, "bad", class == "bad");
}

/// Mounts step `i`'s row before the add row.
fn mount_row(ui: &mut Ui<Front>, list: NodeId, before: NodeId, i: usize) -> Row {
	let r = ui!(ui, list =>
		<div class="dt-rec-step" role="listitem">
			<span class="n" aria-hidden="true">{(i + 1).to_string()}</span>
			<span class="dt-rec-st" aria-hidden="true"><i:play class="st-run"/><i:check class="st-done"/><i:x-circle class="st-bad"/></span>
			<span ref=tools class="dt-rec-tools">
				<button class="dt-tool sm" title={tr!("recorder.add_wait")} aria-label={tr!("recorder.add_wait")}
					on:click={move |dt: &mut Front, _| {
						dt.send(Request::Recorder(R::Insert { index: i + 1, line: "wait 500".to_owned() }));
					}}><i:timer/></button>
				<button class="dt-tool sm" title={tr!("recorder.add_shot")} aria-label={tr!("recorder.add_shot")}
					on:click={move |dt: &mut Front, _| {
						let line = format!("shot {}-{}", shot_stem(dt), i + 2);
						dt.send(Request::Recorder(R::Insert { index: i + 1, line }));
					}}><i:image/></button>
				<button class="dt-tool sm" title={tr!("recorder.delete_step")} aria-label={tr!("recorder.delete_step")}
					on:click={move |dt: &mut Front, _| dt.send(Request::Recorder(R::Delete(i)))}><i:x/></button>
			</span>
			<span ref=msg class="dt-rec-msg" role="alert"/>
		</div>
	);
	ui.insert_before(list, r.root, Some(before));
	let line = InlineEdit::<Front>::default()
		.class("dt-rec-line")
		.label(tr!("recorder.step", index = i + 1))
		.focus_on_mount(false)
		.on_key(|_, ev| {
			let plain_enter = ev.key == Some(Key::Enter) && !ev.mods.primary && !ev.mods.secondary;
			ev.key != Some(Key::Escape) && !plain_enter
		})
		.on_commit(move |dt, value| commit(dt, i, value))
		.on_cancel(move |dt| {
			if let Some(row) = dt.panels.recorder.rows.get(i) {
				let (line, shown) = (row.line, row.shown.clone());
				dt.ui.set_input_value(line, &shown);
			}
		})
		.mount(ui, r.root)
		.input;
	ui.set_attr(line, "autocomplete", "off");
	ui.insert_before(r.root, line, Some(r.tools));
	Row { root: r.root, line, msg: r.msg, shown: String::new(), status: Status::Idle }
}

/// Brings row `i` in line with `step` (leaving a line being edited alone).
fn sync_row(ui: &mut Ui<Front>, row: &mut Row, step: &Step, focused: Option<NodeId>) {
	if row.shown != step.line {
		row.shown.clone_from(&step.line);
		if focused != Some(row.line) {
			ui.set_input_value(row.line, &step.line);
		}
	}
	if row.status != step.status {
		row.status = step.status.clone();
		ui.toggle_class(row.root, "run", step.status == Status::Running);
		ui.toggle_class(row.root, "done", step.status == Status::Done);
		let failed = match &step.status {
			Status::Failed(message) => Some(message.as_str()),
			_ => None,
		};
		ui.toggle_class(row.root, "bad", failed.is_some());
		ui.set_text(row.msg, failed.unwrap_or(""));
		ui.set_attr(
			row.root,
			"aria-current",
			if step.status == Status::Running {
				"step"
			} else {
				"false"
			},
		);
	}
}

/// Sends row `i`'s edited line, when it changed.
fn commit(dt: &mut Front, i: usize, value: &str) {
	let line = value.trim().to_owned();
	let Some(row) = dt.panels.recorder.rows.get_mut(i) else {
		return;
	};
	if line == row.shown {
		return;
	}
	line.clone_into(&mut row.shown);
	if line.is_empty() {
		dt.send(Request::Recorder(R::Delete(i)));
	} else {
		dt.send(Request::Recorder(R::Edit { index: i, line }));
	}
}

/// Starts or stops recording.
fn toggle_recording(dt: &mut Front) {
	let on = !dt.model().recorder.recording;
	dt.send(Request::Recorder(R::Record(on)));
}

/// Starts or stops the replay.
fn toggle_replay(dt: &mut Front) {
	let (replaying, empty) = {
		let model = dt.model();
		(model.recorder.replaying, model.recorder.steps.is_empty())
	};
	if replaying {
		dt.send(Request::Recorder(R::Stop));
	} else if !empty {
		dt.send(Request::Recorder(R::Replay));
	}
}

/// The replay speed menu.
fn speed_menu(dt: &mut Front) {
	let current = dt.model().recorder.speed;
	let items = Speed::ALL.iter().map(|&speed| {
		MenuItem::new(speed.label())
			.radio(speed == current)
			.on_click(move |dt: &mut Front| dt.send(Request::Recorder(R::Speed(speed))))
	});
	let menu = Menu::<Front>::default()
		.label(tr!("recorder.speed"))
		.item(MenuItem::section(tr!("recorder.speed")))
		.items(items);
	let anchor = dt.panels.recorder.speed;
	dt.open_menu_below(menu, anchor);
}

/// Saves the script to the path field's file.
fn save(dt: &mut Front) {
	let path = dt.ui.input_value(dt.panels.recorder.path).trim().to_owned();
	dt.send(Request::Recorder(R::Save(PathBuf::from(path))));
}

/// The panel's keys: ⌘E records, ⌘⏎ replays, ⇧⌘C copies.
fn keys(dt: &mut Front, ev: &mut Event) {
	let cmd = ev.mods.primary;
	if !cmd {
		return;
	}
	match &ev.key {
		Some(Key::Char(c)) if c.eq_ignore_ascii_case(&'e') && !ev.mods.shift => toggle_recording(dt),
		Some(Key::Enter) => toggle_replay(dt),
		_ => return,
	}
	ev.prevent();
	ev.stop();
}

/// The stem of the save file, naming shots added to the steps.
fn shot_stem(dt: &Front) -> String {
	let panel = &dt.panels.recorder;
	let name = dt.ui.input_value(panel.name).trim();
	if name.is_empty() {
		"step".to_owned()
	} else {
		name.replace(char::is_whitespace, "-")
	}
}

/// `<cwd>/goldens/<name>.txt`.
fn default_path(name: &str) -> PathBuf {
	let name = if name.is_empty() { "recording" } else { name };
	std::env::current_dir()
		.unwrap_or_default()
		.join("goldens")
		.join(format!("{name}.txt"))
}
