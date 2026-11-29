//! omp's Work Tape (`omp.tape`, host feature `tray`): the fleet over time.
//!
//! omp opens it on `fleet.tape=on` (the tray's Tape button, `/hub`) as the one
//! child of a full-size modal overlay (`omp.overlay.tape`), and draws it in
//! no terminal. `omp.tape` (a `col`, props `start` and `now` in ms epoch,
//! `follow`) holds one `omp.tape.lane` per fleet item in the glance's order
//! (props `ref`, `name`, `kind` `agent`|`job`, `status` in the fleet's
//! grammar, optional `meta`), each holding its `omp.tape.span` leaves (props
//! `t0`, `t1` (none while open), `state` `run`|`ok`|`err`, `label`, an
//! optional `target` `{kind: file|agent|job|url, value, line?}`). The Tape
//! draws its children itself ([`crate::kinds::Children::Own`]): they are
//! data, none of them is mounted.
//!
//! What it shows: a head (Work Tape, a LIVE badge while the cursor follows
//! the live edge, Back to Glance; lanes, elapsed time and how many failed,
//! Follow live), the lanes (a name column with the state's glyph and
//! `meta`, else the lane's own duration, and a track where every span is a
//! block from `t0` to `t1`, or to `now` while open, on an axis from `start`
//! to `now` whose right edge is the live edge), the time cursor's foot (its
//! time, whether it follows, the keys, a scrubber), and the moment inspector
//! beside them: the span of the selected lane under the cursor ([`moment`]),
//! its state, label and times, and its door ([`door`]), plus Retry for a
//! failed lane and Open thread.
//!
//! Time maps to x linearly over the axis ([`frac`]); the cursor sits at the
//! live edge (following) until moved: a press or drag on a track or the
//! scrubber puts it under the pointer (a press on a lane selects it too),
//! ←/→ step it 30 s ([`step`]), Home goes to the start, End and Follow live
//! back to the live edge; reaching the live edge follows again. ↑/↓ move the
//! lane selection ([`lane_step`]), which rests on the first lane and keeps
//! to its `ref` as lanes come and go.
//!
//! What it sends, all on the `omp.tape` node: ↵ on a lane (or a double click,
//! or Open thread) `tray.thread=<ref>` then `fleet.tape=off`; Esc and Back
//! `fleet.tape=off`; the door of an agent or job target likewise
//! `tray.thread=<value>` then `fleet.tape=off`, while a file door asks the
//! host to open the file ([`Output::Open`], `path#L<line>`, resolved against
//! the pane's cwd) and a link door its URL, the Tape staying open; Retry
//! `tray.retry=<ref>`.
//!
//! DOM: `div.sf-col.sf-tape[data-role=omp.tape][.follow][.drag][.empty]`
//! holds:
//! - `div.sf-tape-main`: `div.sf-tape-head` (`div.sf-tape-top`: `h1`,
//!   `span.sf-tape-live`, `button.sf-tape-back`; `div.sf-tape-sub`:
//!   `span.sf-tape-n`, `span.sf-tape-el`, `span.sf-tape-failed`,
//!   `button.sf-tape-follow`), `div.sf-tape-body` (`div.sf-tape-axis` with
//!   `div.sf-tape-ticks`, `div.sf-tape-grid[role=listbox]` with
//!   `div.sf-tape-curbox` (`i.sf-tape-edge`, `i.sf-tape-cur`) and the lanes,
//!   `div.sf-tape-none`), `div.sf-tape-foot` (`div.sf-tape-foot-top`,
//!   `div.sf-tape-scrub` with `i.fill`, `i.knob`);
//! - a lane: `div.sf-tape-lane[role=option][data-status][data-kind]
//!   [aria-selected]` holding `div.sf-tape-label` (`div.sf-tape-name`,
//!   `div.sf-tape-meta`) and `div.sf-tape-track` of
//!   `div.sf-tape-span[data-state][.open][.at][.narrow][.tiny]`;
//! - `aside.sf-tape-insp`: the moment, the door (`button.sf-tape-door`) and
//!   `div.sf-tape-acts`.
//!
//! The cursor's place is `--at` on the root, a span's `--a` and `--b`
//! (fractions of the axis).

use std::borrow::Cow;

use serde_json::json;
use stencil_i18n::tr;
use stencil_term::{Document, Kind, Node};
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, HasUi, Key, NodeId, ScrollBlock, Tag, Ui};

use crate::{
	fleet::{self, Status},
	kinds::chips,
	props::Props,
	view::{Cx, FitWhen, Mounted, Output, Pass, State},
};

/// The Tape's role.
pub const ROLE: &str = "omp.tape";
/// A lane's role.
const LANE: &str = "omp.tape.lane";
/// A span's role.
const SPAN: &str = "omp.tape.span";
/// How far ←/→ move the cursor (ms).
pub const STEP_MS: f64 = 30_000.0;
/// How close to the live edge a dragged cursor follows it again (ms).
const EDGE_MS: f64 = 1_000.0;
/// Axis tick steps (ms), the first giving at most [`MAX_TICKS`] ticks wins.
const TICK_STEPS: [f64; 16] = [
	10e3, 15e3, 30e3, 60e3, 120e3, 180e3, 300e3, 600e3, 900e3, 1_800e3, 3_600e3, 7_200e3, 10_800e3,
	21_600e3, 43_200e3, 86_400e3,
];
/// Spans narrower than this (px) show their glyph alone.
const NARROW_W: f32 = 64.0;
/// Spans narrower than this (px) show their color alone.
const TINY_W: f32 = 24.0;
/// Most ticks on the axis, the live edge's label aside.
const MAX_TICKS: f64 = 5.0;
/// The share of the axis kept clear of ticks before the live edge's label.
const NOW_CLEAR: f64 = 0.92;

/// Whether `node` is a Tape.
pub fn is_tape(node: &Node) -> bool {
	node.kind() == Kind::Col && Props(node.props()).str("role") == Some(ROLE)
}

/// How a span went.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SpanState {
	/// Under way.
	#[default]
	Run,
	/// Went well.
	Ok,
	/// Failed.
	Err,
}

impl SpanState {
	/// The wire value; anything unknown is under way.
	fn parse(s: Option<&str>) -> Self {
		match s {
			Some("ok") => Self::Ok,
			Some("err") => Self::Err,
			_ => Self::Run,
		}
	}

	/// The wire value (`data-state`).
	const fn name(self) -> &'static str {
		match self {
			Self::Run => "run",
			Self::Ok => "ok",
			Self::Err => "err",
		}
	}

	/// The fleet state it reads as.
	const fn status(self) -> Status {
		match self {
			Self::Run => Status::Running,
			Self::Ok => Status::Done,
			Self::Err => Status::Failed,
		}
	}
}

