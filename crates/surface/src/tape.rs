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
//! its state, label and times, and its door ([`door`]) when it is about
//! something else than its lane (a file, a link, another item), plus Retry
//! for a failed lane and the lane's own way in: Open agent thread, or Open
//! job output.
//!
//! Time maps to x linearly over the axis ([`Axis::frac`]), except for long
//! idle stretches, when no lane was at work: those fold to hatched breaks
//! labeled with the time they skip ([`Axis::new`]), so a session open for a
//! day still shows its hour of work across the lanes. The axis' labels read
//! `mm:ss` under an hour, `h:mm:ss` from an hour on ([`clock`]). The cursor
//! sits at the live edge (following) until moved: a press or drag on a track
//! or the scrubber puts it under the pointer (a press on a lane selects it
//! too), ←/→ step it 30 s, crossing a fold in one step ([`Axis::step`]), Home
//! goes to the start, End and Follow live back to the live edge; reaching the
//! live edge follows again. ↑/↓ move the lane selection ([`lane_step`]), which
//! rests on the first lane and keeps to its `ref` as lanes come and go. The
//! keyboard stays in the Tape while it shows: a press anywhere in it keeps
//! it there (passed on, the pane would hand it to the program under the
//! sheet), and the host gives it back from wherever else it went ([`hold`]).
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
//!   `div.sf-tape-ticks` of `span.sf-tape-tick[.start][.fold][.now]`,
//!   `div.sf-tape-grid[role=listbox]` with `div.sf-tape-curbox`
//!   (`i.sf-tape-fold`…, `i.sf-tape-edge`, `i.sf-tape-cur`) and the lanes,
//!   `div.sf-tape-none`), `div.sf-tape-foot` (`div.sf-tape-foot-top`,
//!   `div.sf-tape-scrub` with `i.fill`, `i.knob`);
//! - a lane: `div.sf-tape-lane[role=option][data-status][data-kind]
//!   [aria-selected]` holding `div.sf-tape-label` (`div.sf-tape-name`,
//!   `div.sf-tape-meta`) and `div.sf-tape-track` of
//!   `div.sf-tape-span[data-state][.open][.at][.narrow][.tiny]`;
//! - `aside.sf-tape-insp`: the moment, the door (`button.sf-tape-door`) and
//!   `div.sf-tape-acts`.
//!
//! The cursor's place is `--at` on the curbox and the scrubber (on the root,
//! every element of the Tape would take it anew as the axis grows), a fold's
//! `--a` and `--b`, a label's `--x` (fractions of the axis). A span's place is
//! its inline `left` and `width`: custom properties would reach its children,
//! thousands of them on every tick of a long session.

use std::borrow::Cow;

use serde_json::json;
use stencil_i18n::tr;
use stencil_term::{Document, Kind, Node};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, EventKind, HasUi, Key, NodeId, ScrollBlock, Tag, Ui,
	css::{Length, Property},
};

