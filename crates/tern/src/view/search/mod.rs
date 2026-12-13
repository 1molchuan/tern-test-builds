//! Persistent Project Search & Replace pane (`Body::Search`).
//!
//! Opened with `⇧⌘F` (Search) or `⇧⌘H` (Replace). Supports regex, smart/exact
//! case, whole-word, include/exclude globs, hidden/ignored toggles, streaming
//! grouped results by file, inline replace diff previews (old match struck
//! through → replacement highlighted), dismissing individual matches or files,
//! Replace Match / Replace in File / Replace All (with confirmation and summary
//! toast, undoable for open files), and full keyboard navigation.

use std::path::{Path, PathBuf};

use stencil_files::search::{
	self, CaseMode, File as SearchFile, Line as SearchLine, ReplaceFilter, preview_line_replacements,
};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, Key, NodeId, ScrollBlock, Ui, ui};

use super::{
	Tern,
	file::{self, FileRef, Open, Where},
};
use crate::{
	files::wire::{ReplaceError, ReplaceTarget},
	session::{hosts::HostId, search::SearchBlock},
};

/// Maximum number of individual match lines mounted in the DOM at once so huge
/// searches stay fast while Replace All still covers every matching file.
const MAX_RENDERED_LINES: usize = 1500;

/// One file group in the search pane's results.
struct ResultFile {
	path:      String,
	collapsed: bool,
	lines:     Vec<SearchLine>,
}

/// One keyboard-navigable row in the results list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowKind {
	File(usize),
	Hit { file: usize, line: usize },
}

struct RowRef {
	kind: RowKind,
	node: NodeId,
}

/// Mounted Project Search & Replace block view.
pub struct SearchView {
	id:                     u64,
	host:                   HostId,
	dir:                    PathBuf,
	root:                   NodeId,
	query_input:            NodeId,
	replace_toggle:         NodeId,
	replace_row:            NodeId,
	replace_input:          NodeId,
	filters_row:            NodeId,
	include_input:          NodeId,
	exclude_input:          NodeId,
	btn_case:               NodeId,
	btn_word:               NodeId,
	btn_regex:              NodeId,
	btn_hidden:             NodeId,
	btn_filters:            NodeId,
	confirm_bar:            NodeId,
	confirm_label:          NodeId,
	status_el:              NodeId,
	results_el:             NodeId,
	empty_el:               NodeId,
	search_root:            Option<String>,
	ticket:                 Option<u64>,
	replace_ticket:         Option<u64>,
	files:                  Vec<ResultFile>,
	total_lines:            usize,
	total_matches:          usize,
	capped:                 bool,
	error:                  Option<String>,
	confirming_replace_all: bool,
	rows:                   Vec<RowRef>,
	selected:               Option<usize>,
}

impl SearchView {
	/// Whether keyboard focus is anywhere inside this Search pane.
	pub fn holds_focus(&self, ui: &Ui<Tern>) -> bool {
		ui.focused()
			.is_some_and(|f| f == self.root || ui.ancestors(f).any(|a| a == self.root))
	}

	/// Focuses the Search input (or Replace input if requested).
	pub fn focus(&self, ui: &mut Ui<Tern>) {
		ui.focus(self.query_input);
	}

	/// Focuses the Replace input when expanded, else the Search input.
	pub fn focus_replace(&self, ui: &mut Ui<Tern>) {
		ui.focus(self.replace_input);
	}

	/// Syncs toolbar toggle classes, collapsible rows, and input values from
	/// `block`.
	fn sync_controls(&self, ui: &mut Ui<Tern>, block: &SearchBlock) {
		ui.toggle_class(self.replace_row, "off", !block.replace_open);
		ui.toggle_class(self.filters_row, "off", !block.filters_open);
		ui.toggle_class(self.btn_case, "on", block.case_mode == CaseMode::Sensitive);
		ui.toggle_class(self.btn_word, "on", block.whole_word);
		ui.toggle_class(self.btn_regex, "on", block.regex);
		ui.toggle_class(self.btn_hidden, "on", block.include_hidden || block.include_ignored);
		ui.toggle_class(self.btn_filters, "on", block.filters_open);
		ui.set_text(self.replace_toggle, if block.replace_open { "▾" } else { "▸" });
		let case_title = match block.case_mode {
			CaseMode::Smart => "Case: Smart (click for exact case)",
			CaseMode::Sensitive => "Case: Match exact case (click for smart case)",
			CaseMode::Insensitive => "Case: Ignore case (click for exact case)",
		};
		ui.set_attr(self.btn_case, "title", case_title);
	}
}

