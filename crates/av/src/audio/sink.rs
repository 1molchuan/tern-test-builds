//! Cross-platform streaming PCM audio output sinks.
//!
//! Provides a unified [`AudioSink`] trait backed by:
//! - `CoreAudio` `AudioQueue` (`AudioToolbox`) on macOS and iOS,
//! - `winmm.dll` `waveOut` (dynamically loaded via `libloading`) on Windows,
//! - `libpulse-simple.so.0` (dynamically loaded via `libloading`) on Linux, and
//! - a deterministic monotonic [`SilentSink`] for headless sessions, tests,
//!   unsupported targets, and automatic fallback when no audio device is
//!   available.

use std::time::{Duration, Instant};

use crate::error::Result;

/// Streaming PCM audio output sink consuming interleaved `f32` samples in
/// `[-1.0, 1.0]`.
pub trait AudioSink: Send {
	/// Output sample rate in Hz.
	fn sample_rate(&self) -> u32;

	/// Number of interleaved output channels.
	fn channels(&self) -> u16;

	/// Writes interleaved `f32` PCM samples to the output stream.
	///
	/// Paces playback naturally when hardware buffers are full, and returns
	/// promptly when the sink is paused or flushed.
	///
	/// # Errors
	///
	/// Returns [`crate::error::AvError::Backend`] if the platform audio device
	/// encounters an unrecoverable write error.
	fn write_f32(&mut self, interleaved: &[f32]) -> Result<()>;

	/// Sets the output gain in `0.0..=1.0`.
	fn set_volume(&mut self, volume: f32);

	/// Pauses hardware output immediately without discarding queued audio.
	fn pause(&mut self);

	/// Resumes hardware output after [`Self::pause`].
	fn resume(&mut self);

	/// Immediately discards all queued audio and resets [`Self::played_frames`]
	/// to `0`.
	fn flush(&mut self);

	/// Returns the number of audio frames rendered since open or the last
	/// [`Self::flush`].
	fn played_frames(&self) -> u64;
}

/// Opens a platform streaming [`AudioSink`] for the given sample rate and
/// channel count.
///
/// When `silent` is `true` (headless sessions and unit tests), or if the
/// platform audio backend cannot be initialized (for example on a headless CI
/// runner with no audio hardware), a deterministic silent sink is returned.
pub fn open_sink(sample_rate: u32, channels: u16, silent: bool) -> Box<dyn AudioSink> {
	let sample_rate = sample_rate.max(1);
	let channels = channels.max(1);

	if silent {
		return Box::new(SilentSink::new(sample_rate, channels));
	}

	#[cfg(any(target_os = "macos", target_os = "ios"))]
	{
		match apple::CoreAudioSink::try_open(sample_rate, channels) {
			Ok(sink) => return Box::new(sink),
			Err(err) => {
				tracing::warn!(%err, "CoreAudio output unavailable; falling back to silent sink");
			},
		}
	}

	#[cfg(target_os = "windows")]
	{
		match windows::WaveOutSink::try_open(sample_rate, channels) {
			Ok(sink) => return Box::new(sink),
			Err(err) => {
				tracing::warn!(%err, "waveOut output unavailable; falling back to silent sink");
			},
		}
	}

	#[cfg(target_os = "linux")]
	{
		match linux::PulseSink::try_open(sample_rate, channels) {
			Ok(sink) => return Box::new(sink),
			Err(err) => {
				tracing::warn!(%err, "PulseAudio output unavailable; falling back to silent sink");
			},
		}
	}

	Box::new(SilentSink::new(sample_rate, channels))
}

/// Deterministic silent sink that paces writes and advances `played_frames`
/// against a monotonic clock while unpaused.
struct SilentSink {
	sample_rate:    u32,
	channels:       u16,
	volume:         f32,
	base_frames:    u64,
	written_frames: u64,
	run_started:    Option<Instant>,
}

impl SilentSink {
	const fn new(sample_rate: u32, channels: u16) -> Self {
		Self {
			sample_rate,
			channels,
			volume: 1.0,
			base_frames: 0,
			written_frames: 0,
			run_started: None,
		}
	}
}

impl AudioSink for SilentSink {
	fn sample_rate(&self) -> u32 {
		self.sample_rate
	}

	fn channels(&self) -> u16 {
		self.channels
	}

	fn write_f32(&mut self, interleaved: &[f32]) -> Result<()> {
		let frames = (interleaved.len() / usize::from(self.channels)) as u64;
		if frames == 0 || self.run_started.is_none() {
			return Ok(());
		}

		self.written_frames = self.written_frames.saturating_add(frames);

		// Allow ~40ms of virtual lead buffer before pacing, capping each sleep
		// to 15ms so pause/seek/stop commands stay responsive.
		let lead_frames = u64::from(self.sample_rate / 25).max(1);
		let played = self.played_frames();
		if self.written_frames > played.saturating_add(lead_frames) {
			let excess = self.written_frames - played - lead_frames;
			let wait_secs = excess as f64 / f64::from(self.sample_rate);
			let wait = Duration::from_secs_f64(wait_secs.min(0.015));
			if !wait.is_zero() {
				std::thread::sleep(wait);
			}
		}
		Ok(())
	}