use crate::{
	fleet::{self, Status},
	kinds::chips,
	props::Props,
	view::{Cx, FitWhen, Mounted, Output, Pass, State, place},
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
/// Most round steps on the axis' unfolded time.
const MAX_TICKS: f64 = 5.0;
/// An idle stretch shorter than this (ms) never folds ([`Axis::new`]).
const FOLD_MS: f64 = 600_000.0;
/// An idle stretch folds once it takes more than this share of the time
/// not folded yet.
const FOLD_SHARE: f64 = 0.2;
/// A fold's share of the axis.
const FOLD_W: f32 = 0.04;
/// The most of the axis all folds take together.
const FOLD_ALL: f32 = 0.2;
/// An axis label's character (px, its 11px tabular figures) and the least
/// room between two labels.
const LABEL_CH: f32 = 6.5;
const LABEL_GAP: f32 = 12.0;
/// The axis' width (px) assumed before it is laid out.
const AXIS_W: f32 = 640.0;
/// How far (px) a drawn span's edge may lag its time as the axis grows:
/// under it, the span keeps its place ([`draw_rows`]).
const DRIFT_PX: f32 = 0.5;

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
	/// Its first span's start and its last one's end, on an axis ending at
	/// `now`; `None` without spans.
	fn extent(&self, now: f64) -> Option<(f64, f64)> {
		let first = self.spans.iter().map(|s| s.t0).reduce(f64::min)?;
		let last = self.spans.iter().map(|s| s.end(now)).reduce(f64::max)?;
		Some((first, last))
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

/// The time axis from `start` to the live edge `now`: time maps to x
/// linearly, except where nothing was at work long enough to crowd out
/// what was, which folds to a narrow break ([`Axis::new`]).
#[derive(Clone, Debug, Default, PartialEq)]
struct Axis {
	/// Its ends (ms epoch), `start <= now`.
	start:  f64,
	now:    f64,
	/// Its stretches end to end from `start` to `now`, oldest first; none
	/// on an axis without length.
	pieces: Vec<Piece>,
}

/// A stretch of the [`Axis`].
#[derive(Clone, Copy, Debug, PartialEq)]
struct Piece {
	/// Its times (ms epoch).
	t0:   f64,
	t1:   f64,
	/// Where it sits on the axis, in `0..=1`.
	a:    f32,
	b:    f32,
	/// An idle stretch folded to a break.
	fold: bool,
}

impl Axis {
	/// The axis from `start` to `now` over `lanes`. Its idle stretches (no
	/// lane between its first span's start and its last one's end) fold,
	/// longest first, each while it lasts [`FOLD_MS`] or more and takes more
	/// than [`FOLD_SHARE`] of the time not folded yet; each fold takes
	/// [`FOLD_W`] of the axis ([`FOLD_ALL`] between them at most), the rest
	/// of the time maps linearly.
	fn new(start: f64, now: f64, lanes: &[Lane]) -> Self {
		let len = now - start;
		if len <= 0.0 {
			return Self { start, now, pieces: Vec::new() };
		}
		let mut busy: Vec<(f64, f64)> = lanes
			.iter()
			.filter_map(|l| l.extent(now))
			.map(|(a, b)| (a.clamp(start, now), b.clamp(start, now)))
			.collect();
		busy.sort_by(|x, y| x.0.total_cmp(&y.0));
		let mut idle = Vec::new();
		let mut at = start;
		for &(a, b) in &busy {
			if a > at {
				idle.push((at, a));
			}
			at = at.max(b);
		}
		if !busy.is_empty() && now > at {
			idle.push((at, now));
		}
		let mut longest: Vec<usize> = (0..idle.len()).collect();
		longest.sort_by(|&x, &y| (idle[y].1 - idle[y].0).total_cmp(&(idle[x].1 - idle[x].0)));
		let mut fold = vec![false; idle.len()];
		let mut rest = len;
		for i in longest {
			let g = idle[i].1 - idle[i].0;
			// Some time stays unfolded, at its own length.
			if g < FOLD_MS || g <= FOLD_SHARE * rest || g >= rest {
				break;
			}
			fold[i] = true;
			rest -= g;
		}
		let n = fold.iter().filter(|&&f| f).count();
		#[expect(clippy::cast_precision_loss, reason = "a few folds")]
		let w = FOLD_W.min(FOLD_ALL / n.max(1) as f32);
		#[expect(clippy::cast_precision_loss, reason = "a few folds")]
		let per_ms = f64::from(1.0 - n as f32 * w) / rest;
		let mut pieces = Vec::with_capacity(2 * n + 1);
		let (mut t, mut x) = (start, 0.0_f32);
		for (&(a, b), _) in idle.iter().zip(&fold).filter(|(_, f)| **f) {
			if a > t {
				#[expect(clippy::cast_possible_truncation, reason = "a fraction of the axis")]
				let to = x + ((a - t) * per_ms) as f32;
				pieces.push(Piece { t0: t, t1: a, a: x, b: to, fold: false });
				x = to;
			}
			pieces.push(Piece { t0: a, t1: b, a: x, b: x + w, fold: true });
			x += w;
			t = b;
		}
		if now > t {
			pieces.push(Piece { t0: t, t1: now, a: x, b: 1.0, fold: false });
		}
		if let Some(last) = pieces.last_mut() {
			last.b = 1.0;
		}
		Self { start, now, pieces }
	}

	/// Its length (ms).
	fn len(&self) -> f64 {
		self.now - self.start
	}

	/// Where `t` sits on the axis, in `0..=1`; an axis without length is all
	/// live edge.
	fn frac(&self, t: f64) -> f32 {
		let t = t.max(self.start).min(self.now);
		let Some(p) = self.pieces.iter().find(|p| t <= p.t1) else {
			return 1.0;
		};
		#[expect(clippy::cast_possible_truncation, reason = "a fraction of the piece")]
		let k = ((t - p.t0) / (p.t1 - p.t0)).clamp(0.0, 1.0) as f32;
		p.a + (p.b - p.a) * k
	}

	/// The time at `f` along the axis (the inverse of [`Axis::frac`]).
	fn time_at(&self, f: f32) -> f64 {
		let f = f.clamp(0.0, 1.0);
		let Some(p) = self.pieces.iter().find(|p| f <= p.b) else {
			return self.start;
		};
		let k = f64::from((f - p.a) / (p.b - p.a)).clamp(0.0, 1.0);
		p.t0 + k * (p.t1 - p.t0)
	}

	/// The cursor put at `t` (a press, a drag): `None` (following) at or
	/// near the live edge.
	fn cursor_at(&self, t: f64) -> Option<f64> {
		let t = t.max(self.start).min(self.now);
		(t < self.now - EDGE_MS).then_some(t)
	}

	/// The cursor `cursor` (`None`: at the live edge) moved `dir` steps of
	/// [`STEP_MS`], kept on the axis; a step into a fold crosses it, nothing
	/// having happened there. `None` once it reaches the live edge.
	fn step(&self, cursor: Option<f64>, dir: i32) -> Option<f64> {
		let at = cursor.unwrap_or(self.now);
		let mut to = (at + f64::from(dir) * STEP_MS)
			.max(self.start)
			.min(self.now);
		if let Some(p) = self
			.pieces
			.iter()
			.find(|p| p.fold && p.t0 < to && to < p.t1)
		{
			to = if dir < 0 { p.t0 } else { p.t1 };
		}
		(to < self.now).then_some(to)
	}

	/// Its labels for an axis `w` px wide, each kept only clear of those
	/// placed before it: the live edge's, each fold's skipped time, the
	/// start's, then round steps over the unfolded time ([`TICK_STEPS`]: the
	/// first giving at most [`MAX_TICKS`]). In axis order.
	fn ticks(&self, w: f32) -> Vec<Tick> {
		let len = self.len();
		let mut taken: Vec<(f32, f32)> = Vec::new();
		let mut out = Vec::new();
		let mut put = |x: f32, text: String, kind: TickKind| {
			#[expect(clippy::cast_precision_loss, reason = "a label's length")]
			let tw = text.chars().count() as f32 * LABEL_CH;
			let l = match kind {
				TickKind::Start => 0.0,
				TickKind::Now => w - tw,
				TickKind::Fold | TickKind::Round => x * w - tw / 2.0,
			};
			let r = l + tw;
			if taken
				.iter()
				.all(|&(pl, pr)| r + LABEL_GAP <= pl || l >= pr + LABEL_GAP)
			{
				taken.push((l, r));
				out.push(Tick { x, text, kind });
			}
		};
		put(1.0, tr!("tape.now", time = clock(len, len)), TickKind::Now);
		for p in self.pieces.iter().filter(|p| p.fold) {
			put(p.a.midpoint(p.b), duration(p.t1 - p.t0), TickKind::Fold);
		}
		put(0.0, clock(0.0, len), TickKind::Start);
		let open: f64 = self
			.pieces
			.iter()
			.filter(|p| !p.fold)
			.map(|p| p.t1 - p.t0)
			.sum();
		if open > 0.0 {
			let step = TICK_STEPS
				.into_iter()
				.find(|s| open / s <= MAX_TICKS)
				.unwrap_or(TICK_STEPS[TICK_STEPS.len() - 1]);
			for p in self.pieces.iter().filter(|p| !p.fold) {
				// The steps `k` with `start + k·step` in `t0..t1`, past the
				// start's.
				#[expect(
					clippy::cast_possible_truncation,
					clippy::cast_sign_loss,
					reason = "non-negative step counts along the axis"
				)]
				let (first, end) = (
					((p.t0 - self.start) / step).ceil().max(1.0) as u64,
					((p.t1 - self.start) / step).ceil() as u64,
				);
				for k in first..end {
					#[expect(clippy::cast_precision_loss, reason = "a step count")]
					let o = k as f64 * step;
					put(self.frac(self.start + o), clock(o, len), TickKind::Round);
				}
			}
		}
		out.sort_by(|a, b| a.x.total_cmp(&b.x));
		out
	}
}

