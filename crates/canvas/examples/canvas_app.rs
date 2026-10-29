//! A standalone canvas: one [`CanvasView`] filling the window, with its
//! chrome and its own keys, on the standard app runtime.
//!
//! ```text
//! cango run -p stencil-canvas --example canvas_app                  # a window
//! cango run -p stencil-canvas --example canvas_app -- shot demo --theme both
//! ```
//!
//! Scenarios live in `crates/canvas/goldens/canvas_app/`; their world
//! commands are [`World`] (`canvas_app help dev` lists them).

#[path = "common/mod.rs"]
mod common;

use std::{collections::HashMap, fmt};

use glam::DVec2;
use serde_json::{Value, json};
use stencil_canvas::{
	editor::{CLIP_TYPE, Command, Editor, MenuFacts},
	export,
	model::{
		Align, Color, Form, Image, Kind, Look, Meta, Paper, Pen, Route, Snapshot, Swatch, Text,
		TextStyle, VAlign,
	},
	view::{self, CanvasEvent, CanvasHost, CanvasView, Export, ImageFormat, Options},
};
use stencil_harness::{CommandError, Settle, scenario::World as WorldCommand};
use stencil_kit::Theme;
use stencil_platform::Host;
use stencil_system::{
	DialogId, DialogResult, FileFilter, HasSystem, OpenDialog, SaveDialog, System, SystemEvent,
};
use stencil_ui::{
	HasUi, InputEvent, Modifiers, Pencil, PencilAction, PencilGesture, Pointer, PointerButton,
	PointerType, Preferences, ScrollPhase, Ui,
};
use stencil_window::{
	Clipboard, ClipboardData, Doc, Mode, WindowOptions,
	grammar::{Arg, Grammar},
};

/// The one canvas's key.
const KEY: u64 = 1;
/// The scenario pen's pointer id.
const PEN_ID: u32 = 2;
/// A scenario pen's pressure when the command gives none.
const PEN_PRESSURE: f32 = 0.5;

/// What a pending dialog is for.
enum Pending {
	/// Save an export.
	Export(Export),
	/// Insert the picked images at a page point.
	Image(DVec2),
}

/// A paste the object menu asked for.
struct MenuPaste {
	/// Where, view px (`None`: where the editor puts it).
	at: Option<DVec2>,
}

/// A clipboard as the canvas reads it.
struct Board<'a>(&'a dyn Clipboard);

impl view::Pasteboard for Board<'_> {
	fn types(&self) -> Vec<String> {
		self.0.types()
	}

	fn flavors(&self, types: &[&str]) -> Vec<(String, Vec<u8>)> {
		self.0.flavors(types)
	}

	fn standard(&self) -> view::Standard {
		let data = self.0.data();
		view::Standard {
			text:   data.text,
			html:   data.html,
			files:  data.files,
			bitmap: data.image.map(|i| (i.width, i.height, i.scale, i.pixels)),
		}
	}
}

/// The app: one canvas.
pub struct App {
	/// The document.
	ui:      Ui<Self>,
	/// The canvas.
	view:    Option<CanvasView>,
	/// Dialogs, clipboard writes.
	system:  System,
	/// Dialogs waiting for an answer.
	pending: HashMap<DialogId, Pending>,
	/// The object menu asked to paste; the window reads the clipboard in
	/// [`Doc::sync`].
	paste:   Option<MenuPaste>,
	/// Edits made (what a host would persist).
	edits:   usize,
	/// The last object menu's facts (for `state`).
	menu:    Option<MenuFacts>,
	/// The scenario pen (`pen` commands), once it came near.
	pen:     Option<ScenarioPen>,
}

/// Where the scenario pen is and what it does.
#[derive(Clone, Copy)]
struct ScenarioPen {
	/// Viewport point.
	at:       [f32; 2],
	/// Pressure while down.
	pressure: f32,
	/// Touching the surface.
	down:     bool,
}

impl HasUi for App {
	fn ui(&mut self) -> &mut Ui<Self> {
		&mut self.ui
	}
}

impl CanvasHost for App {
	fn canvas(&mut self, key: u64) -> Option<&mut CanvasView> {
		(key == KEY).then_some(self.view.as_mut()).flatten()
	}

