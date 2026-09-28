//! Renders every fixture in both themes at 2x into
//! `target/diagrams/<name>-<theme>.png` (plus the `.svg` it rasterized) for
//! visual review.

use std::{
	fs::File,
	io::BufWriter,
	path::{Path, PathBuf},
};

use stencil_diagram::{Fonts, Parsed, Raster, Theme, render};

fn main() -> Result<(), Box<dyn std::error::Error>> {
	let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
	let fonts = Fonts::load(&manifest.join("../../assets/fonts"));
	let out_dir = manifest.join("../../target/diagrams");
	std::fs::create_dir_all(&out_dir)?;

	let mut fixtures: Vec<PathBuf> = std::fs::read_dir(manifest.join("tests/fixtures"))?
		.map(|entry| entry.map(|entry| entry.path()))
		.collect::<Result<_, _>>()?;
	fixtures.retain(|path| path.extension().is_some_and(|ext| ext == "mmd"));
	fixtures.sort();

	let mut failed = 0_usize;
	for path in &fixtures {
		let name = path
			.file_stem()
			.ok_or("fixture without a name")?
			.to_string_lossy();
		let source = std::fs::read_to_string(path)?;
		for theme in Theme::ALL {
			let target = out_dir.join(format!("{name}-{}.png", theme.name()));
			let rendered = render(&source, theme).and_then(|diagram| {
				let raster = Parsed::new(&diagram, &fonts)?.rasterize(2.0)?;
				Ok((diagram, raster))
			});
			match rendered {
				Ok((diagram, raster)) => {
					std::fs::write(target.with_extension("svg"), &diagram.svg)?;
					write_png(&target, &raster)?;
					println!("{} ({}x{})", target.display(), raster.width, raster.height);
				},
				Err(err) => {
					failed += 1;
					eprintln!("{name} ({}): {err}", theme.name());
				},
			}
		}
	}
	if failed > 0 {
		return Err(format!("{failed} diagram(s) failed").into());
	}
	Ok(())
}

/// Writes `raster` as an 8-bit RGBA PNG, un-premultiplying alpha.
fn write_png(path: &Path, raster: &Raster) -> Result<(), Box<dyn std::error::Error>> {
	let mut rgba = raster.rgba_premul.clone();
	for px in rgba.as_chunks_mut::<4>().0 {
		let alpha = u16::from(px[3]);
		if alpha != 0 && alpha != 255 {
			for channel in &mut px[..3] {
				*channel = ((u16::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
			}
		}
	}
	let mut encoder =
		png::Encoder::new(BufWriter::new(File::create(path)?), raster.width, raster.height);
	encoder.set_color(png::ColorType::Rgba);
	encoder.set_depth(png::BitDepth::Eight);
	let mut writer = encoder.write_header()?;
	writer.write_image_data(&rgba)?;
	writer.finish()?;
	Ok(())
}
