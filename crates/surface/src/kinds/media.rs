//! Media kinds (spec §8.2): `math` and `image`.
//!
//! - `math`: TeX in `text`, typeset by kit's markdown path (`stencil-math` SVG
//!   in `currentColor`): `display:true` as a centered display block, else
//!   inline. A formula that does not typeset shows its source, titled with the
//!   error. DOM: `div.sf-math[.display] > div.md > …`.
//! - `image`: the blob `blob` (sha256 id of a `b` verb) decoded natively (PNG,
//!   JPEG, GIF, WebP; at most [`MAX_SIDE`] px a side), uploaded premultiplied
//!   and painted into a frame with the image's aspect ratio: `w`/`h` (source
//!   px) give the natural size and ratio (else the decoded size), the frame
//!   fills the width but never grows past it, and `max` bounds it (its width
//!   through the common props, its height here). `alt` names it. A blob that is
//!   missing (not sent, or evicted) or does not decode shows a calm placeholder
//!   card instead: `div.sf-img.missing > div.sf-img-card > (image icon + alt)`.
//!   DOM when shown: `div.sf-img > div.sf-img-frame[role=img]`. The upload is
//!   shared by blob id within the view; [`unmount`] returns it to a bounded
//!   idle cache so scrolling an image away and back does not decode it again. A
//!   blob arriving after its image drew shows on the node's next change.
//!   `builtin` names an image Tern ships ([`BUILTIN_IMAGES`]), drawn instead of
//!   any blob. A click on a drawn blob image (`.sf-zoom`, a zoom-in cursor)
//!   zooms it (§11.2 `zoom`: [`crate::Output::Zoom`]) unless the node has a
//!   click action of its own.

use std::{collections::VecDeque, rc::Rc};

use rustc_hash::FxHashMap;
use stencil_icons::Icon;
use stencil_image::{Format, Limits};
use stencil_kit::MarkdownHandle;
use stencil_term::{Kind, Node, Surfaces};
use stencil_ui::{
	EventKind, HasUi, ImageKey, InlineStyle, NodeId, PaintCx, Tag, Ui,
	css::{Length, Property as P},
	gfx::{self, ImageData, ImageFormat},
};

use crate::{
	kinds::{chips, md},
	props::{Extent, Props},
	view::{Cx, Mounted, Pass, State},
};

/// The longest image side decoded, in px.
pub const MAX_SIDE: u32 = 4096;

/// Corner radius of a painted image, in CSS px (zoomed with the region).
const RADIUS: f32 = 6.0;

/// Builds or patches a `math` or `image` node (see the module docs).
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if !pass.props {
		return;
	}
	match node.kind() {
		Kind::Math => math(cx, node, m),
		Kind::Image => {
			if pass.first {
				zoom_on_click(cx, node, m);
			}
			image(cx, node, m);
		},
		_ => {},
	}
}

/// A click on the drawn image zooms it (see the module docs).
fn zoom_on_click<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &Mounted) {
	let (id, el) = (node.id().to_owned(), m.el);
	cx.on(el, EventKind::Click, move |st, ui, ev| {
		if st.has_click(&id) || !ui.has_class(el, "sf-zoom") {
			return;
		}
		ev.stop();
		crate::view::run_action(st, ui, &id, "zoom", ev);
	});
}

/// The markdown source that typesets `tex`: a `$$` block for display math,
/// else an inline `\(…\)` span (display blocks drop blank lines, which
/// would end them; inline math is one line).
pub fn math_source(tex: &str, display: bool) -> String {
	if display {
		let body: Vec<&str> = tex.lines().filter(|l| !l.trim().is_empty()).collect();
		format!("$$\n{}\n$$\n", body.join("\n"))
	} else {
		format!("\\({}\\)", tex.replace(['\n', '\r'], " ").trim())
	}
}

/// A drawn `math` node.
struct MathState<A: 'static> {
	/// The markdown view.
	view:   Option<MarkdownHandle<A>>,
	/// The source shown.
	source: String,
}

impl<A: 'static> Default for MathState<A> {
	fn default() -> Self {
		Self { view: None, source: String::new() }
	}
}

