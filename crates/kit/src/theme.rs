//! Light/dark theme: `document.documentElement.dataset.theme`.

use stencil_ui::{Atom, Document, Ui};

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
