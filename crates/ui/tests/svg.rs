//! Inline SVG built through the DOM API and compared with the native SVG CPU
//! rasterizer or with direct pixel assertions.

#![allow(
	clippy::literal_string_with_formatting_args,
	reason = "CSS rules in SVG markup look like format arguments"
)]

use std::{fmt::Write as _, path::Path};

use stencil_color::{Rgba, Rgba8};
use stencil_media::{RasterOptions, Svg, SvgFonts, Target};
use stencil_svg::xml;
use stencil_ui::{Document, NodeId, Tag, css::Property, gfx, svg_mount};

/// Device px per CSS px.
const SCALE: f32 = 2.0;

fn fonts_dir() -> &'static Path {
	Path::new("../text/tests/fixtures")
}

/// Mounts test markup, replaying fixture CSS through the live document cascade.
fn build(doc: &mut Document, parent: NodeId, xml: &xml::Document<'_>) -> NodeId {
	let mut spans = Vec::new();
	let mut inline = Vec::new();
	let mut index = 0usize;
	for el in xml.descendants().filter(xml::Node::is_element) {
		if el.has_tag_name("style") {
			let errors = doc.add_sheet("case.css", el.text().unwrap_or_default());
			assert!(errors.is_empty(), "{errors:?}");
			spans.push(el.range());
			continue;
		}
		if let Some(style) = el.attribute_node("style") {
			spans.push(style.range());
			inline.push((index, style.value()));
		}
		index += 1;
	}
	let (cleaned, parsed);
	let source = if spans.is_empty() {
		xml
	} else {
		let input = xml.input_text();
		spans.sort_unstable_by_key(|span| span.start);
		let mut output = String::with_capacity(input.len());
		let mut end = 0;
		for span in spans {
			output.push_str(&input[end..span.start]);
			end = span.end;
		}
		output.push_str(&input[end..]);
		cleaned = output;
		parsed = xml::Document::parse(&cleaned).unwrap();
		&parsed
	};
	let (root, _) = svg_mount::mount(doc, parent, None, source, None).unwrap();
	if !inline.is_empty() {
		let children = doc.query_all_in(root, "*").unwrap();
		for (index, style) in inline {
			let node = index.checked_sub(1).map_or(root, |index| children[index]);
			doc.set_style(node, style);
		}
	}
	root
}

/// A document with the page fonts and `svg` mounted at the top-left.
fn document(svg: &str) -> (Document, NodeId) {
	let mut doc = Document::new();
	doc.fonts
		.add_face("Geist", &fonts_dir().join("GeistVariable.ttf"), (100.0, 900.0), false)
		.unwrap();
	let errors = doc.add_sheet("base.css", "body{margin:0}svg{display:block}");
	assert!(errors.is_empty(), "{errors:?}");
	let xml = xml::Document::parse(svg).unwrap();
	let body = doc.body();
	let root = build(&mut doc, body, &xml);
	(doc, root)
}

/// Size of the case's root `svg` in CSS px.
fn size(svg: &str) -> (u32, u32) {
	let xml = xml::Document::parse(svg).unwrap();
	let r = xml.root_element();
	let n = |a: &str| r.attribute(a).unwrap().parse::<u32>().unwrap();
	(n("width"), n("height"))
}

/// Renders `doc` at `now` into RGBA over white.
fn ours(gpu: &gfx::Gpu, doc: &mut Document, w: u32, h: u32, now: f64) -> gfx::Image {
	doc.set_viewport(w as f32, h as f32, SCALE);
	doc.update(now);
	let mut renderer = gfx::Renderer::new(gpu);
	let scene = doc.scene(gpu, &mut renderer).clone();
	renderer.render_to_image(gpu, &scene, &mut doc.fonts, w * 2, h * 2, SCALE, Rgba::WHITE)
}

/// Native CPU rendering of `svg` over white (opaque, so its premultiplied
/// pixels are also straight).
fn reference(doc: &mut Document, svg: &str, w: u32, h: u32) -> Vec<Rgba8> {
	let fonts = SvgFonts::of(&mut doc.fonts);
	let svg = Svg::parse(svg.as_bytes(), Some(&fonts)).unwrap();
	let bitmap = svg
		.rasterize(&RasterOptions {
			target: Target::Scale(SCALE),
			background: Some(Rgba::WHITE.to_rgba8()),
			..RasterOptions::default()
		})
		.unwrap();
	assert_eq!((bitmap.width, bitmap.height), (w * 2, h * 2));
	bitmap
		.pixels
		.into_iter()
		.map(|pixel| pixel.unpremultiply())
		.collect()
}

/// `(mean |Δ| over all pixels, mean |Δ| over pixels either side inked)` of
/// the RGB channels.
fn diff(a: &[Rgba8], b: &[Rgba8]) -> (f64, f64) {
	let (mut all, mut ink, mut inked) = (0u64, 0u64, 0u64);
	for (p, q) in a.iter().zip(b) {
		let (p, q) = (p.rgb().0, q.rgb().0);
		let d: u64 = p
			.iter()
			.zip(&q)
			.map(|(p, q)| u64::from(p.abs_diff(*q)))
			.sum();
		all += d;
		if p.iter().chain(&q).any(|&v| v < 250) {
			ink += d;
			inked += 1;
		}
	}
	let px = a.len() as f64;
	(all as f64 / px / 3.0, ink as f64 / inked.max(1) as f64 / 3.0)
}

