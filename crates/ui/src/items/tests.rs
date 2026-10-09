//! Virtual containers over laid-out documents: pulled and closure-driven.

use rustc_hash::FxHashMap;

use crate::{
	Document, HasUi, Items, MAX_EXTENT, NodeId, ScrollBehavior, ScrollBlock, Tag, Ui, run_callbacks,
};

/// A 300px scroller holding an empty container: `(doc, scroller, container)`.
fn scroller(css: &str) -> (Document, NodeId, NodeId) {
	let mut d = Document::new();
	let errors = d.add_sheet(
		"t.css",
		&format!("html,body{{margin:0}}.s{{overflow:auto;height:300px}}.r{{height:40px}}{css}"),
	);
	assert!(errors.is_empty(), "{errors:?}");
	let body = d.body();
	let s = d.create(Tag::Div);
	d.add_class(s, "s");
	d.append(body, s);
	let c = d.create(Tag::Div);
	d.append(s, c);
	(d, s, c)
}

/// Mounts `c`'s wanted items as `class` rows, keeping mounted ones (by
/// index, in `rows`), and flushes.
fn mount(d: &mut Document, c: NodeId, rows: &mut FxHashMap<usize, NodeId>, class: &str) {
	let wanted = d.wanted_items(c);
	rows.retain(|&i, &mut el| {
		let keep = wanted.contains(&i);
		if !keep {
			d.remove(el);
		}
		keep
	});
	let mut elements = Vec::new();
	let mut next = None;
	for i in wanted.clone().rev() {
		let el = *rows.entry(i).or_insert_with(|| {
			let el = d.create(Tag::Div);
			d.add_class(el, class);
			d.insert_before(c, el, next);
			el
		});
		elements.push(el);
		next = Some(el);
	}
	elements.reverse();
	d.set_mounted_items(c, wanted.start, &elements);
	d.flush();
}

/// The top of `el` in `s`'s scrollport.
fn shown_at(d: &Document, s: NodeId, el: NodeId) -> f32 {
	d.offset_in(el, s)[1] - d.node(s).scroll[1]
}

#[test]
fn a_virtual_container_mounts_what_its_clip_viewport_reaches() {
	let (mut d, s, c) = scroller(".t{height:60px}");
	let mut rows = FxHashMap::default();
	d.sync_items(c, (0..1000).map(|k| (k, 0)), |_, _| 40.0);
	d.flush();
	assert_eq!(d.wanted_items(c), 0..8, "the viewport, no overscan before the first paint");
	assert_eq!(d.scroll_size(s)[1], 40_000.0, "the padding stands in for every item");
	mount(&mut d, c, &mut rows, "r");
	assert_eq!(d.children(c).len(), 8);

	d.paint.frame += 1;
	crate::visibility::painted(&mut d);
	d.flush();
	assert_eq!(d.wanted_items(c), 0..16, "painted, it overscans a viewport");

	d.scroll_to(s, 0.0, 20_000.0, ScrollBehavior::Instant);
	d.flush();
	let wanted = d.wanted_items(c);
	assert!(wanted.contains(&500) && wanted.len() < 30, "{wanted:?}");
	// Mounted rows lay out taller than estimated: measured, and what shows
	// stays put.
	mount(&mut d, c, &mut rows, "t");
	let at = shown_at(&d, s, rows[&500]);
	mount(&mut d, c, &mut rows, "t");
	let measured = d.mounted_items(c).len() as f32;
	assert_eq!(d.items_total(c), 40.0 * (1000.0 - measured) + 60.0 * measured);
	assert_eq!(shown_at(&d, s, rows[&500]), at);
}

#[test]
fn a_mounted_window_holds_while_it_covers_the_view() {
	let (mut d, s, c) = scroller("");
	let mut rows = FxHashMap::default();
	d.sync_items(c, (0..1000).map(|k| (k, 0)), |_, _| 40.0);
	d.scroll_to(s, 0.0, 20_000.0, ScrollBehavior::Instant);
	d.flush();
	mount(&mut d, c, &mut rows, "r");
	let held = d.mounted_items(c);
	for top in [20_030.0, 19_990.0, 20_000.0] {
		d.scroll_to(s, 0.0, top, ScrollBehavior::Instant);
		d.flush();
		let wanted = d.wanted_items(c);
		assert!(
			wanted.start <= held.start && held.end <= wanted.end,
			"a small move unmounts nothing: {wanted:?} ⊉ {held:?}"
		);
		mount(&mut d, c, &mut rows, "r");
	}
	d.scroll_to(s, 0.0, 30_000.0, ScrollBehavior::Instant);
	d.flush();
	let far = d.wanted_items(c);
	assert!(far.contains(&750) && !far.contains(&held.start), "a far move replaces it: {far:?}");
}

#[test]
fn a_virtual_container_reports_its_own_padding() {
	let (mut d, s, c) = scroller(".v{padding:10px 0}");
	d.add_class(c, "v");
	let mut rows = FxHashMap::default();
	d.sync_items(c, (0..1000).map(|k| (k, 0)), |_, _| 40.0);
	d.flush();
	d.scroll_to(s, 0.0, 20_000.0, ScrollBehavior::Instant);
	d.flush();
	mount(&mut d, c, &mut rows, "r");
	assert_eq!(d.node(c).layout.padding[0], 10.0, "the stand-in for the items above is layout's");
	assert_eq!(d.item_top(c, 500), 10.0 + 500.0 * 40.0);
}

