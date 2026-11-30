//! Keycaps (`.kbd`, `.kbds`).

use stencil_ui::{Component, NodeId, Tag, Ui};

/// One keycap: `<span class="kbd">⌘</span>`.
#[derive(Clone, Debug, Default)]
pub struct Kbd {
	/// The key's glyph.
	key: String,
}

impl Kbd {
	/// Sets the key glyph.
	#[must_use]
	pub fn key(mut self, key: impl Into<String>) -> Self {
		self.key = key.into();
		self
	}

	/// Sets the keycap glyph in an existing element.
	pub fn mount_into<A: 'static>(self, ui: &mut Ui<A>, root: NodeId) -> NodeId {
		ui.set_text(root, &self.key);
		root
	}
}

impl<A: 'static> Component<A> for Kbd {
	type Handle = NodeId;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> NodeId {
		let root = ui.create(Tag::Span);
		ui.add_class(root, "kbd");
		ui.append_text(root, &self.key);
		ui.append(parent, root);
		root
	}
}

/// A key chord, or a sequence of them.
///
/// Each chord is `<span class="kbds"><span class="kbd">⌘</span>…</span>`, with
/// [`Kbds::THEN`] between chords (`<span class="kbd-then">›</span>`).
/// [`Kbds::plain`] draws it as one glyph string instead (`<span class="kbds
/// plain">⇧⌘C</span>`), the way menus and dense rows show shortcuts.
#[derive(Clone, Debug, Default)]
pub struct Kbds {
	/// The keys in order.
	keys:         Vec<String>,
	/// Whether keys are names rather than a sequence with separators.
	literal_then: bool,
	/// Whether the chord is one plain glyph string rather than caps.
	plain:        bool,
}

/// Translates a key name to its macOS keycap glyph.
pub fn keycap(key: &str) -> String {
	let lower = key.to_ascii_lowercase();
	let glyph = match lower.as_str() {
		"ctrl" | "control" => "⌃",
		"alt" | "option" | "opt" => "⌥",
		"shift" => "⇧",
		"cmd" | "command" | "meta" | "super" | "win" => "⌘",
		"enter" | "return" => "⏎",
		"esc" | "escape" => "esc",
		"tab" => "⇥",
		"backspace" => "⌫",
		"delete" | "del" => "⌦",
		"space" => "space",
		"up" => "↑",
		"down" => "↓",
		"left" => "←",
		"right" => "→",
		"pageup" => "⇞",
		"pagedown" => "⇟",
		"home" => "↖",
		"end" => "↘",
		_ => {
			let function = lower.len() > 1
				&& lower.starts_with('f')
				&& lower[1..].bytes().all(|b| b.is_ascii_digit());
			return if function || key.chars().count() == 1 {
				key.to_uppercase()
			} else {
				key.to_owned()
			};
		},
	};
	glyph.to_owned()
}

/// The caps of a chord written as one label, as [`Kbds::keys`] takes them.
///
/// `⇧⌘C`, `⇧Tab`, `esc`, `Ctrl+Shift+T` and `⌃B %` all split: each modifier
/// glyph or `+`-joined name is its own cap, the rest the key, with
/// [`Kbds::THEN`] between a sequence's spaced chords.
pub fn written_caps(written: &str) -> Vec<&str> {
	let mut caps: Vec<&str> = Vec::new();
	for (nth, part) in written.split(' ').filter(|p| !p.is_empty()).enumerate() {
		if nth > 0 {
			caps.push(Kbds::THEN);
		}
		let key = part.trim_start_matches(['⌃', '⌥', '⇧', '⌘']);
		let mods = &part[..part.len() - key.len()];
		caps.extend(
			mods
				.char_indices()
				.map(|(at, glyph)| &mods[at..at + glyph.len_utf8()]),
		);
		caps.extend(key.split('+').filter(|name| !name.is_empty()));
		// The `+` key itself (`⌘+`, `Ctrl++`).
		if key.ends_with('+') {
			caps.push("+");
		}
	}
	caps
}

/// Returns the spoken name of a key.
pub fn spoken_key(key: &str) -> String {
	let lower = key.to_ascii_lowercase();
	let name = match lower.as_str() {
		"ctrl" | "control" => stencil_i18n::tr!("key.control"),
		"alt" | "option" | "opt" => stencil_i18n::tr!("key.option"),
		"shift" => stencil_i18n::tr!("key.shift"),
		"cmd" | "command" | "meta" | "super" | "win" => stencil_i18n::tr!("key.command"),
		"enter" | "return" => stencil_i18n::tr!("key.return"),
		"esc" | "escape" => stencil_i18n::tr!("key.escape"),
		_ => return keycap(key),
	};
	name.into_owned()
}

