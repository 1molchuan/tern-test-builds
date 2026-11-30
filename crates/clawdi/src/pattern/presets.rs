//! Pattern presets: the built-ins, the user's custom presets, and the
//! import/export file formats.
//!
//! The store is pure data: it decodes and encodes bytes and takes the clock
//! and randomness from the caller. Reading and writing
//! `custom-presets.json` (and export files) is the host's job: after a
//! mutation, persist [`PresetStore::custom_file_json`].

use std::borrow::Cow;

use jiff::Timestamp;
use prost::Message as _;
use serde::{Deserialize, Deserializer, Serialize};
use stencil_i18n::tr;

use crate::{
	assets::{self, pb},
	pattern::{
		PatternModel,
		model::{DEFAULT_OUTLINE_COLOR, PatternPart, Spot, stable_json},
	},
};

/// Longest preset name, in characters.
const MAX_NAME_CHARS: usize = 60;

/// A named pattern.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PatternPreset {
	/// `black-cat`, … for built-ins; `custom-<ms>-<6 hex>` for custom ones.
	pub id:         String,
	/// Display name (trimmed, at most 60 characters).
	pub name:       String,
	/// ISO 8601 creation time (empty for built-ins).
	pub created_at: String,
	/// ISO 8601 last-change time (empty for built-ins).
	pub updated_at: String,
	/// The pattern, sanitized, with `selected_preset_id` set to `id`.
	pub pattern:    PatternModel,
	/// Shipped with the app (never persisted).
	#[serde(skip)]
	pub built_in:   bool,
}

impl PatternPreset {
	/// The UI name, distinct from the canonical name used in exports.
	pub fn display_name(&self) -> Cow<'_, str> {
		if self.built_in
			&& let Some(name) = Self::built_in_name(&self.id)
		{
			return name;
		}
		Cow::Borrowed(&self.name)
	}

	/// The localized name of a bundled preset, by its stable id.
	pub(crate) fn built_in_name(id: &str) -> Option<Cow<'static, str>> {
		match id {
			"black-cat" => Some(tr!("editor.preset.black-cat")),
			"white-cat" => Some(tr!("editor.preset.white-cat")),
			"cheese-cat" => Some(tr!("editor.preset.cheese-cat")),
			"siamese-cat" => Some(tr!("editor.preset.siamese-cat")),
			"mackerel-tabby" => Some(tr!("editor.preset.mackerel-tabby")),
			"brown-tabby" => Some(tr!("editor.preset.brown-tabby")),
			"calico-cat" => Some(tr!("editor.preset.calico-cat")),
			"russian-blue" => Some(tr!("editor.preset.russian-blue")),
			_ => None,
		}
	}

	/// A preset with a cleaned name and a sanitized pattern.
	pub fn new(
		id: String,
		name: &str,
		created_at: String,
		updated_at: String,
		pattern: &PatternModel,
		built_in: bool,
	) -> Self {
		Self {
			id,
			name: clean_name(name),
			created_at,
			updated_at,
			pattern: pattern.sanitized(),
			built_in,
		}
	}
}

impl<'de> Deserialize<'de> for PatternPreset {
	fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		#[derive(Deserialize)]
		#[serde(rename_all = "camelCase")]
		struct Raw {
			id:         Option<String>,
			name:       Option<String>,
			created_at: Option<String>,
			updated_at: Option<String>,
			pattern:    Option<PatternModel>,
		}
		let raw = Raw::deserialize(deserializer)?;
		Ok(Self {
			id:         raw.id.unwrap_or_default(),
			name:       clean_name(raw.name.as_deref().unwrap_or_default()),
			created_at: raw.created_at.unwrap_or_default(),
			updated_at: raw.updated_at.unwrap_or_default(),
			pattern:    raw.pattern.unwrap_or_default().sanitized(),
			built_in:   false,
		})
	}
}

/// Trimmed, at most 60 characters, `My preset` when blank.
pub fn clean_name(raw: &str) -> String {
	let trimmed = raw.trim();
	let default_name;
	let name = if trimmed.is_empty() {
		default_name = tr!("editor.preset.default-name");
		default_name.as_ref()
	} else {
		trimmed
	};
	name.chars().take(MAX_NAME_CHARS).collect()
}

