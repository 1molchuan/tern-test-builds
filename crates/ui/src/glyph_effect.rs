//! Retained text motion without a DOM node per character.
//!
//! CSS is the primary authoring surface:
//! ```css
//! .answer {
//!   -stencil-text-effect: reveal;
//!   -stencil-text-offset: 0 8px;
//!   -stencil-text-scale: .96 .96;
//!   -stencil-text-blur: 4px;
//!   -stencil-text-stagger: .025;
//!   animation: resolve 500ms ease-out both;
//! }
//! @keyframes resolve { from { -stencil-progress: 0 } to { -stencil-progress: 1 } }
//! .count { -stencil-text-effect: numeric; -stencil-text-duration: 300ms; }
//! ```
//! `morph` and `numeric` automatically capture the previous glyphs on ordinary
//! `set_text`. Their duration clock is overridden by an authored/animated
//! `-stencil-progress`; explicit progress is sampled directly, preserving CSS
//! easing. Stagger is a fraction of the complete run and is compressed for long
//! text so progress 1 always finishes every cluster. Removing the effect class
//! releases old runs immediately. Reduced motion shows the committed final
//! text.
//!
//! The APIs on [`Document`] are also available on [`crate::Ui`]. Indices follow
//! shaped glyph paint order (lines top-to-bottom, runs in visual bidi order),
//! not Unicode scalar indices. A ligature, combining sequence or emoji cluster
//! moves together; the first glyph's explicit effect controls that cluster.
//! Newlines and collapsed whitespace have no glyph slot. Ordinary `set_text`
//! cancels programmatic slot maps; CSS-selected morph/numeric owners replace
//! them automatically with a transition to the newly shaped text.
//! Use [`Document::glyph_info`]
//! to associate slots with source UTF-8 ranges. Effects inherit to descendant
//! text; a nearer effect owner overrides an ancestor.
//!
//! CSS state is published by ordinary `flush`/scene preparation, not only by
//! advancing the document clock. Inline owners need no padding or box of
//! their own: their descendants' shaped clusters remain the effect slots.
//! Motion uses document milliseconds, including freeze and `seek_animations`.
//! Only replacing text changes layout. Sampling, setting and clearing effects
//! invalidate paint alone and leave the normal cached glyph path untouched.
//! ```ignore
//! ui.reveal_glyphs(label, GlyphReveal::default());
//! ui.morph_text(label, "Shared letters move", GlyphTransition::default());
//! ui.roll_number(counter, 1042, GlyphTransition::default());
//! ui.clear_glyph_effects(label); // show the committed text immediately
//! ```
//!
//! Removing the owner releases all captured old glyphs; clearing a transition
//! immediately displays its already-committed final text. Reduced motion
//! commits the final state without travel, scale or blur.

use std::{
	cell::{Ref, RefCell},
	collections::VecDeque,
	hash::{Hash, Hasher},
	ops::Range,
	rc::Rc,
};

use rustc_hash::{FxHashMap, FxHashSet, FxHasher};
use smallvec::SmallVec;

use crate::{
	ComputedStyle, Document, NodeId,
	css::{Property, TextEffect, Value},
	gfx, layout, text,
};

/// One shaped glyph slot, returned by [`Document::glyph_info`].
#[derive(Clone, Debug)]
pub struct GlyphInfo {
	/// Source text node (or generated-content element).
	pub node:     NodeId,
	/// UTF-8 source bytes covered by the complete shaping cluster.
	pub source:   Range<usize>,
	/// Cluster index in visual paint order; equal for all its glyphs.
	pub cluster:  usize,
	/// Baseline origin in the effect anchor's local CSS pixels.
	pub position: [f32; 2],
}

/// A staggered resolve from `from` to the identity glyph effect.
#[derive(Clone, Copy, Debug)]
pub struct GlyphReveal {
	/// Duration of each cluster, in document milliseconds.
	pub duration_ms: f64,
	/// Delay between visual clusters, in milliseconds.
	pub stagger_ms:  f64,
	/// Initial offset, scale, alpha and local-pixel blur.
	pub from:        gfx::GlyphEffect,
}

impl Default for GlyphReveal {
	fn default() -> Self {
		Self {
			duration_ms: 300.0,
			stagger_ms:  18.0,
			from:        gfx::GlyphEffect {
				offset:  [0.0, 0.0],
				scale:   [0.96; 2],
				opacity: 0.0,
				blur:    4.0,
			},
		}
	}
}

/// Timing and arrival/exit geometry for a text morph or numeric roll.
#[derive(Clone, Copy, Debug)]
pub struct GlyphTransition {
	/// Per-cluster duration in document milliseconds.
	pub duration_ms: f64,
	/// Delay between changed clusters in milliseconds.
	pub stagger_ms:  f64,
	/// Arrival travel in CSS pixels; exits travel in the opposite direction.
	/// Numeric rolls use its vertical magnitude (or one font em when zero).
	pub offset:      [f32; 2],
	/// Maximum arrival/exit Gaussian sigma in local CSS pixels.
	pub blur:        f32,
}

impl Default for GlyphTransition {
	fn default() -> Self {
		Self { duration_ms: 350.0, stagger_ms: 12.0, offset: [0.0, 8.0], blur: 3.0 }
	}
}

/// A captured cluster, including its old paint and font instances. Atlas keys
/// are not held: ghosts are rasterized at the current layer's scale.
#[derive(Clone, Debug)]
pub(crate) struct Cluster {
	pub node:   NodeId,
	pub source: Range<usize>,
	pub text:   String,
	pub first:  usize,
	pub glyphs: Vec<CapturedGlyph>,
}

#[derive(Clone, Debug)]
pub(crate) struct CapturedGlyph {
	pub glyph:        text::PlacedGlyph,
	pub font:         u32,
	pub size:         f32,
	pub at:           [f32; 2],
	pub mask:         text::GlyphMask,
	pub text_snap:    text::TextSnap,
	pub paint:        Rc<gfx::Paint>,
	pub paint_offset: [f32; 2],
	pub effect:       gfx::GlyphEffect,
}

#[derive(Clone, Debug)]
pub(crate) struct Snapshot {
	pub anchor:   NodeId,
	pub clusters: Vec<Cluster>,
	pub lookup:   FxHashMap<(NodeId, u32), usize>,
	pub len:      usize,
}

#[derive(Default)]
pub(crate) struct GlyphEffects {
	entries:      FxHashMap<NodeId, Entry>,
	/// Bumped whenever a node without an entry gains one or a live subtree
	/// lands under another parent than it left ([`Self::attached`]): an
	/// [`OwnerSlot`] resolved under another value may name the wrong owner.
	/// Dropped entries need no bump: a slot whose owner lost its entry
	/// resolves again, and no other slot's owner changes.
	owners:       u64,
	/// Live detached subtrees and the parent each left ([`Self::detached`]).
	left:         FxHashMap<NodeId, NodeId>,
	active:       usize,
	/// Tick scratch is retained rather than allocating every frame.
	dirty:        Vec<NodeId>,
	/// Sparse CSS owners registered by style finalization.
	css_nodes:    FxHashSet<NodeId>,
	css_dirty:    FxHashSet<NodeId>,
	layout_epoch: u64,
	css_layout:   u64,
	css_reduced:  bool,
	/// Where owners sit for paint's queries, rebuilt lazily (see [`Reach`]).
	reach:        RefCell<Reach>,
}

impl GlyphEffects {
	pub(crate) const fn active(&self) -> bool {
		self.active != 0
	}

	/// Sets `node`'s entry, replacing the one it had.
	fn insert(&mut self, node: NodeId, entry: Entry) {
		let owned = self.entries.contains_key(&node);
		self.remove(node);
		self.active += usize::from(entry.timed());
		self.entries.insert(node, entry);
		if !owned {
			self.reowned();
		}
	}

	/// Drops `node`'s entry, and [`Reach`] even without one: every insertion
	/// removes first.
	pub(crate) fn remove(&mut self, node: NodeId) {
		if let Some(entry) = self.entries.remove(&node) {
			self.active -= usize::from(entry.timed());
		}
		self.unreach();
	}

	/// Notes live subtree `node` leaving `parent` ([`Document::detach`],
	/// [`Document::lift`]) until it is linked again ([`Self::attached`]).
	pub(crate) fn detached(&mut self, node: NodeId, parent: NodeId) {
		self.left.insert(node, parent);
	}

	/// Notes `node` linked under `parent` ([`Document::insert_before`]). Text
	/// in it may have another owner only when it left another parent: moving
	/// is the only way a span's ancestors change, a subtree linked for the
	/// first time has never been painted, and a removed node's id is never
	/// reused.
	pub(crate) fn attached(&mut self, node: NodeId, parent: NodeId) {
		if self.left.remove(&node).is_some_and(|left| left != parent) {
			self.reowned();
		}
	}

	/// Invalidates every [`OwnerSlot`].
	const fn reowned(&mut self) {
		self.owners = self.owners.wrapping_add(1);
	}

	pub(crate) fn freed(&mut self, node: NodeId) {
		self.remove(node);
		self.left.remove(&node);
		self.css_nodes.remove(&node);
		self.css_dirty.remove(&node);
	}

	/// Notes a node linked into or unlinked from a parent: it may have
	/// entered or left an owner's subtree.
	pub(crate) fn relinked(&mut self) {
		self.unreach();
	}

	/// Drops [`Reach`]: owners or the tree changed.
	fn unreach(&mut self) {
		self.reach.get_mut().built = false;
	}
}

