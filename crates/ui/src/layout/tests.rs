//! Layout tests over styled documents.

use crate::{Document, NodeId, Tag};

/// A document with `css` registered, `html,body` margin-free.
fn doc(css: &str) -> Document {
	let mut doc = Document::new();
	let errors = doc.add_sheet("base.css", "html,body{margin:0} *{box-sizing:border-box}", 0);
	assert!(errors.is_empty(), "{errors:?}");
	let errors = doc.add_sheet("test.css", css, 100);
	assert!(errors.is_empty(), "{errors:?}");
	doc
}

/// Appends a `tag` with `class` to `parent`.
fn el(doc: &mut Document, parent: NodeId, tag: Tag, class: &str) -> NodeId {
	let node = doc.create(tag);
	if !class.is_empty() {
		for c in class.split(' ') {
			doc.add_class(node, c);
		}
	}
	doc.append(parent, node);
	node
}

/// `[x, y, w, h]` of a node relative to the body.
fn rect(doc: &Document, node: NodeId) -> [f32; 4] {
	let [x, y] = doc.offset_in(node, doc.body());
	let [w, h] = doc.box_size(node);
	[x, y, w, h]
}

#[test]
fn block_margins_collapse() {
	let mut d = doc(".a{height:10px;margin:0 0 20px}.b{height:10px;margin:30px 0 0}");
	let body = d.body();
	let a = el(&mut d, body, Tag::Div, "a");
	let b = el(&mut d, body, Tag::Div, "b");
	d.flush();
	assert_eq!(rect(&d, a)[1], 0.0);
	assert_eq!(rect(&d, b)[1], 40.0, "30px wins over 20px");
	assert_eq!(rect(&d, a)[2], 800.0, "blocks stretch to the viewport");
}

#[test]
fn flex_row_gap_grow_and_ellipsis() {
	let mut d = doc(
		".row{display:flex;gap:8px;width:200px;white-space:nowrap}.i{width:20px;height:10px;flex:\
		 none}.lbl{flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis}",
	);
	let body = d.body();
	let row = el(&mut d, body, Tag::Div, "row");
	el(&mut d, row, Tag::Div, "i");
	let lbl = el(&mut d, row, Tag::Span, "lbl");
	d.append_text(lbl, "a very long label that cannot possibly fit into the remaining space");
	d.flush();
	let [x, _, w, _] = rect(&d, lbl);
	assert_eq!(x, 28.0);
	assert_eq!(w, 172.0, "min-width:0 lets the item shrink below its content");
	let ifc = d
		.node(lbl)
		.layout
		.inline
		.as_ref()
		.expect("label is an IFC root");
	assert_eq!(ifc.paragraph.lines.len(), 1);
	assert!(ifc.paragraph.lines[0].width <= 172.0 + 0.01, "truncated to the box");
	assert!(ifc.paragraph.max_content > 172.0);
}

#[test]
fn grid_auto_then_fr() {
	let mut d =
		doc(".g{display:grid;grid-template-columns:auto 1fr;width:300px}.k{width:50px;height:10px}");
	let body = d.body();
	let g = el(&mut d, body, Tag::Div, "g");
	let k = el(&mut d, g, Tag::Div, "k");
	let v = el(&mut d, g, Tag::Div, "");
	d.flush();
	assert_eq!(rect(&d, k)[2], 50.0);
	assert_eq!(rect(&d, v)[0], 50.0);
	assert_eq!(rect(&d, v)[2], 250.0);
}

#[test]
fn zero_fr_rows_collapse_accordion() {
	let mut d = doc(
		".acc{display:grid;grid-template-rows:0fr}.acc>div{overflow:hidden;min-height:0}.\
		 inner{height:100px}",
	);
	let body = d.body();
	let acc = el(&mut d, body, Tag::Div, "acc");
	let wrap = el(&mut d, acc, Tag::Div, "");
	el(&mut d, wrap, Tag::Div, "inner");
	d.flush();
	assert_eq!(rect(&d, acc)[3], 0.0);
	assert_eq!(rect(&d, wrap)[3], 0.0);
	assert_eq!(d.scroll_size(wrap)[1], 100.0);
	d.add_class(acc, "open");
	d.add_sheet("open.css", ".acc.open{grid-template-rows:1fr}", 200);
	d.flush();
	assert_eq!(rect(&d, acc)[3], 100.0);
}

