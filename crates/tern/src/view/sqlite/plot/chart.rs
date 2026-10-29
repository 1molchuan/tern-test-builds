//! The Plot sheet's model, free of the UI.
//!
//! What a column holds (DB4S
//! `PlotDock::guessDataType`), X and Y values the way DB4S reads them
//! (ISO dates and times as seconds, `NULL` as a gap), the axes' ranges and
//! ticks (nice numbers, calendar-aware time steps, decades for log
//! scales), and the drawing itself as a [`Scene`] of SVG path data that
//! the sheet puts in its `<svg>` and [`svg`] serializes for Save as SVG.
//!
//! Long series are decimated before drawing ([`decimate`]): sorted lines
//! keep each pixel column's first, lowest, highest and last point, so a
//! 50 000-row line draws about four points per pixel with the same
//! envelope; markers keep one per pixel.

use std::fmt::Write as _;

use stencil_db::sqlite::{
	Value,
	project::{LineStyle, PointShape},
};
use stencil_window::grammar::Grammar;

/// Rows [`guess`] looks at (DB4S reads the first 10).
pub const GUESS_ROWS: usize = 10;
/// The pseudo column numbering rows from 1 (DB4S `Row #`).
pub const ROW_NUMBER: &str = "Row #";

/// What a column's values are, from its first rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColumnType {
	/// Numbers (or `NULL`): X or Y.
	Numeric,
	/// ISO dates (a time of midnight): X with date ticks.
	Date,
	/// ISO date-times: X with date and time ticks.
	DateTime,
	/// Times of day: X with time ticks.
	Time,
	/// Anything else: an X of labels draws bars.
	Label,
}

impl ColumnType {
	/// What the column list calls it.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Numeric => "Numeric",
			Self::Date => "Date",
			Self::DateTime => "Date/Time",
			Self::Time => "Time",
			Self::Label => "Label",
		}
	}

	/// Whether its values go on a time axis.
	pub const fn is_time(self) -> bool {
		matches!(self, Self::Date | Self::DateTime | Self::Time)
	}
}

/// The type of a column from its first [`GUESS_ROWS`] values.
///
/// DB4S
/// `guessDataType`: `NULL` or a number reads as numeric, an ISO
/// date-time as a date when its time is midnight (unless an earlier row
/// had a time), a time of day as a time; anything else makes it a label
/// column and ends the look. `None` without rows (DB4S leaves such a
/// column out).
pub fn guess<'a>(values: impl IntoIterator<Item = &'a Value>) -> Option<ColumnType> {
	let mut ty = None;
	for value in values.into_iter().take(GUESS_ROWS) {
		if ty == Some(ColumnType::Label) {
			break;
		}
		ty = Some(if value.is_null() || number(value).is_some() {
			ColumnType::Numeric
		} else {
			let text = value.text();
			if let Some((_, midnight)) = parse_datetime(&text) {
				if ty != Some(ColumnType::DateTime) && midnight {
					ColumnType::Date
				} else {
					ColumnType::DateTime
				}
			} else if parse_time(&text).is_some() {
				ColumnType::Time
			} else {
				ColumnType::Label
			}
		});
	}
	ty
}

/// `value` as a number when it converts like Qt's `QVariant::convert`:
/// integers and reals, text holding a number (spaces around allowed).
pub fn number(value: &Value) -> Option<f64> {
	match value {
		Value::Null => None,
		Value::Integer(i) => Some(*i as f64),
		Value::Real(f) => Some(*f),
		Value::Text(t) => parse_number(t),
		Value::Blob(b) => std::str::from_utf8(b).ok().and_then(parse_number),
	}
}

/// A decimal number (`12`, `-1.5e3`, `.5`), not `inf`/`nan` words.
fn parse_number(text: &str) -> Option<f64> {
	let t = text.trim();
	if t.is_empty()
		|| !t
			.bytes()
			.all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b))
	{
		return None;
	}
	t.parse::<f64>().ok().filter(|f| f.is_finite())
}

/// Days from 1970-01-01 to the proleptic Gregorian date (`month` 1–12).
pub const fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
	let y = if month <= 2 { year - 1 } else { year };
	let era = if y >= 0 { y } else { y - 399 } / 400;
	let yoe = y - era * 400;
	let m = month as i64;
	let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day as i64 - 1;
	let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
	era * 146_097 + doe - 719_468
}

/// The date `days` after 1970-01-01: year, month (1–12), day.
pub const fn civil_from_days(days: i64) -> (i64, u32, u32) {
	let z = days + 719_468;
	let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
	let doe = z - era * 146_097;
	let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
	let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
	let mp = (5 * doy + 2) / 153;
	let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
	let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
	let year = yoe + era * 400 + if month <= 2 { 1 } else { 0 };
	(year, month, day)
}

/// Days in `month` of `year`.
const fn month_days(year: i64, month: u32) -> u32 {
	match month {
		4 | 6 | 9 | 11 => 30,
		2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
		2 => 28,
		_ => 31,
	}
}

/// Reads `n` ASCII digits at `*at`.
fn digits(b: &[u8], at: &mut usize, n: usize) -> Option<u32> {
	let s = b.get(*at..*at + n)?;
	if !s.iter().all(u8::is_ascii_digit) {
		return None;
	}
	*at += n;
	Some(s.iter().fold(0, |acc, d| acc * 10 + u32::from(d - b'0')))
}

/// `hh:mm[:ss[.fff]]` at `*at`: seconds into the day.
fn clock(b: &[u8], at: &mut usize) -> Option<f64> {
	let h = digits(b, at, 2)?;
	(b.get(*at) == Some(&b':')).then_some(())?;
	*at += 1;
	let m = digits(b, at, 2)?;
	let mut s = 0.0;
	if b.get(*at) == Some(&b':') {
		*at += 1;
		s = f64::from(digits(b, at, 2)?);
		if matches!(b.get(*at), Some(b'.' | b',')) {
			*at += 1;
			let start = *at;
			while b.get(*at).is_some_and(u8::is_ascii_digit) {
				*at += 1;
			}
			let frac = std::str::from_utf8(&b[start..*at]).ok()?;
			if frac.is_empty() {
				return None;
			}
			s += format!("0.{frac}").parse::<f64>().ok()?;
		}
	}
	(h < 24 && m < 60 && s < 61.0).then(|| f64::from(h * 3600 + m * 60) + s)
}

/// An ISO 8601 date or date-time, as seconds since the epoch.
///
/// Reads `2024-03-01`, `2024-03-01T10:20:30`,
/// a space for the `T`, fractions, `Z` or `±hh:mm` (Qt's
/// `QDateTime::fromString(…, Qt::ISODate)`): seconds since the epoch, and
/// whether its time is midnight.
pub fn parse_datetime(text: &str) -> Option<(f64, bool)> {
	let b = text.trim().as_bytes();
	let mut at = 0;
	let year = digits(b, &mut at, 4)?;
	(b.get(at) == Some(&b'-')).then_some(())?;
	at += 1;
	let month = digits(b, &mut at, 2)?;
	(b.get(at) == Some(&b'-')).then_some(())?;
	at += 1;
	let day = digits(b, &mut at, 2)?;
	let year = i64::from(year);
	if !(1..=12).contains(&month) || day == 0 || day > month_days(year, month) {
		return None;
	}
	let mut secs = 0.0;
	if at < b.len() {
		if !matches!(b[at], b'T' | b' ') {
			return None;
		}
		at += 1;
		secs = clock(b, &mut at)?;
		match b.get(at) {
			None => {},
			Some(b'Z') if at + 1 == b.len() => {},
			Some(&sign @ (b'+' | b'-')) => {
				at += 1;
				let h = digits(b, &mut at, 2)?;
				if b.get(at) == Some(&b':') {
					at += 1;
				}
				let m = digits(b, &mut at, 2)?;
				if at != b.len() {
					return None;
				}
				let off = f64::from(h * 3600 + m * 60);
				secs += if sign == b'+' { -off } else { off };
			},
			_ => return None,
		}
	}
	let midnight = secs == 0.0;
	Some((days_from_civil(year, month, day) as f64 * 86_400.0 + secs, midnight))
}

