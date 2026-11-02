//! CSS snapshot transitions and the mirrored background extension through
//! the extension registry: grammar, playback on the document clock, capture
//! sequencing and mirror raster reuse.

use stencil_effects::{
	mirror::{self, DocumentMirrors},
	snapshot::{self, DocumentTransitions, PlaybackStatus, SnapshotTransition, UiTransitions},
};
use stencil_ui::{
	Document, HasUi, Tag, Ui,
	color::Rgba,
	css::{Property, parse_value},
	gfx,
	snapshot::{Snapshot, SnapshotStatus},
};

fn round_trips(property: Property, values: &[&str]) {
	for css in values {
		let value = parse_value(property, css).unwrap_or_else(|error| panic!("{css}: {error:?}"));
		let out = value.css(property).to_string();
		let reparsed =
			parse_value(property, &out).unwrap_or_else(|error| panic!("{css} -> {out}: {error:?}"));
		assert_eq!(reparsed, value, "{css} -> {out}");
	}
}

#[test]
fn snapshot_longhands_parse_and_serialize() {
	<stencil_effects::Effects as stencil_ui::Plugin>::register();
	round_trips(snapshot::duration(), &["0s", "350ms"]);
	round_trips(snapshot::target(), &["1px 2px 30px 40px", "80% 90% 20px 30px"]);
	round_trips(snapshot::transition(), &[
		"none",
		"fade",
		"blur",
		"wipe-left",
		"wipe-right",
		"wipe-up",
		"wipe-down",
		"genie",
		"poof",
	]);
	round_trips(mirror::property(), &["none", "mirror"]);
	for (property, css) in [
		(snapshot::duration(), "-1s"),
		(snapshot::target(), "0 0 -1px 2px"),
		(snapshot::transition(), "slide"),
		(mirror::property(), "repeat"),
	] {
		assert!(parse_value(property, css).is_err(), "{css} must not parse");
	}
}

#[test]
fn released_snapshots_do_not_play() {
	<stencil_effects::Effects as stencil_ui::Plugin>::register();
	let mut doc = Document::new();
	let snapshot = doc.capture_subtree(doc.body());
	snapshot.release();
	assert!(
		doc.play_snapshot(snapshot, SnapshotTransition::Fade, 100.0)
			.is_err()
	);
}

#[test]
fn playback_follows_the_document_clock() {
	<stencil_effects::Effects as stencil_ui::Plugin>::register();
	let Ok(gpu) = gfx::Gpu::new() else {
		return;
	};
	let mut renderer = gfx::Renderer::new(&gpu);
	let mut doc = Document::new();
	doc.set_viewport(200.0, 140.0, 1.0);
	assert!(
		doc.add_sheet(
			"snapshot-test.css",
			"body{margin:0;background:#00f}
			.source{position:absolute;left:40px;top:30px;width:40px;height:20px;background:#f00}"
		)
		.is_empty()
	);
	let source = doc.create(Tag::Div);
	doc.add_class(source, "source");
	doc.append(doc.body(), source);
	let snapshot = doc.capture_subtree(source);
	doc.update(0.0);
	doc.scene(&gpu, &mut renderer);
	assert_eq!(snapshot.status(), SnapshotStatus::Ready);
	let playback = doc
		.play_snapshot(snapshot.clone(), SnapshotTransition::Fade, 100.0)
		.unwrap();
	doc.seek_animations(50.0);
	doc.scene(&gpu, &mut renderer);
	assert!(playback.active(), "seeking keeps an unfinished snapshot alive");
	doc.scene(&gpu, &mut renderer);
	assert!(playback.active(), "painting without clock movement cannot finish it");
	doc.seek_animations(100.0);
	assert_eq!(playback.status(), PlaybackStatus::Finished, "seeking retires before paint");
	doc.scene(&gpu, &mut renderer);
	let cancelled = doc
		.play_snapshot(
			snapshot.clone(),
			SnapshotTransition::Poof { seed: 2, spread: 0.3, blur: 4.0 },
			600.0,
		)
		.unwrap();
	cancelled.cancel();
	doc.scene(&gpu, &mut renderer);
	assert_eq!(cancelled.status(), PlaybackStatus::Cancelled);
	doc.set_reduced_motion(true);
	let reduced = doc
		.play_snapshot(
			snapshot.clone(),
			SnapshotTransition::Genie { target: gfx::Rect::new(0.0, 0.0, 2.0, 2.0) },
			900.0,
		)
		.unwrap();
	doc.seek_animations(150.0);
	doc.scene(&gpu, &mut renderer);
	assert_eq!(reduced.status(), PlaybackStatus::Finished);
	let released = doc
		.play_snapshot(snapshot.clone(), SnapshotTransition::Fade, 600.0)
		.unwrap();
	snapshot.release();
	assert_eq!(released.status(), PlaybackStatus::Cancelled, "releasing cancels its plays");
}

#[test]
fn css_capture_sequences_mutation_and_does_not_double_the_capture_frame() {
	struct App {
		ui:       Ui<Self>,
		captured: Option<Snapshot>,
	}
	impl HasUi for App {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}
	<stencil_effects::Effects as stencil_ui::Plugin>::register();
	let Ok(gpu) = gfx::Gpu::new() else {
		return;
	};
	let mut renderer = gfx::Renderer::new(&gpu);
	let mut app = App { ui: Ui::new(), captured: None };
	app.ui.set_viewport(40.0, 40.0, 1.0);
	assert!(
		app.ui
			.add_sheet(
				"css-capture.css",
				"body{margin:0}.source{position:absolute;left:10px;top:10px;width:12px;height:12px;
				background:#f00;opacity:.5;-stencil-snapshot-transition:fade;
				-stencil-snapshot-duration:100ms}"
			)
			.is_empty()
	);
	let source = app.ui.create(Tag::Div);
	app.ui.add_class(source, "source");
	let body = app.ui.body();
	app.ui.append(body, source);
	app.ui
		.transition_subtree_then(source, move |app: &mut App, snapshot| {
			assert_eq!(snapshot.status(), SnapshotStatus::Ready);
			app.ui.remove(source);
			app.captured = Some(snapshot);
		});
	app.ui.update(0.0);
	stencil_ui::run_callbacks(&mut app);
	assert!(app.ui.contains(source), "mutation waits for this request's capture");
	let (scene, glyphs) = app.ui.frame(&gpu, &mut renderer);
	let image = renderer.render_to_image(&gpu, scene, glyphs, 40, 40, 1.0, Rgba::TRANSPARENT);
	assert!(
		(127..=128).contains(&image.pixel(12, 12).0[3]),
		"auto playback must not overlay the still-mounted source in its capture frame"
	);
	stencil_ui::run_callbacks(&mut app);
	assert!(!app.ui.contains(source));
	let snapshot = app.captured.clone().unwrap();
	let playback = app
		.ui
		.snapshot_playback(&snapshot)
		.expect("CSS selected fade");
	assert!(playback.active());
	app.ui.update(100.0);
	assert_eq!(
		playback.status(),
		PlaybackStatus::Finished,
		"clock advancement retires before paint"
	);
	app.ui.scene(&gpu, &mut renderer);
}