/// Where owners sit relative to every node they touch, so paint's
/// [`affects_subtree`] (per box) and [`capture_bounds`] (per box's ink) are
/// probes rather than ancestor walks per owner. Rebuilt on the first query
/// after owners or the tree change ([`GlyphEffects::unreach`]); a build
/// visits only owners' subtrees and ancestor chains.
#[derive(Default)]
struct Reach {
	/// Whether the rest still describes the owners and the tree.
	built: bool,
	/// Every node at, inside or above an owner, and enabled owners' anchors;
	/// absent nodes are untouched by effects.
	marks: FxHashMap<NodeId, Mark>,
	/// `(node, owner)` for each inclusive ancestor `node` of each owner.
	above: FxHashSet<(NodeId, NodeId)>,
	/// Retained traversal scratch: a node and its nearest owner.
	stack: Vec<(NodeId, NodeId)>,
}

#[derive(Clone, Copy, Default)]
struct Mark {
	/// The nearest inclusive ancestor owning an entry, enabled or not.
	inner:    Option<NodeId>,
	/// At, inside or above an enabled owner, or anchoring one: culling it
	/// would drop the owner's displaced ink.
	affected: bool,
}

impl Reach {
	fn build(&mut self, doc: &Document) {
		let entries = &doc.glyph_effects.entries;
		self.marks.clear();
		self.above.clear();
		for (&target, entry) in entries {
			let enabled = entry.enabled();
			if enabled {
				self
					.marks
					.entry(entry.snapshot.anchor)
					.or_default()
					.affected = true;
			}
			if !doc.contains(target) {
				continue;
			}
			for id in doc.inclusive_ancestors(target) {
				self.above.insert((id, target));
				self.marks.entry(id).or_default().affected |= enabled;
			}
			self.stack.push((target, target));
			while let Some((node, owner)) = self.stack.pop() {
				let mark = self.marks.entry(node).or_default();
				mark.inner = Some(owner);
				mark.affected |= enabled;
				for &child in doc.children(node) {
					let nearest = if entries.contains_key(&child) {
						child
					} else {
						owner
					};
					self.stack.push((child, nearest));
				}
			}
		}
		self.built = true;
	}
}

/// The current [`Reach`], rebuilt first when stale; `None` without owners.
fn reach(doc: &Document) -> Option<Ref<'_, Reach>> {
	let state = &doc.glyph_effects;
	if state.entries.is_empty() {
		return None;
	}
	if !state.reach.borrow().built {
		state.reach.borrow_mut().build(doc);
	}
	Some(state.reach.borrow())
}

/// A text span's glyph-effect owner as last resolved, retained with its
/// paragraph's paint ([`crate::paint::text`]) so painting the span's runs
/// does not walk its ancestors every build: it stays valid while the span,
/// [`GlyphEffects::owners`] and its owner's entry do.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct OwnerSlot {
	/// The span and owner generation `owner` was resolved for.
	key:   Option<(NodeId, u64)>,
	/// The span's nearest inclusive ancestor with an entry ([`owner_of`]).
	owner: Option<NodeId>,
}

impl OwnerSlot {
	/// The entry applying to `span`'s glyphs, resolving it again only when
	/// the span or the owners changed or the owner lost its entry since the
	/// last call.
	fn get<'a>(&mut self, doc: &'a Document, span: NodeId) -> Option<&'a Entry> {
		let state = &doc.glyph_effects;
		if state.entries.is_empty() {
			return None;
		}
		let key = Some((span, state.owners));
		if self.key == key
			&& let Some(entry) = state.entries.get(&self.owner?)
		{
			return Some(entry);
		}
		*self = Self { key, owner: owner_of(doc, span) };
		state.entries.get(&self.owner?)
	}
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct CssMotion {
	owner:     NodeId,
	mode:      TextEffect,
	/// None uses the automatic text-duration clock; Some uses CSS progress.
	progress:  Option<f32>,
	stagger:   f32,
	from:      gfx::GlyphEffect,
	duration:  f64,
	/// [`text_layout`] of the entry's target when its snapshot was captured.
	layout:    u64,
	direction: f32,
}

struct Entry {
	snapshot: Snapshot,
	values:   Vec<gfx::GlyphEffect>,
	motion:   Option<Motion>,
}

struct Motion {
	start:    f64,
	duration: f64,
	stagger:  f64,
	last:     f64,
	kind:     MotionKind,
	ghosts:   RefCell<GhostScratch>,
	css:      Option<CssMotion>,
}

enum MotionKind {
	Reveal(gfx::GlyphEffect),
	Morph {
		old:     Snapshot,
		/// New cluster -> old cluster. Matching sources retain their geometry.
		matched: Vec<Option<usize>>,
		/// Matched old clusters are drawn only through the new run.
		used:    Vec<bool>,
		offset:  [f32; 2],
		scale:   [f32; 2],
		blur:    f32,
	},
}

#[derive(Default)]
struct GhostScratch {
	glyphs:  Vec<gfx::GlyphInstance>,
	effects: Vec<gfx::GlyphEffect>,
	paints:  Vec<ShiftedPaint>,
}

struct ShiftedPaint {
	source: Rc<gfx::Paint>,
	at:     [f32; 2],
	paint:  gfx::Paint,
}

fn emit_ghosts(
	scene: &mut gfx::Scene,
	glyphs: &[gfx::GlyphInstance],
	effects: &[gfx::GlyphEffect],
	source: &Rc<gfx::Paint>,
	at: [f32; 2],
	paints: &mut Vec<ShiftedPaint>,
) {
	if matches!(source.as_ref(), gfx::Paint::Solid(_)) {
		scene.glyphs_effects(glyphs, effects, source);
		return;
	}
	let index = paints
		.iter()
		.position(|paint| Rc::ptr_eq(&paint.source, source))
		.unwrap_or_else(|| {
			paints.push(ShiftedPaint {
				source: Rc::clone(source),
				at:     [0.0; 2],
				paint:  source.as_ref().clone(),
			});
			paints.len() - 1
		});
	let cached = &mut paints[index];
	let delta = [at[0] - cached.at[0], at[1] - cached.at[1]];
	if delta != [0.0; 2] {
		let shift = |point: &mut [f32; 2]| {
			point[0] += delta[0];
			point[1] += delta[1];
		};
		match &mut cached.paint {
			gfx::Paint::Solid(_) => {},
			gfx::Paint::Linear(gradient) => {
				shift(&mut gradient.start);
				shift(&mut gradient.end);
			},
			gfx::Paint::Radial(gradient) => shift(&mut gradient.center),
			gfx::Paint::ColorField(field) => {
				for anchor in std::sync::Arc::make_mut(&mut field.anchors) {
					shift(&mut anchor.position);
				}
			},
			gfx::Paint::Mesh(mesh) => {
				for vertex in std::sync::Arc::make_mut(&mut mesh.vertices) {
					shift(&mut vertex.position);
				}
			},
			gfx::Paint::Perimeter(perimeter) => {
				perimeter.rect = perimeter.rect.translate(delta[0], delta[1]);
			},
			gfx::Paint::SvgGradient(gradient) => {
				std::sync::Arc::make_mut(gradient).translate(delta[0], delta[1]);
			},
		}
		cached.at = at;
	}
	scene.glyphs_effects(glyphs, effects, &cached.paint);
}

const fn millis(value: f64) -> f64 {
	if value.is_finite() {
		value.max(0.0)
	} else {
		0.0
	}
}

fn unit(now: f64, start: f64, duration: f64, delay: f64) -> f32 {
	if duration == 0.0 {
		return if now >= start + delay { 1.0 } else { 0.0 };
	}
	let x = ((now - start - delay) / duration).clamp(0.0, 1.0) as f32;
	// Smooth endpoints; a deterministic closed form makes seeking exact.
	x * x * (3.0 - 2.0 * x)
}

fn lerp(from: gfx::GlyphEffect, to: gfx::GlyphEffect, t: f32) -> gfx::GlyphEffect {
	let mix = |a: f32, b: f32| a + (b - a) * t;
	gfx::GlyphEffect {
		offset:  [mix(from.offset[0], to.offset[0]), mix(from.offset[1], to.offset[1])],
		scale:   [mix(from.scale[0], to.scale[0]), mix(from.scale[1], to.scale[1])],
		opacity: mix(from.opacity, to.opacity),
		blur:    mix(from.blur, to.blur),
	}
}

fn exit_effect(
	mut effect: gfx::GlyphEffect,
	offset: [f32; 2],
	scale: [f32; 2],
	blur: f32,
	t: f32,
) -> gfx::GlyphEffect {
	effect.offset[0] -= offset[0] * t;
	effect.offset[1] -= offset[1] * t;
	effect.scale[0] += (scale[0] - effect.scale[0]) * t;
	effect.scale[1] += (scale[1] - effect.scale[1]) * t;
	effect.opacity *= 1.0 - t;
	effect.blur += blur * t;
	effect
}

impl Motion {
	fn count(&self, snapshot: &Snapshot) -> usize {
		match &self.kind {
			MotionKind::Reveal(_) => snapshot.clusters.len(),
			MotionKind::Morph { old, .. } => snapshot.clusters.len().max(old.clusters.len()),
		}
	}

	fn end(&self, snapshot: &Snapshot) -> f64 {
		if self.css.is_some() {
			self.duration
		} else {
			self.duration + self.stagger * self.count(snapshot).saturating_sub(1) as f64
		}
	}

	fn progress(&self, snapshot: &Snapshot, cluster: usize, now: f64) -> f32 {
		let Some(css) = self.css else {
			return unit(now, self.start, self.duration, self.stagger * cluster as f64);
		};
		let progress = css.progress.unwrap_or_else(|| {
			if self.duration <= 0.0 {
				1.0
			} else {
				((now - self.start) / self.duration).clamp(0.0, 1.0) as f32
			}
		});
		let gaps = self.count(snapshot).saturating_sub(1) as f32;
		// All clusters finish at progress=1, even for long strings. Excess
		// stagger is compressed to leave a nonzero per-cluster reveal window.
		let stagger = css.stagger.min(if gaps == 0.0 { 0.0 } else { 0.95 / gaps });
		let t = ((progress - stagger * cluster as f32) / (1.0 - stagger * gaps)).clamp(0.0, 1.0);
		if css.progress.is_some() {
			t
		} else {
			t * t * (3.0 - 2.0 * t)
		}
	}
}

