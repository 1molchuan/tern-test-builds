//! Preset thumbnails for the pattern editor: the idle cat wearing a pattern,
//! glancing slightly to the side.

use std::sync::Arc;

use stencil_platform::Point;

use crate::{
	pattern::PatternModel,
	render::{
		PetSkin,
		compositor::{Compositor, Frame},
	},
	state::{PetPose, RenderState, TrackingOffsets},
};

/// Renders preset thumbnails with the cat rig, whatever the active skin.
/// Frames are cached by pattern.
pub struct PresetPreview {
	compositor: Compositor,
}

impl Default for PresetPreview {
	fn default() -> Self {
		Self::new()
	}
}

impl PresetPreview {
	/// A preview renderer over the bundled cat poses.
	pub fn new() -> Self {
		let mut compositor = Compositor::new(PetSkin::Cat);
		compositor.set_skip_user_patches(false);
		Self { compositor }
	}

	/// The idle cat wearing `pattern`, supersampled so the pose's longer side
	/// is about `size_px` pixels (never below the pose's native size); the
	/// painter draws its [`Frame::outline`] around it.
	pub fn image(&mut self, pattern: &PatternModel, size_px: u32) -> Arc<Frame> {
		let view_box = self.compositor.view_box(PetPose::Idle);
		let scale = f64::from(size_px) / view_box.width.max(view_box.height);
		self.compositor.render(&preview_state(pattern), scale)
	}
}

fn preview_state(pattern: &PatternModel) -> RenderState {
	RenderState {
		pattern: pattern.sanitized(),
		tracking: TrackingOffsets {
			pupils: Point { x: 0.5, y: 0.125 },
			eyes:   Point { x: 0.25, y: 0.125 },
			face:   Point { x: 0.375, y: 0.25 },
			body:   Point { x: 0.125, y: 0.125 },
		},
		..RenderState::default()
	}
}
