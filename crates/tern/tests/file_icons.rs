//! Icon themes in CSS: every Files row and its `.ft-ic` name their entry
//! (`data-name`, `data-ext`, `data-kind`, a folder's `data-open`), kept true
//! as rows are recycled, and a plugin sheet's `url()` paints a file from the
//! plugin's directory on the rows it matches (the hello fixture's `.hello`
//! icon).

mod hermetic;

use stencil_tern::view::Tern;
use stencil_window::{Json, Session, Viewport};

/// Runs control line `line`; panics on an error.
fn run(session: &mut Session<Tern>, line: &str) -> Option<Json> {
	let (result, _) = session.control(line);
	result.unwrap_or_else(|e| panic!("{line}: {e}"))
}

/// The shown rows (sticky ones and the pool's hidden spares aside) and
/// icons matching `selector` (appended to the row's selector).
fn rows(session: &mut Session<Tern>, selector: &str) -> Vec<Json> {
	let rows = ".ft-row:not(.ft-stuck):not([hidden])";
	let dump = run(session, &format!("dump {rows}{selector}")).expect("dump");
	dump["elements"].as_array().cloned().unwrap_or_default()
}

/// Asserts exactly one row matches `selector`, its icon too.
fn one(session: &mut Session<Tern>, selector: &str) {
	assert_eq!(rows(session, selector).len(), 1, "one row {selector}");
	let icon = rows(session, &format!(" > .ft-ic{selector}"));
	assert_eq!(icon.len(), 1, "its .ft-ic carries {selector} too");
}

#[test]
fn rows_name_their_entries_and_a_plugin_sheet_paints_its_own_icon() {
	let mut session = hermetic::session("file-icons");
	let out = std::env::temp_dir().join(format!("stencil-file-icons-{}", std::process::id()));
	// The tree is in place before the pane lists it: entries made later
	// would arrive through the file watcher, on its own time.
	let tree = out.join("tree");
	for rel in [
		"docs/guide.md",
		"scripts/build.sh",
		".env",
		"Cargo.lock",
		"foo.test.ts",
		"justfile",
		"archive.tar.gz",
		"greeting.hello",
		"notes.txt",
	] {
		let path = tree.join(rel);
		std::fs::create_dir_all(path.parent().expect("a parent")).expect("tree folders");
		std::fs::write(path, "").expect("tree files");
	}
	let tree = std::fs::canonicalize(tree).expect("tree");
	let viewport = Viewport { width: 1000.0, height: 700.0, scale: 1.0 };
	session
		.open("file-icons", out.clone(), viewport, false, "")
		.expect("tern boots");
	let root = format!("files root {}", tree.to_string_lossy());
	for line in ["ready", "plugins fixtures", &root, "files wait", "files expand docs", "files wait"]
	{
		run(&mut session, line);
	}
	one(&mut session, "[data-kind='dir'][data-name='docs'][data-ext=''][data-open='true']");
	one(&mut session, "[data-kind='dir'][data-name='scripts'][data-open='false']");
	one(&mut session, "[data-kind='file'][data-name='.env'][data-ext='']");
	one(&mut session, "[data-kind='file'][data-name='cargo.lock'][data-ext='lock']");
	one(&mut session, "[data-kind='file'][data-name$='.test.ts'][data-ext='ts']");
	one(&mut session, "[data-kind='file'][data-name='justfile'][data-ext='']");
	one(&mut session, "[data-kind='file'][data-name='archive.tar.gz'][data-ext='gz']");
	assert!(
		rows(&mut session, "[data-kind='file'][data-open]").is_empty(),
		"files have no data-open"
	);

	// Filtering refills the rows with other entries, clearing it refills
	// them again: each slot names what it shows now.
	run(&mut session, "files filter \"hello\"");
	run(&mut session, "files wait");
	run(&mut session, "files filter \"\"");
	run(&mut session, "files collapse docs");
	run(&mut session, "files wait");
	// The rows' motion settles before a pixel is read.
	run(&mut session, "wait 1000");
	one(&mut session, "[data-name='docs'][data-open='false']");
	one(&mut session, "[data-name='cargo.lock'][data-ext='lock']");
	one(&mut session, "[data-name='greeting.hello'][data-ext='hello']");

	// The hello sheet's `.ft-ic[data-ext='hello']` hides the stock icon and
	// paints `url(icons/hello.svg)`, a magenta tile, instead.
	let stock = rows(&mut session, "[data-ext='hello'] > .ft-ic > svg.ico");
	assert_eq!(stock.len(), 1);
	assert_eq!(stock[0]["visible"], false, "the stock icon is hidden: {stock:?}");
	let icon = rows(&mut session, "[data-ext='hello'] > .ft-ic");
	let rect = &icon[0]["rect"];
	// Inside the tile (its rect spans 1..15 of the 16-unit viewBox, 14 px
	// here), left of and above the white "H" (strokes from x 4, y 4: 3.5 px).
	let (x, y) = (rect[0].as_f64().unwrap() + 2.0, rect[1].as_f64().unwrap() + 2.0);
	let shot = run(&mut session, "shot files-icon-theme").expect("shot");
	let png = std::fs::read(shot["png"].as_str().expect("png path")).expect("shot written");
	let format = stencil_image::Format::sniff(&png).expect("a PNG");
	let bitmap = stencil_image::decode(format, &png, stencil_image::Limits::NONE).expect("decodes");
	let [r, g, b, _] =
		bitmap.pixels[y.round() as usize * bitmap.width as usize + x.round() as usize].0;
	assert!(
		r > 180 && g < 90 && b > 110,
		"the plugin's hello.svg paints the icon: rgb({r},{g},{b}) at {x},{y}"
	);
	let other = rows(&mut session, "[data-name='notes.txt'] > .ft-ic > svg.ico");
	assert_eq!(other[0]["visible"], true, "other rows keep their stock icon");
	let _ = std::fs::remove_dir_all(out);
}
