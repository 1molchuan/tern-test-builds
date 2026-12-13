//! Persistent Project Search & Replace pane (`Body::Search`).
//!
//! Opened with `⇧⌘F` (Search) or `⇧⌘H` (Replace). Supports regex, smart/exact
//! case, whole-word, include/exclude globs, hidden/ignored toggles, streaming
//! grouped results by file, inline replace diff previews (old match struck
//! through → replacement highlighted), dismissing individual matches or files,
//! Replace Match / Replace in File / Replace All (with confirmation and summary
//! toast, undoable for open files), and full keyboard navigation.

use std::{
	borrow::Cow,
	cell::RefCell,
	path::{Path, PathBuf},
	rc::Rc,
};

use stencil_files::search::{
	self, CaseMode, ContextLine, File as SearchFile, Line as SearchLine, ReplaceFilter,
	preview_line_replacements,
};
use stencil_kit::{Button, FieldAction, SearchField, TextField};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Document, Event, ItemSelection, Key, NodeId, RetainedComponent, ScrollBlock, Sheet, Tag, ui,
};

use super::{
	Tern,
	block::Factory,
	file::{self, FileRef, Open, Where},
};
use crate::{
	files::wire::{ReplaceError, ReplaceTarget},
	session::{hosts::HostId, search::SearchBlock},
};

/// One file group in the search pane's results.
struct ResultFile {
	path:      String,
	collapsed: bool,
	matches:   usize,
	lines:     Vec<SearchLine>,
}

/// A location in the live result set. The list, keyboard and row actions
/// all use the same index, including context lines around each match.
#[derive(Clone, Copy, PartialEq, Eq)]
enum At {
	/// A file's header.
	File(usize),
	/// A matching line.
	Hit { file: usize, line: usize },
	/// A context line around a hit: `before`/`after` of hit `line`, item `at`.
	Context { file: usize, line: usize, after: bool, at: usize },
}

