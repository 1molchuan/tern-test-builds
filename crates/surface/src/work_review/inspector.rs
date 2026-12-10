//! The review's file inspector. Paths are labels from the frozen transcript;
//! directory disclosure and reviewed marks live only for this review.

use stencil_i18n::tr;
use stencil_tern_icons::Icon;
use stencil_ui::{HasUi, Key, NodeId, ScrollBlock, Ui, css::Property, ui};

use crate::{
	kinds::code,
	view::Cx,
	work_changes::{Branch, Changes},
};

/// Stable preorder index. The child range and name are slices of the source,
/// not a second copy of its paths. `end` skips a whole folded subtree.
struct Row {
	branch: Branch,
	offset: usize,
	parent: Option<usize>,
	depth:  usize,
	end:    usize,
	closed: bool,
}

struct Tree {
	rows:    Vec<Row>,
	leaves:  Vec<usize>, // file index -> row; also the full-path list in path order
	visible: Vec<usize>,
}

impl Tree {
	fn new(changes: &Changes) -> Self {
		let mut model = Self {
			rows:    Vec::with_capacity(changes.files.len()),
			leaves:  vec![0; changes.files.len()],
			visible: Vec::new(),
		};
		let mut pending = Vec::new();
		let mut folders = Vec::new();
		let mut group = Some((0..changes.files.len(), 0, None, 0));
		loop {
			if let Some((files, offset, parent, depth)) = group.take() {
				// Folder siblings precede loose files, both in path order. Put
				// them on a stack rather than recursing on captured path depth.
				let start = pending.len();
				for branch in changes.branches(files, offset) {
					let folder = branch.slash.is_some();
					let row = Row { branch, offset, parent, depth, end: 0, closed: false };
					if folder {
						folders.push(row);
					} else {
						pending.push(row);
					}
				}
				pending[start..].reverse();
				pending.extend(folders.drain(..).rev());
			}
			let Some(mut row) = pending.pop() else { break };
			let id = model.rows.len();
			row.end = id + 1;
			if let Some(slash) = row.branch.slash {
				group = Some((row.branch.files.clone(), slash + 1, Some(id), row.depth + 1));
			} else {
				model.leaves[row.branch.files.start] = id;
			}
			model.rows.push(row);
		}
		for id in (0..model.rows.len()).rev() {
			if let Some(parent) = model.rows[id].parent {
				model.rows[parent].end = model.rows[parent].end.max(model.rows[id].end);
			}
		}
		model.visible.extend(0..model.rows.len());
		model
	}

	fn flatten(&mut self) {
		self.visible.clear();
		let mut id = 0;
		while let Some(row) = self.rows.get(id) {
			self.visible.push(id);
			id = if row.closed { row.end } else { id + 1 };
		}
	}

	fn unfold_to(&mut self, id: usize) -> bool {
		let mut next = self.rows[id].parent;
		let mut changed = false;
		while let Some(parent) = next {
			let row = &mut self.rows[parent];
			changed |= std::mem::take(&mut row.closed);
			next = row.parent;
		}
		changed
	}
}

pub(super) struct Inspector {
	pub(super) list: NodeId,
	items:           NodeId,
	modes:           [NodeId; 2],
	progress:        NodeId,
	progress_label:  NodeId,
	model:           Tree,
	tree:            bool,
	phone:           bool,
	cursor:          Option<usize>, // stable row id; a folder needn't replace the open file
	selected:        Option<usize>, // file index
	reviewed:        Vec<bool>,
	read:            usize,
}

