//! CSS mirrored background extension. The first element child is the source;
//! only its real subtree is rasterized, in the host's coordinate space. The
//! host's own extension is never part of that source. Unchanged source content,
//! geometry and raster scale reuse the image; class changes and removal drop
//! it. Membership follows changes to the cached paint look; preparation visits
//! only opted-in hosts and does no discovery scan in ordinary documents.

use rustc_hash::FxHashMap;

use crate::{Document, NodeId, gfx, snapshot::Snapshot};

#[derive(Clone, Copy, PartialEq)]
struct Key {
	source:     NodeId,
	generation: u64,
	transform:  glam::Mat4,
	scale:      f32,
}

#[derive(Default)]
struct Mirror {
	key:          Option<Key>,
	snapshot:     Option<Snapshot>,
	bounds:       gfx::Rect,
	dependencies: Vec<(gfx::ImageId, Option<u64>)>,
}

/// Only CSS-enabled nodes enter this map; ordinary nodes allocate nothing.
#[derive(Default)]
pub(super) struct Extensions {
	entries:  FxHashMap<NodeId, Mirror>,
	order:    Vec<NodeId>,
	captures: u64,
}

impl Extensions {
	/// Synchronizes one changed paint look, never an ordinary repaint.
	pub(super) fn style_changed(&mut self, node: NodeId, enabled: bool) {
		if enabled {
			self.entries.entry(node).or_default();
		} else {
			self.entries.remove(&node);
		}
	}

	pub(super) fn remove(&mut self, node: NodeId) {
		self.entries.remove(&node);
		for mirror in self.entries.values_mut() {
			if mirror.key.is_some_and(|key| key.source == node) {
				// The host is still opted in. Its next source may appear without
				// changing its style, so release the image but keep registration.
				*mirror = Mirror::default();
			}
		}
	}

	pub(super) fn contains(&self, node: NodeId) -> bool {
		self
			.entries
			.get(&node)
			.is_some_and(|mirror| mirror.snapshot.is_some())
	}

	pub(super) fn paint(
		&self,
		node: NodeId,
		scene: &mut gfx::Scene,
		origin: [f32; 2],
		area: gfx::Rect,
		radii: gfx::Radii,
	) {
		let Some(mirror) = self.entries.get(&node) else {
			return;
		};
		let Some(snapshot) = &mirror.snapshot else {
			return;
		};
		scene.push_clip(area, radii);
		// Skip the center tile: the actual first child paints there once,
		// avoiding doubled opacity for translucent sources.
		snapshot.draw_extension(scene, mirror.bounds.translate(origin[0], origin[1]), area);
		scene.pop_clip();
	}
}

/// Called after paint generations are invalidated, before ordinary emission.
pub(super) fn prepare(doc: &mut Document, gpu: &gfx::Gpu, renderer: &mut gfx::Renderer) {
	if doc.paint.extensions.entries.is_empty() {
		return;
	}
	let mut order = std::mem::take(&mut doc.paint.extensions.order);
	order.clear();
	order.extend(doc.paint.extensions.entries.keys().copied());
	// Nested sources see their already-refreshed child extensions, never a
	// recursive capture request or stale parent extension.
	order.sort_unstable_by_key(|&node| std::cmp::Reverse(doc.inclusive_ancestors(node).count()));
	for &host in &order {
		let Some(mut mirror) = doc.paint.extensions.entries.remove(&host) else {
			continue;
		};
		if !doc.contains(host) {
			continue;
		}
		let source = doc.children(host).iter().copied().find(|&node| {
			let node = doc.node(node);
			node.tag().is_some() && node.pseudo.is_none()
		});
		let Some(source) = source else {
			mirror.key = None;
			mirror.snapshot = None;
			mirror.dependencies.clear();
			doc.paint.extensions.entries.insert(host, mirror);
			continue;
		};
		let host_to_viewport = super::geometry::to_viewport(doc, host);
		let source_to_host = host_to_viewport.inverse() * super::geometry::to_viewport(doc, source);
		let size = &doc.node(host).layout;
		let scale = doc.scale
			* gfx::transform_scale(
				&host_to_viewport,
				&gfx::Rect::new(0.0, 0.0, size.width, size.height),
			);
		let key = Key {
			source,
			generation: doc.node(source).paint.generation,
			transform: source_to_host,
			scale,
		};
		let images_changed = mirror
			.dependencies
			.iter()
			.any(|&(image, version)| renderer.image_version(image) != version);
		if mirror.key != Some(key) || images_changed {
			mirror.snapshot = None;
			mirror.dependencies.clear();
			if let Ok(capture) = super::capture_in(doc, source, Some(host), gpu, renderer) {
				mirror.snapshot = Some(Snapshot::captured(capture.image, capture.info));
				mirror.bounds = capture.bounds;
				mirror.dependencies = capture.dependencies;
				doc.paint.extensions.captures += 1;
			}
			// Remember failures too: empty/invisible sources retry only when
			// content/geometry changes, not every unchanged frame.
			mirror.key = Some(key);
			// The host paints the new raster: recordings showing it are stale.
			super::stale_fragments(doc, host);
		}
		doc.paint.extensions.entries.insert(host, mirror);
	}
	doc.paint.extensions.order = order;
}

