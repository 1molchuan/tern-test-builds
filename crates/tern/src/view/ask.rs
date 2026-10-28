//! Requests that need a yes, confirmed in native message boxes.
//!
//! A clipboard write under [`Settings::clipboard_write`] Ask, an OSC 8
//! hyperlink under [`Settings::hyperlinks`] Ask, a paste [`crate::paste`]
//! holds back, quitting processes from a task-manager block
//! ([`super::procs`]), closing or quitting what [`super::guard`] asks about,
//! restarting a tab's programs under new resource limits ([`limit`]),
//! releasing a cloud machine or stopping a send to cloud ([`super::cloud`]),
//! a discovery's sign-ins and machine ([`discover_sign_ins`],
//! [`discard_discovery`]), and erasing browser blocks' website data
//! ([`clear_web_data`], [`delete_profile`]).
//! Answers come back through [`dialog`].
//!
//! [`Settings::clipboard_write`]: crate::settings::Settings::clipboard_write
//! [`Settings::hyperlinks`]: crate::settings::Settings::hyperlinks

use stencil_term::ClipboardTarget;
use stencil_ui::WebProfile;
use stencil_window::{DialogId, DialogResult, MessageBox, MessageKind};

use super::{Tern, guard};
use crate::{
	limits::Limits,
	paste::{self, Paste, Target},
	session::{
		Pane,
		hosts::{self, HostId},
	},
	settings::Permission,
};

/// Characters of copied text a confirmation shows.
const PREVIEW: usize = 300;

/// The questions waiting for an answer.
#[derive(Default)]
pub struct Asks {
	/// Each open message box and what it asks.
	open: Vec<(DialogId, Ask)>,
}

/// What a message box asks.
enum Ask {
	/// Pane `pane`'s program would put `text` on the clipboard or the
	/// primary selection (`target`).
	Copy {
		/// The pane.
		pane:   u64,
		/// Where the text goes.
		target: ClipboardTarget,
		/// The text.
		text:   String,
	},
	/// A hyperlink to `url` opens with `open` (button 0) or copies (1).
	Link {
		/// The link.
		url:  String,
		/// Opens it.
		open: Box<dyn FnOnce(&mut Tern)>,
	},
	/// A paste into pane `pane`: button `i` pastes `choices[i]`, with
	/// `flavors`.
	Paste {
		/// The pane.
		pane:    u64,
		/// What each button but Cancel pastes.
		choices: Vec<String>,
		/// The clipboard's other flavors ([`Tern::paste_into`]).
		flavors: Vec<(String, Vec<u8>)>,
	},
	/// Ending processes (id, name): button 0 quits them (button 1 force
	/// quits them where the box offers both).
	Quit {
		/// The machine they run on.
		host:    HostId,
		/// The processes.
		targets: Vec<(u32, String)>,
		/// Button 0 force quits (the box asked about forcing).
		force:   bool,
	},
	/// Closing `target`: button 0 closes it.
	Close(guard::Target),
	/// Giving tab `tab` limits `limits`, which restarts its programs:
	/// button 0 does.
	Limit {
		/// The tab.
		tab:    u64,
		/// Its new limits.
		limits: Limits,
	},
	/// Quitting Tern: button 0 quits.
	QuitTern,
	/// Erasing the website data `profile` names: button 0 erases it.
	ClearWebData(WebProfile),
	/// Deleting the website data profile the user made named this, with
	/// its data: button 0 deletes it.
	DeleteProfile(String),
	/// Disconnecting from cloud host `host` discards machine `machine`:
	/// button 0 discards it.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	Discard {
		/// The host.
		host:    HostId,
		/// The machine's id at cloud.stencil.so.
		machine: String,
	},
	/// Stopping the running send to cloud: button 0 stops it.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	StopCloud,
	/// Sending tab `tab` stops its programs here: button 0 sends it.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	SendPrograms {
		/// The tab.
		tab: u64,
	},
	/// Returning the cloud tab: discard (0), keep paused (1), cancel (2).
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	BringBack { tab: u64 },
	/// The cloud job's omp panes are mid-turn.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	CloudBusy,
	/// A discovery of checkout `root`'s environment needs the model
	/// sign-ins: button 0 sends them this time and starts it.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	DiscoverSignIns {
		/// The checkout.
		root: std::path::PathBuf,
		/// The discovery fixes a failed build.
		fix:  bool,
	},
	/// The sheet saved a discovery's draft: button 0 discards its machine
	/// `sandbox`, button 1 keeps it.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	DiscardDiscovery {
		/// The machine's sandbox.
		sandbox: String,
	},
}

