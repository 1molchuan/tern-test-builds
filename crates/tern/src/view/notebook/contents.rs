//! The Contents sheet: `JupyterLab`'s table of contents. Every ATX heading
//! of the markdown cells (h1–h6), nested by level; a click selects the
//! heading's cell and scrolls to it. The section holding the active cell is
//! highlighted, sections with cells running or queued carry a live dot, and
//! a heading cell's caret collapses its section in the notebook (and here)
//! exactly as the cell's own caret does. Numbering (`1.2.`) is off until
//! the header's toggle turns it on.
//!
//! Keyboard: the tree is one Tab stop (the current heading); ↑↓ Home End
//! `PgUp` `PgDn` move between headings, ⏎ or Space goes to one (focus back to
//! the cells), ← collapses and → expands its section.
//!
//! ```text
//! .nb-pane.nb-toc
//!   .nb-pane-head     Contents  12                              [#]
//!   .nb-toc-list
//!     .nb-toc-row[.cur .live .collapsed] (--d: depth)  › 1.2  Title  ●
//!   .nb-pane-empty    No headings yet
//! ```

use stencil_i18n::tr;
use stencil_kit::{
	Selection, TreeDriver, TreeNav, TreeNavAction, TreeNavRow, TreeNodes, TreeSelectMode,
};
use stencil_notebook::CellKind;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, Key, NodeId, ScrollBlock, Ui, ui};

use super::{
	Focus, NotebookView,
	model::{Model, Run},
	ops, sheets,
};
use crate::view::Tern;

/// One heading of a markdown cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heading {
	/// Its level (1–6).
	pub level: u8,
	/// Its text, inline markup dropped.
	pub text:  String,
}

/// The ATX headings of markdown `source`, in order (fenced code skipped).
pub fn headings(source: &str) -> Vec<Heading> {
	let mut out = Vec::new();
	let mut fence: Option<&str> = None;
	for line in source.lines() {
		let trimmed = line.trim_start();
		if line.len() - trimmed.len() > 3 {
			continue;
		}
		for mark in ["```", "~~~"] {
			if trimmed.starts_with(mark) {
				fence = match fence {
					Some(open) if open == mark => None,
					Some(open) => Some(open),
					None => Some(mark),
				};
			}
		}
		if fence.is_some() || trimmed.starts_with("```") || trimmed.starts_with("~~~") {
			continue;
		}
		let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
		if !(1..=6).contains(&hashes) {
			continue;
		}
		let rest = &trimmed[hashes..];
		if !(rest.is_empty() || rest.starts_with([' ', '\t'])) {
			continue;
		}
		// A closing run of hashes goes (`## Title ##`).
		let rest = rest.trim();
		let rest = match rest.trim_end_matches('#') {
			r if r.is_empty() || r.ends_with([' ', '\t']) => r.trim_end(),
			_ => rest,
		};
		let text = plain(rest);
		if let Ok(level) = u8::try_from(hashes) {
			out.push(Heading { level, text });
		}
	}
	out
}

/// Heading markdown as plain text: emphasis and code marks dropped, links
/// as their text.
fn plain(text: &str) -> String {
	let mut out = String::with_capacity(text.len());
	let mut chars = text.chars().peekable();
	while let Some(c) = chars.next() {
		match c {
			'*' | '_' | '`' => {},
			'[' => {
				let mut label = String::new();
				for c in chars.by_ref() {
					if c == ']' {
						break;
					}
					label.push(c);
				}
				if chars.peek() == Some(&'(') {
					for c in chars.by_ref() {
						if c == ')' {
							break;
						}
					}
				}
				out.push_str(&plain(&label));
			},
			_ => out.push(c),
		}
	}
	out
}