	fn set_volume(&mut self, volume: f32) {
		self.volume = volume.clamp(0.0, 1.0);
	}

	fn pause(&mut self) {
		self.base_frames = self.played_frames();
		self.run_started = None;
	}

	fn resume(&mut self) {
		if self.run_started.is_none() {
			self.run_started = Some(Instant::now());
		}
	}

	fn flush(&mut self) {
		self.base_frames = 0;
		self.written_frames = 0;
		if self.run_started.is_some() {
			self.run_started = Some(Instant::now());
		}
	}

	fn played_frames(&self) -> u64 {
		let elapsed = self.run_started.map_or(0, |started| {
			(started.elapsed().as_secs_f64() * f64::from(self.sample_rate)) as u64
		});
		self
			.base_frames
			.saturating_add(elapsed)
			.min(self.written_frames)
	}
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod apple {
	use std::{
		ffi::c_void,
		ptr,
		sync::atomic::{AtomicU64, Ordering},
		time::Duration,
	};

	use super::AudioSink;
	use crate::error::{AvError, Result};

	type OSStatus = i32;
	type AudioQueueRef = *mut c_void;
	type AudioQueueBufferRef = *mut AudioQueueBuffer;

	const NO_ERR: OSStatus = 0;
	const K_AUDIO_FORMAT_LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
	const K_AUDIO_FORMAT_FLAG_IS_FLOAT: u32 = 1 << 0;
	const K_AUDIO_FORMAT_FLAG_IS_PACKED: u32 = 1 << 3;
	const K_AUDIO_QUEUE_PARAM_VOLUME: u32 = 1;

	const BUFFER_COUNT: usize = 4;

	#[repr(C)]
	#[derive(Clone, Copy)]
	struct AudioStreamBasicDescription {
		sample_rate:        f64,
		format_id:          u32,
		format_flags:       u32,
		bytes_per_packet:   u32,
		frames_per_packet:  u32,
		bytes_per_frame:    u32,
		channels_per_frame: u32,
		bits_per_channel:   u32,
		reserved:           u32,
	}

	#[repr(C)]
	struct AudioQueueBuffer {
		audio_data_bytes_capacity:   u32,
		audio_data:                  *mut c_void,
		audio_data_byte_size:        u32,
		user_data:                   *mut c_void,
		packet_description_capacity: u32,
		packet_descriptions:         *mut c_void,
		packet_description_count:    u32,
	}

	type AudioQueueOutputCallback = unsafe extern "C" fn(
		in_user_data: *mut c_void,
		in_aq: AudioQueueRef,
		in_buffer: AudioQueueBufferRef,
	);

	#[link(name = "AudioToolbox", kind = "framework")]
	unsafe extern "C" {
		fn AudioQueueNewOutput(
			in_format: *const AudioStreamBasicDescription,
			in_callback_proc: AudioQueueOutputCallback,
			in_user_data: *mut c_void,
			in_callback_run_loop: *mut c_void,
			in_callback_run_loop_mode: *mut c_void,
			in_flags: u32,
			out_aq: *mut AudioQueueRef,
		) -> OSStatus;

		fn AudioQueueAllocateBuffer(
			in_aq: AudioQueueRef,
			in_buffer_byte_size: u32,
			out_buffer: *mut AudioQueueBufferRef,
		) -> OSStatus;

		fn AudioQueueEnqueueBuffer(
			in_aq: AudioQueueRef,
			in_buffer: AudioQueueBufferRef,
			in_num_packet_descs: u32,
			in_packet_descs: *const c_void,
		) -> OSStatus;

		fn AudioQueueStart(in_aq: AudioQueueRef, in_start_time: *const c_void) -> OSStatus;
		fn AudioQueuePause(in_aq: AudioQueueRef) -> OSStatus;
		fn AudioQueueReset(in_aq: AudioQueueRef) -> OSStatus;
		fn AudioQueueStop(in_aq: AudioQueueRef, in_immediate: u8) -> OSStatus;
		fn AudioQueueDispose(in_aq: AudioQueueRef, in_immediate: u8) -> OSStatus;
		fn AudioQueueSetParameter(in_aq: AudioQueueRef, in_param_id: u32, in_value: f32) -> OSStatus;
	}

	/// Shared state accessed by `CoreAudio`'s internal callback thread and the
	/// owning [`CoreAudioSink`]. Freed only after `AudioQueueDispose` returns.
	struct CallbackCtx {
		free_tx:         flume::Sender<usize>,
		played_frames:   AtomicU64,
		generation:      AtomicU64,
		buf_gen:         [AtomicU64; BUFFER_COUNT],
		bytes_per_frame: u32,
	}

	unsafe extern "C" fn audio_queue_callback(
		in_user_data: *mut c_void,
		_in_aq: AudioQueueRef,
		in_buffer: AudioQueueBufferRef,
	) {
		if in_user_data.is_null() || in_buffer.is_null() {
			return;
		}
		// SAFETY: `in_user_data` points to `CallbackCtx` kept alive until
		// `AudioQueueDispose(..., 1)` completes; `in_buffer` is a valid buffer
		// allocated by this queue whose `user_data` holds its pool index.
		let (ctx, idx, byte_size) = unsafe {
			let ctx = &*in_user_data.cast::<CallbackCtx>();
			let buf = &*in_buffer;
			(ctx, buf.user_data as usize, buf.audio_data_byte_size)
		};
		if idx < BUFFER_COUNT {
			let cur_gen = ctx.generation.load(Ordering::Acquire);
			if ctx.buf_gen[idx].load(Ordering::Acquire) == cur_gen && ctx.bytes_per_frame > 0 {
				let frames = u64::from(byte_size / ctx.bytes_per_frame);
				ctx.played_frames.fetch_add(frames, Ordering::Relaxed);
			}
			let _ = ctx.free_tx.try_send(idx);
		}
	}

	/// Streaming `CoreAudio` `AudioQueue` output sink.
	pub(super) struct CoreAudioSink {
		queue:                AudioQueueRef,
		buffers:              [AudioQueueBufferRef; BUFFER_COUNT],
		buf_capacity_samples: usize,
		free_rx:              flume::Receiver<usize>,
		ctx:                  *mut CallbackCtx,
		sample_rate:          u32,
		channels:             u16,
		started:              bool,
		paused:               bool,
	}

	// SAFETY: `CoreAudioSink` exclusively owns its `AudioQueueRef`, buffer
	// pointers, and `CallbackCtx` allocation, mutating them only behind `&mut
	// self`; `CallbackCtx` itself only uses `Sync` atomics and a `flume` sender.
	unsafe impl Send for CoreAudioSink {}

	impl CoreAudioSink {
		pub(super) fn try_open(sample_rate: u32, channels: u16) -> Result<Self> {
			let bytes_per_frame = u32::from(channels) * size_of::<f32>() as u32;
			let desc = AudioStreamBasicDescription {
				sample_rate: f64::from(sample_rate),
				format_id: K_AUDIO_FORMAT_LINEAR_PCM,
				format_flags: K_AUDIO_FORMAT_FLAG_IS_FLOAT | K_AUDIO_FORMAT_FLAG_IS_PACKED,
				bytes_per_packet: bytes_per_frame,
				frames_per_packet: 1,
				bytes_per_frame,
				channels_per_frame: u32::from(channels),
				bits_per_channel: 32,
				reserved: 0,
			};

			let (free_tx, free_rx) = flume::bounded(BUFFER_COUNT);
			for idx in 0..BUFFER_COUNT {
				let _ = free_tx.send(idx);
			}

			let ctx = Box::into_raw(Box::new(CallbackCtx {
				free_tx,
				played_frames: AtomicU64::new(0),
				generation: AtomicU64::new(0),
				buf_gen: std::array::from_fn(|_| AtomicU64::new(0)),
				bytes_per_frame,
			}));

			let mut queue: AudioQueueRef = ptr::null_mut();
			// SAFETY: `desc` is a valid LPCM format description, `ctx` outlives
			// the queue, and null run-loop pointers use CoreAudio's internal
			// callback thread.
			let status = unsafe {
				AudioQueueNewOutput(
					&raw const desc,
					audio_queue_callback,
					ctx.cast(),
					ptr::null_mut(),
					ptr::null_mut(),
					0,
					&raw mut queue,
				)
			};
			if status != NO_ERR || queue.is_null() {
				// SAFETY: queue creation failed, so no callback can reference
				// `ctx`.
				unsafe { drop(Box::from_raw(ctx)) };
				return Err(AvError::Backend(format!("AudioQueueNewOutput failed ({status})")));
			}

			// Allocate 4 buffers of ~20ms each for smooth low-latency streaming.
			let frames_per_buf = (sample_rate / 50).max(256);
			let buf_bytes = frames_per_buf.saturating_mul(bytes_per_frame);
			let buf_capacity_samples = (frames_per_buf as usize) * usize::from(channels);
			let mut buffers = [ptr::null_mut(); BUFFER_COUNT];

			for (idx, slot) in buffers.iter_mut().enumerate() {
				// SAFETY: `queue` is a live `AudioQueueRef` and `slot` receives the
				// allocated buffer owned by `queue`.
				let alloc_status = unsafe { AudioQueueAllocateBuffer(queue, buf_bytes, slot) };
				if alloc_status != NO_ERR || slot.is_null() {
					// SAFETY: disposes `queue` synchronously before freeing `ctx`.
					unsafe {
						AudioQueueDispose(queue, 1);
						drop(Box::from_raw(ctx));
					}
					return Err(AvError::Backend(format!(
						"AudioQueueAllocateBuffer failed ({alloc_status})"
					)));
				}
				// SAFETY: `*slot` was just allocated by `AudioQueueAllocateBuffer`.
				unsafe {
					(**slot).user_data = idx as *mut c_void;
				}
			}

			Ok(Self {
				queue,
				buffers,
				buf_capacity_samples,
				free_rx,
				ctx,
				sample_rate,
				channels,
				started: false,
				paused: false,
			})
		}

		fn ctx(&self) -> &CallbackCtx {
			// SAFETY: `self.ctx` remains valid for the lifetime of `self`.
			unsafe { &*self.ctx }
		}
	}

	impl AudioSink for CoreAudioSink {
		fn sample_rate(&self) -> u32 {
			self.sample_rate
		}

		fn channels(&self) -> u16 {
			self.channels
		}

		fn write_f32(&mut self, interleaved: &[f32]) -> Result<()> {
			if interleaved.is_empty() || self.paused {
				return Ok(());
			}

			for chunk in interleaved.chunks(self.buf_capacity_samples) {
				if self.paused {
					return Ok(());
				}
				let Ok(idx) = self.free_rx.recv_timeout(Duration::from_millis(250)) else {
					return Ok(());
				};
				let buf = self.buffers[idx];
				let byte_len = std::mem::size_of_val(chunk);
				let cur_gen = self.ctx().generation.load(Ordering::Acquire);
				self.ctx().buf_gen[idx].store(cur_gen, Ordering::Release);

				// SAFETY: `buf` is currently unqueued (returned via `free_rx`) and
				// `byte_len <= (*buf).audio_data_bytes_capacity` because `chunk`
				// has at most `buf_capacity_samples` `f32` values.
				let status = unsafe {
					let cap = (*buf).audio_data_bytes_capacity as usize;
					let copy_len = byte_len.min(cap);
					ptr::copy_nonoverlapping(
						chunk.as_ptr().cast::<u8>(),
						(*buf).audio_data.cast::<u8>(),
						copy_len,
					);
					(*buf).audio_data_byte_size = copy_len as u32;
					AudioQueueEnqueueBuffer(self.queue, buf, 0, ptr::null())
				};
				if status != NO_ERR {
					let _ = self.ctx().free_tx.try_send(idx);
					return Err(AvError::Backend(format!("AudioQueueEnqueueBuffer failed ({status})")));
				}

				if !self.started {
					// SAFETY: `self.queue` is live; null start time starts
					// immediately.
					let start_status = unsafe { AudioQueueStart(self.queue, ptr::null()) };
					if start_status != NO_ERR {
						return Err(AvError::Backend(format!("AudioQueueStart failed ({start_status})")));
					}
					self.started = true;
				}
			}

			Ok(())
		}

		fn set_volume(&mut self, volume: f32) {
			let clamped = volume.clamp(0.0, 1.0);
			// SAFETY: `self.queue` is a live output queue.
			unsafe {
				AudioQueueSetParameter(self.queue, K_AUDIO_QUEUE_PARAM_VOLUME, clamped);
			}
		}

		fn pause(&mut self) {
			self.paused = true;
			// SAFETY: `self.queue` is a live output queue.
			unsafe {
				AudioQueuePause(self.queue);
			}
		}

		fn resume(&mut self) {
			self.paused = false;
			// SAFETY: `self.queue` is a live output queue.
			let status = unsafe { AudioQueueStart(self.queue, ptr::null()) };
			if status == NO_ERR {
				self.started = true;
			}
		}

		fn flush(&mut self) {
			self.ctx().generation.fetch_add(1, Ordering::AcqRel);
			self.ctx().played_frames.store(0, Ordering::Release);
			// SAFETY: `self.queue` is live; `AudioQueueReset` synchronously
			// flushes queued buffers and returns them via the callback.
			unsafe {
				AudioQueueReset(self.queue);
			}
		}

		fn played_frames(&self) -> u64 {
			self.ctx().played_frames.load(Ordering::Relaxed)
		}
	}

	impl Drop for CoreAudioSink {
		fn drop(&mut self) {
			// SAFETY: stopping and disposing immediately guarantees no callback
			// runs after `AudioQueueDispose` returns, making `Box::from_raw` safe.
			unsafe {
				AudioQueueStop(self.queue, 1);
				AudioQueueDispose(self.queue, 1);
				drop(Box::from_raw(self.ctx));
			}
		}
	}
}

#[cfg(target_os = "windows")]
mod windows {
	use std::{
		ffi::c_void,
		ptr,
		sync::{
			LazyLock,
			atomic::{AtomicU64, Ordering},
		},
		time::Duration,
	};

