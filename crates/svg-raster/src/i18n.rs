stencil_i18n::catalog! {
	domain: "stencil-svg-raster",
	files: ["locales/messages.toml"],
}

#[cfg(test)]
mod tests {
	use stencil_i18n::{Locale, with_locale};

	use crate::RasterError;

	#[test]
	fn validates_catalog() {
		super::CATALOG.validate().unwrap();
	}

	#[test]
	fn raster_errors_use_the_active_locale() {
		for (error, message) in [
			(RasterError::Scale, "invalid SVG raster scale"),
			(RasterError::TooLarge, "image too large"),
		] {
			assert_eq!(with_locale(Locale::EN, || error.to_string()), message);
			assert_ne!(with_locale(Locale::EN_XA, || error.to_string()), message);
		}
	}
}
