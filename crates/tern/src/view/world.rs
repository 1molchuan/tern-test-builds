//! Tern on the generic runtime ([`stencil_window::App`]): the window, the
//! headless boot, the world commands scenario scripts (and `tern shot`)
//! drive, and the `state` JSON.
//!
//! World commands:
//! - `ready`: wait until every visible pane shows its shell prompt.
//! - `run "<command>"`: type a command line and Enter into the focused
//!   pane, then let it print for a moment (real time).
//! - `split right|down`, `close`, `zoom`, `equalize`,
//!   `focus left|right|up|down|next|prev`, `resize left|right|up|down`.
//! - `tab new|next|prev|close|<n>`, `rename "<name>"`.
//! - `palette ["<query>"]`, `find "<query>"`, `context pane|tab` (the pane
//!   or tab popover menu), `sidebar`, `font <px>`.
//! - `layout classic|edge|strip|rail|float|tiles`.

use std::{
	fmt,
	path::PathBuf,
	time::{Duration, Instant},
};

use serde_json::{Value, json};
use stencil_window::{
	CommandError, Mode, Settle,
	scenario::{self, Args},
};

use super::{Tern, find, menus, palette, stage};
use crate::{
	layout::{Axis, Dir},
	session::{Alert, Session, display_path},
	settings::{Layout, Settings, ThemePref},
};

/// Settle time after a command (ms): animations, then the theme.
const SETTLED_MS: f64 = 450.0;
/// How long `run` lets a command print (real time).
const RUN_OUTPUT: Duration = Duration::from_millis(1200);

/// A world command (see the module docs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum World {
	/// `ready`.
	Ready,
	/// `run "<command>"`.
	Run(String),
	/// `split right|down`.
	Split(Axis),
	/// `close`.
	Close,
	/// `zoom`.
	Zoom,
	/// `equalize`.
	Equalize,
	/// `focus <dir>` (`next`/`prev`: reading order).
	Focus(Step),
	/// `resize <dir>`.
	Resize(Dir),
	/// `tab new|next|prev|close|<n>`.
	Tab(TabOp),
	/// `rename "<name>"`.
	Rename(String),
	/// `palette ["<query>"]`.
	Palette(String),
	/// `find "<query>"`.
	Find(String),
	/// `context pane|tab`.
	Context(bool),
	/// `sidebar`.
	Sidebar,
	/// `font <px>`.
	Font(u16),
	/// `layout <name>`.
	Layout(Layout),
}

/// Where `focus` moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
	/// Towards a side.
	Dir(Dir),
	/// Along reading order.
	Cycle(isize),
}

/// What `tab` does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabOp {
	/// Open one.
	New,
	/// Move along.
	Cycle(isize),
	/// Close the active one.
	Close,
	/// Activate this one (1-based).
	Select(usize),
}

/// Real-time state of a running world command.
#[derive(Debug, Default)]
pub struct Script {
	/// A deadline the current wait runs to.
	until: Option<Instant>,
}

/// `left|right|up|down`.
fn dir(word: &str) -> Option<Dir> {
	match word {
		"left" => Some(Dir::Left),
		"right" => Some(Dir::Right),
		"up" => Some(Dir::Up),
		"down" => Some(Dir::Down),
		_ => None,
	}
}

/// `left|right|up|down`, as a direction word.
const fn dir_name(d: Dir) -> &'static str {
	match d {
		Dir::Left => "left",
		Dir::Right => "right",
		Dir::Up => "up",
		Dir::Down => "down",
	}
}

impl scenario::World for World {
	type App = Tern;

