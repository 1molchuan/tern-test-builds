//! Sliders (`docs/src/elements/input.md`): `slider`, a value dragged along a
//! track, or a range (`value: [lo, hi]`) with two thumbs.
//!
//! Two looks (`variant`): `default` is kit's slider (`.sld`): a thin neutral
//! track and fill, a white thumb, the label left and the value right in mono.
//! `accent` puts the label and value over an accent-filled track with ticks,
//! a value bubble over the thumb while hovered or dragged, and the end values
//! under it.
//!
//! DOM: `div.sf.sf-slider[data-variant=default|accent][.range][.disabled][.
//! drag]` holds `span.sf-slider-label` (when labelled), `div.sf-slider-track`
//! and `span.sf-slider-value`. The track holds `div.sf-slider-rail` (with
//! `div.sf-slider-fill`, `div.sf-slider-ticks` of `i` ticks and the thumbs
//! `span.sf-slider-thumb.lo` / `.hi`, `role=slider`, each holding a
//! `span.sf-slider-bubble`) and `div.sf-slider-ends` (`span.lo`, `span.hi`).
//! The second thumb shows only on a range; the ends and the bubbles only in
//! `accent`; the held thumb gets `.held`.
//!
//! Values are clamped to `min`..=`max` and stepped from `min` by `step`
//! (without one, by a hundredth of the span's order of magnitude); a range's
//! ends are put in order and never cross.
//!
//! Pointer-only, like `el` controls: a press on the track moves the nearest
//! thumb there and a drag follows the pointer (pointer capture), all drawn
//! at once without taking the keys from the program. The release sends
//! `change` with the value (a number, or `[lo, hi]`) when it moved. The value
//! the user set stays drawn until the program's `value` changes from what was
//! last drawn, which wins. Disabled sliders and surfaces that do not listen
//! draw but do not move.

use serde_json::{Value, json};
use stencil_term::Node;
use stencil_ui::{
	Event, EventKind, HasUi, NodeId, PointerButton, Tag, Ui,
	css::{Length, Property as P},
};

use crate::{
	kinds::button,
	props::Props,
	view::{Cx, Mounted, Pass, State},
};

/// Ticks drawn at every `step` at most (more read as a comb, so none).
const STEP_TICKS: usize = 40;
/// Ticks a `ticks` count or list draws at most.
const MAX_TICKS: usize = 100;
/// Characters the value column is at least wide.
const VALUE_CHARS: usize = 7;
/// Decimals a value is ever shown or sent with.
const MAX_DECIMALS: usize = 6;

/// How the value reads (`format`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Format {
	/// The number with the step's decimals, then `unit`.
	#[default]
	Number,
	/// A fraction as a percentage (`0.72` → `72%`).
	Percent,
	/// Milliseconds as `200 ms`, `1.2 s`, `1 min 30 s`.
	Duration,
}

/// What the props ask for, besides the value.
#[derive(Clone, Debug, Default, PartialEq)]
struct Spec {
	/// Lowest value.
	min:      f64,
	/// Highest value (≥ `min`).
	max:      f64,
	/// Distance between values (> 0).
	step:     f64,
	/// Decimals a value carries (the step's and `min`'s).
	decimals: usize,
	/// How the value reads.
	format:   Format,
	/// Unit after a [`Format::Number`] value.
	unit:     String,
	/// Two thumbs.
	range:    bool,
	/// The `accent` look.
	accent:   bool,
	/// Draws but does not move.
	disabled: bool,
	/// Tick positions as fractions of the track.
	ticks:    Vec<f64>,
}

impl Spec {
	/// Reads `p`'s props.
	fn read(p: Props<'_>) -> Self {
		let min = p.num("min").unwrap_or(0.0);
		let max = p.num("max").unwrap_or(100.0).max(min);
		let given = p.num("step").filter(|s| *s > 0.0);
		let step = given.unwrap_or_else(|| default_step(max - min));
		let decimals = decimals(step).max(decimals(min)).min(MAX_DECIMALS);
		let format = match p.str("format") {
			Some("percent") => Format::Percent,
			Some("duration") => Format::Duration,
			_ => Format::Number,
		};
		let accent = p.str("variant") == Some("accent");
		let mut spec = Self {
			min,
			max,
			step,
			decimals,
			format,
			unit: p.str("unit").unwrap_or_default().trim().to_owned(),
			range: p.arr("value").len() >= 2,
			accent,
			disabled: button::disabled(p).is_some(),
			ticks: Vec::new(),
		};
		spec.ticks = spec.ticks(p.get("ticks"), given.is_some());
		spec
	}

