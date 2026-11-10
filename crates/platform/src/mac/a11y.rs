//! Accessibility: each [`StencilView`] owns an `accesskit_macos` adapter that
//! exposes the app's AccessKit tree to `VoiceOver` and other `NSAccessibility`
//! clients.
//!
//! - Activation: the view forwards `accessibilityChildren`,
//!   `accessibilityFocusedUIElement` and `accessibilityHitTest:` to the
//!   adapter. The first of them marks the window active and answers with
//!   AccessKit's placeholder tree; right after (asynchronously, on the main
//!   queue) the app receives `Event::AccessibilityActive(true)` and a frame, in
//!   which it pushes its full tree. The adapter has no way back to inactive:
//!   once an assistive technology asked, the window stays active until it
//!   closes. Any accessibility client asks this way, not only `VoiceOver`:
//!   window managers, launchers, text expanders and password managers read the
//!   focused element of every app, so most windows end up active. Which client
//!   it is, whether it still listens and what it reads off AccessKit's own
//!   nodes afterwards cannot be told from here, so nothing is ever held back
//!   for a quiet client; before the first request the app builds no tree at all
//!   ([`Accessibility::is_active`]), after it the app bounds the cost by
//!   coalescing its updates.
//! - Updates ([`Host::update_accessibility`](crate::Host::update_accessibility))
//!   arrive in view points; AccessKit's macOS adapter expects backing pixels
//!   (top-left origin in the flipped view), so the root node gets a
//!   backing-scale transform, reapplied when the scale changes.
//! - Actions requested by an assistive technology (on AccessKit's platform
//!   nodes, with its tree borrowed) are delivered as
//!   [`Event::AccessibilityAction`] from the main queue, never re-entrantly.
//! - The adapter's view focus follows the window's key state.
//!
//! Adapter events are raised only once every borrow here is released: they
//! post `NSAccessibility` notifications, which may call back into the view.

use std::{
	cell::{Cell, RefCell},
	ffi::c_void,
};

use accesskit::{
	ActionHandler, ActionRequest, ActivationHandler, Affine, Node, NodeId, TreeId, TreeUpdate,
};
use accesskit_macos::{Adapter, QueuedEvents};
use dispatch2::{DispatchQueue, MainThreadBound};
use objc2::{MainThreadOnly, Message, rc::Weak, runtime::AnyObject};
use objc2_foundation::{MainThreadMarker, NSPoint};

use super::view::StencilView;
use crate::Event;

/// A view's accessibility state: the adapter and what the host adds to the
/// app's tree updates.
pub struct Accessibility {
	/// The adapter; `None` before the view is initialized and after its
	/// window closed.
	adapter:    RefCell<Option<Adapter>>,
	/// An assistive technology activated the adapter.
	active:     Cell<bool>,
	/// The activation has not been delivered to the app yet.
	announce:   Cell<bool>,
	/// The adapter holds its placeholder tree: only a complete tree may
	/// replace it.
	needs_full: Cell<bool>,
	/// The root node and its last version from the app (without the scale
	/// transform), to reapply the transform when the scale changes.
	root:       RefCell<Option<(NodeId, Node)>>,
	/// The app's focused node from its last update.
	focus:      Cell<Option<NodeId>>,
	/// The backing scale in the adapter's root transform (0 before the first
	/// update).
	scale:      Cell<f64>,
}

impl Accessibility {
	/// Inactive state without an adapter
	/// ([`init`](Self::init) creates it).
	pub const fn new() -> Self {
		Self {
			adapter:    RefCell::new(None),
			active:     Cell::new(false),
			announce:   Cell::new(false),
			needs_full: Cell::new(false),
			root:       RefCell::new(None),
			focus:      Cell::new(None),
			scale:      Cell::new(0.0),
		}
	}

	/// Creates the adapter for `view`, once it is initialized. The view is
	/// not focused yet: its window is not key before it is shown.
	pub fn init(&self, view: &StencilView) {
		let pointer = std::ptr::from_ref(view).cast_mut().cast::<c_void>();
		let actions = Actions { view: Weak::new(view) };
		// SAFETY: `pointer` is the initialized view, alive for this call; the
		// adapter only keeps a weak reference to it and runs on the main
		// thread (the view is main-thread only).
		let adapter = unsafe { Adapter::new(pointer, false, actions) };
		self.adapter.replace(Some(adapter));
	}

	/// Drops the adapter (its window closed); AccessKit announces its nodes
	/// destroyed.
	pub fn close(&self) {
		self.active.set(false);
		self.announce.set(false);
		let adapter = self
			.adapter
			.try_borrow_mut()
			.ok()
			.and_then(|mut adapter| adapter.take());
		drop(adapter);
	}