/// A virtual row borrows its content only while the list binds it.
enum Row<'a> {
	File(&'a ResultFile),
	Hit(&'a SearchLine),
	Context(&'a ContextLine),
}

/// The window's search stream. Batches extend the files and their visible
/// index in place. The renderer and commands share this one result set.
#[derive(Default)]
struct Results {
	ticket:                 Option<u64>,
	done:                   bool,
	root:                   Option<PathBuf>,
	files:                  Vec<ResultFile>,
	index:                  Vec<At>,
	selected:               Option<usize>,
	total_lines:            usize,
	total_matches:          usize,
	capped:                 bool,
	error:                  Option<String>,
	confirming_replace_all: bool,
}

#[derive(Clone, Copy)]
enum RowAction {
	Open { split: bool },
	Replace,
	Dismiss,
}

/// The status line's text and whether it reports an error.
struct Status {
	text: String,
	err:  bool,
}

/// A header field of the Project Search block.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
	/// The Search field.
	Query,
	/// The Replace field.
	Replace,
	/// The Include globs field.
	Include,
	/// The Exclude globs field.
	Exclude,
}

/// What the block's parts ask of it. Rows name themselves by key, which
/// survives the rebuilds that shift indices; the fields name themselves, so
/// the window can route their edits.
#[derive(Clone)]
enum SearchAction {
	/// A click, ⏎ or one of a row's buttons.
	Row { key: u64, action: RowAction },
	/// The header's Replace disclosure.
	ToggleReplace,
	/// The Match Case toggle (Smart → exact → ignore).
	ToggleCase,
	/// The Whole Word toggle.
	ToggleWord,
	/// The Regular Expression toggle.
	ToggleRegex,
	/// The Include Hidden & Ignored toggle.
	ToggleHidden,
	/// The Include/Exclude globs disclosure.
	ToggleFilters,
	/// Ask to replace every match across the project.
	ReplaceAll,
	/// Confirm the Replace All the block is asking about.
	ConfirmReplace,
	/// Dismiss the confirmation.
	CancelConfirm,
	/// Move the results selection (↑ ↓).
	Move { down: bool },
	/// Focus the Search field.
	FocusQuery,
	/// Focus the Replace field when its row is open, else the Search field.
	FocusReplace,
	/// Focus the Include globs field.
	FocusInclude,
	/// Esc pressed inside the block.
	Escape,
	/// A header field's edit, mapped from its typed [`FieldAction`].
	Edit { field: Field, text: String },
	/// ⏎ in the Search field.
	Submit,
}

/// The Project Search block's stylesheet: the toolbar, fields, notices,
/// confirmation and results list.
const SEARCH_SHEET: Sheet =
	stencil_ui::sheet!("search.css", "../../../styles/search.css", tokens = "styles/sheets.tokens");

/// Mounted Project Search & Replace block: the window's side of the pane —
/// the hub tickets its search and replace streams carry, the results it
/// shows and its selection. The DOM it draws is [`SearchPane`]'s Document
/// state.
pub struct SearchView {
	id:             u64,
	host:           HostId,
	dir:            PathBuf,
	root:           NodeId,
	results:        Rc<RefCell<Results>>,
	replace_ticket: Option<u64>,
}

impl SearchView {
	/// Whether keyboard focus is anywhere inside this Search pane.
	pub fn holds_focus(&self, ui: &Document) -> bool {
		ui.focused_within(self.root).is_some()
	}

	/// Focuses the Search field.
	pub fn focus(&self, ui: &mut Document) {
		ui.emit(self.root, SearchAction::FocusQuery);
	}

	/// Focuses the Replace field when its row is open, else the Search field.
	pub fn focus_replace(&self, ui: &mut Document) {
		ui.emit(self.root, SearchAction::FocusReplace);
	}
}

impl Results {
	/// Finished searches retain their identity for the rows the list pulls.
	fn pending(&self) -> Option<u64> {
		self.ticket.filter(|_| !self.done)
	}

	/// The question the confirmation asks, while Replace All is confirming.
	fn confirm_message(&self) -> Option<String> {
		self.confirming_replace_all.then(|| {
			format!(
				"Replace {} match{} across {} file{}?",
				self.total_matches,
				if self.total_matches == 1 { "" } else { "es" },
				self.files.len(),
				if self.files.len() == 1 { "" } else { "s" }
			)
		})
	}
}

/// The mounted pane and the virtual renderer share the same search options.
struct PaneProps {
	id:      u64,
	block:   Rc<SearchBlock>,
	results: Rc<RefCell<Results>>,
}

/// The Project Search block's retained DOM: its toolbar (the query, Replace
/// and globs fields and their toggles), its notice line, the Replace All
/// confirmation and the keyed results list.
struct SearchPane;

impl RetainedComponent for SearchPane {
	type Action = SearchAction;
	type Props<'a> = PaneProps;
	type State = PaneProps;

	const SHEET: Option<(&'static str, &'static Sheet)> = Some(("project-search", &SEARCH_SHEET));

	fn mount(doc: &mut Document, parent: NodeId, props: PaneProps) -> (NodeId, PaneProps) {
		let root = doc.create(Tag::Div);
		doc.append(parent, root);
		(root, props)
	}

	fn patch(_doc: &mut Document, _root: NodeId, state: &mut PaneProps, props: PaneProps) {
		*state = props;
	}

	fn render(doc: &mut Document, root: NodeId, state: &mut PaneProps) {
		let active = doc
			.use_context::<super::ActivePane>(root)
			.is_none_or(|pane| pane.id == Some(state.id));
		let block = &state.block;
		let results = state.results.borrow();
		let notice = notice_of(block, &results);
		let confirm = results.confirm_message();
		let empty = if block.query.is_empty() {
			"Enter a search term to find matches across your project."
		} else if results.pending().is_some() {
			"Searching…"
		} else {
			"No matching lines found."
		};
		let case_title = match block.case_mode {
			CaseMode::Smart => "Case: Smart (click for exact case)",
			CaseMode::Sensitive => "Case: Match exact case (click for smart case)",
			CaseMode::Insensitive => "Case: Ignore case (click for exact case)",
		};
		let chevron = if block.replace_open { "▾" } else { "▸" };
		let mut list = None;
		ui!(patch doc, root =>
			<div class="tn-search" role="region" aria-label="Project Search"
				on:keydown={move |doc, ev| on_key(doc, root, ev)}>
				<div class="sr-head" part="toolbar">
					<div class="sr-row">
						<button class="sr-chevron" type="button" title="Toggle Replace"
							aria-label="Toggle Replace"
							on:click={SearchAction::ToggleReplace}>{chevron}</button>
						<SearchField class="sr-grow" data-field="query" host-escape claim-submit mono
							label="Search in project" placeholder="Search in project…"
							value={block.query.as_str()} on:action={Field::Query.forward()}/>
						<div class="sr-toggles" role="group" aria-label="Search options">
							<Button class="sr-toggle" label="Aa" title={case_title}
								on={block.case_mode == CaseMode::Sensitive}
								on:click={SearchAction::ToggleCase}/>
							<Button class="sr-toggle" label="ab" title="Whole Word"
								on={block.whole_word} on:click={SearchAction::ToggleWord}/>
							<Button class="sr-toggle" label=".*" title="Regular Expression"
								on={block.regex} on:click={SearchAction::ToggleRegex}/>
							<Button class="sr-toggle" label="+git"
								title="Include Hidden & Ignored Files"
								on={block.include_hidden || block.include_ignored}
								on:click={SearchAction::ToggleHidden}/>
							<Button class="sr-toggle" label="…" title="Files to Include / Exclude"
								on={block.filters_open} on:click={SearchAction::ToggleFilters}/>
						</div>
					</div>
					<div class="sr-row" class:off={!block.replace_open}>
						<span class="sr-chevron" aria-hidden="true"/>
						<TextField class="sr-grow" data-field="replace" mono label="Replace with"
							placeholder="Replace with… ($1 for regex captures)"
							value={block.replacement.as_str()} on:action={Field::Replace.forward()}/>
						<Button class="sr-btn primary" label="Replace All"
							on:click={SearchAction::ReplaceAll}/>
					</div>
					<div class="sr-glob-row" class:off={!block.filters_open}>
						<span class="sr-glob-label">{"Include"}</span>
						<TextField class="sr-grow" data-field="include" mono label="Include globs"
							placeholder="*.rs, crates/**" value={block.include_globs.as_str()}
							on:action={Field::Include.forward()}/>
						<span class="sr-glob-label">{"Exclude"}</span>
						<TextField class="sr-grow" data-field="exclude" mono label="Exclude globs"
							placeholder="target/**, *.lock" value={block.exclude_globs.as_str()}
							on:action={Field::Exclude.forward()}/>
					</div>
				</div>
				<div class="sr-confirm" class:off={confirm.is_none()}>
					<span>{confirm.as_deref().unwrap_or("")}</span>
					<div class="sr-confirm-actions">
						<Button class="sr-btn danger" label="Confirm Replace"
							on:click={SearchAction::ConfirmReplace}/>
						<Button class="sr-btn" label="Cancel"
							on:click={SearchAction::CancelConfirm}/>
					</div>
				</div>
				<div class="sr-status" class:err={notice.err}>{notice.text.as_str()}</div>
				<div class="sr-body">
					<div ref={&mut list} part="results" role="tree" aria-label="Search Results"/>
					<div class="sr-empty" class:off={!results.files.is_empty()}>{empty}</div>
				</div>
			</div>
		);
		if let Some(list) = list {
			show_results(doc, list, state);
			if active && let Some(index) = results.selected {
				doc.after_layout(list, move |doc| doc.reveal_item(list, index, ScrollBlock::Nearest));
			}
		}
	}

	fn action(
		doc: &mut Document,
		root: NodeId,
		state: &mut PaneProps,
		action: &SearchAction,
	) -> bool {
		let target = match action {
			SearchAction::FocusReplace if state.block.replace_open => "replace",
			SearchAction::FocusInclude if state.block.filters_open => "include",
			SearchAction::FocusQuery | SearchAction::FocusReplace | SearchAction::FocusInclude => {
				"query"
			},
			// While Replace All asks, the window handles Esc to cancel the
			// confirmation.
			SearchAction::Escape if !state.results.borrow().confirming_replace_all => "query",
			// The same key bubbles from the query field to the selected row.
			SearchAction::Submit if state.results.borrow().selected.is_some() => return true,
			SearchAction::Move { down } => {
				state.results.borrow_mut().step(*down);
				return true;
			},
			_ => return false,
		};
		if let Some(input) = header_input(doc, root, target)
			&& doc.focused() != Some(input)
		{
			doc.focus(input);
		}
		true
	}
}

/// The `<input>` of a mounted kit field `root`, through the field's own
/// handle.
fn field_input(doc: &Document, root: NodeId) -> Option<NodeId> {
	if let Some(state) = doc.component_state::<SearchField>(root) {
		return Some(state.field().input);
	}
	doc.component_state::<TextField>(root)
		.map(|state| state.field().input)
}

/// Visible fields in keyboard order. Only focus commands visit the toolbar;
/// no result rows or other panes participate.
fn header_inputs(
	doc: &Document,
	root: NodeId,
) -> impl DoubleEndedIterator<Item = (NodeId, NodeId)> + '_ {
	doc.children(root)
		.iter()
		.find(|&&n| doc.has_class(n, "sr-head"))
		.into_iter()
		.flat_map(|&head| doc.children(head))
		.filter(|&&row| !doc.has_class(row, "off"))
		.flat_map(|&row| doc.children(row))
		.filter_map(|&field| field_input(doc, field).map(|input| (field, input)))
}

