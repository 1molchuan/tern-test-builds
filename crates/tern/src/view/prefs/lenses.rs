//! The Lenses page: a section per family of built-in command lenses
//! ([`stencil_lens::FAMILIES`]), a row per lens (what it shows, the
//! commands it reads) with the switch that keeps it off
//! ([`Settings::lenses_disabled`](crate::settings::Settings::lenses_disabled)).

use stencil_kit::prefs::{self as kit, row, section};
use stencil_lens::FAMILIES;
use stencil_ui::Document;

use super::TernPrefsModel;

/// Builds the page.
pub fn build(doc: &mut Document, prefs: kit::Prefs, model: &mut TernPrefsModel) {
	for family in FAMILIES {
		let title = family.title();
		let sec = section(doc, prefs, &title);
		for lens in family.lenses {
			let name = lens.name();
			let ctl = row(doc, prefs, sec, &name, &lens.commands());
			let label = stencil_i18n::tr!(
				"prefs.lenses.title_name",
				title = stencil_i18n::Arg::display(&(title)),
				name = stencil_i18n::Arg::display(&(name))
			);
			super::off_switch(doc, prefs, model, ctl, &label, lens.id.to_owned(), |s| {
				&mut s.lenses_disabled
			});
		}
	}
}
