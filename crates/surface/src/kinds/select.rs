//! Select (`docs/src/elements/input.md`): `select`, a value picked from a
//! menu, covering a select, a native-style popup button and a combobox.
//!
//! Looks: `variant: "field"` (default) is kit's select (`.sel-btn`, a 30px
//! card button; its menu a glass `.pop.sel-menu` with a check on the current
//! option and the option's mono `detail` at the right); `variant: "quiet"` is
//! a ringless trigger for panel heads and bars, a hover pill with a muted
//! `label` before the value, its menu tinting the current option in the
//! accent. `search: true` makes either a combobox: open, a field's trigger
//! becomes the search line (icon, the program's `query` with a drawn caret at
//! `cursor`, a `"3 of 24"` count), a quiet one's search line heads its menu;
//! the labels mark the query's hits (`mark.sf-mark`, as `list` marks a
//! filter) and `group` names draw section headers.
//!
//! DOM: `div.sf.sf-select[data-variant][data-size][.open][.search][.disabled]`
//! holds the trigger `button.sf-select-btn` (`role=combobox`,
//! `aria-haspopup=listbox`, `aria-expanded`): `span.sf-select-ic`,
//! `span.sf-select-label`, `span.sf-select-v`, `svg.ico.sf-select-chev`; or
//! while a field searches `span.sf-select-find-ic`, `span.sf-select-field`
//! (`span.sf-select-q`, `span.sf-select-caret`, `span.sf-select-ph`) and
//! `span.sf-select-count`. Open, the menu
//! `div.pop.sel-menu.sf-select-menu(role=listbox)[.up][.end]` follows it:
//! a quiet combobox's `div.sf-select-find`, then `div.sf-select-rows` of
//! `div.mi-sec.sf-select-group` headers and
//! `div.mi.sf-select-opt[.cur][.sel][.dis]` rows (`role=option`,
//! `aria-selected`)
//! (`span.mi-ck`, `span.sf-select-ic`, `span.sf-select-text`, `span.sub`), or
//! `div.sf-select-empty`. The menu hangs under the trigger inside the node;
//! the fit flips it over the trigger (`.up`) or to its right edge (`.end`)
//! when the pane has more room that way.
//!
//! Keys are the program's: nodes never take focus, so the program drives
//! `open`, `active` (the highlighted option), `value` and, searching, `query`
//! and `cursor` from its own key handler, filtering `options` itself. The
//! pointer acts locally and at once, as `el` controls do: a click on the
//! trigger opens or closes the menu (`toggle` with `open`), a click on an
//! option picks it and closes the menu (`change` with `value` when it is
//! another value, then `toggle`), input outside closes it (light dismiss).
//! The local open state and pick last while the node is drawn; a program
//! `open` or `value` that changes from what was last drawn wins over them.
//! A disabled select, and any select on a surface that does not listen,
//! opens nothing and sends nothing.

use std::{cell::RefCell, rc::Rc};

use serde_json::{Value, json};
use stencil_term::Node;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, HasUi, NodeId, PointerButton, ScrollBlock, Tag, Ui};

use crate::{
	icons,
	kinds::{button, chips, editor, list},
	props::Props,
	view::{Cx, FitWhen, Mounted, Pass, State},
};

/// The gap between the trigger and its menu (CSS px, mirrors `select.css`).
const GAP: f32 = 4.0;

/// One entry of `options`.
#[derive(Clone, Default)]
struct Opt {
	/// What `value` and `change` carry.
	value:    String,
	/// What it shows (the value when absent).
	label:    String,
	/// The muted mono text at its right.
	detail:   Option<String>,
	/// Its leading icon.
	icon:     Option<Icon>,
	/// The section it heads or continues.
	group:    Option<String>,
	/// Shown, never picked.
	disabled: bool,
}

