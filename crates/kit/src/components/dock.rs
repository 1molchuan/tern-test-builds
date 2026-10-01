//! The dock (`nav#dock`, `styles/dock.css`): the document switcher of a
//! multi-document app (Kraken's open repositories), a 52px column at the
//! window's left edge under the topbar.
//!
//! One 32px rounded-square mark per open document — initials on the
//! document's gradient ([`avatar_background`]) or an icon — dimmed until
//! hovered or active; the active one gets a leading bar and an accent ring.
//! A corner pip carries the document's status ([`DockPip`]: an attention
//! count, an informational count, or a live dot), ringed in `--page` so it
//! reads over the mark. Under the marks: a hairline and the `+` button.
//!
//! Marks are tabs (`role=tab` in a vertical `tablist`) named by their
//! document and status; their `title` adds the switch shortcut (`kv-scratch
//! · main · 3 changes  ⌘1` with [`Dock::keys`]). Click selects; middle-click
//! closes; right-click (or ⌃-click) asks for the app's context menu; dragging
//! reorders — the held mark follows the pointer, the others slide out of its
//! way, and on release it springs into its slot; ↑↓ Home End move focus,
//! ⌥↑ ⌥↓ move the focused mark.
//!
//! Mounting marks the root `html.has-dock`, which sets `--dock` (52px) and
//! moves `#sidebar` and `#panel` right by it (`#panel` sits at
//! `calc(var(--dock) + var(--side))`). The app keeps the marks in step with
//! its documents through [`DockHandle::set_items`], which reconciles by id.
//!
//! ```ignore
//! let dock = Dock::<App>::new("Repositories")
//! 	.keys("⌘")
//! 	.add("Open a repository", "⌘T")
//! 	.on_select(|app: &mut App, id| app.select(id))
//! 	.on_close(|app: &mut App, id| app.close(id))
//! 	.on_move(|app: &mut App, id, to| app.reorder(id, to))
//! 	.on_menu(|app: &mut App, id, x, y| app.tab_menu(id, x, y))
//! 	.on_add(|app: &mut App, anchor| app.open_menu(anchor));
//! let dock = Component::mount(dock, ui, body);
//! dock.set_items(ui, &[DockItem::new("1", "kv-scratch").detail("main · 3 changes").pip(DockPip::Attention("3".into()))], Some("1"));
//! ```

use std::{cell::RefCell, rc::Rc};

use stencil_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, Handle, HasUi, Key, NodeId, PointerButton, Ui,
	anim::{AnimId, Fill},
	css::Property as P,
	ui,
};

use super::{avatar_background, initials};
use crate::motion::{Frame, spring_animate};

/// Pointer travel (px) before a press on a mark becomes a drag.
const DRAG_THRESHOLD: f32 = 4.0;
/// How far (px) a held mark may travel past the first or last slot.
const OVERDRAG: f32 = 8.0;
/// Slot pitch (px) when there is only one mark to measure.
const PITCH: f32 = 44.0;
/// The spring (stiffness, damping) carrying a dropped mark into its slot.
const SETTLE: (f64, f64) = (340.0, 26.0);

/// A callback with a mark's id (`on_select`, `on_close`).
type OnId<A> = Rc<dyn Fn(&mut A, &str)>;
/// `on_move`: the mark's id and its new index.
type OnMove<A> = Rc<dyn Fn(&mut A, &str, usize)>;
/// `on_menu`: the mark's id and the pointer (viewport px).
type OnMenu<A> = Rc<dyn Fn(&mut A, &str, f32, f32)>;
/// `on_add`: the `+` button, to anchor a menu to.
type OnAnchor<A> = Rc<dyn Fn(&mut A, NodeId)>;

/// A mark's corner status.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DockPip {
	/// Nothing.
	#[default]
	None,
	/// Something waiting on the user (`--ink-pen`): changed files, reviews.
	Attention(String),
	/// News from elsewhere (`--accent`): `↓2` commits behind.
	Accent(String),
	/// A live dot (`--live`): an operation is running.
	Live,
}

