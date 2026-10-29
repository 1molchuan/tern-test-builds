//! `content-visibility` and the clip geometry engine virtualization reads.
//!
//! An element with `content-visibility: auto` lays out, paints and exposes
//! its contents only while they are *relevant* to the user: near its clip
//! viewport (the part of the window its scroll containers let it show
//! through), holding focus, or activated by [`Document::scroll_into_view`]
//! or [`Document::focus`] until a check finds it near. While skipped it is a
//! leaf sized by `contain-intrinsic-size` (with `auto`, its size when last
//! laid out); its descendants keep their last styles ([`crate::style`]
//! defers them as below a hidden boundary), drop their layout state and
//! generate no paint, hit-test or accessibility nodes, and focus navigation
//! passes them by. `content-visibility: hidden` skips its contents always.
//!
//! [`check`] runs after every layout in [`Document::flush`] and after scroll
//! offsets or the viewport moved: it brings relevance up to date and then
//! the windows of engine virtual containers ([`crate::items`]); a change
//! lays out again in the same flush. It looks only inside the boxes that
//! moved, resized or scrolled since the last check ([`VisibilityState::moved`])
//! and at the containers whose items changed, unless what changed reaches
//! everything (the viewport, focus, a new `auto` element, the lazy switch)
//! or so much that checking all is cheaper. What the walk inside a big moved
//! box finds stays cached ([`VisibilityState::found`]) until its contents
//! change, so a box that only moves again costs no walk. A skipped element
//! becomes relevant within one clip-viewport extent of its clip viewport on
//! each side and is skipped again past two, so a viewport moving a little
//! lays nothing out.
//! Transforms are ignored: boxes are placed by layout offsets and scroll
//! alone (element extension transforms, such as `stencil-effects`'
//! `-stencil-follow`, move content at paint only).

use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use crate::{
	Document, Node, NodeId,
	css::{Keyword as K, Property as P},
	gfx, layout, style,
};

/// Boxes [`VisibilityState::moved`] records before a full check is
/// cheaper.
const MOVED_MAX: usize = 1024;

/// Nodes a walk inside a moved box visits before what it found is cached.
const FOUND_MIN: usize = 64;

/// Cached walks [`VisibilityState::found`] holds before it starts over.
const FOUND_MAX: usize = 16;

/// `content-visibility: auto` state of an element.
#[derive(Clone, Copy, Debug, Default)]
pub struct Visibility {
	/// Not relevant to the user: its contents are skipped.
	pub skipped:    bool,
	/// Held relevant ([`activate`]) until a check finds it near its clip
	/// viewport.
	pub activated:  bool,
	/// Content-box size when last laid out unskipped
	/// (`contain-intrinsic-size: auto`).
	pub remembered: Option<[f32; 2]>,
	/// Has `content-visibility: auto`.
	pub auto:       bool,
	/// First real measurement belongs to the current host layout batch.
	measuring:      bool,
	/// Listed in [`VisibilityState::auto`].
	listed:         bool,
	/// Keys an entry of [`VisibilityState::found`].
	cached:         bool,
	/// The [`VisibilityState::walk`] of the last [`affected`] walk that
	/// reached it.
	walked:         u64,
}

/// Document-wide `content-visibility` state.
pub struct VisibilityState {
	/// Elements with `content-visibility: auto`, and ones that left it or
	/// the document since the last full check (which drops them).
	pub auto:    Vec<NodeId>,
	/// The next [`check`] looks at every element and container.
	pub dirty:   bool,
	/// Boxes that moved, resized or scrolled since the last [`check`]: the
	/// next one looks at what lies inside them (and at a virtual container
	/// whose item one is).
	pub moved:   Vec<NodeId>,
	/// Virtual containers whose items or window changed since the last
	/// [`check`].
	pub touched: Vec<NodeId>,
	/// Whether relevance follows the clip viewport ([`Document::set_lazy`]).
	pub lazy:    bool,
	/// Auto boxes taking their first real measurement in the host batch.
	measuring:   Vec<NodeId>,
	/// The `auto` elements a whole walk from a moved box reached (not
	/// descending into skipped contents), by box: valid until a child list,
	/// `auto` or skipped state the walk depends on changes ([`restructured`]).
	pub found:   FxHashMap<NodeId, Vec<NodeId>>,
	/// Scratch state of [`affected`], reused across checks.
	scratch:     Scratch,
	/// Memoized placements, reused across checks.
	geometry:    Geometry,
	/// Counts [`affected`] walks: a node whose [`Visibility::walked`] equals
	/// it was reached by the current one.
	walk:        u64,
}

