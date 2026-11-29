//! The Sources panel.
//!
//! A navigator (Page ▸ user agent / Kit / App / `DevTools` sheets,
//! Snippets) sits beside tabbed editors. Sheet edits apply to
//! the inspected document 300 ms after typing stops and on ⌘S, which also
//! writes the sheet's source file when one was found on disk; snippets run
//! in the console (⌘⏎).
//!
//! ```text
//! ┌ tree pane ──────┬ tabs: theme.css ● × │ Snippet #1 × ──────────────┐
//! │ ▾ Page          ├ path · status ───────── Run Rename Delete ⌖ Save ┤
//! │   ▸ user agent  │ 1  :root {                                       │
//! │   ▾ Kit         │ 2  	--accent: …                                │
//! │ ▾ Snippets      │                                                  │
//! │ [+ New snippet] │                                                  │
//! └─────────────────┴──────────────────────────────────────────────────┘
//! ```
//!
//! Keys: ⌘S apply and save, ⌘W close the tab, ⌘⏎ run the snippet.

use std::{collections::HashMap, path::PathBuf, rc::Rc};

use stencil_code::{CodeView, Diagnostic, Document, FileMeta, Kind, Layout};
use stencil_i18n::tr;
use stencil_icons::Icon;
use stencil_kit::{
	Empty, InlineEdit, Split, Tab as KitTab, Tabs, Tree, TreeItem, TreePane, TreePaneHandle,
};
use stencil_textbuf::{Rope, encoding};
use stencil_thread::{Later, Wake};
use stencil_ui::{
	Component, EditContext, Event, EventKind, Key as UiKey, NodeId, Tag, TimerId, Ui, ui,
};

use super::{
	Group, Request, changes,
	disk::Finder,
	editor::{File, Key, command},
};
use crate::{
	console,
	link::{DrawerTab, Request as LinkRequest, Tab},
	view::{Effect, Front, Hosts},
};

/// Typing pause before an edit applies to the inspected document.
const APPLY_MS: f64 = 300.0;

/// A Luau snippet, kept in memory for the session.
#[derive(Clone, Debug)]
pub(super) struct Snippet {
	/// Its number (stable id).
	pub n:    u32,
	/// Its name.
	pub name: String,
	/// Its text as last saved or closed.
	pub text: String,
}

/// Where a sheet's source file stands.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Lookup {
	/// Being looked for.
	Searching,
	/// Found (unique file with the original text).
	Found(PathBuf),
	/// None or several matched.
	Missing,
}

/// The mounted Sources panel.
pub struct Panel {
	/// Its root element.
	pub root:            NodeId,
	/// The navigator.
	tree:                TreePaneHandle,
	/// The tab strip.
	tabs:                NodeId,
	/// The header above the editor.
	head:                NodeId,
	/// The header's path.
	path:                NodeId,
	/// The header's status note.
	status:              NodeId,
	/// The snippet name field (while renaming).
	rename:              Option<NodeId>,
	/// Holds one pane per open file.
	body:                NodeId,
	/// Shown with no file open.
	empty:               NodeId,
	/// Open tabs.
	pub(super) files:    Vec<File>,
	/// The active tab.
	active:              Option<usize>,
	/// The next editor id.
	next_id:             u64,
	/// Snippets.
	pub(super) snippets: Vec<Snippet>,
	/// The next snippet number.
	next_snippet:        u32,
	/// The model version last rendered.
	seen:                u64,
	/// The model version the navigator shows.
	tree_seen:           Option<u64>,
	/// The snippets changed since the navigator last showed them.
	snippets_dirty:      bool,
	/// Source files by sheet.
	paths:               HashMap<String, Lookup>,
	/// The source-file worker.
	finder:              Finder,
	/// The code views' waker (forwards to the window's once it is known).
	pub(super) waker:    Wake,
	/// The window's wake, once set.
	wake:                Later,
	/// The pending live apply.
	timer:               Option<TimerId>,
	/// A reveal waiting for its sheet to be published.
	pending:             Option<(String, u32, u32)>,
	/// The Changes drawer.
	pub(super) changes:  changes::Drawer,
}