/// Opens or focuses the Project Search & Replace pane (`⇧⌘F` / `⇧⌘H`).
pub fn open(app: &mut Tern, replace_open: bool, seed_query: Option<String>) {
	let id = app.session.open_search(replace_open, seed_query.clone());
	app.render();
	if let Some(block) = app.session.pane(id).and_then(|p| p.search()).cloned() {
		if let Some(view) = app.stage.search_mut(id) {
			if let Some(q) = seed_query.filter(|q| !q.is_empty()) {
				app.ui.set_input_value(view.query_input, &q);
			}
			view.sync_controls(&mut app.ui, &block);
			if replace_open && !block.query.is_empty() {
				view.focus_replace(&mut app.ui);
			} else {
				view.focus(&mut app.ui);
			}
		}
		if !block.query.is_empty() {
			run_search(app, id);
		}
	}
}

/// Mounts a Project Search & Replace block view inside `body`.
pub fn mount(
	ui: &mut Ui<Tern>,
	body: NodeId,
	id: u64,
	host: HostId,
	dir: PathBuf,
	block: &SearchBlock,
) -> SearchView {
	let r = ui!(ui, body =>
		<div class="tn-search" role="region" aria-label="Project Search"
			on:keydown={move |app: &mut Tern, ev: &mut Event| on_key(app, id, ev)}>
			<div class="sr-head">
				<div class="sr-row">
					<button ref=replace_toggle class="sr-chevron" type="button"
						title="Toggle Replace" aria-label="Toggle Replace"
						on:click={move |app: &mut Tern, _| toggle_replace(app, id)}>
						{if block.replace_open { "▾" } else { "▸" }}
					</button>
					<label class="sr-field">
						<i:search/>
						<input ref=query_input class="sr-input" type="search"
							placeholder="Search in project…" aria-label="Search in project"
							spellcheck="false" autocapitalize="off" autocomplete="off"
							on:input={move |app: &mut Tern, _| on_query_input(app, id)}/>
					</label>
					<div class="sr-toggles">
						<button ref=btn_case class="sr-toggle" type="button"
							title="Match Case"
							on:click={move |app: &mut Tern, _| toggle_case(app, id)}>
							{"Aa"}
						</button>
						<button ref=btn_word class="sr-toggle" type="button"
							title="Whole Word"
							on:click={move |app: &mut Tern, _| toggle_word(app, id)}>
							{"ab"}
						</button>
						<button ref=btn_regex class="sr-toggle" type="button"
							title="Regular Expression"
							on:click={move |app: &mut Tern, _| toggle_regex(app, id)}>
							{".*"}
						</button>
						<button ref=btn_hidden class="sr-toggle" type="button"
							title="Include Hidden & Ignored Files"
							on:click={move |app: &mut Tern, _| toggle_hidden(app, id)}>
							{"+git"}
						</button>
						<button ref=btn_filters class="sr-toggle" type="button"
							title="Files to Include / Exclude"
							on:click={move |app: &mut Tern, _| toggle_filters(app, id)}>
							{"…"}
						</button>
					</div>
				</div>
				<div ref=replace_row class="sr-row">
					<span class="sr-chevron" aria-hidden="true"/>
					<label class="sr-field">
						<input ref=replace_input class="sr-input" type="text"
							placeholder="Replace with… ($1 for regex captures)"
							aria-label="Replace with"
							spellcheck="false" autocapitalize="off" autocomplete="off"
							on:input={move |app: &mut Tern, _| on_replace_input(app, id)}/>
					</label>
					<button class="sr-btn primary" type="button"
						on:click={move |app: &mut Tern, _| ask_replace_all(app, id)}>
						{"Replace All"}
					</button>
				</div>
				<div ref=filters_row class="sr-glob-row">
					<span class="sr-glob-label">{"Include"}</span>
					<label class="sr-field">
						<input ref=include_input class="sr-input" type="text"
							placeholder="*.rs, crates/**" aria-label="Include globs"
							spellcheck="false" autocapitalize="off" autocomplete="off"
							on:input={move |app: &mut Tern, _| on_globs_input(app, id)}/>
					</label>
					<span class="sr-glob-label">{"Exclude"}</span>
					<label class="sr-field">
						<input ref=exclude_input class="sr-input" type="text"
							placeholder="target/**, *.lock" aria-label="Exclude globs"
							spellcheck="false" autocapitalize="off" autocomplete="off"
							on:input={move |app: &mut Tern, _| on_globs_input(app, id)}/>
					</label>
				</div>
			</div>
			<div ref=confirm_bar class="sr-confirm off">
				<span ref=confirm_label/>
				<div class="sr-confirm-actions">
					<button class="sr-btn danger" type="button"
						on:click={move |app: &mut Tern, _| confirm_replace_all(app, id)}>
						{"Confirm Replace"}
					</button>
					<button class="sr-btn" type="button"
						on:click={move |app: &mut Tern, _| cancel_confirm(app, id)}>
						{"Cancel"}
					</button>
				</div>
			</div>
			<div ref=status_el class="sr-status">
				{"Type to search across project files"}
			</div>
			<div class="sr-body">
				<div ref=results_el role="tree" aria-label="Search Results"/>
				<div ref=empty_el class="sr-empty">
					{"Enter a search term to find matches across your project."}
				</div>
			</div>
		</div>
	);
	ui.set_input_value(r.query_input, &block.query);
	ui.set_input_value(r.replace_input, &block.replacement);
	ui.set_input_value(r.include_input, &block.include_globs);
	ui.set_input_value(r.exclude_input, &block.exclude_globs);

	let view = SearchView {
		id,
		host,
		dir,
		root: r.root,
		query_input: r.query_input,
		replace_toggle: r.replace_toggle,
		replace_row: r.replace_row,
		replace_input: r.replace_input,
		filters_row: r.filters_row,
		include_input: r.include_input,
		exclude_input: r.exclude_input,
		btn_case: r.btn_case,
		btn_word: r.btn_word,
		btn_regex: r.btn_regex,
		btn_hidden: r.btn_hidden,
		btn_filters: r.btn_filters,
		confirm_bar: r.confirm_bar,
		confirm_label: r.confirm_label,
		status_el: r.status_el,
		results_el: r.results_el,
		empty_el: r.empty_el,
		search_root: None,
		ticket: None,
		replace_ticket: None,
		files: Vec::new(),
		total_lines: 0,
		total_matches: 0,
		capped: false,
		error: None,
		confirming_replace_all: false,
		rows: Vec::new(),
		selected: None,
	};
	view.sync_controls(ui, block);
	view
}

