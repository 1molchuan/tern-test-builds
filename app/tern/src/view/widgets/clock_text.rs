//! Localized dates shared by the Clock widget face and card.

use std::borrow::Cow;

use jiff::civil::{Date, Weekday};
use stencil_i18n::tr;

fn month(date: Date) -> Cow<'static, str> {
	let key = match date.month() {
		1 => "widgets.clock_text.january",
		2 => "widgets.clock_text.february",
		3 => "widgets.clock_text.march",
		4 => "widgets.clock_text.april",
		5 => "widgets.clock_text.may",
		6 => "widgets.clock_text.june",
		7 => "widgets.clock_text.july",
		8 => "widgets.clock_text.august",
		9 => "widgets.clock_text.september",
		10 => "widgets.clock_text.october",
		11 => "widgets.clock_text.november",
		12 => "widgets.clock_text.december",
		_ => unreachable!("a civil date always has a valid month"),
	};
	tr!(key)
}

fn weekday(date: Date, short: bool) -> Cow<'static, str> {
	let (full_key, short_key) = match date.weekday() {
		Weekday::Monday => ("widgets.clock_text.monday", "widgets.clock_text.mon"),
		Weekday::Tuesday => ("widgets.clock_text.tuesday", "widgets.clock_text.tue"),
		Weekday::Wednesday => ("widgets.clock_text.wednesday", "widgets.clock_text.wed"),
		Weekday::Thursday => ("widgets.clock_text.thursday", "widgets.clock_text.thu"),
		Weekday::Friday => ("widgets.clock_text.friday", "widgets.clock_text.fri"),
		Weekday::Saturday => ("widgets.clock_text.saturday", "widgets.clock_text.sat"),
		Weekday::Sunday => ("widgets.clock_text.sunday", "widgets.clock_text.sun"),
	};
	tr!(if short { short_key } else { full_key })
}

pub(super) fn month_and_year(date: Date) -> String {
	tr!("widgets.clock_text.month_and_year", month = month(date), year = date.year())
}

pub(super) fn full_date(date: Date, year: bool) -> String {
	let month = month(date);
	let weekday = weekday(date, false);
	let day = date.day();
	if year {
		tr!(
			"widgets.clock_text.date_with_year",
			weekday = weekday,
			day = day,
			month = month,
			year = date.year()
		)
	} else {
		tr!("widgets.clock_text.date_without_year", weekday = weekday, day = day, month = month)
	}
}

pub(super) fn short_date(date: Date) -> String {
	tr!("widgets.clock_text.short_date", weekday = weekday(date, true), day = date.day())
}
