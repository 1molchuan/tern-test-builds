//! Handing a program pane from one of this process's windows to another
//! ([`Handoff`]): the quick terminal keeping its shell as a tab of the main
//! window, say.
//!
//! The program never stops: it runs in this machine's daemon, which both
//! windows attach to under window keys of their own. The giving window
//! takes the pane out of its structure ([`Session::release_pane`]) and
//! forgets its mirror without ending it; the taking window puts it in a new
//! tab ([`Session::adopt_pane`]) and publishes a structure naming it. The
//! daemon then moves the pane to the taking window's key and lists it to
//! that key's windows again ([`crate::daemon::wire::HANDOFF_LEVEL`]),
//! which sync its screen and scrollback as for any pane they run, while
//! the giving key's windows hear no more of it.

use super::{Pane, Session, Tab, hosts, pip};
use crate::{layout::Node, limits::Limits};

/// A program pane on its way from one of this process's windows to another
/// ([`Session::release_pane`] → [`Session::adopt_pane`]).
///
/// It holds the pane as the giving window knew it (directory, command,
/// title, alerts, note) without its terminal: the taking window's own
/// daemon connection brings the screen. Dropped instead of adopted, the
/// program runs on in the daemon, out of every window.
#[must_use = "a pane released and never adopted runs on out of every window"]
pub struct Handoff {
	/// The pane, its terminal dropped.
	pane: Pane,
}

impl Session {
	/// Takes pane `pane` (tagged id) out of this window without ending its
	/// program and publishes the structure without it. If it was its tab's
	/// only block the tab goes; if that leaves the window without a tab, a
	/// fresh shell tab takes its place (the window never closes for it).
	/// `None`, changing nothing, for an unknown id, another host's pane, or a
	/// block that runs no program here (file, browser, git, … blocks).
	///
	/// The view calls it to move a pane to another window of this process
	/// (the quick terminal's ⌘⏎ keeping its shell in the main window), then
	/// [`Session::adopt_pane`] on that window. Only a pane this machine's
	/// daemon runs can move, and only on a daemon that lists it to its new
	/// window ([`crate::daemon::client::Client::hands_off`]): `None` too for
	/// a window without one, a program that exited or could not start, and a
	/// pane whose tmux client Tern follows (its mirrors stay with this
	/// window's key).
	pub fn release_pane(&mut self, pane: u64) -> Option<Handoff> {
		let p = self.pane(pane)?;
		if hosts::host_of(pane) != hosts::LOCAL
			|| !p.body.is_program()
			|| !p.alive()
			|| p.tmux.is_some()
		{
			return None;
		}
		let daemon = self
			.host(hosts::LOCAL)
			.and_then(|h| h.client.as_ref())
			.is_some_and(crate::daemon::client::Client::hands_off);
		if !daemon {
			return None;
		}
		let space = self.pane_space(pane)?;
		tracing::debug!(id = pane, space, "pane released to another window");
		// A block opened over a pane gives that pane its slot back.
		if !self.uncover(pane) {
			match self.tab_of(pane) {
				Some(at) => {
					let tab = &self.tabs[at];
					let lone = tab.root == Node::Leaf(pane);
					let leaf = tab.pip(pane).is_none() && tab.glimpse.is_none_or(|g| g.pane != pane);
					if lone {
						if !self.hand_over_pips(at, pane, pip::OVER_MOVED) {
							self.remove_tab(at);
						}
					} else {
						if leaf {
							self.hand_over_pips(at, pane, pip::OVER_MOVED);
						}
						self.detach(pane);
					}
				},
				None => {
					self.unpark(pane);
				},
			}
		}
		self
			.covers
			.retain(|&(block, under)| block != pane && under != pane);
		let at = self.panes.iter().position(|p| p.id == pane)?;
		let mut moving = self.panes.remove(at);
		moving.term = None;
		self.let_go(pane);
		self
			.plugin_events
			.push(crate::plugins::Event::PaneClosed { pane });
		if self.tabs.is_empty() {
			let cwd = self.tab_dir();
			self.open_tab_running(self.space, cwd, None);
		}
		self.touch();
		self.publish();
		Some(Handoff { pane: moving })
	}

