//! The editor's state and rules, free of UI: the pattern being edited, the
//! selected part, brush and preset, and what painting, presets and the
//! color controls do to them (Swift `PatternEditorModel`).

use stencil_color::{Rgb8, Rgba8};
use stencil_i18n::tr;

use crate::pattern::{
	PatternModel, PatternPart, PatternPreset, PresetStore, Spot,
	model::{DEFAULT_BASE_COLOR, hex_or_default, parse_hex_rgb},
	silhouettes,
};

/// The brush sizes the editor offers, in cells per side.
pub const BRUSH_SIZES: [i32; 4] = [1, 2, 3, 5];

/// The palette under the grid: grays, oranges, browns and pinks.
pub const SWATCHES: [&str; 20] = [
	"#FFFFFF", "#CFCFCF", "#8F8F8F", "#4A4A4A", "#000000", "#FFF0CF", "#FFD28A", "#E8953D",
	"#B85F1F", "#6F3513", "#E7D0A8", "#B9925B", "#886943", "#5B3E25", "#2B1A0F", "#FFE6EF",
	"#FFB8CF", "#F06C99", "#C93668", "#7A1638",
];

/// The brush color a new editor starts with (AppKit's system orange).
pub const DEFAULT_BRUSH: &str = "#FF9500";

/// The part picker's label for `part`.
pub fn part_title(part: PatternPart) -> std::borrow::Cow<'static, str> {
	match part {
		PatternPart::Head => tr!("editor.part.head"),
		PatternPart::Body => tr!("editor.part.body"),
		PatternPart::Tail => tr!("editor.part.tail"),
		PatternPart::LegFl => tr!("editor.part.front-l"),
		PatternPart::LegFr => tr!("editor.part.front-r"),
		PatternPart::LegRl => tr!("editor.part.rear-l"),
		PatternPart::LegRr => tr!("editor.part.rear-r"),
		PatternPart::EarL => tr!("editor.part.ear-l"),
		PatternPart::EarR => tr!("editor.part.ear-r"),
	}
}

/// `raw` (`#rgb`, `#rrggbb`, `#rrggbbaa`, any case) as an upper-case
/// `#RRGGBB`, alpha dropped; `None` when it is no color.
pub fn normalize_hex(raw: &str) -> Option<String> {
	let color = Rgba8::parse_hex(raw.trim())?.rgb();
	Some(color.to_string().to_uppercase())
}

/// One paint-grid cell as drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellLook {
	/// Fill color.
	pub color:     Rgb8,
	/// Fill opacity: 1 for a spot, a faint base-color wash otherwise.
	pub alpha:     f32,
	/// Whether the cell is inside the part's silhouette.
	pub paintable: bool,
}

/// What the color controls edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorSlot {
	/// The fur.
	Base,
	/// Both irises.
	Eyes,
	/// The sclera.
	EyeBg,
	/// The sticker outline.
	Outline,
	/// The left iris (odd-eye).
	EyeLeft,
	/// The right iris (odd-eye).
	EyeRight,
}

impl ColorSlot {
	/// Every slot, in control order.
	pub const ALL: [Self; 6] =
		[Self::Base, Self::Eyes, Self::EyeBg, Self::Outline, Self::EyeLeft, Self::EyeRight];

	/// The control's label.
	pub fn label(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::Base => tr!("editor.color.base"),
			Self::Eyes => tr!("editor.color.eyes"),
			Self::EyeBg => tr!("editor.color.eye-bg"),
			Self::Outline => tr!("editor.color.outline"),
			Self::EyeLeft => tr!("editor.color.eye-left"),
			Self::EyeRight => tr!("editor.color.eye-right"),
		}
	}

	/// The slot's color in `pattern`, falling back like the Swift pickers
	/// (black for the fur and irises, white for the sclera and outline).
	pub fn get(self, pattern: &PatternModel) -> String {
		let (raw, fallback) = match self {
			Self::Base => (&pattern.base_color, "#000000"),
			Self::Eyes => (&pattern.eye_color, "#000000"),
			Self::EyeBg => (&pattern.eye_bg_color, "#FFFFFF"),
			Self::Outline => (&pattern.outline_color, "#FFFFFF"),
			Self::EyeLeft => (&pattern.eye_color_left, "#000000"),
			Self::EyeRight => (&pattern.eye_color_right, "#000000"),
		};
		hex_or_default(raw, fallback)
	}

	/// Sets the slot's color in `pattern`.
	fn set(self, pattern: &mut PatternModel, hex: String) {
		let field = match self {
			Self::Base => &mut pattern.base_color,
			Self::Eyes => &mut pattern.eye_color,
			Self::EyeBg => &mut pattern.eye_bg_color,
			Self::Outline => &mut pattern.outline_color,
			Self::EyeLeft => &mut pattern.eye_color_left,
			Self::EyeRight => &mut pattern.eye_color_right,
		};
		*field = hex;
	}
}

