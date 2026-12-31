//! The chats open in Tern's panes, for the sessions list: the daemon keeps
//! the session each pane's chat reports (`tern_acp_session`) and whether its
//! program says it works. And what a chat has the window showing it open:
//! its Git view and the agent's configuration files.

use std::path::Path;

use tern_acpchat::OpenSession;

use crate::{
	daemon::{
		identity::{PANE_ENV, PANE_SOCKET_ENV},
		open::{self, Place, Target},
		script::{self, Script},
	},
	session::shell_events::SessionHandle,
};

/// Use the same route as `tern open`, including for a chat on a remote host.
/// A missing file opens as a new document and is created on save.
pub(super) fn file(path: &Path) -> Result<(), String> {
	let path = path
		.to_str()
		.ok_or_else(|| std::io::ErrorKind::InvalidInput.to_string())?;
	let target = Target { path: path.to_owned(), line: None, col: None };
	open::open(&[target], Place::Default, false, None)
		.map(drop)
		.map_err(|error| error.to_string())
}

/// The chats in every window of this pane's daemon; `None` when it, or one
/// of the windows, doesn't answer. Blocks for its answers.
pub(super) fn sessions() -> Option<Vec<OpenSession>> {
	let _span = tracing::debug_span!("acp_open_sessions").entered();
	let socket = std::env::var_os(PANE_SOCKET_ENV).filter(|socket| !socket.is_empty())?;
	let me: Option<u64> = std::env::var(PANE_ENV)
		.ok()
		.and_then(|pane| pane.parse().ok());
	let own = match Script::connect_in(Path::new(&socket), &script::window()) {
		Ok(script) => script,
		Err(error) => {
			tracing::debug!(%error, "cannot ask the daemon for the open chats");
			return None;
		},
	};
	let here = own.inspect();
	let mut windows: Vec<&str> = here
		.clients
		.iter()
		.filter_map(|client| client.window.as_deref())
		.filter(|key| *key != own.key())
		.collect();
	windows.sort_unstable();
	windows.dedup();
	let mut panes = here.panes.clone();
	for key in windows {
		panes.extend(own.in_window(key).ok()?.inspect().panes);
	}
	let chats = panes
		.iter()
		.filter(|pane| pane.exited.is_none())
		.filter_map(|pane| {
			let Some(SessionHandle::Acp(chat)) = pane.chat_session() else {
				return None;
			};
			let (agent, session) = chat.split_once(':')?;
			Some(OpenSession {
				agent:   agent.to_owned(),
				session: session.to_owned(),
				working: pane.working,
				here:    me == Some(pane.pane),
			})
		})
		.collect();
	Some(chats)
}

/// Opens the checkout in the chat's session. A remote window follows
/// session edits too, while only local windows take control lines.
pub(super) fn git(dir: &Path) -> Result<(), String> {
	let _span = tracing::debug_span!("acp_open_git").entered();
	let socket = std::env::var_os(PANE_SOCKET_ENV)
		.filter(|socket| !socket.is_empty())
		.ok_or_else(|| stencil_i18n::tr!("cli.acp_open.no_window").into_owned())?;
	let socket = Path::new(&socket);
	Script::connect_here_in(socket)
		.and_then(|mut script| script.open_git(dir, script::pane_here(socket)))
		.map(drop)
		.map_err(|error| error.to_string())
}
