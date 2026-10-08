//! Preset thumbnails: the idle cat wearing each preset, rendered once per
//! look and uploaded as a document image, drawn with its sticker outline on
//! the GPU.

use std::{collections::HashMap, rc::Rc};

use stencil_ui::{
	ImageKey, PaintCx, Painter, Ui,
	gfx::{ImageData, ImageFormat, Layer, Radii, Rect, Sampling},
};

use crate::{
	pattern::PatternPreset,
	render::{Outline, PresetPreview},
};

/// Padding inside the thumbnail box (`.ed-thumb`, 52 px).
const PAD: f32 = 4.0;
/// Rendered size: the cat's longer side in device px (a 2× screen).
const RENDER_PX: u32 = 96;

/// An uploaded thumbnail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Thumb {
	/// The document image.
	key:     ImageKey,
	/// Its width in px.
	width:   u32,
	/// Its height in px.
	height:  u32,
	/// The cat's sticker outline.
	outline: Outline,
}

impl Thumb {
	/// A painter drawing the image aspect-fit inside its node, inset by the
	/// box padding, in a layer drawing its outline.
	pub fn painter(self) -> Painter {
		Rc::new(move |cx: &mut PaintCx<'_>| {
			let Some(id) = cx.image(self.key) else {
				return;
			};
			let area = cx.content;
			let (w, h) = (area.w - 2.0 * PAD, area.h - 2.0 * PAD);
			if w <= 0.0 || h <= 0.0 || self.width == 0 || self.height == 0 {
				return;
			}
			let fit = (w / self.width as f32).min(h / self.height as f32);
			let (iw, ih) = (self.width as f32 * fit, self.height as f32 * fit);
			let rect = Rect {
				x: area.x + PAD + (w - iw) / 2.0,
				y: area.y + PAD + (h - ih) / 2.0,
				w: iw,
				h: ih,
			};
			let mut layer = Layer::new(rect);
			layer.filters = vec![self.outline.filter(iw)];
			cx.scene.push_layer(layer);
			cx.scene.image(rect, Radii::ZERO, id, 1.0, Sampling::Linear);
			cx.scene.pop_layer();
		})
	}
}

/// Renders and caches thumbnails by look.
pub struct Thumbs {
	/// The renderer.
	preview: PresetPreview,
	/// Uploaded images by [`look_key`].
	images:  HashMap<String, Thumb>,
}

impl Thumbs {
	/// No thumbnails yet.
	pub fn new() -> Self {
		Self { preview: PresetPreview::new(), images: HashMap::new() }
	}

	/// `preset`'s thumbnail, rendered and uploaded on first use.
	pub fn get<A: 'static>(&mut self, ui: &mut Ui<A>, preset: &PatternPreset) -> Thumb {
		let key = look_key(preset);
		if let Some(thumb) = self.images.get(&key) {
			return *thumb;
		}
		let frame = self.preview.image(&preset.pattern, RENDER_PX);
		let thumb = Thumb {
			key:     ui.add_image(ImageData {
				width:  frame.width(),
				height: frame.height(),
				format: ImageFormat::Rgba8Premul,
				bytes:  frame.pixels().to_vec(),
			}),
			width:   frame.width(),
			height:  frame.height(),
			outline: frame.outline(),
		};
		self.images.insert(key, thumb);
		thumb
	}

	/// Frees the thumbnails of looks no preset in `presets` has any more.
	pub fn retain<'a, A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		presets: impl IntoIterator<Item = &'a PatternPreset>,
	) {
		let live: std::collections::HashSet<String> = presets.into_iter().map(look_key).collect();
		self.images.retain(|key, thumb| {
			let keep = live.contains(key);
			if !keep {
				ui.remove_image(thumb.key);
			}
			keep
		});
	}
}

/// What a thumbnail depends on: the preset's id and update time and its
/// pattern's look.
pub fn look_key(preset: &PatternPreset) -> String {
	format!("{}|{}|{}", preset.id, preset.updated_at, preset.pattern.signature())
}