/// What a span's target is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TargetKind {
	/// A file, relative to the pane's cwd or absolute.
	File,
	/// An agent, by its ref.
	Agent,
	/// A background job, by its ref.
	Job,
	/// A URL.
	Url,
}

/// What a span is about: its door.
#[derive(Clone, Debug, PartialEq)]
struct Target {
	/// What it is.
	kind:  TargetKind,
	/// The path, ref or URL.
	value: String,
	/// A file's line.
	line:  Option<u64>,
}

impl Target {
	/// Reads a span's `target`; `None` without a known kind and a value.
	fn parse(p: Props<'_>) -> Option<Self> {
		let kind = match p.str("kind")? {
			"file" => TargetKind::File,
			"agent" => TargetKind::Agent,
			"job" => TargetKind::Job,
			"url" => TargetKind::Url,
			_ => return None,
		};
		let value = p.str("value").filter(|v| !v.is_empty())?.to_owned();
		let line = p.num("line").filter(|l| *l >= 1.0).map(|l| l as u64);
		Some(Self { kind, value, line })
	}
}

/// One stretch of an item's work.
#[derive(Clone, Debug, PartialEq)]
struct Span {
	/// When it started (ms epoch).
	t0:     f64,
	/// When it ended; `None` while it is under way.
	t1:     Option<f64>,
	/// How it went.
	state:  SpanState,
	/// What it was, in a short sentence.
	label:  String,
	/// What it was about.
	target: Option<Target>,
}

impl Span {
	/// When it ends on an axis ending at `now`: an open span runs to it.
	fn end(&self, now: f64) -> f64 {
		self.t1.unwrap_or(now).max(self.t0)
	}
}

/// One fleet item and its spans.
#[derive(Clone, Debug, Default, PartialEq)]
struct Lane {
	/// Its ref: what `tray.thread` names.
	r#ref:  String,
	/// Its name.
	name:   String,
	/// A background job (else an agent).
	job:    bool,
	/// Its state.
	status: Status,
	/// Its one-line facts (`6m 08s · $0.34`), when omp sends them.
	meta:   Option<String>,
	/// Its spans, oldest first.
	spans:  Vec<Span>,
}

impl Lane {
	/// The time from its first span's start to its last one's end.
	fn took(&self, now: f64) -> Option<f64> {
		let first = self.spans.iter().map(|s| s.t0).reduce(f64::min)?;
		let last = self.spans.iter().map(|s| s.end(now)).reduce(f64::max)?;
		Some(last - first)
	}
}

/// Where a door goes.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Door {
	/// The host opens this path or URL ([`Output::Open`]).
	Open(String),
	/// omp unfolds this item's thread (`tray.thread`), closing the Tape.
	Thread(String),
}

