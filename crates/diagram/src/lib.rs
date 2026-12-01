//! Mermaid diagrams rendered natively: merman layout + retained SVG geometry,
//! with explicit raster and SVG exports.
//!
//! [`render`] lays a diagram out and draws it in a [`Theme`]'s colors through
//! merman's resvg-safe SVG pipeline, so labels come out as plain SVG text
//! instead of `<foreignObject>` HTML: labels in the page's sans (Geist),
//! nodes in rounded hairline boxes, links in solid hairlines unless the
//! source dashes or thickens them. Text is measured in Geist's own advances
//! (`measure`), and the CSS that reshapes HTML labels is applied before
//! merman flattens them (`labels`). Colors a source writes itself are tamed
//! to the theme first: no pale box loses its label on a dark page (`colors`).
//! [`Parsed`] resolves that SVG to shared geometry with the page's fonts,
//! also available as premultiplied RGBA through resvg for export.
//! Characters those fonts lack (Chinese labels) are measured and
//! drawn in the faces the text stack falls back to for them, as everywhere
//! else in the UI, unless resvg cannot draw that face ([`Fonts`]).
//! Diagrams mermaid rejects although their intent is plain (a `;` in a
//! sequence message, `(` in an unquoted flowchart label) render as their
//! author meant them (`lenient`).

mod colors;
mod config;
/// Translations for diagram rendering diagnostics and the example renderer.
pub mod i18n;
mod labels;
mod lenient;
mod measure;

use std::{fmt, ops::Range, path::Path, sync::Arc};

use merman::{
	Engine, MermaidConfig, OperationControl, RenderOutput, RenderRequest, Renderer, SvgRequest,
	svg::{SvgEnvironment, SvgPipeline, SvgRenderOptions},
};
use parking_lot::Mutex;
// Listed only for its features ("One build" in the workspace manifest).
use phf_shared_0_13 as _;
use skrifa::{
	MetadataProvider,
	instance::{LocationRef, Size},
};
use stencil_color::{PremulRgba8, Rgb8, Rgba8};
use stencil_hash::HashMap;
use stencil_math::{DRect, DVec2, Rect};
use stencil_text::{FaceData, FaceId, Family, FontRegistrations, FontSystem, TextStyle};
use usvg::{
	fontdb,
	roxmltree::{self, Node},
};

/// SVG id merman scopes the diagram's stylesheet under.
const DIAGRAM_ID: &str = "mmd";

/// Family name of the bundled Ioskeley Mono faces (`--mono`).
const MONO_FAMILY: &str = "Ioskeley Mono Term";

/// Family name of the bundled Geist variable font (`--sans`), the labels'.
const SANS_FAMILY: &str = "Geist";

/// Family name of the bundled Excalifont (`cursive`, as the UI maps it).
const CURSIVE_FAMILY: &str = "Excalifont";

/// The colors a diagram is drawn in, from its host's theme: the ground and
/// the few inks every mermaid theme variable derives from (`config`).
///
/// A host reads them from its theme tokens, so diagrams wear the theme around
/// them; [`Self::LIGHT`] and [`Self::DARK`] are the kit's, for drawing with no
/// host. Translucent inks are composited over the paper.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Theme {
	/// The ground: what the diagram is drawn on, behind edge labels, and a
	/// standalone copy's background.
	pub paper:   Rgb8,
	/// Text.
	pub fg:      Rgba8,
	/// Quiet text: edge and cluster labels, titles.
	pub muted:   Rgba8,
	/// Node fills.
	pub surface: Rgba8,
	/// Node, cluster and actor outlines.
	pub border:  Rgba8,
	/// The accent: activations, a source's accent class and links.
	pub accent:  Rgba8,
}