/// Cancels any active search when search block `id` is closed.
pub fn closing(app: &mut Tern, id: u64) {
	if let Some(ticket) = app.stage.search(id).and_then(|v| v.ticket) {
		file::end_search(app, ticket);
	}
}

/// Structured summary of search block `id` (for `view::read`).
pub fn read(app: &Tern, id: u64) -> serde_json::Value {
	let Some(view) = app.stage.search(id) else {
		return serde_json::json!({});
	};
	let query = app
		.session
		.pane(id)
		.and_then(|p| p.search())
		.map(|b| b.query.as_str())
		.unwrap_or("");
	let files: Vec<_> = view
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
		"matches": view.total_matches,
		"files": files,
	})
}

fn on_query_input(app: &mut Tern, id: u64) {
	let Some(input) = app.stage.search(id).map(|v| v.query_input) else {
		return;
	};
	let val = app.ui.input_value(input).to_owned();
	if let Some(block) = app.session.pane_mut(id).and_then(|p| p.search_mut()) {
		block.query = val;
	}
	run_search(app, id);
}

fn on_replace_input(app: &mut Tern, id: u64) {
	let Some(input) = app.stage.search(id).map(|v| v.replace_input) else {
		return;
	};
	let val = app.ui.input_value(input).to_owned();
	if let Some(block) = app.session.pane_mut(id).and_then(|p| p.search_mut()) {
		block.replacement = val;
	}
	rebuild_results(app, id);
}

