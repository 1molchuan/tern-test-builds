//! Loading placeholders (`docs/src/elements/motion.md`): `skeleton`, the
//! shape of content that has not arrived yet, so the layout holds still when
//! it does.
//!
//! DOM: `div.sf-skeleton[data-variant][data-shape](role=status, aria-busy)`
//! holding `div.sk-in`, every drawn shape in it an `i.sk-b` (`aria-hidden`
//! through its container):
//! - `text`: `div.sk-line > i.sk-b` per line, one text line tall each;
//! - `avatar`: `i.sk-b.sk-av + div.sk-col > div.sk-line > i.sk-b` (two);
//! - `rows`: `div.sk-row > [i.sk-b.sk-dot, i.sk-b.sk-bar, i.sk-b.sk-end]`;
//! - `card`: `div.sk-tile > [i.sk-b.sk-lbl, i.sk-b.sk-val, i.sk-b.sk-sub]`;
//! - `block`: `i.sk-b.sk-blk`, filling the node (sized by `min`/`max`).
//!
//! Widths come from a generator seeded by the node id, so a node draws the
//! same ragged edge on every frame and every redraw. The `shimmer` variant's
//! band is one sweep across the whole skeleton on the `shimmer` kind's clock
//! (2 s, stepped on the 20 Hz beat): after layout, [`fit`] gives `div.sk-in`
//! the run (`--sk-run`, its width plus a band) and band width (`--sk-band`),
//! and each shape its offset in it (`--sk-x`), so every shape shows its slice
//! of the same band. The sheet holds the shapes still under `.sf-still`,
//! `.sf-paused` and `prefers-reduced-motion`.

use std::hash::{Hash, Hasher};

use rustc_hash::FxHasher;
use stencil_term::Node;
use stencil_ui::{
	HasUi, NodeId, Tag, Ui,
	css::{Length, Property as P},
};

use crate::{
	props::Props,
	view::{Cx, FitWhen, Mounted, Pass},
};

/// Lines a `text` skeleton draws by default, and at most.
const LINES: (usize, usize) = (3, 24);
/// Rows a `rows` skeleton draws by default, and at most.
const ROWS: (usize, usize) = (4, 50);
/// Tiles a `card` skeleton draws by default, and at most.
const TILES: (usize, usize) = (3, 8);
/// The sweep's band: this share of the skeleton's width, within these px.
const BAND: (f32, f32, f32) = (0.35, 96.0, 260.0);

/// What is drawn, to rebuild only when the shape changes.
#[derive(Default)]
struct Drawn {
	/// The inner element holding the shapes (and the sweep's run).
	inner:  Option<NodeId>,
	/// Shape and count drawn.
	shape:  (&'static str, usize),
	/// Whether the variant is `shimmer` (the only one [`fit`] measures for).
	sweep:  bool,
	/// Every `i.sk-b`, in order.
	shapes: Vec<NodeId>,
}

/// Builds or patches a `skeleton` node.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if !pass.props {
		return;
	}
	let p = Props(node.props());
	let variant: &'static str = match p.str("variant") {
		Some("pulse") => "pulse",
		Some("wire") => "wire",
		_ => "shimmer",
	};
	let shape: &'static str = match p.str("shape") {
		Some("avatar") => "avatar",
		Some("rows") => "rows",
		Some("card") => "card",
		Some("block") => "block",
		_ => "text",
	};
	let count = match shape {
		"text" => clamp(p.count("lines"), LINES),
		"rows" => clamp(p.count("rows"), ROWS),
		"card" => clamp(p.count("tiles"), TILES),
		_ => 1,
	};
	let ui = &mut *cx.ui;
	let el = m.el;
	if pass.first {
		ui.set_attr(el, "role", "status");
		ui.set_attr(el, "aria-busy", "true");
		// The sweep's run and offsets come from the layout ([`fit`]).
		m.fit = Some(FitWhen::default());
	}
	ui.set_attr(el, "data-variant", variant);
	ui.set_attr(el, "data-shape", shape);
	// The common `aria` prop names it; otherwise it says what it stands for.
	if p.str("aria").is_none() {
		ui.set_attr(el, "aria-label", "Loading");
	}
	let d = m.state::<Drawn>();
	d.sweep = variant == "shimmer";
	if d.inner.is_some() && d.shape == (shape, count) {
		return;
	}
	ui.clear_children(el);
	let inner = div(ui, el, "sk-in");
	ui.set_attr(inner, "aria-hidden", "true");
	let mut seed = Seed::of(node.id());
	let mut shapes = Vec::new();
	match shape {
		"avatar" => avatar(ui, inner, &mut seed, &mut shapes),
		"rows" => rows(ui, inner, count, &mut seed, &mut shapes),
		"card" => tiles(ui, inner, count, &mut seed, &mut shapes),
		"block" => shapes.push(bar(ui, inner, "sk-blk")),
		_ => text(ui, inner, count, &mut seed, &mut shapes),
	}
	d.inner = Some(inner);
	d.shape = (shape, count);
	d.shapes = shapes;
}

