//! The phone sheet: the one bottom sheet every phone surface opens
//! (`.ps-sheet`, `styles/phone-sheet.css`).
//!
//! It rises over a dimming scrim on the sheet material (the modal glass
//! floating, turning opaque as it rises to Large), a grabber at its top and a
//! header under it: an optional lead (an icon), the title with a line under it,
//! and Done (or Cancel, leading). It rests at one of two [`Detent`]s:
//! **Large**, just under the top bar, edge to edge, or **Medium**, a little
//! over half the window, floating inset, where the body doesn't scroll and a
//! drag up grows it instead. A sheet
//! offering Medium whose page is shorter than that fits it: it floats at its
//! page's height, its one detent, as a menu does. A finger on the grabber or
//! the header (or the body at Medium, or down from the body's top at Large)
//! moves it 1:1, rubber banding past its top detent; let go, it lands on the
//! detent its throw would reach
//! on a smooth spring from the release velocity, or closes when it went
//! [`DISMISS`] of its height below its lowest detent or was flicked down
//! from there. Crossing a detent while dragging taps an impact haptic.
//! Done, Cancel, the scrim and Esc (Android's Back) close it; the exit takes
//! about half the entrance.
//!
//! A sheet pushes pages ([`push`]): the header's Back names the page under
//! it, and Esc pops one before it closes. Its body is built from
//! `.ps-section` headings over `.ps-group`s of [`Row`]s (44 or 56 px: icon,
//! label, value, chevron or switch, destructive tone), a `.ps-tiles` grid of
//! [`Tile`]s, a [`stepper`], and a `.ps-foot` holding one white
//! [`primary`] pill. It is a `role=dialog` that keeps the keyboard inside
//! and gives it back on closing; a window that shrinks under it (the
//! software keyboard) re-measures its detents ([`sync`]).
//!
//! [`undo_toast`] puts an Undo toast at the bottom, over a terminal's key
//! row or a chat's composer.

use std::{cell::Cell, rc::Rc};

use serde_json::{Value, json};
use stencil_i18n::tr;
use stencil_kit::{
	ToastLevel,
	motion::{
		Frame, Spring, SpringAnimation, SpringCallbacks, SpringRun,
		fling::{VelocityTracker, project, rubber_band},
	},
};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, EventKind, Key, NodeId, PointerButton, Ui,
	anim::Fill,
	css::{Property as P, TransformFn},
	ui,
};

use super::{
	Tern, menus, palette, softkeys, stage,
	touch::{self, Haptic},
};

/// How far a press travels up or down before it drags the sheet (px).
const SLOP: f32 = 6.0;
/// The Medium detent's height, as a share of the window's.
const MEDIUM: f32 = 0.55;
/// The lowest Medium detent (px).
const MEDIUM_MIN: f32 = 300.0;
/// How far under Large Medium must sit to be a detent of its own (px): a
/// short window (the keyboard up) keeps Large only.
const DISTINCT: f32 = 48.0;
/// How far below its lowest detent a released sheet must be, as a share of
/// its height there, to close.
const DISMISS: f32 = 0.3;
/// A release this fast downward (px/s) below the lowest detent closes it.
const FLICK: f32 = 1000.0;
/// How far below its place a closed sheet waits, past its height (px): clear
/// of its shadow.
const OUT_PAD: f32 = 24.0;
/// How far a sheet at its lowest detent floats in from the window's sides and
/// foot (px); phone.css `--ph-sheet-inset`.
const FLOAT_INSET: f32 = 8.0;
/// A floating sheet's corner radius (px); phone.css `--ph-sheet-r`.
const FLOAT_R: f32 = 20.0;
/// A sheet's top corners at Large, where it runs edge to edge (px); phone.css
/// `--ph-sheet-top-r`.
const TOP_R: f32 = 12.0;
/// How long the exit spring takes (s): about half the entrance.
const EXIT: f64 = 0.25;
/// How far a pushed page slides in, as a share of the window's width.
const PUSH: f32 = 0.3;
/// Room left between an Undo toast and the key row or composer under it
/// (px).
const TOAST_GAP: f32 = 10.0;

/// Where a sheet rests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Detent {
	/// A little over half the window; the body doesn't scroll.
	Medium,
	/// Just under the top bar.
	#[default]
	Large,
}

/// How a sheet's header offers to close it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dismiss {
	/// Done at its trailing end: the sheet's changes already apply.
	#[default]
	Done,
	/// Cancel at its leading end: closing drops what it was asking for.
	Cancel,
}

/// What runs once, after a close or a motion ends.
type Then = Box<dyn FnOnce(&mut Tern)>;
/// What a press on a row or tile does.
type Tap = Rc<dyn Fn(&mut Tern)>;
/// What flipping a row's switch does, with the new state.
type Flip = Rc<dyn Fn(&mut Tern, bool)>;

/// What a sheet opens as ([`open`]).
pub struct Spec {
	/// The header's title (also its accessible name).
	title:    String,
	/// The line under the title.
	sub:      Option<String>,
	/// Done or Cancel.
	dismiss:  Dismiss,
	/// Where it opens.
	detent:   Detent,
	/// Whether it offers Medium.
	medium:   bool,
	/// A class for the consumer's own styles.
	class:    Option<&'static str>,
	/// Runs once it closes, however it closes.
	on_close: Option<Then>,
}

impl Spec {
	/// A sheet titled `title` with Done, opening at Large, offering Medium.
	pub fn new(title: impl Into<String>) -> Self {
		Self {
			title:    title.into(),
			sub:      None,
			dismiss:  Dismiss::Done,
			detent:   Detent::Large,
			medium:   true,
			class:    None,
			on_close: None,
		}
	}

	/// The line under the title.
	#[expect(
		clippy::should_implement_trait,
		reason = "a builder setter for the subtitle, not subtraction"
	)]
	pub fn sub(mut self, sub: impl Into<String>) -> Self {
		self.sub = Some(sub.into());
		self
	}

	/// Done or Cancel.
	pub const fn dismiss(mut self, dismiss: Dismiss) -> Self {
		self.dismiss = dismiss;
		self
	}

	/// Opens at `detent`.
	pub const fn at(mut self, detent: Detent) -> Self {
		self.detent = detent;
		self
	}

	/// Offers Large only.
	pub const fn large_only(mut self) -> Self {
		self.medium = false;
		self.detent = Detent::Large;
		self
	}

	/// Adds `class` to `.ps-sheet`.
	pub const fn class(mut self, class: &'static str) -> Self {
		self.class = Some(class);
		self
	}

	/// Runs `f` once the sheet closes, however it closes.
	pub fn on_close(mut self, f: impl FnOnce(&mut Tern) + 'static) -> Self {
		self.on_close = Some(Box::new(f));
		self
	}
}

/// The parts of an open sheet its builder fills.
#[derive(Clone, Copy, Debug)]
pub struct Parts {
	/// `.ps-sheet`.
	pub root:  NodeId,
	/// `.ps-start`, the header's leading slot (Cancel, Back, the lead): a
	/// sheet's own leading buttons go first in it.
	pub start: NodeId,
	/// `.ps-end`, the header's trailing slot: a sheet's own trailing
	/// buttons go before Done in it. The title stays centered between the
	/// two slots however wide either is.
	pub end:   NodeId,
	/// `.ps-lead`, before the title: an icon (it hides while empty).
	pub lead:  NodeId,
	/// Done, the trailing slot's last child (hidden for a Cancel sheet).
	pub done:  NodeId,
	/// The first page (`.ps-page`), in the scrolling body.
	pub page:  NodeId,
	/// `.ps-foot`, for one [`primary`] pill (it shows once filled).
	pub foot:  NodeId,
}

