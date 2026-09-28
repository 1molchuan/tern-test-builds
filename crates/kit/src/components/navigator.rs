//! The navigator sidebar (`.nv`, Xcode-style): a row of independent toggles
//! for the app's side surfaces (sheets, drawers), the kinds of listed items
//! as an icon tab strip, a filter and a small header for the active kind,
//! the active kind's list and a foot slot. Collapsed, the same toggle and
//! kind buttons become the 56 px icon rail.
//!
//! ```text
//! nav.nv
//! ├─ div.nv-tgs                      button.nv-tg[aria-pressed]×n (i.bg · svg · span.lbl · span.n)
//! ├─ div.nv-kinds[role=tablist]      i.nv-rule · button.nv-kind×n
//! ├─ div.nv-body                     label.nv-filter · div.nv-head · div.nv-list (the slot)
//! ├─ div.nv-foot                     the app's foot
//! └─ button.nv-rfoot                 the foot's rail icon and pip
//! ```
//!
//! Mount it into the shell's `#sidebar` (which becomes `.nv-host`); pass
//! the panel with [`Navigator::follow`] so its left edge rides along when
//! the navigator collapses. [`NavigatorHandle::set_collapsed`] morphs
//! between the two shapes in one spring-driven motion: the toggles' icons
//! and the kind tabs fly from the strip to the rail (FLIP on measured
//! positions) while the toggles' fills reshape around them, labels hand
//! over to pips, the tab hairline shrinks into the rail's separator, the
//! body and foot fade and slide out, and the host's width and the
//! followers' `left` move in lockstep. Expanding replays it backwards.
//! Everything but the host, the followers and the small toggle fills
//! animates `transform`/`opacity` only, and the list keeps its width, so
//! large lists never relayout during the morph. Reduced motion switches
//! instantly.
//!
//! Keys: ←/→ (↑/↓ on the rail), Home/End move between kind tabs; `/` inside
//! the navigator focuses the filter; in the filter Esc clears (then blurs)
//! and ↓ moves to the first row. Apps add global shortcuts with
//! [`NavigatorHandle::focus_filter`] and [`NavigatorHandle::kinds`] and show
//! them through [`NavToggle::keys`] / [`NavKind::keys`] (keycaps in titles).

use std::{cell::RefCell, rc::Rc};

use stencil_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, Handle, HasUi, Key, NodeId, TimerId, Ui,
	anim::{AnimId, Fill},
	css::{Property as P, TimingFunction},
	gfx::Rect,
	ui,
};

use super::{DotState, StatusDot};
use crate::motion::{Frame, Spring, frames, timing};

/// Morph spring stiffness: a calm, nearly critically damped glide.
const STIFFNESS: f64 = 230.0;
/// Morph spring damping.
const DAMPING: f64 = 29.0;
/// How far the body and foot slide while fading (px).
const SLIDE: f64 = 16.0;
/// Keyframe rate of the morph (Hz). The spring's curve is smooth, so linear
/// interpolation between 30 Hz samples is indistinguishable from 60 Hz ones
/// and halves the keyframes the ~40 animated parts parse on the key press.
const MORPH_HZ: f64 = 30.0;

/// The morph spring's positions (0 → 1, a hair of overshoot) at
/// [`MORPH_HZ`] and its duration in ms; the last sample is exactly 1.
fn morph_curve() -> (Vec<f64>, f64) {
	let dt = 1.0 / MORPH_HZ;
	let (mut s, mut t, mut xs) = (Spring::default(), 0.0, vec![0.0]);
	while t < 2.0 && !(t > 0.1 && (s.x - 1.0).abs() < 0.002 && s.v.abs() < 0.03) {
		s.step(1.0, STIFFNESS, DAMPING, dt);
		t += dt;
		xs.push(s.x);
	}
	if let Some(last) = xs.last_mut() {
		*last = 1.0;
	}
	(xs, t * 1000.0)
}

/// A user callback with a key (`on_toggle`, `on_kind`, `on_filter`,
/// `on_action`).
type OnKey<A> = Rc<dyn Fn(&mut A, &str)>;
/// A user callback (`on_expand`).
type OnPlain<A> = Rc<dyn Fn(&mut A)>;

/// One of the app's independent toggles (a sheet or drawer beside the main
/// surface): icon and label on top, a rail button when collapsed.
#[derive(Clone, Debug)]
pub struct NavToggle {
	/// Key passed to `on_toggle`.
	key:   String,
	/// Label.
	label: String,
	/// Icon.
	icon:  Icon,
	/// Shortcut keycaps shown in the title.
	keys:  String,
}

impl NavToggle {
	/// A toggle `key` labelled `label` with icon `icon`.
	pub fn new(key: &str, label: &str, icon: Icon) -> Self {
		Self { key: key.to_owned(), label: label.to_owned(), icon, keys: String::new() }
	}

	/// Shortcut keycaps shown in the title (`label  keys`).
	#[must_use]
	pub fn keys(mut self, keys: &str) -> Self {
		keys.clone_into(&mut self.keys);
		self
	}
}

/// One kind of listed item: an icon tab (a rail button when collapsed) with
/// an optional header action.
#[derive(Clone, Debug)]
pub struct NavKind {
	/// Key passed to `on_kind` / `on_action`.
	key:    String,
	/// Header label and title (`Branches · 12`).
	label:  String,
	/// Tab icon.
	icon:   Icon,
	/// Shortcut keycaps shown in the title.
	keys:   String,
	/// Header action: icon, `aria-label`, `title`.
	action: Option<(Icon, String, String)>,
}

impl NavKind {
	/// A kind `key` labelled `label` with tab icon `icon`.
	pub fn new(key: &str, label: &str, icon: Icon) -> Self {
		Self { key: key.to_owned(), label: label.to_owned(), icon, keys: String::new(), action: None }
	}

	/// Shortcut keycaps shown in the tab's title.
	#[must_use]
	pub fn keys(mut self, keys: &str) -> Self {
		keys.clone_into(&mut self.keys);
		self
	}

	/// The header's action button: icon, `aria-label` and `title` (with its
	/// keycaps, `New branch  ⌘B`).
	#[must_use]
	pub fn action(mut self, icon: Icon, label: &str, title: &str) -> Self {
		self.action = Some((icon, label.to_owned(), title.to_owned()));
		self
	}
}

/// What a toggle shows beside its label (and as a pip on the rail).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToggleMark {
	/// Nothing.
	#[default]
	None,
	/// An attention count (mono `--ink-pen`; a warm pip on the rail).
	Count(usize),
	/// A status dot (running, live).
	Dot(DotState),
}