/// Renders `svg` with the document at time `now` and `refsvg` (the same
/// picture in markup supported by the CPU renderer) with native rasterization,
/// saves both under `target/svg-tests/`, and asserts the mean differences stay
/// under `max_all` / `max_ink`.
fn check(
	gpu: &gfx::Gpu,
	name: &str,
	svg: &str,
	refsvg: &str,
	now: f64,
	max_all: f64,
	max_ink: f64,
) -> gfx::Image {
	let (w, h) = size(svg);
	let (mut doc, _) = document(svg);
	let image = ours(gpu, &mut doc, w, h, now);
	let refr = reference(&mut doc, refsvg, w, h);
	let out = Path::new("../../target/svg-tests");
	std::fs::create_dir_all(out).unwrap();
	stencil_image::write_png(
		&out.join(format!("{name}-ours.png")),
		image.width,
		image.height,
		&image.pixels,
	)
	.unwrap();
	stencil_image::write_png(&out.join(format!("{name}-ref.png")), w * 2, h * 2, &refr).unwrap();
	let (all, ink) = diff(&image.pixels, &refr);
	eprintln!("{name}: mean |Δ| {all:.3} (ink {ink:.2})");
	assert!(all <= max_all && ink <= max_ink, "{name}: mean |Δ| {all:.3} (ink {ink:.2})");
	image
}

fn gpu() -> Option<gfx::Gpu> {
	let gpu = gfx::Gpu::new().ok();
	if gpu.is_none() {
		eprintln!("no GPU; skipping");
	}
	gpu
}