/// A time of day (`hh:mm` or `hh:mm:ss`, Qt's `QTime::fromString`):
/// seconds since midnight.
pub fn parse_time(text: &str) -> Option<f64> {
	let b = text.trim().as_bytes();
	let mut at = 0;
	let secs = clock(b, &mut at)?;
	(at == b.len()).then_some(secs)
}

/// An X value of a column of type `ty` as a coordinate (`NaN`: `NULL` or
/// unreadable, a gap). Labels place by row, so they never come here.
pub fn x_value(value: &Value, ty: ColumnType) -> f64 {
	if value.is_null() {
		return f64::NAN;
	}
	match ty {
		ColumnType::Date | ColumnType::DateTime => {
			parse_datetime(&value.text()).map_or(f64::NAN, |(s, _)| s)
		},
		ColumnType::Time => parse_time(&value.text()).unwrap_or(f64::NAN),
		ColumnType::Numeric | ColumnType::Label => number(value).unwrap_or(f64::NAN),
	}
}

/// A Y value: `NULL` is a gap (`NaN`), anything unreadable 0 (Qt's
/// `toDouble`).
pub fn y_value(value: &Value) -> f64 {
	if value.is_null() {
		f64::NAN
	} else {
		number(value).unwrap_or(0.0)
	}
}

/// A Y axis, spelled `y1` or `y2` in scenarios (`sqlite plot y1 total`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Grammar)]
pub enum YAxis {
	/// The left one.
	#[op("y1")]
	Y1,
	/// The right one.
	#[op("y2")]
	Y2,
}

/// One plotted column on one Y axis.
#[derive(Clone, Debug, PartialEq)]
pub struct Series {
	/// The column's name.
	pub name:  String,
	/// Its axis.
	pub axis:  YAxis,
	/// `#rrggbb`.
	pub color: String,
	/// How its points connect.
	pub line:  LineStyle,
	/// Its markers.
	pub shape: PointShape,
	/// A value per row (`NaN`: a gap).
	pub y:     Vec<f64>,
}

/// What the plot draws: the X values and every series.
#[derive(Clone, Debug, PartialEq)]
pub struct Data {
	/// The X column's name (`Row #` for row numbers).
	pub x_name: String,
	/// The X column's type.
	pub x_type: ColumnType,
	/// X per row (`NaN`: a gap; labels: the row number).
	pub x:      Vec<f64>,
	/// The X labels of a bar chart, per row.
	pub labels: Vec<String>,
	/// X never decreases (else the series keep row order, DB4S's curves).
	pub sorted: bool,
	/// The series.
	pub series: Vec<Series>,
}

impl Data {
	/// Whether it draws bars (an X of labels).
	pub fn bars(&self) -> bool {
		self.x_type == ColumnType::Label
	}

	/// Whether any series is on the right axis.
	pub fn has_y2(&self) -> bool {
		self.series.iter().any(|s| s.axis == YAxis::Y2)
	}
}

/// Whether `x` never decreases, gaps aside (DB4S compares neighbors, NaN
/// comparisons pass).
pub fn is_sorted(x: &[f64]) -> bool {
	x.is_sorted_by(|a, b| a.partial_cmp(b) != Some(std::cmp::Ordering::Greater))
}

/// The context menu's toggles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
	/// Show the legend.
	pub legend:  bool,
	/// Stack the bars.
	pub stacked: bool,
	/// Fixed number format.
	pub fixed:   bool,
	/// Logarithmic X.
	pub log_x:   bool,
	/// Logarithmic Y.
	pub log_y:   bool,
}

/// A range an axis shows, `lo < hi`.
pub type Range = [f64; 2];

/// Zoomed or panned ranges (`None`: fit the data).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Zoom {
	/// X.
	pub x:  Option<Range>,
	/// Left Y.
	pub y1: Option<Range>,
	/// Right Y.
	pub y2: Option<Range>,
}

/// The smallest value a log axis shows (DB4S clamps a bound ≤ 0 to it).
pub const LOG_FLOOR: f64 = 1e-3;

/// The data range of `values` (finite, positive only on a log axis), or
/// `None` without any.
fn extent(values: impl Iterator<Item = f64>, log: bool) -> Option<Range> {
	let mut r: Option<Range> = None;
	for v in values.filter(|v| v.is_finite() && (!log || *v > 0.0)) {
		r = Some(r.map_or([v, v], |[lo, hi]| [lo.min(v), hi.max(v)]));
	}
	r
}

/// `range` widened to show something: a single value gets ±1 (or a
/// decade), a log range never reaches 0, and a small margin keeps points
/// off the frame.
pub fn padded(range: Option<Range>, log: bool) -> Range {
	let [lo, hi] = range.unwrap_or(if log { [1.0, 10.0] } else { [0.0, 1.0] });
	if log {
		let (lo, hi) = (lo.max(LOG_FLOOR), hi.max(LOG_FLOOR));
		let (a, b) = (lo.log10(), hi.log10());
		let (a, b) = if (b - a).abs() < 1e-12 {
			(a - 1.0, b + 1.0)
		} else {
			(a, b)
		};
		let m = (b - a) * 0.04;
		return [10f64.powf(a - m), 10f64.powf(b + m)];
	}
	if (hi - lo).abs() < f64::EPSILON * hi.abs().max(1.0) {
		let d = if lo == 0.0 { 1.0 } else { lo.abs() * 0.1 };
		return [lo - d, hi + d];
	}
	let m = (hi - lo) * 0.04;
	[lo - m, hi + m]
}

/// "Nice" ticks across `[lo, hi]`: steps of 1, 2 or 5 × 10ⁿ giving at
/// most `max` ticks (at least 2 asked).
pub fn nice_ticks(lo: f64, hi: f64, max: usize) -> Vec<f64> {
	if !(lo.is_finite() && hi.is_finite()) || hi <= lo {
		return Vec::new();
	}
	let step = nice_step((hi - lo) / max.max(2) as f64);
	let first = (lo / step).ceil();
	let last = (hi / step).floor();
	if last - first > 1000.0 {
		return Vec::new();
	}
	// Ticks land on the step's decimals (no `3.4000000000000004`).
	let scale = 10f64.powi((-step.log10().floor()).max(0.0) as i32 + 1);
	if last < first {
		return Vec::new();
	}
	let mut ticks = Vec::new();
	for k in 0..=(last - first) as usize {
		let v = (first + k as f64) * step;
		let v = if scale > 1.0 {
			(v * scale).round() / scale
		} else {
			v
		};
		ticks.push(if v.abs() < step * 1e-9 { 0.0 } else { v });
	}
	ticks
}

/// The least of 1, 2, 5 × 10ⁿ not below `raw`.
fn nice_step(raw: f64) -> f64 {
	let p = 10f64.powf(raw.log10().floor());
	let f = raw / p;
	let n = if f <= 1.0 {
		1.0
	} else if f <= 2.0 {
		2.0
	} else if f <= 5.0 {
		5.0
	} else {
		10.0
	};
	n * p
}

/// Ticks of a log axis: every decade in `[lo, hi]` (thinned to at most
/// `max`), with 2 and 5 between when fewer than three decades show.
pub fn log_ticks(lo: f64, hi: f64, max: usize) -> Vec<f64> {
	if !(lo > 0.0 && hi > lo) {
		return Vec::new();
	}
	let (a, b) = (lo.log10().floor() as i32, hi.log10().ceil() as i32);
	let decades = (b - a).max(1) as usize;
	let every = decades.div_ceil(max.max(1)).max(1);
	let mut ticks = Vec::new();
	for e in (a..=b).step_by(every) {
		let base = 10f64.powi(e);
		let mults: &[f64] = if decades < 3 {
			&[1.0, 2.0, 5.0]
		} else {
			&[1.0]
		};
		for m in mults {
			let v = base * m;
			if v >= lo * (1.0 - 1e-9) && v <= hi * (1.0 + 1e-9) {
				ticks.push(v);
			}
		}
	}
	ticks
}

