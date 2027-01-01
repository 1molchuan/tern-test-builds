stencil_i18n::catalog! {
	domain: "stencil-acpchat",
	files: [
		"locales/messages.toml", "locales/git.toml", "locales/settings-claude.toml", "locales/settings-codex.toml",
		"locales/settings-copilot.toml", "locales/settings-agy.toml", "locales/settings-opencode.toml",
		"locales/settings-vibe.toml", "locales/settings-pi.toml", "locales/commands-claude.toml", "locales/commands-codex.toml",
		"locales/commands-copilot.toml", "locales/commands-agy.toml",
		"locales/commands-opencode.toml", "locales/commands-vibe.toml",
	],
}

#[cfg(test)]
mod tests {
	use stencil_i18n::{Locale, with_locale};

	#[test]
	fn validates() {
		assert_eq!(super::CATALOG.validate(), Ok(()));
	}

	#[test]
	fn pseudo_localizes() {
		with_locale(Locale::EN_XA, || {
			let text = stencil_i18n::tr!("model.retry");
			assert!(text.starts_with('['), "{text}");
			assert_ne!(text, "Retry");
		});
	}
}
