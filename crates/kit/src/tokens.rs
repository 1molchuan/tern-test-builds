//! The theme contract: the custom properties kit's sheets read from a theme
//! without a fallback ([`TOKENS`]), and which of them a pack leaves out
//! ([`missing_tokens`]). A pack defines them on `:root` (light and dark
//! values through `light-dark()` or `[data-theme]` rules); a missing one
//! makes the properties reading it invalid at computed-value time, so they
//! silently fall back to their initial values.

use stencil_ui::css::{DeclValue, Declaration, Stylesheet, parse_stylesheet};

use crate::ThemePack;

/// What a [`Token`] holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TokenKind {
	/// A `<color>`.
	Color,
	/// An `<image>`: a gradient painted as a background.
	Image,
	/// A `<filter-function>` list for `backdrop-filter`.
	Filter,
	/// An `<easing-function>` for transitions and animations.
	Easing,
	/// A `font-family` list.
	FontFamily,
	/// A CSS length.
	Length,
	/// A `<time>`: how long an animation runs.
	Duration,
	/// A `box-shadow` list.
	Shadow,
}

/// A custom property kit's sheets read from the theme ([`TOKENS`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Token {
	/// The property, with its `--`.
	pub name: &'static str,
	/// What it holds.
	pub kind: TokenKind,
	/// What kit paints with it.
	pub doc:  &'static str,
}

