//! Switches (`docs/src/elements/input.md`): `switch`, an on/off setting the
//! pointer flips, in three looks.
//!
//! DOM: `div.sf.sf-switch[data-variant][.on][.disabled][.row]` (role
//! `switch`, `aria-checked`, `aria-disabled`, `aria-label`) holding, in the
//! variant's order, `span.sf-switch-text` (with `span.sf-switch-label` and
//! `span.sf-switch-hint`, when labeled) and the control: `span.sf-switch-track`
//! with `span.sf-switch-knob` (default, compact) or `span.sf-switch-seg` with
//! `span.sf-switch-thumb`, `span.sf-switch-opt.off` and `span.sf-switch-opt.on`
//! (segment). `default` puts the label left and the switch right (a settings
//! row); `compact` is the small switch with its label right; `segment` an
//! Off | On segmented control right of the label.
//!
//! Like `el` checkboxes a switch is pointer-only and never takes focus: a
//! click on it or its label flips it at once (a segment click picks that
//! side), remembered by sibling-scoped `key` (else id) in [`State::checks`],
//! and queues `change {value}`. A change of the `on` prop drops the local
//! state, so a program mirroring `change` into `on` stays the owner.
//! Disabled switches and surfaces that do not listen take clicks without
//! flipping.

use serde_json::json;
use stencil_term::Node;
use stencil_ui::{EventKind, HasUi, NodeId, PointerButton, Tag, Ui};

use crate::{
	kinds::button::disabled,
	props::Props,
	view::{Cx, LocalKey, Mounted, Pass, State, local_key},
};

/// What a switch shows besides its state: rebuilding it on change only
/// keeps the knob's motion when only `on` moves.
#[derive(Default, PartialEq, Eq)]
struct Look {
	variant: &'static str,
	label:   String,
	hint:    String,
	words:   [String; 2],
}

/// A drawn switch, as its click handlers read it.
#[derive(Default)]
struct Sw {
	look:     Look,
	/// The `on` prop last drawn.
	prop:     Option<bool>,
	key:      Option<LocalKey<'static>>,
	disabled: bool,
}

/// Reads the look props; unknown variants read as `default`.
fn look(p: Props<'_>) -> Look {
	let words = p.arr("labels");
	let word = |i: usize, or: &str| {
		words
			.get(i)
			.and_then(serde_json::Value::as_str)
			.unwrap_or(or)
			.to_owned()
	};
	Look {
		variant: match p.str("variant") {
			Some("compact") => "compact",
			Some("segment") => "segment",
			_ => "default",
		},
		label:   p.str("label").unwrap_or_default().to_owned(),
		hint:    p.str("hint").unwrap_or_default().to_owned(),
		words:   [word(0, "Off"), word(1, "On")],
	}
}

/// Builds or patches a `switch` node.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	let el = m.el;
	if pass.first {
		let id = node.id().to_owned();
		// Pointer-only: the press leaves focus (and keys) with the program.
		cx.on(el, EventKind::PointerDown, |_: &mut State, _ui, ev| {
			if ev.button == PointerButton::Primary {
				ev.keep_focus();
			}
		});
		cx.on(el, EventKind::Click, move |st, ui, ev| {
			set(st, ui, &id, None);
			ev.stop();
		});
	}
	if !pass.props {
		return;
	}
	let p = Props(node.props());
	let new = look(p);
	let prop = p.flag("on");
	let reason = disabled(p);
	let key = local_key(node);
	let sw = m.state::<Sw>();
	// The program's change of `on` wins over the user's flips.
	if sw.prop.is_some_and(|was| was != prop) {
		cx.st.checks.remove(&key);
	}
	sw.prop = Some(prop);
	sw.key = Some(key.clone().into_owned());
	sw.disabled = reason.is_some();
	if pass.first || sw.look != new {
		build(cx, node.id(), el, &new);
		sw.look = new;
	}
	let on = cx.st.checks.get(&key).copied().unwrap_or(prop);
	let ui = &mut *cx.ui;
	ui.set_attr(el, "data-variant", sw.look.variant);
	ui.toggle_class(el, "row", !sw.look.label.is_empty());
	ui.set_attr(el, "role", "switch");
	if sw.look.label.is_empty() {
		ui.remove_attr(el, "aria-label");
	} else {
		ui.set_attr(el, "aria-label", sw.look.label.clone());
	}
	draw_on(ui, el, on);
	ui.toggle_class(el, "disabled", reason.is_some());
	ui.set_attr(el, "aria-disabled", if reason.is_some() { "true" } else { "false" });
	match reason.filter(|r| !r.is_empty()).or_else(|| p.str("title")) {
		Some(t) => ui.set_attr(el, "title", t.to_owned()),
		None => ui.remove_attr(el, "title"),
	}
}

