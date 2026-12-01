//! The widget bar along the window's foot (`#widgetbar`) and its editor.
//!
//! The bar shows the widgets the settings place ([`crate::widgets`]), in
//! order, while it holds any (`html.tn-widgets`; never in the phone shell
//! or the quick terminal: [`has_bar`]) and the user has not put it away
//! ([`toggle`]: Show/hide widget bar, ⌘J):
//! the focused pane's directory, branch, last command, scrollback and grid
//! size ([`pane`]), plugins' status segments and widgets, the meters of the
//! focused pane's host, providers' usage from omp, the agents at work, the
//! clock, and flexible spaces that push what follows to the far end ([`face`]).
//! Each widget is a `.wg` element kept across renders and redrawn in place when
//! what it shows changes ([`draw`]); the feeds behind the meters, usage and
//! clock run only while a widget shows them ([`feeds`]). A widget naming
//! the directory or the branch takes them from the pane headers
//! (`html.tn-w-cwd`, `html.tn-w-git`): nothing is said twice.
//!
//! The editor ([`edit`]: the palette's Edit widgets…, the bar's menu,
//! Settings › Appearance) opens the bar even when empty, outlines it, and
//! raises a gallery of every widget above it: drag one into the bar, along
//! it to rearrange, or out of it to remove it; a widget's menu picks its
//! style. A secondary click on the bar opens the same menu outside it.
//!
//! Outside the editor, the pointer resting on a widget (or a click on it)
//! shows its card above it ([`cards`]): what the widget sums up, in full.
//!
//! Styles: `styles/widgets.css`.

mod cards;
mod draw;
mod edit;
mod face;
mod feeds;
pub(crate) use feeds::reattach;
mod pane;
#[cfg(native)]
mod script;
mod skins;
mod tree;

use stencil_i18n::tr;
use stencil_kit::MenuItem;
use stencil_ui::{Event, EventKind, Key, NodeId, PointerButton, Retention, Ui, ui};

#[cfg(native)]
pub use self::script::{Script, state};
use self::{
	draw::{Act, Face, Parts},
	face::Cx,
};
pub use self::{
	edit::{done, edit, editing},
	feeds::Feeds,
	pane::{Status, status},
};
use super::{Tern, keymap, menus};
use crate::{
	plugins::PaneInput,
	widgets::{Builtin, Kind, Look, Placed, StyleDef},
};

