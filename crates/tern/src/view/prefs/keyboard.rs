//! Keyboard: every bound shortcut, read off the keymap
//! (`keymap::current`), by topic. Each row names the action, when it
//! applies and the name `settings.json`'s `keybinds` binds it by, and shows
//! its chords, the one menus and tooltips show first; the tab-by-number
//! chords share one row.

use stencil_kit::prefs::{keys, section};

use super::Tern;
use crate::{
	layout::Dir,
	view::{
		commands::Command,
		keymap::{self, Action},
	},
};

/// The page's sections, in order.
const TOPICS: [&str; 6] = [
	"Tabs and sessions",
	"Blocks and splits",
	"Scrollback, find and clipboard",
	"Window",
	"Typing",
	"Editor",
];

/// Most chords a row shows.
const MAX_CHORDS: usize = 3;

/// One shortcut row.
struct Row {
	/// Index into [`TOPICS`].
	topic: usize,
	/// Order within the topic.
	order: usize,
	/// What it does.
	label: String,
	/// When it applies, and its keymap name.
	hint:  String,
	/// Its chords, the primary first.
	keys:  Vec<Vec<&'static str>>,
}

/// Builds the page.
pub fn build(app: &mut Tern) {
	let rows = rows();
	for (topic, title) in TOPICS.iter().enumerate() {
		let mine: Vec<&Row> = rows.iter().filter(|r| r.topic == topic).collect();
		if mine.is_empty() {
			continue;
		}
		let sec = section(app, title);
		for row in mine {
			let chords: Vec<&[&str]> = row.keys.iter().map(Vec::as_slice).collect();
			keys(app, sec, &row.label, &row.hint, &chords);
		}
	}
}

