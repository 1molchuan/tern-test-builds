//! The blocks' action pill on the phone (`styles/block-pill.css`): the one
//! place a block's next action lives.
//!
//! A 56px floating glass capsule at the foot of a data or tool block
//! (SQLite, notebook, board, processes), where omp's folded composer sits
//! in a chat. It holds up to three quiet buttons and one white primary pill
//! (Run SQL, + Record, Run, + Card, Mark done, Quit…); everything else goes
//! into the block's ⋯ sheet, long-press menus and swipe actions. The content
//! scrolls under it: a block pads its scroller's foot by `--bp-clear`.
//!
//! Over it, the change capsule ([`capsule`]) buds out while something waits
//! to be committed (an unwritten SQLite edit, unsaved pragmas): it names the
//! change, offers Undo (later Revert…) and carries the commit pill (Write,
//! Save); in the error tone it keeps the failure's message.
//!
//! The desktop never shows either (`display: none` outside `html.tn-phone`).
//! Its buttons carry the touch press feel ([`super::touch`]) and play no
//! haptic of their own: the action's outcome does.

use std::rc::Rc;

use stencil_i18n::tr;
use stencil_tern_icons::Icon;
use stencil_ui::{EventKind, NodeId, PointerButton, Ui, ui};

use super::Tern;

/// What a press on an action does.
type Press = Rc<dyn Fn(&mut Tern)>;

/// The pill a block mounted ([`mount`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct Pill {
	/// `.bp`: the dock holding the capsule over the pill.
	pub root: NodeId,
	/// `.bp-pill`: the actions.
	pub pill: NodeId,
	/// `.bp-cap`: the change capsule.
	pub cap:  NodeId,
}

/// One action in the pill: a quiet button, or the white primary pill.
pub struct Act {
	/// What it says (a quiet button with an icon may say nothing: then the
	/// label is its accessible name).
	label:   String,
	/// Its glyph.
	icon:    Option<Icon>,
	/// Shown as an icon alone (the label names it for assistive tech).
	bare:    bool,
	/// The white primary pill.
	primary: bool,
	/// A status line, not a button ("Updated live"): dim, at the far end.
	note:    bool,
	/// Busy: the primary pill shows its label dimmed and ignores presses.
	busy:    bool,
	/// Can't be pressed now.
	off:     bool,
	/// `data-key`, for scenarios and goldens.
	key:     Option<String>,
	/// What a tap does.
	click:   Option<Press>,
	/// What a long press (a secondary press) does.
	hold:    Option<Press>,
}

impl Act {
	/// A quiet action saying `label`.
	pub fn new(label: impl Into<String>) -> Self {
		Self {
			label:   label.into(),
			icon:    None,
			bare:    false,
			primary: false,
			note:    false,
			busy:    false,
			off:     false,
			key:     None,
			click:   None,
			hold:    None,
		}
	}

	/// A status line saying `text`: not a button, dim, at the far end
	/// before the primary pill.
	pub fn note(text: impl Into<String>) -> Self {
		Self { note: true, ..Self::new(text) }
	}

	/// Leads with `icon`.
	pub const fn icon(mut self, icon: Icon) -> Self {
		self.icon = Some(icon);
		self
	}

	/// Shows the icon alone; the label stays its accessible name.
	pub const fn bare(mut self) -> Self {
		self.bare = true;
		self
	}

	/// The white primary pill (one per pill; it sits last).
	pub const fn primary(mut self) -> Self {
		self.primary = true;
		self
	}

	/// Busy: dimmed, ignoring presses (Write while it writes).
	pub const fn busy(mut self, busy: bool) -> Self {
		self.busy = busy;
		self
	}

	/// Disabled when `off`.
	pub const fn off(mut self, off: bool) -> Self {
		self.off = off;
		self
	}

	/// Its `data-key`.
	pub fn key(mut self, key: impl Into<String>) -> Self {
		self.key = Some(key.into());
		self
	}

	/// What a tap does.
	pub fn on_click(mut self, f: impl Fn(&mut Tern) + 'static) -> Self {
		self.click = Some(Rc::new(f));
		self
	}

	/// What a long press does (Run's options).
	pub fn on_hold(mut self, f: impl Fn(&mut Tern) + 'static) -> Self {
		self.hold = Some(Rc::new(f));
		self
	}

	/// Appends it to `parent`.
	fn mount(self, ui: &mut Ui<Tern>, parent: NodeId) -> NodeId {
		if self.note {
			return ui!(ui, parent => <span class="bp-note" role="status">{self.label}</span>).root;
		}
		let b = ui!(ui, parent => <button class="tp-press tp-btn" type="button"/>).root;
		ui.add_class(b, if self.primary { "bp-go" } else { "bp-act" });
		ui.set_attr(b, "aria-label", self.label.clone());
		if let Some(key) = self.key {
			ui.set_attr(b, "data-key", key);
		}
		if let Some(icon) = self.icon {
			stencil_kit::decorative_icon(ui, icon, b);
		}
		if self.bare && self.icon.is_some() {
			ui.add_class(b, "bare");
		} else {
			ui!(ui, b => <span class="bp-l">{self.label}</span>);
		}
		if self.busy {
			ui.add_class(b, "busy");
			ui.set_attr(b, "aria-busy", "true");
		}
		if self.off || self.busy {
			ui.set_attr(b, "disabled", true);
			return b;
		}
		if let Some(f) = self.click {
			ui.on(b, EventKind::Click, move |app: &mut Tern, _| f(app));
		}
		if let Some(f) = self.hold {
			ui.add_class(b, "bp-hold");
			ui.on(b, EventKind::PointerDown, move |app: &mut Tern, ev| {
				if ev.button == PointerButton::Secondary {
					ev.prevent();
					ev.stop();
					f(app);
				}
			});
		}
		b
	}
}