impl Theme {
	/// The kit's dark theme.
	pub const DARK: Self = Self {
		paper:   Rgb8([0x16, 0x16, 0x19]),
		fg:      Rgba8([0xed, 0xed, 0xed, 0xff]),
		muted:   Rgba8([0x8a, 0x8a, 0x92, 0xff]),
		surface: Rgba8([0x1d, 0x1d, 0x21, 0xff]),
		border:  Rgba8([255, 255, 255, 38]),
		accent:  Rgba8([0x5a, 0x8c, 0xff, 0xff]),
	};
	/// The kit's light theme (`--card`, `--t1`, `--t3`, `--raise`, `--l3`,
	/// `--accent`).
	pub const LIGHT: Self = Self {
		paper:   Rgb8([0xff, 0xff, 0xff]),
		fg:      Rgba8([0x1b, 0x1c, 0x20, 0xff]),
		muted:   Rgba8([0x6a, 0x6c, 0x74, 0xff]),
		surface: Rgba8([0xf4, 0xf4, 0xf2, 0xff]),
		border:  Rgba8([24, 26, 44, 36]),
		accent:  Rgba8([0x3d, 0x6f, 0xff, 0xff]),
	};

	/// Whether the paper is dark (mermaid's `darkMode`, which turns the
	/// colors it derives).
	pub fn is_dark(&self) -> bool {
		self.paper.relative_luminance() < 0.18
	}
}

