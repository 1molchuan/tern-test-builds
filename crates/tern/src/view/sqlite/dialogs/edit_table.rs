//! Edit Table / Create Table (DB4S `EditTableDialog`, with its foreign key
//! editor and column picker in [`super::select_items`]).
//!
//! The dialog edits a copy of the table's definition ([`Model`]): name,
//! schema, WITHOUT ROWID, STRICT, the primary key's ON CONFLICT, the
//! fields (name, type, NOT NULL, PRIMARY KEY, AUTOINCREMENT, UNIQUE,
//! default, check, collation, foreign key) and the table constraints
//! (primary key / unique keys, foreign keys, checks), with DB4S's rules
//! for each change and a live `CREATE TABLE` preview. Accept creates the
//! table, or rebuilds it with `stencil_db::sqlite::alter::alter_table` and the
//! column tracking the edits built (renamed columns keep their data).
//!
//! As in DB4S, a savepoint is set when the dialog opens and Cancel reverts
//! to it; with foreign keys on, Modify first writes pending changes (after
//! asking), turns them off for the rebuild, checks them afterwards
//! (reverting on violations) and turns them back on.
//!
//! World words (`sqlite dialogs …` while it is open) are `Verb`'s.

mod phone;

#[cfg(native)]
use std::{convert::Infallible, fmt, num::NonZero, str::FromStr};

use stencil_db::sqlite::{
	alter::{Altered, Track},
	conn::generate_savepoint_name,
	ident::{self, ObjectId},
	ops::{DataFlag, Op, Reply, TableCommit, TableReply},
	schema::{
		Check, Collate, Conflict, Constraint, Create, DATATYPES, DATATYPES_STRICT, DefaultValue,
		Field, ForeignKey, IndexedColumn, NotNull, PrimaryKey, Schema, Table, Unique, UniqueKey,
	},
};
use stencil_i18n::tr;
#[cfg(native)]
use stencil_kit::FieldHandle;
use stencil_kit::{
	Checkbox, CheckboxHandle, Combo, Dialog, DialogHandle, DialogSize, Empty, EmptySize, Select,
	SelectHandle, SelectOption, TextField, ToastLevel, Toolbar, form,
};
use stencil_system::{DialogResult, MessageBox, MessageKind};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, Key, NodeId, Tag, Ui, ui};
use stencil_window::grammar::Grammar;
#[cfg(native)]
use stencil_window::grammar::{Arg, OnOff};

#[cfg(native)]
use super::Words;
use super::select_items;
use crate::view::Tern;

// The model: DB4S's rules, without UI.

/// How a field moves (DB4S's Move Up/Down/Top/Bottom), as world words name
/// it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
pub(super) enum Move {
	/// One up.
	#[op("up")]
	Up,
	/// One down.
	#[op("down")]
	Down,
	/// First.
	#[op("top")]
	Top,
	/// Last.
	#[op("bottom")]
	Bottom,
}

/// A field's checkbox column, as world words name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
pub(super) enum Flag {
	/// NOT NULL.
	#[op("nn")]
	NotNull,
	/// PRIMARY KEY.
	#[op("pk")]
	PrimaryKey,
	/// AUTOINCREMENT.
	#[op("ai")]
	AutoIncrement,
	/// UNIQUE.
	#[op("unique")]
	Unique,
}

/// A field's text column, as world words name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
pub(super) enum Text {
	/// Its name.
	#[op("name")]
	Name,
	/// Its type.
	#[op("type")]
	Type,
	/// Its default (as typed: `'x'`, `5`, `=(expr)`, plain text gets quoted).
	#[op("default")]
	Default,
	/// Its CHECK expression.
	#[op("check")]
	Check,
	/// Its collation.
	#[op("collation")]
	Collation,
}

/// Edit Table's working copy of a table and what it knows around it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Model {
	/// The table as edited.
	pub table:      Table,
	/// The schema it goes into.
	pub schema:     String,
	/// Whether it is a new table (Create Table).
	pub new:        bool,
	/// Old column → new column, for the rebuild (existing tables).
	pub track:      Vec<Track>,
	/// Other tables of its schema whose foreign keys reference it: their
	/// names and those keys' columns (DB4S's rename check).
	pub referenced: Vec<(String, Vec<String>)>,
}

/// DB4S's message when a field name is taken.
const NAME_TAKEN: &str = "There already is a field with that name. Please rename it first or \
                          choose a different name for this field.";
/// DB4S's message when a second primary key is asked for.
const ONE_PK: &str = "There can only be one primary key for each table. Please modify the \
                      existing primary key instead.";
/// DB4S's message for WITHOUT ROWID without a fitting key.
const NEEDS_PK_NO_AI: &str = "Please add a field which meets the following criteria before \
                              setting the without rowid flag:\n - Primary key flag set\n - Auto \
                              increment disabled";
/// DB4S's message for ON CONFLICT without a primary key.
const NEEDS_PK: &str = "Please add a field which meets the following criteria before setting the \
                        on conflict action:\n - Primary key flag set";

/// The default as DB4S's Default column shows `stored`: an expression in
/// parentheses gets a leading `=`.
pub(super) fn default_shown(stored: &str) -> String {
	if stored.len() >= 2 && stored.starts_with('(') && stored.ends_with(')') {
		format!("={stored}")
	} else {
		stored.to_owned()
	}
}

/// What DB4S stores for a default typed as `typed` (`fieldItemChanged`,
/// `kDefault`): SQL keywords (`NULL`, `CURRENT_TIME`, `CURRENT_DATE`,
/// `CURRENT_TIMESTAMP`), numbers and quoted text as typed; `=(expr)` →
/// `(expr)`; `(expr)` as is; anything else quoted as a string. Empty:
/// no default.
pub(super) fn default_stored(typed: &str) -> String {
	const KEYWORDS: [&str; 4] = ["null", "current_time", "current_date", "current_timestamp"];
	if typed.is_empty() || KEYWORDS.iter().any(|k| typed.eq_ignore_ascii_case(k)) {
		return typed.to_owned();
	}
	let trimmed = typed.trim();
	let Some(first) = trimmed.chars().next() else {
		return ident::string(typed);
	};
	if (first == '\'' || first == '"') && trimmed.len() >= 2 && trimmed.ends_with(first) {
		return typed.to_owned();
	}
	if trimmed.parse::<f64>().is_ok() {
		return typed.to_owned();
	}
	if trimmed.starts_with("=(") && trimmed.ends_with(')') {
		return trimmed[1..].to_owned();
	}
	if typed.starts_with('(') && typed.ends_with(')') {
		return typed.to_owned();
	}
	ident::string(typed)
}

/// The type a field keeps when STRICT turns on (DB4S `setStrict`): its own
/// when STRICT allows it (case-insensitively), else `ANY`.
pub(super) fn strict_type(ty: &str) -> String {
	DATATYPES_STRICT
		.iter()
		.find(|t| t.eq_ignore_ascii_case(ty))
		.map_or_else(|| String::from("ANY"), |t| (*t).to_owned())
}

/// The type a field keeps when STRICT turns off: the plain list's spelling
/// when it has it, else as it was.
fn plain_type(ty: &str) -> String {
	DATATYPES
		.iter()
		.find(|t| t.eq_ignore_ascii_case(ty))
		.map_or_else(|| ty.to_owned(), |t| (*t).to_owned())
}

impl Model {
	/// A model of existing `table` (in `schema`) or, with `new`, of a new
	/// one; `schema_of` gives the other tables' foreign keys.
	pub fn new(table: Table, schema: &str, new: bool, schema_of: Option<&Schema>) -> Self {
		let track = if new {
			Vec::new()
		} else {
			table
				.fields
				.iter()
				.map(|f| Track::rename(f.name.clone(), f.name.clone()))
				.collect()
		};
		let referenced = schema_of
			.and_then(|s| s.objects(schema))
			.map_or_default(|o| {
				o.tables
					.values()
					.flat_map(|t| {
						t.foreign_keys()
							.filter(|fk| fk.table == table.name)
							.map(|fk| (t.name.clone(), fk.columns.clone()))
							.collect::<Vec<_>>()
					})
					.collect()
			});
		Self { table, schema: schema.to_owned(), new, track, referenced }
	}

	/// The `CREATE TABLE` statement the preview shows and Create runs.
	pub fn sql(&self) -> String {
		self.table.sql(&self.schema, Create::Plain)
	}

	/// Whether Accept may run (a name and at least one field).
	pub fn valid(&self) -> bool {
		!self.table.name.trim().is_empty() && !self.table.fields.is_empty()
	}

	/// The tracking list for the rebuild (dropped additions left out).
	pub fn tracking(&self) -> Vec<Track> {
		self
			.track
			.iter()
			.filter(|t| t.old.is_some() || t.new.is_some())
			.cloned()
			.collect()
	}

	/// Renames the table; its foreign keys on itself follow (DB4S
	/// `checkInput`).
	pub fn set_name(&mut self, name: &str) {
		let old = std::mem::replace(&mut self.table.name, name.to_owned());
		for c in &mut self.table.constraints {
			if let Constraint::ForeignKey(fk) = c
				&& fk.table == old
			{
				name.clone_into(&mut fk.table);
			}
		}
	}

	/// Renames field `i` to `name` (DB4S's rules: no duplicate, no rename of
	/// a column another table's foreign key or this table's primary key
	/// pins while others reference it); constraints and tracking follow.
	pub fn rename_field(&mut self, i: usize, name: &str) -> Result<(), String> {
		let Some(old) = self.table.fields.get(i).map(|f| f.name.clone()) else {
			return Err(tr!("sqlite.dialogs_edit_table.that_field_isn_t_there").into_owned());
		};
		if name == old {
			return Ok(());
		}
		if name.trim().is_empty() {
			return Err(String::from("A field needs a name."));
		}
		if self.table.field_index(name).is_some_and(|at| at != i) {
			return Err(String::from(NAME_TAKEN));
		}
		if !self.new {
			let in_pk = self.table.is_pk(&old);
			if let Some((table, _)) = self
				.referenced
				.iter()
				.find(|(_, columns)| columns.contains(&old) || in_pk)
			{
				return Err(format!(
					"This column is referenced in a foreign key in table {table} and thus its name \
					 cannot be changed."
				));
			}
		}
		name.clone_into(&mut self.table.fields[i].name);
		self.table.rename_column_in_constraints(&old, name);
		for t in &mut self.track {
			if t.new.as_deref() == Some(old.as_str()) {
				t.new = Some(name.to_owned());
			}
		}
		Ok(())
	}

	/// Sets text column `what` of field `i` to `value`; returns what the
	/// field shows afterwards (a default may get quotes or a `=`).
	pub fn set_text(&mut self, i: usize, what: Text, value: &str) -> Result<String, String> {
		if what == Text::Name {
			self.rename_field(i, value)?;
			return Ok(value.to_owned());
		}
		let strict = self.table.strict;
		let Some(f) = self.table.fields.get_mut(i) else {
			return Err(tr!("sqlite.dialogs_edit_table.that_field_isn_t_there").into_owned());
		};
		Ok(match what {
			Text::Name => unreachable_name(),
			Text::Type => {
				f.ty = if strict {
					strict_type(value)
				} else {
					value.trim().to_owned()
				};
				f.ty.clone()
			},
			Text::Default => {
				let stored = default_stored(value);
				let name = f.default.take().map_or_default(|d| d.name);
				f.default = (!stored.is_empty()).then(|| DefaultValue { name, value: stored.clone() });
				default_shown(&stored)
			},
			Text::Check => {
				let name = f.check.take().map_or_default(|c| c.name);
				f.check = (!value.is_empty()).then(|| Check { name, expr: value.to_owned() });
				value.to_owned()
			},
			Text::Collation => {
				let name = f.collate.take().map_or_default(|c| c.name);
				f.collate = (!value.is_empty()).then(|| Collate { name, collation: value.to_owned() });
				value.to_owned()
			},
		})
	}

	/// Sets checkbox `flag` of field `i` (data checks already done by the
	/// caller for existing tables): PRIMARY KEY joins or leaves the one key
	/// and clears AUTOINCREMENT; AUTOINCREMENT makes the field INTEGER and
	/// the only key column.
	pub fn set_flag(&mut self, i: usize, flag: Flag, on: bool) {
		let Some(name) = self.table.fields.get(i).map(|f| f.name.clone()) else {
			return;
		};
		match flag {
			Flag::NotNull => {
				let f = &mut self.table.fields[i];
				f.not_null = on.then(|| {
					f.not_null
						.take()
						.unwrap_or(NotNull { name: String::new(), conflict: None })
				});
			},
			Flag::Unique => {
				let f = &mut self.table.fields[i];
				f.unique = on.then(|| {
					f.unique
						.take()
						.unwrap_or(Unique { name: String::new(), conflict: None })
				});
			},
			Flag::PrimaryKey => {
				if on {
					self.table.add_to_primary_key(&name);
				} else {
					self.table.remove_from_primary_key(&name);
				}
				if let Some(pk) = self.table.primary_key_mut() {
					pk.autoincrement = false;
				}
			},
			Flag::AutoIncrement => {
				if on {
					let ty = if self.table.strict {
						"INTEGER"
					} else {
						DATATYPES[0]
					};
					ty.clone_into(&mut self.table.fields[i].ty);
					self.table.add_to_primary_key(&name);
					if let Some(pk) = self.table.primary_key_mut() {
						pk.columns.retain(|c| c.is_column(&name));
					}
				}
				if let Some(pk) = self.table.primary_key_mut() {
					pk.autoincrement = on;
				}
			},
		}
	}

