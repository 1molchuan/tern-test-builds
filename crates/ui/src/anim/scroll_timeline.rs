//! Scroll-driven animations (Scroll-driven Animations 1): CSS animations
//! whose `animation-timeline` is a scroll progress timeline run at the local
//! time their source's scroll position gives them, not with time.
//!
//! - `scroll-timeline-name: --x` on a scroll container names a timeline that
//!   follows its scroll position along `scroll-timeline-axis` (`block`
//!   default), visible to the element and its descendants. `timeline-scope:
//!   --x` (or `all`) on an ancestor lets every element of that ancestor's
//!   subtree see the one a rendered descendant names; with several there, the
//!   name is inactive, as in CSS. An element's own or an ancestor's name wins
//!   over a scope further up.
//! - `scroll([nearest | root | self] [block | inline | x | y])` follows the
//!   nearest ancestor scroll container, the root's (`<html>`, else `<body>`) or
//!   the element's own.
//! - `animation-range` sets the scroll offsets of progress 0 and 1 (`normal`:
//!   the scroll range's ends; percentages of the scroll range).
//!
//! Progress maps onto the effect's whole active interval, delay included;
//! an animation without a duration (`0s`) runs over
//! [`super::keyframes::SCROLL_SPAN_MS`]. Outside the range the effect is
//! before or after its active interval, so `animation-fill-mode` decides
//! what shows (`both` holds the ends). A timeline whose source is not a
//! rendered scroll container, or has nothing to scroll along its axis, is
//! inactive: the effect applies nothing. `animation-play-state: paused`
//! holds the effect where the scroll had it.
//!
//! Time never advances these effects ([`super::effect::Effect::running`] is
//! false), so they ask for no frames and fire no `animationend`: a scroll
//! position changing while any runs makes the next frame flush
//! ([`scrolled`]), [`sync`] moves them after each layout of a flush, and the
//! flush restyles what moved in the same frame. Shots are deterministic: the
//! scroll position alone sets them.
//!
//! A view that scrolls by itself rather than through an element's scroll
//! offset (a terminal grid's scrollback) reports its position on an element
//! ([`Document::set_timeline_scroll`]); that element then is a scroll
//! container to timelines, at that position.

use stencil_hash::HashMap;

use super::{effect::ScrollLink, refresh, slots, timing::Timing};
use crate::{
	ComputedStyle, Document, NodeId,
	css::{Keyword, LengthContext, Property, ScrollAxis, Scroller, Timeline, Value},
};

/// Cached scroll-timeline resolution and last-sampled scroll inputs for one
/// scroll-driven effect on a linked node.
#[derive(Clone, Debug)]
struct CachedLink {
	/// Effect id (`Effect::id`).
	effect_id:     u64,
	/// `NodeAnim::tracks_epoch` when this entry was recorded; bumps on every
	/// style/animation change of the linked node (timeline, range, timing,
	/// play-state).
	tracks_epoch:  u64,
	/// `Cache::resolve_epoch` when `source` was resolved.
	resolve_epoch: u64,
	/// `Document::structure_generation` when `source` was resolved (covers DOM
	/// insert/remove/reparent, `overflow`, and `layout.has_box` changes).
	structure_gen: u64,
	/// Resolved `(source, axis)` for the link's timeline, or `None` while
	/// inactive (no matching/unambiguous rendered scroll container).
	source:        Option<(NodeId, usize)>,
	/// Last `(offset, max)` of `source` along `axis` used to compute
	/// `link.local`, or `None` if not yet evaluated or inactive.
	last_position: Option<(f32, f32)>,
}

