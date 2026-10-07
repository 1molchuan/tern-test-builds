//! A standalone canvas: one [`CanvasView`] filling the window, with its
//! chrome and its own keys, on the standard app runtime.
//!
//! ```text
//! cango run -p stencil-canvas --example canvas_app                  # a window
//! cango run -p stencil-canvas --example canvas_app -- shot demo --theme both
//! ```
//!
//! Scenarios live in `crates/canvas/goldens/canvas_app/`. World commands:
//! `seed demo|empty` (load a document), `look clean|mono|sketch`,
//! `run COMMAND_ID` (any [`Command::id`]), `select all|none|N` (the Nth
//! shape in paint order), `object-menu X Y` (the object menu as the house
//! popover at a viewport point).

#[path = "common/mod.rs"]
mod common;

use std::{collections::HashMap, fmt};

use glam::DVec2;
use serde_json::{Value, json};
use stencil_canvas::{
	editor::{CLIP_TYPE, Command, Editor, MenuFacts, Paste},
	export, freeform,
	model::{
		Align, Color, Form, Ids, Kind, Look, Meta, Paper, Pen, Route, Snapshot, Swatch, Text,
		TextStyle, VAlign,
	},
	view::{self, CanvasEvent, CanvasHost, CanvasView, Export, Options},
};
use stencil_kit::Theme;
use stencil_ui::{HasUi, Ui};
use stencil_window::{
	Clipboard, ClipboardData, CommandError, DialogId, DialogResult, Doc, FileFilter, Mode,
	OpenDialog, SaveDialog, Settle, System, SystemEvent, WindowOptions,
	scenario::{Args, World as WorldCommand},
};

/// The one canvas's key.
const KEY: u64 = 1;

/// What a pending dialog is for.
enum Pending {
	/// Save an export.
	Export(Export),
	/// Insert the picked image at a page point.
	Image(DVec2),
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
	/// Ids for pasted Freeform shapes.
	ids:     Ids,
	/// Edits made (what a host would persist).
	edits:   usize,
	/// The last object menu's facts (for `state`).
	menu:    Option<MenuFacts>,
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
			CanvasEvent::Paste { at } => {
				// The headless and window clipboards are read in `Doc::paste`;
				// the object menu's paste goes through the same path.
				tracing::debug!(?at, "object menu paste: use ⌘V");
			},
			CanvasEvent::PickImage { at } => {
				let id = self.system.open_dialog(OpenDialog {
					title: Some("Insert image".to_owned()),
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
			CanvasEvent::Focus(_) => {},
		}
	}
}

impl Doc for App {
	fn appearance(&mut self, dark: bool) {
		let theme = if dark { Theme::Dark } else { Theme::Light };
		theme.apply(&mut self.ui);
		CanvasView::refresh(self, KEY);
	}

	fn fit(&mut self) {
		if let Some(view) = &self.view {
			view.fit(&mut self.ui);
		}
	}

	fn paste(&mut self, clipboard: &dyn Clipboard) -> bool {
		if !self.view.as_ref().is_some_and(|v| v.holds_focus(&self.ui)) {
			return false;
		}
		if let Some((_, bytes)) = clipboard.flavors(&[CLIP_TYPE]).into_iter().next() {
			return CanvasView::paste(self, KEY, Paste::Clip(bytes), None);
		}
		let types = clipboard.types();
		let wanted: Vec<&str> = types
			.iter()
			.map(String::as_str)
			.filter(|t| freeform::wanted(t))
			.collect();
		if !wanted.is_empty()
			&& let Some(import) = freeform::import(clipboard.flavors(&wanted), &mut self.ids)
		{
			return CanvasView::paste(self, KEY, Paste::Shapes(import), None);
		}
		let data = clipboard.data();
		if let Some(image) = data.image {
			let mut png = Vec::new();
			if stencil_image::encode_png(image.width, image.height, &image.pixels, &mut png).is_ok() {
				return CanvasView::paste_image(self, KEY, png, None);
			}
		}
		for path in &data.files {
			if let Ok(bytes) = std::fs::read(path)
				&& CanvasView::paste_image(self, KEY, bytes, None)
			{
				return true;
			}
		}
		data
			.text
			.is_some_and(|text| CanvasView::paste(self, KEY, Paste::Text(text), None))
	}

	fn system(&mut self) -> Option<&mut System> {
		Some(&mut self.system)
	}