/// One document in the dock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DockItem {
	/// Stable id (callbacks and reconciliation key).
	id:         String,
	/// Document name (the accessible name, and the default initials and
	/// colors).
	name:       String,
	/// What the tooltip and accessible name add after the name (`main · 3
	/// changes`).
	detail:     String,
	/// Initials override.
	mark:       Option<String>,
	/// An icon instead of initials, on a neutral square.
	icon:       Option<Icon>,
	/// Mark background override (CSS color or gradient).
	background: Option<String>,
	/// Corner status.
	pip:        DockPip,
}

impl DockItem {
	/// Document `id` named `name`: its initials on its gradient.
	pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
		Self {
			id:         id.into(),
			name:       name.into(),
			detail:     String::new(),
			mark:       None,
			icon:       None,
			background: None,
			pip:        DockPip::None,
		}
	}

	/// What the tooltip adds after the name (`main · 3 changes`).
	#[must_use]
	pub fn detail(mut self, detail: impl Into<String>) -> Self {
		self.detail = detail.into();
		self
	}

	/// Initials to show instead of the name's.
	#[must_use]
	pub fn mark(mut self, mark: impl Into<String>) -> Self {
		self.mark = Some(mark.into());
		self
	}

	/// Shows `icon` on a neutral square instead of initials (a blank or new
	/// document).
	#[must_use]
	pub const fn icon(mut self, icon: Icon) -> Self {
		self.icon = Some(icon);
		self
	}

	/// The mark's background instead of the name's gradient.
	#[must_use]
	pub fn background(mut self, background: impl Into<String>) -> Self {
		self.background = Some(background.into());
		self
	}

	/// The corner status.
	#[must_use]
	pub fn pip(mut self, pip: DockPip) -> Self {
		self.pip = pip;
		self
	}

	/// The id.
	pub fn id(&self) -> &str {
		&self.id
	}
}

/// The dock: its labels and callbacks. Marks arrive through
/// [`DockHandle::set_items`].
pub struct Dock<A: 'static> {
	/// The `nav`'s accessible name (`Repositories`).
	label:     String,
	/// Shortcut prefix of the first nine marks' titles (`⌘` → `⌘1`…`⌘9`).
	keys:      String,
	/// The `+` button's name and keycaps.
	add:       (String, String),
	/// See [`Dock::on_select`].
	on_select: Option<OnId<A>>,
	/// See [`Dock::on_close`].
	on_close:  Option<OnId<A>>,
	/// See [`Dock::on_move`].
	on_move:   Option<OnMove<A>>,
	/// See [`Dock::on_menu`].
	on_menu:   Option<OnMenu<A>>,
	/// See [`Dock::on_add`].
	on_add:    Option<OnAnchor<A>>,
}

impl<A: 'static> Dock<A> {
	/// A dock named `label` (`Repositories`, `Documents`).
	pub fn new(label: &str) -> Self {
		Self {
			label:     label.to_owned(),
			keys:      String::new(),
			add:       (String::from("New"), String::new()),
			on_select: None,
			on_close:  None,
			on_move:   None,
			on_menu:   None,
			on_add:    None,
		}
	}

	/// Titles the first nine marks with `keys` and their position (`⌘` →
	/// `⌘1`…`⌘9`); the app binds the keys.
	#[must_use]
	pub fn keys(mut self, keys: &str) -> Self {
		keys.clone_into(&mut self.keys);
		self
	}

	/// The `+` button's accessible name and the keycaps in its title
	/// (`Open a repository`, `⌘T`).
	#[must_use]
	pub fn add(mut self, label: &str, keys: &str) -> Self {
		self.add = (label.to_owned(), keys.to_owned());
		self
	}

	/// A mark was clicked (or activated from the keyboard).
	#[must_use]
	pub fn on_select(mut self, f: impl Fn(&mut A, &str) + 'static) -> Self {
		self.on_select = Some(Rc::new(f));
		self
	}

	/// A mark was middle-clicked.
	#[must_use]
	pub fn on_close(mut self, f: impl Fn(&mut A, &str) + 'static) -> Self {
		self.on_close = Some(Rc::new(f));
		self
	}

	/// A mark was dragged (or ⌥↑↓-moved) to index `to`; the dock already
	/// shows the new order, so the app reorders its documents to match.
	#[must_use]
	pub fn on_move(mut self, f: impl Fn(&mut A, &str, usize) + 'static) -> Self {
		self.on_move = Some(Rc::new(f));
		self
	}

	/// A mark was right-clicked (or ⌃-clicked) at viewport (`x`, `y`): the
	/// app opens its context menu there (close, reveal, …).
	#[must_use]
	pub fn on_menu(mut self, f: impl Fn(&mut A, &str, f32, f32) + 'static) -> Self {
		self.on_menu = Some(Rc::new(f));
		self
	}

	/// The `+` button was clicked; the argument is the button, to anchor a
	/// menu to.
	#[must_use]
	pub fn on_add(mut self, f: impl Fn(&mut A, NodeId) + 'static) -> Self {
		self.on_add = Some(Rc::new(f));
		self
	}
}

