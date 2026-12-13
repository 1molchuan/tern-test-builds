//! The widget bar's editor: the bar opens (empty, it says "Drag widgets
//! here"), wears a dashed outline (`#widgetbar.editing`), and a gallery of
//! every widget rises above it over a scrim (`#wg-gallery`, `.wg-scrim`),
//! in sections: the focused pane's, this computer's meters, each provider
//! omp reports usage for, agents, clock and spacer, then the plugins'. Each
//! tile previews its widget live.
//!
//! - Drag a tile into the bar, or click it (⏎ / Space) to add it at the bar's
//!   end. A widget already in the bar dims in the gallery; spaces come in any
//!   number, each drawn as the room it takes, and the gap a space's tile opens
//!   takes that room already.
//! - Drag a widget along the bar to move it: a lifted copy (`.wg-ghost`) rides
//!   the row as a dragged tab does, and the others make way (FLIP on
//!   [`TAB_SPRING`]) as it crosses their middle. Pull it up out of the bar to
//!   remove it, or press its `×`.
//! - Click a widget (⏎ / Space) for its menu: its styles, Remove. With keyboard
//!   focus on it, ⌫ removes it and ⌥← / ⌥→ move it.
//! - The header's picker sets the bar's look (plain, pills, outline, divided),
//!   the bar restyling as it changes.
//! - Done, Esc or a click on the scrim closes the editor; Esc during a drag
//!   puts the widget back.
//!
//! [`TAB_SPRING`]: super::super::tabbar::TAB_SPRING

use stencil_i18n::tr;
use stencil_kit::{
	Segmented,
	drag::{self, Arm, Axis},
	motion::{self, FlipMotion, FlipSpace, Frame, frames, timing, translate},
};
use stencil_math::{Size, Vec2};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, Key, NodeId, PointerButton, Ui,
	anim::Fill,
	css::{Keyword, Length, Property, TimingFunction},
	gfx::Rect,
	ui,
};

use super::{
	EditKey, Seen, Tern,
	draw::{self, Face, Parts},
	edit_key, face, index_of, menus, name, set, widget_items,
};
use crate::widgets::{Builtin, Group, Look, Placed, plugin_id, usage_id};

/// Pointer travel (px) before a press on a tile or a widget lifts it.
const THRESHOLD: f32 = 4.0;
/// How far above the bar's row (px at the bar's zoom) a lifted widget still
/// drops into it.
const REACH: f32 = 30.0;
/// How far (px at the bar's zoom) a lifted widget riding the row may travel
/// past either of its ends (a tab's `OVERDRAG`).
const OVERDRAG: f32 = 8.0;
/// How long the gallery takes to rise, and to go (ms).
const RISE_MS: f64 = 260.0;
/// See [`RISE_MS`].
const SINK_MS: f64 = 160.0;

/// The open editor.
pub struct Editor {
	/// `.wg-scrim`: a click on it closes the editor.
	scrim:   NodeId,
	/// `#wg-gallery`.
	gallery: NodeId,
	/// `.wg-secs`, the gallery's sections.
	secs:    NodeId,
	/// The usage section's note (reading, or why there is no report).
	note:    Option<NodeId>,
	/// What the tiles were built from.
	catalog: Vec<Entry>,
	/// The tiles, as [`Self::catalog`] lists them.
	tiles:   Vec<Tile>,
	/// A press on a tile or a widget, and once it lifted, the drag.
	press:   Option<Press>,
}

/// A widget the gallery offers.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
	/// Its section.
	group:  Group,
	/// The widget, in its default style.
	placed: Placed,
	/// Its name.
	name:   String,
	/// What it shows.
	about:  String,
}

/// A mounted tile.
struct Tile {
	/// `.wg-tile`.
	root:   NodeId,
	/// Its preview's `.wg`.
	view:   NodeId,
	/// The preview's drawn parts.
	parts:  Option<Parts>,
	/// What the preview shows.
	face:   Option<Face>,
	/// Its widget is in the bar already (and isn't a space).
	placed: bool,
}

/// What a press holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Held {
	/// The gallery's tile `.0` (its index).
	Tile(usize),
	/// The bar's widget keyed `.0`.
	Slot(u64),
}

/// A press on a tile or a widget, and once it lifted, the drag.
struct Press {
	/// What it holds.
	held:  Held,
	/// The pointer now (window px).
	at:    Vec2,
	/// The armed press.
	arm:   Arm,
	/// The lifted copy following the pointer (`.wg-ghost`) and its `.wg`.
	ghost: Option<(NodeId, NodeId)>,
	/// Where the pointer holds the copy, from its top left (window px).
	grab:  Vec2,
	/// The copy's size (window px).
	size:  Size,
	/// Where it would drop among the other widgets; `None`: out of the bar.
	to:    Option<usize>,
	/// A tile's drag: the gap that opens where it would drop.
	gap:   Option<NodeId>,
}

/// Whether the editor is open.
pub const fn editing(app: &Tern) -> bool {
	app.widgets.editor.is_some()
}

