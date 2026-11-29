//! Sounds (`Host::play_sound`) through `PulseAudio`'s simple API,
//! `libpulse-simple.so.0` loaded at run time (`PipeWire` serves it through
//! `pipewire-pulse`): each playing sound has a worker thread writing its
//! 16-bit PCM samples, scaled by its volume, to a playback stream of its
//! own, over and over while it loops. Stopping (or replacing the sound
//! under the same key, or closing the window) flags the worker, which drops
//! what the server buffered and closes the stream within a write
//! ([`LATENCY_MS`]).

use std::{
	cell::RefCell,
	collections::HashMap,
	ffi::{CStr, CString, c_char, c_int, c_void},
	ptr,
	sync::{
		Arc, LazyLock,
		atomic::{AtomicBool, Ordering},
	},
};

use stencil_thread::{Builder, Qos};

use crate::{
	HostError, Sound, app_identity,
	dl::{Library, api},
	wav::Pcm,
};

/// `PA_STREAM_PLAYBACK`.
const PLAYBACK: c_int = 1;
/// `PA_SAMPLE_S16LE`, the WAV files' sample format.
const S16LE: c_int = 3;
/// `PA_SAMPLE_S16NE`: the samples scaled in memory.
const S16NE: c_int = if cfg!(target_endian = "big") {
	4
} else {
	S16LE
};
/// Milliseconds of audio per write, and twice that the server buffers
/// ahead: how late a stop takes effect.
const LATENCY_MS: u32 = 40;

/// `pa_sample_spec`.
#[repr(C)]
struct SampleSpec {
	/// `pa_sample_format_t`.
	format:   c_int,
	/// Frames per second.
	rate:     u32,
	/// Interleaved channels.
	channels: u8,
}

/// `pa_buffer_attr` (`u32::MAX`: the server's default).
#[repr(C)]
struct BufferAttr {
	/// Most bytes the server buffers.
	maxlength: u32,
	/// Bytes the server keeps buffered ahead of playback.
	tlength:   u32,
	/// Bytes buffered before playback starts.
	prebuf:    u32,
	/// Fewest bytes the server asks for at a time.
	minreq:    u32,
	/// Recording only.
	fragsize:  u32,
}

api! {
	/// The functions of `libpulse-simple` (and `pa_strerror` of the
	/// `libpulse` it links).
	struct Pulse {
		fn pa_simple_new(
			*const c_char,
			*const c_char,
			c_int,
			*const c_char,
			*const c_char,
			*const SampleSpec,
			*const c_void,
			*const BufferAttr,
			*mut c_int,
		) -> *mut c_void;
		fn pa_simple_write(*mut c_void, *const c_void, usize, *mut c_int) -> c_int;
		fn pa_simple_drain(*mut c_void, *mut c_int) -> c_int;
		fn pa_simple_flush(*mut c_void, *mut c_int) -> c_int;
		fn pa_simple_free(*mut c_void);
		fn pa_strerror(c_int) -> *const c_char;
	}
}

/// The library, loaded on the first sound; `None` when it is missing.
static PULSE: LazyLock<Option<Pulse>> = LazyLock::new(|| {
	let library = Library::open(&[c"libpulse-simple.so.0"])?;
	Pulse::load(library)
		.inspect_err(|err| tracing::warn!(%err, "libpulse-simple lacks a function"))
		.ok()
});

