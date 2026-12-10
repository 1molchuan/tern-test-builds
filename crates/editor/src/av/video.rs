//! [`VideoView`]: the native GPU video player (`Mode::Video`).
//!
//! Opens video streams off the UI thread via `stencil_code::work`, presents
//! zero-copy `IOSurface` frames on macOS (`add_external_image`) or in-place
//! updated premultiplied RGBA8 textures (`update_image`) with zero per-frame
//! DOM relayout, and overlays a Geist Glass transport HUD bar with timeline
//! scrubbing, frame stepping, playback speed, loop, mute, and volume controls.

use std::{
	cell::RefCell,
	path::{Path, PathBuf},
	rc::Rc,
	sync::Arc,
};

use stencil_av::{MediaSource, VideoFrame, VideoInfo, VideoPlayer};
use stencil_code::{
	MenuContext,
	work::{self, Budget, Handle, Task},
};
use stencil_color::Rgba;
use stencil_icons::Icon;
use stencil_kit::toast;
use stencil_math::{Rect, Size};
use stencil_thread::Wake;
use stencil_ui::{
	ClipboardData, Event, ImageKey, Key, NodeId, PaintCx, Painted, PointerButton, Ui, VarColor,
	gfx::{self, Radii, Sampling},
	ui,
};

use super::{
	VolumeBarPainted, VolumeBarState, format_fps, format_rate, format_time_pair, format_timecode,
	fraction_x, is_secondary_click, media_extension, next_rate, set_button_icon,
};
use crate::{EditorHost, VideoMut};

/// Identifies the source currently loaded or opening in [`VideoView`].
#[derive(Default)]
enum VideoSourceKey {
	#[default]
	None,
	Path(PathBuf),
	Bytes(Arc<[u8]>),
}

/// Background worker task opening [`VideoPlayer`].
struct OpenVideoTask {
	source:   MediaSource,
	headless: bool,
	wake:     Wake,
	done:     bool,
}

impl Task for OpenVideoTask {
	type Out = Result<VideoPlayer, String>;

	fn run(&mut self, _budget: &Budget, out: &mut Vec<Self::Out>) -> bool {
		if !self.done {
			self.done = true;
			let res = VideoPlayer::open(self.source.clone(), self.headless, Some(self.wake.clone()))
				.map_err(|err| err.to_string());
			out.push(res);
		}
		true
	}
}

/// Shared GPU frame state read by [`VideoStagePainted`].
#[derive(Default)]
struct VideoStageState {
	image:       Option<ImageKey>,
	width:       u32,
	height:      u32,
	is_external: bool,
}

/// GPU painter for the `.ed-video-stage` video surface.
struct VideoStagePainted {
	state:  Rc<RefCell<VideoStageState>>,
	bg_tok: VarColor,
}

impl VideoStagePainted {
	fn new(state: &Rc<RefCell<VideoStageState>>) -> Self {
		Self { state: Rc::clone(state), bg_tok: VarColor::default() }
	}
}

impl Painted for VideoStagePainted {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let bounds = cx.content;
		if bounds.w <= 0.0 || bounds.h <= 0.0 {
			return;
		}
		self.bg_tok.sync(cx.style, "--ed-video-bg");
		let bg = self.bg_tok.get(Rgba::new(0.04, 0.045, 0.055, 1.0));
		cx.scene.fill(bounds, Radii::ZERO, &gfx::Paint::Solid(bg));

		let (image, w, h) = {
			let st = self.state.borrow();
			(st.image, st.width, st.height)
		};
		let Some(key) = image else {
			return;
		};
		if w == 0 || h == 0 {
			return;
		}
		let Some(img) = cx.image(key) else {
			return;
		};

		let src_aspect = w as f32 / h as f32;
		let dst_aspect = bounds.w / bounds.h;
		let (draw_w, draw_h) = if src_aspect > dst_aspect {
			(bounds.w, bounds.w / src_aspect)
		} else {
			(bounds.h * src_aspect, bounds.h)
		};
		let draw_x = bounds.x + (bounds.w - draw_w) * 0.5;
		let draw_y = bounds.y + (bounds.h - draw_h) * 0.5;
		let rect = Rect::new(draw_x, draw_y, draw_w, draw_h);
		cx.scene
			.image(rect, Radii::ZERO, img, 1.0, Sampling::Linear);
	}
}

/// Shared state read by [`TimelinePainted`].
#[derive(Default)]
struct TimelineState {
	progress:  f32,
	hover:     Option<f32>,
	scrubbing: bool,
}

/// GPU painter for the video timeline scrubber (`.ed-video-scrub`).
struct TimelinePainted {
	state:  Rc<RefCell<TimelineState>>,
	tokens: [VarColor; 4],
}

