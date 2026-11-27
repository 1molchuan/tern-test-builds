//! Keyboard focus shared by the kit's surfaces and apps' own: what Tab
//! visits under a root, keeping Tab inside a root (dialogs, sheets, popovers
//! that hold focus), and focusing with the view following.
//!
//! A surface that holds focus calls [`contain`] once on its root: Tab and
//! ⇧Tab then cycle through [`focusables`] under it instead of leaving it
//! (a terminal grid would keep every Tab after it). Focus moved by code
//! goes through [`focus`] so the target scrolls into view, as Tab's own
//! navigation does.
//!
//! A group of choices (`role="radio"` segments, `role="tab"` page tabs)
//! is one Tab stop: [`roving`] gives the chosen item `tabindex="0"`, the
//! others `-1`, and moves through them with the arrow keys of its [`Axis`],
//! choosing (clicking) the item it lands on, as WAI-ARIA radio groups and
//! automatically activated tab lists do.
//!
//! ```ignore
//! let sheet = ui!(ui, parent => <div class="sheet">…</div>).root;
//! stencil_kit::focus::contain(ui, sheet);
//! stencil_kit::focus::roving(ui, tabs, Axis::Row);
//! stencil_kit::focus::focus(ui, search_field);
//! ```

use stencil_ui::{Event, EventKind, HasUi, Key, NodeId, ScrollBlock, Tag, Ui};

/// The arrow keys that move through a [`roving`] group (Home and End always
/// go to its ends).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
	/// ← →: a horizontal strip (tabs, segments); ↑ ↓ stay the container's.
	Row,
	/// ↑ ↓: a vertical list.
	Column,
	/// All four, as a radio group takes them.
	Both,
}

/// The controls under `root` Tab visits, in tree order.
///
/// Those are enabled inputs, textareas and buttons, edit contexts and
/// `tabindex ≥ 0` elements that
/// are rendered (`hidden`/`inert` subtrees, `display:none` and
/// `tabindex="-1"` left out).
pub fn focusables<A: 'static>(ui: &mut Ui<A>, root: NodeId) -> Vec<NodeId> {
	walk(ui, root, None).0
}

/// [`focusables`] under `root`, and with `from` how many of them come
/// before it in tree order (its descendants after it).
fn walk<A: 'static>(
	ui: &mut Ui<A>,
	root: NodeId,
	from: Option<NodeId>,
) -> (Vec<NodeId>, Option<usize>) {
	ui.flush();
	let mut out = Vec::new();
	let mut before = None;
	let mut stack: Vec<NodeId> = ui.children(root).iter().rev().copied().collect();
	while let Some(n) = stack.pop() {
		if Some(n) == from {
			before = Some(out.len());
		}
		let node = ui.node(n);
		let Some(tag) = node.tag() else {
			continue;
		};
		if ui.attr(n, "hidden").is_some() || ui.attr(n, "inert").is_some() {
			continue;
		}
		let index = ui
			.attr(n, "tabindex")
			.and_then(|v| v.text())
			.and_then(|v| v.trim().parse::<i32>().ok());
		let control = matches!(tag, Tag::Input | Tag::Textarea | Tag::Button);
		let takes = match index {
			Some(i) => i >= 0,
			None => control || ui.edit_context(n).is_some(),
		};
		// A transform (including the first frame of an arriving panel) moves
		// pointer targets, not the tab order of its rendered controls.
		if takes && ui.attr(n, "disabled").is_none() && ui.rendered(n) {
			let size = ui.box_size(n);
			if size.w > 0.0 || size.h > 0.0 {
				out.push(n);
			}
		}
		stack.extend(ui.children(n).iter().rev().copied());
	}
	(out, before)
}

/// Scrolls every scroller around `node` as little as needed to show it.
pub fn reveal<A: 'static>(ui: &mut Ui<A>, node: NodeId) {
	ui.scroll_into_view(node, ScrollBlock::Nearest);
}

/// Focuses `node` as Tab does: a text input's content selected, the view
/// scrolled to show it ([`reveal`]).
pub fn focus<A: 'static>(ui: &mut Ui<A>, node: NodeId) {
	ui.focus(node);
	if ui.node(node).tag() == Some(Tag::Input) {
		let len = ui.input_value(node).len();
		ui.select_input_range(node, 0, len);
	}
	reveal(ui, node);
}

