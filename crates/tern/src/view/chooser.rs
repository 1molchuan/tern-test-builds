//! The chooser block: what a new tab or split opens while Settings ›
//! General › New tabs and splits open is Ask every time
//! ([`crate::settings::NewBlocks::Ask`]; `session::chooser`).
//!
//! It offers the blocks it can become ([`entries`]): the New tab button's
//! strip ([`super::addstrip::BLOCKS`], in its order and with its icons)
//! with the agent after the terminal and Carly after the rest, then the
//! block types the current host's plugins offer in the palette. A filter
//! field heads a grid of tiles, each numbered 1–9 in order while the
//! filter keeps it. Typing filters (name, command and keywords); ↑ ↓ move
//! the selection, ← → too while the field is empty; ↵ opens the selected
//! block and 1–9 the one its number marks; Esc clears the filter, then
//! closes the chooser as its header's ✕ does. A click on a tile opens its
//! block. The block opens where the chooser stands, in its directory on its
//! host, and takes its place
//! ([`crate::session::Session::await_choice`]). A note at the foot says
//! where to choose what new tabs and splits open, and opens Settings ›
//! General.

use serde_json::{Value, json};
use stencil_i18n::tr;
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, Key, NodeId, ScrollBlock, Ui, ui};

use super::{Tern, addstrip, commands::Command, guard, prefs};
use crate::session::file::Where;

/// The most tiles a number key reaches (1–9).
const NUMBERED: usize = 9;

/// What a tile opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
	/// A built-in block, through its command.
	Command(Command),
	/// A plugin block type (`plugin.block`) of the current host.
	Plugin(String),
}

/// A block type the chooser offers.
pub struct Entry {
	/// Its name on the tile.
	pub name:   String,
	/// What else the filter matches: its command's label and keywords, or
	/// its plugin's name.
	pub words:  String,
	/// Its tooltip: the name with its command's keys, or its plugin.
	pub title:  String,
	/// Its icon.
	pub icon:   Icon,
	/// What it opens.
	pub choice: Choice,
}

impl Entry {
	/// A built-in block opened by `command`, named `name`.
	fn command(name: &str, command: Command) -> Self {
		let keys = command.shortcut();
		let title = if keys.is_empty() {
			name.to_owned()
		} else {
			format!("{name}  {keys}")
		};
		let words = std::iter::once(command.label())
			.chain(
				command
					.keywords()
					.iter()
					.map(|&key| std::borrow::Cow::Borrowed(key)),
			)
			.collect::<Vec<_>>()
			.join(" ");
		Self {
			name: name.to_owned(),
			words,
			title,
			icon: command.icon(),
			choice: Choice::Command(command),
		}
	}

	/// Whether it matches every word of `query` (lowercase).
	fn matches(&self, query: &str) -> bool {
		let text = format!("{} {}", self.name, self.words).to_lowercase();
		query.split_whitespace().all(|word| text.contains(word))
	}
}

/// The block types a chooser offers now, in order.
///
/// First the terminal, the agent, the strip's other blocks and Carly, those
/// that can open here ([`Command::available`]); then each block type the
/// current host's Ready plugins offer in the palette.
pub fn entries(app: &Tern) -> Vec<Entry> {
	let strip: &[(&str, Command)] = &addstrip::BLOCKS;
	let (lead, rest) = strip.split_at(1);
	let builtin = lead
		.iter()
		.copied()
		.map(|(key, command)| (tr!(key), command))
		.chain([(tr!("stage.chooser.agent"), Command::NewAgentBlock)])
		.chain(rest.iter().map(|&(key, command)| (tr!(key), command)))
		.chain([(tr!("stage.chooser.carly"), Command::NewCarlyBlock)]);
	let mut out: Vec<Entry> = builtin
		.filter(|(_, command)| command.available(app))
		.map(|(name, command)| Entry::command(&name, command))
		.collect();
	let s = &app.session;
	if let Some(host) = s.host(s.current_host()) {
		let ready = host
			.plugins
			.catalog
			.plugins
			.iter()
			.filter(|e| e.status == stencil_plugins::catalog::Status::Ready);
		for (entry, block) in ready.flat_map(|e| e.blocks.iter().map(move |b| (e, b))) {
			if !block.palette {
				continue;
			}
			let title = block.localized_title();
			let plugin = entry.localized_name();
			out.push(Entry {
				name:   title.to_owned(),
				words:  plugin.to_owned(),
				title:  format!("{title} · {plugin}"),
				icon:   stencil_surface::icons::named(&block.icon).unwrap_or(Icon::Puzzle),
				choice: Choice::Plugin(format!("{}.{}", entry.id, block.id)),
			});
		}
	}
	out
}

/// One tile.
struct Tile {
	/// The tile (`.ch-item`).
	root: NodeId,
	/// Its number's keycap.
	key:  NodeId,
}

