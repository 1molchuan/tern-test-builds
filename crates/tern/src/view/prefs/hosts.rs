//! Hosts: whether this machine's sessions may be shared
//! ([`crate::settings::Settings::share_sessions`]), this Mac and the remote
//! hosts whose sessions join the window (connection, who acts there, rename /
//! trust / retry / disconnect, and Update for one running an older Tern:
//! [`crate::view::hosts::update`]), saved hosts not connected now (rename /
//! connect / forget), each remote host's notices (quiet or not) and whether
//! this machine shares it with the devices that connect here, the hosts
//! other hosts' machines share (connect), the host keys Tern pinned (trust
//! on first use,
//! `stencil_net::pins::KnownHosts`), each forgettable, and Send to cloud's
//! preferences ([`crate::settings::cloud`]; the self-hosted API key goes to
//! the secret store, never `settings.json`).

#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;

#[cfg(not(target_arch = "wasm32"))]
use stencil_kit::prefs::refresh;
#[cfg(not(target_arch = "wasm32"))]
use stencil_kit::prefs::switch;
#[cfg(cloud)]
use stencil_kit::prefs::{Steps, row, segmented, stepper, text};
use stencil_kit::prefs::{actions, section};
use stencil_tern_icons::Icon;
#[cfg(not(target_arch = "wasm32"))]
use stencil_ui::Ui;
#[cfg(cloud)]
use stencil_ui::{Event, Key};
use stencil_ui::{NodeId, ui};

use super::Tern;
#[cfg(not(target_arch = "wasm32"))]
use crate::session::hosts::HostId;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
use crate::settings::cloud::{CloudSettings, SelfHosted};
use crate::{
	session::hosts::HostState,
	view::{commands::Command, hosts::set_dot},
};

/// Send to cloud's settings without what changes as its fields are typed
/// (the URLs, template and globs), keeping what restructures the page:
/// the provider, and whether a URL is plain `http://` (the warning).
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub(super) fn discrete(cloud: &CloudSettings) -> CloudSettings {
	let insecure = cloud.self_hosted.insecure();
	CloudSettings {
		self_hosted: SelfHosted {
			domain:      String::new(),
			api_url:     if insecure {
				"http://".into()
			} else {
				String::new()
			},
			sandbox_url: String::new(),
			template:    String::new(),
		},
		include: Vec::new(),
		..cloud.clone()
	}
}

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
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	service:  Option<crate::daemon::remote::Service>,
}

/// Builds the page.
pub fn build(app: &mut Tern) {
	// Only a desktop serves its sessions: a browser tab and iOS are clients.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	{
		let sec = section(app, "Sharing");
		switch(
			app,
			sec,
			"Share sessions",
			&if cfg!(windows) {
				format!(
					"Let tern web serve offer the sessions on {} to browsers. Off, it refuses to \
					 start; connecting to other hosts works either way. Phones and other computers \
					 can't connect to Windows yet.",
					crate::session::hosts::THIS_MACHINE
				)
			} else {
				format!(
					"Let tern remote serve --user and tern web serve offer the sessions on {} to other \
					 machines and browsers. Off, both refuse to start; connecting to other hosts works \
					 either way.",
					crate::session::hosts::THIS_MACHINE
				)
			},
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
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
			service: h.service(),
		})
		.collect();
	for row in &rows {
		host(app, list, row);
	}
	#[cfg(not(target_arch = "wasm32"))]
	saved(app, list);
	#[cfg(not(target_arch = "wasm32"))]
	{
		shared(app);
		let sec = section(app, "Notices");
		switch(
			app,
			sec,
			"Connection notices",
			"Say when a remote host can't be reached or its connection drops. Off, or for a host you \
			 quiet with its bell, only its status shows it; a connection you start still says why it \
			 failed.",
			|s| s.host_notices,
			|s, v| s.host_notices = v,
		);
	}
	let ctl = actions(
		app,
		sec,
		"Add a host",
		"Set it up with tern remote install --allow you (your key in its authorized_keys and a rule \
		 in its access.toml), then add it by hostname, IP[:port] or tailnet name over UDP 8376, or \
		 from anywhere through the relay by the endpoint id it prints: no inbound UDP needed.",
	);
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<button class="btn sm" title={Command::AddRemoteHost.title()}
			on:click={|app: &mut Tern, _| Command::AddRemoteHost.run(app)}><i:plus/>"Add remote host…"</button>
	);
	#[cfg(not(target_arch = "wasm32"))]
	known(app);
	#[cfg(cloud)]
	cloud(app);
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
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	let (line, upgrade) = {
		use crate::view::hosts::update;
		let upgrade = update::offered(app, row.id);
		match (update::status(app, row.id), &row.service) {
			(Some(status), _) => (update::describe(&status), upgrade),
			(None, Some(service)) if upgrade.is_some() => (
				format!("{line} · runs {}; this Mac runs {}", service.describe(), crate::this_build()),
				upgrade,
			),
			_ => (line, upgrade),
		}
	};
	let ui = &mut app.ui;
	ui.set_text(r.sub, &line);
	ui.set_attr(r.sub, "title", line);
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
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
		toggles(app, r.acts, address, name);
		remote_actions(&mut app.ui, r.acts, row.id, name, state);
	}
}

