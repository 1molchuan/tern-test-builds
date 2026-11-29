//! macOS permissions: a guide to what Tern may do in macOS's Privacy &
//! Security, for the programs Tern runs.
//!
//! Programs in Tern's panes run under the session daemon, which runs as Tern
//! ([`crate::daemon::AGENT`]), so they hold Tern's permissions. The guide
//! ([`open`]: the palette's Set up macOS permissions, Settings › General ›
//! System, and once per Mac by itself, [`offer`]) shows Tern as a tile that
//! drags into a list of System Settings, and a row for each permission tools
//! in a terminal need ([`ROWS`]). Each row opens its pane; Local Network's
//! has macOS ask again (it asks once), and Developer Tools' shows its pane,
//! which macOS hides until `sudo spctl developer-mode enable-terminal` ran:
//! in a new tab, the guide coming back once it ends ([`tick`]).
//!
//! Where macOS tells (Full Disk Access), a row shows whether Tern holds it
//! ([`stencil_system::System::permission`]), read again as the window comes
//! back to the front, perhaps from System Settings ([`window_focus`]).
//! Headless, the `permissions` world command opens it ([`Script`]).

use std::{
	fs::{self, File},
	io,
	path::{Path, PathBuf},
};

use stencil_harness::Settle;
use stencil_i18n::tr;
use stencil_kit::{Dialog, DialogHandle, DialogSize};
use stencil_platform::Permission;
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, DragData, DragOps, DropOp, Event, EventKind, NodeId, PointerButton, Ui, ui,
};
use stencil_window::grammar::Grammar;

use super::Tern;
use crate::session::Launch;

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
		title:      "stage.permissions.local_network",
		why:        "stage.permissions.local_network_reason",
		how:        "stage.permissions.local_network_instruction",
	},
	Row {
		permission: Permission::FullDiskAccess,
		title:      "stage.permissions.full_disk_access",
		why:        "stage.permissions.full_disk_access_reason",
		how:        "stage.permissions.full_disk_access_instruction",
	},
	Row {
		permission: Permission::DeveloperTools,
		title:      "stage.permissions.developer_tools",
		why:        "stage.permissions.developer_tools_reason",
		how:        "stage.permissions.developer_tools_instruction",
	},
];

/// Whether Tern holds each row's permission (`None`: macOS doesn't say).
type Answers = [Option<bool>; ROWS.len()];

/// The guide's state and nodes.
#[derive(Default)]
pub struct View {
	/// The open dialog.
	dialog:  Option<DialogHandle>,
	/// Each row's status slot.
	slots:   Vec<NodeId>,
	/// What the slots show.
	shown:   Option<Answers>,
	/// The tab running `spctl`: the guide comes back once it ends.
	spctl:   Option<u64>,
	/// This window decided whether the guide opens by itself ([`offer`]).
	offered: bool,
}

/// Opens the guide; a no-op while it is open.
pub fn open(app: &mut Tern) {
	if is_open(app) {
		return;
	}
	let scope = app.ui.body();
	let dialog = Dialog::new(tr!("stage.permissions.macos_permissions"))
		.subtitle(tr!("stage.permissions.programs_you_run_in_tern_have_tern"))
		.icon(Icon::Shield)
		.size(DialogSize::Md)
		.cancel(tr!("stage.permissions.done"))
		.on_close(closed)
		.open(&mut app.ui, scope);
	app.ui.add_class(dialog.card, "tn-perm-card");
	app.desktop.permissions.slots = build(&mut app.ui, dialog.body);
	app.desktop.permissions.dialog = Some(dialog);
	app.desktop.permissions.shown = None;
	show(app);
	// No row's action comes first: focus starts on Done, as on a default
	// button.
	if let Some(done) = app.ui.children(dialog.foot).last().copied() {
		app.ui.focus(done);
	}
	app.render();
}

/// Whether the guide is open.
fn is_open(app: &Tern) -> bool {
	app.desktop
		.permissions
		.dialog
		.is_some_and(|d| d.is_open(&app.ui))
}

/// Closes the guide.
fn close(app: &mut Tern) {
	if let Some(dialog) = app.desktop.permissions.dialog {
		dialog.close(&mut app.ui);
	}
	closed(app);
}

/// The guide closed: its nodes go.
fn closed(app: &mut Tern) {
	let view = &mut app.desktop.permissions;
	view.dialog = None;
	view.slots.clear();
	view.shown = None;
}

/// Fills the dialog's `body`: Tern's tile, then the rows. Returns each
/// row's status slot.
fn build(ui: &mut Ui<Tern>, body: NodeId) -> Vec<NodeId> {
	let r = ui!(ui, body =>
		<div class="tn-perm">
			<div ref=apps class="tn-perm-apps">
				<p class="tn-perm-drag">{tr!("stage.permissions.drag_into_a_list_in_system_settings")}</p>
			</div>
			<div ref=rows class="tn-perm-rows"/>
		</div>
	);
	let hint = ui.children(r.apps).first().copied();
	let tile = tile(ui, r.apps, bundle());
	ui.insert_before(r.apps, tile, hint);
	ROWS.iter().map(|row| row_view(ui, r.rows, row)).collect()
}

/// Tern's bundle; `None` outside one (a development build, headless).
fn bundle() -> Option<PathBuf> {
	crate::firstrun::bundle_of(&std::env::current_exe().ok()?).filter(|path| path.is_dir())
}

