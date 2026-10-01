//! Headless render smoke test: page CSS rules, real fonts, GPU readback.

use std::path::Path;

use stencil_color::{Rgba, Rgba8};
use stencil_ui::{Document, Tag, gfx};

const CSS: &str = r#"
:root{
  --page:#efefec; --card:#ffffff; --l1:rgba(24,26,44,.06); --l2:rgba(24,26,44,.09); --l3:rgba(24,26,44,.14);
  --t1:#1b1c20; --t2:#55575f; --a1:#44cfff; --a2:#3b6cff;
  --accent-rgb:61,111,255; --accent-ink:#2448c4;
  --sans:"Geist",-apple-system,system-ui,sans-serif;
  --mono:"Berkeley Mono",ui-monospace,Menlo,monospace;
  --tile-a:rgba(255,255,255,.86); --tile-b:rgba(250,251,254,.72); --glass-hi:#fff;
}
*,*::before,*::after{box-sizing:border-box}
body{margin:0;font:400 14px/1.5 var(--sans);color:var(--t1);background:var(--page)}
.row{display:flex;gap:12px;align-items:center;padding:40px}
.kbd{display:inline-flex;align-items:center;justify-content:center;min-width:20px;height:20px;padding:0 5px;border-radius:5px;font:500 11px/1 var(--mono);color:var(--t2);background:var(--l1);box-shadow:inset 0 0 0 1px var(--l2),inset 0 -1px 0 var(--l1)}
.btn{height:32px;padding:0 12px;border-radius:8px;display:inline-flex;align-items:center;gap:7px;font-size:13.5px;font-weight:500;color:var(--t1);background:var(--card);box-shadow:inset 0 0 0 1px var(--l2),0 1px 2px rgba(0,0,0,.05);white-space:nowrap}
.btn.accent{color:#fff;background:linear-gradient(135deg,var(--a1),var(--a2));box-shadow:inset 0 1px 0 rgba(255,255,255,.35),0 6px 18px -6px rgba(59,108,255,.55)}
.badge{height:18px;padding:0 6px;border-radius:999px;display:inline-flex;align-items:center;font:500 11px/1 var(--sans);color:var(--accent-ink);background:rgba(var(--accent-rgb),.1);box-shadow:inset 0 0 0 1px rgba(var(--accent-rgb),.18)}
.tile{position:relative;width:200px;height:168px;z-index:180;border-radius:12px;display:flex;flex-direction:column;overflow:hidden;
  background:linear-gradient(180deg,var(--tile-a),var(--tile-b));
  box-shadow:inset 0 1px 0 var(--glass-hi),0 0 0 1px var(--l2),0 14px 34px -16px rgba(30,42,90,.32)}
"#;

#[test]
fn renders_page_components() {
	let Ok(gpu) = gfx::Gpu::new() else {
		eprintln!("no GPU; skipping");
		return;
	};
	let mut doc = Document::new();
	let fonts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
	doc.fonts
		.add_face("Geist", &fonts.join("GeistVariable.ttf"), (100.0, 900.0), false)
		.unwrap();
	doc.fonts
		.add_face(
			"Berkeley Mono",
			&fonts.join("BerkeleyMonoNerdFont-Regular.ttf"),
			(400.0, 400.0),
			false,
		)
		.unwrap();
	doc.fonts
		.add_face(
			"Berkeley Mono",
			&fonts.join("BerkeleyMonoNerdFont-Medium.ttf"),
			(500.0, 600.0),
			false,
		)
		.unwrap();
	let errors = doc.add_sheet("page.css", CSS, 0);
	assert!(errors.is_empty(), "{errors:?}");
	doc.set_viewport(600.0, 400.0, 2.0);

	let body = doc.body();
	let row = doc.create(Tag::Div);
	doc.add_class(row, "row");
	doc.append(body, row);
	let btn = doc.create(Tag::Button);
	doc.add_class(btn, "btn");
	doc.append_text(btn, "Cancel");
	doc.append(row, btn);
	let accent = doc.create(Tag::Button);
	doc.add_class(accent, "btn");
	doc.add_class(accent, "accent");
	doc.append_text(accent, "Send to agent");
	doc.append(row, accent);
	let badge = doc.create(Tag::Span);
	doc.add_class(badge, "badge");
	doc.append_text(badge, "4");
	doc.append(row, badge);
	let kbd = doc.create(Tag::Span);
	doc.add_class(kbd, "kbd");
	doc.append_text(kbd, "⌘K");
	doc.append(row, kbd);
	let tile = doc.create(Tag::Div);
	doc.add_class(tile, "tile");
	doc.append(row, tile);

	doc.update(0.0);
	let mut renderer = gfx::Renderer::new(&gpu);
	let scene = doc.scene(&gpu, &mut renderer).clone();
	let image =
		renderer.render_to_image(&gpu, &scene, &mut doc.glyph_source(), 1200, 800, 2.0, Rgba::WHITE);
	let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-render.png");
	image.save_png(&out).unwrap();

	let r = doc.rect(accent);
	assert!(r.w > 40.0 && r.h > 30.0, "accent button laid out: {r:?}");
	// Sample inside the accent button, off the text: bluish.
	let Rgba8([red, _, blue, _]) =
		image.pixel(((r.x + 4.0) * 2.0) as u32, ((r.y + r.h - 5.0) * 2.0) as u32);
	assert!(blue > 200 && red < 150, "accent interior is blue: {red} {blue}");
	// Page background shows at the top-left.
	assert_eq!(image.pixel(4, 4), Rgba8([0xef, 0xef, 0xec, 255]));
	// The body background propagates to the whole canvas, below the body box.
	assert_eq!(image.pixel(1190, 790), Rgba8([0xef, 0xef, 0xec, 255]));
	assert_eq!(stencil_ui::paint::canvas_color(&doc), Rgba::from_u32(0xefefec));
	// Hit testing finds the button.
	let hit = stencil_ui::paint::hit_test(&doc, r.x + r.w * 0.5, r.y + r.h * 0.5);
	assert_eq!(hit, Some(accent));
}

#[test]
fn inline_hits_discard_obsolete_anonymous_paragraphs() {
	let mut doc = Document::new();
	let fonts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
	doc.fonts
		.add_face("Geist", &fonts.join("GeistVariable.ttf"), (100.0, 900.0), false)
		.unwrap();
	assert!(
		doc.add_sheet("inline.css", "body{margin:0;font:14px/20px Geist}", 0)
			.is_empty()
	);
	let block = doc.create(Tag::Div);
	doc.append(doc.body(), block);
	let label = doc.create(Tag::Span);
	doc.append(block, label);
	doc.append_text(label, "same text");
	doc.update(0.0);
	let r = doc.rect(label);
	let (x, y) = (r.x + r.w * 0.5, r.y + r.h * 0.5);
	assert_eq!(stencil_ui::paint::hit_test(&doc, x, y), Some(label));

	// Mixed block/inline content publishes anonymous paragraphs instead.
	let sibling = doc.create(Tag::Div);
	doc.append_text(sibling, "block sibling");
	doc.append(block, sibling);
	doc.flush();
	assert_eq!(stencil_ui::paint::hit_test(&doc, x, y), Some(label));

	// Returning to a single inline context must retire the anonymous output.
	doc.remove(sibling);
	doc.clear_children(label);
	doc.append_text(label, "replacement text");
	doc.flush();
	assert_eq!(stencil_ui::paint::hit_test(&doc, x, y), Some(label));
}

#[test]
fn nested_transforms_compose_with_origins() {
	const SHEET: &str = "
		*{box-sizing:border-box}
		body{margin:0}
		#panel{position:absolute;left:250px;top:56px;width:1000px;height:800px;transform-origin:50% \
	                     0;transform:scale(.992)}
		#sec{position:absolute;inset:0;overflow:hidden}
		#wrap{position:absolute;inset:0}
		#world{position:absolute;left:0;top:0;width:0;height:0;transform-origin:0 \
	                     0;transform:translate(100px,50px) scale(.8)}
		#label{position:absolute;left:10px;top:20px;width:50px;height:10px}
	";
	let mut doc = Document::new();
	assert!(doc.add_sheet("t.css", SHEET, 0).is_empty());
	doc.set_viewport(1440.0, 900.0, 1.0);
	let mut parent = doc.body();
	let mut ids = Vec::new();
	for id in ["panel", "sec", "wrap", "world", "label"] {
		let n = doc.create(Tag::Div);
		doc.set_attr(n, "id", id);
		doc.append(parent, n);
		ids.push(n);
		parent = n;
	}
	doc.update(0.0);
	let label = ids[4];
	let r = doc.rect(label);
	// label (10,20) → world: (100 + 8, 50 + 16) → panel: scale .992 about (500,
	// 0).
	let x = 250.0 + 500.0 + (108.0 - 500.0) * 0.992;
	let y = 56.0 + 66.0 * 0.992;
	assert!((r.x - x).abs() < 0.01 && (r.y - y).abs() < 0.01, "{r:?} vs ({x}, {y})");
	assert!((r.w - 50.0 * 0.8 * 0.992).abs() < 0.01, "{r:?}");
	let cx = r.x + r.w * 0.5;
	let cy = r.y + r.h * 0.5;
	assert_eq!(stencil_ui::paint::hit_test(&doc, cx, cy), Some(label));
}

