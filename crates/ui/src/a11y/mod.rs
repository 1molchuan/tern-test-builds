//! Accessibility: the document as an [AccessKit](accesskit) tree for the
//! platform accessibility APIs (`VoiceOver`, Narrator, screen readers), and
//! assistive-technology actions back into the document.
//!
//! # The tree
//!
//! [`Document::accessibility_update`] maps the laid-out document the way a
//! browser does (HTML-AAM and WAI-ARIA 1.2):
//!
//! - The root is a `Window` node named by the window title; `html` and `body`
//!   are not exposed, their content hangs off the window.
//! - Roles come from tags (`button`, `a[href]` → link, `input` / `textarea` →
//!   text inputs, `h1`–`h4` → headings with a level, lists, tables, `nav` /
//!   `main` / `aside` / `header` / `footer` / named `section` / `article`
//!   landmarks, `img` and named `svg` → images, `hr` → separator, `code`,
//!   `mark`, `del`) and are overridden by the first recognized `role` token
//!   (`presentation` / `none` hide the element but keep its content, unless it
//!   is focusable). Generic elements that are clickable (a `Click` handler) or
//!   focusable become groups, generic scroll containers scroll views; other
//!   generic elements are containers platform adapters flatten.
//! - Names follow accname: `aria-labelledby` > `aria-label` > native
//!   (`<label>`, `alt`, a field's `title` then `placeholder`) > content (for
//!   name-from-content roles: buttons, links, headings, cells, menu items,
//!   options, tabs, …) > `title`. Descriptions come from `aria-describedby`,
//!   else a `title` not used as the name.
//! - States: disabled (`disabled` on controls, `aria-disabled`), focusable and
//!   focused, `aria-checked` (with `mixed`), `aria-pressed`, `aria-expanded`,
//!   `aria-selected`, `aria-current`, `aria-haspopup`, `aria-level`,
//!   `aria-setsize` / `aria-posinset` (set on each item; the position becomes
//!   AccessKit's zero-based `position_in_set`), `aria-value*`, `aria-modal`,
//!   live regions (`aria-live`, `aria-atomic`, `aria-busy`, and the implicit
//!   ones of `alert`, `status`, `log`), read-only, required, placeholder.
//! - Text nodes are `Label` nodes whose value is their (whitespace-collapsed)
//!   text; content of roles with presentational children (buttons, tabs,
//!   options, checkboxes, images, …) only feeds their name.
//! - Pruned: `display: none` (and `[hidden]`), `aria-hidden="true"` and `inert`
//!   subtrees, generated pseudo-elements, SVG content, unnamed `svg` icons and
//!   generic leaves with nothing to say. `visibility: hidden` elements are
//!   skipped but their visible descendants stay.
//! - Bounds are the border boxes in viewport CSS px (the host's view points)
//!   through transforms and scroll offsets; scroll containers report their
//!   scroll position and range and clip their children (AccessKit drops
//!   children scrolled far out of view).
//!
//! Text fields expose their value (masked for `type="password"`), their
//! caret and selection as a `text_selection`, and one `TextRun` child per
//! visual line (split every 255 characters) with character lengths
//! (grapheme clusters), per-character positions and widths from the shaped
//! paragraph, and word starts matching option-arrow motion, so a screen
//! reader can read and move by character, word and line. Elements with an
//! edit context ([`crate::input::edit`]) are text boxes (multi-line and
//! read-only per the context) exposing the window of text their app reports
//! the same way, one run per line bounded by the line boxes the app gives,
//! in place of their DOM content; `SetTextSelection` and
//! `ReplaceSelectedText` on them reach the app as
//! [`crate::BeforeInput::Select`] and [`crate::BeforeInput::Insert`].
//!
//! Node ids are stable per element ([`node_id`]: the slotmap key); the
//! window is [`WINDOW`]. Every update carries every node (simple and
//! correct); [`Document::generation`] tells whether anything changed since
//! the last one.
//!
//! # Actions
//!
//! [`Ui::accessibility_action`] performs an assistive technology's request:
//! `Click` (and `Expand` / `Collapse`) runs the element's primary-click path
//! (`PointerDown`, `:active`, focus, `PointerUp`, `Click`), `Focus` / `Blur`
//! move keyboard focus, `ScrollIntoView` and the scroll actions scroll
//! containers, `SetValue` / `ReplaceSelectedText` edit a text field through
//! its normal edit path (undo, `Input` events), `SetTextSelection` moves its
//! caret, `ShowContextMenu` sends the secondary press apps open context menus
//! from, `Increment` / `Decrement` send `ArrowUp` / `ArrowDown` to the
//! element.

