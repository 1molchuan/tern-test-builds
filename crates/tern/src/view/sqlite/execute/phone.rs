//! The SQL page on the phone (`styles/sqlite-phone-query.css`): the Execute
//! area as a pushed page.
//!
//! ```text
//! .sq-area.sq-execute
//!   .sqq-head     SQL · main                       (log) (⋯)
//!   .sq-x-bar     the query tabs as chips, + (long-press: rename, close)
//!   .sq-x-frame   the editor; .sqq-err: SQLite's message after a failure
//!   .sqq-res      the results sheet: grabber, rows · tab, Export, Close
//!   .sqq-keys     completion chips and the SQL key row with Run (typing)
//!   .bp           the action pill: Run SQL, Stop while it runs
//! ```
//!
//! While the editor has the keyboard, completions sit as chips over the
//! SQL key row (`* , ( ) ' ; = .`), Run at its end (a long press runs the
//! current statement); otherwise the pill offers Run SQL (the same long
//! press). Stop takes Run's slot while statements run, the time they have
//! run so far ticking beside it (`0:07`). Run drops the
//! keyboard; the rows rise in the results sheet at its Medium detent, a drag
//! on its head moves it 1:1 and lands it on Medium or the peek bar (or
//! closes it) by where it went and how fast; a tap on the peek bar raises
//! it. A failed run keeps the sheet down and shows SQLite's message under
//! the editor. Haptics: light as a run starts, the error notification when
//! it fails, light at each detent the sheet reaches.

use stencil_db::sqlite::run::Scope;
use stencil_i18n::tr;
use stencil_kit::motion::fling::{VelocityTracker, project};
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, NodeId, PointerButton, Ui, ui};

use super::{complete, results::Results, run, tabs};
use crate::view::{
	Tern,
	block_pill::{self, Act, Pill},
	sqlite::{SqliteView, phone_query},
	touch::{self, Haptic},
};

/// The SQL key row's keys.
const KEYS: [&str; 8] = ["*", ",", "(", ")", "'", ";", "=", "."];
/// The most completion chips shown.
const CHIPS: usize = 12;
/// The results sheet's peek bar (px).
const PEEK: f32 = 56.0;
/// Room under the peek bar for the action pill (px; `--bp-clear` in
/// `block-pill.css`).
const CLEAR: f32 = 84.0;
/// How far below the peek bar a released sheet closes (px).
const CLOSE: f32 = 48.0;
/// How far a press on the sheet's head travels before it drags (px).
const SLOP: f32 = 6.0;

/// Where the results sheet rests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Detent {
	/// Out of sight.
	#[default]
	Down,
	/// A bar over the action pill: the rows' count.
	Peek,
	/// Over the lower half of the page, the statement in sight above it.
	Medium,
}

impl Detent {
	/// Its class on `.sqq-res`.
	const fn class(self) -> &'static str {
		match self {
			Self::Down => "down",
			Self::Peek => "peek",
			Self::Medium => "medium",
		}
	}
}

/// A drag of the results sheet under way.
struct Drag {
	/// The press's y.
	y0:      f32,
	/// The sheet's offset under Medium when it started (px).
	at:      f32,
	/// The sheet's height.
	h:       f32,
	/// Its offset now.
	now:     f32,
	/// It moved past a tap.
	moved:   bool,
	/// The finger's speed.
	tracker: VelocityTracker,
}

/// What the page last showed.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Shown {
	/// The editor has the keyboard.
	typing:  bool,
	/// Statements run.
	running: bool,
	/// The sheet's detent.
	detent:  Detent,
	/// The rows' count.
	rows:    String,
	/// The tab.
	tab:     String,
	/// SQLite's message after a failed run.
	error:   Option<String>,
}