impl Kbds {
	/// Stands between the chords of a sequence (⌃B, then %) among the keys.
	pub const THEN: &str = "›";

	/// Sets the keys in order.
	#[must_use]
	pub fn keys(mut self, keys: &[impl AsRef<str>]) -> Self {
		self.keys = keys.iter().map(|k| k.as_ref().to_owned()).collect();
		self.literal_then = false;
		self
	}

	/// Sets key names, translating them to platform glyphs.
	#[must_use]
	pub fn named_keys(mut self, keys: &[&str]) -> Self {
		self.keys = keys.iter().map(|key| keycap(key)).collect();
		self.literal_then = true;
		self
	}

	/// Draws the chord as one plain glyph string (`.kbds.plain`, `⇧⌘C`)
	/// rather than boxed caps; a sequence's chords stand a space apart.
	#[must_use]
	pub const fn plain(mut self) -> Self {
		self.plain = true;
		self
	}

	/// The plain glyph string of the keys: modifier glyphs run into the key
	/// (`⇧⌘C`), named keys join with `+` (`Ctrl+Shift+T`), a space between
	/// a sequence's chords.
	fn plain_text(&self) -> String {
		let mut text = String::new();
		let mut joined = false;
		for key in &self.keys {
			if !self.literal_then && key == Self::THEN {
				text.push(' ');
				joined = false;
				continue;
			}
			if joined && !text.ends_with(['⌃', '⌥', '⇧', '⌘']) {
				text.push('+');
			}
			text.push_str(key);
			joined = true;
		}
		text
	}

	/// Mounts keycaps into an existing chord container.
	pub fn mount_into<A: 'static>(self, ui: &mut Ui<A>, root: NodeId) -> NodeId {
		ui.add_class(root, "kbds");
		if self.plain {
			ui.add_class(root, "plain");
			ui.append_text(root, &self.plain_text());
			return root;
		}
		for key in self.keys {
			if !self.literal_then && key == Self::THEN {
				let then = ui.create(Tag::Span);
				ui.add_class(then, "kbd-then");
				ui.append_text(then, Self::THEN);
				ui.append(root, then);
			} else {
				Component::<A>::mount(Kbd { key }, ui, root);
			}
		}
		root
	}
}

impl<A: 'static> Component<A> for Kbds {
	type Handle = NodeId;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> NodeId {
		let root = ui.create(Tag::Span);
		self.mount_into(ui, root);
		ui.append(parent, root);
		root
	}
}

#[cfg(test)]
mod tests {
	use super::{Kbds, keycap, spoken_key, written_caps};

	#[test]
	fn a_written_chord_splits_into_its_caps() {
		assert_eq!(written_caps("⇧⌘C"), ["⇧", "⌘", "C"]);
		assert_eq!(written_caps("Ctrl+Shift+T"), ["Ctrl", "Shift", "T"]);
		assert_eq!(written_caps("⌃B %"), ["⌃", "B", Kbds::THEN, "%"]);
		assert_eq!(written_caps("⌘+"), ["⌘", "+"]);
		assert_eq!(written_caps("Ctrl++"), ["Ctrl", "+"]);
		assert_eq!(written_caps("esc"), ["esc"]);
		assert!(written_caps("").is_empty());
	}

	#[test]
	fn a_plain_chord_runs_glyphs_together_and_joins_names() {
		let plain = |caps: &[&str]| Kbds::default().keys(caps).plain().plain_text();
		assert_eq!(plain(&written_caps("⇧⌘C")), "⇧⌘C");
		assert_eq!(plain(&written_caps("Ctrl+Shift+T")), "Ctrl+Shift+T");
		assert_eq!(plain(&written_caps("⌃B %")), "⌃B %");
		assert_eq!(plain(&written_caps("Ctrl++")), "Ctrl++");
	}

	#[test]
	fn modifiers_and_named_keys_take_platform_glyphs() {
		let caps: Vec<String> =
			["ctrl", "Shift", "cmd", "enter", "o", "f5", "f12", "fn", "up", "Space"]
				.iter()
				.map(|k| keycap(k))
				.collect();
		assert_eq!(caps, ["⌃", "⇧", "⌘", "⏎", "O", "F5", "F12", "fn", "↑", "space"]);
		assert_eq!(spoken_key("ctrl"), "Control");
	}
}