impl Inspector {
	pub(super) fn new<A: HasUi>(cx: &mut Cx<'_, A>, side: NodeId, changes: &Changes) -> Self {
		let (added, removed) = changes
			.files
			.iter()
			.fold((0u128, 0u128), |(a, d), f| (a + u128::from(f.added), d + u128::from(f.removed)));
		let files = tr!("forms_phone.files");
		let n = changes.files.len();
		let r = ui!(cx.ui, side =>
			<div class="ki gr sf-wr-inspector">
				<div class="gr-srcs"><div class="sf-wr-source">
					<span class="gr-src-ic"><i:diff/></span>
					<span class="gr-src-l">{tr!("work_inspector.source")}</span>
				</div></div>
				<div class="ki-head">
					<span class="gr-files">{files.clone()}<span class="gr-n sf-wr-count">{n.to_string()}</span></span>
					<div class="ki-seg compact" role="group" aria-label={tr!("work_inspector.layout")}>
						<button ref=path class="sf-wr-path-mode" aria-pressed="false" aria-label={tr!("work_inspector.paths")} title={tr!("work_inspector.paths")}><i:list/></button>
						<button ref=tree class="sf-wr-tree-mode on" aria-pressed="true" aria-label={tr!("work_inspector.tree")} title={tr!("work_inspector.tree")}><i:tree/></button>
					</div>
				</div>
				<div class="gr-sum">
					<div ref=progress class="gr-read"><i:check/><span ref=label>{tr!("work_inspector.progress", value = 0usize, value2 = n)}</span></div>
					<span class="ki-stat"><span class="a">{format!("+{added}")}</span><span class="d">{format!("−{removed}")}</span></span>
				</div>
				<div ref=list class="ki-list sf-wr-list" role="tree" tabindex="0" aria-label={files}>
					<div ref=items class="sf-wr-rows" role="presentation"/>
				</div>
			</div>
		);
		cx.st.track_items(r.items);
		let this = Self {
			list:           r.list,
			items:          r.items,
			modes:          [r.path, r.tree],
			progress:       r.progress,
			progress_label: r.label,
			model:          Tree::new(changes),
			tree:           true,
			phone:          cx.env.phone,
			cursor:         None,
			selected:       None,
			reviewed:       vec![false; n],
			read:           0,
		};
		this.size(cx.ui);
		this
	}

	fn order(&self) -> &[usize] {
		if self.tree {
			&self.model.visible
		} else {
			&self.model.leaves
		}
	}

	fn index(&self, id: usize) -> Option<usize> {
		if self.tree {
			self.model.visible.binary_search(&id).ok()
		} else {
			let branch = &self.model.rows[id].branch;
			branch.slash.is_none().then_some(branch.files.start)
		}
	}

