//! Sounds ([`crate::Sound`]) through the waveform audio API: a `waveOut`
//! device per window and key on the wave mapper (which converts to the
//! output's format), playing the sound's PCM scaled by its volume
//! ([`Pcm::scaled`]). The device reports each buffer it returns to the
//! window (`CALLBACK_WINDOW`, `MM_WOM_DONE`, see [`returned`]): a looped
//! sound keeps two buffers over its samples queued and queues each again as
//! it returns, so it plays gaplessly until stopped; a one-shot sound's
//! device closes once its buffer returns. Playing under a key replaces what
//! plays there; stopping a key or closing its window stops and frees its
//! device.

use std::{cell::RefCell, ptr};

use windows_sys::{
	Win32::{
		Foundation::{HWND, LPARAM, WPARAM},
		Media::{
			Audio::{
				CALLBACK_WINDOW, HWAVEOUT, WAVE_FORMAT_PCM, WAVE_MAPPER, WAVEFORMATEX, WAVEHDR,
				WHDR_DONE, waveOutClose, waveOutGetErrorTextW, waveOutOpen, waveOutPrepareHeader,
				waveOutReset, waveOutUnprepareHeader, waveOutWrite,
			},
			MMSYSERR_NOERROR,
		},
	},
	core::PSTR,
};

use super::accessory;
use crate::{HostError, Sound, wav::Pcm};

/// `cbwh` of the `waveOut` header calls.
const HEADER_SIZE: u32 = size_of::<WAVEHDR>() as u32;

/// A window's device playing a sound under a key.
struct Player {
	/// The window the device reports to.
	owner:   HWND,
	/// The app's key.
	key:     &'static str,
	/// The open device.
	device:  HWAVEOUT,
	/// Plays until stopped.
	looped:  bool,
	/// The buffers queued on `device`, each over all of `samples`; boxed, so
	/// they stay put while the device holds them.
	headers: Box<[WAVEHDR]>,
	/// The scaled samples the buffers play; boxed, never touched while the
	/// device plays them, and freed only after it closed (field order).
	samples: Box<[i16]>,
}

impl Drop for Player {
	fn drop(&mut self) {
		// SAFETY: the device this player opened. Resetting it returns every
		// queued buffer (marked done), so each header can be unprepared (an
		// unprepared one is left alone) before the device closes and the
		// samples go.
		unsafe {
			waveOutReset(self.device);
			for header in &mut self.headers {
				waveOutUnprepareHeader(self.device, header, HEADER_SIZE);
			}
			waveOutClose(self.device);
		}
	}
}

thread_local! {
	/// Every window's players; windows' thread only.
	static PLAYERS: RefCell<Vec<Player>> = const { RefCell::new(Vec::new()) };
}