	/// Tick fractions for the `ticks` prop: `true` at every step, a count of
	/// equal intervals, or a list of values; absent, every given `step` in
	/// the `accent` look. `false` draws none.
	fn ticks(&self, prop: Option<&Value>, stepped: bool) -> Vec<f64> {
		let span = self.max - self.min;
		if span <= 0.0 {
			return Vec::new();
		}
		let every_step = |cap: usize| {
			let n = (span / self.step + 1e-9).floor();
			if n < 1.0 || n > cap as f64 {
				return Vec::new();
			}
			let n = n as usize;
			let mut out: Vec<f64> = (0..=n).map(|i| i as f64 * self.step / span).collect();
			if out.last().is_some_and(|l| *l < 1.0 - 1e-9) {
				out.push(1.0);
			}
			out
		};
		match prop {
			None | Some(Value::Null) if self.accent && stepped => every_step(STEP_TICKS),
			Some(Value::Bool(true)) => every_step(MAX_TICKS),
			Some(Value::Number(n)) => {
				let n = n.as_f64().unwrap_or(0.0).floor();
				if !(1.0..=MAX_TICKS as f64).contains(&n) {
					return Vec::new();
				}
				let n = n as usize;
				(0..=n).map(|i| i as f64 / n as f64).collect()
			},
			Some(Value::Array(values)) => values
				.iter()
				.filter_map(Value::as_f64)
				.filter(|v| (self.min..=self.max).contains(v))
				.take(MAX_TICKS)
				.map(|v| (v - self.min) / span)
				.collect(),
			_ => Vec::new(),
		}
	}

	/// `v` clamped into the track and stepped from `min`, without float
	/// noise in the step's decimals.
	fn snap(&self, v: f64) -> f64 {
		let v = v.clamp(self.min, self.max);
		let n = ((v - self.min) / self.step).round();
		let stepped = (self.min + n * self.step).min(self.max);
		round_to(stepped, self.decimals)
	}

	/// The fraction of the track value `v` sits at.
	fn fraction(&self, v: f64) -> f64 {
		let span = self.max - self.min;
		if span <= 0.0 {
			0.0
		} else {
			((v - self.min) / span).clamp(0.0, 1.0)
		}
	}

	/// `v` as text.
	fn text(&self, v: f64) -> String {
		match self.format {
			Format::Number => {
				let prec = self.decimals;
				let n = format!("{v:.prec$}");
				let n = if n.starts_with('-') && n.trim_start_matches(['-', '0', '.']).is_empty() {
					n[1..].to_owned()
				} else {
					n
				};
				match self.unit.as_str() {
					"" => n,
					u if attaches(u) => format!("{n}{u}"),
					u => format!("{n} {u}"),
				}
			},
			Format::Percent => {
				let (p, prec) = (v * 100.0, self.decimals.saturating_sub(2));
				format!("{p:.prec$}%")
			},
			Format::Duration => duration(v),
		}
	}

	/// The value text for `vals` (one value, or `lo – hi`).
	fn value_text(&self, vals: [f64; 2]) -> String {
		if self.range {
			format!("{} – {}", self.text(vals[0]), self.text(vals[1]))
		} else {
			self.text(vals[0])
		}
	}

	/// The widest value text, in characters, so the value column keeps its
	/// width while dragging.
	fn widest(&self) -> usize {
		let one = [self.min, self.max, self.snap(f64::midpoint(self.min, self.max))]
			.iter()
			.map(|v| self.text(*v).chars().count())
			.max()
			.unwrap_or(0);
		if self.range { one * 2 + 3 } else { one }
	}

	/// The value of the `value` prop: one number, or two put in order;
	/// absent, `min`.
	fn value(&self, p: Props<'_>) -> [f64; 2] {
		let num = |v: Option<&Value>| v.and_then(Value::as_f64).filter(|v| v.is_finite());
		if self.range {
			let vals = p.arr("value");
			let a = self.snap(num(vals.first()).unwrap_or(self.min));
			let b = self.snap(num(vals.get(1)).unwrap_or(self.max));
			[a.min(b), a.max(b)]
		} else {
			let v = self.snap(num(p.get("value")).unwrap_or(self.min));
			[v, v]
		}
	}

