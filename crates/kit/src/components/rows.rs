//! Virtualized rows: [`RowPool`] (a scroller's spacer holding a ring of
//! absolutely positioned `.tree-row` slots, filled through [`RowView`]),
//! [`Selection`] over row indices and [`TypeAhead`] (type-to-select).
//!
//! DOM, inside the app's scroll container:
//!
//! ```text
//! <div class="row-pool" style="height:<rows × stride>px">   spacer
//!   <div class="row-plane">                                  slots' origin
//!     <div class="tree-row" style="top:<(row − base) × stride>px"/> × P (+1 pinned)
//!   </div>
//! </div>
//! ```
//!
//! **Ring mapping:** row `i` lives in slot `i mod P`, `P = ceil(viewport /
//! stride) + 1 + 2 × overscan` (the `+ 1` covers a partly scrolled row at
//! each edge), recomputed when the viewport's row count changes. The rows
//! in the ring are the window `first − overscan .. + P`; scrolling by `k`
//! rows moves `k` rows out of the window and `k` in, and those land in
//! exactly the `k` slots the leaving rows free. A slot's `top` is written
//! only when it is reassigned. Unused slots (short lists) are `hidden`.
//!
//! **Deferred overscan:** [`RowPool::sync_visible`] fills only the slots of
//! rows inside the viewport; the overscan slots it leaves keep showing the
//! row they showed, where it was (off screen), until [`RowPool::refill`]
//! fills them on a later frame, so a frame that changes visible rows does
//! no work for invisible ones. [`RowPool::sync`] fills everything at once.
//!
//! **Pinned row:** the focused cursor row's element is never reassigned:
//! when that row leaves the window (or its ring index changes on a resize),
//! the element leaves the ring and a spare takes its place (the pool holds
//! at most `P + 1` elements); when the row comes back, the element returns
//! to its ring index and the displaced one becomes the spare. So DOM focus
//! never lands on a recycled element, and a pinned row far from the scroll
//! position is still mounted (for [`RowPool::node`]).
//!
//! **Virtual pixels:** the spacer is `rows × stride` px up to [`MAX_SPACER`]
//! (2²⁴ px, below which `f32` holds every whole px: 699 050 rows of 24 px).
//! Past it, the spacer stays at [`MAX_SPACER`] and the scroll offset maps
//! linearly onto the full `rows × stride` virtual range (so scrolling moves
//! the rows faster than the pointer by `virtual / real` range). Slots then
//! sit relative to a base row near the window (re-anchored every 2¹⁸ px) and
//! the plane moves with each scroll so the rows show at their virtual
//! offset: one extra `top` write per scroll step. Below the limit the plane
//! never moves.
//!
//! **Zoom:** strides, `top`s and the spacer are the pool's own CSS px, which
//! a `zoom` on the scroller (or above it) multiplies; scroll offsets and the
//! viewport are window px, so the pool reads them over the spacer's
//! effective zoom (as computed by the last style pass) and scrolls by its
//! own px times it.

use std::ops::Range;

use stencil_ui::{
	NodeId, ScrollBehavior, Tag, Ui,
	css::{Length, Property, Value},
};

/// Tallest spacer in CSS px (2²⁴): taller lists scale to virtual pixels.
pub const MAX_SPACER: f32 = 16_777_216.0;

/// Distance in CSS px the window may drift from the base row before slots
/// are re-anchored (virtual-pixel mode), keeping their `top`s precise.
const REANCHOR: f64 = 262_144.0;

/// A slot showing no row.
const NONE: usize = usize::MAX;

/// Type-ahead reset after the last key, in ms.
pub const TYPE_AHEAD_MS: f64 = 800.0;

/// Fills pooled rows (implemented by the app, borrowing its state).
pub trait RowView<A> {
	/// Per-slot cache the app compares against before writing.
	type Slot;
	/// A new slot element was created (`node` is a `div.tree-row` already
	/// absolutely positioned by the pool): build its children once.
	fn create(&mut self, ui: &mut Ui<A>, node: NodeId) -> Self::Slot;
	/// Show `row` in this slot; write only what differs from `slot`.
	fn fill(&mut self, ui: &mut Ui<A>, node: NodeId, slot: &mut Self::Slot, row: usize);
}

/// One pooled element.
struct Slot<S> {
	/// The `.tree-row` element.
	node:   NodeId,
	/// The row it shows ([`NONE`] when unused).
	row:    usize,
	/// Its last written `top` relative to the plane (NaN: never written).
	top:    f32,
	/// Whether it carries `hidden`.
	hidden: bool,
	/// Whether it waits for a fill [`RowPool::sync_visible`] deferred.
	stale:  bool,
	/// The app's cache.
	cache:  S,
}

/// Where deferred overscan fills stand ([`RowPool::refill`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refill {
	/// None pending.
	Idle,
	/// Deferred by a sync the coming frame presents.
	Wait,
	/// A frame presented the visible rows: fill at the next frame's start.
	Due,
}

/// A virtualized list: a scroller with a spacer and ring-mapped absolutely
/// positioned slots.
pub struct RowPool<S> {
	/// The scroll container.
	scroller:  NodeId,
	/// The spacer (`rows × stride` px tall).
	spacer:    NodeId,
	/// The slots' positioned parent.
	plane:     NodeId,
	/// Row pitch in CSS px.
	stride:    f32,
	/// Rows kept mounted beyond each viewport edge.
	overscan:  usize,
	/// Row count.
	rows:      usize,
	/// The ring: row `i` in `ring[i % ring.len()]`.
	ring:      Vec<Slot<S>>,
	/// The pinned row's element while out of the ring.
	out:       Option<Slot<S>>,
	/// A hidden element kept for the next time the pinned row leaves.
	spare:     Option<Slot<S>>,
	/// The pinned row.
	pinned:    Option<usize>,
	/// The row slot `top`s are relative to (0 unless virtual).
	base:      usize,
	/// The plane's last written `top`.
	plane_top: f32,
	/// Rows mapped in the ring.
	window:    Range<usize>,
	/// Rows intersecting the viewport.
	visible:   Range<usize>,
	/// The scroller's `[offset, viewport height]` at the last sync.
	synced:    (f32, f32),
	/// Deferred overscan fills.
	refill:    Refill,
}

