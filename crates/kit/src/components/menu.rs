//! Popover menus (`.pop` with `.mi` items, `.mi-row` control rows and `.sep`
//! separators).

use std::rc::Rc;

use stencil_ui::{Child, EventKind, Handle, HasUi, IntoChild, NodeId, Tag, Ui};

/// Menu callback.
type Callback<A> = Rc<dyn Fn(&mut A)>;

/// One row of a [`Menu`]: an item, a control row or a separator.
///
/// An item is `<button class="mi" role="menuitem">[lead]Label<span
/// class="sub">…</span></button>` (the lead `aria-hidden`); a control row
/// is [`MenuItem::row`]; a separator is `<div class="sep" role="separator">`.
pub struct MenuItem<A: 'static> {
	/// Leading visual (icon or avatar).
	pub lead:     Option<Child<A>>,
	/// Label text.
	pub label:    String,
	/// Trailing content (`.sub`).
	pub sub:      Option<Child<A>>,
	/// Click action (runs before the menu closes).
	pub on_click: Option<Callback<A>>,
	/// What the row is.
	kind:         Kind,
}

/// What a [`MenuItem`] mounts as.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
	/// A `.mi` button.
	Item,
	/// A `.mi-row` group.
	Row,
	/// A `.sep` line.
	Separator,
}

impl<A: 'static> MenuItem<A> {
	/// A labelled item.
	pub fn new(label: impl Into<String>) -> Self {
		Self {
			lead:      None,
			label:     label.into(),
			sub:       None,
			on_click:  None,
			kind:      Kind::Item,
		}
	}

	/// A separator.
	pub fn separator() -> Self {
		Self { kind: Kind::Separator, ..Self::new("") }
	}

	/// A row of controls: `<div class="mi-row" role="group">[lead]Label<span
	/// class="sub">controls</span></div>`, labelled `label`. The controls
	/// (swatches, a segmented choice) handle their own clicks; a click on
	/// one still closes the menu.
	pub fn row(label: impl Into<String>, controls: impl IntoChild<A> + 'static) -> Self {
		Self { kind: Kind::Row, ..Self::new(label) }.sub(controls)
	}

	/// Sets the leading visual.
	#[must_use]
	pub fn lead(mut self, lead: impl IntoChild<A> + 'static) -> Self {
		self.lead = Some(Child::new(lead));
		self
	}

	/// Sets the trailing `.sub` content.
	#[must_use]
	#[allow(clippy::should_implement_trait, reason = "mirrors the page's `.sub` slot name")]
	pub fn sub(mut self, sub: impl IntoChild<A> + 'static) -> Self {
		self.sub = Some(Child::new(sub));
		self
	}

	/// Sets the click action.
	#[must_use]
	pub fn on_click(mut self, f: impl Fn(&mut A) + 'static) -> Self {
		self.on_click = Some(Rc::new(f));
		self
	}
}

/// A popover menu (`<div class="pop" role="menu">`), opened at a viewport
/// point under `<body>`.
pub struct Menu<A: 'static> {
	/// Rows in order.
	items:    Vec<MenuItem<A>>,
	/// Called whenever the menu closes itself (a click inside it).
	on_close: Option<Callback<A>>,
}

impl<A: 'static> Default for Menu<A> {
	fn default() -> Self {
		Self { items: Vec::new(), on_close: None }
	}
}

/// A mounted [`Menu`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MenuHandle {
	/// The `.pop` element.
	pub root: NodeId,
}

impl Handle for MenuHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl MenuHandle {
	/// Removes the menu (no-op when already removed).
	pub fn close<A: 'static>(self, ui: &mut Ui<A>) {
		if ui.contains(self.root) {
			ui.remove(self.root);
		}
	}

	/// Whether the menu is still mounted.
	pub fn is_open<A: 'static>(self, ui: &Ui<A>) -> bool {
		ui.contains(self.root)
	}
}

impl<A: HasUi> Menu<A> {
	/// Appends a row.
	#[must_use]
	pub fn item(mut self, item: MenuItem<A>) -> Self {
		self.items.push(item);
		self
	}

	/// Sets the callback run after a click inside the menu closed it.
	#[must_use]
	pub fn on_close(mut self, f: impl Fn(&mut A) + 'static) -> Self {
		self.on_close = Some(Rc::new(f));
		self
	}

	/// Mounts the menu under `<body>` with its top-left corner at viewport
	/// (`x`, `y`) px. Pressing an item keeps focus and the document
	/// selection; any click inside stops propagation, runs the clicked
	/// item's action and closes the menu.
	pub fn open(self, ui: &mut Ui<A>, x: f32, y: f32) -> MenuHandle {
		let root = ui.create(Tag::Div);
		ui.add_class(root, "pop");
		ui.set_attr(root, "role", "menu");
		ui.set_style_prop(root, "left", &format!("{x}px"));
		ui.set_style_prop(root, "top", &format!("{y}px"));
		for item in self.items {
			let row = match item.kind {
				Kind::Separator => {
					let sep = ui.create(Tag::Div);
					ui.add_class(sep, "sep");
					ui.set_attr(sep, "role", "separator");
					ui.append(root, sep);
					continue;
				},
				Kind::Item => {
					let row = ui.create(Tag::Button);
					ui.add_class(row, "mi");
					ui.set_attr(row, "role", "menuitem");
					// As in a native menu, choosing an item leaves focus and the
					// document selection alone, so Copy still finds the text.
					ui.on(row, EventKind::PointerDown, |_: &mut A, ev| ev.prevent());
					row
				},
				Kind::Row => {
					let row = ui.create(Tag::Div);
					ui.add_class(row, "mi-row");
					ui.set_attr(row, "role", "group");
					ui.set_attr(row, "aria-label", item.label.clone());
					row
				},
			};
			if let Some(lead) = item.lead {
				lead.mount_child(ui, row);
				// The lead is a visual (icon, avatar) beside the label, which
				// names the item.
				let lead: Vec<NodeId> = ui.children(row).to_vec();
				for n in lead {
					if !ui.node(n).is_text() {
						ui.set_attr(n, "aria-hidden", "true");
					}
				}
			}
			ui.append_text(row, &item.label);
			if let Some(sub) = item.sub {
				let span = ui.create(Tag::Span);
				ui.add_class(span, "sub");
				sub.mount_child(ui, span);
				ui.append(row, span);
			}
			if let Some(f) = item.on_click {
				ui.on(row, EventKind::Click, move |app: &mut A, _| f(app));
			}
			ui.append(root, row);
		}
		let handle = MenuHandle { root };
		let on_close = self.on_close;
		ui.on(root, EventKind::Click, move |app: &mut A, ev| {
			ev.stop();
			handle.close(app.ui());
			if let Some(f) = &on_close {
				f(app);
			}
		});
		let body = ui.body();
		ui.append(body, root);
		handle
	}
}