/// The SQL page's phone parts.
pub struct Phone {
	/// The page header.
	head:       phone_query::Head,
	/// `.sqq-err`.
	err:        NodeId,
	/// Its text.
	err_t:      NodeId,
	/// `.sqq-keys`.
	keys:       NodeId,
	/// The completion chips.
	chips:      NodeId,
	/// Run on the key row.
	run_key:    NodeId,
	/// `.sqq-res`.
	sheet:      NodeId,
	/// Its title: the rows' count.
	res_t:      NodeId,
	/// The line under it: the tab.
	res_s:      NodeId,
	/// Where the results pane rides.
	body:       NodeId,
	/// The action pill.
	pill:       Pill,
	/// Where the sheet rests.
	pub detent: Detent,
	/// A drag of the sheet.
	drag:       Option<Drag>,
	/// What the page last showed.
	shown:      Option<Shown>,
	/// What the chips last showed: the tab, the word's start and the labels.
	chipped:    Option<(u32, usize, Vec<String>)>,
	/// When the statements running started (`Ui::now`, ms).
	started:    Option<f64>,
	/// The whole seconds the elapsed time beside Stop last showed.
	clock:      Option<u64>,
	/// A timer is due to tick the elapsed time.
	ticking:    bool,
}

/// The time statements have run, as the pill shows it: `0:07`, `12:30`.
fn elapsed_text(secs: u64) -> String {
	format!("{}:{:02}", secs / 60, secs % 60)
}

/// Mounts block `id`'s SQL page parts into the area's `root` (the editor's
/// frame `frame`).
pub fn mount(ui: &mut Ui<Tern>, root: NodeId, frame: NodeId, id: u64) -> Phone {
	let head = phone_query::head(ui, root, "SQL", "main");
	let first = ui.children(root).first().copied();
	ui.insert_before(root, head.root, first);
	phone_query::head_button(ui, head, Icon::History, "SQL log", move |app, _| {
		phone_query::open_log(app, id);
	});
	phone_query::head_button(ui, head, Icon::More, "SQL menu", move |app, ev| {
		super::more_menu(app, id, ev);
	});
	phone_query::pushable(ui, root);
	let e = ui!(ui, frame =>
		<div class="sqq-err" role="alert" hidden="">
			<span class="sqq-err-ic" aria-hidden="true"><i:warn/></span>
			<pre ref=text class="sqq-err-t"/>
		</div>
	);
	let s = ui!(ui, root =>
		<section class="sqq-res down" aria-label={tr!("sqlite.execute_phone.results")}>
			<div ref=grab class="sqq-res-head"
				on:pointerdown={move |app: &mut Tern, ev| grab_down(app, id, ev)}
				on:pointermove={move |app: &mut Tern, ev| grab_move(app, id, ev)}
				on:pointerup={move |app: &mut Tern, ev| grab_up(app, id, ev)}
				on:pointercancel={move |app: &mut Tern, _| grab_cancel(app, id)}>
				<span class="sqq-grab" aria-hidden="true"/>
				<div class="sqq-res-tw">
					<div ref=title class="sqq-res-t"/>
					<div ref=sub class="sqq-res-s"/>
				</div>
				<button ref=export class="sqq-hb tp-press tp-btn" type="button" aria-label={tr!("sqlite.execute_phone.export_results")}
					on:click={move |app: &mut Tern, ev| super::results::save_menu(app, id, ev)}><i:share/></button>
				<button ref=close class="sqq-res-x tp-press tp-btn" type="button"
					on:click={move |app: &mut Tern, _| set_detent(app, id, Detent::Down)}>{tr!("sqlite.execute_phone.close")}</button>
			</div>
			<div ref=body class="sqq-res-body"/>
		</section>
	);
	ui.style(s.root).var("--sqq-peek", &format!("{PEEK}px"));
	for b in [s.export, s.close] {
		ui.on(b, EventKind::PointerDown, |_app: &mut Tern, ev| ev.stop());
	}
	let k = ui!(ui, root =>
		<div class="sqq-keys" data-keyrow="" role="toolbar" aria-label={tr!("sqlite.execute_phone.sql_keys")}>
			<div ref=chips class="sqq-cmp" role="listbox" aria-label={tr!("sqlite.execute_phone.completions")}/>
			<div ref=row class="sqq-krow"/>
		</div>
	);
	for key in KEYS {
		let b = ui!(ui, k.row =>
			<button class="sqq-k tp-press tp-btn" type="button" aria-label={tr!("sqlite.execute_phone.type_key", key = stencil_i18n::Arg::display(&(key)))}>{key}</button>
		)
		.root;
		keep_focus(ui, b);
		ui.on(b, EventKind::Click, move |app: &mut Tern, _| tabs::insert_text(app, id, key));
	}
	let run_key = ui!(ui, k.row =>
		<button class="sqq-krun tp-press tp-btn" type="button" data-key="run-key">
			<i:play/><span class="sqq-krun-l">{tr!("sqlite.execute_phone.run")}</span>
		</button>
	)
	.root;
	ui.on(run_key, EventKind::PointerDown, move |app: &mut Tern, ev| {
		ev.keep_focus();
		if ev.button == PointerButton::Secondary {
			ev.prevent();
			ev.stop();
			run_sql(app, id, Scope::Line);
		}
	});
	ui.on(run_key, EventKind::Click, move |app: &mut Tern, _| run_sql(app, id, Scope::All));
	let pill = block_pill::mount(ui, root);
	Phone {
		head,
		err: e.root,
		err_t: e.text,
		keys: k.root,
		chips: k.chips,
		run_key,
		sheet: s.root,
		res_t: s.title,
		res_s: s.sub,
		body: s.body,
		pill,
		detent: Detent::Down,
		drag: None,
		shown: None,
		chipped: None,
		started: None,
		clock: None,
		ticking: false,
	}
}