/// `n` as a float (row counts stay far below 2⁵³).
#[expect(clippy::cast_precision_loss, reason = "row counts stay below 2^53")]
const fn float(n: usize) -> f64 {
	n as f64
}

/// A non-negative float rounded down to an index (saturating).
#[expect(
	clippy::cast_possible_truncation,
	clippy::cast_sign_loss,
	reason = "saturating float-to-index conversion is the intent"
)]
const fn index(x: f64) -> usize {
	x as usize
}

/// A px value as `f32` for layout.
#[expect(clippy::cast_possible_truncation, reason = "layout works in f32 px")]
const fn px(x: f64) -> f32 {
	x as f32
}

impl<S> RowPool<S> {
	/// Mounts the spacer inside `scroller` (the element that scrolls) with
	/// rows `stride` px apart and `overscan` rows each side.
	pub fn new<A>(ui: &mut Ui<A>, scroller: NodeId, stride: f32, overscan: usize) -> Self {
		let spacer = ui.create(Tag::Div);
		ui.add_class(spacer, "row-pool");
		ui.set_style(spacer, "position:relative;flex:none;width:100%;height:0px");
		ui.append(scroller, spacer);
		let plane = ui.create(Tag::Div);
		ui.add_class(plane, "row-plane");
		// As tall as the spacer: slots moving inside it leave its geometry
		// (and the layout above it) alone.
		ui.set_style(plane, "position:absolute;left:0;right:0;top:0px;bottom:0");
		ui.append(spacer, plane);
		Self {
			scroller,
			spacer,
			plane,
			stride,
			overscan,
			rows: 0,
			ring: Vec::new(),
			out: None,
			spare: None,
			pinned: None,
			base: 0,
			plane_top: 0.0,
			window: 0..0,
			visible: 0..0,
			synced: (0.0, 0.0),
			refill: Refill::Idle,
		}
	}

	/// The row count.
	pub const fn rows(&self) -> usize {
		self.rows
	}

	/// The row pitch in CSS px.
	pub const fn stride(&self) -> f32 {
		self.stride
	}

	/// The spacer's element (inside the scroller).
	pub const fn spacer(&self) -> NodeId {
		self.spacer
	}

	/// Sets the row count (spacer height, capped at [`MAX_SPACER`]); a
	/// pinned row past the end unpins. A shrink that leaves the offset past
	/// the new end clamps it, as a browser does (else a list collapsed while
	/// scrolled deep syncs a window past its end and shows nothing): slots of
	/// rows gone hide first, since absolutely positioned slots still stretch
	/// the scroll range. Slots follow on the next [`RowPool::sync`].
	pub fn set_len<A>(&mut self, ui: &mut Ui<A>, rows: usize) {
		let shrunk = rows < self.rows;
		self.rows = rows;
		self.pinned = self.pinned.filter(|&p| p < rows);
		let height = self.height();
		ui.set_style_value(self.spacer, Property::Height, Value::Length(Length::Px(height)));
		let (offset, view) = self.viewport(ui);
		if !shrunk || offset + view <= height {
			return;
		}
		for slot in self.ring.iter_mut().chain(self.out.as_mut()) {
			if slot.row != NONE && slot.row >= rows {
				slot.row = NONE;
				slot.stale = false;
				hide(ui, slot, true);
			}
		}
		ui.clamp_scroll(self.scroller);
	}

	/// Keeps `row`'s slot alive and mapped even when scrolled out (the
	/// focused cursor row), or none. Takes effect on the next
	/// [`RowPool::sync`].
	pub fn pin(&mut self, row: Option<usize>) {
		self.pinned = row.filter(|&r| r < self.rows);
	}

	/// The pinned row.
	pub const fn pinned(&self) -> Option<usize> {
		self.pinned
	}

	/// The element currently showing `row`.
	pub fn node(&self, row: usize) -> Option<NodeId> {
		if row == NONE {
			return None;
		}
		if self.window.contains(&row)
			&& let Some(slot) = self.ring.get(row % self.ring.len().max(1))
			&& slot.row == row
		{
			return Some(slot.node);
		}
		self
			.out
			.as_ref()
			.filter(|slot| slot.row == row)
			.map(|slot| slot.node)
	}

	/// The row an element (a slot or a descendant's slot) shows.
	pub fn row_at<A>(&self, ui: &Ui<A>, node: NodeId) -> Option<usize> {
		for at in ui.inclusive_ancestors(node) {
			if at == self.plane {
				return None;
			}
			if let Some(slot) = self.ring.iter().chain(&self.out).find(|s| s.node == at) {
				return (slot.row != NONE).then_some(slot.row);
			}
		}
		None
	}

	/// Visible row range (first..end) for the current scroll, as of the last
	/// [`RowPool::sync`].
	pub fn visible(&self) -> Range<usize> {
		self.visible.clone()
	}

	/// The spacer height for the row count.
	fn height(&self) -> f32 {
		px(self.total().min(f64::from(MAX_SPACER)))
	}

	/// The list's virtual height in px.
	fn total(&self) -> f64 {
		float(self.rows) * f64::from(self.stride)
	}

	/// Virtual px per scrolled px for viewport height `view` (1 unless the
	/// list passes [`MAX_SPACER`]).
	fn scale(&self, view: f32) -> f64 {
		let total = self.total();
		let height = f64::from(self.height());
		let view = f64::from(view);
		if total <= height || height <= view {
			1.0
		} else {
			(total - view) / (height - view)
		}
	}

