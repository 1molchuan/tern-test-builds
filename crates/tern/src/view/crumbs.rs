//! A file block's breadcrumbs: where they start ([`Crumbs::trail`]) and the
//! picker a crumb opens, as VS Code's breadcrumb picker.
//!
//! The crumbs (`stencil_editor::Status::crumbs`, drawn in the file
//! toolbar) name the folders holding the file: below its git checkout's
//! root (the root itself not shown, the same rule Copy Relative Path uses)
//! when it is on this machine inside one, else from `~` (this machine's
//! home) or the filesystem root. A remote file's path keeps its spelling, so
//! `~/src/x.rs` starts at `~`.
//!
//! A click on a crumb ([`stencil_editor::EditorHost::crumb`]) opens a glass
//! card under it listing the folder holding what the crumb names, that
//! entry selected: the folder's siblings for a folder crumb, the file's for
//! the name crumb. Folders expand inline, listed when first opened (a remote
//! host's listings arrive through [`poll`]); a file opens in the block (⌥:
//! beside it). Dotfiles show when the Files pane shows them (⇧⌘.), and
//! always on the crumb's own path. The crumb wears `.open` while its card
//! shows; a second click on it closes the card. A right-click opens a menu
//! instead: a folder crumb's for that folder, the name's for the file
//! ([`super::file::menu`]).
//!
//! The filter at the top keeps focus; typing narrows the rows listed so far
//! by fuzzy match on their names (hits tinted), a match keeping its folders
//! in view.
//!
//! | keys | action |
//! |---|---|
//! | ↑ ↓, ⌃P ⌃N | move (wrapping) |
//! | ⇞ ⇟ | move a page |
//! | → | expand a folder; on an open one, go to its first child (empty filter) |
//! | ← | collapse an open folder, else go to the parent (empty filter) |
//! | ↵ | open the file, or expand / collapse the folder |
//! | ⌥↵ | open the file beside the block |
//! | Esc | clear the filter, else close |
//!
//! Hover selects, a click opens a file or toggles a folder (⌥-click opens
//! beside), the wheel scrolls, input outside it and its crumb closes it
//! ([`dismissible`]). The card also closes when its block goes or shows
//! another file, and when the window loses focus.

use std::{
	collections::HashMap,
	path::{Component, Path, PathBuf},
};

use stencil_editor::Crumb;
use stencil_icons::Entry as IconEntry;
use stencil_kit::fuzzy::fuzzy;
use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, EventKind, InlineStyle, Key, Modifiers, NodeId, ScrollBlock, Ui, css::Property as P, ui,
};

use super::{Tern, palette::mark_hits};
use crate::{
	browse::{self, Entry, Listing, Source},
	session::{
		Pane,
		file::{FileRef, Open as OpenFile, Where},
		hosts::on_this_machine,
	},
};

#[cfg(not(target_arch = "wasm32"))]
pub mod world;

/// Most rows mounted at once; the rest are a filter away.
const LIMIT: usize = 500;

/// Between the crumb and the card (the sheet's px).
const GAP: f32 = 4.0;

/// The card keeps this far from the window's edges (px).
const EDGE: f32 = 8.0;

/// The card's tallest (the sheet's px).
const MAX_HEIGHT: f32 = 360.0;

/// From the card's left edge to a top-level row's twisty (the sheet's px):
/// the list's padding and the row's (`styles/crumbs.css`).
const INSET: f32 = 8.0;

/// Indent per level (the sheet's px).
const INDENT: f32 = 14.0;

/// Checkout roots remembered before the cache starts over.
const ROOTS: usize = 256;

/// One folder crumb of a file's location: what it says and the folder it
/// names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
	/// The crumb's text (`src`, `~`, `/`).
	pub label: String,
	/// The folder, absolute (a remote `~` as spelled).
	pub path:  PathBuf,
}

/// The mounted picker, the open one and the checkout roots looked up.
#[derive(Default)]
pub struct Crumbs {
	/// `.tn-crumbs`, the glass card; `[hidden]` while closed.
	root:  NodeId,
	/// The filter field.
	input: NodeId,
	/// The scrolling tree.
	list:  NodeId,
	/// The open picker (`None`: closed).
	open:  Option<Open>,
	/// Each directory's checkout root (`None`: in none), as
	/// [`crate::gitinfo::root_of`] found it.
	roots: HashMap<PathBuf, Option<PathBuf>>,
}

/// An open picker.
struct Open {
	/// The file block whose crumb opened it.
	block:   u64,
	/// The file it showed then.
	file:    FileRef,
	/// Which crumb.
	at:      Crumb,
	/// The crumb's button (marked `.open`).
	crumb:   NodeId,
	/// Where the folders are listed.
	source:  Source,
	/// The listed folder.
	dir:     PathBuf,
	/// What the crumb names: kept when hidden, selected when listed.
	target:  PathBuf,
	/// Whether dotfiles show.
	hidden:  bool,
	/// Every listed entry; folders hold their children's indices.
	nodes:   Vec<Node>,
	/// The listed folder's children.
	top:     Kids,
	/// Listings under way.
	pending: Vec<Pending>,
	/// The rows shown that can be selected: (node, row).
	rows:    Vec<(usize, NodeId)>,
	/// The selected row.
	sel:     Option<usize>,
	/// Select the target's row once its listing lands.
	reveal:  bool,
	/// Opens above the crumb.
	up:      bool,
	/// The card's widest so far (window px): it never narrows while open.
	width:   f32,
}

