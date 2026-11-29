//! The Clock widget's card: the time to the second, the date and the time
//! zone, a month calendar with today marked, and the instant in the forms a
//! terminal asks for (ISO 8601, UTC, Unix seconds), each copied with a click.
//!
//! The bar's clock turns per minute; the card shows seconds, so while it
//! shows it asks the bar to read again at each second's turn ([`tick`]), and
//! stops when it hides. A headless run, whose clock the harness pinned,
//! tells the time in UTC and never ticks, as the bar's clock does.
//!
//! The calendar steps through months (‹ ›, the dot back to this one) and a
//! click on a day copies its date; both go through [`Shared`], the state the
//! card's handlers and the card keep together.

use std::{
	cell::{Cell, RefCell},
	rc::Rc,
};

use jiff::{Timestamp, ToSpan, Zoned, civil::Date, tz::TimeZone};
use stencil_i18n::tr;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, NodeId, Ui, ui};

use super::{Card, Glyph, glyph_into};
use crate::{
	view::{Tern, widgets::face::Cx},
	widgets::Builtin,
};

/// The calendar's rows: always six, so stepping months never changes the
/// card's height.
const WEEKS: usize = 6;
/// How long (ms) the foot says what a click copied.
const COPIED_MS: f64 = 1600.0;
/// How far (months) the calendar steps from this month either way.
const MONTHS: i32 = 1200;

/// The card's state its handlers change.
#[derive(Default)]
struct Shared {
	/// The month the calendar shows, in months from this one.
	months: Cell<i32>,
	/// The calendar's first cell's date (a click on cell `i` copies this
	/// plus `i` days).
	first:  Cell<Option<Date>>,
	/// What a click copied last, while the foot says so.
	copied: RefCell<Option<String>>,
	/// Counts copies, so only the latest one's timer clears the foot.
	copies: Cell<u64>,
}

/// The forms of the instant the card copies.
#[derive(Clone, Copy)]
enum Form {
	/// ISO 8601 in the local zone.
	Iso,
	/// ISO 8601 in UTC.
	Utc,
	/// Seconds since the Unix epoch.
	Unix,
}

/// What the card shows.
#[derive(Clone, PartialEq, Eq, Default)]
struct Model {
	/// `14:05`.
	clock:   String,
	/// `:32`.
	seconds: String,
	/// `Thursday, 12 November`.
	date:    String,
	/// `Week 46`.
	week:    String,
	/// The zone's abbreviation and offset: `CET · UTC+1`.
	offset:  String,
	/// The zone's name: `Europe/Berlin`.
	zone:    String,
	/// The time in UTC (`13:05:32`, `−1d` when its day differs), when the
	/// local zone isn't UTC.
	utc:     Option<String>,
	/// ISO 8601, local.
	iso:     String,
	/// Unix seconds.
	unix:    i64,
	/// Today.
	today:   Date,
	/// The first of the month the calendar shows.
	month:   Date,
	/// Today's day of the year, and the year's days.
	day:     (i16, i16),
	/// What a click copied, while the foot says so.
	copied:  Option<String>,
}

/// The nodes the card updates in place.
struct Nodes {
	/// The head's title (the date).
	date:    NodeId,
	/// The head's meta (the week).
	week:    NodeId,
	/// The hero's hours and minutes.
	clock:   NodeId,
	/// The hero's seconds.
	seconds: NodeId,
	/// The zone's abbreviation and offset.
	offset:  NodeId,
	/// The zone's name.
	zone:    NodeId,
	/// The calendar's month heading.
	month:   NodeId,
	/// The button back to this month.
	here:    NodeId,
	/// The week numbers, one per row.
	weeks:   Vec<NodeId>,
	/// The days, row by row.
	days:    Vec<NodeId>,
	/// The ISO row's value.
	iso:     NodeId,
	/// The UTC row, and its value.
	utc:     (NodeId, NodeId),
	/// The Unix row's value.
	unix:    NodeId,
	/// The foot's check, text and copied value.
	foot:    (NodeId, NodeId, NodeId),
}

