//! Empty states (`docs/src/elements/layout.md`): `empty`, what a list, table
//! or pane shows when it has nothing yet, with the actions that fill it as
//! its children.
//!
//! DOM: `div.sf-empty[data-variant=center|inline|drop][data-tone][.framed]
//! [.over](role=status) > div.sf-empty-in > [span.sf-empty-ic > svg,
//! div.sf-empty-copy > [div.sf-empty-title, div.sf-empty-text],
//! div.sf-empty-acts]`; the children (buttons, keycaps) go in
//! `.sf-empty-acts`. Title and text only when given. `center` stacks it all
//! in the middle under an icon well, `inline` is one row with the actions
//! at its end, `drop` is a dashed zone that lights up while `over`.

use stencil_term::Node;
use stencil_ui::{HasUi, NodeId, Tag, Ui};

use crate::{
	icons,
	kinds::chips,
	props::Props,
	text,
	view::{Cx, Mounted, Pass},
};

/// The parts built once.
struct Parts {
	/// The icon holder.
	ic:    NodeId,
	/// The title line.
	title: NodeId,
	/// The muted line.
	text:  NodeId,
}

/// Builds or patches an `empty` node.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if !pass.props {
		return;
	}
	let ui = &mut *cx.ui;
	let p = Props(node.props());
	if pass.first {
		ui.set_attr(m.el, "role", "status");
		let inner = div(ui, m.el, "sf-empty-in");
		let ic = ui.create(Tag::Span);
		ui.add_class(ic, "sf-empty-ic");
		ui.set_attr(ic, "aria-hidden", "true");
		ui.append(inner, ic);
		let copy = div(ui, inner, "sf-empty-copy");
		let title = div(ui, copy, "sf-empty-title");
		let text = div(ui, copy, "sf-empty-text");
		m.slot = Some(div(ui, inner, "sf-empty-acts"));
		*m.state::<Option<Parts>>() = Some(Parts { ic, title, text });
	}
	let variant = match p.str("variant") {
		Some("inline") => "inline",
		Some("drop") => "drop",
		_ => "center",
	};
	// `title` is the heading here, not the common tooltip the view set.
	ui.remove_attr(m.el, "title");
	ui.set_attr(m.el, "data-variant", variant);
	// `data-tone` is a common prop the view sets.
	let tone = p.tone();
	ui.toggle_class(m.el, "framed", p.flag("frame"));
	ui.toggle_class(m.el, "over", variant == "drop" && p.flag("over"));
	let icon = match p.str("icon") {
		Some("") => None,
		Some(name) => icons::named(name),
		None => icons::named(match (tone, variant) {
			(Some("error" | "warning"), _) => "warn",
			(_, "inline") => "info",
			(_, "drop") => "file-plus",
			_ => "inbox",
		}),
	};
	let Some(parts) = m.state::<Option<Parts>>().as_ref() else {
		return;
	};
	let (ic, title, line) = (parts.ic, parts.title, parts.text);
	chips::set_icon(ui, ic, icon);
	ui.toggle_class(ic, "none", icon.is_none());
	for (el, key) in [(title, "title"), (line, "text")] {
		ui.clear_children(el);
		let spans = p.text(key);
		ui.toggle_class(el, "none", spans.is_empty());
		text::append(ui, el, &spans);
	}
}

/// Appends a `div.<class>` to `parent`.
fn div<A: 'static>(ui: &mut Ui<A>, parent: NodeId, class: &str) -> NodeId {
	let el = ui.create(Tag::Div);
	ui.add_class(el, class);
	ui.append(parent, el);
	el
}
