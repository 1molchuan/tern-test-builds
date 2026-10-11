//! A notebook block's kernel: started on the first run (or on open, per
//! the setting) off the UI thread, fed the cells to run, its events
//! applied to the cells they belong to.
//!
//! The interpreter is the block's own choice, else the setting's, else the
//! automatic one (`python::default_for`: the notebook folder's virtual
//! environment up the tree, the active one, `python3` on the login
//! environment's `PATH`). The kernel runs in the notebook's folder with the
//! user's login environment. Cells run before the kernel is up wait
//! (`[*]`) and go once it is. A kernel that dies restarts once by itself
//! with a toast quoting what it said; one that dies again stays dead
//! until a restart.

use std::{
	collections::HashMap,
	fmt::Write as _,
	path::{Path, PathBuf},
};

use serde_json::{Value, json};
use stencil_kit::{MenuItem, ToastLevel};
use stencil_notebook::{
	CellKind, MimeBundle,
	kernel::{
		Completions, Done, Engine, Event as KernelEvent, Execute, FigureFormat, Info, Kernel,
		RequestId, Spec, Status, Variable,
	},
	python,
};
use stencil_ui::Event;
use stencil_window::{MessageBox, MessageKind};
use web_time::Instant;

use super::{Phase, io::Ask, model::Run};
use crate::{
	session::{
		Pane,
		hosts::{host_of, on_this_machine},
	},
	settings::notebook::FigureFormat as FigureSetting,
	view::{
		Tern, menus,
		pathask::{self, PathAsk, PathKind},
	},
};

/// What the kernel chip shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chip {
	/// No kernel yet (it starts on the first run).
	NotStarted,
	/// Starting.
	Starting,
	/// Waiting for work.
	Idle,
	/// Running a cell.
	Busy,
	/// Gone (it died twice, or couldn't start).
	Dead,
}

/// What a restart goes on with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum After {
	/// Nothing.
	Nothing,
	/// Every output cleared.
	Clear,
	/// Every cell run.
	RunAll,
}

/// The kernel asking a cell for input (`input()`, `getpass()`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Input {
	/// The request asking.
	pub request:  RequestId,
	/// The cell it runs.
	pub cell:     u32,
	/// The prompt.
	pub prompt:   String,
	/// Whether to mask what is typed.
	pub password: bool,
}

/// A started kernel and the interpreter it runs.
type Started = Result<(Kernel, PathBuf), String>;

/// One block's kernel and what waits on it.
#[derive(Default)]
pub struct Runner {
	/// Changes whenever this kernel shuts down, invalidating waits for old runs.
	pub epoch:       u64,
	/// The kernel, once started.
	kernel:          Option<Box<dyn Engine>>,
	/// A start in progress.
	starting:        Option<crossbeam_channel::Receiver<Started>>,
	/// The interpreter the kernel runs (or is starting).
	pub python:      Option<PathBuf>,
	/// What the kernel reported about itself.
	pub info:        Option<Info>,
	/// Its last status.
	status:          Option<Status>,
	/// It died twice, or couldn't start: the reason.
	pub dead:        Option<String>,
	/// It died once and was restarted by itself.
	restarted:       bool,
	/// Cells to run once the kernel is up.
	waiting:         Vec<u32>,
	/// Execute requests by the cell they run.
	requests:        HashMap<RequestId, u32>,
	/// When the running request started (the kernel's `Started`).
	started:         HashMap<RequestId, Instant>,
	/// The kernel's question for input.
	pub input:       Option<Input>,
	/// The last completions (the side tools read them).
	pub completions: Option<(RequestId, Completions)>,
	/// Inspections answered since the side tools last took them: the
	/// request, found, and the help bundle.
	pub inspections: Vec<(RequestId, bool, MimeBundle)>,
	/// Cells asking for their next input (`set_next_input`, `%load`) since
	/// the view last applied them: the cell, the text, replace.
	pub set_inputs:  Vec<(u32, String, bool)>,
	/// The last variables listing.
	pub variables:   Option<(RequestId, Vec<Variable>)>,
}