/// The widget bar: its elements, the widgets it shows, and their feeds.
#[derive(Default)]
pub struct Widgets {
	/// `#widgetbar`.
	bar:       NodeId,
	/// `.wg-row`, the widgets' row.
	row:       NodeId,
	/// `.wg-empty`, what an empty bar says in the editor.
	empty:     NodeId,
	/// The widgets shown, in order.
	slots:     Vec<Slot>,
	/// The next [`Slot::key`].
	keys:      u64,
	/// The pane widgets' facts last shown.
	facts:     Option<pane::Facts>,
	/// What feeds the meters, usage and clock.
	pub feeds: Feeds,
	/// The editor, while it is open.
	editor:    Option<edit::Editor>,
	/// The widgets' cards.
	cards:     cards::Cards,
	/// The widget whose menu previews a style (its key, the style's word):
	/// the pointer or the keys rest on that style's item.
	preview:   Option<(u64, &'static str)>,
	/// [`hidden`] as the menu bar's Widget Bar item last showed it.
	menu:      Option<bool>,
}

/// One widget in the bar.
struct Slot {
	/// What it is.
	placed: Placed,
	/// Its `.wg` element.
	root:   NodeId,
	/// Its key, steady while it stays in the bar (FLIP and handlers).
	key:    u64,
	/// Its drawn parts.
	parts:  Option<Parts>,
	/// What it shows.
	face:   Option<Face>,
	/// Its remove button while the editor is open.
	remove: Option<NodeId>,
}

/// Mounts the bar (hidden until it holds a widget).
pub fn mount(app: &mut Tern) {
	let body = app.ui.body();
	let ui = &mut app.ui;
	let r = ui!(ui, body =>
		<footer id="widgetbar" aria-label={tr!("widgets.mod.widgets")}>
			<div ref=row class="wg-row">
				<span ref=empty class="wg-empty" hidden>{tr!("widgets.mod.drag_widgets_here")}</span>
			</div>
		</footer>
	);
	// A change to a widget records the bar alone.
	ui.set_retention(r.root, Retention::FRAGMENT);
	ui.on(r.root, EventKind::PointerDown, bar_press);
	edit::attach(ui, r.root);
	cards::attach(ui, r.root);
	app.widgets.bar = r.root;
	app.widgets.row = r.row;
	app.widgets.empty = r.empty;
}

/// Whether window `app` has a widget bar: not the phone shell (its top bar
/// names the directory and branch) nor the quick terminal, a terminal alone.
pub const fn has_bar(app: &Tern) -> bool {
	!super::phone::on(app) && !app.is_quick()
}

/// Whether the widget bar runs along the window's top edge rather than its
/// foot (`Layout::Dock` puts the dock at the foot and moves widgets into the
/// title bar's strip).
pub(super) fn at_top(app: &Tern) -> bool {
	super::shell::layout(app) == Some(crate::settings::Layout::Dock)
}

/// Hands the feeds the window's wake (tagged for the widgets).
pub fn set_wake(app: &mut Tern, wake: stencil_thread::Wake) {
	app.widgets.feeds.set_wake(wake);
}

/// `#widgetbar`.
pub const fn bar(app: &Tern) -> NodeId {
	app.widgets.bar
}

/// Whether the user put the bar away ([`toggle`]), or `None` with no bar
/// to put away: none in this window ([`has_bar`]), or no widget in it.
pub fn hidden(app: &Tern) -> Option<bool> {
	let settings = &app.session.settings;
	(has_bar(app) && !settings.widgets.is_empty()).then_some(settings.widgets_hidden)
}

/// Puts the bar away, keeping its widgets, or shows it again, and saves it
/// ([`Settings::widgets_hidden`](crate::settings::Settings::widgets_hidden)).
/// The editor closes first; a toast names the keys that bring the bar back.
pub fn toggle(app: &mut Tern) {
	let Some(hidden) = hidden(app) else {
		return;
	};
	if editing(app) {
		done(app);
	}
	app.session.set_widgets_hidden(!hidden);
	if !hidden {
		let keys = super::commands::Command::WidgetBar.shortcut();
		let sub = if keys.is_empty() {
			tr!("widgets.mod.show_widget_bar_in_the_palette_brings_it_back").into_owned()
		} else {
			tr!("widgets.mod.brings_it_back", keys = stencil_i18n::Arg::display(&keys))
		};
		stencil_kit::toast(&mut app.ui, &tr!("widgets.mod.widget_bar_hidden"), &sub);
	}
	sync(app);
}

/// Takes what the feeds brought (the window's wake for the widgets) and
/// shows it; while a card shows, the wake may be its own background job's
/// ([`feeds::Feeds::wake`]), so the card reads again.
pub fn poll(app: &mut Tern) {
	if feeds::poll(app) || cards::shown(app).is_some() {
		sync(app);
	}
}

/// The post-layout work of a frame ([`stencil_window::Doc::fit`]): the card
/// showing keeps to its widget.
pub fn fit(app: &mut Tern) {
	cards::fit(app);
}

/// On app frames, including occlusion changes: pause out-of-sight meters.
pub fn tick(app: &mut Tern) {
	feeds::tick(app);
}

/// Brings the bar up to date with the settings and what its widgets show:
/// shows it while it holds a widget or the editor is open, keeps one
/// element per widget, and redraws those whose face changed.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("widgets_sync").entered();
	let bar = has_bar(app);
	// A window narrowed into the phone shell has none left to edit.
	if !bar && editing(app) {
		done(app);
		return;
	}
	reconcile(app);
	cards::sync(app);
	let editing = editing(app);
	let away = app.session.settings.widgets_hidden;
	let shows = bar && ((!app.widgets.slots.is_empty() && !away) || editing);
	let menu = hidden(app);
	if app.widgets.menu != menu {
		app.widgets.menu = menu;
		app.bar.set_bar(super::window::menu_bar(app));
	}
	let html = app.ui.root();
	app.ui.toggle_class(html, "tn-widgets", shows);
	let list = &app.session.settings.widgets;
	let (cwd, git) = (
		shows && crate::widgets::holds(list, Builtin::Cwd),
		shows && crate::widgets::holds(list, Builtin::Git),
	);
	app.ui.toggle_class(html, "tn-w-cwd", cwd);
	app.ui.toggle_class(html, "tn-w-git", git);
	let look = app.session.settings.widget_look;
	for each in Look::ALL {
		app.ui.toggle_class(html, each.class(), each == look);
	}
	// First: the meters drop another host's history before they draw.
	feeds::sync(app);
	if shows {
		draw_all(app, editing);
	}
}