/// Errors from rendering or rasterizing a diagram.
#[derive(Debug, thiserror::Error)]
pub enum Error {
	/// merman could not parse, lay out or emit the source.
	Render(#[from] merman::RenderError),
	/// The source holds no mermaid diagram.
	NoDiagram,
	/// merman's SVG did not parse as XML.
	Xml(#[from] roxmltree::Error),
	/// The SVG root lacks a positive, finite `viewBox`.
	ViewBox,
	/// usvg rejected the SVG.
	Svg(#[from] usvg::Error),
	/// The requested raster is empty or exceeds tiny-skia's limits.
	RasterSize {
		/// Requested width in pixels.
		width:  u32,
		/// Requested height in pixels.
		height: u32,
	},
}

impl fmt::Display for Error {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		use stencil_i18n::{Arg, tr};

		match self {
			Self::Render(error) => f.write_str(&tr!("error.render", reason = Arg::display(error))),
			Self::NoDiagram => f.write_str(&tr!("error.no_diagram")),
			Self::Xml(error) => f.write_str(&tr!("error.xml", reason = Arg::display(error))),
			Self::ViewBox => f.write_str(&tr!("error.view_box", attribute = "viewBox")),
			Self::Svg(error) => {
				f.write_str(&tr!("error.svg", library = "usvg", reason = Arg::display(error)))
			},
			Self::RasterSize { width, height } => {
				f.write_str(&tr!("error.raster_size", width = *width, height = *height))
			},
		}
	}
}

/// A rendered diagram: resvg-safe SVG plus its intrinsic size.
#[derive(Clone, Debug)]
pub struct Diagram {
	/// Self-contained SVG document (no `<foreignObject>`, root sized to the
	/// viewBox).
	pub svg:    String,
	/// viewBox width in CSS px.
	pub width:  f32,
	/// viewBox height in CSS px.
	pub height: f32,
}

impl Diagram {
	/// Box (top-left and size) in viewBox px of the first node (`g.node`) whose
	/// `id` satisfies `matches`: the union of its `rect`/`circle`/`ellipse`/
	/// `polygon`/`polyline` shapes under the `translate()`s of the node and its
	/// ancestors (other transforms and `path` shapes are not evaluated). The
	/// page's `getBoundingClientRect` of a rendered node, which review mode's
	/// `placeAnn` reads to pin a note under the `limiter` node. `None` when no
	/// node matches or it has no measurable shape.
	pub fn node_box(&self, matches: impl Fn(&str) -> bool) -> Option<Rect> {
		let doc = roxmltree::Document::parse(&self.svg).ok()?;
		let node = doc.descendants().find(|n| {
			n.has_tag_name("g") && has_class(*n, "node") && n.attribute("id").is_some_and(&matches)
		})?;
		let mut origin = DVec2::ZERO;
		for a in node.ancestors().skip(1) {
			origin += translation(a);
		}
		let mut bounds: Option<DRect> = None;
		let mut add = |lo: DVec2, hi: DVec2| {
			let rect = DRect::from_corners(lo, hi);
			bounds = Some(bounds.map_or(rect, |cur| cur.union(&rect)));
		};
		for shape in node.descendants().filter(Node::is_element) {
			let mut at = origin;
			for a in shape.ancestors() {
				at += translation(a);
				if a == node {
					break;
				}
			}
			let num = |name: &str| {
				shape
					.attribute(name)
					.and_then(|v| v.trim().parse::<f64>().ok())
					.unwrap_or(0.0)
			};
			match shape.tag_name().name() {
				"rect" => {
					let (x, y) = (at.x + num("x"), at.y + num("y"));
					add(DVec2::new(x, y), DVec2::new(x + num("width"), y + num("height")));
				},
				"circle" => {
					let (cx, cy, r) = (at.x + num("cx"), at.y + num("cy"), num("r"));
					add(DVec2::new(cx - r, cy - r), DVec2::new(cx + r, cy + r));
				},
				"ellipse" => {
					let (cx, cy, rx, ry) = (at.x + num("cx"), at.y + num("cy"), num("rx"), num("ry"));
					add(DVec2::new(cx - rx, cy - ry), DVec2::new(cx + rx, cy + ry));
				},
				"polygon" | "polyline" => {
					let nums: Vec<f64> = shape
						.attribute("points")
						.unwrap_or_default()
						.split(|c: char| c == ',' || c.is_ascii_whitespace())
						.filter_map(|v| v.parse().ok())
						.collect();
					for &[x, y] in nums.as_chunks::<2>().0 {
						let p = at + DVec2::new(x, y);
						add(p, p);
					}
				},
				_ => {},
			}
		}
		Some(bounds?.as_rect())
	}
}

/// The `translate(x[, y])` of `node`'s `transform` attribute; [`DVec2::ZERO`]
/// when it has none (other transform functions are ignored).
fn translation(node: Node) -> DVec2 {
	let Some(t) = node.attribute("transform") else {
		return DVec2::ZERO;
	};
	let Some(args) = t
		.split_once("translate(")
		.and_then(|(_, rest)| rest.split_once(')'))
		.map(|(args, _)| args)
	else {
		return DVec2::ZERO;
	};
	let mut it = args
		.split(|c: char| c == ',' || c.is_ascii_whitespace())
		.filter(|v| !v.is_empty())
		.map(|v| v.parse::<f64>().unwrap_or(0.0));
	let x = it.next().unwrap_or(0.0);
	DVec2::new(x, it.next().unwrap_or(0.0))
}

/// Fonts for laying out and rasterizing diagrams and other SVG text drawn as
/// the page draws it ([`Self::fallback`]).
///
/// They are the page's Ioskeley Mono, Geist and Excalifont faces, plus, as
/// text needs them, the faces the text stack falls back to for characters
/// those lack (a system CJK font such as `PingFang` SC for Chinese labels),
/// picked by the same font matching as the UI's own text.
///
/// Where only CoreText draws that face's glyphs (`PingFang`'s `hvgl`
/// outlines), the next cascade face resvg can draw stands in
/// ([`FontSystem::drawable_face_for_char`]). Fallback faces load on demand
/// under a lock, so one `Fonts` serves every thread.
pub struct Fonts(Mutex<FontsInner>);

/// The state behind [`Fonts`].
struct FontsInner {
	/// The page faces and the fallback faces loaded so far, shared with every
	/// usvg parse so faces are loaded once.
	db:     Arc<fontdb::Database>,
	/// The text stack over the page faces: its matching (the label family,
	/// then the platform's cascade) picks the face of a character.
	text:   FontSystem,
	/// How many of `text`'s faces are the page's (they come first).
	page:   u32,
	/// Per non-ASCII character seen: the face it draws in, `None` when
	/// nothing maps it.
	glyphs: HashMap<char, Option<Glyph>>,
	/// Database faces of the fallback faces loaded so far, by text-stack face.
	loaded: HashMap<FaceId, fontdb::ID>,
}

/// The face a non-ASCII character draws in.
#[derive(Clone, Copy)]
struct Glyph {
	/// The fallback face in [`FontsInner::db`], `None` for a page face.
	fallback: Option<fontdb::ID>,
	/// The character's advance in em.
	advance:  f64,
}

impl FontsInner {
	/// `ch`'s face, resolved once.
	fn glyph(&mut self, ch: char) -> Option<Glyph> {
		if let Some(&found) = self.glyphs.get(&ch) {
			return found;
		}
		let found = self.resolve(ch);
		self.glyphs.insert(ch, found);
		found
	}

	/// The face the text stack draws `ch` of a label with and its advance
	/// there; a face that is not a page face is loaded into the database.
	fn resolve(&mut self, ch: char) -> Option<Glyph> {
		let style = TextStyle {
			families: vec![Family::Named(SANS_FAMILY.to_owned())],
			..TextStyle::default()
		};
		let (id, face) = self.text.drawable_face_for_char(&style, ch)?;
		let font = skrifa::FontRef::from_index(&face.data, face.index).ok()?;
		let glyph = font.charmap().map(ch)?;
		let advance = font
			.glyph_metrics(Size::unscaled(), LocationRef::default())
			.advance_width(glyph)?;
		let advance = f64::from(advance) / f64::from(face.upem);
		if id < self.page {
			return Some(Glyph { fallback: None, advance });
		}
		let index = face.index;
		let face = if let Some(&loaded) = self.loaded.get(&id) {
			loaded
		} else {
			// resvg draws glyph outlines, which a system face's shaping
			// bytes may lack. A collection loads all its faces; the text
			// stack's is the one at its index.
			let data = self.text.outline_data(id)?;
			let db = Arc::make_mut(&mut self.db);
			let ids = db.load_font_source(fontdb::Source::Binary(data.shared()));
			let loaded = ids
				.into_iter()
				.find(|&loaded| db.face(loaded).is_some_and(|info| info.index == index))?;
			tracing::debug!(face = %font_name(db, loaded), "diagram fallback font loaded");
			self.loaded.insert(id, loaded);
			loaded
		};
		Some(Glyph { fallback: Some(face), advance })
	}
}

/// The PostScript name of database face `id`, for logs.
fn font_name(db: &fontdb::Database, id: fontdb::ID) -> &str {
	db.face(id)
		.map_or_default(|face| face.post_script_name.as_str())
}

impl Fonts {
	/// Loads every font in `dir` (recursively) and maps the page's generic
	/// families onto them: Ioskeley Mono answers to `monospace`, Geist to
	/// `sans-serif`, Excalifont to `cursive`. Unreadable files are skipped.
	pub fn load(dir: &Path) -> Self {
		let mut db = fontdb::Database::new();
		db.load_fonts_dir(dir);
		Self::from_db(db)
	}

	/// [`Self::load`] from a document's registered faces, shared without
	/// copying; its private-use fallback (Nerd Fonts' icons) draws the
	/// private-use characters no page face maps, as in the document.
	/// Unparsable data is skipped.
	pub fn from_registrations(fonts: &FontRegistrations) -> Self {
		let mut db = fontdb::Database::new();
		for data in fonts.faces() {
			db.load_font_source(fontdb::Source::Binary(data.shared()));
		}
		let mut this = Self::from_db(db);
		if let Some(symbols) = fonts.private_use() {
			this
				.0
				.get_mut()
				.text
				.add_private_use_fallback(symbols.clone());
		}
		this
	}

	/// Maps the page's generic families onto `db`: Ioskeley Mono answers to
	/// `monospace`, Geist to `sans-serif`, Excalifont to `cursive`. The text
	/// stack gets the same faces under the same families.
	fn from_db(mut db: fontdb::Database) -> Self {
		db.set_monospace_family(MONO_FAMILY);
		db.set_sans_serif_family(SANS_FAMILY);
		db.set_cursive_family(CURSIVE_FAMILY);
		let mut text = FontSystem::new();
		let mut page = 0;
		for face in db.faces().filter(|face| face.index == 0) {
			let data: FaceData = match &face.source {
				fontdb::Source::Binary(data) => Arc::clone(data).into(),
				// Font files ([`Self::load`]).
				_ => match db.with_face_data(face.id, |data, _| data.to_vec()) {
					Some(data) => data.into(),
					None => continue,
				},
			};
			let weight = f32::from(face.weight.0);
			let italic = face.style != fontdb::Style::Normal;
			if text
				.add_face_data(&face.families[0].0, data, (weight, weight), italic)
				.is_ok()
			{
				page += 1;
			}
		}
		Self(Mutex::new(FontsInner {
			db: Arc::new(db),
			text,
			page,
			glyphs: HashMap::default(),
			loaded: HashMap::default(),
		}))
	}

	/// Advances in em of the printable ASCII characters and those of `text`
	/// (labels decode entities such as `#quot;` into ASCII), each in the
	/// face it draws in: Geist, else the face the text stack falls back to.
	fn advances(&self, text: &str) -> measure::Advances {
		let mut inner = self.0.lock();
		(' '..='~')
			.chain(text.chars())
			.filter_map(|ch| Some((ch, inner.glyph(ch)?.advance)))
			.collect()
	}

	/// The font database for parsing SVG `text` with usvg, the fallback faces
	/// of its characters loaded, and the `select_fallback` of a
	/// [`usvg::FontResolver`] that picks them: a character no face of the
	/// text's families maps draws in the face the text stack falls back to
	/// for it, else in any face of the database that maps it.
	pub fn fallback(
		&self,
		text: &str,
	) -> (Arc<fontdb::Database>, usvg::FallbackSelectionFn<'static>) {
		let mut inner = self.0.lock();
		let faces: HashMap<char, fontdb::ID> = text
			.chars()
			.filter_map(|ch| Some((ch, inner.glyph(ch)?.fallback?)))
			.collect();
		let others = usvg::FontResolver::default_fallback_selector();
		let select: usvg::FallbackSelectionFn<'static> = Box::new(move |ch, used, db| {
			faces
				.get(&ch)
				.copied()
				.filter(|face| !used.contains(face))
				.or_else(|| others(ch, used, db))
		});
		(Arc::clone(&inner.db), select)
	}
}