	/// Shows `handoff`'s pane in a new tab of this window's current session,
	/// focused, and publishes it; its screen comes from this window's own
	/// daemon connection as the daemon moves the pane to this window's key.
	///
	/// The view calls it on the window a pane goes to, with what
	/// [`Session::release_pane`] gave on the window it left. The pane waits
	/// without a terminal (never started here: its program runs in the
	/// daemon) until the daemon lists it to this window, which then syncs
	/// its screen and scrollback ([`Session::poll`] puts them on it). A
	/// current session on another host gives way to this machine's first
	/// session (a new one when there is none): the program runs here. A
	/// window without this machine's daemon cannot show it: the program
	/// runs on out of every window, and the miss is logged.
	pub fn adopt_pane(&mut self, handoff: Handoff) {
		let Handoff { pane } = handoff;
		let id = pane.id;
		if self.pane(id).is_some() {
			self.focus(id);
			return;
		}
		let Some(daemon) = self.host(hosts::LOCAL).and_then(|h| h.client.as_ref()) else {
			tracing::warn!(id, "no daemon here to show the pane handed over: it runs on unseen");
			return;
		};
		// A mirror left from an earlier stay here starts over.
		daemon.forget(hosts::native(id));
		let space = if hosts::host_of(self.space) == hosts::LOCAL {
			self.space
		} else {
			let first = self.host_spaces(hosts::LOCAL).first().map(|s| s.id);
			first.unwrap_or_else(|| self.new_space_on(hosts::LOCAL, None))
		};
		self.push_pane(pane);
		let tab = self.id_on(hosts::LOCAL);
		tracing::debug!(id = tab, pane = id, space, "tab created for a pane handed over");
		self
			.plugin_events
			.push(crate::plugins::Event::TabCreated { tab });
		self.tabs.push(Tab {
			id: tab,
			space,
			name: None,
			color: None,
			limits: Limits::NONE,
			root: Node::Leaf(id),
			focus: id,
			zoomed: false,
			pips: Vec::new(),
			glimpse: None,
		});
		self.focus(id);
		self.publish();
	}
}

#[cfg(all(test, not(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))))]
mod tests {
	use std::sync::Arc;

	use bytes::Bytes;
	use parking_lot::Mutex;
	use stencil_thread::Wake;

	use super::*;
	use crate::{
		daemon::{
			client::{self, Client, Welcome},
			identity::Identity,
			wire::{HANDOFF_LEVEL, Reply, Request},
		},
		session::{attach::Structure, file::Where},
		settings::Settings,
	};

	/// A window of key `key` attached to a daemon of the handoff level that
	/// kept nothing for it (a fresh shell tab), its ids from block `ids`;
	/// what it sends is recorded.
	fn window(key: &str, ids: u64) -> (Session, Client, Arc<Mutex<Vec<Request>>>) {
		let (client, sent) = client::recording(HANDOFF_LEVEL, None);
		let welcome = Welcome {
			ids,
			layout: None,
			identity: Identity::local(),
			conn: 1,
			build: None,
			version: HANDOFF_LEVEL,
			plugins: None,
			window: Some(key.to_owned()),
		};
		let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
		let mut s = Session::new(settings, std::env::temp_dir(), true);
		s.set_window_key(key.to_owned());
		s.attach(client.clone(), welcome);
		s.set_wake(Wake::Noop);
		(s, client, sent)
	}

	/// The panes (native ids) the last structure in `sent` names.
	fn published(sent: &Mutex<Vec<Request>>) -> Vec<u64> {
		let sent = sent.lock();
		let json = sent
			.iter()
			.rev()
			.find_map(|r| match r {
				Request::Layout(json) => Some(json.clone()),
				_ => None,
			})
			.expect("a structure published");
		let structure: Structure = serde_json::from_str(&json).expect("a structure");
		structure.panes.iter().map(|p| p.id).collect()
	}

