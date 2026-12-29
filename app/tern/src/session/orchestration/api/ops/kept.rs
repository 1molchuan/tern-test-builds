//! What a task's chat said, kept as its turn ends and as the task is archived
//! and its chat closed: `tern agents read` still tells it while the chat
//! sleeps or is gone, and a link to an archived one opens the conversation
//! again.
//!
//! The window that works for its parent writes it down on its own machine, a
//! file a task in `agent-archive` of Tern's state folder, readable by the user
//! alone; the ledger never holds a reply. The oldest go once there are
//! [`FILES`].

use std::{
	fs,
	path::{Path, PathBuf},
};

use stencil_thread::{Qos, blocking};

use super::*;

/// How many tasks are kept: a ledger's own, and as many archived ones.
const FILES: usize = 400;
/// How many the window remembers itself: a file may still be on its way.
const RECENT: usize = 32;

/// A task and its conversation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Kept {
	/// The task as it ended.
	pub task:    Task,
	/// The address of the machine whose ledger had it; empty for this one.
	pub home:    String,
	/// The address of the machine it ran on; empty for this one.
	pub at:      String,
	/// The session its agent keeps the conversation as (`<agent>:<session>`,
	/// or omp's file).
	#[serde(default)]
	pub session: Option<String>,
	/// The folder its chat worked in, where its agent finds that session.
	#[serde(default)]
	pub cwd:     PathBuf,
	/// Its user opened the chat, not Tern for the task ([`Record::users`]).
	#[serde(default)]
	pub users:   bool,
	/// What was said and done, oldest first.
	pub turns:   Vec<ChatTurn>,
}

impl Kept {
	/// `task` of `host`'s ledger, shown as `view`, before its chat closes.
	pub(super) fn of(session: &Session, host: HostId, task: &Record, view: &Task) -> Self {
		let pane = session.task_pane(host, task);
		let shown = pane.filter(|pane| agents::own_transcript(pane).is_some());
		// Asleep, or a subagent's conversation in its place: what it said is as
		// it was before.
		let before = shown
			.is_none()
			.then(|| of_task(session, task))
			.flatten()
			.map_or_default(|kept| kept.turns);
		let turns = shown.map_or(before, |pane| page(agents::turns(pane), Some(1), None).0);
		let kept = Self::nothing_of(session, host, task, view);
		Self {
			session: pane
				.and_then(Pane::chat_session)
				.map(|session| session.text().to_owned()),
			cwd: pane.map_or_else(|| task.cwd.clone(), |pane| pane.dir.path.clone()),
			turns,
			..kept
		}
	}

	/// `task` of `host`'s ledger, shown as `view`, and nothing its chat said.
	fn nothing_of(session: &Session, host: HostId, task: &Record, view: &Task) -> Self {
		let at = session.node_host(host, &task.node).unwrap_or(LOCAL);
		Self {
			task:    view.clone(),
			home:    address(session, host),
			at:      address(session, at),
			session: None,
			cwd:     task.cwd.clone(),
			users:   task.users || !task.launch,
			turns:   Vec::new(),
		}
	}

	/// `task` of `host`'s ledger whose chat, session `open` (and its folder),
	/// was closed in the middle of its first turn: it can be opened again.
	pub(in crate::session::orchestration) fn closed(
		session: &Session,
		host: HostId,
		task: &Record,
		open: &(String, PathBuf),
	) -> Option<Self> {
		let new = session.task_pane(host, task).is_none() && of_task(session, task).is_none();
		let view = session.task_view(host, task);
		new.then(|| Self {
			session: Some(open.0.clone()),
			cwd: open.1.clone(),
			..Self::nothing_of(session, host, task, &view)
		})
	}

	/// `task` of `host`'s ledger as its turn ended, if its chat shows it.
	pub(in crate::session::orchestration) fn of_turn(
		session: &Session,
		host: HostId,
		task: &Record,
	) -> Option<Self> {
		let shown = session
			.task_pane(host, task)
			.is_some_and(|pane| agents::own_transcript(pane).is_some());
		shown.then(|| Self::of(session, host, task, &session.task_view(host, task)))
	}

	/// Remembers it, and writes it down unless nothing of the window is kept.
	pub(in crate::session::orchestration) fn save(self, session: &mut Session) {
		// They name its file, and another machine may have made them up.
		let plain = |key: &str| {
			key.chars()
				.all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
		};
		let empty = self.turns.is_empty() && self.session.is_none();
		if empty || !plain(&self.task.id) || !plain(self.task.chat.as_str()) {
			return;
		}
		if !session.ephemeral
			&& let Some(dir) = folder()
		{
			let kept = self.clone();
			if let Err(error) = blocking::run(Qos::Utility, move || kept.write(&dir)) {
				tracing::warn!(%error, "cannot keep an archived task's conversation");
			}
		}
		session
			.tasks
			.kept
			.retain(|kept| kept.task.id != self.task.id);
		session.tasks.kept.push(self);
		let over = session.tasks.kept.len().saturating_sub(RECENT);
		session.tasks.kept.drain(..over);
	}

	fn write(&self, dir: &Path) {
		let name = format!("{}-{}.json", self.task.id, self.task.chat);
		let written = serde_json::to_vec(self)
			.map_err(std::io::Error::other)
			.and_then(|bytes| crate::daemon::write_private(&dir.join(name), &bytes));
		if let Err(error) = written {
			tracing::warn!(%error, "cannot keep an archived task's conversation");
		}
		prune(dir);
	}
}

