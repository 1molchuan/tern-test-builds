//! The usage card (`usage:<provider>`): everything omp says about one AI
//! provider's limits, so the widget's few numbers can stay short.
//!
//! - The head: the provider's logo and name, how many accounts it pools and how
//!   many are spent (one account: who it is and its plan), how old the report
//!   is, and the refresh button (spinning while omp answers), which replaces
//!   the widget's own.
//! - Pooled: each window (`5h`, `7d`, a meter such as `Fable`) with its time to
//!   the next reset and the share of every account's limit spent, its bar
//!   carrying one quiet mark: the share of the account that resets first, what
//!   the pool gets back next.
//! - Accounts (two or more): one row per account, its email's local part over
//!   its `@domain`, then a cell per window: label, share (tinted as it fills,
//!   red when spent), a thin meter and the time to its reset; the cell that
//!   stops the account first is set off on a soft tint.
//! - Other accounts: those without a window of the widget (extra usage only),
//!   and those omp has no usage for or signed out, one line each.
//!
//! It reads the report the widget's feed already keeps
//! (`app.widgets.feeds.usage`) and runs nothing itself; the window rows and
//! the account cells update in place, and the sections are rebuilt only when
//! the windows or accounts themselves change.

use std::fmt::Write as _;

use jiff::Timestamp;
use stencil_i18n::tr;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, NodeId, Ui, ui};

use super::{Card, Cx, Glyph, Tern, glyph_into};
use crate::{
	usage::{Account, Amount, Cell, Provider, Quiet, Window, left},
	widgets::{Placed, usage_id},
};

/// Provider `provider`'s usage widget's card.
pub fn card(provider: &str) -> Box<dyn Card> {
	Box::new(UsageCard { model: Model { id: provider.to_owned(), ..Model::default() }, parts: None })
}

/// The share past which a window warns.
const WARN: f32 = 0.75;

/// The usage card: what it last read, and the DOM it drew that into.
struct UsageCard {
	/// What it shows.
	model: Model,
	/// What it drew, once it painted.
	parts: Option<Parts>,
}

/// What the card shows, every string ready to set.
#[derive(Clone, Debug, Default, PartialEq)]
struct Model {
	/// The provider's id (`anthropic`).
	id:     String,
	/// The provider's name.
	title:  String,
	/// Under it: the accounts and how many are spent, or the one account.
	sub:    String,
	/// How old the report is (`Updated 2m ago`), or that omp is asked.
	when:   String,
	/// omp is being asked.
	busy:   bool,
	/// The body.
	body:   Body,
	/// Why the last refresh brought nothing new, while an older report
	/// shows.
	failed: Option<String>,
}

/// The card's body.
#[derive(Clone, Debug, Default, PartialEq)]
enum Body {
	/// omp has not answered yet.
	#[default]
	Loading,
	/// Nothing to show: what to say, and omp's own words if it failed.
	Empty(String, Option<String>),
	/// The provider's usage.
	Usage(Usage),
}

/// A provider's usage, ready to draw.
#[derive(Clone, Debug, Default, PartialEq)]
struct Usage {
	/// The pooled section's heading.
	heading:  String,
	/// Each window, pooled.
	windows:  Vec<Win>,
	/// The account rows' column labels (`5h`, `Fab`): one per cell of every
	/// row.
	columns:  Vec<String>,
	/// The accounts with a headline window (none for a single account).
	accounts: Vec<Row>,
	/// The other accounts.
	others:   Vec<Other>,
}

/// One pooled window.
#[derive(Clone, Debug, PartialEq)]
struct Win {
	/// `5h`, `Fable`.
	name:   String,
	/// Time to its next reset (`1h21m`), empty without one.
	reset:  String,
	/// A single account's amount (`412 of 1,500 requests`), else empty.
	amount: String,
	/// `69%`.
	pct:    String,
	/// The share spent, 0–1.
	used:   f32,
	/// `data-level`.
	level:  &'static str,
	/// The share of the account that resets first (pooled windows only),
	/// for the bar's one mark.
	mark:   Option<f32>,
	/// The tooltip.
	title:  String,
}

