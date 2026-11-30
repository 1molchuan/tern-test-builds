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
//!
//! A press by a finger or the Pencil sizes the chrome for touch
//! ([`pointer`], `.cv-touch`), whose wider bars take the narrow layouts
//! sooner ([`NARROW_TOUCH`], [`TINY_TOUCH`]); a mouse press sizes it back.
//! The zoom readout opens the zoom menu, and "Back to content" shows while
//! the view holds none of the canvas's shapes ([`lost`]). The pill's map
//! button and the zoom menu's last row toggle the minimap ([`minimap`]).

use stencil_i18n::tr;
use stencil_icons::{Icon, IconHandle};
use stencil_kit::{IconButton, Menu, MenuHandle, MenuItem, Segmented, SegmentedHandle};
use stencil_math::DSize;
use stencil_ui::{Component, EventKind, NodeId, PointerType, Ui, ui};

use super::{
	CanvasEvent, CanvasHost, CanvasView, Export, Feel, Inner, inner_of, minimap,
	textedit::light_dark,
};
use crate::{
	editor::{Command, Editor, EraseMode, Has, Inspect, StyleEdit, Tool, WIDTHS},
	geom::DRect,
	ink::Brush,
	model::{
		Align, Color, Dash, FillStyle, Form, Head, Id, Kind, Look, Paper, Route, Swatch, TextStyle,
		VAlign,
	},
};

