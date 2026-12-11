//! The fit pass and what follows layout: reveals, scroll requests, focus,
//! clip fades and the fits of measured kinds (see the module docs).

use super::*;

/// Limit list viewports, not their data. Measure the pane before Summon's clip:
/// opening a menu must not itself switch the menu to a different row budget.
pub(super) fn fit_popup_rows<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let layer = cx.st.regions[2];
	let rows = if cx.env.phone || cx.st.look.skin.is_none() || cx.ui.children(layer).is_empty() {
		None
	} else {
		let pane = if cx.env.compact {
			cx.ui.closest(layer, ".tv").unwrap_or(layer)
		} else {
			layer
		};
		let size = cx.ui.box_size(pane) / cx.st.zoom;
		if size.h <= 420.0 || size.w <= 480.0 {
			Some(2)
		} else if cx.env.compact || size.w <= 800.0 || size.h <= 540.0 {
			Some(3)
		} else {
			None
		}
	};
	if rows == cx.st.popup_rows {
		return false;
	}
	cx.st.popup_rows = rows;
	cx.ui.toggle_class(layer, "sf-short-list", rows.is_some());
	if let Some(rows) = rows {
		cx.ui.style(layer).var("--sf-popup-rows", f32::from(rows));
	} else {
		cx.ui.style(layer).clear_var("--sf-popup-rows");
	}
	true
}

/// Redraws the nodes whose focus changed (editors show their caret).
pub(super) fn refocus<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let focus = cx.doc().focus().map(str::to_owned);
	if focus == cx.st.editing.focus {
		return false;
	}
	let old = std::mem::replace(&mut cx.st.editing.focus, focus.clone());
	cx.st.editing.focus_moved = focus.is_some();
	for id in [old, focus].into_iter().flatten() {
		let Some(node) = cx.doc().get(&id) else {
			continue;
		};
		let Some(mut m) = cx.st.nodes.remove(&id) else {
			continue;
		};
		kinds::render(cx, node, &mut m, Pass { first: false, props: true });
		cx.st.nodes.insert(id, m);
	}
	true
}

/// Handles a new `reveal` request: lists scroll their own item; for a
/// node in `main`, the work fold first shows the step holding it
/// ([`fold::open`]), then a page scrolls its own `main` and the host scrolls
/// the pane for the others; a node in `dock` or `layer` (a sheet's section)
/// scrolls the containers it sits in, the pane staying put. True when the
/// fold changed the DOM.
pub(super) fn reveal<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let surface = cx.surface;
	let Some(r) = surface.reveal() else {
		return false;
	};
	if r.serial <= cx.st.scrolling.revealed {
		return false;
	}
	cx.st.scrolling.revealed = r.serial;
	let doc = cx.doc();
	let (mut listed, mut in_main) = (false, false);
	// The node and its ancestors under `main`.
	let mut chain = vec![r.id.as_str()];
	let mut at = doc.get(&r.id).and_then(Node::parent);
	while let Some(parent) = at {
		let Some(node) = doc.get(parent) else { break };
		if !listed
			&& node.kind() == Kind::List
			&& let Some(mut m) = cx.st.nodes.remove(parent)
		{
			kinds::list::reveal(cx, node, &mut m, &r.id, r.at);
			cx.st.nodes.insert(parent.to_owned(), m);
			listed = true;
		}
		in_main |= parent == "main";
		if !in_main {
			chain.push(parent);
		}
		at = node.parent();
	}
	let unfolded = in_main && fold::open(cx.ui, cx.st, &chain);
	let block = match r.at {
		RevealAt::Start => ScrollBlock::Start,
		RevealAt::End => ScrollBlock::End,
		RevealAt::Nearest => ScrollBlock::Nearest,
	};
	if !in_main {
		if let Some(el) = cx.st.nodes.get(&r.id).map(|m| m.el) {
			cx.ui.scroll_into_view(el, block);
		}
		return false;
	}
	if cx.env.surfaces.covers(surface) {
		cx.st.scrolling.pin = Some(Pin::Node(r.id.clone(), block));
	} else {
		cx.st
			.out
			.push(Output::Reveal { id: r.id.clone(), span: None, at: r.at });
	}
	unfolded
}