/// `custom-presets.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomPresetsFile {
	/// Format version (1).
	pub version: i64,
	/// The custom presets.
	pub presets: Vec<PatternPreset>,
}

/// An exported preset file (`schemaVersion` 2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatternExport {
	/// 2.
	pub schema_version: i64,
	/// `clawdi`.
	pub app:            String,
	/// ISO 8601 export time.
	pub exported_at:    String,
	/// The preset.
	pub preset:         ExportPreset,
}

/// The preset inside a [`PatternExport`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportPreset {
	/// Display name.
	pub name:       String,
	/// ISO 8601 creation time.
	pub created_at: String,
	/// ISO 8601 last-change time.
	pub updated_at: String,
	/// The pattern.
	pub pattern:    PatternModel,
}

/// Why an import produced no presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PresetImportError {
	/// The file was exported by another app.
	#[error("this file was exported by another app")]
	UnsupportedApp,
	/// The file holds no preset with a pattern.
	#[error("this file contains no Clawdi pattern preset")]
	NoPreset,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportedPreset {
	name:       Option<String>,
	created_at: Option<String>,
	updated_at: Option<String>,
	pattern:    Option<PatternModel>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportEnvelope {
	#[serde(rename = "schemaVersion")]
	_schema_version: Option<i64>,
	app:             Option<String>,
	preset:          Option<ImportedPreset>,
	presets:         Option<Vec<ImportedPreset>>,
}

/// ISO 8601 UTC with second precision (`ISO8601DateFormatter`).
fn iso8601(now: Timestamp) -> String {
	now.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// A fresh custom preset id: `custom-<ms since epoch>-<6 hex>`.
fn custom_id(now: Timestamp, random: u32) -> String {
	format!("custom-{}-{:06x}", now.as_millisecond(), random & 0x00ff_ffff)
}

/// The export file name for a preset called `name`:
/// `clawdi-pattern-<slug>.json`.
pub fn export_filename(name: &str) -> String {
	let mut slug = String::with_capacity(name.len());
	let mut in_run = false;
	for ch in name.to_lowercase().chars() {
		if ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_' || ch == '-' {
			slug.push(ch);
			in_run = false;
		} else if !in_run {
			slug.push('-');
			in_run = true;
		}
	}
	let slug = slug.trim_matches('-');
	format!("clawdi-pattern-{}.json", if slug.is_empty() { "custom" } else { slug })
}

/// Why a built-in preset could not be decoded.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BuiltInPresetError {
	/// The preset has no pattern.
	#[error("built-in preset has no pattern")]
	NoPattern,
	/// A spot is not an `(x, y, palette index)` triple within the palette.
	#[error("built-in preset spot is malformed or outside the palette")]
	BadSpot,
}

/// `#RRGGBB` for `0xRRGGBB`.
fn hex(rgb: u32) -> String {
	format!("#{:06X}", rgb & 0x00ff_ffff)
}

/// The pattern a `presets.pb` entry stores (not yet sanitized).
pub fn pattern_from_pb(pattern: Option<pb::Pattern>) -> Result<PatternModel, BuiltInPresetError> {
	let pattern = pattern.ok_or(BuiltInPresetError::NoPattern)?;
	let mut model = PatternModel {
		selected_preset_id: None,
		base_color: hex(pattern.base_color),
		eye_color: hex(pattern.eye_color),
		eye_bg_color: hex(pattern.eye_bg_color),
		outline_color: pattern
			.outline_color
			.map_or_else(|| DEFAULT_OUTLINE_COLOR.to_owned(), hex),
		odd_eye: pattern.odd_eye,
		eye_color_left: hex(pattern.eye_color_left),
		eye_color_right: hex(pattern.eye_color_right),
		..PatternModel::default()
	};
	let parts = [
		(PatternPart::Head, pattern.head),
		(PatternPart::Body, pattern.body),
		(PatternPart::Tail, pattern.tail),
		(PatternPart::LegFl, pattern.leg_fl),
		(PatternPart::LegFr, pattern.leg_fr),
		(PatternPart::LegRl, pattern.leg_rl),
		(PatternPart::LegRr, pattern.leg_rr),
		(PatternPart::EarL, pattern.ear_l),
		(PatternPart::EarR, pattern.ear_r),
	];
	for (part, spots) in parts {
		let cells = spots.map_or_default(|spots| spots.cells);
		let (triples, rest) = cells.as_chunks::<3>();
		if !rest.is_empty() {
			return Err(BuiltInPresetError::BadSpot);
		}
		*model.spots_mut(part) = triples
			.iter()
			.map(|&[x, y, color]| {
				Some(Spot {
					x:     i32::try_from(x).ok()?,
					y:     i32::try_from(y).ok()?,
					color: hex(*pattern.palette.get(usize::try_from(color).ok()?)?),
				})
			})
			.collect::<Option<_>>()
			.ok_or(BuiltInPresetError::BadSpot)?;
	}
	Ok(model)
}

