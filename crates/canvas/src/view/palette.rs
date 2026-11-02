//! The Apple Pencil palette (a squeeze, or a double tap for people who
//! prefer it), as iPadOS draws it: a dark arc band curving around the
//! Pencil's tip. From its lower end: Undo and Redo, the instruments drawn as
//! real tools standing in the band (eraser, pen, highlighter, lasso, laser
//! pointer; the active one raised past its rim on a spring, the pens' tips
//! in their live ink), the color ring (the colors flyout: the 16 slots,
//! a spectrum and recent custom colors) and "…" (the active instrument's
//! options, which a tap on the active instrument opens too, beside it, as
//! on iPadOS: the pen's types and sizes, the highlighter's sizes, the
//! eraser's mode and sizes).
//!
//! The band stays a dark tray in both themes, as on iPadOS: the tools are
//! illustrated objects whose highlights read on a dark ground, and the tray
//! keeps its look whatever the paper. The flyouts are the house glass and
//! follow the theme.
//!
//! It opens around the Pencil's hover point, turned (up, down, right, left)
//! to stay inside the canvas, else shifted, and scaled down in views too
//! small for it. It stays open while instruments change (as on iPadOS) and
//! closes on input outside it ([`Ui::light_dismiss`]: the pen touching the
//! canvas, a press, scroll or pinch elsewhere; presses on its band, between
//! the buttons, are its own), on Esc (an open flyout first) and when the
//! canvas loses focus.

use std::f64::consts::PI;

use glam::DVec2;
use stencil_color::{Rgba, Rgba8};
use stencil_gfx as gfx;
use stencil_icons::Icon;
use stencil_ui::{Component, Event, Key, NodeId, PaintCx, Painted, Ui, css::Property as P, ui};

use super::{
	CanvasHost, CanvasView, Inner,
	chrome::{BRUSHES, ERASERS, INKS, dots, mark, same, swatch_button, title},
	inner_of,
	textedit::light_dark,
};
use crate::{
	editor::{Command, EraseMode, StyleEdit, Tool},
	ink::Brush,
	model::{Color, Swatch},
};

/// The band's center-line radius, design px.
const RADIUS: f64 = 176.0;
/// The band's thickness, design px.
const BAND: f64 = 54.0;
/// Degrees between neighboring slots.
const STEP: f64 = 15.6;
/// The first slot's angle, degrees clockwise from straight up.
const START: f64 = -72.0;
/// The round buttons' diameter, design px.
const BUTTON: f64 = 38.0;
/// An instrument's clip: width and length out from its base, design px
/// (`canvas.css` `.cv-pal-tool`). Its illustration (28×72, tip up) shows 44
/// px above the base, inside the band; the active one rises 22 more, its
/// tip about 12 past the band's outer edge.
const TOOL: DVec2 = DVec2::new(28.0, 72.0);
/// Where instruments stand: the band's inner edge, design px from the
/// center.
const BASE: f64 = RADIUS - BAND / 2.0;
/// Room kept to the canvas edges, view px.
const MARGIN: f64 = 8.0;
/// Room between a flyout and the band, design px.
const GAP: f64 = 8.0;
/// How far the band's node reaches past the palette's box on every side, so
/// its drop shadow is not cut off (`canvas.css` `.cv-pal-band` `inset`).
const SHADOW: f64 = 40.0;
/// Custom colors remembered.
const RECENT: usize = 6;
/// Hue steps around the color ring.
const HUES: u16 = 60;
/// Lightness at the spectrum's top and bottom edges (its middle is the pure
/// hue; `canvas.css` paints the same ramp).
const LIGHT: [f32; 2] = [0.92, 0.08];
/// Turns the palette tries, in order: (degrees clockwise, slot direction).
/// Up first; down mirrored so Undo stays left; right and left with Undo
/// lowest.
const TURNS: [(f64, f64); 4] = [(0.0, 1.0), (180.0, -1.0), (90.0, -1.0), (-90.0, 1.0)];

/// What sits along the arc.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
	/// Undo.
	Undo,
	/// Redo.
	Redo,
	/// An instrument.
	Tool(Tool),
	/// The color ring.
	Color,
	/// The instrument's options.
	More,
}

/// The slots from the arc's lower end.
const SLOTS: [Slot; 9] = [
	Slot::Undo,
	Slot::Redo,
	Slot::Tool(Tool::Eraser),
	Slot::Tool(Tool::Draw),
	Slot::Tool(Tool::Highlight),
	Slot::Tool(Tool::Lasso),
	Slot::Tool(Tool::Laser),
	Slot::Color,
	Slot::More,
];

/// The color ring's slot.
const COLOR_SLOT: usize = 7;
/// The "…" slot.
const MORE_SLOT: usize = 8;

/// An instrument's illustration and name.
const fn instrument(tool: Tool) -> (Icon, &'static str) {
	match tool {
		Tool::Eraser => (Icon::InstEraser, "Eraser"),
		Tool::Highlight => (Icon::InstMarker, "Highlighter"),
		Tool::Lasso => (Icon::InstLasso, "Lasso"),
		Tool::Laser => (Icon::InstLaser, "Laser pointer"),
		_ => (Icon::InstPen, "Pen"),
	}
}

/// What the palette keeps between openings.
#[derive(Debug, Default)]
pub(super) struct Local {
	/// The open palette.
	open:             Option<Palette>,
	/// Where the latest Pencil gesture hovered, view px.
	pub(super) hover: Option<DVec2>,
	/// Custom colors picked, newest first.
	recent:           Vec<Rgba8>,
	/// The spectrum point last picked: hue (degrees), lightness.
	field:            Option<[f32; 2]>,
	/// A custom color being dragged out on the spectrum (shown, not yet set).
	preview:          Option<Rgba8>,
}

/// An open palette's nodes and placement.
#[derive(Debug)]
struct Palette {
	/// `.cv-pal`.
	root:  NodeId,
	/// Where it sits.
	arc:   Placement,
	/// The root's top-left corner, view px.
	lo:    DVec2,
	/// The Pencil's point it opened around, view px.
	pen:   DVec2,
	/// The arc's buttons in slot order (keyboard order).
	items: Vec<NodeId>,
	/// Undo.
	undo:  NodeId,
	/// Redo.
	redo:  NodeId,
	/// Instrument buttons and their illustrations.
	tools: Vec<(Tool, NodeId, NodeId)>,
	/// The color ring button.
	color: NodeId,
	/// The ring's center: the current color.
	dot:   NodeId,
	/// "…".
	more:  NodeId,
	/// The open flyout and the button it was opened from (its slot).
	fly:   Option<(Fly, usize)>,
	/// What it shows; `None` forces a refresh.
	shown: Option<Shown>,
}