#[test]
fn absolute_inset_zero_fills_parent() {
	let mut d = doc(
		".p{position:relative;width:100px;height:50px;margin:10px;border:2px solid \
		 red}.c{position:absolute;inset:0}",
	);
	let body = d.body();
	let p = el(&mut d, body, Tag::Div, "p");
	let c = el(&mut d, p, Tag::Div, "c");
	d.flush();
	let l = &d.node(c).layout;
	assert_eq!([l.x, l.y, l.width, l.height], [2.0, 2.0, 96.0, 46.0], "padding box of the parent");
}

#[test]
fn fixed_topbar_is_viewport_relative() {
	let mut d = doc(".w{margin:40px;padding:10px}.t{position:fixed;inset:0 0 auto 0;height:56px}");
	let body = d.body();
	let w = el(&mut d, body, Tag::Div, "w");
	let t = el(&mut d, w, Tag::Div, "t");
	d.flush();
	assert_eq!(super::layout_parent(&d, t), Some(d.root()));
	let l = &d.node(t).layout;
	assert_eq!([l.x, l.y, l.width, l.height], [0.0, 0.0, 800.0, 56.0]);
}

#[test]
fn ifc_wraps_and_chip_spacer_widens_line() {
	let mut d =
		doc(".p{width:100px;font-size:14px}.q{white-space:nowrap}.chip code{padding:1px 5px}");
	let body = d.body();
	let p = el(&mut d, body, Tag::P, "p");
	d.append_text(p, "several words that must wrap onto more than one line here");
	let plain = el(&mut d, body, Tag::Div, "q");
	d.append_text(plain, "ab");
	let code = el(&mut d, plain, Tag::Code, "");
	d.append_text(code, "cd");
	let chip = el(&mut d, body, Tag::Div, "q chip");
	d.append_text(chip, "ab");
	let code2 = el(&mut d, chip, Tag::Code, "");
	d.append_text(code2, "cd");
	d.flush();
	let ifc = d.node(p).layout.inline.as_ref().expect("p is an IFC root");
	assert!(ifc.paragraph.lines.len() > 1);
	assert!(ifc.paragraph.lines.iter().all(|l| l.width <= 100.01));
	assert!(rect(&d, p)[3] >= ifc.paragraph.height);
	let w0 = d
		.node(plain)
		.layout
		.inline
		.as_ref()
		.unwrap()
		.paragraph
		.lines[0]
		.width;
	let w1 = d.node(chip).layout.inline.as_ref().unwrap().paragraph.lines[0].width;
	assert!((w1 - w0 - 10.0).abs() < 0.05, "{w0} {w1}");
	let (owner, ifc) = super::inline_layout(&d, code2).expect("code is inline");
	assert_eq!(owner, chip);
	let frags = ifc.span_rects(code2);
	assert_eq!(frags.len(), 1);
	assert!(!d.node(code2).layout.has_box);
}

