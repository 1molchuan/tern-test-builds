//! What language servers find wrong with the files a chat's agent edited
//! ([`tern_acpchat::diagnostics`]), asked of the daemon the chat's pane runs
//! in: its file hub shares one server per workspace between every chat and
//! editor of this machine ([`crate::files::problems`]).
//!
//! The chat, its agent and the daemon run on one machine, so the server reads
//! the files the agent wrote. Outside a daemon pane nothing is followed.
//!
//! One thread serves the chat. It holds a connection only while it follows a
//! file; a daemon that is gone, too old or without a server for the file
//! leaves the cards as they are.

use std::path::Path;

use flume::{Receiver, Sender};
use stencil_thread::{Builder, Qos};
use tern_acpchat::diagnostics::{DiagnosticsHook, Watch};

use crate::{
	daemon::{client::Client, identity::PANE_SOCKET_ENV, wire::ClientKind},
	files::{
		client::Inbound,
		problems::METHOD,
		wire::{Reply, Request},
	},
};

/// Sends the hub a request; dropped, it hangs up.
type Ask = Box<dyn Fn(Request)>;

/// Follows files over this pane's daemon; `None` outside a daemon pane.
pub(super) fn hook() -> Option<DiagnosticsHook> {
	let socket = std::env::var_os(PANE_SOCKET_ENV).filter(|socket| !socket.is_empty())?;
	let (tx, watches) = flume::unbounded();
	Builder::new("acp-diagnostics", Qos::Utility)
		.spawn(move || run(&watches, |heard| connect(Path::new(&socket), heard)))
		.map_err(|error| tracing::warn!(%error, "cannot follow edited files"))
		.ok()?;
	Some(Box::new(move |watch| {
		let _ = tx.send(watch);
	}))
}

/// A connection to the daemon at `socket`, what its hub says going to `heard`.
fn connect(socket: &Path, heard: Sender<Inbound>) -> Option<Ask> {
	/// Hangs up when dropped: the client's reader keeps it open otherwise.
	struct Link(Client);

	impl Drop for Link {
		fn drop(&mut self) {
			self.0.clone().detach();
		}
	}

	let (client, _) = Client::connect_as(socket, ClientKind::Cli, "")
		.map_err(|error| tracing::debug!(%error, "no daemon to check edited files"))
		.ok()?;
	client.set_files(Some(std::sync::Arc::new(move |inbound| {
		let _ = heard.send(inbound);
	})));
	let link = Link(client);
	Some(Box::new(move |request| link.0.file(request)))
}

/// Follows each of `watches` until the chat is gone, connecting while there
/// is something to follow.
fn run(watches: &Receiver<Watch>, connect: impl Fn(Sender<Inbound>) -> Option<Ask>) {
	while let Ok(first) = watches.recv() {
		let (tx, heard) = flume::unbounded();
		if let Some(ask) = connect(tx) {
			serve(first, watches, &heard, &ask);
		}
	}
}

/// Follows `first` and what else `watches` brings, until nothing is left to
/// follow or the hub is gone.
fn serve(first: Watch, watches: &Receiver<Watch>, heard: &Receiver<Inbound>, ask: &Ask) {
	enum Woke {
		Watch(Result<Watch, flume::RecvError>),
		Heard(Result<Inbound, flume::RecvError>),
		Stopped(u64),
	}
	let mut followed: Vec<(u64, Watch)> = Vec::new();
	let mut last = 0;
	let mut next = Some(first);
	loop {
		if let Some(watch) = next.take() {
			last += 1;
			ask(Request::LspRequest {
				id:          last,
				handle:      0,
				path:        Some(watch.path.to_string_lossy().into_owned()),
				method:      METHOD.to_owned(),
				params_json: String::new(),
			});
			followed.push((last, watch));
		}
		if followed.is_empty() {
			return;
		}
		let mut select = flume::Selector::new()
			.recv(watches, Woke::Watch)
			.recv(heard, Woke::Heard);
		for (id, watch) in &followed {
			select = select.recv(&watch.stop, |_| Woke::Stopped(*id));
		}
		match select.wait() {
			Woke::Watch(Ok(watch)) => next = Some(watch),
			Woke::Heard(Ok(Inbound::Reply(Reply::LspResponse { id, ok, payload_json }))) => {
				let Some(at) = followed.iter().position(|(followed, _)| *followed == id) else {
					continue;
				};
				if !ok {
					tracing::debug!(why = %payload_json, "an edited file is no longer followed");
					followed.swap_remove(at);
					continue;
				}
				match serde_json::from_str(&payload_json) {
					Ok(problems) => (followed[at].1.report)(problems),
					Err(error) => tracing::warn!(%error, "cannot read an edited file's problems"),
				}
			},
			Woke::Heard(Ok(Inbound::Reply(_) | Inbound::Up)) => {},
			Woke::Watch(Err(_)) | Woke::Heard(Ok(Inbound::Down | Inbound::Lost) | Err(_)) => return,
			Woke::Stopped(id) => {
				ask(Request::LspCancel { id });
				followed.retain(|(followed, _)| *followed != id);
			},
		}
	}
}