/// What [`affected`] collects, and its walk's state.
#[derive(Default)]
struct Scratch {
	/// `auto` elements to look at.
	auto:       Vec<NodeId>,
	/// Virtual containers to look at.
	containers: Vec<NodeId>,
	/// The walk's stack.
	stack:      Vec<NodeId>,
	/// Moved boxes whose cached walk this check used.
	roots:      Vec<NodeId>,
}

impl Default for VisibilityState {
	fn default() -> Self {
		Self {
			auto:      Vec::new(),
			dirty:     false,
			moved:     Vec::new(),
			touched:   Vec::new(),
			lazy:      true,
			measuring: Vec::new(),
			found:     FxHashMap::default(),
			scratch:   Scratch::default(),
			geometry:  Geometry::default(),
			walk:      0,
		}
	}
}

impl VisibilityState {
	/// Whether a [`check`] has anything to look at.
	pub const fn pending(&self) -> bool {
		self.dirty || !self.moved.is_empty() || !self.touched.is_empty()
	}

	/// Box `id` moved, resized or scrolled: the next [`check`] looks inside
	/// it.
	pub fn moved(&mut self, id: NodeId) {
		if self.dirty {
			return;
		}
		if self.moved.len() >= MOVED_MAX {
			self.dirty = true;
			self.moved.clear();
		} else {
			self.moved.push(id);
		}
	}

	/// Virtual container `id`'s items or window changed: the next [`check`]
	/// looks at it.
	pub fn touch(&mut self, id: NodeId) {
		if !self.dirty && !self.touched.contains(&id) {
			self.touched.push(id);
		}
	}
}

/// Whether `node`'s contents are skipped (`content-visibility: hidden`, or
/// `auto` while not relevant): nothing below it lays out.
pub fn skips(node: &Node) -> bool {
	node.visibility.skipped || node.style.computed.is(P::ContentVisibility, K::Hidden)
}

/// Least reach (px) a clip extends each way however small it is.
pub const REACH_MIN: f32 = 320.0;

/// What a box shows through, in viewport CSS px, at three reaches.
///
/// `exact` is what shows. `near` is what scrolling about one clip extent
/// (at least [`REACH_MIN`]) at the viewport or any clipping ancestor would
/// show: lazy content there is laid out and virtual containers mount their
/// items there, so whatever settles does so before it shows, wherever it
/// nests (an item in a clamped card above the viewport included). `far`,
/// twice that, holds what was laid out or mounted until it leaves.
#[derive(Clone, Copy, Debug)]
pub struct Clips {
	/// The part that shows.
	pub exact: gfx::Rect,
	/// The part within one reach.
	pub near:  gfx::Rect,
	/// The part within two reaches.
	pub far:   gfx::Rect,
}

impl Clips {
	/// The viewport's.
	fn viewport(rect: gfx::Rect) -> Self {
		Self { exact: rect, near: reach(rect, 1.0), far: reach(rect, 2.0) }
	}

	/// These clips cut by padding box `padding` along the axes `axes`
	/// (`[x, y]`) clip, each reach by the padding box grown as far.
	fn cut(self, padding: gfx::Rect, axes: [bool; 2]) -> Self {
		let cut = |clip: gfx::Rect, by: gfx::Rect| {
			let mut out = clip;
			if axes[0] {
				let c = clip.intersect(&gfx::Rect::new(by.x, clip.y, by.w, clip.h));
				(out.x, out.w) = (c.x, c.w);
			}
			if axes[1] {
				let c = clip.intersect(&gfx::Rect::new(clip.x, by.y, clip.w, by.h));
				(out.y, out.h) = (c.y, c.h);
			}
			out
		};
		Self {
			exact: cut(self.exact, padding),
			near:  cut(self.near, reach(padding, 1.0)),
			far:   cut(self.far, reach(padding, 2.0)),
		}
	}
}

