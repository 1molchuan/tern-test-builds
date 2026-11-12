//! Shared Longrun history updates every real host block, including idle
//! instances.

use std::{
	fs,
	path::Path,
	thread,
	time::{Duration, Instant},
};

use serde_json::json;
use stencil_plugins::{
	clock::Clock,
	host::{BlockLaunch, Out, PaneInfo, Runtime},
	manifest::{Paths, Switches},
};
use stencil_term::{Config, Screen};

fn shows(screen: &Screen, text: &str) -> bool {
	screen
		.surfaces()
		.iter()
		.any(|surface| surface.doc().to_wire().to_string().contains(text))
}

fn receive(rt: &Runtime, screens: &mut [(u64, Screen)], done: impl Fn(&[(u64, Screen)]) -> bool) {
	let deadline = Instant::now() + Duration::from_secs(5);
	loop {
		for output in rt.drain() {
			if let Out::PaneBytes { pane, bytes } = output
				&& let Some((_, screen)) = screens.iter_mut().find(|(id, _)| *id == pane)
			{
				screen.feed(&bytes);
			}
		}
		if done(screens) {
			return;
		}
		assert!(Instant::now() < deadline, "block views did not reach the expected state");
		thread::sleep(Duration::from_millis(5));
	}
}

#[test]
fn shared_history_and_threshold_refresh_every_idle_block() {
	let temp = tempfile::tempdir().unwrap();
	let plugins = temp.path().join("plugins");
	let installed = plugins.join("longrun");
	let data = temp.path().join("data");
	let store = data.join("longrun/kv.json");
	fs::create_dir_all(&installed).unwrap();
	fs::create_dir_all(store.parent().unwrap()).unwrap();
	let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk/plugins/examples/longrun");
	for name in ["plugin.toml", "host.luau", "window.luau", "common.luau"] {
		fs::copy(example.join(name), installed.join(name)).unwrap();
	}
	fs::write(
		&store,
		json!({
			"history": [{"line":"sleep 20", "cwd":"/tmp", "took_ms":20000, "status":0, "at":0}]
		})
		.to_string(),
	)
	.unwrap();
	let runtime = Runtime::load(
		Paths { plugins, data },
		Switches::default(),
		stencil_thread::Wake::Noop,
		Clock::default(),
	);
	runtime.set_panes(vec![PaneInfo { pane: 1, ..PaneInfo::default() }, PaneInfo {
		pane: 2,
		..PaneInfo::default()
	}]);
	let launch = BlockLaunch { kind: "longrun.slow".into(), ..BlockLaunch::default() };
	let mut first = runtime.start_block(1, &launch, 100, 30).unwrap();
	let _second = runtime.start_block(2, &launch, 100, 30).unwrap();
	let mut screens = [1, 2].map(|pane| {
		(pane, Screen::with_config(100, 30, Config { surfaces: true, ..Config::default() }))
	});
	receive(&runtime, &mut screens, |screens| {
		screens.iter().all(|(_, screen)| shows(screen, "sleep 20"))
	});

	first.write(b"c");
	receive(&runtime, &mut screens, |screens| {
		screens.iter().all(|(_, screen)| !shows(screen, "sleep 20"))
	});
	let persisted: serde_json::Value = serde_json::from_slice(&fs::read(&store).unwrap()).unwrap();
	assert!(persisted.get("history").is_none());

	first.write(b"+");
	receive(&runtime, &mut screens, |screens| {
		screens.iter().all(|(_, screen)| shows(screen, "20s"))
	});
	let persisted: serde_json::Value = serde_json::from_slice(&fs::read(&store).unwrap()).unwrap();
	assert_eq!(persisted["threshold_ms"], 20000);
}
