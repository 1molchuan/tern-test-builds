//! The preset styles' looks: a prompt's facts ([`Facts`]: the shell's state
//! and the values Tern computed) drawn in a style, as zsh's native prompt
//! drew them before Tern drew them. Elements the looks don't know are drawn
//! as p10k draws any segment, from their generic values
//! ([`super::model::Generic`]).
//!
//! Every preset but `tern` is a powerlevel10k configuration (the wizard's
//! `lean`, `classic`, `rainbow`, `pure`, and Starship, Spaceship,
//! robbyrussell and agnoster modeled with p10k parameters), so the looks
//! share one engine, [`p10k`], a port of p10k's segment rendering that reads
//! a style's `POWERLEVEL9K_*` parameters ([`Style::params`]) and calls a
//! style's own code where a parameter is code in zsh ([`Style::hooks`]).
//! `tern` runs the same engine and sends its segments as semantic data
//! ([`BarLook::Native`]); classic, rainbow and agnoster as blocks the
//! terminal draws as shapes ([`BarLook::Shaped`]); the others as styled text
//! ([`BarLook::Styled`]).
//! Each style lives in its own module; the parity tests (`tests.rs`) pin
//! every one against what zsh drew.

mod agnoster;
mod classic;
mod git;
mod icons;
mod lean;
mod p10k;
mod prompt;
mod pure;
mod rainbow;
mod robbyrussell;
mod segments;
mod spaceship;
mod starship;
mod tern;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use self::p10k::Engine;
use super::{
	BarLook, PromptStyle, StyledText,
	facts::Facts,
	model::{Layout, PromptConfig, ShellState, Values},
};

/// How a style's bar is sent.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
	/// Semantic segments ([`BarLook::Native`]).
	Native,
	/// The theme's styled text ([`BarLook::Styled`]).
	Styled,
	/// Colored blocks the terminal draws as shapes ([`BarLook::Shaped`]):
	/// the styles whose segments have backgrounds.
	Shaped,
}

/// A parameter that is zsh code in the style's configuration (a
/// `*_CONTENT_EXPANSION` calling a function): what it expands to.
type Hook = fn(&HookCx<'_>) -> String;

/// What a [`Hook`] sees.
struct HookCx<'a> {
	/// The bar's facts.
	facts:   &'a Facts,
	/// The segment's content (p10k's `P9K_CONTENT`).
	content: &'a str,
}

/// A preset: the configuration zsh's `prompt-styles/<name>.zsh` set.
struct Style {
	/// How the bar is sent.
	look:   Look,
	/// The bar's left elements (`POWERLEVEL9K_LEFT_PROMPT_ELEMENTS` before
	/// `newline`).
	left:   &'static [&'static str],
	/// The bar's right elements.
	right:  &'static [&'static str],
	/// The input line's elements (after `newline`).
	line2:  &'static [&'static str],
	/// `POWERLEVEL9K_*` parameters, without the prefix, escapes processed.
	params: &'static [(&'static str, &'static str)],
	/// Parameters that are code.
	hooks:  &'static [(&'static str, Hook)],
}

impl PromptStyle {
	/// The elements the style shows (its bar's left and right and its input
	/// line's, as p10k names them): what Tern's engine computes by default.
	/// Empty for [`Self::Imported`].
	#[must_use]
	pub fn elements(self) -> &'static [&'static str] {
		static ALL: [std::sync::OnceLock<Vec<&'static str>>; 10] =
			[const { std::sync::OnceLock::new() }; 10];
		let Some(style) = self.preset() else {
			return &[];
		};
		let at = Self::ALL.iter().position(|&s| s == self).unwrap_or(0);
		ALL[at].get_or_init(|| {
			style
				.left
				.iter()
				.chain(style.right)
				.chain(style.line2)
				.copied()
				.collect()
		})
	}

	/// The style's own bar elements as a [`Layout`]: what a user layout
	/// starts from and resets to. Empty for [`Self::Imported`].
	#[must_use]
	pub fn default_layout(self) -> Layout {
		let names = |list: &[&str]| list.iter().map(|&e| e.to_owned()).collect();
		self.preset().map_or_else(Layout::default, |style| Layout {
			left:  names(style.left),
			right: names(style.right),
		})
	}

	/// The preset's configuration; `None` for [`Self::Imported`].
	fn preset(self) -> Option<&'static Style> {
		Some(match self {
			Self::Imported => return None,
			Self::Tern => &tern::STYLE,
			Self::Lean => &lean::STYLE,
			Self::Classic => &classic::STYLE,
			Self::Rainbow => &rainbow::STYLE,
			Self::Pure => &pure::STYLE,
			Self::Starship => &starship::STYLE,
			Self::Spaceship => &spaceship::STYLE,
			Self::Robbyrussell => &robbyrussell::STYLE,
			Self::Agnoster => &agnoster::STYLE,
		})
	}

	/// The `TERN_PROMPT_COLUMNS` value for this style, which the terminal
	/// exports to the shell: how many blank columns a shell sending its state
	/// bars prints as its prompt, for the terminal to draw the bar's prefix
	/// over ([`PromptBar::prefix`](super::PromptBar::prefix): the prompt
	/// character, a frame's corner, the space after them). The same whatever
	/// the status or vi mode. `None` for [`Self::Imported`], which zsh draws
	/// from the user's configuration.
	#[must_use]
	pub fn prompt_columns(self) -> Option<u16> {
		let facts = Facts::default();
		let drawn = Engine::new(self.preset()?, &facts, &BTreeMap::new(), None).render();
		u16::try_from(prompt::text_width(&drawn.prefix.plain())).ok()
	}
}

/// The color a payload names: a palette index, `#rrggbb` or one of p10k's
/// color names; the default for anything else.
pub(super) fn color(name: &str) -> crate::cell::Color {
	p10k::color(&p10k::tcolor(name))
}

/// Icon `name` from p10k's `nerdfont-v3` table, with its default padding.
pub(super) fn icon(name: &str) -> Option<std::borrow::Cow<'static, str>> {
	icons::icon(name, false)
}

/// What a Tern bar draws.
pub(super) struct Drawn {
	/// The bar.
	pub look:      BarLook,
	/// The prompt over the shell's blank columns.
	pub prefix:    StyledText,
	/// A blank row goes above the bar.
	pub spaced:    bool,
	/// What a collapsed bar's row shows: the prompt character without frame
	/// pieces (powerlevel10k's transient prompt).
	pub transient: StyledText,
}

/// What `config` draws for `state` and `values` on a screen in directory
/// `cwd` ([`Facts::new`]); [`PromptStyle::Imported`] draws `tern`.
pub(super) fn render(
	config: &PromptConfig,
	state: &ShellState,
	values: &Values,
	cwd: &str,
) -> Drawn {
	let style = config.style.preset().unwrap_or(&tern::STYLE);
	let (facts, extra) = Facts::new(state, values, cwd);
	Engine::new(style, &facts, &extra, config.layout.as_ref()).render()
}
