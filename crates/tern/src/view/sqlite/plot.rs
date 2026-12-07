//! The Plot sheet (DB4S's Plot dock): a chart of the browsed table's or the
//! current query result's columns.
//!
//! The plot follows the grid the block shows: Execute SQL's results while
//! that area shows, else Browse Data's table (`browse::plot_feed`,
//! `execute::plot_feed` hand over the model's rows as a [`Feed`]). It
//! plots the rows the grid has fetched; Load all fetches the rest (DB4S's
//! `completeCache`), and the button wears the warning tone while some are
//! missing.
//!
//! ```text
//! .sq-plot
//!   .sq-pl-head   source · rows        [Load all] [save] [⋯]
//!   .sq-pl-chart  <svg> grid, frame, series, ticks; legend, readout, band
//!   .sq-pl-opts   Line [Line ▾]  Points [None ▾]
//!   .sq-pl-cols   Column  type   X ○  Y1 ☐●  Y2 ☐●   (Row # first)
//! ```
//!
//! Columns are typed from their first ten rows ([`chart::guess`]): one
//! may be X (numbers, dates, date-times, times or labels — labels draw
//! bars, grouped or stacked), numeric ones Y1 or Y2 with a color each.
//! A table's choices persist in its project settings (`.sqbpro`
//! `plot_x_axis`/`plot_y_axes`, plus the context menu's toggles); a
//! result's last for the session and are kept by column name across runs.
//!
//! Pointer: hover reads out the nearest point; a click selects its row in
//! the grid, ⇧-drag the rows across the span (DB4S's data-range
//! selection); drag pans, the wheel zooms about the pointer (⇧ X only, ⌥
//! Y only), a double-click fits again. The grid's selection lights its points
//! up ([`follow_selection`]). Save as PNG, JPG, BMP, PDF (vector, [`pdf`]) or
//! SVG; Copy puts the chart on the clipboard. Long series are decimated for
//! drawing. The line type and point shape persist in the settings (DB4S
//! `PlotDock/lineType`, `pointShape`: Line and Disc at first); a series
//! starts with them.

pub mod chart;
pub mod pdf;
mod phone;

use std::{
	fmt,
	num::NonZero,
	ops::Range as Span,
	path::{Path, PathBuf},
	str::FromStr,
};

use stencil_db::sqlite::{
	ObjectId, Value,
	project::{LineStyle, PlotSeries, PlotSettings, PointShape},
	rows::RowCache,
};
#[cfg(native)]
use stencil_harness::{CommandError, Settle};
use stencil_i18n::tr;
use stencil_kit::{
	Chip, ColorPicker, ColorPickerHandle, Empty, MenuItem, Select, SelectHandle, SelectOption,
	ToastLevel,
};
use stencil_math::{Rect, Size, Vec2};
use stencil_system::{DialogResult, FileFilter, SaveDialog};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, InlineStyle, NodeId, SvgElement, Tag, Ui, css::Property as P, ui,
};
use stencil_window::grammar::{Arg, Grammar, OnOff};

use self::chart::{ColumnType, Data, Options, Scene, Series, YAxis, Zoom};
use super::SqliteView;
use crate::{
	session::sqlite::{Area, Sheet, SqliteBlock},
	settings::sqlite::SqliteSettings,
	view::{Tern, keymap::sqlite::plot::Key as Chord},
};

/// A grid's rows, as its model holds them.
#[derive(Clone, Copy)]
pub enum Rows<'a> {
	/// Fetched page by page (Browse Data).
	Cache(&'a RowCache<Vec<Value>>),
	/// All at hand.
	Dense(&'a [Vec<Value>]),
}

impl<'a> Rows<'a> {
	/// The loaded rows with their model row numbers, in order.
	fn each(self) -> Box<dyn Iterator<Item = (usize, &'a [Value])> + 'a> {
		match self {
			Self::Cache(cache) => {
				Box::new(cache.runs().flat_map(move |run| {
					run.filter_map(move |i| cache.get(i).map(|r| (i, r.as_slice())))
				}))
			},
			Self::Dense(rows) => Box::new(rows.iter().map(Vec::as_slice).enumerate()),
		}
	}
}

/// What a grid shows, for plotting: `browse::plot_feed` and
/// `execute::plot_feed` answer it.
pub struct Feed<'a> {
	/// The browsed table, whose plot settings persist (`None`: results).
	pub table:   Option<&'a ObjectId>,
	/// The model's columns.
	pub columns: &'a [String],
	/// The model's rows.
	pub rows:    Rows<'a>,
	/// Values before column 0 in each row (1 for a leading rowid).
	pub offset:  usize,
	/// The row count, when known.
	pub total:   Option<usize>,
	/// Bumps whenever the rows or columns change.
	pub seq:     u64,
}

/// Series colors handed out in turn (DB4S `nextSerialColor`): the data
/// palette.
pub const PALETTE: [&str; 10] = stencil_db::sqlite::format::DATA;

/// DB4S's warning when a step or impulse style meets unsorted X.
const CURVES: &str = "There are curves in this plot and the selected line style can only be \
                      applied to graphs sorted by X. Either sort the table or query by X to \
                      remove curves or select one of the styles supported by curves: None or Line.";

/// Where the plotted rows come from.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Origin {
	/// A browsed table or view (its settings persist).
	Table(ObjectId),
	/// The current SQL tab's results.
	Results,
}

/// A plottable column (or the row number).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
	/// Its name (`Row #` for the row number).
	pub name: String,
	/// What it holds.
	pub ty:   ColumnType,
	/// Its model column (`None`: the row number).
	index:    Option<usize>,
}

/// A drag on the chart.
#[derive(Clone, Copy, Debug)]
struct Drag {
	/// Where it started (chart px).
	start: Vec2,
	/// Where it is.
	last:  Vec2,
	/// ⇧ held: select the span instead of panning.
	span:  bool,
	/// It moved past a click.
	moved: bool,
	/// The ranges at the start.
	zoom:  Zoom,
}

/// What the data was built from, to skip unchanged rebuilds.
#[derive(Clone, Debug, PartialEq)]
struct Built {
	origin:   Origin,
	seq:      u64,
	settings: PlotSettings,
	null:     String,
}

/// What the chart was drawn from, to skip unchanged draws.
#[derive(Clone, Debug, PartialEq)]
struct Drawn {
	built:    u64,
	size:     [i32; 2],
	zoom:     Zoom,
	options:  Options,
	selected: Span<usize>,
	hover:    Option<(usize, usize)>,
}

/// The Plot sheet.
pub struct PlotView {
	/// `.sq-sheet-pane.sq-plot`.
	pub root:  NodeId,
	/// The block.
	id:        u64,
	/// The empty state.
	empty:     NodeId,
	/// Its text.
	empty_t:   NodeId,
	/// Its detail.
	empty_s:   NodeId,
	/// Everything else.
	main:      NodeId,
	/// The source line.
	caption:   NodeId,
	/// Load all.
	load:      NodeId,
	/// The chart box.
	chart:     NodeId,
	/// Its `<svg>`.
	svg:       NodeId,
	/// The grid.
	grid:      NodeId,
	/// The frame.
	frame:     NodeId,
	/// The series' paths.
	layers:    NodeId,
	/// Selected points.
	marks:     NodeId,
	/// The hovered point.
	cursor:    NodeId,
	/// Tick and axis labels.
	ticks:     NodeId,
	/// The ⇧-drag span.
	band:      NodeId,
	/// The legend.
	legend:    NodeId,
	/// The hover readout.
	readout:   NodeId,
	/// The note over an empty chart.
	hint:      NodeId,
	/// Line type.
	line_sel:  SelectHandle<Tern, LineStyle>,
	/// Point shape.
	shape_sel: SelectHandle<Tern, PointShape>,
	/// The column rows.
	list:      NodeId,
	/// What the plot shows now.
	origin:    Option<Origin>,
	/// The settings in force.
	settings:  PlotSettings,
	/// The results' settings (kept by name across runs).
	results:   PlotSettings,
	/// The plottable columns.
	columns:   Vec<Column>,
	/// The data.
	data:      Option<Data>,
	/// Model row of each data row.
	rows:      Vec<usize>,
	/// Bumps with every rebuild.
	built_seq: u64,
	/// The last build's inputs.
	built:     Option<Built>,
	/// The last draw's inputs.
	drawn:     Option<Drawn>,
	/// The column list's inputs.
	listed:    Option<(Vec<Column>, PlotSettings)>,
	/// The laid-out chart.
	scene:     Option<Scene>,
	/// Zoom and pan.
	zoom:      Zoom,
	/// The chart's size (px).
	size:      Size,
	/// The rows the grid has selected (their points are highlighted).
	selected:  Span<usize>,
	/// The hovered series and data row.
	hover:     Option<(usize, usize)>,
	/// The drag in progress.
	drag:      Option<Drag>,
	/// Rows fetched, and of how many.
	loaded:    (usize, Option<usize>),
	/// The open color picker.
	picker:    Option<ColorPickerHandle>,
	/// The line type new series get.
	line:      LineStyle,
	/// The point shape new series get.
	shape:     PointShape,
	/// The phone's page.
	phone:     phone::Phone,
}

/// What block `id`'s plot page plots, for Back: the table's name.
pub fn phone_source(app: &Tern, id: u64) -> String {
	match app.stage.sqlite(id).and_then(|v| v.plot.origin.as_ref()) {
		Some(Origin::Table(t)) => t.name.clone(),
		_ => tr!("sqlite.plot.results").into_owned(),
	}
}

/// Block `id`'s plot page holds sideways row `row` for its readout
/// (`None`: lets go).
pub fn phone_readout(app: &mut Tern, id: u64, row: Option<usize>) {
	phone::readout(app, id, row);
}

