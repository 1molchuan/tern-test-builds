//! The pet's world commands.
//!
//! What headless scenarios (goldens) and the live control channel (`clawdi
//! ctl --control SOCK '…'`) do to the pet beyond the runtime's own input
//! (`move`, `click`, `global-input key|scroll`, …).

use stencil_harness::{CommandError, Settle, scenario::World as WorldCmd};
use stencil_platform::Point;
use stencil_window::grammar::Grammar;

use super::Pet;
use crate::{
	agents::{AgentNews, Ask, FileEdit, reaction::Animation},
	motion::SleepModel,
	pet::menu::skin_key,
	render::PetSkin,
	state::SpeechKind,
};

/// The project the `edited` command's files are in.
const DEMO_CWD: &str = "/Users/demo/clawdi";
/// The agent the news commands speak for.
const DEMO_AGENT: &str = "omp";

/// A world command.
///
/// `working`, `idle`, `finished`, `waiting` and `edited` deliver the news
/// Tern sends of the omp sessions in its panes ([`AgentNews`]).
#[derive(Clone, Debug, PartialEq, Grammar)]
pub enum World {
	/// Sessions working now, by model (`working anthropic/claude-opus-4-5
	/// openai/gpt-5.3-codex -`, `-` for an unknown one).
	#[op("working {models...}")]
	Working(String),
	/// Every session idle.
	#[op("idle")]
	Idle,
	/// A session titled `title` finished its turn.
	#[op("finished {title...}")]
	Finished(String),
	/// A session waits for the user: `question`, `plan` or `permission`.
	#[op("waiting {ask}")]
	Waiting(String),
	/// A session edited `path:+3:-1;path:+0:-2` in the demo project.
	#[op("edited {files}")]
	Edited(String),
	/// Starts a reaction directly: `jump`, `tilt` (ask badge), `pop` (plan
	/// badge), `shake` (error badge) or `none` (ear perk).
	#[op("react {animation}")]
	React(String),
	/// Puts the cursor over the cat's head (headless; a window follows the
	/// real cursor).
	#[op("cursor head")]
	CursorHead,
	/// Puts the cursor in the band near the cat where it gets curious.
	#[op("cursor near")]
	CursorNear,
	/// Puts the cursor at view point `x`, `y`.
	#[op("cursor {x} {y}")]
	Cursor {
		/// Points from the window's left.
		x: f64,
		/// Points from the window's top.
		y: f64,
	},
	/// Strokes the cat's head for `seconds`: the cursor circles over it
	/// (headless).
	#[op("pet {seconds}")]
	Stroke(f64),
	/// A mouse shake: the hunting crouch.
	#[op("shake")]
	Shake,
	/// Dozes off now (as after four idle minutes).
	#[op("sleep")]
	Sleep,
	/// Input wakes the cat (it stretches).
	#[op("wake")]
	Wake,
	/// The character: `cat` or `flower-claude`.
	#[op("skin {name}")]
	Skin(String),
	/// The pet size setting, points (the window resizes; headless sessions
	/// keep their viewport, so pair it with `size W H`).
	#[op("pet-size {size}")]
	PetSize(i64),
	/// Paints the coat with the preset `id` (`brown-tabby`, `calico-cat`, …).
	#[op("preset {id}")]
	Preset(String),
	/// Shows a notice bubble for four seconds.
	#[op("speak {text...}")]
	Speak(String),
	/// Pulls the cat up `up` points (and `side` points sideways), as a drag
	/// does.
	#[op("stretch-pull {up} [{side}]")]
	StretchPull {
		/// Upward pull, points.
		up:   f64,
		/// Sideways motion, points.
		side: Option<f64>,
	},
	/// Lets go of the pull; the cat springs back.
	#[op("stretch-release")]
	StretchRelease,
	/// The scheduled stretch, now.
	#[op("stretch")]
	Stretch,
}

impl WorldCmd for World {
	type App = Pet;

