//! The agent's own version: looked for a newer one of once a day as a chat
//! starts, and when the user asks in `/settings`.
//!
//! The updater runs on a thread while the agent goes on in the version it
//! started with; `/restart` or the next chat has the new one.

use std::{ffi::OsStr, time::Duration};

use flume::{Receiver, TryRecvError};
use stencil_acp::{
	catalog::{Agent, Source},
	config, news, update,
};
use stencil_os::user::Env;
use stencil_thread::{Builder, Qos};

use super::App;
use crate::overlays::settings::{self, Update, Updater};

/// How long the word of a finished update stays: nobody asked for it, so it
/// may take a while to be noticed.
const STAY: Duration = Duration::from_secs(8);

/// What the thread found.
enum Found {
	/// The version installed, and who updates it.
	Version(Option<String>, Option<Updater>),
	/// The day's update runs.
	Started,
	/// An update ended: the new version, if there was one.
	Ended(Result<Option<String>, String>),
}

/// The agent's version and its update.
#[derive(Default)]
pub(super) struct Updates {
	/// What `/settings` shows.
	pub(super) state: Update,
	/// What a thread finds.
	found:            Option<Receiver<Found>>,
	/// The day's look was made or skipped: there is one per chat.
	checked:          bool,
	/// The user asked for the update that runs.
	asked:            bool,
}

#[cfg(test)]
impl Updates {
	/// Whether no thread is at it.
	pub(super) const fn settled(&self) -> bool {
		self.found.is_none()
	}
}

/// The version of `agent` installed, and who updates it.
fn version(agent: &Agent, path: &OsStr) -> Found {
	let by = update::updater(agent, path).map(|updater| match updater.packages {
		Some(name) => Updater::Packages(name),
		None => Updater::Own,
	});
	Found::Version(news::installed(agent, "").map(|version| version.to_string()), by)
}

impl App {
	/// Runs `look` on a thread, which sends what it finds.
	fn look(&mut self, look: impl FnOnce(&dyn Fn(Found)) + Send + 'static) {
		let (tx, rx) = flume::unbounded();
		let wake = self.wake();
		let spawned = Builder::new("acp-update", Qos::Utility).spawn(move || {
			look(&|found| {
				let _ = tx.send(found);
				wake.wake();
			});
		});
		match spawned {
			Ok(_) => self.updates.found = Some(rx),
			Err(error) => tracing::warn!(%error, "cannot look at the agent's version"),
		}
	}

	/// Reads the version installed, for `/settings`.
	pub(super) fn look_version(&mut self) {
		if self.updates.found.is_some() || self.launch.agent.source != Source::BuiltIn {
			return;
		}
		self.updates.state.ended = None;
		let (agent, path) = (self.launch.agent.clone(), self.launch.path.clone());
		self.look(move |tell| tell(version(&agent, &path)));
	}

	/// Has the agent update itself, once per chat, unless nobody asked for it
	/// yet today or the user turned that off here or in the agent.
	pub(super) fn check_update(&mut self) {
		if std::mem::replace(&mut self.updates.checked, true)
			|| !self.launch.auto_update
			|| self.updates.found.is_some()
		{
			return;
		}
		let agent = self.launch.agent.clone();
		let (dirs, path, cwd) =
			(self.launch.dirs.clone(), self.launch.path.clone(), self.launch.cwd.clone());
		self.look(move |tell| {
			let env = Env::current();
			let Some(updater) = update::updater(&agent, &path).filter(update::Updater::unasked) else {
				return;
			};
			let settings: Vec<_> = config::files(&agent.id, &cwd, env)
				.iter()
				.map(|file| file.read())
				.collect();
			// A file that can't be read may say no.
			if !update::due(&agent.id, &dirs)
				|| settings.iter().any(|(_, error)| error.is_some())
				|| update::opted_out(
					&agent.id,
					&settings.into_iter().map(|s| s.0).collect::<Vec<_>>(),
					env,
				)
				.is_some()
			{
				return;
			}
			tell(version(&agent, &path));
			tell(Found::Started);
			match update::run(&agent, &updater, &dirs, &path) {
				Ok(updated) => tell(Found::Ended(Ok(updated.version().map(ToString::to_string)))),
				Err(error) => tracing::info!(agent = %agent.id, %error, "the agent wasn't updated"),
			}
		});
	}

	/// Updates the agent as the user asked.
	pub(super) fn update_agent(&mut self) {
		if self.updates.state.running {
			return;
		}
		let agent = self.launch.agent.clone();
		let (dirs, path) = (self.launch.dirs.clone(), self.launch.path.clone());
		self.updates.state.running = true;
		self.updates.state.ended = None;
		self.updates.asked = true;
		self.screen.dirty = true;
		self.look(move |tell| {
			let ended = update::updater(&agent, &path)
				.ok_or_else(|| update::UpdateError::Unsupported(agent.name.clone()))
				.and_then(|updater| update::run(&agent, &updater, &dirs, &path))
				.map(|updated| updated.version().map(ToString::to_string))
				.map_err(|error| error.to_string());
			tell(Found::Ended(ended));
		});
	}

	/// Takes what the thread found.
	pub(super) fn drain_updates(&mut self) {
		while let Some(found) = self.updates.found.as_ref().map(Receiver::try_recv) {
			let state = &mut self.updates.state;
			match found {
				Ok(Found::Version(version, by)) => {
					state.version = version;
					state.by = by;
				},
				Ok(Found::Started) => state.running = true,
				Ok(Found::Ended(ended)) => {
					if let Ok(Some(version)) = &ended {
						state.version = Some(version.clone());
						// The open settings say it themselves.
						if !self.overlays.contains(settings::KEY) {
							let text = stencil_i18n::tr!(
								"settings.updated_agent",
								agent = self.launch.agent.name.as_str(),
								version = version.as_str()
							);
							self.hint_for(text, STAY);
						}
					}
					if self.updates.asked {
						self.updates.state.ended = Some(ended);
					}
				},
				Err(TryRecvError::Disconnected) => {
					self.updates.found = None;
					self.updates.asked = false;
					self.updates.state.running = false;
				},
				Err(TryRecvError::Empty) => return,
			}
			self.screen.dirty = true;
		}
	}
}
