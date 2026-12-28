//! Screen sharing sessions with the daemon's machine
//! ([`Client::screen_session`]): frames draw into a mirror, and optional
//! sound plays locally without going through the window's event queue.

use stencil_platform::audio::LiveOutput;
use stencil_screen::Speaker;

use super::*;

/// What a [`ScreenSession`] shares with the reader.
#[derive(Debug, Default)]
pub(super) struct Shown {
	#[cfg(native)]
	shared:            Weak<Shared>,
	/// Connection lifetime, also checked at pixel commit.
	epoch:             AtomicU64,
	/// The latest complete frame.
	pub(super) mirror: Mirror,
	/// Its events, local sound playback and the open a reconnect sends again.
	state:             Mutex<ShownState>,
}

/// What a [`Shown`] guards besides its mirror.
#[derive(Debug, Default)]
struct ShownState {
	/// Transport generation captured at open/reconnect for all outgoing
	/// requests.
	generation:    u64,
	/// Ignore frames and pointer updates after a failure until the next start.
	failed:        bool,
	closed:        bool,
	#[cfg(native)]
	queue:         Queue,
	#[cfg(all(test, desktop))]
	pause:         Option<(Sender<()>, Receiver<()>)>,
	/// Pending events other than frames and sound packets.
	events:        VecDeque<screen::Event>,
	/// The last [`screen::Request::Open`], updated with the latest fit and
	/// audio settings so a reconnect can send it again.
	open:          Option<screen::Open>,
	/// The buffer that receives Opus packets and produces samples for playback.
	speaker:       Speaker,
	/// Unique even if another connection reuses this screen id.
	audio_epoch:   u64,
	#[cfg(all(test, desktop))]
	manual_output: bool,
	/// Local playback, started only once the host sends sound.
	output:        Option<LiveOutput>,
	/// Whether the last sound request was for a bitrate rather than silence.
	wants_sound:   bool,
	/// A failed output start leaves this session silent.
	output_failed: bool,
}

impl ShownState {
	fn want_sound(&mut self, wanted: bool) {
		if self.wants_sound && !wanted {
			self.output = None;
			self.speaker.clear();
		}
		self.wants_sound = wanted;
	}

	fn send_screen(&mut self, shared: &Shared, id: u64, mut request: screen::Request) {
		static NEXT_AUDIO: AtomicU64 = AtomicU64::new(1);
		if shared.orchestration() < wire::SCREEN_LEVEL {
			match &mut request {
				screen::Request::Open(screen::Open { quality: q, .. })
				| screen::Request::Quality(q)
					if q.codec == screen::Codec::H264 =>
				{
					q.codec = screen::Codec::Jpeg;
				},
				screen::Request::Keyframe(seq) | screen::Request::Recover(seq) => {
					request = screen::Request::Ack(*seq);
				},
				_ => {},
			}
		}
		let epoch = if matches!(request, screen::Request::Open(_) | screen::Request::Audio(_)) {
			self.audio_epoch = if self.wants_sound {
				NEXT_AUDIO.fetch_add(1, Ordering::Relaxed)
			} else {
				0
			};
			self.audio_epoch
		} else {
			0
		};
		let request = Request::Screen { id, request };
		crate::record::request(shared.recording, &request);
		shared
			.transport
			.send_screen(&request, self.generation, epoch);
	}

	fn play(&mut self, seq: u64, data: &[u8]) {
		if !self.wants_sound || self.output_failed {
			return;
		}
		self.speaker.push(seq, data);
		#[cfg(feature = "screen-bench")]
		if stencil_screen::bench::active() {
			return;
		}
		#[cfg(all(test, desktop))]
		if self.manual_output {
			return;
		}
		if self.output.is_none() {
			let speaker = self.speaker.clone();
			match LiveOutput::start(
				screen::AUDIO_RATE,
				screen::AUDIO_CHANNELS,
				false,
				Box::new(move |out| {
					speaker.pull(out);
					true
				}),
			) {
				Ok(output) => self.output = Some(output),
				Err(error) => {
					tracing::warn!(%error, "cannot play screen sharing sound");
					self.output_failed = true;
					self.speaker.clear();
				},
			}
		}
	}
}

