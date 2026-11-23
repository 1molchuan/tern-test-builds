//! The pattern editor window: paint the cat's coat cell by cell, pick
//! colors, and manage, import and export presets (Swift
//! `PatternEditorWindow.swift`).
//!
//! Left, the presets: a scrolling list of buttons with live thumbnails
//! (built-in or custom, the selection tinted), then Save custom / Import,
//! Rename / Delete (custom presets only), Export selected, Clear all and a
//! status line; naming a preset opens an inline field there. Right, the
//! editor: the part picker, the coat colors (odd-eye adds per-eye colors),
//! the brush (color, size, erase, clear part), the paint grid and the
//! swatches.
//!
//! The pet follows along: a stroke previews through
//! [`Data::preview_pattern`] at most every 16 ms and saves when it ends;
//! every other change saves at once ([`Data::save_pattern`]). Headless
//! sessions (an ephemeral [`Data`]) stamp new presets with a pinned clock
//! and a seeded id sequence so goldens stay deterministic.

mod grid;
mod model;
mod thumbs;

use std::{cell::Cell, fs, rc::Rc, sync::Arc};

use jiff::Timestamp;
use stencil_kit::{
	Button, ButtonHandle, Checkbox, CheckboxHandle, ColorWell, ColorWellHandle, FieldHandle,
	Segmented, SegmentedHandle, TextField,
};
use stencil_system::{
	DialogResult, FileFilter, HasSystem, MessageBox, MessageKind, OpenDialog, SaveDialog, System,
	SystemEvent,
};
use stencil_ui::{
	Component, Event, EventKind, Handle, HasUi, Key, NodeId, PointerButton, ScrollBlock, Sheet, Tag,
	Ui, css::Property as P, gfx::RenderOptions, sheet,
};
use stencil_window::{Chrome, Doc, GpuPolicy, Shared, Size, WindowOptions};

use self::{
	grid::GridLook,
	model::{BRUSH_SIZES, ColorSlot, EditorModel, SWATCHES, normalize_hex, part_title},
	thumbs::{Thumb, Thumbs},
};
use crate::{
	pattern::{PatternPart, PresetStore, presets::export_filename},
	shared::Data,
};

/// The editor's stylesheet.
const SHEET: Sheet = sheet!("editor.css", "../../styles/editor.css");
/// The window title.
const TITLE: &str = "Clawdi Pattern Editor";
/// Longest preset name the name field accepts, in characters.
const MAX_NAME: usize = 60;
/// How long a stroke's changes wait before the pet shows them, in ms.
const PREVIEW_DELAY_MS: f64 = 16.0;
/// The pinned clock of headless sessions (2026-01-01T00:00:00Z).
const HEADLESS_EPOCH_S: i64 = 1_767_225_600;

/// A dialog waiting for its answer.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Pending {
	/// The import file picker.
	Import,
	/// The export save panel for the preset called this.
	Export(String),
	/// An OK / Cancel confirmation.
	Confirm(Confirm),
	/// An error alert (its answer changes nothing).
	Alert,
}

/// What a confirmation guards.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Confirm {
	/// Clearing every part.
	ClearAll,
	/// Clearing one part.
	ClearPart(PatternPart),
	/// Deleting custom preset `id`, called `name`.
	Delete {
		/// Its id.
		id:   String,
		/// Its name.
		name: String,
	},
}

/// What the inline name field is for.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Naming {
	/// Saving the pattern as a new custom preset.
	Save,
	/// Renaming custom preset `id`.
	Rename(String),
}

/// A paint stroke under way.
#[derive(Clone, Copy, Debug, Default)]
struct Stroke {
	/// The cell painted last.
	last:    Option<(i32, i32)>,
	/// Whether the stroke changed the pattern.
	changed: bool,
}

/// Where new presets get their time stamps and id suffixes.
enum Clock {
	/// The system clock and the OS random source.
	System,
	/// A pinned time and a seeded sequence (headless).
	Pinned {
		/// The next suffix's state.
		seed: u32,
	},
}

impl Clock {
	/// Now.
	fn now(&self) -> Timestamp {
		match self {
			Self::System => Timestamp::now(),
			Self::Pinned { .. } => {
				Timestamp::from_second(HEADLESS_EPOCH_S).unwrap_or(Timestamp::UNIX_EPOCH)
			},
		}
	}

	/// A fresh random preset id suffix.
	fn random(&mut self) -> u32 {
		match self {
			Self::System => getrandom::u32().unwrap_or_else(|error| {
				tracing::warn!(%error, "no OS randomness for a preset id; using the clock");
				Timestamp::now().subsec_nanosecond().unsigned_abs()
			}),
			Self::Pinned { seed } => {
				*seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
				*seed
			},
		}
	}
}

/// One preset button.
struct PresetRow {
	/// The preset's id.
	id:     String,
	/// The `<button>`.
	button: NodeId,
}

