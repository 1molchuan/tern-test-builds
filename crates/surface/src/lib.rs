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
//! let env = Env { surfaces: screen.surfaces(), dark, reduce_motion,
//!     font: 13.0, ui_font: 13.0, cell: (7.8, 17.0), advance: 7.8, now: ui.now,
//!     visible: true, sized_headings: false, theme_markdown: false, split_diffs: false,
//!     tab_width: 3, fold_work: false,
//!     expand_thoughts: false, thought_lines: 1, wrap_code: true, chat: Chat::Reader,
//!     focused: true,
//!     fold_unfocused: true,
//!     window_focused: true, phone: false, caption: Caption::default(),
//!     place: Place::default(), dir: "", tags: Tags::default(), chat_width: ChatWidth::Standard,
//!     intro: Intro::Shockwave,
//!     settings_window: false, native_editing: true, markdown_composer: false,
//!     plain_links: false, run_code: true, native_output: true,
//!     images: Some(images.clone()), images_version: images.revision(), web: None };
//! let synced = view.sync(ui, surface, &env);
//! ui.update(now); // the frame's style and layout
//! if view.fit(ui, surface, &env) || synced {
//!     let height = view.height(ui); // re-measure the block
//! }
//! for out in view.take() {
//!     match out {
//!         Output::Event(ev) => screen.surface_event(&ev),
//!         Output::Typed(text) => term.write(text.as_bytes()),
//!         Output::Escape => term.press(Key::Escape, Mods::EMPTY),
//!         Output::Press(keys) => keys.into_iter().for_each(|k| { term.press(k, Mods::EMPTY); }),
//!         Output::Copy { text, .. } => clipboard.write(text),
//!         Output::Open { target, .. } => system.open(target),
//!         Output::Run { id, shell, code, cwd } => runs.start(id, shell, code, cwd), // then view.ran(…)
//!         Output::Stop(id) => runs.interrupt(id),
//!         Output::Forget(id) => runs.end(id),
//!         Output::Media { node, el, path, rev, link } => viewers.mount(node, el, path, rev, link),
//!         Output::Unmedia { node } => viewers.unmount(node),
//!         Output::Crashed => view.focus_crash(ui), // when its page fills the pane
//!         Output::Haptic(h) => haptics.play(h), // where there is an actuator
//!         Output::Menu { .. }
//!         | Output::FieldMenu { .. }
//!         | Output::Reveal { .. }
//!         | Output::Zoom { .. }
//!         | Output::Annotate { .. } // then a `change` for its node, once drawn on
//!         | Output::Image { .. }
//!         | Output::Diagram(_)
//!         | Output::Pasted { .. }
//!         | Output::Figure { .. }
//!         | Output::Model { .. } => { /* host UI */ },
//!     }
//! }
//! for out in view.unmount(ui) { /* the `Output::Unmedia` of the slots still shown */ }
//! ```
//!
//! Module map: [`view`] (sync, events, virtualization of `main`), [`kinds`]
//! (one module per family of kinds), [`text`] (spans and the fitting
//! rules), [`tokens`] (tones, span tokens, omp theme tokens), [`icons`] (the
//! role/name icon table), [`clock`] (timers and rates), [`hovercard`] (the
//! floating cards of nodes' `hovercard` trees), [`tray`] (omp's live cards
//! over the composer).
//!
//! The host owns images a document names but does not carry: an `md` node's
//! `![alt](src)` images resolve through [`Env::images`], which the host
//! answers (a path, `file://`, `data:` or an address, decoded off the UI
//! thread), and it bumps [`Env::images_version`] when one lands, so a view
//! asks again and draws it in place.
//!
//! Chat transcripts come in three skins ([`Chat`]): the regions carry
//! `sf-chat-reader`, `sf-chat-spine` or `sf-chat-console`, and the matching
//! `omp-chat-*.css` sheet, loaded after the `omp.*` role sheets, restyles
//! the one DOM those sheets style. Any skin can fold runs of tool calls and
//! thoughts to a line per step under one "Worked for …" head ([`fold`],
//! [`Env::fold_work`]), and consecutive thoughts read as one disclosure
//! ([`thoughts`]), or as plain open text that never folds
//! ([`Env::expand_thoughts`]). A skin whose composer floats (Reader) seats it
//! in the middle of an empty chat, under omp's welcome and over its notices,
//! until the first prompt ([`View::slot`]).
//!
//! A host's find shows its current match in surface text through the view
//! ([`find`]): opened if folded away, marked and measured for scrolling.

