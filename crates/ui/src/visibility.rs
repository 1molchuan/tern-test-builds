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
//! lays out again in the same flush. A skipped element becomes relevant
//! within one clip-viewport extent of its clip viewport on each side and is
//! skipped again past two, so a viewport moving a little lays nothing out.
//! Transforms are ignored: boxes are placed by layout offsets and scroll
//! alone (the one transform moving content, `-stencil-follow`, is a
//! paint-only spring).

use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;

use crate::{
	Document, Node, NodeId,
	css::{Keyword as K, Property as P},
	gfx, layout, style,
};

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
}

/// Document-wide `content-visibility` state.
pub struct VisibilityState {
	/// Elements with `content-visibility: auto`.
	pub auto:           FxHashSet<NodeId>,
	/// Scroll offsets or the viewport moved since the last [`check`].
	pub dirty:          bool,
	/// Whether relevance follows the clip viewport ([`Document::set_lazy`]).
	pub lazy:           bool,
	/// A virtual container's window waits for its first paint to overscan:
	/// the paint marks the next flush to check again ([`painted`]).
	pub awaiting_paint: bool,
	/// Scratch list of `auto`, reused across checks.
	scratch:            Vec<NodeId>,
	/// Memoized placements, reused across checks.
	geometry:           Geometry,
}

impl Default for VisibilityState {
	fn default() -> Self {
		Self {
			auto:           FxHashSet::default(),
			dirty:          false,
			lazy:           true,
			awaiting_paint: false,
			scratch:        Vec::new(),
			geometry:       Geometry::default(),
		}
	}
}

/// Whether `node`'s contents are skipped (`content-visibility: hidden`, or
/// `auto` while not relevant): nothing below it lays out.
pub fn skips(node: &Node) -> bool {
	node.visibility.skipped || node.style.computed.is(P::ContentVisibility, K::Hidden)
}

/// Where a box sits in the viewport: its border-box origin and the clips
/// around it, in viewport CSS px.
#[derive(Clone, Copy, Debug)]
pub struct Place {
	/// Border-box origin.
	pub origin:  [f32; 2],
	/// The part of the viewport the box shows through (its clip viewport).
	pub clip:    gfx::Rect,
	/// The part its children show through: `clip`, cut to its padding box
	/// along the axes its `overflow` clips.
	pub inner:   gfx::Rect,
	/// Its children's coordinate origin: `origin` less its scroll offset.
	pub content: [f32; 2],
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
				None => ([l.x, l.y], gfx::Rect::new(0.0, 0.0, doc.viewport[0], doc.viewport[1])),
			};
			let cs = &node.style.computed;
			let padding = gfx::Rect::new(
				origin[0] + l.border[3],
				origin[1] + l.border[0],
				(l.width - l.border[1] - l.border[3]).max(0.0),
				(l.height - l.border[0] - l.border[2]).max(0.0),
			);
			let mut inner = clip;
			if !cs.is(P::OverflowX, K::Visible) {
				let cut = clip.intersect(&gfx::Rect::new(padding.x, clip.y, padding.w, clip.h));
				inner.x = cut.x;
				inner.w = cut.w;
			}
			if !cs.is(P::OverflowY, K::Visible) {
				let cut = clip.intersect(&gfx::Rect::new(clip.x, padding.y, clip.w, padding.h));
				inner.y = cut.y;
				inner.h = cut.h;
			}
			let content = [origin[0] - node.scroll[0], origin[1] - node.scroll[1]];
			let place = Place { origin, clip, inner, content };
			self.memo.insert(n, place);
			above = Some(place);
		}
		above
	}
}

/// Whether border box `rect` (`[x, y, w, h]`) lies within `k` times `clip`'s
/// extent of `clip` on each side; never for an empty clip.
fn reaches(rect: [f32; 4], clip: gfx::Rect, k: f32) -> bool {
	if clip.w <= 0.0 || clip.h <= 0.0 {
		return false;
	}
	let (mx, my) = (clip.w * k, clip.h * k);
	rect[0] <= clip.right() + mx
		&& rect[0] + rect[2] >= clip.x - mx
		&& rect[1] <= clip.bottom() + my
		&& rect[1] + rect[3] >= clip.y - my
}

/// Brings `content-visibility: auto` relevance and the windows of virtual
/// containers up to date against the layout as it stands; true when a
/// change needs another layout.
pub fn check(doc: &mut Document) -> bool {
	let mut geometry = std::mem::take(&mut doc.visibility.geometry);
	geometry.clear();
	let mut changed = relevance(doc, &mut geometry);
	changed |= crate::items::check(doc, &mut geometry);
	doc.visibility.geometry = geometry;
	changed
}

/// The relevance pass of [`check`].
fn relevance(doc: &mut Document, geometry: &mut Geometry) -> bool {
	if doc.visibility.auto.is_empty() {
		return false;
	}
	let lazy = doc.visibility.lazy;
	let focus: SmallVec<[NodeId; 4]> = doc.focused().map_or_else(SmallVec::new, |f| {
		doc.inclusive_ancestors(f)
			.filter(|a| doc.visibility.auto.contains(a))
			.collect()
	});
	let mut ids = std::mem::take(&mut doc.visibility.scratch);
	ids.clear();
	ids.extend(doc.visibility.auto.iter().copied());
	let mut changed = false;
	for &id in &ids {
		if !doc.contains(id) {
			doc.visibility.auto.remove(&id);
			continue;
		}
		// Boxless (under `display: none` or a skipped ancestor): it keeps its
		// state until it has a place again.
		let Some(place) = geometry.place(doc, id) else {
			continue;
		};
		let [w, h] = doc.box_size(id);
		let rect = [place.origin[0], place.origin[1], w, h];
		let v = doc.nodes[id].visibility;
		let near = reaches(rect, place.clip, 1.0);
		if v.activated && near {
			doc.nodes[id].visibility.activated = false;
		}
		let relevant = !lazy
			|| v.activated
			|| focus.contains(&id)
			|| near
			|| (!v.skipped && reaches(rect, place.clip, 2.0));
		if relevant == v.skipped {
			set_skipped(doc, id, !relevant);
			changed = true;
		}
	}
	doc.visibility.scratch = ids;
	changed
}

/// Skips or lays out `id`'s contents.
fn set_skipped(doc: &mut Document, id: NodeId, skipped: bool) {
	doc.nodes[id].visibility.skipped = skipped;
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
		if auto {
			doc.visibility.auto.insert(node);
		} else {
			v.remembered = None;
			doc.visibility.auto.remove(&node);
		}
	}
	style::content_visibility_changed(doc, node, matches!(is, Some(K::Auto | K::Hidden)));
	doc.visibility.dirty = true;
}

/// A display list was built: windows waiting for their first paint check
/// again on the next flush.
pub fn painted(doc: &mut Document) {
	if std::mem::take(&mut doc.visibility.awaiting_paint) {
		doc.visibility.dirty = true;
	}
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
		if doc.visibility.auto.contains(&a) {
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
		let [w, h] = self.box_size(node);
		let clip = place.clip;
		let top = (clip.y - place.origin[1]).clamp(0.0, h);
		let across = clip.w > 0.0 && place.origin[0] <= clip.right() && place.origin[0] + w >= clip.x;
		if !across {
			return Some([top, top]);
		}
		Some([top, (clip.bottom() - place.origin[1]).clamp(top, h)])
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
