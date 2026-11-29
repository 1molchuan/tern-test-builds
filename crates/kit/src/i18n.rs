stencil_i18n::catalog! {
	domain: "stencil-kit",
	shipped: "../locales", [".toml"],
}

#[cfg(test)]
mod tests {
	use stencil_i18n::{Locale, with_locale};

	use super::CATALOG;

	#[test]
	fn validates_catalog() {
		assert!(CATALOG.validate().is_ok());
	}

	#[test]
	fn pseudo_localizes_label() {
		use crate::caret::CaretShape;

		with_locale(Locale::EN, || assert_eq!(CaretShape::Block.label(), "Block"));
		with_locale(Locale::EN_XA, || {
			let label = CaretShape::Block.label();
			assert!(label.starts_with('[') && label.ends_with(']'), "{label}");
		});
	}
}
