//! The markdown [`Builder`] with a source-map sink records the DOM of every
//! block and every drawn run: over every oracle fixture, each visible run is
//! drawn by exactly one recorded node, in source order, and each text node's
//! text is exactly its runs' visible text at the recorded offsets. Images
//! follow their host's answers in place; task boxes are toggles only for an
//! editable view.

use std::{
	cell::{Cell, RefCell},
	fs,
	path::PathBuf,
	rc::Rc,
};

use serde_json::Value;
use stencil_markdown::{Definitions, Options, RunKind, parse_mapped};
use stencil_markdown_view::{Answer, Builder, Hold, Hooks, Images, Picture, Sink, TaskToggle};
use stencil_math::Size;
use stencil_media::Svg;
use stencil_ui::{
	Component, HasUi, ImageKey, InputEvent, Key, Modifiers, NodeId, Tag, Ui,
	gfx::{self, ImageData, ImageFormat},
};

/// Minimal app hosting the view.
struct App {
	/// The UI under test.
	ui:  Ui<Self>,
	/// Task toggles reported.
	log: Vec<TaskToggle>,
}

impl HasUi for App {
	fn ui(&mut self) -> &mut Ui<Self> {
		&mut self.ui
	}
}

/// A fresh app with the kit installed and a `div.md` to build into.
fn app() -> (App, NodeId) {
	let mut app = App { ui: Ui::new(), log: Vec::new() };
	stencil_kit::install(&mut app.ui, &[&stencil_theme_geist::GEIST]);
	stencil_kit::add_sheets(&mut app.ui, stencil_markdown_view::SHEETS);
	<stencil_markdown_view::Markdown as stencil_ui::Plugin>::register();
	app.ui.set_viewport(800.0, 600.0, 1.0);
	let root = app.ui.create(Tag::Div);
	app.ui.add_class(root, "md");
	let body = app.ui.body();
	app.ui.append(body, root);
	(app, root)
}

/// The nodes matching `selector`.
fn q(ui: &Ui<App>, selector: &str) -> Vec<NodeId> {
	ui.query_all(selector).expect("selector")
}

/// Every fixture source.
fn sources() -> Vec<(String, String)> {
	let dir = PathBuf::from("../markdown/tests/fixtures");
	let mut out: Vec<_> = fs::read_dir(dir)
		.expect("fixtures dir")
		.map(|e| e.expect("dir entry").path())
		.filter(|p| p.extension().is_some_and(|e| e == "json"))
		.map(|path| {
			let fx: Value =
				serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("fixture JSON");
			let name = path
				.file_stem()
				.and_then(|s| s.to_str())
				.unwrap_or_default()
				.to_owned();
			(name, fx["src"].as_str().expect("src").to_owned())
		})
		.collect();
	out.sort();
	out.push((
		"corpus".into(),
		"# T\n\n- [ ] a *b* `c\nd`\n- [x] ![i](x.png) &amp; \\*\n\n| a | b \\| c |\n|-|-|\n| high | \
		 $x$ |\n\n```\n\tcode\r\nmore\n```\n\n> quote  \n> break <br> #fff <b>x</b>\n\n<img \
		 src=\"a.png\">\n  <img src=b.png width=\"50%\">\n\nsee <img src='c.png' height=2em> here\n"
			.into(),
	));
	out
}

