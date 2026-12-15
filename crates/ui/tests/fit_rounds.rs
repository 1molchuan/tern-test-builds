//! `finish_layout`'s rounds: a fit that stages a write reads its layout in
//! another round of the same frame, so only the settled layout is painted.

use stencil_ui::{Document, Tag};

#[test]
fn a_staged_write_laid_out_by_a_later_read_still_gets_its_round() {
	let mut doc = Document::new();
	doc.set_viewport(400.0, 300.0, 1.0);
	let body = doc.body();
	let bar = doc.create(Tag::Div);
	doc.append(body, bar);
	doc.set_style(bar, "width:120px;height:20px");
	doc.begin_layout_batch();
	doc.finish_layout(|_| {});
	let mut staged = false;
	let mut measured = None;
	doc.begin_layout_batch();
	doc.finish_layout(|doc| {
		// A file toolbar's measure: widen, read the width next round, restore.
		if measured.is_none() {
			if staged {
				measured = Some(doc.box_size(bar).w);
				doc.set_style(bar, "width:120px;height:20px");
			} else {
				doc.set_style(bar, "width:300px;height:20px");
				staged = true;
			}
		}
		// A later fit reading geometry lays the write out at once.
		doc.rect(body);
	});
	assert_eq!(measured, Some(300.0), "the staged write was read in the same frame");
	assert_eq!(doc.box_size(bar).w, 120.0, "the measuring width is not what paints");
}
