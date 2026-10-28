//! The canvas chrome in the house style (floating glass bars): the tool
//! bar (bottom center), the zoom and history pill with the "…" menu
//! (bottom left), the style panel (top right, for the selection or the
//! tool). Built once; [`sync`] only flips classes, attributes and the zoom
//! readout when what they show changed. The Pencil palette is
//! [`super::palette`]'s.
//!
//! The view's width picks the layout ([`fit`]): below [`NARROW`] px the
//! pill moves to the top left, Line, the laser pointer and Insert image
//! leave the tool bar (for the shapes flyout and the "…" menu) and the
//! style panel becomes a popover over the tool bar that its Style button
//! toggles and input outside closes (`.cv-narrow`); below [`TINY`] px the
//! Hand tool, the highlighter, the tool lock and the zoom steps leave too,
//! for the "…" menu (`.cv-tiny`). The "…" button is marked while the active
//! tool is one that went into it ([`in_more`]). The menu buttons toggle
//! their menus.

use stencil_icons::{Icon, IconHandle};
use stencil_kit::{Menu, MenuHandle, MenuItem};
use stencil_ui::{Component, NodeId, Ui, ui};

use super::{CanvasEvent, CanvasHost, CanvasView, Export, Inner, inner_of, textedit::light_dark};
use crate::{
	editor::{Command, Editor, EraseMode, Has, Inspect, StyleEdit, Tool, WIDTHS},
	ink::Brush,
	model::{Align, Color, Dash, Form, Head, Look, Paper, Route, Swatch, TextStyle},
};

/// Opacity presets.
const OPACITIES: [f32; 4] = [0.25, 0.5, 0.75, 1.0];
/// Font size presets.
const SIZES: [f32; 5] = [14.0, 18.0, 24.0, 32.0, 48.0];
/// Pen and highlighter diameters (the old pen palette's).
pub(super) const INKS: [f32; 6] = [2.0, 4.0, 8.0, 12.0, 18.0, 24.0];
/// The pen's brushes with their illustrations and names.
pub(super) const BRUSHES: [(Brush, Icon, &str); 3] = [
	(Brush::Pen, Icon::BrushPen, "Pen"),
	(Brush::Monoline, Icon::BrushMonoline, "Monoline"),
	(Brush::Fountain, Icon::BrushFountain, "Fountain pen"),
];
/// Eraser diameters, view px.
pub(super) const ERASERS: [f32; 4] = [12.0, 24.0, 40.0, 64.0];
/// Eraser modes with their button text and accessible name.
const ERASE_MODES: [(EraseMode, &str, &str); 2] = [
	(EraseMode::Object, "Object", "Object eraser · erases whole shapes"),
	(EraseMode::Partial, "Partial", "Partial eraser · erases only the ink under it"),
];
/// Arrowheads in menu order with their names.
const HEADS: [(Head, &str); 6] = [
	(Head::None, "None"),
	(Head::Open, "Open"),
	(Head::Filled, "Filled"),
	(Head::Bar, "Bar"),
	(Head::Dot, "Dot"),
	(Head::Diamond, "Diamond"),
];
/// The tool bar's plain tools before the shapes button.
const DRAWING: [(Tool, Icon, &str); 7] = [
	(Tool::Select, Icon::Cursor, "Select"),
	(Tool::Lasso, Icon::Lasso, "Lasso"),
	(Tool::Hand, Icon::Hand, "Hand"),
	(Tool::Draw, Icon::Pen, "Draw"),
	(Tool::Highlight, Icon::Highlighter, "Highlighter"),
	(Tool::Eraser, Icon::Eraser, "Eraser"),
	(Tool::Laser, Icon::Laser, "Laser pointer"),
];
/// The shapes flyout, in groups split by separators: the basic forms, the
/// diagram forms, the open ones, then the tools that place points.
const SHAPES: [&[(Tool, Icon, &str)]; 4] = [
	&[
		(Tool::Geo(Form::Rect), Icon::Rect, "Rectangle"),
		(Tool::Geo(Form::Ellipse), Icon::Ellipse, "Ellipse"),
		(Tool::Geo(Form::Diamond), Icon::Diamond, "Diamond"),
		(Tool::Geo(Form::Triangle), Icon::Triangle, "Triangle"),
	],
	&[
		(Tool::Geo(Form::Hexagon), Icon::Hexagon, "Hexagon"),
		(Tool::Geo(Form::Parallelogram), Icon::Parallelogram, "Parallelogram"),
		(Tool::Geo(Form::Star), Icon::Star, "Star"),
		(Tool::Geo(Form::Cylinder), Icon::Cylinder, "Cylinder"),
		(Tool::Geo(Form::Pill), Icon::Pill, "Pill"),
	],
	&[
		(Tool::Geo(Form::Bracket), Icon::Bracket, "Bracket"),
		(Tool::Geo(Form::Brace), Icon::Brace, "Brace"),
	],
	&[(Tool::Polygon, Icon::Polygon, "Polygon"), (Tool::Curve, Icon::Curve, "Curve")],
];
/// Room between the shapes flyout and the tool bar, CSS px.
const FLYOUT_GAP: f32 = 8.0;
/// The tool bar's tools after the shapes button.
const CONNECT: [(Tool, Icon, &str); 3] = [
	(Tool::Arrow, Icon::ArrowDiag, "Arrow"),
	(Tool::Line, Icon::Line, "Line"),
	(Tool::Text, Icon::Type, "Text"),
];
/// Views narrower than this (CSS px) take the narrow layout: the
/// centered tool bar would run into the pill beside it.
pub(super) const NARROW: f32 = 1080.0;
/// Views narrower than this (CSS px) take the tiny layout.
pub(super) const TINY: f32 = 480.0;

/// How the chrome lays out for the view's width.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Layout {
	/// The pill bottom left, the style panel top right.
	#[default]
	Wide,
	/// The pill top left, a shorter tool bar, the style panel a popover.
	Narrow,
	/// [`Layout::Narrow`] with the fewest tools.
	Tiny,
}