/// The door of `span` in `lane`: its target, else the lane's own thread.
fn door(lane: &Lane, span: Option<&Span>) -> Door {
	let Some(t) = span.and_then(|s| s.target.as_ref()) else {
		return Door::Thread(lane.r#ref.clone());
	};
	match t.kind {
		TargetKind::File => Door::Open(match t.line {
			Some(line) => format!("{}#L{line}", t.value),
			None => t.value.clone(),
		}),
		TargetKind::Url => Door::Open(t.value.clone()),
		TargetKind::Agent | TargetKind::Job => Door::Thread(t.value.clone()),
	}
}

/// Where `t` sits on the axis from `start` to `now`, in `0..=1`; an axis
/// without length is all live edge.
fn frac(t: f64, start: f64, now: f64) -> f32 {
	let len = now - start;
	if len <= 0.0 {
		return 1.0;
	}
	((t - start) / len).clamp(0.0, 1.0) as f32
}

/// The time at `f` along the axis from `start` to `now` (the inverse of
/// [`frac`]).
fn time_at(f: f32, start: f64, now: f64) -> f64 {
	start + f64::from(f.clamp(0.0, 1.0)) * (now - start).max(0.0)
}

/// The cursor put at `t` (a press, a drag): `None` (following) at or near
/// the live edge.
fn cursor_at(t: f64, start: f64, now: f64) -> Option<f64> {
	let t = t.clamp(start.min(now), now);
	(t < now - EDGE_MS).then_some(t)
}

/// The cursor `cursor` (`None`: at the live edge) moved `dir` steps of
/// [`STEP_MS`], kept on the axis; `None` once it reaches the live edge.
fn step(cursor: Option<f64>, dir: i32, start: f64, now: f64) -> Option<f64> {
	let at = cursor.unwrap_or(now);
	let to = (at + f64::from(dir) * STEP_MS).clamp(start.min(now), now);
	(to < now).then_some(to)
}

/// The lane selection `at` moved `dir` lanes of `n`, kept to them; the
/// first lane when none was selected.
fn lane_step(at: Option<usize>, dir: i32, n: usize) -> Option<usize> {
	let last = n.checked_sub(1)?;
	Some(match at {
		None => 0,
		Some(i) if dir < 0 => i.saturating_sub(dir.unsigned_abs() as usize),
		Some(i) => (i + dir as usize).min(last),
	})
}

/// The span the inspector shows at `at` (axis ending at `now`): the
/// latest-started one covering `at`, else the last one that ended by then;
/// `None` before the lane's first span.
fn moment(spans: &[Span], at: f64, now: f64) -> Option<usize> {
	let mut covering: Option<usize> = None;
	let mut before: Option<usize> = None;
	for (i, s) in spans.iter().enumerate() {
		if s.t0 > at {
			continue;
		}
		if at <= s.end(now) {
			if covering.is_none_or(|c| spans[c].t0 <= s.t0) {
				covering = Some(i);
			}
		} else if before.is_none_or(|b| spans[b].end(now) <= s.end(now)) {
			before = Some(i);
		}
	}
	covering.or(before)
}

/// The axis ticks for an axis `len` ms long: offsets from its start, the
/// live edge's own label aside.
fn ticks(len: f64) -> Vec<f64> {
	if len <= 0.0 {
		return vec![0.0];
	}
	let step = TICK_STEPS
		.into_iter()
		.find(|s| len / s <= MAX_TICKS)
		.unwrap_or(TICK_STEPS[TICK_STEPS.len() - 1]);
	(0..=MAX_TICKS as u32 + 1)
		.map(|k| f64::from(k) * step)
		.take_while(|t| *t < len * NOW_CLEAR)
		.collect()
}

/// `ms` after the axis start as a clock: `05:30`, `1:02:05`.
fn clock(ms: f64) -> String {
	let s = (ms.max(0.0) / 1000.0).floor() as u64;
	let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
	if h > 0 {
		format!("{h}:{m:02}:{s:02}")
	} else {
		format!("{m:02}:{s:02}")
	}
}

/// `ms` as a duration: `12s`, `4m 11s`, `1h 02m`.
fn duration(ms: f64) -> String {
	let s = (ms.max(0.0) / 1000.0).round() as u64;
	match s {
		0..60 => format!("{s}s"),
		60..3600 => format!("{}m {:02}s", s / 60, s % 60),
		_ => format!("{}h {:02}m", s / 3600, s / 60 % 60),
	}
}

/// Reads the Tape's data: its axis (`start`, `now`), `follow` and lanes.
fn read(doc: &Document, node: &Node) -> (f64, f64, Option<bool>, Vec<Lane>) {
	let p = Props(node.props());
	let mut lanes = Vec::new();
	for id in node.children() {
		let Some(lane) = doc.get(id) else { continue };
		let lp = Props(lane.props());
		if lp.str("role") != Some(LANE) {
			continue;
		}
		let spans = lane
			.children()
			.iter()
			.filter_map(|id| doc.get(id))
			.filter_map(|s| {
				let sp = Props(s.props());
				if sp.str("role") != Some(SPAN) {
					return None;
				}
				Some(Span {
					t0:     sp.num("t0")?,
					t1:     sp.num("t1"),
					state:  SpanState::parse(sp.str("state")),
					label:  sp.str("label").unwrap_or_default().to_owned(),
					target: sp.obj("target").and_then(Target::parse),
				})
			})
			.collect();
		let r#ref = lp.str("ref").unwrap_or(id).to_owned();
		lanes.push(Lane {
			name: lp.str("name").unwrap_or(&r#ref).to_owned(),
			r#ref,
			job: lp.str("kind") == Some("job"),
			status: Status::parse(lp.str("status").unwrap_or_default()),
			meta: lp.str("meta").filter(|m| !m.is_empty()).map(str::to_owned),
			spans,
		});
	}
	let spans = || lanes.iter().flat_map(|l| l.spans.iter());
	let now = p
		.num("now")
		.or_else(|| spans().map(|s| s.t1.unwrap_or(s.t0)).reduce(f64::max))
		.unwrap_or(0.0);
	let start = p
		.num("start")
		.or_else(|| spans().map(|s| s.t0).reduce(f64::min))
		.unwrap_or(now)
		.min(now);
	(start, now, p.bool("follow"), lanes)
}

/// A drawn span.
struct SpanEl {
	/// Its block.
	el:    NodeId,
	/// Its glyph and label.
	glyph: NodeId,
	label: NodeId,
	/// The span it shows, its place on the axis and whether it is the moment.
	shown: Option<(Span, f32, f32, bool)>,
	/// How much of it shows at its width ([`Fits`]).
	fits:  Fits,
}

/// How much of a span shows at its drawn width.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Fits {
	/// Its glyph and label.
	#[default]
	All,
	/// Its glyph alone (`.narrow`).
	Glyph,
	/// Its color alone (`.tiny`).
	Bare,
}

impl Fits {
	/// What a span `w` px wide shows.
	fn of(w: f32) -> Self {
		if w < TINY_W {
			Self::Bare
		} else if w < NARROW_W {
			Self::Glyph
		} else {
			Self::All
		}
	}
}

/// A drawn lane.
struct Row {
	/// Its ref.
	r#ref: String,
	/// Its row.
	el:    NodeId,
	/// Its name column's glyph, name and meta.
	glyph: NodeId,
	name:  NodeId,
	meta:  NodeId,
	/// Its track and spans.
	track: NodeId,
	spans: Vec<SpanEl>,
	/// The lane it shows and whether it is selected.
	shown: Option<(Lane, bool)>,
	/// Its meta as drawn.
	facts: String,
}

/// The inspector's parts.
struct Insp {
	badge:  NodeId,
	title:  NodeId,
	meta:   NodeId,
	door:   NodeId,
	d_icon: NodeId,
	d_val:  NodeId,
	d_sub:  NodeId,
	retry:  NodeId,
	open:   NodeId,
	/// The door's icon drawn.
	icon:   Option<Icon>,
}

/// The parts [`build`] makes.
struct Dom {
	live:    NodeId,
	n:       NodeId,
	elapsed: NodeId,
	failed:  NodeId,
	follow:  NodeId,
	ticks:   NodeId,
	grid:    NodeId,
	none:    NodeId,
	time:    NodeId,
	mode:    NodeId,
	scrub:   NodeId,
	insp:    Insp,
}

/// A drag of the cursor under way: what x maps against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Drag {
	/// A lane's track (the axis column).
	Track,
	/// The foot's scrubber.
	Scrub,
}

/// A drawn Tape.
#[derive(Default)]
pub struct Tape {
	/// The root element.
	root:   Option<NodeId>,
	dom:    Option<Dom>,
	/// The axis and lanes as last read.
	start:  f64,
	now:    f64,
	lanes:  Vec<Lane>,
	/// The selected lane's ref.
	sel:    Option<String>,
	/// The cursor's time; `None` follows the live edge.
	cursor: Option<f64>,
	/// The `follow` prop as last read.
	follow: Option<bool>,
	/// A cursor drag under way.
	drag:   Option<Drag>,
	rows:   Vec<Row>,
	/// The ticks drawn: their offsets and the axis length they were for.
	drawn:  (Vec<f64>, f64),
	/// The keyboard came to it once it was laid out.
	keyed:  bool,
}

impl Tape {
	/// The selected lane's index: its ref's, else the first lane.
	fn sel_index(&self) -> Option<usize> {
		self
			.sel
			.as_ref()
			.and_then(|r| self.lanes.iter().position(|l| &l.r#ref == r))
			.or_else(|| (!self.lanes.is_empty()).then_some(0))
	}

	/// The selected lane.
	fn lane(&self) -> Option<&Lane> {
		self.sel_index().map(|i| &self.lanes[i])
	}

	/// The cursor's time.
	fn at(&self) -> f64 {
		self.cursor.unwrap_or(self.now)
	}

	/// The span the inspector shows.
	fn moment(&self) -> Option<&Span> {
		let lane = self.lane()?;
		moment(&lane.spans, self.at(), self.now).map(|i| &lane.spans[i])
	}

	/// Selects lane `i`.
	fn select(&mut self, i: usize) {
		if let Some(l) = self.lanes.get(i) {
			self.sel = Some(l.r#ref.clone());
		}
	}
}

/// The Tape `id`'s state, when drawn.
fn tape_mut<'s>(st: &'s mut State, id: &str) -> Option<&'s mut Tape> {
	st.nodes
		.get_mut(id)
		.and_then(|m| m.state.as_mut())
		.and_then(|s| s.downcast_mut::<Tape>())
}

/// Builds or patches the Tape (see the module docs).
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	let id = node.id().to_owned();
	if pass.first || m.get::<Tape>().is_none_or(|t| t.dom.is_none()) {
		let dom = build(cx, m.el, &id);
		let root = m.el;
		let t = m.state::<Tape>();
		*t = Tape { root: Some(root), dom: Some(dom), ..Tape::default() };
	}
	m.kids = Vec::new();
	// Fits its spans to their widths after each draw and as it resizes.
	m.fit = Some(FitWhen { box_size: true, resize: true, ..FitWhen::default() });
	let (start, now, follow, lanes) = read(cx.doc(), node);
	let t = m.state::<Tape>();
	t.start = start;
	t.now = now;
	t.lanes = lanes;
	// omp asking to follow (again) brings the cursor to the live edge.
	if follow == Some(true) && t.follow != Some(true) {
		t.cursor = None;
	}
	t.follow = follow;
	// A cursor the axis outgrew backwards (a new start) stays on it.
	if let Some(c) = t.cursor {
		t.cursor = cursor_at(c, start, now);
	}
	draw(cx.ui, t);
}

