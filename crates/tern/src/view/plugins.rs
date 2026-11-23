//! What host plugins change in the window: their global style sheets and
//! the effects they ask for (toasts, opens, copies).
//!
//! Each host's catalog carries its plugins' manifest `styles`; they cascade
//! over Tern's sheets as `plugin:<host>:<id>:styles`. In a native window
//! this machine's are the window runtime's ([`crate::plugins`] installs
//! `plugin:local:*` from the same packages and drops them on its reload), so
//! only remote hosts' are installed here: one owner per sheet, never two
//! copies of one plugin's. The web tab runs no window runtime, so its host's
//! (the daemon that served it, [`LOCAL`] there) are installed here too.
//! Their files are not on this machine, so their `url()`s load only `data:`
//! ([`crate::plugins::css::resolve_urls`]).

use stencil_kit::ToastLevel;
use stencil_plugins::{catalog::Status, effect::Effect};
use stencil_termview::TermHost;
use stencil_ui::Modifiers;

use super::Tern;
use crate::session::hosts::LOCAL;

/// Whether this machine's plugin sheets are the window runtime's (a native
/// window) rather than its catalog's (the web tab, whose runtime runs no
/// Lua).
const RUNTIME_OWNS_LOCAL: bool = cfg!(not(target_arch = "wasm32"));

/// The catalogs' plugin sheets in the document.
#[derive(Debug, Default)]
pub struct Sheets {
	/// [`crate::session::Session::plugin_version`] at the last sync.
	version: Option<u64>,
	/// The sheets installed, by name.
	names:   Vec<String>,
}

/// Brings the hosts' plugin sheets in line with their catalogs.
///
/// Runs when one changed (this machine's only in the web tab,
/// [`RUNTIME_OWNS_LOCAL`]):
/// each Ready plugin with styles as `plugin:<host slot>:<id>:styles`, those
/// gone removed.
pub fn sync_css(app: &mut Tern) {
	let version = app.session.plugin.version;
	if app.plugin_sheets.version == Some(version) {
		return;
	}
	app.plugin_sheets.version = Some(version);
	let mut names = Vec::new();
	for host in app
		.session
		.hosts()
		.iter()
		.filter(|h| h.id != LOCAL || !RUNTIME_OWNS_LOCAL)
	{
		let styled = host
			.plugins
			.catalog
			.plugins
			.iter()
			.filter(|e| e.status == Status::Ready && !e.css.is_empty());
		for entry in styled {
			let name = format!("plugin:{}:{}:styles", host.id, entry.id);
			// Their files are on their host: only `data:` URLs load.
			let css = crate::plugins::css::resolve_urls(&entry.css, &entry.id, None);
			let errors = app.ui.replace_sheet(&name, &css);
			if !errors.is_empty() {
				tracing::warn!(sheet = name, errors = ?errors, "plugin style sheet has errors");
			}
			names.push(name);
		}
	}
	for gone in app
		.plugin_sheets
		.names
		.iter()
		.filter(|name| !names.contains(name))
	{
		app.ui.remove_sheet(gone);
	}
	app.plugin_sheets.names = names;
}

/// Does what host plugins asked of the window since the last poll.
pub fn effects(app: &mut Tern) {
	let effects = app.session.out.take_plugin_effects();
	if effects.is_empty() {
		return;
	}
	for (pane, effect) in effects {
		match effect {
			Effect::Toast { level, text, sub } => {
				let level = match level.as_str() {
					"success" => ToastLevel::Success,
					"error" | "warn" | "warning" => ToastLevel::Error,
					_ => ToastLevel::Info,
				};
				stencil_kit::toast_level(&mut app.ui, level, &text, sub.as_deref().unwrap_or_default());
			},
			Effect::Copy(text) => app.ui.copy(text),
			Effect::Open(target) => {
				let from = pane
					.filter(|&id| app.session.pane(id).is_some())
					.or_else(|| app.session.focus_id())
					.unwrap_or_default();
				app.open_url(from, &target, Modifiers::default());
			},
		}
	}
	app.render();
}
