//! The theme contract: the custom properties kit's sheets read from a theme
//! without a fallback ([`tokens`]), and which of them a pack leaves out
//! ([`missing_tokens`]). A pack defines them on `:root` (light and dark
//! values through `light-dark()` or `[data-theme]` rules); a missing one
//! makes the properties reading it invalid at computed-value time, so they
//! silently fall back to their initial values.
//!
//! The contract is kit's provider manifest `styles/theme.tokens`: the
//! sheets that read it link it at build time (`sheet!(…, tokens = …)`), and
//! a pack's sheets declare they provide it, so each value is checked against
//! the syntax the contract states.

use std::sync::LazyLock;

pub use stencil_ui::css::manifest::{Token, ValueSyntax};
use stencil_ui::css::{DeclValue, Declaration, Stylesheet, manifest::Manifest, parse_stylesheet};

use crate::ThemePack;

/// The contract's manifest text (`styles/theme.tokens`).
pub const CONTRACT: &str = include_str!("../styles/theme.tokens");

static TOKENS: LazyLock<Vec<Token>> = LazyLock::new(|| {
	Manifest::parse(CONTRACT, "stencil-kit/styles/theme.tokens")
		.unwrap_or_else(|e| panic!("kit's theme contract: {e}"))
		.tokens
});

/// Every custom property kit's sheets read from a theme without a fallback,
/// with its syntax and what kit paints with it, in contract order.
#[must_use]
pub fn tokens() -> &'static [Token] {
	&TOKENS
}

/// The [`tokens`] no sheet of `pack` declares (in any rule), in contract
/// order.
///
/// Empty for a complete design system; most of them for an overlay
/// that extends one. Parses the pack's sheets: for tests and tools, not
/// per frame.
#[must_use]
pub fn missing_tokens(pack: &ThemePack) -> Vec<&'static Token> {
	let mut declared = Vec::new();
	for sheet in pack.tokens.iter().chain(pack.skins) {
		let (parsed, _) = parse_stylesheet(sheet.css, sheet.name);
		declared.extend(declarations(&parsed).filter_map(|d| match &d.value {
			DeclValue::Custom { name, .. } => Some(name.clone()),
			_ => None,
		}));
	}
	tokens()
		.iter()
		.filter(|token| !declared.iter().any(|name| *name == token.name))
		.collect()
}

/// Every declaration of `sheet`: its rules', then its keyframes'.
fn declarations(sheet: &Stylesheet) -> impl Iterator<Item = &Declaration> {
	let rules = sheet.rules.iter().flat_map(|rule| &rule.declarations);
	let frames = sheet
		.keyframes
		.iter()
		.flat_map(|keyframes| &keyframes.frames)
		.flat_map(|frame| &frame.declarations);
	rules.chain(frames)
}

#[cfg(test)]
mod tests {
	use std::collections::BTreeSet;

	use stencil_ui::css::{DeclValue, parse_stylesheet};

	use super::{declarations, tokens};
	use crate::{
		FIELD_SHEET, KBD_SHEET, POPOVER_SHEET, SHEETS, SLIDER_SHEET, TOAST_SHEET, TOOLTIP_SHEET,
		sheets::BASE,
	};

	/// Custom properties kit's widgets set inline (`ui.style(el).var(..)`):
	/// a segmented control's segment count, a tree node's depth, a grid's
	/// header and filter row heights.
	const INLINE: &[&str] = &["--n", "--d", "--gr-head-h", "--gr-extra-h"];

	/// The custom properties `text` reads through `var()` without a
	/// fallback.
	fn unfallbacked(text: &str, out: &mut BTreeSet<String>) {
		let mut rest = text;
		while let Some(at) = rest.find("var(") {
			rest = rest[at + 4..].trim_start();
			let end = rest
				.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
				.unwrap_or(rest.len());
			let (name, after) = rest.split_at(end);
			if name.starts_with("--") && after.trim_start().starts_with(')') {
				out.insert(name.to_owned());
			}
			rest = after;
		}
	}

	/// Every `var(--x)` without a fallback in kit's sheets names a token or
	/// a property kit defines itself, and every token is read that way.
	#[test]
	fn tokens_are_what_kit_reads() {
		let mut read = BTreeSet::new();
		let mut defined: BTreeSet<String> = INLINE.iter().map(|&n| n.to_owned()).collect();
		<crate::Kit as stencil_ui::Plugin>::register();
		for sheet in SHEETS.iter().chain([
			&BASE,
			&TOAST_SHEET,
			&TOOLTIP_SHEET,
			&POPOVER_SHEET,
			&SLIDER_SHEET,
			&FIELD_SHEET,
			&KBD_SHEET,
		]) {
			let (parsed, errors) = parse_stylesheet(sheet.css, sheet.name);
			assert!(errors.is_empty(), "{}: {errors:?}", sheet.name);
			for decl in declarations(&parsed) {
				match &decl.value {
					DeclValue::Unresolved(text) => unfallbacked(text, &mut read),
					DeclValue::Custom { name, value } => {
						defined.insert(name.clone());
						unfallbacked(value, &mut read);
					},
					DeclValue::Value(_) => {},
				}
			}
		}
		let tokens: BTreeSet<String> = tokens().iter().map(|t| t.name.clone()).collect();
		let untyped: Vec<_> = read
			.difference(&tokens)
			.filter(|n| !defined.contains(*n))
			.collect();
		assert!(
			untyped.is_empty(),
			"kit reads {untyped:?} without a fallback; add them to styles/theme.tokens"
		);
		let unread: Vec<_> = tokens.difference(&read).collect();
		assert!(
			unread.is_empty(),
			"no kit sheet reads {unread:?}; drop them from styles/theme.tokens"
		);
	}

	/// What kit's provider manifest tells sheets kit registers, kit
	/// registers: a sheet linking it may set the rail's longhands.
	#[test]
	fn the_manifest_names_the_longhands_kit_registers() {
		<crate::Kit as stencil_ui::Plugin>::register();
		let manifest = stencil_ui::css::manifest::Manifest::parse(
			include_str!("../styles/kit.tokens"),
			"kit.tokens",
		)
		.unwrap_or_else(|e| panic!("{e}"));
		assert!(!manifest.properties.is_empty());
		for extension in &manifest.properties {
			let property = stencil_ui::css::Property::from_name(&extension.name)
				.unwrap_or_else(|| panic!("kit registers no `{}`", extension.name));
			for sample in extension.syntax.samples().unwrap_or_default() {
				assert!(
					stencil_ui::css::parse_value(property, &sample).is_ok(),
					"{}: {sample}",
					extension.name
				);
			}
		}
	}
}
