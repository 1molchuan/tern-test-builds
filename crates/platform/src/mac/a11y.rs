//! Accessibility: each [`StencilView`] owns an `accesskit_macos` adapter that
//! exposes the app's AccessKit tree to `VoiceOver` and other `NSAccessibility`
//! clients.
//!
//! - Reads: the view forwards `accessibilityChildren`,
//!   `accessibilityFocusedUIElement` and `accessibilityHitTest:`, where every
//!   client starts a read (agents walking the window, launchers and window
//!   managers asking for the focused element), to the adapter. Before
//!   answering, the app gets [`Event::AccessibilityRead`] and pushes what
//!   changed since its last update, so the read sees the window as it is. The
//!   first read activates the adapter: the app's complete tree, built in that
//!   event, is the adapter's initial tree (AccessKit's placeholder only when
//!   the app is mid-callback; the event then follows once it returns).
//! - The adapter has no way back to inactive, and clients that read once (a
//!   launcher asking for the focused element) never say they left. So the app
//!   keeps the tree current every frame only for [`QUIET`] after a read
//!   ([`Accessibility::is_active`]); then it stops, and the next read catches
//!   the adapter up. A client holding nodes it read and reading them again
//!   without going through the view sees them as of the last update.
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
	time::{Duration, Instant},
};

use accesskit::{
	ActionHandler, ActionRequest, ActivationHandler, Affine, Node, NodeId, TreeId, TreeUpdate,
};
use accesskit_macos::{Adapter, QueuedEvents};
use dispatch2::{DispatchQueue, MainThreadBound};
use objc2::{MainThreadOnly, rc::Weak, runtime::AnyObject};
use objc2_foundation::{MainThreadMarker, NSPoint};

use super::view::StencilView;
use crate::Event;

/// How long after a client's last read the app keeps the tree current every
/// frame.
const QUIET: Duration = Duration::from_secs(5);

