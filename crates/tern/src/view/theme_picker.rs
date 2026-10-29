//! The theme picker (Change theme, ⌃⌘T): every omp theme with a swatch strip of
//! its colors, filtered by a fuzzy query, the current appearance's first.
//!
//! The selected row previews live across the whole window; ↵ (or a click) keeps
//! it as the theme of the current appearance, Esc (or a press outside) restores
//! the theme it opened on.
//!
//! [`tint`] applies a theme variant: its tokens go on the root element and
//! `html.tn-retint` cross-fades the chrome for a moment (instant under
//! reduced motion). [`contrast`] switches automatic contrast correction on
//! the grids.

use stencil_color::Rgba;
use stencil_kit::{Kbd, fuzzy::fuzzy};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, EventKind, InlineStyle, Key, NodeId, ScrollBlock, SheetOrigin, TimerId,
	css::Property as P, ui,
};

use super::{Tern, palette};
use crate::themes::Variant;

/// How long `html.tn-retint` keeps the chrome's color transitions on (ms),
/// a little longer than the `.4s` they run.
const RETINT_MS: f64 = 480.0;

/// The WCAG ratio automatic contrast correction brings program text to.
const CONTRAST_MIN: &str = "4.5";

/// The mounted picker and its state.
#[derive(Default)]
pub struct ThemePicker {
	/// `#thm`, the click-away layer; `[hidden]` while closed.
	root:       NodeId,
	/// The filter field.
	input:      NodeId,
	/// The scrolling list.
	list:       NodeId,
	/// The appearance whose theme the picker chooses.
	mode:       NodeId,
	/// Showing.
	open:       bool,
	/// Where focus was before it opened ([`super::stage::return_focus`]).
	restore:    Option<NodeId>,
	/// Selected row.
	sel:        usize,
	/// Rows in list order with their catalog index.
	rows:       Vec<(NodeId, usize)>,
	/// The theme shown while open (the selected row's).
	preview:    Option<usize>,
	/// The chrome cross-fade's end.
	fade:       Option<TimerId>,
	/// The appearance (dark) whose choice the rows were drawn for.
	drawn:      Option<bool>,
	/// Whether automatic contrast correction is on (as last set).
	contrast:   Option<bool>,
	/// The catalog generation caught up with ([`catalog`]).
	generation: u64,
}

/// Mounts the hidden picker into `<body>`.
pub fn mount(app: &mut Tern) {
	let ui = &mut app.ui;
	let body = ui.body();
	let r = ui!(ui, body =>
		<div id="thm" class="tn-thm-layer" hidden
			on:pointerdown={|app: &mut Tern, ev| if ev.target == app.theme_picker.root { close(app, false); }}>
			<div class="cmdk tn-thm" role="dialog" aria-label="Themes">
				<div class="ck-top">
					<i:sun/>
					<input ref=input autocomplete="off" spellcheck="false" placeholder="Filter themes…"
						aria-label="Filter themes"
						on:input={|app: &mut Tern, _| { app.theme_picker.sel = 0; list(app); preview_selected(app); }}
						on:keydown={keydown}/>
					<span ref=mode class="tn-thm-mode"/>
				</div>
				<div ref=list class="ck-list tn-thm-list" role="listbox" aria-label="Themes"></div>
				<div class="ck-foot">
					<span><Kbd key="↑"/><Kbd key="↓"/>"preview"</span>
					<span><Kbd key="↵"/>"apply"</span>
					<span class="grow"><Kbd key="esc"/>"restore"</span>
				</div>
			</div>
		</div>
	);
	app.theme_picker = ThemePicker {
		root: r.root,
		input: r.input,
		list: r.list,
		mode: r.mode,
		..ThemePicker::default()
	};
}

/// The catalog index of the theme the window shows: the preview while
/// the picker is open, else the preferences gallery's, else the setting.
pub fn shown(app: &Tern) -> usize {
	app.theme_picker
		.preview
		.or_else(|| super::prefs::preview(app))
		.unwrap_or_else(|| saved(app))
}

