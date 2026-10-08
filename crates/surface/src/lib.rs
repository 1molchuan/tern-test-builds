//! Tern Surface Protocol documents rendered natively.
//!
//! A program that speaks TSP (`docs/src/protocol/`) describes
//! its UI as a tree of semantic components; `stencil-term` keeps that tree as
//! a [`stencil_term::Surface`] document, and this crate draws it: a [`View`]
//! mounts three region elements into host elements (`main` flows in the
//! pane, `dock` is pinned by the host, `layer` holds overlays), diffs the
//! document into retained `stencil-ui` DOM on every [`View::sync`] (walking
//! only the subtrees whose stamps moved), fits what depends on measured
//! sizes once the frame is laid out ([`View::fit`]), styles every v1 kind
//! with the design system's tokens in both themes ([`SHEETS`]), clocks
//! motion itself ([`View::tick`]) and hands pointer actions back as
//! [`Output`]s.
//!
//! ```ignore
//! stencil_kit::add_sheets(ui, stencil_surface::SHEETS);
//! let mut view = View::mount(ui, Hosts { main, dock, layer });
//! // every frame:
//! let env = Env { surfaces: screen.surfaces(), dark, reduce_motion, program_colors: false,
//!     font: 13.0, cell: (7.8, 17.0), now: ui.now, viewport: Some((top, bottom)), visible: true,
//!     sized_headings: false, split_diffs: false, fold_work: false, chat: Chat::Reader,
//!     focused: true, caption: "", place: Place::default(), native_editing: true,
//!     markdown_composer: false, plain_links: false, run_code: true, native_output: true };
//! let synced = view.sync(ui, surface, &env);
//! ui.update(now); // the frame's style and layout
//! if view.fit(ui, surface, &env) || synced {
//!     let height = view.height(ui); // re-measure the block
//! }
//! for out in view.take() {
//!     match out {
//!         Output::Event(ev) => screen.surface_event(&ev),
//!         Output::Copy { text, .. } => clipboard.write(text),
//!         Output::Open { target, .. } => system.open(target),
//!         Output::Run { id, shell, code } => runs.start(id, shell, code), // then view.ran(…)
//!         Output::Stop(id) => runs.interrupt(id),
//!         Output::Forget(id) => runs.end(id),
//!         Output::Menu { .. }
//!         | Output::Reveal { .. }
//!         | Output::Zoom { .. }
//!         | Output::Diagram(_)
//!         | Output::Figure(_) => { /* host UI */ },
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
//!
//! A host's find shows its current match in surface text through the view
//! ([`find`]): opened if folded away, marked and measured for scrolling.

mod bar;
pub mod clock;
pub mod find;
mod flow;
pub mod fold;
pub mod icons;
pub mod kinds;
pub mod palette;
pub mod props;
pub mod text;
pub mod thoughts;
pub mod tokens;
pub mod view;

pub use self::{
	kinds::{
		editing::Op as EditOp,
		editor::{Edited, Misspelling},
		run::{Ran, RunId, Shell},
	},
	view::{
		Chat, CopiedTable, Env, Hosts, MarkdownAt, MenuItem, Output, Place, View, Viewport, Zoomed,
	},
};

/// The stylesheets (`name`, source) in cascade order, which hosts add once
/// ([`stencil_kit::add_sheets`]) after kit's and termview's, before their own.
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
	("surface-el.css", include_str!("../styles/el.css")),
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
