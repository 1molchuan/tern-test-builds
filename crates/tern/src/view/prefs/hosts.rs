//! Hosts: whether this machine's sessions may be shared
//! ([`crate::settings::Settings::share_sessions`]), this Mac and the remote
//! hosts whose sessions join the window (connection, who acts there, rename /
//! trust / retry / disconnect, and Update for one running an older Tern:
//! [`crate::view::hosts::update`]), saved hosts not connected now (rename /
//! connect), the host keys Tern pinned (trust on first use,
//! `daemon::remote::KnownHosts`), each forgettable, and Kick off to cloud's
//! preferences ([`crate::settings::cloud`]).

#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;

#[cfg(not(target_arch = "wasm32"))]
use stencil_kit::prefs::refresh;
use stencil_kit::prefs::{actions, section};
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
use stencil_kit::prefs::{segmented, switch, text};
#[cfg(not(target_arch = "wasm32"))]
use stencil_ui::Ui;
use stencil_ui::{NodeId, ui};

use super::Tern;
#[cfg(not(target_arch = "wasm32"))]
use crate::session::hosts::HostId;
use crate::{
	session::hosts::HostState,
	view::{commands::Command, hosts::set_dot},
};

/// What a host's row shows, read from the session.
struct Row {
	/// Its slot.
	#[cfg(not(target_arch = "wasm32"))]
	id:       HostId,
	/// Its name.
	name:     String,
	/// `user@host:port`, empty for this Mac.
	address:  String,
	/// Its connection.
	state:    HostState,
	/// Who acts there (the identity chain), once connected.
	identity: Option<String>,
	/// This Mac.
	local:    bool,
	/// What its Tern service is, once attached.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	service:  Option<crate::daemon::remote::Service>,
}

/// Builds the page.
pub fn build(app: &mut Tern) {
	// Only a desktop serves its sessions: a browser tab and iOS are clients.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	{
		let sec = section(app, "Sharing");
		switch(
			app,
			sec,
			"Share sessions",
			&format!(
				"Let tern remote serve --user and tern web serve offer the sessions on {} to other \
				 machines and browsers. Off, both refuse to start; connecting to other hosts works \
				 either way.",
				crate::session::hosts::THIS_MACHINE
			),
			|s| s.share_sessions,
			|s, v| s.share_sessions = v,
		);
	}
	let sec = section(app, "Connected");
	let ui = &mut app.ui;
	let list = ui!(ui, sec => <div class="pf-list tn-ph-list"/>).root;
	let rows: Vec<Row> = app
		.session
		.hosts()
		.iter()
		.map(|h| Row {
			#[cfg(not(target_arch = "wasm32"))]
			id: h.id,
			name: h.name.clone(),
			address: h.address().to_owned(),
			state: h.state.clone(),
			identity: h.identity.as_ref().map(ToString::to_string),
			local: h.is_local(),
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			service: h.service(),
		})
		.collect();
	for row in &rows {
		host(app, list, row);
	}
	#[cfg(not(target_arch = "wasm32"))]
	saved(app, list);
	let ctl = actions(
		app,
		sec,
		"Add a host",
		"Set it up with tern remote install --allow you (your key in its authorized_keys and a rule \
		 in its access.toml), then add it by hostname, IP[:port] or tailnet name over UDP 8376, or \
		 from anywhere by the endpoint id it prints: no inbound UDP needed.",
	);
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<button class="btn sm" title={Command::AddRemoteHost.title()}
			on:click={|app: &mut Tern, _| Command::AddRemoteHost.run(app)}><i:plus/>"Add remote host…"</button>
	);
	#[cfg(not(target_arch = "wasm32"))]
	known(app);
	// Kick off to cloud ships behind its flag (off by default).
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	if crate::kickoff::enabled() {
		cloud(app);
	}
}

