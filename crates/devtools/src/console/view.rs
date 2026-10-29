//! The Console panel: the message list, the filter bar and the Luau prompt,
//! in the Console tab or (under another panel) the drawer's Console tab,
//! plus the toolbar's warning and error counters.
//!
//! The list is retained and append-only: a render adds rows for the
//! entries after the last one shown, updates the last row's repeat count,
//! drops rows whose entries fell off the front, and rebuilds nothing.
//! Filters only toggle a class per row.
//!
//! Keys in the prompt: ⏎ runs, ⇧⏎ adds a line, ↑/↓ on the first/last line
//! walk the history, ⇥ completes (↑/↓ pick, ⏎/⇥ take, Esc closes the list).
//! ⌘K (Ctrl+L) clears the console.

use std::{collections::VecDeque, fmt::NumBuffer, rc::Rc};

use stencil_kit::{
	Menu, MenuItem,
	highlight::{self, Grammar},
};
use stencil_ui::{Event, EventKind, Key, NodeId, Tag, Ui, ui};

use super::{Entry, Kind, Model, Remote, Request, ValueKind};
use crate::{
	agent::Level,
	link::{DrawerTab, Highlight, Tab},
	view::{Devtools, Hosts},
};

/// Lines the prompt grows to before it scrolls.
const PROMPT_LINES: usize = 8;

/// The prompt's line height and vertical padding (px, as in console.css).
const PROMPT_METRICS: (f32, f32) = (16.0, 8.0);

/// Completions the list shows at most.
const SUGGESTIONS: usize = 60;

/// Which levels the list shows: Verbose, Info, Warnings, Errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Levels([bool; 4]);

impl Default for Levels {
	fn default() -> Self {
		Self([false, true, true, true])
	}
}

impl Levels {
	/// The menu's names, in order.
	const NAMES: [&'static str; 4] = ["Verbose", "Info", "Warnings", "Errors"];

	/// Whether `level` shows.
	const fn allows(self, level: Level) -> bool {
		self.0[index(level)]
	}

	/// The button's label.
	const fn label(self) -> &'static str {
		match self.0 {
			[true, true, true, true] => "All levels",
			[false, true, true, true] => "Default levels",
			[false, false, false, true] => "Errors only",
			[false, false, true, false] => "Warnings only",
			[false, false, false, false] => "Hide all",
			_ => "Custom levels",
		}
	}
}

/// `level`'s place in [`Levels`].
const fn index(level: Level) -> usize {
	match level {
		Level::Debug => 0,
		Level::Info => 1,
		Level::Warn => 2,
		Level::Error => 3,
	}
}

/// One rendered entry.
struct Row {
	/// Its entry's number.
	seq:    u64,
	/// `.dc-row`.
	node:   NodeId,
	/// The repeat badge.
	badge:  NodeId,
	/// The timestamp.
	time:   NodeId,
	/// The repeat count shown.
	count:  u32,
	/// Its level.
	level:  Level,
	/// What the text filter searches, lowercased.
	search: String,
}

/// The open completion list.
#[derive(Default)]
struct Suggest {
	/// The prompt text before the caret it completes.
	input: String,
	/// Where the replaced word starts.
	start: usize,
	/// The items.
	items: Vec<String>,
	/// The highlighted one.
	at:    usize,
}

/// The mounted Console panel.
pub struct Panel {
	/// Its root element.
	pub root:    NodeId,
	/// The Console tab's host.
	tab_host:    NodeId,
	/// The drawer's Console host.
	drawer_host: NodeId,
	/// The drawer's note while the console shows in the main panel.
	away:        NodeId,
	/// The message list (the scroll container).
	list:        NodeId,
	/// The "older messages" line.
	elided:      NodeId,
	/// The prompt field.
	prompt:      NodeId,
	/// The completion list.
	suggest:     NodeId,
	/// The text filter.
	filter:      NodeId,
	/// The levels button.
	levels_btn:  NodeId,
	/// The "N hidden" note.
	hidden:      NodeId,
	/// The timestamps toggle.
	time_btn:    NodeId,
	/// The Preserve log toggle.
	keep_btn:    NodeId,
	/// The toolbar's warning counter and its number.
	warn_issue:  (NodeId, NodeId),
	/// The toolbar's error counter and its number.
	error_issue: (NodeId, NodeId),
	/// Rendered rows, oldest first.
	rows:        VecDeque<Row>,
	/// The model version the list shows (`None`: never rendered).
	seen:        Option<u64>,
	/// The model version the counters show.
	seen_issues: Option<u64>,
	/// The clear epoch the rows belong to.
	epoch:       u64,
	/// The reveal number handled last.
	revealed:    u64,
	/// Where the root is.
	at:          Option<NodeId>,
	/// Levels shown.
	levels:      Levels,
	/// The text filter, lowercased.
	query:       String,
	/// Trees waiting for their children: `(children element, handle)`.
	pending:     Vec<(NodeId, u32)>,
	/// The list follows new messages (it was scrolled to the bottom).
	stick:       bool,
	/// Commands run, oldest first.
	history:     Vec<String>,
	/// The history entry the prompt shows while walking it.
	walking:     Option<usize>,
	/// The prompt text before walking the history.
	draft:       String,
	/// The prompt text a completion was asked for.
	asked:       Option<String>,
	/// The open completion list.
	open:        Option<Suggest>,
}

