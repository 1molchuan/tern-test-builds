//! SQLite block chords: the `sqlite.ID` keymap actions, which run in the
//! focused SQLite block (`crate::view::sqlite`) and list in the palette
//! while one has focus.
//!
//! Block-wide chords are [`Chord`]'s own variants; each area adds its
//! actions as a `Key` enum in its own file here (`sqlite/browse.rs`, …)
//! with a `DEFAULTS` table, named `sqlite.<area>.<id>`. Defaults:
//!
//! | keys | action |
//! |---|---|
//! | ⌘S | write changes |
//! | ⌘Z (outside text fields) | undo the last change |
//! | ⌥⌘1 … ⌥⌘4 | Structure, Browse, Execute, Pragmas |
//! | ⌘E / ⌥⌘D / ⌘I | Edit Cell / Plot / Schema sheet |
//! | ⌘L | SQL Log drawer |

pub mod browse;
pub mod cell;
pub mod dialogs;
pub mod execute;
pub mod plot;
pub mod pragmas;
pub mod structure;
pub mod tools;

use crate::session::sqlite::{Area, Sheet};

/// A SQLite block action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chord {
	/// Write Changes: commit every edit (DB4S `releaseAllSavepoints`).
	Write,
	/// Revert Changes: drop every edit since the last write (asks first).
	Revert,
	/// Undo the last change (DB4S `revertToUndoSavepoint`).
	Undo,
	/// Show an area.
	Area(Area),
	/// Show or hide a sheet.
	Sheet(Sheet),
	/// Show or hide the SQL Log drawer.
	Log,
	/// Reopen the database read-only, or writable again.
	ReadOnly,
	/// Close the database (and the block; asks about unwritten changes).
	Close,
	/// A Database Structure action.
	Structure(structure::Key),
	/// A Browse Data action.
	Browse(browse::Key),
	/// An Execute SQL action.
	Execute(execute::Key),
	/// An Edit Pragmas action.
	Pragmas(pragmas::Key),
	/// An Edit Cell action.
	Cell(cell::Key),
	/// A Plot action.
	Plot(plot::Key),
	/// A dialog's action (Import, Export, Edit Table…).
	Dialogs(dialogs::Key),
	/// A tools or project action (any area).
	Tools(tools::Key),
}

/// The block-wide chords' defaults (the areas' follow, from their files).
const BLOCK: &[(&str, Chord)] = &[
	("cmd+s", Chord::Write),
	("cmd+z", Chord::Undo),
	("alt+cmd+1", Chord::Area(Area::Structure)),
	("alt+cmd+2", Chord::Area(Area::Browse)),
	("alt+cmd+3", Chord::Area(Area::Execute)),
	("alt+cmd+4", Chord::Area(Area::Pragmas)),
	("cmd+e", Chord::Sheet(Sheet::Cell)),
	("alt+cmd+d", Chord::Sheet(Sheet::Plot)),
	("cmd+i", Chord::Sheet(Sheet::Schema)),
	("cmd+l", Chord::Log),
];

/// Every default binding: keys as [`super::DEFAULTS`] spells them (`pc:` and
/// `apple:` rows too) with their chord.
pub fn defaults() -> impl Iterator<Item = (&'static str, Chord)> {
	BLOCK
		.iter()
		.copied()
		.chain(
			structure::DEFAULTS
				.iter()
				.map(|&(k, c)| (k, Chord::Structure(c))),
		)
		.chain(browse::DEFAULTS.iter().map(|&(k, c)| (k, Chord::Browse(c))))
		.chain(
			execute::DEFAULTS
				.iter()
				.map(|&(k, c)| (k, Chord::Execute(c))),
		)
		.chain(
			pragmas::DEFAULTS
				.iter()
				.map(|&(k, c)| (k, Chord::Pragmas(c))),
		)
		.chain(cell::DEFAULTS.iter().map(|&(k, c)| (k, Chord::Cell(c))))
		.chain(plot::DEFAULTS.iter().map(|&(k, c)| (k, Chord::Plot(c))))
		.chain(
			dialogs::DEFAULTS
				.iter()
				.map(|&(k, c)| (k, Chord::Dialogs(c))),
		)
		.chain(tools::DEFAULTS.iter().map(|&(k, c)| (k, Chord::Tools(c))))
}