#[test]
fn table_sizes_three_columns() {
	let mut d = doc("table{width:300px;border-collapse:collapse}td{padding:4px}");
	let body = d.body();
	let table = el(&mut d, body, Tag::Table, "");
	let tbody = el(&mut d, table, Tag::Tbody, "");
	let mut rows = Vec::new();
	for texts in [["a", "bbbbbbbb", "c"], ["dd", "e", "ffff"]] {
		let tr = el(&mut d, tbody, Tag::Tr, "");
		let mut cells = Vec::new();
		for t in texts {
			let td = el(&mut d, tr, Tag::Td, "");
			d.append_text(td, t);
			cells.push(td);
		}
		rows.push(cells);
	}
	d.flush();
	assert_eq!(rect(&d, table)[2], 300.0);
	let xs: Vec<[f32; 4]> = rows[0].iter().map(|&c| rect(&d, c)).collect();
	let total: f32 = xs.iter().map(|r| r[2]).sum();
	assert!((total - 300.0).abs() < 0.05, "{xs:?}");
	assert!(xs[0][0] < xs[1][0] && xs[1][0] < xs[2][0]);
	assert!(xs[1][2] > xs[0][2], "wider content gets a wider column");
	for (a, b) in rows[0].iter().zip(&rows[1]) {
		assert_eq!(rect(&d, *a)[0], rect(&d, *b)[0]);
		assert_eq!(rect(&d, *a)[2], rect(&d, *b)[2]);
	}
	assert!(rect(&d, rows[1][0])[1] > rect(&d, rows[0][0])[1]);
}

#[test]
fn input_placeholder_has_line_height() {
	let mut d = doc("input{font-size:15px;line-height:20px;padding:0;border:0;width:200px}");
	let body = d.body();
	let input = el(&mut d, body, Tag::Input, "");
	d.set_attr(input, "placeholder", "Search");
	d.flush();
	let l = &d.node(input).layout;
	assert_eq!(l.width, 200.0);
	assert_eq!(l.height, 20.0);
	let ifc = l.inline.as_ref().expect("input paragraph");
	assert_eq!(ifc.spans, vec![input]);
	assert!(ifc.paragraph.width > 0.0, "placeholder text is shaped");
}

#[test]
fn textarea_is_two_lines_tall_and_shows_its_placeholder_wrapped() {
	let mut d = doc(
		"textarea{font-size:15px;line-height:20px;padding:3px;border:1px \
		 solid;box-sizing:content-box;width:60px}",
	);
	let body = d.body();
	let area = el(&mut d, body, Tag::Textarea, "");
	d.set_attr(area, "placeholder", "Describe the change");
	d.flush();
	let l = &d.node(area).layout;
	assert_eq!([l.width, l.height], [68.0, 48.0], "two 20px lines plus padding and border");
	let ifc = l.inline.as_ref().expect("textarea paragraph");
	assert_eq!(ifc.origin, [4.0, 4.0], "text starts at the content-box top");
	assert!(ifc.paragraph.lines.len() > 1, "the placeholder wraps at 60px");

	d.set_input_value(area, "x");
	d.flush();
	let para = &d.node(area).layout.inline.as_ref().unwrap().paragraph;
	assert_eq!(para.lines.len(), 1, "the value replaces the placeholder");
}

#[test]
fn textarea_wraps_its_value_and_scrolls_the_overflow() {
	let mut d =
		doc("textarea{font-size:15px;line-height:20px;padding:0;border:0;width:50px;height:50px}");
	let body = d.body();
	let area = el(&mut d, body, Tag::Textarea, "");
	// A soft-wrapped line, an explicit break, an empty last line.
	d.set_input_value(area, "aaaa bbbb\ncc\n");
	d.flush();
	let l = &d.node(area).layout;
	assert_eq!([l.width, l.height], [50.0, 50.0], "CSS sizes the box, not the content");
	let para = &l.inline.as_ref().expect("textarea paragraph").paragraph;
	let tops: Vec<f32> = para.lines.iter().map(|line| line.y).collect();
	assert_eq!(tops, [0.0, 20.0, 40.0, 60.0]);
	assert_eq!(para.caret(0, 13), (0.0, 60.0, 20.0), "the caret after the final break");
	assert_eq!(d.scroll_size(area), [50.0, 80.0]);
	assert_eq!(d.max_scroll(area), [0.0, 30.0]);

	d.set_scroll(area, 0.0, 30.0);
	d.set_input_value(area, "short");
	d.flush();
	assert_eq!(d.node(area).scroll, [0.0, 0.0], "the offset is clamped when content shrinks");
}

