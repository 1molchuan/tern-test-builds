//! Breadcrumb navigation with optional middle folding.

use std::rc::Rc;

use stencil_ui::{Component, EventKind, Handle, HasUi, NodeId, Tag, Ui};

/// Selects a breadcrumb by its original index.
type OnSelect<A> = Rc<dyn Fn(&mut A, &usize)>;
/// Opens a breadcrumb's menu at its anchor.
type OnMenu<A> = Rc<dyn Fn(&mut A, &usize, NodeId)>;

/// One breadcrumb's label and navigation state.
#[derive(Clone, Debug)]
pub struct Breadcrumb {
	/// Text shown in the trail and overflow menu.
	pub label:      String,
	/// Whether this item can be selected.
	pub selectable: bool,
	/// Whether this is the current location.
	pub current:    bool,
	/// Whether the item receives the arrival animation class.
	pub arrive:     bool,
}

/// A breadcrumb trail; selecting an item reports its original index.
pub struct Breadcrumbs<A: 'static> {
	items:          Vec<Breadcrumb>,
	max:            usize,
	separator:      String,
	overflow_label: String,
	label:          String,
	menu_label:     Option<String>,
	on_select:      Option<OnSelect<A>>,
	on_menu:        Option<OnMenu<A>>,
}

impl<A: 'static> Default for Breadcrumbs<A> {
	fn default() -> Self {
		Self {
			items:          Vec::new(),
			max:            usize::MAX,
			separator:      "/".into(),
			overflow_label: stencil_i18n::tr!("breadcrumbs.overflow").into(),
			label:          stencil_i18n::tr!("breadcrumbs.label").into(),
			menu_label:     None,
			on_select:      None,
			on_menu:        None,
		}
	}
}

impl<A: 'static> Breadcrumbs<A> {
	/// Sets the items in path order.
	#[must_use]
	pub fn items(mut self, items: Vec<Breadcrumb>) -> Self {
		self.items = items;
		self
	}

	/// Sets the maximum number of visible items including the overflow button.
	#[must_use]
	pub fn max(mut self, max: usize) -> Self {
		self.max = max.max(3);
		self
	}

	/// Sets the visible separator between crumbs.
	#[must_use]
	pub fn separator(mut self, separator: impl Into<String>) -> Self {
		self.separator = separator.into();
		self
	}

	/// Names the folded-crumb menu button.
	#[must_use]
	pub fn overflow_label(mut self, label: impl Into<String>) -> Self {
		self.overflow_label = label.into();
		self
	}

	/// Names the breadcrumb navigation.
	#[must_use]
	pub fn label(mut self, label: impl Into<String>) -> Self {
		self.label = label.into();
		self
	}

	/// Sets the prefix for per-crumb menu button names.
	#[must_use]
	pub fn menu_label(mut self, label: impl Into<String>) -> Self {
		self.menu_label = Some(label.into());
		self
	}

	/// Sets the navigation callback.
	#[must_use]
	pub fn on_select(mut self, f: impl Fn(&mut A, &usize) + 'static) -> Self {
		self.on_select = Some(Rc::new(f));
		self
	}

	/// Adds a menu button to each visible crumb and reports its index and
	/// anchor.
	#[must_use]
	pub fn on_menu(mut self, f: impl Fn(&mut A, &usize, NodeId) + 'static) -> Self {
		self.on_menu = Some(Rc::new(f));
		self
	}
}

impl<A: HasUi> Breadcrumbs<A> {
	/// Replaces a trail's contents, letting the caller render each indexed
	/// crumb.
	pub fn render_with(
		self,
		ui: &mut Ui<A>,
		root: NodeId,
		mut item: impl FnMut(&mut Ui<A>, NodeId, usize, &Breadcrumb),
	) {
		ui.add_class(root, "kit-breadcrumbs");
		ui.clear_children(root);
		for (index, crumb) in self.items.iter().enumerate() {
			item(ui, root, index, crumb);
		}
	}