/// Mounts block `id`'s Plot sheet into `parent`.
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, id: u64) -> PlotView {
	let r = ui!(ui, parent =>
		<section class="sq-sheet-pane sq-plot" aria-label={tr!("sqlite.plot.plot")}>
			<div ref=empty class="sq-empty"/>
			<div ref=main class="sq-pl">
				<div class="sq-pl-head">
					<span ref=caption class="sq-pl-cap"/>
					<span class="sq-sp"/>
					<button ref=load class="btn sm quiet sq-pl-load"
						on:click={move |app: &mut Tern, _| load_all(app, id)}><i:download/>{tr!("sqlite.plot.load_all")}</button>
					<button ref=save class="icon-btn sq-hb" aria-label={tr!("sqlite.plot.save_plot")} title={tr!("sqlite.plot.save_plot_as_png_jpg_pdf_bmp")}
						on:click={move |app: &mut Tern, _| ask_save(app, id)}><i:save/></button>
					<button class="icon-btn sq-hb" aria-label={tr!("sqlite.plot.plot_options")} title={tr!("sqlite.plot.plot_options")}
						on:click={move |app: &mut Tern, ev| options_menu(app, id, ev)}><i:more/></button>
				</div>
				<div ref=chart class="sq-pl-chart" tabindex="0" role="img" aria-label={tr!("sqlite.plot.plot")}
					on:pointerdown={move |app: &mut Tern, ev| down(app, id, ev)}
					on:pointermove={move |app: &mut Tern, ev| moved(app, id, ev)}
					on:pointerup={move |app: &mut Tern, ev| up(app, id, ev)}
					on:pointerleave={move |app: &mut Tern, _| left(app, id)}
					on:wheel={move |app: &mut Tern, ev| wheel(app, id, ev)}
					on:dblclick={move |app: &mut Tern, _| reset_view(app, id)}>
					<svg ref=svg class="sq-pl-svg" aria-hidden="true">
						<path ref=grid class="sq-pl-grid"/>
						<rect ref=frame class="sq-pl-frame"/>
						<g ref=layers/>
						<path ref=marks class="sq-pl-marks"/>
						<path ref=cursor class="sq-pl-cursor"/>
						<g ref=ticks class="sq-pl-ticks"/>
					</svg>
					<div ref=band class="sq-pl-band"/>
					<div ref=legend class="sq-pl-legend"/>
					<div ref=readout class="sq-pl-readout" role="status"/>
					<div ref=hint class="sq-pl-hint"/>
				</div>
				<div ref=opts class="sq-pl-opts"/>
				<div class="sq-pl-cols" role="table" aria-label={tr!("sqlite.plot.plot_columns")}>
					<div class="sq-pl-row hd" role="row">
						<span class="sq-pl-name" role="columnheader">{tr!("sqlite.plot.column")}</span>
						<span class="sq-pl-c" role="columnheader">"X"</span>
						<span class="sq-pl-c" role="columnheader">"Y1"</span>
						<span class="sq-pl-c" role="columnheader">"Y2"</span>
					</div>
					<div ref=list class="sq-pl-list"/>
				</div>
			</div>
		</section>
	);
	Empty::<Tern>::default()
		.icon(Icon::Chart)
		.title(tr!("sqlite.plot.nothing_to_plot"))
		.body(tr!("sqlite.plot.browse_a_table_or_run_a_query"))
		.skin(stencil_kit::EmptySkin {
			root: "sq-empty",
			icon: "sq-ring",
			title: "sq-empty-t",
			body: "sq-empty-s",
			..Default::default()
		})
		.mount_into(ui, r.empty);
	let empty_t = ui
		.children(r.empty)
		.iter()
		.copied()
		.find(|&node| ui.has_class(node, "sq-empty-t"))
		.expect("empty title");
	let empty_s = ui
		.children(r.empty)
		.iter()
		.copied()
		.find(|&node| ui.has_class(node, "sq-empty-s"))
		.expect("empty body");
	let line_sel = Select::default()
		.options(
			LineStyle::ALL
				.iter()
				.map(|s| SelectOption::new(*s, display_line_label(*s)))
				.collect(),
		)
		.value(LineStyle::Line)
		.label(tr!("sqlite.plot.line_type"))
		.sm(true)
		.on_change(move |app: &mut Tern, style: &LineStyle| set_line(app, id, *style))
		.mount(ui, r.opts);
	let shape_sel = Select::default()
		.options(
			PointShape::CHOICES
				.iter()
				.map(|s| SelectOption::new(*s, display_shape_label(*s)))
				.collect(),
		)
		.value(PointShape::Disc)
		.label(tr!("sqlite.plot.point_shape"))
		.sm(true)
		.on_change(move |app: &mut Tern, shape: &PointShape| set_shape(app, id, *shape))
		.mount(ui, r.opts);
	ui.set_attr(line_sel.root(), "title", tr!("sqlite.plot.line_type_how_points_connect"));
	ui.set_attr(shape_sel.root(), "title", tr!("sqlite.plot.point_shape_the_marker_at_each_point"));
	// The X choices are one radio group: one Tab stop, ↑↓ choose.
	ui.set_attr(r.list, "role", "radiogroup");
	ui.set_attr(r.list, "aria-label", tr!("sqlite.plot.x_axis"));
	stencil_kit::focus::roving(ui, r.list, stencil_kit::focus::Axis::Column);
	let phone = phone::mount(ui, r.root, id);
	PlotView {
		root: r.root,
		id,
		empty: r.empty,
		empty_t,
		empty_s,
		main: r.main,
		caption: r.caption,
		load: r.load,
		chart: r.chart,
		svg: r.svg,
		grid: r.grid,
		frame: r.frame,
		layers: r.layers,
		marks: r.marks,
		cursor: r.cursor,
		ticks: r.ticks,
		band: r.band,
		legend: r.legend,
		readout: r.readout,
		hint: r.hint,
		line_sel,
		shape_sel,
		list: r.list,
		origin: None,
		settings: PlotSettings::default(),
		results: PlotSettings::default(),
		columns: Vec::new(),
		data: None,
		rows: Vec::new(),
		built_seq: 0,
		built: None,
		drawn: None,
		listed: None,
		scene: None,
		zoom: Zoom::default(),
		size: Size::ZERO,
		selected: 0..0,
		hover: None,
		drag: None,
		loaded: (0, None),
		picker: None,
		line: LineStyle::Line,
		shape: PointShape::Disc,
		phone,
	}
}

/// DB4S's name of a line type.
pub const fn line_label(style: LineStyle) -> &'static str {
	match style {
		LineStyle::None => "None",
		LineStyle::Line => "Line",
		LineStyle::StepLeft => "StepLeft",
		LineStyle::StepRight => "StepRight",
		LineStyle::StepCenter => "StepCenter",
		LineStyle::Impulse => "Impulse",
	}
}

fn display_line_label(style: LineStyle) -> std::borrow::Cow<'static, str> {
	match style {
		LineStyle::None => tr!("sqlite.plot.none"),
		LineStyle::Line => tr!("sqlite.plot.line"),
		LineStyle::StepLeft => tr!("sqlite.plot.stepleft"),
		LineStyle::StepRight => tr!("sqlite.plot.stepright"),
		LineStyle::StepCenter => tr!("sqlite.plot.stepcenter"),
		LineStyle::Impulse => tr!("sqlite.plot.impulse"),
	}
}

/// DB4S's name of a point shape.
pub const fn shape_label(shape: PointShape) -> &'static str {
	match shape {
		PointShape::None => "None",
		PointShape::Dot => "Dot",
		PointShape::Cross => "Cross",
		PointShape::Plus => "Plus",
		PointShape::Circle => "Circle",
		PointShape::Disc => "Disc",
		PointShape::Square => "Square",
		PointShape::Diamond => "Diamond",
		PointShape::Star => "Star",
		PointShape::Triangle => "Triangle",
		PointShape::TriangleInverted => "TriangleInverted",
		PointShape::CrossSquare => "CrossSquare",
		PointShape::PlusSquare => "PlusSquare",
		PointShape::CrossCircle => "CrossCircle",
		PointShape::PlusCircle => "PlusCircle",
		PointShape::Peace => "Peace",
	}
}

fn display_shape_label(shape: PointShape) -> std::borrow::Cow<'static, str> {
	match shape {
		PointShape::None => tr!("sqlite.plot.none"),
		PointShape::Dot => tr!("sqlite.plot.dot"),
		PointShape::Cross => tr!("sqlite.plot.cross"),
		PointShape::Plus => tr!("sqlite.plot.plus"),
		PointShape::Circle => tr!("sqlite.plot.circle"),
		PointShape::Disc => tr!("sqlite.plot.disc"),
		PointShape::Square => tr!("sqlite.plot.square"),
		PointShape::Diamond => tr!("sqlite.plot.diamond"),
		PointShape::Star => tr!("sqlite.plot.star"),
		PointShape::Triangle => tr!("sqlite.plot.triangle"),
		PointShape::TriangleInverted => tr!("sqlite.plot.triangleinverted"),
		PointShape::CrossSquare => tr!("sqlite.plot.crosssquare"),
		PointShape::PlusSquare => tr!("sqlite.plot.plussquare"),
		PointShape::CrossCircle => tr!("sqlite.plot.crosscircle"),
		PointShape::PlusCircle => tr!("sqlite.plot.pluscircle"),
		PointShape::Peace => tr!("sqlite.plot.peace"),
	}
}

/// The feed of the grid block `view` plots: the results while Execute SQL
/// shows, else the browsed table.
fn feed(view: &SqliteView, area: Area) -> Option<Feed<'_>> {
	if area == Area::Execute {
		super::execute::plot_feed(view)
	} else {
		super::browse::plot_feed(view)
	}
}

/// The settings `origin` plots with.
fn settings_of(view: &PlotView, block: &SqliteBlock, origin: &Origin) -> PlotSettings {
	match origin {
		Origin::Table(table) => block
			.project
			.settings(table)
			.map_or_default(|s| s.plot.clone()),
		Origin::Results => view.results.clone(),
	}
}

/// The plottable columns of `feed` (DB4S's column tree): `Row #` first
/// when any column qualifies, then every column with rows.
fn columns(feed: &Feed<'_>) -> Vec<Column> {
	let mut out = Vec::new();
	for (i, name) in feed.columns.iter().enumerate() {
		let values = feed.rows.each().filter_map(|(_, r)| r.get(feed.offset + i));
		if let Some(ty) = chart::guess(values) {
			out.push(Column { name: name.clone(), ty, index: Some(i) });
		}
	}
	if !out.is_empty() {
		out.insert(0, Column {
			name:  String::from(chart::ROW_NUMBER),
			ty:    ColumnType::Numeric,
			index: None,
		});
	}
	out
}

/// The data `settings` ask of `feed`: X and the active numeric Y series;
/// `None` without an X. Also each data row's model row.
fn build(
	feed: &Feed<'_>,
	columns: &[Column],
	settings: &PlotSettings,
	null: &str,
) -> Option<(Data, Vec<usize>)> {
	let x_col = columns.iter().find(|c| c.name == settings.x_axis)?;
	let loaded: Vec<(usize, &[Value])> = feed.rows.each().collect();
	let at = |row: &[Value], col: &Column| -> Option<Value> {
		col.index.and_then(|i| row.get(feed.offset + i).cloned())
	};
	let mut x = Vec::with_capacity(loaded.len());
	let mut labels = Vec::new();
	for (n, (model_row, row)) in loaded.iter().enumerate() {
		match (x_col.index, x_col.ty) {
			(None, _) => x.push((model_row + 1) as f64),
			(Some(_), ColumnType::Label) => {
				x.push((n + 1) as f64);
				let v = at(row, x_col).unwrap_or_default();
				labels.push(if v.is_null() {
					null.to_owned()
				} else {
					v.text().into_owned()
				});
			},
			(Some(_), ty) => x.push(chart::x_value(&at(row, x_col).unwrap_or_default(), ty)),
		}
	}
	let mut series = Vec::new();
	for (axis, map) in [(YAxis::Y1, &settings.y1), (YAxis::Y2, &settings.y2)] {
		for col in columns.iter().filter(|c| c.ty == ColumnType::Numeric) {
			let Some(s) = map.get(&col.name).filter(|s| s.active) else {
				continue;
			};
			let y = loaded
				.iter()
				.map(|(model_row, row)| match col.index {
					None => (model_row + 1) as f64,
					Some(_) => chart::y_value(&at(row, col).unwrap_or_default()),
				})
				.collect();
			series.push(Series {
				name: col.name.clone(),
				axis,
				color: if s.color.is_empty() {
					PALETTE[series.len() % PALETTE.len()].to_owned()
				} else {
					s.color.clone()
				},
				line: s.line_style,
				shape: s.point_shape,
				y,
			});
		}
	}
	let sorted = chart::is_sorted(&x);
	let data = Data { x_name: x_col.name.clone(), x_type: x_col.ty, x, labels, sorted, series };
	Some((data, loaded.iter().map(|(r, _)| *r).collect()))
}

