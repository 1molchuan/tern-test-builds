//! `canvas …` world commands: canvas blocks in scenarios and goldens.
//!
//! They open a canvas (a new one, or a second block on the focused one),
//! pick a tool, drag the pointer through points with it (ink, shapes,
//! arrows), add a rectangle or a text box, run any canvas chord or press a
//! key the canvas takes itself, select everything, set the look, and wait
//! until every edit reached the host. Points are the canvas's view px, from
//! its top-left. `state.canvas_blocks` describes the blocks.

use std::fmt;

use glam::DVec2;
use stencil_canvas::{
	editor::{Button, Command, Pointer},
	model::Look,
	view::CanvasView,
};
use stencil_ui::{Key, Modifiers, PointerType};
use stencil_window::{CommandError, Settle};

use super::Phase;
use crate::{
	session::{Pane, canvas::CanvasBlock, file::Where, hosts},
	view::{Tern, keymap::CanvasChord},
};

/// How long a command's effect gets to show (ms).
const SETTLE_MS: f64 = 350.0;

/// Pointer samples along a drag are at most this far apart (view px).
const STEP: f64 = 6.0;

/// A `canvas` world command.
#[derive(Clone, Debug, PartialEq)]
pub enum Script {
	/// `canvas new`: New canvas block beside the focused block.
	New,
	/// `canvas second`: another block on the focused block's canvas.
	Second,
	/// `canvas tool NAME`: a tool by its command's name without `tool_`
	/// (`draw`, `rect`, `arrow`, `highlight`, …).
	Tool(Command),
	/// `canvas draw X,Y X,Y …`: a press at the first point dragged through
	/// the rest with the current tool.
	Draw(Vec<DVec2>),
	/// `canvas rect X Y W H`: a rectangle.
	Rect([f64; 4]),
	/// `canvas text X Y "TEXT"`: a text box.
	Text(DVec2, String),
	/// `canvas key K`: a canvas chord by its id (`undo`, `group`, `copy`), or
	/// a key the canvas takes itself (`escape`, `delete`, `enter`, `space`,
	/// arrows).
	Key(KeyName),
	/// `canvas select-all`.
	SelectAll,
	/// `canvas look clean|mono|sketch`.
	Look(Look),
	/// `canvas wait`: until every canvas block shows and the hosts took
	/// every edit.
	Wait,
}

/// What `canvas key` presses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyName {
	/// A canvas chord.
	Chord(CanvasChord),
	/// A key by its name.
	Key(&'static str, Key),
}

/// The keys `canvas key` names.
const KEYS: [(&str, Key); 9] = [
	("escape", Key::Escape),
	("delete", Key::Backspace),
	("enter", Key::Enter),
	("space", Key::Space),
	("tab", Key::Tab),
	("left", Key::Left),
	("right", Key::Right),
	("up", Key::Up),
	("down", Key::Down),
];

/// `X,Y`.
fn point(word: &str) -> Option<DVec2> {
	let (x, y) = word.split_once(',')?;
	Some(DVec2::new(x.parse().ok()?, y.parse().ok()?))
}

/// The words after a verb, joined, quotes trimmed.
fn rest(words: &[&str], from: usize) -> String {
	words
		.get(from..)
		.unwrap_or_default()
		.join(" ")
		.trim_matches('"')
		.to_owned()
}

/// The look named `name`.
fn look(name: &str) -> Option<Look> {
	match name {
		"clean" => Some(Look::Clean),
		"mono" => Some(Look::Mono),
		"sketch" => Some(Look::Sketch),
		_ => None,
	}
}

/// `look`'s name.
const fn look_name(look: Look) -> &'static str {
	match look {
		Look::Clean => "clean",
		Look::Mono => "mono",
		Look::Sketch => "sketch",
	}
}