/// A listed file or folder.
struct Node {
	/// Its name.
	name:   String,
	/// Its path.
	path:   PathBuf,
	/// A folder.
	dir:    bool,
	/// Its level below the listed folder (0: in it).
	depth:  usize,
	/// The folder holding it (`None`: the listed folder).
	parent: Option<usize>,
	/// An expanded folder.
	open:   bool,
	/// A folder's children.
	kids:   Kids,
}

/// A folder's children.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Kids {
	/// Not asked for yet.
	Unlisted,
	/// Being listed.
	Loading,
	/// These nodes.
	Listed(Vec<usize>),
	/// The listing failed.
	Failed(String),
}

/// A listing under way.
struct Pending {
	/// The folder it lists (`None`: the listed folder).
	slot:    Option<usize>,
	/// The listing.
	listing: Listing,
	/// What arrived so far.
	got:     Vec<Entry>,
}

/// A shown line of the tree.
enum Line {
	/// A node's row; `hits` are its name's matched chars, `matched` whether
	/// the filter matched it (not just a folder kept for a match inside).
	Row { node: usize, hits: Vec<usize>, matched: bool, expanded: bool },
	/// A dim line at `depth`: loading, empty, an error, no matches.
	Note { depth: usize, text: String },
}

/// What a key does while the picker is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
	/// Move the selection this many rows (wrapping).
	Move(isize),
	/// Move a page down (`true`) or up, stopping at the ends.
	Page(bool),
	/// Expand a folder, or go into an open one.
	Right,
	/// Collapse an open folder, or go to the parent.
	Left,
	/// Open the file (beside the block with `true`) or toggle the folder.
	Enter(bool),
	/// Clear the filter, else close.
	Escape,
}

/// Where focus goes as the picker closes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refocus {
	/// The block's view (Esc).
	Block,
	/// Wherever the user turned (a press, a file opening): the filter just
	/// gives it up.
	Leave,
	/// The focused pane, when the filter had it (the block went).
	Pane,
}

impl Crumbs {
	/// The folder crumbs of `file`'s location, outermost first.
	pub fn trail(&mut self, file: &FileRef) -> Vec<Step> {
		if file.is_note() || file.path.is_empty() {
			return Vec::new();
		}
		let local = on_this_machine(file.host);
		let checkout = local
			.then(|| file.path.parent())
			.flatten()
			.filter(|dir| !dir.is_empty())
			.and_then(|dir| self.root_of(dir));
		let home = local.then(crate::session::home_dir);
		steps(&file.path, checkout.as_deref(), home.as_deref())
	}

	/// The root of the checkout holding `dir`, remembered.
	fn root_of(&mut self, dir: &Path) -> Option<PathBuf> {
		if let Some(root) = self.roots.get(dir) {
			return root.clone();
		}
		if self.roots.len() >= ROOTS {
			self.roots.clear();
		}
		let root = crate::gitinfo::root_of(dir);
		self.roots.insert(dir.to_path_buf(), root.clone());
		root
	}
}

/// The folder crumbs of `file`: the folders below `checkout` when it holds
/// the file (none at its root), else from `home` (`~`) when under it, else
/// from the filesystem root (`/`, a Windows drive as one crumb) or, for a
/// relative spelling such as a remote `~/src`, its first part.
fn steps(file: &Path, checkout: Option<&Path>, home: Option<&Path>) -> Vec<Step> {
	let Some(dir) = file.parent().filter(|d| !d.is_empty()) else {
		return Vec::new();
	};
	if let Some(root) = checkout
		&& let Ok(rest) = dir.strip_prefix(root)
	{
		return below(root, rest, Vec::new());
	}
	if let Some(home) = home.filter(|h| h.parent().is_some())
		&& let Ok(rest) = dir.strip_prefix(home)
	{
		let first = Step { label: String::from("~"), path: home.to_path_buf() };
		return below(home, rest, vec![first]);
	}
	let mut out = Vec::new();
	let mut path = PathBuf::new();
	let mut parts = dir.components().peekable();
	while let Some(part) = parts.next() {
		path.push(part);
		let label = match part {
			Component::Prefix(prefix) => {
				if parts.peek() == Some(&Component::RootDir) {
					path.push(Component::RootDir);
					parts.next();
				}
				prefix.as_os_str().to_string_lossy().into_owned()
			},
			Component::RootDir => String::from("/"),
			other => other.as_os_str().to_string_lossy().into_owned(),
		};
		out.push(Step { label, path: path.clone() });
	}
	out
}