fn on_globs_input(app: &mut Tern, id: u64) {
	let Some((inc_node, exc_node)) = app
		.stage
		.search(id)
		.map(|v| (v.include_input, v.exclude_input))
	else {
		return;
	};
	let inc = app.ui.input_value(inc_node).to_owned();
	let exc = app.ui.input_value(exc_node).to_owned();
	if let Some(block) = app.session.pane_mut(id).and_then(|p| p.search_mut()) {
		block.include_globs = inc;
		block.exclude_globs = exc;
	}
	run_search(app, id);
}

fn toggle_replace(app: &mut Tern, id: u64) {
	let block = {
		let Some(b) = app.session.pane_mut(id).and_then(|p| p.search_mut()) else {
			return;
		};
		b.replace_open = !b.replace_open;
		b.clone()
	};
	if let Some(view) = app.stage.search_mut(id) {
		view.confirming_replace_all = false;
		view.sync_controls(&mut app.ui, &block);
		app.ui.toggle_class(view.confirm_bar, "off", true);
		if block.replace_open {
			view.focus_replace(&mut app.ui);
		}
	}
	rebuild_results(app, id);
}

fn toggle_case(app: &mut Tern, id: u64) {
	let block = {
		let Some(b) = app.session.pane_mut(id).and_then(|p| p.search_mut()) else {
			return;
		};
		b.case_mode = match b.case_mode {
			CaseMode::Sensitive => CaseMode::Smart,
			CaseMode::Smart | CaseMode::Insensitive => CaseMode::Sensitive,
		};
		b.clone()
	};
	if let Some(view) = app.stage.search(id) {
		view.sync_controls(&mut app.ui, &block);
	}
	run_search(app, id);
}

fn toggle_word(app: &mut Tern, id: u64) {
	let block = {
		let Some(b) = app.session.pane_mut(id).and_then(|p| p.search_mut()) else {
			return;
		};
		b.whole_word = !b.whole_word;
		b.clone()
	};
	if let Some(view) = app.stage.search(id) {
		view.sync_controls(&mut app.ui, &block);
	}
	run_search(app, id);
}

fn toggle_regex(app: &mut Tern, id: u64) {
	let block = {
		let Some(b) = app.session.pane_mut(id).and_then(|p| p.search_mut()) else {
			return;
		};
		b.regex = !b.regex;
		b.clone()
	};
	if let Some(view) = app.stage.search(id) {
		view.sync_controls(&mut app.ui, &block);
	}
	run_search(app, id);
}

fn toggle_hidden(app: &mut Tern, id: u64) {
	let block = {
		let Some(b) = app.session.pane_mut(id).and_then(|p| p.search_mut()) else {
			return;
		};
		let next = !(b.include_hidden || b.include_ignored);
		b.include_hidden = next;
		b.include_ignored = next;
		b.clone()
	};
	if let Some(view) = app.stage.search(id) {
		view.sync_controls(&mut app.ui, &block);
	}
	run_search(app, id);
}

fn toggle_filters(app: &mut Tern, id: u64) {
	let block = {
		let Some(b) = app.session.pane_mut(id).and_then(|p| p.search_mut()) else {
			return;
		};
		b.filters_open = !b.filters_open;
		b.clone()
	};
	if let Some(view) = app.stage.search(id) {
		view.sync_controls(&mut app.ui, &block);
		if block.filters_open {
			app.ui.focus(view.include_input);
		}
	}
}