/// Where an open palette sits.
#[derive(Clone, Copy, Debug)]
struct Placement {
	/// The band's center (the pen point unless shifted), view px.
	center: DVec2,
	/// Degrees the arc is turned clockwise from opening upward.
	spin:   f64,
	/// 1 when slots run clockwise, -1 when mirrored.
	turn:   f64,
	/// View px per design px.
	scale:  f64,
}

impl Placement {
	/// Slot `i`'s angle, degrees clockwise from up.
	const fn angle(self, i: usize) -> f64 {
		self.spin + self.turn * (START + STEP * i as f64)
	}
}

/// An open flyout.
#[derive(Debug)]
enum Fly {
	/// The colors.
	Colors(Colors),
	/// The instrument's options.
	Options(ToolOptions),
}

impl Fly {
	/// `.cv-pal-fly`.
	const fn root(&self) -> NodeId {
		match self {
			Self::Colors(c) => c.root,
			Self::Options(o) => o.root,
		}
	}
}

/// The colors flyout's nodes.
#[derive(Debug)]
struct Colors {
	/// `.cv-pal-fly`.
	root:     NodeId,
	/// The 16 slots.
	swatches: Vec<NodeId>,
	/// The spectrum.
	field:    NodeId,
	/// Its knob.
	knob:     NodeId,
	/// The recent colors row.
	recent:   NodeId,
	/// Its chips' parent.
	chips:    NodeId,
	/// The chips shown, newest first.
	shown:    Vec<(Rgba8, NodeId)>,
}

/// The options flyout's nodes.
#[derive(Debug)]
struct ToolOptions {
	/// `.cv-pal-fly`.
	root:    NodeId,
	/// The instrument it was built for.
	tool:    Tool,
	/// Size presets.
	sizes:   Vec<(f32, NodeId)>,
	/// Erase modes (the eraser's).
	modes:   Vec<(EraseMode, NodeId)>,
	/// Pen types (the pen's).
	brushes: Vec<(Brush, NodeId)>,
}

/// The facts the palette shows.
#[derive(Clone, Debug, PartialEq)]
struct Shown {
	/// The tool.
	tool:   Tool,
	/// Undo is possible.
	undo:   bool,
	/// Redo is possible.
	redo:   bool,
	/// The pen's ink as shown.
	ink:    Color,
	/// The highlighter's as shown.
	marker: Color,
	/// The color the ring and the swatches mark.
	color:  Color,
	/// The active pen's diameter.
	size:   f32,
	/// The pen's type.
	brush:  Brush,
	/// The eraser's diameter.
	eraser: f32,
	/// What the eraser removes.
	erase:  EraseMode,
	/// The spectrum knob, when it marks the color.
	knob:   Option<[f32; 2]>,
	/// The flyout open, if any (0 colors, 1 options), the instrument it is
	/// for and the slot of the button that opened it.
	fly:    Option<(u8, Tool, usize)>,
}

/// The unit vector `deg` clockwise from up (y down).
fn dir(deg: f64) -> DVec2 {
	let a = deg.to_radians();
	DVec2::new(a.sin(), -a.cos())
}

/// The design-px box around the center an arc turned `spin` with slot
/// direction `turn` covers: the band with its caps and the instruments'
/// clips.
fn bounds(spin: f64, turn: f64) -> (DVec2, DVec2) {
	let arc = Placement { center: DVec2::ZERO, spin, turn, scale: 1.0 };
	let mut lo = DVec2::splat(f64::MAX);
	let mut hi = DVec2::splat(f64::MIN);
	let mut add = |p: DVec2| {
		lo = lo.min(p);
		hi = hi.max(p);
	};
	let (first, last) = (arc.angle(0), arc.angle(SLOTS.len() - 1));
	for k in 0..=64 {
		let a = first + (last - first) * f64::from(k) / 64.0;
		add(dir(a) * (RADIUS - BAND / 2.0));
		add(dir(a) * (RADIUS + BAND / 2.0));
	}
	for a in [first, last] {
		let end = dir(a) * RADIUS;
		add(end - BAND / 2.0);
		add(end + BAND / 2.0);
	}
	for (i, slot) in SLOTS.iter().enumerate() {
		if matches!(slot, Slot::Tool(_)) {
			let a = arc.angle(i);
			let side = dir(a + 90.0) * (TOOL.x / 2.0);
			let top = dir(a) * (BASE + TOOL.y);
			add(top + side);
			add(top - side);
		}
	}
	(lo, hi)
}

/// How far the box `lo`..`hi` (view px) reaches past the view's margins.
fn overflow(lo: DVec2, hi: DVec2, view: DVec2) -> DVec2 {
	let under = (DVec2::splat(MARGIN) - lo).max(DVec2::ZERO);
	let over = (hi - (view - MARGIN)).max(DVec2::ZERO);
	under + over
}

/// Places the palette around view point `at` in a view of `view` px whose
/// chrome draws `zoom` view px per CSS px: the first turn that fits, else
/// the one reaching out least, scaled down to fit the view and shifted into
/// it. The arc and its box's top-left corner and size, view px.
fn place(at: DVec2, view: DVec2, zoom: f64) -> (Placement, DVec2, DVec2) {
	let fits = TURNS.iter().find_map(|&(spin, turn)| {
		let (lo, hi) = bounds(spin, turn);
		let o = overflow(at + lo * zoom, at + hi * zoom, view);
		(o == DVec2::ZERO).then_some((spin, turn, lo, hi))
	});
	let (spin, turn, lo, hi) = fits.unwrap_or_else(|| {
		let reach = |&(spin, turn): &(f64, f64)| {
			let (lo, hi) = bounds(spin, turn);
			let o = overflow(at + lo * zoom, at + hi * zoom, view);
			o.x + o.y
		};
		let &(spin, turn) = TURNS
			.iter()
			.min_by(|a, b| reach(a).total_cmp(&reach(b)))
			.unwrap_or(&TURNS[0]);
		let (lo, hi) = bounds(spin, turn);
		(spin, turn, lo, hi)
	});
	let room = (view - 2.0 * MARGIN).max(DVec2::ONE);
	let fit = (room / ((hi - lo) * zoom)).min_element().min(1.0);
	let scale = zoom * fit;
	let size = (hi - lo) * scale;
	let mut corner = at + lo * scale;
	let under = (DVec2::splat(MARGIN) - corner).max(DVec2::ZERO);
	let over = (corner + size - (view - MARGIN)).max(DVec2::ZERO);
	corner += under - over;
	let center = corner - lo * scale;
	(Placement { center, spin, turn, scale }, corner, size)
}