/// `out` and a step for each folder of `rest` below `base`.
fn below(base: &Path, rest: &Path, mut out: Vec<Step>) -> Vec<Step> {
	let mut path = base.to_path_buf();
	for part in rest.components() {
		path.push(part);
		out.push(Step {
			label: part.as_os_str().to_string_lossy().into_owned(),
			path:  path.clone(),
		});
	}
	out
}

/// Mounts the hidden picker into `<body>`.
pub fn mount(app: &mut Tern) {
	let ui = &mut app.ui;
	let body = ui.body();
	let r = ui!(ui, body =>
		<div class="tn-crumbs" role="dialog" aria-label="Browse folder" hidden
			on:pointerdown={keep_focus}>
			<div class="tn-crumbs-q">
				<i:search/>
				<input ref=input autocomplete="off" spellcheck="false" placeholder="Filter"
					aria-label="Filter files"
					on:input={|app: &mut Tern, _| filtered(app)}
					on:keydown={keydown}/>
			</div>
			<div ref=list class="tn-crumbs-list" role="tree" aria-label="Files"></div>
		</div>
	);
	app.crumbs.root = r.root;
	app.crumbs.input = r.input;
	app.crumbs.list = r.list;
}

/// Whether the picker shows.
pub const fn is_open(app: &Tern) -> bool {
	app.crumbs.open.is_some()
}

/// Opens the picker on crumb `at` of file block `block` (`crumb`, its
/// button), replacing an open one; a second click on the open crumb
/// closes it.
pub fn open(app: &mut Tern, block: u64, at: Crumb, crumb: NodeId) {
	let Some(file) = app
		.session
		.pane(block)
		.and_then(Pane::file)
		.map(|b| b.file.clone())
	else {
		return;
	};
	if file.is_note() {
		return;
	}
	if app
		.crumbs
		.open
		.as_ref()
		.is_some_and(|o| o.block == block && o.at == at)
	{
		close(app, Refocus::Block);
		return;
	}
	close(app, Refocus::Leave);
	let target = match at {
		Crumb::Folder(i) => match app.crumbs.trail(&file).into_iter().nth(i) {
			Some(step) => step.path,
			None => return,
		},
		Crumb::File => file.path.clone(),
	};
	let dir = target
		.parent()
		.filter(|p| !p.is_empty())
		.map_or_else(|| target.clone(), Path::to_path_buf);
	let source = app.session.source_of(block);
	let hidden = app.session.settings.file_tree.hidden;
	let listing = source.children(&dir, false, true);
	app.crumbs.open = Some(Open {
		block,
		file,
		at,
		crumb,
		source,
		dir,
		target,
		hidden,
		nodes: Vec::new(),
		top: Kids::Loading,
		pending: vec![Pending { slot: None, listing, got: Vec::new() }],
		rows: Vec::new(),
		sel: None,
		reveal: true,
		up: false,
		width: 0.0,
	});
	mark(&mut app.ui, crumb, true);
	let (root, input) = (app.crumbs.root, app.crumbs.input);
	app.ui.set_input_value(input, "");
	app.ui.set_style(root, "");
	app.ui.remove_attr(root, "hidden");
	dismissible(app, crumb);
	drain(app);
	render(app, None);
	place(app, true);
	app.ui.focus(input);
}

/// Light-dismisses the open picker, toggled by `crumb` (its crumb's
/// button): input outside both closes it.
fn dismissible(app: &mut Tern, crumb: NodeId) {
	let root = app.crumbs.root;
	app.ui
		.light_dismiss(root, Some(crumb), |app: &mut Tern| close(app, Refocus::Leave));
}

/// Takes what the listings under way delivered; re-renders when any landed.
pub fn poll(app: &mut Tern) {
	if app
		.crumbs
		.open
		.as_ref()
		.is_none_or(|o| o.pending.is_empty())
	{
		return;
	}
	if drain(app) {
		let keep = selected(app);
		render(app, keep);
		place(app, false);
	}
}

/// Closes the picker when its block is gone or shows another file, or the
/// window lost focus; finds the crumb again when the toolbar re-rendered
/// it.
pub fn sync(app: &mut Tern) {
	let Some(o) = &app.crumbs.open else {
		return;
	};
	let (block, at, crumb) = (o.block, o.at, o.crumb);
	let same = app
		.session
		.pane(block)
		.and_then(Pane::file)
		.is_some_and(|b| b.file == o.file);
	if !same {
		close(app, Refocus::Pane);
		return;
	}
	if !app.session.window_focused {
		close(app, Refocus::Leave);
		return;
	}
	if !app.ui.contains(crumb)
		&& let Some(now) = app.stage.file(block).and_then(|v| v.crumb(at))
	{
		mark(&mut app.ui, now, true);
		if let Some(o) = &mut app.crumbs.open {
			o.crumb = now;
		}
		dismissible(app, now);
	}
}