fn header_input(doc: &Document, root: NodeId, target: &str) -> Option<NodeId> {
	header_inputs(doc, root).find_map(|(field, input)| {
		(doc
			.attr(field, "data-field")
			.and_then(|v| v.text())
			.as_deref()
			== Some(target))
		.then_some(input)
	})
}

fn next_input(mut inputs: impl Iterator<Item = NodeId>, focused: NodeId) -> Option<NodeId> {
	let first = inputs.next()?;
	if focused != first {
		inputs.find(|&input| input == focused)?;
	}
	Some(inputs.next().unwrap_or(first))
}

/// Keep plain Tab inside the active fields, leaving all other stops native.
fn cycle_inputs(doc: &mut Document, ev: &mut Event) {
	if ev.key != Some(Key::Tab) || ev.mods.primary || ev.mods.secondary || ev.mods.alt {
		return;
	}
	let inputs = header_inputs(doc, ev.current).map(|(_, input)| input);
	let next = if ev.mods.shift {
		next_input(inputs.rev(), ev.target)
	} else {
		next_input(inputs, ev.target)
	};
	if let Some(next) = next {
		doc.focus(next);
		ev.prevent();
		ev.stop();
	}
}

/// Opens or focuses the Project Search & Replace pane (`⇧⌘F` / `⇧⌘H`).
pub fn open(app: &mut Tern, replace_open: bool, seed_query: Option<String>) {
	let id = app.session.open_search(replace_open, seed_query);
	app.render();
	run_search(app, id);
	if let Some(view) = app.stage.registered::<SearchView>(id) {
		if replace_open
			&& app
				.session
				.pane(id)
				.and_then(|p| p.search())
				.is_some_and(|b| !b.query.is_empty())
		{
			view.focus_replace(&mut app.ui);
		} else {
			view.focus(&mut app.ui);
		}
	}
}

/// The Project Search block's stage registration: closing the block ends
/// its search on the file hub.
pub(in crate::view) static FACTORY: Factory = Factory {
	accepts: |_, pane| pane.search().is_some(),
	prepare: None,
	mount:   |mut cx| {
		cx.chrome(Icon::Search, "search");
		let pane = cx.pane;
		let block = pane.search().expect("a search block");
		let host = crate::session::hosts::host_of(pane.id);
		Box::new(mount(cx.ui, cx.slots.body, pane.id, host, pane.dir.path.clone(), block))
	},
	sync:    None,
	detach:  Some(closing),
	focus:   Some(|app, id| {
		super::block::take_keys(app, id, SearchView::holds_focus, SearchView::focus);
	}),
	fit:     None,
	head:    None,
	phone:   None,
};

/// Mounts a Project Search & Replace block view inside `body`.
fn mount(
	ui: &mut Document,
	body: NodeId,
	id: u64,
	host: HostId,
	dir: PathBuf,
	block: &SearchBlock,
) -> SearchView {
	let results = Rc::new(RefCell::new(Results::default()));
	let props = PaneProps { id, block: Rc::new(block.clone()), results: Rc::clone(&results) };
	let root = ui.mount_component::<SearchPane>(body, props);
	ui.on_action::<SearchAction>(root, move |doc, action| {
		let action = action.clone();
		crate::view::defer(doc, move |app| on_action(app, id, action));
		true
	});
	SearchView { id, host, dir, root, results, replace_ticket: None }
}