/// The navigator: toggles, kinds, callbacks and the initial state.
pub struct Navigator<A: 'static> {
	/// The toggles, in order.
	toggles:   Vec<NavToggle>,
	/// The kinds, in order.
	kinds:     Vec<NavKind>,
	/// The initially active kind (default: the first).
	kind:      String,
	/// Starts collapsed.
	collapsed: bool,
	/// Nodes whose `left` follows the host's right edge while morphing.
	follow:    Vec<NodeId>,
	/// The foot's rail icon.
	foot_icon: Icon,
	/// A toggle was clicked.
	on_toggle: Option<OnKey<A>>,
	/// The user picked a kind (tab click or arrow keys).
	on_kind:   Option<OnKey<A>>,
	/// The filter text changed.
	on_filter: Option<OnKey<A>>,
	/// The header action was clicked (with the active kind).
	on_action: Option<OnKey<A>>,
	/// The rail asked to expand (a kind or the foot was clicked on it).
	on_expand: Option<OnPlain<A>>,
}

impl<A: 'static> Default for Navigator<A> {
	fn default() -> Self {
		Self {
			toggles:   Vec::new(),
			kinds:     Vec::new(),
			kind:      String::new(),
			collapsed: false,
			follow:    Vec::new(),
			foot_icon: Icon::Branch,
			on_toggle: None,
			on_kind:   None,
			on_filter: None,
			on_action: None,
			on_expand: None,
		}
	}
}

impl<A: 'static> Navigator<A> {
	/// Appends a toggle.
	#[must_use]
	pub fn toggle(mut self, toggle: NavToggle) -> Self {
		self.toggles.push(toggle);
		self
	}

	/// Appends a kind.
	#[must_use]
	pub fn kind(mut self, kind: NavKind) -> Self {
		self.kinds.push(kind);
		self
	}

	/// Sets the initially active kind.
	#[must_use]
	pub fn active(mut self, key: &str) -> Self {
		key.clone_into(&mut self.kind);
		self
	}

	/// Starts collapsed to the rail.
	#[must_use]
	pub const fn collapsed(mut self, collapsed: bool) -> Self {
		self.collapsed = collapsed;
		self
	}

	/// Moves `node`'s `left` with the host's width while morphing (the
	/// panel beside the sidebar, positioned at `left: var(--side)`).
	#[must_use]
	pub fn follow(mut self, node: NodeId) -> Self {
		self.follow.push(node);
		self
	}

	/// The foot's rail icon (default: branch).
	#[must_use]
	pub const fn foot_icon(mut self, icon: Icon) -> Self {
		self.foot_icon = icon;
		self
	}

	/// Called with the toggle's key when it is clicked; the app flips its
	/// surface and calls [`NavigatorHandle::set_pressed`].
	#[must_use]
	pub fn on_toggle(mut self, f: impl Fn(&mut A, &str) + 'static) -> Self {
		self.on_toggle = Some(Rc::new(f));
		self
	}

	/// Called with the kind's key after the user switched kinds (the
	/// navigator already shows it).
	#[must_use]
	pub fn on_kind(mut self, f: impl Fn(&mut A, &str) + 'static) -> Self {
		self.on_kind = Some(Rc::new(f));
		self
	}

	/// Called with the filter text as it changes (and with `""` when a kind
	/// switch clears it).
	#[must_use]
	pub fn on_filter(mut self, f: impl Fn(&mut A, &str) + 'static) -> Self {
		self.on_filter = Some(Rc::new(f));
		self
	}

	/// Called with the active kind's key when its header action is clicked.
	#[must_use]
	pub fn on_action(mut self, f: impl Fn(&mut A, &str) + 'static) -> Self {
		self.on_action = Some(Rc::new(f));
		self
	}

	/// Called when the rail asks to expand (a kind tab or the foot was
	/// clicked while collapsed); the app persists it and calls
	/// [`NavigatorHandle::set_collapsed`].
	#[must_use]
	pub fn on_expand(mut self, f: impl Fn(&mut A) + 'static) -> Self {
		self.on_expand = Some(Rc::new(f));
		self
	}
}

/// A mounted toggle.
#[derive(Clone, Debug)]
struct ToggleNodes {
	/// Key.
	key:    String,
	/// `button.nv-tg`.
	button: NodeId,
	/// `i.bg`, its fill.
	bg:     NodeId,
	/// Its icon.
	icon:   NodeId,
	/// `span.lbl`.
	label:  NodeId,
	/// `span.pen` (count or dot beside the label).
	pen:    NodeId,
	/// `span.n` (rail pip).
	pip:    NodeId,
	/// Pressed.
	on:     bool,
	/// The mark shown.
	mark:   ToggleMark,
}

/// A mounted kind tab.
#[derive(Clone, Debug)]
struct KindNodes {
	/// Key.
	key:    String,
	/// Label.
	label:  String,
	/// Keycaps for the title.
	keys:   String,
	/// Header action.
	action: Option<(Icon, String, String)>,
	/// `button.nv-kind`.
	button: NodeId,
	/// `i.bar` (active underline).
	bar:    NodeId,
	/// `span.n` (rail pip).
	pip:    NodeId,
	/// Item count.
	count:  usize,
}

/// Mutable navigator state shared by the handle and its event handlers.
#[derive(Debug)]
struct State {
	/// The host (`#sidebar`).
	host:      NodeId,
	/// Nodes whose `left` follows the host.
	follow:    Vec<NodeId>,
	/// Toggles.
	toggles:   Vec<ToggleNodes>,
	/// Kind tabs.
	kinds:     Vec<KindNodes>,
	/// Active kind index.
	kind:      usize,
	/// Collapsed to the rail.
	collapsed: bool,
	/// Idle header (`set_idle`).
	idle:      Option<(String, usize)>,
	/// The foot's rail icon.
	foot_icon: Icon,
	/// Running morph animations.
	anims:     Vec<AnimId>,
	/// The morph's cleanup timer.
	timer:     Option<TimerId>,
}