/// Brings the sheet up to date with the view and its block.
pub fn sync(
	ui: &mut Ui<Tern>,
	view: &mut SqliteView,
	block: &SqliteBlock,
	settings: &SqliteSettings,
) {
	// Read the feed while the view is borrowed whole, then apply.
	let read = feed(view, block.area).map(|f| {
		let origin = f
			.table
			.map_or(Origin::Results, |t| Origin::Table(t.clone()));
		let plot = &view.plot;
		let wanted = settings_of(plot, block, &origin);
		let key = Built {
			origin:   origin.clone(),
			seq:      f.seq,
			settings: wanted.clone(),
			null:     settings.null_text.clone(),
		};
		let loaded = (f.rows.each().count(), f.total);
		if plot.built.as_ref() == Some(&key) {
			return (origin, key, loaded, None);
		}
		let cols = columns(&f);
		let built = build(&f, &cols, &wanted, &settings.null_text);
		(origin, key, loaded, Some((cols, built)))
	});
	let plot = &mut view.plot;
	match read {
		None => {
			plot.origin = None;
			plot.built = None;
			plot.data = None;
			plot.columns.clear();
			plot.rows.clear();
		},
		Some((origin, key, loaded, fresh)) => {
			if plot.origin.as_ref() != Some(&origin) {
				tracing::debug!(
					block = plot.id,
					results = origin == Origin::Results,
					"plot source changed"
				);
				plot.zoom = Zoom::default();
				plot.hover = None;
			}
			plot.loaded = loaded;
			plot.settings = key.settings.clone();
			if let Some((cols, built)) = fresh {
				plot.columns = cols;
				if let Some((data, rows)) = built {
					plot.data = Some(data);
					plot.rows = rows;
				} else {
					plot.data = None;
					plot.rows.clear();
				}
				plot.built_seq += 1;
				plot.hover = None;
				plot.built = Some(key);
			}
			plot.origin = Some(origin);
		},
	}
	// The persisted choices, unless a plotted series has its own (`show`).
	plot.line = default_line(settings);
	plot.shape = default_shape(settings);
	show(ui, plot);
	if super::phone_query::on(ui) {
		phone::sync(ui, plot);
	}
}

/// The line type new series get (DB4S `PlotDock/lineType`).
fn default_line(settings: &SqliteSettings) -> LineStyle {
	LineStyle::ALL
		.get(usize::from(settings.plot_line_type))
		.copied()
		.unwrap_or(LineStyle::Line)
}

/// The point shape new series get (DB4S `PlotDock/pointShape`).
fn default_shape(settings: &SqliteSettings) -> PointShape {
	PointShape::CHOICES
		.get(usize::from(settings.plot_point_shape))
		.copied()
		.unwrap_or(PointShape::Disc)
}

/// Advances block `id`'s plot (its chart follows the sheet's size);
/// whether frames are needed.
pub fn tick(app: &mut Tern, id: u64) -> bool {
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.sqlite_mut(id) else {
		return false;
	};
	if !ui.has_class(view.plot.root, "on") || view.plot.data.is_none() {
		return false;
	}
	let size = chart_size(ui, view.plot.chart);
	if (size.w - view.plot.size.w).abs() >= 1.0 || (size.h - view.plot.size.h).abs() >= 1.0 {
		draw(ui, &mut view.plot);
		return true;
	}
	false
}

/// The sheet's chrome, list and chart for its state.
fn show(ui: &mut Ui<Tern>, plot: &mut PlotView) {
	let has_columns = !plot.columns.is_empty();
	ui.toggle_class(plot.empty, "off", has_columns);
	ui.toggle_class(plot.main, "on", has_columns);
	if !has_columns {
		let (t, s) = match plot.origin {
			None => {
				(tr!("sqlite.plot.nothing_to_plot"), tr!("sqlite.plot.browse_a_table_or_run_a_query"))
			},
			Some(_) => (
				tr!("sqlite.plot.no_rows_to_plot"),
				tr!("sqlite.plot.the_table_or_result_is_empty_there"),
			),
		};
		ui.set_text(plot.empty_t, &t);
		ui.set_text(plot.empty_s, &s);
		return;
	}
	// Caption: the source and the rows.
	let source = match &plot.origin {
		Some(Origin::Table(t)) => t.name.clone(),
		_ => tr!("sqlite.plot.query_results").into_owned(),
	};
	let (loaded, total) = plot.loaded;
	let rows = match total {
		Some(total) if total > loaded => tr!(
			"sqlite.plot.loaded_of_total_rows",
			loaded = stencil_i18n::Arg::display(&(loaded)),
			total = stencil_i18n::Arg::display(&total)
		),
		_ => tr!("sqlite.plot.loaded_row_value", loaded = loaded),
	};
	ui.set_text(plot.caption, &format!("{source} · {rows}"));
	ui.set_attr(
		plot.caption,
		"title",
		tr!(
			"sqlite.plot.source_plotting_rows",
			source = stencil_i18n::Arg::display(&(source)),
			rows = stencil_i18n::Arg::display(&(rows))
		),
	);
	let partial = total.is_some_and(|t| t > loaded);
	ui.toggle_class(plot.load, "warn", partial);
	ui.set_attr(
		plot.load,
		"title",
		if partial {
			tr!("sqlite.plot.load_all_data_and_redraw_plot_warning")
		} else {
			tr!("sqlite.plot.load_all_data_and_redraw_plot")
		},
	);
	if partial {
		ui.remove_attr(plot.load, "disabled");
	} else {
		ui.set_attr(plot.load, "disabled", "");
	}
	// The combos follow the series; bars take neither.
	let bars = plot.data.as_ref().is_some_and(Data::bars);
	plot.line_sel.set_disabled(ui, bars);
	plot.shape_sel.set_disabled(ui, bars);
	if let Some(s) = plot
		.settings
		.y1
		.values()
		.chain(plot.settings.y2.values())
		.find(|s| s.active)
	{
		plot.line = s.line_style;
		plot.shape = s.point_shape;
	}
	plot.line_sel.set_value(ui, Some(plot.line));
	plot.shape_sel.set_value(ui, Some(plot.shape));
	list(ui, plot);
	draw(ui, plot);
}

/// The column rows: name and type, the X radio, the Y1 and Y2 boxes with
/// their colors.
fn list(ui: &mut Ui<Tern>, plot: &mut PlotView) {
	let key = (plot.columns.clone(), plot.settings.clone());
	if plot.listed.as_ref() == Some(&key) {
		return;
	}
	plot.listed = Some(key);
	let id = plot.id;
	let had_focus = super::tabs_focused(ui, plot.list);
	ui.clear_children(plot.list);
	let x_type = plot
		.columns
		.iter()
		.find(|c| c.name == plot.settings.x_axis)
		.map(|c| c.ty);
	for (i, col) in plot.columns.iter().enumerate() {
		let name = col.name.clone();
		let is_x = plot.settings.x_axis == col.name;
		let numeric = col.ty == ColumnType::Numeric;
		let row = ui!(ui, plot.list =>
			<div class="sq-pl-row" role="row" style={InlineStyle::new().with_var("--i", i)}>
				<span ref=name class="sq-pl-name" role="cell" title={col.name.clone()}>
					<span class="sq-pl-n">{col.name.clone()}</span>
				</span>
				<span ref=x class="sq-pl-c" role="cell"/>
				<span ref=y1 class="sq-pl-c" role="cell"/>
				<span ref=y2 class="sq-pl-c" role="cell"/>
			</div>
		);
		let ty = Chip::default()
			.class("sq-pl-ty")
			.label(col.ty.display_label())
			.mount(ui, row.name);
		ui.add_class(ty.root, type_code(col.ty));
		let n = name.clone();
		ui!(ui, row.x =>
			<button class="sq-pl-x" class:on={is_x} role="radio" aria-checked={if is_x { "true" } else { "false" }}
				aria-label={tr!("sqlite.plot.x_axis_name", name = stencil_i18n::Arg::display(&(name)))}
				title={if x_type.is_some() && !is_x { tr!("sqlite.plot.plot_against_name", name = stencil_i18n::Arg::display(&(name))) } else { tr!("sqlite.plot.x_axis_name", name = stencil_i18n::Arg::display(&(name))) }}
				on:click={move |app: &mut Tern, _| set_x(app, id, &n)}><span class="sq-pl-ring"/></button>
		);
		for (cell, axis, map) in
			[(row.y1, YAxis::Y1, &plot.settings.y1), (row.y2, YAxis::Y2, &plot.settings.y2)]
		{
			if !numeric {
				continue;
			}
			let series = map.get(&col.name).filter(|s| s.active);
			let on = series.is_some();
			let color = series.map_or_default(|s| s.color.clone());
			let axis_name = if axis == YAxis::Y1 { "Y1" } else { "Y2" };
			let (n1, n2) = (name.clone(), name.clone());
			let r = ui!(ui, cell =>
				<span class="sq-pl-y" class:on={on}>
					<button class="sq-pl-tg" role="checkbox" aria-checked={if on { "true" } else { "false" }}
						aria-label={format!("{axis_name}: {name}")} title={tr!("sqlite.plot.plot_name_on_axis_name", name = stencil_i18n::Arg::display(&(name)), axis_name = stencil_i18n::Arg::display(&(axis_name)))}
						on:click={move |app: &mut Tern, _| toggle_y(app, id, axis, &n1)}><i:check/></button>
					<button class="sq-pl-sw" aria-label={tr!("sqlite.plot.name_color", name = stencil_i18n::Arg::display(&(name)))} title={tr!("sqlite.plot.choose_an_axis_color")}
						on:click={move |app: &mut Tern, ev| pick_color(app, id, axis, &n2, ev.current)}/>
				</span>
			);
			if on {
				ui.style(r.root).var("--c", &color);
			}
		}
	}
	super::tabs_rebuilt(ui, plot.list, had_focus);
}

