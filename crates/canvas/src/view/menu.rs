//! The object menu as data: hosts render [`menu_items`] with their own menu
//! system (native popups, kit popovers) and hand the chosen
//! [`MenuCommand`] back to [`super::CanvasView::menu_command`].

use super::ImageFormat;
use crate::editor::{Command, MenuFacts};

/// What an object menu item does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MenuCommand {
	/// Cut the selection to the pasteboard.
	Cut,
	/// Copy the selection to the pasteboard.
	Copy,
	/// Paste the pasteboard at the menu's point (the host reads it).
	Paste,
	/// Run an editor command.
	Run(Command),
	/// Put the selection (else every shape) on the pasteboard as a picture.
	CopyAs(ImageFormat),
	/// Save the selection (else every shape) as a picture file.
	ExportAs(ImageFormat),
}

impl MenuCommand {
	/// A stable id for native menu actions: `cut`, `copy`, `paste`,
	/// `copy_as_svg`, `copy_as_png`, `export_as_svg`, `export_as_png` or the
	/// command's [`Command::id`].
	#[must_use]
	pub const fn id(self) -> &'static str {
		match self {
			Self::Cut => "cut",
			Self::Copy => "copy",
			Self::Paste => "paste",
			Self::CopyAs(ImageFormat::Svg) => "copy_as_svg",
			Self::CopyAs(ImageFormat::Png) => "copy_as_png",
			Self::ExportAs(ImageFormat::Svg) => "export_as_svg",
			Self::ExportAs(ImageFormat::Png) => "export_as_png",
			Self::Run(command) => command.id(),
		}
	}

	/// The command [`MenuCommand::id`] names.
	#[must_use]
	pub fn from_id(id: &str) -> Option<Self> {
		match id {
			"cut" => Some(Self::Cut),
			"copy" => Some(Self::Copy),
			"paste" => Some(Self::Paste),
			"copy_as_svg" => Some(Self::CopyAs(ImageFormat::Svg)),
			"copy_as_png" => Some(Self::CopyAs(ImageFormat::Png)),
			"export_as_svg" => Some(Self::ExportAs(ImageFormat::Svg)),
			"export_as_png" => Some(Self::ExportAs(ImageFormat::Png)),
			_ => Command::ALL
				.iter()
				.find(|c| c.id() == id)
				.map(|&c| Self::Run(c)),
		}
	}
}

/// One row of the object menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuEntry {
	/// What choosing it does; `None` for a submenu's title row.
	pub command:   Option<MenuCommand>,
	/// Title Case label, as native context menus show it.
	pub label:     &'static str,
	/// The shortcut to show (this platform's glyphs), if any.
	pub keys:      Option<String>,
	/// Whether it can be chosen now.
	pub enabled:   bool,
	/// A separator goes before it.
	pub separator: bool,
	/// The submenu's rows (empty for plain items).
	pub submenu:   Vec<Self>,
}

impl MenuEntry {
	/// An item running `command`.
	fn new(command: MenuCommand, label: &'static str, enabled: bool) -> Self {
		let keys = match command {
			MenuCommand::Cut => Some(accel('X')),
			MenuCommand::Copy => Some(accel('C')),
			MenuCommand::Paste => Some(accel('V')),
			MenuCommand::CopyAs(ImageFormat::Png) => Some(shift_accel('C')),
			MenuCommand::CopyAs(ImageFormat::Svg) | MenuCommand::ExportAs(_) => None,
			MenuCommand::Run(c) => c.hint(),
		};
		Self { command: Some(command), label, keys, enabled, separator: false, submenu: Vec::new() }
	}

	/// An item running editor command `command`.
	fn run(command: Command, label: &'static str, enabled: bool) -> Self {
		Self::new(MenuCommand::Run(command), label, enabled)
	}

	/// This item with a separator before it.
	const fn after_separator(mut self) -> Self {
		self.separator = true;
		self
	}

	/// A submenu titled `label` over `groups` (empty groups dropped);
	/// `None` when nothing in it applies.
	fn submenu(label: &'static str, groups: Vec<Vec<Self>>) -> Option<Self> {
		let submenu = join(groups);
		(!submenu.is_empty()).then_some(Self {
			command: None,
			label,
			keys: None,
			enabled: true,
			separator: false,
			submenu,
		})
	}
}