/// A press on `node` leaves keyboard focus where it is (the editor keeps
/// the keyboard while a key row or chip types into it).
fn keep_focus(ui: &mut Ui<Tern>, node: NodeId) {
	ui.on(node, EventKind::PointerDown, |_app: &mut Tern, ev| ev.keep_focus());
}

/// Brings the page's phone parts up to date (`in_editor`: the editor has
/// the keyboard).
pub fn sync(ui: &mut Ui<Tern>, view: &mut SqliteView, in_editor: bool) {
	let id = view.id;
	let x = &mut view.execute;
	if ui.parent(x.res.root) != Some(x.phone.body) {
		ui.append(x.phone.body, x.res.root);
	}
	let Some(tab) = x.tabs.get(x.current) else {
		return;
	};
	let running = x.running.is_some();
	let shown = Shown {
		typing: in_editor,
		running,
		detent: x.phone.detent,
		rows: super::results::count_text(&tab.results),
		tab: tab.title.clone(),
		error: tab.message.error.then(|| tab.message.text.clone()),
	};
	sync_chips(ui, id, x);
	let p = &mut x.phone;
	let now = ui.now;
	p.started = if running {
		Some(p.started.unwrap_or(now))
	} else {
		None
	};
	if p.shown.as_ref() == Some(&shown) {
		tick(ui, id, p);
		return;
	}
	let was = p.shown.replace(shown.clone());
	ui.toggle_class(x.root, "typing", shown.typing);
	for d in [Detent::Down, Detent::Peek, Detent::Medium] {
		ui.toggle_class(p.sheet, d.class(), d == shown.detent);
	}
	ui.toggle_class(x.root, "res-medium", shown.detent == Detent::Medium);
	ui.set_text(
		p.res_t,
		&if shown.rows.is_empty() {
			tr!("sqlite.execute_phone.no_rows")
		} else {
			std::borrow::Cow::Borrowed(shown.rows.as_str())
		},
	);
	ui.set_text(p.res_s, &shown.tab);
	match &shown.error {
		Some(text) => {
			ui.remove_attr(p.err, "hidden");
			ui.set_text(p.err_t, text.trim_end());
		},
		None => ui.set_attr(p.err, "hidden", ""),
	}
	ui.set_text(
		p.head.sub,
		&tr!("sqlite.execute_phone.main_value", value = stencil_i18n::Arg::display(&(shown.tab))),
	);
	if was.as_ref().is_none_or(|w| w.running != running) {
		let acts = if running {
			vec![
				Act::note(elapsed_text(0)),
				Act::new(tr!("sqlite.execute_phone.stop"))
					.icon(Icon::Stop)
					.primary()
					.key("stop")
					.on_click(move |app| run::stop(app, id)),
			]
		} else {
			vec![
				Act::new(tr!("sqlite.execute_phone.run_sql"))
					.icon(Icon::Play)
					.primary()
					.key("run")
					.on_click(move |app| run_sql(app, id, Scope::All))
					.on_hold(move |app| run_sql(app, id, Scope::Line)),
			]
		};
		block_pill::set(ui, p.pill, acts);
		p.clock = None;
		let label = ui
			.children(p.run_key)
			.iter()
			.copied()
			.find(|&n| ui.has_class(n, "sqq-krun-l"));
		if let Some(label) = label {
			ui.set_text(
				label,
				&if running {
					tr!("sqlite.execute_phone.stop")
				} else {
					tr!("sqlite.execute_phone.run")
				},
			);
		}
		ui.set_attr(
			p.run_key,
			"aria-label",
			if running {
				tr!("sqlite.execute_phone.stop")
			} else {
				tr!("sqlite.execute_phone.run_all")
			},
		);
		ui.toggle_class(p.run_key, "stop", running);
	}
	tick(ui, id, p);
}