/// The Clock widget's card.
struct Clock {
	/// The state its handlers share.
	shared:  Rc<Shared>,
	/// What it shows.
	model:   Model,
	/// What it drew, once mounted.
	nodes:   Option<Nodes>,
	/// The calendar's month and today it drew.
	drawn:   Option<(Date, Date)>,
	/// The second a timer waits to turn, so a paint asks for one tick per
	/// second.
	waiting: Option<i64>,
}

/// The Clock widget's card.
pub fn card() -> Box<dyn Card> {
	Box::new(Clock {
		shared:  Rc::default(),
		model:   Model::default(),
		nodes:   None,
		drawn:   None,
		waiting: None,
	})
}

/// The zone the clock tells: UTC in a headless run (its clock pinned, so its
/// shots match everywhere), else the system's — as the bar's clock does.
fn zone() -> TimeZone {
	if stencil_time::clock::pinned().is_some() {
		TimeZone::UTC
	} else {
		TimeZone::system()
	}
}

/// `+01:00` as `UTC+1`, `+05:30` as `UTC+5:30`, `-03:00` as `UTC−3`, and
/// zero as `UTC`.
fn offset(seconds: i32) -> String {
	if seconds == 0 {
		return String::from("UTC");
	}
	let sign = if seconds < 0 { '−' } else { '+' };
	let (h, m) = (seconds.unsigned_abs() / 3600, seconds.unsigned_abs() % 3600 / 60);
	if m == 0 {
		format!("UTC{sign}{h}")
	} else {
		format!("UTC{sign}{h}:{m:02}")
	}
}

/// `at` in ISO 8601, `Z` for UTC.
fn iso(at: &Zoned) -> String {
	if at.offset().seconds() == 0 {
		at.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
	} else {
		at.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string()
	}
}

/// `now` in `form`.
fn form(now: Timestamp, which: Form) -> String {
	match which {
		Form::Iso => iso(&now.to_zoned(zone())),
		Form::Utc => iso(&now.to_zoned(TimeZone::UTC)),
		Form::Unix => now.as_second().to_string(),
	}
}

/// The calendar's first cell for the month starting `first`: the Monday on
/// or before it.
fn grid_start(first: Date) -> Date {
	let back = i64::from(first.weekday().to_monday_zero_offset());
	first.checked_sub(back.days()).unwrap_or(first)
}

impl Model {
	/// What the card shows at `now`, its calendar `months` from this month.
	fn at(now: Timestamp, months: i32, copied: Option<String>) -> Self {
		let local = now.to_zoned(zone());
		let today = local.date();
		let seconds = local.offset().seconds();
		let abbr = local.strftime("%Z").to_string();
		let off = offset(seconds);
		let name = local
			.time_zone()
			.iana_name()
			.map_or_else(|| tr!("widgets.cards_clock.local_time").into_owned(), str::to_owned);
		let utc = (seconds != 0).then(|| {
			let utc = now.to_zoned(TimeZone::UTC);
			let time = utc.strftime("%H:%M:%S").to_string();
			match (utc.date() - today).get_days() {
				0 => time,
				d if d > 0 => tr!(
					"widgets.cards_clock.d_2",
					time = stencil_i18n::Arg::display(&time),
					d = stencil_i18n::Arg::display(&d),
				),
				d => tr!(
					"widgets.cards_clock.d",
					time = stencil_i18n::Arg::display(&time),
					value = stencil_i18n::Arg::display(&(d.unsigned_abs())),
				),
			}
		});
		let this = today.first_of_month();
		let month = this.checked_add(months.months()).unwrap_or(this);
		Self {
			clock: local.strftime("%H:%M").to_string(),
			seconds: local.strftime(":%S").to_string(),
			date: local.strftime("%A, %-d %B").to_string(),
			week: tr!(
				"widgets.cards_clock.week",
				value = stencil_i18n::Arg::display(&(today.iso_week_date().week())),
			),
			offset: if abbr.is_empty() || abbr == off || name == "UTC" {
				off
			} else {
				format!("{abbr} · {off}")
			},
			zone: if name == "UTC" {
				tr!("widgets.cards_clock.coordinated_universal_time").into_owned()
			} else {
				name
			},
			utc,
			iso: iso(&local),
			unix: now.as_second(),
			today,
			month,
			day: (today.day_of_year(), today.days_in_year()),
			copied,
		}
	}
}

