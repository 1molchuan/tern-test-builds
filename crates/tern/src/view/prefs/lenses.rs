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
		let sec = section(app, family.title);
		for lens in family.lenses {
			let ctl = row(app, sec, lens.name, lens.commands);
			let label = format!("{}: {}", family.title, lens.name);
			super::off_switch(app, ctl, &label, lens.id.to_owned(), |s| &mut s.lenses_disabled);
		}
	}
}
