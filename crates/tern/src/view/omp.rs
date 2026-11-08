//! omp in the window: the [`Manager`] ([`crate::omp`]) installs, updates and
//! stops managing omp in the background; the window asks it to and says
//! where omp stands.
//!
//! A desktop window ([`launch`]) starts the manager once it can be woken
//! ([`start`]); headless runs, the web client and iOS never do. The palette
//! offers Install omp until Tern manages it, then Check for omp updates and
//! Stop managing omp, each answered with a toast once the manager settles;
//! its rows' subtitles and Preferences › General › omp ([`section`]) show
//! the version installed and how it got there (copied or patched from the
//! user's other omp, or downloaded), a check or download under way, and the
//! other omp the user's shells find first. Nothing else is said unasked,
//! except the
//! first-time offer ([`offer`]: once per machine, when the user's shells
//! find no omp at all) and that a background update installed a new version
//! ([`apply`]); and when the
//! `omp` the login shell runs is a development install (a source checkout,
//! [`Other::dev`]), not even that: only the palette's actions, when the
//! user runs them, and the status lines speak of omp.

use std::path::Path;

use stencil_kit::{
	ToastLevel,
	prefs::{actions, section as prefs_section},
};
use stencil_system::{DialogResult, MessageBox, MessageKind};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, NodeId, ui};

use super::{Tern, git::pathpick::tilde};
use crate::omp::{Busy, Manager, OfferKind, Origin, Other, Report, Source, Theirs, Via};

/// The window's side of the omp manager.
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
	/// The omp section of the open preferences page.
	rows:    Option<Rows>,
	/// The first-time offer's dialog is open.
	asking:  bool,
}

/// An action the user ran, answered once the manager settles.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Asked {
	/// Install omp.
	Install,
	/// Check for omp updates, with the version installed then.
	Check(Option<String>),
	/// Stop managing omp.
	Stop,
}

/// The omp section's live nodes.
#[derive(Clone, Debug)]
struct Rows {
	/// The status line.
	line:    NodeId,
	/// The buttons' slot.
	buttons: NodeId,
	/// What they last showed: the line's words and whether Tern managed omp.
	shown:   Option<(String, bool)>,
}

/// A desktop window's launch: the manager may run once it can be woken.
pub const fn launch(app: &mut Tern) {
	app.omp.applies = true;
}

/// Starts the manager in a desktop window; elsewhere nothing.
pub fn start(app: &mut Tern, wake: stencil_thread::Wake) {
	if !app.omp.applies || app.omp.manager.is_some() {
		return;
	}
	match Manager::start(wake) {
		Ok(manager) => app.omp.manager = Some(manager),
		Err(e) => tracing::warn!(error = %e, "cannot start omp manager"),
	}
}

/// Applies what the manager reported since the last poll.
pub fn poll(app: &mut Tern) {
	if let Some(report) = app.omp.manager.as_ref().and_then(Manager::poll) {
		apply(app, report);
	}
}

/// Takes `report` in: answers what the user asked once it settles, says
/// that a background update installed a new version (unless omp runs from a
/// source checkout), and shows it.
fn apply(app: &mut Tern, report: Report) {
	let before = app.omp.report.replace(report);
	let report = app.omp.report.clone().unwrap_or_default();
	if let Some(kind) = &report.offer {
		offer(app, kind);
	}
	if report.busy.is_none() {
		if let Some(asked) = app.omp.asked.take() {
			answer(app, &asked, &report);
		} else if let (Some(was), Some(now)) =
			(before.as_ref().and_then(|r| r.installed.as_ref()), report.installed.as_ref())
			&& was != now
			&& dev(&report).is_none()
		{
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Info,
				&format!("omp {now} installed"),
				"Tern keeps omp up to date",
			);
		}
	}
	sync_rows(app);
	app.render();
}