/// One account's row.
#[derive(Clone, Debug, PartialEq)]
struct Row {
	/// Its email's local part (or its whole name).
	local:  String,
	/// `@domain`, or empty.
	domain: String,
	/// A cell per headline window; `None` where it has no limit.
	cells:  Vec<Option<CellView>>,
	/// The tooltip.
	title:  String,
}

/// One account's cell in one window.
#[derive(Clone, Debug, PartialEq)]
struct CellView {
	/// `13%`.
	pct:   String,
	/// The share spent, 0–1.
	used:  f32,
	/// `data-level`.
	level: &'static str,
	/// Time to its reset, or `—`.
	reset: String,
	/// It is the window that stops the account first.
	bind:  bool,
}

/// One of the other accounts' lines.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Other {
	/// Its email's local part (or what it is).
	local:  String,
	/// `@domain`, or empty.
	domain: String,
	/// What it has instead (`$1,009 of $10,000 extra`, `Signed out`).
	note:   String,
	/// `data-tone` of the note: `warn` when signed out.
	tone:   Option<&'static str>,
	/// The tooltip.
	title:  String,
}

/// What decides the DOM's structure: while it holds, a paint updates in
/// place.
#[derive(Clone, Debug, PartialEq)]
enum Shape {
	/// [`Body::Loading`].
	Loading,
	/// [`Body::Empty`], whole.
	Empty(String, Option<String>),
	/// [`Body::Usage`]: its heading, each window's name and whether it has a mark,
	/// the account columns' labels, each account's name and which columns it
	/// has a cell in, the other accounts whole.
	Usage {
		heading:  String,
		windows:  Vec<(String, bool)>,
		columns:  Vec<String>,
		accounts: Vec<(String, String, Vec<bool>)>,
		others:   Vec<Other>,
	},
}

impl Body {
	/// Its [`Shape`].
	fn shape(&self) -> Shape {
		match self {
			Self::Loading => Shape::Loading,
			Self::Empty(say, why) => Shape::Empty(say.clone(), why.clone()),
			Self::Usage(u) => Shape::Usage {
				heading:  u.heading.clone(),
				windows:  u
					.windows
					.iter()
					.map(|w| (w.name.clone(), w.mark.is_some()))
					.collect(),
				columns:  u.columns.clone(),
				accounts: u
					.accounts
					.iter()
					.map(|r| {
						let has = r.cells.iter().map(Option::is_some).collect();
						(r.local.clone(), r.domain.clone(), has)
					})
					.collect(),
				others:   u.others.clone(),
			},
		}
	}
}

/// The card's DOM.
struct Parts {
	/// `.wgc-title`.
	title:   NodeId,
	/// `.wgc-sub`.
	sub:     NodeId,
	/// `.wgc-meta`: how old the report is.
	when:    NodeId,
	/// The refresh button.
	refresh: NodeId,
	/// The sections' host.
	main:    NodeId,
	/// `.wgc-foot`: why the last refresh failed.
	foot:    NodeId,
	/// What the sections were built for.
	shape:   Shape,
	/// The pooled windows' rows.
	windows: Vec<WinParts>,
	/// The account rows.
	rows:    Vec<RowParts>,
}

/// A pooled window's row.
struct WinParts {
	root:   NodeId,
	reset:  NodeId,
	amount: NodeId,
	pct:    NodeId,
	fill:   NodeId,
	mark:   Option<NodeId>,
}

/// An account's row.
struct RowParts {
	root:  NodeId,
	cells: Vec<Option<CellParts>>,
}

/// An account's cell.
struct CellParts {
	root:  NodeId,
	pct:   NodeId,
	fill:  NodeId,
	reset: NodeId,
}