/// Computes every widget's face (and the editor's previews) and redraws
/// the changed ones.
fn draw_all(app: &mut Tern, editing: bool) {
	let kinds: Vec<Option<Kind<'_>>> = app.widgets.slots.iter().map(|s| s.placed.kind()).collect();
	let paned = editing
		|| kinds.iter().any(|k| {
			matches!(
				k,
				Some(Kind::Builtin(
					Builtin::Cwd | Builtin::Git | Builtin::Run | Builtin::Lines | Builtin::Size
				))
			)
		});
	let plugged = editing
		|| kinds
			.iter()
			.any(|k| matches!(k, Some(Kind::Plugin { .. } | Kind::Builtin(Builtin::Status))));
	drop(kinds);
	let facts = paned.then(|| pane::facts(app, app.widgets.facts.as_ref()));
	let decls = if plugged {
		crate::plugins::widgets(app)
	} else {
		Vec::new()
	};
	let pane = plugged
		.then(|| {
			app.session
				.focused()
				.map(|p| PaneInput::of(&app.session, p))
		})
		.flatten();
	let now = stencil_time::clock::now();
	let mut card = cards::take(app);
	let cx = Cx { app, facts: facts.as_ref(), decls: &decls, pane: pane.clone(), now };
	let preview = app.widgets.preview;
	let (faces, words): (Vec<Face>, Vec<&'static str>) = app
		.widgets
		.slots
		.iter()
		.map(|s| {
			let placed = shown(s, preview);
			let face = face::named(app, face::face(&cx, &placed), &placed);
			(face, style_of(&placed))
		})
		.unzip();
	let read = card.as_mut().is_some_and(|c| c.read(&cx));
	let Tern { ui, widgets, .. } = app;
	for ((slot, face), word) in widgets.slots.iter_mut().zip(faces).zip(words) {
		ui.set_attr(slot.root, "data-style", word);
		if slot.face.as_ref() == Some(&face) {
			continue;
		}
		slot.parts = Some(draw::draw(ui, slot.root, slot.parts, slot.face.as_ref(), &face));
		ui.toggle_class(slot.root, "blank", face.blank());
		slot.face = Some(face);
	}
	// A widget shown after another, with no space between them, is `.next`:
	// the divided look draws a hairline before it.
	let mut after = false;
	for slot in &widgets.slots {
		let space = matches!(slot.face, Some(Face::Spacer));
		let shown = editing || !slot.face.as_ref().is_some_and(Face::blank);
		ui.toggle_class(slot.root, "next", shown && after && !space);
		if shown {
			after = !space;
		}
	}
	let empty = widgets.slots.is_empty();
	ui.set_attr(widgets.empty, "hidden", !(editing && empty));
	cards::give(app, card, read);
	if editing {
		edit::sync(app, &Seen { facts: facts.as_ref(), decls: &decls, pane, now });
	}
	app.widgets.facts = facts;
}

/// What slot `slot` shows: its widget, in the style a menu previews on it
/// (`preview`) if any.
fn shown(slot: &Slot, preview: Option<(u64, &'static str)>) -> Placed {
	let mut placed = slot.placed.clone();
	if let Some((key, word)) = preview
		&& key == slot.key
	{
		placed.style = Some(word.to_owned());
	}
	placed
}

/// Previews style `word` on widget `key` (its menu's item for it has the
/// highlight), or ends the preview (`None`).
fn preview(app: &mut Tern, key: u64, word: Option<&'static str>) {
	// A highlight that came in as its menu closed previews nothing.
	let next = word.map(|w| (key, w)).filter(|_| menus::is_open(app));
	if app.widgets.preview != next {
		app.widgets.preview = next;
		sync(app);
	}
}

/// A menu closed: whatever style it previewed goes back to the widget's
/// own (`menus` calls it; a chosen style was saved before).
pub fn menu_closed(app: &mut Tern) {
	if app.widgets.preview.take().is_some() {
		sync(app);
	}
}

/// What [`draw_all`] gathered for the faces, handed to the editor's
/// previews.
struct Seen<'a> {
	/// The pane widgets' facts.
	facts: Option<&'a pane::Facts>,
	/// The plugins' widgets.
	decls: &'a [crate::plugins::WidgetDecl],
	/// The focused pane as plugins see it.
	pane:  Option<PaneInput>,
	/// The time.
	now:   jiff::Timestamp,
}

impl Seen<'_> {
	/// The faces' context over `app`.
	fn cx<'a>(&'a self, app: &'a Tern) -> Cx<'a> {
		Cx { app, facts: self.facts, decls: self.decls, pane: self.pane.clone(), now: self.now }
	}
}