/// The address `host` goes by, empty for this machine.
fn address(session: &Session, host: HostId) -> String {
	session
		.host(host)
		.filter(|host| !host.is_local())
		.map_or_default(|host| host.address().to_owned())
}

fn folder() -> Option<PathBuf> {
	Some(crate::daemon::state_dir()?.join("agent-archive"))
}

/// The files of `dir`, the one written last first.
fn files(dir: &Path) -> Vec<PathBuf> {
	let mut files: Vec<_> = fs::read_dir(dir)
		.into_iter()
		.flatten()
		.flatten()
		.filter(|entry| entry.path().extension().is_some_and(|e| e == "json"))
		.filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
		.collect();
	files.sort_by(|a, b| b.cmp(a));
	files.into_iter().map(|(_, path)| path).collect()
}

fn prune(dir: &Path) {
	for old in files(dir).into_iter().skip(FILES) {
		let _ = fs::remove_file(old);
	}
}

/// The machine what is kept of a chat says it ran on, as the window has it.
pub(super) fn machine(session: &Session, kept: &Kept) -> Option<HostId> {
	let mut hosts = session.hosts().iter();
	hosts
		.find(|host| {
			if host.is_local() {
				kept.at.is_empty()
			} else {
				host.address() == kept.at
			}
		})
		.map(|host| host.id)
}

/// The archived task `spec` names, among those `by` is told of: an agent on
/// another machine, of its own machine's ledger, and where it may still go or
/// started it itself.
///
/// # Errors
/// [`Error::Unknown`] or [`Error::Ambiguous`].
pub(super) fn find(session: &Session, by: By<'_>, spec: &str) -> Result<Kept, Error> {
	let home = address(session, by.home);
	let told = |kept: &Kept| {
		let own = || by.me.is_some_and(|me| *me == kept.task.parent);
		let there = || machine(session, kept).is_some_and(|at| session.may_reach(by.home, at));
		by.home == LOCAL || (kept.home == home && (own() || there()))
	};
	let named = |id: &str, chat: &str| names(spec, id) || names(spec, chat);
	let mut found: Vec<Kept> = session
		.tasks
		.kept
		.iter()
		.rev()
		.filter(|kept| named(&kept.task.id, kept.task.chat.as_str()) && told(kept))
		.cloned()
		.collect();
	if found.is_empty()
		&& !session.ephemeral
		&& let Some(dir) = folder()
	{
		found = files(&dir)
			.into_iter()
			.filter(|path| {
				path
					.file_stem()
					.and_then(|stem| stem.to_str()?.split_once('-'))
					.is_some_and(|(id, chat)| named(id, chat))
			})
			.filter_map(|path| serde_json::from_slice(&fs::read(path).ok()?).ok())
			.filter(|kept| told(kept))
			.collect();
	}
	let mut found = found.into_iter();
	let first = found
		.next()
		.ok_or_else(|| Error::Unknown(spec.to_owned()))?;
	if found.any(|kept| kept.task.chat != first.task.chat) {
		return Err(Error::Ambiguous(spec.to_owned()));
	}
	Ok(first)
}

/// What the chat of `task` said, as of the last of its turns that ended.
pub(super) fn of_task(session: &Session, task: &Record) -> Option<Kept> {
	let its = |kept: &&Kept| kept.task.id == task.id && kept.task.chat == task.chat;
	if let Some(kept) = session.tasks.kept.iter().rev().find(its) {
		return Some(kept.clone());
	}
	let dir = folder().filter(|_| !session.ephemeral)?;
	let plain = |key: &str| {
		key.chars()
			.all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
	};
	if !plain(&task.id) || !plain(task.chat.as_str()) {
		// Another machine may have made them up.
		return None;
	}
	let name = format!("{}-{}.json", task.id, task.chat);
	let kept: Kept = serde_json::from_slice(&fs::read(dir.join(name)).ok()?).ok()?;
	Some(kept).filter(|kept| its(&kept))
}

/// The turn `task` ended with, if it is kept.
pub(super) fn turn(session: &Session, task: &Record) -> Option<ChatTurn> {
	let mut kept = of_task(session, task).filter(|_| task.state.ended())?;
	(kept.task.turn == task.turn)
		.then(|| kept.turns.pop())
		.flatten()
}

impl Kept {
	/// The archived task `spec` names, for the user.
	pub(crate) fn named(session: &Session, spec: &str) -> Option<Self> {
		find(session, By::USER, spec).ok()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_oldest_archived_tasks_go() {
		let dir = tempfile::tempdir().unwrap();
		for at in 0..FILES + 3 {
			let path = dir.path().join(format!("{at}-c.json"));
			fs::write(&path, "{}").unwrap();
			let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(at as u64 + 1);
			fs::File::options()
				.write(true)
				.open(&path)
				.unwrap()
				.set_modified(time)
				.unwrap();
		}
		prune(dir.path());
		let left = files(dir.path());
		assert_eq!(left.len(), FILES);
		assert!(left[0].ends_with(format!("{}-c.json", FILES + 2)));
		assert!(!dir.path().join("2-c.json").exists());
	}
}