/// Draws a `math` node.
fn math<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let p = Props(node.props());
	let display = p.flag("display");
	let source = math_source(p.str("text").unwrap_or_default(), display);
	let el = m.el;
	cx.ui.toggle_class(el, "display", display);
	let s = m.state::<MathState<A>>();
	if s.source == source && s.view.is_some() {
		return;
	}
	match &mut s.view {
		Some(view) => view.set_source(cx.ui, &source),
		None => {
			s.view = Some(md::mount_view(
				cx.ui,
				el,
				&source,
				false,
				md::Marks::default(),
				Rc::default(),
				Rc::downgrade(cx.rc),
			));
		},
	}
	s.source = source;
}

/// Images Tern ships, by `builtin` name, as SVG: `omp` is omp's gradient
/// mark, whose classes are animation hooks for the welcome card
/// (`omp-transcript.css`): `trace` (the outline, `pathLength=1` for a
/// draw-on), `mark` (the fills) and the gradient stops `s0`–`s2`.
const BUILTIN_IMAGES: &[(&str, &[u8])] = &[("omp", include_bytes!("../../images/omp.svg"))];

/// What an image shows: the builtin or blob and the sizing props.
#[derive(Clone, Debug, Default, PartialEq)]
struct Shown {
	/// The `builtin` name, empty for none.
	builtin: String,
	/// The blob id.
	blob:    String,
	/// `alt`.
	alt:     String,
	/// `w`, `h` (source px).
	size:    (Option<f32>, Option<f32>),
	/// The `max.h` bound in px.
	max_h:   Option<f32>,
}

/// A drawn `image` node.
#[derive(Default)]
struct ImageState {
	/// What is drawn (`None` before the first draw).
	shown:  Option<Shown>,
	/// The upload.
	key:    Option<ImageKey>,
	/// Decoded pixel size (an SVG's `viewBox` size).
	pixels: (u32, u32),
	/// The blob is SVG, mounted as inline `svg` DOM (see [`mount_svg`]).
	vector: bool,
}

/// Most decoded bytes retained after their last mounted image leaves.
const IDLE_IMAGE_BYTES: usize = 64 * 1024 * 1024;
/// Bound the bookkeeping for very small images too.
const IDLE_IMAGES: usize = 256;

/// One shared raster upload. Active images are never evicted.
struct CachedImage {
	key:    ImageKey,
	pixels: (u32, u32),
	bytes:  usize,
	users:  usize,
}

/// Raster uploads owned by one view, with a bounded least-recently-used
/// idle queue. Keys cannot cross UI documents. Blob ids are content hashes;
/// callers still check the blob store before reusing a cached upload.
#[derive(Default)]
pub(crate) struct ImageCache {
	entries:    FxHashMap<String, CachedImage>,
	idle:       VecDeque<String>,
	idle_bytes: usize,
}

impl ImageCache {
	/// Acquires one mounted image's reference, decoding only on a miss.
	fn acquire<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		id: &str,
		bytes: &[u8],
	) -> Option<(ImageKey, (u32, u32))> {
		if let Some(image) = self.entries.get_mut(id) {
			if image.users == 0 {
				self.idle.retain(|old| old != id);
				self.idle_bytes -= image.bytes;
			}
			image.users += 1;
			return Some((image.key, image.pixels));
		}
		let (width, height, bytes) = decode(bytes)?;
		let len = bytes.len();
		let key = ui.add_image(ImageData { width, height, format: ImageFormat::Rgba8Premul, bytes });
		let pixels = (width, height);
		self
			.entries
			.insert(id.to_owned(), CachedImage { key, pixels, bytes: len, users: 1 });
		Some((key, pixels))
	}

	/// Returns a mounted reference; keep recent unused uploads for remounts.
	fn release<A: 'static>(&mut self, ui: &mut Ui<A>, id: &str) {
		let Some(image) = self.entries.get_mut(id) else {
			return;
		};
		image.users -= 1;
		if image.users == 0 {
			self.idle_bytes += image.bytes;
			self.idle.push_back(id.to_owned());
			self.trim(ui, IDLE_IMAGE_BYTES);
		}
	}

	/// Evicts only unused uploads, oldest first.
	fn trim<A: 'static>(&mut self, ui: &mut Ui<A>, bytes: usize) {
		while self.idle_bytes > bytes || self.idle.len() > IDLE_IMAGES {
			let Some(id) = self.idle.pop_front() else {
				break;
			};
			if let Some(image) = self.entries.remove(&id) {
				self.idle_bytes -= image.bytes;
				ui.remove_image(image.key);
			}
		}
	}

	/// The blob store may evict data independently of the viewport. Do not
	/// retain its idle upload; mounted images keep their current pixels.
	pub(crate) fn prune<A: 'static>(&mut self, ui: &mut Ui<A>, surfaces: &Surfaces) {
		self.idle.retain(|id| {
			if surfaces.blob(id).is_some() {
				return true;
			}
			if let Some(image) = self.entries.remove(id) {
				self.idle_bytes -= image.bytes;
				ui.remove_image(image.key);
			}
			false
		});
	}

	/// Releases active and idle uploads when their whole view is removed.
	pub(crate) fn clear<A: 'static>(&mut self, ui: &mut Ui<A>) {
		for (_, image) in self.entries.drain() {
			ui.remove_image(image.key);
		}
		self.idle.clear();
		self.idle_bytes = 0;
	}
}

