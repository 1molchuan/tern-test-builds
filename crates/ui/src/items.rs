//! Engine virtual containers: long lists whose window the engine keeps.
//!
//! A virtual container is an element whose children are the mounted items
//! of a longer sequence. The engine keeps every item's extent along the
//! container's axis, by key (measured off the item's box once laid out,
//! estimated before: [`Extents`]) or by a uniform stride, and stands in for
//! the items not mounted with layout-only padding on the container (no
//! spacer elements: client size, scroll range and backgrounds include it as
//! they include padding). After each layout it picks the items the
//! container's clip viewport reaches ([`crate::visibility`]), with one
//! clip extent of overscan each way once the window has painted, holding
//! the mounted window while it covers that; the app only builds and
//! releases items:
//!
//! - pulled: [`Document::wanted_items`] says which, the app mounts them as the
//!   container's children in order and reports them with
//!   [`Document::set_mounted_items`];
//! - closure-driven: [`Ui::set_items`] registers how to build and release item
//!   `i`, and [`settle_items`] (run by [`crate::run_callbacks`]) does the rest.
//!
//! Measured sizes replacing estimates above the scrollport are absorbed by
//! scroll anchoring ([`crate::anchor`]). The axis is the block axis, or the
//! inline axis of a flex row. Past [`MAX_EXTENT`] the items' extent maps
//! onto a scroll range that long, the window moving with each scroll
//! (anchoring is off inside such a container).
//!
//! # Example
//!
//! ```ignore
//! ui.sync_items(list, rows.iter().map(|r| (r.id, r.revision)), |_, _| 24.0);
//! ui.flush();
//! let wanted = ui.wanted_items(list);
//! let elements: Vec<NodeId> = wanted.clone().map(|i| mount_row(&mut ui, list, i)).collect();
//! ui.set_mounted_items(list, wanted.start, &elements);
//! ```

#[cfg(test)]
#[allow(clippy::literal_string_with_formatting_args, reason = "test CSS contains braces")]
mod tests;

use std::{
	ops::Range,
	sync::atomic::{AtomicU64, Ordering},
};

use smallvec::SmallVec;

use crate::{
	Document, Extents, HasUi, NodeId, ScrollBehavior, ScrollBlock, Slice, Ui,
	css::{Keyword as K, Property as P},
	input, layout,
	visibility::Geometry,
};

/// Longest extent (CSS px) a container lays its items over: 2²⁴, below
/// which `f32` holds every whole px. Longer sequences map onto it.
pub const MAX_EXTENT: f32 = 16_777_216.0;

/// Least overscan (px) each way once a window has painted.
const OVERSCAN_MIN: f32 = 320.0;

/// Mount rounds one [`settle_items`] runs at most.
const SETTLE_ROUNDS: usize = 3;

/// Item extents of a virtual container.
enum Model {
	/// Keyed, measured items.
	Keyed(Extents<u64>),
	/// `len` items `stride` px each, end to end.
	Uniform { len: usize, stride: f32 },
}

impl Model {
	const fn len(&self) -> usize {
		match self {
			Self::Keyed(e) => e.len(),
			Self::Uniform { len, .. } => *len,
		}
	}

	const fn gap(&self) -> f32 {
		match self {
			Self::Keyed(e) => e.gap(),
			Self::Uniform { .. } => 0.0,
		}
	}

	fn extent(&self, i: usize) -> f32 {
		match self {
			Self::Keyed(e) => e.extent(i),
			Self::Uniform { stride, .. } => *stride,
		}
	}

	fn top(&self, i: usize) -> f32 {
		match self {
			Self::Keyed(e) => e.top(i),
			#[expect(clippy::cast_possible_truncation, reason = "px")]
			Self::Uniform { len, stride } => (i.min(*len) as f64 * f64::from(*stride)) as f32,
		}
	}

	fn total(&self) -> f32 {
		match self {
			Self::Keyed(e) => e.total(),
			Self::Uniform { len, .. } => self.top(*len),
		}
	}

	fn at(&self, y: f32) -> Option<usize> {
		match self {
			Self::Keyed(e) => e.at(y),
			Self::Uniform { len: 0, .. } => None,
			Self::Uniform { len, stride } => Some(stride_index(y, *stride).min(*len - 1)),
		}
	}

	fn range(&self, lo: f32, hi: f32) -> Range<usize> {
		match self {
			Self::Keyed(e) => e.range(lo, hi),
			Self::Uniform { len, stride } => {
				if hi < 0.0 {
					return 0..0;
				}
				let end = (stride_index(hi, *stride) + 1).min(*len);
				stride_index(lo, *stride).min(end)..end
			},
		}
	}

	fn span(&self, range: Range<usize>) -> Slice {
		match self {
			Self::Keyed(e) => e.span(range),
			Self::Uniform { len, .. } => Slice {
				above: self.top(range.start),
				below: self.total() - self.top(range.end.min(*len)),
				range,
			},
		}
	}

