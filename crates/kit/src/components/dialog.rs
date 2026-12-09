//! Modal dialogs scoped to one node (`.mdl-layer` over the scope, a glass
//! `.mdl` card in it): the scope dims and takes no input while the rest of
//! the window stays live, so a dialog belongs to one pane, not the app.
//!
//! DOM:
//!
//! ```text
//! <div class="mdl-layer">                      absolute over the scope, --dim
//!   <div class="mdl mdl-md" role="dialog" aria-modal="true" aria-label="Title">
//!     <header class="mdl-head">
//!       [<span class="mdl-ic">icon</span>]
//!       <div class="mdl-titles"><h2 class="mdl-t">Title</h2><p class="mdl-sub">…</p></div>
//!       [<div class="seg mode-seg">tabs</div>]
//!       <button class="icon-btn mdl-x" aria-label="Close">×</button>
//!     </header>
//!     <div class="mdl-body">…the app's content…</div>
//!     <div class="mdl-err" role="alert" hidden>⚠ <span class="mono">message</span></div>
//!     <footer class="mdl-foot">
//!       <div class="mdl-lead">lead buttons</div>
//!       trail buttons · Cancel · <button class="btn accent mdl-go">Primary <kbd>⌘⏎</kbd></button>
//!     </footer>
//!   </div>
//! </div>
//! ```
//!
//! Keys: Esc cancels (closes and runs `on_close`), ⌘⏎ (or ⌃⏎) runs the
//! primary action, Tab/⇧Tab cycle through the card's controls only. Focus
//! moves into the dialog when it opens and back where it was when it closes.
//!
//! An alert ([`Dialog::alert`], `.mdl-alert`) is the short question with no
//! fields: centered over the scope, its icon on a filled tile over the
//! title, no ×, Cancel and the primary action side by side, or stacked with
//! the action on top when their labels don't fit one line or there are
//! three or more buttons. Focus starts on the primary action, so ⏎ runs it;
//! the arrow keys move between the buttons in the order they show.

use std::rc::Rc;

use stencil_icons::{AnyIcon, IconSet};
use stencil_ui::{Component, Event, EventKind, HasUi, Key, NodeId, Tag, Ui};

use super::{Segmented, SegmentedHandle};

/// Dialog callback.
type Callback<A> = Rc<dyn Fn(&mut A)>;
/// Escape interceptor returning whether a wizard consumed the key.
type OnEscape<A> = Rc<dyn Fn(&mut A) -> bool>;
/// Tab change callback.
type OnTab<A> = Rc<dyn Fn(&mut A, &str)>;
/// Header tabs: `(value, label)` pairs, the current value, the callback.
type Tabs<A> = (Vec<(String, String)>, String, OnTab<A>);
/// Body builder.
type Build<A> = Box<dyn FnOnce(&mut Ui<A>, NodeId)>;

/// A dialog's width.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DialogSize {
	/// 420px: a question with a field or two.
	Sm,
	/// 560px: a form.
	#[default]
	Md,
	/// 820px: a table editor, an import preview.
	Lg,
}

impl DialogSize {
	/// The card's size class.
	const fn class(self) -> &'static str {
		match self {
			Self::Sm => "mdl-sm",
			Self::Md => "mdl-md",
			Self::Lg => "mdl-lg",
		}
	}
}

/// Which end of the footer a [`Dialog::button`] sits at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
	/// Left, apart from the actions (Reset, Help, Show Source).
	Lead,
	/// Right, before Cancel and the primary action.
	Trail,
}

/// A footer button besides Cancel and the primary action.
struct Extra<A: 'static> {
	/// Its label.
	label:    String,
	/// Its tooltip.
	title:    Option<String>,
	/// Where it sits.
	side:     Side,
	/// What it does (the dialog stays open).
	on_click: Callback<A>,
}

