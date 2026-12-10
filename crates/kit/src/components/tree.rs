//! Docked tree (`.tree`, `styles/tree.css`): the "docked tree" sidebar shape.
//! 24px rows indented 14px per level, 1px indent guides per ancestor level,
//! disclosure chevrons that rotate while children fold in and out, section
//! nodes, dimmed empty sections, meta on the right, and the neutral
//! selection plate (`--row-cur` while the tree has focus, `--row-cur-idle`
//! otherwise; no accent tint, no leading bar). [`TreePane`] docks one flush
//! inside `#panel` (with `html.side-docked` dropping the page sidebar).
//!
//! DOM, one `.tree-node` per item:
//!
//! ```text
//! <div class="tree" role="tree">
//!   <div class="tree-node [shut]" role="treeitem" data-id aria-level aria-expanded
//!        aria-selected tabindex style="--d:<depth>">
//!     <div class="tree-row [sec] [dim] [cur] [on] [shut]">
//!       <svg class="ico tw"/> | <span class="tw"/>   disclosure column (10px)
//!       <svg class="ico"/>?  <span class="lbl"/>  <span class="meta"/>?  <span class="badge rv-count"/>?
//!     </div>
//!     <div class="tree-kids" role="group"><div>…child nodes…</div></div>
//!   </div>
//! </div>
//! ```
//!
//! Guides are drawn by each `.tree-kids > div` (a `::before` line at its
//! parent's chevron), so nested groups stack them without per-row
//! backgrounds; folding animates `grid-template-rows` 1fr → 0fr like
//! `.nav-items`. Open state and selection live in the DOM (classes), so the
//! handle is `Copy`; [`TreeHandle::set_items`] reconciles by id and only
//! rebuilds rows whose content changed.
//!
//! Keyboard (on the focused node, roving `tabindex`): ↑/↓ move, ←/→ collapse /
//! expand (or step to the parent / first child), Home/End jump, ⏎ activates a
//! leaf or toggles a parent.
//!
//! Large trees (file trees, thousands of refs) should not mount a node per
//! item: [`flatten`] the open items into an engine virtual container
//! (`stencil_ui::Document::set_uniform_items`, [`TREE_ROW`] px apart) whose
//! `.tree-row`s [`FlatRow::sync`] fills. Such flat rows draw their guides
//! themselves: one
//! `repeating-linear-gradient` background sized `--d × 14px` (`tree.css`), so
//! a row's depth is its only per-row guide state.

use std::{
	hash::{Hash, Hasher},
	rc::Rc,
};

use stencil_icons::{AnyIcon, IconSet};
use stencil_ui::{Component, EventKind, Handle, HasUi, Key, NodeId, ScrollBlock, Tag, Ui};

use super::{Selection, TypeAhead};

/// How a flat tree exposes its visible rows to assistive technology.
#[derive(Clone, Copy)]
pub enum TreeNodes<'a> {
	/// Mounted rows with a roving tab stop.
	Roving(&'a [NodeId]),
	/// Mounted rows with focus on the root.
	Active(&'a [NodeId]),
	/// An engine virtual container with focus on the root.
	Virtual(NodeId),
}

/// How movement affects the selected keys.
#[derive(Clone, Copy)]
pub enum TreeSelectMode {
	/// Select only the destination.
	Replace,
	/// Extend the range to the destination.
	Extend,
	/// Move the cursor without changing selection.
	Cursor,
}

/// Applies tree navigation to a mounted or virtual flat list.
///
/// Fold actions update the mounted disclosure state and are returned to the
/// caller, which owns and updates the underlying model before rebuilding rows.
pub struct TreeDriver<'a, K> {
	/// Focusable tree root.
	pub root:     NodeId,
	/// Actual scrolling viewport.
	pub scroller: NodeId,
	/// Row height in window pixels.
	pub stride:   f32,
	/// Mounted or virtual row access and focus scheme.
	pub nodes:    TreeNodes<'a>,
	/// Stable keys in visible row order.
	pub keys:     &'a [K],
	/// Visible row metadata in the same order.
	pub rows:     &'a [TreeNavRow<'a>],
	/// Selection behavior for movement.
	pub mode:     TreeSelectMode,
}

impl<K: Eq + Hash + Clone> TreeDriver<'_, K> {
	/// Returns the number of rows in the scroller's viewport.
	pub fn page<A>(&self, ui: &Ui<A>) -> usize {
		((ui.client_size(self.scroller).h / self.stride).floor() as usize).max(1)
	}

	/// Applies an action to selection, focus, disclosure ARIA and reveal.
	pub fn apply<A: 'static>(
		&self,
		ui: &mut Ui<A>,
		selection: &mut Selection<K>,
		action: TreeNavAction,
	) -> TreeNavAction {
		let at = match action {
			TreeNavAction::Move(at) => {
				let Some(key) = self.keys.get(at).cloned() else {
					return TreeNavAction::Handled;
				};
				match self.mode {
					TreeSelectMode::Replace => selection.select_only(key),
					TreeSelectMode::Extend => selection.extend_to(key, self.keys),
					TreeSelectMode::Cursor => selection.set_cursor(key),
				}
				at
			},
			TreeNavAction::Fold(open) => {
				if let Some(at) = selection
					.cursor()
					.and_then(|key| self.keys.iter().position(|k| k == key))
					&& let Some(node) = self.node(ui, at)
				{
					ui.set_attr(node, "aria-expanded", if open { "true" } else { "false" });
				}
				return action;
			},
			_ => return action,
		};
		if let TreeNodes::Virtual(container) = self.nodes {
			ui.pin_item(container, Some(at));
			ui.reveal_item(container, at, ScrollBlock::Nearest);
		}
		match self.nodes {
			TreeNodes::Roving(nodes) | TreeNodes::Active(nodes) => {
				for (i, &node) in nodes.iter().enumerate() {
					self.sync_row(ui, selection, i, node, at);
				}
			},
			TreeNodes::Virtual(container) => {
				for i in ui.mounted_items(container) {
					if let Some(node) = ui.item_element(container, i) {
						self.sync_row(ui, selection, i, node, at);
					}
				}
			},
		}
		match self.nodes {
			TreeNodes::Roving(nodes) => {
				if let Some(&node) = nodes.get(at) {
					ui.focus(node);
					ui.scroll_into_view(node, ScrollBlock::Nearest);
				}
			},
			TreeNodes::Active(nodes) => {
				if let Some(&node) = nodes.get(at) {
					ui.set_attr(
						self.root,
						"aria-activedescendant",
						format!("tree-{:?}-{at}", self.root),
					);
					ui.scroll_into_view(node, ScrollBlock::Nearest);
				}
			},
			TreeNodes::Virtual(_) => {
				ui.set_attr(self.root, "aria-activedescendant", format!("tree-{:?}-{at}", self.root));
			},
		}
		action
	}

	/// Updates one mounted row's selection, disclosure and focus attributes.
	fn sync_row<A: 'static>(
		&self,
		ui: &mut Ui<A>,
		selection: &Selection<K>,
		i: usize,
		node: NodeId,
		at: usize,
	) {
		if !matches!(self.mode, TreeSelectMode::Cursor)
			&& let Some(key) = self.keys.get(i)
		{
			ui.set_attr(
				node,
				"aria-selected",
				if selection.contains(key) {
					"true"
				} else {
					"false"
				},
			);
		}
		if let Some(row) = self.rows.get(i) {
			if row.has_children {
				ui.set_attr(node, "aria-expanded", if row.open { "true" } else { "false" });
			} else if matches!(self.nodes, TreeNodes::Virtual(_)) {
				ui.remove_attr(node, "aria-expanded");
			}
		}
		if matches!(self.nodes, TreeNodes::Roving(_)) {
			ui.set_attr(node, "tabindex", if i == at { "0" } else { "-1" });
		} else {
			ui.set_attr(node, "id", format!("tree-{:?}-{i}", self.root));
		}
	}

	/// Finds the mounted node for a visible row.
	fn node<A>(&self, ui: &Ui<A>, at: usize) -> Option<NodeId> {
		match self.nodes {
			TreeNodes::Roving(nodes) | TreeNodes::Active(nodes) => nodes.get(at).copied(),
			TreeNodes::Virtual(container) => ui.item_element(container, at),
		}
	}
}

