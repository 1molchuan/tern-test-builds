//! The page's `@font-face` fonts (index.html L8-11), compiled into the binary
//! from the repository's `assets/fonts` (Git LFS).

use stencil_ui::text::{Error, Family, FontSystem};

/// `(family, font file, CSS weight range)` per `@font-face`.
const FACES: [(&str, &[u8], (f32, f32)); 4] = [
	("Geist", include_bytes!("../../../assets/fonts/GeistVariable.ttf"), (100.0, 900.0)),
	(
		"Berkeley Mono",
		include_bytes!("../../../assets/fonts/BerkeleyMonoNerdFont-Regular.ttf"),
		(400.0, 400.0),
	),
	(
		"Berkeley Mono",
		include_bytes!("../../../assets/fonts/BerkeleyMonoNerdFont-Medium.ttf"),
		(500.0, 600.0),
	),
	("Excalifont", include_bytes!("../../../assets/fonts/Excalifont-Regular.ttf"), (400.0, 400.0)),
];

/// The page fonts' files, for rasterizers outside the text stack (diagrams).
pub fn files() -> impl Iterator<Item = &'static [u8]> {
	FACES.iter().map(|&(_, data, _)| data)
}

/// Registers Geist, Berkeley Mono and Excalifont, and maps the generic
/// families onto them for hosts without system fonts (the system's own
/// families win where they exist).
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
	fonts.alias(Family::SystemUi, "Geist");
	fonts.alias(Family::Named("sans-serif".to_owned()), "Geist");
	fonts.alias(Family::Monospace, "Berkeley Mono");
	fonts.alias(Family::Named("monospace".to_owned()), "Berkeley Mono");
	fonts.alias(Family::Cursive, "Excalifont");
	Ok(())
}