/// A view's accessibility state: the adapter and what the host adds to the
/// app's tree updates.
pub struct Accessibility {
	/// The adapter; `None` before the view is initialized and after its
	/// window closed.
	adapter:    RefCell<Option<Adapter>>,
	/// A client activated the adapter.
	active:     Cell<bool>,
	/// When a client last started a read.
	read:       Cell<Option<Instant>>,
	/// The app builds the complete tree for the activation under way.
	collecting: Cell<bool>,
	/// That tree, taken by [`Activation`].
	initial:    RefCell<Option<TreeUpdate>>,
	/// The adapter is raising its events: the reads they make of the view
	/// are the adapter's own, not a client's.
	raising:    Cell<bool>,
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
			read:       Cell::new(None),
			collecting: Cell::new(false),
			initial:    RefCell::new(None),
			raising:    Cell::new(false),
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
		self.read.set(None);
		let adapter = self
			.adapter
			.try_borrow_mut()
			.ok()
			.and_then(|mut adapter| adapter.take());
		drop(adapter);
	}

	/// Whether the app keeps the tree current every frame: a client
	/// activated the adapter and read within the last [`QUIET`].
	pub fn is_active(&self) -> bool {
		self.active.get() && self.read.get().is_some_and(|at| at.elapsed() < QUIET)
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
	/// root to the adapter's backing pixels; keeps it as the initial tree of
	/// an activation under way ([`Self::read`]). Updates after an activation
	/// are dropped until a complete tree replaces the placeholder.
	pub fn update(&self, view: &StencilView, update: TreeUpdate) {
		if self.collecting.get() {
			self.initial.replace(Some(update));
			return;
		}
		if !self.active.get() || (self.needs_full.get() && update.tree.is_none()) {
			return;
		}
		if self.apply(update, backing_scale(view)) {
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
		self.apply(update, scale);
	}

	/// Tells the adapter whether the view has keyboard focus (its window is
	/// key).
	pub fn set_view_focused(&self, focused: bool) {
		let events = self
			.adapter
			.try_borrow_mut()
			.ok()
			.and_then(|mut adapter| adapter.as_mut()?.update_view_focus_state(focused));
		self.raise(events);
	}

	/// The app attached to `view`: a client that read before replaces the
	/// placeholder it got with the app's complete tree.
	pub fn attached(&self, view: &StencilView) {
		if self.active.get() && self.needs_full.get() {
			view.dispatch(Event::AccessibilityRead { full: true });
		}
	}

	/// A client starts a read: the app pushes what changed since its last
	/// update ([`Event::AccessibilityRead`]), before an activation its
	/// complete tree, kept for [`Activation`]. Mid-callback the event waits
	/// for the app to return, and the read sees the last update.
	fn read(&self, view: &StencilView) {
		if self.raising.get() {
			return;
		}
		self.read.set(Some(Instant::now()));
		let active = self.active.get();
		// Mid-callback the event waits: its complete tree then replaces the
		// placeholder.
		self.collecting.set(!active);
		view.dispatch(Event::AccessibilityRead { full: !active || self.needs_full.get() });
		self.collecting.set(false);
	}

	/// Runs `f` with the adapter and an activation handler, after the app
	/// brought the tree current for the read `f` makes ([`Self::read`]);
	/// `None` without an adapter or while it is in use.
	fn with_adapter<R>(
		&self,
		view: &StencilView,
		f: impl FnOnce(&mut Adapter, &mut Activation<'_>) -> R,
	) -> Option<R> {
		if self.adapter.try_borrow().ok()?.is_none() {
			return None;
		}
		self.read(view);
		let mut activation = Activation { a11y: self, scale: backing_scale(view) };
		let mut adapter = self.adapter.try_borrow_mut().ok()?;
		let result = f(adapter.as_mut()?, &mut activation);
		// An activation took the initial tree; a read that activated nothing
		// built none.
		self.initial.take();
		Some(result)
	}

	/// Applies `update` to the adapter and raises its events after releasing
	/// the borrow; returns whether the adapter took it (it exists and is not
	/// in use).
	fn apply(&self, update: TreeUpdate, scale: f64) -> bool {
		let events = {
			let Ok(mut adapter) = self.adapter.try_borrow_mut() else {
				return false;
			};
			let Some(adapter) = adapter.as_mut() else {
				return false;
			};
			let previous_focus = self.focus.get();
			let update = self.scaled(update, scale);
			if update.tree_id == TreeId::ROOT
				&& update.tree.is_none()
				&& update.nodes.is_empty()
				&& previous_focus == Some(update.focus)
			{
				return true;
			}
			adapter.update_if_active(|| update)
		};
		self.raise(events);
		true
	}

	/// Raises the adapter's queued events, if any, marking the reads of the
	/// view they make as the adapter's own.
	fn raise(&self, events: Option<QueuedEvents>) {
		if let Some(events) = events {
			self.raising.set(true);
			events.raise();
			self.raising.set(false);
		}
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
		let same_scale = self.scale.get().to_bits() == scale.to_bits();
		if let Some(at) = update.nodes.iter().position(|(id, _)| *id == root) {
			let node = &mut update.nodes[at].1;
			if update.tree.is_none()
				&& same_scale
				&& self
					.root
					.borrow()
					.as_ref()
					.is_some_and(|(_, old)| old == node)
			{
				update.nodes.remove(at);
				return update;
			}
			self.root.replace(Some((root, node.clone())));
			scale_root(node, scale);
		} else if !same_scale && let Some((_, node)) = self.root.borrow().as_ref() {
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

/// The adapter's [`ActivationHandler`]: answers with the complete tree the
/// app built for the read activating it ([`Accessibility::read`]), else
/// AccessKit's placeholder until the app's queued read replaces it.
struct Activation<'a> {
	/// The view's accessibility state.
	a11y:  &'a Accessibility,
	/// The view's backing scale.
	scale: f64,
}

impl ActivationHandler for Activation<'_> {
	fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
		let a11y = self.a11y;
		a11y.active.set(true);
		let initial = a11y.initial.take();
		a11y.needs_full.set(initial.is_none());
		initial.map(|update| a11y.scaled(update, self.scale))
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
		let mut repeated = incremental();
		repeated.nodes.push((NodeId(1), tree().nodes.remove(0).1));
		assert!(a11y.scaled(repeated, 2.0).nodes.is_empty());

		let rescaled = a11y.scaled(incremental(), 1.0);
		assert_eq!(rescaled.nodes.len(), 1);
		assert_eq!(transform(&rescaled, 1), Some(Affine::translate((5.0, 0.0))));
	}
}
