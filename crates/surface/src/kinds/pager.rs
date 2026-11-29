//! Pagers (`docs/src/elements/lists.md`): `pager`, the control under a
//! paged list or table, in three looks picked by `variant`:
//!
//! - `range` (default): "12–24 of 312" in tabular figures with ‹ › steps joined
//!   in one capsule, each disabled at its bound;
//! - `pages`: ‹ 1 2 [3] 4 5 … 26 › with the current page an accent-tinted pill.
//!   Past seven pages the window is always seven slots (first and last page,
//!   the current one with its neighbors, gaps), so the strip never changes
//!   length while paging;
//! - `more`: a quiet "Show 50 more · 262 left" row that closes a list or table
//!   loaded page by page (`page` = pages loaded so far), "All 312 shown" once
//!   nothing is left.
//!
//! The page count is `pages`, else `total` over `size`; the page is clamped
//! into it. `loading` puts a spinner in: after the range, in the current
//! pill, in place of the more row's chevron (whose row then sends nothing).
//!
//! DOM: `div.sf.sf-pager[data-variant](role=navigation, aria-label, aria-busy)`
//! holding:
//!
//! - for `range`: `span.sf-pager-range > [span.pre, span.cur, span.of,
//!   span.sf-orbit]` and `span.sf-pager-steps > [span.sf-pager-step.prev,
//!   span.sf-pager-sep, span.sf-pager-step.next]`;
//! - for `pages`: `span.sf-pager-step.prev`, then `span.sf-pager-list[data-w] >
//!   span.sf-pager-pg[.on][.gap][.busy] > span.n`, then
//!   `span.sf-pager-step.next`;
//! - for `more`: `span.sf-pager-more[.busy](role=button) > [span.sf-pager-ic,
//!   span.t]` and `span.sf-pager-left`, or `span.sf-pager-done`.
//!
//! Steps and pills are
//! `role=button` spans (`aria-label`, `aria-disabled`, `aria-current=page`);
//! an enabled one carries the page it goes to as `data-go`, the more button
//! `data-act=more`. Nothing takes focus: keys stay with the program, which
//! drives `page`.
//!
//! A click on a step or pill shows that page at once (kept in the node's
//! kind state while it stays mounted) and sends `change` with `value` = the
//! page; a change of the program's `page` prop wins over it. The more row
//! sends `action` with `act: "more"`. A surface closed or opened with
//! `listen: false` draws but sends nothing and does not page.

use serde_json::json;
use stencil_i18n::tr;
use stencil_term::Node;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, HasUi, NodeId, PointerButton, Tag, Ui};

use crate::{
	kinds::chips,
	props::Props,
	view::{Cx, Mounted, Pass, State},
};

/// The look (`variant`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Variant {
	/// "12–24 of 312" with ‹ › steps.
	#[default]
	Range,
	/// Numbered pages with gaps.
	Pages,
	/// A "Show 50 more" row.
	More,
}

impl Variant {
	/// The `data-variant` value.
	const fn name(self) -> &'static str {
		match self {
			Self::Range => "range",
			Self::Pages => "pages",
			Self::More => "more",
		}
	}
}

/// A pager's props.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Model {
	/// The look.
	variant: Variant,
	/// The program's `page` (1-based, at least 1, not yet clamped).
	page:    usize,
	/// The page count, when known (`pages`, else `total` over `size`).
	pages:   Option<usize>,
	/// The item count.
	total:   Option<usize>,
	/// Items per page.
	size:    Option<usize>,
	/// Loading: a spinner, and the more row sends nothing.
	loading: bool,
	/// What the items are ("rows"), after the counts.
	label:   String,
}

impl Model {
	/// Reads a pager's props.
	fn read(p: Props<'_>) -> Self {
		let variant = match p.str("variant") {
			Some("pages") => Variant::Pages,
			Some("more") => Variant::More,
			_ => Variant::Range,
		};
		let total = p.count("total");
		let size = p.count("size").filter(|&n| n > 0);
		let pages = p
			.count("pages")
			.filter(|&n| n > 0)
			.or_else(|| Some(total?.div_ceil(size?).max(1)));
		Self {
			variant,
			page: p.count("page").unwrap_or(1).max(1),
			pages,
			total,
			size,
			loading: p.flag("loading"),
			label: p.str("label").unwrap_or_default().trim().to_owned(),
		}
	}

