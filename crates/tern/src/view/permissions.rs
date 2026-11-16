//! macOS permissions: a guide to what Tern and Tern Daemon may do in
//! macOS's Privacy & Security, for the programs Tern runs.
//!
//! Programs in Tern's panes run under the session daemon, which on macOS is
//! a background app of its own, Tern Daemon (`Tern.app/Contents/Helpers/
//! Tern Daemon.app`, [`crate::daemon::AGENT`]): macOS keeps its answers apart
//! from Tern's. The guide ([`open`]: the palette's Set up macOS permissions,
//! Settings › General › System, and once per Mac by itself, [`offer`]) shows
//! both apps as tiles that drag into a list of System Settings, and a row for
//! each permission tools in a terminal need ([`ROWS`]). Each row opens its
//! pane; Local Network's asks both apps again (macOS asks each app once), and
//! Developer Tools' shows its pane, which macOS hides until
//! `sudo spctl developer-mode enable-terminal` ran: in a new tab, the guide
//! coming back once it ends ([`tick`]).
//!
//! Where macOS tells (Full Disk Access), a row shows whether each app holds
//! it: Tern's answer is the window's ([`stencil_system::System::permission`]),
//! Tern Daemon's the daemon's own ([`Session::daemon_permissions`]), read
//! again every [`POLL_MS`] while the guide is open and as the window comes
//! back to the front ([`window_focus`]). Headless, the `permissions` world
//! command opens it with the script's answers for Tern Daemon ([`Script`]).
//!
//! [`Session::daemon_permissions`]: crate::session::Session::daemon_permissions

use std::{
	fs::{self, File},
	io,
	path::{Path, PathBuf},
};

use stencil_harness::{CommandError, Settle};
use stencil_kit::{Dialog, DialogHandle, DialogSize};
use stencil_platform::Permission;
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, DragData, DragOps, DropOp, Event, EventKind, NodeId, PointerButton, TimerId, Ui, ui,
};
use stencil_window::grammar::Grammar;

use super::Tern;
use crate::session::Launch;

/// How often the open guide reads the answers again (ms).
const POLL_MS: f64 = 1500.0;

/// The file in the state directory recording that the guide opened by
/// itself on this Mac ([`offer`]).
const OFFERED: &str = "permissions-offered";

/// A permission the guide walks through.
struct Row {
	/// Which.
	permission: Permission,
	/// Its pane's name in Privacy & Security.
	title:      &'static str,
	/// What programs in Tern get from it.
	why:        &'static str,
	/// How to grant it.
	how:        &'static str,
}

/// The guide's rows, in order.
const ROWS: [Row; 3] = [
	Row {
		permission: Permission::LocalNetwork,
		title:      "Local Network",
		why:        "Reach servers, printers and other devices on your network, such as a model \
		             server on another Mac.",
		how:        "Switch on Tern and Tern Daemon, or drag them in. Already on but still blocked? \
		             Switch them off and on again.",
	},
	Row {
		permission: Permission::FullDiskAccess,
		title:      "Full Disk Access",
		why:        "Read Mail, Messages, Safari and other apps' data, and Time Machine backups.",
		how:        "Drag both apps into the list, then switch them on.",
	},
	Row {
		permission: Permission::DeveloperTools,
		title:      "Developer Tools",
		why:        "Programs you build start at once, without macOS scanning each new binary first.",
		how:        "Drag both apps into the list. Not in Privacy & Security? Show the pane first.",
	},
];

/// An app macOS keeps answers for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Who {
	/// Tern: its windows, and what they run themselves (browser blocks).
	Tern,
	/// Tern Daemon: the session daemon, and every program in a pane.
	Daemon,
}

impl Who {
	/// Both, in the order the guide shows them.
	const BOTH: [Self; 2] = [Self::Tern, Self::Daemon];

	/// Its name in System Settings.
	const fn name(self) -> &'static str {
		match self {
			Self::Tern => "Tern",
			Self::Daemon => "Tern Daemon",
		}
	}

	/// Its tile.
	const fn icon(self) -> Icon {
		match self {
			Self::Tern => Icon::TileShell,
			Self::Daemon => Icon::TileExec,
		}
	}

	/// Its bundle: Tern's own, or the helper inside it; `None` outside a
	/// bundle (a development build, headless).
	fn bundle(self) -> Option<PathBuf> {
		let tern = crate::firstrun::bundle_of(&std::env::current_exe().ok()?)?;
		let path = match self {
			Self::Tern => tern,
			Self::Daemon => {
				tern.join(stencil_platform::helper_bundle(stencil_platform::app_identity()))
			},
		};
		path.is_dir().then_some(path)
	}
}