/// A mounted chooser block.
pub struct ChooserView {
	/// Its pane.
	id:      u64,
	/// `.tn-chooser`.
	root:    NodeId,
	/// The filter field.
	field:   NodeId,
	/// The note shown when the filter keeps nothing.
	empty:   NodeId,
	/// The block types, in order.
	entries: Vec<Entry>,
	/// Their tiles, in the same order.
	tiles:   Vec<Tile>,
	/// The entries the filter keeps, in order.
	shown:   Vec<usize>,
	/// The selected one, an index into [`Self::shown`].
	at:      usize,
}

impl ChooserView {
	/// Whether keyboard focus is in the block.
	pub fn holds_focus(&self, ui: &Ui<Tern>) -> bool {
		ui.focused()
			.is_some_and(|f| f == self.root || ui.ancestors(f).any(|a| a == self.root))
	}

	/// Gives the filter field keyboard focus.
	pub fn focus(&self, ui: &mut Ui<Tern>) {
		ui.focus(self.field);
	}

	/// The entry selected, if the filter keeps any.
	fn selected(&self) -> Option<usize> {
		self.shown.get(self.at).copied()
	}

	/// Shows the tiles the filter keeps, numbers the first [`NUMBERED`] and
	/// marks the selected one (the field's active descendant).
	fn sync(&self, ui: &mut Ui<Tern>) {
		let selected = self.selected();
		for (i, tile) in self.tiles.iter().enumerate() {
			let place = self.shown.iter().position(|&s| s == i);
			ui.toggle_class(tile.root, "off", place.is_none());
			let number = place
				.filter(|&p| p < NUMBERED)
				.map_or_default(|p| (p + 1).to_string());
			ui.set_text(tile.key, &number);
			let on = selected == Some(i);
			ui.toggle_class(tile.root, "on", on);
			ui.set_attr(tile.root, "aria-selected", if on { "true" } else { "false" });
		}
		match selected {
			Some(i) => {
				ui.set_attr(self.field, "aria-activedescendant", tile_id(self.id, i));
				ui.scroll_into_view(self.tiles[i].root, ScrollBlock::Nearest);
			},
			None => ui.remove_attr(self.field, "aria-activedescendant"),
		}
		ui.toggle_class(self.empty, "on", self.shown.is_empty());
	}
}

/// Tile `i` of chooser `id`'s element id.
fn tile_id(id: u64, i: usize) -> String {
	format!("ch-{id}-{i}")
}

/// Mounts chooser block `id`'s view in `body`, offering `entries`.
pub fn mount(ui: &mut Ui<Tern>, body: NodeId, id: u64, entries: Vec<Entry>) -> ChooserView {
	let list_id = format!("ch-{id}-list");
	let r = ui!(ui, body =>
		<div class="tn-chooser" role="group" aria-label={tr!("stage.chooser.choose_a_block")}
			on:keydown={move |app: &mut Tern, ev: &mut Event| key(app, id, ev)}>
			<div class="ch-in">
				<h2 class="ch-title">{tr!("stage.chooser.open_a_block_here")}</h2>
				<label class="ch-search">
					<i:search/>
					<input ref=field class="ch-q" type="search" placeholder={tr!("stage.chooser.filter_block_types")}
						aria-label={tr!("stage.chooser.filter_block_types")} role="combobox" aria-expanded="true"
						aria-autocomplete="list" spellcheck="false" autocapitalize="off"
						autocomplete="off" on:input={move |app: &mut Tern, _| filter(app, id)}/>
				</label>
				<div ref=list class="ch-list" role="listbox" aria-label={tr!("stage.chooser.block_types")}/>
				<p ref=empty class="ch-empty">{tr!("stage.chooser.no_block_type_matches")}</p>
				<p class="ch-note">
					{tr!("stage.chooser.settings_hint")}
					<button class="ch-link" type="button"
						on:click={|app: &mut Tern, _| prefs::open(app, Some(prefs::Page::General))}>
						{tr!("stage.chooser.settings_general")}
					</button>
				</p>
			</div>
		</div>
	);
	ui.set_attr(r.list, "id", list_id.clone());
	ui.set_attr(r.field, "aria-controls", list_id);
	let tiles = entries
		.iter()
		.enumerate()
		.map(|(i, entry)| {
			let t = ui!(ui, r.list =>
				<button class="ch-item" type="button" role="option" aria-selected="false"
					tabindex="-1" title={entry.title.clone()}
					on:click={move |app: &mut Tern, _| choose(app, id, i)}>
					<span ref=icon class="ch-icon" aria-hidden="true"/>
					<span class="ch-name">{entry.name.clone()}</span>
					<span ref=key class="kbd ch-key" aria-hidden="true"/>
				</button>
			);
			ui.set_attr(t.root, "id", tile_id(id, i));
			Component::<Tern>::mount(entry.icon, ui, t.icon);
			Tile { root: t.root, key: t.key }
		})
		.collect();
	let view = ChooserView {
		id,
		root: r.root,
		field: r.field,
		empty: r.empty,
		shown: (0..entries.len()).collect(),
		entries,
		tiles,
		at: 0,
	};
	view.sync(ui);
	view
}

