#![allow(
	clippy::cast_possible_truncation,
	clippy::float_cmp,
	clippy::literal_string_with_formatting_args,
	reason = "tests round colors to channels, compare exact px values and embed CSS blocks"
)]

use std::rc::Rc;

use super::{ComputedStyle, font_smoothing, paragraph_style, restyle, text_style};
use crate::{
	Document, ElementState, NodeId, NodeKind, Tag,
	css::{Color, Keyword, Length, Property, PseudoElement, Value},
	text,
};

/// A document with one author sheet (asserting it parses cleanly).
fn doc_with(css: &str) -> Document {
	let mut doc = Document::new();
	let errors = doc.add_sheet("test.css", css, 0);
	assert!(errors.is_empty(), "{errors:?}");
	doc
}

/// Appends an element with classes to `parent`.
fn el(doc: &mut Document, parent: NodeId, tag: Tag, classes: &str) -> NodeId {
	let node = doc.create(tag);
	for class in classes.split_whitespace() {
		doc.add_class(node, class);
	}
	doc.append(parent, node);
	node
}

/// The node's computed style after a restyle.
fn style(doc: &mut Document, node: NodeId) -> Rc<ComputedStyle> {
	restyle(doc);
	Rc::clone(&doc.node(node).style.computed)
}

/// A color as 8-bit channels and alpha in hundredths.
fn rgba(c: Color) -> [i32; 4] {
	let channel = |v: f32| (v * 255.0).round() as i32;
	[channel(c.r), channel(c.g), channel(c.b), (c.a * 100.0).round() as i32]
}

/// A length property in px (panics on non-lengths).
fn px(style: &ComputedStyle, p: Property) -> f32 {
	match style.get(p) {
		Value::Length(Length::Px(v)) => *v,
		other => panic!("{p:?} is not px: {other:?}"),
	}
}

/// Generated children of `host`, by kind.
fn generated(doc: &Document, host: NodeId, kind: PseudoElement) -> Option<NodeId> {
	doc.children(host)
		.iter()
		.copied()
		.find(|&c| doc.node(c).pseudo == Some(kind))
}

/// Text of a node's first child text node.
fn first_text(doc: &Document, node: NodeId) -> Option<String> {
	let &child = doc.children(node).first()?;
	match &doc.node(child).kind {
		NodeKind::Text(t) => Some(t.clone()),
		NodeKind::Element(_) => None,
	}
}

#[test]
fn specificity_order_inline_and_important() {
	let mut doc = doc_with(
		"div.a{color:rgb(1,0,0)} .a{color:rgb(2,0,0)}
		 .b{color:rgb(3,0,0)} .b{color:rgb(4,0,0)}
		 .c{color:rgb(5,0,0)!important} #x{color:rgb(6,0,0)}",
	);
	let body = doc.body();
	let a = el(&mut doc, body, Tag::Div, "a");
	let b = el(&mut doc, body, Tag::Div, "b");
	let c = el(&mut doc, body, Tag::Div, "c");
	let x = el(&mut doc, body, Tag::Div, "");
	doc.set_attr(x, "id", "x");
	doc.set_style(x, "color: rgb(7,0,0)");
	doc.set_style(c, "color: rgb(8,0,0)");
	assert_eq!(rgba(style(&mut doc, a).color(Property::Color))[0], 1, "specificity beats order");
	assert_eq!(rgba(style(&mut doc, b).color(Property::Color))[0], 4, "later rule wins a tie");
	assert_eq!(rgba(style(&mut doc, x).color(Property::Color))[0], 7, "inline beats #id");
	assert_eq!(rgba(style(&mut doc, c).color(Property::Color))[0], 5, "!important beats inline");
}

