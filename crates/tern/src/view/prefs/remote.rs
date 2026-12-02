//! The Settings screen while the focused tab runs on a remote host.
//!
//! Every row says which machine it applies on ([`crate::settings::side`]),
//! found by trying its control on a copy of the window's settings
//! ([`place`]): "At client" (the window's own, the default), "At host"
//! (the host's own, read and saved through its daemon:
//! [`Session::ask_host_prefs`]), or for a preference each machine keeps a
//! choice of the two, which picks whose value the row shows and edits.
//! Host rows wait, disabled, until the host said its settings, and stay so
//! on a host whose Tern is too old to say them.
//!
//! [`Session::ask_host_prefs`]: crate::session::Session::ask_host_prefs

use std::collections::HashMap;

use serde_json::Value;
use stencil_ui::{Event, NodeId, ui};

use super::Tern;
use crate::{
	session::hosts::HostId,
	settings::{
		Settings,
		side::{self, Side},
	},
};

/// Which machine's settings a control edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum At {
	/// The window's own.
	Client,
	/// The focused tab's host's: a remote host's own (through its daemon),
	/// else the window's.
	Host,
}

/// The sheet's remote view state.
#[derive(Default)]
pub(super) struct Remote {
	/// For preferences each machine keeps, which one each row edits, by
	/// dotted key (unset: the client's).
	at:      HashMap<String, At>,
	/// The window's settings as a tree, while a page builds (what each
	/// control's trial is compared with).
	base:    Option<Value>,
	/// What a host control edits while the host's settings are unknown
	/// (its rows are disabled then).
	scratch: Settings,
}

/// The remote host the focused tab runs on.
pub(super) fn host(app: &Tern) -> Option<HostId> {
	let pane = app.session.focused()?;
	app.session.remote_host_of(pane.id).map(|h| h.id)
}

/// The remote view's rebuild key: the host, its settings' revision and the
/// rows' machine choices.
pub(super) type RowsKey = (HostId, u64, Vec<(String, At)>);

/// What the remote view's rows depend on, for the page's rebuild key: the
/// host, its settings' revision and the rows' machine choices.
pub(super) fn key(app: &Tern) -> Option<RowsKey> {
	let host = host(app)?;
	let rev = app
		.session
		.host(host)
		.and_then(|h| h.prefs.as_ref())
		.map_or(0, |p| p.rev);
	let mut at: Vec<_> = app
		.prefs
		.remote
		.at
		.iter()
		.map(|(k, &v)| (k.clone(), v))
		.collect();
	at.sort();
	Some((host, rev, at))
}

/// Forgets the base tree (the page rebuilt or closed).
pub(super) fn clearing(app: &mut Tern) {
	app.prefs.remote.base = None;
}

/// Where the control in row slot `ctl` reads and writes ([`At`]), told by
/// what `probe` changes on a copy of the window's settings, its row marked
/// with the machine; the client's (unmarked) outside a remote view.
pub(super) fn place(app: &mut Tern, ctl: NodeId, probe: &dyn Fn(&mut Settings)) -> At {
	if host(app).is_none() {
		return At::Client;
	}
	let base = app
		.prefs
		.remote
		.base
		.get_or_insert_with(|| serde_json::to_value(&app.session.settings).unwrap_or_default())
		.clone();
	let mut tried = app.session.settings.clone();
	probe(&mut tried);
	let tried = serde_json::to_value(&tried).unwrap_or_default();
	let mut keys = Vec::new();
	changed(&base, &tried, &mut String::new(), &mut keys);
	let Some(first) = keys.first().cloned() else {
		return At::Client;
	};
	let side = keys
		.iter()
		.map(|key| side::of(key).unwrap_or(Side::VIEWER))
		.fold(side::of(&first).unwrap_or(Side::VIEWER), |a, b| a | b);
	mark(app, ctl, &first, side)
}

/// Marks every row a page built without saying where it applies (its own
/// controls, which edit the window's settings) "At client", in a remote
/// view.
pub(super) fn mark_rest(app: &mut Tern) {
	if host(app).is_none() {
		return;
	}
	let page = app.prefs.kit.target();
	let rows = app.ui.query_all_in(page, ".pf-row").unwrap_or_default();
	for row in rows {
		if let Some(&ctl) = app.ui.children(row).last() {
			mark(app, ctl, "", Side::VIEWER);
		}
	}
}

