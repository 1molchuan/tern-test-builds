//! Motion kinds (spec §8.3, §9), clocked by the terminal: `spinner`,
//! `shimmer`, `elapsed`, `progress` and `rate`.
//!
//! Spinners and shimmer are CSS keyframes on the document clock (they
//! stop under `.sf-still`, `.sf-paused` and `prefers-reduced-motion`,
//! holding a still frame); `elapsed` and `rate` change text, so their
//! clocks live in the view state and [`crate::View::tick`] redraws them.
//!
//! DOM:
//! - `span.sf-spinner[data-tone](role=img) > indicator + span.lbl`, the
//!   indicator by `style`: `dots` (three pulsing dots), `braille` and
//!   `starburst` (a frame strip stepped through a one-line window), `orbit` (a
//!   dot circling a ring). The starburst of omp's working row
//!   (`omp.working`) is the Stencil mark's Cascade loop instead
//!   (`company/brand/thinking.html`): `svg.sf-mark > [line.pen, g.l0…l2 >
//!   (path.tint + path.ink), circle.nib, circle.nib.tint]`.
//! - `span.sf-shimmer[.kitt]`: one `span.sf-sh` per character (inside
//!   token-styled spans), each delayed by its index.
//! - `span.sf-elapsed`, `span.sf-rate`: the formatted number.
//! - `div.sf-progress(role=progressbar) > div.track > div.fill + span.lbl`.

use stencil_term::{Document, Kind, Node};
use stencil_ui::{HasUi, NodeId, Tag, Ui};

use crate::{
	clock::{self, Format, Rate, Timer},
	props::Props,
	text::{self, Span},
	tokens,
	view::{Cx, Mounted, Pass},
};

/// Braille spinner frames.
const BRAILLE: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
/// Starburst frames (omp's thinking indicator).
const STARBURST: &[&str] = &["·", "✢", "✳", "✶", "✻", "✽", "✻", "✶", "✳", "✢"];
/// The mark's three layers in its small optics, top first, in the
/// `42 6 116 176` view box: each 2:1 isometric diamond split by the 26-unit
/// pen gap and cut 8 units clear of the layer above it.
const LAYERS: [&str; 3] = [
	"M113 51.5L150 70L113 88.5ZM87 51.5L50 70L87 88.5Z",
	"M113 97.44L128.94 89.47L150 100L113 118.5ZM87 97.44L71.06 89.47L50 100L87 118.5Z",
	"M113 127.44L128.94 119.47L150 130L113 148.5ZM87 127.44L71.06 119.47L50 130L87 148.5Z",
];

/// A drawn spinner or shimmer: what is shown, to skip identical redraws.
#[derive(Default, PartialEq)]
struct Drawn {
	/// Style or mode.
	style: String,
	/// Label or text spans.
	spans: Vec<Span>,
	/// The label element (spinners).
	label: Option<NodeId>,
}

/// Builds or patches a motion node.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if !pass.props {
		return;
	}
	let p = Props(node.props());
	match node.kind() {
		Kind::Spinner => spinner(cx, node, p, m),
		Kind::Shimmer => shimmer(cx, p, m),
		Kind::Elapsed => {
			let age = p.num("age").unwrap_or(0.0);
			// Positive ages advance by the screen clock since they arrived; a
			// negative age (a countdown) counts from now.
			#[expect(clippy::cast_precision_loss, reason = "ms ages far below 2^52")]
			let age = if age >= 0.0 {
				node
					.age_at(cx.env.surfaces.clock())
					.map_or(age, |a| a as f64)
			} else {
				age
			};
			let timer = Timer::new(cx.env.now, age, p.num("stopped"), Format::parse(p.str("format")));
			cx.ui.set_text(m.el, &timer.text(cx.env.now));
			cx.ui.set_attr(m.el, "role", "timer");
			cx.st.timers.insert(node.id().to_owned(), (m.el, timer));
		},
		Kind::Progress => progress(cx.ui, p, m),
		Kind::Rate => {
			let value = p.num("value").unwrap_or(0.0);
			let unit = p.str("unit").unwrap_or_default().to_owned();
			let now = cx.env.now;
			let rate = match cx.st.rates.get(node.id()) {
				Some((_, rate, _)) if !pass.first => {
					let mut rate = *rate;
					rate.retarget(value, now);
					rate
				},
				_ => Rate::at(value, now),
			};
			cx.ui
				.set_text(m.el, &clock::rate_text(rate.value(now), &unit));
			cx.st.rates.insert(node.id().to_owned(), (m.el, rate, unit));
		},
		_ => {},
	}
}