#[test]
fn var_substitution_and_dark_theme() {
	let mut doc = doc_with(
		":root{--accent-rgb:61,111,255;--t1:#1b1c20}
		 [data-theme=dark]{--accent-rgb:79,134,255;--t1:#ededed}
		 .x{background-color:rgba(var(--accent-rgb),.22);color:var(--t1)}
		 .y{color:var(--missing)}",
	);
	let body = doc.body();
	let x = el(&mut doc, body, Tag::Div, "x");
	let y = el(&mut doc, x, Tag::Div, "y");
	let s = style(&mut doc, x);
	assert_eq!(rgba(s.color(Property::BackgroundColor)), [61, 111, 255, 22]);
	assert_eq!(rgba(s.color(Property::Color)), [0x1b, 0x1c, 0x20, 100]);
	assert_eq!(s.var("--accent-rgb"), Some("61,111,255"));
	// Invalid at computed-value time: `color` behaves as `unset` (inherits).
	assert_eq!(rgba(style(&mut doc, y).color(Property::Color)), [0x1b, 0x1c, 0x20, 100]);

	let root = doc.root();
	doc.set_attr(root, "data-theme", "dark");
	let s = style(&mut doc, x);
	assert_eq!(rgba(s.color(Property::BackgroundColor)), [79, 134, 255, 22]);
	assert_eq!(rgba(s.color(Property::Color)), [0xed, 0xed, 0xed, 100]);
	assert_eq!(rgba(style(&mut doc, y).color(Property::Color)), [0xed, 0xed, 0xed, 100]);
}

#[test]
fn inheritance_absolutizes_em() {
	let mut doc = doc_with(
		"body{color:#1b1c20;font-size:14px;letter-spacing:-.003em;line-height:1.5}
		 .big{font-size:2em;padding-left:1em;width:calc(50% - 1em)}
		 .pct{font-size:50%;line-height:150%}",
	);
	let body = doc.body();
	let span = el(&mut doc, body, Tag::Span, "big");
	let inner = el(&mut doc, span, Tag::Span, "pct");
	let s = style(&mut doc, span);
	assert_eq!(rgba(s.color(Property::Color)), [0x1b, 0x1c, 0x20, 100]);
	assert!((px(&s, Property::LetterSpacing) + 0.042).abs() < 1e-5, "inherits the body's px value");
	assert_eq!(px(&s, Property::FontSize), 28.0);
	assert_eq!(px(&s, Property::PaddingLeft), 28.0);
	assert_eq!(s.number(Property::LineHeight), Some(1.5), "numbers stay numbers");
	assert_eq!(s.px(Property::Width, 200.0), 100.0 - 28.0, "calc keeps % and converts em");
	let s = style(&mut doc, inner);
	assert_eq!(px(&s, Property::FontSize), 14.0);
	assert_eq!(px(&s, Property::LineHeight), 21.0);
}

#[test]
fn all_unset_resets_to_inherited_or_initial() {
	let mut doc =
		doc_with("body{color:rgb(9,9,9)} .th{all:unset;display:inline-flex;cursor:pointer}");
	let body = doc.body();
	let button = el(&mut doc, body, Tag::Button, "th");
	let s = style(&mut doc, button);
	assert!(s.is(Property::Display, Keyword::InlineFlex));
	assert_eq!(px(&s, Property::PaddingLeft), 0.0, "UA padding is unset");
	assert_eq!(px(&s, Property::BorderTopWidth), 0.0, "UA border is unset");
	assert_eq!(rgba(s.color(Property::Color))[0], 9, "color inherits instead of UA black");
	assert!(s.is(Property::TextAlign, Keyword::Start), "inherited initial text-align");
	assert!(s.is(Property::Cursor, Keyword::Pointer), "later declarations still apply");
}

#[test]
fn font_smoothing_inherits_and_maps() {
	let mut doc = doc_with(
		"body{-webkit-font-smoothing:antialiased}
		 .none{-webkit-font-smoothing:NONE}
		 .sub{-webkit-font-smoothing:subpixel-antialiased}
		 .moz{-moz-osx-font-smoothing:grayscale}",
	);
	let root = doc.root();
	let body = doc.body();
	let child = el(&mut doc, body, Tag::Span, "moz");
	let none = el(&mut doc, body, Tag::Div, "none");
	let under_none = el(&mut doc, none, Tag::Span, "");
	let sub = el(&mut doc, body, Tag::Div, "sub");
	let smoothing = |doc: &mut Document, node| font_smoothing(&style(doc, node));
	assert_eq!(smoothing(&mut doc, root), text::FontSmoothing::Auto, "initial value");
	assert_eq!(
		smoothing(&mut doc, child),
		text::FontSmoothing::Antialiased,
		"inherits; -moz-osx-font-smoothing is ignored like Chrome"
	);
	assert_eq!(smoothing(&mut doc, under_none), text::FontSmoothing::None);
	assert_eq!(smoothing(&mut doc, sub), text::FontSmoothing::Auto, "no LCD text on macOS");
	let errors = doc.add_sheet("bad.css", ".sub{-webkit-font-smoothing:grayscale}", 0);
	assert_eq!(errors.len(), 1, "grayscale is not a -webkit-font-smoothing value");
	assert_eq!(smoothing(&mut doc, sub), text::FontSmoothing::Auto);
}

#[test]
fn hover_state_restyles_descendants() {
	let mut doc = doc_with(".g:hover .c{opacity:.5} .c:hover{color:rgb(1,2,3)}");
	let body = doc.body();
	let g = el(&mut doc, body, Tag::Div, "g");
	let c = el(&mut doc, g, Tag::Div, "c");
	assert_eq!(style(&mut doc, c).number(Property::Opacity), Some(1.0));
	doc.node_mut(g).state.set(ElementState::HOVER, true);
	doc.mark_style(g);
	assert_eq!(style(&mut doc, c).number(Property::Opacity), Some(0.5));
	doc.node_mut(c).state.set(ElementState::HOVER, true);
	doc.mark_style(c);
	assert_eq!(rgba(style(&mut doc, c).color(Property::Color)), [1, 2, 3, 100]);
	doc.node_mut(g).state.set(ElementState::HOVER, false);
	doc.mark_style(g);
	assert_eq!(style(&mut doc, c).number(Property::Opacity), Some(1.0));
}

#[test]
fn media_query_follows_viewport() {
	let mut doc = doc_with("#s{width:244px} @media (max-width:1360px){#s{width:224px}}");
	let body = doc.body();
	let s = el(&mut doc, body, Tag::Aside, "");
	doc.set_attr(s, "id", "s");
	doc.set_viewport(1400.0, 900.0, 2.0);
	assert_eq!(px(&style(&mut doc, s), Property::Width), 244.0);
	doc.set_viewport(1300.0, 900.0, 2.0);
	assert_eq!(px(&style(&mut doc, s), Property::Width), 224.0);
}

#[test]
fn before_generates_and_removes_node() {
	let mut doc = doc_with(
		".p::before{content:\"\";position:absolute;inset:0;border-radius:inherit}
		 .p{border-radius:8px}
		 .n::after{content:\"#\" attr(data-n)}",
	);
	let body = doc.body();
	let p = el(&mut doc, body, Tag::Div, "p");
	el(&mut doc, p, Tag::Span, "");
	restyle(&mut doc);
	let before = generated(&doc, p, PseudoElement::Before).expect("::before node");
	assert_eq!(doc.children(p)[0], before, "::before is the first child");
	assert!(doc.children(before).is_empty(), "empty content has no text");
	let s = style(&mut doc, before);
	assert!(s.is(Property::Display, Keyword::Block), "absolute boxes blockify");
	assert_eq!(
		s.get(Property::BorderTopLeftRadius),
		&Value::Radius(Length::Px(8.0), Length::Px(8.0))
	);

	doc.remove_class(p, "p");
	restyle(&mut doc);
	assert!(generated(&doc, p, PseudoElement::Before).is_none());
	assert!(!doc.contains(before));

	let n = el(&mut doc, body, Tag::Div, "n");
	doc.set_attr(n, "data-n", "12");
	el(&mut doc, n, Tag::Span, "");
	restyle(&mut doc);
	let after = generated(&doc, n, PseudoElement::After).expect("::after node");
	assert_eq!(*doc.children(n).last().unwrap(), after, "::after is the last child");
	assert_eq!(first_text(&doc, after).as_deref(), Some("#12"));
	doc.set_attr(n, "data-n", "7");
	restyle(&mut doc);
	assert_eq!(first_text(&doc, after).as_deref(), Some("#7"));
}

#[test]
fn ordered_list_markers_number_items() {
	let mut doc = doc_with("li::marker{color:rgb(5,5,5)}");
	let body = doc.body();
	let ol = el(&mut doc, body, Tag::Ol, "");
	let items: Vec<NodeId> = (0..3).map(|_| el(&mut doc, ol, Tag::Li, "")).collect();
	restyle(&mut doc);
	for (i, &li) in items.iter().enumerate() {
		let marker = generated(&doc, li, PseudoElement::Marker).expect("marker node");
		assert_eq!(doc.children(li)[0], marker);
		assert_eq!(first_text(&doc, marker), Some(format!("{}. ", i + 1)));
		assert_eq!(rgba(doc.node(marker).style.computed.color(Property::Color))[0], 5);
	}
	let first = doc.create(Tag::Li);
	doc.insert_before(ol, first, Some(items[0]));
	restyle(&mut doc);
	let marker = generated(&doc, items[2], PseudoElement::Marker).unwrap();
	assert_eq!(first_text(&doc, marker).as_deref(), Some("4. "));
	doc.remove(first);
	restyle(&mut doc);
	assert_eq!(first_text(&doc, marker).as_deref(), Some("3. "));

	let ul = el(&mut doc, body, Tag::Ul, "");
	let li = el(&mut doc, ul, Tag::Li, "");
	restyle(&mut doc);
	let marker = generated(&doc, li, PseudoElement::Marker).unwrap();
	assert_eq!(first_text(&doc, marker).as_deref(), Some("\u{2022} "));
}

#[test]
fn first_child_follows_removal() {
	let mut doc = doc_with(".i{margin-left:-6px} .i:first-child{margin-left:0}");
	let body = doc.body();
	let row = el(&mut doc, body, Tag::Div, "");
	let a = el(&mut doc, row, Tag::Div, "i");
	let b = el(&mut doc, row, Tag::Div, "i");
	assert_eq!(px(&style(&mut doc, b), Property::MarginLeft), -6.0);
	doc.remove(a);
	assert_eq!(px(&style(&mut doc, b), Property::MarginLeft), 0.0);
}

#[test]
fn page_stylesheet_styles_nav_row() {
	let mut doc = Document::new();
	let errors = doc.add_sheet("page.css", include_str!("../../../css/tests/fixtures/page.css"), 0);
	assert!(errors.is_empty(), "{errors:?}");
	assert!(doc.styles.keyframes("segIn").is_some());
	let body = doc.body();
	let sidebar = el(&mut doc, body, Tag::Aside, "");
	doc.set_attr(sidebar, "id", "sidebar");
	let group = el(&mut doc, sidebar, Tag::Div, "nav-group");
	let row = el(&mut doc, group, Tag::Button, "nav-row on");
	doc.append_text(row, "Canvas");

	let s = style(&mut doc, row);
	assert!(s.is(Property::Display, Keyword::Flex));
	assert_eq!(px(&s, Property::Height), 32.0);
	assert_eq!(
		s.get(Property::BorderTopLeftRadius),
		&Value::Radius(Length::Px(8.0), Length::Px(8.0))
	);
	assert_eq!(rgba(s.color(Property::Color)), [0x1b, 0x1c, 0x20, 100], "--t1 when on");
	assert_eq!(rgba(s.color(Property::BackgroundColor)), [255, 255, 255, 100], "--card");
	assert_eq!(px(&s, Property::FontSize), 14.0);
	assert!((px(&s, Property::LetterSpacing) + 0.042).abs() < 1e-5);
	assert_eq!(px(&s, Property::PaddingLeft), 10.0);
	assert_eq!(px(&s, Property::BorderTopWidth), 0.0);
	assert!(s.is(Property::WhiteSpace, Keyword::Nowrap));
	assert!(s.is(Property::BoxSizing, Keyword::BorderBox));

	let t = text_style(&s);
	assert_eq!(t.families, vec![text::Family::Named("Geist".to_owned()), text::Family::SystemUi]);
	assert_eq!(t.weight, 400.0);
	assert_eq!(t.line_height, text::LineHeight::Number(1.5));
	assert_eq!(paragraph_style(&s).white_space, text::WhiteSpace::NoWrap);

	let side = style(&mut doc, sidebar);
	assert_eq!(px(&side, Property::Width), 224.0, "800px viewport matches max-width:1360px");
	assert!(doc.node(sidebar).style.hide_scrollbar);
	let selection = doc
		.node(body)
		.style
		.selection
		.clone()
		.expect("::selection style");
	assert_eq!(rgba(selection.color(Property::BackgroundColor)), [61, 111, 255, 22]);

	// `.nav-row` transitions `color` over .15s: the base style re-matches at
	// once, the effective style starts from the old value and ends on `--t2`.
	doc.toggle_class(row, "on", false);
	restyle(&mut doc);
	let base = Rc::clone(&doc.node(row).style.base);
	assert_eq!(rgba(base.color(Property::Color)), [0x55, 0x57, 0x5f, 100], "--t2");
	assert_eq!(rgba(doc.node(row).style.computed.color(Property::Color)), [0x1b, 0x1c, 0x20, 100]);
	doc.update(1000.0);
	assert_eq!(rgba(doc.node(row).style.computed.color(Property::Color)), [0x55, 0x57, 0x5f, 100]);
}

#[test]
fn structural_pseudo_classes_match_positions() {
	let mut doc = doc_with("");
	let body = doc.body();
	let list = el(&mut doc, body, Tag::Ul, "");
	let head = el(&mut doc, list, Tag::Div, "");
	let items: Vec<NodeId> = (0..4)
		.map(|i| el(&mut doc, list, Tag::Li, if i % 2 == 0 { "on" } else { "" }))
		.collect();
	doc.append_text(list, "text nodes do not count");
	let lone = el(&mut doc, head, Tag::Span, "");
	let matching = |doc: &Document, sel: &str| -> Vec<usize> {
		items
			.iter()
			.enumerate()
			.filter(|(_, n)| doc.matches(**n, sel))
			.map(|(i, _)| i)
			.collect()
	};
	assert_eq!(matching(&doc, ":nth-child(odd)"), [1, 3], "the div is child 1");
	assert_eq!(matching(&doc, "li:nth-of-type(odd)"), [0, 2]);
	assert_eq!(matching(&doc, ":nth-last-child(-n+2)"), [2, 3]);
	assert_eq!(matching(&doc, ":nth-last-of-type(2)"), [2]);
	assert_eq!(matching(&doc, ":first-of-type"), [0]);
	assert_eq!(matching(&doc, ":last-of-type"), [3]);
	assert_eq!(matching(&doc, ":nth-child(2 of .on)"), [2]);
	assert_eq!(matching(&doc, ":not(:nth-child(2n))"), [1, 3]);
	assert!(doc.matches(lone, ":only-child") && !doc.matches(items[0], ":only-child"));
	assert!(doc.matches(head, "div:first-child:first-of-type"));
}

#[test]
fn nth_child_restyles_siblings_on_insert_and_remove() {
	let mut doc = doc_with(
		".i{margin-left:1px} .i:nth-child(2){margin-left:2px} .i:nth-of-type(3){margin-left:3px}",
	);
	let body = doc.body();
	let row = el(&mut doc, body, Tag::Div, "");
	let a = el(&mut doc, row, Tag::Div, "i");
	let b = el(&mut doc, row, Tag::Div, "i");
	let c = el(&mut doc, row, Tag::Div, "i");
	assert_eq!(px(&style(&mut doc, b), Property::MarginLeft), 2.0);
	assert_eq!(px(&style(&mut doc, c), Property::MarginLeft), 3.0);

	let front = doc.create(Tag::Div);
	doc.insert_before(row, front, Some(a));
	assert_eq!(px(&style(&mut doc, a), Property::MarginLeft), 2.0);
	assert_eq!(px(&style(&mut doc, b), Property::MarginLeft), 3.0);
	assert_eq!(px(&style(&mut doc, c), Property::MarginLeft), 1.0);

	doc.remove(front);
	doc.remove(a);
	assert_eq!(px(&style(&mut doc, b), Property::MarginLeft), 1.0);
	assert_eq!(px(&style(&mut doc, c), Property::MarginLeft), 2.0);
}

#[test]
fn nth_child_of_selector_follows_sibling_class_changes() {
	let mut doc = doc_with(".i{margin-left:1px} .i:nth-child(1 of .on){margin-left:5px}");
	let body = doc.body();
	let row = el(&mut doc, body, Tag::Div, "");
	let a = el(&mut doc, row, Tag::Div, "i");
	let b = el(&mut doc, row, Tag::Div, "i on");
	assert_eq!(px(&style(&mut doc, b), Property::MarginLeft), 5.0);
	doc.add_class(a, "on");
	assert_eq!(px(&style(&mut doc, a), Property::MarginLeft), 5.0);
	assert_eq!(px(&style(&mut doc, b), Property::MarginLeft), 1.0);
}