impl TimelinePainted {
	fn new(state: &Rc<RefCell<TimelineState>>) -> Self {
		Self { state: Rc::clone(state), tokens: Default::default() }
	}
}

impl Painted for TimelinePainted {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let (progress, hover, scrubbing) = {
			let st = self.state.borrow();
			(st.progress, st.hover, st.scrubbing)
		};
		let bounds = cx.content;
		if bounds.w <= 4.0 || bounds.h <= 2.0 {
			return;
		}

		let [track_tok, accent_tok, hover_tok, knob_tok] = &mut self.tokens;
		track_tok.sync(cx.style, "--ed-video-track");
		accent_tok.sync(cx.style, "--accent");
		hover_tok.sync(cx.style, "--ed-video-hover");
		knob_tok.sync(cx.style, "--ed-video-knob");

		let track_col = track_tok.get(Rgba::new(1.0, 1.0, 1.0, 0.22));
		let accent = accent_tok.get(Rgba::new(0.24, 0.56, 0.98, 1.0));
		let hover_col = hover_tok.get(Rgba::new(1.0, 1.0, 1.0, 0.34));
		let knob_col = knob_tok.get(Rgba::WHITE);

		let active = scrubbing || hover.is_some();
		let pad = 6.0;
		let track_w = (bounds.w - pad * 2.0).max(2.0);
		let track_h = if active { 5.0 } else { 3.5 };
		let track_x = bounds.x + pad;
		let track_y = bounds.y + (bounds.h - track_h) * 0.5;
		let track_r = Radii::all(track_h * 0.5);

		// Base track.
		cx.scene.fill(
			Rect::new(track_x, track_y, track_w, track_h),
			track_r,
			&gfx::Paint::Solid(track_col),
		);

		// Hover preview fill.
		if let Some(hover) = hover {
			let hw = track_w * hover.clamp(0.0, 1.0);
			if hw > 0.5 {
				cx.scene.fill(
					Rect::new(track_x, track_y, hw, track_h),
					track_r,
					&gfx::Paint::Solid(hover_col),
				);
			}
		}

		// Elapsed progress fill.
		let progress = progress.clamp(0.0, 1.0);
		let fill_w = track_w * progress;
		if fill_w > 0.5 {
			cx.scene.fill(
				Rect::new(track_x, track_y, fill_w, track_h),
				track_r,
				&gfx::Paint::Solid(accent),
			);
		}

		// Thumb knob.
		let knob_d = if scrubbing {
			13.0
		} else if hover.is_some() {
			11.0
		} else {
			8.0
		};
		let knob_x = track_x + fill_w - knob_d * 0.5;
		let knob_y = bounds.y + (bounds.h - knob_d) * 0.5;
		let knob_rect = Rect::new(knob_x, knob_y, knob_d, knob_d);
		cx.scene
			.fill(knob_rect, Radii::all(knob_d * 0.5), &gfx::Paint::Solid(knob_col));
		cx.scene.ring(
			knob_rect,
			Radii::all(knob_d * 0.5),
			1.0,
			&gfx::Paint::Solid(Rgba::new(0.0, 0.0, 0.0, 0.30)),
		);
	}
}

/// Native GPU video player view (`Mode::Video`).
pub struct VideoView {
	root:           NodeId,
	stage:          NodeId,
	hud:            NodeId,
	scrub:          NodeId,
	play_btn:       NodeId,
	time_el:        NodeId,
	rate_btn:       NodeId,
	loop_btn:       NodeId,
	mute_btn:       NodeId,
	vol_bar:        NodeId,
	error_box:      NodeId,
	error_detail:   NodeId,
	waker:          Wake,
	headless:       bool,
	source_key:     VideoSourceKey,
	opening:        Option<Handle<Result<VideoPlayer, String>>>,
	player:         Option<VideoPlayer>,
	info:           Option<VideoInfo>,
	error:          Option<String>,
	stage_state:    Rc<RefCell<VideoStageState>>,
	timeline_state: Rc<RefCell<TimelineState>>,
	vol_state:      Rc<RefCell<VolumeBarState>>,
	last_frame_seq: u64,
	shown_playing:  bool,
	shown_muted:    bool,
	shown_looping:  bool,
	shown_rate:     String,
	shown_time:     String,
	last_pos_secs:  f64,
	duration_secs:  Option<f64>,
	scrubbing_vol:  bool,
}