/// Draws a spinner (see the module docs).
fn spinner<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, p: Props<'_>, m: &mut Mounted) {
	let style = indicator_style(cx.doc(), node, p);
	let spans = p.text("label");
	let ui = &mut *cx.ui;
	let el = m.el;
	let d = m.state::<Drawn>();
	if d.style != style {
		ui.clear_children(el);
		indicator(ui, el, style);
		let label = ui.create(Tag::Span);
		ui.add_class(label, "lbl");
		// Hidden until spans arrive, so an unlabelled spinner adds no gap.
		ui.add_class(label, "sf-hidden");
		ui.append(el, label);
		d.label = Some(label);
		style.clone_into(&mut d.style);
		d.spans.clear();
	}
	if d.spans != spans
		&& let Some(label) = d.label
	{
		text::render(ui, label, &spans);
		ui.toggle_class(label, "sf-hidden", spans.is_empty());
		d.spans = spans;
	}
	if p.str("aria").is_none() {
		let name = text::plain(&d.spans);
		ui.set_attr(el, "role", "img");
		ui.set_attr(
			el,
			"aria-label",
			if name.is_empty() {
				"Working".to_owned()
			} else {
				name
			},
		);
	}
}

/// The indicator `node` draws: its `style` (`braille` by default), except
/// that the starburst of omp's working row is the Cascade `mark`.
fn indicator_style<'a>(doc: &Document, node: &Node, p: Props<'a>) -> &'a str {
	let style = p.str("style").unwrap_or("braille");
	let working = || {
		node
			.parent()
			.and_then(|id| doc.get(id))
			.is_some_and(|row| Props(row.props()).str("role") == Some("omp.working"))
	};
	if style == "starburst" && working() {
		"mark"
	} else {
		style
	}
}

/// Appends the indicator for spinner `style` to `el`.
fn indicator<A: 'static>(ui: &mut Ui<A>, el: NodeId, style: &str) {
	let frames = match style {
		"dots" => {
			let dots = ui.create(Tag::Span);
			ui.add_class(dots, "sf-dots");
			ui.set_attr(dots, "aria-hidden", "true");
			for _ in 0..3 {
				let dot = ui.create(Tag::I);
				ui.append(dots, dot);
			}
			ui.append(el, dots);
			return;
		},
		"orbit" => {
			let ring = ui.create(Tag::Span);
			ui.add_class(ring, "sf-orbit");
			ui.set_attr(ring, "aria-hidden", "true");
			let dot = ui.create(Tag::I);
			ui.append(ring, dot);
			ui.append(el, ring);
			return;
		},
		"mark" => {
			mark(ui, el);
			return;
		},
		"starburst" => STARBURST,
		_ => BRAILLE,
	};
	let window = ui.create(Tag::Span);
	ui.add_class(window, "sf-spin");
	ui.add_class(window, style);
	ui.set_attr(window, "aria-hidden", "true");
	let strip = ui.create(Tag::Span);
	ui.add_class(strip, "strip");
	for frame in frames {
		let f = ui.create(Tag::Span);
		ui.append_text(f, frame);
		ui.append(strip, f);
	}
	ui.append(window, strip);
	ui.append(el, window);
}

