//! Renders an app's icon art into every file its platforms ask for:
//!
//! ```text
//! cargo run -p stencil-image --example app-icon -- DIR STEM
//! ```
//!
//! reads, from `DIR`, the master art `STEM.svg` (macOS grid: the body inset in
//! a transparent margin), `STEM-small.svg` (optional: the same icon simplified
//! for ≤ 32 px), `STEM-full.svg` (full bleed and opaque: iOS and maskable web
//! icons) and `web/favicon.svg`, and writes
//!
//! - `png/STEM-{16…1024}.png` (Linux hicolor, window icons),
//! - `STEM.icns` (macOS; PNG payloads) and `STEM.ico` (Windows; PNG payloads),
//! - `web/favicon-32.png`, `web/apple-touch-icon.png`, `web/icon-{192,512}.png`
//!   and `web/icon-maskable-512.png`,
//! - `ios/AppIcon-1024.png` (RGB, no alpha channel).
//!
//! Every output is a pure function of the art, so rerunning it rewrites the
//! same bytes.

use std::{
	collections::{BTreeMap, btree_map::Entry},
	fs,
	path::Path,
	process::ExitCode,
};

use stencil_color::Rgba8;
use stencil_image::{Limits, encode_png, svg::Svg};

/// The PNG sizes written to `png/`.
const PNG_SIZES: [u32; 8] = [16, 32, 48, 64, 128, 256, 512, 1024];

/// The largest size rendered from the simplified small art.
const SMALL_MAX: u32 = 32;

/// The `.icns` entries: `OSType` and pixel size (Retina entries carry the
/// doubled size).
const ICNS: [(&[u8; 4], u32); 10] = [
	(b"ic04", 16),
	(b"ic05", 32),
	(b"ic07", 128),
	(b"ic08", 256),
	(b"ic09", 512),
	(b"ic10", 1024),
	(b"ic11", 32),
	(b"ic12", 64),
	(b"ic13", 512),
	(b"ic14", 1024),
];

/// The `.ico` image sizes.
const ICO: [u32; 6] = [16, 24, 32, 48, 64, 256];

fn main() -> ExitCode {
	let args: Vec<String> = std::env::args().skip(1).collect();
	let [dir, stem] = args.as_slice() else {
		eprintln!("usage: app-icon DIR STEM");
		return ExitCode::FAILURE;
	};
	match run(Path::new(dir), stem) {
		Ok(()) => ExitCode::SUCCESS,
		Err(err) => {
			eprintln!("app-icon: {err}");
			ExitCode::FAILURE
		},
	}
}

/// The icon's art, parsed once.
struct Art {
	/// The master (macOS grid).
	main:    Svg,
	/// The simplified variant for small sizes, if any.
	small:   Option<Svg>,
	/// The full-bleed opaque variant.
	full:    Svg,
	/// The browser tab icon.
	favicon: Svg,
}

impl Art {
	/// The art for an icon `px` wide on the macOS grid.
	const fn grid(&self, px: u32) -> &Svg {
		match &self.small {
			Some(small) if px <= SMALL_MAX => small,
			_ => &self.main,
		}
	}
}

fn run(dir: &Path, stem: &str) -> Result<(), String> {
	let art = Art {
		main:    parse(&dir.join(format!("{stem}.svg")))?,
		small:   {
			let path = dir.join(format!("{stem}-small.svg"));
			if path.exists() {
				Some(parse(&path)?)
			} else {
				None
			}
		},
		full:    parse(&dir.join(format!("{stem}-full.svg")))?,
		favicon: parse(&dir.join("web/favicon.svg"))?,
	};

	// Each grid size renders once and is shared by the PNGs, icns and ico.
	let mut grid = BTreeMap::new();
	for px in PNG_SIZES
		.into_iter()
		.chain(ICO)
		.chain(ICNS.map(|(_, px)| px))
	{
		if let Entry::Vacant(slot) = grid.entry(px) {
			slot.insert(png(&render(art.grid(px), px)?, px)?);
		}
	}

	for px in PNG_SIZES {
		write(&dir.join(format!("png/{stem}-{px}.png")), &grid[&px])?;
	}
	write(
		&dir.join(format!("{stem}.icns")),
		&icns(ICNS.map(|(ty, px)| (ty, grid[&px].as_slice()))),
	)?;
	write(&dir.join(format!("{stem}.ico")), &ico(&ICO.map(|px| (px, grid[&px].as_slice())))?)?;

	let web = dir.join("web");
	write(&web.join("favicon-32.png"), &png(&render(&art.favicon, 32)?, 32)?)?;
	write(&web.join("apple-touch-icon.png"), &png(&render(&art.full, 180)?, 180)?)?;
	write(&web.join("icon-192.png"), &grid_or_render(&grid, &art.main, 192)?)?;
	write(&web.join("icon-512.png"), &grid[&512])?;
	write(&web.join("icon-maskable-512.png"), &png(&render(&art.full, 512)?, 512)?)?;

	write(&dir.join("ios/AppIcon-1024.png"), &png_opaque(&render(&art.full, 1024)?, 1024)?)?;
	Ok(())
}