	/// The scroller's `[offset, viewport height]` in the pool's px: its
	/// layout as it stands (the window's height before the first layout),
	/// over the zoom ([`Self::zoom`]).
	fn viewport<A>(&self, ui: &Ui<A>) -> (f32, f32) {
		let view = ui.client_size(self.scroller)[1];
		let view = if view > 0.0 { view } else { ui.viewport[1] };
		let zoom = self.zoom(ui);
		(ui.node(self.scroller).scroll[1] / zoom, view / zoom)
	}

	/// The spacer's effective `zoom` as last styled: window px per pool px.
	fn zoom<A>(&self, ui: &Ui<A>) -> f32 {
		ui.node(self.spacer).style.computed.zoom()
	}

	/// Scrolls so `row` is in view: as little as possible, or centered.
	pub fn scroll_to<A>(&mut self, ui: &mut Ui<A>, row: usize, center: bool) {
		if row >= self.rows {
			return;
		}
		ui.flush();
		let (offset, view) = self.viewport(ui);
		let scale = self.scale(view);
		let (view, stride) = (f64::from(view), f64::from(self.stride));
		let current = f64::from(offset) * scale;
		let top = float(row) * stride;
		let target = if center {
			stride.mul_add(0.5, top) - view / 2.0
		} else if top < current {
			top
		} else if top + stride > current + view {
			top + stride - view
		} else {
			return;
		};
		let left = ui.node(self.scroller).scroll[0];
		let target = px(target / scale) * self.zoom(ui);
		ui.scroll_to(self.scroller, left, target, ScrollBehavior::Auto);
	}

	/// Brings slots up to date with the scroller's offset and viewport (its
	/// current layout; call from its Scroll handler, after a resize or after
	/// a flush): slots whose row changed are refilled; with `all`, every live
	/// slot is refilled (content changed). Returns how many slots were
	/// filled. Allocates nothing unless a slot element is created.
	pub fn sync<A, V: RowView<A, Slot = S>>(
		&mut self,
		ui: &mut Ui<A>,
		view: &mut V,
		all: bool,
	) -> usize {
		self.update(ui, view, all, false)
	}

	/// [`RowPool::sync`] for the rows inside the viewport only: overscan
	/// slots whose row changed (every one with `all`) keep what they show,
	/// off screen, until [`RowPool::refill`] fills them on a later frame.
	pub fn sync_visible<A, V: RowView<A, Slot = S>>(
		&mut self,
		ui: &mut Ui<A>,
		view: &mut V,
		all: bool,
	) -> usize {
		self.update(ui, view, all, true)
	}

	/// Whether overscan slots wait for [`RowPool::refill`].
	pub fn deferred(&self) -> bool {
		self.refill != Refill::Idle
	}

	/// Fills the overscan slots [`RowPool::sync_visible`] deferred, from a
	/// frame after it on, at most `rows` a frame, nearest the viewport
	/// first: call at the start of every frame, before the input it brings
	/// is flushed. The frame after a visible sync presents it and asks for
	/// the next; the fills start there unless a visible sync ran meanwhile
	/// or the scroller moved since the last sync (its Scroll handler syncs
	/// this frame: the fills wait a frame more). Returns whether fills still
	/// wait (keep frames coming).
	pub fn refill<A, V: RowView<A, Slot = S>>(
		&mut self,
		ui: &mut Ui<A>,
		view: &mut V,
		rows: usize,
	) -> bool {
		match self.refill {
			Refill::Idle => false,
			Refill::Wait => {
				self.refill = Refill::Due;
				true
			},
			Refill::Due => {
				let now = self.viewport(ui);
				if now != self.synced {
					self.synced = now;
					self.refill = Refill::Wait;
					return true;
				}
				let more = self.fill_deferred(ui, view, rows);
				if !more {
					self.refill = Refill::Idle;
				}
				more
			},
		}
	}

	/// Fills deferred slots of the window as last synced, nearest the
	/// visible rows first, up to `n` that change rows (a slot keeping its row
	/// only refreshes its content, which is most often unchanged); returns
	/// whether more wait.
	fn fill_deferred<A, V: RowView<A, Slot = S>>(
		&mut self,
		ui: &mut Ui<A>,
		view: &mut V,
		mut n: usize,
	) -> bool {
		let count = self.ring.len();
		let (window, visible) = (self.window.clone(), self.visible.clone());
		let stride = f64::from(self.stride);
		for d in 1..=count {
			for row in [visible.start.checked_sub(d), Some(visible.end + d - 1)]
				.into_iter()
				.flatten()
			{
				if !window.contains(&row) {
					continue;
				}
				let base = self.base;
				let slot = &mut self.ring[row % count];
				if !slot.stale && slot.row == row {
					continue;
				}
				if slot.row != row {
					if n == 0 {
						return true;
					}
					n -= 1;
				}
				place(ui, slot, px((float(row) - float(base)) * stride));
				hide(ui, slot, false);
				slot.row = row;
				slot.stale = false;
				view.fill(ui, slot.node, &mut slot.cache, row);
			}
		}
		false
	}