	fn run(&self, pet: &mut Pet) -> Result<Settle<Pet>, CommandError> {
		match self {
			Self::Working(models) => {
				let models = models
					.split_whitespace()
					.map(|model| if model == "-" { "" } else { model }.to_owned())
					.collect();
				pet.hear(AgentNews::Working(models));
			},
			Self::Idle => pet.hear(AgentNews::Working(Vec::new())),
			Self::Finished(title) => pet
				.hear(AgentNews::Finished { agent: DEMO_AGENT.to_owned(), title: Some(title.clone()) }),
			Self::Waiting(ask) => {
				let ask = match ask.as_str() {
					"question" => Ask::Question,
					"plan" => Ask::Plan,
					"permission" => Ask::Permission,
					other => {
						return Err(failed(format!(
							"unknown ask `{other}`: expected question|plan|permission"
						)));
					},
				};
				pet.hear(AgentNews::Waiting { agent: DEMO_AGENT.to_owned(), ask, title: None });
			},
			Self::Edited(spec) => {
				pet.hear(AgentNews::Edited { cwd: Some(DEMO_CWD.to_owned()), edits: files(spec)? });
			},
			Self::React(name) => {
				let animation = match name.as_str() {
					"jump" => Animation::Jump,
					"tilt" => Animation::Tilt,
					"pop" => Animation::Pop,
					"shake" => Animation::Shake,
					"none" => Animation::None,
					other => {
						return Err(failed(format!(
							"unknown reaction `{other}`: expected jump|tilt|pop|shake|none"
						)));
					},
				};
				if animation == Animation::Jump {
					pet.run_jump_sequence();
				} else {
					pet.start_reaction(animation);
				}
			},
			Self::CursorHead => {
				let cat = pet.cat_rect();
				let head = Point { x: cat.x + cat.width * 0.40, y: cat.y + cat.height * 0.33 };
				pet.mouse = pet.to_screen(head);
			},
			Self::CursorNear => {
				let center = super::tick::center(pet.frame);
				pet.mouse = Point { x: center.x - pet.frame.width * 1.5, y: center.y };
			},
			Self::Cursor { x, y } => pet.mouse = pet.to_screen(Point { x: *x, y: *y }),
			Self::Stroke(seconds) => pet.stroke_until = pet.now + seconds.max(0.0),
			Self::Shake => pet.mouse_shake_detected(),
			Self::Sleep => pet.motion.last_input_at = pet.now - SleepModel::IDLE_TIMEOUT - 1.0,
			Self::Wake => pet.motion.last_input_at = pet.now,
			Self::Skin(name) => {
				let skin = PetSkin::ALL
					.into_iter()
					.find(|skin| skin_key(*skin) == name)
					.ok_or_else(|| {
						failed(format!("unknown skin `{name}`: expected cat|flower-claude"))
					})?;
				pet.edit_settings(|s| s.skin = skin);
			},
			Self::PetSize(size) => pet.set_pet_size(*size),
			Self::Preset(id) => {
				let pattern = {
					let data = pet.shared.borrow();
					let preset = data
						.presets()
						.get(id)
						.ok_or_else(|| failed(format!("no preset `{id}`")))?;
					let mut pattern = preset.pattern.clone();
					pattern.selected_preset_id = Some(preset.id.clone());
					pattern
				};
				pet.shared
					.update(|data| data.save_pattern(pattern))
					.map_err(|err| failed(err.to_string()))?;
			},
			Self::Speak(text) => pet.speak(text.clone(), 4.0, SpeechKind::Notice),
			Self::StretchPull { up, side } => pet.stretch_drag(*up, side.unwrap_or(0.0), false),
			Self::StretchRelease => pet.stretch_drag(0.0, 0.0, true),
			Self::Stretch => pet.run_stretch_sequence(),
		}
		Ok(Settle::NONE)
	}
}

/// A failed command.
const fn failed(message: String) -> CommandError {
	CommandError::Failed(message)
}

/// `path:+3:-1;path:+0:-2` as edited files.
fn files(spec: &str) -> Result<Vec<FileEdit>, CommandError> {
	spec
		.split(';')
		.filter(|entry| !entry.is_empty())
		.map(|entry| {
			let mut parts = entry.split(':');
			let path = parts.next().unwrap_or_default().to_owned();
			let mut count = || -> Result<u32, CommandError> {
				parts
					.next()
					.unwrap_or("0")
					.trim_start_matches(['+', '-'])
					.parse()
					.map_err(|_| failed(format!("bad file stat `{entry}`: expected path:+A:-R")))
			};
			let added = count()?;
			let removed = count()?;
			Ok(FileEdit { path, added, removed })
		})
		.collect()
}