	fn parse(a: &Args<'_>) -> Option<Result<Self, String>> {
		let text = || a.text();
		let word = || a.text().map(|t| t.trim().to_owned());
		let parsed = match a.head {
			"ready" => Ok(Self::Ready),
			"run" => text().map(Self::Run),
			"split" => word().and_then(|w| match w.as_str() {
				"right" => Ok(Self::Split(Axis::Row)),
				"down" => Ok(Self::Split(Axis::Column)),
				_ => Err(String::from("split takes right or down")),
			}),
			"close" => Ok(Self::Close),
			"zoom" => Ok(Self::Zoom),
			"equalize" => Ok(Self::Equalize),
			"focus" => word().and_then(|w| match w.as_str() {
				"next" => Ok(Self::Focus(Step::Cycle(1))),
				"prev" => Ok(Self::Focus(Step::Cycle(-1))),
				w => dir(w)
					.map(|d| Self::Focus(Step::Dir(d)))
					.ok_or_else(|| String::from("focus takes left, right, up, down, next or prev")),
			}),
			"resize" => word().and_then(|w| {
				dir(&w).map(Self::Resize).ok_or_else(|| String::from("resize takes left, right, up or down"))
			}),
			"tab" => word().and_then(|w| match w.as_str() {
				"new" => Ok(Self::Tab(TabOp::New)),
				"next" => Ok(Self::Tab(TabOp::Cycle(1))),
				"prev" => Ok(Self::Tab(TabOp::Cycle(-1))),
				"close" => Ok(Self::Tab(TabOp::Close)),
				n => n
					.parse::<usize>()
					.ok()
					.filter(|&n| n > 0)
					.map(|n| Self::Tab(TabOp::Select(n)))
					.ok_or_else(|| String::from("tab takes new, next, prev, close or a number")),
			}),
			"rename" => text().map(Self::Rename),
			"palette" => Ok(Self::Palette(a.text().unwrap_or_default())),
			"find" => text().map(Self::Find),
			"context" => word().and_then(|w| match w.as_str() {
				"pane" => Ok(Self::Context(true)),
				"tab" => Ok(Self::Context(false)),
				_ => Err(String::from("context takes pane or tab")),
			}),
			"sidebar" => Ok(Self::Sidebar),
			"font" => word().and_then(|w| {
				w.parse().map(Self::Font).map_err(|_| String::from("font takes a size in px"))
			}),
			"layout" => word().and_then(|w| {
				Layout::ALL
					.into_iter()
					.find(|l| l.label().eq_ignore_ascii_case(&w))
					.map(Self::Layout)
					.ok_or_else(|| String::from("layout takes classic, edge, strip, rail, float or tiles"))
			}),
			_ => return None,
		};
		Some(parsed)
	}

	fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		let s = &mut app.session;
		match self {
			Self::Ready => return Ok(Settle::Until { done: ready, then: SETTLED_MS }),
			Self::Run(line) => {
				let term = s
					.focus_id()
					.and_then(|id| s.pane_mut(id))
					.and_then(|p| p.term.as_mut())
					.ok_or_else(|| CommandError::Failed(String::from("no running shell has focus")))?;
				term.write(format!("{line}\r").as_bytes());
				app.script.until = Some(Instant::now() + RUN_OUTPUT);
				return Ok(Settle::Until { done: deadline, then: 100.0 });
			},
			Self::Split(axis) => s.split(*axis),
			Self::Close => s.close_focused(),
			Self::Zoom => s.toggle_zoom(),
			Self::Equalize => s.equalize(),
			Self::Focus(Step::Dir(d)) => {
				s.focus_dir(*d);
			},
			Self::Focus(Step::Cycle(n)) => s.focus_cycle(*n),
			Self::Resize(d) => s.resize(*d),
			Self::Tab(TabOp::New) => s.new_tab(),
			Self::Tab(TabOp::Cycle(n)) => s.cycle_tab(*n),
			Self::Tab(TabOp::Close) => {
				let active = s.active;
				s.close_tab(active);
			},
			Self::Tab(TabOp::Select(n)) => s.select_tab(n - 1),
			Self::Rename(name) => s.rename_tab(Some(name)),
			Self::Palette(query) => {
				palette::open(app);
				palette::set_query(app, query);
				return Ok(Settle::After(SETTLED_MS));
			},
			Self::Find(query) => {
				find::open(app);
				find::set_query(app, query);
				return Ok(Settle::After(SETTLED_MS));
			},
			Self::Context(pane) => {
				app.render();
				open_menu(app, *pane);
				return Ok(Settle::After(SETTLED_MS));
			},
			Self::Sidebar => s.toggle_sidebar(),
			Self::Font(px) => s.set_font(*px),
			Self::Layout(layout) => s.set_layout(*layout),
		}
		app.render();
		// New shells start in the background: wait for their prompts.
		Ok(Settle::Until { done: ready, then: SETTLED_MS })
	}
}