/// Keeps one `.wg` element per placed widget, in the settings' order: an
/// element whose widget stays (same id and style) is kept, with what it
/// shows; new ones mount, removed ones go.
fn reconcile(app: &mut Tern) {
	let list = &app.session.settings.widgets;
	let same = list.len() == app.widgets.slots.len()
		&& list
			.iter()
			.zip(&app.widgets.slots)
			.all(|(p, s)| *p == s.placed);
	if same {
		return;
	}
	let list = list.clone();
	let Tern { ui, widgets, .. } = app;
	let mut old: Vec<Option<Slot>> = std::mem::take(&mut widgets.slots)
		.into_iter()
		.map(Some)
		.collect();
	let mut slots = Vec::with_capacity(list.len());
	for placed in list {
		let kept = old
			.iter_mut()
			.find(|s| s.as_ref().is_some_and(|s| s.placed == placed))
			.and_then(Option::take);
		let slot = kept.unwrap_or_else(|| {
			widgets.keys += 1;
			mount_slot(ui, widgets.row, widgets.empty, placed, widgets.keys)
		});
		slots.push(slot);
	}
	for slot in old.into_iter().flatten() {
		ui.remove(slot.root);
	}
	let order: Vec<NodeId> = slots.iter().map(|s| s.root).collect();
	let shown: Vec<NodeId> = ui
		.children(widgets.row)
		.iter()
		.copied()
		.filter(|n| order.contains(n))
		.collect();
	if shown != order {
		for &root in &order {
			ui.insert_before(widgets.row, root, Some(widgets.empty));
		}
	}
	widgets.slots = slots;
}

/// Mounts a `.wg` element for `placed` (key `key`) into `row`, before the
/// empty bar's words (`empty`).
fn mount_slot(ui: &mut Ui<Tern>, row: NodeId, empty: NodeId, placed: Placed, key: u64) -> Slot {
	let style = style_of(&placed);
	let root =
		ui!(ui, row => <div class="wg" data-widget={placed.id.clone()} data-style={style}/>).root;
	// Before the empty bar's words, which stay last: a drag drops at the
	// bar's end by going before them.
	ui.insert_before(row, root, Some(empty));
	if cards::has_card(&placed) {
		ui.add_class(root, "carded");
		ui.set_attr(root, "role", "button");
		ui.set_attr(root, "aria-haspopup", "dialog");
	}
	ui.on(root, EventKind::Click, move |app: &mut Tern, ev: &mut Event| slot_click(app, key, ev));
	ui.on(root, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
		edit::press_slot(app, key, ev);
	});
	ui.on(root, EventKind::KeyDown, move |app: &mut Tern, ev: &mut Event| {
		edit::slot_key(app, key, ev);
	});
	Slot { placed, root, key, parts: None, face: None, remove: None }
}