/// Styling classes for a flat disclosure row and its content slots.
pub struct DisclosureClasses<'a> {
	/// Treeitem element.
	pub node:   &'a str,
	/// Row element.
	pub row:    &'a str,
	/// Disclosure button.
	pub toggle: &'a str,
	/// Leading icon slot.
	pub icon:   &'a str,
	/// Label slot.
	pub label:  &'a str,
	/// Child group.
	pub group:  &'a str,
	/// Class hiding an element.
	pub hidden: &'a str,
}

/// A flat treeitem with caller-owned icon and label slots.
pub struct DisclosureRow {
	/// Treeitem element.
	pub node:   NodeId,
	/// Row element.
	pub row:    NodeId,
	/// Disclosure button; the caller supplies its icon.
	pub toggle: NodeId,
	/// Leading icon slot.
	pub icon:   NodeId,
	/// Label slot.
	pub label:  NodeId,
	/// Child group.
	pub group:  NodeId,
}

impl DisclosureRow {
	/// Creates a detached treeitem, with its slots and accessible roles.
	pub fn new<A: 'static>(ui: &mut Ui<A>, id: &str, classes: &DisclosureClasses<'_>) -> Self {
		let node = ui.create(Tag::Div);
		ui.add_class(node, classes.node);
		ui.set_attr(node, "role", "treeitem");
		ui.set_attr(node, "aria-level", "1");
		ui.style(node).var("--d", 0);
		let row = ui.create(Tag::Div);
		ui.add_class(row, classes.row);
		ui.add_class(row, "leaf");
		ui.set_attr(row, "data-key", id.to_owned());
		ui.append(node, row);
		let toggle = ui.create(Tag::Button);
		ui.add_class(toggle, classes.toggle);
		ui.set_attr(toggle, "data-key", id.to_owned());
		ui.set_attr(toggle, "tabindex", "-1");
		ui.set_attr(toggle, "aria-hidden", "true");
		ui.append(row, toggle);
		let icon = ui.create(Tag::Span);
		ui.add_class(icon, classes.icon);
		ui.add_class(icon, classes.hidden);
		ui.set_attr(icon, "aria-hidden", "true");
		ui.append(row, icon);
		let label = ui.create(Tag::Div);
		ui.add_class(label, classes.label);
		ui.append(row, label);
		let group = ui.create(Tag::Div);
		ui.add_class(group, classes.group);
		ui.add_class(group, classes.hidden);
		ui.set_attr(group, "role", "group");
		ui.append(node, group);
		Self { node, row, toggle, icon, label, group }
	}

	/// Updates depth and its accessible level.
	pub fn set_depth<A: 'static>(&self, ui: &mut Ui<A>, depth: usize) {
		ui.style(self.node).var("--d", depth);
		ui.set_attr(self.node, "aria-level", (depth + 1).to_string());
	}

	/// Updates whether this row has a disclosure.
	pub fn set_parent<A: 'static>(&self, ui: &mut Ui<A>, parent: bool, hidden: &str) {
		ui.toggle_class(self.row, "leaf", !parent);
		ui.toggle_class(self.group, hidden, !parent);
		if parent {
			ui.remove_attr(self.toggle, "tabindex");
			ui.remove_attr(self.toggle, "aria-hidden");
		} else {
			ui.set_attr(self.toggle, "tabindex", "-1");
			ui.set_attr(self.toggle, "aria-hidden", "true");
			ui.remove_attr(self.node, "aria-expanded");
		}
	}

	/// Updates disclosure state and the button's accessible name.
	pub fn set_open<A: 'static>(&self, ui: &mut Ui<A>, open: bool) {
		ui.toggle_class(self.node, "shut", !open);
		ui.set_attr(self.node, "aria-expanded", if open { "true" } else { "false" });
		let label = if open {
			stencil_i18n::tr!("tree.collapse")
		} else {
			stencil_i18n::tr!("tree.expand")
		};
		ui.set_attr(self.toggle, "title", label.clone());
		ui.set_attr(self.toggle, "aria-label", label);
	}
}

/// A visible row supplied to [`TreeNav`], in depth-first order.
pub struct TreeNavRow<'a> {
	/// Nesting depth, with roots at zero.
	pub depth:        usize,
	/// Whether the row can be expanded.
	pub has_children: bool,
	/// Whether its children are currently visible.
	pub open:         bool,
	/// Accessible label used for type-ahead.
	pub label:        &'a str,
}

/// The result of a tree navigation key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeNavAction {
	/// Move the focus to this visible row.
	Move(usize),
	/// Set the current row's expansion state.
	Fold(bool),
	/// Activate the current row.
	Activate,
	/// The key was handled but no movement was possible.
	Handled,
	/// The key does not belong to the controller.
	Ignored,
}

