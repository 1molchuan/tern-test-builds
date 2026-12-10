//! Optional ABI-safe runtime fallback to `ffprobe` / `ffmpeg` on `PATH`.
//!
//! Only attempted when both OS-native (`AVFoundation` / Media Foundation) and
//! pure-Rust portable (AV1 / MJPEG / AVI) backends cannot decode a container or
//! codec — for example H.264/HEVC/VP9 on Linux or VP9 `.webm`/`.mkv` on macOS.

use std::{
	io::Read,
	path::{Path, PathBuf},
	process::{Child, Command, Stdio},
	sync::{
		Arc,
		atomic::{AtomicBool, AtomicU32, Ordering},
	},
	thread::JoinHandle,
	time::{Duration, Instant},
};

use parking_lot::Mutex;
use stencil_image::Bitmap;
use stencil_platform::audio::open_sink;
use stencil_thread::{Builder, Qos, Wake};

use super::{
	TempMediaFile, VideoBackend, VideoFrame, VideoInfo, VideoState, materialize_path, notify_wake,
	premul_rgba_bytes_to_bitmap,
};
use crate::{AvError, MediaSource, Result};

/// Maximum frame dimension accepted from `ffprobe`.
const MAX_VIDEO_DIM: u32 = 8192;
/// Maximum total pixels per frame accepted from `ffprobe`.
const MAX_VIDEO_PIXELS: u64 = 7680 * 4320;

/// Probed metadata from `ffprobe`.
#[derive(Clone, Debug)]
struct ProbedStream {
	info:        VideoInfo,
	sample_rate: u32,
	channels:    u16,
}

/// Decoded RGBA8 frame held in shared state.
struct RgbaFrame {
	width:    u32,
	height:   u32,
	pixels:   Arc<[u8]>,
	pts_secs: f64,
}

/// Shared state synchronized between [`FfmpegVideoBackend`] and its worker
/// thread.
struct SharedState {
	playing:       bool,
	position_secs: f64,
	duration_secs: Option<f64>,
	volume:        f32,
	muted:         bool,
	rate:          f32,
	looping:       bool,
	ended:         bool,
	ready:         bool,
	info:          VideoInfo,
	frame_seq:     u64,
	latest_frame:  Option<RgbaFrame>,
}

/// Commands sent to the `FFmpeg` controller thread.
enum Cmd {
	Play,
	Pause,
	Seek(f64),
	StepFrame(i32),
	SetVolume(f32),
	SetMuted(bool),
	SetRate(f32),
	SetLooping(bool),
	Stop,
}

/// Optional `ffmpeg` / `ffprobe` runtime fallback video backend.
pub struct FfmpegVideoBackend {
	shared: Arc<Mutex<SharedState>>,
	cmd_tx: flume::Sender<Cmd>,
	worker: Mutex<Option<JoinHandle<()>>>,
}

impl FfmpegVideoBackend {
	/// Probes `source` via `ffprobe`, grabs frame 0 via `ffmpeg`, and starts the
	/// controller thread.
	pub fn open(
		source: &MediaSource,
		headless: bool,
		wake: Option<Wake>,
	) -> Result<(Self, Option<TempMediaFile>)> {
		let (path, temp_file) = materialize_path(source)?;
		let probed = probe_with_ffprobe(&path)?;
		let first_frame = grab_single_frame(&path, 0.0, probed.info.width, probed.info.height)?;

		let shared = Arc::new(Mutex::new(SharedState {
			playing:       false,
			position_secs: 0.0,
			duration_secs: probed.info.duration_secs,
			volume:        1.0,
			muted:         headless,
			rate:          1.0,
			looping:       false,
			ended:         false,
			ready:         true,
			info:          probed.info.clone(),
			frame_seq:     1,
			latest_frame:  Some(first_frame),
		}));

		let (cmd_tx, cmd_rx) = flume::unbounded::<Cmd>();
		let shared_worker = Arc::clone(&shared);
		let worker = Builder::new("av-ffmpeg-video", Qos::User)
			.spawn(move || {
				run_worker(path, probed, headless, shared_worker, wake, cmd_rx);
			})
			.map_err(|err| AvError::Backend(format!("failed to spawn FFmpeg video thread: {err}")))?;

		Ok((Self { shared, cmd_tx, worker: Mutex::new(Some(worker)) }, temp_file))
	}
}

