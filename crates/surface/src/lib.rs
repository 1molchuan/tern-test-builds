//! Tern Surface Protocol documents rendered natively.
//!
//! A program that speaks TSP (`crates/tern/SURFACE_PROTOCOL.md`) describes
//! its UI as a tree of semantic components; `stencil-term` keeps that tree as
//! a [`stencil_term::Surface`] document, and this crate draws it: a [`View`]
//! mounts three region elements into host elements (`main` flows in the
//! pane, `dock` is pinned by the host, `layer` holds overlays), diffs the
//! document into retained `stencil-ui` DOM on every [`View::sync`] (walking
//! only the subtrees whose stamps moved), styles every v1 kind with the
//! design system's tokens in both themes ([`SHEETS`]), clocks motion itself
//! ([`View::tick`]) and hands pointer actions back as [`Output`]s.
//!
//! ```ignore
//! stencil_surface::add_sheets(ui);
//! let mut view = View::mount(ui, Hosts { main, dock, layer });
//! // every frame:
//! let env = Env { surfaces: screen.surfaces(), dark, reduce_motion, program_colors: false,
//!     font: 13.0, cell: (7.8, 17.0), now: ui.now, viewport: Some((top, bottom)), visible: true,
//!     sized_headings: false, split_diffs: false, fold_work: false, chat: Chat::Reader,
//!     focused: true, caption: "", native_editing: true, markdown_composer: false,
//!     plain_links: false };
//! if view.sync(ui, surface, &env) {
//!     let height = view.height(ui); // re-measure the block
//! }
//! for out in view.take() {
//!     match out {
//!         Output::Event(ev) => screen.surface_event(&ev),
//!         Output::Copy(text) => clipboard.write(text),
//!         Output::Open { target, .. } => system.open(target),
//!         Output::Menu { .. }
//!         | Output::Reveal { .. }
//!         | Output::Zoom { .. }
//!         | Output::Diagram(_) => { /* host UI */ },
//!     }
//! }
//! ```
//!
//! Module map: [`view`] (sync, events, virtualization of `main`), [`kinds`]
//! (one module per family of kinds), [`text`] (spans and the fitting
//! rules), [`tokens`] (tones, span tokens, omp theme tokens), [`palette`]
//! (the program palette as CSS variables), [`icons`] (the role/name icon
//! table), [`clock`] (timers and rates).
//!
//! Chat transcripts come in three skins ([`Chat`]): the regions carry
//! `sf-chat-reader`, `sf-chat-spine` or `sf-chat-console`, and the matching
//! `omp-chat-*.css` sheet, loaded after the `omp.*` role sheets, restyles
//! the one DOM those sheets style. Any skin can fold runs of tool calls and
//! thoughts under one "Worked · …" head ([`fold`], [`Env::fold_work`]), and
//! consecutive thoughts read as one disclosure ([`thoughts`]).

pub mod clock;
pub mod fold;
pub mod icons;
pub mod kinds;
pub mod palette;
pub mod props;
pub mod text;
pub mod thoughts;
pub mod tokens;
pub mod view;

use stencil_ui::Ui;

pub use self::{
	kinds::{
		editing::Op as EditOp,
		editor::{Edited, Misspelling},
	},
	view::{Chat, CopiedTable, Env, Hosts, MarkdownAt, MenuItem, Output, View, Zoomed},
};

/// The stylesheets (`name`, source) hosts load once, after kit's and
/// termview's, in cascade order.
///
/// The kinds in both themes come first, then the `omp.*` role sheets, then
/// one sheet per [`Chat`] style (each scoped to its region class), so a later
/// sheet's rule beats an earlier one's of equal specificity.
pub const SHEETS: &[(&str, &str)] = &[
	("surface.css", include_str!("../styles/surface.css")),
	("surface-content.css", include_str!("../styles/content.css")),
	("surface-data.css", include_str!("../styles/data.css")),
	("surface-list.css", include_str!("../styles/list.css")),
	("surface-input.css", include_str!("../styles/input.css")),
	("surface-lens.css", include_str!("../styles/lens.css")),
	("omp.css", include_str!("../styles/omp.css")),
	("omp-pickers.css", include_str!("../styles/omp-pickers.css")),
	("omp-prefs.css", include_str!("../styles/omp-prefs.css")),
	("omp-transcript.css", include_str!("../styles/omp-transcript.css")),
	("omp-tools.css", include_str!("../styles/omp-tools.css")),
	("omp-composer.css", include_str!("../styles/omp-composer.css")),
	("omp-panels.css", include_str!("../styles/omp-panels.css")),
	("omp-apps.css", include_str!("../styles/omp-apps.css")),
	("omp-chat-reader.css", include_str!("../styles/omp-chat-reader.css")),
	("omp-chat-spine.css", include_str!("../styles/omp-chat-spine.css")),
	("omp-chat-console.css", include_str!("../styles/omp-chat-console.css")),
];

/// Cascade line of the first [`SHEETS`] rule: after termview's sheet, which
/// hosts add at line 10 000.
const FIRST_LINE: u32 = 10_500;

/// Cascade line a host's sheets start at to follow every [`SHEETS`] rule.
pub const END_LINE: u32 = 20_000;

/// Each of [`SHEETS`] with its `line_offset`: the sheets laid end to end from
/// [`FIRST_LINE`], so every rule's cascade order is its place in the list.
fn placed() -> impl Iterator<Item = (&'static str, &'static str, u32)> {
	SHEETS.iter().scan(FIRST_LINE, |line, &(name, css)| {
		let offset = *line;
		*line += u32::try_from(css.lines().count()).expect("a sheet under 4G lines");
		Some((name, css, offset))
	})
}

/// Adds [`SHEETS`] to `ui`.
///
/// # Panics
/// When a sheet does not parse (a bug in this crate; the
/// `stylesheets_parse` test catches it).
pub fn add_sheets<A: 'static>(ui: &mut Ui<A>) {
	for (name, css, offset) in placed() {
		let errors = ui.add_sheet(name, css, offset);
		assert!(errors.is_empty(), "{name}: {errors:?}");
	}
}

#[cfg(test)]
mod tests {
	use super::{END_LINE, placed};

	/// Growing a sheet into the hosts' band would let their rules lose ties
	/// to surface rules and interleave with them.
	#[test]
	fn sheets_end_before_the_hosts_band() {
		let (name, css, offset) = placed().last().expect("sheets");
		let end = offset + u32::try_from(css.lines().count()).expect("small sheet");
		assert!(end < END_LINE, "{name} ends at line {end}, past {END_LINE}");
	}
}