/// The catalog index of the current appearance's theme.
fn saved(app: &Tern) -> usize {
	app.session.theme(app.dark_slot())
}

/// Whether the picker shows.
pub const fn is_open(app: &Tern) -> bool {
	app.theme_picker.open
}

/// Opens the picker on the current theme with an empty filter.
pub fn open(app: &mut Tern) {
	super::menus::close(app);
	palette::close(app);
	let current = shown(app);
	let restore = if app.theme_picker.open {
		app.theme_picker.restore
	} else {
		palette::opener(app)
	};
	let p = &mut app.theme_picker;
	let (root, input) = (p.root, p.input);
	p.open = true;
	p.restore = restore;
	p.preview = Some(current);
	p.drawn = None;
	app.ui.remove_attr(root, "hidden");
	app.ui.set_input_value(input, "");
	list(app);
	app.theme_picker.sel = app
		.theme_picker
		.rows
		.iter()
		.position(|&(_, t)| t == current)
		.unwrap_or(0);
	select(app);
	app.ui.focus(input);
}

/// Closes the picker: `keep` saves the previewed theme, otherwise the one
/// it opened on comes back.
pub fn close(app: &mut Tern, keep: bool) {
	if !app.theme_picker.open {
		return;
	}
	let root = app.theme_picker.root;
	app.theme_picker.open = false;
	if let Some(index) = app.theme_picker.preview.take().filter(|_| keep) {
		let dark = app.dark_slot();
		app.session.set_theme(dark, index);
	}
	app.ui.set_attr(root, "hidden", true);
	app.ui.blur();
	app.render();
	let restore = app.theme_picker.restore.take();
	super::stage::return_focus(app, restore);
}

/// Previews the theme called `name` as if arrowed to (automation); `false`
/// when no row shows it.
pub fn preview_named(app: &mut Tern, name: &str) -> bool {
	let Some(index) = app.session.themes.position(name) else {
		return false;
	};
	let Some(sel) = app.theme_picker.rows.iter().position(|&(_, t)| t == index) else {
		return false;
	};
	app.theme_picker.sel = sel;
	select(app);
	preview_selected(app);
	true
}

/// The previewed theme's name while open (automation state).
pub fn state(app: &Tern) -> Option<String> {
	let p = &app.theme_picker;
	p.open
		.then(|| p.preview.and_then(|i| app.session.themes.get(i)))
		.flatten()
		.map(|t| t.name.clone())
}

/// Catches up with omp's themes changing while Tern runs
/// ([`crate::themes::Themes::generation`]).
///
/// The picker's rows and preview name catalog indices, which may have moved: an
/// open picker redraws, previewing the saved theme again; the preferences
/// gallery drops its preview and rebuilds.
pub fn catalog(app: &mut Tern) {
	let now = app.session.themes.generation();
	if std::mem::replace(&mut app.theme_picker.generation, now) == now {
		return;
	}
	if app.theme_picker.open {
		let current = saved(app);
		app.theme_picker.preview = Some(current);
		list(app);
		app.theme_picker.sel = app
			.theme_picker
			.rows
			.iter()
			.position(|&(_, t)| t == current)
			.unwrap_or(0);
		select(app);
	}
	super::prefs::catalog_changed(app);
}

/// The sheet a CSS theme's overlay is registered as.
const OVERLAY: &str = "user-theme.css";

