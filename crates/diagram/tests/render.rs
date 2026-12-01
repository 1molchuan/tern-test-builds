//! Every mermaid source the web prototype can render lays out in both kit
//! themes and rasterizes; labels measure in their own advances, and colors
//! and link patterns follow the theme and the source.

use std::path::Path;

use stencil_color::Rgba8;
use stencil_diagram::{Fonts, Parsed, Theme, render};
use stencil_math::Size;

/// The kit's themes, named.
const THEMES: [(&str, Theme); 2] = [("light", Theme::LIGHT), ("dark", Theme::DARK)];

fn fixtures() -> Vec<(String, String)> {
	let dir = Path::new("tests/fixtures");
	let mut out: Vec<(String, String)> = std::fs::read_dir(dir)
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

fn fonts_dir() -> &'static Path {
	Path::new("../text/tests/fixtures")
}

#[test]
fn every_fixture_renders_and_rasterizes_in_both_themes() {
	let fixtures = fixtures();
	assert!(!fixtures.is_empty(), "no fixtures found");
	let fonts = Fonts::load(fonts_dir());
	let mut failures = Vec::new();
	for (name, source) in &fixtures {
		for (theme_name, theme) in &THEMES {
			let label = format!("{name} ({theme_name})");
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
	let fonts = Fonts::load(fonts_dir());
	for (name, theme) in &THEMES {
		let diagram = render("graph LR\n  A --> B", theme, &fonts).expect("renders");
		let parsed = Parsed::new(&diagram, &fonts).expect("parses");
		let paper = Rgba8::from(theme.paper);
		let raster = parsed.rasterize_on(2.0, paper).expect("rasterizes");
		let bg = paper.premultiply();
		assert_eq!(raster.pixels[0], bg, "{name}: the corner shows the background");
		assert!(raster.pixels.iter().all(|px| px.0[3] == 255), "{name}: every pixel is opaque");
		assert!(raster.pixels.iter().any(|&px| px != bg), "{name}: the diagram is drawn");
	}
}

#[test]
fn standalone_svgs_draw_their_labels_without_fonts() {
	let fonts = Fonts::load(fonts_dir());
	let diagram = render("graph LR\n  Alpha --> Beta", &Theme::DARK, &fonts).expect("renders");
	let parsed = Parsed::new(&diagram, &fonts).expect("parses");
	let paper = Rgba8::from(Theme::DARK.paper);
	let svg = parsed.to_svg(paper);
	assert!(!svg.contains("<text"), "labels are outlines");
	let drawn = stencil_image::svg::Svg::parse(svg.as_bytes()).expect("standalone SVG parses");
	assert_eq!(drawn.size(), Size::new(diagram.width, diagram.height));
	let limits = stencil_image::Limits { side: 4096, pixels: 16_000_000 };
	let raster = drawn.rasterize(1.0, None, limits).expect("rasterizes");
	let bg = paper.premultiply();
	assert_eq!(raster.pixels[0], bg, "the backdrop fills the corner");
	assert!(raster.pixels.iter().all(|px| px.0[3] == 255), "opaque");
	assert!(raster.pixels.iter().any(|&px| px != bg), "the diagram is drawn");
}

/// A source's light accent class and its accent links (`classDef accent`,
/// `linkStyle … stroke:#3b6cff`) draw in the theme's accent, whatever it is.
#[test]
fn the_accent_class_and_links_take_the_theme_accent() {
	let source = std::fs::read_to_string("tests/fixtures/review-auth-flow-excerpt.mmd")
		.expect("review fixture");
	let fonts = Fonts::load(fonts_dir());
	let theme = Theme { accent: Rgba8([0xff, 0x00, 0x88, 0xff]), ..Theme::LIGHT };
	let diagram = render(&source, &theme, &fonts).expect("renders");
	assert!(!diagram.svg.contains("#eef3ff"), "the source's light accent fill is themed");
	let accent_links = diagram
		.svg
		.split("<path")
		.skip(1)
		.map(|path| &path[..path.find('>').unwrap_or(path.len())])
		.filter(|tag| tag.contains("flowchart-link") && tag.contains("stroke:#ff0088"))
		.count();
	assert_eq!(accent_links, 3, "links 1, 2 and 4 are the source's accent links");
}

/// A source's theme directive cannot recolor the diagram: it wears the
/// host's theme.
#[test]
fn theme_directives_do_not_recolor() {
	let fonts = Fonts::load(fonts_dir());
	let source = "%%{init: {\"theme\": \"forest\", \"themeVariables\": {\"primaryColor\": \
	              \"#ff0000\", \"lineColor\": \"#00ff00\"}}}%%\nflowchart LR\n  A --> B";
	let diagram = render(source, &Theme::DARK, &fonts).expect("renders");
	for color in ["#ff0000", "#00ff00"] {
		assert!(!diagram.svg.to_ascii_lowercase().contains(color), "{color} leaked in");
	}
}

/// Links draw solid unless the source dashes them (`-.->`).
#[test]
fn links_keep_the_pattern_their_source_gives_them() {
	let fonts = Fonts::load(fonts_dir());
	let diagram = render("flowchart LR\n  A --> B\n  B -.-> C\n  C --> D", &Theme::LIGHT, &fonts)
		.expect("renders");
	let parsed = Parsed::new(&diagram, &fonts).expect("parses");
	fn dashed(group: &usvg::Group) -> usize {
		group
			.children()
			.iter()
			.map(|node| match node {
				usvg::Node::Group(group) => dashed(group),
				usvg::Node::Path(path) => usize::from(
					path
						.stroke()
						.is_some_and(|stroke| stroke.dasharray().is_some()),
				),
				_ => 0,
			})
			.sum()
	}
	assert_eq!(dashed(parsed.tree().root()), 1, "only the dotted link is dashed");
}

/// A node's box fits its label in its own advances: eight wide letters make a
/// wider box than eight narrow ones.
#[test]
fn node_boxes_fit_proportional_labels() {
	let fonts = Fonts::load(fonts_dir());
	let width = |label: &str| {
		render(&format!("flowchart LR\n  A[{label}]"), &Theme::LIGHT, &fonts)
			.expect("renders")
			.node_box(|id| id.contains("-A-"))
			.expect("node A")
			.w
	};
	let (wide, narrow) = (width("WWWWWWWW"), width("iiiiiiii"));
	// Geist's W is 0.945em and its i 0.244em: 5.6em apart at the 13px label
	// size.
	assert!((60.0..85.0).contains(&(wide - narrow)), "{wide} vs {narrow}");
}

/// Chinese labels draw in the face the text stack falls back to for them (a
/// system CJK font such as `PingFang` SC, or Hiragino Sans where `PingFang`'s
/// outlines are `hvgl`) instead of Geist's `.notdef` (it has no CJK) or
/// nothing, and node boxes fit that face's advances. Without an installed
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
	let fonts = Fonts::load(fonts_dir());
	let diagram = |label: &str| {
		render(&format!("flowchart LR\n  A[{label}]"), &Theme::LIGHT, &fonts).expect("renders")
	};
	let width = |label: &str| {
		diagram(label)
			.node_box(|id| id.contains("-A-"))
			.expect("node A")
			.w
	};
	// Six ideographs about an em wide where Geist's lowercase takes about
	// 0.55em, at the 13px label size.
	let wider = width("客户端/浏览器") - width("abcdef/");
	assert!((25.0..50.0).contains(&wider), "CJK labels widen their box by {wider}px");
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
	let fonts = Fonts::load(fonts_dir());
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
	let diagram = render(source, &Theme::LIGHT, fonts).expect("renders");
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
	let fonts = Fonts::load(fonts_dir());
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
	let fonts = Fonts::load(fonts_dir());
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
