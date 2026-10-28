//! The Plugins page: the master switch, this machine's plugins (each with
//! its status and a switch), Reload, the plugins folder, Install… and the
//! remote hosts' plugins, read-only.

use stencil_kit::prefs::{PrefsApp, actions, row, section, switch};
use stencil_plugins::catalog::{Entry, Status};
use stencil_ui::{Event, NodeId, ui};

use super::Tern;
use crate::{session::hosts::LOCAL, view::commands::Command};

/// An install running on its thread, and the source typed for the next.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
#[derive(Default)]
pub struct Install {
	/// What the Install… field holds.
	source:  String,
	/// The running install's outcome, once it ends.
	running: Option<flume::Receiver<Result<crate::plugins::cli::Added, String>>>,
}

/// How bad `status` is: Ready < Disabled < Failed.
const fn rank(status: &Status) -> u8 {
	match status {
		Status::Ready => 0,
		Status::Disabled => 1,
		Status::Failed(_) => 2,
	}
}

/// This machine's plugins as both contexts see them: `host`'s catalog
/// entries and `window`'s by id, each with the worse status of the two and
/// the hooks either has paused, sorted by id.
pub(super) fn merge(host: &[Entry], window: &[Entry]) -> Vec<Entry> {
	let mut merged: Vec<Entry> = host.to_vec();
	for entry in window {
		match merged.iter_mut().find(|e| e.id == entry.id) {
			Some(have) => {
				if rank(&entry.status) > rank(&have.status) {
					have.status = entry.status.clone();
				}
				for hook in &entry.paused {
					if !have.paused.contains(hook) {
						have.paused.push(hook.clone());
					}
				}
			},
			None => merged.push(entry.clone()),
		}
	}
	merged.sort_by(|a, b| a.id.cmp(&b.id));
	merged
}

/// The badge's tone and text for `status`.
fn badge(status: &Status) -> (&'static str, String) {
	match status {
		Status::Ready => ("ok", String::from("Ready")),
		Status::Disabled => ("", String::from("Off")),
		Status::Failed(error) => {
			("bad", format!("Failed: {}", error.lines().next().unwrap_or_default()))
		},
	}
}

/// A plugin's row: name, `version · id`, status badge; `editable` adds
/// the switch that keeps it unloaded.
fn plugin_row(app: &mut Tern, sec: NodeId, entry: &Entry, editable: bool) {
	let hint = if entry.version.is_empty() {
		entry.id.clone()
	} else {
		format!("{} · {}", entry.version, entry.id)
	};
	let ctl = row(app, sec, &entry.name, &hint);
	let (tone, mut text) = badge(&entry.status);
	if entry.status == Status::Ready && !entry.paused.is_empty() {
		text = format!("Ready · paused: {}", entry.paused.join(", "));
	}
	let ui = &mut app.ui;
	let b = ui!(ui, ctl => <span class="tn-pf-badge">{text}</span>).root;
	if !tone.is_empty() {
		ui.add_class(b, tone);
	}
	if !editable {
		return;
	}
	let on = !app.session.settings.plugins_disabled.contains(&entry.id);
	let (id, label) = (entry.id.clone(), entry.name.clone());
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<button class="pf-sw" class:on={on} role="switch" aria-checked={on.to_string()} aria-label={label}
			on:click={move |app: &mut Tern, ev: &mut Event| {
				let off = &mut app.session.settings.plugins_disabled;
				let on = if let Some(at) = off.iter().position(|d| *d == id) {
					off.remove(at);
					true
				} else {
					off.push(id.clone());
					false
				};
				app.ui.toggle_class(ev.current, "on", on);
				app.ui.set_attr(ev.current, "aria-checked", on.to_string());
				PrefsApp::save_settings(app);
			}}><i class="knob"/></button>
	);
}

/// Builds the page.
pub fn build(app: &mut Tern) {
	let sec = section(app, "Plugins");
	switch(
		app,
		sec,
		"Load plugins",
		"Plugins in the plugins folder add blocks, lenses, commands and styles. Off loads none.",
		|s| s.plugins,
		|s, v| s.plugins = v,
	);
	let host = app
		.session
		.host(LOCAL)
		.map_or_default(|h| h.catalog.plugins.clone());
	let entries = merge(&host, &app.plugins.loaded());
	if entries.is_empty() {
		let ui = &mut app.ui;
		ui!(ui, sec => <div class="pf-status"><i:info/><span>"No plugins installed"</span></div>);
	}
	for entry in &entries {
		plugin_row(app, sec, entry, true);
	}
	folder(app, sec);

	let remotes: Vec<_> = app
		.session
		.hosts()
		.iter()
		.filter(|h| h.id != LOCAL && !h.catalog.plugins.is_empty())
		.map(|h| (h.name.clone(), h.catalog.plugins.clone()))
		.collect();
	for (name, plugins) in remotes {
		let sec = section(app, &name);
		for entry in &plugins {
			plugin_row(app, sec, entry, false);
		}
	}
}

