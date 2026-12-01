stencil_i18n::catalog! {
	domain: "db",
	files: ["locales/messages.toml"],
}

#[cfg(test)]
mod tests {
	use stencil_i18n::{Locale, with_locale};

	#[test]
	fn english_catalog_is_valid() {
		assert!(super::CATALOG.validate().is_ok());
	}

	#[test]
	fn pseudo_locale_changes_the_message() {
		let english = stencil_i18n::tr!("database.closed");
		let pseudo = with_locale(Locale::EN_XA, || stencil_i18n::tr!("database.closed"));
		assert_ne!(english, pseudo);
	}
}
