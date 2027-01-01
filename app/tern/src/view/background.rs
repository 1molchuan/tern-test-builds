//! One slideshow per window. Panes paint the same uploaded images behind
//! their children — terminal grids on `.tv` (leaving cursor, selection and
//! program colors alone, and draining with sleep) and native blocks on
//! `.tn-body`. The panes tiled over the stage each show their part of one
//! picture filling it; a pane floating over them ([`FLOATING`]) shows a
//! whole one, and cards over the dim ([`CARDS`]) or opaque external surfaces
//! ([`OPAQUE`]) none.

mod deck;
mod playback;

use std::path::PathBuf;

use stencil_i18n::tr;
use stencil_thread::{Qos, blocking};
use stencil_ui::{Document, ImageKey, NodeId, PaintCx, Painted, TimerId, gfx};

pub(super) use self::{deck::image_thumbnail, playback::video_ready};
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
	next:       Option<Next>,
	interval:   u32,
	timer:      Option<TimerId>,
	/// Runs while a video is paused, until it lets its decoder go
	/// ([`playback::rest`]).
	rest:       Option<TimerId>,
}

enum Next {
	Open(PathBuf, bool),
	Draw(Deck),
	// A read started while a terminal showed finished after none did.
	Show(Box<(Deck, Media)>),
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
	/// The box the picture fills, from the grid's border box: the stage's
	/// ([`place`]); `None`, the grid's own.
	over:     Option<gfx::Rect>,
}

/// The classes of panes that lie over the tiled ones: pictures in picture
/// and the sheets and tiles of a workplane.
const FLOATING: [&str; 3] = ["pip", "sheet", "tile"];

/// The classes of panes shown as a solid card over the dimmed stage. A
/// picture between the card's header and foot would pass for the one behind
/// it, as if the card had a hole.
const CARDS: [&str; 2] = ["glimpse", "summoned"];

/// Classes of panes whose own surface fills their body (browser web views,
/// the drawing canvas, shared screens), so no background shows behind them.
const OPAQUE: [&str; 3] = ["web", "canvas", "screen"];

fn shows_background(ui: &Document, pane: NodeId) -> bool {
	!CARDS.iter().any(|class| ui.has_class(pane, class))
		&& !OPAQUE.iter().any(|class| ui.has_class(pane, class))
}

impl Slide {
	fn draw(self, cx: &mut PaintCx<'_>, over: Option<gfx::Rect>, opacity: f32) {
		if let Some(id) = cx.image(self.key) {
			let rect = match over {
				Some(over) => {
					let bounds = over.translate(cx.origin.x, cx.origin.y);
					cx.object_rect_in(bounds, self.size)
				},
				None => cx.object_rect(self.size),
			}
			.raw();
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
				previous.draw(cx, self.over, (opacity - incoming) / (1.0 - incoming));
			}
			cx.request_frame();
		}
		self.current.draw(cx, self.over, incoming);
		cx.scene.pop_clip();
	}
}

fn source(settings: &BackgroundSettings) -> Option<&BackgroundSource> {
	settings.source.as_ref().filter(|_| settings.opacity != 0)
}

/// Whether a pane that can show the background is in sight: nothing loads
/// behind other tabs' panes, or while the window is out of sight.
fn watched(app: &Tern) -> bool {
	!app.ui.occluded()
		&& app
			.stage
			.background_targets()
			.any(|(_, pane, _)| !app.ui.has_class(pane, "off") && shows_background(&app.ui, pane))
}

/// Whether the picture may move: a pane showing it is in sight and not
/// asleep. Panes drained to grey keep the picture they had.
fn lively(app: &Tern) -> bool {
	!app.ui.occluded()
		&& app.stage.background_targets().any(|(_, pane, _)| {
			!app.ui.has_class(pane, "off")
				&& !app.ui.has_class(pane, "asleep")
				&& shows_background(&app.ui, pane)
		})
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
	// A tab switch may have brought back what waited for a terminal.
	let background = &app.desktop.background;
	let waiting = background.timer.is_none() && background.next.is_some();
	if (waiting || background.playback.is_some()) && watched(app) {
		app.ui.wake_at(app.ui.now);
	}
}