	use libloading::Library;

	use super::AudioSink;
	use crate::error::{AvError, Result};

	type HWaveOut = *mut c_void;

	const MMSYSERR_NOERROR: u32 = 0;
	const WAVE_MAPPER: u32 = u32::MAX;
	const WAVE_FORMAT_PCM: u16 = 1;
	const CALLBACK_FUNCTION: u32 = 0x0003_0000;
	const WOM_DONE: u32 = 0x03bd;
	const BUFFER_COUNT: usize = 4;

	#[repr(C, packed)]
	#[derive(Clone, Copy)]
	struct WaveFormatEx {
		w_format_tag:        u16,
		n_channels:          u16,
		n_samples_per_sec:   u32,
		n_avg_bytes_per_sec: u32,
		n_block_align:       u16,
		w_bits_per_sample:   u16,
		cb_size:             u16,
	}

	#[repr(C)]
	struct WaveHdr {
		lp_data:           *mut u8,
		dw_buffer_length:  u32,
		dw_bytes_recorded: u32,
		dw_user:           usize,
		dw_flags:          u32,
		dw_loops:          u32,
		lp_next:           *mut WaveHdr,
		reserved:          usize,
	}

	type WaveOutOpenFn =
		unsafe extern "system" fn(*mut HWaveOut, u32, *const WaveFormatEx, usize, usize, u32) -> u32;
	type WaveOutHeaderFn = unsafe extern "system" fn(HWaveOut, *mut WaveHdr, u32) -> u32;
	type WaveOutControlFn = unsafe extern "system" fn(HWaveOut) -> u32;
	type WaveOutSetVolumeFn = unsafe extern "system" fn(HWaveOut, u32) -> u32;

