//! Preset thumbnails: the idle cat wearing each preset, recorded once per
//! look into a canvas the renderer keeps, drawn with its sticker outline.

use std::{collections::HashMap, sync::Arc};

use stencil_math::Mat4;
use stencil_ui::{
	PaintCx, Painted,
	gfx::{Radii, Rect, Size, Vec2},
};

use crate::{
	pattern::PatternPreset,
	render::{Frame, PresetPreview},
};

/// Padding inside the thumbnail box (`.ed-thumb`, 44 px).
const PAD: f32 = 4.0;
/// The cat's longer side as drawn, logical px: the box less its padding.
const SIDE: f32 = 44.0 - 2.0 * PAD;

/// A thumbnail node's content: the cat in its frame aspect-fit inside the
/// node, inset by the box padding (the frame's empty margin around the cat
/// cropped away, so the cat fills its tile), with its outline.
pub struct Thumb(pub Arc<Frame>);

impl Painted for Thumb {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let frame = &self.0;
		let area = cx.content.raw();
		let (w, h) = (area.w - 2.0 * PAD, area.h - 2.0 * PAD);
		let size = frame.size();
		let (fw, fh) = (size.w, size.h);
		if w <= 0.0 || h <= 0.0 || fw <= 0.0 || fh <= 0.0 {
			return;
		}
		// Crop to what the frame draws: its view box leaves room around the cat.
		let ink = frame.ink();
		if ink.w <= 0.0 || ink.h <= 0.0 {
			return;
		}
		let (cx0, cy0, cw, ch) = (ink.x / fw, ink.y / fh, ink.w / fw, ink.h / fh);
		let fit = (w / (fw * cw)).min(h / (fh * ch));
		let (iw, ih) = (fw * fit, fh * fit);
		// Center the cat's box in the padded area.
		let at = Vec2::new((w - iw * cw) / 2.0 - iw * cx0, (h - ih * ch) / 2.0 - ih * cy0);
		let rect = Rect::from_origin_size(area.origin() + Vec2::splat(PAD) + at, Size::new(iw, ih));
		cx.scene.push_clip(area, Radii::all(6.0));
		frame.draw(cx.scene, rect, Mat4::IDENTITY);
		cx.scene.pop_clip();
	}
}

/// Records and keeps thumbnails by look.
pub struct Thumbs {
	/// The recorder.
	preview: PresetPreview,
	/// Recorded frames by [`look_key`].
	frames:  HashMap<String, Arc<Frame>>,
}

impl Thumbs {
	/// No thumbnails yet.
	pub fn new() -> Self {
		Self { preview: PresetPreview::new(), frames: HashMap::new() }
	}

	/// `preset`'s thumbnail, recorded on first use.
	pub fn get(&mut self, preset: &PatternPreset) -> Arc<Frame> {
		let preview = &self.preview;
		Arc::clone(self.frames.entry(look_key(preset)).or_insert_with(|| {
			// Recorded at the size it is drawn: the cat, not its frame, fills
			// SIDE.
			let share = preview.ink_share();
			preview.frame(&preset.pattern, SIDE / share.w.max(share.h).max(0.1))
		}))
	}

	/// Drops the thumbnails of looks no preset in `presets` has any more.
	pub fn retain<'a>(&mut self, presets: impl IntoIterator<Item = &'a PatternPreset>) {
		let live: std::collections::HashSet<String> = presets.into_iter().map(look_key).collect();
		self.frames.retain(|key, _| live.contains(key));
	}
}

/// What a thumbnail depends on: the preset's id and update time and its
/// pattern's look.
pub fn look_key(preset: &PatternPreset) -> String {
	format!("{}|{}|{}", preset.id, preset.updated_at, preset.pattern.signature())
}
