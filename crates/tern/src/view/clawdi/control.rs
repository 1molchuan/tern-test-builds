//! `tern ctl clawdi`: lifecycle commands run on Tern's window, and other
//! requests are answered by the pet's own window.

use flume::{Receiver, TryRecvError};
use serde_json::{Value, json};
use stencil_clawdi::pet::{
	World,
	world::{Control, Request},
};
use stencil_i18n::tr;
use stencil_math::DVec2;
use stencil_window::{
	Driver, Extension,
	grammar::{CommandSet, Grammar, Token},
};

use super::{PET, Tern, bring_out, close};

/// Clawdi's control commands (owned by Tern, not by the targeted window).
#[derive(Debug, Grammar)]
enum Command {
	/// Lists the desktop pet commands.
	#[op("clawdi help")]
	Help,
	/// Shows Clawdi and keeps it enabled.
	#[op("clawdi show")]
	Show,
	/// Hides Clawdi and keeps it disabled.
	#[op("clawdi hide")]
	Hide,
	/// Reports visibility, position, shape and behavior.
	#[op("clawdi state")]
	State,
	/// Moves the top-left of the resting pet to screen coordinates (y down).
	#[op("clawdi move {x} {y}")]
	Move { x: f64, y: f64 },
	/// Moves the pet to its default spot on the primary display.
	#[op("clawdi reset-position")]
	ResetPosition,
	/// Sets the pet size in points (20–400).
	#[op("clawdi size {points}")]
	Size(i64),
	/// Changes the pet's shape or plays an action or a demo.
	#[op("clawdi {action...}")]
	Action(World),
}

/// Tern's desktop pet control set.
#[derive(Default)]
pub struct Commands {
	/// The reply from Clawdi's window, if a command is waiting for one.
	pending: Option<Receiver<Result<Option<Value>, String>>>,
}

impl<D: 'static> Extension<D> for Commands {
	fn commands(&self) -> Option<CommandSet> {
		Some(CommandSet::new("clawdi", Command::FORMS))
	}

	fn command(
		&mut self,
		driver: &mut dyn Driver,
		_line: &str,
		words: &[Token],
	) -> Result<Option<Value>, String> {
		self.pending = None;
		let command = Command::from_tokens(words)
			.ok_or_else(|| tr!("widgets.clawdi_control.expected_a_clawdi_command").into_owned())??;
		if matches!(command, Command::Help) {
			return Ok(Some(json!({"commands": Command::usage().map(|form| json!({
				"syntax": form.to_string(), "description": form.help(),
			})).collect::<Vec<_>>() })));
		}
		let mut synced = driver.synced();
		let host = synced.host.ok_or_else(|| {
			tr!("widgets.clawdi_control.clawdi_requires_a_desktop_tern_window").into_owned()
		})?;
		let app = synced
			.doc
			.any()
			.downcast_mut::<Tern>()
			.ok_or_else(|| tr!("widgets.clawdi_control.not_a_tern_window").into_owned())?;
		let command = match command {
			Command::Help => unreachable!(),
			Command::Show | Command::Hide => {
				let visible = matches!(command, Command::Show);
				if visible {
					if !super::is_open() {
						bring_out(app, host)?;
					}
				} else {
					close();
				}
				app.session.set_clawdi(visible);
				app.desktop.clawdi.setting = Some(visible);
				PET.with_borrow_mut(|p| {
					p.hidden.set(false);
					p.wanted = Some(visible);
				});
				super::super::windows::wake_all();
				return Ok(Some(json!({"visible": visible})));
			},
			Command::State if !super::is_open() => return Ok(Some(json!({"visible": false}))),
			Command::State => Control::State,
			Command::Move { x, y } => {
				let at = DVec2::new(x, y);
				if !at.is_finite() {
					return Err(
						tr!("widgets.clawdi_control.clawdi_coordinates_must_be_finite").into_owned(),
					);
				}
				Control::Move(at)
			},
			Command::ResetPosition => Control::ResetPosition,
			Command::Size(points) => Control::Action(World::PetSize(points)),
			Command::Action(action) => Control::Action(action),
		};
		let (reply, pending) = flume::bounded(1);
		PET.with_borrow(|pet| {
			let out = pet
				.out
				.as_ref()
				.filter(|out| out.window.is_open())
				.ok_or_else(|| {
					tr!("widgets.clawdi_control.clawdi_is_hidden_run_tern_ctl_clawdi_show_first")
						.into_owned()
				})?;
			out.controls
				.send(Request { command, reply })
				.map_err(|_| tr!("widgets.clawdi_control.clawdi_closed").into_owned())?;
			out.window.proxy().wake();
			Ok::<_, String>(())
		})?;
		self.pending = Some(pending);
		Ok(None)
	}

	fn awaits(&self) -> bool {
		self.pending.is_some()
	}

	fn reply(&mut self, _driver: &mut dyn Driver) -> Option<Result<Option<Value>, String>> {
		let result = match self.pending.as_ref()?.try_recv() {
			Ok(reply) => reply.map(|value| {
				value.map(|mut value| {
					value["visible"] = Value::Bool(true);
					value
				})
			}),
			Err(TryRecvError::Empty) => return None,
			Err(TryRecvError::Disconnected) => {
				Err(tr!("widgets.clawdi_control.clawdi_closed_before_replying").into_owned())
			},
		};
		self.pending = None;
		Some(result)
	}
}