/// A table of contents row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
	/// The cell's key.
	pub cell:      u32,
	/// The heading.
	pub heading:   Heading,
	/// Nesting depth (0: outermost), from the enclosing headings.
	pub depth:     usize,
	/// `1.2.1`: its number among its siblings, per level.
	pub number:    String,
	/// The first heading of its cell, which collapses the cell's section.
	pub caret:     bool,
	/// The section is collapsed in the notebook.
	pub collapsed: bool,
	/// Hidden under a collapsed heading.
	pub hidden:    bool,
	/// The section holds the active cell.
	pub current:   bool,
	/// A cell of its section runs or waits.
	pub live:      bool,
}

/// The entries of `cells` (key, markdown headings, collapsed, running) with
/// `active` the active cell's key: depth from a stack of open levels (a
/// skipped level doesn't indent twice), numbers like `JupyterLab`'s
/// (`1.`, `1.1.`), sections from each heading to the next of its level or
/// higher.
pub fn entries(cells: &[(u32, Vec<Heading>, bool, bool)], active: u32) -> Vec<Entry> {
	let mut out: Vec<Entry> = Vec::new();
	let mut stack: Vec<u8> = Vec::new();
	let mut counters = [0usize; 6];
	// Which entry each cell's section belongs to, for the highlights.
	let mut owner: Option<usize> = None;
	let mut hiding: Option<u8> = None;
	let mut live_cells: Vec<(usize, bool)> = Vec::new();
	for (key, heads, collapsed, live) in cells {
		for (i, h) in heads.iter().enumerate() {
			while stack.pop_if(|l| *l >= h.level).is_some() {}
			let depth = stack.len();
			stack.push(h.level);
			let at = usize::from(h.level.clamp(1, 6)) - 1;
			counters[at] += 1;
			for c in &mut counters[at + 1..] {
				*c = 0;
			}
			let number = counters[..=at]
				.iter()
				.skip_while(|&&n| n == 0)
				.map(ToString::to_string)
				.collect::<Vec<_>>()
				.join(".");
			if hiding.is_some_and(|l| h.level <= l) {
				hiding = None;
			}
			let caret = i == 0;
			out.push(Entry {
				cell: *key,
				heading: h.clone(),
				depth,
				number: format!("{number}."),
				caret,
				collapsed: caret && *collapsed,
				hidden: hiding.is_some(),
				current: false,
				live: false,
			});
			if caret && *collapsed && hiding.is_none() {
				hiding = Some(h.level);
			}
			owner = Some(out.len() - 1);
		}
		if let Some(o) = owner {
			if *key == active {
				out[o].current = true;
			}
			live_cells.push((o, *live));
		}
	}
	// A running cell marks its own section and every enclosing one.
	for (o, live) in live_cells {
		if !live {
			continue;
		}
		let mut level = 7;
		for e in out[..=o].iter_mut().rev() {
			if e.heading.level < level {
				e.live = true;
				level = e.heading.level;
			}
		}
	}
	out
}

/// The entries of `model`.
pub(super) fn model_entries(model: &Model) -> Vec<Entry> {
	let cells: Vec<(u32, Vec<Heading>, bool, bool)> = model
		.cells
		.iter()
		.map(|c| {
			let heads = if c.kind == CellKind::Markdown {
				headings(&c.source())
			} else {
				Vec::new()
			};
			(c.key, heads, c.heading_collapsed(), c.run != Run::Idle)
		})
		.collect();
	entries(&cells, model.selection.active)
}

/// Expands the collapsed headings hiding cell `key`.
pub fn unfold(model: &mut Model, key: u32) {
	loop {
		let folds = ops::folds(model);
		if !folds.hidden.contains(&key) {
			return;
		}
		let Some(index) = model.index(key) else {
			return;
		};
		let Some(owner) = model.cells[..index]
			.iter()
			.rev()
			.find(|c| folds.hides.contains_key(&c.key))
			.map(|c| c.key)
		else {
			return;
		};
		if let Some(cell) = model.get_mut(owner) {
			cell.set_heading_collapsed(false);
		}
		model.changed = true;
	}
}

