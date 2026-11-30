//! Liquid-glass displacement lenses: rounded-rect displacement maps a
//! document's `url(#id)` filters refract what lies under the glass with.
//!
//! Maps are rasterized once per shape and set as the document's `url(#id)`
//! filter sources, so page CSS like `backdrop-filter: url(#lens)` refracts
//! what floats under the glass (a prompt bar, an expanded surface).
//!
//! ```ignore
//! let lens = Atom::new("lens");
//! app.lenses.set(&mut app.ui, lens, [600, 58], 29.0, 24.4, [-80.0, -88.0, -96.0], 0.25);
//! // CSS: .glass.refract { backdrop-filter: url(#lens) saturate(1.8); }
//! ```

use stencil_ui::{Atom, ImageKey, Ui, color::Rgba8, gfx, paint::Lens};

/// Displacement maps rasterized so far, by shape; an app keeps one so equal
/// shapes share one image.
#[derive(Debug, Default)]
pub struct Lenses {
	/// `(w, h, r bits, band bits)` → registered image.
	maps: Vec<([u32; 4], ImageKey)>,
}

impl Lenses {
	/// Points filter `id` at the `w`×`h` map with corner radius `r` and edge
	/// `band`, rasterizing and registering the map on first use, with
	/// per-channel (R, G, B) displacement `scale` and source `pre_blur` (px).
	/// The map stretches over the filtered element.
	pub fn set<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		id: Atom,
		map: [u32; 2],
		r: f64,
		band: f64,
		scale: [f32; 3],
		pre_blur: f32,
	) {
		let [w, h] = map;
		#[expect(clippy::cast_possible_truncation, reason = "a cache key, only compared")]
		let key = [w, h, (r as f32).to_bits(), (band as f32).to_bits()];
		let image = if let Some(&(_, image)) = self.maps.iter().find(|(k, _)| *k == key) {
			image
		} else {
			// Opaque, so the straight map is its own premultiplied form.
			let bytes = bytemuck::cast_vec(lens_map(w, h, r, band));
			let image = ui.add_image(gfx::ImageData {
				width: w,
				height: h,
				format: gfx::ImageFormat::Rgba8Premul,
				bytes,
			});
			self.maps.push((key, image));
			image
		};
		ui.document_mut()
			.set_filter_source(id, Some(Lens { map: image, scale, pre_blur }));
	}
}

/// `Uint8ClampedArray` store: clamp to 0..=255, round half to even.
const fn clamped_u8(v: f64) -> u8 {
	let v = v.clamp(0.0, 255.0);
	let r = v.round_ties_even();
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "clamped to 0..=255"
	)]
	let b = r as u8;
	b
}

/// The rounded-rect displacement map (the canvas prototype's `lensMap`).
///
/// A pill passes `r = h / 2`, `band = h * .42`. Opaque rows, R/G = outward
/// normal scaled by a falloff over the edge band, B = 128.
pub fn lens_map(w: u32, h: u32, r: f64, band: f64) -> Vec<Rgba8> {
	let (wf, hf) = (f64::from(w), f64::from(h));
	let mut d = Vec::with_capacity(w as usize * h as usize);
	for y in 0..h {
		for x in 0..w {
			let qx0 = f64::from(x) + 0.5 - wf / 2.0;
			let qy0 = f64::from(y) + 0.5 - hf / 2.0;
			let qx = qx0.abs() - (wf / 2.0 - r);
			let qy = qy0.abs() - (hf / 2.0 - r);
			let dist = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r;
			let (mut nx, mut ny) = if qx > 0.0 && qy > 0.0 {
				let l = qx.hypot(qy);
				let l = if l == 0.0 { 1.0 } else { l };
				(qx / l, qy / l)
			} else if qx > qy {
				(1.0, 0.0)
			} else {
				(0.0, 1.0)
			};
			if qx0 < 0.0 {
				nx = -nx;
			}
			if qy0 < 0.0 {
				ny = -ny;
			}
			let t = (-dist / band).clamp(0.0, 1.0);
			let m = if dist > 0.0 { 0.0 } else { (1.0 - t).powf(2.2) };
			// The prototype's operation order, so rounding matches bit for bit.
			#[expect(
				clippy::suboptimal_flops,
				reason = "a fused multiply-add could round differently from the page"
			)]
			let (r, g) = (128.0 + nx * m * 127.0, 128.0 + ny * m * 127.0);
			d.push(Rgba8::new(clamped_u8(r), clamped_u8(g), 128, 255));
		}
	}
	d
}

/// Sets filter `id`'s displacement scale once it has a map (an animated
/// refraction); skips unchanged values.
pub fn set_scale<A: 'static>(ui: &mut Ui<A>, id: Atom, scale: [f32; 3]) {
	let Some(lens) = ui.document().filter_source(id) else {
		return;
	};
	ui.document_mut()
		.set_filter_source(id, Some(Lens { scale, ..lens }));
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn lens_map_pushes_outward_along_the_edge_band_and_rests_inside() {
		let (w, h) = (40, 20);
		let map = lens_map(w, h, 6.0, 4.0);
		assert_eq!(map.len(), (w * h) as usize);
		let at = |x: u32, y: u32| map[(y * w + x) as usize].0;
		// Deep inside the band falls off to the neutral 128.
		assert_eq!(at(20, 10), [128, 128, 128, 255]);
		// Edges push outward: left edge −x, right edge +x, top −y, bottom +y.
		let [r, g, ..] = at(0, 10);
		assert!(r < 64 && g == 128, "{r} {g}");
		let [r, g, ..] = at(w - 1, 10);
		assert!(r > 192 && g == 128, "{r} {g}");
		let [r, g, ..] = at(20, 0);
		assert!(g < 64 && r == 128, "{r} {g}");
		let [r, g, ..] = at(20, h - 1);
		assert!(g > 192 && r == 128, "{r} {g}");
		// Every pixel is opaque with a neutral blue channel.
		assert!(map.iter().all(|p| p.0[2] == 128 && p.0[3] == 255));
	}

	#[test]
	fn lens_map_rounds_like_a_clamped_byte_array() {
		assert_eq!(clamped_u8(-3.0), 0);
		assert_eq!(clamped_u8(300.0), 255);
		assert_eq!(clamped_u8(128.5), 128);
		assert_eq!(clamped_u8(129.5), 130);
	}
}