/// Opacity presets.
const OPACITIES: [f32; 4] = [0.25, 0.5, 0.75, 1.0];
/// Font size presets.
const SIZES: [f32; 5] = [14.0, 18.0, 24.0, 32.0, 48.0];
/// Pen and highlighter diameters (the old pen palette's).
pub(super) const INKS: [f32; 6] = [2.0, 4.0, 8.0, 12.0, 18.0, 24.0];
/// The pen's brushes with their illustrations and names.
pub(super) const BRUSHES: [(Brush, Icon, &str); 3] = [
	(Brush::Pen, Icon::BrushPen, "chrome.pen"),
	(Brush::Monoline, Icon::BrushMonoline, "chrome.monoline"),
	(Brush::Fountain, Icon::BrushFountain, "chrome.fountain_pen"),
];
/// The fill styles with their icons and names (`None`: no fill).
const FILLS: [(Option<FillStyle>, Icon, &str); 4] = [
	(None, Icon::FillNone, "chrome.no_fill"),
	(Some(FillStyle::Semi), Icon::FillSemi, "chrome.semi_fill"),
	(Some(FillStyle::Solid), Icon::FillSolid, "chrome.solid_fill"),
	(Some(FillStyle::Pattern), Icon::FillPattern, "chrome.pattern_fill"),
];
/// Eraser diameters, view px.
pub(super) const ERASERS: [f32; 4] = [12.0, 24.0, 40.0, 64.0];
/// Eraser modes with their button text and accessible name.
const ERASE_MODES: [(EraseMode, &str, &str); 2] = [
	(EraseMode::Object, "chrome.object", "chrome.object_eraser_erases_whole_shapes"),
	(EraseMode::Partial, "chrome.partial", "chrome.partial_eraser_erases_only_the_ink_under_it"),
];
/// Arrowheads in menu order with their names.
const HEADS: [(Head, &str); 6] = [
	(Head::None, "chrome.none"),
	(Head::Open, "chrome.open"),
	(Head::Filled, "chrome.filled"),
	(Head::Bar, "chrome.bar"),
	(Head::Dot, "chrome.dot"),
	(Head::Diamond, "chrome.diamond"),
];
/// The tool bar's plain tools before the shapes button.
const DRAWING: [(Tool, Icon, &str); 7] = [
	(Tool::Select, Icon::Cursor, "chrome.select"),
	(Tool::Lasso, Icon::Lasso, "chrome.lasso"),
	(Tool::Hand, Icon::Hand, "chrome.hand"),
	(Tool::Draw, Icon::Pen, "chrome.draw"),
	(Tool::Highlight, Icon::Highlighter, "chrome.highlighter"),
	(Tool::Eraser, Icon::Eraser, "chrome.eraser"),
	(Tool::Laser, Icon::Laser, "chrome.laser_pointer"),
];
/// The shapes flyout, in groups split by separators: the basic forms, the
/// diagram forms, the open ones, then the tools that place points.
const SHAPES: [&[(Tool, Icon, &str)]; 4] = [
	&[
		(Tool::Geo(Form::Rect), Icon::Rect, "chrome.rectangle"),
		(Tool::Geo(Form::Ellipse), Icon::Ellipse, "chrome.ellipse"),
		(Tool::Geo(Form::Diamond), Icon::Diamond, "chrome.diamond"),
		(Tool::Geo(Form::Triangle), Icon::Triangle, "chrome.triangle"),
	],
	&[
		(Tool::Geo(Form::Hexagon), Icon::Hexagon, "chrome.hexagon"),
		(Tool::Geo(Form::Parallelogram), Icon::Parallelogram, "chrome.parallelogram"),
		(Tool::Geo(Form::Star), Icon::Star, "chrome.star"),
		(Tool::Geo(Form::Cylinder), Icon::Cylinder, "chrome.cylinder"),
		(Tool::Geo(Form::Pill), Icon::Pill, "chrome.pill"),
	],
	&[
		(Tool::Geo(Form::Bracket), Icon::Bracket, "chrome.bracket"),
		(Tool::Geo(Form::Brace), Icon::Brace, "chrome.brace"),
	],
	&[(Tool::Polygon, Icon::Polygon, "chrome.polygon"), (Tool::Curve, Icon::Curve, "chrome.curve")],
];
/// The closed box forms a selected box shape can become, in flyout order.
const FORMS: [(Form, Icon, &str); 9] = [
	(Form::Rect, Icon::Rect, "chrome.rectangle"),
	(Form::Ellipse, Icon::Ellipse, "chrome.ellipse"),
	(Form::Diamond, Icon::Diamond, "chrome.diamond"),
	(Form::Triangle, Icon::Triangle, "chrome.triangle"),
	(Form::Hexagon, Icon::Hexagon, "chrome.hexagon"),
	(Form::Parallelogram, Icon::Parallelogram, "chrome.parallelogram"),
	(Form::Star, Icon::Star, "chrome.star"),
	(Form::Cylinder, Icon::Cylinder, "chrome.cylinder"),
	(Form::Pill, Icon::Pill, "chrome.pill"),
];
/// Vertical label placements with their icons and names.
const VALIGNS: [(VAlign, Icon, &str); 3] = [
	(VAlign::Top, Icon::ValignTop, "chrome.label_at_the_top"),
	(VAlign::Middle, Icon::ValignMiddle, "chrome.label_in_the_middle"),
	(VAlign::Bottom, Icon::ValignBottom, "chrome.label_at_the_bottom"),
];
/// Room between the shapes flyout and the tool bar, CSS px.
const FLYOUT_GAP: f32 = 8.0;
/// The tool bar's tools after the shapes button.
const CONNECT: [(Tool, Icon, &str); 4] = [
	(Tool::Arrow, Icon::ArrowDiag, "chrome.arrow"),
	(Tool::Line, Icon::Line, "chrome.line"),
	(Tool::Text, Icon::Type, "chrome.text"),
	(Tool::Geo(Form::Note), Icon::StickyNote, "chrome.note"),
];
/// Views narrower than this (CSS px) take the narrow layout: the
/// centered tool bar would run into the pill beside it.
const NARROW: f32 = 1080.0;
/// Views narrower than this (CSS px) take the tiny layout.
const TINY: f32 = 480.0;
/// [`NARROW`] for the touch-sized chrome (`.cv-touch`): its wider bars
/// meet sooner (an 11-inch iPad in landscape is narrow, a 13-inch wide).
const NARROW_TOUCH: f32 = 1340.0;
/// [`TINY`] for the touch-sized chrome.
const TINY_TOUCH: f32 = 540.0;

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
	/// The layout for a view `width` CSS px wide, its chrome touch-sized or
	/// not.
	pub(super) fn of(width: f32, touch: bool) -> Self {
		let (tiny, narrow) = if touch {
			(TINY_TOUCH, NARROW_TOUCH)
		} else {
			(TINY, NARROW)
		};
		if width < tiny {
			Self::Tiny
		} else if width < narrow {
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
	/// Scratch for the shapes in view ([`lost`]).
	hits:       Vec<Id>,
	/// The last press was a finger or the Pencil ([`pointer`]).
	touch:      bool,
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
	/// The canvas has shapes but none is in view ([`lost`]).
	lost:     bool,
}

impl Shown {
	/// Something selected has a style to set (the phone's style sheet).
	pub(super) const fn styles_selection(&self) -> bool {
		self.selected && self.panel && !self.erasing
	}
}

/// The chrome's nodes.
pub(super) struct Chrome {
	/// Tool buttons.
	pub(super) tools:   Vec<(Tool, NodeId)>,
	/// The shapes button and its icon.
	shapes:             (NodeId, IconHandle),
	/// The tool lock button and its icon.
	lock:               (NodeId, IconHandle),
	/// Undo.
	pub(super) undo:    NodeId,
	/// Redo.
	redo:               NodeId,
	/// The zoom readout (opens the zoom menu).
	zoom:               NodeId,
	/// "Back to content", shown while no shape is in view.
	back:               NodeId,
	/// The "…" button.
	pub(super) more:    NodeId,
	/// `.cv-chrome`.
	pub(super) root:    NodeId,
	/// `.cv-tools`, the tool bar.
	pub(super) bar:     NodeId,
	/// `.cv-nav`, the pill the "…" button ends.
	nav:                NodeId,
	/// `.cv-more`, the "…" button's own pill on the phone ([`phone`]).
	more_bar:           NodeId,
	/// The Style button (narrow layouts).
	pub(super) styler:  NodeId,
	/// The Style button's dot in the current color.
	dot:                NodeId,
	/// The style panel.
	pub(super) style:   StylePanel,
	/// The minimap and its toggle.
	pub(super) minimap: minimap::Panel,
}

/// The style panel's nodes.
pub(super) struct StylePanel {
	/// `.cv-style`.
	pub(super) root: NodeId,
	/// The stroke/fill radio group.
	targets:         SegmentedHandle,
	/// The swatch section.
	colors:          NodeId,
	/// "No fill".
	nofill:          NodeId,
	/// The 16 swatches.
	swatches:        Vec<NodeId>,
	/// Fill row: none, semi, solid, pattern.
	fills:           (NodeId, Vec<NodeId>),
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
	/// Label row: top, middle, bottom.
	valign:          (NodeId, Vec<NodeId>),
	/// Shape row, its form picker button and the button's icon and name.
	form:            (NodeId, NodeId, IconHandle, NodeId),
	/// Heads row: start, end.
	heads:           (NodeId, Vec<NodeId>),
	/// Route row: straight, curve, elbow.
	route:           (NodeId, Vec<NodeId>),
	/// A line's spline row: straight segments, one smooth curve.
	spline:          (NodeId, Vec<NodeId>),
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
		Some(keys) => tr!("chrome.shortcut_title", label = label, keys = keys),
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
	let root = IconButton::default()
		.icon(icon)
		.label(label)
		.title(title)
		.mount(ui, parent);
	ui.add_class(root, "cv-btn");
	ui.on(root, EventKind::PointerDown, |_app: &mut A, ev| ev.keep_focus());
	ui.on(root, EventKind::Click, move |app: &mut A, _| action(app));
	let handle = IconHandle { root: ui.children(root)[0] };
	(root, handle)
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
		<div class="cv-chrome"
			on:pointerdown={move |app: &mut A, ev| {
				let kind = ev.pointer.kind;
				if let Some(inner) = inner_of(app, key) {
					pointer(app.ui(), &inner, kind);
				}
			}}>
			<div ref=tools class="cv-bar cv-tools" role="toolbar" aria-label={tr!("chrome.tools")}
				data-tip-clear="bar"/>
			<div ref=nav class="cv-bar cv-nav" role="toolbar" aria-label={tr!("chrome.view")}
				data-tip-clear="bar"/>
			<div ref=more_bar class="cv-bar cv-more" role="toolbar" aria-label={tr!("chrome.more")} hidden
				data-tip-clear="bar"/>
			<div ref=mini class="cv-bar cv-mini" role="img" aria-label={tr!("chrome.minimap")} hidden/>
			<button ref=back class="cv-bar cv-back" hidden
				data-tip-side="above" data-tip-clear="bar"
				title={title(&tr!("chrome.back_to_content"), Command::ZoomToFit)}
				on:pointerdown={|_app: &mut A, ev| ev.keep_focus()}
				on:click={move |app: &mut A, _| { CanvasView::run(app, key, Command::ZoomToFit); }}>
				<i:fit/>
				<span>{tr!("chrome.back_to_content")}</span>
			</button>
			<div ref=style class="cv-style" role="region" aria-label={tr!("chrome.style")} hidden/>
		</div>
	);
	let mut tool_buttons = Vec::new();
	for (tool, icon, label) in DRAWING {
		let label = tr!(label);
		let b = icon_button(ui, r.tools, icon, &label, &title(&label, Command::Tool(tool)), {
			run(key, Command::Tool(tool))
		});
		if in_more(tool, Layout::Narrow) {
			ui.add_class(b, "cv-drop-narrow");
		} else if in_more(tool, Layout::Tiny) {
			ui.add_class(b, "cv-drop-tiny");
		}
		tool_buttons.push((tool, b));
	}
	let shapes_label = tr!("chrome.shapes");
	let (shapes, shapes_icon) = icon_button_with(
		ui,
		r.tools,
		SHAPES[0][0].1,
		&shapes_label,
		&shapes_label,
		move |app: &mut A| {
			shapes_menu(app, key);
		},
	);
	ui.set_attr(shapes, "aria-haspopup", "menu");
	ui.add_class(shapes, "cv-flyout");
	for (tool, icon, label) in CONNECT {
		let label = tr!(label);
		let b = icon_button(ui, r.tools, icon, &label, &title(&label, Command::Tool(tool)), {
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
		&tr!("chrome.insert_image"),
		&title(&tr!("chrome.insert_image"), Command::InsertImage),
		run(key, Command::InsertImage),
	);
	ui.add_class(image, "cv-drop-narrow");
	ui!(ui, r.tools => <span class="cv-sep" aria-hidden="true"/>);
	let styler_label = tr!("chrome.style");
	let styler =
		icon_button(ui, r.tools, Icon::Palette, &styler_label, &styler_label, move |app: &mut A| {
			toggle_style(app, key);
		});
	ui.add_class(styler, "cv-styler");
	ui.set_attr(styler, "aria-haspopup", "dialog");
	ui.set_attr(styler, "aria-expanded", "false");
	let dot = ui!(ui, styler => <span class="cv-styler-dot" aria-hidden="true" hidden/>).root;
	let (lock, lock_icon) = icon_button_with(
		ui,
		r.tools,
		Icon::Unlock,
		&tr!("chrome.keep_tool"),
		&title(&tr!("chrome.keep_the_tool_after_drawing"), Command::ToggleToolLock),
		run(key, Command::ToggleToolLock),
	);
	ui.add_class(lock, "cv-drop-tiny");

	let undo_label = tr!("chrome.undo");
	let undo = icon_button(
		ui,
		r.nav,
		Icon::Undo,
		&undo_label,
		&title(&undo_label, Command::Undo),
		run(key, Command::Undo),
	);
	let redo_label = tr!("chrome.redo");
	let redo = icon_button(
		ui,
		r.nav,
		Icon::Redo,
		&redo_label,
		&title(&redo_label, Command::Redo),
		run(key, Command::Redo),
	);
	ui!(ui, r.nav => <span class="cv-sep" aria-hidden="true"/>);
	let out_label = tr!("chrome.zoom_out");
	let out = icon_button(
		ui,
		r.nav,
		Icon::Minus,
		&out_label,
		&title(&out_label, Command::ZoomOut),
		run(key, Command::ZoomOut),
	);
	// The readout opens the zoom menu; a double click goes back to 100%, as
	// tldraw's does.
	let zoom = ui!(ui, r.nav =>
		<button class="cv-opt cv-zoom" aria-label={tr!("chrome.zoom")} title={tr!("chrome.zoom")} aria-haspopup="menu"
			on:pointerdown={|_app: &mut A, ev| ev.keep_focus()}
			on:click={move |app: &mut A, _| zoom_menu(app, key)}
			on:dblclick={move |app: &mut A, _| {
				if let Some(inner) = inner_of(app, key) {
					close_menus(app.ui(), &inner);
				}
				CanvasView::run(app, key, Command::ZoomReset);
			}}>{tr!("chrome.initial_zoom")}</button>
	)
	.root;
	let zin_label = tr!("chrome.zoom_in");
	let zin = icon_button(
		ui,
		r.nav,
		Icon::Plus,
		&zin_label,
		&title(&zin_label, Command::ZoomIn),
		run(key, Command::ZoomIn),
	);
	let fit = icon_button(
		ui,
		r.nav,
		Icon::Fit,
		&tr!("chrome.zoom_to_fit"),
		&title(&tr!("chrome.zoom_to_fit"), Command::ZoomToFit),
		{ run(key, Command::ZoomToFit) },
	);
	// The minimap's toggle (tldraw's sits at the end of its navigation panel).
	let map_label = tr!("chrome.minimap");
	let map = icon_button(ui, r.nav, Icon::Map, &map_label, &map_label, move |app: &mut A| {
		minimap::toggle(app, key);
	});
	mark(ui, map, false);
	for node in [out, zin, fit, map] {
		ui.add_class(node, "cv-drop-tiny");
	}
	ui!(ui, r.nav => <span class="cv-sep" aria-hidden="true"/>);
	let more_label = tr!("chrome.more");
	let more = icon_button(ui, r.nav, Icon::More, &more_label, &more_label, move |app: &mut A| {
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
		back: r.back,
		more,
		root: r.root,
		bar: r.tools,
		nav: r.nav,
		more_bar: r.more_bar,
		styler,
		dot,
		style,
		minimap: minimap::Panel { root: r.mini, toggle: map },
	}
}

/// Phone mode on or off ([`CanvasView::set_phone`]): the "…" button
/// leaves the zoom pill for a pill of its own at the top right.
pub(super) fn phone<A: 'static>(ui: &mut Ui<A>, inner: &Inner, on: bool) {
	let Some(chrome) = &inner.chrome else {
		return;
	};
	let into = if on { chrome.more_bar } else { chrome.nav };
	ui.append(into, chrome.more);
	ui.set_attr(chrome.more_bar, "hidden", !on);
}

/// The style panel for the phone's sheet, in `parent`
/// ([`CanvasView::mount_style`]).
pub(super) fn sheet_panel<A: CanvasHost>(ui: &mut Ui<A>, parent: NodeId, key: u64) -> StylePanel {
	let root =
		ui!(ui, parent => <div class="cv-style cv-sheet" role="region" aria-label={tr!("chrome.style")}/>).root;
	style_panel(ui, root, key)
}

/// The selection heading for a single shape of this kind.
pub(super) fn single_selection(kind: &Kind) -> std::borrow::Cow<'static, str> {
	match kind {
		Kind::Geo(g) => match g.form {
			Form::Note => tr!("selection.1_note"),
			Form::Rect => tr!("selection.1_rectangle"),
			Form::Ellipse => tr!("selection.1_ellipse"),
			Form::Diamond => tr!("selection.1_diamond"),
			Form::Triangle => tr!("selection.1_triangle"),
			Form::Hexagon => tr!("selection.1_hexagon"),
			Form::Parallelogram => tr!("selection.1_parallelogram"),
			Form::Star => tr!("selection.1_star"),
			Form::Cylinder => tr!("selection.1_cylinder"),
			Form::Pill => tr!("selection.1_pill"),
			Form::Bracket | Form::Brace => tr!("selection.1_shape"),
		},
		Kind::Line(_) => tr!("selection.1_line"),
		Kind::Arrow(_) => tr!("selection.1_arrow"),
		Kind::Polygon(_) => tr!("selection.1_polygon"),
		Kind::Curve(_) => tr!("selection.1_curve"),
		Kind::Ink(_) => tr!("selection.1_drawing"),
		Kind::Text(_) => tr!("selection.1_text"),
		Kind::Image(_) => tr!("selection.1_image"),
		Kind::Group => tr!("selection.1_group"),
	}
}

/// Builds the style panel's sections into `root`.
fn style_panel<A: CanvasHost>(ui: &mut Ui<A>, root: NodeId, key: u64) -> StylePanel {
	let tabs = Segmented::default()
		.option("stroke", tr!("chrome.stroke"))
		.option("fill", tr!("chrome.fill"))
		.value("stroke")
		.on_change(move |app: &mut A, value| {
			set_target(
				app,
				key,
				if value == "fill" {
					Target::Fill
				} else {
					Target::Stroke
				},
			);
		})
		.mount(ui, root);
	ui.add_class(tabs.root, "cv-seg");
	ui.set_attr(tabs.root, "aria-label", tr!("chrome.color_of"));
	let buttons = ui.children(tabs.root).to_vec();
	for &button in buttons.iter().skip(1) {
		ui.add_class(button, "cv-tab");
		ui.on(button, stencil_ui::EventKind::PointerDown, |_app: &mut A, ev| ev.keep_focus());
	}
	let c = ui!(ui, root =>
		<div class="cv-colors" role="group" aria-label={tr!("chrome.color")}>
			<button ref=nofill class="cv-sw cv-none" aria-label={tr!("chrome.no_fill")} title={tr!("chrome.no_fill")}
				on:pointerdown={|_app: &mut A, ev| ev.keep_focus()}
				on:click={move |app: &mut A, _| CanvasView::set_style(app, key, StyleEdit::Fill(None))}>
				<i:slash/>
			</button>
		</div>
	);
	let swatches = Swatch::ALL
		.iter()
		.map(|&s| {
			swatch_button(ui, c.root, &s.label(), Color::Swatch(s), move |app: &mut A| {
				pick_color(app, key, Color::Swatch(s));
			})
		})
		.collect();
	let fills = {
		let (row, opts) = row(ui, root, &tr!("chrome.fill"));
		let buttons = FILLS
			.into_iter()
			.map(|(fill, icon, label)| {
				let label = tr!(label);
				let tip = title(&label, Command::Fill(fill));
				let b = icon_button(ui, opts, icon, &label, &tip, move |app: &mut A| {
					CanvasView::set_style(app, key, StyleEdit::FillStyle(fill));
				});
				ui.add_class(b, "cv-opt");
				b
			})
			.collect();
		(row, buttons)
	};
	let width = {
		let (row, opts) = row(ui, root, &tr!("chrome.width"));
		let buttons = WIDTHS
			.iter()
			.map(|&w| {
				let label = tr!("chrome.width_value", width = w);
				let b = style_button(ui, opts, key, &label, StyleEdit::Width(w));
				ui!(ui, b => <span class="cv-line" style={format!("height:{}px", w.min(6.0))}/>);
				b
			})
			.collect();
		(row, buttons)
	};
	let dash = {
		let (row, opts) = row(ui, root, &tr!("chrome.dash"));
		let buttons = [
			(Dash::Solid, "chrome.solid"),
			(Dash::Dashed, "chrome.dashed"),
			(Dash::Dotted, "chrome.dotted"),
		]
		.iter()
		.map(|&(d, name)| {
			let b = style_button(ui, opts, key, &tr!(name), StyleEdit::Dash(d));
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
		let (row, opts) = row(ui, root, &tr!("chrome.opacity"));
		let buttons = OPACITIES
			.iter()
			.map(|&o| {
				let pct = format!("{}", (o * 100.0).round());
				let label = tr!("chrome.opacity_value", percent = &pct);
				let b = style_button(ui, opts, key, &label, StyleEdit::Opacity(o));
				ui.set_text(b, &pct);
				b
			})
			.collect();
		(row, buttons)
	};
	let size = {
		// "Font", not "Size": ink sizes have that row when both show.
		let (row, opts) = row(ui, root, &tr!("chrome.font"));
		let buttons = SIZES
			.iter()
			.map(|&s| {
				let label = tr!("chrome.font_size_value", size = s);
				let b = style_button(ui, opts, key, &label, StyleEdit::FontSize(s));
				ui.set_text(b, &format!("{s}"));
				b
			})
			.collect();
		(row, buttons)
	};
	let format = {
		let (row, opts) = row(ui, root, &tr!("chrome.text"));
		let mut buttons: Vec<NodeId> = [
			(Align::Start, Icon::AlignLeft, "chrome.align_left"),
			(Align::Center, Icon::AlignCenter, "chrome.align_center"),
			(Align::End, Icon::AlignRight, "chrome.align_right"),
		]
		.into_iter()
		.map(|(a, icon, label)| {
			let label = tr!(label);
			let b = icon_button(ui, opts, icon, &label, &label, move |app: &mut A| {
				CanvasView::set_style(app, key, StyleEdit::Align(a));
			});
			ui.add_class(b, "cv-opt");
			b
		})
		.collect();
		for (icon, label, which) in [
			(Icon::Bold, "chrome.bold", 0_u8),
			(Icon::Italic, "chrome.italic", 1),
			(Icon::Underline, "chrome.underline", 2),
		] {
			let label = tr!(label);
			let b = icon_button(ui, opts, icon, &label, &label, move |app: &mut A| {
				toggle_text(app, key, which);
			});
			ui.add_class(b, "cv-opt");
			buttons.push(b);
		}
		(row, buttons)
	};
	let valign = {
		let (row, opts) = row(ui, root, &tr!("chrome.label"));
		let buttons = VALIGNS
			.into_iter()
			.map(|(v, icon, label)| {
				let label = tr!(label);
				let b = icon_button(ui, opts, icon, &label, &label, move |app: &mut A| {
					CanvasView::set_style(app, key, StyleEdit::VAlign(v));
				});
				ui.add_class(b, "cv-opt");
				b
			})
			.collect();
		(row, buttons)
	};
	let form = {
		let (row, opts) = row(ui, root, &tr!("chrome.shape"));
		let b = ui!(ui, opts =>
			<button class="cv-opt cv-pick" aria-label={tr!("chrome.shape")} title={tr!("chrome.shape")}
				aria-haspopup="menu"
				on:pointerdown={|_app: &mut A, ev| ev.keep_focus()}
				on:click={move |app: &mut A, _| form_menu(app, key)}/>
		)
		.root;
		let icon = Component::mount(Icon::Rect, ui, b);
		let name = ui!(ui, b => <span class="cv-pick-name"/>).root;
		(row, b, icon, name)
	};
	let heads = {
		let (row, opts) = row(ui, root, &tr!("chrome.heads"));
		let buttons = [false, true]
			.into_iter()
			.map(|end| {
				let label = if end {
					tr!("chrome.end_head")
				} else {
					tr!("chrome.start_head")
				};
				let b = text_button(ui, opts, "", &label, move |app: &mut A| heads_menu(app, key, end));
				ui.set_attr(b, "aria-haspopup", "menu");
				ui.add_class(b, "cv-head");
				b
			})
			.collect();
		(row, buttons)
	};
	let route = {
		let (row, opts) = row(ui, root, &tr!("chrome.route"));
		let buttons = [
			(Route::Straight, Icon::Line, "chrome.straight"),
			(Route::Curve, Icon::Curve, "chrome.curved"),
			(Route::Elbow, Icon::Elbow, "chrome.elbow"),
		]
		.into_iter()
		.map(|(route, icon, label)| {
			let label = tr!(label);
			let b = icon_button(ui, opts, icon, &label, &label, move |app: &mut A| {
				CanvasView::set_style(app, key, StyleEdit::Route(route));
			});
			ui.add_class(b, "cv-opt");
			b
		})
		.collect();
		(row, buttons)
	};
	let spline = {
		let (row, opts) = row(ui, root, &tr!("chrome.spline"));
		let buttons =
			[(false, Icon::SplineLine, "chrome.line"), (true, Icon::SplineCubic, "chrome.cubic")]
				.into_iter()
				.map(|(on, icon, label)| {
					let label = tr!(label);
					let b = icon_button(ui, opts, icon, &label, &label, move |app: &mut A| {
						CanvasView::set_style(app, key, StyleEdit::Spline(on));
					});
					ui.add_class(b, "cv-opt");
					b
				})
				.collect();
		(row, buttons)
	};
	let brush = {
		let (row, opts) = row(ui, root, &tr!("chrome.pen"));
		let buttons = BRUSHES
			.iter()
			.map(|&(brush, icon, label)| {
				let label = tr!(label);
				let b = icon_button(ui, opts, icon, &label, &label, move |app: &mut A| {
					CanvasView::set_style(app, key, StyleEdit::Brush(brush));
				});
				ui.add_class(b, "cv-opt");
				b
			})
			.collect();
		(row, buttons)
	};
	let ink = dots(ui, root, key, &tr!("chrome.size"), &INKS, StyleEdit::InkSize);
	let eraser = dots(ui, root, key, &tr!("chrome.eraser"), &ERASERS, StyleEdit::Eraser);
	let erase = {
		let (row, opts) = row(ui, root, &tr!("chrome.erases"));
		let buttons = ERASE_MODES
			.iter()
			.map(|&(mode, text, label)| {
				let b = style_button(ui, opts, key, &tr!(label), StyleEdit::EraseMode(mode));
				ui.set_text(b, &tr!(text));
				ui.add_class(b, "cv-word");
				b
			})
			.collect();
		(row, buttons)
	};
	StylePanel {
		root,
		targets: tabs,
		colors: c.root,
		nofill: c.nofill,
		swatches,
		fills,
		width,
		dash,
		opacity,
		size,
		format,
		valign,
		form,
		heads,
		route,
		spline,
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
			let title = tr!("chrome.dot_size", label = label, size = s);
			let b = style_button(ui, opts, key, &title, edit(s));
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
		app.canvas_event(key, CanvasEvent::Feel(Feel::Selection));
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
		let st = &mut *st;
		let panel = shown(&st.editor, &mut st.chrome).panel;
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

/// Sizes the chrome for the pointer that last pressed (on the canvas or the
/// chrome): fingers and the Pencil get touch-sized targets and a hint
/// without keys (`.cv-touch`), a mouse or trackpad the compact ones, as
/// iPadOS adapts to a connected trackpad.
pub(super) fn pointer<A: 'static>(ui: &mut Ui<A>, inner: &Inner, kind: PointerType) {
	let touch = kind != PointerType::Mouse;
	{
		let mut st = inner.state.borrow_mut();
		if st.chrome.touch == touch {
			return;
		}
		st.chrome.touch = touch;
		// Pick the layout again for the new sizes.
		st.chrome.width = 0.0;
	}
	ui.toggle_class(inner.root, "cv-touch", touch);
	let width = ui.box_size(inner.root).w;
	fit(ui, inner, width);
}

/// Closes the last menu a chrome button opened, if it is open.
fn close_menus<A: 'static>(ui: &mut Ui<A>, inner: &Inner) {
	let last = inner.state.borrow_mut().chrome.menu.take();
	if let Some((_, menu)) = last
		&& menu.is_open(ui)
	{
		menu.close(ui);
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

/// Picks the layout for the view's border-box `width` (window px; see the
/// module docs): as the view resizes (its size observer, `super::resized`)
/// and when the pointer kind changes ([`pointer`]). Nothing to do while the
/// width stays within a px of the last one fitted.
pub(super) fn fit<A: 'static>(ui: &mut Ui<A>, inner: &Inner, width: f32) {
	if inner.chrome.is_none() {
		return;
	}
	if width <= 0.0 || (width - inner.state.borrow().chrome.width).abs() < 1.0 {
		return;
	}
	let touch = inner.state.borrow().chrome.touch;
	let layout = Layout::of(width / ui.current_zoom(inner.root).max(1e-6), touch);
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
		&[(Tool::Line, Icon::Line, "chrome.line")]
	} else {
		&[]
	};
	let item = |&(tool, icon, label): &(Tool, Icon, &str)| {
		let mut item = MenuItem::new(tr!(label))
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
			.map_or_default(|pill| ui.rect(pill).y + ui.rect(pill).h)
	} else {
		0.0
	};
	let handle = Menu::default()
		.label(tr!("chrome.shapes"))
		.class("cv-menu")
		.items(items)
		.invoker(button)
		.open(ui, at.x, bar_top);
	inner.state.borrow_mut().chrome.menu = Some((button, handle));
	// Above the whole bar (not just the button), or below the button when
	// the view has no room above.
	ui.rect(handle.root);
	let stencil_ui::gfx::Size { w: _, h } = ui.box_size(handle.root);
	let above = bar_top - FLYOUT_GAP - h;
	let top = if above >= ceiling + FLYOUT_GAP {
		above
	} else {
		at.y + at.h + FLYOUT_GAP
	};
	stencil_kit::place_at(ui, handle.root, at.x, top);
}

/// Opens the "…" menu: look, paper, tool lock, export. The phone asks the
/// host for its own sheet instead ([`CanvasEvent::More`]).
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
	let (meta, locked, layout, tool, phone) = {
		let st = inner.state.borrow();
		(
			*st.editor.doc().meta(),
			st.editor.tool_locked(),
			st.chrome.layout,
			st.editor.tool(),
			st.phone,
		)
	};
	// The phone shows the choices in the host's sheet.
	if phone {
		let tools = DRAWING
			.into_iter()
			.filter(|&(t, ..)| in_more(t, layout))
			.map(|(tool, icon, label)| (tool, icon, tr!(label)))
			.collect();
		app.canvas_event(
			key,
			CanvasEvent::More(super::MoreFacts {
				tools,
				tool,
				image: layout.narrow(),
				look: meta.look,
				paper: meta.paper,
				locked,
			}),
		);
		return;
	}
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
		items.push(
			item(&tr!(label), Command::Tool(t))
				.lead(icon)
				.radio(tool == t),
		);
	}
	if layout.narrow() {
		items.push(item(&tr!("chrome.insert_image_menu"), Command::InsertImage).lead(Icon::Image));
	}
	items.push(MenuItem::section(tr!("chrome.look")));
	for (look, label) in [
		(Look::Clean, tr!("chrome.clean")),
		(Look::Mono, tr!("chrome.mono")),
		(Look::Sketch, tr!("chrome.sketch")),
	] {
		items.push(
			MenuItem::new(label)
				.radio(meta.look == look)
				.on_click(run(key, Command::Look(look))),
		);
	}
	items.push(MenuItem::section(tr!("chrome.paper")));
	for (paper, label) in [
		(Paper::Dots, tr!("chrome.dots")),
		(Paper::Grid, tr!("chrome.grid")),
		(Paper::Lines, tr!("chrome.lines")),
		(Paper::None, tr!("chrome.blank")),
	] {
		items.push(
			MenuItem::new(label)
				.radio(meta.paper == paper)
				.on_click(run(key, Command::Paper(paper))),
		);
	}
	items.push(MenuItem::separator());
	let mut lock = MenuItem::new(tr!("chrome.keep_tool_after_drawing"))
		.checked(locked)
		.on_click(run(key, Command::ToggleToolLock));
	if let Some(keys) = Command::ToggleToolLock.hint() {
		lock = lock.sub(keys);
	}
	items.push(lock);
	items.push(MenuItem::separator());
	for (export, label) in [
		(Export::Png, tr!("chrome.export_as_png")),
		(Export::Svg, tr!("chrome.export_as_svg")),
		(Export::Canvas, tr!("chrome.export_canvas_file")),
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
		.label(tr!("chrome.canvas"))
		.class("cv-menu")
		.items(items)
		.invoker(chrome.more)
		.open_below(ui, pill);
	inner.state.borrow_mut().chrome.menu = Some((chrome.more, handle));
}

/// The zoom menu's rows: tldraw's zoom menu, each with its keys. As
/// tldraw's (`noClose`), choosing one leaves the menu open, so Zoom in can
/// be pressed again while the readout counts along.
/// `minimap` is whether the minimap shows (`None`: the layout hides it).
fn zoom_items<A: CanvasHost>(
	key: u64,
	can_fit_selection: bool,
	minimap: Option<bool>,
) -> Vec<MenuItem<A>> {
	let item = |label: &str, command: Command| -> MenuItem<A> {
		let mut item = MenuItem::new(label).on_click(run(key, command)).keep_open();
		if let Some(keys) = command.hint() {
			item = item.sub(keys);
		}
		item
	};
	let mut items = vec![
		item(&tr!("chrome.zoom_in"), Command::ZoomIn),
		item(&tr!("chrome.zoom_out"), Command::ZoomOut),
		MenuItem::separator(),
		item(&tr!("chrome.zoom_to_100"), Command::ZoomReset),
		item(&tr!("chrome.zoom_to_fit"), Command::ZoomToFit),
		item(&tr!("chrome.zoom_to_selection"), Command::ZoomToSelection).disabled(!can_fit_selection),
	];
	if let Some(on) = minimap {
		let label = if on {
			tr!("chrome.hide_minimap")
		} else {
			tr!("chrome.show_minimap")
		};
		items.push(MenuItem::separator());
		items.push(MenuItem::new(label).on_click(move |app: &mut A| minimap::toggle(app, key)));
	}
	items
}

/// Opens the zoom menu from the zoom readout, over (or under) the pill.
fn zoom_menu<A: CanvasHost>(app: &mut A, key: u64) {
	let Some(inner) = inner_of(app, key) else {
		return;
	};
	let Some(chrome) = &inner.chrome else {
		return;
	};
	if close_menu(app.ui(), &inner, chrome.zoom) {
		return;
	}
	let (can, minimap) = {
		let st = inner.state.borrow();
		let shows = st.chrome.layout != Layout::Tiny;
		(st.editor.can(Command::ZoomToSelection), shows.then_some(st.minimap.on))
	};
	let ui = app.ui();
	let pill = ui.parent(chrome.zoom).unwrap_or(chrome.zoom);
	let handle = Menu::default()
		.label(tr!("chrome.zoom"))
		.class("cv-menu")
		.items(zoom_items(key, can, minimap))
		.invoker(chrome.zoom)
		.open_below(ui, pill);
	inner.state.borrow_mut().chrome.menu = Some((chrome.zoom, handle));
}

/// Opens the form picker under the style panel's Shape button.
fn form_menu<A: CanvasHost>(app: &mut A, key: u64) {
	let Some(inner) = inner_of(app, key) else {
		return;
	};
	let Some(chrome) = &inner.chrome else {
		return;
	};
	let anchor = chrome.style.form.1;
	if close_menu(app.ui(), &inner, anchor) {
		return;
	}
	let current = inner.state.borrow().editor.inspect().form;
	let items = FORMS.iter().map(|&(form, icon, name)| {
		MenuItem::new(tr!(name))
			.lead(icon)
			.radio(current == Some(form))
			.on_click(move |app: &mut A| {
				CanvasView::set_style(app, key, StyleEdit::Form(form));
			})
	});
	let handle = Menu::default()
		.label(tr!("chrome.shape"))
		.class("cv-menu")
		.items(items)
		.invoker(anchor)
		.open_below(app.ui(), anchor);
	inner.state.borrow_mut().chrome.menu = Some((anchor, handle));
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
		MenuItem::new(tr!(name))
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
		.label(if end {
			tr!("chrome.end_head")
		} else {
			tr!("chrome.start_head")
		})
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

/// Whether the canvas has shapes but none of them is in view: tldraw's
/// "Back to content" moment. `hits` is scratch.
fn lost(editor: &Editor, hits: &mut Vec<Id>) -> bool {
	let doc = editor.doc();
	let size = editor.view();
	let Some(content) = doc.content() else {
		return false;
	};
	if size.x <= 0.0 || size.y <= 0.0 {
		return false;
	}
	let view = editor.camera().visible(size);
	if !content.touches(&view) {
		return true;
	}
	// Only the part of the view the content reaches can hold a shape.
	let (lo, hi) = (content.origin().max(view.origin()), content.max().min(view.max()));
	hits.clear();
	doc.query(DRect::from_origin_size(lo, DSize::from(hi - lo)), hits);
	hits.is_empty()
}

/// What the chrome should show for `editor`.
fn shown(editor: &Editor, local: &mut Local) -> Shown {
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
		lost: lost(editor, &mut local.hits),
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
		let st = &mut *st;
		let shown = shown(&st.editor, &mut st.chrome);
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
		ui.set_attr(chrome.shapes.0, "title", tr!("chrome.shapes_heading", name = tr!(icon.2)));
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
	ui.set_text(chrome.zoom, &tr!("chrome.zoom_percent", percent = shown.zoom));
	ui.set_attr(chrome.back, "hidden", !shown.lost);
	// The Style button wears the color the swatches would set.
	let color = shown
		.inspect
		.color
		.filter(|_| shown.panel && !shown.erasing);
	ui.set_attr(chrome.dot, "hidden", color.is_none());
	if let Some(color) = color {
		ui.set_style(chrome.dot, format!("background:{}", light_dark(color)));
	}
	// The phone styles in the host's sheet, never in the popover.
	let phone = inner.state.borrow().phone;
	let open = !phone && shown.panel && (!shown.layout.narrow() || shown.styling);
	sync_style(ui, &chrome.style, &shown, open);
	if let Some(sheet) = inner.sheet.borrow().as_ref() {
		sync_style(ui, sheet, &shown, shown.panel);
	}
}

/// Style panel `p` for `shown`, `open` or hidden.
fn sync_style<A: 'static>(ui: &mut Ui<A>, p: &StylePanel, shown: &Shown, open: bool) {
	ui.set_attr(p.root, "hidden", !open);
	if !open {
		return;
	}
	let i = &shown.inspect;
	// The eraser's panel is its own: size and mode, whatever is selected.
	let has = if shown.erasing { Has::default() } else { i.has };
	let Has { stroke, fill, text, ink, brush, heads, route, spline, label, form } = has;
	let colored = stroke || fill || text || ink || heads;
	let show = |ui: &mut Ui<A>, node: NodeId, on: bool| ui.set_attr(node, "hidden", !on);
	show(ui, p.targets.root, fill);
	show(ui, p.colors, colored);
	show(ui, p.fills.0, fill);
	show(ui, p.width.0, stroke);
	show(ui, p.dash.0, stroke);
	show(ui, p.opacity.0, !shown.erasing);
	show(ui, p.size.0, text);
	show(ui, p.format.0, text);
	show(ui, p.valign.0, label);
	show(ui, p.form.0, form);
	show(ui, p.heads.0, heads);
	show(ui, p.route.0, route);
	show(ui, p.spline.0, spline);
	show(ui, p.brush.0, brush);
	show(ui, p.ink.0, ink);
	show(ui, p.eraser.0, shown.erasing);
	show(ui, p.erase.0, shown.erasing);
	let fill_target = shown.target == Target::Fill;
	p.targets
		.set_value(ui, if fill_target { "fill" } else { "stroke" });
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
	for (&(f, ..), &node) in FILLS.iter().zip(&p.fills.1) {
		mark(ui, node, i.fill_style == Some(f));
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
	for (&(v, ..), &node) in VALIGNS.iter().zip(&p.valign.1) {
		mark(ui, node, i.valign == Some(v));
	}
	if form {
		let (icon, name) = FORMS
			.iter()
			.find(|&&(f, ..)| i.form == Some(f))
			.map_or((Icon::Minus, "chrome.mixed"), |&(_, icon, name)| (icon, name));
		p.form.2.show(ui, icon);
		let name = tr!(name);
		ui.set_text(p.form.3, &name);
		ui.set_attr(p.form.1, "title", tr!("chrome.shape_heading", name = name));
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
	for (on, &node) in [false, true].into_iter().zip(&p.spline.1) {
		mark(ui, node, i.spline == Some(on));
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
		let local = &mut Local::default();
		let idle = shown(&editor, local);
		assert!(!idle.panel, "nothing to style with the select tool and no selection");
		assert_eq!(idle.zoom, 100);
		let mut editor = editor;
		editor.run(Command::Tool(Tool::Draw));
		let draw = shown(&editor, local);
		assert!(draw.panel && draw.inspect.has.ink, "pens show their sizes");
		assert!(draw.inspect.has.brush && draw.inspect.brush == Some(Brush::Pen), "and brushes");
		editor.run(Command::Tool(Tool::Highlight));
		let marker = shown(&editor, local);
		assert!(marker.inspect.has.ink && !marker.inspect.has.brush, "the highlighter has none");
		editor.run(Command::Tool(Tool::Eraser));
		let erase = shown(&editor, local);
		assert!(erase.panel && erase.erasing);
		assert_eq!(erase.inspect.has, Has::default(), "only the eraser's own rows");
	}

	#[test]
	fn swatches_target_the_stroke_unless_fills_apply() {
		let mut editor = Editor::new(Snapshot::default(), 1);
		let local = &mut Local { target: Target::Fill, ..Local::default() };
		editor.run(Command::Tool(Tool::Highlight));
		assert_eq!(shown(&editor, local).target, Target::Stroke, "the highlighter has no fill");
		editor.run(Command::Tool(Tool::Geo(Form::Rect)));
		assert_eq!(shown(&editor, local).target, Target::Fill);
	}
}