/// Remote host `address`'s (shown as `name`) notice and sharing toggles:
/// a bell that quiets its notices (a moon while quiet) and, where this
/// machine serves its sessions, whether the devices that connect here are
/// offered it (people while shared, a lock while private).
#[cfg(not(target_arch = "wasm32"))]
fn toggles(app: &mut Tern, acts: NodeId, address: &str, name: &str) {
	let quiet = app.session.host_quiet(address);
	let (label, title) = if quiet {
		(
			format!("Show notices for {name}"),
			format!("{name}'s notices are quiet: its status alone says when it can't be reached"),
		)
	} else {
		(
			format!("Quiet notices for {name}"),
			format!("Quiet {name}'s notices: no notice when it can't be reached or drops"),
		)
	};
	let target = address.to_owned();
	let flip = move |app: &mut Tern, _: &mut stencil_ui::Event| {
		app.session.set_host_quiet(&target, !quiet);
		refresh(app);
		app.render();
	};
	let ui = &mut app.ui;
	let r = if quiet {
		ui!(ui, acts => <button class="icon-btn" aria-pressed="true" on:click={flip}><i:moon/></button>).root
	} else {
		ui!(ui, acts => <button class="icon-btn" aria-pressed="false" on:click={flip}><i:bell/></button>).root
	};
	ui.set_attr(r, "aria-label", label);
	ui.set_attr(r, "title", title);
	// Only a desktop serves its sessions: a phone is a client.
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	{
		let private = app.session.host_private(address);
		let (label, title) = if private {
			(
				format!("Share {name} with devices that connect here"),
				format!(
					"{name} stays on {}: phones and computers that connect here aren't offered it",
					crate::session::hosts::THIS_MACHINE
				),
			)
		} else {
			(
				format!("Keep {name} to {}", crate::session::hosts::THIS_MACHINE),
				format!(
					"Phones and computers that connect here are offered {name} to connect to (its \
					 address and name; no keys)"
				),
			)
		};
		let target = address.to_owned();
		let flip = move |app: &mut Tern, _: &mut stencil_ui::Event| {
			app.session.set_host_private(&target, !private);
			refresh(app);
			app.render();
		};
		let ui = &mut app.ui;
		let r = if private {
			ui!(ui, acts => <button class="icon-btn" aria-pressed="true" on:click={flip}><i:lock/></button>).root
		} else {
			ui!(ui, acts => <button class="icon-btn" aria-pressed="false" on:click={flip}><i:users/></button>).root
		};
		ui.set_attr(r, "aria-label", label);
		ui.set_attr(r, "title", title);
	}
}