/// A select's props as drawn and its local state.
#[derive(Default)]
struct Sel {
	/// The options, in order.
	opts:     Vec<Opt>,
	/// `variant: "quiet"`.
	quiet:    bool,
	/// `size: "sm"`.
	sm:       bool,
	/// `search: true`.
	search:   bool,
	/// The muted label before the value (empty: none).
	label:    String,
	/// The trigger's text without a value, and the search line's without a
	/// query (empty: the defaults).
	ph:       String,
	/// `disabled`: `Some("")`, or the reason.
	disabled: Option<String>,
	/// The common `aria` prop, the combobox's name.
	aria:     Option<String>,
	/// The search text.
	query:    String,
	/// The caret in `query` (UTF-16; `None`: its end).
	cursor:   Option<usize>,
	/// The catalog size the count reads against.
	total:    Option<usize>,
	/// The text of an empty menu (empty: the default).
	empty:    String,
	/// The program's `value`.
	value:    Option<String>,
	/// The program's `open`.
	open:     bool,
	/// The program's `active`.
	active:   Option<String>,
	/// The user's pick, until the program's `value` changes.
	picked:   Option<String>,
	/// The user's open or close, until the program's `open` changes.
	opened:   Option<bool>,
	/// The trigger.
	btn:      Option<NodeId>,
	/// The menu, while open.
	menu:     Option<NodeId>,
	/// The menu opens over the trigger ([`fit`]).
	up:       bool,
	/// The menu lines up with the trigger's right edge ([`fit`]).
	end:      bool,
	/// The menu's rows were redrawn: the next fit scrolls the highlighted
	/// option into view.
	reveal:   bool,
}

impl Sel {
	/// Reads `p`; a changed `value` or `open` drops the local pick or open
	/// state, so the program's change wins.
	fn read(&mut self, p: Props<'_>) {
		let value = p.str("value").map(str::to_owned);
		if value != self.value {
			self.picked = None;
		}
		self.value = value;
		let open = p.flag("open");
		if open != self.open {
			self.opened = None;
		}
		self.open = open;
		self.active = p.str("active").map(str::to_owned);
		self.opts = options(p);
		self.quiet = p.str("variant") == Some("quiet");
		self.sm = p.str("size") == Some("sm");
		self.search = p.flag("search");
		p.str("label")
			.unwrap_or_default()
			.clone_into(&mut self.label);
		p.str("placeholder")
			.unwrap_or_default()
			.clone_into(&mut self.ph);
		self.disabled = button::disabled(p).map(str::to_owned);
		self.aria = p.str("aria").map(str::to_owned);
		p.str("query")
			.unwrap_or_default()
			.clone_into(&mut self.query);
		self.cursor = p.count("cursor");
		self.total = p.count("total");
		p.str("empty")
			.unwrap_or_default()
			.clone_into(&mut self.empty);
	}

	/// The value shown: the user's pick, else the program's.
	fn current(&self) -> Option<&str> {
		self.picked.as_deref().or(self.value.as_deref())
	}

	/// Whether the menu shows: the user's open state, else the program's;
	/// never while disabled.
	fn is_open(&self) -> bool {
		self.disabled.is_none() && self.opened.unwrap_or(self.open)
	}

	/// The highlighted option: the program's `active` when it names an
	/// option, else the current value.
	fn highlighted(&self) -> Option<&str> {
		self
			.active
			.as_deref()
			.filter(|a| self.opts.iter().any(|o| o.value == *a))
			.or_else(|| self.current())
	}

	/// The trigger searches in place of showing the value.
	fn searching(&self) -> bool {
		self.search && !self.quiet && self.is_open()
	}
}

/// The `options` prop: plain strings (value and label) or `{value, label?,
/// detail?, icon?, group?, disabled?}` objects; anything else is skipped.
fn options(p: Props<'_>) -> Vec<Opt> {
	p.arr("options")
		.iter()
		.filter_map(|v| match v {
			Value::String(s) => Some(Opt { value: s.clone(), label: s.clone(), ..Opt::default() }),
			Value::Object(o) => {
				let o = Props(o);
				let value = o.str("value")?.to_owned();
				let text = |k: &str| o.str(k).filter(|t| !t.is_empty()).map(str::to_owned);
				Some(Opt {
					label: text("label").unwrap_or_else(|| value.clone()),
					detail: text("detail"),
					icon: o.str("icon").and_then(icons::named),
					group: text("group"),
					disabled: o.flag("disabled"),
					value,
				})
			},
			_ => None,
		})
		.collect()
}