/// Every row, by topic and order.
fn rows() -> Vec<Row> {
	let keymap = keymap::current();
	let mut found: Vec<(&Action, Vec<Vec<&'static str>>)> = Vec::new();
	for (shortcut, actions) in keymap.binds() {
		for action in actions {
			match found.iter_mut().find(|(a, _)| *a == action) {
				Some((_, list)) => list.push(shortcut.caps()),
				None => found.push((action, vec![shortcut.caps()])),
			}
		}
	}
	let mut rows = Vec::new();
	let mut numbered: Vec<Vec<&'static str>> = Vec::new();
	for (action, mut list) in found {
		if let Action::Tab(_) = action {
			for chord in list {
				let prefix = chord[..chord.len() - 1].to_vec();
				if !numbered.iter().any(|c| c[..c.len() - 1] == prefix[..]) {
					numbered.push([prefix, vec!["1–9"]].concat());
				}
			}
			continue;
		}
		list.truncate(MAX_CHORDS);
		let (topic, order) = place(action);
		rows.push(Row { topic, order, label: label(action), hint: hint(action), keys: list });
	}
	let (topic, order) = place(&Action::Run(Command::NextTab));
	rows.push(Row {
		topic,
		order,
		label: String::from("Show tab by number"),
		hint: String::from("⌃⇧0 shows the tenth. · goto_tab:N"),
		keys: numbered,
	});
	rows.sort_by_key(|r| (r.topic, r.order));
	rows
}

/// A keymap name as words (`add_next_occurrence`: "Add next occurrence").
fn words(id: &str) -> String {
	let text = id.replace('_', " ");
	let mut chars = text.chars();
	chars
		.next()
		.map(|c| c.to_uppercase().chain(chars).collect())
		.unwrap_or_default()
}

/// The row's name.
fn label(action: &Action) -> String {
	let way = |d: &Dir| match d {
		Dir::Left => "left",
		Dir::Right => "right",
		Dir::Up => "up",
		Dir::Down => "down",
	};
	match action {
		Action::Run(command) => command.label().to_owned(),
		Action::Palette => String::from("Command palette"),
		Action::Tab(n) => format!("Show tab {}", n + 1),
		Action::Focus(d) => format!("Focus the block {}", way(d)),
		Action::Resize(d) => format!("Move the divider {}", way(d)),
		Action::FindStep(true) => String::from("Older find match"),
		Action::FindStep(false) => String::from("Newer find match"),
		Action::Edge(true) => String::from("Scroll to top"),
		Action::Edge(false) => String::from("Scroll to bottom"),
		Action::Send(bytes) => match &bytes[..] {
			b"\x1bb" => String::from("Word left"),
			b"\x1bf" => String::from("Word right"),
			b"\x1b\r" => String::from("Send Esc ↵"),
			_ => String::from("Send text"),
		},
		Action::Edit(_) => {
			let name = action.to_string();
			words(name.trim_start_matches("edit."))
		},
		Action::Code(chord) => words(chord.id()),
		Action::Markdown(chord) => words(chord.id()),
	}
}

/// When the row's keys apply, if not always, and the action's keymap name.
fn hint(action: &Action) -> String {
	let when = match action {
		Action::FindStep(_) => "While the find bar is open.",
		Action::Edge(_) => "In a block, outside full-screen programs.",
		Action::Send(_) => "In a block: what shells read as the Option-arrow and Alt-Enter keys.",
		Action::Edit(_) => "In editors and text fields.",
		Action::Code(_) => "In code and hex views.",
		Action::Markdown(_) => "In rendered Markdown.",
		_ => "",
	};
	if when.is_empty() {
		action.to_string()
	} else {
		format!("{when} · {action}")
	}
}

/// The row's topic and its order there (editor rows keep keymap order).
fn place(action: &Action) -> (usize, usize) {
	let at = |c: Command| {
		Command::ALL
			.iter()
			.position(|&x| x == c)
			.unwrap_or(usize::MAX)
	};
	match action {
		Action::Palette => (3, 0),
		Action::Tab(_) => (0, at(Command::NextTab)),
		Action::Focus(_) => (1, at(Command::PrevPane) + 1),
		Action::Resize(_) => (1, at(Command::Equalize)),
		Action::FindStep(_) => (2, at(Command::Find) + 1),
		Action::Edge(_) => (2, at(Command::ScrollTop)),
		Action::Send(_) => (4, 0),
		Action::Edit(_) | Action::Code(_) | Action::Markdown(_) => (5, 0),
		Action::Run(command) => (topic(*command), at(*command)),
	}
}

/// A command's topic.
const fn topic(command: Command) -> usize {
	match command {
		Command::NewTab
		| Command::NewWindow
		| Command::SwitchSession
		| Command::NewSession
		| Command::RenameSession
		| Command::CloseSession
		| Command::CloseTab
		| Command::NextTab
		| Command::PrevTab
		| Command::MoveTabRight
		| Command::MoveTabLeft
		| Command::Rename
		| Command::ShowPreviousTab
		| Command::TidyTabTitle
		| Command::Peek
		| Command::MissionControl
		| Command::ToggleTabOrientation
		| Command::Tabs(_)
		| Command::SwitchHost
		| Command::AddRemoteHost
		| Command::NewSessionOnHost
		| Command::DisconnectHost => 0,
		Command::NewShellBlock
		| Command::NewAgentBlock
		| Command::NewBrowserBlock
		| Command::OpenUrlInSplit
		| Command::FocusAddress
		| Command::SplitRight
		| Command::SplitDown
		| Command::ClosePane
		| Command::Zoom
		| Command::Equalize
		| Command::NextPane
		| Command::PrevPane
		| Command::MovePane(_)
		| Command::MovePaneToTab
		| Command::Restart => 1,
		Command::Copy
		| Command::Paste
		| Command::PasteSelection
		| Command::Find
		| Command::LineUp
		| Command::LineDown
		| Command::PageUp
		| Command::PageDown
		| Command::ScrollTop
		| Command::ScrollBottom
		| Command::PromptUp
		| Command::PromptDown
		| Command::OpenScrollback
		| Command::Clear
		| Command::GotoDirectory
		| Command::InsertPath => 2,
		_ => 3,
	}
}

#[cfg(test)]
mod tests {
	use super::{TOPICS, rows};

	#[test]
	fn numbered_tabs_share_a_row_and_every_row_has_keys() {
		let rows = rows();
		let numbered: Vec<_> = rows
			.iter()
			.filter(|r| r.label.starts_with("Show tab"))
			.collect();
		assert_eq!(numbered.len(), 1, "one row for ⌥1…9, ⌘1…9 and ⌃⇧1…0");
		assert_eq!(numbered[0].keys, [vec!["⌃", "⇧", "1–9"], vec!["⌘", "1–9"], vec![
			"⌥", "1–9"
		]]);
		let tab = rows
			.iter()
			.find(|r| r.label == "New tab")
			.expect("new tab row");
		assert_eq!(tab.keys[0], ["⌃", "⇧", "T"], "the chord menus show comes first");
		assert!(
			rows
				.iter()
				.all(|r| !r.keys.is_empty() && r.topic < TOPICS.len())
		);
	}
}