/// Flatten-driven keyboard navigation for trees rendering their own rows.
///
/// Callers retain model state and use [`TreeDriver`] to apply the action.
/// The driver supports roving focus and root-focused active descendants.
#[derive(Clone, Debug, Default)]
pub struct TreeNav {
	type_ahead: TypeAhead,
	wrap:       bool,
}

impl TreeNav {
	/// Enables wrapping at the ends for arrow-key movement.
	#[must_use]
	pub const fn wrap(mut self, wrap: bool) -> Self {
		self.wrap = wrap;
		self
	}

	/// Resolves a key against visible rows, a focused index and page size.
	pub fn key(
		&mut self,
		key: Key,
		rows: &[TreeNavRow<'_>],
		cursor: Option<usize>,
		page: usize,
		now: f64,
	) -> TreeNavAction {
		let Some(last) = rows.len().checked_sub(1) else {
			return TreeNavAction::Ignored;
		};
		let at = cursor.unwrap_or(0).min(last);
		let row = &rows[at];
		let movement = match key {
			Key::Up => Some(if self.wrap && at == 0 {
				last
			} else {
				at.saturating_sub(1)
			}),
			Key::Down => Some(if self.wrap && at == last {
				0
			} else {
				(at + 1).min(last)
			}),
			Key::Home => Some(0),
			Key::End => Some(last),
			Key::PageUp => Some(at.saturating_sub(page.max(1))),
			Key::PageDown => Some(at.saturating_add(page.max(1)).min(last)),
			Key::Left if row.has_children && row.open => return TreeNavAction::Fold(false),
			Key::Left => (0..at).rev().find(|&i| rows[i].depth < row.depth),
			Key::Right if row.has_children && !row.open => return TreeNavAction::Fold(true),
			Key::Right if row.has_children && row.open => {
				(at < last && rows[at + 1].depth > row.depth).then_some(at + 1)
			},
			Key::Right => None,
			Key::Enter => return TreeNavAction::Activate,
			Key::Char(ch) if !ch.is_control() => {
				self.type_ahead.push(ch, now);
				self.type_ahead.find(rows.len(), at, |i| rows[i].label)
			},
			_ => return TreeNavAction::Ignored,
		};
		movement.map_or(TreeNavAction::Handled, TreeNavAction::Move)
	}
}

/// Row height in CSS px (`.tree-row`), the stride of a virtualized pool.
pub const TREE_ROW: f32 = 24.0;

/// Indent per depth level in CSS px (`--d * 14px`).
pub const TREE_INDENT: f32 = 14.0;

/// Selection / activation callback, with the node id.
type OnId<A> = Rc<dyn Fn(&mut A, &str)>;
/// Toggle callback, with the node id and whether it is now open.
type OnToggle<A> = Rc<dyn Fn(&mut A, &str, bool)>;

/// One node of a [`Tree`]: a leaf, a parent (non-empty `children`) or a
/// section head.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TreeItem {
	/// Stable id (`data-id`), unique among its siblings; callbacks receive it.
	pub id:       String,
	/// Row label (also the node's accessible name).
	pub label:    String,
	/// Leading icon; sections usually have none.
	pub icon:     Option<AnyIcon>,
	/// Mono meta on the right (counts, SHAs, `↑1 ↓0`); empty for none.
	pub meta:     String,
	/// Attention pill on the right (`.badge.rv-count`); empty for none.
	pub badge:    String,
	/// Section head (`.sec`, weight 500): always shows its chevron and dims
	/// while it has no children.
	pub section:  bool,
	/// Emphasised label (`.cur`: the checked-out branch, the open file).
	pub current:  bool,
	/// 6px of air above the node (`.gap`), separating runs of top-level rows.
	pub spaced:   bool,
	/// Whether the node starts open (applies when the node is created; later
	/// [`TreeHandle::set_items`] calls keep the user's toggles).
	pub open:     bool,
	/// Child nodes.
	pub children: Vec<Self>,
}

impl TreeItem {
	/// A leaf reading `label`.
	pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
		Self { id: id.into(), label: label.into(), ..Self::default() }
	}

	/// A section head reading `label`, open.
	pub fn section(id: impl Into<String>, label: impl Into<String>) -> Self {
		Self { section: true, open: true, ..Self::new(id, label) }
	}

	/// Sets the leading icon.
	#[must_use]
	pub fn icon(mut self, icon: impl IconSet) -> Self {
		self.icon = Some(icon.any());
		self
	}

	/// Sets the meta (a count, a size) on the right.
	#[must_use]
	pub fn meta(mut self, meta: impl Into<String>) -> Self {
		self.meta = meta.into();
		self
	}

	/// Sets the attention pill.
	#[must_use]
	pub fn badge(mut self, badge: impl Into<String>) -> Self {
		self.badge = badge.into();
		self
	}

	/// Emphasises the label (`.cur`).
	#[must_use]
	pub const fn current(mut self, current: bool) -> Self {
		self.current = current;
		self
	}

	/// Leaves 6px of air above the node.
	#[must_use]
	pub const fn spaced(mut self) -> Self {
		self.spaced = true;
		self
	}

	/// Sets whether the node starts open.
	#[must_use]
	pub const fn open(mut self, open: bool) -> Self {
		self.open = open;
		self
	}

	/// Sets the children.
	#[must_use]
	pub fn children(mut self, children: Vec<Self>) -> Self {
		self.children = children;
		self
	}

	/// Whether the row shows a disclosure chevron.
	const fn disclosure(&self) -> bool {
		self.section || !self.children.is_empty()
	}

	/// A hash of what the row paints (not state: selection, open).
	fn signature(&self) -> u64 {
		let mut h = stencil_hash::hasher();
		(self.icon, &self.label, &self.meta, &self.badge).hash(&mut h);
		(self.section, self.current, self.children.is_empty()).hash(&mut h);
		h.finish()
	}
}

/// A docked tree. Mount it into a scroll container (a [`TreePane`]'s body, or
/// any `overflow:auto` box).
pub struct Tree<A: 'static> {
	/// The nodes.
	items:       Vec<TreeItem>,
	/// Accessible name of the tree.
	label:       String,
	/// Initially selected id.
	selected:    Option<String>,
	/// Called when a click or a keyboard move selects a node.
	on_select:   Option<OnId<A>>,
	/// Called when a leaf is activated (⏎, double click).
	on_activate: Option<OnId<A>>,
	/// Called when the user opens or closes a node.
	on_toggle:   Option<OnToggle<A>>,
}