/// A mounted mark.
#[derive(Clone, Debug)]
struct Mark {
	/// What it shows.
	item:   DockItem,
	/// The position its title was painted for.
	index:  usize,
	/// `button.dk`.
	button: NodeId,
	/// `span.sq`.
	sq:     NodeId,
	/// `i.dk-pip`.
	pip:    NodeId,
}

/// A press on a mark, possibly a drag.
#[derive(Clone, Debug)]
struct Press {
	/// The pressed mark's id (marks may be reconciled mid-drag).
	id:     String,
	/// The pressed mark's index (as of the last move).
	from:   usize,
	/// Pointer y at the press.
	y0:     f32,
	/// Distance between neighboring marks.
	pitch:  f32,
	/// Past the threshold: the mark follows the pointer.
	lifted: bool,
	/// The mark's offset from its slot.
	dy:     f32,
	/// The slot it would drop into.
	to:     usize,
}

/// State shared by the handle and its event handlers.
#[derive(Debug, Default)]
struct State {
	/// Marks in order.
	marks:   Vec<Mark>,
	/// The active mark's id.
	active:  Option<String>,
	/// Title shortcut prefix.
	keys:    String,
	/// Marks were set at least once (later ones arrive animated).
	filled:  bool,
	/// The press or drag in progress.
	press:   Option<Press>,
	/// A drag just ended: the click that follows is not a selection.
	dragged: bool,
	/// The dropped mark's settle spring.
	settle:  Option<(NodeId, AnimId)>,
}

/// A mounted [`Dock`]. Cheap to clone (shared state).
#[derive(Clone, Debug)]
pub struct DockHandle {
	/// `nav#dock`.
	pub root: NodeId,
	/// `div.dk-list`: the marks.
	pub list: NodeId,
	/// `button.dk-add`.
	pub add:  NodeId,
	/// Shared state.
	state:    Rc<RefCell<State>>,
}

impl Handle for DockHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

/// Callbacks shared by the handlers.
struct Calls<A: 'static> {
	/// See [`Dock::on_select`].
	select: Option<OnId<A>>,
	/// See [`Dock::on_close`].
	close:  Option<OnId<A>>,
	/// See [`Dock::on_move`].
	moved:  Option<OnMove<A>>,
	/// See [`Dock::on_menu`].
	menu:   Option<OnMenu<A>>,
	/// See [`Dock::on_add`].
	add:    Option<OnAnchor<A>>,
}

impl<A: HasUi> Component<A> for Dock<A> {
	type Handle = DockHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> DockHandle {
		let (add_label, add_keys) = self.add;
		let add_title = if add_keys.is_empty() {
			add_label.clone()
		} else {
			format!("{add_label}  {add_keys}")
		};
		let r = ui!(ui, parent =>
			<nav id="dock" aria-label={self.label.clone()}>
				<div ref=list class="dk-list" role="tablist" aria-orientation="vertical" aria-label={self.label}/>
				<i class="dk-sep" aria-hidden="true"/>
				<button ref=add class="dk-add" aria-label={add_label} title={add_title}/>
			</nav>
		);
		super::decorative_icon(ui, Icon::Plus, r.add);
		let html = ui.root();
		ui.add_class(html, "has-dock");
		let handle = DockHandle {
			root:  r.root,
			list:  r.list,
			add:   r.add,
			state: Rc::new(RefCell::new(State { keys: self.keys, ..State::default() })),
		};
		let calls = Rc::new(Calls {
			select: self.on_select,
			close:  self.on_close,
			moved:  self.on_move,
			menu:   self.on_menu,
			add:    self.on_add,
		});
		handle.wire(ui, &calls);
		handle
	}
}