	/// Whether checkbox `flag` of field `i` is on.
	pub fn flag(&self, i: usize, flag: Flag) -> bool {
		let Some(f) = self.table.fields.get(i) else {
			return false;
		};
		match flag {
			Flag::NotNull => f.is_not_null(),
			Flag::Unique => f.is_unique(),
			Flag::PrimaryKey => self.table.is_pk(&f.name),
			Flag::AutoIncrement => self.table.is_autoincrement(&f.name),
		}
	}

	/// Adds a field `Field<N>` (the first free number from the field count
	/// with it, as DB4S counts) of type `ty`; returns its row.
	pub fn add_field(&mut self, ty: &str) -> usize {
		let mut n = self.table.fields.len() + 1;
		let name = loop {
			let name = format!("Field{n}");
			if self.table.find_field(&name).is_none() {
				break name;
			}
			n += 1;
		};
		let ty = if self.table.strict {
			strict_type(ty)
		} else {
			ty.to_owned()
		};
		self.table.fields.push(Field::new(name.clone(), ty));
		if !self.new {
			self.track.push(Track::added(name));
		}
		self.table.fields.len() - 1
	}

	/// Removes field `i` and its column from every constraint; its data
	/// goes with the rebuild.
	pub fn remove_field(&mut self, i: usize) {
		if i >= self.table.fields.len() {
			return;
		}
		let field = self.table.fields.remove(i);
		self.table.remove_column_from_constraints(&field.name);
		for t in &mut self.track {
			if t.new.as_deref() == Some(field.name.as_str()) {
				t.new = None;
			}
		}
		self.track.retain(|t| t.old.is_some() || t.new.is_some());
	}

	/// Moves field `i`; returns its new row.
	pub fn move_field(&mut self, i: usize, to: Move) -> usize {
		let n = self.table.fields.len();
		if i >= n {
			return i;
		}
		let at = match to {
			Move::Up => i.saturating_sub(1),
			Move::Down => (i + 1).min(n - 1),
			Move::Top => 0,
			Move::Bottom => n - 1,
		};
		let field = self.table.fields.remove(i);
		self.table.fields.insert(at, field);
		at
	}

	/// WITHOUT ROWID on or off (DB4S: needs a primary key without
	/// AUTOINCREMENT).
	pub fn set_without_rowid(&mut self, on: bool) -> Result<(), String> {
		if on && self.table.primary_key().is_none_or(|pk| pk.autoincrement) {
			return Err(String::from(NEEDS_PK_NO_AI));
		}
		self.table.without_rowid = on;
		Ok(())
	}

	/// STRICT on or off: the types switch lists (DB4S `setStrict`).
	pub fn set_strict(&mut self, on: bool) {
		self.table.strict = on;
		for f in &mut self.table.fields {
			f.ty = if on {
				strict_type(&f.ty)
			} else {
				plain_type(&f.ty)
			};
		}
	}

	/// The primary key's ON CONFLICT (DB4S: needs a primary key).
	pub fn set_conflict(&mut self, conflict: Option<Conflict>) -> Result<(), String> {
		match self.table.primary_key_mut() {
			Some(pk) => {
				pk.conflict = conflict;
				Ok(())
			},
			None if conflict.is_none() => Ok(()),
			None => Err(String::from(NEEDS_PK)),
		}
	}

	/// The constraints' indices of `kind` (0 keys, 1 foreign keys, 2
	/// checks), in order.
	pub fn of_kind(&self, kind: usize) -> Vec<usize> {
		self
			.table
			.constraints
			.iter()
			.enumerate()
			.filter(|(_, c)| {
				matches!(
					(kind, c),
					(0, Constraint::PrimaryKey(_) | Constraint::Unique(_))
						| (1, Constraint::ForeignKey(_))
						| (2, Constraint::Check(_))
				)
			})
			.map(|(i, _)| i)
			.collect()
	}

	/// Adds a primary key (`pk`) or unique key without columns.
	pub fn add_key(&mut self, pk: bool) -> Result<usize, String> {
		if pk && self.table.primary_key().is_some() {
			return Err(String::from(ONE_PK));
		}
		self.table.constraints.push(if pk {
			Constraint::PrimaryKey(PrimaryKey::default())
		} else {
			Constraint::Unique(UniqueKey::default())
		});
		Ok(self.table.constraints.len() - 1)
	}

	/// Turns key `ci` into a primary key (`pk`) or a unique key, keeping its
	/// name and columns.
	pub fn set_key_kind(&mut self, ci: usize, pk: bool) -> Result<(), String> {
		let Some(c) = self.table.constraints.get(ci) else {
			return Err(tr!("sqlite.dialogs_edit_table.that_key_isn_t_there").into_owned());
		};
		let (name, columns, is_pk) = match c {
			Constraint::PrimaryKey(k) => (k.name.clone(), k.columns.clone(), true),
			Constraint::Unique(k) => (k.name.clone(), k.columns.clone(), false),
			_ => return Err(tr!("sqlite.dialogs_edit_table.that_isn_t_a_key").into_owned()),
		};
		if is_pk == pk {
			return Ok(());
		}
		if pk && self.table.primary_key().is_some() {
			return Err(String::from(ONE_PK));
		}
		self.table.constraints[ci] = if pk {
			Constraint::PrimaryKey(PrimaryKey { name, columns, ..PrimaryKey::default() })
		} else {
			Constraint::Unique(UniqueKey { name, columns, conflict: None })
		};
		Ok(())
	}

	/// Sets the columns of key or foreign key `ci` (a key keeps the order
	/// and collation of columns it had).
	pub fn set_columns(&mut self, ci: usize, columns: &[String]) {
		let keep = |old: &[IndexedColumn]| -> Vec<IndexedColumn> {
			columns
				.iter()
				.map(|c| {
					old.iter()
						.find(|o| o.is_column(c))
						.cloned()
						.unwrap_or_else(|| IndexedColumn::column(c.clone()))
				})
				.collect()
		};
		match self.table.constraints.get_mut(ci) {
			Some(Constraint::PrimaryKey(k)) => k.columns = keep(&k.columns),
			Some(Constraint::Unique(k)) => k.columns = keep(&k.columns),
			Some(Constraint::ForeignKey(fk)) => fk.columns = columns.to_vec(),
			_ => {},
		}
	}

	/// Names constraint `ci`.
	pub fn set_constraint_name(&mut self, ci: usize, name: &str) {
		let slot = match self.table.constraints.get_mut(ci) {
			Some(Constraint::PrimaryKey(k)) => &mut k.name,
			Some(Constraint::Unique(k)) => &mut k.name,
			Some(Constraint::ForeignKey(k)) => &mut k.name,
			Some(Constraint::Check(k)) => &mut k.name,
			None => return,
		};
		name.clone_into(slot);
	}

	/// Removes constraint `ci`.
	pub fn remove_constraint(&mut self, ci: usize) {
		if ci < self.table.constraints.len() {
			self.table.constraints.remove(ci);
		}
	}

	/// Adds a foreign key without columns.
	pub fn add_fk(&mut self) -> usize {
		self
			.table
			.constraints
			.push(Constraint::ForeignKey(ForeignKey::default()));
		self.table.constraints.len() - 1
	}

	/// Points foreign key `ci` at `table` (`column` empty: its primary key)
	/// with `clauses`; `None` removes it (DB4S: an empty table removes the
	/// key).
	pub fn set_fk_target(&mut self, ci: usize, target: Option<(String, String, String)>) {
		match target {
			None => self.remove_constraint(ci),
			Some((table, column, clauses)) => {
				if let Some(Constraint::ForeignKey(fk)) = self.table.constraints.get_mut(ci) {
					fk.table = table;
					fk.target_columns = if column.is_empty() {
						Vec::new()
					} else {
						vec![column]
					};
					fk.clauses = clauses;
				}
			},
		}
	}

	/// Field `i`'s foreign key (the one on exactly that column) set to
	/// `target`, or removed with `None`.
	pub fn set_field_fk(&mut self, i: usize, target: Option<(String, String, String)>) {
		let Some(name) = self.table.fields.get(i).map(|f| f.name.clone()) else {
			return;
		};
		let at = self.table.constraints.iter().position(
			|c| matches!(c, Constraint::ForeignKey(fk) if fk.columns.len() == 1 && fk.columns[0].eq_ignore_ascii_case(&name)),
		);
		match (at, target) {
			(Some(ci), target) => self.set_fk_target(ci, target),
			(None, Some((table, column, clauses))) => {
				self
					.table
					.constraints
					.push(Constraint::ForeignKey(ForeignKey {
						columns: vec![name],
						table,
						target_columns: if column.is_empty() {
							Vec::new()
						} else {
							vec![column]
						},
						clauses,
						..ForeignKey::default()
					}));
			},
			(None, None) => {},
		}
	}

	/// Adds a check `Check<N>` (DB4S's numbering: the first free number
	/// from the count of checks plus one).
	pub fn add_check(&mut self) -> usize {
		let names: Vec<String> = self.table.checks().map(|c| c.name.clone()).collect();
		let mut n = names.len() + 1;
		let name = loop {
			let name = format!("Check{n}");
			if !names.contains(&name) {
				break name;
			}
			n += 1;
		};
		self
			.table
			.constraints
			.push(Constraint::Check(Check { name, expr: String::new() }));
		self.table.constraints.len() - 1
	}

	/// Sets check `ci`'s expression.
	pub fn set_check_expr(&mut self, ci: usize, expr: &str) {
		if let Some(Constraint::Check(c)) = self.table.constraints.get_mut(ci) {
			expr.clone_into(&mut c.expr);
		}
	}
}

/// Text columns other than the name never reach the name arm.
const fn unreachable_name() -> String {
	String::new()
}

// The dialog.

/// What Edit Table asks natively.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asked {
	/// Foreign keys are on and changes wait: write them first?
	SaveFirst(ObjectId),
	/// Remove field `.0` (named `.1`, its data goes)?
	RemoveField(usize, String),
	/// A notice to read (no answer needed).
	Notice,
}

/// Which tab shows, as world words name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
enum Tab {
	/// The fields.
	#[op("fields")]
	Fields,
	/// Keys, foreign keys and checks.
	#[op("constraints")]
	Constraints,
}

/// What a popover's result is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
	/// Field `.0`'s foreign key.
	FieldFk(usize),
	/// Constraint `.0`'s columns.
	Columns(usize),
	/// Foreign key constraint `.0`'s reference.
	FkRef(usize),
}

/// A popover's result.
pub(super) enum Picked {
	/// Chosen columns.
	Columns(Vec<String>),
	/// A foreign key's table, column and clauses, or none.
	Fk(Option<(String, String, String)>),
}

/// The dialog's controls.
struct Nodes {
	/// Table name.
	#[cfg(native)]
	name:     FieldHandle,
	/// Schema.
	schema:   SelectHandle<Tern, String>,
	/// WITHOUT ROWID.
	rowid:    CheckboxHandle,
	/// STRICT.
	strict:   CheckboxHandle,
	/// ON CONFLICT.
	conflict: SelectHandle<Tern, String>,
	/// The Fields tab.
	fields:   NodeId,
	/// The Constraints tab.
	cons:     NodeId,
	/// The field rows.
	rows:     NodeId,
	/// Field tools that need a selection: remove, top, up, down, bottom.
	tools:    [NodeId; 5],
	/// Key rows, foreign key rows, check rows.
	lists:    [NodeId; 3],
	/// Their Remove buttons.
	removes:  [NodeId; 3],
	/// The SQL preview.
	sql:      NodeId,
	/// Rule notices.
	notice:   NodeId,
	/// The notice's text.
	notice_t: NodeId,
}

/// An open Edit Table dialog.
pub(super) struct EditTable {
	/// The kit dialog.
	pub(super) handle: DialogHandle,
	/// The edited definition.
	model:             Model,
	/// The table edited (`None`: Create Table).
	original:          Option<ObjectId>,
	/// The savepoint Cancel reverts to.
	savepoint:         String,
	/// Foreign keys were on and turned off for the dialog.
	fk_restore:        bool,
	/// Schemata to choose from.
	#[cfg(native)]
	schemata:          Vec<String>,
	/// Collations (`PRAGMA collation_list`, with none).
	collations:        Vec<String>,
	/// Other tables of the schema and their columns (foreign key editor).
	tables:            Vec<(String, Vec<String>)>,
	/// The new field type (settings).
	default_type:      String,
	/// The selected field.
	selected:          Option<usize>,
	/// The selected constraint row of each list.
	chosen:            [Option<usize>; 3],
	/// The shown tab.
	tab:               Tab,
	/// The controls.
	n:                 Nodes,
	/// The notice shown.
	notice:            Option<String>,
	/// The phone's pages.
	ph:                phone::Ph,
}