#[cfg(native)]
use tokio::sync::Semaphore;

#[cfg(native)]
pub(in crate::daemon) type Permit = tokio::sync::OwnedSemaphorePermit;
#[cfg(wasm)]
pub(in crate::daemon) type Permit = ();

#[cfg(native)]
#[derive(Debug)]
struct Queue {
	frames:   Arc<Semaphore>,
	barriers: Arc<Semaphore>,
	pending:  VecDeque<(screen::Event, Permit)>,
	running:  bool,
}

#[cfg(native)]
impl Default for Queue {
	fn default() -> Self {
		// Keep decode bounded even when the host pipelines more frames.
		// Separate barrier slots let Fit through when both frame slots are busy.
		Self {
			frames:   Arc::new(Semaphore::new(screen::WINDOW as usize)),
			barriers: Arc::new(Semaphore::new(2)),
			pending:  VecDeque::new(),
			running:  false,
		}
	}
}

#[cfg(native)]
impl Shared {
	/// Validate and enqueue under the same lock as stop, reopen and detach.
	pub(in crate::daemon) fn screen_audio(
		&self,
		id: u64,
		epoch: u64,
		seq: u64,
		data: &[u8],
	) -> bool {
		let Some(shown) = self.subsystems().screens.get(id).cloned() else {
			return false;
		};
		let mut state = shown.state.lock();
		if epoch == 0
			|| state.audio_epoch != epoch
			|| state.closed
			|| state.open.is_none()
			|| !self.pull_current(state.generation)
		{
			return false;
		}
		state.play(seq, data);
		true
	}

	pub(in crate::daemon) fn screen_slots(
		&self,
		id: u64,
		event: &screen::Event,
	) -> Option<Arc<Semaphore>> {
		let shown = self.subsystems().screens.get(id).cloned()?;
		let state = shown.state.lock();
		match event {
			screen::Event::Frame { .. } => Some(state.queue.frames.clone()),
			screen::Event::Started { .. } | screen::Event::Failed(_) => {
				Some(state.queue.barriers.clone())
			},
			_ => None,
		}
	}
}

pub(super) enum Filed {
	Immediate,
	Audio,
	Ignored,
	#[cfg(native)]
	Deferred,
}

impl Shown {
	fn new(shared: &Arc<Shared>) -> Self {
		let generation = shared.meta.pull_gen.load(Ordering::Relaxed);
		Self {
			#[cfg(native)]
			shared: Arc::downgrade(shared),
			#[cfg(target_os = "macos")]
			mirror: Mirror::with_surfaces(),
			state: Mutex::new(ShownState { generation, ..Default::default() }),
			..Default::default()
		}
	}

	pub(super) fn file(self: &Arc<Self>, event: screen::Event, permit: Option<Permit>) -> Filed {
		#[cfg(wasm)]
		let _ = permit;
		let mut state = self.state.lock();
		if state.closed {
			return Filed::Ignored;
		}
		#[cfg(native)]
		if permit.as_ref().is_some_and(|p| p.semaphore().is_closed()) {
			return Filed::Ignored;
		}
		match &event {
			screen::Event::Failed(_) => state.failed = true,
			screen::Event::Started { .. } => state.failed = false,
			screen::Event::Frame { .. }
			| screen::Event::Cursor(_)
			| screen::Event::CursorAt { .. }
				if state.failed =>
			{
				return Filed::Ignored;
			},
			_ => {},
		}
		#[cfg(native)]
		if let Some(permit) = permit {
			state.queue.pending.push_back((event, permit));
			if !state.queue.running {
				state.queue.running = true;
				let epoch = self.epoch.load(Ordering::Relaxed);
				let shown = self.clone();
				drop(state);
				stencil_thread::pool(stencil_thread::Qos::User).spawn(move || shown.run(epoch));
			}
			return Filed::Deferred;
		}
		if let screen::Event::Audio { seq, data } = event {
			state.play(seq, &data);
			return Filed::Audio;
		}
		if let Some(event) = self.mirror.apply(event) {
			state.events.push_back(event);
		}
		Filed::Immediate
	}

