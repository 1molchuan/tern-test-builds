//! Updates in the window: the [`Updater`] ([`crate::update`]) checks and
//! downloads in the background; the window says so only when there is
//! something to do.
//!
//! A desktop window starts the updater once it can be woken
//! ([`start`], with the account's tokens from [`super::account::access`]);
//! headless runs, the web client and iOS never do, except when a scenario
//! puts a status in place (`update …`, [`Script`]). [`poll`] applies what
//! the updater reports. The first time a build is ready (or another
//! window installed one) an "Update ready" toast offers Restart; from then
//! on a "Restart to update" pill sits in the chrome of every layout
//! (hidden behind the sign-in card; it arrives once with a settling color field
//! and its label resolving, [`arrive`]), the palette offers "Restart to update"
//! and the macOS app menu's "Check for Updates…" reads "Restart to Update".
//! Automatic checks and downloads say nothing; one the user asked for
//! ([`check`]) answers with a toast once it settles.
//!
//! [`restart`] installs the ready build, starts it and quits (the session
//! daemon keeps every program, so the new window reattaches to them);
//! with "Update automatically" on quitting installs it too (`window`), off
//! it stays ready for Restart. Preferences › General › Updates
//! ([`section`]) shows this build, where the update stands, the Check or
//! Restart button and "Update automatically".

use std::{fmt, str::FromStr};

use serde_json::{Value, json};
use stencil_harness::{CommandError, Settle};
use stencil_kit::{
	ToastLevel,
	prefs::{actions, section as prefs_section, switch},
};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, NodeId, TimerId, Ui, ui};
use stencil_window::grammar::{Arg, Grammar};

use super::{Tern, inbox};
use crate::update::{self, Relaunch, Release, Status, Updater};

/// The window's side of the updater.
#[derive(Debug, Default)]
pub struct View {
	/// The updater, in a desktop window.
	updater:   Option<Updater>,
	/// What it last reported (or a scenario put in place).
	status:    Option<Status>,
	/// The release a restart would bring as of the last settled status:
	/// it stays ready on disk while the updater checks or downloads a
	/// newer one ([`pending`]).
	ready:     Option<Release>,
	/// The user asked (Check for Updates): the next settled status
	/// answers with a toast.
	asked:     bool,
	/// The release the "Update ready" toast announced.
	announced: Option<String>,
	/// Restart Tern or Restart to Update (which installed the build): the
	/// quit starts Tern again ([`quitting`]).
	relaunch:  Option<Relaunch>,
	/// Automatic checks as the updater was last told.
	auto:      bool,
	/// The chrome's Restart to update pills (tab bar, the vertical tab
	/// column).
	pills:     Vec<NodeId>,
	/// Ends the pills' arrival ([`arrive`]).
	arrival:   Option<TimerId>,
	/// What the pills and the menu bar last showed: whether the window
	/// updates, and the pending release.
	shown:     (bool, Option<String>),
	/// The Updates section of the open preferences page.
	rows:      Option<Rows>,
}

/// How long a chrome pill's arrival runs (ms): its color field settles
/// and its label resolves (`.arrive` in `update.css`, `cloud.css`). A
/// timer rather than `animationend`: the label's reveal is a text effect,
/// not a CSS animation, and the pill the layout hides runs no animation to
/// end.
const ARRIVE_MS: f64 = 1600.0;

/// The Updates section's live nodes.
#[derive(Clone, Debug)]
struct Rows {
	/// The status line.
	line:   NodeId,
	/// Check for Updates / Restart to Update.
	button: NodeId,
	/// What they last showed: the line's text and whether a restart was
	/// pending.
	shown:  Option<(String, bool)>,
}

