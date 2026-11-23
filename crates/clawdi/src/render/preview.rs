//! Preset thumbnails for the pattern editor: the idle cat wearing a pattern,
//! glancing slightly to the side.

use std::sync::Arc;

use stencil_math::{DVec2, Size};
use stencil_ui::gfx;

use crate::{
	pattern::PatternModel,
	render::{
		PetSkin,
		compositor::{Compositor, Frame},
	},
	state::{PetPose, RenderState, TrackingOffsets},
};

/// Records preset thumbnails with the cat rig, whatever the active skin.
pub struct PresetPreview {
	compositor: Compositor,
}

impl Default for PresetPreview {
	fn default() -> Self {
		Self::new()
	}
}

impl PresetPreview {
	/// A preview recorder over the bundled cat poses.
	pub fn new() -> Self {
		let mut compositor = Compositor::new(PetSkin::Cat);
		compositor.set_skip_user_patches(false);
		Self { compositor }
	}

	/// The idle cat wearing `pattern`, its longer side `side` logical px,
	/// recorded into a canvas of its own (the renderer keeps one per frame,
	/// so callers keep the frames they show).
	pub fn frame(&self, pattern: &PatternModel, side: f32) -> Arc<Frame> {
		let view_box = self.compositor.view_box(PetPose::Idle);
		let unit = side / view_box.width.max(view_box.height) as f32;
		let size = Size::new(view_box.width as f32 * unit, view_box.height as f32 * unit);
		let state = preview_state(pattern);
		Arc::new(
			self
				.compositor
				.record(&state, size, gfx::FragmentId::next(), 1),
		)
	}
}

fn preview_state(pattern: &PatternModel) -> RenderState {
	RenderState {
		pattern: pattern.sanitized(),
		tracking: TrackingOffsets {
			pupils: DVec2::new(0.5, 0.125),
			eyes:   DVec2::new(0.25, 0.125),
			face:   DVec2::new(0.375, 0.25),
			body:   DVec2::new(0.125, 0.125),
		},
		..RenderState::default()
	}
}