impl Panel {
	/// Mounts the panel into its host and the Changes drawer into its pane.
	pub fn mount(ui: &mut Ui<Front>, hosts: &Hosts) -> Self {
		if !ui
			.sheets()
			.iter()
			.any(|s| s.name == stencil_code::SHEET.name)
		{
			stencil_kit::add_sheets(ui, &[stencil_code::SHEET]);
		}
		let root = ui.create(Tag::Div);
		ui.add_class(root, "dt-sources");
		ui.append(hosts.panel(Tab::Sources), root);
		let split = Component::mount(
			Split::<Front>::default()
				.fraction(0.22)
				.min(160.0, 320.0)
				.label(tr!("sources.resize_navigator")),
			ui,
			root,
		);
		let tree = Component::mount(
			TreePane::<Front>::default()
				.placeholder(tr!("sources.filter"))
				.tree(
					Tree::default()
						.label(tr!("sources.tree_label"))
						.on_select(|dt: &mut Front, id: &str| select(dt, id))
						.on_activate(|dt: &mut Front, id: &str| {
							select(dt, id);
							focus_active(dt);
						}),
				),
			ui,
			split.first,
		);
		ui!(ui, tree.foot =>
			<button class="dt-src-new" title={tr!("sources.new_snippet")} aria-label={tr!("sources.new_snippet")}
				on:click={|dt: &mut Front, _| new_snippet(dt)}><i:plus/><span>{tr!("sources.new_snippet")}</span></button>
		);
		let r = ui!(ui, split.second =>
			<div class="dt-src-main">
				<div ref=tabs/>
				<div ref=head class="dt-src-head">
					<span ref=path class="dt-src-path"/>
					<span ref=status class="dt-src-status" role="status"/>
					<span class="dt-fill"/>
					<button class="dt-tool sm dt-src-run" title={tr!("sources.run_snippet_shortcut")} aria-label={tr!("sources.run_snippet")}
						on:click={|dt: &mut Front, _| run(dt)}><i:play/></button>
					<button class="dt-tool sm dt-src-ren" title={tr!("sources.rename_snippet")} aria-label={tr!("sources.rename_snippet")}
						on:click={|dt: &mut Front, _| start_rename(dt)}><i:type/></button>
					<button class="dt-tool sm dt-src-del" title={tr!("sources.delete_snippet")} aria-label={tr!("sources.delete_snippet")}
						on:click={|dt: &mut Front, _| delete_snippet(dt)}><i:trash/></button>
					<button class="dt-tool sm dt-src-reveal" title={stencil_platform::reveal_label()} aria-label={stencil_platform::reveal_label()}
						on:click={|dt: &mut Front, _| reveal_in_finder(dt)}><i:folder-open/></button>
					<button class="dt-tool sm dt-src-save" title={tr!("sources.save_shortcut")} aria-label={tr!("sources.save")}
						on:click={|dt: &mut Front, _| save(dt)}><i:save/></button>
				</div>
				<div ref=body class="dt-src-body"/>
				<div ref=empty/>
			</div>
		);
		Empty::<Front>::default()
			.title(tr!("sources.empty_title"))
			.body(
				tr!("sources.empty_body"),
			)
			.skin(stencil_kit::EmptySkin {
				root: "dt-src-empty",
				title: "dt-src-empty-title",
				..Default::default()
			})
			.mount_into(ui, r.empty);
		ui.on(root, EventKind::KeyDown, |dt: &mut Front, ev| key(dt, ev));
		let changes = changes::Drawer::mount(ui, hosts.drawer(DrawerTab::Changes));
		let wake = Later::default();
		let waker = Wake::Later(wake.clone());
		Self {
			root,
			tree,
			tabs: r.tabs,
			head: r.head,
			path: r.path,
			status: r.status,
			rename: None,
			body: r.body,
			empty: r.empty,
			files: Vec::new(),
			active: None,
			next_id: 1,
			snippets: Vec::new(),
			next_snippet: 1,
			seen: u64::MAX,
			tree_seen: None,
			snippets_dirty: true,
			paths: HashMap::new(),
			finder: Finder::default(),
			waker,
			wake,
			timer: None,
			pending: None,
			changes,
		}
	}