/// The Back levels of block `id`'s schema pages (the phone), the database
/// `db` first; `None` while none show.
pub(super) fn phone_levels(app: &Tern, id: u64, db: String) -> Option<Vec<String>> {
	super::get::<EditTable>(app, id)
		.filter(|d| d.ph.root.is_some())
		.map(|d| phone::levels(db, d))
}

/// Up one of block `id`'s schema pages; false at the table page.
pub(super) fn phone_pop(app: &mut Tern, id: u64) -> bool {
	phone::pop(app, id)
}

/// Opens Create Table (`None`) or Modify Table for `table` on block `id`:
/// DB4S's foreign-key preparation first for an existing table.
pub(super) fn open(app: &mut Tern, id: u64, table: Option<ObjectId>) {
	let Some(view) = app.stage.sqlite(id).filter(|v| v.writable()) else {
		return;
	};
	let Some(obj) = table else {
		prepare(app, id, None, false);
		return;
	};
	if view.schema.table(&obj).is_none() {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			&tr!("sqlite.dialogs_edit_table.can_t_modify"),
			&tr!(
				"sqlite.dialogs_edit_table.no_table_is_called_obj",
				obj = stencil_i18n::Arg::display(&(obj))
			),
		);
		return;
	}
	super::query(app, id, Op::TableProbe, move |app: &mut Tern, id: u64, reply| {
		let (fk_on, dirty) = match reply {
			Reply::Table(TableReply::Probed { fk_on, dirty }) => (fk_on, dirty),
			other => {
				tracing::warn!(id, ?other, "the table probe got an unexpected reply");
				(false, false)
			},
		};
		if fk_on && dirty {
			super::ask_message(
				app,
				id,
				MessageBox {
					kind:     stencil_system::MessageKind::Question,
					title:    Some(tr!("sqlite.dialogs_edit_table.modify_table").into_owned()),
					message:  tr!("sqlite.dialogs_edit_table.editing_the_table_requires_to_save_all")
						.into_owned(),
					detail:   Some(
						tr!("sqlite.dialogs_edit_table.are_you_sure_you_want_to_save").into_owned(),
					),
					buttons:  vec![
						tr!("sqlite.dialogs_edit_table.save").into_owned(),
						tr!("sqlite.dialogs_edit_table.cancel").into_owned(),
					],
					default:  0,
					cancel:   Some(1),
					checkbox: None,
				},
				super::Asked::Table(Asked::SaveFirst(obj)),
			);
		} else {
			prepare(app, id, Some(obj), fk_on);
		}
	});
}

/// Sets the dialog's savepoint (writing pending changes and turning
/// foreign keys off first when `fk_on`), reads the collations, then opens
/// it.
fn prepare(app: &mut Tern, id: u64, table: Option<ObjectId>, fk_on: bool) {
	let savepoint = generate_savepoint_name("edittable");
	let op = Op::TableBegin { fk_on, savepoint: savepoint.clone() };
	super::query(app, id, op, move |app: &mut Tern, id: u64, reply| {
		let (failed, collations, schema) = match reply {
			Reply::Table(TableReply::Begun { failed, collations, schema }) => {
				(failed, collations, schema)
			},
			other => (
				Some(tr!(
					"sqlite.dialogs_edit_table.unexpected_reply_other",
					other = format!("{:?}", other)
				)),
				Vec::new(),
				Box::default(),
			),
		};
		if let Some(e) = failed {
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				&tr!("sqlite.dialogs_edit_table.can_t_edit_the_table"),
				&e,
			);
			return;
		}
		build(app, id, table, &schema, savepoint, fk_on, collations);
		super::refresh(app, id);
	});
}

/// The tables of `schema` in `objects` with their columns, `first` (the
/// edited table) leading.
fn fk_tables(schema: &Schema, in_schema: &str, first: &str) -> Vec<(String, Vec<String>)> {
	let mut out: Vec<(String, Vec<String>)> = schema.objects(in_schema).map_or_default(|o| {
		o.tables
			.values()
			.filter(|t| t.name != first)
			.map(|t| (t.name.clone(), t.fields.iter().map(|f| f.name.clone()).collect()))
			.collect()
	});
	out.sort_by_key(|(t, _)| t.to_lowercase());
	out
}

/// Builds and opens the dialog.
fn build(
	app: &mut Tern,
	id: u64,
	original: Option<ObjectId>,
	schema: &Schema,
	savepoint: String,
	fk_restore: bool,
	collations: Vec<String>,
) {
	let new = original.is_none();
	let in_schema = original
		.as_ref()
		.map_or_else(|| String::from("main"), |o| o.schema.clone());
	let table = original
		.as_ref()
		.and_then(|o| schema.table(o))
		.cloned()
		.unwrap_or_else(|| Table::new(""));
	let model = Model::new(table, &in_schema, new, Some(schema));
	let mut schemata: Vec<String> = schema.schemata.keys().cloned().collect();
	schemata.sort_by_key(|n| (n != "main", n != "temp", n.to_lowercase()));
	let tables = fk_tables(schema, &in_schema, &model.table.name);
	let title = match &original {
		Some(o) => {
			tr!("sqlite.dialogs_edit_table.edit_table_o", o = stencil_i18n::Arg::display(&(o)))
		},
		None => tr!("sqlite.dialogs_edit_table.create_table").into_owned(),
	};
	let tabs = vec![
		(String::from("fields"), tr!("sqlite.dialogs_edit_table.fields").into_owned()),
		(String::from("constraints"), tr!("sqlite.dialogs_edit_table.constraints").into_owned()),
	];
	let dialog = Dialog::<Tern>::new(title)
		.subtitle(if new {
			"Fields, keys and constraints of a new table"
		} else {
			"Changes rebuild the table; its data comes along"
		})
		.icon(Icon::Grid)
		.size(DialogSize::Lg)
		.tabs(tabs, "fields", move |app: &mut Tern, tab: &str| {
			set_tab(
				app,
				id,
				if tab == "constraints" {
					Tab::Constraints
				} else {
					Tab::Fields
				},
			);
		})
		.primary(
			if new {
				tr!("sqlite.dialogs_edit_table.create")
			} else {
				tr!("sqlite.dialogs_edit_table.save")
			},
			move |app: &mut Tern| accept(app, id),
		);
	let Some(handle) = super::open_dialog(app, id, dialog) else {
		return;
	};
	let default_type = app.session.settings.sqlite.default_field_type.clone();
	let from = original.as_ref().filter(|_| {
		app.session
			.pane(id)
			.and_then(crate::session::Pane::sqlite)
			.is_some_and(|b| b.area == crate::session::sqlite::Area::Browse)
	});
	let from = from.map(|o| o.name.clone());
	let ui = &mut app.ui;
	ui.add_class(handle.card, "sq-wide");
	ui.add_class(handle.card, "sq-et");
	let n = mount_body(ui, id, handle, &model, &schemata, &in_schema);
	let fully_parsed = model.table.fully_parsed || new;
	if !fully_parsed {
		ui!(ui, handle.body =>
			<div class="sq-callout"><i:warn/>
				<span>{tr!("sqlite.dialogs_edit_table.this_table_s_create_statement_couldn_t")}</span>
			</div>
		);
		let last = ui.children(handle.body).last().copied();
		if let Some(callout) = last {
			let first = ui.children(handle.body).first().copied();
			ui.insert_before(handle.body, callout, first);
		}
	}
	let mut d = EditTable {
		handle,
		model,
		original,
		savepoint,
		fk_restore,
		#[cfg(native)]
		schemata,
		collations,
		tables,
		default_type,
		selected: None,
		chosen: [None; 3],
		tab: Tab::Fields,
		n,
		notice: None,
		ph: phone::Ph::default(),
	};
	if crate::view::sqlite::phone_query::on(ui) {
		phone::mount(ui, &mut d, from);
	}
	render(ui, id, &d);
	if d.ph.root.is_none() {
		handle.focus_first(ui);
	}
	super::put(app, id, super::Open::Table(Box::new(d)));
	app.render();
}

/// Mounts the dialog's body.
fn mount_body(
	ui: &mut Ui<Tern>,
	id: u64,
	handle: DialogHandle,
	model: &Model,
	schemata: &[String],
	in_schema: &str,
) -> Nodes {
	let head = ui!(ui, handle.body => <div class="sq-et-head"/>);
	let [left, right] = form::columns(ui, head.root);
	let name_row = form::row(ui, left, &tr!("sqlite.dialogs_edit_table.name"));
	let name = Component::mount(
		TextField::<Tern>::default()
			.value(model.table.name.clone())
			.placeholder(tr!("sqlite.dialogs_edit_table.table_name"))
			.on_input(move |app: &mut Tern, v: &str| set_table_name(app, id, v)),
		ui,
		name_row.control,
	);
	#[cfg(wasm)]
	let _ = name;
	let schema_row = form::row(ui, left, &tr!("sqlite.dialogs_edit_table.schema"));
	let schema = Component::mount(
		Select::<Tern, String>::default()
			.options(
				schemata
					.iter()
					.map(|s| SelectOption::new(s.clone(), s.clone()))
					.collect(),
			)
			.value(in_schema.to_owned())
			.on_change(move |app: &mut Tern, s: &String| {
				let s = s.clone();
				update(app, id, move |d| {
					d.model.schema = s;
					Ok(())
				});
			}),
		ui,
		schema_row.control,
	);
	let opts = form::row(ui, right, &tr!("sqlite.dialogs_edit_table.options"));
	let rowid = Component::mount(
		Checkbox::<Tern>::default()
			.label(tr!("sqlite.dialogs_edit_table.without_rowid"))
			.checked(model.table.without_rowid)
			.title(
				"WITHOUT ROWID: the primary key is the storage key (needs a primary key without \
				 autoincrement)",
			)
			.on_change(move |app: &mut Tern, &on| {
				update(app, id, move |d| d.model.set_without_rowid(on));
			}),
		ui,
		opts.control,
	);
	let strict = Component::mount(
		Checkbox::<Tern>::default()
			.label(tr!("sqlite.dialogs_edit_table.strict"))
			.checked(model.table.strict)
			.title(tr!("sqlite.dialogs_edit_table.strict_values_must_match_the_column_types"))
			.on_change(move |app: &mut Tern, &on| {
				update(app, id, move |d| {
					d.model.set_strict(on);
					Ok(())
				});
			}),
		ui,
		opts.control,
	);
	let conflict_row = form::row(ui, right, &tr!("sqlite.dialogs_edit_table.on_conflict"));
	let mut conflicts = vec![
		SelectOption::new(String::new(), tr!("sqlite.dialogs_edit_table.default")).detail("ABORT"),
	];
	conflicts.extend(
		Conflict::ALL
			.iter()
			.map(|c| SelectOption::new(c.as_str().to_owned(), c.as_str())),
	);
	let current = model
		.table
		.primary_key()
		.and_then(|pk| pk.conflict)
		.map_or_default(|c| c.as_str().to_owned());
	let conflict = Component::mount(
		Select::<Tern, String>::default()
			.options(conflicts)
			.value(current)
			.on_change(move |app: &mut Tern, c: &String| {
				let c = Conflict::parse(c);
				update(app, id, move |d| d.model.set_conflict(c));
			}),
		ui,
		conflict_row.control,
	);
	let mut conflict_row = conflict_row;
	conflict_row.set_help(ui, Some("The primary key's ON CONFLICT"));
	let r = ui!(ui, handle.body =>
		<div class="sq-et-panes">
			<div ref=notice class="sq-callout sq-et-notice" role="alert" hidden="">
				<i:info/><span ref=notice_t/>
				<span class="acts"><button class="btn sm ghost" on:click={move |app: &mut Tern, _| notify(app, id, None)}>"OK"</button></span>
			</div>
			<section ref=fields class="sq-et-pane" aria-label={tr!("sqlite.dialogs_edit_table.fields")}>
				<div ref=field_tools class="sq-tools" aria-label={tr!("sqlite.dialogs_edit_table.fields")}>
					<button class="btn sm" title={tr!("sqlite.dialogs_edit_table.add_field")} on:click={move |app: &mut Tern, _| add_field(app, id)}><i:plus/>{tr!("sqlite.dialogs_edit_table.add")}</button>
					<button ref=remove class="btn sm ghost" title={tr!("sqlite.dialogs_edit_table.remove_the_selected_field")}
						on:click={move |app: &mut Tern, _| ask_remove(app, id)}><i:minus/>{tr!("sqlite.dialogs_edit_table.remove")}</button>
					<span class="sq-tool-div"/>
					<button ref=top class="icon-btn" title={tr!("sqlite.dialogs_edit_table.move_to_top")} aria-label={tr!("sqlite.dialogs_edit_table.move_to_top")}
						on:click={move |app: &mut Tern, _| move_selected(app, id, Move::Top)}><i:arrow-down class="flip"/></button>
					<button ref=up class="icon-btn" title={tr!("sqlite.dialogs_edit_table.move_up")} aria-label={tr!("sqlite.dialogs_edit_table.move_up")}
						on:click={move |app: &mut Tern, _| move_selected(app, id, Move::Up)}><i:chev-up/></button>
					<button ref=down class="icon-btn" title={tr!("sqlite.dialogs_edit_table.move_down")} aria-label={tr!("sqlite.dialogs_edit_table.move_down")}
						on:click={move |app: &mut Tern, _| move_selected(app, id, Move::Down)}><i:chev/></button>
					<button ref=bottom class="icon-btn" title={tr!("sqlite.dialogs_edit_table.move_to_bottom")} aria-label={tr!("sqlite.dialogs_edit_table.move_to_bottom")}
						on:click={move |app: &mut Tern, _| move_selected(app, id, Move::Bottom)}><i:arrow-down/></button>
					<span class="sq-sp"/>
					<span class="sq-hint">{tr!("sqlite.dialogs_edit_table.nn_not_null_pk_primary_key_ai")}</span>
				</div>
				<div ref=rows class="sq-lt sq-et-fields" role="grid" aria-label={tr!("sqlite.dialogs_edit_table.fields")}/>
			</section>
			<section ref=cons class="sq-et-pane" aria-label={tr!("sqlite.dialogs_edit_table.constraints")} hidden="">
				<div class="sq-et-group">
					<div ref=key_tools class="sq-tools" aria-label={tr!("sqlite.dialogs_edit_table.keys")}>
						<span class="sq-et-gt">{tr!("sqlite.dialogs_edit_table.keys")}</span>
						<span class="sq-sp"/>
						<button class="btn sm ghost" on:click={move |app: &mut Tern, _| add_key(app, id, true)}><i:key/>{tr!("sqlite.dialogs_edit_table.primary_key")}</button>
						<button class="btn sm ghost" on:click={move |app: &mut Tern, _| add_key(app, id, false)}><i:plus/>{tr!("sqlite.dialogs_edit_table.unique")}</button>
						<button ref=rm_key class="btn sm ghost" on:click={move |app: &mut Tern, _| remove_chosen(app, id, 0)}><i:minus/>{tr!("sqlite.dialogs_edit_table.remove")}</button>
					</div>
					<div ref=keys class="sq-lt sq-et-keys" role="grid" aria-label={tr!("sqlite.dialogs_edit_table.keys")}/>
				</div>
				<div class="sq-et-group">
					<div ref=fk_tools class="sq-tools" aria-label={tr!("sqlite.dialogs_edit_table.foreign_keys")}>
						<span class="sq-et-gt">{tr!("sqlite.dialogs_edit_table.foreign_keys")}</span>
						<span class="sq-sp"/>
						<button class="btn sm ghost" on:click={move |app: &mut Tern, _| add_fk(app, id)}><i:link/>{tr!("sqlite.dialogs_edit_table.foreign_key")}</button>
						<button ref=rm_fk class="btn sm ghost" on:click={move |app: &mut Tern, _| remove_chosen(app, id, 1)}><i:minus/>{tr!("sqlite.dialogs_edit_table.remove")}</button>
					</div>
					<div ref=fks class="sq-lt sq-et-fks" role="grid" aria-label={tr!("sqlite.dialogs_edit_table.foreign_keys")}/>
				</div>
				<div class="sq-et-group">
					<div ref=check_tools class="sq-tools" aria-label={tr!("sqlite.dialogs_edit_table.checks")}>
						<span class="sq-et-gt">{tr!("sqlite.dialogs_edit_table.checks")}</span>
						<span class="sq-sp"/>
						<button class="btn sm ghost" on:click={move |app: &mut Tern, _| add_check(app, id)}><i:check/>{tr!("sqlite.dialogs_edit_table.check")}</button>
						<button ref=rm_check class="btn sm ghost" on:click={move |app: &mut Tern, _| remove_chosen(app, id, 2)}><i:minus/>{tr!("sqlite.dialogs_edit_table.remove")}</button>
					</div>
					<div ref=checks class="sq-lt sq-et-checks" role="grid" aria-label={tr!("sqlite.dialogs_edit_table.checks")}/>
				</div>
			</section>
			<div class="sq-sql-label">"SQL"</div>
			<pre ref=sql class="sq-sql" aria-label={tr!("sqlite.dialogs_edit_table.create_statement")}/>
		</div>
	);
	for root in [r.field_tools, r.key_tools, r.fk_tools, r.check_tools] {
		Toolbar::attach(ui, root);
	}
	Nodes {
		#[cfg(native)]
		name,
		schema,
		rowid,
		strict,
		conflict,
		fields: r.fields,
		cons: r.cons,
		rows: r.rows,
		tools: [r.remove, r.top, r.up, r.down, r.bottom],
		lists: [r.keys, r.fks, r.checks],
		removes: [r.rm_key, r.rm_fk, r.rm_check],
		sql: r.sql,
		notice: r.notice,
		notice_t: r.notice_t,
	}
}

