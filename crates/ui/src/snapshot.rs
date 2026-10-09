//! Retained, transparent GPU snapshots of a real painted subtree.
//!
//! Capture occurs at the next document paint, before completion callbacks run.
//! Only the subtree's paint items are replayed: siblings and ancestor
//! backgrounds are absent. Ancestor transforms, clips, opacity and filters
//! remain; backdrop filters sample only content in this isolated capture, never
//! a viewport copy. The texture is cropped in viewport axes, with its
//! source-local bounds and transform recorded separately. Existing captures
//! keep their size and scale through source removal, viewport resize and
//! device-scale changes.
//!
//! A snapshot owns a GPU image lease, not a DOM node. Clones share the capture;
//! dropping the last owner or calling `release` releases it after every scene
//! using it is cleared. No timer or source-node lifetime is involved.
//! Inline-only captures select their runs and decorations from the containing
//! paragraph; that paragraph's other runs and background are not copied.

use std::{
	cell::{Cell, RefCell},
	rc::{Rc, Weak},
	sync::Arc,
};

use crate::{Document, NodeId, Ui, callbacks::HasUi, gfx, paint};

/// Why a subtree could not be captured or played.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotError {
	/// Removed before the requested capture painted.
	SourceRemoved,
	/// No visible paint box or inline fragments (for example `display:none`).
	NoPaintBox,
	/// Empty, nonfinite or larger than the device's texture limit.
	InvalidBounds,
	/// Capture is pending, failed or explicitly released.
	NotReady,
}

/// Observable capture completion and lifetime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotStatus {
	/// The next paint will render the subtree.
	Pending,
	/// The GPU image can be drawn independently of its source.
	Ready,
	/// Capture completed without an image.
	Failed(SnapshotError),
	/// Explicitly released or cancelled before capture.
	Released,
}

/// Immutable geometry at capture time; all rectangles are CSS pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SnapshotInfo {
	/// Subtree ink in source-local coordinates. For a boxless source this
	/// is its paragraph owner's or nearest boxed ancestor's coordinate space.
	pub local_bounds:    gfx::Rect,
	/// Pixel-aligned bounds of the captured image in viewport coordinates.
	pub viewport_bounds: gfx::Rect,
	/// `local_bounds` coordinate space to viewport transform at capture time.
	pub to_viewport:     glam::Mat4,
	/// Device pixels per viewport CSS pixel at capture time.
	pub scale:           f32,
	/// Actual GPU image dimensions.
	pub pixel_size:      [u32; 2],
}

#[derive(Debug)]
struct Capture {
	status:   SnapshotStatus,
	image:    Option<gfx::ImageLease>,
	info:     Option<SnapshotInfo>,
	playback: Option<SnapshotPlayback>,
}

/// A capture request and, once ready, its retained GPU image.
#[derive(Clone, Debug)]
pub struct Snapshot(Rc<RefCell<Capture>>);

impl Snapshot {
	/// Current completion/lifetime state, without advancing the clock.
	pub fn status(&self) -> SnapshotStatus {
		self.0.borrow().status
	}

	/// Geometry once capture has completed successfully.
	pub fn info(&self) -> Option<SnapshotInfo> {
		self.0.borrow().info
	}

	/// Playback selected by `-stencil-snapshot-transition`, once a CSS
	/// transition capture completes. `none` produces no playback.
	pub fn playback(&self) -> Option<SnapshotPlayback> {
		self.0.borrow().playback.clone()
	}

	pub(crate) fn captured(image: gfx::ImageLease, info: SnapshotInfo) -> Self {
		Self(Rc::new(RefCell::new(Capture {
			status:   SnapshotStatus::Ready,
			image:    Some(image),
			info:     Some(info),
			playback: None,
		})))
	}

	/// A lease for image-backed filters. Retain it for as long as a filter
	/// borrows its image ID, e.g. with `Document::retain_filter_images`.
	pub fn lease(&self) -> Option<gfx::ImageLease> {
		self.0.borrow().image.clone()
	}

	/// Borrowed renderer image ID. Prefer `draw` or `lease` for safe retention.
	pub fn image(&self) -> Option<gfx::ImageId> {
		self.0.borrow().image.as_ref().map(gfx::ImageLease::id)
	}

	/// Releases every clone of this capture, or cancels a pending request.
	/// Already-built scenes retain the image through their final draw.
	pub fn release(&self) {
		let mut capture = self.0.borrow_mut();
		capture.image = None;
		capture.status = SnapshotStatus::Released;
		if let Some(playback) = &capture.playback {
			playback.cancel();
		}
	}

	/// Draws the full captured image at `rect`; returns false unless ready.
	pub fn draw(&self, scene: &mut gfx::Scene, rect: gfx::Rect, opacity: f32) -> bool {
		let capture = self.0.borrow();
		let Some(image) = &capture.image else {
			return false;
		};
		scene.retain_image(image);
		scene.image(
			rect,
			gfx::Radii::ZERO,
			image.id(),
			opacity.clamp(0.0, 1.0),
			gfx::Sampling::Linear,
		);
		true
	}

