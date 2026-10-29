//! Sidebar navigation: collapsible groups (`.nav-group`) and rows
//! (`.nav-row`), index.html L3558-3593.

use std::rc::Rc;

use stencil_icons::{AnyIcon, Icon, IconSet};
use stencil_ui::{Child, Component, Document, Handle, HasUi, IntoChild, NodeId, Ui, ui};

/// A group action button in the head (`span.act`): icon, `aria-label`, `title`.
type Action = (AnyIcon, String, String);
/// A shared action callback.
type OnAction<A> = Rc<dyn Fn(&mut A)>;
/// A shared collapse callback (`true`: now collapsed).
type OnToggle<A> = Rc<dyn Fn(&mut A, &bool)>;

/// A collapsible sidebar group: head (label, chevron, count, optional action)
/// over `div.nav-items > div` (L3565-3578). The page CSS animates collapse via
/// `grid-template-rows` 0fr/1fr.
///
/// The head's `aria-expanded` follows the collapse.
pub struct NavGroup<A: 'static> {
	/// Group key: the root gets class `g-<key>`.
	key:       String,
	/// Head label.
	label:     String,
	/// Optional head action.
	action:    Option<Action>,
	/// Called when the action is clicked.
	on_action: Option<OnAction<A>>,
	/// Called after a click on the head collapsed or expanded the group.
	on_toggle: Option<OnToggle<A>>,
}

impl<A: 'static> Default for NavGroup<A> {
	fn default() -> Self {
		Self {
			key:       String::new(),
			label:     String::new(),
			action:    None,
			on_action: None,
			on_toggle: None,
		}
	}
}

impl<A: 'static> NavGroup<A> {
	/// Sets the group key (`g-<key>` class).
	#[must_use]
	pub fn key(mut self, key: &str) -> Self {
		key.clone_into(&mut self.key);
		self
	}

	/// Sets the head label.
	#[must_use]
	pub fn label(mut self, label: &str) -> Self {
		label.clone_into(&mut self.label);
		self
	}

	/// Adds a head action button: icon, `aria-label`, `title`.
	#[must_use]
	pub fn action(mut self, action: (impl IconSet, &str, &str)) -> Self {
		self.action = Some((action.0.any(), action.1.to_owned(), action.2.to_owned()));
		self
	}

	/// Sets the action click handler.
	#[must_use]
	pub fn on_action(mut self, f: impl Fn(&mut A) + 'static) -> Self {
		self.on_action = Some(Rc::new(f));
		self
	}

	/// Sets the handler called after a click on the head collapsed
	/// (`true`) or expanded the group, e.g. to persist it.
	#[must_use]
	pub fn on_toggle(mut self, f: impl Fn(&mut A, &bool) + 'static) -> Self {
		self.on_toggle = Some(Rc::new(f));
		self
	}
}

/// A mounted [`NavGroup`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NavGroupHandle {
	/// The `div.nav-group`.
	pub root:  NodeId,
	/// The `button.nav-head`.
	pub head:  NodeId,
	/// The inner `div` rows go into.
	pub items: NodeId,
	/// The `span.n` count.
	pub count: NodeId,
}

impl NavGroupHandle {
	/// Sets the head count.
	pub fn set_count<A: 'static>(self, ui: &mut Ui<A>, n: usize) {
		let text = n.to_string();
		if ui.text_content(self.count) != text {
			ui.set_text(self.count, &text);
		}
	}

	/// Collapses or expands the group.
	pub fn set_collapsed<A: 'static>(self, ui: &mut Ui<A>, collapsed: bool) {
		set_collapsed(ui, self.root, self.head, collapsed);
	}

	/// Whether the group is collapsed.
	pub fn collapsed(self, doc: &Document) -> bool {
		doc.has_class(self.root, "collapsed")
	}
}

impl Handle for NavGroupHandle {
	fn root(&self) -> NodeId {
		self.root
	}

	fn slot(&self) -> NodeId {
		self.items
	}
}

impl<A: HasUi> Component<A> for NavGroup<A> {
	type Handle = NavGroupHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> NavGroupHandle {
		let r = ui!(ui, parent =>
			<div class="nav-group">
				<button ref=head class="nav-head">
					<span>{self.label}</span>
					<span ref=count class="n"></span>
				</button>
				<div class="nav-items"><div ref=items></div></div>
			</div>
		);
		let chev = super::decorative_icon(ui, Icon::Chev, r.head);
		ui.add_class(chev, "chev");
		ui.insert_before(r.head, chev, Some(r.count));
		ui.set_attr(r.head, "aria-expanded", "true");
		if !self.key.is_empty() {
			ui.add_class(r.root, &format!("g-{}", self.key));
		}
		if let Some((icon, label, title)) = self.action {
			let on_action = self.on_action;
			let act = ui!(ui, r.head =>
				<span class="act" role="button" aria-label={label} title={title}
					on:click={move |app: &mut A, ev| {
						ev.stop();
						if let Some(f) = &on_action {
							f(app);
						}
					}}></span>
			);
			super::decorative_icon(ui, icon, act.root);
		}
		let (root, head, on_toggle) = (r.root, r.head, self.on_toggle);
		ui.on(r.head, stencil_ui::EventKind::Click, move |app: &mut A, _| {
			let ui = app.ui();
			let collapsed = !ui.has_class(root, "collapsed");
			set_collapsed(ui, root, head, collapsed);
			if let Some(f) = &on_toggle {
				f(app, &collapsed);
			}
		});
		NavGroupHandle { root: r.root, head: r.head, items: r.items, count: r.count }
	}
}