impl Card for UsageCard {
	fn read(&mut self, cx: &Cx<'_>) -> bool {
		let model = read(cx, &self.model.id);
		let changed = self.parts.is_none() || model != self.model;
		self.model = model;
		changed
	}

	fn paint(&mut self, ui: &mut Ui<Tern>, body: NodeId) {
		let parts = self
			.parts
			.get_or_insert_with(|| mount(ui, body, &self.model.id));
		let m = &self.model;
		ui.set_text(parts.title, &m.title);
		ui.set_text(parts.sub, &m.sub);
		ui.toggle_class(parts.sub, "none", m.sub.is_empty());
		ui.set_text(parts.when, &m.when);
		ui.toggle_class(parts.refresh, "busy", m.busy);
		match &m.failed {
			Some(why) => {
				ui.set_text(
					parts.foot,
					&tr!(
						"widgets.cards_usage.last_refresh_failed",
						why = stencil_i18n::Arg::display(&why),
					),
				);
				ui.remove_attr(parts.foot, "hidden");
			},
			None => ui.set_attr(parts.foot, "hidden", ""),
		}
		let shape = m.body.shape();
		if shape != parts.shape {
			ui.clear_children(parts.main);
			parts.windows.clear();
			parts.rows.clear();
			build(ui, parts, &m.body);
			parts.shape = shape;
		}
		if let Body::Usage(u) = &m.body {
			fill(ui, parts, u);
		}
	}
}

/// What the card for provider `id` shows now.
fn read(cx: &Cx<'_>, id: &str) -> Model {
	let feeds = &cx.app.widgets.feeds;
	let busy = feeds.fetching();
	let report = feeds.usage.as_ref();
	let provider = report.and_then(|r| r.provider(id));
	let title = provider
		.map_or_else(|| super::super::name(cx.app, &Placed::new(usage_id(id))), |p| p.name.clone());
	let when = if busy {
		tr!("widgets.cards_usage.updating").into_owned()
	} else {
		report
			.and_then(|r| r.generated)
			.map_or_default(|at| ago(at, cx.now))
	};
	let (body, sub) = match (report, provider) {
		(None, _) => match feeds.failed.as_deref() {
			Some(why) if why.contains("isn't installed") => {
				let say = tr!("widgets.cards_usage.usage_comes_from_omp_which_isn_t_installed_here")
					.into_owned();
				(Body::Empty(say, None), String::new())
			},
			Some(why) => {
				let say =
					tr!("widgets.cards_usage.omp_didn_t_report_usage_refresh_to_ask_again").into_owned();
				(Body::Empty(say, Some(why.to_owned())), String::new())
			},
			None => (Body::Loading, String::new()),
		},
		(Some(_), None) => {
			let say = tr!(
				"widgets.cards_usage.no_account_reports_limits_to_omp",
				title = stencil_i18n::Arg::display(&title),
			);
			(Body::Empty(say, None), String::new())
		},
		(Some(_), Some(p)) => usage(p, cx.now),
	};
	let failed = feeds.failed.clone().filter(|_| report.is_some());
	Model { id: id.to_owned(), title, sub, when, busy, body, failed }
}