/// Opens the editor.
///
/// The bar opens and outlines itself (shown again if it
/// was put away, [`super::toggle`]), the gallery rises over a scrim, and
/// keyboard focus goes to its first tile. Not in a window without a bar
/// ([`super::has_bar`]).
pub fn edit(app: &mut Tern) {
	if editing(app) || !super::has_bar(app) {
		return;
	}
	if app.session.settings.widgets_hidden {
		app.session.set_widgets_hidden(false);
	}
	super::super::menus::close(app);
	let body = app.ui.body();
	let look = app.session.settings.widget_look;
	let ui = &mut app.ui;
	let scrim = ui!(ui, body =>
		<div class="wg-scrim" aria-hidden="true" on:click={|app: &mut Tern, _| done(app)}/>
	)
	.root;
	let g = ui!(ui, body =>
		<div id="wg-gallery" role="dialog" aria-label={tr!("widgets.edit.widgets")} tabindex="-1">
			<div class="wg-gh">
				<div class="wg-gt">
					<span class="wg-gn">{tr!("widgets.edit.widgets")}</span>
					<span class="wg-gs">{tr!("widgets.edit.drag_a_widget_into_the_bar_along_it_to_move_it_or_out_o")}</span>
				</div>
				<div ref=looks class="wg-looks"/>
				<button ref=done class="btn sm primary" on:click={|app: &mut Tern, _| done(app)}>{tr!("widgets.edit.done")}</button>
			</div>
			<div ref=secs class="wg-secs"/>
		</div>
	);
	attach(ui, g.root);
	let looks = Segmented::<Tern>::default()
		.options(
			Look::ALL
				.into_iter()
				.map(|l| (l.word().to_owned(), look_name(l).into_owned()))
				.collect(),
		)
		.value(look.word())
		.on_change(|app: &mut Tern, word: &str| {
			if let Some(look) = Look::ALL.into_iter().find(|l| l.word() == word) {
				app.session.set_widget_look(look);
				app.render();
			}
		})
		.mount(ui, g.looks);
	ui.add_class(looks.root, "mode-seg");
	ui.set_attr(looks.root, "aria-label", tr!("widgets.edit.widget_bar_style"));
	let offset = if super::at_top(app) { -14.0 } else { 14.0 };
	let bar = app.widgets.bar;
	let ui = &mut app.ui;
	ui.add_class(bar, "editing");
	let rise = frames([
		Frame::new()
			.set(Property::Transform, translate(0.0, offset))
			.set(Property::Opacity, "0"),
		Frame::new()
			.set(Property::Transform, translate(0.0, 0.0))
			.set(Property::Opacity, "1"),
	]);
	ui.animate(g.root, rise, timing(RISE_MS, motion::OUT, Fill::Backwards));
	ui.animate(scrim, fade(0.0, 1.0), timing(RISE_MS, motion::OUT, Fill::Backwards));
	app.widgets.editor = Some(Editor {
		scrim,
		gallery: g.root,
		secs: g.secs,
		note: None,
		catalog: Vec::new(),
		tiles: Vec::new(),
		press: None,
	});
	// The bar may open: the stage makes room for it.
	app.render();
	let first = app
		.widgets
		.editor
		.as_ref()
		.and_then(|e| e.tiles.iter().find(|t| !t.placed).map(|t| t.root))
		.unwrap_or(g.done);
	stencil_kit::focus::focus(&mut app.ui, first);
}

/// Closes the editor (a drag under way puts its widget back): the gallery
/// sinks, the outline goes, an empty bar closes, and the keys go back to
/// the focused pane.
pub fn done(app: &mut Tern) {
	if !editing(app) {
		return;
	}
	cancel(app);
	let Some(ed) = app.widgets.editor.take() else {
		return;
	};
	let offset = if super::at_top(app) { -10.0 } else { 10.0 };
	let ui = &mut app.ui;
	ui.remove_class(app.widgets.bar, "editing");
	for slot in &mut app.widgets.slots {
		unmark(ui, slot.root);
		if let Some(x) = slot.remove.take()
			&& ui.contains(x)
		{
			ui.remove(x);
		}
	}
	for node in [ed.gallery, ed.scrim] {
		ui.set_attr(node, "inert", true);
		let keys = if node == ed.gallery {
			frames([
				Frame::new().set(Property::Opacity, "1"),
				Frame::new()
					.set(Property::Transform, translate(0.0, offset))
					.set(Property::Opacity, "0"),
			])
		} else {
			fade(1.0, 0.0)
		};
		let anim = ui.animate(node, keys, timing(SINK_MS, TimingFunction::EASE, Fill::Forwards));
		ui.on_finish(anim, move |app: &mut Tern| {
			if app.ui.contains(node) {
				app.ui.remove(node);
			}
		});
	}
	app.render();
	super::super::stage::focus_grid(app);
}

/// An opacity fade `from` → `to`.
fn fade(from: f32, to: f32) -> Vec<stencil_ui::anim::KeyframeSpec> {
	frames([
		Frame::new().set(Property::Opacity, format!("{from}")),
		Frame::new().set(Property::Opacity, format!("{to}")),
	])
}

/// Makes `host` (the bar, the gallery) carry the drags it captures (the
/// pointer's moves, release and loss reach it while a press lasts), and
/// Esc within it close the editor, or put a dragged widget back.
pub fn attach(ui: &mut Ui<Tern>, host: NodeId) {
	ui.on(host, EventKind::PointerMove, |app: &mut Tern, ev: &mut Event| follow(app, ev));
	ui.on(host, EventKind::PointerUp, |app: &mut Tern, _: &mut Event| release(app));
	ui.on(host, EventKind::PointerCancel, |app: &mut Tern, _: &mut Event| {
		cancel(app);
	});
	ui.on(host, EventKind::KeyDown, |app: &mut Tern, ev: &mut Event| {
		if ev.key == Some(Key::Escape) && editing(app) {
			ev.prevent();
			ev.stop();
			if !cancel(app) {
				done(app);
			}
		}
	});
}

