//! omp, ovnfs and ABKit in the window: each [`Tool`]'s [`Manager`]
//! ([`crate::managed`]) installs, updates and stops managing it in the
//! background; the window asks it to and says where the tool stands.
//!
//! A desktop window ([`launch`]) starts every manager once it can be woken
//! ([`start`]); headless runs, the web client and iOS never do. The palette
//! offers Install omp (Install ovnfs, Install ABKit) until Tern manages it,
//! then Check for omp updates and Stop managing omp, each answered with a
//! toast once the manager settles; its rows' subtitles and Preferences ›
//! General › omp (› ovnfs, › ABKit, [`section`]) show the version installed
//! and how it got there (copied or patched from the user's other install,
//! or downloaded), a check or download under way, and the other install the
//! user's shells find first (for ABKit, what else holds `~/.o2/lib/abkit`).
//! Nothing else is said unasked, except omp's first-time offer ([`offer`]:
//! once per machine, when the user's shells find no omp at all) and that a
//! background update installed a new version ([`apply`]); and when the
//! command the login shell runs is a development install (a source
//! checkout, [`Other::dev`]) or a local ABKit build holds its path, not even
//! that: only the palette's actions, when the user runs them, and the
//! status lines speak of it.

use std::path::Path;

use stencil_kit::{
	ToastLevel,
	prefs::{actions, section as prefs_section},
};
use stencil_system::{DialogResult, MessageBox, MessageKind};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, NodeId, ui};

use super::{Tern, git::pathpick::tilde};
use crate::managed::{
	Busy, COUNT, Kind, Manager, Occupant, OfferKind, Origin, Other, Report, Root, Source, TOOLS,
	Theirs, Tool, Via,
};

/// The window's side of every tool's manager, one per [`TOOLS`] slot.
#[derive(Debug, Default)]
pub struct Views([View; COUNT]);

/// The window's side of one tool's manager.
#[derive(Debug, Default)]
pub struct View {
	/// A desktop window: the manager may run.
	applies: bool,
	/// The manager, once the window can be woken.
	manager: Option<Manager>,
	/// What it last reported.
	report:  Option<Report>,
	/// What the user asked for that the next settled report answers.
	asked:   Option<Asked>,
	/// The tool's section of the open preferences page.
	rows:    Option<Rows>,
	/// The first-time offer's dialog is open.
	asking:  bool,
}

/// An action the user ran, answered once the manager settles.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Asked {
	/// Install the tool.
	Install,
	/// Check for updates, with the version installed then.
	Check(Option<String>),
	/// Stop managing the tool.
	Stop,
}

/// A tool section's live nodes.
#[derive(Clone, Debug)]
struct Rows {
	/// The status line.
	line:    NodeId,
	/// The buttons' slot.
	buttons: NodeId,
	/// What they last showed: the line's words and whether Tern managed the
	/// tool.
	shown:   Option<(String, bool)>,
}

/// The window's side of `tool`'s manager.
fn side<'a>(app: &'a mut Tern, tool: &Tool) -> &'a mut View {
	&mut app.desktop.managed.0[tool.slot()]
}

/// [`side`], read only.
fn seen<'a>(app: &'a Tern, tool: &Tool) -> &'a View {
	&app.desktop.managed.0[tool.slot()]
}

/// A desktop window's launch: the managers may run once it can be woken.
pub fn launch(app: &mut Tern) {
	for view in &mut app.desktop.managed.0 {
		view.applies = true;
	}
}

/// Starts the managers in a desktop window; elsewhere nothing.
pub fn start(app: &mut Tern, wake: &stencil_thread::Wake) {
	for tool in TOOLS {
		let view = side(app, tool);
		if !view.applies || view.manager.is_some() {
			continue;
		}
		match Manager::start(tool, wake.clone()) {
			Ok(manager) => view.manager = Some(manager),
			Err(e) => tracing::warn!(tool = tool.name, error = %e, "cannot start tool manager"),
		}
	}
}

