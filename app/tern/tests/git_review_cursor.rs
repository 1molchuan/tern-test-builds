//! The keyboard cursor must not paint over the contents of either kind of
//! changed row.

use std::fs;

use serde::Deserialize;
use serde_json::Value;
use stencil_harness::{
	Session,
	session::{SizeOverride, run_file},
};
use stencil_image::{Bitmap, Format, Limits, decode};
use tern::view::Tern;

use crate::checkout;

#[test]
fn git_review_cursor_keeps_code_numbers_and_signs_visible() {
	let shots = tempfile::tempdir().unwrap();
	let scenario = checkout::crate_dir().join("goldens/git-review-cursor.txt");
	let mut session = Session::<Tern>::new(Vec::new()).unwrap();
	let sizing = SizeOverride { scale: Some(1.0), ..SizeOverride::default() };
	for (dark, suffix) in [(false, ""), (true, "-dark")] {
		run_file(&mut session, &scenario, shots.path().to_owned(), sizing, dark, suffix).unwrap();
		for (shot, kind, gutter) in
			[("cursor-added", ".add.kc", ".kd-g.n"), ("cursor-removed", ".del.kc", ".kd-g.o")]
		{
			let name = format!("{shot}{suffix}");
			let base = shots.path().join(name);
			let png = fs::read(base.with_extension("png")).unwrap();
			let image = decode(Format::Png, &png, Limits::EMBEDDED).unwrap();
			let dump = fs::read(base.with_extension("layout.json")).unwrap();
			let layout: Value = serde_json::from_slice(&dump).unwrap();
			let elements = layout["elements"].as_array().unwrap();
			let row = elements
				.iter()
				.filter_map(|el| el["path"].as_str())
				.find(|path| path.ends_with(kind) && path.contains(".gb.review"))
				.expect("the cursor is on the expected changed row");
			for cell in [gutter, ".kd-pm", ".kd-c"] {
				let bounds = elements
					.iter()
					.find_map(|el| {
						let path = el["path"].as_str()?.strip_prefix(row)?.strip_prefix('>')?;
						path
							.ends_with(cell)
							.then(|| <[f64; 4]>::deserialize(&el["rect"]).unwrap())
					})
					.expect("the changed row has code and a numbered gutter");
				assert!(has_ink(&image, bounds), "{shot}{suffix}: {cell} is covered by the cursor");
			}
		}
	}
}

/// Looks for ink against the cell's face, away from the border and the trailing
/// controls.
#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "visible pixel bounds")]
fn has_ink(image: &Bitmap, [x, y, w, h]: [f64; 4]) -> bool {
	let left = x.ceil() as u32 + 2;
	let top = y.ceil() as u32 + 2;
	let right = ((x + w).floor() as u32).min(left + 100).min(image.width);
	let bottom = (y + h).floor() as u32 - 2;
	let face = image.pixel(left, top).rgb();
	(top..bottom).any(|y| (left..right).any(|x| image.pixel(x, y).rgb().contrast(face) >= 1.5))
}
