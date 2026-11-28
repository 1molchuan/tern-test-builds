//! Generates Tern's [`Icon`] from stencil-icons' glyphs and `svg/*.svg`
//! (`stencil-icons-build`).

use std::path::Path;

fn main() {
	stencil_icons_build::extend(Path::new("../icons/svg"), &[Path::new("svg")], "Icon");
}