	/// Draws an outgoing snapshot over replacement content. Progress 0 is
	/// intact, 1 is absent; reduced motion uses a fade without travel/blur.
	/// `Genie::target` is in the same scene coordinates as `rect`.
	pub fn draw_transition(
		&self,
		scene: &mut gfx::Scene,
		rect: gfx::Rect,
		transition: SnapshotTransition,
		progress: f32,
		reduced_motion: bool,
	) -> bool {
		if self.status() != SnapshotStatus::Ready {
			return false;
		}
		let t = progress.clamp(0.0, 1.0);
		if t >= 1.0 {
			return true;
		}
		let transition = if reduced_motion {
			SnapshotTransition::Fade
		} else {
			transition
		};
		let mut layer = gfx::Layer::new(rect);
		let mut clip = None;
		match transition {
			SnapshotTransition::Fade => layer.opacity = 1.0 - t,
			SnapshotTransition::Blur { sigma } => {
				layer.opacity = 1.0 - t;
				layer.filters.push(gfx::Filter::Blur(sigma.max(0.0) * t));
			},
			SnapshotTransition::Wipe { direction } => clip = Some(wipe_rect(rect, direction, t)),
			SnapshotTransition::Genie { target } => {
				layer
					.filters
					.push(gfx::Filter::SnapshotWarp { progress: t, target, curvature: 0.35 });
				layer.opacity = 1.0 - t * t;
			},
			SnapshotTransition::Dissolve { seed } => {
				layer
					.filters
					.push(gfx::Filter::Dissolve { progress: t, seed });
			},
			SnapshotTransition::Poof { seed, spread, blur } => {
				layer
					.filters
					.push(gfx::Filter::Dissolve { progress: t, seed });
				layer.filters.push(gfx::Filter::Blur(blur.max(0.0) * t));
				layer.opacity = 1.0 - t;
				let center = glam::Vec3::new(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5, 0.0);
				let scale = (1.0 + spread * t).max(0.01);
				layer.transform = glam::Mat4::from_translation(center)
					* glam::Mat4::from_scale(glam::Vec3::new(scale, scale, 1.0))
					* glam::Mat4::from_translation(-center);
			},
		}
		if let Some(clip) = clip {
			scene.push_clip(clip, gfx::Radii::ZERO);
		}
		scene.push_layer(layer);
		self.draw(scene, rect, 1.0);
		scene.pop_layer();
		if clip.is_some() {
			scene.pop_clip();
		}
		true
	}

	/// Exact premultiplied crossfade (optionally blurred) between retained
	/// snapshots, isolated so translucent pixels never double the backdrop.
	pub fn draw_replacement(
		&self,
		next: &Self,
		scene: &mut gfx::Scene,
		rect: gfx::Rect,
		progress: f32,
		blur: f32,
		reduced_motion: bool,
	) -> bool {
		if self.status() != SnapshotStatus::Ready || next.status() != SnapshotStatus::Ready {
			return false;
		}
		let t = progress.clamp(0.0, 1.0);
		let sigma = if reduced_motion { 0.0 } else { blur.max(0.0) };
		scene.push_layer(gfx::Layer::new(rect.outset(sigma * 3.0)));
		for (snapshot, weight, amount) in [(self, 1.0 - t, t), (next, t, 1.0 - t)] {
			let mut layer = gfx::Layer::new(rect);
			layer.opacity = weight;
			layer.blend = gfx::BlendMode::Plus;
			if sigma > 0.0 {
				layer.filters.push(gfx::Filter::Blur(sigma * amount));
			}
			scene.push_layer(layer);
			snapshot.draw(scene, rect, 1.0);
			scene.pop_layer();
		}
		scene.pop_layer();
		true
	}

	/// Extends `source` over `area` using alternating reflected tiles. The
	/// center tile is the original image. Clips the extension, not its source,
	/// and retains the same GPU image rather than allocating copies.
	pub fn draw_mirrored(
		&self,
		scene: &mut gfx::Scene,
		source: gfx::Rect,
		area: gfx::Rect,
		opacity: f32,
	) -> bool {
		self.draw_mirrored_tiles(scene, source, area, opacity, true)
	}

	pub(crate) fn draw_extension(
		&self,
		scene: &mut gfx::Scene,
		source: gfx::Rect,
		area: gfx::Rect,
	) -> bool {
		self.draw_mirrored_tiles(scene, source, area, 1.0, false)
	}