/// Mounts the hidden Restart to update pills.
///
/// One in the tab bar, before the inbox bell, and one at the foot of the
/// vertical tab column (rail and studio with vertical tabs shrink their tab
/// bar to the column's head row); `update.css` shows the one the layout
/// has.
pub fn mount(app: &mut Tern) {
	let slots = [inbox::badge_button(app), None];
	let sidebar = app.regions.sidebar;
	for before in slots {
		let parent = before.and_then(|b| app.ui.parent(b)).unwrap_or(sidebar);
		let ui = &mut app.ui;
		let pill = ui!(ui, parent =>
			<button class="tn-up" aria-label={stencil_i18n::tr!("core.update_view.restart_to_update")} on:click={|app: &mut Tern, _| restart(app)}>
				<span class="tn-up-fx" aria-hidden="true"/>
				<i:download/><span class="lbl">{stencil_i18n::tr!("core.update_view.restart_to_update")}</span>
			</button>
		)
		.root;
		if before.is_some() {
			ui.insert_before(parent, pill, before);
		}
		app.desktop.update.pills.push(pill);
	}
}

/// Starts the updater in a desktop window (the account worker runs:
/// [`super::account::attach`]); elsewhere nothing.
pub fn start(app: &mut Tern, wake: stencil_thread::Wake) {
	if app.desktop.update.updater.is_some() {
		return;
	}
	let Some(access) = super::account::access(app) else {
		return;
	};
	let auto = app.session.settings.auto_update;
	match Updater::start(access, auto, wake) {
		Ok(updater) => {
			app.desktop.update.updater = Some(updater);
			app.desktop.update.auto = auto;
			sync(app);
		},
		Err(e) => tracing::warn!(error = %e, "cannot start updater"),
	}
}

/// Applies what the updater reported since the last poll.
pub fn poll(app: &mut Tern) {
	if let Some(status) = app.desktop.update.updater.as_ref().and_then(Updater::poll) {
		apply(app, status);
	}
}

/// Takes `status` in: announces a release the first time it is pending,
/// answers a check the user asked for once it settles, and shows it.
fn apply(app: &mut Tern, status: Status) {
	let settled =
		!matches!(status, Status::Checking | Status::Downloading { .. } | Status::Preparing { .. });
	if settled {
		app.desktop.update.ready = status.pending().cloned();
	}
	app.desktop.update.status = Some(status);
	let fresh = app
		.desktop
		.update
		.status
		.as_ref()
		.and_then(Status::pending)
		.filter(|release| {
			app.desktop.update.asked
				|| app.desktop.update.announced.as_deref() != Some(release.id.as_str())
		});
	if let Some(release) = fresh.cloned() {
		app.desktop.update.asked = false;
		announce(app, &release);
	} else if settled && std::mem::take(&mut app.desktop.update.asked) {
		answer(app);
	}
	sync(app);
}

/// The "Update ready" toast, with Restart.
fn announce(app: &mut Tern, release: &Release) {
	app.desktop.update.announced = Some(release.id.clone());
	stencil_kit::toast_action(
		&mut app.ui,
		ToastLevel::Info,
		&stencil_i18n::tr!("core.update_view.update_ready"),
		&if app.session.settings.auto_update {
			stencil_i18n::tr!(
				"core.update_view.tern_value1_installs_when_you_quit",
				value1 = stencil_i18n::Arg::display(&(release.label()))
			)
		} else {
			stencil_i18n::tr!(
				"core.update_view.restart_to_install_tern_value1",
				value1 = stencil_i18n::Arg::display(&(release.label()))
			)
		},
		&stencil_i18n::tr!("core.update_view.restart"),
		"",
		restart,
	);
}