#[test]
fn a_mapped_build_records_every_block_and_drawn_run() {
	for (name, src) in sources() {
		let (mut app, root) = app();
		let (doc, map) = parse_mapped(&src, &Options::default(), &Definitions::default());
		let (mut runs, mut blocks, mut highlights) = (Vec::new(), Vec::new(), Vec::new());
		let hooks = Hooks::default();
		let sink = Sink { src: &src, map: &map, runs: &mut runs, blocks: &mut blocks };
		Builder::new(&mut app.ui, &hooks, &mut highlights)
			.sink(sink)
			.build(root, &doc);

		let mut indices: Vec<u32> = blocks.iter().map(|&(_, b)| b).collect();
		indices.sort_unstable();
		let all: Vec<u32> = (0..u32::try_from(map.blocks.len()).expect("few")).collect();
		assert_eq!(indices, all, "{name}: every block has one element");

		let drawn: Vec<u32> = runs.iter().map(|&(_, r, _)| r).collect();
		let visible: Vec<u32> = (0..u32::try_from(map.runs.len()).expect("few"))
			.filter(|&r| map.runs[r as usize].kind != RunKind::Marker)
			.collect();
		assert_eq!(drawn, visible, "{name}: each drawn run recorded once, in order");

		let mut k = 0;
		while k < runs.len() {
			let (node, first, _) = runs[k];
			let run = &map.runs[first as usize];
			if !run.is_text() {
				assert!(app.ui.node(node).tag().is_some(), "{name}: run {first}'s node is an element");
				k += 1;
				continue;
			}
			let mut text = String::new();
			while k < runs.len() && runs[k].0 == node {
				let (_, r, at) = runs[k];
				assert_eq!(at as usize, text.len(), "{name}: run {r} starts where the last ended");
				text.push_str(&map.runs[r as usize].visible(&src));
				k += 1;
			}
			assert_eq!(app.ui.text_content(node), text, "{name}: text node draws its runs");
		}
	}
}

/// A tiny opaque upload.
fn upload(ui: &mut Ui<App>) -> ImageKey {
	ui.add_image(ImageData {
		width:  2,
		height: 1,
		format: ImageFormat::Rgba8Premul,
		bytes:  vec![255; 8],
	})
}

#[test]
fn images_hold_their_size_while_loading_and_fill_in_place() {
	let (mut app, root) = app();
	let answer =
		Rc::new(RefCell::new(Picture::Loading { size: Some(gfx::Size::new(240.0, 120.0)) }));
	let asked = Rc::clone(&answer);
	let hooks = Hooks::<App> {
		on_image: Some(Rc::new(move |_: &mut Ui<App>, src: &str| {
			assert_eq!(src, "pics/a.png");
			asked.borrow().clone().into()
		})),
		..Hooks::default()
	};
	let src = "![A chart](pics/a.png)\n";
	let doc = stencil_markdown::parse(src, &Options::default());
	let mut highlights = Vec::new();
	let mut images: Images = Builder::new(&mut app.ui, &hooks, &mut highlights)
		.build(root, &doc)
		.images;
	let ui = &mut app.ui;
	let img = q(ui, ".md-img")[0];
	assert_eq!(ui.attr(img, "aria-label").and_then(|v| v.text()).as_deref(), Some("A chart"));
	assert!(ui.has_class(img, "loading") && ui.has_class(img, "framed"));
	let frame = ui.children(img)[0];
	assert_eq!(
		ui.node(frame).intrinsic,
		Some(Size::new(240.0, 120.0)),
		"the placeholder holds the size"
	);
	assert_eq!(images.len(), 1);

	images.refresh(ui, &hooks);
	assert_eq!(images.len(), 1, "still loading");

	let key = upload(ui);
	*answer.borrow_mut() = Picture::Ready { key, size: gfx::Size::new(240.0, 120.0) };
	images.refresh(ui, &hooks);
	assert!(images.is_empty(), "shown images stop waiting");
	assert!(!ui.has_class(img, "loading"));
	assert_eq!(ui.children(img), [frame], "the frame stays in place");
	assert!(ui.node(frame).has_painted(), "the frame paints the upload");
}