	fn draw_mirrored_tiles(
		&self,
		scene: &mut gfx::Scene,
		source: gfx::Rect,
		area: gfx::Rect,
		opacity: f32,
		center: bool,
	) -> bool {
		if self.status() != SnapshotStatus::Ready {
			return false;
		}
		if source.w <= 0.0
			|| source.h <= 0.0
			|| area.w <= 0.0
			|| area.h <= 0.0
			|| ![source.x, source.y, source.w, source.h, area.x, area.y, area.w, area.h]
				.into_iter()
				.all(f32::is_finite)
		{
			return false;
		}
		let left = ((area.x - source.x) / source.w).floor() as i32;
		let right = ((area.right() - source.x) / source.w).ceil() as i32;
		let top = ((area.y - source.y) / source.h).floor() as i32;
		let bottom = ((area.bottom() - source.y) / source.h).ceil() as i32;
		scene.push_clip(area, gfx::Radii::ZERO);
		for y in top..bottom {
			for x in left..right {
				if !center && x == 0 && y == 0 {
					continue;
				}
				let sx = if x.rem_euclid(2) == 0 { 1.0 } else { -1.0 };
				let sy = if y.rem_euclid(2) == 0 { 1.0 } else { -1.0 };
				let tx = source.x + x as f32 * source.w + if sx < 0.0 { source.w } else { 0.0 };
				let ty = source.y + y as f32 * source.h + if sy < 0.0 { source.h } else { 0.0 };
				let mut tile = gfx::Layer::new(gfx::Rect::new(0.0, 0.0, source.w, source.h));
				tile.transform = glam::Mat4::from_translation(glam::Vec3::new(tx, ty, 0.0))
					* glam::Mat4::from_scale(glam::Vec3::new(sx, sy, 1.0));
				scene.push_layer(tile);
				self.draw(scene, gfx::Rect::new(0.0, 0.0, source.w, source.h), opacity);
				scene.pop_layer();
			}
		}
		scene.pop_clip();
		true
	}
}

/// Direction in which a wipe removes pixels from the outgoing snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
	/// Reveal from right to left.
	Left,
	/// Reveal from left to right.
	Right,
	/// Reveal from bottom to top.
	Up,
	/// Reveal from top to bottom.
	Down,
}

/// Transitions built from a retained subtree, with no source-node dependency.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SnapshotTransition {
	/// Crossfade over the replacement.
	Fade,
	/// Fade while applying up to `sigma` CSS pixels of Gaussian blur.
	Blur {
		/// Maximum Gaussian sigma in CSS pixels.
		sigma: f32,
	},
	/// A hard directional reveal of replacement content.
	Wipe {
		/// Direction in which the reveal advances.
		direction: Direction,
	},
	/// A curved contraction from the source toward a scene-local target rect.
	Genie {
		/// Destination in the same coordinates as the drawn snapshot rect.
		target: gfx::Rect,
	},
	/// Deterministic spatial alpha erosion.
	Dissolve {
		/// Stable noise-pattern seed.
		seed: u32,
	},
	/// Expanding, blurring spatial erosion.
	Poof {
		/// Stable noise-pattern seed.
		seed:   u32,
		/// Fractional scale gain over the transition.
		spread: f32,
		/// Maximum Gaussian sigma in CSS pixels.
		blur:   f32,
	},
}

fn wipe_rect(rect: gfx::Rect, direction: Direction, t: f32) -> gfx::Rect {
	match direction {
		Direction::Right => gfx::Rect::new(rect.x + rect.w * t, rect.y, rect.w * (1.0 - t), rect.h),
		Direction::Left => gfx::Rect::new(rect.x, rect.y, rect.w * (1.0 - t), rect.h),
		Direction::Down => gfx::Rect::new(rect.x, rect.y + rect.h * t, rect.w, rect.h * (1.0 - t)),
		Direction::Up => gfx::Rect::new(rect.x, rect.y, rect.w, rect.h * (1.0 - t)),
	}
}

/// Observable lifetime of an automatically composited snapshot transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackStatus {
	/// Still compositing on the document clock.
	Playing,
	/// Reached its duration and released the playback's image ownership.
	Finished,
	/// Explicitly cancelled or its snapshot was released.
	Cancelled,
}

/// Cancellation/inspection handle. Dropping it does not interrupt playback.
#[derive(Clone, Debug)]
pub struct SnapshotPlayback(Rc<Cell<PlaybackStatus>>);

impl SnapshotPlayback {
	/// Whether the document is still compositing the transition.
	pub fn active(&self) -> bool {
		self.status() == PlaybackStatus::Playing
	}

	/// Current completion or cancellation state.
	pub fn status(&self) -> PlaybackStatus {
		self.0.get()
	}

	/// Stops the overlay at the next paint without changing the new DOM.
	pub fn cancel(&self) {
		if self.active() {
			self.0.set(PlaybackStatus::Cancelled);
		}
	}
}

#[derive(Debug)]
struct Playing {
	snapshot:    Snapshot,
	transition:  SnapshotTransition,
	start:       f64,
	duration:    f64,
	after_frame: u64,
	handle:      SnapshotPlayback,
}