/// Time steps in seconds, below a month.
const TIME_STEPS: [f64; 19] = [
	1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 900.0, 1800.0, 3600.0, 7200.0,
	10_800.0, 21_600.0, 43_200.0, 86_400.0, 604_800.0,
];
/// Calendar steps in months.
const MONTH_STEPS: [u32; 5] = [1, 2, 3, 6, 12];

/// Ticks of a time axis over `[lo, hi]` seconds since the epoch: whole
/// seconds, minutes, hours, days or weeks below a month, then the first of
/// months and years (at most `max`).
pub fn time_ticks(lo: f64, hi: f64, max: usize) -> Vec<f64> {
	if !(lo.is_finite() && hi.is_finite()) || hi <= lo {
		return Vec::new();
	}
	let raw = (hi - lo) / max.max(2) as f64;
	if raw < 1.0 {
		return nice_ticks(lo, hi, max);
	}
	if let Some(&step) = TIME_STEPS.iter().find(|s| **s >= raw) {
		// Weeks start on Mondays (1970-01-05).
		let origin = if step == 604_800.0 {
			4.0 * 86_400.0
		} else {
			0.0
		};
		let first = ((lo - origin) / step).ceil();
		let mut ticks = Vec::new();
		let mut i = first;
		while origin + i * step <= hi && ticks.len() <= max * 2 {
			ticks.push(origin + i * step);
			i += 1.0;
		}
		return ticks;
	}
	let months = raw / (30.44 * 86_400.0);
	let step = match MONTH_STEPS.iter().find(|m| f64::from(**m) >= months) {
		Some(m) => *m,
		None => 12 * nice_step(months / 12.0).max(1.0) as u32,
	};
	let (y, m, _) = civil_from_days((lo / 86_400.0).floor() as i64);
	// The first boundary of `step` months at or after `lo`.
	let mut index = y * 12 + i64::from(m - 1);
	index = index.div_euclid(i64::from(step)) * i64::from(step);
	let mut ticks = Vec::new();
	loop {
		let (year, month) = (index.div_euclid(12), (index.rem_euclid(12) + 1) as u32);
		let t = days_from_civil(year, month, 1) as f64 * 86_400.0;
		if t > hi || ticks.len() > max * 2 {
			break;
		}
		if t >= lo {
			ticks.push(t);
		}
		index += i64::from(step);
	}
	ticks
}

/// Superscript digits for powers of ten.
fn superscript(n: i32) -> String {
	const SUP: [char; 10] = ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'];
	let mut out = String::new();
	if n < 0 {
		out.push('⁻');
	}
	let mut buf = std::fmt::NumBuffer::new();
	for d in n.unsigned_abs().format_into(&mut buf).bytes() {
		out.push(SUP[usize::from(d - b'0')]);
	}
	out
}

/// An axis number as DB4S formats it (`adjustOneAxisFormat`).
///
/// Fixed with
/// 0 decimals (2 for small ranges), or general with 2 significant digits
/// (6 for small ranges) and powers of ten written `1.5×10⁶`. A range is
/// big when its center is above 999 and it spans more than 10.
pub fn format_number(v: f64, fixed: bool, range: Range) -> String {
	let big = f64::midpoint(range[0], range[1]) > 999.0 && range[1] - range[0] > 10.0;
	if fixed {
		let p = if big { 0 } else { 2 };
		return format!("{v:.p$}");
	}
	general(v, if big { 2 } else { 6 })
}

/// `v` with `digits` significant digits, `%g` style (beautified powers).
fn general(v: f64, digits: usize) -> String {
	if v == 0.0 || !v.is_finite() {
		return if v.is_nan() {
			String::new()
		} else {
			String::from("0")
		};
	}
	let exp = v.abs().log10().floor() as i32;
	if exp < -4 || exp >= digits as i32 {
		let mant = v / 10f64.powi(exp);
		let mut m = format!("{mant:.prec$}", prec = digits.saturating_sub(1));
		trim_zeros(&mut m);
		return if m == "1" {
			format!("10{}", superscript(exp))
		} else if m == "-1" {
			format!("-10{}", superscript(exp))
		} else {
			format!("{m}×10{}", superscript(exp))
		};
	}
	let decimals = (digits as i32 - 1 - exp).max(0) as usize;
	let mut s = format!("{v:.decimals$}");
	trim_zeros(&mut s);
	s
}

/// Drops trailing zeros (and a trailing point) after a decimal point.
fn trim_zeros(s: &mut String) {
	if s.contains('.') {
		while s.ends_with('0') {
			s.pop();
		}
		if s.ends_with('.') {
			s.pop();
		}
	}
}

/// `secs` as a date, time or both, the way DB4S's tickers and hover read
/// (`yyyy-MM-dd`, `hh:mm:ss`, `yyyy-MM-dd hh:mm:ss`).
pub fn format_time(secs: f64, ty: ColumnType) -> String {
	if !secs.is_finite() {
		return String::new();
	}
	let whole = secs.floor() as i64;
	let (days, rest) = (whole.div_euclid(86_400), whole.rem_euclid(86_400));
	let (y, m, d) = civil_from_days(days);
	let (hh, mm, ss) = (rest / 3600, rest / 60 % 60, rest % 60);
	match ty {
		ColumnType::Date => format!("{y:04}-{m:02}-{d:02}"),
		ColumnType::Time => format!("{hh:02}:{mm:02}:{ss:02}"),
		_ => format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}:{ss:02}"),
	}
}

/// An X value for the hover readout and ticks of a `ty` axis.
pub fn format_x(v: f64, ty: ColumnType, fixed: bool, range: Range) -> String {
	if ty.is_time() {
		format_time(v, ty)
	} else {
		format_number(v, fixed, range)
	}
}

/// The rows to draw of a line sorted by X.
///
/// Per pixel column (one of
/// `buckets` across `range`) the first, lowest, highest and last point,
/// in row order, plus the gaps (`NaN` Y or X) that break it and the
/// points just outside the range that lead into it. Short series come
/// back whole.
pub fn decimate(x: &[f64], y: &[f64], range: Range, buckets: usize) -> Vec<usize> {
	let n = x.len().min(y.len());
	if n <= buckets.saturating_mul(4) || buckets == 0 {
		return (0..n).collect();
	}
	let [lo, hi] = range;
	let width = (hi - lo) / buckets as f64;
	let mut out = Vec::with_capacity(buckets * 4 + 8);
	// The open bucket: its index and first, min, max, last rows.
	let mut cur: Option<(i64, [usize; 4])> = None;
	let flush = |out: &mut Vec<usize>, b: [usize; 4]| {
		let mut four = b;
		four.sort_unstable();
		for i in four {
			if out.last() != Some(&i) {
				out.push(i);
			}
		}
	};
	let mut before = None;
	let mut after_taken = false;
	for i in 0..n {
		let (xi, yi) = (x[i], y[i]);
		if !(xi.is_finite() && yi.is_finite()) {
			if let Some((_, b)) = cur.take() {
				flush(&mut out, b);
			}
			if out.last() != Some(&i) {
				out.push(i);
			}
			continue;
		}
		if xi < lo {
			before = Some(i);
			continue;
		}
		if xi > hi {
			if !after_taken {
				if let Some((_, b)) = cur.take() {
					flush(&mut out, b);
				}
				out.push(i);
				after_taken = true;
			}
			continue;
		}
		if let Some(b) = before.take() {
			out.push(b);
		}
		let k = ((xi - lo) / width).floor() as i64;
		match &mut cur {
			Some((at, b)) if *at == k => {
				if yi < y[b[1]] {
					b[1] = i;
				}
				if yi > y[b[2]] {
					b[2] = i;
				}
				b[3] = i;
			},
			_ => {
				if let Some((_, b)) = cur.take() {
					flush(&mut out, b);
				}
				cur = Some((k, [i; 4]));
			},
		}
	}
	if let Some((_, b)) = cur {
		flush(&mut out, b);
	}
	out
}

