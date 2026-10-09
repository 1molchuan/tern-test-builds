//! Scroll anchoring over laid-out documents.

use crate::{Document, NodeId, ScrollBehavior, Tag};

/// A 300px scroller of fifty 40px rows: `(doc, scroller, rows)`.
fn list() -> (Document, NodeId, Vec<NodeId>) {
	let mut d = Document::new();
	let errors = d.add_sheet(
		"t.css",
		"html,body{margin:0}.s{overflow:auto;height:300px}.r{height:40px}.big{height:200px}",
	);
	assert!(errors.is_empty(), "{errors:?}");
	let body = d.body();
	let s = d.create(Tag::Div);
	d.add_class(s, "s");
	d.append(body, s);
	let rows = (0..50)
		.map(|_| {
			let r = d.create(Tag::Div);
			d.add_class(r, "r");
			d.append(s, r);
			r
		})
		.collect();
	d.flush();
	(d, s, rows)
}

/// Inserts a 200px box before `rows[0]`.
fn grow_above(d: &mut Document, s: NodeId, rows: &[NodeId]) {
	let big = d.create(Tag::Div);
	d.add_class(big, "big");
	d.insert_before(s, big, Some(rows[0]));
}

/// The top of `el` in `s`'s scrollport.
fn shown_at(d: &Document, s: NodeId, el: NodeId) -> f32 {
	d.offset_in(el, s)[1] - d.node(s).scroll[1]
}

#[test]
fn content_growing_above_the_scrollport_leaves_what_shows_in_place() {
	let (mut d, s, rows) = list();
	d.scroll_to(s, 0.0, 1000.0, ScrollBehavior::Instant);
	d.flush();
	assert_eq!(shown_at(&d, s, rows[25]), 0.0);
	grow_above(&mut d, s, &rows);
	d.flush();
	assert_eq!(d.node(s).scroll[1], 1200.0);
	assert_eq!(shown_at(&d, s, rows[25]), 0.0);
}

#[test]
fn a_container_at_its_top_does_not_anchor() {
	let (mut d, s, rows) = list();
	grow_above(&mut d, s, &rows);
	d.flush();
	assert_eq!(d.node(s).scroll[1], 0.0);
	assert_eq!(shown_at(&d, s, rows[0]), 200.0, "content grows below the top");
}

#[test]
fn a_smooth_scroll_lands_on_the_content_it_was_heading_for() {
	let (mut d, s, rows) = list();
	d.update(1000.0);
	d.scroll_to(s, 0.0, 400.0, ScrollBehavior::Smooth);
	d.update(1016.0);
	d.update(1032.0);
	assert!(d.node(s).scroll[1] > 0.0);
	grow_above(&mut d, s, &rows);
	let mut t = 1048.0;
	while d.update(t) {
		t += 16.0;
	}
	assert_eq!(d.node(s).scroll[1], 600.0);
	assert_eq!(shown_at(&d, s, rows[10]), 0.0);
}