	/// Whether an assistive technology activated the adapter.
	pub const fn is_active(&self) -> bool {
		self.active.get()
	}

	/// `accessibilityChildren`: the tree's root, or `None` without an adapter
	/// (the view falls back to `NSView`).
	pub fn children(&self, view: &StencilView) -> Option<*mut AnyObject> {
		self.with_adapter(view, |adapter, activation| adapter.view_children(activation).cast())
	}

	/// `accessibilityFocusedUIElement`: the focused node (null when it cannot
	/// take focus), or `None` without an adapter.
	pub fn focused(&self, view: &StencilView) -> Option<*mut AnyObject> {
		self.with_adapter(view, |adapter, activation| adapter.focus(activation).cast())
	}

	/// `accessibilityHitTest:` at `point` (screen coordinates): the deepest
	/// node there (the root when none is), or `None` without an adapter.
	pub fn hit_test(&self, view: &StencilView, point: NSPoint) -> Option<*mut AnyObject> {
		let point = accesskit_macos::NSPoint::new(point.x, point.y);
		self.with_adapter(view, |adapter, activation| adapter.hit_test(point, activation).cast())
	}

	/// Applies the app's `update` (view points) while active, converting its
	/// root to the adapter's backing pixels. Updates after an activation are
	/// dropped until a complete tree replaces the placeholder.
	pub fn update(&self, view: &StencilView, update: TreeUpdate) {
		if !self.active.get() || (self.needs_full.get() && update.tree.is_none()) {
			return;
		}
		let update = self.scaled(update, backing_scale(view));
		if self.apply(update) {
			self.needs_full.set(false);
		}
	}

	/// Reapplies the root transform after the view's backing scale changed.
	pub fn rescale(&self, view: &StencilView) {
		let scale = backing_scale(view);
		if !self.active.get()
			|| self.needs_full.get()
			|| self.scale.get().to_bits() == scale.to_bits()
		{
			return;
		}
		let Some(focus) = self.focus.get() else {
			return;
		};
		let update = TreeUpdate { nodes: Vec::new(), tree: None, tree_id: TreeId::ROOT, focus };
		self.apply(self.scaled(update, scale));
	}

	/// Tells the adapter whether the view has keyboard focus (its window is
	/// key).
	pub fn set_view_focused(&self, focused: bool) {
		let events = self
			.adapter
			.try_borrow_mut()
			.ok()
			.and_then(|mut adapter| adapter.as_mut()?.update_view_focus_state(focused));
		raise(events);
	}

	/// Delivers a pending activation to `view`'s app, with a frame to push
	/// the full tree in; kept pending until the app is attached.
	pub fn announce(&self, view: &StencilView) {
		if view.is_attached() && self.announce.replace(false) {
			view.dispatch(Event::AccessibilityActive(true));
			view.request_frame();
		}
	}

	/// Runs `f` with the adapter and an activation handler; `None` without an
	/// adapter or while it is in use. Schedules the activation's delivery
	/// when `f` activated the adapter.
	fn with_adapter<R>(
		&self,
		view: &StencilView,
		f: impl FnOnce(&mut Adapter, &mut Activation<'_>) -> R,
	) -> Option<R> {
		let mut activation = Activation { a11y: self, activated: false };
		let result = {
			let mut adapter = self.adapter.try_borrow_mut().ok()?;
			f(adapter.as_mut()?, &mut activation)
		};
		if activation.activated {
			let view = MainThreadBound::new(view.retain(), view.mtm());
			DispatchQueue::main().exec_async(move || {
				if let Some(mtm) = MainThreadMarker::new() {
					let view = view.get(mtm);
					view.accessibility().announce(view);
				}
			});
		}
		Some(result)
	}

	/// Applies `update` to the adapter and raises its events after releasing
	/// the borrow; returns whether the adapter took it (it exists and is not
	/// in use).
	fn apply(&self, update: TreeUpdate) -> bool {
		let events = {
			let Ok(mut adapter) = self.adapter.try_borrow_mut() else {
				return false;
			};
			let Some(adapter) = adapter.as_mut() else {
				return false;
			};
			adapter.update_if_active(|| update)
		};
		raise(events);
		true
	}

	/// `update` with the backing-scale transform on its root node (or the
	/// last root re-sent when only the scale changed); records the root and
	/// the focus.
	fn scaled(&self, mut update: TreeUpdate, scale: f64) -> TreeUpdate {
		if update.tree_id != TreeId::ROOT {
			return update;
		}
		self.focus.set(Some(update.focus));
		let root = update
			.tree
			.as_ref()
			.map(|tree| tree.root)
			.or_else(|| self.root.borrow().as_ref().map(|(id, _)| *id));
		let Some(root) = root else {
			return update;
		};
		if let Some((_, node)) = update.nodes.iter_mut().find(|(id, _)| *id == root) {
			self.root.replace(Some((root, node.clone())));
			scale_root(node, scale);
		} else if self.scale.get().to_bits() != scale.to_bits()
			&& let Some((_, node)) = self.root.borrow().as_ref()
		{
			let mut node = node.clone();
			scale_root(&mut node, scale);
			update.nodes.push((root, node));
		} else {
			return update;
		}
		self.scale.set(scale);
		update
	}
}

/// The adapter's [`ActivationHandler`]: the tree is built by the app in its
/// next frame, so it answers with AccessKit's placeholder and records the
/// activation.
struct Activation<'a> {
	/// The view's accessibility state.
	a11y:      &'a Accessibility,
	/// The adapter asked for the initial tree during this call.
	activated: bool,
}