/// Provider `p`'s usage at `now`, and what the head says under its name.
fn usage(p: &Provider, now: Timestamp) -> (Body, String) {
	let columns = p.columns();
	let has_column = |a: &Account| {
		columns
			.iter()
			.any(|&i| a.cells.get(i).is_some_and(Option::is_some))
	};
	let counted: Vec<&Account> = p.accounts.iter().filter(|a| has_column(a)).collect();
	let many = counted.len() > 1;
	let single = (!many).then(|| counted.first().copied()).flatten();
	let mut order = columns.clone();
	order.extend((0..p.windows.len()).filter(|i| !columns.contains(i)));
	let windows = order
		.iter()
		.map(|&i| {
			let w = &p.windows[i];
			let name = window_name(p, w, false);
			let reset = w.resets.map_or_default(|at| left(at, now));
			let cells: Vec<&Cell> = p
				.accounts
				.iter()
				.filter_map(|a| a.cells.get(i)?.as_ref())
				.collect();
			let mark = many
				.then(|| {
					cells
						.iter()
						.filter(|c| c.resets.is_some())
						.min_by_key(|c| c.resets)
						.map(|c| c.used)
				})
				.flatten();
			let amount = single
				.and_then(|a| a.cells.get(i)?.as_ref()?.amount.as_ref())
				.map_or_default(amount);
			let spent = cells.iter().filter(|c| c.exhausted).count();
			let share = pct(w.used, w.used >= 1.0);
			// The window's label only where the name doesn't already say the
			// window.
			let mut title = if name == w.label || w.model.is_some() {
				tr!(
					"widgets.cards_usage.used_2",
					name = stencil_i18n::Arg::display(&name),
					value = stencil_i18n::Arg::display(&share),
				)
			} else {
				tr!(
					"widgets.cards_usage.used",
					name = stencil_i18n::Arg::display(&name),
					value1 = stencil_i18n::Arg::display(&w.label),
					value2 = stencil_i18n::Arg::display(&share),
				)
			};
			if w.accounts > 1 {
				let _ = write!(title, " across {} accounts", w.accounts);
				if spent > 0 {
					let _ = write!(title, ", {spent} spent");
				}
			}
			if let Some(at) = w.resets {
				let _ = write!(title, " · next reset in {}", left(at, now));
			}
			Win {
				name,
				reset,
				amount,
				pct: share,
				used: w.used,
				level: level(w.used, false),
				mark,
				title,
			}
		})
		.collect();
	let (labels, accounts) = if many {
		let labels: Vec<String> = columns
			.iter()
			.map(|&i| window_name(p, &p.windows[i], true))
			.collect();
		let rows = counted
			.iter()
			.enumerate()
			.map(|(n, a)| row(a, n, &columns, &labels, now))
			.collect();
		(labels, rows)
	} else {
		(Vec::new(), Vec::new())
	};
	let mut others: Vec<Other> = p
		.accounts
		.iter()
		.enumerate()
		.filter(|(_, a)| !has_column(a))
		.map(|(n, a)| other(p, a, n))
		.collect();
	others.extend(p.quiet.iter().map(quiet));
	let spent = counted.iter().filter(|a| a.exhausted(&columns)).count();
	let sub = match single {
		Some(a) => [a.who.clone(), a.plan.clone()]
			.into_iter()
			.flatten()
			.collect::<Vec<_>>()
			.join(" · "),
		None if many => {
			let mut sub = tr!(
				"widgets.cards_usage.accounts_2",
				value = stencil_i18n::Arg::display(&(counted.len())),
			);
			if spent > 0 {
				let _ = write!(sub, " · {spent} spent");
			}
			sub
		},
		None => String::new(),
	};
	let heading = if many {
		tr!(
			"widgets.cards_usage.pooled_across_accounts",
			value = stencil_i18n::Arg::display(&(counted.len())),
		)
	} else {
		String::from("Limits")
	};
	(Body::Usage(Usage { heading, windows, columns: labels, accounts, others }), sub)
}

/// Account `a` (the `n`th) as a row of cells for windows `columns`, named
/// `labels`.
fn row(a: &Account, n: usize, columns: &[usize], labels: &[String], now: Timestamp) -> Row {
	let (local, domain) = who(a.who.as_deref(), n);
	let bind = a.binding(columns);
	let mut title = a.who.clone().unwrap_or_else(|| {
		tr!("widgets.cards_usage.account", value = stencil_i18n::Arg::display(&(n + 1)),)
	});
	if let Some(plan) = &a.plan {
		let _ = write!(title, " · {plan}");
	}
	let cells = columns
		.iter()
		.zip(labels)
		.map(|(&i, label)| {
			let c = a.cells.get(i)?.as_ref()?;
			let reset = c
				.resets
				.map_or_else(|| String::from("—"), |at| left(at, now));
			let _ = write!(title, " · {label} {}", pct(c.used, c.exhausted));
			if let Some(at) = c.resets {
				let _ = write!(title, " (resets in {})", left(at, now));
			}
			Some(CellView {
				pct: pct(c.used, c.exhausted),
				used: c.used,
				level: level(c.used, c.exhausted),
				reset,
				bind: bind == Some(i),
			})
		})
		.collect();
	Row { local, domain, cells, title }
}