/// The grid columns of the field rows.
const FIELD_COLS: &str = "minmax(132px,1.3fr) 128px 30px 30px 30px 30px minmax(96px,1fr) \
                          minmax(96px,1fr) 118px minmax(150px,1.4fr)";

/// Redraws everything from the model, keeping focus where it was.
fn render(ui: &mut Ui<Tern>, id: u64, d: &EditTable) {
	let root = d.handle.card;
	let focus = focused_key(ui, root);
	render_fields(ui, id, d);
	render_constraints(ui, id, d);
	render_head(ui, d);
	if let Some(key) = focus {
		refocus(ui, root, &key);
	}
	phone::render(ui, id, d);
}

/// The preview, the head controls and the primary button.
fn render_head(ui: &mut Ui<Tern>, d: &EditTable) {
	ui.set_text(d.n.sql, &d.model.sql());
	d.n.rowid.set_state(ui, d.model.table.without_rowid);
	d.n.strict.set_state(ui, d.model.table.strict);
	let conflict = d
		.model
		.table
		.primary_key()
		.and_then(|pk| pk.conflict)
		.map_or_default(|c| c.as_str().to_owned());
	d.n.conflict.set_value(ui, Some(conflict));
	d.n.schema.set_value(ui, Some(d.model.schema.clone()));
	d.handle.set_primary_enabled(ui, d.model.valid());
	match &d.notice {
		Some(text) => {
			ui.set_text(d.n.notice_t, text);
			ui.remove_attr(d.n.notice, "hidden");
		},
		None => ui.set_attr(d.n.notice, "hidden", ""),
	}
	let n = d.model.table.fields.len();
	let sel = d.selected.filter(|&s| s < n);
	let [remove, top, up, down, bottom] = d.n.tools;
	ui.toggle_class(remove, "dis", sel.is_none());
	ui.toggle_class(top, "dis", sel.is_none_or(|s| s == 0));
	ui.toggle_class(up, "dis", sel.is_none_or(|s| s == 0));
	ui.toggle_class(down, "dis", sel.is_none_or(|s| s + 1 >= n));
	ui.toggle_class(bottom, "dis", sel.is_none_or(|s| s + 1 >= n));
	for (k, node) in d.n.removes.iter().enumerate() {
		ui.toggle_class(*node, "dis", d.chosen[k].is_none());
	}
	set_hidden(ui, d.n.fields, d.tab != Tab::Fields);
	set_hidden(ui, d.n.cons, d.tab != Tab::Constraints);
}

/// Shows or hides `node`.
fn set_hidden(ui: &mut Ui<Tern>, node: NodeId, hidden: bool) {
	if hidden {
		ui.set_attr(node, "hidden", "");
	} else {
		ui.remove_attr(node, "hidden");
	}
}

/// `node`'s `data-k`.
fn data_key(ui: &Ui<Tern>, node: NodeId) -> Option<String> {
	ui.attr(node, "data-k")
		.and_then(|v| v.text().map(std::borrow::Cow::into_owned))
}

/// The focused control's `data-k` under `root`.
fn focused_key(ui: &Ui<Tern>, root: NodeId) -> Option<String> {
	let f = ui.focused()?;
	std::iter::once(f)
		.chain(ui.ancestors(f))
		.take_while(|&n| n != root)
		.find_map(|n| data_key(ui, n))
}

/// Focuses the control marked `data-k=key` under `root` (or its first
/// focusable part).
fn refocus(ui: &mut Ui<Tern>, root: NodeId, key: &str) {
	let mut stack = vec![root];
	while let Some(n) = stack.pop() {
		if data_key(ui, n).as_deref() == Some(key) {
			let target = first_focusable(ui, n).unwrap_or(n);
			ui.focus(target);
			return;
		}
		stack.extend(ui.children(n).iter().rev().copied());
	}
}

/// `node` or its first descendant that takes focus (an input, button or
/// `tabindex`).
fn first_focusable(ui: &Ui<Tern>, node: NodeId) -> Option<NodeId> {
	let mut stack = vec![node];
	while let Some(n) = stack.pop() {
		let tag = ui.node(n).tag();
		let tabbable = ui
			.attr(n, "tabindex")
			.and_then(|t| t.text())
			.is_some_and(|t| t != "-1");
		if matches!(tag, Some(Tag::Input | Tag::Button | Tag::Textarea)) || tabbable {
			return Some(n);
		}
		stack.extend(ui.children(n).iter().rev().copied());
	}
	None
}

/// The field rows.
fn render_fields(ui: &mut Ui<Tern>, id: u64, d: &EditTable) {
	let list = d.n.rows;
	ui.clear_children(list);
	ui.style(list).var("--sq-cols", FIELD_COLS);
	ui!(ui, list =>
		<div class="sq-lt-head" role="row">
			<span>{tr!("sqlite.dialogs_edit_table.name")}</span><span>{tr!("sqlite.dialogs_edit_table.type")}</span>
			<span class="c" title={tr!("sqlite.dialogs_edit_table.not_null")}>"NN"</span><span class="c" title={tr!("sqlite.dialogs_edit_table.primary_key")}>"PK"</span>
			<span class="c" title={tr!("sqlite.dialogs_edit_table.autoincrement")}>"AI"</span><span class="c" title={tr!("sqlite.dialogs_edit_table.unique")}>"U"</span>
			<span>{tr!("sqlite.dialogs_edit_table.default")}</span><span>{tr!("sqlite.dialogs_edit_table.check")}</span><span>{tr!("sqlite.dialogs_edit_table.collation")}</span><span>{tr!("sqlite.dialogs_edit_table.foreign_key")}</span>
		</div>
	);
	if d.model.table.fields.is_empty() {
		Component::mount(
			Empty::<Tern>::default()
				.size(EmptySize::Inline)
				.skin(stencil_kit::EmptySkin { root: "sq-lt-empty", ..Default::default() })
				.body(tr!("sqlite.dialogs_edit_table.no_fields_yet_add_one_to_start")),
			ui,
			list,
		);
	}
	let strict = d.model.table.strict;
	for (i, f) in d.model.table.fields.iter().enumerate() {
		let on = d.selected == Some(i);
		let row = ui!(ui, list =>
			<div class="sq-lt-row" class:on={on} role="row" aria-selected={if on { "true" } else { "false" }}
				on:pointerdown={move |app: &mut Tern, _| select_quiet(app, id, i)}/>
		);
		let row = row.root;
		text_input(ui, id, row, i, Text::Name, &f.name, "name");
		// Type: a free combo, or STRICT's fixed list.
		let ty_cell = ui!(ui, row => <div class="sq-et-ty" data-k={format!("f{i}.type")}/>).root;
		if strict {
			Component::mount(
				Select::<Tern, String>::default()
					.options(
						DATATYPES_STRICT
							.iter()
							.map(|t| SelectOption::new((*t).to_owned(), *t))
							.collect(),
					)
					.value(strict_type(&f.ty))
					.sm(true)
					.on_change(move |app: &mut Tern, t: &String| set_text(app, id, i, Text::Type, t)),
				ui,
				ty_cell,
			);
		} else {
			let mut types: Vec<String> = DATATYPES.iter().map(|t| (*t).to_owned()).collect();
			if !f.ty.is_empty() && !types.iter().any(|t| t.eq_ignore_ascii_case(&f.ty)) {
				types.push(f.ty.clone());
			}
			Component::mount(
				Combo::<Tern>::default()
					.value(f.ty.clone())
					.suggestions(types)
					.sm(true)
					.placeholder(tr!("sqlite.dialogs_edit_table.none"))
					.on_change(move |app: &mut Tern, t: &str| set_text(app, id, i, Text::Type, t)),
				ui,
				ty_cell,
			);
		}
		for (flag, key, label) in [
			(Flag::NotNull, "Not null", tr!("sqlite.dialogs_edit_table.not_null")),
			(Flag::PrimaryKey, "Primary key", tr!("sqlite.dialogs_edit_table.primary_key")),
			(Flag::AutoIncrement, "Autoincrement", tr!("sqlite.dialogs_edit_table.autoincrement")),
			(Flag::Unique, "Unique", tr!("sqlite.dialogs_edit_table.unique")),
		] {
			let cell = ui!(ui, row => <div class="c" data-k={format!("f{i}.{key}")}/>).root;
			Component::mount(
				Checkbox::<Tern>::default()
					.aria_label(tr!(
						"sqlite.dialogs_edit_table.label_name",
						label = &label,
						name = &f.name
					))
					.title(label)
					.checked(d.model.flag(i, flag))
					.on_change(move |app: &mut Tern, &on| set_flag(app, id, i, flag, on)),
				ui,
				cell,
			);
		}
		text_input(
			ui,
			id,
			row,
			i,
			Text::Default,
			&f.default_value().map_or_default(default_shown),
			"NULL",
		);
		text_input(ui, id, row, i, Text::Check, f.check_expr().unwrap_or_default(), "");
		let coll_cell = ui!(ui, row => <div class="sq-et-coll" data-k={format!("f{i}.coll")}/>).root;
		let current = f.collation().unwrap_or_default().to_owned();
		let mut options: Vec<SelectOption<String>> = d
			.collations
			.iter()
			.map(|c| SelectOption::new(c.clone(), if c.is_empty() { "—" } else { c.as_str() }))
			.collect();
		if !d.collations.contains(&current) {
			options.push(
				SelectOption::new(current.clone(), current.clone())
					.detail(tr!("sqlite.dialogs_edit_table.not_registered")),
			);
		}
		Component::mount(
			Select::<Tern, String>::default()
				.options(options)
				.value(current)
				.sm(true)
				.on_change(move |app: &mut Tern, c: &String| set_text(app, id, i, Text::Collation, c)),
			ui,
			coll_cell,
		);
		let fk = d
			.model
			.table
			.foreign_key_for(&f.name)
			.map(ForeignKey::target_sql);
		let empty = fk.is_none();
		let pick = ui!(ui, row =>
			<button class="sq-pick" class:empty={empty} data-k={format!("f{i}.fk")}
				title={tr!("sqlite.dialogs_edit_table.choose_the_referenced_table_and_column")}
				on:click={move |app: &mut Tern, ev| open_field_fk(app, id, i, ev.current)}>
				<i:link/><span>{fk.unwrap_or_else(|| tr!("sqlite.dialogs_edit_table.none_2").into_owned())}</span>
			</button>
		);
		let _ = pick;
	}
}

