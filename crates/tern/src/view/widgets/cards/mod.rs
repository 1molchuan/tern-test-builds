//! Widget cards: what a widget in the bar tells when the pointer rests on it,
//! or a click on it asks: a glass card above the widget (`.wgc`, a kit
//! [`Popover`]), its content the widget's own ([`Card`], one module per
//! widget) and brought up to date in place while it shows.
//!
//! - The pointer resting [`DELAY_MS`] on a widget shows its card; while one
//!   shows, moving to another widget moves it there at once, and for
//!   [`WARM_MS`] after one hid the next rests no time. It stays while the
//!   pointer is on its widget or on the card, and goes [`GRACE_MS`] after it
//!   left both: the house hover card's timing (`files::flyout`).
//! - A click on a widget (one without an action of its own, such as a plugin's
//!   command) pins its card: it stays until a press outside it, Esc, or another
//!   click on the widget.
//! - None shows while the editor or a menu is open, or for touch, which has no
//!   hover (a tap pins it).
//!
//! The card reads in [`super::sync`], with the faces: [`Card::read`] takes
//! what it shows from the same [`Cx`], and [`Card::paint`] draws it only
//! when that changed. Plugins' widgets get a [`Plain`] card (their tooltip,
//! as rows, or their view's `card` rows).
//!
//! Styles: `styles/widget-cards.css` (the frame and the parts every card
//! shares: `.wgc-head`, `.wgc-hero`, `.wgc-sec`, `.wgc-row`, `.wgc-meter`,
//! `.wgc-spark`, `.wgc-foot`), then one sheet per widget's card
//! (`styles/cards/<widget>.css`, its classes prefixed `wgc-<widget>-`).

mod agents;
mod clock;
mod cpu;
mod cwd;
mod disk;
mod git;
mod gpu;
mod lines;
mod load;
mod lsp;
mod memory;
mod network;
mod run;
mod size;
mod status;
mod usage;
mod version;

use stencil_i18n::tr;
use stencil_kit::{
	Popover, PopoverAnchor, PopoverDismiss, PopoverHandle,
	motion::{self, Frame, frames, timing, translate},
};
use stencil_plugins::widget::{CardRow, WidgetAction};
use stencil_termview::TermHost as _;
use stencil_ui::{
	Event, EventKind, NodeId, PointerType, Ui,
	anim::Fill,
	css::Property,
	gfx::{Rect, Size},
	input::{HoverTiming, HoverWatch},
	placement::Side,
	ui,
};

pub use super::draw::glyph_into;
use super::{
	Tern,
	draw::{Face, Glyph},
	face::{self, Cx},
};
use crate::{
	plugins::PaneInput,
	widgets::{Builtin, Kind, Placed},
};

/// How long (ms) the pointer rests on a widget before its card shows.
pub const DELAY_MS: f64 = 350.0;
/// How long (ms) after a card hid the next one shows without a rest.
pub const WARM_MS: f64 = 200.0;
/// How long (ms) a card waits for the pointer to come back to its widget or
/// onto it.
pub const GRACE_MS: f64 = 150.0;
/// How long (ms) a card takes to rise in.
const RISE_MS: f64 = 180.0;

