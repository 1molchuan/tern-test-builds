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
	let layer_w = ui.box_size(cx.st.regions[2]).w / zoom;
	if ps.layout == Layout::Tiles {
		fit_tiles(ui, root, dom, ps, layer_w, zoom);
	}
	if ps.at_composer {
		let composer = composer.filter(|&c| ui.contains(c) && ui.is_attached(c));
		let caret = caret.filter(|&c| ui.contains(c) && ui.is_attached(c));
		ui.toggle_class(root, "at-composer", composer.is_some());
		let want = if ps.hold_h > 0.0 {
			ps.hold_h.min(RISE_MAX_H)
		} else {
			RISE_MAX_H
		};
		// The scope bar stands between the sheet and its anchor.
		let want = if ps.barred {
			want + bar::HEIGHT + bar::SHEET_GAP
		} else {
			want
		};
		// Tiles are as wide as they need (CSS); a list takes the width the
		// rise gives it.
		let tiles_w = (ps.layout == Layout::Tiles).then(|| ui.box_size(dom.sheet).w / zoom);
		let reach = match (ps.barred, ps.up) {
			(false, _) => Reach::Anywhere,
			(true, false) => Reach::Beside,
			(true, true) => Reach::Above,
		};
		let placed = composer.map(|c| Rise::of(ui, cx.st, c, caret, want, tiles_w, reach));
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
		if ps.barred
			&& let Some(bar) = &mut ps.bar
		{
			if bar.moor(ui, placed) {
				ui.flush();
			}
			bar::fit(ui, bar, zoom);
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
	// once another scope or tab shows, a centered sheet keeps its height, so
	// typing or switching does not make it jump. A sheet anchored to the
	// composer hugs its rows (its edge by the composer stays, the height
	// eases) and is placed for the height held.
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
		ps.hold_h = if ps.filtering || ps.rescoped {
			fit.max(ps.hold_h)
		} else {
			fit
		};
		let fit = if ps.placed.is_some() { fit } else { ps.hold_h };
		if (fit - ps.fit_h).abs() > 0.5 {
			ps.fit_h = fit;
			ui.style(dom.sheet).var("--pk-fit", Length::Px(fit));
			ui.flush();
		}
	}
	if ps.aside {
		let kids = !node.children().is_empty();
		fit_aside(ui, root, dom, ps, layer_w, kids);
	}
	// Placed and sized, an anchored sheet and its bar glide after the caret
	// and their rows (`.moored`). Set only once this fit drew both, so the
	// first placement lands at once instead of gliding in from where the
	// unplaced sheet sat (the layer's edge).
	ui.toggle_class(root, "moored", ps.placed.is_some());
	// A list reading up keeps its selection by the bar as its height
	// changes (the pane resizes, the room above the composer shrinks).
	let view_h = ui.client_size(dom.scroll).h;
	if ps.up && (view_h - ps.view_h).abs() > 0.5 {
		ps.reveal = true;
	}
	ps.view_h = view_h;
	// A reveal scrolling the list leaves the rows mounted where it was
	// until the next layout: they are not the rows to ask for.
	let mut scrolled = false;
	if ps.reveal {
		ps.reveal = false;
		let (left, current) = {
			let s = ui.node(dom.scroll).scroll;
			(s.x, s.y)
		};
		let last = ps.entries.len().checked_sub(1);
		let at = match ps.selected_index() {
			// A list reading up shows its end by the bar, its padding too,
			// while the row by the bar (or none) is selected.
			i if ps.up && (i.is_none() || i == last) => Some(ui.scroll_size(dom.scroll).h - view_h),
			Some(i) => {
				let y = ui.offset_in(dom.rows, dom.scroll)[1] + ui.item_top(dom.rows, i);
				let kz = ps.kz(zoom);
				let h = ps.entry_h(i) * kz;
				// Keep the sticky header's height clear above the row.
				let group = ps.density().group_h() * kz;
				Some(list::reveal_offset(y - group, h + group, current, view_h, RevealAt::Nearest))
			},
			None => None,
		};
		if let Some(at) = at
			&& (at - current).abs() > 0.5
		{
			ui.scroll_to(dom.scroll, left, at.max(0.0), ScrollBehavior::Instant);
			ps.sticky(ui);
			scrolled = true;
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
	if !scrolled {
		ps.ask(cx.st);
	}
}

/// Folds `tiles` picker `ps`'s tiles a face tighter while they overflow the
/// widest sheet the layer (`layer_w` CSS px wide) holds, and back looser
/// once the room a looser face took is there ([`TileFace`]).
fn fit_tiles<A: 'static>(
	ui: &mut Ui<A>,
	root: NodeId,
	dom: Dom,
	ps: &mut PickerState,
	layer_w: f32,
	zoom: f32,
) {
	loop {
		let need = ui.scroll_size(dom.tiles).w / zoom;
		let chrome = (ui.box_size(dom.sheet).w - ui.client_size(dom.tiles).w) / zoom;
		let room = layer_w - 2.0 * RISE_GAP - chrome;
		let next = if need > room + 0.5 {
			let face = ps.face;
			face
				.tighter()
				.inspect(|_| ps.face_need[face as usize] = need)
		} else {
			ps.face
				.looser()
				.filter(|l| room >= ps.face_need[*l as usize])
		};
		let Some(next) = next else { break };
		ps.face = next;
		next.apply(ui, root);
		ui.flush();
	}
}

/// Where a sheet anchored to the composer or its caret sits, in the layer's
/// CSS px ([`PickerState::placed`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Rise {
	/// Its left edge: the composer's ([`RISE_GAP`] in from it when covering
	/// it) or [`CARET_INSET`] left of the caret, inside the layer's margins.
	pub(super) left:  f32,
	/// Its width ([`Rise::width`]; with a scope bar [`Rise::bar_width`]),
	/// within the layer.
	pub(super) width: f32,
	/// Its bottom edge's distance from the layer's bottom (over the
	/// composer's top or the caret's line, or over the composer's bottom when
	/// covering it), or, dropping, its top edge's from the layer's top (under
	/// the composer's bottom or the caret's line).
	pub(super) edge:  f32,
	/// The height it may take there.
	pub(super) room:  f32,
	/// Which way it goes.
	pub(super) at:    Toward,
}