impl ActivationHandler for Activation<'_> {
	fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
		self.a11y.active.set(true);
		self.a11y.needs_full.set(true);
		self.a11y.announce.set(true);
		self.activated = true;
		None
	}
}

/// The adapter's [`ActionHandler`]: AccessKit calls it with its tree
/// borrowed (inside an `NSAccessibility` call on one of its nodes), so the
/// request reaches the app from the main queue instead, through the view's
/// dispatch (queued if the app is mid-callback then).
struct Actions {
	/// The view (weak: the view owns the adapter owning this).
	view: Weak<StencilView>,
}

impl ActionHandler for Actions {
	fn do_action(&mut self, request: ActionRequest) {
		let Some(view) = self.view.load() else {
			return;
		};
		let mtm = view.mtm();
		let view = MainThreadBound::new(view, mtm);
		DispatchQueue::main().exec_async(move || {
			if let Some(mtm) = MainThreadMarker::new() {
				view.get(mtm).dispatch(Event::AccessibilityAction(request));
			}
		});
	}
}

/// Raises the adapter's queued events, if any.
fn raise(events: Option<QueuedEvents>) {
	if let Some(events) = events {
		events.raise();
	}
}

/// The backing scale factor AccessKit converts with (the window's).
fn backing_scale(view: &StencilView) -> f64 {
	view
		.window()
		.map_or(1.0, |window| window.backingScaleFactor())
}

/// Prepends the view-points → backing-pixels scale to `node`'s transform.
fn scale_root(node: &mut Node, scale: f64) {
	let scaled = Affine::scale(scale);
	let transform = node
		.transform()
		.map_or(scaled, |transform| scaled * *transform);
	node.set_transform(transform);
}

#[cfg(test)]
mod tests {
	use accesskit::{Rect, Role, TreeInfo};

	use super::*;

	/// A window root (with the app's own transform) and one child.
	fn tree() -> TreeUpdate {
		let mut root = Node::new(Role::Window);
		root.set_children(vec![NodeId(2)]);
		root.set_transform(Affine::translate((5.0, 0.0)));
		let mut child = Node::new(Role::Button);
		child.set_bounds(Rect::new(0.0, 0.0, 10.0, 10.0));
		TreeUpdate {
			nodes:   vec![(NodeId(1), root), (NodeId(2), child)],
			tree:    Some(TreeInfo::new(NodeId(1))),
			tree_id: TreeId::ROOT,
			focus:   NodeId(2),
		}
	}

	/// The transform of `id` in `update`.
	fn transform(update: &TreeUpdate, id: u64) -> Option<Affine> {
		update
			.nodes
			.iter()
			.find(|(node, _)| *node == NodeId(id))
			.and_then(|(_, node)| node.transform().copied())
	}

	#[test]
	fn root_scale_composes_with_app_transform_and_follows_scale_changes() {
		let a11y = Accessibility::new();
		let full = a11y.scaled(tree(), 2.0);
		let expected = Affine::scale(2.0) * Affine::translate((5.0, 0.0));
		assert_eq!(transform(&full, 1), Some(expected));
		assert_eq!(transform(&full, 2), None);

		let incremental = || TreeUpdate {
			nodes:   Vec::new(),
			tree:    None,
			tree_id: TreeId::ROOT,
			focus:   NodeId(2),
		};
		assert!(a11y.scaled(incremental(), 2.0).nodes.is_empty());

		let rescaled = a11y.scaled(incremental(), 1.0);
		assert_eq!(rescaled.nodes.len(), 1);
		assert_eq!(transform(&rescaled, 1), Some(Affine::translate((5.0, 0.0))));
	}
}