/// The open sheet, if any (a field of the app).
#[derive(Default)]
pub struct PhoneSheet {
	/// The sheet that shows.
	open:    Option<Open>,
	/// A closed one still leaving: its root and scrim.
	leaving: Option<(NodeId, NodeId)>,
}

/// An open sheet.
struct Open {
	/// `.ps-sheet`.
	root:     NodeId,
	/// `.ps-scrim`.
	scrim:    NodeId,
	/// The header's parts.
	head:     Head,
	/// `.ps-body`, the scroller.
	body:     NodeId,
	/// `.ps-foot`.
	foot:     NodeId,
	/// Its pages, the shown one last.
	pages:    Vec<Page>,
	/// Done or Cancel.
	dismiss:  Dismiss,
	/// Whether it offers Medium.
	medium:   bool,
	/// The detent it rests at, or is landing on.
	detent:   Detent,
	/// Where it is: its offset below Large (px).
	at:       f32,
	/// Its detents' offsets.
	geom:     Geom,
	/// What had focus before it opened.
	prev:     Option<NodeId>,
	/// Whether the user was typing as it opened ([`softkeys::engaged`]): a
	/// chat's composer spread over the keyboard, else folded.
	typing:   bool,
	/// Runs once it closes.
	on_close: Option<Then>,
	/// A press that may become a drag.
	press:    Option<Press>,
	/// A drag moving it.
	drag:     Option<Drag>,
	/// The springs moving it: the sheet, its foot and the scrim.
	runs:     Vec<SpringRun>,
}

/// The header's parts.
#[derive(Clone, Copy)]
struct Head {
	/// Cancel.
	cancel: NodeId,
	/// Back, in a pushed page.
	back:   NodeId,
	/// Back's label: the page under.
	back_t: NodeId,
	/// The title.
	title:  NodeId,
	/// The line under it.
	sub:    NodeId,
}

/// A page of the sheet.
struct Page {
	/// `.ps-page`.
	node:   NodeId,
	/// Its title.
	title:  String,
	/// The line under it.
	sub:    Option<String>,
	/// The body's scroll when another page covered it.
	scroll: f32,
	/// Runs when it pops or the sheet closes.
	leave:  Option<Then>,
}

/// A press on the sheet that may become a drag.
#[derive(Clone, Copy)]
struct Press {
	/// Where, x.
	x:    f32,
	/// Where, y.
	y:    f32,
	/// In the body (not the grabber or header): only a drag up at Medium or
	/// down from its top moves the sheet.
	body: bool,
}

/// A drag moving the sheet.
struct Drag {
	/// The pointer's y at the press.
	y0:      f32,
	/// The sheet's offset then.
	from:    f32,
	/// The sheet's offset now.
	at:      f32,
	/// The pointer's recent samples, for the release velocity.
	tracker: VelocityTracker,
}

/// A sheet's detents in the window as it was measured: offsets below Large
/// (the sheet's laid-out place), in px.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Geom {
	/// The window's width.
	vw:      f32,
	/// The window's height.
	vh:      f32,
	/// The sheet's height at Large.
	h:       f32,
	/// The height its shown page asks for: header, page and foot.
	content: f32,
	/// Medium's offset, where it has room.
	medium:  Option<f32>,
	/// The page fits under Medium: the sheet floats at its height, Medium
	/// its one detent (Large lands there too).
	fit:     bool,
}

impl Geom {
	/// The detents of a sheet `h` px tall whose page asks for `content` px,
	/// in a window `vw` × `vh` px; `medium`: whether it offers Medium.
	fn of(vw: f32, vh: f32, h: f32, content: f32, medium: bool) -> Self {
		let room = (vh * MEDIUM).max(MEDIUM_MIN);
		let fits = content <= room;
		let shown = if fits { content } else { room };
		let medium = (medium && h - shown >= DISTINCT).then_some(h - shown);
		Self { vw, vh, h, content, medium, fit: fits && medium.is_some() }
	}

	/// How tall the sheet shows at Medium (all of it where it has none).
	fn shown(self) -> f32 {
		self.h - self.low()
	}

	/// Whether `other` puts the detents where these are, to half a pixel.
	fn same_detents(self, other: Self) -> bool {
		let medium = match (self.medium, other.medium) {
			(Some(a), Some(b)) => (a - b).abs() < 0.5,
			(a, b) => a.is_none() && b.is_none(),
		};
		medium && self.fit == other.fit && (self.h - other.h).abs() < 0.5
	}

	/// Detent `d`'s offset (Large's where Medium has no room, Medium's for
	/// a sheet that fits it).
	fn offset(self, d: Detent) -> f32 {
		match d {
			Detent::Large => self.top(),
			Detent::Medium => self.medium.unwrap_or(0.0),
		}
	}

	/// The highest detent's offset: Large's, or Medium's for a sheet that
	/// fits it.
	fn top(self) -> f32 {
		if self.fit { self.low() } else { 0.0 }
	}

	/// Whether the sheet at detent `d` floats short of the top (inset with
	/// round corners: `.ps-mid`).
	fn floats(self, d: Detent) -> bool {
		self.medium.is_some() && (self.fit || d == Detent::Medium)
	}

	/// The lowest detent's offset.
	fn low(self) -> f32 {
		self.medium.unwrap_or(0.0)
	}

	/// The offset of a sheet out of sight.
	fn out(self) -> f32 {
		self.h + OUT_PAD
	}

	/// The detents' offsets.
	fn detents(self) -> impl Iterator<Item = f32> {
		(!self.fit).then_some(0.0).into_iter().chain(self.medium)
	}

	/// The scrim's opacity with the sheet at `at`: full down to the lowest
	/// detent, fading out on the way out.
	fn shade(self, at: f32) -> f32 {
		let low = self.low();
		(1.0 - (at - low) / (self.out() - low).max(1.0)).clamp(0.0, 1.0)
	}

	/// The foot's offset with the sheet at `at`: it stays at the window's
	/// foot down to the lowest detent, then leaves with the sheet.
	fn foot(self, at: f32) -> f32 {
		-at.clamp(0.0, self.low())
	}

	/// How far the sheet at `at` has risen from its lowest detent (0: it
	/// floats there, inset with round corners) to Large (1: edge to edge). A
	/// sheet with Large only stands at 1, one that fits Medium at 0.
	fn rise(self, at: f32) -> f32 {
		match self.medium {
			Some(_) if self.fit => 0.0,
			Some(m) if m > 0.0 => 1.0 - (at / m).clamp(0.0, 1.0),
			_ => 1.0,
		}
	}

	/// The sheet's scale with it at `at`: narrower by its float inset on
	/// either side short of Large, growing to its full width as it rises
	/// (about its top center, phone-sheet.css `transform-origin`).
	fn scale(self, at: f32) -> f32 {
		let inset = FLOAT_INSET * (1.0 - self.rise(at));
		1.0 - 2.0 * inset / self.vw.max(1.0)
	}