	struct WinMm {
		_library:                Library,
		wave_out_open:           WaveOutOpenFn,
		wave_out_prepare_header: WaveOutHeaderFn,
		wave_out_write:          WaveOutHeaderFn,
		wave_out_unprepare:      WaveOutHeaderFn,
		wave_out_pause:          WaveOutControlFn,
		wave_out_restart:        WaveOutControlFn,
		wave_out_reset:          WaveOutControlFn,
		wave_out_close:          WaveOutControlFn,
		wave_out_set_volume:     WaveOutSetVolumeFn,
	}

	// SAFETY: `WinMm` only stores `'static` function pointers resolved from the
	// owned `Library`, which lives in a global `LazyLock` for the whole process.
	unsafe impl Send for WinMm {}
	// SAFETY: Same as `Send` above; all fields are immutable function pointers.
	unsafe impl Sync for WinMm {}

	static WINMM: LazyLock<Option<WinMm>> = LazyLock::new(|| {
		// SAFETY: Loading the standard Windows multimedia DLL and resolving its
		// documented `waveOut*` symbols with exact ABI signatures.
		unsafe {
			let library = Library::new("winmm.dll").ok()?;
			let wave_out_open = *library.get::<WaveOutOpenFn>(b"waveOutOpen\0").ok()?;
			let wave_out_prepare_header = *library
				.get::<WaveOutHeaderFn>(b"waveOutPrepareHeader\0")
				.ok()?;
			let wave_out_write = *library.get::<WaveOutHeaderFn>(b"waveOutWrite\0").ok()?;
			let wave_out_unprepare = *library
				.get::<WaveOutHeaderFn>(b"waveOutUnprepareHeader\0")
				.ok()?;
			let wave_out_pause = *library.get::<WaveOutControlFn>(b"waveOutPause\0").ok()?;
			let wave_out_restart = *library.get::<WaveOutControlFn>(b"waveOutRestart\0").ok()?;
			let wave_out_reset = *library.get::<WaveOutControlFn>(b"waveOutReset\0").ok()?;
			let wave_out_close = *library.get::<WaveOutControlFn>(b"waveOutClose\0").ok()?;
			let wave_out_set_volume = *library
				.get::<WaveOutSetVolumeFn>(b"waveOutSetVolume\0")
				.ok()?;
			Some(WinMm {
				_library: library,
				wave_out_open,
				wave_out_prepare_header,
				wave_out_write,
				wave_out_unprepare,
				wave_out_pause,
				wave_out_restart,
				wave_out_reset,
				wave_out_close,
				wave_out_set_volume,
			})
		}
	});

