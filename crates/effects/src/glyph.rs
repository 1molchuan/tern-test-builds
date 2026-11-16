//! Retained text motion without a DOM node per character: the
//! `-stencil-text-*` longhands and the element extension that animates
//! shaped glyph clusters.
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
//! The APIs of [`DocumentGlyphEffects`] work on a [`Document`] and on a `Ui`
//! (through its document). Indices follow shaped glyph paint order
//! ([`stencil_ui::glyphs`]): a ligature, combining sequence or emoji cluster
//! moves together; the first glyph's explicit effect controls that cluster.
//! Ordinary `set_text` cancels programmatic slot maps; CSS-selected
//! morph/numeric owners replace them automatically with a transition to the
//! newly shaped text. Use [`Document::glyph_info`] to associate slots with
//! source UTF-8 ranges. Effects inherit to descendant text; a nearer effect
//! owner overrides an ancestor.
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
	rc::Rc,
	sync::OnceLock,
};

use rustc_hash::{FxHashMap, FxHashSet, FxHasher};
use smallvec::SmallVec;
use stencil_ui::{
	ComputedStyle, Document, ElementExtension, ExtensionDesc, ExtensionId, InlinePaintCx, Interest,
	NodeId, SpanMemo,
	css::{self, Invalidation, PResult, Parser, Property, PropertyDesc, Syntax, Value},
	gfx,
	glyphs::{GlyphCluster, GlyphSnapshot},
	layout, register_extension, text,
};

use crate::{grammar, props};

/// Shaped-cluster effect selected by `-stencil-text-effect`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextEffect {
	/// No glyph effects.
	None,
	/// Explicit progress-driven reveal.
	Reveal,
	/// Automatic text replacement morph.
	Morph,
	/// Automatic numeric text replacement.
	Numeric,
}

/// The `-stencil-text-effect` keywords, in [`TextEffect`] order.
const EFFECTS: &[&str] = &["none", "reveal", "morph", "numeric"];

/// The longhands glyph effects own.
#[derive(Clone, Copy)]
struct Properties {
	/// `-stencil-text-effect`.
	effect:   Property,
	/// `-stencil-text-stagger`.
	stagger:  Property,
	/// `-stencil-text-offset`.
	offset:   Property,
	/// `-stencil-text-scale`.
	scale:    Property,
	/// `-stencil-text-blur`.
	blur:     Property,
	/// `-stencil-text-duration`.
	duration: Property,
}

/// The glyph-effect longhands, registered by [`crate::Effects`].
static PROPERTIES: OnceLock<Properties> = OnceLock::new();
/// The glyph-effects extension, registered by [`crate::Effects`].
static EXTENSION: OnceLock<ExtensionId> = OnceLock::new();

/// The glyph-effect longhands.
fn properties() -> Properties {
	*PROPERTIES
		.get()
		.expect("`stencil_effects::Effects` registers `-stencil-text-effect`")
}

/// `-stencil-text-effect` (registered by [`crate::Effects`]).
pub fn effect_property() -> Property {
	properties().effect
}

/// `-stencil-text-stagger` (registered by [`crate::Effects`]).
pub fn stagger_property() -> Property {
	properties().stagger
}

/// `-stencil-text-offset` (registered by [`crate::Effects`]).
pub fn offset_property() -> Property {
	properties().offset
}

/// `-stencil-text-scale` (registered by [`crate::Effects`]).
pub fn scale_property() -> Property {
	properties().scale
}

/// `-stencil-text-blur` (registered by [`crate::Effects`]).
pub fn blur_property() -> Property {
	properties().blur
}

/// `-stencil-text-duration` (registered by [`crate::Effects`]).
pub fn duration_property() -> Property {
	properties().duration
}

/// The text effect `style` selects.
pub fn text_effect(style: &ComputedStyle) -> TextEffect {
	match style.get(properties().effect) {
		Value::Ident("reveal") => TextEffect::Reveal,
		Value::Ident("morph") => TextEffect::Morph,
		Value::Ident("numeric") => TextEffect::Numeric,
		_ => TextEffect::None,
	}
}

/// Parses `-stencil-text-stagger`: a nonnegative number.
fn parse_stagger(input: &mut Parser<'_>) -> PResult<Value> {
	Ok(Value::Number(grammar::nonnegative(input)?))
}

/// Parses `-stencil-text-offset`: two finite lengths.
fn parse_offset(input: &mut Parser<'_>) -> PResult<Value> {
	Ok(Value::LengthPair(grammar::pair(input)?))
}

/// Parses `-stencil-text-blur`: a finite nonnegative length.
fn parse_blur(input: &mut Parser<'_>) -> PResult<Value> {
	Ok(Value::Length(grammar::positive_length(input, false)?))
}

/// Parses `-stencil-text-duration`: finite nonnegative seconds.
fn parse_duration(input: &mut Parser<'_>) -> PResult<Value> {
	Ok(Value::Time(grammar::time(input, false)?))
}

/// Registers a reset, paint-only glyph-effect longhand.
fn longhand(
	name: &'static str,
	syntax: Syntax,
	initial: &'static str,
	animatable: bool,
) -> Property {
	css::register_property(PropertyDesc {
		name,
		syntax,
		initial,
		inherited: false,
		animatable,
		invalidation: Invalidation::Paint,
	})
}