impl<A: 'static> Default for Tree<A> {
	fn default() -> Self {
		Self {
			items:       Vec::new(),
			label:       String::new(),
			selected:    None,
			on_select:   None,
			on_activate: None,
			on_toggle:   None,
		}
	}
}

impl<A: 'static> Tree<A> {
	/// Sets the nodes.
	#[must_use]
	pub fn items(mut self, items: Vec<TreeItem>) -> Self {
		self.items = items;
		self
	}

	/// Sets the tree's accessible name (`aria-label`).
	#[must_use]
	pub fn label(mut self, label: impl Into<String>) -> Self {
		self.label = label.into();
		self
	}

	/// Selects the node `id` on mount.
	#[must_use]
	pub fn selected(mut self, id: impl Into<String>) -> Self {
		self.selected = Some(id.into());
		self
	}

	/// Sets the selection callback: every click and keyboard move, with the
	/// node id (sections included).
	#[must_use]
	pub fn on_select(mut self, f: impl Fn(&mut A, &str) + 'static) -> Self {
		self.on_select = Some(Rc::new(f));
		self
	}

	/// Sets the activation callback: ⏎ or double click on a leaf.
	#[must_use]
	pub fn on_activate(mut self, f: impl Fn(&mut A, &str) + 'static) -> Self {
		self.on_activate = Some(Rc::new(f));
		self
	}

	/// Sets the toggle callback (the user opened or closed a node), to persist
	/// open state.
	#[must_use]
	pub fn on_toggle(mut self, f: impl Fn(&mut A, &str, bool) + 'static) -> Self {
		self.on_toggle = Some(Rc::new(f));
		self
	}
}

/// A mounted [`Tree`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TreeHandle {
	/// The `div.tree`.
	pub root: NodeId,
}

impl Handle for TreeHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl TreeHandle {
	/// Reconciles the nodes with `items` by id: moves, adds and removes nodes,
	/// rebuilds only rows whose content changed, and keeps open state and the
	/// selection of surviving nodes.
	pub fn set_items<A: 'static>(self, ui: &mut Ui<A>, items: &[TreeItem]) {
		sync_children(ui, self.root, items, 0);
		if self.selected_node(ui).is_none() {
			roving(ui, self.root, None);
		}
	}

	/// Selects the node `id` (`None` clears), without calling back.
	pub fn select<A: 'static>(self, ui: &mut Ui<A>, id: Option<&str>) {
		let node = id.and_then(|id| find(ui, self.root, id));
		select_node(ui, self.root, node);
	}

	/// The selected node's id.
	pub fn selected<A: 'static>(self, ui: &Ui<A>) -> Option<String> {
		self.selected_node(ui).map(|n| node_id(ui, n))
	}

	/// Opens or closes the node `id`, without calling back.
	pub fn set_open<A: 'static>(self, ui: &mut Ui<A>, id: &str, open: bool) {
		if let Some(node) = find(ui, self.root, id) {
			set_open(ui, node, open);
		}
	}

	/// Whether the node `id` is open.
	pub fn is_open<A: 'static>(self, ui: &Ui<A>, id: &str) -> bool {
		find(ui, self.root, id).is_some_and(|n| is_parent(ui, n) && !ui.has_class(n, "shut"))
	}

	/// Filters by label (case-insensitive substring; empty clears): matches
	/// stay with their ancestors, a matching parent keeps its subtree, and
	/// every parent shows open while filtering.
	pub fn set_filter<A: 'static>(self, ui: &mut Ui<A>, query: &str) {
		let query = query.trim().to_lowercase();
		ui.toggle_class(self.root, "filtering", !query.is_empty());
		filter(ui, self.root, &query);
	}

	/// Focuses the selected node (or the first visible one).
	pub fn focus<A: 'static>(self, ui: &mut Ui<A>) {
		let node = self
			.selected_node(ui)
			.or_else(|| visible(ui, self.root).first().copied());
		if let Some(node) = node {
			ui.focus(node);
		}
	}

	/// The selected `.tree-node`.
	fn selected_node<A: 'static>(self, ui: &Ui<A>) -> Option<NodeId> {
		nodes(ui, self.root)
			.into_iter()
			.find(|&n| ui.has_class(row(ui, n), "on"))
	}
}

