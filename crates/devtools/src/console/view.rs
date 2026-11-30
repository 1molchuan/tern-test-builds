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

use stencil_highlight::{self as highlight, Grammar};
use stencil_i18n::tr;
use stencil_icons::Icon;
use stencil_kit::{
	Completion, Empty, HistoryDirection, KeyHandled, KeyOutcome, ListboxReveal, ListboxRow, Menu,
	MenuItem, SearchField, TextArea, TextAreaHandle,
	components::json_tree::{JsonLoads, JsonTree},
};
use stencil_ui::{Component, Event, EventKind, Key, NodeId, Tag, Ui, ui};

use super::{Entry, Kind, Model, Remote, Request, ValueKind};
use crate::{
	agent::Level,
	link::{DrawerTab, Highlight, Tab},
	view::{Front, Hosts},
};

/// Lines the prompt grows to before it scrolls.
const PROMPT_LINES: usize = 8;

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
	const NAME_KEYS: [&'static str; 4] =
		["console.verbose", "console.info", "console.warnings", "console.errors"];

	/// Whether `level` shows.
	const fn allows(self, level: Level) -> bool {
		self.0[index(level)]
	}

	/// The button's label.
	fn label(self) -> std::borrow::Cow<'static, str> {
		match self.0 {
			[true, true, true, true] => tr!("console.all_levels"),
			[false, true, true, true] => tr!("console.default_levels"),
			[false, false, false, true] => tr!("console.errors_only"),
			[false, false, true, false] => tr!("console.warnings_only"),
			[false, false, false, false] => tr!("console.hide_all"),
			_ => tr!("console.custom_levels"),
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
struct Suggest {
	/// The prompt text before the caret it completes.
	input: String,
	/// Where the replaced word starts.
	start: usize,
	/// The items.
	items: Vec<String>,
	/// The mounted completion popup.
	popup: Completion<Front>,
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
	prompt:      TextAreaHandle,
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
	/// Trees waiting for their children.
	pending:     JsonLoads<u32>,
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
	pub fn mount(ui: &mut Ui<Front>, hosts: &Hosts) -> Self {
		let tab_host = hosts.panel(Tab::Console);
		let drawer_host = hosts.drawer(DrawerTab::Console);
		let away = Empty::<Front>::default()
			.title(tr!("console.open_elsewhere"))
			.skin(stencil_kit::EmptySkin { root: "dc-away", ..Default::default() })
			.mount(ui, drawer_host)
			.root;
		ui.add_class(away, "dt-empty");
		let r = ui!(ui, tab_host =>
			<div class="dt-console" role="region" aria-label={tr!("console.panel_label")}
				on:keydown={|dt: &mut Front, ev| key(dt, ev)}>
				<div class="dt-toolbar dc-bar" role="toolbar" aria-label={tr!("console.panel_label")}>
					<button class="dt-tool" title={tr!("console.clear_shortcut")} aria-label={tr!("console.clear")}
						on:click={|dt: &mut Front, _| dt.send(Request::Clear.into())}><i:slash-circle/></button>
					<span class="dt-sep" aria-hidden="true"/>
					<span ref=search_host class="dc-search-host"/>
					<button ref=levels_btn class="dc-levels" title={tr!("console.log_levels")} aria-haspopup="menu"
						on:click={|dt: &mut Front, _| levels_menu(dt)}>
						<span class="dc-levels-l">{tr!("console.default_levels")}</span><i:chev/></button>
					<span class="dt-fill"/>
					<span ref=hidden class="dc-hidden"/>
					<button ref=time_btn class="dt-tool" title={tr!("console.show_timestamps")}
						aria-label={tr!("console.show_timestamps")} aria-pressed="false"
						on:click={|dt: &mut Front, _| toggle_time(dt)}><i:clock/></button>
					<button ref=keep_btn class="dt-tool" title={tr!("console.preserve_log_title")}
						aria-label={tr!("console.preserve_log")} aria-pressed="false"
						on:click={|dt: &mut Front, _| toggle_preserve(dt)}><i:pin/></button>
				</div>
				<div ref=list class="dc-list" role="log" aria-label={tr!("console.messages")}
					on:scroll={|dt: &mut Front, _| scrolled(dt)}
					on:click={|dt: &mut Front, ev| list_click(dt, ev)}>
					<div ref=elided class="dc-elided"/>
				</div>
				<div ref=prompt_host class="dc-prompt"/>
			</div>
		);
		let filter = SearchField::<Front>::default()
			.label(tr!("console.filter"))
			.on_input(|dt, _| filtered(dt))
			.mount(ui, r.search_host);
		ui.add_class(filter.root, "dc-search");
		ui.add_class(filter.input, "dc-filter");
		let prompt = TextArea::<Front>::default()
			.label(tr!("console.prompt"))
			.placeholder(tr!("console.prompt_placeholder"))
			.spellcheck(false)
			.max_rows(PROMPT_LINES)
			.on_key(prompt_key)
			.on_submit(run)
			.history(walk)
			.on_input(|dt, _| typed(dt))
			.mount(ui, r.prompt_host);
		ui.add_class(prompt.root, "dc-area");
		ui.add_class(prompt.input, "dc-input");
		ui!(ui, prompt.prefix => <span class="dc-chev" aria-hidden="true"><i:chev-r/></span>);
		let (warn_issue, error_issue) = mount_issues(ui, hosts.issues);
		Self {
			root: r.root,
			tab_host,
			drawer_host,
			away,
			list: r.list,
			elided: r.elided,
			prompt,
			filter: filter.input,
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
			pending: JsonLoads::default(),
			stick: true,
			history: Vec::new(),
			walking: None,
			draft: String::new(),
			asked: None,
			open: None,
		}
	}

	/// Renders what the agent published.
	pub fn render(dt: &mut Front) {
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

/// Keeps the prompt and its history when the shell is remounted.
pub(crate) fn preserve_for_locale(dt: &mut Front, new: &mut Panel) {
	close_list(dt);
	let ui = &mut dt.ui;
	let old = &mut dt.panels.console;
	new.history = std::mem::take(&mut old.history);
	new.walking = old.walking;
	new.draft = std::mem::take(&mut old.draft);
	new.levels = old.levels;
	new.query = std::mem::take(&mut old.query);
	new.revealed = old.revealed;
	let text = old.prompt.value(ui);
	new.prompt.set_value(ui, &text);
	let filter = ui.input_value(old.filter).to_owned();
	ui.set_input_value(new.filter, &filter);
	let label = first_child(ui, new.levels_btn);
	ui.set_text(label, &new.levels.label());
}

impl From<Request> for crate::Request {
	fn from(request: Request) -> Self {
		Self::Console(request)
	}
}

/// Moves the root into the Console tab or the drawer, whichever shows it.
fn place(dt: &mut Front, main: bool, drawer: bool) {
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
	prompt.focus(&mut dt.ui);
	if stick {
		dt.ui
			.scroll_to(list, 0.0, f32::MAX, stencil_ui::ScrollBehavior::Instant);
	}
}

/// The toolbar's warning and error counters, in `host`.
fn mount_issues(ui: &mut Ui<Front>, host: NodeId) -> ((NodeId, NodeId), (NodeId, NodeId)) {
	let r = ui!(ui, host =>
		<span class="dc-issues">
			<button ref=warn class="dc-issue warn" title={tr!("console.warnings_title")}
				aria-label={tr!("console.warnings")}
				on:click={|dt: &mut Front, _| show_only(dt, Level::Warn)}>
				<i:warn/><span ref=warn_n class="dc-issue-n"/></button>
			<button ref=error class="dc-issue error" title={tr!("console.errors_title")}
				aria-label={tr!("console.errors")}
				on:click={|dt: &mut Front, _| show_only(dt, Level::Error)}>
				<i:x-circle/><span ref=error_n class="dc-issue-n"/></button>
		</span>
	);
	((r.warn, r.warn_n), (r.error, r.error_n))
}

/// Updates the toolbar's counters.
fn counters(ui: &mut Ui<Front>, p: &Panel, model: &Model) {
	for ((button, number), count, label, title) in [
		(p.warn_issue, model.warnings, "console.warning_count", "console.warning_count_title"),
		(p.error_issue, model.errors, "console.error_count", "console.error_count_title"),
	] {
		ui.toggle_class(button, "on", count > 0);
		ui.set_text(number, count.format_into(&mut NumBuffer::new()));
		ui.set_attr(button, "aria-label", tr!(label, count = count));
		ui.set_attr(button, "title", tr!(title, count = count));
	}
}

/// Opens the Console showing only `level`.
fn show_only(dt: &mut Front, level: Level) {
	let mut levels = [false; 4];
	levels[index(level)] = true;
	dt.panels.console.levels = Levels(levels);
	dt.show(Tab::Console);
	refilter(dt);
}

/// Brings the rows in line with `model`.
fn sync(ui: &mut Ui<Front>, p: &mut Panel, model: &Model) {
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
		ui.set_text(p.elided, &tr!("console.older_messages", count = model.dropped));
	}
	p.pending.resolve(|kids, id| match model.props.get(id) {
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
				ui.append(kids, line);
			}
			if props.is_empty() {
				let none = ui.create(Tag::Div);
				ui.add_class(none, "dc-prop");
				ui.add_class(none, "dc-none");
				ui.append_text(none, &tr!("console.expired_children"));
				ui.append(kids, none);
			}
			true
		},
		None => false,
	});
	hidden_note(ui, p);
	if p.stick {
		ui.scroll_to(p.list, 0.0, f32::MAX, stencil_ui::ScrollBehavior::Instant);
	}
}

/// Builds the row of `entry` at the end of `list`; code lines to highlight
/// go to `code`.
fn row(ui: &mut Ui<Front>, list: NodeId, entry: &Entry, code: &mut Vec<(NodeId, String)>) -> Row {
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
fn value(ui: &mut Ui<Front>, parent: NodeId, v: &Remote) {
	let label = |ui: &mut Ui<Front>, at: NodeId| {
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
			ui.set_attr(link, "title", tr!("application.reveal_in_elements"));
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
	let tree = JsonTree::retained(r.root);
	let kids = r.kids;
	ui.on(r.head, EventKind::Click, move |dt: &mut Front, ev| {
		ev.stop();
		toggle(dt, &tree, kids, id);
	});
	if let Some(node) = v.node {
		ui.set_attr(r.head, "title", tr!("console.expand_title"));
		element_events(ui, r.head, node);
	}
}

/// `<div#app.card>` with the tag in the tag color.
fn element_label(ui: &mut Ui<Front>, at: NodeId, text: &str) {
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
fn element_events(ui: &mut Ui<Front>, at: NodeId, node: NodeId) {
	ui.on(at, EventKind::PointerEnter, move |dt: &mut Front, _| {
		dt.send(crate::Request::Highlight(Some(Highlight::Node(node))));
	});
	ui.on(at, EventKind::PointerLeave, |dt: &mut Front, _| {
		dt.send(crate::Request::Highlight(None));
	});
	let reveal = move |dt: &mut Front, ev: &mut Event| {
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
fn toggle(dt: &mut Front, tree: &JsonTree, kids: NodeId, id: u32) {
	let Some(head) = dt.ui.children(tree.root).first().copied() else {
		return;
	};
	let p = &mut dt.panels.console;
	if tree.toggle_retained_load(&mut dt.ui, head, kids, &mut p.pending, id) {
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
fn refilter(dt: &mut Front) {
	let p = &dt.panels.console;
	for row in &p.rows {
		dt.ui.toggle_class(row.node, "off", !visible(p, row));
	}
	let label = first_child(&dt.ui, p.levels_btn);
	dt.ui.set_text(label, &p.levels.label());
	hidden_note(&mut dt.ui, p);
}

/// Updates the "N hidden" note.
fn hidden_note(ui: &mut Ui<Front>, p: &Panel) {
	let hidden = p.rows.iter().filter(|r| !visible(p, r)).count();
	ui.toggle_class(p.hidden, "on", hidden > 0);
	if hidden > 0 {
		ui.set_text(p.hidden, &tr!("console.hidden_count", count = hidden));
	}
}

/// The first child of `node` (the label span of a button).
fn first_child(ui: &Ui<Front>, node: NodeId) -> NodeId {
	ui.children(node).first().copied().unwrap_or(node)
}

/// The filter field changed.
fn filtered(dt: &mut Front) {
	let filter = dt.panels.console.filter;
	dt.panels.console.query = dt.ui.input_value(filter).trim().to_lowercase();
	refilter(dt);
}

/// The levels menu.
fn levels_menu(dt: &mut Front) {
	let levels = dt.panels.console.levels;
	let mut menu = Menu::<Front>::default().label(tr!("console.log_levels"));
	for (i, name) in Levels::NAME_KEYS.iter().enumerate() {
		menu = menu.item(MenuItem::new(tr!(*name)).checked(levels.0[i]).on_click(
			move |dt: &mut Front| {
				let p = &mut dt.panels.console;
				p.levels.0[i] = !p.levels.0[i];
				refilter(dt);
			},
		));
	}
	menu =
		menu
			.item(MenuItem::separator())
			.item(MenuItem::new(tr!("console.default_levels")).on_click(|dt: &mut Front| {
				dt.panels.console.levels = Levels::default();
				refilter(dt);
			}));
	let anchor = dt.panels.console.levels_btn;
	dt.open_menu_below(menu, anchor);
}

/// Shows or hides the timestamps.
fn toggle_time(dt: &mut Front) {
	let p = &dt.panels.console;
	let on = !dt.ui.has_class(p.root, "stamps");
	let (root, button) = (p.root, p.time_btn);
	dt.ui.toggle_class(root, "stamps", on);
	dt.ui.toggle_class(button, "on", on);
	dt.ui
		.set_attr(button, "aria-pressed", if on { "true" } else { "false" });
}

/// Turns Preserve log on or off.
fn toggle_preserve(dt: &mut Front) {
	let button = dt.panels.console.keep_btn;
	let on = !dt.ui.has_class(button, "on");
	dt.ui.toggle_class(button, "on", on);
	dt.ui
		.set_attr(button, "aria-pressed", if on { "true" } else { "false" });
	dt.send(Request::Preserve(on).into());
}

/// The list scrolled: it follows new messages while at the bottom.
fn scrolled(dt: &mut Front) {
	let list = dt.panels.console.list;
	let top = dt.ui.node(list).scroll[1];
	let max = dt.ui.max_scroll(list)[1];
	dt.panels.console.stick = top >= max - 4.0;
}

/// A click on the list's empty space focuses the prompt.
fn list_click(dt: &mut Front, ev: &Event) {
	let p = &dt.panels.console;
	if ev.target == p.list && dt.ui.focused() != Some(p.prompt.input) {
		let prompt = p.prompt;
		prompt.focus(&mut dt.ui);
	}
}

/// The panel's own keys: ⌘K and ⌃L clear (Ctrl+K and Ctrl+L on a PC).
fn key(dt: &mut Front, ev: &mut Event) {
	let Some(Key::Char(c)) = ev.key else {
		return;
	};
	let mods = ev.mods;
	// A PC's Ctrl is the command key: hosts report it as `primary`.
	let ctrl = if cfg!(target_os = "macos") {
		mods.secondary && !mods.primary
	} else {
		mods.primary && !mods.secondary
	};
	let clear = (mods.primary && !mods.shift && c.eq_ignore_ascii_case(&'k'))
		|| (ctrl && c.eq_ignore_ascii_case(&'l'));
	if clear {
		ev.prevent();
		ev.stop();
		dt.send(Request::Clear.into());
	}
}

/// Routes completion keys before the textarea handles submit and history.
fn prompt_key(dt: &mut Front, ev: &Event) -> KeyHandled {
	if let Some(open) = &dt.panels.console.open {
		match open.popup.key(ev) {
			KeyOutcome::Select(index) => {
				if let Some(open) = &mut dt.panels.console.open {
					open.popup.select(&mut dt.ui, index, ListboxReveal::Nearest);
				}
				return KeyHandled::Handled;
			},
			KeyOutcome::Accept(index) => {
				accept(dt, index);
				return KeyHandled::Handled;
			},
			KeyOutcome::Dismiss => {
				close_list(dt);
				return KeyHandled::Handled;
			},
			KeyOutcome::Ignored => {},
		}
	}
	if ev.key == Some(Key::Enter)
		&& !ev.mods.shift
		&& !ev.mods.alt
		&& (ev.mods.primary || ev.mods.secondary)
	{
		let value = dt.ui.input_value(dt.panels.console.prompt.input).to_owned();
		run(dt, &value);
		return KeyHandled::Handled;
	}
	if ev.key == Some(Key::Tab) && !ev.mods.shift && !ev.mods.primary && !ev.mods.secondary {
		let prompt = dt.panels.console.prompt.input;
		let value = dt.ui.input_value(prompt);
		let caret = dt.ui.node(prompt).input().caret().min(value.len());
		let before = value[..caret].to_owned();
		dt.panels.console.asked = Some(before.clone());
		dt.send(Request::Complete(before).into());
		return KeyHandled::Handled;
	}
	KeyHandled::Continue
}

/// Runs the prompt's code.
fn run(dt: &mut Front, code: &str) {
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
	prompt.set_value(&mut dt.ui, "");
	dt.send(Request::Eval(code.to_owned()).into());
}

/// Steps through the command history.
fn walk(dt: &mut Front, direction: HistoryDirection, value: &str) -> Option<String> {
	let p = &mut dt.panels.console;
	let next = match (p.walking, direction) {
		(None, HistoryDirection::Older) if !p.history.is_empty() => {
			value.clone_into(&mut p.draft);
			Some(p.history.len() - 1)
		},
		(Some(at), HistoryDirection::Older) => Some(at.saturating_sub(1)),
		(Some(at), HistoryDirection::Newer) if at + 1 < p.history.len() => Some(at + 1),
		(Some(_), HistoryDirection::Newer) => None,
		_ => return None,
	};
	let text = next.map_or_else(|| p.draft.clone(), |at| p.history[at].clone());
	p.walking = next;
	Some(text)
}

/// The prompt changed: refines an open completion list.
fn typed(dt: &mut Front) {
	if dt.panels.console.open.is_none() {
		return;
	}
	let prompt = dt.panels.console.prompt.input;
	let value = dt.ui.input_value(prompt);
	let caret = dt.ui.node(prompt).input().caret().min(value.len());
	let before = value[..caret].to_owned();
	dt.panels.console.asked = Some(before.clone());
	dt.send(Request::Complete(before).into());
}

/// Shows completions that answer the last Tab.
fn complete(dt: &mut Front) {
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
				.and_then(|s| items.iter().position(|i| *i == s.items[s.popup.sel()]))
				.unwrap_or(0);
			if let Some(old) = dt.panels.console.open.take() {
				old.popup.remove(&mut dt.ui);
			}
			let rows: Vec<ListboxRow> = items
				.iter()
				.map(|item| ListboxRow { label: item.clone(), ..Default::default() })
				.collect();
			let prompt = dt.panels.console.prompt;
			let caret = prompt
				.caret_rect(&dt.ui)
				.unwrap_or_else(|| dt.ui.rect(prompt.input));
			let mut popup = Completion::mount_capped(
				&mut dt.ui,
				"dc-suggest",
				&tr!("console.completions"),
				&rows,
				caret,
				SUGGESTIONS,
				accept,
				|dt: &mut Front, index| {
					if let Some(open) = &mut dt.panels.console.open {
						open.popup.select(&mut dt.ui, index, ListboxReveal::Nearest);
					}
				},
			);
			popup.attach_anchor(&mut dt.ui, prompt.input);
			popup.select(&mut dt.ui, at, ListboxReveal::Nearest);
			let root = popup.root();
			dt.panels.console.open = Some(Suggest { input, start, items, popup });
			dt.ui
				.light_dismiss(root, Some(prompt.input), |dt: &mut Front| close_list(dt));
		},
	}
}

/// Takes the selected completion.
fn accept(dt: &mut Front, index: usize) {
	let Some(open) = dt.panels.console.open.take() else {
		return;
	};
	if let Some(item) = open.items.get(index) {
		apply(dt, &open.input, open.start, item);
	}
	open.popup.remove(&mut dt.ui);
}

/// Closes the completion list.
fn close_list(dt: &mut Front) {
	if let Some(open) = dt.panels.console.open.take() {
		open.popup.remove(&mut dt.ui);
	}
	dt.panels.console.asked = None;
}

/// Replaces the word starting at `start` of the prompt text `input`
/// (before the caret) with `item`, keeping the text after the caret.
fn apply(dt: &mut Front, input: &str, start: usize, item: &str) {
	let prompt = dt.panels.console.prompt.input;
	let value = dt.ui.input_value(prompt).to_owned();
	let caret = dt.ui.node(prompt).input().caret().min(value.len());
	let tail = if value.starts_with(input) {
		&value[input.len().max(caret)..]
	} else {
		&value[caret..]
	};
	let head = format!("{}{item}", &input[..start.min(input.len())]);
	let text = format!("{head}{tail}");
	dt.panels.console.prompt.set_value(&mut dt.ui, &text);
	let at = head.chars().count();
	dt.ui.select_input_range(prompt, at, at);
}