impl Panel {
	/// Mounts the panel into its host.
	pub fn mount(ui: &mut Ui<Devtools>, hosts: &Hosts) -> Self {
		let tab_host = hosts.panel(Tab::Console);
		let drawer_host = hosts.drawer(DrawerTab::Console);
		let away = ui.create(Tag::Div);
		ui.add_class(away, "dt-empty");
		ui.add_class(away, "dc-away");
		ui.append_text(away, "The console is open in the main panel");
		ui.append(drawer_host, away);
		let r = ui!(ui, tab_host =>
			<div class="dt-console" role="region" aria-label="Console"
				on:keydown={|dt: &mut Devtools, ev| key(dt, ev)}>
				<div class="dt-toolbar dc-bar" role="toolbar" aria-label="Console">
					<button class="dt-tool" title="Clear console  ⌘K" aria-label="Clear console"
						on:click={|dt: &mut Devtools, _| dt.send(Request::Clear.into())}><i:slash-circle/></button>
					<span class="dt-sep" aria-hidden="true"/>
					<span class="dc-search"><i:funnel/>
						<input ref=filter class="dc-filter" type="text" placeholder="Filter"
							spellcheck="false" autocomplete="off" aria-label="Filter messages"
							on:input={|dt: &mut Devtools, _| filtered(dt)}/>
					</span>
					<button ref=levels_btn class="dc-levels" title="Log levels" aria-haspopup="menu"
						on:click={|dt: &mut Devtools, _| levels_menu(dt)}>
						<span class="dc-levels-l">"Default levels"</span><i:chev/></button>
					<span class="dt-fill"/>
					<span ref=hidden class="dc-hidden"/>
					<button ref=time_btn class="dt-tool" title="Show timestamps"
						aria-label="Show timestamps" aria-pressed="false"
						on:click={|dt: &mut Devtools, _| toggle_time(dt)}><i:clock/></button>
					<button ref=keep_btn class="dt-tool" title="Preserve log: clear() from code is refused"
						aria-label="Preserve log" aria-pressed="false"
						on:click={|dt: &mut Devtools, _| toggle_preserve(dt)}><i:pin/></button>
				</div>
				<div ref=list class="dc-list" role="log" aria-label="Console messages"
					on:scroll={|dt: &mut Devtools, _| scrolled(dt)}
					on:click={|dt: &mut Devtools, ev| list_click(dt, ev)}>
					<div ref=elided class="dc-elided"/>
				</div>
				<div class="dc-prompt">
					<span class="dc-chev" aria-hidden="true"><i:chev-r/></span>
					<textarea ref=prompt class="dc-input" spellcheck="false" autocomplete="off"
						aria-label="Console prompt" placeholder="Luau — help() lists the API"
						on:keydown={|dt: &mut Devtools, ev| prompt_key(dt, ev)}
						on:input={|dt: &mut Devtools, _| typed(dt)}/>
					<div ref=suggest class="dc-suggest" role="listbox" aria-label="Completions"/>
				</div>
			</div>
		);
		let (warn_issue, error_issue) = mount_issues(ui, hosts.issues);
		Self {
			root: r.root,
			tab_host,
			drawer_host,
			away,
			list: r.list,
			elided: r.elided,
			prompt: r.prompt,
			suggest: r.suggest,
			filter: r.filter,
			levels_btn: r.levels_btn,
			hidden: r.hidden,
			time_btn: r.time_btn,
			keep_btn: r.keep_btn,
			warn_issue,
			error_issue,
			rows: VecDeque::new(),
			seen: None,
			seen_issues: None,
			epoch: 0,
			revealed: 0,
			at: Some(tab_host),
			levels: Levels::default(),
			query: String::new(),
			pending: Vec::new(),
			stick: true,
			history: Vec::new(),
			walking: None,
			draft: String::new(),
			asked: None,
			open: None,
		}
	}