	#[cfg(native)]
	fn run(&self, epoch: u64) {
		let current = || self.epoch.load(Ordering::Acquire) == epoch;
		loop {
			let mut state = self.state.lock();
			if !current() {
				return;
			}
			let Some((event, permit)) = state.queue.pending.pop_front() else {
				state.queue.running = false;
				return;
			};
			#[cfg(all(test, desktop))]
			let pause = state.pause.take();
			drop(state);
			#[cfg(all(test, desktop))]
			if let Some((entered, resume)) = pause {
				let _ = entered.send(());
				let _ = resume.recv();
			}
			let event = self.mirror.apply_if(event, current);
			let mut state = self.state.lock();
			if !current() {
				return;
			}
			if let Some(event) = event {
				state.events.push_back(event);
			}
			drop(permit);
			let Some(shared) = self.shared.upgrade() else {
				return;
			};
			shared.notify(Capability::Screen);
			drop(state);
			shared.wake();
		}
	}

	fn invalidate(&self, state: &mut ShownState) {
		self.epoch.fetch_add(1, Ordering::Release);
		#[cfg(native)]
		{
			state.queue.frames.close();
			state.queue.barriers.close();
			state.queue = Queue::default();
		}
		state.failed = false;
		state.audio_epoch = 0;
		state.events.clear();
		state.speaker.clear();
		self.mirror.reset();
	}

	fn retire(&self) -> (Option<screen::Open>, u64) {
		let mut state = self.state.lock();
		state.closed = true;
		self.invalidate(&mut state);
		state.want_sound(false);
		(state.open.take(), state.generation)
	}

	pub(super) fn disconnected(&self) {
		self.invalidate(&mut self.state.lock());
	}

	#[cfg(native)]
	pub(super) fn reconnect(&self, shared: &Shared, id: u64) {
		let mut state = self.state.lock();
		state.generation = shared.meta.pull_gen.load(Ordering::Relaxed);
		if state.closed {
			return;
		}
		self.invalidate(&mut state);
		if let Some(open) = state.open.clone() {
			state.send_screen(shared, id, screen::Request::Open(open));
		}
	}
}

/// A screen sharing session with the daemon's machine
/// ([`Client::screen_session`]).
///
/// [`screen::Request`]s go to the host, [`screen::Event::Frame`]s decode
/// into the [`ScreenSession::mirror`] in the background, and
/// [`screen::Event::Audio`] packets play locally while sound is requested.
/// Other events wait for [`ScreenSession::try_recv`]. The daemon hosts at
/// most four sessions per connection (another open fails with
/// [`screen::Event::Failed`]). A network link that reconnects re-sends the
/// last [`screen::Request::Open`], updated with the latest fit, quality and
/// sound settings. Once the connection is gone for good, requests go nowhere
/// and nothing arrives until [`ScreenSession::reattach`]. Dropping the
/// session stops playback and tells the host to release every held key
/// and button.
#[derive(Debug)]
pub struct ScreenSession {
	/// Its id on the connection.
	id:     u64,
	/// Its mirror, sound playback, events and last open.
	shown:  Arc<Shown>,
	/// The connection.
	shared: Arc<Shared>,
}