/// Tern's tile in `parent`, which drags its bundle at `path` out of the
/// window. Returns it.
fn tile(ui: &mut Ui<Tern>, parent: NodeId, path: Option<PathBuf>) -> NodeId {
	let title = if path.is_some() {
		tr!("stage.permissions.drag_installed")
	} else {
		tr!("stage.permissions.drag_missing")
	};
	let r = ui!(ui, parent =>
		<div class="tn-perm-app" title={title} aria-label="Tern">
			<span ref=icon class="tn-perm-ic" aria-hidden="true"/>
			<span class="tn-perm-name">"Tern"</span>
		</div>
	);
	Component::<Tern>::mount(Icon::TileShell, ui, r.icon);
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
/// out of where it is installed.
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
		<section class="tn-perm-row" aria-label={tr!(row.title)}>
			<div class="tn-perm-text">
				<div class="tn-perm-head">
					<h3 class="tn-perm-t">{tr!(row.title)}</h3>
					<span ref=status class="tn-perm-st"/>
				</div>
				<p class="tn-perm-why">{tr!(row.why)}</p>
				<p class="tn-perm-how">{tr!(row.how)}</p>
			</div>
			<div ref=acts class="tn-perm-acts"/>
		</section>
	);
	match permission {
		Permission::LocalNetwork => {
			ui!(ui, r.acts =>
				<button class="btn sm quiet" title={tr!("stage.permissions.have_macos_ask_tern_again")}
					on:click={|app: &mut Tern, _| ask_again(app)}>{tr!("stage.permissions.ask_again")}</button>
			);
		},
		Permission::DeveloperTools => {
			ui!(ui, r.acts =>
				<button class="btn sm quiet"
					title={tr!("stage.permissions.runs_sudo_spctl_developer_mode_enable_terminal")}
					on:click={|app: &mut Tern, _| show_developer_tools(app)}>{tr!("stage.permissions.show_pane")}</button>
			);
		},
		_ => {},
	}
	let title = tr!("stage.permissions.open_settings_pane", permission = tr!(row.title));
	ui!(ui, r.acts =>
		<button class="btn sm" title={title}
			on:click={move |app: &mut Tern, _| open_pane(app, permission)}>{tr!("stage.permissions.open")}</button>
	);
	r.status
}

/// Brings the status slots to the answers now; rows whose answers macOS
/// doesn't give show none.
fn show(app: &mut Tern) {
	if !is_open(app) {
		return;
	}
	let now = ROWS
		.each_ref()
		.map(|row| app.system.permission(row.permission));
	if app.desktop.permissions.shown == Some(now) {
		return;
	}
	for ((row, slot), granted) in ROWS
		.iter()
		.zip(app.desktop.permissions.slots.clone())
		.zip(now)
	{
		app.ui.clear_children(slot);
		let Some(on) = granted else {
			continue;
		};
		let (label, title) = if on {
			(
				tr!("stage.permissions.granted"),
				tr!("stage.permissions.granted_detail", permission = tr!(row.title),),
			)
		} else {
			(
				tr!("stage.permissions.not_yet"),
				tr!("stage.permissions.not_granted_detail", permission = tr!(row.title),),
			)
		};
		let ui = &mut app.ui;
		let chip = ui!(ui, slot =>
			<span class="tn-perm-chip" title={title}>
				<span class="tn-perm-dot" aria-hidden="true"/>{label}
			</span>
		)
		.root;
		ui.add_class(chip, if on { "on" } else { "off" });
	}
	app.desktop.permissions.shown = Some(now);
}

/// The window came back to the front, perhaps from System Settings: the
/// open guide shows the answers the window read again.
pub fn window_focus(app: &mut Tern) {
	show(app);
}

/// Has macOS ask Tern for Local Network access again. It asks once: an app
/// that answered already gets no question.
fn ask_again(app: &mut Tern) {
	app.system.request_permission(Permission::LocalNetwork);
	stencil_kit::toast(
		&mut app.ui,
		&tr!("stage.permissions.asked_macos_for_local_network_access"),
		&tr!("stage.permissions.it_asks_once_no_question_means_you"),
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
	app.desktop.permissions.spctl = app
		.session
		.new_tab_with(Launch { command: Some(command), ..Launch::default() });
	app.render();
}

/// Each frame: brings the guide back once the `spctl` tab's command ended,
/// and offers it once per Mac ([`offer`]).
pub fn tick(app: &mut Tern) {
	if let Some(pane) = app.desktop.permissions.spctl
		&& app.session.pane(pane).is_none_or(|p| p.exited.is_some())
	{
		app.desktop.permissions.spctl = None;
		open(app);
	}
	offer(app);
}

/// Opens the guide by itself, once per Mac: in a packaged desktop window,
/// once this machine's daemon settled and no sign-in card shows (one that
/// opens after covers it).
fn offer(app: &mut Tern) {
	if app.desktop.permissions.offered
		|| app.session.files.headless
		|| crate::commit().is_none()
		|| !app.session.local_settled()
		|| super::account::is_shown(app)
	{
		return;
	}
	app.desktop.permissions.offered = true;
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

/// The `permissions` world command: the macOS permissions guide, with
/// Tern's answers as the script's `permission` commands give them.
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
pub enum Script {
	/// Opens the macOS permissions guide.
	#[op("permissions")]
	Open,
}

impl Script {
	/// Puts the guide in the state and settles.
	pub fn run(&self, app: &mut Tern) -> Settle<Tern> {
		match self {
			Self::Open => open(app),
		}
		app.render();
		Settle::After(300.0)
	}
}