/// `rect` grown `k` times its extent (at least [`REACH_MIN`]) each way on
/// each axis.
fn reach(rect: gfx::Rect, k: f32) -> gfx::Rect {
	let (dx, dy) = (k * rect.w.max(REACH_MIN), k * rect.h.max(REACH_MIN));
	gfx::Rect::new(rect.x - dx, rect.y - dy, rect.w + 2.0 * dx, rect.h + 2.0 * dy)
}

/// Where a box sits in the viewport: its border-box origin and the clips
/// around it, in viewport CSS px.
#[derive(Clone, Copy, Debug)]
pub struct Place {
	/// Border-box origin.
	pub origin:  [f32; 2],
	/// What the box shows through (its clip viewport and reaches).
	pub clip:    Clips,
	/// What its children show through: `clip`, cut to its padding box along
	/// the axes its `overflow` clips.
	pub inner:   Clips,
	/// Its children's coordinate origin: `origin` less its scroll offset.
	pub content: [f32; 2],
	/// Inside a mounted virtual item: auto content needs a real first
	/// measurement before it may stand in at that remembered size.
	pub item:    bool,
}

/// Boxes placed in the viewport during one pass over many of them, each
/// ancestor walked once.
#[derive(Default)]
pub struct Geometry {
	/// Placements by box.
	memo:  FxHashMap<NodeId, Place>,
	/// Scratch chain of unplaced ancestors.
	chain: Vec<NodeId>,
}

impl Geometry {
	/// Forgets every placement (layout or scrolling moved boxes).
	pub fn clear(&mut self) {
		self.memo.clear();
	}

	/// Where `node`'s box sits; `None` when it has none.
	pub fn place(&mut self, doc: &Document, node: NodeId) -> Option<Place> {
		if !doc.nodes[node].layout.has_box {
			return None;
		}
		self.chain.clear();
		let mut at = node;
		let mut above = loop {
			if let Some(&place) = self.memo.get(&at) {
				break Some(place);
			}
			self.chain.push(at);
			match layout::layout_parent(doc, at) {
				Some(parent) => at = parent,
				None => break None,
			}
		};
		while let Some(n) = self.chain.pop() {
			let node = &doc.nodes[n];
			let l = &node.layout;
			let (origin, clip) = match above {
				Some(parent) => ([parent.content[0] + l.x, parent.content[1] + l.y], parent.inner),
				None => (
					[l.x, l.y],
					Clips::viewport(gfx::Rect::new(0.0, 0.0, doc.viewport.w, doc.viewport.h)),
				),
			};
			let cs = &node.style.computed;
			let padding = gfx::Rect::new(
				origin[0] + l.border[3],
				origin[1] + l.border[0],
				(l.width - l.border[1] - l.border[3]).max(0.0),
				(l.height - l.border[0] - l.border[2]).max(0.0),
			);
			let axes = [!cs.is(P::OverflowX, K::Visible), !cs.is(P::OverflowY, K::Visible)];
			let inner = if axes == [false; 2] {
				clip
			} else {
				clip.cut(padding, axes)
			};
			let content = [origin[0] - node.scroll[0], origin[1] - node.scroll[1]];
			let item = above.is_some_and(|parent| parent.item)
				|| node
					.parent
					.and_then(|parent| doc.virtuals.get(&parent))
					.is_some_and(|v| v.owns(n));
			let place = Place { origin, clip, inner, content, item };
			self.memo.insert(n, place);
			above = Some(place);
		}
		above
	}
}

/// Whether border box `rect` (`[x, y, w, h]`) touches `clip`; never for an
/// empty clip.
fn touches(rect: [f32; 4], clip: gfx::Rect) -> bool {
	!clip.is_empty()
		&& rect[0] <= clip.right()
		&& rect[0] + rect[2] >= clip.x
		&& rect[1] <= clip.bottom()
		&& rect[1] + rect[3] >= clip.y
}