impl Runner {
	/// Whether a kernel runs or starts.
	pub const fn started(&self) -> bool {
		self.kernel.is_some() || self.starting.is_some()
	}

	/// The kernel, once it runs (completion, inspection and variables
	/// requests go to it directly).
	pub fn kernel_mut(&mut self) -> Option<&mut (dyn Engine + 'static)> {
		self.kernel.as_deref_mut()
	}

	/// Whether something runs or waits.
	pub fn busy(&self) -> bool {
		self.starting.is_some()
			|| !self.waiting.is_empty()
			|| !self.requests.is_empty()
			|| self.status == Some(Status::Busy)
	}

	/// What the chip shows: its state, label and title.
	pub fn chip(&self) -> (Chip, String, String) {
		let chip = if self.dead.is_some() {
			Chip::Dead
		} else if self.starting.is_some() {
			Chip::Starting
		} else if self.kernel.is_none() {
			Chip::NotStarted
		} else {
			match self.status {
				Some(Status::Busy) => Chip::Busy,
				Some(Status::Dead) => Chip::Dead,
				Some(Status::Starting) | None => Chip::Starting,
				Some(Status::Idle) => Chip::Idle,
			}
		};
		let label = self.info.as_ref().map_or_else(
			|| {
				self
					.python
					.as_deref()
					.and_then(Path::file_name)
					.map_or_else(|| String::from("Python"), |n| n.to_string_lossy().into_owned())
			},
			label,
		);
		let state = match chip {
			Chip::NotStarted => "Not started: starts on the first run",
			Chip::Starting => "Starting",
			Chip::Idle => "Idle",
			Chip::Busy => "Busy",
			Chip::Dead => "Dead: restart to go on",
		};
		let mut title = format!("{label} — {state}");
		if let Some(info) = &self.info {
			let _ = write!(title, "\n{}", info.executable.display());
		}
		if let Some(why) = &self.dead {
			let _ = write!(title, "\n{why}");
		}
		title.push_str("\nClick to change the interpreter");
		(chip, label, title)
	}

	/// What `state` reports.
	pub fn state(&self) -> Value {
		let (chip, label, _) = self.chip();
		json!({
			"status": match chip {
				Chip::NotStarted => "not_started",
				Chip::Starting => "starting",
				Chip::Idle => "idle",
				Chip::Busy => "busy",
				Chip::Dead => "dead",
			},
			"label": label,
			"python": self.python.as_ref().map(|p| p.to_string_lossy().into_owned()),
			"version": self.info.as_ref().map(|i| i.version.clone()),
			"implementation": self.info.as_ref().map(|i| i.implementation.clone()),
			"env": self.info.as_ref().and_then(|i| i.env_name.clone()),
			"pid": self.info.as_ref().map(|i| i.pid),
			"waiting": self.waiting.len(),
			"running": self.requests.len(),
			"input": self.input.as_ref().map(|i| json!({ "prompt": i.prompt, "password": i.password })),
			"dead": self.dead,
		})
	}

	/// Ends the kernel (gracefully, off the UI thread) and forgets what
	/// waited on it.
	pub fn shutdown(&mut self) {
		self.epoch = self.epoch.wrapping_add(1);
		if let Some(kernel) = self.kernel.take() {
			tracing::info!(pid = ?kernel.pid(), "notebook kernel shutting down");
			std::thread::Builder::new()
				.name(String::from("notebook-kernel-stop"))
				.spawn(move || kernel.shutdown())
				.ok();
		}
		self.starting = None;
		self.status = None;
		self.info = None;
		self.waiting.clear();
		self.requests.clear();
		self.started.clear();
		self.input = None;
	}
}