/// What the gallery offers now: every builtin (the meters where this
/// machine can be sampled), each provider omp reports usage for, then the
/// plugins' widgets, by section.
fn catalog(app: &Tern, decls: &[crate::plugins::WidgetDecl]) -> Vec<Entry> {
	let mut out: Vec<Entry> = Builtin::ALL
		.into_iter()
		.filter(|b| !b.metered() || stencil_procs::SUPPORTED)
		.map(|b| Entry {
			group:  b.group(),
			placed: Placed::new(b.id()),
			name:   builtin_name(b).into_owned(),
			about:  builtin_about(b).into_owned(),
		})
		.collect();
	if let Some(report) = &app.widgets.feeds.usage {
		out.extend(report.providers.iter().map(|p| {
			let windows: Vec<String> = p
				.headline()
				.iter()
				.map(|w| p.window_name(w, false))
				.collect();
			Entry {
				group:  Group::Usage,
				placed: Placed::new(usage_id(&p.id)),
				name:   p.name.clone(),
				about:  tr!(
					"widgets.edit.limits",
					value = stencil_i18n::Arg::display(&(windows.join(" and "))),
				),
			}
		}));
	}
	out.extend(decls.iter().map(|d| Entry {
		group:  Group::Plugins,
		placed: Placed::new(plugin_id(&d.plugin, &d.id)),
		name:   d.name.clone(),
		about:  if d.description.is_empty() {
			d.plugin_name.clone()
		} else {
			d.description.clone()
		},
	}));
	out.sort_by_key(|e| Group::ALL.iter().position(|&g| g == e.group));
	out
}

/// Brings the open editor up to date: the bar's widgets wear their edit
/// controls, the gallery lists what there is (rebuilt when that changed)
/// with live previews, and dims the tiles already in the bar.
pub(super) fn sync(app: &mut Tern, seen: &Seen<'_>) {
	if !editing(app) {
		return;
	}
	mark_slots(app);
	let catalog = catalog(app, seen.decls);
	if app
		.widgets
		.editor
		.as_ref()
		.is_some_and(|e| e.catalog != catalog)
	{
		build(app, catalog);
	}
	let Some(ed) = app.widgets.editor.as_ref() else {
		return;
	};
	let cx = seen.cx(app);
	let faces: Vec<Face> = ed
		.catalog
		.iter()
		.map(|e| match face::face(&cx, &e.placed) {
			f if f.empty() => Face::Blank(e.name.clone()),
			f => f,
		})
		.collect();
	let list = &app.session.settings.widgets;
	let placed: Vec<bool> = ed
		.catalog
		.iter()
		.map(|e| e.placed.id != Builtin::Spacer.id() && list.iter().any(|w| w.id == e.placed.id))
		.collect();
	let note = note(app);
	let Tern { ui, widgets, .. } = app;
	let Some(ed) = widgets.editor.as_mut() else {
		return;
	};
	for ((tile, face), placed) in ed.tiles.iter_mut().zip(faces).zip(placed) {
		if tile.face.as_ref() != Some(&face) {
			tile.parts = Some(draw::draw(ui, tile.view, tile.parts, tile.face.as_ref(), &face));
			ui.toggle_class(tile.view, "blank", face.blank());
			tile.face = Some(face);
		}
		if tile.placed != placed {
			tile.placed = placed;
			ui.toggle_class(tile.root, "placed", placed);
			ui.set_attr(tile.root, "aria-disabled", if placed { "true" } else { "false" });
		}
	}
	if let Some(node) = ed.note {
		match note {
			Some(text) => {
				ui.set_text(node, &text);
				ui.remove_attr(node, "hidden");
			},
			None => ui.set_attr(node, "hidden", true),
		}
	}
	// A press whose widget left the bar meanwhile ends.
	if let Some(Held::Slot(key)) = ed.press.as_ref().map(|p| p.held)
		&& !widgets.slots.iter().any(|s| s.key == key)
	{
		cancel(app);
	}
}

/// What the usage section says without tiles: omp is being asked, or why
/// it gave nothing.
fn note(app: &Tern) -> Option<String> {
	let feeds = &app.widgets.feeds;
	let empty = feeds.usage.as_ref().is_none_or(|r| r.providers.is_empty());
	if !empty {
		return None;
	}
	Some(match (&feeds.failed, &feeds.usage) {
		(Some(why), _) => {
			tr!("widgets.edit.no_usage_from_omp", why = stencil_i18n::Arg::display(&why))
		},
		(None, Some(_)) => {
			tr!("widgets.edit.omp_reports_no_usage_limits_for_your_accounts").into_owned()
		},
		(None, None) => tr!("widgets.edit.reading_usage_from_omp").into_owned(),
	})
}

/// Rebuilds the gallery's sections and tiles from `catalog`.
fn build(app: &mut Tern, catalog: Vec<Entry>) {
	let Tern { ui, widgets, .. } = app;
	let Some(ed) = widgets.editor.as_mut() else {
		return;
	};
	ui.clear_children(ed.secs);
	ed.tiles.clear();
	ed.note = None;
	let secs = ed.secs;
	for group in Group::ALL {
		let entries: Vec<(usize, &Entry)> = catalog
			.iter()
			.enumerate()
			.filter(|(_, e)| e.group == group)
			.collect();
		let usage = group == Group::Usage && !cfg!(not(desktop));
		if entries.is_empty() && !usage {
			continue;
		}
		let s = ui!(ui, secs =>
			<section class="wg-sec" aria-label={group_title(group)}>
				<div class="wg-sh">{group_title(group)}</div>
				<div ref=tiles class="wg-tiles"/>
			</section>
		);
		if usage {
			ed.note = Some(ui!(ui, s.tiles => <div class="wg-note" hidden/>).root);
		}
		for (index, entry) in entries {
			let style = super::style_of(&entry.placed);
			let label = tr!(
				"widgets.edit.add",
				value1 = stencil_i18n::Arg::display(&entry.name),
				value2 = stencil_i18n::Arg::display(&entry.about),
			);
			let t = ui!(ui, s.tiles =>
				<button class="wg-tile" aria-label={label} title={tr!("widgets.edit.drag_it_into_the_bar_or_click_to_add_it_at_its_end")}>
					<span class="wg-pv"><div ref=view class="wg" data-widget={entry.placed.id.clone()} data-style={style}/></span>
					<span class="wg-tn">{entry.name.clone()}</span>
					<span class="wg-ta">{entry.about.clone()}</span>
				</button>
			);
			ui.on(t.root, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
				press(app, Held::Tile(index), ev);
			});
			ui.on(t.root, EventKind::Click, move |app: &mut Tern, _: &mut Event| add(app, index));
			ed.tiles.push(Tile {
				root:   t.root,
				view:   t.view,
				parts:  None,
				face:   None,
				placed: false,
			});
		}
	}
	ed.catalog = catalog;
}