pub mod agents;
mod attach;
mod bar;
pub mod clock;
mod dino;
mod drag;
pub mod files;
pub mod find;
pub mod fleet;
mod flow;
pub mod fold;
pub mod haptic;
mod hold;
pub mod hovercard;
mod i18n;
pub mod icons;
pub mod irc;
pub mod kinds;
mod page;
pub mod props;
mod rewind;
mod swipe;
pub mod tape;
pub mod text;
pub mod thoughts;
pub mod tokens;
mod transition;
pub mod tray;
pub mod view;
mod work_changes;
mod work_review;

use stencil_ui::{Sheet, sheet};
pub(crate) use view::Float;

pub use self::{
	haptic::Haptic,
	kinds::{
		editing::{Op as EditOp, Sent as EditSent},
		editor::{Copied, CopiedDecor, Edited, Misspelling, OMP_RICHTEXT_FLAVOR, OMP_RICHTEXT_MIME},
		meter::Wave,
		run::{Ran, RunId, Shell},
	},
	view::{
		Attachment, AttachmentKind, Caption, CaptionState, Chat, ChatWidth, Checkout, CommitCard,
		CopiedTable, Draft, Env, FileKind, Hosts, Intro, MarkdownAt, MenuItem, Output, Place, Pull,
		ReadId, Tags, View, Zoomed,
	},
};

