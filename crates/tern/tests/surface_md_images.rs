//! A chat's Markdown images render in place, end to end on a headless Tern:
//! an `md` node naming a local PNG shows the picture — the host resolves the
//! source (an absolute path, or one relative to the pane's directory),
//! decodes it off the UI thread and uploads it — while a source the host
//! cannot read keeps kit's chip (an image icon and the alt text). Before,
//! every local image showed that chip: the surface had no way to resolve
//! one. A click on a drawn picture shows it large in the lightbox; one on a
//! chip does nothing.
//!
//! Headless ([`hermetic::session`]). One test: a hermetic Tern sets `HOME`.

use serde_json::{Value, json};
use stencil_harness::{Session, Viewport};
use stencil_math::DRect;
use stencil_tern::view::Tern;
use stencil_window::Json;

use crate::hermetic;

/// A 1200×400 PNG.
const PNG: &[u8] = include_bytes!("../goldens/fixtures/files/wide.png");

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The rects `[x, y, w, h]` of the visible elements under surface role `role`
/// matching `selector`, in tree order.
fn rects(session: &mut Session<Tern>, role: &str, selector: &str) -> Vec<DRect> {
	let line = format!("tree [data-surface='{role}'] {selector}");
	let tree = run(session, &line).expect("tree");
	let Some(nodes) = tree["nodes"].as_array() else {
		return Vec::new();
	};
	nodes
		.iter()
		.filter_map(|node| {
			let rect: &Vec<Value> = node["rect"].as_array()?;
			Some(DRect::new(
				rect.first()?.as_f64()?,
				rect.get(1)?.as_f64()?,
				rect.get(2)?.as_f64()?,
				rect.get(3)?.as_f64()?,
			))
		})
		.collect()
}

/// Clicks the middle of `at` and lets the click's work land.
fn click(session: &mut Session<Tern>, at: DRect) {
	let c = at.center();
	run(session, &format!("click {} {}", c.x, c.y));
	run(session, "wait 100");
}

/// The texts of the lightbox's name (none while it is closed).
fn lightbox_names(session: &mut Session<Tern>) -> Vec<String> {
	let tree = run(session, "tree .tn-lb-name").expect("tree");
	tree["nodes"].as_array().map_or_default(|nodes| {
		nodes
			.iter()
			.filter_map(|n| n["text"].as_str().map(str::to_owned))
			.collect()
	})
}

/// A recording of surface `role` (mode `inline`) showing one `md` node of
/// `text`.
fn recording(role: &str, text: &str) -> String {
	[
		json!({"dir": "out", "verb": "o", "body": {"id": role, "mode": "inline", "role": role}}),
		json!({"dir": "out", "verb": "f", "body": {"sf": role, "s": 1, "ops": [
			["add", "main", role, null, {"id": "main", "k": "col", "c": [
				{"id": "md", "k": "md", "p": {"text": text}},
			]}],
		]}}),
	]
	.map(|record| format!("{record}\n"))
	.concat()
}

#[test]
fn a_chats_markdown_images_render() {
	let name = "surface-md-images";
	let mut session = hermetic::session(name);
	let out = std::env::temp_dir().join(format!("stencil-{name}-{}", std::process::id()));
	std::fs::create_dir_all(&out).expect("output directory");
	// One image named absolutely, one relative to the pane's directory, one
	// that is not there.
	let wide = out.join("wide.png");
	std::fs::write(&wide, PNG).expect("png");
	std::fs::write(hermetic::work(name).join("near.png"), PNG).expect("png");
	let text = format!(
		"![wide]({})\n\n![near](near.png)\n\n![gone]({})\n",
		wide.display(),
		out.join("gone.png").display()
	);
	let file = out.join("md.jsonl");
	std::fs::write(&file, recording(name, &text)).expect("recording");
	let viewport = Viewport { width: 1000.0, height: 600.0, scale: 1.0 };
	session
		.open(name, out, viewport, false, "")
		.expect("tern boots");
	run(&mut session, "ready");
	run(&mut session, &format!("surface-play {:?} until 1", file.display().to_string()));
	run(&mut session, "wait 300");
	run(&mut session, &format!("shot {name}"));

	let frames = rects(&mut session, name, ".md-img-frame");
	assert_eq!(frames.len(), 2, "both PNGs show as pictures: {frames:?}");
	for frame in &frames {
		let (w, h) = (frame.w, frame.h);
		assert!(w > 0.0 && h > 0.0, "a picture measured a box: {frames:?}");
		// The 1200×400 source, fitted to the column: landscape, not stretched.
		assert!(h < w, "the source's ratio keeps: {frames:?}");
	}
	let chips = rects(&mut session, name, ".md-img-alt");
	assert_eq!(chips.len(), 1, "the unreadable source keeps its chip: {chips:?}");

	click(&mut session, chips[0]);
	assert!(lightbox_names(&mut session).is_empty(), "a chip has nothing to show large");
	// The first picture is scrolled partly out of the pane; the second shows
	// whole.
	click(&mut session, frames[1]);
	assert_eq!(lightbox_names(&mut session), ["near"], "the clicked picture shows large");
}