#[test]
fn wrapped_inline_client_rect_unions_fragments() {
	let mut doc = Document::new();
	let fonts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
	doc.fonts
		.add_face("Geist", &fonts.join("GeistVariable.ttf"), (100.0, 900.0), false)
		.unwrap();
	assert!(
		doc.add_sheet(
			"t.css",
			"body{margin:0;font:14px/20px Geist} p{width:120px;margin:0} \
			 .tk{filter:blur(0);opacity:1}",
			0
		)
		.is_empty()
	);
	let body = doc.body();
	let p = doc.create(Tag::P);
	doc.append(body, p);
	doc.append_text(p, "Start ");
	let tk = doc.create(Tag::Span);
	doc.add_class(tk, "tk");
	doc.append_text(tk, "a run of words that wraps across several lines");
	doc.append(p, tk);
	doc.update(0.0);
	let r = doc.rect(tk);
	assert!(r.h >= 50.0, "spans at least three lines: {r:?}");
	assert!(r.x < 5.0 && r.w > 100.0, "covers the full line width: {r:?}");
}

#[test]
fn pointer_events_none_is_inherited_by_hit_testing() {
	let mut doc = Document::new();
	assert!(
		doc.add_sheet(
			"t.css",
			"html,body{margin:0;height:100%} #cv{position:absolute;inset:0} \
			 #wrap{position:absolute;inset:0}
			.hud{position:absolute;right:16px;bottom:16px;z-index:70;display:flex;height:34px;padding:0 3px}
			.icon-btn{width:28px;height:28px;display:grid}
			#cv.reviewing .hud{opacity:0;pointer-events:none}",
			0
		)
		.is_empty()
	);
	let body = doc.body();
	let cv = doc.create(Tag::Section);
	doc.set_attr(cv, "id", "cv");
	doc.append(body, cv);
	let wrap = doc.create(Tag::Div);
	doc.set_attr(wrap, "id", "wrap");
	doc.append(cv, wrap);
	let hud = doc.create(Tag::Div);
	doc.add_class(hud, "hud");
	doc.append(cv, hud);
	let zo = doc.create(Tag::Button);
	doc.add_class(zo, "icon-btn");
	doc.append(hud, zo);
	let svg = doc.create(Tag::Svg);
	doc.append(zo, svg);
	doc.update(0.0);
	let r = doc.rect(zo);
	let (x, y) = (r.x + r.w * 0.5, r.y + r.h * 0.5);
	let hit = stencil_ui::paint::hit_test(&doc, x, y);
	assert!(hit == Some(zo) || hit == Some(svg), "{hit:?}");
	doc.add_class(cv, "reviewing");
	doc.update(16.0);
	assert_eq!(stencil_ui::paint::hit_test(&doc, x, y), Some(wrap), "falls through to #wrap");
}