/// A text cell of field `i` (`what`) committing on ⏎ or leaving it.
fn text_input(
	ui: &mut Ui<Tern>,
	id: u64,
	row: NodeId,
	i: usize,
	what: Text,
	value: &str,
	placeholder: &str,
) {
	let key = format!("f{i}.{what:?}");
	let input = ui!(ui, row =>
		<input class="sq-in" data-k={key} spellcheck="false" autocomplete="off"
			placeholder={placeholder.to_owned()} aria-label={format!("{what:?}")}
			on:keydown={move |app: &mut Tern, ev: &mut Event| {
				if ev.key == Some(Key::Enter) {
					let v = app.ui.input_value(ev.current).to_owned();
					ev.stop();
					ev.prevent();
					commit_text(app, id, i, what, &v, ev.current);
				}
			}}
			on:blur={move |app: &mut Tern, ev: &mut Event| {
				let v = app.ui.input_value(ev.current).to_owned();
				commit_text(app, id, i, what, &v, ev.current);
			}}
			on:focus={move |app: &mut Tern, _| select_quiet(app, id, i)}/>
	)
	.root;
	ui.toggle_class(input, "mono", matches!(what, Text::Default | Text::Check));
	ui.set_input_value(input, value);
}

/// The constraint lists.
fn render_constraints(ui: &mut Ui<Tern>, id: u64, d: &EditTable) {
	let model = &d.model;
	// Keys.
	let list = d.n.lists[0];
	ui.clear_children(list);
	ui.style(list)
		.var("--sq-cols", "minmax(150px,1.2fr) 140px minmax(110px,1fr) minmax(200px,2fr)");
	ui!(ui, list => <div class="sq-lt-head" role="row"><span>{tr!("sqlite.dialogs_edit_table.columns")}</span><span>{tr!("sqlite.dialogs_edit_table.type")}</span><span>{tr!("sqlite.dialogs_edit_table.name")}</span><span>"SQL"</span></div>);
	let keys = model.of_kind(0);
	if keys.is_empty() {
		Component::mount(
			Empty::<Tern>::default()
				.size(EmptySize::Inline)
				.skin(stencil_kit::EmptySkin { root: "sq-lt-empty", ..Default::default() })
				.body(tr!("sqlite.dialogs_edit_table.no_primary_key_or_unique_keys_over")),
			ui,
			list,
		);
	}
	for (row, &ci) in keys.iter().enumerate() {
		let c = &model.table.constraints[ci];
		let pk = matches!(c, Constraint::PrimaryKey(_));
		let r = constraint_row(ui, id, list, 0, row, d.chosen[0] == Some(row));
		columns_pick(ui, id, r, &c.columns().join(","), Target::Columns(ci), format!("k{row}.cols"));
		let cell = ui!(ui, r => <div data-k={format!("k{row}.type")}/>).root;
		Component::mount(
			Select::<Tern, bool>::default()
				.option(true, tr!("sqlite.dialogs_edit_table.primary_key"))
				.option(false, "Unique")
				.value(pk)
				.sm(true)
				.on_change(move |app: &mut Tern, pk: &bool| {
					let pk = *pk;
					update(app, id, move |d| d.model.set_key_kind(ci, pk));
				}),
			ui,
			cell,
		);
		name_input(ui, id, r, ci, c.name(), format!("k{row}.name"));
		ui!(ui, r => <span class="sq-sqlcell" title={c.sql()}>{c.sql()}</span>);
	}
	// Foreign keys.
	let list = d.n.lists[1];
	ui.clear_children(list);
	ui.style(list).var(
		"--sq-cols",
		"minmax(140px,1fr) minmax(100px,.8fr) minmax(180px,1.6fr) minmax(200px,2fr)",
	);
	ui!(ui, list => <div class="sq-lt-head" role="row"><span>{tr!("sqlite.dialogs_edit_table.columns")}</span><span>{tr!("sqlite.dialogs_edit_table.name")}</span><span>{tr!("sqlite.dialogs_edit_table.references")}</span><span>"SQL"</span></div>);
	let fks = model.of_kind(1);
	if fks.is_empty() {
		Component::mount(
			Empty::<Tern>::default()
				.size(EmptySize::Inline)
				.skin(stencil_kit::EmptySkin { root: "sq-lt-empty", ..Default::default() })
				.body(tr!("sqlite.dialogs_edit_table.no_foreign_keys")),
			ui,
			list,
		);
	}
	for (row, &ci) in fks.iter().enumerate() {
		let Constraint::ForeignKey(fk) = &model.table.constraints[ci] else {
			continue;
		};
		let c = &model.table.constraints[ci];
		let r = constraint_row(ui, id, list, 1, row, d.chosen[1] == Some(row));
		columns_pick(ui, id, r, &fk.columns.join(","), Target::Columns(ci), format!("fk{row}.cols"));
		name_input(ui, id, r, ci, &fk.name, format!("fk{row}.name"));
		let target = if fk.table.is_empty() {
			None
		} else {
			Some(fk.target_sql())
		};
		let empty = target.is_none();
		ui!(ui, r =>
			<button class="sq-pick" class:empty={empty} data-k={format!("fk{row}.ref")}
				on:click={move |app: &mut Tern, ev| open_fk_target(app, id, ci, ev.current)}>
				<i:link/><span>{target.unwrap_or_else(|| tr!("sqlite.dialogs_edit_table.choose").into_owned())}</span>
			</button>
		);
		ui!(ui, r => <span class="sq-sqlcell" title={c.sql()}>{c.sql()}</span>);
	}
	// Checks.
	let list = d.n.lists[2];
	ui.clear_children(list);
	ui.style(list)
		.var("--sq-cols", "minmax(220px,2fr) minmax(100px,.8fr) minmax(200px,2fr)");
	ui!(ui, list => <div class="sq-lt-head" role="row"><span>{tr!("sqlite.dialogs_edit_table.check")}</span><span>{tr!("sqlite.dialogs_edit_table.name")}</span><span>"SQL"</span></div>);
	let checks = model.of_kind(2);
	if checks.is_empty() {
		Component::mount(
			Empty::<Tern>::default()
				.size(EmptySize::Inline)
				.skin(stencil_kit::EmptySkin { root: "sq-lt-empty", ..Default::default() })
				.body(tr!("sqlite.dialogs_edit_table.no_table_checks")),
			ui,
			list,
		);
	}
	for (row, &ci) in checks.iter().enumerate() {
		let Constraint::Check(check) = &model.table.constraints[ci] else {
			continue;
		};
		let c = &model.table.constraints[ci];
		let r = constraint_row(ui, id, list, 2, row, d.chosen[2] == Some(row));
		let expr = ui!(ui, r =>
			<input class="sq-in mono" data-k={format!("c{row}.expr")} spellcheck="false" placeholder={tr!("sqlite.dialogs_edit_table.expression")}
				aria-label={tr!("sqlite.dialogs_edit_table.check_expression")}
				on:keydown={move |app: &mut Tern, ev: &mut Event| {
					if ev.key == Some(Key::Enter) {
						let v = app.ui.input_value(ev.current).to_owned();
						update(app, id, move |d| { d.model.set_check_expr(ci, &v); Ok(()) });
					}
				}}
				on:blur={move |app: &mut Tern, ev: &mut Event| {
					let v = app.ui.input_value(ev.current).to_owned();
					update_light(app, id, move |d| d.model.set_check_expr(ci, &v));
				}}/>
		)
		.root;
		ui.set_input_value(expr, &check.expr);
		name_input(ui, id, r, ci, &check.name, format!("c{row}.name"));
		ui!(ui, r => <span class="sq-sqlcell" title={c.sql()}>{c.sql()}</span>);
	}
}

/// A row of constraint list `kind` that selects itself on a press.
fn constraint_row(
	ui: &mut Ui<Tern>,
	id: u64,
	list: NodeId,
	kind: usize,
	row: usize,
	on: bool,
) -> NodeId {
	ui!(ui, list =>
		<div class="sq-lt-row" class:on={on} role="row"
			on:pointerdown={move |app: &mut Tern, _| choose(app, id, kind, row)}/>
	)
	.root
}

/// A constraint's columns as a button opening the column picker.
fn columns_pick(
	ui: &mut Ui<Tern>,
	id: u64,
	row: NodeId,
	columns: &str,
	target: Target,
	key: String,
) {
	let empty = columns.is_empty();
	ui!(ui, row =>
		<button class="sq-pick" class:empty={empty} data-k={key} title={tr!("sqlite.dialogs_edit_table.choose_the_columns")}
			on:click={move |app: &mut Tern, ev| open_columns(app, id, target, ev.current)}>
			<i:columns/><span>{if empty { tr!("sqlite.dialogs_edit_table.choose").into_owned() } else { columns.to_owned() }}</span>
		</button>
	);
}

/// A constraint's name input.
fn name_input(ui: &mut Ui<Tern>, id: u64, row: NodeId, ci: usize, name: &str, key: String) {
	let input = ui!(ui, row =>
		<input class="sq-in" data-k={key} spellcheck="false" placeholder={tr!("sqlite.dialogs_edit_table.unnamed")} aria-label={tr!("sqlite.dialogs_edit_table.constraint_name")}
			on:keydown={move |app: &mut Tern, ev: &mut Event| {
				if ev.key == Some(Key::Enter) {
					let v = app.ui.input_value(ev.current).to_owned();
					update(app, id, move |d| { d.model.set_constraint_name(ci, v.trim()); Ok(()) });
				}
			}}
			on:blur={move |app: &mut Tern, ev: &mut Event| {
				let v = app.ui.input_value(ev.current).to_owned();
				update_light(app, id, move |d| d.model.set_constraint_name(ci, v.trim()));
			}}/>
	)
	.root;
	ui.set_input_value(input, name);
}

// Changes.

/// Applies `change` to block `id`'s dialog and redraws it; an `Err` shows
/// as the notice (the change didn't happen).
fn update(app: &mut Tern, id: u64, change: impl FnOnce(&mut EditTable) -> Result<(), String>) {
	super::with::<EditTable, _>(app, id, |ui, d| {
		d.notice = change(d).err();
		render(ui, id, d);
	});
	app.render();
}

/// Applies `change` without redrawing the lists (a text that was just
/// typed): the preview and the constraint lists follow.
fn update_light(app: &mut Tern, id: u64, change: impl FnOnce(&mut EditTable)) {
	super::with::<EditTable, _>(app, id, |ui, d| {
		change(d);
		d.notice = None;
		render_head(ui, d);
	});
	app.render();
}

/// Shows `text` as the dialog's notice (DB4S's information boxes), or
/// hides it.
fn notify(app: &mut Tern, id: u64, text: Option<String>) {
	super::with::<EditTable, _>(app, id, |ui, d| {
		d.notice = text;
		render_head(ui, d);
	});
	app.render();
}