	/// The sheet's `transform` with it at `at`: its offset below Large and
	/// [`Self::scale`].
	fn transform(self, at: f32) -> String {
		format!("translateY({at:.2}px) scale({:.4})", self.scale(at))
	}

	/// The sheet's `clip-path` with it at `at`, in its own (unscaled) px:
	/// what it overhangs its visible foot by cut off, that foot the window's
	/// less the float inset (down to the lowest detent, then leaving with
	/// the sheet), its corners going from Large's square-bottomed top ones to
	/// the floating sheet's all round as it sinks; none at Large.
	fn clip(self, at: f32) -> String {
		let sink = 1.0 - self.rise(at);
		let s = self.scale(at);
		let foot = self.vh - FLOAT_INSET * sink + (at - self.low()).max(0.0);
		let bottom = self.vh - self.h + at + self.h * s;
		let cut = (bottom - foot) / s;
		if cut < 0.5 && sink < 0.01 {
			return "none".to_owned();
		}
		let top = (TOP_R + (FLOAT_R - TOP_R) * sink) / s;
		let low = FLOAT_R * sink / s;
		format!(
			"inset(0 0 {:.2}px 0 round {top:.2}px {top:.2}px {low:.2}px {low:.2}px)",
			cut.max(0.0)
		)
	}

	/// Where a sheet let go at `at` moving `v` px/s (down positive) lands:
	/// closed (`None`) past [`DISMISS`] of its height below the lowest
	/// detent or flicked down from below it, else the detent nearest where
	/// its throw would coast.
	fn land(self, at: f32, v: f32) -> Option<Detent> {
		let low = self.low();
		if at > low + DISMISS * (self.h - low).max(1.0) || (v > FLICK && at > low) {
			return None;
		}
		let to = project(f64::from(at), f64::from(v)) as f32;
		Some(match self.medium {
			Some(_) if self.fit => Detent::Medium,
			Some(m) if (to - m).abs() < to.abs() => Detent::Medium,
			_ => Detent::Large,
		})
	}
}

/// Opens a sheet as `spec` says, `build` filling its parts; a sheet already
/// open goes at once. Phone shell only; the drawer, menus and the palette
/// close.
pub fn open(app: &mut Tern, spec: Spec, build: impl FnOnce(&mut Tern, Parts)) {
	if !super::phone::on(app) {
		return;
	}
	teardown(app);
	menus::close(app);
	palette::close(app);
	super::phone::close(app);
	let prev = app.ui.focused();
	let typing = softkeys::engaged(app);
	let Spec { title, sub, dismiss, detent, medium, class, on_close } = spec;
	let ui = &mut app.ui;
	let body = ui.body();
	let scrim = ui!(ui, body =>
		<div class="ps-scrim" aria-hidden="true" on:click={|app: &mut Tern, _| close(app)}/>
	)
	.root;
	let r = ui!(ui, body =>
		<section class="ps-sheet" role="dialog" aria-modal="true" aria-labelledby="ps-title"
			tabindex="-1" on:keydown={key} on:pointerdown={down} on:pointermove={moved}
			on:pointerup={up} on:pointercancel={cancelled}>
			<div class="ps-grab" aria-hidden="true"><span class="ps-grabber"/></div>
			<header class="ps-head">
				<span ref=start class="ps-side ps-start">
					<button ref=cancel class="ps-cancel" type="button" hidden
						on:click={|app: &mut Tern, _| close(app)}>{tr!("phone.sheet.cancel")}</button>
					<button ref=back class="ps-back" type="button" hidden
						on:click={|app: &mut Tern, _| {
							pop(app);
						}}>
						<i:back/><span ref=back_t class="ps-back-t"/>
					</button>
					<span ref=lead class="ps-lead" aria-hidden="true"/>
				</span>
				<span class="ps-titles">
					<h2 ref=title id="ps-title" class="ps-title"/>
					<span ref=sub class="ps-sub" hidden/>
				</span>
				<span ref=end class="ps-side ps-end">
					<button ref=done class="ps-done" type="button"
						on:click={|app: &mut Tern, _| close(app)}>{tr!("phone.sheet.done")}</button>
				</span>
			</header>
			<div ref=scroller class="ps-body" on:wheel={wheel}>
				<div ref=page class="ps-page"/>
			</div>
			<footer ref=foot class="ps-foot" hidden/>
		</section>
	);
	if let Some(class) = class {
		ui.add_class(r.root, class);
	}
	ui.observe_size(r.page, |app: &mut Tern, _, _| refit(app));
	ui.set_attr(r.done, "hidden", dismiss == Dismiss::Cancel);
	stencil_kit::focus::contain(ui, r.root);
	let parts = Parts {
		root:  r.root,
		start: r.start,
		end:   r.end,
		lead:  r.lead,
		done:  r.done,
		page:  r.page,
		foot:  r.foot,
	};
	let head =
		Head { cancel: r.cancel, back: r.back, back_t: r.back_t, title: r.title, sub: r.sub };
	let o = Open {
		root: r.root,
		scrim,
		head,
		body: r.scroller,
		foot: r.foot,
		pages: vec![Page { node: r.page, title, sub, scroll: 0.0, leave: None }],
		dismiss,
		medium,
		detent,
		at: 0.0,
		geom: Geom::default(),
		prev,
		typing,
		on_close,
		press: None,
		drag: None,
		runs: Vec::new(),
	};
	show_head(ui, &o);
	app.phone_ui.sheet.open = Some(o);
	build(app, parts);
	let ui = &mut app.ui;
	let footed = !ui.children(parts.foot).is_empty();
	ui.set_attr(parts.foot, "hidden", !footed);
	ui.toggle_class(parts.root, "has-foot", footed);
	measure(app);
	let Some(o) = app.phone_ui.sheet.open.as_mut() else {
		return;
	};
	// It rises from below the window's foot.
	o.at = o.geom.out();
	let nodes = (o.root, o.foot, o.scrim);
	place(&mut app.ui, nodes, o.geom, o.at);
	app.ui.focus(parts.root);
	settle(app, Some(detent), 0.0);
}

/// Whether a sheet is open.
pub const fn is_open(app: &Tern) -> bool {
	app.phone_ui.sheet.open.is_some()
}

/// Closes the open sheet: its pages' and its own close actions run, the
/// keyboard goes back to what had it, and it slides out of sight.
pub fn close(app: &mut Tern) {
	leave(app, 0.0);
}

/// Esc, Android's Back: pops a pushed page, else closes the sheet; whether
/// a sheet was open.
pub fn escape(app: &mut Tern) -> bool {
	if !is_open(app) {
		return false;
	}
	if !pop(app) {
		close(app);
	}
	true
}

/// Moves the open sheet to `detent` on a smooth spring.
pub fn set_detent(app: &mut Tern, detent: Detent) {
	let Some(o) = app.phone_ui.sheet.open.as_ref() else {
		return;
	};
	if o.detent == detent && o.runs.is_empty() && o.at == o.geom.offset(detent) {
		return;
	}
	settle(app, Some(detent), 0.0);
}