/// Each row's answers, Tern's then Tern Daemon's (`None`: macOS doesn't
/// say).
type Answers = [[Option<bool>; 2]; ROWS.len()];

/// The guide's state and nodes.
#[derive(Default)]
pub struct View {
	/// The open dialog.
	dialog:   Option<DialogHandle>,
	/// Each row's status slot.
	slots:    Vec<NodeId>,
	/// What the slots show.
	shown:    Option<Answers>,
	/// Tern Daemon's answers, the daemon's or the script's.
	daemon:   Vec<(Permission, Option<bool>)>,
	/// A script gave Tern Daemon's answers: the daemon is never asked.
	scripted: bool,
	/// The next read of the answers while the guide is open.
	poll:     Option<TimerId>,
	/// The tab running `spctl`: the guide comes back once it ends.
	spctl:    Option<u64>,
	/// This window decided whether the guide opens by itself ([`offer`]).
	offered:  bool,
}

/// Opens the guide, reading Tern Daemon's answers; a no-op while it is open.
pub fn open(app: &mut Tern) {
	if is_open(app) {
		return;
	}
	refresh(app, &[]);
	let scope = app.ui.body();
	let dialog = Dialog::new("macOS permissions")
		.subtitle("Programs in Tern run under Tern Daemon, so macOS asks about both apps.")
		.icon(Icon::Shield)
		.size(DialogSize::Md)
		.cancel("Done")
		.on_close(closed)
		.open(&mut app.ui, scope);
	app.ui.add_class(dialog.card, "tn-perm-card");
	app.permissions.slots = build(&mut app.ui, dialog.body);
	app.permissions.dialog = Some(dialog);
	app.permissions.shown = None;
	show(app);
	// No row's action comes first: focus starts on Done, as on a default
	// button.
	if let Some(done) = app.ui.children(dialog.foot).last().copied() {
		app.ui.focus(done);
	}
	arm(app);
	app.render();
}

/// Whether the guide is open.
fn is_open(app: &Tern) -> bool {
	app.permissions.dialog.is_some_and(|d| d.is_open(&app.ui))
}

/// Closes the guide.
fn close(app: &mut Tern) {
	if let Some(dialog) = app.permissions.dialog {
		dialog.close(&mut app.ui);
	}
	closed(app);
}

/// The guide closed: its timer and nodes go.
fn closed(app: &mut Tern) {
	let view = &mut app.permissions;
	view.dialog = None;
	view.slots.clear();
	view.shown = None;
	if let Some(timer) = view.poll.take() {
		app.ui.cancel_timer(timer);
	}
}

/// Fills the dialog's `body`: the app tiles, then the rows. Returns each
/// row's status slot.
fn build(ui: &mut Ui<Tern>, body: NodeId) -> Vec<NodeId> {
	let r = ui!(ui, body =>
		<div class="tn-perm">
			<div ref=apps class="tn-perm-apps">
				<p class="tn-perm-drag">"Drag into a list in System Settings"</p>
			</div>
			<div ref=rows class="tn-perm-rows"/>
		</div>
	);
	let hint = ui.children(r.apps).first().copied();
	for who in Who::BOTH {
		let tile = tile(ui, r.apps, who, who.bundle());
		ui.insert_before(r.apps, tile, hint);
	}
	ROWS.iter().map(|row| row_view(ui, r.rows, row)).collect()
}

/// App `who`'s tile in `parent`, which drags its bundle at `path` out of the
/// window. Returns it.
fn tile(ui: &mut Ui<Tern>, parent: NodeId, who: Who, path: Option<PathBuf>) -> NodeId {
	let title = if path.is_some() {
		format!("Drag {} into a list in System Settings", who.name())
	} else {
		format!("{} drags from Tern's app bundle only", who.name())
	};
	let r = ui!(ui, parent =>
		<div class="tn-perm-app" title={title} aria-label={who.name()}>
			<span ref=icon class="tn-perm-ic" aria-hidden="true"/>
			<span class="tn-perm-name">{who.name()}</span>
		</div>
	);
	Component::<Tern>::mount(who.icon(), ui, r.icon);
	if let Some(path) = path {
		ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
			drag(app, &path, ev);
		});
	} else {
		ui.add_class(r.root, "off");
	}
	r.root
}