/// An sRGB color at hue `h` (degrees), saturation `s` and lightness `l`.
fn hsl(h: f32, s: f32, l: f32) -> Rgba8 {
	let h = h.rem_euclid(360.0) / 60.0;
	let c = s * (1.0 - (2.0 * l - 1.0).abs());
	let x = c * (1.0 - (h % 2.0 - 1.0).abs());
	let (r, g, b) = match h as u8 {
		0 => (c, x, 0.0),
		1 => (x, c, 0.0),
		2 => (0.0, c, x),
		3 => (0.0, x, c),
		4 => (x, 0.0, c),
		_ => (c, 0.0, x),
	};
	let m = l - c / 2.0;
	let byte = |v: f32| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u8;
	Rgba8([byte(r), byte(g), byte(b), 255])
}

/// The spectrum point `[hue, lightness]` at fraction `(fx, fy)` of its box.
const fn field_at(fx: f32, fy: f32) -> [f32; 2] {
	let fy = fy.clamp(0.0, 1.0);
	[fx.clamp(0.0, 1.0) * 360.0, LIGHT[0] + (LIGHT[1] - LIGHT[0]) * fy]
}

/// `color` as CSS `#rrggbb`.
fn hex(Rgba8([r, g, b, _]): Rgba8) -> String {
	format!("#{r:02x}{g:02x}{b:02x}")
}

/// Appends an arc of radius `r` around `c` from screen angle `a0` to `a1`
/// (radians, clockwise from +x as y points down) as cubics, moving to its
/// start when `first`, else drawing a line there.
fn arc_to(pb: &mut gfx::PathBuilder, c: DVec2, r: f64, a0: f64, a1: f64, first: bool) {
	let at = |a: f64| c + DVec2::new(a.cos(), a.sin()) * r;
	let p = at(a0);
	if first {
		pb.move_to(p.x as f32, p.y as f32);
	} else {
		pb.line_to(p.x as f32, p.y as f32);
	}
	let n = ((a1 - a0).abs() / (PI / 2.0)).ceil().max(1.0);
	let d = (a1 - a0) / n;
	let k = 4.0 / 3.0 * (d / 4.0).tan() * r;
	for i in 0..n as usize {
		let s = a0 + d * i as f64;
		let (p0, p3) = (at(s), at(s + d));
		let t0 = DVec2::new(-s.sin(), s.cos()) * k;
		let t1 = DVec2::new(-(s + d).sin(), (s + d).cos()) * k;
		let (p1, p2) = (p0 + t0, p3 - t1);
		pb.cubic_to(p1.x as f32, p1.y as f32, p2.x as f32, p2.y as f32, p3.x as f32, p3.y as f32);
	}
}

/// The band's painter: the arc with round caps around `center` (design px
/// in a palette box `width` design px wide; the node reaches [`SHADOW`]
/// past it) from slot angle `lo` to `hi` (degrees clockwise from up), filled
/// with the node's `color` and edged with its `--cv-pal-rim`; CSS adds the
/// shadow.
struct Band {
	/// The arc's center, design px.
	center: DVec2,
	/// The first slot's angle, degrees clockwise from up.
	lo:     f64,
	/// The last slot's angle.
	hi:     f64,
	/// The palette box's width, design px.
	width:  f64,
}

impl Painted for Band {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let Self { center, lo, hi, width } = *self;
		let s = f64::from(cx.content.w) / (width + 2.0 * SHADOW);
		let corner = DVec2::new(f64::from(cx.content.x), f64::from(cx.content.y));
		let c = corner + (center + SHADOW) * s;
		let (a0, a1) = ((lo - 90.0).to_radians(), (hi - 90.0).to_radians());
		let end = |a: f64| c + DVec2::new(a.cos(), a.sin()) * RADIUS * s;
		let half = BAND / 2.0 * s;
		let mut pb = gfx::PathBuilder::new();
		arc_to(&mut pb, c, RADIUS * s + half, a0, a1, true);
		arc_to(&mut pb, end(a1), half, a1, a1 + PI, false);
		arc_to(&mut pb, c, RADIUS * s - half, a1, a0, false);
		arc_to(&mut pb, end(a0), half, a0 + PI, a0 + 2.0 * PI, false);
		pb.close();
		let Some(path) = pb.finish() else {
			return;
		};
		let fill = gfx::Paint::Solid(cx.style.color(P::Color));
		let id = glam::Affine2::IDENTITY;
		cx.scene.fill_path(&path, gfx::FillRule::NonZero, id, &fill);
		if let Some(rim) = cx.style.var_color("--cv-pal-rim") {
			let stroke = gfx::StrokeStyle { width: 1.0, ..gfx::StrokeStyle::default() };
			cx.scene
				.stroke_path(&path, &stroke, id, &gfx::Paint::Solid(rim));
		}
	}

	/// Never culled: the rim's stroke may reach past the box.
	fn ink(&self, _border_box: gfx::Rect) -> Option<gfx::Rect> {
		None
	}
}

/// The band's center line as an SVG path (design px): the arc of radius
/// [`RADIUS`] around `center` from slot angle `lo` to `hi` (degrees
/// clockwise from up). Stroked [`BAND`] wide with round caps (invisibly) it
/// covers the band, so presses between the buttons land in the palette.
fn band_line(center: DVec2, lo: f64, hi: f64) -> String {
	let (a, b) = (center + dir(lo) * RADIUS, center + dir(hi) * RADIUS);
	let large = u8::from(hi - lo > 180.0);
	format!("M{:.2} {:.2}A{RADIUS} {RADIUS} 0 {large} 1 {:.2} {:.2}", a.x, a.y, b.x, b.y)
}

/// The color ring: a hue wheel around the node's edge in iPadOS's order
/// (yellow at the top, hue decreasing clockwise: red right, blue at the
/// bottom, green left), softened as there.
struct Ring;

impl Painted for Ring {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let r = cx.content;
		let c = DVec2::new(f64::from(r.x + r.w / 2.0), f64::from(r.y + r.h / 2.0));
		let width = f64::from(r.w) * 0.105;
		let radius = f64::from(r.w) / 2.0 - width / 2.0;
		let step = 2.0 * PI / f64::from(HUES);
		let stroke = gfx::StrokeStyle {
			width: width as f32,
			cap: gfx::LineCap::Butt,
			..gfx::StrokeStyle::default()
		};
		for i in 0..HUES {
			let a = f64::from(i) * step - PI / 2.0;
			let mut pb = gfx::PathBuilder::new();
			// A hair past the next part, so no seams show.
			arc_to(&mut pb, c, radius, a, a + step * 1.15, true);
			let Some(path) = pb.finish() else {
				continue;
			};
			let hue = 60.0 - f32::from(i) * 360.0 / f32::from(HUES);
			let paint = gfx::Paint::Solid(Rgba::from(hsl(hue, 0.67, 0.6)));
			cx.scene
				.stroke_path(&path, &stroke, glam::Affine2::IDENTITY, &paint);
		}
	}
}