/// Pushes a page titled `title` over the shown one, `build` filling it; the
/// header's Back names the page under it, and the sheet grows to Large.
pub fn push(app: &mut Tern, title: impl Into<String>, build: impl FnOnce(&mut Tern, NodeId)) {
	let Some(o) = app.phone_ui.sheet.open.as_mut() else {
		return;
	};
	let ui = &mut app.ui;
	let body = o.body;
	if let Some(top) = o.pages.last_mut() {
		top.scroll = ui.node(body).scroll[1];
		ui.set_attr(top.node, "hidden", true);
	}
	let page = ui!(ui, body => <div class="ps-page"/>).root;
	ui.set_scroll(body, 0.0, 0.0);
	o.pages.push(Page {
		node:   page,
		title:  title.into(),
		sub:    None,
		scroll: 0.0,
		leave:  None,
	});
	show_head(ui, o);
	slide(ui, page, PUSH);
	ui.observe_size(page, |app: &mut Tern, _, _| refit(app));
	build(app, page);
	measure(app);
	set_detent(app, Detent::Large);
}

/// The shown page changed size (a list that loaded, a page pushed or
/// popped): re-measures the detents, and moves the sheet on a spring when
/// they moved (a sheet that fits Medium follows its page's height).
fn refit(app: &mut Tern) {
	let Some(o) = app.phone_ui.sheet.open.as_ref() else {
		return;
	};
	if o.drag.is_some() {
		return;
	}
	let was = o.geom;
	measure(app);
	let Some(o) = app.phone_ui.sheet.open.as_ref() else {
		return;
	};
	if !o.geom.same_detents(was) {
		let detent = o.detent;
		settle(app, Some(detent), 0.0);
	}
}

/// Runs `f` when the shown page pops or the sheet closes (a page's draft
/// applying as you leave it).
pub fn on_leave(app: &mut Tern, f: impl FnOnce(&mut Tern) + 'static) {
	if let Some(top) = app
		.phone_ui
		.sheet
		.open
		.as_mut()
		.and_then(|o| o.pages.last_mut())
	{
		top.leave = Some(Box::new(f));
	}
}

/// Retitles the shown page: its title and the line under it (a count or
/// a place that changed while it shows).
pub fn retitle(app: &mut Tern, title: impl Into<String>, sub: Option<String>) {
	let Some(o) = app.phone_ui.sheet.open.as_mut() else {
		return;
	};
	if let Some(top) = o.pages.last_mut() {
		top.title = title.into();
		top.sub = sub;
	}
	show_head(&mut app.ui, o);
}

/// How many pages the open sheet shows stacked (none while closed).
pub fn depth(app: &Tern) -> usize {
	app.phone_ui
		.sheet
		.open
		.as_ref()
		.map_or(0, |o| o.pages.len())
}

/// Pops the shown page back to the one under it; false at the first page.
pub fn pop(app: &mut Tern) -> bool {
	let Some(o) = app.phone_ui.sheet.open.as_mut() else {
		return false;
	};
	if o.pages.len() < 2 {
		return false;
	}
	let Some(mut gone) = o.pages.pop() else {
		return false;
	};
	let ui = &mut app.ui;
	ui.remove(gone.node);
	if let Some(top) = o.pages.last() {
		ui.remove_attr(top.node, "hidden");
		ui.set_scroll(o.body, 0.0, top.scroll);
		slide(ui, top.node, -PUSH / 2.0);
	}
	show_head(ui, o);
	if let Some(f) = gone.leave.take() {
		f(app);
	}
	// The page shown again kept its size while hidden: no observer tells it.
	refit(app);
	true
}

/// Follows the window: a sheet goes with the phone shell, and re-measures
/// its detents when the window's height changes (the keyboard), a field
/// typing in it taking Large.
pub fn sync(app: &mut Tern) {
	let Some(o) = app.phone_ui.sheet.open.as_ref() else {
		return;
	};
	if !super::phone::on(app) {
		teardown(app);
		return;
	}
	if o.drag.is_some() || app.ui.viewport.h == o.geom.vh {
		return;
	}
	let root = o.root;
	measure(app);
	let typing = app
		.ui
		.focused()
		.filter(|&f| f == root || app.ui.ancestors(f).any(|a| a == root))
		.and_then(|f| app.ui.closest(f, "input, textarea, [contenteditable]"))
		.is_some();
	let Some(o) = app.phone_ui.sheet.open.as_mut() else {
		return;
	};
	if typing {
		o.detent = Detent::Large;
	}
	stop(&mut app.ui, o);
	o.at = o.geom.offset(o.detent);
	app.ui
		.toggle_class(o.root, "ps-mid", o.geom.floats(o.detent));
	place(&mut app.ui, (o.root, o.foot, o.scrim), o.geom, o.at);
}

/// What the open sheet shows (automation state).
pub fn state(app: &Tern) -> Value {
	app.phone_ui.sheet.open.as_ref().map_or(Value::Null, |o| {
		json!({
			"detent": match o.detent {
				Detent::Medium => "medium",
				Detent::Large => "large",
			},
			"pages": o.pages.iter().map(|p| p.title.as_str()).collect::<Vec<_>>(),
			"dragging": o.drag.is_some(),
		})
	})
}

/// Shows the header for the shown page: its title and line, Back naming
/// the page under it (Cancel gives way to it), the lead only on the first.
fn show_head(ui: &mut Ui<Tern>, o: &Open) {
	let n = o.pages.len();
	let Some(top) = o.pages.last() else {
		return;
	};
	let h = o.head;
	ui.set_text(h.title, &top.title);
	ui.set_text(h.sub, top.sub.as_deref().unwrap_or_default());
	ui.set_attr(h.sub, "hidden", top.sub.is_none());
	let pushed = n > 1;
	ui.toggle_class(o.root, "ps-pushed", pushed);
	ui.set_attr(h.back, "hidden", !pushed);
	ui.set_attr(h.cancel, "hidden", pushed || o.dismiss != Dismiss::Cancel);
	if let Some(under) = pushed.then(|| &o.pages[n - 2]) {
		ui.set_text(h.back_t, &under.title);
		ui.set_attr(h.back, "aria-label", tr!("phone.sheet.back_to", page = &under.title));
	}
}

/// Slides page `page` in from `share` of the window's width on a smooth
/// spring, fading in.
fn slide(ui: &mut Ui<Tern>, page: NodeId, share: f32) {
	let from = f64::from(ui.viewport.w * share);
	SpringAnimation::smooth().run(
		ui,
		page,
		Fill::None,
		move |x, _, _| {
			Frame::new()
				.set(P::Transform, format!("translateX({:.2}px)", from * (1.0 - x)))
				.set(P::Opacity, format!("{:.3}", x.clamp(0.0, 1.0)))
		},
		SpringCallbacks::default(),
	);
}

/// Measures the open sheet's detents in the window as it is, and tells the
/// sheets Medium's height (`--ps-mid` on the root, px).
fn measure(app: &mut Tern) {
	let Some(o) = app.phone_ui.sheet.open.as_mut() else {
		return;
	};
	let (vw, vh) = (app.ui.viewport.w, app.ui.viewport.h);
	let ui = &mut app.ui;
	// Laid out, untransformed: the sheet's height at Large, and what it asks
	// for: the sheet less the body's room plus the page, or its header over
	// a foot that holds more (Carly's conversation docks in the foot).
	ui.rect(o.root);
	let h = ui.box_size(o.root).h;
	let page = o.pages.last().map_or(o.body, |p| p.node);
	let paged = h - ui.content_size(o.body).h + ui.box_size(page).h;
	let footed = h - ui.client_size(o.body).h + ui.box_size(o.foot).h;
	let content = paged.max(footed);
	let was = o.geom.shown();
	o.geom = Geom::of(vw, vh, h, content, o.medium);
	let shown = o.geom.shown();
	if (shown - was).abs() >= 0.5 {
		let html = ui.root();
		ui.style(html)
			.var("--ps-mid", format!("{shown}px").as_str());
	}
}