impl Card for Clock {
	fn read(&mut self, cx: &Cx<'_>) -> bool {
		let copied = self.shared.copied.borrow().clone();
		let model = Model::at(cx.now, self.shared.months.get(), copied);
		let changed = self.nodes.is_none() || model != self.model;
		self.model = model;
		changed
	}

	fn paint(&mut self, ui: &mut Ui<Tern>, body: NodeId) {
		let nodes = match self.nodes.take() {
			Some(nodes) => nodes,
			None => mount(ui, body, &self.shared),
		};
		let m = &self.model;
		ui.set_text(nodes.date, &m.date);
		ui.set_text(nodes.week, &m.week);
		ui.set_text(nodes.clock, &m.clock);
		ui.set_text(nodes.seconds, &m.seconds);
		ui.set_text(nodes.offset, &m.offset);
		ui.set_text(nodes.zone, &m.zone);
		ui.set_text(nodes.iso, &m.iso);
		ui.set_attr(nodes.utc.0, "hidden", m.utc.is_none());
		ui.set_text(nodes.utc.1, m.utc.as_deref().unwrap_or_default());
		ui.set_text(nodes.unix, &m.unix.to_string());
		let (ok, text, value) = nodes.foot;
		ui.set_attr(ok, "hidden", m.copied.is_none());
		ui.set_attr(value, "hidden", m.copied.is_none());
		ui.toggle_class(text, "copied", m.copied.is_some());
		if let Some(what) = &m.copied {
			ui.set_text(text, &tr!("widgets.cards_clock.copied"));
			ui.set_text(value, what);
		} else {
			let (day, of) = m.day;
			let left = of - day;
			let note = tr!(
				"widgets.cards_clock.day_of_left_plural_one_day_other_days_left_this_year",
				day = day,
				of = of,
				left = left,
			);
			ui.set_text(text, &note);
		}
		if self.drawn != Some((m.month, m.today)) {
			self.drawn = Some((m.month, m.today));
			calendar(ui, &nodes, m.month, m.today);
			self.shared.first.set(Some(grid_start(m.month)));
		}
		ui.toggle_class(nodes.here, "away", m.month != m.today.first_of_month());
		self.nodes = Some(nodes);
		tick(ui, &mut self.waiting, m.unix);
	}
}

/// Asks the bar to read again when second `unix` turns, once per second,
/// while the clock runs on the system's; the card read then shows the next.
fn tick(ui: &mut Ui<Tern>, waiting: &mut Option<i64>, unix: i64) {
	if stencil_time::clock::pinned().is_some() || *waiting == Some(unix) {
		return;
	}
	*waiting = Some(unix);
	let into = 1000 - stencil_time::clock::now().subsec_millisecond();
	ui.after(f64::from(into) + 4.0, |app: &mut Tern| {
		if super::shown(app) == Some(Builtin::Clock.id()) {
			crate::view::widgets::sync(app);
		}
	});
}