	struct CallbackCtx {
		free_tx:         flume::Sender<usize>,
		played_frames:   AtomicU64,
		generation:      AtomicU64,
		buf_gen:         [AtomicU64; BUFFER_COUNT],
		bytes_per_frame: u32,
	}

	unsafe extern "system" fn wave_out_proc(
		_hwo: HWaveOut,
		u_msg: u32,
		dw_instance: usize,
		dw_param1: usize,
		_dw_param2: usize,
	) {
		if u_msg != WOM_DONE || dw_instance == 0 || dw_param1 == 0 {
			return;
		}
		// SAFETY: `dw_instance` points to `CallbackCtx` kept alive until
		// `waveOutClose` completes; `dw_param1` is the completed `WaveHdr`.
		let (ctx, idx, byte_len) = unsafe {
			let ctx = &*(dw_instance as *const CallbackCtx);
			let hdr = &*(dw_param1 as *const WaveHdr);
			(ctx, hdr.dw_user, hdr.dw_buffer_length)
		};
		if idx < BUFFER_COUNT {
			let cur_gen = ctx.generation.load(Ordering::Acquire);
			if ctx.buf_gen[idx].load(Ordering::Acquire) == cur_gen && ctx.bytes_per_frame > 0 {
				let frames = u64::from(byte_len / ctx.bytes_per_frame);
				ctx.played_frames.fetch_add(frames, Ordering::Relaxed);
			}
			let _ = ctx.free_tx.try_send(idx);
		}
	}

	struct BufferSlot {
		header:   Box<WaveHdr>,
		pcm:      Box<[i16]>,
		prepared: bool,
	}

	/// Streaming `winmm.dll` `waveOut` 16-bit PCM sink using a 4-buffer ring.
	pub(super) struct WaveOutSink {
		api:         &'static WinMm,
		device:      HWaveOut,
		slots:       [BufferSlot; BUFFER_COUNT],
		free_rx:     flume::Receiver<usize>,
		ctx:         *mut CallbackCtx,
		sample_rate: u32,
		channels:    u16,
		paused:      bool,
	}

