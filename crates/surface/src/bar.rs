//! What gives way in omp's composer bar (`omp.composer.bar`) when it is
//! narrower than all it holds: whole items go, in a fixed order, rather than
//! each squeezing to a sliver or send running past the composer's edge.
//!
//! 1. The folder (the view's `.sf-place` deco). Its leading directories get
//!    only the room nothing else needs, ellipsized; the folder goes once its
//!    last directory no longer fits.
//! 2. The host's tags: the omp profile and the pull request (the view's
//!    `.sf-tags` deco).
//! 3. The generation rate (`omp.composer.rate`).
//! 4. The thinking level: the effort chip (`omp.composer.effort`) goes and its
//!    glyph leads the model chip in place of the model icon, as omp draws the
//!    two folded into one (`omp.composer.model.effort`), whichever way it was
//!    asked to. A click on the glyph runs the effort chip's action; the rest of
//!    the chip still opens the model picker.
//! 5. The session's spending (`omp.composer.usage`).
//! 6. The facts (`omp.composer.extras`), once not even one fits whole. Until
//!    then they take what room is left and drop by their own priorities
//!    ([`kinds::chrome`]), the last one standing ellipsized: every step before
//!    theirs is taken only once the items overflow with the facts down to their
//!    narrowest one ([`give`]), so a fact never outlasts the folder or the
//!    session's cost.
//!
//! Then the model's name ellipsizes. Send always stays.
//!
//! [`fit`] first checks whether the current layout shows everything whole.
//! Otherwise it measures the bar with every item back at its natural width
//! (`.sf-measure`: nothing shrinks, every fact shows, the folder is its last
//! directory, `.sf-leaf`) and takes steps until what is left fits, laying
//! out after each. A folder still there then gets its leading directories
//! back, capped (`max-width`) by what they overflow with every fact shown,
//! or stays its last directory while not even an ellipsized leading one
//! fits. It runs when the bar's
//! width or its node's subtree changed, or when a sync changed the view's
//! decos in it or how anything measures ([`Bar::due`]).
//!
//! The folded composer's caption (the view's `.sf-caption` deco, laid over
//! the bar) then gets the room up to the usage ([`end_caption`]), so a long
//! session name ellipsizes before it rather than running under it; with the
//! usage in it (a phone's pill while omp works), up to the dictation.
//!
//! DOM: an item gone carries `.sf-cut`; the merged glyph is a
//! `span.sf-deco.sf-effort[data-role=omp.composer.model.effort]` leading the
//! model chip; `--sf-caption-end` on the caption.

use stencil_i18n::tr;
use stencil_term::{Document, Kind, Node};
use stencil_ui::{
	Atom, Document as UiDocument, EventKind, NodeId, Tag,
	css::{Keyword, Length, Property},
};

use crate::{
	kinds::{self, effort},
	props::Props,
	view::{self, Cx},
};