/// A modal dialog over one scope node; [`Dialog::open`] mounts it.
pub struct Dialog<A: 'static> {
	/// Title.
	title:               String,
	/// Line under the title (`--t3`).
	subtitle:            Option<String>,
	/// Icon tile before the title.
	icon:                Option<AnyIcon>,
	/// An alert ([`Dialog::alert`]).
	alert:               bool,
	/// Width.
	size:                DialogSize,
	/// Header tabs: `(value, label)` pairs, the current value, the callback.
	tabs:                Option<Tabs<A>>,
	/// Primary action label and callback.
	primary:             Option<(String, Callback<A>)>,
	/// The primary action destroys something (`--bad` button).
	danger:              bool,
	/// Cancel button label (`None`: no Cancel button; Esc still cancels).
	cancel:              Option<String>,
	/// Other footer buttons.
	extras:              Vec<Extra<A>>,
	/// Intercepts Escape when a wizard can go back a step.
	on_escape:           Option<OnEscape<A>>,
	/// Whether pressing the dimmed scope dismisses the dialog.
	dismiss_on_backdrop: bool,
	/// Runs when the user dismissed the dialog (Esc, Cancel, ×).
	on_close:            Option<Callback<A>>,
	/// Fills the body before focus moves in.
	body:                Option<Build<A>>,
}

impl<A: 'static> Dialog<A> {
	/// A dialog titled `title`.
	pub fn new(title: impl Into<String>) -> Self {
		Self {
			title:               title.into(),
			subtitle:            None,
			icon:                None,
			alert:               false,
			size:                DialogSize::Md,
			tabs:                None,
			primary:             None,
			danger:              false,
			cancel:              Some(stencil_i18n::tr!("action.cancel").into()),
			extras:              Vec::new(),
			on_escape:           None,
			dismiss_on_backdrop: false,
			on_close:            None,
			body:                None,
		}
	}

	/// Sets the line under the title.
	#[must_use]
	pub fn subtitle(mut self, subtitle: impl Into<String>) -> Self {
		self.subtitle = Some(subtitle.into());
		self
	}

	/// Shows `icon` in a tinted tile before the title.
	#[must_use]
	pub fn icon(mut self, icon: impl IconSet) -> Self {
		self.icon = Some(icon.any());
		self
	}

	/// Makes it an alert: a question with no fields, centered over the
	/// scope with its icon on a filled tile (red with [`Self::danger`]) over
	/// the title and the primary action full width over Cancel, without ×
	/// (Esc still cancels) or the primary action's keycap (focus starts on
	/// it, so ⏎ runs it). ↑/↓ move between its buttons.
	#[must_use]
	pub const fn alert(mut self) -> Self {
		self.alert = true;
		self
	}

	/// Sets the width.
	#[must_use]
	pub const fn size(mut self, size: DialogSize) -> Self {
		self.size = size;
		self
	}

	/// Adds tabs (a segmented control) to the header: `(value, label)`
	/// pairs, the current value, and the callback run with the new value
	/// (the app swaps the body).
	#[must_use]
	pub fn tabs(
		mut self,
		tabs: Vec<(String, String)>,
		value: impl Into<String>,
		f: impl Fn(&mut A, &str) + 'static,
	) -> Self {
		self.tabs = Some((tabs, value.into(), Rc::new(f)));
		self
	}

	/// Sets the primary action (the footer's last button, with its ⌘⏎
	/// keycap). It does not close the dialog: the app closes it when the
	/// action succeeded ([`DialogHandle::close`]) or shows why not
	/// ([`DialogHandle::set_error`]).
	#[must_use]
	pub fn primary(mut self, label: impl Into<String>, f: impl Fn(&mut A) + 'static) -> Self {
		self.primary = Some((label.into(), Rc::new(f)));
		self
	}

	/// Marks the primary action destructive (a `--bad` button and glow).
	#[must_use]
	pub const fn danger(mut self, danger: bool) -> Self {
		self.danger = danger;
		self
	}

	/// Renames the Cancel button (`"Close"` for a dialog without a primary
	/// action).
	#[must_use]
	pub fn cancel(mut self, label: impl Into<String>) -> Self {
		self.cancel = Some(label.into());
		self
	}

	/// Leaves out the Cancel button (Esc and × still cancel).
	#[must_use]
	pub fn no_cancel(mut self) -> Self {
		self.cancel = None;
		self
	}

	/// Adds a footer button at `side` (the dialog stays open).
	#[must_use]
	pub fn button(
		mut self,
		label: impl Into<String>,
		side: Side,
		f: impl Fn(&mut A) + 'static,
	) -> Self {
		self
			.extras
			.push(Extra { label: label.into(), title: None, side, on_click: Rc::new(f) });
		self
	}

	/// Adds a footer button with a tooltip (`"Copy as JSON  ⌘⇧C"`).
	#[must_use]
	pub fn button_titled(
		mut self,
		label: impl Into<String>,
		title: impl Into<String>,
		side: Side,
		f: impl Fn(&mut A) + 'static,
	) -> Self {
		self.extras.push(Extra {
			label: label.into(),
			title: Some(title.into()),
			side,
			on_click: Rc::new(f),
		});
		self
	}

	/// Intercepts Escape when `f` returns true, for example to go back a wizard
	/// step.
	#[must_use]
	pub fn on_escape(mut self, f: impl Fn(&mut A) -> bool + 'static) -> Self {
		self.on_escape = Some(Rc::new(f));
		self
	}

	/// Dismisses the dialog when its backdrop is pressed.
	#[must_use]
	pub const fn dismiss_on_backdrop(mut self) -> Self {
		self.dismiss_on_backdrop = true;
		self
	}

	/// Sets the callback run after the user dismissed the dialog (Esc,
	/// Cancel, ×); the dialog is already closed.
	#[must_use]
	pub fn on_close(mut self, f: impl Fn(&mut A) + 'static) -> Self {
		self.on_close = Some(Rc::new(f));
		self
	}

	/// Fills the body (`f(ui, body)`) while opening, so focus can move to
	/// its first control.
	#[must_use]
	pub fn body(mut self, f: impl FnOnce(&mut Ui<A>, NodeId) + 'static) -> Self {
		self.body = Some(Box::new(f));
		self
	}
}

