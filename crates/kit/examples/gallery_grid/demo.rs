//! The data grid ([`Grid`]) over a synthetic 100 000 × 50 table: row
//! numbers, a frozen key column, a filter row, a two-column sort, primary
//! and foreign key headers, numbers, NULLs, BLOBs, formatted and
//! conditionally styled cells, skeleton rows past the loaded page and a
//! selected range → `target/kit-gallery-grid-<theme>.png`; the inline
//! editor open on a multi-line value with app content in its slot →
//! `target/kit-gallery-grid-edit-<theme>.png`; scrolled deep and far right,
//! the row numbers, frozen column and header staying put →
//! `target/kit-gallery-grid-scrolled-<theme>.png`.

use std::{borrow::Cow, ops::Range, path::Path};

use stencil_kit::{
	Grid, GridEvent, GridHost, GridModel, SelectMode, Theme,
	grid::{Cell, CellKind, CellStyle, GridCtx, GridPolicy, Header, Pos, Sort},
};
use stencil_ui::{HasUi, Tag, Ui, color::Rgba, gfx};

/// Window size in CSS px.
const SIZE: (u32, u32) = (1280, 720);
/// Device pixels per CSS px.
const SCALE: f32 = 2.0;
/// Rows.
const ROWS: usize = 100_000;
/// Columns.
const COLS: usize = 50;

/// The page around the grid and the app's filter inputs.
const CSS: &str =
	"
.demo{position:absolute;left:24px;top:20px;right:24px;bottom:24px;display:flex;flex-direction:\
	 column;gap:12px}
.demo-head{display:flex;align-items:baseline;gap:10px;padding:0 4px}
.demo-t{font-size:16px;font-weight:550;letter-spacing:-.014em}
.demo-m{font:12px var(--mono);color:var(--t3)}
.demo-card{position:relative;flex:1;min-height:0;display:flex;border-radius:12px;overflow:hidden;\
	 box-shadow:0 0 0 1px var(--l2),0 1px 2px rgba(0,0,0,.04),0 24px 60px -36px rgba(24,30,70,.3)}
.demo-f{width:100%;height:24px;padding:0 \
	 8px;border:0;border-radius:6px;background:var(--l1);font:12px var(--sans);color:var(--t1)}
.demo-pop{min-width:180px;padding:4px;border-radius:10px;background:var(--pop-bg);\
	 -webkit-backdrop-filter:blur(24px) saturate(180%);backdrop-filter:blur(24px) \
	 saturate(180%);box-shadow:0 0 0 1px var(--l2),0 18px 50px -12px rgba(0,0,0,.3),inset 0 1px 0 \
	 var(--glass-hi)}
.demo-pop div{height:26px;display:flex;align-items:center;padding:0 \
	 8px;border-radius:6px;font-size:12.5px;color:var(--t2)}
.demo-pop .on{background:rgb(from var(--accent) r g b/12%);color:var(--t1)}
";

/// First names cells cycle through.
const NAMES: [&str; 12] = [
	"Ada Lovelace",
	"Grace Hopper",
	"Edsger Dijkstra",
	"Barbara Liskov",
	"Donald Knuth",
	"Frances Allen",
	"Ken Thompson",
	"Margaret Hamilton",
	"Dennis Ritchie",
	"Radia Perlman",
	"John Backus",
	"Shafi Goldwasser",
];

/// Cities (the foreign key column shows them).
const CITIES: [&str; 6] = ["Lisbon", "Kyoto", "Montréal", "Nairobi", "Oslo", "Valparaíso"];