/// Gives each of the bar's widgets its edit controls: keyboard focus, a
/// name saying where it is, and a remove button.
fn mark_slots(app: &mut Tern) {
	let names: Vec<String> = app
		.widgets
		.slots
		.iter()
		.map(|s| name(app, &s.placed))
		.collect();
	let n = names.len();
	let Tern { ui, widgets, .. } = app;
	for (i, (slot, name)) in widgets.slots.iter_mut().zip(names).enumerate() {
		let label = tr!(
			"widgets.edit.widget_of",
			name = stencil_i18n::Arg::display(&name),
			value = stencil_i18n::Arg::display(&(i + 1)),
			n = stencil_i18n::Arg::display(&n),
		);
		let armed = slot
			.remove
			.is_some_and(|x| ui.contains(x) && ui.parent(x) == Some(slot.root));
		let named = ui
			.attr(slot.root, "aria-label")
			.and_then(|v| v.text())
			.is_some_and(|t| t == label);
		if armed && named {
			continue;
		}
		ui.set_attr(slot.root, "tabindex", "0");
		ui.set_attr(slot.root, "role", "button");
		ui.set_attr(slot.root, "aria-label", label);
		ui.set_attr(
			slot.root,
			"aria-description",
			"Opens its style menu. Delete removes it; Option-arrows move it.",
		);
		if !armed {
			let key = slot.key;
			let label = tr!("widgets.edit.remove_2", name = stencil_i18n::Arg::display(&name));
			let x = ui!(ui, slot.root =>
				<button class="wg-x" aria-label={label} title={tr!("widgets.edit.remove")} tabindex="-1"><i:x/></button>
			)
			.root;
			ui.on(x, EventKind::PointerDown, |_: &mut Tern, ev: &mut Event| ev.stop());
			ui.on(x, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
				ev.stop();
				super::remove(app, key);
			});
			slot.remove = Some(x);
		}
	}
}

/// Takes the edit controls off widget `root` (one a click acts on, or shows
/// the card of, stays a button).
fn unmark(ui: &mut Ui<Tern>, root: NodeId) {
	for attr in ["tabindex", "aria-label", "aria-description"] {
		ui.remove_attr(root, attr);
	}
	if !ui.has_class(root, "on") && !ui.has_class(root, "carded") {
		ui.remove_attr(root, "role");
	}
	ui.remove_class(root, "held");
	ui.remove_class(root, "out");
}

/// Adds tile `index`'s widget at the bar's end (unless it is in the bar
/// already).
fn add(app: &mut Tern, index: usize) {
	let Some(ed) = app.widgets.editor.as_ref() else {
		return;
	};
	let (Some(entry), Some(tile)) = (ed.catalog.get(index), ed.tiles.get(index)) else {
		return;
	};
	if tile.placed {
		return;
	}
	let mut list = app.session.settings.widgets.clone();
	list.push(entry.placed.clone());
	flip(app, |app| set(app, list));
}

/// Opens widget `key`'s menu under it: its styles, Remove.
pub fn open_menu(app: &mut Tern, key: u64) {
	let Some(root) = index_of(app, key).map(|at| app.widgets.slots[at].root) else {
		return;
	};
	let items = widget_items(app, key);
	if !items.is_empty() {
		menus::toggle_below(app, root, items);
	}
}

/// Keys on widget `key` in the editor ([`edit_key`]).
pub fn slot_key(app: &mut Tern, key: u64, ev: &mut Event) {
	if !editing(app) {
		return;
	}
	let Some(edit) = edit_key(ev) else {
		return;
	};
	ev.prevent();
	ev.stop();
	let Some(at) = index_of(app, key) else {
		return;
	};
	match edit {
		EditKey::Menu => open_menu(app, key),
		EditKey::Remove => {
			let next = app
				.widgets
				.slots
				.get(at + 1)
				.or_else(|| at.checked_sub(1).and_then(|i| app.widgets.slots.get(i)))
				.map(|s| s.key);
			super::remove(app, key);
			if let Some(root) = next
				.and_then(|k| index_of(app, k))
				.map(|i| app.widgets.slots[i].root)
			{
				stencil_kit::focus::focus(&mut app.ui, root);
			}
		},
		EditKey::Move(by) => {
			let to = at.saturating_add_signed(by);
			let mut list = app.session.settings.widgets.clone();
			if to >= list.len() || to == at {
				return;
			}
			let w = list.remove(at);
			list.insert(to, w);
			flip(app, |app| set(app, list));
			if let Some(i) = index_of(app, key) {
				let root = app.widgets.slots[i].root;
				stencil_kit::focus::focus(&mut app.ui, root);
			}
		},
	}
}

