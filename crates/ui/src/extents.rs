//! Keyed extents of a virtualized sequence: the one geometry model every
//! windowed list (a transcript, a nested column, Markdown chunks and
//! sections, code lines) places its items by.
//!
//! Each item is identified by a stable key and carries an estimate, and
//! once laid out a measurement taken off the item's box ([`Extents::record`]).
//! A measurement outlives what made it current:
//!
//! - an item whose content changes (a new `stamp`) keeps its last measurement
//!   as its extent until it is laid out again;
//! - a new layout constraint (a width or font change, [`Extents::invalidate`])
//!   leaves every measurement standing, as an inexact one;
//! - items reordered, inserted or removed around it keep theirs by key.
//!
//! So an extent only ever moves from one laid-out height to another, never
//! back to an estimate, and windows picked by it do not depend on how
//! often their items were mounted. [`Extents::exact`] tells whether an
//! item's extent was laid out under the current content and constraint.
//!
//! Positions are prefix sums kept lazily: a window's spacers, the top of an
//! item and the items a pixel interval reaches cost a binary search.
//!
//! # Example
//!
//! ```
//! use stencil_ui::Extents;
//!
//! let mut list = Extents::<u32>::default();
//! list.sync([(0, 0), (1, 0), (2, 0)], |_, _| 20.0);
//! list.record(&1, 50.0, 0.0);
//! assert_eq!(list.top(2), 70.0);
//! // A new width keeps what was measured, inexact until laid out again.
//! list.invalidate();
//! assert_eq!(list.extent(1), 50.0);
//! assert!(!list.exact(1));
//! ```

use std::{
	borrow::Borrow,
	cell::{Cell, Ref, RefCell},
	hash::Hash,
	ops::Range,
};

use rustc_hash::FxHashMap;

/// One item's laid-out extent.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Measure {
	/// Its extent (px), as [`Extents::record`] took it.
	px:    f32,
	/// The part of `px` after its box (its bottom margin and gap).
	after: f32,
	/// The [`Extents::epoch`] it was taken in.
	epoch: u32,
	/// The item's content stamp it was taken at.
	stamp: u64,
	/// It was laid out with a box: one without (`display: none`) takes no
	/// room, nor the gap after it ([`Extents::record_none`]).
	boxed: bool,
}

/// One item of an [`Extents`].
#[derive(Clone, Debug)]
struct Item<K> {
	key:      K,
	/// Never reused while the [`Extents`] lives: identifies the item to
	/// hosts holding a position on it ([`Extents::serial`]).
	serial:   u64,
	/// Its content stamp ([`Extents::sync`]).
	stamp:    u64,
	/// What stands in for it until it is laid out.
	estimate: f32,
	/// Its last laid-out extent.
	measure:  Option<Measure>,
}

impl<K> Item<K> {
	fn extent(&self) -> f32 {
		self.measure.map_or(self.estimate, |m| m.px)
	}

	/// Whether it takes room, and so a gap after it: estimated, or laid out
	/// with a box.
	fn takes_room(&self) -> bool {
		self.measure.is_none_or(|m| m.boxed)
	}
}

/// Measured and estimated extents of a keyed sequence (see the module docs).
#[derive(Clone, Debug)]
pub struct Extents<K> {
	items:     Vec<Item<K>>,
	/// Index of each key in `items`.
	positions: FxHashMap<K, usize>,
	/// Prefix sums of the items' extents and the gaps between them, brought
	/// up to date on the first read after a change.
	prefix:    RefCell<Vec<f64>>,
	/// `prefix` no longer matches `items`.
	dirty:     Cell<bool>,
	/// Space between consecutive items (px).
	gap:       f32,
	/// Counts layout constraints ([`Extents::invalidate`]), from 1.
	epoch:     u32,
	/// The constraint [`Extents::constrain`] last took.
	bound:     Option<[u32; 2]>,
	/// The next item serial.
	serial:    u64,
	/// Counts changes to the extents ([`Extents::revision`]).
	revision:  u64,
}