/// A grammar of `parse`, interpolating by value kind.
const fn native(parse: fn(&mut Parser<'_>) -> PResult<Value>) -> Syntax {
	Syntax::Native { parse, interpolate: None }
}

/// Registers the glyph-effect longhands and their element extension.
pub(crate) fn register() {
	let effect = longhand("-stencil-text-effect", Syntax::Ident(EFFECTS), "none", false);
	let stagger = longhand("-stencil-text-stagger", native(parse_stagger), "0", true);
	let offset = longhand("-stencil-text-offset", native(parse_offset), "0 0", true);
	let scale = longhand("-stencil-text-scale", Syntax::Pair(&Syntax::Number), "1 1", true);
	let blur = longhand("-stencil-text-blur", native(parse_blur), "0", true);
	let duration = longhand("-stencil-text-duration", native(parse_duration), "300ms", true);
	let set = Properties { effect, stagger, offset, scale, blur, duration };
	if PROPERTIES.set(set).is_err() {
		unreachable!("`Effects` registers once");
	}
	let id = register_extension(ExtensionDesc {
		name:       "glyph-effects",
		properties: vec![effect],
		paints:     None,
		transforms: None,
		prepare:    None,
		finish:     None,
		create:     |id| -> Box<dyn ElementExtension> { Box::new(Glyphs::new(id)) },
	});
	if EXTENSION.set(id).is_err() {
		unreachable!("`Effects` registers once");
	}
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

/// A document's glyph effects: the extension instance holds every owner's
/// entry, detached-subtree records and CSS owners, and tracks each node it
/// holds state for, so removal releases it.
struct Glyphs {
	/// Its extension id.
	id:                 ExtensionId,
	/// Effect owners and what they apply.
	entries:            FxHashMap<NodeId, Entry>,
	/// Bumped whenever a node without an entry gains one or a live subtree
	/// lands under another parent than it left ([`Self::attached`]): a
	/// [`SpanMemo`] resolved under another value may name the wrong owner.
	/// Dropped entries need no bump: a memo whose owner lost its entry
	/// resolves again, and no other memo's owner changes.
	owners:             u64,
	/// Live detached subtrees and the parent each left.
	left:               FxHashMap<NodeId, NodeId>,
	/// How many entries are timed ([`Entry::timed`]).
	active:             usize,
	/// Tick scratch is retained rather than allocating every frame.
	dirty:              Vec<NodeId>,
	/// Sparse CSS owners registered by style finalization.
	css_nodes:          FxHashSet<NodeId>,
	/// CSS owners whose style changed since the last publication.
	css_dirty:          FxHashSet<NodeId>,
	/// Layout passes so far.
	layout_epoch:       u64,
	/// [`Self::layout_epoch`] at the last CSS publication.
	css_layout:         u64,
	/// Reduced motion at the last CSS publication.
	css_reduced:        bool,
	/// Where owners sit for paint's queries, rebuilt lazily (see [`Reach`]).
	reach:              RefCell<Reach>,
	/// Text replacements that requested pending style resolution.
	#[cfg(test)]
	forced_resolutions: std::cell::Cell<usize>,
}

impl Glyphs {
	/// No owners yet.
	fn new(id: ExtensionId) -> Self {
		Self {
			id,
			entries: FxHashMap::default(),
			owners: 0,
			left: FxHashMap::default(),
			active: 0,
			dirty: Vec::new(),
			css_nodes: FxHashSet::default(),
			css_dirty: FxHashSet::default(),
			layout_epoch: 0,
			css_layout: 0,
			css_reduced: false,
			reach: RefCell::default(),
			#[cfg(test)]
			forced_resolutions: std::cell::Cell::new(0),
		}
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

	/// Sets `node`'s entry and tracks `node` while it holds state for it.
	fn hold(&mut self, doc: &mut Document, node: NodeId, entry: Entry) {
		self.insert(node, entry);
		doc.track_extension(self.id, node);
	}

	/// Drops `node`'s entry, and [`Reach`] even without one: every insertion
	/// removes first.
	fn remove(&mut self, node: NodeId) {
		if let Some(entry) = self.entries.remove(&node) {
			self.active -= usize::from(entry.timed());
		}
		self.unreach();
	}

	/// Notes `node` linked under `parent`. Text in it may have another owner
	/// only when it left another parent: moving is the only way a span's
	/// ancestors change, a subtree linked for the first time has never been
	/// painted, and a removed node's id is never reused.
	fn attached(&mut self, node: NodeId, parent: NodeId) {
		if self.left.remove(&node).is_some_and(|left| left != parent) {
			self.reowned();
		}
	}

	/// Invalidates every [`SpanMemo`].
	const fn reowned(&mut self) {
		self.owners = self.owners.wrapping_add(1);
	}

	/// Releases everything held for removed `node`.
	fn freed(&mut self, node: NodeId) {
		self.remove(node);
		self.left.remove(&node);
		self.css_nodes.remove(&node);
		self.css_dirty.remove(&node);
	}

	/// Drops [`Reach`]: owners or the tree changed.
	fn unreach(&mut self) {
		self.reach.get_mut().built = false;
	}

	/// The current [`Reach`], rebuilt first when stale; `None` without owners.
	fn reach(&self, doc: &Document) -> Option<Ref<'_, Reach>> {
		if self.entries.is_empty() {
			return None;
		}
		if !self.reach.borrow().built {
			self.reach.borrow_mut().build(doc, &self.entries);
		}
		Some(self.reach.borrow())
	}

	/// The nearest inclusive ancestor of `span` with an entry: its entry alone
	/// applies to the span's glyphs, enabled or not.
	fn owner_of(&self, doc: &Document, span: NodeId) -> Option<NodeId> {
		if self.entries.is_empty() {
			return None;
		}
		doc.inclusive_ancestors(span)
			.find(|node| self.entries.contains_key(node))
	}

	/// The entry applying to `span`'s glyphs.
	fn owner(&self, doc: &Document, span: NodeId) -> Option<&Entry> {
		self.entries.get(&self.owner_of(doc, span)?)
	}

	/// The entry applying to `span`'s glyphs, resolving its owner again only
	/// when the span or the owners changed or the owner lost its entry since
	/// `memo` was taken.
	fn memo_owner<'a>(
		&'a self,
		doc: &Document,
		span: NodeId,
		memo: &mut SpanMemo,
	) -> Option<&'a Entry> {
		if self.entries.is_empty() {
			return None;
		}
		let key = Some((self.id, span, self.owners));
		if memo.key == key {
			let owner = memo.node?;
			if let Some(entry) = self.entries.get(&owner) {
				return Some(entry);
			}
		}
		*memo = SpanMemo { key, node: self.owner_of(doc, span) };
		self.entries.get(&memo.node?)
	}

	/// Advances timed motion to the document clock.
	fn advance(&mut self, doc: &mut Document) {
		if self.active == 0 {
			return;
		}
		let mut dirty = std::mem::take(&mut self.dirty);
		let now = doc.now;
		let reduced = doc.reduced_motion;
		let mut completed = 0;
		self.entries.retain(|&node, entry| {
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
		self.active -= completed;
		if completed > 0 {
			self.unreach();
		}
		for &node in &dirty {
			invalidate(doc, node);
		}
		dirty.clear();
		self.dirty = dirty;
	}

	/// Publishes CSS-driven glyph state after layout. Only registered owners
	/// and retained effect entries are visited; static/default documents do
	/// no work.
	fn css_tick(&mut self, doc: &mut Document) {
		let reduced = doc.reduced_motion;
		let layout_changed = self.css_layout != self.layout_epoch;
		let preference_changed = self.css_reduced != reduced;
		if self.css_dirty.is_empty() && !layout_changed && !preference_changed {
			return;
		}
		self.css_layout = self.layout_epoch;
		self.css_reduced = reduced;
		if self.css_nodes.is_empty() {
			return;
		}
		let mut pending = std::mem::take(&mut self.css_dirty);
		let mut nodes = std::mem::take(&mut self.css_nodes);
		let mut entries = std::mem::take(&mut self.entries);
		let mut dirty = std::mem::take(&mut self.dirty);
		// Owners are only added below, then only dropped (which memos notice).
		let held = entries.len();
		nodes.retain(|&node| {
			if !doc.contains(node) {
				return false;
			}
			let mode = text_effect(&doc.node(node).style().computed);
			if mode == TextEffect::Reveal
				&& !doc.reduced_motion
				&& !entries.contains_key(&node)
				&& (pending.contains(&node) || layout_changed || preference_changed)
			{
				let config = css_config(doc, node, node, None);
				let snapshot = doc.capture_glyphs(node);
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
			self.reowned();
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
				entry.snapshot = doc.capture_glyphs(target);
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
		self.active = entries.values().filter(|entry| entry.timed()).count();
		self.entries = entries;
		// Owners may have been added, dropped, re-anchored or re-enabled.
		self.unreach();
		self.css_nodes = nodes;
		for &node in &dirty {
			invalidate(doc, node);
		}
		dirty.clear();
		pending.clear();
		self.dirty = dirty;
		self.css_dirty = pending;
	}
}

impl ElementExtension for Glyphs {
	/// Registers CSS owners without scanning the document or allocating on
	/// the default path. Tracks every node the state holds.
	fn style_changed(
		&mut self,
		_doc: &mut Document,
		node: NodeId,
		style: &ComputedStyle,
	) -> Interest {
		if text_effect(style) != TextEffect::None || self.css_nodes.contains(&node) {
			self.css_nodes.insert(node);
			self.css_dirty.insert(node);
			return Interest::Track;
		}
		if self.entries.contains_key(&node) || self.left.contains_key(&node) {
			Interest::Track
		} else {
			Interest::Ignore
		}
	}

	fn tick(&mut self, doc: &mut Document) {
		self.advance(doc);
	}

	fn laid_out(&mut self, _doc: &mut Document) {
		self.layout_epoch = self.layout_epoch.wrapping_add(1);
	}

	fn flushed(&mut self, doc: &mut Document) {
		self.css_tick(doc);
	}

	fn seek(&mut self, doc: &mut Document, ms: f64) {
		for entry in self.entries.values_mut() {
			if let Some(motion) = &mut entry.motion {
				motion.start = doc.now - millis(ms);
				motion.last = f64::NAN;
			}
		}
		self.advance(doc);
	}

	fn active(&self, _doc: &Document) -> bool {
		self.active != 0
	}

	fn removed(&mut self, _doc: &mut Document, node: NodeId) {
		self.freed(node);
	}

	fn reaches(&self) -> bool {
		!self.entries.is_empty()
	}

	/// Culling must not discard ink transformed outside ordinary text
	/// bounds: whether `node` is inside, above or anchors an enabled owner.
	fn affects_subtree(&self, doc: &Document, node: NodeId) -> bool {
		self
			.reach(doc)
			.is_some_and(|cached| cached.marks.get(&node).is_some_and(|mark| mark.affected))
	}

	/// Finite conservative capture ink in `node`'s local coordinates.
	/// Ordinary text bounds alone miss moved/blurred glyphs and old runs
	/// after replacement.
	fn ink_reach(&self, doc: &Document, node: NodeId, base: gfx::Rect) -> gfx::Rect {
		let Some(cached) = self.reach(doc) else {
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
		for (&target, entry) in &self.entries {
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
					margin = margin.max(
						travel + reach * (scale - 1.0).max(0.0) + 3.0 * finite(effect.blur).max(0.0),
					);
				}
			}
			let Some(motion) = &entry.motion else {
				continue;
			};
			let MotionKind::Morph { old, used, offset, scale, blur, .. } = &motion.kind else {
				continue;
			};
			let relative = doc.relative_origin(entry.snapshot.anchor, node);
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
					let reach =
						64.0_f32.max(glyph.size * 2.0) * scale + 3.0 * finite(effect.blur).max(0.0);
					let x = relative[0] + glyph.at[0] + finite(effect.offset[0]);
					let y = relative[1] + glyph.at[1] + finite(effect.offset[1]);
					bounds =
						bounds.union(&gfx::Rect::new(x - reach, y - reach, 2.0 * reach, 2.0 * reach));
				}
			}
		}
		bounds.union(&base.outset(margin))
	}

	/// An IFC's inline paint must run without text of its own while an
	/// enabled owner is anchored there: its old runs still exit.
	fn anchors_inline(&self, _doc: &Document, node: NodeId) -> bool {
		self
			.entries
			.values()
			.any(|entry| entry.enabled() && entry.snapshot.anchor == node)
	}

	/// Computes effects for a shaped run of `span`, whose owner `memo`
	/// retains, retaining the caller's scratch capacity. False is the
	/// unchanged static fast path.
	fn run_effects(
		&self,
		doc: &Document,
		holder: NodeId,
		span: NodeId,
		memo: &mut SpanMemo,
		run: &text::GlyphRun,
		inline: [f32; 2],
		baseline: f32,
		out: &mut Vec<gfx::GlyphEffect>,
	) -> bool {
		let Some(entry) = self
			.memo_owner(doc, span, memo)
			.filter(|entry| entry.enabled())
		else {
			return false;
		};
		let relative = doc.relative_origin(holder, entry.snapshot.anchor);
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

	/// Emits retained removed clusters in their anchor's normal scene
	/// transform, clip and opacity context. No raster/image lifetime is
	/// needed.
	fn paint_inline(&self, cx: &mut InlinePaintCx<'_>) {
		let at = cx.origin;
		for (&target, entry) in &self.entries {
			if entry.snapshot.anchor != cx.root {
				continue;
			}
			if cx
				.capture_root
				.is_some_and(|capture| !cx.doc.inclusive_ancestors(target).any(|id| id == capture))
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
				let t = motion.progress(&entry.snapshot, ci, cx.now);
				if t >= 1.0 {
					continue;
				}
				for captured in &cluster.glyphs {
					let next_at = [at[0] + captured.paint_offset[0], at[1] + captured.paint_offset[1]];
					if let Some(previous) = paint
						&& (!Rc::ptr_eq(previous, &captured.paint) || paint_at != next_at)
					{
						emit_ghosts(cx.scene, glyphs, effects, previous, paint_at, paints);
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
								cx.fonts,
								&run,
								captured.mask,
								captured.text_snap,
								cx.scale,
							);
							run_keys = Some((parameters, keys));
							keys
						},
					};
					let (key, x) =
						keys.key(&captured.glyph, (at[0] + captured.at[0]) * cx.scale + cx.offset[0]);
					glyphs.push(gfx::GlyphInstance {
						key: gfx::GlyphKey(key.0),
						x:   (x - cx.offset[0]) / cx.scale,
						y:   cx.snap_y(at[1] + captured.at[1]),
					});
					effects.push(exit_effect(captured.effect, *offset, *scale, *blur, t));
				}
			}
			if let Some(paint) = paint {
				emit_ghosts(cx.scene, glyphs, effects, paint, paint_at, paints);
			}
		}
	}

	fn linked(&mut self, _doc: &mut Document, node: NodeId, parent: NodeId) {
		self.unreach();
		self.attached(node, parent);
	}

	/// Notes a live subtree leaving `parent` ([`Document::detach`],
	/// [`Document::lift`]) until it is linked again, tracking it so removal
	/// drops the note.
	fn unlinked(&mut self, doc: &mut Document, node: NodeId, parent: NodeId, live: bool) {
		self.unreach();
		if live {
			self.left.insert(node, parent);
			doc.track_extension(self.id, node);
		}
	}

	/// A normal text mutation invalidates the captured shaped-slot mappings.
	fn text_changed(&mut self, doc: &mut Document, node: NodeId) {
		let mut at = Some(node);
		while let Some(id) = at {
			at = doc.parent(id);
			if self.entries.contains_key(&id) {
				self.remove(id);
				invalidate(doc, id);
			}
		}
	}

	fn replace_text(&self) -> Option<stencil_ui::ReplaceText> {
		Some(css_set_text)
	}
}