/// Brings `content-visibility: auto` relevance and the windows of virtual
/// containers up to date against the layout as it stands; true when a
/// change needs another layout.
pub fn check(doc: &mut Document) -> bool {
	let full = std::mem::take(&mut doc.visibility.dirty);
	let mut moved = std::mem::take(&mut doc.visibility.moved);
	let mut touched = std::mem::take(&mut doc.visibility.touched);
	let mut scratch = std::mem::take(&mut doc.visibility.scratch);
	let mut geometry = std::mem::take(&mut doc.visibility.geometry);
	geometry.clear();
	let focus = focus_of(doc);
	let changed = if !full && affected(doc, &moved, &mut scratch) {
		for &c in &touched {
			if !scratch.containers.contains(&c) {
				scratch.containers.push(c);
			}
		}
		let mut changed = false;
		for &id in &scratch.auto {
			changed |= judge(doc, &mut geometry, &focus, id);
		}
		changed | crate::items::check(doc, &mut geometry, &scratch.containers)
	} else {
		let changed = relevance(doc, &mut geometry, &focus);
		scratch.containers.clear();
		scratch.containers.extend(doc.virtuals.keys().copied());
		changed | crate::items::check(doc, &mut geometry, &scratch.containers)
	};
	// Anything the check itself recorded waits for the next one.
	moved.clear();
	moved.append(&mut doc.visibility.moved);
	touched.clear();
	touched.append(&mut doc.visibility.touched);
	let vs = &mut doc.visibility;
	(vs.moved, vs.touched, vs.scratch, vs.geometry) = (moved, touched, scratch, geometry);
	changed
}

/// Collects into `scratch` the `auto` elements and virtual containers
/// inside the boxes in `moved`, and the containers holding one of them as
/// an item; false when the walk would visit more nodes than checking every
/// element costs. A box with a cached walk ([`VisibilityState::found`])
/// is not walked; a big one walked whole is cached.
fn affected(doc: &mut Document, moved: &[NodeId], scratch: &mut Scratch) -> bool {
	let Scratch { auto, containers, stack, roots } = scratch;
	auto.clear();
	containers.clear();
	roots.clear();
	// Nodes this walk reached carry its count: a stamp, not a hash set.
	doc.visibility.walk += 1;
	let walk = doc.visibility.walk;
	let mut budget = 4 * (doc.visibility.auto.len() + doc.virtuals.len()) + 256;
	// Walks (cached or not) collected from: past one, they may overlap.
	let mut walks = 0_usize;
	for &m in moved {
		if !doc.contains(m) {
			continue;
		}
		// An item resized: its container measures it again.
		if let Some(p) = doc.parent(m)
			&& doc.virtuals.contains_key(&p)
			&& !containers.contains(&p)
		{
			containers.push(p);
		}
		if std::mem::replace(&mut doc.nodes[m].visibility.walked, walk) == walk {
			continue;
		}
		walks += 1;
		if doc.nodes[m].visibility.cached
			&& let Some(found) = doc.visibility.found.get(&m)
		{
			roots.push(m);
			auto.extend_from_slice(found);
			continue;
		}
		let (from, left) = (auto.len(), budget);
		// No earlier walk reached into `m`: `auto[from..]` is all it holds.
		let mut whole = true;
		stack.clear();
		stack.push(m);
		while let Some(n) = stack.pop() {
			if budget == 0 {
				return false;
			}
			budget -= 1;
			let node = &doc.nodes[n];
			if node.visibility.auto {
				auto.push(n);
			}
			if doc.virtuals.contains_key(&n) && !containers.contains(&n) {
				containers.push(n);
			}
			// Nothing inside skipped contents has a box to check.
			if node.visibility.skipped {
				continue;
			}
			for i in 0..node.children.len() {
				let c = doc.nodes[n].children[i];
				if std::mem::replace(&mut doc.nodes[c].visibility.walked, walk) == walk {
					whole = false;
				} else {
					stack.push(c);
				}
			}
		}
		if whole && left - budget >= FOUND_MIN {
			remember(doc, m, &auto[from..]);
		}
	}
	if !roots.is_empty() {
		// Containers are few: found from each up, not cached.
		for &c in doc.virtuals.keys() {
			if !containers.contains(&c) && reached(doc, roots, c) {
				containers.push(c);
			}
		}
		if walks > 1 {
			auto.sort_unstable();
			auto.dedup();
		}
	}
	true
}

