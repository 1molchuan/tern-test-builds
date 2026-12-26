//! A chat's conversation on its way to another machine.
//!
//! Send to cloud and Bring back never read an agent's own session files. Tern
//! asks the running chat for what was said (`session.hand_over`, a
//! [`Carried`] written to the file it names) and leaves it for the chat that
//! goes on elsewhere ([`Carried::leave`], `tern acp <agent> --carried
//! <token>`). That chat opens the session named there, or a new one, and gives
//! the agent what the session doesn't hold as context with the next prompt, as
//! a rewind does. The file stays until the agent answered that prompt, under
//! the name of the session it waits for, so a chat stopped before then takes
//! it up again when it is resumed ([`Waiting::of`]). The sessions list has
//! such a session even if the agent doesn't list one nobody wrote in
//! ([`sessions`]). It goes when its session is deleted, and by itself once
//! nobody took it up for long ([`sweep`]).

use std::{
	fs, io,
	path::{Path, PathBuf},
	sync::atomic::{AtomicU64, Ordering},
	time::{Duration, SystemTime, UNIX_EPOCH},
};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use stencil_acp::acp;
use stencil_encoding::hex;

use crate::transcript::first_sentence;

/// The folder of waiting conversations under the chats' state directory.
const DIR: &str = "carried";

/// How long a conversation waits: its agent may have to be installed first.
const TTL: Duration = Duration::from_hours(30 * 24);

/// Who said something.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Speaker {
	/// The user, in a prompt.
	User,
	/// The agent, in a reply.
	Agent,
}

/// One message of a conversation; tools, thoughts and attachments stay
/// behind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Said {
	/// Who said it.
	pub by:   Speaker,
	/// Its text.
	pub text: String,
}

/// A conversation between two machines.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Carried {
	/// The agent's id.
	pub agent:   String,
	/// The session: the one the chat had, as it hands over; the one to open,
	/// once it arrived (`None`: a new one); then the one it waits for.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub session: Option<String>,
	/// The folder of the session it waits for, once that opened.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub cwd:     Option<PathBuf>,
	/// The model it ran on.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub model:   Option<String>,
	/// Its thinking level.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub effort:  Option<String>,
	/// Its mode.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub mode:    Option<String>,
	/// What was said, in order.
	pub said:    Vec<Said>,
	/// How many of `said` the session to open holds already.
	#[serde(default)]
	pub known:   usize,
}

impl Carried {
	/// Reads `file`.
	pub fn read(file: &Path) -> io::Result<Self> {
		serde_json::from_slice(&fs::read(file)?).map_err(io::Error::from)
	}

	/// Writes it to `file`, there whole or not at all and the user's alone.
	pub fn write(&self, file: &Path) -> io::Result<()> {
		if let Some(dir) = file.parent() {
			stencil_os::fs::private_dirs().recursive(true).create(dir)?;
		}
		let part = file.with_extension("part");
		let json = serde_json::to_vec(self)?;
		stencil_os::fs::private_files()
			.write(true)
			.create(true)
			.truncate(true)
			.open(&part)
			.and_then(|mut out| io::Write::write_all(&mut out, &json))
			.and_then(|()| fs::rename(&part, file))
			.inspect_err(|_| {
				let _ = fs::remove_file(&part);
			})
	}

	/// Leaves it under the chats' `state_dir` for the chat started with
	/// `--carried` and the token returned (`[0-9-]`, no quoting needed).
	pub fn leave(&self, state_dir: &Path) -> io::Result<String> {
		static SEQUENCE: AtomicU64 = AtomicU64::new(0);
		let nanos = SystemTime::now()
			.duration_since(UNIX_EPOCH)
			.unwrap_or_default()
			.as_nanos();
		let token =
			format!("{nanos}-{}-{}", std::process::id(), SEQUENCE.fetch_add(1, Ordering::Relaxed));
		self.write(&file(state_dir, &token))?;
		Ok(token)
	}
}

/// What tells whether a conversation still begins with `said`.
pub fn digest(said: &[Said]) -> String {
	let mut hasher = Sha256::new();
	for message in said {
		hasher.update([message.by as u8]);
		hasher.update(message.text.len().to_le_bytes());
		hasher.update(message.text.as_bytes());
	}
	hex::encode(&hasher.finalize())
}

/// A conversation left for a chat to go on with.
#[derive(Clone, Debug)]
pub struct Waiting {
	/// Where it waits.
	file:        PathBuf,
	/// The conversation.
	pub carried: Carried,
}

