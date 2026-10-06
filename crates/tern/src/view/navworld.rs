//! World commands for tabs and navigation (see `world`):
//!
//! - `tabs [horizontal|vertical|toggle]`: the tab orientation (bare: toggle),
//!   switched as ⇧⌘S switches it (the tabs travel); `filter "<query>"`: type
//!   into the vertical list's filter.
//! - `status-bar [on|off]`: Show status line (default: toggle); `pane-headers
//!   never|split|always`: when panes wear their headers.
//! - `style <layout>|glass|clear|solid|islands|compact`: keep that interface
//!   style option; `interface-style`: open Change interface style; `picker
//!   up|down [n]|enter|split|esc`: arrow the open picker (a style previews),
//!   choose, choose with ⌘↵, cancel.
//! - `goto ["<path/query>"]` / `insert-path ["<path/query>"]`: open Go to
//!   directory / Insert path in the focused pane's directory; `/`-separated
//!   segments descend (as typing `/` does), the rest is the query. Waits for
//!   the background walk.
//! - `running "<command line>"`: the focused pane reports that command as
//!   running (as its shell would, OSC 133;C), for decks of programs a headless
//!   run cannot start.
//! - `drag-pane <n> [<m> left|right|up|down|center|tl|tr|bl|br]`: pick up pane
//!   `n` of the active tab (reading order, 1-based) as a drag of its handle
//!   does, and hover it over pane `m`'s zone (the drop overlay; a corner floats
//!   it there); the harness's `drop X Y text "tern-pane:<id>" move` drops it.
//! - `move-pane left|right|up|down`: ⇧⌥⌘ arrows; `move-pane tab <n>
//!   ["<session>"]` (the current session's, or that session's `n`th tab) /
//!   `move-pane new-tab`: Move pane to tab; `move-pane session "<session>"`:
//!   Move pane to session (a new tab there).
//! - `tidy`: Tidy tab title; `previous-tab`: Show previous tab.
//! - `cross-session-click switch|stay`: what a press on another session's tab
//!   does.

use std::{fmt, time::Instant};

use stencil_window::{CommandError, Settle};

use super::{Tern, panedrag, picker, vtabs};
use crate::{
	layout::{Dir, Place},
	session::Running,
	settings::{CrossSessionClick, Density, Layout, Material, PaneHeaders, TabOrientation},
};

/// Settle after a command (ms).
const SETTLED_MS: f64 = 450.0;
/// Settle after an orientation switch: the travel and its stagger (ms).
const TRAVEL_MS: f64 = 900.0;

/// What `drag-pane` takes.
const DRAG_PANE_USAGE: &str = "drag-pane takes <n> [<m> left|right|up|down|center|tl|tr|bl|br]";

/// A tabs and navigation world command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Nav {
	/// `tabs [horizontal|vertical|toggle]` (`None`: toggle).
	Tabs(Option<TabOrientation>),
	/// `tabs autohide on|off`.
	TabsAutohide(bool),
	/// `filter "<query>"`.
	Filter(String),
	/// `status-bar [on|off]` (`None`: toggle).
	StatusBar(Option<bool>),
	/// `pane-headers never|split|always`.
	PaneHeaders(PaneHeaders),
	/// `style <option>`.
	Style(picker::StyleOption),
	/// `interface-style`.
	InterfaceStyle,
	/// `picker up|down [n]|enter|split|esc`.
	Picker(PickerOp),
	/// `goto ["<path>"]` / `insert-path ["<path>"]`.
	Browse(picker::Browse, String),
	/// `running "<command line>"`.
	Running(String),
	/// `drag-pane <n> [<m> <zone>]`.
	DragPane(usize, Option<(usize, Place)>),
	/// `move-pane left|right|up|down`.
	MovePane(Dir),
	/// `move-pane tab <n> ["<session>"]`.
	MovePaneToTab(usize, Option<String>),
	/// `move-pane new-tab`.
	MovePaneToNewTab,
	/// `move-pane session "<session>"`.
	MovePaneToSession(String),
	/// `tidy`.
	Tidy,
	/// `previous-tab`.
	PreviousTab,
	/// `cross-session-click switch|stay`.
	CrossSessionClick(CrossSessionClick),
}

/// What `picker` does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerOp {
	/// Arrow that many rows (negative: up).
	Step(isize),
	/// ↵.
	Enter,
	/// ⌘↵.
	Split,
	/// Esc.
	Esc,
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

/// The word for `d`.
const fn dir_word(d: Dir) -> &'static str {
	match d {
		Dir::Left => "left",
		Dir::Right => "right",
		Dir::Up => "up",
		Dir::Down => "down",
	}
}

