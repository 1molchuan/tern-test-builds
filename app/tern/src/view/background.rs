//! One slideshow per window. Grids paint the same uploaded images behind
//! their children, leaving cursor, selection and program colors alone.

mod deck;
mod playback;

use stencil_i18n::tr;
use stencil_thread::{Qos, blocking};
use stencil_ui::{Document, ImageKey, NodeId, PaintCx, Painted, TimerId, gfx};

pub(super) use self::playback::{tick, video_ready};
use self::{
	deck::{Deck, Media},
	playback::Playback,
};
use super::{Tern, defer_tracked, services::Capability};
use crate::settings::{BackgroundSettings, BackgroundSource};

#[derive(Default)]
pub(super) struct Background {
	source:     Option<BackgroundSource>,
	generation: u64,
	frame:      Option<Frame>,
	playback:   Option<Playback>,
	// The worker owns the deck during a read. Only a deck with another
	// candidate comes back to the window to wait for its next turn.
	deck:       Option<Deck>,
	interval:   u32,
	timer:      Option<TimerId>,
}

#[derive(Clone, Copy, PartialEq)]
struct Slide {
	key:  ImageKey,
	size: gfx::Size,
}

#[derive(Clone, Copy, PartialEq)]
struct Frame {
	current:  Slide,
	previous: Option<Slide>,
	start:    f64,
	fade_ms:  f64,
	opacity:  u8,
}

impl Slide {
	fn draw(self, cx: &mut PaintCx<'_>, opacity: f32) {
		if let Some(id) = cx.image(self.key) {
			let rect = cx.object_rect(self.size).raw();
			cx.scene
				.image(rect, gfx::Radii::ZERO, id, opacity, cx.image_sampling());
		}
	}
}

impl Painted for Frame {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let opacity = f32::from(self.opacity) / 100.0;
		let mut incoming = opacity;
		cx.scene.push_clip(cx.content.raw(), gfx::Radii::ZERO);
		if let Some(previous) = self.previous
			&& !cx.doc.reduced_motion
			&& cx.now < self.start + self.fade_ms
		{
			let t = ((cx.now - self.start) / self.fade_ms).max(0.0) as f32;
			incoming *= t * t * (3.0 - 2.0 * t);
			// Source-over attenuates the back image by (1 - incoming).
			// Compensate so the text contrast stays steady through the fade.
			if incoming < opacity {
				previous.draw(cx, (opacity - incoming) / (1.0 - incoming));
			}
			cx.request_frame();
		}
		self.current.draw(cx, incoming);
		cx.scene.pop_clip();
	}
}

fn source(settings: &BackgroundSettings) -> Option<&BackgroundSource> {
	settings.source.as_ref().filter(|_| settings.opacity != 0)
}

/// Runs after the stage has mounted the active tab's grids.
pub(super) fn sync(app: &mut Tern) {
	let settings = &app.session.settings.background;
	let background = &app.desktop.background;
	if background.source.as_ref() != source(settings) {
		reload(app);
		return;
	}
	if background.timer.is_some() && background.interval != settings.interval {
		schedule(app);
	}
	if let Some(frame) = &mut app.desktop.background.frame {
		if (!app.session.settings.background.crossfade || app.ui.reduced_motion)
			&& let Some(old) = frame.previous.take()
		{
			app.ui.remove_image(old.key);
		}
		publish(app);
	}
}

/// Reload settings also re-reads an unchanged file or directory.
pub(super) fn reload(app: &mut Tern) {
	let owner = app.stage.root();
	let background = &mut app.desktop.background;
	background.generation = background.generation.wrapping_add(1);
	background.deck = None;
	playback::stop(background.playback.take());
	if let Some(timer) = background.timer.take() {
		app.ui.cancel_timer_for(owner, timer);
	}
	if let Some(frame) = background.frame.take() {
		app.ui.remove_image(frame.current.key);
		if let Some(old) = frame.previous {
			app.ui.remove_image(old.key);
		}
		publish(app);
	}
	let wanted = source(&app.session.settings.background);
	app.desktop.background.source = wanted.cloned();
	if let Some(source) = wanted {
		let folder = matches!(source, BackgroundSource::Folder(_));
		let path = super::git::pathpick::expand(source.path(), Some(&crate::session::home_dir()));
		load(app, move || Deck::open(path, folder));
	}
}

fn schedule(app: &mut Tern) {
	let owner = app.stage.root();
	let background = &mut app.desktop.background;
	if let Some(timer) = background.timer.take() {
		app.ui.cancel_timer_for(owner, timer);
	}
	background.interval = app.session.settings.background.interval;
	let ms = f64::from(background.interval) * 1000.0;
	let generation = background.generation;
	background.timer = Some(app.ui.after_for(owner, ms, move |doc| {
		defer_tracked(doc, move |app| {
			let background = &mut app.desktop.background;
			if background.generation == generation
				&& let Some(deck) = background.deck.take()
			{
				background.timer = None;
				load(app, move || Ok(deck));
			}
		});
	}));
}