impl<A: HasUi> Component<A> for Tree<A> {
	type Handle = TreeHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> TreeHandle {
		let root = ui.create(Tag::Div);
		ui.add_class(root, "tree");
		ui.set_attr(root, "role", "tree");
		if !self.label.is_empty() {
			ui.set_attr(root, "aria-label", self.label);
		}
		ui.append(parent, root);
		let handle = TreeHandle { root };
		ui.set_state(root, TreeNav::default());
		sync_children(ui, root, &self.items, 0);
		handle.select(ui, self.selected.as_deref());

		let on_select = self.on_select;
		let on_activate = self.on_activate;
		let on_toggle = self.on_toggle;
		{
			let (on_select, on_toggle) = (on_select.clone(), on_toggle.clone());
			ui.on(root, EventKind::Click, move |app: &mut A, ev| {
				let ui = app.ui();
				let Some(node) = node_of(ui, root, ev.target) else {
					return;
				};
				let changed = handle.selected_node(ui) != Some(node);
				select_node(ui, root, Some(node));
				ui.focus(node);
				let id = node_id(ui, node);
				let toggled = is_parent(ui, node).then(|| {
					let open = ui.has_class(node, "shut");
					set_open(ui, node, open);
					open
				});
				if let (Some(open), Some(f)) = (toggled, &on_toggle) {
					f(app, &id, open);
				}
				if changed && let Some(f) = &on_select {
					f(app, &id);
				}
			});
		}
		{
			let on_activate = on_activate.clone();
			ui.on(root, EventKind::DblClick, move |app: &mut A, ev| {
				let ui = app.ui();
				let Some(node) = node_of(ui, root, ev.target) else {
					return;
				};
				if is_parent(ui, node) {
					return;
				}
				let id = node_id(ui, node);
				if let Some(f) = &on_activate {
					f(app, &id);
				}
			});
		}
		ui.on(root, EventKind::KeyDown, move |app: &mut A, ev| {
			if ev.mods.primary || ev.mods.secondary || ev.mods.alt {
				return;
			}
			let Some(key) = ev.key else { return };
			let ui = app.ui();
			let Some(node) = node_of(ui, root, ev.target) else {
				return;
			};
			let shown = visible(ui, root);
			let at = shown.iter().position(|&n| n == node);
			let labels: Vec<String> = shown.iter().map(|&n| label(ui, n)).collect();
			let rows: Vec<_> = shown
				.iter()
				.enumerate()
				.map(|(i, &n)| TreeNavRow {
					depth:        ui
						.attr(n, "aria-level")
						.and_then(|v| v.text()?.parse::<usize>().ok())
						.unwrap_or(1),
					has_children: is_parent(ui, n),
					open:         !ui.has_class(n, "shut"),
					label:        &labels[i],
				})
				.collect();
			let keys: Vec<String> = shown.iter().map(|&n| node_id(ui, n)).collect();
			let driver = TreeDriver {
				root,
				scroller: parent,
				stride: ui.zoom_of(root).window(TREE_ROW),
				nodes: TreeNodes::Roving(&shown),
				keys: &keys,
				rows: &rows,
				mode: TreeSelectMode::Replace,
			};
			let page = driver.page(ui);
			let Some(nav) = ui.state_mut::<TreeNav>(root) else {
				return;
			};
			let action = nav.key(key, &rows, at, page, ev.time);
			if action == TreeNavAction::Ignored {
				return;
			}
			ev.prevent();
			ev.stop();
			let action = if action == TreeNavAction::Activate && is_parent(ui, node) {
				TreeNavAction::Fold(ui.has_class(node, "shut"))
			} else {
				action
			};
			let mut selection = Selection::new();
			selection.select_only(node_id(ui, node));
			let selected = handle.selected_node(ui);
			let action = driver.apply(ui, &mut selection, action);
			if let TreeNavAction::Fold(open) = action {
				set_open(ui, node, open);
				let id = node_id(ui, node);
				if let Some(f) = &on_toggle {
					f(app, &id, open);
				}
				return;
			}
			if action == TreeNavAction::Activate {
				let id = node_id(ui, node);
				if let Some(f) = &on_activate {
					f(app, &id);
				}
				return;
			}
			let TreeNavAction::Move(to) = action else {
				return;
			};
			let next = shown[to];
			select_node(ui, root, Some(next));
			let id = node_id(ui, next);
			if selected != Some(next)
				&& let Some(f) = &on_select
			{
				f(app, &id);
			}
		});
		handle
	}
}

/// A flush tree pane for `#panel`, the docked sidebar shape.
///
/// A borderless 40px filter header, the scrolling [`Tree`], and a foot slot
/// (branch summary, status). Pair it with `html.side-docked` on the root,
/// which drops the page sidebar (`--side` becomes the 8px gutter);
/// `html.side-collapsed` slides the pane out of the panel.
///
/// ```text
/// <nav class="tree-pane"><label class="tree-filter"><svg/><input/></label>
///   <div class="tree-body">tree</div><div class="tree-foot"></div></nav>
/// ```
pub struct TreePane<A: 'static> {
	/// Filter placeholder (and accessible name).
	placeholder: String,
	/// The tree.
	tree:        Tree<A>,
}

impl<A: 'static> Default for TreePane<A> {
	fn default() -> Self {
		Self {
			placeholder: stencil_i18n::tr!("field.filter").into_owned(),
			tree:        Tree::default(),
		}
	}
}

impl<A: 'static> TreePane<A> {
	/// Sets the filter placeholder (default `Filter`).
	#[must_use]
	pub fn placeholder(mut self, placeholder: impl Into<String>) -> Self {
		self.placeholder = placeholder.into();
		self
	}

	/// Sets the tree.
	#[must_use]
	pub fn tree(mut self, tree: Tree<A>) -> Self {
		self.tree = tree;
		self
	}
}

/// A mounted [`TreePane`]; its [`Handle::slot`] is the foot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TreePaneHandle {
	/// The `nav.tree-pane`.
	pub root:  NodeId,
	/// The filter `<input>`.
	pub input: NodeId,
	/// The scrolling `div.tree-body`.
	pub body:  NodeId,
	/// The `div.tree-foot` slot.
	pub foot:  NodeId,
	/// The tree.
	pub tree:  TreeHandle,
}

impl TreePaneHandle {
	/// Clears the filter field and the tree's filter.
	pub fn clear_filter<A: 'static>(self, ui: &mut Ui<A>) {
		ui.set_input_value(self.input, "");
		self.tree.set_filter(ui, "");
	}
}

impl Handle for TreePaneHandle {
	fn root(&self) -> NodeId {
		self.root
	}

	fn slot(&self) -> NodeId {
		self.foot
	}
}

impl<A: HasUi> Component<A> for TreePane<A> {
	type Handle = TreePaneHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> TreePaneHandle {
		let root = ui.create(Tag::Nav);
		ui.add_class(root, "tree-pane");
		let head = ui.create(Tag::Label);
		ui.add_class(head, "tree-filter");
		ui.append(root, head);
		super::decorative_glyph(ui, |g| g.filter, head);
		let input = ui.create(Tag::Input);
		ui.set_attr(input, "placeholder", self.placeholder.clone());
		ui.set_attr(input, "aria-label", self.placeholder);
		ui.set_attr(input, "autocomplete", "off");
		ui.set_attr(input, "spellcheck", "false");
		ui.append(head, input);
		let body = ui.create(Tag::Div);
		ui.add_class(body, "tree-body");
		ui.append(root, body);
		let foot = ui.create(Tag::Div);
		ui.add_class(foot, "tree-foot");
		ui.append(root, foot);
		ui.append(parent, root);
		let tree = Component::mount(self.tree, ui, body);
		let handle = TreePaneHandle { root, input, body, foot, tree };
		ui.on(input, EventKind::Input, move |app: &mut A, ev| {
			let ui = app.ui();
			let query = ui.input_value(ev.target).to_owned();
			tree.set_filter(ui, &query);
		});
		ui.on(input, EventKind::KeyDown, move |app: &mut A, ev| match ev.key {
			Some(Key::Escape) => {
				handle.clear_filter(app.ui());
				ev.prevent();
				ev.stop();
			},
			Some(Key::Down) => {
				tree.focus(app.ui());
				ev.prevent();
				ev.stop();
			},
			_ => {},
		});
		handle
	}
}

/// One visible row of a flattened tree (see [`flatten`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlatRow<'a> {
	/// The item.
	pub item:  &'a TreeItem,
	/// Its depth (0 at the top level).
	pub depth: usize,
	/// Whether it shows open.
	pub open:  bool,
}