/// Applies what the managers reported since the last poll.
pub fn poll(app: &mut Tern) {
	for tool in TOOLS {
		if let Some(report) = seen(app, tool).manager.as_ref().and_then(Manager::poll) {
			apply(app, tool, report);
		}
	}
}

/// Takes `report` in: answers what the user asked once it settles, says
/// that a background update installed a new version (unless the tool runs
/// from a source checkout), and shows it.
fn apply(app: &mut Tern, tool: &'static Tool, report: Report) {
	let before = side(app, tool).report.replace(report);
	let report = seen(app, tool).report.clone().unwrap_or_default();
	if let Some(kind) = &report.offer {
		offer(app, tool, kind);
	}
	if report.busy.is_none() {
		if let Some(asked) = side(app, tool).asked.take() {
			answer(app, tool, &asked, &report);
		} else if let (Some(was), Some(now)) =
			(before.as_ref().and_then(|r| r.installed.as_ref()), report.installed.as_ref())
			&& was != now
			&& !local(&report)
		{
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Info,
				&format!("{} {now} installed", tool.title),
				&kept(tool),
			);
		}
	}
	sync_rows(app, tool);
	app.render();
}

/// What a background update's toast adds: what copies already running do
/// ([`Tool::after_update`]: ovnfs's daemon, ABKit's web views), else that
/// Tern keeps the tool up to date.
fn kept(tool: &Tool) -> String {
	tool
		.after_update
		.map_or_else(|| format!("Tern keeps {} up to date", tool.title), String::from)
}

/// Offers omp once per machine (`tool`'s manager claimed it,
/// [`crate::managed`]): to install it, or to keep the one the user has up
/// to date. Either answer yes is the palette's Install omp.
fn offer(app: &mut Tern, tool: &'static Tool, kind: &OfferKind) {
	if seen(app, tool).asking {
		return;
	}
	side(app, tool).asking = true;
	app.system
		.message_box_then(offer_message(kind), move |app: &mut Tern, result| {
			offered(app, tool, &result);
		});
}

/// The first-time offer's question for `kind`: Install omp or Manage omp
/// (button 0, the default) or Not Now (1, also Escape).
pub fn offer_message(kind: &OfferKind) -> MessageBox {
	let (message, detail, yes) = match kind {
		OfferKind::Install => (
			String::from("Tern is better with omp. Install it?"),
			String::from(
				"omp is a coding agent for your terminal. Tern can install it and keep it up to date \
				 for you, downloading only what changed between versions.",
			),
			"Install omp",
		),
		OfferKind::Takeover(source) => {
			let stays = match source {
				Source::Binary(path) => format!("Your omp at {} stays as it is.", shown(path)),
				source => {
					let name = match source {
						Source::Homebrew => "Homebrew",
						Source::Mise => "mise",
						Source::Npm => "npm",
						Source::Bun => "bun",
						_ => "~/.omp",
					};
					format!("Your {name} install stays as it is.")
				},
			};
			(
				String::from("Let Tern keep omp up to date?"),
				format!(
					"Tern can manage omp updates for you, downloading only what changed between \
					 versions instead of the whole app. {stays}"
				),
				"Manage omp",
			)
		},
	};
	MessageBox {
		kind: MessageKind::Question,
		title: None,
		message,
		detail: Some(detail),
		buttons: vec![String::from(yes), String::from("Not Now")],
		default: 0,
		cancel: Some(1),
		checkbox: None,
	}
}

/// The dialog [`offer`] opened answered `result`. Install omp installs it; a
/// dialog that couldn't be shown leaves the offer for a later launch;
/// anything else leaves it (the offer never comes back).
fn offered(app: &mut Tern, tool: &'static Tool, result: &DialogResult) {
	side(app, tool).asking = false;
	if matches!(result, DialogResult::Message { button: 0, .. }) {
		install(app, tool);
	} else if matches!(result, DialogResult::Unshown) {
		tracing::info!(tool = tool.name, "offer not shown; offering it again next launch");
		if let Some(manager) = &seen(app, tool).manager {
			manager.unoffer();
		}
	} else {
		tracing::info!(tool = tool.name, "offer declined");
	}
	app.render();
}