#[test]
fn a_container_scrolling_itself_keeps_its_own_size() {
	let (mut d, _, c) = scroller(".own{height:300px;overflow-y:auto}");
	d.add_class(c, "own");
	let mut rows = FxHashMap::default();
	d.sync_items(c, (0..1000).map(|k| (k, 0)), |_, _| 40.0);
	d.flush();
	mount(&mut d, c, &mut rows, "r");
	assert_eq!(d.box_size(c)[1], 300.0, "the stand-in scrolls, it does not size the box");
	assert_eq!(d.scroll_size(c)[1], 40_000.0);
	d.scroll_to(c, 0.0, 20_000.0, ScrollBehavior::Instant);
	d.flush();
	mount(&mut d, c, &mut rows, "r");
	assert_eq!(shown_at(&d, c, rows[&500]), 0.0);
	assert_eq!(d.item_top(c, 500), 20_000.0);
}

#[test]
fn keyed_items_keep_their_measurements_through_edits() {
	let (mut d, _, c) = scroller(".s{height:1000px}.t{height:25px}");
	let mut rows = FxHashMap::default();
	d.sync_items(c, (0..10).map(|k| (k, 0)), |_, _| 40.0);
	d.flush();
	mount(&mut d, c, &mut rows, "t");
	assert_eq!(d.items_total(c), 250.0);
	d.sync_items(c, (0..10).filter(|&k| k != 3).map(|k| (k, 0)), |_, _| 40.0);
	assert_eq!(d.items_total(c), 225.0, "the others keep their measured extents");
}

#[test]
fn uniform_items_past_the_extent_limit_scroll_monotonically() {
	let (mut d, s, c) = scroller(".u{height:24px}");
	let mut rows = FxHashMap::default();
	let len = 700_000;
	d.set_uniform_items(c, len, 24.0);
	d.flush();
	mount(&mut d, c, &mut rows, "u");
	assert_eq!(d.scroll_size(s)[1], MAX_EXTENT);
	let max = d.max_scroll(s)[1];
	let mut last = 0;
	for step in 0..=8 {
		let y = max * step as f32 / 8.0;
		d.scroll_to(s, 0.0, y, ScrollBehavior::Instant);
		d.flush();
		mount(&mut d, c, &mut rows, "u");
		let wanted = d.wanted_items(c);
		assert!(wanted.start >= last, "{step}: {wanted:?} after {last}");
		last = wanted.start;
		let pads = d.node(c).layout.padding;
		assert!(pads[0] + pads[2] <= MAX_EXTENT);
		// What shows is the window, wherever it maps.
		let shown = d.mounted_items(c).find(|&i| {
			let el = d.item_element(c, i).expect("mounted");
			shown_at(&d, s, el) + 24.0 > 0.0
		});
		assert!(shown.is_some_and(|i| shown_at(&d, s, rows[&i]) <= 0.0), "{step}");
	}
	assert_eq!(d.wanted_items(c).end, len, "the end reaches the last item");
}

struct App {
	ui: Ui<Self>,
}

impl HasUi for App {
	fn ui(&mut self) -> &mut Ui<Self> {
		&mut self.ui
	}
}

/// A closure-driven container of `len` 20px rows in a 300px scroller.
fn closure_app(len: usize) -> (App, NodeId, NodeId) {
	let (doc, s, c) = scroller(".q{height:20px}");
	let mut app = App { ui: Ui::new() };
	app.ui.doc = doc;
	app.ui.set_uniform_items(c, len, 20.0);
	app.ui.set_items(c, Items {
		mount:   Box::new(|app: &mut App, _| {
			let el = app.ui.create(Tag::Div);
			app.ui.add_class(el, "q");
			el
		}),
		unmount: Box::new(|app: &mut App, _, el| app.ui.remove(el)),
	});
	app.ui.update(0.0);
	run_callbacks(&mut app);
	(app, s, c)
}

#[test]
fn closure_items_settle_in_run_callbacks() {
	let (mut app, s, c) = closure_app(1000);
	assert_eq!(app.ui.mounted_items(c), 0..16);
	assert_eq!(app.ui.children(c).len(), 16);
	app.ui.scroll_to(s, 0.0, 10_000.0, ScrollBehavior::Instant);
	app.ui.update(16.0);
	run_callbacks(&mut app);
	let el = app
		.ui
		.item_element(c, 500)
		.expect("the row at the scrollport");
	assert_eq!(shown_at(&app.ui, s, el), 0.0);
	assert!(app.ui.children(c).len() < 60, "released behind: {}", app.ui.children(c).len());
}

#[test]
fn a_pinned_item_stays_mounted_where_it_sits() {
	let (mut app, s, c) = closure_app(1000);
	app.ui.pin_item(c, Some(3));
	app.ui.scroll_to(s, 0.0, 10_000.0, ScrollBehavior::Instant);
	app.ui.update(16.0);
	run_callbacks(&mut app);
	let pinned = app.ui.item_element(c, 3).expect("pinned");
	assert!(app.ui.node(pinned).layout.has_box);
	assert_eq!(app.ui.offset_in(pinned, c)[1], 60.0, "at its slot");
	assert_eq!(app.ui.item_index(c, pinned), Some(3));
	app.ui.pin_item(c, None);
	app.ui.update(32.0);
	run_callbacks(&mut app);
	assert!(!app.ui.contains(pinned), "released once unpinned");
}

#[test]
fn reveal_item_scrolls_to_an_unmounted_item() {
	let (mut app, s, c) = closure_app(1000);
	app.ui.reveal_item(c, 700, ScrollBlock::Start);
	app.ui.update(16.0);
	run_callbacks(&mut app);
	let el = app.ui.item_element(c, 700).expect("mounted");
	assert_eq!(shown_at(&app.ui, s, el), 0.0);
}