impl Playing {
	fn progress(&self, now: f64, reduced_motion: bool) -> f32 {
		let duration = if reduced_motion {
			self.duration.min(150.0)
		} else {
			self.duration
		};
		if duration > 0.0 {
			((now - self.start) / duration).clamp(0.0, 1.0) as f32
		} else {
			1.0
		}
	}
}

/// How a queued capture renders its subtree.
#[derive(Clone, Copy, Debug)]
enum Request {
	/// As painted in the viewport, ancestor effects and clips included.
	Viewport,
	/// As [`Request::Viewport`], then its CSS snapshot transition plays.
	Transition,
}

/// Snapshot queues owned by the document's effect state.
#[derive(Debug, Default)]
pub(crate) struct SnapshotState {
	pending: Vec<(NodeId, Weak<RefCell<Capture>>, Request)>,
	playing: Vec<Playing>,
}

impl SnapshotState {
	pub(crate) const fn active(&self) -> bool {
		!self.pending.is_empty() || !self.playing.is_empty()
	}

	pub(crate) const fn pending(&self) -> bool {
		!self.pending.is_empty()
	}

	/// Releases completed overlays even when the driver is not painting.
	pub(crate) fn tick(&mut self, now: f64, reduced_motion: bool) -> bool {
		let count = self.playing.len();
		self.playing.retain(|playing| {
			if !playing.handle.active() {
				return false;
			}
			if playing.snapshot.status() != SnapshotStatus::Ready {
				playing.handle.cancel();
				return false;
			}
			if playing.progress(now, reduced_motion) >= 1.0 {
				playing.handle.0.set(PlaybackStatus::Finished);
				return false;
			}
			true
		});
		count != self.playing.len()
	}

	pub(crate) fn seek(&mut self, now: f64, ms: f64) {
		for playing in &mut self.playing {
			playing.start = now - ms.max(0.0);
		}
	}
}

impl Drop for SnapshotState {
	fn drop(&mut self) {
		for (_, pending, _) in &self.pending {
			if let Some(capture) = pending.upgrade() {
				let mut capture = capture.borrow_mut();
				if capture.status == SnapshotStatus::Pending {
					capture.status = SnapshotStatus::Failed(SnapshotError::SourceRemoved);
				}
			}
		}
		for playing in &self.playing {
			playing.handle.cancel();
		}
	}
}

impl Document {
	/// Captures a painted subtree on the next scene build. Keep the source
	/// until status is Ready; `Ui::capture_subtree_then` sequences its removal.
	/// Every request is independent, including requests for the same node.
	pub fn capture_subtree(&mut self, node: NodeId) -> Snapshot {
		self.request_subtree(node, Request::Viewport)
	}

	/// Captures `node` and plays the transition described by its computed
	/// `-stencil-snapshot-transition`, `-stencil-snapshot-duration` and
	/// `-stencil-snapshot-target` at capture time. Target coordinates are
	/// viewport CSS pixels; percentages resolve against the viewport.
	/// Keep the source unchanged until ready, then mutate/remove it. The Ui
	/// callback form sequences that boundary without visual Rust parameters.
	pub fn transition_subtree(&mut self, node: NodeId) -> Snapshot {
		self.request_subtree(node, Request::Transition)
	}

	fn request_subtree(&mut self, node: NodeId, request: Request) -> Snapshot {
		let status = if self.contains(node) {
			SnapshotStatus::Pending
		} else {
			SnapshotStatus::Failed(SnapshotError::SourceRemoved)
		};
		let snapshot = Snapshot(Rc::new(RefCell::new(Capture {
			status,
			image: None,
			info: None,
			playback: None,
		})));
		if status == SnapshotStatus::Pending {
			self
				.effect
				.snapshots
				.pending
				.push((node, Rc::downgrade(&snapshot.0), request));
			self.paint.dirty = true;
		}
		snapshot
	}

	/// Whether the next paint has any queued subtree captures to complete.
	/// Fragment recordings do not count ([`Self::fragment_record_pending`]).
	pub const fn subtree_capture_pending(&self) -> bool {
		self.effect.snapshots.pending()
	}

	/// Whether fragment recordings ([`Ui::record_fragment_then`]) wait for
	/// the next paint. Unlike captures they need no paint of their own: the
	/// window's next one records them as it goes ([`Self::needs_paint`] and
	/// [`Self::update`] ask for it). Drivers that paint only for captures
	/// (untimed headless ones) paint for these too.
	pub const fn fragment_record_pending(&self) -> bool {
		!self.paint.fragment_requests.is_empty()
	}