/// A widget's card content: reads what it shows from the widget's [`Cx`],
/// and draws it into the card in place.
///
/// Each widget's module returns one from its `card` constructor; the card
/// calls [`Card::read`] on every bar sync while it shows (feeds arriving,
/// panes changing, the clock's minute), then [`Card::paint`] when that read
/// reported a change.
pub trait Card {
	/// Takes what the card shows from `cx`, keeping it for
	/// [`Card::paint`]; whether that differs from what it last painted (the
	/// first read always does).
	fn read(&mut self, cx: &Cx<'_>) -> bool;
	/// Draws what [`Card::read`] took into the card's `body` (`.wgc`, empty
	/// on the first paint), updating what it drew before in place.
	fn paint(&mut self, ui: &mut Ui<Tern>, body: NodeId);
	/// Whether a background read it started is still out: the `widgets card`
	/// command settles once none is, so a scenario shoots what it read.
	#[cfg(native)]
	fn busy(&self) -> bool {
		false
	}
}

/// The widget cards: the hover timing, and the card showing.
#[derive(Default)]
pub struct Cards {
	/// What the pointer does over the bar and the card.
	watch: HoverWatch<u64>,
	/// The card showing.
	shown: Option<Shown>,
	/// The pointer moved since the card last caught up with it: [`settle`]
	/// is on its way ([`follow`]).
	noted: bool,
	/// The last pointer over the bar was a finger.
	touch: bool,
}

/// The card showing.
struct Shown {
	/// The widget's slot key.
	key:     u64,
	/// The widget's id (`state`).
	id:      String,
	/// The popover.
	handle:  PopoverHandle,
	/// Its content; taken out while [`super::draw_all`] reads it.
	card:    Option<Box<dyn Card>>,
	/// A click pinned it: the pointer leaving does not hide it.
	pinned:  bool,
	/// [`Card::paint`] ran once.
	painted: bool,
	/// The layout [`fit`] last placed it for; `None` until it places it
	/// again (shown, or painted with new content).
	spot:    Option<Spot>,
}

/// The layout a card showing was placed for: [`fit`] places it again only
/// once one of these moved.
#[derive(Clone, Copy, PartialEq)]
struct Spot {
	/// Its widget's box (viewport px).
	anchor: Rect,
	/// The viewport.
	view:   Size,
	/// Its own box as laid out after the placing; `None` until the next
	/// fit reads it (the placing's own writes lay out after it).
	size:   Option<Size>,
}

/// The card content for widget `placed`, if it has one (not the spacer, nor
/// a widget this build doesn't know).
fn card(placed: &Placed) -> Option<Box<dyn Card>> {
	Some(match placed.kind()? {
		Kind::Builtin(b) => match b {
			Builtin::Cwd => cwd::card(),
			Builtin::Git => git::card(),
			Builtin::Lsp => lsp::card(),
			Builtin::Run => run::card(),
			Builtin::Lines => lines::card(),
			Builtin::Size => size::card(),
			Builtin::Status => status::card(),
			Builtin::Cpu => cpu::card(),
			Builtin::Memory => memory::card(),
			Builtin::Gpu => gpu::card(),
			Builtin::Disk => disk::card(),
			Builtin::Network => network::card(),
			Builtin::Load => load::card(),
			Builtin::Agents => agents::card(),
			Builtin::Clock => clock::card(),
			Builtin::Version => version::card(),
			Builtin::Spacer => return None,
		},
		Kind::Usage(provider) => usage::card(provider),
		Kind::Plugin { .. } => Box::new(Plain::new(placed.clone())),
	})
}

/// Whether widget `placed` has a card.
pub fn has_card(placed: &Placed) -> bool {
	match placed.kind() {
		Some(Kind::Builtin(b)) => b != Builtin::Spacer,
		Some(Kind::Usage(_) | Kind::Plugin { .. }) => true,
		None => false,
	}
}

/// Listens on the bar (`#widgetbar`) for the pointer resting on a widget.
pub fn attach(ui: &mut Ui<Tern>, bar: NodeId) {
	ui.on(bar, EventKind::PointerMove, moved);
	ui.on(bar, EventKind::PointerLeave, |app: &mut Tern, _: &mut Event| follow(app));
}

/// A pointer move over the bar or the card.
fn moved(app: &mut Tern, ev: &mut Event) {
	app.widgets.cards.touch = ev.pointer.kind == PointerType::Touch;
	follow(app);
}

/// Notes that the pointer moved over the bar or the card: [`settle`] runs
/// once before the next frame, however many moves arrive until then.
fn follow(app: &mut Tern) {
	if std::mem::replace(&mut app.widgets.cards.noted, true) {
		return;
	}
	app.ui.after(0.0, |app: &mut Tern| {
		app.widgets.cards.noted = false;
		settle(app);
	});
}

/// Whether no card may show: the editor or a menu is open, or the window
/// has no bar ([`super::has_bar`]), an empty one, or one put away.
const fn blocked(app: &Tern) -> bool {
	super::editing(app)
		|| super::super::menus::is_open(app)
		|| !super::has_bar(app)
		|| app.widgets.slots.is_empty()
		|| app.session.settings.widgets_hidden
}

/// What the pointer is over.
enum Under {
	/// The card.
	Card,
	/// The widget keyed `.0` (one with a card).
	Slot(u64),
	/// Anything else.
	Away,
}

/// What the pointer is over: the card, a widget of the bar with a card, or
/// anything else.
fn under(app: &Tern) -> Under {
	let Some(hovered) = app.ui.input().hovered().filter(|&n| app.ui.contains(n)) else {
		return Under::Away;
	};
	if let Some(shown) = &app.widgets.cards.shown
		&& app
			.ui
			.inclusive_ancestors(hovered)
			.any(|a| a == shown.handle.root)
	{
		return Under::Card;
	}
	let Some(root) = app.ui.closest(hovered, ".wg") else {
		return Under::Away;
	};
	app.widgets
		.slots
		.iter()
		.find(|s| s.root == root && has_card(&s.placed))
		.map_or(Under::Away, |s| Under::Slot(s.key))
}

/// Brings the card up to where the pointer is (see the module docs):
/// [`follow`] asks for it, and its own timers call it again when a rest or
/// the grace runs out.
fn settle(app: &mut Tern) {
	if blocked(app) || app.widgets.cards.touch {
		app.widgets.cards.watch.clear();
		if app.widgets.cards.shown.as_ref().is_some_and(|s| !s.pinned) {
			close(app);
		}
		return;
	}
	if app.widgets.cards.shown.as_ref().is_some_and(|s| s.pinned) {
		return;
	}
	let now = app.ui.now;
	let host = match under(app) {
		Under::Card => app.widgets.cards.shown.as_ref().map(|s| s.key),
		Under::Slot(key) => Some(key),
		Under::Away => None,
	};
	let cards = &mut app.widgets.cards;
	let previous = cards.watch.due();
	cards.watch.follow(
		host,
		now,
		HoverTiming { delay: DELAY_MS, warm: WARM_MS, grace: GRACE_MS },
		true,
		false,
	);
	let want = cards.watch.shown().copied();
	let due = cards.watch.due();
	let showing = cards.shown.as_ref().map(|s| s.key);
	if want != showing {
		match want {
			Some(key) => show(app, key, false),
			None => close(app),
		}
	}
	if let Some(due) = due.filter(|due| Some(*due) != previous) {
		app.ui.after((due - now).max(0.0), settle);
	}
}

/// Shows widget `key`'s card (`pinned`: a click asked for it), in place of
/// the one showing; it rises in unless it replaces one.
fn show(app: &mut Tern, key: u64, pinned: bool) {
	let Some(slot) = app.widgets.slots.iter().find(|s| s.key == key) else {
		return;
	};
	let (root, placed) = (slot.root, slot.placed.clone());
	let Some(content) = card(&placed) else {
		return;
	};
	let warm = app.widgets.cards.shown.is_some();
	close(app);
	let top = super::at_top(app);
	let name = super::name(app, &placed);
	let handle = Popover::new()
		.anchor(PopoverAnchor::Node(root))
		.prefer(if top { Side::Below } else { Side::Above })
		.dismiss(PopoverDismiss::Light { invoker: Some(root) })
		.role("dialog", name)
		.on_close(move |app: &mut Tern| dismissed(app, key))
		.open(&mut app.ui);
	let ui = &mut app.ui;
	ui.add_class(handle.root, "wgc");
	ui.set_attr(handle.root, "data-widget", placed.id.clone());
	ui.on(handle.root, EventKind::PointerMove, moved);
	ui.on(handle.root, EventKind::PointerLeave, |app: &mut Tern, _: &mut Event| follow(app));
	ui.set_attr(root, "aria-expanded", "true");
	ui.add_class(root, "open");
	HoverWatch::<u64>::suppress_tooltip(ui, root, true);
	if !warm {
		let rise = frames([
			Frame::new()
				.set(Property::Transform, translate(0.0, if top { -4.0 } else { 4.0 }))
				.set(Property::Opacity, "0"),
			Frame::new()
				.set(Property::Transform, translate(0.0, 0.0))
				.set(Property::Opacity, "1"),
		]);
		ui.animate(handle.root, rise, timing(RISE_MS, motion::OUT, Fill::Backwards));
	}
	app.widgets.cards.shown = Some(Shown {
		key,
		id: placed.id,
		handle,
		card: Some(content),
		pinned,
		painted: false,
		spot: None,
	});
	super::sync(app);
}

/// Hides the card showing, if any.
pub fn close(app: &mut Tern) {
	let Some(shown) = app.widgets.cards.shown.take() else {
		return;
	};
	shown.handle.close(&mut app.ui);
	if let Some(slot) = app.widgets.slots.iter().find(|s| s.key == shown.key)
		&& app.ui.contains(slot.root)
	{
		app.ui.remove_attr(slot.root, "aria-expanded");
		app.ui.remove_class(slot.root, "open");
		HoverWatch::<u64>::suppress_tooltip(&mut app.ui, slot.root, false);
	}
}

/// The card of widget `key` was dismissed (Esc, a press outside it), or the
/// widget did what its click does: the card hides, and the widget shows
/// none again until the pointer leaves it.
pub fn dismissed(app: &mut Tern, key: u64) {
	if app
		.widgets
		.cards
		.shown
		.as_ref()
		.is_some_and(|s| s.key == key)
	{
		close(app);
	}
	let now = app.ui.now;
	app.widgets.cards.watch.dismiss(Some(key), now, WARM_MS);
}

/// A click on widget `key`: pins its card, or hides it when it was pinned.
pub fn toggle(app: &mut Tern, key: u64) {
	let now = app.ui.now;
	match app.widgets.cards.shown.as_mut() {
		Some(shown) if shown.key == key && shown.pinned => {
			close(app);
			app.widgets.cards.watch.dismiss(Some(key), now, WARM_MS);
		},
		Some(shown) if shown.key == key => shown.pinned = true,
		_ => show(app, key, true),
	}
}

/// Pins the card of the first widget with id `id` (the `widgets card`
/// command); `false` when no widget the bar shows has that id and a card.
#[cfg(native)]
pub fn open(app: &mut Tern, id: &str) -> bool {
	let Some(key) = app
		.widgets
		.slots
		.iter()
		.find(|s| s.placed.id == id && has_card(&s.placed) && !app.ui.has_class(s.root, "blank"))
		.map(|s| s.key)
	else {
		return false;
	};
	if app
		.widgets
		.cards
		.shown
		.as_ref()
		.is_none_or(|s| s.key != key)
	{
		show(app, key, true);
	}
	if let Some(shown) = app.widgets.cards.shown.as_mut() {
		shown.pinned = true;
	}
	true
}

/// The id of the widget whose card shows.
pub fn shown(app: &Tern) -> Option<&str> {
	app.widgets.cards.shown.as_ref().map(|s| s.id.as_str())
}

/// Whether the card showing waits on a background read ([`Card::busy`]).
#[cfg(native)]
pub fn busy(app: &Tern) -> bool {
	app.widgets
		.cards
		.shown
		.as_ref()
		.and_then(|s| s.card.as_ref())
		.is_some_and(|c| c.busy())
}

/// Takes the showing card's content out for [`super::draw_all`] to read
/// beside the faces; [`give`] puts it back.
pub(super) fn take(app: &mut Tern) -> Option<Box<dyn Card>> {
	app.widgets.cards.shown.as_mut()?.card.take()
}

/// Puts the content [`take`] took back, painting it first when its read
/// brought a change (`changed`); [`fit`] keeps the card on its widget once
/// the frame is laid out.
pub(super) fn give(app: &mut Tern, card: Option<Box<dyn Card>>, changed: bool) {
	let Some(mut card) = card else {
		return;
	};
	let Some(shown) = app.widgets.cards.shown.as_mut() else {
		return;
	};
	let Some(root) = app
		.widgets
		.slots
		.iter()
		.find(|s| s.key == shown.key)
		.map(|s| s.root)
	else {
		return;
	};
	// A widget with nothing to show hides from the bar: its card goes too.
	if app.ui.has_class(root, "blank") {
		close(app);
		return;
	}
	if changed || !shown.painted {
		card.paint(&mut app.ui, shown.handle.root);
		shown.painted = true;
		shown.spot = None;
	}
	shown.card = Some(card);
}

/// Keeps the card showing on its widget, from the frame's layout
/// ([`stencil_window::Doc::fit`]): placing it reads layout, which a sync
/// would force in the middle of a render. It places it again only when it
/// was painted anew or its widget, the viewport or its own laid-out size
/// moved: placing rewrites its `max-height`, which lays it out again.
pub(super) fn fit(app: &mut Tern) {
	let Some(shown) = &app.widgets.cards.shown else {
		return;
	};
	let Some(root) = app
		.widgets
		.slots
		.iter()
		.find(|s| s.key == shown.key)
		.map(|s| s.root)
	else {
		return;
	};
	let card = shown.handle.root;
	if !app.ui.contains(root) || !app.ui.contains(card) {
		return;
	}
	let anchor = app.ui.rect(root);
	let view = app.ui.viewport;
	let size = app.ui.box_size(card);
	let Tern { ui, widgets, .. } = app;
	let Some(shown) = widgets.cards.shown.as_mut() else {
		return;
	};
	match &mut shown.spot {
		Some(spot) if spot.anchor == anchor && spot.view == view => match spot.size {
			Some(laid) if laid == size => {},
			Some(_) => {
				shown.handle.reposition(ui, PopoverAnchor::Rect(anchor));
				spot.size = None;
			},
			None => spot.size = Some(size),
		},
		_ => {
			shown.handle.reposition(ui, PopoverAnchor::Rect(anchor));
			shown.spot = Some(Spot { anchor, view, size: None });
		},
	}
}

/// Hides a card whose widget left the bar, or every card while none may
/// show.
pub(super) fn sync(app: &mut Tern) {
	let Some(shown) = &app.widgets.cards.shown else {
		return;
	};
	let gone = !app.widgets.slots.iter().any(|s| s.key == shown.key);
	if gone || blocked(app) {
		close(app);
		app.widgets.cards.watch.clear();
	}
}

/// A card telling what a widget's tooltip tells: its icon and name, then
/// each line of its tooltip as a row (`Label: value` split into its label
/// and value). Plugins' widgets show it, with the rows of their view's
/// `card` in place of the tooltip's when it has some: a label, a text that
/// may link (opened as a plugin view's `href` span opens) and buttons whose
/// clicks reach the plugin ([`crate::plugins::widget_action`]).
///
/// Styles: `styles/cards/plugin.css`.
pub struct Plain {
	/// The widget.
	placed: Placed,
	/// Its icon.
	glyph:  Option<Glyph>,
	/// Its name.
	name:   String,
	/// Its tooltip's lines.
	lines:  Vec<String>,
	/// A plugin widget's card rows.
	rows:   Vec<CardRow>,
	/// Its rows' buttons reach the plugin (else they show disabled).
	acts:   bool,
}

impl Plain {
	/// The plain card for widget `placed`.
	pub const fn new(placed: Placed) -> Self {
		Self {
			placed,
			glyph: None,
			name: String::new(),
			lines: Vec::new(),
			rows: Vec::new(),
			acts: false,
		}
	}
}

impl Card for Plain {
	fn read(&mut self, cx: &Cx<'_>) -> bool {
		let face = face::face(cx, &self.placed);
		let (glyph, title) = match &face {
			Face::Meter(m, _) => (m.icon.clone(), m.title.clone()),
			Face::Tree(t) => (None, t.title.clone()),
			Face::Cwd(line) => (None, line.title.clone()),
			Face::Run(run) => (None, run.line.title.clone()),
			Face::Segments(segments) => {
				let text: Vec<&str> = segments.iter().map(|s| s.text.as_str()).collect();
				(None, text.join("\n"))
			},
			Face::Git(_) | Face::Blank(_) | Face::Spacer => (None, String::new()),
		};
		let glyph = glyph.or_else(|| match self.placed.kind() {
			Some(Kind::Builtin(b)) => Some(Glyph::Icon(b.icon())),
			_ => None,
		});
		let name = super::name(cx.app, &self.placed);
		let (rows, acts) = match self.placed.kind() {
			Some(Kind::Plugin { plugin, widget }) => {
				let pane = cx.pane.as_ref();
				let rows = crate::plugins::widget(cx.app, plugin, widget, pane)
					.map_or_default(|view| view.card);
				let buttons = rows.iter().any(|r| !r.actions.is_empty());
				let acts = buttons && crate::plugins::widget_acts(cx.app, plugin, widget, pane);
				(rows, acts)
			},
			_ => (Vec::new(), false),
		};
		let lines: Vec<String> = if rows.is_empty() {
			title
				.lines()
				.map(str::trim)
				.filter(|l| !l.is_empty())
				.map(str::to_owned)
				.collect()
		} else {
			Vec::new()
		};
		let changed = glyph != self.glyph
			|| name != self.name
			|| lines != self.lines
			|| rows != self.rows
			|| acts != self.acts;
		self.glyph = glyph;
		self.name = name;
		self.lines = lines;
		self.rows = rows;
		self.acts = acts;
		changed
	}

