//! Virtual containers over laid-out documents: pulled and closure-driven.

use std::{cell::Cell, rc::Rc};

use stencil_hash::{HashMap, HashSet};

use crate::{
	Document, HasUi, ItemSelection, Items, MAX_EXTENT, NodeId, ScrollBehavior, ScrollBlock, Tag, Ui,
	input::{Selection, TextPos, selection_text, set_selection},
	run_callbacks,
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
fn mount(d: &mut Document, c: NodeId, rows: &mut HashMap<usize, NodeId>, class: &str) {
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
	let mut rows = HashMap::default();
	d.sync_items(c, (0..1000).map(|k| (k, 0)), |_, _| 40.0);
	d.flush();
	let wanted = d.wanted_items(c);
	assert!(wanted.contains(&8) && wanted.len() < 30, "overscan is available before painting");
	assert_eq!(d.scroll_size(s).h, 40_000.0, "the padding stands in for every item");
	mount(&mut d, c, &mut rows, "r");

	d.scroll_to(s, 0.0, 20_000.0, ScrollBehavior::Instant);
	d.flush();
	let wanted = d.wanted_items(c);
	assert!(wanted.contains(&500) && wanted.len() < 30, "{wanted:?}");
	// Final row sizes replace estimates without moving what shows.
	mount(&mut d, c, &mut rows, "t");
	let at = shown_at(&d, s, rows[&500]);
	let mut tall: HashSet<usize> = d.mounted_items(c).collect();
	for _ in 0..3 {
		mount(&mut d, c, &mut rows, "t");
		tall.extend(d.mounted_items(c));
	}
	let measured = tall.len() as f32;
	assert_eq!(d.items_total(c), 40.0 * (1000.0 - measured) + 60.0 * measured);
	assert_eq!(shown_at(&d, s, rows[&500]), at);
}

#[test]
fn a_mounted_window_holds_while_it_covers_the_view() {
	let (mut d, s, c) = scroller("");
	let mut rows = HashMap::default();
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
fn dense_rows_hold_their_window_across_small_scrolls_and_release_it_on_a_jump() {
	let (mut d, s, c) = scroller("");
	let mut rows = HashMap::default();
	d.set_uniform_items(c, 1000, 40.0);
	d.set_item_overscan(c, 2);
	d.flush();
	mount(&mut d, c, &mut rows, "r");
	let held = d.mounted_items(c);
	assert_eq!(held.end, d.visible_items(c).end + 2);

	d.scroll_to(s, 0.0, 40.0, ScrollBehavior::Instant);
	d.flush();
	assert_eq!(d.wanted_items(c), held);

	d.scroll_to(s, 0.0, 20_000.0, ScrollBehavior::Instant);
	d.flush();
	mount(&mut d, c, &mut rows, "r");
	let visible = d.visible_items(c);
	assert!(visible.contains(&500));
	assert_eq!(d.mounted_items(c), visible.start - 2..visible.end + 2);
	assert_eq!(shown_at(&d, s, rows[&500]), 0.0);
}

#[test]
fn a_layout_batch_unmounts_nothing_until_it_commits() {
	let (mut d, s, c) = scroller(".tall{height:50000px}");
	let lead = d.create(Tag::Div);
	d.insert_before(s, lead, Some(c));
	let mut rows = HashMap::default();
	d.sync_items(c, (0..1000).map(|k| (k, 0)), |_, _| 40.0);
	d.flush();
	mount(&mut d, c, &mut rows, "r");
	let held = d.mounted_items(c);
	assert!(!held.is_empty());
	let holds = |d: &Document| {
		let wanted = d.wanted_items(c);
		wanted.start <= held.start && held.end <= wanted.end
	};

	// A provisional layout pushes the items out of reach, the next brings
	// them back: nothing unmounts in between.
	d.begin_layout_batch();
	d.add_class(lead, "tall");
	d.flush();
	assert!(holds(&d), "held until the commit: {:?}", d.wanted_items(c));
	d.remove_class(lead, "tall");
	d.flush();
	d.end_layout_batch();
	assert!(holds(&d), "{:?}", d.wanted_items(c));

	// Still out of reach when the batch commits: the window goes then.
	d.begin_layout_batch();
	d.add_class(lead, "tall");
	d.flush();
	assert!(holds(&d));
	d.end_layout_batch();
	assert!(d.wanted_items(c).is_empty(), "{:?}", d.wanted_items(c));
}

#[test]
fn a_virtual_container_reports_its_own_padding() {
	let (mut d, s, c) = scroller(".v{padding:10px 0}");
	d.add_class(c, "v");
	let mut rows = HashMap::default();
	d.sync_items(c, (0..1000).map(|k| (k, 0)), |_, _| 40.0);
	d.flush();
	d.scroll_to(s, 0.0, 20_000.0, ScrollBehavior::Instant);
	d.flush();
	mount(&mut d, c, &mut rows, "r");
	assert_eq!(d.node(c).layout.padding.top, 10.0, "the stand-in for the items above is layout's");
	assert_eq!(d.item_top(c, 500), 10.0 + 500.0 * 40.0);
}

#[test]
fn a_container_scrolling_itself_keeps_its_own_size() {
	let (mut d, _, c) = scroller(".own{height:300px;overflow-y:auto}");
	d.add_class(c, "own");
	let mut rows = HashMap::default();
	d.sync_items(c, (0..1000).map(|k| (k, 0)), |_, _| 40.0);
	d.flush();
	mount(&mut d, c, &mut rows, "r");
	assert_eq!(d.box_size(c).h, 300.0, "the stand-in scrolls, it does not size the box");
	assert_eq!(d.scroll_size(c).h, 40_000.0);
	d.scroll_to(c, 0.0, 20_000.0, ScrollBehavior::Instant);
	d.flush();
	mount(&mut d, c, &mut rows, "r");
	assert_eq!(shown_at(&d, c, rows[&500]), 0.0);
	assert_eq!(d.item_top(c, 500), 20_000.0);
}

#[test]
fn keyed_items_keep_their_measurements_through_edits() {
	let (mut d, _, c) = scroller(".s{height:1000px}.t{height:25px}");
	let mut rows = HashMap::default();
	d.sync_items(c, (0..10).map(|k| (k, 0)), |_, _| 40.0);
	d.flush();
	mount(&mut d, c, &mut rows, "t");
	assert_eq!(d.items_total(c), 250.0);
	d.sync_items(c, (0..10).filter(|&k| k != 3).map(|k| (k, 0)), |_, _| 40.0);
	assert_eq!(d.items_total(c), 225.0, "the others keep their measured extents");
}

#[test]
fn skipped_content_does_not_replace_measured_item_sizes() {
	let (mut d, _, c) = scroller(".hidden{content-visibility:hidden}");
	let mut rows = HashMap::default();
	d.sync_items(c, (0..5).map(|k| (k, 0)), |_, _| 80.0);
	d.flush();
	mount(&mut d, c, &mut rows, "r");
	assert_eq!(d.items_total(c), 200.0);
	d.add_class(c, "hidden");
	d.flush();
	assert_eq!(d.items_total(c), 200.0, "skipped children have no new measurements");
	d.remove_class(c, "hidden");
	d.flush();
	assert_eq!(d.items_total(c), 200.0);
}

#[test]
fn a_decoration_before_hidden_items_keeps_its_room_until_it_leaves() {
	// A transcript's work fold: a head before a run of folded items.
	let (mut d, s, c) =
		scroller(".v{display:flex;flex-direction:column;gap:10px}.d{height:24px}.h{display:none}");
	d.add_class(c, "v");
	let mut rows = HashMap::default();
	d.sync_items(c, (0..5).map(|k| (k, 0)), |_, _| 40.0);
	d.flush();
	mount(&mut d, c, &mut rows, "r");
	let head = d.create(Tag::Div);
	d.add_class(head, "d");
	d.insert_before(c, head, Some(rows[&1]));
	d.add_class(rows[&1], "h");
	d.add_class(rows[&2], "h");
	for _ in 0..3 {
		d.flush();
	}
	let top = |el| d.offset_in(el, s)[1];
	assert_eq!(top(head), 50.0);
	assert_eq!(top(rows[&3]), 84.0, "the item after the hidden ones starts below the head");
	assert_eq!(top(rows[&4]), 134.0);
	assert_eq!(d.items_total(c), 174.0);
	// The fold closes: its line leaves while the items stay hidden, and no
	// item's own box changed. One flush gives its room back.
	d.detach(head);
	d.flush();
	assert_eq!(d.offset_in(rows[&3], s)[1], 50.0, "the item after the run moves up");
	assert_eq!(d.items_total(c), 140.0);
}

#[test]
fn a_growing_item_takes_the_room_the_others_leave_until_they_overflow() {
	// A full-screen app's page: a head, then a body that fills the rest.
	let (mut d, _, c) = scroller(
		".v{display:flex;flex-direction:column;gap:10px;height:300px;overflow-y:auto}.g{flex:1 1 \
		 0;min-height:20px}.tall{height:400px}",
	);
	d.add_class(c, "v");
	let mut rows = HashMap::default();
	d.sync_items(c, (0..2).map(|k| (k, 0)), |_, _| 40.0);
	d.flush();
	mount(&mut d, c, &mut rows, "r");
	let (head, body) = (rows[&0], rows[&1]);
	d.remove_class(body, "r");
	d.add_class(body, "g");
	let settle = |d: &mut Document| {
		for _ in 0..3 {
			d.flush();
		}
	};
	settle(&mut d);
	assert_eq!(d.box_size(body).h, 250.0, "the body fills what the head leaves");
	assert_eq!(d.items_total(c), 300.0);
	assert_eq!(d.scroll_size(c).h, 300.0, "nothing to scroll");

	d.add_class(head, "tall");
	settle(&mut d);
	assert_eq!(d.box_size(head).h, 400.0, "overflowing, nothing shrinks");
	assert_eq!(d.box_size(body).h, 20.0, "nor grows");
	assert_eq!(d.scroll_size(c).h, 430.0);

	d.remove_class(head, "tall");
	settle(&mut d);
	assert_eq!(d.box_size(body).h, 250.0, "fitting again, the body fills again");
	assert_eq!(d.scroll_size(c).h, 300.0);
}

#[test]
fn mounted_items_keep_their_identity_during_a_reorder() {
	let (mut d, _, c) = scroller("");
	let mut rows = HashMap::default();
	d.sync_items(c, (0..5).map(|k| (k, 0)), |_, _| 40.0);
	d.flush();
	mount(&mut d, c, &mut rows, "r");
	d.sync_items(c, (0..5).rev().map(|k| (k, 0)), |_, _| 40.0);
	assert_eq!(d.item_element(c, 0), Some(rows[&4]));
	assert_eq!(d.item_element(c, 4), Some(rows[&0]));
}

/// Mounts the requested window until nested layout changes have settled.
fn frames(d: &mut Document, c: NodeId, rows: &mut HashMap<usize, NodeId>, class: &str, n: usize) {
	for _ in 0..n {
		mount(d, c, rows, class);
	}
}

/// The mounted row showing at `s`'s top, with where it shows.
fn top_row(d: &Document, s: NodeId, c: NodeId) -> (NodeId, f32) {
	d.mounted_items(c)
		.filter_map(|i| d.item_element(c, i))
		.map(|el| (el, shown_at(d, s, el)))
		.find(|&(el, at)| at <= 0.0 && at + d.box_size(el).h > 0.0)
		.expect("a row shows at the top")
}

#[test]
fn scrolling_up_into_a_stand_in_never_loses_ground() {
	// Rows stand in at 40px and lay out at 120px; each step scrolls past
	// what the window mounted ahead, onto items standing in.
	let (mut d, s, c) = scroller(".t{height:120px}");
	let mut rows = HashMap::default();
	d.sync_items(c, (0..2000).map(|k| (k, 0)), |_, _| 40.0);
	d.scroll_to(s, 0.0, 60_000.0, ScrollBehavior::Instant);
	d.flush();
	frames(&mut d, c, &mut rows, "t", 4);
	for step in 0..30 {
		let (row, at) = top_row(&d, s, c);
		let y = d.node(s).scroll[1];
		d.scroll_to(s, 0.0, y - 500.0, ScrollBehavior::Instant);
		d.flush();
		frames(&mut d, c, &mut rows, "t", 4);
		assert!(
			shown_at(&d, s, row) >= at + 500.0 - 0.5,
			"{step}: what showed at the top moved down by {} for a 500px scroll up",
			shown_at(&d, s, row) - at
		);
	}
}

#[test]
fn a_mounted_item_measures_its_whole_content_not_lazy_placeholders() {
	let (mut d, _, c) = scroller(
		".lazy{content-visibility:auto;contain-intrinsic-height:auto 10px}.inside{height:100px}",
	);
	d.sync_items(c, [(0, 0), (1, 0)], |_, _| 1000.0);
	let build = |d: &mut Document| {
		let item = d.create(Tag::Div);
		for _ in 0..10 {
			let lazy = d.create(Tag::Div);
			d.add_class(lazy, "lazy");
			let inside = d.create(Tag::Div);
			d.add_class(inside, "inside");
			d.append(lazy, inside);
			d.append(item, lazy);
		}
		d.append(c, item);
		d.set_mounted_items(c, 0, &[item]);
		d.flush();
		item
	};
	let item = build(&mut d);
	assert_eq!(d.item_extent(c, 0).px, 1000.0, "a mounted row is a complete measurement");
	d.remove(item);
	d.set_mounted_items(c, 0, &[]);
	build(&mut d);
	assert_eq!(d.items_total(c), 2000.0, "remounting cannot remeasure the row from placeholders");
}

#[test]
fn lazy_content_past_a_held_clip_skips_its_first_layout_in_an_item() {
	let (mut d, _, c) = scroller(
		".clip{max-height:60px;overflow:hidden}.lazy{content-visibility:auto;\
		 contain-intrinsic-height:auto 20px}.inside{height:20px}",
	);
	d.sync_items(c, [(0, 0)], |_, _| 1000.0);
	let item = d.create(Tag::Div);
	let clip = d.create(Tag::Div);
	d.add_class(clip, "clip");
	d.append(item, clip);
	let rows: Vec<NodeId> = (0..100)
		.map(|_| {
			let lazy = d.create(Tag::Div);
			d.add_class(lazy, "lazy");
			let inside = d.create(Tag::Div);
			d.add_class(inside, "inside");
			d.append(lazy, inside);
			d.append(clip, lazy);
			lazy
		})
		.collect();
	d.append(c, item);
	d.set_mounted_items(c, 0, &[item]);
	d.take_flush_times();
	d.flush();
	assert_eq!(d.item_extent(c, 0).px, 60.0, "the clip holds the item's extent");
	assert!(!d.skips_contents(rows[0]), "what the clip shows lays out");
	assert!(d.skips_contents(rows[99]), "what lies far past it does not");
	let laid_out = d.take_flush_times().laid_out;
	assert!(
		laid_out < 2 * rows.len() as u64,
		"nor did it for a first measurement: {laid_out} boxes laid out"
	);
}

#[test]
fn intermediate_item_sizes_are_not_published_by_a_layout_batch() {
	// A host measures the natural 100px rows before fitting them to 40px.
	let (mut d, s, c) = scroller(".t{height:100px}");
	let mut rows = HashMap::default();
	d.sync_items(c, (0..400).map(|k| (k, 0)), |_, _| 40.0);
	d.flush();
	let fit = |d: &mut Document, rows: &HashMap<usize, NodeId>| {
		for &el in rows.values() {
			d.remove_class(el, "t");
			d.add_class(el, "r");
		}
	};
	for _ in 0..4 {
		d.begin_layout_batch();
		frames(&mut d, c, &mut rows, "t", 1);
		fit(&mut d, &rows);
		d.end_layout_batch();
	}
	d.flush();
	assert_eq!(d.scroll_size(s).h, 16_000.0);
	for pass in 0..2 {
		for step in 0..60 {
			let y = if pass == 0 {
				step * 200
			} else {
				12_000 - step * 200
			};
			let (row, at) = top_row(&d, s, c);
			let before = d.node(s).scroll[1];
			d.scroll_to(s, 0.0, y as f32, ScrollBehavior::Instant);
			d.flush();
			let moved = d.node(s).scroll[1] - before;
			for _ in 0..3 {
				d.begin_layout_batch();
				d.begin_layout_batch();
				frames(&mut d, c, &mut rows, "t", 1);
				d.end_layout_batch();
				assert_eq!(d.items_total(c), 16_000.0, "nested batch must not commit");
				assert_eq!(d.scroll_size(s).h, 16_000.0, "natural rows must not size the scroll range");
				fit(&mut d, &rows);
				d.end_layout_batch();
				assert_eq!(d.scroll_size(s).h, 16_000.0, "pass {pass}, step {step}");
			}
			d.flush();
			if moved.abs() < 300.0 {
				assert_eq!(shown_at(&d, s, row), at - moved, "pass {pass}, step {step}");
			}
		}
	}
}

/// Mounts `c`'s wanted items as `items` built by `build`, keeping mounted
/// ones, then mounts the wanted lines of each mounted item's nested
/// container (`lines`: by item, its line elements by index) as `.l` rows.
/// Items leaving are taken down children first, as apps releasing their
/// records do.
fn mount_nested(
	d: &mut Document,
	c: NodeId,
	items: &mut HashMap<usize, (NodeId, NodeId)>,
	lines: &mut HashMap<usize, HashMap<usize, NodeId>>,
	build: &dyn Fn(&mut Document) -> (NodeId, NodeId),
) {
	let wanted = d.wanted_items(c);
	items.retain(|&i, &mut (el, _)| {
		let keep = wanted.contains(&i);
		if !keep {
			for child in d.children(el).to_vec() {
				d.remove(child);
			}
			d.remove(el);
		}
		keep
	});
	lines.retain(|i, _| wanted.contains(i));
	let mut elements = Vec::new();
	let mut next = None;
	for i in wanted.clone().rev() {
		let (el, _) = *items.entry(i).or_insert_with(|| {
			let (el, nested) = build(d);
			d.insert_before(c, el, next);
			(el, nested)
		});
		elements.push(el);
		next = Some(el);
	}
	elements.reverse();
	d.set_mounted_items(c, wanted.start, &elements);
	d.flush();
	for (&i, &(_, nested)) in items.iter() {
		let rows = lines.entry(i).or_default();
		mount(d, nested, rows, "l");
	}
}

#[test]
fn an_item_mounted_again_lays_out_as_it_did() {
	// Each item: a `content-visibility: auto` box standing in at 10px that
	// lays out at 100px, and a nested list of 50 lines standing in at 10px
	// that lay out at 30px. Laid out once, an item mounted again keeps its
	// height even where its lazy parts are far from view.
	let (mut d, s, c) = scroller(
		".s{height:200px}.cv{content-visibility:auto;contain-intrinsic-height:auto \
		 10px}.cv>div{height:100px}.l{height:30px}",
	);
	d.sync_items(c, (0..60).map(|k| (k, 0)), |_, _| 50.0);
	d.flush();
	let build = |d: &mut Document| {
		let item = d.create(Tag::Div);
		for _ in 0..6 {
			let cv = d.create(Tag::Div);
			d.add_class(cv, "cv");
			let inner = d.create(Tag::Div);
			d.append(cv, inner);
			d.append(item, cv);
		}
		let nested = d.create(Tag::Div);
		d.append(item, nested);
		d.sync_items(nested, (0..50).map(|k| (k, 0)), |_, _| 10.0);
		(item, nested)
	};
	let mut items = HashMap::default();
	let mut lines = HashMap::default();
	let mut pass = |d: &mut Document, ys: &mut dyn Iterator<Item = f32>| {
		let mut totals = Vec::new();
		for y in ys {
			d.scroll_to(s, 0.0, y, ScrollBehavior::Instant);
			d.flush();
			for _ in 0..4 {
				mount_nested(d, c, &mut items, &mut lines, &build);
				totals.push(d.items_total(c));
			}
		}
		totals
	};
	// Down through every item, each of its parts laid out on the way.
	let end = 60.0 * 2100.0;
	pass(&mut d, &mut (0..=(end as usize)).step_by(300).map(|y| y as f32));
	let laid_out = d.items_total(c);
	assert_eq!(laid_out, 60.0 * (600.0 + 50.0 * 30.0), "every part measured");
	// Back up and down again: items mount again, parts far from view.
	let totals = pass(&mut d, &mut (0..=(end as usize)).rev().step_by(3000).map(|y| y as f32));
	assert!(totals.iter().all(|&t| t == laid_out), "{totals:?}");
}

#[test]
fn a_container_laid_out_before_it_turns_virtual_takes_its_extent() {
	let (mut d, s, c) = scroller("");
	d.flush();
	d.set_uniform_items(c, 100, 24.0);
	d.flush();
	assert_eq!(d.rect(c).h, 2400.0);
	assert!(d.max_scroll(s)[1] > 0.0, "the scroller reaches its items");
}

#[test]
fn uniform_items_past_the_extent_limit_scroll_monotonically() {
	let (mut d, s, c) = scroller(".u{height:24px}");
	let mut rows = HashMap::default();
	let len = 700_000;
	d.set_uniform_items(c, len, 24.0);
	d.flush();
	mount(&mut d, c, &mut rows, "u");
	assert_eq!(d.scroll_size(s).h, MAX_EXTENT);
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
		assert!(pads.vertical() <= MAX_EXTENT);
		// What shows is the window, wherever it maps.
		let shown = d.mounted_items(c).find(|&i| {
			let el = d.item_element(c, i).expect("mounted");
			shown_at(&d, s, el) + 24.0 > 0.0
		});
		let visible = d.visible_items(c);
		assert!(shown.is_some_and(|i| visible.contains(&i) && shown_at(&d, s, rows[&i]) <= 0.0));
		assert!(visible.len() <= 14, "the 300px viewport, not its lookahead: {visible:?}");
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

/// Counts both kinds of entering work; shows the bound index as row text.
fn budget_app(len: usize) -> (App, NodeId, NodeId, Rc<Cell<usize>>) {
	let (doc, s, c) = scroller(".q{height:20px}");
	let mut app = App { ui: Ui::new() };
	app.ui.doc = doc;
	app.ui.set_uniform_items(c, len, 20.0);
	app.ui.set_item_overscan(c, 2);
	app.ui.set_item_bind_budget(c, 4);
	let binds = Rc::new(Cell::new(0));
	let mounts = binds.clone();
	let rebinds = binds.clone();
	app.ui.set_rebinding_items(
		c,
		Items {
			mount:   Box::new(move |app: &mut App, i| {
				mounts.set(mounts.get() + 1);
				let el = app.ui.create(Tag::Div);
				app.ui.add_class(el, "q");
				let text = app.ui.create_text(&i.to_string());
				app.ui.append(el, text);
				el
			}),
			unmount: Box::new(|app, _, el| app.ui.remove(el)),
		},
		move |app, i, el| {
			rebinds.set(rebinds.get() + 1);
			let text = app.ui.children(el)[0];
			app.ui.set_text(text, &i.to_string());
			true
		},
	);
	(app, s, c, binds)
}

fn refresh(app: &mut App, host_ms: u32) {
	app.ui.set_refresh_time(f64::from(host_ms));
	app.ui.update(0.0); // frozen animation timeline
	run_callbacks(app);
}

fn check_bound_slots(doc: &Document, c: NodeId) {
	let mut previous = None;
	for &el in doc.children(c) {
		let i = doc
			.item_index(c, el)
			.expect("every child still owns a slot");
		assert!(previous.is_none_or(|p| p < i), "DOM order {previous:?} then {i}");
		assert_eq!(doc.item_element(c, i), Some(el));
		assert_eq!(doc.text_content(el), i.to_string());
		assert!((doc.offset_in(el, c)[1] - doc.item_top(c, i)).abs() <= 1.0, "row {i}");
		previous = Some(i);
	}
}

#[test]
fn a_large_mount_spends_one_band_per_refresh_and_publishes_full_page_demand() {
	let (mut app, s, c, binds) = budget_app(1000);
	refresh(&mut app, 0);
	let target = app.ui.wanted_items(c);
	assert_eq!(target.end, app.ui.visible_items(c).end + 2);
	assert_eq!(app.ui.mounted_items(c), 0..4);
	assert_eq!(binds.get(), 4);
	assert!(app.ui.item_frame_pending());
	assert!(app.ui.app_wake().is_none(), "progress uses display refresh, not an app timer");
	for _ in 0..3 {
		app.ui.flush_layout();
		refresh(&mut app, 0);
		assert_eq!(binds.get(), 4, "input, forced layout and display share a refresh");
	}
	for tick in 1..target.len().div_ceil(4) {
		let before = binds.get();
		refresh(&mut app, tick as u32);
		assert!(binds.get() - before <= 4);
		assert_eq!(app.ui.wanted_items(c), target);
		check_bound_slots(&app.ui, c);
	}
	assert_eq!(app.ui.mounted_items(c), target);
	assert!(!app.ui.items_pending(c));
	assert!(!app.ui.item_frame_pending());
	// Ordinary overlapping scrolls don't spend several refreshes when the
	// entering work fits in a band.
	app.ui.scroll_to(s, 0.0, 60.0, ScrollBehavior::Instant);
	refresh(&mut app, 10);
	assert_eq!(app.ui.mounted_items(c), app.ui.wanted_items(c));
}

#[test]
fn a_direct_driver_can_finish_a_mount_without_advancing_animation_time() {
	let (mut app, _, c, binds) = budget_app(1000);
	app.ui.update(0.0);
	assert!(run_callbacks(&mut app));
	let target = app.ui.wanted_items(c);
	for _ in 1..target.len().div_ceil(4) {
		let before = binds.get();
		run_callbacks(&mut app);
		assert_eq!(binds.get(), before);
		app.ui.update(0.0);
		run_callbacks(&mut app);
	}
	assert_eq!(app.ui.mounted_items(c), target);
	assert!(!app.ui.item_frame_pending());
}

#[test]
fn opposite_jumps_reclaim_parked_slots_without_relabeling_pins_or_focus() {
	let (mut app, s, c, binds) = budget_app(1000);
	for tick in 0..8 {
		refresh(&mut app, tick);
	}
	let pin = app.ui.item_element(c, 1).unwrap();
	let focus = app.ui.item_element(c, 2).unwrap();
	let parked = app.ui.item_element(c, 3).unwrap();
	app.ui.pin_item(c, Some(1));
	app.ui.set_attr(focus, "tabindex", "0");
	app.ui.focus(focus);
	app.ui.scroll_to(s, 0.0, 10_000.0, ScrollBehavior::Instant);
	refresh(&mut app, 8);
	let forward = app.ui.wanted_items(c);
	assert_eq!(app.ui.mounted_items(c), forward.end - 4..forward.end);
	assert_eq!(app.ui.item_element(c, 3), Some(parked));
	check_bound_slots(&app.ui, c);

	// Replace an unfinished forward jump by a backward one on the very
	// same refresh. It can reclaim existing rows but cannot bind any.
	let before = binds.get();
	app.ui.scroll_to(s, 0.0, 4000.0, ScrollBehavior::Instant);
	refresh(&mut app, 8);
	assert_eq!(binds.get(), before);
	let reverse = app.ui.wanted_items(c);
	refresh(&mut app, 9);
	assert_eq!(app.ui.mounted_items(c), reverse.start..reverse.start + 4);
	check_bound_slots(&app.ui, c);
	for (tick, index) in [(10, 800), (11, 350), (12, 700), (13, 0), (14, 600)] {
		let before = binds.get();
		app.ui
			.scroll_to(s, 0.0, (index * 20) as f32, ScrollBehavior::Instant);
		refresh(&mut app, tick);
		assert!(binds.get() - before <= 4);
		assert!(app.ui.children(c).len() <= app.ui.wanted_items(c).len() + 2);
		check_bound_slots(&app.ui, c);
	}
	for tick in 15..24 {
		refresh(&mut app, tick);
	}
	assert_eq!(app.ui.mounted_items(c), app.ui.wanted_items(c));
	assert_eq!(app.ui.children(c).len(), app.ui.wanted_items(c).len() + 2);
	assert_eq!(app.ui.item_element(c, 1), Some(pin));
	assert_eq!(app.ui.item_element(c, 2), Some(focus));
	assert_eq!(app.ui.focused(), Some(focus));
	assert!(!app.ui.items_pending(c));
	app.ui.pin_item(c, None);
	app.ui.blur();
	refresh(&mut app, 24);
	assert_eq!(app.ui.children(c).len(), app.ui.mounted_items(c).len());
}

#[test]
fn a_mapped_fill_survives_count_shrink_and_container_removal() {
	let (mut app, s, c, _) = budget_app(1_000_000);
	for tick in 0..8 {
		refresh(&mut app, tick);
	}
	app.ui
		.scroll_to(s, 0.0, MAX_EXTENT / 2.0, ScrollBehavior::Instant);
	refresh(&mut app, 8);
	check_bound_slots(&app.ui, c);
	app.ui.set_uniform_items(c, 7, 20.0);
	for tick in 8..12 {
		refresh(&mut app, tick);
	}
	assert_eq!(app.ui.mounted_items(c), 0..7);
	check_bound_slots(&app.ui, c);
	app.ui.set_uniform_items(c, 1000, 20.0);
	refresh(&mut app, 12);
	assert!(app.ui.items_pending(c));
	app.ui.remove(c);
	assert!(!app.ui.item_frame_pending());
	refresh(&mut app, 13);
	assert!(!app.ui.items_pending(c));
}

#[test]
fn closure_items_settle_in_run_callbacks() {
	let (mut app, s, c) = closure_app(1000);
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

#[test]
fn reveal_item_within_leaves_the_scrollers_around_its_root() {
	let (mut d, s, root) = scroller(".s{overflow:hidden}");
	let c = d.create(Tag::Div);
	d.append(root, c);
	d.set_uniform_items(c, 100, 40.0);
	d.flush();
	assert!(
		!d.reveal_item_within(c, 50, root, ScrollBlock::Start),
		"no scroller inside the root: left to the host"
	);
	assert_eq!(d.node(s).scroll[1], 0.0, "nothing moves");
	assert!(d.reveal_item_within(c, 50, s, ScrollBlock::Start), "the root scrolls itself");
	assert_eq!(d.node(s).scroll[1], 2000.0);
	d.scroll_to(s, 0.0, 0.0, ScrollBehavior::Instant);
	d.reveal_item(c, 50, ScrollBlock::Start);
	assert_eq!(d.node(s).scroll[1], 2000.0, "unbounded, the box around the root moves");
}

#[test]
fn absolute_children_use_the_virtual_containers_final_size() {
	for display in ["block", "flex", "grid"] {
		for (height, expected) in [("auto", 4000.0), ("300px", 300.0)] {
			let (mut d, _, c) = scroller(&format!(
				".v{{position:relative;display:{display};flex-direction:column;height:{height}}}.\
				 overlay{{position:absolute;left:0;bottom:10%;width:20px;height:25%}}"
			));
			d.add_class(c, "v");
			d.sync_items(c, (0..100).map(|key| (key, 0)), |_, _| 40.0);
			let row = d.create(Tag::Div);
			d.add_class(row, "r");
			d.append(c, row);
			let overlay = d.create(Tag::Div);
			d.add_class(overlay, "overlay");
			d.append(c, overlay);
			d.set_mounted_items(c, 0, &[row]);
			d.flush();

			assert_eq!(d.box_size(c).h, expected, "{display}, height:{height}");
			assert!(
				(d.box_size(overlay).h - expected * 0.25).abs() < 1.0 / 64.0,
				"{display}, height:{height}: percentage height uses the canonical container"
			);
			assert!(
				(d.offset_in(overlay, c)[1] - expected * 0.65).abs() < 1.0 / 64.0,
				"{display}, height:{height}: bottom inset uses the canonical container"
			);
		}
	}
}

#[test]
fn percentage_padding_matches_virtual_slots_and_reveal_positions() {
	let (mut d, s, c) = scroller(".s{width:200px;scroll-padding-top:7px}.v{padding-top:10%}");
	d.add_class(c, "v");
	d.set_uniform_items(c, 100, 40.0);
	let row = d.create(Tag::Div);
	d.add_class(row, "r");
	d.append(c, row);
	d.set_mounted_items(c, 5, &[row]);
	d.flush();

	assert_eq!(
		d.node(c).layout.padding.top,
		20.0,
		"scroller {:?}, container {:?}, canonical origin {}",
		d.box_size(s),
		d.box_size(c),
		d.item_top(c, 0)
	);
	assert_eq!(d.item_top(c, 0), 20.0);
	assert_eq!(d.item_top(c, 5), 220.0);
	assert_eq!(d.offset_in(row, c)[1], d.item_top(c, 5));
	d.reveal_item(c, 5, ScrollBlock::Start);
	assert_eq!(d.node(s).scroll[1], 213.0, "canonical target minus scroll padding");
	assert_eq!(shown_at(&d, s, row), 7.0, "item reveal honors resolved CSS and scroll padding");
}

#[test]
fn a_document_selection_across_widget_owned_rows_leaves_the_window_alone() {
	let (mut d, scroll, rows) = scroller(".r{height:40px}");
	let body = d.body();
	let before = d.create_text("before");
	d.insert_before(body, before, Some(scroll));
	let after = d.append_text(body, "after");
	d.set_uniform_items(rows, 1_000_000, 40.0);
	d.set_item_selection(rows, ItemSelection::Widget);
	d.flush();
	let visible = d.wanted_items(rows);
	assert!(visible.contains(&0) && visible.len() < 100);
	set_selection(
		&mut d,
		Some(Selection { anchor: TextPos::new(before, 0), focus: TextPos::new(after, 5) }),
	);
	d.flush();
	assert_eq!(d.wanted_items(rows), visible);
	assert!(d.held_items(rows).is_empty());
	assert!(d.missing_item_texts(rows).is_empty());
	assert!(selection_text(&d).contains("after"));
}

/// A copied container keeps only the items holding the selection's ends
/// mounted; the app supplies the text of the covered items between them and
/// copying joins it, a blank line around each inserted text.
#[test]
fn a_copied_container_mounts_only_its_selection_ends_and_copies_the_rest() {
	let (mut d, _s, c) = scroller(".r{height:40px}");
	d.set_uniform_items(c, 200, 40.0);
	d.set_item_selection(c, ItemSelection::Stored);
	d.flush();
	let wanted = d.wanted_items(c);
	assert!(wanted.contains(&3), "{wanted:?}");
	let mut elements = Vec::new();
	for i in wanted.clone() {
		let el = d.create(Tag::Div);
		d.add_class(el, "r");
		d.append_text(el, &format!("row {i}"));
		d.insert_before(c, el, None);
		elements.push(el);
	}
	let end_el = d.create(Tag::Div);
	d.add_class(end_el, "r");
	d.append_text(end_el, "row 150");
	d.insert_before(c, end_el, None);
	d.set_mounted_items_held(c, wanted.start, &elements, &[(150, end_el)]);
	d.flush();
	let start_text = d.children(d.item_element(c, 3).expect("item 3"))[0];
	let end_text = d.children(end_el)[0];
	let len = d.text_content(end_text).len();
	set_selection(
		&mut d,
		Some(Selection { anchor: TextPos::new(start_text, 0), focus: TextPos::new(end_text, len) }),
	);
	d.flush();

	assert!(d.wanted_items(c).end < 100, "the whole covered range stays unwanted");
	assert_eq!(d.held_items(c).as_slice(), [150usize].as_slice());
	assert_eq!(d.children(c).len(), d.mounted_items(c).len() + 1, "the window plus the held end");
	assert!(d.item_element(c, 100).is_none(), "nothing from the covered middle mounts");
	let missing = d.missing_item_texts(c);
	assert!(missing.contains(&100), "{missing:?}");
	for &i in &missing {
		d.set_item_text(c, i, Rc::from(format!("row {i}")), false);
	}
	assert!(d.missing_item_texts(c).is_empty());
	assert!(!d.items_pending(c), "everything mounted and supplied");

	// Plain items join with a line break, mounted or inserted alike.
	let expected = (3..151)
		.map(|i| format!("row {i}"))
		.collect::<Vec<_>>()
		.join("\n");
	assert_eq!(selection_text(&d), expected);
}

/// With the default selection policy, a selection still wants (and mounts)
/// every item it covers, as before.
#[test]
fn an_uncopied_container_still_mounts_the_whole_covered_range() {
	let (mut d, _s, c) = scroller(".r{height:40px}");
	d.set_uniform_items(c, 200, 40.0);
	d.flush();
	let wanted = d.wanted_items(c);
	let mut elements = Vec::new();
	for i in wanted.clone() {
		let el = d.create(Tag::Div);
		d.add_class(el, "r");
		d.append_text(el, &format!("row {i}"));
		d.insert_before(c, el, None);
		elements.push(el);
	}
	let end_el = d.create(Tag::Div);
	d.add_class(end_el, "r");
	d.append_text(end_el, "row 150");
	d.insert_before(c, end_el, None);
	d.set_mounted_items_held(c, wanted.start, &elements, &[(150, end_el)]);
	d.flush();
	let start_text = d.children(d.item_element(c, 3).expect("item 3"))[0];
	let end_text = d.children(end_el)[0];
	let len = d.text_content(end_text).len();
	set_selection(
		&mut d,
		Some(Selection { anchor: TextPos::new(start_text, 0), focus: TextPos::new(end_text, len) }),
	);
	d.flush();

	let w = d.wanted_items(c);
	assert!(w.start <= 3 && w.end >= 151, "the whole covered range is wanted: {w:?}");
	assert!(d.held_items(c).is_empty(), "no held ends without copying");
	assert!(d.missing_item_texts(c).is_empty());
}

/// A restamped copied item's stored text no longer matches, so it is missing
/// again until the app supplies it anew.
#[test]
fn a_restamped_copied_item_loses_its_stored_text() {
	let (mut d, _s, c) = scroller(".r{height:40px}");
	d.sync_items(c, (0..200).map(|k| (k, 1)), |_, _| 40.0);
	d.set_item_selection(c, ItemSelection::Stored);
	d.flush();
	let wanted = d.wanted_items(c);
	let mut elements = Vec::new();
	for i in wanted.clone() {
		let el = d.create(Tag::Div);
		d.add_class(el, "r");
		d.append_text(el, &format!("row {i}"));
		d.insert_before(c, el, None);
		elements.push(el);
	}
	let end_el = d.create(Tag::Div);
	d.add_class(end_el, "r");
	d.append_text(end_el, "row 150");
	d.insert_before(c, end_el, None);
	d.set_mounted_items_held(c, wanted.start, &elements, &[(150, end_el)]);
	d.flush();
	let start_text = d.children(d.item_element(c, 0).expect("item 0"))[0];
	let end_text = d.children(end_el)[0];
	let len = d.text_content(end_text).len();
	set_selection(
		&mut d,
		Some(Selection { anchor: TextPos::new(start_text, 0), focus: TextPos::new(end_text, len) }),
	);
	d.flush();

	let missing = d.missing_item_texts(c);
	assert!(!missing.is_empty(), "{missing:?}");
	for &i in &missing {
		d.set_item_text(c, i, Rc::from(format!("row {i}")), false);
	}
	assert!(d.missing_item_texts(c).is_empty(), "all supplied");
	d.restamp_item(c, 100, 2, || 40.0);
	assert!(d.missing_item_texts(c).contains(&100), "the restamped item is missing again");
	d.set_item_text(c, 100, Rc::from("row 100 again"), false);
	assert!(!d.missing_item_texts(c).contains(&100));
}

/// A stored text marked `spaced` copies with a blank line around it, as an
/// element copying its source does; an unspaced one joins with a line break.
#[test]
fn a_spaced_stored_item_copies_with_blank_lines_around_it() {
	let (mut d, _s, c) = scroller(".r{height:40px}");
	d.set_uniform_items(c, 4, 40.0);
	d.set_item_selection(c, ItemSelection::Stored);
	d.flush();
	// Only items 0 and 3 are mounted, 3 for the selection's end.
	let first = d.create(Tag::Div);
	d.add_class(first, "r");
	d.append_text(first, "row 0");
	d.insert_before(c, first, None);
	let last = d.create(Tag::Div);
	d.add_class(last, "r");
	d.append_text(last, "row 3");
	d.insert_before(c, last, None);
	d.set_mounted_items_held(c, 0, &[first], &[(3, last)]);
	d.flush();
	let start_text = d.children(first)[0];
	let end_text = d.children(last)[0];
	let len = d.text_content(end_text).len();
	set_selection(
		&mut d,
		Some(Selection { anchor: TextPos::new(start_text, 0), focus: TextPos::new(end_text, len) }),
	);
	d.flush();
	let missing = d.missing_item_texts(c);
	assert_eq!(missing, vec![1, 2], "the covered items between the ends");
	d.set_item_text(c, 1, Rc::from("row 1"), false);
	d.set_item_text(c, 2, Rc::from("row 2"), true);
	assert_eq!(selection_text(&d), "row 0\nrow 1\n\nrow 2\n\nrow 3");
}