/// The name typed.
fn set_table_name(app: &mut Tern, id: u64, name: &str) {
	let name = name.to_owned();
	update_light(app, id, move |d| d.model.set_name(&name));
}

/// Shows tab `tab`.
fn set_tab(app: &mut Tern, id: u64, tab: Tab) {
	super::close_popover(app, id);
	super::with::<EditTable, _>(app, id, |ui, d| {
		d.tab = tab;
		if let Some(tabs) = &d.handle.tabs {
			tabs.set_value(
				ui,
				if tab == Tab::Constraints {
					"constraints"
				} else {
					"fields"
				},
			);
		}
		render(ui, id, d);
	});
	app.render();
}

/// Marks row `at` of `list` selected (the others not), without redrawing
/// it: a press on a control inside the row keeps its target.
fn mark_row(ui: &mut Ui<Tern>, list: NodeId, at: usize) {
	let rows: Vec<NodeId> = ui
		.children(list)
		.iter()
		.copied()
		.filter(|&r| ui.has_class(r, "sq-lt-row"))
		.collect();
	for (k, r) in rows.into_iter().enumerate() {
		ui.toggle_class(r, "on", k == at);
		ui.set_attr(r, "aria-selected", if k == at { "true" } else { "false" });
	}
}

/// Selects field row `i` (a press in it, focus moving into it).
fn select_quiet(app: &mut Tern, id: u64, i: usize) {
	super::with::<EditTable, _>(app, id, |ui, d| {
		if d.selected == Some(i) {
			return;
		}
		d.selected = Some(i);
		mark_row(ui, d.n.rows, i);
		render_head(ui, d);
	});
	app.render();
}

/// Chooses row `row` of constraint list `kind`.
fn choose(app: &mut Tern, id: u64, kind: usize, row: usize) {
	super::with::<EditTable, _>(app, id, |ui, d| {
		if d.chosen[kind] == Some(row) {
			return;
		}
		d.chosen[kind] = Some(row);
		mark_row(ui, d.n.lists[kind], row);
		render_head(ui, d);
	});
	app.render();
}

/// A text cell committed: applies it, or puts the old text back with the
/// rule's message.
fn commit_text(app: &mut Tern, id: u64, i: usize, what: Text, value: &str, input: NodeId) {
	let Some(d) = super::get::<EditTable>(app, id) else {
		return;
	};
	let Some(f) = d.model.table.fields.get(i) else {
		return;
	};
	let before = match what {
		Text::Name => f.name.clone(),
		Text::Type => f.ty.clone(),
		Text::Default => f.default_value().map_or_default(default_shown),
		Text::Check => f.check_expr().unwrap_or_default().to_owned(),
		Text::Collation => f.collation().unwrap_or_default().to_owned(),
	};
	if before == value {
		return;
	}
	let value = value.to_owned();
	super::with::<EditTable, _>(app, id, |ui, d| {
		match d.model.set_text(i, what, &value) {
			Ok(shown) => {
				d.notice = None;
				if shown != value {
					ui.set_input_value(input, &shown);
				}
				if what == Text::Name {
					render_constraints(ui, id, d);
				}
			},
			Err(message) => {
				d.notice = Some(message);
				ui.set_input_value(input, &before);
			},
		}
		render_head(ui, d);
	});
	app.render();
}

/// A type or collation picked (no redraw: the control shows it).
fn set_text(app: &mut Tern, id: u64, i: usize, what: Text, value: &str) {
	let value = value.to_owned();
	update_light(app, id, move |d| {
		let _ = d.model.set_text(i, what, &value);
	});
}

/// A checkbox of field `i` changed: for an existing table, NOT NULL,
/// AUTOINCREMENT and UNIQUE first check the data (DB4S's queries).
fn set_flag(app: &mut Tern, id: u64, i: usize, flag: Flag, on: bool) {
	let Some(d) = super::get::<EditTable>(app, id) else {
		return;
	};
	let Some(field) = d.model.table.fields.get(i).map(|f| f.name.clone()) else {
		return;
	};
	let data_flag = match flag {
		Flag::NotNull => Some(DataFlag::NotNull),
		Flag::AutoIncrement => Some(DataFlag::AutoIncrement),
		Flag::Unique => Some(DataFlag::Unique),
		Flag::PrimaryKey => None,
	};
	let check = match (&d.original, on, data_flag) {
		(Some(table), true, Some(data_flag)) => {
			// Only columns the table had before carry data.
			let old = d
				.model
				.track
				.iter()
				.find(|t| t.new.as_deref() == Some(field.as_str()))
				.and_then(|t| t.old.clone());
			let rowid = app
				.stage
				.sqlite(id)
				.and_then(|v| v.schema.table(table).map(Table::rowid_columns))
				.and_then(|c| c.into_iter().next())
				.unwrap_or_else(|| String::from("_rowid_"));
			old.map(|old| (table.clone(), old, rowid, data_flag))
		},
		_ => None,
	};
	let Some((table, column, rowid, data_flag)) = check else {
		update(app, id, move |d| {
			d.model.set_flag(i, flag, on);
			Ok(())
		});
		return;
	};
	let op = Op::DataCheck { table, column, rowid, flag: data_flag };
	super::query(app, id, op, move |app: &mut Tern, id: u64, reply| {
		let verdict = match reply {
			Reply::Table(TableReply::Checked(verdict)) => verdict,
			other => Err(tr!(
				"sqlite.dialogs_edit_table.unexpected_reply_other",
				other = format!("{:?}", other)
			)),
		};
		update(app, id, move |d| {
			verdict?;
			d.model.set_flag(i, flag, on);
			Ok(())
		});
	});
}

/// Add field: `Field<N>` of the settings' default type, selected, its
/// name ready to type.
fn add_field(app: &mut Tern, id: u64) {
	update(app, id, |d| {
		let ty = d.default_type.clone();
		let i = d.model.add_field(&ty);
		d.selected = Some(i);
		d.tab = Tab::Fields;
		Ok(())
	});
	super::with::<EditTable, _>(app, id, |ui, d| {
		if let Some(i) = d.selected {
			refocus(ui, d.n.rows, &format!("f{i}.Name"));
			if let Some(f) = ui.focused() {
				ui.select_input(f);
			}
		}
	});
	app.render();
}

/// Remove field: for an existing table asks first (its data goes).
fn ask_remove(app: &mut Tern, id: u64) {
	let Some(d) = super::get::<EditTable>(app, id) else {
		return;
	};
	let Some(i) = d.selected.filter(|&i| i < d.model.table.fields.len()) else {
		return;
	};
	let name = d.model.table.fields[i].name.clone();
	if d.model.new {
		remove_field(app, id, i);
		return;
	}
	super::ask_message(
		app,
		id,
		MessageBox {
			kind:     stencil_system::MessageKind::Warning,
			title:    Some(tr!("sqlite.dialogs_edit_table.remove_field").into_owned()),
			message:  tr!(
				"sqlite.dialogs_edit_table.are_you_sure_you_want_to_delete",
				name = stencil_i18n::Arg::display(&(name))
			),
			detail:   Some(
				tr!("sqlite.dialogs_edit_table.all_data_currently_stored_in_this_field").into_owned(),
			),
			buttons:  vec![
				tr!("sqlite.dialogs_edit_table.delete").into_owned(),
				tr!("sqlite.dialogs_edit_table.cancel").into_owned(),
			],
			default:  1,
			cancel:   Some(1),
			checkbox: None,
		},
		super::Asked::Table(Asked::RemoveField(i, name)),
	);
}

/// Removes field `i`.
fn remove_field(app: &mut Tern, id: u64, i: usize) {
	update(app, id, |d| {
		d.model.remove_field(i);
		let n = d.model.table.fields.len();
		d.selected = (n > 0).then(|| i.min(n - 1));
		Ok(())
	});
}

/// Moves the selected field.
fn move_selected(app: &mut Tern, id: u64, to: Move) {
	update(app, id, |d| {
		if let Some(i) = d.selected {
			d.selected = Some(d.model.move_field(i, to));
		}
		Ok(())
	});
}

/// Adds a primary key (`pk`) or unique key.
fn add_key(app: &mut Tern, id: u64, pk: bool) {
	update(app, id, |d| {
		d.model.add_key(pk)?;
		d.chosen[0] = Some(d.model.of_kind(0).len() - 1);
		Ok(())
	});
}

/// Adds a foreign key.
fn add_fk(app: &mut Tern, id: u64) {
	update(app, id, |d| {
		d.model.add_fk();
		d.chosen[1] = Some(d.model.of_kind(1).len() - 1);
		Ok(())
	});
}

/// Adds a check.
fn add_check(app: &mut Tern, id: u64) {
	update(app, id, |d| {
		d.model.add_check();
		d.chosen[2] = Some(d.model.of_kind(2).len() - 1);
		Ok(())
	});
}

/// Removes the chosen row of constraint list `kind`.
fn remove_chosen(app: &mut Tern, id: u64, kind: usize) {
	update(app, id, |d| {
		let rows = d.model.of_kind(kind);
		if let Some(&ci) = d.chosen[kind].and_then(|r| rows.get(r)) {
			d.model.remove_constraint(ci);
			let left = rows.len() - 1;
			d.chosen[kind] = d.chosen[kind].filter(|_| left > 0).map(|r| r.min(left - 1));
		}
		Ok(())
	});
}

/// Opens the column picker for `target` under `anchor`.
fn open_columns(app: &mut Tern, id: u64, target: Target, anchor: NodeId) {
	let Some(d) = super::get::<EditTable>(app, id) else {
		return;
	};
	let Target::Columns(ci) = target else {
		return;
	};
	let all: Vec<String> = d
		.model
		.table
		.fields
		.iter()
		.map(|f| f.name.clone())
		.collect();
	let selected: Vec<String> = d
		.model
		.table
		.constraints
		.get(ci)
		.map_or_default(|c| c.columns().into_iter().map(str::to_owned).collect());
	let card = d.handle.card;
	select_items::open_items(app, id, card, anchor, all, selected, target);
}

/// The tables the foreign key editor offers: the edited table (as it is
/// now) first, then the schema's others.
fn editor_tables(d: &EditTable) -> Vec<(String, Vec<String>)> {
	let mut tables = vec![(
		d.model.table.name.clone(),
		d.model
			.table
			.fields
			.iter()
			.map(|f| f.name.clone())
			.collect(),
	)];
	tables.extend(
		d.tables
			.iter()
			.filter(|(t, _)| *t != d.model.table.name)
			.cloned(),
	);
	tables
}

/// A foreign key's table, column and clauses for the editor.
fn current_of(fk: Option<&ForeignKey>) -> (String, String, String) {
	fk.map_or_default(|fk| {
		(fk.table.clone(), fk.target_columns.first().cloned().unwrap_or_default(), fk.clauses.clone())
	})
}

/// Opens the foreign key editor for field `i`.
fn open_field_fk(app: &mut Tern, id: u64, i: usize, anchor: NodeId) {
	let Some(d) = super::get::<EditTable>(app, id) else {
		return;
	};
	let Some(f) = d.model.table.fields.get(i) else {
		return;
	};
	let current = current_of(d.model.table.foreign_key_for(&f.name));
	let (card, tables) = (d.handle.card, editor_tables(d));
	select_items::open_fk(app, id, card, anchor, tables, current, Target::FieldFk(i));
}

/// Opens the foreign key editor for foreign key constraint `ci`.
fn open_fk_target(app: &mut Tern, id: u64, ci: usize, anchor: NodeId) {
	let Some(d) = super::get::<EditTable>(app, id) else {
		return;
	};
	let fk = match d.model.table.constraints.get(ci) {
		Some(Constraint::ForeignKey(fk)) => Some(fk),
		_ => None,
	};
	let current = current_of(fk);
	let (card, tables) = (d.handle.card, editor_tables(d));
	select_items::open_fk(app, id, card, anchor, tables, current, Target::FkRef(ci));
}

/// A popover's result.
pub(super) fn picked(app: &mut Tern, id: u64, target: Target, picked: Picked) {
	update(app, id, move |d| {
		match (target, picked) {
			(Target::Columns(ci), Picked::Columns(columns)) => d.model.set_columns(ci, &columns),
			(Target::FieldFk(i), Picked::Fk(key)) => d.model.set_field_fk(i, key),
			(Target::FkRef(ci), Picked::Fk(key)) => {
				d.model.set_fk_target(ci, key);
				d.chosen[1] = None;
			},
			_ => {},
		}
		Ok(())
	});
}

// Accept and cancel.