/// Brings the node the focus moved to into view, after the fits so heights
/// are current, as a `reveal` to `nearest` would: a field the program
/// focuses below the fold of a form or a sheet scrolls into it. Only inside
/// a scroll view of `dock` or `layer`, so the composer and what sits beside
/// it never move, and the pane stays put; a node in `main` is the host's to
/// scroll.
pub(super) fn reveal_focus<A: HasUi>(cx: &mut Cx<'_, A>) {
	if !std::mem::take(&mut cx.st.editing.focus_moved) {
		return;
	}
	let focused = cx
		.st
		.editing
		.focus
		.as_ref()
		.and_then(|id| cx.st.nodes.get(id));
	let Some(el) = focused.map(|m| m.el) else {
		return;
	};
	let regions = cx.st.regions;
	let mut scrolls = false;
	let region = cx.ui.inclusive_ancestors(el).skip(1).find(|&at| {
		if regions.contains(&at) {
			return true;
		}
		scrolls |= cx.ui.user_scrollable(at)[1];
		false
	});
	if scrolls && region.is_some_and(|region| region != regions[0]) {
		cx.ui.scroll_into_view(el, ScrollBlock::Nearest);
	}
}

/// Handles a new `scroll` request, after the fits so heights are current:
/// moves the nearest scroll container at or above the node (an `ansi`
/// block that scrolls itself, a list, a picker pane, a screen surface's
/// `main`) by a line, a page less a line, or to an end. The scroll event it
/// queues lets a following `ansi` block unpin or, at the end, follow again.
/// An inline surface's `main` scrolls with the pane, which the program
/// doesn't drive.
pub(super) fn scroll<A: HasUi>(cx: &mut Cx<'_, A>) {
	let request = cx.surface.scroll();
	let serial = request.map_or_default(|s| s.serial);
	let Some(handled) = cx.st.scrolling.scrolled.replace(serial) else {
		return;
	};
	let Some(s) = request.filter(|s| s.serial > handled) else {
		return;
	};
	// Key repeat between two syncs: every step since the last one handled.
	let steps = (s.serial - handled).min(s.steps);
	let (id, by) = (s.id.clone(), s.by);
	// From the node's slot: a `scroll` node scrolls the view inside it.
	let Some(mut at) = cx.st.nodes.get(&id).map(|m| m.slot.unwrap_or(m.el)) else {
		return;
	};
	let scroller = loop {
		let scrolls = matches!(
			cx.ui.node(at).style().computed.keyword(Property::OverflowY),
			Some(Keyword::Auto | Keyword::Scroll)
		);
		if scrolls && cx.ui.max_scroll(at)[1] > 0.5 {
			break at;
		}
		if cx.st.regions.contains(&at) {
			return;
		}
		match cx.ui.parent(at) {
			Some(parent) => at = parent,
			None => return,
		}
	};
	let (left, top) = {
		let s = cx.ui.node(scroller).scroll;
		(s.x, s.y)
	};
	let line = cx.st.line_css().max(1.0);
	let page = (cx.ui.client_size(scroller).h - line).max(line);
	#[expect(clippy::cast_precision_loss, reason = "a handful of key presses")]
	let steps = steps as f32;
	let to = match by {
		ScrollBy::LineUp => top - line * steps,
		ScrollBy::LineDown => top + line * steps,
		ScrollBy::PageUp => top - page * steps,
		ScrollBy::PageDown => top + page * steps,
		ScrollBy::Start => 0.0,
		ScrollBy::End => cx.ui.max_scroll(scroller)[1],
	};
	if scroller == cx.st.regions[0] {
		cx.st.scrolling.pin = None;
	}
	cx.ui.scroll_to(scroller, left, to, ScrollBehavior::Instant);
}