/// One tick: where (px along its axis) and its text.
#[derive(Clone, Debug, PartialEq)]
pub struct Tick {
	/// Position in px.
	pub at:   f32,
	/// Its label.
	pub text: String,
}

/// An axis' mapping from values to px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scale {
	/// The range shown.
	pub range: Range,
	/// Logarithmic.
	pub log:   bool,
	/// The px of `range[0]`.
	pub from:  f32,
	/// The px of `range[1]`.
	pub to:    f32,
}

impl Scale {
	/// `v`'s px (`NaN` for gaps and, on a log axis, values ≤ 0).
	pub fn px(&self, v: f64) -> f32 {
		let t = if self.log {
			if v <= 0.0 {
				return f32::NAN;
			}
			(v.log10() - self.range[0].log10()) / (self.range[1].log10() - self.range[0].log10())
		} else {
			(v - self.range[0]) / (self.range[1] - self.range[0])
		};
		self.from + (t as f32) * (self.to - self.from)
	}

	/// The value at `px`.
	pub fn value(&self, px: f32) -> f64 {
		let t = f64::from((px - self.from) / (self.to - self.from));
		if self.log {
			let (a, b) = (self.range[0].log10(), self.range[1].log10());
			10f64.powf(a + t * (b - a))
		} else {
			self.range[0] + t * (self.range[1] - self.range[0])
		}
	}

	/// The range after zooming by `factor` (< 1 zooms in) about `px`.
	pub fn zoomed(&self, px: f32, factor: f64) -> Range {
		let at = self.value(px);
		if self.log {
			let (a, b, c) = (self.range[0].log10(), self.range[1].log10(), at.log10());
			[10f64.powf(c - (c - a) * factor), 10f64.powf(c + (b - c) * factor)]
		} else {
			[at - (at - self.range[0]) * factor, at + (self.range[1] - at) * factor]
		}
	}

	/// The range after dragging the content by `dpx`.
	pub fn panned(&self, dpx: f32) -> Range {
		[self.value(self.from - dpx), self.value(self.to - dpx)]
	}
}

/// One series as drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layer {
	/// The series' index in [`Data::series`].
	pub series: usize,
	/// Its color.
	pub color:  String,
	/// The line (path data; empty: none).
	pub line:   String,
	/// The markers (path data; empty: none).
	pub points: String,
	/// The markers are filled (discs).
	pub filled: bool,
	/// The bars (path data; empty: not a bar chart).
	pub bars:   String,
}

/// The plot laid out for a size: frame, axes, ticks and every series as
/// path data in px.
#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
	/// The whole size.
	pub size:     [f32; 2],
	/// The plotting rectangle `x, y, w, h`.
	pub frame:    [f32; 4],
	/// X.
	pub x:        Scale,
	/// Left Y.
	pub y1:       Scale,
	/// Right Y (when a series uses it).
	pub y2:       Option<Scale>,
	/// X ticks.
	pub x_ticks:  Vec<Tick>,
	/// Left ticks.
	pub y1_ticks: Vec<Tick>,
	/// Right ticks.
	pub y2_ticks: Vec<Tick>,
	/// X labels turn 60° (a bar chart's).
	pub rotate:   bool,
	/// The grid (path data).
	pub grid:     String,
	/// The series.
	pub layers:   Vec<Layer>,
	/// The X axis' title.
	pub x_label:  String,
	/// The left axis' title.
	pub y1_label: String,
	/// The right axis' title.
	pub y2_label: String,
	/// Rows drawn (after decimation), for `state`.
	pub drawn:    usize,
}

/// Approximate width of an axis label character (px at 11px).
const CHAR_W: f32 = 6.4;
/// Marker size (px; DB4S uses 5).
const MARK: f32 = 5.0;

/// The ranges `data` shows under `zoom` and `opts`: X, Y1, Y2.
pub fn ranges(data: &Data, opts: Options, zoom: Zoom) -> (Range, Range, Range) {
	let x = zoom.x.unwrap_or_else(|| {
		if data.bars() {
			[0.4, data.x.len() as f64 + 0.6]
		} else {
			padded(extent(data.x.iter().copied(), opts.log_x), opts.log_x)
		}
	});
	let y = |axis: YAxis| {
		let stacked = data.bars() && opts.stacked;
		let series = data.series.iter().filter(|s| s.axis == axis);
		let mut r = if stacked {
			let mut tops = vec![0.0f64; data.x.len()];
			let mut lows = vec![0.0f64; data.x.len()];
			for s in series {
				for (i, v) in s.y.iter().enumerate().filter(|(_, v)| v.is_finite()) {
					if *v >= 0.0 {
						tops[i] += v;
					} else {
						lows[i] += v;
					}
				}
			}
			extent(tops.into_iter().chain(lows), opts.log_y)
		} else {
			extent(series.flat_map(|s| s.y.iter().copied()), opts.log_y)
		};
		// Bars and impulses grow from zero.
		if !opts.log_y
			&& (data.bars()
				|| data
					.series
					.iter()
					.any(|s| s.axis == axis && s.line == LineStyle::Impulse))
		{
			r = r.map(|[lo, hi]| [lo.min(0.0), hi.max(0.0)]);
		}
		padded(r, opts.log_y)
	};
	(x, zoom.y1.unwrap_or_else(|| y(YAxis::Y1)), zoom.y2.unwrap_or_else(|| y(YAxis::Y2)))
}