	/// Renders what the agent published.
	pub fn render(dt: &mut Devtools) {
		let view = dt.view();
		place(dt, view.tab == Tab::Console, view.drawer_shows(DrawerTab::Console));
		let link = Rc::clone(&dt.link);
		let reveal = {
			let link = link.borrow();
			let model = &link.model.console;
			let p = &mut dt.panels.console;
			if p.seen_issues != Some(model.version) {
				p.seen_issues = Some(model.version);
				counters(&mut dt.ui, p, model);
			}
			if view.console_shows() && p.seen != Some(model.version) {
				p.seen = Some(model.version);
				sync(&mut dt.ui, p, model);
			}
			let reveal = (model.reveal.0 != p.revealed)
				.then_some(model.reveal.1)
				.flatten();
			p.revealed = model.reveal.0;
			reveal
		};
		if let Some(node) = reveal {
			dt.reveal_node(node);
		}
		complete(dt);
	}
}

impl From<Request> for crate::Request {
	fn from(request: Request) -> Self {
		Self::Console(request)
	}
}

/// Moves the root into the Console tab or the drawer, whichever shows it.
fn place(dt: &mut Devtools, main: bool, drawer: bool) {
	let p = &mut dt.panels.console;
	let host = if main {
		p.tab_host
	} else if drawer {
		p.drawer_host
	} else {
		p.at = None;
		return;
	};
	if p.at == Some(host) {
		return;
	}
	let (root, away, prompt, list, stick) = (p.root, p.away, p.prompt, p.list, p.stick);
	p.at = Some(host);
	dt.ui.append(host, root);
	dt.ui.toggle_class(away, "on", main);
	dt.ui.focus(prompt);
	if stick {
		dt.ui
			.scroll_to(list, 0.0, f32::MAX, stencil_ui::ScrollBehavior::Instant);
	}
}

/// The toolbar's warning and error counters, in `host`.
fn mount_issues(ui: &mut Ui<Devtools>, host: NodeId) -> ((NodeId, NodeId), (NodeId, NodeId)) {
	let r = ui!(ui, host =>
		<span class="dc-issues">
			<button ref=warn class="dc-issue warn" title="Warnings · show in the Console"
				aria-label="Warnings"
				on:click={|dt: &mut Devtools, _| show_only(dt, Level::Warn)}>
				<i:warn/><span ref=warn_n class="dc-issue-n"/></button>
			<button ref=error class="dc-issue error" title="Errors · show in the Console"
				aria-label="Errors"
				on:click={|dt: &mut Devtools, _| show_only(dt, Level::Error)}>
				<i:x-circle/><span ref=error_n class="dc-issue-n"/></button>
		</span>
	);
	((r.warn, r.warn_n), (r.error, r.error_n))
}

/// Updates the toolbar's counters.
fn counters(ui: &mut Ui<Devtools>, p: &Panel, model: &Model) {
	for ((button, number), count, what) in
		[(p.warn_issue, model.warnings, "warning"), (p.error_issue, model.errors, "error")]
	{
		ui.toggle_class(button, "on", count > 0);
		ui.set_text(number, count.format_into(&mut NumBuffer::new()));
		let plural = if count == 1 { "" } else { "s" };
		ui.set_attr(button, "aria-label", format!("{count} {what}{plural}"));
		ui.set_attr(button, "title", format!("{count} {what}{plural} · show in the Console"));
	}
}

/// Opens the Console showing only `level`.
fn show_only(dt: &mut Devtools, level: Level) {
	let mut levels = [false; 4];
	levels[index(level)] = true;
	dt.panels.console.levels = Levels(levels);
	dt.show(Tab::Console);
	refilter(dt);
}