/// Builds or patches a `select` (see the module docs).
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	let el = m.el;
	if pass.first {
		// Pointer-only: a press leaves the keys where they are.
		cx.on(el, EventKind::PointerDown, |_: &mut State, _: &mut Ui<A>, ev: &mut Event| {
			if ev.button == PointerButton::Primary {
				ev.keep_focus();
			}
		});
		let (id, rc) = (node.id().to_owned(), Rc::clone(cx.rc));
		cx.on(el, EventKind::Click, move |st: &mut State, ui: &mut Ui<A>, ev: &mut Event| {
			click(st, ui, ev, &id, &rc);
		});
		m.fit = Some(FitWhen::default());
	}
	if !pass.props {
		return;
	}
	let s = m.state::<Sel>();
	s.read(Props(node.props()));
	draw(cx.ui, el, s, node.id(), cx.rc);
}

/// Places an open menu once laid out.
///
/// It opens over the trigger when the pane (the `layer` region over it) has
/// more room there than under it and the menu does not fit under it, and
/// from the trigger's right edge when it would run past the pane's right
/// edge and fits that way; the highlighted option scrolls into view after
/// the rows were redrawn.
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, _node: &Node, m: &mut Mounted) {
	let (layer, gap) = (cx.st.regions[2], GAP * cx.st.zoom);
	let Some(s) = sel_mut(m) else {
		return;
	};
	let (Some(btn), Some(menu)) = (s.btn, s.menu) else {
		return;
	};
	let ui = &mut *cx.ui;
	if !ui.contains(menu) {
		return;
	}
	let (pane, b, r) = (ui.rect_now(layer), ui.rect_now(btn), ui.rect_now(menu));
	if pane.h > 0.0 && r.h > 0.0 {
		let below = pane.y + pane.h - (b.y + b.h);
		let above = b.y - pane.y;
		let up = r.h + gap > below && above > below;
		if up != s.up {
			s.up = up;
			ui.toggle_class(menu, "up", up);
		}
		let (left, right) = (b.x, b.x + b.w);
		let end = left + r.w > pane.x + pane.w && right - r.w >= pane.x;
		if end != s.end {
			s.end = end;
			ui.toggle_class(menu, "end", end);
		}
	}
	if std::mem::take(&mut s.reveal)
		&& let Some(row) = find(ui, menu, "sel")
	{
		ui.scroll_into_view(row, ScrollBlock::Nearest);
	}
}

/// The kind state of `m`, when it is a drawn select.
fn sel_mut(m: &mut Mounted) -> Option<&mut Sel> {
	m.state.as_mut()?.downcast_mut::<Sel>()
}

/// Draws `s` into node element `el`: the trigger, and the menu while open
/// (kept while it stays open, so it pops in once), registering its light
/// dismiss.
fn draw<A: HasUi>(ui: &mut Ui<A>, el: NodeId, s: &mut Sel, id: &str, rc: &Rc<RefCell<State>>) {
	let open = s.is_open();
	ui.set_attr(el, "data-variant", if s.quiet { "quiet" } else { "field" });
	ui.set_attr(el, "data-size", if s.sm { "sm" } else { "md" });
	ui.toggle_class(el, "open", open);
	ui.toggle_class(el, "search", s.search);
	ui.toggle_class(el, "disabled", s.disabled.is_some());
	let btn = if let Some(b) = s.btn.filter(|&b| ui.contains(b)) {
		b
	} else {
		let b = ui.create(Tag::Button);
		ui.append(el, b);
		s.btn = Some(b);
		b
	};
	draw_trigger(ui, btn, s, open);
	if !open {
		if let Some(menu) = s.menu.take()
			&& ui.contains(menu)
		{
			ui.remove(menu);
		}
		return;
	}
	let menu = if let Some(mn) = s.menu.filter(|&mn| ui.contains(mn)) {
		mn
	} else {
		let mn = add(ui, el, Tag::Div, "pop sel-menu sf-select-menu");
		ui.set_attr(mn, "role", "listbox");
		s.menu = Some(mn);
		mn
	};
	// Its rows are new: the next fit brings the highlighted one into view.
	s.reveal = true;
	ui.toggle_class(menu, "up", s.up);
	ui.toggle_class(menu, "end", s.end);
	if let Some(n) = name(s) {
		ui.set_attr(menu, "aria-label", n.to_owned());
	} else {
		ui.remove_attr(menu, "aria-label");
	}
	ui.clear_children(menu);
	draw_menu(ui, menu, s);
	let (rc, id) = (Rc::clone(rc), id.to_owned());
	ui.light_dismiss(menu, Some(btn), move |app: &mut A| dismissed(app, &rc, &id));
}

