//! The picker's `toggles` (`docs/src/elements/lists.md`): what holds whatever
//! row is picked, at the end of the level row ([`super::picker_level`]).
//!
//! The model switcher has the agent's speeds there and its modes that go with
//! any level.
//!
//! Consecutive toggles of one `set` share a track, one of them on; any other
//! is a switch with a track of its own. A press sends `action {act:"toggle",
//! value: <its id>}` (the picker's click handler); what is on stays the
//! program's.
//!
//! DOM: `div.pk-toggles > div.pk-tset > button.pk-toggle[.on][.off][.sel]
//! [data-pk=toggle] > [span.ic?, span.lbl]`.

use serde_json::Value;
use stencil_ui::{Document, NodeId, Tag};

use crate::{
	icons,
	kinds::{chips, picker::disabled},
	props::Props,
	text, view,
};

/// Whether `toggles` has any to draw.
pub fn any(toggles: &[Value]) -> bool {
	toggles.iter().any(|toggle| id(toggle).is_some())
}

/// A toggle's id; one without is left out.
fn id(toggle: &Value) -> Option<&str> {
	toggle.get("id")?.as_str()
}

/// Draws the `toggles` prop into `el` (`div.pk-toggles`), the one `selected`
/// marked for the keys.
///
/// A toggle keeps its element while its id and set stay, so a press that turns
/// it on neither moves the focus nor drops the hover.
pub fn draw(ui: &mut Document, el: NodeId, toggles: &[Value], selected: Option<&str>) {
	let mut tracks: Vec<(String, Vec<(String, Value)>)> = Vec::new();
	let mut last = None;
	for toggle in toggles {
		let Some(id) = id(toggle) else { continue };
		let set = toggle.get("set").and_then(Value::as_str);
		let row = (id.to_owned(), toggle.clone());
		match tracks.last_mut().filter(|_| set.is_some() && set == last) {
			Some((_, track)) => track.push(row),
			None => tracks.push((set.unwrap_or(id).to_owned(), vec![row])),
		}
		last = set;
	}
	for (track, rows) in view::keyed_rows(ui, el, tracks, |doc, _| {
		let track = doc.create(Tag::Div);
		doc.add_class(track, "pk-tset");
		track
	}) {
		let one_of = rows.iter().any(|(_, toggle)| toggle.get("set").is_some());
		if one_of {
			ui.set_attr(track, "role", "radiogroup");
		} else {
			ui.remove_attr(track, "role");
		}
		for (button, toggle) in view::keyed_rows(ui, track, rows, |doc, _| {
			let button = doc.create(Tag::Button);
			doc.add_class(button, "pk-toggle");
			doc.set_attr(button, "data-pk", "toggle");
			button
		}) {
			ui.toggle_class(button, "sel", selected.is_some() && id(&toggle) == selected);
			if let Some(toggle) = toggle.as_object() {
				draw_toggle(ui, button, Props(toggle), one_of);
			}
		}
	}
}

/// Draws toggle `p` on its button: a radio button of a set, else a switch.
fn draw_toggle(ui: &mut Document, button: NodeId, p: Props<'_>, one_of: bool) {
	let on = p.flag("on");
	ui.set_attr(button, "data-v", p.str("id").unwrap_or_default().to_owned());
	ui.set_attr(button, "role", if one_of { "radio" } else { "switch" });
	ui.set_attr(button, "aria-checked", if on { "true" } else { "false" });
	ui.toggle_class(button, "on", on);
	let reason = disabled(p.get("disabled"));
	ui.toggle_class(button, "off", reason.is_some());
	ui.set_attr(button, "aria-disabled", if reason.is_some() { "true" } else { "false" });
	match reason.filter(|reason| !reason.is_empty()) {
		Some(reason) => ui.set_attr(button, "title", reason),
		None => ui.remove_attr(button, "title"),
	}
	let icon = p.str("icon").and_then(icons::named);
	let parts = icon
		.map(|_| (Tag::Span, "ic"))
		.into_iter()
		.chain([(Tag::Span, "lbl")]);
	for (node, part) in view::slots(ui, button, parts) {
		if part == "ic" {
			chips::set_icon(ui, node, icon);
		} else {
			text::render(ui, node, &p.text("label"));
		}
	}
}
