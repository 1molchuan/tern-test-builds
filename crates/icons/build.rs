//! Generates the [`Icon`] set from `svg/*.svg` (`stencil-icons-build`).

use std::path::Path;

fn main() {
	stencil_icons_build::generate(&[Path::new("svg")], "Icon", "file");
}