/// The picker's state for `state.crumbs`: whether it is open, the listed
/// folder, the filter, the selected row's path and the rows (indented two
/// spaces a level, folders ending in `/`, open ones in `/ ▾`).
pub fn state(app: &Tern) -> serde_json::Value {
	let Some(o) = &app.crumbs.open else {
		return serde_json::json!({ "open": false });
	};
	let rows: Vec<String> = o
		.rows
		.iter()
		.map(|&(n, _)| {
			let node = &o.nodes[n];
			let pad = "  ".repeat(node.depth);
			match (node.dir, node.open) {
				(true, true) => format!("{pad}{}/ ▾", node.name),
				(true, false) => format!("{pad}{}/", node.name),
				(false, _) => format!("{pad}{}", node.name),
			}
		})
		.collect();
	let sel = o
		.sel
		.and_then(|s| o.rows.get(s))
		.map(|&(n, _)| o.nodes[n].path.to_string_lossy().into_owned());
	serde_json::json!({
		"open": true,
		"block": o.block,
		"crumb": match o.at {
			Crumb::Folder(i) => serde_json::json!(i),
			Crumb::File => serde_json::json!("file"),
		},
		"dir": o.dir.to_string_lossy(),
		"filter": app.ui.input_value(app.crumbs.input),
		"selected": sel,
		"rows": rows,
		"loading": !o.pending.is_empty(),
	})
}

/// Marks crumb `node` open or not (when it is still there).
fn mark(ui: &mut Ui<Tern>, node: NodeId, open: bool) {
	if !ui.contains(node) {
		return;
	}
	ui.toggle_class(node, "open", open);
	ui.set_attr(node, "aria-expanded", if open { "true" } else { "false" });
}

/// Hides the picker and drops its listings; focus goes per `refocus`.
fn close(app: &mut Tern, refocus: Refocus) {
	let Some(o) = app.crumbs.open.take() else {
		return;
	};
	let (root, input, list) = (app.crumbs.root, app.crumbs.input, app.crumbs.list);
	mark(&mut app.ui, o.crumb, false);
	if let Some(now) = app.stage.file(o.block).and_then(|v| v.crumb(o.at))
		&& now != o.crumb
	{
		mark(&mut app.ui, now, false);
	}
	app.ui.set_attr(root, "hidden", true);
	app.ui.clear_children(list);
	let had = app.ui.focused() == Some(input);
	match refocus {
		Refocus::Block => {
			let Tern { ui, stage, .. } = app;
			if let Some(view) = stage.file_mut(o.block) {
				view.focus(ui);
			}
		},
		Refocus::Leave if had => app.ui.blur(),
		Refocus::Pane if had => {
			app.ui.blur();
			super::stage::focus_grid(app);
		},
		Refocus::Leave | Refocus::Pane => {},
	}
}

/// Takes what the listings delivered, landing those that finished;
/// whether any did.
fn drain(app: &mut Tern) -> bool {
	let Some(o) = &mut app.crumbs.open else {
		return false;
	};
	let mut landed = false;
	let mut i = 0;
	while i < o.pending.len() {
		let p = &mut o.pending[i];
		let (entries, done) = p.listing.drain();
		p.got.extend(entries);
		let error = p.listing.error();
		if !done && error.is_none() {
			i += 1;
			continue;
		}
		let p = o.pending.swap_remove(i);
		land(o, p.slot, p.got, error);
		landed = true;
	}
	landed
}

/// Folder `slot`'s listing (`None`: the listed folder's) arrived:
/// `entries`, or `error`.
fn land(o: &mut Open, slot: Option<usize>, mut entries: Vec<Entry>, error: Option<String>) {
	let kids = if let Some(error) = error {
		Kids::Failed(error)
	} else {
		browse::sort_entries(&mut entries);
		let (base, depth) = match slot {
			Some(n) => (o.nodes[n].path.clone(), o.nodes[n].depth + 1),
			None => (o.dir.clone(), 0),
		};
		let mut ids = Vec::with_capacity(entries.len());
		for e in entries {
			let path = base.join(&e.rel);
			let name = e.name().to_owned();
			if !o.hidden && name.starts_with('.') && !o.target.starts_with(&path) {
				continue;
			}
			ids.push(o.nodes.len());
			o.nodes.push(Node {
				name,
				path,
				dir: e.dir,
				depth,
				parent: slot,
				open: false,
				kids: Kids::Unlisted,
			});
		}
		Kids::Listed(ids)
	};
	match slot {
		Some(n) => o.nodes[n].kids = kids,
		None => o.top = kids,
	}
}

/// The selected row's node.
fn selected(app: &Tern) -> Option<usize> {
	let o = app.crumbs.open.as_ref()?;
	o.rows.get(o.sel?).map(|&(n, _)| n)
}

/// The filter changed: the rows narrow, the selection goes to the first
/// match.
fn filtered(app: &mut Tern) {
	render(app, None);
}

