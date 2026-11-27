//! After-layout fitting: width classes, column hiding, the virtual window, the
//! composer rise and keeping the selection in view.

use super::*;

// ---------------------------------------------------------------- fit

/// After layout: width classes, column hiding, the virtual window and the
/// selection kept in view.
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let Some(ps) = m.get::<PickerState>() else {
		return;
	};
	let Some(dom) = ps.dom else { return };
	let root = m.el;
	let doc = cx.doc();
	let composer = if ps.at_composer {
		view::composer(cx)
	} else {
		None
	};
	let caret = ps
		.anchor_caret
		.as_deref()
		.and_then(|id| cx.st.nodes.get(id))
		.and_then(|n| n.caret);
	let ui = &mut *cx.ui;
	let zoom = cx.st.zoom;
	if ui.frame_layout_pending() {
		ui.flush();
	}
	let ps = m.state::<PickerState>();
	if ps.at_composer {
		let composer = composer.filter(|&c| ui.contains(c) && ui.is_attached(c));
		let caret = caret.filter(|&c| ui.contains(c) && ui.is_attached(c));
		ui.toggle_class(root, "at-composer", composer.is_some());
		let want = if ps.fit_h > 0.0 {
			ps.fit_h.min(RISE_MAX_H)
		} else {
			RISE_MAX_H
		};
		let placed = composer.map(|c| Rise::of(ui, cx.st, c, want, caret));
		if placed != ps.placed {
			if let Some(r) = placed {
				ui.toggle_class(root, "drop", r.at == Toward::Below);
				ui.style(dom.sheet)
					.var("--pk-left", Length::Px(r.left))
					.var("--pk-w", Length::Px(r.width))
					.var("--pk-edge", Length::Px(r.edge))
					.var("--pk-room", Length::Px(r.room));
			}
			ps.placed = placed;
			ui.flush();
		}
	}
	// Widths in the region's CSS px, like the constants.
	let w = ui.box_size(dom.sheet).w / zoom;
	let widths = (w < SCOPES_MIN, ps.pv_side && w < PREVIEW_SIDE_MIN, w < PREVIEW_MIN);
	if widths != ps.widths {
		ps.widths = widths;
		ui.toggle_class(root, "narrow", widths.0);
		ui.toggle_class(root, "pv-below-auto", widths.1);
		ui.toggle_class(root, "pv-hide", widths.2);
		ui.flush();
	}
	// Fold the action bar while its buttons overflow; unfold once the width
	// they needed one level looser is back.
	let bar_w = ui.box_size(dom.bar).w / zoom;
	if bar_w > 0.0 {
		loop {
			let need = bar_need(ui, dom.bar) / zoom;
			let next = if need > bar_w + 0.5 {
				ps.fold
					.tighter()
					.inspect(|_| ps.fold_need[ps.fold as usize] = need)
			} else {
				ps.fold
					.looser()
					.filter(|l| bar_w >= ps.fold_need[*l as usize])
			};
			let Some(next) = next else { break };
			ps.fold = next;
			ps.fold.apply(ui, root);
			ui.flush();
		}
	}
	// Text columns take the room the label leaves; the lowest-priority
	// columns hide while it keeps too little for the rows' labels and tags.
	let kz = ps.kz(zoom);
	let list_px = ui.box_size(dom.list).w;
	let list_w = list_px / kz;
	// A phone's facts sit on the rows' second line, none hidden.
	let (widths, hidden) = if ps.phone.is_some() {
		(ps.columns.iter().map(|c| c.width).collect(), 0)
	} else if ps.columns.is_empty() {
		(Vec::new(), 0)
	} else {
		let label = ps.label_room(ui, list_px, kz);
		fit_columns(&ps.columns, list_w, label)
	};
	if widths != ps.fact_w {
		let mut style = ui.style(dom.sheet);
		for (i, w) in widths.iter().enumerate() {
			style.var(&format!("--pk-w{i}"), Length::Px(w.round()));
		}
		ps.fact_w = widths;
	}
	if hidden != ps.hidden {
		for i in 0..MAX_COLUMNS {
			ui.toggle_class(root, &format!("h{i}"), hidden & (1 << i) != 0);
		}
		ps.hidden = hidden;
	}
	// An md sheet is as tall as its chrome and rows (CSS caps it): a short
	// list is not a mostly empty sheet. While a query narrows the rows, and
	// once another scope or tab shows, it keeps its height, so typing or
	// switching does not make it jump.
	if ui.has_class(root, "sz-md") {
		if ui.frame_layout_pending() {
			ui.flush();
		}
		// The scroller's own extent is never under its height: measure the
		// rows' box and the scroller's padding around it instead.
		let chrome = ui.box_size(dom.sheet).h - ui.client_size(dom.scroll).h;
		let rows = ui.offset_in(dom.rows, dom.scroll)[1]
			+ ui.box_size(dom.rows).h
			+ ui.node(dom.scroll).layout().padding.bottom;
		// A rail shows every scope: the list is at least as tall as the rail
		// reaches below the list's top.
		let rows = if ui.has_class(root, "sc-rail") && !ui.has_class(dom.scopes, "sf-hidden") {
			let above = ui.rect(dom.scroll).y - ui.rect(dom.scopes).y;
			rows.max(ui.scroll_size(dom.scopes).h - above)
		} else {
			rows
		};
		let fit = ((chrome + rows) / zoom).ceil();
		let fit = if ps.filtering || ps.rescoped {
			fit.max(ps.fit_h)
		} else {
			fit
		};
		if (fit - ps.fit_h).abs() > 0.5 {
			ps.fit_h = fit;
			ui.style(dom.sheet).var("--pk-fit", Length::Px(fit));
			ui.flush();
		}
	}
	if ps.reveal {
		ps.reveal = false;
		if let Some(i) = ps.selected_index() {
			let y = ui.offset_in(dom.rows, dom.scroll)[1] + ui.item_top(dom.rows, i);
			let kz = ps.kz(zoom);
			let h = ps.entry_h(i) * kz;
			let (left, current) = {
				let s = ui.node(dom.scroll).scroll;
				(s.x, s.y)
			};
			let view_h = ui.client_size(dom.scroll).h;
			// Keep the sticky header's height clear above the row.
			let group = ps.density().group_h() * kz;
			let at = list::reveal_offset(y - group, h + group, current, view_h, RevealAt::Nearest);
			if (at - current).abs() > 0.5 {
				ui.scroll_to(dom.scroll, left, at.max(0.0), ScrollBehavior::Instant);
			}
		}
	}
	// The tab chips scroll inside the row's wrap (`div.pk-tabs-in`). A
	// column or row not shown (a narrow sheet folds the scopes into the
	// head) reveals its active one once it shows.
	let tabs = ui.children(dom.tabs).first().copied();
	for (due, scroller) in [(&mut ps.reveal_scope, Some(dom.scopes)), (&mut ps.reveal_tab, tabs)] {
		if let Some(scroller) = scroller
			&& *due
			&& ui.node(scroller).layout().has_box
		{
			*due = false;
			let on = ui
				.children(scroller)
				.iter()
				.copied()
				.find(|&c| ui.has_class(c, "on"));
			if let Some(on) = on {
				reveal_in(ui, scroller, on);
			}
		}
	}
	let focused = doc
		.children(node)
		.find(|kid| focused_section(kid))
		.and_then(|kid| cx.st.nodes.get(kid.id()))
		.map(|kid| kid.el);
	reveal_preview_focus(ui, dom, ps, focused);
	if let Some(ph) = &mut ps.phone
		&& picker_phone::fit(ui, cx.st, doc, ph, &ps.drawn)
	{
		cx.st.dirty = true;
	}
	if ps.fill(ui, &mut cx.st.clocks.timers, cx.env.now) {
		cx.st.dirty = true;
	}
}