/// The mounted controls the editor updates.
struct Refs {
	/// The preset buttons' scroller.
	list:        NodeId,
	/// "Rename".
	rename:      ButtonHandle,
	/// "Delete".
	delete:      ButtonHandle,
	/// "Export selected".
	export:      ButtonHandle,
	/// The status line.
	status:      NodeId,
	/// The inline name form.
	name_form:   NodeId,
	/// Its caption.
	name_title:  NodeId,
	/// Its field.
	name_field:  FieldHandle,
	/// Its confirm button.
	name_ok:     ButtonHandle,
	/// The part picker.
	part:        SegmentedHandle,
	/// The coat color wells, in [`ColorSlot::ALL`] order.
	wells:       Vec<ColorWellHandle<PatternEditor>>,
	/// The odd-eye toggle.
	odd_eye:     CheckboxHandle,
	/// The per-eye colors' row.
	odd_row:     NodeId,
	/// The brush color well.
	brush_color: ColorWellHandle<PatternEditor>,
	/// The brush size picker.
	brush:       SegmentedHandle,
	/// The erase toggle.
	erase:       CheckboxHandle,
	/// The paint grid.
	grid:        NodeId,
	/// The swatch buttons with their colors.
	swatches:    Vec<(NodeId, &'static str)>,
}

/// The pattern editor document.
pub struct PatternEditor {
	/// The document.
	pub ui:     Ui<Self>,
	/// Pattern and presets, shared with the pet.
	shared:     Shared<Data>,
	/// Live rendering settings when opened from the pet.
	options:    Option<Rc<Cell<RenderOptions>>>,
	/// What is being edited.
	model:      EditorModel,
	/// Dialogs.
	system:     System,
	/// Preset thumbnails.
	thumbs:     Thumbs,
	/// Mounted controls.
	refs:       Refs,
	/// The preset buttons, in list order.
	rows:       Vec<PresetRow>,
	/// The [`Data::presets_revision`] the preset list shows.
	shown_list: Option<u64>,
	/// The part the grid's label names.
	shown_part: Option<PatternPart>,
	/// The selection the list last scrolled to.
	shown_pick: Option<String>,
	/// The selected row should scroll into view after the next layout.
	reveal:     bool,
	/// The inline name field's purpose while it is open.
	naming:     Option<Naming>,
	/// The stroke under way.
	stroke:     Option<Stroke>,
	/// When the pending stroke preview is due (document ms).
	preview_at: Option<f64>,
	/// New presets' time stamps and ids.
	clock:      Clock,
}

impl HasUi for PatternEditor {
	fn ui(&mut self) -> &mut Ui<Self> {
		&mut self.ui
	}
}

impl PatternEditor {
	/// The editor window: titled, resizable, 920×720.
	pub fn options() -> WindowOptions {
		WindowOptions {
			title: TITLE.into(),
			size: Size::new(920.0, 720.0),
			min_size: Size::new(860.0, 660.0),
			chrome: Chrome::Integrated,
			titlebar_height: 40.0,
			traffic_lights_x: 14.0,
			resizable: true,
			..WindowOptions::default()
		}
	}

	/// An editor over `shared`'s pattern and presets.
	pub fn new(shared: Shared<Data>) -> Self {
		let (model, persisted) = {
			let data = shared.borrow();
			(EditorModel::new(data.pattern(), data.presets()), data.paths().is_some())
		};
		let clock = if persisted {
			Clock::System
		} else {
			Clock::Pinned { seed: 0x00c1_a3d1 }
		};
		let mut ui = Ui::<Self>::new();
		stencil_kit::install(&mut ui, &[&stencil_theme_geist::GEIST]);
		stencil_kit::add_sheets(&mut ui, &[SHEET]);
		let refs = mount(&mut ui);
		let mut editor = Self {
			ui,
			shared,
			options: None,
			model,
			system: System::default(),
			thumbs: Thumbs::new(),
			refs,
			rows: Vec::new(),
			shown_list: None,
			shown_part: None,
			shown_pick: None,
			reveal: false,
			naming: None,
			stroke: None,
			preview_at: None,
			clock,
		};
		editor.render();
		editor
	}

	/// Shares the host's live rendering settings with the pet.
	pub(crate) fn set_render_options(&mut self, options: Rc<Cell<RenderOptions>>) {
		self.options = Some(options);
	}

