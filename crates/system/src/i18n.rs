stencil_i18n::catalog! {
	domain: "stencil-system",
	files: ["locales/messages.toml"],
}

#[cfg(test)]
mod tests {
	use stencil_i18n::{Locale, with_locale};

	#[test]
	fn catalog_validates() {
		super::CATALOG.validate().unwrap();
	}

	#[test]
	fn english_and_pseudo_locale() {
		let text = || stencil_i18n::tr!("command.empty_line");
		assert_eq!(with_locale(Locale::EN, text), "an empty line");
		let pseudo = with_locale(Locale::EN_XA, text);
		assert!(pseudo.starts_with('['), "{pseudo}");
		assert_ne!(pseudo, "an empty line");
	}
}