/// A deterministic hash of a cell for synthetic values.
const fn mix(row: usize, col: usize) -> usize {
	let x = (row as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
		^ (col as u64).wrapping_mul(0xc2b2_ae3d_27d4_eb4f);
	(x ^ (x >> 29)) as usize
}

/// The synthetic table: rows past `loaded` are still loading.
struct Demo {
	/// Rows loaded so far.
	loaded: Range<usize>,
}

impl GridModel for Demo {
	fn rows(&self) -> usize {
		ROWS
	}

	fn columns(&self) -> usize {
		COLS
	}

	fn header(&self, col: usize) -> Header<'_> {
		match col {
			0 => Header::new("id")
				.underline()
				.title("id INTEGER PRIMARY KEY"),
			1 => Header::new("name").sort(Sort { descending: false, ordinal: Some(2) }),
			2 => Header::new("email"),
			3 => Header::new("city_id")
				.italic()
				.title("References cities(id)\nHold ⌘⇧ and click to jump there"),
			4 => Header::new("score").sort(Sort { descending: true, ordinal: Some(1) }),
			5 => Header::new("notes"),
			6 => Header::new("avatar"),
			7 => Header::new("created"),
			n => Header::new(format!("metric_{n}")),
		}
	}

	fn cell(&self, row: usize, col: usize) -> Cell<'_> {
		if !self.loaded.contains(&row) {
			return Cell::loading(match col {
				1..=3 | 5 => CellKind::Plain,
				6 => CellKind::Binary,
				7 => CellKind::Formatted,
				_ => CellKind::Number,
			});
		}
		let h = mix(row, col);
		match col {
			0 => Cell::new(format!("{}", row + 1), CellKind::Number),
			1 => Cell::new(NAMES[h % NAMES.len()], CellKind::Plain),
			2 => {
				let name = NAMES[h % NAMES.len()]
					.split(' ')
					.next()
					.unwrap_or("x")
					.to_lowercase();
				Cell::new(format!("{name}.{}@example.org", row + 1), CellKind::Plain)
			},
			3 => Cell::new(CITIES[h % CITIES.len()], CellKind::Plain).title("References cities(id)"),
			4 => {
				let score = (h % 1000) as f64 / 10.0;
				let cell = Cell::new(format!("{score:.1}"), CellKind::Number);
				if score >= 90.0 {
					cell.style(CellStyle {
						fg: Some(Rgba::new(0.13, 0.62, 0.4, 1.0)),
						bold: true,
						..CellStyle::default()
					})
				} else {
					cell
				}
			},
			5 if h.is_multiple_of(3) => Cell::new("NULL", CellKind::Absent),
			5 => Cell::new("Prefers async reviews; ships on Fridays …", CellKind::Plain),
			6 => Cell::new("BLOB", CellKind::Binary),
			7 => Cell::new(format!("2024-{:02}-{:02}", 1 + h % 12, 1 + h % 28), CellKind::Formatted),
			_ if h.is_multiple_of(2) => Cell::new(format!("{}", h % 100_000), CellKind::Number),
			_ => Cell::new(format!("{:.3}", (h % 10_000) as f64 / 7.0), CellKind::Number),
		}
	}

	fn edit_text(&self, row: usize, col: usize) -> Cow<'_, str> {
		if col == 5 {
			return Cow::Borrowed(
				"Prefers async reviews;\nships on Fridays.\nAsk about the compiler.",
			);
		}
		self.cell(row, col).text
	}
}

/// The demo document.
struct App {
	/// Its UI.
	ui:    Ui<Self>,
	/// The grid.
	grid:  Option<Grid>,
	/// Its data.
	model: Demo,
}

impl HasUi for App {
	fn ui(&mut self) -> &mut Ui<Self> {
		&mut self.ui
	}
}

impl GridHost for App {
	fn with_grid(&mut self, _: u128, f: &mut dyn FnMut(GridCtx<'_, Self>)) {
		let Self { ui, grid, model } = self;
		if let Some(grid) = grid {
			f(GridCtx { ui, grid, model });
		}
	}

	fn grid_event(&mut self, _: u128, _: GridEvent) {}
}

/// What a gallery page shows beyond the grid at rest.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shot {
	/// A selection.
	Rest,
	/// The inline editor open.
	Edit,
	/// Scrolled to a cell far down and right.
	Scrolled,
}