/// While statements run, the elapsed time beside Stop shows the whole
/// seconds so far; a timer wakes the page as the next second comes.
fn tick(ui: &mut Ui<Tern>, id: u64, p: &mut Phone) {
	let Some(started) = p.started else {
		return;
	};
	let ms = (ui.now - started).max(0.0);
	let secs = (ms / 1000.0) as u64;
	if p.clock != Some(secs) {
		p.clock = Some(secs);
		let note = ui
			.children(p.pill.pill)
			.iter()
			.copied()
			.find(|&n| ui.has_class(n, "bp-note"));
		if let Some(note) = note {
			ui.add_class(note, "sqq-elapsed");
			// Spoken once as the run starts, not every second.
			ui.set_attr(note, "aria-live", "off");
			ui.set_attr(
				note,
				"aria-label",
				tr!(
					"sqlite.execute_phone.running_for_secs_seconds",
					secs = stencil_i18n::Arg::display(&secs)
				),
			);
			ui.set_text(note, &elapsed_text(secs));
		}
	}
	if !p.ticking {
		p.ticking = true;
		let next = 1000.0 - ms % 1000.0;
		ui.after(next, move |app: &mut Tern| {
			if let Some(v) = app.stage.sqlite_mut(id) {
				v.execute.phone.ticking = false;
			}
			app.render();
		});
	}
}

/// The completion chips for the open completion list, the best match
/// first and tinted.
fn sync_chips(ui: &mut Ui<Tern>, id: u64, x: &mut super::ExecuteView) {
	let want = x
		.completion
		.as_ref()
		.map(|c| (c.tab, c.word.start, c.hits.iter().take(CHIPS).map(|h| h.label.clone()).collect()));
	if x.phone.chipped == want {
		return;
	}
	ui.clear_children(x.phone.chips);
	ui.toggle_class(x.phone.keys, "cmp", want.is_some());
	if let Some((_, _, labels)) = &want {
		for (i, label) in labels.iter().enumerate() {
			let b = ui!(ui, x.phone.chips =>
				<button class="sqq-chip tp-press tp-btn" type="button" role="option"
					aria-selected={if i == 0 { "true" } else { "false" }}>{label.clone()}</button>
			)
			.root;
			ui.toggle_class(b, "best", i == 0);
			keep_focus(ui, b);
			ui.on(b, EventKind::Click, move |app: &mut Tern, _| complete::accept(app, id, Some(i)));
		}
	}
	x.phone.chipped = want;
}

/// Off the phone: the results pane goes back under the editor.
pub fn unsync(ui: &mut Ui<Tern>, x: &mut super::ExecuteView) {
	if ui.parent(x.res.root) == Some(x.phone.body) {
		ui.append(x.lower.first, x.res.root);
		x.phone.shown = None;
	}
}

/// Run on the key row or in the pill: Stop while statements run, else runs
/// `scope` (the keyboard goes down; the rows rise in the sheet).
fn run_sql(app: &mut Tern, id: u64, scope: Scope) {
	if app
		.stage
		.sqlite(id)
		.is_some_and(|v| v.execute.running.is_some())
	{
		run::stop(app, id);
		return;
	}
	let typing = app
		.stage
		.sqlite(id)
		.is_some_and(|v| super::editor_focused(app, v));
	if typing {
		app.ui.blur();
	}
	run::execute(app, id, scope);
}

/// A run started (phone only): the light tap of its start.
pub fn started(app: &mut Tern) {
	touch::haptic(app, Haptic::Light);
}

/// Block `id`'s run ended (phone only): rows rise in the sheet at Medium; a
/// failure keeps it down, plays the error notification and leaves SQLite's
/// message under the editor.
pub fn ended(app: &mut Tern, id: u64, failed: bool) {
	let Some(x) = app.stage.sqlite_mut(id).map(|v| &mut v.execute) else {
		return;
	};
	x.phone.started = None;
	let rows = x
		.tabs
		.get(x.current)
		.is_some_and(|t| !matches!(t.results, Results::None));
	if failed {
		x.phone.detent = Detent::Down;
		touch::haptic(app, Haptic::Error);
	} else if rows {
		x.phone.detent = Detent::Medium;
	}
}