/// Asks about the clipboard writes programs made under Ask
/// ([`crate::session::Session::copy_asks`]). A pane with a question open
/// has its later writes dropped, so what is confirmed is what was shown.
pub fn sync(app: &mut Tern) {
	for (pane, target, text) in std::mem::take(&mut app.session.copy_asks) {
		let asking = app
			.asks
			.open
			.iter()
			.any(|(_, ask)| matches!(ask, Ask::Copy { pane: p, .. } if *p == pane));
		if asking {
			continue;
		}
		let name = app.session.pane(pane).map_or_default(Pane::label);
		let what = match target {
			ClipboardTarget::Clipboard => "clipboard",
			ClipboardTarget::PrimarySelection => "primary selection",
		};
		let id = app.system.message_box(MessageBox {
			kind:     MessageKind::Warning,
			title:    Some(String::from("Allow copy?")),
			message:  format!("{name} wants to replace the {what}."),
			detail:   Some(preview(&text)),
			buttons:  vec![String::from("Copy"), String::from("Don't Copy")],
			default:  1,
			cancel:   Some(1),
			checkbox: None,
		});
		app.asks.open.push((id, Ask::Copy { pane, target, text }));
	}
}

/// Opens the OSC 8 hyperlink `url` with `open` as
/// [`Settings::hyperlinks`](crate::settings::Settings::hyperlinks) says:
/// at once, after confirming its URL (which can copy it instead), or never.
pub fn hyperlink(app: &mut Tern, url: &str, open: impl FnOnce(&mut Tern) + 'static) {
	match app.session.settings.hyperlinks {
		Permission::Allow => open(app),
		Permission::Deny => {},
		Permission::Ask => {
			let id = app.system.message_box(MessageBox {
				kind:     MessageKind::Question,
				title:    Some(String::from("Hyperlink activated")),
				message:  String::from("Open this link?"),
				detail:   Some(paste::replace_controls(url)),
				buttons:  vec![String::from("Open"), String::from("Copy Link"), String::from("Cancel")],
				default:  0,
				cancel:   Some(2),
				checkbox: None,
			});
			app.asks
				.open
				.push((id, Ask::Link { url: url.to_owned(), open: Box::new(open) }));
		},
	}
}

/// Pastes the clipboard's `text` (and its other `flavors`,
/// [`Tern::paste_into`]) into pane `pane` through
/// [`Settings::paste`](crate::settings::Settings::paste), confirming what
/// [`paste::prepare`] holds back.
pub fn paste(app: &mut Tern, pane: u64, text: &str, flavors: Vec<(String, Vec<u8>)>) {
	let Some(screen) = app
		.session
		.pane(pane)
		.and_then(|p| p.term.as_ref())
		.map(|t| t.screen())
	else {
		return;
	};
	let target = Target { at_prompt: screen.at_prompt(), bracketed: screen.bracketed_paste() };
	let (message, detail, buttons, choices) =
		match paste::prepare(text, &app.session.settings.paste, target) {
			Paste::Ready(text) => {
				app.paste_into(pane, &text, flavors);
				return;
			},
			Paste::Dangerous { text, sanitized } => (
				"The text to paste holds control codes or line breaks.",
				"A program that does not expect them can run them as commands.",
				vec!["Sanitize and Paste", "Paste Anyway", "Cancel"],
				vec![sanitized, text],
			),
			Paste::Large(text) => (
				"The text to paste is very large.",
				"Pasting this much into a shell can be slow.",
				vec!["Paste", "Cancel"],
				vec![text],
			),
		};
	let cancel = choices.len();
	let id = app.system.message_box(MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(String::from("Allow paste?")),
		message:  message.to_owned(),
		detail:   Some(detail.to_owned()),
		buttons:  buttons.into_iter().map(String::from).collect(),
		default:  0,
		cancel:   Some(cancel),
		checkbox: None,
	});
	app.asks
		.open
		.push((id, Ask::Paste { pane, choices, flavors }));
}