	/// Renders what the agent published: open editors follow their sheets,
	/// the navigator (while shown), source-file answers, the Changes drawer.
	pub fn render(dt: &mut Front) {
		dt.panels
			.sources
			.wake
			.set(dt.link.borrow().wake_front.clone());
		let found = dt.panels.sources.finder.drain();
		let any_found = !found.is_empty();
		for (name, path) in found {
			let lookup = path.map_or(Lookup::Missing, Lookup::Found);
			dt.panels.sources.paths.insert(name, lookup);
		}
		let version = dt.model().sources.version;
		if dt.panels.sources.seen != version {
			dt.panels.sources.seen = version;
			sync_files(dt);
			if let Some((sheet, line, column)) = dt.panels.sources.pending.take() {
				reveal(dt, &sheet, line, column);
			}
		}
		let view = dt.view();
		if view.tab == Tab::Sources
			&& (dt.panels.sources.tree_seen != Some(version) || dt.panels.sources.snippets_dirty)
		{
			render_tree(dt);
		}
		if any_found {
			render_head(&mut dt.ui, &dt.panels.sources);
		}
		changes::render(dt);
	}
}

/// Keeps the working documents and the live apply when the shell is remounted.
pub(crate) fn preserve_for_locale(dt: &mut Front, new: &mut Panel) {
	let ui = &mut dt.ui;
	let old = &mut dt.panels.sources;
	new.files = std::mem::take(&mut old.files);
	new.active = old.active;
	new.next_id = old.next_id;
	new.snippets = std::mem::take(&mut old.snippets);
	new.next_snippet = old.next_snippet;
	new.paths = std::mem::take(&mut old.paths);
	std::mem::swap(&mut new.finder, &mut old.finder);
	std::mem::swap(&mut new.waker, &mut old.waker);
	std::mem::swap(&mut new.wake, &mut old.wake);
	new.timer = old.timer.take();
	new.pending = old.pending.take();
	for file in &mut new.files {
		if file.doc.read_only() {
			file.doc.meta.read_only = Some(tr!("sources.user_agent_read_only").into_owned());
			ui.set_attr(file.view.root(), "aria-label", tr!("sources.read_only_label", label = &file.label));
		}
		ui.append(new.body, file.pane);
	}
	if new.active.is_some() {
		ui.toggle_class(new.empty, "hidden", true);
	}
	let filter = ui.input_value(old.tree.input).to_owned();
	ui.set_input_value(new.tree.input, &filter);
	new.tree.tree.set_filter(ui, &filter);
	render_tabs(ui, new);
	render_head(ui, new);
}

/// Advances the active editor (caret blink, highlighting, layout, a pending
/// go-to). Returns whether it needs a frame on every refresh.
pub(crate) fn tick(dt: &mut Front, now: f64) -> bool {
	if dt.view().tab != Tab::Sources {
		return false;
	}
	let Front { ui, panels, .. } = dt;
	let p = &mut panels.sources;
	let Some(file) = p.active.and_then(|i| p.files.get_mut(i)) else {
		return false;
	};
	let busy = file.view.tick(ui, &mut file.doc, now, true);
	if file.view.laid_out()
		&& let Some((line, column)) = file.goto.take()
	{
		file.view.goto(ui, &file.doc, line as usize, Some(column));
	}
	busy
}

/// Opens sheet `sheet` at `line` and `column` (1-based) with a brief line
/// flash; waits for the sheet when the agent has not published it yet.
pub fn reveal(dt: &mut Front, sheet: &str, line: u32, column: u32) {
	let Some(i) = open(dt, Key::Sheet(sheet.to_owned())) else {
		dt.panels.sources.pending = Some((sheet.to_owned(), line, column));
		return;
	};
	let Front { ui, panels, .. } = dt;
	let file = &mut panels.sources.files[i];
	if file.view.laid_out() {
		file.view.goto(ui, &file.doc, line as usize, Some(column));
	} else {
		file.goto = Some((line, column));
	}
	file.view.focus(ui);
}

/// The navigator selected item `id`: opens a sheet or snippet.
fn select(dt: &mut Front, id: &str) {
	if let Some(key) = Key::from_item(id) {
		open(dt, key);
	}
}