	/// `vals` on the wire: a number, or `[lo, hi]`.
	fn wire(&self, vals: [f64; 2]) -> Value {
		if self.range {
			json!([number(vals[0]), number(vals[1])])
		} else {
			number(vals[0])
		}
	}
}

/// `v` as JSON: an integer when it is whole (Lua tells them apart).
fn number(v: f64) -> Value {
	if v.fract() == 0.0 && v.abs() < 9e15 {
		Value::from(v as i64)
	} else {
		json!(v)
	}
}

/// The step a slider without one moves by: a hundredth of the span's order of
/// magnitude (`0.01` over 0–1, `1` over 0–100, `10` over 0–2000).
fn default_step(span: f64) -> f64 {
	if span <= 0.0 {
		return 1.0;
	}
	// A division for negative powers, so `0.01` is the double nearest it
	// (and reads back with two decimals).
	let e = span.log10().floor() as i32 - 2;
	if e >= 0 {
		10f64.powi(e)
	} else {
		1.0 / 10f64.powi(-e)
	}
}

/// The decimals `x` is written with.
fn decimals(x: f64) -> usize {
	let s = format!("{}", x.abs());
	s.split_once('.').map_or(0, |(_, f)| f.len())
}

/// `v` rounded to `d` decimals.
fn round_to(v: f64, d: usize) -> f64 {
	let k = 10f64.powi(d as i32);
	let r = (v * k).round() / k;
	if r == 0.0 { 0.0 } else { r }
}

/// Whether unit `u` sits against the number (`72%`, `90°`, `2×`) instead of
/// after a space (`13 px`).
fn attaches(u: &str) -> bool {
	matches!(u, "%" | "‰" | "°" | "×" | "x" | "′" | "″" | "'" | "\"")
}

/// Milliseconds as `200 ms`, `1.2 s` or `1 min 30 s`.
fn duration(ms: f64) -> String {
	let trim = |x: f64| {
		let s = format!("{x:.2}");
		let s = s.trim_end_matches('0').trim_end_matches('.');
		if s == "-0" {
			"0".to_owned()
		} else {
			s.to_owned()
		}
	};
	let a = ms.abs();
	if a == 0.0 {
		"0".to_owned()
	} else if a < 1000.0 {
		format!("{} ms", trim(ms))
	} else if a < 60_000.0 {
		format!("{} s", trim(ms / 1000.0))
	} else {
		let sign = if ms < 0.0 { "-" } else { "" };
		let mins = (a / 60_000.0).floor();
		let secs = ((a - mins * 60_000.0) / 1000.0).round();
		if secs == 0.0 {
			format!("{sign}{mins} min")
		} else {
			format!("{sign}{mins} min {secs} s")
		}
	}
}

/// The elements a slider draws into.
#[derive(Clone, Copy)]
struct Dom {
	/// `span.sf-slider-label`, absent while there is no label.
	label:   Option<NodeId>,
	/// `div.sf-slider-track`: the pointer's.
	track:   NodeId,
	/// `div.sf-slider-rail`: what positions measure against.
	rail:    NodeId,
	/// `div.sf-slider-fill`.
	fill:    NodeId,
	/// `div.sf-slider-ticks`.
	ticks:   NodeId,
	/// The `lo` and `hi` thumbs.
	thumbs:  [NodeId; 2],
	/// Their bubbles.
	bubbles: [NodeId; 2],
	/// `div.sf-slider-ends`' two texts.
	ends:    [NodeId; 2],
	/// `span.sf-slider-value`.
	value:   NodeId,
}

/// A drag under way.
#[derive(Clone, Copy, Debug)]
struct Drag {
	/// The thumb held: 0 (`lo`, or the only one) or 1 (`hi`).
	thumb: usize,
	/// The value when the press came.
	from:  [f64; 2],
}

/// A slider's kind state.
#[derive(Default)]
struct Slider {
	/// Its elements, once built.
	dom:   Option<Dom>,
	/// The props drawn.
	spec:  Spec,
	/// The `label` drawn.
	label: String,
	/// The program's value last drawn.
	prop:  Option<[f64; 2]>,
	/// The value the user set, until the program's value changes.
	local: Option<[f64; 2]>,
	/// The drag under way.
	drag:  Option<Drag>,
}

