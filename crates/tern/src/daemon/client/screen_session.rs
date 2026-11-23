//! Screen sharing sessions with the daemon's machine
//! ([`Client::screen_session`]).

use super::*;

/// What a [`ScreenSession`] shares with the reader.
#[derive(Debug, Default)]
pub(super) struct Shown {
	/// Frames decode into it on the connection's thread.
	pub(super) mirror: Mirror,
	/// Its events and the open a reconnect sends again.
	state:             Mutex<ShownState>,
}

/// What a [`Shown`] guards besides its mirror.
#[derive(Debug, Default)]
struct ShownState {
	/// Events but frames, not taken yet.
	events: VecDeque<screen::Event>,
	/// The last [`screen::Request::Open`] sent, its fit updated by every
	/// [`screen::Request::Fit`] since: sent again after a reconnect.
	open:   Option<screen::Open>,
}

impl Shown {
	/// Files an event the host sent: frames decode into the mirror, the
	/// rest wait for [`ScreenSession::try_recv`].
	pub(super) fn file(&self, event: screen::Event) {
		if let Some(event) = self.mirror.apply(event) {
			self.state.lock().events.push_back(event);
		}
	}

	/// Sends session `id` on `shared` the last open again, fitted as last
	/// asked.
	pub(super) fn reconnect(&self, shared: &Shared, id: u64) {
		let open = self.state.lock().open.clone();
		if let Some(open) = open {
			shared.send(&Request::Screen { id, request: screen::Request::Open(open) });
		}
	}
}

/// A screen sharing session with the daemon's machine
/// ([`Client::screen_session`]).
///
/// [`screen::Request`]s go to the host, [`screen::Event::Frame`]s decode
/// into the [`ScreenSession::mirror`] on the connection's thread and every
/// other event waits for [`ScreenSession::try_recv`]. The daemon hosts at
/// most four sessions per connection (another open fails with
/// [`screen::Event::Failed`]). A network link that reconnects re-sends the
/// last [`screen::Request::Open`] (with the last fit asked since), so the
/// host answers as after the first; once the connection is gone for good
/// requests go nowhere and nothing arrives ([`ScreenSession::reattach`]
/// moves the session to the next connection). Dropping it ends the session
/// on the host, which releases every key and button it holds.
#[derive(Debug)]
pub struct ScreenSession {
	/// Its id on the connection.
	id:     u64,
	/// Its mirror, events and last open.
	shown:  Arc<Shown>,
	/// The connection.
	shared: Arc<Shared>,
}

impl ScreenSession {
	/// Sends `request` to the host (an [`screen::Request::Open`], and a
	/// [`screen::Request::Fit`] after it, are remembered for reconnects).
	pub fn send(&self, request: screen::Request) {
		{
			let mut state = self.shown.state.lock();
			match &request {
				screen::Request::Open(open) => state.open = Some(open.clone()),
				screen::Request::Fit(fit) => {
					if let Some(open) = state.open.as_mut() {
						open.fit = *fit;
					}
				},
				screen::Request::Close => state.open = None,
				_ => {},
			}
		}
		self.shared.send(&Request::Screen { id: self.id, request });
	}

	/// The host's screen as the frames received so far drew it.
	pub fn mirror(&self) -> &Mirror {
		&self.shown.mirror
	}

	/// The next event but frames that arrived, if any (frames go to the
	/// [`ScreenSession::mirror`]; [`screen::Event::Started`] comes here too).
	pub fn try_recv(&self) -> Option<screen::Event> {
		self.shown.state.lock().events.pop_front()
	}

	/// Moves the session to `client`, a new connection to the same daemon
	/// (after [`Update::Lost`], a redial reached it again): the last
	/// [`screen::Request::Open`] goes out again (fitted as last asked), so
	/// the host answers as after the first.
	pub fn reattach(&mut self, client: &Client) {
		if Arc::ptr_eq(&self.shared, &client.shared) {
			return;
		}
		self.shared.subsystems().screens.remove(self.id);
		self.shared = Arc::clone(&client.shared);
		self.id = self
			.shared
			.subsystems()
			.screens
			.insert(Arc::clone(&self.shown));
		self.shown.reconnect(&self.shared, self.id);
	}
}

impl Drop for ScreenSession {
	fn drop(&mut self) {
		self.shared.subsystems().screens.remove(self.id);
		self
			.shared
			.send(&Request::Screen { id: self.id, request: screen::Request::Close });
	}
}

impl Client {
	/// A screen sharing session with the daemon's machine: it shares
	/// nothing until [`ScreenSession::send`] sends
	/// [`screen::Request::Open`]; frames decode into its
	/// [`ScreenSession::mirror`] in the background and every reply wakes the
	/// window; dropping it ends the session.
	pub fn screen_session(&self) -> ScreenSession {
		let shown = Arc::new(Shown::default());
		let id = self.shared.subsystems().screens.insert(Arc::clone(&shown));
		ScreenSession { id, shown, shared: Arc::clone(&self.shared) }
	}
}