/// The last editor action's outcome, translated when drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
	/// A preset was selected.
	Applied {
		/// The preset's stored name.
		name:        String,
		/// The preset ID if its name comes from the catalog.
		built_in_id: Option<String>,
	},
	/// A custom preset was saved.
	Saved(String),
	/// The selected custom preset was renamed.
	Renamed,
	/// A custom preset was deleted.
	Deleted(String),
	/// Presets were imported.
	Imported(usize),
	/// A preset file was written.
	Exported {
		/// The preset's stored name.
		name:        String,
		/// The preset ID if its name comes from the catalog.
		built_in_id: Option<String>,
	},
	/// Diagnostic text supplied by the system.
	SystemError(stencil_platform::HostError),
}

impl Status {
	/// The message in the current locale.
	pub fn text(&self) -> std::borrow::Cow<'_, str> {
		let display_name = |id: &Option<String>| id.as_deref().and_then(PatternPreset::built_in_name);
		match self {
			Self::Applied { name, built_in_id } => {
				let display = display_name(built_in_id);
				tr!("editor.status.applied", name = display.as_deref().unwrap_or(name)).into()
			},
			Self::Exported { name, built_in_id } => {
				let display = display_name(built_in_id);
				tr!("editor.status.exported", name = display.as_deref().unwrap_or(name)).into()
			},
			Self::Saved(name) => tr!("editor.status.saved", name = name).into(),
			Self::Deleted(name) => tr!("editor.status.deleted", name = name).into(),
			Self::Renamed => tr!("editor.status.renamed"),
			Self::Imported(count) => tr!("editor.status.imported", count = *count).into(),
			Self::SystemError(error) => error.to_string().into(),
		}
	}
}

/// The editor's state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorModel {
	/// The pattern being edited.
	pub pattern:            PatternModel,
	/// The part the grid shows.
	pub part:               PatternPart,
	/// Brush color, `#RRGGBB`.
	pub brush_color:        String,
	/// Brush size in cells per side (one of [`BRUSH_SIZES`]).
	pub brush:              i32,
	/// Whether the brush erases.
	pub erasing:            bool,
	/// The highlighted preset; cleared by any edit.
	pub selected_preset_id: Option<String>,
	/// The last action's outcome, shown under the preset buttons.
	pub status:             Option<Status>,
}

impl EditorModel {
	/// Edits `pattern` (sanitized); the selection is its preset, else the
	/// first preset that looks the same.
	pub fn new(pattern: &PatternModel, presets: &PresetStore) -> Self {
		let pattern = pattern.sanitized();
		let selected_preset_id = pattern.selected_preset_id.clone().or_else(|| {
			presets
				.matching_preset(&pattern)
				.map(|preset| preset.id.clone())
		});
		Self {
			pattern,
			part: PatternPart::Head,
			brush_color: DEFAULT_BRUSH.to_owned(),
			brush: 1,
			erasing: false,
			selected_preset_id,
			status: None,
		}
	}