impl Drop for FfmpegVideoBackend {
	fn drop(&mut self) {
		let _ = self.cmd_tx.send(Cmd::Stop);
		let worker = self.worker.lock().take();
		if let Some(handle) = worker {
			let _ = handle.join();
		}
	}
}

impl VideoBackend for FfmpegVideoBackend {
	fn play(&self) {
		let _ = self.cmd_tx.send(Cmd::Play);
	}

	fn pause(&self) {
		let _ = self.cmd_tx.send(Cmd::Pause);
	}

	fn seek(&self, secs: f64) {
		let _ = self.cmd_tx.send(Cmd::Seek(secs));
	}

	fn step_frame(&self, delta: i32) {
		let _ = self.cmd_tx.send(Cmd::StepFrame(delta));
	}

	fn set_volume(&self, volume: f32) {
		let _ = self.cmd_tx.send(Cmd::SetVolume(volume));
	}

	fn set_muted(&self, muted: bool) {
		let _ = self.cmd_tx.send(Cmd::SetMuted(muted));
	}

	fn set_rate(&self, rate: f32) {
		let _ = self.cmd_tx.send(Cmd::SetRate(rate));
	}

	fn set_looping(&self, looping: bool) {
		let _ = self.cmd_tx.send(Cmd::SetLooping(looping));
	}

	fn state(&self) -> VideoState {
		let s = self.shared.lock();
		VideoState {
			playing:       s.playing,
			position_secs: s.position_secs,
			duration_secs: s.duration_secs,
			volume:        s.volume,
			muted:         s.muted,
			rate:          s.rate,
			looping:       s.looping,
			ended:         s.ended,
			ready:         s.ready,
			info:          s.info.clone(),
		}
	}

	fn latest_frame(&self) -> Option<(u64, VideoFrame)> {
		let s = self.shared.lock();
		let frame = s.latest_frame.as_ref()?;
		Some((s.frame_seq, VideoFrame::Rgba {
			width:    frame.width,
			height:   frame.height,
			pixels:   Arc::clone(&frame.pixels),
			pts_secs: frame.pts_secs,
		}))
	}

	fn copy_frame_rgba(&self) -> Option<Bitmap> {
		let (w, h, pixels) = {
			let s = self.shared.lock();
			let f = s.latest_frame.as_ref()?;
			(f.width, f.height, Arc::clone(&f.pixels))
		};
		premul_rgba_bytes_to_bitmap(w, h, &pixels)
	}
}

/// Active `ffmpeg` video + optional audio streaming child pair.
struct ActivePipes {
	video_child:  Child,
	video_rx:     flume::Receiver<Arc<[u8]>>,
	video_reader: Option<JoinHandle<()>>,
	audio_child:  Option<Child>,
	audio_stop:   Arc<AtomicBool>,
	audio_reader: Option<JoinHandle<()>>,
}