	fn canvas_event(&mut self, key: u64, event: CanvasEvent) {
		match event {
			CanvasEvent::Changed(changes) => self.edits += changes.len(),
			CanvasEvent::Menu { x, y, facts } => {
				self.menu = Some(facts);
				CanvasView::open_menu(self, key, x, y, &facts);
			},
			CanvasEvent::Copied(clip) => self.system.set_clipboard(ClipboardData {
				text: clip.text,
				custom: vec![(CLIP_TYPE.to_owned(), clip.data)],
				..ClipboardData::default()
			}),
			CanvasEvent::CopyAs(format) => {
				if let Err(e) = self.copy_as(format) {
					tracing::warn!(%e, "copy as failed");
				}
			},
			CanvasEvent::Paste { at } => self.paste = Some(MenuPaste { at }),
			CanvasEvent::PickImage { at } => {
				let id = self.system.open_dialog(OpenDialog {
					title: Some("Insert image".to_owned()),
					multiple: true,
					filters: vec![FileFilter {
						name:       "Images".to_owned(),
						extensions: ["png", "jpg", "jpeg", "gif", "webp", "bmp", "tiff"]
							.map(str::to_owned)
							.to_vec(),
					}],
					..OpenDialog::default()
				});
				self.pending.insert(id, Pending::Image(at));
			},
			CanvasEvent::Export(kind) => {
				let ext = match kind {
					Export::Png => "png",
					Export::Svg => "svg",
					Export::Canvas => export::EXTENSION,
				};
				let id = self.system.save_dialog(SaveDialog {
					title: Some("Export".to_owned()),
					name: Some(format!("Canvas.{ext}")),
					filters: vec![FileFilter {
						name:       ext.to_uppercase(),
						extensions: vec![ext.to_owned()],
					}],
					..SaveDialog::default()
				});
				self.pending.insert(id, Pending::Export(kind));
			},
			CanvasEvent::Focus(_) | CanvasEvent::Minimap(_) => {},
		}
	}
}

impl Doc for App {
	const SERVICES: &'static [stencil_window::Service] = &[stencil_system::service::<Self>()];

	fn preferences(&mut self, system: Preferences) -> Preferences {
		let theme = if system.dark { Theme::Dark } else { Theme::Light };
		theme.apply(&mut self.ui);
		CanvasView::refresh(self, KEY);
		system
	}

	fn fit(&mut self, _now_ms: f64) -> bool {
		if let Some(view) = &self.view {
			view.fit(&mut self.ui);
		}
		false
	}

	fn paste(&mut self, clipboard: &dyn Clipboard) -> bool {
		if !self.view.as_ref().is_some_and(|v| v.holds_focus(&self.ui)) {
			return false;
		}
		CanvasView::paste_board(self, KEY, &Board(clipboard), None, false)
	}

	fn sync(&mut self, host: &mut Host) {
		if let Some(MenuPaste { at }) = self.paste.take() {
			CanvasView::paste_board(self, KEY, &Board(&*host), at, false);
		}
	}
}

impl HasSystem for App {
	fn system(&mut self) -> &mut System {
		&mut self.system
	}

	fn system_event(&mut self, event: &SystemEvent) {
		let SystemEvent::Dialog { id, result } = event else {
			return;
		};
		match (self.pending.remove(id), result) {
			(Some(Pending::Image(at)), DialogResult::Open { files, blobs }) => {
				let bytes = blobs
					.iter()
					.map(|b| b.bytes.to_vec())
					.chain(files.iter().filter_map(|f| std::fs::read(f).ok()))
					.collect();
				CanvasView::paste_images(self, KEY, bytes, Some(at));
			},
			(Some(Pending::Export(kind)), DialogResult::Save(Some(path))) => {
				if let Err(e) = self.export(kind, path) {
					tracing::warn!(%e, "export failed");
				}
			},
			_ => {},
		}
	}
}

impl App {
	/// Feeds `event` to the document as the window would.
	fn input(&mut self, event: InputEvent) {
		Ui::handle_input(self, |app| &mut app.ui, event);
		Ui::dispatch_pending(self, |app| &mut app.ui);
	}

	/// The scenario pen touching with `pressure` (0 hovering), tilted
	/// `[tiltX, tiltY]` degrees.
	const fn pen_pointer(pressure: f32, tilt: [f32; 2]) -> Pointer {
		Pointer { kind: PointerType::Pen, id: PEN_ID, pressure, tilt, primary: true, eraser: false }
	}