impl VideoView {
	/// Mounts a [`VideoView`] for file block `id` inside `parent`.
	pub fn mount<A: EditorHost>(ui: &mut Ui<A>, parent: NodeId, id: u64, waker: &Wake) -> Self {
		let r = ui!(ui, parent =>
			<div class="ed-video" tabindex="0" role="region" aria-label="Video player"
				on:keydown={move |app: &mut A, ev| on_keydown(app, id, ev)}>
				<div ref=stage class="ed-video-stage"
					on:pointerdown={move |app: &mut A, ev| on_stage_down(app, id, ev)}/>
				<div ref=hud class="ed-video-hud"
					on:pointerdown={|_app: &mut A, ev| ev.stop()}>
					<div ref=scrub class="ed-video-scrub" role="slider" aria-label="Seek timeline"
						on:pointerdown={move |app: &mut A, ev| on_scrub_down(app, id, ev)}
						on:pointermove={move |app: &mut A, ev| on_scrub_move(app, id, ev)}
						on:pointerup={move |app: &mut A, ev| on_scrub_up(app, id, ev)}
						on:pointercancel={move |app: &mut A, _| on_scrub_cancel(app, id)}
						on:pointerleave={move |app: &mut A, _| on_scrub_leave(app, id)}/>
					<div class="ed-video-controls">
						<div class="ed-av-group">
							<button ref=play_btn class="ed-av-play" title="Play" aria-label="Play"
								on:pointerdown={|_app: &mut A, ev| ev.stop()}
								on:click={move |app: &mut A, _| with_video(app, id, |ui, v| v.toggle(ui))}>
								<i:play/>
							</button>
							<button class="ed-av-btn" title="Previous frame (,)" aria-label="Previous frame"
								on:pointerdown={|_app: &mut A, ev| ev.stop()}
								on:click={move |app: &mut A, _| with_video(app, id, |ui, v| v.step_frame(ui, -1))}>
								<i:frame-prev/>
							</button>
							<button class="ed-av-btn" title="Next frame (.)" aria-label="Next frame"
								on:pointerdown={|_app: &mut A, ev| ev.stop()}
								on:click={move |app: &mut A, _| with_video(app, id, |ui, v| v.step_frame(ui, 1))}>
								<i:frame-next/>
							</button>
							<span ref=time_el class="ed-av-time">"00:00 / 00:00"</span>
						</div>
						<span class="ed-av-sp"/>
						<div class="ed-av-group">
							<button ref=rate_btn class="ed-av-rate" title="Playback speed" aria-label="Playback speed"
								on:pointerdown={|_app: &mut A, ev| ev.stop()}
								on:click={move |app: &mut A, _| with_video(app, id, |ui, v| v.cycle_rate(ui))}>
								"1×"
							</button>
							<button ref=loop_btn class="ed-av-btn" title="Loop" aria-label="Toggle loop"
								on:pointerdown={|_app: &mut A, ev| ev.stop()}
								on:click={move |app: &mut A, _| with_video(app, id, |ui, v| v.toggle_loop(ui))}>
								<i:repeat/>
							</button>
							<button ref=mute_btn class="ed-av-btn" title="Mute" aria-label="Toggle mute"
								on:pointerdown={|_app: &mut A, ev| ev.stop()}
								on:click={move |app: &mut A, _| with_video(app, id, |ui, v| v.toggle_mute(ui))}>
								<i:volume/>
							</button>
							<div ref=vol_bar class="ed-av-vol" role="slider" aria-label="Volume"
								on:pointerdown={move |app: &mut A, ev| on_vol_down(app, id, ev)}
								on:pointermove={move |app: &mut A, ev| on_vol_move(app, id, ev)}
								on:pointerup={move |app: &mut A, ev| on_vol_up(app, id, ev)}
								on:pointercancel={move |app: &mut A, _| on_vol_cancel(app, id)}
								on:pointerenter={move |app: &mut A, _| on_vol_hover(app, id, true)}
								on:pointerleave={move |app: &mut A, _| on_vol_hover(app, id, false)}/>
						</div>
					</div>
				</div>
				<div ref=error_box class="ed-av-error ed-off" role="alert">
					<span class="ed-av-error-ic"><i:warn/></span>
					<div class="ed-av-error-t">"Cannot play video"</div>
					<div ref=error_detail class="ed-av-error-s"/>
				</div>
			</div>
		);

		let stage_state = Rc::new(RefCell::new(VideoStageState::default()));
		let timeline_state = Rc::new(RefCell::new(TimelineState::default()));
		let vol_state = Rc::new(RefCell::new(VolumeBarState { volume: 1.0, ..Default::default() }));

		ui.set_painted(r.stage, VideoStagePainted::new(&stage_state));
		ui.set_painted(r.scrub, TimelinePainted::new(&timeline_state));
		ui.set_painted(r.vol_bar, VolumeBarPainted::new(&vol_state));

		Self {
			root: r.root,
			stage: r.stage,
			hud: r.hud,
			scrub: r.scrub,
			play_btn: r.play_btn,
			time_el: r.time_el,
			rate_btn: r.rate_btn,
			loop_btn: r.loop_btn,
			mute_btn: r.mute_btn,
			vol_bar: r.vol_bar,
			error_box: r.error_box,
			error_detail: r.error_detail,
			waker: waker.clone(),
			headless: false,
			source_key: VideoSourceKey::None,
			opening: None,
			player: None,
			info: None,
			error: None,
			stage_state,
			timeline_state,
			vol_state,
			last_frame_seq: 0,
			shown_playing: false,
			shown_muted: false,
			shown_looping: false,
			shown_rate: String::from("1×"),
			shown_time: String::from("00:00 / 00:00"),
			last_pos_secs: 0.0,
			duration_secs: None,
			scrubbing_vol: false,
		}
	}