/// Save / Create: creates the table, or rebuilds it with the tracking.
pub(super) fn accept(app: &mut Tern, id: u64) {
	super::close_popover(app, id);
	let Some(d) = super::get::<EditTable>(app, id) else {
		return;
	};
	if !d.model.valid() {
		let text = if d.model.table.name.trim().is_empty() {
			"The table needs a name."
		} else {
			"The table needs at least one field."
		};
		notify(app, id, Some(String::from(text)));
		return;
	}
	let model = &d.model;
	let name = ObjectId::new(model.schema.clone(), model.table.name.clone());
	let commit = TableCommit {
		original:   d.original.clone(),
		create:     model.sql(),
		schema:     model.schema.clone(),
		table:      model.table.clone(),
		tracking:   model.tracking(),
		fk_restore: d.fk_restore,
	};
	let handle = d.handle;
	handle.set_busy(&mut app.ui, true);
	handle.set_error(&mut app.ui, None);
	let op = Op::TableCommit(Box::new(commit));
	super::query(app, id, op, move |app: &mut Tern, id: u64, reply| {
		let (result, warning) = match reply {
			Reply::Table(TableReply::Committed { result, warning }) => (result, warning),
			other => (
				Err(tr!(
					"sqlite.dialogs_edit_table.unexpected_reply_other",
					other = format!("{:?}", other)
				)),
				None,
			),
		};
		match result {
			Ok(altered) => {
				super::close(app, id);
				let (title, detail) = match &altered {
					None => ("Created table", name.to_string()),
					Some(_) => ("Modified table", name.to_string()),
				};
				stencil_kit::toast_level(&mut app.ui, ToastLevel::Success, title, &detail);
				if let Some(text) = altered.as_ref().and_then(Altered::message) {
					notice_box(app, id, MessageKind::Warning, &text);
				}
				if let Some(text) = warning {
					notice_box(app, id, MessageKind::Warning, &text);
				}
				super::refresh(app, id);
			},
			Err(message) => super::error(app, id, Some(&message)),
		}
	});
}

/// Shows `text` in a native message box (DB4S's warnings after the
/// dialog).
fn notice_box(app: &mut Tern, id: u64, kind: stencil_system::MessageKind, text: &str) {
	super::ask_message(
		app,
		id,
		MessageBox {
			kind,
			title: Some(tr!("sqlite.dialogs_edit_table.edit_table").into_owned()),
			message: text.to_owned(),
			detail: None,
			buttons: vec![tr!("sqlite.dialogs_edit_table.ok").into_owned()],
			default: 0,
			cancel: Some(0),
			checkbox: None,
		},
		super::Asked::Table(Asked::Notice),
	);
}

/// Cancel: back to the savepoint the dialog set (and DB4S's foreign key
/// check when it turned them off).
pub(super) fn cancelled(app: &mut Tern, id: u64, d: &EditTable) {
	let op = Op::TableCancel {
		savepoint:  d.savepoint.clone(),
		schema:     d.model.schema.clone(),
		fk_restore: d.fk_restore,
	};
	super::query(app, id, op, |app: &mut Tern, id: u64, reply| {
		let warning = match reply {
			Reply::Table(TableReply::Cancelled(warning)) => warning,
			other => Some(tr!(
				"sqlite.dialogs_edit_table.unexpected_reply_other",
				other = format!("{:?}", other)
			)),
		};
		if let Some(text) = warning {
			notice_box(app, id, MessageKind::Warning, &text);
		}
		super::refresh(app, id);
	});
}

/// A native question Edit Table asked, answered.
pub(super) fn answer(app: &mut Tern, id: u64, asked: Asked, result: &DialogResult) {
	let DialogResult::Message { button, .. } = result else {
		return;
	};
	match asked {
		Asked::SaveFirst(table) if *button == 0 => prepare(app, id, Some(table), true),
		Asked::RemoveField(i, name) if *button == 0 => {
			let same = super::get::<EditTable>(app, id)
				.is_some_and(|d| d.model.table.fields.get(i).is_some_and(|f| f.name == name));
			if same {
				remove_field(app, id, i);
			}
		},
		_ => {},
	}
}

/// The dialog's `state`.
pub(super) fn state(d: &EditTable) -> serde_json::Value {
	let t = &d.model.table;
	serde_json::json!({
		"table": d.original.as_ref().map(ToString::to_string),
		"new": d.model.new,
		"name": t.name,
		"schema": d.model.schema,
		"without_rowid": t.without_rowid,
		"strict": t.strict,
		"conflict": t.primary_key().and_then(|pk| pk.conflict).map(Conflict::as_str),
		"tab": if d.tab == Tab::Constraints { "constraints" } else { "fields" },
		"selected": d.selected,
		"fields": t.fields.iter().enumerate().map(|(i, f)| serde_json::json!({
			"name": f.name,
			"type": f.ty,
			"not_null": d.model.flag(i, Flag::NotNull),
			"pk": d.model.flag(i, Flag::PrimaryKey),
			"ai": d.model.flag(i, Flag::AutoIncrement),
			"unique": d.model.flag(i, Flag::Unique),
			"default": f.default_value(),
			"check": f.check_expr(),
			"collation": f.collation(),
			"fk": t.foreign_key_for(&f.name).map(ForeignKey::target_sql),
		})).collect::<Vec<_>>(),
		"constraints": t.constraints.iter().map(Constraint::sql).collect::<Vec<_>>(),
		"track": d.model.tracking().iter().map(|t| serde_json::json!([t.old, t.new])).collect::<Vec<_>>(),
		"notice": d.notice,
		"valid": d.model.valid(),
		"sql": d.model.sql(),
		"fk_restore": d.fk_restore,
	})
}

/// Column names as one comma-separated word (`a,b`); empty names are left
/// out.
#[cfg(native)]
#[derive(Clone, Debug, PartialEq, Eq)]
struct Columns(Vec<String>);

#[cfg(native)]
impl FromStr for Columns {
	type Err = Infallible;

	fn from_str(word: &str) -> Result<Self, Infallible> {
		Ok(Self(
			word
				.split(',')
				.filter(|c| !c.is_empty())
				.map(str::to_owned)
				.collect(),
		))
	}
}

#[cfg(native)]
impl fmt::Display for Columns {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(&self.0.join(","))
	}
}

#[cfg(native)]
impl Arg for Columns {}

/// A foreign key's target as world words name it.
#[cfg(native)]
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
enum FkTarget {
	/// No foreign key.
	#[op("none")]
	None,
	/// A table (its primary key).
	#[op("{table}")]
	Table(String),
	/// A table's column, then clauses (`ON DELETE CASCADE`).
	#[op("{table} {column} {clauses...}")]
	Column {
		/// The table.
		table:   String,
		/// Its column.
		column:  String,
		/// The clauses after it (the rest of the line).
		clauses: String,
	},
}

#[cfg(native)]
impl FkTarget {
	/// The table, column and clauses it names, or none.
	fn key(self) -> Option<(String, String, String)> {
		match self {
			Self::None => None,
			Self::Table(table) => Some((table, String::new(), String::new())),
			Self::Column { table, column, clauses } => Some((table, column, clauses)),
		}
	}
}

/// A primary key's `ON CONFLICT` action as world words name it.
#[cfg(native)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
enum Resolution {
	/// None given.
	#[op("none")]
	None,
	/// `ROLLBACK`.
	#[op("rollback")]
	Rollback,
	/// `ABORT`.
	#[op("abort")]
	Abort,
	/// `FAIL`.
	#[op("fail")]
	Fail,
	/// `IGNORE`.
	#[op("ignore")]
	Ignore,
	/// `REPLACE`.
	#[op("replace")]
	Replace,
}

#[cfg(native)]
impl Resolution {
	/// The action it names.
	const fn conflict(self) -> Option<Conflict> {
		match self {
			Self::None => None,
			Self::Rollback => Some(Conflict::Rollback),
			Self::Abort => Some(Conflict::Abort),
			Self::Fail => Some(Conflict::Fail),
			Self::Ignore => Some(Conflict::Ignore),
			Self::Replace => Some(Conflict::Replace),
		}
	}
}

/// The dialog's world words: the words after `sqlite dialogs` while it is
/// open. Fields, keys, foreign keys and checks are numbered from 1, each in
/// its own list.
#[cfg(native)]
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
enum Verb {
	/// Names the table (the rest of the line).
	#[op("name {name...}")]
	Name(String),
	/// Picks the schema the table goes into.
	#[op("schema {schema}")]
	Schema(String),
	/// Turns WITHOUT ROWID on or off.
	#[op("without-rowid {on}")]
	WithoutRowid(OnOff),
	/// Turns STRICT on or off.
	#[op("strict {on}")]
	Strict(OnOff),
	/// Sets the primary key's `ON CONFLICT` action.
	#[op("conflict {action}")]
	Conflict(Resolution),
	/// Shows a tab.
	#[op("tab {tab}")]
	Tab(Tab),
	/// Adds a field.
	#[op("add-field")]
	AddField,
	/// Removes a field.
	#[op("remove-field {row}")]
	RemoveField(NonZero<usize>),
	/// Moves a field.
	#[op("move-field {row} {to}")]
	MoveField(NonZero<usize>, Move),
	/// Selects a field.
	#[op("select {row}")]
	Select(NonZero<usize>),
	/// Turns a field's checkbox on or off.
	#[op("field {row} {flag} {on}")]
	FieldFlag(NonZero<usize>, Flag, OnOff),
	/// Sets a field's foreign key (the rest of the line).
	#[op("field {row} fk {target...}")]
	FieldFk(NonZero<usize>, FkTarget),
	/// Types a field's text column (the rest of the line).
	#[op("field {row} {column} {value...}")]
	FieldText(NonZero<usize>, Text, String),
	/// Adds a primary key.
	#[op("add-pk")]
	AddPk,
	/// Adds a unique key.
	#[op("add-unique")]
	AddUnique,
	/// Adds a foreign key.
	#[op("add-fk")]
	AddFk,
	/// Adds a check.
	#[op("add-check")]
	AddCheck,
	/// Sets a key's columns.
	#[op("key {row} columns {columns}")]
	KeyColumns(NonZero<usize>, Columns),
	/// Makes a key the primary key.
	#[op("key {row} kind pk")]
	KeyPk(NonZero<usize>),
	/// Makes a key a unique key.
	#[op("key {row} kind unique")]
	KeyUnique(NonZero<usize>),
	/// Names a key (the rest of the line).
	#[op("key {row} name {name...}")]
	KeyName(NonZero<usize>, String),
	/// Removes a key.
	#[op("remove-key {row}")]
	RemoveKey(NonZero<usize>),
	/// Sets a foreign key's columns.
	#[op("fk {row} columns {columns}")]
	FkColumns(NonZero<usize>, Columns),
	/// Sets what a foreign key references (the rest of the line).
	#[op("fk {row} references {target...}")]
	FkReferences(NonZero<usize>, FkTarget),
	/// Names a foreign key (the rest of the line).
	#[op("fk {row} name {name...}")]
	FkName(NonZero<usize>, String),
	/// Removes a foreign key.
	#[op("remove-fk {row}")]
	RemoveFk(NonZero<usize>),
	/// Sets a check's expression (the rest of the line).
	#[op("check {row} expr {expr...}")]
	CheckExpr(NonZero<usize>, String),
	/// Names a check (the rest of the line).
	#[op("check {row} name {name...}")]
	CheckName(NonZero<usize>, String),
	/// Removes a check.
	#[op("remove-check {row}")]
	RemoveCheck(NonZero<usize>),
	/// Opens a key's column picker.
	#[op("popover key {row}")]
	PopoverKey(NonZero<usize>),
	/// Opens a foreign key's column picker.
	#[op("popover fk-columns {row}")]
	PopoverFkColumns(NonZero<usize>),
	/// Opens a foreign key's target editor.
	#[op("popover fk {row}")]
	PopoverFk(NonZero<usize>),
	/// Opens a field's foreign key editor.
	#[op("popover field-fk {row}")]
	PopoverFieldFk(NonZero<usize>),
	/// Applies the open column picker with these columns checked.
	#[op("columns {columns}")]
	Columns(Columns),
}