/// One connected (or connecting) host's row.
fn host(app: &mut Tern, list: NodeId, row: &Row) {
	let Row { ref name, ref address, ref state, ref identity, local, .. } = *row;
	let where_ = if local {
		String::from(crate::session::hosts::THIS_MACHINE_LABEL)
	} else {
		address.clone()
	};
	let ui = &mut app.ui;
	let r = ui!(ui, list =>
		<div class="tn-ph">
			<span ref=dot/>
			<div class="tn-ph-who">
				<div class="t"><span class="nm">{name.clone()}</span><span class="mono dim">{where_}</span></div>
				<div ref=sub class="s"/>
			</div>
			<div ref=acts class="tn-ph-acts"/>
		</div>
	);
	set_dot(ui, r.dot, state);
	let line = match (state, identity) {
		(HostState::Connected, Some(chain)) => chain.clone(),
		(state, _) => state.describe(),
	};
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	let (line, upgrade) = {
		use crate::view::hosts::update;
		let upgrade = update::offered(app, row.id);
		match (update::status(app, row.id), &row.service) {
			(Some(status), _) => (update::describe(&status), upgrade),
			(None, Some(service)) if upgrade.is_some() => (
				format!("{line} · runs {}; this Mac runs {}", service.describe(), crate::VERSION),
				upgrade,
			),
			_ => (line, upgrade),
		}
	};
	let ui = &mut app.ui;
	ui.set_text(r.sub, &line);
	ui.set_attr(r.sub, "title", line);
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	if let Some(upgrade) = upgrade {
		let id = row.id;
		let title = match upgrade.command() {
			None => format!(
				"Install the newest Tern on {name}: its service starts again as it, your sessions \
				 there carry on"
			),
			Some(command) => format!("Run {command} on {name}, in a new tab there"),
		};
		ui!(ui, r.acts =>
			<button class="btn sm" title={title}
				on:click={move |app: &mut Tern, _| crate::view::hosts::update::start(app, id)}><i:download/>"Update"</button>
		);
	}
	// A browser tab has no remote hosts: its one host is the page's.
	#[cfg(not(target_arch = "wasm32"))]
	if !local {
		remote_actions(ui, r.acts, row.id, name, state);
	}
}

/// A remote host's Trust key / Retry and Disconnect buttons.
#[cfg(not(target_arch = "wasm32"))]
fn remote_actions(ui: &mut Ui<Tern>, acts: NodeId, id: HostId, name: &str, state: &HostState) {
	let (label, icon_title) =
		(format!("Disconnect {name}"), format!("Disconnect {name} and forget it"));
	match state {
		HostState::Verify(_) => {
			ui!(ui, acts =>
				<button class="btn sm" on:click={move |app: &mut Tern, _| { app.session.trust_host(id); app.render(); }}><i:key/>"Trust key"</button>
			);
		},
		HostState::Failed(_) => {
			ui!(ui, acts =>
				<button class="btn sm" on:click={move |app: &mut Tern, _| { app.session.retry_host(id); app.render(); }}><i:rewind/>"Retry"</button>
			);
		},
		_ => {},
	}
	let current = name.to_owned();
	ui!(ui, acts =>
		<button class="icon-btn" aria-label={format!("Rename {name}")} title={RENAME_TITLE}
			on:click={move |app: &mut Tern, ev| crate::view::menus::rename_host(app, ev.current, id, &current)}><i:pen/></button>
	);
	ui!(ui, acts =>
		<button class="icon-btn" aria-label={label} title={icon_title}
			on:click={move |app: &mut Tern, _| crate::view::hosts::disconnect(app, id)}><i:x/></button>
	);
}

/// The rename buttons' tooltip.
#[cfg(not(target_arch = "wasm32"))]
const RENAME_TITLE: &str = "Rename: only what Tern shows; no reconnect, the key stays trusted";