impl FlatRow<'_> {
	/// Fills a flat `.tree-row` element (`div`, a virtual container's item
	/// [`TREE_ROW`] px tall) with this row: content, `--d` and `.shut`. `--d`
	/// also sizes the row's indent
	/// guides (`tree.css`: one 1px line per ancestor level). Selection (`.on`)
	/// stays the caller's.
	pub fn sync<A: 'static>(&self, ui: &mut Ui<A>, row: NodeId) {
		ui.add_class(row, "tree-row");
		ui.style(row).var("--d", self.depth);
		fill_row(ui, row, self.item);
		let shut = self.item.disclosure() && !self.open;
		ui.toggle_class(row, "shut", shut);
	}
}

/// The rows a tree shows, in order: every item whose ancestors are all open.
///
/// `open` decides per parent (e.g. `|item| item.open`, or a lookup in the
/// app's open set). Virtualized trees fill their pool from this.
pub fn flatten<'a>(items: &'a [TreeItem], open: &dyn Fn(&TreeItem) -> bool) -> Vec<FlatRow<'a>> {
	let mut rows = Vec::new();
	let mut stack: Vec<(&[TreeItem], usize)> = vec![(items, 0)];
	while let Some((level, depth)) = stack.pop() {
		let Some((item, rest)) = level.split_first() else {
			continue;
		};
		stack.push((rest, depth));
		let is_open = !item.children.is_empty() && open(item);
		rows.push(FlatRow { item, depth, open: is_open });
		if is_open {
			stack.push((&item.children, depth + 1));
		}
	}
	rows
}

/// Reconciles the `.tree-node` children of `container` with `items`.
fn sync_children<A: 'static>(ui: &mut Ui<A>, container: NodeId, items: &[TreeItem], depth: usize) {
	let mut old: Vec<(String, NodeId)> = child_nodes(ui, container)
		.map(|n| (node_id(ui, n), n))
		.collect();
	for (i, item) in items.iter().enumerate() {
		let node = match old.iter().position(|(id, _)| *id == item.id) {
			Some(at) => old.swap_remove(at).1,
			None => create_node(ui, item, depth),
		};
		let before = child_nodes(ui, container).nth(i);
		if before != Some(node) {
			ui.insert_before(container, node, before);
		}
		sync_node(ui, node, item, depth);
	}
	for (_, node) in old {
		ui.remove(node);
	}
}

/// A new, empty `.tree-node` for `item` (its row and children come from
/// [`sync_node`]).
fn create_node<A: 'static>(ui: &mut Ui<A>, item: &TreeItem, depth: usize) -> NodeId {
	let node = ui.create(Tag::Div);
	ui.add_class(node, "tree-node");
	ui.set_attr(node, "role", "treeitem");
	ui.set_attr(node, "data-id", item.id.clone());
	ui.set_attr(node, "aria-level", (depth + 1).to_string());
	ui.set_attr(node, "aria-selected", "false");
	ui.set_attr(node, "tabindex", "-1");
	ui.style(node).var("--d", depth);
	let row = ui.create(Tag::Div);
	ui.add_class(row, "tree-row");
	ui.append(node, row);
	ui.toggle_class(node, "shut", !item.open);
	node
}

/// Brings an existing `node` up to date with `item`: row content, name,
/// spacing, children, and the open classes.
fn sync_node<A: 'static>(ui: &mut Ui<A>, node: NodeId, item: &TreeItem, depth: usize) {
	let row = row(ui, node);
	fill_row(ui, row, item);
	if ui
		.attr(node, "aria-label")
		.and_then(|v| v.text())
		.as_deref()
		!= Some(item.label.as_str())
	{
		ui.set_attr(node, "aria-label", item.label.clone());
	}
	ui.toggle_class(node, "gap", item.spaced);
	let kids = ui.children(node).get(1).copied();
	match (kids, item.children.is_empty()) {
		(Some(kids), true) => ui.remove(kids),
		(None, false) => {
			let kids = ui.create(Tag::Div);
			ui.add_class(kids, "tree-kids");
			ui.set_attr(kids, "role", "group");
			let inner = ui.create(Tag::Div);
			ui.append(kids, inner);
			ui.append(node, kids);
			sync_children(ui, inner, &item.children, depth + 1);
		},
		(Some(kids), false) => {
			let inner = ui.children(kids)[0];
			sync_children(ui, inner, &item.children, depth + 1);
		},
		(None, true) => {},
	}
	let open = !ui.has_class(node, "shut");
	set_open(ui, node, open);
}

/// Rebuilds `row`'s content and static classes from `item` when what it
/// paints changed (`data-sig`).
fn fill_row<A: 'static>(ui: &mut Ui<A>, row: NodeId, item: &TreeItem) {
	let sig = item.signature().to_string();
	if ui.attr(row, "data-sig").and_then(|v| v.text()).as_deref() == Some(sig.as_str()) {
		return;
	}
	ui.set_attr(row, "data-sig", sig);
	ui.clear_children(row);
	if item.disclosure() {
		let chev = super::decorative_glyph(ui, |g| g.chev, row);
		ui.add_class(chev, "tw");
	} else {
		let spacer = ui.create(Tag::Span);
		ui.add_class(spacer, "tw");
		ui.append(row, spacer);
	}
	if let Some(icon) = item.icon {
		super::decorative_icon(ui, icon, row);
	}
	let lbl = ui.create(Tag::Span);
	ui.add_class(lbl, "lbl");
	ui.append_text(lbl, &item.label);
	ui.append(row, lbl);
	for (text, class) in [(&item.meta, "meta"), (&item.badge, "badge rv-count")] {
		if !text.is_empty() {
			let span = ui.create(Tag::Span);
			for c in class.split(' ') {
				ui.add_class(span, c);
			}
			ui.append_text(span, text);
			ui.append(row, span);
		}
	}
	ui.toggle_class(row, "sec", item.section);
	ui.toggle_class(row, "dim", item.section && item.children.is_empty());
	ui.toggle_class(row, "cur", item.current);
}

