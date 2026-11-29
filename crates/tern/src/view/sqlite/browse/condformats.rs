//! The Conditional Formats manager (DB4S `CondFormatManager`) and the
//! filter field's conditional-format actions.
//!
//! The manager edits one grid column's formats as a list: each row has
//! its condition (the filter grammar; empty matches every value), text and
//! background colors, font, size, bold/italic/underline, alignment and a
//! live sample, with move up/down and remove; Add appends a format with
//! the grid's look and the next serial background, Reset (after a
//! confirmation) empties the list. Nothing changes until Save.

use stencil_i18n::tr;
use stencil_db::sqlite::format::{self, Align, CondFormat};
use stencil_kit::{
	Checkbox, ColorWell, Combo, Dialog, DialogHandle, DialogSize, NumberField, NumberRange, Select,
	SelectOption, Side, form,
};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, InlineStyle, NodeId, Ui,
	css::{FontFamily, Keyword as K, Property as P, Value},
	ui,
};

use super::formats::{self as fmt, Defaults, FONTS};
use crate::view::Tern;

/// The open manager.
pub struct Editor {
	/// Grid column.
	col:     usize,
	/// The formats being edited.
	formats: Vec<CondFormat>,
	/// The dialog.
	dialog:  DialogHandle,
	/// The list.
	list:    NodeId,
	/// Each row's sample, in list order.
	samples: Vec<NodeId>,
	/// The reset confirmation, while open.
	confirm: Option<DialogHandle>,
}

impl Editor {
	/// The column it edits.
	pub const fn column(&self) -> usize {
		self.col
	}

	/// The formats as edited so far.
	pub fn formats(&self) -> &[CondFormat] {
		&self.formats
	}
}

/// The grid defaults for block views of `app`.
fn defaults(app: &Tern) -> Defaults {
	Defaults::of(&app.session.settings.sqlite, app.theme == stencil_kit::Theme::Dark)
}

/// Opens the manager on grid column `col` of block `id`'s current table
/// (DB4S `editCondFormats`).
pub fn open(app: &mut Tern, id: u64, col: usize) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let Some(tab) = super::tab(view) else { return };
	let table = tab.table.clone();
	let root = view.root;
	let name = super::filters::column_name(app, id, col).unwrap_or_else(|| String::from("rowid"));
	let formats = super::super::block_of(&app.session, id)
		.and_then(|b| b.project.settings(&table))
		.and_then(|s| s.cond_formats.get(&col).cloned())
		.unwrap_or_default();
	close(app, id);
	let dialog = Dialog::<Tern>::new(tr!("sqlite.browse_condformats.conditional_formats_for_name", name = stencil_i18n::Arg::display(&(name))))
		.subtitle(tr!("sqlite.browse_condformats.value_first_matching_format_wins", value = stencil_i18n::Arg::display(&(table.name))))
		.icon(stencil_tern_icons::Icon::Palette)
		.size(DialogSize::Lg)
		.primary(tr!("sqlite.browse_condformats.save"), move |app: &mut Tern| save(app, id))
		.button(tr!("sqlite.browse_condformats.add_format"), Side::Lead, move |app: &mut Tern| add(app, id))
		.button_titled(
			tr!("sqlite.browse_condformats.reset"),
			tr!("sqlite.browse_condformats.remove_every_format_of_this_column"),
			Side::Lead,
			move |app: &mut Tern| {
				ask_reset(app, id);
			},
		)
		.cancel(tr!("sqlite.browse_condformats.cancel"))
		.on_close(move |app: &mut Tern| {
			if let Some(view) = app.stage.sqlite_mut(id) {
				view.browse.columns.condfmt = None;
			}
		})
		.open(&mut app.ui, root);
	let ui = &mut app.ui;
	let list = ui!(ui, dialog.body => <div class="sq-cf-list" role="list" aria-label={tr!("sqlite.browse_condformats.conditional_formats")}/>).root;
	form::help(
		ui,
		dialog.body,
		&tr!("sqlite.browse_condformats.conditions_use_the_filter_grammar_5_null"),
	);
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.browse.columns.condfmt =
			Some(Editor { col, formats, dialog, list, samples: Vec::new(), confirm: None });
	}
	render(app, id);
	if let Some(d) = app
		.stage
		.sqlite(id)
		.and_then(|v| v.browse.columns.condfmt.as_ref())
		.map(|e| e.dialog)
	{
		d.focus_first(&mut app.ui);
	}
}

/// Closes the manager without saving.
pub fn close(app: &mut Tern, id: u64) {
	let Some(editor) = app
		.stage
		.sqlite_mut(id)
		.and_then(|v| v.browse.columns.condfmt.take())
	else {
		return;
	};
	if let Some(c) = editor.confirm {
		c.close(&mut app.ui);
	}
	editor.dialog.close(&mut app.ui);
}