/// A mounted [`Dialog`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DialogHandle {
	/// The `.mdl-layer` over the scope.
	pub layer:   NodeId,
	/// The `.mdl` card.
	pub card:    NodeId,
	/// The scrolling `.mdl-body`: the app's content goes here.
	pub body:    NodeId,
	/// The `.mdl-foot`.
	pub foot:    NodeId,
	/// The primary button.
	pub primary: Option<NodeId>,
	/// The header tabs.
	pub tabs:    Option<SegmentedHandle>,
	/// The title text node.
	title:       NodeId,
	/// The subtitle `<p>`.
	subtitle:    NodeId,
	/// The `.mdl-err` banner.
	error:       NodeId,
	/// The banner's message text node.
	error_text:  NodeId,
	/// Where focus was when it opened.
	restore:     Option<NodeId>,
}

impl DialogHandle {
	/// Whether the dialog is open: mounted and not leaving.
	pub fn is_open<A: 'static>(self, ui: &Ui<A>) -> bool {
		ui.contains(self.layer) && !crate::motion::leaving(ui, self.layer)
	}

	/// Closes the dialog (no-op once closed or leaving): off the Escape
	/// stack at once, drawn (inert) for the exit its stylesheet gives the
	/// layer ([`crate::motion::leave`], `--leave`), then removed; removed at
	/// once without one. Focus goes back to where it was when it opened
	/// (unless focus moved out of the dialog). Runs no callback: the app
	/// closing it knows.
	pub fn close<A: 'static>(self, ui: &mut Ui<A>) {
		if !self.is_open(ui) {
			return;
		}
		let inside = ui
			.focused()
			.is_none_or(|f| f == self.layer || ui.ancestors(f).any(|a| a == self.layer));
		super::popover::unregister_layer(ui, self.layer);
		let layer = self.layer;
		crate::motion::leave_prepared(ui, layer, move |ui| {
			if ui.contains(layer) {
				ui.remove(layer);
			}
		});
		tracing::debug!("dialog closed");
		if inside && let Some(r) = self.restore.filter(|&r| ui.contains(r)) {
			ui.focus(r);
		}
	}

	/// Replaces the body of a wizard step and moves focus to its first control.
	pub fn set_body<A: 'static>(self, ui: &mut Ui<A>, build: impl FnOnce(&mut Ui<A>, NodeId)) {
		ui.clear_children(self.body);
		build(ui, self.body);
		self.focus_first(ui);
	}

	/// Replaces the title.
	pub fn set_title<A: 'static>(self, ui: &mut Ui<A>, title: &str) {
		ui.set_text(self.title, title);
		ui.set_attr(self.card, "aria-label", title.to_owned());
	}

	/// Replaces (or, `None`, hides) the subtitle.
	pub fn set_subtitle<A: 'static>(self, ui: &mut Ui<A>, subtitle: Option<&str>) {
		ui.clear_children(self.subtitle);
		match subtitle {
			Some(s) => {
				ui.append_text(self.subtitle, s);
				ui.remove_attr(self.subtitle, "hidden");
			},
			None => ui.set_attr(self.subtitle, "hidden", true),
		}
	}

	/// Shows `message` (the source's own words, mono) in the error banner over
	/// the footer, or hides it.
	pub fn set_error<A: 'static>(self, ui: &mut Ui<A>, message: Option<&str>) {
		if let Some(m) = message {
			ui.set_text(self.error_text, m);
			ui.remove_attr(self.error, "hidden");
			ui.add_class(self.error, "on");
		} else {
			ui.set_attr(self.error, "hidden", true);
			ui.remove_class(self.error, "on");
		}
	}

	/// Enables or disables the primary action (button and ⌘⏎).
	pub fn set_primary_enabled<A: 'static>(self, ui: &mut Ui<A>, enabled: bool) {
		if let Some(p) = self.primary {
			if enabled {
				ui.remove_attr(p, "disabled");
			} else {
				ui.set_attr(p, "disabled", true);
			}
			ui.toggle_class(p, "dis", !enabled);
		}
	}

	/// Shows the primary action busy (spinning, disabled) while it runs.
	pub fn set_busy<A: 'static>(self, ui: &mut Ui<A>, busy: bool) {
		ui.toggle_class(self.card, "busy", busy);
		if let Some(p) = self.primary {
			ui.toggle_class(p, "busy", busy);
			ui.set_attr(p, "aria-busy", if busy { "true" } else { "false" });
		}
		self.set_primary_enabled(ui, !busy);
	}

	/// Shakes the card (a refused action: the primary pressed while
	/// invalid, a press on the dimmed scope).
	pub fn shake<A: HasUi>(self, ui: &mut Ui<A>) {
		let card = self.card;
		ui.remove_class(card, "shake");
		ui.rect(card);
		ui.add_class(card, "shake");
		ui.after(420.0, move |app: &mut A| app.ui().remove_class(card, "shake"));
	}

	/// Focuses the first control in the body (else the primary button,
	/// else the card).
	pub fn focus_first<A: 'static>(self, ui: &mut Ui<A>) {
		let order = crate::focus::focusables(ui, self.card);
		let first = order
			.iter()
			.copied()
			.find(|&n| ui.ancestors(n).any(|a| a == self.body))
			.or_else(|| self.primary.filter(|p| order.contains(p)))
			.unwrap_or(self.card);
		crate::focus::focus(ui, first);
	}
}