impl Entry {
	fn timed(&self) -> bool {
		self
			.motion
			.as_ref()
			.is_some_and(|motion| motion.css.is_none_or(|css| css.progress.is_none()))
	}

	fn enabled(&self) -> bool {
		!self
			.motion
			.as_ref()
			.and_then(|motion| motion.css)
			.is_some_and(|css| css.mode == TextEffect::Reveal && css.progress == Some(1.0))
	}

	fn sample(&self, cluster: usize, glyph: usize, now: f64, at: [f32; 2]) -> gfx::GlyphEffect {
		let Some(motion) = &self.motion else {
			return self.values.get(cluster).copied().unwrap_or_default();
		};
		let t = motion.progress(&self.snapshot, cluster, now);
		match &motion.kind {
			MotionKind::Reveal(from) => lerp(*from, gfx::GlyphEffect::default(), t),
			MotionKind::Morph { old, matched, offset, scale, blur, .. } => {
				if let Some(previous) = matched
					.get(cluster)
					.copied()
					.flatten()
					.and_then(|i| old.clusters[i].glyphs.get(glyph))
				{
					let mut from = previous.effect;
					from.offset[0] += previous.at[0] - at[0];
					from.offset[1] += previous.at[1] - at[1];
					lerp(from, gfx::GlyphEffect::default(), t)
				} else {
					lerp(
						gfx::GlyphEffect {
							offset:  *offset,
							scale:   *scale,
							opacity: 0.0,
							blur:    *blur,
						},
						gfx::GlyphEffect::default(),
						t,
					)
				}
			},
		}
	}
}

impl Document {
	/// Whether this node owns a running glyph reveal, morph or numeric roll.
	/// Static attributes and inherited effects do not count as active motion.
	pub fn glyph_effects_active(&self, node: NodeId) -> bool {
		self.glyph_effects.entries.get(&node).is_some_and(|entry| {
			entry.timed()
				|| entry
					.motion
					.as_ref()
					.and_then(|motion| motion.css)
					.is_some_and(|css| {
						css.progress.is_some_and(|progress| progress < 1.0)
							&& self.anim.running().contains(&css.owner)
					})
		})
	}

	/// Shaped glyph slots for `node`'s text descendants, after flushing layout.
	/// This is an inspection API; it allocates only when explicitly requested.
	pub fn glyph_info(&mut self, node: NodeId) -> Vec<GlyphInfo> {
		if !self.contains(node) {
			return Vec::new();
		}
		self.flush();
		let snapshot = crate::paint::text::capture_glyphs(self, node);
		let mut out = Vec::with_capacity(snapshot.len);
		for (cluster, item) in snapshot.clusters.iter().enumerate() {
			for glyph in &item.glyphs {
				out.push(GlyphInfo {
					node: item.node,
					source: item.source.clone(),
					cluster,
					position: glyph.at,
				});
			}
		}
		out
	}

	/// The box around the pixels `node`'s text draws, in the effect anchor's
	/// local px ([`Self::glyph_info`]'s space; window px under a `zoom`, as
	/// [`Self::box_size`] is): where its glyphs put ink,
	/// color glyphs' transparent margins left out ([`text::FontSystem::ink`]).
	/// `None` without ink. Lays out first; each glyph is measured once.
	pub fn glyph_ink(&mut self, node: NodeId) -> Option<gfx::Rect> {
		if !self.contains(node) {
			return None;
		}
		self.flush();
		let snapshot = crate::paint::text::capture_glyphs(self, node);
		let mut ink: Option<gfx::Rect> = None;
		for glyph in snapshot.clusters.iter().flat_map(|c| &c.glyphs) {
			let Some([x, y, w, h]) = self.fonts.ink(glyph.font, glyph.glyph.glyph) else {
				continue;
			};
			let s = glyph.size;
			let r = gfx::Rect::new(glyph.at[0] + x * s, glyph.at[1] + y * s, w * s, h * s);
			ink = Some(ink.map_or(r, |i| i.union(&r)));
		}
		ink
	}

	/// Sets retained glyph effects in [`Self::glyph_info`] order, canceling a
	/// running glyph motion. Missing entries are identity; excess entries are
	/// ignored. Every glyph in one shaping cluster uses its first slot's effect.
	/// An element applies this to descendant text; nearer owners override it.
	pub fn set_glyph_effects(&mut self, node: NodeId, effects: &[gfx::GlyphEffect]) {
		if !self.contains(node) {
			return;
		}
		if effects.is_empty() {
			self.clear_glyph_effects(node);
			return;
		}
		self.flush();
		let snapshot = crate::paint::text::capture_glyphs(self, node);
		let values = snapshot
			.clusters
			.iter()
			.map(|c| effects.get(c.first).copied().unwrap_or_default())
			.collect();
		self
			.glyph_effects
			.insert(node, Entry { snapshot, values, motion: None });
		invalidate(self, node);
	}

	/// Removes this owner's programmatic effects and retained exit glyphs.
	/// Ancestor effects and authored CSS become visible again; the node's text
	/// and layout are not changed. Remove the CSS effect class to cancel an
	/// authored reveal instead of overriding it with this API.
	pub fn clear_glyph_effects(&mut self, node: NodeId) {
		if self.glyph_effects.entries.contains_key(&node) {
			self.glyph_effects.remove(node);
			if self.glyph_effects.css_nodes.contains(&node) {
				self.glyph_effects.css_dirty.insert(node);
			}
			invalidate(self, node);
		}
	}

	/// Resolves each shaping cluster from `options.from` in visual order.
	/// Calling again restarts the reveal. Reduced motion shows the final text.
	pub fn reveal_glyphs(&mut self, node: NodeId, options: GlyphReveal) {
		if !self.contains(node) {
			return;
		}
		self.clear_glyph_effects(node);
		if self.reduced_motion {
			return;
		}
		self.flush();
		let snapshot = crate::paint::text::capture_glyphs(self, node);
		self.start_glyph_motion(
			node,
			snapshot,
			options.duration_ms,
			options.stagger_ms,
			MotionKind::Reveal(options.from),
		);
	}

	/// Replaces text immediately for layout and accessibility, while shared
	/// shaping clusters move from their old positions and inserted/removed
	/// clusters enter/exit with alpha and blur. Old fonts, paints and glyphs
	/// are retained until completion, including replacement with empty text.
	/// Like `set_text`, this replaces children of an element, not just its
	/// label.
	pub fn morph_text(&mut self, node: NodeId, text: &str, options: GlyphTransition) {
		self.change_glyph_text(node, text, options, None);
	}

	/// Commits an integer and rolls only changed decimal places. Equal digits
	/// match from the right, so `99 → 100` cannot reuse the wrong place. Rising
	/// values roll up and falling values roll down; signs enter/exit normally.
	/// Use tabular numerals in CSS to keep unchanged columns horizontally still.
	pub fn roll_number(&mut self, node: NodeId, value: i64, options: GlyphTransition) {
		let previous = self.text_content(node).parse::<i64>().ok();
		let direction = if previous.is_some_and(|old| value < old) {
			-1.0
		} else {
			1.0
		};
		let mut buf = std::fmt::NumBuffer::new();
		self.change_glyph_text(node, value.format_into(&mut buf), options, Some(direction));
	}

	fn change_glyph_text(
		&mut self,
		node: NodeId,
		value: &str,
		options: GlyphTransition,
		numeric: Option<f32>,
	) {
		if !self.contains(node) || self.text_content(node) == value {
			return;
		}
		self.flush();
		let mut old = crate::paint::text::capture_glyphs(self, node);
		let old_origin = painted_origin(self, old.anchor);
		// Retarget from the presentation, not the previous destination.
		for cluster in &mut old.clusters {
			for (index, glyph) in cluster.glyphs.iter_mut().enumerate() {
				if let Some(entry) = owner(self, cluster.node)
					&& let Some(&ci) = entry
						.snapshot
						.lookup
						.get(&(cluster.node, cluster.source.start as u32))
				{
					let delta = relative_origin(self, old.anchor, entry.snapshot.anchor);
					glyph.effect = entry
						.sample(ci, index, self.now, [glyph.at[0] + delta[0], glyph.at[1] + delta[1]]);
				}
			}
		}
		let live_clusters = old.clusters.len();
		// A retarget also keeps currently visible removed glyphs. They have
		// no live DOM source, so capture their current presentation explicitly.
		if let Some(entry) = self.glyph_effects.entries.get(&node)
			&& let Some(motion) = &entry.motion
			&& let MotionKind::Morph { old: previous, used, offset, scale, blur, .. } = &motion.kind
		{
			for (ci, cluster) in previous.clusters.iter().enumerate() {
				if used[ci] {
					continue;
				}
				let t = motion.progress(&entry.snapshot, ci, self.now);
				if t >= 1.0 {
					continue;
				}
				let mut retained = cluster.clone();
				retained.first = old.len;
				for glyph in &mut retained.glyphs {
					glyph.effect = exit_effect(glyph.effect, *offset, *scale, *blur, t);
				}
				old.len += retained.glyphs.len();
				old.clusters.push(retained);
			}
		}
		self.clear_glyph_effects(node);
		self.commit_text(node, value);
		if self.reduced_motion {
			return;
		}
		self.flush();
		let snapshot = crate::paint::text::capture_glyphs(self, node);
		let new_origin = painted_origin(self, snapshot.anchor);
		// A centered/right-aligned label may move its own box when its text
		// changes width. Keep the old presentation in the new anchor's space.
		for glyph in old
			.clusters
			.iter_mut()
			.flat_map(|cluster| &mut cluster.glyphs)
		{
			glyph.at[0] += old_origin[0] - new_origin[0];
			glyph.at[1] += old_origin[1] - new_origin[1];
			glyph.paint_offset[0] += old_origin[0] - new_origin[0];
			glyph.paint_offset[1] += old_origin[1] - new_origin[1];
		}
		let previous = if numeric.is_some() {
			&old.clusters[..live_clusters]
		} else {
			&old.clusters
		};
		let (matched, mut used) = match_clusters(previous, &snapshot.clusters, numeric.is_some());
		used.resize(old.clusters.len(), false);
		let mut offset = options.offset;
		if let Some(direction) = numeric {
			let em = snapshot
				.clusters
				.iter()
				.flat_map(|c| &c.glyphs)
				.next()
				.map_or(16.0, |g| g.size);
			offset = [
				offset[0],
				direction
					* if offset[1] == 0.0 {
						em
					} else {
						offset[1].abs()
					},
			];
		}
		self.start_glyph_motion(
			node,
			snapshot,
			options.duration_ms,
			options.stagger_ms,
			MotionKind::Morph { old, matched, used, offset, scale: [1.0; 2], blur: options.blur },
		);
	}

