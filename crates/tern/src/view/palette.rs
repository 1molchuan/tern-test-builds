//! The ⌘K palette: one fuzzy finder over tabs, the active tab's panes and
//! every command (with its shortcut). ↑/↓ (⌃P/⌃N) move, ↵ runs, Esc or a
//! press outside closes.

use stencil_icons::Icon;
use stencil_kit::{Kbd, Kbds, fuzzy::fuzzy};
use stencil_ui::{Event, Key, NodeId, ScrollBlock, Tag, Ui, ui};

use super::{Tern, commands::Command};
use crate::session::display_path;

/// What a row does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
	/// Activate tab `index`.
	Tab(usize),
	/// Focus pane `id`.
	Pane(u64),
	/// Run a command.
	Run(Command),
}

/// One candidate row.
struct Item {
	/// What choosing it does.
	action: Action,
	/// Group it lists under.
	group:  &'static str,
	/// Leading icon.
	icon:   Icon,
	/// Label (matched).
	label:  String,
	/// Dim detail after the label.
	sub:    String,
	/// Shortcut keycaps.
	keys:   &'static [&'static str],
	/// Destructive.
	danger: bool,
}

/// The mounted palette and its state.
#[derive(Default)]
pub struct Palette {
	/// `#pal`, the backdrop; `[hidden]` while closed.
	root:    NodeId,
	/// The query field.
	input:   NodeId,
	/// The scrolling list.
	list:    NodeId,
	/// Showing.
	open:    bool,
	/// Selected row.
	sel:     usize,
	/// Row actions in list order.
	actions: Vec<Action>,
	/// `.ck-item` rows, parallel to `actions`.
	rows:    Vec<NodeId>,
	/// Session version last listed.
	shown:   u64,
}

/// Mounts the hidden palette into `<body>`.
pub fn mount(app: &mut Tern) {
	let ui = &mut app.ui;
	let body = ui.body();
	let r = ui!(ui, body =>
		<div id="pal" class="tn-pal" hidden on:pointerdown={|app: &mut Tern, ev| if ev.target == app.palette.root { close(app); }}>
			<div class="cmdk tn-cmdk" role="dialog" aria-label="Command palette">
				<div class="ck-top">
					<i:search/>
					<input ref=input autocomplete="off" spellcheck="false" placeholder="Run a command or switch tab…"
						on:input={|app: &mut Tern, _| { app.palette.sel = 0; render(app); }}
						on:keydown={keydown}/>
					<Kbd key="esc"/>
				</div>
				<div ref=list class="ck-list tn-pl-list" role="listbox"></div>
				<div class="ck-foot">
					<span><Kbd key="↑"/><Kbd key="↓"/>"navigate"</span>
					<span><Kbd key="↵"/>"run"</span>
					<span class="grow"><Kbd key="esc"/>"close"</span>
				</div>
			</div>
		</div>
	);
	app.palette = Palette { root: r.root, input: r.input, list: r.list, ..Palette::default() };
}

/// Opens the palette with an empty query.
pub fn open(app: &mut Tern) {
	super::menus::close(app);
	let p = &mut app.palette;
	let (root, input, list) = (p.root, p.input, p.list);
	p.open = true;
	p.sel = 0;
	app.ui.remove_attr(root, "hidden");
	app.ui.set_input_value(input, "");
	app.ui.set_scroll(list, 0.0, 0.0);
	render(app);
	app.ui.focus(input);
}

/// Closes the palette; focus returns to the focused pane.
pub fn close(app: &mut Tern) {
	if !app.palette.open {
		return;
	}
	let root = app.palette.root;
	app.palette.open = false;
	app.ui.set_attr(root, "hidden", true);
	app.ui.blur();
	super::stage::focus_grid(app);
}

/// Whether the palette shows.
pub const fn is_open(app: &Tern) -> bool {
	app.palette.open
}

/// Types `query` into the open palette (automation).
pub fn set_query(app: &mut Tern, query: &str) {
	let input = app.palette.input;
	app.ui.set_input_value(input, query);
	app.palette.sel = 0;
	render(app);
}

/// The query (automation state).
pub fn query(app: &Tern) -> String {
	app.ui.input_value(app.palette.input).to_owned()
}

/// Re-lists an open palette when the session changed under it.
pub fn sync(app: &mut Tern) {
	if app.palette.open && app.palette.shown != app.session.version {
		render(app);
	}
}