/// The combobox's accessible name: the `aria` prop, else the `label`.
fn name(s: &Sel) -> Option<&str> {
	s.aria
		.as_deref()
		.or_else(|| (!s.label.is_empty()).then_some(s.label.as_str()))
}

/// Draws trigger `btn`: the value (or the search line while a field
/// searches) and its states.
fn draw_trigger<A: 'static>(ui: &mut Ui<A>, btn: NodeId, s: &Sel, open: bool) {
	let searching = s.searching();
	ui.add_class(btn, "sf-select-btn");
	ui.toggle_class(btn, "sel-btn", !s.quiet);
	ui.toggle_class(btn, "sm", s.sm && !s.quiet);
	ui.toggle_class(btn, "searching", searching);
	ui.set_attr(btn, "role", "combobox");
	ui.set_attr(btn, "aria-haspopup", "listbox");
	ui.set_attr(btn, "aria-expanded", if open { "true" } else { "false" });
	if let Some(n) = name(s) {
		ui.set_attr(btn, "aria-label", n.to_owned());
	} else {
		ui.remove_attr(btn, "aria-label");
	}
	if let Some(reason) = s.disabled.as_deref() {
		ui.set_attr(btn, "aria-disabled", "true");
		if reason.is_empty() {
			ui.remove_attr(btn, "title");
		} else {
			ui.set_attr(btn, "title", reason.to_owned());
		}
	} else {
		ui.remove_attr(btn, "aria-disabled");
		ui.remove_attr(btn, "title");
	}
	ui.clear_children(btn);
	if searching {
		ui.remove_class(btn, "empty");
		search_line(ui, btn, s);
		return;
	}
	let cur = s.current();
	let opt = cur.and_then(|v| s.opts.iter().find(|o| o.value == v));
	if let Some(icon) = opt.and_then(|o| o.icon) {
		let ic = add(ui, btn, Tag::Span, "sf-select-ic");
		chips::append_icon(ui, ic, icon);
	}
	if !s.label.is_empty() {
		let l = add(ui, btn, Tag::Span, "sf-select-label");
		ui.append_text(l, &s.label);
	}
	let v = add(ui, btn, Tag::Span, "sf-select-v v");
	// A value the options leave out (a search the program narrowed) shows
	// as itself.
	if let Some(text) = opt.map(|o| o.label.as_str()).or(cur) {
		ui.append_text(v, text);
	} else {
		ui.add_class(v, "ph");
		ui.append_text(
			v,
			if s.ph.is_empty() {
				"Select…"
			} else {
				s.ph.as_str()
			},
		);
	}
	ui.toggle_class(btn, "empty", cur.is_none());
	let chev = chips::append_icon(ui, btn, Icon::Chev);
	ui.add_class(chev, "sf-select-chev");
}