/// [`place`] for a control the app builds itself, editing dotted `key`.
#[cfg(desktop)]
pub(super) fn place_key(app: &mut Tern, ctl: NodeId, key: &str) -> At {
	if host(app).is_none() {
		return At::Client;
	}
	mark(app, ctl, key, side::of(key).unwrap_or(Side::VIEWER))
}

/// The settings at `at`: the host's once it said them, else a scratch copy
/// (its rows are disabled).
pub(super) fn settings(app: &mut Tern, at: At) -> &mut Settings {
	let host = match at {
		At::Client => None,
		At::Host => host(app),
	};
	let Some(host) = host else {
		return &mut app.session.settings;
	};
	match app.session.host_prefs_mut(host) {
		Some(settings) => settings,
		None => &mut app.prefs.remote.scratch,
	}
}

/// Sends the edited host settings to the focused tab's host; false when it
/// is this machine (the window saves its own).
pub(super) fn save(app: &mut Tern) -> bool {
	let host = host(app);
	if let Some(host) = host {
		app.session.save_host_prefs(host);
	}
	host.is_some()
}

/// Marks the row of slot `ctl` (once) with the machine `side` applies on
/// and returns where it edits: a tag, or for a preference each machine
/// keeps a choice of the two for `key`. A host row is disabled until the
/// host's settings arrived (asked for here).
fn mark(app: &mut Tern, ctl: NodeId, key: &str, side: Side) -> At {
	let at = match (side.host(), side.viewer()) {
		(true, true) => app.prefs.remote.at.get(key).copied().unwrap_or(At::Client),
		(true, false) => At::Host,
		_ => At::Client,
	};
	let ready = at == At::Client || host(app).is_some_and(|h| ready(app, h));
	let ui = &mut app.ui;
	let Some(row) = ui
		.parent(ctl)
		.filter(|&row| !ui.has_class(row, "tn-at-marked"))
	else {
		return at;
	};
	ui.add_class(row, "tn-at-marked");
	ui.toggle_class(row, "tn-at-wait", !ready);
	ui.set_attr(row, "aria-disabled", (!ready).to_string());
	let Some(&lbl) = ui.children(row).first() else {
		return at;
	};
	if side.host() && side.viewer() {
		let key = key.to_owned();
		let seg = ui!(ui, lbl =>
			<div class="tn-at pf-seg sm" role="radiogroup" aria-label={stencil_i18n::tr!("prefs.remote.applies_at")}/>
		)
		.root;
		for (choice, name) in [
			(At::Host, stencil_i18n::tr!("prefs.remote.at_host")),
			(At::Client, stencil_i18n::tr!("prefs.remote.at_client")),
		] {
			let key = key.clone();
			let on = choice == at;
			ui!(ui, seg =>
				<button class:on={on} role="radio" aria-checked={on.to_string()}
					on:click={move |app: &mut Tern, _: &mut Event| {
						app.prefs.remote.at.insert(key.clone(), choice);
						stencil_kit::prefs::refresh(app);
						Tern::render(app);
					}}>{name}</button>
			);
		}
		stencil_kit::slide_thumb(ui, seg);
	} else {
		let name = if at == At::Host {
			stencil_i18n::tr!("prefs.remote.at_host")
		} else {
			stencil_i18n::tr!("prefs.remote.at_client")
		};
		ui!(ui, lbl => <div class="tn-at"><span class="tn-at-tag">{name}</span></div>);
	}
	at
}

/// Whether host `host`'s settings arrived, asking for them the first time.
fn ready(app: &mut Tern, host: HostId) -> bool {
	app.session.ask_host_prefs(host)
		&& app
			.session
			.host(host)
			.and_then(|h| h.prefs.as_ref())
			.is_some_and(|p| p.settings.is_some())
}

/// The dotted leaf keys under `path` where `before` and `after` differ:
/// sections (objects whose fields have sides of their own) are walked.
fn changed(before: &Value, after: &Value, path: &mut String, out: &mut Vec<String>) {
	if before == after {
		return;
	}
	match (before, after) {
		(Value::Object(a), Value::Object(b)) if path.is_empty() || side::of(path).is_none() => {
			for (key, value) in b {
				let len = path.len();
				if !path.is_empty() {
					path.push('.');
				}
				path.push_str(key);
				changed(a.get(key).unwrap_or(&Value::Null), value, path, out);
				path.truncate(len);
			}
		},
		_ => out.push(path.clone()),
	}
}