	// SAFETY: `WaveOutSink` exclusively owns its `HWaveOut`, heap-pinned buffer
	// slots, and `CallbackCtx` allocation.
	unsafe impl Send for WaveOutSink {}

	impl WaveOutSink {
		pub(super) fn try_open(sample_rate: u32, channels: u16) -> Result<Self> {
			let api = WINMM
				.as_ref()
				.ok_or_else(|| AvError::Backend("winmm.dll unavailable".to_string()))?;

			let block_align = channels.saturating_mul(2);
			let bytes_per_sec = sample_rate.saturating_mul(u32::from(block_align));
			let format = WaveFormatEx {
				w_format_tag:        WAVE_FORMAT_PCM,
				n_channels:          channels,
				n_samples_per_sec:   sample_rate,
				n_avg_bytes_per_sec: bytes_per_sec,
				n_block_align:       block_align,
				w_bits_per_sample:   16,
				cb_size:             0,
			};

			let (free_tx, free_rx) = flume::bounded(BUFFER_COUNT);
			for idx in 0..BUFFER_COUNT {
				let _ = free_tx.send(idx);
			}

			let ctx = Box::into_raw(Box::new(CallbackCtx {
				free_tx,
				played_frames: AtomicU64::new(0),
				generation: AtomicU64::new(0),
				buf_gen: std::array::from_fn(|_| AtomicU64::new(0)),
				bytes_per_frame: u32::from(block_align),
			}));

			let mut device: HWaveOut = ptr::null_mut();
			// SAFETY: `format` describes 16-bit PCM; `wave_out_proc` only touches
			// atomics and a channel sender inside `ctx`.
			let status = unsafe {
				(api.wave_out_open)(
					&raw mut device,
					WAVE_MAPPER,
					&raw const format,
					wave_out_proc as *const () as usize,
					ctx as usize,
					CALLBACK_FUNCTION,
				)
			};
			if status != MMSYSERR_NOERROR || device.is_null() {
				// SAFETY: device failed to open, so no callback can reference
				// `ctx`.
				unsafe { drop(Box::from_raw(ctx)) };
				return Err(AvError::Backend(format!("waveOutOpen failed ({status})")));
			}

			let frames_per_buf = (sample_rate / 50).max(256) as usize;
			let samples_per_buf = frames_per_buf * usize::from(channels);
			let slots = std::array::from_fn(|idx| {
				let mut pcm = vec![0i16; samples_per_buf].into_boxed_slice();
				let data_ptr = pcm.as_mut_ptr().cast::<u8>();
				let header = Box::new(WaveHdr {
					lp_data:           data_ptr,
					dw_buffer_length:  0,
					dw_bytes_recorded: 0,
					dw_user:           idx,
					dw_flags:          0,
					dw_loops:          0,
					lp_next:           ptr::null_mut(),
					reserved:          0,
				});
				BufferSlot { header, pcm, prepared: false }
			});

			Ok(Self { api, device, slots, free_rx, ctx, sample_rate, channels, paused: false })
		}

		fn ctx(&self) -> &CallbackCtx {
			// SAFETY: `self.ctx` remains valid until `Drop` closes `self.device`.
			unsafe { &*self.ctx }
		}
	}

	impl AudioSink for WaveOutSink {
		fn sample_rate(&self) -> u32 {
			self.sample_rate
		}

		fn channels(&self) -> u16 {
			self.channels
		}

		fn write_f32(&mut self, interleaved: &[f32]) -> Result<()> {
			if interleaved.is_empty() || self.paused {
				return Ok(());
			}

			let hdr_size = size_of::<WaveHdr>() as u32;
			let cap = self.slots[0].pcm.len();

			for chunk in interleaved.chunks(cap) {
				if self.paused {
					return Ok(());
				}
				let Ok(idx) = self.free_rx.recv_timeout(Duration::from_millis(250)) else {
					return Ok(());
				};

				let cur_gen = self.ctx().generation.load(Ordering::Acquire);
				self.ctx().buf_gen[idx].store(cur_gen, Ordering::Release);

				let slot = &mut self.slots[idx];
				if slot.prepared {
					// SAFETY: header was returned by `WOM_DONE` and is no longer
					// queued on `self.device`.
					unsafe {
						(self.api.wave_out_unprepare)(self.device, &raw mut *slot.header, hdr_size);
					}
					slot.prepared = false;
				}

				for (dst, &src) in slot.pcm.iter_mut().zip(chunk.iter()) {
					*dst = (src.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
				}
				slot.header.lp_data = slot.pcm.as_mut_ptr().cast::<u8>();
				slot.header.dw_buffer_length = (chunk.len() * size_of::<i16>()) as u32;
				slot.header.dw_flags = 0;

				// SAFETY: `slot.header` and `slot.pcm` are heap-allocated at stable
				// addresses and remain untouched until returned via `free_rx` or
				// `waveOutReset` in `Drop`.
				let prep = unsafe {
					(self.api.wave_out_prepare_header)(self.device, &raw mut *slot.header, hdr_size)
				};
				if prep != MMSYSERR_NOERROR {
					let _ = self.ctx().free_tx.try_send(idx);
					return Err(AvError::Backend(format!("waveOutPrepareHeader failed ({prep})")));
				}
				slot.prepared = true;

				// SAFETY: `slot.header` is prepared on `self.device`.
				let wrote =
					unsafe { (self.api.wave_out_write)(self.device, &raw mut *slot.header, hdr_size) };
				if wrote != MMSYSERR_NOERROR {
					let _ = self.ctx().free_tx.try_send(idx);
					return Err(AvError::Backend(format!("waveOutWrite failed ({wrote})")));
				}
			}

			Ok(())
		}

		fn set_volume(&mut self, volume: f32) {
			let v = (volume.clamp(0.0, 1.0) * 65_535.0).round() as u32;
			let packed = (v & 0xffff) | ((v & 0xffff) << 16);
			// SAFETY: `self.device` is a live `HWaveOut`.
			unsafe {
				(self.api.wave_out_set_volume)(self.device, packed);
			}
		}

		fn pause(&mut self) {
			self.paused = true;
			// SAFETY: `self.device` is a live `HWaveOut`.
			unsafe {
				(self.api.wave_out_pause)(self.device);
			}
		}

		fn resume(&mut self) {
			self.paused = false;
			// SAFETY: `self.device` is a live `HWaveOut`.
			unsafe {
				(self.api.wave_out_restart)(self.device);
			}
		}

		fn flush(&mut self) {
			self.ctx().generation.fetch_add(1, Ordering::AcqRel);
			self.ctx().played_frames.store(0, Ordering::Release);
			// SAFETY: `self.device` is live; `waveOutReset` returns all queued
			// headers via `WOM_DONE`.
			unsafe {
				(self.api.wave_out_reset)(self.device);
			}
		}

		fn played_frames(&self) -> u64 {
			self.ctx().played_frames.load(Ordering::Relaxed)
		}
	}