/// The word of the style `placed` draws in: its own where its widget offers
/// it, else the widget's default (a plugin's offered styles are its
/// declaration's, so unknown here: its own generic style, else text).
fn style_of(placed: &Placed) -> &'static str {
	match placed.kind() {
		Some(kind @ (Kind::Builtin(_) | Kind::Usage(_))) => placed.style_in(skins::styles(kind)).word,
		Some(Kind::Plugin { .. }) | None => {
			skins::generic_style(placed.style.as_deref().unwrap_or_default()).word()
		},
	}
}

/// The styles widget `placed` offers, its default first.
fn styles(app: &Tern, placed: &Placed) -> Vec<StyleDef> {
	match placed.kind() {
		Some(kind @ (Kind::Builtin(_) | Kind::Usage(_))) => skins::styles(kind).to_vec(),
		Some(Kind::Plugin { plugin, widget }) => crate::plugins::widgets(app)
			.into_iter()
			.find(|d| d.plugin == plugin && d.id == widget)
			.map_or_default(|d| d.styles.iter().map(|s| s.def()).collect()),
		None => Vec::new(),
	}
}

/// What the editor and menus call widget `placed`.
fn name(app: &Tern, placed: &Placed) -> String {
	match placed.kind() {
		Some(Kind::Builtin(b)) => edit::builtin_name(b).into_owned(),
		Some(Kind::Usage(id)) => app
			.widgets
			.feeds
			.usage
			.as_ref()
			.and_then(|r| r.provider(id))
			.map_or_else(
				|| tr!("widgets.mod.usage_2", id = stencil_i18n::Arg::display(&id)),
				|p| tr!("widgets.mod.usage", value = stencil_i18n::Arg::display(&p.name),),
			),
		Some(Kind::Plugin { plugin, widget }) => crate::plugins::widgets(app)
			.into_iter()
			.find(|d| d.plugin == plugin && d.id == widget)
			.map_or_else(|| placed.id.clone(), |d| d.name),
		None => placed.id.clone(),
	}
}

/// Whether widget element `root` sits in the bar while its editor is open
/// (`#widgetbar.editing`), which makes every widget a button.
fn editing_root(ui: &Ui<Tern>, root: NodeId) -> bool {
	ui.closest(root, "#widgetbar.editing").is_some()
}

/// The slot keyed `key`'s index in the bar.
fn index_of(app: &Tern, key: u64) -> Option<usize> {
	app.widgets.slots.iter().position(|s| s.key == key)
}

/// A click on widget `key`: in the editor, its menu; else what the widget
/// does on a click (a plugin's command, the agent to see, the Branch
/// widget's review), its card going, or its card. A glimpse the click opens
/// (the review) stays open on presses on the widget, whose next click
/// decides.
fn slot_click(app: &mut Tern, key: u64, ev: &mut Event) {
	if editing(app) {
		ev.stop();
		edit::open_menu(app, key);
		return;
	}
	let Some(slot) = index_of(app, key).map(|at| &app.widgets.slots[at]) else {
		return;
	};
	let act = slot.face.as_ref().and_then(Face::click).cloned();
	let carded = cards::has_card(&slot.placed);
	let root = slot.root;
	if let Some(act) = act {
		ev.stop();
		cards::dismissed(app, key);
		super::glimpse::set_invoker(app, root);
		self::act(app, &act);
	} else if carded {
		ev.stop();
		cards::toggle(app, key);
	}
}

/// Does what a widget's click (or its action button) asks.
fn act(app: &mut Tern, act: &Act) {
	match act {
		Act::Command(command) => match command.parse::<keymap::Action>() {
			Ok(action) => super::keys::run(app, action),
			Err(err) => stencil_kit::toast_level(
				&mut app.ui,
				stencil_kit::ToastLevel::Error,
				&tr!("widgets.mod.a_widget_s_command_is_unknown"),
				&format!("{command}: {err}"),
			),
		},
		&Act::Focus(id) => {
			app.session.focus(id);
			app.render();
		},
		Act::Refresh => {
			feeds::fetch(app, true);
			sync(app);
		},
	}
}

