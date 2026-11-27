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
use stencil_kit::{
	AttachedPopover, Empty, Kbd, Listbox, ListboxHandle, ListboxQuery, ListboxReveal, ListboxRow,
	Popover, PopoverDismiss,
};
use stencil_tern_icons::Icon;
use stencil_textbuf::fuzzy::fuzzy;
use stencil_ui::{
	Component, Event, InlineStyle, Key, NodeId, SheetOrigin, TimerId, css::Property as P, ui,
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
	/// The dialog card used by light dismissal.
	card:       NodeId,
	/// The `.ck-top` query row.
	top:        NodeId,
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
	/// Mounted list and its source catalog indices.
	box_handle: Option<ListboxHandle<Tern>>,
	rows:       Vec<usize>,
	/// Registered dismissal layer.
	popover:    Option<AttachedPopover>,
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
		<div id="thm" class="tn-thm-layer" hidden>
			<div ref=card class="cmdk tn-thm" role="dialog" aria-label="Themes">
				<div ref=top class="ck-top">
					<i:sun/>
					<input ref=input autocomplete="off" spellcheck="false" placeholder="Filter themes…"
						aria-label="Filter themes"
						on:input={|app: &mut Tern, _| { list(app); preview_selected(app); }}
						on:keydown={keydown}/>
					<span ref=mode class="tn-thm-mode"/>
				</div>
				<div ref=list></div>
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
		card: r.card,
		top: r.top,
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

/// `#thm`, its `.cmdk` card and its `.ck-top` query row.
pub(super) const fn query_parts(app: &Tern) -> (NodeId, NodeId, NodeId) {
	(app.theme_picker.root, app.theme_picker.card, app.theme_picker.top)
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
		app.ui
			.focused()
			.or_else(|| app.palette.handle.and_then(|handle| handle.opener(&app.ui)))
	};
	let p = &mut app.theme_picker;
	let (root, input) = (p.root, p.input);
	p.open = true;
	p.restore = restore;
	p.preview = Some(current);
	p.drawn = None;
	stencil_kit::motion::stay(&mut app.ui, root);
	app.ui.remove_attr(root, "hidden");
	app.ui.set_input_value(input, "");
	let top = app.theme_picker.top;
	let popover = Popover::new()
		.dismiss(PopoverDismiss::Light { invoker: Some(top) })
		.on_close(|app: &mut Tern| close(app, false))
		.attach(&mut app.ui, app.theme_picker.card);
	app.theme_picker.popover = Some(popover);
	list(app);
	if let Some(handle) = app.theme_picker.box_handle
		&& let Some(index) = app.theme_picker.rows.iter().position(|&t| t == current)
	{
		handle.select_source(app, index, ListboxReveal::Nearest);
	}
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
	stencil_kit::motion::leave(&mut app.ui, root, move |ui| ui.set_attr(root, "hidden", true));
	if let Some(popover) = app.theme_picker.popover.take() {
		popover.close(&mut app.ui);
	}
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
	if !highlight(app, index) {
		return false;
	}
	preview_selected(app);
	true
}

/// Highlights the row of catalog theme `index`; `false` when no row shows it.
fn highlight(app: &mut Tern, index: usize) -> bool {
	let Some(source) = app.theme_picker.rows.iter().position(|&t| t == index) else {
		return false;
	};
	let Some(handle) = app.theme_picker.box_handle else {
		return false;
	};
	handle.select_source(app, source, ListboxReveal::Nearest)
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
		if let Some(handle) = app.theme_picker.box_handle
			&& let Some(index) = app.theme_picker.rows.iter().position(|&t| t == current)
		{
			handle.select_source(app, index, ListboxReveal::Nearest);
		}
	}
	super::prefs::catalog_changed(app);
}

/// The sheet a CSS theme's overlay is registered as.
const OVERLAY: &str = "user-theme.css";