	/// The `.ed-video` root element.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// Gives the player keyboard focus.
	pub fn focus<A: 'static>(&self, ui: &mut Ui<A>) {
		ui.focus(self.root);
	}

	/// Sets whether new streams open muted with deterministic headless pacing.
	pub const fn set_headless(&mut self, headless: bool) {
		self.headless = headless;
	}

	/// Pauses playback if currently playing.
	pub fn pause(&self) {
		if let Some(player) = &self.player {
			player.pause();
		}
	}

	/// Streams a video file straight from disk at `path`. Cheap no-op when
	/// `path` is already loaded or opening.
	pub fn show_path<A: EditorHost>(&mut self, ui: &mut Ui<A>, path: &Path) {
		if let VideoSourceKey::Path(prev) = &self.source_key
			&& prev.as_path() == path
		{
			return;
		}
		self.source_key = VideoSourceKey::Path(path.to_path_buf());
		self.open_source(ui, MediaSource::path(path));
	}

	/// Loads a video from in-memory `bytes` (remote files, `QuickLook`, tests).
	/// Cheap no-op when `bytes` points to the same allocation.
	pub fn show_bytes<A: EditorHost>(&mut self, ui: &mut Ui<A>, bytes: &Arc<[u8]>, name: &str) {
		if let VideoSourceKey::Bytes(prev) = &self.source_key
			&& Arc::ptr_eq(prev, bytes)
		{
			return;
		}
		self.source_key = VideoSourceKey::Bytes(Arc::clone(bytes));
		let ext = media_extension(name);
		self.open_source(ui, MediaSource::bytes(Arc::clone(bytes), ext));
	}

	/// Starts background opening of `source` after releasing any previous
	/// player and GPU texture.
	fn open_source<A: 'static>(&mut self, ui: &mut Ui<A>, source: MediaSource) {
		self.clear_active(ui);
		self.error = None;
		self.info = None;
		self.duration_secs = None;
		self.last_pos_secs = 0.0;
		self.last_frame_seq = 0;

		ui.add_class(self.error_box, "ed-off");
		ui.remove_class(self.hud, "ed-off");
		ui.add_class(self.root, "loading");

		{
			let mut ts = self.timeline_state.borrow_mut();
			ts.progress = 0.0;
			ts.hover = None;
			ts.scrubbing = false;
		}
		ui.mark_paint(self.stage);
		ui.mark_paint(self.scrub);

		let wake = self.waker.clone();
		let headless = self.headless;
		self.opening = Some(work::spawn(
			OpenVideoTask { source, headless, wake: wake.clone(), done: false },
			wake,
		));
	}

	/// Polls background open completion, uploads newly decoded frames with zero
	/// relayout, and syncs transport HUD state. Returns `true` while loading,
	/// awaiting frame 0, or playing.
	pub fn tick<A: EditorHost>(&mut self, ui: &mut Ui<A>, _now: f64) -> bool {
		let mut open_result = None;
		if let Some(handle) = &self.opening {
			let done = handle.drain(|res| open_result = Some(res));
			if open_result.is_some() || done {
				self.opening = None;
			} else {
				#[cfg(wasm)]
				work::drive(ui);
			}
		}

		if let Some(res) = open_result {
			self.apply_open_result(ui, res);
		}

		let Some(player) = &self.player else {
			return self.opening.is_some();
		};

		let frame = player.latest_frame();
		let st = player.state();

		if let Some((seq, frame)) = frame
			&& seq != self.last_frame_seq
		{
			self.last_frame_seq = seq;
			self.upload_frame(ui, frame);
		}

		self.duration_secs = st.duration_secs;
		if self.info.is_none() || st.info.width > 0 {
			self.info = Some(st.info.clone());
		}

		let scrubbing = self.timeline_state.borrow().scrubbing;
		if !scrubbing {
			let pos = st.position_secs;
			let progress = st
				.duration_secs
				.filter(|&d| d > 0.0)
				.map_or(0.0, |d| (pos / d).clamp(0.0, 1.0) as f32);
			let moved = (pos - self.last_pos_secs).abs() > 1e-3;
			self.last_pos_secs = pos;
			let old_progress = self.timeline_state.borrow().progress;
			if moved || (old_progress - progress).abs() > 1e-4 {
				self.timeline_state.borrow_mut().progress = progress;
				ui.mark_paint(self.scrub);
			}
			self.sync_timecode(ui, pos, st.duration_secs);
		}

		self.sync_controls(ui, st.playing, st.muted, st.looping, st.rate, st.volume);
		st.playing || self.opening.is_some() || (self.last_frame_seq == 0 && !st.ready)
	}

	/// True once background open settled and frame 0 (or an error card) has
	/// arrived.
	pub fn settled(&self) -> bool {
		if self.opening.is_some() {
			return false;
		}
		if self.error.is_some() || self.player.is_none() {
			return true;
		}
		self.last_frame_seq > 0
			|| self
				.player
				.as_ref()
				.is_some_and(|p| p.state().ready && p.latest_frame().is_none())
	}

	/// Concise toolbar facts summary, e.g.
	/// `"1920 × 1080 · 30 fps · H.264 · 01:45"`.
	pub fn summary(&self) -> String {
		let Some(info) = &self.info else {
			return String::new();
		};
		let mut parts = Vec::with_capacity(4);
		if info.width > 0 && info.height > 0 {
			parts.push(format!("{} × {}", info.width, info.height));
		}
		if let Some(fps) = format_fps(info.fps) {
			parts.push(fps);
		}
		if !info.codec.is_empty() {
			parts.push(info.codec.clone());
		}
		if let Some(dur) = self.duration_secs.or(info.duration_secs)
			&& dur.is_finite()
			&& dur >= 0.0
		{
			parts.push(format_timecode(dur));
		}
		parts.join(" · ")
	}

	/// Natural video frame dimensions in CSS px, when known.
	pub fn intrinsic(&self) -> Option<Size> {
		let (w, h) = {
			let st = self.stage_state.borrow();
			(st.width, st.height)
		};
		if w > 0 && h > 0 {
			return Some(Size::new(w as f32, h as f32));
		}
		let info = self.info.as_ref()?;
		(info.width > 0 && info.height > 0).then(|| Size::new(info.width as f32, info.height as f32))
	}

	/// Returns a straight-alpha RGBA8 bitmap of the current video frame for
	/// clipboard copy.
	pub fn copy_frame_bitmap(&self) -> Option<stencil_image::Bitmap> {
		self.player.as_ref()?.copy_frame_rgba()
	}

	/// Stops playback, drops the player, and releases the active GPU image.
	pub fn release<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.clear_active(ui);
		self.source_key = VideoSourceKey::None;
	}

	/// Drops the active player, open task, and GPU texture.
	fn clear_active<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.opening = None;
		self.player = None;
		self.last_frame_seq = 0;
		let mut st = self.stage_state.borrow_mut();
		if let Some(key) = st.image.take() {
			ui.remove_image(key);
		}
		st.width = 0;
		st.height = 0;
		st.is_external = false;
	}

	/// Applies the completed background open result and immediately pulls frame
	/// 0 if already decoded.
	fn apply_open_result<A: 'static>(&mut self, ui: &mut Ui<A>, res: Result<VideoPlayer, String>) {
		ui.remove_class(self.root, "loading");
		match res {
			Ok(player) => {
				let st = player.state();
				self.duration_secs = st.duration_secs.or(st.info.duration_secs);
				self.last_pos_secs = st.position_secs;
				self.info = Some(st.info.clone());
				self.error = None;
				ui.add_class(self.error_box, "ed-off");
				ui.remove_class(self.hud, "ed-off");
				if let Some((seq, frame)) = player.latest_frame() {
					self.last_frame_seq = seq;
					self.upload_frame(ui, frame);
				}
				self.player = Some(player);
				self.sync_timecode(ui, st.position_secs, self.duration_secs);
				self.sync_controls(ui, st.playing, st.muted, st.looping, st.rate, st.volume);
			},
			Err(msg) => {
				self.error = Some(msg.clone());
				self.player = None;
				ui.set_text(self.error_detail, &msg);
				ui.add_class(self.hud, "ed-off");
				ui.remove_class(self.error_box, "ed-off");
			},
		}
	}

	/// Uploads or updates `frame` on the GPU and marks only `.ed-video-stage`
	/// paint-dirty (zero relayout per video frame).
	fn upload_frame<A: 'static>(&self, ui: &mut Ui<A>, frame: VideoFrame) {
		{
			let mut st = self.stage_state.borrow_mut();
			match frame {
				#[cfg(target_os = "macos")]
				VideoFrame::External { image, width, height, .. } => {
					let key = ui.add_external_image(image);
					if let Some(prev) = st.image.replace(key) {
						ui.remove_image(prev);
					}
					st.width = width;
					st.height = height;
					st.is_external = true;
				},
				VideoFrame::Rgba { width, height, pixels, .. } => {
					if width == 0 || height == 0 {
						return;
					}
					if let Some(key) = st.image
						&& !st.is_external
						&& st.width == width
						&& st.height == height
					{
						ui.update_image(
							key,
							gfx::ImageRegion { x: 0, y: 0, width, height },
							&pixels,
							width as usize * 4,
						);
					} else {
						let key = ui.add_image(gfx::ImageData {
							width,
							height,
							format: gfx::ImageFormat::Rgba8Premul,
							bytes: pixels.to_vec(),
						});
						if let Some(prev) = st.image.replace(key) {
							ui.remove_image(prev);
						}
						st.width = width;
						st.height = height;
						st.is_external = false;
					}
				},
			}
		}
		ui.mark_paint(self.stage);
	}

	fn sync_timecode<A: 'static>(&mut self, ui: &mut Ui<A>, pos: f64, dur: Option<f64>) {
		let label = format_time_pair(pos, dur);
		if label != self.shown_time {
			self.shown_time = label;
			ui.set_text(self.time_el, &self.shown_time);
		}
	}

	fn sync_controls<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		playing: bool,
		muted: bool,
		looping: bool,
		rate: f32,
		volume: f32,
	) {
		if playing != self.shown_playing {
			self.shown_playing = playing;
			set_button_icon(ui, self.play_btn, if playing { Icon::Pause } else { Icon::Play });
			let label = if playing { "Pause" } else { "Play" };
			ui.set_attr(self.play_btn, "title", label);
			ui.set_attr(self.play_btn, "aria-label", label);
			ui.toggle_class(self.play_btn, "playing", playing);
		}
		if muted != self.shown_muted {
			self.shown_muted = muted;
			set_button_icon(ui, self.mute_btn, if muted { Icon::VolumeX } else { Icon::Volume });
			ui.toggle_class(self.mute_btn, "on", muted);
			let label = if muted { "Unmute" } else { "Mute" };
			ui.set_attr(self.mute_btn, "title", label);
			ui.set_attr(self.mute_btn, "aria-label", label);
		}
		if looping != self.shown_looping {
			self.shown_looping = looping;
			ui.toggle_class(self.loop_btn, "on", looping);
		}
		let rate_str = format_rate(rate);
		if rate_str != self.shown_rate {
			self.shown_rate = rate_str;
			ui.set_text(self.rate_btn, &self.shown_rate);
		}
		let vol_changed = {
			let mut vs = self.vol_state.borrow_mut();
			if (vs.volume - volume).abs() > 1e-3 || vs.muted != muted {
				vs.volume = volume;
				vs.muted = muted;
				true
			} else {
				false
			}
		};
		if vol_changed {
			ui.mark_paint(self.vol_bar);
		}
	}

	fn toggle<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if let Some(player) = &self.player {
			player.toggle();
			let st = player.state();
			self.sync_controls(ui, st.playing, st.muted, st.looping, st.rate, st.volume);
		}
	}

	fn seek_delta<A: 'static>(&mut self, ui: &mut Ui<A>, delta_secs: f64) {
		if let Some(player) = &self.player {
			let st = player.state();
			let target = (st.position_secs + delta_secs).max(0.0);
			let target = st.duration_secs.map_or(target, |d| target.min(d));
			player.seek(target);
			self.last_pos_secs = target;
			if let Some(d) = st.duration_secs
				&& d > 0.0
			{
				self.timeline_state.borrow_mut().progress = (target / d).clamp(0.0, 1.0) as f32;
				ui.mark_paint(self.scrub);
			}
			self.sync_timecode(ui, target, st.duration_secs);
		}
	}

	fn seek_fraction<A: 'static>(&mut self, ui: &mut Ui<A>, frac: f32) {
		let frac = frac.clamp(0.0, 1.0);
		self.timeline_state.borrow_mut().progress = frac;
		ui.mark_paint(self.scrub);
		if let Some(dur) = self.duration_secs
			&& dur > 0.0
		{
			let target = f64::from(frac) * dur;
			self.last_pos_secs = target;
			self.sync_timecode(ui, target, Some(dur));
			if let Some(player) = &self.player {
				player.seek(target);
			}
		}
	}

	fn step_frame<A: 'static>(&mut self, ui: &mut Ui<A>, delta: i32) {
		if let Some(player) = &self.player {
			player.pause();
			player.step_frame(delta);
			let st = player.state();
			self.sync_controls(ui, st.playing, st.muted, st.looping, st.rate, st.volume);
		}
	}

	fn cycle_rate<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if let Some(player) = &self.player {
			let st = player.state();
			let next = next_rate(st.rate);
			player.set_rate(next);
			self.sync_controls(ui, st.playing, st.muted, st.looping, next, st.volume);
		}
	}

	fn toggle_loop<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if let Some(player) = &self.player {
			let st = player.state();
			let next = !st.looping;
			player.set_looping(next);
			self.sync_controls(ui, st.playing, st.muted, next, st.rate, st.volume);
		}
	}

	fn toggle_mute<A: 'static>(&mut self, ui: &mut Ui<A>) {
		if let Some(player) = &self.player {
			let st = player.state();
			let next = !st.muted;
			player.set_muted(next);
			self.sync_controls(ui, st.playing, next, st.looping, st.rate, st.volume);
		}
	}

	fn adjust_volume<A: 'static>(&mut self, ui: &mut Ui<A>, delta: f32) {
		if let Some(player) = &self.player {
			let st = player.state();
			let next = (st.volume + delta).clamp(0.0, 1.0);
			let muted = if delta > 0.0 { false } else { st.muted };
			if muted != st.muted {
				player.set_muted(muted);
			}
			player.set_volume(next);
			self.sync_controls(ui, st.playing, muted, st.looping, st.rate, next);
		}
	}

	fn set_volume_fraction<A: 'static>(&mut self, ui: &mut Ui<A>, frac: f32) {
		let vol = frac.clamp(0.0, 1.0);
		if let Some(player) = &self.player {
			let st = player.state();
			let muted = vol <= 0.001;
			if muted != st.muted {
				player.set_muted(muted);
			}
			player.set_volume(vol);
			self.sync_controls(ui, st.playing, muted, st.looping, st.rate, vol);
		} else {
			{
				let mut vs = self.vol_state.borrow_mut();
				vs.volume = vol;
				vs.muted = vol <= 0.001;
			}
			ui.mark_paint(self.vol_bar);
		}
	}
}