impl Slider {
	/// The value shown.
	fn shown(&self) -> [f64; 2] {
		self.local.or(self.prop).unwrap_or([self.spec.min; 2])
	}
}

/// Appends a `<tag class=class>` to `parent`.
fn add<A: 'static>(ui: &mut Ui<A>, parent: NodeId, tag: Tag, class: &str) -> NodeId {
	let el = ui.create(tag);
	ui.add_class(el, class);
	ui.append(parent, el);
	el
}

/// Builds the slider's elements in `el` (the label comes with the props).
fn build<A: 'static>(ui: &mut Ui<A>, el: NodeId) -> Dom {
	let track = add(ui, el, Tag::Div, "sf-slider-track");
	let rail = add(ui, track, Tag::Div, "sf-slider-rail");
	let fill = add(ui, rail, Tag::Div, "sf-slider-fill");
	let ticks = add(ui, rail, Tag::Div, "sf-slider-ticks");
	ui.set_attr(ticks, "aria-hidden", "true");
	let mut thumbs = [track; 2];
	let mut bubbles = [track; 2];
	for (i, end) in ["lo", "hi"].into_iter().enumerate() {
		let thumb = add(ui, rail, Tag::Span, "sf-slider-thumb");
		ui.add_class(thumb, end);
		ui.set_attr(thumb, "role", "slider");
		ui.set_attr(thumb, "aria-orientation", "horizontal");
		let bubble = add(ui, thumb, Tag::Span, "sf-slider-bubble");
		ui.set_attr(bubble, "aria-hidden", "true");
		thumbs[i] = thumb;
		bubbles[i] = bubble;
	}
	let row = add(ui, track, Tag::Div, "sf-slider-ends");
	ui.set_attr(row, "aria-hidden", "true");
	let ends = [add(ui, row, Tag::Span, "lo"), add(ui, row, Tag::Span, "hi")];
	let value = add(ui, el, Tag::Span, "sf-slider-value");
	// The thumbs speak the value (`aria-valuetext`).
	ui.set_attr(value, "aria-hidden", "true");
	Dom { label: None, track, rail, fill, ticks, thumbs, bubbles, ends, value }
}

/// Builds or patches a `slider` node.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	let el = m.el;
	if pass.first {
		let dom = build(cx.ui, el);
		m.state::<Slider>().dom = Some(dom);
		let track = dom.track;
		let id = node.id().to_owned();
		let (down, over) = (id.clone(), id.clone());
		cx.on(track, EventKind::PointerDown, move |st, ui, ev| press(st, ui, ev, &down));
		cx.on(track, EventKind::PointerMove, move |st, ui, ev| follow(st, ui, ev, &over));
		for kind in [EventKind::PointerUp, EventKind::PointerCancel, EventKind::LostPointerCapture] {
			let up = id.clone();
			cx.on(track, kind, move |st, ui, _| release(st, ui, &up));
		}
		// A click on the track is the slider's, not a row's or card's around it.
		cx.on(track, EventKind::Click, |_: &mut State, _ui, ev| ev.stop());
	}
	if !pass.props {
		return;
	}
	let p = Props(node.props());
	let spec = Spec::read(p);
	let prop = spec.value(p);
	let label = p.str("label").unwrap_or_default().to_owned();
	let reason = button::disabled(p)
		.filter(|r| !r.is_empty())
		.map(str::to_owned);
	let sl = m.state::<Slider>();
	let Some(mut dom) = sl.dom else {
		return;
	};
	// The program's change of `value` (or of what it means) wins over the
	// user's drag.
	if sl.prop != Some(prop) || sl.spec.range != spec.range {
		sl.local = None;
	}
	sl.prop = Some(prop);
	if let Some(local) = &mut sl.local {
		*local = [spec.snap(local[0]), spec.snap(local[1])];
	}
	let ui = &mut *cx.ui;
	if pass.first || sl.label != label {
		dom.label = relabel(ui, el, dom, &label);
		sl.label = label;
		sl.dom = Some(dom);
	}
	if pass.first || sl.spec != spec {
		restyle(ui, el, dom, &spec);
		sl.spec = spec;
	}
	for (i, thumb) in dom.thumbs.into_iter().enumerate() {
		let name = match (sl.spec.range, i, sl.label.as_str()) {
			(false, _, "") => String::new(),
			(false, _, l) => l.to_owned(),
			(true, 0, "") => "Minimum".to_owned(),
			(true, _, "") => "Maximum".to_owned(),
			(true, 0, l) => format!("{l}, minimum"),
			(true, _, l) => format!("{l}, maximum"),
		};
		if name.is_empty() {
			ui.remove_attr(thumb, "aria-label");
		} else {
			ui.set_attr(thumb, "aria-label", name);
		}
	}
	match reason {
		Some(r) => ui.set_attr(dom.track, "title", r),
		None => ui.remove_attr(dom.track, "title"),
	}
	draw(ui, sl);
}