	/// Replaces the contents of an existing navigation element.
	pub fn render(self, ui: &mut Ui<A>, root: NodeId) {
		ui.add_class(root, "kit-breadcrumbs");
		ui.clear_children(root);
		let len = self.items.len();
		let folded = len > self.max;
		let tail = if folded { len - (self.max - 2) } else { 1 };
		for (i, item) in self.items.iter().enumerate() {
			if folded && i > 0 && i < tail {
				if i == 1 {
					separator(ui, root, &self.separator);
					let button = ui.create(Tag::Button);
					ui.add_class(button, "kit-crumb");
					ui.set_attr(button, "aria-label", self.overflow_label.clone());
					ui.set_attr(button, "aria-haspopup", "menu");
					ui.append_text(button, "…");
					ui.append(root, button);
					let items: Vec<_> = self.items[1..tail]
						.iter()
						.enumerate()
						.map(|(j, item)| (j + 1, item.label.clone(), item.selectable))
						.collect();
					let callback = self.on_select.clone();
					ui.on(button, EventKind::Click, move |app: &mut A, _| {
						let entries = items
							.iter()
							.filter(|(_, _, selectable)| *selectable)
							.map(|(index, label, _)| {
								let index = *index;
								let callback = callback.clone();
								crate::MenuItem::new(label.clone()).on_click(move |app| {
									if let Some(callback) = &callback {
										callback(app, &index);
									}
								})
							})
							.collect::<Vec<_>>();
						crate::Menu::default()
							.items(entries)
							.open_below(app.ui(), button);
					});
				}
				continue;
			}
			if i > 0 {
				separator(ui, root, &self.separator);
			}
			let node = ui.create(if item.selectable && !item.current {
				Tag::Button
			} else {
				Tag::Span
			});
			ui.add_class(node, "kit-crumb");
			if item.current {
				ui.add_class(node, "kit-crumb-current");
				ui.set_attr(node, "aria-current", "page");
			}
			if item.arrive {
				ui.add_class(node, "kit-crumb-arrive");
			}
			let label = ui.create(Tag::Span);
			ui.append_text(label, &item.label);
			ui.append(node, label);
			if item.selectable && !item.current {
				let callback = self.on_select.clone();
				ui.on(node, EventKind::Click, move |app: &mut A, _| {
					if let Some(callback) = &callback {
						callback(app, &i);
					}
				});
			}
			ui.append(root, node);
			if let Some(callback) = self.on_menu.clone() {
				let menu = ui.create(Tag::Button);
				ui.add_class(menu, "kit-crumb-menu");
				let name = if let Some(prefix) = &self.menu_label {
					format!("{prefix} {}", item.label)
				} else {
					stencil_i18n::tr!("breadcrumbs.options_for", item = item.label.as_str())
				};
				ui.set_attr(menu, "aria-label", name);
				ui.set_attr(menu, "aria-haspopup", "menu");
				ui.append_text(menu, "…");
				ui.append(root, menu);
				ui.on(menu, EventKind::Click, move |app: &mut A, _| callback(app, &i, menu));
			}
		}
	}
}

fn separator<A: 'static>(ui: &mut Ui<A>, root: NodeId, text: &str) {
	let node = ui.create(Tag::Span);
	ui.add_class(node, "kit-crumb-separator");
	ui.set_attr(node, "aria-hidden", "true");
	ui.append_text(node, text);
	ui.append(root, node);
}

/// A mounted breadcrumb navigation element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BreadcrumbsHandle {
	/// The navigation element.
	pub root: NodeId,
}
impl Handle for BreadcrumbsHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}
impl<A: HasUi> Component<A> for Breadcrumbs<A> {
	type Handle = BreadcrumbsHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> BreadcrumbsHandle {
		let root = ui.create(Tag::Nav);
		ui.set_attr(root, "aria-label", self.label.clone());
		ui.append(parent, root);
		self.render(ui, root);
		BreadcrumbsHandle { root }
	}
}