/// A bar item that gives way.
#[derive(Clone, Copy)]
enum Item {
	/// One of the view's decos, by class.
	Deco(&'static str),
	/// One of omp's parts, by composer capability.
	Part(&'static str),
}

/// The bar's items in the order they give way.
const STEPS: [Item; 6] = [
	Item::Deco("sf-place"),
	Item::Deco("sf-tags"),
	Item::Part("rate"),
	Item::Part("effort"),
	Item::Part("usage"),
	Item::Part("extras"),
];
/// The step that merges the effort chip into the model chip.
const MERGE: usize = 3;
/// The usage's step.
const USAGE: usize = 4;
/// The facts' step, taken only when not one fact fits whole.
const FACTS: usize = 5;

/// The bar's fit, kept in the view's state.
#[derive(Default)]
pub struct Bar {
	/// A sync changed the view's decos in the bar or how its items measure
	/// (a new look): the next fit runs even if nothing else moved.
	pub due:     bool,
	/// The bar element last fitted, its width (px) and its node's subtree
	/// revision.
	fitted:      Option<(NodeId, f32, stencil_term::surface::EpochId)>,
	/// Measurement to consume on the next layout of this same subtree.
	trial:       Option<Trial>,
	/// The caption and its last written inset, in CSS px.
	caption_end: Option<(NodeId, Option<f32>)>,
	/// The effort glyph merged into the model chip, while drawn.
	merged:      Option<Merged>,
}

enum Trial {
	/// The remaining steps after an earlier cut (or all items at natural width).
	Cut { from: usize, merged: bool },
	/// Compare the full path with the space its last directory occupied.
	Place { leaf: f32 },
	/// Use the ordinary flex layout to end the caption and fit the facts.
	Caption,
}

pub(crate) fn fitting(st: &view::State) -> bool {
	st.composer.bar.trial.is_some()
}

/// The effort glyph leading the model chip once the effort chip gave way.
struct Merged {
	/// Its `span.sf-deco.sf-effort`.
	el:     NodeId,
	/// The effort chip's node, whose click it runs.
	effort: String,
	/// What it drew.
	glyph:  effort::Glyph,
}

/// Fits omp's composer bar to its width (see the module docs); true when the
/// DOM changed.
pub fn fit(cx: &mut Cx<'_>) -> bool {
	let doc = cx.doc();
	let bar = view::composer_bar(cx.st, doc)
		.filter(|n| Props(n.props()).bool("responsive").unwrap_or(true))
		.and_then(|n| Some((n, cx.st.nodes.get(n.id())?.el)));
	let Some((bar, el)) = bar else {
		let Some(m) = std::mem::take(&mut cx.st.composer.bar).merged else {
			return false;
		};
		if cx.ui.contains(m.el) {
			cx.ui.remove(m.el);
		}
		return true;
	};
	let width = cx.ui.box_size(el).w;
	let key = (el, width, doc.subtree_epoch(bar));
	let state = &mut cx.st.composer.bar;
	if width <= 0.0 {
		state.trial = None;
		state.fitted = None;
		return false;
	}
	let trial = if state.due || state.fitted != Some(key) {
		state.due = false;
		state.fitted = Some(key);
		state.trial = None;
		None
	} else {
		let Some(trial) = state.trial.take() else {
			return false;
		};
		Some(trial)
	};
	let before = cx.ui.generation();
	let drawn = |role: &str| {
		child(doc, bar, role)
			.and_then(|n| cx.st.nodes.get(n.id()))
			.map(|m| m.el)
	};
	let deco = |class: &str| {
		let class = Atom::new(class);
		cx.ui
			.children(el)
			.iter()
			.copied()
			.find(|&c| cx.ui.node(c).has_class(class))
	};
	let steps = STEPS.map(|item| match item {
		Item::Deco(class) => deco(class),
		Item::Part(part) => drawn(part),
	});
	let [place, ..] = steps;
	let extras = child(doc, bar, "extras");
	let cut = Atom::new("sf-cut");
	if let Some(trial) = trial {
		match trial {
			Trial::Cut { from, merged } => {
				let model = drawn("model");
				let effort = child(doc, bar, "effort");
				let give = extras.map_or(0.0, |x| give(cx, x, steps[FACTS]));
				cut_items(cx, el, steps, from, merged, model.zip(effort), give);
			},
			Trial::Place { leaf } => {
				if let Some(place) = place {
					fit_place(cx, el, place, leaf);
				}
				finish_measure(cx, el);
			},
			Trial::Caption => {
				end_caption(cx, bar, el, steps[USAGE]);
				if let Some(extras) = extras {
					cx.st.refit.push(extras.id().to_owned());
				}
			},
		}
		return cx.ui.generation() != before;
	}
	if !cx.ui.has_class(el, "sf-measure")
		&& cx.st.composer.bar.merged.is_none()
		&& extras.is_none_or(|n| n.kind() == Kind::Status)
		&& steps
			.iter()
			.flatten()
			.all(|&item| !cx.ui.node(item).has_class(cut))
		&& place.is_none_or(|place| {
			cx.ui
				.node(place)
				.style()
				.computed
				.is(Property::MaxWidth, Keyword::None)
		})
		&& fits_whole(cx.ui, el)
	{
		end_caption(cx, bar, el, steps[USAGE]);
		return cx.ui.generation() != before;
	}
	// Without items to give way there is nothing to measure.
	if extras.is_none() && cx.st.composer.bar.merged.is_none() && steps.iter().all(Option::is_none) {
		if cx.ui.has_class(el, "sf-measure") {
			finish_measure(cx, el);
		} else {
			end_caption(cx, bar, el, None);
		}
		return cx.ui.generation() != before;
	}
	// Everything back at its natural width.
	for &item in steps.iter().flatten() {
		if cx.ui.node(item).has_class(cut) {
			cx.ui.remove_class(item, "sf-cut");
		}
	}
	if let Some(place) = place {
		cx.ui.style(place).clear(Property::MaxWidth);
		cx.ui.add_class(place, "sf-leaf");
	}
	if let Some(m) = &cx.st.composer.bar.merged {
		cx.ui.add_class(m.el, "sf-cut");
	}
	if let Some(extras) = extras {
		view::with_mounted(cx, extras.id(), kinds::unfit);
	}
	cx.ui.add_class(el, "sf-measure");
	cx.st.composer.bar.trial = Some(Trial::Cut { from: 0, merged: false });
	cx.ui.generation() != before
}

/// Cut every item known to be necessary from this snapshot. Merging can
/// change the model width, so wait for its layout before deciding on usage.
fn cut_items(
	cx: &mut Cx<'_>,
	el: NodeId,
	steps: [Option<NodeId>; STEPS.len()],
	from: usize,
	mut merged: bool,
	pair: Option<(NodeId, &Node)>,
	give: f32,
) {
	let gap = cx.ui.node(el).style().computed.px(Property::ColumnGap, 0.0);
	let mut over = overflow(cx.ui, el) - give;
	let mut remaining = steps
		.into_iter()
		.enumerate()
		.skip(from)
		.filter_map(|(step, item)| item.map(|item| (step, item)))
		.peekable();
	while let Some((step, item)) = remaining.next() {
		if over <= SLACK {
			break;
		}
		let item_l = cx.ui.node(item).layout();
		let save = if item_l.has_box {
			item_l.width + item_l.margin.left + item_l.margin.right + gap
		} else {
			0.0
		};
		cx.ui.add_class(item, "sf-cut");
		if step == MERGE
			&& let Some((model, effort)) = pair
		{
			merged = merge(cx, model, effort);
		}
		over -= save;
		if remaining.peek().is_some() && (step == MERGE || over <= SLACK) {
			cx.st.composer.bar.trial = Some(Trial::Cut { from: step + 1, merged });
			return;
		}
	}
	if !merged
		&& let Some(m) = cx.st.composer.bar.merged.take()
		&& cx.ui.contains(m.el)
	{
		cx.ui.remove(m.el);
	}
	if let Some(place) = steps[0] {
		let leaf = cx.ui.box_size(place).w;
		cx.ui.remove_class(place, "sf-leaf");
		if !cx.ui.has_class(place, "sf-cut") {
			cx.st.composer.bar.trial = Some(Trial::Place { leaf });
			return;
		}
	}
	finish_measure(cx, el);
}

fn fit_place(cx: &mut Cx<'_>, el: NodeId, place: NodeId, leaf: f32) {
	let over = overflow(cx.ui, el);
	if over <= SLACK {
		return;
	}
	let room = cx.ui.box_size(place).w - over;
	// Ellipsized leading directories need an `…` and the `/`,
	// a mono cell each, beside the last one.
	let sep = cx
		.ui
		.children(place)
		.iter()
		.find(|&&c| cx.ui.has_class(c, "sf-place-sep"))
		.map_or(0.0, |&c| cx.ui.box_size(c).w);
	if room < leaf + 2.0 * sep {
		cx.ui.add_class(place, "sf-leaf");
	} else {
		let width = cx.st.css(room);
		cx.ui.style(place).set(Property::MaxWidth, width);
	}
}

fn finish_measure(cx: &mut Cx<'_>, el: NodeId) {
	cx.ui.remove_class(el, "sf-measure");
	cx.st.composer.bar.trial = Some(Trial::Caption);
}

/// The drawn dictation control (`omp.composer.dictation`) of bar `bar`.
fn dictation(cx: &Cx<'_>, bar: &Node) -> Option<NodeId> {
	cx.doc()
		.children(bar)
		.find(|n| Props(n.props()).str("role") == Some("omp.composer.dictation"))
		.and_then(|n| cx.st.nodes.get(n.id()))
		.map(|m| m.el)
}

/// Ends the folded caption in bar `el` where `usage` begins, or, while the
/// usage shows in the caption (composer.rs `sync_status`), where
/// `dictation` does, else at the bar's end: its `--sf-caption-end`, the CSS
/// px from the bar's right padding edge to that item's left edge. None while
/// the usage is cut or absent (the sheet's default). Read only after the
/// ordinary flex layout has replaced the natural-width measurement.
fn end_caption(cx: &mut Cx<'_>, bar: &Node, el: NodeId, usage: Option<NodeId>) {
	let caption_class = Atom::new("sf-caption");
	let Some(caption) = cx
		.ui
		.children(el)
		.iter()
		.copied()
		.find(|&c| cx.ui.node(c).has_class(caption_class))
	else {
		return;
	};
	let moved = usage.is_some_and(|u| cx.ui.parent(u) == Some(caption));
	let bound = if moved {
		dictation(cx, bar)
	} else {
		usage.filter(|&u| !cx.ui.has_class(u, "sf-cut"))
	};
	let end = match bound {
		Some(bound) => {
			let l = cx.ui.node(el).layout();
			let end = l.width - l.border.right - cx.ui.node(bound).layout().x;
			Some(cx.st.css(end.max(0.0)))
		},
		None if moved => Some(cx.st.css(cx.ui.node(el).layout().padding.right)),
		None => None,
	};
	if cx.st.composer.bar.caption_end == Some((caption, end)) {
		return;
	}
	cx.st.composer.bar.caption_end = Some((caption, end));
	let mut style = cx.ui.style(caption);
	if let Some(end) = end {
		style.var("--sf-caption-end", Length::Px(end));
	} else {
		style.clear_var("--sf-caption-end");
	}
}

/// The ordinary flex layout can hide overflow by shrinking the place or
/// facts. Reuse it only if even their unclipped text fits and no fact was
/// dropped; a bar's in-flow right edge alone cannot prove that.
fn fits_whole(ui: &UiDocument, bar: NodeId) -> bool {
	overflow(ui, bar) <= SLACK && shows_whole(ui, bar, Atom::new("sf-drop"))
}

/// Looks through flex items whose own boxes can fit while their contents
/// do not: a fact group aligned to the right can overflow to the left,
/// and the text layout may already show only an ellipsis.
fn shows_whole(ui: &UiDocument, el: NodeId, drop: Atom) -> bool {
	let l = ui.node(el).layout();
	let left = l.border.left + l.padding.left;
	let right = l.width - l.border.right - l.padding.right;
	l.scroll_width <= l.width - l.border.left - l.border.right + SLACK
		&& l
			.inline
			.iter()
			.chain(&l.anonymous)
			.all(|inline| inline.origin[0] + inline.paragraph.max_content <= right + SLACK)
		&& ui.children(el).iter().all(|&child| {
			let n = ui.node(child);
			if n.classes.contains(&drop) {
				return false;
			}
			let c = n.layout();
			!c.has_box
				|| n.style().computed.is(Property::Position, Keyword::Absolute)
				|| n.style().computed.is(Property::Position, Keyword::Fixed)
				|| (c.x >= left - SLACK
					&& c.x + c.width <= right + SLACK
					&& shows_whole(ui, child, drop))
		})
}

/// The child of `bar` with composer capability `part`.
fn child<'d>(doc: &'d Document, bar: &'d Node, part: &str) -> Option<&'d Node> {
	doc.children(bar)
		.find(|n| stencil_term::surface::part::composer(n) == Some(part))
}

/// How many px facts strip `extras` (drawn as `el`, measured whole) gives up
/// by dropping its facts down to its narrowest one; 0 without a fact.
fn give(cx: &Cx<'_>, extras: &Node, el: Option<NodeId>) -> f32 {
	let Some(el) = el else { return 0.0 };
	cx.doc()
		.children(extras)
		.filter(|n| n.kind() == Kind::Seg)
		.filter_map(|n| cx.st.nodes.get(n.id()))
		.map(|m| cx.ui.box_size(m.el).w)
		.reduce(f32::min)
		.map_or(0.0, |narrowest| cx.ui.box_size(el).w - narrowest)
}

/// Overflow (px) under [`SLACK`] counts as fitting: layout widths are
/// fractional.
const SLACK: f32 = 0.5;

/// How far bar `el`'s items in flow reach past its content box's right edge
/// (px, 0 or less when they fit; exact while they overflow, as no free space
/// is left to spread).
fn overflow(ui: &UiDocument, el: NodeId) -> f32 {
	let l = ui.node(el).layout();
	let right = l.width - l.border.right - l.padding.right;
	ui.children(el)
		.iter()
		.map(|&c| ui.node(c))
		.filter(|n| {
			n.layout().has_box && !n.style().computed.is(Property::Position, Keyword::Absolute)
		})
		.map(|n| n.layout().x + n.layout().width - right)
		.fold(f32::NEG_INFINITY, f32::max)
}

/// Leads model chip `model` with effort chip `effort`'s glyph at its level;
/// false when `effort` draws none (an omp that draws the level as a meter:
/// the chip just goes).
fn merge(cx: &mut Cx<'_>, model: NodeId, effort: &Node) -> bool {
	let doc = cx.doc();
	let Some(level) = doc
		.children(effort)
		.find(|n| n.kind() == Kind::Effort)
		.and_then(|n| Props(n.props()).str("level"))
	else {
		return false;
	};
	let mut m = match cx.st.composer.bar.merged.take() {
		Some(m) if cx.ui.contains(m.el) => m,
		_ => Merged { el: glyph(cx), effort: String::new(), glyph: effort::Glyph::default() },
	};
	let ui = &mut *cx.ui;
	let lead = ui
		.children(model)
		.iter()
		.copied()
		.find(|&c| ui.node(c).pseudo.is_none());
	if lead != Some(m.el) {
		ui.insert_before(model, m.el, lead);
	}
	match Props(effort.props()).str("title") {
		Some(title) => ui.set_attr(m.el, "title", title.to_owned()),
		None => ui.remove_attr(m.el, "title"),
	}
	effort::paint(ui, m.el, &mut m.glyph, level, false);
	ui.remove_class(m.el, "sf-cut");
	effort.id().clone_into(&mut m.effort);
	cx.st.composer.bar.merged = Some(m);
	true
}

/// A new merged glyph, styled as omp's folded one; a click on it runs the
/// effort chip's action ([`Merged::effort`]), not the model chip's.
fn glyph(cx: &mut Cx<'_>) -> NodeId {
	let el = cx.ui.create(Tag::Span);
	cx.ui.add_class(el, "sf-deco");
	cx.ui.add_class(el, "sf-effort");
	cx.ui.set_attr(el, "data-role", "omp.composer.model.effort");
	cx.ui.set_attr(el, "aria-label", tr!("bar.thinking_effort"));
	cx.on(el, EventKind::Click, |st, ui, ev| {
		let Some(id) = st.composer.bar.merged.as_ref().map(|m| m.effort.clone()) else {
			return;
		};
		if st.click(ui, &id, ev) {
			ev.stop();
		}
	});
	el
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_bar_that_fits_its_boxes_may_still_hide_or_truncate_facts() {
		let mut ui = UiDocument::new();
		let css = ".bar{display:flex;width:300px}
			.facts{flex:1 1 0;min-width:0;overflow:hidden}
			.fact{white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
			.sf-drop{display:none}.usage{flex:none;width:80px}";
		assert!(ui.add_sheet("bar.css", css).is_empty());
		let body = ui.body();
		let mut append = |parent, class| {
			let el = ui.create(Tag::Div);
			ui.add_class(el, class);
			ui.append(parent, el);
			el
		};
		let bar = append(body, "bar");
		let facts = append(bar, "facts");
		let fact = append(facts, "fact");
		append(bar, "usage");
		ui.append_text(fact, "87% cached");
		ui.update(ui.now);
		assert!(fits_whole(&ui, bar), "everything fits at its natural width");

		ui.style(bar).set(Property::Width, 81.0);
		ui.update(ui.now);
		assert!(overflow(&ui, bar) <= SLACK, "flex shrank the facts' box to fit");
		assert!(!fits_whole(&ui, bar), "an ellipsized fact needs measurement");

		ui.style(bar).set(Property::Width, 300.0);
		ui.add_class(fact, "sf-drop");
		ui.update(ui.now);
		assert!(!fits_whole(&ui, bar), "a hidden fact must be reconsidered");
		ui.remove_class(fact, "sf-drop");
		ui.update(ui.now);
		assert!(fits_whole(&ui, bar));
	}
}