/// Applies `variant` to the window.
///
/// Its tokens go on the root element, and a CSS theme's `sheet` is laid over
/// them (every declaration `!important`; its errors were logged when the
/// catalog read the file). With `fade` (and motion allowed), the chrome
/// cross-fades.
pub fn tint(app: &mut Tern, variant: &Variant, sheet: Option<&str>, fade: bool) {
	let root = app.ui.root();
	if let Some(timer) = app.theme_picker.fade.take() {
		app.ui.cancel_timer(timer);
	}
	let fade = fade && !app.ui.reduced_motion;
	app.ui.toggle_class(root, "tn-retint", fade);
	if fade {
		let timer = app.ui.after(RETINT_MS, |app: &mut Tern| {
			app.theme_picker.fade = None;
			let root = app.ui.root();
			app.ui.remove_class(root, "tn-retint");
		});
		app.theme_picker.fade = Some(timer);
	}
	for (name, value) in variant.tokens() {
		app.ui.style(root).var(name, &value);
	}
	for (name, value) in variant.omp_tokens() {
		match value {
			Some(value) => app.ui.style(root).var(&name, &value),
			None => app.ui.style(root).clear_var(&name),
		};
	}
	match sheet {
		Some(css) => {
			app.ui.replace_sheet_in(OVERLAY, css, SheetOrigin::Override);
		},
		None => {
			app.ui.remove_sheet(OVERLAY);
		},
	}
	app.ui.add_class(root, "tn-themed");
	if app.theme_picker.open && app.theme_picker.drawn != Some(app.dark_slot()) {
		list(app);
		select(app);
	}
}

/// Turns automatic contrast correction on or off on the grids
/// (`--tv-contrast` on the root element).
pub fn contrast(app: &mut Tern, on: bool) {
	if app.theme_picker.contrast == Some(on) {
		return;
	}
	app.theme_picker.contrast = Some(on);
	let root = app.ui.root();
	if on {
		app.ui.style(root).var("--tv-contrast", CONTRAST_MIN);
	} else {
		app.ui.style(root).clear_var("--tv-contrast");
	}
}

/// Rebuilds the rows for the filter: every theme whose name matches, best
/// first (without a query: the current appearance's themes, then the
/// others, each by name), each with its swatch strip.
fn list(app: &mut Tern) {
	let query = app.ui.input_value(app.theme_picker.input).trim().to_owned();
	let dark = app.dark_slot();
	let themes = &app.session.themes;
	let mut hits: Vec<(usize, Vec<usize>, f64)> = themes
		.iter()
		.enumerate()
		.filter_map(|(i, t)| fuzzy(&query, &t.name).map(|m| (i, m.hits, m.score)))
		.collect();
	let other = |i: usize| themes.get(i).is_some_and(|t| t.dark != dark);
	if query.is_empty() {
		hits.sort_by_key(|h| (other(h.0), h.0));
	} else {
		hits.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.0.cmp(&b.0)));
	}
	let current = saved(app);
	let (list, mode) = (app.theme_picker.list, app.theme_picker.mode);
	app.theme_picker.drawn = Some(dark);
	app.ui.set_text(mode, if dark { "Dark" } else { "Light" });
	app.ui.clear_children(list);
	if hits.is_empty() {
		let ui = &mut app.ui;
		ui!(ui, list =>
			<div class="ck-empty tn-pl-empty">
				<span class="tn-pl-empty-ic"><i:search/></span>
				<div class="tn-pl-empty-t">{format!("No theme matches “{query}”")}</div>
				<div class="tn-pl-empty-s">"Try a name like nord, dracula or catppuccin."</div>
			</div>
		);
	}
	let mut rows = Vec::with_capacity(hits.len());
	for (index, marks, _) in hits {
		if let Some(row) = row(app, index, &marks, index == current) {
			rows.push((row, index));
		}
	}
	app.theme_picker.sel = app.theme_picker.sel.min(rows.len().saturating_sub(1));
	app.theme_picker.rows = rows;
}