/// Moves block `id`'s results sheet to `detent` on a smooth spring.
pub fn set_detent(app: &mut Tern, id: u64, detent: Detent) {
	let Some(x) = app.stage.sqlite_mut(id).map(|v| &mut v.execute) else {
		return;
	};
	if x.phone.detent == detent {
		return;
	}
	x.phone.detent = detent;
	if detent != Detent::Down {
		touch::haptic(app, Haptic::Light);
	}
	app.render();
}

/// The sheet's offsets under Medium for height `h`: the peek bar's and
/// where it is out of sight.
fn offsets(h: f32) -> (f32, f32) {
	let peek = (h - PEEK - CLEAR).max(0.0);
	(peek, h + 24.0)
}

/// A press on the sheet's head: it may drag the sheet.
fn grab_down(app: &mut Tern, id: u64, ev: &Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	let Some(p) = app.stage.sqlite(id).map(|v| &v.execute.phone) else {
		return;
	};
	let (sheet, detent) = (p.sheet, p.detent);
	let h = app.ui.rect(sheet).h;
	let (peek, down) = offsets(h);
	let at = match detent {
		Detent::Medium => 0.0,
		Detent::Peek => peek,
		Detent::Down => down,
	};
	let mut tracker = VelocityTracker::default();
	tracker.add(ev.time, f64::from(ev.x), f64::from(ev.y));
	app.ui.set_pointer_capture(ev.current);
	if let Some(p) = app.stage.sqlite_mut(id).map(|v| &mut v.execute.phone) {
		p.drag = Some(Drag { y0: ev.y, at, h, now: at, moved: false, tracker });
	}
}

/// The finger moves: past the slop the sheet follows it 1:1, rubber-banding
/// above Medium.
fn grab_move(app: &mut Tern, id: u64, ev: &mut Event) {
	let Some(p) = app.stage.sqlite_mut(id).map(|v| &mut v.execute.phone) else {
		return;
	};
	let Some(d) = p.drag.as_mut() else {
		return;
	};
	d.tracker.add(ev.time, f64::from(ev.x), f64::from(ev.y));
	let dy = ev.y - d.y0;
	if !d.moved && dy.abs() < SLOP {
		return;
	}
	d.moved = true;
	let raw = d.at + dy;
	d.now = if raw < 0.0 { -(-raw).sqrt() * 4.0 } else { raw };
	let (sheet, now) = (p.sheet, d.now);
	app.ui.add_class(sheet, "drag");
	app.ui.style(sheet).var("--sqq-y", &format!("{now:.1}px"));
	ev.prevent();
}

/// The finger lifts: a tap on the peek bar raises the sheet; a drag lands
/// on the detent its throw reaches, or closes the sheet below the peek bar.
fn grab_up(app: &mut Tern, id: u64, ev: &Event) {
	app.ui.release_pointer_capture();
	let Some(p) = app.stage.sqlite_mut(id).map(|v| &mut v.execute.phone) else {
		return;
	};
	let Some(d) = p.drag.take() else {
		return;
	};
	let sheet = p.sheet;
	app.ui.remove_class(sheet, "drag");
	if !d.moved {
		if p.detent == Detent::Peek {
			set_detent(app, id, Detent::Medium);
		}
		return;
	}
	let v = d.tracker.velocity(ev.time).y;
	let to = project(f64::from(d.now), v) as f32;
	let (peek, _) = offsets(d.h);
	let detent = if to > peek + CLOSE {
		Detent::Down
	} else if to > peek / 2.0 {
		Detent::Peek
	} else {
		Detent::Medium
	};
	if p.detent == detent {
		app.render();
	}
	set_detent(app, id, detent);
}

/// The system took the pointer: the sheet goes back to its detent.
fn grab_cancel(app: &mut Tern, id: u64) {
	if let Some(p) = app.stage.sqlite_mut(id).map(|v| &mut v.execute.phone)
		&& p.drag.take().is_some()
	{
		let sheet = p.sheet;
		app.ui.remove_class(sheet, "drag");
	}
}