/// Drags the bundle at `path` out of the window from a primary press: what
/// System Settings' lists take. It may be copied or linked, never moved
/// out of Tern's bundle.
fn drag(app: &mut Tern, path: &Path, ev: &Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	let data = DragData {
		files: vec![path.to_path_buf()],
		urls: stencil_os::path::file_url(path).into_iter().collect(),
		..DragData::default()
	};
	app.ui
		.start_drag(data, None, DragOps::COPY.with(DropOp::Link));
}

/// Row `row` in `parent`. Returns its status slot.
fn row_view(ui: &mut Ui<Tern>, parent: NodeId, row: &Row) -> NodeId {
	let permission = row.permission;
	let r = ui!(ui, parent =>
		<section class="tn-perm-row" aria-label={row.title}>
			<div class="tn-perm-text">
				<div class="tn-perm-head">
					<h3 class="tn-perm-t">{row.title}</h3>
					<span ref=status class="tn-perm-st"/>
				</div>
				<p class="tn-perm-why">{row.why}</p>
				<p class="tn-perm-how">{row.how}</p>
			</div>
			<div ref=acts class="tn-perm-acts"/>
		</section>
	);
	match permission {
		Permission::LocalNetwork => {
			ui!(ui, r.acts =>
				<button class="btn sm quiet" title="Have macOS ask Tern and Tern Daemon again"
					on:click={|app: &mut Tern, _| ask_again(app)}>"Ask again"</button>
			);
		},
		Permission::DeveloperTools => {
			ui!(ui, r.acts =>
				<button class="btn sm quiet"
					title="Runs sudo spctl developer-mode enable-terminal in a new tab, then opens the pane"
					on:click={|app: &mut Tern, _| show_developer_tools(app)}>"Show pane…"</button>
			);
		},
		_ => {},
	}
	let title = format!("Open Privacy & Security › {}", row.title);
	ui!(ui, r.acts =>
		<button class="btn sm" title={title}
			on:click={move |app: &mut Tern, _| open_pane(app, permission)}>"Open"</button>
	);
	r.status
}

/// Brings the status slots to the answers now; rows whose answers macOS
/// doesn't give show none.
fn show(app: &mut Tern) {
	if !is_open(app) {
		return;
	}
	let now = answers(app);
	if app.permissions.shown == Some(now) {
		return;
	}
	for ((row, slot), granted) in ROWS.iter().zip(app.permissions.slots.clone()).zip(now) {
		app.ui.clear_children(slot);
		for (who, granted) in Who::BOTH.into_iter().zip(granted) {
			let Some(on) = granted else {
				continue;
			};
			let title = if on {
				format!("{} has {}", who.name(), row.title)
			} else {
				format!("{} doesn't have {} yet", who.name(), row.title)
			};
			let ui = &mut app.ui;
			let chip = ui!(ui, slot =>
				<span class="tn-perm-chip" title={title}>
					<span class="tn-perm-dot" aria-hidden="true"/>{who.name()}
				</span>
			)
			.root;
			ui.add_class(chip, if on { "on" } else { "off" });
		}
	}
	app.permissions.shown = Some(now);
}

/// Each row's answers: Tern's from the window, Tern Daemon's from the
/// daemon (or the script).
fn answers(app: &Tern) -> Answers {
	ROWS.each_ref().map(|row| {
		let daemon = app
			.permissions
			.daemon
			.iter()
			.find(|(p, _)| *p == row.permission)
			.and_then(|(_, granted)| *granted);
		[app.system.permission(row.permission), daemon]
	})
}

/// Reads Tern Daemon's answers again, having it ask for `ask` first;
/// scripted answers stay.
fn refresh(app: &mut Tern, ask: &[Permission]) {
	if app.permissions.scripted {
		return;
	}
	app.permissions.daemon = app.session.daemon_permissions(ask).unwrap_or_default();
}

/// Reads the answers again in [`POLL_MS`] while the guide is open, unless a
/// script gave them (headless windows never poll).
fn arm(app: &mut Tern) {
	if app.permissions.scripted || app.permissions.poll.is_some() {
		return;
	}
	let timer = app.ui.after(POLL_MS, |app: &mut Tern| {
		app.permissions.poll = None;
		if !is_open(app) {
			return;
		}
		refresh(app, &[]);
		show(app);
		arm(app);
	});
	app.permissions.poll = Some(timer);
}

/// The window came back to the front, perhaps from System Settings: the
/// open guide reads the answers again (the window's own were read already).
pub fn window_focus(app: &mut Tern) {
	if is_open(app) {
		refresh(app, &[]);
		show(app);
	}
}

