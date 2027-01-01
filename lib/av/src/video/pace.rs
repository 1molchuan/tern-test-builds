//! When each frame is shown, for the backends that read frames themselves.
//!
//! A worker decodes into a [`Pacer`], sleeps in [`next_cmd`] until
//! [`Pacer::due`], then publishes what [`Pacer::show`] hands back. The clock
//! runs on across loops, so a pass that starts over is due when the last frame
//! of the one before has had its time, however long going back took.

use std::{
	collections::VecDeque,
	time::{Duration, Instant},
};

use flume::{Receiver, RecvTimeoutError};
use stencil_thread::sleep_until;

/// How long a command may wait for a worker sleeping until its next frame.
const CMD_LATENCY: Duration = Duration::from_millis(20);
/// How late a frame may be shown with the ones after it still keeping to the
/// clock. Past this they are shown from then on, not hurried through.
const MAX_LAG: Duration = Duration::from_millis(100);
/// Frames decoded ahead, and the most bytes they may hold beyond the first.
pub(super) const AHEAD: usize = 3;
const AHEAD_BYTES: usize = 100 << 20;

/// Frames to decode ahead for a clip without sound. One with sound writes it to
/// the device as it decodes, and decodes one frame at a time to keep both
/// together.
pub(super) fn ahead_of(width: u32, height: u32, sound: bool) -> usize {
	if sound {
		return 1;
	}
	let bytes = (width as usize * height as usize * 4).max(1);
	(AHEAD_BYTES / bytes).clamp(1, AHEAD)
}

/// The next command, or [`RecvTimeoutError::Timeout`] once `deadline` passes.
///
/// Not the channel's own timeout, which is late by up to 16 ms on Windows and,
/// on an idle Mac, 128 ms ([`sleep_until`]): every frame would be too.
pub(super) fn next_cmd<T>(
	commands: &Receiver<T>,
	deadline: Instant,
) -> Result<T, RecvTimeoutError> {
	loop {
		if commands.is_disconnected() {
			return Err(RecvTimeoutError::Disconnected);
		}
		if let Ok(cmd) = commands.try_recv() {
			return Ok(cmd);
		}
		let now = Instant::now();
		if now >= deadline {
			return Err(RecvTimeoutError::Timeout);
		}
		sleep_until(deadline.min(now + CMD_LATENCY));
	}
}

/// Decoded frames waiting for their time.
///
/// Positions are seconds of play, not of the clip: they grow from pass to pass.
pub(super) struct Pacer<F> {
	/// Frames ahead of the one shown, and their positions.
	ahead:   VecDeque<(f64, F)>,
	room:    usize,
	/// Position of the clip's zero in the pass being decoded.
	base:    f64,
	/// Position of the frame shown.
	shown:   f64,
	/// A position and the time it is due.
	clock:   (f64, Instant),
	rate:    f32,
	/// What the last frame took to decode.
	cost:    Duration,
	/// Timestamp of the last frame decoded, in the clip.
	decoded: f64,
}

impl<F> Pacer<F> {
	/// Starts with the frame at `pts` shown, to hold `room` more.
	pub(super) fn new(pts: f64, room: usize) -> Self {
		Self {
			ahead: VecDeque::with_capacity(room),
			room,
			base: 0.0,
			shown: pts,
			clock: (pts, Instant::now()),
			rate: 1.0,
			cost: Duration::ZERO,
			decoded: pts,
		}
	}

	/// Drops the frames ahead: the one at `pts` is shown as of now.
	pub(super) fn reset(&mut self, pts: f64) {
		self.ahead.clear();
		self.base = 0.0;
		self.shown = pts;
		self.decoded = pts;
		self.restart();
	}

	/// Runs the clock from the frame shown, as after a pause.
	pub(super) fn restart(&mut self) {
		self.clock = (self.shown, Instant::now());
	}

	pub(super) fn set_rate(&mut self, rate: f32) {
		self.restart();
		self.rate = rate;
	}

	/// Adds the next frame of the pass, which took `cost` to decode.
	pub(super) fn push(&mut self, pts: f64, frame: F, cost: Duration) {
		self.cost = cost;
		self.decoded = pts;
		self.ahead.push_back((self.base + pts, frame));
	}

	/// Adds the first frame of another pass, due once the pass before is over.
	/// Its last frame lasts `last` seconds, or one frame at `fps` if unknown.
	pub(super) fn push_first(&mut self, pts: f64, frame: F, last: Option<f64>, fps: f32) {
		let last = last
			.filter(|secs| secs.is_finite() && *secs > 0.0)
			.unwrap_or_else(|| 1.0 / f64::from(fps.max(1.0)));
		self.base += self.decoded + last - pts;
		self.decoded = pts;
		self.ahead.push_back((self.base + pts, frame));
	}

