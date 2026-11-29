//! The Plot page on the phone (`styles/sqlite-phone-query.css`): the Plot
//! sheet as a full page over the table.
//!
//! ```text
//! .sqq-pl
//!   .sqq-head     Plot · 25 rows                              (⋯)
//!   .sqq-pl-chips X album ▾ · minutes · tracks Y2 · Reset zoom
//!   .sqq-pl-side  a label X plotted sideways: label, bar, value per row
//!   .sqq-pl-slot  a numeric X: the desktop chart (pinch zooms it)
//!   .sqq-seg      Bars · Line · Points · Stacked
//!   .bp           Load all · Copy · Save
//! ```
//!
//! Series are chips, the plotted ones first: a tap plots or drops the column
//! (a selection tick; the row scrolls back to its start), a long press moves
//! it to the other Y axis. Press and hold a row of the sideways chart for its
//! readout; sliding along snaps it from row to row with a selection tick
//! each. A pinch zooms a line or point chart, from the data's own span in to
//! a fiftieth of it, with a rigid tap at either limit; the Reset zoom chip is
//! its twin.

use stencil_db::sqlite::project::{LineStyle, PointShape};
use stencil_i18n::tr;
use stencil_kit::MenuItem;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, InlineStyle, NodeId, PointerButton, Ui, ui};

use super::{
	PlotView, Toggle,
	chart::{self, ColumnType, YAxis, Zoom},
};
use crate::view::{
	Tern,
	block_pill::{self, Act, Pill},
	sqlite::phone_query,
	touch::{self, Haptic},
};

/// The chart type segment's choices.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
	/// Bars side by side.
	#[default]
	Bars,
	/// Points joined by a line.
	Line,
	/// Points alone.
	Points,
	/// Bars stacked.
	Stacked,
}