/// Snapshot of the document epochs at the end of a clean [`sync`] pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SyncStamp {
	/// `Document::structure_generation()` (DOM, layout, `has_box`, `max_scroll`,
	/// overflow and most styles).
	structure_gen: u64,
	/// `Document::scroll_epoch` (any DOM scroll container offset change).
	scroll_epoch:  u64,
	/// `Cache::resolve_epoch` (`scroll-timeline-name`/`-axis`, `timeline-scope`,
	/// `set_timeline_scroll` membership).
	resolve_epoch: u64,
	/// `Cache::source_epoch` (`set_timeline_scroll` position changes).
	source_epoch:  u64,
	/// `Cache::link_epoch` (any linked node's animation/timeline/play-state
	/// changed via `restyled` or a new linked node was added).
	link_epoch:    u64,
	/// Number of entries in `AnimState::linked`.
	linked_len:    usize,
}

/// Document-wide cache for [`sync`]: keeps resolved `(source, axis)` per
/// scroll-driven effect across frames and skips [`sync`] entirely when no
/// input it depends on changed.
#[derive(Default)]
pub(super) struct Cache {
	/// Bumped when any element's `scroll-timeline-name`,
	/// `scroll-timeline-axis`, `timeline-scope`, or `sources` membership
	/// changes.
	resolve_epoch: u64,
	/// Bumped when any [`Document::set_timeline_scroll`] value changes.
	source_epoch:  u64,
	/// Bumped when any linked node is restyled (covering `animation-timeline`,
	/// `animation-range`, `animation-play-state`, timing, etc.).
	link_epoch:    u64,
	/// Last clean [`sync`] stamp; `None` forces the next [`sync`] to run.
	last_sync:     Option<SyncStamp>,
	/// Cached link state per linked node (indexed by `NodeId`).
	entries:       HashMap<NodeId, Vec<CachedLink>>,
	/// Reused scratch buffer for `sync`.
	moved:         Vec<(usize, Option<f64>)>,
}

impl Cache {
	/// Drops cached link entries for a freed or unlinked node.
	pub(super) fn forget(&mut self, node: NodeId) {
		self.entries.remove(&node);
		self.last_sync = None;
	}

	/// Invalidates all cached timeline resolutions (a named timeline, axis,
	/// scope, or `sources` membership changed).
	pub(super) fn invalidate_resolution(&mut self) {
		self.resolve_epoch = self.resolve_epoch.wrapping_add(1);
		self.last_sync = None;
	}

	/// Invalidates both timeline resolutions and `sources` positions (e.g. a
	/// node in `sources` was freed or added/removed).
	pub(super) fn invalidate_source_set(&mut self) {
		self.resolve_epoch = self.resolve_epoch.wrapping_add(1);
		self.source_epoch = self.source_epoch.wrapping_add(1);
		self.last_sync = None;
	}

	/// Notes that a `sources` position changed without changing membership.
	fn note_source_scroll(&mut self) {
		self.source_epoch = self.source_epoch.wrapping_add(1);
		self.last_sync = None;
	}

	/// Notes that a linked node's own animation/timeline state may have changed.
	fn note_link_change(&mut self) {
		self.link_epoch = self.link_epoch.wrapping_add(1);
		self.last_sync = None;
	}
}

/// Whether `old` and `new` differ in any scroll-timeline declaration property
/// (`scroll-timeline-name`, `scroll-timeline-axis`, `timeline-scope`). These
/// properties have `Invalidation::None`, so changing them does not bump
/// `Document::structure_generation()`.
fn timeline_decl_changed(old: Option<&ComputedStyle>, new: &ComputedStyle) -> bool {
	let Some(old) = old else {
		return !new.is(Property::ScrollTimelineName, Keyword::None)
			|| !new.is(Property::TimelineScope, Keyword::None);
	};
	old.get(Property::ScrollTimelineName) != new.get(Property::ScrollTimelineName)
		|| old.get(Property::ScrollTimelineAxis) != new.get(Property::ScrollTimelineAxis)
		|| old.get(Property::TimelineScope) != new.get(Property::TimelineScope)
}