impl<A: HasUi> Dialog<A> {
	/// Mounts the dialog over `scope` (which must be a positioned element:
	/// the layer is `position:absolute; inset:0` in it) and moves focus in.
	pub fn open(self, ui: &mut Ui<A>, scope: NodeId) -> DialogHandle {
		tracing::debug!(title = %self.title, "dialog opened");
		let restore = ui.focused();
		let layer = div(ui, scope, "mdl-layer");
		crate::motion::prepare_leave(ui, layer);
		ui.toggle_class(layer, "alert", self.alert);
		let card = div(ui, layer, "mdl");
		let shape = if self.alert {
			"mdl-alert"
		} else {
			self.size.class()
		};
		ui.add_class(card, shape);
		ui.toggle_class(card, "danger", self.danger);
		ui.set_attr(card, "role", "dialog");
		ui.set_attr(card, "aria-modal", "true");
		ui.set_attr(card, "aria-label", self.title.clone());
		ui.set_attr(card, "tabindex", "-1");

		let head = ui.create(Tag::Header);
		ui.add_class(head, "mdl-head");
		ui.append(card, head);
		if let Some(icon) = self.icon {
			let tile = ui.create(Tag::Span);
			ui.add_class(tile, "mdl-ic");
			ui.set_attr(tile, "aria-hidden", "true");
			ui.append(head, tile);
			super::decorative_icon(ui, icon, tile);
		}
		let titles = div(ui, head, "mdl-titles");
		let h = ui.create(Tag::H2);
		ui.add_class(h, "mdl-t");
		let title = ui.append_text(h, &self.title);
		ui.append(titles, h);
		let subtitle = ui.create(Tag::P);
		ui.add_class(subtitle, "mdl-sub");
		ui.append(titles, subtitle);
		let tabs = self.tabs.map(|(options, value, f)| {
			let seg = Segmented::default()
				.options(options)
				.value(value)
				.on_change(move |app: &mut A, v| f(app, v));
			let seg = Component::mount(seg, ui, head);
			ui.add_class(seg.root, "mode-seg");
			ui.add_class(seg.root, "mdl-tabs");
			seg
		});
		let x = (!self.alert).then(|| {
			let x = ui.create(Tag::Button);
			ui.add_class(x, "icon-btn");
			ui.add_class(x, "mdl-x");
			let close = stencil_i18n::tr!("action.close");
			ui.set_attr(x, "title", format!("{close}  Esc"));
			ui.set_attr(x, "aria-label", close);
			super::decorative_glyph(ui, |g| g.close, x);
			ui.append(head, x);
			x
		});

		let body = div(ui, card, "mdl-body");
		let error = div(ui, card, "mdl-err");
		ui.set_attr(error, "role", "alert");
		ui.set_attr(error, "hidden", true);
		super::decorative_glyph(ui, |g| g.warn, error);
		let msg = ui.create(Tag::Span);
		ui.add_class(msg, "mono");
		let error_text = ui.append_text(msg, "");
		ui.append(error, msg);

		let foot = ui.create(Tag::Footer);
		ui.add_class(foot, "mdl-foot");
		let buttons = self.extras.len()
			+ usize::from(self.cancel.is_some())
			+ usize::from(self.primary.is_some());
		ui.toggle_class(foot, "stack", self.alert && buttons > 2);
		ui.append(card, foot);
		let lead = div(ui, foot, "mdl-lead");
		let mut handle = DialogHandle {
			layer,
			card,
			body,
			foot,
			primary: None,
			tabs,
			title,
			subtitle,
			error,
			error_text,
			restore,
		};
		handle.set_subtitle(ui, self.subtitle.as_deref());
		for extra in self.extras {
			let parent = match extra.side {
				Side::Lead => lead,
				Side::Trail => foot,
			};
			let b = button(ui, parent, &extra.label, "btn sm quiet");
			if let Some(t) = extra.title {
				ui.set_attr(b, "title", t);
			}
			let f = extra.on_click;
			ui.on(b, EventKind::Click, move |app: &mut A, _| f(app));
		}
		let on_close = self.on_close;
		// Closing needs only the layer and the focus to restore, both set.
		let closing = handle;
		let dismiss = move |app: &mut A| {
			closing.close(app.ui());
			if let Some(f) = &on_close {
				f(app);
			}
		};
		if let Some(label) = &self.cancel {
			let b = button(ui, foot, label, "btn sm mdl-cancel");
			let d = dismiss.clone();
			ui.on(b, EventKind::Click, move |app: &mut A, _| d(app));
		}
		let primary = self.primary.map(|(label, f)| {
			let class = if self.danger {
				"btn sm accent mdl-go bad"
			} else {
				"btn sm accent mdl-go"
			};
			let b = button(ui, foot, &label, class);
			if self.alert {
				ui.set_attr(b, "title", format!("{label}  ⏎"));
			} else {
				ui.set_attr(b, "title", format!("{label}  ⌘⏎"));
				let kbd = ui.create(Tag::Span);
				ui.add_class(kbd, "kbd");
				ui.set_attr(kbd, "aria-hidden", "true");
				ui.append_text(kbd, "⌘⏎");
				ui.append(b, kbd);
			}
			let run = Rc::clone(&f);
			ui.on(b, EventKind::Click, move |app: &mut A, _| run(app));
			(b, f)
		});
		handle.primary = primary.as_ref().map(|(b, _)| *b);
		if let Some(x) = x {
			let d = dismiss.clone();
			ui.on(x, EventKind::Click, move |app: &mut A, _| d(app));
		}

		// The dimmed scope takes no input: a press there keeps focus in the
		// card and nudges it.
		let backdrop_dismiss = self.dismiss_on_backdrop;
		let backdrop_close = dismiss.clone();
		ui.on(layer, EventKind::PointerDown, move |app: &mut A, ev: &mut Event| {
			if ev.target == layer {
				ev.prevent();
				ev.stop();
				if backdrop_dismiss {
					backdrop_close(app);
				} else {
					handle.shake(app.ui());
				}
			}
		});
		let run = primary;
		let alert = self.alert;
		let on_escape = self.on_escape;
		let layer_escape = on_escape.clone();
		let layer_dismiss = dismiss.clone();
		super::popover::register_layer(
			ui,
			layer,
			Rc::new(move |app: &mut A| {
				if !layer_escape.as_ref().is_some_and(|f| f(app)) {
					layer_dismiss(app);
				}
			}),
		);
		ui.on(card, EventKind::KeyDown, move |app: &mut A, ev: &mut Event| {
			let Some(key) = ev.key else {
				return;
			};
			let chord = ev.mods.primary || ev.mods.secondary;
			match key {
				Key::Escape if !chord => {
					super::popover::dismiss_top_layer(app);
				},
				Key::Enter if chord => {
					if let Some((b, f)) = &run {
						if app.ui().attr(*b, "disabled").is_some() {
							handle.shake(app.ui());
						} else {
							f(app);
						}
					}
				},
				Key::Tab if !chord && !ev.mods.alt => {
					crate::focus::cycle(app.ui(), card, !ev.mods.shift);
				},
				Key::Up | Key::Down | Key::Left | Key::Right
					if alert && !chord && !ev.mods.alt && !ev.mods.shift =>
				{
					step(app.ui(), foot, matches!(key, Key::Down | Key::Right));
				},
				_ => return,
			}
			ev.prevent();
			ev.stop();
		});
		if let Some(build) = self.body {
			build(ui, body);
		}
		handle.focus_first(ui);
		handle
	}
}