/// Where a sheet anchored to the composer sits, in the layer's CSS px
/// ([`PickerState::placed`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Rise {
	/// Its left edge: the composer's ([`RISE_GAP`] in from it when covering
	/// it), inside the layer's margins.
	pub(super) left:  f32,
	/// Its width: [`RISE_WIDTH`] of the composer's, at least [`RISE_MIN_W`],
	/// within the layer.
	pub(super) width: f32,
	/// Its bottom edge's distance from the layer's bottom ([`RISE_GAP`] over
	/// the composer's top, or over its bottom when covering it), or, dropping,
	/// its top edge's from the layer's top (under the composer's bottom).
	pub(super) edge:  f32,
	/// The height it may take there.
	pub(super) room:  f32,
	/// Which way it goes.
	pub(super) at:    Toward,
}

/// Which way a sheet anchored to the composer goes ([`Rise::beside`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Toward {
	/// Up from the composer's top.
	Above,
	/// Down from the composer's bottom (`.drop`): too little room above and
	/// more below (a composer high in a fresh session).
	Below,
	/// Up from inside the composer's bottom edge, over the composer: neither
	/// side has room for a useful list (a tall draft, a short window).
	Over,
}

impl Rise {
	/// Where the sheet goes beside `composer` when `want` px tall
	/// ([`Rise::beside`]).
	fn of<A: 'static>(
		ui: &Ui<A>,
		st: &State,
		composer: NodeId,
		want: f32,
		caret: Option<NodeId>,
	) -> Self {
		let layer = st.regions[2];
		let (lr, cr) = (ui.rect_now(layer), ui.rect_now(composer));
		let zoom = st.zoom;
		let size = lr.size() / zoom;
		let composer =
			gfx::Rect::from_origin_size((cr.origin() - lr.origin()) / zoom, cr.size() / zoom);
		let caret_x = caret.map(|c| (ui.rect_now(c).x - lr.x) / zoom);
		Self::beside(size, composer, want, caret_x)
	}

	/// Where the sheet goes beside `composer` in a `layer` that size (CSS
	/// px) when `want` px tall: above; below when above is short of `want`
	/// and below has more room; over the composer when the side chosen
	/// offers less than [`RISE_MIN_H`] (or `want`, if less) and that gives
	/// more. When `caret_x` is given, shifts horizontally toward `caret_x - 16`
	/// clamped inside `[composer.x, composer.right() - width]`.
	pub(super) fn beside(
		layer: gfx::Size,
		composer: gfx::Rect,
		want: f32,
		caret_x: Option<f32>,
	) -> Self {
		let (top, bottom) = (composer.y, composer.bottom());
		let room = |span: f32| (span - 2.0 * RISE_GAP).max(0.0);
		let (above, below, over) = (room(top), room(layer.h - bottom), room(bottom));
		let (at, side) = if above < want && below > above {
			(Toward::Below, below)
		} else {
			(Toward::Above, above)
		};
		let at = if side < want.min(RISE_MIN_H) && over > side {
			Toward::Over
		} else {
			at
		};
		let (default_x, edge, room) = match at {
			Toward::Above => (composer.x, layer.h - top + RISE_GAP, above),
			Toward::Below => (composer.x, bottom + RISE_GAP, below),
			Toward::Over => (composer.x + RISE_GAP, layer.h - bottom + RISE_GAP, over),
		};
		let width = (composer.w * RISE_WIDTH)
			.max(RISE_MIN_W)
			.min(layer.w - 2.0 * RISE_GAP);
		let x = match caret_x {
			Some(cx) => {
				let max_left = (composer.x + composer.w - width).max(composer.x);
				(cx - 16.0).clamp(composer.x, max_left)
			},
			None => default_x,
		};
		let left = x.min(layer.w - RISE_GAP - width).max(RISE_GAP);
		Self { left, width, edge, room, at }
	}
}