#[test]
fn auto_margins_center_with_max_width() {
	let mut d = doc(".doc{max-width:400px;margin:0 auto;height:10px}");
	let body = d.body();
	let doc_el = el(&mut d, body, Tag::Div, "doc");
	d.flush();
	assert_eq!(rect(&d, doc_el), [200.0, 0.0, 400.0, 10.0]);
	d.set_viewport(300.0, 600.0, 1.0);
	d.flush();
	assert_eq!(rect(&d, doc_el), [0.0, 0.0, 300.0, 10.0]);
}

#[test]
fn button_content_is_centered_vertically() {
	let mut d = doc(
		"button{height:26px;padding:0 12px;border:0;font-size:13px;line-height:16px}.f{display:flex}",
	);
	let body = d.body();
	let block = el(&mut d, body, Tag::Button, "");
	d.append_text(block, "Canvas");
	let flex = el(&mut d, body, Tag::Button, "f");
	d.append_text(flex, "Review");
	d.flush();
	assert_eq!(d.box_size(block)[1], 26.0);
	let ifc = d.node(block).layout.inline.as_ref().expect("button label");
	assert_eq!(ifc.paragraph.height, 16.0);
	assert_eq!(ifc.origin[1], 5.0, "(26 - 16) / 2");
	let flex_ifc = &d.node(flex).layout.anonymous[0];
	assert_eq!(flex_ifc.origin[1], 0.0, "flex buttons keep their own alignment");
}

#[test]
fn replaced_height_follows_ratio_under_max_width() {
	let mut d =
		doc(".fig{width:600px}.fig svg{display:block;max-width:100%;height:auto}.w{width:100px}");
	let body = d.body();
	let fig = el(&mut d, body, Tag::Div, "fig");
	let svg = el(&mut d, fig, Tag::Svg, "");
	d.set_intrinsic(svg, Some([726.17, 241.45]));
	let fixed = el(&mut d, fig, Tag::Svg, "w");
	d.set_intrinsic(fixed, Some([200.0, 50.0]));
	d.flush();
	let [w, h] = d.box_size(svg);
	assert_eq!(w, 600.0);
	assert!((h - 600.0 * 241.45 / 726.17).abs() < 0.02, "{h}");
	assert_eq!(d.box_size(fixed), [100.0, 25.0], "auto height follows a CSS width");
}

#[test]
fn disc_marker_is_a_blink_symbol() {
	let mut d = doc("ul{padding-left:22px;font-size:15.5px}li{padding-left:3px}");
	let body = d.body();
	let ul = el(&mut d, body, Tag::Ul, "");
	let li = el(&mut d, ul, Tag::Li, "");
	d.append_text(li, "item");
	d.flush();
	let marker = d.children(li)[0];
	let style = crate::style::text_style(&d.node(marker).style.computed);
	let ascent = d.fonts.metrics(&style).ascent as i32;
	let l = &d.node(marker).layout;
	let symbol = l.symbol.expect("disc marker is a symbol");
	assert_eq!(symbol.shape, super::SymbolShape::Disc);
	assert!(l.inline.is_none());
	let bullet = (ascent * 2 / 3 + 1) / 2;
	assert_eq!(symbol.rect[2], bullet as f32);
	assert_eq!(l.x, -((ascent * 2 / 3 + 8) as f32), "offset + 7 + 1 left of the padding box");
	let ifc = d.node(li).layout.inline.as_ref().unwrap();
	let baseline = ifc.origin[1] + ifc.paragraph.lines[0].baseline;
	assert_eq!(l.y, baseline - ascent as f32);
}