/// What the card calls window `w` of provider `p`: omp's untimed `extra`
/// window is `Extra usage` (`short`: `Extra`), the rest as
/// [`Provider::window_name`] says.
fn window_name(p: &Provider, w: &Window, short: bool) -> String {
	if w.duration.is_none() && w.meter.is_none() && w.label.eq_ignore_ascii_case("extra") {
		if short {
			tr!("widgets.cards_usage.extra")
		} else {
			tr!("widgets.cards_usage.extra_usage")
		}
		.into_owned()
	} else {
		p.window_name(w, short)
	}
}

/// Account `a` (the `n`th) of provider `p`, which has no headline window:
/// what it has instead.
fn other(p: &Provider, a: &Account, n: usize) -> Other {
	let (local, domain) = who(a.who.as_deref(), n);
	let have: Vec<String> = p
		.windows
		.iter()
		.zip(&a.cells)
		.filter_map(|(w, c)| {
			let c = c.as_ref()?;
			let name = window_name(p, w, false).to_lowercase();
			Some(match &c.amount {
				Some(spent) => format!("{} {name}", amount(spent)),
				None => format!("{} {name}", pct(c.used, c.exhausted)),
			})
		})
		.collect();
	let note = if have.is_empty() {
		tr!("widgets.cards_usage.no_usage").into_owned()
	} else {
		have.join(" · ")
	};
	let title = format!(
		"{}: {note}",
		a.who
			.as_deref()
			.map_or_else(|| tr!("widgets.cards_usage.this_account"), std::borrow::Cow::Borrowed)
	);
	Other { local, domain, note, tone: None, title }
}

/// A quiet account's line.
fn quiet(q: &Quiet) -> Other {
	let (local, domain) = match &q.who {
		Some(who) => who_parts(who),
		None if q.key => (tr!("widgets.cards_usage.api_key").into_owned(), String::new()),
		None => (tr!("widgets.cards_usage.an_account").into_owned(), String::new()),
	};
	let name = q.who.clone().unwrap_or_else(|| local.clone());
	match &q.disabled {
		Some(why) => Other {
			local,
			domain,
			note: tr!("widgets.cards_usage.signed_out").into_owned(),
			tone: Some("warn"),
			title: tr!(
				"widgets.cards_usage.omp_stopped_using_it_log_in_again_with_omp",
				name = stencil_i18n::Arg::display(&name),
				why = stencil_i18n::Arg::display(&why),
			),
		},
		None => Other {
			local,
			domain,
			note: tr!("widgets.cards_usage.no_usage").into_owned(),
			tone: None,
			title: tr!(
				"widgets.cards_usage.omp_has_no_usage_to_show_for_it",
				name = stencil_i18n::Arg::display(&name),
			),
		},
	}
}

/// An account's name split for its row: the local part and `@domain` of an
/// email, a login whole, else `Account n`.
fn who(who: Option<&str>, n: usize) -> (String, String) {
	who.map_or_else(
		|| {
			(
				tr!("widgets.cards_usage.account", value = stencil_i18n::Arg::display(&(n + 1)),),
				String::new(),
			)
		},
		who_parts,
	)
}

/// `who` as its local part and `@domain` (a login: whole, no domain).
fn who_parts(who: &str) -> (String, String) {
	match who.split_once('@') {
		Some((local, domain)) if !local.is_empty() => (local.to_owned(), format!("@{domain}")),
		_ => (who.to_owned(), String::new()),
	}
}