/// Asks whether to quit `targets` (id, name) on host `host`, or with
/// `force` to force quit them: Quit (SIGTERM), Force Quit (SIGKILL) or
/// Cancel; a force question offers only Force Quit and Cancel.
pub fn quit(app: &mut Tern, host: HostId, targets: Vec<(u32, String)>, force: bool) {
	let verb = if force { "Force quit" } else { "Quit" };
	// A remote host's processes are named with it: the same id here is
	// another process.
	let on = app
		.session
		.host(host)
		.filter(|h| !h.is_local())
		.map_or_default(|h| format!(" on {}", h.name));
	let message = match targets.as_slice() {
		[(pid, name)] => format!("{verb} “{name}” ({pid}){on}?"),
		many => format!("{verb} {} processes{on}?", many.len()),
	};
	let own = hosts::on_this_machine(host).then(std::process::id);
	let detail = if targets.iter().any(|(pid, _)| Some(*pid) == own) {
		"This is Tern itself: this window closes."
	} else if force {
		"They end at once, without saving anything."
	} else {
		"They are asked to quit and may save first. Force Quit ends them at once, without saving."
	};
	let buttons = if force {
		vec![String::from("Force Quit"), String::from("Cancel")]
	} else {
		vec![String::from("Quit"), String::from("Force Quit"), String::from("Cancel")]
	};
	let cancel = buttons.len() - 1;
	let id = app.system.message_box(MessageBox {
		kind: MessageKind::Warning,
		title: Some(String::from(if force { "Force quit?" } else { "Quit?" })),
		message,
		detail: Some(detail.to_owned()),
		buttons,
		default: 0,
		cancel: Some(cancel),
		checkbox: None,
	});
	app.asks.open.push((id, Ask::Quit { host, targets, force }));
}

/// Asks whether to close `target`, whose `running` programs (labels) would
/// end: Close or Cancel.
pub fn close(app: &mut Tern, target: guard::Target, running: &[String]) {
	let what = match target {
		guard::Target::Pane(_) => "block",
		guard::Target::Tab(_) => "tab",
		guard::Target::Space(_) => "session",
		guard::Target::Window => "window",
	};
	let message = match running {
		[] => format!("Close this {what}?"),
		[one] => format!("Close this {what}? “{one}” is running."),
		many => format!("Close this {what}? {} programs are running.", many.len()),
	};
	// Closing the last window quits the app, which keeps its programs; any
	// other window ends them ([`super::windows::close`]).
	let detail = if target == guard::Target::Window && !super::windows::close_ends_sessions(app) {
		"Its programs keep running in the background; reopening Tern brings them back."
	} else if running.is_empty() {
		"Its shells end."
	} else {
		"They end at once, without saving anything."
	};
	let id = app.system.message_box(MessageBox {
		kind: MessageKind::Warning,
		title: Some(format!("Close {what}?")),
		message,
		detail: Some(detail.to_owned()),
		buttons: vec![String::from("Close"), String::from("Cancel")],
		default: 0,
		cancel: Some(1),
		checkbox: None,
	});
	app.asks.open.push((id, Ask::Close(target)));
}

/// Asks whether to give tab `tab` resource limits `limits`, which restarts
/// its `running` programs (labels, at least one): Restart or Cancel.
pub fn limit(app: &mut Tern, tab: u64, limits: Limits, running: &[String]) {
	let goal = if limits.is_none() {
		"remove the limits"
	} else {
		"apply the limits"
	};
	let (message, ends) = match running {
		[one] => (format!("Restart “{one}” to {goal}?"), "It ends"),
		many => (format!("Restart {} programs to {goal}?", many.len()), "They end"),
	};
	let list = if running.len() > 1 {
		format!("{}\n\n", running.join("\n"))
	} else {
		String::new()
	};
	let id = app.system.message_box(MessageBox {
		kind: MessageKind::Warning,
		title: Some(String::from("Restart programs?")),
		message,
		detail: Some(format!(
			"{list}{ends} at once, without saving anything, and the tab's blocks start again."
		)),
		buttons: vec![String::from("Restart"), String::from("Cancel")],
		default: 0,
		cancel: Some(1),
		checkbox: None,
	});
	app.asks.open.push((id, Ask::Limit { tab, limits }));
}

