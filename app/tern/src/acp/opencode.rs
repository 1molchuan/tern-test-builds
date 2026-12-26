//! What `OpenCode`'s ACP server can't tell the chat: which sessions of a
//! folder are the user's. Before 2.5 it lists its subagents' sessions among
//! them unmarked, so its CLI is asked.

use std::{
	path::Path,
	process::Command,
	time::{Duration, Instant},
};

use serde::Deserialize;
use stencil_acp::catalog::Agent;
use tern_acpchat::Start;

/// `OpenCode`'s id among the built-in agents.
pub(super) const ID: &str = "opencode";

/// How long the CLI may take to list the sessions.
const WAIT: Duration = Duration::from_secs(5);

/// The most it may print.
const LIMIT: usize = 1024 * 1024;

/// How many of the project's sessions are listed.
const COUNT: usize = 100;

/// A session as `opencode session list --format json` prints it.
#[derive(Deserialize)]
struct Listed {
	id:        String,
	directory: String,
}

/// What `opencode --continue` opens in `cwd`: the newest session there that is
/// no subagent's, else a new one; `None` when `agent`'s CLI doesn't say.
pub(super) fn newest(agent: &Agent, cwd: &Path) -> Option<Start> {
	let mut command = Command::new(agent.cli_path.as_deref()?);
	command
		.args(["session", "list", "--standalone", "--format", "json", "--max-count"])
		.arg(COUNT.to_string())
		.current_dir(cwd)
		.env_remove("OSC7577_TOKEN");
	stencil_os::console::windowless(&mut command);
	match stencil_os::bounded::output(command, None, Instant::now() + WAIT, LIMIT) {
		Ok(out) => pick(&out, cwd),
		Err(error) => {
			tracing::warn!(?error, "opencode did not list its sessions");
			None
		},
	}
}

/// [`newest`] among the project's sessions in `json`, newest first; `None`
/// when more than those listed may be in `cwd`.
fn pick(json: &[u8], cwd: &Path) -> Option<Start> {
	let list: Vec<Listed> = serde_json::from_slice(json)
		.inspect_err(|error| tracing::warn!(%error, "opencode's session list doesn't read"))
		.ok()?;
	let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
	let (here, all) = (real(cwd), list.len() < COUNT);
	list
		.into_iter()
		.find(|session| real(Path::new(&session.directory)) == here)
		.map(|session| Start::Resume(session.id))
		.or_else(|| all.then_some(Start::New))
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn continuing_opens_the_newest_session_of_the_folder_itself() {
		let dir = tempfile::tempdir().unwrap();
		let sub = dir.path().join("sub");
		std::fs::create_dir(&sub).unwrap();
		let row =
			|id: &str, directory: &Path| json!({"id": id, "title": "t", "directory": directory});
		let list =
			json!([row("ses_sub", &sub), row("ses_new", dir.path()), row("ses_old", dir.path())]);
		let list = list.to_string();
		let picked = |cwd: &Path| pick(list.as_bytes(), cwd);
		assert_eq!(picked(dir.path()), Some(Start::Resume("ses_new".into())));
		assert_eq!(picked(&sub), Some(Start::Resume("ses_sub".into())));
		assert_eq!(picked(&dir.path().join("other")), Some(Start::New));
		// A full page may have left this folder's out.
		let full = json!(vec![row("ses_sub", &sub); COUNT]).to_string();
		assert_eq!(pick(full.as_bytes(), dir.path()), None);
		assert_eq!(pick(b"Usage: opencode", dir.path()), None);
	}
}