/// Why an image shows its placeholder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Missing {
	/// The blob is not in the store.
	Absent,
	/// The bytes are no image this decodes (or too large).
	Undecodable,
}

/// Decodes `bytes` to premultiplied RGBA8: `(width, height, bytes)`.
fn decode(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
	let format = Format::sniff(bytes)?;
	let limits = Limits { side: MAX_SIDE, pixels: u64::from(MAX_SIDE) * u64::from(MAX_SIDE) };
	let bitmap = stencil_image::decode(format, bytes, limits)
		.ok()?
		.premultiply();
	Some((bitmap.width, bitmap.height, bytemuck::allocation::cast_vec(bitmap.pixels)))
}

/// The natural CSS size of an image: `w`/`h` when given (one of them
/// completes through the decoded ratio), else the decoded size.
pub fn natural_size(props: (Option<f32>, Option<f32>), pixels: (u32, u32)) -> [f32; 2] {
	#[expect(clippy::cast_precision_loss, reason = "sides are at most MAX_SIDE px")]
	let (pw, ph) = (pixels.0.max(1) as f32, pixels.1.max(1) as f32);
	match props {
		(Some(w), Some(h)) => [w, h],
		(Some(w), None) => [w, w * ph / pw],
		(None, Some(h)) => [h * pw / ph, h],
		(None, None) => [pw, ph],
	}
}