/// `left|right|up|down|center|tl|tr|bl|br` (a corner floats the pane there).
fn place(word: &str) -> Option<Place> {
	if word == "center" {
		return Some(Place::Swap);
	}
	dir(word)
		.map(Place::Edge)
		.or_else(|| crate::layout::Corner::parse(word).map(Place::Float))
}

/// The id of the session named `name` (any case).
fn space_named(s: &crate::session::Session, name: &str) -> Result<u64, CommandError> {
	s.spaces
		.iter()
		.find(|x| x.name.eq_ignore_ascii_case(name))
		.map(|x| x.id)
		.ok_or_else(|| CommandError::Failed(format!("no session named “{name}”")))
}

/// A style option by its word.
fn style_option(word: &str) -> Option<picker::StyleOption> {
	use picker::StyleOption as O;
	match word {
		"glass" => Some(O::Material(Material::Glass)),
		"clear" => Some(O::Material(Material::Clear)),
		"solid" => Some(O::Material(Material::Solid)),
		"islands" => Some(O::Density(Density::Islands)),
		"compact" => Some(O::Density(Density::Compact)),
		w => Layout::ALL
			.into_iter()
			.find(|l| l.label().eq_ignore_ascii_case(w))
			.map(O::Layout),
	}
}

/// The word for style option `o`.
fn style_word(o: picker::StyleOption) -> String {
	use picker::StyleOption as O;
	match o {
		O::Material(Material::Glass) => String::from("glass"),
		O::Material(Material::Clear) => String::from("clear"),
		O::Material(Material::Solid) => String::from("solid"),
		O::Density(Density::Islands) => String::from("islands"),
		O::Density(Density::Compact) => String::from("compact"),
		O::Layout(l) => l.label().to_lowercase(),
	}
}

impl Nav {
	/// The command `head` with argument text `text`, if `head` is one of
	/// these.
	pub fn parse(head: &str, text: Option<String>) -> Option<Result<Self, String>> {
		let text = text.map(|t| t.trim().to_owned()).unwrap_or_default();
		let words: Vec<&str> = text.split_whitespace().collect();
		Some(match head {
			"tabs" => match text.as_str() {
				"horizontal" => Ok(Self::Tabs(Some(TabOrientation::Horizontal))),
				"vertical" => Ok(Self::Tabs(Some(TabOrientation::Vertical))),
				"" | "toggle" => Ok(Self::Tabs(None)),
				"autohide on" => Ok(Self::TabsAutohide(true)),
				"autohide off" => Ok(Self::TabsAutohide(false)),
				_ => Err(String::from(
					"tabs takes nothing (toggle), horizontal, vertical, toggle or autohide on|off",
				)),
			},
			"filter" => Ok(Self::Filter(text.clone())),
			"status-bar" => match text.as_str() {
				"" => Ok(Self::StatusBar(None)),
				"on" => Ok(Self::StatusBar(Some(true))),
				"off" => Ok(Self::StatusBar(Some(false))),
				_ => Err(String::from("status-bar takes on or off")),
			},
			"pane-headers" => match text.as_str() {
				"never" => Ok(Self::PaneHeaders(PaneHeaders::Never)),
				"split" => Ok(Self::PaneHeaders(PaneHeaders::Split)),
				"always" => Ok(Self::PaneHeaders(PaneHeaders::Always)),
				_ => Err(String::from("pane-headers takes never, split or always")),
			},
			"style" => style_option(&text.to_lowercase())
				.map(Self::Style)
				.ok_or_else(|| {
					String::from("style takes a layout, glass, clear, solid, islands or compact")
				}),
			"interface-style" => Ok(Self::InterfaceStyle),
			"picker" => match words.as_slice() {
				["down"] => Ok(Self::Picker(PickerOp::Step(1))),
				["up"] => Ok(Self::Picker(PickerOp::Step(-1))),
				["down", n] => n
					.parse()
					.map(|n| Self::Picker(PickerOp::Step(n)))
					.map_err(|_| String::from("picker down takes a count")),
				["up", n] => n
					.parse::<isize>()
					.map(|n| Self::Picker(PickerOp::Step(-n)))
					.map_err(|_| String::from("picker up takes a count")),
				["enter"] => Ok(Self::Picker(PickerOp::Enter)),
				["split"] => Ok(Self::Picker(PickerOp::Split)),
				["esc"] => Ok(Self::Picker(PickerOp::Esc)),
				_ => Err(String::from("picker takes up|down [n], enter, split or esc")),
			},
			"goto" => Ok(Self::Browse(picker::Browse::Goto, text.clone())),
			"insert-path" => Ok(Self::Browse(picker::Browse::Insert, text.clone())),
			"running" if text.is_empty() => Err(String::from("running takes a command line")),
			"running" => Ok(Self::Running(text.clone())),
			"drag-pane" => match words.as_slice() {
				[n] => n
					.parse()
					.map(|n| Self::DragPane(n, None))
					.map_err(|_| String::from("drag-pane takes a pane number")),
				[n, m, zone] => match (n.parse(), m.parse(), place(zone)) {
					(Ok(n), Ok(m), Some(p)) => Ok(Self::DragPane(n, Some((m, p)))),
					_ => Err(String::from(DRAG_PANE_USAGE)),
				},
				_ => Err(String::from(DRAG_PANE_USAGE)),
			},
			"move-pane" => match words.as_slice() {
				["tab", n, session @ ..] => n
					.parse()
					.map(|n| Self::MovePaneToTab(n, (!session.is_empty()).then(|| session.join(" "))))
					.map_err(|_| String::from("move-pane tab takes a tab number")),
				["new-tab"] => Ok(Self::MovePaneToNewTab),
				["session", session @ ..] if !session.is_empty() => {
					Ok(Self::MovePaneToSession(session.join(" ")))
				},
				[w] => dir(w).map(Self::MovePane).ok_or_else(|| {
					String::from("move-pane takes a direction, tab <n>, new-tab or session <name>")
				}),
				_ => {
					Err(String::from("move-pane takes a direction, tab <n>, new-tab or session <name>"))
				},
			},
			"tidy" => Ok(Self::Tidy),
			"previous-tab" => Ok(Self::PreviousTab),
			"cross-session-click" => match text.as_str() {
				"switch" => Ok(Self::CrossSessionClick(CrossSessionClick::Switch)),
				"stay" => Ok(Self::CrossSessionClick(CrossSessionClick::Stay)),
				_ => Err(String::from("cross-session-click takes switch or stay")),
			},
			_ => return None,
		})
	}