	fn start_glyph_motion(
		&mut self,
		node: NodeId,
		snapshot: Snapshot,
		duration: f64,
		stagger: f64,
		kind: MotionKind,
	) {
		let motion = Motion {
			start: self.now,
			duration: millis(duration),
			stagger: millis(stagger),
			last: self.now,
			kind,
			ghosts: RefCell::default(),
			css: None,
		};
		if motion.count(&snapshot) == 0 || motion.end(&snapshot) == 0.0 {
			return;
		}
		self
			.glyph_effects
			.insert(node, Entry { snapshot, values: Vec::new(), motion: Some(motion) });
		invalidate(self, node);
	}
}

/// Registers CSS owners without scanning the document or allocating on the
/// default path. Called once per changed computed style.
pub(crate) fn style_changed(state: &mut GlyphEffects, node: NodeId, style: &ComputedStyle) {
	if css_mode(style) != TextEffect::None || state.css_nodes.contains(&node) {
		state.css_nodes.insert(node);
		state.css_dirty.insert(node);
	}
}

pub(crate) const fn layout_changed(state: &mut GlyphEffects) {
	state.layout_epoch = state.layout_epoch.wrapping_add(1);
}

fn css_mode(style: &ComputedStyle) -> TextEffect {
	match style.get(Property::StencilTextEffect) {
		Value::TextEffect(mode) => *mode,
		_ => TextEffect::None,
	}
}

fn css_owner(doc: &Document, node: NodeId) -> Option<NodeId> {
	doc.inclusive_ancestors(node).find(|&id| {
		!doc.node(id).is_text() && css_mode(&doc.node(id).style.computed) != TextEffect::None
	})
}

/// The CSS motion `owner` configures for the entry of `target` (an inclusive
/// descendant of `owner`).
fn css_config(
	doc: &Document,
	target: NodeId,
	owner: NodeId,
	previous: Option<CssMotion>,
) -> CssMotion {
	let n = doc.node(owner);
	let style = &n.style.computed;
	let mode = css_mode(style);
	let progress = style
		.number(Property::StencilProgress)
		.unwrap_or(1.0)
		.clamp(0.0, 1.0);
	let controlled = mode == TextEffect::Reveal
		|| progress != 1.0
		|| n.anim.animates(Property::StencilProgress)
		|| previous.is_some_and(|css| css.progress.is_some());
	let offset = match style.get(Property::StencilTextOffset) {
		Value::LengthPair(lengths) => [
			lengths[0].resolve(&style.length_context(n.layout.width)),
			lengths[1].resolve(&style.length_context(n.layout.height)),
		],
		_ => [0.0; 2],
	};
	let scale = match style.get(Property::StencilTextScale) {
		Value::NumberPair(values) => *values,
		_ => [1.0; 2],
	};
	let duration = match style.get(Property::StencilTextDuration) {
		Value::Time(seconds) => f64::from(*seconds) * 1000.0,
		_ => 300.0,
	};
	CssMotion {
		owner,
		mode,
		progress: controlled.then_some(progress),
		stagger: style
			.number(Property::StencilTextStagger)
			.unwrap_or(0.0)
			.max(0.0),
		from: gfx::GlyphEffect {
			offset,
			scale,
			opacity: 0.0,
			blur: style.px(Property::StencilTextBlur, n.layout.width).max(0.0),
		},
		duration,
		layout: text_layout(doc, target),
		direction: previous.map_or(1.0, |css| css.direction),
	}
}

/// Fingerprint of what [`crate::paint::text::capture_glyphs`] reads from
/// layout for `target`: its capture anchor, and each holder's box and
/// paragraph relative to that anchor. Where the anchor sits is left out, so
/// moving an ancestor (scrolling) keeps a capture valid and only an owner's
/// own text layout changing re-captures.
fn text_layout(doc: &Document, target: NodeId) -> u64 {
	let mut h = FxHasher::default();
	let first = layout::inline_layout(doc, target).map(|(holder, _)| holder);
	let anchor = if doc.node(target).layout.has_box {
		target
	} else {
		first.unwrap_or_else(|| {
			doc.inclusive_ancestors(target)
				.find(|&id| doc.node(id).layout.has_box)
				.unwrap_or(target)
		})
	};
	anchor.hash(&mut h);
	if let Some(holder) = first {
		// An enclosing paragraph holds siblings too; only `target`'s runs count.
		hash_holder(doc, &mut h, holder, anchor, (holder != target).then_some(target));
	}
	hash_holders(doc, &mut h, target, anchor, first);
	h.finish()
}

/// Hashes every inline layout holder in `node`'s subtree but `skip`, in
/// [`crate::paint::text::capture_glyphs`] order.
fn hash_holders(
	doc: &Document,
	h: &mut FxHasher,
	node: NodeId,
	anchor: NodeId,
	skip: Option<NodeId>,
) {
	let n = doc.node(node);
	if (n.layout.inline.is_some() || !n.layout.anonymous.is_empty()) && skip != Some(node) {
		hash_holder(doc, h, node, anchor, None);
	}
	for &child in &n.children {
		hash_holders(doc, h, child, anchor, skip);
	}
}

/// Hashes `holder`'s box relative to `anchor` and its paragraphs' runs,
/// keeping only runs inside `within` when given.
fn hash_holder(
	doc: &Document,
	h: &mut FxHasher,
	holder: NodeId,
	anchor: NodeId,
	within: Option<NodeId>,
) {
	let l = &doc.node(holder).layout;
	holder.hash(h);
	let relative = relative_origin(doc, holder, anchor);
	for value in relative
		.into_iter()
		.chain([l.width, l.height])
		.chain(l.border)
		.chain(l.padding)
	{
		h.write_u32(value.to_bits());
	}
	for inline in l.inline.iter().chain(&l.anonymous) {
		h.write_u32(inline.origin[0].to_bits());
		h.write_u32(inline.origin[1].to_bits());
		for line in &inline.paragraph.lines {
			for value in [line.y, line.height, line.baseline, line.width] {
				h.write_u32(value.to_bits());
			}
			for run in &line.runs {
				let Some(&span) = inline.spans.get(run.span as usize) else {
					continue;
				};
				if within.is_some_and(|target| !doc.inclusive_ancestors(span).any(|id| id == target)) {
					continue;
				}
				span.hash(h);
				h.write_u32(run.font);
				for value in [run.size, run.x, run.width] {
					h.write_u32(value.to_bits());
				}
				h.write_usize(run.text_range.start);
				h.write_usize(run.text_range.end);
				for glyph in &run.glyphs {
					h.write_u16(glyph.glyph);
					h.write_u32(glyph.x.to_bits());
					h.write_u32(glyph.y.to_bits());
					h.write_u32(glyph.cluster);
				}
			}
		}
	}
}

fn apply_css(entry: &mut Entry, css: CssMotion) {
	let Some(motion) = &mut entry.motion else {
		return;
	};
	motion.duration = css.duration;
	motion.css = Some(css);
	match &mut motion.kind {
		MotionKind::Reveal(from) => *from = css.from,
		MotionKind::Morph { offset, scale, blur, .. } => {
			*offset = css.from.offset;
			if css.mode == TextEffect::Numeric {
				let em = entry
					.snapshot
					.clusters
					.iter()
					.flat_map(|c| &c.glyphs)
					.next()
					.map_or(16.0, |glyph| glyph.size);
				offset[1] = css.direction
					* if offset[1] == 0.0 {
						em
					} else {
						offset[1].abs()
					};
			}
			*scale = css.from.scale;
			*blur = css.from.blur;
		},
	}
}

/// Intercepts ordinary DOM text updates only for CSS-selected morph/numeric
/// owners. Class changes resolve before capture, without flushing plain docs.
pub(crate) fn css_set_text(doc: &mut Document, node: NodeId, value: &str) -> bool {
	if !doc.contains(node) {
		return false;
	}
	if !doc.styles.uses_glyph_effects() {
		return false;
	}
	// Initial DOM construction has no old presentation. Keep batched mounting
	// batched instead of restyling the tree for every newly-created label.
	let has_layout = doc.node(node).layout.inline.is_some()
		|| !doc.node(node).layout.anonymous.is_empty()
		|| layout::inline_layout(doc, node).is_some()
		|| doc.glyph_effects.css_nodes.contains(&node);
	if !has_layout {
		return false;
	}
	if doc.styles.dirty && crate::style::may_restyle(doc, node) {
		doc.resolve_styles(node);
	}
	let Some(owner) = css_owner(doc, node) else {
		return false;
	};
	let mut config = css_config(doc, node, owner, None);
	if !matches!(config.mode, TextEffect::Morph | TextEffect::Numeric) {
		return false;
	}
	let previous = doc.text_content(node);
	if previous == value {
		return true;
	}
	let numeric = (config.mode == TextEffect::Numeric).then(|| {
		match (previous.trim().parse::<f64>(), value.trim().parse::<f64>()) {
			(Ok(old), Ok(new)) if new < old => -1.0,
			_ => 1.0,
		}
	});
	config.direction = numeric.unwrap_or(1.0);
	doc.change_glyph_text(
		node,
		value,
		GlyphTransition {
			// Explicit CSS progress remains scrubbable even with a zero automatic
			// duration. The construction clock is replaced below before paint.
			duration_ms: if config.progress.is_some() {
				config.duration.max(f64::EPSILON)
			} else {
				config.duration
			},
			stagger_ms:  0.0,
			offset:      config.from.offset,
			blur:        config.from.blur,
		},
		numeric,
	);
	config = css_config(doc, node, owner, Some(config));
	if let Some(entry) = doc.glyph_effects.entries.get_mut(&node) {
		let timed = entry.timed();
		apply_css(entry, config);
		if timed && !entry.timed() {
			doc.glyph_effects.active -= 1;
		}
	}
	true
}

