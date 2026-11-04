//! Components and children: what `ui!` markup mounts.

use std::borrow::Cow;

use crate::{NodeId, Ui};

/// What a mounted component hands back. `slot` is where markup children of the
/// component tag go.
pub trait Handle {
	/// The component's outermost node (receives `class`, `style` and `on:*` from
	/// markup).
	fn root(&self) -> NodeId;

	/// Where markup children are mounted (defaults to the root).
	fn slot(&self) -> NodeId {
		self.root()
	}
}

impl Handle for NodeId {
	fn root(&self) -> NodeId {
		*self
	}
}

/// A reusable piece of UI.
///
/// Props are builder setters on the implementing type
/// (which is `Default`; [`Props`](crate::Props) derives both); `ui!` calls
/// `Name::default().prop(v)…` and then [`Component::mount`]. A component that
/// keeps state between events stores it on its root node
/// ([`Document::set_state`](crate::Document::set_state)), so its handle stays
/// a `Copy` of node ids.
pub trait Component<A: 'static> {
	/// What `mount` returns (refs into the mounted subtree plus behavior
	/// methods).
	type Handle: Handle;

	/// Inserts the component under `parent` and returns its handle.
	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> Self::Handle;
}

/// Things usable as `{expr}` children in markup.
pub trait IntoChild<A: 'static> {
	/// Mounts `self` as the last child(ren) of `parent`.
	fn mount_child(self, ui: &mut Ui<A>, parent: NodeId);
}

impl<A: 'static> IntoChild<A> for &str {
	fn mount_child(self, ui: &mut Ui<A>, parent: NodeId) {
		if !self.is_empty() {
			ui.append_text(parent, self);
		}
	}
}

impl<A: 'static> IntoChild<A> for &String {
	fn mount_child(self, ui: &mut Ui<A>, parent: NodeId) {
		self.as_str().mount_child(ui, parent);
	}
}

impl<A: 'static> IntoChild<A> for String {
	fn mount_child(self, ui: &mut Ui<A>, parent: NodeId) {
		self.as_str().mount_child(ui, parent);
	}
}

impl<A: 'static> IntoChild<A> for Cow<'_, str> {
	fn mount_child(self, ui: &mut Ui<A>, parent: NodeId) {
		(*self).mount_child(ui, parent);
	}
}

/// An existing node is re-parented (DOM `append(existingNode)`).
impl<A: 'static> IntoChild<A> for NodeId {
	fn mount_child(self, ui: &mut Ui<A>, parent: NodeId) {
		ui.append(parent, self);
	}
}

impl<A: 'static, T: IntoChild<A>> IntoChild<A> for Option<T> {
	fn mount_child(self, ui: &mut Ui<A>, parent: NodeId) {
		if let Some(child) = self {
			child.mount_child(ui, parent);
		}
	}
}

impl<A: 'static, T: IntoChild<A>> IntoChild<A> for Vec<T> {
	fn mount_child(self, ui: &mut Ui<A>, parent: NodeId) {
		for child in self {
			child.mount_child(ui, parent);
		}
	}
}

impl<A: 'static, T: IntoChild<A>, const N: usize> IntoChild<A> for [T; N] {
	fn mount_child(self, ui: &mut Ui<A>, parent: NodeId) {
		for child in self {
			child.mount_child(ui, parent);
		}
	}
}

macro_rules! display_children {
	($($ty:ty),*) => {$(
		impl<A: 'static> IntoChild<A> for $ty {
			fn mount_child(self, ui: &mut Ui<A>, parent: NodeId) {
				ui.append_text(parent, &self.to_string());
			}
		}
	)*};
}
display_children!(i32, i64, u32, u64, usize, char);

/// A type-erased child for slot props (a nav row's `meta`, a card's `actions`):
/// anything [`IntoChild`], mounted when the component mounts it.
///
/// ```ignore
/// fn meta(mut self, meta: impl IntoChild<A> + 'static) -> Self {
///     self.meta = Some(Child::new(meta));
///     self
/// }
/// // markup: <NavRow meta={ui!(<span class="badge">"4"</span>)}/>  or  meta="3d"
/// ```
pub struct Child<A: 'static>(MountFn<A, ()>);

/// A boxed one-shot mount closure returning `R`.
type MountFn<A, R> = Box<dyn FnOnce(&mut Ui<A>, NodeId) -> R>;

impl<A: 'static> Child<A> {
	/// Erases `child`.
	pub fn new(child: impl IntoChild<A> + 'static) -> Self {
		Self(Box::new(move |ui, parent| child.mount_child(ui, parent)))
	}
}

impl<A: 'static> IntoChild<A> for Child<A> {
	fn mount_child(self, ui: &mut Ui<A>, parent: NodeId) {
		(self.0)(ui, parent);
	}
}

/// Deferred markup (`ui!(<…/>)` without a context): mounts when asked,
/// returning its refs.
pub struct Fragment<A: 'static, R = ()> {
	mount: MountFn<A, R>,
}

impl<A: 'static, R> Fragment<A, R> {
	/// Wraps a mount closure.
	pub fn new(mount: impl FnOnce(&mut Ui<A>, NodeId) -> R + 'static) -> Self {
		Self { mount: Box::new(mount) }
	}

	/// Mounts under `parent` and returns the refs.
	pub fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> R {
		(self.mount)(ui, parent)
	}
}

impl<A: 'static, R> IntoChild<A> for Fragment<A, R> {
	fn mount_child(self, ui: &mut Ui<A>, parent: NodeId) {
		self.mount(ui, parent);
	}
}