	/// [`RowPool::sync`] (`defer`: [`RowPool::sync_visible`]).
	fn update<A, V: RowView<A, Slot = S>>(
		&mut self,
		ui: &mut Ui<A>,
		view: &mut V,
		all: bool,
		defer: bool,
	) -> usize {
		let (offset, height) = self.viewport(ui);
		self.synced = (offset, height);
		let stride = f64::from(self.stride);
		let virt = f64::from(offset) * self.scale(height);
		let first = index(virt / stride).min(self.rows);
		let end = index(((virt + f64::from(height)) / stride).ceil()).clamp(first, self.rows);
		self.visible = first..end;
		let count = index((f64::from(height) / stride).ceil()) + 1 + 2 * self.overscan;
		let start = first.saturating_sub(self.overscan);
		let window = start..(start + count).min(self.rows);
		self.window = window.clone();
		let pin = self.pinned.filter(|&p| p < self.rows);

		// The pinned element leaves the ring when its row leaves the window or
		// changes ring index; an element pinned before goes.
		if let Some(p) = pin
			&& let Some(j) = self.ring.iter().position(|s| s.row == p)
			&& !(window.contains(&p) && p % count == j)
		{
			let spare = self.take_spare(ui, view);
			let pinned = std::mem::replace(&mut self.ring[j], spare);
			if let Some(old) = self.out.replace(pinned) {
				self.retire(ui, old);
			}
		}
		if let Some(out) = self.out.take_if(|s| Some(s.row) != pin) {
			self.retire(ui, out);
		}
		// Ring size follows the viewport's row count (remapping rows: no slot
		// may keep an old one).
		let defer = defer && self.ring.len() == count;
		while self.ring.len() > count {
			let slot = self.ring.pop().expect("longer than count");
			self.retire(ui, slot);
		}
		while self.ring.len() < count {
			let slot = self.take_spare(ui, view);
			self.ring.push(slot);
		}
		// The pinned element returns to its ring index.
		if let Some(p) = pin
			&& window.contains(&p)
			&& let Some(out) = self.out.take()
		{
			let displaced = std::mem::replace(&mut self.ring[p % count], out);
			self.retire(ui, displaced);
		}
		// Virtual pixels: re-anchor the slots near the window (every slot's
		// `top` then changes, so none may keep an old one).
		let base = self.base;
		if self.total() <= f64::from(MAX_SPACER) {
			self.base = 0;
		} else if (float(start) - float(self.base)).abs() * stride > REANCHOR {
			self.base = start;
		}
		let defer = defer && self.base == base;
		// 0 below the limit, where the virtual offset is the scroll offset.
		let plane_top = px(f64::from(offset) + float(self.base).mul_add(stride, -virt));
		if plane_top != self.plane_top {
			self.plane_top = plane_top;
			ui.set_style_value(self.plane, Property::Top, Value::Length(Length::Px(plane_top)));
		}

		let mut filled = 0;
		let mut deferred = false;
		let lead = window.start % count;
		for j in 0..count {
			let row = window.start + (j + count - lead) % count;
			let base = self.base;
			let slot = &mut self.ring[j];
			if row >= window.end {
				slot.row = NONE;
				slot.stale = false;
				hide(ui, slot, true);
				continue;
			}
			let fill = all || slot.stale || slot.row != row;
			if fill
				&& defer && !self.visible.contains(&row)
				&& pin != Some(row)
				&& (slot.hidden || slot.row < self.rows)
			{
				// Off screen, it goes on showing its old row where that row
				// sits (inside the spacer), or stays hidden. The pinned row
				// (focused, about to scroll in) is always current.
				slot.stale = true;
				deferred = true;
				continue;
			}
			place(ui, slot, px((float(row) - float(base)) * stride));
			hide(ui, slot, false);
			if fill {
				slot.row = row;
				slot.stale = false;
				view.fill(ui, slot.node, &mut slot.cache, row);
				filled += 1;
			}
		}
		self.refill = if deferred { Refill::Wait } else { Refill::Idle };
		// A pinned row out of the window keeps an element outside the ring.
		if let Some(p) = pin.filter(|p| !window.contains(p)) {
			let mut out = match self.out.take() {
				Some(out) => out,
				None => self.take_spare(ui, view),
			};
			// Its virtual place, kept inside the spacer (always, below the
			// limit) so it never stretches the scroll range.
			let natural = f64::from(plane_top) + (float(p) - float(self.base)) * stride;
			let max = f64::from(self.height() - self.stride).max(0.0);
			let top = px(natural.clamp(0.0, max) - f64::from(plane_top));
			place(ui, &mut out, top);
			hide(ui, &mut out, false);
			if all || out.row != p {
				out.row = p;
				view.fill(ui, out.node, &mut out.cache, p);
				filled += 1;
			}
			self.out = Some(out);
		}
		filled
	}

	/// The spare element, or a new hidden one.
	fn take_spare<A, V: RowView<A, Slot = S>>(&mut self, ui: &mut Ui<A>, view: &mut V) -> Slot<S> {
		if let Some(spare) = self.spare.take() {
			return spare;
		}
		let node = ui.create(Tag::Div);
		ui.add_class(node, "tree-row");
		ui.set_attr(node, "hidden", true);
		let style = format!("position:absolute;left:0;top:0px;width:100%;height:{}px", self.stride);
		ui.set_style(node, style.as_str());
		ui.append(self.plane, node);
		let cache = view.create(ui, node);
		Slot { node, row: NONE, top: 0.0, hidden: true, stale: false, cache }
	}

	/// Parks `slot` as the spare (hidden, showing nothing) when the pool has
	/// no extra element yet, else removes it.
	fn retire<A>(&mut self, ui: &mut Ui<A>, mut slot: Slot<S>) {
		if self.spare.is_none() && self.out.is_none() {
			slot.row = NONE;
			hide(ui, &mut slot, true);
			self.spare = Some(slot);
		} else {
			ui.remove(slot.node);
		}
	}
}

/// Writes `slot`'s `top` when it differs.
fn place<A, S>(ui: &mut Ui<A>, slot: &mut Slot<S>, top: f32) {
	if slot.top != top {
		slot.top = top;
		ui.set_style_value(slot.node, Property::Top, Value::Length(Length::Px(top)));
	}
}

/// Shows or hides `slot` (`hidden`).
fn hide<A, S>(ui: &mut Ui<A>, slot: &mut Slot<S>, hidden: bool) {
	if slot.hidden != hidden {
		slot.hidden = hidden;
		if hidden {
			ui.set_attr(slot.node, "hidden", true);
		} else {
			ui.remove_attr(slot.node, "hidden");
		}
	}
}