/// Publishes CSS-driven glyph state after layout. Only registered owners and
/// retained effect entries are visited; static/default documents do no work.
pub(crate) fn css_tick(doc: &mut Document) {
	let layout_changed = doc.glyph_effects.css_layout != doc.glyph_effects.layout_epoch;
	let preference_changed = doc.glyph_effects.css_reduced != doc.reduced_motion;
	if doc.glyph_effects.css_dirty.is_empty() && !layout_changed && !preference_changed {
		return;
	}
	doc.glyph_effects.css_layout = doc.glyph_effects.layout_epoch;
	doc.glyph_effects.css_reduced = doc.reduced_motion;
	if doc.glyph_effects.css_nodes.is_empty() {
		return;
	}
	let mut pending = std::mem::take(&mut doc.glyph_effects.css_dirty);
	let mut nodes = std::mem::take(&mut doc.glyph_effects.css_nodes);
	let mut entries = std::mem::take(&mut doc.glyph_effects.entries);
	let mut dirty = std::mem::take(&mut doc.glyph_effects.dirty);
	// Owners are only added below, then only dropped (which slots notice).
	let held = entries.len();
	nodes.retain(|&node| {
		if !doc.contains(node) {
			return false;
		}
		let mode = css_mode(&doc.node(node).style.computed);
		if mode == TextEffect::Reveal
			&& !doc.reduced_motion
			&& !entries.contains_key(&node)
			&& (pending.contains(&node) || layout_changed || preference_changed)
		{
			let config = css_config(doc, node, node, None);
			let snapshot = crate::paint::text::capture_glyphs(doc, node);
			entries.insert(node, Entry {
				snapshot,
				values: Vec::new(),
				motion: Some(Motion {
					start:    doc.now,
					duration: config.duration,
					stagger:  0.0,
					last:     doc.now,
					kind:     MotionKind::Reveal(config.from),
					ghosts:   RefCell::default(),
					css:      Some(config),
				}),
			});
			dirty.push(node);
		}
		mode != TextEffect::None
	});
	if entries.len() != held {
		doc.glyph_effects.reowned();
	}
	entries.retain(|&target, entry| {
		let Some(previous) = entry.motion.as_ref().and_then(|motion| motion.css) else {
			return true;
		};
		if !doc.contains(target) || !doc.contains(previous.owner) {
			return false;
		}
		if !pending.contains(&previous.owner) && !layout_changed && !preference_changed {
			return true;
		}
		let config = css_config(doc, target, previous.owner, Some(previous));
		if doc.reduced_motion || config.mode != previous.mode {
			dirty.push(target);
			return false;
		}
		if config.layout != previous.layout {
			entry.snapshot = crate::paint::text::capture_glyphs(doc, target);
			if let Some(Motion { kind: MotionKind::Morph { old, matched, used, .. }, .. }) =
				&mut entry.motion
			{
				(*matched, *used) = match_clusters(
					&old.clusters,
					&entry.snapshot.clusters,
					config.mode == TextEffect::Numeric,
				);
			}
		}
		if config != previous {
			apply_css(entry, config);
			dirty.push(target);
		}
		if config.mode != TextEffect::Reveal && config.progress == Some(1.0) {
			dirty.push(target);
			return false;
		}
		true
	});
	doc.glyph_effects.active = entries.values().filter(|entry| entry.timed()).count();
	doc.glyph_effects.entries = entries;
	// Owners may have been added, dropped, re-anchored or re-enabled.
	doc.glyph_effects.unreach();
	doc.glyph_effects.css_nodes = nodes;
	for &node in &dirty {
		invalidate(doc, node);
	}
	dirty.clear();
	pending.clear();
	doc.glyph_effects.dirty = dirty;
	doc.glyph_effects.css_dirty = pending;
}

fn match_clusters(
	old: &[Cluster],
	new: &[Cluster],
	numeric: bool,
) -> (Vec<Option<usize>>, Vec<bool>) {
	let mut matched = vec![None; new.len()];
	let mut used = vec![false; old.len()];
	if numeric {
		for ((ni, n), (oi, o)) in new
			.iter()
			.enumerate()
			.rev()
			.zip(old.iter().enumerate().rev())
		{
			if n.text == o.text && compatible(o, n) {
				matched[ni] = Some(oi);
				used[oi] = true;
			}
		}
	} else {
		let mut candidates: FxHashMap<&str, VecDeque<usize>> = FxHashMap::default();
		for (i, cluster) in old.iter().enumerate() {
			if !cluster.text.is_empty() {
				candidates.entry(&cluster.text).or_default().push_back(i);
			}
		}
		for (i, cluster) in new.iter().enumerate() {
			if let Some(list) = candidates.get_mut(cluster.text.as_str())
				&& let Some(position) = list
					.iter()
					.position(|&old_index| compatible(&old[old_index], cluster))
				&& let Some(previous) = list.remove(position)
			{
				matched[i] = Some(previous);
				used[previous] = true;
			}
		}
	}
	(matched, used)
}

fn compatible(old: &Cluster, new: &Cluster) -> bool {
	old.glyphs.len() == new.glyphs.len()
		&& old
			.glyphs
			.iter()
			.zip(&new.glyphs)
			.all(|(a, b)| a.font == b.font && a.glyph.glyph == b.glyph.glyph && a.size == b.size)
}

fn invalidate(doc: &mut Document, node: NodeId) {
	// A parent effect changes glyphs in independent child paint caches too.
	if !doc.contains(node) {
		return;
	}
	doc.mark_repaint(node);
	for index in 0..doc.children(node).len() {
		let child = doc.children(node)[index];
		invalidate(doc, child);
	}
}

pub(crate) fn tick(doc: &mut Document) {
	if !doc.glyph_effects.active() {
		return;
	}
	let mut dirty = std::mem::take(&mut doc.glyph_effects.dirty);
	let now = doc.now;
	let reduced = doc.reduced_motion;
	let mut completed = 0;
	doc.glyph_effects.entries.retain(|&node, entry| {
		if !entry.timed() {
			return true;
		}
		let Some(motion) = &mut entry.motion else {
			return true;
		};
		let finished = reduced || now - motion.start >= motion.end(&entry.snapshot);
		if motion.last != now || finished {
			dirty.push(node);
			motion.last = now;
		}
		if finished {
			completed += 1;
		}
		!finished
	});
	doc.glyph_effects.active -= completed;
	if completed > 0 {
		doc.glyph_effects.unreach();
	}
	for &node in &dirty {
		invalidate(doc, node);
	}
	dirty.clear();
	doc.glyph_effects.dirty = dirty;
}

/// A normal text mutation invalidates the captured shaped-slot mappings.
pub(crate) fn text_changed(doc: &mut Document, node: NodeId) {
	if doc.glyph_effects.entries.is_empty() {
		return;
	}
	let mut at = Some(node);
	while let Some(id) = at {
		at = doc.parent(id);
		if doc.glyph_effects.entries.contains_key(&id) {
			doc.glyph_effects.remove(id);
			invalidate(doc, id);
		}
	}
}

pub(crate) fn seek(doc: &mut Document, ms: f64) {
	for entry in doc.glyph_effects.entries.values_mut() {
		if let Some(motion) = &mut entry.motion {
			motion.start = doc.now - millis(ms);
			motion.last = f64::NAN;
		}
	}
	tick(doc);
}

/// The nearest inclusive ancestor of `span` with an entry: its entry alone
/// applies to the span's glyphs, enabled or not.
fn owner_of(doc: &Document, span: NodeId) -> Option<NodeId> {
	let entries = &doc.glyph_effects.entries;
	if entries.is_empty() {
		return None;
	}
	doc.inclusive_ancestors(span)
		.find(|node| entries.contains_key(node))
}

fn owner(doc: &Document, span: NodeId) -> Option<&Entry> {
	doc.glyph_effects.entries.get(&owner_of(doc, span)?)
}

/// Whether an IFC's paint entry must run even when it no longer has text.
pub(crate) fn has_effects(doc: &Document, node: NodeId) -> bool {
	doc.glyph_effects
		.entries
		.values()
		.any(|entry| entry.enabled() && entry.snapshot.anchor == node)
}

/// Culling must not discard ink transformed outside ordinary text bounds:
/// whether `node` is inside, above or anchors an enabled owner.
pub(crate) fn affects_subtree(doc: &Document, node: NodeId) -> bool {
	reach(doc).is_some_and(|cached| cached.marks.get(&node).is_some_and(|mark| mark.affected))
}