/// Lays `data` out in `size` px.
pub fn scene(data: &Data, opts: Options, zoom: Zoom, size: [f32; 2]) -> Scene {
	let _span =
		tracing::trace_span!("plot_scene", rows = data.x.len(), series = data.series.len()).entered();
	let (xr, y1r, y2r) = ranges(data, opts, zoom);
	let has_y2 = data.has_y2();
	let log_x = opts.log_x && !data.bars();
	let tick_text = |v: f64, r: Range| format_number(v, opts.fixed, r);
	let y_ticks = |r: Range, h: f32| {
		let n = ((h / 36.0) as usize).clamp(2, 12);
		if opts.log_y {
			log_ticks(r[0], r[1], n)
		} else {
			nice_ticks(r[0], r[1], n)
		}
	};
	// The left and right margins fit the longest tick label.
	let rough_h = (size[1] - 60.0).max(40.0);
	let widest = |r: Range| {
		y_ticks(r, rough_h)
			.iter()
			.map(|v| tick_text(*v, r).chars().count())
			.max()
			.unwrap_or(1) as f32
			* CHAR_W
	};
	let left = 26.0 + widest(y1r);
	let right = if has_y2 { 26.0 + widest(y2r) } else { 14.0 };
	let longest_label = data
		.labels
		.iter()
		.map(|l| l.chars().count())
		.max()
		.unwrap_or(0)
		.min(18) as f32;
	let multi_line = data.x_type == ColumnType::DateTime;
	let bottom = if data.bars() {
		36.0 + (longest_label * CHAR_W * 0.87).max(12.0)
	} else if multi_line {
		50.0
	} else {
		38.0
	};
	let top = 12.0;
	let frame = [left, top, (size[0] - left - right).max(10.0), (size[1] - top - bottom).max(10.0)];
	let [fx, fy, fw, fh] = frame;
	let x = Scale { range: xr, log: log_x, from: fx, to: fx + fw };
	let y1 = Scale { range: y1r, log: opts.log_y, from: fy + fh, to: fy };
	let y2 = has_y2.then_some(Scale { range: y2r, log: opts.log_y, from: fy + fh, to: fy });
	// Ticks.
	let mut x_ticks = Vec::new();
	if data.bars() {
		// One per bar, thinned to what fits.
		let n = data.labels.len();
		let room = (fw / 14.0).max(1.0) as usize;
		let every = n.div_ceil(room).max(1);
		for (i, label) in data.labels.iter().enumerate().step_by(every) {
			let v = (i + 1) as f64;
			if v >= xr[0] && v <= xr[1] {
				x_ticks.push(Tick { at: x.px(v), text: shorten(label, 18) });
			}
		}
	} else {
		let label_w = if data.x_type.is_time() { 84.0 } else { 64.0 };
		let n = ((fw / label_w) as usize).clamp(2, 14);
		let values = if data.x_type.is_time() && !log_x {
			time_ticks(xr[0], xr[1], n)
		} else if log_x {
			log_ticks(xr[0], xr[1], n)
		} else {
			nice_ticks(xr[0], xr[1], n)
		};
		for v in values {
			x_ticks.push(Tick { at: x.px(v), text: format_x(v, data.x_type, opts.fixed, xr) });
		}
	}
	let y1_ticks: Vec<Tick> = y_ticks(y1r, fh)
		.into_iter()
		.map(|v| Tick { at: y1.px(v), text: tick_text(v, y1r) })
		.collect();
	let y2_ticks: Vec<Tick> = y2.map_or_default(|s| {
		y_ticks(y2r, fh)
			.into_iter()
			.map(|v| Tick { at: s.px(v), text: tick_text(v, y2r) })
			.collect()
	});
	let mut grid = String::new();
	for t in &y1_ticks {
		let _ = write!(grid, "M{fx:.1} {:.1}h{fw:.1}", t.at);
	}
	if !data.bars() {
		for t in &x_ticks {
			let _ = write!(grid, "M{:.1} {fy:.1}v{fh:.1}", t.at);
		}
	}
	// Series.
	let mut layers = Vec::with_capacity(data.series.len());
	let mut drawn = 0;
	let bars: Vec<usize> = (0..data.series.len()).collect();
	let mut stack_top = vec![0.0f64; data.x.len()];
	let mut stack_low = vec![0.0f64; data.x.len()];
	for (si, s) in data.series.iter().enumerate() {
		let ys = if s.axis == YAxis::Y2 {
			y2.unwrap_or(y1)
		} else {
			y1
		};
		let mut layer = Layer {
			series: si,
			color:  s.color.clone(),
			line:   String::new(),
			points: String::new(),
			filled: s.shape == PointShape::Disc,
			bars:   String::new(),
		};
		if data.bars() {
			let n = bars.len().max(1) as f64;
			let (width, offset) = if opts.stacked {
				(0.85, 0.0)
			} else {
				let group = 1.0 / n;
				((group - 0.15).max(group * 0.3), (si as f64 - (n - 1.0) / 2.0) * group)
			};
			for (i, v) in s.y.iter().enumerate() {
				if !v.is_finite() {
					continue;
				}
				let center = (i + 1) as f64 + offset;
				if center + width / 2.0 < xr[0] || center - width / 2.0 > xr[1] {
					continue;
				}
				let (base, top) = if opts.stacked {
					let slot = if *v >= 0.0 {
						&mut stack_top[i]
					} else {
						&mut stack_low[i]
					};
					let base = *slot;
					*slot += v;
					(base, *slot)
				} else {
					(0.0, *v)
				};
				let (x0, x1) = (x.px(center - width / 2.0), x.px(center + width / 2.0));
				let base_px = if ys.log { ys.from } else { ys.px(base) };
				let (y0, y1p) = (base_px, ys.px(top));
				if !(y1p.is_finite() && y0.is_finite()) {
					continue;
				}
				let (top_px, h) = (y0.min(y1p), (y0 - y1p).abs());
				let _ =
					write!(layer.bars, "M{x0:.1} {top_px:.1}h{:.1}v{h:.1}h{:.1}Z", x1 - x0, x0 - x1);
				drawn += 1;
			}
			layers.push(layer);
			continue;
		}
		let rows: Vec<usize> = if data.sorted {
			decimate(&data.x, &s.y, xr, fw.max(1.0) as usize)
		} else {
			(0..data.x.len().min(s.y.len())).collect()
		};
		drawn += rows.len();
		let style = if data.sorted {
			s.line
		} else if s.line == LineStyle::None {
			LineStyle::None
		} else {
			LineStyle::Line
		};
		layer.line = line_path(&rows, &data.x, &s.y, x, ys, style);
		if s.shape != PointShape::None && s.shape != PointShape::Dot {
			layer.points = points_path(&rows, &data.x, &s.y, x, ys, s.shape, frame);
		}
		layers.push(layer);
	}
	let names = |axis: YAxis| {
		data
			.series
			.iter()
			.filter(|s| s.axis == axis)
			.map(|s| s.name.as_str())
			.collect::<Vec<_>>()
			.join(" | ")
	};
	Scene {
		size,
		frame,
		x,
		y1,
		y2,
		x_ticks,
		y1_ticks,
		y2_ticks,
		rotate: data.bars(),
		grid,
		layers,
		x_label: data.x_name.clone(),
		y1_label: names(YAxis::Y1),
		y2_label: names(YAxis::Y2),
		drawn,
	}
}

/// `text` cut to `max` characters with an ellipsis.
fn shorten(text: &str, max: usize) -> String {
	if text.chars().count() <= max {
		return text.to_owned();
	}
	let mut s: String = text.chars().take(max - 1).collect();
	s.push('…');
	s
}

/// The path of `rows` joined by `style` (a gap starts a new subpath).
fn line_path(
	rows: &[usize],
	xs: &[f64],
	ys: &[f64],
	x: Scale,
	y: Scale,
	style: LineStyle,
) -> String {
	let mut d = String::with_capacity(rows.len() * 14);
	if style == LineStyle::None {
		return d;
	}
	let mut prev: Option<(f32, f32)> = None;
	for &i in rows {
		let (px, py) = (x.px(xs[i]), y.px(ys[i]));
		if !(px.is_finite() && py.is_finite()) {
			prev = None;
			continue;
		}
		match (style, prev) {
			(LineStyle::Impulse, _) => {
				let base = if y.log { y.from } else { y.px(0.0) };
				let _ = write!(d, "M{px:.1} {base:.1}V{py:.1}");
			},
			(_, None) => {
				let _ = write!(d, "M{px:.1} {py:.1}");
			},
			(LineStyle::StepLeft, Some(_)) => {
				let _ = write!(d, "H{px:.1}V{py:.1}");
			},
			(LineStyle::StepRight, Some(_)) => {
				let _ = write!(d, "V{py:.1}H{px:.1}");
			},
			(LineStyle::StepCenter, Some((ox, _))) => {
				let mid = f32::midpoint(ox, px);
				let _ = write!(d, "H{mid:.1}V{py:.1}H{px:.1}");
			},
			(_, Some(_)) => {
				let _ = write!(d, "L{px:.1} {py:.1}");
			},
		}
		prev = Some((px, py));
	}
	d
}

/// The markers of `rows` (one per pixel, inside the frame).
fn points_path(
	rows: &[usize],
	xs: &[f64],
	ys: &[f64],
	x: Scale,
	y: Scale,
	shape: PointShape,
	frame: [f32; 4],
) -> String {
	let mut d = String::new();
	let mut seen = std::collections::HashSet::new();
	for &i in rows {
		let (px, py) = (x.px(xs[i]), y.px(ys[i]));
		if !(px.is_finite() && py.is_finite())
			|| px < frame[0] - 1.0
			|| px > frame[0] + frame[2] + 1.0
			|| py < frame[1] - 1.0
			|| py > frame[1] + frame[3] + 1.0
		{
			continue;
		}
		if !seen.insert((px.round() as i32, py.round() as i32)) {
			continue;
		}
		marker(&mut d, shape, px, py);
	}
	d
}