/// Notes whether element `node`'s new base `style` names scroll timelines
/// (`scroll-timeline-name`), so [`named_source`] finds it, and invalidates
/// cached scroll-timeline resolutions when timeline declarations or a linked
/// node's own animation properties change.
pub(super) fn restyled(
	doc: &mut Document,
	node: NodeId,
	old: Option<&ComputedStyle>,
	style: &ComputedStyle,
) {
	let names = !style.is(Property::ScrollTimelineName, Keyword::None);
	let decl_changed = timeline_decl_changed(old, style);
	let Some(n) = doc.nodes.get_mut(node) else {
		return;
	};
	let linked = n.anim.linked;
	if n.anim.named != names {
		n.anim.named = names;
		if names {
			doc.anim.named.push(node);
		} else {
			doc.anim.named.retain(|&n| n != node);
		}
	}
	if decl_changed {
		doc.anim.scroll_cache.invalidate_resolution();
	}
	if linked || !style.is(Property::AnimationTimeline, Keyword::Auto) {
		doc.anim.scroll_cache.note_link_change();
	}
}

/// A scroll position changed: while effects run on scroll timelines, the
/// next frame flushes to move them.
pub const fn scrolled(doc: &mut Document) {
	if !doc.anim.linked.is_empty() {
		doc.anim.scroll_due = true;
	}
}

impl Document {
	/// Reports the scroll position of a view that scrolls by itself, not
	/// through an element's scroll offset (a terminal grid's scrollback,
	/// a canvas), on `node`: `(offset, max)` in CSS px per `[x, y]` axis
	/// (`max` 0 on an axis with nothing to scroll). Scroll timelines
	/// (`scroll-timeline-name` on `node`, `scroll()` below it) then follow
	/// it as they follow a scroll container's offset. `None` gives `node`
	/// back its own scroll offset. Cheap when unchanged; call it whenever
	/// the view moves or its content grows.
	pub fn set_timeline_scroll(
		&mut self,
		node: NodeId,
		scroll: Option<(crate::gfx::Vec2, crate::gfx::Vec2)>,
	) {
		if !self.contains(node) {
			return;
		}
		let old = match scroll {
			Some(position) => self.anim.sources.insert(node, position),
			None => self.anim.sources.remove(&node),
		};
		if old != scroll {
			if old.is_some() != scroll.is_some() {
				self.anim.scroll_cache.invalidate_source_set();
			} else {
				self.anim.scroll_cache.note_source_scroll();
			}
			scrolled(self);
		}
	}
}