/// Offers omp once per machine ([`crate::omp`] claimed it): to install it,
/// or to keep the one the user has up to date. Either answer yes is the
/// palette's Install omp.
fn offer(app: &mut Tern, kind: &OfferKind) {
	if app.omp.asking {
		return;
	}
	app.omp.asking = true;
	app.system
		.message_box_then(offer_message(kind), |app: &mut Tern, result| offered(app, &result));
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
fn offered(app: &mut Tern, result: &DialogResult) {
	app.omp.asking = false;
	if matches!(result, DialogResult::Message { button: 0, .. }) {
		install(app);
	} else if matches!(result, DialogResult::Unshown) {
		tracing::info!("omp offer not shown; offering it again next launch");
		if let Some(manager) = &app.omp.manager {
			manager.unoffer();
		}
	} else {
		tracing::info!("omp offer declined");
	}
	app.render();
}

/// The source checkout the user's shells run omp from, when they do.
fn dev(report: &Report) -> Option<&Path> {
	report.other.as_ref().and_then(Other::dev)
}

/// `path` for display, the home folder as `~`.
fn shown(path: &Path) -> String {
	tilde(path, stencil_sys::user::home().as_deref())
}

/// How the other omp reads: `~/.bun/bin/omp (npm/bun global)`, or for a
/// development install the checkout it runs from.
fn other_words(other: &Other) -> String {
	match &other.checkout {
		Some(repo) => format!("{} (a source checkout, {})", shown(&other.path), shown(repo)),
		None => format!("{} ({})", shown(&other.path), other.origin.label()),
	}
}

/// How the build installed got there: `Copied from your Homebrew omp`.
fn via_words(via: &Via) -> String {
	let theirs = |theirs: &Theirs| match theirs.origin {
		Origin::Homebrew => String::from("your Homebrew omp"),
		Origin::Mise => String::from("your mise omp"),
		_ => format!("your omp at {}", shown(&theirs.path)),
	};
	match via {
		Via::Download => String::from("Downloaded"),
		Via::Patch { from: None } => String::from("Patched from the version before"),
		Via::Patch { from: Some(from) } => format!("Patched from {}", theirs(from)),
		Via::Copy { from } => format!("Copied from {}", theirs(from)),
	}
}

/// Where the user's own shells find omp now that Tern installed it.
fn reach(report: &Report) -> String {
	match (&report.other, &report.link) {
		(Some(other), _) if other.ahead => {
			format!("{} still comes first on your PATH", other_words(other))
		},
		(_, Some(link)) if cfg!(windows) => format!("{} is on your Path", shown(link)),
		(_, Some(link)) => format!("Linked as {}", shown(link)),
		(_, None) => String::from("In Tern's terminals; no folder on your PATH took the link"),
	}
}

/// Answers `asked` with where omp stands.
fn answer(app: &mut Tern, asked: &Asked, report: &Report) {
	let (level, text, sub) = match (asked, report) {
		(Asked::Stop, Report { failed: Some(why), .. }) => {
			(ToastLevel::Error, String::from("Couldn't stop managing omp"), why.clone())
		},
		(Asked::Stop, _) => (
			ToastLevel::Info,
			String::from("Tern no longer manages omp"),
			report
				.other
				.as_ref()
				.map_or_default(|other| format!("{} stays as it was", other_words(other))),
		),
		(Asked::Install, Report { failed: Some(why), .. }) => {
			(ToastLevel::Error, String::from("Couldn't install omp"), why.clone())
		},
		(Asked::Check(_), Report { failed: Some(why), .. }) => {
			(ToastLevel::Error, String::from("Couldn't check for omp updates"), why.clone())
		},
		(_, Report { waiting: Some(version), .. }) => (
			ToastLevel::Info,
			format!("omp {version} is on its way"),
			String::from("build.stencil.so is making its update patch; Tern installs it soon"),
		),
		(_, Report { installed: None, no_build: true, .. }) => (
			ToastLevel::Info,
			String::from("No omp build to install yet"),
			String::from("build.stencil.so has none for this machine yet; Tern checks every hour"),
		),
		(_, Report { installed: None, .. }) => (
			ToastLevel::Info,
			String::from("omp isn't installed"),
			String::from("Tern doesn't manage omp"),
		),
		(Asked::Check(was), Report { installed: Some(now), .. }) if was.as_ref() == Some(now) => {
			(ToastLevel::Info, String::from("omp is up to date"), format!("omp {now}"))
		},
		(_, Report { installed: Some(now), via, .. }) => {
			let reach = reach(report);
			let sub = match via {
				Some(via) => format!("{} · {reach}", via_words(via)),
				None => reach,
			};
			(ToastLevel::Info, format!("omp {now} installed"), sub)
		},
	};
	stencil_kit::toast_level(&mut app.ui, level, &text, &sub);
}

/// Install omp: Tern manages it from now on and installs it now.
pub fn install(app: &mut Tern) {
	ask(app, Asked::Install, Manager::install);
}

/// Check for omp updates now.
pub fn check(app: &mut Tern) {
	let installed = app.omp.report.as_ref().and_then(|r| r.installed.clone());
	ask(app, Asked::Check(installed), Manager::check);
}

/// Stop managing omp: removes what Tern made.
pub fn stop(app: &mut Tern) {
	ask(app, Asked::Stop, Manager::stop);
}

/// Sends `job` to the manager and answers once it settles; without one
/// (headless), says so.
fn ask(app: &mut Tern, asked: Asked, job: fn(&Manager)) {
	tracing::info!(?asked, "omp action requested");
	let Some(manager) = &app.omp.manager else {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Info,
			"Tern can't manage omp here",
			"Only desktop windows do",
		);
		return;
	};
	job(manager);
	app.omp.asked = Some(asked);
}

/// Whether Tern manages omp (as last reported).
pub fn managed(app: &Tern) -> bool {
	app.omp.report.as_ref().is_some_and(|r| r.managed)
}

/// Whether the window can manage omp: a running manager with a folder.
pub fn applies(app: &Tern) -> bool {
	app.omp.manager.is_some() && app.omp.report.as_ref().is_none_or(|r| !r.no_root)
}