/// Where owners sit relative to every node they touch, so paint's
/// `affects_subtree` (per box) and `ink_reach` (per box's ink) are probes
/// rather than ancestor walks per owner. Rebuilt on the first query after
/// owners or the tree change ([`Glyphs::unreach`]); a build visits only
/// owners' subtrees and ancestor chains.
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

/// What [`Reach`] knows about a node.
#[derive(Clone, Copy, Default)]
struct Mark {
	/// The nearest inclusive ancestor owning an entry, enabled or not.
	inner:    Option<NodeId>,
	/// At, inside or above an enabled owner, or anchoring one: culling it
	/// would drop the owner's displaced ink.
	affected: bool,
}

impl Reach {
	/// Describes `entries` in `doc`.
	fn build(&mut self, doc: &Document, entries: &FxHashMap<NodeId, Entry>) {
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

/// The CSS configuration of an entry's motion.
#[derive(Clone, Copy, Debug, PartialEq)]
struct CssMotion {
	/// The element selecting the effect.
	owner:     NodeId,
	/// The effect it selects.
	mode:      TextEffect,
	/// None uses the automatic text-duration clock; Some uses CSS progress.
	progress:  Option<f32>,
	/// Stagger as a fraction of the whole run.
	stagger:   f32,
	/// Where arriving clusters start from.
	from:      gfx::GlyphEffect,
	/// The automatic clock's duration in ms.
	duration:  f64,
	/// [`text_layout`] of the entry's target when its snapshot was captured.
	layout:    u64,
	/// Numeric roll direction: 1 rolls up, -1 down.
	direction: f32,
}

/// An owner's state: what its glyphs looked like and what they do.
struct Entry {
	/// Its glyphs as captured.
	snapshot: GlyphSnapshot,
	/// Static effects per cluster ([`DocumentGlyphEffects::set_glyph_effects`]).
	values:   Vec<gfx::GlyphEffect>,
	/// Its running motion.
	motion:   Option<Motion>,
}

/// A running reveal or morph.
struct Motion {
	/// Document ms it started at.
	start:    f64,
	/// Per-cluster duration in ms.
	duration: f64,
	/// Delay between clusters in ms.
	stagger:  f64,
	/// Document ms of the last tick.
	last:     f64,
	/// What moves.
	kind:     MotionKind,
	/// Exit paint scratch.
	ghosts:   RefCell<GhostScratch>,
	/// The CSS driving it, if any.
	css:      Option<CssMotion>,
}

/// What a [`Motion`] moves.
enum MotionKind {
	/// Clusters resolve from this effect.
	Reveal(gfx::GlyphEffect),
	/// Old clusters move to new ones or exit.
	Morph {
		/// The text before the change.
		old:     GlyphSnapshot,
		/// New cluster -> old cluster. Matching sources retain their geometry.
		matched: Vec<Option<usize>>,
		/// Matched old clusters are drawn only through the new run.
		used:    Vec<bool>,
		/// Arrival travel; exits travel the opposite way.
		offset:  [f32; 2],
		/// Arrival and exit scale.
		scale:   [f32; 2],
		/// Arrival and exit blur.
		blur:    f32,
	},
}

/// Retained buffers for exiting glyphs.
#[derive(Default)]
struct GhostScratch {
	/// Glyph instances of the current paint.
	glyphs:  Vec<gfx::GlyphInstance>,
	/// Their effects.
	effects: Vec<gfx::GlyphEffect>,
	/// Paints moved to where their glyphs now are.
	paints:  Vec<ShiftedPaint>,
}

/// A captured paint moved to another origin.
struct ShiftedPaint {
	/// The captured paint.
	source: Rc<gfx::Paint>,
	/// Where `paint` lies.
	at:     [f32; 2],
	/// `source` moved to `at`.
	paint:  gfx::Paint,
}

/// Emits exiting glyphs in `source` painted from `at`.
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
		cached.paint.translate(delta[0], delta[1]);
		cached.at = at;
	}
	scene.glyphs_effects(glyphs, effects, &cached.paint);
}