impl Script {
	/// Parses the words after `canvas`.
	pub fn parse(words: &[&str]) -> Result<Self, String> {
		let arg = words.get(1).copied();
		match words.first().copied() {
			Some("new") => Ok(Self::New),
			Some("second") => Ok(Self::Second),
			Some("tool") => arg
				.and_then(|t| Command::from_id(&format!("tool_{t}")))
				.map(Self::Tool)
				.ok_or_else(|| String::from("canvas tool takes a tool (draw, rect, arrow, text, …)")),
			Some("draw") => {
				let points: Option<Vec<DVec2>> = words[1..].iter().map(|w| point(w)).collect();
				match points {
					Some(points) if points.len() >= 2 => Ok(Self::Draw(points)),
					_ => Err(String::from("canvas draw takes two or more X,Y points")),
				}
			},
			Some("rect") => {
				let n: Option<Vec<f64>> = words[1..].iter().map(|w| w.parse().ok()).collect();
				match n.as_deref() {
					Some(&[x, y, w, h]) => Ok(Self::Rect([x, y, w, h])),
					_ => Err(String::from("canvas rect takes X Y W H")),
				}
			},
			Some("text") => {
				let at = words
					.get(1)
					.zip(words.get(2))
					.and_then(|(x, y)| Some(DVec2::new(x.parse().ok()?, y.parse().ok()?)));
				let text = rest(words, 3);
				match at {
					Some(at) if !text.is_empty() => Ok(Self::Text(at, text)),
					_ => Err(String::from("canvas text takes X Y \"TEXT\"")),
				}
			},
			Some("key") => {
				let name = arg.ok_or_else(|| String::from("canvas key takes a chord or a key"))?;
				if let Some(&(name, ref key)) = KEYS.iter().find(|(n, _)| *n == name) {
					return Ok(Self::Key(KeyName::Key(name, key.clone())));
				}
				CanvasChord::from_id(name)
					.map(|c| Self::Key(KeyName::Chord(c)))
					.ok_or_else(|| format!("canvas key: no chord or key {name}"))
			},
			Some("select-all") => Ok(Self::SelectAll),
			Some("look") => arg
				.and_then(look)
				.map(Self::Look)
				.ok_or_else(|| String::from("canvas look takes clean, mono or sketch")),
			Some("wait") => Ok(Self::Wait),
			_ => Err(String::from(
				"canvas takes new, second, tool, draw, rect, text, key, select-all, look or wait",
			)),
		}
	}

	/// Runs it (`new`, `second`: a new block; the rest in the focused canvas
	/// block).
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		match self {
			Self::New => {
				super::open(app);
				return Ok(Settle::Until { done: ready, then: SETTLE_MS });
			},
			Self::Second => {
				let id = focused(app)?;
				let block = app
					.session
					.pane(id)
					.and_then(Pane::canvas)
					.cloned()
					.ok_or_else(gone)?;
				app.session
					.open_canvas(hosts::host_of(id), CanvasBlock::new(block.canvas), Where::Beside)
					.ok_or_else(|| CommandError::Failed(String::from("the host is not attached")))?;
				app.render();
				return Ok(Settle::Until { done: ready, then: SETTLE_MS });
			},
			Self::Wait => return Ok(Settle::Until { done: synced, then: SETTLE_MS }),
			_ => {},
		}
		let id = focused(app)?;
		match self {
			Self::New | Self::Second | Self::Wait => {},
			Self::Tool(command) => run(app, id, *command),
			Self::Draw(points) => drag(app, id, points),
			Self::Rect([x, y, w, h]) => {
				run(
					app,
					id,
					Command::Tool(stencil_canvas::editor::Tool::Geo(stencil_canvas::model::Form::Rect)),
				);
				drag(app, id, &[DVec2::new(*x, *y), DVec2::new(x + w, y + h)]);
			},
			Self::Text(at, text) => {
				run(app, id, Command::Tool(stencil_canvas::editor::Tool::Text));
				let now = app.ui.now;
				let editing = CanvasView::edit(app, id, |e, m| {
					e.pointer_down(&pointer(*at, now));
					e.pointer_up(&pointer(*at, now + 16.0));
					let editing = e.editing().is_some();
					if editing {
						e.commit_edit(text, m);
					}
					editing
				});
				if editing != Some(true) {
					return Err(CommandError::Failed(String::from("the click started no text")));
				}
			},
			Self::Key(KeyName::Chord(chord)) => super::run_chord(app, *chord),
			Self::Key(KeyName::Key(_, key)) => {
				CanvasView::edit(app, id, |e, _| {
					e.key_down(key, Modifiers::default());
					e.key_up(key, Modifiers::default());
				});
			},
			Self::SelectAll => run(app, id, Command::SelectAll),
			Self::Look(look) => run(app, id, Command::Look(*look)),
		}
		app.render();
		Ok(Settle::After(SETTLE_MS))
	}
}