/// Builds the browse page: heading, then the grid in a card, fitted and
/// filtered, with a range selected (and the editor open, or scrolled).
fn build(app: &mut App, shot: Shot) {
	let ui = &mut app.ui;
	let body = ui.body();
	ui.set_style(body, "margin:0");
	let page = ui.create(Tag::Div);
	ui.add_class(page, "demo");
	ui.append(body, page);
	let head = ui.create(Tag::Div);
	ui.add_class(head, "demo-head");
	ui.append(page, head);
	let t = ui.create(Tag::Span);
	ui.add_class(t, "demo-t");
	ui.append_text(t, "users");
	ui.append(head, t);
	let m = ui.create(Tag::Span);
	ui.add_class(m, "demo-m");
	ui.append_text(m, "100,000 rows · 50 columns");
	ui.append(head, m);
	let card = ui.create(Tag::Div);
	ui.add_class(card, "demo-card");
	ui.append(page, card);

	let mut grid = Grid::mount(ui, card, 1);
	grid.set_frozen(1);
	grid.set_extra_row(true);
	grid.set_policy(GridPolicy { autofit_cap: Some(300.0) });
	app.grid = Some(grid);
	let App { ui, grid, model } = app;
	let grid = grid.as_mut().expect("mounted");
	grid.refresh(ui, model);
	ui.update(0.0);
	grid.refresh(ui, model);
	grid.fit_all(ui, model);
	for col in 0..8 {
		let Some(slot) = grid.extra_slot(col) else {
			continue;
		};
		let input = ui.create(Tag::Input);
		ui.add_class(input, "demo-f");
		ui.set_attr(input, "placeholder", "Filter");
		ui.set_attr(input, "spellcheck", "false");
		ui.append(slot, input);
		if col == 4 {
			ui.set_input_value(input, ">= 80");
		}
	}
	grid.select(ui, Pos::new(3, 1), SelectMode::Replace);
	grid.select(ui, Pos::new(7, 4), SelectMode::Extend);
	grid.select(ui, Pos::new(11, 2), SelectMode::Toggle);
	grid.focus(ui);
	if shot == Shot::Scrolled {
		grid.scroll_to(ui, model, Pos::new(80_000, 30), true);
	}
	if shot == Shot::Edit
		&& let stencil_kit::grid::EditStart::Opened { slot, .. } =
			grid.edit(ui, model, Pos::new(9, 5), None)
	{
		let pop = ui.create(Tag::Div);
		ui.add_class(pop, "demo-pop");
		ui.append(slot, pop);
		for (i, s) in ["Prefers async reviews", "Prefers pairing", "Prefers email"]
			.into_iter()
			.enumerate()
		{
			let row = ui.create(Tag::Div);
			if i == 0 {
				ui.add_class(row, "on");
			}
			ui.append_text(row, s);
			ui.append(pop, row);
		}
	}
	Ui::dispatch_pending(app);
	let App { ui, grid, model } = app;
	ui.update(0.0);
	grid.as_mut().expect("mounted").sync(ui, model);
	// Mount the rows in view, as a frame's callbacks do.
	stencil_ui::settle_items(app);
}

/// Renders the grid pages in both themes into `out`.
pub fn run(gpu: &gfx::Gpu, out: &Path) {
	for (name, shot) in
		[("grid", Shot::Rest), ("grid-edit", Shot::Edit), ("grid-scrolled", Shot::Scrolled)]
	{
		for theme in [Theme::Light, Theme::Dark] {
			let mut renderer = gfx::Renderer::new(gpu);
			let loaded = if shot == Shot::Scrolled {
				79_980..80_016
			} else {
				0..18
			};
			let mut app = App { ui: Ui::new(), grid: None, model: Demo { loaded } };
			stencil_kit::install(&mut app.ui, &[&stencil_theme_geist::GEIST]);
			let errors = app.ui.add_sheet("gallery-grid.css", CSS);
			assert!(errors.is_empty(), "{errors:?}");
			#[expect(clippy::cast_precision_loss, reason = "small viewport sizes")]
			app.ui.set_viewport(SIZE.0 as f32, SIZE.1 as f32, SCALE);
			crate::restyle(&mut app.ui);
			theme.apply(&mut app.ui);
			build(&mut app, shot);
			let path = out.join(format!("kit-gallery-{name}-{}.png", theme.name()));
			let ui = &mut app.ui;
			ui.update(0.0);
			ui.update(2_000.0);
			stencil_ui::settle_items(&mut app);
			let ui = &mut app.ui;
			ui.update(2_000.0);
			let scene = ui.scene(gpu, &mut renderer).clone();
			let canvas = ui.canvas_color();
			#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "scale 2")]
			let px = |css: u32| (css as f32 * SCALE) as u32;
			let image = renderer.render_to_image(
				gpu,
				&scene,
				&mut ui.fonts,
				px(SIZE.0),
				px(SIZE.1),
				SCALE,
				canvas,
			);
			stencil_image::write_png(&path, image.width, image.height, &image.pixels)
				.expect("write png");
			println!("{name} {}: {}", theme.name(), path.display());
		}
	}
}