/// Built-in and custom presets.
#[derive(Clone, Debug)]
pub struct PresetStore {
	built_ins: Vec<PatternPreset>,
	custom:    Vec<PatternPreset>,
}

impl Default for PresetStore {
	fn default() -> Self {
		Self::new()
	}
}

impl PresetStore {
	/// The preset fresh installs start with.
	pub const DEFAULT_PRESET_ID: &str = "brown-tabby";

	/// The bundled built-ins and no custom presets.
	pub fn new() -> Self {
		Self { built_ins: Self::load_built_ins(), custom: Vec::new() }
	}

	fn load_built_ins() -> Vec<PatternPreset> {
		pb::Presets::decode(assets::PRESETS)
			.expect("bundled presets.pb is valid")
			.presets
			.into_iter()
			.filter_map(|preset| {
				let mut pattern = match pattern_from_pb(preset.pattern) {
					Ok(pattern) => pattern,
					Err(error) => {
						tracing::warn!(%error, id = preset.id, "skipping unreadable built-in preset");
						return None;
					},
				};
				pattern.selected_preset_id = Some(preset.id.clone());
				Some(PatternPreset::new(
					preset.id,
					&preset.name,
					String::new(),
					String::new(),
					&pattern,
					true,
				))
			})
			.collect()
	}

	/// Replaces the custom presets with those in `custom-presets.json`
	/// bytes; unreadable bytes (or none) mean no custom presets. Presets
	/// without an id are dropped.
	pub fn load_custom(&mut self, bytes: Option<&[u8]>) {
		let file = bytes
			.and_then(|bytes| serde_json::from_slice::<CustomPresetsFile>(bytes).ok())
			.map_or_default(|file| file.presets);
		self.custom = file
			.into_iter()
			.filter(|preset| !preset.id.is_empty())
			.map(|mut preset| {
				preset.name = clean_name(&preset.name);
				preset.built_in = false;
				preset.pattern = preset.pattern.sanitized();
				preset.pattern.selected_preset_id = Some(preset.id.clone());
				preset
			})
			.collect();
	}

	/// `custom-presets.json` for the current custom presets (pretty,
	/// sorted keys).
	pub fn custom_file_json(&self) -> String {
		let file = CustomPresetsFile { version: 1, presets: self.custom.clone() };
		let mut value = serde_json::to_value(&file).unwrap_or(serde_json::Value::Null);
		sort_keys(&mut value);
		serde_json::to_string_pretty(&value).unwrap_or_default()
	}

	/// The built-in presets in menu order.
	pub fn built_ins(&self) -> &[PatternPreset] {
		&self.built_ins
	}

	/// The custom presets in creation order.
	pub fn custom(&self) -> &[PatternPreset] {
		&self.custom
	}

	/// Built-ins then custom presets.
	pub fn all(&self) -> impl Iterator<Item = &PatternPreset> {
		self.built_ins.iter().chain(&self.custom)
	}

	/// The preset with `id`.
	pub fn get(&self, id: &str) -> Option<&PatternPreset> {
		self.all().find(|preset| preset.id == id)
	}

	/// The pattern for a fresh install: the brown tabby (the bare default
	/// pattern only if that built-in is missing).
	pub fn default_pattern(&self) -> PatternModel {
		self
			.get(Self::DEFAULT_PRESET_ID)
			.map_or_default(|preset| preset.pattern.clone())
	}

	/// The first preset that looks exactly like `pattern`.
	pub fn matching_preset(&self, pattern: &PatternModel) -> Option<&PatternPreset> {
		let signature = pattern.signature();
		self
			.all()
			.find(|preset| preset.pattern.signature() == signature)
	}