/// Scrolls a screen surface's `main` to its pinned `reveal` node once it
/// is drawn, after the fits, and lets it go: scroll anchoring holds it in
/// view as blocks above it settle to their heights.
///
/// Until then, while `main`'s window leaves the node's block out, scrolls
/// to the block's place as the engine holds it
/// ([`stencil_ui::Document::reveal_item`]) for the next layout to mount,
/// again after every fit: the blocks a seek mounts trade their estimated
/// heights for measured ones while anchoring holds the line above them,
/// moving the block away from where it was sought (on a long session, past
/// the window). A node gone from the document, or not drawn by its mounted
/// block, lets go.
pub(super) fn repin<A: HasUi>(cx: &mut Cx<'_, A>) {
	let Some(pin) = cx.st.scrolling.pin.take() else {
		return;
	};
	let node = |id: &str| cx.st.nodes.get(id).map(|m| m.el);
	let (id, el, block) = match &pin {
		Pin::Node(id, block) => (id.as_str(), node(id), *block),
		Pin::RewindPick => {
			let Some(id) = cx.st.chrome.rewind.picked.as_deref() else {
				return;
			};
			let (id, el) = fold::picked_line(cx.st).unwrap_or_else(|| (id, node(id)));
			(id, el.filter(|&el| cx.ui.is_attached(el)), ScrollBlock::Nearest)
		},
	};
	if let Some(el) = el {
		cx.ui.scroll_into_view(el, block);
		return;
	}
	let main = cx.st.regions[0];
	let Some(index) = State::block_index(cx.doc(), id) else {
		return;
	};
	if cx.ui.mounted_items(main).contains(&index) {
		return;
	}
	cx.ui.reveal_item(main, index, block);
	cx.st.scrolling.pin = Some(pin);
}

/// Takes `main`'s spacing ([`spacing`]) and width from the layout as it
/// is; true when either changed since its extents were taken (a reflow:
/// [`blocks`] estimates the blocks never laid out again).
pub(super) fn respace<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let main = cx.st.regions[0];
	let spacing = spacing(cx.ui, main);
	let width = cx.ui.node(main).layout().width;
	let reflow = cx.st.transcript.spacing != spacing || cx.st.transcript.flow != width;
	cx.st.transcript.spacing = spacing;
	cx.st.transcript.flow = width;
	reflow
}

/// `main`'s resolved row gap and content top (px), after layout.
pub(super) fn spacing<A: 'static>(ui: &Ui<A>, main: NodeId) -> (f32, f32) {
	let main = ui.node(main);
	(
		main.style().computed.px(Property::RowGap, 0.0),
		main.layout().border.top + main.layout().padding.top,
	)
}

