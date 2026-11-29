//! Edit Pragmas chords: `sqlite.pragmas.ID` keymap actions that run in the
//! Pragmas area of the focused SQLite block (`crate::view::sqlite::pragmas`
//! runs them).
//!
//! | keys | action |
//! |---|---|
//! | ⌘⏎ | save the edited pragmas (DB4S Save) |
//! | ⎋ | drop the edits (DB4S Cancel / Reset) |
//! | F5 / ⌘R | read the pragmas again (DB4S's refresh) |
//!
//! Add an action as a variant with its `id`, `label` and, when it has
//! default keys, a [`DEFAULTS`] row (keys spelled as in
//! `super::super::DEFAULTS`).

/// An Edit Pragmas action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
	/// Save the edited pragmas.
	Save,
	/// Drop the edits, back to the database's values.
	Reset,
	/// Read every pragma again.
	Refresh,
}

impl Key {
	/// Every action, in palette order.
	pub const ALL: [Self; 3] = [Self::Save, Self::Reset, Self::Refresh];

	/// Its name after `sqlite.pragmas.`.
	pub const fn id(self) -> &'static str {
		match self {
			Self::Save => "save",
			Self::Reset => "reset",
			Self::Refresh => "refresh",
		}
	}

	/// What the palette and the Keyboard page call it.
	pub fn label(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::Save => stencil_i18n::tr!("files_carly.keymap_sqlite_pragmas.save_pragmas"),
			Self::Reset => stencil_i18n::tr!("files_carly.keymap_sqlite_pragmas.reset_pragma_edits"),
			Self::Refresh => stencil_i18n::tr!("files_carly.keymap_sqlite_pragmas.reload_pragmas"),
		}
	}
}

/// Default keys.
pub const DEFAULTS: &[(&str, Key)] = &[
	("cmd+enter", Key::Save),
	("escape", Key::Reset),
	("f5", Key::Refresh),
	("cmd+r", Key::Refresh),
];