	/// The selected preset, if it still exists.
	pub fn selected_preset<'a>(&self, presets: &'a PresetStore) -> Option<&'a PatternPreset> {
		presets.get(self.selected_preset_id.as_deref()?)
	}

	/// Whether the selection is a custom preset (rename and delete apply).
	pub fn custom_selected(&self, presets: &PresetStore) -> bool {
		self
			.selected_preset(presets)
			.is_some_and(|preset| !preset.built_in)
	}

	/// The preset "Export selected" writes: the selection, else a preset
	/// that looks like the pattern.
	pub fn export_target<'a>(&self, presets: &'a PresetStore) -> Option<&'a PatternPreset> {
		self
			.selected_preset(presets)
			.or_else(|| presets.matching_preset(&self.pattern))
	}

	/// The name "Save custom" offers: the selected custom preset's, else
	/// `Custom`.
	pub fn save_name(&self, presets: &PresetStore) -> String {
		self
			.selected_preset(presets)
			.filter(|preset| !preset.built_in)
			.map_or_else(|| tr!("editor.name.default").into_owned(), |preset| preset.name.clone())
	}

	/// The pattern the pet shows and saves: sanitized, tagged with the
	/// preset it looks like (else the one it came from).
	pub fn published(&self, presets: &PresetStore) -> PatternModel {
		let mut pattern = self.pattern.sanitized();
		if let Some(preset) = presets.matching_preset(&pattern) {
			pattern.selected_preset_id = Some(preset.id.clone());
		}
		pattern
	}

	/// Paints (or erases) a brush-sized square at cell (`x`, `y`) of the
	/// selected part: the square starts `(brush - 1) / 2` cells up and left
	/// of the cell, and only cells on the grid and inside the silhouette
	/// change. Returns whether any did; then the preset selection clears.
	pub fn paint(&mut self, x: i32, y: i32) -> bool {
		let part = self.part;
		let (columns, rows) = silhouettes::dimensions(part);
		let color = self.brush_color.clone();
		let size = self.brush.clamp(1, 5);
		let (left, top) = (x - (size - 1) / 2, y - (size - 1) / 2);
		let mut spots = self.pattern.spots(part).to_vec();
		let mut changed = false;
		for yy in (top..top + size).filter(|yy| (0..rows).contains(yy)) {
			for xx in (left..left + size)
				.filter(|&xx| (0..columns).contains(&xx) && silhouettes::contains(part, xx, yy))
			{
				spots.retain(|spot| spot.x != xx || spot.y != yy);
				if !self.erasing {
					spots.push(Spot { x: xx, y: yy, color: color.clone() });
				}
				changed = true;
			}
		}
		if changed {
			self.pattern.selected_preset_id = None;
			self.selected_preset_id = None;
			*self.pattern.spots_mut(part) = spots;
		}
		changed
	}

	/// How cell (`x`, `y`) of the selected part looks: its spot's color
	/// (the last one there), else the base color, faint inside the
	/// silhouette and fainter outside.
	pub fn cell(&self, x: i32, y: i32) -> CellLook {
		let paintable = silhouettes::contains(self.part, x, y);
		let spot = self
			.pattern
			.spots(self.part)
			.iter()
			.rev()
			.find(|spot| spot.x == x && spot.y == y)
			.and_then(|spot| parse_hex_rgb(&spot.color));
		if let Some(color) = spot {
			return CellLook { color, alpha: 1.0, paintable };
		}
		let base = parse_hex_rgb(&self.pattern.base_color)
			.or_else(|| parse_hex_rgb(DEFAULT_BASE_COLOR))
			.unwrap_or(Rgb8::BLACK);
		CellLook { color: base, alpha: if paintable { 0.24 } else { 0.06 }, paintable }
	}

	/// Loads `preset`'s pattern and selects it.
	pub fn apply_preset(&mut self, preset: &PatternPreset) {
		let mut next = preset.pattern.sanitized();
		next.selected_preset_id = Some(preset.id.clone());
		self.selected_preset_id = Some(preset.id.clone());
		self.pattern = next;
		self.status = Some(Status::Applied {
			name:        preset.name.clone(),
			built_in_id: preset.built_in.then(|| preset.id.clone()),
		});
	}

	/// Sets one of the pattern's colors (`hex` normalized; ignored when it
	/// is no color).
	pub fn set_color(&mut self, slot: ColorSlot, hex: &str) {
		if let Some(hex) = normalize_hex(hex) {
			self.mutate(|pattern| slot.set(pattern, hex));
		}
	}

	/// Turns per-eye colors on or off.
	pub fn set_odd_eye(&mut self, on: bool) {
		self.mutate(|pattern| pattern.odd_eye = on);
	}

	/// Removes `part`'s spots.
	pub fn clear_part(&mut self, part: PatternPart) {
		self.mutate(|pattern| pattern.spots_mut(part).clear());
	}

	/// Removes every part's spots.
	pub fn clear_all(&mut self) {
		self.mutate(|pattern| {
			for part in PatternPart::ALL {
				pattern.spots_mut(part).clear();
			}
		});
	}

	/// Picks a palette swatch as the brush color; the brush paints again.
	pub fn pick_swatch(&mut self, hex: &str) {
		if let Some(hex) = normalize_hex(hex) {
			self.brush_color = hex;
			self.erasing = false;
		}
	}

	/// The preset `id` is gone: nothing is selected.
	pub fn deselect(&mut self) {
		self.selected_preset_id = None;
		self.pattern.selected_preset_id = None;
	}

	/// Edits the pattern as a custom one: the preset selection clears.
	fn mutate(&mut self, edit: impl FnOnce(&mut PatternModel)) {
		let mut next = self.pattern.clone();
		next.selected_preset_id = None;
		edit(&mut next);
		self.selected_preset_id = None;
		self.pattern = next;
	}
}

