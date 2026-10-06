//! `profile …` world commands: open a recorded profile (or a committed
//! fixture), record the focused task-manager block's selected process, and
//! drive the focused profile block's graph for goldens and tests.

use std::{fmt, path::PathBuf};

#[cfg(not(target_arch = "wasm32"))]
use stencil_window::{CommandError, Settle};

use super::Tern;
#[cfg(not(target_arch = "wasm32"))]
use super::{Show, Sort, input};

/// Where the committed profile fixtures live, under the crate.
#[cfg(not(target_arch = "wasm32"))]
const FIXTURES: &str = "goldens/fixtures/profile";

/// A `profile` world command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Script {
	/// `profile fixture NAME`: a block showing `goldens/fixtures/profile/NAME.*`
	/// once it is read.
	Fixture(String),
	/// `profile open PATH`: a block showing the profile at `PATH`.
	Open(PathBuf),
	/// `profile record`: profile the focused task-manager block's selected
	/// process.
	Record,
	/// `profile stop`: end the focused block's recording; settles once its
	/// graph (or its error) shows.
	Stop,
	/// `profile zoom NAME|root`: zoom into the heaviest box of that
	/// function (`root`: everything).
	Zoom(String),
	/// `profile select NAME`: select the heaviest box of that function.
	Select(String),
	/// `profile hover NAME`: the pointer over the heaviest box of that
	/// function (its hover card shows).
	Hover(String),
	/// `profile pick NAME|none`: light every call of that function.
	Pick(String),
	/// `profile find "TEXT"`: search.
	Find(String),
	/// `profile invert on|off`: bottom up or top down.
	Invert(bool),
	/// `profile idle on|off`: show idle samples.
	Idle(bool),
	/// `profile thread NAME|all`: one thread alone, or all.
	Thread(String),
	/// `profile sort self|total`: the functions sheet's order.
	Sort(bool),
}

impl Script {
	/// Parses the words after `profile`.
	pub fn parse(words: &[&str]) -> Result<Self, String> {
		let rest = || words[1..].join(" ").trim_matches('"').to_owned();
		let switch = |what: &str| match words.get(1).copied() {
			Some("on") => Ok(true),
			Some("off") => Ok(false),
			_ => Err(format!("profile {what} takes on or off")),
		};
		let named = |what: &str| {
			let name = rest();
			if name.is_empty() {
				Err(format!("profile {what} takes a function's name"))
			} else {
				Ok(name)
			}
		};
		match words.first().copied() {
			Some("fixture") => named("fixture").map(Self::Fixture),
			Some("open") => named("open").map(|p| Self::Open(PathBuf::from(p))),
			Some("record") => Ok(Self::Record),
			Some("stop") => Ok(Self::Stop),
			Some("zoom") => named("zoom").map(Self::Zoom),
			Some("select") => named("select").map(Self::Select),
			Some("hover") => named("hover").map(Self::Hover),
			Some("pick") => named("pick").map(Self::Pick),
			Some("find") => Ok(Self::Find(rest())),
			Some("invert") => switch("invert").map(Self::Invert),
			Some("idle") => switch("idle").map(Self::Idle),
			Some("thread") => named("thread").map(Self::Thread),
			Some("sort") => match words.get(1).copied() {
				Some("self") => Ok(Self::Sort(false)),
				Some("total") => Ok(Self::Sort(true)),
				_ => Err(String::from("profile sort takes self or total")),
			},
			_ => Err(String::from(
				"profile takes fixture, open, record, stop, zoom, select, hover, pick, find, invert, \
				 idle, thread or sort",
			)),
		}
	}

