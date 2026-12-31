//! Leaving a session: `session/close`, or `session/delete` for one `OpenCode`
//! would keep though nobody wrote in it. Another pane, or another program,
//! may have opened and used that session since, and `OpenCode` deletes
//! without looking. So it is deleted only when no other pane shows it, a
//! `session/load` replays nothing and `session/list` says it hasn't changed
//! since the chat's last option; anything unsure closes it. One a carried
//! conversation waits for is left open: closing would lose it too, as
//! `OpenCode` drops a session closed with nothing set or sent.

use std::{
	collections::HashMap,
	path::{Path, PathBuf},
	thread,
	time::{Duration, Instant},
};

use flume::{Receiver, TryRecvError};
use jiff::Timestamp;
use serde_json::Value;
use stencil_acp::{Client, Event, RpcError, acp};
use stencil_thread::{Builder, Qos};

use super::{
	App, CLOSE_WAIT, params,
	requests::{Pending, Request},
	session::list_request,
};
use crate::{OpenHook, overlay::Scope, transcript::now_ms};

/// How much of the time to quit goes to finding out whether the session is
/// empty; the rest is for closing it.
const CHECK_WAIT: Duration = CLOSE_WAIT.checked_div(2).expect("not by zero");

/// A session this chat created and sent nothing.
pub(super) struct Unsent {
	/// Its folder.
	cwd:  PathBuf,
	/// When `OpenCode` last answered an option set on it, or was restarted
	/// (Unix ms): it keeps the session on close from then on.
	kept: Option<u64>,
}

/// A left session being checked before it is deleted.
struct Check {
	/// Its folder.
	cwd:   PathBuf,
	/// [`Unsent::kept`].
	kept:  u64,
	/// Whether no other pane shows it, until the daemon said.
	alone: Option<Receiver<bool>>,
	/// Its replay held something.
	used:  bool,
}

/// The sessions this chat may leave empty.
#[derive(Default)]
pub(super) struct Leaving {
	/// Those it created and sent nothing, by id.
	unsent: HashMap<String, Unsent>,
	/// Those it left, being checked.
	checks: HashMap<acp::SessionId, Check>,
}

impl Leaving {
	/// The chat created `id` in `cwd`.
	pub(super) fn created(&mut self, id: &acp::SessionId, cwd: PathBuf) {
		self
			.unsent
			.insert(id.0.to_string(), Unsent { cwd, kept: None });
	}

	/// The chat writes in `id`.
	pub(super) fn wrote(&mut self, id: &str) {
		self.unsent.remove(id);
	}

	/// The agent has no session `id` any more. Whether nothing was said in
	/// it: the chat created it and never wrote in it.
	pub(super) fn lost(&mut self, id: &str) -> bool {
		self.unsent.remove(id).is_some()
	}

	/// An option of `id` was set (or is about to be).
	pub(super) fn touched(&mut self, id: &str) {
		if let Some(unsent) = self.unsent.get_mut(id) {
			unsent.kept = Some(now_ms());
		}
	}

	/// The agent restarts: it keeps every session of its last run, and
	/// answers no check.
	pub(super) fn restarted(&mut self) {
		self.checks.clear();
		for unsent in self.unsent.values_mut() {
			unsent.kept = Some(now_ms());
		}
	}
}

/// Whether `update`, replayed by a load, is part of a conversation rather
/// than the session's state.
const fn converses(update: &acp::SessionUpdate) -> bool {
	!matches!(
		update,
		acp::SessionUpdate::AvailableCommandsUpdate(_)
			| acp::SessionUpdate::ConfigOptionUpdate(_)
			| acp::SessionUpdate::CurrentModeUpdate(_)
			| acp::SessionUpdate::SessionInfoUpdate(_)
			| acp::SessionUpdate::UsageUpdate(_)
	)
}

/// Whether the `session/list` answer `listed` has `id` unchanged since `kept`.
fn unchanged(listed: Value, id: &acp::SessionId, kept: u64) -> bool {
	serde_json::from_value::<acp::ListSessionsResponse>(listed)
		.ok()
		.and_then(|r| r.sessions.into_iter().find(|s| s.session_id == *id))
		.and_then(|s| s.updated_at?.parse::<Timestamp>().ok())
		.and_then(|at| u64::try_from(at.as_millisecond()).ok())
		.is_some_and(|at| at <= kept)
}