/// Where a sheet anchored to the composer may go ([`Rise::of`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reach {
	/// By the caret while one is drawn, else beside the composer, over it
	/// when neither side has room ([`Rise::beside`]).
	Anywhere,
	/// Beside the composer, never over it: a sheet with a scope bar
	/// ([`Rise::clear_of`]).
	Beside,
	/// Above the composer, whatever room is there: a list reading up from
	/// its scope bar (`flow: "up"`).
	Above,
}

/// Which way a sheet anchored to the composer goes ([`Rise::beside`],
/// [`Rise::by_caret`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Toward {
	/// Up from the composer's top, or from the caret's line when the room
	/// under it is short.
	Above,
	/// Down (`.drop`): from the caret's line while the sheet fits under it;
	/// from the composer's bottom when above is short and below has more room
	/// (a composer high in a fresh session).
	Below,
	/// Up from inside the composer's bottom edge, over the composer: neither
	/// side has room for a useful list (a tall draft, a short window). Never
	/// a sheet with a scope bar ([`Rise::clear_of`]).
	Over,
}

impl Rise {
	/// Where the sheet goes when `want` px tall, `width` wide (else as wide as
	/// [`Rise::width`] makes it): by `caret` while one is drawn
	/// ([`Rise::by_caret`]), else beside `composer` ([`Rise::beside`]), as
	/// far as `reach` lets it. A sheet with a scope bar is always beside the
	/// composer and as wide ([`Rise::bar_width`]): the bar keeps its place as
	/// the draft's token and the caret move.
	fn of<A: 'static>(
		ui: &Ui<A>,
		st: &State,
		composer: NodeId,
		caret: Option<NodeId>,
		want: f32,
		width: Option<f32>,
		reach: Reach,
	) -> Self {
		let layer = st.regions[2];
		let (lr, mut cr) = (ui.rect_now(layer), ui.rect_now(composer));
		// The composer's top as drawn: a child riding over its edge (the
		// context meter) counts, so a sheet rising above clears it. Only the
		// top: a child easing inside the box (its rows fold) would push a
		// dropped sheet off the composer.
		let top = ui
			.children(composer)
			.iter()
			.map(|&c| ui.rect_now(c))
			.filter(|r| !r.is_empty())
			.fold(cr.y, |top, r| top.min(r.y));
		cr = gfx::Rect::new(cr.x, top, cr.w, cr.bottom() - top);
		let zoom = st.zoom;
		let size = lr.size() / zoom;
		let local = |r: gfx::Rect| {
			gfx::Rect::from_origin_size((r.origin() - lr.origin()) / zoom, r.size() / zoom)
		};
		let composer = local(cr);
		let width = width
			.unwrap_or_else(|| {
				if reach == Reach::Anywhere {
					Self::width(size, composer.w)
				} else {
					Self::bar_width(size, composer.w)
				}
			})
			.min(size.w - 2.0 * RISE_GAP);
		match (reach, caret) {
			(Reach::Anywhere, Some(k)) => Self::by_caret(size, local(ui.rect_now(k)), want, width),
			(Reach::Anywhere, None) => Self::beside(size, composer, want, width),
			(Reach::Beside, _) => Self::clear_of(size, composer, want, width),
			(Reach::Above, _) => {
				let above = (composer.y - 2.0 * RISE_GAP).max(0.0);
				Self::toward(size, composer, width, Toward::Above, above)
			},
		}
	}

	/// Where a sheet `width` wide goes beside `composer` in a `layer` that
	/// size (CSS px) when `want` px tall: above; below when above is short of
	/// `want` and below has more room; over the composer when the side chosen
	/// offers less than [`RISE_MIN_H`] (or `want`, if less) and that gives
	/// more.
	pub(super) fn beside(layer: gfx::Size, composer: gfx::Rect, want: f32, width: f32) -> Self {
		let rise = Self::clear_of(layer, composer, want, width);
		let over = (composer.bottom() - 2.0 * RISE_GAP).max(0.0);
		if rise.room < want.min(RISE_MIN_H) && over > rise.room {
			Self::toward(layer, composer, width, Toward::Over, over)
		} else {
			rise
		}
	}

	/// Where a sheet `width` wide goes beside `composer` in a `layer` that
	/// size (CSS px) when `want` px tall, never over it: above; below when
	/// above is short of `want` and below has more room. A sheet with a scope
	/// bar goes here: the draft the bar completes stays in sight and typed
	/// into, however few rows that leaves the list.
	pub(super) fn clear_of(layer: gfx::Size, composer: gfx::Rect, want: f32, width: f32) -> Self {
		let room = |span: f32| (span - 2.0 * RISE_GAP).max(0.0);
		let (above, below) = (room(composer.y), room(layer.h - composer.bottom()));
		if above < want && below > above {
			Self::toward(layer, composer, width, Toward::Below, below)
		} else {
			Self::toward(layer, composer, width, Toward::Above, above)
		}
	}

	/// The rise of a sheet `width` wide going `at` from `composer` in a
	/// `layer` that size, with `room` px there.
	fn toward(layer: gfx::Size, composer: gfx::Rect, width: f32, at: Toward, room: f32) -> Self {
		let (x, edge) = match at {
			Toward::Above => (composer.x, layer.h - composer.y + RISE_GAP),
			Toward::Below => (composer.x, composer.bottom() + RISE_GAP),
			Toward::Over => (composer.x + RISE_GAP, layer.h - composer.bottom() + RISE_GAP),
		};
		let left = x.min(layer.w - RISE_GAP - width).max(RISE_GAP);
		Self { left, width, edge, room, at }
	}

	/// Where a sheet `width` wide anchored at `caret` (its rect in a `layer`
	/// that size, CSS px) goes when `want` px tall, as caret lists sit:
	/// [`CARET_GAP`] under the caret's line while it fits there, else over the
	/// line when that has more room; its left edge [`CARET_INSET`] left of the
	/// caret.
	pub(super) fn by_caret(layer: gfx::Size, caret: gfx::Rect, want: f32, width: f32) -> Self {
		let mut anchor = caret;
		anchor.x -= CARET_INSET;
		let bounds = gfx::Rect::from_origin_size(gfx::Vec2::ZERO, layer);
		let at = place(anchor, gfx::Size::new(width, want), bounds, CARET_GAP, RISE_GAP, Side::Below);
		let (toward, edge) = match at.side {
			Side::Below => (Toward::Below, at.y),
			Side::Above => (Toward::Above, layer.h - (caret.y - CARET_GAP)),
		};
		Self { left: at.x, width, edge, room: at.max_h, at: toward }
	}

	/// A list sheet's width by a composer `composer_w` wide: [`RISE_WIDTH`] of
	/// it, at least [`RISE_MIN_W`], within the layer's margins.
	pub(super) fn width(layer: gfx::Size, composer_w: f32) -> f32 {
		(composer_w * RISE_WIDTH)
			.max(RISE_MIN_W)
			.min(layer.w - 2.0 * RISE_GAP)
	}

	/// The width of a sheet with a scope bar by a composer `composer_w`
	/// wide: the composer's, at least [`RISE_MIN_W`] and at most
	/// [`BAR_MAX_W`], within the layer's margins.
	pub(super) fn bar_width(layer: gfx::Size, composer_w: f32) -> f32 {
		composer_w
			.clamp(RISE_MIN_W, BAR_MAX_W)
			.min(layer.w - 2.0 * RISE_GAP)
	}
}