mod build;
mod names;
mod roles;
#[cfg(test)]
mod tests;
pub(crate) mod text;

pub use accesskit;
use accesskit::{ActionRequest, TextSelection, TreeUpdate};
use rustc_hash::FxHashMap;
use slotmap::{Key, KeyData};

use crate::{Atom, Document, EventKind, NodeId, Ui};

/// The id of the tree's root `Window` node.
pub const WINDOW: accesskit::NodeId = accesskit::NodeId(0);

/// Bit 32 of an element id: the low bit of its slotmap version, always set
/// for live keys. Text runs and [`WINDOW`] leave it clear.
const ELEMENT_BIT: u64 = 1 << 32;

/// The AccessKit id of element `id` (its slotmap key, stable while the
/// element lives).
pub fn node_id(id: NodeId) -> accesskit::NodeId {
	accesskit::NodeId(id.data().as_ffi())
}

/// The element behind AccessKit id `id`; `None` for [`WINDOW`], text runs and
/// removed elements.
pub fn element(doc: &Document, id: accesskit::NodeId) -> Option<NodeId> {
	if id.0 & ELEMENT_BIT == 0 {
		return None;
	}
	let node = NodeId::from(KeyData::from_ffi(id.0));
	doc.contains(node).then_some(node)
}

/// Text field `field`'s selection between two character indices, as
/// AccessKit positions.
///
/// `anchor` and `focus` count grapheme clusters over the whole value; the
/// result points into the field's text runs. `None` when `field` is not a
/// live text field.
pub fn field_selection(
	doc: &Document,
	field: NodeId,
	anchor: usize,
	focus: usize,
) -> Option<TextSelection> {
	text::char_selection(doc, field, anchor, focus)
}

/// Whether element `node` has an explicit role that `Increment` /
/// `Decrement` adjust (`slider`, `spinbutton`, `scrollbar`).
pub(crate) fn adjustable(doc: &Document, node: NodeId) -> bool {
	doc.attr(node, "role")
		.and_then(crate::AttrValue::text)
		.and_then(|value| roles::explicit(&value))
		.is_some_and(|role| matches!(role, roles::Explicit::Role(role) if roles::adjustable(role)))
}

/// The event subscriptions of an element that make it actionable for
/// assistive technologies (kept by [`Ui::on`] / [`Ui::off`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Listeners(u8);

impl Listeners {
	/// A `Click` handler.
	const CLICK: u8 = 1;
	/// A `PointerDown` handler (context menus open from secondary presses).
	const POINTER_DOWN: u8 = 1 << 1;

	/// The subscriptions among handler kinds `kinds`.
	pub(crate) fn of(kinds: impl Iterator<Item = EventKind>) -> Self {
		Self(kinds.fold(0, |bits, kind| {
			bits
				| match kind {
					EventKind::Click => Self::CLICK,
					EventKind::PointerDown => Self::POINTER_DOWN,
					_ => 0,
				}
		}))
	}

	/// Has a `Click` handler.
	const fn click(self) -> bool {
		self.0 & Self::CLICK != 0
	}

	/// Has a `PointerDown` handler.
	const fn pointer_down(self) -> bool {
		self.0 & Self::POINTER_DOWN != 0
	}
}