/// Brings the rows in line with `model`.
fn sync(ui: &mut Ui<Devtools>, p: &mut Panel, model: &Model) {
	if p.epoch != model.epoch {
		p.epoch = model.epoch;
		for row in p.rows.drain(..) {
			ui.remove(row.node);
		}
		p.pending.clear();
		p.stick = true;
	}
	let first = model.entries.front().map_or(u64::MAX, |e| e.seq);
	while let Some(row) = p.rows.pop_front_if(|r| r.seq < first) {
		ui.remove(row.node);
	}
	if let Some(last) = p.rows.back_mut()
		&& let Ok(at) = model.entries.binary_search_by_key(&last.seq, |e| e.seq)
	{
		let entry = &model.entries[at];
		if entry.count != last.count {
			last.count = entry.count;
			ui.set_text(last.badge, entry.count.format_into(&mut NumBuffer::new()));
			ui.toggle_class(last.node, "rep", entry.count > 1);
			ui.set_text(last.time, &entry.time);
		}
	}
	let after = p.rows.back().map_or_default(|r| r.seq);
	let start = model.entries.partition_point(|e| e.seq <= after);
	let mut code = Vec::new();
	for entry in model.entries.range(start..) {
		let row = row(ui, p.list, entry, &mut code);
		let shown = visible(p, &row);
		ui.toggle_class(row.node, "off", !shown);
		p.rows.push_back(row);
	}
	if !code.is_empty() {
		highlight::fill(ui, Grammar::Name("lua".to_owned()), code);
	}
	ui.toggle_class(p.elided, "on", model.dropped > 0);
	if model.dropped > 0 {
		let plural = if model.dropped == 1 { "" } else { "s" };
		ui.set_text(p.elided, &format!("{} older message{plural} not shown", model.dropped));
	}
	p.pending.retain(|(kids, id)| match model.props.get(id) {
		Some(props) => {
			for prop in props {
				let line = ui.create(Tag::Div);
				ui.add_class(line, "dc-prop");
				let key = ui.create(Tag::Span);
				ui.add_class(key, "dc-key");
				ui.append_text(key, &prop.key);
				ui.append(line, key);
				ui.append_text(line, ": ");
				value(ui, line, &prop.value);
				ui.append(*kids, line);
			}
			if props.is_empty() {
				let none = ui.create(Tag::Div);
				ui.add_class(none, "dc-prop");
				ui.add_class(none, "dc-none");
				ui.append_text(none, "no children (expired)");
				ui.append(*kids, none);
			}
			false
		},
		None => true,
	});
	hidden_note(ui, p);
	if p.stick {
		ui.scroll_to(p.list, 0.0, f32::MAX, stencil_ui::ScrollBehavior::Instant);
	}
}

/// Builds the row of `entry` at the end of `list`; code lines to highlight
/// go to `code`.
fn row(
	ui: &mut Ui<Devtools>,
	list: NodeId,
	entry: &Entry,
	code: &mut Vec<(NodeId, String)>,
) -> Row {
	let kind = match entry.kind {
		Kind::Input => "dc-in",
		Kind::Result => "dc-out",
		Kind::Log => "dc-log",
	};
	let level = match entry.level {
		Level::Debug => "lv-debug",
		Level::Info => "lv-info",
		Level::Warn => "lv-warn",
		Level::Error => "lv-error",
	};
	let r = ui!(ui, list =>
		<div class="dc-row" role="listitem">
			<span ref=gutter class="dc-gut" aria-hidden="true"/>
			<span ref=badge class="dc-count"/>
			<span ref=time class="dc-time"/>
			<div ref=msg class="dc-msg"/>
			<span ref=src class="dc-src"/>
		</div>
	);
	ui.add_class(r.root, kind);
	ui.add_class(r.root, level);
	ui.toggle_class(r.root, "rep", entry.count > 1);
	ui.set_text(r.badge, entry.count.format_into(&mut NumBuffer::new()));
	ui.set_text(r.time, &entry.time);
	match (entry.kind, entry.level) {
		(Kind::Input, _) => {
			ui!(ui, r.gutter => <i:chev-r/>);
		},
		(Kind::Result, _) => {
			ui!(ui, r.gutter => <i:back/>);
		},
		(_, Level::Warn) => {
			ui!(ui, r.gutter => <i:warn/>);
		},
		(_, Level::Error) => {
			ui!(ui, r.gutter => <i:x-circle/>);
		},
		_ => {},
	}
	if entry.source.is_empty() {
		ui.add_class(r.src, "none");
	} else {
		ui.set_text(r.src, &entry.source);
		ui.set_attr(r.src, "title", entry.source.clone());
	}
	let mut search = entry.text.to_lowercase();
	if entry.kind == Kind::Input {
		let block = ui.create(Tag::Div);
		ui.add_class(block, "dc-code");
		for line in entry.text.lines() {
			let node = ui.create(Tag::Div);
			ui.add_class(node, "dc-line");
			ui.append_text(node, line);
			ui.append(block, node);
			code.push((node, line.to_owned()));
		}
		ui.append(r.msg, block);
	} else {
		if !entry.text.is_empty() {
			let text = ui.create(Tag::Span);
			ui.add_class(text, "dc-text");
			ui.append_text(text, &entry.text);
			ui.append(r.msg, text);
		}
		for v in &entry.values {
			if !ui.children(r.msg).is_empty() && v.kind != ValueKind::Text {
				ui.append_text(r.msg, " ");
			}
			value(ui, r.msg, v);
			search.push(' ');
			search.push_str(&v.text.to_lowercase());
		}
		if !entry.trace.is_empty() {
			let trace = ui.create(Tag::Div);
			ui.add_class(trace, "dc-trace");
			for frame in &entry.trace {
				let line = ui.create(Tag::Div);
				ui.append_text(line, frame);
				ui.append(trace, line);
			}
			ui.append(r.msg, trace);
		}
	}
	search.push(' ');
	search.push_str(&entry.source.to_lowercase());
	Row {
		seq: entry.seq,
		node: r.root,
		badge: r.badge,
		time: r.time,
		count: entry.count,
		level: entry.level,
		search,
	}
}