/// A mounted [`Navigator`]. Cheap to clone (shared state).
#[derive(Clone, Debug)]
pub struct NavigatorHandle {
	/// `nav.nv`.
	pub root:  NodeId,
	/// The filter `<input>`.
	pub input: NodeId,
	/// `div.nv-list`: the active kind's rows go here.
	pub list:  NodeId,
	/// `div.nv-foot`: the app's foot.
	pub foot:  NodeId,
	/// `div.nv-kinds`.
	strip:     NodeId,
	/// `i.nv-rule`.
	rule:      NodeId,
	/// `div.nv-body`.
	body:      NodeId,
	/// `label.nv-filter`.
	filter:    NodeId,
	/// `.nv-head span.lbl`.
	head:      NodeId,
	/// `.nv-head span.n`.
	count:     NodeId,
	/// `.nv-head button.nv-act`.
	act:       NodeId,
	/// `button.nv-rfoot`.
	rfoot:     NodeId,
	/// Its pip.
	rfoot_pip: NodeId,
	/// Shared state.
	state:     Rc<RefCell<State>>,
}

impl Handle for NavigatorHandle {
	fn root(&self) -> NodeId {
		self.root
	}

	fn slot(&self) -> NodeId {
		self.list
	}
}

/// Callbacks shared by the handlers.
struct Calls<A: 'static> {
	/// See [`Navigator::on_toggle`].
	toggle: Option<OnKey<A>>,
	/// See [`Navigator::on_kind`].
	kind:   Option<OnKey<A>>,
	/// See [`Navigator::on_filter`].
	filter: Option<OnKey<A>>,
	/// See [`Navigator::on_action`].
	action: Option<OnKey<A>>,
	/// See [`Navigator::on_expand`].
	expand: Option<OnPlain<A>>,
}

impl<A: HasUi> Component<A> for Navigator<A> {
	type Handle = NavigatorHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> NavigatorHandle {
		ui.add_class(parent, "nv-host");
		let r = ui!(ui, parent =>
			<nav class="nv" aria-label="Navigator">
				<div ref=toggles class="nv-tgs"/>
				<div ref=strip class="nv-kinds" role="tablist" aria-label="Kinds">
					<i ref=rule class="nv-rule" aria-hidden="true"/>
				</div>
				<div ref=body class="nv-body">
					<label ref=filter class="nv-filter">
						<i:funnel/>
						<input ref=input autocomplete="off" spellcheck="false"/>
						<button ref=clear class="x" aria-label="Clear filter" title="Clear filter  esc"><i:x/></button>
					</label>
					<div class="nv-head">
						<span ref=head class="lbl"/>
						<span ref=count class="n"/>
						<button ref=act class="icon-btn nv-act"/>
					</div>
					<div ref=list class="nv-list" role="tabpanel"/>
				</div>
				<div ref=foot class="nv-foot"/>
				<button ref=rfoot class="nv-rfoot">
					<span ref=rfoot_pip class="n"/>
				</button>
			</nav>
		);
		let foot_svg = super::decorative_icon(ui, self.foot_icon, r.rfoot);
		ui.insert_before(r.rfoot, foot_svg, Some(r.rfoot_pip));

		let mut toggles = Vec::with_capacity(self.toggles.len());
		for t in &self.toggles {
			let b = ui!(ui, r.toggles =>
				<button ref=button class="nv-tg" aria-pressed="false" aria-label={t.label.clone()} data-t={t.key.clone()} title={titled(&t.label, &t.keys)}>
					<i ref=bg class="bg" aria-hidden="true"/>
					<span ref=label class="lbl"><span class="t">{t.label.clone()}</span><span ref=pen class="pen"/></span>
					<span ref=pip class="n"/>
				</button>
			);
			let icon = super::decorative_icon(ui, t.icon, b.button);
			ui.insert_before(b.button, icon, Some(b.label));
			toggles.push(ToggleNodes {
				key: t.key.clone(),
				button: b.button,
				bg: b.bg,
				icon,
				label: b.label,
				pen: b.pen,
				pip: b.pip,
				on: false,
				mark: ToggleMark::None,
			});
		}
		let mut kinds = Vec::with_capacity(self.kinds.len());
		for k in &self.kinds {
			let b = ui!(ui, r.strip =>
				<button ref=button class="nv-kind" role="tab" aria-selected="false" aria-label={k.label.clone()} data-k={k.key.clone()}>
					<i ref=bar class="bar" aria-hidden="true"/>
					<span ref=pip class="n"/>
				</button>
			);
			let icon = super::decorative_icon(ui, k.icon, b.button);
			ui.insert_before(b.button, icon, Some(b.bar));
			kinds.push(KindNodes {
				key:    k.key.clone(),
				label:  k.label.clone(),
				keys:   k.keys.clone(),
				action: k.action.clone(),
				button: b.button,
				bar:    b.bar,
				pip:    b.pip,
				count:  0,
			});
		}
		let kind = kinds.iter().position(|k| k.key == self.kind).unwrap_or(0);
		let handle = NavigatorHandle {
			root:      r.root,
			input:     r.input,
			list:      r.list,
			foot:      r.foot,
			strip:     r.strip,
			rule:      r.rule,
			body:      r.body,
			filter:    r.filter,
			head:      r.head,
			count:     r.count,
			act:       r.act,
			rfoot:     r.rfoot,
			rfoot_pip: r.rfoot_pip,
			state:     Rc::new(RefCell::new(State {
				host: parent,
				follow: self.follow,
				toggles,
				kinds,
				kind: usize::MAX,
				collapsed: false,
				idle: None,
				foot_icon: self.foot_icon,
				anims: Vec::new(),
				timer: None,
			})),
		};
		let calls = Rc::new(Calls {
			toggle: self.on_toggle,
			kind:   self.on_kind,
			filter: self.on_filter,
			action: self.on_action,
			expand: self.on_expand,
		});
		handle.wire(ui, &calls, r.clear);
		let (key, n) = {
			let s = handle.state.borrow();
			(s.kinds.get(kind).map(|k| k.key.clone()), s.kinds.len())
		};
		if let Some(key) = key {
			handle.show_kind(ui, kind, &key);
		}
		for i in 0..n {
			handle.refresh_kind(ui, i);
		}
		handle.apply(ui, self.collapsed);
		handle
	}
}

/// `label  keys` (house-style title with keycaps), or `label`.
fn titled(label: &str, keys: &str) -> String {
	if keys.is_empty() {
		label.to_owned()
	} else {
		format!("{label}  {keys}")
	}
}

/// A pip's text: the count, capped at `99+`.
fn pip_text(n: usize) -> String {
	if n > 99 {
		String::from("99+")
	} else {
		n.to_string()
	}
}

/// `a → b` at `x`.
fn lerp(a: f32, b: f32, x: f64) -> f64 {
	f64::from(a) + (f64::from(b) - f64::from(a)) * x
}

/// `x` mapped from `from..to` onto `0..1`, clamped.
fn ramp(x: f64, from: f64, to: f64) -> f64 {
	((x - from) / (to - from)).clamp(0.0, 1.0)
}

