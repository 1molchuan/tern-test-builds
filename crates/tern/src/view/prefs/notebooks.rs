//! The Notebooks page: notebook blocks' preferences ([`NotebookSettings`]),
//! in sections: Kernel (the interpreter, starting on open), Running
//! (stopping after an error, asking before a restart), Editing (line
//! numbers, wrapping, completion), Outputs (scrolling, figures,
//! interactive HTML) and Saving (autosave, execution timing).

use std::path::PathBuf;

use stencil_kit::prefs::{Steps, section, segmented, stepper, switch, text};

use super::Tern;
use crate::settings::notebook::{
	FigureFormat, MAX_AUTOSAVE_SECS, MAX_SCROLL_OUTPUTS_LINES, NotebookSettings,
};

/// Builds the page.
pub fn build(app: &mut Tern) {
	kernel(app);
	running(app);
	editing(app);
	outputs(app);
	saving(app);
}

/// `settings` without what the page's text field changes as it is typed:
/// that never rebuilds the page (the field would lose focus).
pub fn discrete(settings: &NotebookSettings) -> NotebookSettings {
	NotebookSettings { python: None, ..settings.clone() }
}

/// A count setting as the steppers take it.
fn wide(v: u32) -> i64 {
	i64::from(v)
}

/// A stepper's value as a count setting (the stepper keeps it in range).
fn narrow(v: i64) -> u32 {
	u32::try_from(v.max(0)).unwrap_or(u32::MAX)
}

/// Kernel: the interpreter kernels run and whether they start with the
/// notebook.
fn kernel(app: &mut Tern) {
	let sec = section(app, "Kernel");
	// A path on this machine: only where its kernels run (a browser tab
	// and iOS run every kernel on a host, with the host's own choice).
	if cfg!(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))) {
		text(
			app,
			sec,
			"Python interpreter on this machine",
			"The Python this machine's notebooks' kernels run, unless a notebook chose its own. \
			 Empty picks one for each notebook. Notebooks on other hosts pick on their host.",
			"Automatic: the folder's virtual environment, else python3",
			|s| {
				s.notebook
					.python
					.as_ref()
					.map_or_default(|p| p.to_string_lossy().into_owned())
			},
			|s, v| {
				let v = v.trim();
				s.notebook.python = (!v.is_empty()).then(|| PathBuf::from(v));
			},
		);
	}
	switch(
		app,
		sec,
		"Start kernel when a notebook opens",
		"Otherwise the kernel starts on the first run or completion.",
		|s| s.notebook.start_on_open,
		|s, v| s.notebook.start_on_open = v,
	);
}

/// Running: what an error and a restart do.
fn running(app: &mut Tern) {
	let sec = section(app, "Running");
	switch(
		app,
		sec,
		"Stop after an error",
		"Cells queued after one that fails don't run.",
		|s| s.notebook.stop_on_error,
		|s, v| s.notebook.stop_on_error = v,
	);
	switch(
		app,
		sec,
		"Ask before restarting",
		"Restarting the kernel loses every variable, so it asks first.",
		|s| s.notebook.ask_restart,
		|s, v| s.notebook.ask_restart = v,
	);
}

/// Editing: how code cells show and complete.
fn editing(app: &mut Tern) {
	let sec = section(app, "Editing");
	switch(
		app,
		sec,
		"Line numbers",
		"Code cells show line numbers (L toggles them for a cell).",
		|s| s.notebook.line_numbers,
		|s, v| s.notebook.line_numbers = v,
	);
	switch(
		app,
		sec,
		"Wrap code",
		"Long lines in code cells wrap. Markdown cells always wrap.",
		|s| s.notebook.wrap_code,
		|s, v| s.notebook.wrap_code = v,
	);
	switch(
		app,
		sec,
		"Complete while typing",
		"Completions show as you type, not only on Tab.",
		|s| s.notebook.complete_while_typing,
		|s, v| s.notebook.complete_while_typing = v,
	);
}

/// Outputs: long outputs, figures and interactive HTML.
fn outputs(app: &mut Tern) {
	let sec = section(app, "Outputs");
	stepper(
		app,
		sec,
		"Scroll outputs longer than",
		"Longer outputs scroll inside their cell (O toggles it for a cell).",
		|s| wide(s.notebook.scroll_outputs_lines),
		|s, v| s.notebook.scroll_outputs_lines = narrow(v),
		Steps {
			min:  0,
			max:  i64::from(MAX_SCROLL_OUTPUTS_LINES),
			step: 10,
			unit: "lines",
			zero: Some("Never"),
		},
	);
	segmented(
		app,
		sec,
		"Figure format",
		"How matplotlib figures render: PNG, sharp PNG for Retina screens, or vector SVG. Applies \
		 to kernels started after the change.",
		&FigureFormat::ALL.map(|f| (f, f.label())),
		|s| s.notebook.figure_format,
		|s, v| s.notebook.figure_format = v,
	);
	switch(
		app,
		sec,
		"Interactive HTML outputs",
		"Outputs with scripts (Plotly, Bokeh, widgets' HTML) run in a web view. Off, they show \
		 statically.",
		|s| s.notebook.interactive_html,
		|s, v| s.notebook.interactive_html = v,
	);
}

/// Saving: autosave and what runs record.
fn saving(app: &mut Tern) {
	let sec = section(app, "Saving");
	stepper(
		app,
		sec,
		"Autosave every",
		"Notebooks with changes save by themselves. ⌘S also writes a checkpoint.",
		|s| wide(s.notebook.autosave_secs),
		|s, v| s.notebook.autosave_secs = narrow(v),
		Steps { min: 0, max: i64::from(MAX_AUTOSAVE_SECS), step: 30, unit: "s", zero: Some("Off") },
	);
	switch(
		app,
		sec,
		"Record execution timing",
		"Cells keep when they started and finished running in their metadata, as JupyterLab's \
		 setting does.",
		|s| s.notebook.record_timing,
		|s, v| s.notebook.record_timing = v,
	);
}