/// A press on the bar: a secondary one (⌃-click on a Mac) opens its menu
/// for the widget under the pointer, outside the editor.
fn bar_press(app: &mut Tern, ev: &mut Event) {
	let secondary = ev.button == PointerButton::Secondary
		|| (cfg!(target_os = "macos") && ev.button == PointerButton::Primary && ev.mods.secondary);
	if !secondary || editing(app) {
		return;
	}
	ev.prevent();
	ev.stop();
	let hit = app
		.ui
		.hit_test(ev.x, ev.y)
		.and_then(|n| app.ui.closest(n, ".wg"));
	let key = app
		.widgets
		.slots
		.iter()
		.find(|s| Some(s.root) == hit)
		.map(|s| s.key);
	let mut items = key.map_or_default(|key| widget_items(app, key));
	if !items.is_empty() {
		items.push(MenuItem::separator());
	}
	items.push(
		MenuItem::new(tr!("widgets.mod.edit_widgets"))
			.lead(stencil_tern_icons::Icon::Sliders)
			.on_click(|app: &mut Tern| edit(app)),
	);
	if hidden(app).is_some() {
		let command = super::commands::Command::WidgetBar;
		items.push(
			MenuItem::new(tr!("widgets.mod.hide_widget_bar"))
				.lead(command.icon())
				.sub(menus::keycaps(command))
				.on_click(move |app: &mut Tern| command.run(app)),
		);
	}
	menus::open_at(app, ev.x, ev.y, items);
}

/// Widget `key`'s menu items: its name, its styles (when it offers more
/// than one, each previewed on the widget while it has the highlight), and
/// Remove.
fn widget_items(app: &Tern, key: u64) -> Vec<MenuItem<Tern>> {
	let Some(at) = index_of(app, key) else {
		return Vec::new();
	};
	let placed = &app.widgets.slots[at].placed;
	let offered = styles(app, placed);
	let current = placed.style_in(&offered);
	let mut items = vec![MenuItem::section(name(app, placed))];
	if offered.len() > 1 {
		for style in offered {
			items.push(
				MenuItem::new(match placed.kind() {
					Some(Kind::Builtin(_) | Kind::Usage(_)) => crate::i18n::t(style.label),
					_ => std::borrow::Cow::Borrowed(style.label),
				})
				.radio(style == current)
				.on_highlight(move |app: &mut Tern, on| {
					preview(app, key, on.then_some(style.word));
				})
				.on_click(move |app: &mut Tern| restyle(app, key, style)),
			);
		}
		items.push(MenuItem::separator());
	}
	items.push(
		MenuItem::new(tr!("widgets.mod.remove"))
			.lead(stencil_tern_icons::Icon::Trash)
			.danger()
			.on_click(move |app: &mut Tern| remove(app, key)),
	);
	items
}

/// Draws widget `key` in `style` from now on.
fn restyle(app: &mut Tern, key: u64, style: StyleDef) {
	let Some(at) = index_of(app, key) else {
		return;
	};
	let mut list = app.session.settings.widgets.clone();
	let offered = styles(app, &list[at]);
	// The default is stored as none, so a later default reaches it.
	list[at].style = (offered.first() != Some(&style)).then(|| style.word.to_owned());
	app.widgets.preview = None;
	set(app, list);
}

/// Takes widget `key` out of the bar.
fn remove(app: &mut Tern, key: u64) {
	let Some(at) = index_of(app, key) else {
		return;
	};
	let mut list = app.session.settings.widgets.clone();
	list.remove(at);
	edit::flip(app, |app| set(app, list));
}

/// Saves `list` as the bar's widgets and shows it.
fn set(app: &mut Tern, list: Vec<Placed>) {
	app.session.set_widgets(list);
	sync(app);
}

