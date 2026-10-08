//! [`Shared`]: the state every Clawdi window reads and edits on the main
//! thread: settings, the coat pattern and the preset store, persisted in the
//! data directory ([`AppPaths`]).
//!
//! The pet, the pattern editor and the reminders window each hold an
//! `Rc<Shared>`. Every change bumps [`Shared::revision`], which the pet
//! compares on its next tick to pick the change up (it ticks continuously
//! while visible). Headless sessions keep everything in memory, starting
//! from the defaults, so goldens never read or write the user's files.

use std::{
	cell::{Cell, Ref, RefCell},
	fs,
};

use crate::{
	features::{
		settings::Settings,
		store::{AppPaths, JsonFileStore, StoreError, write_atomic},
	},
	pattern::{PatternModel, presets::PresetStore},
};

/// The files [`Shared`] persists to.
struct Files {
	/// Where everything lives.
	paths:    AppPaths,
	/// `settings.json`.
	settings: JsonFileStore<Settings>,
	/// `pattern.json`.
	pattern:  JsonFileStore<PatternModel>,
}

/// Settings, pattern and presets shared by every window.
pub struct Shared {
	/// `None` headless: nothing is read or written.
	files:            Option<Files>,
	/// The user's settings.
	settings:         RefCell<Settings>,
	/// The cat's coat.
	pattern:          RefCell<PatternModel>,
	/// Built-in and custom presets.
	presets:          RefCell<PresetStore>,
	/// Bumped by every change.
	revision:         Cell<u64>,
	/// Bumped by every preset change.
	presets_revision: Cell<u64>,
}

impl Shared {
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
			settings:         RefCell::new(loaded_settings),
			pattern:          RefCell::new(loaded_pattern),
			presets:          RefCell::new(presets),
			files:            Some(Files { paths, settings, pattern }),
			revision:         Cell::new(0),
			presets_revision: Cell::new(0),
		}
	}

	/// Defaults in memory, persisting nothing (headless sessions).
	pub fn ephemeral() -> Self {
		let presets = PresetStore::new();
		Self {
			settings:         RefCell::new(Settings::default()),
			pattern:          RefCell::new(presets.default_pattern()),
			presets:          RefCell::new(presets),
			files:            None,
			revision:         Cell::new(0),
			presets_revision: Cell::new(0),
		}
	}

	/// The data directory's files; `None` headless.
	pub fn paths(&self) -> Option<&AppPaths> {
		self.files.as_ref().map(|files| &files.paths)
	}

	/// Bumped by every change made through this value.
	pub const fn revision(&self) -> u64 {
		self.revision.get()
	}

	/// The current settings.
	pub fn settings(&self) -> Ref<'_, Settings> {
		self.settings.borrow()
	}

	/// Edits the settings, sanitizes and saves them.
	///
	/// # Errors
	/// Writing `settings.json` failed; the in-memory change stays.
	pub fn update_settings(&self, edit: impl FnOnce(&mut Settings)) -> Result<(), StoreError> {
		let sanitized = {
			let mut settings = self.settings.borrow_mut();
			edit(&mut settings);
			*settings = settings.sanitized();
			settings.clone()
		};
		self.bump();
		self
			.files
			.as_ref()
			.map_or(Ok(()), |files| files.settings.save(&sanitized))
	}

	/// The cat's coat.
	pub fn pattern(&self) -> Ref<'_, PatternModel> {
		self.pattern.borrow()
	}

	/// Shows `pattern` without saving it (live painting in the editor; end
	/// the stroke with [`Shared::save_pattern`]).
	pub fn preview_pattern(&self, pattern: PatternModel) {
		*self.pattern.borrow_mut() = pattern.sanitized();
		self.bump();
	}

	/// Shows and saves `pattern`.
	///
	/// # Errors
	/// Writing `pattern.json` failed; the in-memory change stays.
	pub fn save_pattern(&self, pattern: PatternModel) -> Result<(), StoreError> {
		self.preview_pattern(pattern);
		let pattern = self.pattern.borrow();
		self
			.files
			.as_ref()
			.map_or(Ok(()), |files| files.pattern.save(&pattern))
	}

	/// Bumped by every change to the presets (a cheaper cache key than
	/// [`Shared::revision`], which pattern previews also move).
	pub const fn presets_revision(&self) -> u64 {
		self.presets_revision.get()
	}

	/// The preset store.
	pub fn presets(&self) -> Ref<'_, PresetStore> {
		self.presets.borrow()
	}

	/// Edits the preset store and saves the custom presets.
	///
	/// # Errors
	/// Writing `custom-presets.json` failed; the in-memory change stays.
	pub fn update_presets<R>(
		&self,
		edit: impl FnOnce(&mut PresetStore) -> R,
	) -> Result<R, StoreError> {
		let (result, json) = {
			let mut presets = self.presets.borrow_mut();
			let result = edit(&mut presets);
			(result, presets.custom_file_json())
		};
		self.bump();
		self
			.presets_revision
			.set(self.presets_revision.get().wrapping_add(1));
		if let Some(files) = &self.files {
			write_atomic(&files.paths.custom_presets, json.as_bytes())?;
		}
		Ok(result)
	}

	/// Marks a change.
	fn bump(&self) {
		self.revision.set(self.revision.get().wrapping_add(1));
	}
}