/// Asks whether to quit Tern while the window's `running` programs (labels)
/// are busy ([`guard::quit`]): Quit or Cancel. Programs on this machine
/// keep running in its daemon, unless it runs them itself.
pub fn quit_tern(app: &mut Tern, running: &[String]) {
	let message = match running {
		[] => String::from("Quit Tern?"),
		[one] => format!("Quit Tern? “{one}” is running."),
		many => format!("Quit Tern? {} programs are running.", many.len()),
	};
	let detail = if app.session.attached() {
		"Programs keep running in the background; reopening Tern brings them back."
	} else {
		"Programs on this machine end at once, without saving anything."
	};
	let id = app.system.message_box(MessageBox {
		kind: MessageKind::Warning,
		title: Some(String::from("Quit Tern?")),
		message,
		detail: Some(detail.to_owned()),
		buttons: vec![String::from("Quit"), String::from("Cancel")],
		default: 0,
		cancel: Some(1),
		checkbox: None,
	});
	app.asks.open.push((id, Ask::QuitTern));
}

/// Asks whether to disconnect from cloud host `host`, which discards
/// machine `machine` (called `name`): Discard or Cancel.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn discard(app: &mut Tern, host: HostId, machine: String, name: &str) {
	let id = app.system.message_box(MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(String::from("Discard machine?")),
		message:  format!(
			"Disconnecting discards {name}: the machine and everything on it that isn't pushed is \
			 deleted."
		),
		detail:   None,
		buttons:  vec![String::from("Discard machine"), String::from("Cancel")],
		default:  1,
		cancel:   Some(1),
		checkbox: None,
	});
	app.asks.open.push((id, Ask::Discard { host, machine }));
}

/// Asks whether to stop sending to cloud `name`: Stop or Keep Going.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn stop_cloud(app: &mut Tern, name: &str) {
	let id = app.system.message_box(MessageBox {
		kind:     MessageKind::Question,
		title:    Some(String::from("Stop sending to cloud?")),
		message:  format!("Stop sending to cloud {name}? Its cloud machine is discarded."),
		detail:   None,
		buttons:  vec![String::from("Stop"), String::from("Keep Going")],
		default:  1,
		cancel:   Some(1),
		checkbox: None,
	});
	app.asks.open.push((id, Ask::StopCloud));
}

/// Asks whether to send tab `tab`, whose `programs` stop here and start
/// fresh on the machine: Send or Cancel.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn send_programs(app: &mut Tern, tab: u64, programs: &[String]) {
	let id = app.system.message_box(MessageBox {
		kind:     MessageKind::Question,
		title:    Some(String::from("Send to cloud?")),
		message:  String::from("These stop here and start fresh on the machine:"),
		detail:   Some(programs.join("\n")),
		buttons:  vec![String::from("Send"), String::from("Cancel")],
		default:  0,
		cancel:   Some(1),
		checkbox: None,
	});
	app.asks.open.push((id, Ask::SendPrograms { tab }));
}

/// Asks once how to retain the machine after its tab comes home.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn bring_back(app: &mut Tern, tab: u64, name: &str) {
	let id = app.system.message_box(MessageBox {
		kind:     MessageKind::Question,
		title:    Some(String::from("Bring back from cloud")),
		message:  format!("Bring {name} back?"),
		detail:   None,
		buttons:  vec![
			String::from("Bring back and discard the machine"),
			String::from("Bring back and keep it paused"),
			String::from("Cancel"),
		],
		default:  0,
		cancel:   Some(2),
		checkbox: None,
	});
	app.asks.open.push((id, Ask::BringBack { tab }));
}

/// Asks whether to send now while `count` omp sessions are mid-turn, or
/// wait until they finish: Send Now or Wait.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn cloud_busy(app: &mut Tern, count: usize) {
	let message = if count == 1 {
		String::from("omp is still working. Send now or wait until it finishes?")
	} else {
		format!("{count} omp sessions are still working. Send now or wait until they finish?")
	};
	let id = app.system.message_box(MessageBox {
		kind: MessageKind::Question,
		title: Some(String::from("Send to cloud")),
		message,
		detail: Some(String::from("Sending now ends the turn where it is.")),
		buttons: vec![String::from("Send Now"), String::from("Wait")],
		default: 1,
		cancel: Some(1),
		checkbox: None,
	});
	app.asks.open.push((id, Ask::CloudBusy));
}

