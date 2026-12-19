stencil_i18n::catalog! {
	domain: "stencil-tern-console",
	files: ["locales/messages.toml"],
}

#[cfg(test)]
mod tests {
	use stencil_i18n::{Locale, with_locale};

	use crate::unsupported_platform;

	#[test]
	fn validates_catalog() {
		super::CATALOG.validate().unwrap();
	}
	#[test]
	fn launcher_message_preserves_command_names() {
		assert_eq!(
			with_locale(Locale::EN, unsupported_platform),
			"tern-console is Tern's Windows console launcher (tern.com); run tern itself here",
		);
		let pseudo = with_locale(Locale::EN_XA, unsupported_platform);
		assert!(pseudo.starts_with('[') && pseudo.ends_with(']'), "{pseudo}");
		assert!(pseudo.contains("tern-console") && pseudo.contains("tern.com"), "{pseudo}");
		assert!(!pseudo.contains("run tern itself here"), "{pseudo}");
	}
}