#[cfg(test)]
mod tests {
	use std::{path::PathBuf, sync::Arc, time::Duration};

	use tern_acpchat::diagnostics::Problem;

	use super::*;
	use crate::files::hub::{Access, Hub, Sink};

	/// A hub that starts `server` for Rust files, and a chat's follower on it.
	fn follower(server: stencil_lsp::LspConfig) -> Sender<Watch> {
		let hub = Arc::new(Hub::start(None).expect("a hub"));
		let window = hub.attach(Access::Edit, Sink::Values(Arc::new(|_| {})));
		hub.request(window, Request::LspConfig { config: server });
		let (tx, watches) = flume::unbounded();
		Builder::new("test-follower", Qos::User)
			.spawn(move || {
				run(&watches, |heard| {
					let hub = Arc::clone(&hub);
					let sink = Sink::Values(Arc::new(move |reply| {
						let _ = heard.send(Inbound::Reply(reply));
					}));
					let conn = hub.attach(Access::View, sink);
					Some(Box::new(move |request| hub.request(conn, request)))
				});
			})
			.expect("a thread");
		tx
	}

	/// Follows `path`: what is found in it, and what stops that.
	fn watch(follower: &Sender<Watch>, path: PathBuf) -> (Receiver<Vec<Problem>>, Sender<()>) {
		let (found, problems) = flume::unbounded();
		let (alive, stop) = flume::bounded(0);
		let report = Box::new(move |problems| {
			let _ = found.send(problems);
		});
		follower
			.send(Watch { path, report, stop })
			.expect("the follower");
		(problems, alive)
	}

	fn crate_with(text: &str) -> (tempfile::TempDir, PathBuf) {
		let dir = tempfile::tempdir().expect("a folder");
		std::fs::write(dir.path().join("Cargo.toml"), "").expect("the manifest");
		let path = dir.path().join("lib.rs");
		std::fs::write(&path, text).expect("the file");
		(dir, path)
	}

	const PATIENCE: Duration = Duration::from_secs(60);

	#[test]
	fn an_edited_files_errors_arrive_and_the_next_edit_brings_its_own() {
		let (_dir, path) = crate_with("fn a() {}\n\u{1f642} BAD\n");
		let follower = follower(crate::files::tests::mock_lsp());
		let (problems, alive) = watch(&follower, path.clone());
		let found = problems.recv_timeout(PATIENCE).expect("the first edit's");
		assert_eq!(found, [Problem {
			error:   true,
			line:    2,
			col:     3,
			message: "found BAD".into(),
			source:  Some("mock".into()),
			code:    Some("E1".into()),
		}]);
		// The next edit takes over; the server it shares sees the new text.
		drop(alive);
		std::fs::write(&path, "fn a() {}\n").expect("the fix");
		let (fixed, _alive) = watch(&follower, path);
		assert_eq!(fixed.recv_timeout(PATIENCE), Ok(Vec::new()));
		assert!(problems.is_empty(), "the first edit hears nothing more");
	}

	#[test]
	fn a_file_no_installed_server_checks_ends_quietly() {
		let (_dir, path) = crate_with("BAD\n");
		let mut missing = crate::files::tests::mock_lsp();
		let server = missing.servers.get_mut("rust").expect("the mock");
		server.command = Some("/no/such/language-server".into());
		let follower = follower(missing);
		let (problems, _alive) = watch(&follower, path);
		assert_eq!(
			problems.recv_timeout(PATIENCE),
			Err(flume::RecvTimeoutError::Disconnected),
			"nothing found, and no longer followed"
		);
	}
}