impl DockHandle {
	/// Shows `items` in order with `active` selected: marks are matched by
	/// id (kept, repainted only when their item or position changed), new
	/// ones arrive with a pop, missing ones leave.
	pub fn set_items<A: 'static>(&self, ui: &mut Ui<A>, items: &[DockItem], active: Option<&str>) {
		let mut s = self.state.borrow_mut();
		let arrive = s.filled;
		let mut old = std::mem::take(&mut s.marks);
		let mut marks = Vec::with_capacity(items.len());
		for (index, item) in items.iter().enumerate() {
			let mark = if let Some(at) = old.iter().position(|m| m.item.id == item.id) {
				let mut mark = old.remove(at);
				if mark.item != *item || mark.index != index {
					paint(ui, &mut mark, item, index, &s.keys);
				}
				mark
			} else {
				let mut mark = create(ui, self.list, item);
				paint(ui, &mut mark, item, index, &s.keys);
				if arrive {
					ui.add_class(mark.button, "arrive");
				}
				mark
			};
			marks.push(mark);
		}
		for gone in old {
			ui.remove(gone.button);
		}
		let order: Vec<NodeId> = marks.iter().map(|m| m.button).collect();
		if ui.children(self.list) != order.as_slice() {
			for &button in &order {
				ui.append(self.list, button);
			}
		}
		for mark in &marks {
			let on = active == Some(mark.item.id.as_str());
			ui.toggle_class(mark.button, "on", on);
			ui.set_attr(mark.button, "aria-selected", if on { "true" } else { "false" });
		}
		s.marks = marks;
		s.active = active.map(str::to_owned);
		s.filled = true;
	}

	/// The marks' ids in order.
	pub fn ids(&self) -> Vec<String> {
		self
			.state
			.borrow()
			.marks
			.iter()
			.map(|m| m.item.id.clone())
			.collect()
	}

	/// Attaches the handlers: delegated on the list, so marks added later
	/// need none of their own.
	fn wire<A: HasUi>(&self, ui: &mut Ui<A>, calls: &Rc<Calls<A>>) {
		let (h, c) = (self.clone(), Rc::clone(calls));
		ui.on(self.list, EventKind::PointerDown, move |app: &mut A, ev: &mut Event| {
			h.state.borrow_mut().dragged = false;
			let Some((from, id, button)) = h.mark_at(app.ui(), ev.target) else {
				return;
			};
			match ev.button {
				PointerButton::Auxiliary => {
					ev.prevent();
					ev.stop();
					if let Some(f) = &c.close {
						f(app, &id);
					}
				},
				PointerButton::Secondary => menu(app, &c, &id, ev),
				PointerButton::Primary if ev.mods.ctrl => menu(app, &c, &id, ev),
				PointerButton::Primary => {
					let ui = app.ui();
					let pitch = h.pitch(ui);
					ui.set_pointer_capture(button);
					h.state.borrow_mut().press =
						Some(Press { id, from, y0: ev.y, pitch, lifted: false, dy: 0.0, to: from });
				},
				PointerButton::Back | PointerButton::Forward => {},
			}
		});
		let h = self.clone();
		ui.on(self.list, EventKind::PointerMove, move |app: &mut A, ev: &mut Event| {
			if h.follow(app.ui(), ev.y) {
				ev.prevent();
			}
		});
		let (h, c) = (self.clone(), Rc::clone(calls));
		ui.on(self.list, EventKind::PointerUp, move |app: &mut A, _| {
			let Some(press) = h.state.borrow_mut().press.take() else {
				return;
			};
			if !press.lifted {
				return;
			}
			h.state.borrow_mut().dragged = true;
			if let Some((id, to)) = h.drop_mark(app.ui(), &press)
				&& let Some(f) = &c.moved
			{
				f(app, &id, to);
			}
		});
		let (h, c) = (self.clone(), Rc::clone(calls));
		ui.on(self.list, EventKind::Click, move |app: &mut A, ev: &mut Event| {
			if std::mem::take(&mut h.state.borrow_mut().dragged) {
				return;
			}
			if let Some((_, id, _)) = h.mark_at(app.ui(), ev.target)
				&& let Some(f) = &c.select
			{
				f(app, &id);
			}
		});
		let (h, c) = (self.clone(), Rc::clone(calls));
		ui.on(self.list, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
			if ev.mods.meta || ev.mods.ctrl {
				return;
			}
			let Some((at, id, _)) = h.mark_at(app.ui(), ev.target) else {
				return;
			};
			let n = h.state.borrow().marks.len();
			let to = match ev.key {
				Some(Key::Up) => at.checked_sub(1),
				Some(Key::Down) => (at + 1 < n).then_some(at + 1),
				Some(Key::Home) if !ev.mods.alt => Some(0),
				Some(Key::End) if !ev.mods.alt => Some(n - 1),
				_ => return,
			};
			ev.prevent();
			ev.stop();
			let Some(to) = to else {
				return;
			};
			let ui = app.ui();
			if ev.mods.alt {
				let button = h.move_mark(ui, at, to);
				ui.focus(button);
				if let Some(f) = &c.moved {
					f(app, &id, to);
				}
			} else {
				let button = h.state.borrow().marks[to].button;
				ui.focus(button);
			}
		});
		let c = Rc::clone(calls);
		ui.on(self.add, EventKind::Click, move |app: &mut A, ev: &mut Event| {
			if let Some(f) = &c.add {
				f(app, ev.current);
			}
		});
	}

	/// The mark containing `target`: its index, id and button.
	fn mark_at<A: 'static>(&self, ui: &Ui<A>, target: NodeId) -> Option<(usize, String, NodeId)> {
		let button = ui.closest(target, ".dk")?;
		let s = self.state.borrow();
		let at = s.marks.iter().position(|m| m.button == button)?;
		Some((at, s.marks[at].item.id.clone(), button))
	}

	/// The distance between neighboring marks' slots.
	fn pitch<A: 'static>(&self, ui: &mut Ui<A>) -> f32 {
		let (first, second) = {
			let s = self.state.borrow();
			(s.marks.first().map(|m| m.button), s.marks.get(1).map(|m| m.button))
		};
		match (first, second) {
			(Some(a), Some(b)) => (ui.rect(b).y - ui.rect(a).y).max(1.0),
			_ => PITCH,
		}
	}

	/// Moves the held mark with the pointer at `y` (lifting it past the
	/// threshold) and slides the marks between its slot and the one under
	/// it out of the way. Whether a drag is in progress.
	fn follow<A: 'static>(&self, ui: &mut Ui<A>, y: f32) -> bool {
		let mut s = self.state.borrow_mut();
		let n = s.marks.len();
		let Some(mut p) = s.press.take() else {
			return false;
		};
		let Some(from) = s.marks.iter().position(|m| m.item.id == p.id) else {
			// The held mark was closed under the pointer.
			drop(s);
			self.settle_all(ui);
			return false;
		};
		p.from = from;
		let dy = y - p.y0;
		if !p.lifted {
			if dy.abs() < DRAG_THRESHOLD {
				s.press = Some(p);
				return false;
			}
			p.lifted = true;
			if let Some((node, anim)) = s.settle.take()
				&& ui.contains(node)
			{
				ui.anim_cancel(anim);
			}
			ui.add_class(self.list, "dragging");
			ui.add_class(s.marks[p.from].button, "lifted");
		}
		#[expect(clippy::cast_precision_loss, reason = "a handful of marks")]
		let (from, last) = (p.from as f32, n.saturating_sub(1) as f32);
		p.dy = dy.clamp(-from * p.pitch - OVERDRAG, (last - from) * p.pitch + OVERDRAG);
		#[expect(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			reason = "clamped to 0..n"
		)]
		let to = (from + p.dy / p.pitch).round().clamp(0.0, last) as usize;
		p.to = to;
		for (j, mark) in s.marks.iter().enumerate() {
			let shift = if j == p.from {
				Some(p.dy)
			} else if p.from < j && j <= to {
				Some(-p.pitch)
			} else if to <= j && j < p.from {
				Some(p.pitch)
			} else {
				None
			};
			match shift {
				Some(dy) => {
					ui.set_style_prop(mark.button, "transform", &format!("translateY({dy:.2}px)"));
				},
				None => ui.clear_style_value(mark.button, P::Transform),
			}
		}
		s.press = Some(p);
		true
	}

	/// Ends a drag's sliding: every mark back to its slot, at once.
	fn settle_all<A: 'static>(&self, ui: &mut Ui<A>) {
		let marks: Vec<NodeId> = self.state.borrow().marks.iter().map(|m| m.button).collect();
		ui.remove_class(self.list, "dragging");
		for button in marks {
			ui.remove_class(button, "lifted");
			ui.clear_style_value(button, P::Transform);
		}
	}

	/// Drops the held mark into its slot: the others stop sliding and take
	/// their new places, and the mark springs from where it was let go.
	/// Returns its id and new index when it moved.
	fn drop_mark<A: 'static>(&self, ui: &mut Ui<A>, p: &Press) -> Option<(String, usize)> {
		self.settle_all(ui);
		let from = self
			.state
			.borrow()
			.marks
			.iter()
			.position(|m| m.item.id == p.id)?;
		let to = p.to.min(self.state.borrow().marks.len() - 1);
		let button = self.move_mark(ui, from, to);
		#[expect(clippy::cast_precision_loss, reason = "a handful of marks")]
		let rest = f64::from(p.dy - (to as f32 - from as f32) * p.pitch);
		if !ui.reduced_motion && rest.abs() > 0.5 {
			let anim = spring_animate(ui, button, SETTLE.0, SETTLE.1, Fill::None, |x, _, _| {
				Frame::new().set(P::Transform, format!("translateY({:.2}px)", rest * (1.0 - x)))
			});
			self.state.borrow_mut().settle = Some((button, anim));
		}
		(to != from).then(|| (p.id.clone(), to))
	}

	/// Moves mark `from` to index `to` (state, DOM and the titles whose
	/// shortcut changed). Returns its button.
	fn move_mark<A: 'static>(&self, ui: &mut Ui<A>, from: usize, to: usize) -> NodeId {
		let mut s = self.state.borrow_mut();
		if from == to {
			return s.marks[from].button;
		}
		let mark = s.marks.remove(from);
		let button = mark.button;
		s.marks.insert(to, mark);
		let before = s.marks.get(to + 1).map(|m| m.button);
		ui.insert_before(self.list, button, before);
		let keys = s.keys.clone();
		for (i, mark) in s
			.marks
			.iter_mut()
			.enumerate()
			.take(from.max(to) + 1)
			.skip(from.min(to))
		{
			let item = mark.item.clone();
			paint(ui, mark, &item, i, &keys);
		}
		button
	}
}