/// The focused canvas block.
fn focused(app: &Tern) -> Result<u64, CommandError> {
	super::focused(app)
		.ok_or_else(|| CommandError::Failed(String::from("no canvas block has focus")))
}

/// The error for a focused canvas block whose view went away.
fn gone() -> CommandError {
	CommandError::Failed(String::from("the canvas block has no view"))
}

/// Runs `command` in block `id` (one that changes nothing, a tool already
/// picked, is no error).
fn run(app: &mut Tern, id: u64, command: Command) {
	CanvasView::run(app, id, command);
}

/// A mouse press or move at view point `pos`, time `time`.
fn pointer(pos: DVec2, time: f64) -> Pointer {
	Pointer {
		id: 1,
		device: PointerType::Mouse,
		button: Button::Primary,
		pos,
		pressure: 0.5,
		tilt: [0.0, 0.0],
		mods: Modifiers::default(),
		time,
		clicks: 1,
		primary: true,
		predicted: Vec::new(),
	}
}

/// Presses at `points[0]`, moves through the rest in small steps and lets
/// go at the last, a sample every 8 ms (never resting: no hold-to-snap).
fn drag(app: &mut Tern, id: u64, points: &[DVec2]) {
	let mut time = app.ui.now;
	CanvasView::edit(app, id, |e, _| {
		e.pointer_down(&pointer(points[0], time));
		for pair in points.windows(2) {
			let (a, b) = (pair[0], pair[1]);
			let steps = (a.distance(b) / STEP).ceil().max(1.0) as u32;
			for step in 1..=steps {
				time += 8.0;
				e.pointer_move(&pointer(a.lerp(b, f64::from(step) / f64::from(steps)), time));
			}
		}
		e.pointer_up(&pointer(points[points.len() - 1], time));
	});
}

/// Whether the focused canvas block shows its canvas.
fn ready(app: &Tern) -> bool {
	super::focused(app)
		.and_then(|id| app.stage.canvas(id))
		.is_some_and(|v| v.phase != Phase::Loading)
}

/// Whether every canvas block shows and its host took every edit.
fn synced(app: &Tern) -> bool {
	app.stage
		.canvas_views_ref()
		.all(|v| v.phase != Phase::Loading && v.doc.is_some_and(|d| app.canvases.client.synced(d)))
}

/// Canonical DSL spelling; parses back to the same command.
impl fmt::Display for Script {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::New => write!(f, "canvas new"),
			Self::Second => write!(f, "canvas second"),
			Self::Tool(command) => {
				write!(f, "canvas tool {}", command.id().trim_start_matches("tool_"))
			},
			Self::Draw(points) => {
				write!(f, "canvas draw")?;
				for p in points {
					write!(f, " {},{}", p.x, p.y)?;
				}
				Ok(())
			},
			Self::Rect([x, y, w, h]) => write!(f, "canvas rect {x} {y} {w} {h}"),
			Self::Text(at, text) => write!(f, "canvas text {} {} {text:?}", at.x, at.y),
			Self::Key(KeyName::Chord(chord)) => write!(f, "canvas key {}", chord.id()),
			Self::Key(KeyName::Key(name, _)) => write!(f, "canvas key {name}"),
			Self::SelectAll => write!(f, "canvas select-all"),
			Self::Look(look) => write!(f, "canvas look {}", look_name(*look)),
			Self::Wait => write!(f, "canvas wait"),
		}
	}
}

