use std::sync::Arc;

use parking_lot::Mutex;
use stencil_av::VideoPlayer;
use stencil_editor::av::VideoTexture;
use stencil_image::PremulBitmap;
use stencil_thread::{Qos, Wake, blocking, pool};
use stencil_ui::{Document, ImageKey, NodeId, gfx};

use super::{
	Slide, Tern,
	deck::{Animation, Media, TimedFrame},
	failed, publish,
};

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
	Animation(Stream),
	Video { player: VideoPlayer, seq: u64, texture: VideoTexture, playing: bool },
}

pub(super) fn start(ui: &mut Document, owner: NodeId, media: Media) -> (Slide, Option<Playback>) {
	match media {
		Media::Still(bitmap) => (Slide::bitmap(ui, owner, bitmap, true), None),
		Media::Animated { first, decoder } => {
			let slide = Slide::bitmap(ui, owner, first.bitmap, false);
			let stream = Stream {
				key:     slide.key,
				due:     ui.now + f64::from(first.delay_ms),
				decoder: Some(decoder),
				ahead:   Arc::default(),
			};
			(slide, Some(Playback::Animation(stream)))
		},
		Media::Video { player, seq, first } => {
			let texture = VideoTexture::upload(ui, owner, None, first);
			(texture.into(), Some(Playback::Video { player, seq, texture, playing: false }))
		},
	}
}

pub(super) fn stop(playback: Option<Playback>) {
	if let Some(Playback::Video { player, .. }) = playback {
		// Some native backends join their decode thread on drop.
		if let Err(error) = blocking::run(Qos::Utility, move || drop(player)) {
			tracing::warn!(%error, "could not offload video shutdown");
		}
	}
}

// Most frames are ready before the deadline. Only a late decode needs
// to wake the window; earlier ones are picked up by the animation clock.
#[derive(Default)]
struct Ahead {
	frame: Option<Result<(Box<Animation>, TimedFrame), String>>,
	wake:  Wake,
}
pub(super) struct Stream {
	key:     ImageKey,
	due:     f64,
	decoder: Option<Box<Animation>>,
	ahead:   Arc<Mutex<Ahead>>,
}

impl Stream {
	fn tick(&mut self, ui: &mut Document) -> Result<(), String> {
		let mut decoder = if let Some(decoder) = self.decoder.take() {
			decoder
		} else {
			if ui.now < self.due {
				return Ok(());
			}
			let mut ahead = self.ahead.lock();
			let Some(decoded) = ahead.frame.take() else {
				ahead.wake = ui.work_wake();
				return Ok(());
			};
			drop(ahead);
			let (decoder, frame) = decoded?;
			let bitmap = frame.bitmap;
			let region =
				gfx::ImageRegion { x: 0, y: 0, width: bitmap.width, height: bitmap.height };
			ui.update_image(self.key, region, &bitmap.into_bytes(), region.width as usize * 4);
			let delay = f64::from(frame.delay_ms);
			self.due = if self.due + delay > ui.now {
				self.due + delay
			} else {
				ui.now + delay
			};
			decoder
		};
		ui.wake_at(self.due);
		let ahead = Arc::clone(&self.ahead);
		pool(Qos::Utility).spawn(move || {
			let frame = decoder.advance().map(|frame| (decoder, frame));
			let mut slot = ahead.lock();
			slot.frame = Some(frame);
			let wake = std::mem::take(&mut slot.wake);
			drop(slot);
			wake.wake();
		});
		Ok(())
	}
}

pub(in crate::view) fn tick(app: &mut Tern) {
	let playing = !app.ui.reduced_motion && !app.ui.occluded();
	match &mut app.desktop.background.playback {
		Some(Playback::Video { player, playing: running, .. }) if *running != playing => {
			*running = playing;
			if playing {
				player.play();
			} else {
				player.pause();
			}
		},
		Some(Playback::Animation(stream)) if playing => {
			if let Err(error) = stream.tick(&mut app.ui) {
				app.desktop.background.playback = None;
				failed(&mut app.ui, &error);
			}
		},
		_ => {},
	}
}

pub(in crate::view) fn video_ready(app: &mut Tern) {
	let background = &mut app.desktop.background;
	let Some(Playback::Video { player, seq, texture, playing: true }) = &mut background.playback
	else {
		return;
	};
	if let Some((next, image)) = player.latest_frame()
		&& next != *seq
		&& let Some(frame) = &mut background.frame
	{
		*seq = next;
		*texture = VideoTexture::upload(&mut app.ui, app.stage.root(), Some(*texture), image);
		if frame.current.key != texture.key {
			frame.current = (*texture).into();
			publish(app);
		}
	}
}
