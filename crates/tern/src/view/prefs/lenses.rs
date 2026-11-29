//! The Lenses page: a section per family of built-in command lenses
//! ([`stencil_lens::FAMILIES`]), a row per lens (what it shows, the
//! commands it reads) with the switch that keeps it off
//! ([`Settings::lenses_disabled`](crate::settings::Settings::lenses_disabled)).

use stencil_kit::prefs::{row, section};
use stencil_lens::FAMILIES;

use super::Tern;

/// Builds the page.
pub fn build(app: &mut Tern) {
	for family in FAMILIES {
		let title = family.title();
		let sec = section(app, &title);
		for lens in family.lenses {
			let name = lens.name();
			let ctl = row(app, sec, &name, &lens.commands());
			let label = stencil_i18n::tr!(
				"prefs.lenses.title_name",
				title = stencil_i18n::Arg::display(&(title)),
				name = stencil_i18n::Arg::display(&(name))
			);
			super::off_switch(app, ctl, &label, lens.id.to_owned(), |s| &mut s.lenses_disabled);
		}
	}
}