/// A column type's chip class (beside `.sq-pl-ty`).
const fn type_code(ty: ColumnType) -> &'static str {
	match ty {
		ColumnType::Numeric => "t-num",
		ColumnType::Date | ColumnType::DateTime | ColumnType::Time => "t-time",
		ColumnType::Label => "t-label",
	}
}

/// The chart's size in its own px: the sheet follows the font size
/// (`--tn-zoom`), so window px over the chart's zoom. The chart lays out in
/// these px and the `<svg>`'s `viewBox` maps them onto the box, so its
/// ticks, titles and marks scale with the sheet.
fn chart_size(ui: &mut Ui<Tern>, chart: NodeId) -> Size {
	let size = ui.box_size(chart);
	ui.zoom_of(chart).local_size(size)
}

/// Lays the chart out and puts it in the `<svg>` when anything it shows
/// changed.
fn draw(ui: &mut Ui<Tern>, plot: &mut PlotView) {
	let _span = tracing::trace_span!("plot_draw").entered();
	let size = chart_size(ui, plot.chart);
	plot.size = size;
	let options = options(&plot.settings);
	let key = Drawn {
		built: plot.built_seq,
		size: [size.w as i32, size.h as i32],
		zoom: plot.zoom,
		options,
		selected: plot.selected.clone(),
		hover: plot.hover,
	};
	if plot.drawn.as_ref() == Some(&key) {
		return;
	}
	plot.drawn = Some(key);
	ui.clear_children(plot.layers);
	ui.clear_children(plot.ticks);
	ui.clear_children(plot.legend);
	let hint = match (&plot.data, plot.settings.x_axis.is_empty()) {
		(None, true) => tr!("sqlite.plot.choose_the_x_column_below"),
		(None, false) => tr!("sqlite.plot.its_x_column_is_gone_choose_another"),
		(Some(d), _) if d.series.is_empty() => tr!("sqlite.plot.choose_a_y1_or_y2_column_below"),
		_ => std::borrow::Cow::Borrowed(""),
	};
	ui.set_text(plot.hint, &hint);
	ui.toggle_class(plot.hint, "on", !hint.is_empty());
	let Some(data) = plot
		.data
		.as_ref()
		.filter(|_| size.w > 40.0 && size.h > 40.0)
	else {
		plot.scene = None;
		for node in [plot.grid, plot.marks, plot.cursor] {
			ui.set_attr(node, "d", "");
		}
		ui.toggle_class(plot.frame, "on", false);
		ui.toggle_class(plot.readout, "on", false);
		return;
	};
	let scene = chart::scene(data, options, plot.zoom, size);
	ui.set_attr(plot.svg, "viewBox", format!("0 0 {:.0} {:.0}", size.w, size.h));
	ui.set_attr(plot.grid, "d", scene.grid.clone());
	let Rect { x: fx, y: fy, w: fw, h: fh } = scene.frame;
	for (k, v) in [("x", fx), ("y", fy), ("width", fw), ("height", fh)] {
		ui.set_attr(plot.frame, k, format!("{v:.1}"));
	}
	ui.toggle_class(plot.frame, "on", true);
	for layer in &scene.layers {
		let g = ui.create(Tag::SvgElement(SvgElement::G));
		ui.append(plot.layers, g);
		ui.style(g).var("--c", &layer.color);
		for (d, class) in
			[(&layer.bars, "sq-pl-bars"), (&layer.line, "sq-pl-line"), (&layer.points, "sq-pl-pts")]
		{
			if d.is_empty() {
				continue;
			}
			let path = ui.create(Tag::SvgElement(SvgElement::Path));
			ui.add_class(path, class);
			ui.set_attr(path, "d", d.clone());
			ui.set_attr(path, "stroke", layer.color.clone());
			if class == "sq-pl-bars" || (class == "sq-pl-pts" && layer.filled) {
				ui.set_attr(path, "fill", layer.color.clone());
			}
			ui.append(g, path);
		}
	}
	// Ticks and titles.
	let base = fy + fh;
	let text = |ui: &mut Ui<Tern>,
	            parent: NodeId,
	            x: f32,
	            y: f32,
	            anchor: &str,
	            rotate: Option<f32>,
	            s: &str,
	            class: &str| {
		let g = ui.create(Tag::SvgElement(SvgElement::G));
		ui.append(parent, g);
		let t = ui.create(Tag::SvgElement(SvgElement::Text));
		ui.add_class(t, class);
		ui.set_attr(t, "text-anchor", anchor.to_owned());
		if let Some(deg) = rotate {
			ui.set_attr(g, "transform", format!("translate({x:.1} {y:.1}) rotate({deg})"));
			ui.set_attr(t, "x", "0");
			ui.set_attr(t, "y", "0");
		} else {
			ui.set_attr(t, "x", format!("{x:.1}"));
			ui.set_attr(t, "y", format!("{y:.1}"));
		}
		ui.set_text(t, s);
		ui.append(g, t);
	};
	for t in &scene.x_ticks {
		if scene.rotate {
			text(ui, plot.ticks, t.at + 3.0, base + 10.0, "end", Some(-60.0), &t.text, "tk");
		} else {
			let mut parts = t.text.splitn(2, ' ');
			let first = parts.next().unwrap_or_default();
			text(ui, plot.ticks, t.at, base + 15.0, "middle", None, first, "tk");
			if let Some(second) = parts.next() {
				text(ui, plot.ticks, t.at, base + 28.0, "middle", None, second, "tk");
			}
		}
	}
	for t in &scene.y1_ticks {
		text(ui, plot.ticks, fx - 6.0, t.at + 3.5, "end", None, &t.text, "tk");
	}
	for t in &scene.y2_ticks {
		text(ui, plot.ticks, fx + fw + 6.0, t.at + 3.5, "start", None, &t.text, "tk");
	}
	text(ui, plot.ticks, fx + fw / 2.0, size.h - 6.0, "middle", None, &scene.x_label, "ttl");
	text(ui, plot.ticks, 12.0, fy + fh / 2.0, "middle", Some(-90.0), &scene.y1_label, "ttl");
	if scene.y2.is_some() {
		text(
			ui,
			plot.ticks,
			size.w - 8.0,
			fy + fh / 2.0,
			"middle",
			Some(90.0),
			&scene.y2_label,
			"ttl",
		);
	}
	// Selected rows' points.
	let mut marks = String::new();
	if !plot.selected.is_empty() {
		let mut count = 0;
		for (i, model_row) in plot.rows.iter().enumerate() {
			if !plot.selected.contains(model_row) || count > 2000 {
				continue;
			}
			for s in &data.series {
				let ys = if s.axis == YAxis::Y2 {
					scene.y2.unwrap_or(scene.y1)
				} else {
					scene.y1
				};
				let (px, py) = (scene.x.px(data.x[i]), ys.px(s.y[i]));
				if px.is_finite() && py.is_finite() {
					use std::fmt::Write as _;
					let _ =
						write!(marks, "M{:.1} {py:.1}a3.5 3.5 0 1 0 7 0a3.5 3.5 0 1 0 -7 0", px - 3.5);
					count += 1;
				}
			}
		}
	}
	ui.set_attr(plot.marks, "d", marks);
	// Hover.
	let mut cursor = String::new();
	if let Some((s, row)) = plot
		.hover
		.and_then(|(s, row)| Some((data.series.get(s)?, row)))
	{
		let ys = if s.axis == YAxis::Y2 {
			scene.y2.unwrap_or(scene.y1)
		} else {
			scene.y1
		};
		let (px, py) = (scene.x.px(data.x[row]), ys.px(s.y[row]));
		if px.is_finite() && py.is_finite() {
			use std::fmt::Write as _;
			let _ = write!(
				cursor,
				"M{px:.1} {fy:.1}V{base:.1}M{:.1} {py:.1}a4.5 4.5 0 1 0 9 0a4.5 4.5 0 1 0 -9 0",
				px - 4.5
			);
			let x_text = if data.bars() {
				data.labels.get(row).cloned().unwrap_or_default()
			} else {
				chart::format_x(data.x[row], data.x_type, options.fixed, scene.x.range)
			};
			let y_text = chart::format_number(s.y[row], options.fixed, ys.range);
			ui.clear_children(plot.readout);
			let model_row = plot.rows.get(row).copied().unwrap_or(row) + 1;
			ui!(ui, plot.readout =>
				<span class="sq-pl-rd">
					<i class="sq-pl-dot" style={InlineStyle::new().with_var("--c", &s.color)}/>
					<b>{s.name.clone()}</b>
					<span>{format!("{x_text}, {y_text}")}</span>
					<span class="sq-pl-rn">{tr!("sqlite.plot.row_model_row", model_row = stencil_i18n::Arg::display(&(model_row)))}</span>
				</span>
			);
			// Measure it where it may take the chart's width (its CSS caps
			// that and wraps long labels), then keep it inside the chart:
			// right of the point, else left; above it, else below.
			ui.set_style(plot.readout, "left:4px;top:4px");
			ui.toggle_class(plot.readout, "on", true);
			let r = ui.local_rect(plot.readout);
			let (rw, rh) = (r.w, r.h);
			let left = (px + 12.0).min(size.w - rw - 4.0).max(4.0);
			let above = py - rh - 10.0;
			let top = if above >= fy { above } else { py + 12.0 };
			let top = top.min(size.h - rh - 4.0).max(4.0);
			let style = InlineStyle::new()
				.with(P::Left, left.round())
				.with(P::Top, top.round());
			ui.set_style(plot.readout, style);
		}
	}
	let hovering = !cursor.is_empty();
	ui.set_attr(plot.cursor, "d", cursor);
	ui.toggle_class(plot.readout, "on", hovering);
	// Legend.
	ui.toggle_class(plot.legend, "on", options.legend && !data.series.is_empty());
	if options.legend {
		for s in &data.series {
			let axis = if s.axis == YAxis::Y2 && data.has_y2() {
				" (Y2)"
			} else {
				""
			};
			ui!(ui, plot.legend =>
				<span class="sq-pl-lg"><i class="sq-pl-dot" style={InlineStyle::new().with_var("--c", &s.color)}/>{format!("{}{axis}", s.name)}</span>
			);
		}
	}
	plot.scene = Some(scene);
}

/// The context menu's toggles of `settings`.
const fn options(settings: &PlotSettings) -> Options {
	Options {
		legend:  settings.legend,
		stacked: settings.stacked_bars,
		fixed:   settings.fixed_format,
		log_x:   settings.log_x,
		log_y:   settings.log_y,
	}
}

/// Changes block `id`'s plot settings with `f`: a table's in its project,
/// the results' in the view.
fn edit(app: &mut Tern, id: u64, f: impl FnOnce(&mut PlotSettings)) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	match view.plot.origin.clone() {
		Some(Origin::Table(table)) => app
			.session
			.update_sqlite_project(id, |p| f(&mut p.settings_mut(&table).plot)),
		Some(Origin::Results) => f(&mut view.plot.results),
		None => return,
	}
	app.render();
}