/// Per-document accessibility state: handler subscriptions, change
/// tracking of [`Document::accessibility_update`] and reused buffers.
#[derive(Default)]
pub struct A11yState {
	/// Elements with handlers that make them actionable.
	listeners: FxHashMap<NodeId, Listeners>,
	/// [`Document::generation`] of the last update.
	built:     Option<u64>,
	/// Window title of the last update.
	title:     Option<String>,
	/// Buffers reused across builds.
	scratch:   build::Scratch,
}

impl A11yState {
	/// Records `node`'s subscriptions; returns whether they changed.
	pub(crate) fn set_listeners(&mut self, node: NodeId, kinds: Listeners) -> bool {
		if kinds == Listeners::default() {
			self.listeners.remove(&node).is_some()
		} else {
			self.listeners.insert(node, kinds) != Some(kinds)
		}
	}

	/// `node`'s subscriptions.
	fn listeners(&self, node: NodeId) -> Listeners {
		self.listeners.get(&node).copied().unwrap_or_default()
	}
}

/// Attribute names the tree builder reads, interned once per build.
#[derive(Clone, Copy)]
struct Names {
	/// `alt`.
	alt:                  Atom,
	/// `aria-atomic`.
	aria_atomic:          Atom,
	/// `aria-busy`.
	aria_busy:            Atom,
	/// `aria-checked`.
	aria_checked:         Atom,
	/// `aria-current`.
	aria_current:         Atom,
	/// `aria-describedby`.
	aria_describedby:     Atom,
	/// `aria-disabled`.
	aria_disabled:        Atom,
	/// `aria-expanded`.
	aria_expanded:        Atom,
	/// `aria-haspopup`.
	aria_haspopup:        Atom,
	/// `aria-hidden`.
	aria_hidden:          Atom,
	/// `aria-keyshortcuts`.
	aria_keyshortcuts:    Atom,
	/// `aria-label`.
	aria_label:           Atom,
	/// `aria-labelledby`.
	aria_labelledby:      Atom,
	/// `aria-level`.
	aria_level:           Atom,
	/// `aria-live`.
	aria_live:            Atom,
	/// `aria-modal`.
	aria_modal:           Atom,
	/// `aria-multiselectable`.
	aria_multiselectable: Atom,
	/// `aria-orientation`.
	aria_orientation:     Atom,
	/// `aria-placeholder`.
	aria_placeholder:     Atom,
	/// `aria-posinset`.
	aria_posinset:        Atom,
	/// `aria-pressed`.
	aria_pressed:         Atom,
	/// `aria-readonly`.
	aria_readonly:        Atom,
	/// `aria-required`.
	aria_required:        Atom,
	/// `aria-roledescription`.
	aria_roledescription: Atom,
	/// `aria-selected`.
	aria_selected:        Atom,
	/// `aria-setsize`.
	aria_setsize:         Atom,
	/// `aria-valuemax`.
	aria_valuemax:        Atom,
	/// `aria-valuemin`.
	aria_valuemin:        Atom,
	/// `aria-valuenow`.
	aria_valuenow:        Atom,
	/// `aria-valuetext`.
	aria_valuetext:       Atom,
	/// `disabled`.
	disabled:             Atom,
	/// `for`.
	for_:                 Atom,
	/// `href`.
	href:                 Atom,
	/// `id`.
	id:                   Atom,
	/// `inert`.
	inert:                Atom,
	/// `placeholder`.
	placeholder:          Atom,
	/// `readonly`.
	readonly:             Atom,
	/// `required`.
	required:             Atom,
	/// `role`.
	role:                 Atom,
	/// `scope`.
	scope:                Atom,
	/// `title`.
	title:                Atom,
	/// `type`.
	type_:                Atom,
}