/// A rasterized diagram.
#[derive(Clone, Debug)]
pub struct Raster {
	/// Width in pixels.
	pub width:  u32,
	/// Height in pixels.
	pub height: u32,
	/// Row-major premultiplied pixels, `width * height` of them.
	pub pixels: Vec<PremulRgba8>,
}

/// Lays mermaid `source` out and draws it to SVG in `theme`'s colors,
/// measuring its labels in `fonts` (characters Geist lacks in their fallback
/// faces).
///
/// More lenient than mermaid: sources it fails to parse although their intent
/// is plain render repaired. Sequence diagrams keep `;` and line breaks in
/// message and note text as text and rename participant ids that start with a
/// keyword (`Box`, `End User`, `Note`); flowcharts quote labels holding
/// reserved characters (`A[f(x)]`, `-->|a@b|`). The error stays the original
/// source's when the repair does not help either.
pub fn render(source: &str, theme: &Theme, fonts: &Fonts) -> Result<Diagram, Error> {
	let _render =
		tracing::debug_span!("diagram", kind = source.split_whitespace().next().unwrap_or("diagram"))
			.entered();
	match render_source(source, theme, fonts) {
		Err(error @ Error::Render(merman::RenderError::Parse(_))) => lenient::repair(source)
			.and_then(|repaired| render_source(&repaired, theme, fonts).ok())
			.ok_or(error),
		rendered => rendered,
	}
}