/// Collapses or expands the group `root`: `.collapsed` on it, `aria-expanded`
/// on its `head`.
fn set_collapsed<A: 'static>(ui: &mut Ui<A>, root: NodeId, head: NodeId, collapsed: bool) {
	ui.toggle_class(root, "collapsed", collapsed);
	ui.set_attr(head, "aria-expanded", if collapsed { "false" } else { "true" });
}

/// A sidebar row: `<button class="nav-row" data-id><svg class="ico"
/// aria-hidden="true"/><span class="lbl"/><span class="meta"/></button>`
/// (L3587-3593); the active row (`.on`) is `aria-current="page"`.
pub struct NavRow<A: 'static> {
	/// `data-id` (empty: none).
	id:    String,
	/// Leading icon.
	icon:  Option<AnyIcon>,
	/// Label text.
	label: String,
	/// Trailing meta content.
	meta:  Option<Child<A>>,
}

impl<A: 'static> Default for NavRow<A> {
	fn default() -> Self {
		Self { id: String::new(), icon: None, label: String::new(), meta: None }
	}
}

impl<A: 'static> NavRow<A> {
	/// Sets `data-id`.
	#[must_use]
	pub fn id(mut self, id: &str) -> Self {
		id.clone_into(&mut self.id);
		self
	}

	/// Sets the leading icon.
	#[must_use]
	pub fn icon(mut self, icon: impl IconSet) -> Self {
		self.icon = Some(icon.any());
		self
	}

	/// Sets the label.
	#[must_use]
	pub fn label(mut self, label: &str) -> Self {
		label.clone_into(&mut self.label);
		self
	}

	/// Sets the meta content (text, badge, status dot, …).
	#[must_use]
	pub fn meta(mut self, meta: impl IntoChild<A> + 'static) -> Self {
		self.meta = Some(Child::new(meta));
		self
	}
}

/// A mounted [`NavRow`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NavRowHandle {
	/// The `button.nav-row`.
	pub root:  NodeId,
	/// The `span.lbl`.
	pub label: NodeId,
	/// The `span.meta`.
	pub meta:  NodeId,
}

impl NavRowHandle {
	/// Marks the row active (`.on`, `aria-current="page"`).
	pub fn set_on<A: 'static>(self, ui: &mut Ui<A>, on: bool) {
		ui.toggle_class(self.root, "on", on);
		if on {
			ui.set_attr(self.root, "aria-current", "page");
		} else {
			ui.remove_attr(self.root, "aria-current");
		}
	}

	/// Replaces the label.
	pub fn set_label<A: 'static>(self, ui: &mut Ui<A>, label: &str) {
		if ui.text_content(self.label) != label {
			ui.set_text(self.label, label);
		}
	}

	/// Replaces the meta with plain text.
	pub fn set_meta_text<A: 'static>(self, ui: &mut Ui<A>, text: &str) {
		ui.set_text(self.meta, text);
	}

	/// Replaces the meta content.
	pub fn set_meta<A: 'static>(self, ui: &mut Ui<A>, meta: impl IntoChild<A>) {
		ui.clear_children(self.meta);
		meta.mount_child(ui, self.meta);
	}

	/// Toggles the status layout of the meta (`.meta.status`).
	pub fn set_meta_status<A: 'static>(self, ui: &mut Ui<A>, status: bool) {
		ui.toggle_class(self.meta, "status", status);
	}

	/// Plays the arrival animation (`.arrive`).
	pub fn arrive<A: 'static>(self, ui: &mut Ui<A>) {
		ui.add_class(self.root, "arrive");
	}

	/// Restarts the bump animation (`.bump`), like `void offsetWidth`.
	pub fn bump<A: 'static>(self, ui: &mut Ui<A>) {
		ui.remove_class(self.root, "bump");
		ui.flush();
		ui.add_class(self.root, "bump");
	}
}

impl Handle for NavRowHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl<A: 'static> Component<A> for NavRow<A> {
	type Handle = NavRowHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> NavRowHandle {
		let r = ui!(ui, parent =>
			<button class="nav-row">
				<span ref=label class="lbl">{self.label}</span>
				<span ref=meta class="meta">{self.meta}</span>
			</button>
		);
		if let Some(icon) = self.icon {
			let svg = super::decorative_icon(ui, icon, r.root);
			ui.insert_before(r.root, svg, Some(r.label));
		}
		if !self.id.is_empty() {
			ui.set_attr(r.root, "data-id", self.id);
		}
		NavRowHandle { root: r.root, label: r.label, meta: r.meta }
	}
}