impl Layout {
	/// The layout for a view `width` CSS px wide.
	pub(super) fn of(width: f32) -> Self {
		if width < TINY {
			Self::Tiny
		} else if width < NARROW {
			Self::Narrow
		} else {
			Self::Wide
		}
	}

	/// Whether the style panel is a popover.
	const fn narrow(self) -> bool {
		!matches!(self, Self::Wide)
	}
}

/// What the style panel's swatches set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Target {
	/// Stroke, ink and text color.
	#[default]
	Stroke,
	/// Fill.
	Fill,
}

/// The chrome's own state.
#[derive(Debug, Default)]
pub(super) struct Local {
	/// What the chrome shows now; `None` forces a refresh.
	pub shown:  Option<Shown>,
	/// What the swatches set.
	target:     Target,
	/// The shape tool the shapes button shows (the last one used).
	shape:      Option<Tool>,
	/// The layout.
	pub layout: Layout,
	/// The view's width the layout was picked for (layout px).
	width:      f32,
	/// The style popover is open (narrow layouts).
	styling:    bool,
	/// The last menu a chrome button opened, with that button: its next
	/// click closes the menu instead of opening another.
	menu:       Option<(NodeId, MenuHandle)>,
}

/// The facts the chrome shows.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Shown {
	/// The tool.
	tool:     Tool,
	/// Tool lock.
	locked:   bool,
	/// Undo is possible.
	undo:     bool,
	/// Redo is possible.
	redo:     bool,
	/// Zoom, percent.
	zoom:     i64,
	/// The tool or the selection has a style to show.
	panel:    bool,
	/// The layout.
	layout:   Layout,
	/// The style popover is open (narrow layouts).
	styling:  bool,
	/// The selection's (or tool's) style.
	inspect:  Inspect,
	/// The current text style (bold, italic, underline).
	text:     TextStyle,
	/// The eraser diameter.
	eraser:   f32,
	/// What the eraser removes.
	erase:    EraseMode,
	/// What the swatches set.
	target:   Target,
	/// The eraser panel shows.
	erasing:  bool,
	/// Something is selected.
	selected: bool,
}

/// The chrome's nodes.
pub(super) struct Chrome {
	/// Tool buttons.
	pub(super) tools:  Vec<(Tool, NodeId)>,
	/// The shapes button and its icon.
	shapes:            (NodeId, IconHandle),
	/// The tool lock button and its icon.
	lock:              (NodeId, IconHandle),
	/// Undo.
	pub(super) undo:   NodeId,
	/// Redo.
	redo:              NodeId,
	/// The zoom readout (resets to 100%).
	zoom:              NodeId,
	/// The "…" button.
	pub(super) more:   NodeId,
	/// The Style button (narrow layouts).
	pub(super) styler: NodeId,
	/// The style panel.
	pub(super) style:  StylePanel,
}

/// The style panel's nodes.
pub(super) struct StylePanel {
	/// `.cv-style`.
	pub(super) root: NodeId,
	/// The stroke/fill switch.
	targets:         NodeId,
	/// Its stroke tab.
	stroke:          NodeId,
	/// Its fill tab.
	fill:            NodeId,
	/// The swatch section.
	colors:          NodeId,
	/// "No fill".
	nofill:          NodeId,
	/// The 16 swatches.
	swatches:        Vec<NodeId>,
	/// Width row and buttons.
	width:           (NodeId, Vec<NodeId>),
	/// Dash row and buttons (solid, dashed, dotted).
	dash:            (NodeId, Vec<NodeId>),
	/// Opacity row and buttons.
	opacity:         (NodeId, Vec<NodeId>),
	/// Font size row and buttons.
	size:            (NodeId, Vec<NodeId>),
	/// Text format row: align start/center/end, bold, italic, underline.
	format:          (NodeId, Vec<NodeId>),
	/// Heads row: start, end.
	heads:           (NodeId, Vec<NodeId>),
	/// Route row: straight, curve, elbow.
	route:           (NodeId, Vec<NodeId>),
	/// The pen's brush row: pen, monoline, fountain pen.
	brush:           (NodeId, Vec<NodeId>),
	/// Ink size row and buttons.
	ink:             (NodeId, Vec<NodeId>),
	/// Eraser size row and buttons.
	eraser:          (NodeId, Vec<NodeId>),
	/// Eraser mode row: object, partial.
	erase:           (NodeId, Vec<NodeId>),
}

/// `label` with `command`'s shortcut, as a tooltip (`"Draw  D"`).
pub(super) fn title(label: &str, command: Command) -> String {
	match command.hint() {
		Some(keys) => format!("{label}  {keys}"),
		None => label.to_owned(),
	}
}

/// A bare icon button running `action`; presses keep focus on the canvas.
fn icon_button<A: CanvasHost>(
	ui: &mut Ui<A>,
	parent: NodeId,
	icon: Icon,
	label: &str,
	title: &str,
	action: impl Fn(&mut A) + 'static,
) -> NodeId {
	icon_button_with(ui, parent, icon, label, title, action).0
}

/// [`icon_button`] and its icon, to swap later.
fn icon_button_with<A: CanvasHost>(
	ui: &mut Ui<A>,
	parent: NodeId,
	icon: Icon,
	label: &str,
	title: &str,
	action: impl Fn(&mut A) + 'static,
) -> (NodeId, IconHandle) {
	let r = ui!(ui, parent =>
		<button class="cv-btn" aria-label={label.to_owned()} title={title.to_owned()}
			on:pointerdown={|_app: &mut A, ev| ev.keep_focus()}
			on:click={move |app: &mut A, _| action(app)}/>
	);
	let handle = Component::mount(icon, ui, r.root);
	(r.root, handle)
}

/// A text button running `action`.
fn text_button<A: CanvasHost>(
	ui: &mut Ui<A>,
	parent: NodeId,
	text: &str,
	label: &str,
	action: impl Fn(&mut A) + 'static,
) -> NodeId {
	let r = ui!(ui, parent =>
		<button class="cv-opt" aria-label={label.to_owned()} title={label.to_owned()}
			on:pointerdown={|_app: &mut A, ev| ev.keep_focus()}
			on:click={move |app: &mut A, _| action(app)}>{text}</button>
	);
	r.root
}