/// The hosts the machines of the remote hosts in the window saved and
/// share, not saved here ([`crate::session::Session::shared_hosts`]), each
/// with Connect; nothing when there are none.
#[cfg(not(target_arch = "wasm32"))]
fn shared(app: &mut Tern) {
	let offered = app.session.shared_hosts();
	if offered.is_empty() {
		return;
	}
	let sec = section(app, "From your hosts");
	let ui = &mut app.ui;
	let list = ui!(ui, sec => <div class="pf-list tn-ph-list"/>).root;
	for offer in offered {
		let from = app
			.session
			.host(offer.from)
			.map_or_default(|h| h.name.clone());
		let ui = &mut app.ui;
		let r = ui!(ui, list =>
			<div class="tn-ph off">
				<span class="tn-hdot" aria-hidden="true"/>
				<div class="tn-ph-who">
					<div class="t"><span class="nm">{offer.name.clone()}</span><span class="mono dim">{offer.address.clone()}</span></div>
					<div class="s">{format!("Saved on {from}")}</div>
				</div>
				<div ref=acts class="tn-ph-acts"/>
			</div>
		);
		ui!(ui, r.acts =>
			<button class="btn sm" on:click={move |app: &mut Tern, _| {
				if let Err(error) = app.session.add_shared_host(&offer) {
					stencil_kit::toast_level(&mut app.ui, stencil_kit::ToastLevel::Error, "Could not connect", &error);
				}
				refresh(app);
				app.render();
			}}><i:server/>"Connect"</button>
		);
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
/// launch is off, or they were never reached), each with Rename, Connect and
/// Forget (which asks first: `crate::view::hosts::forget_saved`).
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
		let forget = format!("Forget {name}");
		let forget_title =
			format!("{forget}: it leaves your saved hosts and its host key is un-pinned");
		let (gone, gone_name) = (spec.clone(), name.clone());
		let target = spec;
		toggles(app, r.acts, &address, &name);
		let ui = &mut app.ui;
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
		ui!(ui, r.acts =>
			<button class="icon-btn" aria-label={forget} title={forget_title}
				on:click={move |app: &mut Tern, _| crate::view::hosts::forget_saved(app, &gone, &gone_name)}><i:trash/></button>
		);
	}
}

/// Where the pinned keys are read: the automation's fixture, else Tern's
/// `known_hosts` (none for headless runs).
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn known_path(app: &Tern) -> Option<PathBuf> {
	app.prefs.known.clone().or_else(|| {
		(!app.session.is_ephemeral())
			.then(crate::daemon::remote::known_hosts_path)
			.flatten()
	})
}