/// Appends the search line to `parent`: a search icon, the query with the
/// caret at `cursor` (the placeholder after it when empty), and while there
/// is a query the count of options shown (`"3 of 24"` with a `total`).
fn search_line<A: 'static>(ui: &mut Ui<A>, parent: NodeId, s: &Sel) {
	let ic = add(ui, parent, Tag::Span, "sf-select-find-ic");
	ui.set_attr(ic, "aria-hidden", "true");
	chips::append_icon(ui, ic, Icon::Search);
	let field = add(ui, parent, Tag::Span, "sf-select-field");
	if s.query.is_empty() {
		add(ui, field, Tag::Span, "sf-select-caret");
		let ph = add(ui, field, Tag::Span, "sf-select-ph");
		ui.append_text(
			ph,
			if s.ph.is_empty() {
				"Search…"
			} else {
				s.ph.as_str()
			},
		);
		return;
	}
	let at = s
		.cursor
		.map_or(s.query.len(), |c| editor::utf16_to_byte(&s.query, c));
	let (before, after) = s.query.split_at(at);
	if !before.is_empty() {
		let q = add(ui, field, Tag::Span, "sf-select-q");
		ui.append_text(q, before);
	}
	add(ui, field, Tag::Span, "sf-select-caret");
	if !after.is_empty() {
		let q = add(ui, field, Tag::Span, "sf-select-q");
		ui.append_text(q, after);
	}
	let n = s.opts.len();
	let count = match s.total {
		Some(total) if total != n => format!("{n} of {total}"),
		_ => n.to_string(),
	};
	let c = add(ui, parent, Tag::Span, "sf-select-count");
	ui.append_text(c, &count);
}

/// Fills open menu `menu`: a quiet combobox's search line, then the options
/// under their group headers, or the empty text.
fn draw_menu<A: 'static>(ui: &mut Ui<A>, menu: NodeId, s: &Sel) {
	if s.search && s.quiet {
		let find = add(ui, menu, Tag::Div, "sf-select-find");
		search_line(ui, find, s);
	}
	let rows = add(ui, menu, Tag::Div, "sf-select-rows");
	if s.opts.is_empty() {
		let e = add(ui, rows, Tag::Div, "sf-select-empty");
		let text = match (s.empty.is_empty(), s.search && !s.query.is_empty()) {
			(false, _) => s.empty.as_str(),
			(true, true) => "No matches",
			(true, false) => "No options",
		};
		ui.append_text(e, text);
		return;
	}
	let (cur, lit) = (s.current(), s.highlighted());
	let query = if s.search { s.query.as_str() } else { "" };
	let mut group: Option<&str> = None;
	for (i, o) in s.opts.iter().enumerate() {
		if let Some(g) = o.group.as_deref()
			&& group != Some(g)
		{
			let head = add(ui, rows, Tag::Div, "mi-sec sf-select-group");
			ui.set_attr(head, "role", "presentation");
			ui.append_text(head, g);
		}
		group = o.group.as_deref();
		let on = cur == Some(o.value.as_str());
		let row = add(ui, rows, Tag::Div, "mi sf-select-opt");
		ui.set_attr(row, "role", "option");
		ui.set_attr(row, "data-i", i.to_string());
		ui.set_attr(row, "aria-selected", if on { "true" } else { "false" });
		ui.toggle_class(row, "cur", on);
		ui.toggle_class(row, "sel", lit == Some(o.value.as_str()));
		ui.toggle_class(row, "dis", o.disabled);
		if o.disabled {
			ui.set_attr(row, "aria-disabled", "true");
		}
		if !s.quiet {
			let ck = add(ui, row, Tag::Span, "mi-ck");
			ui.set_attr(ck, "aria-hidden", "true");
			if on {
				chips::append_icon(ui, ck, Icon::Check);
			}
		}
		if let Some(icon) = o.icon {
			let ic = add(ui, row, Tag::Span, "sf-select-ic");
			chips::append_icon(ui, ic, icon);
		}
		let text = add(ui, row, Tag::Span, "sf-select-text");
		marked(ui, text, &o.label, query);
		if let Some(d) = &o.detail {
			let sub = add(ui, row, Tag::Span, "sub");
			ui.append_text(sub, d);
		}
	}
}

/// Appends `text` to `parent` with its hits of `query` in `mark.sf-mark`
/// ([`list::marks`]: the whole query, else its fuzzy runs).
fn marked<A: 'static>(ui: &mut Ui<A>, parent: NodeId, text: &str, query: &str) {
	let marks = if query.trim().is_empty() {
		Vec::new()
	} else {
		list::marks(text, query)
	};
	if marks.is_empty() {
		ui.append_text(parent, text);
		return;
	}
	// Byte offsets of the char indices (and the end).
	let bytes: Vec<usize> = text
		.char_indices()
		.map(|(b, _)| b)
		.chain(std::iter::once(text.len()))
		.collect();
	let last = bytes.len() - 1;
	let mut at = 0;
	for run in marks {
		let (from, to) = (bytes[run.start.min(last)], bytes[run.end.min(last)]);
		if from < at || from >= to {
			continue;
		}
		if from > at {
			ui.append_text(parent, &text[at..from]);
		}
		let mark = add(ui, parent, Tag::Mark, "sf-mark");
		ui.append_text(mark, &text[from..to]);
		at = to;
	}
	if at < text.len() {
		ui.append_text(parent, &text[at..]);
	}
}

