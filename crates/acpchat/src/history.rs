//! The prompt history ↑/↓ browses: what the user sent, shared by every
//! agent's chat in `state_dir("Tern")/acp/history`, one JSON string per line.

use std::{
	fs, io,
	path::{Path, PathBuf},
};

/// The prompts kept.
const MAX: usize = 500;

/// The prompts sent before, oldest first. Without a file (`default`) it only
/// remembers this process's prompts.
#[derive(Clone, Debug, Default)]
pub struct History {
	path:  Option<PathBuf>,
	items: Vec<String>,
}

impl History {
	/// `state_dir("Tern")/acp/history`; `None` without a home directory.
	pub fn path() -> Option<PathBuf> {
		let state = stencil_platform::user::Env::current().state_dir("Tern")?;
		Some(state.join("acp").join("history"))
	}

	/// The history in `path`; a missing or unreadable file is empty.
	pub fn load(path: PathBuf) -> Self {
		let items = read(&path);
		Self { path: Some(path), items }
	}

	/// The prompts, oldest first.
	pub fn items(&self) -> &[String] {
		&self.items
	}

	/// Remembers a sent prompt, trimmed; a blank one or a repeat of the last
	/// is skipped. The file gets it after what other chats wrote since.
	pub fn push(&mut self, text: &str) {
		let text = text.trim();
		if text.is_empty() || self.items.last().is_some_and(|last| last == text) {
			return;
		}
		self.items.push(text.to_owned());
		let over = self.items.len().saturating_sub(MAX);
		self.items.drain(..over);
		let Some(path) = &self.path else {
			return;
		};
		let mut saved = read(path);
		if saved.last().is_none_or(|last| last != text) {
			saved.push(text.to_owned());
		}
		if let Err(error) = write(path, &saved) {
			tracing::warn!(%error, path = %path.display(), "the prompt history was not saved");
		}
	}
}

/// The last [`MAX`] prompts in `path`; lines that aren't JSON strings are
/// skipped.
fn read(path: &Path) -> Vec<String> {
	let text = match fs::read_to_string(path) {
		Ok(text) => text,
		Err(error) => {
			if error.kind() != io::ErrorKind::NotFound {
				tracing::warn!(%error, path = %path.display(), "the prompt history is unreadable");
			}
			return Vec::new();
		},
	};
	let mut items: Vec<String> = text
		.lines()
		.filter_map(|line| serde_json::from_str(line).ok())
		.collect();
	let over = items.len().saturating_sub(MAX);
	items.drain(..over);
	items
}

/// Replaces `path` with the last [`MAX`] of `items`, atomically.
fn write(path: &Path, items: &[String]) -> io::Result<()> {
	if let Some(dir) = path.parent() {
		fs::create_dir_all(dir)?;
	}
	let mut out = String::new();
	for item in &items[items.len().saturating_sub(MAX)..] {
		out.push_str(&serde_json::Value::from(item.as_str()).to_string());
		out.push('\n');
	}
	let temp = path.with_extension(format!("{}.tmp", std::process::id()));
	fs::write(&temp, out)?;
	fs::rename(&temp, path)
}