/// Opens (or switches to) `key`'s tab; returns its index, `None` when the
/// sheet or snippet does not exist.
fn open(dt: &mut Front, key: Key) -> Option<usize> {
	if let Some(i) = dt.panels.sources.files.iter().position(|f| f.key == key) {
		activate(dt, i);
		return Some(i);
	}
	let (text, read_only, label, language) = match &key {
		Key::Sheet(name) => {
			let model = dt.model();
			let sheet = model.sources.sheet(name)?;
			(Rc::clone(&sheet.source), sheet.read_only(), name.clone(), "css")
		},
		Key::Snippet(n) => {
			let snippet = dt.panels.sources.snippets.iter().find(|s| s.n == *n)?;
			(Rc::from(snippet.text.as_str()), false, snippet.name.clone(), "lua")
		},
	};
	let Front { ui, panels, .. } = dt;
	let p = &mut panels.sources;
	let size = u64::try_from(text.len()).unwrap_or(u64::MAX);
	let mut meta = FileMeta::new(label.clone(), Kind::Code, size, encoding::Meta::default(), false);
	meta.language = Some(language.to_owned());
	if read_only {
		meta.read_only = Some(tr!("sources.user_agent_read_only").into_owned());
	}
	let doc = Document::new(Rope::from(&*text), meta, &p.waker);
	let id = p.next_id;
	p.next_id += 1;
	let pane = ui.create(Tag::Div);
	ui.add_class(pane, "dt-src-pane");
	ui.append(p.body, pane);
	let mut view = CodeView::mount(ui, pane, id, 0, Layout::Block);
	let editor = view.root();
	ui.set_edit_context(editor, Some(EditContext { multiline: true, read_only }));
	let name = if read_only {
		tr!("sources.read_only_label", label = &label)
	} else {
		label.clone()
	};
	ui.set_attr(editor, "aria-label", name);
	view.set_line_numbers(ui, true);
	view.set_range(ui, &doc, 0..doc.text.len());
	ui.set_attr(pane, "role", "tabpanel");
	ui.set_attr(pane, "id", format!("dt-source-panel-{id}"));
	ui.set_attr(pane, "aria-labelledby", format!("dt-source-tab-{id}"));
	let version = doc.version;
	let shown = matches!(key, Key::Sheet(_)).then_some(text);
	p.files.push(File {
		key,
		id,
		view,
		doc,
		tab: pane,
		label,
		pane,
		applied: version,
		saved: version,
		shown,
		errors: Vec::new(),
		goto: None,
	});
	let i = p.files.len() - 1;
	render_tabs(&mut dt.ui, &mut dt.panels.sources);
	sync_errors(dt, i);
	activate(dt, i);
	Some(i)
}

/// Rebuilds the open-file strip while preserving the editor panes.
fn render_tabs(ui: &mut Ui<Front>, p: &mut Panel) {
	ui.clear_children(p.tabs);
	let items = p
		.files
		.iter()
		.map(|file| {
			KitTab::new(file.id.to_string(), &file.label)
				.controls(format!("dt-source-panel-{}", file.id))
				.closable()
		})
		.collect();
	let selected = p
		.active
		.and_then(|i| p.files.get(i))
		.map_or_else(String::new, |file| file.id.to_string());
	let tabs = Tabs::<Front>::default()
		.tabs(items)
		.selected(selected)
		.label(tr!("sources.open_files"))
		.class("dt-src-tabs")
		.tab_class("dt-src-tab")
		.on_select(|dt, value| {
			if let Some(i) = dt
				.panels
				.sources
				.files
				.iter()
				.position(|f| f.id.to_string() == value)
			{
				activate(dt, i);
			}
		})
		.on_close(|dt, value| {
			if let Some(i) = dt
				.panels
				.sources
				.files
				.iter()
				.position(|f| f.id.to_string() == value)
			{
				close(dt, i);
			}
		})
		.mount(ui, p.tabs);
	for (index, (file, tab)) in p.files.iter_mut().zip(tabs.tabs).enumerate() {
		file.tab = tab;
		ui.set_attr(tab, "id", format!("dt-source-tab-{}", file.id));
		ui.set_attr(tab, "data-id", file.key.item_id());
		ui.toggle_class(tab, "dirty", file.dirty());
		if let Some(item) = ui.parent(tab) {
			ui.toggle_class(item, "dirty", file.dirty());
			ui.toggle_class(item, "on", p.active == Some(index));
		}
		let name = if file.dirty() {
			tr!("sources.unsaved_label", label = &file.label)
		} else {
			file.label.clone()
		};
		ui.set_attr(tab, "aria-label", name);
	}
}

