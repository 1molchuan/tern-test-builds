//! Every mermaid source the web prototype can render lays out in both themes
//! and rasterizes.

use std::path::{Path, PathBuf};

use stencil_diagram::{Fonts, Parsed, Theme, render};
use stencil_math::Size;

fn fixtures() -> Vec<(String, String)> {
	let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
	let mut out: Vec<(String, String)> = std::fs::read_dir(&dir)
		.expect("fixtures dir is readable")
		.map(|entry| entry.expect("fixture entry").path())
		.filter(|path| path.extension().is_some_and(|ext| ext == "mmd"))
		.map(|path| {
			let name = path
				.file_stem()
				.expect("fixture name")
				.to_string_lossy()
				.into_owned();
			let source = std::fs::read_to_string(&path).expect("fixture is UTF-8");
			(name, source)
		})
		.collect();
	out.sort();
	out
}

fn fonts_dir() -> PathBuf {
	Path::new(env!("CARGO_MANIFEST_DIR")).join("../text/tests/fixtures")
}

#[test]
fn every_fixture_renders_and_rasterizes_in_both_themes() {
	let fixtures = fixtures();
	assert!(!fixtures.is_empty(), "no fixtures found");
	let fonts = Fonts::load(&fonts_dir());
	let mut failures = Vec::new();
	for (name, source) in &fixtures {
		for theme in Theme::ALL {
			let label = format!("{name} ({})", theme.name());
			let diagram = match render(source, theme, &fonts) {
				Ok(diagram) => diagram,
				Err(err) => {
					failures.push(format!("{label}: render: {err}"));
					continue;
				},
			};
			if diagram.width <= 0.0 || diagram.height <= 0.0 {
				failures.push(format!("{label}: size {}x{}", diagram.width, diagram.height));
				continue;
			}
			if diagram.svg.contains("<foreignObject") {
				failures.push(format!("{label}: SVG still contains <foreignObject>"));
			}
			match Parsed::new(&diagram, &fonts).and_then(|parsed| parsed.rasterize(2.0)) {
				Ok(raster) => {
					let expected = raster.width as usize * raster.height as usize;
					if raster.width == 0 || raster.height == 0 || raster.pixels.len() != expected {
						failures.push(format!(
							"{label}: raster {}x{} with {} pixels",
							raster.width,
							raster.height,
							raster.pixels.len()
						));
					} else if raster.pixels.iter().all(|px| px.0[3] == 0) {
						failures.push(format!("{label}: raster is fully transparent"));
					} else if raster.pixels[0].0[3] != 0 {
						// The page's card shows through outside the diagram's shapes.
						failures.push(format!("{label}: background is not transparent"));
					}
				},
				Err(err) => failures.push(format!("{label}: rasterize: {err}")),
			}
		}
	}
	assert!(failures.is_empty(), "diagram failures:\n{}", failures.join("\n"));
}

#[test]
fn rasters_on_a_background_are_opaque_in_the_theme_background() {
	let fonts = Fonts::load(&fonts_dir());
	for theme in Theme::ALL {
		let diagram = render("graph LR\n  A --> B", theme, &fonts).expect("renders");
		let parsed = Parsed::new(&diagram, &fonts).expect("parses");
		let raster = parsed
			.rasterize_on(2.0, theme.background())
			.expect("rasterizes");
		let bg = theme.background().premultiply();
		assert_eq!(raster.pixels[0], bg, "{}: the corner shows the background", theme.name());
		assert!(
			raster.pixels.iter().all(|px| px.0[3] == 255),
			"{}: every pixel is opaque",
			theme.name()
		);
		assert!(raster.pixels.iter().any(|&px| px != bg), "{}: the diagram is drawn", theme.name());
	}
}

#[test]
fn standalone_svgs_draw_their_labels_without_fonts() {
	let fonts = Fonts::load(&fonts_dir());
	let diagram = render("graph LR\n  Alpha --> Beta", Theme::Dark, &fonts).expect("renders");
	let parsed = Parsed::new(&diagram, &fonts).expect("parses");
	let svg = parsed.to_svg(Theme::Dark.background());
	assert!(!svg.contains("<text"), "labels are outlines");
	let drawn = stencil_image::svg::Svg::parse(svg.as_bytes()).expect("standalone SVG parses");
	assert_eq!(drawn.size(), Size::new(diagram.width, diagram.height));
	let limits = stencil_image::Limits { side: 4096, pixels: 16_000_000 };
	let raster = drawn.rasterize(1.0, None, limits).expect("rasterizes");
	let bg = Theme::Dark.background().premultiply();
	assert_eq!(raster.pixels[0], bg, "the backdrop fills the corner");
	assert!(raster.pixels.iter().all(|px| px.0[3] == 255), "opaque");
	assert!(raster.pixels.iter().any(|&px| px != bg), "the diagram is drawn");
}