/// The shown lines for `filter`: the tree as expanded, or with a filter
/// the loaded rows matching it and the folders holding them.
fn lines(o: &Open, filter: &str) -> Vec<Line> {
	let mut out = Vec::new();
	if filter.is_empty() {
		walk(o, &o.top, 0, &mut out);
		return out;
	}
	let mut hits: Vec<Option<Vec<usize>>> = o
		.nodes
		.iter()
		.map(|n| fuzzy(filter, &n.name).map(|m| m.hits))
		.collect();
	// A folder shows when anything inside it matched (children come after
	// their parents, so one pass from the end settles every level).
	let mut keep: Vec<bool> = hits.iter().map(Option::is_some).collect();
	for n in (0..o.nodes.len()).rev() {
		if keep[n]
			&& let Some(p) = o.nodes[n].parent
		{
			keep[p] = true;
		}
	}
	matching(o, &o.top, &keep, &mut hits, &mut out);
	if out.is_empty() {
		out.push(Line::Note { depth: 0, text: String::from("No matches") });
	}
	out
}

/// The unfiltered lines of `kids` at `depth`, open folders' children after
/// them.
fn walk(o: &Open, kids: &Kids, depth: usize, out: &mut Vec<Line>) {
	let ids = match kids {
		Kids::Unlisted | Kids::Loading => {
			out.push(Line::Note { depth, text: String::from("Loading…") });
			return;
		},
		Kids::Failed(error) => {
			out.push(Line::Note { depth, text: error.clone() });
			return;
		},
		Kids::Listed(ids) if ids.is_empty() => {
			out.push(Line::Note { depth, text: String::from("Empty") });
			return;
		},
		Kids::Listed(ids) => ids,
	};
	for &n in ids {
		let node = &o.nodes[n];
		let expanded = node.dir && node.open;
		out.push(Line::Row { node: n, hits: Vec::new(), matched: true, expanded });
		if expanded {
			walk(o, &node.kids, depth + 1, out);
		}
	}
}

/// The filtered lines of `kids`: those kept, a kept folder's listed
/// children after it.
fn matching(
	o: &Open,
	kids: &Kids,
	keep: &[bool],
	hits: &mut [Option<Vec<usize>>],
	out: &mut Vec<Line>,
) {
	let Kids::Listed(ids) = kids else {
		return;
	};
	for &n in ids.iter().filter(|&&n| keep[n]) {
		let node = &o.nodes[n];
		let inside = matches!(&node.kids, Kids::Listed(k) if k.iter().any(|&k| keep[k]));
		let found = hits[n].take();
		out.push(Line::Row {
			node:     n,
			matched:  found.is_some(),
			hits:     found.unwrap_or_default(),
			expanded: node.dir && (node.open || inside),
		});
		if inside {
			matching(o, &node.kids, keep, hits, out);
		}
	}
}

/// Rebuilds the rows. The selection stays on node `keep` when it shows,
/// else goes to the target's row (once, as it is first listed), the first
/// match of a filter, or the first row.
fn render(app: &mut Tern, keep: Option<usize>) {
	let _span = tracing::trace_span!("crumbs_render").entered();
	let filter = app.ui.input_value(app.crumbs.input).to_owned();
	let list = app.crumbs.list;
	let Some(o) = &mut app.crumbs.open else {
		return;
	};
	let shown = lines(o, &filter);
	let ui = &mut app.ui;
	ui.clear_children(list);
	let mut rows = Vec::new();
	let mut first_match = None;
	for line in shown.iter().take(LIMIT) {
		match line {
			Line::Row { node, hits, matched, expanded } => {
				if *matched && first_match.is_none() {
					first_match = Some(rows.len());
				}
				let row = mount_row(ui, list, &o.nodes[*node], hits, *expanded);
				rows.push((*node, row));
			},
			Line::Note { depth, text } => {
				let note = ui!(ui, list => <div class="tn-crumbs-note">{text.clone()}</div>).root;
				ui.set_style(note, indent(*depth));
			},
		}
	}
	if shown.len() > LIMIT {
		let more = format!("{} more · type to narrow", shown.len() - LIMIT);
		let note = ui!(ui, list => <div class="tn-crumbs-note">{more}</div>).root;
		ui.set_style(note, indent(0));
	}
	let target = o
		.reveal
		.then(|| rows.iter().position(|&(n, _)| o.nodes[n].path == o.target))
		.flatten();
	if target.is_some() || !o.pending.iter().any(|p| p.slot.is_none()) {
		o.reveal = false;
	}
	let sel = keep
		.and_then(|k| rows.iter().position(|&(n, _)| n == k))
		.or(target)
		.or(if filter.is_empty() { None } else { first_match })
		.or_else(|| (!rows.is_empty()).then_some(0));
	o.rows = rows;
	o.sel = None;
	if let Some(sel) = sel {
		select(app, sel, true);
	}
}

/// The inline indent of a line at `depth`.
fn indent(depth: usize) -> InlineStyle {
	#[expect(clippy::cast_precision_loss, reason = "tree depths are small")]
	let pad = INSET + depth as f32 * INDENT;
	InlineStyle::new().with(P::PaddingLeft, pad)
}