	/// The last page a step or pill can go to (1 while the count is
	/// unknown).
	fn last(&self) -> usize {
		self.pages.unwrap_or(1)
	}

	/// `page` clamped to the pages there are; the more row, which only
	/// counts what is loaded, needs no known count.
	fn clamp(&self, page: usize) -> usize {
		match self.variant {
			Variant::More => page.clamp(1, self.pages.unwrap_or(usize::MAX)),
			_ => page.clamp(1, self.last()),
		}
	}

	/// Items per page: `size`, else the total spread over the pages.
	fn per(&self) -> Option<usize> {
		self
			.size
			.or_else(|| Some(self.total?.div_ceil(self.pages?)))
			.filter(|&n| n > 0)
	}

	/// The label after a count, with its leading space (empty without one).
	fn noun(&self) -> String {
		if self.label.is_empty() {
			String::new()
		} else {
			format!(" {}", self.label)
		}
	}
}

/// What a `pages` slot shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
	/// A page number.
	Page(usize),
	/// Pages left out ("…").
	Gap,
}

/// The slots of the `pages` strip at `page` of `last`: every page up to
/// seven, else always seven slots: the first and last page, the current
/// one with its neighbors, and a gap for each run left out.
fn window(page: usize, last: usize) -> Vec<Slot> {
	if last <= 7 {
		return (1..=last).map(Slot::Page).collect();
	}
	let mut out = vec![Slot::Page(1)];
	if page <= 4 {
		out.extend((2..=5).map(Slot::Page));
		out.push(Slot::Gap);
	} else if page >= last - 3 {
		out.push(Slot::Gap);
		out.extend((last - 4..last).map(Slot::Page));
	} else {
		out.push(Slot::Gap);
		out.extend((page - 1..=page + 1).map(Slot::Page));
		out.push(Slot::Gap);
	}
	out.push(Slot::Page(last));
	out
}

/// `n` with thousands separators (`1,048,576`).
fn group(n: usize) -> String {
	let digits = n.to_string();
	let mut out = String::with_capacity(digits.len() + digits.len() / 3);
	for (i, c) in digits.chars().enumerate() {
		if i > 0 && (digits.len() - i).is_multiple_of(3) {
			out.push(',');
		}
		out.push(c);
	}
	out
}

/// The range text at `page`: a dim lead, the strong part and a dim tail
/// (`("", "12–24", "of 312 rows")`, `("Page", "3", "of 26")`).
fn range_text(m: &Model, page: usize) -> (std::borrow::Cow<'static, str>, String, String) {
	let noun = m.noun();
	match (m.total, m.per()) {
		(Some(0), _) => (
			std::borrow::Cow::Borrowed(""),
			"0".to_owned(),
			tr!("pager.of_count", digits = "0", noun = noun.as_str()),
		),
		(Some(total), Some(per)) => {
			let start = page
				.saturating_sub(1)
				.saturating_mul(per)
				.saturating_add(1)
				.min(total);
			let end = page.saturating_mul(per).min(total);
			let cur = if start == end {
				group(start)
			} else {
				format!("{}–{}", group(start), group(end))
			};
			(
				std::borrow::Cow::Borrowed(""),
				cur,
				tr!("pager.of_count", digits = group(total), noun = noun.as_str()),
			)
		},
		_ => match m.pages {
			Some(pages) => (
				tr!("pager.page"),
				group(page),
				tr!("pager.of_count", digits = group(pages), noun = noun.as_str()),
			),
			None => (tr!("pager.page"), group(page), noun.trim_start().to_owned()),
		},
	}
}

/// The elements a pager keeps between draws.
#[derive(Default)]
struct Dom {
	/// The variant the skeleton was built for.
	built: Option<Variant>,
	/// `range`: the text.
	range: Option<NodeId>,
	/// The ‹ step.
	prev:  Option<NodeId>,
	/// The › step.
	next:  Option<NodeId>,
	/// `pages`: the slots' row.
	list:  Option<NodeId>,
	/// `pages`: one element per slot, reused as the window moves.
	slots: Vec<NodeId>,
}