thread_local! {
	/// The stop flags of the sounds started, by window and key (main
	/// thread only); a worker raises its own flag once it is done.
	static PLAYING: RefCell<HashMap<(u64, &'static str), Arc<AtomicBool>>> =
		RefCell::new(HashMap::new());
}

/// What a worker writes: the file's samples as they are, or scaled.
enum Samples {
	/// The `data` chunk at full volume (little-endian).
	File(&'static [u8]),
	/// Samples scaled by the volume (native-endian).
	Scaled(Vec<i16>),
}

impl Samples {
	/// `pcm`'s samples at `volume`: the file's own at full volume, no copy.
	fn of(pcm: &Pcm<'static>, volume: f32) -> Self {
		if volume >= 1.0 {
			Self::File(pcm.data)
		} else {
			Self::Scaled(pcm.scaled(volume))
		}
	}

	/// The bytes to write.
	fn bytes(&self) -> &[u8] {
		match self {
			Self::File(data) => data,
			Self::Scaled(samples) => bytemuck::cast_slice(samples),
		}
	}

	/// Their `pa_sample_format_t`.
	const fn format(&self) -> c_int {
		match self {
			Self::File(_) => S16LE,
			Self::Scaled(_) => S16NE,
		}
	}
}

/// Bytes of `pcm` per write: [`LATENCY_MS`] of whole frames.
fn chunk_bytes(pcm: &Pcm<'_>) -> usize {
	let frame = usize::from(pcm.channels) * 2;
	let frames = (u64::from(pcm.sample_rate) * u64::from(LATENCY_MS)).div_ceil(1000);
	frames.max(1) as usize * frame
}

/// Plays `sound` under `key` for window `window`, replacing what plays
/// under it.
///
/// # Errors
/// [`HostError::Unsupported`] without `libpulse-simple`;
/// [`HostError::Failed`] when the bytes are not 16-bit PCM WAV or no thread
/// can play them. A sound server that refuses the stream is logged.
pub fn play(window: u64, key: &'static str, sound: Sound) -> Result<(), HostError> {
	let pulse = PULSE.as_ref().ok_or(HostError::Unsupported)?;
	let pcm = Pcm::parse(sound.data).map_err(|err| {
		HostError::Failed(stencil_i18n::tr!(
			"sound_error.invalid_sound",
			key = key,
			reason = err.to_string()
		))
	})?;
	stop(window, key);
	let samples = Samples::of(&pcm, sound.clamped_volume());
	let done = Arc::new(AtomicBool::new(false));
	let flag = Arc::clone(&done);
	Builder::new("stencil-sound", Qos::User)
		.spawn(move || {
			play_stream(pulse, key, &pcm, &samples, sound.looped, &flag);
			flag.store(true, Ordering::Release);
		})
		.map_err(|err| {
			HostError::Failed(stencil_i18n::tr!("sound_error.thread", reason = err.to_string()))
		})?;
	PLAYING.with_borrow_mut(|playing| {
		playing.retain(|_, done| !done.load(Ordering::Acquire));
		playing.insert((window, key), done);
	});
	Ok(())
}

/// Stops what plays under `key` for window `window`.
pub fn stop(window: u64, key: &'static str) {
	if let Some(done) = PLAYING.with_borrow_mut(|playing| playing.remove(&(window, key))) {
		done.store(true, Ordering::Release);
	}
}

/// Stops every sound of window `window` (it is closing).
pub fn window_closed(window: u64) {
	PLAYING.with_borrow_mut(|playing| {
		playing.retain(|&(id, _), done| {
			if id == window {
				done.store(true, Ordering::Release);
			}
			id != window
		});
	});
}

/// The worker: opens a playback stream and writes `samples` (once, or
/// until `stop` while `looped`), then lets it play out; a stop drops what
/// the server still buffers.
fn play_stream(
	pulse: &Pulse,
	key: &str,
	pcm: &Pcm<'_>,
	samples: &Samples,
	looped: bool,
	stop: &AtomicBool,
) {
	let bytes = samples.bytes();
	if bytes.is_empty() {
		return;
	}
	let chunk = chunk_bytes(pcm);
	let spec = SampleSpec {
		format:   samples.format(),
		rate:     pcm.sample_rate,
		channels: pcm.channels as u8,
	};
	let attr = BufferAttr {
		maxlength: u32::MAX,
		tlength:   (chunk * 2) as u32,
		prebuf:    u32::MAX,
		minreq:    u32::MAX,
		fragsize:  u32::MAX,
	};
	let app = CString::new(app_identity().name.as_str()).unwrap_or_default();
	let name = CString::new(key).unwrap_or_default();
	let mut error = 0;
	// SAFETY: the strings are NUL-terminated and outlive the call; `spec`
	// and `attr` are valid for it; null server, device and channel map
	// pick the defaults.
	let stream = unsafe {
		(pulse.pa_simple_new)(
			ptr::null(),
			app.as_ptr(),
			PLAYBACK,
			ptr::null(),
			name.as_ptr(),
			&raw const spec,
			ptr::null(),
			&raw const attr,
			&raw mut error,
		)
	};
	if stream.is_null() {
		tracing::warn!(key, error = %describe(pulse, error), "the sound server refused a stream");
		return;
	}
	let stopped = 'play: loop {
		for piece in bytes.chunks(chunk) {
			if stop.load(Ordering::Acquire) {
				break 'play true;
			}
			// SAFETY: a live stream; `piece` is readable for its length.
			let wrote = unsafe {
				(pulse.pa_simple_write)(stream, piece.as_ptr().cast(), piece.len(), &raw mut error)
			};
			if wrote < 0 {
				tracing::warn!(key, error = %describe(pulse, error), "sound playback failed");
				break 'play true;
			}
		}
		if !looped {
			break false;
		}
	};
	// SAFETY: a live stream, freed right after and never used again.
	unsafe {
		if stopped {
			(pulse.pa_simple_flush)(stream, &raw mut error);
		} else {
			(pulse.pa_simple_drain)(stream, &raw mut error);
		}
		(pulse.pa_simple_free)(stream);
	}
}

/// `PulseAudio`'s message for `error`.
fn describe(pulse: &Pulse, error: c_int) -> String {
	// SAFETY: `pa_strerror` takes any code and returns a static string (or
	// null).
	let message = unsafe { (pulse.pa_strerror)(error) };
	if message.is_null() {
		return format!("error {error}");
	}
	// SAFETY: a NUL-terminated static string, not null.
	unsafe { CStr::from_ptr(message) }
		.to_string_lossy()
		.into_owned()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn full_volume_writes_the_file_and_quieter_scales_it() {
		let data: &'static [u8] = &[0x10, 0x00, 0xf0, 0xff];
		let pcm = Pcm { channels: 1, sample_rate: 8000, data };
		let full = Samples::of(&pcm, 1.0);
		assert!(matches!(full, Samples::File(_)));
		assert_eq!((full.bytes(), full.format()), (data, S16LE));
		let half = Samples::of(&pcm, 0.5);
		assert_eq!(bytemuck::cast_slice::<u8, i16>(half.bytes()), [8, -8]);
		assert_eq!(half.format(), S16NE);
	}

	#[test]
	fn writes_are_whole_frames_of_the_latency() {
		let stereo = Pcm { channels: 2, sample_rate: 44_100, data: &[] };
		assert_eq!(chunk_bytes(&stereo), 1764 * 4);
		let mono = Pcm { channels: 1, sample_rate: 22_050, data: &[] };
		assert_eq!(chunk_bytes(&mono), 882 * 2);
	}
}