impl Kind {
	/// Every kind, in the segment's order, with its label.
	const ALL: [(Self, &'static str); 4] = [
		(Self::Bars, "Bars"),
		(Self::Line, "Line"),
		(Self::Points, "Points"),
		(Self::Stacked, "Stacked"),
	];
}

/// The page's phone parts.
pub struct Phone {
	/// `.sqq-pl`.
	root:     NodeId,
	/// The header.
	head:     phone_query::Head,
	/// The chips.
	chips:    NodeId,
	/// The sideways chart.
	side:     NodeId,
	/// Where the desktop chart rides (a numeric X).
	slot:     NodeId,
	/// The readout.
	readout:  NodeId,
	/// The segment.
	seg:      NodeId,
	/// The action pill.
	pill:     Pill,
	/// The chart type (a label X keeps it here; a numeric X maps it to the
	/// line style).
	pub kind: Kind,
	/// The row held for its readout.
	pub held: Option<usize>,
	/// What the page last drew.
	shown:    Option<String>,
	/// The plotted series the chips last led with.
	active:   Vec<String>,
	/// The pinch presses against a zoom limit (its rigid tap played).
	at_limit: bool,
}

/// Mounts the page into the Plot sheet's root `root`.
pub fn mount(ui: &mut Ui<Tern>, root: NodeId, id: u64) -> Phone {
	let r = ui!(ui, root =>
		<div class="sqq-pl">
			<div ref=chips class="sqq-pl-chips" role="toolbar" aria-label={tr!("sqlite.plot_phone.axes_and_series")}/>
			<div ref=side class="sqq-pl-side" role="img" aria-label={tr!("sqlite.plot_phone.plot")}
				on:pointerdown={move |app: &mut Tern, ev| hold(app, id, ev)}
				on:pointermove={move |app: &mut Tern, ev| slide(app, id, ev)}
				on:pointerup={move |app: &mut Tern, _| release(app, id)}
				on:pointercancel={move |app: &mut Tern, _| release(app, id)}/>
			<div ref=slot class="sqq-pl-slot"/>
			<div ref=readout class="sqq-pl-rd" role="status" hidden=""/>
			<div ref=seg class="sqq-seg" role="radiogroup" aria-label={tr!("sqlite.plot_phone.chart_type")}/>
		</div>
	);
	ui.on(r.slot, EventKind::Magnify, move |app: &mut Tern, ev| pinch(app, id, ev));
	let head = phone_query::head(ui, r.root, "Plot", "");
	let first = ui.children(r.root).first().copied();
	ui.insert_before(r.root, head.root, first);
	phone_query::head_button(
		ui,
		head,
		Icon::More,
		&tr!("sqlite.plot_phone.plot_options"),
		move |app, ev| {
			super::options_menu(app, id, ev);
		},
	);
	let pill = block_pill::mount(ui, r.root);
	phone_query::pushable(ui, root);
	Phone {
		root: r.root,
		head,
		chips: r.chips,
		side: r.side,
		slot: r.slot,
		readout: r.readout,
		seg: r.seg,
		pill,
		kind: Kind::Bars,
		held: None,
		shown: None,
		active: Vec::new(),
		at_limit: false,
	}
}

/// Brings the page up to date (the phone).
pub fn sync(ui: &mut Ui<Tern>, plot: &mut PlotView) {
	let id = plot.id;
	// A numeric X draws in the desktop chart, moved into the page.
	if ui.parent(plot.chart) != Some(plot.phone.slot) {
		ui.append(plot.phone.slot, plot.chart);
	}
	let bars = plot.data.as_ref().is_some_and(chart::Data::bars);
	let key = format!(
		"{}|{:?}|{:?}|{:?}|{:?}|{}|{:?}",
		plot.built_seq,
		plot.settings,
		plot.loaded,
		plot.phone.kind,
		plot.phone.held,
		plot.zoom != Zoom::default(),
		plot.columns
	);
	if plot.phone.shown.as_deref() == Some(key.as_str()) {
		return;
	}
	plot.phone.shown = Some(key);
	let (loaded, total) = plot.loaded;
	let rows = match total {
		Some(t) if t > loaded => tr!(
			"sqlite.plot_phone.loaded_of_t_rows",
			loaded = stencil_i18n::Arg::display(&(loaded)),
			t = stencil_i18n::Arg::display(&(t))
		),
		_ => tr!(
			"sqlite.plot_phone.loaded_row_value",
			loaded = stencil_i18n::Arg::display(&(loaded)),
			value = stencil_i18n::Arg::display(&(if loaded == 1 { "" } else { "s" }))
		),
	};
	ui.set_text(plot.phone.head.sub, &rows);
	ui.toggle_class(plot.phone.root, "sideways", bars);
	ui.toggle_class(plot.phone.root, "numeric", !bars && plot.data.is_some());
	chips(ui, plot, id);
	// A series just plotted leads the chips: the row scrolls back to show it
	// (it was tapped where the row had scrolled to).
	let active: Vec<String> = plot
		.columns
		.iter()
		.map(|c| c.name.clone())
		.filter(|n| {
			plot.settings.y1.get(n).is_some_and(|s| s.active)
				|| plot.settings.y2.get(n).is_some_and(|s| s.active)
		})
		.collect();
	if active != plot.phone.active {
		ui.scroll_to(plot.phone.chips, 0.0, 0.0, stencil_ui::ScrollBehavior::Smooth);
		plot.phone.active = active;
	}
	segment(ui, plot, id, bars);
	if bars {
		sideways(ui, plot);
	} else {
		ui.clear_children(plot.phone.side);
		ui.set_attr(plot.phone.readout, "hidden", "");
	}
	let partial = total.is_some_and(|t| t > loaded);
	let drawn = plot.data.is_some();
	block_pill::set(ui, plot.phone.pill, vec![
		Act::new(tr!("sqlite.plot_phone.load_all"))
			.icon(Icon::Download)
			.key("load-all")
			.off(!partial)
			.on_click(move |app| super::load_all(app, id)),
		Act::new(tr!("sqlite.plot_phone.copy"))
			.icon(Icon::Copy)
			.bare()
			.key("copy")
			.off(!drawn)
			.on_click(move |app| super::copy_image(app, id)),
		Act::new(tr!("sqlite.plot_phone.save"))
			.icon(Icon::Save)
			.key("save")
			.off(!drawn)
			.on_click(move |app| super::ask_save(app, id)),
	]);
}

/// The X chip, a chip per numeric column (plotted ones first), and Reset
/// zoom while zoomed.
fn chips(ui: &mut Ui<Tern>, plot: &PlotView, id: u64) {
	let c = plot.phone.chips;
	ui.clear_children(c);
	let x = plot.settings.x_axis.clone();
	let x_label = if x.is_empty() {
		String::from("choose")
	} else {
		x.clone()
	};
	let xb = ui!(ui, c =>
		<button class="sqq-pchip x tp-press" type="button" data-key="x" aria-haspopup="menu"
			aria-label={tr!("sqlite.plot_phone.x_axis_x_label", x_label = stencil_i18n::Arg::display(&(x_label)))}>
			<span class="sqq-pchip-k">"X"</span><span>{x_label}</span><i:chev/>
		</button>
	)
	.root;
	ui.on(xb, EventKind::Click, move |app: &mut Tern, ev| x_menu(app, id, ev));
	// The plotted series lead, so they show without scrolling the chips.
	let active = |name: &str| {
		plot.settings.y1.get(name).is_some_and(|s| s.active)
			|| plot.settings.y2.get(name).is_some_and(|s| s.active)
	};
	let mut cols: Vec<_> = plot
		.columns
		.iter()
		.filter(|c| c.ty == ColumnType::Numeric && c.name != x)
		.collect();
	cols.sort_by_key(|c| !active(&c.name));
	for col in cols {
		let y1 = plot.settings.y1.get(&col.name).filter(|s| s.active);
		let y2 = plot.settings.y2.get(&col.name).filter(|s| s.active);
		let on = y1.or(y2);
		let axis = if y2.is_some() { YAxis::Y2 } else { YAxis::Y1 };
		let name = col.name.clone();
		let b = ui!(ui, c =>
			<button class="sqq-pchip tp-press" class:on={on.is_some()} type="button" role="switch"
				aria-checked={if on.is_some() { "true" } else { "false" }} data-key={format!("y-{name}")}>
				<i class="sqq-pchip-dot" aria-hidden="true"/><span>{name.clone()}</span>
			</button>
		)
		.root;
		if let Some(s) = on {
			let color = if s.color.is_empty() {
				super::PALETTE[0].to_owned()
			} else {
				s.color.clone()
			};
			ui.style(b).var("--c", &color);
		}
		if y2.is_some() {
			ui!(ui, b => <span class="sqq-pchip-y2">"Y2"</span>);
		}
		let n = name.clone();
		ui.on(b, EventKind::Click, move |app: &mut Tern, _| {
			touch::haptic(app, Haptic::Selection);
			super::toggle_y(app, id, axis, &n);
		});
		ui.on(b, EventKind::PointerDown, move |app: &mut Tern, ev| {
			if ev.button != PointerButton::Secondary {
				return;
			}
			ev.prevent();
			ev.stop();
			touch::haptic(app, Haptic::Medium);
			let (x, y) = (ev.x, ev.y);
			let n1 = name.clone();
			let n2 = name.clone();
			let to = if axis == YAxis::Y2 {
				tr!("sqlite.plot_phone.move_to_y1")
			} else {
				tr!("sqlite.plot_phone.move_to_y2")
			};
			let other = if axis == YAxis::Y2 {
				YAxis::Y1
			} else {
				YAxis::Y2
			};
			let items = vec![MenuItem::new(to).on_click(move |app: &mut Tern| {
				if on_axis(app, id, axis, &n1) {
					super::toggle_y(app, id, axis, &n1);
				}
				super::toggle_y(app, id, other, &n2);
			})];
			crate::view::menus::open_at(app, x, y, items);
		});
	}
	if plot.zoom != Zoom::default() {
		ui!(ui, c =>
			<button class="sqq-pchip tp-press" type="button" data-key="reset-zoom"
				on:click={move |app: &mut Tern, _| super::reset_view(app, id)}><i:fit/>{tr!("sqlite.plot_phone.reset_zoom")}</button>
		);
	}
}

/// Whether column `name` plots on `axis` in block `id`.
fn on_axis(app: &Tern, id: u64, axis: YAxis, name: &str) -> bool {
	app.stage.sqlite(id).is_some_and(|v| {
		let map = if axis == YAxis::Y2 {
			&v.plot.settings.y2
		} else {
			&v.plot.settings.y1
		};
		map.get(name).is_some_and(|s| s.active)
	})
}

/// The X chip's menu: every column.
fn x_menu(app: &mut Tern, id: u64, ev: &Event) {
	let Some(plot) = app.stage.sqlite(id).map(|v| &v.plot) else {
		return;
	};
	let items = plot
		.columns
		.iter()
		.map(|c| {
			let name = c.name.clone();
			MenuItem::new(c.name.clone())
				.checked(c.name == plot.settings.x_axis)
				.sub(c.ty.display_label())
				.on_click(move |app: &mut Tern| {
					touch::haptic(app, Haptic::Selection);
					if app
						.stage
						.sqlite(id)
						.is_none_or(|v| v.plot.settings.x_axis != name)
					{
						super::set_x(app, id, &name);
					}
				})
		})
		.collect();
	crate::view::menus::toggle_below(app, ev.current, items);
}

/// The chart type segment.
fn segment(ui: &mut Ui<Tern>, plot: &PlotView, id: u64, bars: bool) {
	let seg = plot.phone.seg;
	ui.clear_children(seg);
	let now = if bars {
		if plot.settings.stacked_bars
			&& plot.phone.kind != Kind::Line
			&& plot.phone.kind != Kind::Points
		{
			Kind::Stacked
		} else {
			plot.phone.kind
		}
	} else {
		match plot.line {
			LineStyle::None => Kind::Points,
			LineStyle::Impulse => Kind::Bars,
			_ => Kind::Line,
		}
	};
	for (kind, label) in Kind::ALL {
		let on = kind == now;
		ui!(ui, seg =>
			<button class="sqq-seg-b tp-press" class:on={on} type="button" role="radio"
				aria-checked={if on { "true" } else { "false" }} data-key={format!("kind-{}", label.to_lowercase())}
				on:click={move |app: &mut Tern, _| set_kind(app, id, kind)}>{label}</button>
		);
	}
}

/// A chart type chosen.
fn set_kind(app: &mut Tern, id: u64, kind: Kind) {
	touch::haptic(app, Haptic::Selection);
	let Some(plot) = app.stage.sqlite_mut(id).map(|v| &mut v.plot) else {
		return;
	};
	let bars = plot.data.as_ref().is_some_and(chart::Data::bars);
	plot.phone.kind = kind;
	plot.phone.held = None;
	if bars {
		super::set_toggle(app, id, Toggle::Stacked, Some(kind == Kind::Stacked));
		return;
	}
	match kind {
		Kind::Line => super::set_line(app, id, LineStyle::Line),
		Kind::Points => {
			super::set_line(app, id, LineStyle::None);
			super::set_shape(app, id, PointShape::Disc);
		},
		Kind::Bars | Kind::Stacked => super::set_line(app, id, LineStyle::Impulse),
	}
}

/// A label X plotted sideways: a row per label with its bars (or points)
/// and the first series' value.
fn sideways(ui: &mut Ui<Tern>, plot: &PlotView) {
	let side = plot.phone.side;
	ui.clear_children(side);
	let Some(data) = &plot.data else {
		return;
	};
	if data.series.is_empty() {
		ui!(ui, side => <p class="sqq-help">{tr!("sqlite.plot_phone.choose_a_series_to_plot")}</p>);
		return;
	}
	let kind = if plot.settings.stacked_bars && plot.phone.kind == Kind::Bars {
		Kind::Stacked
	} else {
		plot.phone.kind
	};
	let y1: Vec<&chart::Series> = data.series.iter().filter(|s| s.axis == YAxis::Y1).collect();
	let y2: Vec<&chart::Series> = data.series.iter().filter(|s| s.axis == YAxis::Y2).collect();
	let max_of = |series: &[&chart::Series], stacked: bool| -> f64 {
		(0..data.x.len())
			.map(|r| {
				let vals = series.iter().map(|s| s.y[r]).filter(|v| v.is_finite());
				if stacked {
					vals.map(|v| v.max(0.0)).sum()
				} else {
					vals.fold(0.0, f64::max)
				}
			})
			.fold(0.0, f64::max)
	};
	let m1 = max_of(&y1, kind == Kind::Stacked).max(f64::MIN_POSITIVE);
	let m2 = max_of(&y2, false).max(f64::MIN_POSITIVE);
	for (r, label) in data.labels.iter().enumerate() {
		let held = plot.phone.held == Some(r);
		let row = ui!(ui, side =>
			<div class="sqq-pl-row" class:held={held}>
				<span class="sqq-pl-lb">{label.clone()}</span>
				<span ref=track class="sqq-pl-tr"/>
				<span class="sqq-pl-v">{data.series.first().map_or_default(|s| chart::format_number(s.y[r], true, [0.0, m1]))}</span>
			</div>
		);
		let mut start = 0.0;
		for (k, s) in y1.iter().enumerate() {
			let v = s.y[r];
			if !v.is_finite() {
				continue;
			}
			let w = (v.max(0.0) / m1 * 100.0) as f32;
			let style = InlineStyle::new().with_var("--c", &s.color);
			let el = match kind {
				Kind::Points | Kind::Line => ui!(ui, row.track => <i class="sqq-pl-pt" class:line={kind == Kind::Line} style={style}/>).root,
				Kind::Stacked => ui!(ui, row.track => <i class="sqq-pl-bar st" style={style}/>).root,
				Kind::Bars => ui!(ui, row.track => <i class="sqq-pl-bar" style={style}/>).root,
			};
			match kind {
				Kind::Stacked => {
					ui.style(el)
						.var("--x", &format!("{start:.2}%"))
						.var("--w", &format!("{w:.2}%"));
					start += w;
				},
				Kind::Bars => {
					let n = y1.len().max(1) as f32;
					ui.style(el)
						.var("--w", &format!("{w:.2}%"))
						.var("--k", &format!("{k}"))
						.var("--n", &format!("{n}"));
				},
				_ => {
					ui.style(el).var("--x", &format!("{w:.2}%"));
				},
			}
		}
		for s in &y2 {
			let v = s.y[r];
			if v.is_finite() {
				let x = (v.max(0.0) / m2 * 100.0) as f32;
				ui!(ui, row.track => <i class="sqq-pl-pt y2" style={InlineStyle::new().with_var("--c", &s.color).with_var("--x", &format!("{x:.2}%"))}/>);
			}
		}
	}
	// The readout of the held row.
	let rd = plot.phone.readout;
	ui.clear_children(rd);
	match plot.phone.held.filter(|&r| r < data.labels.len()) {
		Some(r) => {
			ui.remove_attr(rd, "hidden");
			let model = plot.rows.get(r).copied().unwrap_or(r) + 1;
			ui!(ui, rd => <div class="sqq-pl-rt"><b>{data.labels[r].clone()}</b><span>{tr!("sqlite.plot_phone.row_model", model = stencil_i18n::Arg::display(&(model)))}</span></div>);
			let line = data
				.series
				.iter()
				.map(|s| format!("{} {}", s.name, chart::format_number(s.y[r], true, [0.0, m1])))
				.collect::<Vec<_>>()
				.join(" · ");
			ui!(ui, rd => <div class="sqq-pl-rv">{line}</div>);
			ui.style(rd).var("--row", &format!("{r}"));
		},
		None => ui.set_attr(rd, "hidden", ""),
	}
}

/// The sideways row under window y `y`.
fn row_at(app: &mut Tern, id: u64, y: f32) -> Option<usize> {
	let plot = &app.stage.sqlite(id)?.plot;
	let n = plot.data.as_ref()?.labels.len();
	let rows: Vec<NodeId> = app.ui.children(plot.phone.side).to_vec();
	let ui = &mut app.ui;
	let rects: Vec<_> = rows.iter().take(n).map(|&row| ui.rect(row)).collect();
	rects
		.iter()
		.position(|r| y >= r.y && y < r.y + r.h)
		.or_else(|| {
			let first = rects.first()?;
			Some(if y < first.y { 0 } else { n.saturating_sub(1) })
		})
}

/// A press and hold on the sideways chart (a long press arrives as the
/// secondary press): the readout of the row under the finger.
fn hold(app: &mut Tern, id: u64, ev: &mut Event) {
	if ev.button != PointerButton::Secondary {
		return;
	}
	ev.prevent();
	ev.stop();
	app.ui.set_pointer_capture(ev.current);
	let row = row_at(app, id, ev.y);
	set_held(app, id, row);
}

/// The finger slides: the readout snaps to the row under it.
fn slide(app: &mut Tern, id: u64, ev: &mut Event) {
	if app
		.stage
		.sqlite(id)
		.is_none_or(|v| v.plot.phone.held.is_none())
	{
		return;
	}
	ev.prevent();
	let row = row_at(app, id, ev.y);
	set_held(app, id, row);
}

/// The finger lifts: the readout goes.
fn release(app: &mut Tern, id: u64) {
	app.ui.release_pointer_capture();
	if app
		.stage
		.sqlite(id)
		.is_some_and(|v| v.plot.phone.held.is_some())
	{
		set_held(app, id, None);
	}
}

/// Holds `row` (a selection tick when it changes).
fn set_held(app: &mut Tern, id: u64, row: Option<usize>) {
	let Some(plot) = app.stage.sqlite_mut(id).map(|v| &mut v.plot) else {
		return;
	};
	if plot.phone.held == row {
		return;
	}
	plot.phone.held = row;
	if row.is_some() {
		touch::haptic(app, Haptic::Selection);
	}
	app.render();
}

/// Block `id` holds sideways row `row` (scenarios: `sqlite plot readout`).
pub fn readout(app: &mut Tern, id: u64, row: Option<usize>) {
	set_held(app, id, row);
}

/// A pinch on the numeric chart: it zooms about its center, within the
/// limits of [`super::pinch_zoom`]; reaching one plays the rigid tap once,
/// until the pinch moves off it.
fn pinch(app: &mut Tern, id: u64, ev: &mut Event) {
	if ev.scale > 0.0 && (ev.scale - 1.0).abs() > f32::EPSILON {
		let limit = super::pinch_zoom(app, id, f64::from(1.0 / ev.scale));
		let Some(phone) = app.stage.sqlite_mut(id).map(|v| &mut v.plot.phone) else {
			return;
		};
		let hit = limit && !phone.at_limit;
		phone.at_limit = limit;
		if hit {
			touch::haptic(app, Haptic::Rigid);
		}
		app.render();
	}
	ev.prevent();
}