/// Cancels any active search when search block `id` is closed.
fn closing(app: &mut Tern, id: u64) {
	if let Some(ticket) = app
		.stage
		.registered::<SearchView>(id)
		.and_then(|v| v.results.borrow().pending())
	{
		file::end_search(app, ticket);
	}
}

/// Structured summary of search block `id` (for `view::read`).
pub fn read(app: &Tern, id: u64) -> serde_json::Value {
	let Some(view) = app.stage.registered::<SearchView>(id) else {
		return serde_json::json!({});
	};
	let query = app
		.session
		.pane(id)
		.and_then(|p| p.search())
		.map(|b| b.query.as_str())
		.unwrap_or("");
	let results = view.results.borrow();
	let files: Vec<_> = results
		.files
		.iter()
		.map(|f| {
			serde_json::json!({
				"path": f.path,
				"lines": f.lines.len(),
			})
		})
		.collect();
	serde_json::json!({
		"query": query,
		"matches": results.total_matches,
		"files": files,
	})
}

impl Field {
	/// Only the query owns submit and Escape. Other fields forward edits alone.
	fn forward(self) -> impl Fn(&mut Document, NodeId, &FieldAction) -> bool {
		move |doc, node, action| {
			let mapped = match action {
				FieldAction::Input(text) => SearchAction::Edit { field: self, text: text.clone() },
				FieldAction::Submit(_) if self == Self::Query => SearchAction::Submit,
				FieldAction::Escape if self == Self::Query => SearchAction::Escape,
				_ => return false,
			};
			doc.emit(node, mapped);
			true
		}
	}
}

/// A block action [`SearchPane`] did not consume: the window's toolbar, the
/// fields' edits and the row buttons.
fn on_action(app: &mut Tern, id: u64, action: SearchAction) {
	match action {
		SearchAction::Edit { field, text } => {
			let Some(block) = app.session.pane_mut(id).and_then(|p| p.search_mut()) else {
				return;
			};
			match field {
				Field::Query => block.query = text,
				Field::Replace => block.replacement = text,
				Field::Include => block.include_globs = text,
				Field::Exclude => block.exclude_globs = text,
			}
			if field == Field::Replace {
				let block = block.clone();
				patch_options(app, id, block);
			} else {
				run_search(app, id);
			}
		},
		SearchAction::Submit => run_search(app, id),
		SearchAction::ToggleReplace => toggle_replace(app, id),
		SearchAction::ToggleCase => toggle_case(app, id),
		SearchAction::ToggleWord => toggle_word(app, id),
		SearchAction::ToggleRegex => toggle_regex(app, id),
		SearchAction::ToggleHidden => toggle_hidden(app, id),
		SearchAction::ToggleFilters => toggle_filters(app, id),
		SearchAction::ReplaceAll => ask_replace_all(app, id),
		SearchAction::ConfirmReplace => confirm_replace_all(app, id),
		SearchAction::CancelConfirm => cancel_confirm(app, id),
		SearchAction::Escape => cancel_confirm(app, id),
		SearchAction::Move { .. }
		| SearchAction::FocusQuery
		| SearchAction::FocusReplace
		| SearchAction::FocusInclude => {},
		SearchAction::Row { key, action } => act(app, id, key, action),
	}
}

/// Changes block `id`'s options with `f`, dropping any pending confirmation.
fn option<T>(app: &mut Tern, id: u64, f: impl FnOnce(&mut SearchBlock) -> T) -> Option<T> {
	let value = f(app.session.pane_mut(id).and_then(|p| p.search_mut())?);
	if let Some(view) = app.stage.registered::<SearchView>(id) {
		view.results.borrow_mut().confirming_replace_all = false;
	}
	Some(value)
}

fn toggle_replace(app: &mut Tern, id: u64) {
	let Some(block) = option(app, id, |block| {
		block.replace_open = !block.replace_open;
		block.clone()
	}) else {
		return;
	};
	let opened = block.replace_open;
	patch_options(app, id, block);
	if opened && let Some(view) = app.stage.registered::<SearchView>(id) {
		view.focus_replace(&mut app.ui);
	}
}

fn toggle_case(app: &mut Tern, id: u64) {
	option(app, id, |block| {
		block.case_mode = match block.case_mode {
			CaseMode::Sensitive => CaseMode::Smart,
			CaseMode::Smart | CaseMode::Insensitive => CaseMode::Sensitive,
		};
	});
	run_search(app, id);
}

fn toggle_word(app: &mut Tern, id: u64) {
	option(app, id, |block| block.whole_word = !block.whole_word);
	run_search(app, id);
}

fn toggle_regex(app: &mut Tern, id: u64) {
	option(app, id, |block| block.regex = !block.regex);
	run_search(app, id);
}

fn toggle_hidden(app: &mut Tern, id: u64) {
	option(app, id, |block| {
		let next = !(block.include_hidden || block.include_ignored);
		block.include_hidden = next;
		block.include_ignored = next;
	});
	run_search(app, id);
}

fn toggle_filters(app: &mut Tern, id: u64) {
	let Some(block) = option(app, id, |block| {
		block.filters_open = !block.filters_open;
		block.clone()
	}) else {
		return;
	};
	let opened = block.filters_open;
	patch_options(app, id, block);
	if opened && let Some(view) = app.stage.registered::<SearchView>(id) {
		app.ui.emit(view.root, SearchAction::FocusInclude);
	}
}