/// Makes tab `i` the active one.
fn activate(dt: &mut Front, i: usize) {
	let Front { ui, panels, .. } = dt;
	let p = &mut panels.sources;
	p.active = Some(i);
	for (j, f) in p.files.iter().enumerate() {
		let on = i == j;
		ui.toggle_class(f.pane, "on", on);
		ui.toggle_class(f.tab, "on", on);
		if let Some(item) = ui.parent(f.tab) {
			ui.toggle_class(item, "on", on);
		}
		ui.set_attr(f.tab, "aria-selected", if on { "true" } else { "false" });
		ui.set_attr(f.tab, "tabindex", if on { "0" } else { "-1" });
		ui.set_attr(f.pane, "aria-hidden", if on { "false" } else { "true" });
	}
	ui.toggle_class(p.empty, "hidden", true);
	let item = p.files[i].key.item_id();
	if p.tree.tree.selected(ui).as_deref() != Some(item.as_str()) {
		p.tree.tree.select(ui, Some(&item));
	}
	if let Key::Sheet(name) = p.files[i].key.clone()
		&& !p.paths.contains_key(&name)
	{
		let text = {
			let model = dt.link.borrow();
			model
				.model
				.sources
				.sheet(&name)
				.filter(|s| !s.read_only())
				.map(|s| Rc::clone(s.original.as_ref().unwrap_or(&s.source)))
		};
		let p = &mut dt.panels.sources;
		if let Some(text) = text {
			p.paths.insert(name.clone(), Lookup::Searching);
			let wake = Wake::Later(p.wake.clone());
			p.finder.find(name, text, wake);
		} else {
			p.paths.insert(name, Lookup::Missing);
		}
	}
	render_head(&mut dt.ui, &dt.panels.sources);
}

/// Focuses the active editor.
fn focus_active(dt: &mut Front) {
	let Front { ui, panels, .. } = dt;
	let p = &mut panels.sources;
	if let Some(file) = p.active.and_then(|i| p.files.get_mut(i)) {
		file.view.focus(ui);
	}
}

/// Closes tab `i`, applying its pending edit (a snippet keeps its text).
fn close(dt: &mut Front, i: usize) {
	apply_pending(dt);
	let Front { ui, panels, .. } = dt;
	let p = &mut panels.sources;
	let file = p.files.remove(i);
	if let Key::Snippet(n) = file.key
		&& let Some(snippet) = p.snippets.iter_mut().find(|s| s.n == n)
	{
		snippet.text = file.doc.text.to_string();
	}
	ui.remove(file.pane);
	p.active = match p.active {
		_ if p.files.is_empty() => None,
		Some(a) if a > i => Some(a - 1),
		Some(a) if a == i => Some(i.min(p.files.len() - 1)),
		other => other,
	};
	render_tabs(&mut dt.ui, &mut dt.panels.sources);
	if let Some(a) = dt.panels.sources.active {
		activate(dt, a);
	} else {
		let p = &mut dt.panels.sources;
		dt.ui.toggle_class(p.empty, "hidden", false);
		p.tree.tree.select(&mut dt.ui, None);
		render_head(&mut dt.ui, &dt.panels.sources);
	}
}

/// Closes the active tab (⌘W).
pub(super) fn close_active(dt: &mut Front) {
	if let Some(i) = dt.panels.sources.active {
		close(dt, i);
	}
}

/// A view's document changed: schedule the live apply, mark the tab.
pub(super) fn edited(dt: &mut Front, id: u64) {
	let Some(i) = dt.panels.sources.files.iter().position(|f| f.id == id) else {
		return;
	};
	if matches!(dt.panels.sources.files[i].key, Key::Sheet(_)) {
		if let Some(timer) = dt.panels.sources.timer.take() {
			dt.ui.cancel_timer(timer);
		}
		let timer = dt.ui.after(APPLY_MS, |dt: &mut Front| {
			dt.panels.sources.timer = None;
			apply_pending(dt);
		});
		dt.panels.sources.timer = Some(timer);
	}
	mark_tab(dt, i);
}