/// Opens the pane menu over the focused pane or the tab menu under the
/// switcher.
fn open_menu(app: &mut Tern, pane: bool) {
	if !pane {
		let anchor = super::tabbar::anchor(app);
		let r = app.ui.rect(anchor);
		menus::tab_menu(app, r.x, r.y + r.h + 6.0);
		return;
	}
	let Some(id) = app.session.focus_id() else {
		return;
	};
	let r = app.ui.rect(app.regions.panel);
	let selected = false;
	menus::pane_menu(app, id, r.x + r.w * 0.5, r.y + r.h * 0.3, selected);
}

/// Canonical DSL spelling; parses back to the same command.
impl fmt::Display for World {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Ready => write!(f, "ready"),
			Self::Run(line) => write!(f, "run {line:?}"),
			Self::Split(Axis::Row) => write!(f, "split right"),
			Self::Split(Axis::Column) => write!(f, "split down"),
			Self::Close => write!(f, "close"),
			Self::Zoom => write!(f, "zoom"),
			Self::Equalize => write!(f, "equalize"),
			Self::Focus(Step::Dir(d)) => write!(f, "focus {}", dir_name(*d)),
			Self::Focus(Step::Cycle(n)) => write!(f, "focus {}", if *n > 0 { "next" } else { "prev" }),
			Self::Resize(d) => write!(f, "resize {}", dir_name(*d)),
			Self::Tab(TabOp::New) => write!(f, "tab new"),
			Self::Tab(TabOp::Cycle(n)) => write!(f, "tab {}", if *n > 0 { "next" } else { "prev" }),
			Self::Tab(TabOp::Close) => write!(f, "tab close"),
			Self::Tab(TabOp::Select(n)) => write!(f, "tab {n}"),
			Self::Rename(name) => write!(f, "rename {name:?}"),
			Self::Palette(q) if q.is_empty() => write!(f, "palette"),
			Self::Palette(q) => write!(f, "palette {q:?}"),
			Self::Find(q) => write!(f, "find {q:?}"),
			Self::Context(pane) => write!(f, "context {}", if *pane { "pane" } else { "tab" }),
			Self::Sidebar => write!(f, "sidebar"),
			Self::Font(px) => write!(f, "font {px}"),
			Self::Layout(layout) => write!(f, "layout {}", layout.label().to_lowercase()),
		}
	}
}

/// Whether every visible pane shows its prompt (or ended).
fn ready(app: &Tern) -> bool {
	app.session.tab().is_none_or(|t| {
		t.visible()
			.iter()
			.filter_map(|&id| app.session.pane(id))
			.all(|p| !p.alive() || p.at_prompt())
	})
}

/// Whether the `run` deadline passed.
fn deadline(app: &Tern) -> bool {
	app.script.until.is_none_or(|t| Instant::now() >= t)
}

/// Usage of Tern's own arguments.
const USAGE: &str = "tern [DIR] [--dir DIR]: open a terminal in DIR (default: the current directory)\n\nworld \
                     commands: ready, run \"<command>\", split right|down, close, zoom, equalize, focus \
                     left|right|up|down|next|prev, resize left|right|up|down, tab new|next|prev|close|<n>, \
                     rename \"<name>\", palette [\"<query>\"], find \"<query>\", context pane|tab, sidebar, font <px>, \
                     layout classic|edge|strip|rail|float|tiles";