/// Where the aside preview card (`preview: "aside"`) stands beside an
/// anchored sheet, in the layer's CSS px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Aside {
	/// Its left edge and width.
	pub(super) left:    f32,
	pub(super) width:   f32,
	/// The sheet's edge it shares: its bottom's distance from the layer's
	/// bottom while the sheet rises, its top's from the layer's top while it
	/// drops ([`Rise::edge`]).
	pub(super) edge:    f32,
	pub(super) height:  f32,
	/// It stands on the sheet's left.
	pub(super) on_left: bool,
}

impl Aside {
	/// The card beside a sheet placed at `rise` in a layer `layer_w` wide,
	/// `lift` px off its anchor's edge (a scope bar between them), the sheet
	/// as tall as its rows want (`fit_h`, 0 before the first fit), as the
	/// CSS caps it: on the side with more room (right when tied), [`ASIDE_GAP`]
	/// from the sheet and within the layer's margins, as wide as that room up
	/// to [`ASIDE_MAX_W`], as tall as the sheet but at least [`ASIDE_MIN_H`],
	/// within the room the sheet has. `None` when that side is narrower than
	/// [`ASIDE_MIN_W`].
	pub(super) fn beside(rise: Rise, layer_w: f32, fit_h: f32, lift: f32) -> Option<Self> {
		let right_x = rise.left + rise.width + ASIDE_GAP;
		let right = layer_w - RISE_GAP - right_x;
		let left = rise.left - ASIDE_GAP - RISE_GAP;
		let on_left = left > right;
		let room = if on_left { left } else { right };
		if room < ASIDE_MIN_W {
			return None;
		}
		let width = room.min(ASIDE_MAX_W);
		let room_h = (rise.room - lift).max(0.0);
		let want = if fit_h > 0.0 { fit_h } else { RISE_MAX_H };
		let sheet_h = want.min(RISE_MAX_H).min(room_h);
		Some(Self {
			left: if on_left {
				rise.left - ASIDE_GAP - width
			} else {
				right_x
			},
			width,
			edge: rise.edge + lift,
			height: sheet_h.max(ASIDE_MIN_H).min(room_h),
			on_left,
		})
	}
}