impl<K> Default for Extents<K> {
	fn default() -> Self {
		Self {
			items:     Vec::new(),
			positions: FxHashMap::default(),
			prefix:    RefCell::new(Vec::new()),
			dirty:     Cell::new(true),
			gap:       0.0,
			epoch:     1,
			bound:     None,
			serial:    0,
			revision:  0,
		}
	}
}

/// The items a window mounts and the space standing in for the rest
/// ([`Extents::slice`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Slice {
	/// The items mounted, by index.
	pub range: Range<usize>,
	/// The space above them, without the gap that follows it.
	pub above: f32,
	/// The space below them, without the gap that precedes it.
	pub below: f32,
}

impl<K: Clone + Eq + Hash> Extents<K> {
	/// Sets the space between consecutive items; true when it changed.
	pub fn set_gap(&mut self, gap: f32) -> bool {
		let gap = gap.max(0.0);
		if (self.gap - gap).abs() < f32::EPSILON {
			return false;
		}
		self.gap = gap;
		self.touch();
		true
	}

	/// Marks the prefix sums and every projection of the extents out of date.
	fn touch(&mut self) {
		self.dirty.set(true);
		self.revision += 1;
	}

	/// Counts changes to any extent, the gap, the order or the constraint:
	/// a projection of the extents taken at one revision holds until it
	/// moves.
	pub const fn revision(&self) -> u64 {
		self.revision
	}

	/// Starts a new layout constraint: every measurement stays as the
	/// items' extent, inexact until laid out again.
	pub const fn invalidate(&mut self) {
		self.epoch += 1;
		self.revision += 1;
	}

	/// Moves every laid-out extent that takes room by `by` px, its part
	/// after the box with it: a change to the space every item with a box
	/// takes after it (a row gap), known without laying anything out.
	pub fn shift_measures(&mut self, by: f32) {
		for measure in self
			.items
			.iter_mut()
			.filter_map(|item| item.measure.as_mut())
		{
			if measure.px > 0.0 {
				measure.px = (measure.px + by).max(0.0);
				measure.after = (measure.after + by).max(0.0);
			}
		}
		self.touch();
	}

	/// Takes `width` and `line` (px) as the layout constraint, invalidating
	/// the measurements when either changed; true when it did.
	pub fn constrain(&mut self, width: f32, line: f32) -> bool {
		let bound = [width.to_bits(), line.to_bits()];
		if self.bound == Some(bound) {
			return false;
		}
		let first = self.bound.is_none();
		self.bound = Some(bound);
		if !first {
			self.invalidate();
		}
		!first
	}

	/// The current constraint's count, from 1.
	pub const fn epoch(&self) -> u32 {
		self.epoch
	}

	/// Takes `items` (key and content stamp, in order) as the sequence. An
	/// item already present keeps its serial and measurement; `estimate`
	/// (called with its new index) gives what stands in for a new item, or
	/// an item whose stamp changed and has no measurement. True when
	/// anything changed.
	pub fn sync(
		&mut self,
		items: impl IntoIterator<Item = (K, u64)>,
		mut estimate: impl FnMut(usize, &K) -> f32,
	) -> bool {
		let mut old = std::mem::take(&mut self.items);
		let mut changed = false;
		let mut taken = vec![false; old.len()];
		let mut next = Vec::with_capacity(old.len());
		for (index, (key, stamp)) in items.into_iter().enumerate() {
			let found = old
				.get(index)
				.filter(|item| item.key == key)
				.map(|_| index)
				.or_else(|| self.positions.get(&key).copied())
				.filter(|&at| !taken[at]);
			let item = if let Some(at) = found {
				taken[at] = true;
				let mut item = old[at].clone();
				changed |= at != index;
				if item.stamp != stamp {
					item.stamp = stamp;
					if item.measure.is_none() {
						item.estimate = estimate(index, &key);
					}
					changed = true;
				}
				item
			} else {
				changed = true;
				self.serial += 1;
				Item { estimate: estimate(index, &key), key, serial: self.serial, stamp, measure: None }
			};
			next.push(item);
		}
		changed |= next.len() != old.len();
		old.clear();
		self.items = next;
		if changed {
			self.positions.clear();
			self.positions.extend(
				self
					.items
					.iter()
					.enumerate()
					.map(|(i, item)| (item.key.clone(), i)),
			);
			self.touch();
		}
		changed
	}

