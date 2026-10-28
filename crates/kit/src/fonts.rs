//! The page's `@font-face` fonts (index.html L8-11), compiled into the binary
//! from the repository's `assets/fonts` (Git LFS).

use stencil_ui::text::{Error, Family, FontSystem};

/// `(family, font file, CSS weight range)` per `@font-face`.
const FACES: [(&str, &[u8], (f32, f32)); 4] = [
	("Geist", include_bytes!("../../../assets/fonts/GeistVariable.ttf"), (100.0, 900.0)),
	(
		"Ioskeley Mono Term",
		include_bytes!("../../../assets/fonts/IoskeleyMonoTerm-Regular.ttf"),
		(400.0, 400.0),
	),
	(
		"Ioskeley Mono Term",
		include_bytes!("../../../assets/fonts/IoskeleyMonoTerm-Medium.ttf"),
		(500.0, 600.0),
	),
	("Excalifont", include_bytes!("../../../assets/fonts/Excalifont-Regular.ttf"), (400.0, 400.0)),
];

/// `(name, font file)` of the faces the cascade tries, in order, for what a
/// run's page family lacks on the web, where no installed font backs them
/// (the cascade never walks the other page families): Inter's symbols and
/// scripts, then the remaining symbol blocks, then emoji.
/// `crates/kit/tools/web-fonts.py` (`just web-fonts`) builds them.
#[cfg(target_arch = "wasm32")]
const FALLBACKS: [(&str, &[u8]); 3] = [
	("Inter", include_bytes!("../../../assets/fonts/web/Inter-Fallback.ttf")),
	("DejaVu Sans", include_bytes!("../../../assets/fonts/web/DejaVuSans-Fallback.ttf")),
	("Twemoji Mozilla", include_bytes!("../../../assets/fonts/web/Twemoji.ttf")),
];

/// The page fonts' files, for rasterizers outside the text stack (diagrams).
pub fn files() -> impl Iterator<Item = &'static [u8]> {
	FACES.iter().map(|&(_, data, _)| data)
}

/// Registers Geist, Ioskeley Mono Term and Excalifont, and maps the generic
/// families onto them for hosts without system fonts.
///
/// The system's own families win where they exist. On the web it also
/// registers fallback faces for the cascade (symbols, Greek, Cyrillic, emoji).
///
/// # Errors
/// The first font that does not parse (a Git LFS pointer when the checkout
/// never ran `git lfs pull`).
pub fn register(fonts: &mut FontSystem) -> Result<(), Error> {
	let _span = tracing::debug_span!("register_fonts", faces = FACES.len()).entered();
	for (family, data, weight) in FACES {
		fonts
			.add_face_data(family, data, weight, false)
			.inspect_err(|e| tracing::warn!(family, error = %e, "cannot parse a font"))?;
	}
	#[cfg(target_arch = "wasm32")]
	for (name, data) in FALLBACKS {
		fonts
			.add_fallback_data(name, data, 0)
			.inspect_err(|e| tracing::warn!(name, error = %e, "cannot parse a font"))?;
	}
	fonts.alias(Family::SystemUi, "Geist");
	fonts.alias(Family::Named("sans-serif".to_owned()), "Geist");
	fonts.alias(Family::Monospace, "Ioskeley Mono Term");
	fonts.alias(Family::Named("monospace".to_owned()), "Ioskeley Mono Term");
	fonts.alias(Family::Cursive, "Excalifont");
	Ok(())
}