/// After a draw, laid out: takes the keyboard once it shows, and shows of
/// each span what its width holds ([`Fits`]).
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, _node: &Node, m: &mut Mounted) {
	let ui = &mut *cx.ui;
	let t = m.state::<Tape>();
	let Some(d) = t.dom.as_ref() else { return };
	if !t.keyed && ui.is_attached(d.grid) {
		ui.focus(d.grid);
		t.keyed = true;
	}
	let w = ui.rect(d.ticks).w;
	if w <= 0.0 {
		return;
	}
	for row in &mut t.rows {
		for s in &mut row.spans {
			let Some((_, a, b, _)) = s.shown else {
				continue;
			};
			let fits = Fits::of((b - a) * w);
			if fits != s.fits {
				ui.toggle_class(s.el, "narrow", fits == Fits::Glyph);
				ui.toggle_class(s.el, "tiny", fits == Fits::Bare);
				s.fits = fits;
			}
		}
	}
}

/// Whether the keyboard is in a Tape of the view (in its layer, `st`'s
/// third region): the host leaves it there.
pub fn focused<A: 'static>(st: &State, ui: &Ui<A>) -> bool {
	let layer = st.regions[2];
	ui.focused()
		.is_some_and(|f| ui.closest(f, ".sf-tape").is_some() && ui.ancestors(f).any(|a| a == layer))
}

/// Appends a `tag` with `class` to `parent`.
fn add<A: 'static>(ui: &mut Ui<A>, parent: NodeId, tag: Tag, class: &str) -> NodeId {
	let el = ui.create(tag);
	if !class.is_empty() {
		ui.add_class(el, class);
	}
	ui.append(parent, el);
	el
}

/// Appends a span of `text` with `class` to `parent`.
fn label<A: 'static>(ui: &mut Ui<A>, parent: NodeId, class: &str, text: &str) -> NodeId {
	let el = add(ui, parent, Tag::Span, class);
	ui.set_text(el, text);
	el
}

/// Appends a keycap.
fn kbd<A: 'static>(ui: &mut Ui<A>, parent: NodeId, key: &str) {
	let el = label(ui, parent, "kbd", key);
	ui.set_attr(el, "aria-hidden", "true");
}

/// A button with `class` and `text` in `parent`, sending what [`press`]
/// says for `what` when clicked.
fn button<A: HasUi>(
	cx: &mut Cx<'_, A>,
	parent: NodeId,
	class: &str,
	text: &str,
	id: &str,
	what: Press,
) -> NodeId {
	let b = add(cx.ui, parent, Tag::Button, class);
	if !text.is_empty() {
		label(cx.ui, b, "t", text);
	}
	let key = id.to_owned();
	cx.on(b, EventKind::Click, move |st, ui, ev| {
		ev.stop();
		press(st, ui, &key, what, ev);
	});
	b
}

/// What a control of the Tape does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Press {
	/// Close it (Back, Esc).
	Close,
	/// Back to the live edge.
	Follow,
	/// The moment's door.
	Door,
	/// The selected lane's thread.
	Thread,
	/// Retry the selected lane.
	Retry,
}

