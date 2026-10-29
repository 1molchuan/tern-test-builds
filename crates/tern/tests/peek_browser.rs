//! A browser block's tab thumbnail draws its page, headless: the peek
//! freezes the block's web view and asks it for a still, the thumbnail
//! captures the pane once the still arrives (the page drawn, not its card),
//! or shows the page's card when none comes; the live page comes back as
//! the peek closes.

use stencil_harness::{Session, Viewport};
use stencil_image::{Bitmap, Format, Limits};
use stencil_tern::view::{Tern, peek, thumbs};
use stencil_ui::{HasUi, NodeId, gfx};
use stencil_webview::{WebDocument as _, WebEvent};
use stencil_window::Json;

/// The page's still: one opaque color nothing else in Tern draws.
const PAGE: [u8; 4] = [255, 0, 255, 255];

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// A headless Tern whose active tab holds one browser block on a page; the
/// block's id.
fn boot(name: &str) -> (Session<Tern>, u64) {
	let args = vec![String::from("--dir"), std::env::temp_dir().to_string_lossy().into_owned()];
	let mut session = Session::<Tern>::new(args).expect("a GPU and a boot");
	let viewport = Viewport { width: 1200.0, height: 800.0, scale: 1.0 };
	session
		.open(name, std::env::temp_dir().join(format!("stencil-{name}")), viewport, false, "")
		.expect("tern boots");
	for line in ["reduce-motion on", "ready"] {
		run(&mut session, line);
	}
	let app = session.app();
	let block = app
		.session
		.new_browser("https://example.com/", stencil_tern::session::file::Where::Tab);
	app.render();
	run(&mut session, "wait 100");
	(session, block)
}

/// Opens the peek at rest (⌃⌥↓ without motion). Not the `peek` world
/// command: its settle outlasts the wait for the page's still.
fn open_peek(session: &mut Session<Tern>) {
	let app = session.app();
	app.render();
	peek::show(app, peek::Level::Peek);
}

/// Whether block `block`'s web view is frozen (its page area drawing the
/// page's still).
fn frozen(session: &mut Session<Tern>, block: u64) -> bool {
	session
		.app()
		.stage
		.web(block)
		.expect("the block's view")
		.frozen()
}

/// Advances capture frames without assuming how many fits a scene needs.
fn finish_capture(session: &mut Session<Tern>) {
	for _ in 0..80 {
		if peek::ready(session.app()) {
			return;
		}
		run(session, "wait 25");
	}
	assert!(peek::ready(session.app()), "the thumbnail capture did not finish");
}

/// Lets the selected browser's capture start before supplying its page image.
fn wait_frozen(session: &mut Session<Tern>, block: u64) {
	for _ in 0..40 {
		if frozen(session, block) {
			return;
		}
		run(session, "wait 8");
	}
	assert!(frozen(session, block), "the peek did not request the page's still");
}

/// The active tab's thumbnail in a shot named `name`: the shot and the
/// thumbnail's rect (`[x, y, w, h]`, px).
fn thumbnail(session: &mut Session<Tern>, name: &str) -> (Bitmap, [u32; 4]) {
	let found = run(session, "tree .tp-card.cur .tp-thumb").expect("a tree");
	let rect = &found["nodes"][0]["rect"];
	let [x, y, w, h] =
		[0_usize, 1, 2, 3].map(|i| rect[i].as_f64().expect("the thumbnail's rect") as u32);
	let shot = run(session, &format!("shot {name}")).expect("a shot");
	let bytes = std::fs::read(shot["png"].as_str().expect("its path")).expect("the shot");
	let image = stencil_image::decode(Format::Png, &bytes, Limits::NONE).expect("a PNG");
	(image, [x, y, w, h])
}

/// The pixel at `x`, `y` of `image`.
fn pixel(image: &Bitmap, x: u32, y: u32) -> [u8; 4] {
	image.pixels[(y * image.width + x) as usize].0
}

#[test]
fn a_browser_thumbnail_draws_the_page_once_its_still_arrives() {
	let (mut session, block) = boot("peek-browser-page");
	let page: NodeId = session
		.app()
		.stage
		.web(block)
		.expect("the block's view")
		.page();
	open_peek(&mut session);
	wait_frozen(&mut session, block);

	// The page answers with its still, after the thumbnail mounted.
	let app = session.app();
	let key = app.ui.add_image(gfx::ImageData {
		width:  4,
		height: 4,
		format: gfx::ImageFormat::Rgba8Premul,
		bytes:  PAGE.repeat(16),
	});
	let still = WebEvent::Snapshot { key, size: [4, 4] };
	assert!(stencil_webview::deliver(app, <Tern as HasUi>::ui, page, still));
	finish_capture(&mut session);
	let (shot, [x, y, w, h]) = thumbnail(&mut session, "peek-browser-page");
	let [r, g, b, _] = pixel(&shot, x + w / 2, y + h / 2);
	assert!(
		r > 220 && g < 40 && b > 220,
		"the thumbnail draws the page's still, not its card: rgb({r}, {g}, {b})"
	);

	// Closed: the live page shows again and its still goes.
	peek::show(session.app(), peek::Level::Closed);
	run(&mut session, "wait 100");
	assert!(!frozen(&mut session, block), "the page is live again");
	assert!(
		session
			.app()
			.ui
			.web_slot(page)
			.is_some_and(|s| s.still.is_none()),
		"the still is released"
	);
}

#[test]
fn a_browser_thumbnail_shows_the_page_card_when_no_still_comes() {
	let (mut session, block) = boot("peek-browser-card");
	open_peek(&mut session);
	wait_frozen(&mut session, block);
	let (waiting, [x, y, w, h]) = thumbnail(&mut session, "peek-browser-waiting");
	// Headless, no page answers: past the wait the pane is captured as it
	// draws, its card.
	run(&mut session, &format!("wait {}", thumbs::PAGE_STILL_MS));
	finish_capture(&mut session);
	let (card, _) = thumbnail(&mut session, "peek-browser-card");
	let inset = 12;
	let drawn = (y + inset..y + h - inset)
		.flat_map(|row| (x + inset..x + w - inset).map(move |col| (col, row)))
		.filter(|&(col, row)| pixel(&waiting, col, row) != pixel(&card, col, row))
		.count();
	assert!(drawn > 100, "the thumbnail draws the page's card once no still came ({drawn} px)");
}
