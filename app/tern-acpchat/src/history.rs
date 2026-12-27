//! The prompt history ↑/↓ and Ctrl+R browse: what the user sent, with when
//! and in which folder, shared by every agent's chat in
//! `<state dir>/history.jsonl`, one JSON object per line. The file and its
//! folder are the user's alone.

use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use stencil_acp::registry;

use crate::store::{self, Error};

/// The file's name in the chat's state directory.
pub const FILE: &str = "history.jsonl";

/// The prompts kept.
const MAX: usize = 500;

/// A prompt sent before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sent {
	/// The prompt.
	pub text: String,
	/// When it was sent (Unix seconds), when known.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub at:   Option<i64>,
	/// The chat's folder then, when known.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub cwd:  Option<PathBuf>,
}

/// The prompts sent before, oldest first. Without a file (`default`) it only
/// remembers this process's prompts.
#[derive(Clone, Debug, Default)]
pub struct History {
	path:  Option<PathBuf>,
	/// The chat's folder.
	cwd:   Option<PathBuf>,
	items: Vec<Sent>,
}

impl History {
	/// The history in `path`; a missing or unreadable file is empty.
	pub fn load(path: PathBuf) -> Self {
		keep_private(&path);
		let mut items = match read(&path) {
			Ok((items, _)) => items,
			Err(error) => {
				tracing::warn!(%error, "the prompt history is unreadable");
				Vec::new()
			},
		};
		items.retain_mut(|sent| {
			sent.text.truncate(tern_mentions::visible(&sent.text).len());
			!sent.text.is_empty()
		});
		Self { path: Some(path), cwd: None, items }
	}

	/// Prompts sent from now on are sent in `cwd`.
	pub fn set_cwd(&mut self, cwd: PathBuf) {
		self.cwd = Some(cwd);
	}

	/// The prompts, oldest first.
	pub fn items(&self) -> &[Sent] {
		&self.items
	}

	/// Remembers a sent prompt, trimmed; a blank one is skipped, and a repeat
	/// of the last takes its place. The file gets it after what other chats
	/// wrote since.
	pub fn push(&mut self, text: &str) {
		let text = tern_mentions::visible(text).trim();
		if text.is_empty() {
			return;
		}
		let sent = Sent {
			text: text.to_owned(),
			at:   Some(Timestamp::now().as_second()),
			cwd:  self.cwd.clone(),
		};
		if let Some(path) = &self.path
			&& let Err(error) = save(path, sent.clone())
		{
			tracing::warn!(%error, "the prompt history was not saved");
		}
		add(&mut self.items, sent);
	}
}

/// Appends `sent` to `items`, in place of the same prompt just before it, and
/// keeps the last [`MAX`].
fn add(items: &mut Vec<Sent>, sent: Sent) {
	items.pop_if(|last| last.text == sent.text);
	items.push(sent);
	let over = items.len().saturating_sub(MAX);
	items.drain(..over);
}

/// The direction of history navigation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
	/// Toward older prompts.
	Up,
	/// Toward newer prompts.
	Down,
}

/// A browsing session, including the draft replaced by history.
#[derive(Debug, Default)]
pub struct Browse {
	at:    Option<usize>,
	draft: String,
}

impl Browse {
	/// Creates an inactive browsing session.
	pub(crate) const fn new() -> Self {
		Self { at: None, draft: String::new() }
	}

	/// Ends browsing after submission.
	pub(crate) fn reset(&mut self) {
		self.at = None;
		self.draft.clear();
	}

	/// Steps toward older or newer prompts, returning a replacement draft.
	pub(crate) fn step(&mut self, history: &History, text: &str, dir: Dir) -> Option<String> {
		let count = history.items.len();
		if count == 0 {
			return None;
		}
		let from = match self.at {
			Some(at) => at,
			None if dir == Dir::Up => {
				text.clone_into(&mut self.draft);
				count
			},
			None => return None,
		};
		let to = match dir {
			Dir::Up => from.saturating_sub(1),
			Dir::Down => (from + 1).min(count),
		};
		if to == from {
			return None;
		}
		if to == count {
			self.at = None;
			Some(std::mem::take(&mut self.draft))
		} else {
			self.at = Some(to);
			Some(history.items[to].text.clone())
		}
	}
}

/// The last [`MAX`] prompts in `path`, and whether it has lines that don't
/// parse, which are skipped. Before the file exists, those of the `history`
/// beside it, which an older Tern wrote (one JSON string per line) and its
/// open chats still write.
fn read(path: &Path) -> Result<(Vec<Sent>, bool), Error> {
	let mut bad = false;
	let mut items: Vec<Sent> = if let Some(bytes) = store::bytes(path)? {
		lines(&bytes)
			.filter_map(|line| {
				let sent = serde_json::from_slice(line).ok();
				bad |= sent.is_none();
				sent
			})
			.collect()
	} else {
		let bytes = store::bytes(&path.with_file_name("history"))?.unwrap_or_default();
		lines(&bytes)
			.filter_map(|line| serde_json::from_slice(line).ok())
			.map(|text| Sent { text, at: None, cwd: None })
			.collect()
	};
	let over = items.len().saturating_sub(MAX);
	items.drain(..over);
	Ok((items, bad))
}

/// The lines of `bytes` that aren't blank.
fn lines(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
	bytes
		.split(|&b| b == b'\n')
		.filter(|line| !line.trim_ascii().is_empty())
}