/// Puts picker `ps`'s aside preview card beside its placed sheet in a layer
/// `layer_w` CSS px wide ([`Aside::beside`]), or hides it (`.aside-off`)
/// while the sheet is unplaced, the room beside it short, or the preview has
/// no children (`kids`); hidden, its children stay mounted.
fn fit_aside<A: 'static>(
	ui: &mut Ui<A>,
	root: NodeId,
	dom: Dom,
	ps: &mut PickerState,
	layer_w: f32,
	kids: bool,
) {
	let lift = if ps.barred {
		bar::HEIGHT + bar::SHEET_GAP
	} else {
		0.0
	};
	let at = ps
		.placed
		.filter(|_| kids)
		.and_then(|r| Aside::beside(r, layer_w, ps.fit_h, lift));
	if at == ps.aside_at && ui.has_class(root, "aside-off") == at.is_none() {
		return;
	}
	ps.aside_at = at;
	ui.toggle_class(root, "aside-off", at.is_none());
	if let Some(a) = at {
		ui.toggle_class(dom.pv, "aside-l", a.on_left);
		ui.style(dom.pv)
			.var("--pk-ax", Length::Px(a.left))
			.var("--pk-aw", Length::Px(a.width))
			.var("--pk-ae", Length::Px(a.edge))
			.var("--pk-ah", Length::Px(a.height));
	}
	ui.flush();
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
