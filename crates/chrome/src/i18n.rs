stencil_i18n::catalog! {
	domain: "stencil-chrome",
	files: ["locales/messages.toml"],
}

#[cfg(test)]
mod tests {
	use stencil_i18n::{Locale, with_locale};
	use stencil_ui::{HasUi, Ui};

	use super::CATALOG;
	use crate::controls::{Controls, HasWindowControls, WindowControls};

	struct App {
		ui:       Ui<Self>,
		controls: WindowControls,
	}

	impl HasUi for App {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	impl HasWindowControls for App {
		fn window_controls(&mut self) -> &mut WindowControls {
			&mut self.controls
		}
	}

	#[test]
	fn validates_catalog() {
		assert!(CATALOG.validate().is_ok());
	}

	#[test]
	fn pseudo_localizes_label() {
		for locale in [Locale::EN, Locale::EN_XA] {
			with_locale(locale.clone(), || {
				let mut app = App { ui: Ui::new(), controls: WindowControls::default() };
				app.controls.force(&mut app.ui, Controls::Buttons);
				let close = app.ui.query_all(".csd-close").expect("a valid selector")[0];
				let title = app
					.ui
					.attr(close, "title")
					.and_then(|attr| attr.text())
					.unwrap();
				let label = app
					.ui
					.attr(close, "aria-label")
					.and_then(|attr| attr.text())
					.unwrap();
				assert_eq!(title, label);
				if locale == Locale::EN {
					assert_eq!(label, "Close");
				} else {
					assert!(label.starts_with('[') && label.ends_with(']'), "{label}");
				}
			});
		}
	}
}