/// Runs pending fits; true only when they changed the rendered document.
pub(super) fn fit_pass<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	// The blocks just mounted, the bar's fit and a reveal wrote: the
	// triggers below read the layout with them in.
	cx.ui.flush_layout();
	let widths = cx.st.regions.map(|el| cx.ui.box_size(el).w);
	let resized = widths != cx.st.fit.widths;
	cx.st.fit.widths = widths;
	let regions = cx.st.regions;
	let mut layout = regions.map(|el| cx.ui.layout_revision(el));
	let placement = cx.ui.placement_epoch();
	// No box in any region moved since the last pass left the fitters
	// fitted: only those watching their box, scrolling, rows or every pass
	// can be due (a box size is compared with the one the last check took).
	let still = !resized && cx.st.fit.layout == Some(layout);
	// No layout pass, scroll or viewport change since the last pass: no
	// box's visible interval or box size moved, so skip ancestor walks.
	let same_placement = still && cx.st.fit.placement == Some(placement);
	// A fitter registered while the fits run clears it again.
	cx.st.fit.layout = Some(layout);
	cx.st.fit.placement = Some(placement);
	let mut due = std::mem::take(&mut cx.st.refit);
	due.append(&mut cx.st.fit.due);
	let ui = &*cx.ui;
	for (id, when) in &cx.st.fit.fitters {
		if same_placement && !when.always && when.items.is_none() {
			continue;
		}
		if still && !when.box_size && !when.scroll && !when.always && when.items.is_none() {
			continue;
		}
		let mut m = cx.st.nodes.get_mut(id);
		let laid_out = m
			.as_ref()
			.is_some_and(|m| ui.layout_revision(m.el) != m.layout);
		let region_moved = when.regions
			&& m
				.as_ref()
				.is_some_and(|m| [layout[1], layout[2]] != m.region_rev);
		// Taken on every pass, so a size is compared with the last one seen
		// even when another trigger runs the fit.
		let boxed = !same_placement
			&& when.box_size
			&& m.as_mut().is_some_and(|m| {
				let size = ui.box_size(m.el);
				std::mem::replace(&mut m.size, size) != size
			});
		let scrolled = !same_placement
			&& when.scroll
			&& m.as_mut().is_some_and(|m| {
				let sight = ui.visible_part(m.el);
				std::mem::replace(&mut m.sight, sight) != sight
			});
		let windowed = when.items.is_some_and(|c| {
			let revision = ui.items_revision(c);
			let moved = m
				.as_mut()
				.is_some_and(|m| std::mem::replace(&mut m.items, revision) != revision);
			moved || ui.items_pending(c)
		});
		if laid_out
			|| region_moved
			|| boxed
			|| scrolled
			|| windowed
			|| (resized && when.resize)
			|| when.always
		{
			due.push(id.clone());
		}
	}
	let before = cx.ui.generation();
	// A fit can expose skipped descendants without changing the region or
	// exact visible interval. Drain their layout revisions in this batch,
	// deepest first. Cap oscillating fits; queued work wakes the next frame.
	for round in 0..FIT_ROUNDS {
		// Each level ends laid out, and nothing is written past the last.
		run_fits(cx, &due);
		// Every fitter was fitted to `layout`: when no region's layout moved
		// and none registered, none of theirs did.
		let now = regions.map(|el| cx.ui.layout_revision(el));
		if cx.ui.needs_flush() || now != layout || cx.st.fit.layout.is_none() {
			layout = now;
			cx.st.fit.placement = None;
			for (id, when) in &cx.st.fit.fitters {
				if cx.st.nodes.get(id).is_some_and(|m| {
					cx.ui.layout_revision(m.el) != m.layout
						|| (when.regions && [now[1], now[2]] != m.region_rev)
				}) {
					cx.st.refit.push(id.clone());
				}
			}
		}
		if round + 1 == FIT_ROUNDS || cx.st.refit.is_empty() {
			break;
		}
		due = std::mem::take(&mut cx.st.refit);
	}
	if cx.st.fit.layout.is_some() {
		let clean = !cx.ui.needs_flush();
		cx.st.fit.layout = clean.then_some(layout);
		if !clean || cx.ui.placement_epoch() != placement {
			cx.st.fit.placement = None;
		}
	}
	if !cx.st.refit.is_empty() {
		let now = cx.ui.now;
		cx.ui.wake_at(now);
	}
	cx.ui.generation() != before
}

/// Marks each `max.h`-bounded node whose content runs past its bound
/// `sf-clipped`, which fades its last lines out (`surface.css`): a cut then
/// reads as more below, not as a broken view. Forgets nodes no longer drawn.
pub(super) fn clip_fades<A: HasUi>(cx: &mut Cx<'_, A>) {
	if cx.st.fit.clips.is_empty() {
		return;
	}
	if cx.ui.needs_flush() {
		cx.ui.flush_layout();
	}
	let (ui, st) = (&mut *cx.ui, &mut *cx.st);
	st.fit.clips.retain(|id| {
		let Some(m) = st.nodes.get(id) else {
			return false;
		};
		let cut = ui.max_scroll(m.el)[1] > 0.5;
		ui.toggle_class(m.el, "sf-clipped", cut);
		true
	});
}

/// Fit rounds one [`fit_pass`] runs at most.
const FIT_ROUNDS: usize = 3;

/// Whether `kind` restores natural geometry in [`kinds::unfit`].
const fn has_unfit(kind: Kind) -> bool {
	matches!(kind, Kind::Text | Kind::Status | Kind::Breadcrumb)
}

/// Whether `kind` runs layout-dependent work in [`kinds::fit`].
const fn has_fit(kind: Kind) -> bool {
	matches!(
		kind,
		Kind::Card
			| Kind::Text
			| Kind::Diff
			| Kind::Code
			| Kind::Shell
			| Kind::Ansi
			| Kind::Rows
			| Kind::Kv
			| Kind::Table
			| Kind::Tree
			| Kind::Json
			| Kind::Md
			| Kind::Doc
			| Kind::Editor
			| Kind::Input
			| Kind::Status
			| Kind::Overlay
			| Kind::Picker
			| Kind::Effort
			| Kind::Prefs
			| Kind::Tool
			| Kind::Checklist
			| Kind::Chart
			| Kind::Breadcrumb
			| Kind::Nav
			| Kind::Skeleton
			| Kind::Select
			| Kind::Web
			| Kind::Col
			| Kind::Menu
			| Kind::Menubar
	)
}