	fn system_event(&mut self, event: &SystemEvent) {
		let SystemEvent::Dialog { id, result } = event else {
			return;
		};
		match (self.pending.remove(id), result) {
			(Some(Pending::Image(at)), DialogResult::Open { files, blobs }) => {
				let bytes = blobs
					.first()
					.map(|b| b.bytes.to_vec())
					.or_else(|| files.first().and_then(|f| std::fs::read(f).ok()));
				if let Some(bytes) = bytes {
					CanvasView::paste_image(self, KEY, bytes, Some(at));
				}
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
	/// Writes `kind` of the selection (else the document) to `path`.
	fn export(&mut self, kind: Export, path: &std::path::Path) -> Result<(), String> {
		let dark = Theme::current(&self.ui) == Theme::Dark;
		let Self { ui, view, .. } = self;
		let view = view.as_ref().ok_or("no canvas")?;
		let editor = view.editor();
		let selection = editor.selection();
		let ids = (!selection.is_empty()).then_some(selection);
		let options = export::Options::default();
		let fonts = &mut ui.fonts;
		let bytes = match kind {
			Export::Png => export::png(editor.doc(), ids, dark, &options, fonts, export::SCALE)
				.map_err(|e| e.to_string())?,
			Export::Svg => export::svg(editor.doc(), ids, dark, &options, fonts)
				.map_err(|e| e.to_string())?
				.into_bytes(),
			Export::Canvas => export::file(editor.doc()),
		};
		std::fs::write(path, bytes).map_err(|e| e.to_string())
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
		..Default::default()
	}
}

/// Boots the app with an empty canvas.
#[stencil_window::app(
	name = "canvas_app",
	world = World,
	window = options,
	goldens = "goldens/canvas_app",
	appearances = [false, true],
	state = App::state
)]
pub fn boot(_args: &[String], mode: Mode) -> Result<App, String> {
	let mut ui = Ui::new();
	stencil_kit::install(&mut ui);
	ui.add_sheet("canvas.css", view::SHEET);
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
		ids: Ids::new(seed ^ 0x9e37_79b9),
		edits: 0,
		menu: None,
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

/// The app's scenario commands.
pub enum World {
	/// Load the demo board (`true`) or an empty one.
	Seed(bool),
	/// Set the look.
	Look(Look),
	/// Run a command by id.
	Run(Command),
	/// Select every shape (`None`), nothing (`Some(usize::MAX)`) or the Nth.
	Select(Option<usize>),
	/// Open the object menu popover at a viewport point.
	ObjectMenu(f32, f32),
}

impl WorldCommand for World {
	type App = App;

	fn parse(a: &Args<'_>) -> Option<Result<Self, String>> {
		Some(match a.head {
			"seed" => a.text().and_then(|s| match s.as_str() {
				"demo" => Ok(Self::Seed(true)),
				"empty" => Ok(Self::Seed(false)),
				other => Err(format!("seed: unknown document {other}")),
			}),
			"look" => a.text().and_then(|s| match s.as_str() {
				"clean" => Ok(Self::Look(Look::Clean)),
				"mono" => Ok(Self::Look(Look::Mono)),
				"sketch" => Ok(Self::Look(Look::Sketch)),
				other => Err(format!("look: unknown look {other}")),
			}),
			"run" => a.text().and_then(|s| {
				Command::ALL
					.iter()
					.find(|c| c.id() == s)
					.map(|&c| Self::Run(c))
					.ok_or_else(|| format!("run: unknown command {s}"))
			}),
			"select" => a.text().and_then(|s| match s.as_str() {
				"all" => Ok(Self::Select(None)),
				"none" => Ok(Self::Select(Some(usize::MAX))),
				n => n
					.parse()
					.map(|n| Self::Select(Some(n)))
					.map_err(|_| format!("select: expected all, none or N, got {n}")),
			}),
			"object-menu" => a
				.arity(2)
				.and_then(|()| Ok(Self::ObjectMenu(a.num32(0, "x")?, a.num32(1, "y")?))),
			_ => return None,
		})
	}

	fn run(&self, app: &mut App) -> Result<Settle<App>, CommandError> {
		match *self {
			Self::Seed(demo_board) => {
				let snapshot = if demo_board {
					demo(Look::Clean)
				} else {
					Snapshot::default()
				};
				app.load(snapshot);
			},
			Self::Look(look) => {
				CanvasView::run(app, KEY, Command::Look(look));
			},
			Self::Run(command) => {
				if !CanvasView::run(app, KEY, command) {
					return Err(CommandError::Failed(format!("{} did not apply", command.id())));
				}
			},
			Self::Select(which) => {
				let ids = {
					let view = app
						.view
						.as_ref()
						.ok_or_else(|| CommandError::Failed("no canvas".into()))?;
					let editor = view.editor();
					let doc = editor.doc();
					let top = doc.children(None).to_vec();
					match which {
						None => top,
						Some(n) => top.get(n).copied().into_iter().collect(),
					}
				};
				CanvasView::edit(app, KEY, |e, _| e.select(&ids));
			},
			Self::ObjectMenu(x, y) => {
				let facts = app
					.view
					.as_ref()
					.map_or_else(MenuFacts::default, |v| v.editor().menu());
				CanvasView::open_menu(app, KEY, x, y, &facts);
			},
		}
		Ok(Settle::After(120.0))
	}
}

impl fmt::Display for World {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Seed(demo) => write!(f, "seed {}", if *demo { "demo" } else { "empty" }),
			Self::Look(look) => write!(f, "look {look:?}"),
			Self::Run(command) => write!(f, "run {}", command.id()),
			Self::Select(None) => f.write_str("select all"),
			Self::Select(Some(n)) => write!(f, "select {n}"),
			Self::ObjectMenu(x, y) => write!(f, "object-menu {x} {y}"),
		}
	}
}