/// The chip's label for `info`: `Python 3.14.7 · .venv`.
fn label(info: &Info) -> String {
	let name = match info.implementation.as_str() {
		"" | "cpython" | "CPython" => "Python",
		other => other,
	};
	match &info.env_name {
		Some(env) => format!("{name} {} · {env}", info.version),
		None => format!("{name} {}", info.version),
	}
}

/// Where kernels install their package and outputs write their pages:
/// Tern's cache folder (`…/Tern/notebook`), else the temp folder.
pub fn runtime_dir() -> PathBuf {
	stencil_platform::user::Env::current()
		.cache_dir("Tern")
		.unwrap_or_else(std::env::temp_dir)
		.join("notebook")
}

/// The interpreter block `id` asks for: its own, else the setting's (`None`:
/// the automatic choice).
fn chosen(app: &Tern, id: u64) -> Option<PathBuf> {
	app.session
		.pane(id)
		.and_then(Pane::notebook)
		.and_then(|b| b.python.clone())
		.or_else(|| app.session.settings.notebook.python.clone())
}

/// Starts block `id`'s kernel unless it runs or starts: the interpreter
/// resolved, probed and spawned on a worker; [`poll`] takes it.
pub fn start(app: &mut Tern, id: u64) {
	let Some(block) = app.session.pane(id).and_then(Pane::notebook).cloned() else {
		return;
	};
	let chosen = chosen(app, id);
	let figure_format = match app.session.settings.notebook.figure_format {
		FigureSetting::Png => FigureFormat::Png,
		FigureSetting::Retina => FigureFormat::Retina,
		FigureSetting::Svg => FigureFormat::Svg,
	};
	let wake = app.notebooks.wake();
	let Some(view) = app.stage.notebook_mut(id) else {
		return;
	};
	if view.kernel.started() {
		return;
	}
	let cwd = block
		.path
		.parent()
		.map_or_else(crate::session::home_dir, Path::to_path_buf);
	let (tx, rx) = crossbeam_channel::bounded(1);
	view.kernel.starting = Some(rx);
	view.kernel.dead = None;
	view.kernel.python.clone_from(&chosen);
	tracing::info!(id, python = ?chosen, cwd = %cwd.display(), "starting notebook kernel");
	let worker = move || {
		let env = stencil_login::env::pane("python3", &[]).map(<[(String, String)]>::to_vec);
		let started = (|| {
			let python = chosen
				.or_else(|| python::default_for(&cwd, env.as_deref()))
				.ok_or_else(|| {
					String::from(
						"No Python interpreter found: install Python 3, or choose one from the kernel \
						 menu.",
					)
				})?;
			python::probe(&python, env.as_deref())
				.map_err(|e| format!("{}: {e}", python.display()))?;
			let spec =
				Spec { python: python.clone(), cwd, env, runtime: runtime_dir(), figure_format };
			let kernel = Kernel::start(spec, std::sync::Arc::clone(&wake))
				.map_err(|e| format!("{}: {e}", python.display()))?;
			Ok((kernel, python))
		})();
		let _ = tx.send(started);
		wake();
	};
	if let Err(e) = std::thread::Builder::new()
		.name(String::from("notebook-kernel-start"))
		.spawn(worker)
	{
		view.kernel.starting = None;
		view.kernel.dead = Some(e.to_string());
	}
}