/// One `.tn-crumbs-row`: the twisty (folders), the entry's icon and its
/// name with the filter's hits tinted.
fn mount_row(
	ui: &mut Ui<Tern>,
	list: NodeId,
	node: &Node,
	hits: &[usize],
	expanded: bool,
) -> NodeId {
	let r = ui!(ui, list =>
		<div class="tn-crumbs-row" role="treeitem" aria-selected="false">
			<span ref=tw class="tw"/>
			<span ref=ic class="ic"/>
			<span ref=nm class="nm"/>
		</div>
	);
	let root = r.root;
	ui.set_style(root, indent(node.depth));
	ui.set_attr(root, "aria-level", (node.depth + 1).to_string());
	ui.set_attr(root, "title", node.path.to_string_lossy().into_owned());
	let entry = if node.dir {
		ui!(ui, r.tw => <i:chev-r/>);
		ui.toggle_class(root, "dir", true);
		ui.toggle_class(root, "open", expanded);
		ui.set_attr(root, "aria-expanded", if expanded { "true" } else { "false" });
		IconEntry::Folder { open: expanded }
	} else {
		IconEntry::File { exec: false }
	};
	stencil_ui::Component::<Tern>::mount(
		stencil_icons::Icon::for_entry(&node.name, entry),
		ui,
		r.ic,
	);
	mark_hits(ui, r.nm, &node.name, hits);
	ui.on(root, EventKind::PointerMove, move |app: &mut Tern, _| {
		if let Some(i) = row_of(app, root) {
			select(app, i, false);
		}
	});
	ui.on(root, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		if let Some(i) = row_of(app, root) {
			select(app, i, false);
			run(app, Act::Enter(ev.mods.alt));
		}
	});
	root
}

/// Row `node`'s index.
fn row_of(app: &Tern, node: NodeId) -> Option<usize> {
	app.crumbs
		.open
		.as_ref()?
		.rows
		.iter()
		.position(|&(_, r)| r == node)
}

/// Selects row `i` (`reveal`: scrolls it into view).
fn select(app: &mut Tern, i: usize, reveal: bool) {
	let Some(o) = &mut app.crumbs.open else {
		return;
	};
	let Some(&(_, now)) = o.rows.get(i) else {
		return;
	};
	if o.sel == Some(i) && !reveal {
		return;
	}
	if let Some(&(_, was)) = o.sel.and_then(|s| o.rows.get(s)) {
		app.ui.toggle_class(was, "on", false);
		app.ui.set_attr(was, "aria-selected", "false");
	}
	o.sel = Some(i);
	app.ui.toggle_class(now, "on", true);
	app.ui.set_attr(now, "aria-selected", "true");
	if reveal {
		app.ui.scroll_into_view(now, ScrollBlock::Nearest);
	}
}

/// Places the card under the crumb, its left edge at the crumb's (over it
/// when there is more room above), within the window. A crumb the toolbar
/// left out (or gone) anchors at the file's name crumb. It follows the font
/// size (`super::zoom`): its sheet's px are window px over the zoom.
/// `fresh`: decide again whether it opens above.
fn place(app: &mut Tern, fresh: bool) {
	let Some(o) = &app.crumbs.open else {
		return;
	};
	let (block, crumb, was_up, was_w) = (o.block, o.crumb, o.up, o.width);
	let Tern { ui, stage, crumbs, .. } = app;
	let root = crumbs.root;
	let z = ui.current_zoom(root);
	let gap = GAP * z;
	let mut rect = |n: NodeId| ui.contains(n).then(|| ui.rect(n)).filter(|r| r.w > 0.0);
	let anchor = rect(crumb).or_else(|| {
		stage
			.file(block)
			.and_then(|v| v.crumb(Crumb::File))
			.and_then(&mut rect)
	});
	// Its natural size: the room's cap off while measuring (its layout
	// box: the rect is mid open animation, scaled down).
	ui.set_style(root, InlineStyle::new().with(P::MinWidth, was_w / z));
	ui.flush();
	let stencil_ui::gfx::Size { w, h } = ui.box_size(root);
	let stencil_ui::gfx::Size { w: vw, h: vh } = ui.viewport;
	let (style, up) = if let Some(r) = anchor {
		let left = r.x.min(vw - w - EDGE).max(EDGE);
		let top = r.y + r.h + gap;
		let (below, above) = (vh - EDGE - top, r.y - gap - EDGE);
		let up = if fresh {
			h > below && above > below
		} else {
			was_up
		};
		let style = InlineStyle::new()
			.with(P::Left, left / z)
			.with(P::MinWidth, w / z);
		if up {
			let style = style
				.with(P::Bottom, (vh - r.y + gap) / z)
				.with(P::MaxHeight, (above / z).min(MAX_HEIGHT));
			(style, true)
		} else {
			let style = style
				.with(P::Top, top / z)
				.with(P::MaxHeight, (below / z).min(MAX_HEIGHT));
			(style, false)
		}
	} else {
		let style = InlineStyle::new()
			.with(P::Left, ((vw - w) / 2.0).max(EDGE) / z)
			.with(P::Top, vh * 0.2 / z)
			.with(P::MinWidth, w / z);
		(style, false)
	};
	ui.toggle_class(root, "up", up);
	ui.set_style(root, style);
	if let Some(o) = &mut crumbs.open {
		o.up = up;
		o.width = w;
	}
	if let Some(&(_, row)) = crumbs
		.open
		.as_ref()
		.and_then(|o| o.sel.and_then(|s| o.rows.get(s)))
	{
		ui.scroll_into_view(row, ScrollBlock::Nearest);
	}
}