fn parse(path: &Path) -> Result<Svg, String> {
	let bytes = fs::read(path).map_err(|err| format!("{}: {err}", path.display()))?;
	Svg::parse(&bytes).map_err(|err| format!("{}: {err}", path.display()))
}

/// A size already rendered on the grid, else a fresh render of `svg`.
fn grid_or_render(grid: &BTreeMap<u32, Vec<u8>>, svg: &Svg, px: u32) -> Result<Vec<u8>, String> {
	match grid.get(&px) {
		Some(bytes) => Ok(bytes.clone()),
		None => png(&render(svg, px)?, px),
	}
}

/// `svg` (square) rendered `px` × `px`, straight alpha.
fn render(svg: &Svg, px: u32) -> Result<Vec<Rgba8>, String> {
	let [w, h] = svg.size();
	if w != h {
		return Err(format!("art must be square, not {w}×{h}"));
	}
	let scale = px as f32 / w;
	if svg.pixel_size(scale) != Some([px, px]) {
		return Err(format!("{w}-unit art does not land on a {px} px grid"));
	}
	let bitmap = svg
		.rasterize(scale, None, Limits::NONE)
		.map_err(|err| err.to_string())?;
	Ok(bitmap
		.pixels
		.into_iter()
		.map(|p| p.unpremultiply())
		.collect())
}

/// `pixels` as an RGBA PNG.
fn png(pixels: &[Rgba8], px: u32) -> Result<Vec<u8>, String> {
	let mut out = Vec::new();
	encode_png(px, px, pixels, &mut out).map_err(|err| err.to_string())?;
	Ok(out)
}

/// `pixels` as an RGB PNG (iOS rejects app icons with an alpha channel);
/// fails unless every pixel is opaque.
fn png_opaque(pixels: &[Rgba8], px: u32) -> Result<Vec<u8>, String> {
	if pixels.iter().any(|p| p.0[3] != 255) {
		return Err("full-bleed art must be opaque".into());
	}
	let rgb: Vec<u8> = pixels
		.iter()
		.flat_map(|p| [p.0[0], p.0[1], p.0[2]])
		.collect();
	let mut out = Vec::new();
	let mut encoder = png::Encoder::new(&mut out, px, px);
	encoder.set_color(png::ColorType::Rgb);
	encoder.set_depth(png::BitDepth::Eight);
	encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
	let mut writer = encoder.write_header().map_err(|err| err.to_string())?;
	writer
		.write_image_data(&rgb)
		.map_err(|err| err.to_string())?;
	writer.finish().map_err(|err| err.to_string())?;
	Ok(out)
}

/// An Apple icon family: the big-endian `icns` header, then one
/// `OSType` + length + PNG entry per image.
fn icns<const N: usize>(entries: [(&[u8; 4], &[u8]); N]) -> Vec<u8> {
	let len = 8 + entries.iter().map(|(_, png)| 8 + png.len()).sum::<usize>();
	let mut out = Vec::with_capacity(len);
	out.extend_from_slice(b"icns");
	out.extend_from_slice(&(len as u32).to_be_bytes());
	for (ty, png) in entries {
		out.extend_from_slice(ty);
		out.extend_from_slice(&((8 + png.len()) as u32).to_be_bytes());
		out.extend_from_slice(png);
	}
	out
}

/// A Windows icon: the little-endian `ICONDIR`, one 16-byte
/// `ICONDIRENTRY` per image (a 256 px side is written as 0), then the PNGs.
fn ico(entries: &[(u32, &[u8])]) -> Result<Vec<u8>, String> {
	let count = u16::try_from(entries.len()).map_err(|_| "too many icon images")?;
	let mut out = Vec::new();
	out.extend_from_slice(&0u16.to_le_bytes());
	out.extend_from_slice(&1u16.to_le_bytes());
	out.extend_from_slice(&count.to_le_bytes());
	let mut offset = 6 + 16 * entries.len();
	for &(px, png) in entries {
		let side = match px {
			256 => 0,
			1..=255 => px as u8,
			_ => return Err(format!("an .ico image cannot be {px} px")),
		};
		out.extend_from_slice(&[side, side, 0, 0]);
		out.extend_from_slice(&1u16.to_le_bytes());
		out.extend_from_slice(&32u16.to_le_bytes());
		out.extend_from_slice(&(png.len() as u32).to_le_bytes());
		out.extend_from_slice(&(offset as u32).to_le_bytes());
		offset += png.len();
	}
	for &(_, png) in entries {
		out.extend_from_slice(png);
	}
	Ok(out)
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
	if let Some(parent) = path.parent() {
		fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
	}
	fs::write(path, bytes).map_err(|err| format!("{}: {err}", path.display()))
}