/// Nonnegative finite ms.
const fn millis(value: f64) -> f64 {
	if value.is_finite() {
		value.max(0.0)
	} else {
		0.0
	}
}

/// Smoothed progress at `now` of a span of `duration` starting `delay`
/// after `start`.
fn unit(now: f64, start: f64, duration: f64, delay: f64) -> f32 {
	if duration == 0.0 {
		return if now >= start + delay { 1.0 } else { 0.0 };
	}
	let x = ((now - start - delay) / duration).clamp(0.0, 1.0) as f32;
	// Smooth endpoints; a deterministic closed form makes seeking exact.
	x * x * (3.0 - 2.0 * x)
}

/// `from` to `to` at `t`.
fn lerp(from: gfx::GlyphEffect, to: gfx::GlyphEffect, t: f32) -> gfx::GlyphEffect {
	let mix = |a: f32, b: f32| a + (b - a) * t;
	gfx::GlyphEffect {
		offset:  [mix(from.offset[0], to.offset[0]), mix(from.offset[1], to.offset[1])],
		scale:   [mix(from.scale[0], to.scale[0]), mix(from.scale[1], to.scale[1])],
		opacity: mix(from.opacity, to.opacity),
		blur:    mix(from.blur, to.blur),
	}
}

/// An exiting glyph's `effect` at exit progress `t`.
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
	/// How many clusters move.
	fn count(&self, snapshot: &GlyphSnapshot) -> usize {
		match &self.kind {
			MotionKind::Reveal(_) => snapshot.clusters.len(),
			MotionKind::Morph { old, .. } => snapshot.clusters.len().max(old.clusters.len()),
		}
	}

	/// When it ends, in ms after its start.
	fn end(&self, snapshot: &GlyphSnapshot) -> f64 {
		if self.css.is_some() {
			self.duration
		} else {
			self.duration + self.stagger * self.count(snapshot).saturating_sub(1) as f64
		}
	}

	/// Cluster `cluster`'s progress at `now`.
	fn progress(&self, snapshot: &GlyphSnapshot, cluster: usize, now: f64) -> f32 {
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
	/// Whether the document clock drives it.
	fn timed(&self) -> bool {
		self
			.motion
			.as_ref()
			.is_some_and(|motion| motion.css.is_none_or(|css| css.progress.is_none()))
	}

	/// Whether it changes what its glyphs paint: a finished CSS reveal does
	/// not.
	fn enabled(&self) -> bool {
		!self
			.motion
			.as_ref()
			.and_then(|motion| motion.css)
			.is_some_and(|css| css.mode == TextEffect::Reveal && css.progress == Some(1.0))
	}

	/// The effect of glyph `glyph` of cluster `cluster`, painted at `at`, at
	/// `now`.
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

/// Glyph effects on a [`Document`] (and on a `Ui`, through its document).
/// Without [`crate::Effects`] they do nothing.
pub trait DocumentGlyphEffects {
	/// Whether this node owns a running glyph reveal, morph or numeric roll.
	/// Static attributes and inherited effects do not count as active motion.
	fn glyph_effects_active(&self, node: NodeId) -> bool;

	/// Sets retained glyph effects in [`Document::glyph_info`] order,
	/// canceling a running glyph motion. Missing entries are identity; excess
	/// entries are ignored. Every glyph in one shaping cluster uses its first
	/// slot's effect. An element applies this to descendant text; nearer
	/// owners override it.
	fn set_glyph_effects(&mut self, node: NodeId, effects: &[gfx::GlyphEffect]);

	/// Removes this owner's programmatic effects and retained exit glyphs.
	/// Ancestor effects and authored CSS become visible again; the node's
	/// text and layout are not changed. Remove the CSS effect class to cancel
	/// an authored reveal instead of overriding it with this API.
	fn clear_glyph_effects(&mut self, node: NodeId);

	/// Resolves each shaping cluster from `options.from` in visual order.
	/// Calling again restarts the reveal. Reduced motion shows the final
	/// text.
	fn reveal_glyphs(&mut self, node: NodeId, options: GlyphReveal);

	/// Replaces text immediately for layout and accessibility, while shared
	/// shaping clusters move from their old positions and inserted/removed
	/// clusters enter/exit with alpha and blur. Old fonts, paints and glyphs
	/// are retained until completion, including replacement with empty text.
	/// Like `set_text`, this replaces children of an element, not just its
	/// label.
	fn morph_text(&mut self, node: NodeId, text: &str, options: GlyphTransition);

	/// Commits an integer and rolls only changed decimal places. Equal digits
	/// match from the right, so `99 → 100` cannot reuse the wrong place.
	/// Rising values roll up and falling values roll down; signs enter/exit
	/// normally. Use tabular numerals in CSS to keep unchanged columns
	/// horizontally still.
	fn roll_number(&mut self, node: NodeId, value: i64, options: GlyphTransition);
}

impl DocumentGlyphEffects for Document {
	fn glyph_effects_active(&self, node: NodeId) -> bool {
		state(self)
			.and_then(|glyphs| glyphs.entries.get(&node))
			.is_some_and(|entry| {
				entry.timed()
					|| entry
						.motion
						.as_ref()
						.and_then(|motion| motion.css)
						.is_some_and(|css| {
							css.progress.is_some_and(|progress| progress < 1.0)
								&& self.anim().running().contains(&css.owner)
						})
			})
	}

	fn set_glyph_effects(&mut self, node: NodeId, effects: &[gfx::GlyphEffect]) {
		if !self.contains(node) {
			return;
		}
		if effects.is_empty() {
			self.clear_glyph_effects(node);
			return;
		}
		self.flush();
		let snapshot = self.capture_glyphs(node);
		let values = snapshot
			.clusters
			.iter()
			.map(|c| effects.get(c.first).copied().unwrap_or_default())
			.collect();
		update(self, |glyphs, doc| {
			glyphs.hold(doc, node, Entry { snapshot, values, motion: None });
			invalidate(doc, node);
		});
	}

	fn clear_glyph_effects(&mut self, node: NodeId) {
		update(self, |glyphs, doc| {
			if glyphs.entries.contains_key(&node) {
				glyphs.remove(node);
				if glyphs.css_nodes.contains(&node) {
					glyphs.css_dirty.insert(node);
				}
				invalidate(doc, node);
			}
		});
	}

	fn reveal_glyphs(&mut self, node: NodeId, options: GlyphReveal) {
		if !self.contains(node) {
			return;
		}
		self.clear_glyph_effects(node);
		if self.reduced_motion {
			return;
		}
		self.flush();
		let snapshot = self.capture_glyphs(node);
		start_glyph_motion(
			self,
			node,
			snapshot,
			options.duration_ms,
			options.stagger_ms,
			MotionKind::Reveal(options.from),
		);
	}

	fn morph_text(&mut self, node: NodeId, text: &str, options: GlyphTransition) {
		change_glyph_text(self, node, text, options, None);
	}

	fn roll_number(&mut self, node: NodeId, value: i64, options: GlyphTransition) {
		let previous = self.text_content(node).parse::<i64>().ok();
		let direction = if previous.is_some_and(|old| value < old) {
			-1.0
		} else {
			1.0
		};
		let mut buf = std::fmt::NumBuffer::new();
		change_glyph_text(self, node, value.format_into(&mut buf), options, Some(direction));
	}
}

/// The document's glyph effects; `None` without [`crate::Effects`] or while
/// one of their hooks runs.
fn state(doc: &Document) -> Option<&Glyphs> {
	doc.extension::<Glyphs>(*EXTENSION.get()?)
}

/// Runs `f` on the document's glyph effects ([`Document::with_extension`]).
fn update<R>(doc: &mut Document, f: impl FnOnce(&mut Glyphs, &mut Document) -> R) -> Option<R> {
	doc.with_extension::<Glyphs, R>(*EXTENSION.get()?, f)
}

/// Replaces `node`'s text with `value` and moves the clusters from what it
/// showed before; `numeric` rolls in that direction.
fn change_glyph_text(
	doc: &mut Document,
	node: NodeId,
	value: &str,
	options: GlyphTransition,
	numeric: Option<f32>,
) {
	if !doc.contains(node) || doc.text_content(node) == value {
		return;
	}
	doc.flush();
	let mut old = doc.capture_glyphs(node);
	let old_origin = doc.content_origin(old.anchor);
	let live_clusters = old.clusters.len();
	if let Some(glyphs) = state(doc) {
		// Retarget from the presentation, not the previous destination.
		let anchor = old.anchor;
		for cluster in &mut old.clusters {
			for (index, glyph) in cluster.glyphs.iter_mut().enumerate() {
				if let Some(entry) = glyphs.owner(doc, cluster.node)
					&& let Some(&ci) = entry
						.snapshot
						.lookup
						.get(&(cluster.node, cluster.source.start as u32))
				{
					let delta = doc.relative_origin(anchor, entry.snapshot.anchor);
					glyph.effect = entry
						.sample(ci, index, doc.now, [glyph.at[0] + delta[0], glyph.at[1] + delta[1]]);
				}
			}
		}
		// A retarget also keeps currently visible removed glyphs. They have
		// no live DOM source, so capture their current presentation
		// explicitly.
		if let Some(entry) = glyphs.entries.get(&node)
			&& let Some(motion) = &entry.motion
			&& let MotionKind::Morph { old: previous, used, offset, scale, blur, .. } = &motion.kind
		{
			for (ci, cluster) in previous.clusters.iter().enumerate() {
				if used[ci] {
					continue;
				}
				let t = motion.progress(&entry.snapshot, ci, doc.now);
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
	}
	doc.clear_glyph_effects(node);
	doc.commit_text(node, value);
	if doc.reduced_motion {
		return;
	}
	doc.flush();
	let snapshot = doc.capture_glyphs(node);
	let new_origin = doc.content_origin(snapshot.anchor);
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
	start_glyph_motion(
		doc,
		node,
		snapshot,
		options.duration_ms,
		options.stagger_ms,
		MotionKind::Morph { old, matched, used, offset, scale: [1.0; 2], blur: options.blur },
	);
}

/// Starts `kind` on `node`'s clusters `snapshot` at the document clock.
fn start_glyph_motion(
	doc: &mut Document,
	node: NodeId,
	snapshot: GlyphSnapshot,
	duration: f64,
	stagger: f64,
	kind: MotionKind,
) {
	let motion = Motion {
		start: doc.now,
		duration: millis(duration),
		stagger: millis(stagger),
		last: doc.now,
		kind,
		ghosts: RefCell::default(),
		css: None,
	};
	if motion.count(&snapshot) == 0 || motion.end(&snapshot) == 0.0 {
		return;
	}
	update(doc, |glyphs, doc| {
		glyphs.hold(doc, node, Entry { snapshot, values: Vec::new(), motion: Some(motion) });
		invalidate(doc, node);
	});
}

/// The nearest element at or above `node` selecting a text effect.
fn css_owner(doc: &Document, node: NodeId) -> Option<NodeId> {
	doc.inclusive_ancestors(node).find(|&id| {
		!doc.node(id).is_text() && text_effect(&doc.node(id).style().computed) != TextEffect::None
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
	let p = properties();
	let progress_p = props::progress();
	let n = doc.node(owner);
	let style = &n.style().computed;
	let width = n.layout().width;
	let mode = text_effect(style);
	let progress = style.number(progress_p).unwrap_or(1.0).clamp(0.0, 1.0);
	let controlled = mode == TextEffect::Reveal
		|| progress != 1.0
		|| n.anim().animates(progress_p)
		|| previous.is_some_and(|css| css.progress.is_some());
	let offset = match style.get(p.offset) {
		Value::LengthPair(lengths) => [
			lengths[0].resolve(&style.length_context(width)),
			lengths[1].resolve(&style.length_context(n.layout().height)),
		],
		_ => [0.0; 2],
	};
	let scale = match style.get(p.scale) {
		Value::NumberPair(values) => *values,
		_ => [1.0; 2],
	};
	let duration = match style.get(p.duration) {
		Value::Time(seconds) => f64::from(*seconds) * 1000.0,
		_ => 300.0,
	};
	CssMotion {
		owner,
		mode,
		progress: controlled.then_some(progress),
		stagger: style.number(p.stagger).unwrap_or(0.0).max(0.0),
		from: gfx::GlyphEffect {
			offset,
			scale,
			opacity: 0.0,
			blur: style.px(p.blur, width).max(0.0),
		},
		duration,
		layout: text_layout(doc, target),
		direction: previous.map_or(1.0, |css| css.direction),
	}
}

/// Fingerprint of what [`Document::capture_glyphs`] reads from layout for
/// `target`: its capture anchor, and each holder's box and paragraph
/// relative to that anchor. Where the anchor sits is left out, so moving an
/// ancestor (scrolling) keeps a capture valid and only an owner's own text
/// layout changing re-captures.
fn text_layout(doc: &Document, target: NodeId) -> u64 {
	let mut h = FxHasher::default();
	let first = layout::inline_layout(doc, target).map(|(holder, _)| holder);
	let anchor = if doc.node(target).layout().has_box {
		target
	} else {
		first.unwrap_or_else(|| {
			doc.inclusive_ancestors(target)
				.find(|&id| doc.node(id).layout().has_box)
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
/// [`Document::capture_glyphs`] order.
fn hash_holders(
	doc: &Document,
	h: &mut FxHasher,
	node: NodeId,
	anchor: NodeId,
	skip: Option<NodeId>,
) {
	let n = doc.node(node);
	let l = n.layout();
	if (l.inline.is_some() || !l.anonymous.is_empty()) && skip != Some(node) {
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
	let l = doc.node(holder).layout();
	holder.hash(h);
	let relative = doc.relative_origin(holder, anchor);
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

/// Configures `entry`'s motion from `css`.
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
/// owners ([`ElementExtension::replace_text`]). Only existing or candidate
/// owners resolve pending styles, leaving plain-text row fills batched even
/// when another part of the document uses CSS text effects.
fn css_set_text(doc: &mut Document, id: ExtensionId, node: NodeId, value: &str) -> bool {
	if !doc.contains(node) {
		return false;
	}
	let Some(glyphs) = doc.extension::<Glyphs>(id) else {
		return false;
	};
	// Initial DOM construction has no old presentation. Keep batched mounting
	// batched instead of restyling the tree for every newly-created label.
	let l = doc.node(node).layout();
	let has_layout = l.inline.is_some()
		|| !l.anonymous.is_empty()
		|| layout::inline_layout(doc, node).is_some()
		|| glyphs.css_nodes.contains(&node);
	if !has_layout {
		return false;
	}
	// Current styles need no resolution. Pending ones are resolved only on a
	// path that may hold an owner: the index reads live DOM features
	// (pending class changes included), and an existing owner resolves too,
	// its declaration may have gone.
	if doc.styles_pending(node) {
		let effect = properties().effect;
		if !doc.inclusive_ancestors(node).any(|ancestor| {
			glyphs.css_nodes.contains(&ancestor) || doc.may_declare_style(ancestor, effect)
		}) {
			return false;
		}
		#[cfg(test)]
		glyphs
			.forced_resolutions
			.set(glyphs.forced_resolutions.get() + 1);
		doc.resolve_pending_styles(node);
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
	change_glyph_text(
		doc,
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
	doc.with_extension::<Glyphs, _>(id, |glyphs, _| {
		if let Some(entry) = glyphs.entries.get_mut(&node) {
			let timed = entry.timed();
			apply_css(entry, config);
			if timed && !entry.timed() {
				glyphs.active -= 1;
			}
		}
	});
	true
}

/// Pairs new clusters with old ones showing the same text in the same
/// glyphs: from the right for numbers, first come first served otherwise.
fn match_clusters(
	old: &[GlyphCluster],
	new: &[GlyphCluster],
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

/// Whether `old` and `new` paint the same glyphs.
fn compatible(old: &GlyphCluster, new: &GlyphCluster) -> bool {
	old.glyphs.len() == new.glyphs.len()
		&& old
			.glyphs
			.iter()
			.zip(&new.glyphs)
			.all(|(a, b)| a.font == b.font && a.glyph.glyph == b.glyph.glyph && a.size == b.size)
}

/// Repaints `node` and its descendants: a parent effect changes glyphs in
/// independent child paint caches too.
fn invalidate(doc: &mut Document, node: NodeId) {
	if !doc.contains(node) {
		return;
	}
	doc.mark_repaint(node);
	for index in 0..doc.children(node).len() {
		let child = doc.children(node)[index];
		invalidate(doc, child);
	}
}

#[cfg(test)]
mod tests {
	use stencil_ui::Tag;

	use super::*;

	fn label(text: &str) -> (Document, NodeId) {
		<crate::Effects as stencil_ui::Plugin>::register();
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

	/// The document's glyph effects.
	fn glyphs(doc: &Document) -> &Glyphs {
		state(doc).expect("`Effects` registers glyph effects")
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
		let laid_out = doc.flush_times().laid_out;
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
		assert_eq!(doc.flush_times().laid_out, laid_out);
		let ordinary = gfx::Rect::new(0.0, 0.0, 100.0, 24.0);
		let captured = glyphs(&doc).ink_reach(&doc, node, ordinary);
		assert!(
			captured.w > ordinary.w && captured.h > ordinary.h,
			"snapshot cropping includes transformed and blurred ink"
		);
		assert!(!doc.needs_flush());
		let entry = &glyphs(&doc).entries[&node];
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
		let sample = |doc: &Document| glyphs(doc).entries[&node].sample(0, 0, doc.now, [0.0; 2]);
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
		let entry = &glyphs(&doc).entries[&node];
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
		assert!(glyphs(&doc).anchors_inline(&doc, node), "empty final text still paints old exits");
		assert_eq!(doc.text_content(node), "");
		doc.clear_glyph_effects(node);
		assert!(!glyphs(&doc).anchors_inline(&doc, node));
	}

	#[test]
	fn numeric_roll_matches_decimal_places_and_direction() {
		let (mut doc, node) = label("109");
		doc.roll_number(node, 119, GlyphTransition { stagger_ms: 0.0, ..Default::default() });
		let entry = &glyphs(&doc).entries[&node];
		let MotionKind::Morph { matched, offset, .. } = &entry.motion.as_ref().unwrap().kind else {
			panic!("roll expected");
		};
		assert_eq!(matched, &[Some(0), None, Some(2)]);
		assert!(offset[1] > 0.0);
		doc.roll_number(node, 99, GlyphTransition::default());
		let entry = &glyphs(&doc).entries[&node];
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
		let opacity = |doc: &Document| glyphs(doc).owner(doc, text).unwrap().values[0].opacity;
		assert_eq!(opacity(&doc), 0.25);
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
		assert_eq!(opacity(&doc), 0.75);
		doc.clear_glyph_effects(child);
		assert_eq!(opacity(&doc), 0.25);
		doc.reveal_glyphs(child, GlyphReveal::default());
		assert!(glyphs(&doc).active != 0);
		doc.remove(child);
		assert_eq!(glyphs(&doc).active, 0);
		assert!(!doc.glyph_effects_active(child));
	}

	#[test]
	fn ordinary_text_mutation_cancels_old_shaped_slot_maps() {
		let (mut doc, node) = label("before");
		doc.reveal_glyphs(node, GlyphReveal::default());
		doc.set_text(node, "unrelated");
		assert!(!doc.glyph_effects_active(node));
		assert!(glyphs(&doc).entries.is_empty());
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
		let shaped = doc.flush_times().laid_out;
		let generation = doc.structure_generation();
		let captured = glyphs(&doc).entries[&node].snapshot.clusters.as_ptr();
		let text = glyphs(&doc).entries[&node].snapshot.clusters[0].node;
		let shaped_glyphs = |doc: &Document| {
			layout::inline_layout(doc, text).unwrap().1.paragraph.lines[0].runs[0]
				.glyphs
				.as_ptr()
		};
		let original = shaped_glyphs(&doc);
		let first = |doc: &Document, cluster| {
			let entry = &glyphs(doc).entries[&node];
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
		assert_eq!(doc.flush_times().laid_out, shaped);
		assert_eq!(
			glyphs(&doc).entries[&node].snapshot.clusters.as_ptr(),
			captured,
			"progress changes reuse the captured cluster map"
		);
		assert_eq!(
			shaped_glyphs(&doc),
			original,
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
			!glyphs(&doc).entries[&node].enabled(),
			"finished reveal returns to static glyph emission"
		);
	}

	#[test]
	fn plain_text_fill_leaves_styles_batched_with_unrelated_css_owner() {
		let (mut doc, parent) = label("");
		assert!(
			doc.add_sheet(
				"fill.css",
				r"
			.numeric { -stencil-text-effect: numeric }
			.changed { opacity: .5 }
		"
			)
			.is_empty()
		);
		let numeric = doc.create(Tag::Div);
		doc.append(parent, numeric);
		doc.add_class(numeric, "numeric");
		doc.set_text(numeric, "1");
		let rows: Vec<_> = (0..32)
			.map(|_| {
				let row = doc.create(Tag::Div);
				doc.append(parent, row);
				doc.set_text(row, "before");
				row
			})
			.collect();
		doc.flush();
		assert!(glyphs(&doc).css_nodes.contains(&numeric));
		glyphs(&doc).forced_resolutions.set(0);
		for &row in &rows {
			doc.add_class(row, "changed");
			doc.set_text(row, "after");
			assert_eq!(doc.node(row).style().computed.number(Property::Opacity), Some(1.0));
		}
		assert_eq!(glyphs(&doc).forced_resolutions.get(), 0, "32 plain rows stay batched");
		doc.flush();
		for row in rows {
			assert_eq!(doc.node(row).style().computed.number(Property::Opacity), Some(0.5));
			assert_eq!(doc.text_content(row), "after");
		}
	}

	#[test]
	fn pending_parent_class_creates_css_morph_owner() {
		let (mut doc, parent) = label("");
		assert!(
			doc.add_sheet(
				"parent-morph.css",
				r"
			.enabled > * { -stencil-text-effect: morph; -stencil-text-duration: 100ms }
		"
			)
			.is_empty()
		);
		let node = doc.create(Tag::Div);
		doc.append(parent, node);
		doc.set_text(node, "cab!");
		doc.flush();
		assert!(!glyphs(&doc).css_nodes.contains(&node));
		glyphs(&doc).forced_resolutions.set(0);
		doc.add_class(parent, "enabled");
		doc.set_text(node, "abc");
		assert_eq!(glyphs(&doc).forced_resolutions.get(), 1);
		assert!(doc.glyph_effects_active(node));
		let entry = &glyphs(&doc).entries[&node];
		let MotionKind::Morph { old, used, matched, .. } = &entry.motion.as_ref().unwrap().kind
		else {
			panic!("CSS morph expected after pending parent class change");
		};
		assert_eq!(matched, &[Some(1), Some(2), Some(0)]);
		assert_eq!(used, &[true, true, true, false]);
		assert_eq!(old.clusters[3].text, "!");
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
		let entry = &glyphs(&doc).entries[&node];
		let MotionKind::Morph { used, matched, scale, .. } = &entry.motion.as_ref().unwrap().kind
		else {
			panic!("CSS morph expected");
		};
		assert!(matched.iter().all(Option::is_some));
		assert_eq!(used.iter().filter(|&&used| !used).count(), 1);
		assert_eq!(*scale, [0.75, 1.25]);
		doc.update(50.0);
		let entry = &glyphs(&doc).entries[&node];
		let glyph = &entry.snapshot.clusters[0].glyphs[0];
		let effect = entry.sample(0, 0, doc.now, glyph.at);
		assert_eq!(effect.opacity, 1.0);
		assert!(effect.offset[0].abs() > 1.0, "shared characters move rather than fade");
		doc.remove_class(node, "morph");
		doc.flush();
		assert!(!glyphs(&doc).entries.contains_key(&node), "removing CSS releases old glyphs");
		doc.set_text(node, "109");
		doc.flush();
		doc.add_class(node, "numeric");
		doc.set_text(node, "119");
		let entry = &glyphs(&doc).entries[&node];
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
			let snapshot = &glyphs(doc).entries[&node].snapshot;
			(snapshot.clusters.as_ptr(), snapshot.clusters[1].glyphs[0].at)
		};
		let (clusters, at) = captured(&doc);
		let (epoch, before) = (glyphs(&doc).layout_epoch, doc.layout_origin(node));
		doc.set_style(wrapper, "padding-top:40px");
		doc.flush();
		assert_ne!(glyphs(&doc).layout_epoch, epoch);
		assert_ne!(doc.layout_origin(node), before, "the owner moved");
		assert_eq!(captured(&doc), (clusters, at), "moving an ancestor keeps the capture");
		doc.set_style(node, style(300));
		doc.flush();
		let (resized, resized_at) = captured(&doc);
		assert_ne!(resized, clusters, "a resized owner re-captures");
		assert!((resized_at[0] - at[0] - 100.0).abs() < 0.01);
		doc.set_text(node, "14");
		assert_eq!(glyphs(&doc).entries[&node].snapshot.clusters[1].text, "4");
	}

	#[test]
	fn pending_inline_css_morph_captures_boxless_descendants() {
		for replace_style in [false, true] {
			let (mut doc, parent) = label("");
			let child = doc.create(Tag::Span);
			doc.append(parent, child);
			doc.append_text(child, "cab!");
			doc.flush();
			if replace_style {
				doc.set_style(child, "-stencil-text-effect:morph;-stencil-text-duration:100ms");
			} else {
				doc.style(child).text(effect_property(), "morph");
				doc.style(child).text(duration_property(), "100ms");
			}
			doc.set_text(child, "abc");
			let entry = &glyphs(&doc).entries[&child];
			let MotionKind::Morph { old, matched, used, .. } = &entry.motion.as_ref().unwrap().kind
			else {
				panic!("inline CSS morph expected");
			};
			assert_eq!(entry.snapshot.anchor, parent);
			assert_eq!(matched, &[Some(1), Some(2), Some(0)]);
			assert_eq!(used, &[true, true, true, false]);
			assert_eq!(old.clusters[3].text, "!");
			assert_eq!(doc.text_content(child), "abc");
			doc.style(child).clear(effect_property());
			doc.flush();
			assert!(!glyphs(&doc).entries.contains_key(&child));
		}
	}

	#[test]
	fn css_progress_scrubs_reveal_and_releases_canceled_owner() {
		let (mut doc, node) = label("A long shaped string");
		doc.style(node).text(effect_property(), "reveal");
		doc.style(node).text(props::progress(), "0");
		doc.style(node).text(stagger_property(), ".5");
		doc.flush();
		assert!(glyphs(&doc).entries[&node].enabled());
		doc.style(node).text(props::progress(), "1");
		doc.flush();
		let entry = &glyphs(&doc).entries[&node];
		for (ci, cluster) in entry.snapshot.clusters.iter().enumerate() {
			assert_eq!(
				entry.sample(ci, 0, doc.now, cluster.glyphs[0].at).opacity,
				1.0,
				"long stagger still finishes every cluster at one"
			);
		}
		doc.remove(node);
		assert!(glyphs(&doc).css_nodes.is_empty());
		assert!(glyphs(&doc).entries.is_empty());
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
		assert!(glyphs(&doc).entries.is_empty());
		doc.set_reduced_motion(true);
		doc.roll_number(node, 42, GlyphTransition::default());
		assert_eq!(doc.text_content(node), "42");
		assert_eq!(glyphs(&doc).active, 0);
		doc.reveal_glyphs(node, GlyphReveal::default());
		assert_eq!(glyphs(&doc).active, 0);
	}

	#[test]
	fn culling_reach_follows_tree_and_owner_changes() {
		let (mut doc, parent) = label("");
		let body = doc.body();
		let child = doc.create(Tag::Span);
		doc.append(parent, child);
		let text = doc.append_text(child, "ab");
		doc.set_glyph_effects(parent, &[gfx::GlyphEffect { opacity: 0.5, ..Default::default() }]);
		let affects = |doc: &Document, node| glyphs(doc).affects_subtree(doc, node);
		assert!(affects(&doc, text));
		assert!(affects(&doc, body), "an owner's ancestors keep its displaced ink");
		// Nodes joining and leaving the owner after the answers were built.
		let late = doc.append_text(child, "c");
		assert!(affects(&doc, late));
		doc.append(body, late);
		assert!(!affects(&doc, late));
		// A CSS owner finishing and restarting in place.
		doc.clear_glyph_effects(parent);
		doc.style(child).text(effect_property(), "reveal");
		doc.style(child).text(props::progress(), "0");
		doc.flush();
		assert!(affects(&doc, body));
		doc.style(child).text(props::progress(), "1");
		doc.flush();
		assert!(glyphs(&doc).entries.contains_key(&child));
		assert!(!affects(&doc, body), "a finished reveal is culled normally");
		doc.style(child).text(props::progress(), "0");
		doc.flush();
		assert!(affects(&doc, body));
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
		let grows = |doc: &Document, node| glyphs(doc).ink_reach(doc, node, base) != base;
		assert!(grows(&doc, body), "an owner below widens its ancestors");
		assert!(grows(&doc, moved), "an owner above widens text that travels");
		assert!(!grows(&doc, still), "but not text whose glyphs stay");
		assert!(!grows(&doc, other));
		doc.append(other, moved);
		assert!(!grows(&doc, moved), "text moved out from under its owner");
		assert!(grows(&doc, body));
	}
}