/// Moves focus to the next (`forward`) or previous of [`focusables`] under
/// `root`, wrapping.
///
/// It moves from where focus is: a control, or an element Tab
/// skips (a `tabindex="-1"` row: the next control after it in tree order);
/// outside `root` the first or last. Focuses `root` itself when it holds
/// none. `false` when neither `root` nor anything under it can take focus.
pub fn cycle<A: 'static>(ui: &mut Ui<A>, root: NodeId, forward: bool) -> bool {
	let focused = ui.focused();
	let (order, before) = walk(ui, root, focused);
	if order.is_empty() {
		let takes = ui.attr(root, "tabindex").is_some();
		if takes {
			ui.focus(root);
		}
		return takes;
	}
	let at = focused.and_then(|f| order.iter().position(|&n| n == f));
	let n = order.len();
	let next = match (at, before, forward) {
		(Some(i), _, true) => (i + 1) % n,
		(Some(i), _, false) => (i + n - 1) % n,
		(None, Some(b), true) => b % n,
		(None, Some(b), false) => (b + n - 1) % n,
		(None, None, true) => 0,
		(None, None, false) => n - 1,
	};
	focus(ui, order[next]);
	true
}

/// A Tab or ⇧Tab keydown (no ⌘, ⌃ or ⌥) under `root`: cycles focus within
/// it ([`cycle`]) and consumes the key. `false` (the event untouched) for
/// any other key.
pub fn trap<A: 'static>(ui: &mut Ui<A>, root: NodeId, ev: &mut Event) -> bool {
	let m = ev.mods;
	if ev.key != Some(Key::Tab) || m.primary || m.secondary || m.alt {
		return false;
	}
	cycle(ui, root, !m.shift);
	ev.prevent();
	ev.stop();
	true
}

/// The choices under `root` a [`roving`] group moves through: enabled
/// `role="radio"` / `role="tab"` buttons not marked `.off`, in tree order.
fn choices<A: 'static>(ui: &Ui<A>, root: NodeId) -> Vec<NodeId> {
	let mut out = Vec::new();
	let mut stack: Vec<NodeId> = ui.children(root).iter().rev().copied().collect();
	while let Some(n) = stack.pop() {
		let role = ui
			.attr(n, "role")
			.and_then(|v| v.text().map(|t| t.into_owned()));
		if matches!(role.as_deref(), Some("radio" | "tab")) {
			if ui.attr(n, "disabled").is_none() && !ui.has_class(n, "off") {
				out.push(n);
			}
			continue;
		}
		stack.extend(ui.children(n).iter().rev().copied());
	}
	out
}

/// Whether choice `n` is the chosen one (`.on`, `aria-checked` or
/// `aria-selected`).
fn chosen<A: 'static>(ui: &Ui<A>, n: NodeId) -> bool {
	let yes = |attr| {
		ui.attr(n, attr)
			.and_then(|v| v.text().map(|t| t == "true"))
			.unwrap_or(false)
	};
	ui.has_class(n, "on") || yes("aria-checked") || yes("aria-selected")
}

/// Makes the chosen of `root`'s choices (else the first) its one Tab stop.
pub fn rove<A: 'static>(ui: &mut Ui<A>, root: NodeId) {
	let items = choices(ui, root);
	let current = items.iter().position(|&n| chosen(ui, n)).unwrap_or(0);
	tab_stop(ui, &items, current);
}

/// Makes choice `item` of `root` its one Tab stop (a group whose arrows move
/// focus without choosing, such as a gallery previewing what it lands on);
/// no-op when `item` is not one of them.
pub fn rove_to<A: 'static>(ui: &mut Ui<A>, root: NodeId, item: NodeId) {
	let items = choices(ui, root);
	if let Some(current) = items.iter().position(|&n| n == item) {
		tab_stop(ui, &items, current);
	}
}

/// Gives `items[current]` `tabindex="0"`, the others `-1`.
fn tab_stop<A: 'static>(ui: &mut Ui<A>, items: &[NodeId], current: usize) {
	for (i, &n) in items.iter().enumerate() {
		ui.set_attr(n, "tabindex", if i == current { "0" } else { "-1" });
	}
}

