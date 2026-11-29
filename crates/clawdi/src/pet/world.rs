//! The pet's world commands.
//!
//! Actions shared by Clawdi's headless scenarios and `tern ctl clawdi`.

use stencil_harness::{CommandError, Settle, scenario::World as WorldCmd};
use stencil_math::{DSize, DVec2};
use stencil_window::{Mode, grammar::Grammar};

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

/// A pet action requested by Tern's control channel.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub enum Control {
	/// Inspect the live pet.
	State,
	/// Move the resting pet's top-left corner to this screen point.
	Move(DVec2),
	/// Move the pet back to its default spot.
	ResetPosition,
	/// Run a shared scenario action.
	Action(World),
}

/// A control request and the reply from the pet's next host sync.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub struct Request {
	/// The action to perform.
	pub command: Control,
	/// An inspection result, command success without data, or an error.
	pub reply:   flume::Sender<Result<Option<serde_json::Value>, String>>,
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
impl Pet {
	/// Applies a Tern control command, indicating whether to report state
	/// after syncing the pet's frame.
	pub(super) fn run_control(
		&mut self,
		command: Control,
		displays: &[stencil_window::Display],
	) -> Result<bool, String> {
		use stencil_math::DRect;

		use super::place;

		self.stamp_now();
		let origin = match command {
			Control::State => return Ok(true),
			Control::Move(at) => Some(at),
			Control::ResetPosition => None,
			Control::Action(action) => {
				action.run(self).map_err(|err| err.to_string())?;
				return Ok(false);
			},
		};
		if self.dragging() {
			return Err(stencil_i18n::tr!("control.dragging").into_owned());
		}
		if displays.is_empty() {
			return Err(stencil_i18n::tr!("control.no_work_area").into_owned());
		}
		let pet_size = self.applied.pet_size;
		let frame = if let Some(at) = origin {
			let size = place::window_size(pet_size);
			let origin = at - place::resting_rect(size, pet_size).origin();
			place::fit_frame(DRect::from_origin_size(origin, size), pet_size, displays)
		} else {
			place::default_frame(pet_size, displays)
		};
		if let Some(restore) = &mut self.restore_frame {
			*restore = frame;
		} else {
			self.request_frame(frame);
		}
		Ok(false)
	}
}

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
	/// Strokes the cat's head for `seconds`: the cursor circles over it.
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
	#[op("shape {name}")]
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
	/// Plays a yawn while the pet is idle (default: 1.5 seconds).
	#[op("yawn [{seconds}]")]
	Yawn(Option<f64>),
	/// Previews a desktop pet reaction, or plays the full reel.
	#[op("demo {preview...}")]
	Demo(Demo),
}

impl WorldCmd for World {
	type App = Pet;