fn load(app: &mut Tern, open: impl FnOnce() -> Result<Deck, String> + Send + 'static) {
	let generation = app.desktop.background.generation;
	let shuffle = app.session.settings.background.shuffle;
	let video_wake = app.service_wake(Capability::Background);
	let (tx, rx) = flume::bounded::<Result<(Deck, Option<Media>), String>>(1);
	let wake = app.ui.receive(app.stage.root(), rx, move |doc, result| {
		defer_tracked(doc, move |app| {
			if app.desktop.background.generation != generation {
				return;
			}
			match result {
				Ok((deck, Some(media))) => show(app, deck, media),
				Ok((_, None)) => {},
				Err(error) => failed(&mut app.ui, &error),
			}
		});
	});
	if let Err(error) = blocking::run(Qos::Utility, move || {
		let result = open().and_then(|mut deck| {
			let media = deck.next(shuffle, &video_wake)?;
			Ok((deck, media))
		});
		if tx.send(result).is_ok() {
			wake.wake();
		}
	}) {
		failed(&mut app.ui, &error.to_string());
	}
}

fn failed(ui: &mut Document, error: &str) {
	stencil_kit::toast_level(
		ui,
		stencil_kit::ToastLevel::Error,
		&tr!("prefs.background.failed"),
		error,
	);
}

fn show(app: &mut Tern, deck: Deck, media: Media) {
	let owner = app.stage.root();
	let background = &mut app.desktop.background;
	playback::stop(background.playback.take());
	let (current, playback) = playback::start(&mut app.ui, owner, media);
	background.playback = playback;
	// A shorter interval can overtake the previous fade's cleanup timer.
	if let Some(old) = background.frame.and_then(|frame| frame.previous) {
		app.ui.remove_image(old.key);
	}
	let settings = &app.session.settings.background;
	let fade_ms = f64::from(settings.fade_ms).min(f64::from(settings.interval) * 500.0);
	let mut previous = background.frame.map(|frame| frame.current);
	if (!settings.crossfade || app.ui.reduced_motion)
		&& let Some(old) = previous.take()
	{
		app.ui.remove_image(old.key);
	}
	background.frame =
		Some(Frame { current, previous, start: app.ui.now, fade_ms, opacity: settings.opacity });
	if let Some(old) = previous {
		app.ui.after_for(owner, fade_ms, move |doc| {
			defer_tracked(doc, move |app| retire(app, old));
		});
	}
	tick(app);
	if deck.has_next() {
		app.desktop.background.deck = Some(deck);
		schedule(app);
	}
	publish(app);
}

fn retire(app: &mut Tern, old: Slide) {
	if let Some(frame) = &mut app.desktop.background.frame
		&& frame.previous == Some(old)
	{
		frame.previous = None;
		app.ui.remove_image(old.key);
	}
}

fn publish(app: &mut Tern) {
	let frame = &mut app.desktop.background.frame;
	if let Some(frame) = frame {
		frame.opacity = app.session.settings.background.opacity;
	}
	for (_, _, grid) in app.stage.grid_handles() {
		apply(&mut app.ui, grid.root(), *frame);
	}
}

fn apply(ui: &mut Document, root: NodeId, wanted: Option<Frame>) {
	let shown = ui.painted::<Frame>(root).as_deref().copied();
	if shown == wanted {
		return;
	}
	match wanted {
		Some(frame) if shown.is_some() => {
			ui.update_painted(root, |old: &mut Frame| *old = frame);
		},
		Some(frame) => ui.set_painted(root, frame),
		None => ui.clear_painted(root),
	}
}

#[cfg(test)]
mod tests {
	use std::time::Duration;

	use super::*;
	use crate::{session::Session, settings::Settings};

	#[test]
	fn a_picture_follows_the_grid_as_it_becomes_an_agent_and_clears_immediately() {
		let mut app = Tern::new(Session::new(Settings::default(), std::env::temp_dir(), true));
		let (tx, rx) = flume::unbounded();
		app.ui.set_work_wake(stencil_thread::Wake::new(move || {
			let _ = tx.send(());
		}));
		let source = BackgroundSource::File(
			concat!(env!("CARGO_MANIFEST_DIR"), "/goldens/fixtures/files/photo.jpg").into(),
		);
		app.session.settings.background.source = Some(source);
		app.render();
		let (pane, _, grid) = app.stage.grid_handles().next().expect("shell");
		let root = grid.root();
		let deadline = std::time::Instant::now() + Duration::from_secs(5);
		while app.ui.painted::<Frame>(root).is_none() {
			rx.recv_deadline(deadline).expect("picture loaded");
			app.poll();
		}
		let image = app.ui.painted::<Frame>(root).expect("picture").current.key;
		app.session.pane_mut(pane).expect("shell").agent.command = Some("omp".into());
		app.session.settings.background.opacity = 23;
		app.render();
		let frame = *app.ui.painted::<Frame>(root).expect("agent picture");
		assert_eq!(frame.current.key, image);
		assert_eq!(frame.opacity, 23);
		app.session.settings.background.source = None;
		app.render();
		assert!(app.ui.painted::<Frame>(root).is_none());
	}
}