/// The page's thread link: a gradient-stroked cubic with a `pathLength`
/// dash progress, its blurred glow, and the end dot.
const THREAD: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="240" height="140" viewBox="0 0 480 280">
<style>
.glow{fill:none;stroke:rgba(61,111,255,.22);stroke-width:5;filter:blur(3px)}
.core{fill:none;stroke-width:3;stroke-linecap:round}
.tg0{stop-color:rgb(61,111,255);stop-opacity:.85}
.tg1{stop-color:#78a0ff;stop-opacity:.55}
.end{fill:rgb(61,111,255)}
</style>
<g>
<defs><linearGradient id="tg-a" gradientUnits="userSpaceOnUse" x1="40" y1="220" x2="420" y2="50"><stop offset="0" class="tg0"/><stop offset="1" class="tg1"/></linearGradient></defs>
<path class="glow" pathLength="1" style="stroke-dasharray:0.7 1" d="M40,220 C200,230 300,50 420,50"/>
<path class="core" pathLength="1" style="stroke-dasharray:0.7 1" stroke="url(#tg-a)" d="M40,220 C200,230 300,50 420,50"/>
<circle class="end" r="5.2" cx="420" cy="50"/>
</g>
</svg>"#;

#[test]
fn thread_gradient_dash_and_glow() {
	let Some(gpu) = gpu() else { return };
	let refsvg = THREAD
		.replace("filter:blur(3px)", "filter:url(#blur)")
		.replace(
			"<defs>",
			r#"<defs><filter id="blur" filterUnits="userSpaceOnUse" x="-100" y="-100" width="700" height="500"><feGaussianBlur stdDeviation="3"/></filter>"#,
		);
	check(&gpu, "thread", THREAD, &refsvg, 0.0, 0.3, 8.0);
}

#[test]
fn circles_with_fill_opacity() {
	let Some(gpu) = gpu() else { return };
	let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="80" viewBox="0 0 200 80">
<style>.bead{fill:rgb(61,111,255)}</style>
<circle class="bead" r="6" cx="20" cy="40" fill-opacity="0.12"/>
<circle class="bead" r="9" cx="50" cy="40" fill-opacity="0.35"/>
<circle class="bead" r="12" cx="90" cy="40" fill-opacity="0.6"/>
<circle class="bead" r="15" cx="140" cy="40" fill-opacity="0.9"/>
<circle r="4" cx="180" cy="40" fill="#e0457b" stroke="#222" stroke-width="2"/>
</svg>"##;
	check(&gpu, "circles", svg, svg, 0.0, 0.2, 3.0);
}

#[test]
fn rails_with_stroke_opacity() {
	let Some(gpu) = gpu() else { return };
	let mut lines = String::new();
	for i in 0..12 {
		let a = i as f32 * 0.5;
		let (x1, y1) = (100.0 + 70.0 * a.cos(), 60.0 + 40.0 * a.sin());
		let (x2, y2) = (100.0 + 70.0 * (a + 0.5).cos(), 60.0 + 40.0 * (a + 0.5).sin());
		let o = 0.05 + 0.38 * (i as f32 / 11.0);
		write!(
			lines,
			r#"<line x1="{x1:.1}" y1="{y1:.1}" x2="{x2:.1}" y2="{y2:.1}" stroke-opacity="{o:.3}"/>"#
		)
		.unwrap();
	}
	let svg = format!(
		r#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="120" viewBox="0 0 200 120">
<style>line{{stroke:#1b1c20;stroke-width:1.5;stroke-linecap:round}}</style>{lines}</svg>"#
	);
	check(&gpu, "rails", &svg, &svg, 0.0, 0.2, 4.0);
}

#[test]
fn affine_strokes_and_miters_keep_their_full_layer_extents() {
	let Some(gpu) = gpu() else { return };
	let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="180" height="100">
<g opacity=".5"><path d="M10 10V90" transform="scale(4 1)" fill="none" stroke="red" stroke-width="10"/></g>
<g opacity=".5"><path d="M105 80L125 30L145 80" fill="none" stroke="blue" stroke-width="12" stroke-linejoin="miter"/></g>
</svg>"#;
	check(&gpu, "affine-stroke-extents", svg, svg, 0.0, 0.5, 3.0);
}

#[test]
fn group_transform() {
	let Some(gpu) = gpu() else { return };
	let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="140" viewBox="0 0 200 140">
<g transform="translate(100,70) rotate(30) scale(1.5)">
<rect x="-30" y="-20" width="60" height="40" rx="6" fill="#3d6fff" fill-opacity=".5"/>
<path d="M-20 10 L0 -30 L20 10 Z" fill="#e0457b"/>
<circle r="12" fill="none" stroke="#1b1c20" stroke-width="2"/>
</g>
<g transform="matrix(1 0 0.3 1 20 100)" opacity="0.5"><rect width="30" height="20" fill="#2fae74" stroke="#1b1c20" stroke-width="3" stroke-linejoin="round"/></g>
<defs><linearGradient id="bb" x2="0" y2="1"><stop offset="0" stop-color="#ffb000"/><stop offset="100%" stop-color="#3d6fff" stop-opacity="0.2"/></linearGradient></defs>
<rect x="150" y="90" width="40" height="40" rx="4" fill="url(#bb)"/>
<path d="M10 30 a15 10 30 1 1 40 0 A10 10 0 0 0 70 30 q10 -20 20 0 t20 0 s10 20 20 0" fill="none" stroke="#e0457b" stroke-width="2"/>
</svg>"##;
	check(&gpu, "group", svg, svg, 0.0, 0.3, 3.0);
}

#[test]
fn mask_reveals_filled_outline() {
	let Some(gpu) = gpu() else { return };
	let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="220" height="120" viewBox="0 0 220 120">
<style>.ink{fill:#5a3fd6}</style>
<defs><mask id="m1" maskUnits="userSpaceOnUse" x="0" y="0" width="220" height="120">
<path d="M20,80 L60,40 L110,70 L160,30 L200,60" fill="none" stroke="#fff" stroke-width="16" stroke-linecap="round" stroke-linejoin="round" pathLength="1" style="stroke-dasharray:1 1;stroke-dashoffset:0.45"/>
</mask></defs>
<path class="ink" mask="url(#m1)" d="M20,84 L60,44 L110,74 L160,34 L200,64 L200,56 L160,26 L110,66 L60,36 L20,76 Z"/>
</svg>"##;
	check(&gpu, "mask", svg, svg, 0.0, 0.3, 6.0);
}

/// SVG text fill, transforms and anchors. The CPU reference paints outlines,
/// whereas the atlas uses platform font smoothing. Off macOS, light hinting
/// snaps stems and baselines to whole pixels and mask gamma darkens edges, so
/// the edges differ more there; a misplaced run, anchor or fill still costs
/// tens per inked pixel.
#[test]
fn text_fill() {
	let Some(gpu) = gpu() else { return };
	let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="220" height="80" viewBox="0 0 220 80">
<style>.note text{font-family:Geist;fill:#5a3fd6;-webkit-font-smoothing:antialiased}</style>
<g class="note" transform="translate(20,40)"><text x="0" y="0" font-size="21">Hello ink</text><text x="0" y="24" font-size="14">second line</text></g>
<g class="note" transform="translate(150,30) rotate(-8)"><text x="0" y="0" font-size="16" text-anchor="middle">tilted</text></g>
</svg>"#;
	let (max_all, max_ink) = if cfg!(target_os = "macos") {
		(0.5, 8.0)
	} else {
		(0.6, 10.0)
	};
	check(&gpu, "text", svg, svg, 0.0, max_all, max_ink);
}

/// `clip-path: inset()` on a group clips against its fill box (the page's
/// ink-note reveal).
#[test]
fn group_clip_inset() {
	let Some(gpu) = gpu() else { return };
	let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="40" viewBox="0 0 100 40">
<g style="clip-path:inset(0 50% 0 0)"><rect x="10" y="10" width="80" height="20" fill="#000"/></g>
</svg>"##;
	let (mut doc, _) = document(svg);
	let image = ours(&gpu, &mut doc, 100, 40, 0.0);
	assert_eq!(image.pixel(40, 40), Rgba8([0, 0, 0, 255]), "left half painted");
	assert_eq!(image.pixel(140, 40), Rgba8([255, 255, 255, 255]), "right half clipped");
}

/// A path both filled and stroked (the plot's bars): the stroke outlines
/// the fill where it is, though the fill rasterizes the outline in device
/// space first.
#[test]
fn filled_path_stroke_coincides_with_fill() {
	let Some(gpu) = gpu() else { return };
	let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="60" viewBox="0 0 200 120">
<g transform="translate(10,0)"><path d="M10 20h60v80h-60Z M110 40h60v60h-60Z" fill="#000" stroke="#f00" stroke-width="2"/></g>
</svg>"##;
	let image = check(&gpu, "fill-stroke", svg, svg, 0.0, 0.3, 6.0);
	// User x 20 (CSS 10, device 20) is the first bar's left edge; device
	// y 60 is halfway down it.
	let Rgba8([r, g, _, _]) = image.pixel(20, 60);
	assert!(r > 200 && g < 60, "stroke on the left edge, got {:?}", image.pixel(20, 60));
	assert_eq!(image.pixel(50, 60), Rgba8([0, 0, 0, 255]), "fill inside");
	// The second bar's top edge: user y 40 → device 40, x 140 → device 140.
	let Rgba8([r, g, _, _]) = image.pixel(140, 40);
	assert!(r > 200 && g < 60, "stroke on the top edge, got {:?}", image.pixel(140, 40));
	assert_eq!(image.pixel(140, 10), Rgba8([255, 255, 255, 255]), "nothing above the bar");
}

/// `.threads .end{transition:opacity .4s}`: the dot fades with document
/// time.
#[test]
fn opacity_transition_advances_with_time() {
	let Some(gpu) = gpu() else { return };
	let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40" viewBox="0 0 40 40">
<style>.end{fill:#000;transition:opacity .4s linear}</style>
<circle class="end" r="15" cx="20" cy="20"/>
</svg>"#;
	let (mut doc, root) = document(svg);
	let dot = doc.children(root)[0];
	let _ = ours(&gpu, &mut doc, 40, 40, 0.0);
	doc.style(dot).set(Property::Opacity, 0.0);
	doc.update(0.0);
	let image = ours(&gpu, &mut doc, 40, 40, 200.0);
	let o = doc
		.node(dot)
		.style()
		.computed
		.number(Property::Opacity)
		.unwrap();
	assert!((o - 0.5).abs() < 0.02, "half-way opacity {o}");
	let Rgba8([r, ..]) = image.pixel(40, 40);
	assert!((120..=136).contains(&r), "center is half gray: {r}");
	let image = ours(&gpu, &mut doc, 40, 40, 400.0);
	assert_eq!(image.pixel(40, 40), Rgba8([255, 255, 255, 255]), "faded out");
}

/// `.threads .pulse{animation:flow 1.6s linear infinite}` moves the dash with
/// document time; compared against the CPU renderer at the equivalent offset.
#[test]
fn dashoffset_keyframes_advance_with_time() {
	let Some(gpu) = gpu() else { return };
	let animated = r#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="60" viewBox="0 0 200 60">
<style>@keyframes flow{from{stroke-dashoffset:1}to{stroke-dashoffset:0}}
.pulse{fill:none;stroke:#1b1c20;stroke-width:4;stroke-linecap:round;stroke-dasharray:.2 .8;animation:flow 1.6s linear infinite}</style>
<path class="pulse" pathLength="1" d="M10,30 C60,0 140,60 190,30"/>
</svg>"#;
	let (mut doc, root) = document(animated);
	let pulse = doc.children(root)[0];
	doc.set_viewport(200.0, 60.0, SCALE);
	doc.update(0.0);
	let offset = |doc: &Document| match doc
		.node(pulse)
		.style()
		.computed
		.get(Property::StrokeDashoffset)
	{
		stencil_ui::css::Value::Length(l) => format!("{l:?}"),
		other => format!("{other:?}"),
	};
	let start = offset(&doc);
	let image = ours(&gpu, &mut doc, 200, 60, 400.0);
	assert_ne!(start, offset(&doc), "dash offset moved");
	// 400 ms into 1.6 s: offset 0.75 of the normalized path length.
	let still = animated
		.replace("animation:flow 1.6s linear infinite", "stroke-dashoffset:.75")
		.replace("@keyframes flow{from{stroke-dashoffset:1}to{stroke-dashoffset:0}}", "");
	let out = Path::new("../../target/svg-tests");
	std::fs::create_dir_all(out).unwrap();
	stencil_image::write_png(
		&out.join("keyframes-ours.png"),
		image.width,
		image.height,
		&image.pixels,
	)
	.unwrap();
	let refr = reference(&mut doc, &still, 200, 60);
	stencil_image::write_png(&out.join("keyframes-ref.png"), 400, 120, &refr).unwrap();
	let (all, ink) = diff(&image.pixels, &refr);
	eprintln!("keyframes @400ms: mean |Δ| {all:.3} (ink {ink:.2})");
	assert!(all < 0.2 && ink < 6.0, "keyframes @400ms: mean |Δ| {all:.3} (ink {ink:.2})");
}

/// Per-frame attribute writes stay cheap: presentation attributes re-run only
/// the cascade (no re-match, no layout) and lose to author rules; geometry
/// attributes only repaint.
#[test]
fn attribute_writes_invalidate_minimally() {
	use stencil_ui::Dirty;
	let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="40" viewBox="0 0 100 40">
<style>line{stroke:#000}</style>
<line x1="0" y1="0" x2="10" y2="10" stroke="#f00"/>
</svg>"##;
	let (mut doc, root) = document(svg);
	let line = doc.children(root)[0];
	doc.update(0.0);
	assert!(!doc.layout().dirty);
	let stroke = |doc: &Document| doc.node(line).style().computed.color(Property::Stroke);
	assert_eq!(stroke(&doc).r(), 0.0, "the author rule beats the stroke attribute");

	doc.set_attr(line, "stroke-opacity", "0.25");
	let dirty = doc.node(line).dirty();
	assert!(dirty.contains(Dirty::CASCADE) && !dirty.contains(Dirty::STYLE), "{dirty:?}");
	doc.update(16.0);
	assert_eq!(
		doc.node(line)
			.style()
			.computed
			.number(Property::StrokeOpacity),
		Some(0.25)
	);
	assert!(!doc.layout().dirty, "no relayout");

	doc.set_attr(line, "x2", "50");
	let dirty = doc.node(line).dirty();
	assert!(
		dirty.contains(Dirty::PAINT)
			&& !dirty.intersects(Dirty::STYLE | Dirty::CASCADE | Dirty::LAYOUT)
	);
	assert!(doc.paint().dirty && !doc.layout().dirty);

	doc.remove_attr(line, "stroke-opacity");
	doc.update(32.0);
	assert_eq!(
		doc.node(line)
			.style()
			.computed
			.number(Property::StrokeOpacity),
		Some(1.0)
	);
}

/// Hit testing finds filled and stroked shapes and honors `pointer-events`.
#[test]
fn hit_testing_follows_geometry() {
	let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="40" viewBox="0 0 200 80">
<style>.off{pointer-events:none}</style>
<circle r="10" cx="30" cy="40" fill="#000"/>
<path d="M100 10 L180 70" fill="none" stroke="#000" stroke-width="8"/>
<circle class="off" r="10" cx="60" cy="40"/>
</svg>"##;
	let (mut doc, root) = document(svg);
	let [dot, line, off] = [0, 1, 2].map(|i| doc.children(root)[i]);
	doc.set_viewport(100.0, 40.0, 1.0);
	doc.update(0.0);
	let hit = |x, y| doc.hit_test(x, y);
	// viewBox scale 0.5: the dot is at (15, 20) with radius 5.
	assert_eq!(hit(15.0, 20.0), Some(dot));
	assert_eq!(hit(18.0, 23.0), Some(dot));
	// The stroke from (50, 5) to (90, 35), 4 px wide.
	assert_eq!(hit(70.0, 20.0), Some(line));
	assert_eq!(hit(70.0, 24.0), Some(root), "off the stroke: the svg box");
	assert_ne!(hit(30.0, 20.0), Some(off), "pointer-events: none");
}

/// `ui!` creates SVG elements by their SVG names.
#[test]
fn ui_macro_builds_svg_elements() {
	let mut ui = stencil_ui::Ui::<()>::new();
	let body = ui.body();
	let r = stencil_ui::ui!(ui, body =>
		<svg ref=svg viewBox="0 0 10 10">
			<defs>
				<linearGradient ref=grad id="g"><stop offset="0"/></linearGradient>
				<radialGradient/>
				<clipPath/>
				<pattern/>
				<symbol/>
				<marker/>
			</defs>
			<g transform="rotate(5)">
				<path ref=path d="M0 0L10 10"/><circle r="2"/><ellipse/>
				<line/><polygon/><polyline/><rect/><text><tspan>"hi"</tspan></text>
			</g>
			<use/>
			<mask/>
		</svg>
	);
	assert_eq!(ui.node(r.svg).tag(), Some(Tag::Svg));
	assert_eq!(ui.node(r.grad).tag(), Some(Tag::LinearGradient));
	assert_eq!(ui.node(r.path).tag(), Some(Tag::Path));
	assert_eq!(Tag::LinearGradient.name(), "linearGradient");
}

/// `filter: blur()` on a shape inside a translucent group scales with the
/// whole CTM: the viewBox (0.5x here) and CSS transforms above the `svg`
/// (2x), like the page's `.threads .glow` inside the camera-transformed world.
#[test]
fn glow_blur_scales_with_ctm_under_group_opacity() {
	let Some(gpu) = gpu() else { return };
	let inner = r##"<g opacity="0.6"><path d="M20,100 C80,110 120,20 180,20" fill="none" stroke="rgba(61,111,255,.5)" stroke-width="10" style="filter:blur(6px)"/><path d="M20,100 C80,110 120,20 180,20" fill="none" stroke="#3d6fff" stroke-width="2.5"/></g>"##;
	let svg = format!(
		r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="60" viewBox="0 0 200 120">{inner}</svg>"#
	);
	let (mut doc, root) = document(&svg);
	let wrap = doc.create(Tag::Div);
	doc.set_style(wrap, "transform:scale(2);transform-origin:0 0;width:100px;height:60px");
	let body = doc.body();
	doc.append(body, wrap);
	doc.append(wrap, root);
	let image = ours(&gpu, &mut doc, 200, 120, 0.0);
	let refsvg = format!(
		r#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="120" viewBox="0 0 200 120"><defs><filter id="b" filterUnits="userSpaceOnUse" x="-50" y="-50" width="300" height="220"><feGaussianBlur stdDeviation="6"/></filter></defs>{}</svg>"#,
		inner.replace("style=\"filter:blur(6px)\"", "filter=\"url(#b)\"")
	);
	let refr = reference(&mut doc, &refsvg, 200, 120);
	let out = Path::new("../../target/svg-tests");
	std::fs::create_dir_all(out).unwrap();
	stencil_image::write_png(
		&out.join("glowscale-ours.png"),
		image.width,
		image.height,
		&image.pixels,
	)
	.unwrap();
	stencil_image::write_png(&out.join("glowscale-ref.png"), 400, 240, &refr).unwrap();
	let (all, ink) = diff(&image.pixels, &refr);
	eprintln!("glowscale: mean |Δ| {all:.3} (ink {ink:.2})");
	assert!(all < 0.5 && ink < 3.0, "glowscale: mean |Δ| {all:.3} (ink {ink:.2})");
}

/// `getBoundingClientRect` of SVG content: the fill bounding box (no stroke,
/// exact curve extrema) through the CTM, the viewBox and CSS transforms; a
/// `g` unions its rendered children; non-rendered elements are empty.
#[test]
fn client_rects_are_transformed_object_bounding_boxes() {
	let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="50" viewBox="0 0 200 100">
<circle r="10" cx="40" cy="30" stroke="#000" stroke-width="6"/>
<g transform="translate(100,0)"><path d="M0 50 C0 0 100 0 100 50" stroke="#000" stroke-width="8"/><line x1="0" y1="80" x2="60" y2="90"/></g>
<g style="display:none"><circle r="5" cx="5" cy="5"/></g>
<defs><linearGradient id="a"><stop offset="0"/></linearGradient></defs>
</svg>"##;
	let (mut doc, root) = document(svg);
	let wrap = doc.create(Tag::Div);
	doc.set_style(
		wrap,
		"position:absolute;left:10px;top:20px;transform:scale(2);transform-origin:0 0",
	);
	let body = doc.body();
	doc.append(body, wrap);
	doc.append(wrap, root);
	doc.set_viewport(400.0, 300.0, 1.0);
	let kids = doc.children(root).to_vec();
	let (dot, g, hidden, defs) = (kids[0], kids[1], kids[2], kids[3]);
	let path = doc.children(g)[0];
	let close = |r: gfx::Rect, e: gfx::Rect| {
		assert!(
			(r.x - e.x).abs() < 0.01
				&& (r.y - e.y).abs() < 0.01
				&& (r.w - e.w).abs() < 0.01
				&& (r.h - e.h).abs() < 0.01,
			"{r:?} vs {e:?}"
		);
	};
	// user → CSS: ×0.5 (viewBox) ×2 (transform) = ×1, offset (10, 20).
	close(doc.rect(dot), gfx::Rect::new(40.0, 40.0, 20.0, 20.0));
	// Cubic extrema: y reaches 50 - 0.75·50 = 12.5.
	close(doc.rect(path), gfx::Rect::new(110.0, 32.5, 100.0, 37.5));
	close(doc.rect(g), gfx::Rect::new(110.0, 32.5, 100.0, 77.5));
	assert_eq!(doc.rect(doc.children(hidden)[0]), gfx::Rect::default());
	let stop = doc.children(doc.children(defs)[0])[0];
	assert_eq!(doc.rect(stop), gfx::Rect::default());
}

/// An `svg` a fraction of a px tall draws at its size wherever its box
/// falls. Boxes snap their edges to whole px, so the snapped box is a px
/// taller or shorter by where it sits; a `viewBox` stretched over that box
/// scaled the drawing up and down as it moved (a formula in a transcript
/// shrinking and growing as it scrolled).
#[test]
fn a_fractional_svg_keeps_its_size_as_it_moves() {
	let Some(gpu) = gpu() else {
		return;
	};
	let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" style="width:20.4px;height:16.4px;overflow:visible" viewBox="0 0 204 164">
<path d="M0 0H204V164H0Z" fill="#000"/>
</svg>"##;
	let (mut doc, root) = document(svg);
	let wrap = doc.create(Tag::Div);
	doc.set_style(wrap, "position:relative;left:4px");
	doc.append(doc.body(), wrap);
	doc.append(wrap, root);
	doc.set_viewport(32.0, 32.0, SCALE);
	let mut renderer = gfx::Renderer::new(&gpu);
	let want = 20.4 * 16.4 * f64::from(SCALE * SCALE);
	for (i, top) in [0.0, 0.125, 0.75].into_iter().enumerate() {
		doc.style(wrap).set(Property::Top, 4.0 + top);
		doc.update(i as f64 * 16.0);
		doc.scene(&gpu, &mut renderer);
		let (scene, fonts) = doc.last_frame();
		let image = renderer.render_to_image(&gpu, scene, fonts, 64, 64, SCALE, Rgba::WHITE);
		// Ink in device px²: black over white.
		let ink: f64 = image
			.pixels
			.iter()
			.map(|p| f64::from(255 - p.rgb().0[0]) / 255.0)
			.sum();
		assert!(
			(ink / want - 1.0).abs() < 0.01,
			"at top {top}: {ink:.1} device px² of ink, not {want:.1}"
		);
	}
}

/// Interior samples use CSS coordinates, away from antialiased edges.
fn sample(image: &gfx::Image, x: u32, y: u32) -> Rgba8 {
	image.pixel(x * 2, y * 2)
}

#[test]
fn basic_svg_shapes_follow_live_style_and_hit_geometry() {
	let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="45">
<style>.even{fill-rule:evenodd}</style>
<ellipse cx="14" cy="12" rx="11" ry="6" fill="#f00"/>
<polygon points="30,5 52,5 41,25" fill="#00f"/>
<polyline points="58,20 68,6 78,20" fill="none" stroke="#008000" stroke-width="4"/>
<path class="even" d="M84 4H98V24H84Z M87 8H95V20H87Z"/>
<rect x="10" y="29" width="20" height="12" fill="#00f" stroke="#f00" stroke-width="6" paint-order="stroke fill"/>
</svg>"##;
	let (mut doc, root) = document(svg);
	let [ellipse, polygon, polyline, even, ordered] = [0, 1, 2, 3, 4].map(|i| doc.children(root)[i]);
	doc.set_viewport(100.0, 45.0, SCALE);
	doc.update(0.0);
	assert_eq!(doc.hit_test(14.0, 12.0), Some(ellipse));
	assert_eq!(doc.hit_test(14.0, 20.0), Some(root));
	assert_eq!(doc.hit_test(41.0, 13.0), Some(polygon));
	assert_eq!(doc.hit_test(62.0, 14.0), Some(polyline));
	assert_eq!(doc.hit_test(90.0, 14.0), Some(root));
	assert_eq!(doc.hit_test(85.0, 14.0), Some(even));

	let Some(gpu) = gpu() else { return };
	let image = ours(&gpu, &mut doc, 100, 45, 0.0);
	assert_eq!(sample(&image, 14, 12), Rgba8([255, 0, 0, 255]));
	assert_eq!(sample(&image, 41, 13), Rgba8([0, 0, 255, 255]));
	assert_eq!(sample(&image, 12, 35), Rgba8([0, 0, 255, 255]));
	doc.remove_attr(ordered, "paint-order");
	let image = ours(&gpu, &mut doc, 100, 45, 16.0);
	assert_eq!(sample(&image, 12, 35), Rgba8([255, 0, 0, 255]));
}

#[test]
fn radial_gradient_inherits_stops_and_keeps_affine_focus() {
	let Some(gpu) = gpu() else { return };
	let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="110" height="62">
<defs>
 <radialGradient id="base" cx=".5" cy=".5" r=".5" spreadMethod="reflect">
  <stop offset="0" stop-color="#f00"/><stop offset="1" stop-color="#00f"/>
 </radialGradient>
 <radialGradient id="focus" href="#base" fx=".25" fy=".3" fr=".08"/>
</defs>
<g transform="translate(5 4) skewX(15)">
 <rect x="0" y="0" width="80" height="50" fill="url(#focus)"/>
</g>
<rect x="95" y="4" width="10" height="10" fill="url(#missing) #008000"/>
</svg>"##;
	let (mut doc, _) = document(svg);
	let image = ours(&gpu, &mut doc, 110, 62, 0.0);
	let Rgba8([red, _, blue, _]) = sample(&image, 29, 19);
	assert!(red > 225 && blue < 30, "the inherited gradient peaks at its transformed focus");
	let Rgba8([red, _, blue, _]) = sample(&image, 82, 29);
	assert!(blue > red, "the opposite edge is closer to the outer circle");
	assert_eq!(sample(&image, 99, 7), Rgba8([0, 128, 0, 255]));
}

#[test]
fn clip_rules_nested_clips_and_alpha_masks() {
	let Some(gpu) = gpu() else { return };
	let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="40">
<style>.donut{clip-rule:evenodd}.clipped{clip-path:url(#clip)} #alpha{mask-type:alpha}</style>
<defs>
 <clipPath id="strip" clipPathUnits="objectBoundingBox"><rect width=".7" height="1"/></clipPath>
 <clipPath id="clip" clipPathUnits="objectBoundingBox" clip-path="url(#strip)">
  <path class="donut" d="M0 0H1V1H0Z M.3 .3H.6V.7H.3Z"/>
 </clipPath>
 <mask id="alpha" x="0" y="0" width="1" height="1"><rect x="53" width="17" height="40" fill="#000"/></mask>
</defs>
<rect class="clipped" x="4" y="4" width="40" height="32" fill="#00f"/>
<rect x="53" y="4" width="40" height="32" fill="#f00" mask="url(#alpha)"/>
</svg>"##;
	let (mut doc, root) = document(svg);
	let image = ours(&gpu, &mut doc, 100, 40, 0.0);
	assert_eq!(sample(&image, 10, 20), Rgba8([0, 0, 255, 255]));
	assert_eq!(sample(&image, 20, 20), Rgba8([255, 255, 255, 255]), "even-odd clip hole");
	assert_eq!(sample(&image, 37, 20), Rgba8([255, 255, 255, 255]), "nested strip clip");
	assert_eq!(doc.hit_test(20.0, 20.0), Some(root));
	assert_eq!(sample(&image, 60, 20), Rgba8([255, 0, 0, 255]), "black has alpha");
	assert_eq!(sample(&image, 80, 20), Rgba8([255, 255, 255, 255]), "outside the alpha mask");
}

#[test]
fn svg_use_retargets_hits_and_viewports_clip_unless_visible() {
	let Some(gpu) = gpu() else { return };
	let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="110" height="40">
<defs><symbol id="icon" viewBox="0 0 10 10"><rect width="14" height="100%"/></symbol>
<use id="loop" href="#loop"/></defs>
<use x="5" y="5" width="20" height="20" fill="#f00" xlink:href="#icon"/>
<use href="#loop"/>
<svg x="35" y="5" width="20" height="20" viewBox="0 0 10 10"><rect width="100%" height="16" fill="#00f"/></svg>
<svg x="70" y="5" width="20" height="20" viewBox="0 0 10 10" overflow="visible"><rect width="16" height="100%" fill="#008000"/></svg>
</svg>"##;
	let (mut doc, root) = document(svg);
	let instance = doc.children(root)[1];
	let nested = doc.children(root)[3];
	let shape = doc.children(nested)[0];
	let image = ours(&gpu, &mut doc, 110, 40, 0.0);
	assert_eq!(sample(&image, 10, 10), Rgba8([255, 0, 0, 255]));
	assert_eq!(sample(&image, 28, 10), Rgba8([255, 255, 255, 255]), "symbol clips");
	assert_eq!(sample(&image, 41, 22), Rgba8([0, 0, 255, 255]));
	assert_eq!(sample(&image, 41, 30), Rgba8([255, 255, 255, 255]), "nested SVG clips");
	assert_eq!(sample(&image, 95, 10), Rgba8([0, 128, 0, 255]), "visible overflow");
	assert_eq!(doc.hit_test(10.0, 10.0), Some(instance));
	assert_eq!(doc.hit_test(28.0, 10.0), Some(root));
	assert_eq!(doc.hit_test(41.0, 22.0), Some(shape));
	assert_eq!(doc.hit_test(41.0, 30.0), Some(root));
}

#[test]
fn patterns_tile_inside_fill_and_stroke_and_markers_take_context_paint() {
	let Some(gpu) = gpu() else { return };
	let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="90" height="55">
<defs>
 <pattern id="cells" patternUnits="userSpaceOnUse" width="8" height="8" viewBox="0 0 2 2">
  <rect width="1" height="2" fill="#00f"/>
 </pattern>
 <pattern id="tile" href="#cells" patternTransform="translate(2 0)"/>
 <marker id="arrow" markerUnits="userSpaceOnUse" markerWidth="8" markerHeight="8"
  viewBox="0 0 8 8" refX="0" refY="4" orient="auto-start-reverse">
  <polygon points="0,0 8,4 0,8" fill="context-stroke"/>
 </marker>
</defs>
<rect x="2" y="2" width="35" height="20" fill="url(#tile)"/>
<path d="M2 28H37" stroke="url(#tile)" stroke-width="4"/>
<line x1="20" y1="42" x2="53" y2="42" stroke="#008000" stroke-width="2" marker="url(#arrow)"/>
</svg>"##;
	let (mut doc, _) = document(svg);
	let image = ours(&gpu, &mut doc, 90, 55, 0.0);
	for y in [12, 28] {
		assert_eq!(sample(&image, 12, y), Rgba8([0, 0, 255, 255]));
		assert_eq!(sample(&image, 16, y), Rgba8([255, 255, 255, 255]));
	}
	assert_eq!(
		sample(&image, 12, 25),
		Rgba8([255, 255, 255, 255]),
		"pattern stops at stroke coverage"
	);
	assert_eq!(sample(&image, 16, 42), Rgba8([0, 128, 0, 255]), "start marker reverses");
	assert_eq!(sample(&image, 57, 42), Rgba8([0, 128, 0, 255]), "end marker points forward");
}

#[test]
fn svg_tspan_positions_baselines_and_glyph_strokes() {
	let Some(gpu) = gpu() else { return };
	// A 2px stroke nearly covers Geist's 24px H stems in the default
	// fill-then-stroke order.
	let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="90" height="50">
<text font-family="Geist" font-size="x-large" fill="#00f" x="3" y="34">H<tspan x="38" y="8"
 dx="2" dy="2" dominant-baseline="text-top" fill="#f00" stroke="#008000" stroke-width="1"
 opacity=".75">H<tspan dx="4" fill="none">I</tspan></tspan></text>
</svg>"##;
	let (mut doc, root) = document(svg);
	let image = ours(&gpu, &mut doc, 90, 50, 0.0);
	let text = doc.children(root)[0];
	assert_eq!(doc.node(text).style().computed.font_size(), 24.0);
	let span = doc
		.children(text)
		.iter()
		.copied()
		.find(|&node| doc.node(node).tag() == Some(Tag::Tspan))
		.unwrap();
	let bounds = doc.rect(span);
	assert!(!bounds.is_empty(), "the positioned span has its own bounds");
	assert_eq!(doc.hit_test(bounds.x + 2.0, bounds.center().y), Some(span));
	let any = |xs: std::ops::Range<u32>, ys: std::ops::Range<u32>, color: fn(Rgba8) -> bool| {
		ys.flat_map(|y| xs.clone().map(move |x| (x, y)))
			.any(|(x, y)| color(sample(&image, x, y)))
	};
	assert!(any(3..25, 16..34, |Rgba8([r, g, b, _])| b > r.max(g)), "parent uses its own paint");
	assert!(
		any(41..58, 12..33, |Rgba8([r, g, b, _])| r > 200 && g < 145 && b < 145),
		"tspan fill sits below the text-top baseline"
	);
	assert!(
		any(40..75, 12..33, |Rgba8([r, g, b, _])| g > r.max(b) && r > 25),
		"glyph stroke is green and inherits group opacity"
	);
	assert!(
		!any(38..78, 0..8, |Rgba8([r, g, b, _])| r.min(g).min(b) < 230),
		"no glyph ink above the top baseline"
	);
}