/// [`render`] for `source` exactly as mermaid parses it.
fn render_source(source: &str, theme: &Theme, fonts: &Fonts) -> Result<Diagram, Error> {
	let advances = Arc::new(fonts.advances(source));
	let policy = measure::policy(Arc::clone(&advances));
	let pipeline = SvgPipeline::resvg_safe().with_postprocessor(labels::PageLabels::new(advances));
	let inks = colors::Inks::of(theme);
	let source = colors::tame(source, &inks);
	let engine =
		Engine::new().with_site_config(MermaidConfig::from_value(config::site_config(theme)));
	let request = SvgRequest {
		environment: SvgEnvironment::deterministic().with_text_measurement_policy(policy),
		options: SvgRenderOptions { diagram_id: Some(DIAGRAM_ID.to_owned()), ..Default::default() },
		pipeline: Some(pipeline),
		..Default::default()
	};
	let output = Renderer::new()
		.with_engine(engine)
		.render(RenderRequest::svg(&source, OperationControl::new(), request))?;
	let RenderOutput::Svg(Some(svg)) = output else {
		return Err(Error::NoDiagram);
	};
	restyle(svg.into_parts().0, &inks)
}

/// A diagram parsed for retained drawing or explicit export.
///
/// Its shared SVG tree has text already converted to outlines in the page's
/// fonts. Keep one per diagram, independent of the final drawing scale.
#[derive(Clone, Debug)]
pub struct Parsed {
	/// The parsed SVG.
	tree:   Arc<usvg::Tree>,
	/// viewBox width in CSS px.
	width:  f32,
	/// viewBox height in CSS px.
	height: f32,
}