	/// Brings every control in line with the model.
	fn render(&mut self) {
		let shared = self.shared.clone();
		let data = shared.borrow();
		self.render_list(data.presets(), data.presets_revision());
		if self.shown_pick != self.model.selected_preset_id {
			self.shown_pick.clone_from(&self.model.selected_preset_id);
			self.reveal = self.shown_pick.is_some();
		}
		let selected = self.model.selected_preset_id.as_deref();
		for row in &self.rows {
			let on = Some(row.id.as_str()) == selected;
			self.ui.toggle_class(row.button, "on", on);
			self
				.ui
				.set_attr(row.button, "aria-pressed", if on { "true" } else { "false" });
		}
		let custom = self.model.custom_selected(data.presets());
		let exportable = self.model.export_target(data.presets()).is_some();
		drop(data);
		set_enabled(&mut self.ui, self.refs.rename.root, custom);
		set_enabled(&mut self.ui, self.refs.delete.root, custom);
		set_enabled(&mut self.ui, self.refs.export.root, exportable);
		self.ui.set_text(self.refs.status, &self.model.status);
		set_hidden(&mut self.ui, self.refs.status, self.model.status.is_empty());
		set_hidden(&mut self.ui, self.refs.name_form, self.naming.is_none());

		let pattern = &self.model.pattern;
		self.refs.part.set_value(&mut self.ui, self.model.part.id());
		for (slot, well) in ColorSlot::ALL.iter().zip(&self.refs.wells) {
			let hex = slot.get(pattern);
			self
				.ui
				.set_attr(well.root(), "title", format!("{} {hex}", slot.label()));
			well.set_value(&mut self.ui, Some(hex.to_lowercase()));
		}
		self.refs.odd_eye.set_state(&mut self.ui, pattern.odd_eye);
		set_hidden(&mut self.ui, self.refs.odd_row, !pattern.odd_eye);
		let brush = &self.model.brush_color;
		self
			.ui
			.set_attr(self.refs.brush_color.root(), "title", format!("Brush color {brush}"));
		self
			.refs
			.brush_color
			.set_value(&mut self.ui, Some(brush.to_lowercase()));
		self
			.refs
			.brush
			.set_value(&mut self.ui, &self.model.brush.to_string());
		self.refs.erase.set_state(&mut self.ui, self.model.erasing);
		for &(node, hex) in &self.refs.swatches {
			let on = !self.model.erasing && self.model.brush_color == hex;
			self.ui.toggle_class(node, "on", on);
		}
		self.render_grid();
	}

	/// Rebuilds the preset buttons when the presets changed (`revision` is
	/// [`Data::presets_revision`]).
	fn render_list(&mut self, presets: &PresetStore, revision: u64) {
		if self.shown_list == Some(revision) {
			return;
		}
		self.ui.clear_children(self.refs.list);
		self.rows.clear();
		for preset in presets.all() {
			let thumb = self.thumbs.get(preset);
			let kind = if preset.built_in {
				"Built-in"
			} else {
				"Custom"
			};
			let button = Button::default().mount(&mut self.ui, self.refs.list).root;
			self.ui.add_class(button, "ed-pre");
			self.ui.set_attr(
				button,
				"aria-label",
				format!("{}, {}", preset.name, kind.to_lowercase()),
			);
			self.ui.set_attr(button, "title", preset.name.clone());
			let image = self.ui.create(Tag::Span);
			self.ui.add_class(image, "ed-thumb");
			self.ui.set_attr(image, "aria-hidden", "true");
			self.ui.set_painted(image, Thumb(thumb));
			self.ui.append(button, image);
			let text = self.ui.create(Tag::Span);
			self.ui.add_class(text, "ed-pre-t");
			let name = self.ui.create(Tag::Span);
			self.ui.add_class(name, "nm");
			self.ui.append_text(name, &preset.name);
			self.ui.append(text, name);
			let caption = self.ui.create(Tag::Span);
			self.ui.add_class(caption, "cap");
			self.ui.append_text(caption, kind);
			self.ui.append(text, caption);
			self.ui.append(button, text);
			let id = preset.id.clone();
			self
				.ui
				.on(button, EventKind::Click, move |app: &mut Self, _| app.apply_preset(&id));
			self.rows.push(PresetRow { id: preset.id.clone(), button });
		}
		self.thumbs.retain(presets.all());
		self.shown_list = Some(revision);
	}

	/// Repaints the grid when its cells changed.
	fn render_grid(&mut self) {
		let part = self.model.part;
		let (columns, rows) = crate::pattern::silhouettes::dimensions(part);
		let look = GridLook {
			columns,
			rows,
			cells: (0..rows)
				.flat_map(|y| (0..columns).map(move |x| (x, y)))
				.map(|(x, y)| self.model.cell(x, y))
				.collect(),
		};
		let grid = self.refs.grid;
		if self.shown_part != Some(part) {
			// Parts can look identical (an unpainted Rear L and Rear R), so
			// the label follows the part, not the cached look.
			self.shown_part = Some(part);
			self
				.ui
				.set_attr(grid, "aria-label", format!("{} paint grid", part_title(part)));
		}
		if self
			.ui
			.painted::<GridLook>(grid)
			.is_some_and(|shown| *shown == look)
		{
			return;
		}
		let size = look.size();
		self
			.ui
			.style(grid)
			.set(P::Width, size.w)
			.set(P::Height, size.h);
		self.ui.set_painted(grid, look);
	}

	/// The pet shows and saves the pattern now.
	fn commit(&mut self) {
		self.preview_at = None;
		let pattern = self.model.published(self.shared.borrow().presets());
		if let Err(error) = self.shared.update(|data| data.save_pattern(pattern)) {
			tracing::warn!(%error, "could not save the pattern");
		}
	}