/// Puts the sheet (`nodes`: it, its foot and the scrim) at offset `at`, and
/// tells it how far that has risen (`--ps-rise`, [`Geom::rise`]: its glass
/// turns opaque on the way to Large, phone-sheet.css).
fn place(ui: &mut Ui<Tern>, (root, foot, scrim): (NodeId, NodeId, NodeId), geom: Geom, at: f32) {
	ui.style(root)
		.text(P::Transform, &geom.transform(at))
		.text(P::ClipPath, &geom.clip(at))
		.var("--ps-rise", geom.rise(at));
	ui.style(foot)
		.set(P::Transform, TransformFn::translate_y(geom.foot(at)));
	ui.style(scrim).set(P::Opacity, geom.shade(at));
}

/// Stops the springs moving the sheet where they are.
fn stop(ui: &mut Ui<Tern>, o: &mut Open) {
	if let Some(run) = o.runs.first() {
		o.at = run.sample(ui).x as f32;
	}
	for mut run in o.runs.drain(..) {
		run.cancel(ui);
	}
}

/// Springs the open sheet from where it is, moving `v` px/s, to `to` (a
/// detent), on a smooth spring.
fn settle(app: &mut Tern, to: Option<Detent>, v: f32) {
	let Some(o) = app.phone_ui.sheet.open.as_mut() else {
		return;
	};
	let Some(detent) = to else {
		return;
	};
	stop(&mut app.ui, o);
	let geom = o.geom;
	let from = o.at;
	o.detent = detent;
	o.at = geom.offset(detent);
	app.ui.toggle_class(o.root, "ps-mid", geom.floats(detent));
	let nodes = (o.root, o.foot, o.scrim);
	o.runs = spring(&mut app.ui, nodes, geom, from, v, o.at, SpringAnimation::smooth(), None);
}

/// Runs the springs moving the sheet (`nodes`) from `from` at `v` px/s to
/// `to`, its final place written first so it stays once they end; `then`
/// runs when the sheet's spring settles. None with nothing to move (`then`
/// runs at once).
fn spring(
	ui: &mut Ui<Tern>,
	nodes: (NodeId, NodeId, NodeId),
	geom: Geom,
	from: f32,
	v: f32,
	to: f32,
	track: SpringAnimation,
	then: Option<Then>,
) -> Vec<SpringRun> {
	place(ui, nodes, geom, to);
	if (from - to).abs() < 0.5 {
		if let Some(then) = then {
			ui.after(0.0, then);
		}
		return Vec::new();
	}
	let track = track.from_state(Spring { x: f64::from(from), v: f64::from(v) }, f64::from(to));
	let (root, foot, scrim) = nodes;
	let callbacks =
		then.map_or_else(SpringCallbacks::default, |then| SpringCallbacks::default().settled(then));
	let sheet = track.run(
		ui,
		root,
		Fill::None,
		move |x, _, _| {
			Frame::new()
				.set(P::Transform, geom.transform(x as f32))
				.set(P::ClipPath, geom.clip(x as f32))
		},
		callbacks,
	);
	let foot = track.run(
		ui,
		foot,
		Fill::None,
		move |x, _, _| {
			Frame::new().set(P::Transform, format!("translateY({:.2}px)", geom.foot(x as f32)))
		},
		SpringCallbacks::default(),
	);
	let scrim = track.run(
		ui,
		scrim,
		Fill::None,
		move |x, _, _| Frame::new().set(P::Opacity, format!("{:.3}", geom.shade(x as f32))),
		SpringCallbacks::default(),
	);
	vec![sheet, foot, scrim]
}

/// Closes the open sheet moving `v` px/s: see [`close`].
fn leave(app: &mut Tern, v: f32) {
	let Some(mut o) = app.phone_ui.sheet.open.take() else {
		return;
	};
	end_drag(&mut app.ui, &mut o);
	stop(&mut app.ui, &mut o);
	let (root, scrim) = (o.root, o.scrim);
	if let Some((root, scrim)) = app.phone_ui.sheet.leaving.replace((root, scrim)) {
		remove(&mut app.ui, root, scrim);
	}
	let ui = &mut app.ui;
	ui.add_class(root, "ps-out");
	ui.add_class(scrim, "ps-out");
	ui.set_attr(root, "aria-hidden", "true");
	if ui
		.focused()
		.is_some_and(|f| f == root || ui.ancestors(f).any(|a| a == root))
	{
		ui.blur();
	}
	let gone: Box<dyn FnOnce(&mut Tern)> = Box::new(move |app: &mut Tern| {
		remove(&mut app.ui, root, scrim);
		if app.phone_ui.sheet.leaving == Some((root, scrim)) {
			app.phone_ui.sheet.leaving = None;
		}
	});
	let nodes = (root, o.foot, scrim);
	let track = SpringAnimation::new(EXIT, 0.0);
	spring(ui, nodes, o.geom, o.at, v, o.geom.out(), track, Some(gone));
	finish(app, o);
}

/// Removes a sheet at once, its close actions still running: another sheet
/// opening, or the shell going.
fn teardown(app: &mut Tern) {
	if let Some((root, scrim)) = app.phone_ui.sheet.leaving.take() {
		remove(&mut app.ui, root, scrim);
	}
	let Some(mut o) = app.phone_ui.sheet.open.take() else {
		return;
	};
	end_drag(&mut app.ui, &mut o);
	stop(&mut app.ui, &mut o);
	remove(&mut app.ui, o.root, o.scrim);
	finish(app, o);
}

/// Runs a closed sheet's pages' leave actions (the shown one first), then
/// its own, and gives the keyboard back.
fn finish(app: &mut Tern, mut o: Open) {
	let leaves: Vec<_> = o
		.pages
		.iter_mut()
		.rev()
		.filter_map(|p| p.leave.take())
		.collect();
	for f in leaves {
		f(app);
	}
	if let Some(f) = o.on_close.take() {
		f(app);
	}
	// The keyboard and the composer go back as they were, whatever press
	// closed it (a mouse's engages typing): a chat whose composer rested
	// folded stays folded, keyboard down; one typed into spreads again, keys
	// back in its input. Focus goes back only where it was.
	softkeys::resume(app, o.typing);
	if o.typing || o.prev.is_some_and(|n| n != app.ui.body()) {
		stage::return_focus(app, o.prev);
	}
}

/// Removes a sheet's root and scrim when still there.
fn remove(ui: &mut Ui<Tern>, root: NodeId, scrim: NodeId) {
	for node in [root, scrim] {
		if ui.contains(node) {
			ui.remove(node);
		}
	}
}

// ------------------------------------------------------------------ input

/// The sheet's keys: Esc pops a page or closes it.
fn key(app: &mut Tern, ev: &mut Event) {
	if ev.key == Some(Key::Escape) && !(ev.mods.primary || ev.mods.secondary || ev.mods.alt) {
		ev.prevent();
		ev.stop();
		escape(app);
	}
}