	/// The pen down, or the error a command that needs it down gives.
	fn pen_down(&self, command: &str) -> Result<ScenarioPen, CommandError> {
		self
			.pen
			.filter(|p| p.down)
			.ok_or_else(|| CommandError::Failed(format!("{command}: the pen is not down")))
	}

	/// Writes `kind` of the selection (else the document) to `path`.
	fn export(&mut self, kind: Export, path: &std::path::Path) -> Result<(), String> {
		let dark = Theme::current(&self.ui) == Theme::Dark;
		let Self { ui, view, .. } = self;
		let view = view.as_ref().ok_or("no canvas")?;
		let bytes = match kind {
			Export::Png => view.picture(ImageFormat::Png, dark, &mut ui.fonts),
			Export::Svg => view.picture(ImageFormat::Svg, dark, &mut ui.fonts),
			Export::Canvas => Ok(export::file(view.editor().doc())),
		}
		.map_err(|e| e.to_string())?;
		std::fs::write(path, bytes).map_err(|e| e.to_string())
	}

	/// Puts the selection (else the document) on the clipboard as `format`:
	/// SVG as its markup (text) and an SVG image, PNG as a bitmap.
	fn copy_as(&mut self, format: ImageFormat) -> Result<(), String> {
		let dark = Theme::current(&self.ui) == Theme::Dark;
		let Self { ui, view, system, .. } = self;
		let view = view.as_ref().ok_or("no canvas")?;
		let bytes = view
			.picture(format, dark, &mut ui.fonts)
			.map_err(|e| e.to_string())?;
		let data = match format {
			ImageFormat::Svg => ClipboardData {
				text: Some(String::from_utf8_lossy(&bytes).into_owned()),
				custom: vec![("public.svg-image".to_owned(), bytes)],
				..ClipboardData::default()
			},
			ImageFormat::Png => {
				let sniffed = stencil_image::Format::sniff(&bytes).ok_or("not an image")?;
				let limits =
					stencil_image::Limits { side: export::MAX_PNG_SIDE, pixels: 128 * 1024 * 1024 };
				let bitmap =
					stencil_image::decode(sniffed, &bytes, limits).map_err(|e| e.to_string())?;
				ClipboardData {
					image: Some(stencil_window::Image {
						width:    bitmap.width,
						height:   bitmap.height,
						scale:    f64::from(export::SCALE),
						pixels:   std::sync::Arc::from(bitmap.pixels.as_slice()),
						template: false,
					}),
					..ClipboardData::default()
				}
			},
		};
		system.set_clipboard(data);
		Ok(())
	}

	/// What tests and agents check.
	#[expect(clippy::needless_pass_by_ref_mut, reason = "the runtime's `state` hook signature")]
	fn state(&mut self) -> Value {
		let editor = self
			.view
			.as_ref()
			.map_or(Value::Null, |v| v.editor().state());
		json!({
			"editor": editor,
			"edits": self.edits,
			"focused": self.view.as_ref().is_some_and(|v| v.holds_focus(&self.ui)),
			"minimap": self.view.as_ref().is_some_and(CanvasView::minimap),
			"menu": self.menu.map(|m| json!({"selected": m.selected, "several": m.several})),
		})
	}

	/// Loads `snapshot` into the canvas and fits it.
	fn load(&mut self, snapshot: Snapshot) {
		CanvasView::reset(self, KEY, snapshot);
		CanvasView::run(self, KEY, Command::ZoomToFit);
	}
}

/// The window.
fn options() -> WindowOptions {
	WindowOptions {
		title: "Canvas".into(),
		size: stencil_platform::Size { width: 1440.0, height: 900.0 },
		min_size: stencil_platform::Size { width: 640.0, height: 480.0 },
		titlebar_height: 56.0,
		traffic_lights_x: 18.0,
		chrome: stencil_platform::Chrome::Integrated,
		..Default::default()
	}
}

/// Nerd Fonts' icons (Symbols Nerd Font 3.5.1, the proportional one), the
/// face private-use characters in the canvas's text take when no family of
/// their style maps them ([`boot`]).
const SYMBOLS: &[u8] = include_bytes!("../../../assets/fonts/SymbolsNerdFont-Regular.ttf");