	/// The pet shows the pattern within [`PREVIEW_DELAY_MS`].
	fn schedule_preview(&mut self) {
		if self.preview_at.is_none() {
			let due = self.ui.now + PREVIEW_DELAY_MS;
			self.preview_at = Some(due);
			self.ui.wake_at(due);
		}
	}

	/// Selects and applies preset `id`.
	fn apply_preset(&mut self, id: &str) {
		let Some(preset) = self.shared.borrow().presets().get(id).cloned() else {
			return;
		};
		self.model.apply_preset(&preset);
		self.commit();
		self.render();
	}

	/// Paints at viewport (`x`, `y`) as part of the current stroke.
	fn stroke_at(&mut self, x: f32, y: f32) {
		let Some(mut stroke) = self.stroke else {
			return;
		};
		let (columns, rows) = crate::pattern::silhouettes::dimensions(self.model.part);
		let at = self.ui.rect(self.refs.grid);
		let Some(cell) = grid::cell_at(x - at.x, y - at.y, columns, rows) else {
			return;
		};
		if stroke.last == Some(cell) {
			return;
		}
		stroke.last = Some(cell);
		if self.model.paint(cell.0, cell.1) {
			stroke.changed = true;
			self.schedule_preview();
			self.render();
		}
		self.stroke = Some(stroke);
	}

	/// Ends the stroke, saving what it painted.
	fn end_stroke(&mut self) {
		self.ui.release_pointer_capture();
		if self.stroke.take().is_some_and(|stroke| stroke.changed) {
			self.commit();
		}
	}

	/// Applies a coat color picked in a well.
	fn set_color(&mut self, slot: ColorSlot, color: Option<&str>) {
		if let Some(color) = color {
			self.model.set_color(slot, color);
			self.commit();
		}
		self.render();
	}

	/// Opens the inline name field for `naming`, filled with `name`.
	fn open_naming(&mut self, naming: Naming, name: &str) {
		let (title, action) = match naming {
			Naming::Save => ("Save custom preset", "Save"),
			Naming::Rename(_) => ("Rename preset", "Rename"),
		};
		self.ui.set_text(self.refs.name_title, title);
		self.refs.name_ok.set_label(&mut self.ui, action);
		self.refs.name_field.set_value(&mut self.ui, name);
		self.naming = Some(naming);
		self.render();
		self.refs.name_field.focus(&mut self.ui);
	}

	/// Closes the inline name field.
	fn close_naming(&mut self) {
		self.naming = None;
		self.ui.blur();
		self.render();
	}

	/// Saves or renames with the name field's text (trimmed, at most 60
	/// characters; blank closes the field without a change).
	fn finish_naming(&mut self) {
		let Some(naming) = self.naming.take() else {
			return;
		};
		let text = self.refs.name_field.value(&self.ui);
		let name: String = text.trim().chars().take(MAX_NAME).collect();
		self.ui.blur();
		if name.is_empty() {
			self.render();
			return;
		}
		match naming {
			Naming::Save => self.save_custom(&name),
			Naming::Rename(id) => self.rename(&id, &name),
		}
		self.render();
	}

	/// Saves the pattern as a new custom preset and selects it.
	fn save_custom(&mut self, name: &str) {
		let (now, random) = (self.clock.now(), self.clock.random());
		let pattern = self.model.pattern.clone();
		match self
			.shared
			.update(|data| data.update_presets(|presets| presets.add(name, &pattern, now, random)))
		{
			Ok(preset) => {
				self.model.apply_preset(&preset);
				self.model.status = format!("Saved {}", preset.name);
				self.commit();
			},
			Err(error) => {
				tracing::warn!(%error, "could not save a preset");
				self.alert("Could not save preset.");
			},
		}
	}

	/// Renames custom preset `id`.
	fn rename(&mut self, id: &str, name: &str) {
		let now = self.clock.now();
		match self
			.shared
			.update(|data| data.update_presets(|presets| presets.rename(id, name, now)))
		{
			Ok(true) => {
				self.model.selected_preset_id = Some(id.to_owned());
				"Renamed preset".clone_into(&mut self.model.status);
			},
			Ok(false) => self.alert("Could not rename preset."),
			Err(error) => {
				tracing::warn!(%error, "could not rename a preset");
				self.alert("Could not rename preset.");
			},
		}
	}

	/// Asks to delete the selected custom preset.
	fn ask_delete(&mut self) {
		let data = self.shared.borrow();
		let Some(preset) = self
			.model
			.selected_preset(data.presets())
			.filter(|preset| !preset.built_in)
		else {
			return;
		};
		let confirm = Confirm::Delete { id: preset.id.clone(), name: preset.name.clone() };
		let message = format!("Delete “{}”?", preset.name);
		drop(data);
		self.confirm(message, confirm);
	}

