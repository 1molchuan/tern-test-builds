//! What a `tern record` recording starts from ([`crate::record::Start`]):
//! the hosts and every pane's mirror, as the session holds them.

use super::Session;
use crate::record::{StartHost, StartPane};

impl Session {
	/// Every host the window shows (its client's number in the recording,
	/// the structure last published to it) and every pane's mirror: a
	/// recording's start, taken on the window's thread.
	pub fn recording_start(&self) -> (Vec<StartHost>, Vec<StartPane>) {
		let hosts = self
			.hosts()
			.iter()
			.map(|h| StartHost {
				host:      h.id,
				name:      h.name.clone(),
				address:   h.address().to_owned(),
				client:    h.client.as_ref().map(crate::daemon::client::Client::recording_number),
				structure: h.published.clone(),
			})
			.collect();
		let panes = self
			.panes
			.iter()
			.filter_map(|p| {
				let screen = p.term.as_ref()?.screen();
				Some(StartPane {
					id:      p.id,
					title:   p.label(),
					cwd:     p.cwd.clone(),
					cols:    usize::from(screen.cols()),
					rows:    usize::from(screen.rows()),
					screen:  screen.save(),
					history: screen.save_history(),
				})
			})
			.collect();
		(hosts, panes)
	}
}