/// Send to cloud: who runs the machine (and, self-hosted, where and with
/// which key), its size, when it pauses, which sign-ins and ignored files
/// travel, and when self-hosted environments rebuild.
#[cfg(cloud)]
fn cloud(app: &mut Tern) {
	use crate::settings::cloud::{MachineSize, PAUSE_MAX, PAUSE_MIN, Provider};
	let sec = section(app, "Cloud");
	segmented(
		app,
		sec,
		"Provider",
		"Who runs the machines Send to cloud starts",
		&Provider::ALL.map(|p| (p, p.label())),
		|s| s.cloud.provider,
		|s, v| s.cloud.provider = v,
	);
	if app.session.settings.cloud.provider == Provider::SelfHosted {
		self_hosted(app, sec);
	}
	segmented(
		app,
		sec,
		"Machine size",
		"What Send to cloud asks for",
		&MachineSize::ALL.map(|s| (s, s.label())),
		|s| s.cloud.size,
		|s, v| s.cloud.size = v,
	);
	stepper(
		app,
		sec,
		"Pause after",
		"An idle machine pauses after this long and resumes when you open it",
		|s| i64::from(s.cloud.pause_after_min),
		|s, v| s.cloud.pause_after_min = u32::try_from(v).unwrap_or(PAUSE_MIN),
		Steps {
			min:  i64::from(PAUSE_MIN),
			max:  i64::from(PAUSE_MAX),
			step: 5,
			unit: "min",
			zero: None,
		},
	);
	switch(
		app,
		sec,
		"Send my model sign-ins",
		"So agents on the machine use your models. Providers that rotate sign-in tokens may sign \
		 this computer out after the machine refreshes them",
		|s| s.cloud.send_sign_ins,
		|s, v| s.cloud.send_sign_ins = v,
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
	stepper(
		app,
		sec,
		"Rebuild environments after",
		"Self-hosted environment snapshots older than this rebuild after a Send",
		|s| i64::from(s.cloud.rebuild_after_days),
		|s, v| s.cloud.rebuild_after_days = u32::try_from(v).unwrap_or(1),
		Steps { min: 1, max: 90, step: 1, unit: "days", zero: None },
	);
}

/// A self-hosted E2B API's rows: where it is, its key (in the secret
/// store), the machine template, and a warning when a URL is plain HTTP.
#[cfg(cloud)]
fn self_hosted(app: &mut Tern, sec: NodeId) {
	text(
		app,
		sec,
		"Domain",
		"Your E2B domain: the API at api.<domain>, machines under it",
		"e2b.example.com",
		|s| s.cloud.self_hosted.domain.clone(),
		|s, v| v.trim().clone_into(&mut s.cloud.self_hosted.domain),
	);
	// The placeholders show what an empty field means for this domain.
	let domain = match app.session.settings.cloud.self_hosted.domain.trim() {
		"" => "<domain>",
		d => d,
	};
	let (api, sandbox) = (format!("https://api.{domain}"), format!("https://<port>-<id>.{domain}"));
	text(
		app,
		sec,
		"API URL",
		"Optional, when the API is not at api.<domain>",
		&api,
		|s| s.cloud.self_hosted.api_url.clone(),
		|s, v| v.trim().clone_into(&mut s.cloud.self_hosted.api_url),
	);
	text(
		app,
		sec,
		"Sandbox URL",
		"Optional, when machines are not under the domain",
		&sandbox,
		|s| s.cloud.self_hosted.sandbox_url.clone(),
		|s, v| v.trim().clone_into(&mut s.cloud.self_hosted.sandbox_url),
	);
	// The key never touches settings.json: the field only writes it to the
	// secret store, and the row shows whether one is there (read once, off
	// the UI thread: the keychain may block).
	if app.prefs.api_key.saved.is_none() {
		key_op(app, KeyOp::Read);
	}
	let (saved, busy) = (app.prefs.api_key.saved, app.prefs.api_key.running.is_some());
	let hint = match saved {
		Some(true) => "Saved in your keychain. Type a new one to replace it",
		Some(false) => "Saved in your keychain, never in settings.json",
		None => "Reading your keychain…",
	};
	let ctl = row(app, sec, "API key", hint);
	let placeholder = if saved == Some(true) {
		"Saved · type to replace"
	} else {
		"Paste key, then ↵"
	};
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<input class="pf-in mono" type="password" placeholder={placeholder.to_owned()} autocomplete="off"
			spellcheck="false" aria-label="API key" title="API key  ↵"
			on:keydown={move |app: &mut Tern, ev: &mut Event| {
				if ev.key != Some(Key::Enter) {
					return;
				}
				ev.prevent();
				let key = app.ui.input_value(ev.current).trim().to_owned();
				if key.is_empty() || app.prefs.api_key.running.is_some() {
					return;
				}
				app.ui.set_input_value(ev.current, "");
				key_op(app, KeyOp::Store(key));
			}}/>
	);
	if saved == Some(true) && !busy {
		ui!(ui, ctl =>
			<button class="btn sm" title="Clear the saved API key" aria-label="Clear API key"
				on:click={|app: &mut Tern, _| key_op(app, KeyOp::Clear)}>"Clear"</button>
		);
	}
	text(
		app,
		sec,
		"Machine template",
		"The template's alias. vmon teams write <team>/tern",
		"tern",
		|s| s.cloud.self_hosted.template.clone(),
		|s, v| v.trim().clone_into(&mut s.cloud.self_hosted.template),
	);
	if app.session.settings.cloud.self_hosted.insecure() {
		let ui = &mut app.ui;
		ui!(ui, sec =>
			<div class="pf-status warn" role="note"><i:warn/><span>"Plain http:// sends your API key and code unencrypted"</span></div>
		);
	}
}

/// What the Cloud section knows of the self-hosted API key in the secret
/// store ([`API_KEY_ACCOUNT`](crate::settings::cloud::API_KEY_ACCOUNT)):
/// never the key itself, only whether one is saved.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
#[derive(Default)]
pub struct ApiKey {
	/// Whether a key is saved; `None` until the first read lands.
	saved:   Option<bool>,
	/// The running read, store or clear: whether a key is saved after it.
	running: Option<flume::Receiver<Result<bool, String>>>,
}

