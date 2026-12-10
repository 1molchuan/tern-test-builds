//! A read-only review of the patches in one work fold. The frame follows the
//! git review glimpse; its inspector and diff read only the captured turn.

mod inspector;
mod patch;

use stencil_i18n::tr;
use stencil_kit::focus;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, HasUi, Key, NodeId, Tag, Ui};

use self::{inspector::Inspector, patch::PatchPane};
use crate::{
	kinds::chips,
	view::{Cx, Output, State},
	work_changes::Changes,
};

/// The two panels share a file selection, independent of the working tree.
pub struct Review {
	changes:   Changes,
	anchor:    NodeId,
	restore:   Option<NodeId>,
	root:      NodeId,
	card:      NodeId,
	zoom:      NodeId,
	close:     NodeId,
	inspector: Inspector,
	patch:     PatchPane,
	selected:  Option<usize>,
}

/// Opens the read-only review, giving the file inspector the keyboard.
pub fn open<A: HasUi>(cx: &mut Cx<'_, A>, changes: Changes, anchor: NodeId) {
	close(cx.st, cx.ui);
	let ui = &mut *cx.ui;
	let restore = ui.focused();
	let root = el(ui, cx.st.regions[2], Tag::Div, "sf-work-review");
	ui.add_class(root, "sf-deco");
	let card = el(ui, root, Tag::Div, "sf-wr-card");
	ui.set_attr(card, "tabindex", "-1");
	ui.set_attr(card, "role", "dialog");
	ui.set_attr(card, "aria-modal", "true");
	let title = tr!("work_review.title");
	ui.set_attr(card, "aria-label", title.clone());
	let head = el(ui, card, Tag::Div, "sf-wr-head");
	chips::append_icon(ui, head, Icon::Diff);
	let heading = el(ui, head, Tag::Span, "sf-wr-title");
	let place = cx.env.place.label;
	ui.append_text(heading, if place.is_empty() { &title } else { place });
	let zoom = control(ui, head, "sf-wr-zoom", Icon::Expand, &tr!("tape.zoom"));
	ui.set_attr(zoom, "aria-pressed", "false");
	let done = control(ui, head, "sf-wr-close", Icon::X, &tr!("picker_render.close_esc"));
	let workspace = el(ui, card, Tag::Div, "gb");
	ui.add_class(workspace, "review");
	ui.add_class(workspace, "insp-open");
	let body = el(ui, workspace, Tag::Div, "gb-main");
	ui.add_class(body, "sf-wr-body");
	let left = el(ui, body, Tag::Div, "gb-center");
	ui.add_class(left, "sf-wr-patch");
	let side = el(ui, body, Tag::Div, "gb-inspector");
	ui.add_class(side, "sf-wr-side");
	let foot = el(ui, card, Tag::Div, "sf-wr-foot");
	let cap = el(ui, foot, Tag::Span, "kbd");
	ui.append_text(cap, "esc");
	ui.append_text(foot, &tr!("picker.close"));
	let inspector = Inspector::new(cx, side, &changes);
	let patch = PatchPane::new(cx, left);
	let mut review = Review {
		changes,
		anchor,
		restore,
		root,
		card,
		zoom,
		close: done,
		inspector,
		patch,
		selected: None,
	};
	if review.changes.files.is_empty() {
		review.patch.select(cx.ui, None);
		cx.ui.focus(done);
	} else {
		review.select(cx.ui, 0);
		cx.ui.focus(review.inspector.list);
	}
	cx.st.chrome.work_review = Some(review);
	cx.st.out.push(Output::Paged);
	cx.on(root, EventKind::Click, |st, ui, ev| {
		ev.stop();
		let Some(review) = st.chrome.work_review.as_mut() else {
			return;
		};
		if ev.target == review.root || ui.inclusive_ancestors(ev.target).any(|n| n == review.close) {
			close(st, ui);
			return;
		}
		if ui.inclusive_ancestors(ev.target).any(|n| n == review.zoom) {
			let zoomed = !ui.has_class(review.root, "zoomed");
			ui.toggle_class(review.root, "zoomed", zoomed);
			ui.set_attr(review.zoom, "aria-pressed", if zoomed { "true" } else { "false" });
			chips::set_icon(ui, review.zoom, Some(if zoomed { Icon::Shrink } else { Icon::Expand }));
		} else if let Some(index) = review.inspector.click(ui, &review.changes, ev.target) {
			review.select(ui, index);
		} else {
			review.patch.click(ui, ev.target);
		}
		st.dirty = true;
	});
	cx.on(root, EventKind::PointerDown, move |_st, _ui, ev| {
		ev.stop();
		if ev.target == root {
			ev.keep_focus();
		}
	});
	cx.on(root, EventKind::PointerUp, |_st, _ui, ev| ev.stop());
	cx.on(root, EventKind::Wheel, |st, ui, ev| {
		ev.stop();
		if let Some(r) = &st.chrome.work_review
			&& !ui
				.inclusive_ancestors(ev.target)
				.any(|n| n == r.inspector.list || n == r.patch.viewport)
		{
			ev.prevent();
		}
	});
	cx.on(root, EventKind::KeyDown, keydown);
	cx.on(root, EventKind::KeyUp, |_, _, ev| ev.stop());
}