/// Every candidate: tabs, the active tab's panes, commands.
fn items(app: &Tern) -> Vec<Item> {
	let s = &app.session;
	let mut out = Vec::new();
	for (i, tab) in s.tabs.iter().enumerate() {
		let sub = s.pane(tab.focus).map(|p| display_path(&p.cwd)).unwrap_or_default();
		out.push(Item {
			action: Action::Tab(i),
			group:  "Tabs",
			icon:   if tab.root.leaves().len() > 1 { Icon::Split } else { Icon::Terminal },
			label:  s.tab_title(tab),
			sub,
			keys:   TAB_KEYS.get(i).copied().unwrap_or(&[]),
			danger: false,
		});
	}
	if let Some(tab) = s.tab().filter(|t| t.root.leaves().len() > 1) {
		for id in tab.root.leaves() {
			let Some(pane) = s.pane(id) else {
				continue;
			};
			out.push(Item {
				action: Action::Pane(id),
				group:  "Panes",
				icon:   Icon::Terminal,
				label:  pane.label(),
				sub:    display_path(&pane.cwd),
				keys:   &[],
				danger: false,
			});
		}
	}
	for command in Command::ALL {
		let sub = match command {
			Command::Theme => s.settings.theme.label().to_owned(),
			Command::NextLayout => s.settings.layout.label().to_owned(),
			Command::Layout(layout) if layout == s.settings.layout => String::from("Current"),
			Command::FontUp | Command::FontDown | Command::FontReset => {
				format!("{}px", s.settings.font_size)
			},
			_ => String::new(),
		};
		out.push(Item {
			action: Action::Run(command),
			group: "Commands",
			icon: command.icon(),
			label: command.label().to_owned(),
			sub,
			keys: command.keys(),
			danger: command.danger(),
		});
	}
	out
}

/// ⌃⇧1…⌃⇧0 for the first ten tabs.
const TAB_KEYS: [&[&str]; 10] = [
	&["⌃", "⇧", "1"],
	&["⌃", "⇧", "2"],
	&["⌃", "⇧", "3"],
	&["⌃", "⇧", "4"],
	&["⌃", "⇧", "5"],
	&["⌃", "⇧", "6"],
	&["⌃", "⇧", "7"],
	&["⌃", "⇧", "8"],
	&["⌃", "⇧", "9"],
	&["⌃", "⇧", "0"],
];

/// Rebuilds the list for the query: groups in order, rows ranked by match
/// within their group (listing order without a query).
fn render(app: &mut Tern) {
	let query = app.ui.input_value(app.palette.input).trim().to_owned();
	let mut hits: Vec<(Item, Vec<usize>, f64, usize)> = items(app)
		.into_iter()
		.enumerate()
		.filter_map(|(i, item)| fuzzy(&query, &item.label).map(|m| (item, m.hits, m.score, i)))
		.collect();
	let group_rank = |g: &str| match g {
		"Tabs" => 0,
		"Panes" => 1,
		_ => 2,
	};
	hits.sort_by(|a, b| {
		group_rank(a.0.group)
			.cmp(&group_rank(b.0.group))
			.then(b.2.total_cmp(&a.2))
			.then(a.3.cmp(&b.3))
	});
	app.palette.shown = app.session.version;
	let list = app.palette.list;
	app.ui.clear_children(list);
	let sel = app.palette.sel.min(hits.len().saturating_sub(1));
	app.palette.sel = sel;
	let mut actions = Vec::with_capacity(hits.len());
	let mut rows = Vec::with_capacity(hits.len());
	if hits.is_empty() {
		let ui = &mut app.ui;
		ui!(ui, list =>
			<div class="ck-empty tn-pl-empty">
				<span class="tn-pl-empty-ic"><i:search/></span>
				<div class="tn-pl-empty-t">{format!("Nothing matches “{query}”")}</div>
				<div class="tn-pl-empty-s">"Try a command name, a tab title or a directory."</div>
			</div>
		);
	}
	let mut group = "";
	for (item, marks, _, _) in hits {
		if item.group != group {
			group = item.group;
			let ui = &mut app.ui;
			ui!(ui, list => <div class="ck-group">{group}</div>);
		}
		let i = rows.len();
		rows.push(row(app, list, &item, &marks, i == sel));
		actions.push(item.action);
	}
	app.palette.actions = actions;
	app.palette.rows = rows;
	app.ui.clamp_scroll(list);
	if let Some(&row) = app.palette.rows.get(sel) {
		app.ui.scroll_into_view(row, ScrollBlock::Nearest);
	}
}