/// The next unused palette color.
fn next_color(settings: &PlotSettings) -> String {
	let used: Vec<&str> = settings
		.y1
		.values()
		.chain(settings.y2.values())
		.filter(|s| s.active)
		.map(|s| s.color.as_str())
		.collect();
	let n = used.len();
	PALETTE
		.iter()
		.find(|c| !used.contains(c))
		.map_or_else(|| PALETTE[n % PALETTE.len()].to_owned(), |c| (*c).to_owned())
}

/// Makes `name` the X column (DB4S: checking one unchecks the others);
/// the X column again clears it.
pub fn set_x(app: &mut Tern, id: u64, name: &str) {
	let name = name.to_owned();
	edit(app, id, move |s| {
		s.x_axis = if s.x_axis == name {
			String::new()
		} else {
			name
		};
	});
	reset_zoom(app, id);
}

/// Plots `name` on `axis`, or stops plotting it there.
pub fn toggle_y(app: &mut Tern, id: u64, axis: YAxis, name: &str) {
	let (line, shape) = new_series_style(app, id);
	let name = name.to_owned();
	edit(app, id, move |s| {
		let color = next_color(s);
		let map = if axis == YAxis::Y1 {
			&mut s.y1
		} else {
			&mut s.y2
		};
		match map.get_mut(&name) {
			Some(series) if series.active => series.active = false,
			Some(series) => {
				series.active = true;
				if series.color.is_empty() {
					series.color = color;
				}
			},
			None => {
				map.insert(name, PlotSeries {
					line_style: line,
					point_shape: shape,
					color,
					active: true,
				});
			},
		}
	});
	reset_zoom(app, id);
}

/// Sets `name`'s color on `axis` (`None`: DB4S's Cancel, which unchecks
/// it and forgets the series).
pub fn set_color(app: &mut Tern, id: u64, axis: YAxis, name: &str, color: Option<String>) {
	let name = name.to_owned();
	let (line, shape) = new_series_style(app, id);
	edit(app, id, move |s| {
		let map = if axis == YAxis::Y1 {
			&mut s.y1
		} else {
			&mut s.y2
		};
		match color {
			Some(color) => {
				let series = map.entry(name).or_insert(PlotSeries {
					line_style:  line,
					point_shape: shape,
					color:       String::new(),
					active:      true,
				});
				series.color = color;
				series.active = true;
			},
			None => {
				map.remove(&name);
			},
		}
	});
}

/// The line type and point shape a new series of block `id` gets: what
/// the combos show, else the persisted choices.
fn new_series_style(app: &Tern, id: u64) -> (LineStyle, PointShape) {
	app.stage.sqlite(id).map_or_else(
		|| {
			let s = &app.session.settings.sqlite;
			(default_line(s), default_shape(s))
		},
		|v| (v.plot.line, v.plot.shape),
	)
}

/// Persists the combos' line type and point shape as the choices new
/// series start with (DB4S saves them as its dock closes).
fn remember(app: &mut Tern, line: Option<LineStyle>, shape: Option<PointShape>) {
	let s = &mut app.session.settings.sqlite;
	let before = (s.plot_line_type, s.plot_point_shape);
	if let Some(i) = line.and_then(|l| LineStyle::ALL.iter().position(|x| *x == l)) {
		s.plot_line_type = i as u8;
	}
	if let Some(i) = shape.and_then(|p| PointShape::CHOICES.iter().position(|x| *x == p)) {
		s.plot_point_shape = i as u8;
	}
	if (s.plot_line_type, s.plot_point_shape) != before {
		tracing::debug!(
			line = s.plot_line_type,
			point = s.plot_point_shape,
			"plot line and point defaults changed"
		);
		app.session.save_settings();
	}
}

/// Opens the color picker for `name` on `axis` under `anchor` (DB4S's
/// double-click on a Y cell, "Choose an axis color").
fn pick_color(app: &mut Tern, id: u64, axis: YAxis, name: &str, anchor: NodeId) {
	let current = app.stage.sqlite(id).and_then(|v| {
		let map = if axis == YAxis::Y1 {
			&v.plot.settings.y1
		} else {
			&v.plot.settings.y2
		};
		map.get(name).filter(|s| s.active).map(|s| s.color.clone())
	});
	let recent: Vec<String> = PALETTE.iter().map(|c| (*c).to_owned()).collect();
	let name = name.to_owned();
	let handle = ColorPicker::default()
		.value(current)
		.none("Don't plot")
		.recent(recent)
		.on_pick(move |app: &mut Tern, color: &Option<String>| {
			set_color(app, id, axis, &name, color.clone());
		})
		.open_below(&mut app.ui, anchor);
	if let Some(view) = app.stage.sqlite_mut(id)
		&& let Some(old) = view.plot.picker.replace(handle)
	{
		old.close(&mut app.ui);
	}
}

/// Sets every series' line type (DB4S's combo); unsorted X warns that
/// only None and Line apply to curves.
pub fn set_line(app: &mut Tern, id: u64, style: LineStyle) {
	let unsorted = app.stage.sqlite_mut(id).is_some_and(|v| {
		v.plot.line = style;
		v.plot.data.as_ref().is_some_and(|d| !d.sorted && !d.bars())
	});
	if unsorted && !matches!(style, LineStyle::None | LineStyle::Line) {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Info,
			&tr!("sqlite.plot.curves_keep_row_order"),
			CURVES,
		);
	}
	remember(app, Some(style), None);
	edit(app, id, move |s| {
		for series in s.y1.values_mut().chain(s.y2.values_mut()) {
			series.line_style = style;
		}
	});
}

/// Sets every series' point shape.
pub fn set_shape(app: &mut Tern, id: u64, shape: PointShape) {
	if let Some(v) = app.stage.sqlite_mut(id) {
		v.plot.shape = shape;
	}
	remember(app, None, Some(shape));
	edit(app, id, move |s| {
		for series in s.y1.values_mut().chain(s.y2.values_mut()) {
			series.point_shape = shape;
		}
	});
}

/// A context-menu toggle, spelled by its word in scenarios and `state`
/// (`sqlite plot legend on`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
pub enum Toggle {
	/// Show legend.
	#[op("legend")]
	Legend,
	/// Stacked bars.
	#[op("stacked")]
	Stacked,
	/// Fixed number format.
	#[op("fixed")]
	Fixed,
	/// Logarithmic scale (X).
	#[op("log-x")]
	LogX,
	/// Logarithmic scale (Y).
	#[op("log-y")]
	LogY,
}

impl Toggle {
	/// Every toggle, in menu order.
	pub const ALL: [Self; 5] = [Self::Legend, Self::Stacked, Self::Fixed, Self::LogX, Self::LogY];

	/// DB4S's menu label.
	pub fn label(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::Legend => tr!("sqlite.plot.show_legend"),
			Self::Stacked => tr!("sqlite.plot.stacked_bars"),
			Self::Fixed => tr!("sqlite.plot.fixed_number_format"),
			Self::LogX => tr!("sqlite.plot.logarithmic_scale_x"),
			Self::LogY => tr!("sqlite.plot.logarithmic_scale_y"),
		}
	}

	/// The chord that flips it.
	pub const fn chord(self) -> Chord {
		match self {
			Self::Legend => Chord::Legend,
			Self::Stacked => Chord::Stacked,
			Self::Fixed => Chord::Fixed,
			Self::LogX => Chord::LogX,
			Self::LogY => Chord::LogY,
		}
	}

	/// The setting it flips.
	const fn field(self, s: &mut PlotSettings) -> &mut bool {
		match self {
			Self::Legend => &mut s.legend,
			Self::Stacked => &mut s.stacked_bars,
			Self::Fixed => &mut s.fixed_format,
			Self::LogX => &mut s.log_x,
			Self::LogY => &mut s.log_y,
		}
	}

	/// Whether it is on in `s`.
	fn on(self, s: &PlotSettings) -> bool {
		let mut s = s.clone();
		*self.field(&mut s)
	}
}

/// Turns `toggle` on or off (`None`: flips it).
pub fn set_toggle(app: &mut Tern, id: u64, toggle: Toggle, on: Option<bool>) {
	edit(app, id, move |s| {
		let f = toggle.field(s);
		*f = on.unwrap_or(!*f);
	});
	if matches!(toggle, Toggle::LogX | Toggle::LogY | Toggle::Stacked) {
		reset_zoom(app, id);
	}
}

/// Fits the chart to its data again.
fn reset_zoom(app: &mut Tern, id: u64) {
	if let Some(v) = app.stage.sqlite_mut(id) {
		v.plot.zoom = Zoom::default();
		v.plot.hover = None;
	}
	app.render();
}

/// Reset view (double-click): fits the chart again.
pub fn reset_view(app: &mut Tern, id: u64) {
	reset_zoom(app, id);
}

/// Load all data: the grid fetches every row (DB4S `completeCache`),
/// then the plot redraws.
pub fn load_all(app: &mut Tern, id: u64) {
	match app
		.session
		.pane(id)
		.and_then(crate::session::Pane::sqlite)
		.map(|b| b.area)
	{
		Some(Area::Execute) => super::execute::load_all(app, id),
		Some(_) => super::browse::load_all(app, id),
		None => {},
	}
}

/// Selects model `rows` in the grid the plot follows (DB4S
/// `selectTableLines`).
fn select_rows(app: &mut Tern, id: u64, rows: Span<usize>) {
	if let Some(v) = app.stage.sqlite_mut(id) {
		v.plot.selected = rows.clone();
	}
	match app
		.session
		.pane(id)
		.and_then(crate::session::Pane::sqlite)
		.map(|b| b.area)
	{
		Some(Area::Execute) => super::execute::select_rows(app, id, rows),
		Some(_) => super::browse::select_rows(app, id, rows),
		None => {},
	}
	app.render();
}

/// Block `id`'s grid selected `rows`: their points light up (the grids
/// call it as their selection changes).
pub fn follow_selection(app: &mut Tern, id: u64, rows: Span<usize>) {
	if let Some(view) = app.stage.sqlite_mut(id)
		&& view.plot.selected != rows
	{
		view.plot.selected = rows;
		app.render();
	}
}

/// The pointer in chart px ([`chart_size`]'s: window px over its zoom).
fn local(app: &mut Tern, id: u64, ev: &Event) -> Option<Vec2> {
	let chart = app.stage.sqlite(id)?.plot.chart;
	let r = app.ui.rect(chart);
	let z = app.ui.zoom_of(chart);
	Some((Vec2::new(ev.x, ev.y) - r.origin()).map(|v| z.local(v)))
}