/// Has macOS ask Tern and Tern Daemon for Local Network access again. It
/// asks each app once: one that answered already gets no question.
fn ask_again(app: &mut Tern) {
	app.system.request_permission(Permission::LocalNetwork);
	refresh(app, &[Permission::LocalNetwork]);
	stencil_kit::toast(
		&mut app.ui,
		"Asked macOS for Local Network access",
		"It asks each app once: no question means you answered before, so switch them on in Local \
		 Network",
	);
}

/// Opens `permission`'s pane of System Settings.
fn open_pane(app: &mut Tern, permission: Permission) {
	app.system.open_permission_settings(permission);
}

/// Shows Developer Tools in Privacy & Security: closes the guide and runs
/// `sudo spctl developer-mode enable-terminal` in a new tab, which opens the
/// pane once it succeeds; the guide comes back when the tab's command ends
/// ([`tick`]).
fn show_developer_tools(app: &mut Tern) {
	let mut command = String::from("sudo spctl developer-mode enable-terminal");
	if let Some(url) = Permission::DeveloperTools.settings_url() {
		command.push_str(" && open '");
		command.push_str(url);
		command.push('\'');
	}
	close(app);
	app.permissions.spctl = app
		.session
		.new_tab_with(Launch { command: Some(command), ..Launch::default() });
	app.render();
}

/// Each frame: brings the guide back once the `spctl` tab's command ended,
/// and offers it once per Mac ([`offer`]).
pub fn tick(app: &mut Tern) {
	if let Some(pane) = app.permissions.spctl
		&& app.session.pane(pane).is_none_or(|p| p.exited.is_some())
	{
		app.permissions.spctl = None;
		open(app);
	}
	offer(app);
}

/// Opens the guide by itself, once per Mac: in a packaged desktop window,
/// once this machine's daemon settled and no sign-in card shows (one that
/// opens after covers it).
fn offer(app: &mut Tern) {
	if app.permissions.offered
		|| app.session.files.headless
		|| crate::commit().is_none()
		|| !app.session.local_settled()
		|| super::account::is_shown(app)
	{
		return;
	}
	app.permissions.offered = true;
	if first_offer() {
		open(app);
	}
}

/// Records that the guide opened by itself ([`OFFERED`] in the state
/// directory): whether this is the first time. Concurrent windows agree on
/// one; a state directory Tern can't write counts as offered, so the guide
/// never opens by itself at every launch.
fn first_offer() -> bool {
	let Some(dir) = crate::daemon::state_dir() else {
		return false;
	};
	let path = dir.join(OFFERED);
	match fs::create_dir_all(&dir).and_then(|()| File::create_new(&path)) {
		Ok(_) => true,
		Err(e) if e.kind() == io::ErrorKind::AlreadyExists => false,
		Err(e) => {
			tracing::warn!(path = %path.display(), error = %e, "cannot record the permissions guide");
			false
		},
	}
}

/// What macOS says of a permission, as a script gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
pub enum Answer {
	/// Granted.
	#[op("on")]
	On,
	/// Not granted.
	#[op("off")]
	Off,
	/// macOS doesn't say.
	#[op("unknown")]
	Unknown,
}

/// The `permissions` world command: the macOS permissions guide, with
/// Tern Daemon's answers given (headless windows have no Tern Daemon).
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
pub enum Script {
	/// Opens the macOS permissions guide; Tern Daemon's answers are the
	/// script's (none given: macOS doesn't say).
	#[op("permissions")]
	Open,
	/// Gives Tern Daemon's answer for the permission (`full-disk-access`,
	/// `local-network`, `developer-tools`, …) to the guide.
	#[op("permissions daemon {permission} {answer}")]
	Daemon {
		/// The permission's name.
		permission: String,
		/// Its answer.
		answer:     Answer,
	},
}

impl Script {
	/// Puts the guide in the state and settles.
	///
	/// # Errors
	/// [`CommandError::Failed`] for a permission name Tern doesn't know.
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		app.permissions.scripted = true;
		match self {
			Self::Open => open(app),
			Self::Daemon { permission, answer } => {
				let permission = Permission::from_name(permission).ok_or_else(|| {
					CommandError::Failed(format!("permissions: no permission `{permission}`"))
				})?;
				let granted = match answer {
					Answer::On => Some(true),
					Answer::Off => Some(false),
					Answer::Unknown => None,
				};
				let daemon = &mut app.permissions.daemon;
				daemon.retain(|(p, _)| *p != permission);
				daemon.push((permission, granted));
				show(app);
			},
		}
		app.render();
		Ok(Settle::After(300.0))
	}
}