/// Draws an `image` node.
fn image<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let p = Props(node.props());
	let positive = |key: &str| p.num(key).filter(|v| *v > 0.0).map(px);
	let size = (positive("w"), positive("h"));
	let max_h = p
		.obj("max")
		.and_then(|mx| mx.get("h"))
		.and_then(Extent::parse)
		.and_then(|e| match e {
			Extent::Lines(n) => Some(px(n) * cx.st.line),
			Extent::Ch(n) => Some(px(n) * cx.env.cell.0),
			Extent::Fraction(_) => None,
		});
	let shown = Shown {
		builtin: p.str("builtin").unwrap_or_default().to_owned(),
		blob: p.str("blob").unwrap_or_default().to_owned(),
		alt: p.str("alt").unwrap_or_default().to_owned(),
		size,
		max_h,
	};
	let el = m.el;
	let s = m.state::<ImageState>();
	let blob_changed = s
		.shown
		.as_ref()
		.is_none_or(|old| (&old.builtin, &old.blob) != (&shown.builtin, &shown.blob));
	if !blob_changed && s.shown.as_ref() == Some(&shown) && (s.key.is_some() || s.vector) {
		return;
	}
	let ui = &mut *cx.ui;
	// A missing image retries on every change: its blob may have arrived.
	if blob_changed || (s.key.is_none() && !s.vector) {
		if s.key.take().is_some()
			&& let Some(old) = &s.shown
		{
			cx.st.images.release(ui, &old.blob);
		}
		s.vector = false;
		ui.clear_children(el);
		let builtin = BUILTIN_IMAGES
			.iter()
			.find(|(name, _)| *name == shown.builtin)
			.map(|(_, svg)| *svg);
		let blob = cx.env.surfaces.blob(&shown.blob);
		let svg = builtin.or_else(|| {
			blob
				.filter(|blob| blob.mime() == SVG_MIME)
				.map(stencil_term::Blob::bytes)
		});
		let missing = match (svg, blob) {
			(Some(svg), _) => match mount_svg(ui, el, svg, &format!("sf{}", node.id())) {
				None => Some(Missing::Undecodable),
				Some(pixels) => {
					s.vector = true;
					s.pixels = pixels;
					None
				},
			},
			(None, None) => Some(Missing::Absent),
			(None, Some(blob)) => match cx.st.images.acquire(ui, &shown.blob, blob.bytes()) {
				None => Some(Missing::Undecodable),
				Some((key, pixels)) => {
					s.key = Some(key);
					s.pixels = pixels;
					None
				},
			},
		};
		match (s.key, missing) {
			(Some(key), _) => frame(ui, el, key),
			(None, None) => {},
			(None, Some(why)) => placeholder(ui, el, &shown.alt, why),
		}
		ui.toggle_class(el, "missing", s.key.is_none() && !s.vector);
		ui.toggle_class(el, "sf-zoom", builtin.is_none() && (s.key.is_some() || s.vector));
	}
	if s.vector
		&& let Some(&svg) = ui.children(el).first()
	{
		let [w, h] = natural_size(shown.size, s.pixels);
		let mut style = InlineStyle::new()
			.with(P::Width, w)
			.with(P::Height, h)
			.with(P::MaxWidth, Length::Percent(100.0));
		if let Some(mh) = shown.max_h {
			style = style.with(P::MaxHeight, mh);
		}
		ui.set_style(svg, style);
		let name = if shown.alt.is_empty() {
			"Image"
		} else {
			shown.alt.as_str()
		};
		ui.set_attr(svg, "aria-label", name.to_owned());
	} else if s.key.is_some()
		&& let Some(&frame) = ui.children(el).first()
	{
		let [w, h] = natural_size(shown.size, s.pixels);
		ui.set_intrinsic(frame, Some([w, h]));
		ui.set_style(
			frame,
			shown
				.max_h
				.map_or_else(InlineStyle::new, |mh| InlineStyle::new().with(P::MaxHeight, mh)),
		);
		let name = if shown.alt.is_empty() {
			"Image"
		} else {
			shown.alt.as_str()
		};
		ui.set_attr(frame, "alt", name.to_owned());
	}
	s.shown = Some(shown);
}

/// A wire number as CSS px.
#[expect(clippy::cast_possible_truncation, reason = "CSS px sizes fit f32")]
const fn px(v: f64) -> f32 {
	v as f32
}

/// Mounts the painted frame of upload `key` into `el`.
fn frame<A: 'static>(ui: &mut Ui<A>, el: NodeId, key: ImageKey) {
	// An `img` is replaced content: its intrinsic size keeps the ratio as
	// the width shrinks.
	let frame = ui.create(Tag::Img);
	ui.add_class(frame, "sf-img-frame");
	ui.set_painter(
		frame,
		Some(Rc::new(move |cx: &mut PaintCx<'_>| {
			if let Some(image) = cx.image(key) {
				cx.scene.image(
					cx.content,
					gfx::Radii::all(RADIUS * cx.style.zoom()),
					image,
					1.0,
					gfx::Sampling::Linear,
				);
			}
		})),
	);
	ui.append(el, frame);
}

/// The MIME type of blobs mounted as inline SVG.
const SVG_MIME: &str = "image/svg+xml";

/// The largest SVG blob mounted inline; bigger ones show the placeholder.
const SVG_MAX_BYTES: usize = 256 * 1024;

/// The SVG element tags an inline image keeps (the painted subset, see
/// stencil-ui's SVG module); every other element (`script`, `foreignObject`,
/// `image`, `use`, `title`, …) is dropped with its subtree.
const SVG_TAGS: [Tag; 10] = [
	Tag::G,
	Tag::Defs,
	Tag::LinearGradient,
	Tag::Stop,
	Tag::Path,
	Tag::Circle,
	Tag::Line,
	Tag::Rect,
	Tag::Mask,
	Tag::Text,
];

