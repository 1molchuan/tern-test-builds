//! Select inline or retained ink from the completed frame's recordings.
//! Count each canvas once, not once per reference to the canvas: a pane
//! composited twice still rasterizes its own contents only once. The graph
//! walk reads fragment-reference indexes, never the DOM or ordinary ink.

use super::*;

#[derive(Debug, Default)]
pub(in crate::canvas) struct RepeatPlan {
	/// Only the last render graph is retained, whether window or side render.
	stamp:     u64,
	dirty:     bool,
	published: usize,
	/// A rebuilt root with the same direct placements and references can
	/// keep every pane's choice without visiting the rest of the graph.
	root_refs: Vec<Weak<Fragment>>,
	root_ink:  Vec<FragmentId>,
	reachable: HashSet<FragmentId>,
	shared:    HashSet<FragmentId>,
	root:      Option<Arc<Scene>>,
	panes:     HashMap<FragmentId, Arc<Fragment>>,
}

impl RepeatPlan {
	pub(super) fn pane(&self, source: &Arc<Fragment>) -> Option<&Arc<Fragment>> {
		self
			.panes
			.get(&source.id)
			.filter(|pane| pane.version == source.version)
	}

	pub(super) fn active(&self) -> Option<&Self> {
		(!self.panes.is_empty()).then_some(self)
	}

	pub(super) fn published(
		&mut self,
		id: FragmentId,
		old: Option<&Fragment>,
		new: Option<&Fragment>,
	) {
		let draws =
			|f: Option<&Fragment>| usize::from(f.is_some_and(|f| f.scene.has_repeat_drawings()));
		self.published = self.published - draws(old) + draws(new);
		if self.reachable.contains(&id) {
			if new.is_some() {
				self.dirty = true;
			} else {
				// Explicit removal releases the old published recording's
				// realization and any children it alone reached immediately.
				*self = Self { published: self.published, ..Self::default() };
			}
		}
	}

	/// Returns whether a pane's lowered command stream changed, potentially
	/// without any change to the original parent reference or public version.
	fn prepare(&mut self, scene: &Scene, published: &HashMap<FragmentId, Arc<Fragment>>) -> bool {
		if !scene.has_repeat_drawings() && self.published == 0 {
			if self.stamp == 0 {
				return false;
			}
			let changed = !self.panes.is_empty();
			*self = Self::default();
			return changed;
		}
		let stamp = scene.stamp();
		if self.stamp == stamp && !self.dirty {
			return false;
		}
		let same_root = self.stamp == stamp;
		let prev = std::mem::replace(&mut self.stamp, stamp);
		if prev != 0 && !self.dirty && scene.repeat_ids().eq(self.root_ink.iter().copied()) && {
			let mut refs = scene.fragments();
			self
				.root_refs
				.iter()
				.all(|r| refs.next().is_some_and(|f| same_recording(r, f)))
				&& refs.next().is_none()
		} {
			self.root = (!self.root_ink.is_empty()).then(|| Arc::new(scene.realize(&self.shared)));
			return false;
		}
		self.dirty = false;
		if !same_root {
			self.root_refs.clear();
			self.root_refs.extend(scene.fragments().map(Arc::downgrade));
			self.root_ink.clear();
			self.root_ink.extend(scene.repeat_ids());
		}

		let mut latest = HashMap::default();
		let mut repeated = HashMap::default();
		latest_versions(scene, 0, published, None, &mut latest, &mut repeated);
		self.reachable.clear();
		if repeated.values().any(|&different| different) {
			// An older version can have different children. Count only those
			// reached through the selected version.
			post_order(scene, &latest, &mut Vec::new(), &mut self.reachable, &mut Vec::new());
		} else {
			self.reachable.extend(latest.keys().copied());
		}
		let mut seen = HashSet::default();
		let mut shared = HashSet::default();
		let mut count = |s: &Scene| {
			for id in s.repeat_ids() {
				if !seen.insert(id) {
					shared.insert(id);
				}
			}
		};
		count(scene);
		for id in &self.reachable {
			count(&latest[id].scene);
		}
		let changed = |s: &Scene| {
			s.repeat_ids()
				.any(|id| self.shared.contains(&id) != shared.contains(&id))
		};
		if !same_root || changed(scene) {
			self.root = (scene.repeat_ids().len() != 0).then(|| Arc::new(scene.realize(&shared)));
		}
		let shared_changed = self.shared != shared;
		let old_len = self.panes.len();
		self
			.panes
			.retain(|id, _| self.reachable.contains(id) && latest[id].scene.repeat_ids().len() != 0);
		let mut graph_changed = shared_changed || self.panes.len() != old_len;
		for id in &self.reachable {
			let source = &latest[id];
			if source.scene.repeat_ids().len() == 0 {
				continue;
			}
			let had = self.panes.get(id);
			if had.is_some_and(|p| p.version == source.version) && !changed(&source.scene) {
				continue;
			}
			if had.is_none() {
				graph_changed = true;
			}
			self.panes.insert(
				*id,
				Arc::new(Fragment {
					id:      *id,
					version: source.version,
					size:    source.size,
					origin:  source.origin,
					scene:   source.scene.realize(&shared),
				}),
			);
		}
		self.shared = shared;
		graph_changed
	}
}

