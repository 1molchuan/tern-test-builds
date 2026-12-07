use std::{path::Path, sync::Arc};

use stencil_math::Affine2;
use stencil_path::PathBuilder;
use stencil_svg::{Font, FontFamily, FontStretch, TextFlow, TypesetSpan};
use stencil_text::FontSystem;

use crate::{RasterOptions, Svg, SvgFonts, probe};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../text/tests/fixtures");

fn fixture_fonts() -> FontSystem {
	let mut fonts = FontSystem::new();
	fonts.load_dir(Path::new(FIXTURES));
	fonts
}

#[test]
fn text_detection_needs_a_text_element() {
	assert!(SvgFonts::draws_text(b"<svg><text>a</text></svg>"));
	assert!(SvgFonts::draws_text(b"<svg:text>"), "prefixed elements count");
	assert!(SvgFonts::draws_text(&[0x1f, 0x8b, 8]), "SVGZ is not inflated to look");
	assert!(!SvgFonts::draws_text(b"<svg><rect class='text'/></svg>"));
	assert!(!SvgFonts::draws_text(b"<svg><texture id='prefix:text'/></svg>"));
}

#[test]
fn typesetting_uses_host_fallback_and_outlines() {
	let typesetter = SvgFonts::from_system(fixture_fonts()).typesetter();
	let text = "A\u{F121}B";
	let font = Font { families: vec![FontFamily::Named("Geist".to_owned())], ..Font::default() };
	let span = TypesetSpan {
		range:          0..text.len(),
		font:           &font,
		size:           16.0,
		letter_spacing: 0.0,
		word_spacing:   0.0,
		small_caps:     false,
	};
	let mut glyphs = Vec::new();
	typesetter.typeset(text, &[span], TextFlow::default(), &mut glyphs);
	let [a, icon, b] = glyphs.as_slice() else {
		panic!("expected one glyph per cluster");
	};
	assert_eq!([a.cluster, icon.cluster, b.cluster], [0, 1, 4]);
	assert_eq!(a.face, b.face);
	assert_ne!(a.face, icon.face);
	assert_ne!(icon.glyph, 0);

	let mut path = PathBuilder::default();
	typesetter.outline(a.face, a.glyph, 16.0, Affine2::IDENTITY, &mut path);
	let path = path.finish().expect("the letter A has an outline");
	assert!(path.bounds().y < 0.0);
}

#[test]
fn fallback_family_keeps_requested_families_first() {
	let typesetter = SvgFonts::from_system(fixture_fonts())
		.with_generic("monospace", "Ioskeley Mono Term")
		.with_fallback("Geist")
		.typesetter();
	let face = |families| {
		let font = Font { families, ..Font::default() };
		let span = TypesetSpan {
			range:          0..1,
			font:           &font,
			size:           16.0,
			letter_spacing: 0.0,
			word_spacing:   0.0,
			small_caps:     false,
		};
		let mut glyphs = Vec::new();
		typesetter.typeset("A", &[span], TextFlow::default(), &mut glyphs);
		glyphs[0].face
	};
	let missing = FontFamily::Named("Stencil Missing Test Family".to_owned());
	let geist = face(vec![FontFamily::Named("Geist".to_owned())]);
	let mono = face(vec![FontFamily::Monospace]);
	assert_ne!(geist, mono);
	assert_eq!(face(vec![missing.clone()]), geist);
	assert_eq!(face(vec![missing, FontFamily::Monospace]), mono);
}

#[test]
fn stretch_does_not_scale_a_face_without_width_variants() {
	let typesetter = SvgFonts::from_system(fixture_fonts()).typesetter();
	let probe = |stretch| {
		let mut glyphs = Vec::new();
		let font =
			Font { families: vec![FontFamily::Named("Geist".into())], stretch, ..Font::default() };
		typesetter.typeset(
			"Text",
			&[TypesetSpan {
				range:          0..4,
				font:           &font,
				size:           40.0,
				letter_spacing: 0.0,
				word_spacing:   0.0,
				small_caps:     false,
			}],
			TextFlow::default(),
			&mut glyphs,
		);
		glyphs
			.into_iter()
			.map(|glyph| (glyph.face, glyph.advance))
			.collect::<Vec<_>>()
	};
	let normal = probe(FontStretch::Normal);
	assert!(normal.iter().any(|&(_, advance)| advance > 0.0));
	assert_eq!(probe(FontStretch::ExtraCondensed), normal);
}

#[test]
fn parse_draws_text_and_an_embedded_png() {
	let markup = br#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="32">
		<text x="4" y="25" font-family="Geist" font-size="20">SVG</text>
		<image x="64" y="4" width="8" height="8" href="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgYPj/HwADAgH/5ncLrgAAAABJRU5ErkJggg=="/>
	</svg>"#;
	let fonts = SvgFonts::from_system(fixture_fonts());
	let svg = Svg::parse(markup, Some(&fonts)).unwrap();
	assert_eq!(probe(markup), Some(svg.size()));

	let bitmap = svg.rasterize(&RasterOptions::default()).unwrap();
	assert_eq!((bitmap.width, bitmap.height), (80, 32));
	assert!(
		bitmap
			.pixels
			.as_chunks::<80>()
			.0
			.iter()
			.any(|row| row[..64].iter().any(|p| p.0[3] != 0)),
		"text must draw ink"
	);
	assert_eq!(bitmap.pixels[(8 * bitmap.width + 68) as usize].0, [0, 0, 255, 255]);
}

#[test]
fn svg_fonts_are_shared_until_a_face_is_registered() {
	let mut fonts = fixture_fonts();
	let before = SvgFonts::of(&mut fonts).typesetter();
	let same = SvgFonts::of(&mut fonts).typesetter();
	assert!(Arc::ptr_eq(&before, &same));

	fonts
		.add_face(
			"Another family",
			&Path::new(FIXTURES).join("GeistVariable.ttf"),
			(100.0, 900.0),
			false,
		)
		.unwrap();
	let after = SvgFonts::of(&mut fonts).typesetter();
	assert!(!Arc::ptr_eq(&before, &after));
}
