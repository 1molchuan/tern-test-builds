//! The pet's menus (port of `MenuBuilder`).
//!
//! The context menu ([`context_menu`], Swift's `contextMenu()`) and the
//! actions behind its rows ([`MenuAction`], [`Pet::run_menu_action`]). The
//! menu bar is Tern's: the pet has none.
//!
//! Every row is a [`MenuAction`] with a stable id; the menu is rebuilt from
//! the settings each time it opens.

use stencil_kit::MenuData;
use stencil_window::{Action, Menu};

use super::Pet;
use crate::{features::settings::Settings, motion::layout::WindowGeometry, render::PetSkin};

/// Pet size steps of Smaller and Larger, points.
const SIZE_STEP: i64 = 20;
/// Smallest and largest pet sizes the steps reach.
const SIZE_RANGE: (i64, i64) = (20, 400);
/// Stretch ▸ intervals in minutes (0 is Off).
pub const STRETCH_MINUTES: [u32; 9] = [0, 10, 15, 20, 30, 45, 60, 90, 120];
/// Task-complete sound ▸ volumes in tenths (0 is Off).
pub const VOLUME_TENTHS: [u8; 4] = [0, 1, 6, 9];

/// A menu row's action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuAction {
	/// Stretch ▸ Stretch now.
	StretchNow,
	/// Stretch ▸ Off (0) or Every N min.
	StretchEvery(u32),
	/// Pattern editor…
	PatternEditor,
	/// Character ▸ a skin.
	Skin(PetSkin),
	/// Task-complete sound ▸ a volume in tenths (0 is Off).
	Volume(u8),
	/// Size ▸ Smaller (20 points less, at least 20).
	Smaller,
	/// Size ▸ Larger (20 points more, at most 400).
	Larger,
	/// Size ▸ Reset (the default size).
	ResetSize,
	/// Size ▸ one of [`WindowGeometry::PET_SIZE_OPTIONS`].
	Size(u32),
	/// Hide Clawdi: the pet goes away until the palette brings it back.
	Hide,
}

impl MenuAction {
	/// The row's id.
	pub fn id(self) -> String {
		match self {
			Self::StretchNow => "stretch.now".to_owned(),
			Self::StretchEvery(0) => "stretch.off".to_owned(),
			Self::StretchEvery(min) => format!("stretch.every.{min}"),
			Self::PatternEditor => "pattern-editor".to_owned(),
			Self::Skin(skin) => format!("skin.{}", skin_key(skin)),
			Self::Volume(0) => "sound.off".to_owned(),
			Self::Volume(tenths) => format!("sound.0.{tenths}"),
			Self::Smaller => "size.smaller".to_owned(),
			Self::Larger => "size.larger".to_owned(),
			Self::ResetSize => "size.reset".to_owned(),
			Self::Size(px) => format!("size.{px}"),
			Self::Hide => "hide".to_owned(),
		}
	}

	/// The action of row `id`.
	pub fn parse(id: &str) -> Option<Self> {
		let fixed = match id {
			"stretch.now" => Some(Self::StretchNow),
			"stretch.off" => Some(Self::StretchEvery(0)),
			"pattern-editor" => Some(Self::PatternEditor),
			"sound.off" => Some(Self::Volume(0)),
			"size.smaller" => Some(Self::Smaller),
			"size.larger" => Some(Self::Larger),
			"size.reset" => Some(Self::ResetSize),
			"hide" => Some(Self::Hide),
			_ => None,
		};
		if fixed.is_some() {
			return fixed;
		}
		let number = |prefix: &str, allowed: &[u32]| {
			id.strip_prefix(prefix)
				.and_then(|n| n.parse::<u32>().ok())
				.filter(|n| allowed.contains(n))
		};
		if let Some(min) = number("stretch.every.", &STRETCH_MINUTES[1..]) {
			return Some(Self::StretchEvery(min));
		}
		if let Some(px) = number("size.", &WindowGeometry::PET_SIZE_OPTIONS) {
			return Some(Self::Size(px));
		}
		if let Some(tenths) = id.strip_prefix("sound.0.") {
			return tenths
				.parse::<u8>()
				.ok()
				.filter(|t| *t > 0 && VOLUME_TENTHS.contains(t))
				.map(Self::Volume);
		}
		let key = id.strip_prefix("skin.")?;
		PetSkin::ALL
			.into_iter()
			.find(|skin| skin_key(*skin) == key)
			.map(Self::Skin)
	}

