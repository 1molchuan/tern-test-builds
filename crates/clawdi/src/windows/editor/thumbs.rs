//! Preset thumbnails: the idle cat wearing each preset, recorded once per
//! look into a canvas the renderer keeps, drawn with its sticker outline.

use std::{collections::HashMap, sync::Arc};

use stencil_math::Mat4;
use stencil_ui::{
	PaintCx, Painted,
	gfx::{Rect, Size, Vec2},
};

use crate::{
	pattern::PatternPreset,
	render::{Frame, PresetPreview},
};

/// Padding inside the thumbnail box (`.ed-thumb`, 52 px).
const PAD: f32 = 4.0;
/// The cat's longer side as recorded, logical px: the box less its padding.
const SIDE: f32 = 52.0 - 2.0 * PAD;

/// A thumbnail node's content: its frame aspect-fit inside the node, inset
/// by the box padding, with its outline.
pub struct Thumb(pub Arc<Frame>);

impl Painted for Thumb {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let frame = &self.0;
		let area = cx.content;
		let (w, h) = (area.w - 2.0 * PAD, area.h - 2.0 * PAD);
		let size = frame.size();
		let (fw, fh) = (size.w, size.h);
		if w <= 0.0 || h <= 0.0 || fw <= 0.0 || fh <= 0.0 {
			return;
		}
		let fit = (w / fw).min(h / fh);
		let (iw, ih) = (fw * fit, fh * fit);
		let half = Vec2::new((w - iw) / 2.0, (h - ih) / 2.0);
		let rect = Rect::from_origin_size(area.origin() + Vec2::splat(PAD) + half, Size::new(iw, ih));
		frame.draw(cx.scene, rect, Mat4::IDENTITY);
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
		Arc::clone(
			self
				.frames
				.entry(look_key(preset))
				.or_insert_with(|| preview.frame(&preset.pattern, SIDE)),
		)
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