/// The attributes an inline SVG keeps: geometry and presentation only (no
/// `style`, `on*`, `href`). A `url(…)` value survives only as a local
/// `url(#id)`, rewritten to the prefixed id.
const SVG_ATTRS: &[&str] = &[
	"id",
	"class",
	"viewBox",
	"preserveAspectRatio",
	"d",
	"x",
	"y",
	"x1",
	"y1",
	"x2",
	"y2",
	"cx",
	"cy",
	"r",
	"rx",
	"ry",
	"width",
	"height",
	"pathLength",
	"transform",
	"offset",
	"fill",
	"fill-opacity",
	"fill-rule",
	"stroke",
	"stroke-width",
	"stroke-opacity",
	"stroke-linecap",
	"stroke-linejoin",
	"stroke-dasharray",
	"stroke-dashoffset",
	"opacity",
	"stop-color",
	"stop-opacity",
	"gradientUnits",
	"gradientTransform",
	"mask",
	"maskUnits",
	"maskContentUnits",
	"text-anchor",
	"font-size",
	"font-weight",
	"display",
	"visibility",
];

/// A sanitized SVG element: its tag, kept attributes and children.
#[derive(Debug, PartialEq)]
struct SvgEl {
	/// The element (`Tag::Svg` at the root).
	tag:      Tag,
	/// Kept attributes, ids and local references prefixed.
	attrs:    Vec<(&'static str, String)>,
	/// Child elements, or the text of a `text` element.
	children: Vec<SvgChild>,
}

/// A child of a sanitized SVG element.
#[derive(Debug, PartialEq)]
enum SvgChild {
	/// An element.
	El(SvgEl),
	/// Text content (inside `text` only).
	Text(String),
}

/// A sanitized SVG document and its `viewBox` size (else `width`/`height`).
#[derive(Debug, PartialEq)]
struct Svg {
	/// The root `svg` element.
	root: SvgEl,
	/// The natural size in px.
	size: (f32, f32),
}

/// Parses and sanitizes SVG `bytes` (see [`SVG_TAGS`], [`SVG_ATTRS`]):
/// every `id` and local `url(#id)` gets `prefix`, so two mounted copies
/// never share ids. `None` for a non-`svg` document, one without a size, or
/// one over [`SVG_MAX_BYTES`].
fn sanitize_svg(bytes: &[u8], prefix: &str) -> Option<Svg> {
	if bytes.len() > SVG_MAX_BYTES {
		return None;
	}
	let doc = usvg::roxmltree::Document::parse(std::str::from_utf8(bytes).ok()?).ok()?;
	let root = doc.root_element();
	if root.tag_name().name() != "svg" {
		return None;
	}
	let num = |name: &str| {
		root
			.attribute(name)
			.and_then(|v| v.trim_end_matches("px").parse::<f32>().ok())
	};
	let view: Vec<f32> = root
		.attribute("viewBox")
		.map(|v| v.split([' ', ',']).filter_map(|n| n.parse().ok()).collect())
		.unwrap_or_default();
	let size = match view[..] {
		[_, _, w, h] => (w, h),
		_ => (num("width")?, num("height")?),
	};
	let mut el = svg_el(Tag::Svg, root, prefix);
	el.attrs
		.retain(|(name, _)| !matches!(*name, "width" | "height"));
	Some(Svg { root: el, size })
}

/// Sanitizes one element and its subtree.
fn svg_el(tag: Tag, node: usvg::roxmltree::Node<'_, '_>, prefix: &str) -> SvgEl {
	let attrs = node
		.attributes()
		.filter(|a| a.namespace().is_none())
		.filter_map(|a| {
			let name = *SVG_ATTRS.iter().find(|n| **n == a.name())?;
			let value = a.value();
			let value = if name == "id" {
				format!("{prefix}-{value}")
			} else if let Some(rest) = value.trim().strip_prefix("url(") {
				let id = rest.strip_suffix(')')?.trim().strip_prefix('#')?;
				format!("url(#{prefix}-{id})")
			} else if value.contains("url(") {
				return None;
			} else {
				value.to_owned()
			};
			Some((name, value))
		})
		.collect();
	let children = node
		.children()
		.filter_map(|child| {
			if child.is_text() {
				return (tag == Tag::Text)
					.then(|| SvgChild::Text(child.text().unwrap_or_default().to_owned()));
			}
			let tag = SVG_TAGS
				.into_iter()
				.find(|t| t.name() == child.tag_name().name())?;
			Some(SvgChild::El(svg_el(tag, child, prefix)))
		})
		.collect();
	SvgEl { tag, attrs, children }
}

/// Mounts SVG `bytes` into `el` as `svg.sf-img-svg[role=img]` DOM, so the
/// cascade styles and animates it (gradients, strokes, keyframes); ids are
/// prefixed with `prefix`. Returns the natural size, or `None` when the
/// bytes do not sanitize ([`sanitize_svg`]).
fn mount_svg<A: 'static>(
	ui: &mut Ui<A>,
	el: NodeId,
	bytes: &[u8],
	prefix: &str,
) -> Option<(u32, u32)> {
	let svg = sanitize_svg(bytes, prefix)?;
	let root = build_svg(ui, &svg.root);
	ui.add_class(root, "sf-img-svg");
	ui.set_attr(root, "role", "img");
	ui.append(el, root);
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "SVG sizes are small positive px"
	)]
	Some((svg.size.0.max(1.0).round() as u32, svg.size.1.max(1.0).round() as u32))
}