/// An axis label.
#[derive(Clone, Debug, PartialEq)]
struct Tick {
	/// Where it sits (a fraction of the axis): its left edge at the start,
	/// its right edge at the live edge, else its middle.
	x:    f32,
	text: String,
	kind: TickKind,
}

/// What an axis label marks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TickKind {
	/// The axis' start (`.start`).
	Start,
	/// A round step.
	Round,
	/// A fold, by the time it skips (`.fold`).
	Fold,
	/// The live edge (`.now`).
	Now,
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

/// `ms` after the start of an axis `len` ms long as a clock, one way per
/// axis: `05:30` under an hour, `0:05:30` and `1:02:05` from an hour on.
fn clock(ms: f64, len: f64) -> String {
	let s = (ms.max(0.0) / 1000.0).floor() as u64;
	let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
	if h > 0 || len >= 3_600_000.0 {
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
	/// The door's heading (Open the thing) and the door.
	d_head: NodeId,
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
	curbox:  NodeId,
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
	axis:   Axis,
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
	/// The axis' labels drawn.
	ticks:  Vec<Tick>,
	/// The folds' bands drawn, with their place.
	folds:  Vec<(NodeId, f32, f32)>,
	/// The axis' width as last laid out (px); 0 before.
	width:  f32,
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
		self.cursor.unwrap_or(self.axis.now)
	}

	/// The span the inspector shows.
	fn moment(&self) -> Option<&Span> {
		let lane = self.lane()?;
		moment(&lane.spans, self.at(), self.axis.now).map(|i| &lane.spans[i])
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
	cx.st.chrome.tape = Some(id);
	let (start, now, follow, lanes) = read(cx.doc(), node);
	let t = m.state::<Tape>();
	t.axis = Axis::new(start, now, &lanes);
	t.lanes = lanes;
	// omp asking to follow (again) brings the cursor to the live edge.
	if follow == Some(true) && t.follow != Some(true) {
		t.cursor = None;
	}
	t.follow = follow;
	// A cursor the axis outgrew backwards (a new start) stays on it.
	if let Some(c) = t.cursor {
		t.cursor = t.axis.cursor_at(c);
	}
	draw(cx.ui, t);
}

/// After a draw, laid out: takes the keyboard once it shows, lays the
/// axis' labels out for its width, and shows of each span what its width
/// holds ([`Fits`]).
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, _node: &Node, m: &mut Mounted) {
	let ui = &mut *cx.ui;
	let t = m.state::<Tape>();
	let Some((grid, ticks)) = t.dom.as_ref().map(|d| (d.grid, d.ticks)) else {
		return;
	};
	if !t.keyed && ui.is_attached(grid) {
		ui.focus(grid);
		t.keyed = true;
	}
	let w = ui.rect(ticks).w;
	if w <= 0.0 {
		return;
	}
	if (w - t.width).abs() >= 1.0 {
		t.width = w;
		draw_axis(ui, t);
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

/// Gives the keyboard to the view's Tape while one shows; whether one shows.
///
/// It shows in the view's layer (`st`'s third region) and keeps the keys
/// it holds already (its lanes, one of its buttons): whatever took them, a
/// press on the sheet's margin or a frame, must not leave its Esc and arrows
/// to the program under it.
pub fn hold<A: 'static>(st: &State, ui: &mut Ui<A>) -> bool {
	let Some(grid) = st
		.chrome
		.tape
		.as_deref()
		.and_then(|id| st.nodes.get(id))
		.and_then(|m| m.get::<Tape>())
		.and_then(|t| t.dom.as_ref())
		.map(|d| d.grid)
	else {
		return false;
	};
	let layer = st.regions[2];
	if !ui.is_attached(grid) || !ui.ancestors(grid).any(|a| a == layer) {
		return false;
	}
	if ui
		.focused()
		.is_none_or(|f| ui.closest(f, ".sf-tape").is_none())
	{
		ui.focus(grid);
	}
	true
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
	// The folds' bands go in before these ([`draw_axis`]).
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
		(&["↵"][..], tr!("tape.key_open")),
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
	let d_head = label(ui, aside, "sf-tape-eyebrow", &tr!("tape.open_the_thing"));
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
	let open = button(cx, acts, "sf-tape-open", " ", id, Press::Thread);
	kbd(cx.ui, open, "↵");

	let key = id.to_owned();
	cx.on(el, EventKind::KeyDown, move |st, ui, ev| keydown(st, ui, &key, ev));
	// Every press stays in the Tape: the pane under it would hand the keys to
	// the program. A button still takes focus as pressed; anywhere else the
	// keys stay in the Tape, on its lanes unless they are in it already.
	let key = id.to_owned();
	cx.on(el, EventKind::PointerDown, move |st, ui, ev| {
		ev.stop();
		if ui.closest(ev.target, "button").is_some() {
			return;
		}
		ev.keep_focus();
		let inside = ui
			.focused()
			.is_some_and(|f| ui.closest(f, ".sf-tape").is_some());
		if !inside
			&& let Some(grid) = tape_mut(st, &key)
				.and_then(|t| t.dom.as_ref())
				.map(|d| d.grid)
		{
			ui.focus(grid);
		}
	});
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
		curbox,
		none,
		time,
		mode,
		scrub,
		insp: Insp {
			badge,
			title,
			meta,
			d_head,
			door,
			d_icon,
			d_val,
			d_sub,
			retry,
			open,
			icon: None,
		},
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
	t.cursor = t.axis.cursor_at(t.axis.time_at(f));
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
		Key::Left => t.cursor = t.axis.step(t.cursor, -1),
		Key::Right => t.cursor = t.axis.step(t.cursor, 1),
		Key::Home => t.cursor = t.axis.cursor_at(t.axis.start),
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
	let (Some(root), Some(d)) = (t.root, t.dom.as_ref()) else {
		return;
	};
	let (curbox, scrub) = (d.curbox, d.scrub);
	let (start, len) = (t.axis.start, t.axis.len());
	let at = t.at();
	let sel = t.sel_index();
	if let Some(i) = sel {
		t.select(i);
	}
	ui.toggle_class(root, "follow", t.cursor.is_none());
	ui.toggle_class(root, "empty", t.lanes.is_empty());
	let x = t.axis.frac(at);
	for el in [curbox, scrub] {
		ui.style(el).var("--at", x);
	}
	draw_rows(ui, t, sel, at);
	draw_axis(ui, t);
	let Some(d) = t.dom.as_ref() else { return };
	// The head.
	set(ui, d.n, &tr!("tape.lanes", count = t.lanes.len()));
	set(ui, d.elapsed, &tr!("tape.elapsed", time = duration(len)));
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
	// The foot.
	set(ui, d.time, &tr!("tape.cursor", time = clock(at - start, len)));
	set(
		ui,
		d.mode,
		&if t.cursor.is_none() {
			tr!("tape.following")
		} else {
			tr!("tape.scrubbed")
		},
	);
	ui.set_attr(d.scrub, "aria-valuetext", clock(at - start, len));
	draw_insp(ui, t);
}

/// Draws the axis for its laid-out width: its labels ([`Axis::ticks`]) and
/// each fold's band over the lanes.
fn draw_axis<A: 'static>(ui: &mut Ui<A>, t: &mut Tape) {
	let Some((el, curbox)) = t.dom.as_ref().map(|d| (d.ticks, d.curbox)) else {
		return;
	};
	let ticks = t.axis.ticks(if t.width > 0.0 { t.width } else { AXIS_W });
	if ticks != t.ticks {
		let kids = ui.children(el).to_vec();
		for (i, tick) in ticks.iter().enumerate() {
			let s = match kids.get(i) {
				Some(&s) => s,
				None => label(ui, el, "sf-tape-tick", ""),
			};
			for (class, kind) in
				[("start", TickKind::Start), ("fold", TickKind::Fold), ("now", TickKind::Now)]
			{
				ui.toggle_class(s, class, tick.kind == kind);
			}
			set(ui, s, &tick.text);
			ui.style(s).var("--x", tick.x);
		}
		for &s in kids.iter().skip(ticks.len()) {
			ui.remove(s);
		}
		t.ticks = ticks;
	}
	let mut n = 0;
	for p in t.axis.pieces.iter().filter(|p| p.fold) {
		if let Some((band, a, b)) = t.folds.get_mut(n) {
			if (*a, *b) != (p.a, p.b) {
				ui.style(*band).var("--a", p.a).var("--b", p.b);
				(*a, *b) = (p.a, p.b);
			}
		} else {
			let band = ui.create(Tag::I);
			ui.add_class(band, "sf-tape-fold");
			let first = ui.children(curbox).first().copied();
			ui.insert_before(curbox, band, first);
			ui.style(band).var("--a", p.a).var("--b", p.b);
			t.folds.push((band, p.a, p.b));
		}
		n += 1;
	}
	for (band, ..) in t.folds.drain(n..) {
		ui.remove(band);
	}
}

