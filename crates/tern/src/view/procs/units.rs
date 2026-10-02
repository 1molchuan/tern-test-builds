//! How a task-manager block writes its amounts: sizes, rates, shares and ages,
//! short enough for a table cell.

/// Binary size steps and their names.
const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];

/// `bytes` in the largest unit that keeps it at least 1 (`512 KB`,
/// `1.4 GB`): one decimal below 10, none above.
pub fn size(bytes: u64) -> String {
	#[expect(clippy::cast_precision_loss, reason = "sizes shown to one decimal")]
	let mut value = bytes as f64;
	let mut unit = 0;
	while value >= 1024.0 && unit + 1 < UNITS.len() {
		value /= 1024.0;
		unit += 1;
	}
	if unit == 0 {
		return format!("{bytes} B");
	}
	if value < 10.0 {
		format!("{value:.1} {}", UNITS[unit])
	} else {
		format!("{value:.0} {}", UNITS[unit])
	}
}

/// A per-second amount of bytes (`1.2 MB/s`); nothing moving is empty.
pub fn rate(bytes: u64) -> String {
	if bytes == 0 {
		return String::new();
	}
	format!("{}/s", size(bytes))
}

/// A share in percent, as process monitors print it: one decimal
/// (`0.0`, `12.5`, `340.2`).
pub fn share(percent: f32) -> String {
	format!("{:.1}", percent.max(0.0))
}

/// How long ago `then` was, at `now` (unix seconds): `just now`, `4 min`,
/// `3 h 20 min`, `2 days`.
pub fn ago(then: u64, now: u64) -> String {
	let secs = now.saturating_sub(then);
	match secs {
		0..60 => String::from("just now"),
		60..3600 => format!("{} min", secs / 60),
		3600..86_400 => {
			let (h, m) = (secs / 3600, secs % 3600 / 60);
			if m == 0 {
				format!("{h} h")
			} else {
				format!("{h} h {m} min")
			}
		},
		_ => {
			let days = secs / 86_400;
			if days == 1 {
				String::from("1 day")
			} else {
				format!("{days} days")
			}
		},
	}
}

#[cfg(test)]
mod tests {
	use super::{ago, rate, share, size};

	#[test]
	fn sizes_step_up_at_each_unit_and_keep_a_decimal_only_below_ten() {
		assert_eq!(size(0), "0 B");
		assert_eq!(size(1023), "1023 B");
		assert_eq!(size(1024), "1.0 KB");
		assert_eq!(size(10 * 1024 * 1024), "10 MB");
		assert_eq!(size(3 * 1024 * 1024 * 1024 / 2), "1.5 GB");
		assert_eq!(rate(0), "", "an idle disk says nothing");
	}

	#[test]
	fn shares_never_read_negative() {
		assert_eq!(share(-0.01), "0.0");
		assert_eq!(share(340.25), "340.2");
	}

	#[test]
	fn ages_name_the_largest_unit_and_survive_clock_skew() {
		assert_eq!(ago(100, 90), "just now", "started after now (skew)");
		assert_eq!(ago(0, 59), "just now");
		assert_eq!(ago(0, 60), "1 min");
		assert_eq!(ago(0, 3600 * 3), "3 h");
		assert_eq!(ago(0, 3600 * 3 + 1200), "3 h 20 min");
		assert_eq!(ago(0, 86_400 * 2 + 5), "2 days");
	}
}