/// Moves every scroll-driven effect to the local time its timeline's scroll
/// position gives it, refreshing the overlays that changed (a paint-only
/// change repaints in place, others mark the node for restyle). Returns
/// whether any overlay changed. Reads current layout: the flush calls it
/// after each layout.
pub fn sync(doc: &mut Document) -> bool {
	doc.anim.scroll_due = false;
	if doc.anim.linked.is_empty() {
		doc.anim.scroll_cache.last_sync = None;
		return false;
	}
	let structure_gen = doc.structure_generation();
	let resolve_epoch = doc.anim.scroll_cache.resolve_epoch;
	let stamp = SyncStamp {
		structure_gen,
		scroll_epoch: doc.scroll_epoch,
		resolve_epoch,
		source_epoch: doc.anim.scroll_cache.source_epoch,
		link_epoch: doc.anim.scroll_cache.link_epoch,
		linked_len: doc.anim.linked.len(),
	};
	if doc.anim.scroll_cache.last_sync == Some(stamp) {
		return false;
	}

	let now = doc.now;
	let mut changed = false;
	let mut any_suspended = false;
	let mut moved = std::mem::take(&mut doc.anim.scroll_cache.moved);
	let mut entries = std::mem::take(&mut doc.anim.scroll_cache.entries);
	let mut linked = std::mem::take(&mut doc.anim.linked);
	linked.retain(|&node| {
		let Some(n) = doc.nodes.get(node) else {
			entries.remove(&node);
			return false;
		};
		moved.clear();
		let tracks_epoch = n.anim.tracks_epoch;
		let cached = entries.entry(node).or_default();
		let mut any = false;
		let mut slot = 0usize;
		for (i, effect) in n.anim.effects.iter().enumerate() {
			let Some(link) = effect.scroll.as_deref() else {
				continue;
			};
			any = true;
			let entry = if slot < cached.len() && cached[slot].effect_id == effect.id {
				&mut cached[slot]
			} else {
				let fresh = CachedLink {
					effect_id:     effect.id,
					tracks_epoch:  tracks_epoch.wrapping_sub(1),
					resolve_epoch: resolve_epoch.wrapping_sub(1),
					structure_gen: structure_gen.wrapping_sub(1),
					source:        None,
					last_position: None,
				};
				if slot < cached.len() {
					cached[slot] = fresh;
				} else {
					cached.push(fresh);
				}
				&mut cached[slot]
			};
			slot += 1;

			if effect.paused || effect.canceled {
				// While paused/canceled, `local` stays frozen; clear
				// `last_position` and do not stamp a full skip so an API
				// `anim_play` (which does not restyle) immediately resumes.
				any_suspended = true;
				entry.last_position = None;
				continue;
			}

			let own_changed = entry.tracks_epoch != tracks_epoch;
			if own_changed
				|| entry.resolve_epoch != resolve_epoch
				|| entry.structure_gen != structure_gen
			{
				entry.source = source(doc, node, &link.timeline);
				entry.tracks_epoch = tracks_epoch;
				entry.resolve_epoch = resolve_epoch;
				entry.structure_gen = structure_gen;
				entry.last_position = None;
			}

			let local = match entry.source {
				None => {
					entry.last_position = None;
					None
				},
				Some((src, axis)) => {
					let (offset, max) = source_position(doc, src, axis);
					if !own_changed && entry.last_position == Some((offset, max)) {
						continue;
					}
					entry.last_position = Some((offset, max));
					local_time_at(offset, max, link, &effect.timing)
				},
			};
			if local != link.local {
				moved.push((i, local));
			}
		}
		cached.truncate(slot);
		if !any {
			entries.remove(&node);
			doc.nodes[node].anim.linked = false;
			return false;
		}
		if moved.is_empty() {
			return true;
		}
		let anim = &mut doc.nodes[node].anim;
		for &(i, local) in &moved {
			if let Some(link) = anim.effects[i].scroll.as_deref_mut() {
				link.local = local;
			}
		}
		let result = refresh(&mut doc.nodes, &mut doc.anim, now, node, None);
		changed |= result.changed;
		slots::refreshed(doc, node, result);
		true
	});
	linked.append(&mut doc.anim.linked);
	doc.anim.linked = linked;
	doc.anim.scroll_cache.entries = entries;
	doc.anim.scroll_cache.moved = moved;
	doc.anim.scroll_cache.last_sync = if changed || any_suspended {
		None
	} else {
		Some(SyncStamp {
			structure_gen: doc.structure_generation(),
			scroll_epoch:  doc.scroll_epoch,
			resolve_epoch: doc.anim.scroll_cache.resolve_epoch,
			source_epoch:  doc.anim.scroll_cache.source_epoch,
			link_epoch:    doc.anim.scroll_cache.link_epoch,
			linked_len:    doc.anim.linked.len(),
		})
	};
	changed
}

/// Current `(offset, max)` of scroll container `source` along `axis`.
fn source_position(doc: &Document, source: NodeId, axis: usize) -> (f32, f32) {
	doc.anim.sources.get(&source).map_or_else(
		|| (doc.node(source).scroll[axis], doc.max_scroll(source)[axis]),
		|(offset, max)| (offset[axis], max[axis]),
	)
}

/// The local time (ms) `link` gives an effect with `timing` at scroll
/// position `(offset, max)`; `None` while the scroll range is empty.
fn local_time_at(offset: f32, max: f32, link: &ScrollLink, timing: &Timing) -> Option<f64> {
	if max <= 0.0 {
		return None;
	}
	let cx = LengthContext { percent_base: max, ..LengthContext::default() };
	let start = link.range[0].as_ref().map_or(0.0, |l| l.resolve(&cx));
	let end = link.range[1].as_ref().map_or(max, |l| l.resolve(&cx));
	Some(progress(offset, start, end) * span(timing))
}