/// Opens Tern with one tab in `--dir DIR` or the first positional.
///
/// The directory defaults to the current one. Headless: default settings
/// (never saved), the system appearance (driven by the `appearance`
/// command); `crates/tern/goldens` holds one scenario per screen. Other
/// flags (launch services' `-psn_…`) are ignored.
#[stencil_window::app(
	name = "tern",
	world = World,
	window = super::window::options,
	usage = USAGE,
	value_flags = ["--dir"],
	default_shots = ["single", "split", "palette", "find", "tabs"],
	appearances = [false, true],
	goldens = "goldens",
	state = Tern::state
)]
pub fn boot(args: &[String], mode: Mode) -> Result<Tern, String> {
	let mut dir = None;
	let mut it = args.iter();
	while let Some(arg) = it.next() {
		match arg.as_str() {
			"--dir" => dir = Some(PathBuf::from(it.next().ok_or("--dir needs a value")?)),
			flag if flag.starts_with('-') => {},
			path => {
				if dir.is_none() {
					dir = Some(PathBuf::from(path));
				}
			},
		}
	}
	let dir = dir
		.or_else(|| std::env::current_dir().ok())
		.unwrap_or_else(crate::session::home_dir);
	let dir = std::fs::canonicalize(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
	let headless = mode == Mode::Headless;
	let settings = if headless {
		// Shots follow the `appearance` command.
		Settings { theme: ThemePref::System, ..Settings::default() }
	} else {
		Settings::load()
	};
	let mut app = Tern::new(Session::new(settings, dir, headless));
	// Offscreen frames have no desktop behind them to show through.
	if !headless {
		stencil_kit::set_glass(&mut app.ui);
	}
	Ok(app)
}

impl Tern {
	/// What Tern shows: tabs, the focused pane, visible grid sizes, overlays,
	/// settings, viewport and the focused element.
	#[expect(clippy::needless_pass_by_ref_mut, reason = "the app macro's `state` hook takes `&mut`")]
	fn state(&mut self) -> Value {
		let s = &self.session;
		let alert = |a: Option<Alert>| match a {
			None => Value::Null,
			Some(Alert::Bell) => json!("bell"),
			Some(Alert::Done(status)) => json!({ "done": status }),
		};
		let tabs: Vec<Value> = s
			.tabs
			.iter()
			.enumerate()
			.map(|(i, t)| {
				json!({
					"title": s.tab_title(t),
					"panes": t.root.leaves().len(),
					"active": i == s.active,
					"zoomed": t.zoomed,
					"busy": s.tab_busy(t),
					"alert": alert(s.tab_alert(t)),
				})
			})
			.collect();
		let focused = s.focused().map(|p| {
			json!({
				"id": p.id,
				"label": p.label(),
				"cwd": display_path(&p.cwd),
				"running": p.running.as_ref().map(|r| r.line.clone()),
				"last": p.last.as_ref().map(|l| json!({ "line": l.line, "status": l.status })),
				"exited": p.exited,
				"error": p.error,
				"prompt": p.at_prompt(),
				"selection": p.term.as_ref().and_then(|t| t.screen().selection_text()),
			})
		});
		let panes: Vec<Value> = stage::sizes(self)
			.into_iter()
			.map(|(id, cols, rows)| json!({ "id": id, "cols": cols, "rows": rows }))
			.collect();
		json!({
			"tabs": tabs,
			"focused": focused,
			"panes": panes,
			"palette": palette::is_open(self).then(|| palette::query(self)),
			"find": find::state(self).map(|(query, hits)| json!({ "query": query, "hits": hits })),
			"menu": menus::is_open(self),
			"sidebar_collapsed": s.settings.sidebar_collapsed,
			"layout": s.settings.layout.label().to_lowercase(),
			"font": s.settings.font_size,
			"theme": format!("{:?}", self.theme).to_lowercase(),
			"viewport": self.ui.viewport,
			"focused_element": stencil_window::dump::focused_json(&self.ui),
		})
	}
}
