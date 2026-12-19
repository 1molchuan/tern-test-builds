stencil_i18n::catalog! {
	domain: "stencil-markdown",
	files: ["locales/messages.toml"],
}

#[cfg(test)]
mod tests {
	use stencil_i18n::{Locale, with_locale};

	use super::CATALOG;

	#[test]
	fn catalog_validates() {
		assert!(CATALOG.validate().is_ok());
	}

	#[test]
	fn pseudo_locale_changes_text() {
		with_locale(Locale::EN_XA, || {
			assert_ne!(stencil_i18n::tr!("view.front_matter"), "Front matter");
		});
	}
}
