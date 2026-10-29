//! [`Data`]: the state every Clawdi window reads and edits on the main
//! thread: settings, the coat pattern and the preset store, persisted in the
//! data directory ([`AppPaths`]).
//!
//! The pet, the pattern editor and the reminders window each hold a
//! [`Shared<Data>`](stencil_window::Shared). Every change goes through
//! [`Shared::update`](stencil_window::Shared::update), which bumps
//! [`Shared::revision`](stencil_window::Shared::revision); the pet compares
//! it on its next tick to pick the change up (it ticks continuously while
//! visible). Headless sessions keep everything in memory, starting from the
//! defaults, so goldens never read or write the user's files.

use std::fs;

use crate::{
	features::{
		settings::Settings,
		store::{AppPaths, JsonFileStore, StoreError, write_atomic},
	},
	pattern::{PatternModel, presets::PresetStore},
};

/// The files [`Data`] persists to.
struct Files {
	/// Where everything lives.
	paths:    AppPaths,
	/// `settings.json`.
	settings: JsonFileStore<Settings>,
	/// `pattern.json`.
	pattern:  JsonFileStore<PatternModel>,
}

/// Settings, pattern and presets shared by every window.
pub struct Data {
	/// `None` headless: nothing is read or written.
	files:            Option<Files>,
	/// The user's settings.
	settings:         Settings,
	/// The cat's coat.
	pattern:          PatternModel,
	/// Built-in and custom presets.
	presets:          PresetStore,
	/// Bumped by every preset change.
	presets_revision: u64,
}

impl Data {
	/// Loads settings, pattern and custom presets from `paths` (each missing
	/// or unreadable file falls back to its default: a fresh install gets the
	/// brown tabby coat).
	pub fn load(paths: AppPaths) -> Self {
		let settings = JsonFileStore::new(paths.settings.clone());
		let pattern = JsonFileStore::new(paths.pattern.clone());
		let mut presets = PresetStore::new();
		presets.load_custom(fs::read(&paths.custom_presets).ok().as_deref());
		let loaded_settings = settings.load(Settings::default);
		let loaded_pattern = pattern.load(|| presets.default_pattern());
		Self {
			settings: loaded_settings,
			pattern: loaded_pattern,
			presets,
			files: Some(Files { paths, settings, pattern }),
			presets_revision: 0,
		}
	}

	/// Defaults in memory, persisting nothing (headless sessions).
	pub fn ephemeral() -> Self {
		let presets = PresetStore::new();
		Self {
			settings: Settings::default(),
			pattern: presets.default_pattern(),
			presets,
			files: None,
			presets_revision: 0,
		}
	}

	/// The data directory's files; `None` headless.
	pub fn paths(&self) -> Option<&AppPaths> {
		self.files.as_ref().map(|files| &files.paths)
	}

	/// The current settings.
	pub const fn settings(&self) -> &Settings {
		&self.settings
	}

	/// Edits the settings, sanitizes and saves them.
	///
	/// # Errors
	/// Writing `settings.json` failed; the in-memory change stays.
	pub fn update_settings(&mut self, edit: impl FnOnce(&mut Settings)) -> Result<(), StoreError> {
		edit(&mut self.settings);
		self.settings = self.settings.sanitized();
		self
			.files
			.as_ref()
			.map_or(Ok(()), |files| files.settings.save(&self.settings))
	}

	/// The cat's coat.
	pub const fn pattern(&self) -> &PatternModel {
		&self.pattern
	}

	/// Shows `pattern` without saving it (live painting in the editor; end
	/// the stroke with [`Data::save_pattern`]).
	pub fn preview_pattern(&mut self, pattern: PatternModel) {
		self.pattern = pattern.sanitized();
	}

	/// Shows and saves `pattern`.
	///
	/// # Errors
	/// Writing `pattern.json` failed; the in-memory change stays.
	pub fn save_pattern(&mut self, pattern: PatternModel) -> Result<(), StoreError> {
		self.preview_pattern(pattern);
		self
			.files
			.as_ref()
			.map_or(Ok(()), |files| files.pattern.save(&self.pattern))
	}

	/// Bumped by every change to the presets (a cheaper cache key than
	/// [`Shared::revision`](stencil_window::Shared::revision), which pattern
	/// previews also move).
	pub const fn presets_revision(&self) -> u64 {
		self.presets_revision
	}

	/// The preset store.
	pub const fn presets(&self) -> &PresetStore {
		&self.presets
	}

	/// Edits the preset store and saves the custom presets.
	///
	/// # Errors
	/// Writing `custom-presets.json` failed; the in-memory change stays.
	pub fn update_presets<R>(
		&mut self,
		edit: impl FnOnce(&mut PresetStore) -> R,
	) -> Result<R, StoreError> {
		let result = edit(&mut self.presets);
		let json = self.presets.custom_file_json();
		self.presets_revision = self.presets_revision.wrapping_add(1);
		if let Some(files) = &self.files {
			write_atomic(&files.paths.custom_presets, json.as_bytes())?;
		}
		Ok(result)
	}
}