/// The mounted pane.
pub struct Pane {
	/// `.nb-toc`.
	pub root: NodeId,
	/// The count.
	count:    NodeId,
	/// The numbering toggle.
	numbers:  NodeId,
	/// The rows.
	list:     NodeId,
	/// Numbering on.
	numbered: bool,
	/// What the rows show.
	shown:    Option<(Vec<Entry>, bool)>,
}

/// Mounts the pane into `parent`.
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, id: u64) -> Pane {
	let r = ui!(ui, parent =>
		<div class="nb-pane nb-toc" role="navigation" aria-label={tr!("blocks.notebook.table_of_contents")}>
			<div class="nb-pane-head">
				<span ref=count class="nb-pane-n"/>
				<span class="nb-sp"/>
				<button ref=numbers class="icon-btn nb-hb nb-tg" aria-pressed="false" title={tr!("blocks.notebook.number_headings")}
					aria-label={tr!("blocks.notebook.number_headings")}
					on:click={move |app: &mut Tern, _| toggle_numbers(app, id)}><i:hash/></button>
			</div>
			<div ref=list class="nb-toc-list" role="tree" aria-label={tr!("blocks.notebook.headings")}
				on:keydown={move |app: &mut Tern, ev| list_key(app, id, ev)}/>
			<div ref=empty/>
		</div>
	);
	stencil_kit::Empty::default()
		.icon(Icon::List)
		.title(tr!("blocks.notebook.no_headings_yet"))
		.body(tr!("blocks.notebook.markdown_headings_title_list_here_nested_by_level"))
		.skin(stencil_kit::EmptySkin {
			root: "nb-pane-empty",
			icon: "nb-pane-ring",
			title: "nb-pane-empty-t",
			body: "nb-pane-empty-s",
			..Default::default()
		})
		.mount_into(ui, r.empty);
	ui.set_state(r.list, TreeNav::default());
	ui.set_state(r.list, Selection::<NodeId>::new());
	Pane {
		root:     r.root,
		count:    r.count,
		numbers:  r.numbers,
		list:     r.list,
		numbered: false,
		shown:    None,
	}
}