	fn size<A: 'static>(&self, ui: &mut Ui<A>) {
		ui.set_uniform_items_css(
			self.items,
			self.order().len(),
			if self.phone { 48.0 } else { 24.0 },
		);
	}

	fn reset_window<A: 'static>(&mut self, ui: &mut Ui<A>, changes: &Changes) {
		ui.set_mounted_items(self.items, 0, &[]);
		ui.clear_children(self.items);
		self.fit(ui, changes, self.phone);
	}

	fn id_attr(&self, id: usize) -> String {
		format!("work-row-{:?}-{id}", self.items)
	}

	fn row_state<A: 'static>(&self, ui: &mut Ui<A>, row: NodeId, id: usize) {
		let branch = &self.model.rows[id].branch;
		let selected = branch.slash.is_none() && self.selected == Some(branch.files.start);
		ui.toggle_class(row, "focus", self.cursor == Some(id));
		ui.toggle_class(row, "on", selected);
		ui.set_attr(row, "aria-selected", if selected { "true" } else { "false" });
	}

	fn sync_row<A: 'static>(&self, ui: &mut Ui<A>, id: Option<usize>) {
		if let Some(id) = id
			&& let Some(i) = self.index(id)
			&& let Some(row) = ui.item_element(self.items, i)
		{
			self.row_state(ui, row, id);
		}
	}

	fn active_descendant<A: 'static>(&self, ui: &mut Ui<A>) {
		if let Some(id) = self.cursor
			&& let Some(i) = self.index(id)
			&& ui.item_element(self.items, i).is_some()
		{
			ui.set_attr(self.list, "aria-activedescendant", self.id_attr(id));
		} else {
			ui.remove_attr(self.list, "aria-activedescendant");
		}
	}

	fn set_cursor<A: 'static>(&mut self, ui: &mut Ui<A>, id: usize) {
		let old = self.cursor.replace(id);
		if old != self.cursor {
			self.sync_row(ui, old);
		}
		self.sync_row(ui, self.cursor);
		self.active_descendant(ui);
		if let Some(i) = self.index(id) {
			ui.reveal_item_within(self.items, i, self.list, ScrollBlock::Nearest);
		}
	}

	pub(super) fn select<A: 'static>(&mut self, ui: &mut Ui<A>, changes: &Changes, file: usize) {
		let id = self.model.leaves[file];
		let old = self.selected.replace(file);
		if self.tree && self.model.unfold_to(id) {
			self.model.flatten();
			self.reset_window(ui, changes);
		} else if old != self.selected {
			self.sync_row(ui, old.map(|f| self.model.leaves[f]));
		}
		self.set_cursor(ui, id);
	}

	fn mount<A: 'static>(&self, ui: &mut Ui<A>, changes: &Changes, i: usize) -> NodeId {
		let id = self.order()[i];
		let at = &self.model.rows[id];
		let branch = &at.branch;
		let f = &changes.files[branch.files.start];
		let row = if let Some(slash) = branch.slash {
			let name = if slash == at.offset {
				"/"
			} else {
				&f.path[at.offset..slash]
			};
			ui!(ui, self.items =>
				<div class="ki-row ki-folder sf-wr-folder" class:closed={at.closed}
					title={f.path[..=slash].to_owned()} aria-expanded={if at.closed { "false" } else { "true" }}>
					<i:chev class="fchev"/><i:folder class="fic"/>
					<span class="ki-name">{name}</span><span class="ki-count">{branch.files.len().to_string()}</span>
				</div>
			).root
		} else {
			let read = self.reviewed[branch.files.start];
			ui!(ui, self.items =>
				<div class="ki-row ki-file sf-wr-file" class:read={read} title={f.path.clone()}
					aria-label={tr!("work_review.file_stat", path = &f.path, added = f.added, removed = f.removed)}>
					if let Some((class, mark)) = f.change.map(|c| c.badge()) {
						<span class="ki-st" class={class}>{mark}</span>
					} else { <i:file class="sf-wr-file-icon"/> }
					<span class="ki-path">
						if !self.tree && at.offset > 0 { <span class="ki-dir">{&f.path[..at.offset]}</span> }
						<span class="ki-name">{&f.path[at.offset..]}</span>
					</span>
					<span class="ki-stat"><span class="a">{format!("+{}", f.added)}</span><span class="d">{format!("−{}", f.removed)}</span></span>
					<button class="gr-rv" class:on={read} tabindex="-1"
						aria-pressed={if read { "true" } else { "false" }}
						aria-label={tr!("work_inspector.reviewed")} title={tr!("work_inspector.reviewed_v")}><i:check/></button>
				</div>
			).root
		};
		ui.set_attr(row, "id", self.id_attr(id));
		ui.set_attr(row, "role", if self.tree { "treeitem" } else { "option" });
		if self.tree {
			ui.set_attr(row, "aria-level", (at.depth + 1).to_string());
			ui.style(row)
				.set(Property::PaddingLeft, 10.0 + 14.0 * at.depth.min(12) as f32);
		}
		self.row_state(ui, row, id);
		row
	}

	pub(super) fn fit<A: 'static>(&mut self, ui: &mut Ui<A>, changes: &Changes, phone: bool) {
		self.phone = phone;
		self.size(ui);
		let wanted = ui.wanted_items(self.items);
		let old = ui.mounted_items(self.items);
		if old == wanted {
			return;
		}
		let next: Vec<_> = wanted
			.clone()
			.map(|i| {
				ui.item_element(self.items, i)
					.unwrap_or_else(|| self.mount(ui, changes, i))
			})
			.collect();
		for i in old.filter(|i| !wanted.contains(i)) {
			if let Some(row) = ui.item_element(self.items, i) {
				ui.remove(row);
			}
		}
		code::place(ui, self.items, &next);
		ui.set_mounted_items(self.items, wanted.start, &next);
		self.active_descendant(ui);
	}

	fn toggle_reviewed<A: 'static>(&mut self, ui: &mut Ui<A>, id: usize) {
		let at = &self.model.rows[id].branch;
		if at.slash.is_some() {
			return;
		}
		let file = at.files.start;
		let on = !self.reviewed[file];
		self.reviewed[file] = on;
		if on {
			self.read += 1;
		} else {
			self.read -= 1;
		}
		let total = self.reviewed.len();
		ui.set_text(
			self.progress_label,
			&tr!("work_inspector.progress", value = self.read, value2 = total),
		);
		ui.toggle_class(self.progress, "all", self.read == total);
		if let Some(i) = self.index(id)
			&& let Some(row) = ui.item_element(self.items, i)
		{
			ui.toggle_class(row, "read", on);
			if let Some(button) = ui
				.children(row)
				.iter()
				.copied()
				.find(|&el| ui.has_class(el, "gr-rv"))
			{
				ui.toggle_class(button, "on", on);
				ui.set_attr(button, "aria-pressed", if on { "true" } else { "false" });
			}
		}
	}

	fn toggle_folder<A: 'static>(&mut self, ui: &mut Ui<A>, changes: &Changes, id: usize) {
		self.model.rows[id].closed = !self.model.rows[id].closed;
		self.model.flatten();
		self.cursor = Some(id);
		self.reset_window(ui, changes);
		self.set_cursor(ui, id);
	}

	fn mode<A: 'static>(&mut self, ui: &mut Ui<A>, changes: &Changes, tree: bool) {
		if self.tree == tree {
			return;
		}
		self.tree = tree;
		for (i, &button) in self.modes.iter().enumerate() {
			let on = (i == 1) == tree;
			ui.toggle_class(button, "on", on);
			ui.set_attr(button, "aria-pressed", if on { "true" } else { "false" });
		}
		ui.set_attr(self.list, "role", if tree { "tree" } else { "listbox" });
		self.cursor = self.selected.map(|f| self.model.leaves[f]);
		if tree && self.cursor.is_some_and(|id| self.model.unfold_to(id)) {
			self.model.flatten();
		}
		self.reset_window(ui, changes);
		if let Some(id) = self.cursor {
			self.set_cursor(ui, id);
		}
	}

	pub(super) fn click<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		changes: &Changes,
		target: NodeId,
	) -> Option<usize> {
		let mode = ui
			.inclusive_ancestors(target)
			.find_map(|el| self.modes.iter().position(|&mode| mode == el));
		if let Some(mode) = mode {
			self.mode(ui, changes, mode == 1);
			return None;
		}
		let i = ui.item_index(self.items, target)?;
		let id = self.order()[i];
		ui.focus(self.list);
		if self.model.rows[id].branch.slash.is_some() {
			self.toggle_folder(ui, changes, id);
		} else if ui
			.inclusive_ancestors(target)
			.any(|el| ui.has_class(el, "gr-rv"))
		{
			self.toggle_reviewed(ui, id);
		} else {
			let file = self.model.rows[id].branch.files.start;
			if self.selected != Some(file) {
				return Some(file);
			}
			self.set_cursor(ui, id);
		}
		None
	}

	pub(super) fn enter_file(&self) -> bool {
		self
			.cursor
			.is_some_and(|id| self.model.rows[id].branch.slash.is_none())
	}

	pub(super) fn key<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		changes: &Changes,
		key: &Key,
	) -> Option<usize> {
		let id = self.cursor?;
		let i = self.index(id)?;
		let order = self.order();
		let last = order.len() - 1;
		let row = &self.model.rows[id];
		let folder = row.branch.slash.is_some();
		let page = || ui.visible_items(self.items).len().saturating_sub(1).max(1);
		let next = match *key {
			Key::Up => order[i.saturating_sub(1)],
			Key::Down => order[(i + 1).min(last)],
			Key::Home => order[0],
			Key::End => order[last],
			Key::PageUp => order[i.saturating_sub(page())],
			Key::PageDown => order[i.saturating_add(page()).min(last)],
			Key::Left if folder && !row.closed => {
				self.toggle_folder(ui, changes, id);
				return None;
			},
			Key::Left if self.tree => row.parent?,
			Key::Right if folder && row.closed => {
				self.toggle_folder(ui, changes, id);
				return None;
			},
			Key::Right if folder => order[i + 1],
			Key::Enter | Key::Space if folder => {
				self.toggle_folder(ui, changes, id);
				return None;
			},
			Key::Char('v' | 'V') | Key::Space if !folder => {
				self.toggle_reviewed(ui, id);
				return None;
			},
			_ => return None,
		};
		let branch = &self.model.rows[next].branch;
		if branch.slash.is_none() && self.selected != Some(branch.files.start) {
			return Some(branch.files.start);
		}
		// Moving onto a folder (or back to the open file) only moves list focus.
		self.set_cursor(ui, next);
		None
	}
}
