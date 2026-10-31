//! Stat tiles (`docs/src/elements/data.md`): `stats`, a flat strip of tiles
//! side by side, each a label over a large tabular value and an optional sub
//! line, with no box of its own.
//!
//! DOM: `div.sf-stats(role=list) > div.sf-stat[data-tone](role=listitem,
//! title) > [div.sf-stat-label, div.sf-stat-value, div.sf-stat-sub]`; the
//! sub line only when given. Tiles take their own width (14ch to 280px, the
//! sheet's) from the start, a hairline between, and wrap rather than squeeze.

use serde_json::Value;
use stencil_term::Node;
use stencil_ui::{HasUi, NodeId, Tag, Ui};

use crate::{
	props::Props,
	text,
	view::{Cx, Mounted, Pass},
};

/// The items drawn, to skip identical redraws.
#[derive(Default)]
struct Drawn(Option<Value>);

/// Builds or patches a `stats` node.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if !pass.props {
		return;
	}
	let ui = &mut *cx.ui;
	if pass.first {
		ui.set_attr(m.el, "role", "list");
	}
	let items = node.props().get("items");
	let drawn = m.state::<Drawn>();
	if !pass.first && drawn.0.as_ref() == items {
		return;
	}
	drawn.0 = items.cloned();
	ui.clear_children(m.el);
	for item in Props(node.props()).arr("items") {
		let Some(item) = item.as_object().map(Props) else {
			continue;
		};
		let tile = div(ui, m.el, "sf-stat");
		ui.set_attr(tile, "role", "listitem");
		if let Some(tone) = item.tone() {
			ui.set_attr(tile, "data-tone", tone.to_owned());
		}
		if let Some(title) = item.str("title") {
			ui.set_attr(tile, "title", title.to_owned());
		}
		for (part, class) in [("label", "sf-stat-label"), ("value", "sf-stat-value")] {
			let el = div(ui, tile, class);
			text::append(ui, el, &item.text(part));
		}
		let sub = item.text("sub");
		if !sub.is_empty() {
			let el = div(ui, tile, "sf-stat-sub");
			text::append(ui, el, &sub);
		}
	}
}

/// Appends a `div.<class>` to `parent`.
fn div<A: 'static>(ui: &mut Ui<A>, parent: NodeId, class: &str) -> NodeId {
	let el = ui.create(Tag::Div);
	ui.add_class(el, class);
	ui.append(parent, el);
	el
}