impl ActivePipes {
	fn spawn(
		path: &Path,
		start_secs: f64,
		probed: &ProbedStream,
		headless: bool,
		audio_gain_bits: Arc<AtomicU32>,
		rate: f32,
	) -> Result<Self> {
		let frame_bytes = (probed.info.width as usize)
			.checked_mul(probed.info.height as usize)
			.and_then(|n| n.checked_mul(4))
			.ok_or_else(|| AvError::Decode("video frame byte size overflow".to_string()))?;

		let mut video_child = Command::new("ffmpeg")
			.args(["-v", "error", "-nostdin", "-ss"])
			.arg(format!("{:.3}", start_secs.max(0.0)))
			.arg("-i")
			.arg(path)
			.args(["-an", "-f", "rawvideo", "-pix_fmt", "rgba", "-"])
			.stdin(Stdio::null())
			.stdout(Stdio::piped())
			.stderr(Stdio::null())
			.spawn()
			.map_err(|err| AvError::Backend(format!("failed to spawn ffmpeg video pipe: {err}")))?;

		let mut stdout = video_child
			.stdout
			.take()
			.ok_or_else(|| AvError::Backend("ffmpeg stdout pipe missing".to_string()))?;

		let (video_tx, video_rx) = flume::bounded::<Arc<[u8]>>(2);
		let video_reader = Builder::new("av-ffmpeg-vread", Qos::User)
			.spawn(move || {
				let mut buf = vec![0u8; frame_bytes];
				loop {
					if stdout.read_exact(&mut buf).is_err() {
						break;
					}
					let frame = Arc::<[u8]>::from(buf.as_slice());
					if video_tx.send(frame).is_err() {
						break;
					}
				}
			})
			.ok();

		// Spawn synchronized audio pipe when audio is present, not headless, and
		// playing at ~1.0x.
		let audio_stop = Arc::new(AtomicBool::new(false));
		let (audio_child, audio_reader) =
			if !headless && probed.info.has_audio && (rate - 1.0).abs() < 0.05 {
				let sr = probed.sample_rate.max(8_000);
				let ch = probed.channels.clamp(1, 2);
				match Command::new("ffmpeg")
					.args(["-v", "error", "-nostdin", "-ss"])
					.arg(format!("{:.3}", start_secs.max(0.0)))
					.arg("-i")
					.arg(path)
					.args(["-vn", "-f", "f32le", "-ac"])
					.arg(ch.to_string())
					.arg("-ar")
					.arg(sr.to_string())
					.arg("-")
					.stdin(Stdio::null())
					.stdout(Stdio::piped())
					.stderr(Stdio::null())
					.spawn()
				{
					Ok(mut child) => {
						if let Some(mut aout) = child.stdout.take() {
							let stop_flag = Arc::clone(&audio_stop);
							let reader = Builder::new("av-ffmpeg-aread", Qos::User)
								.spawn(move || {
									let mut sink = open_sink(sr, ch, false);
									let mut raw = vec![0u8; 4096];
									let mut samples = Vec::<f32>::with_capacity(1024);
									while !stop_flag.load(Ordering::Relaxed) {
										match aout.read(&mut raw) {
											Ok(0) | Err(_) => break,
											Ok(n) => {
												let aligned = n & !3;
												let gain =
													f32::from_bits(audio_gain_bits.load(Ordering::Relaxed));
												samples.clear();
												for c in raw[..aligned].as_chunks::<4>().0 {
													samples.push(f32::from_le_bytes(*c) * gain);
												}
												if !samples.is_empty() && sink.write_f32(&samples).is_err() {
													break;
												}
											},
										}
									}
									sink.flush();
								})
								.ok();
							(Some(child), reader)
						} else {
							let _ = child.kill();
							let _ = child.wait();
							(None, None)
						}
					},
					Err(_) => (None, None),
				}
			} else {
				(None, None)
			};

		Ok(Self { video_child, video_rx, video_reader, audio_child, audio_stop, audio_reader })
	}

	fn stop(mut self) {
		self.audio_stop.store(true, Ordering::Relaxed);
		let _ = self.video_child.kill();
		if let Some(mut achild) = self.audio_child.take() {
			let _ = achild.kill();
			let _ = achild.wait();
		}
		drop(self.video_rx);
		let _ = self.video_child.wait();
		if let Some(h) = self.video_reader.take() {
			let _ = h.join();
		}
		if let Some(h) = self.audio_reader.take() {
			let _ = h.join();
		}
	}
}