/// Answers Check for Updates with where the update stands.
fn answer(app: &mut Tern) {
	let (level, text, sub) = match app.desktop.update.status.clone() {
		None => (
			ToastLevel::Info,
			stencil_i18n::tr!("core.update_view.tern_can_t_check_for_updates"),
			stencil_i18n::tr!("core.update_view.updates_are_off_in_this_window").into_owned(),
		),
		Some(Status::Idle { .. }) => (
			ToastLevel::Info,
			stencil_i18n::tr!("core.update_view.tern_is_up_to_date"),
			crate::this_build(),
		),
		Some(Status::Waiting) => (
			ToastLevel::Info,
			stencil_i18n::tr!("core.update_view.an_update_is_on_its_way"),
			stencil_i18n::tr!("core.update_view.tern_downloads_it_in_a_few_minutes").into_owned(),
		),
		Some(Status::Failed(message)) => (
			ToastLevel::Error,
			stencil_i18n::tr!("core.update_view.couldn_t_check_for_updates"),
			message,
		),
		Some(Status::Unsupported(message)) => {
			(ToastLevel::Info, stencil_i18n::tr!("core.update_view.updates_aren_t_available"), message)
		},
		Some(Status::Ready(release) | Status::Installed(release)) => {
			announce(app, &release);
			return;
		},
		Some(Status::Checking | Status::Downloading { .. } | Status::Preparing { .. }) => return,
	};
	stencil_kit::toast_level(&mut app.ui, level, &text, &sub);
}

/// Check for Updates: asks the updater now and answers once it settles;
/// a build already pending, or none that could be, answers at once.
pub fn check(app: &mut Tern) {
	tracing::info!("update check requested");
	let busy = matches!(
		app.desktop.update.status,
		Some(Status::Checking | Status::Downloading { .. } | Status::Preparing { .. })
	);
	let settled = matches!(
		app.desktop.update.status,
		Some(Status::Unsupported(_) | Status::Ready(_) | Status::Installed(_))
	);
	if !settled && let Some(updater) = &app.desktop.update.updater {
		updater.check();
		app.desktop.update.asked = true;
	} else if busy && app.desktop.update.updater.is_none() {
		// A scenario's status: the next one it puts in place answers.
		app.desktop.update.asked = true;
	} else {
		answer(app);
	}
}

/// Restart to Update: installs the ready build, starts it and quits.
pub fn restart(app: &mut Tern) {
	let _span = tracing::debug_span!("update_restart").entered();
	if app.desktop.update.updater.is_none() {
		// A scenario's status: nothing on disk to install.
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Info,
			&stencil_i18n::tr!("core.update_view.tern_can_t_restart_to_update"),
			&stencil_i18n::tr!("core.update_view.updates_are_off_in_this_window"),
		);
		return;
	}
	if let Err(message) = update::install() {
		tracing::error!(error = %message, "cannot install update");
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			&stencil_i18n::tr!("core.update_view.couldn_t_install_the_update"),
			&message,
		);
		return;
	}
	app.desktop.update.relaunch = Some(Relaunch::Update);
	app.quit = true;
	app.render();
}

/// Restart Tern: quits this window (unsaved text journaled, programs left
/// running in the session daemon) and starts Tern again, which reattaches
/// to them.
pub fn relaunch(app: &mut Tern) {
	app.desktop.update.relaunch = Some(Relaunch::Restart);
	app.quit = true;
	app.render();
}

/// Handles updates and relaunch when the window quits.
///
/// Its unsaved text is journaled; a build downloaded meanwhile installs when
/// Update automatically is on (off, it stays ready:
/// only Restart to Update installs it, [`restart`] before it quits), and
/// after Restart Tern or Restart to Update Tern starts again (only now, so
/// it finds everything this window kept).
pub fn quitting(app: &Tern) {
	if let Err(message) = update::install_on_quit(app.session.settings.auto_update) {
		tracing::error!(error = %message, "cannot install update");
	}
	let Some(why) = app.desktop.update.relaunch else {
		return;
	};
	// The windows the new Tern shows: every window of this process still
	// open as it quits, or this one alone when none could be woken.
	let mut windows = super::windows::open_keys();
	if windows.is_empty() {
		windows.push(app.session.window_key().to_owned());
	}
	if let Err(message) = update::relaunch(why, &windows) {
		tracing::error!(error = %message, "cannot relaunch application");
	}
}

/// Whether the window's quit starts Tern again (Restart Tern, Restart to
/// Update, `tern restart`).
pub const fn relaunches(app: &Tern) -> bool {
	app.desktop.update.relaunch.is_some()
}