/// Starts a new streaming search for search block `id`.
pub fn run_search(app: &mut Tern, id: u64) {
	let Some(block) = app.session.pane(id).and_then(|p| p.search()).cloned() else {
		return;
	};
	let Some(view) = app.stage.registered::<SearchView>(id) else {
		return;
	};
	let old = view.results.borrow().pending();
	let target = (!block.query.is_empty()).then(|| (view.host, view.dir.clone()));
	let results = Rc::clone(&view.results);
	if let Some(ticket) = old {
		file::end_search(app, ticket);
	}
	let ticket = target
		.map(|(host, dir)| file::search_with_options(app, host, &dir, &block.query, block.options()));
	*results.borrow_mut() = Results { ticket, ..Results::default() };
	patch_options(app, id, block);
}

/// Receives a streaming batch of search results from the file hub.
///
/// Takes the batch only if `ticket` belongs to a mounted Search pane.
/// Otherwise the same files pass on to the palette.
pub(super) fn found(
	app: &mut Tern,
	ticket: u64,
	root: &str,
	files: &mut Vec<SearchFile>,
	done: bool,
	capped: bool,
) -> bool {
	let Some(view) = app
		.stage
		.registered_views::<SearchView>()
		.find(|v| v.results.borrow().pending() == Some(ticket))
	else {
		return false;
	};
	let mut results = view.results.borrow_mut();
	results.root.get_or_insert_with(|| PathBuf::from(root));
	results.files.reserve(files.len());
	for file in files.drain(..) {
		results.push(file);
	}
	if done {
		results.done = true;
		results.capped = capped;
	}
	app.ui.invalidate(view.root);
	true
}

/// Receives a completion summary for a project replace request.
pub(super) fn replaced(
	app: &mut Tern,
	ticket: u64,
	files_changed: u32,
	replacements: u32,
	open_buffers_updated: u32,
	errors: Vec<ReplaceError>,
) -> bool {
	let owner = app
		.stage
		.registered_views::<SearchView>()
		.find(|v| v.replace_ticket == Some(ticket))
		.map(|v| v.id);
	let Some(id) = owner else {
		return false;
	};
	if let Some(view) = app.stage.registered_mut::<SearchView>(id) {
		view.replace_ticket = None;
	}
	let detail = if open_buffers_updated > 0 {
		format!(
			"{open_buffers_updated} open buffer{} updated (undoable with ⌘Z)",
			if open_buffers_updated == 1 { "" } else { "s" }
		)
	} else {
		String::new()
	};
	if errors.is_empty() {
		stencil_kit::toast(
			&mut app.ui,
			&format!(
				"Replaced {replacements} match{} in {files_changed} file{}",
				if replacements == 1 { "" } else { "es" },
				if files_changed == 1 { "" } else { "s" }
			),
			&detail,
		);
	} else {
		stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Warning,
			&format!("Replaced {replacements} matches ({} errors)", errors.len()),
			&errors[0].message,
		);
	}
	// Re-run search to reflect updated files.
	run_search(app, id);
	true
}

/// Handles a failed search or replace request owned by a Search pane.
pub(super) fn failed(app: &mut Tern, ticket: u64, error: &crate::files::wire::Error) -> bool {
	let owner = app
		.stage
		.registered_views::<SearchView>()
		.find(|v| v.results.borrow().pending() == Some(ticket) || v.replace_ticket == Some(ticket))
		.map(|v| v.id);
	let Some(id) = owner else {
		return false;
	};
	if let Some(view) = app.stage.registered_mut::<SearchView>(id) {
		let mut results = view.results.borrow_mut();
		if results.pending() == Some(ticket) {
			results.done = true;
		}
		if view.replace_ticket == Some(ticket) {
			view.replace_ticket = None;
		}
		results.error = Some(error.to_string());
		app.ui.invalidate(view.root);
	}
	true
}

/// The block's notice line: its error, its progress, or its tally.
fn notice_of(block: &SearchBlock, view: &Results) -> Status {
	let query = block.query.as_str();
	let (text, err) = if let Some(err) = &view.error {
		(err.clone(), true)
	} else if query.is_empty() {
		(String::from("Type to search across project files"), false)
	} else if view.pending().is_some() {
		(format!("Searching… {} matches in {} files", view.total_matches, view.files.len()), false)
	} else if view.files.is_empty() {
		(format!("No results for \"{query}\""), false)
	} else if view.capped {
		(
			format!(
				"Showing first {} matches ({} lines) in {} files (capped)",
				view.total_matches,
				view.total_lines,
				view.files.len()
			),
			false,
		)
	} else {
		(
			format!(
				"{} match{} in {} file{}",
				view.total_matches,
				if view.total_matches == 1 { "" } else { "es" },
				view.files.len(),
				if view.files.len() == 1 { "" } else { "s" }
			),
			false,
		)
	};
	Status { text, err }
}

/// Only option edits patch the fields. Stream updates invalidate the mounted
/// pane without replacing its options or copying any results.
fn patch_options(app: &mut Tern, id: u64, block: SearchBlock) {
	if let Some(view) = app.stage.registered::<SearchView>(id) {
		let props = PaneProps { id, block: Rc::new(block), results: Rc::clone(&view.results) };
		app.ui.patch_component::<SearchPane>(view.root, props);
	}
}