/// A `sqlite dialogs …` command while Edit Table is open.
#[cfg(native)]
pub(super) fn command(app: &mut Tern, id: u64, words: &Words) -> Result<(), String> {
	let verb: Verb = words.read()?;
	let d = super::get::<EditTable>(app, id)
		.ok_or_else(|| tr!("sqlite.dialogs_edit_table.edit_table_isn_t_open").into_owned())?;
	let fields = d.model.table.fields.len();
	let kinds = [d.model.of_kind(0), d.model.of_kind(1), d.model.of_kind(2)];
	let (name_input, card, rows_node) = (d.n.name.input, d.handle.card, d.n.rows);
	let schemata = d.schemata.clone();
	let field = |n| super::row(n, fields);
	// Row `n` of list `kind` (0 keys, 1 foreign keys, 2 checks), and the
	// constraint it shows.
	let row = |kind: usize, n| super::row(n, kinds[kind].len());
	let nth = |kind: usize, n| row(kind, n).map(|r| kinds[kind][r]);
	let name_constraint = |app: &mut Tern, ci: usize, name: String| {
		update(app, id, move |d| {
			d.model.set_constraint_name(ci, &name);
			Ok(())
		});
	};
	let remove = |app: &mut Tern, kind: usize, n| -> Result<(), String> {
		let r = row(kind, n)?;
		super::with::<EditTable, _>(app, id, |_, d| d.chosen[kind] = Some(r));
		remove_chosen(app, id, kind);
		Ok(())
	};
	let pick_columns = |app: &mut Tern, kind: usize, n| -> Result<(), String> {
		let ci = nth(kind, n)?;
		let key = format!("{}{}.cols", if kind == 0 { "k" } else { "fk" }, row(kind, n)?);
		let anchor = find_key(&app.ui, card, &key)
			.ok_or_else(|| tr!("sqlite.dialogs_edit_table.that_row_isn_t_shown").into_owned())?;
		open_columns(app, id, Target::Columns(ci), anchor);
		Ok(())
	};
	match verb {
		Verb::Name(name) => {
			app.ui.set_input_value(name_input, &name);
			set_table_name(app, id, &name);
		},
		Verb::Schema(s) => {
			if !schemata.contains(&s) {
				return Err(tr!(
					"sqlite.dialogs_edit_table.no_schema_is_called_s",
					s = stencil_i18n::Arg::display(&(s))
				));
			}
			update(app, id, move |d| {
				d.model.schema = s;
				Ok(())
			});
		},
		Verb::WithoutRowid(on) => update(app, id, move |d| d.model.set_without_rowid(on.on())),
		Verb::Strict(on) => update(app, id, move |d| {
			d.model.set_strict(on.on());
			Ok(())
		}),
		Verb::Conflict(action) => {
			let c = action.conflict();
			update(app, id, move |d| d.model.set_conflict(c));
		},
		Verb::Tab(tab) => set_tab(app, id, tab),
		Verb::AddField => add_field(app, id),
		Verb::RemoveField(n) => remove_field(app, id, field(n)?),
		Verb::MoveField(n, to) => {
			let i = field(n)?;
			update(app, id, move |d| {
				d.selected = Some(d.model.move_field(i, to));
				Ok(())
			});
		},
		Verb::Select(n) => select_quiet(app, id, field(n)?),
		Verb::FieldFlag(n, flag, on) => set_flag(app, id, field(n)?, flag, on.on()),
		Verb::FieldFk(n, target) => {
			picked(app, id, Target::FieldFk(field(n)?), Picked::Fk(target.key()));
		},
		Verb::FieldText(n, text, value) => {
			let i = field(n)?;
			let mut failed = None;
			super::with::<EditTable, _>(app, id, |ui, d| {
				match d.model.set_text(i, text, &value) {
					Ok(_) => d.notice = None,
					Err(e) => {
						d.notice = Some(e.clone());
						failed = Some(e);
					},
				}
				render(ui, id, d);
			});
			app.render();
			if let Some(e) = failed {
				return Err(e);
			}
		},
		Verb::AddPk => add_key(app, id, true),
		Verb::AddUnique => add_key(app, id, false),
		Verb::AddFk => add_fk(app, id),
		Verb::AddCheck => add_check(app, id),
		Verb::KeyColumns(n, columns) => {
			picked(app, id, Target::Columns(nth(0, n)?), Picked::Columns(columns.0));
		},
		Verb::KeyPk(n) => {
			let ci = nth(0, n)?;
			update(app, id, move |d| d.model.set_key_kind(ci, true));
		},
		Verb::KeyUnique(n) => {
			let ci = nth(0, n)?;
			update(app, id, move |d| d.model.set_key_kind(ci, false));
		},
		Verb::KeyName(n, name) => name_constraint(app, nth(0, n)?, name),
		Verb::FkName(n, name) => name_constraint(app, nth(1, n)?, name),
		Verb::CheckName(n, name) => name_constraint(app, nth(2, n)?, name),
		Verb::FkColumns(n, columns) => {
			picked(app, id, Target::Columns(nth(1, n)?), Picked::Columns(columns.0));
		},
		Verb::FkReferences(n, target) => {
			picked(app, id, Target::FkRef(nth(1, n)?), Picked::Fk(target.key()));
		},
		Verb::CheckExpr(n, expr) => {
			let ci = nth(2, n)?;
			update(app, id, move |d| {
				d.model.set_check_expr(ci, &expr);
				Ok(())
			});
		},
		Verb::RemoveKey(n) => remove(app, 0, n)?,
		Verb::RemoveFk(n) => remove(app, 1, n)?,
		Verb::RemoveCheck(n) => remove(app, 2, n)?,
		Verb::PopoverKey(n) => pick_columns(app, 0, n)?,
		Verb::PopoverFkColumns(n) => pick_columns(app, 1, n)?,
		Verb::PopoverFk(n) => {
			let ci = nth(1, n)?;
			let key = format!("fk{}.ref", row(1, n)?);
			let anchor = find_key(&app.ui, card, &key)
				.ok_or_else(|| tr!("sqlite.dialogs_edit_table.that_row_isn_t_shown").into_owned())?;
			open_fk_target(app, id, ci, anchor);
		},
		Verb::PopoverFieldFk(n) => {
			let i = field(n)?;
			let anchor = find_key(&app.ui, rows_node, &format!("f{i}.fk"))
				.ok_or_else(|| tr!("sqlite.dialogs_edit_table.that_row_isn_t_shown").into_owned())?;
			open_field_fk(app, id, i, anchor);
		},
		Verb::Columns(columns) => {
			if !select_items::apply_columns(app, id, columns.0) {
				return Err(tr!("sqlite.dialogs_edit_table.no_column_picker_is_open").into_owned());
			}
		},
	}
	Ok(())
}

/// The node marked `data-k=key` under `root`.
#[cfg(native)]
fn find_key(ui: &Ui<Tern>, root: NodeId, key: &str) -> Option<NodeId> {
	let mut stack = vec![root];
	while let Some(n) = stack.pop() {
		if data_key(ui, n).as_deref() == Some(key) {
			return Some(n);
		}
		stack.extend(ui.children(n).iter().copied());
	}
	None
}

#[cfg(test)]
mod tests {
	use stencil_db::sqlite::{
		alter::Track,
		parse,
		schema::{Conflict, Constraint},
	};

	use super::{Flag, Model, Move, Text, Verb, default_shown, default_stored, strict_type};

	/// A model of `sql` as an existing table in `main`.
	fn existing(sql: &str) -> Model {
		Model::new(parse::table(sql), "main", false, None)
	}

	#[test]
	fn world_words_read_back_as_they_spell() {
		for line in [
			"field 4 name release_date",
			"field 2 nn on",
			"field 2 default untitled",
			"field 3 fk artists id ON DELETE CASCADE",
			"key 2 columns artist_id,title",
			"check 1 expr \"length(title) > 0\"",
			"popover field-fk 2",
			"move-field 1 top",
			"conflict replace",
			"tab constraints",
		] {
			let verb: Verb = line.parse().unwrap_or_else(|e| panic!("{line}: {e}"));
			assert_eq!(verb.to_string().parse(), Ok(verb), "{line}");
		}
		assert!(matches!("field 2 nn on".parse::<Verb>(), Ok(Verb::FieldFlag(_, Flag::NotNull, _))));
		assert!(matches!("field 2 name x".parse::<Verb>(), Ok(Verb::FieldText(_, Text::Name, _))));
		assert!("field 0 nn on".parse::<Verb>().is_err());
	}

	#[test]
	fn defaults_get_quotes_unless_they_are_numbers_keywords_quoted_or_expressions() {
		assert_eq!(default_stored("abc"), "'abc'");
		assert_eq!(default_stored("it's"), "'it''s'");
		assert_eq!(default_stored("42"), "42");
		assert_eq!(default_stored("-1.5e3"), "-1.5e3");
		assert_eq!(default_stored("CURRENT_TIMESTAMP"), "CURRENT_TIMESTAMP");
		assert_eq!(default_stored("null"), "null");
		assert_eq!(default_stored("'x'"), "'x'");
		assert_eq!(default_stored("\"x\""), "\"x\"");
		assert_eq!(default_stored("=(date('now'))"), "(date('now'))");
		assert_eq!(default_stored("(1 + 2)"), "(1 + 2)");
		assert_eq!(default_stored(""), "");
		assert_eq!(default_shown("(date('now'))"), "=(date('now'))");
		assert_eq!(default_shown("'x'"), "'x'");
	}

	#[test]
	fn strict_keeps_allowed_types_and_turns_others_into_any() {
		assert_eq!(strict_type("integer"), "INTEGER");
		assert_eq!(strict_type("VARCHAR(10)"), "ANY");
		let mut m = existing("CREATE TABLE t (a varchar(3), b int, c NUMERIC)");
		m.set_strict(true);
		let types: Vec<&str> = m.table.fields.iter().map(|f| f.ty.as_str()).collect();
		assert_eq!(types, ["ANY", "INT", "ANY"]);
		assert!(m.sql().ends_with(") STRICT;"), "{}", m.sql());
	}

	#[test]
	fn renames_track_old_columns_and_reject_duplicates() {
		let mut m = existing("CREATE TABLE t (a INTEGER PRIMARY KEY, b TEXT, UNIQUE(b))");
		assert!(m.rename_field(1, "A").is_err(), "case-insensitive duplicate");
		m.rename_field(1, "c").unwrap();
		m.rename_field(1, "d").unwrap();
		let added = m.add_field("TEXT");
		m.rename_field(added, "e").unwrap();
		m.remove_field(0);
		assert_eq!(m.tracking(), vec![
			Track::dropped("a"),
			Track::rename("b", "d"),
			Track::added("e")
		]);
		assert!(m.sql().contains("UNIQUE(\"d\")"), "{}", m.sql());
	}

	#[test]
	fn renaming_a_column_another_table_references_is_refused() {
		let mut m = existing("CREATE TABLE p (id INTEGER PRIMARY KEY, name TEXT)");
		m.referenced = vec![(String::from("c"), vec![String::from("pid")])];
		let refused = m.rename_field(0, "pid2").unwrap_err();
		assert!(refused.contains("table c"), "{refused}");
		// DB4S checks the referencing key's own columns too.
		m.referenced = vec![(String::from("c"), vec![String::from("name")])];
		assert!(m.rename_field(1, "title").is_err());
	}

	#[test]
	fn autoincrement_makes_the_only_integer_key_and_pk_clears_it() {
		let mut m = existing("CREATE TABLE t (a TEXT, b TEXT, PRIMARY KEY(a, b))");
		m.set_flag(1, Flag::AutoIncrement, true);
		assert_eq!(m.table.fields[1].ty, "INTEGER");
		assert!(
			m.flag(1, Flag::AutoIncrement)
				&& m.flag(1, Flag::PrimaryKey)
				&& !m.flag(0, Flag::PrimaryKey)
		);
		assert!(m.set_without_rowid(true).is_err(), "WITHOUT ROWID refuses AUTOINCREMENT");
		m.set_flag(0, Flag::PrimaryKey, true);
		assert!(!m.flag(1, Flag::AutoIncrement));
		m.set_without_rowid(true).unwrap();
		m.set_flag(0, Flag::PrimaryKey, false);
		m.set_flag(1, Flag::PrimaryKey, false);
		assert!(m.table.primary_key().is_none());
		assert!(m.set_conflict(Some(Conflict::Replace)).is_err());
	}

	#[test]
	fn one_primary_key_and_numbered_checks() {
		let mut m = existing("CREATE TABLE t (a INTEGER PRIMARY KEY, b TEXT)");
		assert!(m.add_key(true).is_err());
		let u = m.add_key(false).unwrap();
		m.set_columns(u, &[String::from("b")]);
		assert!(m.set_key_kind(u, true).is_err());
		let c1 = m.add_check();
		m.set_check_expr(c1, "b <> ''");
		m.add_check();
		let names: Vec<&str> = m.table.checks().map(|c| c.name.as_str()).collect();
		assert_eq!(names, ["Check1", "Check2"]);
		assert!(m.sql().contains("CONSTRAINT \"Check1\" CHECK(b <> '')"), "{}", m.sql());
	}

	#[test]
	fn field_foreign_keys_follow_the_editor_and_table_renames() {
		let mut m = Model::new(
			parse::table("CREATE TABLE t (id INTEGER PRIMARY KEY, parent INTEGER)"),
			"main",
			true,
			None,
		);
		m.set_field_fk(
			1,
			Some((String::from("t"), String::from("id"), String::from("ON DELETE CASCADE"))),
		);
		m.set_name("node");
		let fk = m.table.foreign_key_for("parent").unwrap();
		assert_eq!(fk.target_sql(), "\"node\"(\"id\") ON DELETE CASCADE");
		m.set_field_fk(1, None);
		assert!(
			!m.table
				.constraints
				.iter()
				.any(|c| matches!(c, Constraint::ForeignKey(_)))
		);
	}

	#[test]
	fn new_fields_take_the_first_free_number_and_move() {
		let mut m = Model::new(parse::table("CREATE TABLE t (Field1 TEXT)"), "main", true, None);
		let i = m.add_field("INTEGER");
		assert_eq!(m.table.fields[i].name, "Field2");
		assert_eq!(m.move_field(i, Move::Top), 0);
		assert_eq!(m.table.fields[0].name, "Field2");
		assert!(m.tracking().is_empty(), "new tables don't track");
		assert_eq!(m.set_text(0, Text::Default, "=(1+1)").unwrap(), "=(1+1)");
		assert_eq!(m.table.fields[0].default_value(), Some("(1+1)"));
	}
}