impl Parsed {
	/// Parses `diagram`'s SVG with the page's `fonts`, characters they lack
	/// in their fallback faces.
	pub fn new(diagram: &Diagram, fonts: &Fonts) -> Result<Self, Error> {
		let (fontdb, select_fallback) = fonts.fallback(&diagram.svg);
		let options = usvg::Options {
			font_family: SANS_FAMILY.to_owned(),
			fontdb,
			font_resolver: usvg::FontResolver {
				select_font: usvg::FontResolver::default_font_selector(),
				select_fallback,
			},
			..Default::default()
		};
		let tree = usvg::Tree::from_str(&diagram.svg, &options)?;
		Ok(Self { tree: Arc::new(tree), width: diagram.width, height: diagram.height })
	}

	/// Shared parsed geometry, with text resolved to outlines.
	pub const fn tree(&self) -> &Arc<usvg::Tree> {
		&self.tree
	}

	/// Rasterizes the diagram at `scale` device pixels per CSS px onto a
	/// transparent pixmap.
	pub fn rasterize(&self, scale: f32) -> Result<Raster, Error> {
		self.raster(scale, None)
	}

	/// [`Self::rasterize`] onto opaque `background` (a raster that stands on
	/// its own: a copied image).
	pub fn rasterize_on(&self, scale: f32, background: Rgba8) -> Result<Raster, Error> {
		self.raster(scale, Some(background))
	}

	/// The diagram as a standalone SVG over opaque `background`: text as
	/// outlines, so it draws without the page fonts (a viewer's copy).
	pub fn to_svg(&self, background: Rgba8) -> String {
		svg_over(&self.tree, background)
	}

	/// Rasterizes at `scale` onto `background`, else transparent.
	fn raster(&self, scale: f32, background: Option<Rgba8>) -> Result<Raster, Error> {
		let width = (self.width * scale).ceil() as u32;
		let height = (self.height * scale).ceil() as u32;
		let mut pixmap =
			tiny_skia::Pixmap::new(width, height).ok_or(Error::RasterSize { width, height })?;
		if let Some(Rgba8([r, g, b, a])) = background {
			pixmap.fill(tiny_skia::Color::from_rgba8(r, g, b, a));
		}
		let size = self.tree.size();
		let transform = tiny_skia::Transform::from_scale(
			scale * self.width / size.width(),
			scale * self.height / size.height(),
		);
		resvg::render(&self.tree, transform, &mut pixmap.as_mut());
		Ok(Raster { width, height, pixels: PremulRgba8::vec_from_bytes(pixmap.take()) })
	}
}

/// Parsed `tree` as a standalone SVG over opaque `background`: text as the
/// outlines it was laid out in, so it draws without those fonts (a viewer's
/// copy: [`Parsed::to_svg`], kit's SVG figures).
pub fn svg_over(tree: &usvg::Tree, background: Rgba8) -> String {
	let mut svg = tree.to_string(&usvg::WriteOptions::default());
	// usvg writes the root in user units from the origin: the backdrop goes
	// first inside it.
	let size = tree.size();
	if let Some(at) = svg
		.find("<svg")
		.and_then(|s| svg[s..].find('>').map(|e| s + e + 1))
	{
		let Rgba8([r, g, b, a]) = background;
		let rect = format!(
			"<rect width=\"{}\" height=\"{}\" fill=\"#{r:02x}{g:02x}{b:02x}\" fill-opacity=\"{}\"/>",
			size.width(),
			size.height(),
			f32::from(a) / 255.0
		);
		svg.insert_str(at, &rect);
	}
	svg
}