#[test]
fn atomic_inline_boxes_align_on_their_baselines() {
	let mut d = doc(
		".p{font-size:14px;line-height:20px}.k{display:inline-flex;align-items:center;height:20px;\
		 padding:0 4px;font-size:11px}.b{display:inline-block;height:12px;width:12px;overflow:\
		 hidden}",
	);
	let body = d.body();
	let p = el(&mut d, body, Tag::Div, "p");
	d.append_text(p, "Press ");
	let kbd = el(&mut d, p, Tag::Span, "k");
	d.append_text(kbd, "K");
	d.append_text(p, " now ");
	let clip = el(&mut d, p, Tag::Span, "b");
	d.append_text(clip, "x");
	d.flush();
	let ifc = d.node(p).layout.inline.as_ref().expect("p is an IFC root");
	let baseline = ifc.origin[1] + ifc.paragraph.lines[0].baseline;
	let k = &d.node(kbd).layout;
	let inner = &k.anonymous[0];
	let kbd_baseline = k.y + inner.origin[1] + inner.paragraph.lines[0].baseline;
	assert!(
		(kbd_baseline - baseline).abs() < 0.02,
		"inline-flex sits on its text baseline: {kbd_baseline} vs {baseline}"
	);
	let c = &d.node(clip).layout;
	assert!(
		(c.y + c.height - baseline).abs() < 0.02,
		"overflow:hidden inline-block sits on its bottom edge"
	);
}

#[test]
fn scroll_height_counts_block_end_margins_and_empty_boxes() {
	let mut d =
		doc(".s{height:100px;overflow-y:auto;padding:4px 0 78px}.t{height:200px;margin:10px 0}");
	let body = d.body();
	let s = el(&mut d, body, Tag::Div, "s");
	let flow = el(&mut d, s, Tag::Div, "");
	el(&mut d, flow, Tag::Div, "t");
	d.flush();
	// 4 padding + 10 margin + 200 + 10 collapsed end margin + 78 padding.
	assert_eq!(d.scroll_size(s)[1], 302.0);
	el(&mut d, s, Tag::Div, "");
	d.flush();
	assert_eq!(d.scroll_size(s)[1], 302.0, "an empty trailing box sits after the collapsed margin");
}

#[test]
fn fr_accordion_groups_do_not_shrink_in_scrolling_column() {
	let mut d = doc(
		".side{display:flex;flex-direction:column;gap:14px;overflow:auto;height:200px}.\
		 group{display:flex;flex-direction:column}.head{height:28px}.items{display:grid;\
		 grid-template-rows:1fr}.items>div{overflow:hidden;display:flex;flex-direction:column;gap:\
		 1px}.row{height:32px;flex:none}",
	);
	let body = d.body();
	let side = el(&mut d, body, Tag::Div, "side");
	let mut groups = Vec::new();
	for _ in 0..3 {
		let group = el(&mut d, side, Tag::Div, "group");
		let head = el(&mut d, group, Tag::Div, "head");
		let items = el(&mut d, group, Tag::Div, "items");
		let inner = el(&mut d, items, Tag::Div, "");
		for _ in 0..4 {
			el(&mut d, inner, Tag::Div, "row");
		}
		groups.push((group, head));
	}
	d.flush();
	for (i, &(group, head)) in groups.iter().enumerate() {
		assert_eq!(d.box_size(head)[1], 28.0);
		assert_eq!(d.box_size(group)[1], 159.0, "28 + 4×32 + 3×1");
		assert_eq!(d.node(group).layout.y, i as f32 * (159.0 + 14.0));
	}
	assert_eq!(d.scroll_size(side)[1], 3.0 * 159.0 + 2.0 * 14.0);
}