/// Whether the window updates: a running updater, or a scenario's status.
pub const fn applies(app: &Tern) -> bool {
	app.desktop.update.updater.is_some() || app.desktop.update.status.is_some()
}

/// Whether another window installed a newer build than this one runs.
pub const fn behind(app: &Tern) -> bool {
	matches!(app.desktop.update.status, Some(Status::Installed(_)))
}

/// The release a restart would install, if one is ready.
///
/// The release a restart would bring, when there is one. A check or a
/// download under way leaves the one already ready in place (installing it
/// still works), so the pills and the menu bar keep it rather than leave
/// and come back with every check (hourly, every two minutes while a newer
/// build waits for its patch), shifting the tab bar each time.
pub fn pending(app: &Tern) -> Option<&Release> {
	match &app.desktop.update.status {
		Some(Status::Checking | Status::Downloading { .. } | Status::Preparing { .. }) => {
			app.desktop.update.ready.as_ref()
		},
		status => status.as_ref().and_then(Status::pending),
	}
}

/// Brings the chrome in step: the pills and the menu bar with the pending
/// release, the updater with the Update automatically setting, and the
/// open Updates section with the status.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("update_sync").entered();
	let auto = app.session.settings.auto_update;
	if app.desktop.update.auto != auto
		&& let Some(updater) = &app.desktop.update.updater
	{
		updater.set_auto(auto);
		app.desktop.update.auto = auto;
	}
	let html = app.ui.root();
	let show = pending(app).is_some() && !super::account::is_shown(app);
	if show != app.ui.has_class(html, "tn-update") {
		app.ui.toggle_class(html, "tn-update", show);
		let pills = app.desktop.update.pills.clone();
		arrive(&mut app.ui, &pills, show, &mut app.desktop.update.arrival);
	}
	let shown = (applies(app), pending(app).map(Release::label));
	if app.desktop.update.shown != shown {
		let title = shown.1.as_ref().map_or_default(|l| {
			stencil_i18n::tr!(
				"core.update_view.tern_l_is_ready_restart_to_update",
				l = stencil_i18n::Arg::display(&l)
			)
		});
		for &pill in &app.desktop.update.pills {
			app.ui.set_attr(pill, "title", title.clone());
		}
		app.desktop.update.shown = shown;
		app.bar.set_bar(super::window::menu_bar(app));
	}
	sync_rows(app);
}

/// Plays the chrome `pills`' arrival as they show (`shows`).
///
/// `.arrive` stays for [`ARRIVE_MS`] (the field's run and the label's
/// reveal), then goes so the label is plain text again and the field
/// rests. Hiding them drops it at once. `timer` is the owner's slot for
/// the end, so a pill shown again soon after gets its whole arrival.
pub fn arrive(ui: &mut Ui<Tern>, pills: &[NodeId], shows: bool, timer: &mut Option<TimerId>) {
	if let Some(end) = timer.take() {
		ui.cancel_timer(end);
	}
	for &pill in pills {
		ui.toggle_class(pill, "arrive", shows);
	}
	if !shows {
		return;
	}
	let pills = pills.to_vec();
	*timer = Some(ui.after(ARRIVE_MS, move |app: &mut Tern| {
		for &pill in &pills {
			if app.ui.contains(pill) {
				app.ui.remove_class(pill, "arrive");
			}
		}
	}));
}