/// Where a key moves in a group of `len` items from `at` along `axis`
/// (Home/End: the ends); `None` for other keys, with ⌘ ⌃ ⌥ held, or past
/// an end, so the key goes on to what holds the group (a settings page's
/// row navigation, a list around it).
fn stepped(ev: &Event, axis: Axis, len: usize, at: usize) -> Option<usize> {
	let m = ev.mods;
	if len == 0 || m.primary || m.secondary || m.alt {
		return None;
	}
	let row = matches!(axis, Axis::Row | Axis::Both);
	let column = matches!(axis, Axis::Column | Axis::Both);
	match ev.key.as_ref()? {
		Key::Left if row => at.checked_sub(1),
		Key::Up if column => at.checked_sub(1),
		Key::Right if row => Some(at + 1).filter(|&n| n < len),
		Key::Down if column => Some(at + 1).filter(|&n| n < len),
		Key::Home => Some(0),
		Key::End => Some(len - 1),
		_ => None,
	}
}

/// Makes `root`'s choices (`role="radio"` / `role="tab"` buttons) one Tab stop
/// ([`rove`]).
///
/// Its `axis` arrows, Home and End move focus to another
/// and click it (choosing it); an arrow past an end is left to the
/// group's container. A click on one makes it the Tab stop. Call once the
/// choices are mounted; a group that rebuilds them calls [`rove`] after.
pub fn roving<A: HasUi>(ui: &mut Ui<A>, root: NodeId, axis: Axis) {
	wire(ui, root, Some(axis), Activation::Follow);
}

/// [`roving`] along the axis `root`'s `aria-orientation` names when a key
/// arrives (`vertical`: the column, else the row).
///
/// For a group whose layout turns at runtime (a settings sheet's pages: a
/// strip, or a column once it has room).
pub fn roving_oriented<A: HasUi>(ui: &mut Ui<A>, root: NodeId) {
	wire(ui, root, None, Activation::Follow);
}

/// [`roving`] without choosing.
///
/// The arrows only move focus (and the Tab
/// stop with it), and ⏎ / Space press the focused item. For choices whose
/// click does more than choose (a window's tab strip switching tabs and
/// handing the keys to the tab).
pub fn roving_manual<A: HasUi>(ui: &mut Ui<A>, root: NodeId, axis: Axis) {
	wire(ui, root, Some(axis), Activation::Manual);
}

/// Whether a [`roving`] group's arrows choose what they land on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Activation {
	/// They click it.
	Follow,
	/// They only focus it.
	Manual,
}

/// Wires a roving group (see [`roving`]); without an `axis`, each key reads
/// it from `root`'s `aria-orientation` ([`roving_oriented`]).
fn wire<A: HasUi>(ui: &mut Ui<A>, root: NodeId, axis: Option<Axis>, activation: Activation) {
	rove(ui, root);
	ui.on(root, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
		let ui = app.ui();
		let items = choices(ui, root);
		let Some(at) = ui
			.focused()
			.and_then(|f| items.iter().position(|&n| n == f))
		else {
			return;
		};
		let axis = axis.unwrap_or_else(|| {
			let vertical = ui
				.attr(root, "aria-orientation")
				.and_then(|v| v.text())
				.is_some_and(|v| v == "vertical");
			if vertical { Axis::Column } else { Axis::Row }
		});
		let Some(next) = stepped(ev, axis, items.len(), at) else {
			return;
		};
		ev.prevent();
		ev.stop();
		let target = items[next];
		focus(ui, target);
		match activation {
			// The click bubbles to the handler below, which moves the Tab stop.
			Activation::Follow => {
				Ui::click(app, target);
			},
			Activation::Manual => tab_stop(ui, &items, next),
		}
	});
	ui.on(root, EventKind::Click, move |app: &mut A, _: &mut Event| {
		let ui = app.ui();
		if ui.contains(root) {
			rove(ui, root);
		}
	});
}

/// Keeps Tab inside `root` for as long as it is mounted ([`trap`] on its
/// keydown).
pub fn contain<A: HasUi>(ui: &mut Ui<A>, root: NodeId) {
	ui.on(root, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
		trap(app.ui(), root, ev);
	});
}