/// CSS px.
fn px(v: f64) -> String {
	format!("{v:.2}px")
}

/// `translate(x, y)` in px.
fn translate(x: f64, y: f64) -> String {
	format!("translate({},{})", px(x), px(y))
}

/// A rect's centre.
fn centre(r: Rect) -> (f64, f64) {
	(f64::from(r.x + r.w / 2.0), f64::from(r.y + r.h / 2.0))
}

/// A toggle's parts, measured.
#[derive(Clone, Copy)]
struct ToggleSnap {
	/// The button.
	button: Rect,
	/// Its fill.
	bg:     Rect,
	/// Its icon.
	icon:   Rect,
	/// Its label.
	label:  Rect,
	/// Its rail pip.
	pip:    Rect,
}

/// Where the shared parts are, measured before and after a morph switches
/// layouts.
struct Snap {
	/// Host width.
	host:   f32,
	/// Followers' `left` (viewport x).
	follow: Vec<f32>,
	/// Toggles.
	toggle: Vec<ToggleSnap>,
	/// Kind tabs.
	kind:   Vec<Rect>,
	/// `.nv-rule`.
	rule:   Rect,
	/// `.nv-body`.
	body:   Rect,
	/// The foot's leading icon (the first `.ico` in the slot).
	lead:   Option<Rect>,
	/// `.nv-rfoot`.
	rfoot:  Rect,
}