/// One pending byte-range replacement in the SVG ([`restyle`]) or a mermaid
/// source (`lenient`).
struct Edit {
	/// Bytes to replace (empty for an insertion).
	at:   Range<usize>,
	/// Replacement text, already escaped for its target (XML-safe in the SVG).
	text: String,
}

/// Applies the overrides usvg cannot evaluate from CSS and sizes the root to
/// its viewBox.
///
/// - The unscoped rules ([`config::page_css`]) go in first, so every
///   `#id`-scoped mermaid rule outranks them as in the browser.
/// - Corner radii, CSS geometry properties usvg ignores in stylesheets, are
///   written as `rx`/`ry` attributes: [`config::NODE_RADIUS`] on node boxes,
///   [`config::CLUSTER_RADIUS`] on clusters (mermaid's own `.statediagram-state
///   rect.basic{rx:5px}` outranks both).
/// - State end markers take mermaid's `stateEnd` colors (ring `lineColor` on
///   `mainBkg`, dot `stateBorder`); merman draws an older `specialStateColor`
///   design.
/// - Fallback label lines move onto the HTML baseline
///   ([`labels::snap_fallback_baseline`]).
fn restyle(mut svg: String, inks: &colors::Inks) -> Result<Diagram, Error> {
	let mut edits = Vec::new();
	let size = {
		let doc = roxmltree::Document::parse(&svg)?;
		let root = doc.root_element();
		let size = view_box_size(root)?;
		set_attribute(&svg, root, "width", &size.w.to_string(), &mut edits);
		set_attribute(&svg, root, "height", &size.h.to_string(), &mut edits);
		if let Some(first) = root.first_child() {
			let at = first.range().start;
			edits.push(Edit { at: at..at, text: format!("<style>{}</style>", config::page_css()) });
		}
		for node in doc.descendants().filter(Node::is_element) {
			match node.tag_name().name() {
				"rect" => {
					if let Some(radius) = corner_radius(node) {
						set_attribute(&svg, node, "rx", radius, &mut edits);
						set_attribute(&svg, node, "ry", radius, &mut edits);
					}
				},
				"g" if is_state_end(node) => recolor_state_end(&svg, node, inks, &mut edits),
				"text" if has_class(node, labels::FALLBACK_TEXT_CLASS) => {
					labels::snap_fallback_baseline(&svg, node, &mut edits);
				},
				_ => {},
			}
		}
		size
	};
	apply_edits(&mut svg, edits);
	Ok(Diagram { svg, width: size.w, height: size.h })
}

/// Applies non-overlapping `edits` to `text`, back to front so earlier byte
/// offsets stay valid. An insertion where a replaced range starts goes before
/// the replacement.
fn apply_edits(text: &mut String, mut edits: Vec<Edit>) {
	edits.sort_by_key(|edit| std::cmp::Reverse((edit.at.start, edit.at.end)));
	for edit in edits {
		text.replace_range(edit.at, &edit.text);
	}
}

/// The width and height of the root `viewBox`, in CSS px.
fn view_box_size(root: Node) -> Result<stencil_math::Size, Error> {
	let view_box = root.attribute("viewBox").ok_or(Error::ViewBox)?;
	let mut numbers = view_box
		.split(|c: char| c == ',' || c.is_ascii_whitespace())
		.filter(|part| !part.is_empty())
		.map(str::parse::<f32>);
	let (Some(Ok(_)), Some(Ok(_)), Some(Ok(width)), Some(Ok(height))) =
		(numbers.next(), numbers.next(), numbers.next(), numbers.next())
	else {
		return Err(Error::ViewBox);
	};
	if width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0 {
		Ok(stencil_math::Size::new(width, height))
	} else {
		Err(Error::ViewBox)
	}
}

