//! Left half of a recorded review. The only source supplied to the renderer is
//! the selected file's captured lines; even the syntax grammar is picked by
//! name.

use stencil_i18n::tr;
use stencil_tern_icons::Icon;
use stencil_ui::{HasUi, Key, NodeId, Tag, Ui};

use super::{control, el};
use crate::{
	kinds::{chips, diff::RecordedDiff},
	view::Cx,
	work_changes::ChangedFile,
};

pub(super) struct PatchPane {
	pub(super) viewport: NodeId,
	head:                NodeId,
	path:                NodeId,
	dir:                 NodeId,
	name:                NodeId,
	stat:                [NodeId; 2],
	layout:              [NodeId; 2],
	nav:                 [NodeId; 2],
	position:            NodeId,
	cols:                NodeId,
	summary:             NodeId,
	counts:              [NodeId; 2],
	root:                NodeId,
	diff:                NodeId,
	empty:               NodeId,
	patch:               RecordedDiff,
	split:               bool,
	scroll_y:            f32,
}

fn button<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	class: &str,
	icon: Icon,
	label: &str,
) -> NodeId {
	let b = control(ui, parent, class, icon, label);
	ui.add_class(b, "icon-btn");
	b
}

fn available<A: 'static>(ui: &mut Ui<A>, node: NodeId, on: bool) {
	if on {
		ui.remove_attr(node, "disabled");
		ui.remove_attr(node, "tabindex");
	} else {
		ui.set_attr(node, "disabled", "");
		ui.set_attr(node, "tabindex", "-1");
	}
}

impl PatchPane {
	pub(super) fn new<A: HasUi>(cx: &mut Cx<'_, A>, parent: NodeId) -> Self {
		let ui = &mut *cx.ui;
		let surface = el(ui, parent, Tag::Div, "sf-wr-surface");
		ui.add_class(surface, "gb-surface");
		let root = el(ui, surface, Tag::Div, "kd");
		let head = el(ui, root, Tag::Div, "kd-head");
		let line = el(ui, head, Tag::Div, "kd-h1");
		let id = el(ui, line, Tag::Div, "kd-id");
		let icon = el(ui, id, Tag::Span, "kd-fic");
		chips::append_icon(ui, icon, Icon::File);
		let path = el(ui, id, Tag::Div, "sf-wr-path");
		ui.add_class(path, "kd-path");
		let dir = el(ui, path, Tag::Span, "dir");
		let name = el(ui, path, Tag::Span, "nm");
		let pill = el(ui, id, Tag::Span, "kd-stat");
		let stat = ["a", "d"].map(|class| el(ui, pill, Tag::Span, class));
		let bar = el(ui, head, Tag::Div, "kd-h2");
		let layouts = el(ui, bar, Tag::Div, "kd-grp");
		ui.add_class(layouts, "sf-wr-layout");
		let layout = [
			button(ui, layouts, "kd-lay-u", Icon::Unified, &tr!("work_review_patch.unified")),
			button(ui, layouts, "kd-lay-s", Icon::Split, &tr!("work_review_patch.split")),
		];
		let jumps = el(ui, bar, Tag::Div, "kd-grp");
		let prev =
			button(ui, jumps, "sf-wr-prev", Icon::ChevUp, &tr!("work_review_patch.previous_change"));
		let position = el(ui, jumps, Tag::Span, "kd-hn");
		ui.set_attr(position, "title", tr!("work_review_patch.current_change"));
		let next = button(ui, jumps, "sf-wr-next", Icon::Chev, &tr!("work_review_patch.next_change"));
		let cols = el(ui, root, Tag::Div, "kd-cols");
		let unified = el(ui, cols, Tag::Div, "kd-col");
		ui.add_class(unified, "u");
		let before = tr!("work_review_patch.before");
		let after = tr!("work_review_patch.after");
		let old = el(ui, unified, Tag::Span, "lb");
		ui.add_class(old, "o");
		ui.append_text(old, &before);
		chips::append_icon(ui, unified, Icon::ChevR);
		let new = el(ui, unified, Tag::Span, "lb");
		ui.append_text(new, &after);
		let summary = el(ui, unified, Tag::Span, "ct");
		let counts = [("o", "−", before), ("n", "+", after)].map(|(side, sign, label)| {
			let col = el(ui, cols, Tag::Div, "kd-col");
			ui.add_class(col, side);
			let pm = el(ui, col, Tag::Span, "pm");
			ui.append_text(pm, sign);
			let lb = el(ui, col, Tag::Span, "lb");
			ui.append_text(lb, &label);
			el(ui, col, Tag::Span, "ct")
		});
		let viewport = el(ui, root, Tag::Div, "sf-wr-viewport");
		ui.set_attr(viewport, "tabindex", "0");
		ui.set_attr(viewport, "role", "region");
		let diff = el(ui, viewport, Tag::Div, "sf-wr-diff");
		ui.add_class(diff, "sf-diff");
		let empty = el(ui, viewport, Tag::Div, "sf-wr-empty");
		let patch = RecordedDiff::new(cx, diff);
		let pane = Self {
			viewport,
			head,
			path,
			dir,
			name,
			stat,
			layout,
			nav: [prev, next],
			position,
			cols,
			summary,
			counts,
			root,
			diff,
			empty,
			patch,
			split: false,
			scroll_y: 0.0,
		};
		pane.show_layout(cx.ui);
		pane
	}