/// A button that sets a style.
fn style_button<A: CanvasHost>(
	ui: &mut Ui<A>,
	parent: NodeId,
	key: u64,
	label: &str,
	edit: StyleEdit,
) -> NodeId {
	let r = ui!(ui, parent =>
		<button class="cv-opt" aria-label={label.to_owned()} title={label.to_owned()}
			on:pointerdown={|_app: &mut A, ev| ev.keep_focus()}
			on:click={move |app: &mut A, _| CanvasView::set_style(app, key, edit)}/>
	);
	r.root
}

/// Runs `command` on canvas `key`.
fn run<A: CanvasHost>(key: u64, command: Command) -> impl Fn(&mut A) + 'static {
	move |app: &mut A| {
		CanvasView::run(app, key, command);
	}
}

/// A labelled row of the style panel.
fn row<A: CanvasHost>(ui: &mut Ui<A>, parent: NodeId, label: &str) -> (NodeId, NodeId) {
	let r = ui!(ui, parent =>
		<div class="cv-row" role="group" aria-label={label.to_owned()}>
			<span class="cv-lbl">{label}</span>
			<div ref=opts class="cv-opts"/>
		</div>
	);
	(r.root, r.opts)
}

/// Mounts the chrome into `root`.
pub(super) fn mount<A: CanvasHost>(ui: &mut Ui<A>, root: NodeId, key: u64) -> Chrome {
	let r = ui!(ui, root =>
		<div class="cv-chrome">
			<div ref=tools class="cv-bar cv-tools" role="toolbar" aria-label="Tools"
				data-tip-clear="bar"/>
			<div ref=nav class="cv-bar cv-nav" role="toolbar" aria-label="View"
				data-tip-clear="bar"/>
			<div ref=style class="cv-style" role="region" aria-label="Style" hidden/>
		</div>
	);
	let mut tool_buttons = Vec::new();
	for (tool, icon, label) in DRAWING {
		let b = icon_button(ui, r.tools, icon, label, &title(label, Command::Tool(tool)), {
			run(key, Command::Tool(tool))
		});
		if in_more(tool, Layout::Narrow) {
			ui.add_class(b, "cv-drop-narrow");
		} else if in_more(tool, Layout::Tiny) {
			ui.add_class(b, "cv-drop-tiny");
		}
		tool_buttons.push((tool, b));
	}
	let (shapes, shapes_icon) =
		icon_button_with(ui, r.tools, SHAPES[0][0].1, "Shapes", "Shapes", move |app: &mut A| {
			shapes_menu(app, key);
		});
	ui.set_attr(shapes, "aria-haspopup", "menu");
	ui.add_class(shapes, "cv-flyout");
	for (tool, icon, label) in CONNECT {
		let b = icon_button(ui, r.tools, icon, label, &title(label, Command::Tool(tool)), {
			run(key, Command::Tool(tool))
		});
		if tool == Tool::Line {
			ui.add_class(b, "cv-drop-narrow");
		}
		tool_buttons.push((tool, b));
	}
	let image = icon_button(
		ui,
		r.tools,
		Icon::Image,
		"Insert image",
		&title("Insert image", Command::InsertImage),
		run(key, Command::InsertImage),
	);
	ui.add_class(image, "cv-drop-narrow");
	ui!(ui, r.tools => <span class="cv-sep" aria-hidden="true"/>);
	let styler = icon_button(ui, r.tools, Icon::Palette, "Style", "Style", move |app: &mut A| {
		toggle_style(app, key);
	});
	ui.add_class(styler, "cv-styler");
	ui.set_attr(styler, "aria-haspopup", "dialog");
	ui.set_attr(styler, "aria-expanded", "false");
	let (lock, lock_icon) = icon_button_with(
		ui,
		r.tools,
		Icon::Unlock,
		"Keep tool",
		&title("Keep the tool after drawing", Command::ToggleToolLock),
		run(key, Command::ToggleToolLock),
	);
	ui.add_class(lock, "cv-drop-tiny");

	let undo = icon_button(ui, r.nav, Icon::Undo, "Undo", &title("Undo", Command::Undo), {
		run(key, Command::Undo)
	});
	let redo = icon_button(ui, r.nav, Icon::Redo, "Redo", &title("Redo", Command::Redo), {
		run(key, Command::Redo)
	});
	ui!(ui, r.nav => <span class="cv-sep" aria-hidden="true"/>);
	let out =
		icon_button(ui, r.nav, Icon::Minus, "Zoom out", &title("Zoom out", Command::ZoomOut), {
			run(key, Command::ZoomOut)
		});
	let zoom = text_button(ui, r.nav, "100%", "Zoom to 100%", run(key, Command::ZoomReset));
	ui.add_class(zoom, "cv-zoom");
	ui.set_attr(zoom, "title", title("Zoom to 100%", Command::ZoomReset));
	let zin = icon_button(ui, r.nav, Icon::Plus, "Zoom in", &title("Zoom in", Command::ZoomIn), {
		run(key, Command::ZoomIn)
	});
	let fit = icon_button(
		ui,
		r.nav,
		Icon::Fit,
		"Zoom to fit",
		&title("Zoom to fit", Command::ZoomToFit),
		{ run(key, Command::ZoomToFit) },
	);
	for node in [out, zin, fit] {
		ui.add_class(node, "cv-drop-tiny");
	}
	ui!(ui, r.nav => <span class="cv-sep" aria-hidden="true"/>);
	let more = icon_button(ui, r.nav, Icon::More, "More", "More", move |app: &mut A| {
		more_menu(app, key);
	});
	ui.set_attr(more, "aria-haspopup", "menu");

	let style = style_panel(ui, r.style, key);
	Chrome {
		tools: tool_buttons,
		shapes: (shapes, shapes_icon),
		lock: (lock, lock_icon),
		undo,
		redo,
		zoom,
		more,
		styler,
		style,
	}
}