	/// An action row for this action labeled `label`.
	pub fn row(self, label: impl Into<String>) -> MenuData<Self> {
		MenuData::new(self, label)
	}
}

/// The skin's settings value (`cat`, `flower-claude`).
pub const fn skin_key(skin: PetSkin) -> &'static str {
	match skin {
		PetSkin::Cat => "cat",
		PetSkin::FlowerClaude => "flower-claude",
	}
}

/// The context menu for `settings` (Swift's `contextMenu()`).
pub fn context_menu(settings: &Settings) -> Menu {
	use stencil_i18n::tr;
	let mut stretch = vec![MenuAction::StretchNow.row(tr!("pet_menu.stretch_now"))];
	for min in STRETCH_MINUTES {
		let label = if min == 0 {
			tr!("pet_menu.off").into_owned()
		} else {
			tr!("pet_menu.stretch_interval", count = min)
		};
		stretch.push(
			MenuAction::StretchEvery(min)
				.row(label)
				.checked(settings.stretch_interval_min == i64::from(min)),
		);
	}

	let mut character = Vec::new();
	for skin in PetSkin::ALL {
		character.push(
			MenuAction::Skin(skin)
				.row(skin.display_name())
				.checked(settings.skin == skin),
		);
	}

	let mut sound = Vec::new();
	let locale = stencil_i18n::active_locale();
	for tenths in VOLUME_TENTHS {
		let volume = f64::from(tenths) / 10.0;
		let label = if tenths == 0 {
			tr!("pet_menu.off").into_owned()
		} else {
			stencil_i18n::format_float(&locale, volume, Some(1))
		};
		sound.push(
			MenuAction::Volume(tenths)
				.row(label)
				.checked((settings.task_complete_sound_volume - volume).abs() < 0.001),
		);
	}

	let mut size = vec![
		MenuAction::Smaller.row(tr!("pet_menu.smaller")),
		MenuAction::Larger.row(tr!("pet_menu.larger")),
		MenuAction::ResetSize.row(tr!("pet_menu.reset_size")),
	];
	for px in WindowGeometry::PET_SIZE_OPTIONS {
		size.push(
			MenuAction::Size(px)
				.row(tr!("pet_menu.size_pixels", count = px))
				.checked(settings.pet_size == i64::from(px)),
		);
	}

	native_menu(vec![
		MenuData::submenu(tr!("pet_menu.stretch"), stretch),
		MenuAction::PatternEditor
			.row(tr!("pet_menu.pattern_editor"))
			.after_separator(),
		MenuData::submenu(tr!("pet_menu.character"), character),
		MenuData::submenu(tr!("pet_menu.task_complete_sound"), sound),
		MenuData::submenu(tr!("pet_menu.size"), size),
		MenuAction::Hide.row(tr!("pet_menu.hide")).after_separator(),
	])
}

/// Converts shared rows at the native-window boundary.
fn native_menu(rows: Vec<MenuData<MenuAction>>) -> Menu {
	let mut menu = Menu::new();
	for row in rows {
		if row.separator {
			menu = menu.separator();
		}
		if let Some(command) = row.command {
			let mut action = Action::new(command.id(), row.label);
			if let Some(checked) = row.checked {
				action = action.checked(checked);
			}
			menu = menu.item(action);
		} else {
			menu = menu.submenu(row.label, native_menu(row.submenu));
		}
	}
	menu
}

impl Pet {
	/// The context menu for the current state.
	pub fn context_menu(&self) -> Menu {
		context_menu(self.shared.borrow().settings())
	}

	/// Opens the context menu at view point `x`, `y`.
	pub fn open_context_menu(&mut self, x: f32, y: f32) {
		let menu = self.context_menu();
		self.menus.popup(menu, x, y);
	}