	/// Runs it on the focused profile block (`fixture`, `open`, `record`:
	/// a new one).
	#[cfg(not(target_arch = "wasm32"))]
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		const SETTLED_MS: f64 = 400.0;
		match self {
			Self::Fixture(name) => {
				let dir = stencil_window::fixture_root!()
					.map_err(|e| CommandError::Failed(e.to_string()))?
					.join(FIXTURES);
				let path = ["sample.txt", "folded"]
					.iter()
					.map(|ext| dir.join(format!("{name}.{ext}")))
					.find(|p| p.exists())
					.ok_or_else(|| {
						CommandError::Failed(format!("no profile fixture is called {name:?}"))
					})?;
				super::open_path(app, &path);
				return Ok(Settle::Until { done: settled, then: SETTLED_MS });
			},
			Self::Open(path) => {
				super::open_path(app, path);
				return Ok(Settle::Until { done: settled, then: SETTLED_MS });
			},
			Self::Record => {
				let (pid, name) = crate::view::procs::profile_target(app).ok_or_else(|| {
					CommandError::Failed(String::from(
						"no task-manager block with one selected process has focus",
					))
				})?;
				super::record(app, pid, &name);
				return Ok(Settle::After(1500.0));
			},
			_ => {},
		}
		let id = app
			.session
			.focus_id()
			.filter(|_| super::focused(app))
			.ok_or_else(|| CommandError::Failed(String::from("no profile block has focus")))?;
		match self {
			Self::Fixture(_) | Self::Open(_) | Self::Record => {},
			Self::Stop => {
				super::stop(app, id);
				return Ok(Settle::Until { done: settled, then: SETTLED_MS });
			},
			Self::Zoom(name) if name == "root" => input::zoom(app, id, 0),
			Self::Zoom(name) => input::zoom(app, id, node(app, id, name)?),
			Self::Select(name) => {
				let node = node(app, id, name)?;
				if let Some(view) = app.stage.profiler_mut(id) {
					view.flame.borrow_mut().reveal(node);
				}
				input::select(app, id, Some(node));
			},
			Self::Hover(name) => {
				let node = node(app, id, name)?;
				hover(app, id, node);
			},
			Self::Pick(name) if name == "none" => input::pick(app, id, None),
			Self::Pick(name) => {
				let frame = frame(app, id, name)?;
				input::pick(app, id, Some(frame));
			},
			Self::Find(text) => {
				if let Some(filter) = app.stage.profiler(id).map(|v| v.filter) {
					app.ui.set_input_value(filter, text);
				}
				input::set_query(app, id, text.to_lowercase());
			},
			Self::Invert(on) => app.session.set_profile_inverted(id, *on),
			Self::Idle(on) => app.session.set_profile_show_idle(id, *on),
			Self::Thread(name) if name == "all" => input::set_thread(app, id, None),
			Self::Thread(name) => {
				let thread = app
					.stage
					.profiler(id)
					.and_then(|v| v.profile.as_ref())
					.and_then(|p| p.threads.iter().position(|t| t == name))
					.and_then(|t| u32::try_from(t).ok())
					.ok_or_else(|| CommandError::Failed(format!("no thread is called {name:?}")))?;
				input::set_thread(app, id, Some(thread));
			},
			Self::Sort(total) => input::sort(app, id, if *total { Sort::Total } else { Sort::Own }),
		}
		app.render();
		Ok(Settle::After(SETTLED_MS))
	}
}

/// Whether the focused profile block shows its graph or why it can't.
#[cfg(not(target_arch = "wasm32"))]
fn settled(app: &Tern) -> bool {
	app.session
		.focus_id()
		.and_then(|id| app.stage.profiler(id))
		.is_some_and(|v| matches!(v.show, Show::Ready | Show::Failed(..)))
}