	/// Saves `pattern` as a new custom preset named (uniquely) `name`.
	pub fn add(
		&mut self,
		name: &str,
		pattern: &PatternModel,
		now: Timestamp,
		random: u32,
	) -> PatternPreset {
		let stamp = iso8601(now);
		self.push_custom(name, stamp.clone(), stamp, pattern, now, random)
	}

	fn push_custom(
		&mut self,
		name: &str,
		created_at: String,
		updated_at: String,
		pattern: &PatternModel,
		now: Timestamp,
		random: u32,
	) -> PatternPreset {
		let id = custom_id(now, random);
		let mut stored = pattern.sanitized();
		stored.selected_preset_id = Some(id.clone());
		let name = self.unique_name(name, None, now);
		let preset = PatternPreset::new(id, &name, created_at, updated_at, &stored, false);
		self.custom.push(preset.clone());
		preset
	}

	/// Replaces custom preset `id`'s pattern (and name, when given).
	pub fn update(
		&mut self,
		id: &str,
		name: Option<&str>,
		pattern: &PatternModel,
		now: Timestamp,
	) -> Option<PatternPreset> {
		let index = self.custom.iter().position(|preset| preset.id == id)?;
		let mut stored = pattern.sanitized();
		stored.selected_preset_id = Some(id.to_owned());
		if let Some(name) = name {
			self.custom[index].name = self.unique_name(name, Some(id), now);
		}
		let preset = &mut self.custom[index];
		preset.pattern = stored;
		preset.updated_at = iso8601(now);
		Some(preset.clone())
	}

	/// Renames custom preset `id` (uniquely); `false` when there is none.
	pub fn rename(&mut self, id: &str, name: &str, now: Timestamp) -> bool {
		let Some(index) = self.custom.iter().position(|preset| preset.id == id) else {
			return false;
		};
		self.custom[index].name = self.unique_name(name, Some(id), now);
		self.custom[index].updated_at = iso8601(now);
		true
	}

	/// Deletes custom preset `id`.
	pub fn delete(&mut self, id: &str) {
		self.custom.retain(|preset| preset.id != id);
	}

	/// The export file for preset `id` (built-in or custom): sorted-key JSON.
	pub fn export(&self, id: &str, now: Timestamp) -> Option<String> {
		let preset = self.get(id)?;
		Some(stable_json(&PatternExport {
			schema_version: 2,
			app:            "clawdi".to_owned(),
			exported_at:    iso8601(now),
			preset:         ExportPreset {
				name:       preset.name.clone(),
				created_at: preset.created_at.clone(),
				updated_at: preset.updated_at.clone(),
				pattern:    preset.pattern.sanitized(),
			},
		}))
	}

	/// Adds every preset in an import file as a new custom preset. Accepts a
	/// [`PatternExport`], a `{schemaVersion, app, preset | presets}`
	/// envelope, a bare preset array, or a [`CustomPresetsFile`]; a foreign
	/// `app` tag is rejected. `random` supplies each new id's suffix.
	pub fn import(
		&mut self,
		bytes: &[u8],
		now: Timestamp,
		mut random: impl FnMut() -> u32,
	) -> Result<Vec<PatternPreset>, PresetImportError> {
		let stamp = iso8601(now);
		let mut added = Vec::new();
		for item in imported_presets(bytes)? {
			let Some(pattern) = item.pattern else {
				continue;
			};
			let pick = |value: Option<String>| {
				value
					.filter(|v| !v.is_empty())
					.unwrap_or_else(|| stamp.clone())
			};
			added.push(self.push_custom(
				item.name.as_deref().unwrap_or_default(),
				pick(item.created_at),
				pick(item.updated_at),
				&pattern,
				now,
				random(),
			));
		}
		if added.is_empty() {
			return Err(PresetImportError::NoPreset);
		}
		Ok(added)
	}

