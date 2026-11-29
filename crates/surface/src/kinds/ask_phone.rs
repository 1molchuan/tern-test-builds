//! omp's questions on a phone ([`crate::Env::phone`]).
//!
//! The ask omp docks in
//! place of the composer (`omp.editor.ask`, `col`) becomes a sheet, and its
//! hidden form (`omp.editor.ask.hidden`) the peek bar above the composer.
//!
//! The sheet gets a grabber (`div.ph-ask-grab`, first in the column);
//! dragging it (or flinging it) down parks the question, as omp's Hide does,
//! which the phone calls Later (its label, and `.ph-later` on that button
//! where it floats at the head's end). The note
//! omp's Note button adds goes inside the chosen answer: an Add note capsule
//! (`button.ph-ask-note`) in the highlighted option (its options list's
//! `selected`), which runs Note; the ask then carries `.ph-ask-noted`, which
//! hides the footer's Note. Skip and Submit stay in the footer. Styles:
//! `omp-phone.css`.

use serde_json::json;
use stencil_i18n::tr;
use stencil_term::{Document, Kind, Node};
use stencil_ui::{Event, EventKind, HasUi, NodeId, Tag, Ui};

use crate::{
	Haptic,
	kinds::phone_sheet,
	props::Props,
	view::{Cx, FitWhen, Mounted, Output, State},
};

/// The ask's role, and its parked form's.
const ASK: &str = "omp.editor.ask";
const PARKED: &str = "omp.editor.ask.hidden";
/// The park button's label on the phone (omp's Hide).
const LATER: &str = "Later";

/// Marks an ask column for [`fit`] on the phone.
pub fn mark<A: HasUi>(cx: &Cx<'_, A>, node: &Node, m: &mut Mounted) {
	if cx.env.phone && node.kind() == Kind::Col && matches!(role(node), ASK | PARKED) {
		m.fit = Some(FitWhen { always: true, ..FitWhen::default() });
	}
}

/// After layout: the open ask's grabber, Later and Add note.
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &Mounted) {
	if !cx.env.phone || node.kind() != Kind::Col || role(node) != ASK {
		return;
	}
	let el = m.el;
	let doc = cx.doc();
	let hide = button(doc, node, "hide").map(|n| n.id().to_owned());
	// Several questions carry step chips where Later would float: it stays
	// in the footer there.
	let steps = find(doc, node, "omp.ask.head").is_some();
	let note = button(doc, node, "note").map(|n| n.id().to_owned());
	// The answers' elements, and the highlighted one's. omp's ask has one
	// options list; its HTML form has one per choice field, nested in the
	// tab's own `omp.ask.options` scroller, and only the focused field's
	// list names a `selected` row.
	let mut items: Vec<NodeId> = Vec::new();
	let mut chosen = None;
	each_options(doc, node, &mut |list: &Node| {
		let selected = Props(list.props()).str("selected");
		for kid in doc.children(list).filter(|k| k.kind() == Kind::Item) {
			let Some(mounted) = cx.st.nodes.get(kid.id()) else {
				continue;
			};
			if chosen.is_none() && selected == Some(kid.id()) {
				chosen = Some(mounted.el);
			}
			items.push(mounted.el);
		}
	});
	let ui = &mut *cx.ui;
	let first = ui.children(el).first().copied();
	if !first.is_some_and(|f| ui.has_class(f, "ph-ask-grab")) {
		let grab = ui.create(Tag::Div);
		ui.add_class(grab, "ph-ask-grab");
		ui.set_attr(grab, "aria-hidden", "true");
		ui.insert_before(el, grab, first);
		let id = hide.clone();
		phone_sheet::hook(cx, grab, el, move |st: &mut State, _ui| {
			if let Some(id) = &id {
				park(st, id);
			}
		});
	}
	let ui = &mut *cx.ui;
	if let Some(id) = &hide
		&& let Some(b) = cx.st.nodes.get(id).map(|n| n.el)
	{
		ui.toggle_class(b, "ph-later", !steps);
		// omp labels it Hide; the phone's word is Later (its text redraws only
		// when omp's label changes, and this pass runs after every one).
		if let Some(t) = ui
			.children(b)
			.iter()
			.copied()
			.find(|&k| ui.has_class(k, "sf-text"))
			&& ui.text_content(t) != LATER
		{
			ui.set_text(t, LATER);
		}
	}
	ui.toggle_class(el, "ph-ask-later", hide.is_some() && !steps);
	// Add note rides in the chosen answer while omp offers Note, and only
	// there; omp's own Note button shows whenever it can't.
	let place = note.zip(chosen);
	let has_note = |ui: &Ui<A>, item: NodeId| {
		ui.children(item)
			.last()
			.copied()
			.filter(|&b| ui.has_class(b, "ph-ask-note"))
	};
	for &item in &items {
		if place.as_ref().is_none_or(|&(_, at)| at != item)
			&& let Some(b) = has_note(ui, item)
		{
			ui.remove(b);
		}
	}
	ui.toggle_class(el, "ph-ask-noted", place.is_some());
	let Some((note, item)) = place else {
		return;
	};
	if has_note(ui, item).is_some() {
		return;
	}
	let b = ui.create(Tag::Button);
	ui.add_class(b, "ph-ask-note");
	ui.add_class(b, "tp-press");
	ui.add_class(b, "tp-btn");
	ui.set_text(b, &tr!("ask_phone.add_note"));
	ui.append(item, b);
	cx.on(b, EventKind::Click, move |st: &mut State, _ui: &mut Ui<A>, ev: &mut Event| {
		ev.stop();
		st.event(json!({ "ev": "action", "id": note, "act": "note" }));
	});
}

/// The first descendant of `node` with role `role`.
fn find<'d>(doc: &'d Document, node: &'d Node, role: &str) -> Option<&'d Node> {
	doc.children(node).find_map(|kid| {
		if Props(kid.props()).str("role") == Some(role) {
			Some(kid)
		} else {
			find(doc, kid, role)
		}
	})
}

/// Calls `f` with every `omp.ask.options` list under `node`, nested ones too.
fn each_options<'d>(doc: &'d Document, node: &'d Node, f: &mut impl FnMut(&'d Node)) {
	for kid in doc.children(node) {
		if role(kid) == "omp.ask.options" {
			f(kid);
		}
		each_options(doc, kid, f);
	}
}

/// Parks the ask (its Hide button `id`): the sheet drops into the peek bar.
fn park(st: &mut State, id: &str) {
	st.event(json!({ "ev": "action", "id": id, "act": "hide" }));
	st.out.push(Output::Haptic(Haptic::Light));
}

/// `node`'s role.
fn role(node: &Node) -> &str {
	Props(node.props()).str("role").unwrap_or_default()
}

/// The `omp.btn` under `node` whose click runs `act`.
fn button<'d>(doc: &'d Document, node: &'d Node, act: &str) -> Option<&'d Node> {
	for kid in doc.children(node) {
		let p = Props(kid.props());
		if p.str("role") == Some("omp.btn")
			&& p.obj("actions").and_then(|a| a.str("click")) == Some(act)
		{
			return Some(kid);
		}
		if let Some(hit) = button(doc, kid, act) {
			return Some(hit);
		}
	}
	None
}