#[cfg(test)]
mod tests {
	use jiff::Timestamp;

	use super::*;

	fn model() -> (EditorModel, PresetStore) {
		let presets = PresetStore::new();
		let pattern = presets.default_pattern();
		(EditorModel::new(&pattern, &presets), presets)
	}

	/// The selected part's spots as `(x, y, color)`, row by row.
	fn cells(model: &EditorModel) -> Vec<(i32, i32, String)> {
		let mut cells: Vec<_> = model
			.pattern
			.spots(model.part)
			.iter()
			.map(|spot| (spot.x, spot.y, spot.color.clone()))
			.collect();
		cells.sort_by_key(|(x, y, _)| (*y, *x));
		cells
	}

	#[test]
	fn a_brush_paints_a_square_from_up_and_left_of_the_cell() {
		let (mut model, _) = model();
		model.clear_all();
		model.brush_color = "#123456".to_owned();
		model.brush = 3;
		assert!(model.paint(10, 8));
		let painted: Vec<_> = cells(&model).into_iter().map(|(x, y, _)| (x, y)).collect();
		let expected: Vec<_> = (7..10).flat_map(|y| (9..12).map(move |x| (x, y))).collect();
		assert_eq!(painted, expected);
		assert!(cells(&model).iter().all(|(_, _, c)| c == "#123456"));

		// Even sizes reach one more cell down and right than up and left.
		model.clear_all();
		model.brush = 2;
		model.paint(10, 8);
		let painted: Vec<_> = cells(&model).into_iter().map(|(x, y, _)| (x, y)).collect();
		assert_eq!(painted, [(10, 8), (11, 8), (10, 9), (11, 9)]);
	}

	#[test]
	fn painting_skips_cells_outside_the_grid_and_the_silhouette() {
		let (mut model, _) = model();
		model.clear_all();
		model.brush = 5;
		// The head's top-left corner lies outside its dome: a brush there
		// only reaches the cells the silhouette holds.
		assert!(model.paint(0, 0));
		for (x, y, _) in cells(&model) {
			assert!((0..3).contains(&x) && (0..3).contains(&y));
			assert!(silhouettes::contains(PatternPart::Head, x, y));
		}
		assert!(!silhouettes::contains(PatternPart::Head, 0, 0));
		// Entirely off the silhouette: nothing changes, the selection stays.
		model.selected_preset_id = Some("brown-tabby".to_owned());
		model.brush = 1;
		assert!(!model.paint(0, 0));
		assert!(!model.paint(-4, 30));
		assert_eq!(model.selected_preset_id.as_deref(), Some("brown-tabby"));
	}

	#[test]
	fn repainting_replaces_a_cell_and_erasing_removes_it() {
		let (mut model, _) = model();
		model.clear_all();
		model.brush_color = "#111111".to_owned();
		model.paint(10, 8);
		model.brush_color = "#222222".to_owned();
		model.paint(10, 8);
		assert_eq!(cells(&model), [(10, 8, "#222222".to_owned())]);
		assert_eq!(model.cell(10, 8).color, Rgb8::new(0x22, 0x22, 0x22));
		assert!((model.cell(10, 8).alpha - 1.0).abs() < f32::EPSILON);

		model.erasing = true;
		model.brush = 3;
		assert!(model.paint(10, 8));
		assert!(cells(&model).is_empty());
		// An unpainted cell shows the base color as a wash.
		let look = model.cell(10, 8);
		assert!(look.paintable && look.alpha < 0.5);
		assert!(model.cell(0, 0).alpha < look.alpha);
	}

	#[test]
	fn painting_clears_the_preset_selection_and_paints_only_the_selected_part() {
		let (mut model, presets) = model();
		assert_eq!(model.selected_preset_id.as_deref(), Some(PresetStore::DEFAULT_PRESET_ID));
		let body_before = model.pattern.body.clone();
		model.part = PatternPart::Head;
		assert!(model.paint(10, 8));
		assert_eq!(model.selected_preset_id, None);
		assert_eq!(model.pattern.selected_preset_id, None);
		assert_eq!(model.pattern.body, body_before);
		assert!(model.selected_preset(&presets).is_none());
	}