/// Hosts saved for relaunch but not in the window now (reconnecting at
/// launch is off, or they were never reached), each with Rename and Connect.
#[cfg(not(target_arch = "wasm32"))]
fn saved(app: &mut Tern, list: NodeId) {
	if app.session.is_ephemeral() {
		return;
	}
	let shown: Vec<String> = app
		.session
		.hosts()
		.iter()
		.map(|h| h.address().to_owned())
		.collect();
	for crate::daemon::remote::SavedHost { spec, name } in crate::daemon::remote::hosts() {
		let address = spec.to_string();
		let name = name.unwrap_or_else(|| spec.name());
		if shown.contains(&address) {
			continue;
		}
		let ui = &mut app.ui;
		let r = ui!(ui, list =>
			<div class="tn-ph off">
				<span class="tn-hdot" aria-hidden="true"/>
				<div class="tn-ph-who">
					<div class="t"><span class="nm">{name.clone()}</span><span class="mono dim">{address.clone()}</span></div>
					<div class="s">"Saved, not connected"</div>
				</div>
				<div ref=acts class="tn-ph-acts"/>
			</div>
		);
		let current = name.clone();
		let label = format!("Rename {name}");
		let target = spec;
		ui!(ui, r.acts =>
			<button class="icon-btn" aria-label={label} title={RENAME_TITLE}
				on:click={move |app: &mut Tern, ev| crate::view::menus::rename_saved_host(app, ev.current, target.clone(), &current)}><i:pen/></button>
		);
		ui!(ui, r.acts =>
			<button class="btn sm" on:click={move |app: &mut Tern, _| {
				if let Err(error) = app.session.add_host(&address) {
					stencil_kit::toast_level(&mut app.ui, stencil_kit::ToastLevel::Error, "Could not connect", &error);
				}
				app.render();
			}}><i:server/>"Connect"</button>
		);
	}
}

/// Where the pinned keys are read: the automation's fixture, else Tern's
/// `known_hosts` (none for headless runs).
#[cfg(not(target_arch = "wasm32"))]
fn known_path(app: &Tern) -> Option<PathBuf> {
	use crate::daemon::remote::KnownHosts;
	app.prefs.known.clone().or_else(|| {
		(!app.session.is_ephemeral())
			.then(KnownHosts::default_path)
			.flatten()
	})
}

/// Kick off to cloud: the machine size, whether the GitHub sign-in
/// travels, and which ignored files go along.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
fn cloud(app: &mut Tern) {
	use crate::settings::cloud::MachineSize;
	let sec = section(app, "Cloud");
	segmented(
		app,
		sec,
		"Machine size",
		"What Kick off to cloud asks cloud.stencil.so for",
		&MachineSize::ALL.map(|s| (s, s.label())),
		|s| s.cloud.size,
		|s, v| s.cloud.size = v,
	);
	switch(
		app,
		sec,
		"Send GitHub sign-in",
		"Your gh (else git credential) token, so clone, push and gh work on the machine",
		|s| s.cloud.github,
		|s, v| s.cloud.github = v,
	);
	text(
		app,
		sec,
		"Also send ignored files",
		"Git-ignored files matching these globs travel too",
		"**/.env **/.env.*",
		|s| s.cloud.include.join(" "),
		|s, v| s.cloud.include = v.split_whitespace().map(str::to_owned).collect(),
	);
}

/// The pinned host keys, each with Forget.
#[cfg(not(target_arch = "wasm32"))]
fn known(app: &mut Tern) {
	use crate::daemon::remote::KnownHosts;
	let sec = section(app, "Host keys");
	let path = known_path(app);
	let entries = path
		.as_ref()
		.map(|p| KnownHosts::at(p).entries())
		.unwrap_or_default();
	let ui = &mut app.ui;
	let list = ui!(ui, sec => <div class="pf-list"/>).root;
	if entries.is_empty() {
		ui!(ui, list => <div class="pf-empty">"No keys pinned yet. Tern shows a host's fingerprint the first time you connect and remembers it once you trust it."</div>);
	}
	for (authority, fingerprint) in entries {
		let (label, forget) = (format!("Forget the key of {authority}"), authority.clone());
		let path = path.clone();
		ui!(ui, list =>
			<div class="pf-item tn-pk">
				<i:key/>
				<span class="mono tn-pk-host">{authority}</span>
				<span class="mono tn-pk-fp" title={fingerprint.clone()}>{fingerprint}</span>
				<button class="icon-btn" aria-label={label.clone()} title={label}
					on:click={move |app: &mut Tern, _| {
						if let Some(path) = &path
							&& let Err(error) = KnownHosts::at(path).forget(&forget)
						{
							stencil_kit::toast_level(&mut app.ui, stencil_kit::ToastLevel::Error, "Could not forget the key", &error.to_string());
						}
						refresh(app);
						app.render();
					}}><i:trash/></button>
			</div>
		);
	}
}
