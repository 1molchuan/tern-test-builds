//! One module per family of kinds (`docs/src/elements/`).
//!
//! Each module has
//! `render(cx, node, m, pass)` for its kinds; the ones listed below also
//! have `fit(cx, node, m)` (runs after layout when [`Mounted::fit`] says)
//! and `unmount(ui, m)` (releases what dropping the element does not).
//!
//! Contract for a kind's `render`:
//! - `m.el` is the node's element (`.sf.sf-<kind>`, common props applied by the
//!   view). Build inside it on `pass.first`, patch on `pass.props`. Never
//!   `set_style` on `m.el` (inline style there is the common props'); classes,
//!   attributes and `ui.style(el).set(…)` are fine, but the common props
//!   replace that inline style on every props pass, so a value set there
//!   restyles whatever reads it each time: set one many descendants read (a
//!   gutter width) on a child the kind owns.
//! - Container kinds set `m.slot` (default `m.el`) and the view reconciles
//!   children into it after `render`.
//! - Kinds that own their children ([`Children::Own`]) are rendered on every
//!   change below them, call [`Cx::child`] for the children they show and set
//!   `m.kids` to exactly those ids; the view drops the rest.
//! - Kind state lives in `m.state::<T>()`.

use stencil_term::{Kind, Node};
use stencil_ui::{HasUi, NodeId, Tag, Ui};

use crate::view::{Cx, Mounted, Pass};

pub mod block;
pub mod button;
pub mod chart;
pub mod chips;
pub mod chrome;
pub mod code;
pub mod data;
pub mod diff;
pub mod editing;
pub mod editor;
pub mod effort;
pub mod el;
pub mod json;
pub mod layout;
pub mod list;
pub mod md;
pub mod media;
pub mod meter;
pub mod motion;
pub mod overlay;
pub mod picker;
pub mod prefs;
pub mod run;
pub mod stats;
pub mod term;
pub mod text;
pub mod tool;
pub mod viewer;
pub mod work;

/// How a kind's children are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Children {
	/// Leaf: children are ignored.
	None,
	/// The view reconciles them, in order, into the kind's slot.
	Slot,
	/// The kind places them itself (lists virtualize, status bars split).
	Own,
}

/// How `node` draws its children (an `el` by its `tag`).
pub fn children(node: &Node) -> Children {
	match node.kind() {
		Kind::El => el::children(node),
		Kind::Col | Kind::Row => Children::Slot,
		// A picker's children are its preview.
		Kind::Picker => Children::Slot,
		// A segment's children (a context `meter`) sit between its icon and text.
		Kind::Seg => Children::Slot,
		// An image's children are drawn over its picture.
		Kind::Image => Children::Slot,
		// Cards and sections put their `head` child in the header row (a
		// card its `end` child too).
		Kind::Card | Kind::Section | Kind::List | Kind::Status => Children::Own,
		// Overlays put their `end` child in the head and `foot` in the footer.
		Kind::Overlay => Children::Own,
		// Preview children go where their role says.
		Kind::Prefs => Children::Own,
		// A tool's body and an agent's expanded content.
		Kind::Tool | Kind::Agent => Children::Own,
		// A command block shows its native view or its raw output.
		Kind::Block => Children::Own,
		_ => Children::None,
	}
}

/// The element `node` gets (an `el` by its `tag`).
pub fn tag(node: &Node) -> Tag {
	match node.kind() {
		Kind::El => el::tag(node),
		Kind::Badge
		| Kind::Kbd
		| Kind::Icon
		| Kind::Spinner
		| Kind::Shimmer
		| Kind::Elapsed
		| Kind::Rate
		| Kind::Effort => Tag::Span,
		Kind::Button => Tag::Button,
		_ => Tag::Div,
	}
}