/// Copies the current frame of block `id`'s [`VideoView`] to the clipboard via
/// [`EditorHost::copy_image`].
pub fn copy_video_frame<A: EditorHost>(app: &mut A, id: u64) {
	let Some(bitmap) = app.video(id).and_then(|v| v.view.copy_frame_bitmap()) else {
		return;
	};
	let (width, height) = (bitmap.width, bitmap.height);
	let image = stencil_input::Image {
		width,
		height,
		scale: 1.0,
		pixels: Arc::from(bitmap.pixels.as_slice()),
		template: false,
	};
	let data = ClipboardData { image: Some(image), ..ClipboardData::default() };
	app.copy_image(id, data);
	toast(
		app.ui(),
		&stencil_i18n::tr!("media_image.copied_image"),
		&stencil_i18n::tr!("media_common.dimensions", width = width, height = height),
	);
}

fn with_video<A: EditorHost>(app: &mut A, id: u64, f: impl FnOnce(&mut Ui<A>, &mut VideoView)) {
	if let Some(VideoMut { ui, view }) = app.video(id) {
		f(ui, view);
	}
}

fn on_stage_down<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	if is_secondary_click(ev) {
		ev.prevent();
		ev.stop();
		app.menu(id, ev.x, ev.y, MenuContext::Image { pixel: None });
		return;
	}
	if ev.button == PointerButton::Primary {
		ev.prevent();
		with_video(app, id, |ui, v| {
			v.focus(ui);
			v.toggle(ui);
		});
	}
}