/// `data-level` for a share: `bad` when spent, `warn` from [`WARN`], else
/// `ok`.
fn level(used: f32, exhausted: bool) -> &'static str {
	if exhausted || used >= 1.0 {
		"bad"
	} else if used >= WARN {
		"warn"
	} else {
		"ok"
	}
}

/// A share as a whole percentage; one not spent never reads `100%`.
fn pct(used: f32, exhausted: bool) -> String {
	let whole = (used.clamp(0.0, 1.0) * 100.0).round();
	let whole = if exhausted {
		whole
	} else if used > 0.0 {
		whole.clamp(1.0, 99.0)
	} else {
		0.0
	};
	format!("{whole:.0}%")
}

/// An amount as people say it: `$1,009 of $10,000`, `412 of 1,500
/// requests`.
fn amount(a: &Amount) -> String {
	match a.unit.as_deref() {
		Some("usd") => tr!(
			"widgets.cards_usage.of_3",
			value1 = stencil_i18n::Arg::display(&(grouped(a.used))),
			value2 = stencil_i18n::Arg::display(&(grouped(a.limit))),
		),
		Some(unit) => tr!(
			"widgets.cards_usage.of_2",
			value1 = stencil_i18n::Arg::display(&(grouped(a.used))),
			value2 = stencil_i18n::Arg::display(&(grouped(a.limit))),
			unit = stencil_i18n::Arg::display(&unit),
		),
		None => tr!(
			"widgets.cards_usage.of",
			value1 = stencil_i18n::Arg::display(&(grouped(a.used))),
			value2 = stencil_i18n::Arg::display(&(grouped(a.limit))),
		),
	}
}

/// `n` rounded to a whole number, its thousands grouped (`10,000`).
fn grouped(n: f64) -> String {
	#[expect(clippy::cast_possible_truncation, reason = "amounts are far below i64's range")]
	let whole = n.round() as i64;
	let digits = whole.unsigned_abs().to_string();
	let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
	if whole < 0 {
		out.push('-');
	}
	for (i, d) in digits.chars().enumerate() {
		if i > 0 && (digits.len() - i) % 3 == 0 {
			out.push(',');
		}
		out.push(d);
	}
	out
}

/// How long ago `at` was from `now`: `Updated just now`, `Updated 2m ago`.
fn ago(at: Timestamp, now: Timestamp) -> String {
	let secs = now.duration_since(at).as_secs().max(0);
	match secs {
		0..60 => tr!("widgets.cards_usage.updated_just_now").into_owned(),
		60..3_600 => {
			tr!("widgets.cards_usage.updated_m_ago", value = stencil_i18n::Arg::display(&(secs / 60)),)
		},
		3_600..86_400 => tr!(
			"widgets.cards_usage.updated_h_ago",
			value = stencil_i18n::Arg::display(&(secs / 3_600)),
		),
		_ => tr!(
			"widgets.cards_usage.updated_d_ago",
			value = stencil_i18n::Arg::display(&(secs / 86_400)),
		),
	}
}

