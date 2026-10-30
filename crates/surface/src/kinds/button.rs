//! Buttons (`docs/src/elements/input.md`): `button`, a labeled push button
//! with an optional icon and keycaps, in four variants and two sizes.
//!
//! DOM: `button.sf.sf-button[data-variant=default|primary|quiet|danger]
//! [data-size=md|sm][.on][.disabled][.busy][.only-ic](aria-pressed,
//! aria-disabled, aria-busy) > [span.sf-btn-ic > (svg.ico | span.sf-orbit > i),
//! span.sf-btn-label, span.sf-kbd.kbds > span.kbd…]`, each part present only
//! when it shows something; busy draws the ring in the icon's place (before
//! the label when there is no icon).
//!
//! A click sends the node's `actions.click`, else `click`; disabled and busy
//! buttons send nothing (the view's common actions, [`sends`]). Like `el`
//! controls a button is pointer-only: a press never takes focus, so keys stay
//! with the program (`keys` shows which). Without a `title` the tooltip is
//! the label and its keycaps (`"Refresh  R"`, [`tooltip`]); a `disabled`
//! reason string wins over both. [`draw`] is shared with table button cells.

use stencil_term::Node;
use stencil_tern_icons::Icon;
use stencil_ui::{EventKind, HasUi, NodeId, PointerButton, Tag, Ui};

use crate::{
	icons,
	kinds::chips,
	props::Props,
	view::{Cx, Mounted, Pass, State},
};

/// What a button shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Look<'a> {
	/// The label (empty: icon-only).
	pub text:     &'a str,
	/// The leading icon.
	pub icon:     Option<Icon>,
	/// Key names drawn as keycaps after the label.
	pub keys:     Vec<&'a str>,
	/// `default`, `primary`, `quiet` or `danger`.
	pub variant:  &'static str,
	/// `md` or `sm`.
	pub size:     &'static str,
	/// Pressed (a toggle that is on).
	pub on:       bool,
	/// Dimmed and inert.
	pub disabled: bool,
	/// Working: a ring in the icon's place, inert.
	pub busy:     bool,
}

impl<'a> Look<'a> {
	/// Reads a button's props (the `button` kind's, or a table button cell's);
	/// unknown variants and sizes read as the defaults.
	pub fn from_props(p: Props<'a>) -> Self {
		Self {
			text:     p.str("text").unwrap_or_default(),
			icon:     p.str("icon").and_then(icons::named),
			keys:     p
				.arr("keys")
				.iter()
				.filter_map(serde_json::Value::as_str)
				.collect(),
			variant:  match p.str("variant") {
				Some("primary") => "primary",
				Some("quiet") => "quiet",
				Some("danger") => "danger",
				_ => "default",
			},
			size:     if p.str("size") == Some("sm") {
				"sm"
			} else {
				"md"
			},
			on:       p.flag("on"),
			disabled: disabled(p).is_some(),
			busy:     p.flag("busy"),
		}
	}

	/// Whether a click sends nothing.
	pub const fn inert(&self) -> bool {
		self.disabled || self.busy
	}
}

/// The `disabled` prop: `Some("")` for `true`, `Some(reason)` for a
/// non-empty reason string, `None` when enabled.
pub fn disabled(p: Props<'_>) -> Option<&str> {
	match p.get("disabled")? {
		serde_json::Value::Bool(true) => Some(""),
		serde_json::Value::String(reason) if !reason.is_empty() => Some(reason),
		_ => None,
	}
}

/// The tooltip of a button showing `look`: the disabled `reason`, else its
/// `title`, else its label and keycaps (`"Refresh  R"`, which the tooltip
/// draws as keycaps); `None` when there is nothing to say.
pub fn tooltip(look: &Look<'_>, title: Option<&str>, reason: Option<&str>) -> Option<String> {
	if let Some(reason) = reason.filter(|r| !r.is_empty()) {
		return Some(reason.to_owned());
	}
	if let Some(title) = title {
		return Some(title.to_owned());
	}
	if look.keys.is_empty() {
		return None;
	}
	let caps: Vec<String> = look.keys.iter().map(|k| chips::keycap(k)).collect();
	Some(format!("{}  {}", look.text, caps.join("+")))
}

/// The tooltip of `button` node `node` ([`tooltip`]).
pub fn node_tooltip(node: &Node) -> Option<String> {
	let p = Props(node.props());
	tooltip(&Look::from_props(p), p.str("title"), disabled(p))
}