impl Chord {
	/// Every chord, block-wide first, in palette order.
	pub fn all() -> Vec<Self> {
		let mut all = vec![Self::Write, Self::Revert, Self::Undo];
		all.extend(Area::ALL.map(Self::Area));
		all.extend(Sheet::ALL.map(Self::Sheet));
		all.extend([Self::Log, Self::ReadOnly, Self::Close]);
		all.extend(structure::Key::ALL.map(Self::Structure));
		all.extend(browse::Key::ALL.map(Self::Browse));
		all.extend(execute::Key::ALL.map(Self::Execute));
		all.extend(pragmas::Key::ALL.map(Self::Pragmas));
		all.extend(cell::Key::ALL.map(Self::Cell));
		all.extend(plot::Key::ALL.map(Self::Plot));
		all.extend(dialogs::Key::ALL.map(Self::Dialogs));
		all.extend(tools::Key::ALL.map(Self::Tools));
		all
	}

	/// Its name after `sqlite.` (`write`, `area.browse`, `browse.refresh`).
	pub fn id(self) -> String {
		match self {
			Self::Write => String::from("write"),
			Self::Revert => String::from("revert"),
			Self::Undo => String::from("undo"),
			Self::Area(area) => format!("area.{}", area.code()),
			Self::Sheet(sheet) => format!("sheet.{}", sheet.code()),
			Self::Log => String::from("log"),
			Self::ReadOnly => String::from("read_only"),
			Self::Close => String::from("close"),
			Self::Structure(k) => format!("structure.{}", k.id()),
			Self::Browse(k) => format!("browse.{}", k.id()),
			Self::Execute(k) => format!("execute.{}", k.id()),
			Self::Pragmas(k) => format!("pragmas.{}", k.id()),
			Self::Cell(k) => format!("cell.{}", k.id()),
			Self::Plot(k) => format!("plot.{}", k.id()),
			Self::Dialogs(k) => format!("dialogs.{}", k.id()),
			Self::Tools(k) => format!("tools.{}", k.id()),
		}
	}

	/// The chord [`Chord::id`] names.
	pub fn from_id(id: &str) -> Option<Self> {
		Self::all().into_iter().find(|c| c.id() == id)
	}

	/// What the palette and the Keyboard page call it.
	pub fn label(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::Write => stencil_i18n::tr!("files_carly.keymap_sqlite.write_changes"),
			Self::Revert => stencil_i18n::tr!("files_carly.keymap_sqlite.revert_changes"),
			Self::Undo => stencil_i18n::tr!("files_carly.keymap_sqlite.undo_last_change"),
			Self::Area(Area::Structure) => {
				stencil_i18n::tr!("files_carly.keymap_sqlite.show_database_structure")
			},
			Self::Area(Area::Browse) => stencil_i18n::tr!("files_carly.keymap_sqlite.browse_data"),
			Self::Area(Area::Execute) => stencil_i18n::tr!("files_carly.keymap_sqlite.execute_sql"),
			Self::Area(Area::Pragmas) => stencil_i18n::tr!("files_carly.keymap_sqlite.edit_pragmas"),
			Self::Sheet(Sheet::Cell) => stencil_i18n::tr!("files_carly.keymap_sqlite.edit_cell_sheet"),
			Self::Sheet(Sheet::Plot) => stencil_i18n::tr!("files_carly.keymap_sqlite.plot_sheet"),
			Self::Sheet(Sheet::Schema) => stencil_i18n::tr!("files_carly.keymap_sqlite.schema_sheet"),
			Self::Log => stencil_i18n::tr!("files_carly.keymap_sqlite.sql_log"),
			Self::ReadOnly => stencil_i18n::tr!("files_carly.keymap_sqlite.reopen_read_only_writable"),
			Self::Close => stencil_i18n::tr!("files_carly.keymap_sqlite.close_database"),
			Self::Structure(k) => k.label(),
			Self::Browse(k) => k.label(),
			Self::Execute(k) => k.label(),
			Self::Pragmas(k) => k.label(),
			Self::Cell(k) => k.label(),
			Self::Plot(k) => k.label(),
			Self::Dialogs(k) => k.label(),
			Self::Tools(k) => k.label(),
		}
	}

	/// The area it belongs to (`None`: the whole block): the palette lists
	/// an area's chords while that area shows.
	pub const fn area(self) -> Option<Area> {
		match self {
			Self::Structure(_) => Some(Area::Structure),
			Self::Browse(_) => Some(Area::Browse),
			Self::Execute(_) => Some(Area::Execute),
			Self::Pragmas(_) => Some(Area::Pragmas),
			_ => None,
		}
	}
}

#[cfg(test)]
mod tests {
	use super::Chord;

	#[test]
	fn chord_names_round_trip_and_are_unique() {
		let all = Chord::all();
		for chord in &all {
			assert_eq!(Chord::from_id(&chord.id()), Some(*chord), "{}", chord.id());
		}
		let mut ids: Vec<String> = all.iter().map(|c| c.id()).collect();
		ids.sort();
		ids.dedup();
		assert_eq!(ids.len(), all.len(), "two chords share a name");
	}
}