/// List selection over row indices: a cursor, an anchor for range
/// extension, and a sorted set of selected rows (disjoint ranges).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
	/// The focused row.
	cursor: Option<usize>,
	/// Where range extension starts.
	anchor: Option<usize>,
	/// Selected rows: sorted, disjoint, non-adjacent ranges.
	ranges: Vec<Range<usize>>,
}

impl Selection {
	/// An empty selection with no cursor.
	pub const fn new() -> Self {
		Self { cursor: None, anchor: None, ranges: Vec::new() }
	}

	/// The focused row.
	pub const fn cursor(&self) -> Option<usize> {
		self.cursor
	}

	/// The row range extension starts from.
	pub const fn anchor(&self) -> Option<usize> {
		self.anchor
	}

	/// Moves the cursor without changing the set or the anchor.
	pub const fn set_cursor(&mut self, row: usize) {
		self.cursor = Some(row);
	}

	/// Selects only `row`, which becomes cursor and anchor.
	pub fn select_only(&mut self, row: usize) {
		self.ranges.clear();
		self.ranges.push(row..row + 1);
		self.cursor = Some(row);
		self.anchor = Some(row);
	}

	/// Adds or removes `row` (⌘-click); it becomes cursor and anchor.
	pub fn toggle(&mut self, row: usize) {
		if self.contains(row) {
			self.remove(row..row + 1);
		} else {
			self.insert(row..row + 1);
		}
		self.cursor = Some(row);
		self.anchor = Some(row);
	}

	/// Selects the range from the anchor to `row` (⇧-click, ⇧-arrows),
	/// replacing the set; `row` becomes the cursor (and the anchor when there
	/// was none).
	pub fn extend_to(&mut self, row: usize) {
		let anchor = *self.anchor.get_or_insert(row);
		self.ranges.clear();
		self.ranges.push(anchor.min(row)..anchor.max(row) + 1);
		self.cursor = Some(row);
	}

	/// Selects rows `0..rows` (cursor and anchor stay).
	pub fn select_all(&mut self, rows: usize) {
		self.ranges.clear();
		if rows > 0 {
			self.ranges.push(0..rows);
		}
	}

	/// Collapses the selection to the cursor row (Escape), which becomes the
	/// anchor; empty without a cursor.
	pub fn clear_to_cursor(&mut self) {
		self.ranges.clear();
		if let Some(cursor) = self.cursor {
			self.ranges.push(cursor..cursor + 1);
		}
		self.anchor = self.cursor;
	}

	/// Replaces everything: the set (`rows`, ascending), cursor and anchor
	/// (a list re-finding its selection after rebuilding its rows).
	pub fn reset(
		&mut self,
		rows: impl IntoIterator<Item = usize>,
		cursor: Option<usize>,
		anchor: Option<usize>,
	) {
		self.ranges.clear();
		for row in rows {
			push(&mut self.ranges, row..row + 1);
		}
		self.cursor = cursor;
		self.anchor = anchor;
	}

	/// Drops everything: set, cursor and anchor.
	pub fn clear(&mut self) {
		self.ranges.clear();
		self.cursor = None;
		self.anchor = None;
	}

	/// Whether `row` is selected.
	pub fn contains(&self, row: usize) -> bool {
		let at = self.ranges.partition_point(|r| r.end <= row);
		self.ranges.get(at).is_some_and(|r| r.start <= row)
	}

	/// The selected rows, ascending.
	pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
		self.ranges.iter().flat_map(Clone::clone)
	}

	/// The selected rows as ascending disjoint ranges.
	pub fn ranges(&self) -> &[Range<usize>] {
		&self.ranges
	}

	/// How many rows are selected.
	pub fn len(&self) -> usize {
		self.ranges.iter().map(ExactSizeIterator::len).sum()
	}

	/// Whether no row is selected.
	pub const fn is_empty(&self) -> bool {
		self.ranges.is_empty()
	}

	/// Follows a change of the rows like `Vec::splice(at..at + removed,
	/// inserted rows)` (a fold collapsing or expanding, entries added or
	/// deleted): selected rows after the span shift, removed ones drop, new
	/// rows are unselected. A cursor or anchor inside the removed span moves
	/// to the row before it (none at the top).
	pub fn splice(&mut self, at: usize, removed: usize, inserted: usize) {
		let gone = at..at + removed;
		let shift = |row: usize| row - removed + inserted;
		let follow = |row: Option<usize>| match row {
			Some(r) if r < at => Some(r),
			Some(r) if r >= gone.end => Some(shift(r)),
			Some(_) => at.checked_sub(1),
			None => None,
		};
		self.cursor = follow(self.cursor);
		self.anchor = follow(self.anchor);
		if self.ranges.last().is_none_or(|r| r.end <= at) {
			return;
		}
		let old = std::mem::take(&mut self.ranges);
		for r in old {
			if r.start < at {
				push(&mut self.ranges, r.start..r.end.min(at));
			}
			if r.end > gone.end {
				push(&mut self.ranges, shift(r.start.max(gone.end))..shift(r.end));
			}
		}
	}

	/// Adds `rows` to the set.
	fn insert(&mut self, rows: Range<usize>) {
		let from = self.ranges.partition_point(|r| r.end < rows.start);
		let to = self.ranges.partition_point(|r| r.start <= rows.end);
		let merged = self.ranges[from..to]
			.iter()
			.fold(rows, |m, r| m.start.min(r.start)..m.end.max(r.end));
		self.ranges.splice(from..to, [merged]);
	}

	/// Removes `rows` from the set.
	fn remove(&mut self, rows: Range<usize>) {
		let from = self.ranges.partition_point(|r| r.end <= rows.start);
		let to = self.ranges.partition_point(|r| r.start < rows.end);
		if from == to {
			return;
		}
		let (first, last) = (self.ranges[from].start, self.ranges[to - 1].end);
		let keep = [first..rows.start, rows.end..last];
		self
			.ranges
			.splice(from..to, keep.into_iter().filter(|r| !r.is_empty()));
	}
}

