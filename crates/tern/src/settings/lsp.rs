//! Preferences for daemon-side Language Servers (`Settings › Files › Language
//! Servers`).
//!
//! **Default OFF**: [`LspSettings::enabled`] defaults to `false`. While off,
//! zero language servers spawn and zero runtime overhead is incurred.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use stencil_lsp::{LspConfig, ServerOverride};

/// Language Server Protocol (LSP) preferences.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LspSettings {
	/// Enable daemon-side Language Servers (default: `false`).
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
			enabled:         false,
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
			servers.insert(lang.to_owned(), ServerOverride {
				command: Some(cmd.to_owned()),
				args: (!args.is_empty()).then_some(args),
				..ServerOverride::default()
			});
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
	fn lsp_is_disabled_by_default_and_parses_custom_commands() {
		let def = LspSettings::default();
		assert!(!def.enabled, "LSP must default to OFF");
		assert!(!def.to_lsp_config().enabled);

		let custom = LspSettings {
			enabled: true,
			custom_commands: String::from(
				"rust=/usr/local/bin/ra; python=pylsp --check-parent-process",
			),
			..LspSettings::default()
		};
		let cfg = custom.to_lsp_config();
		assert!(cfg.enabled);
		assert_eq!(cfg.servers["rust"].command.as_deref(), Some("/usr/local/bin/ra"));
		assert_eq!(cfg.servers["rust"].args, None);
		assert_eq!(cfg.servers["python"].command.as_deref(), Some("pylsp"));
		assert_eq!(cfg.servers["python"].args, Some(vec![String::from("--check-parent-process")]));
	}
}