/// Draws the lanes, reusing each ref's row.
fn draw_rows<A: 'static>(ui: &mut Ui<A>, t: &mut Tape, sel: Option<usize>, at: f64) {
	let Some(d) = t.dom.as_ref() else { return };
	let (grid, curbox, none) = (d.grid, d.curbox, d.none);
	let (start, now, len) = (t.axis.start, t.axis.now, t.axis.len());
	// [`DRIFT_PX`] as a fraction of the axis; none before it is laid out.
	let drift = if t.width > 0.0 {
		DRIFT_PX / t.width
	} else {
		0.0
	};
	ui.toggle_class(none, "sf-hidden", !t.lanes.is_empty());
	let mut old = std::mem::take(&mut t.rows);
	let mut rows = Vec::with_capacity(t.lanes.len());
	for (i, lane) in t.lanes.iter().enumerate() {
		let mut row = match old.iter().position(|r| r.r#ref == lane.r#ref) {
			Some(k) => old.swap_remove(k),
			None => new_row(ui, &lane.r#ref),
		};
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
			row.shown = Some((lane.clone(), on));
		}
		// A lane without facts of its own shows how long it ran, which grows.
		let facts = lane
			.meta
			.clone()
			.or_else(|| lane.extent(now).map(|(a, b)| duration(b - a)))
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
			let (mut a, mut b) = (t.axis.frac(span.t0), t.axis.frac(span.end(now)));
			let here = mom == Some(k);
			let fresh = s.shown.as_ref().is_none_or(|(sp, ..)| sp != span);
			// As the live edge advances every span drifts left by a fraction
			// of a px: one keeps its place until it drifted visibly, else
			// every tick of a long session restyles thousands of them.
			if let Some((_, sa, sb, sh)) = &s.shown
				&& !fresh
				&& (a - sa).abs() <= drift
				&& (b - sb).abs() <= drift
			{
				if *sh == here {
					continue;
				}
				(a, b) = (*sa, *sb);
			}
			if fresh {
				ui.set_attr(s.el, "data-state", span.state.name());
				ui.toggle_class(s.el, "open", span.t1.is_none());
				fleet::shape(ui, s.glyph, span.state.status());
				set(ui, s.label, &span.label);
				let end = span
					.t1
					.map_or_else(|| tr!("tape.now_word").into_owned(), |e| clock(e - start, len));
				ui.set_attr(
					s.el,
					"title",
					format!("{} · {} – {end}", span.label, clock(span.t0 - start, len)),
				);
			}
			ui.toggle_class(s.el, "at", here);
			ui.style(s.el)
				.set(Property::Left, Length::Percent(a * 100.0))
				.set(Property::Width, Length::Percent((b - a) * 100.0));
			s.shown = Some((span.clone(), a, b, here));
		}
		for s in row.spans.drain(lane.spans.len()..) {
			ui.remove(s.el);
		}
		rows.push(row);
	}
	for r in old {
		ui.remove(r.el);
	}
	// Rows already in place stay put: a moved row restarts its motion and
	// restyles anew.
	let els: Vec<NodeId> = std::iter::once(curbox)
		.chain(rows.iter().map(|r| r.el))
		.collect();
	place(ui, grid, &els);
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
	let (start, now, len, at) = (t.axis.start, t.axis.now, t.axis.len(), t.at());
	let names: Vec<(String, String)> = t
		.lanes
		.iter()
		.map(|l| (l.r#ref.clone(), l.name.clone()))
		.collect();
	let Some(d) = t.dom.as_mut() else { return };
	let i = &mut d.insp;
	let Some(lane) = lane else {
		for el in [i.badge, i.title, i.meta, i.d_head, i.door, i.retry, i.open] {
			ui.toggle_class(el, "sf-hidden", true);
		}
		return;
	};
	for el in [i.title, i.meta, i.open] {
		ui.toggle_class(el, "sf-hidden", false);
	}
	// The lane's own way in, named for what it opens.
	if let Some(&lbl) = ui.children(i.open).first() {
		set(
			ui,
			lbl,
			&if lane.job {
				tr!("tape.open_job")
			} else {
				tr!("tape.open_agent")
			},
		);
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
			.map_or_else(|| tr!("tape.now_word").into_owned(), |e| clock(e - start, len));
		set(
			ui,
			i.meta,
			&format!(
				"{} · {} → {end} · {}",
				lane.name,
				clock(s.t0 - start, len),
				duration(s.end(now) - s.t0)
			),
		);
	} else {
		ui.toggle_class(i.badge, "sf-hidden", true);
		set(ui, i.title, &tr!("tape.nothing", time = clock(at - start, len)));
		set(ui, i.meta, &lane.name);
	}
	// The door, unless it would open what the lane's own button does.
	let target = span
		.as_ref()
		.and_then(|s| s.target.as_ref())
		.filter(|tg| door_of(lane.r#ref.as_str(), tg));
	for el in [i.d_head, i.door] {
		ui.toggle_class(el, "sf-hidden", target.is_none());
	}
	let Some(tg) = target else {
		draw_retry(ui, i, &lane);
		return;
	};
	let (icon, value, sub, kind) = match tg.kind {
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
	draw_retry(ui, i, &lane);
}

/// Whether target `tg` of a span in lane `lane` is a door of its own: not
/// the lane itself, which the lane's own button opens.
fn door_of(lane: &str, tg: &Target) -> bool {
	!matches!(tg.kind, TargetKind::Agent | TargetKind::Job) || tg.value != lane
}

/// Shows Retry (Re-run for a job) while `lane` failed.
fn draw_retry<A: 'static>(ui: &mut Ui<A>, i: &Insp, lane: &Lane) {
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

	/// A lane whose one span runs from `t0` to `t1` min.
	fn lane(t0: f64, t1: f64) -> Lane {
		Lane { spans: vec![span(t0 * 60.0, Some(t1 * 60.0))], ..Lane::default() }
	}

	/// Minutes as ms.
	fn min(m: f64) -> f64 {
		m * 60_000.0
	}

	#[test]
	fn time_maps_to_x_over_the_axis_and_back() {
		let axis = Axis::new(1_000.0, 13_000.0, &[]);
		assert_eq!(axis.frac(1_000.0), 0.0);
		assert_eq!(axis.frac(13_000.0), 1.0);
		assert_eq!(axis.frac(4_000.0), 0.25);
		// Off the axis it clamps; an axis without length is all live edge.
		assert_eq!(axis.frac(0.0), 0.0);
		assert_eq!(axis.frac(20_000.0), 1.0);
		assert_eq!(Axis::new(5.0, 5.0, &[]).frac(5.0), 1.0);
		assert_eq!(axis.time_at(0.25), 4_000.0);
		assert_eq!(axis.time_at(2.0), 13_000.0);
	}

	#[test]
	fn the_cursor_steps_thirty_seconds_and_follows_at_the_live_edge() {
		let axis = Axis::new(0.0, 720_000.0, &[]);
		let now = axis.now;
		// From the live edge ← goes 30 s back; → returns and follows again.
		assert_eq!(axis.step(None, -1), Some(690_000.0));
		assert_eq!(axis.step(Some(690_000.0), 1), None);
		assert_eq!(axis.step(None, 1), None);
		// It stops at the start.
		assert_eq!(axis.step(Some(10_000.0), -1), Some(0.0));
		assert_eq!(axis.step(Some(0.0), -1), Some(0.0));
		// A drag next to the live edge follows it; elsewhere it holds.
		assert_eq!(axis.cursor_at(now - 200.0), None);
		assert_eq!(axis.cursor_at(330_000.0), Some(330_000.0));
		assert_eq!(axis.cursor_at(-5.0), Some(0.0));
	}

	#[test]
	fn a_day_of_idle_folds_and_the_work_fills_the_axis() {
		// Ten minutes of work, two hours of nothing, an hour of work, then
		// fourteen idle hours to the live edge.
		let lanes = [lane(0.0, 8.0), lane(2.0, 10.0), lane(130.0, 190.0)];
		let axis = Axis::new(0.0, min(1_030.0), &lanes);
		let folds: Vec<(f64, f64)> = axis
			.pieces
			.iter()
			.filter(|p| p.fold)
			.map(|p| (p.t0, p.t1))
			.collect();
		assert_eq!(folds, [(min(10.0), min(130.0)), (min(190.0), min(1_030.0))]);
		// The live edge sits after the last fold; the work takes all but the
		// folds' share, at one scale.
		assert_eq!(axis.frac(axis.now), 1.0);
		let scale = |a: f64, b: f64| (axis.frac(min(b)) - axis.frac(min(a))) / (b - a) as f32;
		assert!((scale(0.0, 10.0) - scale(130.0, 190.0)).abs() < 1e-6);
		assert!((axis.frac(min(190.0)) - (1.0 - FOLD_W)).abs() < 1e-6);
		assert!((scale(0.0, 10.0) * 70.0 - (1.0 - 2.0 * FOLD_W)).abs() < 1e-5);
		// Inside a fold time still maps both ways.
		let mid = axis.frac(min(70.0));
		assert!(axis.frac(min(10.0)) < mid && mid < axis.frac(min(130.0)));
		assert!((axis.time_at(mid) - min(70.0)).abs() < 1_000.0);
		// ← from the live edge crosses the idle hours in one step; → from
		// there follows the live edge again.
		assert_eq!(axis.step(None, -1), Some(min(190.0)));
		assert_eq!(axis.step(Some(min(190.0)), 1), None);
		assert_eq!(axis.step(Some(min(130.0)), -1), Some(min(10.0)));
	}

	#[test]
	fn short_or_small_idle_stays_linear() {
		// Eight idle minutes never fold, however much of the axis they take.
		let axis = Axis::new(0.0, min(12.0), &[lane(0.0, 2.0), lane(10.0, 12.0)]);
		assert!(axis.pieces.iter().all(|p| !p.fold));
		// An idle half hour in four hours of work is no fold either.
		let axis = Axis::new(0.0, min(270.0), &[lane(0.0, 120.0), lane(150.0, 270.0)]);
		assert!(axis.pieces.iter().all(|p| !p.fold));
		// Nothing at work at all: nothing to fold toward.
		let axis = Axis::new(0.0, min(600.0), &[]);
		assert!(axis.pieces.iter().all(|p| !p.fold));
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

	/// The texts of `axis`' labels at `w` px.
	fn texts(axis: &Axis, w: f32) -> Vec<String> {
		axis.ticks(w).into_iter().map(|t| t.text).collect()
	}

	#[test]
	fn axis_ticks_fall_on_round_steps_clear_of_the_live_edge() {
		// Twelve minutes: every three, the twelfth being the live edge's.
		let axis = Axis::new(0.0, 720_000.0, &[]);
		assert_eq!(texts(&axis, 640.0), ["00:00", "03:00", "06:00", "09:00", "12:00 now"]);
		// Too narrow for them all: the live edge and the start come first.
		assert_eq!(texts(&axis, 120.0), ["00:00", "12:00 now"]);
		// From an hour on every label has hours, the start's too.
		let axis = Axis::new(0.0, min(300.0), &[]);
		assert_eq!(texts(&axis, 640.0), [
			"0:00:00",
			"1:00:00",
			"2:00:00",
			"3:00:00",
			"4:00:00",
			"5:00:00 now"
		]);
		assert_eq!(clock(330_000.0, 720_000.0), "05:30");
		assert_eq!(clock(3_725_000.0, 3_725_000.0), "1:02:05");
		assert_eq!(duration(251_000.0), "4m 11s");
		assert_eq!(duration(12_000.0), "12s");
	}

	#[test]
	fn a_fold_says_what_it_skips() {
		let lanes = [lane(0.0, 8.0), lane(130.0, 190.0)];
		let axis = Axis::new(0.0, min(1_030.0), &lanes);
		let ticks = axis.ticks(900.0);
		let folds: Vec<&str> = ticks
			.iter()
			.filter(|t| t.kind == TickKind::Fold)
			.map(|t| t.text.as_str())
			.collect();
		// The idle tail's label would sit under the live edge's: it gives way.
		assert_eq!(folds, ["2h 02m"]);
		assert_eq!(ticks.first().map(|t| t.text.as_str()), Some("0:00:00"));
		assert_eq!(ticks.last().map(|t| t.text.as_str()), Some("17:10:00 now"));
	}
}
