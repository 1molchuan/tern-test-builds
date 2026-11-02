//! The Variables sheet: the kernel's user namespace as a table (name, type,
//! size or shape, value summary), like `JupyterLab`'s variable inspector.
//!
//! ```text
//! .nb-pane.nb-vars
//!   .nb-pane-head    Variables  7                       [⟳]
//!   input.nb-vars-filter  Filter
//!   .nb-vars-table
//!     .nb-vars-row.head   Name  Type  Size  Value
//!     .nb-vars-row        df    DataFrame  4×3  city population …
//!   .nb-pane-empty   Run a cell to see its variables
//! ```
//!
//! The listing is asked for when the sheet opens and after every finished
//! run while it shows (a kernel restart counts). A row's context menu
//! copies its name or value, or inspects it in the Help sheet.
//!
//! Keyboard: ↓ in the filter goes to the rows (one Tab stop); ↑↓ Home End
//! `PgUp` `PgDn` move between them, ↑ on the first goes back to the filter, ⏎
//! or Space opens the row's menu.

use stencil_kit::MenuItem;
use stencil_notebook::kernel::Variable;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, Key, NodeId, PointerButton, Ui, ui};

use super::{NotebookView, model::Run, sheets};
use crate::view::{Tern, menus};

/// The longest value summary a cell shows (the full text is its title).
const SUMMARY_CHARS: usize = 160;

/// The mounted pane.
pub struct Pane {
	/// `.nb-vars`.
	pub root: NodeId,
	/// The count.
	count:    NodeId,
	/// The filter field.
	filter:   NodeId,
	/// The rows.
	table:    NodeId,
	/// The empty state's title.
	empty_t:  NodeId,
	/// Its line.
	empty_s:  NodeId,
	/// What the kernel was last asked after: its process and the latest
	/// execution count.
	asked:    Option<(Option<u32>, Option<u32>)>,
	/// What the rows show: the listing's request and the filter.
	shown:    Option<(Option<u64>, String, bool)>,
	/// The listing asked for and not answered yet.
	pending:  Option<u64>,
}

impl Pane {
	/// Whether a listing asked for hasn't landed (world commands wait for
	/// it).
	pub fn waiting(&self, view: &NotebookView) -> bool {
		self.pending.is_some_and(|r| {
			view.kernel.started()
				&& view
					.kernel
					.variables
					.as_ref()
					.is_none_or(|(got, _)| *got < r)
		})
	}
}

/// Mounts the pane into `parent`.
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, id: u64) -> Pane {
	let r = ui!(ui, parent =>
		<div class="nb-pane nb-vars" role="region" aria-label="Variables">
			<div class="nb-pane-head">
				<span ref=count class="nb-pane-n"/>
				<span class="nb-sp"/>
				<button class="icon-btn nb-hb" aria-label="Refresh variables" title="Refresh variables"
					on:click={move |app: &mut Tern, _| refresh(app, id)}><i:repeat/></button>
			</div>
			<div class="nb-vars-find">
				<i:search/>
				<input ref=filter class="nb-vars-filter" placeholder="Filter" aria-label="Filter variables"
					spellcheck="false" autocomplete="off"
					on:input={|app: &mut Tern, _| app.render()}
					on:keydown={move |app: &mut Tern, ev| filter_key(app, id, ev)}/>
			</div>
			<div ref=table class="nb-vars-table" role="table" aria-label="Variables"/>
			<div class="nb-pane-empty">
				<span class="nb-pane-ring"><i:braces/></span>
				<div ref=empty_t class="nb-pane-empty-t"/>
				<div ref=empty_s class="nb-pane-empty-s"/>
			</div>
		</div>
	);
	Pane {
		root:    r.root,
		count:   r.count,
		filter:  r.filter,
		table:   r.table,
		empty_t: r.empty_t,
		empty_s: r.empty_s,
		asked:   None,
		shown:   None,
		pending: None,
	}
}

/// Whether `v` passes filter `text` (name or type, any case).
pub fn passes(v: &Variable, text: &str) -> bool {
	let text = text.trim().to_lowercase();
	text.is_empty() || v.name.to_lowercase().contains(&text) || v.kind.to_lowercase().contains(&text)
}

/// `text` cut to `max` characters with an ellipsis.
fn truncate(text: &str, max: usize) -> String {
	let flat: String = text
		.chars()
		.map(|c| if c == '\n' { ' ' } else { c })
		.collect();
	if flat.chars().count() <= max {
		return flat;
	}
	let mut out: String = flat.chars().take(max).collect();
	out.push('…');
	out
}