fn el<A: 'static>(ui: &mut Ui<A>, parent: NodeId, tag: Tag, class: &str) -> NodeId {
	let e = ui.create(tag);
	ui.add_class(e, class);
	ui.append(parent, e);
	e
}

fn control<A: 'static>(
	ui: &mut Ui<A>,
	head: NodeId,
	class: &str,
	icon: Icon,
	label: &str,
) -> NodeId {
	let button = el(ui, head, Tag::Button, class);
	ui.set_attr(button, "aria-label", label.to_owned());
	ui.set_attr(button, "title", label.to_owned());
	chips::append_icon(ui, button, icon);
	button
}

impl Review {
	/// Keeps fit and headless captures waiting only while the selected patch is
	/// coloring.
	pub(crate) fn highlight_pending(&self) -> bool {
		self.patch.highlight_pending()
	}

	fn select<A: 'static>(&mut self, ui: &mut Ui<A>, index: usize) {
		if self.selected == Some(index) {
			return;
		}
		self.selected = Some(index);
		self.inspector.select(ui, &self.changes, index);
		self.patch.select(ui, Some(&self.changes.files[index]));
	}
}

fn keydown<A: 'static>(st: &mut State, ui: &mut Ui<A>, ev: &mut Event) {
	ev.stop();
	let Some(press) = ev.key_press() else { return };
	let Some(review) = st.chrome.work_review.as_mut() else {
		return;
	};
	if press.mods.primary && press.latin_key() == Key::Char('c') || focus::trap(ui, review.card, ev)
	{
		return;
	}
	let focused = ui.focused();
	let plain = !press.mods.primary && !press.mods.secondary && !press.mods.alt;
	// Native buttons click on Enter and on Space release. Stop propagation,
	// not the default activation; the Click handler performs the action.
	if plain
		&& matches!(press.key, Key::Enter | Key::Space)
		&& focused.is_some_and(|n| ui.node(n).tag() == Some(Tag::Button))
	{
		return;
	}
	ev.prevent();
	if !plain {
		if !press.mods.shift
			&& matches!(press.key, Key::Up | Key::Down)
			&& (press.mods.alt || press.mods.secondary || press.mods.primary)
		{
			review
				.patch
				.step(ui, if press.key == Key::Up { -1 } else { 1 });
			st.dirty = true;
		}
		return;
	}
	if press.key == Key::Escape {
		close(st, ui);
		return;
	}
	if let Some(i) = review.selected
		&& matches!(press.key, Key::Char('[' | ']'))
	{
		let next = if press.key == Key::Char('[') {
			i.saturating_sub(1)
		} else {
			(i + 1).min(review.changes.files.len() - 1)
		};
		review.select(ui, next);
	} else if focused == Some(review.inspector.list) {
		if press.key == Key::Enter && review.inspector.enter_file() {
			ui.focus(review.patch.viewport);
		} else if let Some(index) = review.inspector.key(ui, &review.changes, &press.key) {
			review.select(ui, index);
		}
	} else if focused == Some(review.patch.viewport) {
		if press.key == Key::Right {
			ui.focus(review.inspector.list);
		} else {
			review.patch.key(ui, &press.key, press.mods.shift, st.line);
		}
	}
	st.dirty = true;
}

/// Sizes to the review frame and materializes both panels' scroll windows.
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let Some(mut review) = cx.st.chrome.work_review.take() else {
		return false;
	};
	let before = cx.ui.generation();
	let width = cx.st.css(cx.ui.client_size(review.root).w);
	cx.ui.toggle_class(review.root, "narrow", width < 600.0);
	cx.ui.toggle_class(review.root, "touch", cx.env.phone);
	review.inspector.fit(cx.ui, &review.changes, cx.env.phone);
	review.patch.fit(cx);
	cx.st.chrome.work_review = Some(review);
	cx.ui.generation() != before
}

/// Removes the review and restores focus to its invoking counter, or its
/// previous focus if virtualization has taken the counter out of the DOM.
pub fn close<A: 'static>(st: &mut State, ui: &mut Ui<A>) -> bool {
	let Some(review) = st.chrome.work_review.take() else {
		return false;
	};
	let restore = ui
		.focused()
		.is_none_or(|f| ui.inclusive_ancestors(f).any(|n| n == review.root));
	ui.remove(review.root);
	if restore
		&& let Some(to) = [Some(review.anchor), review.restore]
			.into_iter()
			.flatten()
			.find(|&n| ui.contains(n) && ui.is_attached(n))
	{
		ui.focus(to);
	}
	st.out.push(Output::Paged);
	st.dirty = true;
	true
}