	impl Drop for WaveOutSink {
		fn drop(&mut self) {
			let hdr_size = size_of::<WaveHdr>() as u32;
			// SAFETY: resetting returns every queued buffer so headers can be
			// unprepared and the device closed before reclaiming `self.ctx` and
			// the PCM buffers.
			unsafe {
				(self.api.wave_out_reset)(self.device);
				for slot in &mut self.slots {
					if slot.prepared {
						(self.api.wave_out_unprepare)(self.device, &raw mut *slot.header, hdr_size);
						slot.prepared = false;
					}
				}
				(self.api.wave_out_close)(self.device);
				drop(Box::from_raw(self.ctx));
			}
		}
	}
}

#[cfg(target_os = "linux")]
mod linux {
	use std::{
		ffi::{CString, c_char, c_int, c_void},
		ptr,
		sync::LazyLock,
	};

	use libloading::Library;

	use super::AudioSink;
	use crate::error::{AvError, Result};

	const PA_STREAM_PLAYBACK: c_int = 1;
	const PA_SAMPLE_FLOAT32NE: c_int = if cfg!(target_endian = "big") { 6 } else { 5 };

	#[repr(C)]
	struct PaSampleSpec {
		format:   c_int,
		rate:     u32,
		channels: u8,
	}

	#[repr(C)]
	struct PaBufferAttr {
		maxlength: u32,
		tlength:   u32,
		prebuf:    u32,
		minreq:    u32,
		fragsize:  u32,
	}

	type PaSimpleNewFn = unsafe extern "C" fn(
		*const c_char,
		*const c_char,
		c_int,
		*const c_char,
		*const c_char,
		*const PaSampleSpec,
		*const c_void,
		*const PaBufferAttr,
		*mut c_int,
	) -> *mut c_void;
	type PaSimpleWriteFn =
		unsafe extern "C" fn(*mut c_void, *const c_void, usize, *mut c_int) -> c_int;
	type PaSimpleFlushFn = unsafe extern "C" fn(*mut c_void, *mut c_int) -> c_int;
	type PaSimpleFreeFn = unsafe extern "C" fn(*mut c_void);

	struct PulseApi {
		_library:        Library,
		pa_simple_new:   PaSimpleNewFn,
		pa_simple_write: PaSimpleWriteFn,
		pa_simple_flush: PaSimpleFlushFn,
		pa_simple_free:  PaSimpleFreeFn,
	}

	// SAFETY: `PulseApi` holds only immutable `'static` function pointers whose
	// backing `Library` lives for the entire process inside `PULSE`.
	unsafe impl Send for PulseApi {}
	// SAFETY: Same as `Send` above.
	unsafe impl Sync for PulseApi {}

	static PULSE: LazyLock<Option<PulseApi>> = LazyLock::new(|| {
		// SAFETY: Loading `libpulse-simple.so.0` and resolving its documented C
		// symbols with exact ABI signatures.
		unsafe {
			let library = Library::new("libpulse-simple.so.0").ok()?;
			let pa_simple_new = *library.get::<PaSimpleNewFn>(b"pa_simple_new\0").ok()?;
			let pa_simple_write = *library.get::<PaSimpleWriteFn>(b"pa_simple_write\0").ok()?;
			let pa_simple_flush = *library.get::<PaSimpleFlushFn>(b"pa_simple_flush\0").ok()?;
			let pa_simple_free = *library.get::<PaSimpleFreeFn>(b"pa_simple_free\0").ok()?;
			Some(PulseApi {
				_library: library,
				pa_simple_new,
				pa_simple_write,
				pa_simple_flush,
				pa_simple_free,
			})
		}
	});