/// Scrolling the body at Medium grows the sheet to Large first.
fn wheel(app: &mut Tern, ev: &mut Event) {
	if app
		.phone_ui
		.sheet
		.open
		.as_ref()
		.is_some_and(|o| o.detent == Detent::Medium && o.geom.medium.is_some() && !o.geom.fit)
		&& ev.delta[1] > 0.0
	{
		set_detent(app, Detent::Large);
	}
}

/// A press on the sheet: on the grabber or header, or on the body at
/// Medium or at its top, it may drag the sheet ([`moved`]). A sheet in
/// flight is caught where it is.
fn down(app: &mut Tern, ev: &mut Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	let Some(o) = app.phone_ui.sheet.open.as_mut() else {
		return;
	};
	if o.drag.is_some() {
		return;
	}
	let ui = &mut app.ui;
	let grab = ui.closest(ev.target, ".ps-grab, .ps-head").is_some();
	let body = !grab && ui.closest(ev.target, ".ps-body").is_some();
	let top = ui.node(o.body).scroll[1] <= 0.5;
	if !grab && !(body && (o.geom.floats(o.detent) || top)) {
		return;
	}
	o.press = Some(Press { x: ev.x, y: ev.y, body });
	if !o.runs.is_empty() {
		stop(ui, o);
		place(ui, (o.root, o.foot, o.scrim), o.geom, o.at);
	}
}

/// The pointer moving after a press: follows a drag, or starts one once the
/// press went [`SLOP`] px up or down, more than across (from the body: up
/// only at Medium).
fn moved(app: &mut Tern, ev: &mut Event) {
	let Some(o) = app.phone_ui.sheet.open.as_mut() else {
		return;
	};
	if o.drag.is_some() {
		follow(app, ev.y, ev.time);
		return;
	}
	let Some(p) = o.press else {
		return;
	};
	let d = stencil_math::Vec2::new(ev.x, ev.y) - stencil_math::Vec2::new(p.x, p.y);
	if d.y.abs() < SLOP || d.y.abs() < d.x.abs() {
		return;
	}
	o.press = None;
	if p.body && d.y < 0.0 && !o.geom.floats(o.detent) {
		return;
	}
	app.ui.set_pointer_capture(ev.current);
	app.ui.add_class(o.root, "ps-drag");
	let mut tracker = VelocityTracker::default();
	tracker.add(ev.time, f64::from(p.x), f64::from(p.y));
	o.drag = Some(Drag { y0: p.y, from: o.at, at: o.at, tracker });
	follow(app, ev.y, ev.time);
}

/// Moves the sheet with the pointer at `y` (document time `t`), rubber
/// banding above its top detent; crossing a detent taps an impact.
fn follow(app: &mut Tern, y: f32, t: f64) {
	let Some(o) = app.phone_ui.sheet.open.as_mut() else {
		return;
	};
	let Some(d) = o.drag.as_mut() else {
		return;
	};
	d.tracker.add(t, 0.0, f64::from(y));
	let raw = d.from + (y - d.y0);
	let top = o.geom.top();
	let at = if raw < top {
		top + rubber_band(f64::from(raw - top), f64::from(o.geom.h)) as f32
	} else {
		raw
	};
	let was = d.at;
	d.at = at;
	o.at = at;
	let crossed = o
		.geom
		.detents()
		.any(|p| (was < p && at >= p) || (was > p && at <= p));
	place(&mut app.ui, (o.root, o.foot, o.scrim), o.geom, at);
	if crossed {
		touch::haptic(app, Haptic::Light);
	}
}

/// The pointer let go: a drag lands where its throw takes it ([`Geom::land`]);
/// a press that caught the sheet in flight sends it on to its nearest detent.
fn up(app: &mut Tern, ev: &mut Event) {
	let Some(o) = app.phone_ui.sheet.open.as_mut() else {
		return;
	};
	o.press = None;
	let Some(drag) = o.drag.take() else {
		if o.runs.is_empty() && o.at != o.geom.offset(o.detent) {
			let to = o.geom.land(o.at, 0.0).unwrap_or(o.detent);
			settle(app, Some(to), 0.0);
		}
		return;
	};
	app.ui.remove_class(o.root, "ps-drag");
	let v = drag.tracker.velocity(ev.time).y as f32;
	match o.geom.land(drag.at, v) {
		Some(to) => settle(app, Some(to), v),
		None => leave(app, v),
	}
}

/// The system took the pointer: the sheet goes back to its detent, never
/// treating the cancellation as a throw.
fn cancelled(app: &mut Tern, _: &mut Event) {
	let Some(o) = app.phone_ui.sheet.open.as_mut() else {
		return;
	};
	o.press = None;
	if o.drag.is_some() {
		end_drag(&mut app.ui, o);
		let detent = o.detent;
		settle(app, Some(detent), 0.0);
	}
}

/// Forgets a drag under way.
fn end_drag(ui: &mut Ui<Tern>, o: &mut Open) {
	o.press = None;
	if o.drag.take().is_some() {
		ui.remove_class(o.root, "ps-drag");
	}
}

// ------------------------------------------------------------------ parts

/// A heading over a group (`.ps-section`).
pub fn section(ui: &mut Ui<Tern>, parent: NodeId, label: &str) -> NodeId {
	ui!(ui, parent => <h3 class="ps-section">{label.to_owned()}</h3>).root
}

/// A group of rows (`.ps-group`), named `label` for assistive tech.
pub fn group(ui: &mut Ui<Tern>, parent: NodeId, label: &str) -> NodeId {
	ui!(ui, parent => <div class="ps-group" role="group" aria-label={label.to_owned()}/>).root
}

/// A row's trailing part.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Trail {
	/// Nothing.
	#[default]
	None,
	/// A chevron: it pushes a page or opens a picker.
	Chevron,
	/// A switch, on or off: the row is the switch.
	Switch(bool),
}

/// A row in a group (`.ps-row`): icon, label, value, chevron or switch.
#[derive(Default)]
pub struct Row {
	/// Its label.
	label:    String,
	/// Its icon.
	icon:     Option<Icon>,
	/// Its value, at its end.
	value:    Option<String>,
	/// Its trailing part.
	trail:    Trail,
	/// 56 px rather than 44.
	tall:     bool,
	/// The destructive tone.
	bad:      bool,
	/// It can't run now.
	disabled: bool,
	/// Its tooltip (why it is disabled).
	title:    Option<String>,
	/// A name scenarios find it by (`data-key`).
	key:      Option<&'static str>,
	/// What a press does.
	click:    Option<Tap>,
	/// What flipping its switch does, with the new state.
	toggle:   Option<Flip>,
}

impl Row {
	/// A row labeled `label`.
	pub fn new(label: impl Into<String>) -> Self {
		Self { label: label.into(), ..Self::default() }
	}

	/// Its icon.
	pub const fn icon(mut self, icon: Icon) -> Self {
		self.icon = Some(icon);
		self
	}

	/// Its value, at its end.
	pub fn value(mut self, value: impl Into<String>) -> Self {
		self.value = Some(value.into());
		self
	}

	/// A chevron at its end.
	pub const fn chevron(mut self) -> Self {
		self.trail = Trail::Chevron;
		self
	}