/// Timeline progress at scroll `offset` through the range `start..end`: 0
/// at its start, 1 at its end, beyond them outside it. An empty (or
/// inverted) range puts offsets before its start before it and the rest
/// after it.
pub fn progress(offset: f32, start: f32, end: f32) -> f64 {
	let (offset, start, end) = (f64::from(offset), f64::from(start), f64::from(end));
	if end > start {
		(offset - start) / (end - start)
	} else if offset < start {
		f64::NEG_INFINITY
	} else {
		f64::INFINITY
	}
}

/// The local time (ms) progress 1 maps to: the end of the active interval,
/// or of the first iteration when the interval is endless or empty.
pub fn span(timing: &Timing) -> f64 {
	let end = timing.end_time();
	if end.is_finite() && end > 0.0 {
		end
	} else {
		timing.duration.max(0.0)
	}
}

/// The scroll container `timeline` follows for element `node`, with the
/// axis (index into `[x, y]`); `None` while it has no rendered scroll
/// container.
fn source(doc: &Document, node: NodeId, timeline: &Timeline) -> Option<(NodeId, usize)> {
	let (source, axis) = match timeline {
		Timeline::Auto | Timeline::None => return None,
		Timeline::Named(name) => named_source(doc, node, name)?,
		Timeline::Scroll(scroller, axis) => {
			let source = match scroller {
				Scroller::Nearest => doc
					.inclusive_ancestors(node)
					.skip(1)
					.find(|&n| scrolls(doc, n))?,
				Scroller::Root => {
					let root = doc.root();
					if scrolls(doc, root) { root } else { doc.body() }
				},
				Scroller::Itself => node,
			};
			(source, axis.index())
		},
	};
	scrolls(doc, source).then_some((source, axis))
}

/// The element whose `scroll-timeline-name` declares `name` as element
/// `node` sees it, with the axis it declares: `node` or its nearest
/// ancestor naming it, unless an ancestor below that one scopes the name
/// (`timeline-scope`): then the one rendered element of the scoping
/// ancestor's subtree naming it (none with several).
fn named_source(doc: &Document, node: NodeId, name: &str) -> Option<(NodeId, usize)> {
	for at in doc.inclusive_ancestors(node) {
		if let Some(axis) = names(doc, at, name) {
			return Some((at, axis));
		}
		if scopes(doc, at, name) {
			let mut found = doc
				.anim
				.named
				.iter()
				.copied()
				.filter(|&c| {
					c != at
						&& doc.contains(c)
						&& doc.node(c).layout.has_box
						&& doc.inclusive_ancestors(c).any(|a| a == at)
				})
				.filter_map(|c| Some((c, names(doc, c, name)?)));
			let first = found.next()?;
			return found.next().is_none().then_some(first);
		}
	}
	None
}

/// The axis (index into `[x, y]`) of the scroll timeline `name` that
/// `node` declares, if it does.
fn names(doc: &Document, node: NodeId, name: &str) -> Option<usize> {
	let style = &doc.node(node).style.computed;
	let Value::Idents(list) = style.get(Property::ScrollTimelineName) else {
		return None;
	};
	let i = list.iter().position(|n| n == name)?;
	let axis = match style.get(Property::ScrollTimelineAxis) {
		Value::Keywords(axes) if !axes.is_empty() => ScrollAxis::from_keyword(axes[i % axes.len()]),
		_ => None,
	};
	Some(axis.unwrap_or_default().index())
}

/// Whether `node`'s `timeline-scope` hoists the timeline `name` from its
/// subtree.
fn scopes(doc: &Document, node: NodeId, name: &str) -> bool {
	match doc.node(node).style.computed.get(Property::TimelineScope) {
		Value::Keyword(Keyword::All) => true,
		Value::Idents(list) => list.iter().any(|n| n == name),
		_ => false,
	}
}