/// Runs the cells keyed `keys` of block `id`, in order: code cells go to
/// the kernel (started if it isn't), markdown cells render, raw cells stay.
pub fn run(app: &mut Tern, id: u64, keys: &[u32]) {
	let stop_on_error = app.session.settings.notebook.stop_on_error;
	let mut needs_start = false;
	{
		let Some(view) = app.stage.notebook_mut(id) else {
			return;
		};
		let Some(model) = &mut view.model else {
			return;
		};
		for &key in keys {
			let Some(cell) = model.get_mut(key) else {
				continue;
			};
			match cell.kind {
				CellKind::Markdown | CellKind::Raw => cell.rendered = true,
				CellKind::Code => {
					// A cell already waiting runs once.
					if cell.run != Run::Idle {
						continue;
					}
					cell.outputs.clear(false);
					cell.count = None;
					let empty = cell.source().trim().is_empty();
					if !empty {
						cell.run = Run::Queued;
						view.kernel.waiting.push(key);
					}
					model.changed = true;
				},
			}
		}
		if view.kernel.kernel.is_none() {
			needs_start = !view.kernel.waiting.is_empty();
			if view.kernel.dead.is_some() && needs_start {
				// A dead kernel starts over on a run.
				view.kernel.dead = None;
				view.kernel.restarted = false;
			}
		}
	}
	if needs_start {
		start(app, id);
	}
	send_waiting(app, id, stop_on_error);
}

/// Sends the cells waiting for block `id`'s kernel, once it is up.
fn send_waiting(app: &mut Tern, id: u64, stop_on_error: bool) {
	let record = app.session.settings.notebook.record_timing;
	let Some(view) = app.stage.notebook_mut(id) else {
		return;
	};
	let (Some(kernel), Some(model)) = (view.kernel.kernel.as_mut(), view.model.as_mut()) else {
		return;
	};
	for key in std::mem::take(&mut view.kernel.waiting) {
		let Some(cell) = model.get_mut(key) else {
			continue;
		};
		let code = cell.source();
		let request = kernel.execute(&code, Execute {
			silent: false,
			store_history: true,
			allow_stdin: true,
			stop_on_error,
		});
		if record {
			stamp(cell, "iopub.status.busy");
		}
		view.kernel.requests.insert(request, key);
	}
}

/// Records `metadata.execution.<what>` = now on `cell` (the record-timing
/// setting, as `JupyterLab` writes it).
fn stamp(cell: &mut super::model::Cell, what: &str) {
	let now = jiff::Timestamp::now().to_string();
	let execution = cell
		.metadata
		.entry("execution")
		.or_insert_with(|| Value::Object(serde_json::Map::new()));
	if let Value::Object(map) = execution {
		map.insert(what.to_owned(), Value::String(now));
	}
}

/// Takes block `id`'s finished start and drains its kernel's events into
/// the cells; whether anything landed.
pub fn poll(app: &mut Tern, id: u64) -> bool {
	let stop_on_error = app.session.settings.notebook.stop_on_error;
	let record = app.session.settings.notebook.record_timing;
	let mut landed = false;
	let mut died = None;
	let mut started_now = false;
	{
		let Some(view) = app.stage.notebook_mut(id) else {
			return false;
		};
		if let Some(rx) = &view.kernel.starting
			&& let Ok(result) = rx.try_recv()
		{
			view.kernel.starting = None;
			landed = true;
			match result {
				Ok((kernel, python)) => {
					tracing::info!(id, pid = ?kernel.pid(), python = %python.display(), "notebook kernel started");
					view.kernel.python = Some(python);
					view.kernel.status = Some(kernel.status());
					view.kernel.kernel = Some(Box::new(kernel));
					started_now = true;
				},
				Err(message) => {
					tracing::warn!(id, error = %message, "notebook kernel didn't start");
					died = Some((message, false));
				},
			}
		}
		let events = view
			.kernel
			.kernel
			.as_mut()
			.map_or_default(|kernel| kernel.events());
		landed |= !events.is_empty();
		for event in events {
			if let Some(d) = apply(view, event, record) {
				died = Some((d, true));
			}
		}
	}
	if started_now {
		send_waiting(app, id, stop_on_error);
	}
	if let Some((message, was_running)) = died {
		on_death(app, id, &message, was_running);
	}
	landed
}