/// Opens the palette around view point `at` (or where the Pencil hovered),
/// replacing an open one.
pub(super) fn open<A: CanvasHost>(ui: &mut Ui<A>, inner: &Inner, at: DVec2) {
	remove(ui, inner);
	let key = inner.key;
	let (at, view) = {
		let mut st = inner.state.borrow_mut();
		(st.palette.hover.take().unwrap_or(at), st.size)
	};
	let zoom = f64::from(ui.current_zoom(inner.root)).max(1e-6);
	let (arc, lo, size) = place(at, view, zoom);
	let design = size / arc.scale;
	let center = (arc.center - lo) / arc.scale;
	let origin = (at - lo) / arc.scale;
	let fit = arc.scale / zoom;
	// Scaled down only when the view is too small for it.
	let zoom_css = if fit < 0.999 {
		format!(";zoom:{fit:.4}")
	} else {
		String::new()
	};
	let style = format!(
		"left:{:.2}px;top:{:.2}px;width:{:.2}px;height:{:.2}px;transform-origin:{:.2}px \
		 {:.2}px{zoom_css}",
		lo.x / arc.scale,
		lo.y / arc.scale,
		design.x,
		design.y,
		origin.x,
		origin.y,
	);
	let (first, last) = (arc.angle(0), arc.angle(SLOTS.len() - 1));
	let (from, to) = (first.min(last), first.max(last));
	let r = ui!(ui, inner.root =>
		<div class="cv-pal" role="dialog" aria-label="Pencil palette" style={style}
			on:keydown={move |app: &mut A, ev| arc_key(app, key, ev)}
			on:keyup={|app: &mut A, ev| own_space(app, ev)}>
			<div ref=band class="cv-pal-band" aria-hidden="true"/>
			<svg class="cv-pal-hit" aria-hidden="true" width={format!("{:.2}", design.x)}
				height={format!("{:.2}", design.y)}
				viewBox={format!("0 0 {:.2} {:.2}", design.x, design.y)}
				on:pointerdown={|_app: &mut A, ev| { ev.prevent(); ev.stop(); }}>
				<path d={band_line(center, from, to)} fill="none" stroke="transparent"
					stroke-width={format!("{BAND}")} stroke-linecap="round"/>
			</svg>
			<div ref=bar class="cv-pal-arc" role="toolbar" aria-label="Pencil tools"/>
		</div>
	);
	ui.set_painted(r.band, Band { center, lo: from, hi: to, width: design.x });
	let root = r.root;
	ui.light_dismiss(root, None, move |app: &mut A| {
		let Some(inner) = inner_of(app, key) else {
			return;
		};
		let open = inner.state.borrow().palette.open.as_ref().map(|p| p.root);
		if open == Some(root) {
			close(app.ui(), &inner);
		}
	});
	let at_slot = |i: usize, radius: f64| center + dir(arc.angle(i)) * radius;
	let mut items = Vec::with_capacity(SLOTS.len());
	let mut tools = Vec::new();
	let (mut undo, mut redo, mut color, mut dot, mut more) = Default::default();
	for (i, &slot) in SLOTS.iter().enumerate() {
		let p = at_slot(i, RADIUS) - BUTTON / 2.0;
		let spot = format!("left:{:.2}px;top:{:.2}px;--i:{i}", p.x, p.y);
		match slot {
			Slot::Undo | Slot::Redo => {
				let (icon, label, command) = if slot == Slot::Undo {
					(Icon::Undo, "Undo", Command::Undo)
				} else {
					(Icon::Redo, "Redo", Command::Redo)
				};
				let b = round_button(ui, r.bar, label, &title(label, command), &spot, move |app| {
					CanvasView::run(app, key, command);
				});
				Component::mount(icon, ui, b);
				if slot == Slot::Undo {
					undo = b;
				} else {
					redo = b;
				}
				items.push(b);
			},
			Slot::Tool(tool) => {
				let (icon, label) = instrument(tool);
				let a = arc.angle(i);
				let mid = at_slot(i, BASE + TOOL.y / 2.0) - TOOL / 2.0;
				let spot = format!(
					"left:{:.2}px;top:{:.2}px;transform:rotate({a:.2}deg);--i:{i}",
					mid.x, mid.y
				);
				let b = ui!(ui, r.bar =>
					<button class="cv-pal-tool" aria-label={label.to_owned()}
						title={title(label, Command::Tool(tool))} style={spot}
						on:pointerdown={|_app: &mut A, ev| ev.keep_focus()}
						on:click={move |app: &mut A, _| choose(app, key, tool, i)}>
						<span ref=pop class="cv-pal-pop"/>
					</button>
				);
				let body = Component::mount(icon, ui, b.pop).root;
				ui.add_class(body, "cv-pal-body");
				tools.push((tool, b.root, body));
				items.push(b.root);
			},
			Slot::Color => {
				let b = round_button(ui, r.bar, "Colors", "Colors", &spot, move |app| {
					toggle(app, key, true, COLOR_SLOT);
				});
				ui.add_class(b, "cv-pal-color");
				ui.set_attr(b, "aria-haspopup", "dialog");
				let ring = ui!(ui, b =>
					<span class="cv-pal-ring" aria-hidden="true"><span ref=dot class="cv-pal-dot"/></span>
				);
				ui.set_painted(ring.root, Ring);
				color = b;
				dot = ring.dot;
				items.push(b);
			},
			Slot::More => {
				let b = round_button(ui, r.bar, "Options", "Options", &spot, move |app| {
					toggle(app, key, false, MORE_SLOT);
				});
				ui.set_attr(b, "aria-haspopup", "dialog");
				Component::mount(Icon::More, ui, b);
				more = b;
				items.push(b);
			},
		}
	}
	inner.state.borrow_mut().palette.open = Some(Palette {
		root: r.root,
		arc,
		lo,
		pen: at,
		items,
		undo,
		redo,
		tools,
		color,
		dot,
		more,
		fly: None,
		shown: None,
	});
	sync(ui, inner);
}

/// A round button on the band.
fn round_button<A: CanvasHost>(
	ui: &mut Ui<A>,
	parent: NodeId,
	label: &str,
	title: &str,
	place: &str,
	action: impl Fn(&mut A) + 'static,
) -> NodeId {
	ui!(ui, parent =>
		<button class="cv-pal-btn" aria-label={label.to_owned()} title={title.to_owned()}
			style={place.to_owned()}
			on:pointerdown={|_app: &mut A, ev| ev.keep_focus()}
			on:click={move |app: &mut A, _| action(app)}/>
	)
	.root
}

/// Whether the palette is open.
#[cfg(test)]
pub(super) fn is_open(inner: &Inner) -> bool {
	inner.state.borrow().palette.open.is_some()
}

/// Closes the palette with a quick fade; whether it was open. Focus inside
/// it goes back to the canvas.
pub(super) fn close<A: CanvasHost>(ui: &mut Ui<A>, inner: &Inner) -> bool {
	let Some(p) = inner.state.borrow_mut().palette.open.take() else {
		return false;
	};
	inner.state.borrow_mut().palette.preview = None;
	if ui
		.focused()
		.is_some_and(|f| f == p.root || ui.ancestors(f).any(|a| a == p.root))
	{
		ui.focus(inner.surface);
	}
	ui.add_class(p.root, "out");
	let root = p.root;
	ui.after(140.0, move |app: &mut A| app.ui().remove(root));
	true
}