/// Asks for the context menu of mark `id` at the pointer.
fn menu<A: HasUi>(app: &mut A, calls: &Calls<A>, id: &str, ev: &mut Event) {
	// Stopped: the app's "press outside closes menus" must not see it.
	ev.prevent();
	ev.stop();
	if let Some(f) = &calls.menu {
		f(app, id, ev.x, ev.y);
	}
}

/// Mounts an empty mark at the end of `list` (`set_items` orders it).
fn create<A: 'static>(ui: &mut Ui<A>, list: NodeId, item: &DockItem) -> Mark {
	let r = ui!(ui, list =>
		<button class="dk" role="tab" aria-selected="false">
			<span ref=sq class="sq" aria-hidden="true"/>
			<i ref=pip class="dk-pip" aria-hidden="true"/>
		</button>
	);
	Mark { item: item.clone(), index: usize::MAX, button: r.root, sq: r.sq, pip: r.pip }
}

/// Paints `item` at position `index` into `mark`: data id, names, the
/// mark's face and its pip.
fn paint<A: 'static>(ui: &mut Ui<A>, mark: &mut Mark, item: &DockItem, index: usize, keys: &str) {
	let named = if item.detail.is_empty() {
		item.name.clone()
	} else {
		format!("{} · {}", item.name, item.detail)
	};
	let title = if keys.is_empty() || index >= 9 {
		named.clone()
	} else {
		format!("{named}  {keys}{}", index + 1)
	};
	ui.set_attr(mark.button, "data-id", item.id.clone());
	ui.set_attr(mark.button, "aria-label", named);
	ui.set_attr(mark.button, "title", title);
	let face_changed = mark.index == usize::MAX
		|| mark.item.name != item.name
		|| mark.item.mark != item.mark
		|| mark.item.icon != item.icon
		|| mark.item.background != item.background;
	if face_changed {
		ui.clear_children(mark.sq);
		ui.toggle_class(mark.sq, "glyph", item.icon.is_some());
		if let Some(icon) = item.icon {
			super::decorative_icon(ui, icon, mark.sq);
		} else {
			let text = item.mark.clone().unwrap_or_else(|| initials(&item.name));
			ui.append_text(mark.sq, &text);
			let bg = item
				.background
				.clone()
				.unwrap_or_else(|| avatar_background(&item.name));
			ui.set_style_prop(mark.sq, "--mk", &bg);
		}
	}
	let (class, text) = match &item.pip {
		DockPip::None => ("", ""),
		DockPip::Attention(t) => ("att", t.as_str()),
		DockPip::Accent(t) => ("acc", t.as_str()),
		DockPip::Live => ("live", ""),
	};
	for c in ["att", "acc", "live"] {
		ui.toggle_class(mark.pip, c, c == class);
	}
	ui.set_text(mark.pip, text);
	mark.item = item.clone();
	mark.index = index;
}