/// Takes the history in `path` and its folder from other users, whom an older
/// Tern let read them. What isn't there yet is no error.
fn keep_private(path: &Path) {
	#[cfg(unix)]
	{
		use std::{fs, io, os::unix::fs::PermissionsExt as _};

		let keep = |path: &Path, mode: u32| -> io::Result<()> {
			let mut permissions = fs::metadata(path)?.permissions();
			if permissions.mode() & 0o777 != mode {
				permissions.set_mode(mode);
				fs::set_permissions(path, permissions)?;
			}
			Ok(())
		};
		for (path, mode) in path
			.parent()
			.map(|dir| (dir, 0o700))
			.into_iter()
			.chain([(path, 0o600)])
		{
			if let Err(error) = keep(path, mode)
				&& error.kind() != io::ErrorKind::NotFound
			{
				tracing::warn!(path = %path.display(), %error, "cannot make the prompt history private");
			}
		}
	}
	#[cfg(not(unix))]
	let _ = path;
}

/// Adds `sent` to what `path` holds, one chat at a time. A file that can't be
/// read stays as it is; one with damaged lines is copied first.
fn save(path: &Path, sent: Sent) -> Result<(), Error> {
	let _lock = store::lock(path)?;
	keep_private(path);
	let (mut items, bad) = read(path)?;
	add(&mut items, sent);
	let mut out = Vec::new();
	for item in &items {
		serde_json::to_writer(&mut out, item)?;
		out.push(b'\n');
	}
	if bad {
		store::keep_bad(path)?;
	}
	registry::write_atomic(path, &out)
		.map_err(|source| Error::Io { path: path.to_path_buf(), source })
}

#[cfg(test)]
mod tests {
	use std::fs;

	use super::*;

	#[test]
	fn chats_sending_at_once_lose_no_prompt() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join(FILE);
		std::thread::scope(|scope| {
			for chat in 0..4 {
				let mut history = History::load(path.clone());
				stencil_thread::Builder::new("test-chat", stencil_thread::Qos::User)
					.spawn_scoped(scope, move || {
						for n in 0..25 {
							history.push(&format!("{chat}-{n}"));
						}
					})
					.expect("spawn chat");
			}
		});
		assert_eq!(History::load(path).items.len(), 100);
	}

	#[test]
	fn a_damaged_line_costs_no_other_prompt() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join(FILE);
		fs::write(dir.path().join("history"), "\"older\"\n").unwrap();
		let damaged = b"{\"text\":\"one\"}\n{\"text\":\"\xff\"}\n{\"text\":\"two\"}\n";
		fs::write(&path, damaged).unwrap();
		History::load(path.clone()).push("three");
		let items = History::load(path).items;
		let texts: Vec<_> = items.iter().map(|s| s.text.as_str()).collect();
		assert_eq!(texts, ["one", "two", "three"]);
		assert!(fs::read_dir(dir.path()).unwrap().any(|entry| {
			let path = entry.unwrap().path();
			path.extension().is_some_and(|ext| ext == "bad") && fs::read(path).unwrap() == damaged
		}));
	}

	#[cfg(unix)]
	#[test]
	fn no_other_user_reads_the_prompts_also_those_an_older_tern_wrote() {
		use std::os::unix::fs::PermissionsExt as _;

		let dir = tempfile::tempdir().unwrap();
		let state = dir.path().join("acp");
		let path = state.join(FILE);
		let modes = || [&state, &path].map(|p| fs::metadata(p).unwrap().permissions().mode() & 0o777);
		History::load(path.clone()).push("first");
		assert_eq!(modes(), [0o700, 0o600]);

		let open = |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode));
		open(&state, 0o755).unwrap();
		open(&path, 0o644).unwrap();
		let mut history = History::load(path.clone());
		assert_eq!(modes(), [0o700, 0o600]);
		assert_eq!(history.items[0].text, "first");
		open(&state, 0o755).unwrap();
		history.push("second");
		assert_eq!(modes(), [0o700, 0o600]);
	}

	#[cfg(unix)]
	#[test]
	fn an_unreadable_history_is_not_replaced_by_the_old_one() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join(FILE);
		fs::write(dir.path().join("history"), "\"older\"\n").unwrap();
		// A link to itself fails to open for every user, root too.
		std::os::unix::fs::symlink(&path, &path).unwrap();
		let mut history = History::load(path.clone());
		history.push("new");
		assert!(path.is_symlink());
		assert_eq!(history.items.last().unwrap().text, "new");
	}

	#[test]
	fn prompts_of_an_older_tern_are_kept_beside_new_ones_with_their_folder() {
		let dir = tempfile::tempdir().unwrap();
		fs::write(dir.path().join("history"), "\"old one\"\n\"old two\"\n").unwrap();
		let path = dir.path().join(FILE);
		let mut history = History::load(path.clone());
		history.set_cwd("/work/app".into());
		history.push("new\nprompt");
		history.set_cwd("/work/lib".into());
		history.push("new\nprompt");
		let items = History::load(path).items;
		let texts: Vec<_> = items.iter().map(|s| s.text.as_str()).collect();
		assert_eq!(texts, ["old one", "old two", "new\nprompt"]);
		assert_eq!(items[2].cwd.as_deref(), Some(Path::new("/work/lib")));
		assert!(items[0].at.is_none() && items[2].at.is_some());
	}
}