/// Whether `kind` runs post-fit settling in [`kinds::settle`].
const fn has_settle(kind: Kind) -> bool {
	matches!(
		kind,
		Kind::Ansi
			| Kind::Rows
			| Kind::Editor
			| Kind::Input
			| Kind::Code
			| Kind::List
			| Kind::Tabs
			| Kind::Md
			| Kind::Scroll
	)
}

/// Runs the fits of `due` once each, deepest first.
fn run_fits<A: HasUi>(cx: &mut Cx<'_, A>, due: &[String]) {
	if due.is_empty() {
		return;
	}
	let doc = cx.doc();
	let mut seen = HashSet::default();
	let mut items = Vec::with_capacity(due.len());
	for id in due.iter().map(String::as_str) {
		if due.len() > 1 && !seen.insert(id) {
			continue;
		}
		let Some(m) = cx.st.nodes.get_mut(id) else {
			continue;
		};
		if !cx.ui.layout_ready(m.el) {
			// Placeholder geometry cannot fit content. Becoming laid out changes
			// this revision and schedules the callback with real dimensions.
			m.layout = cx.ui.layout_revision(m.el);
			continue;
		}
		let kind = m.kind;
		let mut depth = 0_usize;
		let mut at = doc.get(id).and_then(Node::parent);
		while let Some(parent) = at {
			depth += 1;
			at = doc.get(parent).and_then(Node::parent);
		}
		items.push((depth, kind, id));
	}
	if items.is_empty() {
		return;
	}
	// Deepest first (stable, so siblings keep their queue order): a card
	// measures its body only after the output inside it rewrapped, whatever
	// order the fitters map yields on a resize.
	items.sort_by_key(|(depth, ..)| std::cmp::Reverse(*depth));
	for level in items.chunk_by(|a, b| a.0 == b.0) {
		if level.iter().any(|(_, k, _)| has_unfit(*k)) {
			// Siblings read one layout: restore natural sizes together, measure,
			// then apply their fits before any parent reads their new geometry.
			for (_, k, id) in level {
				if has_unfit(*k) {
					with_mounted(cx, id, kinds::unfit);
				}
			}
			// Only when one restored something: the layout the fits measure is
			// otherwise the one the pass (or the level before) just flushed.
			if cx.ui.needs_flush() {
				cx.ui.flush_layout();
			}
		}
		for (_, k, id) in level {
			if has_fit(*k) {
				with_mounted(cx, id, kinds::fit);
			}
		}
		if level.iter().any(|(_, k, _)| has_settle(*k)) {
			// Every fitter observes its final output, not a transient natural size
			// restored by `unfit`. Stable writes must not schedule itself again.
			if cx.ui.needs_flush() {
				cx.ui.flush_layout();
			}
			for (_, k, id) in level {
				if has_settle(*k) {
					with_mounted(cx, id, kinds::settle);
				}
			}
		}
		if cx.ui.needs_flush() {
			cx.ui.flush_layout();
		}
		let region_rev =
			[cx.ui.layout_revision(cx.st.regions[1]), cx.ui.layout_revision(cx.st.regions[2])];
		for (_, _, id) in level {
			if let Some(m) = cx.st.nodes.get_mut(*id) {
				m.layout = cx.ui.layout_revision(m.el);
				m.region_rev = region_rev;
				// What the fit drew for, not what the pass began with: a
				// sibling's fit can push the node out of sight before the
				// host scrolls it back, which the pass-start reading equals.
				if m.fit.is_some_and(|when| when.scroll) {
					m.sight = cx.ui.visible_part(m.el);
				}
			}
		}
	}
}

/// Runs `f` on node `id` and its mounted state, when both exist.
pub fn with_mounted<A: HasUi>(
	cx: &mut Cx<'_, A>,
	id: &str,
	f: impl FnOnce(&mut Cx<'_, A>, &Node, &mut Mounted),
) {
	let Some(node) = cx.doc().get(id) else {
		return;
	};
	let Some((key, mut m)) = cx.st.nodes.remove_entry(id) else {
		return;
	};
	f(cx, node, &mut m);
	if let Some(when) = m.fit {
		cx.st.fitter(id, when);
	}
	cx.st.nodes.insert(key, m);
}