/// Reload settings also re-reads an unchanged file or directory.
pub(super) fn reload(app: &mut Tern) {
	let owner = app.stage.root();
	let background = &mut app.desktop.background;
	background.generation = background.generation.wrapping_add(1);
	background.next = None;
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
		app.desktop.background.next = Some(Next::Open(path, folder));
		tick(app);
	}
}

pub(super) fn tick(app: &mut Tern) {
	let (watched, lively) = (watched(app), lively(app));
	let background = &mut app.desktop.background;
	// Sleeping panes get their first picture, and no other after it.
	if watched
		&& (lively || background.frame.is_none())
		&& background.timer.is_none()
		&& let Some(next) = background.next.take()
	{
		match next {
			Next::Open(path, folder) => load(app, move || Deck::open(path, folder)),
			Next::Draw(deck) => load(app, move || Ok(deck)),
			Next::Show(ready) => {
				let (deck, media) = *ready;
				return show(app, deck, media);
			},
		}
	}
	playback::tick(app);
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
			if background.generation == generation {
				background.timer = None;
				// The next slide waits for a frame: a minimized window gets
				// none, whether or not its system reports it covered.
				app.ui.wake_at(app.ui.now);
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
				Ok((deck, Some(media))) if !watched(app) => {
					app.desktop.background.next = Some(Next::Show(Box::new((deck, media))));
				},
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
	background.frame = Some(Frame {
		current,
		previous,
		start: app.ui.now,
		fade_ms,
		opacity: settings.opacity,
		over: None,
	});
	if let Some(old) = previous {
		app.ui.after_for(owner, fade_ms, move |doc| {
			defer_tracked(doc, move |app| retire(app, old));
		});
	}
	playback::tick(app);
	if deck.has_next() {
		app.desktop.background.next = Some(Next::Draw(deck));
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
	let stage = app.stage.root();
	for (_, pane, target) in app.stage.background_targets() {
		let wanted = frame
			.filter(|_| shows_background(&app.ui, pane))
			.map(|frame| Frame { over: over(&app.ui, stage, pane, target), ..frame });
		app.ui.toggle_class(pane, "tn-bg", wanted.is_some());
		apply(&mut app.ui, target, wanted);
	}
}

/// Runs after each layout: a pane that moved, or whose stage changed size,
/// shows another part of the picture though its own box may be as it was.
pub(super) fn place(app: &mut Tern) {
	if app.desktop.background.frame.is_none() {
		return;
	}
	let stage = app.stage.root();
	for (_, pane, target) in app.stage.background_targets() {
		let wanted = over(&app.ui, stage, pane, target);
		let shown = app.ui.painted::<Frame>(target).map(|frame| frame.over);
		if shown.is_some_and(|shown| shown != wanted) {
			app.ui
				.update_painted(target, |frame: &mut Frame| frame.over = wanted);
		}
	}
}

/// The box a picture behind `target` of `pane` fills ([`Frame::over`]).
fn over(ui: &Document, stage: NodeId, pane: NodeId, target: NodeId) -> Option<gfx::Rect> {
	if FLOATING.iter().any(|class| ui.has_class(pane, class)) {
		return None;
	}
	let at = ui.offset_in(target, stage);
	Some(gfx::Rect::from_origin_size(-at, ui.box_size(stage)))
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

	fn photo() -> PathBuf {
		stencil_checkout::crate_dir!().join("goldens/fixtures/files/photo.jpg")
	}

	fn window(source: BackgroundSource) -> (Tern, flume::Receiver<()>) {
		let mut app = Tern::new(Session::new(Settings::default(), std::env::temp_dir(), true));
		let (tx, rx) = flume::bounded(1);
		app.ui.set_work_wake(stencil_thread::Wake::Channel(tx));
		app.session.settings.background.source = Some(source);
		app.session.settings.background.shuffle = false;
		app.session.settings.background.interval = 1;
		app.render();
		(app, rx)
	}

	fn wait_for(app: &mut Tern, rx: &flume::Receiver<()>, ready: impl Fn(&Background) -> bool) {
		let deadline = std::time::Instant::now() + Duration::from_secs(5);
		while !ready(&app.desktop.background) {
			rx.recv_deadline(deadline).expect("picture loaded");
			app.poll();
		}
	}

	#[test]
	fn a_covered_window_holds_both_in_flight_and_due_slides_until_visible() {
		let folder = tempfile::tempdir().unwrap();
		std::fs::copy(photo(), folder.path().join("a.jpg")).unwrap();
		let second = folder.path().join("b.jpg");
		std::fs::write(&second, b"not yet a picture").unwrap();
		let source = BackgroundSource::Folder(folder.path().to_string_lossy().into_owned());
		let (mut app, rx) = window(source);
		app.ui.set_occluded(true);
		wait_for(&mut app, &rx, |bg| matches!(bg.next, Some(Next::Show(_))));
		let root = app.stage.grid_handles().next().expect("shell").2.root();
		assert!(app.ui.painted::<Frame>(root).is_none());
		app.ui.set_occluded(false);
		tick(&mut app);
		let first = app
			.ui
			.painted::<Frame>(root)
			.expect("first slide")
			.current
			.key;

		app.ui.set_occluded(true);
		app.ui.update(app.ui.now + 3_000.0);
		app.ui.run_callbacks();
		app.drain_deferred();
		tick(&mut app);
		assert!(app.desktop.background.timer.is_none());
		assert!(matches!(app.desktop.background.next, Some(Next::Draw(_))));
		// Reading this slide while hidden would have discarded it as invalid.
		std::fs::copy(photo(), second).unwrap();
		app.ui.set_occluded(false);
		tick(&mut app);
		wait_for(&mut app, &rx, |bg| bg.frame.is_some_and(|f| f.current.key != first));
		assert_ne!(
			app.ui
				.painted::<Frame>(root)
				.expect("second slide")
				.current
				.key,
			first
		);
	}

	#[test]
	fn slides_wait_while_no_terminal_shows() {
		let folder = tempfile::tempdir().unwrap();
		for name in ["a.jpg", "b.jpg"] {
			std::fs::copy(photo(), folder.path().join(name)).unwrap();
		}
		let source = BackgroundSource::Folder(folder.path().to_string_lossy().into_owned());
		let (mut app, rx) = window(source);
		wait_for(&mut app, &rx, |bg| bg.frame.is_some());
		app.ui.update(app.ui.now + 3_000.0);
		app.ui.run_callbacks();
		app.drain_deferred();
		let panes: Vec<_> = app.stage.grid_handles().map(|(_, pane, _)| pane).collect();
		for &pane in &panes {
			app.ui.add_class(pane, "off");
		}
		tick(&mut app);
		assert!(app.desktop.background.timer.is_none(), "the slide is due");
		assert!(matches!(app.desktop.background.next, Some(Next::Draw(_))));
		for &pane in &panes {
			app.ui.remove_class(pane, "off");
		}
		tick(&mut app);
		assert!(app.desktop.background.next.is_none(), "its read started");
	}

	fn sleep(app: &mut Tern, asleep: bool) {
		let (pane, ..) = app.stage.grid_handles().next().expect("shell");
		app.session.pane_mut(pane).expect("shell").hibernated = asleep;
		app.render();
		app.ui.update(app.ui.now + 16.0);
		tick(app);
	}

	fn pass(app: &mut Tern, ms: f64) {
		app.ui.update(app.ui.now + ms);
		app.ui.run_callbacks();
		app.drain_deferred();
		tick(app);
	}

	/// Draws frames until `ready`, as a window in sight does.
	fn play_until(app: &mut Tern, ready: impl Fn(&Background) -> bool) {
		let deadline = std::time::Instant::now() + Duration::from_secs(20);
		while !ready(&app.desktop.background) {
			assert!(std::time::Instant::now() < deadline, "the video plays");
			std::thread::sleep(Duration::from_millis(10));
			app.poll();
			tick(app);
		}
	}

	#[test]
	fn sleeping_panes_get_one_picture_and_keep_it() {
		let folder = tempfile::tempdir().unwrap();
		for name in ["a.jpg", "b.jpg"] {
			std::fs::copy(photo(), folder.path().join(name)).unwrap();
		}
		let source = BackgroundSource::Folder(folder.path().to_string_lossy().into_owned());
		let (mut app, rx) = window(source);
		sleep(&mut app, true);
		wait_for(&mut app, &rx, |bg| bg.frame.is_some());
		pass(&mut app, 3_000.0);
		assert!(matches!(app.desktop.background.next, Some(Next::Draw(_))), "the slide waits");
		sleep(&mut app, false);
		assert!(app.desktop.background.next.is_none(), "its read started");
	}

	/// Synthesizes its clip with `ffmpeg`; passes without one.
	#[test]
	fn a_video_behind_sleeping_panes_lets_its_decoder_go_and_plays_on_from_there() {
		let folder = tempfile::tempdir().unwrap();
		let clip = folder.path().join("clip.mp4");
		let made = std::process::Command::new("ffmpeg")
			.args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=size=64x48:rate=24:duration=20"])
			.args(["-c:v", "mpeg4", "-pix_fmt", "yuv420p"])
			.arg(&clip)
			.status();
		if !made.is_ok_and(|status| status.success()) {
			return;
		}
		let (mut app, _rx) = window(BackgroundSource::File(clip.display().to_string()));
		let position = |bg: &Background| match &bg.playback {
			Some(Playback::Video(video)) if video.playing() => Some(video.position()),
			_ => None,
		};
		play_until(&mut app, |bg| position(bg).is_some_and(|at| at > 0.3));
		let root = app.stage.grid_handles().next().expect("shell").2.root();

		sleep(&mut app, true);
		assert!(position(&app.desktop.background).is_none(), "it stops at once");
		// A short sleep keeps the decoder.
		pass(&mut app, 1_000.0);
		assert!(matches!(app.desktop.background.playback, Some(Playback::Video(_))));
		pass(&mut app, 6_000.0);
		let Some(Playback::Resting { at, .. }) = app.desktop.background.playback else {
			panic!("the decoder is gone")
		};
		assert!(at > 0.3, "stopped at {at}");
		let still = app
			.ui
			.painted::<Frame>(root)
			.expect("last frame")
			.current
			.key;
		pass(&mut app, 60_000.0);
		assert_eq!(
			app.ui
				.painted::<Frame>(root)
				.expect("last frame")
				.current
				.key,
			still
		);

		sleep(&mut app, false);
		play_until(&mut app, |bg| position(bg).is_some_and(|now| now > at));
		let now = position(&app.desktop.background).expect("playing");
		assert!(now < at + 5.0, "plays on from {at}, not {now}");
	}

	/// The default opacity over the harshest picture for each default theme.
	#[test]
	fn text_reads_over_a_white_or_black_picture_by_default() {
		let themes = crate::themes::Themes::builtin();
		let opacity = f32::from(BackgroundSettings::default().opacity) / 100.0;
		for (dark, picture) in [(true, 255.0), (false, 0.0)] {
			let theme = themes
				.get(themes.chosen(dark, None))
				.expect("default theme");
			let v = theme.variant;
			let behind = stencil_color::Rgb8(
				v.background
					.0
					.map(|c| (f32::from(c) + (picture - f32::from(c)) * opacity).round() as u8),
			);
			let text = v.foreground.contrast(behind);
			assert!(text >= 4.5, "{}: text {text:.2}", theme.name);
			// Colored output, and bright black for comments and hints.
			for i in [1, 2, 3, 4, 5, 6, 8] {
				let color = v.ansi[i].contrast(behind);
				assert!(color >= 3.0, "{}: color {i} {color:.2}", theme.name);
			}
		}
	}

	#[test]
	fn split_panes_show_the_parts_of_one_picture() {
		let (mut app, rx) = window(BackgroundSource::File(photo().display().to_string()));
		wait_for(&mut app, &rx, |bg| bg.frame.is_some());
		app.session.split(crate::layout::Axis::Row);
		app.render();
		let settle = |app: &mut Tern| {
			app.ui.update(app.ui.now + 1_000.0);
			place(app);
		};
		settle(&mut app);
		let stage = app.stage.root();
		// Where each pane's picture lies in the stage.
		let pictures = |app: &Tern| -> Vec<(gfx::Vec2, gfx::Rect)> {
			app.stage
				.grid_handles()
				.map(|(_, _, grid)| {
					let at = app.ui.offset_in(grid.root(), stage);
					let over = app.ui.painted::<Frame>(grid.root()).expect("picture").over;
					(at, over.expect("a tiled pane").translate(at.x, at.y))
				})
				.collect()
		};
		let whole = gfx::Rect::from_origin_size(gfx::Vec2::ZERO, app.ui.box_size(stage));
		let split = pictures(&app);
		assert_eq!(split.len(), 2);
		assert_ne!(split[0].0, split[1].0, "side by side");
		assert!(split.iter().all(|(_, picture)| *picture == whole), "{split:?}");

		let (_, pane, grid) = app.stage.grid_handles().next().expect("shell");
		app.ui.add_class(pane, "pip");
		settle(&mut app);
		let floating = app.ui.painted::<Frame>(grid.root()).expect("picture").over;
		assert_eq!(floating, None, "a floating pane shows a whole picture");
	}

	#[test]
	fn a_pane_brought_to_the_middle_is_solid_until_it_goes_back() {
		let (mut app, rx) = window(BackgroundSource::File(photo().display().to_string()));
		wait_for(&mut app, &rx, |bg| bg.frame.is_some());
		let (asks, _, grid) = app.stage.grid_handles().next().expect("shell");
		let root = grid.root();
		app.session.new_tab();
		app.render();
		crate::view::summon::peek(&mut app, asks);
		app.render();
		assert!(app.session.is_summoned(asks));
		assert!(app.ui.painted::<Frame>(root).is_none(), "no picture in the card");
		let behind = app.stage.grid_handles().filter(|(id, ..)| *id != asks);
		assert!(
			behind
				.map(|(_, _, grid)| grid.root())
				.all(|grid| app.ui.painted::<Frame>(grid).is_some()),
			"the tab behind it keeps its own"
		);
		crate::view::summon::visit(&mut app);
		assert!(app.session.tab().is_some_and(|tab| tab.holds(asks)));
		assert!(app.ui.painted::<Frame>(root).is_some(), "back in its tab");
	}

	#[test]
	fn a_picture_follows_the_grid_as_it_becomes_an_agent_and_clears_immediately() {
		let (mut app, rx) = window(BackgroundSource::File(photo().display().to_string()));
		let (pane, _, grid) = app.stage.grid_handles().next().expect("shell");
		let root = grid.root();
		wait_for(&mut app, &rx, |bg| bg.frame.is_some());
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

	#[test]
	fn native_blocks_share_the_stage_picture_with_terminals() {
		use crate::session::{
			file::{FileRef, Where},
			sqlite::{Start, Target},
		};

		let (mut app, rx) = window(BackgroundSource::File(photo().display().to_string()));
		wait_for(&mut app, &rx, |bg| bg.frame.is_some());
		let sql = app
			.session
			.new_sqlite(Target::Memory, Start::Open, Where::Beside);
		let nb = app
			.session
			.new_untitled_notebook(FileRef::local(std::env::temp_dir().join("bg-test-untitled.ipynb")))
			.expect("notebook");
		app.render();
		app.ui.update(app.ui.now + 1_000.0);
		place(&mut app);

		let stage = app.stage.root();
		let whole = gfx::Rect::from_origin_size(gfx::Vec2::ZERO, app.ui.box_size(stage));
		let targets: Vec<_> = app.stage.background_targets().collect();
		assert_eq!(targets.len(), 3);
		for &(id, pane, target) in &targets {
			assert!(app.ui.has_class(pane, "tn-bg"), "pane {id} wears tn-bg");
			let frame = app.ui.painted::<Frame>(target).expect("picture on pane");
			let at = app.ui.offset_in(target, stage);
			let mapped = frame.over.expect("tiled").translate(at.x, at.y);
			assert_eq!(mapped, whole, "pane {id} aligns with stage");
		}
		assert!(targets.iter().any(|&(id, ..)| id == sql));
		assert!(targets.iter().any(|&(id, ..)| id == nb));

		app.session.settings.background.source = None;
		app.render();
		for &(_, pane, target) in &targets {
			assert!(!app.ui.has_class(pane, "tn-bg"));
			assert!(app.ui.painted::<Frame>(target).is_none());
		}
	}

	#[test]
	fn a_tab_with_only_native_blocks_loads_and_advances_slides() {
		use crate::session::{
			file::Where,
			sqlite::{Start, Target},
		};

		let folder = tempfile::tempdir().unwrap();
		for name in ["a.jpg", "b.jpg"] {
			std::fs::copy(photo(), folder.path().join(name)).unwrap();
		}
		let source = BackgroundSource::Folder(folder.path().to_string_lossy().into_owned());
		let mut app = Tern::new(Session::new(Settings::default(), std::env::temp_dir(), true));
		let (tx, rx) = flume::bounded(1);
		app.ui.set_work_wake(stencil_thread::Wake::Channel(tx));
		let shell = app.session.focus_id().expect("initial shell");
		let sql = app
			.session
			.new_sqlite(Target::Memory, Start::Open, Where::Tab);
		app.session.close_pane(shell);
		app.session.settings.background.source = Some(source);
		app.session.settings.background.shuffle = false;
		app.session.settings.background.interval = 1;
		app.render();

		assert!(watched(&app), "visible native block counts as watched");
		wait_for(&mut app, &rx, |bg| bg.frame.is_some());
		let (_, body) = app.stage.native_body(sql).expect("sqlite body");
		assert!(app.ui.painted::<Frame>(body).is_some(), "picture paints on native body");
		pass(&mut app, 3_000.0);
		assert!(app.desktop.background.next.is_none(), "next slide started loading");
	}

	#[test]
	fn opaque_and_card_native_blocks_do_not_paint_the_background() {
		use stencil_kit::browser::Page;

		use crate::{
			layout::Dir,
			session::{
				Dock,
				file::Where,
				sqlite::{Start, Target},
			},
		};

		let (mut app, rx) = window(BackgroundSource::File(photo().display().to_string()));
		wait_for(&mut app, &rx, |bg| bg.frame.is_some());
		let shell = app.session.focus_id().expect("shell");
		let sql = app
			.session
			.new_sqlite(Target::Memory, Start::Open, Where::Beside);
		let web = app
			.session
			.open_browser_by(shell, Page::new("https://example.com".into()), Dock::Side(Dir::Right))
			.expect("browser");
		app.render();

		let (web_pane, web_body) = app.stage.native_body(web).expect("browser body");
		assert!(app.ui.painted::<Frame>(web_body).is_none(), "opaque browser skips background");
		assert!(!app.ui.has_class(web_pane, "tn-bg"));

		let (sql_pane, sql_body) = app.stage.native_body(sql).expect("sqlite body");
		assert!(app.ui.painted::<Frame>(sql_body).is_some());
		app.ui.add_class(sql_pane, "glimpse");
		publish(&mut app);
		assert!(app.ui.painted::<Frame>(sql_body).is_none(), "glimpsed native block is solid");
		assert!(!app.ui.has_class(sql_pane, "tn-bg"));
	}
}
