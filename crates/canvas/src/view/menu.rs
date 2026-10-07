//! The object menu as data: hosts render [`menu_items`] with their own menu
//! system (native popups, kit popovers) and hand the chosen
//! [`MenuCommand`] back to [`super::CanvasView::menu_command`].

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
}

impl MenuCommand {
	/// A stable id for native menu actions: `cut`, `copy`, `paste` or the
	/// command's [`Command::id`].
	#[must_use]
	pub const fn id(self) -> &'static str {
		match self {
			Self::Cut => "cut",
			Self::Copy => "copy",
			Self::Paste => "paste",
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
}

/// `⌘K` on Apple platforms, `Ctrl+K` elsewhere.
fn accel(key: char) -> String {
	if cfg!(any(target_os = "macos", target_os = "ios")) {
		format!("⌘{key}")
	} else {
		format!("Ctrl+{key}")
	}
}

/// The object menu for `facts`, in the old engines' order.
///
/// Clipboard, style clipboard, duplicate/delete, z-order, grouping,
/// arrangement, lock, select all. Paste is always offered: only the host
/// knows what the pasteboard holds.
#[must_use]
pub fn menu_items(facts: &MenuFacts) -> Vec<MenuEntry> {
	let sel = facts.selected;
	let align = vec![
		MenuEntry::run(Command::AlignLeft, "Align Left", facts.several),
		MenuEntry::run(Command::AlignCenter, "Align Center", facts.several),
		MenuEntry::run(Command::AlignRight, "Align Right", facts.several),
		MenuEntry::run(Command::AlignTop, "Align Top", facts.several).after_separator(),
		MenuEntry::run(Command::AlignMiddle, "Align Middle", facts.several),
		MenuEntry::run(Command::AlignBottom, "Align Bottom", facts.several),
		MenuEntry::run(Command::DistributeH, "Distribute Horizontally", facts.many).after_separator(),
		MenuEntry::run(Command::DistributeV, "Distribute Vertically", facts.many),
	];
	vec![
		MenuEntry::new(MenuCommand::Cut, "Cut", sel),
		MenuEntry::new(MenuCommand::Copy, "Copy", sel),
		MenuEntry::new(MenuCommand::Paste, "Paste", true),
		MenuEntry::run(Command::CopyStyle, "Copy Style", sel).after_separator(),
		MenuEntry::run(Command::PasteStyle, "Paste Style", sel && facts.style),
		MenuEntry::run(Command::Duplicate, "Duplicate", sel).after_separator(),
		MenuEntry::run(Command::Delete, "Delete", sel),
		MenuEntry::run(Command::BringToFront, "Bring to Front", sel).after_separator(),
		MenuEntry::run(Command::BringForward, "Bring Forward", sel),
		MenuEntry::run(Command::SendBackward, "Send Backward", sel),
		MenuEntry::run(Command::SendToBack, "Send to Back", sel),
		MenuEntry::run(Command::Group, "Group", facts.several).after_separator(),
		MenuEntry::run(Command::Ungroup, "Ungroup", facts.group),
		MenuEntry {
			command:   None,
			label:     "Align",
			keys:      None,
			enabled:   facts.several,
			separator: true,
			submenu:   align,
		},
		MenuEntry::run(Command::FlipH, "Flip Horizontal", sel),
		MenuEntry::run(Command::FlipV, "Flip Vertical", sel),
		MenuEntry::run(Command::ToggleLock, if facts.locked { "Unlock" } else { "Lock" }, sel)
			.after_separator(),
		MenuEntry::run(Command::SelectAll, "Select All", true).after_separator(),
	]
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

	#[test]
	fn nothing_selected_offers_only_paste_and_select_all() {
		let items = menu_items(&MenuFacts::default());
		let enabled: Vec<_> = items
			.iter()
			.chain(items.iter().flat_map(|e| &e.submenu))
			.filter(|e| e.enabled)
			.map(|e| e.label)
			.collect();
		assert_eq!(enabled, ["Paste", "Select All"]);
		assert!(!items[0].separator, "the menu does not start with a separator");
	}

	#[test]
	fn arrangement_needs_enough_shapes() {
		let one = MenuFacts { selected: true, ..MenuFacts::default() };
		let items = menu_items(&one);
		assert!(find(&items, "Duplicate").enabled && find(&items, "Bring to Front").enabled);
		assert!(!find(&items, "Align").enabled && !find(&items, "Group").enabled);
		assert!(!find(&items, "Paste Style").enabled, "nothing copied yet");
		let two = MenuFacts { selected: true, several: true, style: true, ..MenuFacts::default() };
		let items = menu_items(&two);
		assert!(find(&items, "Align").enabled && find(&items, "Align Bottom").enabled);
		assert!(find(&items, "Group").enabled && find(&items, "Paste Style").enabled);
		assert!(!find(&items, "Distribute Horizontally").enabled, "three are needed");
		let three = MenuFacts { many: true, ..two };
		assert!(find(&menu_items(&three), "Distribute Vertically").enabled);
	}

	#[test]
	fn lock_reads_unlock_when_everything_is_locked_and_ungroup_needs_a_group() {
		let facts = MenuFacts { selected: true, locked: true, ..MenuFacts::default() };
		let items = menu_items(&facts);
		let lock = find(&items, "Unlock");
		assert_eq!(lock.command, Some(MenuCommand::Run(Command::ToggleLock)));
		assert!(!find(&items, "Ungroup").enabled);
		let grouped = MenuFacts { group: true, ..facts };
		assert!(find(&menu_items(&grouped), "Ungroup").enabled);
	}

	#[test]
	fn ids_round_trip_and_clipboard_items_show_keys() {
		let items = menu_items(&MenuFacts { selected: true, ..MenuFacts::default() });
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
