//! Anchored overlays and the document's Escape layer stack.
//!
//! A caret-anchored completion can open with
//! `Popover::new().anchor(PopoverAnchor::Rect(caret)).
//! dismiss(PopoverDismiss::Light { invoker: Some(input) }).content(|ui, slot| {
//! /* mount rows in slot */ }).open(ui)`; call `handle.reposition(ui,
//! PopoverAnchor::Rect(caret))` after the caret moves. Hosts such as tern's
//! `dismiss_chrome` should call [`dismiss_top_layer`] before their remaining
//! Escape routes and stop when it returns true.

use std::rc::Rc;

use stencil_math::Vec2;
use stencil_ui::{
	Event, EventKind, HasUi, Key, NodeId, Tag, Ui,
	css::Property as P,
	gfx::{Rect, Size},
	placement::{Side, place},
};

/// The viewport anchor of a popover.
#[derive(Clone, Copy, Debug)]
pub enum PopoverAnchor {
	/// A viewport point.
	Point(Vec2),
	/// A node measured when placed.
	Node(NodeId),
	/// A viewport rectangle, such as a caret.
	Rect(Rect),
}

/// How pointer input outside a popover dismisses it.
#[derive(Clone, Copy, Debug, Default)]
pub enum PopoverDismiss {
	/// Outside input does not dismiss it.
	#[default]
	None,
	/// Outside input dismisses it before reaching its target.
	Light {
		/// The control that opened the popover, exempt from outside dismissal.
		invoker: Option<NodeId>,
	},
	/// A blocking scrim dismisses it on a press.
	Modal,
}

/// How focus is handled when an overlay opens and closes.
#[derive(Clone, Copy, Debug, Default)]
pub enum PopoverFocus {
	/// Leave focus where it is.
	#[default]
	Keep,
	/// Move focus into the overlay without restoring it.
	MoveIn,
	/// Move focus in and restore the opener on close.
	Restore,
}

type Callback<A> = Rc<dyn Fn(&mut A)>;
type Content<A> = Box<dyn FnOnce(&mut Ui<A>, NodeId)>;

struct Layer<A: 'static> {
	root:  NodeId,
	close: Callback<A>,
}

struct Layers<A: 'static>(Vec<Layer<A>>);

/// Registers an overlay's Escape action on its document.
pub(super) fn register_layer<A: 'static>(ui: &mut Ui<A>, root: NodeId, close: Callback<A>) {
	let body = ui.body();
	let mut layers = ui
		.take_state::<Layers<A>>(body)
		.unwrap_or_else(|| Layers(Vec::new()));
	layers.0.retain(|layer| layer.root != root);
	layers.0.push(Layer { root, close });
	ui.set_state(body, layers);
}

/// Unregisters a closed overlay.
pub(super) fn unregister_layer<A: 'static>(ui: &mut Ui<A>, root: NodeId) {
	let body = ui.body();
	if let Some(layers) = ui.state_mut::<Layers<A>>(body) {
		layers.0.retain(|layer| layer.root != root);
	}
}

/// Dismisses only the topmost live registered overlay; returns whether one
/// closed.
pub fn dismiss_top_layer<A: HasUi>(app: &mut A) -> bool {
	let ui = app.ui();
	let body = ui.body();
	let Some(mut layers) = ui.take_state::<Layers<A>>(body) else {
		return false;
	};
	layers.0.retain(|layer| ui.contains(layer.root));
	let close = layers.0.last().map(|layer| Rc::clone(&layer.close));
	ui.set_state(body, layers);
	if let Some(close) = close {
		close(app);
		true
	} else {
		false
	}
}

/// Configures an anchored overlay with an application-owned content slot.
pub struct Popover<A: 'static> {
	anchor:   PopoverAnchor,
	prefer:   Side,
	dismiss:  PopoverDismiss,
	focus:    PopoverFocus,
	role:     Option<(String, String)>,
	on_close: Option<Callback<A>>,
	content:  Option<Content<A>>,
}

impl<A: 'static> Default for Popover<A> {
	fn default() -> Self {
		Self {
			anchor:   PopoverAnchor::Point(Vec2::ZERO),
			prefer:   Side::Below,
			dismiss:  PopoverDismiss::None,
			focus:    PopoverFocus::Keep,
			role:     None,
			on_close: None,
			content:  None,
		}
	}
}