/// Controller worker driving `ffmpeg` pipes, frame pacing, seeking, and
/// stepping.
fn run_worker(
	path: PathBuf,
	probed: ProbedStream,
	headless: bool,
	shared: Arc<Mutex<SharedState>>,
	wake: Option<Wake>,
	cmd_rx: flume::Receiver<Cmd>,
) {
	notify_wake(wake.as_ref());

	let mut playing = false;
	let mut volume = 1.0f32;
	let mut muted = headless;
	let mut rate = 1.0f32;
	let mut looping = false;
	let mut position_secs = 0.0f64;
	let mut pipes: Option<ActivePipes> = None;
	let mut stream_start_pts = 0.0f64;
	let mut stream_frame_idx = 0u64;
	let mut wall_origin = Instant::now();
	let audio_gain_bits = Arc::new(AtomicU32::new(if muted {
		0.0f32.to_bits()
	} else {
		1.0f32.to_bits()
	}));

	let frame_dur_secs = 1.0 / f64::from(probed.info.fps.max(1.0));
	let mut pending_cmd: Option<Cmd> = None;

	loop {
		let cmd = if let Some(c) = pending_cmd.take() {
			Some(c)
		} else if playing {
			cmd_rx.try_recv().ok()
		} else {
			match cmd_rx.recv() {
				Ok(c) => Some(c),
				Err(_) => Some(Cmd::Stop),
			}
		};

		if let Some(cmd) = cmd {
			match cmd {
				Cmd::Play => {
					if shared.lock().ended {
						position_secs = 0.0;
					}
					if let Some(p) = pipes.take() {
						p.stop();
					}
					match ActivePipes::spawn(
						&path,
						position_secs,
						&probed,
						headless,
						Arc::clone(&audio_gain_bits),
						rate,
					) {
						Ok(p) => {
							pipes = Some(p);
							playing = true;
							stream_start_pts = position_secs;
							stream_frame_idx = 0;
							wall_origin = Instant::now();
							let mut s = shared.lock();
							s.playing = true;
							s.ended = false;
							drop(s);
							notify_wake(wake.as_ref());
						},
						Err(err) => {
							tracing::debug!(%err, "failed to start ffmpeg playback");
						},
					}
				},
				Cmd::Pause => {
					playing = false;
					if let Some(p) = pipes.take() {
						p.stop();
					}
					shared.lock().playing = false;
					notify_wake(wake.as_ref());
				},
				Cmd::Seek(secs) => {
					let target = probed
						.info
						.duration_secs
						.map_or_else(|| secs.max(0.0), |dur| secs.clamp(0.0, dur));
					let was_playing = playing;
					if let Some(p) = pipes.take() {
						p.stop();
					}
					position_secs = target;
					if let Ok(frame) =
						grab_single_frame(&path, target, probed.info.width, probed.info.height)
					{
						publish_frame(&shared, frame, wake.as_ref());
					} else {
						shared.lock().position_secs = target;
						notify_wake(wake.as_ref());
					}
					shared.lock().ended = false;
					if was_playing {
						if let Ok(p) = ActivePipes::spawn(
							&path,
							target,
							&probed,
							headless,
							Arc::clone(&audio_gain_bits),
							rate,
						) {
							pipes = Some(p);
							stream_start_pts = target;
							stream_frame_idx = 0;
							wall_origin = Instant::now();
						} else {
							playing = false;
							shared.lock().playing = false;
						}
					}
				},
				Cmd::StepFrame(delta) => {
					if playing {
						playing = false;
						if let Some(p) = pipes.take() {
							p.stop();
						}
						shared.lock().playing = false;
					}
					let raw_target = (position_secs + f64::from(delta) * frame_dur_secs).max(0.0);
					let target = probed
						.info
						.duration_secs
						.map_or(raw_target, |dur| raw_target.min(dur));
					position_secs = target;
					if let Ok(frame) =
						grab_single_frame(&path, target, probed.info.width, probed.info.height)
					{
						shared.lock().ended = false;
						publish_frame(&shared, frame, wake.as_ref());
					}
				},
				Cmd::SetVolume(v) => {
					volume = v;
					let g = if muted { 0.0 } else { volume };
					audio_gain_bits.store(g.to_bits(), Ordering::Relaxed);
					shared.lock().volume = v;
					notify_wake(wake.as_ref());
				},
				Cmd::SetMuted(m) => {
					muted = headless || m;
					let g = if muted { 0.0 } else { volume };
					audio_gain_bits.store(g.to_bits(), Ordering::Relaxed);
					shared.lock().muted = muted;
					notify_wake(wake.as_ref());
				},
				Cmd::SetRate(r) => {
					rate = r;
					shared.lock().rate = r;
					if playing {
						if let Some(p) = pipes.take() {
							p.stop();
						}
						if let Ok(p) = ActivePipes::spawn(
							&path,
							position_secs,
							&probed,
							headless,
							Arc::clone(&audio_gain_bits),
							rate,
						) {
							pipes = Some(p);
							stream_start_pts = position_secs;
							stream_frame_idx = 0;
							wall_origin = Instant::now();
						} else {
							playing = false;
							shared.lock().playing = false;
						}
					}
					notify_wake(wake.as_ref());
				},
				Cmd::SetLooping(enabled) => {
					looping = enabled;
					shared.lock().looping = enabled;
				},
				Cmd::Stop => {
					if let Some(p) = pipes.take() {
						p.stop();
					}
					break;
				},
			}
			continue;
		}

		if !playing {
			continue;
		}

		let next_frame = if let Some(p) = &pipes {
			p.video_rx.recv_timeout(Duration::from_millis(50))
		} else {
			playing = false;
			continue;
		};

		match next_frame {
			Ok(pixels) => {
				let pts_secs = stream_start_pts + (stream_frame_idx as f64) * frame_dur_secs;
				let target_wall = ((pts_secs - stream_start_pts) / f64::from(rate)).max(0.0);
				let elapsed = wall_origin.elapsed().as_secs_f64();
				if target_wall > elapsed {
					let wait = Duration::from_secs_f64((target_wall - elapsed).min(0.25));
					if let Ok(early) = cmd_rx.recv_timeout(wait) {
						pending_cmd = Some(early);
						if matches!(
							pending_cmd,
							Some(Cmd::Stop | Cmd::Pause | Cmd::Seek(_) | Cmd::StepFrame(_))
						) {
							continue;
						}
					}
				}
				stream_frame_idx += 1;
				position_secs = pts_secs;
				publish_frame(
					&shared,
					RgbaFrame { width: probed.info.width, height: probed.info.height, pixels, pts_secs },
					wake.as_ref(),
				);
			},
			Err(flume::RecvTimeoutError::Timeout) => {},
			Err(flume::RecvTimeoutError::Disconnected) => {
				if let Some(p) = pipes.take() {
					p.stop();
				}
				if looping {
					position_secs = 0.0;
					if let Ok(p) = ActivePipes::spawn(
						&path,
						0.0,
						&probed,
						headless,
						Arc::clone(&audio_gain_bits),
						rate,
					) {
						pipes = Some(p);
						stream_start_pts = 0.0;
						stream_frame_idx = 0;
						wall_origin = Instant::now();
					} else {
						playing = false;
						shared.lock().playing = false;
						notify_wake(wake.as_ref());
					}
				} else {
					playing = false;
					let mut s = shared.lock();
					s.playing = false;
					s.ended = true;
					if let Some(dur) = s.duration_secs {
						s.position_secs = dur;
					}
					drop(s);
					notify_wake(wake.as_ref());
				}
			},
		}
	}
}