/// A pager's kind state.
#[derive(Default)]
struct Pager {
	/// The props last drawn.
	model: Model,
	/// The page shown: the program's, or the user's click since.
	page:  usize,
	/// The drawn elements.
	dom:   Dom,
}

/// Builds or patches a `pager` node.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	let el = m.el;
	if pass.first {
		// Pointer-only: a press leaves the keys with the program.
		cx.on(el, EventKind::PointerDown, |_: &mut State, _ui, ev| {
			if ev.button == PointerButton::Primary {
				ev.keep_focus();
			}
		});
		let id = node.id().to_owned();
		cx.on(el, EventKind::Click, move |st: &mut State, ui, ev: &mut Event| {
			click(st, ui, ev, &id, el);
		});
	}
	if !pass.props {
		return;
	}
	let p = Props(node.props());
	let model = Model::read(p);
	let ui = &mut *cx.ui;
	ui.set_attr(el, "data-variant", model.variant.name());
	if model.variant == Variant::More {
		ui.remove_attr(el, "role");
	} else {
		ui.set_attr(el, "role", "navigation");
	}
	// The common `aria` prop names it when given (set before kinds render).
	if p.str("aria").is_none() {
		if model.variant == Variant::More {
			ui.remove_attr(el, "aria-label");
		} else {
			ui.set_attr(el, "aria-label", tr!("pager.pagination"));
		}
	}
	if model.loading {
		ui.set_attr(el, "aria-busy", "true");
	} else {
		ui.remove_attr(el, "aria-busy");
	}
	let pg = m.state::<Pager>();
	// The program's page wins when it changes; the user's click holds until.
	if pass.first || model.page != pg.model.page {
		pg.page = model.page;
	}
	pg.page = model.clamp(pg.page);
	pg.model = model;
	draw(ui, el, pg);
}

/// A click inside pager `id` (element `root`): a step or pill pages, the
/// more row asks for more; anything else is left to bubble.
fn click<A: 'static>(st: &mut State, ui: &mut Ui<A>, ev: &mut Event, id: &str, root: NodeId) {
	let hit = ui
		.inclusive_ancestors(ev.target)
		.take_while(|&n| n != root)
		.find(|&n| ui.attr(n, "data-go").is_some() || ui.attr(n, "data-act").is_some());
	let Some(hit) = hit else {
		return;
	};
	ev.stop();
	if !st.host.listens {
		return;
	}
	if ui.attr(hit, "data-act").is_some() {
		st.event(json!({ "ev": "action", "id": id, "act": "more" }));
		return;
	}
	let to = ui
		.attr(hit, "data-go")
		.and_then(|v| v.text())
		.and_then(|v| v.parse::<usize>().ok());
	if let Some(to) = to {
		go(st, ui, id, to);
	}
}

/// Shows page `to` of pager `id` at once and tells the program.
fn go<A: 'static>(st: &mut State, ui: &mut Ui<A>, id: &str, to: usize) {
	let Some(m) = st.nodes.get_mut(id) else {
		return;
	};
	let el = m.el;
	let pg = m.state::<Pager>();
	let to = pg.model.clamp(to);
	if to == pg.page {
		return;
	}
	pg.page = to;
	draw(ui, el, pg);
	st.event(json!({ "ev": "change", "id": id, "value": to }));
	st.dirty = true;
}

/// Draws `pg` into pager element `el`, building the variant's skeleton when
/// it changed.
fn draw<A: 'static>(ui: &mut Ui<A>, el: NodeId, pg: &mut Pager) {
	let variant = pg.model.variant;
	if pg.dom.built != Some(variant) {
		ui.clear_children(el);
		pg.dom = Dom { built: Some(variant), ..Dom::default() };
		match variant {
			Variant::Range => {
				pg.dom.range = Some(span(ui, el, "sf-pager-range"));
				let steps = span(ui, el, "sf-pager-steps");
				pg.dom.prev = Some(step(ui, steps, "prev", tr!("pager.previous_page")));
				let sep = span(ui, steps, "sf-pager-sep");
				ui.set_attr(sep, "aria-hidden", "true");
				pg.dom.next = Some(step(ui, steps, "next", tr!("pager.next_page")));
			},
			Variant::Pages => {
				pg.dom.prev = Some(step(ui, el, "prev", tr!("pager.previous_page")));
				pg.dom.list = Some(span(ui, el, "sf-pager-list"));
				pg.dom.next = Some(step(ui, el, "next", tr!("pager.next_page")));
			},
			Variant::More => {},
		}
	}
	let page = pg.page;
	let last = pg.model.last();
	if let Some(range) = pg.dom.range {
		draw_range(ui, range, &pg.model, page);
	}
	if let Some(list) = pg.dom.list {
		draw_pages(ui, list, &mut pg.dom.slots, &pg.model, page);
	}
	if let Some(prev) = pg.dom.prev {
		arm(ui, prev, (page > 1).then(|| page - 1));
	}
	if let Some(next) = pg.dom.next {
		arm(ui, next, (page < last).then(|| page + 1));
	}
	if variant == Variant::More {
		draw_more(ui, el, &pg.model, page);
	}
}