/// Builds the style panel's sections into `root`.
fn style_panel<A: CanvasHost>(ui: &mut Ui<A>, root: NodeId, key: u64) -> StylePanel {
	let r = ui!(ui, root =>
		<div ref=targets class="cv-seg" role="tablist" aria-label="Color of">
			<button ref=stroke class="cv-tab" role="tab"
				on:pointerdown={|_app: &mut A, ev| ev.keep_focus()}
				on:click={move |app: &mut A, _| set_target(app, key, Target::Stroke)}>"Stroke"</button>
			<button ref=fill class="cv-tab" role="tab"
				on:pointerdown={|_app: &mut A, ev| ev.keep_focus()}
				on:click={move |app: &mut A, _| set_target(app, key, Target::Fill)}>"Fill"</button>
		</div>
	);
	let c = ui!(ui, root =>
		<div class="cv-colors" role="group" aria-label="Color">
			<button ref=nofill class="cv-sw cv-none" aria-label="No fill" title="No fill"
				on:pointerdown={|_app: &mut A, ev| ev.keep_focus()}
				on:click={move |app: &mut A, _| CanvasView::set_style(app, key, StyleEdit::Fill(None))}>
				<i:slash/>
			</button>
		</div>
	);
	let swatches = Swatch::ALL
		.iter()
		.map(|&s| {
			swatch_button(ui, c.root, s.name(), Color::Swatch(s), move |app: &mut A| {
				pick_color(app, key, Color::Swatch(s));
			})
		})
		.collect();
	let width = {
		let (row, opts) = row(ui, root, "Width");
		let buttons = WIDTHS
			.iter()
			.map(|&w| {
				let b = style_button(ui, opts, key, &format!("Width {w}"), StyleEdit::Width(w));
				ui!(ui, b => <span class="cv-line" style={format!("height:{}px", w.min(6.0))}/>);
				b
			})
			.collect();
		(row, buttons)
	};
	let dash = {
		let (row, opts) = row(ui, root, "Dash");
		let buttons = [(Dash::Solid, "Solid"), (Dash::Dashed, "Dashed"), (Dash::Dotted, "Dotted")]
			.iter()
			.map(|&(d, name)| {
				let b = style_button(ui, opts, key, name, StyleEdit::Dash(d));
				let line = ui!(ui, b => <span class="cv-dash"/>).root;
				match d {
					Dash::Solid => {},
					Dash::Dashed => ui.add_class(line, "dashed"),
					Dash::Dotted => ui.add_class(line, "dotted"),
				}
				b
			})
			.collect();
		(row, buttons)
	};
	let opacity = {
		let (row, opts) = row(ui, root, "Opacity");
		let buttons = OPACITIES
			.iter()
			.map(|&o| {
				let pct = format!("{}", (o * 100.0).round());
				let b = style_button(ui, opts, key, &format!("Opacity {pct}%"), StyleEdit::Opacity(o));
				ui.set_text(b, &pct);
				b
			})
			.collect();
		(row, buttons)
	};
	let size = {
		let (row, opts) = row(ui, root, "Size");
		let buttons = SIZES
			.iter()
			.map(|&s| {
				let b = style_button(ui, opts, key, &format!("Font size {s}"), StyleEdit::FontSize(s));
				ui.set_text(b, &format!("{s}"));
				b
			})
			.collect();
		(row, buttons)
	};
	let format = {
		let (row, opts) = row(ui, root, "Text");
		let mut buttons: Vec<NodeId> = [
			(Align::Start, Icon::AlignLeft, "Align left"),
			(Align::Center, Icon::AlignCenter, "Align center"),
			(Align::End, Icon::AlignRight, "Align right"),
		]
		.into_iter()
		.map(|(a, icon, label)| {
			let b = icon_button(ui, opts, icon, label, label, move |app: &mut A| {
				CanvasView::set_style(app, key, StyleEdit::Align(a));
			});
			ui.add_class(b, "cv-opt");
			b
		})
		.collect();
		for (icon, label, which) in [
			(Icon::Bold, "Bold", 0_u8),
			(Icon::Italic, "Italic", 1),
			(Icon::Underline, "Underline", 2),
		] {
			let b = icon_button(ui, opts, icon, label, label, move |app: &mut A| {
				toggle_text(app, key, which);
			});
			ui.add_class(b, "cv-opt");
			buttons.push(b);
		}
		(row, buttons)
	};
	let heads = {
		let (row, opts) = row(ui, root, "Heads");
		let buttons = [false, true]
			.into_iter()
			.map(|end| {
				let label = if end { "End head" } else { "Start head" };
				let b = text_button(ui, opts, "", label, move |app: &mut A| heads_menu(app, key, end));
				ui.set_attr(b, "aria-haspopup", "menu");
				ui.add_class(b, "cv-head");
				b
			})
			.collect();
		(row, buttons)
	};
	let route = {
		let (row, opts) = row(ui, root, "Route");
		let buttons = [
			(Route::Straight, Icon::Line, "Straight"),
			(Route::Curve, Icon::Curve, "Curved"),
			(Route::Elbow, Icon::Elbow, "Elbow"),
		]
		.into_iter()
		.map(|(route, icon, label)| {
			let b = icon_button(ui, opts, icon, label, label, move |app: &mut A| {
				CanvasView::set_style(app, key, StyleEdit::Route(route));
			});
			ui.add_class(b, "cv-opt");
			b
		})
		.collect();
		(row, buttons)
	};
	let brush = {
		let (row, opts) = row(ui, root, "Pen");
		let buttons = BRUSHES
			.iter()
			.map(|&(brush, icon, label)| {
				let b = icon_button(ui, opts, icon, label, label, move |app: &mut A| {
					CanvasView::set_style(app, key, StyleEdit::Brush(brush));
				});
				ui.add_class(b, "cv-opt");
				b
			})
			.collect();
		(row, buttons)
	};
	let ink = dots(ui, root, key, "Size", &INKS, StyleEdit::InkSize);
	let eraser = dots(ui, root, key, "Eraser", &ERASERS, StyleEdit::Eraser);
	let erase = {
		let (row, opts) = row(ui, root, "Erases");
		let buttons = ERASE_MODES
			.iter()
			.map(|&(mode, text, label)| {
				let b = style_button(ui, opts, key, label, StyleEdit::EraseMode(mode));
				ui.set_text(b, text);
				ui.add_class(b, "cv-word");
				b
			})
			.collect();
		(row, buttons)
	};
	StylePanel {
		root,
		targets: r.root,
		stroke: r.stroke,
		fill: r.fill,
		colors: c.root,
		nofill: c.nofill,
		swatches,
		width,
		dash,
		opacity,
		size,
		format,
		heads,
		route,
		brush,
		ink,
		eraser,
		erase,
	}
}