/// Runs `f` on the open editor of block `id`.
fn edit(app: &mut Tern, id: u64, f: impl FnOnce(&mut Editor)) {
	if let Some(e) = app
		.stage
		.sqlite_mut(id)
		.and_then(|v| v.browse.columns.condfmt.as_mut())
	{
		f(e);
	}
}

/// Changes format `i` with `f` and repaints its sample.
fn set(app: &mut Tern, id: u64, i: usize, f: impl FnOnce(&mut CondFormat)) {
	let mut sample = None;
	edit(app, id, |e| {
		if let Some(format) = e.formats.get_mut(i) {
			f(format);
			sample = Some(format.clone());
		}
	});
	let Some(format) = sample else { return };
	let node = app
		.stage
		.sqlite(id)
		.and_then(|v| v.browse.columns.condfmt.as_ref())
		.and_then(|e| e.samples.get(i).copied());
	if let Some(node) = node {
		paint_sample(&mut app.ui, node, &format);
	}
}

/// Rebuilds the list from the formats.
fn render(app: &mut Tern, id: u64) {
	let Some(editor) = app
		.stage
		.sqlite(id)
		.and_then(|v| v.browse.columns.condfmt.as_ref())
	else {
		return;
	};
	let (list, formats) = (editor.list, editor.formats.clone());
	let grid_pt = f32::from(app.session.settings.sqlite.browse_font_size);
	let ui = &mut app.ui;
	for child in ui.children(list).to_vec() {
		ui.remove(child);
	}
	let mut samples = Vec::with_capacity(formats.len());
	if formats.is_empty() {
		ui!(ui, list =>
			<div class="sq-cf-empty">
				<span class="sq-ring"><i:palette/></span>
				<div class="sq-empty-t">{tr!("sqlite.browse_condformats.no_conditional_formats")}</div>
				<div class="sq-empty-s">{tr!("sqlite.browse_condformats.add_one_to_color_the_cells_whose")}</div>
			</div>
		);
	}
	let n = formats.len();
	for (i, f) in formats.iter().enumerate() {
		samples.push(row(ui, list, id, i, n, f, grid_pt));
	}
	edit(app, id, |e| e.samples = samples);
}

