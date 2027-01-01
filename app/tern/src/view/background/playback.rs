use std::path::PathBuf;

use bytes::Bytes;
use stencil_av::VideoPlayer;
use stencil_editor::{av::VideoTexture, media::AnimationStream};
use stencil_image::PremulBitmap;
use stencil_thread::{Qos, blocking};
use stencil_ui::{Document, ImageKey, NodeId, gfx};

use super::{
	Slide, Tern,
	deck::{Media, open_video},
	failed, lively, publish,
};
use crate::view::{defer_tracked, services::Capability};

/// Video frames that may arrive without a window frame between them. More
/// mean the window is minimized or suspended, where no tick can pause it.
const UNSEEN: u32 = 30;

/// How long a video stays paused before it lets its decoder go, with the
/// frames decoded ahead: long enough to look at another tab.
const REST_MS: f64 = 5_000.0;

impl Slide {
	fn bitmap(ui: &mut Document, owner: NodeId, bitmap: PremulBitmap, still: bool) -> Self {
		let size = gfx::Size::new(bitmap.width as f32, bitmap.height as f32);
		let data = gfx::ImageData {
			width:  bitmap.width,
			height: bitmap.height,
			format: gfx::ImageFormat::Rgba8Premul,
			bytes:  bitmap.into_bytes(),
		};
		let key = if still {
			ui.add_mipmapped_image_for(owner, data)
		} else {
			ui.add_image_for(owner, data)
		};
		Self { key, size }
	}
}

impl From<VideoTexture> for Slide {
	fn from(texture: VideoTexture) -> Self {
		Self { key: texture.key, size: texture.size }
	}
}

pub(super) enum Playback {
	Animation {
		key:    ImageKey,
		stream: Box<AnimationStream<Bytes>>,
	},
	Video(Video),
	/// A video that let its decoder go; its last frame stays up.
	Resting {
		path:    PathBuf,
		/// Where it plays on from, in seconds.
		at:      f64,
		texture: VideoTexture,
		/// Its decoder is being opened again.
		opening: bool,
	},
}

pub(super) struct Video {
	path:    PathBuf,
	player:  VideoPlayer,
	seq:     u64,
	texture: VideoTexture,
	playing: bool,
	unseen:  u32,
}

#[cfg(test)]
impl Video {
	pub(super) const fn playing(&self) -> bool {
		self.playing
	}

	pub(super) fn position(&self) -> f64 {
		self.player.state().position_secs
	}
}

pub(super) fn start(ui: &mut Document, owner: NodeId, media: Media) -> (Slide, Option<Playback>) {
	match media {
		Media::Still(bitmap) => (Slide::bitmap(ui, owner, bitmap, true), None),
		Media::Animated { first, stream } => {
			let slide = Slide::bitmap(ui, owner, first, false);
			(slide, Some(Playback::Animation { key: slide.key, stream }))
		},
		Media::Video { path, player, seq, first } => {
			let texture = VideoTexture::upload(ui, owner, None, first);
			let video = Video { path, player, seq, texture, playing: false, unseen: 0 };
			(texture.into(), Some(Playback::Video(video)))
		},
	}
}

pub(super) fn stop(playback: Option<Playback>) {
	if let Some(Playback::Video(video)) = playback {
		drop_player(video.player);
	}
}

fn drop_player(player: VideoPlayer) {
	// Some native backends join their decode thread on drop.
	if let Err(error) = blocking::run(Qos::Utility, move || drop(player)) {
		tracing::warn!(%error, "could not offload video shutdown");
	}
}