impl NavigatorHandle {
	/// Attaches the navigator's handlers.
	fn wire<A: HasUi>(&self, ui: &mut Ui<A>, calls: &Rc<Calls<A>>, clear: NodeId) {
		let (toggles, kinds) = {
			let s = self.state.borrow();
			(
				s.toggles
					.iter()
					.map(|t| (t.button, t.key.clone()))
					.collect::<Vec<_>>(),
				s.kinds.iter().map(|k| k.button).collect::<Vec<_>>(),
			)
		};
		for (button, key) in toggles {
			let calls = Rc::clone(calls);
			ui.on(button, EventKind::Click, move |app: &mut A, _| {
				if let Some(f) = &calls.toggle {
					f(app, &key);
				}
			});
		}
		for (i, button) in kinds.into_iter().enumerate() {
			let (h, calls) = (self.clone(), Rc::clone(calls));
			ui.on(button, EventKind::Click, move |app: &mut A, _| h.pick(app, &calls, i, false));
		}
		let (h, c) = (self.clone(), Rc::clone(calls));
		ui.on(self.strip, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
			let (n, at) = {
				let s = h.state.borrow();
				(s.kinds.len(), s.kind)
			};
			if n == 0 {
				return;
			}
			let to = match ev.key {
				Some(Key::Left | Key::Up) => (at + n - 1) % n,
				Some(Key::Right | Key::Down) => (at + 1) % n,
				Some(Key::Home) => 0,
				Some(Key::End) => n - 1,
				_ => return,
			};
			h.pick(app, &c, to, true);
			ev.prevent();
			ev.stop();
		});
		let (h, c) = (self.clone(), Rc::clone(calls));
		ui.on(self.input, EventKind::Input, move |app: &mut A, ev: &mut Event| {
			let text = app.ui().input_value(ev.target).to_owned();
			app.ui().toggle_class(h.filter, "has", !text.is_empty());
			if let Some(f) = &c.filter {
				f(app, &text);
			}
		});
		let (h, c) = (self.clone(), Rc::clone(calls));
		ui.on(self.input, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| match ev.key {
			Some(Key::Escape) => {
				if app.ui().input_value(h.input).is_empty() {
					app.ui().blur();
				} else {
					h.clear(app, &c);
				}
				ev.prevent();
				ev.stop();
			},
			Some(Key::Down) => {
				let first = app.ui().children(h.list).first().copied();
				if let Some(first) = first {
					app.ui().focus(first);
				}
				ev.prevent();
				ev.stop();
			},
			_ => {},
		});
		let (h, c) = (self.clone(), Rc::clone(calls));
		ui.on(clear, EventKind::Click, move |app: &mut A, ev: &mut Event| {
			h.clear(app, &c);
			let input = h.input;
			app.ui().focus(input);
			ev.prevent();
		});
		let (h, c) = (self.clone(), Rc::clone(calls));
		ui.on(self.act, EventKind::Click, move |app: &mut A, _| {
			let key = {
				let s = h.state.borrow();
				s.kinds.get(s.kind).map(|k| k.key.clone())
			};
			if let (Some(key), Some(f)) = (key, &c.action) {
				f(app, &key);
			}
		});
		let c = Rc::clone(calls);
		ui.on(self.rfoot, EventKind::Click, move |app: &mut A, _| {
			if let Some(f) = &c.expand {
				f(app);
			}
		});
		let h = self.clone();
		ui.on(self.root, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
			if ev.key == Some(Key::Char('/'))
				&& !ev.mods.meta
				&& !ev.mods.ctrl
				&& app.ui().closest(ev.target, "input,textarea").is_none()
			{
				h.focus_filter(app.ui());
				ev.prevent();
				ev.stop();
			}
		});
	}

	/// The user picked kind `i`: shows it (clearing the filter), optionally
	/// focuses its tab, tells the app, and on the rail asks to expand.
	fn pick<A: HasUi>(&self, app: &mut A, calls: &Calls<A>, i: usize, focus: bool) {
		let (key, button, collapsed, changed) = {
			let s = self.state.borrow();
			let Some(k) = s.kinds.get(i) else {
				return;
			};
			(k.key.clone(), k.button, s.collapsed, s.kind != i)
		};
		let had_filter = !app.ui().input_value(self.input).is_empty();
		if changed {
			self.show_kind(app.ui(), i, &key);
		}
		if focus {
			app.ui().focus(button);
		}
		if changed
			&& had_filter
			&& let Some(f) = &calls.filter
		{
			f(app, "");
		}
		if let Some(f) = &calls.kind {
			f(app, &key);
		}
		if collapsed && let Some(f) = &calls.expand {
			f(app);
		}
	}

	/// Empties the filter and tells the app.
	fn clear<A: HasUi>(&self, app: &mut A, calls: &Calls<A>) {
		let (input, filter) = (self.input, self.filter);
		app.ui().set_input_value(input, "");
		app.ui().remove_class(filter, "has");
		if let Some(f) = &calls.filter {
			f(app, "");
		}
	}

	/// Shows kind `i`: tab state, header, action, placeholder; clears the
	/// filter when the kind changed.
	fn show_kind<A: 'static>(&self, ui: &mut Ui<A>, i: usize, key: &str) {
		let mut s = self.state.borrow_mut();
		let changed = s.kind != i;
		s.kind = i;
		for k in &s.kinds {
			let on = k.key == key;
			ui.toggle_class(k.button, "on", on);
			ui.set_attr(k.button, "aria-selected", if on { "true" } else { "false" });
		}
		let Some(k) = s.kinds.get(i) else {
			return;
		};
		if s.idle.is_none() {
			ui.set_text(self.head, &k.label);
			ui.set_text(self.count, &k.count.to_string());
		}
		ui.set_attr(self.input, "placeholder", format!("Filter {}", k.label.to_lowercase()));
		ui.clear_children(self.act);
		if let Some((icon, label, title)) = &k.action {
			super::decorative_icon(ui, *icon, self.act);
			ui.set_attr(self.act, "aria-label", label.clone());
			ui.set_attr(self.act, "title", title.clone());
			ui.remove_class(self.act, "gone");
		} else {
			ui.remove_attr(self.act, "aria-label");
			ui.remove_attr(self.act, "title");
			ui.add_class(self.act, "gone");
		}
		if changed {
			ui.set_input_value(self.input, "");
			ui.remove_class(self.filter, "has");
		}
	}

	/// Syncs kind `i`'s title, empty state and rail pip with its count.
	fn refresh_kind<A: 'static>(&self, ui: &mut Ui<A>, i: usize) {
		let s = self.state.borrow();
		let Some(k) = s.kinds.get(i) else {
			return;
		};
		let what = if k.count == 0 {
			String::from("none")
		} else {
			k.count.to_string()
		};
		ui.set_attr(k.button, "title", titled(&format!("{} · {what}", k.label), &k.keys));
		ui.toggle_class(k.button, "none", k.count == 0);
		let text = if k.count == 0 {
			String::new()
		} else {
			pip_text(k.count)
		};
		if ui.text_content(k.pip) != text {
			ui.set_text(k.pip, &text);
		}
		ui.toggle_class(k.pip, "has", k.count > 0);
		if i == s.kind && s.idle.is_none() {
			let n = k.count.to_string();
			if ui.text_content(self.count) != n {
				ui.set_text(self.count, &n);
			}
		}
	}

	/// The active kind's key.
	pub fn kind(&self) -> String {
		let s = self.state.borrow();
		s.kinds
			.get(s.kind)
			.map_or_else(String::new, |k| k.key.clone())
	}

	/// The kinds' keys in order (for shortcuts that pick one).
	pub fn kinds(&self) -> Vec<String> {
		self
			.state
			.borrow()
			.kinds
			.iter()
			.map(|k| k.key.clone())
			.collect()
	}

	/// Shows kind `key` (no callback); switching kinds clears the filter.
	pub fn set_kind<A: 'static>(&self, ui: &mut Ui<A>, key: &str) {
		let (at, current) = {
			let s = self.state.borrow();
			(s.kinds.iter().position(|k| k.key == key), s.kind)
		};
		if let Some(i) = at.filter(|&i| i != current) {
			self.show_kind(ui, i, key);
		}
	}

	/// Sets kind `key`'s item count: the header count, the tab's title
	/// (`Remotes · none`) and dimming, and its rail pip.
	pub fn set_count<A: 'static>(&self, ui: &mut Ui<A>, key: &str, n: usize) {
		let at = {
			let mut s = self.state.borrow_mut();
			let at = s.kinds.iter().position(|k| k.key == key);
			match at.and_then(|i| s.kinds.get_mut(i)) {
				Some(k) if k.count != n => k.count = n,
				_ => return,
			}
			at
		};
		if let Some(i) = at {
			self.refresh_kind(ui, i);
		}
	}

	/// Presses or releases toggle `key` (`.on`, `aria-pressed`).
	pub fn set_pressed<A: 'static>(&self, ui: &mut Ui<A>, key: &str, on: bool) {
		let mut s = self.state.borrow_mut();
		let Some(t) = s.toggles.iter_mut().find(|t| t.key == key) else {
			return;
		};
		if t.on == on {
			return;
		}
		t.on = on;
		ui.toggle_class(t.button, "on", on);
		ui.set_attr(t.button, "aria-pressed", if on { "true" } else { "false" });
	}

	/// Sets toggle `key`'s mark: an attention count or a status dot beside
	/// the label, a pip on the rail.
	pub fn set_toggle_mark<A: 'static>(&self, ui: &mut Ui<A>, key: &str, mark: ToggleMark) {
		let mut s = self.state.borrow_mut();
		let Some(t) = s.toggles.iter_mut().find(|t| t.key == key) else {
			return;
		};
		if t.mark == mark {
			return;
		}
		t.mark = mark;
		ui.clear_children(t.pen);
		ui.clear_children(t.pip);
		ui.remove_class(t.pip, "live");
		ui.remove_class(t.pip, "done");
		match mark {
			ToggleMark::None => {},
			ToggleMark::Count(n) => {
				ui.set_text(t.pen, &pip_text(n));
				ui.set_text(t.pip, &pip_text(n));
			},
			ToggleMark::Dot(state) => {
				Component::<A>::mount(StatusDot::new(state), ui, t.pen);
				match state {
					DotState::Live => ui.add_class(t.pip, "live"),
					DotState::Done => ui.add_class(t.pip, "done"),
					DotState::Idle => {},
				}
			},
		}
		ui.toggle_class(t.pen, "has", mark != ToggleMark::None);
		ui.toggle_class(t.pip, "has", mark != ToggleMark::None);
		ui.toggle_class(t.pip, "dot", matches!(mark, ToggleMark::Dot(_)));
	}

	/// Shows `title` and `n` in the header instead of the active kind, with
	/// the toggles, kinds and filter disabled (a screen without items, such
	/// as a welcome page listing recent places); `None` restores the kind.
	pub fn set_idle<A: 'static>(&self, ui: &mut Ui<A>, idle: Option<(&str, usize)>) {
		let next = idle.map(|(t, n)| (t.to_owned(), n));
		let mut s = self.state.borrow_mut();
		if s.idle == next {
			return;
		}
		s.idle = next;
		ui.toggle_class(self.root, "idle", s.idle.is_some());
		for b in s
			.toggles
			.iter()
			.map(|t| t.button)
			.chain(s.kinds.iter().map(|k| k.button))
		{
			ui.set_attr(b, "disabled", s.idle.is_some());
		}
		let (label, n) = match (&s.idle, s.kinds.get(s.kind)) {
			(Some((t, n)), _) => (t.clone(), *n),
			(None, Some(k)) => (k.label.clone(), k.count),
			(None, None) => (String::new(), 0),
		};
		ui.set_text(self.head, &label);
		ui.set_text(self.count, &n.to_string());
	}

	/// Sets the foot's rail button: its icon, title and pip (empty: none;
	/// `warm` tints it `--ink-pen`).
	pub fn set_foot_mark<A: 'static>(
		&self,
		ui: &mut Ui<A>,
		icon: Icon,
		title: &str,
		pip: &str,
		warm: bool,
	) {
		let mut s = self.state.borrow_mut();
		if s.foot_icon != icon {
			s.foot_icon = icon;
			let old = ui
				.children(self.rfoot)
				.first()
				.copied()
				.filter(|&n| n != self.rfoot_pip);
			if let Some(old) = old {
				ui.remove(old);
			}
			let svg = super::decorative_icon(ui, icon, self.rfoot);
			ui.insert_before(self.rfoot, svg, Some(self.rfoot_pip));
		}
		ui.set_attr(self.rfoot, "title", title.to_owned());
		ui.set_attr(self.rfoot, "aria-label", title.to_owned());
		if ui.text_content(self.rfoot_pip) != pip {
			ui.set_text(self.rfoot_pip, pip);
		}
		ui.toggle_class(self.rfoot_pip, "has", !pip.is_empty());
		ui.toggle_class(self.rfoot_pip, "warm", warm);
	}

	/// Focuses the filter (the app expands a collapsed navigator first).
	pub fn focus_filter<A: 'static>(&self, ui: &mut Ui<A>) {
		ui.focus(self.input);
	}

	/// The filter text.
	pub fn filter<'a, A: 'static>(&self, ui: &'a Ui<A>) -> &'a str {
		ui.input_value(self.input)
	}

	/// Whether the navigator is collapsed to the rail.
	pub fn is_collapsed(&self) -> bool {
		self.state.borrow().collapsed
	}

	/// Collapses to the rail or expands; with `animate` (and motion
	/// allowed) as one morph, else instantly. No-op when already there.
	pub fn set_collapsed<A: HasUi>(&self, ui: &mut Ui<A>, collapsed: bool, animate: bool) {
		if self.state.borrow().collapsed == collapsed {
			return;
		}
		if animate && !ui.reduced_motion {
			self.morph(ui, collapsed);
		} else {
			self.settle(ui);
			ui.clear_style_value(self.body, P::Height);
			self.apply(ui, collapsed);
		}
	}

	/// Switches the shape's classes (no motion).
	fn apply<A: 'static>(&self, ui: &mut Ui<A>, collapsed: bool) {
		let host = {
			let mut s = self.state.borrow_mut();
			s.collapsed = collapsed;
			s.host
		};
		ui.toggle_class(self.root, "rail", collapsed);
		let html = ui.root();
		ui.toggle_class(html, "nv-rail", collapsed);
		ui.toggle_class(host, "rail", collapsed);
		ui.set_attr(
			self.strip,
			"aria-orientation",
			if collapsed { "vertical" } else { "horizontal" },
		);
	}

	/// Cancels a running morph (its parts jump to their resting layout).
	fn settle<A: 'static>(&self, ui: &mut Ui<A>) {
		let (anims, timer) = {
			let mut s = self.state.borrow_mut();
			(std::mem::take(&mut s.anims), s.timer.take())
		};
		for id in anims {
			ui.anim_cancel(id);
		}
		if let Some(t) = timer {
			ui.cancel_timer(t);
		}
		ui.remove_class(self.root, "morph");
	}

	/// Measures the shared parts.
	fn snap<A: 'static>(&self, ui: &mut Ui<A>) -> Snap {
		let (host, follow, toggles, kinds) = {
			let s = self.state.borrow();
			(
				s.host,
				s.follow.clone(),
				s.toggles
					.iter()
					.map(|t| [t.button, t.bg, t.icon, t.label, t.pip])
					.collect::<Vec<_>>(),
				s.kinds.iter().map(|k| k.button).collect::<Vec<_>>(),
			)
		};
		let lead = first_icon(ui, self.foot);
		Snap {
			host:   ui.rect(host).w,
			follow: follow.iter().map(|&n| ui.rect(n).x).collect(),
			toggle: toggles
				.iter()
				.map(|&[button, bg, icon, label, pip]| ToggleSnap {
					button: ui.rect(button),
					bg:     ui.rect(bg),
					icon:   ui.rect(icon),
					label:  ui.rect(label),
					pip:    ui.rect(pip),
				})
				.collect(),
			kind:   kinds.iter().map(|&n| ui.rect(n)).collect(),
			rule:   ui.rect(self.rule),
			body:   ui.rect(self.body),
			lead:   lead.map(|n| ui.rect(n)),
			rfoot:  ui.rect(self.rfoot),
		}
	}

	/// The collapse/expand morph: measure, switch, measure, then spring
	/// every shared part from where it was to where it rests.
	#[expect(clippy::too_many_lines, reason = "one choreography, part by part")]
	fn morph<A: HasUi>(&self, ui: &mut Ui<A>, collapsed: bool) {
		let a = self.snap(ui);
		self.settle(ui);
		ui.add_class(self.root, "morph");
		// On the rail the body keeps the height it had, so the rows in view
		// stay the ones that fade out.
		if collapsed {
			ui.set_style_prop(self.body, "height", &px(f64::from(a.body.h)));
		} else {
			ui.clear_style_value(self.body, P::Height);
		}
		self.apply(ui, collapsed);
		let b = self.snap(ui);
		let (host, follow, toggles, kinds, active) = {
			let s = self.state.borrow();
			(s.host, s.follow.clone(), s.toggles.clone(), s.kinds.clone(), s.kind)
		};
		// The strip and rail layouts: `a` is the strip when collapsing.
		let (strip, rail) = if collapsed { (&a, &b) } else { (&b, &a) };
		let (curve, ms) = morph_curve();
		let mut anims = Vec::new();
		let mut run = |ui: &mut Ui<A>, node: NodeId, f: &dyn Fn(f64) -> Frame| {
			let keys = frames(curve.iter().map(|&x| f(x)));
			anims.push(ui.animate(node, keys, timing(ms, TimingFunction::Linear, Fill::None)));
		};
		// `x` runs 0 → 1 from the old shape to the new one (overshooting a
		// hair). The choreography is written against `r`, how far along the
		// way to the rail things are, so expanding replays collapsing
		// backwards: first the list, filter and labels leave (r 0 → .3),
		// then the rail's pips arrive (r .3 → .8).
		let r = move |x: f64| if collapsed { x } else { 1.0 - x };
		let rail_in = move |x: f64| ramp(r(x), 0.3, 0.8);
		let strip_in = move |x: f64| 1.0 - ramp(r(x), 0.0, 0.3);
		// Buttons move across with the width (so the panel's edge never
		// clips them) but vertically trail it on the way to the rail (and
		// lead it on the way back): they stay clear of the list while it is
		// still visible, and the path curves instead of cutting across.
		let ease_out = |x: f64| {
			let c = x.min(1.0);
			1.0 - (1.0 - c).powf(1.6) + (x - c)
		};
		// Vertical progress toward the rail.
		let vr = move |x: f64| 1.0 - ease_out(1.0 - r(x));
		// A point on its way: horizontal progress `r`, vertical `vr`.
		let at = move |s: (f64, f64), t: (f64, f64), x: f64| {
			(s.0 + (t.0 - s.0) * r(x), s.1 + (t.1 - s.1) * vr(x))
		};

		run(ui, host, &|x| Frame::new().set(P::Width, px(lerp(a.host, b.host, x))));
		for (i, &node) in follow.iter().enumerate() {
			let (from, to) = (a.follow[i], b.follow[i]);
			run(ui, node, &|x| Frame::new().set(P::Left, px(lerp(from, to, x))));
		}
		// Toggles: the icon flies from its place beside the label to the
		// rail button's centre; the label and pen ride along beside it while
		// fading, the rail pip rides at its rail offset; the fill reshapes
		// around the icon (in the resting button's coordinates).
		for (i, t) in toggles.iter().enumerate() {
			let (ts, tr, tb) = (strip.toggle[i], rail.toggle[i], b.toggle[i]);
			let (is, ir, ib) = (centre(ts.icon), centre(tr.icon), centre(tb.icon));
			let icon_at = move |x: f64| at(is, ir, x);
			run(ui, t.icon, &|x| {
				let p = icon_at(x);
				Frame::new().set(P::Transform, translate(p.0 - ib.0, p.1 - ib.1))
			});
			// Riders keep their offset from the icon in the layout they are
			// seen in (the label on the strip, the pip on the rail).
			let rider = |seen: Rect, icon_seen: (f64, f64), rest: Rect| {
				let off = (f64::from(seen.x) - icon_seen.0, f64::from(seen.y) - icon_seen.1);
				move |x: f64| {
					let p = icon_at(x);
					(p.0 + off.0 - f64::from(rest.x), p.1 + off.1 - f64::from(rest.y))
				}
			};
			let label_to = rider(ts.label, is, tb.label);
			run(ui, t.label, &|x| {
				let (dx, dy) = label_to(x);
				Frame::new()
					.set(P::Opacity, format!("{:.3}", strip_in(x)))
					.set(P::Transform, translate(dx, dy))
			});
			if t.mark != ToggleMark::None {
				let pip_to = rider(tr.pip, ir, tb.pip);
				run(ui, t.pip, &|x| {
					let (dx, dy) = pip_to(x);
					Frame::new()
						.set(P::Opacity, format!("{:.3}", rail_in(x)))
						.set(P::Transform, translate(dx, dy))
				});
			}
			let o = (f64::from(tb.button.x), f64::from(tb.button.y));
			let (s0, s1) = (
				(f64::from(ts.bg.x), f64::from(ts.bg.y)),
				(f64::from(ts.bg.x + ts.bg.w), f64::from(ts.bg.y + ts.bg.h)),
			);
			let (r0, r1) = (
				(f64::from(tr.bg.x), f64::from(tr.bg.y)),
				(f64::from(tr.bg.x + tr.bg.w), f64::from(tr.bg.y + tr.bg.h)),
			);
			// A released toggle's fill is a quiet hairline on the strip and
			// nothing on the rail.
			let pressed = t.on;
			run(ui, t.bg, &|x| {
				let (p0, p1) = (at(s0, r0, x), at(s1, r1, x));
				let f = Frame::new()
					.set(P::Left, px(p0.0 - o.0))
					.set(P::Top, px(p0.1 - o.1))
					.set(P::Width, px(p1.0 - p0.0))
					.set(P::Height, px(p1.1 - p0.1));
				if pressed {
					f
				} else {
					f.set(P::Opacity, format!("{:.3}", 1.0 - ramp(r(x), 0.0, 0.6)))
				}
			});
		}
		for (i, k) in kinds.iter().enumerate() {
			let (cs, cr, cb) = (centre(strip.kind[i]), centre(rail.kind[i]), centre(b.kind[i]));
			run(ui, k.button, &|x| {
				let p = at(cs, cr, x);
				let f = Frame::new().set(P::Transform, translate(p.0 - cb.0, p.1 - cb.1));
				if i == active {
					f.set(P::BackgroundColor, format!("rgba(var(--accent-rgb),{:.3})", 0.1 * rail_in(x)))
				} else {
					f
				}
			});
			if i == active {
				run(ui, k.bar, &|x| Frame::new().set(P::Opacity, format!("{:.3}", strip_in(x))));
			}
			if k.count > 0 {
				run(ui, k.pip, &|x| {
					let o = rail_in(x);
					Frame::new()
						.set(P::Opacity, format!("{o:.3}"))
						.set(P::Transform, format!("scale({:.3})", 0.6 + 0.4 * o))
				});
			}
		}
		// The tab hairline shrinks into the rail's separator (and back):
		// a 1 px line, so scaling it is invisible.
		let (rs, rr, rb) = (strip.rule, rail.rule, b.rule);
		run(ui, self.rule, &|x| {
			let (p0, p1) = (
				at((f64::from(rs.x), f64::from(rs.y)), (f64::from(rr.x), f64::from(rr.y)), x),
				at((f64::from(rs.x + rs.w), 0.0), (f64::from(rr.x + rr.w), 0.0), x),
			);
			let sx = if rb.w > 0.0 {
				(p1.0 - p0.0) / f64::from(rb.w)
			} else {
				1.0
			};
			Frame::new()
				.set(P::Opacity, format!("{:.3}", 0.66 + 0.34 * r(x).clamp(0.0, 1.0)))
				.set(
					P::Transform,
					format!(
						"{} scale({sx:.4},1)",
						translate(p0.0 - f64::from(rb.x), p0.1 - f64::from(rb.y))
					),
				)
		});
		// The body leaves from where it was (or arrives where it rests),
		// sliding toward the rail as it fades; the list keeps its width.
		let (bx, by) = if collapsed {
			(f64::from(a.body.x - b.body.x), f64::from(a.body.y - b.body.y))
		} else {
			(0.0, 0.0)
		};
		run(ui, self.body, &|x| {
			Frame::new()
				.set(P::Opacity, format!("{:.3}", strip_in(x)))
				.set(P::Transform, translate(bx - SLIDE * ramp(r(x), 0.0, 0.5), by))
		});
		run(ui, self.foot, &|x| Frame::new().set(P::Opacity, format!("{:.3}", strip_in(x))));
		// The foot's rail icon takes over from the foot's leading icon (its
		// pip only shows away from the foot's text).
		let (fx, fy) = strip.lead.map_or((0.0, 0.0), |l| {
			let (cl, cr) = (centre(l), centre(b.rfoot));
			(cl.0 - cr.0, cl.1 - cr.1)
		});
		run(ui, self.rfoot, &|x| {
			let t = 1.0 - r(x);
			Frame::new()
				.set(P::Opacity, format!("{:.3}", ramp(r(x), 0.0, 0.3)))
				.set(P::Transform, translate(fx * t, fy * t))
		});
		run(ui, self.rfoot_pip, &|x| {
			let o = rail_in(x);
			Frame::new()
				.set(P::Opacity, format!("{o:.3}"))
				.set(P::Transform, format!("scale({:.3})", 0.6 + 0.4 * o))
		});

		let h = self.clone();
		let timer = ui.after(ms, move |app: &mut A| {
			let root = h.root;
			let mut s = h.state.borrow_mut();
			s.anims.clear();
			s.timer = None;
			drop(s);
			app.ui().remove_class(root, "morph");
		});
		let mut s = self.state.borrow_mut();
		s.anims = anims;
		s.timer = Some(timer);
	}
}