/// Starts a new streaming search for search block `id`.
pub fn run_search(app: &mut Tern, id: u64) {
	let Some(block) = app.session.pane(id).and_then(|p| p.search()).cloned() else {
		return;
	};
	let (old_ticket, host, dir) = {
		let Some(view) = app.stage.search_mut(id) else {
			return;
		};
		let old = view.ticket.take();
		view.files.clear();
		view.rows.clear();
		view.selected = None;
		view.total_lines = 0;
		view.total_matches = 0;
		view.capped = false;
		view.error = None;
		view.confirming_replace_all = false;
		app.ui.toggle_class(view.confirm_bar, "off", true);
		(old, view.host, view.dir.clone())
	};
	if let Some(t) = old_ticket {
		file::end_search(app, t);
	}
	if block.query.is_empty() {
		rebuild_results(app, id);
		return;
	}
	let ticket = file::search_with_options(app, host, &dir, &block.query, block.options());
	if let Some(view) = app.stage.search_mut(id) {
		view.ticket = Some(ticket);
	}
	update_status(app, id);
	rebuild_results(app, id);
}

/// Receives a streaming batch of search results from the file hub.
///
/// Returns `true` if `ticket` belonged to a mounted Search pane.
pub(super) fn found(
	app: &mut Tern,
	ticket: u64,
	root: &str,
	files: &[SearchFile],
	done: bool,
	capped: bool,
) -> bool {
	let owner = app
		.stage
		.search_views_ref()
		.find(|v| v.ticket == Some(ticket))
		.map(|v| v.id);
	let Some(id) = owner else {
		return false;
	};
	if let Some(view) = app.stage.search_mut(id) {
		if view.search_root.is_none() {
			view.search_root = Some(root.to_owned());
		}
		for f in files {
			let line_count = f.lines.len();
			let match_count: usize = f.lines.iter().map(|l| l.ranges.len().max(1)).sum();
			view.total_lines += line_count;
			view.total_matches += match_count;
			view.files.push(ResultFile {
				path:      f.path.clone(),
				collapsed: false,
				lines:     f.lines.clone(),
			});
		}
		if done {
			view.ticket = None;
			view.capped = capped;
		}
	}
	rebuild_results(app, id);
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
		.search_views_ref()
		.find(|v| v.replace_ticket == Some(ticket))
		.map(|v| v.id);
	let Some(id) = owner else {
		return false;
	};
	if let Some(view) = app.stage.search_mut(id) {
		view.replace_ticket = None;
		view.confirming_replace_all = false;
		app.ui.toggle_class(view.confirm_bar, "off", true);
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
		.search_views_ref()
		.find(|v| v.ticket == Some(ticket) || v.replace_ticket == Some(ticket))
		.map(|v| v.id);
	let Some(id) = owner else {
		return false;
	};
	if let Some(view) = app.stage.search_mut(id) {
		if view.ticket == Some(ticket) {
			view.ticket = None;
		}
		if view.replace_ticket == Some(ticket) {
			view.replace_ticket = None;
		}
		view.error = Some(error.to_string());
	}
	update_status(app, id);
	true
}

fn update_status(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.search(id) else {
		return;
	};
	let query = app
		.session
		.pane(id)
		.and_then(|p| p.search())
		.map(|b| b.query.as_str())
		.unwrap_or("");
	let (msg, is_err) = if let Some(err) = &view.error {
		(err.clone(), true)
	} else if query.is_empty() {
		(String::from("Type to search across project files"), false)
	} else if view.ticket.is_some() {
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
	app.ui.toggle_class(view.status_el, "err", is_err);
	app.ui.set_text(view.status_el, &msg);
}

fn rebuild_results(app: &mut Tern, id: u64) {
	update_status(app, id);
	let Some(block) = app.session.pane(id).and_then(|p| p.search()).cloned() else {
		return;
	};
	let options = block.options();
	let show_replace_preview = block.replace_open && !block.query.is_empty();

	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.search_mut(id) else {
		return;
	};
	ui.clear_children(view.results_el);
	view.rows.clear();

	let empty_msg = if block.query.is_empty() {
		"Enter a search term to find matches across your project."
	} else if view.ticket.is_some() && view.files.is_empty() {
		"Searching…"
	} else {
		"No matching lines found."
	};
	ui.set_text(view.empty_el, empty_msg);
	ui.toggle_class(view.empty_el, "off", !view.files.is_empty());

	let mut rendered_lines = 0usize;
	for (file_idx, file) in view.files.iter().enumerate() {
		let file_matches: usize = file.lines.iter().map(|l| l.ranges.len().max(1)).sum();
		let chevron = if file.collapsed { "▸" } else { "▾" };
		let icon: Icon = stencil_code::Kind::guess(Path::new(&file.path))
			.icon()
			.into();

		let fnode = ui!(ui, view.results_el =>
			<div class="sr-file" role="treeitem"
				on:click={move |app: &mut Tern, _| toggle_file_collapse(app, id, file_idx)}>
				<span>{chevron}</span>
				<span ref=icon_el class="sr-file-icon" aria-hidden="true"/>
				<span class="sr-file-path">{file.path.clone()}</span>
				<span class="sr-count">{file_matches.to_string()}</span>
				<span ref=actions class="sr-row-actions"/>
			</div>
		);
		Component::<Tern>::mount(icon, ui, fnode.icon_el);

		if block.replace_open {
			ui!(ui, fnode.actions =>
				<button class="sr-mini-btn" type="button" title="Replace all matches in this file"
					on:click={move |app: &mut Tern, ev: &mut Event| {
						ev.stop();
						replace_in_file(app, id, file_idx);
					}}>
					{"Replace"}
				</button>
			);
		}
		ui!(ui, fnode.actions =>
			<button class="sr-mini-btn" type="button" title="Dismiss file from results"
				on:click={move |app: &mut Tern, ev: &mut Event| {
					ev.stop();
					dismiss_file(app, id, file_idx);
				}}>
				{"×"}
			</button>
		);

		view
			.rows
			.push(RowRef { kind: RowKind::File(file_idx), node: fnode.root });

		if file.collapsed {
			continue;
		}
		for (line_idx, line) in file.lines.iter().enumerate() {
			if rendered_lines >= MAX_RENDERED_LINES {
				break;
			}
			rendered_lines += 1;

			for ctx in &line.before {
				ui!(ui, view.results_el =>
					<div class="sr-ctx">
						<span class="sr-lno">{ctx.number.to_string()}</span>
						<span class="sr-code">{ctx.text.clone()}</span>
					</div>
				);
			}

			let lnode = ui!(ui, view.results_el =>
				<div class="sr-hit" role="treeitem"
					on:click={move |app: &mut Tern, ev: &mut Event| {
						let split = ev.mods.primary || ev.mods.alt;
						open_hit(app, id, file_idx, line_idx, split);
					}}>
					<span class="sr-lno">{line.number.to_string()}</span>
					<span ref=code class="sr-code"/>
					<span ref=actions class="sr-row-actions"/>
				</div>
			);

			render_line_snippet(
				ui,
				lnode.code,
				line,
				&block.query,
				&block.replacement,
				&options,
				show_replace_preview,
			);

			if block.replace_open {
				ui!(ui, lnode.actions =>
					<button class="sr-mini-btn" type="button" title="Replace matches on this line"
						on:click={move |app: &mut Tern, ev: &mut Event| {
							ev.stop();
							replace_line(app, id, file_idx, line_idx);
						}}>
						{"Replace"}
					</button>
				);
			}
			ui!(ui, lnode.actions =>
				<button class="sr-mini-btn" type="button" title="Dismiss match"
					on:click={move |app: &mut Tern, ev: &mut Event| {
						ev.stop();
						dismiss_line(app, id, file_idx, line_idx);
					}}>
					{"×"}
				</button>
			);

			view.rows.push(RowRef {
				kind: RowKind::Hit { file: file_idx, line: line_idx },
				node: lnode.root,
			});

			for ctx in &line.after {
				ui!(ui, view.results_el =>
					<div class="sr-ctx">
						<span class="sr-lno">{ctx.number.to_string()}</span>
						<span class="sr-code">{ctx.text.clone()}</span>
					</div>
				);
			}
		}
	}

	if let Some(sel) = view.selected {
		if sel >= view.rows.len() {
			view.selected = view.rows.len().checked_sub(1);
		}
	}
	sync_selection(ui, view);
}

fn render_line_snippet(
	ui: &mut Ui<Tern>,
	code: NodeId,
	line: &SearchLine,
	query: &str,
	replacement: &str,
	options: &search::SearchOptions,
	show_replace_preview: bool,
) {
	let text = &line.text;
	if show_replace_preview {
		let previews = preview_line_replacements(text, query, replacement, options);
		if !previews.is_empty() {
			let mut cursor = 0usize;
			for (range, expanded) in previews {
				let s = (range.start as usize).min(text.len());
				let e = (range.end as usize).min(text.len()).max(s);
				if s > cursor {
					ui.append_text(code, &text[cursor..s]);
				}
				let old = &text[s..e];
				ui!(ui, code => <span class="sr-del">{old.to_owned()}</span>);
				if !expanded.is_empty() {
					ui!(ui, code => <span class="sr-ins">{expanded}</span>);
				}
				cursor = e;
			}
			if cursor < text.len() {
				ui.append_text(code, &text[cursor..]);
			}
			return;
		}
	}

	let mut cursor = 0usize;
	for r in &line.ranges {
		let s = (r.start as usize).min(text.len());
		let e = (r.end as usize).min(text.len()).max(s);
		if s > cursor {
			ui.append_text(code, &text[cursor..s]);
		}
		if e > s {
			ui!(ui, code => <span class="sr-mark">{text[s..e].to_owned()}</span>);
		}
		cursor = e;
	}
	if cursor < text.len() {
		ui.append_text(code, &text[cursor..]);
	}
}

fn sync_selection(ui: &mut Ui<Tern>, view: &SearchView) {
	for (idx, row) in view.rows.iter().enumerate() {
		let on = view.selected == Some(idx);
		ui.toggle_class(row.node, "on", on);
		if on {
			ui.scroll_into_view(row.node, ScrollBlock::Nearest);
		}
	}
}

fn toggle_file_collapse(app: &mut Tern, id: u64, file_idx: usize) {
	if let Some(view) = app.stage.search_mut(id)
		&& let Some(file) = view.files.get_mut(file_idx)
	{
		file.collapsed = !file.collapsed;
	}
	rebuild_results(app, id);
}

fn dismiss_file(app: &mut Tern, id: u64, file_idx: usize) {
	if let Some(view) = app.stage.search_mut(id)
		&& file_idx < view.files.len()
	{
		let removed = view.files.remove(file_idx);
		view.total_lines = view.total_lines.saturating_sub(removed.lines.len());
		let m: usize = removed.lines.iter().map(|l| l.ranges.len().max(1)).sum();
		view.total_matches = view.total_matches.saturating_sub(m);
	}
	rebuild_results(app, id);
}

fn dismiss_line(app: &mut Tern, id: u64, file_idx: usize, line_idx: usize) {
	if let Some(view) = app.stage.search_mut(id)
		&& let Some(file) = view.files.get_mut(file_idx)
		&& line_idx < file.lines.len()
	{
		let removed = file.lines.remove(line_idx);
		view.total_lines = view.total_lines.saturating_sub(1);
		view.total_matches = view
			.total_matches
			.saturating_sub(removed.ranges.len().max(1));
		if file.lines.is_empty() {
			view.files.remove(file_idx);
		}
	}
	rebuild_results(app, id);
}

fn open_hit(app: &mut Tern, id: u64, file_idx: usize, line_idx: usize, split: bool) {
	let target = app.stage.search(id).and_then(|view| {
		let root = view
			.search_root
			.as_deref()
			.map(PathBuf::from)
			.unwrap_or_else(|| view.dir.clone());
		let file = view.files.get(file_idx)?;
		let line = file.lines.get(line_idx)?;
		let path = stencil_files::proto::join(&root, file.path.as_bytes());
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
	let Some((host, dir, target)) = app.stage.search(id).and_then(|v| {
		let f = v.files.get(file_idx)?;
		let l = f.lines.get(line_idx)?;
		let dir = v
			.search_root
			.as_deref()
			.map(PathBuf::from)
			.unwrap_or_else(|| v.dir.clone());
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
	if let Some(view) = app.stage.search_mut(id) {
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
	let Some((host, dir, target)) = app.stage.search(id).and_then(|v| {
		let f = v.files.get(file_idx)?;
		let dir = v
			.search_root
			.as_deref()
			.map(PathBuf::from)
			.unwrap_or_else(|| v.dir.clone());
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
	if let Some(view) = app.stage.search_mut(id) {
		view.replace_ticket = Some(ticket);
	}
}

fn ask_replace_all(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.search_mut(id) else {
		return;
	};
	if view.files.is_empty() {
		return;
	}
	view.confirming_replace_all = true;
	let msg = format!(
		"Replace {} match{} across {} file{}?",
		view.total_matches,
		if view.total_matches == 1 { "" } else { "es" },
		view.files.len(),
		if view.files.len() == 1 { "" } else { "s" }
	);
	app.ui.set_text(view.confirm_label, &msg);
	app.ui.toggle_class(view.confirm_bar, "off", false);
}

fn cancel_confirm(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.search_mut(id) {
		view.confirming_replace_all = false;
		app.ui.toggle_class(view.confirm_bar, "off", true);
	}
}

fn confirm_replace_all(app: &mut Tern, id: u64) {
	let Some(block) = app.session.pane(id).and_then(|p| p.search()).cloned() else {
		return;
	};
	if block.query.is_empty() {
		return;
	}
	let Some((host, dir, targets)) = app.stage.search(id).map(|v| {
		let dir = v
			.search_root
			.as_deref()
			.map(PathBuf::from)
			.unwrap_or_else(|| v.dir.clone());
		// Target only non-dismissed files & lines when results are complete,
		// or all matching project files if results were capped.
		let targets = if v.capped {
			Vec::new()
		} else {
			v.files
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
	if let Some(view) = app.stage.search_mut(id) {
		view.replace_ticket = Some(ticket);
	}
}

fn on_key(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some(key) = ev.key else {
		return;
	};
	let block = app.session.pane(id).and_then(|p| p.search()).cloned();
	let focused = app.ui.focused();

	match key {
		Key::Tab => {
			// Cycle cleanly between active inputs in the search header.
			let Some(view) = app.stage.search(id) else {
				return;
			};
			let mut fields = vec![view.query_input];
			if block.as_ref().is_some_and(|b| b.replace_open) {
				fields.push(view.replace_input);
			}
			if block.as_ref().is_some_and(|b| b.filters_open) {
				fields.push(view.include_input);
				fields.push(view.exclude_input);
			}
			if let Some(cur) = focused.and_then(|f| fields.iter().position(|&n| n == f)) {
				let next = if ev.mods.shift {
					(cur + fields.len() - 1) % fields.len()
				} else {
					(cur + 1) % fields.len()
				};
				app.ui.focus(fields[next]);
				ev.stop();
			}
		},
		Key::Down => {
			if let Some(view) = app.stage.search_mut(id)
				&& !view.rows.is_empty()
			{
				let next = view
					.selected
					.map_or(0, |i| (i + 1).min(view.rows.len() - 1));
				view.selected = Some(next);
				sync_selection(&mut app.ui, view);
				ev.stop();
			}
		},
		Key::Up => {
			if let Some(view) = app.stage.search_mut(id)
				&& !view.rows.is_empty()
			{
				let next = view.selected.map_or(0, |i| i.saturating_sub(1));
				view.selected = Some(next);
				sync_selection(&mut app.ui, view);
				ev.stop();
			}
		},
		Key::Enter => {
			let selected_row = app
				.stage
				.search(id)
				.and_then(|v| v.selected.and_then(|i| v.rows.get(i).map(|r| r.kind)));
			if let Some(row) = selected_row {
				match row {
					RowKind::File(fi) => toggle_file_collapse(app, id, fi),
					RowKind::Hit { file: fi, line: li } => {
						let split = ev.mods.primary || ev.mods.alt;
						open_hit(app, id, fi, li, split);
					},
				}
				ev.stop();
			} else if app
				.stage
				.search(id)
				.is_some_and(|v| Some(v.query_input) == focused)
			{
				run_search(app, id);
				ev.stop();
			}
		},
		Key::Escape => {
			let confirming = app
				.stage
				.search(id)
				.is_some_and(|v| v.confirming_replace_all);
			if confirming {
				cancel_confirm(app, id);
				ev.stop();
			} else if let Some(view) = app.stage.search(id)
				&& focused != Some(view.query_input)
			{
				view.focus(&mut app.ui);
				ev.stop();
			}
		},
		_ => {},
	}
}