#[cfg(test)]
mod tests {
	use stencil_ui::{Component, HasUi, InputEvent, Modifiers, Pointer, PointerButton, Ui};

	use super::{Dock, DockHandle, DockItem, DockPip};

	/// Minimal app hosting the dock; records the callbacks.
	struct App {
		/// The UI under test.
		ui:    Ui<Self>,
		/// Callbacks received: `select id`, `close id`, `move id to`.
		calls: Vec<String>,
	}

	impl HasUi for App {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	fn items() -> Vec<DockItem> {
		vec![
			DockItem::new("a", "kv-scratch")
				.detail("main · 3 changes")
				.pip(DockPip::Attention("3".into())),
			DockItem::new("b", "stencil")
				.detail("kraken/density · 2 behind")
				.pip(DockPip::Accent("↓2".into())),
			DockItem::new("c", "pi").detail("main"),
			DockItem::new("d", "can.ac")
				.detail("Fetching…")
				.pip(DockPip::Live),
		]
	}

	fn mount() -> (App, DockHandle) {
		let mut app = App { ui: Ui::new(), calls: Vec::new() };
		crate::install(&mut app.ui);
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		let body = app.ui.body();
		let dock = Dock::<App>::new("Repositories")
			.keys("⌘")
			.on_select(|app: &mut App, id| app.calls.push(format!("select {id}")))
			.on_close(|app: &mut App, id| app.calls.push(format!("close {id}")))
			.on_move(|app: &mut App, id, to| app.calls.push(format!("move {id} {to}")));
		let dock = Component::mount(dock, &mut app.ui, body);
		dock.set_items(&mut app.ui, &items(), Some("a"));
		(app, dock)
	}

