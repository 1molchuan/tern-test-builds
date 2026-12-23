stencil_i18n::catalog! {
	domain: "stencil-clawdi",
	files: ["locales/messages.toml"],
}

#[cfg(test)]
mod tests {
	use stencil_i18n::{Locale, with_locale};
	use stencil_window::{Doc, Mode, Shared};

	use super::CATALOG;
	use crate::{agents::reaction::AgentReaction, pet::Pet, shared::Data, state::SpeechKind};

	#[test]
	fn validates_catalog() {
		assert!(CATALOG.validate().is_ok());
	}

	#[test]
	fn locale_change_retranslates_a_visible_agent_bubble() {
		let mut pet = with_locale(Locale::EN, || {
			let mut pet = Pet::new(Shared::new(Data::ephemeral()), Mode::Headless);
			pet.apply_reaction(AgentReaction::finished("omp".into(), Some("Fix tests".into())));
			assert_eq!(pet.state.speech.as_deref(), Some("\"Fix tests\" finished."));
			pet
		});
		with_locale(Locale::EN_XA, || {
			pet.locale_changed();
			let speech = pet.state.speech.as_deref().unwrap();
			assert!(speech.starts_with('[') && speech.contains("Fix tests"), "{speech}");
			pet.speak("User text".into(), 4.0, SpeechKind::Notice);
		});
		with_locale(Locale::EN, || {
			pet.locale_changed();
			assert_eq!(pet.state.speech.as_deref(), Some("User text"));
		});
	}
}
