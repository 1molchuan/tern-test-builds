stencil_i18n::catalog! {
	domain: "stencil-devtools",
	shipped: "../locales", [
		"/author.toml",
		"/capture.toml",
		"/diagnostics.toml",
		"/inspect.toml",
		"/shell.toml",
	],
}

#[cfg(test)]
mod tests {
	use stencil_i18n::{Locale, with_locale};

	#[test]
	fn catalog_validates() {
		assert!(super::CATALOG.validate().is_ok());
	}

	#[test]
	fn localizes_devtools() {
		with_locale(Locale::EN_XA, || {
			assert_ne!(stencil_i18n::tr!("shell.name"), "DevTools");
			let title = stencil_i18n::tr!("shell.title", title = "Example");
			assert_ne!(title, "DevTools — Example");
			assert!(title.contains("Example"));
		});
	}
}