/// Removes the palette at once (unmounting, reopening).
pub(super) fn remove<A: 'static>(ui: &mut Ui<A>, inner: &Inner) {
	let open = inner.state.borrow_mut().palette.open.take();
	if let Some(p) = open {
		ui.remove(p.root);
	}
}

/// Esc: closes the open flyout, else the palette; whether it did.
pub(super) fn escape<A: CanvasHost>(ui: &mut Ui<A>, inner: &Inner) -> bool {
	if close_fly(ui, inner, true) {
		return true;
	}
	close(ui, inner)
}

/// Chooses instrument `tool` (in slot `slot`); the palette stays open (as on
/// iPadOS) until the pen touches the canvas. A tap on the instrument already
/// chosen opens (or closes) its options beside it, as on iPadOS.
fn choose<A: CanvasHost>(app: &mut A, key: u64, tool: Tool, slot: usize) {
	let active = app.canvas(key).is_some_and(|v| v.editor().tool() == tool);
	if active {
		toggle(app, key, false, slot);
	} else {
		CanvasView::run(app, key, Command::Tool(tool));
	}
}

/// Applies `color` to the active instrument: the highlighter's marker while
/// it is active, else the pen's ink (and a selection's color); the eraser
/// and the laser hand over to the pen first.
fn pick<A: CanvasHost>(app: &mut A, key: u64, color: Color) {
	let tool = app.canvas(key).map(|v| v.editor().tool());
	if matches!(tool, Some(Tool::Eraser | Tool::Laser)) {
		CanvasView::run(app, key, Command::Tool(Tool::Draw));
	}
	CanvasView::set_style(app, key, StyleEdit::Color(color));
}

/// Opens (or closes) the colors (`colors`) or options flyout from the
/// button in slot `slot` (the ring, "…" or the active instrument), beside
/// it. Either way to the options toggles the same flyout.
fn toggle<A: CanvasHost>(app: &mut A, key: u64, colors: bool, slot: usize) {
	let Some(inner) = inner_of(app, key) else {
		return;
	};
	let ui = app.ui();
	let (same, opener, tool) = {
		let st = inner.state.borrow();
		let Some(p) = &st.palette.open else {
			return;
		};
		let same = match &p.fly {
			Some((Fly::Colors(_), _)) => colors,
			Some((Fly::Options(_), _)) => !colors,
			None => false,
		};
		(same, p.items[slot], st.editor.tool())
	};
	if !colors && !has_options(tool) {
		return;
	}
	let keyboard = ui.focused() == Some(opener);
	close_fly(ui, &inner, false);
	if same {
		return;
	}
	let (fly, first) = if colors {
		let mut c = colors_fly(ui, &inner);
		let recent = inner.state.borrow().palette.recent.clone();
		fill_recent(ui, key, &mut c, &recent);
		let first = c.swatches[0];
		(Fly::Colors(c), first)
	} else {
		let o = options_fly(ui, &inner, tool);
		let first = o
			.modes
			.first()
			.map(|m| m.1)
			.or_else(|| o.sizes.first().map(|s| s.1))
			.unwrap_or(o.root);
		(Fly::Options(o), first)
	};
	let root = fly.root();
	{
		let mut st = inner.state.borrow_mut();
		if let Some(p) = st.palette.open.as_mut() {
			p.fly = Some((fly, slot));
			p.shown = None;
		}
	}
	place_fly(ui, &inner, root, slot);
	sync(ui, &inner);
	if keyboard {
		ui.focus(first);
	}
}

/// Closes the open flyout; whether one was open. Focus in it goes back to
/// its button with `refocus`, else to the canvas.
fn close_fly<A: 'static>(ui: &mut Ui<A>, inner: &Inner, refocus: bool) -> bool {
	let (fly, opener) = {
		let mut st = inner.state.borrow_mut();
		st.palette.preview = None;
		let Some(p) = st.palette.open.as_mut() else {
			return false;
		};
		let Some(fly) = p.fly.take() else {
			return false;
		};
		p.shown = None;
		let (fly, slot) = fly;
		(fly, p.items[slot])
	};
	let root = fly.root();
	let inside = ui
		.focused()
		.is_some_and(|f| f == root || ui.ancestors(f).any(|a| a == root));
	ui.remove(root);
	if inside {
		ui.focus(if refocus { opener } else { inner.surface });
	}
	sync(ui, inner);
	true
}

/// Whether instrument `tool` has options for "…".
const fn has_options(tool: Tool) -> bool {
	matches!(tool, Tool::Draw | Tool::Highlight | Tool::Eraser)
}

/// Whether a box at `corner` of `size` (view px) comes within the band (and
/// [`GAP`]) of the palette at `arc`.
fn hits_band(arc: Placement, corner: DVec2, size: DVec2) -> bool {
	let reach = (BAND / 2.0 + GAP) * arc.scale;
	let (first, last) = (arc.angle(0), arc.angle(SLOTS.len() - 1));
	let steps = ((last - first).abs() / 4.0).ceil().max(1.0);
	(0..=steps as usize).any(|k| {
		let a = first + (last - first) * k as f64 / steps;
		let p = arc.center + dir(a) * RADIUS * arc.scale;
		p.clamp(corner, corner + size).distance(p) < reach
	})
}

/// Room a flyout keeps around the Pencil's point, view px.
const PEN_ROOM: f64 = 16.0;

/// The canvas chrome's floating bars (tool bar, view pill, style panel) as
/// view-px boxes (corner, size); hidden ones are left out.
fn chrome_boxes<A: 'static>(ui: &mut Ui<A>, inner: &Inner) -> Vec<(DVec2, DVec2)> {
	let Some(chrome) = &inner.chrome else {
		return Vec::new();
	};
	let bars = [
		chrome.tools.first().and_then(|&(_, b)| ui.parent(b)),
		ui.parent(chrome.undo),
		Some(chrome.style.root),
	];
	let origin = ui.rect(inner.surface);
	let origin = DVec2::new(f64::from(origin.x), f64::from(origin.y));
	bars
		.into_iter()
		.flatten()
		.filter_map(|bar| {
			let r = ui.rect(bar);
			(r.w > 0.0 && r.h > 0.0).then(|| {
				let corner = DVec2::new(f64::from(r.x), f64::from(r.y)) - origin;
				(corner, DVec2::new(f64::from(r.w), f64::from(r.h)))
			})
		})
		.collect()
}