/// The frame of block `id`'s profile named `name`: its whole name, else
/// its short name, else the busiest whose name holds it.
#[cfg(not(target_arch = "wasm32"))]
fn frame(app: &Tern, id: u64, name: &str) -> Result<u32, CommandError> {
	let view = app
		.stage
		.profiler(id)
		.filter(|v| v.show == Show::Ready)
		.ok_or_else(|| CommandError::Failed(String::from("the profile isn't shown yet")))?;
	let profile = view
		.profile
		.as_ref()
		.ok_or_else(|| CommandError::Failed(String::from("no profile")))?;
	let named = |test: &dyn Fn(&str) -> bool| {
		view
			.functions
			.iter()
			.max_by_key(|f| (test(&profile.frames[f.frame as usize].name), f.total))
			.filter(|f| test(&profile.frames[f.frame as usize].name))
			.map(|f| f.frame)
	};
	named(&|n| n == name)
		.or_else(|| named(&|n| stencil_platform::profile::short(n) == name))
		.or_else(|| named(&|n| n.contains(name)))
		.ok_or_else(|| CommandError::Failed(format!("no function shown is called {name:?}")))
}

/// The heaviest box of the function [`frame`] names in block `id`.
#[cfg(not(target_arch = "wasm32"))]
fn node(app: &Tern, id: u64, name: &str) -> Result<u32, CommandError> {
	let frame = frame(app, id, name)?;
	app.stage
		.profiler(id)
		.and_then(|v| v.heaviest(frame))
		.ok_or_else(|| CommandError::Failed(format!("{name:?} has no box")))
}

/// Puts block `id`'s pointer over `node`: it lights and its hover card
/// shows, as a real pointer would.
#[cfg(not(target_arch = "wasm32"))]
fn hover(app: &mut Tern, id: u64, node: u32) {
	let Some(view) = app.stage.profiler_mut(id) else {
		return;
	};
	let canvas = view.canvas;
	let rect = {
		let mut flame = view.flame.borrow_mut();
		flame.advance(app.ui.now);
		flame.reveal(node);
		flame.rect(node)
	};
	let Some([left, top, width, height]) = rect else {
		return;
	};
	let r = app.ui.rect(canvas);
	let x = left.max(0.0);
	let x = r.x + x + (width.min(r.w - x) * 0.5).min(60.0);
	input::hover_at(app, id, x, r.y + top + height * 0.5);
}

/// Canonical DSL spelling; parses back to the same command.
impl fmt::Display for Script {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let on = |b: bool| if b { "on" } else { "off" };
		match self {
			Self::Fixture(name) => write!(f, "profile fixture {name}"),
			Self::Open(path) => write!(f, "profile open {}", path.display()),
			Self::Record => write!(f, "profile record"),
			Self::Stop => write!(f, "profile stop"),
			Self::Zoom(name) => write!(f, "profile zoom {name:?}"),
			Self::Select(name) => write!(f, "profile select {name:?}"),
			Self::Hover(name) => write!(f, "profile hover {name:?}"),
			Self::Pick(name) => write!(f, "profile pick {name:?}"),
			Self::Find(text) => write!(f, "profile find {text:?}"),
			Self::Invert(b) => write!(f, "profile invert {}", on(*b)),
			Self::Idle(b) => write!(f, "profile idle {}", on(*b)),
			Self::Thread(name) => write!(f, "profile thread {name:?}"),
			Self::Sort(total) => write!(f, "profile sort {}", if *total { "total" } else { "self" }),
		}
	}
}

#[cfg(test)]
mod tests {
	use super::Script;

	#[test]
	fn world_commands_print_back_as_they_parse() {
		for line in [
			"profile fixture tern",
			"profile record",
			"profile stop",
			"profile zoom \"tern::main\"",
			"profile pick \"none\"",
			"profile find \"paint\"",
			"profile invert on",
			"profile idle off",
			"profile thread \"Main thread\"",
			"profile sort total",
		] {
			let words: Vec<&str> = line.split_whitespace().skip(1).collect();
			let script = Script::parse(&words).unwrap_or_else(|e| panic!("{line}: {e}"));
			let again: Vec<String> = script
				.to_string()
				.split_whitespace()
				.skip(1)
				.map(str::to_owned)
				.collect();
			let again: Vec<&str> = again.iter().map(String::as_str).collect();
			assert_eq!(Script::parse(&again), Ok(script), "{line}");
		}
	}
}