	/// The items `bounds` widened by `over` each way reaches, with what of
	/// `held` (the mounted window) lies within `hold` of `bounds` each way:
	/// a viewport moving a little mounts nothing, and one moving on keeps
	/// what it just showed.
	fn wanted(&self, bounds: (f32, f32), over: f32, hold: f32, held: Range<usize>) -> Range<usize> {
		if bounds.1 <= bounds.0 {
			return 0..0;
		}
		let need = self.range(bounds.0 - over, bounds.1 + over);
		if held.is_empty() || need.is_empty() || held.end > self.len() {
			return need;
		}
		let hold = self.range(bounds.0 - hold, bounds.1 + hold);
		let keep = held.start.max(hold.start)..held.end.min(hold.end);
		if keep.is_empty() || keep.start > need.end || need.start > keep.end {
			return need;
		}
		need.start.min(keep.start)..need.end.max(keep.end)
	}
}

/// The index of the `stride`-px item at `y`, 0 above the first.
fn stride_index(y: f32, stride: f32) -> usize {
	if stride <= 0.0 || y <= 0.0 {
		return 0;
	}
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "non-negative")]
	let index = (f64::from(y) / f64::from(stride)).floor() as usize;
	index
}

/// Hands out [`Virtual::instance`]s.
static INSTANCES: AtomicU64 = AtomicU64::new(0);

/// The state of one virtual container.
pub struct Virtual {
	/// The items' extents.
	model:       Model,
	/// Identifies this model of the items ([`ItemsRevision`]): taken anew
	/// whenever the model is replaced.
	instance:    u64,
	/// DOM children per item (a grid row's cells).
	span:        usize,
	/// The items mounted.
	window:      Range<usize>,
	/// Their elements, `span` per item, in order.
	elements:    Vec<NodeId>,
	/// Their keys (keyed items), to follow them through edits.
	keys:        Vec<u64>,
	/// The items the clip viewport reaches.
	wanted:      Range<usize>,
	/// Layout-only padding `[start, end]` on `axis` standing in for the
	/// items before and after the window.
	pads:        [f32; 2],
	/// The container's own CSS padding `[start, end]` on `axis`.
	css:         [f32; 2],
	/// The axis items stack along: 1 the block axis (y), 0 a flex row's
	/// inline axis (x).
	axis:        usize,
	/// The paint frame of the first non-empty window: overscan applies
	/// once it painted.
	painted:     Option<u64>,
	/// Item px per scrolled px (1 below [`MAX_EXTENT`]).
	scale:       f32,
	/// The viewport's start below the items' origin as last checked: real
	/// px and item px.
	view:        (f32, f32),
	/// The item kept mounted wherever the window is
	/// ([`Document::pin_item`]; closure-driven containers).
	pinned:      Option<usize>,
	/// The pinned item and its element while outside the window.
	pin_element: Option<(usize, NodeId)>,
	/// The container scrolls its items itself: the stand-in rides on the
	/// first and last mounted elements' margins ([`Self::carried`]), as
	/// padding would size the container's own box.
	scrolls:     bool,
}

impl Virtual {
	fn new(model: Model) -> Self {
		Self {
			model,
			instance: INSTANCES.fetch_add(1, Ordering::Relaxed),
			span: 1,
			window: 0..0,
			elements: Vec::new(),
			keys: Vec::new(),
			wanted: 0..0,
			pads: [0.0; 2],
			css: [0.0; 2],
			axis: 1,
			painted: None,
			scale: 1.0,
			view: (0.0, 0.0),
			pinned: None,
			pin_element: None,
			scrolls: false,
		}
	}

	/// Whether the items map onto a shorter scroll range (past
	/// [`MAX_EXTENT`]): they move with each scroll.
	pub fn mapped(&self) -> bool {
		self.scale > 1.0
	}

	/// Takes the container's axis (`inline`: a flex row), CSS padding on it
	/// and whether it scrolls along it for this layout; returns the padding
	/// to lay out with: the window's stand-in added, unless the container
	/// scrolls (padding would grow its box past its own size; its edge items
	/// carry the stand-in instead, [`Self::carried`]).
	pub fn padding(&mut self, inline: bool, css: [f32; 2], scrolls: bool) -> [f32; 2] {
		self.axis = usize::from(!inline);
		self.css = css;
		self.scrolls = scrolls && self.span == 1;
		if self.scrolls {
			css
		} else {
			[css[0] + self.pads[0], css[1] + self.pads[1]]
		}
	}

	/// `padding` (`[top, right, bottom, left]`, as laid out) without the
	/// stand-in for the items outside the window.
	pub fn css_padding(&self, mut padding: [f32; 4]) -> [f32; 4] {
		if self.scrolls {
			return padding;
		}
		let [start, end] = if self.axis == 1 { [0, 2] } else { [3, 1] };
		padding[start] = (padding[start] - self.pads[0]).max(0.0);
		padding[end] = (padding[end] - self.pads[1]).max(0.0);
		padding
	}