/// Press on the chart: a drag starts (⇧: a span to select).
fn down(app: &mut Tern, id: u64, ev: &mut Event) {
	if ev.button == stencil_ui::PointerButton::Secondary {
		context(app, id, ev);
		return;
	}
	if ev.button != stencil_ui::PointerButton::Primary {
		return;
	}
	let Some(at) = local(app, id, ev) else {
		return;
	};
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	if view.plot.scene.is_none() {
		return;
	}
	view.plot.drag = Some(Drag {
		start: at,
		last:  at,
		span:  ev.mods.shift,
		moved: false,
		zoom:  view.plot.zoom,
	});
	let chart = view.plot.chart;
	app.ui.focus(chart);
	app.ui.set_pointer_capture(chart);
	ev.prevent();
}

/// Pointer moves: pans or spans a drag, else reads out the nearest point.
fn moved(app: &mut Tern, id: u64, ev: &Event) {
	let Some(at) = local(app, id, ev) else {
		return;
	};
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.sqlite_mut(id) else {
		return;
	};
	let plot = &mut view.plot;
	let (Some(scene), Some(data)) = (plot.scene.as_ref(), plot.data.as_ref()) else {
		return;
	};
	if let Some(drag) = plot.drag.as_mut() {
		drag.last = at;
		drag.moved |= (at - drag.start).abs().element_sum() > 3.0;
		if !drag.moved {
			return;
		}
		if drag.span {
			let Rect { x: fx, y: fy, w: fw, h: fh } = scene.frame;
			let (a, b) = (drag.start.x.min(at.x).max(fx), drag.start.x.max(at.x).min(fx + fw));
			ui.set_style(
				plot.band,
				InlineStyle::new()
					.with(P::Left, a.round())
					.with(P::Top, fy.round())
					.with(P::Width, (b - a).max(1.0).round())
					.with(P::Height, fh.round()),
			);
			ui.toggle_class(plot.band, "on", true);
		} else {
			let d = at - drag.start;
			// Pan from the ranges at the press, through that layout's scales.
			let start = chart::scene(data, options(&plot.settings), drag.zoom, plot.size);
			plot.zoom = Zoom {
				x:  Some(start.x.panned(d.x)),
				y1: Some(start.y1.panned(d.y)),
				y2: start.y2.map(|s| s.panned(d.y)),
			};
			plot.hover = None;
			draw(ui, plot);
		}
		return;
	}
	let hover = chart::nearest(data, scene, at.x, at.y, 14.0);
	if hover != plot.hover {
		plot.hover = hover;
		draw(ui, plot);
	}
}

/// Release: a click selects the nearest point's row, a ⇧-drag the rows
/// across its span.
fn up(app: &mut Tern, id: u64, ev: &Event) {
	let Some(at) = local(app, id, ev) else {
		return;
	};
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let Some(drag) = view.plot.drag.take() else {
		return;
	};
	let band = view.plot.band;
	app.ui.toggle_class(band, "on", false);
	let Some(view) = app.stage.sqlite(id) else {
		return;
	};
	let (Some(scene), Some(data)) = (view.plot.scene.as_ref(), view.plot.data.as_ref()) else {
		return;
	};
	let picked = if !drag.moved {
		chart::nearest(data, scene, at.x, at.y, 14.0).map(|(_, row)| row..row + 1)
	} else if drag.span {
		Some(chart::rows_between(data, scene, drag.start.x, at.x))
	} else {
		None
	};
	let Some(span) = picked.filter(|s| !s.is_empty()) else {
		return;
	};
	// Data rows to model rows (contiguous in the model, as DB4S selects).
	let rows = &view.plot.rows;
	let first = rows.get(span.start).copied().unwrap_or(span.start);
	let last = rows.get(span.end - 1).copied().unwrap_or(span.end - 1);
	select_rows(app, id, first..last + 1);
}

/// The pointer left the chart: no readout.
fn left(app: &mut Tern, id: u64) {
	let Tern { ui, stage, .. } = app;
	if let Some(view) = stage.sqlite_mut(id)
		&& view.plot.hover.take().is_some()
		&& view.plot.drag.is_none()
	{
		draw(ui, &mut view.plot);
	}
}

/// The wheel zooms X and Y about the pointer (⇧: X only, ⌥: Y only, as
/// DB4S zooms the selected axis alone).
fn wheel(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some(at) = local(app, id, ev) else {
		return;
	};
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.sqlite_mut(id) else {
		return;
	};
	let plot = &mut view.plot;
	let Some(scene) = plot.scene.as_ref() else {
		return;
	};
	// ⇧ may turn a vertical wheel into a horizontal one.
	let delta = if ev.delta[1] == 0.0 {
		ev.delta[0]
	} else {
		ev.delta[1]
	};
	let factor = (f64::from(delta) * 0.002).exp().clamp(0.5, 2.0);
	let (x, y) = (!ev.mods.alt, !ev.mods.shift);
	plot.zoom = Zoom {
		x:  Some(if x {
			scene.x.zoomed(at[0], factor)
		} else {
			scene.x.range
		}),
		y1: Some(if y {
			scene.y1.zoomed(at[1], factor)
		} else {
			scene.y1.range
		}),
		y2: scene
			.y2
			.map(|s| if y { s.zoomed(at[1], factor) } else { s.range }),
	};
	plot.hover = None;
	draw(ui, plot);
	ev.prevent();
}

/// How far a pinch zooms in on the phone: X spans at least this share of the
/// data's own.
const PINCH_IN: f64 = 1.0 / 50.0;

/// A pinch on the phone zooms by `factor` about the chart's center, held
/// between the data's own X span (out) and [`PINCH_IN`] of it (in);
/// whether it pressed against either limit.
pub fn pinch_zoom(app: &mut Tern, id: u64, factor: f64) -> bool {
	let Some(plot) = app.stage.sqlite(id).map(|v| &v.plot) else {
		return false;
	};
	let (Some(scene), Some(data)) = (plot.scene.as_ref(), plot.data.as_ref()) else {
		return false;
	};
	let log = scene.x.log;
	let span = |r: [f64; 2]| {
		if log {
			r[1].log10() - r[0].log10()
		} else {
			r[1] - r[0]
		}
	};
	let home = span(chart::ranges(data, options(&plot.settings), Zoom::default()).0);
	let now = span(scene.x.range);
	if !(home.is_finite() && now.is_finite() && home > 0.0 && now > 0.0) {
		zoom_by(app, id, factor);
		return false;
	}
	let want = now * factor;
	let held = want.clamp(home * PINCH_IN, home);
	let limit = (held - want).abs() > home * 1e-9;
	let factor = held / now;
	if (factor - 1.0).abs() > 1e-9 {
		zoom_by(app, id, factor);
	}
	limit
}

/// Zooms the chart by `factor` about its center (< 1 zooms in).
pub fn zoom_by(app: &mut Tern, id: u64, factor: f64) {
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.sqlite_mut(id) else {
		return;
	};
	let plot = &mut view.plot;
	let Some(scene) = plot.scene.as_ref() else {
		return;
	};
	let Rect { x: fx, y: fy, w: fw, h: fh } = scene.frame;
	plot.zoom = Zoom {
		x:  Some(scene.x.zoomed(fx + fw / 2.0, factor)),
		y1: Some(scene.y1.zoomed(fy + fh / 2.0, factor)),
		y2: scene.y2.map(|s| s.zoomed(fy + fh / 2.0, factor)),
	};
	draw(ui, plot);
}

/// The plot's context menu at the pointer.
fn context(app: &mut Tern, id: u64, ev: &mut Event) {
	let items = menu_items(app, id);
	crate::view::menus::open_at(app, ev.x, ev.y, items);
	ev.prevent();
	ev.stop();
}

/// The ⋯ menu under its button.
fn options_menu(app: &mut Tern, id: u64, ev: &Event) {
	let items = menu_items(app, id);
	crate::view::menus::toggle_below(app, ev.current, items);
}

/// A chord's keycaps for a menu's `.sub`.
fn caps(chord: Chord) -> stencil_ui::Fragment<Tern> {
	let caps = crate::view::keymap::shown_caps(&crate::view::keymap::Action::Sqlite(
		crate::view::keymap::SqliteChord::Plot(chord),
	));
	crate::view::menus::chord(&caps)
}

/// The plot's menu (DB4S's context menu, plus save, load all and reset).
fn menu_items(app: &Tern, id: u64) -> Vec<MenuItem<Tern>> {
	let Some(view) = app.stage.sqlite(id) else {
		return Vec::new();
	};
	let plot = &view.plot;
	let drawn = plot.scene.is_some();
	let bars = plot.data.as_ref().is_some_and(Data::bars);
	let partial = plot.loaded.1.is_some_and(|t| t > plot.loaded.0);
	let mut items = vec![
		MenuItem::new(tr!("sqlite.plot.copy"))
			.lead(Icon::Copy)
			.sub(caps(Chord::Copy))
			.disabled(!drawn)
			.on_click(move |app: &mut Tern| copy_image(app, id)),
		MenuItem::new(tr!("sqlite.plot.save_plot"))
			.lead(Icon::Save)
			.sub(caps(Chord::Save))
			.disabled(!drawn)
			.on_click(move |app: &mut Tern| ask_save(app, id)),
	];
	items.extend([
		MenuItem::new(tr!("sqlite.plot.load_all_data"))
			.lead(Icon::Download)
			.sub(caps(Chord::LoadAll))
			.disabled(!partial)
			.on_click(move |app: &mut Tern| load_all(app, id)),
		MenuItem::new(tr!("sqlite.plot.reset_view"))
			.lead(Icon::Fit)
			.sub(caps(Chord::Reset))
			.disabled(plot.zoom == Zoom::default())
			.on_click(move |app: &mut Tern| reset_view(app, id)),
		MenuItem::separator(),
	]);
	for toggle in Toggle::ALL {
		let chord = toggle.chord();
		items.push(
			MenuItem::new(toggle.label())
				.checked(toggle.on(&plot.settings))
				.disabled(
					plot.origin.is_none()
						|| (toggle == Toggle::Stacked && !bars)
						|| (toggle == Toggle::LogX && bars),
				)
				.sub(caps(chord))
				.on_click(move |app: &mut Tern| set_toggle(app, id, toggle, None)),
		);
	}
	items
}

