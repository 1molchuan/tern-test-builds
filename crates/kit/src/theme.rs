//! Themes: the light/dark scheme (`document.documentElement.dataset.theme`)
//! and theme packs, a design system's tokens, skins and fonts as data
//! ([`ThemePack`], installed by [`crate::install`]).

use stencil_ui::{
	Atom, Document, Preferences, Sheet, Ui,
	text::{Error, Family, FontSystem},
};

/// The page theme, selected by `:root[data-theme]`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Theme {
	/// `data-theme="light"`.
	#[default]
	Light,
	/// `data-theme="dark"`.
	Dark,
}

impl Theme {
	/// The `data-theme` value.
	pub const fn name(self) -> &'static str {
		match self {
			Self::Light => "light",
			Self::Dark => "dark",
		}
	}

	/// The other theme.
	#[must_use]
	pub const fn toggled(self) -> Self {
		match self {
			Self::Light => Self::Dark,
			Self::Dark => Self::Light,
		}
	}

	/// Sets `data-theme` on the root element.
	pub fn apply<A: 'static>(self, ui: &mut Ui<A>) {
		let root = ui.root();
		ui.set_attr(root, "data-theme", self.name());
	}

	/// Applies the theme of the appearance `system` asks for and returns
	/// `system`: the `Doc::preferences` of a document that follows the
	/// system appearance instead of pinning a theme of its own. The driver
	/// calls it at start and on every change of the system's preferences,
	/// never per frame.
	pub fn follow<A: 'static>(ui: &mut Ui<A>, system: Preferences) -> Preferences {
		if system.dark { Self::Dark } else { Self::Light }.apply(ui);
		system
	}

	/// The theme currently set on the root (light when unset).
	pub fn current(doc: &Document) -> Self {
		let dark = doc
			.node(doc.root())
			.attr(Atom::new("data-theme"))
			.and_then(|v| v.text())
			.is_some_and(|v| v == "dark");
		if dark { Self::Dark } else { Self::Light }
	}
}

/// An `@font-face` a theme registers: `family` served for CSS weights
/// `weight` from the font file `data`.
#[derive(Clone, Copy, Debug)]
pub struct FontFace {
	/// The CSS family name.
	pub family: &'static str,
	/// The font file (`include_bytes!`).
	pub data:   &'static [u8],
	/// The CSS weight range it serves, e.g. `(100., 900.)` for a variable face.
	pub weight: (f32, f32),
}

/// A face the font cascade tries for what a run's families lack, on hosts
/// without installed fonts (the web).
#[derive(Clone, Copy, Debug)]
pub struct FallbackFace {
	/// Labels a parse error.
	pub name: &'static str,
	/// The font file (`include_bytes!`).
	pub data: &'static [u8],
}

/// A design system as data: its sheets in cascade order and its fonts.
///
/// [`crate::install`] adds `tokens`, then `skins`, then kit's widget sheets
/// ([`crate::SHEETS`]), so the theme's tokens and the skins of markup it
/// styles beyond kit's widgets (shell, command palette, media-query token
/// overrides) come ahead of the widgets' rules.
#[derive(Clone, Copy, Debug)]
pub struct ThemePack {
	/// `@font-face` rules, custom properties and base element rules.
	pub tokens:    &'static [Sheet],
	/// The theme's component skins, after the tokens.
	pub skins:     &'static [Sheet],
	/// The faces `@font-face` families resolve to.
	pub fonts:     &'static [FontFace],
	/// Cascade fallback faces registered on the web only (empty elsewhere).
	pub fallbacks: &'static [FallbackFace],
	/// `(CSS family name, theme family)`: generic and system families
	/// resolved to a theme family where the platform has no font for them.
	pub aliases:   &'static [(&'static str, &'static str)],
}

impl ThemePack {
	/// Registers the pack's fonts, its web fallbacks (wasm32) and its
	/// family aliases.
	///
	/// The system's own families win where they exist.
	///
	/// # Errors
	/// The first font that does not parse (a Git LFS pointer when the checkout
	/// never ran `git lfs pull`).
	pub fn register_fonts(&self, fonts: &mut FontSystem) -> Result<(), Error> {
		let _span = tracing::debug_span!("register_fonts", faces = self.fonts.len()).entered();
		for face in self.fonts {
			fonts
				.add_face_data(face.family, face.data, face.weight, false)
				.inspect_err(
					|e| tracing::warn!(family = face.family, error = %e, "cannot parse a font"),
				)?;
		}
		#[cfg(target_arch = "wasm32")]
		for face in self.fallbacks {
			fonts
				.add_fallback_data(face.name, face.data, 0)
				.inspect_err(|e| tracing::warn!(name = face.name, error = %e, "cannot parse a font"))?;
		}
		for &(family, to) in self.aliases {
			fonts.alias(Family::from_name(family), to);
		}
		Ok(())
	}
}