/// Finite conservative capture ink in `node`'s local coordinates. Ordinary
/// text bounds alone miss moved/blurred glyphs and old runs after replacement.
pub(crate) fn capture_bounds(doc: &Document, node: NodeId, base: gfx::Rect) -> gfx::Rect {
	let Some(cached) = reach(doc) else {
		return base;
	};
	let Some(mark) = cached.marks.get(&node) else {
		return base;
	};
	// Owners at or above `node`, nearest first.
	let mut over: SmallVec<[NodeId; 4]> = SmallVec::new();
	let mut at = mark.inner;
	while let Some(owner) = at {
		over.push(owner);
		at = doc
			.parent(owner)
			.and_then(|parent| cached.marks.get(&parent)?.inner);
	}
	let mut bounds = base;
	let mut margin = 0.0_f32;
	let finite = |value: f32| if value.is_finite() { value } else { 0.0 };
	for (&target, entry) in &doc.glyph_effects.entries {
		let inside = cached.above.contains(&(node, target));
		if !inside && !over.contains(&target) {
			continue;
		}
		for (ci, cluster) in entry.snapshot.clusters.iter().enumerate() {
			// Strictly below the owner, only its clusters under `node` count.
			if !inside
				&& !doc
					.inclusive_ancestors(cluster.node)
					.take_while(|&id| id != target)
					.any(|id| id == node)
			{
				continue;
			}
			for (gi, glyph) in cluster.glyphs.iter().enumerate() {
				let effect = entry.sample(ci, gi, doc.now, glyph.at);
				let reach = 64.0_f32.max(glyph.size * 2.0);
				let scale = finite(effect.scale[0])
					.abs()
					.max(finite(effect.scale[1]).abs());
				let travel = finite(effect.offset[0])
					.abs()
					.max(finite(effect.offset[1]).abs());
				margin = margin
					.max(travel + reach * (scale - 1.0).max(0.0) + 3.0 * finite(effect.blur).max(0.0));
			}
		}
		let Some(motion) = &entry.motion else {
			continue;
		};
		let MotionKind::Morph { old, used, offset, scale, blur, .. } = &motion.kind else {
			continue;
		};
		let relative = relative_origin(doc, entry.snapshot.anchor, node);
		for (ci, cluster) in old.clusters.iter().enumerate() {
			if used[ci] {
				continue;
			}
			let t = motion.progress(&entry.snapshot, ci, doc.now);
			if t >= 1.0 {
				continue;
			}
			for glyph in &cluster.glyphs {
				let effect = exit_effect(glyph.effect, *offset, *scale, *blur, t);
				if effect.opacity <= 0.0 {
					continue;
				}
				let scale = finite(effect.scale[0])
					.abs()
					.max(finite(effect.scale[1]).abs());
				let reach = 64.0_f32.max(glyph.size * 2.0) * scale + 3.0 * finite(effect.blur).max(0.0);
				let x = relative[0] + glyph.at[0] + finite(effect.offset[0]);
				let y = relative[1] + glyph.at[1] + finite(effect.offset[1]);
				bounds = bounds.union(&gfx::Rect::new(x - reach, y - reach, 2.0 * reach, 2.0 * reach));
			}
		}
	}
	bounds.union(&base.outset(margin))
}

/// Layout origin in document coordinates, excluding CSS transforms (the scene
/// layer applies those). Scroll is included for descendants of an anchor.
pub(crate) fn origin(doc: &Document, node: NodeId) -> [f32; 2] {
	let mut position = [0.0; 2];
	let mut at = Some(node);
	while let Some(id) = at {
		let n = doc.node(id);
		position[0] += n.layout.x;
		position[1] += n.layout.y;
		at = layout::layout_parent(doc, id);
		if let Some(parent) = at {
			let scroll = doc.node(parent).painted_scroll();
			position[0] -= scroll[0];
			position[1] -= scroll[1];
		}
	}
	position
}

fn painted_origin(doc: &Document, node: NodeId) -> [f32; 2] {
	let at = origin(doc, node);
	let scroll = doc.node(node).painted_scroll();
	[at[0] - scroll[0], at[1] - scroll[1]]
}

pub(crate) fn relative_origin(doc: &Document, holder: NodeId, anchor: NodeId) -> [f32; 2] {
	let holder_at = painted_origin(doc, holder);
	let anchor_at = painted_origin(doc, anchor);
	[holder_at[0] - anchor_at[0], holder_at[1] - anchor_at[1]]
}

/// Computes effects for a shaped run of `span`, whose owner `slot` retains,
/// retaining the caller's scratch capacity. False is the unchanged static
/// fast path.
pub(crate) fn run_effects(
	doc: &Document,
	holder: NodeId,
	span: NodeId,
	slot: &mut OwnerSlot,
	run: &text::GlyphRun,
	inline: [f32; 2],
	baseline: f32,
	out: &mut Vec<gfx::GlyphEffect>,
) -> bool {
	let Some(entry) = slot.get(doc, span).filter(|entry| entry.enabled()) else {
		return false;
	};
	let relative = relative_origin(doc, holder, entry.snapshot.anchor);
	out.clear();
	let mut last = None;
	let mut within = 0;
	let mut first = 0;
	for glyph in &run.glyphs {
		let Some(&ci) = entry.snapshot.lookup.get(&(span, glyph.cluster)) else {
			out.push(gfx::GlyphEffect::default());
			continue;
		};
		if last != Some(glyph.cluster) {
			last = Some(glyph.cluster);
			within = 0;
			// One grapheme can span fallback font runs. Find this run's
			// portion rather than restarting at the cluster's first glyph.
			first = entry.snapshot.clusters[ci]
				.glyphs
				.iter()
				.position(|saved| saved.font == run.font && saved.glyph.glyph == glyph.glyph)
				.unwrap_or(0);
		}
		let at = [relative[0] + inline[0] + glyph.x, relative[1] + inline[1] + baseline + glyph.y];
		out.push(entry.sample(ci, first + within, doc.now, at));
		within += 1;
	}
	true
}