/// Appends marker `shape` centered at (`x`, `y`) to path `d`.
pub fn marker(d: &mut String, shape: PointShape, x: f32, y: f32) {
	let r = MARK / 2.0;
	let circle = |d: &mut String| {
		let _ = write!(
			d,
			"M{:.1} {y:.1}a{r} {r} 0 1 0 {:.1} 0a{r} {r} 0 1 0 {:.1} 0",
			x - r,
			2.0 * r,
			-2.0 * r
		);
	};
	let square = |d: &mut String| {
		let _ = write!(d, "M{:.1} {:.1}h{}v{}h{}Z", x - r, y - r, 2.0 * r, 2.0 * r, -2.0 * r);
	};
	let cross = |d: &mut String, k: f32| {
		let _ = write!(
			d,
			"M{:.1} {:.1}L{:.1} {:.1}M{:.1} {:.1}L{:.1} {:.1}",
			x - k,
			y - k,
			x + k,
			y + k,
			x - k,
			y + k,
			x + k,
			y - k
		);
	};
	let plus = |d: &mut String, k: f32| {
		let _ = write!(d, "M{:.1} {y:.1}H{:.1}M{x:.1} {:.1}V{:.1}", x - k, x + k, y - k, y + k);
	};
	match shape {
		PointShape::None | PointShape::Dot => {},
		PointShape::Cross => cross(d, r),
		PointShape::Plus => plus(d, r),
		PointShape::Circle | PointShape::Disc => circle(d),
		PointShape::Square => square(d),
		PointShape::Diamond => {
			let _ = write!(
				d,
				"M{x:.1} {:.1}L{:.1} {y:.1}L{x:.1} {:.1}L{:.1} {y:.1}Z",
				y - r,
				x + r,
				y + r,
				x - r
			);
		},
		PointShape::Star => {
			cross(d, r * 0.7);
			plus(d, r);
		},
		PointShape::Triangle => {
			let _ = write!(
				d,
				"M{x:.1} {:.1}L{:.1} {:.1}L{:.1} {:.1}Z",
				y - r,
				x + r,
				y + r * 0.75,
				x - r,
				y + r * 0.75
			);
		},
		PointShape::TriangleInverted => {
			let _ = write!(
				d,
				"M{x:.1} {:.1}L{:.1} {:.1}L{:.1} {:.1}Z",
				y + r,
				x + r,
				y - r * 0.75,
				x - r,
				y - r * 0.75
			);
		},
		PointShape::CrossSquare => {
			square(d);
			cross(d, r);
		},
		PointShape::PlusSquare => {
			square(d);
			plus(d, r);
		},
		PointShape::CrossCircle => {
			circle(d);
			cross(d, r * 0.7);
		},
		PointShape::PlusCircle => {
			circle(d);
			plus(d, r);
		},
		PointShape::Peace => {
			circle(d);
			let k = r * 0.7;
			let _ = write!(
				d,
				"M{x:.1} {:.1}V{:.1}M{x:.1} {y:.1}L{:.1} {:.1}M{x:.1} {y:.1}L{:.1} {:.1}",
				y - r,
				y + r,
				x - k,
				y + k,
				x + k,
				y + k
			);
		},
	}
}

/// The row nearest to (`px`, `py`) within `reach` px: the series and the
/// row. Bars answer the bar under the pointer.
pub fn nearest(data: &Data, scene: &Scene, px: f32, py: f32, reach: f32) -> Option<(usize, usize)> {
	if data.bars() {
		let v = scene.x.value(px).round();
		if v < 1.0 || v > data.x.len() as f64 {
			return None;
		}
		let row = v as usize - 1;
		let si = data
			.series
			.iter()
			.position(|s| s.y.get(row).is_some_and(|y| y.is_finite()))?;
		return Some((si, row));
	}
	let mut best: Option<(f32, usize, usize)> = None;
	for (si, s) in data.series.iter().enumerate() {
		let ys = if s.axis == YAxis::Y2 {
			scene.y2.unwrap_or(scene.y1)
		} else {
			scene.y1
		};
		let candidates: Box<dyn Iterator<Item = usize>> = if data.sorted {
			// Rows within `reach` px of the pointer along X.
			let (lo, hi) = (scene.x.value(px - reach), scene.x.value(px + reach));
			let start = data.x.partition_point(|v| v.is_nan() || *v < lo);
			let end = data.x.partition_point(|v| v.is_nan() || *v <= hi);
			Box::new(start..end.max(start))
		} else {
			Box::new(0..data.x.len())
		};
		for row in candidates {
			let (x, y) = (scene.x.px(data.x[row]), ys.px(s.y.get(row).copied().unwrap_or(f64::NAN)));
			if !(x.is_finite() && y.is_finite()) {
				continue;
			}
			let dist = (x - px).hypot(y - py);
			if dist <= reach && best.is_none_or(|(b, ..)| dist < b) {
				best = Some((dist, si, row));
			}
		}
	}
	best.map(|(_, si, row)| (si, row))
}

/// The rows whose X lies between px `a` and `b` (a drag's span): first
/// and one past the last, in row order.
pub fn rows_between(data: &Data, scene: &Scene, a: f32, b: f32) -> std::ops::Range<usize> {
	let (lo, hi) = {
		let (p, q) = (scene.x.value(a.min(b)), scene.x.value(a.max(b)));
		(p.min(q), p.max(q))
	};
	let mut first = None;
	let mut last = 0;
	for (row, x) in data.x.iter().enumerate() {
		let x = if data.bars() { (row + 1) as f64 } else { *x };
		if x >= lo && x <= hi {
			first.get_or_insert(row);
			last = row;
		}
	}
	first.map_or_default(|f| f..last + 1)
}

/// Colors an exported plot is drawn in (the theme's, resolved).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Palette {
	/// Background.
	pub background: String,
	/// Text.
	pub text:       String,
	/// Dim text (ticks).
	pub dim:        String,
	/// Grid lines.
	pub grid:       String,
	/// The frame.
	pub axis:       String,
}

/// Escapes text for XML.
fn xml(text: &str) -> String {
	text
		.replace('&', "&amp;")
		.replace('<', "&lt;")
		.replace('>', "&gt;")
		.replace('"', "&quot;")
}