/// Creates the DOM of a sanitized element.
fn build_svg<A: 'static>(ui: &mut Ui<A>, svg: &SvgEl) -> NodeId {
	let el = ui.create(svg.tag);
	for (name, value) in &svg.attrs {
		if *name == "class" {
			for class in value.split_ascii_whitespace() {
				ui.add_class(el, class);
			}
		} else {
			ui.set_attr(el, name, value.clone());
		}
	}
	for child in &svg.children {
		match child {
			SvgChild::El(child) => {
				let child = build_svg(ui, child);
				ui.append(el, child);
			},
			SvgChild::Text(text) => {
				ui.append_text(el, text);
			},
		}
	}
	el
}

/// Mounts the placeholder card into `el`.
fn placeholder<A: 'static>(ui: &mut Ui<A>, el: NodeId, alt: &str, why: Missing) {
	let card = ui.create(Tag::Div);
	ui.add_class(card, "sf-img-card");
	ui.set_attr(card, "role", "img");
	ui.set_attr(card, "title", match why {
		Missing::Absent => "The image data has not arrived",
		Missing::Undecodable => "Not an image format Tern can show",
	});
	let icon = ui.create(Tag::Span);
	ui.add_class(icon, "sf-img-ic");
	chips::append_icon(ui, icon, Icon::Image);
	ui.append(card, icon);
	let text = ui.create(Tag::Span);
	ui.add_class(text, "sf-img-alt");
	let label = if alt.is_empty() {
		"Image unavailable"
	} else {
		alt
	};
	ui.append_text(text, label);
	ui.append(card, text);
	ui.append(el, card);
	ui.set_attr(card, "aria-label", format!("{label} (image unavailable)"));
}