/// Runs `change` to the bar with its widgets travelling from where they
/// were to where it puts them (FLIP on
/// [`TAB_SPRING`](super::super::tabbar::TAB_SPRING)).
pub fn flip<R>(app: &mut Tern, change: impl FnOnce(&mut Tern) -> R) -> R {
	let row = app.widgets.row;
	motion::flip_keyed(
		app,
		FlipSpace::Container { node: row, stay_hidden: true },
		|app: &Tern| {
			let gap = app
				.widgets
				.editor
				.as_ref()
				.and_then(|e| e.press.as_ref()?.gap)
				.map(|gap| (0, gap));
			app.widgets
				.slots
				.iter()
				.map(|s| (s.key, s.root))
				.chain(gap)
				.collect::<Vec<_>>()
		},
		|app, _| change(app),
		FlipMotion::Spring(super::super::tabbar::TAB_SPRING, Fill::Backwards),
		|_, _| {},
	)
}

/// A press on widget `key` in the bar: in the editor a primary one arms a
/// drag.
pub fn press_slot(app: &mut Tern, key: u64, ev: &Event) {
	if editing(app) {
		press(app, Held::Slot(key), ev);
	}
}

/// Arms a drag of `held` on press `ev`, unless it isn't a primary press
/// (⌃ on a Mac), or holds a tile already in the bar.
fn press(app: &mut Tern, held: Held, ev: &Event) {
	if ev.button != PointerButton::Primary || (cfg!(target_os = "macos") && ev.mods.secondary) {
		return;
	}
	let Some(ed) = app.widgets.editor.as_ref() else {
		return;
	};
	let (host, placed) = match held {
		Held::Tile(i) => (ed.gallery, ed.tiles.get(i).is_none_or(|t| t.placed)),
		Held::Slot(_) => (app.widgets.bar, false),
	};
	if placed {
		return;
	}
	cancel(app);
	drag::capture(&mut app.ui, host);
	if let Some(ed) = app.widgets.editor.as_mut() {
		ed.press = Some(Press {
			held,
			at: Vec2::new(ev.x, ev.y),
			arm: Arm::new(Vec2::new(ev.x, ev.y), THRESHOLD, Axis::Both),
			ghost: None,
			grab: Vec2::ZERO,
			size: Size::ZERO,
			to: None,
			gap: None,
		});
	}
}

/// The pointer moved under a press: past the threshold its widget lifts,
/// then follows, and the bar makes way where it would drop.
fn follow(app: &mut Tern, ev: &Event) {
	let Some(p) = app.widgets.editor.as_mut().and_then(|e| e.press.as_mut()) else {
		return;
	};
	p.at = Vec2::new(ev.x, ev.y);
	if p.ghost.is_none() {
		if !p.arm.advance(p.at) {
			return;
		}
		lift(app);
	}
	place(app);
}

/// The source element of `held`: the tile's preview, or the widget.
fn source(app: &Tern, held: Held) -> Option<(NodeId, Option<&Face>)> {
	match held {
		Held::Tile(i) => {
			let tile = app.widgets.editor.as_ref()?.tiles.get(i)?;
			Some((tile.view, tile.face.as_ref()))
		},
		Held::Slot(key) => {
			let slot = &app.widgets.slots[index_of(app, key)?];
			Some((slot.root, slot.face.as_ref()))
		},
	}
}

/// The bar's widgets but the held one, in order.
fn others(app: &Tern, held: Held) -> Vec<NodeId> {
	app.widgets
		.slots
		.iter()
		.filter(|s| held != Held::Slot(s.key))
		.map(|s| s.root)
		.collect()
}

/// Lifts the pressed widget: a copy rises under the pointer and a widget in
/// the bar leaves its place as a gap; a tile readies the gap its widget
/// will open, as wide as its preview (a flexible space's takes the room it
/// will).
fn lift(app: &mut Tern) {
	let Some(held) = app
		.widgets
		.editor
		.as_ref()
		.and_then(|e| e.press.as_ref())
		.map(|p| p.held)
	else {
		return;
	};
	app.ui.deny_click();
	let Some((node, face)) = source(app, held) else {
		cancel(app);
		return;
	};
	let face = face.cloned().unwrap_or(Face::Spacer);
	let attr = |app: &Tern, name: &str| {
		app.ui
			.attr(node, name)
			.and_then(|v| v.text().map(|t| t.into_owned()))
			.unwrap_or_default()
	};
	let (widget, style) = (attr(app, "data-widget"), attr(app, "data-style"));
	let flex = widget == Builtin::Spacer.id();
	let rect = app.ui.rect(node);
	let to = match held {
		Held::Slot(key) => index_of(app, key),
		Held::Tile(_) => None,
	};
	let body = app.ui.body();
	let bar = app.widgets.bar;
	let ui = &mut app.ui;
	let g = ui!(ui, body =>
		<div class="wg-ghost" aria-hidden="true"><div ref=view class="wg" data-widget={widget} data-style={style}/></div>
	);
	draw::draw(ui, g.view, None, None, &face);
	ui.add_class(bar, "dragging");
	let gap = match held {
		Held::Slot(_) => {
			ui.add_class(node, "held");
			None
		},
		Held::Tile(_) => {
			let row = app.widgets.row;
			let gap = ui!(ui, row => <span class="wg-gap" style="display:none"/>).root;
			if flex {
				ui.add_class(gap, "flex");
			} else {
				let zoom = ui.current_zoom(row).max(0.01);
				ui.style(gap)
					.set(Property::Width, Length::Px(rect.w / zoom));
			}
			Some(gap)
		},
	};
	let size = app.ui.rect(g.view);
	let Some(p) = app.widgets.editor.as_mut().and_then(|e| e.press.as_mut()) else {
		return;
	};
	p.grab = p.at - rect.origin();
	p.size = size.size();
	p.ghost = Some((g.root, g.view));
	p.to = to;
	p.gap = gap;
}