	/// Deletes custom preset `id` (called `name`).
	fn delete(&mut self, id: &str, name: &str) {
		match self
			.shared
			.update(|data| data.update_presets(|presets| presets.delete(id)))
		{
			Ok(()) => {
				self.model.deselect();
				self.model.status = format!("Deleted {name}");
				self.commit();
			},
			Err(error) => {
				tracing::warn!(%error, "could not delete a preset");
				self.alert("Could not delete preset.");
			},
		}
	}

	/// Opens the import file picker.
	fn ask_import(&mut self) {
		let dialog = OpenDialog {
			title: Some("Import preset".to_owned()),
			filters: vec![json_filter()],
			..OpenDialog::default()
		};
		self
			.system
			.open_dialog_then(dialog, |editor: &mut Self, result| {
				editor.answered(Pending::Import, &result);
			});
	}

	/// Imports the presets in the file at `path` and applies the first.
	fn import(&mut self, path: &std::path::Path) {
		let bytes = match fs::read(path) {
			Ok(bytes) => bytes,
			Err(error) => {
				tracing::warn!(%error, path = %path.display(), "could not read a preset file");
				self.alert("Could not import preset.");
				return;
			},
		};
		let now = self.clock.now();
		let clock = &mut self.clock;
		let imported = self.shared.update(|data| {
			data.update_presets(|presets| presets.import(&bytes, now, || clock.random()))
		});
		match imported {
			Ok(Ok(imported)) => {
				let preset = imported
					.first()
					.cloned()
					.or_else(|| self.shared.borrow().presets().custom().last().cloned());
				if let Some(preset) = preset {
					self.model.apply_preset(&preset);
				}
				self.model.status = if imported.len() == 1 {
					"Imported preset".to_owned()
				} else {
					format!("Imported {} presets", imported.len())
				};
				self.commit();
			},
			Ok(Err(error)) => {
				tracing::warn!(%error, path = %path.display(), "no preset to import");
				self.alert("Could not import preset.");
			},
			Err(error) => {
				tracing::warn!(%error, "could not save imported presets");
				self.alert("Could not import preset.");
			},
		}
	}

	/// Opens the save panel for the selected (or look-alike) preset's
	/// export file; the system writes it.
	fn ask_export(&mut self) {
		let now = self.clock.now();
		let data = self.shared.borrow();
		let presets = data.presets();
		let Some(preset) = self.model.export_target(presets) else {
			return;
		};
		let Some(json) = presets.export(&preset.id, now) else {
			return;
		};
		let name = preset.name.clone();
		drop(data);
		let contents: Arc<[u8]> = Arc::from(json.into_bytes());
		let dialog = SaveDialog {
			title: Some("Export preset".to_owned()),
			name: Some(export_filename(&name)),
			filters: vec![json_filter()],
			..SaveDialog::default()
		};
		self
			.system
			.save_file_then(dialog, contents, move |editor: &mut Self, result| {
				editor.answered(Pending::Export(name), &result);
			});
	}

	/// Asks an OK / Cancel question; OK runs `confirm`.
	fn confirm(&mut self, message: String, confirm: Confirm) {
		let question = MessageBox {
			kind: MessageKind::None,
			title: Some(TITLE.to_owned()),
			message,
			buttons: vec!["OK".to_owned(), "Cancel".to_owned()],
			default: 0,
			cancel: Some(1),
			..MessageBox::default()
		};
		self
			.system
			.message_box_then(question, move |editor: &mut Self, result| {
				editor.answered(Pending::Confirm(confirm), &result);
			});
	}

	/// Shows an error alert.
	fn alert(&mut self, message: &str) {
		let alert = MessageBox {
			kind: MessageKind::Warning,
			title: Some(TITLE.to_owned()),
			message: message.to_owned(),
			..MessageBox::default()
		};
		self
			.system
			.message_box_then(alert, |editor: &mut Self, result| {
				editor.answered(Pending::Alert, &result);
			});
	}

