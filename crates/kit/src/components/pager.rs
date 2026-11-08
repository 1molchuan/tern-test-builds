//! Paging controls with range, numbered-page and dot presentations.

use std::rc::Rc;

use stencil_icons::{AnyIcon, IconSet};
use stencil_ui::{Component, EventKind, Handle, HasUi, NodeId, Tag, Ui};

/// Handles a requested page navigation.
type OnPage<A> = Rc<dyn Fn(&mut A, &PageAction)>;

/// The page navigation requested by a pager button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageAction {
	/// Jump to the first page.
	First,
	/// Move to the previous page.
	Previous,
	/// Move to the next page.
	Next,
	/// Jump to the last page.
	Last,
	/// Select a zero-based page index.
	Page(usize),
}

/// The pager's central presentation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PagerKind {
	/// A live record range.
	#[default]
	Range,
	/// Numbered page buttons.
	Pages,
	/// Dot buttons named by page number.
	Dots,
}

/// Accessible labels for pager controls.
#[derive(Clone, Debug)]
pub struct PagerLabels {
	/// First page button.
	pub first:    String,
	/// Previous page button.
	pub previous: String,
	/// Next page button.
	pub next:     String,
	/// Last page button.
	pub last:     String,
	/// Prefix used to name a page button.
	pub page:     String,
}
impl Default for PagerLabels {
	fn default() -> Self {
		Self {
			first:    "First page".into(),
			previous: "Previous page".into(),
			next:     "Next page".into(),
			last:     "Last page".into(),
			page:     "Page".into(),
		}
	}
}

/// A pager with navigation controls and go-to and trailing slots.
pub struct Pager<A: 'static> {
	icons:   [Option<AnyIcon>; 4],
	on_page: Option<OnPage<A>>,
	kind:    PagerKind,
	class:   String,
	labels:  PagerLabels,
	pages:   Vec<usize>,
	current: usize,
}
impl<A: 'static> Default for Pager<A> {
	fn default() -> Self {
		Self {
			icons:   [None, None, None, None],
			on_page: None,
			kind:    PagerKind::Range,
			class:   String::new(),
			labels:  PagerLabels::default(),
			pages:   Vec::new(),
			current: 0,
		}
	}
}
impl<A: 'static> Pager<A> {
	/// Sets icons for first, previous, next and last, in that order.
	#[must_use]
	pub fn icons(
		mut self,
		first: impl IconSet,
		previous: impl IconSet,
		next: impl IconSet,
		last: impl IconSet,
	) -> Self {
		self.icons = [Some(first.any()), Some(previous.any()), Some(next.any()), Some(last.any())];
		self
	}

	/// Chooses range, numbered pages or dot navigation.
	#[must_use]
	pub const fn kind(mut self, kind: PagerKind) -> Self {
		self.kind = kind;
		self
	}

	/// Sets the zero-based page indices shown in a numbered or dot pager.
	#[must_use]
	pub fn pages(mut self, pages: Vec<usize>, current: usize) -> Self {
		self.pages = pages;
		self.current = current;
		self
	}

	/// Adds an application styling class.
	#[must_use]
	pub fn class(mut self, class: impl Into<String>) -> Self {
		self.class = class.into();
		self
	}

	/// Sets accessible control labels.
	#[must_use]
	pub fn labels(mut self, labels: PagerLabels) -> Self {
		self.labels = labels;
		self
	}

	/// Receives the requested navigation action.
	#[must_use]
	pub fn on_page(mut self, f: impl Fn(&mut A, &PageAction) + 'static) -> Self {
		self.on_page = Some(Rc::new(f));
		self
	}
}