/// One `.ck-item` row.
fn row(app: &mut Tern, list: NodeId, item: &Item, marks: &[usize], on: bool) -> NodeId {
	let ui = &mut app.ui;
	let r = ui!(ui, list =>
		<div class="ck-item tn-pl-item" class:danger={item.danger} role="option" aria-selected={if on { "true" } else { "false" }}>
			<span class="ck-ic">{item.icon}</span>
			<span ref=label class="ck-label"/>
		</div>
	);
	let root = r.root;
	mark_hits(ui, r.label, &item.label, marks);
	if !item.sub.is_empty() {
		ui!(ui, r.label => <span class="ck-sub">{item.sub.clone()}</span>);
	}
	if !item.keys.is_empty() {
		ui!(ui, root => <span class="tn-keys"><Kbds keys={item.keys}/></span>);
	}
	ui.on(root, stencil_ui::EventKind::PointerMove, move |app: &mut Tern, _| {
		if let Some(i) = app.palette.rows.iter().position(|&r| r == root)
			&& app.palette.sel != i
		{
			app.palette.sel = i;
			select(app);
		}
	});
	ui.on(root, stencil_ui::EventKind::Click, move |app: &mut Tern, _| {
		if let Some(i) = app.palette.rows.iter().position(|&r| r == root) {
			choose(app, i);
		}
	});
	root
}

/// Appends `s` to `parent` with the chars at `hits` in `<mark>` runs.
fn mark_hits(ui: &mut Ui<Tern>, parent: NodeId, s: &str, hits: &[usize]) {
	let mut run = String::new();
	let mut marked = false;
	let flush = |ui: &mut Ui<Tern>, run: &mut String, marked: bool| {
		if run.is_empty() {
			return;
		}
		if marked {
			let mark = ui.create(Tag::Mark);
			ui.append_text(mark, run);
			ui.append(parent, mark);
		} else {
			ui.append_text(parent, run);
		}
		run.clear();
	};
	for (i, c) in s.chars().enumerate() {
		let next = hits.contains(&i);
		if next != marked {
			flush(ui, &mut run, marked);
			marked = next;
		}
		run.push(c);
	}
	flush(ui, &mut run, marked);
}

/// Moves the selection highlight to `sel`.
fn select(app: &mut Tern) {
	let sel = app.palette.sel;
	for (i, &row) in app.palette.rows.clone().iter().enumerate() {
		app.ui.set_attr(row, "aria-selected", if i == sel { "true" } else { "false" });
	}
	if let Some(&row) = app.palette.rows.get(sel) {
		app.ui.scroll_into_view(row, ScrollBlock::Nearest);
	}
}

/// Runs row `i` and closes the palette.
fn choose(app: &mut Tern, i: usize) {
	let Some(&action) = app.palette.actions.get(i) else {
		return;
	};
	close(app);
	match action {
		Action::Tab(index) => {
			app.session.select_tab(index);
			app.render();
		},
		Action::Pane(id) => {
			app.session.focus(id);
			app.render();
		},
		Action::Run(command) => command.run(app),
	}
}

/// The field's keys: ↑/↓ (⌃P/⌃N) move, ↵ runs, Esc closes.
fn keydown(app: &mut Tern, ev: &mut Event) {
	let n = app.palette.rows.len();
	let step = |app: &mut Tern, d: isize| {
		if n > 0 {
			app.palette.sel = (app.palette.sel as isize + d).rem_euclid(n as isize) as usize;
			select(app);
		}
	};
	match ev.key {
		Some(Key::Down) => step(app, 1),
		Some(Key::Char('n')) if ev.mods.ctrl => step(app, 1),
		Some(Key::Up) => step(app, -1),
		Some(Key::Char('p')) if ev.mods.ctrl => step(app, -1),
		Some(Key::Enter) => {
			let sel = app.palette.sel;
			choose(app, sel);
		},
		Some(Key::Escape) => close(app),
		_ => return,
	}
	ev.prevent();
	ev.stop();
}
