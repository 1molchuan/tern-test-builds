//! The Help sheet: `JupyterLab`'s contextual help. While it shows, it
//! follows the edited code cell's caret: a short pause after the caret
//! moves or the text changes asks the kernel for the object there (`obj?`,
//! [`super::inspect`] routes the reply here) and the sheet shows the latest
//! help found, its ANSI headings kept; where nothing is found the last help
//! stays. With no code cell edited it shows how to use it, unless it holds
//! help asked for by name ([`inspect`]: the Variables sheet's Inspect);
//! with no kernel running, the button that starts one.
//!
//! ```text
//! .nb-pane.nb-help
//!   .nb-pane-head     Help  name
//!   .nb-help-text     .nbo-text (ANSI spans)
//!   .nb-pane-empty    ring · title · line · [Start kernel]
//! ```

use stencil_i18n::tr;
use stencil_notebook::{MimeBundle, kernel::RequestId};
use stencil_tern_icons::Icon;
use stencil_ui::{NodeId, Ui, ui};

use super::{complete::caret, kernel, output::text};
use crate::{
	session::{Pane as SessionPane, notebook::Sheet},
	view::Tern,
};

/// How long the caret rests before the sheet asks (ms).
const DEBOUNCE_MS: f64 = 250.0;

/// A block's Help sheet.
#[derive(Default)]
pub struct Help {
	/// The pane, once shown.
	pane:   Option<Pane>,
	/// The spot last asked about: the cell, its text and caret (bytes).
	spot:   Option<(u32, String, usize)>,
	/// The request out.
	asked:  Option<RequestId>,
	/// The name asked about by [`inspect`] (waiting for the kernel to
	/// start while `asked` is `None`).
	name:   Option<String>,
	/// Counts caret moves: a pause that comes due after another move was
	/// overtaken.
	moves:  u64,
	/// A pause is running.
	due:    bool,
	/// The spot it is for.
	wanted: Option<(u32, String, usize)>,
	/// The help shown and where it came from.
	found:  Option<Found>,
	/// What the pane shows, to skip unchanged syncs.
	shown:  Option<Shown>,
}

/// Help the kernel found.
struct Found {
	/// Its `text/plain`.
	text:   String,
	/// Asked by name ([`inspect`]); else at a caret.
	named:  Option<String>,
	/// Counts answers (the pane re-renders when it changes).
	serial: u64,
}

/// The mounted pane.
struct Pane {
	/// `.nb-pane.nb-help`.
	root:    NodeId,
	/// The head's subject.
	name:    NodeId,
	/// `.nb-help-text`.
	text:    NodeId,
	/// Its title.
	empty_t: NodeId,
	/// Its line.
	empty_s: NodeId,
	/// Start kernel.
	start:   NodeId,
}

/// What the pane shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
	/// Help (by its serial).
	Help(u64),
	/// The empty state: how to use it.
	Hint,
	/// The empty state: no kernel runs.
	NoKernel,
}

impl Help {
	/// Whether a request is under way: out to the kernel, or by name waiting
	/// for it to start (world commands wait).
	pub const fn asking(&self) -> bool {
		self.asked.is_some() || self.name.is_some()
	}

	/// Whether the pause after a caret move runs (world commands wait it out).
	#[cfg(native)]
	pub const fn pausing(&self) -> bool {
		self.due
	}

	/// Sends a request by name that waited for the kernel to start.
	pub fn send_waiting(&mut self, runner: &mut kernel::Runner) {
		if self.asked.is_some() {
			return;
		}
		let Some(name) = &self.name else {
			return;
		};
		if runner.dead.is_some() {
			self.name = None;
		} else if let Some(kernel) = runner.kernel_mut() {
			self.asked = Some(kernel.inspect(name, name.chars().count(), 0));
		}
	}

	/// What `state` reports.
	pub fn state(&self) -> serde_json::Value {
		serde_json::json!({
			"asking": self.due || self.asking(),
			"shown": match self.shown {
				Some(Shown::Help(_)) => "help",
				Some(Shown::Hint) => "hint",
				Some(Shown::NoKernel) => "no_kernel",
				None => "none",
			},
			"named": self.found.as_ref().and_then(|f| f.named.clone()),
			"text": self.found.as_ref().map(|f| f.text.chars().take(200).collect::<String>()),
		})
	}
}

/// Whether block `id` shows the Help sheet.
fn showing(app: &Tern, id: u64) -> bool {
	app.session
		.pane(id)
		.and_then(SessionPane::notebook)
		.is_some_and(|b| b.sheet == Some(Sheet::Help))
}

/// Mounts the pane into `parent`.
fn mount(ui: &mut Ui<Tern>, parent: NodeId, id: u64) -> Pane {
	let r = ui!(ui, parent =>
		<div class="nb-pane nb-help" role="region" aria-label={tr!("blocks.notebook.contextual_help")}>
			<div class="nb-pane-head">
				<span class="nb-pane-t">{tr!("blocks.notebook.help")}</span>
				<span ref=name class="nb-pane-n nb-help-name"/>
			</div>
			<div ref=text class="nb-help-text nbo-text"/>
			<div ref=empty class="nb-pane-empty"/>
		</div>
	);
	let slots = stencil_kit::Empty::<Tern>::default()
		.skin(stencil_kit::EmptySkin {
			root: "nb-pane-empty",
			icon: "nb-pane-ring",
			title: "nb-pane-empty-t",
			body: "nb-pane-empty-s",
			..Default::default()
		})
		.slots()
		.mount_into(ui, r.empty);
	let icon = slots.icon.unwrap();
	ui!(ui, icon => <i:help/>);
	let start = ui!(ui, slots.actions =>
		<button class="btn sm nb-help-start"
			on:click={move |app: &mut Tern, _| { kernel::start(app, id); app.render(); }}>
			<i:play/>{tr!("blocks.notebook.start_kernel")}
		</button>
	)
	.root;
	Pane {
		root: r.root,
		name: r.name,
		text: r.text,
		empty_t: slots.title.unwrap(),
		empty_s: slots.body.unwrap(),
		start,
	}
}