/// Asks whether to send the model sign-ins to the machine that discovers
/// checkout `root`'s environment (`fix`: its last build failed), since they
/// don't go by default: Send sign-ins or Cancel.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn discover_sign_ins(app: &mut Tern, root: std::path::PathBuf, fix: bool) {
	let id = app.system.message_box(MessageBox {
		kind:     MessageKind::Question,
		title:    Some(String::from("Set up cloud environment")),
		message:  String::from(
			"Discovery runs omp on the machine, so it needs your model sign-ins there. Send them \
			 this time?",
		),
		detail:   None,
		buttons:  vec![String::from("Send sign-ins"), String::from("Cancel")],
		default:  0,
		cancel:   Some(1),
		checkbox: None,
	});
	app.asks.open.push((id, Ask::DiscoverSignIns { root, fix }));
}

/// Asks whether to discard discovery machine `sandbox` (called `name`)
/// now that its draft is saved: Discard or Keep.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn discard_discovery(app: &mut Tern, sandbox: String, name: &str) {
	let id = app.system.message_box(MessageBox {
		kind:     MessageKind::Question,
		title:    Some(String::from("Discard the discovery machine?")),
		message:  format!(
			"The environment is saved and builds on its own. Discard {name}'s discovery machine and \
			 everything on it that isn't pushed?"
		),
		detail:   None,
		buttons:  vec![String::from("Discard"), String::from("Keep")],
		default:  0,
		cancel:   Some(1),
		checkbox: None,
	});
	app.asks.open.push((id, Ask::DiscardDiscovery { sandbox }));
}

/// Asks whether to erase the cookies, storage and caches of the website
/// data store `profile` names (`label`, as the profile chip calls it):
/// Clear or Cancel.
pub fn clear_web_data(app: &mut Tern, profile: WebProfile, label: &str) {
	let id = app.system.message_box(MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(String::from("Clear website data?")),
		message:  format!("Clear the cookies, storage and caches of “{label}”?"),
		detail:   Some(String::from(
			"Sites using it sign you out and forget their settings. Pages using it reload.",
		)),
		buttons:  vec![String::from("Clear"), String::from("Cancel")],
		default:  0,
		cancel:   Some(1),
		checkbox: None,
	});
	app.asks.open.push((id, Ask::ClearWebData(profile)));
}

/// Asks whether to delete the website data profile the user made named
/// `name`, with its data ([`super::webdata::delete_profile`]): Delete or
/// Cancel.
pub fn delete_profile(app: &mut Tern, name: &str) {
	let id = app.system.message_box(MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(String::from("Delete profile?")),
		message:  format!("Delete the profile “{name}” and its cookies, storage and caches?"),
		detail:   Some(String::from(
			"Browser blocks using it keep it until you pick another; it starts empty.",
		)),
		buttons:  vec![String::from("Delete"), String::from("Cancel")],
		default:  0,
		cancel:   Some(1),
		checkbox: None,
	});
	app.asks
		.open
		.push((id, Ask::DeleteProfile(name.to_owned())));
}

