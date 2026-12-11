//! Engine virtual containers: long lists whose window the engine keeps.
//!
//! A virtual container is an element whose children are the mounted items
//! of a longer sequence. The engine keeps every item's extent along the
//! container's axis, by key (measured off the item's box once laid out,
//! estimated before: [`Extents`]) or by a uniform stride. That model alone
//! determines the container's extent and every item's position. Mounted
//! children are measured naturally at the container's cross-axis width,
//! then placed at their model offsets; provisional content cannot resize
//! the scroll range. A flex container whose items are all mounted and fit
//! its definite size lays them out as CSS does instead, so items with
//! `flex-grow` take the free room (a full-screen app filling its page).
//! By default, after each layout it picks the items within one
//! reach of what shows ([`crate::visibility::Clips::near`]: a clip extent
//! of scrolling at the viewport or any clipping ancestor, so a container
//! nested in an item mounted off screen mounts too), holding the mounted
//! window while it stays within two reaches. [`Document::set_item_overscan`]
//! instead bounds a dense container's buffer in items. Window selection
//! never depends on painting; the app only builds and releases items:
//!
//! - pulled: [`Document::wanted_items`] says which, the app mounts them as the
//!   container's children in order and reports them with
//!   [`Document::set_mounted_items`];
//! - closure-driven: [`Ui::set_items`] registers how to build and release item
//!   `i`, and [`settle_items`] (run by [`crate::run_callbacks`]) does the rest.
//!
//! A container can opt into [`ItemSelection::Stored`]: a selection then keeps only the items
//! holding its ends mounted ([`Document::held_items`]) and the app supplies
//! the text of the selected items between them
//! ([`Document::missing_item_texts`], [`Document::set_item_text`]), which
//! copying inserts.
//!
//! Measurements are committed after layout-dependent work finishes.
//! [`Document::begin_layout_batch`] lets a host read intermediate layouts
//! while fitting content without publishing those sizes to the persistent
//! item model, nor unmounting what they move out of reach (a window only
//! grows inside a batch); [`Document::end_layout_batch`] commits the final
//! geometry and checks the windows again.
//! Auto-skipped content in a mounted item gets a real first measurement
//! before standing in at its remembered size, unless a box inside the item
//! clips it at a block size its contents cannot change (a definite `height`,
//! or a `max-height` it is held at): the item's extent never reads it, so
//! what lies far past that clip skips from the start. A remount retains the
//! previous measurement, never replacing it with an estimate. Nested
//! measurement state lives beyond its elements ([`crate::memo`]). Every
//! in-flow child counts towards the item it precedes, so decorations between
//! items belong to the following item.
//!
//! Measured sizes replacing estimates above the scrollport are absorbed by
//! scroll anchoring ([`crate::anchor`]), which holds an item by key and the
//! line's offset within it, independent of DOM lifetime. The axis is the block
//! axis, or the inline axis of a flex row. Past [`MAX_EXTENT`] the items'
//! extent maps onto a scroll range that long, the window moving with each
//! scroll (anchoring is off inside such a container).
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
	collections::hash_map::Entry,
	ops::Range,
	rc::Rc,
	sync::atomic::{AtomicU64, Ordering},
};

use smallvec::SmallVec;
use stencil_hash::HashMap;

use crate::{
	Document, ElementState, Extents, HasUi, NodeId, ScrollBehavior, ScrollBlock, Ui,
	css::{Keyword as K, Property as P},
	gfx, input, layout,
	visibility::Geometry,
};

/// Longest extent (CSS px) a container lays its items over: 2²⁴, below
/// which `f32` holds every whole px. Longer sequences map onto it.
pub const MAX_EXTENT: f32 = 16_777_216.0;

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

	/// The items interval `need` (item px) reaches, with what of `held` (the
	/// mounted window) lies within interval `hold`: a viewport moving a
	/// little mounts nothing, and one moving on keeps what it just showed.
	fn wanted(&self, need: (f32, f32), hold: (f32, f32), held: Range<usize>) -> Range<usize> {
		if need.1 <= need.0 {
			return 0..0;
		}
		let need = self.range(need.0, need.1);
		if held.is_empty() || need.is_empty() || held.end > self.len() {
			return need;
		}
		let hold = self.range(hold.0, hold.1);
		let keep = held.start.max(hold.start)..held.end.min(hold.end);
		if keep.is_empty() || keep.start > need.end || need.start > keep.end {
			return need;
		}
		need.start.min(keep.start)..need.end.max(keep.end)
	}
}

/// The window a check inside a host layout batch picks: `wanted` grown by
/// the mounted `held` window, which a provisional layout (a pane resized,
/// before its fits settle) must not unmount only for the next to mount it
/// again; all of `held` when `wanted` is empty. `wanted` alone when the two
/// lie apart (a jump: what lies between stays unmounted) or `held` reaches
/// past the `len` items.
fn batch_window(wanted: Range<usize>, held: Range<usize>, len: usize) -> Range<usize> {
	if held.is_empty() || held.end > len {
		return wanted;
	}
	if wanted.is_empty() {
		return held;
	}
	if wanted.start > held.end || held.start > wanted.end {
		return wanted;
	}
	wanted.start.min(held.start)..wanted.end.max(held.end)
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

/// One mounted item's direct children, including preceding decorations.
pub struct VirtualGroup {
	/// The first item element; its natural margins define the item boundary.
	pub item:  NodeId,
	/// Canonical start from the container's content origin.
	pub start: f32,
	/// The group's range in the container's DOM child list.
	pub nodes: Range<usize>,
}

/// How document text selection affects a virtual container's mount window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ItemSelection {
	/// Mount the selected items so document copy can read their text.
	#[default]
	Mount,
	/// Mount the endpoints and copy intervening items through [`Document::set_item_text`].
	Stored,
	/// Keep the viewport window. The widget owns selection and copy.
	Widget,
}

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
	/// Element-to-place bindings, bounded by the mounted window.
	places:      HashMap<NodeId, usize>,
	/// Their keys (keyed items), to follow them through edits.
	keys:        Vec<u64>,
	/// Key-to-place lookup only while edits have broken the mounted keys'
	/// contiguous order.
	displaced:   HashMap<u64, usize>,
	/// Mounted elements that committed a real measurement, by current key.
	recorded:    HashMap<NodeId, u64>,
	/// The items the clip viewport reaches.
	wanted:      Range<usize>,
	/// For dense widgets, refill this many items ahead instead of whole
	/// viewports.
	overscan:    Option<usize>,
	/// Maximum binds per refresh during large closure-driven window changes.
	bind_budget: usize,
	/// A partial window still owes the rest of `wanted`.
	binding:     bool,
	/// Last refresh to spend a band, including its finishing band.
	last_band:   Option<u64>,
	/// The container's resolved CSS padding, shared with emitted geometry.
	css:         gfx::Insets,
	/// The axis items stack along: 1 the block axis (y), 0 a flex row's
	/// inline axis (x).
	axis:        usize,
	/// Item px per scrolled px (1 below [`MAX_EXTENT`]).
	scale:       f32,
	/// The viewport's start below the items' origin as last checked: real
	/// px and item px.
	view:        (f32, f32),
	/// Length of the unexpanded clip along the item axis, zero when clipped
	/// away.
	view_len:    f32,
	/// The item kept mounted wherever the window is
	/// ([`Document::pin_item`]; closure-driven containers).
	pinned:      Option<usize>,
	/// Items mounted at their own indices outside `window`, ascending: the
	/// pin, copied-selection ends, and slots a paced fill keeps in place.
	held:        SmallVec<[(usize, NodeId); 3]>,
	/// How document text selection affects mounting and copying.
	selection:   ItemSelection,
	/// The items inside this container holding the selection's ends,
	/// ascending ([`Self::end_items`]).
	ends:        SmallVec<[usize; 2]>,
	/// The item range the document selection covers here (what a
	/// non-copied selection keeps mounted).
	covered:     Range<usize>,
	/// Copy text of unmounted covered items, keyed by item key (uniform
	/// items: their index) with the content stamp it was stored at and
	/// whether it is set apart by a blank line; a different stamp makes it
	/// missing again ([`Document::set_item_text`]).
	texts:       HashMap<u64, (u64, bool, Rc<str>)>,
}

