//! Small inline kinds (`docs/src/elements/data.md`).
//!
//! `badge` (a tone-tinted pill), `kbd` (keycaps with platform glyphs, `⌃O`)
//! and `icon` (a named icon from Tern's set), plus the icon and keycap
//! helpers other kinds share.
//!
//! DOM: `span.sf-badge[data-tone]` with its text; `span.sf-kbd(role=img,
//! aria-label="Control O") > span.kbd…`; `span.sf-icon > svg.ico`.

use stencil_term::{Kind, Node};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, HasUi, NodeId, Tag, Ui, css::Property};

use crate::{
	icons,
	props::Props,
	view::{Cx, Mounted, Pass},
};

/// Builds or patches a chip kind.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if !pass.props {
		return;
	}
	let p = Props(node.props());
	let ui = &mut *cx.ui;
	match node.kind() {
		Kind::Badge => {
			let text = p.str("text").unwrap_or_default();
			if ui.text_content(m.el) != text {
				ui.set_text(m.el, text);
			}
		},
		Kind::Kbd => {
			let keys: Vec<&str> = p
				.arr("keys")
				.iter()
				.filter_map(serde_json::Value::as_str)
				.collect();
			ui.clear_children(m.el);
			ui.add_class(m.el, "kbds");
			for key in &keys {
				let cap = ui.create(Tag::Span);
				ui.add_class(cap, "kbd");
				ui.append_text(cap, &keycap(key));
				ui.append(m.el, cap);
			}
			if p.str("aria").is_none() {
				ui.set_attr(m.el, "role", "img");
				ui.set_attr(
					m.el,
					"aria-label",
					keys.iter().map(|k| spoken(k)).collect::<Vec<_>>().join(" "),
				);
			}
		},
		Kind::Icon => {
			let icon = p.str("name").and_then(icons::named);
			set_icon(ui, m.el, icon);
			if p.str("aria").is_none() {
				ui.set_attr(m.el, "aria-hidden", "true");
			}
		},
		_ => {},
	}
}

/// Replaces `holder`'s children with `icon` (decorative), or empties it.
pub fn set_icon<A: 'static>(ui: &mut Ui<A>, holder: NodeId, icon: Option<Icon>) {
	ui.clear_children(holder);
	if let Some(icon) = icon {
		append_icon(ui, holder, icon);
	}
}

/// Appends `icon` to `parent` as decoration (`aria-hidden`).
///
/// A logo (a model provider's, `provider:<id>`) mounts at its viewBox size;
/// here it takes `.ico` (and `.logo`) without that size, so the slot's icon
/// rule fits it like any icon instead of letting it spill over the text.
pub fn append_icon<A: 'static>(ui: &mut Ui<A>, parent: NodeId, icon: Icon) -> NodeId {
	let svg = Component::<A>::mount(icon, ui, parent).root;
	if !ui.has_class(svg, "ico") {
		ui.add_class(svg, "ico");
		ui.add_class(svg, "logo");
		ui.style(svg).clear(Property::Width).clear(Property::Height);
	}
	ui.set_attr(svg, "aria-hidden", "true");
	svg
}

/// The keycap for key name `key` in macOS glyphs (`ctrl` → `⌃`, `enter` →
/// `⏎`); single letters and function keys (`f5` → `F5`) are upper-cased,
/// other names kept.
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
		// A word, as `esc`: `␣` sits on the baseline, at the keycap's floor.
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

/// The key's name as read aloud (`ctrl` → `Control`).
fn spoken(key: &str) -> String {
	let lower = key.to_ascii_lowercase();
	let name = match lower.as_str() {
		"ctrl" | "control" => "Control",
		"alt" | "option" | "opt" => "Option",
		"shift" => "Shift",
		"cmd" | "command" | "meta" | "super" | "win" => "Command",
		"enter" | "return" => "Return",
		"esc" | "escape" => "Escape",
		_ => return keycap(key),
	};
	name.to_owned()
}

#[cfg(test)]
mod tests {
	use super::keycap;

	#[test]
	fn modifiers_and_named_keys_take_platform_glyphs() {
		let caps: Vec<String> =
			["ctrl", "Shift", "cmd", "enter", "o", "f5", "f12", "fn", "up", "Space"]
				.iter()
				.map(|k| keycap(k))
				.collect();
		assert_eq!(caps, ["⌃", "⇧", "⌘", "⏎", "O", "F5", "F12", "fn", "↑", "space"]);
	}
}
