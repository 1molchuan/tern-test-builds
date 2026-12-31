//! Signing in: the sign-in sheet, and terminal sign-ins run with the
//! pane.

use std::process::Command;

use stencil_acp::{RpcError, acp, ext};
use tern_sdk::SurfaceOptions;

use super::{App, SURFACE, Ui, session::Wanted};
use crate::{
	Start,
	model::Tone,
	overlays::auth::{self, Auth, Method},
	transcript::now_ms,
	view::Main,
};

/// What Goose answers `session/new` with (`-32603`) before a provider is
/// configured.
const GOOSE_UNCONFIGURED: &str = "Failed to resolve provider";

/// What a refused session request or prompt asks of the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AuthNeed {
	/// Nothing: it's an ordinary failure.
	None,
	/// A sign-in (`-32000`).
	SignIn,
	/// Goose's provider setup (`-32603 "Failed to resolve provider"`).
	Configure,
}

/// What error `err` on a session request or a prompt asks for.
pub(super) fn auth_need(err: &RpcError) -> AuthNeed {
	match err.code {
		RpcError::AUTH_REQUIRED => AuthNeed::SignIn,
		RpcError::INTERNAL if err.message.contains(GOOSE_UNCONFIGURED) => AuthNeed::Configure,
		_ => AuthNeed::None,
	}
}

/// `carried` (a refusal's `error.data.authMethods`) added to `methods`,
/// skipping the ids already listed.
pub(super) fn merge_methods(methods: &mut Vec<acp::AuthMethod>, carried: Vec<acp::AuthMethod>) {
	for method in carried {
		if !methods.iter().any(|m| m.id() == method.id()) {
			methods.push(method);
		}
	}
}

impl App {
	/// Opens the sign-in sheet.
	pub(super) fn open_auth(&mut self) {
		self.agent.failure = None;
		let sheet = Auth::new(&self.launch.agent.name, self.sign_in.auth.clone());
		self.overlays.open(sheet);
	}

	/// Opens the sign-in sheet for refusal `err`: the agent's message under
	/// the head, the auth methods its `data` carries (Kimi, Qwen) added, and
	/// for Goose's missing provider, an entry to run `goose configure`.
	pub(super) fn open_auth_for(&mut self, err: &RpcError, need: AuthNeed) {
		self.agent.failure = None;
		let carried = ext::error_auth_methods(err.data.as_ref());
		if !carried.is_empty() {
			merge_methods(&mut self.sign_in.methods, carried);
			self.sign_in.auth = auth::entries(&self.sign_in.methods, self.agent.spec.as_ref());
		}
		let mut sheet = Auth::new(&self.launch.agent.name, self.sign_in.auth.clone());
		if !err.message.trim().is_empty() {
			sheet = sheet.reason(err.message.as_str());
		}
		if need == AuthNeed::Configure {
			sheet = sheet.configure(
				stencil_i18n::tr!("app_sign_in.run_goose_configure").into_owned(),
				self.agent.goose_configure(),
			);
		}
		self.overlays.raise(sheet);
	}

	/// A steer was refused with `err` for want of a sign-in: the turn keeps
	/// it as it is, the sign-in sheet opens once the turn settles, and
	/// queued prompts wait until signed in. The steer isn't sent again.
	pub(super) fn owe_sign_in(&mut self, err: RpcError) {
		self.sign_in.owed = true;
		self.sign_in.offer = Some(err);
	}

	/// Signed in: the refused request or prompt goes again, then the queue.
	/// The limits so far may be another account's, so they are asked again.
	pub(super) fn signed_in(&mut self, ui: &mut Ui) {
		self.drop_quota();
		if self.is_open_code() {
			if self.prompts.turn.is_some() {
				self.sign_in.restart = true;
			} else {
				self.restart_agent();
			}
			return;
		}
		self.agent.failure = None;
		self.sign_in.signed_out = false;
		self.sign_in.owed = false;
		self.sign_in.offer = None;
		if let Some(request) = self.sign_in.retry.take() {
			self.send(request);
		}
		self.refresh_quota();
		if let Some(prompt) = self.sign_in.resend.take() {
			self.prompts.queue.insert(0, prompt);
		}
		self.drain_queue(ui);
	}