/// `groups` as one list, empty groups dropped and a separator before each
/// group after the first.
fn join(groups: Vec<Vec<MenuEntry>>) -> Vec<MenuEntry> {
	let mut out = Vec::new();
	for mut group in groups.into_iter().filter(|g| !g.is_empty()) {
		group[0].separator = !out.is_empty();
		out.append(&mut group);
	}
	out
}

/// `entries` when `on`, else none (tldraw hides what does not apply).
fn when(on: bool, entries: Vec<MenuEntry>) -> Vec<MenuEntry> {
	if on { entries } else { Vec::new() }
}

/// `⌘K` on Apple platforms, `Ctrl+K` elsewhere.
fn accel(key: char) -> String {
	if cfg!(any(target_os = "macos", target_os = "ios")) {
		format!("⌘{key}")
	} else {
		format!("Ctrl+{key}")
	}
}

/// `⇧⌘K` on Apple platforms, `Ctrl+Shift+K` elsewhere.
fn shift_accel(key: char) -> String {
	if cfg!(any(target_os = "macos", target_os = "ios")) {
		format!("⇧⌘{key}")
	} else {
		format!("Ctrl+Shift+{key}")
	}
}

/// The object menu for `facts`, grouped as tldraw groups it, with the
/// clipboard first as Mac context menus put it.
///
/// Clipboard (cut, copy, paste, duplicate, delete) · style clipboard ·
/// Crop and Reset Crop (a lone image, cropped for the reset) with the
/// Arrange ▸ (align, distribute, stretch, flip, pack and stack) and
/// Reorder ▸ submenus with group/ungroup · lock and unlock all · Copy As ▸
/// and Export As ▸ (SVG, PNG: the selection, else the whole canvas, offered
/// while the canvas holds a shape) · select all. What does not apply is
/// left out rather than greyed (a submenu with
/// nothing in it goes too), except the clipboard and style rows, whose
/// state says what a press would do. Paste is always offered: only the
/// host knows what the pasteboard holds.
#[must_use]
pub fn menu_items(facts: &MenuFacts) -> Vec<MenuEntry> {
	let sel = facts.selected;
	// Locked shapes stay put: nothing to arrange or reorder.
	let free = sel && !facts.locked;
	let several = free && facts.several;
	let arrange = MenuEntry::submenu("Arrange", vec![
		when(several, vec![
			MenuEntry::run(Command::AlignLeft, "Align Left", true),
			MenuEntry::run(Command::AlignCenter, "Align Center", true),
			MenuEntry::run(Command::AlignRight, "Align Right", true),
			MenuEntry::run(Command::AlignTop, "Align Top", true).after_separator(),
			MenuEntry::run(Command::AlignMiddle, "Align Middle", true),
			MenuEntry::run(Command::AlignBottom, "Align Bottom", true),
		]),
		when(several && facts.many, vec![
			MenuEntry::run(Command::DistributeH, "Distribute Horizontally", true),
			MenuEntry::run(Command::DistributeV, "Distribute Vertically", true),
		]),
		when(several, vec![
			MenuEntry::run(Command::StretchH, "Stretch Horizontally", true),
			MenuEntry::run(Command::StretchV, "Stretch Vertically", true),
		]),
		when(free, vec![
			MenuEntry::run(Command::FlipH, "Flip Horizontal", true),
			MenuEntry::run(Command::FlipV, "Flip Vertical", true),
		]),
		when(several, vec![
			MenuEntry::run(Command::Pack, "Pack", true),
			MenuEntry::run(Command::StackH, "Stack Horizontally", true),
			MenuEntry::run(Command::StackV, "Stack Vertically", true),
		]),
	]);
	let reorder = MenuEntry::submenu("Reorder", vec![when(free, vec![
		MenuEntry::run(Command::BringToFront, "Bring to Front", true),
		MenuEntry::run(Command::BringForward, "Bring Forward", true),
		MenuEntry::run(Command::SendBackward, "Send Backward", true),
		MenuEntry::run(Command::SendToBack, "Send to Back", true),
	])]);
	let mut modify = when(facts.image, vec![MenuEntry::run(Command::Crop, "Crop", true)]);
	if facts.cropped {
		modify.push(MenuEntry::run(Command::ResetCrop, "Reset Crop", true));
	}
	modify.extend(arrange.into_iter().chain(reorder));
	if several {
		modify.push(MenuEntry::run(Command::Group, "Group", true));
	}
	if free && facts.group {
		modify.push(MenuEntry::run(Command::Ungroup, "Ungroup", true));
	}
	let mut lock = when(sel, vec![MenuEntry::run(
		Command::ToggleLock,
		if facts.locked { "Unlock" } else { "Lock" },
		true,
	)]);
	if facts.unlockable {
		lock.push(MenuEntry::run(Command::UnlockAll, "Unlock All", true));
	}
	let picture = |command: fn(ImageFormat) -> MenuCommand, svg, png| {
		vec![
			MenuEntry::new(command(ImageFormat::Svg), svg, true),
			MenuEntry::new(command(ImageFormat::Png), png, true),
		]
	};
	let conversions = when(
		facts.shapes,
		MenuEntry::submenu("Copy As", vec![picture(MenuCommand::CopyAs, "SVG", "PNG")])
			.into_iter()
			.chain(MenuEntry::submenu("Export As", vec![picture(
				MenuCommand::ExportAs,
				"SVG…",
				"PNG…",
			)]))
			.collect(),
	);
	join(vec![
		vec![
			MenuEntry::new(MenuCommand::Cut, "Cut", sel),
			MenuEntry::new(MenuCommand::Copy, "Copy", sel),
			MenuEntry::new(MenuCommand::Paste, "Paste", true),
		]
		.into_iter()
		.chain(when(sel, vec![
			MenuEntry::run(Command::Duplicate, "Duplicate", true),
			MenuEntry::run(Command::Delete, "Delete", true),
		]))
		.collect(),
		when(sel, vec![
			MenuEntry::run(Command::CopyStyle, "Copy Style", true),
			MenuEntry::run(Command::PasteStyle, "Paste Style", facts.style),
		]),
		modify,
		lock,
		conversions,
		vec![MenuEntry::run(Command::SelectAll, "Select All", true)],
	])
}