/// The filter's keys (see the module docs); the rest edit it.
fn keydown(app: &mut Tern, ev: &mut Event) {
	let Some(key) = &ev.key else {
		return;
	};
	let empty = app.ui.input_value(app.crumbs.input).is_empty();
	let mods = app.session.settings.keyboard().physical(ev.mods);
	let Some(act) = act(key, mods, empty) else {
		return;
	};
	ev.prevent();
	ev.stop();
	run(app, act);
}

/// What `key` with physical `mods` ([`stencil_termview::Keyboard::physical`]:
/// `secondary` is the Ctrl key on every host) does in the filter; `empty`: the
/// filter is empty, so ← → move in the tree rather than the field.
const fn act(key: &Key, mods: Modifiers, empty: bool) -> Option<Act> {
	let ctrl = mods.secondary && !mods.primary && !mods.alt;
	let plain = !(mods.secondary || mods.primary || mods.alt || mods.shift);
	let alt = mods.alt && !(mods.secondary || mods.primary || mods.shift);
	Some(match key {
		Key::Up if plain => Act::Move(-1),
		Key::Down if plain => Act::Move(1),
		Key::Char('p') if ctrl => Act::Move(-1),
		Key::Char('n') if ctrl => Act::Move(1),
		Key::PageUp if plain => Act::Page(false),
		Key::PageDown if plain => Act::Page(true),
		Key::Right if plain && empty => Act::Right,
		Key::Left if plain && empty => Act::Left,
		Key::Enter if plain => Act::Enter(false),
		Key::Enter if alt => Act::Enter(true),
		Key::Escape => Act::Escape,
		_ => return None,
	})
}

/// Does what a key (or a click) asked for.
fn run(app: &mut Tern, act: Act) {
	let Some(o) = &app.crumbs.open else {
		return;
	};
	let n = o.rows.len();
	let sel = o.sel;
	let node = selected(app);
	match act {
		Act::Move(by) => {
			if n > 0 {
				let at = sel.map_or(if by < 0 { n - 1 } else { 0 }, |s| {
					(s as isize + by).rem_euclid(n as isize) as usize
				});
				select(app, at, true);
			}
		},
		Act::Page(down) => {
			if n > 0 {
				let page = super::palette::PAGE;
				let s = sel.unwrap_or(0);
				let at = if down {
					(s + page).min(n - 1)
				} else {
					s.saturating_sub(page)
				};
				select(app, at, true);
			}
		},
		Act::Right => {
			let Some(k) = node.filter(|&k| o.nodes[k].dir) else {
				return;
			};
			if !o.nodes[k].open {
				expand(app, k, true);
			} else if let Some(s) = sel
				&& let Some(&(next, _)) = o.rows.get(s + 1)
				&& o.nodes[next].parent == Some(k)
			{
				select(app, s + 1, true);
			}
		},
		Act::Left => {
			let Some(k) = node else {
				return;
			};
			if o.nodes[k].dir && o.nodes[k].open {
				expand(app, k, false);
			} else if let Some(p) = o.nodes[k].parent
				&& let Some(at) = o.rows.iter().position(|&(r, _)| r == p)
			{
				select(app, at, true);
			}
		},
		Act::Enter(beside) => {
			let Some(k) = node else {
				return;
			};
			if o.nodes[k].dir {
				let open = o.nodes[k].open;
				expand(app, k, !open);
			} else {
				let file = FileRef { host: o.file.host, path: o.nodes[k].path.clone() };
				let block = o.block;
				open_file(app, block, file, beside);
			}
		},
		Act::Escape => {
			let input = app.crumbs.input;
			if app.ui.input_value(input).is_empty() {
				close(app, Refocus::Block);
			} else {
				app.ui.set_input_value(input, "");
				render(app, node);
			}
		},
	}
}

/// Expands (`open`) or collapses folder `k`, listing it the first time.
fn expand(app: &mut Tern, k: usize, open: bool) {
	let Some(o) = &mut app.crumbs.open else {
		return;
	};
	let node = &mut o.nodes[k];
	if node.open == open {
		return;
	}
	node.open = open;
	if open && node.kids == Kids::Unlisted {
		node.kids = Kids::Loading;
		let listing = o.source.children(&node.path, false, true);
		o.pending
			.push(Pending { slot: Some(k), listing, got: Vec::new() });
		drain(app);
	}
	render(app, Some(k));
	place(app, false);
}

/// Opens `file` in block `block` (beside it with `beside`), closing the
/// picker.
fn open_file(app: &mut Tern, block: u64, file: FileRef, beside: bool) {
	close(app, Refocus::Leave);
	let how = if beside {
		Where::Beside
	} else {
		Where::Replace(block)
	};
	let open = OpenFile { file, line: None, col: None, how };
	super::file::open_from(app, open, crate::plugins::Origin::Files);
	app.render();
}