	/// Runs the command.
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		let fail = |text: &str| CommandError::Failed(text.to_owned());
		match self {
			Self::Tabs(want) => {
				let want = want.unwrap_or_else(|| app.session.settings.tabs.toggled());
				if app.session.settings.tabs != want {
					vtabs::toggle(app);
				}
				return Ok(Settle::After(TRAVEL_MS));
			},
			Self::TabsAutohide(on) => {
				app.session.settings.tabs_autohide = *on;
				app.session.save_settings();
			},
			Self::Filter(query) => vtabs::set_filter(app, query),
			Self::StatusBar(want) => {
				if want.is_none_or(|on| on != app.session.status_bar()) {
					app.session.toggle_status_bar();
				}
			},
			Self::PaneHeaders(heads) => app.session.set_pane_headers(*heads),
			Self::Style(option) => {
				let s = &mut app.session.settings;
				match *option {
					picker::StyleOption::Layout(l) => s.layout = l,
					picker::StyleOption::Material(m) => s.material = m,
					picker::StyleOption::Density(d) => s.density = d,
				}
				app.session.save_settings();
			},
			Self::InterfaceStyle => {
				app.render();
				picker::open_style(app);
			},
			Self::Picker(op) => {
				if !picker::is_open(app) {
					return Err(fail("no picker is open"));
				}
				match op {
					PickerOp::Step(n) => picker::step(app, *n),
					PickerOp::Enter => picker::choose_selected(app, false),
					PickerOp::Split => picker::choose_selected(app, true),
					PickerOp::Esc => picker::cancel(app),
				}
			},
			Self::Browse(kind, query) => {
				app.render();
				picker::open_browse(app, *kind);
				if !picker::is_open(app) {
					return Err(fail("no pane has focus"));
				}
				picker::set_query(app, query);
				return Ok(Settle::Until { done: picker::settled, then: SETTLED_MS });
			},
			Self::Running(line) => {
				let s = &mut app.session;
				let pane = s
					.focus_id()
					.and_then(|id| s.pane_mut(id))
					.ok_or_else(|| fail("no pane has focus"))?;
				pane.running = Some(Running { line: line.clone(), started: Instant::now() });
				s.settings_changed();
			},
			Self::DragPane(n, over) => {
				let leaves = app
					.session
					.tab()
					.map(|t| t.root.leaves())
					.unwrap_or_default();
				let pick = |n: usize| leaves.get(n.wrapping_sub(1)).copied();
				let pane = pick(*n).ok_or_else(|| fail("no such pane"))?;
				app.render();
				panedrag::begin(app, pane);
				if let Some((m, place)) = over {
					let target = pick(*m).ok_or_else(|| fail("no such pane"))?;
					panedrag::set_hover(app, Some(panedrag::Hover { pane: target, place: *place }));
				}
				return Ok(Settle::After(SETTLED_MS));
			},
			Self::MovePane(d) => {
				app.session.move_focused(*d);
			},
			Self::MovePaneToTab(n, session) => {
				let s = &mut app.session;
				let space = match session {
					Some(name) => space_named(s, name)?,
					None => s.space,
				};
				let index = s
					.space_tabs(space)
					.get(n.wrapping_sub(1))
					.copied()
					.ok_or_else(|| fail("no such tab"))?;
				let pane = s.focus_id().ok_or_else(|| fail("no pane has focus"))?;
				if !s.move_pane_to_tab(pane, index) {
					app.render();
					return Err(fail("the pane is already in that tab, or it is on another host"));
				}
				s.focus(pane);
			},
			Self::MovePaneToSession(name) => {
				let s = &mut app.session;
				let space = space_named(s, name)?;
				let pane = s.focus_id().ok_or_else(|| fail("no pane has focus"))?;
				if !s.move_pane_to_space(pane, space) {
					app.render();
					return Err(fail(
						"the pane is its tab's only pane in that session, or it is on another host",
					));
				}
				s.focus(pane);
			},
			Self::MovePaneToNewTab => {
				let s = &mut app.session;
				let pane = s.focus_id().ok_or_else(|| fail("no pane has focus"))?;
				if !s.move_pane_to_new_tab(pane) {
					return Err(fail("the pane is its tab's only pane"));
				}
				s.focus(pane);
			},
			Self::Tidy => super::commands::Command::TidyTabTitle.run(app),
			Self::PreviousTab => {
				if !app.session.show_previous_tab() {
					return Err(fail("no previous tab"));
				}
			},
			Self::CrossSessionClick(click) => {
				app.session.settings.cross_session_click = *click;
				app.session.save_settings();
			},
		}
		app.render();
		Ok(Settle::After(SETTLED_MS))
	}
}