/// Appends the widget of value `v` to `parent`: a link for an element, a
/// disclosure tree for a value with children, a colored token otherwise.
fn value(ui: &mut Ui<Devtools>, parent: NodeId, v: &Remote) {
	let label = |ui: &mut Ui<Devtools>, at: NodeId| {
		if v.kind == ValueKind::Element {
			element_label(ui, at, &v.text);
		} else {
			ui.append_text(at, &v.text);
		}
	};
	let Some(id) = v.id else {
		if let (ValueKind::Element, Some(node)) = (v.kind, v.node) {
			let link = ui.create(Tag::Button);
			ui.add_class(link, "dc-el");
			ui.set_attr(link, "title", "Reveal in Elements");
			label(ui, link);
			element_events(ui, link, node);
			ui.append(parent, link);
			return;
		}
		let token = ui.create(Tag::Span);
		ui.add_class(token, "dc-v");
		ui.add_class(token, kind_class(v.kind));
		label(ui, token);
		ui.append(parent, token);
		return;
	};
	let r = ui!(ui, parent =>
		<span class="dc-tree">
			<button ref=head class="dc-tw" aria-expanded="false"><i:chev-r/></button>
			<div ref=kids class="dc-kids" role="group"/>
		</span>
	);
	let token = ui.create(Tag::Span);
	ui.add_class(token, "dc-v");
	ui.add_class(token, kind_class(v.kind));
	label(ui, token);
	ui.append(r.head, token);
	let (tree, kids) = (r.root, r.kids);
	ui.on(r.head, EventKind::Click, move |dt: &mut Devtools, ev| {
		ev.stop();
		toggle(dt, tree, kids, id);
	});
	if let Some(node) = v.node {
		ui.set_attr(r.head, "title", "Expand · double-click to reveal in Elements");
		element_events(ui, r.head, node);
	}
}

/// `<div#app.card>` with the tag in the tag color.
fn element_label(ui: &mut Ui<Devtools>, at: NodeId, text: &str) {
	let split = text.find(['#', '.']).unwrap_or(text.len());
	let (tag, rest) = text.split_at(split);
	for (class, part) in [("dt-tag", "<"), ("dt-tag", tag), ("dt-attr", rest), ("dt-tag", ">")] {
		if part.is_empty() {
			continue;
		}
		let span = ui.create(Tag::Span);
		ui.add_class(span, class);
		ui.append_text(span, part);
		ui.append(at, span);
	}
}

/// Hover highlights element `node` in the inspected window; a click (a
/// double-click on a disclosure) reveals it in Elements.
fn element_events(ui: &mut Ui<Devtools>, at: NodeId, node: NodeId) {
	ui.on(at, EventKind::PointerEnter, move |dt: &mut Devtools, _| {
		dt.send(crate::Request::Highlight(Some(Highlight::Node(node))));
	});
	ui.on(at, EventKind::PointerLeave, |dt: &mut Devtools, _| {
		dt.send(crate::Request::Highlight(None));
	});
	let reveal = move |dt: &mut Devtools, ev: &mut Event| {
		ev.stop();
		dt.send(crate::Request::Highlight(None));
		dt.reveal_node(node);
	};
	if ui.has_class(at, "dc-tw") {
		ui.on(at, EventKind::DblClick, reveal);
	} else {
		ui.on(at, EventKind::Click, reveal);
	}
}