	/// Plays an outgoing retained subtree over the document in its original
	/// viewport rectangle. Duration is document milliseconds; freeze and seek
	/// use the same clock as CSS animations. Reduced motion substitutes a
	/// fade capped at 150ms. Other plays remain independent and cancellable.
	pub fn play_snapshot(
		&mut self,
		snapshot: Snapshot,
		transition: SnapshotTransition,
		duration_ms: f64,
	) -> Result<SnapshotPlayback, SnapshotError> {
		if snapshot.status() != SnapshotStatus::Ready {
			return Err(SnapshotError::NotReady);
		}
		let handle = SnapshotPlayback(Rc::new(Cell::new(PlaybackStatus::Playing)));
		let duration = if duration_ms.is_finite() {
			duration_ms.max(0.0)
		} else {
			0.0
		};
		let duration = if self.reduced_motion {
			duration.min(150.0)
		} else {
			duration
		};
		self.effect.snapshots.playing.push(Playing {
			snapshot,
			transition,
			start: self.now,
			duration,
			after_frame: self.paint.frame,
			handle: handle.clone(),
		});
		self.paint.dirty = true;
		Ok(handle)
	}
}

/// Resolves a CSS-described exit at the capture boundary, after restyle/layout.
fn css_transition(doc: &Document, node: NodeId) -> Option<(SnapshotTransition, f64)> {
	use crate::css::{Property as P, SnapshotTransition as T, Value};
	if !doc.contains(node) {
		return None;
	}
	let style = &doc.node(node).style.computed;
	let Value::SnapshotTransition(kind) = style.get(P::StencilSnapshotTransition) else {
		return None;
	};
	let transition = match kind {
		T::None => return None,
		T::Fade => SnapshotTransition::Fade,
		T::Blur => SnapshotTransition::Blur { sigma: 12.0 },
		T::WipeLeft => SnapshotTransition::Wipe { direction: Direction::Left },
		T::WipeRight => SnapshotTransition::Wipe { direction: Direction::Right },
		T::WipeUp => SnapshotTransition::Wipe { direction: Direction::Up },
		T::WipeDown => SnapshotTransition::Wipe { direction: Direction::Down },
		T::Poof => SnapshotTransition::Poof { seed: 0, spread: 0.2, blur: 6.0 },
		T::Genie => {
			let target = if let Value::Rect([x, y, w, h]) = style.get(P::StencilSnapshotTarget) {
				let cx = style.length_context(doc.viewport[0]);
				let cy = style.length_context(doc.viewport[1]);
				gfx::Rect::new(
					x.resolve(&cx),
					y.resolve(&cy),
					w.resolve(&cx).max(0.0),
					h.resolve(&cy).max(0.0),
				)
			} else {
				gfx::Rect::default()
			};
			SnapshotTransition::Genie { target }
		},
	};
	let duration = match style.get(P::StencilSnapshotDuration) {
		Value::Time(seconds) => f64::from(*seconds) * 1000.0,
		_ => 300.0,
	};
	Some((transition, duration))
}

/// Composites existing exits, then fulfills independent captures of the tree.
/// Called after the regular paint but before viewport effects/screenshots.
pub(crate) fn end_scene(doc: &mut Document, gpu: &gfx::Gpu, renderer: &mut gfx::Renderer) {
	let pending = std::mem::take(&mut doc.effect.snapshots.pending);
	for (node, weak, request) in pending {
		let Some(capture) = weak.upgrade() else {
			continue;
		};
		if capture.borrow().status != SnapshotStatus::Pending {
			continue;
		}
		let configured = matches!(request, Request::Transition)
			.then(|| css_transition(doc, node))
			.flatten();
		let result = paint::capture_subtree(doc, node, gpu, renderer);
		let shared = capture;
		let mut capture = shared.borrow_mut();
		// A custom painter can release a handle while its capture is being
		// rendered. Never revive it or dispatch its cancelled callback.
		if capture.status != SnapshotStatus::Pending {
			continue;
		}
		match result {
			Ok((image, info)) => {
				capture.image = Some(image);
				capture.info = Some(info);
				capture.status = SnapshotStatus::Ready;
			},
			Err(error) => capture.status = SnapshotStatus::Failed(error),
		}
		let ready = capture.status == SnapshotStatus::Ready;
		drop(capture);
		if ready && let Some((transition, duration)) = configured {
			let snapshot = Snapshot(shared);
			if let Ok(playback) = doc.play_snapshot(snapshot.clone(), transition, duration) {
				snapshot.0.borrow_mut().playback = Some(playback);
			}
		}
	}
	let corners = doc.window_corners().map(|c| c.shape(doc.viewport));
	if let Some((rect, radii)) = corners {
		doc.paint.scene.push_clip(rect, radii);
	}
	for playing in &doc.effect.snapshots.playing {
		// The capture frame still contains the source DOM. Its callback will
		// mutate that DOM before the following frame; do not double it here.
		if doc.paint.frame <= playing.after_frame {
			continue;
		}
		let t = playing.progress(doc.now, doc.reduced_motion);
		if let Some(info) = playing.snapshot.info() {
			playing.snapshot.draw_transition(
				&mut doc.paint.scene,
				info.viewport_bounds,
				playing.transition,
				t,
				doc.reduced_motion,
			);
		}
	}
	if corners.is_some() {
		doc.paint.scene.pop_clip();
	}
}