#[test]
fn dark_theme_restyles_the_accent_class_and_links() {
	let source = std::fs::read_to_string(
		Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/review-auth-flow-excerpt.mmd"),
	)
	.expect("review fixture");
	let fonts = Fonts::load(&fonts_dir());
	let light = render(&source, Theme::Light, &fonts).expect("light render");
	let dark = render(&source, Theme::Dark, &fonts).expect("dark render");
	assert!(light.svg.contains("#eef3ff"), "light keeps the page's accent fill");
	assert!(dark.svg.contains("#0d1a36"), "dark swaps in the themed() accent fill");
	// Links 1,2 are solid accents, 4 is a dashed accent, 0 and 3 are plain
	// dotted links.
	let links = |svg: &str, tail: &str| svg.matches(tail).count();
	assert_eq!(links(&light.svg, "stroke-dasharray:none\""), 2, "solid accent links");
	assert_eq!(links(&light.svg, "stroke-dasharray:3 3\""), 1, "dashed accent link");
	assert_eq!(links(&light.svg, "stroke-dasharray:2 3\""), 2, "plain dotted links");
	assert_eq!(links(&light.svg, "stroke:#4f9bff\""), 0, "light keeps accent link color");
	assert_eq!(links(&dark.svg, "stroke:#4f9bff\""), 3, "dark recolors every accent link");
}

/// viewBox size mermaid 11.16 gives each fixture in Chrome with the page's
/// config (light theme), captured from the prototype's own `mermaid.min.js`.
const CHROME_VIEW_BOXES: &[(&str, f32, f32)] = &[
	("auth-request-flow-v1", 1308.47, 409.053),
	("auth-request-flow-v2", 1736.19, 416.139),
	("billing-request-flow-v1", 1211.34, 206.875),
	("billing-request-flow-v2", 1461.42, 262.625),
	("caching-sequence", 981.0, 407.0),
	("doc-auth-architecture-login-flow", 723.423, 241.31),
	("doc-auth-audit-unthrottled-login", 1280.0, 364.0),
	("doc-incident-0412-root-cause", 830.0, 269.0),
	("review-auth-flow-excerpt", 783.94, 124.75),
	("seed-request-flow", 878.17, 343.669),
	("seed-session-lifecycle", 580.205, 407.25),
	("token-bucket", 347.99, 477.0),
];

/// Text metrics, label layout and spacing drive every diagram's extent, so
/// the viewBox pins the whole layout to Chrome's (within a tenth of a px).
#[test]
fn layout_matches_chrome_view_boxes() {
	let sources: std::collections::HashMap<String, String> = fixtures().into_iter().collect();
	let fonts = Fonts::load(&fonts_dir());
	let mut mismatches = Vec::new();
	for &(name, width, height) in CHROME_VIEW_BOXES {
		let source = sources
			.get(name)
			.unwrap_or_else(|| panic!("fixture {name} exists"));
		let diagram = render(source, Theme::Light, &fonts).expect("fixture renders");
		if (diagram.width - width).abs() > 0.1 || (diagram.height - height).abs() > 0.1 {
			mismatches.push(format!(
				"{name}: {}x{} (Chrome {width}x{height})",
				diagram.width, diagram.height
			));
		}
	}
	assert!(mismatches.is_empty(), "viewBox drift:\n{}", mismatches.join("\n"));
}

/// Chinese labels draw in the face the text stack falls back to for them (a
/// system CJK font such as `PingFang` SC, or Hiragino Sans where `PingFang`'s
/// outlines are `hvgl`) instead of Ioskeley Mono's `.notdef` (it has no CJK)
/// or nothing, and node boxes fit that face's advances. Without an installed
/// CJK font resvg can draw there is nothing to fall back to, and nothing to
/// check.
#[test]
fn cjk_labels_draw_and_measure_in_the_fallback_face() {
	let style = stencil_text::TextStyle::default();
	if stencil_text::FontSystem::new()
		.drawable_face_for_char(&style, '客')
		.is_none()
	{
		return;
	}
	let fonts = Fonts::load(&fonts_dir());
	let diagram = |label: &str| {
		render(&format!("flowchart LR\n  A[{label}]"), Theme::Light, &fonts).expect("renders")
	};
	let width = |label: &str| {
		diagram(label)
			.node_box(|id| id.contains("-A-"))
			.expect("node A")
			.w
	};
	// Six ideographs about an em wide where Ioskeley Mono's glyphs take 0.6em,
	// at the 12.5px label size.
	let wider = width("客户端/浏览器") - width("abcdef/");
	assert!((20.0..40.0).contains(&wider), "CJK labels widen their box by {wider}px");
	// Equally wide labels of different ideographs: only drawn glyphs differ
	// (tofu boxes all look alike).
	let pixels = |label: &str| {
		Parsed::new(&diagram(label), &fonts)
			.and_then(|parsed| parsed.rasterize(2.0))
			.expect("rasterizes")
			.pixels
	};
	assert!(pixels("客户端") != pixels("浏览器"), "ideographs draw as tofu");
}