	/// Whether `sent` started or ended pane `pane` (native id).
	fn touched(sent: &Mutex<Vec<Request>>, pane: u64) -> bool {
		sent.lock().iter().any(|r| match r {
			Request::Spawn(spawn) => spawn.pane == pane,
			Request::Kill { pane: p } => *p == pane,
			_ => false,
		})
	}

	/// The quick terminal's shell kept in the main window: the quick window
	/// lets it go without ending it and gets a fresh shell; the main window
	/// shows it focused in a tab of its own, never starts it, and takes its
	/// screen once its daemon lists the pane to it.
	#[test]
	fn a_pane_handed_to_another_window_runs_on_and_takes_its_screen_there() {
		let (mut quick, quick_client, quick_sent) = window("quick", 1 << 20);
		let (mut main, main_client, main_sent) = window("", 2 << 20);
		let kept = quick.focus_id().expect("the quick window's shell");
		let own = main.focus_id().expect("the main window's shell");
		assert_ne!(kept, own, "each window takes ids from a block of its own");
		let native = hosts::native(kept);
		// Each window starts its shell: its daemon runs none yet.
		for (s, client) in [(&mut quick, &quick_client), (&mut main, &main_client)] {
			client.hear(Reply::Panes { epoch: 1, panes: Vec::new() });
			s.poll();
		}
		assert!(quick.pane(kept).is_some_and(|p| p.term.is_some()), "the shell runs");
		// Blocks that run no program here stay.
		let web = quick.new_browser("https://example.com/", Where::Beside);
		assert!(quick.release_pane(web).is_none());
		assert!(quick.release_pane(own).is_none(), "another window's pane");
		quick.close_pane(web);

		quick_sent.lock().clear();
		let handoff = quick.release_pane(kept).expect("the shell goes");
		assert!(quick.pane(kept).is_none());
		assert!(quick.release_pane(kept).is_none(), "gone from here");
		let fresh = quick.focus_id().expect("a fresh shell in its place");
		assert_ne!(fresh, kept);
		assert!(quick.pane(fresh).is_some_and(|p| p.command.is_none()));
		assert!(touched(&quick_sent, hosts::native(fresh)), "the fresh shell starts");
		assert!(!published(&quick_sent).contains(&native));
		quick.poll();

		main.adopt_pane(handoff);
		assert_eq!(main.focus_id(), Some(kept));
		assert_eq!(main.tab().map(|t| &t.root), Some(&Node::Leaf(kept)));
		assert_eq!(main.tabs.len(), 2, "a tab of its own");
		assert!(published(&main_sent).contains(&native));
		main.poll();
		assert!(main.pane(kept).is_some_and(|p| p.term.is_none()), "it waits for its screen");

		// The daemon took it for the main window's key.
		main_client.hear(Reply::Panes { epoch: 1, panes: vec![hosts::native(own), native] });
		main.poll();
		let asked = main_sent
			.lock()
			.iter()
			.any(|r| matches!(r, Request::Sync { pane, .. } if *pane == native));
		assert!(asked, "its screen is asked for");
		let screen = stencil_term::Screen::with_config(80, 24, stencil_term::Config::default());
		main_client.hear(Reply::Snapshot {
			pane:      native,
			cols:      80,
			rows:      24,
			exited:    None,
			keep_open: false,
			screen:    Bytes::from(screen.save()),
		});
		main_client.hear(Reply::Synced {
			pane:       native,
			seq:        3,
			lines:      0,
			replayed:   false,
			gone:       false,
			generation: 0,
		});
		main.poll();
		assert!(main.pane(kept).is_some_and(|p| p.term.is_some()), "it shows its screen");
		assert!(!touched(&quick_sent, native), "never ended where it was");
		assert!(!touched(&main_sent, native), "never started where it went");
	}
}