/// Mounts the card's skeleton into `body`, wiring its handlers to `shared`.
fn mount(ui: &mut Ui<Tern>, body: NodeId, shared: &Rc<Shared>) -> Nodes {
	let head = ui!(ui, body =>
		<div class="wgc-head">
			<span ref=ico class="wgc-ico" aria-hidden="true"/>
			<span ref=date class="wgc-title"/>
			<span ref=week class="wgc-meta"/>
		</div>
	);
	glyph_into(ui, head.ico, &Glyph::Icon(Builtin::Clock.icon()));
	let hero = ui!(ui, body =>
		<div class="wgc-hero wgc-clock-hero">
			<span class="wgc-clock-time">
				<span ref=clock class="wgc-num"/>
				<span ref=seconds class="wgc-clock-sec"/>
			</span>
			<span class="wgc-clock-zone">
				<span ref=offset class="wgc-clock-off"/>
				<span ref=zone class="wgc-clock-name"/>
			</span>
		</div>
	);
	let cal = ui!(ui, body =>
		<div class="wgc-sec wgc-clock-cal">
			<div class="wgc-sh">
				<span ref=month class="wgc-clock-month"/>
				<span class="wgc-tools">
					<button ref=prev class="wgc-act" title={tr!("widgets.cards_clock.previous_month")} aria-label={tr!("widgets.cards_clock.previous_month")}><i:back/></button>
					<button ref=here class="wgc-act wgc-clock-here" title={tr!("widgets.cards_clock.this_month")} aria-label={tr!("widgets.cards_clock.this_month")}>
						<span class="wgc-clock-dot"/>
					</button>
					<button ref=next class="wgc-act wgc-clock-next" title={tr!("widgets.cards_clock.next_month")} aria-label={tr!("widgets.cards_clock.next_month")}><i:chev-r/></button>
				</span>
			</div>
			<div ref=grid class="wgc-clock-grid" role="grid"/>
		</div>
	);
	step(ui, cal.prev, shared, Some(-1));
	step(ui, cal.here, shared, None);
	step(ui, cal.next, shared, Some(1));
	ui!(ui, cal.grid => <span class="wgc-clock-wk wgc-clock-wd" aria-hidden="true"/>);
	for name in [
		tr!("widgets.cards_clock.mo"),
		tr!("widgets.cards_clock.tu"),
		tr!("widgets.cards_clock.we"),
		tr!("widgets.cards_clock.th"),
		tr!("widgets.cards_clock.fr"),
		tr!("widgets.cards_clock.sa"),
		tr!("widgets.cards_clock.su"),
	] {
		ui!(ui, cal.grid => <span class="wgc-clock-wd" role="columnheader">{name}</span>);
	}
	let mut weeks = Vec::with_capacity(WEEKS);
	let mut days = Vec::with_capacity(WEEKS * 7);
	for _ in 0..WEEKS {
		weeks.push(ui!(ui, cal.grid => <span class="wgc-clock-wk" aria-hidden="true"/>).root);
		for weekday in 0..7 {
			let cell = ui!(ui, cal.grid => <button class="wgc-clock-day" role="gridcell"/>).root;
			ui.toggle_class(cell, "weekend", weekday >= 5);
			let index = days.len();
			let shared = Rc::clone(shared);
			ui.on(cell, EventKind::Click, move |app: &mut Tern, _: &mut Event| {
				let Some(first) = shared.first.get() else {
					return;
				};
				let ahead = i64::try_from(index).unwrap_or_default();
				if let Ok(date) = first.checked_add(ahead.days()) {
					copy(app, &shared, date.to_string());
				}
			});
			days.push(cell);
		}
	}
	let rows = ui!(ui, body =>
		<div class="wgc-sec wgc-clock-forms">
			<div ref=iso_row class="wgc-row wgc-clock-row" role="button" title={tr!("widgets.cards_clock.copy_iso_8601")}>
				<span class="wgc-k">{tr!("widgets.cards_clock.iso_8601")}</span>
				<span ref=iso class="wgc-v"/>
				<span class="wgc-clock-cp" aria-hidden="true"><i:copy/></span>
			</div>
			<div ref=utc_row class="wgc-row wgc-clock-row" role="button" title={tr!("widgets.cards_clock.copy_utc_as_iso_8601")}>
				<span class="wgc-k">{tr!("widgets.cards_clock.utc")}</span>
				<span ref=utc class="wgc-v"/>
				<span class="wgc-clock-cp" aria-hidden="true"><i:copy/></span>
			</div>
			<div ref=unix_row class="wgc-row wgc-clock-row" role="button" title={tr!("widgets.cards_clock.copy_unix_seconds")}>
				<span class="wgc-k">{tr!("widgets.cards_clock.unix")}</span>
				<span ref=unix class="wgc-v"/>
				<span class="wgc-clock-cp" aria-hidden="true"><i:copy/></span>
			</div>
		</div>
	);
	let forms = [(rows.iso_row, Form::Iso), (rows.utc_row, Form::Utc), (rows.unix_row, Form::Unix)];
	for (row, which) in forms {
		let shared = Rc::clone(shared);
		ui.on(row, EventKind::Click, move |app: &mut Tern, _: &mut Event| {
			copy(app, &shared, form(stencil_time::clock::now(), which));
		});
	}
	let foot = ui!(ui, body =>
		<div class="wgc-foot wgc-clock-foot">
			<span ref=ok class="wgc-clock-ok" aria-hidden="true"><i:check/></span>
			<span ref=text class="wgc-clock-note"/>
			<span ref=value class="wgc-clock-copied"/>
		</div>
	);
	Nodes {
		date: head.date,
		week: head.week,
		clock: hero.clock,
		seconds: hero.seconds,
		offset: hero.offset,
		zone: hero.zone,
		month: cal.month,
		here: cal.here,
		weeks,
		days,
		iso: rows.iso,
		utc: (rows.utc_row, rows.utc),
		unix: rows.unix,
		foot: (foot.ok, foot.text, foot.value),
	}
}