#[test]
fn images_keep_the_hosts_hold_until_their_element_goes() {
	let (mut app, root) = app();
	let key = upload(&mut app.ui);
	let anchor = Rc::new(());
	let ready = Rc::new(Cell::new(false));
	let hooks = Hooks::<App> {
		on_image: Some(Rc::new({
			let (anchor, ready) = (Rc::clone(&anchor), Rc::clone(&ready));
			move |_: &mut Ui<App>, _: &str| Answer {
				picture: if ready.get() {
					Picture::Ready { key, size: gfx::Size::new(8.0, 8.0) }
				} else {
					Picture::Loading { size: None }
				},
				hold:    Some(Hold::new(Rc::clone(&anchor))),
			}
		})),
		..Hooks::default()
	};
	// The test's anchor and the hook's.
	let unheld = 2;
	let doc = stencil_markdown::parse("![](a.png)\n", &Options::default());
	let mut highlights = Vec::new();
	let mut images = Builder::new(&mut app.ui, &hooks, &mut highlights)
		.build(root, &doc)
		.images;
	assert_eq!(Rc::strong_count(&anchor), unheld + 1, "a loading image holds it");

	ready.set(true);
	images.refresh(&mut app.ui, &hooks);
	assert!(images.is_empty());
	assert_eq!(Rc::strong_count(&anchor), unheld + 1, "a drawn image holds it, once");

	app.ui.clear_children(root);
	assert_eq!(Rc::strong_count(&anchor), unheld, "the hold goes with the element");
}

#[test]
fn vector_images_fill_in_place_and_compare_by_shared_identity() {
	let svg = Svg::parse(
		br#"<svg xmlns="http://www.w3.org/2000/svg" width="240" height="120"><path d="M0 0H240V120Z"/></svg>"#,
		None,
	)
	.unwrap();
	let independent = Svg::from_tree(svg.tree().clone());
	let picture = Picture::Vector { svg };
	assert_eq!(picture, picture.clone());
	assert_ne!(picture, Picture::Vector { svg: independent });

	let (mut app, root) = app();
	let answer =
		Rc::new(RefCell::new(Picture::Loading { size: Some(gfx::Size::new(240.0, 120.0)) }));
	let asked = Rc::clone(&answer);
	let hooks = Hooks::<App> {
		on_image: Some(Rc::new(move |_, _| asked.borrow().clone().into())),
		..Hooks::default()
	};
	let doc = stencil_markdown::parse("![Chart](chart.svg)\n", &Options::default());
	let mut highlights = Vec::new();
	let mut images = Builder::new(&mut app.ui, &hooks, &mut highlights)
		.build(root, &doc)
		.images;
	let img = q(&app.ui, ".md-img")[0];
	let frame = app.ui.children(img)[0];

	*answer.borrow_mut() = picture;
	images.refresh(&mut app.ui, &hooks);
	assert!(images.is_empty());
	assert_eq!(app.ui.children(img), [frame]);
	assert_eq!(app.ui.node(frame).intrinsic, Some(Size::new(240.0, 120.0)));
	assert!(app.ui.node(frame).has_painted());
	assert!(!app.ui.has_class(img, "loading"));
}

#[test]
fn images_without_a_host_or_pixels_show_their_alt_text() {
	let (mut app, root) = app();
	let src = "![](docs/pic.png) ![Logo](x.png)\n";
	let doc = stencil_markdown::parse(src, &Options::default());
	let hooks = Hooks::<App> {
		on_image: Some(Rc::new(|_: &mut Ui<App>, src: &str| {
			if src == "x.png" {
				Picture::Missing.into()
			} else {
				Picture::Loading { size: None }.into()
			}
		})),
		..Hooks::default()
	};
	let mut highlights = Vec::new();
	let built = Builder::new(&mut app.ui, &hooks, &mut highlights).build(root, &doc);
	assert_eq!(built.images.len(), 1, "only the loading image waits");
	let ui = &app.ui;
	let imgs = q(ui, ".md-img");
	assert_eq!(ui.text_content(imgs[0]), "docs/pic.png");
	assert_eq!(
		ui.attr(imgs[0], "aria-label")
			.and_then(|v| v.text())
			.as_deref(),
		Some("pic.png")
	);
	assert!(ui.has_class(imgs[0], "loading") && !ui.has_class(imgs[0], "framed"));
	assert_eq!(ui.text_content(imgs[1]), "Logo");
	assert!(ui.has_class(imgs[1], "missing"));
}