impl Virtual {
	fn new(model: Model) -> Self {
		Self {
			model,
			instance: INSTANCES.fetch_add(1, Ordering::Relaxed),
			span: 1,
			window: 0..0,
			elements: Vec::new(),
			places: HashMap::default(),
			keys: Vec::new(),
			displaced: HashMap::default(),
			recorded: HashMap::default(),
			wanted: 0..0,
			overscan: None,
			bind_budget: 0,
			binding: false,
			last_band: None,
			css: gfx::Insets::ZERO,
			axis: 1,
			scale: 1.0,
			view: (0.0, 0.0),
			view_len: 0.0,
			pinned: None,
			held: SmallVec::new(),
			selection: ItemSelection::Mount,
			ends: SmallVec::new(),
			covered: 0..0,
			texts: HashMap::default(),
		}
	}

	fn visible(&self) -> Range<usize> {
		if self.view_len > 0.0 {
			self.model.range(self.view.1, self.view.1 + self.view_len)
		} else {
			0..0
		}
	}

	/// Keep the mounted rows until the exact clip leaves them. A resize or
	/// a model shrink also releases rows no longer within two buffers.
	fn buffered_window(&self, buffer: usize) -> Range<usize> {
		let visible = self.visible();
		if visible.is_empty() {
			return visible;
		}
		let len = self.model.len();
		let hold = buffer.saturating_mul(2);
		// During a banded mount hysteresis holds the full demand, not the
		// ready prefix/suffix that happened to be bound this refresh.
		let previous = if self.binding {
			&self.wanted
		} else {
			&self.window
		};
		if previous.start <= visible.start
			&& previous.end >= visible.end
			&& previous.start >= visible.start.saturating_sub(hold)
			&& previous.end <= visible.end.saturating_add(hold).min(len)
		{
			return previous.clone();
		}
		visible.start.saturating_sub(buffer)..visible.end.saturating_add(buffer).min(len)
	}

	/// Whether the items map onto a shorter scroll range (past
	/// [`MAX_EXTENT`]): they move with each scroll.
	pub fn mapped(&self) -> bool {
		self.scale > 1.0
	}

	/// Configures the layout axis and its CSS padding before natural layout.
	pub(crate) fn configure_axis(&mut self, inline: bool, css: gfx::Insets) {
		self.axis = usize::from(!inline);
		self.css = css;
	}

	/// The padding used by the performed canonical layout, for box emission.
	pub(crate) const fn css_padding(&self) -> gfx::Insets {
		self.css
	}

	/// The model-owned content extent, capped to the representable range.
	pub(crate) fn extent(&self) -> f32 {
		self.model.total().min(MAX_EXTENT)
	}

	/// The axis items stack along: 1 the block axis, 0 a flex row's inline axis.
	pub const fn axis(&self) -> usize {
		self.axis
	}

	/// Whether every item is mounted: the DOM holds the whole sequence.
	pub(crate) fn whole(&self) -> bool {
		let len = self.model.len();
		self.window == (0..len) && self.elements.len() == len * self.span
	}

	/// Whether an element is part of the mounted item window or a held item.
	pub(crate) fn owns(&self, element: NodeId) -> bool {
		self.places.contains_key(&element) || self.held.iter().any(|&(_, el)| el == element)
	}

	/// Groups direct children by mounted item, positioned only by cached sizes.
	pub(crate) fn groups(&self, children: &[NodeId]) -> SmallVec<[VirtualGroup; 32]> {
		let mut groups = SmallVec::new();
		let mut first = 0;
		let mut held = self.held.iter().peekable();
		for (end, &child) in children.iter().enumerate() {
			let place = self.places.get(&child).copied();
			let index = if let Some(&(index, _)) = held.next_if(|&&(_, el)| el == child) {
				Some(index)
			} else if let Some(place) = place
				&& (place + 1).is_multiple_of(self.span)
			{
				let item = place / self.span;
				match &self.model {
					Model::Keyed(e) => self.keys.get(item).and_then(|key| e.index(key)),
					Model::Uniform { len, .. } => {
						Some(self.window.start + item).filter(|index| index < len)
					},
				}
			} else {
				None
			};
			if let Some(index) = index {
				let item = place
					.and_then(|place| self.elements.get(place / self.span * self.span))
					.copied()
					.unwrap_or(child);
				groups.push(VirtualGroup { item, start: self.slot_top(index), nodes: first..end + 1 });
				first = end + 1;
			}
		}
		groups
	}

	/// The key of the keyed item whose element `element` is (one element
	/// per item; the pinned item's included).
	pub(crate) fn key_of(&self, element: NodeId) -> Option<u64> {
		let Model::Keyed(e) = &self.model else {
			return None;
		};
		if self.span != 1 {
			return None;
		}
		if let Some(&(i, _)) = self.held.iter().find(|&&(_, el)| el == element) {
			return (i < e.len()).then(|| *e.key(i));
		}
		let p = *self.places.get(&element)?;
		self.keys.get(p).copied()
	}

	/// The mounted element whose current identity has committed a real
	/// measurement. Fixed uniform items need only have their box laid out.
	pub(crate) fn anchor_element(&self, index: usize) -> Option<NodeId> {
		let element = self.element(index)?;
		match &self.model {
			Model::Uniform { .. } => Some(element),
			Model::Keyed(_) => {
				let key = self.key_at(index)?;
				(self.recorded.get(&element) == Some(&key)).then_some(element)
			},
		}
	}

	/// Keyed item `key`'s content stamp and the constraint epoch it lays
	/// out under.
	pub(crate) fn item_state(&self, key: u64) -> Option<(u64, u32)> {
		let Model::Keyed(e) = &self.model else {
			return None;
		};
		Some((e.stamp(e.index(&key)?), e.epoch()))
	}

	/// Canonical item at a held line, independent of mounted geometry.
	pub(crate) fn anchor_at(&self, y: f32) -> Option<usize> {
		if y < 0.0 || y >= self.model.total() || self.mapped() {
			return None;
		}
		self.model.at(y)
	}

	/// Item `index`'s key: a keyed item's own, a uniform item's index.
	pub(crate) fn key_at(&self, index: usize) -> Option<u64> {
		match &self.model {
			Model::Keyed(e) => (index < e.len()).then(|| *e.key(index)),
			Model::Uniform { len, .. } => (index < *len).then_some(index as u64),
		}
	}

	/// The index of the item keyed `key` ([`Self::key_at`]).
	pub(crate) fn index_of(&self, key: u64) -> Option<usize> {
		match &self.model {
			Model::Keyed(e) => e.index(&key),
			Model::Uniform { len, .. } => usize::try_from(key).ok().filter(|&i| i < *len),
		}
	}

	/// Where the items start in the container's padding box along its
	/// axis (its own CSS padding).
	pub(crate) const fn items_origin(&self) -> f32 {
		if self.axis == 1 {
			self.css.top
		} else {
			self.css.left
		}
	}

	/// The extents of a keyed container.
	pub(crate) const fn keyed_extents(&self) -> Option<&Extents<u64>> {
		match &self.model {
			Model::Keyed(e) => Some(e),
			Model::Uniform { .. } => None,
		}
	}

	/// Mounted item `index`'s first element, resolved by key through edits.
	fn element(&self, index: usize) -> Option<NodeId> {
		let place = match &self.model {
			Model::Keyed(e) if !self.displaced.is_empty() && index < e.len() => {
				*self.displaced.get(e.key(index))?
			},
			_ if self.window.contains(&index) => index - self.window.start,
			_ => return None,
		};
		self.elements.get(place * self.span).copied()
	}