	fn paint(&mut self, ui: &mut Ui<Tern>, body: NodeId) {
		ui.clear_children(body);
		let h = ui!(ui, body =>
			<div class="wgc-head">
				<span ref=ico class="wgc-ico" aria-hidden="true"/>
				<span class="wgc-title">{self.name.clone()}</span>
			</div>
		);
		match &self.glyph {
			Some(glyph) => glyph_into(ui, h.ico, glyph),
			None => ui.add_class(h.ico, "none"),
		}
		if let Some(Kind::Plugin { plugin, widget }) = self.placed.kind()
			&& !self.rows.is_empty()
		{
			let sec = ui!(ui, body => <div class="wgc-sec wgc-plugin-rows"/>).root;
			for row in &self.rows {
				card_row(ui, sec, (plugin, widget), row, self.acts);
			}
			return;
		}
		if self.lines.is_empty() {
			return;
		}
		let sec = ui!(ui, body => <div class="wgc-sec"/>).root;
		for line in &self.lines {
			match line.split_once(": ") {
				Some((k, v)) => {
					ui!(ui, sec =>
						<div class="wgc-row">
							<span class="wgc-k">{k.to_owned()}</span>
							<span class="wgc-v">{v.to_owned()}</span>
						</div>
					);
				},
				None => {
					ui!(ui, sec => <div class="wgc-row"><span class="wgc-k">{line.clone()}</span></div>);
				},
			}
		}
	}
}

/// Draws card row `row` of plugin widget `owner` (`(plugin, widget)`) into
/// `sec`: its label, its text (a link when it has an `href`, opening on
/// ⌘-click, PC Ctrl-click, or a plain click as Settings › General › Links
/// says, as a plugin view's `href` span does) and its buttons, disabled
/// unless their clicks reach the plugin (`acts`).
fn card_row(ui: &mut Ui<Tern>, sec: NodeId, owner: (&str, &str), row: &CardRow, acts: bool) {
	let root = ui!(ui, sec => <div class="wgc-row wgc-plugin-row"/>).root;
	if let Some(tone) = &row.tone {
		ui.set_attr(root, "data-tone", tone.clone());
	}
	match &row.label {
		Some(label) => {
			ui!(ui, root => <span class="wgc-k">{label.clone()}</span>);
		},
		None => ui.add_class(root, "bare"),
	}
	let text = ui!(ui, root => <span class="wgc-v wgc-plugin-v">{row.text.clone()}</span>).root;
	if let Some(href) = &row.href {
		ui.add_class(text, "wgc-plugin-link");
		ui.set_attr(text, "title", stencil_surface::text::link_title(href));
		let href = href.clone();
		ui.on(text, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			if !(ev.mods.primary || (app.plain_links() && !ev.mods.shift)) {
				return;
			}
			ev.stop();
			close(app);
			let pane = app.session.focus_id().unwrap_or_default();
			app.open_url(pane, &href, ev.mods);
		});
	}
	let (plugin, widget) = owner;
	let row_id = row.id.clone().unwrap_or_default();
	for button in &row.actions {
		let b = ui!(ui, root =>
			<button class="wgc-btn wgc-plugin-act" type="button">{button.label.clone()}</button>
		)
		.root;
		if !acts {
			ui.set_attr(b, "disabled", true);
			ui.set_attr(
				b,
				"title",
				tr!("widgets.cards.update_tern_on_this_widget_s_host_to_use_its_buttons"),
			);
			continue;
		}
		let (plugin, widget, row, act) =
			(plugin.to_owned(), widget.to_owned(), row_id.clone(), button.id.clone());
		ui.on(b, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			let action =
				WidgetAction { widget: widget.clone(), row: row.clone(), act: act.clone() };
			let pane = app
				.session
				.focused()
				.map(|p| PaneInput::of(&app.session, p));
			crate::plugins::widget_action(app, &plugin, action, pane.as_ref());
		});
	}
}