/// Asks block `id`'s kernel for its variables now.
fn refresh(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.notebook_mut(id)
		&& let Some(kernel) = view.kernel.kernel_mut()
	{
		let request = kernel.variables();
		if let Some(pane) = &mut view.sheets.variables {
			pane.pending = Some(request);
		}
	}
	app.render();
}

/// What the listing follows: the kernel process and the latest count;
/// `None` while it isn't running or something runs.
fn stamp(view: &NotebookView) -> Option<(Option<u32>, Option<u32>)> {
	let model = view.model.as_ref()?;
	if view.busy() || model.cells.iter().any(|c| c.run != Run::Idle) {
		return None;
	}
	let pid = view.kernel.info.as_ref().map(|i| i.pid)?;
	Some((Some(pid), model.cells.iter().filter_map(|c| c.count).max()))
}

/// Brings the pane up to date (`opened`: the sheet just showed): asks for
/// the listing on opening and after runs, then draws it.
pub fn sync(ui: &mut Ui<Tern>, pane: &mut Pane, view: &mut NotebookView, opened: bool) {
	let id = view.id;
	if let Some(now) = stamp(view)
		&& (opened || pane.asked != Some(now))
	{
		pane.asked = Some(now);
		if let Some(kernel) = view.kernel.kernel_mut() {
			pane.pending = Some(kernel.variables());
		}
	}
	let started = view.kernel.kernel_mut().is_some();
	let filter = ui.input_value(pane.filter).to_owned();
	let listing = view.kernel.variables.as_ref();
	let shown = (listing.map(|(r, _)| *r), filter.clone(), started);
	if pane.shown.as_ref() == Some(&shown) {
		return;
	}
	pane.shown = Some(shown);
	// The row focus was on, found again by name among the new rows.
	let was = ui
		.focused()
		.and_then(|f| ui.closest(f, ".nb-vars-row"))
		.and_then(|r| {
			ui.attr(r, "data-name")
				.and_then(|v| v.text().map(String::from))
		});
	let mut refocus = None;
	ui.clear_children(pane.table);
	let vars: Vec<&Variable> =
		listing.map_or_default(|(_, v)| v.iter().filter(|v| passes(v, &filter)).collect());
	let total = listing.map_or_default(|(_, v)| v.len());
	ui.set_text(pane.count, &match total {
		0 => String::new(),
		1 => String::from("1 variable"),
		n => format!("{n} variables"),
	});
	let (title, line) = if !started {
		("No kernel yet", "Run a cell to see its variables.")
	} else if listing.is_none() {
		("Loading variables…", "")
	} else if total == 0 {
		("No variables yet", "Run a cell to see its variables.")
	} else if vars.is_empty() {
		("No matches", "No variable's name or type has that text.")
	} else {
		("", "")
	};
	ui.set_text(pane.empty_t, title);
	ui.set_text(pane.empty_s, line);
	ui.toggle_class(pane.root, "none", vars.is_empty());
	if vars.is_empty() {
		if was.is_some() {
			ui.focus(pane.filter);
		}
		return;
	}
	ui!(ui, pane.table =>
		<div class="nb-vars-row head" role="row">
			<span role="columnheader">"Name"</span>
			<span role="columnheader">"Type"</span>
			<span role="columnheader">"Size"</span>
			<span role="columnheader">"Value"</span>
		</div>
	);
	for v in vars {
		let name = v.name.clone();
		let value = v.summary.clone();
		let (key_name, key_value) = (name.clone(), value.clone());
		let r = ui!(ui, pane.table =>
			<div class="nb-vars-row" role="row" tabindex="-1"
				on:pointerdown={move |app: &mut Tern, ev| row_press(app, id, &name, &value, ev)}
				on:keydown={move |app: &mut Tern, ev| row_key(app, id, &key_name, &key_value, ev)}>
				<span ref=n class="nb-vars-n" role="cell"/>
				<span ref=k class="nb-vars-k" role="cell"/>
				<span ref=s class="nb-vars-s" role="cell"/>
				<span ref=val class="nb-vars-v" role="cell"/>
			</div>
		);
		ui.set_attr(r.root, "data-name", v.name.clone());
		if was.as_deref() == Some(v.name.as_str()) {
			refocus = Some(r.root);
		}
		ui.set_text(r.n, &v.name);
		ui.set_attr(r.n, "title", v.name.clone());
		ui.set_text(r.k, &v.kind);
		ui.set_attr(r.k, "title", v.kind.clone());
		ui.set_text(r.s, v.size.as_deref().unwrap_or("—"));
		ui.set_text(r.val, &truncate(&v.summary, SUMMARY_CHARS));
		ui.set_attr(r.val, "title", v.summary.clone());
	}
	sheets::rove_to(ui, pane.table, ROW, refocus);
	match (refocus, was) {
		(Some(row), _) => sheets::focus_row(ui, pane.table, ROW, row),
		// The focused variable is gone: the first row takes focus.
		(None, Some(_)) => {
			if let Some(&row) = ui
				.children(pane.table)
				.iter()
				.find(|&&n| ui.has_class(n, ROW) && !ui.has_class(n, "head"))
			{
				sheets::focus_row(ui, pane.table, ROW, row);
			}
		},
		(None, None) => {},
	}
}

