//! Suggested prompts (`docs/src/elements/work.md`): `suggestions`.
//!
//! A set of things the user could ask next, each sent with one click. Three
//! looks by `variant`: `chips` (default; wrapping pills with a sparkle or the
//! item's icon), `rows` (full-width rows led by a `›` or the item's icon,
//! with a number keycap 1–9, or the item's own `keys`, at the right) and
//! `cards` (a two-column grid of
//! small cards, the text over a muted `detail`). A click sends `activate`
//! with the item id; the program sends the text. Items arrive staggered and
//! lift under the pointer, neither under reduced motion.
//!
//! DOM: `div.sf-suggestions(role=list)[data-variant] >
//! div.sf-sug(role=listitem; data-item, --i) > span.sf-sug-ic (svg) +
//! span.sf-sug-body > (span.sf-sug-text + span.sf-sug-detail?) +
//! span.sf-sug-keys.kbds? (rows)`.

use serde_json::{Value, json};
use stencil_term::Node;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, HasUi, NodeId, Tag, Ui};

use crate::{
	icons,
	kinds::chips::append_icon,
	props::Props,
	view::{Cx, Mounted, Pass, State},
};

/// The looks, by `variant`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Variant {
	Chips,
	Rows,
	Cards,
}

impl Variant {
	fn parse(s: Option<&str>) -> Self {
		match s {
			Some("rows") => Self::Rows,
			Some("cards") => Self::Cards,
			_ => Self::Chips,
		}
	}

	const fn name(self) -> &'static str {
		match self {
			Self::Chips => "chips",
			Self::Rows => "rows",
			Self::Cards => "cards",
		}
	}
}

/// The variant and items last drawn.
#[derive(Default)]
struct Drawn(Option<(Variant, Vec<Value>)>);

/// Builds or patches a `suggestions` node.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if pass.first {
		cx.ui.set_attr(m.el, "role", "list");
		let el = m.el;
		let id = node.id().to_owned();
		cx.on(el, EventKind::Click, move |st: &mut State, ui, e: &mut Event| {
			let Some(item) = ui
				.inclusive_ancestors(e.target)
				.take_while(|&n| n != el)
				.find_map(|n| {
					ui.attr(n, "data-item")
						.and_then(|v| v.text().map(|t| t.into_owned()))
				})
			else {
				return;
			};
			e.stop();
			if st.host.listens {
				st.event(json!({ "ev": "activate", "id": id, "item": item }));
			}
		});
	}
	if !pass.props {
		return;
	}
	let p = Props(node.props());
	let variant = Variant::parse(p.str("variant"));
	let items = p.arr("items");
	// Only a change redraws, so the entrance plays when items arrive.
	let drawn = m.state::<Drawn>();
	let fresh = (variant, items.to_vec());
	if drawn.0.as_ref() == Some(&fresh) {
		return;
	}
	drawn.0 = Some(fresh);
	let ui = &mut *cx.ui;
	ui.set_attr(m.el, "data-variant", variant.name());
	ui.clear_children(m.el);
	for (i, item) in items.iter().enumerate() {
		build_item(ui, m.el, item, i, variant);
	}
}

/// Appends item `i` to `parent`.
fn build_item<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	item: &Value,
	i: usize,
	variant: Variant,
) {
	fn field<'v>(item: &'v Value, k: &str) -> Option<&'v str> {
		item
			.get(k)
			.and_then(Value::as_str)
			.filter(|s| !s.is_empty())
	}
	let Some(text) = field(item, "text") else {
		return;
	};
	let id = field(item, "id").unwrap_or(text);
	let span = |ui: &mut Ui<A>, parent: NodeId, class: &str| {
		let s = ui.create(Tag::Span);
		ui.add_class(s, class);
		ui.append(parent, s);
		s
	};
	let row = ui.create(Tag::Div);
	ui.add_class(row, "sf-sug");
	ui.set_attr(row, "role", "listitem");
	ui.set_attr(row, "data-item", id.to_owned());
	ui.style(row).var("--i", i.min(12));
	ui.append(parent, row);

	let icon = field(item, "icon").and_then(icons::named);
	if variant != Variant::Cards || icon.is_some() {
		let ic = span(ui, row, "sf-sug-ic");
		let fallback = if variant == Variant::Rows {
			Icon::ChevR
		} else {
			Icon::Sparkle
		};
		append_icon(ui, ic, icon.unwrap_or(fallback));
	}
	let body = span(ui, row, "sf-sug-body");
	let t = span(ui, body, "sf-sug-text");
	ui.append_text(t, text);
	if let Some(detail) = field(item, "detail") {
		if variant == Variant::Chips {
			ui.set_attr(row, "title", detail.to_owned());
		} else {
			let d = span(ui, body, "sf-sug-detail");
			ui.append_text(d, detail);
		}
	}
	if variant == Variant::Rows {
		let keys: Vec<String> = match item.get("keys").and_then(Value::as_array) {
			Some(keys) => keys
				.iter()
				.filter_map(Value::as_str)
				.map(stencil_kit::keycap)
				.collect(),
			None if i < 9 => vec![(i + 1).to_string()],
			None => Vec::new(),
		};
		if !keys.is_empty() {
			let k = span(ui, row, "sf-sug-keys");
			ui.set_attr(k, "aria-hidden", "true");
			let glyphs: Vec<&str> = keys.iter().map(String::as_str).collect();
			stencil_kit::Kbds::default().keys(&glyphs).mount_into(ui, k);
		}
	}
}