/// Sends every sheet edit not yet applied to the agent.
pub(super) fn apply_pending(dt: &mut Front) {
	if let Some(timer) = dt.panels.sources.timer.take() {
		dt.ui.cancel_timer(timer);
	}
	let mut sends = Vec::new();
	for file in &mut dt.panels.sources.files {
		if let Key::Sheet(name) = &file.key
			&& file.doc.version != file.applied
			&& !file.doc.read_only()
		{
			file.applied = file.doc.version;
			sends.push(Request::Apply { sheet: name.clone(), source: file.doc.text.to_string() });
		}
	}
	for request in sends {
		dt.send(LinkRequest::Sources(request));
	}
}

/// Follows the published sheets: an open sheet without local edits takes
/// the agent's text (a revert, a Styles edit); parse errors become
/// diagnostics.
fn sync_files(dt: &mut Front) {
	for i in 0..dt.panels.sources.files.len() {
		let Key::Sheet(name) = dt.panels.sources.files[i].key.clone() else {
			continue;
		};
		let sheet = dt
			.model()
			.sources
			.sheet(&name)
			.map(|s| (Rc::clone(&s.source), s.original.is_none()));
		let Some((source, unedited)) = sheet else {
			continue;
		};
		let Front { ui, panels, .. } = dt;
		let file = &mut panels.sources.files[i];
		if file.shown.as_ref().is_none_or(|s| !Rc::ptr_eq(s, &source)) {
			let idle = file.doc.version == file.applied;
			if idle && file.doc.text != *source {
				file.doc.reset(Rope::from(&*source));
				file.applied = file.doc.version;
				if unedited {
					file.saved = file.doc.version;
				}
				file.view.show(ui, &file.doc);
			}
			file.shown = Some(source);
		}
		sync_errors(dt, i);
		mark_tab(dt, i);
	}
}

/// Shows the published parse errors of tab `i`'s sheet as diagnostics.
fn sync_errors(dt: &mut Front, i: usize) {
	let Key::Sheet(name) = &dt.panels.sources.files[i].key else {
		return;
	};
	let errors: Vec<_> = dt
		.model()
		.sources
		.errors
		.iter()
		.filter(|e| &e.sheet == name)
		.cloned()
		.collect();
	let Front { ui, panels, .. } = dt;
	let file = &mut panels.sources.files[i];
	if file.errors == errors {
		return;
	}
	let text = &file.doc.text;
	let list = errors
		.iter()
		.map(|e| {
			let line = usize::try_from(e.line.saturating_sub(1))
				.unwrap_or(0)
				.min(text.len_lines().saturating_sub(1));
			let range = text.line_range(line);
			let column = usize::try_from(e.column.saturating_sub(1)).unwrap_or(0);
			let at = (range.start + column).min(range.end);
			Diagnostic::error(at..range.end.max(at), e.message.clone())
		})
		.collect();
	file.view.set_diagnostics(ui, &file.doc, list);
	file.errors = errors;
}

/// Updates tab `i`'s unsaved marker.
fn mark_tab(dt: &mut Front, i: usize) {
	let Front { ui, panels, .. } = dt;
	let file = &panels.sources.files[i];
	let dirty = file.dirty();
	ui.toggle_class(file.tab, "dirty", dirty);
	if let Some(item) = ui.parent(file.tab) {
		ui.toggle_class(item, "dirty", dirty);
	}
	let label = file.label.clone();
	let name = if dirty {
		tr!("sources.unsaved_label", label = &label)
	} else {
		label
	};
	ui.set_attr(file.tab, "aria-label", name);
}

/// Applies the active sheet now and writes it to its source file; a
/// snippet keeps its text for the session (⌘S).
pub(super) fn save(dt: &mut Front) {
	apply_pending(dt);
	let Some(i) = dt.panels.sources.active else {
		return;
	};
	let p = &mut dt.panels.sources;
	let file = &mut p.files[i];
	let note = match &file.key {
		Key::Snippet(n) => {
			if let Some(snippet) = p.snippets.iter_mut().find(|s| s.n == *n) {
				snippet.text = file.doc.text.to_string();
			}
			file.saved = file.doc.version;
			tr!("sources.kept").into_owned()
		},
		Key::Sheet(_) if file.doc.read_only() => tr!("sources.read_only").into_owned(),
		Key::Sheet(name) => match p.paths.get(name) {
			Some(Lookup::Found(path)) => match std::fs::write(path, file.doc.text.to_string()) {
				Ok(()) => {
					file.saved = file.doc.version;
					tr!("sources.saved").into_owned()
				},
				Err(err) => {
					tracing::warn!(path = %path.display(), %err, "devtools could not save a sheet");
					tr!("sources.save_failed", error = err.to_string())
				},
			},
			Some(Lookup::Searching) => tr!("sources.applied_searching").into_owned(),
			_ => tr!("sources.applied_no_file").into_owned(),
		},
	};
	let status = p.status;
	dt.ui.set_text(status, &note);
	mark_tab(dt, i);
}