type CaptureCallback<A> = Box<dyn FnOnce(&mut A, Snapshot)>;

/// A callback taking a fragment recording ([`Ui::record_fragment_then`]).
type FragmentCallback<A> = Box<dyn FnOnce(&mut A, Result<Arc<gfx::Fragment>, SnapshotError>)>;

/// App callbacks kept separately from renderer-time capture work.
pub(crate) struct SnapshotCallbacks<A> {
	pending:   Vec<(Snapshot, CaptureCallback<A>)>,
	/// Fragment recording callbacks by request ticket.
	fragments: Vec<(u64, FragmentCallback<A>)>,
}

impl<A> Default for SnapshotCallbacks<A> {
	fn default() -> Self {
		Self { pending: Vec::new(), fragments: Vec::new() }
	}
}

impl<A> SnapshotCallbacks<A> {
	pub(crate) fn pending(&self) -> bool {
		!self.pending.is_empty() || !self.fragments.is_empty()
	}
}

impl<A: 'static> Ui<A> {
	/// Runs once after the next paint completes this capture (including
	/// failure). Releasing the returned handle cancels its callback. A callback
	/// may enqueue another capture; it never runs reentrantly in this batch.
	pub fn capture_subtree_then(
		&mut self,
		node: NodeId,
		then: impl FnOnce(&mut A, Snapshot) + 'static,
	) -> Snapshot {
		let snapshot = self.doc.capture_subtree(node);
		self
			.snapshot_callbacks
			.pending
			.push((snapshot.clone(), Box::new(then)));
		snapshot
	}

	/// Runs `then` after capturing the source and selecting its CSS-described
	/// transition. Remove/change the source here; no painter or Rust visual
	/// effect configuration is needed. Releasing the handle cancels the
	/// callback.
	pub fn transition_subtree_then(
		&mut self,
		node: NodeId,
		then: impl FnOnce(&mut A, Snapshot) + 'static,
	) -> Snapshot {
		let snapshot = self.doc.transition_subtree(node);
		self
			.snapshot_callbacks
			.pending
			.push((snapshot.clone(), Box::new(then)));
		snapshot
	}

	/// Records `node`'s subtree into its fragment at the next paint, even
	/// when the window scene does not show it (hidden panes for previews),
	/// and runs `then` once with the recording (in the following
	/// [`crate::run_callbacks`]); reuses the last recording when nothing
	/// inside changed. Makes `node` a fragment root
	/// ([`Document::set_fragment`]). Err when the node is gone or paints
	/// nothing.
	pub fn record_fragment_then(
		&mut self,
		node: NodeId,
		then: impl FnOnce(&mut A, Result<Arc<gfx::Fragment>, SnapshotError>) + 'static,
	) {
		let ticket = self.doc.request_fragment(node);
		self
			.snapshot_callbacks
			.fragments
			.push((ticket, Box::new(then)));
	}
}