/// A row of size presets drawn as dots of their size.
pub(super) fn dots<A: CanvasHost>(
	ui: &mut Ui<A>,
	root: NodeId,
	key: u64,
	label: &str,
	sizes: &[f32],
	edit: fn(f32) -> StyleEdit,
) -> (NodeId, Vec<NodeId>) {
	let (row, opts) = row(ui, root, label);
	let max = sizes.iter().copied().fold(0.0_f32, f32::max);
	let buttons = sizes
		.iter()
		.map(|&s| {
			let b = style_button(ui, opts, key, &format!("{label} {s}"), edit(s));
			// Whole CSS px, so the dot stays round at any device scale.
			let d = (3.0 + 11.0 * s / max).round();
			ui!(ui, b => <span class="cv-dot" style={format!("width:{d}px;height:{d}px")}/>);
			b
		})
		.collect();
	(row, buttons)
}

/// A color swatch button.
pub(super) fn swatch_button<A: CanvasHost>(
	ui: &mut Ui<A>,
	parent: NodeId,
	name: &str,
	color: Color,
	action: impl Fn(&mut A) + 'static,
) -> NodeId {
	let r = ui!(ui, parent =>
		<button class="cv-sw" role="radio" aria-label={name.to_owned()} title={name.to_owned()}
			on:pointerdown={|_app: &mut A, ev| ev.keep_focus()}
			on:click={move |app: &mut A, _| action(app)}>
			<span class="cv-chip" style={format!("background:{}", light_dark(color))}/>
		</button>
	);
	r.root
}

/// Sets canvas `key`'s color or fill, whichever the swatches set.
fn pick_color<A: CanvasHost>(app: &mut A, key: u64, color: Color) {
	let Some(inner) = inner_of(app, key) else {
		return;
	};
	let edit = {
		let st = inner.state.borrow();
		if st.chrome.target == Target::Fill && st.editor.inspect().has.fill {
			StyleEdit::Fill(Some(color))
		} else {
			StyleEdit::Color(color)
		}
	};
	CanvasView::set_style(app, key, edit);
}

/// Points the swatches at the stroke or the fill.
fn set_target<A: CanvasHost>(app: &mut A, key: u64, target: Target) {
	if let Some(inner) = inner_of(app, key) {
		inner.state.borrow_mut().chrome.target = target;
		sync(app.ui(), &inner);
	}
}

/// Opens or closes the style popover (narrow layouts); input outside it and
/// the Style button closes it ([`Ui::light_dismiss`]).
fn toggle_style<A: CanvasHost>(app: &mut A, key: u64) {
	let Some(inner) = inner_of(app, key) else {
		return;
	};
	let styling = {
		let mut st = inner.state.borrow_mut();
		let panel = shown(&st.editor, &st.chrome).panel;
		st.chrome.styling = panel && !st.chrome.styling;
		st.chrome.styling
	};
	let ui = app.ui();
	sync(ui, &inner);
	if styling && let Some(chrome) = &inner.chrome {
		ui.light_dismiss(chrome.style.root, Some(chrome.styler), move |app: &mut A| {
			if let Some(inner) = inner_of(app, key) {
				close_style(app.ui(), &inner);
			}
		});
	}
}

/// Closes the menu `invoker` opened, when it is still open (the second click
/// on a menu button); whether it did.
fn close_menu<A: 'static>(ui: &mut Ui<A>, inner: &Inner, invoker: NodeId) -> bool {
	let last = inner.state.borrow_mut().chrome.menu.take();
	match last {
		Some((by, menu)) if by == invoker && menu.is_open(ui) => {
			menu.close(ui);
			true
		},
		_ => false,
	}
}

/// Closes the style popover; whether it was open.
pub(super) fn close_style<A: 'static>(ui: &mut Ui<A>, inner: &Inner) -> bool {
	let was = std::mem::take(&mut inner.state.borrow_mut().chrome.styling);
	if was {
		sync(ui, inner);
	}
	was
}

/// Picks the layout for the view's width (see the module docs); cheap
/// while the width stays.
pub(super) fn fit<A: 'static>(ui: &mut Ui<A>, inner: &Inner) {
	if inner.chrome.is_none() {
		return;
	}
	let width = ui.box_size(inner.root)[0];
	if width <= 0.0 || (width - inner.state.borrow().chrome.width).abs() < 1.0 {
		return;
	}
	let layout = Layout::of(width / ui.current_zoom(inner.root).max(1e-6));
	{
		let mut st = inner.state.borrow_mut();
		st.chrome.width = width;
		if st.chrome.layout == layout {
			return;
		}
		st.chrome.layout = layout;
		st.chrome.styling = false;
	}
	ui.toggle_class(inner.root, "cv-narrow", layout.narrow());
	ui.toggle_class(inner.root, "cv-tiny", layout == Layout::Tiny);
	sync(ui, inner);
}

/// Toggles bold (0), italic (1) or underline (2).
fn toggle_text<A: CanvasHost>(app: &mut A, key: u64, which: u8) {
	let Some(view) = app.canvas(key) else {
		return;
	};
	let t = view.editor().style().text;
	let edit = match which {
		0 => StyleEdit::Bold(!t.bold),
		1 => StyleEdit::Italic(!t.italic),
		_ => StyleEdit::Underline(!t.underline),
	};
	CanvasView::set_style(app, key, edit);
}