/// Rebuilds switch element `el`'s parts for `look`.
fn build<A: HasUi>(cx: &mut Cx<'_, A>, id: &str, el: NodeId, look: &Look) {
	cx.ui.clear_children(el);
	let text = |ui: &mut Ui<A>| {
		if look.label.is_empty() && look.hint.is_empty() {
			return;
		}
		let t = span(ui, el, "sf-switch-text");
		if !look.label.is_empty() {
			let l = span(ui, t, "sf-switch-label");
			ui.append_text(l, &look.label);
		}
		if !look.hint.is_empty() {
			let h = span(ui, t, "sf-switch-hint");
			ui.append_text(h, &look.hint);
		}
	};
	match look.variant {
		"compact" => {
			track(cx.ui, el);
			text(cx.ui);
		},
		"segment" => {
			text(cx.ui);
			let seg = span(cx.ui, el, "sf-switch-seg");
			cx.ui.set_attr(seg, "aria-hidden", "true");
			span(cx.ui, seg, "sf-switch-thumb");
			for (i, word) in look.words.iter().enumerate() {
				let opt = span(cx.ui, seg, "sf-switch-opt");
				cx.ui.add_class(opt, if i == 0 { "off" } else { "on" });
				cx.ui.append_text(opt, word);
				let id = id.to_owned();
				cx.on(opt, EventKind::Click, move |st, ui, ev| {
					set(st, ui, &id, Some(i == 1));
					ev.stop();
				});
			}
		},
		_ => {
			text(cx.ui);
			track(cx.ui, el);
		},
	}
}

/// Appends the track and knob.
fn track<A: 'static>(ui: &mut Ui<A>, el: NodeId) {
	let t = span(ui, el, "sf-switch-track");
	ui.set_attr(t, "aria-hidden", "true");
	span(ui, t, "sf-switch-knob");
}

/// Draws switch element `el` on or off.
fn draw_on<A: 'static>(ui: &mut Ui<A>, el: NodeId, on: bool) {
	ui.toggle_class(el, "on", on);
	ui.set_attr(el, "aria-checked", if on { "true" } else { "false" });
}

/// A click on switch `id`: sets it to `want` (`None` flips) at once when
/// its surface listens and it is enabled, remembers it and queues `change`.
fn set<A: 'static>(st: &mut State, ui: &mut Ui<A>, id: &str, want: Option<bool>) {
	if !st.listens {
		return;
	}
	let Some(m) = st.nodes.get(id) else {
		return;
	};
	let el = m.el;
	let Some(sw) = m.get::<Sw>() else {
		return;
	};
	if sw.disabled {
		return;
	}
	let Some(key) = sw.key.clone() else {
		return;
	};
	let on = ui.has_class(el, "on");
	let value = want.unwrap_or(!on);
	if value == on {
		return;
	}
	draw_on(ui, el, value);
	st.checks.insert(key, value);
	st.event(json!({ "ev": "change", "id": id, "value": value }));
	st.dirty = true;
}

/// Appends a `span.<class>` to `parent`.
fn span<A: 'static>(ui: &mut Ui<A>, parent: NodeId, class: &str) -> NodeId {
	let el = ui.create(Tag::Span);
	ui.add_class(el, class);
	ui.append(parent, el);
	el
}