impl ScreenSession {
	/// Sends `request` to the host. A reconnect repeats the last
	/// [`screen::Request::Open`] with any subsequent [`screen::Request::Fit`],
	/// [`screen::Request::Quality`] and [`screen::Request::Audio`] settings.
	pub fn send(&self, request: screen::Request) {
		// Keep changes to the remembered open ordered with reconnect's resend.
		let mut state = self.shown.state.lock();
		match &request {
			screen::Request::Ack(seq) => {
				// Only the last completed upload can pay this connection. A
				// queued Ack must also expire if the transport reconnects.
				if self.shown.mirror.drained() == Some(*seq) {
					self
						.shared
						.send_gen(&Request::Screen { id: self.id, request }, state.generation);
				}
				return;
			},
			screen::Request::Open(open) => {
				state.closed = false;
				state.speaker.clear();
				state.want_sound(open.audio.is_some());
				state.open = Some(open.clone());
			},
			screen::Request::Quality(quality) => {
				if let Some(open) = state.open.as_mut() {
					open.quality = *quality;
					// Reconnect may land on an older host. Video is negotiated
					// afresh after its codec list arrives.
					if quality.codec == screen::Codec::H264 {
						open.quality.codec = screen::Codec::Jpeg;
					}
				}
			},
			screen::Request::Fit(fit) => {
				if let Some(open) = state.open.as_mut() {
					open.fit = *fit;
				}
			},
			screen::Request::Audio(audio) => {
				state.want_sound(audio.is_some());
				if let Some(open) = state.open.as_mut() {
					open.audio = *audio;
				}
			},
			screen::Request::Close => {
				state.closed = true;
				self.shown.invalidate(&mut state);
				state.open = None;
				state.want_sound(false);
			},
			_ => {},
		}
		state.send_screen(&self.shared, self.id, request);
	}

	/// Leave room for the nested protobuf length prefixes, tags and session
	/// id. Reject the paste before sending its shortcut with a stale clipboard.
	pub(crate) fn can_paste(&self, bytes: usize) -> bool {
		self
			.shared
			.session
			.lock()
			.input_cap
			.is_none_or(|limit| bytes.saturating_add(32) <= limit)
	}

	/// Keep recovery ordered with reset and scoped to this transport.
	#[cfg(target_os = "macos")]
	pub fn recover_video(&self) {
		let mut state = self.shown.state.lock();
		if let Some(request) = self.shown.mirror.take_repair() {
			state.send_screen(&self.shared, self.id, request);
		}
	}

	/// The host's screen as the frames received so far drew it.
	pub fn mirror(&self) -> &Mirror {
		&self.shown.mirror
	}

	/// The next event, if any. Frames go to the [`ScreenSession::mirror`]
	/// and sound packets go to playback instead.
	pub fn try_recv(&self) -> Option<screen::Event> {
		self.shown.state.lock().events.pop_front()
	}

	/// Moves the session to `client`, a new connection to the same daemon
	/// (after [`Update::Lost`], a redial reached it again): the last
	/// [`screen::Request::Open`] goes out again with the last fit and sound
	/// settings.
	pub fn reattach(&mut self, client: &Client) {
		if Arc::ptr_eq(&self.shared, &client.shared) {
			return;
		}
		let open = self.detach();
		self.shared = Arc::clone(&client.shared);
		self.shown = Arc::new(Shown::new(&self.shared));
		self.id = self
			.shared
			.subsystems()
			.screens
			.insert(Arc::clone(&self.shown));
		if let Some(open) = open {
			self.send(screen::Request::Open(open));
		}
	}

	fn detach(&self) -> Option<screen::Open> {
		self.shared.subsystems().screens.remove(self.id);
		let (open, generation) = self.shown.retire();
		self
			.shared
			.send_gen(&Request::Screen { id: self.id, request: screen::Request::Close }, generation);
		open
	}
}

impl Drop for ScreenSession {
	fn drop(&mut self) {
		self.detach();
	}
}

impl Client {
	/// A screen sharing session with the daemon's machine: it shares
	/// nothing until [`ScreenSession::send`] sends
	/// [`screen::Request::Open`]; frames decode into its
	/// [`ScreenSession::mirror`] in the background and the host's sound plays
	/// if requested. Dropping it ends the session.
	pub fn screen_session(&self) -> ScreenSession {
		let shown = Arc::new(Shown::new(&self.shared));
		let id = self.shared.subsystems().screens.insert(Arc::clone(&shown));
		ScreenSession { id, shown, shared: Arc::clone(&self.shared) }
	}
}