/// Moves focus to the button before or (`down`) after the focused one in an
/// alert's footer `foot`, in reading order on screen (top to bottom, then
/// left to right), stopping at either end; from outside, to the first or
/// last button.
fn step<A: 'static>(ui: &mut Ui<A>, foot: NodeId, down: bool) {
	let mut stack: Vec<((f32, f32), NodeId)> = crate::focus::focusables(ui, foot)
		.into_iter()
		.map(|n| {
			let r = ui.rect(n);
			((r.y, r.x), n)
		})
		.collect();
	stack.sort_by(|a, b| a.0.0.total_cmp(&b.0.0).then(a.0.1.total_cmp(&b.0.1)));
	let last = stack.len().saturating_sub(1);
	let at = ui
		.focused()
		.and_then(|f| stack.iter().position(|&(_, n)| n == f));
	let next = match at {
		Some(i) if down => (i + 1).min(last),
		Some(i) => i.saturating_sub(1),
		None if down => 0,
		None => last,
	};
	if let Some(&(_, n)) = stack.get(next) {
		crate::focus::focus(ui, n);
	}
}

/// Appends `<div class="…">` to `parent`.
fn div<A: 'static>(ui: &mut Ui<A>, parent: NodeId, class: &str) -> NodeId {
	let n = ui.create(Tag::Div);
	for c in class.split_whitespace() {
		ui.add_class(n, c);
	}
	ui.append(parent, n);
	n
}