	/// A switch at its end, `on` or off; a press flips it and runs `f` with
	/// the new state.
	pub fn switch(mut self, on: bool, f: impl Fn(&mut Tern, bool) + 'static) -> Self {
		self.trail = Trail::Switch(on);
		self.toggle = Some(Rc::new(f));
		self
	}

	/// 56 px tall.
	pub const fn tall(mut self) -> Self {
		self.tall = true;
		self
	}

	/// The destructive tone.
	pub const fn destructive(mut self) -> Self {
		self.bad = true;
		self
	}

	/// Disabled when `disabled`.
	pub const fn disabled(mut self, disabled: bool) -> Self {
		self.disabled = disabled;
		self
	}

	/// Its tooltip.
	pub fn title(mut self, title: impl Into<String>) -> Self {
		self.title = Some(title.into());
		self
	}

	/// The name scenarios find it by (`data-key`).
	pub const fn key(mut self, key: &'static str) -> Self {
		self.key = Some(key);
		self
	}

	/// What a press does.
	pub fn on_click(mut self, f: impl Fn(&mut Tern) + 'static) -> Self {
		self.click = Some(Rc::new(f));
		self
	}

	/// Appends it to `group`; returns it.
	pub fn mount(self, ui: &mut Ui<Tern>, group: NodeId) -> NodeId {
		let row = ui!(ui, group => <button class="ps-row" type="button"/>).root;
		ui.toggle_class(row, "lg", self.tall);
		ui.toggle_class(row, "bad", self.bad);
		if let Some(icon) = self.icon {
			stencil_kit::decorative_icon(ui, icon, row);
		}
		ui!(ui, row => <span class="ps-lbl">{self.label}</span>);
		if let Some(value) = self.value {
			ui!(ui, row => <span class="ps-val">{value}</span>);
		}
		if let Some(title) = self.title {
			ui.set_attr(row, "title", title);
		}
		if let Some(key) = self.key {
			ui.set_attr(row, "data-key", key);
		}
		let on = Rc::new(Cell::new(false));
		match self.trail {
			Trail::None => {},
			Trail::Chevron => {
				ui!(ui, row => <span class="ps-chev" aria-hidden="true"><i:chev-r/></span>);
			},
			Trail::Switch(checked) => {
				on.set(checked);
				ui.set_attr(row, "role", "switch");
				ui.set_attr(row, "aria-checked", if checked { "true" } else { "false" });
				ui!(ui, row => <span class="ps-sw" aria-hidden="true"><i/></span>);
			},
		}
		if self.disabled {
			ui.set_attr(row, "disabled", true);
			return row;
		}
		let (click, toggle) = (self.click, self.toggle);
		ui.on(row, EventKind::Click, move |app: &mut Tern, _| {
			if let Some(f) = &toggle {
				let now = !on.get();
				on.set(now);
				app.ui
					.set_attr(row, "aria-checked", if now { "true" } else { "false" });
				touch::haptic(app, Haptic::Selection);
				f(app, now);
			}
			if let Some(f) = &click {
				f(app);
			}
		});
		row
	}
}

/// A row holding a control of its own (`.ps-row.ps-ctl`: a [`stepper`],
/// color dots) after its icon and label; returns it, for the control.
pub fn control_row(ui: &mut Ui<Tern>, group: NodeId, label: &str, icon: Option<Icon>) -> NodeId {
	let row = ui!(ui, group =>
		<div class="ps-row ps-ctl" role="group" aria-label={label.to_owned()}/>
	)
	.root;
	if let Some(icon) = icon {
		stencil_kit::decorative_icon(ui, icon, row);
	}
	ui!(ui, row => <span class="ps-lbl" aria-hidden="true">{label.to_owned()}</span>);
	row
}

/// The quick tiles' grid (`.ps-tiles`).
pub fn tiles(ui: &mut Ui<Tern>, parent: NodeId) -> NodeId {
	ui!(ui, parent => <div class="ps-tiles"/>).root
}

/// A quick tile (`.ps-tile`): icon, label, and a line under it.
#[derive(Default)]
pub struct Tile {
	/// Its label.
	label:    String,
	/// Its icon.
	icon:     Option<Icon>,
	/// The line under the label.
	meta:     Option<String>,
	/// It can't run now.
	disabled: bool,
	/// A name scenarios find it by (`data-key`).
	key:      Option<&'static str>,
	/// What a press does.
	click:    Option<Tap>,
}

impl Tile {
	/// A tile labeled `label` wearing `icon`.
	pub fn new(label: impl Into<String>, icon: Icon) -> Self {
		Self { label: label.into(), icon: Some(icon), ..Self::default() }
	}

	/// The line under its label.
	pub fn meta(mut self, meta: impl Into<String>) -> Self {
		self.meta = Some(meta.into());
		self
	}

	/// Disabled when `disabled`.
	pub const fn disabled(mut self, disabled: bool) -> Self {
		self.disabled = disabled;
		self
	}

	/// The name scenarios find it by (`data-key`).
	pub const fn key(mut self, key: &'static str) -> Self {
		self.key = Some(key);
		self
	}

	/// What a press does.
	pub fn on_click(mut self, f: impl Fn(&mut Tern) + 'static) -> Self {
		self.click = Some(Rc::new(f));
		self
	}

	/// Appends it to `tiles`; returns it.
	pub fn mount(self, ui: &mut Ui<Tern>, tiles: NodeId) -> NodeId {
		let tile = ui!(ui, tiles => <button class="ps-tile" type="button"/>).root;
		if let Some(icon) = self.icon {
			stencil_kit::decorative_icon(ui, icon, tile);
		}
		ui!(ui, tile => <span class="ps-tl">{self.label}</span>);
		if let Some(meta) = self.meta {
			ui!(ui, tile => <span class="ps-tm">{meta}</span>);
		}
		if let Some(key) = self.key {
			ui.set_attr(tile, "data-key", key);
		}
		if self.disabled {
			ui.set_attr(tile, "disabled", true);
			return tile;
		}
		if let Some(f) = self.click {
			ui.on(tile, EventKind::Click, move |app: &mut Tern, _| f(app));
		}
		tile
	}
}

/// A stepper's parts.
#[derive(Clone, Copy, Debug)]
pub struct Stepper {
	/// `.ps-step`.
	pub root:  NodeId,
	/// −.
	pub minus: NodeId,
	/// The value between.
	pub value: NodeId,
	/// +.
	pub plus:  NodeId,
}

/// A − value + stepper (`.ps-step`) for `label`, showing `value`, appended
/// to `parent` (a [`control_row`]); − and + run `minus` and `plus`, which
/// show the new value ([`Stepper::value`]).
pub fn stepper(
	ui: &mut Ui<Tern>,
	parent: NodeId,
	label: &str,
	value: &str,
	minus: impl Fn(&mut Tern) + 'static,
	plus: impl Fn(&mut Tern) + 'static,
) -> Stepper {
	let r = ui!(ui, parent =>
		<span class="ps-step">
			<button ref=minus class="ps-step-b" type="button" aria-label={tr!("phone.sheet.less", label = label)}
				on:click={move |app: &mut Tern, _| minus(app)}><i:minus/></button>
			<span ref=value class="ps-step-v" role="status" aria-live="polite">{value.to_owned()}</span>
			<button ref=plus class="ps-step-b" type="button" aria-label={tr!("phone.sheet.more", label = label)}
				on:click={move |app: &mut Tern, _| plus(app)}><i:plus/></button>
		</span>
	);
	Stepper { root: r.root, minus: r.minus, value: r.value, plus: r.plus }
}