	#[test]
	fn new_selects_the_patterns_preset_or_a_lookalike() {
		let presets = PresetStore::new();
		let preset = presets.built_ins()[1].clone();
		let mut pattern = preset.pattern.clone();
		pattern.selected_preset_id = None;
		assert_eq!(EditorModel::new(&pattern, &presets).selected_preset_id, Some(preset.id));
		pattern.selected_preset_id = Some("custom-gone".to_owned());
		assert_eq!(
			EditorModel::new(&pattern, &presets)
				.selected_preset_id
				.as_deref(),
			Some("custom-gone")
		);
		pattern.selected_preset_id = None;
		pattern
			.head
			.push(Spot { x: 10, y: 8, color: "#ABCDEF".to_owned() });
		assert_eq!(EditorModel::new(&pattern, &presets).selected_preset_id, None);
	}

	#[test]
	fn applying_a_preset_selects_it_and_any_edit_deselects() {
		let (mut model, presets) = model();
		let preset = presets.built_ins()[2].clone();
		model.apply_preset(&preset);
		assert_eq!(model.selected_preset_id.as_deref(), Some(preset.id.as_str()));
		assert_eq!(model.pattern.selected_preset_id.as_deref(), Some(preset.id.as_str()));
		assert_eq!(model.status.as_ref().unwrap().text(), format!("Applied {}", preset.name));
		assert!(model.export_target(&presets).is_some());
		assert!(!model.custom_selected(&presets));

		for edit in [
			|m: &mut EditorModel| m.set_color(ColorSlot::Base, "#ff0000"),
			|m: &mut EditorModel| m.set_odd_eye(true),
			|m: &mut EditorModel| m.clear_part(PatternPart::Head),
			EditorModel::clear_all,
		] {
			model.apply_preset(&preset);
			edit(&mut model);
			assert_eq!(model.selected_preset_id, None);
			assert_eq!(model.pattern.selected_preset_id, None);
		}
		// A swatch changes the brush, not the pattern.
		model.apply_preset(&preset);
		model.erasing = true;
		model.pick_swatch("#E8953D");
		assert_eq!(model.brush_color, "#E8953D");
		assert!(!model.erasing);
		assert_eq!(model.selected_preset_id.as_deref(), Some(preset.id.as_str()));
	}

	#[test]
	fn colors_normalize_and_odd_eyes_resolve_per_side() {
		let (mut model, _) = model();
		model.set_color(ColorSlot::Base, "#3d6fff80");
		assert_eq!(model.pattern.base_color, "#3D6FFF");
		model.set_color(ColorSlot::Base, "nope");
		assert_eq!(model.pattern.base_color, "#3D6FFF");
		model.set_odd_eye(true);
		model.set_color(ColorSlot::EyeLeft, "#00ff00");
		model.set_color(ColorSlot::EyeRight, "#0000ff");
		assert_eq!(model.pattern.resolved_eye_color_left(), "#00FF00");
		assert_eq!(model.pattern.resolved_eye_color_right(), "#0000FF");
		assert_eq!(ColorSlot::EyeLeft.get(&model.pattern), "#00FF00");
	}

	#[test]
	fn custom_presets_drive_rename_export_and_the_save_name() {
		let (mut model, mut presets) = model();
		assert_eq!(model.save_name(&presets), "Custom");
		model.paint(10, 8);
		assert!(model.export_target(&presets).is_none());
		let now = Timestamp::from_second(1_767_225_600).expect("valid");
		let saved = presets.add("Spotty", &model.pattern, now, 7);
		model.apply_preset(&saved);
		assert!(model.custom_selected(&presets));
		assert_eq!(model.save_name(&presets), "Spotty");
		assert_eq!(model.export_target(&presets).map(|p| p.id.as_str()), Some(saved.id.as_str()));
		// The published pattern names the preset it looks like.
		model.deselect();
		assert_eq!(model.published(&presets).selected_preset_id, Some(saved.id.clone()));
		presets.delete(&saved.id);
		assert_eq!(model.published(&presets).selected_preset_id, None);
		assert!(!model.custom_selected(&presets));
	}

	#[test]
	fn hex_normalization_accepts_css_forms() {
		assert_eq!(normalize_hex("#abc").as_deref(), Some("#AABBCC"));
		assert_eq!(normalize_hex(" #3d6fff ").as_deref(), Some("#3D6FFF"));
		assert_eq!(normalize_hex("#3d6fff80").as_deref(), Some("#3D6FFF"));
		assert_eq!(normalize_hex("#12345"), None);
	}
}