/// The source checkout the user's shells run the tool from, when they do.
fn dev(report: &Report) -> Option<&Path> {
	report.other.as_ref().and_then(Other::dev)
}

/// Whether a development install stands in for the tool: a command's
/// source checkout ([`dev`]), or a local engine build at its path.
fn local(report: &Report) -> bool {
	dev(report).is_some() || report.occupant == Some(Occupant::Dev)
}

/// Where `tool`'s current link goes, for display: an engine's
/// `~/.o2/lib/abkit`.
fn place(tool: &'static Tool) -> String {
	Root::locate(tool).map_or_default(|root| shown(root.current()))
}

/// What holds an engine's path, in words.
fn occupant_words(tool: &'static Tool, occupant: &Occupant, managed: bool) -> String {
	let (title, at) = (tool.title, place(tool));
	match occupant {
		Occupant::Dev => format!("A local build of {title} is at {at}; Tern leaves it"),
		Occupant::Foreign(to) => format!("{at} links to {}; Tern leaves it", shown(to)),
		Occupant::Unmanaged { version } => {
			let what = version
				.as_ref()
				.map_or_else(|| format!("The {title} at {at}"), |v| format!("{title} {v} at {at}"));
			if managed {
				format!("{what} is in use; Tern takes it over at a later check")
			} else {
				what
			}
		},
	}
}

/// `path` for display, the home folder as `~`.
fn shown(path: &Path) -> String {
	tilde(path, stencil_sys::user::home().as_deref())
}

/// How the other install reads: `~/.bun/bin/omp (npm/bun global)`, or for
/// a development install the checkout it runs from.
fn other_words(other: &Other) -> String {
	match &other.checkout {
		Some(repo) => format!("{} (a source checkout, {})", shown(&other.path), shown(repo)),
		None => format!("{} ({})", shown(&other.path), other.origin.label()),
	}
}

/// How the build installed got there: `Copied from your Homebrew omp`.
fn via_words(tool: &Tool, via: &Via) -> String {
	let name = tool.name;
	let theirs = |theirs: &Theirs| match theirs.origin {
		Origin::Homebrew => format!("your Homebrew {name}"),
		Origin::Mise => format!("your mise {name}"),
		_ => format!("your {name} at {}", shown(&theirs.path)),
	};
	match via {
		Via::Download => String::from("Downloaded"),
		Via::Patch { from: None } => String::from("Patched from the version before"),
		Via::Patch { from: Some(from) } => format!("Patched from {}", theirs(from)),
		Via::Copy { from } => format!("Copied from {}", theirs(from)),
	}
}

/// Where the user's own shells (an engine's readers) find the tool now that
/// Tern installed it.
fn reach(tool: &'static Tool, report: &Report) -> String {
	if let Kind::Engine(_) = tool.kind {
		return match (&report.occupant, &report.link) {
			(Some(occupant), _) => occupant_words(tool, occupant, report.managed),
			(None, Some(link)) => format!("Linked as {}", shown(link)),
			(None, None) => format!("Not linked at {} yet", place(tool)),
		};
	}
	match (&report.other, &report.link) {
		(Some(other), _) if other.ahead => {
			format!("{} still comes first on your PATH", other_words(other))
		},
		(_, Some(link)) if cfg!(windows) => format!("{} is on your Path", shown(link)),
		(_, Some(link)) => format!("Linked as {}", shown(link)),
		(_, None) => String::from("In Tern's terminals; no folder on your PATH took the link"),
	}
}