/// Opens or closes `node`: `.shut` on the node records the intent (and folds
/// its children), `.shut` on the row turns the chevron, `aria-expanded` for
/// parents. An empty section's chevron shows shut but keeps the intent, so it
/// opens once children arrive.
fn set_open<A: 'static>(ui: &mut Ui<A>, node: NodeId, open: bool) {
	let parent = is_parent(ui, node);
	let row = row(ui, node);
	ui.toggle_class(node, "shut", !open);
	let shut = if parent {
		!open
	} else {
		ui.has_class(row, "sec")
	};
	ui.toggle_class(row, "shut", shut);
	if parent {
		ui.set_attr(node, "aria-expanded", if open { "true" } else { "false" });
	} else {
		ui.remove_attr(node, "aria-expanded");
	}
}

/// Moves the selection to `node` (`None` clears): `.on` on its row,
/// `aria-selected`, and the roving `tabindex`.
fn select_node<A: 'static>(ui: &mut Ui<A>, root: NodeId, node: Option<NodeId>) {
	for n in nodes(ui, root) {
		let on = Some(n) == node;
		let r = row(ui, n);
		if ui.has_class(r, "on") != on {
			ui.toggle_class(r, "on", on);
			ui.set_attr(n, "aria-selected", if on { "true" } else { "false" });
		}
	}
	roving(ui, root, node);
}

/// Makes `node` (or, without one, the first node) the tree's single
/// `tabindex="0"` stop.
fn roving<A: 'static>(ui: &mut Ui<A>, root: NodeId, node: Option<NodeId>) {
	let all = nodes(ui, root);
	let stop = node.or_else(|| all.first().copied());
	for n in all {
		let index = if Some(n) == stop { "0" } else { "-1" };
		if ui.attr(n, "tabindex").and_then(|v| v.text()).as_deref() != Some(index) {
			ui.set_attr(n, "tabindex", index);
		}
	}
}

/// Hides nodes not matching `query` under `container`; returns whether any
/// stayed visible.
#[expect(clippy::needless_collect, reason = "the loop mutates the nodes it walks")]
fn filter<A: 'static>(ui: &mut Ui<A>, container: NodeId, query: &str) -> bool {
	let mut any = false;
	for node in child_nodes(ui, container).collect::<Vec<_>>() {
		let hit = query.is_empty() || label(ui, node).to_lowercase().contains(query);
		let kids = ui
			.children(node)
			.get(1)
			.map(|&k| ui.children(k)[0])
			.is_some_and(|inner| filter(ui, inner, if hit { "" } else { query }));
		let show = hit || kids;
		ui.toggle_class(node, "hide", !show);
		any |= show;
	}
	any
}

/// Every `.tree-node` under `container`, in document order.
fn nodes<A: 'static>(ui: &Ui<A>, container: NodeId) -> Vec<NodeId> {
	let mut out = Vec::new();
	walk(ui, container, &mut out, &|_, _| true);
	out
}

/// The nodes a user sees under `root`, in order: not filtered out, and every
/// ancestor open (or the tree filtering).
fn visible<A: 'static>(ui: &Ui<A>, root: NodeId) -> Vec<NodeId> {
	let filtering = ui.has_class(root, "filtering");
	let mut out = Vec::new();
	walk(ui, root, &mut out, &|ui, n| {
		!ui.has_class(n, "hide") && (filtering || !ui.has_class(n, "shut"))
	});
	out.retain(|&n| !ui.has_class(n, "hide"));
	out
}

/// Depth-first walk of the nodes under `container`, descending into a node's
/// children when `descend` says so.
fn walk<A: 'static>(
	ui: &Ui<A>,
	container: NodeId,
	out: &mut Vec<NodeId>,
	descend: &dyn Fn(&Ui<A>, NodeId) -> bool,
) {
	for node in child_nodes(ui, container) {
		out.push(node);
		if !descend(ui, node) {
			continue;
		}
		if let Some(&kids) = ui.children(node).get(1) {
			walk(ui, ui.children(kids)[0], out, descend);
		}
	}
}

/// The `.tree-node` with `data-id == id` under `container`.
fn find<A: 'static>(ui: &Ui<A>, container: NodeId, id: &str) -> Option<NodeId> {
	nodes(ui, container)
		.into_iter()
		.find(|&n| ui.attr(n, "data-id").and_then(|v| v.text()).as_deref() == Some(id))
}

/// The `.tree-node` children of `container` (skipping generated boxes such as
/// the guide's `::before`).
fn child_nodes<A: 'static>(ui: &Ui<A>, container: NodeId) -> impl Iterator<Item = NodeId> + '_ {
	ui.children(container)
		.iter()
		.copied()
		.filter(|&n| ui.has_class(n, "tree-node"))
}

/// The `.tree-node` containing `target`, below `root`.
fn node_of<A: 'static>(ui: &Ui<A>, root: NodeId, target: NodeId) -> Option<NodeId> {
	std::iter::successors(Some(target), |&n| ui.parent(n))
		.take_while(|&n| n != root)
		.find(|&n| ui.has_class(n, "tree-node"))
}

/// The node's `.tree-row`.
fn row<A: 'static>(ui: &Ui<A>, node: NodeId) -> NodeId {
	ui.children(node)[0]
}

/// Whether the node has children.
fn is_parent<A: 'static>(ui: &Ui<A>, node: NodeId) -> bool {
	ui.children(node).len() > 1
}

/// The node's `data-id`.
fn node_id<A: 'static>(ui: &Ui<A>, node: NodeId) -> String {
	ui.attr(node, "data-id")
		.and_then(|v| v.text())
		.map_or_default(|v| v.into_owned())
}

/// The node's label (`aria-label`).
fn label<A: 'static>(ui: &Ui<A>, node: NodeId) -> String {
	ui.attr(node, "aria-label")
		.and_then(|v| v.text())
		.map_or_default(|v| v.into_owned())
}

#[cfg(test)]
mod tests {
	use stencil_ui::{Component, HasUi, InputEvent, Key, Modifiers, Ui};

	use super::{Tree, TreeHandle, TreeItem, TreeNav, TreeNavAction, TreeNavRow, flatten};

	#[test]
	fn navigation_respects_depth_and_fold_boundaries() {
		let rows = [
			TreeNavRow {
				depth:        0,
				has_children: true,
				open:         true,
				label:        "root",
			},
			TreeNavRow {
				depth:        1,
				has_children: false,
				open:         false,
				label:        "child",
			},
			TreeNavRow {
				depth:        0,
				has_children: false,
				open:         false,
				label:        "other",
			},
		];
		let mut nav = TreeNav::default();
		assert_eq!(nav.key(Key::Left, &rows, Some(1), 2, 0.0), TreeNavAction::Move(0));
		assert_eq!(nav.key(Key::Left, &rows, Some(0), 2, 0.0), TreeNavAction::Fold(false));
		assert_eq!(nav.key(Key::Right, &rows, Some(0), 2, 0.0), TreeNavAction::Move(1));
		assert_eq!(nav.key(Key::PageDown, &rows, Some(1), 2, 0.0), TreeNavAction::Move(2));
	}