/// Opens the shapes flyout over its button, clear of the tool bar.
fn shapes_menu<A: CanvasHost>(app: &mut A, key: u64) {
	let Some(inner) = inner_of(app, key) else {
		return;
	};
	let Some(chrome) = &inner.chrome else {
		return;
	};
	let (current, layout) = {
		let st = inner.state.borrow();
		(st.editor.tool(), st.chrome.layout)
	};
	let button = chrome.shapes.0;
	if close_menu(app.ui(), &inner, button) {
		return;
	}
	// Narrow tool bars leave Line to the flyout, with the point tools.
	let line: &[(Tool, Icon, &str)] = if layout.narrow() {
		&[(Tool::Line, Icon::Line, "Line")]
	} else {
		&[]
	};
	let item = |&(tool, icon, label): &(Tool, Icon, &str)| {
		let mut item = MenuItem::new(label)
			.lead(icon)
			.radio(current == tool)
			.on_click(move |app: &mut A| {
				CanvasView::run(app, key, Command::Tool(tool));
			});
		if let Some(keys) = Command::Tool(tool).hint() {
			item = item.sub(keys);
		}
		item
	};
	let mut items = Vec::new();
	for (i, group) in SHAPES.iter().enumerate() {
		if i > 0 {
			items.push(MenuItem::separator());
		}
		items.extend(group.iter().map(&item));
	}
	items.extend(line.iter().map(&item));
	let undo = chrome.undo;
	let ui = app.ui();
	let at = ui.rect(button);
	let bar_top = ui.parent(button).map_or(at.y, |bar| ui.rect(bar).y);
	// Narrow layouts put the view pill at the top: stay below it.
	let ceiling = if layout.narrow() {
		ui.parent(undo)
			.map_or(0.0, |pill| ui.rect(pill).y + ui.rect(pill).h)
	} else {
		0.0
	};
	let handle = Menu::default()
		.label("Shapes")
		.class("cv-menu")
		.items(items)
		.invoker(button)
		.open(ui, at.x, bar_top);
	inner.state.borrow_mut().chrome.menu = Some((button, handle));
	// Above the whole bar (not just the button), or below the button when
	// the view has no room above.
	ui.rect(handle.root);
	let [_, h] = ui.box_size(handle.root);
	let above = bar_top - FLYOUT_GAP - h;
	let top = if above >= ceiling + FLYOUT_GAP {
		above
	} else {
		at.y + at.h + FLYOUT_GAP
	};
	stencil_kit::place_at(ui, handle.root, at.x, top);
}

/// Opens the "…" menu: look, paper, tool lock, export.
fn more_menu<A: CanvasHost>(app: &mut A, key: u64) {
	let Some(inner) = inner_of(app, key) else {
		return;
	};
	let Some(chrome) = &inner.chrome else {
		return;
	};
	if close_menu(app.ui(), &inner, chrome.more) {
		return;
	}
	let (meta, locked, layout, tool) = {
		let st = inner.state.borrow();
		(*st.editor.doc().meta(), st.editor.tool_locked(), st.chrome.layout, st.editor.tool())
	};
	// What a narrow tool bar and pill left out.
	let mut items = Vec::new();
	let item = |label: &str, command: Command| -> MenuItem<A> {
		let mut item = MenuItem::new(label).on_click(run(key, command));
		if let Some(keys) = command.hint() {
			item = item.sub(keys);
		}
		item
	};
	for (t, icon, label) in DRAWING.into_iter().filter(|&(t, ..)| in_more(t, layout)) {
		items.push(item(label, Command::Tool(t)).lead(icon).radio(tool == t));
	}
	if layout.narrow() {
		items.push(item("Insert image…", Command::InsertImage).lead(Icon::Image));
	}
	if layout == Layout::Tiny {
		items.push(MenuItem::separator());
		items.push(item("Zoom in", Command::ZoomIn).lead(Icon::Plus));
		items.push(item("Zoom out", Command::ZoomOut).lead(Icon::Minus));
		items.push(item("Zoom to fit", Command::ZoomToFit).lead(Icon::Fit));
	}
	items.push(MenuItem::section("Look"));
	for (look, label) in [(Look::Clean, "Clean"), (Look::Mono, "Mono"), (Look::Sketch, "Sketch")] {
		items.push(
			MenuItem::new(label)
				.radio(meta.look == look)
				.on_click(run(key, Command::Look(look))),
		);
	}
	items.push(MenuItem::section("Paper"));
	for (paper, label) in [
		(Paper::Dots, "Dots"),
		(Paper::Grid, "Grid"),
		(Paper::Lines, "Lines"),
		(Paper::None, "Blank"),
	] {
		items.push(
			MenuItem::new(label)
				.radio(meta.paper == paper)
				.on_click(run(key, Command::Paper(paper))),
		);
	}
	items.push(MenuItem::separator());
	let mut lock = MenuItem::new("Keep tool after drawing")
		.checked(locked)
		.on_click(run(key, Command::ToggleToolLock));
	if let Some(keys) = Command::ToggleToolLock.hint() {
		lock = lock.sub(keys);
	}
	items.push(lock);
	let mut fit = MenuItem::new("Zoom to selection").on_click(run(key, Command::ZoomToSelection));
	if let Some(keys) = Command::ZoomToSelection.hint() {
		fit = fit.sub(keys);
	}
	items.push(fit.disabled(!inner.state.borrow().editor.can(Command::ZoomToSelection)));
	items.push(MenuItem::separator());
	for (export, label) in [
		(Export::Png, "Export as PNG…"),
		(Export::Svg, "Export as SVG…"),
		(Export::Canvas, "Export canvas file…"),
	] {
		items.push(
			MenuItem::new(label)
				.lead(Icon::Download)
				.on_click(move |app: &mut A| {
					app.canvas_event(key, CanvasEvent::Export(export));
				}),
		);
	}
	// Under (or over) the whole pill, clear of its rim, but toggled by the
	// button alone.
	let ui = app.ui();
	let pill = ui.parent(chrome.more).unwrap_or(chrome.more);
	let handle = Menu::default()
		.label("Canvas")
		.class("cv-menu")
		.items(items)
		.invoker(chrome.more)
		.open_below(ui, pill);
	inner.state.borrow_mut().chrome.menu = Some((chrome.more, handle));
}