/// Answers `asked` with where `tool` stands.
fn answer(app: &mut Tern, tool: &'static Tool, asked: &Asked, report: &Report) {
	let name = tool.title;
	let (level, text, sub) = match (asked, report) {
		(Asked::Stop, Report { failed: Some(why), .. }) => {
			(ToastLevel::Error, format!("Couldn't stop managing {name}"), why.clone())
		},
		(Asked::Stop, _) => (
			ToastLevel::Info,
			format!("Tern no longer manages {name}"),
			match (&report.other, &report.occupant) {
				(Some(other), _) => format!("{} stays as it was", other_words(other)),
				(None, Some(occupant)) => occupant_words(tool, occupant, false),
				(None, None) => String::new(),
			},
		),
		(Asked::Install, Report { failed: Some(why), .. }) => {
			(ToastLevel::Error, format!("Couldn't install {name}"), why.clone())
		},
		(Asked::Check(_), Report { failed: Some(why), .. }) => {
			(ToastLevel::Error, format!("Couldn't check for {name} updates"), why.clone())
		},
		(_, Report { waiting: Some(version), .. }) => (
			ToastLevel::Info,
			format!("{name} {version} is on its way"),
			String::from("build.stencil.so is making its update patch; Tern installs it soon"),
		),
		(_, Report { installed: None, occupant: Some(occupant), .. }) if occupant.held() => (
			ToastLevel::Info,
			format!("Tern leaves {} as it is", place(tool)),
			occupant_words(tool, occupant, report.managed),
		),
		(_, Report { installed: None, no_build: true, .. }) => (
			ToastLevel::Info,
			format!("No {name} build to install yet"),
			String::from("build.stencil.so has none for this machine yet; Tern checks every hour"),
		),
		(_, Report { installed: None, .. }) => (
			ToastLevel::Info,
			format!("{name} isn't installed"),
			format!("Tern doesn't manage {name}"),
		),
		(Asked::Check(was), Report { installed: Some(now), .. }) if was.as_ref() == Some(now) => {
			(ToastLevel::Info, format!("{name} is up to date"), format!("{name} {now}"))
		},
		(_, Report { installed: Some(now), via, .. }) => {
			let reach = reach(tool, report);
			let sub = match via {
				Some(via) => format!("{} · {reach}", via_words(tool, via)),
				None => reach,
			};
			(ToastLevel::Info, format!("{name} {now} installed"), sub)
		},
	};
	stencil_kit::toast_level(&mut app.ui, level, &text, &sub);
}

/// Install `tool`: Tern manages it from now on and installs it now.
pub fn install(app: &mut Tern, tool: &Tool) {
	ask(app, tool, Asked::Install, Manager::install);
}

/// Check for `tool` updates now.
pub fn check(app: &mut Tern, tool: &Tool) {
	let installed = seen(app, tool)
		.report
		.as_ref()
		.and_then(|r| r.installed.clone());
	ask(app, tool, Asked::Check(installed), Manager::check);
}

/// Stop managing `tool`: removes what Tern made.
pub fn stop(app: &mut Tern, tool: &Tool) {
	ask(app, tool, Asked::Stop, Manager::stop);
}

/// Sends `job` to `tool`'s manager and answers once it settles; without one
/// (headless), says so.
fn ask(app: &mut Tern, tool: &Tool, asked: Asked, job: fn(&Manager)) {
	tracing::info!(tool = tool.name, ?asked, "tool action requested");
	let Some(manager) = &seen(app, tool).manager else {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Info,
			&format!("Tern can't manage {} here", tool.title),
			"Only desktop windows do",
		);
		return;
	};
	job(manager);
	side(app, tool).asked = Some(asked);
}

/// Whether Tern manages `tool` (as last reported).
pub fn managed(app: &Tern, tool: &Tool) -> bool {
	seen(app, tool).report.as_ref().is_some_and(|r| r.managed)
}

/// Whether the window can manage `tool`: a running manager with a folder.
pub fn applies(app: &Tern, tool: &Tool) -> bool {
	let view = seen(app, tool);
	view.manager.is_some() && view.report.as_ref().is_none_or(|r| !r.no_root)
}

