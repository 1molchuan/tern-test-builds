//! When the turns Tern ran happened, what they used and the model the session
//! was left on, for sessions opened again: an agent replays what was said,
//! not when or at what cost, and may come back on its default model.
//!
//! `<state dir>/turns/<agent>/<session hash>.jsonl` holds one [`Record`] a
//! line, keyed by the id of the turn's last message, which agents replay
//! unchanged, and a [`Choice`] whenever one is kept, the last of which
//! counts. Nothing that was said is kept. A file keeps its newest
//! [`FILE_MAX`] bytes, an agent its [`SESSIONS`] sessions used last.

use std::{
	collections::{BTreeMap, HashMap},
	fmt::Write as _,
	fs,
	io::{self, Write as _},
	path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::{
	model::Tokens,
	store::{self, Error},
	transcript::Cost,
};

/// The most sessions kept per agent.
const SESSIONS: usize = 500;

/// The most bytes a session's file grows to before its older half goes.
const FILE_MAX: u64 = 512 << 10;

/// One turn Tern ran, or the part of it a steer ended.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record {
	/// The `messageId` of its last message.
	pub id:      String,
	/// When its prompt was sent (wall-clock ms).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub sent:    Option<u64>,
	/// When it started (wall-clock ms).
	pub started: u64,
	/// How long it ran (ms); `None` for a part a steer ended.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub took:    Option<u64>,
	/// When the agent first sent anything for it (wall-clock ms).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub first:   Option<u64>,
	/// Its tokens.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub tokens:  Option<Tokens>,
	/// What it cost.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub cost:    Option<Cost>,
}

/// What a session runs on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
	/// Its model's id.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub model:  Option<String>,
	/// What the agent calls that model: it may list the same one under
	/// another id when the session is opened again (Claude Code's `haiku`
	/// for `claude-haiku-5-5`).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub named:  Option<String>,
	/// Its thinking level's.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub effort: Option<String>,
	/// What the user chose in the chat of the options that go with the model
	/// (its speed, Claude Code's Ultracode), by id: the others go by the
	/// agent's settings.
	#[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
	pub with:   BTreeMap<String, String>,
}

/// A [`Choice`]'s line, told from a [`Record`]'s by its key.
#[derive(Serialize, Deserialize)]
struct Chose {
	chose: Choice,
}

/// The records of one agent's sessions.
#[derive(Debug)]
pub struct Ledger {
	/// Their directory.
	dir: PathBuf,
}

impl Ledger {
	/// The records of agent `agent` under `state_dir`; nothing is created
	/// before the first is written.
	pub fn new(state_dir: &Path, agent: &str) -> Self {
		Self { dir: state_dir.join("turns").join(store::file_name(agent)) }
	}

	/// `session`'s file. Ids can hold anything, so it is named by hash.
	fn path(&self, session: &str) -> PathBuf {
		let mut name = String::with_capacity(38);
		for byte in &Sha256::digest(session.as_bytes())[..16] {
			let _ = write!(name, "{byte:02x}");
		}
		name.push_str(".jsonl");
		self.dir.join(name)
	}

	/// Adds `records` to `session`'s.
	pub fn add(&self, session: &str, records: &[Record]) -> Result<(), Error> {
		if records.is_empty() {
			return Ok(());
		}
		let mut lines = Vec::new();
		for record in records {
			serde_json::to_writer(&mut lines, record)?;
			lines.push(b'\n');
		}
		self.write(session, &lines)
	}

	/// Keeps `choice` as what `session` runs on.
	pub fn choose(&self, session: &str, choice: Choice) -> Result<(), Error> {
		let mut line = serde_json::to_vec(&Chose { chose: choice })?;
		line.push(b'\n');
		self.write(session, &line)
	}

	/// Adds `lines` to `session`'s file.
	fn write(&self, session: &str, lines: &[u8]) -> Result<(), Error> {
		// Other chats add, trim and prune here too.
		let _lock = store::lock(&self.dir)?;
		let path = self.path(session);
		self
			.append(&path, lines)
			.map_err(|source| Error::Io { path, source })
	}

	/// Appends `lines` to `path`, dropping its older half once it is too long.
	/// Under the lock.
	fn append(&self, path: &Path, lines: &[u8]) -> io::Result<()> {
		if !path.exists() {
			fs::create_dir_all(&self.dir)?;
			self.prune()?;
		}
		let mut file = fs::OpenOptions::new()
			.create(true)
			.append(true)
			.open(path)?;
		file.write_all(lines)?;
		if file.metadata()?.len() > FILE_MAX {
			let text = fs::read(path)?;
			let half = text.len() / 2;
			let from = text[half..]
				.iter()
				.position(|&b| b == b'\n')
				.map_or(half, |at| half + at + 1);
			let temp = path.with_extension(format!("{}.tmp", std::process::id()));
			fs::write(&temp, &text[from..])?;
			fs::rename(&temp, path)?;
		}
		Ok(())
	}

	/// `session`'s file; empty when it has none.
	fn text(&self, session: &str) -> String {
		fs::read_to_string(self.path(session)).unwrap_or_else(|err| {
			if err.kind() != io::ErrorKind::NotFound {
				tracing::warn!(%err, "reading a session's turn records failed");
			}
			String::new()
		})
	}

	/// What `session` was left on, when known.
	pub fn choice(&self, session: &str) -> Option<Choice> {
		self
			.text(session)
			.lines()
			.rev()
			.find_map(|line| serde_json::from_str::<Chose>(line).ok())
			.map(|line| line.chose)
	}