	/// First element of a mounted item, including one held outside the window.
	fn element_or_held(&self, index: usize) -> Option<NodeId> {
		self.element(index).or_else(|| {
			self
				.held
				.iter()
				.find(|&&(i, _)| i == index)
				.map(|&(_, el)| el)
		})
	}

	/// The index of the mounted item (the pinned one included) whose
	/// element is or holds `node`, a descendant of container `c`; `None`
	/// outside `c` or in a child of it that is no item.
	fn item_of(&self, doc: &Document, c: NodeId, node: NodeId) -> Option<usize> {
		let el = doc
			.inclusive_ancestors(node)
			.find(|&n| doc.nodes[n].parent == Some(c))?;
		if let Some(&(index, _)) = self.held.iter().find(|&&(_, h)| h == el) {
			return Some(index);
		}
		let item = *self.places.get(&el)? / self.span;
		match &self.model {
			Model::Keyed(e) => self.keys.get(item).and_then(|key| e.index(key)),
			Model::Uniform { len, .. } => Some(self.window.start + item).filter(|i| i < len),
		}
	}

	/// The item range the document selection (`bounds`) covers in `c`: from
	/// the one holding its start (the first when it starts before `c`) to
	/// the one holding its end (the last when it ends after `c`). A
	/// non-copied container keeps every one of them mounted so copying reads
	/// the text from the document; a copied one keeps only the items holding
	/// the ends mounted ([`Self::end_items`]) and copies the rest through
	/// [`Document::set_item_text`].
	fn selected(
		&self,
		doc: &Document,
		c: NodeId,
		bounds: &crate::input::Bounds,
	) -> Option<Range<usize>> {
		if self.selection == ItemSelection::Widget || bounds.excludes_subtree(doc, c) {
			return None;
		}
		let (start, end) = bounds.ends();
		let last = self.model.len().checked_sub(1)?;
		let inside = |node: NodeId| doc.inclusive_ancestors(node).any(|n| n == c);
		// An end outside `c` lies past it: the selection is ordered and
		// holds part of `c`.
		let at = |node: NodeId, outside: usize| match self.item_of(doc, c, node) {
			Some(i) => Some(i),
			None => (!inside(node)).then_some(outside),
		};
		let (first, last) = (at(start.node, 0)?, at(end.node, last)?);
		(first <= last).then_some(first..last + 1)
	}

	/// The items inside `c` holding the selection's ends (`bounds`),
	/// ascending, deduplicated: what a copied container keeps mounted
	/// around a selection. An end outside `c` holds nothing here.
	fn end_items(
		&self,
		doc: &Document,
		c: NodeId,
		bounds: &crate::input::Bounds,
	) -> SmallVec<[usize; 2]> {
		let (start, end) = bounds.ends();
		let mut out: SmallVec<[usize; 2]> = SmallVec::new();
		for node in [start.node, end.node] {
			if let Some(i) = self.item_of(doc, c, node)
				&& !out.contains(&i)
			{
				out.push(i);
			}
		}
		out.sort_unstable();
		out
	}

	/// The items the app must mount outside `wanted`, ascending: the pinned
	/// item and, in a copied container, those holding the selection's ends.
	fn held_wanted(&self) -> SmallVec<[usize; 3]> {
		self.held_outside(&self.wanted)
	}

	fn held_outside(&self, window: &Range<usize>) -> SmallVec<[usize; 3]> {
		let out_of_window = |i: usize| i < self.model.len() && !window.contains(&i);
		let mut out: SmallVec<[usize; 3]> = SmallVec::new();
		if let Some(p) = self.pinned.filter(|&p| out_of_window(p)) {
			out.push(p);
		}
		if self.copied() {
			for &e in &self.ends {
				if out_of_window(e) && !out.contains(&e) {
					out.push(e);
				}
			}
		}
		out.sort_unstable();
		out.dedup();
		out
	}

	/// Whether selection copying keeps only this container's selection-end
	/// items mounted ([`ItemSelection::Stored`]).
	pub(crate) const fn copied(&self) -> bool {
		matches!(self.selection, ItemSelection::Stored)
	}

	/// The item range the document selection covers in this container.
	pub(crate) fn covered(&self) -> Range<usize> {
		self.covered.clone()
	}

	/// Indices in `covered` that are neither in the mounted window nor held
	/// and lack a current stored text (ascending).
	fn missing_texts(&self) -> Vec<usize> {
		if !self.copied() {
			return Vec::new();
		}
		self
			.covered
			.clone()
			.filter(|&i| !self.window.contains(&i) && !self.held.iter().any(|&(h, _)| h == i))
			.filter(|&i| !self.has_text(i))
			.collect()
	}

	/// The key a stored text of item `index` lives under ([`Self::texts`]).
	fn text_key(&self, index: usize) -> Option<u64> {
		match &self.model {
			Model::Keyed(e) => (index < e.len()).then(|| *e.key(index)),
			Model::Uniform { len, .. } => (index < *len).then_some(index as u64),
		}
	}

	/// Item `index`'s content stamp now (a uniform item's never changes
	/// within its length).
	fn stamp_at(&self, index: usize) -> Option<u64> {
		match &self.model {
			Model::Keyed(e) => (index < e.len()).then(|| e.stamp(index)),
			Model::Uniform { len, .. } => (index < *len).then_some(0),
		}
	}

	/// Whether a stored text for item `index` still matches its content
	/// stamp.
	fn has_text(&self, index: usize) -> bool {
		let (Some(key), Some(stamp)) = (self.text_key(index), self.stamp_at(index)) else {
			return false;
		};
		self.texts.get(&key).is_some_and(|(s, ..)| *s == stamp)
	}

	/// The stored copy text of unmounted covered item `index` and whether it
	/// is set apart by a blank line, current for its content stamp
	/// ([`Document::set_item_text`]).
	pub(crate) fn stored_text(&self, index: usize) -> Option<(bool, &Rc<str>)> {
		if !self.copied() || !self.covered.contains(&index) {
			return None;
		}
		if self.window.contains(&index) || self.held.iter().any(|&(h, _)| h == index) {
			return None;
		}
		if !self.has_text(index) {
			return None;
		}
		let key = self.text_key(index)?;
		self
			.texts
			.get(&key)
			.map(|(_, spaced, text)| (*spaced, text))
	}

	/// Moves the keyed measurement model out when its container unmounts.
	pub(crate) fn into_extents(self) -> Option<Extents<u64>> {
		match self.model {
			Model::Keyed(e) => Some(e),
			Model::Uniform { .. } => None,
		}
	}