/// Pager nodes exposed for dynamic labels, disabled states and go-to controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PagerHandle {
	/// The containing footer slot.
	pub root:  NodeId,
	/// First, previous, next and last buttons.
	pub nav:   [NodeId; 4],
	/// Live range label or page buttons container.
	pub label: NodeId,
	/// Slot for a go-to field.
	pub goto:  NodeId,
	/// Slot for trailing selection statistics.
	pub stats: NodeId,
}
impl Handle for PagerHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}
impl PagerHandle {
	/// Updates the live range label using one-based record numbers.
	pub fn set_range<A: 'static>(self, ui: &mut Ui<A>, first: u64, last: u64, total: u64) {
		fn grouped(n: u64) -> String {
			let text = n.to_string();
			let mut out = String::new();
			for (i, c) in text.chars().enumerate() {
				if i > 0 && (text.len() - i).is_multiple_of(3) {
					out.push(',');
				}
				out.push(c);
			}
			out
		}
		ui.set_text(
			self.label,
			&format!("{} – {} of {}", grouped(first), grouped(last), grouped(total)),
		);
	}

	/// Marks the current zero-based page in a numbered or dot pager.
	pub fn set_page<A: 'static>(self, ui: &mut Ui<A>, current: usize) {
		let children = ui.children(self.label).to_vec();
		for node in children {
			let selected = ui
				.attr(node, "data-page")
				.and_then(|value| value.text())
				.and_then(|value| value.parse::<usize>().ok())
				== Some(current);
			if selected {
				ui.set_attr(node, "aria-current", "page");
			} else {
				ui.remove_attr(node, "aria-current");
			}
		}
	}

	/// Mounts a numeric go-to field with the caller's accessible label.
	pub fn goto_field<A: HasUi>(
		self,
		ui: &mut Ui<A>,
		label: &str,
		on_change: impl Fn(&mut A, &i64) + 'static,
	) -> crate::NumberHandle {
		crate::NumberField::default()
			.empty()
			.placeholder(label)
			.label(label)
			.sm(true)
			.on_change(on_change)
			.mount(ui, self.goto)
	}
}
impl<A: 'static> Component<A> for Pager<A> {
	type Handle = PagerHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> PagerHandle {
		let root = ui.create(Tag::Div);
		ui.add_class(root, "kit-pager");
		if !self.class.is_empty() {
			ui.add_class(root, &self.class);
		}
		ui.append(parent, root);
		let mut nodes = Vec::with_capacity(4);
		let mut label = None;
		for (i, (action, name)) in [
			(PageAction::First, &self.labels.first),
			(PageAction::Previous, &self.labels.previous),
			(PageAction::Next, &self.labels.next),
			(PageAction::Last, &self.labels.last),
		]
		.into_iter()
		.enumerate()
		{
			if i == 2 {
				let node = ui.create(Tag::Span);
				ui.add_class(node, "kit-pager-label");
				ui.set_attr(node, "aria-live", "polite");
				ui.append(root, node);
				if self.kind != PagerKind::Range {
					for &index in &self.pages {
						let page = ui.create(Tag::Button);
						ui.add_class(page, "kit-pager-page");
						ui.set_attr(page, "data-page", index.to_string());
						if self.kind == PagerKind::Dots {
							ui.add_class(page, "kit-pager-dot");
						}
						ui.set_attr(
							page,
							"aria-label",
							format!("{} {}", self.labels.page, index.saturating_add(1)),
						);
						if index == self.current {
							ui.set_attr(page, "aria-current", "page");
						}
						let text = if self.kind == PagerKind::Dots {
							"•".to_owned()
						} else {
							index.saturating_add(1).to_string()
						};
						ui.append_text(page, &text);
						if let Some(callback) = self.on_page.clone() {
							ui.on(page, EventKind::Click, move |app: &mut A, _| {
								callback(app, &PageAction::Page(index));
							});
						}
						ui.append(node, page);
					}
				}
				label = Some(node);
			}
			let button = ui.create(Tag::Button);
			ui.add_class(button, "kit-pager-nav");
			ui.add_class(button, "icon-btn");
			ui.set_attr(button, "aria-label", name.clone());
			if let Some(icon) = self.icons[i] {
				super::decorative_icon(ui, icon, button);
			} else {
				ui.append_text(button, name);
			}
			if let Some(callback) = self.on_page.clone() {
				ui.on(button, EventKind::Click, move |app: &mut A, _| callback(app, &action));
			}
			ui.append(root, button);
			nodes.push(button);
		}
		let goto = ui.create(Tag::Span);
		ui.add_class(goto, "kit-pager-goto");
		ui.append(root, goto);
		let spacer = ui.create(Tag::Span);
		ui.add_class(spacer, "kit-pager-spacer");
		ui.append(root, spacer);
		let stats = ui.create(Tag::Span);
		ui.add_class(stats, "kit-pager-stats");
		ui.append(root, stats);
		PagerHandle {
			root,
			nav: [nodes[0], nodes[1], nodes[2], nodes[3]],
			label: label.expect("pager label"),
			goto,
			stats,
		}
	}
}