/// Emits retained removed clusters in their anchor's normal scene transform,
/// clip and opacity context. No raster/image lifetime is needed.
pub(crate) fn paint_exits(e: &mut crate::paint::emit::Emitter<'_>, root: NodeId, at: [f32; 2]) {
	for (&target, entry) in &e.doc.glyph_effects.entries {
		if entry.snapshot.anchor != root {
			continue;
		}
		if e
			.capture_root
			.is_some_and(|capture| !e.doc.inclusive_ancestors(target).any(|id| id == capture))
		{
			continue;
		}
		let Some(motion) = &entry.motion else {
			continue;
		};
		let MotionKind::Morph { old, used, offset, scale, blur, .. } = &motion.kind else {
			continue;
		};
		let mut scratch = motion.ghosts.borrow_mut();
		let GhostScratch { glyphs, effects, paints } = &mut *scratch;
		glyphs.clear();
		effects.clear();
		let mut paint: Option<&Rc<gfx::Paint>> = None;
		let mut paint_at = at;
		let mut run_keys: Option<((u32, u32, text::GlyphMask, text::TextSnap), text::RunGlyphs)> =
			None;
		for (ci, cluster) in old.clusters.iter().enumerate() {
			if used[ci] {
				continue;
			}
			let t = motion.progress(&entry.snapshot, ci, e.now);
			if t >= 1.0 {
				continue;
			}
			for captured in &cluster.glyphs {
				let next_at = [at[0] + captured.paint_offset[0], at[1] + captured.paint_offset[1]];
				if let Some(previous) = paint
					&& (!Rc::ptr_eq(previous, &captured.paint) || paint_at != next_at)
				{
					emit_ghosts(e.scene, glyphs, effects, previous, paint_at, paints);
					glyphs.clear();
					effects.clear();
				}
				paint = Some(&captured.paint);
				paint_at = next_at;
				let parameters =
					(captured.font, captured.size.to_bits(), captured.mask, captured.text_snap);
				let keys = match run_keys {
					Some((held, keys)) if held == parameters => keys,
					_ => {
						let run = text::GlyphRun {
							font: captured.font,
							size: captured.size,
							..Default::default()
						};
						let keys = text::Paragraph::default().run_glyphs(
							e.fonts,
							&run,
							captured.mask,
							captured.text_snap,
							e.scale,
						);
						run_keys = Some((parameters, keys));
						keys
					},
				};
				let (key, x) =
					keys.key(&captured.glyph, (at[0] + captured.at[0]) * e.scale + e.offset[0]);
				glyphs.push(gfx::GlyphInstance {
					key: gfx::GlyphKey(key.0),
					x:   (x - e.offset[0]) / e.scale,
					y:   e.snap_y(at[1] + captured.at[1]),
				});
				effects.push(exit_effect(captured.effect, *offset, *scale, *blur, t));
			}
		}
		if let Some(paint) = paint {
			emit_ghosts(e.scene, glyphs, effects, paint, paint_at, paints);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::Tag;

	fn label(text: &str) -> (Document, NodeId) {
		let mut doc = Document::new();
		assert!(
			doc.add_sheet(
				"glyph.css",
				"html,body{ margin:0 \
				 }div{font-size:24px;white-space:pre;font-variant-numeric:tabular-nums}"
			)
			.is_empty()
		);
		let node = doc.create(Tag::Div);
		doc.append(doc.body(), node);
		doc.set_text(node, text);
		doc.flush();
		(doc, node)
	}

	#[test]
	fn effects_keep_unicode_clusters_whole_without_layout_nodes() {
		let source = "office e\u{301} 👩‍💻 שלום\n42";
		let (mut doc, node) = label(source);
		let slots = doc.glyph_info(node);
		assert!(!slots.is_empty());
		for slot in &slots {
			assert!(source.is_char_boundary(slot.source.start));
			assert!(source.is_char_boundary(slot.source.end));
			let cluster = &source[slot.source.clone()];
			assert!(!cluster.contains('\n'));
			if cluster.contains('\u{301}') {
				assert!(cluster.starts_with('e'), "combining mark must not animate alone");
			}
			if cluster.contains('\u{200d}') {
				assert!(cluster.contains('👩') && cluster.contains('💻'), "ZWJ emoji stays whole");
			}
		}
		let nodes = doc.nodes.len();
		let generation = doc.structure_generation();
		let laid_out = doc.flush_times.laid_out;
		let values: Vec<_> = (0..slots.len())
			.map(|i| gfx::GlyphEffect {
				opacity: i as f32 / slots.len() as f32,
				offset:  [2.0, 3.0],
				scale:   [1.1, 0.9],
				blur:    2.0,
			})
			.collect();
		doc.set_glyph_effects(node, &values);
		doc.flush();
		assert_eq!(doc.nodes.len(), nodes);
		assert_eq!(doc.structure_generation(), generation);
		assert_eq!(doc.flush_times.laid_out, laid_out);
		let ordinary = gfx::Rect::new(0.0, 0.0, 100.0, 24.0);
		let captured = capture_bounds(&doc, node, ordinary);
		assert!(
			captured.w > ordinary.w && captured.h > ordinary.h,
			"snapshot cropping includes transformed and blurred ink"
		);
		assert!(!doc.needs_flush());
		let entry = &doc.glyph_effects.entries[&node];
		for (i, cluster) in entry.snapshot.clusters.iter().enumerate() {
			assert_eq!(entry.values[i].opacity, values[cluster.first].opacity);
		}
	}

	#[test]
	fn reveal_seek_and_clear_preserve_layout_and_final_text() {
		let (mut doc, node) = label("A B");
		let nodes = doc.nodes.len();
		doc.reveal_glyphs(node, GlyphReveal {
			duration_ms: 100.0,
			stagger_ms: 0.0,
			..Default::default()
		});
		let sample =
			|doc: &Document| doc.glyph_effects.entries[&node].sample(0, 0, doc.now, [0.0; 2]);
		assert_eq!(sample(&doc).opacity, 0.0);
		doc.seek_animations(50.0);
		assert!((sample(&doc).opacity - 0.5).abs() < 0.001);
		let held = sample(&doc).opacity;
		doc.update(doc.now);
		assert_eq!(sample(&doc).opacity, held, "a frozen clock holds the presentation");
		assert_eq!(doc.nodes.len(), nodes);
		doc.clear_glyph_effects(node);
		assert!(!doc.glyph_effects_active(node));
		assert_eq!(doc.text_content(node), "A B");
	}

	#[test]
	fn morph_moves_shared_glyphs_and_retains_removed_runs() {
		let (mut doc, node) = label("cab!");
		doc.morph_text(node, "abc", GlyphTransition {
			duration_ms: 100.0,
			stagger_ms: 0.0,
			..Default::default()
		});
		let entry = &doc.glyph_effects.entries[&node];
		let motion = entry.motion.as_ref().unwrap();
		let MotionKind::Morph { old, used, matched, .. } = &motion.kind else {
			panic!("morph expected");
		};
		assert!(matched.iter().all(Option::is_some), "shared letters survive the reorder");
		assert_eq!(
			used.iter().filter(|&&used| !used).count(),
			1,
			"removed punctuation keeps its old glyphs"
		);
		let first = &entry.snapshot.clusters[0].glyphs[0];
		let from = entry.sample(0, 0, 0.0, first.at);
		let mid = entry.sample(0, 0, 50.0, first.at);
		assert!(from.offset[0].abs() > 1.0);
		assert!((mid.offset[0] - from.offset[0] * 0.5).abs() < 0.001);
		assert_eq!(mid.opacity, 1.0, "shared glyphs move rather than merely crossfade");
		assert!(old.clusters.iter().any(|cluster| cluster.text == "!"));
		doc.morph_text(node, "", GlyphTransition { stagger_ms: 0.0, ..Default::default() });
		assert!(doc.glyph_effects_active(node));
		assert!(has_effects(&doc, node), "empty final text still paints old exits");
		assert_eq!(doc.text_content(node), "");
		doc.clear_glyph_effects(node);
		assert!(!has_effects(&doc, node));
	}

	#[test]
	fn numeric_roll_matches_decimal_places_and_direction() {
		let (mut doc, node) = label("109");
		doc.roll_number(node, 119, GlyphTransition { stagger_ms: 0.0, ..Default::default() });
		let entry = &doc.glyph_effects.entries[&node];
		let MotionKind::Morph { matched, offset, .. } = &entry.motion.as_ref().unwrap().kind else {
			panic!("roll expected");
		};
		assert_eq!(matched, &[Some(0), None, Some(2)]);
		assert!(offset[1] > 0.0);
		doc.roll_number(node, 99, GlyphTransition::default());
		let entry = &doc.glyph_effects.entries[&node];
		let MotionKind::Morph { offset, .. } = &entry.motion.as_ref().unwrap().kind else {
			panic!("roll expected");
		};
		assert!(offset[1] < 0.0);
		assert_eq!(doc.text_content(node), "99");
	}

	#[test]
	fn nearest_owner_inherits_and_removed_owners_release_motion() {
		let (mut doc, parent) = label("");
		let child = doc.create(Tag::Span);
		doc.append(parent, child);
		let source = "office e\u{301} 👩‍💻 שלום";
		let text = doc.append_text(child, source);
		doc.set_glyph_effects(parent, &[gfx::GlyphEffect { opacity: 0.25, ..Default::default() }]);
		assert_eq!(owner(&doc, text).unwrap().values[0].opacity, 0.25);
		let parent_slots = doc.glyph_info(parent);
		let child_slots = doc.glyph_info(child);
		assert_eq!(
			child_slots
				.iter()
				.map(|slot| (slot.node, slot.source.clone(), slot.cluster, slot.position))
				.collect::<Vec<_>>(),
			parent_slots
				.iter()
				.map(|slot| (slot.node, slot.source.clone(), slot.cluster, slot.position))
				.collect::<Vec<_>>(),
			"a boxless inline owner captures the same descendant clusters in the same space"
		);
		assert!(
			child_slots
				.iter()
				.any(|slot| &source[slot.source.clone()] == "e\u{301}"),
			"combining sequence stays one source cluster under an inline owner"
		);
		assert!(
			child_slots
				.iter()
				.any(|slot| &source[slot.source.clone()] == "👩‍💻"),
			"the complete ZWJ emoji belongs to the inline owner"
		);
		doc.set_glyph_effects(child, &[gfx::GlyphEffect { opacity: 0.75, ..Default::default() }]);
		assert_eq!(owner(&doc, text).unwrap().values[0].opacity, 0.75);
		doc.clear_glyph_effects(child);
		assert_eq!(owner(&doc, text).unwrap().values[0].opacity, 0.25);
		doc.reveal_glyphs(child, GlyphReveal::default());
		assert!(doc.glyph_effects.active());
		doc.remove(child);
		assert!(!doc.glyph_effects.active());
		assert!(!doc.glyph_effects_active(child));
	}

	#[test]
	fn ordinary_text_mutation_cancels_old_shaped_slot_maps() {
		let (mut doc, node) = label("before");
		doc.reveal_glyphs(node, GlyphReveal::default());
		doc.set_text(node, "unrelated");
		assert!(!doc.glyph_effects_active(node));
		assert!(doc.glyph_effects.entries.is_empty());
		assert_eq!(doc.text_content(node), "unrelated");
	}

	#[test]
	fn css_keyframes_drive_one_text_nodes_clusters_without_relayout() {
		let (mut doc, node) = label("AB");
		assert!(
			doc.add_sheet(
				"reveal.css",
				r"
			.resolve {
				-stencil-text-effect: reveal;
				-stencil-text-offset: 4px 12px;
				-stencil-text-scale: .5 1.5;
				-stencil-text-blur: 4px;
				-stencil-text-stagger: .2;
				animation: glyph-resolve 100ms linear both;
			}
			@keyframes glyph-resolve {
				from { -stencil-progress: 0 }
				to { -stencil-progress: 1 }
			}
		"
			)
			.is_empty()
		);
		let nodes = doc.nodes.len();
		doc.add_class(node, "resolve");
		doc.flush();
		let shaped = doc.flush_times.laid_out;
		let generation = doc.structure_generation();
		let captured = doc.glyph_effects.entries[&node].snapshot.clusters.as_ptr();
		let text = doc.glyph_effects.entries[&node].snapshot.clusters[0].node;
		let shaped_glyphs = layout::inline_layout(&doc, text).unwrap().1.paragraph.lines[0].runs[0]
			.glyphs
			.as_ptr();
		let first = |doc: &Document, cluster| {
			let entry = &doc.glyph_effects.entries[&node];
			entry.sample(cluster, 0, doc.now, entry.snapshot.clusters[cluster].glyphs[0].at)
		};
		assert_eq!(first(&doc, 0).opacity, 0.0);
		doc.seek_animations(50.0);
		doc.flush();
		let leading = first(&doc, 0);
		let trailing = first(&doc, 1);
		assert!(
			0.0 < trailing.opacity && trailing.opacity < leading.opacity && leading.opacity < 1.0
		);
		assert!(leading.offset[0] > 0.0 && leading.offset[1] > leading.offset[0]);
		assert!(leading.scale[0] < 1.0 && leading.scale[1] > 1.0 && leading.blur > 0.0);
		assert_eq!(doc.flush_times.laid_out, shaped);
		assert_eq!(
			doc.glyph_effects.entries[&node].snapshot.clusters.as_ptr(),
			captured,
			"progress changes reuse the captured cluster map"
		);
		assert_eq!(
			layout::inline_layout(&doc, text).unwrap().1.paragraph.lines[0].runs[0]
				.glyphs
				.as_ptr(),
			shaped_glyphs,
			"progress changes retain the original shaped glyph allocation"
		);
		assert_eq!(
			doc.structure_generation(),
			generation,
			"glyph-only keyframes preserve the inline shape cache"
		);
		assert_eq!(doc.nodes.len(), nodes);
		doc.seek_animations(100.0);
		doc.flush();
		assert!(
			!doc.glyph_effects.entries[&node].enabled(),
			"finished reveal returns to static glyph emission"
		);
	}

	#[test]
	fn css_class_and_plain_text_mutation_capture_shared_and_removed_glyphs() {
		let (mut doc, node) = label("cab!");
		assert!(doc.add_sheet("morph.css", r"
			.morph {
				-stencil-text-effect: morph;
				-stencil-text-duration: 100ms;
				-stencil-text-offset: 3px 8px;
				-stencil-text-scale: .75 1.25;
				-stencil-text-blur: 3px;
			}
			.numeric { -stencil-text-effect: numeric; -stencil-text-duration: 100ms; -stencil-text-offset: 0 20px; }
		").is_empty());
		doc.add_class(node, "morph");
		// No caller flush and no special morph API: pending CSS is resolved
		// before the ordinary DOM mutation captures the old runs.
		doc.set_text(node, "abc");
		assert!(doc.glyph_effects_active(node));
		let entry = &doc.glyph_effects.entries[&node];
		let MotionKind::Morph { used, matched, scale, .. } = &entry.motion.as_ref().unwrap().kind
		else {
			panic!("CSS morph expected");
		};
		assert!(matched.iter().all(Option::is_some));
		assert_eq!(used.iter().filter(|&&used| !used).count(), 1);
		assert_eq!(*scale, [0.75, 1.25]);
		doc.update(50.0);
		let entry = &doc.glyph_effects.entries[&node];
		let glyph = &entry.snapshot.clusters[0].glyphs[0];
		let effect = entry.sample(0, 0, doc.now, glyph.at);
		assert_eq!(effect.opacity, 1.0);
		assert!(effect.offset[0].abs() > 1.0, "shared characters move rather than fade");
		doc.remove_class(node, "morph");
		doc.flush();
		assert!(!doc.glyph_effects.entries.contains_key(&node), "removing CSS releases old glyphs");
		doc.set_text(node, "109");
		doc.flush();
		doc.add_class(node, "numeric");
		doc.set_text(node, "119");
		let entry = &doc.glyph_effects.entries[&node];
		let MotionKind::Morph { matched, offset, .. } = &entry.motion.as_ref().unwrap().kind else {
			panic!("CSS numeric expected");
		};
		assert_eq!(matched, &[Some(0), None, Some(2)]);
		assert_eq!(*offset, [0.0, 20.0]);
		doc.set_reduced_motion(true);
		doc.flush();
		assert!(!doc.glyph_effects_active(node));
		assert_eq!(doc.text_content(node), "119");
	}

	#[test]
	fn css_owner_recaptures_only_when_its_own_text_layout_changes() {
		let (mut doc, wrapper) = label("");
		let node = doc.create(Tag::Div);
		doc.append(wrapper, node);
		doc.set_text(node, "12");
		let style = |width: u32| {
			format!(
				"-stencil-text-effect:numeric;-stencil-text-duration:10s;width:{width}px;text-align:\
				 right"
			)
		};
		doc.set_style(node, style(200));
		doc.flush();
		doc.set_text(node, "13");
		let captured = |doc: &Document| {
			let snapshot = &doc.glyph_effects.entries[&node].snapshot;
			(snapshot.clusters.as_ptr(), snapshot.clusters[1].glyphs[0].at)
		};
		let (clusters, at) = captured(&doc);
		let (epoch, before) = (doc.glyph_effects.layout_epoch, origin(&doc, node));
		doc.set_style(wrapper, "padding-top:40px");
		doc.flush();
		assert_ne!(doc.glyph_effects.layout_epoch, epoch);
		assert_ne!(origin(&doc, node), before, "the owner moved");
		assert_eq!(captured(&doc), (clusters, at), "moving an ancestor keeps the capture");
		doc.set_style(node, style(300));
		doc.flush();
		let (resized, resized_at) = captured(&doc);
		assert_ne!(resized, clusters, "a resized owner re-captures");
		assert!((resized_at[0] - at[0] - 100.0).abs() < 0.01);
		doc.set_text(node, "14");
		assert_eq!(doc.glyph_effects.entries[&node].snapshot.clusters[1].text, "4");
	}

	#[test]
	fn pending_inline_css_morph_captures_boxless_descendants() {
		for replace_style in [false, true] {
			let (mut doc, parent) = label("");
			let child = doc.create(Tag::Span);
			doc.append(parent, child);
			doc.append_text(child, "cab!");
			doc.flush();
			assert!(!doc.styles.uses_glyph_effects());
			if replace_style {
				doc.set_style(child, "-stencil-text-effect:morph;-stencil-text-duration:100ms");
			} else {
				doc.style(child).text(Property::StencilTextEffect, "morph");
				doc.style(child)
					.text(Property::StencilTextDuration, "100ms");
			}
			doc.set_text(child, "abc");
			let entry = &doc.glyph_effects.entries[&child];
			let MotionKind::Morph { old, matched, used, .. } = &entry.motion.as_ref().unwrap().kind
			else {
				panic!("inline CSS morph expected");
			};
			assert_eq!(entry.snapshot.anchor, parent);
			assert_eq!(matched, &[Some(1), Some(2), Some(0)]);
			assert_eq!(used, &[true, true, true, false]);
			assert_eq!(old.clusters[3].text, "!");
			assert_eq!(doc.text_content(child), "abc");
			doc.style(child).clear(Property::StencilTextEffect);
			doc.flush();
			assert!(!doc.glyph_effects.entries.contains_key(&child));
		}
	}

	#[test]
	fn css_progress_scrubs_reveal_and_releases_canceled_owner() {
		let (mut doc, node) = label("A long shaped string");
		doc.style(node).text(Property::StencilTextEffect, "reveal");
		doc.style(node).text(Property::StencilProgress, "0");
		doc.style(node).text(Property::StencilTextStagger, ".5");
		doc.flush();
		assert!(doc.glyph_effects.entries[&node].enabled());
		doc.style(node).text(Property::StencilProgress, "1");
		doc.flush();
		let entry = &doc.glyph_effects.entries[&node];
		for (ci, cluster) in entry.snapshot.clusters.iter().enumerate() {
			assert_eq!(
				entry.sample(ci, 0, doc.now, cluster.glyphs[0].at).opacity,
				1.0,
				"long stagger still finishes every cluster at one"
			);
		}
		doc.remove(node);
		assert!(doc.glyph_effects.css_nodes.is_empty());
		assert!(doc.glyph_effects.entries.is_empty());
	}

	#[test]
	fn reduced_motion_commits_and_finishing_releases_captures() {
		let (mut doc, node) = label("before");
		doc.morph_text(node, "after", GlyphTransition {
			duration_ms: 100.0,
			stagger_ms: 0.0,
			..Default::default()
		});
		doc.update(101.0);
		assert!(!doc.glyph_effects_active(node));
		assert!(doc.glyph_effects.entries.is_empty());
		doc.set_reduced_motion(true);
		doc.roll_number(node, 42, GlyphTransition::default());
		assert_eq!(doc.text_content(node), "42");
		assert!(!doc.glyph_effects.active());
		doc.reveal_glyphs(node, GlyphReveal::default());
		assert!(!doc.glyph_effects.active());
	}

	#[test]
	fn culling_reach_follows_tree_and_owner_changes() {
		let (mut doc, parent) = label("");
		let body = doc.body();
		let child = doc.create(Tag::Span);
		doc.append(parent, child);
		let text = doc.append_text(child, "ab");
		doc.set_glyph_effects(parent, &[gfx::GlyphEffect { opacity: 0.5, ..Default::default() }]);
		assert!(affects_subtree(&doc, text));
		assert!(affects_subtree(&doc, body), "an owner's ancestors keep its displaced ink");
		// Nodes joining and leaving the owner after the answers were built.
		let late = doc.append_text(child, "c");
		assert!(affects_subtree(&doc, late));
		doc.append(body, late);
		assert!(!affects_subtree(&doc, late));
		// A CSS owner finishing and restarting in place.
		doc.clear_glyph_effects(parent);
		doc.style(child).text(Property::StencilTextEffect, "reveal");
		doc.style(child).text(Property::StencilProgress, "0");
		doc.flush();
		assert!(affects_subtree(&doc, body));
		doc.style(child).text(Property::StencilProgress, "1");
		doc.flush();
		assert!(doc.glyph_effects.entries.contains_key(&child));
		assert!(!affects_subtree(&doc, body), "a finished reveal is culled normally");
		doc.style(child).text(Property::StencilProgress, "0");
		doc.flush();
		assert!(affects_subtree(&doc, body));
	}

	#[test]
	fn capture_bounds_follow_owners_above_and_below() {
		let (mut doc, parent) = label("");
		let body = doc.body();
		let (moved, still, other) =
			(doc.create(Tag::Span), doc.create(Tag::Span), doc.create(Tag::Div));
		doc.append(parent, moved);
		doc.append(parent, still);
		doc.append(body, other);
		doc.append_text(moved, "ab");
		doc.append_text(still, "cd");
		// Only `moved`'s two clusters travel.
		let far = gfx::GlyphEffect { offset: [0.0, 40.0], ..Default::default() };
		doc.set_glyph_effects(parent, &[far, far]);
		let base = gfx::Rect::new(0.0, 0.0, 10.0, 10.0);
		let grows = |doc: &Document, node| capture_bounds(doc, node, base) != base;
		assert!(grows(&doc, body), "an owner below widens its ancestors");
		assert!(grows(&doc, moved), "an owner above widens text that travels");
		assert!(!grows(&doc, still), "but not text whose glyphs stay");
		assert!(!grows(&doc, other));
		doc.append(other, moved);
		assert!(!grows(&doc, moved), "text moved out from under its owner");
		assert!(grows(&doc, body));
	}
}