impl Results {
	fn push(&mut self, file: SearchFile) {
		let matches = file
			.lines
			.iter()
			.map(|line| line.ranges.len().max(1))
			.sum::<usize>();
		self.total_matches += matches;
		self.total_lines += file.lines.len();
		let i = self.files.len();
		self
			.files
			.push(ResultFile { path: file.path, collapsed: false, matches, lines: file.lines });
		self.index_file(i);
	}

	fn index_file(&mut self, file: usize) {
		self.index.push(At::File(file));
		let group = &self.files[file];
		if group.collapsed {
			return;
		}
		for (line, hit) in group.lines.iter().enumerate() {
			self
				.index
				.extend((0..hit.before.len()).map(|at| At::Context { file, line, after: false, at }));
			self.index.push(At::Hit { file, line });
			self
				.index
				.extend((0..hit.after.len()).map(|at| At::Context { file, line, after: true, at }));
		}
	}

	/// A fold or dismissal changes only the index from this file on. Keep
	/// the selected key, falling back to the same selectable position.
	fn edit(&mut self, file: usize, edit: impl FnOnce(&mut Self)) {
		let selected = self
			.selected
			.map(|i| (self.key(i), self.selectable().take_while(|&j| j < i).count()));
		let first = self
			.index
			.iter()
			.position(|&at| at == At::File(file))
			.expect("indexed file");
		edit(self);
		self.index.truncate(first);
		for i in file..self.files.len() {
			self.index_file(i);
		}
		self.selected = selected.and_then(|(key, position)| {
			self.find(key).or_else(|| {
				self
					.selectable()
					.nth(position)
					.or_else(|| self.selectable().next_back())
			})
		});
	}

	fn selectable(&self) -> impl DoubleEndedIterator<Item = usize> + '_ {
		(0..self.index.len()).filter(|&i| !matches!(self.index[i], At::Context { .. }))
	}

	fn step(&mut self, down: bool) {
		let selectable = |&i: &usize| !matches!(self.index[i], At::Context { .. });
		let next = match self.selected {
			None => self.selectable().next(),
			Some(i) if down => (i + 1..self.index.len()).find(selectable),
			Some(i) => (0..i).rfind(selectable),
		};
		self.selected = next.or(self.selected);
	}

	fn key(&self, index: usize) -> u64 {
		match self.index[index] {
			At::File(file) => stencil_hash::hash(("file", &self.files[file].path)),
			At::Hit { file, line } => {
				let group = &self.files[file];
				stencil_hash::hash(("hit", &group.path, group.lines[line].number))
			},
			At::Context { file, line, after, at } => {
				let group = &self.files[file];
				stencil_hash::hash(("ctx", &group.path, group.lines[line].number, after, at))
			},
		}
	}

	fn find(&self, key: u64) -> Option<usize> {
		self.selectable().find(|&i| self.key(i) == key)
	}

	fn row(&self, index: usize) -> Row<'_> {
		match self.index[index] {
			At::File(file) => Row::File(&self.files[file]),
			At::Hit { file, line } => Row::Hit(&self.files[file].lines[line]),
			At::Context { file, line, after, at } => {
				let hit = &self.files[file].lines[line];
				Row::Context(if after {
					&hit.after[at]
				} else {
					&hit.before[at]
				})
			},
		}
	}

	/// Identity comes from the path and line. A new search owns immutable
	/// line contents; only the replacement and selection can change a hit.
	fn items(&self, block: &SearchBlock) -> impl Iterator<Item = (u64, u64)> + '_ {
		let replace = block.replace_open;
		let preview = replace.then(|| {
			stencil_hash::hash((
				&block.query,
				&block.replacement,
				block.case_mode,
				block.regex,
				block.whole_word,
			))
		});
		let hit = stencil_hash::hash((self.ticket, preview));
		self.index.iter().enumerate().map(move |(i, at)| {
			let selected = self.selected == Some(i);
			let content = match *at {
				At::File(file) => {
					let group = &self.files[file];
					stencil_hash::hash((group.collapsed, group.matches, replace, selected))
				},
				At::Hit { .. } => stencil_hash::hash((hit, selected)),
				At::Context { .. } => self.ticket.unwrap_or_default(),
			};
			(self.key(i), content)
		})
	}
}

/// A hit's text in runs, each with its class: matches marked, or while
/// Replace shows each match struck through and followed by what replaces it.
fn snippet<'a>(
	line: &'a SearchLine,
	block: &SearchBlock,
	preview: Option<&search::SearchOptions>,
) -> Vec<(&'static str, Cow<'a, str>)> {
	let text = line.text.as_str();
	let mut runs = Vec::new();
	let mut cursor = 0usize;
	let previews = preview.map_or_else(Vec::new, |options| {
		preview_line_replacements(text, &block.query, &block.replacement, options)
	});
	if previews.is_empty() {
		for r in &line.ranges {
			let s = (r.start as usize).min(text.len());
			let e = (r.end as usize).min(text.len()).max(s);
			plain(&mut runs, text, cursor, s);
			if e > s {
				runs.push(("sr-mark", Cow::Borrowed(&text[s..e])));
			}
			cursor = e;
		}
	} else {
		for (range, expanded) in previews {
			let s = (range.start as usize).min(text.len());
			let e = (range.end as usize).min(text.len()).max(s);
			plain(&mut runs, text, cursor, s);
			runs.push(("sr-del", Cow::Borrowed(&text[s..e])));
			if !expanded.is_empty() {
				runs.push(("sr-ins", Cow::Owned(expanded)));
			}
			cursor = e;
		}
	}
	plain(&mut runs, text, cursor, text.len());
	runs
}