impl Fragments {
	/// Stable scenes and unchanged publications do no discovery or recording.
	/// Nonparticipating frames need only the two recorder-maintained flags.
	pub(crate) fn realize_drawings(&mut self, scene: &Scene) -> Option<Arc<Scene>> {
		if self.repeats.prepare(scene, &self.newest) {
			self.scheduling.graph.versions_known = false;
		}
		self.repeats.root.clone()
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{Paint, Radii, RepeatDrawing};

	fn drawing() -> Arc<RepeatDrawing> {
		Arc::new(RepeatDrawing::new(Size::new(3.0, 3.0), |scene, at| {
			scene.fill(
				Rect::from_origin_size(at, Size::new(3.0, 3.0)),
				Radii::ZERO,
				&Paint::Solid(Rgba::WHITE),
			);
		}))
	}

	fn pane(id: FragmentId, version: u64, draw: Option<&Arc<RepeatDrawing>>) -> Arc<Fragment> {
		let mut scene = Scene::new(stencil_color::Rgba8::TRANSPARENT);
		if let Some(draw) = draw {
			scene.repeatable(Vec2::ONE, draw);
		}
		Arc::new(Fragment { id, version, size: Size::new(10.0, 10.0), origin: Vec2::ZERO, scene })
	}

	#[test]
	fn repeat_ink_across_chunks_preserves_the_clip_and_surrounding_commands() {
		let ink = drawing();
		let lone = drawing();
		let mut kept = Scene::new(stencil_color::Rgba8::TRANSPARENT);
		kept.push_clip(Rect::new(2.0, 3.0, 4.0, 4.0), Radii::ZERO);
		kept.repeatable(Vec2::new(2.0, 3.0), &ink);
		let kept = Arc::new(kept);
		let mut moved = Scene::new(stencil_color::Rgba8::TRANSPARENT);
		moved.pop_clip();
		moved.repeatable(Vec2::new(9.0, 4.0), &lone);
		moved.repeatable(Vec2::new(5.0, 6.0), &ink);
		let mut scene = Scene::new(stencil_color::Rgba8::TRANSPARENT);
		scene.append_cached(&kept);
		scene.append(&mut moved);
		let mut frags = Fragments::default();
		let first = frags.realize_drawings(&scene).unwrap();
		use crate::scene::Cmd;
		assert!(matches!(first.command(0).1, Cmd::PushClip(..)));
		assert!(
			matches!(first.command(1).1, Cmd::Fragment { rect, .. } if rect.origin() == Vec2::new(2.0, 3.0))
		);
		assert!(matches!(first.command(2).1, Cmd::PopClip));
		assert!(
			matches!(first.command(3).1, Cmd::Fill { rect, .. } if rect.origin() == Vec2::new(9.0, 4.0))
		);
		assert!(
			matches!(first.command(4).1, Cmd::Fragment { rect, .. } if rect.origin() == Vec2::new(5.0, 6.0))
		);
		let mut placed = first.fragments();
		assert!(Arc::ptr_eq(placed.next().unwrap(), placed.next().unwrap()));
		assert!(Arc::ptr_eq(&first, &frags.realize_drawings(&scene).unwrap()));
		// The same immutable chunk can be painted alone, with no icon canvas.
		let only = frags.realize_drawings(&kept).unwrap();
		assert!(matches!(only.command(1).1, Cmd::Fill { .. }));
		assert_eq!(only.fragments().count(), 0);
	}

	#[test]
	fn repeat_ink_counts_distinct_parent_rasters_and_reselects_on_publication() {
		let ink = drawing();
		let a = pane(FragmentId::next(), 1, Some(&ink));
		let b = pane(FragmentId::next(), 1, None);
		let mut root = Scene::new(stencil_color::Rgba8::TRANSPARENT);
		let rect = Rect::from_origin_size(Vec2::ZERO, a.size);
		root.fragment(rect, &a);
		root.fragment(rect, &a);
		root.fragment(rect, &b);
		let mut frags = Fragments::default();
		frags.realize_drawings(&root);
		let first = Arc::clone(frags.repeats.pane(&a).unwrap());
		assert_eq!(first.scene.fragments().count(), 0);
		let newer = pane(b.id, 2, Some(&ink));
		frags.publish(&newer);
		frags.realize_drawings(&root);
		let repeated = frags.repeats.pane(&a).unwrap();
		let second = frags.repeats.pane(&newer).unwrap();
		assert!(Arc::ptr_eq(
			repeated.scene.fragments().next().unwrap(),
			second.scene.fragments().next().unwrap()
		));
		assert!(!Arc::ptr_eq(&first, repeated));
		frags.publish(&pane(b.id, 3, None));
		frags.realize_drawings(&root);
		assert_eq!(frags.repeats.pane(&a).unwrap().scene.fragments().count(), 0);
	}
}