/// The key `ev` presses while widget `key` (or a tile) has keyboard focus in
/// the editor, as an edit: ⌫ / ⌦ remove, ⌥← / ⌥→ move, ⏎ / Space its menu.
fn edit_key(ev: &Event) -> Option<EditKey> {
	let m = ev.mods;
	if m.primary || m.secondary || m.shift {
		return None;
	}
	match ev.key? {
		Key::Backspace | Key::Delete if !m.alt => Some(EditKey::Remove),
		Key::Left if m.alt => Some(EditKey::Move(-1)),
		Key::Right if m.alt => Some(EditKey::Move(1)),
		Key::Enter | Key::Space if !m.alt => Some(EditKey::Menu),
		_ => None,
	}
}

/// An edit a key asks of a widget in the editor ([`edit_key`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditKey {
	/// Take it out.
	Remove,
	/// Move it by this many places.
	Move(isize),
	/// Open its menu.
	Menu,
}

#[cfg(test)]
mod tests {
	use std::path::PathBuf;

	use super::*;
	use crate::{session::Session, settings::Settings};

	fn app(widgets: &[&str]) -> Tern {
		let settings = Settings {
			widgets: widgets.iter().map(|&id| Placed::new(id)).collect(),
			..Settings::default()
		};
		let mut app = Tern::new(Session::new(settings, PathBuf::from("/tmp"), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		app
	}

	/// A plugin's status segment draws a brand logo (`provider:openai`, a
	/// 24-unit mark) as large as any other icon, not at its own 24 px.
	#[test]
	fn segment_brand_logos_take_the_icon_size() {
		let mut app = app(&["status"]);
		let segment = |icon: &str| crate::plugins::Segment {
			plugin:  String::from("probe"),
			text:    String::from("label"),
			icon:    Some(icon.to_owned()),
			tone:    None,
			command: None,
		};
		let root = app.widgets.slots[0].root;
		app.ui.remove_class(root, "blank");
		draw::segments_into(&mut app.ui, root, &[segment("provider:openai"), segment("sparkle")]);
		app.ui.update(1000.0);
		let icons = app.ui.query_all("#widgetbar .wg-seg svg").unwrap();
		assert_eq!(icons.len(), 2, "both segments show an icon");
		for icon in icons {
			assert_eq!(app.ui.box_size(icon), stencil_ui::gfx::Size::new(12.0, 12.0));
		}
	}

	/// The bar shows only while it holds a widget, and a widget naming the
	/// directory or the branch takes it from the pane headers alone.
	#[test]
	fn the_bar_shows_with_widgets_and_names_the_place_once() {
		let mut app = app(&[]);
		let html = app.ui.root();
		assert!(!app.ui.has_class(html, "tn-widgets"));
		app.session
			.set_widgets(vec![Placed::new("cwd"), Placed::new("clock")]);
		sync(&mut app);
		assert!(app.ui.has_class(html, "tn-widgets"));
		assert!(app.ui.has_class(html, "tn-w-cwd") && !app.ui.has_class(html, "tn-w-git"));
		let kept = app.widgets.slots[1].root;
		app.session.set_widgets(vec![Placed::new("clock")]);
		sync(&mut app);
		assert_eq!(app.widgets.slots[0].root, kept, "a widget that stays keeps its element");
		assert!(!app.ui.has_class(html, "tn-w-cwd"));
	}

	/// Put away, the bar keeps its widgets and leaves the place to the pane
	/// headers; its editor shows it again.
	#[test]
	fn a_bar_put_away_keeps_its_widgets_until_it_shows_again() {
		let mut app = app(&["cwd", "clock"]);
		let html = app.ui.root();
		toggle(&mut app);
		assert_eq!(hidden(&app), Some(true));
		assert!(!app.ui.has_class(html, "tn-widgets") && !app.ui.has_class(html, "tn-w-cwd"));
		assert_eq!(app.session.settings.widgets, [Placed::new("cwd"), Placed::new("clock")]);
		edit(&mut app);
		done(&mut app);
		assert_eq!(hidden(&app), Some(false));
		assert!(app.ui.has_class(html, "tn-widgets") && app.ui.has_class(html, "tn-w-cwd"));
	}
}