	/// Changes item `key`'s content stamp, re-estimating it when it has no
	/// measurement; true when it changed.
	pub fn restamp<Q>(&mut self, key: &Q, stamp: u64, estimate: impl FnOnce() -> f32) -> bool
	where
		K: Borrow<Q>,
		Q: Hash + Eq + ?Sized,
	{
		let Some(item) = self.positions.get(key).map(|&i| &mut self.items[i]) else {
			return false;
		};
		if item.stamp == stamp {
			return false;
		}
		item.stamp = stamp;
		if item.measure.is_none() {
			item.estimate = estimate().max(0.0);
		}
		self.touch();
		true
	}

	/// Replaces item `key`'s estimate, which stands in for it until it is
	/// measured; true when its extent changed.
	pub fn set_estimate<Q>(&mut self, key: &Q, px: f32) -> bool
	where
		K: Borrow<Q>,
		Q: Hash + Eq + ?Sized,
	{
		let Some(&i) = self.positions.get(key) else {
			return false;
		};
		self.set_estimate_at(i, px)
	}

	/// [`Self::set_estimate`] by index.
	pub fn set_estimate_at(&mut self, index: usize, px: f32) -> bool {
		let Some(item) = self.items.get_mut(index) else {
			return false;
		};
		let px = px.max(0.0);
		if (item.estimate - px).abs() <= f32::EPSILON {
			return false;
		}
		item.estimate = px;
		let shown = item.measure.is_none();
		if shown {
			self.touch();
		}
		shown
	}

	/// Records item `key` as laid out `px` tall (`after` of which follows
	/// its box) under the current content and constraint; true when its
	/// extent moved by half a pixel or more.
	pub fn record<Q>(&mut self, key: &Q, px: f32, after: f32) -> bool
	where
		K: Borrow<Q>,
		Q: Hash + Eq + ?Sized,
	{
		let Some(&i) = self.positions.get(key) else {
			return false;
		};
		self.record_at(i, px, after)
	}

	/// [`Self::record`] by index.
	pub fn record_at(&mut self, index: usize, px: f32, after: f32) -> bool {
		let epoch = self.epoch;
		let Some(item) = self.items.get_mut(index) else {
			return false;
		};
		let px = px.max(0.0);
		let moved = (item.extent() - px).abs() >= 0.5;
		let measure = Measure { px, after, epoch, stamp: item.stamp, boxed: true };
		if item.measure != Some(measure) {
			item.measure = Some(measure);
			self.touch();
		}
		moved
	}

	/// Records item `key` as laid out without a box (`display: none`): it
	/// takes no room, nor the gap after it, as such an element is no flex or
	/// grid item. True when its extent moved by half a pixel or more.
	pub fn record_none<Q>(&mut self, key: &Q) -> bool
	where
		K: Borrow<Q>,
		Q: Hash + Eq + ?Sized,
	{
		let Some(&i) = self.positions.get(key) else {
			return false;
		};
		let epoch = self.epoch;
		let item = &mut self.items[i];
		let moved = item.extent() >= 0.5 || (item.takes_room() && self.gap > 0.0);
		let measure = Measure { px: 0.0, after: 0.0, epoch, stamp: item.stamp, boxed: false };
		if item.measure != Some(measure) {
			item.measure = Some(measure);
			self.touch();
		}
		moved
	}

	/// How many items there are.
	pub const fn len(&self) -> usize {
		self.items.len()
	}

	/// Whether there are none.
	pub const fn is_empty(&self) -> bool {
		self.items.is_empty()
	}

	/// Item `index`'s key.
	pub fn key(&self, index: usize) -> &K {
		&self.items[index].key
	}

	/// The index of item `key`.
	pub fn index<Q>(&self, key: &Q) -> Option<usize>
	where
		K: Borrow<Q>,
		Q: Hash + Eq + ?Sized,
	{
		self.positions.get(key).copied()
	}