#[cfg(test)]
mod tests {
	use std::time::{Duration, Instant};

	use serde_json::Value;

	use super::Script;
	use crate::{
		session::Session,
		settings::Settings,
		view::{Tern, canvas::Phase},
	};

	#[test]
	fn world_commands_print_back_as_they_parse() {
		for text in [
			"canvas new",
			"canvas second",
			"canvas tool draw",
			"canvas tool rect",
			"canvas draw 10,20 30.5,40 50,60",
			"canvas rect 10 20 120 80",
			"canvas text 40 50 \"Hello there\"",
			"canvas key undo",
			"canvas key escape",
			"canvas select-all",
			"canvas look sketch",
			"canvas wait",
		] {
			let words: Vec<&str> = text.split(' ').skip(1).collect();
			let script = Script::parse(&words).expect(text);
			assert_eq!(script.to_string(), text);
		}
	}

	/// A window on an ephemeral session (its canvases in a hub of its own).
	fn app() -> Tern {
		let settings = Settings { shell: String::from("/bin/sh"), ..Default::default() };
		let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
		// A window's wake settles this machine without a daemon: its
		// canvases go to a hub in this process.
		app.session.set_wake(std::sync::Arc::new(|| {}));
		app.canvases.set_wake(std::sync::Arc::new(|| {}));
		app.render();
		app
	}

	/// Polls `app` until `done` holds (the in-process hub answers on its
	/// own thread).
	fn until(app: &mut Tern, what: &str, done: impl Fn(&Tern) -> bool) {
		let start = Instant::now();
		loop {
			app.poll();
			app.render();
			if done(app) {
				return;
			}
			assert!(start.elapsed() < Duration::from_secs(10), "timed out waiting for {what}");
			std::thread::sleep(Duration::from_millis(5));
		}
	}

	fn run(app: &mut Tern, line: &str) {
		let words: Vec<&str> = line.split(' ').skip(1).collect();
		Script::parse(&words)
			.expect(line)
			.run(app)
			.unwrap_or_else(|e| panic!("{line}: {e:?}"));
	}

	fn blocks(app: &Tern) -> Vec<Value> {
		super::super::state(app)
			.as_array()
			.cloned()
			.unwrap_or_default()
	}

	#[test]
	fn edits_reach_the_host_and_a_second_block_on_the_canvas_sees_them() {
		let mut app = app();
		run(&mut app, "canvas new");
		until(&mut app, "the canvas to open", |a| {
			a.stage.canvas_views_ref().any(|v| v.phase == Phase::Ready)
		});
		run(&mut app, "canvas tool draw");
		run(&mut app, "canvas draw 20,20 60,40 100,30 140,70");
		run(&mut app, "canvas rect 200 40 120 80");
		let state = &blocks(&app)[0];
		assert_eq!(state["shapes"], 2, "{state}");
		assert_eq!(state["canUndo"], true);
		run(&mut app, "canvas key undo");
		let state = &blocks(&app)[0];
		assert_eq!(state["shapes"], 1, "undo took the rectangle back: {state}");
		assert_eq!(state["canRedo"], true);
		until(&mut app, "the host to take every edit", |a| {
			blocks(a).iter().all(|b| b["synced"] == true)
		});
		// Another block on the same canvas opens what the host holds.
		run(&mut app, "canvas second");
		until(&mut app, "the second block to open", |a| {
			a.stage.canvas_views_ref().count() == 2
				&& a.stage.canvas_views_ref().all(|v| v.phase == Phase::Ready)
		});
		let state = blocks(&app);
		assert_eq!(state.len(), 2);
		assert_eq!(state[0]["canvas"], state[1]["canvas"]);
		for block in &state {
			assert_eq!(block["shapes"], 1, "{block}");
		}
		// An edit in one reaches the other.
		run(&mut app, "canvas rect 40 160 80 60");
		until(&mut app, "the edit to reach the first block", |a| {
			blocks(a).iter().all(|b| b["shapes"] == 2)
		});
	}
}