/// Opens the start (or end) head picker.
fn heads_menu<A: CanvasHost>(app: &mut A, key: u64, end: bool) {
	let Some(inner) = inner_of(app, key) else {
		return;
	};
	let Some(chrome) = &inner.chrome else {
		return;
	};
	let anchor = chrome.style.heads.1[usize::from(end)];
	if close_menu(app.ui(), &inner, anchor) {
		return;
	}
	let heads = inner.state.borrow().editor.inspect().heads;
	let current = heads.map(|h| if end { h.end } else { h.start });
	let items = HEADS.iter().map(|&(head, name)| {
		MenuItem::new(name)
			.sub(glyph(head, end))
			.radio(current == Some(head))
			.on_click(move |app: &mut A| {
				let edit = if end {
					StyleEdit::EndHead(head)
				} else {
					StyleEdit::StartHead(head)
				};
				CanvasView::set_style(app, key, edit);
			})
	});
	let handle = Menu::default()
		.label(if end { "End head" } else { "Start head" })
		.class("cv-menu")
		.items(items)
		.open_below(app.ui(), anchor);
	inner.state.borrow_mut().chrome.menu = Some((anchor, handle));
}

/// A text glyph for `head` at the start (or end) of a line.
const fn glyph(head: Head, end: bool) -> &'static str {
	match (head, end) {
		(Head::None, _) => "—",
		(Head::Open, false) => "←",
		(Head::Open, true) => "→",
		(Head::Filled, false) => "◀",
		(Head::Filled, true) => "▶",
		(Head::Bar, false) => "⊢",
		(Head::Bar, true) => "⊣",
		(Head::Dot, _) => "●",
		(Head::Diamond, _) => "◆",
	}
}

/// Whether `tool` leaves the tool bar for the "…" menu in `layout`.
const fn in_more(tool: Tool, layout: Layout) -> bool {
	match tool {
		Tool::Laser => layout.narrow(),
		Tool::Hand | Tool::Highlight => matches!(layout, Layout::Tiny),
		_ => false,
	}
}

/// Whether `tool` is in the shapes flyout.
fn is_shape(tool: Tool) -> bool {
	SHAPES.iter().copied().flatten().any(|&(t, ..)| t == tool)
}

/// What the chrome should show for `editor`.
fn shown(editor: &Editor, local: &Local) -> Shown {
	let tool = editor.tool();
	let selected = !editor.selection().is_empty();
	let inspect = editor.inspect();
	let erasing = tool == Tool::Eraser;
	let panel = selected || !matches!(tool, Tool::Select | Tool::Lasso | Tool::Hand | Tool::Laser);
	Shown {
		tool,
		locked: editor.tool_locked(),
		undo: editor.can(Command::Undo),
		redo: editor.can(Command::Redo),
		zoom: (editor.camera().zoom * 100.0).round() as i64,
		panel,
		layout: local.layout,
		styling: panel && local.styling,
		inspect,
		text: editor.style().text,
		eraser: editor.style().eraser,
		erase: editor.style().erase,
		target: if inspect.has.fill {
			local.target
		} else {
			Target::Stroke
		},
		erasing,
		selected,
	}
}

/// Whether `a` and `b` are the same preset.
pub(super) fn same(a: Option<f32>, b: f32) -> bool {
	a.is_some_and(|a| (a - b).abs() < 1e-3)
}

/// Marks `node` chosen (`.on`, `aria-pressed`).
pub(super) fn mark<A: 'static>(ui: &mut Ui<A>, node: NodeId, on: bool) {
	ui.toggle_class(node, "on", on);
	ui.set_attr(node, "aria-pressed", if on { "true" } else { "false" });
}

/// Brings the chrome up to date with the editor.
pub(super) fn sync<A: 'static>(ui: &mut Ui<A>, inner: &Inner) {
	let Some(chrome) = &inner.chrome else {
		return;
	};
	let shown = {
		let mut st = inner.state.borrow_mut();
		let shown = shown(&st.editor, &st.chrome);
		if st.chrome.shown.as_ref() == Some(&shown) {
			return;
		}
		if is_shape(shown.tool) {
			st.chrome.shape = Some(shown.tool);
		}
		// Nothing to style: the popover closes for good.
		st.chrome.styling &= shown.panel;
		st.chrome.shown = Some(shown.clone());
		shown
	};
	let shape = inner.state.borrow().chrome.shape;
	for &(tool, node) in &chrome.tools {
		mark(ui, node, tool == shown.tool);
	}
	let flyout = is_shape(shown.tool) || (shown.layout.narrow() && shown.tool == Tool::Line);
	mark(ui, chrome.shapes.0, flyout);
	// The active tool lives in the "…" menu: the menu's button says so.
	mark(ui, chrome.more, in_more(shown.tool, shown.layout));
	mark(ui, chrome.styler, shown.styling);
	ui.set_attr(chrome.styler, "aria-expanded", if shown.styling { "true" } else { "false" });
	ui.toggle_class(chrome.styler, "dis", !shown.panel);
	ui.set_attr(chrome.styler, "aria-disabled", if shown.panel { "false" } else { "true" });
	if let Some(icon) = shape.and_then(|s| SHAPES.iter().copied().flatten().find(|&&(t, ..)| t == s))
	{
		chrome.shapes.1.show(ui, icon.1);
		ui.set_attr(chrome.shapes.0, "title", format!("Shapes · {}", icon.2));
	}
	mark(ui, chrome.lock.0, shown.locked);
	chrome.lock.1.show(
		ui,
		if shown.locked {
			Icon::Lock
		} else {
			Icon::Unlock
		},
	);
	ui.toggle_class(chrome.undo, "dis", !shown.undo);
	ui.set_attr(chrome.undo, "aria-disabled", if shown.undo { "false" } else { "true" });
	ui.toggle_class(chrome.redo, "dis", !shown.redo);
	ui.set_attr(chrome.redo, "aria-disabled", if shown.redo { "false" } else { "true" });
	ui.set_text(chrome.zoom, &format!("{}%", shown.zoom));
	sync_style(ui, &chrome.style, &shown);
}