fn on_keydown<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	if ev.mods.primary || ev.mods.alt || ev.mods.secondary {
		return;
	}
	let Some(key) = ev.key else {
		return;
	};
	let mut handled = true;
	with_video(app, id, |ui, v| match key.lowercase() {
		Key::Space | Key::Char('k') => v.toggle(ui),
		Key::Char('j') => v.seek_delta(ui, -10.0),
		Key::Char('l') => v.seek_delta(ui, 10.0),
		Key::Left => v.seek_delta(ui, -5.0),
		Key::Right => v.seek_delta(ui, 5.0),
		Key::Char(',') => v.step_frame(ui, -1),
		Key::Char('.') => v.step_frame(ui, 1),
		Key::Char('m') => v.toggle_mute(ui),
		Key::Up => v.adjust_volume(ui, 0.05),
		Key::Down => v.adjust_volume(ui, -0.05),
		_ => handled = false,
	});
	if handled {
		ev.prevent();
		ev.stop();
	}
}

fn on_scrub_down<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	ev.prevent();
	ev.stop();
	let (x, target) = (ev.x, ev.current);
	with_video(app, id, |ui, v| {
		v.focus(ui);
		ui.set_pointer_capture(target);
		let frac = fraction_x(ui, v.scrub, x);
		{
			let mut ts = v.timeline_state.borrow_mut();
			ts.scrubbing = true;
			ts.hover = Some(frac);
		}
		v.seek_fraction(ui, frac);
	});
}