pub(super) fn tick(app: &mut Tern) {
	let playing = !app.ui.reduced_motion && lively(app);
	match &mut app.desktop.background.playback {
		Some(Playback::Video(video)) => {
			video.unseen = 0;
			if video.playing != playing {
				video.playing = playing;
				if playing {
					video.player.play();
				} else {
					video.player.pause();
				}
			}
			if playing {
				if let Some(timer) = app.desktop.background.rest.take() {
					app.ui.cancel_timer_for(app.stage.root(), timer);
				}
			} else {
				rest_later(app);
			}
		},
		Some(Playback::Resting { opening, .. }) if playing && !*opening => {
			*opening = true;
			reopen(app);
		},
		Some(Playback::Animation { key, stream }) if playing => match stream.tick(&mut app.ui) {
			Ok(Some(bitmap)) => {
				let region = gfx::ImageRegion {
					x:      0,
					y:      0,
					width:  bitmap.width,
					height: bitmap.height,
				};
				app.ui
					.update_image(*key, region, &bitmap.into_bytes(), region.width as usize * 4);
			},
			Ok(None) => {},
			Err(error) => {
				app.desktop.background.playback = None;
				failed(&mut app.ui, &error);
			},
		},
		_ => {},
	}
}

/// Lets a paused video's decoder go in [`REST_MS`], unless it plays again.
fn rest_later(app: &mut Tern) {
	if app.desktop.background.rest.is_some() {
		return;
	}
	app.desktop.background.rest = Some(app.ui.after_for(app.stage.root(), REST_MS, |doc| {
		defer_tracked(doc, |app| {
			app.desktop.background.rest = None;
			rest(app);
		});
	}));
}

fn rest(app: &mut Tern) {
	let playback = &mut app.desktop.background.playback;
	match playback.take() {
		Some(Playback::Video(video)) if !video.playing => {
			*playback = Some(Playback::Resting {
				path:    video.path.clone(),
				at:      video.player.state().position_secs,
				texture: video.texture,
				opening: false,
			});
			stop(Some(Playback::Video(video)));
		},
		other => *playback = other,
	}
}

/// Opens a resting video's decoder again, off the UI thread, to play on from
/// where it stopped. Its last frame stays up until the next one is ready.
fn reopen(app: &mut Tern) {
	let Some(Playback::Resting { path, at, texture, .. }) = &app.desktop.background.playback else {
		return;
	};
	let (path, at, shown) = (path.clone(), *at, texture.key);
	let video_wake = app.service_wake(Capability::Background);
	let (tx, rx) = flume::bounded::<Result<(VideoPlayer, u64), String>>(1);
	let wake = app.ui.receive(app.stage.root(), rx, move |doc, result| {
		defer_tracked(doc, move |app| {
			let playback = &mut app.desktop.background.playback;
			// Another picture may have taken its place meanwhile.
			let (path, texture) = match playback.take() {
				Some(Playback::Resting { path, texture, .. }) if texture.key == shown => {
					(path, texture)
				},
				other => {
					*playback = other;
					if let Ok((player, _)) = result {
						drop_player(player);
					}
					return;
				},
			};
			match result {
				Ok((player, seq)) => {
					let video = Video { path, player, seq, texture, playing: false, unseen: 0 };
					*playback = Some(Playback::Video(video));
					tick(app);
				},
				Err(error) => failed(&mut app.ui, &error),
			}
		});
	});
	if let Err(error) = blocking::run(Qos::Utility, move || {
		let result = open_video(&path, &video_wake).map(|(player, seq, _)| {
			player.seek(at);
			(player, seq)
		});
		if tx.send(result).is_ok() {
			wake.wake();
		}
	}) {
		failed(&mut app.ui, &error.to_string());
	}
}

pub(in crate::view) fn video_ready(app: &mut Tern) {
	let lively = !app.ui.reduced_motion && lively(app);
	let background = &mut app.desktop.background;
	let Some(Playback::Video(video)) = &mut background.playback else {
		return;
	};
	if !video.playing {
		return;
	}
	if !lively || video.unseen >= UNSEEN {
		// A window out of sight may get no tick: the next one plays on.
		video.playing = false;
		video.player.pause();
		rest_later(app);
		return;
	}
	if let Some((next, image)) = video.player.latest_frame()
		&& next != video.seq
		&& let Some(frame) = &mut background.frame
	{
		video.seq = next;
		video.unseen += 1;
		video.texture =
			VideoTexture::upload(&mut app.ui, app.stage.root(), Some(video.texture), image);
		if frame.current.key != video.texture.key {
			frame.current = video.texture.into();
			publish(app);
		}
	}
}