/// Shows the active sheet's source file in Finder.
pub(super) fn reveal_in_finder(dt: &mut Front) {
	let p = &dt.panels.sources;
	let Some(Key::Sheet(name)) = p.active.map(|i| &p.files[i].key) else {
		return;
	};
	if let Some(Lookup::Found(path)) = p.paths.get(name) {
		let path = path.clone();
		dt.effect(Effect::Reveal(path));
	}
}

/// Header: what the active tab is, where it lives, which actions apply.
fn render_head(ui: &mut Ui<Front>, p: &Panel) {
	let key = p.active.map(|i| p.files[i].key.clone());
	let read_only = p.active.is_some_and(|i| p.files[i].doc.read_only());
	let (path, found) = match &key {
		None => (String::new(), false),
		Some(Key::Snippet(_)) => {
			(tr!("sources.snippet_details").into_owned(), false)
		},
		Some(Key::Sheet(name)) if read_only => {
			(tr!("sources.user_agent_details", name = name.as_str()), false)
		},
		Some(Key::Sheet(name)) => match p.paths.get(name) {
			Some(Lookup::Found(path)) => (path.display().to_string(), true),
			Some(Lookup::Searching) => (tr!("sources.searching_details", name = name.as_str()), false),
			_ => (tr!("sources.no_file_details", name = name.as_str()), false),
		},
	};
	ui.set_text(p.path, &path);
	ui.set_attr(p.path, "title", path);
	ui.set_text(p.status, "");
	let head = p.head;
	ui.toggle_class(head, "hidden", key.is_none());
	ui.toggle_class(head, "snippet", matches!(key, Some(Key::Snippet(_))));
	ui.toggle_class(head, "sheet", matches!(key, Some(Key::Sheet(_))) && !read_only);
	ui.toggle_class(head, "found", found);
}

/// The navigator's items: Page ▸ groups ▸ sheets, Snippets ▸ snippets.
fn render_tree(dt: &mut Front) {
	let version = dt.model().sources.version;
	let items = {
		let model = dt.model();
		let groups = Group::ALL
			.iter()
			.filter_map(|&group| {
				let leaves: Vec<_> = model
					.sources
					.sheets
					.iter()
					.filter(|s| s.group == group)
					.map(|s| {
						let item = TreeItem::new(Key::Sheet(s.name.clone()).item_id(), s.name.clone())
							.icon(Icon::FileCode);
						if s.original.is_some() {
							item.meta("●")
						} else {
							item
						}
					})
					.collect();
				let open = group != Group::UserAgent;
				(!leaves.is_empty()).then(|| {
					TreeItem::new(format!("group:{}", group_key(group)), group.label())
						.icon(Icon::Folder)
						.open(open)
						.children(leaves)
				})
			})
			.collect();
		let snippets = dt
			.panels
			.sources
			.snippets
			.iter()
			.map(|s| TreeItem::new(Key::Snippet(s.n).item_id(), s.name.clone()).icon(Icon::Code))
			.collect();
		vec![
			TreeItem::section("page", tr!("sources.page")).children(groups),
			TreeItem::section("snippets", tr!("sources.snippets"))
				.spaced()
				.children(snippets),
		]
	};
	let p = &mut dt.panels.sources;
	p.tree.tree.set_items(&mut dt.ui, &items);
	if let Some(file) = p.active.and_then(|i| p.files.get(i)) {
		p.tree.tree.select(&mut dt.ui, Some(&file.key.item_id()));
	}
	p.tree_seen = Some(version);
	p.snippets_dirty = false;
}

/// The navigator id part of `group`.
const fn group_key(group: Group) -> &'static str {
	match group {
		Group::UserAgent => "ua",
		Group::Kit => "kit",
		Group::App => "app",
		Group::Front => "devtools",
	}
}