/// The stylesheets in cascade order, which hosts add once
/// ([`stencil_kit::add_sheets`]) after kit's and termview's, before their own.
///
/// The kinds in both themes come first, then the `ask.*` and `omp.*` role
/// sheets (first-party programs' looks, refining the kinds through
/// `data-role`), then one sheet per [`Chat`] style, so a later sheet's rule
/// beats an earlier one's of equal specificity. Each chat style is an
/// `@scope` rooted at its region class and limited by the other two
/// (`@scope (.sf-chat-reader) to (.sf-chat-spine, .sf-chat-console)`), so a
/// region of one style inside another's takes none of the outer style's
/// rules, and the nearest region's win. The role sheets' region-rooted rules
/// (`.sf-main …`, `.sf-region.sf-dock …`) are `@scope (.sf-main)` /
/// `@scope (.sf-region)` with `:scope` keeping their specificity: on one
/// region element every scope has the same proximity, so source order still
/// settles them against the chat styles.
/// A scoped rule beats an unscoped one of equal specificity wherever it
/// stands, so a region rule a later unscoped rule overrides at equal
/// specificity stays unscoped. Their own tokens (`--rd-*`, `--sp-*`, `--cn-*`)
/// and the transcript's rhythm (`--sf-turn-gap`, `--sf-work-gap`) are scoped
/// defaults in the `defaults` cascade layer: any unlayered rule, a chat style's
/// or the host app's, sets them at any specificity. The phone's
/// (`html.tn-phone`) come last: on a phone they win over every chat style.
pub const SHEETS: &[Sheet] = &[
	sheet!("surface.css", "../styles/surface.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-crash.css", "../styles/crash.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-content.css", "../styles/content.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-doc.css", "../styles/doc.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-data.css", "../styles/data.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-list.css", "../styles/list.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-input.css", "../styles/input.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-controls.css", "../styles/controls.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-lens.css", "../styles/lens.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-el.css", "../styles/el.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-attachment.css", "../styles/attachment.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-avatar.css", "../styles/avatar.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-breadcrumb.css", "../styles/breadcrumb.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-buttons.css", "../styles/buttons.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-calendar.css", "../styles/calendar.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-carousel.css", "../styles/carousel.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-cite.css", "../styles/cite.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-drag.css", "../styles/drag.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-empty.css", "../styles/empty.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-field.css", "../styles/field.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-menu.css", "../styles/menu.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-menubar.css", "../styles/menubar.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-message.css", "../styles/message.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-nav.css", "../styles/nav.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-otp.css", "../styles/otp.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-pager.css", "../styles/pager.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-questions.css", "../styles/questions.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-scroll.css", "../styles/scroll.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-select.css", "../styles/select.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-skeleton.css", "../styles/skeleton.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-slider.css", "../styles/slider.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-split.css", "../styles/split.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-stacktrace.css", "../styles/stacktrace.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-suggestions.css", "../styles/suggestions.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-switch.css", "../styles/switch.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-trace.css", "../styles/trace.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-web.css", "../styles/web.css", tokens = "styles/sheets.tokens"),
	sheet!("ask.css", "../styles/ask.css", tokens = "styles/sheets.tokens"),
	sheet!("omp.css", "../styles/omp.css", tokens = "styles/sheets.tokens"),
	sheet!("omp-pickers.css", "../styles/omp-pickers.css", tokens = "styles/sheets.tokens"),
	sheet!("omp-prefs.css", "../styles/omp-prefs.css", tokens = "styles/sheets.tokens"),
	sheet!("omp-transcript.css", "../styles/omp-transcript.css", tokens = "styles/sheets.tokens"),
	sheet!("surface-work-review.css", "../styles/work-review.css", tokens = "styles/sheets.tokens"),
	sheet!(
		"surface-work-review-inspector.css",
		"../styles/work-review-inspector.css",
		tokens = "styles/sheets.tokens"
	),
	sheet!(
		"surface-work-review-patch.css",
		"../styles/work-review-patch.css",
		tokens = "styles/sheets.tokens"
	),
	sheet!("omp-tools.css", "../styles/omp-tools.css", tokens = "styles/sheets.tokens"),
	sheet!("omp-composer.css", "../styles/omp-composer.css", tokens = "styles/sheets.tokens"),
	sheet!("omp-agents.css", "../styles/omp-agents.css", tokens = "styles/sheets.tokens"),
	sheet!("omp-panels.css", "../styles/omp-panels.css", tokens = "styles/sheets.tokens"),
	sheet!("omp-apps.css", "../styles/omp-apps.css", tokens = "styles/sheets.tokens"),
	sheet!("omp-tray.css", "../styles/omp-tray.css", tokens = "styles/sheets.tokens"),
	sheet!("omp-fleet.css", "../styles/omp-fleet.css", tokens = "styles/sheets.tokens"),
	sheet!("omp-tape.css", "../styles/omp-tape.css", tokens = "styles/sheets.tokens"),
	sheet!("omp-chat-reader.css", "../styles/omp-chat-reader.css", tokens = "styles/sheets.tokens"),
	sheet!("omp-chat-spine.css", "../styles/omp-chat-spine.css", tokens = "styles/sheets.tokens"),
	sheet!(
		"omp-chat-console.css",
		"../styles/omp-chat-console.css",
		tokens = "styles/sheets.tokens"
	),
	sheet!("omp-phone.css", "../styles/omp-phone.css", tokens = "styles/sheets.tokens"),
	sheet!(
		"omp-phone-pickers.css",
		"../styles/omp-phone-pickers.css",
		tokens = "styles/sheets.tokens"
	),
	sheet!(
		"omp-phone-panels.css",
		"../styles/omp-phone-panels.css",
		tokens = "styles/sheets.tokens"
	),
	sheet!("omp-phone-forms.css", "../styles/omp-phone-forms.css", tokens = "styles/sheets.tokens"),
	sheet!("omp-chat-rewind.css", "../styles/omp-chat-rewind.css", tokens = "styles/sheets.tokens"),
	sheet!("omp-chat-touch.css", "../styles/omp-chat-touch.css", tokens = "styles/sheets.tokens"),
	sheet!("omp-compact.css", "../styles/omp-compact.css", tokens = "styles/sheets.tokens"),
];