/// Plays `sound` under `key` for window `owner`, replacing what plays
/// there.
pub fn play(owner: HWND, key: &'static str, sound: Sound) -> Result<(), HostError> {
	stop(owner, key);
	let failed = |reason: String| {
		HostError::Failed(stencil_i18n::tr!(
			"sound_error.cannot_play_reason",
			key = key,
			reason = reason
		))
	};
	let pcm = Pcm::parse(sound.data).map_err(|error| failed(error.to_string()))?;
	let samples = pcm.scaled(sound.clamped_volume()).into_boxed_slice();
	if samples.is_empty() {
		return Ok(());
	}
	let length = u32::try_from(size_of_val(&*samples)).map_err(|_| failed("too long".into()))?;
	let (block, bytes_per_second) = accessory::wave_format(pcm.channels, pcm.sample_rate);
	let format = WAVEFORMATEX {
		wFormatTag:      WAVE_FORMAT_PCM as u16,
		nChannels:       pcm.channels,
		nSamplesPerSec:  pcm.sample_rate,
		nAvgBytesPerSec: bytes_per_second,
		nBlockAlign:     block,
		wBitsPerSample:  16,
		cbSize:          0,
	};
	let mut device: HWAVEOUT = ptr::null_mut();
	// SAFETY: `format` describes the samples; the device reports to `owner`,
	// a window of this thread.
	let opened =
		unsafe { waveOutOpen(&mut device, WAVE_MAPPER, &format, owner as usize, 0, CALLBACK_WINDOW) };
	check(opened).map_err(failed)?;
	// From here on the player closes the device when dropped, on error too.
	let mut player =
		Player { owner, key, device, looped: sound.looped, headers: Box::new([]), samples };
	let data: PSTR = player.samples.as_ptr().cast_mut().cast();
	player.headers = (0..accessory::buffers(sound.looped))
		.map(|_| WAVEHDR { lpData: data, dwBufferLength: length, ..WAVEHDR::default() })
		.collect();
	for header in &mut player.headers {
		// SAFETY: a fresh header of this device over `player.samples`, which
		// the device stops reading before they are freed (`Player`'s drop).
		check(unsafe { waveOutPrepareHeader(device, header, HEADER_SIZE) }).map_err(failed)?;
		// SAFETY: as above, now prepared.
		check(unsafe { waveOutWrite(device, header, HEADER_SIZE) }).map_err(failed)?;
	}
	PLAYERS.with_borrow_mut(|players| players.push(player));
	Ok(())
}

/// Stops and frees what plays under `key` for window `owner`.
pub fn stop(owner: HWND, key: &'static str) {
	let stopped: Vec<Player> = PLAYERS.with_borrow_mut(|players| {
		players
			.extract_if(.., |p| p.owner == owner && p.key == key)
			.collect()
	});
	drop(stopped);
}

/// Stops and frees the players of window `owner` (it is closing).
pub fn window_closed(owner: HWND) {
	let closed: Vec<Player> =
		PLAYERS.with_borrow_mut(|players| players.extract_if(.., |p| p.owner == owner).collect());
	drop(closed);
}

/// `MM_WOM_DONE`: `device` returned the buffer of `header`. A looped
/// sound's buffer is queued again; a one-shot sound whose buffers all
/// returned is freed. Messages a stopped device posted while it was reset
/// find no player (or, for a device reopened at the same address, a header
/// not done yet) and are ignored.
pub fn returned(device: WPARAM, header: LPARAM) {
	let finished = PLAYERS.with_borrow_mut(|players| {
		let at = players.iter().position(|p| p.device as usize == device)?;
		let player = &mut players[at];
		let done = player
			.headers
			.iter_mut()
			.find(|h| ptr::from_ref::<WAVEHDR>(h) as isize == header)?;
		if done.dwFlags & WHDR_DONE == 0 {
			return None;
		}
		if player.looped {
			// SAFETY: a prepared header of this device, which returned it.
			let queued = unsafe { waveOutWrite(player.device, done, HEADER_SIZE) };
			if let Err(error) = check(queued) {
				tracing::warn!(key = player.key, %error, "a looped sound stopped");
			}
			return None;
		}
		player
			.headers
			.iter()
			.all(|h| h.dwFlags & WHDR_DONE != 0)
			.then(|| players.swap_remove(at))
	});
	drop(finished);
}

/// `Ok` for `MMSYSERR_NOERROR`, else the system's text for `code`.
fn check(code: u32) -> Result<(), String> {
	if code == MMSYSERR_NOERROR {
		return Ok(());
	}
	let mut text = [0_u16; 256];
	// SAFETY: `text` is writable for its length.
	let found = unsafe { waveOutGetErrorTextW(code, text.as_mut_ptr(), text.len() as u32) };
	let len = text
		.iter()
		.position(|&unit| unit == 0)
		.unwrap_or(text.len());
	Err(if found == MMSYSERR_NOERROR && len > 0 {
		String::from_utf16_lossy(&text[..len])
	} else {
		format!("waveOut error {code}")
	})
}
