//! The `ⓘ` metadata popover: what the file is, read from its headers.
//!
//! A glass card (`.ed-info`) anchored under the toolbar's right edge,
//! `role=dialog`, listing dimensions, format, bit depth and color type,
//! file size, density, frames and duration, the ICC profile's name (not
//! applied), the EXIF orientation (applied) and the camera fields. Mono
//! values are selectable. `i`, the button, Esc or a press on the image
//! close it.

use std::fmt::Write as _;

use stencil_image::{Info, Orientation};
use stencil_math::Size;
use stencil_ui::{NodeId, Ui, ui};

use crate::human_size;

/// What the popover describes.
pub enum Subject<'a> {
	/// A raster image.
	Raster {
		/// Its headers.
		info:    &'a Info,
		/// Image px per point (2 for `@2x` or 144 dpi).
		density: f32,
	},
	/// An SVG drawing.
	Vector {
		/// Its intrinsic size (CSS px).
		size: Size,
	},
}

/// The popover's rows: label and value.
pub fn rows(subject: &Subject<'_>, bytes: u64) -> Vec<(&'static str, String)> {
	let mut rows = Vec::with_capacity(12);
	match *subject {
		Subject::Raster { info, density } => {
			let mut dims = format!("{} × {} px", info.width, info.height);
			if density > 1.0 {
				let pt = |v: u32| (v as f32 / density).round() as u32;
				write!(dims, " · {} × {} pt", pt(info.width), pt(info.height)).ok();
			}
			rows.push(("Dimensions", dims));
			rows.push(("Format", info.format.label().to_owned()));
			rows.push(("Color", format!("{}-bit {}", info.depth, info.color.label())));
			rows.push(("File size", human_size(bytes)));
			if let Some(dpi) = info.density {
				let scale = if density > 1.0 {
					format!(" · {density}×")
				} else {
					String::new()
				};
				rows.push(("Density", format!("{} dpi{scale}", dpi.round())));
			} else if density > 1.0 {
				rows.push(("Density", format!("{density}× (from the name)")));
			}
			if info.frames > 1 {
				let plays = match info.plays {
					0 => String::from("loops forever"),
					1 => String::from("plays once"),
					n => format!("plays {n} times"),
				};
				rows.push((
					"Animation",
					format!(
						"{} frames · {:.1} s · {plays}",
						info.frames,
						f64::from(info.duration_ms) / 1000.0
					),
				));
			}
			match &info.icc {
				Some(name) if !name.is_empty() => {
					rows.push(("Color profile", format!("{name} (not applied)")));
				},
				Some(_) => rows.push(("Color profile", String::from("Embedded (not applied)"))),
				None => {},
			}
			if info.orientation != Orientation::Normal {
				rows.push(("Orientation", format!("{} (applied)", info.orientation.label())));
			}
			for (label, value) in &info.exif {
				rows.push((label, value.clone()));
			}
		},
		Subject::Vector { size } => {
			rows.push(("Size", format!("{} × {} pt", fmt_len(size.w), fmt_len(size.h))));
			rows.push(("Format", String::from("SVG")));
			rows.push(("File size", human_size(bytes)));
		},
	}
	rows
}

/// A length without a pointless fraction (`512`, `12.5`).
fn fmt_len(v: f32) -> String {
	if (v - v.round()).abs() < 0.01 {
		format!("{}", v.round())
	} else {
		format!("{v:.1}")
	}
}

/// Mounts the popover titled `name` with `rows` into `parent`.
pub fn mount<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	name: &str,
	rows: &[(&'static str, String)],
) -> NodeId {
	let r = ui!(ui, parent =>
		<div class="ed-info" role="dialog" aria-label="Image info">
			<div class="ed-info-t">{name.to_owned()}</div>
			<dl ref=dl class="ed-info-dl"/>
		</div>
	);
	for (label, value) in rows {
		ui!(ui, r.dl =>
			<dt>{(*label).to_owned()}</dt>
		);
		ui!(ui, r.dl =>
			<dd>{value.clone()}</dd>
		);
	}
	r.root
}

#[cfg(test)]
mod tests {
	use stencil_image::{ColorType, Format};

	use super::*;

	#[test]
	fn rows_describe_the_file_and_say_what_is_applied() {
		let info = Info {
			format:      Format::Png,
			width:       1920,
			height:      1080,
			depth:       8,
			color:       ColorType::Rgba,
			density:     Some(144.0),
			frames:      48,
			duration_ms: 2400,
			plays:       0,
			icc:         Some(String::from("Display P3")),
			orientation: Orientation::Normal,
			exif:        vec![("Camera", String::from("Canon EOS R5"))],
		};
		let rows = rows(&Subject::Raster { info: &info, density: 2.0 }, 2_400_000);
		let get = |l: &str| rows.iter().find(|(k, _)| *k == l).map(|(_, v)| v.as_str());
		assert_eq!(get("Dimensions"), Some("1920 × 1080 px · 960 × 540 pt"));
		assert_eq!(get("Color"), Some("8-bit RGBA"));
		assert_eq!(get("Density"), Some("144 dpi · 2×"));
		assert_eq!(get("Animation"), Some("48 frames · 2.4 s · loops forever"));
		assert_eq!(get("Color profile"), Some("Display P3 (not applied)"));
		assert_eq!(get("Orientation"), None);
		assert_eq!(get("Camera"), Some("Canon EOS R5"));
	}
}
