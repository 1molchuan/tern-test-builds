//! The turning thinking face of an inline tag's pill (`.md-pill i`).

use stencil_ui::{Document, ImageKey, NodeId, PaintCx, Painted, gfx};

/// One turn of the face: 15 frames of 42 px side by side, without a
/// background. Made from Twemoji's art (`THIRD-PARTY-NOTICES.txt`).
const TURN: &[u8] = include_bytes!("../images/thinking.webp");

/// [`TURN`] in a document, uploaded once for all its pills.
#[derive(Clone, Copy)]
struct Turn {
	/// The pixels, owned by the document's body.
	image: ImageKey,
	/// Their size.
	size:  gfx::Size,
}

impl Turn {
	/// The one `doc` holds, decoded for its first pill.
	fn of(doc: &mut Document) -> Self {
		let body = doc.body();
		if let Some(turn) = doc.state::<Self>(body) {
			return *turn;
		}
		let pixels = stencil_media::codec()
			.decode(TURN)
			.expect("the compiled-in face decodes");
		let size = gfx::Size::new(pixels.width as f32, pixels.height as f32);
		let image = doc.add_mipmapped_image_for(body, gfx::ImageData {
			width:  pixels.width,
			height: pixels.height,
			format: gfx::ImageFormat::Rgba8Premul,
			bytes:  bytemuck::cast_vec(pixels.data),
		});
		let turn = Self { image, size };
		doc.set_state(body, turn);
		turn
	}
}

impl Painted for Turn {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let Some(image) = cx.image(self.image) else {
			return;
		};
		let turn = cx.object_rect(self.size).raw();
		cx.scene.push_clip(cx.content.raw(), gfx::Radii::ZERO);
		cx.scene
			.image(turn, gfx::Radii::ZERO, image, 1.0, cx.image_sampling());
		cx.scene.pop_clip();
	}
}

/// Draws the face in `el`: its `object-fit: cover` shows one frame, and its
/// `object-position` (`mdThinking` in `markdown.css`) picks which.
pub fn attach(doc: &mut Document, el: NodeId) {
	let turn = Turn::of(doc);
	doc.set_painted(el, turn);
}