	fn show_layout<A: 'static>(&self, ui: &mut Ui<A>) {
		ui.toggle_class(self.root, "sf-wr-split", self.split);
		for (i, b) in self.layout.into_iter().enumerate() {
			let on = (i == 1) == self.split;
			ui.toggle_class(b, "on", on);
			ui.set_attr(b, "aria-pressed", if on { "true" } else { "false" });
		}
	}

	fn position<A: 'static>(&self, ui: &mut Ui<A>) {
		let n = self.patch.count();
		let cur = self.patch.current();
		ui.set_text(self.position, &format!("{}/{n}", if n == 0 { 0 } else { cur + 1 }));
		available(ui, self.nav[0], cur > 0);
		available(ui, self.nav[1], cur + 1 < n);
	}

	pub(super) fn select<A: 'static>(&mut self, ui: &mut Ui<A>, file: Option<&ChangedFile>) {
		ui.toggle_class(self.head, "sf-hidden", file.is_none());
		if let Some(file) = file {
			let start = file.path.rfind(['/', '\\']).map_or(0, |i| i + 1);
			let (dir, name) = file.path.split_at(start);
			ui.set_text(self.dir, dir);
			ui.set_text(self.name, name);
			ui.set_attr(self.path, "title", file.path.clone());
			ui.set_attr(self.viewport, "aria-label", file.path.clone());
			ui.set_text(self.stat[0], &format!("+{}", file.added));
			ui.set_text(self.stat[1], &format!("−{}", file.removed));
			self.patch.select(ui, &file.path, &file.hunks);
			let rows: usize = file.hunks.iter().map(|h| h.lines.len()).sum();
			ui.set_text(
				self.summary,
				&format!(
					"{} · {}",
					tr!("work_review_patch.changes", count = self.patch.count()),
					tr!("work_review_patch.rows", count = rows)
				),
			);
			ui.set_text(self.counts[0], &tr!("work_review_patch.deletions", count = file.removed));
			ui.set_text(self.counts[1], &tr!("work_review_patch.additions", count = file.added));
		} else {
			self.patch.select(ui, "", &[]);
			ui.set_attr(self.viewport, "aria-label", tr!("work_review.title"));
		}
		let missing = self.patch.count() == 0;
		ui.toggle_class(self.cols, "sf-hidden", missing);
		ui.toggle_class(self.diff, "sf-hidden", missing);
		ui.toggle_class(self.empty, "sf-hidden", !missing);
		if missing {
			ui.set_text(
				self.empty,
				&if file.is_some() {
					tr!("work_review.no_patch")
				} else {
					tr!("work_review.no_files")
				},
			);
		}
		for b in self.layout {
			available(ui, b, !missing);
		}
		self.position(ui);
		self.scroll_y = 0.0;
		ui.set_scroll(self.viewport, 0.0, 0.0);
	}

	pub(super) fn highlight_pending(&self) -> bool {
		self.patch.highlight_pending()
	}

	pub(super) fn fit<A: HasUi>(&mut self, cx: &mut Cx<'_, A>) {
		self.patch.fit(cx, self.split);
		let y = cx.ui.node(self.viewport).scroll.y;
		if y != self.scroll_y {
			self.scroll_y = y;
			let old = self.patch.current();
			self.patch.follow_scroll(cx.ui);
			if self.patch.current() != old {
				self.position(cx.ui);
			}
		}
	}

	fn jump<A: 'static>(&mut self, ui: &mut Ui<A>, hunk: usize) {
		self.patch.jump(ui, self.viewport, hunk);
		self.scroll_y = ui.node(self.viewport).scroll.y;
		self.position(ui);
	}

	pub(super) fn click<A: 'static>(&mut self, ui: &mut Ui<A>, target: NodeId) {
		let Some(button) = ui
			.inclusive_ancestors(target)
			.find(|n| self.layout.contains(n) || self.nav.contains(n))
		else {
			return;
		};
		if self.patch.count() == 0 {
			return;
		}
		if let Some(i) = self.layout.iter().position(|&b| b == button) {
			let split = i == 1;
			if self.split != split {
				self.split = split;
				self.show_layout(ui);
				self.patch.set_layout(ui, split);
				if self.patch.current() > 0 || self.scroll_y > 0.0 {
					self.jump(ui, self.patch.current());
				}
			}
		} else {
			self.step(ui, if button == self.nav[0] { -1 } else { 1 });
		}
	}

	pub(super) fn step<A: 'static>(&mut self, ui: &mut Ui<A>, delta: isize) {
		let old = self.patch.current();
		let next = old
			.saturating_add_signed(delta)
			.min(self.patch.count().saturating_sub(1));
		if next != old {
			self.jump(ui, next);
		}
	}

	pub(super) fn key<A: 'static>(&mut self, ui: &mut Ui<A>, key: &Key, shift: bool, line: f32) {
		let y = ui.node(self.viewport).scroll.y;
		let page = ui.client_size(self.viewport).h;
		let to = match key {
			Key::Up => y - line,
			Key::Down => y + line,
			Key::PageUp => y - page,
			Key::PageDown => y + page,
			Key::Space if shift => y - page,
			Key::Space => y + page,
			Key::Home => 0.0,
			Key::End => ui.scroll_size(self.viewport).h,
			_ => return,
		};
		ui.set_scroll(self.viewport, 0.0, to);
	}
}