	/// The stand-in mounted element `el` carries on its margins `[start,
	/// end]` along the axis: the first one the space before the window, the
	/// last one the space after it, in a container that scrolls itself.
	pub fn carried(&self, el: NodeId) -> [f32; 2] {
		if !self.scrolls {
			return [0.0; 2];
		}
		[
			if self.elements.first() == Some(&el) {
				self.pads[0]
			} else {
				0.0
			},
			if self.elements.last() == Some(&el) {
				self.pads[1]
			} else {
				0.0
			},
		]
	}

	/// The axis items stack along: 1 the block axis, 0 a flex row's inline
	/// axis.
	pub const fn axis(&self) -> usize {
		self.axis
	}

	/// The elements carrying the stand-in ([`Self::carried`]).
	fn carriers(&self) -> [Option<NodeId>; 2] {
		if self.scrolls {
			[self.elements.first().copied(), self.elements.last().copied()]
		} else {
			[None; 2]
		}
	}

	/// Where the pinned item's element sits while outside the window: its
	/// start inset in the container's padding box, on the container's axis
	/// (`None` for any other element).
	pub fn pin_inset(&self, element: NodeId) -> Option<(usize, f32)> {
		let (i, _) = self.pin_element.filter(|&(_, el)| el == element)?;
		let at = self
			.slot_top(i)
			.clamp(0.0, MAX_EXTENT - self.model.extent(i));
		Some((self.axis, self.css[0] + at))
	}

	/// Whether the pinned item's element lies outside the window (it is
	/// positioned against the container).
	pub const fn pins(&self) -> bool {
		self.pin_element.is_some()
	}

	/// Mounted item `index`'s first element, while the elements match the
	/// window (between an edit of the items and the app mounting again, they
	/// may not).
	fn element(&self, index: usize) -> Option<NodeId> {
		let aligned = self.elements.len() == self.window.len() * self.span;
		(aligned && self.window.contains(&index))
			.then(|| self.elements[(index - self.window.start) * self.span])
	}

	/// Item `i`'s slot start (px from the items' origin) as laid out with the
	/// window where it is: mapped items keep their offset from the viewport
	/// start in item px.
	fn slot_top(&self, i: usize) -> f32 {
		let top = self.model.top(i);
		if self.mapped() {
			self.view.0 + (top - self.view.1)
		} else {
			top
		}
	}

	/// The item at `y` px from the items' origin, as [`Self::slot_top`]
	/// lays them out.
	fn slot_at(&self, y: f32) -> Option<usize> {
		self.model.at(if self.mapped() {
			self.view.1 + (y - self.view.0)
		} else {
			y
		})
	}

	/// The scroll position (px from the items' origin) showing the slot
	/// `[start, end)` (item px) aligned by `block` in a viewport `view` px
	/// long, the viewport starting `current` px from the origin now.
	fn align(&self, start: f32, end: f32, view: f32, current: f32, block: ScrollBlock) -> f32 {
		if !self.mapped() {
			return input::align_axis(start - current, end - current, 0.0, view, current, block);
		}
		// In item px (the viewport starts `view.1` in), then back to the
		// scroll range through the mapping the next check applies.
		let at = self.view.1;
		let to = input::align_axis(start - at, end - at, 0.0, view, at, block);
		if to <= 0.0 { to } else { to / self.scale }
	}

	/// The padding standing in for the items outside the window, the
	/// viewport starting `real` px below the items' origin (`at` in item
	/// px).
	fn pads_at(&self, real: f32, at: f32) -> [f32; 2] {
		let len = self.model.len();
		let w = self.window.start.min(len)..self.window.end.min(len);
		let total = self.model.total();
		if w.is_empty() {
			return [0.0, total.min(MAX_EXTENT)];
		}
		let gap = self.model.gap();
		let s = self.model.span(w.clone());
		let above = s.above + if w.start > 0 { gap } else { 0.0 };
		let below = s.below + if w.end < len { gap } else { 0.0 };
		if !self.mapped() {
			return [above, below];
		}
		// The window sits where it would relative to the viewport.
		let mounted = (total - above - below).max(0.0);
		let first = (real + above - at).clamp(0.0, (MAX_EXTENT - mounted).max(0.0));
		[first, (MAX_EXTENT - first - mounted).max(0.0)]
	}

	/// Whether the mounted items (and the pinned one) differ from what the
	/// viewport wants.
	fn pending(&self) -> bool {
		let pin_out = self
			.pinned
			.filter(|&p| p < self.model.len() && !self.wanted.contains(&p));
		self.wanted != self.window || pin_out != self.pin_element.map(|(i, _)| i)
	}