/// Save plot…: asks where (PNG, JPG, PDF, BMP or SVG by extension; DB4S's
/// dialog); a browser tab downloads it as PNG.
pub fn ask_save(app: &mut Tern, id: u64) {
	if app.stage.sqlite(id).is_none_or(|v| v.plot.scene.is_none()) {
		return;
	}
	let name = app
		.stage
		.sqlite(id)
		.and_then(|v| match &v.plot.origin {
			Some(Origin::Table(t)) => {
				Some(tr!("sqlite.plot.value_plot_png", value = stencil_i18n::Arg::display(&(t.name))))
			},
			_ => None,
		})
		.unwrap_or_else(|| String::from("plot.png"));
	if cfg!(wasm) {
		render(app, id, Format::Png, move |app, bytes| match bytes {
			Ok(bytes) => {
				super::save_file_then(
					app,
					SaveDialog {
						title: Some(tr!("sqlite.plot.save_the_plot").into_owned()),
						name: Some(name),
						filters: vec![FileFilter {
							name:       tr!("sqlite.plot.png_png").into_owned(),
							extensions: vec![String::from("png")],
						}],
						..SaveDialog::default()
					},
					std::sync::Arc::from(bytes),
					|app, result| match result {
						DialogResult::Written(Ok(true)) => {
							stencil_kit::toast(&mut app.ui, &tr!("sqlite.plot.saved_the_plot"), "");
						},
						DialogResult::Written(Err(e)) => saved(app, Path::new("plot.png"), Err(e)),
						_ => {},
					},
				);
			},
			Err(e) => saved(app, Path::new(&name), Err(e)),
		});
		return;
	}
	let filter = |name: &str, ext: &[&str]| FileFilter {
		name:       name.to_owned(),
		extensions: ext.iter().map(|e| (*e).to_owned()).collect(),
	};
	let dialog = SaveDialog {
		title: Some(tr!("sqlite.plot.choose_a_filename_to_save_under").into_owned()),
		button: Some(tr!("sqlite.plot.save").into_owned()),
		name: Some(name),
		filters: vec![
			filter("PNG (*.png)", &["png"]),
			filter("JPG (*.jpg)", &["jpg", "jpeg"]),
			filter("PDF (*.pdf)", &["pdf"]),
			filter("BMP (*.bmp)", &["bmp"]),
			filter("SVG (*.svg)", &["svg"]),
			filter("All Files (*)", &["*"]),
		],
		..SaveDialog::default()
	};
	super::save_dialog_then(app, dialog, move |app, result| {
		if let DialogResult::Save(Some(path)) = result {
			save(app, id, path);
		}
	});
}

/// A file format the plot saves as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
	/// PNG.
	Png,
	/// JPEG.
	Jpg,
	/// Windows bitmap.
	Bmp,
	/// PDF (vector).
	Pdf,
	/// SVG.
	Svg,
}

/// The format `path`'s extension names, the path with `.png` appended
/// when it names none (DB4S).
fn format_of(path: PathBuf) -> (Format, PathBuf) {
	match path
		.extension()
		.and_then(|e| e.to_str())
		.map(str::to_ascii_lowercase)
		.as_deref()
	{
		Some("png") => (Format::Png, path),
		Some("jpg" | "jpeg") => (Format::Jpg, path),
		Some("bmp") => (Format::Bmp, path),
		Some("pdf") => (Format::Pdf, path),
		Some("svg") => (Format::Svg, path),
		_ => {
			let mut p = path.into_os_string();
			p.push(".png");
			(Format::Png, PathBuf::from(p))
		},
	}
}

/// The export palette for the shown theme.
fn palette(app: &Tern) -> chart::Palette {
	let dark = app.theme == stencil_kit::Theme::Dark;
	let s = |a: &str, b: &str| String::from(if dark { b } else { a });
	chart::Palette {
		background: s("#ffffff", "#0b0b0c"),
		text:       s("#1d1d1f", "#ececee"),
		dim:        s("#6e6e73", "#9a9aa0"),
		grid:       s("#ececec", "#222224"),
		axis:       s("#d4d4d6", "#3a3a3d"),
	}
}

/// Writes block `id`'s plot to `path`.
pub fn save(app: &mut Tern, id: u64, path: PathBuf) {
	let (format, path) = format_of(path);
	tracing::info!(path = %path.display(), format = ?format, "saving the plot");
	render(app, id, format, move |app, bytes| {
		let result = bytes.and_then(|bytes| std::fs::write(&path, bytes).map_err(|e| e.to_string()));
		saved(app, &path, result);
	});
}

/// Block `id`'s plot as `format`'s bytes, handed to `then`.
fn render(
	app: &mut Tern,
	id: u64,
	format: Format,
	then: impl FnOnce(&mut Tern, Result<Vec<u8>, String>) + 'static,
) {
	if matches!(format, Format::Svg | Format::Pdf) {
		// Vector formats draw the laid-out scene.
		let colors = palette(app);
		let Some(view) = app.stage.sqlite(id) else {
			return;
		};
		let (Some(scene), Some(data)) = (view.plot.scene.as_ref(), view.plot.data.as_ref()) else {
			return;
		};
		let legend = view.plot.settings.legend;
		let doc = if format == Format::Pdf {
			pdf::plot(scene, data, &colors, legend)
		} else {
			chart::svg(scene, data, &colors, legend).into_bytes()
		};
		then(app, Ok(doc));
		return;
	}
	capture(app, id, move |app, bitmap| {
		let mut out = Vec::new();
		let (w, h, px) = (bitmap.width, bitmap.height, &bitmap.pixels);
		let result = match format {
			Format::Jpg => stencil_image::encode_jpeg(w, h, px, 92, &mut out),
			Format::Bmp => stencil_image::encode_bmp(w, h, px, &mut out),
			_ => stencil_image::encode_png(w, h, px, &mut out),
		};
		then(app, result.map(|()| out).map_err(|e| e.to_string()));
	});
}

/// Toasts how saving to `path` went.
fn saved(app: &mut Tern, path: &Path, result: Result<(), String>) {
	match result {
		Ok(()) => {
			tracing::debug!(path = %path.display(), "plot saved");
			stencil_kit::toast(
				&mut app.ui,
				&tr!("sqlite.plot.saved_the_plot"),
				&path.to_string_lossy(),
			);
		},
		Err(e) => {
			tracing::error!(path = %path.display(), error = %e, "cannot save the plot");
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				&tr!("sqlite.plot.couldn_t_save_the_plot"),
				&e,
			);
		},
	}
}

/// Copy: puts the chart on the clipboard as an image.
pub fn copy_image(app: &mut Tern, id: u64) {
	capture(app, id, |app, bitmap| {
		app.system.set_clipboard(stencil_window::ClipboardData {
			image: Some(stencil_window::Image {
				width:    bitmap.width,
				height:   bitmap.height,
				scale:    1.0,
				pixels:   std::sync::Arc::from(bitmap.pixels.as_slice()),
				template: false,
			}),
			..stencil_window::ClipboardData::default()
		});
		stencil_kit::toast(
			&mut app.ui,
			&tr!("sqlite.plot.copied_the_plot"),
			&format!("{} × {} px", bitmap.width, bitmap.height),
		);
	});
}

/// The chart as the next frame paints it, cut out of the window and laid
/// on the theme's background, handed to `then`.
fn capture(app: &mut Tern, id: u64, then: impl FnOnce(&mut Tern, stencil_image::Bitmap) + 'static) {
	let Some(chart) = app
		.stage
		.sqlite(id)
		.filter(|v| v.plot.scene.is_some())
		.map(|v| v.plot.chart)
	else {
		return;
	};
	let background = palette(app).background;
	let framing = crate::view::framing::Framing {
		backdrop: Vec::new(),
		padding:  0.0,
		radius:   0.0,
		shadows:  Vec::new(),
		rim:      None,
	};
	app.ui.screenshot(
		move |capture| framing.compose(capture),
		move |app: &mut Tern, image| {
			let r = app.ui.rect(chart);
			let vw = app.ui.viewport.w.max(1.0);
			let scale = image.width as f32 / vw;
			let x0 = ((r.x * scale).round().max(0.0) as u32).min(image.width);
			let y0 = ((r.y * scale).round().max(0.0) as u32).min(image.height);
			let w = ((r.w * scale).round() as u32).min(image.width - x0);
			let h = ((r.h * scale).round() as u32).min(image.height - y0);
			if w == 0 || h == 0 {
				return;
			}
			let bg = stencil_kit::parse_hex(&background)
				.and_then(|hex| u32::from_str_radix(hex.trim_start_matches('#').get(..6)?, 16).ok())
				.unwrap_or(0x00ff_ffff);
			let [br, bgc, bb] = [(bg >> 16) as u8, (bg >> 8) as u8, bg as u8];
			let mut pixels = Vec::with_capacity((w * h) as usize);
			for y in y0..y0 + h {
				for x in x0..x0 + w {
					let stencil_color::Rgba8([r, g, b, a]) = image.pixel(x, y);
					let blend = |c: u8, under: u8| {
						((u32::from(c) * u32::from(a) + u32::from(under) * (255 - u32::from(a))) / 255)
							as u8
					};
					pixels.push(stencil_color::Rgba8([blend(r, br), blend(g, bgc), blend(b, bb), 255]));
				}
			}
			then(app, stencil_image::Bitmap { width: w, height: h, pixels });
		},
	);
	app.render();
}

/// ⌘C while the chart has focus copies it; whether it did.
pub fn copy(app: &mut Tern, id: u64) -> bool {
	let focused = app.stage.sqlite(id).is_some_and(|v| {
		v.plot.scene.is_some()
			&& app
				.ui
				.focused()
				.is_some_and(|f| f == v.plot.chart || app.ui.ancestors(f).any(|a| a == v.plot.root))
	});
	if focused {
		copy_image(app, id);
	}
	focused
}

/// Whether `chord` can run.
pub fn applies(app: &Tern, view: &SqliteView, chord: Chord) -> bool {
	let shown = app
		.session
		.pane(view.id)
		.and_then(crate::session::Pane::sqlite)
		.is_some_and(|b| b.sheet == Some(Sheet::Plot));
	let plot = &view.plot;
	shown
		&& match chord {
			Chord::Copy | Chord::Save => plot.scene.is_some(),
			Chord::LoadAll => plot.loaded.1.is_some_and(|t| t > plot.loaded.0),
			Chord::Reset => plot.zoom != Zoom::default(),
			Chord::Legend | Chord::Stacked | Chord::Fixed | Chord::LogX | Chord::LogY => {
				plot.origin.is_some()
			},
		}
}

/// Runs `chord` in block `id`.
pub fn chord(app: &mut Tern, id: u64, chord: Chord) {
	match chord {
		Chord::Copy => copy_image(app, id),
		Chord::Save => ask_save(app, id),
		Chord::LoadAll => load_all(app, id),
		Chord::Reset => reset_view(app, id),
		Chord::Legend => set_toggle(app, id, Toggle::Legend, None),
		Chord::Stacked => set_toggle(app, id, Toggle::Stacked, None),
		Chord::Fixed => set_toggle(app, id, Toggle::Fixed, None),
		Chord::LogX => set_toggle(app, id, Toggle::LogX, None),
		Chord::LogY => set_toggle(app, id, Toggle::LogY, None),
	}
}