/// Steps the calendar by `by` months on a click of `button`, or back to this
/// month (`None`).
fn step(ui: &mut Ui<Tern>, button: NodeId, shared: &Rc<Shared>, by: Option<i32>) {
	let shared = Rc::clone(shared);
	ui.on(button, EventKind::Click, move |app: &mut Tern, _: &mut Event| {
		let months = by.map_or(0, |by| (shared.months.get() + by).clamp(-MONTHS, MONTHS));
		if months != shared.months.get() {
			shared.months.set(months);
			crate::view::widgets::sync(app);
		}
	});
}

/// Puts `text` on the clipboard, the foot saying so for [`COPIED_MS`].
fn copy(app: &mut Tern, shared: &Rc<Shared>, text: String) {
	app.ui.copy(text.clone());
	crate::view::touch::haptic(app, crate::view::touch::Haptic::Selection);
	*shared.copied.borrow_mut() = Some(text);
	let copies = shared.copies.get() + 1;
	shared.copies.set(copies);
	let shared = Rc::clone(shared);
	app.ui.after(COPIED_MS, move |app: &mut Tern| {
		if shared.copies.get() == copies {
			shared.copied.borrow_mut().take();
			crate::view::widgets::sync(app);
		}
	});
	crate::view::widgets::sync(app);
}

/// Fills the calendar with the month starting `month`, `today` marked.
fn calendar(ui: &mut Ui<Tern>, nodes: &Nodes, month: Date, today: Date) {
	ui.set_text(nodes.month, &month.strftime("%B %Y").to_string());
	let start = grid_start(month);
	let mut date = start;
	for (row, &week) in nodes.weeks.iter().enumerate() {
		ui.set_text(week, &date.iso_week_date().week().to_string());
		for &cell in &nodes.days[row * 7..row * 7 + 7] {
			ui.set_text(cell, &date.day().to_string());
			ui.toggle_class(cell, "out", date.first_of_month() != month);
			ui.toggle_class(cell, "today", date == today);
			ui.set_attr(cell, "aria-label", date.strftime("%A %-d %B %Y").to_string());
			ui.set_attr(cell, "aria-current", if date == today { "date" } else { "false" });
			date = date.tomorrow().unwrap_or(date);
		}
	}
}