/// Whether boxes `a` and `b` (corner, size) overlap.
fn overlaps(a: (DVec2, DVec2), b: (DVec2, DVec2)) -> bool {
	(a.0.cmplt(b.0 + b.1) & b.0.cmplt(a.0 + a.1)).all()
}

/// Puts flyout `fly` beside slot `slot`'s button, inside the view and clear
/// of the band, the Pencil's point and the chrome bars: outside the arc,
/// else inside it, else above or below the whole palette; then the first
/// of those clear of the band alone; failing all, outside shifted into the
/// view.
fn place_fly<A: 'static>(ui: &mut Ui<A>, inner: &Inner, fly: NodeId, slot: usize) {
	let (arc, lo, pen, view) = {
		let st = inner.state.borrow();
		let Some(p) = &st.palette.open else {
			return;
		};
		(p.arc, p.lo, p.pen, st.size)
	};
	let bars = chrome_boxes(ui, inner);
	// Lays the new flyout out to read its size.
	ui.rect(fly);
	let stencil_ui::gfx::Size { w, h } = ui.box_size(fly);
	let size = DVec2::new(f64::from(w), f64::from(h));
	let u = dir(arc.angle(slot));
	let anchor = arc.center + u * RADIUS * arc.scale;
	// How far the box's center sits from its edge along `u`.
	let reach = f64::midpoint(u.x.abs() * size.x, u.y.abs() * size.y);
	// Clear of a raised instrument's tip, too.
	let lift = if matches!(SLOTS[slot], Slot::Tool(_)) {
		8.0
	} else {
		0.0
	};
	let off = (BAND / 2.0 + GAP + lift) * arc.scale + reach;
	let (outside, inward) = (anchor + u * off, anchor - u * off);
	// Above and below the palette's box, centered on the button as far as
	// the view allows.
	let (top, bottom) = {
		let (blo, bhi) = bounds(arc.spin, arc.turn);
		let gap = GAP * arc.scale + size.y / 2.0;
		(arc.center.y + blo.y * arc.scale - gap, arc.center.y + bhi.y * arc.scale + gap)
	};
	// Where the box's center may go to stay inside the view.
	let least = DVec2::splat(MARGIN) + size / 2.0;
	let most = (view - MARGIN - size / 2.0).max(least);
	let x = anchor.x.clamp(least.x, most.x);
	let fits = |c: DVec2| overflow(c - size / 2.0, c + size / 2.0, view) == DVec2::ZERO;
	let clear = |c: DVec2| fits(c) && !hits_band(arc, c - size / 2.0, size);
	// Off the pen's tip (with room) and the chrome bars too.
	let free = |c: DVec2| {
		let b = (c - size / 2.0, size);
		let tip = (pen - PEN_ROOM, DVec2::splat(2.0 * PEN_ROOM));
		clear(c) && !overlaps(b, tip) && !bars.iter().any(|&bar| overlaps(b, bar))
	};
	let candidates = [outside, inward, DVec2::new(x, top), DVec2::new(x, bottom)];
	let mid = candidates
		.into_iter()
		.find(|&c| free(c))
		.or_else(|| candidates.into_iter().find(|&c| clear(c)))
		.unwrap_or_else(|| outside.clamp(least, most));
	let corner = mid - size / 2.0;
	let local = (corner - lo) / arc.scale;
	let origin = (anchor - corner) / arc.scale;
	ui.set_style(
		fly,
		format!(
			"left:{:.2}px;top:{:.2}px;transform-origin:{:.2}px {:.2}px",
			local.x, local.y, origin.x, origin.y
		),
	);
}

/// Builds the colors flyout into the open palette.
fn colors_fly<A: CanvasHost>(ui: &mut Ui<A>, inner: &Inner) -> Colors {
	let key = inner.key;
	let parent = inner
		.state
		.borrow()
		.palette
		.open
		.as_ref()
		.map_or(inner.root, |p| p.root);
	let r = ui!(ui, parent =>
		<div class="cv-pal-fly cv-pal-colors" role="dialog" aria-label="Colors">
			<div ref=swatches class="cv-colors" role="radiogroup" aria-label="Swatches"/>
			<div ref=field class="cv-pal-field" role="slider" tabindex="0" aria-label="Custom color"
				title="Custom color  ←→ hue · ↑↓ shade"
				on:pointerdown={move |app: &mut A, ev| field_press(app, key, ev, 0)}
				on:pointermove={move |app: &mut A, ev| field_press(app, key, ev, 1)}
				on:pointerup={move |app: &mut A, ev| field_press(app, key, ev, 2)}
				on:pointercancel={move |app: &mut A, ev| field_cancel(app, key, ev)}
				on:keydown={move |app: &mut A, ev| field_key(app, key, ev)}>
				<span ref=knob class="cv-pal-knob" hidden/>
			</div>
			<div ref=recent class="cv-pal-recent empty" role="radiogroup" aria-label="Recent colors"
				aria-hidden="true">
				<span class="cv-lbl">"Recent"</span>
				<div ref=chips class="cv-pal-chips"/>
			</div>
		</div>
	);
	let swatches = Swatch::ALL
		.iter()
		.map(|&s| {
			swatch_button(ui, r.swatches, s.name(), Color::Swatch(s), move |app: &mut A| {
				pick(app, key, Color::Swatch(s));
			})
		})
		.collect();
	Colors {
		root: r.root,
		swatches,
		field: r.field,
		knob: r.knob,
		recent: r.recent,
		chips: r.chips,
		shown: Vec::new(),
	}
}

/// Builds the options flyout for `tool` into the open palette.
fn options_fly<A: CanvasHost>(ui: &mut Ui<A>, inner: &Inner, tool: Tool) -> ToolOptions {
	let key = inner.key;
	let parent = inner
		.state
		.borrow()
		.palette
		.open
		.as_ref()
		.map_or(inner.root, |p| p.root);
	let (_, name) = instrument(tool);
	let r = ui!(ui, parent =>
		<div class="cv-pal-fly cv-pal-opts" role="dialog" aria-label={format!("{name} options")}>
			<div class="cv-pal-head">{name}</div>
		</div>
	);
	// The pen's types, illustrated, above its sizes (Freeform's top row).
	let mut brushes = Vec::new();
	if tool == Tool::Draw {
		let row = ui!(ui, r.root =>
			<div class="cv-pal-brushes" role="radiogroup" aria-label="Pen type"/>
		);
		for &(brush, icon, label) in &BRUSHES {
			let b = ui!(ui, row.root =>
				<button class="cv-pal-brush" role="radio" aria-label={label.to_owned()}
					title={label.to_owned()}
					on:pointerdown={|_app: &mut A, ev| ev.keep_focus()}
					on:click={move |app: &mut A, _| {
						CanvasView::set_style(app, key, StyleEdit::Brush(brush));
					}}/>
			)
			.root;
			Component::mount(icon, ui, b);
			brushes.push((brush, b));
		}
	}
	let mut modes = Vec::new();
	if tool == Tool::Eraser {
		let seg = ui!(ui, r.root =>
			<div class="cv-seg" role="radiogroup" aria-label="Erase"/>
		);
		for (mode, label, tip) in [
			(EraseMode::Object, "Object", "Object eraser · erases whole shapes"),
			(EraseMode::Partial, "Partial", "Partial eraser · erases only the ink under it"),
		] {
			let b = ui!(ui, seg.root =>
				<button class="cv-tab" role="radio" aria-label={format!("{label} eraser")}
					title={tip.to_owned()}
					on:pointerdown={|_app: &mut A, ev| ev.keep_focus()}
					on:click={move |app: &mut A, _| {
						CanvasView::set_style(app, key, StyleEdit::EraseMode(mode));
					}}>{label}</button>
			);
			modes.push((mode, b.root));
		}
	}
	let eraser = tool == Tool::Eraser;
	let presets: &[f32] = if eraser { &ERASERS } else { &INKS };
	let edit: fn(f32) -> StyleEdit = if eraser {
		StyleEdit::Eraser
	} else {
		StyleEdit::InkSize
	};
	let (_, buttons) = dots(ui, r.root, key, "Size", presets, edit);
	let sizes = presets.iter().copied().zip(buttons).collect();
	ToolOptions { root: r.root, tool, sizes, modes, brushes }
}