	/// The agent starts anew and the session reopens, then the refused prompt
	/// and the queue go: `OpenCode` signs in through a process of its own, and
	/// the running one goes on with the accounts and models it started with;
	/// `/restart` has any agent read its settings, skills and tools again.
	pub(super) fn restart_agent(&mut self) {
		let Some(client) = self.agent.client.take() else {
			return;
		};
		let wanted = self.wanted();
		self.sides_gone();
		self.errands_gone();
		self.requests.clear(&mut self.overlays);
		client.shutdown();
		self.recover();
		self.transcript.agent_gone(now_ms());
		self.status.let_go();
		self.sign_in.signed_out = false;
		self.sign_in.owed = false;
		self.sign_in.offer = None;
		self.sign_in.retry = None;
		self.session.leaving.restarted();
		if self.session.id.is_some() {
			self.session.wanted = wanted;
		} else {
			// No session to come back to first.
			match wanted {
				Some(Wanted::New) => self.launch.start = Start::New,
				Some(Wanted::Stored(id, ..)) => self.launch.start = Start::Resume(id.0.to_string()),
				None => {},
			}
		}
		self.restart();
	}

	/// Gives the pane to a program for as long as `run` takes: TSP closes,
	/// then reconnects. What it returned; `None` when TSP can't come back.
	pub(super) fn step_aside<T>(&mut self, mut ui: Ui, run: impl FnOnce() -> T) -> Option<(Ui, T)> {
		// Its surface ends with the connection.
		self.close_git(&mut ui);
		let off = self.draft.paste.stop();
		ui.raw(&off);
		if let Err(err) = ui.tern.close() {
			tracing::warn!(%err, "closing TSP for another program failed");
		}
		let ran = run();
		let surface = SurfaceOptions::inline()
			.id(SURFACE)
			.role("omp.session")
			.title(self.launch.agent.name.as_str())
			.adopt(true);
		let mut ui = match Ui::connect(self.tsp.options.clone(), surface) {
			Ok(Some(ui)) => ui,
			Ok(None) => return None,
			Err(err) => {
				tracing::warn!(%err, "reconnecting to Tern failed");
				return None;
			},
		};
		self.tsp.waker.set(ui.tsp_wake());
		let on = self.draft.paste.start();
		ui.raw(&on);
		if let Some((bytes, id)) = &mut self.screen.logo
			&& let Ok(blob) = ui
				.tern
				.blob(bytes.clone(), Some(stencil_filetype::mime::IMAGE_SVG_XML))
		{
			*id = blob;
		}
		self.screen.main = Main::new();
		self.screen.dirty = true;
		Some((ui, ran))
	}

	/// Runs a terminal sign-in with the pane: TSP closes, the program runs
	/// in the foreground, then TSP reconnects and the refused request goes
	/// again. `None` when TSP can't come back.
	pub(super) fn sign_in_here(&mut self, ui: Ui, method: Method) -> Option<Ui> {
		let Method::Terminal { program, args, env } = method else {
			return Some(ui);
		};
		let cwd = self.launch.cwd.clone();
		let (mut ui, status) = self.step_aside(ui, || {
			Command::new(&program)
				.args(&args)
				.envs(env)
				.current_dir(cwd)
				.status()
		})?;
		match status {
			Ok(s) if s.success() => self.signed_in(&mut ui),
			Ok(s) => {
				self.transcript.notice(
					Tone::Warning,
					stencil_i18n::tr!(
						"app_sign_in.program_exited",
						program = program.display().to_string(),
						status = s.to_string()
					),
				);
				self.signed_in(&mut ui);
			},
			Err(err) => {
				let why = stencil_i18n::tr!(
					"app_sign_in.run_failed",
					program = program.display().to_string(),
					error = err.to_string()
				);
				// The sheet closed for it, and nothing else asks again: the
				// refused prompt goes with the next one sent.
				if let Some(refused) = self.sign_in.resend.take() {
					self.prompts.queue.insert(0, refused);
				}
				self.agent.failure = Some(why.clone());
				self.transcript.notice(Tone::Error, why);
			},
		}
		Some(ui)
	}
}