/// The act a click on `button` node `node` sends: its `actions.click`, else
/// `click`; `None` while disabled or busy.
pub fn sends(node: &Node) -> Option<String> {
	let p = Props(node.props());
	if Look::from_props(p).inert() {
		return None;
	}
	Some(
		p.obj("actions")
			.and_then(|a| a.str("click"))
			.unwrap_or("click")
			.to_owned(),
	)
}

/// A drawn button, to skip identical redraws (a busy ring keeps turning).
#[derive(Default, PartialEq, Eq)]
struct Shown {
	/// The label.
	text:    String,
	/// The icon.
	icon:    Option<Icon>,
	/// The key names.
	keys:    Vec<String>,
	/// The variant.
	variant: &'static str,
	/// The size.
	size:    &'static str,
	/// The flags: on, disabled, busy.
	flags:   [bool; 3],
}

impl Shown {
	/// Whether this is what `look` draws.
	fn shows(&self, look: &Look<'_>) -> bool {
		self.text == look.text
			&& self.icon == look.icon
			&& self
				.keys
				.iter()
				.map(String::as_str)
				.eq(look.keys.iter().copied())
			&& self.variant == look.variant
			&& self.size == look.size
			&& self.flags == [look.on, look.disabled, look.busy]
	}
}

/// Builds or patches a `button` node.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if pass.first {
		let el = m.el;
		// Pointer-only: the press leaves focus where it is.
		cx.on(el, EventKind::PointerDown, |_: &mut State, _ui, ev| {
			if ev.button == PointerButton::Primary {
				ev.keep_focus();
			}
		});
		// An inert button's click goes nowhere: not to a row or head around it.
		cx.on(el, EventKind::Click, move |_: &mut State, ui, ev| {
			if ui.has_class(el, "disabled") || ui.has_class(el, "busy") {
				ev.stop();
			}
		});
	}
	if !pass.props {
		return;
	}
	let look = Look::from_props(Props(node.props()));
	let shown = m.state::<Shown>();
	if !pass.first && shown.shows(&look) {
		return;
	}
	*shown = Shown {
		text:    look.text.to_owned(),
		icon:    look.icon,
		keys:    look.keys.iter().map(|&k| k.to_owned()).collect(),
		variant: look.variant,
		size:    look.size,
		flags:   [look.on, look.disabled, look.busy],
	};
	draw(cx.ui, m.el, &look);
}

/// Draws `look` into button element `el` (see the module docs for the DOM;
/// `el`'s title and handlers are the caller's).
pub fn draw<A: 'static>(ui: &mut Ui<A>, el: NodeId, look: &Look<'_>) {
	ui.add_class(el, "sf-button");
	ui.set_attr(el, "data-variant", look.variant);
	ui.set_attr(el, "data-size", look.size);
	ui.toggle_class(el, "on", look.on);
	ui.toggle_class(el, "disabled", look.disabled);
	ui.toggle_class(el, "busy", look.busy);
	ui.toggle_class(el, "only-ic", look.text.is_empty() && look.keys.is_empty());
	if look.on {
		ui.set_attr(el, "aria-pressed", "true");
	} else {
		ui.remove_attr(el, "aria-pressed");
	}
	if look.disabled {
		ui.set_attr(el, "aria-disabled", "true");
	} else {
		ui.remove_attr(el, "aria-disabled");
	}
	if look.busy {
		ui.set_attr(el, "aria-busy", "true");
	} else {
		ui.remove_attr(el, "aria-busy");
	}
	ui.clear_children(el);
	if look.busy || look.icon.is_some() {
		let ic = span(ui, el, "sf-btn-ic");
		ui.set_attr(ic, "aria-hidden", "true");
		if let Some(icon) = look.icon.filter(|_| !look.busy) {
			chips::append_icon(ui, ic, icon);
		} else {
			let ring = span(ui, ic, "sf-orbit");
			let dot = ui.create(Tag::I);
			ui.append(ring, dot);
		}
	}
	if !look.text.is_empty() {
		let label = span(ui, el, "sf-btn-label");
		ui.append_text(label, look.text);
	}
	if !look.keys.is_empty() {
		let caps = span(ui, el, "sf-kbd");
		ui.add_class(caps, "kbds");
		ui.set_attr(caps, "aria-hidden", "true");
		for key in &look.keys {
			let cap = span(ui, caps, "kbd");
			ui.append_text(cap, &chips::keycap(key));
		}
	}
}

/// Appends a `span.<class>` to `parent`.
fn span<A: 'static>(ui: &mut Ui<A>, parent: NodeId, class: &str) -> NodeId {
	let el = ui.create(Tag::Span);
	ui.add_class(el, class);
	ui.append(parent, el);
	el
}
