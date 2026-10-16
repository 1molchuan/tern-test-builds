//! Tern in a browser tab (wasm32): the native window's document.
//!
//! It attaches through `tern web serve`'s WebSocket
//! ([`crate::daemon::websocket`]) to the session daemon of the machine
//! serving the page, so the tab shows the same sessions, tabs and panes as
//! every window attached there, live.
//!
//! The tab runs no programs and reads no files of its own: its panes, their
//! directories and the listings pickers browse are the daemon's machine's,
//! and its settings live in the page's local storage. Its fonts beyond the
//! ones built in are the daemon's machine's too ([`fonts`]).

pub mod fonts;

use crate::{daemon::websocket, session::Session, settings::Settings, view::Tern};

/// Connects to the daemon at `url` (`ws[s]://…/wire?token=…`) and boots Tern
/// over the sessions it keeps (their screens arrive before this resolves).
///
/// # Errors
/// When the daemon cannot be reached, refuses the tab or the handshake
/// breaks.
#[expect(clippy::future_not_send, reason = "the socket is a JS object of the page's thread")]
#[tracing::instrument(level = "debug", skip_all, name = "web_boot")]
pub async fn boot(url: &str) -> Result<Tern, String> {
	let (client, welcome) = websocket::connect(url).await?;
	let mut session = Session::new(Settings::load(), crate::session::home_dir(), false);
	session.attach(client, welcome);
	let mut app = Tern::new(session);
	fonts::attach(&mut app, url);
	Ok(app)
}