	/// Acts on a dialog's answer.
	fn answered(&mut self, pending: Pending, result: &DialogResult) {
		match (pending, result) {
			(Pending::Import, DialogResult::Open { files, .. }) => {
				if let Some(path) = files.first() {
					self.import(&path.clone());
				}
			},
			(Pending::Export(name), DialogResult::Written(Ok(true))) => {
				self.model.status = format!("Exported {name}");
			},
			(Pending::Export(_), DialogResult::Written(Err(error))) => {
				tracing::warn!(%error, "could not write a preset export");
				self.alert("Could not export preset.");
			},
			(Pending::Confirm(confirm), DialogResult::Message { button: 0, .. }) => match confirm {
				Confirm::ClearAll => {
					self.model.clear_all();
					self.commit();
				},
				Confirm::ClearPart(part) => {
					self.model.clear_part(part);
					self.commit();
				},
				Confirm::Delete { id, name } => self.delete(&id, &name),
			},
			_ => {},
		}
		self.render();
	}
}

/// The JSON file type for import and export.
fn json_filter() -> FileFilter {
	FileFilter { name: "JSON".to_owned(), extensions: vec!["json".to_owned()] }
}

/// Sets or clears the `hidden` attribute.
fn set_hidden(ui: &mut Ui<PatternEditor>, node: NodeId, hidden: bool) {
	if hidden {
		ui.set_attr(node, "hidden", true);
	} else {
		ui.remove_attr(node, "hidden");
	}
}

/// Enables or disables a button (dimmed, not focusable, clicks ignored).
fn set_enabled(ui: &mut Ui<PatternEditor>, node: NodeId, enabled: bool) {
	if enabled {
		ui.remove_attr(node, "disabled");
	} else {
		ui.set_attr(node, "disabled", true);
	}
	ui.toggle_class(node, "dis", !enabled);
}

/// Appends a `<div class="…">` to `parent`.
fn div(ui: &mut Ui<PatternEditor>, parent: NodeId, class: &str) -> NodeId {
	let node = ui.create(Tag::Div);
	ui.add_class(node, class);
	ui.append(parent, node);
	node
}

/// Appends a text `<span class="…">` to `parent`.
fn text(ui: &mut Ui<PatternEditor>, parent: NodeId, class: &str, text: &str) -> NodeId {
	let node = ui.create(Tag::Span);
	ui.add_class(node, class);
	ui.append_text(node, text);
	ui.append(parent, node);
	node
}

/// Appends a small button `#id` running `action` on click (unless
/// disabled).
fn button(
	ui: &mut Ui<PatternEditor>,
	parent: NodeId,
	id: &str,
	label: &str,
	action: impl Fn(&mut PatternEditor) + 'static,
) -> ButtonHandle {
	let handle = Component::mount(Button::default().label(label).sm(true), ui, parent);
	let node = handle.root;
	ui.set_attr(node, "id", id.to_owned());
	ui.on(node, EventKind::Click, move |app: &mut PatternEditor, _| {
		if app.ui.attr(node, "disabled").is_none() {
			action(app);
		}
	});
	handle
}

/// A labeled color well for `slot`.
fn well(
	ui: &mut Ui<PatternEditor>,
	parent: NodeId,
	label: &str,
	on_change: impl Fn(&mut PatternEditor, &Option<String>) + 'static,
) -> ColorWellHandle<PatternEditor> {
	let field = div(ui, parent, "ed-color");
	let caption = text(ui, field, "ed-lbl", label);
	ui.set_attr(caption, "aria-hidden", "true");
	Component::mount(ColorWell::default().label(label).on_change(on_change), ui, field)
}

/// Mounts the editor's chrome and controls.
fn mount(ui: &mut Ui<PatternEditor>) -> Refs {
	let body = ui.body();
	let shell = div(ui, body, "ed");
	ui.set_attr(shell, "id", "root");
	let top = div(ui, shell, "ed-top");
	text(ui, top, "ed-title", TITLE);
	let panel = div(ui, shell, "ed-panel");

	// Presets.
	let side = div(ui, panel, "ed-side");
	let heading = ui.create(Tag::H2);
	ui.add_class(heading, "ed-h");
	ui.append_text(heading, "Presets");
	ui.append(side, heading);
	let list = div(ui, side, "ed-list");
	ui.set_attr(list, "role", "group");
	ui.set_attr(list, "aria-label", "Presets");
	let acts = div(ui, side, "ed-acts");
	let row = div(ui, acts, "ed-act-row");
	button(ui, row, "ed-save", "Save custom", |app| {
		let name = app.model.save_name(app.shared.borrow().presets());
		app.open_naming(Naming::Save, &name);
	});
	button(ui, row, "ed-import", "Import", PatternEditor::ask_import);
	let row = div(ui, acts, "ed-act-row");
	let rename = button(ui, row, "ed-rename", "Rename", |app| {
		let data = app.shared.borrow();
		let Some(preset) = app
			.model
			.selected_preset(data.presets())
			.filter(|preset| !preset.built_in)
		else {
			return;
		};
		let (id, name) = (preset.id.clone(), preset.name.clone());
		drop(data);
		app.open_naming(Naming::Rename(id), &name);
	});
	let delete = button(ui, row, "ed-delete", "Delete", PatternEditor::ask_delete);
	let row = div(ui, acts, "ed-act-row");
	let export = button(ui, row, "ed-export", "Export selected", PatternEditor::ask_export);
	let row = div(ui, acts, "ed-act-row");
	button(ui, row, "ed-clear-all", "Clear all", |app| {
		app.confirm("Clear all painted spots?".to_owned(), Confirm::ClearAll);
	});

	let name_form = div(ui, side, "ed-name");
	let name_title = text(ui, name_form, "ed-name-t", "Save custom preset");
	let name_field = Component::mount(
		TextField::default()
			.label("Preset name")
			.placeholder("Preset name")
			.sm(true)
			.on_commit(|app: &mut PatternEditor, _| app.finish_naming()),
		ui,
		name_form,
	);
	ui.on(name_field.input, EventKind::KeyDown, |app: &mut PatternEditor, ev: &mut Event| {
		if ev.key == Some(Key::Escape) {
			ev.prevent();
			ev.stop();
			app.close_naming();
		}
	});
	let row = div(ui, name_form, "ed-act-row");
	let name_ok = button(ui, row, "ed-name-ok", "Save", PatternEditor::finish_naming);
	ui.add_class(name_ok.root, "accent");
	button(ui, row, "ed-name-cancel", "Cancel", PatternEditor::close_naming);

	let status = text(ui, side, "ed-status", "");
	ui.set_attr(status, "role", "status");

	let divider = div(ui, panel, "ed-div");
	ui.set_attr(divider, "aria-hidden", "true");

	// Editor.
	let main = div(ui, panel, "ed-main");
	let mut parts = Segmented::default().on_change(|app: &mut PatternEditor, id: &str| {
		if let Some(part) = PatternPart::ALL.into_iter().find(|part| part.id() == id) {
			app.model.part = part;
			app.render();
		}
	});
	for part in PatternPart::ALL {
		parts = parts.option(part.id(), part_title(part));
	}
	let part = Component::mount(parts, ui, main);
	ui.add_class(part.root, "mode-seg");
	ui.add_class(part.root, "ed-parts");
	ui.set_attr(part.root, "aria-label", "Part");

	let colors = div(ui, main, "ed-row");
	let mut wells = Vec::new();
	for slot in [ColorSlot::Base, ColorSlot::Eyes, ColorSlot::EyeBg, ColorSlot::Outline] {
		wells.push(well(ui, colors, slot.label(), move |app, color| {
			app.set_color(slot, color.as_deref());
		}));
	}
	let odd_eye = Component::mount(
		Checkbox::default()
			.label("Odd-eye")
			.on_change(|app: &mut PatternEditor, &on| {
				app.model.set_odd_eye(on);
				app.commit();
				app.render();
			}),
		ui,
		colors,
	);
	ui.set_attr(odd_eye.root, "id", "ed-odd-eye");
	let odd_row = div(ui, main, "ed-row");
	for slot in [ColorSlot::EyeLeft, ColorSlot::EyeRight] {
		wells.push(well(ui, odd_row, slot.label(), move |app, color| {
			app.set_color(slot, color.as_deref());
		}));
	}

	let brushes = div(ui, main, "ed-row");
	let brush_color = well(ui, brushes, "Brush color", |app, color| {
		if let Some(hex) = color.as_deref().and_then(normalize_hex) {
			app.model.brush_color = hex;
		}
		app.render();
	});
	let brush_field = div(ui, brushes, "ed-color");
	let caption = text(ui, brush_field, "ed-lbl", "Brush");
	ui.set_attr(caption, "aria-hidden", "true");
	let mut sizes = Segmented::default().on_change(|app: &mut PatternEditor, size: &str| {
		if let Ok(size) = size.parse() {
			app.model.brush = size;
			app.render();
		}
	});
	for size in BRUSH_SIZES {
		sizes = sizes.option(size.to_string(), size.to_string());
	}
	let brush = Component::mount(sizes, ui, brush_field);
	ui.add_class(brush.root, "mode-seg");
	ui.add_class(brush.root, "ed-sizes");
	ui.set_attr(brush.root, "aria-label", "Brush size");
	let erase = Component::mount(
		Checkbox::default()
			.label("Erase")
			.on_change(|app: &mut PatternEditor, &on| {
				app.model.erasing = on;
				app.render();
			}),
		ui,
		brushes,
	);
	ui.set_attr(erase.root, "id", "ed-erase");
	button(ui, brushes, "ed-clear-part", "Clear part", |app| {
		let part = app.model.part;
		app.confirm(format!("Clear {} spots?", part_title(part)), Confirm::ClearPart(part));
	});

	let scroller = div(ui, main, "ed-grid-wrap");
	let grid = div(ui, scroller, "ed-grid");
	ui.set_attr(grid, "role", "img");
	ui.on(grid, EventKind::PointerDown, move |app: &mut PatternEditor, ev: &mut Event| {
		if ev.button != PointerButton::Primary {
			return;
		}
		// The press takes focus like any other (an open color picker or the
		// name field lets go of it).
		app.ui.set_pointer_capture(grid);
		app.stroke = Some(Stroke::default());
		app.stroke_at(ev.x, ev.y);
	});
	ui.on(grid, EventKind::PointerMove, |app: &mut PatternEditor, ev: &mut Event| {
		app.stroke_at(ev.x, ev.y);
	});
	ui.on(grid, EventKind::PointerUp, |app: &mut PatternEditor, _| app.end_stroke());
	ui.on(grid, EventKind::PointerCancel, |app: &mut PatternEditor, _| app.end_stroke());

	let palette = div(ui, main, "ed-palette");
	let heading = text(ui, palette, "ed-lbl", "Swatches");
	ui.set_attr(heading, "id", "ed-swatches");
	let swatch_grid = div(ui, palette, "ed-swatches");
	ui.set_attr(swatch_grid, "role", "group");
	ui.set_attr(swatch_grid, "aria-labelledby", "ed-swatches");
	let swatches = SWATCHES
		.iter()
		.map(|&hex| {
			let node = Button::default().mount(ui, swatch_grid).root;
			ui.add_class(node, "ed-sw");
			ui.style(node).var("--c", hex);
			ui.set_attr(node, "aria-label", format!("Brush color {hex}"));
			ui.set_attr(node, "title", hex);
			ui.on(node, EventKind::Click, move |app: &mut PatternEditor, _| {
				app.model.pick_swatch(hex);
				app.render();
			});
			(node, hex)
		})
		.collect();

	Refs {
		list,
		rename,
		delete,
		export,
		status,
		name_form,
		name_title,
		name_field,
		name_ok,
		part,
		wells,
		odd_eye,
		odd_row,
		brush_color,
		brush,
		erase,
		grid,
		swatches,
	}
}

impl Drop for PatternEditor {
	/// Closing the window (or dropping the editor any other way) mid-stroke
	/// saves what the stroke painted, as releasing the pointer would have.
	fn drop(&mut self) {
		if self.stroke.take().is_some_and(|stroke| stroke.changed) {
			self.commit();
		}
	}
}

impl GpuPolicy for PatternEditor {
	fn render_options(&mut self) -> RenderOptions {
		self
			.options
			.as_deref()
			.map_or_else(RenderOptions::default, Cell::get)
	}
}

impl Doc for PatternEditor {
	const SERVICES: &'static [stencil_window::Service] = &[stencil_system::service::<Self>()];