/// The palette rows' subtitle: where omp stands, in a few words.
pub fn summary(app: &Tern) -> String {
	let Some(report) = &app.omp.report else {
		return String::new();
	};
	match (&report.busy, &report.installed) {
		(Some(Busy::Downloading { version, .. }), _) => format!("Downloading omp {version}…"),
		(Some(Busy::Checking), _) => String::from("Checking…"),
		(Some(Busy::Stopping), _) => String::from("Removing Tern's omp…"),
		(None, _) if let Some(repo) = dev(report) => {
			format!("omp runs from a source checkout ({})", shown(repo))
		},
		(None, Some(version)) if report.managed => format!("omp {version}"),
		(None, None) if report.managed && report.no_build => String::from("No build yet"),
		(None, _) => report
			.other
			.as_ref()
			.map_or_default(|other| format!("{} on PATH", other.origin.label())),
	}
}

/// Where omp stands, for the status line: a tone class, an icon and the
/// words.
fn describe(app: &Tern) -> (&'static str, Icon, String) {
	let Some(report) = &app.omp.report else {
		return if app.omp.manager.is_none() {
			("", Icon::Info, String::from("Off in headless runs"))
		} else {
			("", Icon::Clock, String::from("Looking for omp…"))
		};
	};
	if report.no_root {
		return ("warn", Icon::Warn, String::from("Tern has no folder to install omp in"));
	}
	match &report.busy {
		Some(Busy::Checking) => return ("", Icon::Fetch, String::from("Checking for omp updates…")),
		Some(Busy::Downloading { version, received, total }) => {
			let words = match received.saturating_mul(100).checked_div(*total) {
				Some(percent) => format!("Downloading omp {version} · {}%", percent.min(100)),
				None => format!("Downloading omp {version}…"),
			};
			return ("", Icon::Download, words);
		},
		Some(Busy::Stopping) => return ("", Icon::Fetch, String::from("Removing Tern's omp…")),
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
			("", Icon::Info, format!("omp runs from {}", other_words(other)))
		},
		(Some(version), Some(other)) if report.managed && other.ahead => {
			("warn", Icon::Warn, format!("omp {version} installed · {}", reach(report)))
		},
		(Some(version), _) if report.managed && report.waiting.is_some() => (
			"",
			Icon::Clock,
			format!(
				"omp {version} · {} waits for its update patch · checked {checked}",
				report.waiting.as_deref().unwrap_or_default()
			),
		),
		(Some(version), _) if report.managed => {
			let via = report
				.via
				.as_ref()
				.map_or_default(|via| format!(" · {}", via_words(via)));
			("ok", Icon::Check, format!("omp {version}{via} · {} · checked {checked}", reach(report)))
		},
		(None, _)
			if report.managed
				&& let Some(waiting) = &report.waiting =>
		{
			("", Icon::Clock, format!("omp {waiting} waits for its patch · checked {checked}"))
		},
		(None, _) if report.managed && report.no_build => (
			"",
			Icon::Clock,
			format!("No omp build published for this machine yet · checked {checked}"),
		),
		(None, _) if report.managed => ("", Icon::Clock, String::from("Not installed yet")),
		(_, Some(other)) => {
			("", Icon::Info, format!("Tern doesn't manage omp · {}", other_words(other)))
		},
		(_, None) => ("", Icon::Info, String::from("omp isn't installed")),
	}
}

/// Preferences › General › omp: the status line and the buttons.
pub fn section(app: &mut Tern) {
	let sec = prefs_section(app, "omp");
	let ui = &mut app.ui;
	let line = ui!(ui, sec => <div class="pf-status tn-up-line"/>).root;
	let buttons = actions(
		app,
		sec,
		"Managed by Tern",
		"Tern installs omp from build.stencil.so, keeps it up to date, puts it first on PATH in its \
		 terminals and links it where your shell finds it.",
	);
	app.omp.rows = Some(Rows { line, buttons, shown: None });
	sync_rows(app);
}

/// Shows where omp stands in the open omp section.
fn sync_rows(app: &mut Tern) {
	let Some((line, buttons)) = app.omp.rows.as_ref().map(|r| (r.line, r.buttons)) else {
		return;
	};
	if !app.ui.contains(line) || !app.ui.contains(buttons) {
		app.omp.rows = None;
		return;
	}
	let (tone, icon, words) = describe(app);
	let key = (words.clone(), managed(app));
	if app.omp.rows.as_ref().and_then(|r| r.shown.as_ref()) == Some(&key) {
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
			<button class="btn sm" on:click={|app: &mut Tern, _| check(app)}/>
		)
		.root;
		Component::<Tern>::mount(Icon::Fetch, ui, check);
		ui.append_text(check, "Check for Updates");
		ui!(ui, buttons =>
			<button class="btn sm" on:click={|app: &mut Tern, _| stop(app)}>"Stop Managing"</button>
		);
	} else {
		let install = ui!(ui, buttons =>
			<button class="btn sm" on:click={|app: &mut Tern, _| install(app)}/>
		)
		.root;
		Component::<Tern>::mount(Icon::Download, ui, install);
		ui.append_text(install, "Install omp");
	}
	app.omp.rows = Some(Rows { line, buttons, shown: Some(key) });
}
