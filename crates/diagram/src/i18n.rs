stencil_i18n::catalog! {
	domain: "stencil-diagram",
	files: ["locales/messages.toml"],
}

#[cfg(test)]
mod tests {
	use stencil_i18n::{Locale, with_locale};

	use crate::Error;

	#[test]
	fn validates_catalog() {
		super::CATALOG.validate().unwrap();
	}

	#[test]
	fn raster_error_uses_active_locale() {
		let error = Error::RasterSize { width: 1024, height: 768 };
		let english = with_locale(Locale::EN, || error.to_string());
		assert_eq!(english, "cannot allocate a 1024x768 raster");
		let pseudo = with_locale(Locale::EN_XA, || error.to_string());
		assert!(pseudo.starts_with('[') && pseudo.ends_with(']'), "{pseudo}");
		assert!(pseudo.contains("1024") && pseudo.contains("768"), "{pseudo}");
	}
}