impl<A: 'static> Popover<A> {
	/// Creates an overlay with no outside dismissal and unchanged focus.
	pub fn new() -> Self {
		Self::default()
	}

	/// Sets its viewport anchor.
	#[must_use]
	pub const fn anchor(mut self, anchor: PopoverAnchor) -> Self {
		self.anchor = anchor;
		self
	}

	/// Sets the preferred side of its anchor.
	#[must_use]
	pub const fn prefer(mut self, side: Side) -> Self {
		self.prefer = side;
		self
	}

	/// Sets its outside-input policy.
	#[must_use]
	pub const fn dismiss(mut self, dismiss: PopoverDismiss) -> Self {
		self.dismiss = dismiss;
		self
	}

	/// Sets its focus policy.
	#[must_use]
	pub const fn focus(mut self, focus: PopoverFocus) -> Self {
		self.focus = focus;
		self
	}

	/// Sets the overlay's accessible role and label.
	#[must_use]
	pub fn role(mut self, role: impl Into<String>, label: impl Into<String>) -> Self {
		self.role = Some((role.into(), label.into()));
		self
	}

	/// Runs after user dismissal.
	#[must_use]
	pub fn on_close(mut self, f: impl Fn(&mut A) + 'static) -> Self {
		self.on_close = Some(Rc::new(f));
		self
	}

	/// Builds the content inside the overlay.
	#[must_use]
	pub fn content(mut self, f: impl FnOnce(&mut Ui<A>, NodeId) + 'static) -> Self {
		self.content = Some(Box::new(f));
		self
	}
}

/// A mounted popover that can be moved or closed by its owner.
#[derive(Clone, Copy, Debug)]
pub struct PopoverHandle {
	/// The positioned content slot.
	pub root: NodeId,
	layer:    NodeId,
	restore:  Option<NodeId>,
	prefer:   Side,
}

impl PopoverHandle {
	/// Removes the overlay and restores its opener when focus remains inside.
	pub fn close<A: 'static>(self, ui: &mut Ui<A>) {
		if !ui.contains(self.layer) {
			return;
		}
		let inside = self.holds_focus(ui);
		ui.end_light_dismiss(self.root);
		unregister_layer(ui, self.layer);
		ui.remove(self.layer);
		if inside && let Some(node) = self.restore.filter(|&node| ui.contains(node)) {
			ui.focus(node);
		}
	}

	/// Closes the overlay as [`PopoverHandle::close`] does, but one its
	/// stylesheet gives an exit leaves with it ([`crate::motion::leave`]):
	/// closed for the app at once, removed when the exit ends.
	pub fn dismiss<A: HasUi>(self, ui: &mut Ui<A>) {
		if !ui.contains(self.layer) || crate::motion::exit(ui, self.root).is_none() {
			self.close(ui);
			return;
		}
		let inside = self.holds_focus(ui);
		ui.end_light_dismiss(self.root);
		unregister_layer(ui, self.layer);
		ui.set_attr(self.layer, "inert", true);
		let layer = self.layer;
		crate::motion::leave(ui, self.root, move |ui| {
			if ui.contains(layer) {
				ui.remove(layer);
			}
		});
		if inside && let Some(node) = self.restore.filter(|&node| ui.contains(node)) {
			ui.focus(node);
		}
	}

	/// Whether focus is in the overlay, or nowhere.
	fn holds_focus<A: 'static>(self, ui: &Ui<A>) -> bool {
		ui.focused()
			.is_none_or(|f| f == self.layer || ui.ancestors(f).any(|n| n == self.layer))
	}

	/// Recomputes placement after the anchor or content changes.
	pub fn reposition<A: 'static>(self, ui: &mut Ui<A>, anchor: PopoverAnchor) {
		if !ui.contains(self.root) {
			return;
		}
		let anchor = match anchor {
			PopoverAnchor::Point(p) => Rect::from_origin_size(p, Size::ZERO),
			PopoverAnchor::Node(node) => ui.rect(node),
			PopoverAnchor::Rect(rect) => rect,
		};
		ui.style(self.root).clear(P::MaxHeight);
		ui.rect(self.root);
		let size = ui.box_size(self.root);
		let bounds = Rect::from_origin_size(Vec2::ZERO, ui.viewport);
		let placed = place(anchor, [size.w, size.h].into(), bounds, 4.0, 8.0, self.prefer);
		let zoom = ui.current_zoom(self.root);
		ui.style(self.root)
			.set(P::Left, placed.x / zoom)
			.set(P::Top, placed.y / zoom)
			.set(P::MaxHeight, placed.max_h / zoom);
	}
}