/// Places the shimmer's band: the run and band width on `div.sk-in`, each
/// shape's offset in it (see the module docs). Other variants keep the
/// sheet's fallbacks.
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, _node: &Node, m: &mut Mounted) {
	let Some(d) = m.get::<Drawn>() else {
		return;
	};
	let Some(inner) = d.inner.filter(|_| d.sweep) else {
		return;
	};
	let ui = &mut *cx.ui;
	// Box sizes and offsets are window px; px written into a style are
	// multiplied by the zoom.
	let zoom = ui.current_zoom(inner).max(f32::EPSILON);
	let width = ui.box_size(inner).w / zoom;
	let band = (width * BAND.0).clamp(BAND.1, BAND.2);
	ui.style(inner)
		.var("--sk-run", Length::Px(round(width + band)))
		.var("--sk-band", Length::Px(round(band)));
	for &shape in &d.shapes {
		let x = ui.offset_in(shape, inner)[0] / zoom;
		ui.style(shape).var("--sk-x", Length::Px(round(x)));
	}
}

/// `text`: `lines` ragged lines, the last one short.
fn text<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	lines: usize,
	seed: &mut Seed,
	shapes: &mut Vec<NodeId>,
) {
	for i in 0..lines {
		let line = div(ui, parent, "sk-line");
		let b = bar(ui, line, "sk-t");
		let pct = if lines == 1 {
			seed.between(56.0, 88.0)
		} else if i + 1 == lines {
			seed.between(36.0, 64.0)
		} else {
			seed.between(84.0, 100.0)
		};
		ui.style(b).set(P::Width, Length::Percent(pct));
		shapes.push(b);
	}
}

/// `avatar`: a circle beside a name line and a shorter one under it.
fn avatar<A: 'static>(ui: &mut Ui<A>, parent: NodeId, seed: &mut Seed, shapes: &mut Vec<NodeId>) {
	shapes.push(bar(ui, parent, "sk-av"));
	let col = div(ui, parent, "sk-col");
	for (class, lo, hi) in [("sk-name", 46.0, 66.0), ("sk-meta", 26.0, 40.0)] {
		let line = div(ui, col, "sk-line");
		let b = bar(ui, line, class);
		ui.style(b)
			.set(P::Width, Length::Percent(seed.between(lo, hi)));
		shapes.push(b);
	}
}

/// `rows`: table-like rows, a dot, a bar and a short right-aligned value.
fn rows<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	rows: usize,
	seed: &mut Seed,
	shapes: &mut Vec<NodeId>,
) {
	for _ in 0..rows {
		let row = div(ui, parent, "sk-row");
		shapes.push(bar(ui, row, "sk-dot"));
		let b = bar(ui, row, "sk-bar");
		ui.style(b)
			.set(P::Width, Length::Percent(seed.between(28.0, 62.0)));
		shapes.push(b);
		let end = bar(ui, row, "sk-end");
		ui.style(end)
			.set(P::Width, Length::Px(seed.between(28.0, 64.0).round()));
		shapes.push(end);
	}
}

/// `card`: stat tiles side by side, a label over a value and a sub line.
fn tiles<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	tiles: usize,
	seed: &mut Seed,
	shapes: &mut Vec<NodeId>,
) {
	for _ in 0..tiles {
		let tile = div(ui, parent, "sk-tile");
		for (class, lo, hi) in
			[("sk-lbl", 36.0, 58.0), ("sk-val", 48.0, 76.0), ("sk-sub", 26.0, 46.0)]
		{
			let b = bar(ui, tile, class);
			ui.style(b)
				.set(P::Width, Length::Percent(seed.between(lo, hi)));
			shapes.push(b);
		}
	}
}

/// A count prop within `1..=max`, `default` when absent.
fn clamp(count: Option<usize>, (default, max): (usize, usize)) -> usize {
	count.unwrap_or(default).clamp(1, max)
}

/// Rounds to the half px.
fn round(px: f32) -> f32 {
	(px * 2.0).round() / 2.0
}

/// Appends an `i.sk-b.<class>` shape to `parent`.
fn bar<A: 'static>(ui: &mut Ui<A>, parent: NodeId, class: &str) -> NodeId {
	let el = ui.create(Tag::I);
	ui.add_class(el, "sk-b");
	ui.add_class(el, class);
	ui.append(parent, el);
	el
}

/// Appends a `div.<class>` to `parent`.
fn div<A: 'static>(ui: &mut Ui<A>, parent: NodeId, class: &str) -> NodeId {
	let el = ui.create(Tag::Div);
	ui.add_class(el, class);
	ui.append(parent, el);
	el
}

/// The deterministic width generator (`SplitMix64`), seeded by the node id.
struct Seed(u64);

impl Seed {
	/// The generator for node `id`.
	fn of(id: &str) -> Self {
		let mut h = FxHasher::default();
		id.hash(&mut h);
		Self(h.finish())
	}

	/// The next value in `lo..hi`, rounded to a whole percent or px.
	fn between(&mut self, lo: f32, hi: f32) -> f32 {
		self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
		let mut z = self.0;
		z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
		z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
		z ^= z >> 31;
		#[expect(clippy::cast_precision_loss, reason = "24 bits of a uniform draw")]
		let unit = (z >> 40) as f32 / (1u64 << 24) as f32;
		(lo + (hi - lo) * unit).round()
	}
}