/// Builds the Tape's parts and their handlers.
fn build<A: HasUi>(cx: &mut Cx<'_, A>, el: NodeId, id: &str) -> Dom {
	let ui = &mut *cx.ui;
	ui.add_class(el, "sf-tape");
	ui.add_class(el, "follow");
	ui.set_attr(el, "aria-label", tr!("tape.title"));
	let main = add(ui, el, Tag::Div, "sf-tape-main");
	let head = add(ui, main, Tag::Div, "sf-tape-head");
	let top = add(ui, head, Tag::Div, "sf-tape-top");
	let h1 = add(ui, top, Tag::H1, "sf-tape-title");
	ui.set_text(h1, &tr!("tape.title"));
	let live = label(ui, top, "sf-tape-live", "");
	ui.set_attr(live, "data-status", "running");
	let g = fleet::glyph(ui, live, Status::Running);
	ui.add_class(g, "sf-tape-glyph");
	label(ui, live, "", &tr!("tape.live"));
	add(ui, top, Tag::Span, "sf-tape-gap");
	let back = button(cx, top, "sf-tape-back", &tr!("tape.back"), id, Press::Close);
	let ui = &mut *cx.ui;
	ui.set_attr(back, "title", tr!("tape.back_key"));
	kbd(ui, back, "Esc");
	let sub = add(ui, head, Tag::Div, "sf-tape-sub");
	let n = label(ui, sub, "sf-tape-n", "");
	let elapsed = label(ui, sub, "sf-tape-el", "");
	let failed = label(ui, sub, "sf-tape-failed", "");
	add(ui, sub, Tag::Span, "sf-tape-gap");
	let follow = button(cx, sub, "sf-tape-follow", &tr!("tape.follow"), id, Press::Follow);
	let ui = &mut *cx.ui;
	ui.set_attr(follow, "title", tr!("tape.follow_key"));

	let body = add(ui, main, Tag::Div, "sf-tape-body");
	let axis = add(ui, body, Tag::Div, "sf-tape-axis");
	label(ui, axis, "sf-tape-axis-h", &tr!("tape.axis"));
	let ticks = add(ui, axis, Tag::Div, "sf-tape-ticks");
	ui.set_attr(ticks, "aria-hidden", "true");
	let grid = add(ui, body, Tag::Div, "sf-tape-grid");
	ui.set_attr(grid, "role", "listbox");
	ui.set_attr(grid, "tabindex", "0");
	ui.set_attr(grid, "aria-label", tr!("tape.lanes_label"));
	let curbox = add(ui, grid, Tag::Div, "sf-tape-curbox");
	ui.set_attr(curbox, "aria-hidden", "true");
	add(ui, curbox, Tag::I, "sf-tape-edge");
	add(ui, curbox, Tag::I, "sf-tape-cur");
	let none = add(ui, body, Tag::Div, "sf-tape-none");
	ui.set_text(none, &tr!("tape.empty"));

	let foot = add(ui, main, Tag::Div, "sf-tape-foot");
	let ftop = add(ui, foot, Tag::Div, "sf-tape-foot-top");
	let time = add(ui, ftop, Tag::Strong, "sf-tape-time");
	let mode = label(ui, ftop, "sf-tape-mode", "");
	add(ui, ftop, Tag::Span, "sf-tape-gap");
	let keys = add(ui, ftop, Tag::Span, "sf-tape-keys");
	for (caps, what) in [
		(&["←", "→"][..], tr!("tape.key_scrub")),
		(&["↑", "↓"][..], tr!("tape.key_lane")),
		(&["↵"][..], tr!("tape.key_thread")),
		(&["Esc"][..], tr!("tape.key_glance")),
	] {
		let k = add(ui, keys, Tag::Span, "sf-tape-key");
		for cap in caps {
			kbd(ui, k, cap);
		}
		label(ui, k, "", &what);
	}
	let scrub = add(ui, foot, Tag::Div, "sf-tape-scrub");
	ui.set_attr(scrub, "role", "slider");
	ui.set_attr(scrub, "aria-label", tr!("tape.cursor_label"));
	add(ui, scrub, Tag::I, "fill");
	add(ui, scrub, Tag::I, "knob");

	let aside = add(ui, el, Tag::Aside, "sf-tape-insp");
	let eyebrow = label(ui, aside, "sf-tape-eyebrow", &tr!("tape.moment"));
	ui.set_attr(eyebrow, "role", "heading");
	let card = add(ui, aside, Tag::Div, "sf-tape-moment");
	// The state's shape, then its word.
	let badge = add(ui, card, Tag::Span, "sf-tape-badge");
	fleet::glyph(ui, badge, Status::Running);
	add(ui, badge, Tag::Span, "");
	let title = add(ui, card, Tag::H2, "sf-tape-insp-title");
	let meta = add(ui, card, Tag::Div, "sf-tape-insp-meta");
	label(ui, aside, "sf-tape-eyebrow", &tr!("tape.open_the_thing"));
	let door = button(cx, aside, "sf-tape-door", "", id, Press::Door);
	let ui = &mut *cx.ui;
	// The door's parts: its kind's icon, then what and where, then ↗.
	let d_icon = add(ui, door, Tag::Span, "sf-tape-door-ic");
	ui.set_attr(d_icon, "aria-hidden", "true");
	let words = add(ui, door, Tag::Span, "sf-tape-door-w");
	let d_val = add(ui, words, Tag::Span, "sf-tape-door-v");
	let d_sub = add(ui, words, Tag::Span, "sf-tape-door-s");
	let go = add(ui, door, Tag::Span, "sf-tape-door-go");
	ui.set_attr(go, "aria-hidden", "true");
	chips::append_icon(ui, go, Icon::Open);
	let acts = add(ui, aside, Tag::Div, "sf-tape-acts");
	let retry = button(cx, acts, "sf-tape-retry", " ", id, Press::Retry);
	let open = button(cx, acts, "sf-tape-open", &tr!("tape.open_thread"), id, Press::Thread);
	kbd(cx.ui, open, "↵");
	cx.ui.set_attr(open, "title", tr!("tape.open_thread_key"));

	let key = id.to_owned();
	cx.on(el, EventKind::KeyDown, move |st, ui, ev| keydown(st, ui, &key, ev));
	// A press on a track or the scrubber takes the cursor there; on a lane,
	// the lane too. The keyboard comes along.
	let key = id.to_owned();
	cx.on(grid, EventKind::PointerDown, move |st, ui, ev| down(st, ui, &key, ev, Drag::Track));
	let key = id.to_owned();
	cx.on(scrub, EventKind::PointerDown, move |st, ui, ev| down(st, ui, &key, ev, Drag::Scrub));
	for el in [grid, scrub] {
		let key = id.to_owned();
		cx.on(el, EventKind::PointerMove, move |st, ui, ev| {
			let Some(t) = tape_mut(st, &key) else { return };
			if let Some(drag) = t.drag {
				scrub_to(ui, t, drag, ev.x);
				draw(ui, t);
			}
		});
		for kind in [EventKind::PointerUp, EventKind::PointerCancel, EventKind::LostPointerCapture] {
			let key = id.to_owned();
			cx.on(el, kind, move |st, ui, _ev| {
				if let Some(t) = tape_mut(st, &key) {
					t.drag = None;
					if let Some(root) = t.root {
						ui.remove_class(root, "drag");
					}
				}
			});
		}
	}
	let key = id.to_owned();
	cx.on(grid, EventKind::DblClick, move |st, ui, ev| {
		if ui.closest(ev.target, ".sf-tape-lane").is_some() {
			ev.stop();
			press(st, ui, &key, Press::Thread, ev);
		}
	});
	Dom {
		live,
		n,
		elapsed,
		failed,
		follow,
		ticks,
		grid,
		none,
		time,
		mode,
		scrub,
		insp: Insp { badge, title, meta, door, d_icon, d_val, d_sub, retry, open, icon: None },
	}
}

/// A press on the grid or the scrubber: selects the lane under it (the
/// grid), and on a track or the scrubber puts the cursor under it and
/// starts a drag.
fn down<A: 'static>(st: &mut State, ui: &mut Ui<A>, id: &str, ev: &mut Event, on: Drag) {
	let Some(t) = tape_mut(st, id) else { return };
	let Some(d) = t.dom.as_ref() else { return };
	let grid = d.grid;
	if on == Drag::Track {
		let row = ui.closest(ev.target, ".sf-tape-lane");
		if let Some(i) = row.and_then(|r| t.rows.iter().position(|w| w.el == r)) {
			t.select(i);
		}
		if ui.closest(ev.target, ".sf-tape-track").is_none() {
			draw(ui, t);
			ui.focus(grid);
			return;
		}
	}
	ev.prevent();
	ui.focus(grid);
	t.drag = Some(on);
	if let Some(root) = t.root {
		ui.add_class(root, "drag");
	}
	ui.set_pointer_capture(ev.current);
	scrub_to(ui, t, on, ev.x);
	draw(ui, t);
}

/// Puts the cursor at viewport `x` over what `on` maps against.
fn scrub_to<A: 'static>(ui: &mut Ui<A>, t: &mut Tape, on: Drag, x: f32) {
	let Some(d) = t.dom.as_ref() else { return };
	let el = match on {
		Drag::Track => d.ticks,
		Drag::Scrub => d.scrub,
	};
	let r = ui.rect(el);
	if r.w <= 0.0 {
		return;
	}
	let f = (x - r.x) / r.w;
	t.cursor = cursor_at(time_at(f, t.start, t.now), t.start, t.now);
}