	/// `base` (cleaned) if no other custom preset has that name, else the
	/// first free `base (1)` … `base (999)`, trimmed to fit 60 characters.
	pub fn unique_name(&self, base: &str, excluding: Option<&str>, now: Timestamp) -> String {
		let base = clean_name(base);
		let taken = |name: &str| {
			self
				.custom
				.iter()
				.any(|preset| Some(preset.id.as_str()) != excluding && preset.name == name)
		};
		if !taken(&base) {
			return base;
		}
		for i in 1..=999 {
			let suffix = format!(" ({i})");
			let keep = MAX_NAME_CHARS.saturating_sub(suffix.chars().count());
			let candidate: String = base.chars().take(keep).chain(suffix.chars()).collect();
			if !taken(&candidate) {
				return candidate;
			}
		}
		format!("{base}-{}", now.as_second())
			.chars()
			.take(MAX_NAME_CHARS)
			.collect()
	}
}

fn imported_presets(bytes: &[u8]) -> Result<Vec<ImportedPreset>, PresetImportError> {
	if let Ok(export) = serde_json::from_slice::<PatternExport>(bytes) {
		if export.app.to_lowercase() != "clawdi" {
			return Err(PresetImportError::UnsupportedApp);
		}
		let preset = export.preset;
		return Ok(vec![ImportedPreset {
			name:       Some(preset.name),
			created_at: Some(preset.created_at),
			updated_at: Some(preset.updated_at),
			pattern:    Some(preset.pattern),
		}]);
	}
	if let Ok(envelope) = serde_json::from_slice::<ImportEnvelope>(bytes) {
		if envelope
			.app
			.is_some_and(|app| app.to_lowercase() != "clawdi")
		{
			return Err(PresetImportError::UnsupportedApp);
		}
		let presets = envelope
			.presets
			.or_else(|| envelope.preset.map(|p| vec![p]))
			.unwrap_or_default();
		if !presets.is_empty() {
			return Ok(presets);
		}
	}
	if let Ok(presets) = serde_json::from_slice::<Vec<ImportedPreset>>(bytes)
		&& !presets.is_empty()
	{
		return Ok(presets);
	}
	if let Ok(file) = serde_json::from_slice::<CustomPresetsFile>(bytes)
		&& !file.presets.is_empty()
	{
		return Ok(file
			.presets
			.into_iter()
			.map(|preset| ImportedPreset {
				name:       Some(preset.name),
				created_at: Some(preset.created_at),
				updated_at: Some(preset.updated_at),
				pattern:    Some(preset.pattern),
			})
			.collect());
	}
	Err(PresetImportError::NoPreset)
}