/// Appends `r` to sorted `ranges`, merging with the last when they touch.
fn push(ranges: &mut Vec<Range<usize>>, r: Range<usize>) {
	if r.is_empty() {
		return;
	}
	match ranges.last_mut() {
		Some(last) if last.end >= r.start => last.end = last.end.max(r.end),
		_ => ranges.push(r),
	}
}

/// Type-to-select: typed characters collect in a buffer that resets
/// [`TYPE_AHEAD_MS`] after the last one.
///
/// Times are document ms (`Document::now`); the caller wakes itself at
/// [`TypeAhead::deadline`] (`Document::wake_at`) to [`TypeAhead::expire`] it.
#[derive(Clone, Debug, Default)]
pub struct TypeAhead {
	/// The typed characters, as typed.
	buffer:   String,
	/// When the buffer resets.
	deadline: Option<f64>,
}

impl TypeAhead {
	/// An empty buffer.
	pub const fn new() -> Self {
		Self { buffer: String::new(), deadline: None }
	}

	/// Appends `ch` typed at `now` (starting over when the last key is older
	/// than [`TYPE_AHEAD_MS`]); returns the buffer.
	pub fn push(&mut self, ch: char, now: f64) -> &str {
		self.expire(now);
		self.buffer.push(ch);
		self.deadline = Some(now + TYPE_AHEAD_MS);
		&self.buffer
	}

	/// The buffer.
	pub fn buffer(&self) -> &str {
		&self.buffer
	}

	/// When the buffer resets (none while empty).
	pub const fn deadline(&self) -> Option<f64> {
		self.deadline
	}

	/// Clears the buffer once `now` reaches the deadline; returns whether it
	/// did.
	pub fn expire(&mut self, now: f64) -> bool {
		if self.deadline.is_some_and(|at| now >= at) {
			self.clear();
			return true;
		}
		false
	}

	/// Empties the buffer.
	pub fn clear(&mut self) {
		self.buffer.clear();
		self.deadline = None;
	}

	/// Whether the buffer is one character, possibly repeated (`c`, `ccc`):
	/// each press moves on to the next row starting with it.
	pub fn is_cycle(&self) -> bool {
		let mut chars = self.buffer.chars();
		chars
			.next()
			.is_some_and(|c| chars.all(|d| d.to_lowercase().eq(c.to_lowercase())))
	}

	/// The next of `rows` rows whose name (`name_of(row)`) starts with the
	/// buffer, case-insensitively, searching from `from` and wrapping (Finder
	/// semantics): a cycling buffer ([`TypeAhead::is_cycle`]) matches its one
	/// character and starts after `from`, others start at `from` itself.
	pub fn find<'n>(
		&self,
		rows: usize,
		from: usize,
		mut name_of: impl FnMut(usize) -> &'n str,
	) -> Option<usize> {
		let first = self.buffer.chars().next()?;
		let cycle = self.is_cycle();
		let prefix = if cycle {
			&self.buffer[..first.len_utf8()]
		} else {
			self.buffer.as_str()
		};
		if rows == 0 {
			return None;
		}
		let from = if from < rows { from } else { 0 };
		let skip = usize::from(cycle);
		(0..rows)
			.map(|k| (from + skip + k) % rows)
			.find(|&row| starts_with_folded(name_of(row), prefix))
	}
}

/// Whether `name` starts with `prefix`, comparing lowercase forms.
fn starts_with_folded(name: &str, prefix: &str) -> bool {
	let mut name = name.chars().flat_map(char::to_lowercase);
	prefix
		.chars()
		.flat_map(char::to_lowercase)
		.all(|p| name.next() == Some(p))
}

#[cfg(test)]
mod tests {
	use stencil_ui::{NodeId, Tag, Ui};

	use super::{RowPool, RowView, Selection, TypeAhead};

	/// Records every fill; the slot cache is the row it last showed.
	#[derive(Default)]
	struct Log {
		/// `(node, row)` per fill since the last take.
		fills:   Vec<(NodeId, usize)>,
		/// Elements created.
		created: usize,
	}

	impl RowView<()> for Log {
		type Slot = usize;

		fn create(&mut self, _: &mut Ui<()>, _: NodeId) -> usize {
			self.created += 1;
			usize::MAX
		}

		fn fill(&mut self, _: &mut Ui<()>, node: NodeId, slot: &mut usize, row: usize) {
			*slot = row;
			self.fills.push((node, row));
		}
	}

	/// A 240×`height` document with a scroller filling it and a pool of
	/// `rows` 24px rows, 2 overscan, synced once.
	fn pool(rows: usize, height: f32) -> (Ui<()>, RowPool<usize>, Log) {
		let mut ui = Ui::new();
		ui.set_viewport(240.0, height, 1.0);
		let body = ui.body();
		ui.set_style(body, "margin:0");
		let scroller = ui.create(Tag::Div);
		ui.set_style(scroller, "height:100vh;overflow:auto");
		ui.append(body, scroller);
		let mut pool = RowPool::new(&mut ui, scroller, 24.0, 2);
		pool.set_len(&mut ui, rows);
		ui.update(0.0);
		let mut log = Log::default();
		pool.sync(&mut ui, &mut log, false);
		ui.update(0.0);
		(ui, pool, log)
	}

	/// Scrolls the pool's scroller to `top` and syncs; returns the fills.
	fn scroll(
		ui: &mut Ui<()>,
		pool: &mut RowPool<usize>,
		log: &mut Log,
		top: f32,
	) -> Vec<(NodeId, usize)> {
		ui.set_scroll(pool.scroller, 0.0, top);
		pool.sync(ui, log, false);
		ui.update(0.0);
		std::mem::take(&mut log.fills)
	}