/// The Tape's keys (see the module docs).
fn keydown<A: 'static>(st: &mut State, ui: &mut Ui<A>, id: &str, ev: &mut Event) {
	let Some(k) = ev.key_press() else { return };
	if k.mods.primary || k.mods.secondary || k.mods.alt || k.mods.shift {
		return;
	}
	// A focused button takes ↵ itself.
	if k.key == Key::Enter && ui.closest(ev.target, "button").is_some() {
		return;
	}
	let what = match k.key {
		Key::Escape => Some(Press::Close),
		Key::Enter => Some(Press::Thread),
		Key::Left | Key::Right | Key::Up | Key::Down | Key::Home | Key::End => None,
		_ => return,
	};
	ev.prevent();
	ev.stop();
	if let Some(what) = what {
		press(st, ui, id, what, ev);
		return;
	}
	let Some(t) = tape_mut(st, id) else { return };
	match k.key {
		Key::Left => t.cursor = step(t.cursor, -1, t.start, t.now),
		Key::Right => t.cursor = step(t.cursor, 1, t.start, t.now),
		Key::Home => t.cursor = cursor_at(t.start, t.start, t.now),
		Key::End => t.cursor = None,
		_ => {
			let dir = if k.key == Key::Up { -1 } else { 1 };
			if let Some(i) = lane_step(t.sel_index(), dir, t.lanes.len()) {
				t.select(i);
				if let Some(row) = t.rows.get(i) {
					ui.scroll_into_view(row.el, ScrollBlock::Nearest);
				}
			}
		},
	}
	draw(ui, t);
}