	/// Follows the mounted items through a change of the sequence until the
	/// app mounts again: keyed items' window spans where their keys are now;
	/// a uniform window past the end is laid out clamped (its elements stay
	/// the app's to release).
	fn follow(&mut self) {
		// Until the next check, what was wanted stays within the items.
		let len = self.model.len();
		self.wanted = self.wanted.start.min(len)..self.wanted.end.min(len);
		if let Model::Keyed(e) = &self.model {
			let indices = self.keys.iter().filter_map(|k| e.index(k));
			let (first, end) = indices.fold((usize::MAX, 0), |(lo, hi), i| (lo.min(i), hi.max(i + 1)));
			self.window = if first < end { first..end } else { 0..0 };
		}
		if self.pinned.is_some_and(|p| p >= self.model.len()) {
			self.pinned = None;
		}
		self.pads = self.pads_at(self.view.0, self.view.1);
	}
}

/// Measures the mounted items of keyed container `c` off their boxes.
fn measure(doc: &mut Document, c: NodeId) {
	let Some(v) = doc.virtuals.get(&c) else {
		return;
	};
	if !matches!(v.model, Model::Keyed(_)) {
		return;
	}
	let (axis, span) = (v.axis, v.span);
	let cs = &doc.nodes[c].style.computed;
	let flowing =
		matches!(cs.keyword(P::Display), Some(K::Flex | K::InlineFlex | K::Grid | K::InlineGrid));
	let gap = if !flowing {
		0.0
	} else if axis == 1 {
		cs.px(P::RowGap, 0.0)
	} else {
		cs.px(P::ColumnGap, 0.0)
	};
	// (key, px, after); px NaN: laid out without a box.
	let mut records: SmallVec<[(u64, f32, f32); 32]> = SmallVec::new();
	for (&key, cells) in v.keys.iter().zip(v.elements.chunks(span)) {
		let mut lo = f32::MAX;
		let mut hi = f32::MIN;
		let mut after = 0.0;
		let mut attached = false;
		for &el in cells {
			let n = &doc.nodes[el];
			if n.parent != Some(c) {
				continue;
			}
			attached = true;
			if !n.layout.has_box {
				continue;
			}
			let l = &n.layout;
			let m = l.margins();
			// Margins as the CSS gives them, without a stand-in carried.
			let [before, after_window] = v.carried(el);
			let (at, size, ms, me) = if axis == 1 {
				(l.y, l.height, m[0] - before, m[2] - after_window)
			} else {
				(l.x, l.width, m[3] - before, m[1] - after_window)
			};
			lo = lo.min(at - ms);
			if at + size + me > hi {
				hi = at + size + me;
				after = me;
			}
		}
		if hi >= lo {
			records.push((key, hi - lo, after));
		} else if attached {
			// `display: none`: no room, nor a gap.
			records.push((key, f32::NAN, 0.0));
		}
	}
	let Some(v) = doc.virtuals.get_mut(&c) else {
		return;
	};
	if let Model::Keyed(e) = &mut v.model {
		e.set_gap(gap);
		for (key, px, after) in records {
			if px.is_nan() {
				e.record_none(&key);
			} else {
				e.record(&key, px, after);
			}
		}
	}
}

/// The window pass of [`crate::visibility::check`] over `containers`:
/// measures their mounted items, picks the wanted ones and sizes the
/// stand-in padding; true when a padding changed (another layout follows).
pub fn check(doc: &mut Document, geometry: &mut Geometry, containers: &[NodeId]) -> bool {
	let (lazy, frame) = (doc.visibility.lazy, doc.paint.frame);
	let mut changed = false;
	for &c in containers {
		if !doc.contains(c) {
			doc.virtuals.remove(&c);
			continue;
		}
		// A hidden container keeps its window.
		let Some(place) = geometry.place(doc, c) else {
			continue;
		};
		measure(doc, c);
		let border = doc.nodes[c].layout.border;
		let Some(v) = doc.virtuals.get_mut(&c) else {
			continue;
		};
		let a = v.axis;
		let origin = place.content[a] + if a == 1 { border[0] } else { border[3] } + v.css[0];
		let (lo, hi) = if a == 1 {
			(place.inner.y, place.inner.bottom())
		} else {
			(place.inner.x, place.inner.right())
		};
		let view = (hi - lo).max(0.0);
		let total = v.model.total();
		v.scale = if total > MAX_EXTENT && MAX_EXTENT > view {
			(total - view) / (MAX_EXTENT - view)
		} else {
			1.0
		};
		let real = lo - origin;
		let at = if v.mapped() {
			real.max(0.0).mul_add(v.scale, real.min(0.0))
		} else {
			real
		};
		v.view = (real, at);
		let painted = v.painted.is_some_and(|p| frame > p);
		let reach = view.max(OVERSCAN_MIN);
		let over = if painted { reach } else { 0.0 };
		v.wanted = if lazy {
			// What is mounted stays while within three overscans, painted or
			// not: keeping it costs nothing new.
			v.model
				.wanted((at, at + view), over, reach * 3.0, v.window.clone())
		} else {
			0..v.model.len()
		};
		if !v.wanted.is_empty() && v.painted.is_none() {
			v.painted = Some(frame);
		}
		let waits = !painted && v.painted.is_some();
		let pads = v.pads_at(real, at);
		if pads != v.pads {
			v.pads = pads;
			let carriers = v.carriers();
			doc.mark_layout(c);
			for el in carriers.into_iter().flatten() {
				doc.mark_layout(el);
			}
			changed = true;
		}
		// Overscan waits for the window's first paint: check again after it.
		if waits && !doc.visibility.awaiting.contains(&c) {
			doc.visibility.awaiting.push(c);
			doc.wake_at(doc.now);
		}
	}
	changed
}