/// Boots the app with an empty canvas.
#[stencil_window::app(
	name = "canvas_app",
	id = "so.stencil.canvas-app",
	world = World,
	window = options,
	goldens = "goldens/canvas_app",
	appearances = [false, true],
	extensions = [
		stencil_chrome::Chrome,
		stencil_devtools::Devtools,
		stencil_system::Integration,
		stencil_spelling::Spelling
	],
	state = App::state
)]
pub fn boot(_args: &[String], mode: Mode) -> Result<App, String> {
	stencil_effects::install();
	let mut ui = Ui::new();
	stencil_kit::install(&mut ui, &stencil_theme_geist::GEIST);
	ui.fonts.add_private_use_fallback(SYMBOLS);
	ui.add_compiled(&view::SHEET);
	ui.add_sheet("canvas_app.css", "body{margin:0;overflow:hidden;background:var(--page)}");
	let seed = match mode {
		Mode::Headless => 7,
		Mode::Window => std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.map_or(7, |d| d.as_nanos() as u64),
	};
	let editor = Editor::new(Snapshot::default(), seed);
	let body = ui.body();
	let view = CanvasView::mount(&mut ui, body, KEY, editor, Options { keys: true, chrome: true });
	view.focus(&mut ui);
	Ok(App {
		ui,
		view: Some(view),
		system: System::default(),
		pending: HashMap::new(),
		paste: None,
		edits: 0,
		menu: None,
		pen: None,
	})
}

/// A board with every kind of shape: boxes with labels, an arrow between
/// them, ink, a highlight and text.
fn demo(look: Look) -> Snapshot {
	let mut rng = common::Rng::new(5);
	let pale = Some(Color::Swatch(Swatch::PALE));
	let blue = Some(Color::Swatch(Swatch::SKY));
	let note = |text: &str, w: f64, size: f32| {
		Kind::Text(Text {
			text: text.to_owned(),
			w,
			h: f64::from(size) * 1.2,
			style: TextStyle {
				size,
				align: Align::Start,
				valign: VAlign::Top,
				..TextStyle::default()
			},
			autosize: true,
		})
	};
	let kinds = vec![
		(DVec2::new(0.0, -90.0), 0.0, note("Launch plan", 300.0, 32.0)),
		(DVec2::new(0.0, 0.0), 0.0, common::geo(Form::Rect, 200.0, 110.0, pale, "Research")),
		(DVec2::new(330.0, 0.0), 0.0, common::geo(Form::Ellipse, 190.0, 110.0, blue, "Prototype")),
		(DVec2::new(650.0, -10.0), 0.0, common::geo(Form::Diamond, 160.0, 130.0, None, "Ship?")),
		(DVec2::new(205.0, 55.0), 0.0, common::arrow(DVec2::new(120.0, 0.0), "", Route::Straight)),
		(DVec2::new(525.0, 55.0), 0.0, common::arrow(DVec2::new(120.0, 0.0), "then", Route::Curve)),
		(
			DVec2::new(20.0, 200.0),
			0.0,
			common::ink(
				common::scribble(&mut rng, 180, 160.0),
				Color::Swatch(Swatch::BLUE),
				5.0,
				Pen::Ink,
			),
		),
		(
			DVec2::new(300.0, 214.0),
			0.0,
			common::ink(
				(0..50)
					.map(|i| stencil_canvas::model::InkPoint {
						x:        i as f32 * 4.0,
						y:        (i as f32 * 0.3).sin() * 2.0,
						pressure: 0.5,
					})
					.collect(),
				Color::Swatch(Swatch::YELLOW),
				22.0,
				Pen::Highlighter,
			),
		),
		(DVec2::new(300.0, 200.0), 0.0, note("Talk to five users", 220.0, 18.0)),
		(
			DVec2::new(560.0, 190.0),
			-0.06,
			common::geo(
				Form::Rect,
				180.0,
				90.0,
				Some(Color::Swatch(Swatch::YELLOW)),
				"Remember the demo",
			),
		),
	];
	Snapshot {
		meta: Meta { look, paper: Paper::Dots },
		shapes: common::place(kinds, 3),
		..Snapshot::default()
	}
}