fn render(doc: &mut Document, gpu: &gfx::Gpu, renderer: &mut gfx::Renderer) -> gfx::Image {
	let (scene, glyphs) = doc.frame(gpu, renderer);
	renderer.render_to_image(gpu, scene, glyphs, 200, 100, 1.0, Rgba::TRANSPARENT)
}

#[test]
fn css_mirror_reuses_source_and_applies_host_effects_once() {
	<stencil_effects::Effects as stencil_ui::Plugin>::register();
	let Ok(gpu) = gfx::Gpu::new() else {
		return;
	};
	let mut renderer = gfx::Renderer::new(&gpu);
	let mut doc = Document::new();
	doc.set_viewport(200.0, 100.0, 1.0);
	assert!(
		doc.add_sheet(
			"mirror.css",
			"body{margin:0}
			.host{position:absolute;left:20px;top:20px;width:80px;height:20px;
				opacity:.5;transform:translateX(3px) scale(1.5);transform-origin:0 0}
			.host.mirror{-stencil-background-extension:mirror}
			.source{position:absolute;left:30px;top:0;width:20px;height:20px;opacity:.5;
				background:linear-gradient(90deg,#f00 50%,#00f 50%)}
			.source.changed{background:#0f0}"
		)
		.is_empty()
	);
	let host = doc.create(Tag::Div);
	doc.add_class(host, "host");
	doc.add_class(host, "mirror");
	doc.append(doc.body(), host);
	let source = doc.create(Tag::Div);
	doc.add_class(source, "source");
	doc.append(host, source);
	doc.update(0.0);
	let first = render(&mut doc, &gpu, &mut renderer);
	assert_eq!(doc.background_extension_images(), 1);
	assert_eq!(doc.background_extension_captures(), 1);
	let reflected = first.pixel(31, 30).0;
	let central = first.pixel(76, 30).0;
	assert_eq!(&reflected[..3], &[0, 0, 255]);
	assert_eq!(&central[..3], &[255, 0, 0]);
	assert!((63..=64).contains(&reflected[3]), "host/source opacity apply once");
	assert_eq!(reflected[3], central[3], "central source isn't painted twice");
	doc.update(20.0);
	render(&mut doc, &gpu, &mut renderer);
	assert_eq!(doc.background_extension_captures(), 1, "unchanged source reuses its GPU image");
	doc.add_class(source, "changed");
	doc.update(40.0);
	let changed = render(&mut doc, &gpu, &mut renderer);
	assert_eq!(doc.background_extension_captures(), 2);
	assert_eq!(&changed.pixel(31, 30).0[..3], &[0, 255, 0]);
	doc.remove(source);
	doc.update(45.0);
	let empty = render(&mut doc, &gpu, &mut renderer);
	assert_eq!(doc.background_extension_images(), 0, "removed source releases its image");
	assert_eq!(empty.pixel(31, 30).0[3], 0);
	let replacement = doc.create(Tag::Div);
	doc.add_class(replacement, "source");
	doc.append(host, replacement);
	doc.update(50.0);
	let replaced = render(&mut doc, &gpu, &mut renderer);
	assert_eq!(doc.background_extension_images(), 1, "unchanged host style stays registered");
	assert_eq!(doc.background_extension_captures(), 3);
	assert_eq!(&replaced.pixel(31, 30).0[..3], &[0, 0, 255]);
	doc.remove_class(host, "mirror");
	doc.update(60.0);
	let removed = render(&mut doc, &gpu, &mut renderer);
	assert_eq!(doc.background_extension_images(), 0);
	assert_eq!(removed.pixel(31, 30).0[3], 0);
}