	/// Every mounted slot shows the row whose `top` it sits at, and the
	/// visible rows are all mounted.
	fn assert_consistent(ui: &Ui<()>, pool: &RowPool<usize>) {
		for row in pool.visible() {
			let node = pool.node(row).expect("visible rows are mounted");
			assert_eq!(pool.row_at(ui, node), Some(row));
			let top = ui.offset_in(node, pool.spacer)[1];
			#[expect(clippy::cast_precision_loss, reason = "small test rows")]
			let want = row as f32 * 24.0;
			assert!((top - want).abs() < 0.01, "row {row} at {top}, want {want}");
		}
	}

	/// The pool's element count.
	fn elements(ui: &Ui<()>, pool: &RowPool<usize>) -> usize {
		ui.children(pool.plane).len()
	}

	#[test]
	fn scrolling_k_rows_refills_exactly_k_slots() {
		// 240px: 10 rows visible, 10 + 1 + 4 = 15 slots.
		let (mut ui, mut pool, mut log) = pool(1000, 240.0);
		assert_eq!(log.created, 15);
		assert_eq!(log.fills.len(), 15);
		log.fills.clear();
		scroll(&mut ui, &mut pool, &mut log, 24.0 * 10.0);
		let before = pool.window.clone();
		for k in [1_u8, 3, 7, 14] {
			let top = 24.0f32.mul_add(f32::from(k), ui.node(pool.scroller).scroll[1]);
			let fills = scroll(&mut ui, &mut pool, &mut log, top);
			assert_eq!(fills.len(), usize::from(k), "a scroll of {k} rows");
			assert_consistent(&ui, &pool);
		}
		assert!(pool.window.start > before.start);
		// A partial-row scroll moves nothing; a jump refills every slot once.
		let top = ui.node(pool.scroller).scroll[1] + 5.0;
		assert!(scroll(&mut ui, &mut pool, &mut log, top).is_empty());
		assert_eq!(scroll(&mut ui, &mut pool, &mut log, 24.0 * 500.0).len(), 15);
		assert_consistent(&ui, &pool);
		assert_eq!(log.created, 15, "no element created while scrolling");
		assert_eq!(pool.sync(&mut ui, &mut log, true), 15, "`all` refills every live slot");
	}

	#[test]
	fn a_visible_sync_leaves_the_overscan_to_later_frames_nearest_first() {
		// 240px: 10 rows visible, 2 overscan rows each side.
		let (mut ui, mut pool, mut log) = pool(1000, 240.0);
		log.fills.clear();
		ui.set_scroll(pool.scroller, 0.0, 24.0 * 100.0);
		pool.sync_visible(&mut ui, &mut log, false);
		ui.update(0.0);
		let fills = std::mem::take(&mut log.fills);
		assert_eq!(fills.len(), 10, "{fills:?}");
		assert!(fills.iter().all(|(_, r)| pool.visible().contains(r)), "{fills:?}");
		assert_consistent(&ui, &pool);
		assert!(pool.deferred());
		// The frame after presents the visible rows; the next ones fill the
		// overscan, one row a frame, nearest the viewport first.
		assert!(pool.refill(&mut ui, &mut log, 1));
		assert!(log.fills.is_empty());
		let mut order = Vec::new();
		while pool.refill(&mut ui, &mut log, 1) {
			order.extend(std::mem::take(&mut log.fills).into_iter().map(|(_, r)| r));
		}
		order.extend(std::mem::take(&mut log.fills).into_iter().map(|(_, r)| r));
		assert_eq!(order, [99, 110, 98, 111, 112]);
		ui.update(0.0);
		for row in pool.window.clone() {
			assert_eq!(pool.node(row).and_then(|n| pool.row_at(&ui, n)), Some(row));
		}
		// A scroll since the last sync (its handler syncs this frame) holds
		// the fills back a frame.
		ui.set_scroll(pool.scroller, 0.0, 24.0 * 300.0);
		pool.sync_visible(&mut ui, &mut log, false);
		assert!(pool.refill(&mut ui, &mut log, 1));
		ui.set_scroll(pool.scroller, 0.0, 24.0 * 301.0);
		log.fills.clear();
		assert!(pool.refill(&mut ui, &mut log, 1));
		assert!(log.fills.is_empty(), "no fill in the scroll's frame");
	}

	#[test]
	fn resize_recomputes_the_ring_and_short_lists_hide_the_rest() {
		let (mut ui, mut pool, mut log) = pool(1000, 240.0);
		ui.set_viewport(240.0, 480.0, 1.0);
		ui.update(0.0);
		pool.sync(&mut ui, &mut log, false);
		ui.update(0.0);
		assert_eq!(elements(&ui, &pool), 25);
		assert_consistent(&ui, &pool);
		ui.set_viewport(240.0, 120.0, 1.0);
		ui.update(0.0);
		pool.sync(&mut ui, &mut log, false);
		ui.update(0.0);
		assert!(elements(&ui, &pool) <= 11, "shrinking releases elements");
		assert_consistent(&ui, &pool);

		pool.set_len(&mut ui, 3);
		pool.sync(&mut ui, &mut log, true);
		ui.update(0.0);
		let shown = ui
			.children(pool.plane)
			.iter()
			.filter(|&&n| ui.attr(n, "hidden").is_none())
			.count();
		assert_eq!(shown, 3);
		assert_eq!(pool.visible(), 0..3);
	}

	#[test]
	fn shrinking_while_scrolled_deep_clamps_and_shows_the_rows_left() {
		// Collapse all after scrolling 500 rows down: 1000 rows become 3; a
		// shrink that still overflows keeps the offset inside the extent.
		for (rows, top, visible) in [(3, 0.0, 0..3), (100, 24.0 * 90.0, 90..100)] {
			let (mut ui, mut rp, mut log) = pool(1000, 240.0);
			scroll(&mut ui, &mut rp, &mut log, 24.0 * 500.0);
			rp.set_len(&mut ui, rows);
			rp.sync(&mut ui, &mut log, true);
			ui.update(0.0);
			assert_eq!(ui.node(rp.scroller).scroll[1], top, "{rows} rows");
			assert_eq!(rp.visible(), visible);
			assert_consistent(&ui, &rp);
		}
	}