/// A version of a virtual container's items ([`Document::items_revision`]):
/// two equal ones saw the same items, extents and order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemsRevision {
	/// The model the items live in.
	instance: u64,
	/// Its changes.
	model:    u64,
}

/// One item's extent, for hosts that place a position on items
/// ([`Document::item_extent`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ItemExtent {
	/// Identifies the item while it lives (keyed items; uniform items: their
	/// index).
	pub serial:  u64,
	/// Its extent (px): laid out, else estimated.
	pub px:      f32,
	/// The part of `px` after its box (its end margin).
	pub after:   f32,
	/// The constraint epoch it was last laid out in, its content changed
	/// since or not (0: never laid out): a new one means it rewraps.
	pub epoch:   u32,
	/// Its first element while mounted.
	pub element: Option<NodeId>,
}

impl Document {
	/// The virtual state of `container`, made keyed when it is not.
	fn keyed(&mut self, container: NodeId) -> &mut Virtual {
		let v = self
			.virtuals
			.entry(container)
			.or_insert_with(|| Virtual::new(Model::Keyed(Extents::default())));
		if !matches!(v.model, Model::Keyed(_)) {
			*v = Virtual::new(Model::Keyed(Extents::default()));
		}
		v
	}

	/// A change to `container`'s items: the next flush checks its window.
	fn items_changed(&mut self, container: NodeId) {
		if let Some(v) = self.virtuals.get_mut(&container) {
			v.follow();
		}
		self.visibility.touch(container);
		self.mark_layout(container);
	}

	/// Takes `items` (key, content stamp; in order) as the keyed items of
	/// virtual container `container`, making it one on the first call. An
	/// item already present keeps its measured extent; `estimate` (with the
	/// item's new index) stands in for a new one, or one whose stamp changed
	/// before it was laid out. True when anything changed.
	pub fn sync_items(
		&mut self,
		container: NodeId,
		items: impl IntoIterator<Item = (u64, u64)>,
		estimate: impl FnMut(usize, &u64) -> f32,
	) -> bool {
		let Model::Keyed(e) = &mut self.keyed(container).model else {
			unreachable!("keyed() makes the model keyed")
		};
		let changed = e.sync(items, estimate);
		if changed {
			self.items_changed(container);
		}
		changed
	}

	/// Takes `len` items `stride` px each (end to end) as the items of
	/// virtual container `container`, making it one on the first call.
	pub fn set_uniform_items(&mut self, container: NodeId, len: usize, stride: f32) {
		let v = self
			.virtuals
			.entry(container)
			.or_insert_with(|| Virtual::new(Model::Uniform { len, stride }));
		let model = Model::Uniform { len, stride: stride.max(0.0) };
		match v.model {
			Model::Uniform { len: l, stride: s } if l == len && s == stride => return,
			_ => {
				v.model = model;
				v.instance = INSTANCES.fetch_add(1, Ordering::Relaxed);
			},
		}
		self.items_changed(container);
	}

	/// Sets how many consecutive children make one item of `container` (a
	/// grid row's cells; 1 by default). Pull-mode containers only.
	pub fn set_item_span(&mut self, container: NodeId, span: usize) {
		if let Some(v) = self.virtuals.get_mut(&container)
			&& v.span != span.max(1)
		{
			v.span = span.max(1);
			v.window = 0..0;
			v.elements.clear();
			v.keys.clear();
			self.items_changed(container);
		}
	}

	/// Makes `container` an ordinary element again: its padding stand-in
	/// goes, its children stay.
	pub fn clear_items(&mut self, container: NodeId) {
		if self.virtuals.remove(&container).is_some() {
			self.mark_layout(container);
		}
	}

	/// Replaces item `key`'s estimate (until it is measured); true when its
	/// extent changed.
	pub fn set_item_estimate(&mut self, container: NodeId, key: u64, px: f32) -> bool {
		let Some(Virtual { model: Model::Keyed(e), .. }) = self.virtuals.get_mut(&container) else {
			return false;
		};
		let changed = e.set_estimate(&key, px);
		if changed {
			self.items_changed(container);
		}
		changed
	}