/// A click in select `id` (its element and menu): the trigger opens or
/// closes the menu, an option is picked (see the module docs).
fn click<A: HasUi>(
	st: &mut State,
	ui: &mut Ui<A>,
	ev: &mut Event,
	id: &str,
	rc: &Rc<RefCell<State>>,
) {
	// The select's clicks are its own: never a card head's or a row's
	// around it.
	ev.stop();
	if !st.listens {
		return;
	}
	let Some(m) = st.nodes.get_mut(id) else {
		return;
	};
	let el = m.el;
	let Some(s) = sel_mut(m) else {
		return;
	};
	if s.disabled.is_some() {
		return;
	}
	let mut on_btn = false;
	let mut row = None;
	for n in ui.inclusive_ancestors(ev.target) {
		if n == el {
			break;
		}
		if Some(n) == s.btn {
			on_btn = true;
			break;
		}
		if ui.has_class(n, "sf-select-opt") {
			row = ui
				.attr(n, "data-i")
				.and_then(|v| v.text())
				.and_then(|v| v.parse::<usize>().ok());
			break;
		}
	}
	if on_btn {
		// A click in the search line keeps it open (the keys type there).
		if s.searching() {
			return;
		}
		let open = !s.is_open();
		s.opened = Some(open);
		draw(ui, el, s, id, rc);
		st.event(json!({ "ev": "toggle", "id": id, "open": open }));
		if open {
			st.refit.push(id.to_owned());
		}
		st.dirty = true;
		return;
	}
	let Some(opt) = row.and_then(|i| s.opts.get(i)).filter(|o| !o.disabled) else {
		return;
	};
	let value = opt.value.clone();
	let changed = s.current() != Some(value.as_str());
	if changed {
		s.picked = Some(value.clone());
	}
	s.opened = Some(false);
	draw(ui, el, s, id, rc);
	if changed {
		st.event(json!({ "ev": "change", "id": id, "value": value }));
	}
	st.event(json!({ "ev": "toggle", "id": id, "open": false }));
	st.dirty = true;
}

/// Input outside open select `id`'s menu and trigger: closes it as a click
/// on the trigger does.
fn dismissed<A: HasUi>(app: &mut A, rc: &Rc<RefCell<State>>, id: &str) {
	let Ok(mut st) = rc.try_borrow_mut() else {
		return;
	};
	let st = &mut *st;
	if !st.listens {
		return;
	}
	let Some(m) = st.nodes.get_mut(id) else {
		return;
	};
	let el = m.el;
	let Some(s) = sel_mut(m) else {
		return;
	};
	if !s.is_open() {
		return;
	}
	s.opened = Some(false);
	draw(app.ui(), el, s, id, rc);
	st.event(json!({ "ev": "toggle", "id": id, "open": false }));
	st.dirty = true;
}

/// The first descendant of `el` with `class`.
fn find<A: 'static>(ui: &Ui<A>, el: NodeId, class: &str) -> Option<NodeId> {
	let mut stack = vec![el];
	while let Some(n) = stack.pop() {
		if n != el && ui.has_class(n, class) {
			return Some(n);
		}
		stack.extend(ui.children(n).iter().rev().copied());
	}
	None
}

/// Appends a `tag` element with `classes` (space-separated) to `parent`.
fn add<A: 'static>(ui: &mut Ui<A>, parent: NodeId, tag: Tag, classes: &str) -> NodeId {
	let n = ui.create(tag);
	for class in classes.split_whitespace() {
		ui.add_class(n, class);
	}
	ui.append(parent, n);
	n
}
