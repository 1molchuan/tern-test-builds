//! Small inline kinds (`docs/src/elements/data.md`).
//!
//! `badge` (a tone-tinted pill), `kbd` (keycaps with platform glyphs, `⌃O`)
//! and `icon` (a named icon from Tern's set), plus the icon and keycap
//! helpers other kinds share.
//!
//! DOM: `span.sf-badge[data-tone]` with its text; `span.sf-kbd(role=img,
//! aria-label="Control O") > span.kbd…`; `span.sf-icon > svg.ico`. On a
//! phone a `kbd` with a click action is a button showing what it does
//! (`.sf-kbd-tap`: Send's arrow for ⏎, else a chevron) and one without is
//! hidden (`.sf-phone-hint`), as a touch screen has no keys to press.

use stencil_kit::{Badge, Kbds, spoken_key};
use stencil_term::{Kind, Node};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, HasUi, NodeId, Ui, css::Property};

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
			if pass.first {
				Badge::new(text).mount_into(ui, m.el);
			} else if ui.text_content(m.el) != text {
				stencil_kit::BadgeHandle { root: m.el }.set_text(ui, text);
			}
		},
		Kind::Kbd => {
			let keys: Vec<&str> = p
				.arr("keys")
				.iter()
				.filter_map(serde_json::Value::as_str)
				.collect();
			ui.clear_children(m.el);
			// A phone has no keys to press: a keycap that is a button (omp's
			// Send) shows what it does, one that only names a key hides.
			let tap = p.obj("actions").and_then(|a| a.str("click")).is_some();
			let phone = cx.env.phone;
			ui.toggle_class(m.el, "sf-phone-hint", phone && !tap);
			ui.toggle_class(m.el, "sf-kbd-tap", phone && tap);
			if phone && tap {
				let icon = if keys == ["enter"] {
					Icon::Send
				} else {
					Icon::ChevR
				};
				set_icon(ui, m.el, Some(icon));
			} else {
				Kbds::default().named_keys(&keys).mount_into(ui, m.el);
			}
			if p.str("aria").is_none() {
				let spoken = keys
					.iter()
					.map(|k| spoken_key(k))
					.collect::<Vec<_>>()
					.join(" ");
				// The phone's button says what it does: its title's words
				// before the shortcut (`Send  ⏎`).
				let label = match p
					.str("title")
					.map(|t| t.split("  ").next().unwrap_or(t).trim())
				{
					Some(t) if phone && tap && !t.is_empty() => t.to_owned(),
					_ => spoken,
				};
				ui.set_attr(m.el, "role", if phone && tap { "button" } else { "img" });
				ui.set_attr(m.el, "aria-label", label);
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