/// Mounts the card's frame into `body`: the head, the sections' host and
/// the foot.
fn mount(ui: &mut Ui<Tern>, body: NodeId, id: &str) -> Parts {
	let h = ui!(ui, body =>
		<div class="wgc-head">
			<span ref=ico class="wgc-ico" aria-hidden="true"/>
			<div class="wgc-name">
				<span ref=title class="wgc-title"/>
				<span ref=sub class="wgc-sub"/>
			</div>
			<span ref=when class="wgc-meta wgc-usage-when"/>
			<div class="wgc-tools">
				<button ref=refresh class="wgc-act wgc-usage-refresh" aria-label={tr!("widgets.cards_usage.refresh_usage")} title={tr!("widgets.cards_usage.ask_omp_for_usage_again")}><i:refresh/></button>
			</div>
		</div>
	);
	glyph_into(
		ui,
		h.ico,
		&Glyph::Named(tr!("widgets.cards_usage.provider", id = stencil_i18n::Arg::display(&id),)),
	);
	ui.on(h.refresh, EventKind::Click, |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		super::super::act(app, &super::super::draw::Act::Refresh);
	});
	let main = ui!(ui, body => <div class="wgc-usage-main"/>).root;
	let foot = ui!(ui, body => <div class="wgc-foot wgc-usage-failed" hidden/>).root;
	let mut parts = Parts {
		title: h.title,
		sub: h.sub,
		when: h.when,
		refresh: h.refresh,
		main,
		foot,
		shape: Shape::Loading,
		windows: Vec::new(),
		rows: Vec::new(),
	};
	build(ui, &mut parts, &Body::Loading);
	parts
}

/// Builds `body`'s sections into `parts.main` (empty), keeping the parts
/// that update in place.
fn build(ui: &mut Ui<Tern>, parts: &mut Parts, body: &Body) {
	let main = parts.main;
	match body {
		Body::Loading => {
			ui!(ui, main =>
				<div class="wgc-usage-loading">
					<div class="wgc-usage-skel"/>
					<div class="wgc-usage-skel short"/>
					<span class="wgc-usage-say">{tr!("widgets.cards_usage.asking_omp_for_usage")}</span>
				</div>
			);
		},
		Body::Empty(say, why) => {
			let e = ui!(ui, main => <div class="wgc-empty wgc-usage-empty"><span>{say.clone()}</span></div>).root;
			if let Some(why) = why {
				ui!(ui, e => <span class="wgc-usage-why">{why.clone()}</span>);
			}
		},
		Body::Usage(u) => {
			let sec = ui!(ui, main =>
				<div class="wgc-sec wgc-usage-pool"><div class="wgc-sh"><span>{u.heading.clone()}</span></div></div>
			)
			.root;
			for w in &u.windows {
				let r = ui!(ui, sec =>
					<div class="wgc-usage-win">
						<div class="wgc-usage-wl">
							<span class="wgc-usage-wn">{w.name.clone()}</span>
							<span ref=reset class="wgc-usage-wr"/>
							<span ref=amount class="wgc-usage-wa"/>
							<span ref=pct class="wgc-usage-wp"/>
						</div>
						<div ref=track class="wgc-usage-track">
							<div ref=fill class="wgc-usage-fill"/>
						</div>
					</div>
				);
				let mark = w
					.mark
					.map(|_| ui!(ui, r.track => <span class="wgc-usage-tick"/>).root);
				parts.windows.push(WinParts {
					root: r.root,
					reset: r.reset,
					amount: r.amount,
					pct: r.pct,
					fill: r.fill,
					mark,
				});
			}
			if !u.accounts.is_empty() {
				let sec = ui!(ui, main =>
					<div class="wgc-sec wgc-usage-accts"><div class="wgc-sh"><span>{tr!("widgets.cards_usage.accounts")}</span></div></div>
				)
				.root;
				for a in &u.accounts {
					let r = ui!(ui, sec =>
						<div class="wgc-usage-acct">
							<div class="wgc-usage-who">
								<span class="wgc-usage-local">{a.local.clone()}</span>
								<span class="wgc-usage-dom">{a.domain.clone()}</span>
							</div>
						</div>
					);
					let cells = u
						.columns
						.iter()
						.zip(&a.cells)
						.map(|(label, c)| {
							if c.is_some() {
								let k = ui!(ui, r.root =>
									<div class="wgc-usage-cell">
										<div class="wgc-usage-cl">
											<span class="wgc-usage-clab">{label.clone()}</span>
											<span ref=pct class="wgc-usage-cp"/>
										</div>
										<div class="wgc-meter"><div ref=fill class="wgc-fill"/></div>
										<span ref=reset class="wgc-usage-cr"/>
									</div>
								);
								Some(CellParts {
									root:  k.root,
									pct:   k.pct,
									fill:  k.fill,
									reset: k.reset,
								})
							} else {
								// The column's label line, unseen, sizes it as the
								// column's cells.
								ui!(ui, r.root =>
									<div class="wgc-usage-cell none" aria-hidden="true">
										<div class="wgc-usage-cl">
											<span class="wgc-usage-clab">{label.clone()}</span>
											<span class="wgc-usage-cp"/>
										</div>
										<span>"—"</span>
									</div>
								);
								None
							}
						})
						.collect();
					parts.rows.push(RowParts { root: r.root, cells });
				}
			}
			if !u.others.is_empty() {
				let sec = ui!(ui, main =>
					<div class="wgc-sec wgc-usage-others"><div class="wgc-sh"><span>{tr!("widgets.cards_usage.other_accounts")}</span></div></div>
				)
				.root;
				for o in &u.others {
					let r = ui!(ui, sec =>
						<div class="wgc-usage-other" title={o.title.clone()}>
							<span class="wgc-usage-who">
								<span class="wgc-usage-local">{o.local.clone()}</span>
								<span class="wgc-usage-dom">{o.domain.clone()}</span>
							</span>
							<span ref=note class="wgc-usage-note">{o.note.clone()}</span>
						</div>
					);
					if let Some(tone) = o.tone {
						ui.set_attr(r.note, "data-tone", tone);
					}
				}
			}
		},
	}
}