#[test]
fn renders_textarea_lines_clipped_to_the_box() {
	let Ok(gpu) = gfx::Gpu::new() else {
		eprintln!("no GPU; skipping");
		return;
	};
	let mut doc = Document::new();
	let errors = doc.add_sheet(
		"t.css",
		"body{margin:0;background:#fff}
		textarea{display:block;font:20px/30px \
		 monospace;color:#000;padding:0;border:0;width:200px;height:60px}",
		0,
	);
	assert!(errors.is_empty(), "{errors:?}");
	doc.set_viewport(240.0, 100.0, 1.0);
	let body = doc.body();
	let area = doc.create(Tag::Textarea);
	doc.append(body, area);
	doc.set_input_value(area, "MMMM\nMMMM\nMMMM");
	doc.update(0.0);
	let mut renderer = gfx::Renderer::new(&gpu);
	let scene = doc.scene(&gpu, &mut renderer).clone();
	let image =
		renderer.render_to_image(&gpu, &scene, &mut doc.glyph_source(), 240, 100, 1.0, Rgba::WHITE);
	// Rows of the 30px line band starting at `top` holding ink.
	let inked = |top: u32| {
		(top..top + 30)
			.filter(|&y| (0..200).any(|x| image.pixel(x, y).0[0] < 128))
			.count()
	};
	assert!(inked(0) > 5, "first line painted");
	assert!(inked(30) > 5, "second line painted below it");
	assert_eq!(inked(60), 0, "the third line overflows and is clipped");
}

#[test]
fn hidden_elements_paint_no_backdrop() {
	let Ok(gpu) = gfx::Gpu::new() else {
		eprintln!("no GPU; skipping");
		return;
	};
	let mut doc = Document::new();
	let errors = doc.add_sheet(
		"t.css",
		"body{margin:0;background:#fff}
		#line{position:absolute;left:0;top:40px;width:200px;height:4px;background:#000}
		#glass{position:absolute;left:20px;top:10px;width:160px;height:60px;backdrop-filter:blur(12px)}
		.off{visibility:hidden}",
		0,
	);
	assert!(errors.is_empty(), "{errors:?}");
	doc.set_viewport(200.0, 80.0, 1.0);
	let body = doc.body();
	let line = doc.create(Tag::Div);
	doc.set_attr(line, "id", "line");
	doc.append(body, line);
	// The glass hides through an ancestor, as a covered pane's layer does.
	let wrap = doc.create(Tag::Div);
	doc.append(body, wrap);
	let glass = doc.create(Tag::Div);
	doc.set_attr(glass, "id", "glass");
	doc.append(wrap, glass);
	let mut renderer = gfx::Renderer::new(&gpu);
	let mut line_at = |doc: &mut Document, at: f64| {
		doc.update(at);
		let scene = doc.scene(&gpu, &mut renderer).clone();
		let image =
			renderer.render_to_image(&gpu, &scene, &mut doc.glyph_source(), 200, 80, 1.0, Rgba::WHITE);
		image.pixel(100, 41)
	};
	assert_ne!(line_at(&mut doc, 0.0), Rgba8([0, 0, 0, 255]), "a shown glass blurs the line");
	doc.add_class(wrap, "off");
	assert_eq!(line_at(&mut doc, 16.0), Rgba8([0, 0, 0, 255]), "a hidden glass leaves it sharp");
}

#[test]
fn resizing_an_opacity_layer_updates_its_ink_bounds() {
	let Ok(gpu) = gfx::Gpu::new() else {
		eprintln!("no GPU; skipping");
		return;
	};
	let mut doc = Document::new();
	assert!(
		doc.add_sheet(
			"resize.css",
			"body{margin:0;background:#fff}
			div{position:absolute;inset:0;background:#000;opacity:.5}",
			0,
		)
		.is_empty()
	);
	let pane = doc.create(Tag::Div);
	doc.append(doc.body(), pane);
	doc.set_viewport(100.0, 80.0, 1.0);
	let mut renderer = gfx::Renderer::new(&gpu);
	doc.update(0.0);
	let scene = doc.scene(&gpu, &mut renderer).clone();
	renderer.render_to_image(&gpu, &scene, &mut doc.glyph_source(), 100, 80, 1.0, Rgba::WHITE);

	doc.set_viewport(200.0, 160.0, 1.0);
	doc.set_style(pane, "opacity:.25");
	doc.update(16.0);
	let scene = doc.scene(&gpu, &mut renderer).clone();
	let image =
		renderer.render_to_image(&gpu, &scene, &mut doc.glyph_source(), 200, 160, 1.0, Rgba::WHITE);
	assert_eq!(doc.rect(pane), gfx::Rect::new(0.0, 0.0, 200.0, 160.0));
	assert_eq!(image.pixel(150, 120), Rgba8([191, 191, 191, 255]));
}

#[test]
fn renders_outlines_with_offsets() {
	let Ok(gpu) = gfx::Gpu::new() else {
		eprintln!("no GPU; skipping");
		return;
	};
	let mut doc = Document::new();
	let errors = doc.add_sheet(
		"t.css",
		"body{margin:0;background:#fff}
		div{position:absolute;top:20px;width:40px;height:20px}
		.inset{left:20px;outline:2px solid #f00;outline-offset:-2px}
		.outset{left:100px;outline:3px solid #00f;outline-offset:2px}
		.none{left:180px;outline:3px none #0f0}",
		0,
	);
	assert!(errors.is_empty(), "{errors:?}");
	doc.set_viewport(240.0, 60.0, 1.0);
	let body = doc.body();
	for class in ["inset", "outset", "none"] {
		let d = doc.create(Tag::Div);
		doc.add_class(d, class);
		doc.append(body, d);
	}
	doc.update(0.0);
	let mut renderer = gfx::Renderer::new(&gpu);
	let scene = doc.scene(&gpu, &mut renderer).clone();
	let image =
		renderer.render_to_image(&gpu, &scene, &mut doc.glyph_source(), 240, 60, 1.0, Rgba::WHITE);
	let px = |x: u32, y: u32| image.pixel(x, y);
	// Negative offset: the 2px ring lies inside the border box.
	assert_eq!(px(20, 30), Rgba8([255, 0, 0, 255]));
	assert_eq!(px(21, 30), Rgba8([255, 0, 0, 255]));
	assert_eq!(px(22, 30), Rgba8([255, 255, 255, 255]));
	// Positive offset: a 3px ring 2px outside the border box (x 95..98).
	assert_eq!(px(96, 30), Rgba8([0, 0, 255, 255]));
	assert_eq!(px(98, 30), Rgba8([255, 255, 255, 255]));
	assert_eq!(px(94, 30), Rgba8([255, 255, 255, 255]));
	// `outline-style: none` paints nothing.
	assert_eq!(px(178, 30), Rgba8([255, 255, 255, 255]));
}

#[test]
fn renders_dashed_and_dotted_outlines() {
	let Ok(gpu) = gfx::Gpu::new() else {
		eprintln!("no GPU; skipping");
		return;
	};
	let mut doc = Document::new();
	let errors = doc.add_sheet(
		"t.css",
		"body{margin:0;background:#fff}
		div{position:absolute;top:20px;width:60px;height:20px}
		.dashed{left:20px;outline:2px dashed #f00}
		.dotted{left:120px;outline:4px dotted #00f}",
		0,
	);
	assert!(errors.is_empty(), "{errors:?}");
	doc.set_viewport(240.0, 60.0, 1.0);
	let body = doc.body();
	for class in ["dashed", "dotted"] {
		let d = doc.create(Tag::Div);
		doc.add_class(d, class);
		doc.append(body, d);
	}
	doc.update(0.0);
	let mut renderer = gfx::Renderer::new(&gpu);
	let scene = doc.scene(&gpu, &mut renderer).clone();
	let image =
		renderer.render_to_image(&gpu, &scene, &mut doc.glyph_source(), 240, 60, 1.0, Rgba::WHITE);
	let px = |x: u32, y: u32| image.pixel(x, y);
	let white = Rgba8([255, 255, 255, 255]);
	let red = Rgba8([255, 0, 0, 255]);
	let blue = Rgba8([0, 0, 255, 255]);
	// Dashed: 2px ring over x 18..82, y 18..42; the 62px top centerline fits
	// five 12.4px periods, a dash centered on each corner.
	assert_eq!(px(18, 18), red);
	assert_eq!(px(19, 18), red);
	assert_eq!(px(25, 18), white);
	assert_eq!(px(31, 18), red);
	assert_eq!(px(37, 18), white);
	// The 22px right side: two 11px periods, dashes at its ends and middle.
	assert_eq!(px(81, 30), red);
	assert_eq!(px(81, 25), white);
	// Dotted: 4px dots every 8px along the top centerline (y 18, from x 118).
	assert_eq!(px(118, 18), blue);
	assert_eq!(px(126, 18), blue);
	assert_eq!(px(130, 18), white);
	assert_eq!(px(122, 18), white);
}