	/// Item `index`'s serial: never reused for another item.
	pub fn serial(&self, index: usize) -> u64 {
		self.items[index].serial
	}

	/// Item `index`'s extent (px): laid out, else estimated.
	pub fn extent(&self, index: usize) -> f32 {
		self.items[index].extent()
	}

	/// The part of item `index`'s extent after its box (its bottom
	/// margin): as laid out, else 0.
	pub fn after(&self, index: usize) -> f32 {
		self.items[index].measure.map_or(0.0, |m| m.after)
	}

	/// The space between consecutive items (px).
	pub const fn gap(&self) -> f32 {
		self.gap
	}

	/// Whether item `index` was ever laid out.
	pub fn measured(&self, index: usize) -> bool {
		self.items[index].measure.is_some()
	}

	/// Whether item `index`'s extent was laid out under its current content
	/// and the current constraint.
	pub fn exact(&self, index: usize) -> bool {
		let item = &self.items[index];
		item
			.measure
			.is_some_and(|m| m.epoch == self.epoch && m.stamp == item.stamp)
	}

	/// The constraint epoch item `index` was last laid out in, whether or
	/// not its content changed since: what its extent's width wraps to; 0
	/// when never laid out.
	pub fn laid_out_in(&self, index: usize) -> u32 {
		self.items[index].measure.map_or(0, |m| m.epoch)
	}

	/// Whether every item's extent is exact.
	pub fn all_exact(&self) -> bool {
		(0..self.items.len()).all(|i| self.exact(i))
	}

	/// The prefix sums, brought up to date.
	fn prefix(&self) -> Ref<'_, Vec<f64>> {
		if self.dirty.get() || self.prefix.borrow().len() != self.items.len() + 1 {
			let mut prefix = self.prefix.borrow_mut();
			prefix.clear();
			prefix.push(0.0);
			let mut top = 0.0;
			// Gaps separate the items that take room.
			let last = self.items.iter().rposition(Item::takes_room).unwrap_or(0);
			for (i, item) in self.items.iter().enumerate() {
				top += f64::from(item.extent());
				if i < last && item.takes_room() {
					top += f64::from(self.gap);
				}
				prefix.push(top);
			}
			self.dirty.set(false);
		}
		self.prefix.borrow()
	}

	/// Item `index`'s top (px from the first item's).
	pub fn top(&self, index: usize) -> f32 {
		#[expect(clippy::cast_possible_truncation, reason = "px")]
		let top = self.prefix()[index.min(self.items.len())] as f32;
		top
	}

	/// The whole sequence's extent, gaps included.
	pub fn total(&self) -> f32 {
		#[expect(clippy::cast_possible_truncation, reason = "px")]
		let total = self.prefix().last().copied().unwrap_or(0.0) as f32;
		total
	}

	/// The index of the item at `y` (px from the first item's top),
	/// clamped to the items; `None` when there are none.
	pub fn at(&self, y: f32) -> Option<usize> {
		if self.items.is_empty() {
			return None;
		}
		let y = f64::from(y);
		Some(
			self.prefix()[1..]
				.partition_point(|&end| end <= y)
				.min(self.items.len() - 1),
		)
	}

	/// The items `lo..hi` (px) reaches.
	pub fn range(&self, lo: f32, hi: f32) -> Range<usize> {
		let prefix = self.prefix();
		let len = self.items.len();
		let (lo, hi) = (f64::from(lo), f64::from(hi));
		let gap = f64::from(self.gap);
		let total = prefix.last().copied().unwrap_or(0.0);
		let first = prefix[1..].partition_point(|&end| {
			let edge = if end < total { end - gap } else { end };
			edge < lo
		});
		let end = prefix[..len].partition_point(|&top| top <= hi);
		first.min(end)..end
	}

	/// `range` mounted, with the space of the items around it.
	pub fn span(&self, range: Range<usize>) -> Slice {
		let prefix = self.prefix();
		let total = prefix.last().copied().unwrap_or(0.0);
		let gap = f64::from(self.gap);
		let above = if range.is_empty() || range.start == 0 {
			prefix[range.start]
		} else {
			prefix[range.start] - gap
		}
		.max(0.0);
		let below = (total - prefix[range.end]).max(0.0);
		#[expect(clippy::cast_possible_truncation, reason = "px")]
		let slice = Slice { range, above: above as f32, below: below as f32 };
		slice
	}
}