/// Canonical DSL spelling; parses back to the same command.
impl fmt::Display for Nav {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Tabs(None) => write!(f, "tabs toggle"),
			Self::Tabs(Some(TabOrientation::Horizontal)) => write!(f, "tabs horizontal"),
			Self::Tabs(Some(TabOrientation::Vertical)) => write!(f, "tabs vertical"),
			Self::TabsAutohide(on) => write!(f, "tabs autohide {}", if *on { "on" } else { "off" }),
			Self::Filter(q) => write!(f, "filter {q:?}"),
			Self::StatusBar(None) => write!(f, "status-bar"),
			Self::StatusBar(Some(on)) => write!(f, "status-bar {}", if *on { "on" } else { "off" }),
			Self::PaneHeaders(PaneHeaders::Never) => write!(f, "pane-headers never"),
			Self::PaneHeaders(PaneHeaders::Split) => write!(f, "pane-headers split"),
			Self::PaneHeaders(PaneHeaders::Always) => write!(f, "pane-headers always"),
			Self::Style(o) => write!(f, "style {}", style_word(*o)),
			Self::InterfaceStyle => write!(f, "interface-style"),
			Self::Picker(PickerOp::Step(n)) if *n < 0 => write!(f, "picker up {}", -n),
			Self::Picker(PickerOp::Step(n)) => write!(f, "picker down {n}"),
			Self::Picker(PickerOp::Enter) => write!(f, "picker enter"),
			Self::Picker(PickerOp::Split) => write!(f, "picker split"),
			Self::Picker(PickerOp::Esc) => write!(f, "picker esc"),
			Self::Browse(picker::Browse::Goto, q) => write!(f, "goto {q:?}"),
			Self::Browse(picker::Browse::Insert, q) => write!(f, "insert-path {q:?}"),
			Self::Running(line) => write!(f, "running {line:?}"),
			Self::DragPane(n, None) => write!(f, "drag-pane {n}"),
			Self::DragPane(n, Some((m, Place::Swap))) => write!(f, "drag-pane {n} {m} center"),
			Self::DragPane(n, Some((m, Place::Edge(d)))) => {
				write!(f, "drag-pane {n} {m} {}", dir_word(*d))
			},
			Self::DragPane(n, Some((m, Place::Float(c)))) => {
				write!(f, "drag-pane {n} {m} {}", c.code())
			},
			Self::MovePane(d) => write!(f, "move-pane {}", dir_word(*d)),
			Self::MovePaneToTab(n, None) => write!(f, "move-pane tab {n}"),
			Self::MovePaneToTab(n, Some(session)) => write!(f, "move-pane tab {n} {session:?}"),
			Self::MovePaneToNewTab => write!(f, "move-pane new-tab"),
			Self::MovePaneToSession(session) => write!(f, "move-pane session {session:?}"),
			Self::Tidy => write!(f, "tidy"),
			Self::PreviousTab => write!(f, "previous-tab"),
			Self::CrossSessionClick(CrossSessionClick::Switch) => {
				write!(f, "cross-session-click switch")
			},
			Self::CrossSessionClick(CrossSessionClick::Stay) => write!(f, "cross-session-click stay"),
		}
	}
}