/// Registration of an existing overlay whose node remains owned by its host.
#[derive(Clone, Copy, Debug)]
pub struct AttachedPopover {
	root:    NodeId,
	restore: Option<NodeId>,
}

impl AttachedPopover {
	/// Unregisters the overlay without removing the host-owned node.
	pub fn close<A: 'static>(self, ui: &mut Ui<A>) {
		ui.end_light_dismiss(self.root);
		unregister_layer(ui, self.root);
		let inside = ui
			.focused()
			.is_some_and(|f| f == self.root || ui.ancestors(f).any(|n| n == self.root));
		if inside && let Some(node) = self.restore.filter(|&node| ui.contains(node)) {
			ui.focus(node);
		}
	}
}

impl<A: HasUi> Popover<A> {
	/// Registers an existing node; the close hook owns dismissal and may keep it
	/// open.
	pub fn attach(self, ui: &mut Ui<A>, root: NodeId) -> AttachedPopover {
		self.attach_with_light(ui, root, None)
	}

	/// Registers a host-owned node with an optional separate outside-press hook.
	pub fn attach_with_light(
		self,
		ui: &mut Ui<A>,
		root: NodeId,
		on_light: Option<Callback<A>>,
	) -> AttachedPopover {
		let restore = matches!(self.focus, PopoverFocus::Restore)
			.then(|| ui.focused())
			.flatten();
		let handle = AttachedPopover { root, restore };
		let close: Callback<A> = Rc::new(move |app: &mut A| {
			if let Some(callback) = &self.on_close {
				callback(app);
			}
		});
		register_layer(ui, root, Rc::clone(&close));
		if let PopoverDismiss::Light { invoker } = self.dismiss {
			let light = on_light.unwrap_or(close);
			ui.light_dismiss(root, invoker, move |app| light(app));
		}
		if !matches!(self.focus, PopoverFocus::Keep) {
			let first = crate::focus::focusables(ui, root)
				.into_iter()
				.next()
				.unwrap_or(root);
			crate::focus::focus(ui, first);
		}
		handle
	}
}

impl<A: HasUi> Popover<A> {
	/// Mounts the overlay into the document and registers its Escape layer.
	pub fn open(self, ui: &mut Ui<A>) -> PopoverHandle {
		let body = ui.body();
		let layer = ui.create(Tag::Div);
		ui.add_class(layer, "kit-popover-layer");
		if matches!(self.dismiss, PopoverDismiss::Modal) {
			ui.add_class(layer, "modal");
		}
		ui.append(body, layer);
		let root = ui.create(Tag::Div);
		ui.add_class(root, "kit-popover");
		ui.set_attr(root, "tabindex", "-1");
		if let Some((role, label)) = self.role {
			ui.set_attr(root, "role", role);
			ui.set_attr(root, "aria-label", label);
		}
		ui.append(layer, root);
		let restore = matches!(self.focus, PopoverFocus::Restore)
			.then(|| ui.focused())
			.flatten();
		let handle = PopoverHandle { root, layer, restore, prefer: self.prefer };
		if let Some(content) = self.content {
			content(ui, root);
		}
		handle.reposition(ui, self.anchor);
		let close: Callback<A> = Rc::new(move |app: &mut A| {
			if !app.ui().contains(layer) {
				return;
			}
			handle.dismiss(app.ui());
			if let Some(callback) = &self.on_close {
				callback(app);
			}
		});
		register_layer(ui, layer, Rc::clone(&close));
		if let PopoverDismiss::Light { invoker } = self.dismiss {
			let close = Rc::clone(&close);
			ui.light_dismiss(root, invoker, move |app| close(app));
		}
		if matches!(self.dismiss, PopoverDismiss::Modal) {
			let close = Rc::clone(&close);
			ui.on(layer, EventKind::PointerDown, move |app: &mut A, ev: &mut Event| {
				if ev.target == layer {
					ev.prevent();
					ev.stop();
					close(app);
				}
			});
		}
		ui.on(root, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
			if ev.key == Some(Key::Escape) && dismiss_top_layer(app) {
				ev.prevent();
				ev.stop();
			}
		});
		if !matches!(self.focus, PopoverFocus::Keep) {
			let first = crate::focus::focusables(ui, root)
				.into_iter()
				.next()
				.unwrap_or(root);
			crate::focus::focus(ui, first);
		}
		handle
	}
}