/// Asks on a thread whether no other pane shows `agent`'s session `id`,
/// calling `wake` once it is known. The channel closes without an answer
/// when nobody can say.
fn alone(
	find: OpenHook,
	agent: String,
	id: acp::SessionId,
	wake: impl FnOnce() + Send + 'static,
) -> Option<Receiver<bool>> {
	let (tx, rx) = flume::bounded(1);
	Builder::new("acp-alone", Qos::User)
		.spawn(move || {
			if let Some(open) = find() {
				let shown = |s: &crate::OpenSession| !s.here && s.agent == agent && *s.session == *id.0;
				let _ = tx.send(!open.iter().any(shown));
			}
			drop(tx);
			wake();
		})
		.inspect_err(|error| tracing::warn!(%error, "cannot ask for the open sessions"))
		.ok()?;
	Some(rx)
}

fn load(id: &acp::SessionId, cwd: &Path) -> Value {
	params(&acp::LoadSessionRequest::new(id.clone(), cwd))
}

fn list(cwd: &Path) -> Value {
	params(&list_request(cwd, Scope::Here, None))
}

/// Sends a request and waits for its result until `deadline`, passing what
/// the agent says meanwhile to `hear`.
fn ask(
	client: &mut Client,
	method: &str,
	params: &Value,
	deadline: Instant,
	mut hear: impl FnMut(&acp::SessionNotification),
) -> Option<Result<Value, RpcError>> {
	let id = client.request(method, params);
	while Instant::now() < deadline {
		for event in client.poll() {
			match event {
				Event::Answer { id: answered, result } if answered == id => return Some(result),
				Event::Update(note) => hear(&note),
				Event::Closed { .. } => return None,
				_ => {},
			}
		}
		thread::sleep(Duration::from_millis(10));
	}
	None
}

impl App {
	/// Leaves `session`, replaced by another: closed when the agent supports
	/// it, or checked first when it may be deleted. Nothing happens to one a
	/// carried conversation [waits](Self::is_awaited) for.
	pub(super) fn close_session(&mut self, session: acp::SessionId) {
		if self.is_awaited(&session) {
			return;
		}
		let Some((unsent, kept, find)) = self.maybe_empty(&session) else {
			self.send_close(&session);
			return;
		};
		let wake = self.wake();
		let agent = self.launch.agent.id.clone();
		let alone = alone(find, agent, session.clone(), move || wake.wake());
		if alone.is_none() {
			self.send_close(&session);
			return;
		}
		let check = Check { cwd: unsent.cwd, kept, alone, used: false };
		self.session.leaving.checks.insert(session, check);
	}

	/// Whether a conversation carried here waits for `session`: the agent
	/// thinks it empty, but it is where the text is found again.
	fn is_awaited(&self, session: &acp::SessionId) -> bool {
		crate::carry::waits(&self.launch.state_dir, &self.launch.agent.id, &session.0)
	}

	/// `session`, when `OpenCode` keeps it though this chat sent it nothing
	/// and whether it is empty can be found out.
	fn maybe_empty(&mut self, session: &acp::SessionId) -> Option<(Unsent, u64, OpenHook)> {
		let checks = self.is_open_code()
			&& self.agent.can_delete()
			&& self.agent.caps().is_some_and(|c| c.load_session);
		let unsent = self.session.leaving.unsent.remove(&*session.0)?;
		let kept = unsent.kept?;
		let find = self.launch.open_sessions.clone()?;
		checks.then_some((unsent, kept, find))
	}

	/// The agent answered an option set on the open session. One answered
	/// after the chat left keeps the time it was sent, so that session only
	/// closes.
	pub(super) fn option_set(&mut self) {
		if let Some(id) = &self.session.id {
			self.session.leaving.touched(&id.0);
		}
	}

	/// `session/close` of `session`, when the agent supports it.
	pub(super) fn send_close(&mut self, session: &acp::SessionId) {
		if self.agent.can_close() {
			let request = acp::CloseSessionRequest::new(session.clone());
			self.request(acp::AGENT_METHOD_NAMES.session_close, &request, Pending::Close);
		}
	}

	/// Goes on with the sessions left once the daemon said who shows them.
	pub(super) fn drain_leaving(&mut self) {
		let mut known = Vec::new();
		for (id, check) in &mut self.session.leaving.checks {
			let alone = match check.alone.as_ref().map(Receiver::try_recv) {
				Some(Ok(alone)) => alone,
				Some(Err(TryRecvError::Disconnected)) => false,
				Some(Err(TryRecvError::Empty)) | None => continue,
			};
			check.alone = None;
			known.push((id.clone(), alone.then(|| load(id, &check.cwd))));
		}
		for (id, load) in known {
			match load {
				Some(params) if !self.reopened(&id) => self.send(Request {
					what: Pending::Replay(id),
					method: acp::AGENT_METHOD_NAMES.session_load,
					params,
				}),
				_ => self.end_check(&id, false),
			}
		}
	}