#[cfg(test)]
mod tests {
	use super::*;

	fn find<'a>(items: &'a [MenuEntry], label: &str) -> &'a MenuEntry {
		items
			.iter()
			.chain(items.iter().flat_map(|e| &e.submenu))
			.find(|e| e.label == label)
			.unwrap_or_else(|| panic!("no {label}"))
	}

	/// The labels shown at the top level, with `|` for each separator.
	fn rows(items: &[MenuEntry]) -> String {
		let mut out = String::new();
		for e in items {
			if e.separator {
				out.push_str("| ");
			}
			out.push_str(e.label);
			out.push(' ');
		}
		out.trim_end().to_owned()
	}

	fn has(items: &[MenuEntry], label: &str) -> bool {
		items
			.iter()
			.chain(items.iter().flat_map(|e| &e.submenu))
			.any(|e| e.label == label)
	}

	#[test]
	fn nothing_selected_offers_paste_select_all_and_unlock_all() {
		let items = menu_items(&MenuFacts::default());
		assert_eq!(rows(&items), "Cut Copy Paste | Select All");
		assert!(!find(&items, "Cut").enabled && find(&items, "Paste").enabled);
		let locked = menu_items(&MenuFacts { unlockable: true, ..MenuFacts::default() });
		assert_eq!(rows(&locked), "Cut Copy Paste | Unlock All | Select All");
	}

	#[test]
	fn arrangement_shows_only_what_the_selection_allows() {
		let one = MenuFacts { selected: true, ..MenuFacts::default() };
		let items = menu_items(&one);
		assert_eq!(
			rows(&items),
			"Cut Copy Paste Duplicate Delete | Copy Style Paste Style | Arrange Reorder | Lock | \
			 Select All"
		);
		assert_eq!(rows(&find(&items, "Arrange").submenu), "Flip Horizontal Flip Vertical");
		assert!(!find(&items, "Paste Style").enabled, "nothing copied yet");
		let two = MenuFacts { selected: true, several: true, style: true, ..MenuFacts::default() };
		let items = menu_items(&two);
		assert!(find(&items, "Group").enabled && find(&items, "Paste Style").enabled);
		assert_eq!(
			rows(&find(&items, "Arrange").submenu),
			"Align Left Align Center Align Right | Align Top Align Middle Align Bottom | Stretch \
			 Horizontally Stretch Vertically | Flip Horizontal Flip Vertical | Pack Stack \
			 Horizontally Stack Vertically"
		);
		let three = MenuFacts { many: true, ..two };
		assert!(has(&menu_items(&three), "Distribute Vertically"), "three can be distributed");
	}

	#[test]
	fn locked_selections_offer_unlock_but_nothing_to_arrange() {
		let facts = MenuFacts { selected: true, locked: true, group: true, ..MenuFacts::default() };
		let items = menu_items(&facts);
		let lock = find(&items, "Unlock");
		assert_eq!(lock.command, Some(MenuCommand::Run(Command::ToggleLock)));
		assert!(!has(&items, "Arrange") && !has(&items, "Reorder") && !has(&items, "Ungroup"));
		let grouped = MenuFacts { locked: false, ..facts };
		assert!(find(&menu_items(&grouped), "Ungroup").enabled);
	}

	#[test]
	fn copy_and_export_as_offer_svg_and_png_with_or_without_a_selection() {
		let whole = menu_items(&MenuFacts { shapes: true, ..MenuFacts::default() });
		assert_eq!(rows(&whole), "Cut Copy Paste | Copy As Export As | Select All");
		assert_eq!(rows(&find(&whole, "Copy As").submenu), "SVG PNG");
		assert_eq!(rows(&find(&whole, "Export As").submenu), "SVG… PNG…");
		let png = find(&whole, "PNG");
		assert_eq!(png.command, Some(MenuCommand::CopyAs(ImageFormat::Png)));
		assert!(
			png.keys
				.as_deref()
				.is_some_and(|k| k.ends_with('C') && k != accel('C'))
		);
		let svg = find(&whole, "SVG…");
		assert_eq!(svg.command, Some(MenuCommand::ExportAs(ImageFormat::Svg)));
		let one = menu_items(&MenuFacts { selected: true, shapes: true, ..MenuFacts::default() });
		assert_eq!(
			rows(&one),
			"Cut Copy Paste Duplicate Delete | Copy Style Paste Style | Arrange Reorder | Lock | \
			 Copy As Export As | Select All"
		);
		assert!(!has(&menu_items(&MenuFacts::default()), "Copy As"), "an empty canvas has none");
	}

	#[test]
	fn an_image_offers_crop_and_a_cropped_one_its_reset_with_the_arrangement() {
		let image = MenuFacts { selected: true, image: true, ..MenuFacts::default() };
		let items = menu_items(&image);
		assert_eq!(
			rows(&items),
			"Cut Copy Paste Duplicate Delete | Copy Style Paste Style | Crop Arrange Reorder | Lock \
			 | Select All"
		);
		assert!(!has(&items, "Reset Crop"), "nothing to reset");
		let cropped = menu_items(&MenuFacts { cropped: true, ..image });
		let reset = find(&cropped, "Reset Crop");
		assert_eq!(reset.command, Some(MenuCommand::Run(Command::ResetCrop)));
	}

	#[test]
	fn ids_round_trip_and_clipboard_items_show_keys() {
		let facts = MenuFacts { selected: true, shapes: true, ..MenuFacts::default() };
		let items = menu_items(&facts);
		for entry in items.iter().chain(items.iter().flat_map(|e| &e.submenu)) {
			if let Some(command) = entry.command {
				assert_eq!(MenuCommand::from_id(command.id()), Some(command), "{}", entry.label);
			}
		}
		assert!(
			find(&items, "Copy")
				.keys
				.as_deref()
				.is_some_and(|k| k.ends_with('C'))
		);
		assert_eq!(MenuCommand::from_id("nonsense"), None);
	}
}