	fn run(&self, pet: &mut Pet) -> Result<Settle<Pet>, CommandError> {
		use stencil_i18n::tr;
		if pet.mode == Mode::Window
			&& matches!(
				self,
				Self::CursorHead | Self::CursorNear | Self::Cursor { .. } | Self::Stroke(_)
			) {
			return Err(failed(
				tr!("control.headless_only", cursor = "cursor", pet = "pet"),
			));
		}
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
						return Err(failed(tr!(
							"control.unknown_ask",
							name = other,
							values = "question|plan|permission",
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
						return Err(failed(tr!(
							"control.unknown_reaction",
							name = other,
							values = "jump|tilt|pop|shake|none",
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
				let head = cat.origin() + DVec2::from(cat.size() * DSize::new(0.40, 0.33));
				pet.mouse = pet.to_screen(head);
			},
			Self::CursorNear => {
				let center = super::tick::center(pet.frame);
				pet.mouse = DVec2::new(center.x - pet.frame.w * 1.5, center.y);
			},
			Self::Cursor { x, y } => pet.mouse = pet.to_screen(DVec2::new(*x, *y)),
			Self::Stroke(seconds) => pet.stroke_until = pet.now + seconds.max(0.0),
			Self::Shake => pet.mouse_shake_detected(),
			Self::Sleep => pet.motion.last_input_at = pet.now - SleepModel::IDLE_TIMEOUT - 1.0,
			Self::Wake => pet.motion.last_input_at = pet.now,
			Self::Skin(name) => {
				let skin = PetSkin::ALL
					.into_iter()
					.find(|skin| skin_key(*skin) == name)
					.ok_or_else(|| {
						failed(tr!(
							"control.unknown_skin",
							name = name.as_str(),
							values = "cat|flower-claude",
						))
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
						.ok_or_else(|| failed(tr!("control.no_preset", id = id.as_str())))?;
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
			Self::Yawn(seconds) => {
				let seconds = seconds.unwrap_or(1.5);
				if !seconds.is_finite() || !(0.1..=10.0).contains(&seconds) {
					return Err(failed(tr!("control.yawn_duration").into_owned()));
				}
				pet.demo.yawn = Some((pet.now, seconds));
			},
			Self::Demo(demo) => {
				if let Demo::Edit { flight, rise } = demo {
					if flight.is_some_and(|n| !(0.1..=10.0).contains(&n)) {
						return Err(failed(tr!("control.edit_flight").into_owned()));
					}
					if rise.is_some_and(|n| !(0.0..=2.0).contains(&n)) {
						return Err(failed(tr!("control.edit_rise").into_owned()));
					}
				}
				pet.demo.reel = None;
				pet.preview(*demo);
			},
		}
		Ok(Settle::NONE)
	}
}

/// A preview of one of the reactions Clawdi normally performs on its own.
#[derive(Clone, Copy, Debug, PartialEq, Grammar)]
pub enum Demo {
	/// Celebrates a completed turn.
	#[op("complete")]
	Complete,
	/// Tilts its head at a question from an agent.
	#[op("ask")]
	Ask,
	/// Pops a badge for a plan awaiting approval.
	#[op("plan")]
	Plan,
	/// Kneads with alternating paws for three seconds while idle.
	#[op("knead")]
	Knead,
	/// Sends a sample edit pill flying, with optional seconds and apex height.
	#[op("edit [flight {flight}] [rise {rise}]")]
	Edit {
		/// Seconds before landing.
		flight: Option<f64>,
		/// Apex height as a fraction of the pet's height.
		rise:   Option<f64>,
	},
	/// Plays complete, ask, plan, knead and edit in order.
	#[op("all")]
	All,
}

/// The previews waiting on the pet's document clock (seconds).
#[derive(Default)]
pub(super) struct Preview {
	/// Index and deadline of the next reel action.
	reel:        Option<(usize, f64)>,
	/// Deadline of a forced knead.
	knead_until: f64,
	/// Start and duration of a yawn.
	yawn:        Option<(f64, f64)>,
}

impl Preview {
	/// The deadline of the next reel action.
	pub(super) fn next_at(&self) -> f64 {
		self.reel.map_or(f64::INFINITY, |(_, at)| at)
	}

	/// Whether a preview is forcing kneading.
	pub(super) fn kneading(&self, now: f64) -> bool {
		now < self.knead_until
	}

	/// Whether the yawn is still running.
	pub(super) fn yawning(&self, now: f64) -> bool {
		self
			.yawn
			.is_some_and(|(start, duration)| now < start + duration)
	}

	/// The mouth opening, quantized alongside the rest of the pose.
	pub(super) fn yawn_amount(&mut self, now: f64) -> u8 {
		let Some((start, duration)) = self.yawn else {
			return 0;
		};
		let progress = (now - start) / duration;
		if progress >= 1.0 {
			self.yawn = None;
			return 0;
		}
		((progress * std::f64::consts::PI).sin() * 16.0).round() as u8
	}
}

impl Pet {
	/// Plays one preview or schedules the reel's first action.
	fn preview(&mut self, demo: Demo) {
		match demo {
			Demo::Complete => self.hear(AgentNews::Finished {
				agent: DEMO_AGENT.to_owned(),
				title: Some("Ship the release".to_owned()),
			}),
			Demo::Ask | Demo::Plan => self.hear(AgentNews::Waiting {
				agent: DEMO_AGENT.to_owned(),
				ask:   if demo == Demo::Ask {
					Ask::Question
				} else {
					Ask::Plan
				},
				title: None,
			}),
			Demo::Knead => self.demo.knead_until = self.now + 3.0,
			Demo::Edit { flight, rise } => {
				self.hear(AgentNews::Edited {
					cwd:   Some(DEMO_CWD.to_owned()),
					edits: vec![FileEdit { path: "pet.rs".to_owned(), added: 12, removed: 3 }],
				});
				if let Some(pop) = self.state.edit_pops.last_mut() {
					pop.flight_time = flight.unwrap_or(pop.flight_time);
					pop.rise = rise.unwrap_or(pop.rise);
				}
			},
			Demo::All => {
				self.preview(Demo::Complete);
				self.demo.reel = Some((1, self.now + 4.5));
			},
		}
	}

	/// Plays the next reel step once the previous one has had time to show.
	pub(super) fn tick_demo(&mut self) {
		const REEL: [Demo; 5] = [Demo::Complete, Demo::Ask, Demo::Plan, Demo::Knead, Demo::Edit {
			flight: None,
			rise:   None,
		}];
		if let Some((step, at)) = self.demo.reel
			&& self.now >= at
		{
			self.demo.reel = (step + 1 < REEL.len()).then_some((step + 1, self.now + 4.5));
			self.preview(REEL[step]);
		}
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
					.map_err(|_| {
						failed(stencil_i18n::tr!(
							"control.bad_file_stat",
							entry = entry,
							syntax = "path:+A:-R",
						))
					})
			};
			let added = count()?;
			let removed = count()?;
			Ok(FileEdit { path, added, removed })
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use stencil_window::{Doc, Shared};

	use super::*;
	use crate::shared::Data;

	fn frame(pet: &mut Pet, seconds: f64) {
		pet.ui.set_time(seconds * 1000.0);
		pet.tick(seconds * 1000.0);
	}

	#[test]
	fn yawn_opens_then_closes_without_leaving_the_eyes_shut() {
		let mut pet = Pet::new(Shared::new(Data::ephemeral()), Mode::Headless);
		World::Yawn(Some(2.0)).run(&mut pet).unwrap();
		frame(&mut pet, 1.0);
		assert_eq!(pet.state.yawn, 16);
		assert!(pet.state.eyes_closed());
		frame(&mut pet, 2.0);
		assert_eq!(pet.state.yawn, 0);
		assert!(!pet.state.eyes_closed());
	}

	#[test]
	fn demo_edit_uses_the_requested_flight_and_expires() {
		let mut pet = Pet::new(Shared::new(Data::ephemeral()), Mode::Headless);
		"demo edit flight 0.5 rise 0.9"
			.parse::<World>()
			.unwrap()
			.run(&mut pet)
			.unwrap();
		assert_eq!(pet.state.edit_pops[0].rise, 0.9);
		frame(&mut pet, 1.2);
		assert_eq!(pet.state.edit_pops.len(), 1);
		frame(&mut pet, 1.3);
		assert!(pet.state.edit_pops.is_empty());
	}
}