	/// `session`'s records by message id; none when it has no file.
	pub fn read(&self, session: &str) -> HashMap<String, Record> {
		self
			.text(session)
			.lines()
			.filter_map(|line| serde_json::from_str::<Record>(line).ok())
			.map(|record| (record.id.clone(), record))
			.collect()
	}

	/// Gives `copy`, forked off `session`, its records too: agents keep the
	/// message ids in a copy.
	pub fn copy(&self, session: &str, copy: &str) -> Result<(), Error> {
		let (from, to) = (self.path(session), self.path(copy));
		if from == to || !from.exists() {
			return Ok(());
		}
		let _lock = store::lock(&self.dir)?;
		// Read first: making room can drop the original.
		let copied = fs::read(&from).and_then(|text| {
			self.prune()?;
			fs::write(&to, text)
		});
		copied.map_err(|source| Error::Io { path: to, source })
	}

	/// Forgets `session`'s.
	pub fn remove(&self, session: &str) -> Result<(), Error> {
		let _lock = store::lock(&self.dir)?;
		let path = self.path(session);
		match fs::remove_file(&path) {
			Err(source) if source.kind() != io::ErrorKind::NotFound => Err(Error::Io { path, source }),
			_ => Ok(()),
		}
	}

	/// Drops the sessions written longest ago, making room for one more. Under
	/// the lock.
	fn prune(&self) -> io::Result<()> {
		let mut files = Vec::new();
		for entry in fs::read_dir(&self.dir)? {
			let entry = entry?;
			files.push((entry.metadata()?.modified()?, entry.path()));
		}
		let Some(extra) = (files.len() + 1).checked_sub(SESSIONS).filter(|&n| n > 0) else {
			return Ok(());
		};
		files.sort_unstable();
		for (_, path) in files.drain(..extra) {
			fs::remove_file(path)?;
		}
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn record(id: &str) -> Record {
		Record {
			id:      id.to_owned(),
			sent:    Some(1),
			started: 2,
			took:    Some(3),
			first:   None,
			tokens:  None,
			cost:    None,
		}
	}

	#[test]
	fn old_sessions_and_old_turns_make_room() {
		let dir = tempfile::tempdir().expect("a temp dir");
		let ledger = Ledger::new(dir.path(), "claude");
		for n in 0..SESSIONS + 5 {
			ledger
				.add(&format!("s{n}"), &[record("m")])
				.expect("written");
			let path = ledger.path(&format!("s{n}"));
			let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(n as u64);
			fs::File::open(path)
				.and_then(|file| file.set_modified(at))
				.expect("aged");
		}
		assert!(ledger.read("s0").is_empty());
		assert_eq!(ledger.read(&format!("s{}", SESSIONS + 4)).len(), 1);
		assert_eq!(fs::read_dir(&ledger.dir).expect("the dir").count(), SESSIONS);

		let turns: Vec<Record> = (0..20_000).map(|n| record(&format!("m{n}"))).collect();
		ledger.add("long", &turns).expect("written");
		let kept = ledger.read("long");
		assert!(kept.contains_key("m19999") && !kept.contains_key("m0"));
	}

	#[test]
	fn the_last_choice_counts_beside_the_turns() {
		let dir = tempfile::tempdir().expect("a temp dir");
		let ledger = Ledger::new(dir.path(), "claude");
		let on = |model: &str| Choice { model: Some(model.to_owned()), ..Choice::default() };
		assert_eq!(ledger.choice("s"), None);
		ledger.choose("s", on("opus")).expect("written");
		ledger.choose("s", on("sonnet")).expect("written");
		ledger.add("s", &[record("m")]).expect("written");
		assert_eq!(ledger.choice("s"), Some(on("sonnet")));
		assert_eq!(ledger.read("s").len(), 1);
	}

	/// Runs `act` for two chats of the same agent at the same moment.
	fn at_once(state: &Path, act: impl Fn(&Ledger, &str) + Sync) {
		let start = std::sync::Barrier::new(2);
		std::thread::scope(|scope| {
			for chat in ["a", "b"] {
				let (start, act) = (&start, &act);
				stencil_thread::Builder::new("test-chat", stencil_thread::Qos::User)
					.spawn_scoped(scope, move || {
						let ledger = Ledger::new(state, "claude");
						start.wait();
						act(&ledger, chat);
					})
					.expect("spawn chat");
			}
		});
	}

	#[test]
	fn chats_adding_at_once_lose_no_turn() {
		let dir = tempfile::tempdir().expect("a temp dir");
		let ledger = Ledger::new(dir.path(), "claude");
		fs::create_dir_all(&ledger.dir).expect("the dir");
		// The next turn is one too many for the file.
		let full = "\n".repeat(FILE_MAX as usize);
		for n in 0..40 {
			let session = format!("s{n}");
			fs::write(ledger.path(&session), &full).expect("a full file");
			at_once(dir.path(), |ledger, chat| {
				ledger.add(&session, &[record(chat)]).expect("written");
			});
			assert_eq!(ledger.read(&session).len(), 2, "round {n}");
		}
	}

	#[test]
	fn chats_making_room_at_once_keep_their_turns() {
		let dir = tempfile::tempdir().expect("a temp dir");
		let ledger = Ledger::new(dir.path(), "claude");
		fs::create_dir_all(&ledger.dir).expect("the dir");
		for n in 0..SESSIONS {
			fs::write(ledger.path(&format!("old{n}")), "").expect("written");
		}
		for n in 0..40 {
			at_once(dir.path(), |ledger, chat| {
				let session = format!("{chat}{n}");
				ledger.add(&session, &[record("m")]).expect("written");
			});
		}
	}
}