/// A mouse or tablet pen press inside the picker keeps focus in the filter
/// (rows still click); a finger's (or a pen's that touches as one) is left
/// alone, so it pans the list.
fn keep_focus(app: &mut Tern, ev: &mut Event) {
	if ev.target != app.crumbs.input && !app.ui.direct(ev.pointer) {
		ev.prevent();
	}
}

#[cfg(test)]
mod tests {
	use std::path::{Path, PathBuf};

	use stencil_ui::{Key, Modifiers};

	use super::{Act, Step, act, steps};

	fn labels(steps: &[Step]) -> Vec<&str> {
		steps.iter().map(|s| s.label.as_str()).collect()
	}

	fn paths(steps: &[Step]) -> Vec<PathBuf> {
		steps.iter().map(|s| s.path.clone()).collect()
	}

	#[cfg(unix)]
	#[test]
	fn in_a_checkout_the_crumbs_start_below_its_root() {
		let s = steps(
			Path::new("/home/ada/stencil/crates/editor/src/file.rs"),
			Some(Path::new("/home/ada/stencil")),
			Some(Path::new("/home/ada")),
		);
		assert_eq!(labels(&s), ["crates", "editor", "src"]);
		assert_eq!(paths(&s), [
			PathBuf::from("/home/ada/stencil/crates"),
			PathBuf::from("/home/ada/stencil/crates/editor"),
			PathBuf::from("/home/ada/stencil/crates/editor/src"),
		]);
	}

	#[cfg(unix)]
	#[test]
	fn a_file_at_the_checkout_root_has_no_folder_crumbs() {
		let s = steps(
			Path::new("/home/ada/stencil/Cargo.toml"),
			Some(Path::new("/home/ada/stencil")),
			Some(Path::new("/home/ada")),
		);
		assert!(s.is_empty());
	}

	#[cfg(unix)]
	#[test]
	fn under_home_outside_a_checkout_the_crumbs_start_at_tilde() {
		let s = steps(Path::new("/home/ada/notes/today.md"), None, Some(Path::new("/home/ada")));
		assert_eq!(labels(&s), ["~", "notes"]);
		assert_eq!(paths(&s), [PathBuf::from("/home/ada"), PathBuf::from("/home/ada/notes")]);
		let s = steps(Path::new("/home/ada/.zshrc"), None, Some(Path::new("/home/ada")));
		assert_eq!(labels(&s), ["~"]);
	}

	#[cfg(unix)]
	#[test]
	fn outside_home_the_crumbs_start_at_the_root() {
		let s = steps(Path::new("/etc/nginx/nginx.conf"), None, Some(Path::new("/home/ada")));
		assert_eq!(labels(&s), ["/", "etc", "nginx"]);
		assert_eq!(paths(&s), [
			PathBuf::from("/"),
			PathBuf::from("/etc"),
			PathBuf::from("/etc/nginx")
		]);
		// No home (the filesystem root stands in): never `~`.
		let s = steps(Path::new("/etc/hosts"), None, Some(Path::new("/")));
		assert_eq!(labels(&s), ["/", "etc"]);
		let s = steps(Path::new("/hosts"), None, None);
		assert_eq!(labels(&s), ["/"]);
	}

	#[test]
	fn a_remote_tilde_path_keeps_its_spelling() {
		let s = steps(Path::new("~/src/x.rs"), None, None);
		assert_eq!(labels(&s), ["~", "src"]);
		assert_eq!(paths(&s), [PathBuf::from("~"), Path::new("~").join("src")]);
		assert!(steps(Path::new("x.rs"), None, None).is_empty());
	}

	#[cfg(windows)]
	#[test]
	fn a_windows_drive_is_one_crumb() {
		let s = steps(Path::new(r"C:\work\src\x.rs"), None, None);
		assert_eq!(labels(&s), ["C:", "work", "src"]);
		assert_eq!(s[0].path, PathBuf::from(r"C:\"));
	}

	#[test]
	fn arrows_move_in_the_tree_only_while_the_filter_is_empty() {
		let none = Modifiers::default();
		let alt = Modifiers { alt: true, ..Modifiers::default() };
		let ctrl = Modifiers { secondary: true, ..Modifiers::default() };
		assert_eq!(act(&Key::Right, none, true), Some(Act::Right));
		assert_eq!(act(&Key::Right, none, false), None);
		assert_eq!(act(&Key::Left, none, true), Some(Act::Left));
		assert_eq!(act(&Key::Left, none, false), None);
		assert_eq!(act(&Key::Down, none, false), Some(Act::Move(1)));
		assert_eq!(act(&Key::Char('p'), ctrl, false), Some(Act::Move(-1)));
		assert_eq!(act(&Key::Enter, alt, false), Some(Act::Enter(true)));
		assert_eq!(act(&Key::Escape, none, false), Some(Act::Escape));
		assert_eq!(act(&Key::Char('a'), none, true), None);
	}
}