/// The `range` text, then the spinner while loading (after it, so the
/// numbers stay put).
fn draw_range<A: 'static>(ui: &mut Ui<A>, range: NodeId, m: &Model, page: usize) {
	ui.clear_children(range);
	let (pre, cur, of) = range_text(m, page);
	for (class, text) in [("pre", pre.as_ref()), ("cur", cur.as_str()), ("of", of.as_str())] {
		if !text.is_empty() {
			let s = span(ui, range, class);
			ui.append_text(s, text);
		}
	}
	if m.loading {
		orbit(ui, range);
	}
}

/// The `pages` slots at `page`, reusing `slots`' elements in place so the
/// current pill's tint moves between them.
fn draw_pages<A: 'static>(
	ui: &mut Ui<A>,
	list: NodeId,
	slots: &mut Vec<NodeId>,
	m: &Model,
	page: usize,
) {
	let last = m.last();
	let shown = window(page, last);
	// Every slot as wide as the widest number (the sheet's `data-w` widths).
	ui.set_attr(list, "data-w", group(last).len().to_string());
	while slots.len() < shown.len() {
		slots.push(span(ui, list, "sf-pager-pg"));
	}
	while slots.len() > shown.len() {
		if let Some(el) = slots.pop() {
			ui.remove(el);
		}
	}
	for (&el, slot) in slots.iter().zip(&shown) {
		ui.clear_children(el);
		match *slot {
			Slot::Gap => {
				for class in ["on", "busy"] {
					ui.toggle_class(el, class, false);
				}
				ui.add_class(el, "gap");
				for attr in ["role", "aria-label", "aria-current", "data-go"] {
					ui.remove_attr(el, attr);
				}
				ui.set_attr(el, "aria-hidden", "true");
				ui.append_text(el, "…");
			},
			Slot::Page(n) => {
				let on = n == page;
				ui.remove_class(el, "gap");
				ui.remove_attr(el, "aria-hidden");
				ui.toggle_class(el, "on", on);
				ui.toggle_class(el, "busy", on && m.loading);
				ui.set_attr(el, "role", "button");
				ui.set_attr(el, "aria-label", tr!("pager.page_number", number = n));
				if on {
					ui.set_attr(el, "aria-current", "page");
					ui.remove_attr(el, "data-go");
				} else {
					ui.remove_attr(el, "aria-current");
					ui.set_attr(el, "data-go", n.to_string());
				}
				let num = span(ui, el, "n");
				ui.append_text(num, &group(n));
				if on && m.loading {
					orbit(ui, el);
				}
			},
		}
	}
}