#[test]
fn stretched_item_is_never_narrower_than_its_padding() {
	let mut d = doc(
		".g{display:grid;grid-template-columns:minmax(0,1fr) \
		 0px;width:300px}.src{display:flex;flex-direction:column;min-width:0;overflow:hidden;margin:\
		 0 10px 10px 0}.head{display:flex;align-items:center;height:38px;padding:0 \
		 16px;flex:none;white-space:nowrap}.src pre{flex:1;margin:0;overflow:auto}",
	);
	let body = d.body();
	let g = el(&mut d, body, Tag::Div, "g");
	el(&mut d, g, Tag::Div, "");
	let src = el(&mut d, g, Tag::Div, "src");
	let head = el(&mut d, src, Tag::Div, "head");
	let name = el(&mut d, head, Tag::Span, "");
	d.append_text(name, "diagram-source.mmd");
	let pre = el(&mut d, src, Tag::Pre, "");
	d.append_text(pre, "flowchart LR\n  a --> b");
	d.flush();
	assert_eq!(d.box_size(src)[0], 0.0);
	assert_eq!(d.box_size(head), [32.0, 38.0], "content box floors at 0");
}

#[test]
fn absolute_without_positioned_ancestor_uses_initial_containing_block() {
	let mut d = doc(
		".w{margin:30px}.cv{position:absolute;inset:0}.half{position:absolute;left:10px;top:20px;\
		 width:50%;height:25%}",
	);
	let body = d.body();
	let w = el(&mut d, body, Tag::Div, "w");
	let cv = el(&mut d, w, Tag::Div, "cv");
	let half = el(&mut d, body, Tag::Div, "half");
	d.flush();
	assert_eq!(d.box_size(body)[1], 0.0, "body has auto height and no in-flow content");
	for (node, expected) in [(cv, [0.0, 0.0, 800.0, 600.0]), (half, [10.0, 20.0, 400.0, 150.0])] {
		assert_eq!(super::layout_parent(&d, node), Some(d.root()));
		let l = &d.node(node).layout;
		assert_eq!([l.x, l.y, l.width, l.height], expected);
	}
}

#[test]
fn absolute_inside_a_static_wrapper_uses_the_nearest_positioned_ancestor() {
	// Tern's edge tab bar: the `+` sits in a padded flex wrapper of a fixed bar.
	let mut d = doc(
		".bar{position:fixed;top:0;left:0;right:0;height:40px;border:2px solid red}.in{display:flex;\
		 margin:5px;padding:0 84px}.add{position:absolute;top:6px;right:8px;width:28px;height:28px}",
	);
	let body = d.body();
	let bar = el(&mut d, body, Tag::Div, "bar");
	let inner = el(&mut d, bar, Tag::Div, "in");
	let add = el(&mut d, inner, Tag::Div, "add");
	d.flush();
	assert_eq!(super::layout_parent(&d, add), Some(bar));
	let l = &d.node(add).layout;
	// The bar's padding box: 796px wide from its 2px border, not the wrapper.
	assert_eq!([l.x, l.y, l.width, l.height], [762.0, 8.0, 28.0, 28.0]);
	assert_eq!(rect(&d, add), [762.0, 8.0, 28.0, 28.0]);
}

#[test]
fn centered_anonymous_grid_item_aligns_text_in_its_own_width() {
	// Reel's `kbd`: bare text in an `inline-grid` with `place-items: center`,
	// inheriting `text-align: center` from a button.
	let mut d = doc(
		".b{text-align:center}.k{display:inline-grid;place-items:center;min-width:40px;height:20px;\
		 border:1px solid;font:12px sans-serif}",
	);
	let body = d.body();
	let b = el(&mut d, body, Tag::Div, "b");
	let k = el(&mut d, b, Tag::Kbd, "k");
	d.append_text(k, "A");
	d.flush();
	let text = d.node(k).children[0];
	let [kx, _, kw, _] = rect(&d, k);
	let r = d.rect(text);
	let center = r.x + r.w / 2.0;
	assert!((center - (kx + kw / 2.0)).abs() < 0.1, "text centered: {r:?} in {kx}+{kw}");
}

#[test]
fn sticky_insets_do_not_offset_layout() {
	let mut d = doc(".s{position:sticky;top:30px;left:5px;height:10px}");
	let body = d.body();
	let s = el(&mut d, body, Tag::Div, "s");
	d.flush();
	assert_eq!(rect(&d, s)[..2], [0.0, 0.0], "sticky is not relatively positioned");
}