#[cfg(test)]
mod tests {
	use std::path::PathBuf;

	use super::*;
	use crate::{session::Session, settings::Settings};

	/// A widget sync with a card showing reads no layout (that would force
	/// style and layout in the middle of a render); the frame's fit keeps
	/// the card on its widget, and places it again once the widget moves.
	#[test]
	fn a_sync_leaves_placing_the_card_to_the_frame() {
		let settings = Settings { widgets: vec![Placed::new("clock")], ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, PathBuf::from("/tmp"), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		stencil_window::update(&mut app, 0.0);
		let (key, widget) = (app.widgets.slots[0].key, app.widgets.slots[0].root);
		show(&mut app, key, true);
		stencil_window::update(&mut app, 100.0);
		let card = app
			.widgets
			.cards
			.shown
			.as_ref()
			.expect("the card shows")
			.handle
			.root;
		let body = app.ui.body();
		app.ui.style(body).set(Property::Opacity, 0.99);
		let flushes = app.ui.flush_times().flushes;
		super::super::sync(&mut app);
		assert_eq!(app.ui.flush_times().flushes, flushes, "the sync laid nothing out");
		let beside = |app: &mut Tern| {
			let (r, w) = (app.ui.rect(card), app.ui.rect(widget));
			assert!(r.w > 0.0 && r.h > 0.0, "{r:?}");
			assert!(r.y >= w.y + w.h || r.y + r.h <= w.y, "{r:?} beside {w:?}");
			assert!(r.x < w.x + w.w && r.x + r.w > w.x, "{r:?} over {w:?}");
		};
		stencil_window::update(&mut app, 200.0);
		beside(&mut app);
		app.ui.set_viewport(900.0, 700.0, 1.0);
		stencil_window::update(&mut app, 300.0);
		beside(&mut app);
	}
}