	/// Changes item `key`'s content stamp, re-estimating it when never
	/// measured (its last measurement stands in until it is laid out
	/// again); true when it changed.
	pub fn restamp_item(
		&mut self,
		container: NodeId,
		key: u64,
		stamp: u64,
		estimate: impl FnOnce() -> f32,
	) -> bool {
		let Some(Virtual { model: Model::Keyed(e), .. }) = self.virtuals.get_mut(&container) else {
			return false;
		};
		let changed = e.restamp(&key, stamp, estimate);
		if changed {
			self.items_changed(container);
		}
		changed
	}

	/// Takes `width` and `line` (px) as the constraint `container`'s
	/// measurements hold under: a change keeps them as extents, inexact
	/// until laid out again; true when it changed.
	pub fn constrain_items(&mut self, container: NodeId, width: f32, line: f32) -> bool {
		let Some(Virtual { model: Model::Keyed(e), .. }) = self.virtuals.get_mut(&container) else {
			return false;
		};
		let changed = e.constrain(width, line);
		if changed {
			self.visibility.touch(container);
		}
		changed
	}

	/// The items `container`'s clip viewport wants mounted, as of the last
	/// flush (empty for an unknown container).
	pub fn wanted_items(&self, container: NodeId) -> Range<usize> {
		self
			.virtuals
			.get(&container)
			.map_or(0..0, |v| v.wanted.clone())
	}

	/// The items mounted in `container` ([`Self::set_mounted_items`]).
	pub fn mounted_items(&self, container: NodeId) -> Range<usize> {
		self
			.virtuals
			.get(&container)
			.map_or(0..0, |v| v.window.clone())
	}

	/// Whether `container`'s mounted items differ from the wanted ones.
	pub fn items_pending(&self, container: NodeId) -> bool {
		self.virtuals.get(&container).is_some_and(Virtual::pending)
	}

	/// Reports that `container`'s children are now exactly the items
	/// `first..` as `elements` (item span each, in order). Elements must be
	/// the container's children; other children are not items.
	pub fn set_mounted_items(&mut self, container: NodeId, first: usize, elements: &[NodeId]) {
		self.mount(container, first, elements, None);
	}

	/// [`Self::set_mounted_items`] with the pinned item and its element
	/// outside the window.
	fn mount(
		&mut self,
		container: NodeId,
		first: usize,
		elements: &[NodeId],
		pin: Option<(usize, NodeId)>,
	) {
		let Some(v) = self.virtuals.get_mut(&container) else {
			return;
		};
		debug_assert!(elements.len().is_multiple_of(v.span), "whole items");
		let len = v.model.len();
		let first = first.min(len);
		let end = (first + elements.len() / v.span).min(len);
		let old_carriers = v.carriers();
		v.window = first..end;
		v.elements.clear();
		v.elements
			.extend_from_slice(&elements[..(end - first) * v.span]);
		v.keys.clear();
		if let Model::Keyed(e) = &v.model {
			v.keys.extend((first..end).map(|i| *e.key(i)));
		}
		v.pads = v.pads_at(v.view.0, v.view.1);
		let carriers = [old_carriers, v.carriers()];
		let old = std::mem::replace(&mut v.pin_element, pin);
		debug_assert!(
			elements
				.iter()
				.all(|&el| self.nodes[el].parent == Some(container)),
			"mounted items are the container's children"
		);
		if old != pin {
			for (_, el) in [old, pin].into_iter().flatten() {
				self.mark_layout(el);
			}
		}
		for el in carriers.into_iter().flatten().flatten() {
			self.mark_layout(el);
		}
		self.visibility.touch(container);
		self.mark_layout(container);
	}

	/// Keeps item `index` mounted wherever the window is (a focused row
	/// scrolled away), or none. Closure-driven containers
	/// ([`Ui::set_items`]) mount it; it is laid out where it would sit.
	pub fn pin_item(&mut self, container: NodeId, index: Option<usize>) {
		if let Some(v) = self.virtuals.get_mut(&container)
			&& v.pinned != index
		{
			v.pinned = index;
			self.visibility.touch(container);
		}
	}