/// Appends `<button class="…">label</button>` to `parent`.
fn button<A: 'static>(ui: &mut Ui<A>, parent: NodeId, label: &str, class: &str) -> NodeId {
	let b = ui.create(Tag::Button);
	for c in class.split_whitespace() {
		ui.add_class(b, c);
	}
	ui.append_text(b, label);
	ui.append(parent, b);
	b
}

#[cfg(test)]
mod tests {
	use std::{cell::RefCell, rc::Rc};

	use stencil_ui::{Component, HasUi, InputEvent, Key, Modifiers, Tag, Ui};

	use super::Dialog;
	use crate::TextField;

	/// Minimal app logging dialog events.
	struct App {
		/// The UI under test.
		ui:  Ui<Self>,
		/// What ran.
		log: Rc<RefCell<Vec<&'static str>>>,
	}

	impl HasUi for App {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	fn press(app: &mut App, key: Key, mods: Modifiers) {
		let event = InputEvent::KeyDown { key, mods, repeat: false, physical: Default::default() };
		Ui::handle_input(app, event);
	}

	#[test]
	fn focus_is_trapped_and_keys_run_the_actions() {
		let mut app = App { ui: Ui::new(), log: Rc::default() };
		crate::install(&mut app.ui, &[&crate::testing::GEIST]);
		app.ui.set_viewport(900.0, 700.0, 1.0);
		let body = app.ui.body();
		let outside = app.ui.create(Tag::Button);
		app.ui.append(body, outside);
		let scope = app.ui.create(Tag::Div);
		app.ui
			.set_style(scope, "position:relative;width:600px;height:500px");
		app.ui.append(body, scope);
		app.ui.focus(outside);
		app.ui.update(0.0);
		let (a, b) = (Rc::clone(&app.log), Rc::clone(&app.log));
		let dlg = Dialog::new("Create index")
			.primary("Create", move |_: &mut App| a.borrow_mut().push("primary"))
			.on_close(move |_: &mut App| b.borrow_mut().push("closed"))
			.body(|ui, body| {
				Component::mount(TextField::<App>::default().label("Name"), ui, body);
			})
			.open(&mut app.ui, scope);
		let input = app.ui.focused().expect("focus moved in");
		assert_eq!(app.ui.node(input).tag(), Some(Tag::Input), "the first field takes focus");

		// Tab cycles field → Cancel → Create → × (tree order: the header
		// first) → field, never leaving.
		let mut seen = Vec::new();
		for _ in 0..4 {
			press(&mut app, Key::Tab, Modifiers::default());
			seen.push(app.ui.focused().expect("focused"));
		}
		assert_eq!(seen[3], input);
		assert_eq!(Some(seen[1]), dlg.primary);
		press(&mut app, Key::Tab, Modifiers { shift: true, ..Modifiers::default() });
		assert_eq!(app.ui.focused(), Some(seen[2]), "⇧Tab wraps backwards");

		press(&mut app, Key::Enter, Modifiers { primary: true, ..Modifiers::default() });
		dlg.set_primary_enabled(&mut app.ui, false);
		press(&mut app, Key::Enter, Modifiers { primary: true, ..Modifiers::default() });
		assert_eq!(*app.log.borrow(), ["primary"], "a disabled primary does not run");
		press(&mut app, Key::Escape, Modifiers::default());
		assert_eq!(*app.log.borrow(), ["primary", "closed"]);
		assert!(!dlg.is_open(&app.ui));
		assert_eq!(app.ui.focused(), Some(outside), "focus goes back");
	}
}