/// The class coloring a value of `kind`.
const fn kind_class(kind: ValueKind) -> &'static str {
	match kind {
		ValueKind::Nil => "k-nil",
		ValueKind::Boolean => "k-bool",
		ValueKind::Number => "k-num",
		ValueKind::String => "k-str",
		ValueKind::Text => "k-text",
		ValueKind::Function => "k-fn",
		ValueKind::Table => "k-table",
		ValueKind::Element => "k-el",
		ValueKind::Other => "k-other",
	}
}

/// Opens or closes a value tree, asking the agent for its children the
/// first time.
fn toggle(dt: &mut Devtools, tree: NodeId, kids: NodeId, id: u32) {
	let open = !dt.ui.has_class(tree, "open");
	dt.ui.toggle_class(tree, "open", open);
	if let Some(head) = dt.ui.children(tree).first().copied() {
		dt.ui
			.set_attr(head, "aria-expanded", if open { "true" } else { "false" });
	}
	let p = &mut dt.panels.console;
	if open && dt.ui.children(kids).is_empty() && !p.pending.iter().any(|(k, _)| *k == kids) {
		p.pending.push((kids, id));
		p.seen = None;
		if dt.link.borrow().model.console.props.contains_key(&id) {
			Panel::render(dt);
		} else {
			dt.send(Request::Expand(id).into());
		}
	}
}

/// Whether `row` passes the filters.
fn visible(p: &Panel, row: &Row) -> bool {
	p.levels.allows(row.level) && (p.query.is_empty() || row.search.contains(&p.query))
}

/// Applies the filters to every row.
fn refilter(dt: &mut Devtools) {
	let p = &dt.panels.console;
	for row in &p.rows {
		dt.ui.toggle_class(row.node, "off", !visible(p, row));
	}
	let label = first_child(&dt.ui, p.levels_btn);
	dt.ui.set_text(label, p.levels.label());
	hidden_note(&mut dt.ui, p);
}

/// Updates the "N hidden" note.
fn hidden_note(ui: &mut Ui<Devtools>, p: &Panel) {
	let hidden = p.rows.iter().filter(|r| !visible(p, r)).count();
	ui.toggle_class(p.hidden, "on", hidden > 0);
	if hidden > 0 {
		ui.set_text(p.hidden, &format!("{hidden} hidden"));
	}
}

/// The first child of `node` (the label span of a button).
fn first_child(ui: &Ui<Devtools>, node: NodeId) -> NodeId {
	ui.children(node).first().copied().unwrap_or(node)
}

/// The filter field changed.
fn filtered(dt: &mut Devtools) {
	let filter = dt.panels.console.filter;
	dt.panels.console.query = dt.ui.input_value(filter).trim().to_lowercase();
	refilter(dt);
}

/// The levels menu.
fn levels_menu(dt: &mut Devtools) {
	let levels = dt.panels.console.levels;
	let mut menu = Menu::<Devtools>::default().label("Log levels");
	for (i, name) in Levels::NAMES.iter().enumerate() {
		menu = menu.item(MenuItem::new(*name).checked(levels.0[i]).on_click(
			move |dt: &mut Devtools| {
				let p = &mut dt.panels.console;
				p.levels.0[i] = !p.levels.0[i];
				refilter(dt);
			},
		));
	}
	menu = menu
		.item(MenuItem::separator())
		.item(MenuItem::new("Default levels").on_click(|dt: &mut Devtools| {
			dt.panels.console.levels = Levels::default();
			refilter(dt);
		}));
	let anchor = dt.panels.console.levels_btn;
	dt.open_menu_below(menu, anchor);
}

/// Shows or hides the timestamps.
fn toggle_time(dt: &mut Devtools) {
	let p = &dt.panels.console;
	let on = !dt.ui.has_class(p.root, "stamps");
	let (root, button) = (p.root, p.time_btn);
	dt.ui.toggle_class(root, "stamps", on);
	dt.ui.toggle_class(button, "on", on);
	dt.ui
		.set_attr(button, "aria-pressed", if on { "true" } else { "false" });
}

/// Turns Preserve log on or off.
fn toggle_preserve(dt: &mut Devtools) {
	let button = dt.panels.console.keep_btn;
	let on = !dt.ui.has_class(button, "on");
	dt.ui.toggle_class(button, "on", on);
	dt.ui
		.set_attr(button, "aria-pressed", if on { "true" } else { "false" });
	dt.send(Request::Preserve(on).into());
}