/// A message box answered; whether it was one of these.
pub fn dialog(app: &mut Tern, id: DialogId, result: &DialogResult) -> bool {
	let Some(at) = app.asks.open.iter().position(|(d, _)| *d == id) else {
		return false;
	};
	let (_, ask) = app.asks.open.remove(at);
	// Nobody saw the question (Linux without a dialog tool): a paste held
	// back for it would vanish without a word.
	if matches!(result, DialogResult::Unshown) && matches!(ask, Ask::Paste { .. }) {
		stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Error,
			"Couldn't ask before pasting",
			"Install zenity or kdialog, or turn off Settings › Terminal › Confirm risky pastes.",
		);
		return true;
	}
	let DialogResult::Message { button, .. } = *result else {
		return true;
	};
	match ask {
		Ask::Copy { target: ClipboardTarget::Clipboard, text, .. } if button == 0 => {
			app.ui.input.copied = Some(text);
		},
		Ask::Copy { target: ClipboardTarget::PrimarySelection, text, .. } if button == 0 => {
			app.ui.input.primary = Some(text);
		},
		Ask::Link { open, .. } if button == 0 => open(app),
		Ask::Link { url, .. } if button == 1 => app.ui.input.copied = Some(url),
		Ask::Paste { pane, mut choices, flavors } if button < choices.len() => {
			app.paste_into(pane, &choices.swap_remove(button), flavors);
		},
		Ask::Quit { host, targets, force } => {
			let signal = match (force, button) {
				(false, 0) => stencil_platform::process::Signal::Terminate,
				(false, 1) | (true, 0) => stencil_platform::process::Signal::Kill,
				_ => return true,
			};
			super::procs::signal(app, host, targets, signal);
		},
		Ask::Close(target) if button == 0 => guard::perform(app, target),
		Ask::Limit { tab, limits } if button == 0 => app.session.limit_tab(tab, limits),
		Ask::QuitTern if button == 0 => app.quit = true,
		Ask::ClearWebData(profile) if button == 0 => app.ui.clear_web_data(&profile),
		Ask::DeleteProfile(name) if button == 0 => super::webdata::delete_profile(app, &name),
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		Ask::Discard { host, machine } if button == 0 => {
			super::cloud::discarded(app, host, &machine);
		},
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		Ask::StopCloud if button == 0 => super::cloud::stop(app),
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		Ask::SendPrograms { tab } if button == 0 => super::cloud::send(app, tab),
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		Ask::BringBack { tab } if button < 2 => super::cloud::return_tab(app, tab, button == 0),
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		Ask::CloudBusy => super::cloud::busy_answered(app, button == 0),
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		Ask::DiscoverSignIns { root, fix } if button == 0 => {
			super::cloud::start_discovery(app, root, fix);
		},
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		Ask::DiscardDiscovery { sandbox } => {
			if button == 0 {
				super::cloud::discard_discovery(app, &sandbox);
			} else {
				super::cloud::keep_discovery(app);
			}
		},
		_ => return true,
	}
	app.render();
	true
}

/// The start of copied `text` as a confirmation shows it, its control codes
/// visible, and how long it is.
fn preview(text: &str) -> String {
	let count = text.chars().count();
	let shown = paste::replace_controls(&text.chars().take(PREVIEW).collect::<String>());
	if count > PREVIEW {
		format!("{shown}…\n\n{count} characters")
	} else {
		shown
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{
		session::{Running, Session},
		settings::{ConfirmClose, Settings},
		view::commands::Command,
	};

	/// A window under `policy` whose focused pane runs `sleep 300`.
	fn sleeping(policy: ConfirmClose) -> Tern {
		let settings =
			Settings { shell: String::from("/bin/sh"), confirm_close: policy, ..Default::default() };
		let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
		let pane = app.session.focus_id().expect("a pane");
		let pane = app.session.pane_mut(pane).expect("the pane");
		pane.running =
			Some(Running { line: String::from("sleep 300"), started: web_time::Instant::now() });
		assert!(pane.runs_program());
		app
	}

	/// ⌘Q (Quit Tern) asks as closing the last window does: with a command
	/// running and Running programs (the default) or Always, never with
	/// Never; Cancel keeps Tern open and the program running, Quit quits.
	#[test]
	fn quitting_asks_first_while_a_program_is_busy() {
		for (button, quits) in [(1, false), (0, true)] {
			let mut app = sleeping(ConfirmClose::RunningPrograms);
			Command::Quit.run(&mut app);
			assert!(!app.quit, "nothing quits before the answer");
			let [(id, Ask::QuitTern)] = app.asks.open.as_slice() else {
				panic!("one quit question is open");
			};
			let id = *id;
			assert!(dialog(&mut app, id, &DialogResult::Message { button, checked: false }));
			assert_eq!(app.quit, quits, "button {button}");
			assert!(app.asks.open.is_empty());
		}
		let mut never = sleeping(ConfirmClose::Never);
		Command::Quit.run(&mut never);
		assert!(never.quit && never.asks.open.is_empty(), "Never quits at once");
		// An idle shell quits at once unless the policy is Always.
		for (policy, asks) in [(ConfirmClose::RunningPrograms, false), (ConfirmClose::Always, true)] {
			let mut idle = sleeping(policy);
			let pane = idle.session.focus_id().expect("a pane");
			idle.session.pane_mut(pane).expect("the pane").running = None;
			Command::Quit.run(&mut idle);
			assert_eq!((idle.quit, idle.asks.open.len()), (!asks, usize::from(asks)), "{policy:?}");
		}
	}
}