fn sort_keys(value: &mut serde_json::Value) {
	match value {
		serde_json::Value::Object(map) => {
			map.sort_keys();
			map.values_mut().for_each(sort_keys);
		},
		serde_json::Value::Array(items) => items.iter_mut().for_each(sort_keys),
		_ => {},
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::pattern::Spot;

	fn now() -> Timestamp {
		Timestamp::from_second(1_700_000_000).unwrap()
	}

	#[test]
	fn export_import_app_tags_filename_and_name_collision_suffixes() {
		let mut store = PresetStore::new();
		let pattern = PatternModel {
			head: vec![Spot { x: 1, y: 2, color: "#FF00AA".into() }],
			..PatternModel::default()
		};
		let original = store.add("Round Trip", &pattern, now(), 0xabcdef);
		assert_eq!(original.id, "custom-1700000000000-abcdef");
		assert_eq!(original.created_at, "2023-11-14T22:13:20Z");
		let exported = store.export(&original.id, now()).unwrap();
		let json: serde_json::Value = serde_json::from_str(&exported).unwrap();
		assert_eq!(json["app"], "clawdi");
		assert_eq!(json["schemaVersion"], 2);
		assert_eq!(export_filename("Round Trip!"), "clawdi-pattern-round-trip.json");
		assert_eq!(export_filename("!!!"), "clawdi-pattern-custom.json");

		let mut ids = 1u32..;
		let imported = store
			.import(exported.as_bytes(), now(), || ids.next().unwrap())
			.unwrap();
		assert_eq!(imported.len(), 1);
		assert_eq!(imported[0].name, "Round Trip (1)");
		assert_eq!(imported[0].pattern.signature(), pattern.signature());
		let again = store
			.import(exported.as_bytes(), now(), || ids.next().unwrap())
			.unwrap();
		assert_eq!(again[0].name, "Round Trip (2)");
		assert_eq!(again[0].pattern.signature(), pattern.signature());

		let foreign = stable_json(&PatternExport {
			schema_version: 2,
			app:            "other-pet-app".into(),
			exported_at:    iso8601(now()),
			preset:         ExportPreset {
				name:       "Round Trip".into(),
				created_at: "old".into(),
				updated_at: "old".into(),
				pattern:    pattern.clone(),
			},
		});
		assert_eq!(
			store.import(foreign.as_bytes(), now(), || 0).unwrap_err(),
			PresetImportError::UnsupportedApp
		);
	}

	#[test]
	fn import_accepts_envelopes_arrays_and_custom_files() {
		let mut store = PresetStore::new();
		let envelope = br##"{"app":"Clawdi","presets":[{"name":"A","pattern":{"baseColor":"#123456"}},{"name":"skip"}]}"##;
		let added = store.import(envelope, now(), || 1).unwrap();
		assert_eq!(added.len(), 1);
		assert_eq!(added[0].pattern.base_color, "#123456");
		assert_eq!(added[0].created_at, "2023-11-14T22:13:20Z");

		let array = br#"[{"name":"B","createdAt":"then","pattern":{}}]"#;
		assert_eq!(store.import(array, now(), || 2).unwrap()[0].created_at, "then");

		let foreign = br#"{"app":"else","preset":{"pattern":{}}}"#;
		assert_eq!(
			store.import(foreign, now(), || 3).unwrap_err(),
			PresetImportError::UnsupportedApp
		);
		assert_eq!(store.import(b"not json", now(), || 4).unwrap_err(), PresetImportError::NoPreset);
		assert_eq!(
			store.import(br#"{"presets":[]}"#, now(), || 5).unwrap_err(),
			PresetImportError::NoPreset
		);
	}

	#[test]
	fn custom_file_round_trips_and_drops_idless_presets() {
		let mut store = PresetStore::new();
		let added = store.add("  ", &PatternModel::default(), now(), 7);
		assert_eq!(added.name, "My preset");
		let json = store.custom_file_json();
		let mut reloaded = PresetStore::new();
		reloaded.load_custom(Some(json.as_bytes()));
		assert_eq!(reloaded.custom(), store.custom());
		assert_eq!(
			reloaded.custom()[0].pattern.selected_preset_id.as_deref(),
			Some(added.id.as_str())
		);

		reloaded.load_custom(Some(br#"{"version":1,"presets":[{"name":"no id"}]}"#));
		assert!(reloaded.custom().is_empty());
		reloaded.load_custom(Some(b"garbage"));
		assert!(reloaded.custom().is_empty());
	}

	#[test]
	fn unique_name_suffix_fits_sixty_chars_and_excludes_self() {
		let mut store = PresetStore::new();
		let long = "x".repeat(70);
		let first = store.add(&long, &PatternModel::default(), now(), 1);
		assert_eq!(first.name.chars().count(), 60);
		let second = store.add(&long, &PatternModel::default(), now(), 2);
		assert_eq!(second.name, format!("{} (1)", "x".repeat(56)));
		assert_eq!(store.unique_name(&long, Some(&first.id), now()), "x".repeat(60));
	}

	#[test]
	fn default_pattern_is_brown_tabby_and_built_ins_load_distinctly() {
		let store = PresetStore::new();
		assert_eq!(store.built_ins().len(), 8);
		let brown = store.get(PresetStore::DEFAULT_PRESET_ID).unwrap();
		assert_eq!(store.default_pattern().signature(), brown.pattern.signature());
		assert_eq!(store.default_pattern().selected_preset_id.as_deref(), Some("brown-tabby"));
		assert_eq!(brown.name, "Brown tabby");
		assert_eq!(brown.pattern.base_color, "#C8A66E");
		assert_eq!(brown.pattern.resolved_eye_color(), "#A8761F");
		let mackerel = store.get("mackerel-tabby").unwrap();
		assert_eq!(mackerel.name, "Mackerel tabby");
		assert!(mackerel.built_in);
		assert_eq!(mackerel.pattern.base_color, "#FFFFFF");
		assert!(!mackerel.pattern.head.is_empty() && !mackerel.pattern.body.is_empty());
		assert_eq!(store.get("russian-blue").unwrap().name, "Russian Blue");
		assert_eq!(
			store
				.matching_preset(&mackerel.pattern)
				.map(|p| p.id.as_str()),
			Some("mackerel-tabby")
		);
	}
}