/// Shows `label` before the track (none when empty); returns its element.
fn relabel<A: 'static>(ui: &mut Ui<A>, el: NodeId, dom: Dom, label: &str) -> Option<NodeId> {
	match (dom.label, label.is_empty()) {
		(Some(l), true) => {
			ui.remove(l);
			None
		},
		(Some(l), false) => {
			ui.set_text(l, label);
			Some(l)
		},
		(None, false) => {
			let l = ui.create(Tag::Span);
			ui.add_class(l, "sf-slider-label");
			ui.set_text(l, label);
			ui.insert_before(el, l, Some(dom.track));
			Some(l)
		},
		(None, true) => None,
	}
}

/// Draws what `spec` asks for besides the value: look, ticks, end values,
/// the value column's width and the thumbs' bounds.
fn restyle<A: 'static>(ui: &mut Ui<A>, el: NodeId, dom: Dom, spec: &Spec) {
	ui.set_attr(el, "data-variant", if spec.accent { "accent" } else { "default" });
	ui.toggle_class(el, "range", spec.range);
	ui.toggle_class(el, "disabled", spec.disabled);
	ui.toggle_class(el, "ticked", !spec.ticks.is_empty());
	ui.clear_children(dom.ticks);
	for t in &spec.ticks {
		let tick = add(ui, dom.ticks, Tag::I, "sf-slider-tick");
		ui.style(tick).set(P::Left, Length::Percent(pct(*t)));
	}
	ui.set_text(dom.ends[0], &spec.text(spec.min));
	ui.set_text(dom.ends[1], &spec.text(spec.max));
	// Mono digits are 0.6em wide (`ch` reads as 0.5em here); at least seven,
	// so a column of sliders with short values lines its tracks up.
	let width = spec.widest().max(VALUE_CHARS) as f32 * 0.6;
	ui.style(dom.value).set(P::MinWidth, Length::Em(width));
	for (i, thumb) in dom.thumbs.into_iter().enumerate() {
		ui.set_attr(thumb, "aria-valuemin", number(spec.min).to_string());
		ui.set_attr(thumb, "aria-valuemax", number(spec.max).to_string());
		ui.set_attr(thumb, "aria-disabled", if spec.disabled { "true" } else { "false" });
		if i == 1 {
			ui.set_attr(thumb, "aria-hidden", if spec.range { "false" } else { "true" });
		}
	}
}

/// Fraction `t` as a CSS percentage.
const fn pct(t: f64) -> f32 {
	(t * 100.0) as f32
}

/// Draws `sl`'s shown value: fill, thumbs, bubbles, value text and ARIA.
fn draw<A: 'static>(ui: &mut Ui<A>, sl: &Slider) {
	let Some(dom) = sl.dom else {
		return;
	};
	let spec = &sl.spec;
	let vals = sl.shown();
	let [a, b] = [spec.fraction(vals[0]), spec.fraction(vals[1])];
	let (from, to) = if spec.range { (a, b) } else { (0.0, a) };
	ui.style(dom.fill)
		.set(P::Left, Length::Percent(pct(from)))
		.set(P::Width, Length::Percent(pct(to - from)));
	let held = sl.drag.map(|d| d.thumb);
	let parts = dom
		.thumbs
		.into_iter()
		.zip(dom.bubbles)
		.zip(vals.into_iter().zip([a, b]));
	for (i, ((thumb, bubble), (v, t))) in parts.enumerate() {
		ui.style(thumb).set(P::Left, Length::Percent(pct(t)));
		let text = spec.text(v);
		ui.set_text(bubble, &text);
		ui.set_attr(thumb, "aria-valuenow", number(v).to_string());
		ui.set_attr(thumb, "aria-valuetext", text);
		ui.toggle_class(thumb, "held", held == Some(i));
	}
	ui.set_text(dom.value, &spec.value_text(vals));
	ui.toggle_class(dom.value, "min", vals == [spec.min; 2]);
}