/// Moves the copy with the pointer and, when where it would drop changed,
/// makes way there in the bar (or closes its gap once it is out of it).
///
/// Over the bar's row, or within [`REACH`] above it, the copy rides the row
/// as a lifted tab does: centered on it, its middle within [`OVERDRAG`] of
/// the widgets' ends (the gap it opened included). It drops past the middle
/// of every widget it crossed as the bar shows them now, so a gap moves on
/// only once the copy crosses the widget beside it. Higher, it follows the
/// pointer out of the bar.
fn place(app: &mut Tern) {
	let row = app.widgets.row;
	let r = app.ui.rect(row);
	let zoom = app.ui.current_zoom(row);
	let Some(p) = app.widgets.editor.as_ref().and_then(|e| e.press.as_ref()) else {
		return;
	};
	let Some((ghost, _)) = p.ghost else {
		return;
	};
	let (held, gap, prev) = (p.held, p.gap, p.to);
	let Size { w, h } = p.size;
	let over = if super::at_top(app) {
		p.at.y <= r.y + r.h + REACH * zoom
	} else {
		p.at.y >= r.y - REACH * zoom
	};
	let free = p.at - p.grab;
	// Each other widget's start and width along the row as laid out (window
	// px), and the room the copy leaves or opens.
	let ui = &app.ui;
	let span = |n: NodeId| (r.x + ui.offset_in(n, row)[0], ui.box_size(n).w);
	let spans: Vec<(f32, f32)> = others(app, held).into_iter().map(span).collect();
	let room = match held {
		Held::Slot(key) => index_of(app, key).map(|i| app.widgets.slots[i].root),
		Held::Tile(_) => gap,
	}
	.map(span);
	let Vec2 { x, y } = if over {
		let (lo, hi) = spans
			.iter()
			.chain(&room)
			.filter(|&&(_, len)| len > 0.0)
			.fold(None, |ends, &(at, len)| match ends {
				None => Some((at, at + len)),
				Some((lo, hi)) => Some((f32::min(lo, at), f32::max(hi, at + len))),
			})
			.unwrap_or((r.x, r.x + r.w));
		let reach = OVERDRAG * zoom;
		let center = (free.x + w / 2.0).clamp(lo - reach, hi + reach);
		Vec2::new(center - w / 2.0, r.y + (r.h - h) / 2.0)
	} else {
		free
	};
	let center = x + w / 2.0;
	let to = over.then(|| {
		spans
			.iter()
			.filter(|&&(at, len)| at + len / 2.0 < center)
			.count()
	});
	app.ui
		.style(ghost)
		.text(Property::Transform, &translate(f64::from(x), f64::from(y)));
	app.ui.toggle_class(ghost, "out", !over);
	if to == prev {
		return;
	}
	flip(app, |app| {
		let row = app.widgets.row;
		let others = others(app, held);
		let before = to.map(|t| others.get(t).copied().unwrap_or(app.widgets.empty));
		let node = match held {
			Held::Slot(key) => index_of(app, key).map(|i| app.widgets.slots[i].root),
			Held::Tile(_) => gap,
		};
		let Some(node) = node else {
			return;
		};
		let ui = &mut app.ui;
		match before {
			Some(before) => {
				ui.insert_before(row, node, Some(before));
				ui.remove_class(node, "out");
				ui.style(node).clear(Property::Display);
			},
			None if gap == Some(node) => {
				ui.style(node).set(Property::Display, Keyword::None);
			},
			None => ui.add_class(node, "out"),
		}
	});
	if let Some(p) = app.widgets.editor.as_mut().and_then(|e| e.press.as_mut()) {
		p.to = to;
	}
}

/// The pointer let go: a lifted widget drops where the bar made way for it
/// (a tile adds its widget there, a widget moves there), or, out of the
/// bar, a widget is removed and a tile goes back. An unmoved press stays a
/// click.
fn release(app: &mut Tern) {
	let Some(p) = app.widgets.editor.as_mut().and_then(|e| e.press.take()) else {
		return;
	};
	let Some((ghost, view)) = p.ghost else {
		return;
	};
	let landed = app.ui.rect(view);
	let mut list = app.session.settings.widgets.clone();
	let placed = match (p.held, p.to) {
		(Held::Tile(i), Some(to)) => {
			let entry = app
				.widgets
				.editor
				.as_ref()
				.and_then(|e| e.catalog.get(i))
				.map(|e| e.placed.clone());
			entry.map(|placed| {
				list.insert(to.min(list.len()), placed);
				to
			})
		},
		(Held::Slot(key), to) => index_of(app, key).map(|at| {
			let w = list.remove(at);
			if let Some(to) = to {
				list.insert(to.min(list.len()), w);
			}
			to.unwrap_or(usize::MAX)
		}),
		(Held::Tile(_), None) => None,
	};
	if let Some(gap) = p.gap {
		app.ui.remove(gap);
	}
	app.ui.remove_class(app.widgets.bar, "dragging");
	if let Held::Slot(key) = p.held
		&& let Some(at) = index_of(app, key)
	{
		let root = app.widgets.slots[at].root;
		app.ui.remove_class(root, "held");
	}
	match placed {
		Some(to) if to != usize::MAX => {
			set(app, list);
			let root = app.widgets.slots.get(to).map(|s| s.root);
			app.ui.remove(ghost);
			if let Some(root) = root {
				land(&mut app.ui, root, landed);
			}
		},
		Some(_) => {
			// Dragged out of the bar: removed, its copy fades where it was
			// let go.
			set(app, list);
			vanish(&mut app.ui, ghost, 0.85);
		},
		None => vanish(&mut app.ui, ghost, 1.0),
	}
}