/// The white primary pill (`.ps-primary`) in the sheet's foot `foot`: the
/// sheet's one primary action.
pub fn primary(
	ui: &mut Ui<Tern>,
	foot: NodeId,
	label: &str,
	f: impl Fn(&mut Tern) + 'static,
) -> NodeId {
	ui!(ui, foot =>
		<button class="ps-primary" type="button" on:click={move |app: &mut Tern, _| f(app)}>
			{label.to_owned()}
		</button>
	)
	.root
}

// ------------------------------------------------------------------ undo toast

/// Shows an Undo toast saying `text`; its Undo runs `undo` (with a
/// selection tick). On the phone it rises at the bottom, in thumb reach,
/// over a terminal's key row or a chat's composer.
///
/// Over the Hosts page's bar of pills it is marked `.ps-over-bar`
/// (`phone-settings-hosts.css`).
pub fn undo_toast(app: &mut Tern, text: &str, undo: impl Fn(&mut Tern) + 'static) {
	stencil_kit::toast_action(
		&mut app.ui,
		ToastLevel::Success,
		text,
		"",
		&tr!("phone.sheet.undo"),
		"",
		move |app: &mut Tern| {
			touch::haptic(app, Haptic::Selection);
			undo(app);
		},
	);
	if !super::phone::on(app) {
		return;
	}
	let body = app.ui.body();
	let Some(toast) = app
		.ui
		.children(body)
		.iter()
		.rev()
		.copied()
		.find(|&n| app.ui.has_class(n, "toast"))
	else {
		return;
	};
	app.ui.add_class(toast, "ps-undo");
	let over_bar = app
		.ui
		.query_all(".pf.sheet.on .tn-hl-bar")
		.is_ok_and(|bars| !bars.is_empty());
	if over_bar {
		app.ui.add_class(toast, "ps-over-bar");
	}
	if let Some(bottom) = clear_of(app) {
		app.ui
			.style(toast)
			.text(P::Bottom, &format!("{bottom:.0}px"));
	}
}

/// How far from the window's foot a toast clears what sits there: a
/// terminal's key row or a chat's composer; `None` with neither (CSS keeps it
/// over the home indicator).
fn clear_of(app: &mut Tern) -> Option<f32> {
	let vh = app.ui.viewport.h;
	let mut top: Option<f32> = None;
	for selector in [
		"#tn-ph-keys:not([hidden])",
		".sf-chat-reader .sf-col[data-composer-part=composer]",
		".ps-sheet .ps-foot:not([hidden])",
	] {
		for node in app.ui.query_all(selector).unwrap_or_default() {
			let r = app.ui.rect(node);
			if r.w > 0.0 && r.h > 0.0 && r.y < vh {
				top = Some(top.map_or(r.y, |t| t.min(r.y)));
			}
		}
	}
	top.map(|y| vh - y + TOAST_GAP)
}

#[cfg(test)]
mod tests {
	use super::{Detent, Geom};

	/// An iPhone's window: 390 × 844 px, the sheet 778 px at Large, its page
	/// filling it.
	fn phone() -> Geom {
		Geom::of(390.0, 844.0, 778.0, 778.0, true)
	}

	#[test]
	fn medium_sits_a_little_over_half_the_window() {
		let g = phone();
		let medium = g.medium.expect("room for Medium");
		assert!((g.h - medium - 844.0 * 0.55).abs() < 0.5, "Medium shows 55% of the window");
		assert_eq!(g.offset(Detent::Large), 0.0);
	}

	#[test]
	fn a_short_window_keeps_large_only() {
		// The keyboard up: no room for a Medium of its own.
		let g = Geom::of(390.0, 420.0, 340.0, 340.0, true);
		assert_eq!(g.medium, None);
		assert_eq!(g.land(30.0, 0.0), Some(Detent::Large));
		assert_eq!(g.land(140.0, 0.0), None, "past 30% of it below Large closes");
	}

	#[test]
	fn a_page_shorter_than_medium_floats_at_its_height() {
		let g = Geom::of(390.0, 844.0, 778.0, 260.0, true);
		assert!(g.fit);
		assert_eq!(g.shown(), 260.0);
		let at = g.offset(Detent::Medium);
		assert_eq!(g.offset(Detent::Large), at, "Large lands where it fits");
		assert_eq!(g.detents().collect::<Vec<_>>(), [at]);
		assert!(g.floats(Detent::Large), "inset at either detent");
		assert_eq!(g.rise(at - 30.0), 0.0, "pulled up, it stays a floating sheet");
		assert_eq!(g.land(at - 40.0, -1600.0), Some(Detent::Medium), "a throw up comes back");
		assert_eq!(g.land(at + 30.0, 0.0), Some(Detent::Medium));
		assert_eq!(g.land(at + 260.0 * 0.35, 0.0), None, "far below it closes");
		// Without Medium on offer it stays a Large sheet.
		assert!(!Geom::of(390.0, 844.0, 778.0, 260.0, false).fit);
	}

	#[test]
	fn a_page_taller_than_medium_keeps_both_detents() {
		let g = Geom::of(390.0, 844.0, 778.0, 600.0, true);
		assert!(!g.fit);
		assert!((g.shown() - 844.0 * 0.55).abs() < 0.5);
		assert_eq!(g.offset(Detent::Large), 0.0);
		assert!(!g.floats(Detent::Large) && g.floats(Detent::Medium));
	}

	#[test]
	fn a_slow_release_lands_on_the_nearest_detent() {
		let g = phone();
		let medium = g.medium.expect("room for Medium");
		assert_eq!(g.land(medium * 0.4, 0.0), Some(Detent::Large));
		assert_eq!(g.land(medium * 0.6, 0.0), Some(Detent::Medium));
		assert_eq!(g.land(medium + 20.0, 0.0), Some(Detent::Medium), "a little past Medium stays");
	}

	#[test]
	fn a_throw_goes_where_it_would_coast() {
		let g = phone();
		// A flick down from Large reaches Medium, not out.
		assert_eq!(g.land(10.0, 1600.0), Some(Detent::Medium));
		// A flick up from Medium reaches Large.
		let medium = g.medium.expect("room for Medium");
		assert_eq!(g.land(medium - 10.0, -1600.0), Some(Detent::Large));
	}

	#[test]
	fn far_or_flicked_down_past_the_lowest_detent_closes() {
		let g = phone();
		let medium = g.medium.expect("room for Medium");
		let shown = g.h - medium;
		assert_eq!(g.land(medium + shown * 0.35, 0.0), None);
		assert_eq!(g.land(medium + 12.0, 1400.0), None);
	}

	#[test]
	fn the_scrim_fades_only_below_the_lowest_detent() {
		let g = phone();
		let medium = g.medium.expect("room for Medium");
		assert_eq!(g.shade(0.0), 1.0);
		assert_eq!(g.shade(medium), 1.0);
		assert_eq!(g.shade(g.out()), 0.0);
		// The foot stays at the window's foot down to Medium, then leaves.
		assert_eq!(g.foot(medium * 0.5), -medium * 0.5);
		assert_eq!(g.foot(g.out()), -medium);
	}
}