	fn gpu(&mut self) -> Option<&mut dyn GpuPolicy> {
		Some(self)
	}

	/// Shows a stroke's pending changes on the pet once they are due.
	fn tick(&mut self, _now_ms: f64) -> bool {
		if let Some(due) = self.preview_at {
			if self.ui.now >= due {
				self.preview_at = None;
				let pattern = self.model.published(self.shared.borrow().presets());
				self.shared.update(|data| data.preview_pattern(pattern));
			} else {
				self.ui.wake_at(due);
			}
		}
		false
	}

	/// Scrolls a newly selected preset into view.
	fn fit(&mut self, _now_ms: f64) -> bool {
		if !std::mem::take(&mut self.reveal) {
			return false;
		}
		let selected = self.model.selected_preset_id.as_deref();
		if let Some(row) = self
			.rows
			.iter()
			.find(|row| Some(row.id.as_str()) == selected)
		{
			self.ui.scroll_into_view(row.button, ScrollBlock::Nearest);
		}
		false
	}

	/// Follows the system appearance.
	fn preferences(&mut self, system: stencil_ui::Preferences) -> stencil_ui::Preferences {
		stencil_kit::Theme::follow(&mut self.ui, system)
	}
}

impl HasSystem for PatternEditor {
	fn system(&mut self) -> &mut System {
		&mut self.system
	}