/// A press (`phase` 0), drag (1) or release (2) on the spectrum: drags show
/// the color, the release sets it.
fn field_press<A: CanvasHost>(app: &mut A, key: u64, ev: &mut Event, phase: u8) {
	let Some(inner) = inner_of(app, key) else {
		return;
	};
	let ui = app.ui();
	let Some(field) = spectrum(&inner) else {
		return;
	};
	let dragging = inner.state.borrow().palette.preview.is_some();
	if phase > 0 && !dragging {
		return;
	}
	ev.stop();
	if phase == 0 {
		ev.keep_focus();
		ui.set_pointer_capture(field);
	}
	let r = ui.rect(field);
	let point = field_at((ev.x - r.x) / r.w.max(1.0), (ev.y - r.y) / r.h.max(1.0));
	let color = hsl(point[0], 1.0, point[1]);
	{
		let mut st = inner.state.borrow_mut();
		st.palette.field = Some(point);
		st.palette.preview = Some(color);
	}
	if phase == 2 {
		ui.release_pointer_capture();
		commit(app, &inner, color);
	} else {
		sync(ui, &inner);
	}
}

/// A canceled drag on the spectrum: the preview goes, nothing is set.
fn field_cancel<A: CanvasHost>(app: &mut A, key: u64, ev: &mut Event) {
	let Some(inner) = inner_of(app, key) else {
		return;
	};
	let was = inner.state.borrow_mut().palette.preview.take().is_some();
	if !was {
		return;
	}
	ev.stop();
	let ui = app.ui();
	ui.release_pointer_capture();
	if let Some(p) = inner.state.borrow_mut().palette.open.as_mut() {
		p.shown = None;
	}
	sync(ui, &inner);
}

/// Space released on a palette button: kept from the canvas (whose Space
/// is the hand), not prevented, so the button still activates.
fn own_space<A: CanvasHost>(app: &mut A, ev: &mut Event) {
	if ev.key == Some(Key::Space) && app.ui().closest(ev.target, "button").is_some() {
		ev.stop();
	}
}

/// Arrow keys on the spectrum: ←→ turn the hue, ↑↓ lighten and darken;
/// each step sets the color.
fn field_key<A: CanvasHost>(app: &mut A, key: u64, ev: &mut Event) {
	let Some(inner) = inner_of(app, key) else {
		return;
	};
	let step = match ev.key {
		Some(Key::Left) => [-6.0, 0.0],
		Some(Key::Right) => [6.0, 0.0],
		Some(Key::Up) => [0.0, 0.04],
		Some(Key::Down) => [0.0, -0.04],
		_ => return,
	};
	ev.prevent();
	ev.stop();
	let point = {
		let mut st = inner.state.borrow_mut();
		let [h, l] = st.palette.field.unwrap_or([210.0, 0.5]);
		let point = [(h + step[0]).rem_euclid(360.0), (l + step[1]).clamp(LIGHT[1], LIGHT[0])];
		st.palette.field = Some(point);
		point
	};
	commit(app, &inner, hsl(point[0], 1.0, point[1]));
}

/// Sets custom `color`, remembering it among the recent ones.
fn commit<A: CanvasHost>(app: &mut A, inner: &Inner, color: Rgba8) {
	{
		let mut guard = inner.state.borrow_mut();
		let st = &mut *guard;
		let local = &mut st.palette;
		local.preview = None;
		local.recent.retain(|&c| c != color);
		local.recent.insert(0, color);
		local.recent.truncate(RECENT);
		if let Some(p) = local.open.as_mut()
			&& let Some((Fly::Colors(c), _)) = p.fly.as_mut()
		{
			fill_recent(app.ui(), inner.key, c, &local.recent);
			p.shown = None;
		}
	}
	pick(app, inner.key, Color::Rgba(color));
}

/// The open colors flyout's spectrum.
fn spectrum(inner: &Inner) -> Option<NodeId> {
	let st = inner.state.borrow();
	match &st.palette.open.as_ref()?.fly.as_ref()?.0 {
		Fly::Colors(c) => Some(c.field),
		Fly::Options(_) => None,
	}
}

/// Arrow keys, Home and End move focus along the arc; Enter and Space stay
/// with the focused button (not the canvas's keys).
fn arc_key<A: CanvasHost>(app: &mut A, key: u64, ev: &mut Event) {
	let Some(inner) = inner_of(app, key) else {
		return;
	};
	let ui = app.ui();
	let Some(k) = ev.key else {
		return;
	};
	if matches!(k, Key::Enter | Key::Space) && ui.closest(ev.target, "button").is_some() {
		ev.stop();
		return;
	}
	let items = {
		let st = inner.state.borrow();
		let Some(p) = &st.palette.open else {
			return;
		};
		p.items.clone()
	};
	if !matches!(k, Key::Left | Key::Right | Key::Up | Key::Down | Key::Home | Key::End) {
		return;
	}
	// Arrows inside the palette never reach the canvas (they would nudge
	// the selection).
	ev.prevent();
	ev.stop();
	let Some(at) = items.iter().position(|&n| n == ev.target) else {
		return;
	};
	let last = items.len() - 1;
	let to = match k {
		Key::Left | Key::Up => at.saturating_sub(1),
		Key::Right | Key::Down => (at + 1).min(last),
		Key::Home => 0,
		_ => last,
	};
	ui.focus(items[to]);
}