/// Applies one kernel event to block `view`'s cells; returns the message
/// of a death.
fn apply(view: &mut super::NotebookView, event: KernelEvent, record: bool) -> Option<String> {
	let runner = &mut view.kernel;
	let model = view.model.as_mut();
	match event {
		KernelEvent::Ready(info) => {
			tracing::debug!(version = %info.version, pid = info.pid, "kernel ready");
			runner.info = Some(info);
		},
		KernelEvent::Status(status) => runner.status = Some(status),
		KernelEvent::Started { request, count } => {
			runner.started.insert(request, Instant::now());
			if let Some(cell) = runner
				.requests
				.get(&request)
				.and_then(|&key| model?.get_mut(key))
			{
				cell.count = Some(count);
				cell.run = Run::Running(Instant::now());
				if record {
					stamp(cell, "iopub.execute_input");
				}
			}
		},
		KernelEvent::Output { request, output } => {
			if let Some(model) = model
				&& let Some(&key) = runner.requests.get(&request)
				&& let Some(cell) = model.get_mut(key)
			{
				cell.outputs.push(output);
				model.changed = true;
			}
		},
		KernelEvent::Clear { request, wait } => {
			if let Some(cell) = runner
				.requests
				.get(&request)
				.and_then(|&key| model?.get_mut(key))
			{
				cell.outputs.clear(wait);
			}
		},
		KernelEvent::Update { display_id, data, metadata } => {
			if let Some(model) = model {
				for cell in &mut model.cells {
					if cell.outputs.update_display(&display_id, &data, &metadata) {
						model.changed = true;
					}
				}
			}
		},
		KernelEvent::Input { request, prompt, password } => {
			if let Some(&cell) = runner.requests.get(&request) {
				runner.input = Some(Input { request, cell, prompt, password });
			}
		},
		KernelEvent::Done { request, status, count } => {
			let started = runner.started.remove(&request);
			if runner.input.as_ref().is_some_and(|i| i.request == request) {
				runner.input = None;
			}
			if let Some(key) = runner.requests.remove(&request)
				&& let Some(model) = model
				&& let Some(cell) = model.get_mut(key)
			{
				cell.run = Run::Idle;
				match status {
					Done::Aborted => cell.count = None,
					Done::Ok | Done::Error => {
						if count.is_some() {
							cell.count = count;
						}
						cell.took = started.map(|s| s.elapsed());
						if record {
							stamp(cell, "shell.execute_reply");
						}
					},
				}
				model.changed = true;
			}
		},
		KernelEvent::Completions { request, completions } => {
			runner.completions = Some((request, completions));
		},
		KernelEvent::Inspection { request, found, data } => {
			runner.inspections.push((request, found, data));
		},
		KernelEvent::SetInput { request, text, replace } => {
			if let Some(&cell) = runner.requests.get(&request) {
				runner.set_inputs.push((cell, text, replace));
			}
		},
		KernelEvent::Variables { request, variables } => {
			runner.variables = Some((request, variables));
		},
		KernelEvent::Died { code, message } => {
			tracing::warn!(?code, message = %message, "notebook kernel died");
			return Some(if message.trim().is_empty() {
				code.map_or_else(
					|| String::from("The kernel exited."),
					|c| format!("The kernel exited with {c}."),
				)
			} else {
				message
			});
		},
	}
	None
}

/// Block `id`'s kernel died (`was_running`) or couldn't start: its cells
/// stop waiting, a toast quotes `message`; a kernel that ran restarts once
/// by itself.
fn on_death(app: &mut Tern, id: u64, message: &str, was_running: bool) {
	let again = {
		let Some(view) = app.stage.notebook_mut(id) else {
			return;
		};
		view.kernel.shutdown();
		if let Some(model) = &mut view.model {
			for cell in &mut model.cells {
				match cell.run {
					Run::Queued => {
						cell.run = Run::Idle;
						cell.count = None;
					},
					Run::Running(_) => cell.run = Run::Idle,
					Run::Idle => {},
				}
			}
		}
		let again = was_running && !view.kernel.restarted;
		if again {
			view.kernel.restarted = true;
		} else {
			view.kernel.dead = Some(message.to_owned());
		}
		again
	};
	let tail: String = {
		let lines: Vec<&str> = message.trim().lines().collect();
		lines[lines.len().saturating_sub(3)..].join("\n")
	};
	if again {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			"The kernel died and was restarted",
			&tail,
		);
		start(app, id);
	} else if was_running {
		stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, "The kernel died again", &tail);
	} else {
		stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, "The kernel didn't start", &tail);
	}
}