#[cfg(all(test, desktop))]
mod tests {
	use screen::Event;

	use super::*;

	fn start(width: u32) -> Event {
		Event::Started { display: Default::default(), width, height: 1 }
	}

	fn frame(seq: u64, x: u32) -> Event {
		Event::Frame {
			seq,
			tiles: vec![screen::Tile {
				rect: stencil_screen::Rect { x, y: 0, width: 1, height: 1 },
				data: screen::TileData::Solid(stencil_color::Rgb8([seq as u8; 3])),
			}],
		}
	}

	fn queue(session: &ScreenSession, event: Event) {
		let id = session.id;
		let slots = session.shared.screen_slots(id, &event).unwrap();
		let permit = slots.try_acquire_owned().unwrap();
		session
			.shared
			.apply_received(Reply::Screen { id, event }, Some(permit));
	}

	fn pause(session: &ScreenSession) -> (Receiver<()>, Sender<()>) {
		let (entered, wait) = flume::bounded(1);
		let (resume, go) = flume::bounded(1);
		session.shown.state.lock().pause = Some((entered, go));
		(wait, resume)
	}

	fn wakes(client: &Client) -> Receiver<()> {
		let (tx, rx) = flume::unbounded();
		client.set_wake(stencil_thread::Wake::Channel(tx));
		wait(&rx);
		rx
	}

	fn wait(rx: &Receiver<()>) {
		rx.recv_timeout(Duration::from_secs(5)).unwrap();
	}

	#[test]
	fn remote_screen_audio_reorders_conceals_and_rejects_retired_epochs() {
		use screen::Request as Ask;
		let (client, _) = recording(wire::VERSION, None);
		let mut session = client.screen_session();
		let bitrate = std::num::NonZeroU32::new(96);
		let open = Ask::Open(screen::Open { audio: bitrate, ..Default::default() });
		session.send(open.clone());
		let epoch = || session.shown.state.lock().audio_epoch;
		let first = epoch();
		let id = session.id;
		let shared = &client.shared;
		let speaker = {
			let mut state = session.shown.state.lock();
			state.manual_output = true;
			state.speaker.clone()
		};
		let packet = [0xfc, 0x35, 0x87, 0x18, 0x22, 0x47, 0x99, 0x34, 0x40, 0x78, 0x33, 0x88];
		let reference = Speaker::new();
		for seq in [1, 2, 4, 5] {
			reference.push(seq, &packet);
		}
		for seq in [4, 2, 1, 2, 5] {
			shared.screen_audio(id, first, seq, &packet);
		}
		let samples = screen::AUDIO_FRAME * usize::from(screen::AUDIO_CHANNELS) * 5;
		let mut expected = vec![0.0; samples];
		let mut heard = vec![0.0; samples];
		reference.pull(&mut expected);
		speaker.pull(&mut heard);
		assert!(expected.iter().any(|&x| x != 0.0));
		assert_eq!(heard, expected);
		// A packet already concealed cannot replace what was played.
		shared.screen_audio(id, first, 3, &packet);
		reference.pull(&mut expected);
		speaker.pull(&mut heard);
		assert_eq!(heard, expected);
		session.send(Ask::Audio(None));
		assert!(!shared.screen_audio(id, first, 6, &packet));
		session.send(Ask::Audio(bitrate));
		let second = epoch();
		assert!(!shared.screen_audio(id, first, 7, &packet));
		assert!(shared.screen_audio(id, second, 7, &packet));
		session.send(open);
		assert!(!shared.screen_audio(id, second, 8, &packet));
		let third = epoch();
		shared.end_pending("lost");
		assert!(!shared.screen_audio(id, third, 9, &packet));
		shared.reconnected();
		assert!(!shared.screen_audio(id, third, 10, &packet));
		assert!(shared.screen_audio(id, epoch(), 11, &packet));
		let (next, _) = recording(wire::VERSION, None);
		let old = epoch();
		session.reattach(&next);
		assert!(!shared.screen_audio(id, old, 12, &packet));
		assert!(!next.shared.screen_audio(session.id, old, 12, &packet));
		let current = session.shown.state.lock().audio_epoch;
		assert_ne!(current, 0);
		session.send(Ask::Close);
		assert!(!next.shared.screen_audio(session.id, current, 13, &packet));
		drop(session);
		assert!(!next.shared.screen_audio(id, current, 14, &packet));
	}

