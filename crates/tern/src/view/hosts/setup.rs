//! Setting a machine up over SSH from Add remote host ([`super`]): a host
//! picked from `~/.ssh/config`, or one a plain connect could not reach or
//! log in to, is set up by [`Setup`] (`tern remote setup`) on its worker
//! thread while the dialog shows its five steps — Log in, Check the host,
//! Install Tern, Start the service, Connect — each pending, active (with
//! the engine's latest note under it), done or failed. Once done the host
//! is added already pinned (no trust prompt) under the name the user
//! typed, and the dialog follows it to Connected like any other. A
//! failure offers Retry and, when ssh wanted a password or a confirmation
//! the window cannot give, Open in terminal: a tab on this machine running
//! `tern remote setup` where ssh can ask.

use stencil_i18n::tr;
use stencil_kit::Kbd;
use stencil_tern_icons::Icon;
use stencil_ui::{NodeId, ui};

use super::{Tern, address, cancel_dialog, show_error, sync_dialog};
use crate::{
	daemon::remote::{HostSpec, Setup, SetupDone, SetupEvent, SetupOptions, SetupStep},
	session::hosts::HostState,
};

/// The steps in order, with what the dialog calls them.
fn steps() -> [(SetupStep, std::borrow::Cow<'static, str>); 5] {
	[
		(SetupStep::Login, tr!("blocks.hosts.log_in")),
		(SetupStep::Inspect, tr!("blocks.hosts.check_the_host")),
		(SetupStep::Install, tr!("blocks.hosts.install_tern")),
		(SetupStep::Service, tr!("blocks.hosts.start_the_service")),
		(SetupStep::Route, tr!("blocks.hosts.connect")),
	]
}

/// What the setup step shows.
#[derive(Clone, Debug, PartialEq, Eq)]
struct View {
	/// What ssh was given (`spark`, `me@box`).
	destination: String,
	/// The step running, or the one that failed.
	step:        SetupStep,
	/// The engine's latest note on it.
	note:        String,
	/// Why it failed, and whether ssh needs a terminal to ask in.
	failed:      Option<(String, bool)>,
	/// Set up and added: the window is connecting to it.
	done:        bool,
}

/// A setup the dialog follows.
struct Run {
	/// The engine (`None`: staged by a scenario, which feeds its events).
	setup: Option<Setup>,
	/// What it shows.
	view:  View,
}

/// The dialog's setup step: its nodes, and the setup it follows.
#[derive(Default)]
pub(super) struct Panel {
	/// The step (`.tn-hd-step`); `[hidden]` unless a setup runs.
	root:     NodeId,
	/// Its heading.
	title:    NodeId,
	/// The steps' rows, in [`steps()`] order.
	rows:     Vec<NodeId>,
	/// Their note lines.
	notes:    Vec<NodeId>,
	/// The error line.
	error:    NodeId,
	/// Cancel.
	cancel:   NodeId,
	/// Open in terminal.
	terminal: NodeId,
	/// Retry.
	retry:    NodeId,
	/// The phone sheet's foot holding them (hidden with the step).
	foot:     Option<NodeId>,
	/// The phone sheet's line under the error saying what Open in terminal
	/// runs where, while ssh needs one.
	how:      Option<NodeId>,
	/// The setup followed.
	run:      Option<Run>,
	/// What the step last showed.
	shown:    Option<View>,
}

/// Mounts the hidden setup step into dialog card `card`; on the phone its
/// buttons go to the sheet's foot `foot` as pills.
pub(super) fn mount(app: &mut Tern, card: NodeId, foot: Option<NodeId>) {
	let ui = &mut app.ui;
	let r = ui!(ui, card =>
		<div class="tn-hd-step" hidden>
			<div class="tn-hd-head">
				<span class="tn-hd-ic" aria-hidden="true"><i:terminal/></span>
				<div>
					<div ref=title class="tn-hd-t"/>
					<div class="tn-hd-s">{tr!("blocks.hosts.tern_logs_in_with_ssh_installs_itself_there_for")}</div>
				</div>
			</div>
			<ol ref=list class="tn-hd-steps" aria-label={tr!("blocks.hosts.setup_steps")}/>
			<div ref=error class="tn-hd-err" role="alert" hidden/>
		</div>
	);
	let how = foot.map(|_| ui!(ui, r.root => <div class="tn-hs-note tn-hd-how" hidden/>).root);
	let (cancel, terminal, retry, foot) = if let Some(foot) = foot {
		let f = ui!(ui, foot =>
			<div class="tn-hs-foot" hidden>
				<button ref=cancel class="tn-hs-pill tp-press" on:click={|app: &mut Tern, _| back(app)}>{tr!("blocks.hosts.back")}</button>
				<button ref=terminal class="tn-hs-pill tp-press" hidden on:click={|app: &mut Tern, _| open_terminal(app)}><i:terminal/>{tr!("blocks.hosts.open_in_terminal")}</button>
				<button ref=retry class="ps-primary tp-press" hidden on:click={|app: &mut Tern, _| retry(app)}><i:refresh/>{tr!("blocks.hosts.retry")}</button>
			</div>
		);
		(f.cancel, f.terminal, f.retry, Some(f.root))
	} else {
		let f = ui!(ui, r.root =>
			<div class="tn-hd-foot">
				<span class="grow"/>
				<button ref=cancel class="btn sm quiet" on:click={|app: &mut Tern, _| back(app)}>{tr!("blocks.hosts.cancel")}<Kbd key="esc"/></button>
				<button ref=terminal class="btn sm" hidden title={tr!("blocks.hosts.run_tern_remote_setup_in_a_new_tab_where")} on:click={|app: &mut Tern, _| open_terminal(app)}>{tr!("blocks.hosts.open_in_terminal")}<Kbd key="↵"/></button>
				<button ref=retry class="btn sm tn-hd-retry" hidden on:click={|app: &mut Tern, _| retry(app)}>{tr!("blocks.hosts.retry")}<Kbd key="↵"/></button>
			</div>
		);
		(f.cancel, f.terminal, f.retry, None)
	};
	let (mut rows, mut notes) = (Vec::new(), Vec::new());
	for (_, label) in steps() {
		let row = ui!(ui, r.list =>
			<li class="tn-hd-stp">
				<span class="mk" aria-hidden="true"><i:check class="ok"/><i:x class="no"/></span>
				<div class="tx">
					<span class="lb">{label}</span>
					<span ref=note class="nt"/>
				</div>
			</li>
		);
		rows.push(row.root);
		notes.push(row.note);
	}
	app.hosts.dialog.setup = Panel {
		root: r.root,
		title: r.title,
		rows,
		notes,
		error: r.error,
		cancel,
		terminal,
		retry,
		foot,
		how,
		run: None,
		shown: None,
	};
}

/// Whether a setup shows in the dialog.
pub(super) const fn showing(app: &Tern) -> bool {
	app.hosts.dialog.setup.run.is_some()
}

/// What ssh is given for Tern address `address`: its user and host, without
/// Tern's UDP port (ssh has its own, from `~/.ssh/config`).
fn destination(address: &str) -> String {
	match address.parse::<HostSpec>() {
		Ok(spec) => match spec.user {
			Some(user) => format!("{user}@{}", spec.host),
			None => spec.host,
		},
		Err(_) => address.to_owned(),
	}
}

/// Set up: sets up the host typed in the dialog over SSH. A host the
/// dialog waited on that failed is dropped first (setting up adds it
/// again, pinned).
pub(super) fn start_typed(app: &mut Tern) {
	let typed = address(app);
	if typed.is_empty() {
		show_error(app, &tr!("blocks.hosts.type_a_host_name_or_pick_one_below"));
		return;
	}
	if let Some(id) = app.hosts.dialog.pending.take()
		&& app
			.session
			.host(id)
			.is_some_and(|h| h.link.state != HostState::Connected)
	{
		app.session.disconnect_host(id);
	}
	start(app, &destination(&typed));
}

/// Starts setting `destination` up and shows its steps. Signed out of
/// Stencil, the engine has no build to install: only a host that already
/// runs Tern can be set up.
fn start(app: &mut Tern, destination: &str) {
	cancel(app);
	let access = super::account::access(app).filter(|_| super::account::signed_in(app));
	let wake = app.source_wake(crate::view::woken::Source::Hosts);
	let started = crate::daemon::remote::known_hosts_path()
		.ok_or_else(|| tr!("blocks.hosts.tern_has_no_config_directory_to_pin_the_host").into_owned())
		.and_then(|known_hosts| {
			let options = SetupOptions { access, interactive: false, known_hosts };
			Setup::start(destination, options, wake).map_err(|e| e.to_string())
		});
	let (setup, failed) = match started {
		Ok(setup) => (Some(setup), None),
		Err(error) => {
			tracing::warn!(error = %error, "cannot start host setup");
			(None, Some((error, false)))
		},
	};
	app.hosts.dialog.setup.run = Some(Run {
		setup,
		view: View {
			destination: destination.to_owned(),
			step: SetupStep::Login,
			note: String::new(),
			failed,
			done: false,
		},
	});
	app.render();
}

/// Shows a setup of `destination` with no engine behind it (automation:
/// scenarios feed its events with [`apply`]).
pub(super) fn stage(app: &mut Tern, destination: &str) {
	cancel(app);
	app.hosts.dialog.setup.run = Some(Run {
		setup: None,
		view:  View {
			destination: destination.to_owned(),
			step:        SetupStep::Login,
			note:        String::new(),
			failed:      None,
			done:        false,
		},
	});
	sync_dialog(app);
}

/// Takes the running setup's news (called on wakes).
pub(super) fn poll(app: &mut Tern) {
	let events = app
		.hosts
		.dialog
		.setup
		.run
		.as_ref()
		.and_then(|r| r.setup.as_ref())
		.map_or_default(Setup::poll);
	if !events.is_empty() {
		apply(app, events);
	}
}

/// Applies setup `events` in order: steps and notes move the list on, a
/// failure stops it, and once done the host is added and connected.
pub(super) fn apply(app: &mut Tern, events: Vec<SetupEvent>) {
	for event in events {
		let Some(run) = app.hosts.dialog.setup.run.as_mut() else {
			return;
		};
		let view = &mut run.view;
		match event {
			SetupEvent::Step(step) => {
				view.step = step;
				view.note.clear();
			},
			SetupEvent::Note(note) => view.note = note,
			SetupEvent::Failed { step, error, needs_terminal } => {
				view.step = step;
				view.failed = Some((error, needs_terminal));
				run.setup = None;
			},
			SetupEvent::Done(SetupDone { spec, name }) => {
				run.setup = None;
				view.step = SetupStep::Route;
				view.note =
					tr!("blocks.hosts.connecting_to_name", name = stencil_i18n::Arg::display(&name));
				match app.session.add_set_up_host(&spec, &name) {
					Ok(id) => {
						view.done = true;
						app.hosts.dialog.pending = Some(id);
					},
					Err(error) => view.failed = Some((error, false)),
				}
			},
		}
	}
	app.render();
}

/// Kills the running setup, if any; the dialog stops following it.
pub(super) fn cancel(app: &mut Tern) {
	if let Some(run) = app.hosts.dialog.setup.run.take()
		&& let Some(setup) = run.setup
	{
		setup.cancel();
	}
}

/// Cancel (Esc) on the setup step: a running setup stops and the dialog
/// goes back to the address; a host already set up keeps connecting in
/// the background and the dialog closes.
pub(super) fn back(app: &mut Tern) {
	let done = app
		.hosts
		.dialog
		.setup
		.run
		.as_ref()
		.is_some_and(|r| r.view.done && r.view.failed.is_none());
	if done {
		app.hosts.dialog.pending = None;
		cancel_dialog(app);
		return;
	}
	cancel(app);
	app.render();
	let host = app.hosts.dialog.host;
	app.ui.focus(host);
}

/// Retry: sets the same destination up again, or connects again to the
/// host it already set up.
pub(super) fn retry(app: &mut Tern) {
	let Some(view) = app.hosts.dialog.setup.run.as_ref().map(|r| r.view.clone()) else {
		return;
	};
	if view.done
		&& let Some(id) = app.hosts.dialog.pending
	{
		if let Some(run) = app.hosts.dialog.setup.run.as_mut() {
			run.view.failed = None;
			run.view.note = tr!("blocks.hosts.connecting").into_owned();
		}
		app.session.retry_host(id);
		app.render();
		return;
	}
	start(app, &view.destination);
}

/// Open in terminal: a new tab on this machine runs `tern remote setup`
/// for the destination, where ssh can ask for a password; the dialog
/// closes.
fn open_terminal(app: &mut Tern) {
	let Some(destination) = app
		.hosts
		.dialog
		.setup
		.run
		.as_ref()
		.map(|r| r.view.destination.clone())
	else {
		return;
	};
	let exe = std::env::current_exe()
		.map_or_else(|_| String::from("tern"), |p| crate::browse::shell_quote(&p.to_string_lossy()));
	let command = format!("{exe} remote setup {}", crate::browse::shell_quote(&destination));
	cancel_dialog(app);
	app.session.open_here(command);
	app.render();
	super::super::stage::focus_grid(app);
}

/// The key ↵ presses on the setup step: Open in terminal or Retry once it
/// failed; nothing while it runs.
pub(super) fn enter(app: &mut Tern) {
	let failed = app
		.hosts
		.dialog
		.setup
		.run
		.as_ref()
		.and_then(|r| r.view.failed.clone());
	match failed {
		Some((_, true)) => open_terminal(app),
		Some((_, false)) => retry(app),
		None => {},
	}
}

/// Follows the host a finished setup added (its connection failing shows
/// as the Connect step failing) and shows the steps; `hidden`: another
/// step of the dialog shows instead.
pub(super) fn sync(app: &mut Tern, hidden: bool) {
	let pending = app.hosts.dialog.pending;
	let state = pending
		.and_then(|id| app.session.host(id))
		.map(|h| h.link.state.clone());
	if let Some(run) = app.hosts.dialog.setup.run.as_mut()
		&& run.view.done
	{
		match state {
			Some(HostState::Failed(error)) if run.view.failed.is_none() => {
				run.view.failed = Some((error, false));
			},
			Some(HostState::Connecting) if run.view.failed.is_some() => run.view.failed = None,
			_ => {},
		}
	}
	let panel = &app.hosts.dialog.setup;
	let view = panel.run.as_ref().filter(|_| !hidden).map(|r| &r.view);
	if panel.shown.as_ref() == view {
		return;
	}
	let view = view.cloned();
	let failed_before = panel.shown.as_ref().is_some_and(|v| v.failed.is_some());
	let ui = &mut app.ui;
	ui.set_attr(panel.root, "hidden", view.is_none());
	if let Some(foot) = panel.foot {
		ui.set_attr(foot, "hidden", view.is_none());
	}
	let Some(view) = view else {
		app.hosts.dialog.setup.shown = None;
		return;
	};
	let title = if view.failed.is_some() {
		tr!("blocks.hosts.could_not_set_up_host", host = &view.destination)
	} else {
		tr!("blocks.hosts.setting_up_host", host = &view.destination)
	};
	ui.set_text(panel.title, &title);
	let steps = steps();
	let at = steps
		.iter()
		.position(|(s, _)| *s == view.step)
		.unwrap_or_default();
	for (i, (_, label)) in steps.iter().enumerate() {
		let (row, note) = (panel.rows[i], panel.notes[i]);
		let state = match i.cmp(&at) {
			std::cmp::Ordering::Less => "done",
			std::cmp::Ordering::Equal if view.failed.is_some() => "fail",
			std::cmp::Ordering::Equal => "act",
			std::cmp::Ordering::Greater => "pend",
		};
		for class in ["done", "fail", "act", "pend"] {
			ui.toggle_class(row, class, class == state);
		}
		let said = match state {
			"done" => tr!("blocks.hosts.done"),
			"fail" => tr!("blocks.hosts.failed"),
			"act" => tr!("blocks.hosts.in_progress"),
			_ => tr!("blocks.hosts.to_do"),
		};
		ui.set_attr(row, "aria-label", tr!("blocks.hosts.label_said", label = label, said = &said));
		ui.set_attr(row, "aria-current", if state == "act" { "step" } else { "false" });
		let text = if state == "act" {
			view.note.as_str()
		} else {
			""
		};
		ui.set_text(note, text);
		ui.set_attr(note, "hidden", text.is_empty());
	}
	let (error, terminal, retry) = (panel.error, panel.terminal, panel.retry);
	let needs_terminal = view.failed.as_ref().is_some_and(|(_, t)| *t);
	ui.set_attr(error, "hidden", view.failed.is_none());
	ui.set_text(error, view.failed.as_ref().map_or_default(|(e, _)| e.as_str()));
	ui.set_attr(terminal, "hidden", !needs_terminal);
	ui.set_attr(retry, "hidden", view.failed.is_none());
	let phone = panel.foot.is_some();
	if phone {
		// The sheet's foot: Back while it runs; Retry the white pill once it
		// failed, Open in terminal beside it when ssh needs one, and under the
		// error what that runs where.
		ui.set_attr(panel.cancel, "hidden", view.failed.is_some());
		if let Some(how) = panel.how {
			ui.set_attr(how, "hidden", !needs_terminal);
			ui.set_text(
				how,
				&format!(
					"Open in terminal runs tern remote setup {} in a new tab on {}, where ssh can ask \
					 you.",
					view.destination,
					crate::session::hosts::THIS_MACHINE
				),
			);
		}
	} else {
		// One primary action: Open in terminal when ssh needs one to ask.
		ui.toggle_class(retry, "quiet", needs_terminal);
	}
	if phone && view.failed.is_some() && !failed_before {
		crate::view::touch::haptic(app, crate::view::touch::Haptic::Error);
	}
	let focus = match &view.failed {
		Some(_) if needs_terminal => Some(terminal),
		Some(_) => Some(retry),
		None => None,
	};
	let first = app.hosts.dialog.setup.shown.is_none();
	let cancel = app.hosts.dialog.setup.cancel;
	app.hosts.dialog.setup.shown = Some(view);
	if let Some(focus) = focus {
		app.ui.focus(focus);
	} else if first {
		// The address fields hide: focus stays in the dialog.
		app.ui.focus(cancel);
	}
}

/// The setup's state for automation.
pub(super) fn state(app: &Tern) -> serde_json::Value {
	let Some(run) = &app.hosts.dialog.setup.run else {
		return serde_json::Value::Null;
	};
	let v = &run.view;
	serde_json::json!({
		"destination": v.destination,
		"step": format!("{:?}", v.step),
		"note": v.note,
		"failed": v.failed.as_ref().map(|(e, _)| e),
		"needs_terminal": v.failed.as_ref().is_some_and(|(_, t)| *t),
		"done": v.done,
	})
}