/// A variable row's class.
const ROW: &str = "nb-vars-row";

/// ↓ in block `id`'s filter: focus goes to the first row.
fn filter_key(app: &mut Tern, id: u64, ev: &mut Event) {
	let m = ev.mods;
	if ev.key != Some(Key::Down) || m.primary || m.secondary || m.alt || m.shift {
		return;
	}
	let Some(table) = app
		.stage
		.notebook(id)
		.and_then(|v| v.sheets.variables.as_ref())
		.map(|p| p.table)
	else {
		return;
	};
	sheets::list_key(&mut app.ui, table, ROW, ev);
}

/// Keys on a variable's row: ↑↓ Home End `PgUp` `PgDn` move (↑ on the first
/// row: the filter), ⏎ or Space opens its menu.
fn row_key(app: &mut Tern, id: u64, name: &str, value: &str, ev: &mut Event) {
	let Some((table, filter)) = app
		.stage
		.notebook(id)
		.and_then(|v| v.sheets.variables.as_ref())
		.map(|p| (p.table, p.filter))
	else {
		return;
	};
	let m = ev.mods;
	if m.primary || m.secondary || m.alt {
		return;
	}
	let first = app
		.ui
		.children(table)
		.iter()
		.copied()
		.find(|&n| app.ui.has_class(n, ROW) && !app.ui.has_class(n, "head"));
	match ev.key {
		Some(Key::Up) if first == Some(ev.current) => {
			ev.prevent();
			ev.stop();
			stencil_kit::focus::focus(&mut app.ui, filter);
		},
		Some(Key::Enter | Key::Space) => {
			ev.prevent();
			ev.stop();
			let r = app.ui.rect(ev.current);
			row_menu(app, id, name, value, r.x + 12.0, r.y + r.h);
		},
		_ => {
			sheets::list_key(&mut app.ui, table, ROW, ev);
		},
	}
}

/// A press on a variable's row: the secondary button opens its menu (Copy
/// name, Copy value, Inspect).
fn row_press(app: &mut Tern, id: u64, name: &str, value: &str, ev: &mut Event) {
	let secondary =
		ev.button == PointerButton::Secondary || (cfg!(target_os = "macos") && ev.mods.secondary);
	if !secondary {
		return;
	}
	ev.prevent();
	ev.stop();
	row_menu(app, id, name, value, ev.x, ev.y);
}

/// A variable's context menu at (`x`, `y`).
fn row_menu(app: &mut Tern, id: u64, name: &str, value: &str, x: f32, y: f32) {
	let copy = |label: &'static str, text: String| {
		MenuItem::new(label).on_click(move |app: &mut Tern| {
			app.system.set_clipboard(stencil_window::ClipboardData {
				text: Some(text.clone()),
				..stencil_window::ClipboardData::default()
			});
		})
	};
	let inspect = name.to_owned();
	let items = vec![
		copy("Copy Name", name.to_owned()),
		copy("Copy Value", value.to_owned()),
		MenuItem::separator(),
		MenuItem::new("Inspect")
			.sub("⇧Tab")
			.on_click(move |app: &mut Tern| {
				super::help::inspect(app, id, &inspect);
			}),
	];
	menus::open_at(app, x, y, items);
}

#[cfg(test)]
mod tests {
	use super::*;

	fn var(name: &str, kind: &str) -> Variable {
		Variable {
			name:    name.to_owned(),
			kind:    kind.to_owned(),
			size:    None,
			summary: String::new(),
		}
	}

	#[test]
	fn the_filter_matches_names_and_types_in_any_case() {
		let df = var("sales_df", "DataFrame");
		assert!(passes(&df, ""));
		assert!(passes(&df, "SALES"));
		assert!(passes(&df, "frame"));
		assert!(!passes(&df, "int"));
		assert_eq!(truncate("ab\ncdef", 4), "ab c…");
	}
}