	/// Minimal app hosting a tree and logging its callbacks.
	struct App {
		/// The UI under test.
		ui:  Ui<Self>,
		/// `select:<id>`, `open:<id>`, `shut:<id>`, `activate:<id>` in order.
		log: Vec<String>,
	}

	impl HasUi for App {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	/// History · Branches (feature ▸ x, main) · empty Remotes.
	fn items() -> Vec<TreeItem> {
		vec![
			TreeItem::new("history", "History"),
			TreeItem::section("branches", "Branches").children(vec![
				TreeItem::new("feature", "feature").children(vec![TreeItem::new("feature/x", "x")]),
				TreeItem::new("main", "main"),
			]),
			TreeItem::section("remotes", "Remotes"),
		]
	}

	/// Mounts `items` with every callback logging, styled by `tree.css` (whose
	/// guide `::before` boxes sit among the nodes).
	fn mount(items: Vec<TreeItem>) -> (App, TreeHandle) {
		let mut app = App { ui: Ui::new(), log: Vec::new() };
		let errors = app
			.ui
			.add_sheet("tree.css", include_str!("../../styles/tree.css"));
		assert!(errors.is_empty(), "{errors:?}");
		app.ui.set_viewport(240.0, 400.0, 1.0);
		let body = app.ui.body();
		let tree = Tree::default()
			.items(items)
			.on_select(|app: &mut App, id| app.log.push(format!("select:{id}")))
			.on_activate(|app: &mut App, id| app.log.push(format!("activate:{id}")))
			.on_toggle(|app: &mut App, id, open| {
				app.log
					.push(format!("{}:{id}", if open { "open" } else { "shut" }));
			});
		let handle = Component::mount(tree, &mut app.ui, body);
		app.ui.update(0.0);
		(app, handle)
	}

	/// Presses `key` on the focused node.
	fn press(app: &mut App, key: Key) {
		let event = InputEvent::KeyDown {
			key,
			mods: Modifiers::default(),
			repeat: false,
			physical: Default::default(),
		};
		Ui::handle_input(app, event);
	}

	#[test]
	fn keys_walk_visible_rows_and_fold() {
		let (mut app, tree) = mount(items());
		tree.select(&mut app.ui, Some("history"));
		tree.focus(&mut app.ui);
		for key in [
			Key::Down,  // branches
			Key::Down,  // feature (closed: x is skipped)
			Key::Down,  // main
			Key::Up,    // feature
			Key::Right, // opens feature
			Key::Right, // x
			Key::Left,  // back to feature
			Key::Left,  // closes feature
			Key::End,   // remotes
			Key::Down,  // nothing below
			Key::Up,    // main
			Key::Enter, // activates the leaf
		] {
			press(&mut app, key);
		}
		assert_eq!(app.log, [
			"select:branches",
			"select:feature",
			"select:main",
			"select:feature",
			"open:feature",
			"select:feature/x",
			"select:feature",
			"shut:feature",
			"select:remotes",
			"select:main",
			"activate:main",
		]);
		assert_eq!(tree.selected(&app.ui).as_deref(), Some("main"));
	}

	#[test]
	fn set_items_keeps_toggles_and_selection() {
		let (mut app, tree) = mount(items());
		tree.set_open(&mut app.ui, "branches", false);
		tree.select(&mut app.ui, Some("main"));
		let mut next = items();
		next[1].children[1].label = "main*".to_owned();
		next[1].children.push(TreeItem::new("dev", "dev"));
		tree.set_items(&mut app.ui, &next);
		assert!(!tree.is_open(&app.ui, "branches"), "the user's fold survives");
		assert_eq!(tree.selected(&app.ui).as_deref(), Some("main"));
		let main = super::find(&app.ui, tree.root, "main").expect("main");
		assert_eq!(app.ui.text_content(super::row(&app.ui, main)), "main*");

		next[1].children.remove(1);
		tree.set_items(&mut app.ui, &next);
		assert_eq!(tree.selected(&app.ui), None);
		assert!(super::find(&app.ui, tree.root, "dev").is_some());
		let first = app.ui.children(tree.root)[0];
		assert_eq!(
			app.ui
				.attr(first, "tabindex")
				.and_then(|v| v.text())
				.as_deref(),
			Some("0")
		);
	}

	#[test]
	fn empty_section_opens_when_children_arrive() {
		let (mut app, tree) = mount(items());
		assert!(!tree.is_open(&app.ui, "remotes"));
		let mut next = items();
		next[2].children.push(TreeItem::new("origin", "origin"));
		tree.set_items(&mut app.ui, &next);
		assert!(tree.is_open(&app.ui, "remotes"));
		let remotes = super::find(&app.ui, tree.root, "remotes").expect("remotes");
		assert!(!app.ui.has_class(super::row(&app.ui, remotes), "shut"));
		assert!(!app.ui.has_class(super::row(&app.ui, remotes), "dim"));
	}

	#[test]
	fn filter_keeps_matches_with_their_ancestors() {
		let (mut app, tree) = mount(items());
		let hidden = |ui: &Ui<App>| {
			super::nodes(ui, tree.root)
				.into_iter()
				.filter(|&n| ui.has_class(n, "hide"))
				.map(|n| super::node_id(ui, n))
				.collect::<Vec<_>>()
		};
		tree.set_filter(&mut app.ui, "X");
		assert_eq!(hidden(&app.ui), ["history", "main", "remotes"]);
		assert_eq!(
			super::visible(&app.ui, tree.root)
				.into_iter()
				.map(|n| super::node_id(&app.ui, n))
				.collect::<Vec<_>>(),
			["branches", "feature", "feature/x"],
			"closed parents show open while filtering"
		);
		tree.set_filter(&mut app.ui, "");
		assert!(hidden(&app.ui).is_empty());
	}

	#[test]
	fn flatten_skips_closed_subtrees() {
		let items = items();
		let rows = flatten(&items, &|item| item.open);
		let ids: Vec<_> = rows.iter().map(|r| (r.item.id.as_str(), r.depth)).collect();
		assert_eq!(ids, [
			("history", 0),
			("branches", 0),
			("feature", 1),
			("main", 1),
			("remotes", 0)
		]);
	}
}