/// Where the update stands, for the status line (and the Version widget's
/// card): a tone class, an icon and the words.
pub fn describe(app: &Tern) -> (&'static str, Icon, String) {
	match &app.desktop.update.status {
		None if app.desktop.update.updater.is_none() => {
			("", Icon::Info, stencil_i18n::tr!("core.update_view.off_in_headless_runs").into_owned())
		},
		None | Some(Status::Idle { checked: 0 }) => {
			("", Icon::Clock, stencil_i18n::tr!("core.update_view.not_checked_yet").into_owned())
		},
		Some(Status::Idle { checked }) => (
			"ok",
			Icon::Check,
			stencil_i18n::tr!(
				"core.update_view.up_to_date_checked_value1",
				value1 = stencil_i18n::Arg::display(
					&(stencil_time::ago(
						i64::try_from(crate::account::now().saturating_sub(*checked)).unwrap_or(i64::MAX),
						0,
						stencil_time::Format::PROSE,
					))
				)
			),
		),
		Some(Status::Checking) => {
			("", Icon::Fetch, stencil_i18n::tr!("core.update_view.checking_for_updates").into_owned())
		},
		Some(Status::Waiting) => (
			"",
			Icon::Clock,
			stencil_i18n::tr!("core.update_view.an_update_is_on_its_way_downloading_in_a")
				.into_owned(),
		),
		Some(Status::Downloading { release, received, total }) => {
			let words = if let Some(percent) = received.saturating_mul(100).checked_div(*total) {
				stencil_i18n::tr!(
					"core.update_view.downloading_value1_value2",
					value1 = stencil_i18n::Arg::display(&(release.label())),
					value2 = stencil_i18n::Arg::display(&(percent.min(100)))
				)
			} else {
				stencil_i18n::tr!(
					"core.update_view.downloading_value1",
					value1 = stencil_i18n::Arg::display(&(release.label()))
				)
			};
			("", Icon::Download, words)
		},
		Some(Status::Preparing { release, done, total }) => {
			let words = if let Some(percent) = done.saturating_mul(100).checked_div(*total) {
				stencil_i18n::tr!(
					"core.update_view.preparing_value1_value2",
					value1 = stencil_i18n::Arg::display(&(release.label())),
					value2 = stencil_i18n::Arg::display(&(percent.min(100)))
				)
			} else {
				stencil_i18n::tr!(
					"core.update_view.preparing_value1",
					value1 = stencil_i18n::Arg::display(&(release.label()))
				)
			};
			("", Icon::Download, words)
		},
		Some(Status::Ready(release) | Status::Installed(release)) => (
			"ok",
			Icon::Download,
			stencil_i18n::tr!(
				"core.update_view.value1_is_ready_restart_to_update",
				value1 = stencil_i18n::Arg::display(&(release.label()))
			),
		),
		Some(Status::Failed(message)) => ("warn", Icon::Warn, message.clone()),
		Some(Status::Unsupported(message)) => ("", Icon::Info, message.clone()),
	}
}

/// Preferences › General › Updates: the status line, this build with the
/// Check or Restart button, and Update automatically.
pub fn section(app: &mut Tern) {
	let sec = prefs_section(app, &stencil_i18n::tr!("core.update_view.updates"));
	let ui = &mut app.ui;
	let line = ui!(ui, sec => <div class="pf-status tn-up-line"/>).root;
	let ctl = actions(
		app,
		sec,
		&stencil_i18n::tr!(
			"core.update_view.tern_value1",
			value1 = stencil_i18n::Arg::display(&(crate::this_build()))
		),
		&stencil_i18n::tr!("core.update_view.new_builds_come_from_build_stencil_so_restart_to"),
	);
	let ui = &mut app.ui;
	let button =
		ui!(ui, ctl => <button class="btn sm" on:click={|app: &mut Tern, _| press(app)}/>).root;
	switch(
		app,
		sec,
		&stencil_i18n::tr!("core.update_view.update_automatically"),
		"Check every hour, download new builds in the background and install them when you quit. \
		 Off, Tern checks only when you choose Check for updates, and a downloaded build installs \
		 only when you choose Restart to update.",
		|s| s.auto_update,
		|s, v| s.auto_update = v,
	);
	app.desktop.update.rows = Some(Rows { line, button, shown: None });
	sync_rows(app);
}

/// The Updates section's button: Restart to Update while a build is
/// pending, else Check for Updates.
fn press(app: &mut Tern) {
	if pending(app).is_some() {
		restart(app);
	} else {
		check(app);
		sync(app);
	}
}

