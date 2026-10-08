//! Sounds ([`crate::Sound`]): an `AVAudioPlayer` per window and key over
//! the sound's static bytes (an `NSData` borrowing them, no copy). Playing
//! under a key replaces what plays there; a key's player is kept (decoded
//! once) and restarted from the top while its bytes stay the same, and
//! released when its window closes.

use std::{cell::RefCell, mem::ManuallyDrop, ptr::NonNull};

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

thread_local! {
	/// Every window's players, main thread only.
	static PLAYERS: ManuallyDrop<RefCell<Vec<Player>>> =
		const { ManuallyDrop::new(RefCell::new(Vec::new())) };
}

/// The identity of `owner` in [`PLAYERS`].
fn address(owner: &StencilView) -> usize {
	std::ptr::from_ref(owner).addr()
}

/// Plays `sound` under `key` for `owner`'s window, replacing what plays
/// there.
pub fn play(owner: &StencilView, key: &'static str, sound: Sound) -> Result<(), HostError> {
	let owner = address(owner);
	PLAYERS.with(|players| {
		let mut players = players.borrow_mut();
		let at = players
			.iter()
			.position(|p| p.owner == owner && p.key == key);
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
		if played {
			Ok(())
		} else {
			Err(HostError::Failed(format!("cannot play sound `{key}`")))
		}
	})
}

/// Stops what plays under `key` for `owner`'s window (rewound to the top).
pub fn stop(owner: &StencilView, key: &'static str) {
	let owner = address(owner);
	PLAYERS.with(|players| {
		if let Some(p) = players
			.borrow()
			.iter()
			.find(|p| p.owner == owner && p.key == key)
		{
			// SAFETY: playback control on a live player.
			unsafe {
				p.audio.stop();
				p.audio.setCurrentTime(0.0);
			}
		}
	});
}

/// Stops and releases the players of `owner`'s window (it is closing).
pub fn window_closed(owner: &StencilView) {
	let owner = address(owner);
	PLAYERS.with(|players| {
		players.borrow_mut().retain(|p| {
			if p.owner == owner {
				// SAFETY: playback control on a live player.
				unsafe { p.audio.stop() };
			}
			p.owner != owner
		});
	});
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