/// Every custom property kit's sheets ([`crate::sheets::BASE`],
/// [`crate::SHEETS`]) read from the theme without a fallback: what a theme
/// pack's sheets must define ([`missing_tokens`]).
///
/// Kit also reads hooks an app may set, with fallbacks: `--fm-lbl` (a form
/// label column, 120px) and `--pf-room` (the room a preferences menu has,
/// 420px).
pub const TOKENS: &[Token] = &[
	token("--t1", TokenKind::Color, "Primary text: labels, values, the active row."),
	token("--t2", TokenKind::Color, "Secondary text: buttons and rows at rest, keycaps."),
	token("--t3", TokenKind::Color, "Tertiary text: hints, group heads, icons."),
	token("--t4", TokenKind::Color, "Faint text: counts, disabled items, idle status dots."),
	token("--l1", TokenKind::Color, "The faintest line and the hover wash."),
	token("--l2", TokenKind::Color, "Segmented outlines and popover edges."),
	token("--l3", TokenKind::Color, "Hovered rims and stronger rules."),
	token("--l4", TokenKind::Color, "The strongest line: grid rules, slider tracks."),
	token("--card", TokenKind::Color, "Raised surfaces in light: cards, the selected nav row."),
	token("--raise", TokenKind::Color, "Raised surfaces in dark (`light-dark()`'s second half)."),
	token("--panel", TokenKind::Color, "Panes behind content: trees, web views, preferences."),
	token("--well", TokenKind::Color, "Sunken wells: fields and search boxes."),
	token("--chip-bg", TokenKind::Color, "Inline chips (code in preferences)."),
	token(
		"--pop-glass",
		TokenKind::Color,
		"The translucent face of floating glass: menus, popovers.",
	),
	token("--pop-filter", TokenKind::Filter, "The backdrop filter of floating glass."),
	token("--pop-shadow", TokenKind::Shadow, "The edge and drop shadow of floating glass."),
	token("--pop-shadow-busy", TokenKind::Shadow, "That shadow, deeper over a busy backdrop."),
	token("--rim", TokenKind::Image, "The lit rim (`-stencil-rim`) of glass surfaces."),
	token("--glass-hi", TokenKind::Color, "The inner top highlight of glass surfaces."),
	token("--glass-t1", TokenKind::Color, "Primary text on small glass: tooltips."),
	token("--glass-t2", TokenKind::Color, "Secondary text on small glass."),
	token("--glass-t3", TokenKind::Color, "Tertiary text on small glass: shortcuts."),
	token("--glass-t4", TokenKind::Color, "Faint text on small glass."),
	token("--glass-l1", TokenKind::Color, "The faintest line on small glass."),
	token("--glass-l2", TokenKind::Color, "Rims and keycap edges on small glass."),
	token("--tbl-head", TokenKind::Color, "Grid header cells."),
	token("--accent", TokenKind::Color, "Focus rings, selection tints, active controls."),
	token("--accent-ink", TokenKind::Color, "Accent text and glyphs on accent tints."),
	token("--accent-fill", TokenKind::Color, "Accent under white text or glyphs (checked boxes)."),
	token("--ok", TokenKind::Color, "Success: done status dots."),
	token("--warn", TokenKind::Color, "Warnings."),
	token("--bad", TokenKind::Color, "Errors and destructive actions."),
	token("--bad-ink", TokenKind::Color, "Danger text and glyphs on danger tints."),
	token("--bad-fill", TokenKind::Color, "Errors under white text (destructive buttons)."),
	token("--live", TokenKind::Color, "Live activity: the pinging status dot."),
	token("--grad", TokenKind::Image, "The fill of accent buttons."),
	token("--grad-ink", TokenKind::Color, "Text and glyphs on `--grad`."),
	token("--modal-bg", TokenKind::Color, "Dialog cards."),
	token("--modal-filter", TokenKind::Filter, "The backdrop filter of dialog cards."),
	token("--modal-shadow", TokenKind::Shadow, "The edge and drop shadow of dialog cards."),
	token("--modal-shadow-busy", TokenKind::Shadow, "That shadow, deeper over a busy backdrop."),
	token("--modal-dim", TokenKind::Color, "The dim over what a dialog covers."),
	token("--modal-dim-filter", TokenKind::Filter, "The backdrop filter of that dim."),
	token("--ctl-bg", TokenKind::Color, "Flat control fills at rest: buttons, steppers."),
	token("--ctl-bg-hover", TokenKind::Color, "Control fills under the pointer."),
	token("--ctl-bg-press", TokenKind::Color, "Control fills while pressed."),
	token(
		"--fld-bg",
		TokenKind::Color,
		"The fill of text and search fields: a step below their surface.",
	),
	token("--fld-line", TokenKind::Color, "The hairline around text and search fields."),
	token("--row-hover", TokenKind::Color, "The plate under a hovered row."),
	token("--row-cur", TokenKind::Color, "The plate under the current row in a focused list."),
	token("--row-cur-idle", TokenKind::Color, "The plate under the current row once focus leaves."),
	token("--row-press", TokenKind::Color, "The plate under a row while pressed."),
	token("--row-focus", TokenKind::Shadow, "The ring of a row the keyboard is on."),
	token(
		"--sel-bg",
		TokenKind::Color,
		"The lifted card under the selected row of a sidebar-like list.",
	),
	token("--sel-shadow", TokenKind::Shadow, "The ring and drop of that lifted card."),
	token("--sans", TokenKind::FontFamily, "Interface text."),
	token("--mono", TokenKind::FontFamily, "Keycaps, counts, code and identifiers."),
	token("--r-chip", TokenKind::Length, "Corner radius for chips."),
	token("--row-r", TokenKind::Length, "Corner radius of row plates."),
	token("--ctl-h-sm", TokenKind::Length, "Height of dense controls."),
	token("--ctl-h", TokenKind::Length, "Height of regular controls."),
	token("--ctl-h-lg", TokenKind::Length, "Height of the hero action."),
	token("--ctl-r-sm", TokenKind::Length, "Corner radius of dense controls."),
	token("--ctl-r", TokenKind::Length, "Corner radius of regular controls and fields."),
	token("--ctl-r-touch", TokenKind::Length, "Corner radius of touch-size controls."),
	token("--menu-row", TokenKind::Length, "Height of a menu row."),
	token("--menu-pad", TokenKind::Length, "Inset of a menu's rows from its edge."),
	token("--kbd-tip", TokenKind::Length, "Size of a keycap in a tooltip."),
	token("--fs-chrome", TokenKind::Length, "Font size of interface chrome."),
	token("--lh-chrome", TokenKind::Length, "Line height of interface chrome."),
	token("--fs-meta", TokenKind::Length, "Font size of metadata: counts, hints."),
	token("--fs-cap", TokenKind::Length, "Font size of caps: group heads, badges."),
	token("--leave-pop", TokenKind::Duration, "How long a popover's exit fade runs."),
	token("--leave-modal", TokenKind::Duration, "How long a dialog's exit fade runs."),
	token("--ease", TokenKind::Easing, "Fades and color changes."),
	token("--out", TokenKind::Easing, "Arrivals and moves: popovers, thumbs, rows."),
];

/// A [`Token`] (keeps [`TOKENS`] on one line each).
const fn token(name: &'static str, kind: TokenKind, doc: &'static str) -> Token {
	Token { name, kind, doc }
}

/// The [`TOKENS`] no sheet of `pack` declares (in any rule), in [`TOKENS`]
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
	TOKENS
		.iter()
		.filter(|token| !declared.iter().any(|name| name == token.name))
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

	use super::{TOKENS, declarations};
	use crate::{SHEETS, sheets::BASE};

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
		for sheet in SHEETS.iter().chain([&BASE]) {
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
		let tokens: BTreeSet<String> = TOKENS.iter().map(|t| t.name.to_owned()).collect();
		let untyped: Vec<_> = read
			.difference(&tokens)
			.filter(|n| !defined.contains(*n))
			.collect();
		assert!(untyped.is_empty(), "kit reads {untyped:?} without a fallback; add them to TOKENS");
		let unread: Vec<_> = tokens.difference(&read).collect();
		assert!(unread.is_empty(), "no kit sheet reads {unread:?}; drop them from TOKENS");
	}
}