fn on_scrub_move<A: EditorHost>(app: &mut A, id: u64, ev: &Event) {
	let x = ev.x;
	with_video(app, id, |ui, v| {
		let frac = fraction_x(ui, v.scrub, x);
		let scrubbing = {
			let mut ts = v.timeline_state.borrow_mut();
			ts.hover = Some(frac);
			ts.scrubbing
		};
		if scrubbing {
			v.seek_fraction(ui, frac);
		} else {
			ui.mark_paint(v.scrub);
		}
	});
}

fn on_scrub_up<A: EditorHost>(app: &mut A, id: u64, ev: &Event) {
	let x = ev.x;
	with_video(app, id, |ui, v| {
		let was = v.timeline_state.borrow().scrubbing;
		if was {
			ui.release_pointer_capture();
			let frac = fraction_x(ui, v.scrub, x);
			v.timeline_state.borrow_mut().scrubbing = false;
			v.seek_fraction(ui, frac);
		}
	});
}

fn on_scrub_cancel<A: EditorHost>(app: &mut A, id: u64) {
	with_video(app, id, |ui, v| {
		let was = v.timeline_state.borrow().scrubbing;
		if was {
			ui.release_pointer_capture();
			v.timeline_state.borrow_mut().scrubbing = false;
			ui.mark_paint(v.scrub);
		}
	});
}