	fn attr(ui: &Ui<App>, node: stencil_ui::NodeId, name: &str) -> String {
		ui.attr(node, name)
			.and_then(|v| v.text())
			.map_or_else(String::new, |v| v.into_owned())
	}

	fn pointer(app: &mut App, event: InputEvent) {
		Ui::handle_input(app, |app| &mut app.ui, event);
	}

	/// Presses the mark at `from`, drags it `dy` px and releases.
	fn drag(app: &mut App, dock: &DockHandle, from: usize, dy: f32) {
		let button = app.ui.children(dock.list)[from];
		let r = app.ui.rect(button);
		let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
		let mods = Modifiers::default();
		let p = Pointer::MOUSE;
		pointer(app, InputEvent::PointerDown {
			x,
			y,
			button: PointerButton::Primary,
			clicks: 1,
			pointer: p,
			mods,
		});
		for step in 1..=4 {
			#[expect(clippy::cast_precision_loss, reason = "four steps")]
			let y = y + dy * step as f32 / 4.0;
			pointer(app, InputEvent::PointerMove { x, y, pointer: p, mods });
		}
		pointer(app, InputEvent::PointerUp {
			x,
			y: y + dy,
			button: PointerButton::Primary,
			pointer: p,
			mods,
		});
	}

	#[test]
	fn marks_name_their_document_and_shortcut_and_reconcile_by_id() {
		let (mut app, dock) = mount();
		let first = app.ui.children(dock.list)[0];
		assert_eq!(attr(&app.ui, first, "title"), "kv-scratch · main · 3 changes  ⌘1");
		assert_eq!(attr(&app.ui, first, "aria-label"), "kv-scratch · main · 3 changes");
		assert_eq!(attr(&app.ui, first, "aria-selected"), "true");

		// Reordered and one closed: the kept marks are the same nodes, the
		// shortcut in each title follows the new position.
		let mut next = items();
		next.remove(0);
		next.swap(0, 1);
		dock.set_items(&mut app.ui, &next, Some("c"));
		assert_eq!(dock.ids(), ["c", "b", "d"]);
		let kids = app.ui.children(dock.list).to_vec();
		assert!(!kids.contains(&first), "the closed mark left");
		assert_eq!(attr(&app.ui, kids[0], "title"), "pi · main  ⌘1");
		assert_eq!(attr(&app.ui, kids[1], "title"), "stencil · kraken/density · 2 behind  ⌘2");
		assert_eq!(attr(&app.ui, kids[0], "aria-selected"), "true");
		assert_eq!(attr(&app.ui, kids[1], "aria-selected"), "false");
	}