/// Whether preview child `node` is the section the program's keys walk now:
/// `focused: true`, else omp's [`FOCUSED_SECTION`] role.
fn focused_section(node: &Node) -> bool {
	node
		.prop("focused")
		.and_then(Value::as_bool)
		.unwrap_or_else(|| Props(node.props()).str("role") == Some(FOCUSED_SECTION))
}

/// While the keys drive the preview, scrolls the pane to the section they
/// moved to (`focused`, the element of the child [`focused_section`] names),
/// once per move: a section below the fold (a long whole message first) is
/// otherwise focused out of sight. Wheel scrolling stays free. A preview
/// hidden (`pv-hide`, too narrow a sheet) has nothing to scroll: its section
/// is revealed once the preview shows again.
fn reveal_preview_focus<A: 'static>(
	ui: &mut Ui<A>,
	dom: Dom,
	ps: &mut PickerState,
	focused: Option<NodeId>,
) {
	let focused = focused.filter(|&section| {
		ui.has_class(dom.sheet, "f-preview") && ui.parent(section) == Some(dom.pv_slot)
	});
	if focused == ps.pv_focus {
		return;
	}
	// `display: none` keeps the sizes last laid out: only a box tells.
	if focused.is_some() && !ui.node(dom.pv).layout().has_box {
		return;
	}
	ps.pv_focus = focused;
	if let Some(section) = focused {
		reveal_in(ui, dom.pv, section);
	}
}

/// Scrolls `scroller` as little as needed to show its descendant `el` with
/// the scroller's padding around it. Unlike
/// [`stencil_ui::Document::scroll_into_view`], no scroller around it moves:
/// the pane under the sheet stays where it is.
fn reveal_in<A: 'static>(ui: &mut Ui<A>, scroller: NodeId, el: NodeId) {
	let l = ui.node(scroller).layout();
	let (border, pad) = (l.border, l.padding);
	let at = ui.offset_in(el, scroller);
	let (x, y) = (at.x, at.y);
	let size = ui.box_size(el);
	let view = ui.client_size(scroller);
	let current = ui.node(scroller).scroll;
	let max = ui.max_scroll(scroller);
	// Padding-box coordinates, which scroll offsets are in.
	let at = |start: f32, len: f32, axis: usize, view: f32| {
		list::reveal_offset(start, len, current[axis], view, RevealAt::Nearest).clamp(0.0, max[axis])
	};
	let next = [
		at(x - border.left - pad.left, size.w + pad.left + pad.right, 0, view.w),
		at(y - border.top - pad.top, size.h + pad.top + pad.bottom, 1, view.h),
	];
	if next
		.iter()
		.zip(current.to_array())
		.any(|(n, c)| (n - c).abs() > 0.5)
	{
		ui.scroll_to(scroller, next[0], next[1], ScrollBehavior::Instant);
	}
}