impl Document {
	/// Number of retained GPU source images for CSS
	/// `-stencil-background-extension:mirror`. The first element child is
	/// mirrored across its parent box; the child itself paints normally.
	pub fn background_extension_images(&self) -> usize {
		self
			.paint
			.extensions
			.entries
			.values()
			.filter(|entry| entry.snapshot.is_some())
			.count()
	}

	/// Completed mirror-source rasterizations, useful for inspecting whether
	/// unchanged CSS background extensions reuse their GPU image.
	pub const fn background_extension_captures(&self) -> u64 {
		self.paint.extensions.captures
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn render(doc: &mut Document, gpu: &gfx::Gpu, renderer: &mut gfx::Renderer) -> gfx::Image {
		let (scene, mut glyphs) = doc.frame(gpu, renderer);
		renderer.render_to_image(
			gpu,
			scene,
			&mut glyphs,
			200,
			100,
			1.0,
			crate::color::Rgba::TRANSPARENT,
		)
	}

	#[test]
	fn css_mirror_reuses_source_and_applies_host_effects_once() {
		let Ok(gpu) = gfx::Gpu::new() else {
			return;
		};
		let mut renderer = gfx::Renderer::new(&gpu);
		let mut doc = Document::new();
		doc.set_viewport(200.0, 100.0, 1.0);
		assert!(
			doc.add_sheet(
				"mirror.css",
				"body{margin:0}
			.host{position:absolute;left:20px;top:20px;width:80px;height:20px;
				opacity:.5;transform:translateX(3px) scale(1.5);transform-origin:0 0}
			.host.mirror{-stencil-background-extension:mirror}
			.source{position:absolute;left:30px;top:0;width:20px;height:20px;opacity:.5;
				background:linear-gradient(90deg,#f00 50%,#00f 50%)}
			.source.changed{background:#0f0}"
			)
			.is_empty()
		);
		let host = doc.create(crate::Tag::Div);
		doc.add_class(host, "host");
		doc.add_class(host, "mirror");
		doc.append(doc.body(), host);
		let source = doc.create(crate::Tag::Div);
		doc.add_class(source, "source");
		doc.append(host, source);
		doc.update(0.0);
		let first = render(&mut doc, &gpu, &mut renderer);
		assert_eq!(doc.background_extension_images(), 1);
		assert_eq!(doc.background_extension_captures(), 1);
		let reflected = first.pixel(31, 30).0;
		let central = first.pixel(76, 30).0;
		assert_eq!(&reflected[..3], &[0, 0, 255]);
		assert_eq!(&central[..3], &[255, 0, 0]);
		assert!((63..=64).contains(&reflected[3]), "host/source opacity apply once");
		assert_eq!(reflected[3], central[3], "central source isn't painted twice");
		doc.update(20.0);
		render(&mut doc, &gpu, &mut renderer);
		assert_eq!(doc.background_extension_captures(), 1, "unchanged source reuses its GPU image");
		doc.add_class(source, "changed");
		doc.update(40.0);
		let changed = render(&mut doc, &gpu, &mut renderer);
		assert_eq!(doc.background_extension_captures(), 2);
		assert_eq!(&changed.pixel(31, 30).0[..3], &[0, 255, 0]);
		doc.remove(source);
		doc.update(45.0);
		let empty = render(&mut doc, &gpu, &mut renderer);
		assert_eq!(doc.background_extension_images(), 0, "removed source releases its image");
		assert_eq!(empty.pixel(31, 30).0[3], 0);
		let replacement = doc.create(crate::Tag::Div);
		doc.add_class(replacement, "source");
		doc.append(host, replacement);
		doc.update(50.0);
		let replaced = render(&mut doc, &gpu, &mut renderer);
		assert_eq!(doc.background_extension_images(), 1, "unchanged host style stays registered");
		assert_eq!(doc.background_extension_captures(), 3);
		assert_eq!(&replaced.pixel(31, 30).0[..3], &[0, 0, 255]);
		doc.remove_class(host, "mirror");
		doc.update(60.0);
		let removed = render(&mut doc, &gpu, &mut renderer);
		assert_eq!(doc.background_extension_images(), 0);
		assert_eq!(removed.pixel(31, 30).0[3], 0);
	}
}