/// One format's row; returns its sample.
fn row(
	ui: &mut Ui<Tern>,
	list: NodeId,
	id: u64,
	i: usize,
	n: usize,
	f: &CondFormat,
	grid_pt: f32,
) -> NodeId {
	let r = ui!(ui, list =>
		<div class="sq-cf-row" role="listitem">
			<span class="sq-cf-n">{format!("{}", i + 1)}</span>
			<span ref=cond class="sq-cf-cond"/>
			<span ref=sample class="sq-cf-sample">{tr!("sqlite.browse_condformats.sample_123")}</span>
			<span ref=colors class="sq-cf-colors"/>
			<span ref=font class="sq-cf-font"/>
			<span ref=size class="sq-cf-size"/>
			<span ref=styles class="sq-cf-styles"/>
			<span ref=align class="sq-cf-align"/>
			<span class="sq-cf-acts">
				<button ref=up class="icon-btn sq-hb" aria-label={tr!("sqlite.browse_condformats.move_up")} title={tr!("sqlite.browse_condformats.move_up")}
					on:click={move |app: &mut Tern, _| shift(app, id, i, true)}><i:chev-up/></button>
				<button ref=down class="icon-btn sq-hb" aria-label={tr!("sqlite.browse_condformats.move_down")} title={tr!("sqlite.browse_condformats.move_down")}
					on:click={move |app: &mut Tern, _| shift(app, id, i, false)}><i:arrow-down/></button>
				<button class="icon-btn sq-hb danger" aria-label={tr!("sqlite.browse_condformats.remove_format")} title={tr!("sqlite.browse_condformats.remove_format")}
					on:click={move |app: &mut Tern, _| remove(app, id, i)}><i:trash/></button>
			</span>
		</div>
	);
	if i == 0 {
		ui.set_attr(r.up, "disabled", "");
	}
	if i + 1 == n {
		ui.set_attr(r.down, "disabled", "");
	}
	paint_sample(ui, r.sample, f);
	let cond = stencil_kit::TextField::<Tern>::default()
		.sm(true)
		.value(f.filter.clone())
		.placeholder(tr!("sqlite.browse_condformats.any_value"))
		.label(tr!("sqlite.browse_condformats.condition"))
		.on_input(move |app: &mut Tern, v: &str| {
			let v = v.to_owned();
			set(app, id, i, |f| f.filter = v);
		})
		.mount(ui, r.cond);
	ui.set_attr(cond.input, "spellcheck", "false");
	ColorWell::<Tern>::default()
		.label(tr!("sqlite.browse_condformats.text_color"))
		.value(Some(f.fg.clone()))
		.on_change(move |app: &mut Tern, c: &Option<String>| {
			if let Some(c) = c.clone() {
				set(app, id, i, |f| f.fg = c);
			}
		})
		.mount(ui, r.colors);
	ColorWell::<Tern>::default()
		.label(tr!("sqlite.browse_condformats.background"))
		.value(Some(f.bg.clone()))
		.on_change(move |app: &mut Tern, c: &Option<String>| {
			if let Some(c) = c.clone() {
				set(app, id, i, |f| f.bg = c);
			}
		})
		.mount(ui, r.colors);
	Combo::<Tern>::default()
		.sm(true)
		.label(tr!("sqlite.browse_condformats.font"))
		.placeholder(tr!("sqlite.browse_condformats.grid_font"))
		.value(f.font.clone())
		.suggestions(FONTS.map(String::from).to_vec())
		.on_change(move |app: &mut Tern, v: &str| {
			let v = v.trim().to_owned();
			set(app, id, i, |f| f.font = v);
		})
		.mount(ui, r.font);
	#[expect(clippy::cast_possible_truncation, reason = "point sizes are tiny")]
	let size = if f.size > 0.0 { f.size } else { grid_pt }.round() as i64;
	NumberField::<Tern>::default()
		.sm(true)
		.label(tr!("sqlite.browse_condformats.size"))
		.number(size.max(1))
		.range(NumberRange { min: 1, max: 96, step: 1 })
		.unit("pt")
		.on_change(move |app: &mut Tern, &v: &i64| {
			#[expect(clippy::cast_precision_loss, reason = "point sizes are tiny")]
			set(app, id, i, |f| f.size = v as f32);
		})
		.mount(ui, r.size);
	for (label, on, which) in
		[("Bold", f.bold, 0_u8), ("Italic", f.italic, 1), ("Underline", f.underline, 2)]
	{
		Checkbox::<Tern>::default()
			.label(label)
			.checked(on)
			.on_change(move |app: &mut Tern, &on: &bool| {
				set(app, id, i, |f| match which {
					0 => f.bold = on,
					1 => f.italic = on,
					_ => f.underline = on,
				});
			})
			.mount(ui, r.styles);
	}
	Select::<Tern, Align>::default()
		.sm(true)
		.label(tr!("sqlite.browse_condformats.alignment"))
		.options(
			Align::ALL
				.iter()
				.map(|a| SelectOption::new(*a, a.label()))
				.collect(),
		)
		.value(f.align)
		.on_change(move |app: &mut Tern, a: &Align| {
			let a = *a;
			set(app, id, i, |f| f.align = a);
		})
		.mount(ui, r.align);
	r.sample
}

/// Shows format `f`'s look on its sample.
fn paint_sample(ui: &mut Ui<Tern>, node: NodeId, f: &CondFormat) {
	let mut style = InlineStyle::new();
	if !f.fg.is_empty() {
		style = style.with_text(P::Color, &f.fg);
	}
	if !f.bg.is_empty() {
		style = style.with_text(P::Background, &f.bg);
	}
	if !f.font.is_empty() {
		style = style.with(
			P::FontFamily,
			Value::FontFamilies([FontFamily::Named(f.font.replace('"', ""))].into()),
		);
	}
	if f.size > 0.0 {
		style = style.with(P::FontSize, f.size * 4.0 / 3.0);
	}
	let align = match f.align {
		Align::Left | Align::Justify => K::Left,
		Align::Center => K::Center,
		Align::Right => K::Right,
	};
	let style = style
		.with(P::FontWeight, if f.bold { 600.0 } else { 400.0 })
		.with(P::FontStyle, if f.italic { K::Italic } else { K::Normal })
		.with_text(P::TextDecoration, if f.underline { "underline" } else { "none" })
		.with(P::TextAlign, align);
	// Inline declarations go through `set_style` (a `style` attribute is
	// not parsed into them).
	ui.set_style(node, style);
}

/// Presses the open manager's Add format (or, `primary`, Save) button
/// (scripts).
pub fn press(app: &mut Tern, id: u64, primary: bool) {
	if primary { save(app, id) } else { add(app, id) }
}

/// Add: a conditionless format with the grid's look and the next serial
/// background (DB4S `addNewItem`), at the end.
fn add(app: &mut Tern, id: u64) {
	let d = defaults(app);
	let align = app
		.stage
		.sqlite(id)
		.and_then(|v| Some((super::tab(v)?, v.browse.columns.condfmt.as_ref()?.col)))
		.map_or(Align::Left, |(tab, col)| fmt::natural_align(tab, col));
	edit(app, id, |e| {
		let serial = e.formats.len();
		e.formats.push(fmt::from_filter("", &d, serial, align));
	});
	render(app, id);
}