/// Has widget `root` travel from where its copy was let go (`from`, window
/// px) into its place.
fn land(ui: &mut Ui<Tern>, root: NodeId, from: Rect) {
	let zoom = ui.current_zoom(root).max(0.01);
	let to = ui.rect(root);
	let local = |r: Rect| Rect::from_origin_size(r.origin() / zoom, r.size() / zoom);
	motion::flip_spring(
		ui,
		root,
		local(from),
		local(to),
		super::super::tabbar::TAB_SPRING,
		Fill::Backwards,
	);
}

/// Fades copy `ghost` out (shrinking to `scale`) and removes it.
fn vanish(ui: &mut Ui<Tern>, ghost: NodeId, scale: f32) {
	ui.set_attr(ghost, "inert", true);
	let keys = frames([
		Frame::new().set(Property::Opacity, "1"),
		Frame::new()
			.set(Property::Opacity, "0")
			.set(Property::Scale, format!("{scale}")),
	]);
	let anim = ui.animate(ghost, keys, timing(SINK_MS, TimingFunction::EASE, Fill::Forwards));
	ui.on_finish(anim, move |app: &mut Tern| {
		if app.ui.contains(ghost) {
			app.ui.remove(ghost);
		}
	});
}

/// Ends a press: a lifted widget goes back to its place, a tile's gap
/// closes, the copy fades. Returns whether a drag was under way.
fn cancel(app: &mut Tern) -> bool {
	let Some(p) = app.widgets.editor.as_mut().and_then(|e| e.press.take()) else {
		return false;
	};
	let Some((ghost, _)) = p.ghost else {
		return false;
	};
	flip(app, |app| {
		if let Some(gap) = p.gap {
			app.ui.remove(gap);
		}
		if let Held::Slot(key) = p.held
			&& let Some(at) = index_of(app, key)
		{
			let root = app.widgets.slots[at].root;
			let before = app
				.widgets
				.slots
				.get(at + 1)
				.map_or(app.widgets.empty, |s| s.root);
			let row = app.widgets.row;
			app.ui.insert_before(row, root, Some(before));
			app.ui.remove_class(root, "held");
			app.ui.remove_class(root, "out");
		}
	});
	app.ui.remove_class(app.widgets.bar, "dragging");
	vanish(&mut app.ui, ghost, 1.0);
	true
}

/// The localized name shown in the widget editor.
pub(super) fn builtin_name(value: Builtin) -> std::borrow::Cow<'static, str> {
	match value {
		Builtin::Cwd => tr!("widgets.builtin_names.cwd"),
		Builtin::Git => tr!("widgets.builtin_names.git"),
		Builtin::Lsp => tr!("widgets.builtin_names.lsp"),
		Builtin::Run => tr!("widgets.builtin_names.run"),
		Builtin::Lines => tr!("widgets.builtin_names.lines"),
		Builtin::Size => tr!("widgets.builtin_names.size"),
		Builtin::Status => tr!("widgets.builtin_names.status"),
		Builtin::Cpu => tr!("widgets.builtin_names.cpu"),
		Builtin::Memory => tr!("widgets.builtin_names.memory"),
		Builtin::Gpu => tr!("widgets.builtin_names.gpu"),
		Builtin::Disk => tr!("widgets.builtin_names.disk"),
		Builtin::Network => tr!("widgets.builtin_names.network"),
		Builtin::Load => tr!("widgets.builtin_names.load"),
		Builtin::Agents => tr!("widgets.builtin_names.agents"),
		Builtin::Clock => tr!("widgets.builtin_names.clock"),
		Builtin::Version => tr!("widgets.builtin_names.version"),
		Builtin::Spacer => tr!("widgets.builtin_names.spacer"),
	}
}

/// The localized about shown in the widget editor.
fn builtin_about(value: Builtin) -> std::borrow::Cow<'static, str> {
	match value {
		Builtin::Cwd => tr!("widgets.builtin_descriptions.cwd"),
		Builtin::Git => tr!("widgets.builtin_descriptions.git"),
		Builtin::Lsp => tr!("widgets.builtin_descriptions.lsp"),
		Builtin::Run => tr!("widgets.builtin_descriptions.run"),
		Builtin::Lines => tr!("widgets.builtin_descriptions.lines"),
		Builtin::Size => tr!("widgets.builtin_descriptions.size"),
		Builtin::Status => tr!("widgets.builtin_descriptions.status"),
		Builtin::Cpu => tr!("widgets.builtin_descriptions.cpu"),
		Builtin::Memory => tr!("widgets.builtin_descriptions.memory"),
		Builtin::Gpu => tr!("widgets.builtin_descriptions.gpu"),
		Builtin::Disk => tr!("widgets.builtin_descriptions.disk"),
		Builtin::Network => tr!("widgets.builtin_descriptions.network"),
		Builtin::Load => tr!("widgets.builtin_descriptions.load"),
		Builtin::Agents => tr!("widgets.builtin_descriptions.agents"),
		Builtin::Clock => tr!("widgets.builtin_descriptions.clock"),
		Builtin::Version => tr!("widgets.builtin_descriptions.version"),
		Builtin::Spacer => tr!("widgets.builtin_descriptions.spacer"),
	}
}

/// The localized label shown in the widget editor.
fn look_name(value: Look) -> std::borrow::Cow<'static, str> {
	match value {
		Look::Plain => tr!("widgets.looks.plain"),
		Look::Pills => tr!("widgets.looks.pills"),
		Look::Outline => tr!("widgets.looks.outline"),
		Look::Divided => tr!("widgets.looks.divided"),
	}
}

