//! Preferences for installed language servers (Settings › Files & Editor ›
//! Language Servers).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use stencil_lsp::{LspConfig, ServerOverride};

/// Language Server Protocol (LSP) preferences.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LspSettings {
	/// Start installed language servers on the file's host when a supported file
	/// opens.
	pub enabled:         bool,
	/// Show inline type and parameter inlay hints when LSP is enabled.
	pub inlay_hints:     bool,
	/// Show hover documentation popovers when LSP is enabled.
	pub hover:           bool,
	/// Show LSP autocomplete popups when LSP is enabled.
	pub completion:      bool,
	/// Show LSP diagnostics (squiggles, gutter dots, scrollbar ticks) when LSP
	/// is enabled.
	pub diagnostics:     bool,
	/// Show signature help while typing function call arguments when LSP is
	/// enabled.
	pub signature_help:  bool,
	/// Quick custom server command overrides editable in Settings
	/// (semicolon-separated `lang=command [args...]`, e.g. `rust=rust-analyzer;
	/// python=basedpyright-langserver --stdio`).
	pub custom_commands: String,
	/// Structured per-language / per-server overrides in `settings.json`.
	pub servers:         BTreeMap<String, ServerOverride>,
}

impl Default for LspSettings {
	fn default() -> Self {
		Self {
			enabled:         true,
			inlay_hints:     true,
			hover:           true,
			completion:      true,
			diagnostics:     true,
			signature_help:  true,
			custom_commands: String::new(),
			servers:         BTreeMap::new(),
		}
	}
}

impl LspSettings {
	/// Converts user preferences into the wire [`LspConfig`] sent to file hubs.
	#[must_use]
	pub fn to_lsp_config(&self) -> LspConfig {
		let mut servers = self.servers.clone();
		for entry in self.custom_commands.split([';', '\n']) {
			let entry = entry.trim();
			let Some((lang, rhs)) = entry.split_once('=') else {
				continue;
			};
			let lang = lang.trim();
			let mut parts = rhs.split_whitespace();
			let Some(cmd) = parts.next() else {
				continue;
			};
			if lang.is_empty() {
				continue;
			}
			let args: Vec<String> = parts.map(str::to_owned).collect();
			let server = servers.entry(lang.to_owned()).or_default();
			server.command = Some(cmd.to_owned());
			server.args = Some(args);
		}
		LspConfig {
			enabled: self.enabled,
			inlay_hints: self.inlay_hints,
			hover: self.hover,
			completion: self.completion,
			diagnostics: self.diagnostics,
			signature_help: self.signature_help,
			servers,
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn missing_preferences_enable_installed_servers_but_an_explicit_opt_out_survives() {
		let missing: LspSettings = serde_json::from_str("{}").unwrap();
		let off: LspSettings = serde_json::from_str(r#"{"enabled":false}"#).unwrap();
		assert!(missing.to_lsp_config().enabled);
		assert!(!off.to_lsp_config().enabled);
	}

	#[test]
	fn language_commands_override_server_launch() {
		let custom = LspSettings {
			servers: BTreeMap::from([(String::from("rust"), ServerOverride {
				disabled: true,
				initialization_options: Some(serde_json::json!({"checkOnSave": false})),
				..ServerOverride::default()
			})]),
			custom_commands: String::from(
				"rust=/usr/local/bin/ra; python=pylsp --check-parent-process",
			),
			..LspSettings::default()
		};
		let cfg = custom.to_lsp_config();
		assert!(cfg.enabled);
		assert_eq!(cfg.servers["rust"].command.as_deref(), Some("/usr/local/bin/ra"));
		assert!(cfg.servers["rust"].args.as_ref().is_some_and(Vec::is_empty));
		assert!(cfg.servers["rust"].disabled);
		assert_eq!(
			cfg.servers["rust"].initialization_options,
			custom.servers["rust"].initialization_options
		);
		assert_eq!(cfg.servers["python"].command.as_deref(), Some("pylsp"));
		assert_eq!(cfg.servers["python"].args, Some(vec![String::from("--check-parent-process")]));
	}
}
