//! Keyboard: every shortcut, read off the bindings (`keys::chords`), by
//! topic. Each row names the action and shows its chords, the one menus and
//! tooltips show first; the tab-by-number chords share one row. Read only:
//! shortcuts are not rebindable.

use stencil_kit::prefs::{keys, section};

use super::Tern;
use crate::{
	layout::Dir,
	view::{
		commands::Command,
		keys::{Action, chords},
	},
};

/// The page's sections, in order.
const TOPICS: [&str; 5] =
	["Tabs and sessions", "Blocks and splits", "Scrollback, find and clipboard", "Window", "Typing"];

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
	/// When it applies, if not always.
	hint:  &'static str,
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
			keys(app, sec, &row.label, row.hint, &chords);
		}
	}
}

/// Every row, by topic and order.
fn rows() -> Vec<Row> {
	let mut rows = Vec::new();
	let mut numbered: Vec<Vec<&'static str>> = Vec::new();
	for (action, mut list) in chords() {
		if let Action::Tab(_) = action {
			for chord in list {
				let prefix = chord[..chord.len() - 1].to_vec();
				if !numbered.iter().any(|c| c[..c.len() - 1] == prefix[..]) {
					numbered.push([prefix, vec!["1–9"]].concat());
				}
			}
			continue;
		}
		if let Action::Run(command) = action {
			let primary = command.keys();
			list.sort_by_key(|chord| (!same(chord, primary), chord.len()));
		}
		list.truncate(MAX_CHORDS);
		let (topic, order) = place(action);
		rows.push(Row { topic, order, label: label(action), hint: hint(action), keys: list });
	}
	let (topic, order) = place(Action::Run(Command::NextTab));
	rows.push(Row {
		topic,
		order,
		label: String::from("Show tab by number"),
		hint: "⌃⇧0 shows the tenth.",
		keys: numbered,
	});
	rows.sort_by_key(|r| (r.topic, r.order));
	rows
}

/// Whether `chord` has the same keys as `keys` in any order.
fn same(chord: &[&str], keys: &[&str]) -> bool {
	chord.len() == keys.len() && chord.iter().all(|k| keys.contains(k))
}

/// The row's name.
fn label(action: Action) -> String {
	let way = |d: Dir| match d {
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
		Action::FindStep(_) => String::from("Older find match"),
		Action::FindNewerOr(command) => {
			format!("Newer find match, or {}", command.label().to_lowercase())
		},
		Action::Edge(true) => String::from("Scroll to top"),
		Action::Edge(false) => String::from("Scroll to bottom"),
		Action::Send(b"\x1bb") => String::from("Word left"),
		Action::Send(b"\x1bf") => String::from("Word right"),
		Action::Send(_) => String::from("Send Esc ↵"),
	}
}

/// When the row's keys apply, if not always.
const fn hint(action: Action) -> &'static str {
	match action {
		Action::FindStep(_) => "While the find bar is open.",
		Action::Edge(_) => "In a block, outside full-screen programs.",
		Action::Send(_) => "In a block: what shells read as the Option-arrow and Alt-Enter keys.",
		_ => "",
	}
}

/// The row's topic and its order there.
fn place(action: Action) -> (usize, usize) {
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
		Action::FindStep(_) | Action::FindNewerOr(_) => (2, at(Command::Find) + 1),
		Action::Edge(_) => (2, at(Command::ScrollTop)),
		Action::Send(_) => (4, 0),
		Action::Run(command) => (topic(command), at(command)),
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
		assert_eq!(numbered[0].keys, [vec!["⌥", "1–9"], vec!["⌃", "⇧", "1–9"], vec![
			"⌘", "1–9"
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