/// Replies to the kernel's question in block `id` with the stdin field's
/// text.
pub fn reply_input(app: &mut Tern, id: u64) {
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.notebook_mut(id) else {
		return;
	};
	let Some(input) = view.kernel.input.take() else {
		return;
	};
	let Some(field) = view.views.get(&input.cell).map(|c| c.stdin_field) else {
		return;
	};
	let value = ui.input_value(field).to_owned();
	if let Some(kernel) = &mut view.kernel.kernel {
		kernel.reply_input(&value);
	}
	// The answer echoes into the output as Jupyter shows it (a password
	// masked).
	if let Some(cell) = view.model.as_mut().and_then(|m| m.get_mut(input.cell)) {
		let shown = if input.password { String::new() } else { value };
		cell.outputs.push(stencil_notebook::Output::Stream {
			name: stencil_notebook::Stream::Stdout,
			text: format!("{}{shown}\n", input.prompt),
		});
	}
	view.refocus = Some(super::Focus::List);
	app.render();
}

/// Interrupts block `id`'s kernel (cells waiting for it to start stop
/// waiting).
pub fn interrupt(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.notebook_mut(id) else {
		return;
	};
	if let Some(kernel) = &mut view.kernel.kernel {
		kernel.interrupt();
	}
	let waiting = std::mem::take(&mut view.kernel.waiting);
	if let Some(model) = &mut view.model {
		for key in waiting {
			if let Some(cell) = model.get_mut(key) {
				cell.run = Run::Idle;
			}
		}
	}
}

/// Restart (asking first unless the setting is off), then `after`.
pub fn ask_restart(app: &mut Tern, id: u64, after: After) {
	if !app.session.settings.notebook.ask_restart
		|| app.stage.notebook(id).is_none_or(|v| !v.kernel.started())
	{
		restart(app, id, after);
		return;
	}
	let (message, button) = match after {
		After::Nothing => ("Restart the kernel?", "Restart"),
		After::Clear => ("Restart the kernel and clear every output?", "Restart"),
		After::RunAll => ("Restart the kernel and run every cell?", "Restart"),
	};
	let dialog = app.system.message_box(MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(String::from("Restart kernel")),
		message:  message.to_owned(),
		detail:   Some(String::from("Every variable the notebook defined is lost.")),
		buttons:  vec![String::from(button), String::from("Cancel")],
		default:  0,
		cancel:   Some(1),
		checkbox: Some((String::from("Don't ask again"), false)),
	});
	app.notebooks.asks.push((dialog, Ask::Restart(id, after)));
}

/// Restarts block `id`'s kernel at once, then `after`.
pub fn restart(app: &mut Tern, id: u64, after: After) {
	let Some(view) = app.stage.notebook_mut(id) else {
		return;
	};
	if view.phase != Phase::Ready {
		return;
	}
	view.kernel.shutdown();
	view.kernel.dead = None;
	view.kernel.restarted = false;
	if let Some(model) = &mut view.model {
		for cell in &mut model.cells {
			cell.run = Run::Idle;
		}
	}
	start(app, id);
	match after {
		After::Nothing => {},
		After::Clear => super::ops::clear_all(app, id),
		After::RunAll => {
			let keys: Vec<u32> = app
				.stage
				.notebook(id)
				.and_then(|v| v.model.as_ref())
				.map_or_default(|m| m.cells.iter().map(|c| c.key).collect());
			run(app, id, &keys);
		},
	}
	app.render();
}