fn publish_frame(shared: &Arc<Mutex<SharedState>>, frame: RgbaFrame, wake: Option<&Wake>) {
	let mut s = shared.lock();
	s.position_secs = frame.pts_secs;
	s.frame_seq = s.frame_seq.saturating_add(1);
	s.latest_frame = Some(frame);
	drop(s);
	notify_wake(wake);
}

/// Probes stream dimensions, FPS, duration, and codecs via `ffprobe` on `PATH`.
fn probe_with_ffprobe(path: &Path) -> Result<ProbedStream> {
	let output = Command::new("ffprobe")
		.args([
			"-v",
			"error",
			"-show_entries",
			"format=duration:stream=codec_type,codec_name,width,height,avg_frame_rate,r_frame_rate,\
			 sample_rate,channels",
			"-of",
			"default=noprint_wrappers=0",
		])
		.arg(path)
		.stdin(Stdio::null())
		.stdout(Stdio::piped())
		.stderr(Stdio::null())
		.output()
		.map_err(|err| AvError::Backend(format!("ffprobe unavailable: {err}")))?;

	if !output.status.success() {
		return Err(AvError::Backend("ffprobe failed to inspect media".to_string()));
	}

	let text = String::from_utf8_lossy(&output.stdout);
	let mut in_stream = false;
	let mut in_format = false;

	let mut cur_type = String::new();
	let mut cur_codec = String::new();
	let mut cur_w = 0u32;
	let mut cur_h = 0u32;
	let mut cur_avg_fps = 0.0f32;
	let mut cur_r_fps = 0.0f32;
	let mut cur_sr = 0u32;
	let mut cur_ch = 0u16;

	let mut video_found = false;
	let mut width = 0u32;
	let mut height = 0u32;
	let mut fps = 30.0f32;
	let mut video_codec = String::new();
	let mut has_audio = false;
	let mut audio_codec = None;
	let mut sample_rate = 48_000u32;
	let mut channels = 2u16;
	let mut duration_secs = None;

	for raw_line in text.lines() {
		let line = raw_line.trim();
		match line {
			"[STREAM]" => {
				in_stream = true;
				cur_type.clear();
				cur_codec.clear();
				cur_w = 0;
				cur_h = 0;
				cur_avg_fps = 0.0;
				cur_r_fps = 0.0;
				cur_sr = 0;
				cur_ch = 0;
			},
			"[/STREAM]" => {
				in_stream = false;
				if cur_type == "video" && !video_found && cur_w > 0 && cur_h > 0 {
					video_found = true;
					width = cur_w;
					height = cur_h;
					fps = if cur_avg_fps > 0.0 {
						cur_avg_fps
					} else if cur_r_fps > 0.0 {
						cur_r_fps
					} else {
						30.0
					}
					.clamp(1.0, 240.0);
					video_codec = format_ffmpeg_codec(&cur_codec);
				} else if cur_type == "audio" && !has_audio {
					has_audio = true;
					audio_codec = (!cur_codec.is_empty()).then(|| format_ffmpeg_codec(&cur_codec));
					if cur_sr > 0 {
						sample_rate = cur_sr;
					}
					if cur_ch > 0 {
						channels = cur_ch;
					}
				}
			},
			"[FORMAT]" => in_format = true,
			"[/FORMAT]" => in_format = false,
			_ => {
				let Some((key, val)) = line.split_once('=') else {
					continue;
				};
				if in_stream {
					match key {
						"codec_type" => cur_type = val.to_string(),
						"codec_name" => cur_codec = val.to_string(),
						"width" => cur_w = val.parse().unwrap_or(0),
						"height" => cur_h = val.parse().unwrap_or(0),
						"avg_frame_rate" => cur_avg_fps = parse_rational_fps(val),
						"r_frame_rate" => cur_r_fps = parse_rational_fps(val),
						"sample_rate" => cur_sr = val.parse().unwrap_or(0),
						"channels" => cur_ch = val.parse().unwrap_or(0),
						_ => {},
					}
				} else if in_format
					&& key == "duration"
					&& let Ok(d) = val.parse::<f64>()
					&& d.is_finite()
					&& d > 0.0
				{
					duration_secs = Some(d);
				}
			},
		}
	}

	if !video_found {
		return Err(AvError::NoVideoTrack);
	}
	if width > MAX_VIDEO_DIM
		|| height > MAX_VIDEO_DIM
		|| u64::from(width) * u64::from(height) > MAX_VIDEO_PIXELS
	{
		return Err(AvError::Decode(format!(
			"FFmpeg video dimensions {width}x{height} exceed safety limits"
		)));
	}

	Ok(ProbedStream {
		info: VideoInfo {
			width,
			height,
			fps,
			duration_secs,
			codec: video_codec,
			audio_codec,
			has_audio,
			backend: "FFmpeg",
		},
		sample_rate,
		channels,
	})
}