/// `scene` as a standalone SVG document in `colors` (Save as SVG), with a
/// legend of `data`'s series when asked.
pub fn svg(scene: &Scene, data: &Data, colors: &Palette, legend: bool) -> String {
	let _span = tracing::debug_span!("plot_svg", series = data.series.len()).entered();
	let [w, h] = scene.size;
	let [fx, fy, fw, fh] = scene.frame;
	let mut s = String::with_capacity(4096);
	let _ = write!(
		s,
		r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w:.0}" height="{h:.0}" viewBox="0 0 {w:.0} {h:.0}" font-family="Helvetica, Arial, sans-serif" font-size="11">"#
	);
	let _ = write!(s, r#"<rect width="{w:.0}" height="{h:.0}" fill="{}"/>"#, colors.background);
	let _ = write!(
		s,
		r#"<path d="{}" stroke="{}" stroke-width="1" fill="none"/>"#,
		scene.grid, colors.grid
	);
	let _ = write!(
		s,
		r#"<rect x="{fx:.1}" y="{fy:.1}" width="{fw:.1}" height="{fh:.1}" fill="none" stroke="{}"/>"#,
		colors.axis
	);
	let _ = write!(
		s,
		r#"<g clip-path="url(#frame)"><clipPath id="frame"><rect x="{fx:.1}" y="{fy:.1}" width="{fw:.1}" height="{fh:.1}"/></clipPath>"#
	);
	for l in &scene.layers {
		if !l.bars.is_empty() {
			let _ = write!(
				s,
				r#"<path d="{}" fill="{}" fill-opacity="0.85" stroke="{}"/>"#,
				l.bars, l.color, l.color
			);
		}
		if !l.line.is_empty() {
			let _ = write!(
				s,
				r#"<path d="{}" fill="none" stroke="{}" stroke-width="1.5" stroke-linejoin="round"/>"#,
				l.line, l.color
			);
		}
		if !l.points.is_empty() {
			let fill = if l.filled { l.color.as_str() } else { "none" };
			let _ = write!(
				s,
				r#"<path d="{}" fill="{fill}" stroke="{}" stroke-width="1.2"/>"#,
				l.points, l.color
			);
		}
	}
	s.push_str("</g>");
	let base = fy + fh;
	for t in &scene.x_ticks {
		if scene.rotate {
			let _ = write!(
				s,
				r#"<text transform="translate({:.1} {:.1}) rotate(-60)" text-anchor="end" fill="{}">{}</text>"#,
				t.at + 3.0,
				base + 10.0,
				colors.dim,
				xml(&t.text)
			);
		} else {
			let mut lines = t.text.splitn(2, ' ');
			let first = lines.next().unwrap_or_default();
			let _ = write!(
				s,
				r#"<text x="{:.1}" y="{:.1}" text-anchor="middle" fill="{}">{}"#,
				t.at,
				base + 15.0,
				colors.dim,
				xml(first)
			);
			// Date-times break after the date (no other tick has a space).
			if let Some(second) = lines.next() {
				let _ = write!(s, r#"<tspan x="{:.1}" dy="13">{}</tspan>"#, t.at, xml(second));
			}
			s.push_str("</text>");
		}
	}
	for t in &scene.y1_ticks {
		let _ = write!(
			s,
			r#"<text x="{:.1}" y="{:.1}" text-anchor="end" fill="{}">{}</text>"#,
			fx - 6.0,
			t.at + 4.0,
			colors.dim,
			xml(&t.text)
		);
	}
	for t in &scene.y2_ticks {
		let _ = write!(
			s,
			r#"<text x="{:.1}" y="{:.1}" fill="{}">{}</text>"#,
			fx + fw + 6.0,
			t.at + 4.0,
			colors.dim,
			xml(&t.text)
		);
	}
	let _ = write!(
		s,
		r#"<text x="{:.1}" y="{:.1}" text-anchor="middle" fill="{}">{}</text>"#,
		fx + fw / 2.0,
		h - 6.0,
		colors.text,
		xml(&scene.x_label)
	);
	let _ = write!(
		s,
		r#"<text transform="translate(12 {:.1}) rotate(-90)" text-anchor="middle" fill="{}">{}</text>"#,
		fy + fh / 2.0,
		colors.text,
		xml(&scene.y1_label)
	);
	if scene.y2.is_some() {
		let _ = write!(
			s,
			r#"<text transform="translate({:.1} {:.1}) rotate(90)" text-anchor="middle" fill="{}">{}</text>"#,
			w - 10.0,
			fy + fh / 2.0,
			colors.text,
			xml(&scene.y2_label)
		);
	}
	if legend && !data.series.is_empty() {
		let lh = 16.0;
		let lw = 24.0
			+ data
				.series
				.iter()
				.map(|s| s.name.chars().count())
				.max()
				.unwrap_or(0) as f32
				* CHAR_W;
		let (lx, ly) = (fx + fw - lw - 8.0, fy + 8.0);
		let _ = write!(
			s,
			r#"<rect x="{lx:.1}" y="{ly:.1}" width="{lw:.1}" height="{:.1}" rx="6" fill="{}" fill-opacity="0.6" stroke="{}"/>"#,
			lh * data.series.len() as f32 + 8.0,
			colors.background,
			colors.grid
		);
		for (i, series) in data.series.iter().enumerate() {
			let y = ly + 4.0 + lh * i as f32 + lh / 2.0;
			let _ = write!(
				s,
				r#"<rect x="{:.1}" y="{:.1}" width="10" height="3" rx="1.5" fill="{}"/>"#,
				lx + 6.0,
				y - 1.5,
				series.color
			);
			let _ = write!(
				s,
				r#"<text x="{:.1}" y="{:.1}" fill="{}">{}</text>"#,
				lx + 20.0,
				y + 4.0,
				colors.text,
				xml(&series.name)
			);
		}
	}
	s.push_str("</svg>");
	s
}

#[cfg(test)]
mod tests {
	use stencil_db::sqlite::{Value, project::LineStyle};

	use super::*;

	fn t(s: &str) -> Value {
		Value::Text(s.to_owned())
	}

	#[test]
	fn guess_follows_db4s() {
		assert_eq!(guess(&[Value::Integer(1), Value::Null, t("2.5")]), Some(ColumnType::Numeric));
		assert_eq!(guess(&[t("2024-01-02"), t("2024-01-03")]), Some(ColumnType::Date));
		assert_eq!(guess(&[t("2024-01-02 10:00:00"), t("2024-01-03")]), Some(ColumnType::DateTime));
		assert_eq!(guess(&[t("2024-01-02"), t("2024-01-03T10:00:00")]), Some(ColumnType::DateTime));
		assert_eq!(guess(&[t("10:30"), t("11:00:05")]), Some(ColumnType::Time));
		// A label stops the look: later rows don't change it.
		assert_eq!(guess(&[t("rock"), Value::Integer(1)]), Some(ColumnType::Label));
		// Only the first ten rows count.
		let mut rows = vec![Value::Integer(1); 10];
		rows.push(t("late"));
		assert_eq!(guess(&rows), Some(ColumnType::Numeric));
		assert_eq!(guess(&[]), None);
	}

	#[test]
	fn dates_parse_as_seconds_since_the_epoch() {
		assert_eq!(parse_datetime("1970-01-01"), Some((0.0, true)));
		assert_eq!(parse_datetime("2000-03-01T00:00:01"), Some((951_868_801.0, false)));
		assert_eq!(parse_datetime("2000-03-01 12:00"), Some((951_912_000.0, false)));
		assert_eq!(parse_datetime("2000-03-01T12:00:00+02:00"), Some((951_904_800.0, false)));
		assert_eq!(parse_datetime("2000-03-01T12:00:00.5Z").map(|d| d.0), Some(951_912_000.5));
		assert_eq!(parse_datetime("2023-02-29"), None);
		assert_eq!(parse_datetime("2024-02-29").map(|d| d.1), Some(true));
		assert_eq!(parse_datetime("20240229"), None);
		assert_eq!(parse_datetime("2024-01-02x"), None);
		assert_eq!(parse_time("01:02:03"), Some(3723.0));
		assert_eq!(parse_time("23:59"), Some(86_340.0));
		assert_eq!(parse_time("24:00"), None);
		assert_eq!(parse_time("1:02"), None);
		for days in [-800_000, -1, 0, 59, 11_016, 2_932_896] {
			let (y, m, d) = civil_from_days(days);
			assert_eq!(days_from_civil(y, m, d), days);
		}
		assert_eq!(format_time(951_912_000.0, ColumnType::DateTime), "2000-03-01 12:00:00");
		assert_eq!(format_time(-1.0, ColumnType::Date), "1969-12-31");
		assert_eq!(format_time(3723.0, ColumnType::Time), "01:02:03");
	}

	#[test]
	fn values_read_like_qt() {
		assert!(y_value(&Value::Null).is_nan());
		assert_eq!(y_value(&t("abc")), 0.0);
		assert_eq!(y_value(&t(" 1e3 ")), 1000.0);
		assert!(number(&t("inf")).is_none());
		assert!(x_value(&t("nope"), ColumnType::Date).is_nan());
		assert_eq!(x_value(&t("00:01"), ColumnType::Time), 60.0);
	}

	#[test]
	fn nice_ticks_step_by_1_2_5() {
		assert_eq!(nice_ticks(0.0, 10.0, 5), vec![0.0, 2.0, 4.0, 6.0, 8.0, 10.0]);
		assert_eq!(nice_ticks(-0.3, 0.3, 4), vec![-0.2, 0.0, 0.2]);
		assert_eq!(nice_ticks(3.0, 3.5, 3), vec![3.0, 3.2, 3.4]);
		assert_eq!(nice_ticks(1.0, 0.0, 5), Vec::<f64>::new());
		let big = nice_ticks(0.0, 1e9, 5);
		assert_eq!(big.first(), Some(&0.0));
		assert_eq!(big[1], 2e8);
		// A tick never lands outside the range.
		for (lo, hi) in [(0.13, 9.7), (-123.0, 77.0), (1e-5, 3e-5)] {
			let ticks = nice_ticks(lo, hi, 6);
			assert!(ticks.len() >= 2 && ticks.len() <= 7, "{lo}..{hi}: {ticks:?}");
			assert!(ticks.iter().all(|t| *t >= lo && *t <= hi));
		}
	}

	#[test]
	fn log_and_time_ticks() {
		assert_eq!(log_ticks(1.0, 1000.0, 10), vec![1.0, 10.0, 100.0, 1000.0]);
		assert_eq!(log_ticks(1.0, 20.0, 10), vec![1.0, 2.0, 5.0, 10.0, 20.0]);
		assert!(log_ticks(0.0, 10.0, 5).is_empty());
		// Hours across a day.
		let day = 86_400.0 * 19_000.0;
		let hours = time_ticks(day, day + 86_400.0, 6);
		assert!(
			hours
				.array_windows()
				.all(|&[a, b]| b - a == 14_400.0 || b - a == 21_600.0),
			"{hours:?}"
		);
		// Month starts across two years.
		let start = days_from_civil(2022, 3, 10) as f64 * 86_400.0;
		let end = days_from_civil(2024, 2, 1) as f64 * 86_400.0;
		let months = time_ticks(start, end, 8);
		assert!(!months.is_empty());
		for m in &months {
			assert_eq!(
				civil_from_days((*m / 86_400.0) as i64).2,
				1,
				"{}",
				format_time(*m, ColumnType::Date)
			);
		}
		assert!(months.iter().all(|m| *m >= start && *m <= end));
	}

	#[test]
	fn numbers_format_like_db4s() {
		assert_eq!(format_number(2.5, false, [0.0, 10.0]), "2.5");
		assert_eq!(format_number(2.5, true, [0.0, 10.0]), "2.50");
		assert_eq!(format_number(15_000.0, true, [0.0, 30_000.0]), "15000");
		assert_eq!(format_number(1_500_000.0, false, [0.0, 3e6]), "1.5×10⁶");
		assert_eq!(format_number(1e-5, false, [0.0, 1e-4]), "10⁻⁵");
		assert_eq!(format_number(0.0, false, [0.0, 1.0]), "0");
	}

	#[test]
	fn decimation_keeps_the_envelope() {
		let n = 50_000;
		let x: Vec<f64> = (0..n).map(f64::from).collect();
		let y: Vec<f64> = (0..n)
			.map(|i| {
				if i == 25_123 {
					1000.0
				} else {
					f64::from(i % 7)
				}
			})
			.collect();
		let rows = decimate(&x, &y, [0.0, f64::from(n)], 500);
		assert!(rows.len() <= 500 * 4 + 4, "{}", rows.len());
		assert!(rows.is_sorted_by(|a, b| a < b), "row order");
		assert!(rows.contains(&25_123), "the spike survives");
		assert_eq!(rows.first(), Some(&0));
		assert_eq!(rows.last(), Some(&(n as usize - 1)));
		// Gaps survive too, and short series come back whole.
		let mut gappy = y.clone();
		gappy[30_000] = f64::NAN;
		assert!(decimate(&x, &gappy, [0.0, f64::from(n)], 500).contains(&30_000));
		assert_eq!(decimate(&x[..10], &y[..10], [0.0, 10.0], 500), (0..10).collect::<Vec<_>>());
		// Zoomed in: rows outside the range go, but one on each side leads in.
		let zoomed = decimate(&x, &y, [1000.0, 1100.0], 10);
		assert_eq!(zoomed.first(), Some(&999));
		assert_eq!(zoomed.last(), Some(&1101));
	}

	fn data(x: Vec<f64>, ys: Vec<Vec<f64>>, ty: ColumnType) -> Data {
		let n = x.len();
		Data {
			x_name: String::from("x"),
			x_type: ty,
			sorted: is_sorted(&x),
			labels: if ty == ColumnType::Label {
				(0..n).map(|i| format!("L{i}")).collect()
			} else {
				Vec::new()
			},
			x,
			series: ys
				.into_iter()
				.enumerate()
				.map(|(i, y)| Series {
					name: format!("s{i}"),
					axis: if i == 2 { YAxis::Y2 } else { YAxis::Y1 },
					color: String::from("#1f77b4"),
					line: LineStyle::Line,
					shape: PointShape::Circle,
					y,
				})
				.collect(),
		}
	}

	#[test]
	fn scenes_map_values_into_the_frame() {
		let d = data(vec![0.0, 1.0, 2.0], vec![vec![0.0, 5.0, 10.0]], ColumnType::Numeric);
		let s = scene(&d, Options::default(), Zoom::default(), [400.0, 300.0]);
		let [fx, fy, fw, fh] = s.frame;
		assert!(fx > 0.0 && fy > 0.0 && fx + fw < 400.0 && fy + fh < 300.0);
		// Low values sit low, high values high.
		assert!(s.y1.px(0.0) > s.y1.px(10.0));
		// Pixels are f32.
		assert!((s.x.value(s.x.px(1.5)) - 1.5).abs() < 1e-4);
		assert!(s.layers[0].line.starts_with('M'));
		assert_eq!(s.layers[0].line.matches('L').count(), 2);
		assert!(!s.layers[0].points.is_empty());
		assert!(s.y2.is_none());
		// A gap splits the line.
		let g =
			data(vec![0.0, 1.0, 2.0, 3.0], vec![vec![1.0, f64::NAN, 2.0, 3.0]], ColumnType::Numeric);
		let s = scene(&g, Options::default(), Zoom::default(), [400.0, 300.0]);
		assert_eq!(s.layers[0].line.matches('M').count(), 2);
	}

	#[test]
	fn bars_group_and_stack() {
		let d = data(vec![1.0, 2.0], vec![vec![1.0, 2.0], vec![3.0, 4.0]], ColumnType::Label);
		let grouped = scene(&d, Options::default(), Zoom::default(), [400.0, 300.0]);
		assert!(grouped.rotate);
		assert_eq!(grouped.x_ticks.len(), 2);
		assert_eq!(
			grouped
				.layers
				.iter()
				.map(|l| l.bars.matches('Z').count())
				.sum::<usize>(),
			4
		);
		let (_, y1, _) = ranges(&d, Options { stacked: true, ..Options::default() }, Zoom::default());
		// Stacked: the second row's bars reach 2 + 4.
		assert!(y1[1] >= 6.0 && y1[0] <= 0.0);
		let (_, y1, _) = ranges(&d, Options::default(), Zoom::default());
		assert!(y1[1] < 6.0);
	}

	#[test]
	fn nearest_and_spans_find_rows() {
		let d = data(vec![0.0, 1.0, 2.0, 3.0], vec![vec![0.0, 1.0, 2.0, 3.0]], ColumnType::Numeric);
		let s = scene(&d, Options::default(), Zoom::default(), [400.0, 300.0]);
		let (px, py) = (s.x.px(2.0), s.y1.px(2.0));
		assert_eq!(nearest(&d, &s, px + 2.0, py - 1.0, 8.0), Some((0, 2)));
		assert_eq!(nearest(&d, &s, px + 30.0, py - 90.0, 8.0), None);
		assert_eq!(rows_between(&d, &s, s.x.px(0.5), s.x.px(2.5)), 1..3);
		assert_eq!(rows_between(&d, &s, s.x.px(10.0), s.x.px(11.0)), 0..0);
	}

	#[test]
	fn svg_export_is_a_document() {
		let d = data(vec![0.0, 1.0], vec![vec![1.0, 2.0]], ColumnType::Numeric);
		let s = scene(&d, Options::default(), Zoom::default(), [300.0, 200.0]);
		let colors = Palette {
			background: String::from("#ffffff"),
			text:       String::from("#111111"),
			dim:        String::from("#666666"),
			grid:       String::from("#eeeeee"),
			axis:       String::from("#cccccc"),
		};
		let doc = svg(&s, &d, &colors, true);
		assert!(doc.starts_with("<svg") && doc.ends_with("</svg>"));
		assert!(stencil_image::svg::Svg::parse(doc.as_bytes()).is_ok());
		assert!(doc.contains(">s0</text>"));
	}
}