fn on_scrub_leave<A: EditorHost>(app: &mut A, id: u64) {
	with_video(app, id, |ui, v| {
		let cleared = {
			let mut ts = v.timeline_state.borrow_mut();
			if !ts.scrubbing && ts.hover.is_some() {
				ts.hover = None;
				true
			} else {
				false
			}
		};
		if cleared {
			ui.mark_paint(v.scrub);
		}
	});
}

fn on_vol_down<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	ev.prevent();
	ev.stop();
	let (x, target) = (ev.x, ev.current);
	with_video(app, id, |ui, v| {
		ui.set_pointer_capture(target);
		v.scrubbing_vol = true;
		v.vol_state.borrow_mut().dragging = true;
		let frac = fraction_x(ui, v.vol_bar, x);
		v.set_volume_fraction(ui, frac);
	});
}

fn on_vol_move<A: EditorHost>(app: &mut A, id: u64, ev: &Event) {
	let x = ev.x;
	with_video(app, id, |ui, v| {
		if v.scrubbing_vol {
			let frac = fraction_x(ui, v.vol_bar, x);
			v.set_volume_fraction(ui, frac);
		}
	});
}

fn on_vol_up<A: EditorHost>(app: &mut A, id: u64, ev: &Event) {
	let x = ev.x;
	with_video(app, id, |ui, v| {
		if v.scrubbing_vol {
			ui.release_pointer_capture();
			v.scrubbing_vol = false;
			v.vol_state.borrow_mut().dragging = false;
			let frac = fraction_x(ui, v.vol_bar, x);
			v.set_volume_fraction(ui, frac);
			ui.mark_paint(v.vol_bar);
		}
	});
}

fn on_vol_cancel<A: EditorHost>(app: &mut A, id: u64) {
	with_video(app, id, |ui, v| {
		if v.scrubbing_vol {
			ui.release_pointer_capture();
			v.scrubbing_vol = false;
			v.vol_state.borrow_mut().dragging = false;
			ui.mark_paint(v.vol_bar);
		}
	});
}

fn on_vol_hover<A: EditorHost>(app: &mut A, id: u64, hovered: bool) {
	with_video(app, id, |ui, v| {
		let changed = {
			let mut vs = v.vol_state.borrow_mut();
			std::mem::replace(&mut vs.hovered, hovered) != hovered
		};
		if changed {
			ui.mark_paint(v.vol_bar);
		}
	});
}