/// Moves format `i` up or down one place.
fn shift(app: &mut Tern, id: u64, i: usize, up: bool) {
	edit(app, id, |e| {
		let j = if up {
			i.checked_sub(1)
		} else {
			Some(i + 1).filter(|&j| j < e.formats.len())
		};
		if let Some(j) = j {
			e.formats.swap(i, j);
		}
	});
	render(app, id);
}

/// Removes format `i`.
fn remove(app: &mut Tern, id: u64, i: usize) {
	edit(app, id, |e| {
		if i < e.formats.len() {
			e.formats.remove(i);
		}
	});
	render(app, id);
}

/// Reset: asks, then empties the list (DB4S's Reset button).
fn ask_reset(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let root = view.root;
	if view
		.browse
		.columns
		.condfmt
		.as_ref()
		.is_none_or(|e| e.formats.is_empty())
	{
		return;
	}
	let confirm = Dialog::<Tern>::new(tr!("sqlite.browse_condformats.clear_all_conditional_formats_of_this_column"))
		.size(DialogSize::Sm)
		.danger(true)
		.primary(tr!("sqlite.browse_condformats.clear_all"), move |app: &mut Tern| {
			let mut handle = None;
			edit(app, id, |e| {
				e.formats.clear();
				handle = e.confirm.take();
			});
			if let Some(h) = handle {
				h.close(&mut app.ui);
			}
			render(app, id);
		})
		.on_close(move |app: &mut Tern| edit(app, id, |e| e.confirm = None))
		.body(|ui, body| {
			form::help(
				ui,
				body,
				&tr!("sqlite.browse_condformats.every_format_in_the_list_goes_nothing"),
			);
		})
		.open(&mut app.ui, root);
	edit(app, id, |e| e.confirm = Some(confirm));
}

/// Save: the list becomes the column's formats.
fn save(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let Some(table) = super::tab(view).map(|t| t.table.clone()) else {
		return;
	};
	let Some(editor) = view.browse.columns.condfmt.as_ref() else {
		return;
	};
	let (col, formats, dialog) = (editor.col, editor.formats.clone(), editor.dialog);
	let count = formats.len();
	app.session.update_sqlite_project(id, |p| {
		let s = p.settings_mut(&table);
		if formats.is_empty() {
			s.cond_formats.remove(&col);
		} else {
			s.cond_formats.insert(col, formats);
		}
	});
	dialog.close(&mut app.ui);
	if let Some(view) = app.stage.sqlite_mut(id) {
		view.browse.columns.condfmt = None;
	}
	super::requery(app, id);
	let detail = match count {
		0 => tr!("sqlite.browse_condformats.none_left").into_owned(),
		n => tr!("sqlite.browse_condformats.count_plural_one_format_other_formats", count = n),
	};
	stencil_kit::toast_level(
		&mut app.ui,
		stencil_kit::ToastLevel::Success,
		&tr!("sqlite.browse_condformats.saved_conditional_formats"),
		&detail,
	);
}

/// Use for Conditional Format (DB4S `addCondFormatFromFilter`): the
/// filter text of grid column `col` becomes a format of that column.
pub fn add_from_filter(app: &mut Tern, id: u64, col: usize, filter: &str) {
	let d = defaults(app);
	let escape = super::escape(&app.session.settings.sqlite);
	let Some((table, align)) = app
		.stage
		.sqlite(id)
		.and_then(super::tab)
		.map(|t| (t.table.clone(), fmt::natural_align(t, col)))
	else {
		return;
	};
	app.session.update_sqlite_project(id, |p| {
		let s = p.settings_mut(&table);
		let serial = fmt::serial_count(s);
		format::add_to(
			s.cond_formats.entry(col).or_default(),
			fmt::from_filter(filter, &d, serial, align),
			escape,
		);
	});
	super::requery(app, id);
	stencil_kit::toast_level(
		&mut app.ui,
		stencil_kit::ToastLevel::Success,
		&tr!("sqlite.browse_condformats.added_a_conditional_format"),
		filter,
	);
}

/// Clear All Conditional Formats of grid column `col` (DB4S
/// `clearAllCondFormats`).
pub fn clear_column(app: &mut Tern, id: u64, col: usize) {
	let Some(table) = app
		.stage
		.sqlite(id)
		.and_then(super::tab)
		.map(|t| t.table.clone())
	else {
		return;
	};
	app.session.update_sqlite_project(id, |p| {
		p.settings_mut(&table).cond_formats.remove(&col);
	});
	super::requery(app, id);
	stencil_kit::toast_level(
		&mut app.ui,
		stencil_kit::ToastLevel::Success,
		&tr!("sqlite.browse_condformats.cleared_conditional_formats"),
		"",
	);
}