	#[test]
	fn screen_worker_preserves_deltas_and_wakes_without_network_input() {
		let (client, _) = recording(wire::VERSION, None);
		let session = client.screen_session();
		let rx = wakes(&client);
		queue(&session, start(2));
		wait(&rx);
		assert_eq!(session.try_recv(), Some(start(2)));
		let (entered, resume) = pause(&session);
		queue(&session, frame(1, 0));
		wait(&entered);
		queue(&session, frame(2, 1));
		assert!(
			client
				.shared
				.screen_slots(session.id, &frame(3, 0))
				.unwrap()
				.try_acquire()
				.is_err()
		);
		assert_eq!(
			session
				.mirror()
				.drain(|_, r| assert_eq!(r.pixels, [0, 0, 0, 255, 0, 0, 0, 255])),
			Some(0)
		);
		let inbox = Inbox::new();
		client.shared.panes.lock().map.entry(1).or_default().inbox = Some(inbox.clone());
		client.shared.apply(Reply::Output {
			pane:   1,
			seq:    0,
			bytes:  Bytes::from_static(b"x"),
			credit: 7,
		});
		assert_eq!(inbox.forfeit_credit(), 7);
		assert!(matches!(
			session
				.shown
				.file(Event::Audio { seq: 1, data: vec![] }, None),
			Filed::Audio
		));
		client
			.shared
			.apply(Reply::Screen { id: session.id, event: Event::CursorAt { x: 3., y: 1. } });
		assert_eq!(session.try_recv(), Some(Event::CursorAt { x: 3., y: 1. }));
		resume.send(()).unwrap();
		wait(&rx);
		wait(&rx);
		let mut pixels = vec![];
		assert_eq!(
			session
				.mirror()
				.drain(|_, r| pixels.extend_from_slice(r.pixels)),
			Some(2)
		);
		assert_eq!(pixels, [1, 1, 1, 255, 2, 2, 2, 255]);
	}

	#[test]
	fn screen_failure_follows_frames_and_wakes_the_window() {
		let (client, _) = recording(wire::VERSION, None);
		let session = client.screen_session();
		let bus = CapabilityBus::default();
		let ready = bus.listen(&[Capability::Screen]);
		let (tx, rx) = flume::unbounded();
		bus.set_wake(stencil_thread::Wake::Channel(tx));
		client.set_bus(bus);
		wait(&rx);
		wait(&ready);
		queue(&session, start(1));
		wait(&rx);
		wait(&ready);
		assert_eq!(session.try_recv(), Some(start(1)));
		let (entered, resume) = pause(&session);
		queue(&session, frame(1, 0));
		wait(&entered);
		let failed = Event::Failed(stencil_screen::Failure::new(
			stencil_screen::FailureKind::DisplayGone,
			"gone",
		));
		// The bus coalesces unread notifications. Hold the failure until the
		// frame's own notification and wake have both reached the window.
		let (at_failure, publish_failure) = pause(&session);
		queue(&session, failed.clone());
		queue(&session, frame(2, 0));
		assert!(ready.is_empty());
		assert_eq!(session.try_recv(), None);
		resume.send(()).unwrap();
		wait(&at_failure);
		wait(&rx);
		wait(&ready);
		assert_eq!(session.try_recv(), None);
		publish_failure.send(()).unwrap();
		wait(&rx);
		wait(&ready);
		assert_eq!(session.try_recv(), Some(failed));
		assert_eq!(
			session
				.mirror()
				.drain(|_, r| assert_eq!(r.pixels, [1, 1, 1, 255])),
			Some(1)
		);
	}