/// The palette rows' subtitle: where `tool` stands, in a few words.
pub fn summary(app: &Tern, tool: &'static Tool) -> String {
	let Some(report) = &seen(app, tool).report else {
		return String::new();
	};
	let name = tool.title;
	match (&report.busy, &report.installed) {
		(Some(Busy::Downloading { version, .. }), _) => format!("Downloading {name} {version}…"),
		(Some(Busy::Checking), _) => String::from("Checking…"),
		(Some(Busy::Stopping), _) => format!("Removing Tern's {name}…"),
		(None, _) if let Some(repo) = dev(report) => {
			format!("{name} runs from a source checkout ({})", shown(repo))
		},
		(None, _) if report.occupant == Some(Occupant::Dev) => {
			format!("A local build at {}", place(tool))
		},
		(None, _) if let Some(Occupant::Foreign(_)) = &report.occupant => {
			format!("{} links elsewhere", place(tool))
		},
		(None, Some(version)) if report.managed => format!("{name} {version}"),
		(None, None) if report.managed && report.no_build => String::from("No build yet"),
		(None, None) if let Some(Occupant::Unmanaged { version }) = &report.occupant => match version
		{
			Some(version) => format!("{name} {version} at {}", place(tool)),
			None => format!("Another install at {}", place(tool)),
		},
		(None, _) => report
			.other
			.as_ref()
			.map_or_default(|other| format!("{} on PATH", other.origin.label())),
	}
}

/// Where `tool` stands, for the status line: a tone class, an icon and the
/// words.
fn describe(app: &Tern, tool: &'static Tool) -> (&'static str, Icon, String) {
	let name = tool.title;
	let view = seen(app, tool);
	let Some(report) = &view.report else {
		return if view.manager.is_none() {
			("", Icon::Info, String::from("Off in headless runs"))
		} else {
			("", Icon::Clock, format!("Looking for {name}…"))
		};
	};
	if report.no_root {
		return ("warn", Icon::Warn, format!("Tern has no folder to install {name} in"));
	}
	match &report.busy {
		Some(Busy::Checking) => return ("", Icon::Fetch, format!("Checking for {name} updates…")),
		Some(Busy::Downloading { version, received, total }) => {
			let words = match received.saturating_mul(100).checked_div(*total) {
				Some(percent) => format!("Downloading {name} {version} · {}%", percent.min(100)),
				None => format!("Downloading {name} {version}…"),
			};
			return ("", Icon::Download, words);
		},
		Some(Busy::Stopping) => return ("", Icon::Fetch, format!("Removing Tern's {name}…")),
		None => {},
	}
	if let Some(why) = &report.failed {
		return ("warn", Icon::Warn, why.clone());
	}
	let checked = stencil_time::ago(
		i64::try_from(crate::account::now().saturating_sub(report.checked)).unwrap_or(i64::MAX),
		0,
		stencil_time::Format::PROSE,
	);
	match (&report.installed, &report.other) {
		(_, Some(other)) if other.dev().is_some() => {
			("", Icon::Info, format!("{name} runs from {}", other_words(other)))
		},
		(_, None) if let Some(occupant) = report.occupant.as_ref().filter(|o| o.held()) => {
			let tone = if report.managed && *occupant != Occupant::Dev {
				"warn"
			} else {
				""
			};
			(tone, Icon::Info, occupant_words(tool, occupant, report.managed))
		},
		(Some(version), Some(other)) if report.managed && other.ahead => {
			("warn", Icon::Warn, format!("{name} {version} installed · {}", reach(tool, report)))
		},
		(Some(version), None) if report.managed && report.occupant.is_some() => {
			("warn", Icon::Clock, format!("{name} {version} installed · {}", reach(tool, report)))
		},
		(Some(version), _) if report.managed && report.waiting.is_some() => (
			"",
			Icon::Clock,
			format!(
				"{name} {version} · {} waits for its update patch · checked {checked}",
				report.waiting.as_deref().unwrap_or_default()
			),
		),
		(Some(version), _) if report.managed => {
			let via = report
				.via
				.as_ref()
				.map_or_default(|via| format!(" · {}", via_words(tool, via)));
			let words = format!("{name} {version}{via} · {} · checked {checked}", reach(tool, report));
			("ok", Icon::Check, words)
		},
		(None, _)
			if report.managed
				&& let Some(waiting) = &report.waiting =>
		{
			("", Icon::Clock, format!("{name} {waiting} waits for its patch · checked {checked}"))
		},
		(None, _) if report.managed && report.no_build => (
			"",
			Icon::Clock,
			format!("No {name} build published for this machine yet · checked {checked}"),
		),
		(None, _) if report.managed => ("", Icon::Clock, String::from("Not installed yet")),
		(_, Some(other)) => {
			("", Icon::Info, format!("Tern doesn't manage {name} · {}", other_words(other)))
		},
		(_, None) if let Some(occupant) = &report.occupant => (
			"",
			Icon::Info,
			format!("Tern doesn't manage {name} · {}", occupant_words(tool, occupant, false)),
		),
		(_, None) => ("", Icon::Info, format!("{name} isn't installed")),
	}
}