/// Does what control `what` of the Tape `id` does.
fn press<A: 'static>(st: &mut State, ui: &mut Ui<A>, id: &str, what: Press, ev: &Event) {
	let Some(t) = tape_mut(st, id) else { return };
	let lane = t.lane().cloned();
	let act =
		|name: &str, value: String| json!({"ev": "action", "id": id, "act": name, "value": value});
	let close = act("fleet.tape", "off".to_owned());
	let mut out = Vec::new();
	match what {
		Press::Close => out.push(close),
		Press::Follow => {
			t.cursor = None;
			draw(ui, t);
		},
		Press::Thread => {
			if let Some(l) = lane {
				out.extend([act("tray.thread", l.r#ref), close]);
			}
		},
		Press::Door => {
			let Some(l) = lane else { return };
			match door(&l, t.moment()) {
				Door::Open(target) => {
					st.out.push(Output::Open { target, mods: ev.mods });
					st.dirty = true;
				},
				Door::Thread(r) => out.extend([act("tray.thread", r), close]),
			}
		},
		Press::Retry => {
			if let Some(l) = lane {
				out.push(act("tray.retry", l.r#ref));
			}
		},
	}
	if !out.is_empty() {
		for ev in out {
			st.event(ev);
		}
		st.dirty = true;
	}
}

/// Sets `el`'s text when it changed.
fn set<A: 'static>(ui: &mut Ui<A>, el: NodeId, text: &str) {
	if ui.text_content(el) != text {
		ui.set_text(el, text);
	}
}

/// Draws the Tape's state: the head, lanes, cursor and inspector.
fn draw<A: 'static>(ui: &mut Ui<A>, t: &mut Tape) {
	let (Some(root), Some(_)) = (t.root, t.dom.as_ref()) else {
		return;
	};
	let (start, now) = (t.start, t.now);
	let at = t.at();
	let sel = t.sel_index();
	if let Some(i) = sel {
		t.select(i);
	}
	ui.toggle_class(root, "follow", t.cursor.is_none());
	ui.toggle_class(root, "empty", t.lanes.is_empty());
	ui.style(root).var("--at", frac(at, start, now));
	draw_rows(ui, t, sel, at);
	let Some(d) = t.dom.as_ref() else { return };
	// The head.
	set(ui, d.n, &tr!("tape.lanes", count = t.lanes.len()));
	set(ui, d.elapsed, &tr!("tape.elapsed", time = duration(now - start)));
	let failed = t
		.lanes
		.iter()
		.filter(|l| l.status == Status::Failed)
		.count();
	set(
		ui,
		d.failed,
		&if failed > 0 {
			tr!("tape.failed_count", count = failed)
		} else {
			String::new()
		},
	);
	ui.toggle_class(d.failed, "sf-hidden", failed == 0);
	ui.set_attr(d.live, "aria-hidden", if t.cursor.is_none() { "false" } else { "true" });
	ui.set_attr(d.follow, "aria-pressed", if t.cursor.is_none() { "true" } else { "false" });
	// The axis.
	let len = now - start;
	if t.drawn.1 != len {
		let offs = ticks(len);
		if offs != t.drawn.0 || ui.children(d.ticks).is_empty() {
			for c in ui.children(d.ticks).to_vec() {
				ui.remove(c);
			}
			for &o in &offs {
				let s = label(ui, d.ticks, "sf-tape-tick", &clock(o));
				ui.style(s).var("--x", frac(start + o, start, now));
			}
			let s = label(ui, d.ticks, "sf-tape-tick", "");
			ui.add_class(s, "now");
			ui.style(s).var("--x", 1.0_f32);
			t.drawn.0 = offs;
		}
		let kids = ui.children(d.ticks).to_vec();
		if let Some((&last, rest)) = kids.split_last() {
			for (&el, &o) in rest.iter().zip(&t.drawn.0) {
				ui.style(el).var("--x", frac(start + o, start, now));
			}
			set(ui, last, &tr!("tape.now", time = clock(len)));
		}
		t.drawn.1 = len;
	}
	// The foot.
	set(ui, d.time, &tr!("tape.cursor", time = clock(at - start)));
	set(
		ui,
		d.mode,
		&if t.cursor.is_none() {
			tr!("tape.following")
		} else {
			tr!("tape.scrubbed")
		},
	);
	ui.set_attr(d.scrub, "aria-valuetext", clock(at - start));
	draw_insp(ui, t);
}

/// Draws the lanes, reusing each ref's row.
fn draw_rows<A: 'static>(ui: &mut Ui<A>, t: &mut Tape, sel: Option<usize>, at: f64) {
	let Some(d) = t.dom.as_ref() else { return };
	let (grid, none) = (d.grid, d.none);
	let (start, now) = (t.start, t.now);
	ui.toggle_class(none, "sf-hidden", !t.lanes.is_empty());
	let mut old = std::mem::take(&mut t.rows);
	let mut rows = Vec::with_capacity(t.lanes.len());
	for (i, lane) in t.lanes.iter().enumerate() {
		let mut row = match old.iter().position(|r| r.r#ref == lane.r#ref) {
			Some(k) => old.swap_remove(k),
			None => new_row(ui, &lane.r#ref),
		};
		ui.append(grid, row.el);
		let on = sel == Some(i);
		if row
			.shown
			.as_ref()
			.is_none_or(|(l, s)| l != lane || *s != on)
		{
			ui.set_attr(row.el, "data-status", lane.status.name());
			ui.set_attr(row.el, "data-kind", if lane.job { "job" } else { "agent" });
			ui.set_attr(row.el, "aria-selected", if on { "true" } else { "false" });
			ui.set_attr(
				row.el,
				"aria-label",
				tr!("tape.lane_label", name = lane.name.as_str(), status = lane.status.word()),
			);
			fleet::shape(ui, row.glyph, lane.status);
			set(ui, row.name, &lane.name);
			ui.set_attr(row.name, "title", lane.name.clone());
		}
		// A lane without facts of its own shows how long it ran, which grows.
		let facts = lane
			.meta
			.clone()
			.or_else(|| lane.took(now).map(duration))
			.unwrap_or_default();
		if facts != row.facts {
			set(ui, row.meta, &facts);
			row.facts = facts;
		}
		let mom = on.then(|| moment(&lane.spans, at, now)).flatten();
		for (k, span) in lane.spans.iter().enumerate() {
			if row.spans.len() <= k {
				let el = add(ui, row.track, Tag::Div, "sf-tape-span");
				let glyph = fleet::glyph(ui, el, Status::Running);
				ui.add_class(glyph, "sf-tape-glyph");
				let label = add(ui, el, Tag::Span, "sf-tape-sl");
				row.spans
					.push(SpanEl { el, glyph, label, shown: None, fits: Fits::All });
			}
			let s = &mut row.spans[k];
			let (a, b) = (frac(span.t0, start, now), frac(span.end(now), start, now));
			let here = mom == Some(k);
			if s
				.shown
				.as_ref()
				.is_some_and(|(sp, sa, sb, sh)| sp == span && *sa == a && *sb == b && *sh == here)
			{
				continue;
			}
			if s.shown.as_ref().is_none_or(|(sp, ..)| sp != span) {
				ui.set_attr(s.el, "data-state", span.state.name());
				ui.toggle_class(s.el, "open", span.t1.is_none());
				fleet::shape(ui, s.glyph, span.state.status());
				set(ui, s.label, &span.label);
				let end = span
					.t1
					.map_or_else(|| tr!("tape.now_word").into_owned(), |e| clock(e - start));
				ui.set_attr(
					s.el,
					"title",
					format!("{} · {} – {end}", span.label, clock(span.t0 - start)),
				);
			}
			ui.toggle_class(s.el, "at", here);
			ui.style(s.el).var("--a", a).var("--b", b);
			s.shown = Some((span.clone(), a, b, here));
		}
		for s in row.spans.drain(lane.spans.len()..) {
			ui.remove(s.el);
		}
		row.shown = Some((lane.clone(), on));
		rows.push(row);
	}
	for r in old {
		ui.remove(r.el);
	}
	t.rows = rows;
}

/// A lane's row for `r`, empty.
fn new_row<A: 'static>(ui: &mut Ui<A>, r: &str) -> Row {
	let el = ui.create(Tag::Div);
	ui.add_class(el, "sf-tape-lane");
	ui.set_attr(el, "role", "option");
	ui.set_attr(el, "data-ref", r.to_owned());
	let lbl = add(ui, el, Tag::Div, "sf-tape-label");
	let head = add(ui, lbl, Tag::Div, "sf-tape-name");
	let glyph = fleet::glyph(ui, head, Status::Running);
	ui.add_class(glyph, "sf-tape-glyph");
	let name = add(ui, head, Tag::Span, "sf-tape-nm");
	let meta = add(ui, lbl, Tag::Div, "sf-tape-meta");
	let track = add(ui, el, Tag::Div, "sf-tape-track");
	Row {
		r#ref: r.to_owned(),
		el,
		glyph,
		name,
		meta,
		track,
		spans: Vec::new(),
		shown: None,
		facts: String::new(),
	}
}

/// Draws the moment inspector for the selected lane at the cursor.
fn draw_insp<A: 'static>(ui: &mut Ui<A>, t: &mut Tape) {
	let lane = t.lane().cloned();
	let span = t.moment().cloned();
	let (start, now, at) = (t.start, t.now, t.at());
	let names: Vec<(String, String)> = t
		.lanes
		.iter()
		.map(|l| (l.r#ref.clone(), l.name.clone()))
		.collect();
	let Some(d) = t.dom.as_mut() else { return };
	let i = &mut d.insp;
	let Some(lane) = lane else {
		for el in [i.badge, i.title, i.meta, i.door, i.retry, i.open] {
			ui.toggle_class(el, "sf-hidden", true);
		}
		return;
	};
	for el in [i.title, i.meta, i.door, i.open] {
		ui.toggle_class(el, "sf-hidden", false);
	}
	if let Some(s) = &span {
		let st = s.state.status();
		ui.toggle_class(i.badge, "sf-hidden", false);
		ui.set_attr(i.badge, "data-status", st.name());
		if let [g, w] = ui.children(i.badge).to_vec()[..] {
			fleet::shape(ui, g, st);
			set(ui, w, &st.word());
		}
		set(
			ui,
			i.title,
			if s.label.is_empty() {
				&lane.name
			} else {
				&s.label
			},
		);
		let end = s
			.t1
			.map_or_else(|| tr!("tape.now_word").into_owned(), |e| clock(e - start));
		set(
			ui,
			i.meta,
			&format!(
				"{} · {} → {end} · {}",
				lane.name,
				clock(s.t0 - start),
				duration(s.end(now) - s.t0)
			),
		);
	} else {
		ui.toggle_class(i.badge, "sf-hidden", true);
		set(ui, i.title, &tr!("tape.nothing", time = clock(at - start)));
		set(ui, i.meta, &lane.name);
	}
	// The door.
	let target = span.as_ref().and_then(|s| s.target.as_ref());
	let (icon, value, sub, kind) = if let Some(tg) = target {
		match tg.kind {
			TargetKind::File => (
				Icon::File,
				tg.value.clone(),
				tg.line.map_or_else(
					|| tr!("tape.door_file"),
					|line| Cow::Owned(tr!("tape.door_file_line", line = line)),
				),
				"file",
			),
			TargetKind::Url => (Icon::Link, tg.value.clone(), tr!("tape.door_url"), "url"),
			TargetKind::Agent | TargetKind::Job => {
				let job = tg.kind == TargetKind::Job;
				let name = names
					.iter()
					.find(|(r, _)| *r == tg.value)
					.map_or_else(|| tg.value.clone(), |(_, n)| n.clone());
				let (icon, sub) = thread_door(job);
				(icon, name, sub, if job { "job" } else { "agent" })
			},
		}
	} else {
		let (icon, sub) = thread_door(lane.job);
		(icon, lane.name.clone(), sub, if lane.job { "job" } else { "agent" })
	};
	if i.icon != Some(icon) {
		for c in ui.children(i.d_icon).to_vec() {
			ui.remove(c);
		}
		chips::append_icon(ui, i.d_icon, icon);
		i.icon = Some(icon);
	}
	ui.set_attr(i.door, "data-kind", kind);
	ui.set_attr(i.door, "title", value.clone());
	ui.toggle_class(i.d_val, "path", kind == "file");
	set(ui, i.d_val, &value);
	set(ui, i.d_sub, &sub);
	// The lane's own actions.
	let failed = lane.status == Status::Failed;
	ui.toggle_class(i.retry, "sf-hidden", !failed);
	if failed {
		let what = if lane.job {
			tr!("tape.rerun", name = lane.name.as_str())
		} else {
			tr!("tape.retry", name = lane.name.as_str())
		};
		if let Some(&lbl) = ui.children(i.retry).first() {
			set(ui, lbl, &what);
		}
	}
}

/// A thread door's icon and words: a job's output or an agent's thread.
fn thread_door(job: bool) -> (Icon, Cow<'static, str>) {
	if job {
		(Icon::Run, tr!("tape.door_job"))
	} else {
		(Icon::User, tr!("tape.door_agent"))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A closed span from `t0` to `t1` s.
	fn span(t0: f64, t1: Option<f64>) -> Span {
		Span {
			t0:     t0 * 1000.0,
			t1:     t1.map(|t| t * 1000.0),
			state:  SpanState::Run,
			label:  String::new(),
			target: None,
		}
	}

	#[test]
	fn time_maps_to_x_over_the_axis_and_back() {
		assert_eq!(frac(1_000.0, 1_000.0, 13_000.0), 0.0);
		assert_eq!(frac(13_000.0, 1_000.0, 13_000.0), 1.0);
		assert_eq!(frac(4_000.0, 1_000.0, 13_000.0), 0.25);
		// Off the axis it clamps; an axis without length is all live edge.
		assert_eq!(frac(0.0, 1_000.0, 13_000.0), 0.0);
		assert_eq!(frac(20_000.0, 1_000.0, 13_000.0), 1.0);
		assert_eq!(frac(5.0, 5.0, 5.0), 1.0);
		assert_eq!(time_at(0.25, 1_000.0, 13_000.0), 4_000.0);
		assert_eq!(time_at(2.0, 1_000.0, 13_000.0), 13_000.0);
	}

	#[test]
	fn the_cursor_steps_thirty_seconds_and_follows_at_the_live_edge() {
		let (start, now) = (0.0, 720_000.0);
		// From the live edge ← goes 30 s back; → returns and follows again.
		assert_eq!(step(None, -1, start, now), Some(690_000.0));
		assert_eq!(step(Some(690_000.0), 1, start, now), None);
		assert_eq!(step(None, 1, start, now), None);
		// It stops at the start.
		assert_eq!(step(Some(10_000.0), -1, start, now), Some(0.0));
		assert_eq!(step(Some(0.0), -1, start, now), Some(0.0));
		// A drag next to the live edge follows it; elsewhere it holds.
		assert_eq!(cursor_at(now - 200.0, start, now), None);
		assert_eq!(cursor_at(330_000.0, start, now), Some(330_000.0));
		assert_eq!(cursor_at(-5.0, start, now), Some(0.0));
	}

	#[test]
	fn lane_selection_moves_one_lane_and_keeps_to_the_lanes() {
		assert_eq!(lane_step(None, 1, 3), Some(0));
		assert_eq!(lane_step(Some(0), 1, 3), Some(1));
		assert_eq!(lane_step(Some(2), 1, 3), Some(2));
		assert_eq!(lane_step(Some(1), -1, 3), Some(0));
		assert_eq!(lane_step(Some(0), -1, 3), Some(0));
		assert_eq!(lane_step(Some(0), 1, 0), None);
	}

	#[test]
	fn the_moment_is_the_span_under_the_cursor_else_the_last_before_it() {
		let spans = [span(10.0, Some(40.0)), span(30.0, Some(60.0)), span(90.0, None)];
		let now = 120_000.0;
		assert_eq!(moment(&spans, 5_000.0, now), None);
		assert_eq!(moment(&spans, 20_000.0, now), Some(0));
		// Overlapping: the later start wins.
		assert_eq!(moment(&spans, 35_000.0, now), Some(1));
		// A gap shows what ended last.
		assert_eq!(moment(&spans, 75_000.0, now), Some(1));
		// The open span runs to the live edge.
		assert_eq!(moment(&spans, now, now), Some(2));
	}

	#[test]
	fn doors_open_files_and_links_and_unfold_threads() {
		let lane = Lane { r#ref: "UxCharts".into(), ..Lane::default() };
		let with = |kind, value: &str, line| Span {
			target: Some(Target { kind, value: value.into(), line }),
			..span(0.0, None)
		};
		assert_eq!(
			door(&lane, Some(&with(TargetKind::File, "crates/cpu.rs", Some(652)))),
			Door::Open("crates/cpu.rs#L652".into()),
		);
		assert_eq!(
			door(&lane, Some(&with(TargetKind::File, "a.css", None))),
			Door::Open("a.css".into())
		);
		assert_eq!(
			door(&lane, Some(&with(TargetKind::Url, "https://ci/2817", None))),
			Door::Open("https://ci/2817".into()),
		);
		assert_eq!(
			door(&lane, Some(&with(TargetKind::Job, "bg_4", None))),
			Door::Thread("bg_4".into())
		);
		// No target, or no moment: the lane's own thread.
		assert_eq!(door(&lane, Some(&span(0.0, None))), Door::Thread("UxCharts".into()));
		assert_eq!(door(&lane, None), Door::Thread("UxCharts".into()));
	}

	#[test]
	fn axis_ticks_fall_on_round_steps_clear_of_the_live_edge() {
		// Twelve minutes: every three, the twelfth being the live edge's.
		assert_eq!(ticks(720_000.0), vec![0.0, 180_000.0, 360_000.0, 540_000.0]);
		assert_eq!(ticks(0.0), vec![0.0]);
		assert_eq!(clock(330_000.0), "05:30");
		assert_eq!(clock(3_725_000.0), "1:02:05");
		assert_eq!(duration(251_000.0), "4m 11s");
		assert_eq!(duration(12_000.0), "12s");
	}
}