	/// Item `i`'s slot start (px from the items' origin) as laid out with the
	/// window where it is: mapped items keep their offset from the viewport
	/// start in item px.
	pub(crate) fn slot_top(&self, i: usize) -> f32 {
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
	/// `[start, end)` (item px) aligned by `block` inside the viewport span
	/// `view`, inset by scroll padding; `current` is the offset from the origin.
	fn align(&self, start: f32, end: f32, view: [f32; 2], current: f32, block: ScrollBlock) -> f32 {
		if !self.mapped() {
			return input::align_axis(
				start - current,
				end - current,
				view[0],
				view[1],
				current,
				block,
			);
		}
		// In item px (the viewport starts `view.1` in), then back to the
		// scroll range through the mapping the next check applies.
		let at = self.view.1;
		let to = input::align_axis(start - at, end - at, view[0], view[1], at, block);
		if to <= 0.0 { to } else { to / self.scale }
	}

	/// Whether the app already told exactly this ([`Document::mount`]): the
	/// items from `first` as `elements`, under the keys they have now, with
	/// `held`. Nothing is bound or measured anew then.
	fn holds(&self, first: usize, elements: &[NodeId], held: &[(usize, NodeId)]) -> bool {
		let len = self.model.len();
		let first = first.min(len);
		let end = (first + elements.len() / self.span).min(len);
		self.window == (first..end)
			&& self.held.as_slice() == held
			&& self.elements == elements[..(end - first) * self.span]
			&& match &self.model {
				Model::Keyed(e) => self.keys.iter().eq((first..end).map(|i| e.key(i))),
				Model::Uniform { .. } => true,
			}
	}

	/// Whether the mounted items (and the held ones) differ from what the
	/// viewport wants, or a copied selection still lacks item text.
	fn pending(&self, doc: &Document) -> bool {
		if self.wanted != self.window {
			return true;
		}
		let wanted = self.held_wanted();
		if wanted.len() != self.held.len()
			|| wanted.iter().zip(&self.held).any(|(a, &(b, _))| *a != b)
		{
			// A paused pointer or a focused descendant keeps its own slot,
			// but doesn't keep the refresh loop running. Once released, the
			// next reconcile drops it like any other surplus row.
			if self.bind_budget == 0
				|| wanted
					.iter()
					.any(|i| self.held.binary_search_by_key(i, |&(h, _)| h).is_err())
				|| self.held.iter().any(|&(i, el)| {
					!wanted.contains(&i)
						&& (i >= self.model.len() || !doc.contains(el) || !interacting(doc, el))
				}) {
				return true;
			}
		}
		!self.missing_texts().is_empty()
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
			let (mut first, mut end, mut contiguous) = (usize::MAX, 0, true);
			for (place, key) in self.keys.iter().enumerate() {
				let Some(i) = e.index(key) else {
					contiguous = false;
					continue;
				};
				first = first.min(i);
				end = end.max(i + 1);
				contiguous &= i - first == place;
			}
			self.displaced.clear();
			if !contiguous && first < end {
				for (place, &key) in self.keys.iter().enumerate() {
					self.displaced.entry(key).or_insert(place);
				}
			}
			self.window = if first < end { first..end } else { 0..0 };
		}
		if self.pinned.is_some_and(|p| p >= self.model.len()) {
			self.pinned = None;
		}
	}
}

/// One mounted item as laid out ([`measure`]).
#[derive(Clone, Copy, Debug)]
struct Taken {
	/// Its place among the mounted items.
	place: usize,
	/// Its extent (px, margins in), NaN when laid out without a box nor
	/// decorations before it.
	px:    f32,
	/// The part of `px` after its box.
	after: f32,
}

/// The mounted items of keyed container `c` as laid out, with the gap its
/// layout puts between items. An item in flow extends from where the
/// in-flow item before it ends: a decoration between two items (any
/// child that is no item) counts towards the one it precedes, so the
/// extents hold everything the container lays out. An item without a box
/// (`display: none`) takes the room of the decorations before it, as
/// [`Virtual::groups`] places them in its slot; with none, it takes no room.
fn measure(doc: &Document, c: NodeId, v: &Virtual) -> (f32, SmallVec<[Taken; 32]>) {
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
	// Extent of in-flow box `el` along the axis: (start, end, part after
	// its box), margins as the CSS gives them (no stand-in carried).
	let extent = |el: NodeId| {
		let l = &doc.nodes[el].layout;
		let m = l.margins();
		let (at, size, ms, me) = if axis == 1 {
			(l.y, l.height, m.top, m.bottom)
		} else {
			(l.x, l.width, m.left, m.right)
		};
		(at - ms, at + size + me, me)
	};
	let mut taken: SmallVec<[Taken; 32]> = SmallVec::new();
	if span == 1 {
		// The decorations since the last item: where they start, where the
		// last one ends and the part of that after its box.
		let mut decor: Option<(f32, f32, f32)> = None;
		let mut place = 0;
		for &el in doc.children(c) {
			let n = &doc.nodes[el];
			if v.elements.get(place) == Some(&el) {
				let item = match (n.layout.has_box, decor.take()) {
					(true, decor) => {
						let (lo, hi, after) = extent(el);
						let lo = decor.map_or(lo, |(start, ..)| lo.min(start));
						Taken { place, px: hi - lo, after }
					},
					(false, Some((lo, hi, after))) => Taken { place, px: hi - lo, after },
					(false, None) => Taken { place, px: f32::NAN, after: 0.0 },
				};
				if !crate::visibility::skips(n) {
					taken.push(item);
				}
				place += 1;
			} else if !v.held.iter().any(|&(_, h)| h == el)
				&& !n.is_text()
				&& n.pseudo.is_none()
				&& n.layout.has_box
				&& !n.layout.out_of_flow()
			{
				let (lo, hi, after) = extent(el);
				decor = Some((decor.map_or(lo, |(start, ..)| start), hi, after));
			}
		}
		return (gap, taken);
	}
	for (place, cells) in v.elements.chunks(span).enumerate() {
		let mut lo = f32::MAX;
		let mut hi = f32::MIN;
		let mut after = 0.0;
		let mut attached = false;
		let mut provisional = false;
		for &el in cells {
			let n = &doc.nodes[el];
			if n.parent != Some(c) {
				continue;
			}
			attached = true;
			provisional |= crate::visibility::skips(n);
			if !n.layout.has_box {
				continue;
			}
			let (start, end, me) = extent(el);
			lo = lo.min(start);
			if end > hi {
				hi = end;
				after = me;
			}
		}
		if provisional {
			continue;
		}
		if hi >= lo {
			taken.push(Taken { place, px: hi - lo, after });
		} else if attached {
			taken.push(Taken { place, px: f32::NAN, after: 0.0 });
		}
	}
	(gap, taken)
}

/// Records `taken` (an item's place among the mounted ones and what it
/// measured) as its extent.
fn record(v: &mut Virtual, item: Taken) {
	let Some(&key) = v.keys.get(item.place) else {
		return;
	};
	if let Model::Keyed(e) = &mut v.model {
		if item.px.is_nan() {
			// `display: none`: no room, nor a gap.
			e.record_none(&key);
			if let Some(element) = v.elements.get(item.place * v.span) {
				v.recorded.remove(element);
			}
		} else {
			e.record(&key, item.px, item.after);
			if e.index(&key).is_some()
				&& let Some(&element) = v.elements.get(item.place * v.span)
			{
				v.recorded.insert(element, key);
			}
		}
	}
}