/// Creates a snippet and opens it.
pub(super) fn new_snippet(dt: &mut Front) {
	let p = &mut dt.panels.sources;
	let n = p.next_snippet;
	p.next_snippet += 1;
	p.snippets.push(Snippet {
		n,
		name: tr!("sources.default_snippet", n = n),
		text: tr!("sources.starter_snippet").into_owned(),
	});
	p.snippets_dirty = true;
	render_tree(dt);
	if open(dt, Key::Snippet(n)).is_some() {
		focus_active(dt);
	}
}

/// The active snippet's number.
fn active_snippet(dt: &Front) -> Option<(usize, u32)> {
	let p = &dt.panels.sources;
	let i = p.active?;
	match p.files[i].key {
		Key::Snippet(n) => Some((i, n)),
		Key::Sheet(_) => None,
	}
}

/// Runs the active snippet in the console and opens the console drawer
/// (⌘⏎).
pub(super) fn run(dt: &mut Front) {
	let Some((i, _)) = active_snippet(dt) else {
		return;
	};
	let code = dt.panels.sources.files[i].doc.text.to_string();
	dt.send(LinkRequest::Console(console::Request::Eval(code)));
	dt.show_drawer(Some(DrawerTab::Console));
}

/// Shows the name field over the active snippet's path.
fn start_rename(dt: &mut Front) {
	let Some((_, n)) = active_snippet(dt) else {
		return;
	};
	let p = &dt.panels.sources;
	let Some(name) = p.snippets.iter().find(|s| s.n == n).map(|s| s.name.clone()) else {
		return;
	};
	let head = p.head;
	if dt.panels.sources.rename.is_some() {
		return;
	}
	dt.ui.add_class(head, "renaming");
	let edit = InlineEdit::<Front>::default()
		.value(name)
		.label(tr!("sources.snippet_name"))
		.class("dt-src-rename")
		.on_commit(|dt, name| finish_rename(dt, Some(name)))
		.on_cancel(|dt| {
			finish_rename(dt, None);
			focus_active(dt);
		})
		.mount(&mut dt.ui, head);
	dt.ui
		.insert_before(head, edit.input, Some(dt.panels.sources.status));
	dt.panels.sources.rename = Some(edit.input);
}

/// Removes the name field and applies a nonempty name.
fn finish_rename(dt: &mut Front, name: Option<&str>) {
	let Some(input) = dt.panels.sources.rename.take() else {
		return;
	};
	dt.ui.remove_class(dt.panels.sources.head, "renaming");
	dt.ui.remove(input);
	if let Some(name) = name.map(str::trim).filter(|name| !name.is_empty()) {
		rename_snippet(dt, name);
	}
}

/// Renames the active snippet to `name`.
pub(super) fn rename_snippet(dt: &mut Front, name: &str) {
	let Some((i, n)) = active_snippet(dt) else {
		return;
	};
	let Front { ui, panels, .. } = dt;
	let p = &mut panels.sources;
	if let Some(snippet) = p.snippets.iter_mut().find(|s| s.n == n) {
		name.clone_into(&mut snippet.name);
	}
	let file = &mut p.files[i];
	name.clone_into(&mut file.label);
	ui.set_attr(file.view.root(), "aria-label", name.to_owned());
	p.snippets_dirty = true;
	render_tabs(&mut dt.ui, &mut dt.panels.sources);
	mark_tab(dt, i);
	render_tree(dt);
}

/// Deletes the active snippet.
pub(super) fn delete_snippet(dt: &mut Front) {
	let Some((i, n)) = active_snippet(dt) else {
		return;
	};
	close(dt, i);
	let p = &mut dt.panels.sources;
	p.snippets.retain(|s| s.n != n);
	p.snippets_dirty = true;
	render_tree(dt);
}

/// The panel's keys: ⌘S save, ⌘W close, ⌘⏎ run.
fn key(dt: &mut Front, ev: &mut Event) {
	let Some(press) = ev.key_press() else {
		return;
	};
	let handled = if command(&press, UiKey::Char('s')) {
		save(dt);
		true
	} else if command(&press, UiKey::Char('w')) {
		close_active(dt);
		true
	} else if command(&press, UiKey::Enter) && active_snippet(dt).is_some() {
		run(dt);
		true
	} else {
		false
	};
	if handled {
		ev.prevent();
		ev.stop();
	}
}