/// What the palette should show.
fn shown(inner: &Inner) -> Option<Shown> {
	let st = inner.state.borrow();
	let p = st.palette.open.as_ref()?;
	let editor = &st.editor;
	let tool = editor.tool();
	let style = editor.style();
	let preview = st.palette.preview.map(Color::Rgba);
	let marking = tool == Tool::Highlight;
	let ink = if marking {
		style.color
	} else {
		preview.unwrap_or(style.color)
	};
	let marker = if marking {
		preview.unwrap_or(style.marker)
	} else {
		style.marker
	};
	let color = if marking { marker } else { ink };
	let knob = st
		.palette
		.field
		.filter(|&[h, l]| st.palette.preview.is_some() || color == Color::Rgba(hsl(h, 1.0, l)));
	let fly = p.fly.as_ref().map(|(f, slot)| match f {
		Fly::Colors(_) => (0, tool, *slot),
		Fly::Options(o) => (1, o.tool, *slot),
	});
	Some(Shown {
		tool,
		undo: editor.can(Command::Undo),
		redo: editor.can(Command::Redo),
		ink,
		marker,
		color,
		size: if marking {
			style.highlighter
		} else {
			style.ink
		},
		brush: style.brush,
		eraser: style.eraser,
		erase: style.erase,
		knob,
		fly,
	})
}

/// Brings the open palette up to date with the editor (instrument, tips,
/// ring, undo and redo, the open flyout's marks); cheap while nothing it
/// shows changed.
pub(super) fn sync<A: 'static>(ui: &mut Ui<A>, inner: &Inner) {
	let Some(now) = shown(inner) else {
		return;
	};
	// The options belong to the instrument they were opened for: choosing
	// another closes them.
	if let Some((1, built, _)) = now.fly
		&& built != now.tool
	{
		close_fly(ui, inner, false);
		return;
	}
	let mut st = inner.state.borrow_mut();
	let Some(p) = st.palette.open.as_mut() else {
		return;
	};
	if p.shown.as_ref() == Some(&now) {
		return;
	}
	p.shown = Some(now.clone());
	let options = matches!(now.fly, Some((1, ..)));
	for &(tool, button, body) in &p.tools {
		let active = tool == now.tool;
		mark(ui, button, active);
		// The active instrument opens its options too.
		if has_options(tool) {
			let expanded = active && options;
			ui.set_attr(button, "aria-expanded", if expanded { "true" } else { "false" });
		}
		// The pens' tips and bands in their ink (`currentColor` in the
		// illustration).
		let ink = match tool {
			Tool::Draw => now.ink,
			Tool::Highlight => now.marker,
			_ => continue,
		};
		ui.style(body).text(P::Color, &light_dark(ink));
	}
	let dim = |ui: &mut Ui<A>, node: NodeId, off: bool| {
		ui.toggle_class(node, "dis", off);
		ui.set_attr(node, "aria-disabled", if off { "true" } else { "false" });
	};
	dim(ui, p.undo, !now.undo);
	dim(ui, p.redo, !now.redo);
	dim(ui, p.more, !has_options(now.tool));
	let (_, name) = instrument(now.tool);
	let more = if has_options(now.tool) {
		format!("{name} options")
	} else {
		"Options".to_owned()
	};
	ui.set_attr(p.more, "title", more);
	ui.set_style(p.dot, format!("background:{}", light_dark(now.color)));
	let expand = |ui: &mut Ui<A>, node: NodeId, on: bool| {
		ui.toggle_class(node, "on", on);
		ui.set_attr(node, "aria-expanded", if on { "true" } else { "false" });
	};
	expand(ui, p.color, matches!(now.fly, Some((0, ..))));
	// "…" lights only when it opened the options (not the instrument's tap).
	expand(ui, p.more, matches!(now.fly, Some((1, _, MORE_SLOT))));
	match p.fly.as_ref().map(|f| &f.0) {
		Some(Fly::Colors(c)) => sync_colors(ui, c, &now),
		Some(Fly::Options(o)) => {
			for &(s, node) in &o.sizes {
				let size = if o.tool == Tool::Eraser {
					now.eraser
				} else {
					now.size
				};
				let on = same(Some(size), s);
				mark(ui, node, on);
			}
			for &(mode, node) in &o.modes {
				let on = mode == now.erase;
				mark(ui, node, on);
				ui.set_attr(node, "aria-checked", if on { "true" } else { "false" });
			}
			for &(brush, node) in &o.brushes {
				let on = brush == now.brush;
				mark(ui, node, on);
				ui.set_attr(node, "aria-checked", if on { "true" } else { "false" });
			}
		},
		None => {},
	}
}

/// Marks the colors flyout's swatches, recent chips and knob.
fn sync_colors<A: 'static>(ui: &mut Ui<A>, c: &Colors, now: &Shown) {
	for (&s, &node) in Swatch::ALL.iter().zip(&c.swatches) {
		let on = now.color == Color::Swatch(s);
		mark(ui, node, on);
		ui.set_attr(node, "aria-checked", if on { "true" } else { "false" });
	}
	for &(rgb, node) in &c.shown {
		let on = now.color == Color::Rgba(rgb);
		mark(ui, node, on);
		ui.set_attr(node, "aria-checked", if on { "true" } else { "false" });
	}
	if let Some([h, l]) = now.knob {
		let fx = h / 360.0 * 100.0;
		let fy = (l - LIGHT[0]) / (LIGHT[1] - LIGHT[0]) * 100.0;
		ui.set_attr(c.knob, "hidden", false);
		ui.set_style(
			c.knob,
			format!("left:{fx:.2}%;top:{fy:.2}%;background:{}", hex(hsl(h, 1.0, l))),
		);
		ui.set_attr(c.field, "aria-valuetext", hex(hsl(h, 1.0, l)));
	} else {
		ui.set_attr(c.knob, "hidden", true);
		ui.set_attr(c.field, "aria-valuetext", "None");
	}
}

/// Rebuilds the colors flyout's recent chips for `recent`, newest first.
fn fill_recent<A: CanvasHost>(ui: &mut Ui<A>, key: u64, c: &mut Colors, recent: &[Rgba8]) {
	for (_, node) in c.shown.drain(..) {
		ui.remove(node);
	}
	for &rgb in recent {
		let name = format!("Custom {}", hex(rgb));
		let node = ui!(ui, c.chips =>
			<button class="cv-sw" role="radio" aria-label={name.clone()} title={name}
				on:pointerdown={|_app: &mut A, ev| ev.keep_focus()}
				on:click={move |app: &mut A, _| pick(app, key, Color::Rgba(rgb))}>
				<span class="cv-chip" style={format!("background:{}", hex(rgb))}/>
			</button>
		)
		.root;
		c.shown.push((rgb, node));
	}
	// Its room is kept while empty, so the flyout never grows over the band.
	ui.toggle_class(c.recent, "empty", recent.is_empty());
	ui.set_attr(c.recent, "aria-hidden", if recent.is_empty() { "true" } else { "false" });
}