	/// Whether to decode a frame now: there is room, and it will not hold up
	/// the one due next.
	pub(super) fn wants_frame(&self) -> bool {
		self.due().is_none_or(|due| {
			self.ahead.len() < self.room && Instant::now() + self.cost + self.cost / 2 < due
		})
	}

	/// When the next frame is to be shown.
	pub(super) fn due(&self) -> Option<Instant> {
		let &(at, _) = self.ahead.front()?;
		let (from, wall) = self.clock;
		let after = ((at - from) / f64::from(self.rate)).max(0.0);
		Some(wall + Duration::try_from_secs_f64(after).unwrap_or_default())
	}

	/// The next frame, to be shown now.
	pub(super) fn show(&mut self) -> Option<F> {
		let late = self.due()?.elapsed();
		let frame = self.step()?;
		if late > MAX_LAG {
			self.restart();
		}
		Some(frame)
	}

	/// The next frame, whenever it is due.
	pub(super) fn step(&mut self) -> Option<F> {
		let (at, frame) = self.ahead.pop_front()?;
		self.shown = at;
		Some(frame)
	}

	/// Timestamp in the clip of the last frame decoded.
	pub(super) const fn decoded(&self) -> f64 {
		self.decoded
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	const COST: Duration = Duration::from_millis(1);

	/// Seconds from each frame's time to the next one's, until none is left.
	fn gaps(pacer: &mut Pacer<char>) -> Vec<(char, f64)> {
		let mut last = pacer.clock.1;
		let mut out = Vec::new();
		while let Some(due) = pacer.due() {
			out.push((pacer.step().unwrap(), (due - last).as_secs_f64()));
			last = due;
		}
		out
	}

	fn assert_gaps(got: &[(char, f64)], want: &[(char, f64)]) {
		assert_eq!(got.len(), want.len(), "{got:?}");
		for (got, want) in got.iter().zip(want) {
			assert!(got.0 == want.0 && (got.1 - want.1).abs() < 1e-6, "{got:?}, expected {want:?}");
		}
	}

	#[test]
	fn a_loop_gives_the_last_frame_its_time() {
		// The clip's first frame is at 0.1 s, not zero.
		let mut pacer = Pacer::new(0.1, 8);
		pacer.push(0.2, 'b', COST);
		pacer.push(0.7, 'c', COST);
		pacer.push_first(0.1, 'a', Some(0.4), 10.0);
		pacer.push(0.2, 'b', COST);
		pacer.push(0.7, 'c', COST);
		pacer.push_first(0.1, 'a', None, 10.0);
		assert_gaps(&gaps(&mut pacer), &[
			('b', 0.1),
			('c', 0.5),
			('a', 0.4),
			('b', 0.1),
			('c', 0.5),
			('a', 0.1),
		]);
	}

	#[test]
	fn the_rate_changes_what_is_left() {
		let mut pacer = Pacer::new(0.0, 8);
		pacer.set_rate(2.0);
		pacer.push(1.0, 'b', COST);
		pacer.push(3.0, 'c', COST);
		assert_gaps(&gaps(&mut pacer), &[('b', 0.5), ('c', 1.0)]);
	}

	#[test]
	fn a_seek_drops_what_was_decoded_before() {
		let mut pacer = Pacer::new(0.0, 8);
		pacer.push(0.5, 'b', COST);
		pacer.push_first(0.0, 'a', None, 2.0);
		pacer.reset(3.0);
		pacer.push(3.5, 'z', COST);
		assert_gaps(&gaps(&mut pacer), &[('z', 0.5)]);
	}

	#[test]
	fn a_late_frame_moves_the_ones_after_it() {
		let mut pacer = Pacer::new(0.0, 8);
		pacer.push(1.0, 'b', COST);
		pacer.push(1.5, 'c', COST);
		pacer.clock.1 = Instant::now().checked_sub(Duration::from_secs(9)).unwrap();
		let before = Instant::now();
		assert_eq!(pacer.show(), Some('b'));
		assert!(pacer.due().unwrap() >= before + Duration::from_millis(500), "hurried through");
	}

	#[test]
	fn decodes_ahead_only_with_time_and_room() {
		let mut pacer = Pacer::new(0.0, 2);
		assert!(pacer.wants_frame());
		pacer.push(100.0, 'b', Duration::from_secs(90));
		assert!(!pacer.wants_frame(), "the frame due next would wait for it");
		pacer.cost = COST;
		assert!(pacer.wants_frame());
		pacer.push(200.0, 'c', COST);
		assert!(!pacer.wants_frame(), "there is no room");
	}

	#[test]
	fn large_frames_and_sound_are_not_decoded_far_ahead() {
		assert_eq!(ahead_of(1920, 1080, false), 3);
		assert_eq!(ahead_of(3840, 2160, false), 3);
		assert_eq!(ahead_of(7680, 4320, false), 1);
		assert_eq!(ahead_of(1920, 1080, true), 1);
	}
}