	fn system_event(&mut self, event: &SystemEvent) {
		if let SystemEvent::Failed { call, error } = event {
			tracing::warn!(?call, %error, "a system call failed");
			self.model.status = error.to_string();
			self.render();
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn dropping_mid_stroke_saves_the_stroke() {
		let shared = Shared::new(Data::ephemeral());
		let before = shared.borrow().pattern().signature();
		let mut editor = PatternEditor::new(shared.clone());
		editor.model.erasing = false;
		editor.model.brush_color = "#123456".into();
		let (columns, rows) = crate::pattern::silhouettes::dimensions(editor.model.part);
		let painted = (0..rows)
			.flat_map(|y| (0..columns).map(move |x| (x, y)))
			.any(|(x, y)| editor.model.paint(x, y));
		assert!(painted);
		editor.stroke = Some(Stroke { changed: true, ..Stroke::default() });
		assert_eq!(shared.borrow().pattern().signature(), before, "nothing saved mid-stroke");
		drop(editor);
		assert_ne!(shared.borrow().pattern().signature(), before, "closing saves the stroke");
	}

	#[test]
	fn grid_label_follows_identical_looking_parts() {
		let mut editor = PatternEditor::new(Shared::new(Data::ephemeral()));
		let label = |editor: &PatternEditor| editor.ui.attr(editor.refs.grid, "aria-label").cloned();
		for part in [PatternPart::LegRl, PatternPart::LegRr] {
			editor.model.part = part;
			editor.render();
			let want = stencil_ui::AttrValue::from(format!("{} paint grid", part_title(part)));
			assert_eq!(label(&editor), Some(want));
		}
	}

	#[test]
	fn preset_list_rebuilds_only_when_presets_change() {
		let shared = Shared::new(Data::ephemeral());
		let mut editor = PatternEditor::new(shared.clone());
		let first = editor.rows.first().map(|row| row.button);
		editor.render();
		assert_eq!(editor.rows.first().map(|row| row.button), first, "unchanged presets: kept");
		shared.update(|data| data.update_presets(|_| ())).unwrap();
		editor.render();
		assert_ne!(editor.rows.first().map(|row| row.button), first, "a preset change rebuilds");
	}
}