/// A 480×360 picture beside a labelled box.
fn picture_board() -> Snapshot {
	let asset = common::picture();
	let image = Kind::Image(Image { asset: asset.id, w: 480.0, h: 360.0, crop: None });
	let kinds = vec![
		(DVec2::ZERO, 0.0, image),
		(DVec2::new(560.0, 120.0), 0.0, common::geo(Form::Rect, 200.0, 120.0, None, "Caption")),
	];
	Snapshot {
		meta: Meta { look: Look::Clean, paper: Paper::Dots },
		shapes: common::place(kinds, 3),
		assets: vec![asset],
		..Snapshot::default()
	}
}

/// The app's scenario commands.
#[derive(Grammar)]
pub enum World {
	/// Loads the demo board.
	#[op("seed demo")]
	SeedDemo,
	/// Loads an empty board.
	#[op("seed empty")]
	SeedEmpty,
	/// Loads a picture beside a box.
	#[op("seed image")]
	SeedImage,
	/// Sets the look.
	#[op("look {look}")]
	Look(LookName),
	/// Runs a canvas command by its id.
	#[op("run {command}")]
	Run(CommandId),
	/// Selects every shape.
	#[op("select all")]
	SelectAll,
	/// Selects nothing.
	#[op("select none")]
	SelectNone,
	/// Selects the Nth shape in paint order.
	#[op("select {n}")]
	Select(usize),
	/// Opens the object menu popover at a viewport point.
	#[op("object-menu {x} {y}")]
	ObjectMenu(f32, f32),
	/// Touches the pen down at a viewport point (pressure 0.5 unless given).
	#[op("pen down {x} {y} [pressure {pressure}]")]
	PenDown {
		/// Viewport x.
		x:        f32,
		/// Viewport y.
		y:        f32,
		/// `0..=1`.
		pressure: Option<f32>,
	},
	/// Drags the pen to a viewport point in `steps` even moves (default 1),
	/// its pressure easing to `pressure` (default: unchanged).
	#[op("pen move {x} {y} [pressure {pressure}] [steps {steps}]")]
	PenMove {
		/// Viewport x.
		x:        f32,
		/// Viewport y.
		y:        f32,
		/// `0..=1` at the end of the move.
		pressure: Option<f32>,
		/// Moves to get there.
		steps:    Option<usize>,
	},
	/// Lifts the pen where it is.
	#[op("pen up")]
	PenUp,
	/// Hovers the pen over a viewport point without touching, upright
	/// unless tilted `tx` `ty` degrees (DOM tiltX/tiltY: its top toward +x,
	/// +y).
	#[op("pen hover {x} {y} [tilt {tx} {ty}]")]
	PenHover {
		/// Viewport x.
		x:  f32,
		/// Viewport y.
		y:  f32,
		/// tiltX, degrees `-90..=90`.
		tx: Option<f32>,
		/// tiltY, degrees `-90..=90`.
		ty: Option<f32>,
	},
	/// Squeezes the Apple Pencil (Pro), the user preferring the tool palette.
	#[op("pencil squeeze")]
	PencilSqueeze,
	/// Double-taps the Apple Pencil, the user preferring to switch to the
	/// eraser.
	#[op("pencil double-tap")]
	PencilDoubleTap,
}

/// A [`Look`] by its word.
#[derive(Clone, Copy, Grammar)]
pub enum LookName {
	/// [`Look::Clean`].
	#[op("clean")]
	Clean,
	/// [`Look::Mono`].
	#[op("mono")]
	Mono,
	/// [`Look::Sketch`].
	#[op("sketch")]
	Sketch,
}

impl LookName {
	/// The look it names.
	const fn look(self) -> Look {
		match self {
			Self::Clean => Look::Clean,
			Self::Mono => Look::Mono,
			Self::Sketch => Look::Sketch,
		}
	}
}

/// A [`Command`] by its id ([`Command::id`]).
#[derive(Clone, Copy)]
pub struct CommandId(Command);

impl std::str::FromStr for CommandId {
	type Err = String;

	fn from_str(id: &str) -> Result<Self, String> {
		Command::from_id(id)
			.map(Self)
			.ok_or_else(|| format!("unknown command {id}"))
	}
}

impl fmt::Display for CommandId {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(self.0.id())
	}
}

impl Arg for CommandId {}