	/// Scrolls `container`'s nearest scroll container (itself, when it
	/// scrolls) so item `index` shows aligned by `block`, per its computed
	/// `scroll-behavior`; the next flush mounts it. Nothing for an unknown
	/// container or item.
	pub fn reveal_item(&mut self, container: NodeId, index: usize, block: ScrollBlock) {
		self.flush();
		let Some(v) = self.virtuals.get(&container) else {
			return;
		};
		if index >= v.model.len() {
			return;
		}
		let (axis, top) = (v.axis, v.model.top(index));
		let end = top + v.model.extent(index);
		let scroller = if input::programmatic_scroller(self, container) {
			Some(container)
		} else {
			std::iter::successors(layout::layout_parent(self, container), |&n| {
				layout::layout_parent(self, n)
			})
			.find(|&n| input::programmatic_scroller(self, n))
		};
		let Some(scroller) = scroller else {
			return;
		};
		let n = &self.nodes[scroller];
		let border = n.layout.border;
		let pad = if axis == 1 { border[0] } else { border[3] };
		let current = n.scroll;
		// The items' origin in the scroller's scrolled content, padding-box
		// relative.
		let base = v.css[0]
			+ if scroller == container {
				0.0
			} else {
				let border = self.nodes[container].layout.border;
				self.offset_in(container, scroller)[axis] - pad
					+ if axis == 1 { border[0] } else { border[3] }
			};
		let client = self.client_size(scroller)[axis];
		let to = base + v.align(top, end, client, current[axis] - base, block);
		let [x, y] = if axis == 1 {
			[current[0], to]
		} else {
			[to, current[1]]
		};
		self.scroll_to(scroller, x, y, ScrollBehavior::Auto);
	}

	/// Where item `index` starts, in px from `container`'s padding-box
	/// start on its axis: as laid out while mounted, else where its extent
	/// places it with the window where it is (past [`MAX_EXTENT`], near the
	/// viewport only: [`Document::reveal_item`] scrolls to far items).
	pub fn item_top(&self, container: NodeId, index: usize) -> f32 {
		let Some(v) = self.virtuals.get(&container) else {
			return 0.0;
		};
		if let Some(el) = v.element(index)
			&& self.nodes[el].layout.has_box
		{
			let l = &self.nodes[el].layout;
			let border = self.nodes[container].layout.border;
			let m = l.margins();
			let carried = v.carried(el)[0];
			return if v.axis == 1 {
				l.y - border[0] - (m[0] - carried)
			} else {
				l.x - border[3] - (m[3] - carried)
			};
		}
		v.css[0] + v.slot_top(index)
	}

	/// The item at `px` from `container`'s padding-box start on its axis
	/// (clamped to the items; `None` when there are none).
	pub fn item_at(&self, container: NodeId, px: f32) -> Option<usize> {
		let v = self.virtuals.get(&container)?;
		v.slot_at(px - v.css[0])
	}

	/// The extent of all of `container`'s items (px, unmapped), gaps
	/// included.
	pub fn items_total(&self, container: NodeId) -> f32 {
		self
			.virtuals
			.get(&container)
			.map_or(0.0, |v| v.model.total())
	}

	/// How many items `container` has.
	pub fn items_len(&self, container: NodeId) -> usize {
		self.virtuals.get(&container).map_or(0, |v| v.model.len())
	}

	/// The version of `container`'s items: moves whenever an item's
	/// extent, identity or place moves (not when another one mounts).
	/// Hosts mirroring [`Self::item_extent`] rebuild only when it moved;
	/// `None` for an unknown container.
	pub fn items_revision(&self, container: NodeId) -> Option<ItemsRevision> {
		let v = self.virtuals.get(&container)?;
		let model = match &v.model {
			Model::Keyed(e) => e.revision(),
			Model::Uniform { .. } => 0,
		};
		Some(ItemsRevision { instance: v.instance, model })
	}

	/// The first element of mounted item `index` (the pinned one's too).
	pub fn item_element(&self, container: NodeId, index: usize) -> Option<NodeId> {
		let v = self.virtuals.get(&container)?;
		v.element(index)
			.or_else(|| v.pin_element.filter(|&(i, _)| i == index).map(|(_, el)| el))
	}

	/// The mounted item `el` (an item's element or inside one) belongs to.
	pub fn item_index(&self, container: NodeId, el: NodeId) -> Option<usize> {
		let v = self.virtuals.get(&container)?;
		let item = self
			.inclusive_ancestors(el)
			.find(|&a| self.nodes[a].parent == Some(container))?;
		if let Some((i, el)) = v.pin_element
			&& el == item
		{
			return Some(i);
		}
		if v.elements.len() != v.window.len() * v.span {
			return None;
		}
		let k = v.elements.iter().position(|&e| e == item)?;
		Some(v.window.start + k / v.span)
	}

	/// Item `index`'s extent and identity (a host's position ruler).
	///
	/// # Panics
	///
	/// When `index` is out of range of a known container.
	pub fn item_extent(&self, container: NodeId, index: usize) -> ItemExtent {
		let Some(v) = self.virtuals.get(&container) else {
			return ItemExtent { serial: 0, px: 0.0, after: 0.0, epoch: 0, element: None };
		};
		let element = self.item_element(container, index);
		match &v.model {
			Model::Keyed(e) => ItemExtent {
				serial: e.serial(index),
				px: e.extent(index),
				after: e.after(index),
				epoch: e.laid_out_in(index),
				element,
			},
			Model::Uniform { stride, .. } => {
				ItemExtent { serial: index as u64, px: *stride, after: 0.0, epoch: 1, element }
			},
		}
	}
}