/// Decodes a single RGBA8 frame at `pts_secs` by invoking `ffmpeg -frames:v 1`.
fn grab_single_frame(path: &Path, pts_secs: f64, width: u32, height: u32) -> Result<RgbaFrame> {
	let expected = (width as usize)
		.checked_mul(height as usize)
		.and_then(|n| n.checked_mul(4))
		.ok_or_else(|| AvError::Decode("video frame byte size overflow".to_string()))?;

	let output = Command::new("ffmpeg")
		.args(["-v", "error", "-nostdin", "-ss"])
		.arg(format!("{:.3}", pts_secs.max(0.0)))
		.arg("-i")
		.arg(path)
		.args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgba", "-"])
		.stdin(Stdio::null())
		.stdout(Stdio::piped())
		.stderr(Stdio::null())
		.output()
		.map_err(|err| AvError::Backend(format!("ffmpeg unavailable: {err}")))?;

	if !output.status.success() || output.stdout.len() < expected {
		return Err(AvError::Decode("ffmpeg failed to decode video frame".to_string()));
	}
	Ok(RgbaFrame { width, height, pixels: Arc::from(&output.stdout[..expected]), pts_secs })
}

fn parse_rational_fps(s: &str) -> f32 {
	if let Some((num, den)) = s.split_once('/') {
		let n: f32 = num.parse().unwrap_or(0.0);
		let d: f32 = den.parse().unwrap_or(0.0);
		if n > 0.0 && d > 0.0 {
			return n / d;
		}
	}
	s.parse::<f32>().unwrap_or(0.0)
}

fn format_ffmpeg_codec(name: &str) -> String {
	match name.to_ascii_lowercase().as_str() {
		"h264" => "H.264".to_string(),
		"hevc" | "h265" => "HEVC".to_string(),
		"vp9" => "VP9".to_string(),
		"vp8" => "VP8".to_string(),
		"av1" => "AV1".to_string(),
		"mjpeg" => "MJPEG".to_string(),
		"mpeg4" => "MPEG-4".to_string(),
		"prores" => "ProRes".to_string(),
		"aac" => "AAC".to_string(),
		"opus" => "Opus".to_string(),
		"vorbis" => "Vorbis".to_string(),
		"mp3" => "MP3".to_string(),
		"flac" => "FLAC".to_string(),
		"alac" => "ALAC".to_string(),
		s if s.starts_with("pcm_") => "PCM".to_string(),
		other => other.to_ascii_uppercase(),
	}
}