/// Returns the image's upload reference to the view's idle cache.
pub fn unmount<A: 'static>(ui: &mut Ui<A>, st: &mut State, m: &Mounted) {
	if let Some(s) = m.get::<ImageState>()
		&& s.key.is_some()
		&& let Some(shown) = &s.shown
	{
		st.images.release(ui, &shown.blob);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn raster_cache_keeps_shared_images_alive_and_evicts_only_idle_uploads() {
		let mut png = Vec::new();
		stencil_image::encode_png(1, 1, &[stencil_ui::color::Rgba8::new(120, 80, 40, 128)], &mut png)
			.expect("PNG");
		let decoded = decode(&png).expect("decode");
		assert_eq!((decoded.0, decoded.1), (1, 1));
		assert_eq!(decoded.2, [60, 40, 20, 128], "in-place conversion keeps premultiplied alpha");

		let mut ui = Ui::<()>::new();
		let mut cache = ImageCache::default();
		let first = cache.acquire(&mut ui, "first", &png).expect("first upload");
		assert_eq!(cache.acquire(&mut ui, "first", &png), Some(first));
		cache.release(&mut ui, "first");
		cache.trim(&mut ui, 0);
		assert_eq!(
			cache.acquire(&mut ui, "first", &png),
			Some(first),
			"removing one occurrence never invalidates another mounted image"
		);
		cache.release(&mut ui, "first");
		cache.release(&mut ui, "first");
		assert_eq!(
			cache.acquire(&mut ui, "first", &png),
			Some(first),
			"scrolling away and back reuses the upload"
		);
		cache.release(&mut ui, "first");
		cache.trim(&mut ui, 0);
		let next = cache
			.acquire(&mut ui, "first", &png)
			.expect("evicted image decodes again");
		assert_ne!(next.0, first.0);
		cache.release(&mut ui, "first");
		cache.prune(&mut ui, &Surfaces::default());
		assert_ne!(
			cache
				.acquire(&mut ui, "first", &png)
				.expect("source eviction clears idle upload")
				.0,
			next.0
		);
		cache.clear(&mut ui);
	}

	#[test]
	fn math_sources_pick_delimiters_by_display() {
		assert_eq!(math_source("a^2\n\n+ b", true), "$$\na^2\n+ b\n$$\n");
		assert_eq!(math_source(" x\ny ", false), "\\(x y\\)");
	}

	#[test]
	fn svg_sanitizer_drops_unsafe_content_and_prefixes_ids() {
		let src = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 32" onload="x()"><script>x()</script><linearGradient id="g"><stop offset="0"/></linearGradient><path d="M0 0h1" fill="url(#g)" stroke="url(http://evil/x)" style="fill:red" onclick="x()"/><foreignObject/></svg>"#;
		let svg = sanitize_svg(src, "n1").expect("sanitizes");
		assert_eq!(svg.size, (64.0, 32.0));
		assert_eq!(svg.root.attrs, [("viewBox", "0 0 64 32".to_owned())]);
		let [SvgChild::El(grad), SvgChild::El(path)] = &svg.root.children[..] else {
			panic!("{:?}", svg.root.children)
		};
		assert_eq!(
			(grad.tag, &grad.attrs[..]),
			(Tag::LinearGradient, &[("id", "n1-g".to_owned())][..])
		);
		assert_eq!(path.attrs, [("d", "M0 0h1".to_owned()), ("fill", "url(#n1-g)".to_owned())]);
		assert!(sanitize_svg(b"<html/>", "n1").is_none());
		assert!(sanitize_svg(&vec![b' '; SVG_MAX_BYTES + 1], "n1").is_none());
	}

	#[test]
	fn builtin_images_keep_their_animation_hooks() {
		for (name, svg) in BUILTIN_IMAGES {
			let svg = sanitize_svg(svg, "b").unwrap_or_else(|| panic!("{name} sanitizes"));
			assert!(svg.size.0 > 0.0 && svg.size.1 > 0.0, "{name}");
		}
		let omp = sanitize_svg(BUILTIN_IMAGES[0].1, "b").expect("omp");
		let mut classes = Vec::new();
		let mut stack = vec![&omp.root];
		while let Some(el) = stack.pop() {
			classes.extend(
				el.attrs
					.iter()
					.filter(|(n, _)| *n == "class")
					.map(|(_, v)| v.as_str()),
			);
			stack.extend(el.children.iter().filter_map(|c| match c {
				SvgChild::El(el) => Some(el),
				SvgChild::Text(_) => None,
			}));
		}
		for hook in ["trace", "mark", "s0", "s1", "s2"] {
			assert!(classes.contains(&hook), "{hook} in {classes:?}");
		}
	}

	#[test]
	fn natural_size_completes_the_ratio_from_pixels() {
		assert_eq!(natural_size((Some(200.0), Some(50.0)), (10, 10)), [200.0, 50.0]);
		assert_eq!(natural_size((Some(200.0), None), (400, 100)), [200.0, 50.0]);
		assert_eq!(natural_size((None, Some(50.0)), (400, 100)), [200.0, 50.0]);
		assert_eq!(natural_size((None, None), (400, 100)), [400.0, 100.0]);
	}
}