	/// Streaming `PulseAudio` (`libpulse-simple`) float32 PCM sink.
	pub(super) struct PulseSink {
		api:           &'static PulseApi,
		stream:        *mut c_void,
		sample_rate:   u32,
		channels:      u16,
		volume:        f32,
		paused:        bool,
		played_frames: u64,
		scaled_buf:    Vec<f32>,
	}

	// SAFETY: `PulseSink` exclusively owns its `pa_simple` stream pointer and
	// accesses it only via `&mut self`.
	unsafe impl Send for PulseSink {}

	impl PulseSink {
		pub(super) fn try_open(sample_rate: u32, channels: u16) -> Result<Self> {
			let api = PULSE
				.as_ref()
				.ok_or_else(|| AvError::Backend("libpulse-simple.so.0 unavailable".to_string()))?;

			let ch_u8 = u8::try_from(channels)
				.map_err(|_| AvError::Backend(format!("unsupported channel count {channels}")))?;
			let spec =
				PaSampleSpec { format: PA_SAMPLE_FLOAT32NE, rate: sample_rate, channels: ch_u8 };
			let target_frames = (sample_rate / 25).max(256);
			let tlength = target_frames
				.saturating_mul(u32::from(channels))
				.saturating_mul(size_of::<f32>() as u32);
			let attr = PaBufferAttr {
				maxlength: u32::MAX,
				tlength,
				prebuf: u32::MAX,
				minreq: u32::MAX,
				fragsize: u32::MAX,
			};
			let app = CString::new("Tern").unwrap_or_default();
			let name = CString::new("Audio Playback").unwrap_or_default();
			let mut err_code: c_int = 0;

			// SAFETY: `app` and `name` are NUL-terminated; `spec` and `attr` are
			// valid for the duration of the call; null server/device/map select
			// defaults.
			let stream = unsafe {
				(api.pa_simple_new)(
					ptr::null(),
					app.as_ptr(),
					PA_STREAM_PLAYBACK,
					ptr::null(),
					name.as_ptr(),
					&raw const spec,
					ptr::null(),
					&raw const attr,
					&raw mut err_code,
				)
			};
			if stream.is_null() {
				return Err(AvError::Backend(format!("pa_simple_new failed ({err_code})")));
			}

			Ok(Self {
				api,
				stream,
				sample_rate,
				channels,
				volume: 1.0,
				paused: false,
				played_frames: 0,
				scaled_buf: Vec::new(),
			})
		}
	}

	impl AudioSink for PulseSink {
		fn sample_rate(&self) -> u32 {
			self.sample_rate
		}

		fn channels(&self) -> u16 {
			self.channels
		}

		fn write_f32(&mut self, interleaved: &[f32]) -> Result<()> {
			if interleaved.is_empty() || self.paused {
				return Ok(());
			}
			let samples: &[f32] = if (self.volume - 1.0).abs() < 1e-4 {
				interleaved
			} else {
				self.scaled_buf.clear();
				self
					.scaled_buf
					.extend(interleaved.iter().map(|&s| s * self.volume));
				&self.scaled_buf
			};
			let bytes = std::mem::size_of_val(samples);
			let mut err_code: c_int = 0;
			// SAFETY: `self.stream` is a live `pa_simple` handle and `samples` is
			// readable for `bytes` bytes.
			let ret = unsafe {
				(self.api.pa_simple_write)(
					self.stream,
					samples.as_ptr().cast(),
					bytes,
					&raw mut err_code,
				)
			};
			if ret < 0 {
				return Err(AvError::Backend(format!("pa_simple_write failed ({err_code})")));
			}
			let frames = (interleaved.len() / usize::from(self.channels)) as u64;
			self.played_frames = self.played_frames.saturating_add(frames);
			Ok(())
		}

		fn set_volume(&mut self, volume: f32) {
			self.volume = volume.clamp(0.0, 1.0);
		}

		fn pause(&mut self) {
			self.paused = true;
			let mut err_code: c_int = 0;
			// SAFETY: `self.stream` is a live `pa_simple` handle.
			unsafe {
				(self.api.pa_simple_flush)(self.stream, &raw mut err_code);
			}
		}

		fn resume(&mut self) {
			self.paused = false;
		}

		fn flush(&mut self) {
			self.played_frames = 0;
			let mut err_code: c_int = 0;
			// SAFETY: `self.stream` is a live `pa_simple` handle.
			unsafe {
				(self.api.pa_simple_flush)(self.stream, &raw mut err_code);
			}
		}

		fn played_frames(&self) -> u64 {
			self.played_frames
		}
	}

	impl Drop for PulseSink {
		fn drop(&mut self) {
			let mut err_code: c_int = 0;
			// SAFETY: `self.stream` is live, flushed, and freed once on drop.
			unsafe {
				(self.api.pa_simple_flush)(self.stream, &raw mut err_code);
				(self.api.pa_simple_free)(self.stream);
			}
		}
	}
}