/// `<img>` tags size their frames as CSS lengths: a percent width of the
/// column, a percent height of the window, the other axis by the picture's
/// ratio, both a box; without a size, the natural size.
#[test]
fn img_tags_size_their_frames_as_css_lengths() {
	let (mut app, root) = app();
	let hooks = Hooks::<App> {
		on_image: Some(Rc::new(|_, _| {
			Picture::Loading { size: Some(gfx::Size::new(400.0, 200.0)) }.into()
		})),
		..Hooks::default()
	};
	let src = "<img src=\"a.png\" width=\"50%\">\n\n<img src=b.png height=40px> <img src=c.png \
	           width=100 height=100> <img src=d.png height=\"10%\"> <img src=e.png width=10vw> \
	           <img src=f.png width=auto height=-3>\n";
	let doc = stencil_markdown::parse(src, &Options::default());
	let mut highlights = Vec::new();
	Builder::new(&mut app.ui, &hooks, &mut highlights).build(root, &doc);
	app.ui.update(0.0);
	let ui = &mut app.ui;
	let imgs = q(ui, ".md-img");
	assert_eq!(imgs.len(), 6);
	let frames: Vec<gfx::Size> = imgs
		.iter()
		.map(|&img| {
			let frame = ui.children(img)[0];
			ui.rect(frame).size()
		})
		.collect();
	let frame = |i: usize| frames[i];
	let close = |got: gfx::Size, want: gfx::Size| {
		assert!((got.w - want.w).abs() < 0.5 && (got.h - want.h).abs() < 0.5, "{got:?} vs {want:?}");
	};
	let paragraph = ui.children(root)[0];
	let column = ui.rect(paragraph).w;
	close(frame(0), gfx::Size::new(column / 2.0, column / 4.0));
	close(frame(1), gfx::Size::new(80.0, 40.0));
	close(frame(2), gfx::Size::new(100.0, 100.0));
	// 10% of the 600px window's height.
	close(frame(3), gfx::Size::new(120.0, 60.0));
	close(frame(4), gfx::Size::new(80.0, 40.0));
	// Invalid sizes leave the natural size, never wider than the column.
	let natural = column.min(400.0);
	close(frame(5), gfx::Size::new(natural, natural / 2.0));
}

/// Presses `key` on the focused node.
fn press(app: &mut App, key: Key) {
	let event = InputEvent::KeyDown {
		key,
		mods: Modifiers::default(),
		repeat: false,
		physical: Default::default(),
	};
	Ui::handle_input(app, event);
}

#[test]
fn task_boxes_toggle_only_in_editable_views() {
	let src = "- [ ] one\n- [x] two\n";
	let (mut app, root) = app();
	let (doc, map) = parse_mapped(src, &Options::default(), &Definitions::default());
	let hooks = Hooks::<App> {
		on_task: Some(Rc::new(|app: &mut App, t| app.log.push(t))),
		..Hooks::default()
	};
	let (mut runs, mut blocks, mut highlights) = (Vec::new(), Vec::new(), Vec::new());
	let sink = Sink { src, map: &map, runs: &mut runs, blocks: &mut blocks };
	Builder::new(&mut app.ui, &hooks, &mut highlights)
		.sink(sink)
		.build(root, &doc);
	app.ui.update(0.0);
	let boxes = q(&app.ui, ".cb");
	assert_eq!(boxes.len(), 2);
	assert_eq!(app.ui.attr(boxes[1], "aria-readonly"), None);
	app.ui.focus(boxes[1]);
	press(&mut app, Key::Space);
	let [toggle] = app.log.as_slice() else {
		panic!("one toggle, got {:?}", app.log)
	};
	assert_eq!((toggle.el, toggle.index, toggle.checked), (boxes[1], 1, false));
	let item = &map.blocks[toggle.block.expect("mapped") as usize];
	let task = match &item.kind {
		stencil_markdown::BlockKind::ListItem { task: Some(task), .. } => task.clone(),
		other => panic!("a task item, got {other:?}"),
	};
	assert_eq!(&src[task.start as usize..task.end as usize], "[x]");

	let (mut app, root) = self::app();
	Component::mount(stencil_markdown_view::MarkdownView::default().source(src), &mut app.ui, root);
	for cb in q(&app.ui, ".cb") {
		assert!(app.ui.attr(cb, "aria-readonly").is_some(), "read-only views keep read-only boxes");
		assert!(app.ui.attr(cb, "tabindex").is_none());
	}
}