/// Brings the pane up to date with block `id`'s cells.
pub fn sync(ui: &mut Ui<Tern>, pane: &mut Pane, view: &NotebookView) {
	let id = view.id;
	let entries = view.model.as_ref().map_or_default(model_entries);
	let shown = (entries, pane.numbered);
	if pane.shown.as_ref() == Some(&shown) {
		return;
	}
	let (entries, numbered) = &shown;
	// The heading focus was on, found again among the new rows.
	let was = ui
		.focused()
		.and_then(|f| ui.closest(f, ".nb-toc-row"))
		.and_then(|r| {
			ui.attr(r, "data-i")
				.and_then(|v| v.text().map(String::from))
		});
	let mut refocus = None;
	ui.clear_children(pane.list);
	let n = entries.len();
	ui.set_text(pane.count, &match n {
		0 => String::new(),
		n => tr!("blocks.notebook.heading_count", count = n),
	});
	ui.toggle_class(pane.root, "none", entries.is_empty());
	ui.toggle_class(pane.numbers, "on", *numbered);
	ui.set_attr(pane.numbers, "aria-pressed", if *numbered { "true" } else { "false" });
	let mut current = None;
	for (i, e) in entries.iter().enumerate() {
		if e.hidden {
			continue;
		}
		let cell = e.cell;
		let r = ui!(ui, pane.list =>
			<div class="nb-toc-row" role="treeitem" tabindex="-1"
				on:click={move |app: &mut Tern, _| go(app, id, cell)}>
				<button ref=caret class="nb-toc-caret" tabindex="-1" aria-label={tr!("blocks.notebook.collapse_section")} title={tr!("blocks.notebook.collapse_section")}
					on:click={move |app: &mut Tern, ev| {
						ev.stop();
						ops::toggle_heading(app, id, cell);
					}}><i:chev/></button>
				<span ref=num class="nb-toc-num"/>
				<span ref=text class="nb-toc-t"/>
				<span class="nb-toc-live" role="img" aria-label={tr!("blocks.notebook.running")}/>
			</div>
		);
		ui.style(r.root).var("--d", e.depth);
		ui.set_attr(r.root, "data-level", e.heading.level.to_string());
		ui.set_attr(r.root, "aria-level", (e.depth + 1).to_string());
		ui.set_attr(r.root, "data-i", i.to_string());
		ui.set_attr(r.root, "data-cell", cell.to_string());
		if was.as_deref() == Some(i.to_string().as_str()) {
			refocus = Some(r.root);
		}
		ui.set_text(r.text, &e.heading.text);
		ui.set_attr(r.root, "title", e.heading.text.clone());
		if *numbered {
			ui.set_text(r.num, &e.number);
		}
		ui.toggle_class(r.root, "cur", e.current);
		ui.toggle_class(r.root, "live", e.live);
		ui.toggle_class(r.root, "collapsed", e.collapsed);
		ui.toggle_class(r.root, "caret", e.caret);
		if e.caret {
			ui.set_attr(r.root, "aria-expanded", if e.collapsed { "false" } else { "true" });
			let title = if e.collapsed {
				tr!("blocks.notebook.expand_section")
			} else {
				tr!("blocks.notebook.collapse_section")
			};
			ui.set_attr(r.caret, "title", title.clone());
			ui.set_attr(r.caret, "aria-label", title);
		}
		if e.current {
			current = Some(r.root);
		}
	}
	sheets::rove_to(ui, pane.list, "nb-toc-row", refocus.or(current));
	if let Some(row) = refocus {
		sheets::focus_row(ui, pane.list, "nb-toc-row", row);
	} else if let Some(row) = current {
		ui.scroll_into_view(row, ScrollBlock::Nearest);
	}
	pane.shown = Some(shown);
}

/// Keys on a heading of block `id`'s tree: ↑↓ Home End `PgUp` `PgDn` move,
/// ⏎/Space go to it, ←/→ collapse/expand its section.
fn list_key(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some(list) = app
		.stage
		.notebook(id)
		.and_then(|v| v.sheets.contents_list())
	else {
		return;
	};
	let m = ev.mods;
	if m.primary || m.secondary || m.alt {
		return;
	}
	let Some(row) = app.ui.closest(ev.target, ".nb-toc-row") else {
		return;
	};
	let Some(cell) = app
		.ui
		.attr(row, "data-cell")
		.and_then(|v| v.text()?.parse::<u32>().ok())
	else {
		return;
	};
	let Some(key) = ev.key else { return };
	let nodes: Vec<_> = app
		.ui
		.children(list)
		.iter()
		.copied()
		.filter(|&n| app.ui.has_class(n, "nb-toc-row"))
		.collect();
	let labels: Vec<String> = nodes
		.iter()
		.map(|&n| {
			app.ui
				.attr(n, "title")
				.and_then(|v| v.text())
				.map_or_default(|v| v.into_owned())
		})
		.collect();
	let rows: Vec<_> = nodes
		.iter()
		.enumerate()
		.map(|(i, &n)| TreeNavRow {
			depth:        app
				.ui
				.attr(n, "data-level")
				.and_then(|v| v.text()?.parse().ok())
				.unwrap_or(1),
			has_children: app.ui.has_class(n, "caret"),
			open:         !app.ui.has_class(n, "collapsed"),
			label:        &labels[i],
		})
		.collect();
	let at = nodes.iter().position(|&n| n == row);
	let Some(scroller) = app.ui.closest(list, ".nb-sheet-body") else {
		return;
	};
	let driver = TreeDriver {
		root: list,
		scroller,
		stride: app.ui.zoom_of(list).window(27.0),
		nodes: TreeNodes::Roving(&nodes),
		keys: &nodes,
		rows: &rows,
		mode: TreeSelectMode::Cursor,
	};
	let page = driver.page(&app.ui);
	let Some(nav) = app.ui.state_mut::<TreeNav>(list) else {
		return;
	};
	let action = nav.key(if key == Key::Space { Key::Enter } else { key }, &rows, at, page, ev.time);
	let Some(mut selection) = app.ui.take_state::<Selection<NodeId>>(list) else {
		return;
	};
	selection.retain(|key| nodes.contains(key));
	selection.set_cursor(row);
	let action = driver.apply(&mut app.ui, &mut selection, action);
	app.ui.set_state(list, selection);
	if action == TreeNavAction::Ignored {
		return;
	}
	ev.prevent();
	ev.stop();
	match action {
		TreeNavAction::Fold(_) => ops::toggle_heading(app, id, cell),
		TreeNavAction::Activate => go(app, id, cell),
		TreeNavAction::Move(_) | TreeNavAction::Handled | TreeNavAction::Ignored => {},
	}
}