/// Shows where the update stands in the open Updates section.
fn sync_rows(app: &mut Tern) {
	let Some((line, button)) = app.desktop.update.rows.as_ref().map(|r| (r.line, r.button)) else {
		return;
	};
	if !app.ui.contains(line) || !app.ui.contains(button) {
		app.desktop.update.rows = None;
		return;
	}
	let (tone, icon, words) = describe(app);
	let restart = pending(app).is_some();
	let key = (words.clone(), restart);
	if app
		.desktop
		.update
		.rows
		.as_ref()
		.and_then(|r| r.shown.as_ref())
		== Some(&key)
	{
		return;
	}
	let ui = &mut app.ui;
	ui.clear_children(line);
	ui.toggle_class(line, "ok", tone == "ok");
	ui.toggle_class(line, "warn", tone == "warn");
	Component::<Tern>::mount(icon, ui, line);
	ui!(ui, line => <span class="tn-up-say">{words}</span>);
	// A download or its preparation shows its progress as a meter; while the
	// updater works, the button itself is the busy indicator.
	// The busy label names the operation under way.
	let (progress, busy) = match &app.desktop.update.status {
		Some(Status::Downloading { received: done, total, .. }) => {
			#[expect(clippy::cast_precision_loss, reason = "a progress fraction")]
			let fraction = (*total > 0).then_some(*done as f64 / *total as f64);
			(fraction, Some(stencil_i18n::tr!("core.update_view.downloading")))
		},
		Some(Status::Preparing { done, total, .. }) => {
			#[expect(clippy::cast_precision_loss, reason = "a progress fraction")]
			let fraction = (*total > 0).then_some(*done as f64 / *total as f64);
			(fraction, Some(stencil_i18n::tr!("core.update_view.preparing")))
		},
		Some(Status::Checking) => (None, Some(stencil_i18n::tr!("core.update_view.checking"))),
		_ => (None, None),
	};
	if let Some(fraction) = progress {
		let _ = Component::<Tern>::mount(
			stencil_kit::Meter::new(&stencil_i18n::tr!("core.update_view.download"), fraction),
			ui,
			line,
		);
	}
	let is_busy = busy.is_some() && !restart;
	let (icon, label) = if restart {
		(Icon::Download, stencil_i18n::tr!("core.update_view.restart_to_update"))
	} else if let Some(label) = busy {
		(Icon::Fetch, label)
	} else {
		(Icon::Fetch, stencil_i18n::tr!("core.update_view.check_for_updates"))
	};
	ui.clear_children(button);
	ui.toggle_class(button, "busy", is_busy);
	ui.toggle_class(button, "tint", restart);
	ui.set_attr(button, "disabled", is_busy);
	Component::<Tern>::mount(icon, ui, button);
	ui.append_text(button, &label);
	app.desktop.update.rows = Some(Rows { line, button, shown: Some(key) });
}

/// The update for `state`.
pub fn state(app: &Tern) -> Value {
	let v = &app.desktop.update;
	let (name, release, received, total, message) = match &v.status {
		None if v.updater.is_none() => ("off", None, None, None, None),
		None => ("idle", None, None, None, None),
		Some(Status::Idle { .. }) => ("idle", None, None, None, None),
		Some(Status::Checking) => ("checking", None, None, None, None),
		Some(Status::Waiting) => ("waiting", None, None, None, None),
		Some(Status::Downloading { release, received, total }) => {
			("downloading", Some(release), Some(*received), Some(*total), None)
		},
		Some(Status::Preparing { release, done, total }) => {
			("preparing", Some(release), Some(*done), Some(*total), None)
		},
		Some(Status::Ready(release)) => ("ready", Some(release), None, None, None),
		Some(Status::Installed(release)) => ("installed", Some(release), None, None, None),
		Some(Status::Failed(message)) => ("failed", None, None, None, Some(message)),
		Some(Status::Unsupported(message)) => ("unsupported", None, None, None, Some(message)),
	};
	json!({
		"status": name,
		"release": release.map(Release::label),
		"received": received,
		"total": total,
		"message": message,
		"asked": v.asked,
		"announced": v.announced,
	})
}