/// Applies `variant` to the window.
///
/// Its tokens go on the root element, and a CSS theme's `sheet` is laid over
/// them (every declaration `!important`; its errors were logged when the
/// catalog read the file), replaced only when it differs from the one shown
/// ([`Tern::overlay`]). With `fade` (and motion allowed), the chrome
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
	if app.overlay.as_deref() != sheet {
		match sheet {
			Some(css) => {
				app.ui.replace_sheet_in(OVERLAY, css, SheetOrigin::Override);
			},
			None => {
				app.ui.remove_sheet(OVERLAY);
			},
		}
	}
	app.ui.add_class(root, "tn-themed");
	if app.theme_picker.open && app.theme_picker.drawn != Some(app.dark_slot()) {
		list(app);
		if let Some(index) = app.theme_picker.preview {
			highlight(app, index);
		}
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
	let mut hits: Vec<_> = themes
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
	let mut indices = Vec::with_capacity(hits.len());
	let mut decorations = Vec::with_capacity(hits.len());
	let mut rows = Vec::with_capacity(hits.len());
	for (index, marks, _) in hits {
		if let Some(theme) = themes.get(index) {
			indices.push(index);
			decorations.push((theme.variant, theme.dark, index == current));
			rows.push(ListboxRow {
				label: theme.name.clone(),
				marks: Some(marks),
				score: Some(0.0),
				..ListboxRow::default()
			});
		}
	}
	let host = app.theme_picker.list;
	app.theme_picker.drawn = Some(dark);
	app.ui
		.set_text(app.theme_picker.mode, if dark { "Dark" } else { "Light" });
	app.ui.clear_children(host);
	let handle = Listbox::new(rows)
		.input(app.theme_picker.input)
		.class("tn-thm-list")
		.row_class("tn-thm-row")
		.on_select(|app: &mut Tern, index| {
			if let Some(&theme) = app.theme_picker.rows.get(*index)
				&& app.theme_picker.preview != Some(theme)
			{
				app.theme_picker.preview = Some(theme);
				app.render();
			}
		})
		.on_activate(|app: &mut Tern, _, _| close(app, true))
		.empty(move |ui, parent| {
			let empty = Empty::default()
				.icon(Icon::Search)
				.title(format!("No theme matches “{query}”"))
				.body("Try a name like nord, dracula or catppuccin.")
				.skin(stencil_kit::EmptySkin {
					root: "tn-pl-empty",
					icon: "tn-pl-empty-ic",
					title: "tn-pl-empty-t",
					body: "tn-pl-empty-s",
					..Default::default()
				})
				.mount(ui, parent);
			ui.add_class(empty.root, "ck-empty");
		})
		.row_slot(move |ui, root, index| {
			let (variant, theme_dark, current) = decorations[index];
			let label = ui.children(root).get(1).copied();
			let strip = ui!(ui, root => <span class="tn-sw" aria-hidden="true"/>).root;
			ui.insert_before(root, strip, label);
			ui.set_style(
				strip,
				InlineStyle::new()
					.with_text(P::Background, &variant.background.to_string())
					.with(P::Color, Rgba::from(variant.foreground)),
			);
			ui!(ui, strip => <span class="tn-sw-fg">"Aa"</span>);
			for color in variant.swatch() {
				let dot = ui!(ui, strip => <span class="tn-sw-dot"/>).root;
				ui.set_style(dot, InlineStyle::new().with_text(P::Background, &color.to_string()));
			}
			if theme_dark != dark {
				ui.add_class(root, "other");
				ui.set_attr(
					root,
					"title",
					if theme_dark {
						"Dark theme"
					} else {
						"Light theme"
					},
				);
			}
			if current {
				ui!(ui, root => <span class="tn-thm-cur" title="Saved theme"><i:check/></span>);
			}
		})
		.mount(&mut app.ui, host);
	app.ui.add_class(handle.root, "ck-list");
	app.ui.set_attr(handle.root, "aria-label", "Themes");
	app.theme_picker.rows = indices;
	app.theme_picker.box_handle = Some(handle);
}

/// Shows the selected row's theme across the window.
fn preview_selected(app: &mut Tern) {
	let Some(handle) = app.theme_picker.box_handle else {
		return;
	};
	if let Some(index) = handle.selected_source(&app.ui)
		&& let Some(&theme) = app.theme_picker.rows.get(index)
		&& app.theme_picker.preview != Some(theme)
	{
		app.theme_picker.preview = Some(theme);
		app.render();
	}
}

/// Handles list navigation, preview, dismissal and the focus trap.
fn keydown(app: &mut Tern, ev: &mut Event) {
	let Some(handle) = app.theme_picker.box_handle else {
		return;
	};
	let query = if app.ui.input_value(app.theme_picker.input).is_empty() {
		ListboxQuery::Empty
	} else {
		ListboxQuery::NonEmpty
	};
	if handle.key(app, ev, query) {
		ev.prevent();
		ev.stop();
		return;
	}
	if stencil_kit::focus::trap(&mut app.ui, app.theme_picker.root, ev) {
		return;
	}
	match ev.key {
		Some(Key::Char('n')) if super::palette::ctrl_key(ev) => {
			let len = handle.len(&app.ui);
			if len > 0 {
				let next = (handle.selected(&app.ui).unwrap_or(0) + 1) % len;
				handle.select(app, Some(next), ListboxReveal::Nearest);
			}
		},
		Some(Key::Char('p')) if super::palette::ctrl_key(ev) => {
			let len = handle.len(&app.ui);
			if len > 0 {
				let next = (handle.selected(&app.ui).unwrap_or(0) + len - 1) % len;
				handle.select(app, Some(next), ListboxReveal::Nearest);
			}
		},
		Some(Key::Escape) => close(app, false),
		_ => return,
	}
	ev.prevent();
	ev.stop();
}