/// Reload, the plugins folder and Install… (iOS: where the folder is in
/// Files).
fn folder(app: &mut Tern, sec: NodeId) {
	let ctl = actions(
		app,
		sec,
		"Plugins folder",
		"Reload picks up plugins added, removed or edited, in this window and the session daemon.",
	);
	let ui = &mut app.ui;
	let btns = ui!(ui, ctl =>
		<div class="pf-btns">
			<button class="btn sm" title={Command::ReloadPlugins.title()}
				on:click={|app: &mut Tern, _| Command::ReloadPlugins.run(app)}><i:rewind/>"Reload"</button>
		</div>
	)
	.root;
	#[cfg(target_arch = "wasm32")]
	let _ = btns;
	#[cfg(not(target_arch = "wasm32"))]
	{
		let ui = &mut app.ui;
		ui!(ui, btns =>
			<button class="btn sm" on:click={|app: &mut Tern, _| open_folder(app)}><i:open/>"Open plugins folder"</button>
		);
	}
	#[cfg(any(target_os = "ios", target_os = "android"))]
	{
		let ui = &mut app.ui;
		ui!(ui, sec =>
			<div class="pf-status"><i:info/><span>"Add plugins in the Files app: On My iPad › Tern › Plugins"</span></div>
		);
	}
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	install_row(app, sec);
}

/// Opens the plugins folder, creating it first.
#[cfg(not(target_arch = "wasm32"))]
fn open_folder(app: &mut Tern) {
	match crate::plugins::dir() {
		Some(dir) => match std::fs::create_dir_all(&dir) {
			Ok(()) => app.system.open_path(dir),
			Err(error) => stencil_kit::toast_level(
				&mut app.ui,
				stencil_kit::ToastLevel::Error,
				"Cannot create the plugins folder",
				&error.to_string(),
			),
		},
		None => stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Info,
			"Tern keeps no plugins here",
			"There is no config folder to keep them in",
		),
	}
}

/// The Install… row: a source (a directory or git URL) and its button.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn install_row(app: &mut Tern, sec: NodeId) {
	let ctl = actions(
		app,
		sec,
		"Install…",
		"A plugin directory or a git URL, copied into the plugins folder.",
	);
	let busy = app.prefs.install.running.is_some();
	let source = app.prefs.install.source.clone();
	let ui = &mut app.ui;
	let r = ui!(ui, ctl =>
		<div class="pf-btns">
			<input ref=input class="pf-in mono tn-pf-in" placeholder="~/src/plugin or github.com/…"
				autocomplete="off" spellcheck="false" aria-label="Plugin to install"
				on:input={|app: &mut Tern, ev: &mut Event| {
					app.prefs.install.source = app.ui.input_value(ev.current).to_owned();
				}}/>
			<button ref=go class="btn sm" on:click={|app: &mut Tern, _| install(app)}><i:plus/>"Install"</button>
		</div>
	);
	ui.set_input_value(r.input, &source);
	if busy {
		ui.set_attr(r.go, "disabled", "true");
	}
}

/// Installs the typed source on a thread; [`poll`] reports the outcome.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn install(app: &mut Tern) {
	let source = app.prefs.install.source.trim().to_owned();
	if source.is_empty() || app.prefs.install.running.is_some() {
		return;
	}
	let (tx, rx) = flume::bounded(1);
	let wake = app.source_wake(crate::view::woken::Source::Prefs);
	let spawned = stencil_thread::Builder::new("tern-plugin-install", stencil_thread::Qos::User)
		.spawn(move || {
			let result = crate::plugins::cli::install(&source, false).map_err(|e| e.to_string());
			let _ = tx.send(result);
			wake.wake();
		});
	if let Err(error) = spawned {
		tracing::warn!(%error, "cannot start the plugin install");
		stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Error,
			"Couldn't install the plugin",
			&error.to_string(),
		);
		return;
	}
	app.prefs.install.running = Some(rx);
	stencil_kit::prefs::refresh(app);
	app.render();
}

/// Reports a finished install as a toast, then reloads both contexts and
/// the page.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn poll(app: &mut Tern) {
	let Some(rx) = &app.prefs.install.running else {
		return;
	};
	let result = match rx.try_recv() {
		Ok(result) => result,
		Err(flume::TryRecvError::Empty) => return,
		Err(_) => Err(String::from("the install stopped")),
	};
	app.prefs.install.running = None;
	match result {
		Ok(added) => {
			app.prefs.install.source.clear();
			stencil_kit::toast(
				&mut app.ui,
				&format!("Installed {} {}", added.id, added.version),
				&added.dir.display().to_string(),
			);
			app.session.reload_plugins();
			crate::plugins::reload(app);
		},
		Err(error) => stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Error,
			"Cannot install the plugin",
			&error,
		),
	}
	stencil_kit::prefs::refresh(app);
	app.render();
}

#[cfg(test)]
mod tests {
	use super::*;

	fn entry(id: &str, status: Status) -> Entry {
		Entry { id: id.into(), name: id.into(), status, ..Entry::default() }
	}

	#[test]
	fn merge_keeps_the_worse_status_and_both_sides() {
		let host = [entry("b", Status::Ready), entry("c", Status::Failed("host".into()))];
		let window = [
			entry("a", Status::Ready),
			entry("b", Status::Failed("window".into())),
			entry("c", Status::Disabled),
		];
		let merged = merge(&host, &window);
		let got: Vec<(&str, &Status)> = merged.iter().map(|e| (e.id.as_str(), &e.status)).collect();
		assert_eq!(got, [
			("a", &Status::Ready),
			("b", &Status::Failed("window".into())),
			("c", &Status::Failed("host".into())),
		]);
	}
}
