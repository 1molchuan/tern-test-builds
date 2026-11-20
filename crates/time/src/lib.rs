//! Shared relative-time formatting, elapsed durations and the process's
//! pinnable wall clock ([`clock`]).

pub mod clock;

/// How a relative age is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
	/// Compact labels such as `2h`; ages under a minute are `now`.
	Compact,
	/// Prose such as `2 hours ago` or `yesterday`; ages under a minute are `just
	/// now`.
	Prose,
}

/// The largest unit allowed in a relative age.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Unit {
	/// Minutes of 60 seconds.
	Minute,
	/// Hours of 60 minutes.
	Hour,
	/// Days of 24 hours.
	Day,
	/// Weeks of 7 days.
	Week,
	/// Months of 30 days.
	Month,
	/// Years of 365 days.
	Year,
}

/// How the number in the selected unit is rounded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rounding {
	/// Discard the fractional part.
	Floor,
	/// Round to the nearest whole unit, with halves rounded up.
	Nearest,
}

/// Options for displaying a relative age.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
	/// Compact or prose labels.
	pub form:     Form,
	/// Largest permitted unit; older ages use more of that unit.
	pub max:      Unit,
	/// Rounding within the selected unit.
	pub rounding: Rounding,
}

impl Format {
	/// Compact labels, floored, up to years.
	pub const COMPACT: Self =
		Self { form: Form::Compact, max: Unit::Year, rounding: Rounding::Floor };
	/// Prose labels, floored, up to years.
	pub const PROSE: Self =
		Self { form: Form::Prose, max: Unit::Year, rounding: Rounding::Floor };
}

/// Formats the age between timestamps in seconds, regardless of epoch.
///
/// Future timestamps are treated as zero age. Unit selection uses the exact
/// elapsed time before rounding; for example, 59m 59s rounded to nearest is
/// `60m`, not `1h`. Months and years are fixed spans, not calendar units.
pub fn ago(now: i64, then: i64, format: Format) -> String {
	let secs = now.saturating_sub(then).max(0);
	if secs < 60 {
		return match format.form {
			Form::Compact => "now",
			Form::Prose => "just now",
		}
		.to_owned();
	}
	const UNITS: [(Unit, i64, &str, &str); 6] = [
		(Unit::Year, 31_536_000, "y", "year"),
		(Unit::Month, 2_592_000, "mo", "month"),
		(Unit::Week, 604_800, "w", "week"),
		(Unit::Day, 86_400, "d", "day"),
		(Unit::Hour, 3_600, "h", "hour"),
		(Unit::Minute, 60, "m", "minute"),
	];
	let (unit, per, compact, prose) = UNITS
		.into_iter()
		.find(|(unit, per, ..)| *unit <= format.max && secs >= *per)
		.expect("minute is the smallest unit");
	let whole = secs / per;
	let rem = secs % per;
	let n = whole + i64::from(format.rounding == Rounding::Nearest && rem >= per - rem);
	match format.form {
		Form::Compact => format!("{n}{compact}"),
		Form::Prose if unit == Unit::Day && n == 1 => "yesterday".to_owned(),
		Form::Prose => format!("{n} {prose}{} ago", if n == 1 { "" } else { "s" }),
	}
}

/// Elapsed milliseconds from `then` to `now`, clamped to zero on clock skew
/// and to `i64::MAX` if the unsigned difference does not fit.
pub fn elapsed_millis(now: u64, then: u64) -> i64 {
	i64::try_from(now.saturating_sub(then)).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
	use super::{Format, Rounding, Unit, ago, elapsed_millis};

	#[test]
	fn ladder_boundaries_in_both_forms() {
		for (secs, compact, prose) in [
			(59, "now", "just now"),
			(60, "1m", "1 minute ago"),
			(3_599, "59m", "59 minutes ago"),
			(3_600, "1h", "1 hour ago"),
			(86_399, "23h", "23 hours ago"),
			(86_400, "1d", "yesterday"),
			(604_799, "6d", "6 days ago"),
			(604_800, "1w", "1 week ago"),
			(2_591_999, "4w", "4 weeks ago"),
			(2_592_000, "1mo", "1 month ago"),
			(31_535_999, "12mo", "12 months ago"),
			(31_536_000, "1y", "1 year ago"),
		] {
			assert_eq!(ago(secs, 0, Format::COMPACT), compact);
			assert_eq!(ago(secs, 0, Format::PROSE), prose);
		}
	}

	#[test]
	fn rounding_caps_and_future() {
		let nearest = Format { rounding: Rounding::Nearest, ..Format::COMPACT };
		assert_eq!(ago(89, 0, nearest), "1m");
		assert_eq!(ago(90, 0, nearest), "2m");
		assert_eq!(ago(3_599, 0, nearest), "60m");
		assert_eq!(ago(3_600, 0, nearest), "1h");
		assert_eq!(
			ago(86_400 + 43_200 - 1, 0, Format { rounding: Rounding::Nearest, ..Format::PROSE }),
			"yesterday"
		);
		assert_eq!(
			ago(86_400 + 43_200, 0, Format { rounding: Rounding::Nearest, ..Format::PROSE }),
			"2 days ago"
		);
		assert_eq!(ago(365 * 86_400, 0, Format { max: Unit::Day, ..Format::COMPACT }), "365d");
		assert_eq!(ago(7_200, 0, Format { max: Unit::Minute, ..Format::PROSE }), "120 minutes ago");
		assert_eq!(ago(0, 1, Format::COMPACT), "now");
		assert_eq!(ago(i64::MIN, i64::MAX, Format::PROSE), "just now");
		assert_eq!(elapsed_millis(1, 2), 0);
		assert_eq!(elapsed_millis(2, 1), 1);
		assert_eq!(elapsed_millis(u64::MAX, 0), i64::MAX);
	}
}
