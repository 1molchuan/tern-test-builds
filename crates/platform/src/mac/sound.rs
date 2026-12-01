//! Sounds ([`crate::Sound`]): an `AVAudioPlayer` per window and key over
//! the sound's static bytes (an `NSData` borrowing them, no copy). Playing
//! under a key replaces what plays there; a key's player is kept (decoded
//! once) and restarted from the top while its bytes stay the same, and
//! released when its window closes.
//!
//! Decoding and starting a player blocks on CoreAudio (hundreds of ms on a
//! cold start), so every player lives on the `mac-sound` worker thread: the
//! main thread only enqueues requests and never waits on them. Failures to
//! decode or play are logged there.

use std::{ptr::NonNull, sync::LazyLock};

use objc2::{AllocAnyThread, rc::Retained};
use objc2_avf_audio::AVAudioPlayer;
use objc2_foundation::NSData;

use super::view::StencilView;
use crate::{HostError, Sound};

/// A window's player under a key.
struct Player {
	/// Address of the view of the window that plays it.
	owner: usize,
	/// The app's key.
	key:   &'static str,
	/// The bytes it decodes.
	data:  &'static [u8],
	/// The player.
	audio: Retained<AVAudioPlayer>,
}

/// A request to the worker.
enum Request {
	Play { owner: usize, key: &'static str, sound: Sound },
	Stop { owner: usize, key: &'static str },
	Closed { owner: usize },
}

/// The worker's queue, started on first use.
static QUEUE: LazyLock<flume::Sender<Request>> = LazyLock::new(|| {
	let (tx, rx) = flume::unbounded::<Request>();
	let spawned = stencil_thread::Builder::new("mac-sound", stencil_thread::Qos::User).spawn(move || {
		let mut players = Vec::new();
		for request in rx.iter() {
			objc2::rc::autoreleasepool(|_| handle(&mut players, request));
		}
	});
	if let Err(error) = spawned {
		tracing::warn!("cannot start the sound thread: {error}");
	}
	tx
});

/// The identity of `owner` among the worker's players.
fn address(owner: &StencilView) -> usize {
	std::ptr::from_ref(owner).addr()
}

/// Plays `sound` under `key` for `owner`'s window, replacing what plays
/// there. Returns at once; decoding and playback happen on the worker.
pub fn play(owner: &StencilView, key: &'static str, sound: Sound) -> Result<(), HostError> {
	send(Request::Play { owner: address(owner), key, sound });
	Ok(())
}

/// Stops what plays under `key` for `owner`'s window (rewound to the top).
pub fn stop(owner: &StencilView, key: &'static str) {
	send(Request::Stop { owner: address(owner), key });
}

/// Stops and releases the players of `owner`'s window (it is closing).
pub fn window_closed(owner: &StencilView) {
	send(Request::Closed { owner: address(owner) });
}

/// Enqueues `request` (dropped when the worker could not start).
fn send(request: Request) {
	let _ = QUEUE.send(request);
}

/// Runs one request on the worker.
fn handle(players: &mut Vec<Player>, request: Request) {
	match request {
		Request::Play { owner, key, sound } => {
			if let Err(error) = start(players, owner, key, sound) {
				tracing::warn!("sound {key}: {error}");
			}
		},
		Request::Stop { owner, key } => {
			if let Some(p) = players.iter().find(|p| p.owner == owner && p.key == key) {
				// SAFETY: playback control on a live player.
				unsafe {
					p.audio.stop();
					p.audio.setCurrentTime(0.0);
				}
			}
		},
		Request::Closed { owner } => players.retain(|p| {
			if p.owner == owner {
				// SAFETY: playback control on a live player.
				unsafe { p.audio.stop() };
			}
			p.owner != owner
		}),
	}
}

/// Plays `sound` under `key` for `owner`, reusing its player while the
/// bytes are the same.
fn start(players: &mut Vec<Player>, owner: usize, key: &'static str, sound: Sound) -> Result<(), HostError> {
	let at = players.iter().position(|p| p.owner == owner && p.key == key);
	let reuse = at.filter(|&at| std::ptr::eq(players[at].data, sound.data));
	let at = match (reuse, at) {
		(Some(at), _) => at,
		(None, previous) => {
			if let Some(previous) = previous {
				// SAFETY: stopping a live player.
				unsafe { players.swap_remove(previous).audio.stop() };
			}
			players.push(Player { owner, key, data: sound.data, audio: player(sound.data)? });
			players.len() - 1
		},
	};
	let player = &players[at].audio;
	// SAFETY: property writes and playback control on a live player.
	let played = unsafe {
		player.stop();
		player.setCurrentTime(0.0);
		player.setNumberOfLoops(if sound.looped { -1 } else { 0 });
		player.setVolume(sound.clamped_volume());
		player.play()
	};
	played.ok_or_else(|| HostError::Failed(stencil_i18n::tr!("sound_error.cannot_play", key = key)))
}

/// A prepared player decoding `data`.
fn player(data: &'static [u8]) -> Result<Retained<AVAudioPlayer>, HostError> {
	// SAFETY: `data` is static, so the bytes outlive the `NSData`, which
	// never frees them (`freeWhenDone` false) nor writes them (immutable).
	let data = unsafe {
		NSData::dataWithBytesNoCopy_length_freeWhenDone(NonNull::from(data).cast(), data.len(), false)
	};
	// SAFETY: initializing a fresh player with valid data.
	let player = unsafe { AVAudioPlayer::initWithData_error(AVAudioPlayer::alloc(), &data) }
		.map_err(|error| HostError::Failed(error.localizedDescription().to_string()))?;
	// SAFETY: preparing a live player.
	unsafe { player.prepareToPlay() };
	Ok(player)
}