/// The first `.ico` under `node` (depth first).
fn first_icon<A: 'static>(ui: &Ui<A>, node: NodeId) -> Option<NodeId> {
	for &child in ui.children(node) {
		if ui.has_class(child, "ico") {
			return Some(child);
		}
		if let Some(found) = first_icon(ui, child) {
			return Some(found);
		}
	}
	None
}

#[cfg(test)]
mod tests {
	use stencil_icons::Icon;
	use stencil_ui::{Component, HasUi, Ui};

	use super::{NavKind, NavToggle, Navigator};

	/// Minimal app hosting the navigator.
	struct App {
		/// The UI under test.
		ui: Ui<Self>,
	}

	impl HasUi for App {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	fn mount(ui: &mut Ui<App>) -> super::NavigatorHandle {
		let body = ui.body();
		let nav = Navigator::<App>::default()
			.toggle(NavToggle::new("changes", "Changes", Icon::Diff))
			.toggle(NavToggle::new("terminal", "Terminal", Icon::Terminal))
			.kind(
				NavKind::new("branches", "Branches", Icon::Branch)
					.keys("1")
					.action(Icon::Plus, "New branch", "New branch  ⌘B"),
			)
			.kind(NavKind::new("remotes", "Remotes", Icon::Globe).keys("2"))
			.active("remotes");
		Component::mount(nav, ui, body)
	}