/// The value at window x `x` along slider `sl`'s rail.
fn at<A: 'static>(ui: &mut Ui<A>, sl: &Slider, x: f32) -> Option<f64> {
	let dom = sl.dom?;
	let r = ui.rect(dom.rail);
	let t = f64::from(((x - r.x) / r.w.max(1.0)).clamp(0.0, 1.0));
	let spec = &sl.spec;
	Some(spec.snap(spec.min + t * (spec.max - spec.min)))
}

/// Moves thumb `thumb` of `vals` to `v`, never past the other one.
const fn moved(range: bool, vals: [f64; 2], thumb: usize, v: f64) -> [f64; 2] {
	match (range, thumb) {
		(false, _) => [v, v],
		(true, 0) => [v.min(vals[1]), vals[1]],
		(true, _) => [vals[0], v.max(vals[0])],
	}
}

/// A press on slider `id`'s track: the nearest thumb jumps under the
/// pointer and holds it until the release.
fn press<A: 'static>(st: &mut State, ui: &mut Ui<A>, ev: &mut Event, id: &str) {
	if ev.button != PointerButton::Primary {
		return;
	}
	// Pointer-only: the press leaves the keys with the program.
	ev.keep_focus();
	let listens = st.listens;
	let Some(m) = st.nodes.get_mut(id) else {
		return;
	};
	let el = m.el;
	let sl = m.state::<Slider>();
	if !listens || sl.spec.disabled {
		return;
	}
	let Some(v) = at(ui, sl, ev.x) else {
		return;
	};
	ev.prevent();
	let vals = sl.shown();
	let thumb = if sl.spec.range {
		nearest(&sl.spec, vals, v)
	} else {
		0
	};
	sl.drag = Some(Drag { thumb, from: vals });
	sl.local = Some(moved(sl.spec.range, vals, thumb, v));
	if let Some(dom) = sl.dom {
		ui.set_pointer_capture(dom.track);
	}
	ui.add_class(el, "drag");
	draw(ui, sl);
}

/// Which thumb of a range at `vals` a press at value `v` takes: the nearer
/// one; on a tie (the thumbs together), the one that can move toward `v`.
fn nearest(spec: &Spec, vals: [f64; 2], v: f64) -> usize {
	let (d0, d1) = ((v - vals[0]).abs(), (v - vals[1]).abs());
	if d0 < d1 {
		0
	} else {
		usize::from(d1 < d0 || v > vals[1] || vals[1] < spec.max)
	}
}

/// The pointer moved over (or, captured, beyond) slider `id`'s track: a held
/// thumb follows it.
fn follow<A: 'static>(st: &mut State, ui: &mut Ui<A>, ev: &Event, id: &str) {
	let Some(m) = st.nodes.get_mut(id) else {
		return;
	};
	let sl = m.state::<Slider>();
	let Some(mut drag) = sl.drag else {
		return;
	};
	let Some(v) = at(ui, sl, ev.x) else {
		return;
	};
	let vals = sl.shown();
	// Thumbs together: the one on the side the pointer goes moves.
	if sl.spec.range && vals[0] == vals[1] && v != vals[0] {
		drag.thumb = usize::from(v > vals[1]);
		sl.drag = Some(drag);
	}
	let next = moved(sl.spec.range, vals, drag.thumb, v);
	if next != vals {
		sl.local = Some(next);
		draw(ui, sl);
	}
}

/// The press on slider `id` ended: `change` with the value when it moved.
fn release<A: 'static>(st: &mut State, ui: &mut Ui<A>, id: &str) {
	let Some(m) = st.nodes.get_mut(id) else {
		return;
	};
	let el = m.el;
	let sl = m.state::<Slider>();
	let Some(drag) = sl.drag.take() else {
		return;
	};
	ui.remove_class(el, "drag");
	draw(ui, sl);
	let vals = sl.shown();
	if vals == drag.from {
		return;
	}
	let value = sl.spec.wire(vals);
	st.event(json!({ "ev": "change", "id": id, "value": value }));
	st.dirty = true;
}