/// The unmarked run of `text` from `from` to `to`, if any.
fn plain<'a>(runs: &mut Vec<(&'static str, Cow<'a, str>)>, text: &'a str, from: usize, to: usize) {
	if to > from {
		runs.push(("", Cow::Borrowed(&text[from..to])));
	}
}

/// The icon of a file row.
fn file_icon(path: &str) -> Icon {
	stencil_code::Kind::guess(Path::new(path)).icon().into()
}

/// Pull visible rows directly from the stream shared with the pane.
fn show_results(ui: &mut Document, list: NodeId, pane: &PaneProps) {
	let rows = pane.results.borrow();
	let data = Rc::clone(&pane.results);
	let block = Rc::clone(&pane.block);
	let selected = rows.selected;
	let preview = (block.replace_open && !rows.index.is_empty()).then(|| block.options());
	ui!(patch ui, list =>
		<VirtualList selection={ItemSelection::Widget}
			rows={rows.items(&pane.block)}
			estimate={|index, _| match rows.index[index] {
				At::File(_) => 26.0,
				At::Hit { .. } => 24.0,
				At::Context { .. } => 19.0,
			}}>
			|index, key| match data.borrow().row(index) {
				Row::File(file) => <div class="sr-file" class:on={selected == Some(index)} role="treeitem"
					aria-selected={if selected == Some(index) { "true" } else { "false" }}
					on:click={move |doc, ev| clicked(doc, ev, key)}>
					<span>{if file.collapsed { "▸" } else { "▾" }}</span>
					<span class="sr-file-icon" aria-hidden="true"><i:{file_icon(&file.path)}/></span>
					<span class="sr-file-path">{file.path.as_str()}</span>
					<span class="sr-count">{file.matches}</span>
					<span class="sr-row-actions">
						if block.replace_open {
							<button class="sr-mini-btn" type="button" title="Replace all matches in this file"
								on:click={move |doc, ev| row_button(doc, ev, key, RowAction::Replace)}>"Replace"</button>
						}
						<button class="sr-mini-btn" type="button" title="Dismiss file from results"
							on:click={move |doc, ev| row_button(doc, ev, key, RowAction::Dismiss)}>"×"</button>
					</span>
				</div>,
				Row::Hit(line) => <div class="sr-hit" class:on={selected == Some(index)} role="treeitem"
					aria-selected={if selected == Some(index) { "true" } else { "false" }}
					on:click={move |doc, ev| clicked(doc, ev, key)}>
					<span class="sr-lno">{line.number}</span>
					<span class="sr-code">
						for (run, (class, text)) in snippet(line, &block, preview.as_ref()).into_iter().enumerate(), key = run {
							<span class={class}>{text}</span>
						}
					</span>
					<span class="sr-row-actions">
						if block.replace_open {
							<button class="sr-mini-btn" type="button" title="Replace matches on this line"
								on:click={move |doc, ev| row_button(doc, ev, key, RowAction::Replace)}>"Replace"</button>
						}
						<button class="sr-mini-btn" type="button" title="Dismiss match"
							on:click={move |doc, ev| row_button(doc, ev, key, RowAction::Dismiss)}>"×"</button>
					</span>
				</div>,
				Row::Context(line) => <div class="sr-ctx">
					<span class="sr-lno">{line.number}</span>
					<span class="sr-code">{line.text.as_str()}</span>
				</div>,
			}
		</VirtualList>
	);
}

/// A click on row `key`: ⌘ or ⌥ opens a hit beside.
fn clicked(doc: &mut Document, ev: &mut Event, key: u64) {
	let split = ev.mods.primary || ev.mods.alt;
	doc.emit(ev.current, SearchAction::Row { key, action: RowAction::Open { split } });
}

/// A row's mini button: acts on its row without the row's own click.
fn row_button(doc: &mut Document, ev: &mut Event, key: u64, action: RowAction) {
	ev.stop();
	doc.emit(ev.current, SearchAction::Row { key, action });
}

fn act(app: &mut Tern, id: u64, key: u64, action: RowAction) {
	let Some(view) = app.stage.registered::<SearchView>(id) else {
		return;
	};
	let at = {
		let results = view.results.borrow();
		let Some(i) = results.find(key) else {
			return;
		};
		results.index[i]
	};
	match (action, at) {
		(RowAction::Open { .. }, At::File(file)) => {
			view.results.borrow_mut().edit(file, |results| {
				let group = &mut results.files[file];
				group.collapsed = !group.collapsed;
			});
			app.ui.invalidate(view.root);
		},
		(RowAction::Open { split }, At::Hit { file, line }) => open_hit(app, id, file, line, split),
		(RowAction::Replace, At::File(file)) => replace_in_file(app, id, file),
		(RowAction::Replace, At::Hit { file, line }) => replace_line(app, id, file, line),
		(RowAction::Dismiss, At::File(file)) => {
			view.results.borrow_mut().edit(file, |results| {
				let removed = results.files.remove(file);
				results.total_lines -= removed.lines.len();
				results.total_matches -= removed.matches;
			});
			app.ui.invalidate(view.root);
		},
		(RowAction::Dismiss, At::Hit { file, line }) => {
			view.results.borrow_mut().edit(file, |results| {
				let group = &mut results.files[file];
				let removed = group.lines.remove(line).ranges.len().max(1);
				group.matches -= removed;
				results.total_lines -= 1;
				results.total_matches -= removed;
				if group.lines.is_empty() {
					results.files.remove(file);
				}
			});
			app.ui.invalidate(view.root);
		},
		(_, At::Context { .. }) => {},
	}
}