	fn attr(ui: &Ui<App>, node: stencil_ui::NodeId, name: &str) -> String {
		ui.attr(node, name)
			.and_then(|v| v.text())
			.map_or_else(String::new, |v| v.into_owned())
	}

	#[test]
	fn kind_titles_name_empty_kinds_and_the_header_follows_the_active_kind() {
		let mut ui = Ui::<App>::new();
		let h = mount(&mut ui);
		let tabs: Vec<_> = h.state.borrow().kinds.iter().map(|k| k.button).collect();
		assert_eq!(h.kind(), "remotes");
		assert_eq!(attr(&ui, tabs[1], "title"), "Remotes · none  2");
		assert!(ui.has_class(tabs[1], "none"));
		assert_eq!(attr(&ui, h.input, "placeholder"), "Filter remotes");
		assert!(ui.has_class(h.act, "gone"), "remotes have no action");

		h.set_count(&mut ui, "branches", 12);
		h.set_kind(&mut ui, "branches");
		assert_eq!(attr(&ui, tabs[0], "title"), "Branches · 12  1");
		assert_eq!(attr(&ui, tabs[0], "aria-selected"), "true");
		assert_eq!(attr(&ui, tabs[1], "aria-selected"), "false");
		assert_eq!(ui.text_content(h.head), "Branches");
		assert_eq!(ui.text_content(h.count), "12");
		assert_eq!(attr(&ui, h.act, "title"), "New branch  ⌘B");
	}