/// Whether a walk from one of `roots` reaches `node`: one is an inclusive
/// ancestor and none from it down to `node`'s parent is skipped.
fn reached(doc: &Document, roots: &[NodeId], node: NodeId) -> bool {
	let mut at = node;
	loop {
		if roots.contains(&at) {
			return true;
		}
		match doc.nodes[at].parent {
			Some(p) if !doc.nodes[p].visibility.skipped => at = p,
			_ => return false,
		}
	}
}

/// Caches `found`, the `auto` elements a whole walk from `root` reached.
fn remember(doc: &mut Document, root: NodeId, found: &[NodeId]) {
	let cache = &mut doc.visibility.found;
	if cache.len() >= FOUND_MAX {
		for &r in cache.keys() {
			doc.nodes[r].visibility.cached = false;
		}
		cache.clear();
	}
	cache.insert(root, found.to_vec());
	doc.nodes[root].visibility.cached = true;
}

/// What a walk reaches at or below `node` changed (its child list, or its
/// own `auto` or skipped state): drops the cached walks
/// ([`VisibilityState::found`]) from the boxes that reach it.
pub fn restructured(doc: &mut Document, node: NodeId) {
	if doc.visibility.found.is_empty() {
		return;
	}
	let mut at = node;
	loop {
		let n = &mut doc.nodes[at];
		let parent = n.parent;
		if std::mem::take(&mut n.visibility.cached) {
			doc.visibility.found.remove(&at);
			if doc.visibility.found.is_empty() {
				return;
			}
		}
		// A walk from above stops at a skipped box.
		match parent {
			Some(p) if !doc.nodes[p].visibility.skipped => at = p,
			_ => return,
		}
	}
}

/// Node `id`, with state `v`, is freed: its cached walk goes.
pub fn freed(state: &mut VisibilityState, id: NodeId, v: &Visibility) {
	if v.cached {
		state.found.remove(&id);
	}
}

/// The `auto` elements holding focus: relevant wherever they are.
type Focus = SmallVec<[NodeId; 4]>;

/// The `auto` inclusive ancestors of `doc`'s focused element.
fn focus_of(doc: &Document) -> Focus {
	doc.focused().map_or_default(|f| {
		doc.inclusive_ancestors(f)
			.filter(|&a| doc.nodes[a].visibility.auto)
			.collect()
	})
}

/// The relevance pass of a full [`check`]: every `auto` element, dropping
/// the ones that left it or the document.
fn relevance(doc: &mut Document, geometry: &mut Geometry, focus: &Focus) -> bool {
	let mut ids = std::mem::take(&mut doc.visibility.auto);
	let mut changed = false;
	ids.retain(|&id| {
		let listed = doc.contains(id) && doc.nodes[id].visibility.auto;
		if !listed {
			if doc.contains(id) {
				doc.nodes[id].visibility.listed = false;
			}
			return false;
		}
		changed |= judge(doc, geometry, focus, id);
		true
	});
	ids.append(&mut doc.visibility.auto);
	doc.visibility.auto = ids;
	changed
}

/// Brings `auto` element `id`'s relevance up to date; true when it changed
/// (another layout follows).
fn judge(doc: &mut Document, geometry: &mut Geometry, focus: &Focus, id: NodeId) -> bool {
	// Boxless (under `display: none` or a skipped ancestor): it keeps its
	// state until it has a place again.
	let Some(place) = geometry.place(doc, id) else {
		return false;
	};
	let crate::gfx::Size { w, h } = doc.box_size(id);
	let rect = [place.origin[0], place.origin[1], w, h];
	let v = doc.nodes[id].visibility;
	let near = touches(rect, place.clip.near);
	if v.activated && near {
		doc.nodes[id].visibility.activated = false;
	}
	if place.item && v.remembered.is_none() && !v.measuring && doc.layout_batch != 0 {
		doc.nodes[id].visibility.measuring = true;
		doc.visibility.measuring.push(id);
	}
	let relevant = !doc.visibility.lazy
		|| v.measuring
		|| (place.item && v.remembered.is_none())
		|| v.activated
		|| near
		|| (!v.skipped && touches(rect, place.clip.far))
		|| focus.contains(&id);
	if relevant == v.skipped {
		set_skipped(doc, id, !relevant);
		return true;
	}
	false
}