/// The localized title shown in the widget editor.
fn group_title(value: Group) -> std::borrow::Cow<'static, str> {
	match value {
		Group::Pane => tr!("widgets.editor_groups.pane"),
		Group::System => tr!("widgets.editor_groups.system"),
		Group::Usage => tr!("widgets.editor_groups.usage"),
		Group::General => tr!("widgets.editor_groups.general"),
		Group::Plugins => tr!("widgets.editor_groups.plugins"),
	}
}

#[cfg(test)]
mod tests {
	use std::path::PathBuf;

	use super::*;
	use crate::{session::Session, settings::Settings};

	fn app() -> Tern {
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		app.ui.set_viewport(1100.0, 640.0, 1.0);
		app.render();
		app.ui.update(1000.0);
		app
	}

	/// The editor opens an empty bar, offers every builtin by section, and
	/// a click on a tile adds its widget once: its tile then dims.
	#[test]
	fn the_editor_opens_an_empty_bar_and_tiles_add_their_widget_once() {
		let mut app = app();
		let html = app.ui.root();
		assert!(!app.ui.has_class(html, "tn-widgets"), "an empty bar hides");
		edit(&mut app);
		assert!(app.ui.has_class(html, "tn-widgets"), "the editor opens it");
		let ed = app.widgets.editor.as_ref().expect("editor");
		let cpu = ed
			.catalog
			.iter()
			.position(|e| e.placed.id == "cpu")
			.expect("cpu tile");
		assert_eq!(ed.catalog[cpu].group, Group::System);
		add(&mut app, cpu);
		add(&mut app, cpu);
		assert_eq!(app.session.settings.widgets, [Placed::new("cpu")]);
		let ed = app.widgets.editor.as_ref().expect("editor");
		assert!(ed.tiles[cpu].placed);
		done(&mut app);
		assert!(app.ui.has_class(html, "tn-widgets"), "a bar holding a widget stays");
	}

	/// A tile dragged past the bar's last widget opens its gap after that
	/// widget, not at the bar's start, and drops at the end.
	#[test]
	fn a_tile_dragged_past_the_last_widget_opens_its_gap_at_the_end() {
		use stencil_ui::{InputEvent, Modifiers, Pointer};

		let mut app = app();
		app.session.set_widgets(vec![Placed::new("cpu")]);
		edit(&mut app);
		app.ui.update(1100.0);
		let ed = app.widgets.editor.as_ref().expect("editor");
		let cwd = ed
			.catalog
			.iter()
			.position(|e| e.placed.id == "cwd")
			.expect("cwd tile");
		let tile = app.ui.rect(ed.tiles[cwd].root);
		let bar = app.ui.rect(app.widgets.bar);
		let (button, pointer, mods) = (PointerButton::Primary, Pointer::MOUSE, Modifiers::default());
		let c = tile.center();
		Ui::handle_input(&mut app, InputEvent::PointerDown {
			x: c.x,
			y: c.y,
			button,
			clicks: 1,
			pointer,
			mods,
		});
		let end = (bar.x + bar.w - 60.0, bar.center().y);
		for (x, y) in [(c.x + 10.0, c.y + 10.0), end] {
			Ui::handle_input(&mut app, InputEvent::PointerMove { x, y, pointer, mods });
		}
		let row = app.ui.children(app.widgets.row).to_vec();
		let at = |node: NodeId| row.iter().position(|&n| n == node);
		let gap = row
			.iter()
			.position(|&n| app.ui.has_class(n, "wg-gap"))
			.expect("a gap opened");
		assert!(at(app.widgets.slots[0].root) < Some(gap), "the gap opens after the CPU widget");
		let (x, y) = end;
		Ui::handle_input(&mut app, InputEvent::PointerUp { x, y, button, pointer, mods });
		assert_eq!(app.session.settings.widgets, [Placed::new("cpu"), Placed::new("cwd")]);
	}

	/// Spaces come in any number; ⌥→ moves a widget and ⌫ removes it.
	#[test]
	fn keys_move_and_remove_widgets_in_the_editor() {
		let mut app = app();
		app.session.set_widgets(vec![
			Placed::new("cwd"),
			Placed::new("spacer"),
			Placed::new("clock"),
		]);
		edit(&mut app);
		let spacer = app
			.widgets
			.editor
			.as_ref()
			.and_then(|e| e.catalog.iter().position(|e| e.placed.id == "spacer"))
			.expect("spacer tile");
		add(&mut app, spacer);
		let ids = |app: &Tern| {
			app.session
				.settings
				.widgets
				.iter()
				.map(|w| w.id.clone())
				.collect::<Vec<_>>()
		};
		assert_eq!(ids(&app), ["cwd", "spacer", "clock", "spacer"]);
		let root = app.widgets.slots[0].root;
		app.ui.focus(root);
		let press = |app: &mut Tern, key: Key, alt: bool| {
			let mods = stencil_ui::Modifiers { alt, ..Default::default() };
			let event = stencil_ui::InputEvent::KeyDown {
				key,
				mods,
				repeat: false,
				physical: Default::default(),
			};
			Ui::handle_input(app, event);
		};
		press(&mut app, Key::Right, true);
		assert_eq!(ids(&app), ["spacer", "cwd", "clock", "spacer"]);
		assert_eq!(app.ui.focused(), Some(root), "the moved widget keeps focus");
		press(&mut app, Key::Backspace, false);
		assert_eq!(ids(&app), ["spacer", "clock", "spacer"]);
	}
}