/// Brings block `id`'s pane up to date (`shown`: the Help sheet shows);
/// every sync.
pub fn sync(app: &mut Tern, id: u64, shown: bool) {
	if shown {
		follow(app, id);
	}
	let editing = caret(app, id).is_some();
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.notebook_mut(id) else {
		return;
	};
	if !shown {
		if let Some(pane) = &view.help.pane {
			ui.remove_class(pane.root, "on");
		}
		return;
	}
	let running = view.kernel.started();
	let body = view.sheet_body;
	let help = &mut view.help;
	let pane = help.pane.get_or_insert_with(|| mount(ui, body, id));
	ui.add_class(pane.root, "on");
	let now = match &help.found {
		Some(found) if editing || found.named.is_some() => Shown::Help(found.serial),
		_ if !running => Shown::NoKernel,
		_ => Shown::Hint,
	};
	if help.shown == Some(now) {
		return;
	}
	help.shown = Some(now);
	let help_on = matches!(now, Shown::Help(_));
	ui.toggle_class(pane.root, "none", !help_on);
	match now {
		Shown::Help(_) => {
			let Some(found) = &help.found else { return };
			ui.clear_children(pane.text);
			text::append_spans(ui, pane.text, &stencil_notebook::ansi::parse(found.text.trim_end()));
			ui.set_text(pane.name, found.named.as_deref().unwrap_or(""));
			ui.set_scroll(pane.text, 0.0, 0.0);
		},
		Shown::Hint => {
			ui.set_text(pane.name, "");
			ui.set_text(pane.empty_t, &tr!("blocks.notebook.help_follows_the_cursor"));
			ui.set_text(
				pane.empty_s,
				&tr!("blocks.notebook.put_the_cursor_on_a_function_or_object_in"),
			);
			ui.add_class(pane.start, "off");
		},
		Shown::NoKernel => {
			ui.set_text(pane.name, "");
			ui.set_text(pane.empty_t, &tr!("blocks.notebook.no_kernel_running"));
			ui.set_text(
				pane.empty_s,
				&tr!("blocks.notebook.help_comes_from_the_kernel_start_it_then_put"),
			);
			ui.remove_class(pane.start, "off");
		},
	}
}

/// The caret moved or the text changed in block `id`: while the sheet
/// shows, the spot under the caret is asked about after a pause.
pub fn follow(app: &mut Tern, id: u64) {
	if !showing(app, id) {
		return;
	}
	let Some(spot) = caret(app, id) else {
		return;
	};
	let Some(view) = app.stage.notebook_mut(id) else {
		return;
	};
	if view.help.spot.as_ref() == Some(&spot)
		|| view.help.due && view.help.wanted.as_ref() == Some(&spot)
	{
		return;
	}
	view.help.wanted = Some(spot);
	view.help.moves += 1;
	view.help.due = true;
	let moves = view.help.moves;
	app.ui
		.after(DEBOUNCE_MS, move |app: &mut Tern| due(app, id, moves));
}

/// A pause came due: asks about the spot under the caret if the caret
/// rested there.
fn due(app: &mut Tern, id: u64, moves: u64) {
	let spot = caret(app, id);
	let Some(view) = app.stage.notebook_mut(id) else {
		return;
	};
	if view.help.moves != moves {
		return;
	}
	view.help.due = false;
	let Some(spot) = spot else {
		return;
	};
	let cursor = spot.1[..spot.2].chars().count();
	let Some(kernel) = view.kernel.kernel_mut() else {
		return;
	};
	view.help.asked = Some(kernel.inspect(&spot.1, cursor, 0));
	view.help.name = None;
	view.help.spot = Some(spot);
}

/// Shows help for `name` (the Variables sheet's Inspect): opens the sheet
/// and asks the kernel.
pub fn inspect(app: &mut Tern, id: u64, name: &str) {
	super::set_sheet(app, id, Some(Sheet::Help));
	if app
		.stage
		.notebook_mut(id)
		.is_some_and(|v| v.kernel.kernel_mut().is_none())
	{
		kernel::start(app, id);
	}
	let Some(view) = app.stage.notebook_mut(id) else {
		return;
	};
	let help = &mut view.help;
	help.asked = None;
	help.name = Some(name.to_owned());
	help.spot = None;
	help.due = false;
	help.send_waiting(&mut view.kernel);
}

/// An inspection reply ([`super::inspect::poll`]); whether it was this
/// sheet's. Found help replaces what shows; nothing found keeps it.
pub fn answer(app: &mut Tern, id: u64, request: RequestId, found: bool, data: MimeBundle) -> bool {
	let Some(view) = app.stage.notebook_mut(id) else {
		return false;
	};
	if view.help.asked != Some(request) {
		return false;
	}
	view.help.asked = None;
	let text = data
		.text(stencil_filetype::mime::TEXT_PLAIN)
		.unwrap_or_default();
	let named = view.help.name.take();
	let serial = view.help.found.as_ref().map_or_default(|f| f.serial) + 1;
	if found && !text.trim().is_empty() {
		view.help.found = Some(Found { text, named, serial });
	} else if let Some(name) = named {
		// Asked by name and nothing found: say so instead of a blank pane.
		view.help.found = Some(Found {
			text: tr!(
				"blocks.notebook.no_help_found_for_name",
				name = stencil_i18n::Arg::display(&name)
			),
			named: Some(name),
			serial,
		});
	}
	true
}