/// Appends the Cascade mark to `el`: the pen and nib in `currentColor`, the
/// layers dim. `surface.css` runs the brand-colour wave down it (nib → cyan
/// → indigo → violet) by cross-fading each layer's `ink` into the brand
/// `tint` beneath it.
fn mark<A: 'static>(ui: &mut Ui<A>, el: NodeId) {
	let svg = ui.create(Tag::Svg);
	ui.add_class(svg, "sf-mark");
	ui.set_attr(svg, "viewBox", "42 6 116 176");
	ui.set_attr(svg, "aria-hidden", "true");
	let pen = ui.create(Tag::Line);
	ui.add_class(pen, "pen");
	for (attr, v) in [("x1", 100.0), ("y1", 30.0), ("x2", 100.0), ("y2", 172.0)] {
		ui.set_attr(pen, attr, v);
	}
	ui.append(svg, pen);
	for (i, d) in LAYERS.iter().enumerate() {
		let layer = ui.create(Tag::G);
		ui.add_class(layer, &format!("l{i}"));
		for class in ["tint", "ink"] {
			let path = ui.create(Tag::Path);
			ui.add_class(path, class);
			ui.set_attr(path, "d", *d);
			ui.append(layer, path);
		}
		ui.append(svg, layer);
	}
	for tint in [false, true] {
		let nib = ui.create(Tag::Circle);
		ui.add_class(nib, "nib");
		ui.toggle_class(nib, "tint", tint);
		ui.set_attr(nib, "cx", 100.0);
		ui.set_attr(nib, "cy", 26.0);
		ui.set_attr(nib, "r", 14.0);
		ui.append(svg, nib);
	}
	ui.append(el, svg);
}

/// Draws a shimmer label: per-character spans inside each token span, the
/// palette as `--sh-lo`/`--sh-mid`/`--sh-hi`.
fn shimmer<A: HasUi>(cx: &mut Cx<'_, A>, p: Props<'_>, m: &mut Mounted) {
	let spans = p.spans_or_text();
	let mode = if p.str("mode") == Some("kitt") {
		"kitt"
	} else {
		"classic"
	};
	let ui = &mut *cx.ui;
	let el = m.el;
	ui.toggle_class(el, "kitt", mode == "kitt");
	if let Some(palette) = p.obj("palette") {
		for (key, var) in [("low", "--sh-lo"), ("mid", "--sh-mid"), ("high", "--sh-hi")] {
			match palette
				.str(key)
				.and_then(|t| tokens::span_classes(t).first().copied())
			{
				Some(token) => ui.set_style_prop(el, var, &format!("var(--sf-c-{token})")),
				None => ui.set_style_prop(el, var, "initial"),
			}
		}
	}
	let d = m.state::<Drawn>();
	if d.spans == spans && d.style == mode {
		return;
	}
	ui.clear_children(el);
	let mut i = 0;
	for span in &spans {
		let holder = ui.create(Tag::Span);
		for class in tokens::span_classes(&span.s) {
			ui.add_class(holder, &format!("sf-t-{class}"));
		}
		i = text::shimmer_chars(ui, holder, &span.t, i);
		ui.append(el, holder);
	}
	ui.set_attr(el, "aria-label", text::plain(&spans));
	d.spans = spans;
	mode.clone_into(&mut d.style);
}

/// Draws a progress bar.
fn progress<A: HasUi>(ui: &mut Ui<A>, p: Props<'_>, m: &mut Mounted) {
	let el = m.el;
	let d = m.state::<Progress>();
	let (fill, label) = if let (Some(fill), Some(label)) = (d.fill, d.label) {
		(fill, label)
	} else {
		let track = ui.create(Tag::Div);
		ui.add_class(track, "track");
		let fill = ui.create(Tag::Div);
		ui.add_class(fill, "fill");
		ui.append(track, fill);
		ui.append(el, track);
		let label = ui.create(Tag::Span);
		ui.add_class(label, "lbl");
		ui.append(el, label);
		ui.set_attr(el, "role", "progressbar");
		ui.set_attr(el, "aria-valuemin", "0");
		ui.set_attr(el, "aria-valuemax", "100");
		d.fill = Some(fill);
		d.label = Some(label);
		(fill, label)
	};
	if let Some(v) = p.num("value") {
		let pct = (v.clamp(0.0, 1.0) * 100.0).round();
		ui.remove_class(el, "indeterminate");
		ui.set_style_prop(fill, "width", &format!("{pct}%"));
		ui.set_attr(el, "aria-valuenow", format!("{pct}"));
	} else {
		ui.add_class(el, "indeterminate");
		ui.remove_attr(el, "aria-valuenow");
	}
	let spans = p.text("label");
	text::render(ui, label, &spans);
	ui.toggle_class(label, "sf-hidden", spans.is_empty());
}

/// A drawn progress bar's parts.
#[derive(Default)]
struct Progress {
	/// The fill.
	fill:  Option<NodeId>,
	/// The label.
	label: Option<NodeId>,
}
