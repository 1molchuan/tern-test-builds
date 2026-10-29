//! Screen transitions: the change waits for the frame capture, the effect
//! plays on the document clock and ends by itself, and reduced motion turns
//! it into a fade.

use smallvec::SmallVec;
use stencil_ui::{Effect, FilterEffect, HasUi, Ui, gfx, run_callbacks};

struct App {
	ui:      Ui<Self>,
	changed: bool,
}

impl HasUi for App {
	fn ui(&mut self) -> &mut Ui<Self> {
		&mut self.ui
	}
}

fn app(reduced_motion: bool) -> App {
	let mut ui = Ui::<App>::new();
	ui.set_viewport(120.0, 80.0, 1.0);
	ui.set_reduced_motion(reduced_motion);
	App { ui, changed: false }
}

/// Plays `effect` from t=0 and returns what played, checking the change ran
/// only after the capture and the effect ended after its duration.
fn play(app: &mut App, effect: Effect, gpu: &gfx::Gpu, renderer: &mut gfx::Renderer) -> Effect {
	app.ui.update(0.0);
	app.ui
		.play_effect_then(effect, |app: &mut App| app.changed = true);
	assert!(app.ui.update(0.0), "a requested effect wants frames");
	run_callbacks(app);
	assert!(!app.changed, "the change waits for the capture");
	app.ui.scene(gpu, renderer);
	assert!(!app.ui.effect_capture_pending());
	run_callbacks(app);
	assert!(app.changed, "the change runs once the frame is captured");
	let (played, start) = app.ui.effect_playing().expect("playing");
	assert_eq!(start, 0.0);
	let half = played.duration() / 2.0;
	assert!(app.ui.update(half));
	app.ui.scene(gpu, renderer);
	let (_, mid) = app.ui.effect_playing().expect("still playing");
	assert!((mid - 0.5).abs() < 1e-3, "progress follows the document clock: {mid}");
	app.ui.update(played.duration());
	app.ui.scene(gpu, renderer);
	assert_eq!(app.ui.effect_playing(), None, "it ends after its duration");
	assert!(!app.ui.update(played.duration() + 16.0), "and stops asking for frames");
	played
}

#[test]
fn effects_capture_before_the_change_and_fade_under_reduced_motion() {
	let Ok(gpu) = gfx::Gpu::new() else {
		eprintln!("no GPU; skipping");
		return;
	};
	let mut renderer = gfx::Renderer::new(&gpu);
	assert_eq!(play(&mut app(false), Effect::Fade, &gpu, &mut renderer), Effect::Fade);
	let kind = renderer.register_filter(&gpu, gfx::FilterDesc {
		label:   "effect test copy",
		wgsl:    COPY.into(),
		margin:  |_| 0.0,
		passes:  1,
		spatial: None,
	});
	let wipe = Effect::Filter(FilterEffect {
		kind,
		duration: 900.0,
		params: |t, seed| SmallVec::from_slice(&[[t, seed as f32, 0.0, 0.0]]),
	});
	assert_eq!(play(&mut app(false), wipe, &gpu, &mut renderer), wipe);
	assert_eq!(play(&mut app(true), wipe, &gpu, &mut renderer), Effect::Fade);
}

/// A filter that leaves its input as it is.
const COPY: &str =
	"fn filter_main(q: vec2i, pos: vec4f) -> vec4f { return textureLoad(src, q, 0); }";