	/// Whether the chat went back to `id`.
	fn reopened(&self, id: &acp::SessionId) -> bool {
		self.session.id.as_ref() == Some(id) || self.session.opening.as_ref() == Some(id)
	}

	/// Whether `note` belongs to a session being checked, not to the chat.
	pub(super) fn leaving_update(&mut self, note: &acp::SessionNotification) -> bool {
		if self.reopened(&note.session_id) {
			return false;
		}
		let Some(check) = self.session.leaving.checks.get_mut(&note.session_id) else {
			return false;
		};
		check.used |= converses(&note.update);
		true
	}

	/// The left session `id` was replayed.
	pub(super) fn replayed(&mut self, id: acp::SessionId) {
		match self.session.leaving.checks.get(&id) {
			Some(check) if !check.used && !self.reopened(&id) => {
				let params = list(&check.cwd);
				self.send(Request {
					what: Pending::Unchanged(id),
					method: acp::AGENT_METHOD_NAMES.session_list,
					params,
				});
			},
			_ => self.end_check(&id, false),
		}
	}

	/// `session/list` answered `listed` about the left session `id`.
	pub(super) fn relisted(&mut self, id: &acp::SessionId, listed: Value) {
		let checks = &self.session.leaving.checks;
		let empty = checks
			.get(id)
			.is_some_and(|check| !check.used && unchanged(listed, id, check.kept));
		self.end_check(id, empty);
	}

	/// Deletes the left session `id` when it is `empty`, else closes it;
	/// neither when the chat went back to it.
	pub(super) fn end_check(&mut self, id: &acp::SessionId, empty: bool) {
		if self.session.leaving.checks.remove(id).is_none() || self.reopened(id) {
			return;
		}
		if empty {
			let request = acp::DeleteSessionRequest::new(id.clone());
			self.request(acp::AGENT_METHOD_NAMES.session_delete, &request, Pending::Close);
		} else {
			self.send_close(id);
		}
	}

	/// Leaves the open session as the chat quits, waiting for `client`'s
	/// answers up to [`CLOSE_WAIT`].
	pub(super) fn leave_open(&mut self, client: &mut Client) {
		let Some(id) = self.session.id.clone().filter(|id| !self.is_awaited(id)) else {
			return;
		};
		let start = Instant::now();
		let empty = self.maybe_empty(&id).is_some_and(|(unsent, kept, find)| {
			let agent = self.launch.agent.id.clone();
			surely_empty(client, &id, &unsent.cwd, kept, start + CHECK_WAIT, || {
				alone(find, agent, id.clone(), || {})
			})
		});
		let methods = acp::AGENT_METHOD_NAMES;
		let (method, params) = if empty {
			(methods.session_delete, params(&acp::DeleteSessionRequest::new(id)))
		} else if self.agent.can_close() {
			(methods.session_close, params(&acp::CloseSessionRequest::new(id)))
		} else {
			return;
		};
		let _ = ask(client, method, &params, start + CLOSE_WAIT, |_| {});
	}
}

/// Whether `OpenCode`'s session `id`, whose last option was set at `kept`, is
/// known to be empty by `deadline`.
fn surely_empty(
	client: &mut Client,
	id: &acp::SessionId,
	cwd: &Path,
	kept: u64,
	deadline: Instant,
	alone: impl FnOnce() -> Option<Receiver<bool>>,
) -> bool {
	let alone = alone().is_some_and(|rx| rx.recv_deadline(deadline) == Ok(true));
	if !alone {
		return false;
	}
	let methods = acp::AGENT_METHOD_NAMES;
	let mut used = false;
	let replay = ask(client, methods.session_load, &load(id, cwd), deadline, |note| {
		used |= note.session_id == *id && converses(&note.update);
	});
	if used || !matches!(replay, Some(Ok(_))) {
		return false;
	}
	let listed = ask(client, methods.session_list, &list(cwd), deadline, |_| {});
	listed
		.and_then(Result::ok)
		.is_some_and(|listed| unchanged(listed, id, kept))
}