	/// Performs the row `id`; returns whether it was one of the pet's.
	pub fn run_menu_action(&mut self, id: &str) -> bool {
		let Some(action) = MenuAction::parse(id) else {
			return false;
		};
		match action {
			MenuAction::StretchNow => self.run_stretch_sequence(),
			MenuAction::StretchEvery(min) => {
				self.edit_settings(|s| s.stretch_interval_min = i64::from(min));
			},
			MenuAction::PatternEditor => self.request_pattern_editor(),
			MenuAction::Skin(skin) => {
				if self.shared.borrow().settings().skin != skin {
					self.edit_settings(|s| s.skin = skin);
				}
			},
			MenuAction::Volume(tenths) => {
				self.edit_settings(|s| s.task_complete_sound_volume = f64::from(tenths) / 10.0);
			},
			MenuAction::Smaller => {
				let size = self.shared.borrow().settings().pet_size;
				self.set_pet_size((size - SIZE_STEP).max(SIZE_RANGE.0));
			},
			MenuAction::Larger => {
				let size = self.shared.borrow().settings().pet_size;
				self.set_pet_size((size + SIZE_STEP).min(SIZE_RANGE.1));
			},
			MenuAction::ResetSize => self.set_pet_size(i64::from(WindowGeometry::DEFAULT_SIZE)),
			MenuAction::Size(px) => self.set_pet_size(i64::from(px)),
			MenuAction::Hide => self.hide_requested = true,
		}
		true
	}

	/// Sets the pet size; the window resizes on the next frame.
	pub fn set_pet_size(&mut self, size: i64) {
		self.edit_settings(|s| s.pet_size = size);
	}
}

#[cfg(test)]
mod tests {
	use stencil_window::MenuItem;

	use super::*;

	#[test]
	fn ids_round_trip() {
		let mut actions = vec![
			MenuAction::StretchNow,
			MenuAction::PatternEditor,
			MenuAction::Smaller,
			MenuAction::Larger,
			MenuAction::ResetSize,
			MenuAction::Hide,
		];
		actions.extend(STRETCH_MINUTES.map(MenuAction::StretchEvery));
		actions.extend(VOLUME_TENTHS.map(MenuAction::Volume));
		actions.extend(WindowGeometry::PET_SIZE_OPTIONS.map(MenuAction::Size));
		actions.extend(PetSkin::ALL.map(MenuAction::Skin));
		for action in actions {
			assert_eq!(MenuAction::parse(&action.id()), Some(action), "{}", action.id());
		}
		for bogus in ["skin.dog", "bogus", "stretch.every.17", "sound.0.5", "size.7"] {
			assert_eq!(MenuAction::parse(bogus), None, "{bogus}");
		}
	}

	/// The labels of `menu`'s rows (`—` for separators, `Label ▸` for
	/// submenus, `✓` before checked rows).
	fn labels(menu: &Menu) -> Vec<String> {
		menu
			.items
			.iter()
			.map(|item| match item {
				MenuItem::Action(action) => {
					let on = action.check.is_some_and(|check| check.is_on());
					format!("{}{}", if on { "✓ " } else { "" }, action.label)
				},
				MenuItem::Submenu(sub) => format!("{} ▸", sub.label),
				MenuItem::Separator => "—".to_owned(),
				other => format!("{other:?}"),
			})
			.collect()
	}

	/// The submenu labeled `label`.
	fn sub<'a>(menu: &'a Menu, label: &str) -> &'a Menu {
		menu
			.items
			.iter()
			.find_map(|item| match item {
				MenuItem::Submenu(sub) if sub.label == label => Some(&sub.menu),
				_ => None,
			})
			.unwrap()
	}

	#[test]
	fn context_menu_follows_swift_order_and_marks() {
		let settings =
			Settings { pet_size: 140, task_complete_sound_volume: 0.6, ..Settings::default() };
		let menu = context_menu(&settings);
		assert_eq!(labels(&menu), [
			"Stretch ▸",
			"—",
			"Pattern editor…",
			"Character ▸",
			"Task-complete sound ▸",
			"Size ▸",
			"—",
			"Hide Clawdi",
		]);
		assert_eq!(labels(sub(&menu, "Stretch"))[..3], ["Stretch now", "Off", "Every 10 min"]);
		assert!(labels(sub(&menu, "Stretch")).contains(&"✓ Every 30 min".to_owned()));
		assert_eq!(labels(sub(&menu, "Task-complete sound")), ["Off", "0.1", "✓ 0.6", "0.9"]);
		assert!(labels(sub(&menu, "Size")).contains(&"✓ 140 px".to_owned()));
	}
}