	#[test]
	fn pinned_row_keeps_its_element_and_never_leaks() {
		let (mut ui, mut pool, mut log) = pool(1000, 240.0);
		pool.pin(Some(2));
		pool.sync(&mut ui, &mut log, false);
		let node = pool.node(2).expect("pinned row mounted");
		for top in [0.0, 24.0 * 40.0, 24.0 * 3.0, 24.0 * 700.0, 0.0, 24.0 * 900.0] {
			scroll(&mut ui, &mut pool, &mut log, top);
			assert_eq!(pool.node(2), Some(node), "the pinned element is never recycled");
			assert_eq!(pool.row_at(&ui, node), Some(2));
			assert!(elements(&ui, &pool) <= 16, "pool grows by one at most");
			assert_consistent(&ui, &pool);
		}
		// Re-pinning far away mounts the new row; unpinning returns to P + 1.
		pool.pin(Some(10));
		scroll(&mut ui, &mut pool, &mut log, 24.0 * 300.0);
		assert!(pool.node(10).is_some());
		assert_eq!(pool.node(2), None);
		pool.pin(None);
		scroll(&mut ui, &mut pool, &mut log, 24.0 * 301.0);
		assert_eq!(pool.node(10), None);
		assert!(elements(&ui, &pool) <= 16);
		assert_consistent(&ui, &pool);
	}

	#[test]
	fn huge_lists_map_scroll_to_rows_monotonically() {
		let rows = 5_000_000;
		let (mut ui, mut pool, mut log) = pool(rows, 240.0);
		assert_eq!(ui.scroll_size(pool.scroller)[1], super::MAX_SPACER);
		let max = ui.max_scroll(pool.scroller)[1];
		let mut last = 0;
		for step in 0..=64u16 {
			let top = (max * f32::from(step) / 64.0).round();
			scroll(&mut ui, &mut pool, &mut log, top);
			let first = pool.visible().start;
			assert!(first >= last, "scroll {top} → row {first} after {last}");
			last = first;
			// Rows show at their virtual offset inside the viewport.
			let node = pool.node(first).expect("mounted");
			let at = ui.offset_in(node, pool.scroller)[1] - top;
			// f32 layout near 2^24 px is exact to 1px.
			assert!((-25.0..=1.0).contains(&at), "first row at {at}");
		}
		assert_eq!(pool.visible().end, rows, "the bottom reaches the last row");
		pool.scroll_to(&mut ui, 4_321_000, true);
		pool.sync(&mut ui, &mut log, false);
		assert!(pool.visible().contains(&4_321_000));
	}

	#[test]
	fn selection_ranges_toggles_and_splices() {
		let mut s = Selection::new();
		s.select_only(5);
		s.extend_to(2);
		assert_eq!(s.iter().collect::<Vec<_>>(), [2, 3, 4, 5]);
		assert_eq!((s.cursor(), s.anchor()), (Some(2), Some(5)));
		s.extend_to(7);
		assert_eq!(s.iter().collect::<Vec<_>>(), [5, 6, 7], "extension replaces the range");
		s.toggle(6);
		s.toggle(10);
		assert_eq!(s.iter().collect::<Vec<_>>(), [5, 7, 10]);
		s.toggle(6);
		assert_eq!(s.ranges(), [5..8, 10..11], "toggling back merges");
		assert_eq!(s.len(), 4);
		assert!(s.contains(7) && !s.contains(8) && !s.contains(4));

		// Expanding row 5 (3 children at 6): new rows unselected, later shift.
		s.splice(6, 0, 3);
		assert_eq!(s.iter().collect::<Vec<_>>(), [5, 9, 10, 13]);
		assert_eq!(s.cursor(), Some(9));
		// Collapsing it again restores the rows and merges.
		s.splice(6, 3, 0);
		assert_eq!(s.ranges(), [5..8, 10..11]);
		// Deleting rows 6..11 drops them; the cursor inside moves before.
		s.set_cursor(8);
		s.splice(6, 5, 0);
		assert_eq!(s.iter().collect::<Vec<_>>(), [5]);
		assert_eq!(s.cursor(), Some(5));
		s.clear_to_cursor();
		assert_eq!((s.len(), s.anchor()), (1, Some(5)));
		s.select_all(3);
		assert_eq!(s.iter().collect::<Vec<_>>(), [0, 1, 2]);
	}

	#[test]
	fn type_ahead_cycles_repeated_chars_and_resets() {
		let names = ["Cargo.toml", "crates", "docs", "cc.rs", "Cleanup"];
		let name = |row: usize| names[row];
		let mut t = TypeAhead::new();
		t.push('c', 0.0);
		assert_eq!(t.find(5, 0, name), Some(1), "one char starts after the cursor");
		t.push('c', 100.0);
		assert!(t.is_cycle());
		assert_eq!(t.find(5, 1, name), Some(3));
		t.push('C', 200.0);
		assert_eq!(t.find(5, 3, name), Some(4), "case folds");
		assert_eq!(t.find(5, 4, name), Some(0), "wraps");
		assert_eq!(t.deadline(), Some(1000.0));
		assert!(!t.expire(999.0));
		t.push('r', 900.0);
		assert_eq!(t.buffer(), "ccCr");
		assert!(!t.is_cycle());
		assert_eq!(t.find(5, 0, name), None);
		t.push('c', 2000.0);
		t.push('r', 2100.0);
		assert_eq!(t.buffer(), "cr", "a pause starts over");
		assert_eq!(t.find(5, 1, name), Some(1), "multi-char matches include the cursor");
		assert!(t.expire(2900.0));
		assert_eq!(t.find(5, 0, name), None, "empty finds nothing");
	}
}