	#[test]
	fn toggles_press_independently() {
		let mut ui = Ui::<App>::new();
		let h = mount(&mut ui);
		let buttons: Vec<_> = h.state.borrow().toggles.iter().map(|t| t.button).collect();
		h.set_pressed(&mut ui, "changes", true);
		h.set_pressed(&mut ui, "terminal", true);
		assert_eq!(attr(&ui, buttons[0], "aria-pressed"), "true");
		assert_eq!(attr(&ui, buttons[1], "aria-pressed"), "true", "pressing one keeps the other");
		h.set_pressed(&mut ui, "changes", false);
		assert_eq!(attr(&ui, buttons[0], "aria-pressed"), "false");
		assert_eq!(attr(&ui, buttons[1], "aria-pressed"), "true");
	}

	#[test]
	fn switching_kinds_clears_the_filter() {
		let mut ui = Ui::<App>::new();
		let h = mount(&mut ui);
		ui.set_input_value(h.input, "fix");
		h.set_kind(&mut ui, "remotes");
		assert_eq!(h.filter(&ui), "fix", "same kind keeps the filter");
		h.set_kind(&mut ui, "branches");
		assert_eq!(h.filter(&ui), "");
	}

	#[test]
	fn collapsing_without_motion_switches_the_shape_at_once() {
		let mut ui = Ui::<App>::new();
		let h = mount(&mut ui);
		h.set_collapsed(&mut ui, true, false);
		assert!(h.is_collapsed());
		assert!(ui.has_class(h.root, "rail"));
		let html = ui.root();
		assert!(ui.has_class(html, "nv-rail"), "the shell's --side follows the rail");
		assert!(!ui.has_class(h.root, "morph"), "no morph without motion");
		h.set_collapsed(&mut ui, false, false);
		assert!(!ui.has_class(html, "nv-rail"));
		assert!(!h.is_collapsed());
	}
}
