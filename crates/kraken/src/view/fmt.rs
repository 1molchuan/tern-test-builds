//! Display formatting shared by the views: relative and absolute dates,
//! path splitting and counts (initials and mark colours are kit's
//! [`stencil_kit::initials`] / [`stencil_kit::avatar_background`]).

use jiff::{Timestamp, tz::TimeZone};

/// `now`-relative age of Unix time `secs`: `now`, `5m`, `3h`, `2d`, `4w`,
/// `7mo`, `2y`.
pub fn ago(secs: i64, now: i64) -> String {
	let d = (now - secs).max(0);
	match d {
		0..60 => String::from("now"),
		60..3600 => format!("{}m", d / 60),
		3600..86_400 => format!("{}h", d / 3600),
		86_400..604_800 => format!("{}d", d / 86_400),
		604_800..2_592_000 => format!("{}w", d / 604_800),
		2_592_000..31_536_000 => format!("{}mo", d / 2_592_000),
		_ => format!("{}y", d / 31_536_000),
	}
}

/// Unix time `secs` in the local zone: `Mar 4, 2026 · 14:07`.
pub fn date(secs: i64) -> String {
	let Ok(ts) = Timestamp::from_second(secs) else {
		return String::new();
	};
	ts.to_zoned(TimeZone::system())
		.strftime("%b %-d, %Y · %H:%M")
		.to_string()
}

/// Unix time `secs` compactly for graph rows: `14:07` today, `Mar 4` this
/// year, `Mar 4, 2024` before.
pub fn short_date(secs: i64, now: i64) -> String {
	let (Ok(ts), Ok(now)) = (Timestamp::from_second(secs), Timestamp::from_second(now)) else {
		return String::new();
	};
	let zone = TimeZone::system();
	let (at, today) = (ts.to_zoned(zone.clone()), now.to_zoned(zone));
	if at.date() == today.date() {
		at.strftime("%H:%M").to_string()
	} else if at.year() == today.year() {
		at.strftime("%b %-d").to_string()
	} else {
		at.strftime("%b %-d, %Y").to_string()
	}
}

/// Now as Unix seconds.
pub fn now() -> i64 {
	Timestamp::now().as_second()
}

/// `path` split into its directory (with the trailing `/`, empty at the
/// root) and file name.
pub fn split_path(path: &str) -> (&str, &str) {
	match path.rfind('/') {
		Some(at) => (&path[..=at], &path[at + 1..]),
		None => ("", path),
	}
}

/// `n` with `one` or `many` (`1 file`, `3 files`).
pub fn count(n: usize, one: &str, many: &str) -> String {
	format!("{n} {}", if n == 1 { one } else { many })
}

#[cfg(test)]
mod tests {
	use super::{ago, count, split_path};

	#[test]
	fn ages_step_through_units() {
		let now = 10_000_000;
		assert_eq!(ago(now, now), "now");
		assert_eq!(ago(now - 59, now), "now");
		assert_eq!(ago(now - 60, now), "1m");
		assert_eq!(ago(now - 7200, now), "2h");
		assert_eq!(ago(now - 86_400 * 3, now), "3d");
		assert_eq!(ago(now - 86_400 * 14, now), "2w");
		assert_eq!(ago(now + 50, now), "now");
	}

	#[test]
	fn paths_split_at_the_last_slash() {
		assert_eq!(split_path("src/ui/app.rs"), ("src/ui/", "app.rs"));
		assert_eq!(split_path("README.md"), ("", "README.md"));
	}

	#[test]
	fn counts_pick_singular_or_plural() {
		assert_eq!(count(1, "file", "files"), "1 file");
		assert_eq!(count(2, "file", "files"), "2 files");
	}
}
