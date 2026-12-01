//! Renders every fixture in both themes at 2x into
//! `target/diagrams/<name>-<theme>.png` (plus the `.svg` it rasterized) for
//! visual review.

use std::{
	fs::File,
	io::BufWriter,
	path::{Path, PathBuf},
};

use stencil_diagram::{Fonts, Parsed, Raster, Theme, i18n, render};
use stencil_i18n::tr;

fn main() -> Result<(), Box<dyn std::error::Error>> {
	let manifest = stencil_checkout::crate_dir!();
	let fonts = Fonts::load(&manifest.join("../text/tests/fixtures"));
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
			.ok_or_else(|| tr!(@i18n, "example.unnamed_fixture"))?
			.to_string_lossy();
		let source = std::fs::read_to_string(path)?;
		for (theme_name, theme) in [("light", Theme::LIGHT), ("dark", Theme::DARK)] {
			let target = out_dir.join(format!("{name}-{theme_name}.png"));
			let rendered = render(&source, &theme, &fonts).and_then(|diagram| {
				let raster = Parsed::new(&diagram, &fonts)?.rasterize(2.0)?;
				Ok((diagram, raster))
			});
			match rendered {
				Ok((diagram, raster)) => {
					std::fs::write(target.with_extension("svg"), &diagram.svg)?;
					write_png(&target, &raster)?;
					println!(
						"{}",
						tr!(@i18n, "example.rendered",
							path = target.to_string_lossy(),
							width = raster.width,
							height = raster.height
						)
					);
				},
				Err(err) => {
					failed += 1;
					eprintln!(
						"{}",
						tr!(@i18n, "example.render_error",
							name = &name,
							theme = theme_name,
							reason = err.to_string()
						)
					);
				},
			}
		}
	}
	if failed > 0 {
		return Err(tr!(@i18n, "example.failed", count = failed).into());
	}
	Ok(())
}

/// Writes `raster` as an 8-bit RGBA PNG, un-premultiplying alpha.
fn write_png(path: &Path, raster: &Raster) -> std::io::Result<()> {
	let pixels: Vec<_> = raster.pixels.iter().map(|px| px.unpremultiply()).collect();
	let file = BufWriter::new(File::create(path)?);
	stencil_image::encode_png(raster.width, raster.height, &pixels, file)
}