/// What the change capsule says and offers.
pub struct Capsule {
	/// The change it names ("Salt Drift (Live)", "2 pragmas").
	pub text:   String,
	/// A line under it (`name · tracks · 1 unsaved`), shown when there
	/// is no error.
	pub sub:    Option<String>,
	/// SQLite's message after a failed commit: the error tone.
	pub error:  Option<String>,
	/// The quiet button (Undo, Revert…, Reset) and what it does.
	pub undo:   Option<(String, Press)>,
	/// The commit pill (Write, Save) and what it does.
	pub commit: Option<(String, Press)>,
	/// The commit runs: its pill is busy.
	pub busy:   bool,
}

impl Capsule {
	/// A capsule naming `text`, offering nothing yet.
	pub fn new(text: impl Into<String>) -> Self {
		Self {
			text:   text.into(),
			sub:    None,
			error:  None,
			undo:   None,
			commit: None,
			busy:   false,
		}
	}

	/// The line under the text.
	#[expect(
		clippy::should_implement_trait,
		reason = "a builder setter for the sub line, not subtraction"
	)]
	pub fn sub(mut self, sub: impl Into<String>) -> Self {
		self.sub = Some(sub.into());
		self
	}

	/// The quiet button `label` doing `f`.
	pub fn undo(mut self, label: impl Into<String>, f: impl Fn(&mut Tern) + 'static) -> Self {
		self.undo = Some((label.into(), Rc::new(f)));
		self
	}

	/// The commit pill `label` doing `f`.
	pub fn commit(mut self, label: impl Into<String>, f: impl Fn(&mut Tern) + 'static) -> Self {
		self.commit = Some((label.into(), Rc::new(f)));
		self
	}

	/// The commit failed with `message`.
	pub fn error(mut self, message: impl Into<String>) -> Self {
		self.error = Some(message.into());
		self
	}

	/// The commit runs.
	pub const fn busy(mut self, busy: bool) -> Self {
		self.busy = busy;
		self
	}
}

/// Mounts an empty pill at the foot of `parent` (a block's root, which
/// must be positioned); fill it with [`set`].
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId) -> Pill {
	let r = ui!(ui, parent =>
		<div class="bp" role="toolbar" aria-label={tr!("phone.block_pill.actions")}>
			<div ref=cap class="bp-cap" role="status" hidden/>
			<div ref=pill class="bp-pill"/>
		</div>
	);
	ui.on(r.cap, EventKind::AnimationEnd, |app: &mut Tern, ev| {
		if ev.animation.as_deref() == Some("bpBud") {
			app.ui.remove_class(ev.current, "bp-bud");
		}
	});
	Pill { root: r.root, pill: r.pill, cap: r.cap }
}

/// Replaces the pill's actions with `acts` (at most four: the quiet ones,
/// then the primary). Call it when what the block offers changes.
pub fn set(ui: &mut Ui<Tern>, pill: Pill, acts: Vec<Act>) {
	debug_assert!(acts.len() <= 4, "the action pill holds at most four actions");
	ui.clear_children(pill.pill);
	let mut quiet = Vec::new();
	let mut end = Vec::new();
	for act in acts {
		if act.primary || act.note {
			end.push(act);
		} else {
			quiet.push(act);
		}
	}
	// notes, then the primary pill, sit at the far end
	end.sort_by_key(|act| act.primary);
	for act in quiet {
		act.mount(ui, pill.pill);
	}
	if !end.is_empty() {
		ui!(ui, pill.pill => <span class="bp-gap"/>);
	}
	for act in end {
		act.mount(ui, pill.pill);
	}
	let empty = ui.children(pill.pill).is_empty();
	ui.toggle_class(pill.root, "empty", empty);
}

/// Shows the change capsule `cap` over the pill, or hides it (`None`); it
/// buds out of the pill as it shows.
pub fn capsule(ui: &mut Ui<Tern>, pill: Pill, cap: Option<Capsule>) {
	let node = pill.cap;
	let was = !ui.has_class(pill.root, "pending");
	ui.clear_children(node);
	let Some(cap) = cap else {
		ui.set_attr(node, "hidden", true);
		ui.remove_class(pill.root, "pending");
		return;
	};
	ui.remove_attr(node, "hidden");
	ui.add_class(pill.root, "pending");
	ui.toggle_class(node, "bad", cap.error.is_some());
	if was {
		ui.add_class(node, "bp-bud");
	}
	let r = ui!(ui, node =>
		<span class="bp-cap-t">
			<span class="bp-cap-l">{cap.text}</span>
			<span ref=msg class="bp-cap-e"/>
		</span>
	);
	match cap.error.or(cap.sub) {
		Some(line) => ui.set_text(r.msg, &line),
		None => ui.remove(r.msg),
	}
	if let Some((label, f)) = cap.undo {
		Act::new(label)
			.key("undo")
			.on_click(move |app| f(app))
			.mount(ui, node);
	}
	if let Some((label, f)) = cap.commit {
		let busy = cap.busy;
		let b = Act::new(label)
			.primary()
			.busy(busy)
			.key("commit")
			.on_click(move |app| f(app));
		b.mount(ui, node);
	}
}
