//! The page's `@font-face` fonts (index.html L8-11).

use std::{borrow::Cow, io};

use stencil_ui::text::{Error, Family, FontSystem};

use crate::assets;

/// `(family, file under assets/fonts, CSS weight range)` per `@font-face`.
const FACES: [(&str, &str, (f32, f32)); 4] = [
	("Geist", "GeistVariable.ttf", (100.0, 900.0)),
	("Berkeley Mono", "BerkeleyMonoNerdFont-Regular.ttf", (400.0, 400.0)),
	("Berkeley Mono", "BerkeleyMonoNerdFont-Medium.ttf", (500.0, 600.0)),
	("Excalifont", "Excalifont-Regular.ttf", (400.0, 400.0)),
];

/// The page fonts' files, for rasterizers outside the text stack (diagrams).
pub fn files() -> impl Iterator<Item = io::Result<Cow<'static, [u8]>>> {
	FACES
		.iter()
		.map(|(_, file, _)| assets::read(&format!("fonts/{file}")))
}

/// Registers Geist, Berkeley Mono and Excalifont from [`assets::read`], and
/// maps the generic families onto them for hosts without system fonts (the
/// system's own families win where they exist).
///
/// # Errors
/// The first font file that cannot be read or parsed.
pub fn register(fonts: &mut FontSystem) -> Result<(), Error> {
	let _span = tracing::debug_span!("register_fonts", faces = FACES.len()).entered();
	for (family, file, weight) in FACES {
		let path = format!("fonts/{file}");
		let data = assets::read(&path)
			.inspect_err(|e| tracing::warn!(%path, error = %e, "cannot read a font file"))
			.map_err(|source| Error::Io { path: path.into(), source })?;
		fonts
			.add_face_data(family, data.into_owned(), weight, false)
			.inspect_err(|e| tracing::warn!(file, error = %e, "cannot parse a font"))?;
	}
	fonts.alias(Family::SystemUi, "Geist");
	fonts.alias(Family::Named("sans-serif".to_owned()), "Geist");
	fonts.alias(Family::Monospace, "Berkeley Mono");
	fonts.alias(Family::Named("monospace".to_owned()), "Berkeley Mono");
	fonts.alias(Family::Cursive, "Excalifont");
	Ok(())
}