pub(crate) fn run_callbacks<A: HasUi>(app: &mut A) {
	let batch = std::mem::take(&mut app.ui().snapshot_callbacks.pending);
	for (snapshot, then) in batch {
		match snapshot.status() {
			SnapshotStatus::Pending => app.ui().snapshot_callbacks.pending.push((snapshot, then)),
			SnapshotStatus::Released => {},
			SnapshotStatus::Ready | SnapshotStatus::Failed(_) => then(app, snapshot),
		}
	}
	let batch = std::mem::take(&mut app.ui().snapshot_callbacks.fragments);
	for (ticket, then) in batch {
		match app.ui().doc.take_fragment_result(ticket) {
			Some(result) => then(app, result),
			None => app.ui().snapshot_callbacks.fragments.push((ticket, then)),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn release_cancels_capture_and_all_clones() {
		let mut doc = Document::new();
		let snapshot = doc.capture_subtree(doc.body());
		let clone = snapshot.clone();
		snapshot.release();
		assert_eq!(clone.status(), SnapshotStatus::Released);
		assert!(clone.image().is_none());
		assert!(
			doc.play_snapshot(clone, SnapshotTransition::Fade, 100.0)
				.is_err()
		);
	}

	#[test]
	fn dropping_document_completes_pending_handles() {
		let snapshot = {
			let mut doc = Document::new();
			doc.capture_subtree(doc.body())
		};
		assert_eq!(snapshot.status(), SnapshotStatus::Failed(SnapshotError::SourceRemoved));
	}

	#[test]
	fn subtree_isolation_clipping_and_scene_lease_survive_removal() {
		let Ok(gpu) = gfx::Gpu::new() else {
			return;
		};
		let mut renderer = gfx::Renderer::new(&gpu);
		let mut doc = Document::new();
		doc.set_viewport(200.0, 140.0, 1.0);
		assert!(
			doc.add_sheet(
				"snapshot-test.css",
				"body{margin:0;background:#00f}
			.parent{position:absolute;left:40px;top:30px;width:30px;height:30px;
				overflow:hidden;opacity:.5;transform:scale(2);transform-origin:0 0}
			.source{position:absolute;left:0;top:0;width:40px;height:20px;background:#f00}
			.sibling{position:absolute;left:0;top:0;width:40px;height:20px;background:#0f0}"
			)
			.is_empty()
		);
		let parent = doc.create(crate::Tag::Div);
		doc.add_class(parent, "parent");
		doc.append(doc.body(), parent);
		let source = doc.create(crate::Tag::Div);
		doc.add_class(source, "source");
		doc.append(parent, source);
		let sibling = doc.create(crate::Tag::Div);
		doc.add_class(sibling, "sibling");
		doc.append(parent, sibling);
		let snapshot = doc.capture_subtree(source);
		doc.update(0.0);
		doc.scene(&gpu, &mut renderer);
		assert_eq!(snapshot.status(), SnapshotStatus::Ready);
		let info = snapshot.info().unwrap();
		assert_eq!(info.local_bounds, gfx::Rect::new(0.0, 0.0, 40.0, 20.0));
		assert_eq!(info.viewport_bounds, gfx::Rect::new(40.0, 30.0, 80.0, 40.0));
		assert_eq!(info.pixel_size, [80, 40]);
		let playback = doc
			.play_snapshot(snapshot.clone(), SnapshotTransition::Fade, 100.0)
			.unwrap();
		doc.seek_animations(50.0);
		doc.scene(&gpu, &mut renderer);
		assert!(playback.active(), "seeking keeps an unfinished snapshot alive");
		doc.scene(&gpu, &mut renderer);
		assert!(playback.active(), "painting without clock movement cannot finish it");
		doc.seek_animations(100.0);
		assert_eq!(playback.status(), PlaybackStatus::Finished, "seeking retires before paint");
		doc.scene(&gpu, &mut renderer);
		let cancelled = doc
			.play_snapshot(
				snapshot.clone(),
				SnapshotTransition::Poof { seed: 2, spread: 0.3, blur: 4.0 },
				600.0,
			)
			.unwrap();
		cancelled.cancel();
		doc.scene(&gpu, &mut renderer);
		assert_eq!(cancelled.status(), PlaybackStatus::Cancelled);
		doc.set_reduced_motion(true);
		let reduced = doc
			.play_snapshot(
				snapshot.clone(),
				SnapshotTransition::Genie { target: gfx::Rect::new(0.0, 0.0, 2.0, 2.0) },
				900.0,
			)
			.unwrap();
		doc.seek_animations(150.0);
		doc.scene(&gpu, &mut renderer);
		assert_eq!(reduced.status(), PlaybackStatus::Finished);
		doc.remove(parent);
		doc.set_viewport(300.0, 180.0, 2.0);
		doc.update(20.0);
		doc.scene(&gpu, &mut renderer);
		let mut scene = gfx::Scene::new();
		assert!(snapshot.draw(&mut scene, gfx::Rect::new(0.0, 0.0, 80.0, 40.0), 1.0));
		snapshot.release();
		// The handle is released before submission: Scene's lease must keep
		// the pixels alive through the renderer's queued image retirement.
		let mut glyphs = doc.glyph_source();
		let image = renderer.render_to_image(
			&gpu,
			&scene,
			&mut glyphs,
			80,
			40,
			1.0,
			crate::color::Rgba::TRANSPARENT,
		);
		let visible = image.pixel(10, 10).0;
		assert_eq!(&visible[..3], &[255, 0, 0], "neither sibling nor canvas enters capture");
		assert!((127..=128).contains(&visible[3]), "ancestor opacity is baked");
		assert_eq!(image.pixel(70, 10).0[3], 0, "ancestor overflow clip is baked");
		let cancel_node = doc.create(crate::Tag::Div);
		doc.add_class(cancel_node, "source");
		doc.append(doc.body(), cancel_node);
		let cancelled_capture = doc.capture_subtree(cancel_node);
		let during_capture = cancelled_capture.clone();
		let invocations = Rc::new(Cell::new(0));
		let seen = invocations.clone();
		doc.set_painter(
			cancel_node,
			Some(Rc::new(move |_| {
				seen.set(seen.get() + 1);
				if seen.get() == 2 {
					during_capture.release();
				}
			})),
		);
		doc.update(40.0);
		doc.scene(&gpu, &mut renderer);
		assert_eq!(invocations.get(), 2, "one ordinary paint and one isolated capture");
		assert_eq!(
			cancelled_capture.status(),
			SnapshotStatus::Released,
			"a release during the capture cannot be revived by completion"
		);
		let removed = doc.capture_subtree(cancel_node);
		doc.remove(cancel_node);
		doc.update(60.0);
		doc.scene(&gpu, &mut renderer);
		assert_eq!(removed.status(), SnapshotStatus::Failed(SnapshotError::SourceRemoved));

		assert!(
			doc.add_sheet(
				"inline-snapshot-test.css",
				".inline-owner{position:absolute;left:5px;top:5px;background:#00f;color:#0f0;
				font:20px/30px sans-serif}
			.inline-source{color:#f00;border:2px solid #f00;padding:3px;background:transparent}"
			)
			.is_empty()
		);
		let owner = doc.create(crate::Tag::Div);
		doc.add_class(owner, "inline-owner");
		doc.append(doc.body(), owner);
		doc.append_text(owner, "before ");
		let inline = doc.create(crate::Tag::Span);
		doc.add_class(inline, "inline-source");
		doc.append(owner, inline);
		doc.append_text(inline, "capture");
		doc.append_text(owner, " after");
		let inline_snapshot = doc.capture_subtree(inline);
		doc.update(80.0);
		doc.scene(&gpu, &mut renderer);
		assert_eq!(inline_snapshot.status(), SnapshotStatus::Ready);
		let info = inline_snapshot.info().unwrap();
		let mut scene = gfx::Scene::new();
		inline_snapshot.draw(
			&mut scene,
			gfx::Rect::new(0.0, 0.0, info.viewport_bounds.w, info.viewport_bounds.h),
			1.0,
		);
		let mut glyphs = doc.glyph_source();
		let image = renderer.render_to_image(
			&gpu,
			&scene,
			&mut glyphs,
			info.pixel_size[0],
			info.pixel_size[1],
			info.scale,
			crate::color::Rgba::TRANSPARENT,
		);
		assert!(
			image.pixels.iter().any(|p| p.0[0] > 0 && p.0[3] > 0),
			"selected inline decoration survives capture"
		);
		assert!(
			image.pixels.iter().all(|p| p.0[1] == 0 && p.0[2] == 0),
			"neither sibling text nor paragraph background enters inline capture"
		);
	}

	#[test]
	fn css_capture_sequences_mutation_and_does_not_double_the_capture_frame() {
		struct App {
			ui:       Ui<Self>,
			captured: Option<Snapshot>,
		}
		impl HasUi for App {
			fn ui(&mut self) -> &mut Ui<Self> {
				&mut self.ui
			}
		}
		let Ok(gpu) = gfx::Gpu::new() else {
			return;
		};
		let mut renderer = gfx::Renderer::new(&gpu);
		let mut app = App { ui: Ui::new(), captured: None };
		app.ui.set_viewport(40.0, 40.0, 1.0);
		assert!(
			app.ui
				.add_sheet(
					"css-capture.css",
					"body{margin:0}.source{position:absolute;left:10px;top:10px;width:12px;height:12px;
				background:#f00;opacity:.5;-stencil-snapshot-transition:fade;
				-stencil-snapshot-duration:100ms}"
				)
				.is_empty()
		);
		let source = app.ui.create(crate::Tag::Div);
		app.ui.add_class(source, "source");
		let body = app.ui.body();
		app.ui.append(body, source);
		app.ui
			.transition_subtree_then(source, move |app, snapshot| {
				assert_eq!(snapshot.status(), SnapshotStatus::Ready);
				app.ui.remove(source);
				app.captured = Some(snapshot);
			});
		app.ui.update(0.0);
		crate::callbacks::run_callbacks(&mut app);
		assert!(app.ui.contains(source), "mutation waits for this request's capture");
		let (scene, mut glyphs) = app.ui.frame(&gpu, &mut renderer);
		let image = renderer.render_to_image(
			&gpu,
			scene,
			&mut glyphs,
			40,
			40,
			1.0,
			crate::color::Rgba::TRANSPARENT,
		);
		assert!(
			(127..=128).contains(&image.pixel(12, 12).0[3]),
			"auto playback must not overlay the still-mounted source in its capture frame"
		);
		crate::callbacks::run_callbacks(&mut app);
		assert!(!app.ui.contains(source));
		let snapshot = app.captured.as_ref().unwrap();
		let playback = snapshot.playback().expect("CSS selected fade");
		assert!(playback.active());
		app.ui.update(100.0);
		assert_eq!(
			playback.status(),
			PlaybackStatus::Finished,
			"clock advancement retires before paint"
		);
		app.ui.scene(&gpu, &mut renderer);
	}

	#[test]
	fn directional_wipes_preserve_the_opposite_edge() {
		let rect = gfx::Rect::new(10.0, 20.0, 80.0, 60.0);
		assert_eq!(wipe_rect(rect, Direction::Right, 0.25), gfx::Rect::new(30.0, 20.0, 60.0, 60.0));
		assert_eq!(wipe_rect(rect, Direction::Up, 0.25), gfx::Rect::new(10.0, 20.0, 80.0, 45.0));
		assert_eq!(wipe_rect(rect, Direction::Down, 1.0).h, 0.0);
	}
}