	#[test]
	fn dragging_a_mark_reorders_and_reports_its_new_index_without_selecting() {
		let (mut app, dock) = mount();
		let pitch = {
			let kids = app.ui.children(dock.list).to_vec();
			app.ui.rect(kids[1]).y - app.ui.rect(kids[0]).y
		};
		drag(&mut app, &dock, 0, pitch * 2.2);
		assert_eq!(dock.ids(), ["b", "c", "a", "d"]);
		assert_eq!(app.calls, ["move a 2"]);
		let kids = app.ui.children(dock.list).to_vec();
		assert_eq!(attr(&app.ui, kids[2], "title"), "kv-scratch · main · 3 changes  ⌘3");

		// Past the last slot it stops at the end; a short drag is a click.
		app.calls.clear();
		drag(&mut app, &dock, 1, pitch * 9.0);
		assert_eq!(dock.ids(), ["b", "a", "d", "c"]);
		assert_eq!(app.calls, ["move c 3"]);
		app.calls.clear();
		drag(&mut app, &dock, 0, 2.0);
		assert_eq!(dock.ids(), ["b", "a", "d", "c"]);
		assert_eq!(app.calls, ["select b"]);
	}

	#[test]
	fn middle_click_closes() {
		let (mut app, dock) = mount();
		let button = app.ui.children(dock.list)[1];
		let r = app.ui.rect(button);
		let mods = Modifiers::default();
		let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
		let p = Pointer::MOUSE;
		pointer(&mut app, InputEvent::PointerDown {
			x,
			y,
			button: PointerButton::Auxiliary,
			clicks: 1,
			pointer: p,
			mods,
		});
		pointer(&mut app, InputEvent::PointerUp {
			x,
			y,
			button: PointerButton::Auxiliary,
			pointer: p,
			mods,
		});
		assert_eq!(app.calls, ["close b"]);
	}
}