/// What to do with the API key in the secret store.
#[cfg(cloud)]
enum KeyOp {
	/// See whether one is saved.
	Read,
	/// Save this one.
	Store(String),
	/// Delete it.
	Clear,
}

/// Runs `op` against the secret store on a thread (calls may block on the
/// keychain); [`poll`] applies the outcome. One at a time.
#[cfg(cloud)]
fn key_op(app: &mut Tern, op: KeyOp) {
	use crate::settings::cloud::API_KEY_ACCOUNT;
	if app.prefs.api_key.running.is_some() {
		return;
	}
	let (tx, rx) = flume::bounded(1);
	let wake = app.source_wake(crate::view::woken::Source::Prefs);
	let secrets = stencil_secrets::secrets();
	let spawned =
		stencil_thread::Builder::new("tern-api-key", stencil_thread::Qos::User).spawn(move || {
			let result = match op {
				KeyOp::Read => secrets.get(API_KEY_ACCOUNT).map(|k| k.is_some()),
				KeyOp::Store(key) => secrets.set(API_KEY_ACCOUNT, key.as_bytes()).map(|()| true),
				KeyOp::Clear => secrets.delete(API_KEY_ACCOUNT).map(|_| false),
			};
			let _ = tx.send(result.map_err(|e| e.to_string()));
			wake.wake();
		});
	if let Err(error) = spawned {
		tracing::warn!(%error, "cannot start the API key worker");
		return;
	}
	app.prefs.api_key.running = Some(rx);
}

/// Applies a finished API key read, store or clear: the row shows the new
/// state; a failure says so in a toast.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn poll(app: &mut Tern) {
	let Some(rx) = &app.prefs.api_key.running else {
		return;
	};
	let result = match rx.try_recv() {
		Ok(result) => result,
		Err(flume::TryRecvError::Empty) => return,
		Err(_) => Err(String::from("the keychain call stopped")),
	};
	app.prefs.api_key.running = None;
	match result {
		Ok(saved) => app.prefs.api_key.saved = Some(saved),
		Err(error) => {
			tracing::warn!(%error, "E2B API key in the secret store");
			// Unknown after a failed read; unchanged after a failed write.
			app.prefs.api_key.saved.get_or_insert(false);
			stencil_kit::toast_level(
				&mut app.ui,
				stencil_kit::ToastLevel::Error,
				"Cannot reach your keychain",
				&error,
			);
		},
	}
	refresh(app);
	app.render();
}

/// The pinned host keys, each with Forget.
#[cfg(not(target_arch = "wasm32"))]
fn known(app: &mut Tern) {
	use stencil_net::pins::KnownHosts;
	let sec = section(app, "Host keys");
	let path = known_path(app);
	let entries = path
		.as_ref()
		.map_or_default(|p| KnownHosts::at(p).entries());
	let ui = &mut app.ui;
	let list = stencil_kit::prefs::EditableList::mount(
		ui,
		sec,
		entries.len(),
		"No keys pinned yet. Tern shows a host's fingerprint the first time you connect and \
		 remembers it once you trust it.",
	);
	for (authority, fingerprint) in entries {
		let (label, forget) = (format!("Forget the key of {authority}"), authority.clone());
		let path = path.clone();
		let row = list.row(ui, "tn-pk");
		ui!(ui, row => <i:key/>);
		ui!(ui, row => <span class="mono tn-pk-host">{authority}</span>);
		ui!(ui, row => <span class="mono tn-pk-fp" title={fingerprint.clone()}>{fingerprint}</span>);
		stencil_kit::prefs::EditableList::action(
			ui,
			row,
			Icon::Trash,
			&label,
			&label,
			move |app: &mut Tern| {
				if let Some(path) = &path
					&& let Err(error) = KnownHosts::at(path).forget(&forget)
				{
					stencil_kit::toast_level(
						&mut app.ui,
						stencil_kit::ToastLevel::Error,
						"Could not forget the key",
						&error.to_string(),
					);
				}
				refresh(app);
				app.render();
			},
		);
	}
}