	#[test]
	fn screen_fit_with_full_window_delivers_new_full_frame() {
		use screen::Request as Ask;
		stencil_screen::source::force_synthetic();
		let (tx, rx) = flume::unbounded();
		let server = stencil_screen::Server::start_with_options(
			stencil_thread::Wake::Channel(tx),
			stencil_screen::ServerOptions { byte_credit: true, ..Default::default() },
		)
		.unwrap();
		let (client, sent) = recording(wire::VERSION, None);
		let session = client.screen_session();
		let woke = wakes(&client);
		let receive = |start: bool| loop {
			let Some(event) = server.try_recv() else {
				wait(&rx);
				continue;
			};
			if matches!(event, Event::Started { .. }) && start
				|| matches!(event, Event::Frame { .. }) && !start
			{
				queue(&session, event.clone());
				wait(&woke);
				break event;
			}
		};
		server.send(Ask::Open(screen::Open { fit: Some([640, 640]), ..Default::default() }));
		receive(true);
		receive(false);
		server.send(Ask::Text("x".into()));
		receive(false);
		server.send(Ask::Fit(Some([300, 300])));
		receive(true);
		let seq = session
			.mirror()
			.drain(|size, _| assert_eq!(size, [300, 188]))
			.unwrap();
		session.send(Ask::Ack(seq));
		let Some(Request::Screen { request: Ask::Ack(2), .. }) = sent.lock().pop() else {
			panic!("both credits due");
		};
		server.send(Ask::Ack(seq));
		let Event::Frame { seq: 3, tiles } = receive(false) else {
			panic!("expected third frame");
		};
		assert_eq!(
			tiles
				.iter()
				.map(|tile| tile.rect.width * tile.rect.height)
				.sum::<u32>(),
			300 * 188
		);
		assert_eq!(
			session
				.mirror()
				.drain(|size, _| assert_eq!(size, [300, 188])),
			Some(3)
		);
	}

	#[test]
	#[cfg(target_os = "macos")]
	fn screen_keyframe_request_expires_on_reconnect() {
		let (client, sent) = recording(wire::VERSION, None);
		let session = client.screen_session();
		session.send(screen::Request::Open(screen::Open::default()));
		session.mirror().apply(Event::Started {
			display: Default::default(),
			width:   640,
			height:  384,
		});
		let delta = |seq| Event::Frame {
			seq,
			tiles: vec![screen::Tile {
				rect: stencil_screen::Rect { x: 0, y: 0, width: 640, height: 384 },
				data: screen::TileData::H264 { generation: 1, key: false, data: vec![1] },
			}],
		};
		session.mirror().apply(delta(2));
		session.recover_video();
		assert!(matches!(
			sent.lock().last(),
			Some(Request::Screen { request: screen::Request::Keyframe(2), .. })
		));
		session.mirror().apply(delta(3));
		client.shared.end_pending("lost");
		client.shared.reconnected();
		sent.lock().clear();
		session.recover_video();
		assert!(sent.lock().is_empty());
	}

	#[test]
	fn screen_old_peer_uses_tiles() {
		// Stencil's Terns say 0, whatever their level.
		for (orchestration, codec) in [
			(0, screen::Codec::Jpeg),
			(wire::SCREEN_LEVEL - 1, screen::Codec::Jpeg),
			(wire::SCREEN_LEVEL, screen::Codec::H264),
		] {
			let (client, sent) = recording(wire::VERSION, None);
			client.shared.orchestrated(orchestration);
			let session = client.screen_session();
			session.send(screen::Request::Quality(screen::Quality {
				codec: screen::Codec::H264,
				..screen::Quality::LOSSY
			}));
			assert!(
				matches!(sent.lock().last(), Some(Request::Screen { request: screen::Request::Quality(q), .. }) if q.codec == codec),
				"{orchestration}"
			);
		}
	}