/// Builds item `i`'s element (detached; the engine places it).
pub type Mount<A> = Box<dyn FnMut(&mut A, usize) -> NodeId>;

/// Releases item `i`'s element, already detached: the app removes it
/// ([`Ui::remove`]) or keeps it for reuse.
pub type Unmount<A> = Box<dyn FnMut(&mut A, usize, NodeId)>;

/// Builds and releases a closure-driven virtual container's items
/// ([`Ui::set_items`]); [`settle_items`] runs them whenever the wanted
/// window changes.
pub struct Items<A> {
	/// Builds item `i`'s element.
	pub mount:   Mount<A>,
	/// Releases item `i`'s element.
	pub unmount: Unmount<A>,
}

impl<A: 'static> Ui<A> {
	/// Makes `container`'s items closure-driven: [`settle_items`] mounts and
	/// releases them through `items`. Its items come from
	/// [`Document::set_uniform_items`]; each is one element.
	pub fn set_items(&mut self, container: NodeId, items: Items<A>) {
		self.items.insert(container, items);
		self.doc.visibility.touch(container);
	}

	/// Takes `container`'s item builders back (it stops settling).
	pub fn take_items(&mut self, container: NodeId) -> Option<Items<A>> {
		self.items.remove(&container)
	}
}

/// Mounts and releases the items of closure-driven containers until their
/// windows settle; true while one is still pending.
///
/// Runs at most [`SETTLE_ROUNDS`] rounds, flushing between; a pending one
/// asks for the next frame. [`crate::run_callbacks`] runs it; hosts with a
/// settle loop of their own call it there.
pub fn settle_items<A: HasUi>(app: &mut A) -> bool {
	if app.ui().items.is_empty() {
		return false;
	}
	for _ in 0..SETTLE_ROUNDS {
		app.ui().flush();
		let ui = app.ui();
		let due: SmallVec<[NodeId; 4]> = ui
			.items
			.keys()
			.copied()
			.filter(|&c| ui.items_pending(c))
			.collect();
		if due.is_empty() {
			return false;
		}
		for c in due {
			fill(app, c);
		}
	}
	let ui = app.ui();
	ui.flush();
	let pending = ui.items.keys().any(|&c| ui.items_pending(c));
	if pending {
		let now = ui.now;
		ui.wake_at(now);
	}
	pending
}

/// Mounts `c`'s wanted items through its closures, releasing the others.
fn fill<A: HasUi>(app: &mut A, c: NodeId) {
	let Some(mut items) = app.ui().items.remove(&c) else {
		return;
	};
	let Some(v) = app.ui().virtuals.get(&c) else {
		app.ui().items.insert(c, items);
		return;
	};
	let (wanted, window, old) = (v.wanted.clone(), v.window.clone(), v.elements.clone());
	let (pinned, old_pin) = (v.pinned.filter(|&p| p < v.model.len()), v.pin_element);
	// Old window items leave, the pinned one staying as the pin.
	let mut pin = None;
	for (k, i) in window.clone().enumerate() {
		if wanted.contains(&i) {
			continue;
		}
		if Some(i) == pinned {
			pin = Some((i, old[k]));
		} else {
			app.ui().detach(old[k]);
			(items.unmount)(app, i, old[k]);
		}
	}
	// The old pin stays, returns into the window or leaves.
	let mut returning = None;
	if let Some((i, el)) = old_pin {
		if Some(i) != pinned {
			app.ui().detach(el);
			(items.unmount)(app, i, el);
		} else if wanted.contains(&i) {
			returning = Some((i, el));
		} else {
			pin = Some((i, el));
		}
	}
	let mut elements = Vec::with_capacity(wanted.len());
	let mut fresh = Vec::with_capacity(wanted.len());
	for i in wanted.clone() {
		if window.contains(&i) {
			elements.push(old[i - window.start]);
			fresh.push(false);
			continue;
		}
		let el = match returning {
			Some((r, el)) if r == i => el,
			_ => (items.mount)(app, i),
		};
		elements.push(el);
		fresh.push(true);
	}
	if let Some(p) = pinned
		&& !wanted.contains(&p)
		&& pin.is_none()
	{
		let el = (items.mount)(app, p);
		app.ui().append(c, el);
		pin = Some((p, el));
	}
	let ui = app.ui();
	// Kept items stay in order: place the new ones before their successors.
	let mut next = None;
	for (k, &el) in elements.iter().enumerate().rev() {
		if fresh[k] {
			ui.insert_before(c, el, next);
		}
		next = Some(el);
	}
	ui.mount(c, wanted.start, &elements, pin);
	ui.items.insert(c, items);
}