impl Waiting {
	/// The one left as `token` ([`Carried::leave`]).
	pub fn named(state_dir: &Path, token: &str) -> io::Result<Self> {
		Self::at(file(state_dir, token))
	}

	/// The one `agent`'s `session` hasn't been given yet, if any.
	pub fn of(state_dir: &Path, agent: &str, session: &str) -> Option<Self> {
		match Self::at(file(state_dir, &name(agent, session))) {
			Ok(waiting) => Some(waiting),
			Err(err) if err.kind() == io::ErrorKind::NotFound => None,
			Err(err) => {
				tracing::warn!(%err, "a carried conversation is unreadable");
				None
			},
		}
	}

	fn at(file: PathBuf) -> io::Result<Self> {
		Ok(Self { carried: Carried::read(&file)?, file })
	}

	/// Keeps it for `session`, which the chat opened in `cwd` to go on in and
	/// which holds the first `known` messages.
	pub(crate) fn wait_for(&mut self, state_dir: &Path, session: &str, known: usize, cwd: &Path) {
		let file = file(state_dir, &name(&self.carried.agent, session));
		if file == self.file && self.carried.cwd.as_deref() == Some(cwd) {
			return;
		}
		self.carried.session = Some(session.to_owned());
		self.carried.known = known;
		self.carried.cwd = Some(cwd.to_path_buf());
		if let Err(err) = self.carried.write(&file) {
			tracing::warn!(%err, "cannot keep a carried conversation for its session");
			return;
		}
		if file != self.file {
			remove(&self.file);
			self.file = file;
		}
	}

	/// The agent has it all.
	pub(crate) fn done(self) {
		remove(&self.file);
	}
}

/// Whether a conversation waits for `agent`'s `session`.
pub(crate) fn waits(state_dir: &Path, agent: &str, session: &str) -> bool {
	file(state_dir, &name(agent, session)).exists()
}

/// `agent`'s sessions a conversation waits for, as a sessions list shows them:
/// those in `folder` when given. Each is called what the conversation begins
/// with, as the chat that shows it is.
pub(crate) fn sessions(
	state_dir: &Path,
	agent: &str,
	folder: Option<&Path>,
) -> Vec<acp::SessionInfo> {
	let Ok(entries) = fs::read_dir(state_dir.join(DIR)) else {
		return Vec::new();
	};
	entries
		.filter_map(|entry| {
			let entry = entry.ok()?;
			let carried = Carried::read(&entry.path()).ok()?;
			let (session, cwd) = (carried.session?, carried.cwd?);
			if carried.agent != agent || folder.is_some_and(|folder| folder != cwd) {
				return None;
			}
			let mut asked = carried.said.iter().filter(|said| said.by == Speaker::User);
			let title = asked.find_map(|said| first_sentence(&said.text));
			let left = entry.metadata().and_then(|meta| meta.modified()).ok();
			let left = left.and_then(|left| Timestamp::try_from(left).ok());
			let info = acp::SessionInfo::new(acp::SessionId::new(session), cwd);
			Some(
				info
					.title(title)
					.updated_at(left.map(|left| left.to_string())),
			)
		})
		.collect()
}

/// Removes what waits for `agent`'s `session`, which was deleted.
pub(crate) fn forget(state_dir: &Path, agent: &str, session: &str) {
	remove(&file(state_dir, &name(agent, session)));
}

/// Removes the conversations nobody took up for [`TTL`] as of `now`.
pub fn sweep(state_dir: &Path, now: SystemTime) {
	let Ok(entries) = fs::read_dir(state_dir.join(DIR)) else {
		return;
	};
	for entry in entries.filter_map(Result::ok) {
		let left = entry.metadata().and_then(|meta| meta.modified());
		// A clock that went back leaves files "in the future": fresh.
		if left.is_ok_and(|left| now.duration_since(left).is_ok_and(|age| age > TTL)) {
			remove(&entry.path());
		}
	}
}

fn remove(file: &Path) {
	if let Err(err) = fs::remove_file(file)
		&& err.kind() != io::ErrorKind::NotFound
	{
		tracing::warn!(%err, "cannot remove a carried conversation");
	}
}

fn file(state_dir: &Path, name: &str) -> PathBuf {
	state_dir.join(DIR).join(format!("{name}.json"))
}

/// The file name for `agent`'s `session`, whose id can hold anything.
fn name(agent: &str, session: &str) -> String {
	hex::encode(&Sha256::digest(format!("{agent}:{session}")))
}