	#[test]
	fn screen_reconnect_negotiates_video_again() {
		let (client, sent) = recording(wire::VERSION, None);
		let session = client.screen_session();
		session.send(screen::Request::Open(screen::Open::default()));
		session.send(screen::Request::Quality(screen::Quality {
			codec: screen::Codec::H264,
			..screen::Quality::LOSSY
		}));
		client.shared.end_pending("lost");
		sent.lock().clear();
		client.shared.reconnected();
		assert!(sent.lock().iter().any(|request| {
			matches!(request,
			Request::Screen { request: screen::Request::Open(open), .. }
			if open.quality == screen::Quality::LOSSY
			)
		}));
	}

	#[test]
	fn screen_fit_returns_both_credits_and_reconnect_rejects_old_ack() {
		let (client, sent) = recording(wire::VERSION, None);
		let session = client.screen_session();
		let rx = wakes(&client);
		for event in [start(2), frame(1, 0), frame(2, 1), start(1)] {
			queue(&session, event);
		}
		for _ in 0..4 {
			wait(&rx);
		}
		session.send(screen::Request::Ack(2));
		assert!(sent.lock().is_empty());
		let seq = session
			.mirror()
			.drain(|size, _| assert_eq!(size, [1, 1]))
			.unwrap();
		assert_eq!(seq, 2);
		session.send(screen::Request::Ack(seq));
		assert!(matches!(
			sent.lock().last(),
			Some(Request::Screen { request: screen::Request::Ack(2), .. })
		));
		queue(&session, frame(3, 0));
		queue(&session, start(2));
		queue(&session, frame(4, 1));
		for _ in 0..3 {
			wait(&rx);
		}
		assert_eq!(
			session
				.mirror()
				.drain(|_, r| assert_eq!(r.pixels, [0, 0, 0, 255, 4, 4, 4, 255])),
			Some(4)
		);
		let (entered, resume) = pause(&session);
		queue(&session, frame(5, 0));
		wait(&entered);
		queue(&session, frame(6, 1));
		client.shared.end_pending("lost");
		client.shared.reconnected();
		sent.lock().clear();
		session.send(screen::Request::Ack(4));
		assert!(sent.lock().is_empty());
		resume.send(()).unwrap();
		queue(&session, start(1));
		queue(&session, frame(1, 0));
		wait(&rx);
		wait(&rx);
		assert_eq!(
			session
				.mirror()
				.drain(|_, r| assert_eq!(r.pixels, [1, 1, 1, 255])),
			Some(1)
		);
		assert_eq!(session.try_recv(), Some(start(1)));
	}

	#[test]
	fn screen_reattach_and_drop_retire_blocked_workers() {
		let (client, _) = recording(wire::VERSION, None);
		let (next, _) = recording(wire::VERSION, None);
		let mut session = client.screen_session();
		let rx = wakes(&client);
		let (entered, resume) = pause(&session);
		queue(&session, start(2));
		wait(&entered);
		let old = Arc::downgrade(&session.shown);
		session.reattach(&next);
		resume.send(()).unwrap();
		check(old, rx);
		assert_eq!(session.mirror().size(), None);
		assert_eq!(session.try_recv(), None);

		{
			let rx = wakes(&next);
			let (entered, resume) = pause(&session);
			queue(&session, start(2));
			wait(&entered);
			let old = Arc::downgrade(&session.shown);
			drop(session);
			resume.send(()).unwrap();
			check(old, rx);
		}
		fn check(old: Weak<Shown>, rx: Receiver<()>) {
			let until = Instant::now() + Duration::from_secs(5);
			while old.strong_count() != 0 && Instant::now() < until {
				thread::yield_now();
			}
			assert_eq!(old.strong_count(), 0);
			assert!(rx.is_empty());
		}
	}
}