/// Preferences › General › omp (› ovnfs, › ABKit): `tool`'s status line
/// and buttons.
pub fn section(app: &mut Tern, tool: &'static Tool) {
	let name = tool.title;
	let sec = prefs_section(app, name);
	let ui = &mut app.ui;
	let line = ui!(ui, sec => <div class="pf-status tn-up-line"/>).root;
	let what = match tool.kind {
		Kind::Command(_) => format!(
			"Tern installs {name} from build.stencil.so, keeps it up to date, puts it first on PATH \
			 in its terminals and links it where your shell finds it."
		),
		Kind::Engine(_) => format!(
			"Tern installs {name}, the web engine of omp's browser and Tern's web views, from \
			 build.stencil.so, keeps it up to date and links it at {}, where both find it.",
			place(tool)
		),
	};
	let after = tool
		.after_update
		.map_or_default(|after| format!(" {after}."));
	let buttons = actions(app, sec, "Managed by Tern", &format!("{what}{after}"));
	side(app, tool).rows = Some(Rows { line, buttons, shown: None });
	sync_rows(app, tool);
}

/// Shows where `tool` stands in its open section.
fn sync_rows(app: &mut Tern, tool: &'static Tool) {
	let Some((line, buttons)) = seen(app, tool).rows.as_ref().map(|r| (r.line, r.buttons)) else {
		return;
	};
	if !app.ui.contains(line) || !app.ui.contains(buttons) {
		side(app, tool).rows = None;
		return;
	}
	let (tone, icon, words) = describe(app, tool);
	let key = (words.clone(), managed(app, tool));
	if seen(app, tool).rows.as_ref().and_then(|r| r.shown.as_ref()) == Some(&key) {
		return;
	}
	let ui = &mut app.ui;
	ui.clear_children(line);
	ui.toggle_class(line, "ok", tone == "ok");
	ui.toggle_class(line, "warn", tone == "warn");
	Component::<Tern>::mount(icon, ui, line);
	ui!(ui, line => <span class="tn-up-say">{words}</span>);
	ui.clear_children(buttons);
	if key.1 {
		let check = ui!(ui, buttons =>
			<button class="btn sm" on:click={move |app: &mut Tern, _| check(app, tool)}/>
		)
		.root;
		Component::<Tern>::mount(Icon::Fetch, ui, check);
		ui.append_text(check, "Check for Updates");
		ui!(ui, buttons =>
			<button class="btn sm" on:click={move |app: &mut Tern, _| stop(app, tool)}>
				"Stop Managing"
			</button>
		);
	} else {
		let install = ui!(ui, buttons =>
			<button class="btn sm" on:click={move |app: &mut Tern, _| install(app, tool)}/>
		)
		.root;
		Component::<Tern>::mount(Icon::Download, ui, install);
		ui.append_text(install, &format!("Install {}", tool.title));
	}
	side(app, tool).rows = Some(Rows { line, buttons, shown: Some(key) });
}