/// Measures the committed layout, selects the bounded window and updates
/// the padding standing in for unmounted items. Intermediate layouts in a
/// host batch only select windows; their measurements stay unpublished.
pub fn check(doc: &mut Document, geometry: &mut Geometry, containers: &[NodeId]) -> bool {
	let lazy = doc.visibility.lazy;
	let laid_out = !doc.needs_flush();
	let mut changed = false;
	let selection = crate::input::Bounds::new(doc);
	for &c in containers {
		// A freed container's state went with it ([`Document::free`]).
		if !doc.contains(c) {
			continue;
		}
		// Skipped content is a placeholder, not a new measurement.
		if crate::visibility::skips(&doc.nodes[c]) {
			continue;
		}
		let Some(place) = geometry.place(doc, c) else {
			continue;
		};
		let border = doc.nodes[c].layout.border;
		let Some(v) = doc.virtuals.get(&c) else {
			continue;
		};
		let a = v.axis;
		let along = |r: gfx::Rect| {
			if a == 1 {
				(r.y, r.bottom())
			} else {
				(r.x, r.right())
			}
		};
		let exact = place.inner.exact;
		let (lo, hi) = along(exact);
		let keyed = matches!(v.model, Model::Keyed(_));
		let measured = (keyed && laid_out && doc.layout_batch == 0).then(|| measure(doc, c, v));
		if keyed {
			if doc.layout_batch != 0 {
				doc.item_measurements.insert(c);
			} else if !laid_out {
				doc.visibility.touch(c);
			}
		}
		let Some(v) = doc.virtuals.get_mut(&c) else {
			continue;
		};
		let start = if a == 1 { border.top } else { border.left };
		if let Some((gap, taken)) = measured {
			let before = v.keyed_extents().map(Extents::revision);
			if let Model::Keyed(e) = &mut v.model {
				e.set_gap(gap);
			}
			for item in taken {
				record(v, item);
			}
			if before != v.keyed_extents().map(Extents::revision) {
				doc.mark_layout(c);
				changed = true;
			}
		}
		let selected = selection
			.as_ref()
			.and_then(|bounds| doc.virtuals.get(&c)?.selected(doc, c, bounds));
		let ends = selection.as_ref().map_or_else(SmallVec::new, |bounds| {
			doc.virtuals
				.get(&c)
				.filter(|v| v.copied())
				.map_or_else(SmallVec::new, |v| v.end_items(doc, c, bounds))
		});
		let Some(v) = doc.virtuals.get_mut(&c) else {
			continue;
		};
		let origin = place.content[a] + start + v.items_origin();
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
		let mapped_move = v.mapped() && v.view != (real, at);
		v.view = (real, at);
		v.view_len = if exact.is_empty() { 0.0 } else { view };
		let mapped = v.mapped();
		let items = |(from, to): (f32, f32)| {
			let item = |y: f32| {
				if mapped {
					at + (y - origin - real)
				} else {
					y - origin
				}
			};
			(item(from), item(to))
		};
		let mut wanted = if !lazy {
			0..v.model.len()
		} else if let Some(buffer) = v.overscan {
			v.buffered_window(buffer)
		} else {
			let need = items(along(place.inner.near));
			let previous = if v.binding { &v.wanted } else { &v.window };
			v.model
				.wanted(need, items(along(place.inner.far)), previous.clone())
		};
		if doc.layout_batch != 0 {
			let grown = batch_window(wanted.clone(), v.window.clone(), v.model.len());
			if grown != wanted {
				// The commit checks the container again on its final layout.
				doc.item_measurements.insert(c);
				wanted = grown;
			}
		}
		v.wanted = wanted;
		if v.copied() {
			if let Some(covered) = selected {
				v.covered = covered;
				v.ends = ends;
				let mut texts = std::mem::take(&mut v.texts);
				texts.retain(|key, _| v.index_of(*key).is_some_and(|i| v.covered.contains(&i)));
				v.texts = texts;
			} else {
				v.covered = 0..0;
				v.ends.clear();
				v.texts.clear();
			}
		} else {
			v.covered = 0..0;
			v.ends.clear();
			if let Some(held) = selected {
				v.wanted = if v.wanted.is_empty() {
					held
				} else {
					v.wanted.start.min(held.start)..v.wanted.end.max(held.end)
				};
			}
		}
		if v.wanted == v.window {
			v.binding = false;
		}
		if mapped_move {
			doc.mark_layout(c);
			changed = true;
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

/// A virtual container's item geometry: equal keys give the same item tops
/// and extents, including its padding and any scroll-range mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemPositions {
	/// The model instance and its geometry revision, not measurement freshness.
	model:  ItemsRevision,
	/// The padding offset and the two viewport offsets used by mapped tops, in
	/// px bits.
	origin: u32,
	/// Only a mapped container reads these offsets.
	view:   Option<[u32; 2]>,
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
		let fresh = !matches!(self.virtuals.get(&container).map(|v| &v.model), Some(Model::Keyed(_)));
		if fresh {
			if self.virtuals.contains_key(&container) {
				crate::memo::leaving(self, container);
				self.virtuals.remove(&container);
				self.banded_items.retain(|c| *c != container);
				crate::memo::dropped(&mut self.memos, container);
			} else {
				self.virtual_toggled(container);
			}
			crate::memo::arrived(self, container);
		}
		self
			.virtuals
			.entry(container)
			.or_insert_with(|| Virtual::new(Model::Keyed(Extents::default())))
	}

	/// Rebinds a remounted container to its retained measurement model.
	pub(crate) fn restore_items(&mut self, container: NodeId, old: Extents<u64>) {
		if let Some(Virtual { model: Model::Keyed(e), .. }) = self.virtuals.get_mut(&container) {
			e.resume(old);
			self.items_changed(container);
		}
	}

	/// `container` became or stopped being a virtual container: the
	/// accessibility tree exposes its items ([`crate::a11y`]) or no longer.
	fn virtual_toggled(&mut self, container: NodeId) {
		let nodes = self.nodes.len();
		self
			.a11y
			.record(container, crate::a11y::Change::Node, nodes);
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
			crate::memo::synced(self, container);
		}
		changed
	}

	/// Takes `len` items `stride` px each (end to end) as the items of
	/// virtual container `container`, making it one on the first call.
	pub fn set_uniform_items(&mut self, container: NodeId, len: usize, stride: f32) {
		if self
			.virtuals
			.get(&container)
			.is_some_and(|v| matches!(v.model, Model::Keyed(_)))
		{
			crate::memo::leaving(self, container);
			crate::memo::dropped(&mut self.memos, container);
		}
		let model = Model::Uniform { len, stride: stride.max(0.0) };
		let same =
			|m: &Model| matches!(*m, Model::Uniform { len: l, stride: s } if l == len && s == stride);
		match self.virtuals.entry(container) {
			Entry::Occupied(e) if same(&e.get().model) => return,
			Entry::Occupied(mut e) => {
				let v = e.get_mut();
				let len_changed = !matches!(&v.model, Model::Uniform { len: l, .. } if *l == len);
				v.model = model;
				v.instance = INSTANCES.fetch_add(1, Ordering::Relaxed);
				v.recorded.clear();
				if len_changed {
					v.ends.clear();
					v.covered = 0..0;
					v.texts.clear();
				}
			},
			// One laid out as a plain box before (`set_uniform_items_css` reads
			// its zoom first) lays out again with its extent.
			Entry::Vacant(e) => {
				e.insert(Virtual::new(model));
				self.virtual_toggled(container);
			},
		}
		self.items_changed(container);
	}

	/// [`Self::set_uniform_items`] with `stride` in `container`'s CSS px (a
	/// sheet's row height), in window px at its [`Self::zoom_of`].
	pub fn set_uniform_items_css(&mut self, container: NodeId, len: usize, stride: f32) {
		let stride = self.zoom_of(container).window(stride);
		self.set_uniform_items(container, len, stride);
	}

	/// Refill a virtual container with `items` extra items on either side
	/// of its visible range. Dense grids use this instead of mounting whole
	/// extra viewports; scrolling within the buffer keeps its elements.
	pub fn set_item_overscan(&mut self, container: NodeId, items: usize) {
		if let Some(v) = self.virtuals.get_mut(&container)
			&& v.overscan != Some(items)
		{
			v.overscan = Some(items);
			self.visibility.touch(container);
		}
	}

	/// Paces large window changes in a uniform [`Ui::set_rebinding_items`]
	/// container. More than twice `rows` entering items starts a progressive
	/// fill of at most `rows` window slots per refresh; zero (the default)
	/// disables pacing. Pins and selection ends stay mounted independently.
	/// [`Self::wanted_items`] remains the full demand throughout.
	pub fn set_item_bind_budget(&mut self, container: NodeId, rows: usize) {
		if let Some(v) = self.virtuals.get_mut(&container) {
			v.bind_budget = rows;
			if rows == 0 {
				v.binding = false;
				v.last_band = None;
			}
		}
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
			v.places.clear();
			v.keys.clear();
			v.recorded.clear();
			self.items_changed(container);
		}
	}

	/// Restores ordinary layout in `container`; its mounted children stay.
	pub fn clear_items(&mut self, container: NodeId) {
		crate::memo::leaving(self, container);
		if self.virtuals.remove(&container).is_some() {
			self.banded_items.retain(|c| *c != container);
			crate::memo::dropped(&mut self.memos, container);
			self.virtual_toggled(container);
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

	/// Has item `key` stand in, until it is measured, as laid out without a
	/// box (`on`: the app hides it, `display: none`) or by its estimate: no
	/// room, nor the gap after it, so a window over items mostly hidden
	/// reaches them in one layout ([`crate::Extents::set_boxless`]). True
	/// when what stands in for it changed.
	pub fn set_item_boxless(&mut self, container: NodeId, key: u64, on: bool) -> bool {
		let Some(Virtual { model: Model::Keyed(e), .. }) = self.virtuals.get_mut(&container) else {
			return false;
		};
		let changed = e.set_boxless(&key, on);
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
			crate::memo::restamped(&mut self.memos, container, key);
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

	/// Items reached by the clip itself, without the lookahead and retained
	/// items in [`Self::wanted_items`]. A pulled container can mount these
	/// first after a jump. Reads the last checked viewport without flushing.
	pub fn visible_items(&self, container: NodeId) -> Range<usize> {
		self.virtuals.get(&container).map_or(0..0, Virtual::visible)
	}

	/// The items `container`'s clip viewport wants mounted, as of the last
	/// flush (empty for an unknown container).
	pub fn wanted_items(&self, container: NodeId) -> Range<usize> {
		self
			.virtuals
			.get(&container)
			.map_or_default(|v| v.wanted.clone())
	}

	/// The contiguous range ready in `container` ([`Self::set_mounted_items`]).
	/// During a paced fill this can be smaller than [`Self::wanted_items`].
	/// [`Self::item_element`] also finds individual slots held outside it.
	pub fn mounted_items(&self, container: NodeId) -> Range<usize> {
		self
			.virtuals
			.get(&container)
			.map_or_default(|v| v.window.clone())
	}

	/// Whether a partial closure-driven mount needs another display refresh.
	/// Drivers sample this after layout/callbacks, without waking an app timer.
	pub fn item_frame_pending(&self) -> bool {
		!self.banded_items.is_empty()
	}

	pub(crate) fn item_frame_due(&self) -> bool {
		self.banded_items.iter().any(|c| {
			self
				.virtuals
				.get(c)
				.is_some_and(|v| v.last_band != Some(self.item_refresh()))
		})
	}

	fn item_refresh(&self) -> u64 {
		self.refresh_time.map_or(self.frames, f64::to_bits)
	}

	/// Whether `container`'s mounted items differ from the wanted ones, a
	/// held item is missing, or a copied selection still lacks item text.
	pub fn items_pending(&self, container: NodeId) -> bool {
		self
			.virtuals
			.get(&container)
			.is_some_and(|v| v.pending(self))
	}

	/// Items outside [`Document::wanted_items`] the app mounts as well,
	/// ascending: the pinned item ([`Document::pin_item`]) and, in a copied
	/// container, those holding the selection's ends.
	pub fn held_items(&self, container: NodeId) -> SmallVec<[usize; 3]> {
		self
			.virtuals
			.get(&container)
			.map_or_else(SmallVec::new, Virtual::held_wanted)
	}

	/// Chooses how a document text selection through `container` affects its virtual items.
	pub fn set_item_selection(&mut self, container: NodeId, selection: ItemSelection) {
		let Some(v) = self.virtuals.get_mut(&container) else {
			return;
		};
		if v.selection == selection {
			return;
		}
		v.selection = selection;
		if !v.copied() {
			v.ends.clear();
			v.covered = 0..0;
			v.texts.clear();
		}
		self.visibility.touch(container);
	}

	/// Unmounted items of a copied container the selection covers whose
	/// text copying still lacks, ascending.
	pub fn missing_item_texts(&self, container: NodeId) -> Vec<usize> {
		self
			.virtuals
			.get(&container)
			.map_or_else(Vec::new, Virtual::missing_texts)
	}

	/// The text copying uses for unmounted item `index` of a copied
	/// container while the selection covers it (whole item, set apart by a
	/// blank line). `spaced`: the item is set apart from what is copied
	/// around it by a blank line, as an element copying its source is
	/// ([`Document::set_copy_source`]); otherwise it joins its neighbors
	/// with a line break.
	pub fn set_item_text(&mut self, container: NodeId, index: usize, text: Rc<str>, spaced: bool) {
		let Some(v) = self.virtuals.get_mut(&container) else {
			return;
		};
		if !v.copied() || !v.covered.contains(&index) {
			return;
		}
		let (Some(key), Some(stamp)) = (v.text_key(index), v.stamp_at(index)) else {
			return;
		};
		v.texts.insert(key, (stamp, spaced, text));
	}

	/// Reports that `container`'s children are now exactly the items
	/// `first..` as `elements` (item span each, in order). Elements must be
	/// the container's children; other children are not items.
	pub fn set_mounted_items(&mut self, container: NodeId, first: usize, elements: &[NodeId]) {
		self.mount(container, first, elements, &[]);
	}

	/// [`Document::set_mounted_items`] plus the held items mounted outside the
	/// window as `(index, element)`, each a child of the container placed before
	/// the window's elements when its index precedes the window, after them
	/// otherwise.
	pub fn set_mounted_items_held(
		&mut self,
		container: NodeId,
		first: usize,
		elements: &[NodeId],
		held: &[(usize, NodeId)],
	) {
		self.mount(container, first, elements, held);
	}

	/// [`Self::set_mounted_items`] with the held items outside the window.
	fn mount(
		&mut self,
		container: NodeId,
		first: usize,
		elements: &[NodeId],
		held: &[(usize, NodeId)],
	) {
		// Told what it holds already (a view syncing rows that all stayed):
		// no item left or came, so nothing is laid out or checked again.
		if self
			.virtuals
			.get(&container)
			.is_some_and(|v| v.holds(first, elements, held))
		{
			return;
		}
		// Items leaving the window that the app has not removed yet leave
		// what they measured behind ([`crate::memo`]) while they are still
		// known as items.
		let leaving: SmallVec<[NodeId; 8]> = self.virtuals.get(&container).map_or_default(|v| {
			v.elements
				.iter()
				.copied()
				.filter(|el| !elements.contains(el) && !held.iter().any(|&(_, h)| h == *el))
				.collect()
		});
		for el in leaving {
			if self.contains(el) {
				crate::memo::leaving(self, el);
			}
		}
		let Some(v) = self.virtuals.get_mut(&container) else {
			return;
		};
		debug_assert!(elements.len().is_multiple_of(v.span), "whole items");
		let len = v.model.len();
		let first = first.min(len);
		let end = (first + elements.len() / v.span).min(len);
		v.window = first..end;
		v.elements.clear();
		v.elements
			.extend_from_slice(&elements[..(end - first) * v.span]);
		v.places.clear();
		v.places.extend(
			v.elements
				.iter()
				.enumerate()
				.map(|(place, &el)| (el, place)),
		);
		v.keys.clear();
		v.displaced.clear();
		if let Model::Keyed(e) = &v.model {
			v.keys.extend((first..end).map(|i| *e.key(i)));
		}
		v.recorded.retain(|element, key| {
			v.places
				.get(element)
				.and_then(|place| v.keys.get(*place / v.span))
				== Some(&*key)
		});
		let old = if v.bind_budget != 0 && matches!(v.model, Model::Uniform { .. }) {
			// A uniform item's box is the same in a band or parked. Parent
			// layout reapplies the slot offsets; its subtree needn't relayout.
			v.held.clear();
			v.held.extend_from_slice(held);
			None
		} else {
			Some(std::mem::replace(&mut v.held, SmallVec::from_slice(held)))
		};
		debug_assert!(
			elements
				.iter()
				.all(|&el| self.nodes[el].parent == Some(container)),
			"mounted items are the container's children"
		);
		debug_assert!(
			held
				.iter()
				.all(|&(_, el)| self.nodes[el].parent == Some(container)),
			"held items are the container's children"
		);
		if let Some(old) = old
			&& old.as_slice() != held
		{
			for &(_, el) in &old {
				if self.contains(el) {
					self.mark_layout(el);
				}
			}
			for &(_, el) in held {
				self.mark_layout(el);
			}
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
		self.reveal_item_in(container, index, block, None);
	}

	/// [`Document::reveal_item`] when `container`'s nearest scroll container
	/// is `root` or inside it, the scrollers around `root` being its host's
	/// ([`Document::scroll_into_view_within`]). False, moving nothing, when
	/// no scroll container lies between `container` and `root` (or the item
	/// is unknown): the host brings the item into view.
	pub fn reveal_item_within(
		&mut self,
		container: NodeId,
		index: usize,
		root: NodeId,
		block: ScrollBlock,
	) -> bool {
		self.reveal_item_in(container, index, block, Some(root))
	}

	/// Reveals item `index` as [`Document::reveal_item`] does, with a
	/// scroller up to `root` when given; whether a scroller took it.
	fn reveal_item_in(
		&mut self,
		container: NodeId,
		index: usize,
		block: ScrollBlock,
		root: Option<NodeId>,
	) -> bool {
		self.flush();
		let Some(v) = self.virtuals.get(&container) else {
			return false;
		};
		if index >= v.model.len() {
			return false;
		}
		let (axis, top) = (v.axis, v.model.top(index));
		let end = top + v.model.extent(index);
		let scroller = if input::programmatic_scroller(self, container) {
			Some(container)
		} else if Some(container) == root {
			None
		} else {
			std::iter::successors(layout::layout_parent(self, container), |&n| {
				(Some(n) != root)
					.then(|| layout::layout_parent(self, n))
					.flatten()
			})
			.find(|&n| input::programmatic_scroller(self, n))
		};
		let Some(scroller) = scroller else {
			return false;
		};
		let n = &self.nodes[scroller];
		let border = n.layout.border;
		let pad = if axis == 1 { border.top } else { border.left };
		let current = n.scroll;
		// The items' origin in the scroller's scrolled content, padding-box
		// relative.
		let base = v.items_origin()
			+ if scroller == container {
				0.0
			} else {
				let border = self.nodes[container].layout.border;
				self.offset_in(container, scroller)[axis] - pad
					+ if axis == 1 { border.top } else { border.left }
			};
		let client = self.client_size(scroller);
		let client = if axis == 1 { client.h } else { client.w };
		let cs = &n.style.computed;
		let view = if axis == 1 {
			[cs.px(P::ScrollPaddingTop, client), client - cs.px(P::ScrollPaddingBottom, client)]
		} else {
			[cs.px(P::ScrollPaddingLeft, client), client - cs.px(P::ScrollPaddingRight, client)]
		};
		let to = base + v.align(top, end, view, current[axis] - base, block);
		let [x, y] = if axis == 1 {
			[current[0], to]
		} else {
			[to, current[1]]
		};
		self.scroll_to(scroller, x, y, ScrollBehavior::Auto);
		true
	}

	/// Where item `index` starts in its model, in px from `container`'s
	/// padding-box start on its axis (past [`MAX_EXTENT`], near the
	/// viewport only: [`Document::reveal_item`] scrolls to far items).
	pub fn item_top(&self, container: NodeId, index: usize) -> f32 {
		let Some(v) = self.virtuals.get(&container) else {
			return 0.0;
		};
		v.items_origin() + v.slot_top(index)
	}

	/// A cache key for item tops and extents. Unlike [`Self::items_revision`],
	/// a fresh measurement of the same size does not change it.
	pub fn item_positions(&self, container: NodeId) -> Option<ItemPositions> {
		let v = self.virtuals.get(&container)?;
		let model = v.keyed_extents().map_or(0, Extents::geometry_revision);
		Some(ItemPositions {
			model:  ItemsRevision { instance: v.instance, model },
			origin: v.items_origin().to_bits(),
			view:   v.mapped().then(|| [v.view.0.to_bits(), v.view.1.to_bits()]),
		})
	}

	/// First item from `from` with a positive extent, skipping folded or
	/// empty items without looking up any mounted elements.
	pub fn next_positive_item(&self, container: NodeId, from: usize) -> Option<usize> {
		match &self.virtuals.get(&container)?.model {
			Model::Keyed(e) => e.next_positive(from),
			Model::Uniform { len, stride } => (*stride > 0.0 && from < *len).then_some(from),
		}
	}

	/// The item at `px` from `container`'s padding-box start on its axis
	/// (clamped to the items; `None` when there are none).
	pub fn item_at(&self, container: NodeId, px: f32) -> Option<usize> {
		let v = self.virtuals.get(&container)?;
		v.slot_at(px - v.items_origin())
	}

	/// The extent of all of `container`'s items (px, unmapped), gaps
	/// included.
	pub fn items_total(&self, container: NodeId) -> f32 {
		self
			.virtuals
			.get(&container)
			.map_or_default(|v| v.model.total())
	}

	/// How many items `container` has.
	pub fn items_len(&self, container: NodeId) -> usize {
		self
			.virtuals
			.get(&container)
			.map_or_default(|v| v.model.len())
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
		v.element_or_held(index)
	}

	/// The mounted item `el` (an item's element or inside one) belongs to.
	pub fn item_index(&self, container: NodeId, el: NodeId) -> Option<usize> {
		let v = self.virtuals.get(&container)?;
		let item = self
			.inclusive_ancestors(el)
			.find(|&a| self.nodes[a].parent == Some(container))?;
		if let Some(&(i, _)) = v.held.iter().find(|&&(_, h)| h == item) {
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
		let element = v.element_or_held(index);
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

/// Rebinds an attached outgoing element to an entering index in the same fill.
type Rebind<A> = Box<dyn FnMut(&mut A, usize, NodeId) -> bool>;

/// Registered item callbacks, including the optional same-window recycler.
pub(crate) struct ItemBuilders<A> {
	items:  Items<A>,
	rebind: Option<Rebind<A>>,
}

impl<A: 'static> Ui<A> {
	/// Makes `container`'s items closure-driven: [`settle_items`] mounts and
	/// releases them through `items`. Its items come from
	/// [`Document::set_uniform_items`]; each is one element.
	pub fn set_items(&mut self, container: NodeId, items: Items<A>) {
		self
			.items
			.insert(container, ItemBuilders { items, rebind: None });
		self.doc.visibility.touch(container);
	}

	/// Like [`Self::set_items`], but an outgoing element can show an entering
	/// index in the same fill, without rebuilding its subtree. `rebind`
	/// rewrites that element for the new index; returning false releases it
	/// and mounts normally. Held, still-wanted and interacting elements are
	/// never rebound. With [`Document::set_item_bind_budget`], recyclable
	/// slots can stay at their old indices until a later band; interacting
	/// slots stay in place until the interaction ends.
	pub fn set_rebinding_items(
		&mut self,
		container: NodeId,
		items: Items<A>,
		rebind: impl FnMut(&mut A, usize, NodeId) -> bool + 'static,
	) {
		self
			.items
			.insert(container, ItemBuilders { items, rebind: Some(Box::new(rebind)) });
		self.doc.visibility.touch(container);
	}

	/// Takes `container`'s mount/release builders back (it stops settling).
	pub fn take_items(&mut self, container: NodeId) -> Option<Items<A>> {
		self.doc.banded_items.retain(|c| *c != container);
		self.items.remove(&container).map(|b| b.items)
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
		let ui = app.ui();
		ui.flush_layout();
		let due: SmallVec<[NodeId; 4]> = ui
			.items
			.keys()
			.copied()
			.filter(|&c| ui.items_pending(c))
			.collect();
		if due.is_empty() {
			ui.doc.banded_items.clear();
			return false;
		}
		let mut filled = false;
		for c in due {
			filled |= fill(app, c);
		}
		if !filled {
			// A paced container already spent this refresh's band. Running
			// more layout/callback rounds at the same instant can't advance it.
			break;
		}
	}
	let ui = app.ui();
	ui.flush_layout();
	ui.doc.banded_items.clear();
	let mut app_work = false;
	for &c in ui.items.keys() {
		if ui.doc.items_pending(c) {
			if ui.doc.virtuals[&c].binding {
				ui.doc.banded_items.push(c);
			} else {
				app_work = true;
			}
		}
	}
	if app_work && ui.app_wake().is_none_or(|at| at > ui.now) {
		let now = ui.now;
		ui.wake_at(now);
	}
	app_work || ui.item_frame_pending()
}

impl Virtual {
	/// The next contiguous ready band. Extend from the overlap, or start at
	/// the opposite end on a jump so slots retain their DOM order. Parked
	/// slots already belonging to the target cost no binds to reclaim.
	fn bind_window(&self, refresh: u64, recycling: bool) -> Option<(Range<usize>, bool, bool)> {
		let wanted = &self.wanted;
		let start = wanted.start.max(self.window.start);
		let end = wanted.end.min(self.window.end);
		let budget = self.bind_budget;
		let entering = wanted.len() - end.saturating_sub(start);
		let spent = self.last_band == Some(refresh);
		if budget == 0
			|| !recycling
			|| !matches!(self.model, Model::Uniform { .. })
			|| (!self.binding && entering <= budget.saturating_mul(2) && (!spent || entering == 0))
		{
			return Some((wanted.clone(), false, false));
		}
		if spent
			&& wanted.start <= self.window.start
			&& self.window.end <= wanted.end
			&& self.held.iter().all(|&(i, _)| i < self.model.len())
			&& self
				.held_outside(&self.window)
				.iter()
				.all(|&i| self.element_or_held(i).is_some())
		{
			return None;
		}
		let descending = if start < end {
			start > wanted.start
		} else {
			(!self.window.is_empty() && self.window.end <= wanted.start)
				|| (self.window.is_empty() && self.window.start == wanted.end && !self.held.is_empty())
		};
		let mut ready = if start < end {
			start..end
		} else if descending {
			wanted.end..wanted.end
		} else {
			wanted.start..wanted.start
		};
		// If another input supersedes the demand this instant, rows at their
		// old indices may be reclaimed, but no second band may bind.
		let mut remaining = if spent { 0 } else { budget };
		let mut spend = |i| {
			if self
				.held
				.binary_search_by_key(&i, |&(index, _)| index)
				.is_ok()
			{
				true
			} else if remaining > 0 {
				remaining -= 1;
				true
			} else {
				false
			}
		};
		while ready.start > wanted.start && spend(ready.start - 1) {
			ready.start -= 1;
		}
		while ready.end < wanted.end && spend(ready.end) {
			ready.end += 1;
		}
		Some((ready, descending, true))
	}
}

fn interacting(doc: &Document, el: NodeId) -> bool {
	let state = doc.node(el).element_state;
	state.contains(ElementState::HOVER)
		|| state.contains(ElementState::ACTIVE)
		|| state.contains(ElementState::FOCUS_WITHIN)
}

/// Mounts `c`'s wanted items through its closures, releasing the others,
/// and keeps the held items (the pinned one, and a copied container's
/// selection-end items) mounted outside the window.
fn fill<A: HasUi>(app: &mut A, c: NodeId) -> bool {
	let ui = app.ui();
	let Some(v) = ui.virtuals.get(&c) else {
		return false;
	};
	let refresh = ui.item_refresh();
	let Some(builders) = ui.items.get(&c) else {
		return false;
	};
	let Some((ready, descending, paced)) = v.bind_window(refresh, builders.rebind.is_some()) else {
		return false;
	};
	let protect = v.bind_budget != 0 && builders.rebind.is_some();
	let len = v.model.len();
	let (wanted, window, old, old_held) =
		(v.wanted.clone(), v.window.clone(), v.elements.clone(), v.held.clone());
	let held_wanted = v.held_outside(&ready);
	let mut builders = ui.items.remove(&c).expect("registered items");
	let ItemBuilders { items, rebind } = &mut builders;
	let mut outgoing: SmallVec<[(usize, NodeId); 8]> = SmallVec::new();
	let mut held = SmallVec::<[(usize, NodeId); 3]>::new();
	let (before, after) = old_held.split_at(old_held.partition_point(|&(i, _)| i < window.start));
	for (i, el) in before
		.iter()
		.copied()
		.chain(window.clone().zip(old.iter().copied()))
		.chain(after.iter().copied())
	{
		if ready.contains(&i) || held_wanted.contains(&i) {
			continue;
		}
		if wanted.contains(&i) {
			// A superseding jump reached an already parked item outside the
			// new contiguous band. Its content and location remain correct.
			held.push((i, el));
			continue;
		}
		if rebind.is_some() {
			// A paused scroll holds hover on its old item. Don't lend that
			// identity (or a pressed/focused subtree) to a different item.
			if !interacting(app.ui(), el) {
				outgoing.push((i, el));
				continue;
			}
			if protect && i < len {
				held.push((i, el));
				continue;
			}
		}
		app.ui().detach(el);
		(items.unmount)(app, i, el);
	}
	if !descending {
		outgoing.reverse();
	}
	let mut element = |i: usize| {
		if window.contains(&i) {
			return old[i - window.start];
		}
		if let Ok(place) = old_held.binary_search_by_key(&i, |&(index, _)| index) {
			return old_held[place].1;
		}
		if let Some((from, el)) = outgoing.pop() {
			if rebind.as_mut().expect("recyclable element")(app, i, el) {
				return el;
			}
			app.ui().detach(el);
			(items.unmount)(app, from, el);
		}
		(items.mount)(app, i)
	};
	let elements: Vec<_> = if descending {
		let mut elements: Vec<_> = ready.clone().rev().map(&mut element).collect();
		elements.reverse();
		elements
	} else {
		ready.clone().map(&mut element).collect()
	};
	held.extend(held_wanted.iter().map(|&i| (i, element(i))));
	// Retain no more reusable slots than the unfinished target can consume.
	// Repeated jumps never stack a new pool onto an abandoned one.
	let already_held = held.iter().filter(|(i, _)| wanted.contains(i)).count();
	let mut reserve = wanted.len() - ready.len() - already_held;
	for (i, el) in outgoing {
		if reserve > 0 && i < len {
			held.push((i, el));
			reserve -= 1;
		} else {
			app.ui().detach(el);
			(items.unmount)(app, i, el);
		}
	}
	held.sort_unstable_by_key(|&(i, _)| i);
	let ui = app.ui();
	let (leading, trailing) = held.split_at(held.partition_point(|&(i, _)| i < ready.start));
	let order = leading
		.iter()
		.copied()
		.chain(ready.clone().zip(elements.iter().copied()))
		.chain(trailing.iter().copied());
	if !ui.contains(c) {
		// A callback removed the container; newly built elements were detached.
		for (_, el) in order {
			if ui.contains(el) {
				ui.remove(el);
			}
		}
		return true;
	}
	// Walk the existing children alongside the desired order. On a jump,
	// slots rebound in order already stand where they belong.
	let mut at = ui.children(c).len();
	let mut next = None;
	for (i, el) in order.rev() {
		if at > 0 && ui.children(c)[at - 1] == el {
			at -= 1;
		} else {
			if !(window.contains(&i) && ready.contains(&i)) {
				ui.insert_before(c, el, next);
			}
			// Inserting a detached element lands at `at`; moving an attached
			// one or skipping to an overlapping row can change that position.
			if ui.children(c).get(at) != Some(&el) {
				at = ui
					.children(c)
					.iter()
					.position(|&n| n == el)
					.expect("mounted child");
			}
		}
		next = Some(el);
	}
	ui.mount(c, ready.start, &elements, held.as_slice());
	if let Some(v) = ui.virtuals.get_mut(&c) {
		v.binding = ready != wanted;
		if paced {
			v.last_band = Some(refresh);
		}
	}
	ui.items.insert(c, builders);
	true
}