fn open_hit(app: &mut Tern, id: u64, file_idx: usize, line_idx: usize, split: bool) {
	let target = app.stage.registered::<SearchView>(id).and_then(|view| {
		let results = view.results.borrow();
		let root = results.root.as_deref().unwrap_or(&view.dir);
		let file = results.files.get(file_idx)?;
		let line = file.lines.get(line_idx)?;
		let path = stencil_files::proto::join(root, file.path.as_bytes());
		Some((view.host, path, line.number, line.column))
	});
	let Some((host, path, line, col)) = target else {
		return;
	};
	let how = if split { Where::Beside } else { Where::Default };
	let open = Open { file: FileRef { host, path }, line: Some(line), col: Some(col), how };
	file::open_from(app, open, crate::plugins::Origin::Palette);
}

fn replace_line(app: &mut Tern, id: u64, file_idx: usize, line_idx: usize) {
	let Some(block) = app.session.pane(id).and_then(|p| p.search()).cloned() else {
		return;
	};
	if block.query.is_empty() {
		return;
	}
	let Some((host, dir, target)) = app.stage.registered::<SearchView>(id).and_then(|v| {
		let results = v.results.borrow();
		let f = results.files.get(file_idx)?;
		let l = f.lines.get(line_idx)?;
		let dir = results.root.as_ref().unwrap_or(&v.dir).clone();
		Some((v.host, dir, ReplaceTarget {
			path:   f.path.clone(),
			filter: ReplaceFilter::Lines(vec![l.number]),
		}))
	}) else {
		return;
	};
	let ticket =
		file::replace(app, host, &dir, &block.query, &block.replacement, block.options(), vec![
			target,
		]);
	if let Some(view) = app.stage.registered_mut::<SearchView>(id) {
		view.replace_ticket = Some(ticket);
	}
}

fn replace_in_file(app: &mut Tern, id: u64, file_idx: usize) {
	let Some(block) = app.session.pane(id).and_then(|p| p.search()).cloned() else {
		return;
	};
	if block.query.is_empty() {
		return;
	}
	let Some((host, dir, target)) = app.stage.registered::<SearchView>(id).and_then(|v| {
		let results = v.results.borrow();
		let f = results.files.get(file_idx)?;
		let dir = results.root.as_ref().unwrap_or(&v.dir).clone();
		let lines: Vec<u32> = f.lines.iter().map(|l| l.number).collect();
		Some((v.host, dir, ReplaceTarget {
			path:   f.path.clone(),
			filter: ReplaceFilter::Lines(lines),
		}))
	}) else {
		return;
	};
	let ticket =
		file::replace(app, host, &dir, &block.query, &block.replacement, block.options(), vec![
			target,
		]);
	if let Some(view) = app.stage.registered_mut::<SearchView>(id) {
		view.replace_ticket = Some(ticket);
	}
}

fn ask_replace_all(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.registered::<SearchView>(id) {
		let mut results = view.results.borrow_mut();
		if !results.files.is_empty() {
			results.confirming_replace_all = true;
			app.ui.invalidate(view.root);
		}
	}
}

fn cancel_confirm(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.registered::<SearchView>(id) {
		view.results.borrow_mut().confirming_replace_all = false;
		app.ui.invalidate(view.root);
	}
}

fn confirm_replace_all(app: &mut Tern, id: u64) {
	let Some(block) = app.session.pane(id).and_then(|p| p.search()).cloned() else {
		return;
	};
	if block.query.is_empty() {
		return;
	}
	let Some((host, dir, targets)) = app.stage.registered::<SearchView>(id).map(|v| {
		let results = v.results.borrow();
		let dir = results.root.as_ref().unwrap_or(&v.dir).clone();
		// Target only non-dismissed files & lines when results are complete,
		// or all matching project files if results were capped.
		let targets = if results.capped {
			Vec::new()
		} else {
			results
				.files
				.iter()
				.map(|f| ReplaceTarget {
					path:   f.path.clone(),
					filter: ReplaceFilter::Lines(f.lines.iter().map(|l| l.number).collect()),
				})
				.collect()
		};
		(v.host, dir, targets)
	}) else {
		return;
	};
	cancel_confirm(app, id);
	let ticket =
		file::replace(app, host, &dir, &block.query, &block.replacement, block.options(), targets);
	if let Some(view) = app.stage.registered_mut::<SearchView>(id) {
		view.replace_ticket = Some(ticket);
	}
}

fn on_key(doc: &mut Document, root: NodeId, ev: &mut Event) {
	let Some(key) = ev.key else {
		return;
	};
	match key {
		Key::Tab => cycle_inputs(doc, ev),
		Key::Down | Key::Up => {
			if !doc
				.component_state::<SearchPane>(root)
				.is_some_and(|pane| !pane.results.borrow().index.is_empty())
			{
				return;
			}
			doc.emit(root, SearchAction::Move { down: matches!(key, Key::Down) });
			ev.stop();
		},
		Key::Enter => {
			let selected = doc.component_state::<SearchPane>(root).and_then(|pane| {
				let results = pane.results.borrow();
				results.selected.map(|i| results.key(i))
			});
			if let Some(key) = selected {
				let split = ev.mods.primary || ev.mods.alt;
				doc.emit(root, SearchAction::Row { key, action: RowAction::Open { split } });
				ev.prevent();
				ev.stop();
			}
		},
		Key::Escape => {
			if doc.focused() == header_input(doc, root, "query")
				&& !doc
					.component_state::<SearchPane>(root)
					.is_some_and(|pane| pane.results.borrow().confirming_replace_all)
			{
				return;
			}
			doc.emit(root, SearchAction::Escape);
			ev.stop();
		},
		_ => {},
	}
}