impl Names {
	/// Interns every name.
	fn new() -> Self {
		Self {
			alt:                  Atom::new("alt"),
			aria_atomic:          Atom::new("aria-atomic"),
			aria_busy:            Atom::new("aria-busy"),
			aria_checked:         Atom::new("aria-checked"),
			aria_current:         Atom::new("aria-current"),
			aria_describedby:     Atom::new("aria-describedby"),
			aria_disabled:        Atom::new("aria-disabled"),
			aria_expanded:        Atom::new("aria-expanded"),
			aria_haspopup:        Atom::new("aria-haspopup"),
			aria_hidden:          Atom::new("aria-hidden"),
			aria_keyshortcuts:    Atom::new("aria-keyshortcuts"),
			aria_label:           Atom::new("aria-label"),
			aria_labelledby:      Atom::new("aria-labelledby"),
			aria_level:           Atom::new("aria-level"),
			aria_live:            Atom::new("aria-live"),
			aria_modal:           Atom::new("aria-modal"),
			aria_multiselectable: Atom::new("aria-multiselectable"),
			aria_orientation:     Atom::new("aria-orientation"),
			aria_placeholder:     Atom::new("aria-placeholder"),
			aria_posinset:        Atom::new("aria-posinset"),
			aria_pressed:         Atom::new("aria-pressed"),
			aria_readonly:        Atom::new("aria-readonly"),
			aria_required:        Atom::new("aria-required"),
			aria_roledescription: Atom::new("aria-roledescription"),
			aria_selected:        Atom::new("aria-selected"),
			aria_setsize:         Atom::new("aria-setsize"),
			aria_valuemax:        Atom::new("aria-valuemax"),
			aria_valuemin:        Atom::new("aria-valuemin"),
			aria_valuenow:        Atom::new("aria-valuenow"),
			aria_valuetext:       Atom::new("aria-valuetext"),
			disabled:             Atom::new("disabled"),
			for_:                 Atom::new("for"),
			href:                 Atom::new("href"),
			id:                   Atom::new("id"),
			inert:                Atom::new("inert"),
			placeholder:          Atom::new("placeholder"),
			readonly:             Atom::new("readonly"),
			required:             Atom::new("required"),
			role:                 Atom::new("role"),
			scope:                Atom::new("scope"),
			title:                Atom::new("title"),
			type_:                Atom::new("type"),
		}
	}
}

impl Document {
	/// The accessibility tree for a window titled `title`, when the document
	/// changed since the last call (see [`Document::generation`]) or `full`
	/// asks for it (an assistive technology just activated); `None` otherwise.
	/// The update is complete (every node, the tree info, the focus). Layout
	/// must be current: call after the frame's [`Document::update`].
	pub fn accessibility_update(&mut self, title: Option<&str>, full: bool) -> Option<TreeUpdate> {
		let generation = self.generation();
		if !full && self.a11y.built == Some(generation) && self.a11y.title.as_deref() == title {
			return None;
		}
		let mut scratch = std::mem::take(&mut self.a11y.scratch);
		let update = build::tree(self, title, &mut scratch);
		let state = &mut self.a11y;
		state.scratch = scratch;
		state.built = Some(generation);
		if state.title.as_deref() != title {
			state.title = title.map(str::to_owned);
		}
		Some(update)
	}

	/// The complete accessibility tree for a window titled `title`, for
	/// inspection: leaves [`Document::accessibility_update`]'s change tracking
	/// alone.
	pub fn accessibility_tree(&self, title: Option<&str>) -> TreeUpdate {
		build::tree(self, title, &mut build::Scratch::default())
	}
}

impl<A: 'static> Ui<A> {
	/// Performs an assistive technology's action request on its target
	/// element (see the [module docs](self)) and delivers the events it
	/// raised, like [`Ui::handle_input`]. Returns whether it was performed:
	/// `false` for unknown targets, actions the target does not support and
	/// disabled controls.
	pub fn accessibility_action(
		app: &mut A,
		ui_of: fn(&mut A) -> &mut Self,
		request: &ActionRequest,
	) -> bool {
		crate::input::perform_action(app, ui_of, request)
	}
}