/// The `more` row at `page` pages loaded: the button and what is left, or
/// the end.
fn draw_more<A: 'static>(ui: &mut Ui<A>, el: NodeId, m: &Model, page: usize) {
	ui.clear_children(el);
	let noun = m.noun();
	let per = m.per();
	let left_items = m
		.total
		.zip(per)
		.map(|(total, per)| total.saturating_sub(page.saturating_mul(per)));
	let left_pages = m.pages.map(|pages| pages.saturating_sub(page));
	if left_items.or(left_pages) == Some(0) {
		let done = span(ui, el, "sf-pager-done");
		let text = match m.total {
			Some(total) => {
				tr!("pager.all_noun_shown", count = total, digits = group(total), noun = noun.as_str())
			},
			None => tr!("pager.all_shown").into_owned(),
		};
		ui.append_text(done, &text);
		return;
	}
	let more = span(ui, el, "sf-pager-more");
	ui.set_attr(more, "role", "button");
	let ic = span(ui, more, "sf-pager-ic");
	ui.set_attr(ic, "aria-hidden", "true");
	if m.loading {
		ui.add_class(more, "busy");
		ui.set_attr(more, "aria-disabled", "true");
		orbit(ui, ic);
	} else {
		ui.set_attr(more, "data-act", "more");
		chips::append_icon(ui, ic, Icon::Chev);
	}
	let text = if m.loading {
		tr!("pager.loading").into_owned()
	} else {
		per.map_or_else(
			|| tr!("pager.show_more", noun = noun.as_str()),
			|per| {
				let n = left_items.map_or(per, |left| per.min(left));
				tr!("pager.show_count", count = n, digits = group(n), noun = noun.as_str())
			},
		)
	};
	let t = span(ui, more, "t");
	ui.append_text(t, &text);
	let left = left_items
		.map(|n| tr!("pager.items_left", count = n, digits = group(n)))
		.or_else(|| left_pages.map(|n| tr!("pager.pages_left", count = n, digits = group(n))));
	if let Some(left) = left {
		let row = span(ui, el, "sf-pager-left");
		let dot = span(ui, row, "dot");
		ui.set_attr(dot, "aria-hidden", "true");
		ui.append_text(dot, "·");
		ui.append_text(row, &left);
	}
}

/// Appends a ‹ or › step (`class` `prev` or `next`) to `parent`.
fn step<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	class: &str,
	label: std::borrow::Cow<'static, str>,
) -> NodeId {
	let el = span(ui, parent, "sf-pager-step");
	ui.add_class(el, class);
	ui.set_attr(el, "role", "button");
	ui.set_attr(el, "aria-label", label);
	chips::append_icon(ui, el, Icon::ChevR);
	el
}

/// Enables step `el` to go to page `to`, or disables it at a bound.
fn arm<A: 'static>(ui: &mut Ui<A>, el: NodeId, to: Option<usize>) {
	ui.toggle_class(el, "off", to.is_none());
	if let Some(to) = to {
		ui.set_attr(el, "data-go", to.to_string());
		ui.remove_attr(el, "aria-disabled");
	} else {
		ui.remove_attr(el, "data-go");
		ui.set_attr(el, "aria-disabled", "true");
	}
}

/// Appends the turning ring (`span.sf-orbit > i`) to `parent`.
fn orbit<A: 'static>(ui: &mut Ui<A>, parent: NodeId) {
	let ring = span(ui, parent, "sf-orbit");
	ui.set_attr(ring, "aria-hidden", "true");
	let dot = ui.create(Tag::I);
	ui.append(ring, dot);
}

/// Appends a `span.<class>` to `parent`.
fn span<A: 'static>(ui: &mut Ui<A>, parent: NodeId, class: &str) -> NodeId {
	let el = ui.create(Tag::Span);
	ui.add_class(el, class);
	ui.append(parent, el);
	el
}

#[cfg(test)]
mod tests {
	use super::*;

	/// `window` as text, gaps as `…`.
	fn shown(page: usize, last: usize) -> String {
		window(page, last)
			.iter()
			.map(|s| match s {
				Slot::Page(n) => n.to_string(),
				Slot::Gap => "…".to_owned(),
			})
			.collect::<Vec<_>>()
			.join(" ")
	}

	#[test]
	fn the_window_keeps_seven_slots() {
		assert_eq!(shown(1, 1), "1");
		assert_eq!(shown(3, 7), "1 2 3 4 5 6 7");
		assert_eq!(shown(3, 26), "1 2 3 4 5 … 26");
		assert_eq!(shown(5, 26), "1 … 4 5 6 … 26");
		assert_eq!(shown(23, 26), "1 … 22 23 24 25 26");
		assert_eq!(shown(26, 26), "1 … 22 23 24 25 26");
		assert_eq!(shown(5, 8), "1 … 4 5 6 7 8");
	}

	#[test]
	fn counts_group_by_thousands() {
		assert_eq!(group(0), "0");
		assert_eq!(group(312), "312");
		assert_eq!(group(1_048_576), "1,048,576");
	}
}