/// The `update` world command: puts a status in place as if the updater
/// reported it (with a fixed release), without the network.
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
pub enum Script {
	/// Shows the auto update up to date, checked just now.
	#[op("update idle")]
	Idle,
	/// Shows the auto update checking.
	#[op("update checking")]
	Checking,
	/// Shows the auto update downloading, this far along.
	#[op("update downloading {percent}")]
	Downloading(Percent),
	/// Shows the downloaded update being made ready, this far along.
	#[op("update preparing {percent}")]
	Preparing(Percent),
	/// Shows a newer build waiting for its patch from the build service.
	#[op("update waiting")]
	Waiting,
	/// Shows the auto update downloaded; the toast announces it.
	#[op("update ready")]
	Ready,
	/// Shows the auto update installed by another window.
	#[op("update installed")]
	Installed,
	/// Shows the auto update failed with the message.
	#[op("update failed {message}")]
	Failed(String),
	/// Shows the auto update unsupported, saying why.
	#[op("update unsupported {message}")]
	Unsupported(String),
}

/// How far a scripted download is: a whole percent, 0 to 100.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Percent(u8);

impl FromStr for Percent {
	type Err = &'static str;

	fn from_str(s: &str) -> Result<Self, Self::Err> {
		s.parse::<u8>()
			.ok()
			.filter(|&p| p <= 100)
			.map(Self)
			.ok_or("a percent is 0 to 100")
	}
}

impl fmt::Display for Percent {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}", self.0)
	}
}

impl Arg for Percent {}

/// The fake release scenarios update to, and its size (bytes).
fn sample() -> (Release, u64) {
	let release = Release {
		id:         String::from("20260930-120000-abcdef0"),
		version:    String::from("0.2.0"),
		commit:     String::from("abcdef0123456789"),
		created_at: String::from("2026-09-30T12:00:00Z"),
	};
	(release, 48_000_000)
}

impl Script {
	/// Puts the status in place and settles.
	///
	/// # Errors
	/// None: every status applies.
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		let (release, size) = sample();
		let status = match self {
			Self::Idle => Status::Idle { checked: crate::account::now() },
			Self::Checking => Status::Checking,
			Self::Downloading(Percent(percent)) => {
				Status::Downloading { release, received: size / 100 * u64::from(*percent), total: size }
			},
			Self::Preparing(Percent(percent)) => {
				Status::Preparing { release, done: size / 100 * u64::from(*percent), total: size }
			},
			Self::Waiting => Status::Waiting,
			Self::Ready => Status::Ready(release),
			Self::Installed => Status::Installed(release),
			Self::Failed(message) => Status::Failed(message.clone()),
			Self::Unsupported(message) => Status::Unsupported(message.clone()),
		};
		apply(app, status);
		app.render();
		Ok(Settle::After(450.0))
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{session::Session, settings::Settings};

	/// A ready build stays pending, its pill in place, while the updater
	/// checks or downloads a newer one, and goes once a check settles with
	/// none.
	#[test]
	fn a_check_keeps_the_ready_build_pending() {
		let mut app = Tern::new(Session::new(Settings::default(), std::env::temp_dir(), true));
		let (release, size) = sample();
		apply(&mut app, Status::Ready(release.clone()));
		assert_eq!(pending(&app), Some(&release));
		apply(&mut app, Status::Checking);
		assert_eq!(pending(&app), Some(&release), "checking");
		apply(&mut app, Status::Downloading {
			release:  release.clone(),
			received: 0,
			total:    size,
		});
		assert_eq!(pending(&app), Some(&release), "downloading a newer build");
		apply(&mut app, Status::Preparing { release: release.clone(), done: 0, total: size });
		assert_eq!(pending(&app), Some(&release), "preparing a newer build");
		apply(&mut app, Status::Idle { checked: 0 });
		assert_eq!(pending(&app), None, "settled with none");
		apply(&mut app, Status::Checking);
		assert_eq!(pending(&app), None, "nothing was ready");
	}
}