/// The list scrolled: it follows new messages while at the bottom.
fn scrolled(dt: &mut Devtools) {
	let list = dt.panels.console.list;
	let top = dt.ui.node(list).scroll[1];
	let max = dt.ui.max_scroll(list)[1];
	dt.panels.console.stick = top >= max - 4.0;
}

/// A click on the list's empty space focuses the prompt.
fn list_click(dt: &mut Devtools, ev: &Event) {
	let p = &dt.panels.console;
	if ev.target == p.list && dt.ui.focused() != Some(p.prompt) {
		let prompt = p.prompt;
		dt.ui.focus(prompt);
	}
}

/// The panel's own keys: ⌘K / Ctrl+L clear.
fn key(dt: &mut Devtools, ev: &mut Event) {
	let Some(Key::Char(c)) = ev.key.clone() else {
		return;
	};
	let mods = ev.mods;
	let cmd = if cfg!(target_os = "macos") {
		mods.meta
	} else {
		mods.ctrl
	};
	let clear = (cmd && !mods.shift && c.eq_ignore_ascii_case(&'k'))
		|| (mods.ctrl && !mods.meta && c.eq_ignore_ascii_case(&'l'));
	if clear {
		ev.prevent();
		ev.stop();
		dt.send(Request::Clear.into());
	}
}

/// The prompt's keys.
fn prompt_key(dt: &mut Devtools, ev: &mut Event) {
	let Some(key) = ev.key.clone() else { return };
	let mods = ev.mods;
	let prompt = dt.panels.console.prompt;
	let value = dt.ui.input_value(prompt).to_owned();
	let caret = dt.ui.node(prompt).input.caret.min(value.len());
	let listing = dt.panels.console.open.is_some();
	let handled = match key {
		Key::Enter if listing && !mods.shift => {
			accept(dt);
			true
		},
		Key::Enter if !mods.shift && !mods.alt => {
			run(dt, &value);
			true
		},
		Key::Tab if !mods.shift && !mods.meta && !mods.ctrl => {
			if listing {
				accept(dt);
			} else {
				let before = value[..caret].to_owned();
				dt.panels.console.asked = Some(before.clone());
				dt.send(Request::Complete(before).into());
			}
			true
		},
		Key::Escape if listing => {
			close_list(dt);
			true
		},
		Key::Up if listing => {
			pick(dt, false);
			true
		},
		Key::Down if listing => {
			pick(dt, true);
			true
		},
		Key::Up if !mods.shift && !value[..caret].contains('\n') => walk(dt, &value, false),
		Key::Down if !mods.shift && !value[caret..].contains('\n') => walk(dt, &value, true),
		_ => false,
	};
	if handled {
		ev.prevent();
		ev.stop();
	}
}

/// Runs the prompt's code.
fn run(dt: &mut Devtools, code: &str) {
	if code.trim().is_empty() {
		return;
	}
	let p = &mut dt.panels.console;
	if p.history.last().map(String::as_str) != Some(code) {
		p.history.push(code.to_owned());
	}
	p.walking = None;
	p.draft.clear();
	p.stick = true;
	let prompt = p.prompt;
	close_list(dt);
	dt.ui.set_input_value(prompt, "");
	fit_prompt(dt);
	dt.send(Request::Eval(code.to_owned()).into());
}

/// Steps through the history; returns whether it moved.
fn walk(dt: &mut Devtools, value: &str, forward: bool) -> bool {
	let p = &mut dt.panels.console;
	let next = match (p.walking, forward) {
		(None, false) if !p.history.is_empty() => {
			value.clone_into(&mut p.draft);
			Some(p.history.len() - 1)
		},
		(Some(at), false) => Some(at.saturating_sub(1)),
		(Some(at), true) if at + 1 < p.history.len() => Some(at + 1),
		(Some(_), true) => None,
		_ => return false,
	};
	let text = next.map_or_else(|| p.draft.clone(), |at| p.history[at].clone());
	p.walking = next;
	let prompt = p.prompt;
	dt.ui.set_input_value(prompt, &text);
	fit_prompt(dt);
	true
}

/// The prompt changed: refines an open completion list.
fn typed(dt: &mut Devtools) {
	fit_prompt(dt);
	if dt.panels.console.open.is_none() {
		return;
	}
	let prompt = dt.panels.console.prompt;
	let value = dt.ui.input_value(prompt);
	let caret = dt.ui.node(prompt).input.caret.min(value.len());
	let before = value[..caret].to_owned();
	dt.panels.console.asked = Some(before.clone());
	dt.send(Request::Complete(before).into());
}