/// Whether `node` is a scroll container a timeline can follow: rendered,
/// with `overflow` other than `visible`/`clip` on an axis, or reporting a
/// scroll position of its own ([`Document::set_timeline_scroll`]).
fn scrolls(doc: &Document, node: NodeId) -> bool {
	doc.anim.sources.contains_key(&node) || crate::input::scroll::programmatic_scroller(doc, node)
}

#[cfg(test)]
mod tests {
	use crate::{
		Document, NodeId, ScrollBehavior, Tag,
		css::{Property, Value},
	};

	fn opacity(doc: &Document, node: NodeId) -> Option<f32> {
		match doc.node(node).style.computed.get(Property::Opacity) {
			Value::Number(v) => Some(*v),
			_ => None,
		}
	}

	fn div(doc: &mut Document, parent: NodeId, class: &str) -> NodeId {
		let node = doc.create(Tag::Div);
		for c in class.split_whitespace() {
			doc.add_class(node, c);
		}
		doc.append(parent, node);
		node
	}

	#[test]
	fn scroll_timeline_cache_invalidates_when_nearer_ancestor_gains_name_or_node_moves() {
		let mut doc = Document::new();
		#[expect(clippy::literal_string_with_formatting_args, reason = "CSS braces")]
		let errors = doc.add_sheet(
			"cache.css",
			"html,body{margin:0}.s{height:100px;overflow-y:auto}.c{height:400px}.\
			 named{scroll-timeline-name:--t}@keyframes \
			 fade{from{opacity:0}to{opacity:1}}.bar{height:10px;animation:fade linear \
			 both;animation-timeline:--t;animation-range:0 100px}",
		);
		assert!(errors.is_empty(), "{errors:?}");

		let body = doc.body();
		// Outer scroller names `--t`; inner scroller sits inside it without
		// naming `--t` yet.
		let outer = div(&mut doc, body, "s named");
		let inner = div(&mut doc, outer, "s");
		let bar = div(&mut doc, inner, "bar");
		div(&mut doc, inner, "c");
		div(&mut doc, outer, "c");

		// A separate sibling scroller also naming `--t`, scrolled to 80px.
		let other = div(&mut doc, body, "s named");
		div(&mut doc, other, "c");

		doc.update(0.0);
		doc.scroll_to(outer, 0.0, 20.0, ScrollBehavior::Instant);
		doc.scroll_to(inner, 0.0, 60.0, ScrollBehavior::Instant);
		doc.scroll_to(other, 0.0, 80.0, ScrollBehavior::Instant);
		doc.update(16.0);
		assert!((opacity(&doc, bar).unwrap() - 0.2).abs() < 1e-3, "resolved to outer (20/100)");

		// (a) Nearer ancestor `inner` gains `scroll-timeline-name: --t`
		// (Invalidation::None).
		doc.add_class(inner, "named");
		doc.update(32.0);
		assert!(
			(opacity(&doc, bar).unwrap() - 0.6).abs() < 1e-3,
			"nearer ancestor gaining the timeline name must invalidate the cached source"
		);

		// (b) Moving `bar` under `other` (reparenting) must resolve to `other`
		// (80/100).
		doc.detach(bar);
		doc.append(other, bar);
		doc.update(48.0);
		assert!(
			(opacity(&doc, bar).unwrap() - 0.8).abs() < 1e-3,
			"moving the linked node under another named ancestor must resolve to the new source"
		);

		// Removing `other`'s timeline name must make `bar` inactive (base opacity
		// 1.0).
		doc.remove_class(other, "named");
		doc.update(64.0);
		assert!(
			(opacity(&doc, bar).unwrap() - 1.0).abs() < 1e-3,
			"removing the ancestor's timeline name must invalidate the cached source"
		);
	}
}