/// Shuts block `id`'s kernel down (the next run starts another).
pub fn shut_down(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.notebook_mut(id) {
		view.kernel.shutdown();
		view.kernel.dead = None;
		if let Some(model) = &mut view.model {
			for cell in &mut model.cells {
				cell.run = Run::Idle;
			}
		}
	}
}

/// Uses `python` (`None`: the automatic choice) for block `id`; a running
/// kernel restarts on it.
pub fn set_python(app: &mut Tern, id: u64, python: Option<PathBuf>) {
	app.session.set_notebook_python(id, python);
	let running = app.stage.notebook(id).is_some_and(|v| v.kernel.started());
	if let Some(view) = app.stage.notebook_mut(id) {
		view.kernel.shutdown();
		view.kernel.dead = None;
		view.kernel.python = None;
		if let Some(model) = &mut view.model {
			for cell in &mut model.cells {
				cell.run = Run::Idle;
			}
		}
	}
	if running {
		start(app, id);
	}
	app.render();
}

/// The interpreter picker: the discovered interpreters, Use automatic,
/// Choose….
fn picker_items(app: &Tern, id: u64) -> Vec<MenuItem<Tern>> {
	let block = app.session.pane(id).and_then(Pane::notebook);
	let dir = block
		.and_then(|b| b.path.parent())
		.map_or_else(crate::session::home_dir, Path::to_path_buf);
	let own = block.and_then(|b| b.python.clone());
	let running = app.stage.notebook(id).and_then(|v| v.kernel.python.clone());
	let env = stencil_login::env::pane("python3", &[]);
	let found = python::discover(&dir, env);
	let mut items: Vec<MenuItem<Tern>> = found
		.into_iter()
		.map(|interp| {
			let path = interp.path;
			let on = own.as_ref() == Some(&path) || (own.is_none() && running.as_ref() == Some(&path));
			MenuItem::new(interp.label)
				.sub(crate::session::display_path(&path))
				.checked(on)
				.on_click(move |app: &mut Tern| set_python(app, id, Some(path.clone())))
		})
		.collect();
	if items.is_empty() {
		items.push(MenuItem::new("No interpreters found").disabled(true));
	}
	items.push(MenuItem::separator());
	items.push(
		MenuItem::new("Use automatic")
			.checked(own.is_none())
			.on_click(move |app: &mut Tern| set_python(app, id, None)),
	);
	items.push(MenuItem::new("Choose…").on_click(move |app: &mut Tern| choose(app, id)));
	items
}

/// The kernel chip's menu under it.
pub fn chip_menu(app: &mut Tern, id: u64, ev: &Event) {
	app.session.focus(id);
	let items = picker_items(app, id);
	let r = app.ui.rect(ev.current);
	menus::open_at(app, r.x, r.y + r.h + 4.0, items);
}

/// The interpreter picker over block `id`'s chip (the palette's Change
/// interpreter…).
pub fn open_picker(app: &mut Tern, id: u64) {
	let items = picker_items(app, id);
	let Some(chip) = app.stage.notebook(id).map(|v| v.chip) else {
		return;
	};
	let r = app.ui.rect(chip);
	menus::open_at(app, r.x, r.y + r.h + 4.0, items);
}

/// Choose…: asks for an interpreter on the block's host (a program on
/// Windows, any file elsewhere).
fn choose(app: &mut Tern, id: u64) {
	let host = host_of(id);
	let kind = if cfg!(windows) && on_this_machine(host) {
		PathKind::Open { exts: vec![String::from("exe")] }
	} else {
		PathKind::File
	};
	let ask = PathAsk { host, dir: None, title: String::from("Choose a Python interpreter"), kind };
	pathask::ask(
		app,
		ask,
		Box::new(move |app, file| {
			if let Some(file) = file {
				set_python(app, id, Some(file.path));
			}
		}),
	);
}