/// Sizes the prompt to its lines.
fn fit_prompt(dt: &mut Devtools) {
	let prompt = dt.panels.console.prompt;
	let lines = dt
		.ui
		.input_value(prompt)
		.split('\n')
		.count()
		.clamp(1, PROMPT_LINES);
	let (line, pad) = PROMPT_METRICS;
	dt.ui
		.set_style(prompt, format!("height:{}px", lines as f32 * line + pad));
}

/// Shows completions that answer the last Tab.
fn complete(dt: &mut Devtools) {
	let (input, start, items) = {
		let link = dt.link.borrow();
		let completion = &link.model.console.completion;
		if dt.panels.console.asked.as_deref() != Some(completion.input.as_str()) {
			return;
		}
		let items: Vec<String> = completion.items.iter().take(SUGGESTIONS).cloned().collect();
		(completion.input.clone(), completion.start, items)
	};
	dt.panels.console.asked = None;
	match items.len() {
		0 => close_list(dt),
		1 if dt.panels.console.open.is_none() => {
			if items[0] != input[start..] {
				apply(dt, &input, start, &items[0]);
			}
		},
		_ => {
			let at = dt
				.panels
				.console
				.open
				.as_ref()
				.and_then(|s| items.iter().position(|i| *i == s.items[s.at]))
				.unwrap_or(0);
			dt.panels.console.open = Some(Suggest { input, start, items, at });
			draw_list(dt);
			let (list, prompt) = (dt.panels.console.suggest, dt.panels.console.prompt);
			dt.ui
				.light_dismiss(list, Some(prompt), |dt: &mut Devtools| {
					if dt.panels.console.open.is_some() {
						close_list(dt);
					}
				});
		},
	}
}

/// Draws the open completion list.
fn draw_list(dt: &mut Devtools) {
	let p = &dt.panels.console;
	let list = p.suggest;
	dt.ui.clear_children(list);
	let Some(open) = &p.open else {
		dt.ui.remove_class(list, "on");
		return;
	};
	let (items, at) = (open.items.clone(), open.at);
	for (i, item) in items.iter().enumerate() {
		let option = dt.ui.create(Tag::Div);
		dt.ui.add_class(option, "dc-opt");
		dt.ui.set_attr(option, "role", "option");
		dt.ui
			.set_attr(option, "aria-selected", if i == at { "true" } else { "false" });
		dt.ui.toggle_class(option, "on", i == at);
		dt.ui.append_text(option, item);
		dt.ui
			.on(option, EventKind::PointerDown, move |dt: &mut Devtools, ev| {
				ev.prevent();
				if let Some(open) = &mut dt.panels.console.open {
					open.at = i;
				}
				accept(dt);
			});
		dt.ui.append(list, option);
	}
	dt.ui.add_class(list, "on");
	if let Some(option) = dt.ui.children(list).get(at).copied() {
		dt.ui
			.scroll_into_view(option, stencil_ui::ScrollBlock::Nearest);
	}
}

/// Moves the highlighted completion.
fn pick(dt: &mut Devtools, down: bool) {
	if let Some(open) = &mut dt.panels.console.open {
		let n = open.items.len();
		open.at = if down {
			(open.at + 1) % n
		} else {
			(open.at + n - 1) % n
		};
	}
	draw_list(dt);
}

/// Takes the highlighted completion.
fn accept(dt: &mut Devtools) {
	let Some(open) = dt.panels.console.open.take() else {
		return;
	};
	let item = open.items[open.at].clone();
	apply(dt, &open.input, open.start, &item);
	draw_list(dt);
}

/// Closes the completion list.
fn close_list(dt: &mut Devtools) {
	dt.panels.console.open = None;
	dt.panels.console.asked = None;
	draw_list(dt);
}

/// Replaces the word starting at `start` of the prompt text `input`
/// (before the caret) with `item`, keeping the text after the caret.
fn apply(dt: &mut Devtools, input: &str, start: usize, item: &str) {
	let prompt = dt.panels.console.prompt;
	let value = dt.ui.input_value(prompt).to_owned();
	let caret = dt.ui.node(prompt).input.caret.min(value.len());
	let tail = if value.starts_with(input) {
		&value[input.len().max(caret)..]
	} else {
		&value[caret..]
	};
	let head = format!("{}{item}", &input[..start.min(input.len())]);
	let text = format!("{head}{tail}");
	dt.ui.set_input_value(prompt, &text);
	let at = head.chars().count();
	dt.ui.select_input_range(prompt, at, at);
}