/// The sheet's `state`.
pub fn state(view: &SqliteView) -> serde_json::Value {
	let plot = &view.plot;
	let active = |map: &std::collections::BTreeMap<String, PlotSeries>| {
		map.iter()
			.filter(|(_, s)| s.active)
			.map(|(n, s)| serde_json::json!({ "name": n, "color": s.color, "line": line_label(s.line_style), "point": shape_label(s.point_shape) }))
			.collect::<Vec<_>>()
	};
	serde_json::json!({
		"source": match &plot.origin {
			Some(Origin::Table(t)) => serde_json::json!({ "table": t.name }),
			Some(Origin::Results) => serde_json::json!("results"),
			None => serde_json::Value::Null,
		},
		"columns": plot.columns.iter().map(|c| serde_json::json!({ "name": c.name, "type": c.ty.label() })).collect::<Vec<_>>(),
		"x": plot.settings.x_axis,
		"y1": active(&plot.settings.y1),
		"y2": active(&plot.settings.y2),
		"options": Toggle::ALL.iter().filter(|t| t.on(&plot.settings)).map(Toggle::to_string).collect::<Vec<_>>(),
		"rows": plot.data.as_ref().map_or_default(|d| d.x.len()),
		"loaded": plot.loaded.0,
		"total": plot.loaded.1,
		"bars": plot.data.as_ref().is_some_and(Data::bars),
		"sorted": plot.data.as_ref().is_some_and(|d| d.sorted),
		"x_type": plot.data.as_ref().map(|d| d.x_type.label()),
		"drawn": plot.scene.as_ref().map_or_default(|s| s.drawn),
		"x_ticks": plot.scene.as_ref().map(|s| s.x_ticks.iter().map(|t| t.text.clone()).collect::<Vec<_>>()),
		"zoomed": plot.zoom != Zoom::default(),
		"selected": [plot.selected.start, plot.selected.end],
		"line": line_label(plot.line),
		"point": shape_label(plot.shape),
		"hover": plot.hover.map(|(s, row)| serde_json::json!({ "series": s, "row": plot.rows.get(row) })),
	})
}

/// A `#rrggbb` (or `#rrggbbaa`) color as [`stencil_kit::parse_hex`] reads
/// it: short forms expand, the `#` is optional.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rgb(pub String);

impl FromStr for Rgb {
	type Err = &'static str;

	fn from_str(s: &str) -> Result<Self, Self::Err> {
		stencil_kit::parse_hex(s).map(Self).ok_or("not a hex color")
	}
}

impl fmt::Display for Rgb {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(&self.0)
	}
}

impl Arg for Rgb {}

/// A line style by DB4S's name ([`line_label`], any case: `StepLeft`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style(pub LineStyle);

impl FromStr for Style {
	type Err = &'static str;

	fn from_str(s: &str) -> Result<Self, Self::Err> {
		LineStyle::ALL
			.into_iter()
			.find(|style| s.eq_ignore_ascii_case(line_label(*style)))
			.map(Self)
			.ok_or("not a line style")
	}
}

impl fmt::Display for Style {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(line_label(self.0))
	}
}

impl Arg for Style {}

/// A point shape by DB4S's name ([`shape_label`], any case: `Circle`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape(pub PointShape);

impl FromStr for Shape {
	type Err = &'static str;

	fn from_str(s: &str) -> Result<Self, Self::Err> {
		PointShape::CHOICES
			.into_iter()
			.find(|shape| s.eq_ignore_ascii_case(shape_label(*shape)))
			.map(Self)
			.ok_or("not a point shape")
	}
}

impl fmt::Display for Shape {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(shape_label(self.0))
	}
}

impl Arg for Shape {}

/// A `sqlite plot …` world command.
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
pub enum Script {
	/// Sets the X column.
	///
	/// `Row #` numbers the rows.
	#[op("sqlite plot x {column}")]
	X(String),
	/// Sets a series' color on a Y axis.
	#[op("sqlite plot color {axis} {color} {column}")]
	Color(YAxis, Rgb, String),
	/// Sets every series' line style.
	#[op("sqlite plot line {style}")]
	Line(Style),
	/// Sets every series' point shape.
	#[op("sqlite plot point {shape}")]
	Point(Shape),
	/// Loads every row of the source.
	#[op("sqlite plot load-all")]
	LoadAll,
	/// Shows the readout of a row's first point.
	#[op("sqlite plot hover {row}")]
	Hover(usize),
	/// Clicks a row's point, selecting the row in the grid.
	#[op("sqlite plot pick {row}")]
	Pick(usize),
	/// Shows a percentage of the current ranges.
	///
	/// Below 100 zooms in.
	#[op("sqlite plot zoom {percent}")]
	Zoom(NonZero<u32>),
	/// Fits the chart again, dropping the zoom.
	#[op("sqlite plot reset")]
	Reset,
	/// Saves the plot to a file, its format by the extension.
	#[op("sqlite plot save {path}")]
	Save(String),
	/// Copies the plot as an image.
	#[op("sqlite plot copy")]
	Copy,
	/// Plots a column on a Y axis, or stops plotting it there.
	#[op("sqlite plot {axis} {column}")]
	Y(YAxis, String),
	/// Turns a context-menu toggle on or off.
	#[op("sqlite plot {toggle} {on}")]
	Toggle(Toggle, OnOff),
}

impl Script {
	/// Runs it on block `id`.
	#[cfg(native)]
	pub fn run(&self, app: &mut Tern, id: u64) -> Result<Settle<Tern>, CommandError> {
		let failed = |m: &str| CommandError::Failed(m.to_owned());
		let column = |app: &Tern, name: &str| {
			app.stage
				.sqlite(id)
				.is_some_and(|v| v.plot.columns.iter().any(|c| c.name == name))
				.ok_or_else(|| {
					CommandError::Failed(tr!(
						"sqlite.plot.the_plot_has_no_column_name",
						name = format!("{:?}", name)
					))
				})
		};
		match self {
			Self::X(name) => {
				column(app, name)?;
				if app
					.stage
					.sqlite(id)
					.is_some_and(|v| v.plot.settings.x_axis != *name)
				{
					set_x(app, id, name);
				}
			},
			Self::Y(axis, name) => {
				column(app, name)?;
				toggle_y(app, id, *axis, name);
			},
			Self::Color(axis, color, name) => {
				column(app, name)?;
				set_color(app, id, *axis, name, Some(color.0.clone()));
			},
			Self::Line(style) => set_line(app, id, style.0),
			Self::Point(shape) => set_shape(app, id, shape.0),
			Self::Toggle(toggle, on) => set_toggle(app, id, *toggle, Some(on.on())),
			Self::LoadAll => load_all(app, id),
			Self::Hover(row) | Self::Pick(row) => {
				let view = app
					.stage
					.sqlite_mut(id)
					.ok_or_else(|| failed(&tr!("sqlite.plot.no_plot")))?;
				let at = view
					.plot
					.rows
					.iter()
					.position(|r| r == row)
					.ok_or_else(|| failed(&tr!("sqlite.plot.that_row_isn_t_plotted")))?;
				let series = view
					.plot
					.data
					.as_ref()
					.and_then(|d| {
						d.series
							.iter()
							.position(|s| s.y.get(at).is_some_and(|y| y.is_finite()))
					})
					.ok_or_else(|| failed(&tr!("sqlite.plot.that_row_has_no_point")))?;
				if matches!(self, Self::Pick(_)) {
					select_rows(app, id, *row..*row + 1);
				}
				if let Some(view) = app.stage.sqlite_mut(id) {
					view.plot.hover = Some((series, at));
				}
				let Tern { ui, stage, .. } = app;
				if let Some(view) = stage.sqlite_mut(id) {
					draw(ui, &mut view.plot);
				}
			},
			Self::Zoom(percent) => zoom_by(app, id, f64::from(percent.get()) / 100.0),
			Self::Reset => reset_view(app, id),
			Self::Save(path) => save(app, id, PathBuf::from(path)),
			Self::Copy => copy_image(app, id),
		}
		app.render();
		Ok(Settle::Until { done: super::settled, then: super::world::SETTLE_MS })
	}
}

#[cfg(test)]
mod tests {
	use std::path::PathBuf;

	use stencil_db::sqlite::project::{LineStyle, PointShape};

	use super::{Format, Script, Style, Toggle, YAxis, default_line, default_shape, format_of};
	use crate::settings::sqlite::SqliteSettings;

	#[test]
	fn scripts_round_trip() {
		for line in [
			"sqlite plot load-all",
			"sqlite plot x \"Row #\"",
			"sqlite plot y1 \"milliseconds\"",
			"sqlite plot y2 price",
			"sqlite plot color y2 \"#f00\" total",
			"sqlite plot point Circle",
			"sqlite plot line StepLeft",
			"sqlite plot legend on",
			"sqlite plot log-y off",
			"sqlite plot hover 40",
			"sqlite plot pick 3",
			"sqlite plot zoom 50",
			"sqlite plot reset",
			"sqlite plot save \"/tmp/a plot.svg\"",
			"sqlite plot copy",
		] {
			let script: Script = line.parse().unwrap_or_else(|e| panic!("{line}: {e}"));
			assert_eq!(script.to_string().parse::<Script>(), Ok(script), "{line}");
		}
		assert_eq!(
			"sqlite plot y2 price".parse::<Script>(),
			Ok(Script::Y(YAxis::Y2, String::from("price")))
		);
		assert_eq!(
			"sqlite plot line stepleft".parse::<Script>(),
			Ok(Script::Line(Style(LineStyle::StepLeft)))
		);
		assert_eq!(
			"sqlite plot stacked on".parse::<Script>(),
			Ok(Script::Toggle(Toggle::Stacked, true.into()))
		);
		assert!("sqlite plot zoom 0".parse::<Script>().is_err());
		assert!("sqlite plot color y1 nope total".parse::<Script>().is_err());
	}

	#[test]
	fn saving_picks_the_format_by_extension_and_defaults_to_png() {
		let f = |p: &str| {
			let (format, path) = format_of(PathBuf::from(p));
			(format, path.to_string_lossy().into_owned())
		};
		assert_eq!(f("/x/plot.PDF"), (Format::Pdf, String::from("/x/plot.PDF")));
		assert_eq!(f("/x/plot.bmp"), (Format::Bmp, String::from("/x/plot.bmp")));
		assert_eq!(f("/x/plot.jpeg"), (Format::Jpg, String::from("/x/plot.jpeg")));
		assert_eq!(f("/x/plot.svg"), (Format::Svg, String::from("/x/plot.svg")));
		assert_eq!(f("/x/plot"), (Format::Png, String::from("/x/plot.png")));
		assert_eq!(f("/x/plot.tiff"), (Format::Png, String::from("/x/plot.tiff.png")));
	}

	#[test]
	fn plot_defaults_are_db4s_combo_indexes() {
		let mut s = SqliteSettings::default();
		assert_eq!((default_line(&s), default_shape(&s)), (LineStyle::Line, PointShape::Disc));
		s.plot_line_type = 2;
		s.plot_point_shape = 3;
		assert_eq!((default_line(&s), default_shape(&s)), (LineStyle::StepLeft, PointShape::Circle));
		// A hand-edited file out of range falls back to DB4S's defaults.
		s.plot_line_type = 40;
		s.plot_point_shape = 40;
		assert_eq!((default_line(&s), default_shape(&s)), (LineStyle::Line, PointShape::Disc));
	}
}