/// The filter changed: the tiles it keeps show, the first selected.
fn filter(app: &mut Tern, id: u64) {
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.chooser_mut(id) else {
		return;
	};
	let query = ui.input_value(view.field).trim().to_lowercase();
	view.shown = view
		.entries
		.iter()
		.enumerate()
		.filter(|(_, e)| e.matches(&query))
		.map(|(i, _)| i)
		.collect();
	view.at = 0;
	view.sync(ui);
}

/// Moves the selection to the next tile shown (`forward`) or the previous
/// one, wrapping.
fn step(app: &mut Tern, id: u64, forward: bool) {
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.chooser_mut(id) else {
		return;
	};
	let n = view.shown.len();
	if n == 0 {
		return;
	}
	view.at = if forward {
		(view.at + 1) % n
	} else {
		(view.at + n - 1) % n
	};
	view.sync(ui);
}

/// Keys in the block (see the module docs). Chords (⌘, ⌃, ⌥) go on to
/// the window's shortcuts.
fn key(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some(key) = ev.key else {
		return;
	};
	let m = ev.mods;
	if m.primary || m.secondary || m.alt {
		return;
	}
	let Some(view) = app.stage.chooser(id) else {
		return;
	};
	let field = view.field;
	let in_field = ev.target == field;
	let typed = !app.ui.input_value(field).is_empty();
	let selected = view.selected();
	let numbered = |n: usize| view.shown.get(n).copied();
	let act = match key {
		Key::Down => Act::Step(true),
		Key::Up => Act::Step(false),
		Key::Right if !typed => Act::Step(true),
		Key::Left if !typed => Act::Step(false),
		// On the Settings link, ↵ follows it.
		Key::Enter if in_field => selected.map_or(Act::Swallow, Act::Choose),
		Key::Char(c @ '1'..='9') if !m.shift => c
			.to_digit(10)
			.and_then(|d| usize::try_from(d).ok())
			.and_then(|d| numbered(d - 1))
			.map_or(Act::Swallow, Act::Choose),
		Key::Escape if typed => Act::Clear,
		Key::Escape => Act::Close,
		// Typing elsewhere in the block (the Settings link) goes on in the
		// field.
		Key::Char(c) if !in_field && !c.is_control() && c != ' ' => Act::Type(c),
		_ => return,
	};
	ev.prevent();
	ev.stop();
	match act {
		Act::Step(forward) => step(app, id, forward),
		Act::Choose(entry) => choose(app, id, entry),
		Act::Swallow => {},
		Act::Clear => {
			app.ui.set_input_value(field, "");
			filter(app, id);
		},
		Act::Close => {
			guard::close(app, guard::Target::Pane(id));
			app.render();
		},
		Act::Type(c) => {
			let mut text = app.ui.input_value(field).to_owned();
			text.push(c);
			app.ui.set_input_value(field, &text);
			app.ui.focus(field);
			filter(app, id);
		},
	}
}

/// What a key in the block does.
enum Act {
	/// Moves the selection forward (`true`) or back.
	Step(bool),
	/// Opens entry `n`.
	Choose(usize),
	/// Nothing, but the key is the block's (a number no tile has).
	Swallow,
	/// Clears the filter.
	Clear,
	/// Closes the chooser.
	Close,
	/// Types the character into the filter.
	Type(char),
}

/// Opens chooser `id`'s entry `entry` in its place.
fn choose(app: &mut Tern, id: u64, entry: usize) {
	let Some(choice) = app
		.stage
		.chooser(id)
		.and_then(|v| v.entries.get(entry))
		.map(|e| e.choice.clone())
	else {
		return;
	};
	tracing::debug!(pane = id, ?choice, "block chosen");
	app.session.await_choice(id);
	match choice {
		Choice::Command(command) => command.run(app),
		Choice::Plugin(kind) => {
			let host = app.session.current_host();
			app.session
				.routed_plugin_block(host, &kind, Vec::new(), None, Where::Beside);
		},
	}
	app.session.settle_choice();
	app.render();
}

/// What chooser block `id` offers, for `read`: the block types the filter
/// keeps, the selected one and the filter.
pub fn read(app: &Tern, id: u64) -> Value {
	let Some(view) = app.stage.chooser(id) else {
		let choices: Vec<String> = entries(app).into_iter().map(|e| e.name).collect();
		return json!({ "title": crate::session::chooser::TITLE, "choices": choices });
	};
	let choices: Vec<&str> = view
		.shown
		.iter()
		.map(|&i| view.entries[i].name.as_str())
		.collect();
	let selected = view.selected().map(|i| view.entries[i].name.as_str());
	json!({ "title": crate::session::chooser::TITLE, "choices": choices,
		"selected": selected, "query": app.ui.input_value(view.field) })
}