/// The style panel for `shown`.
fn sync_style<A: 'static>(ui: &mut Ui<A>, p: &StylePanel, shown: &Shown) {
	let open = shown.panel && (!shown.layout.narrow() || shown.styling);
	ui.set_attr(p.root, "hidden", !open);
	if !open {
		return;
	}
	let i = &shown.inspect;
	// The eraser's panel is its own: size and mode, whatever is selected.
	let has = if shown.erasing { Has::default() } else { i.has };
	let Has { stroke, fill, text, ink, brush, heads, route } = has;
	let colored = stroke || fill || text || ink || heads;
	let show = |ui: &mut Ui<A>, node: NodeId, on: bool| ui.set_attr(node, "hidden", !on);
	show(ui, p.targets, fill);
	show(ui, p.colors, colored);
	show(ui, p.width.0, stroke);
	show(ui, p.dash.0, stroke);
	show(ui, p.opacity.0, !shown.erasing);
	show(ui, p.size.0, text);
	show(ui, p.format.0, text);
	show(ui, p.heads.0, heads);
	show(ui, p.route.0, route);
	show(ui, p.brush.0, brush);
	show(ui, p.ink.0, ink);
	show(ui, p.eraser.0, shown.erasing);
	show(ui, p.erase.0, shown.erasing);
	let fill_target = shown.target == Target::Fill;
	mark(ui, p.stroke, !fill_target);
	ui.set_attr(p.stroke, "aria-selected", if fill_target { "false" } else { "true" });
	mark(ui, p.fill, fill_target);
	ui.set_attr(p.fill, "aria-selected", if fill_target { "true" } else { "false" });
	show(ui, p.nofill, fill_target);
	mark(ui, p.nofill, fill_target && i.fill == Some(None));
	for (&s, &node) in Swatch::ALL.iter().zip(&p.swatches) {
		let c = Some(Color::Swatch(s));
		let on = if fill_target {
			i.fill == Some(c)
		} else {
			i.color == c
		};
		mark(ui, node, on);
		ui.set_attr(node, "aria-checked", if on { "true" } else { "false" });
	}
	for (&w, &node) in WIDTHS.iter().zip(&p.width.1) {
		mark(ui, node, same(i.width, w));
	}
	for (d, &node) in [Dash::Solid, Dash::Dashed, Dash::Dotted]
		.iter()
		.zip(&p.dash.1)
	{
		mark(ui, node, i.dash == Some(*d));
	}
	for (&o, &node) in OPACITIES.iter().zip(&p.opacity.1) {
		mark(ui, node, same(i.opacity, o));
	}
	for (&s, &node) in SIZES.iter().zip(&p.size.1) {
		mark(ui, node, same(i.size, s));
	}
	let flags = [
		i.align == Some(Align::Start),
		i.align == Some(Align::Center),
		i.align == Some(Align::End),
		shown.text.bold,
		shown.text.italic,
		shown.text.underline,
	];
	for (on, &node) in flags.into_iter().zip(&p.format.1) {
		mark(ui, node, on);
	}
	for (end, &node) in [false, true].into_iter().zip(&p.heads.1) {
		let head = i.heads.map(|h| if end { h.end } else { h.start });
		ui.set_text(node, head.map_or("·", |h| glyph(h, end)));
	}
	for (r, &node) in [Route::Straight, Route::Curve, Route::Elbow]
		.iter()
		.zip(&p.route.1)
	{
		mark(ui, node, i.route == Some(*r));
	}
	for (&(b, ..), &node) in BRUSHES.iter().zip(&p.brush.1) {
		mark(ui, node, i.brush == Some(b));
	}
	for (&s, &node) in INKS.iter().zip(&p.ink.1) {
		mark(ui, node, same(i.ink, s));
	}
	for (&s, &node) in ERASERS.iter().zip(&p.eraser.1) {
		mark(ui, node, same(Some(shown.eraser), s));
	}
	for (&(mode, ..), &node) in ERASE_MODES.iter().zip(&p.erase.1) {
		mark(ui, node, shown.erase == mode);
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::model::Snapshot;

	#[test]
	fn the_panel_follows_the_tool_and_the_selection() {
		let editor = Editor::new(Snapshot::default(), 1);
		let local = Local::default();
		let idle = shown(&editor, &local);
		assert!(!idle.panel, "nothing to style with the select tool and no selection");
		assert_eq!(idle.zoom, 100);
		let mut editor = editor;
		editor.run(Command::Tool(Tool::Draw));
		let draw = shown(&editor, &local);
		assert!(draw.panel && draw.inspect.has.ink, "pens show their sizes");
		assert!(draw.inspect.has.brush && draw.inspect.brush == Some(Brush::Pen), "and brushes");
		editor.run(Command::Tool(Tool::Highlight));
		let marker = shown(&editor, &local);
		assert!(marker.inspect.has.ink && !marker.inspect.has.brush, "the highlighter has none");
		editor.run(Command::Tool(Tool::Eraser));
		let erase = shown(&editor, &local);
		assert!(erase.panel && erase.erasing);
		assert_eq!(erase.inspect.has, Has::default(), "only the eraser's own rows");
	}

	#[test]
	fn swatches_target_the_stroke_unless_fills_apply() {
		let mut editor = Editor::new(Snapshot::default(), 1);
		let local = Local { target: Target::Fill, ..Local::default() };
		editor.run(Command::Tool(Tool::Draw));
		assert_eq!(shown(&editor, &local).target, Target::Stroke, "ink has no fill");
		editor.run(Command::Tool(Tool::Geo(Form::Rect)));
		assert_eq!(shown(&editor, &local).target, Target::Fill);
	}
}