/// Releases first-measurement boxes only after the host committed their
/// fitted geometry; offscreen boxes can now use those remembered sizes.
pub fn commit_measurements(doc: &mut Document) {
	for id in std::mem::take(&mut doc.visibility.measuring) {
		if doc.contains(id) {
			doc.nodes[id].visibility.measuring = false;
			doc.visibility.moved(id);
		}
	}
}

/// Skips or lays out `id`'s contents.
fn set_skipped(doc: &mut Document, id: NodeId, skipped: bool) {
	doc.nodes[id].visibility.skipped = skipped;
	restructured(doc, id);
	style::hiding_touched(doc, id);
	doc.mark_layout(id);
	if !skipped {
		style::reveal_skipped(doc, id);
	}
}

/// Records `node`'s new computed `content-visibility` (`was` → `is`): an
/// element turning `auto` starts skipped (its first layout as a placeholder
/// costs nothing; the check that follows lays out the relevant ones), one
/// leaving it lays out its contents.
pub fn styled(doc: &mut Document, node: NodeId, was: Option<K>, is: Option<K>) {
	let auto = is == Some(K::Auto);
	if auto != (was == Some(K::Auto)) {
		let v = &mut doc.nodes[node].visibility;
		v.skipped = auto;
		v.activated = false;
		v.auto = auto;
		if !auto {
			v.remembered = None;
		} else if !v.listed {
			v.listed = true;
			doc.visibility.auto.push(node);
		}
		if auto {
			crate::memo::arrived(doc, node);
		}
		restructured(doc, node);
	}
	style::content_visibility_changed(doc, node, matches!(is, Some(K::Auto | K::Hidden)));
	doc.visibility.moved(node);
}

/// Holds every `content-visibility: auto` ancestor of `node` relevant
/// ([`Visibility::activated`]), laying out the skipped ones: what a script
/// scrolling to or focusing an element inside needs.
pub fn activate(doc: &mut Document, node: NodeId) {
	if doc.visibility.auto.is_empty() {
		return;
	}
	let mut at = doc.parent(node);
	while let Some(a) = at {
		if doc.nodes[a].visibility.auto {
			doc.nodes[a].visibility.activated = true;
			if doc.nodes[a].visibility.skipped {
				set_skipped(doc, a, false);
			}
		}
		at = doc.parent(a);
	}
}

impl Document {
	/// The vertical part `[top, bottom]` of `node`'s border box its clip
	/// viewport shows, in px from the border-box top (empty when scrolled or
	/// clipped away, `None` without a box). Reads the layout as it stands
	/// (call after [`Self::flush`]); ignores transforms. Painters that draw
	/// only their visible rows read it.
	pub fn visible_part(&self, node: NodeId) -> Option<[f32; 2]> {
		let place = Geometry::default().place(self, node)?;
		let crate::gfx::Size { w, h } = self.box_size(node);
		let clip = place.clip.exact;
		let top = (clip.y - place.origin[1]).clamp(0.0, h);
		let across = clip.w > 0.0 && place.origin[0] <= clip.right() && place.origin[0] + w >= clip.x;
		if !across {
			return Some([top, top]);
		}
		Some([top, (clip.bottom() - place.origin[1]).clamp(top, h)])
	}

	/// Whether `content-visibility` skips `node`'s contents (`hidden`, or
	/// `auto` while not relevant to the user): its descendants have no
	/// boxes, though they show once it is relevant
	/// ([`Self::focus`] or [`Self::scroll_into_view`] on one makes it so).
	/// Reads the layout as it stands (call after [`Self::flush`]).
	pub fn skips_contents(&self, node: NodeId) -> bool {
		skips(&self.nodes[node])
	}

	/// Sets whether `content-visibility: auto` and engine virtual containers
	/// follow the clip viewport (`true`, the default) or lay out everything
	/// (`false`: every element relevant, every container wanting all its
	/// items), for full-document captures.
	pub const fn set_lazy(&mut self, lazy: bool) {
		if self.visibility.lazy != lazy {
			self.visibility.lazy = lazy;
			self.visibility.dirty = true;
		}
	}
}