/// Builds or patches `node` (see the module docs).
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	match node.kind() {
		Kind::Col | Kind::Row | Kind::Card | Kind::Section | Kind::Rule | Kind::Spacer => {
			layout::render(cx, node, m, pass);
		},
		Kind::Text => text::render(cx, node, m, pass),
		Kind::Md => md::render(cx, node, m, pass),
		Kind::Code => code::render(cx, node, m, pass),
		Kind::Diff => diff::render(cx, node, m, pass),
		Kind::Ansi | Kind::Rows => term::render(cx, node, m, pass),
		Kind::Math | Kind::Image => media::render(cx, node, m, pass),
		Kind::Media => viewer::render(cx, node, m, pass),
		Kind::Kv | Kind::Table | Kind::Tree | Kind::Json => data::render(cx, node, m, pass),
		Kind::Badge | Kind::Kbd | Kind::Icon => chips::render(cx, node, m, pass),
		Kind::Button => button::render(cx, node, m, pass),
		Kind::Stats => stats::render(cx, node, m, pass),
		Kind::Spinner | Kind::Shimmer | Kind::Elapsed | Kind::Progress | Kind::Rate => {
			motion::render(cx, node, m, pass);
		},
		Kind::List | Kind::Item | Kind::Tabs => list::render(cx, node, m, pass),
		Kind::Editor | Kind::Input => editor::render(cx, node, m, pass),
		Kind::Status | Kind::Seg | Kind::Toast => chrome::render(cx, node, m, pass),
		Kind::Overlay => overlay::render(cx, node, m, pass),
		Kind::Picker => picker::render(cx, node, m, pass),
		Kind::Prefs => prefs::render(cx, node, m, pass),
		Kind::Chart => chart::render_chart(cx, node, m, pass),
		Kind::Meter => meter::render(cx, node, m, pass),
		Kind::Effort => effort::render(cx, node, m, pass),
		Kind::Tool => tool::render(cx, node, m, pass),
		Kind::Checklist | Kind::Agent => work::render(cx, node, m, pass),
		Kind::Block => block::render(cx, node, m, pass),
		Kind::El => el::render(cx, node, m, pass),
	}
}

/// Whether a collapsible node (card, section, tool, agent) is drawn
/// collapsed; `None` for anything that does not collapse.
pub fn collapsed(m: &Mounted) -> Option<bool> {
	match m.kind {
		Kind::Tool => tool::collapsed(m),
		Kind::Agent | Kind::Checklist => work::collapsed(m),
		_ => layout::collapsed(m),
	}
}

/// Restores natural text and status widths before the level's shared
/// measurement.
pub fn unfit<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	match node.kind() {
		Kind::Text => text::unfit(cx, node, m),
		Kind::Status => chrome::unfit(cx, m),
		_ => {},
	}
}

/// Fits `node` to its measured size (layout is up to date).
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	match node.kind() {
		Kind::Card => layout::fit(cx, node, m),
		Kind::Text => text::fit(cx, node, m),
		Kind::Diff => diff::fit(cx, node, m),
		Kind::Code => code::clamp(cx, node, m),
		Kind::Ansi | Kind::Rows => term::fit(cx, node, m),
		Kind::Kv | Kind::Table | Kind::Tree | Kind::Json => data::fit(cx, node, m),
		Kind::Md => md::fit(cx, node, m),
		Kind::Editor | Kind::Input => editor::fit(cx, node, m),
		Kind::Status | Kind::Seg => chrome::fit(cx, node, m),
		Kind::Overlay => overlay::fit(cx, node, m),
		Kind::Picker => picker::fit(cx, node, m),
		Kind::Prefs => prefs::fit(cx, node, m),
		Kind::Tool => tool::fit(cx, node, m),
		Kind::Checklist => work::fit(cx, node, m),
		_ => {},
	}
}

/// Updates output windows and caret scrolling after the level's fits are laid
/// out.
pub fn settle<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	match node.kind() {
		Kind::Ansi | Kind::Rows => term::settle(cx, m),
		Kind::Editor | Kind::Input => editor::settle(cx, node, m),
		Kind::Code => code::fit(cx, node, m),
		Kind::List => list::fit(cx, node, m),
		Kind::Md => run::settle(cx, node.id()),
		_ => {},
	}
}

/// Leaves a `code` or `diff` block's finished highlight in the app-wide
/// [`code::Memo`] as it goes; nothing for any other node.
pub fn keep_highlight(m: &mut Mounted) {
	match m.kind {
		Kind::Code => code::unmount(m),
		Kind::Diff => diff::unmount(m),
		_ => {},
	}
}

/// The element `m`'s hover card opens over ([`crate::hovercard`]): its
/// element, or the part a kind keeps it to (an agent's row).
pub fn card_host(m: &Mounted) -> NodeId {
	match m.kind {
		Kind::Agent => work::card_host(m),
		_ => None,
	}
	.unwrap_or(m.el)
}

/// Releases what dropping `m`'s element does not (images, the host's media
/// viewers, a code block's fold heads hosting hover cards).
///
/// Node `id` is still in the document when a window let go of it. Toasts
/// outlive their element in `State::toasts` ([`chrome::prune`]).
pub fn unmount<A: 'static>(
	ui: &mut Ui<A>,
	st: &mut crate::view::State,
	id: Option<&str>,
	m: &mut Mounted,
) {
	match m.kind {
		Kind::Code => {
			code::unhost(&mut st.hover, m);
			keep_highlight(m);
		},
		Kind::Diff => keep_highlight(m),
		Kind::Md => md::unmount(ui, st, id, m),
		Kind::Image => media::unmount(ui, st, m),
		Kind::Media => viewer::unmount(&mut st.out, m),
		Kind::Picker => picker::unmount(st, m),
		_ => {},
	}
}