/// Mermaid reads participant ids such as `Box` or `End User` (`end`) as
/// keywords outside their declaration and rejects the diagram; it draws as if
/// they had keyword-free ids, under their own names and in their order.
#[test]
fn sequence_participants_named_like_keywords_draw_as_if_renamed() {
	let fonts = Fonts::load(&fonts_dir());
	let keywords = pixels(
		&fonts,
		"sequenceDiagram
  User->>End User: sign in
  participant Box as cloud box
  End User->>Box: poll
  Note over End User,Box: polling
  Box-->>User: done",
	);
	let renamed = pixels(
		&fonts,
		"sequenceDiagram
  participant User
  participant EU as End User
  User->>EU: sign in
  participant B as cloud box
  EU->>B: poll
  Note over EU,B: polling
  B-->>User: done",
	);
	assert!(keywords == renamed, "keyword-named participants draw differently");
}

/// Rasterizes `source` at 1x in the light theme.
fn pixels(fonts: &Fonts, source: &str) -> (u32, u32, Vec<stencil_color::PremulRgba8>) {
	let diagram = render(source, Theme::Light, fonts).expect("renders");
	let raster = Parsed::new(&diagram, fonts)
		.and_then(|parsed| parsed.rasterize(1.0))
		.expect("rasterizes");
	(raster.width, raster.height, raster.pixels)
}

/// Mermaid ends a sequence statement at `;` and at a line break, so it
/// rejects message text holding one; the text draws whole, while a `;`
/// before another message still separates the two.
#[test]
fn sequence_text_with_semicolons_and_wrapped_lines_draws_whole() {
	let fonts = Fonts::load(&fonts_dir());
	let lenient = pixels(
		&fonts,
		"sequenceDiagram
  A->>B: BEGIN; write row; COMMIT
  Note over B: parse; validate
  B-->>A: wrapped
      <input>…</input>
  A->>B: hi; B->>A: yo",
	);
	let escaped = pixels(
		&fonts,
		"sequenceDiagram
  A->>B: BEGIN#59; write row#59; COMMIT
  Note over B: parse#59; validate
  B-->>A: wrapped<br/><input>…</input>
  A->>B: hi
  B->>A: yo",
	);
	assert!(lenient == escaped, "sequence text draws differently from its escaped form");
}

/// Mermaid rejects flowchart labels holding reserved characters unquoted,
/// inline edge labels holding their link's stroke, and links to subgraph ids
/// with spaces; they draw as their quoted and joined forms.
#[test]
fn flowchart_labels_with_reserved_characters_draw_quoted() {
	let fonts = Fonts::load(&fonts_dir());
	let lenient = pixels(
		&fonts,
		"flowchart LR
  subgraph Remote Host [Host (Linux)]
    A[locals() & \"quotes\"] -->|_client()| B[(name@rev)]
  end
  B -. via agent.py .-> C{e^{iπ}}
  C --> Remote Host",
	);
	let quoted = pixels(
		&fonts,
		"flowchart LR
  subgraph Remote_Host [\"Host (Linux)\"]
    A[\"locals() & #quot;quotes#quot;\"] -->|\"_client()\"| B[(\"name@rev\")]
  end
  B -.->|\"via agent.py\"| C{\"e^{iπ}\"}
  C --> Remote_Host",
	);
	assert!(lenient == quoted, "flowchart labels draw differently from their quoted form");
}

/// Node boxes of the auth architecture figure as Chrome lays them out:
/// labels measured at `12.5px` with the page's letter spacing.
#[test]
fn node_boxes_match_chrome() {
	let source = std::fs::read_to_string(
		Path::new(env!("CARGO_MANIFEST_DIR"))
			.join("tests/fixtures/doc-auth-architecture-login-flow.mmd"),
	)
	.expect("doc fixture");
	let diagram = render(&source, Theme::Light, &Fonts::load(&fonts_dir())).expect("renders");
	for (id, chrome) in
		[("-login-", [197.98, 94.81, 181.69, 38.75]), ("-session-", [433.04, 181.63, 114.59, 38.75])]
	{
		let found = diagram
			.node_box(|node| node.contains(id))
			.expect("node exists");
		for (ours, theirs) in [found.x, found.y, found.w, found.h].into_iter().zip(chrome) {
			assert!((ours - theirs).abs() < 0.05, "{id}: {found:?} vs Chrome {chrome:?}");
		}
	}
}
