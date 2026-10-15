//! Sounds the app plays from audio compiled into it
//! (`Host::play_sound`, `Host::stop_sound`).
//!
//! Sounds are 16-bit PCM WAV files, the format every host plays: macOS
//! through `AVAudioPlayer`, Windows and Linux through their own backends
//! (`win`, `linux`); iOS and the web play nothing.

use std::fmt;

/// A sound to play: encoded audio and how to play it.
#[derive(Clone, Copy)]
pub struct Sound {
	/// A 16-bit PCM WAV file's bytes, usually `include_bytes!`.
	pub data:   &'static [u8],
	/// Volume, `0.0..=1.0` (clamped; NaN is silent).
	pub volume: f32,
	/// Plays over and over until stopped.
	pub looped: bool,
}

impl Sound {
	/// The volume clamped to `0.0..=1.0`, NaN as `0.0`.
	pub const fn clamped_volume(&self) -> f32 {
		if self.volume.is_nan() {
			0.0
		} else {
			self.volume.clamp(0.0, 1.0)
		}
	}
}

impl fmt::Debug for Sound {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Sound")
			.field("bytes", &self.data.len())
			.field("volume", &self.volume)
			.field("looped", &self.looped)
			.finish()
	}
}

#[cfg(any(target_os = "ios", target_os = "android", target_arch = "wasm32"))]
impl crate::Host {
	/// Plays nothing: iOS, Android and the web play no sounds.
	///
	/// # Errors
	/// Always [`HostError::Unsupported`](crate::HostError::Unsupported).
	pub const fn play_sound(
		&mut self,
		_key: &'static str,
		_sound: Sound,
	) -> Result<(), crate::HostError> {
		Err(crate::HostError::Unsupported)
	}

	/// No-op: iOS and the web play no sounds.
	pub const fn stop_sound(&mut self, _key: &'static str) {}
}
