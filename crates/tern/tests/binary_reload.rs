//! A binary file block follows its file on disk as a clean text does: a PDF
//! a build writes again reloads in the platform's reader, with the "Updated
//! from disk" chip, and an image shows its new picture. Before, nothing
//! watched a file the hub keeps no buffer for: the block showed what it
//! first read until it was closed and opened again.
//!
//! Headless ([`hermetic::session`]); the changes reach the block through
//! the file watcher, in real time.

mod hermetic;

use std::{
	path::Path,
	time::{Duration, Instant},
};

use stencil_color::Rgba8;
use stencil_harness::{Session, Viewport};
use stencil_tern::view::Tern;
use stencil_webview::{WebDocument as _, WebNav};
use stencil_window::Json;

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// A PDF of `pages` pages, as far as telling it apart goes.
fn pdf(pages: usize) -> Vec<u8> {
	let mut bytes = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n\0".to_vec();
	bytes.extend(b"1 0 obj <</Type/Page>> endobj\n".repeat(pages));
	bytes.extend(b"%%EOF\n");
	bytes
}

/// A `width` × `height` PNG.
fn png(width: u32, height: u32) -> Vec<u8> {
	let pixels = vec![Rgba8::new(40, 120, 200, 255); (width * height) as usize];
	let mut out = Vec::new();
	stencil_image::encode_png(width, height, &pixels, &mut out).expect("a PNG");
	out
}

/// The texts of the elements `selector` matches.
fn texts(session: &mut Session<Tern>, selector: &str) -> Vec<String> {
	let tree = run(session, &format!("tree {selector}")).expect("tree");
	tree["nodes"]
		.as_array()
		.into_iter()
		.flatten()
		.map(|n| n["text"].as_str().unwrap_or_default().to_owned())
		.collect()
}

/// Steps the session until `done` holds (the watcher answers on its own
/// thread, in real time).
fn until(
	session: &mut Session<Tern>,
	what: &str,
	mut done: impl FnMut(&mut Session<Tern>) -> bool,
) {
	let start = Instant::now();
	loop {
		run(session, "wait 50");
		if done(session) {
			return;
		}
		assert!(start.elapsed() < Duration::from_secs(10), "never saw {what}");
		std::thread::sleep(Duration::from_millis(20));
	}
}

/// The `w × h` summary of the picture block `block` shows.
fn picture(session: &mut Session<Tern>, block: u64) -> String {
	session
		.app()
		.stage
		.file_mut(block)
		.and_then(|v| v.image_mut())
		.map_or_default(|i| i.summary())
}

/// Opens `path` in a tab and waits for it; its block.
fn open(session: &mut Session<Tern>, path: &Path) -> u64 {
	run(session, &format!("file open {:?} tab", path.display().to_string()));
	run(session, "file wait");
	session.app().session.focus_id().expect("the file block")
}

#[test]
fn binary_blocks_follow_their_file_on_disk() {
	let mut session = hermetic::session("binary-reload");
	let work = hermetic::work("binary-reload");
	let (report, plot) = (work.join("report.pdf"), work.join("plot.png"));
	std::fs::write(&report, pdf(1)).expect("the PDF");
	std::fs::write(&plot, png(2, 2)).expect("the PNG");
	let out = std::env::temp_dir().join(format!("stencil-binary-reload-{}", std::process::id()));
	let viewport = Viewport { width: 1280.0, height: 800.0, scale: 1.0 };
	session
		.open("binary-reload", out, viewport, false, "")
		.expect("tern boots");
	run(&mut session, "ready");

	// The PDF: the reader loads it again, and the block says so.
	let block = open(&mut session, &report);
	let page = session
		.app()
		.stage
		.file(block)
		.and_then(|v| v.external())
		.map(|e| e.page())
		.expect("the reader's page");
	run(&mut session, "wait 300");
	assert!(session.app().ui.take_web_requests(page).navs.is_empty());
	std::fs::write(&report, pdf(4)).expect("the PDF built again");
	until(&mut session, "the reader reload", |s| {
		s.app()
			.ui
			.take_web_requests(page)
			.navs
			.contains(&WebNav::Reload)
	});
	assert_eq!(texts(&mut session, ".ed-chip.updated"), ["Updated from disk"]);

	// The picture: the new one shows in the same block.
	let block = open(&mut session, &plot);
	assert_eq!(picture(&mut session, block), "2 × 2");
	std::fs::write(&plot, png(3, 5)).expect("the PNG drawn again");
	until(&mut session, "the new picture", |s| picture(s, block) == "3 × 5");
	assert_eq!(session.app().session.focus_id(), Some(block), "the same block shows it");
}