/// Turns the numbering on or off.
fn toggle_numbers(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.notebook_mut(id) {
		view.sheets.toggle_numbers();
	}
	app.render();
}

/// A click on a heading: its cell becomes the selection (its collapsed
/// parents expand) and scrolls to the top of the notebook.
pub(super) fn go(app: &mut Tern, id: u64, cell: u32) {
	let Some(view) = app.stage.notebook_mut(id) else {
		return;
	};
	let Some(model) = &mut view.model else {
		return;
	};
	unfold(model, cell);
	if let Some(index) = model.index(cell) {
		model.select(index);
	}
	view.refocus = Some(Focus::List);
	let root = view.views.get(cell).map(|cv| cv.root);
	app.render();
	if let Some(root) = root {
		app.ui.scroll_into_view(root, ScrollBlock::Start);
	}
}

impl Pane {
	/// Turns the numbering on or off.
	pub const fn toggle_numbers(&mut self) {
		self.numbered = !self.numbered;
	}

	/// The heading rows' parent.
	pub const fn list(&self) -> NodeId {
		self.list
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn h(level: u8, text: &str) -> Heading {
		Heading { level, text: text.to_owned() }
	}

	#[test]
	fn headings_come_from_atx_lines_outside_fences() {
		let src = "# Title\nText\n```\n# not a heading\n```\n## Part *one* ##\n#hashtag\n### [Link](http://x) `code`";
		assert_eq!(headings(src), [h(1, "Title"), h(2, "Part one"), h(3, "Link code")]);
		assert!(headings("    # indented code").is_empty());
	}

	#[test]
	fn entries_nest_number_and_mark_sections() {
		let cells = vec![
			(1, vec![h(1, "Intro")], false, false),
			(2, vec![], false, false),
			(3, vec![h(3, "Deep"), h(2, "Data")], false, false),
			(4, vec![], false, true),
			(5, vec![h(1, "End")], false, false),
		];
		let e = entries(&cells, 4);
		let shape: Vec<(&str, usize, &str, bool, bool)> = e
			.iter()
			.map(|e| (e.heading.text.as_str(), e.depth, e.number.as_str(), e.current, e.live))
			.collect();
		assert_eq!(shape, [
			("Intro", 0, "1.", false, true),
			// A skipped level indents once, numbered like JupyterLab.
			("Deep", 1, "1.0.1.", false, false),
			("Data", 1, "1.1.", true, true),
			("End", 0, "2.", false, false),
		]);
		assert!(e[1].caret && !e[2].caret, "only a cell's first heading collapses its section");
	}

	#[test]
	fn collapsed_sections_hide_their_subheadings() {
		let cells = vec![
			(1, vec![h(1, "A")], true, false),
			(2, vec![h(2, "A.1")], false, false),
			(3, vec![h(1, "B")], false, false),
		];
		let hidden: Vec<bool> = entries(&cells, 1).iter().map(|e| e.hidden).collect();
		assert_eq!(hidden, [false, true, false]);
	}
}