/// One theme row: swatch strip, name (fuzzy hits marked), a check on the
/// current appearance's theme; dimmed (`.other`) when made for the other
/// appearance.
fn row(app: &mut Tern, index: usize, marks: &[usize], current: bool) -> Option<NodeId> {
	let list = app.theme_picker.list;
	let slot = app.dark_slot();
	let theme = app.session.themes.get(index)?;
	let (name, variant, dark) = (theme.name.clone(), theme.variant, theme.dark);
	let ui = &mut app.ui;
	let r = ui!(ui, list =>
		<div class="ck-item tn-thm-row" role="option" aria-selected="false">
			<span ref=strip class="tn-sw" aria-hidden="true"/>
			<span ref=label class="ck-label"/>
		</div>
	);
	let bg = variant.background;
	ui.set_style(
		r.strip,
		InlineStyle::new()
			.with_text(P::Background, &bg.to_string())
			.with(P::Color, Rgba::from(variant.foreground)),
	);
	ui!(ui, r.strip => <span class="tn-sw-fg">"Aa"</span>);
	for color in variant.swatch() {
		let dot = ui!(ui, r.strip => <span class="tn-sw-dot"/>).root;
		ui.set_style(dot, InlineStyle::new().with_text(P::Background, &color.to_string()));
	}
	palette::mark_hits(ui, r.label, &name, marks);
	if dark != slot {
		ui.add_class(r.root, "other");
		// The accessible description (and tooltip): which appearance it suits.
		ui.set_attr(r.root, "title", if dark { "Dark theme" } else { "Light theme" });
	}
	if current {
		ui!(ui, r.root => <span class="tn-thm-cur" title="Saved theme"><i:check/></span>);
	}
	let root = r.root;
	ui.on(root, EventKind::PointerMove, move |app: &mut Tern, _| {
		if let Some(i) = app.theme_picker.rows.iter().position(|&(r, _)| r == root)
			&& app.theme_picker.sel != i
		{
			app.theme_picker.sel = i;
			select(app);
			preview_selected(app);
		}
	});
	ui.on(root, EventKind::Click, move |app: &mut Tern, _| {
		if let Some(i) = app.theme_picker.rows.iter().position(|&(r, _)| r == root) {
			app.theme_picker.sel = i;
			preview_selected(app);
			close(app, true);
		}
	});
	Some(root)
}

/// Moves the highlight to the selected row and scrolls it into view.
fn select(app: &mut Tern) {
	let sel = app.theme_picker.sel;
	for (i, &(row, _)) in app.theme_picker.rows.clone().iter().enumerate() {
		app.ui
			.set_attr(row, "aria-selected", if i == sel { "true" } else { "false" });
	}
	if let Some(&(row, _)) = app.theme_picker.rows.get(sel) {
		app.ui.scroll_into_view(row, ScrollBlock::Nearest);
	}
}

/// Shows the selected row's theme across the window.
fn preview_selected(app: &mut Tern) {
	if let Some(&(_, index)) = app.theme_picker.rows.get(app.theme_picker.sel)
		&& app.theme_picker.preview != Some(index)
	{
		app.theme_picker.preview = Some(index);
		app.render();
	}
}

/// Moves the selection `down` or up by `by` rows, wrapping around.
fn step(app: &mut Tern, down: bool, by: usize) {
	let n = app.theme_picker.rows.len();
	if n == 0 {
		return;
	}
	let by = by % n;
	let sel = app.theme_picker.sel;
	app.theme_picker.sel = if down {
		(sel + by) % n
	} else {
		(sel + n - by) % n
	};
	select(app);
	preview_selected(app);
}

/// The filter's keys: ↑/↓ (⌃P/⌃N) preview the next theme, ⇞/⇟ jump a
/// page, Home/End (empty filter) the ends, ↵ keeps the theme, Esc restores
/// the previous one; ⇥ stays in the picker.
fn keydown(app: &mut Tern, ev: &mut Event) {
	let empty = app.ui.input_value(app.theme_picker.input).is_empty();
	let (sel, n) = (app.theme_picker.sel, app.theme_picker.rows.len());
	if let Some(to) = palette::list_jump(ev, sel, n, empty) {
		app.theme_picker.sel = to;
		select(app);
		preview_selected(app);
		ev.prevent();
		ev.stop();
		return;
	}
	let root = app.theme_picker.root;
	if stencil_kit::focus::trap(&mut app.ui, root, ev) {
		return;
	}
	match ev.key {
		Some(Key::Down) => step(app, true, 1),
		Some(Key::Char('n')) if super::palette::ctrl_key(ev) => step(app, true, 1),
		Some(Key::Up) => step(app, false, 1),
		Some(Key::Char('p')) if super::palette::ctrl_key(ev) => step(app, false, 1),
		Some(Key::Enter) => close(app, true),
		Some(Key::Escape) => close(app, false),
		_ => return,
	}
	ev.prevent();
	ev.stop();
}