#[cfg(test)]
mod tests {
	use super::Extents;

	fn list(n: u32) -> Extents<u32> {
		let mut list = Extents::default();
		list.sync((0..n).map(|k| (k, 0)), |_, _| 10.0);
		list
	}

	#[test]
	fn measurements_survive_reorders_inserts_and_removals_by_key() {
		let mut list = list(4);
		list.record(&2, 40.0, 0.0);
		let serial = list.serial(2);
		list.sync([(9, 0), (2, 0), (0, 0)], |_, _| 5.0);
		assert_eq!(list.index(&2), Some(1));
		assert_eq!(list.extent(1), 40.0);
		assert_eq!(list.serial(1), serial, "a kept item keeps its identity");
		assert_eq!(list.extent(0), 5.0, "a new item stands in by its estimate");
		assert_eq!(list.total(), 55.0);
	}

	#[test]
	fn a_measurement_is_never_replaced_by_an_estimate() {
		let mut list = list(2);
		list.record(&0, 80.0, 0.0);
		// New content: the old height stays until laid out again.
		list.sync([(0, 1), (1, 0)], |_, _| 3.0);
		assert_eq!(list.extent(0), 80.0);
		assert!(!list.exact(0));
		assert_eq!(list.laid_out_in(0), 1, "still laid out at the same width");
		assert_eq!(list.laid_out_in(1), 0, "never laid out");
		assert!(!list.set_estimate(&0, 3.0), "a measured item ignores estimates");
		// A new constraint: inexact, same extent.
		assert!(!list.constrain(100.0, 17.0), "the first constraint invalidates nothing");
		list.record(&0, 70.0, 0.0);
		assert!(list.exact(0));
		assert!(list.constrain(200.0, 17.0));
		assert_eq!(list.extent(0), 70.0);
		assert!(!list.exact(0));
		assert_eq!(list.laid_out_in(0), 1, "not laid out at the new width yet");
		list.record(&0, 60.0, 0.0);
		assert!(list.exact(0));
		assert_eq!(list.laid_out_in(0), 2);
	}

	#[test]
	fn spans_preserve_the_total_and_place_items_between_gaps() {
		let mut list = Extents::default();
		list.sync((0..4).map(|k| (k, 0)), |_, _| 0.0);
		list.set_gap(2.0);
		for (k, px) in [(0, 10.0), (1, 20.0), (2, 30.0), (3, 40.0)] {
			list.record(&k, px, 0.0);
		}
		assert_eq!(list.total(), 106.0);
		assert_eq!(list.range(34.0, 60.0), 2..3);
		let middle = list.span(2..3);
		assert_eq!(middle.above + 2.0, list.top(2));
		assert_eq!(middle.above + 2.0 + 30.0 + 2.0 + middle.below, list.total());
		let none = list.span(0..0);
		assert_eq!(none.above + none.below, list.total());
		assert_eq!(list.range(200.0, 300.0), 4..4);
		assert_eq!(list.at(33.0), Some(1));
		assert_eq!(list.at(1e9), Some(3));
	}

	#[test]
	fn an_item_without_a_box_takes_no_room_nor_a_gap() {
		let mut list = Extents::default();
		list.sync((0..4).map(|k| (k, 0)), |_, _| 0.0);
		list.set_gap(2.0);
		for (k, px) in [(0, 10.0), (1, 20.0), (2, 30.0)] {
			list.record(&k, px, 0.0);
		}
		list.record_none(&3);
		assert_eq!(list.total(), 64.0, "the trailing hidden item takes no gap either");
		assert!(list.record_none(&1), "hiding a laid-out item moves what follows");
		assert_eq!(list.top(2), 12.0);
		assert_eq!(list.total(), 42.0);
		list.record(&1, 20.0, 0.0);
		assert_eq!(list.top(2), 34.0, "shown again, it takes its room and gap");
	}
}
