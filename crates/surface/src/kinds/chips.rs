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
				ui.clear_children(m.el);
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
			ui.toggle_class(m.el, "sf-entry-icon", matches!(icon, Some(Icon::File | Icon::Folder)));
			set_icon(ui, m.el, icon);
			if p.str("aria").is_none() {
				ui.set_attr(m.el, "aria-hidden", "true");
			} else {
				ui.remove_attr(m.el, "aria-hidden");
			}
		},
		_ => {},
	}
}

/// Replaces `holder`'s children with `icon` (decorative), or empties it.
/// When it already holds just an icon, keep its element and, for the same
/// glyph, its painter as well.
pub fn set_icon<A: 'static>(ui: &mut Ui<A>, holder: NodeId, icon: Option<Icon>) {
	type IconHandle = <Icon as Component<()>>::Handle;
	if let Some(icon) = icon
		&& let &[svg] = ui.children(holder)
	{
		let handle = IconHandle { root: svg };
		if let Some(current) = handle.current(ui) {
			if current != icon.any() {
				handle.show(ui, icon);
				fit_icon(ui, svg);
			} else if !ui.has_class(svg, "ico") {
				fit_icon(ui, svg);
			}
			ui.set_attr(svg, "aria-hidden", "true");
			return;
		}
	}
	if !ui.children(holder).is_empty() {
		ui.clear_children(holder);
	}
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
	fit_icon(ui, svg);
	ui.set_attr(svg, "aria-hidden", "true");
	svg
}

/// Apply the surface slot's sizing after `IconHandle::show` (also during
/// mount), where `.ico` tells a glyph from a viewBox-sized mark.
fn fit_icon<A: 'static>(ui: &mut Ui<A>, svg: NodeId) {
	let logo = !ui.has_class(svg, "ico");
	ui.toggle_class(svg, "logo", logo);
	if logo {
		ui.add_class(svg, "ico");
		ui.style(svg).clear(Property::Width).clear(Property::Height);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn swapping_a_glyph_and_a_logo_keeps_the_slot_size_and_decorative_svg() {
		let mut ui = Ui::<()>::new();
		assert!(
			ui.add_sheet("slot.css", ".ico { display: block; width: 12px; height: 12px }")
				.is_empty()
		);
		ui.set_viewport(100.0, 100.0, 1.0);
		let holder = ui.body();
		set_icon(&mut ui, holder, Some(Icon::Folder));
		let svg = ui.children(holder)[0];
		for icon in [Icon::ProviderAnthropic, Icon::ProviderAnthropic, Icon::File] {
			set_icon(&mut ui, holder, Some(icon));
			ui.flush();
			assert_eq!(ui.children(holder), &[svg]);
			assert_eq!(ui.has_class(svg, "logo"), icon == Icon::ProviderAnthropic);
			assert_eq!([ui.box_size(svg).w, ui.box_size(svg).h], [12.0, 12.0]);
			assert_eq!(
				ui.attr(svg, "aria-hidden")
					.and_then(|a| a.text())
					.as_deref(),
				Some("true")
			);
		}
		set_icon(&mut ui, holder, None);
		assert!(ui.children(holder).is_empty());
	}
}