/// Updates the in-place parts of a usage body `u` (built for its shape).
fn fill(ui: &mut Ui<Tern>, parts: &Parts, u: &Usage) {
	for (w, p) in u.windows.iter().zip(&parts.windows) {
		ui.set_attr(p.root, "title", w.title.clone());
		ui.set_attr(p.root, "data-level", w.level);
		ui.set_text(p.reset, &w.reset);
		ui.toggle_class(p.reset, "none", w.reset.is_empty());
		ui.set_text(p.amount, &w.amount);
		ui.toggle_class(p.amount, "none", w.amount.is_empty());
		ui.set_text(p.pct, &w.pct);
		ui.style(p.fill).var("--v", w.used.clamp(0.0, 1.0));
		if let (Some(at), Some(tick)) = (w.mark, p.mark) {
			ui.style(tick).var("--v", at.clamp(0.0, 1.0));
		}
	}
	for (a, p) in u.accounts.iter().zip(&parts.rows) {
		ui.set_attr(p.root, "title", a.title.clone());
		for (c, k) in a.cells.iter().zip(&p.cells) {
			let (Some(c), Some(k)) = (c, k) else {
				continue;
			};
			ui.set_attr(k.root, "data-level", c.level);
			ui.toggle_class(k.root, "bind", c.bind);
			ui.set_text(k.pct, &c.pct);
			ui.set_text(k.reset, &c.reset);
			ui.style(k.fill).var("--v", c.used.clamp(0.0, 1.0));
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn shares_never_read_spent_until_they_are() {
		assert_eq!(pct(0.0, false), "0%");
		assert_eq!(pct(0.001, false), "1%");
		assert_eq!(pct(0.996, false), "99%");
		assert_eq!(pct(0.97, true), "97%");
		assert_eq!(pct(1.0, true), "100%");
	}

	#[test]
	fn amounts_group_thousands_and_name_their_unit() {
		let a =
			|used, limit, unit: Option<&str>| Amount { used, limit, unit: unit.map(str::to_owned) };
		assert_eq!(amount(&a(1009.45, 10_000.0, Some("usd"))), "$1,009 of $10,000");
		assert_eq!(amount(&a(412.0, 1500.0, Some("requests"))), "412 of 1,500 requests");
		assert_eq!(amount(&a(0.0, 2_500_000.0, None)), "0 of 2,500,000");
	}
}