impl WorldCommand for World {
	type App = App;

	fn run(&self, app: &mut App) -> Result<Settle<App>, CommandError> {
		match *self {
			Self::SeedDemo => app.load(demo(Look::Clean)),
			Self::SeedEmpty => app.load(Snapshot::default()),
			Self::SeedImage => app.load(picture_board()),
			Self::Look(look) => {
				CanvasView::run(app, KEY, Command::Look(look.look()));
			},
			Self::Run(CommandId(command)) => {
				if !CanvasView::run(app, KEY, command) {
					return Err(CommandError::Failed(format!("{} did not apply", command.id())));
				}
			},
			Self::SelectAll | Self::SelectNone | Self::Select(_) => {
				let ids = {
					let view = app
						.view
						.as_ref()
						.ok_or_else(|| CommandError::Failed("no canvas".into()))?;
					let editor = view.editor();
					let doc = editor.doc();
					let top = doc.children(None).to_vec();
					match *self {
						Self::Select(n) => top.get(n).copied().into_iter().collect(),
						Self::SelectNone => Vec::new(),
						_ => top,
					}
				};
				CanvasView::edit(app, KEY, |e, _| e.select(&ids));
			},
			Self::ObjectMenu(x, y) => {
				let facts = app.view.as_ref().map_or_default(|v| v.editor().menu());
				CanvasView::open_menu(app, KEY, x, y, &facts);
			},
			Self::PenDown { x, y, pressure } => {
				let pressure = pressure.unwrap_or(PEN_PRESSURE);
				app.pen = Some(ScenarioPen { at: [x, y], pressure, down: true });
				app.input(InputEvent::PointerDown {
					x,
					y,
					button: PointerButton::Primary,
					clicks: 1,
					pointer: App::pen_pointer(pressure, [0.0; 2]),
					mods: Modifiers::default(),
				});
				return Ok(Settle::After(16.0));
			},
			Self::PenMove { x, y, pressure, steps } => {
				let from = app.pen_down("pen move")?;
				let to = pressure.unwrap_or(from.pressure);
				let steps = steps.unwrap_or(1).max(1);
				for i in 1..=steps {
					let t = i as f32 / steps as f32;
					let lerp = |a: f32, b: f32| a + (b - a) * t;
					app.input(InputEvent::PointerMove {
						x:       lerp(from.at[0], x),
						y:       lerp(from.at[1], y),
						pointer: App::pen_pointer(lerp(from.pressure, to), [0.0; 2]),
						mods:    Modifiers::default(),
					});
				}
				app.pen = Some(ScenarioPen { at: [x, y], pressure: to, down: true });
				return Ok(Settle::After(16.0));
			},
			Self::PenUp => {
				let pen = app.pen_down("pen up")?;
				app.pen = Some(ScenarioPen { down: false, ..pen });
				app.input(InputEvent::PointerUp {
					x:       pen.at[0],
					y:       pen.at[1],
					button:  PointerButton::Primary,
					pointer: App::pen_pointer(0.0, [0.0; 2]),
					mods:    Modifiers::default(),
				});
				return Ok(Settle::After(16.0));
			},
			Self::PenHover { x, y, tx, ty } => {
				if app.pen.is_some_and(|p| p.down) {
					return Err(CommandError::Failed("pen hover: the pen is down".into()));
				}
				app.pen = Some(ScenarioPen { at: [x, y], pressure: 0.0, down: false });
				app.input(InputEvent::PointerMove {
					x,
					y,
					pointer: App::pen_pointer(0.0, [tx.unwrap_or(0.0), ty.unwrap_or(0.0)]),
					mods: Modifiers::default(),
				});
				return Ok(Settle::After(16.0));
			},
			Self::PencilSqueeze | Self::PencilDoubleTap => {
				let (gesture, preferred) = match *self {
					Self::PencilSqueeze => (PencilGesture::Squeeze, PencilAction::ShowContextualPalette),
					_ => (PencilGesture::DoubleTap, PencilAction::SwitchEraser),
				};
				let hover = app.pen.map(|p| p.at);
				app.input(InputEvent::Pencil {
					pencil: Pencil { gesture, preferred, hover },
					phase:  ScrollPhase::Ended,
				});
			},
		}
		Ok(Settle::After(120.0))
	}
}