/// Whether `node` is a state diagram end marker (`state-<parent>_end-<n>` with
/// a drawn outline).
fn is_state_end(node: Node) -> bool {
	has_class(node, "node")
		&& node
			.attribute("id")
			.is_some_and(|id| id.contains("-state-") && id.contains("_end"))
		&& node.children().any(|child| has_class(child, "outer-path"))
}

/// Paints a state end marker like mermaid's `stateEnd`: a `lineColor` ring
/// filled with `mainBkg` around a `stateBorder` dot. merman splits each
/// circle into a fill path and an outline path (`fill="none"`).
fn recolor_state_end(svg: &str, node: Node, inks: &colors::Inks, edits: &mut Vec<Edit>) {
	let Some(outer) = node
		.children()
		.find(|child| has_class(*child, "outer-path"))
	else {
		return;
	};
	let (fill, ring, dot) =
		(inks.surface.to_string(), inks.line.to_string(), inks.border.to_string());
	for child in outer.children().filter(Node::is_element) {
		match child.tag_name().name() {
			"path" => paint_circle_part(svg, child, &fill, &ring, edits),
			"g" => {
				for path in child
					.children()
					.filter(|part| part.tag_name().name() == "path")
				{
					paint_circle_part(svg, path, &dot, &dot, edits);
				}
			},
			_ => {},
		}
	}
}

/// Sets `stroke` on an outline path (`fill="none"`), `fill` on a fill path.
fn paint_circle_part(svg: &str, path: Node, fill: &str, stroke: &str, edits: &mut Vec<Edit>) {
	if path.attribute("fill") == Some("none") {
		set_attribute(svg, path, "stroke", stroke, edits);
	} else {
		set_attribute(svg, path, "fill", fill, edits);
	}
}

/// Corner radius for a `rect`: mermaid's `.statediagram-state rect.basic` /
/// `.title-state` 5 px (outranks ours), inside `.cluster`
/// [`config::CLUSTER_RADIUS`], a sequence actor's or inside `.node`
/// [`config::NODE_RADIUS`].
fn corner_radius(rect: Node) -> Option<&'static str> {
	if has_class(rect, "actor") {
		return Some(config::NODE_RADIUS);
	}
	let state_shape = has_class(rect, "basic") || has_class(rect, "title-state");
	if state_shape
		&& rect
			.ancestors()
			.skip(1)
			.any(|ancestor| has_class(ancestor, "statediagram-state"))
	{
		return Some("5");
	}
	let mut in_node = false;
	for ancestor in rect.ancestors().skip(1) {
		if has_class(ancestor, "cluster") {
			return Some(config::CLUSTER_RADIUS);
		}
		in_node |= has_class(ancestor, "node");
	}
	in_node.then_some(config::NODE_RADIUS)
}

/// Sets attribute `name` on `node` to `value` (XML-safe), replacing or
/// inserting it.
fn set_attribute(svg: &str, node: Node, name: &str, value: &str, edits: &mut Vec<Edit>) {
	if let Some(attr) = own_attribute(node, name) {
		edits.push(Edit { at: attr.range_value(), text: value.to_owned() });
	} else {
		let at = tag_name_end(svg, node);
		edits.push(Edit { at: at..at, text: format!(" {name}=\"{value}\"") });
	}
}

/// `node`'s un-namespaced attribute `name`, with its source position.
fn own_attribute<'a, 'input>(
	node: Node<'a, 'input>,
	name: &str,
) -> Option<roxmltree::Attribute<'a, 'input>> {
	node
		.attributes()
		.find(|attr| attr.name() == name && attr.namespace().is_none())
}

/// Byte offset just past an element's tag name, where a new attribute can be
/// inserted.
fn tag_name_end(svg: &str, node: Node) -> usize {
	let start = node.range().start + 1;
	svg.as_bytes()[start..]
		.iter()
		.position(|&byte| byte.is_ascii_whitespace() || matches!(byte, b'/' | b'>'))
		.map_or(svg.len(), |offset| start + offset)
}

/// Whether `node`'s `class` attribute lists `class`.
fn has_class(node: Node, class: &str) -> bool {
	node
		.attribute("class")
		.is_some_and(|classes| classes.split_ascii_whitespace().any(|name| name == class))
}
