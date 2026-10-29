//! Apple Freeform pasteboard data as canvas shapes.
//!
//! A Freeform copy puts several parallel flavors on the pasteboard:
//! `PencilKit` ink (`com.apple.drawing`), the native object graph
//! (`CRLNativeData` plus its `TSUDescription` manifest), embedded media
//! (`CRLAsset.<id>`) and a rendered PNG/TIFF of the whole selection.
//! [`libfreeform`] decodes each tier independently; [`import`] turns what
//! decoded into [`Shape`]s and [`Asset`]s:
//!
//! - ink comes from the `PencilKit` drawing when it decodes (pressure, color
//!   and marker strokes as [`Pen::Highlighter`]), from the native graph's ink
//!   items otherwise;
//! - connectors become [`Arrow`]s (or [`Line`]s without a routed path), sticky
//!   notes [`Form::Note`]s in their color, text boxes [`Text`], shapes [`Geo`]
//!   or [`Polygon`], images with bytes [`Image`]s, groups [`Kind::Group`] with
//!   their children parented;
//! - when any item cannot be mapped (tables, files, media without bytes,
//!   unknown records) or the native graph failed, and the pasteboard carries a
//!   PNG/TIFF render, the whole import is that render as one image, so a paste
//!   never silently loses part of the selection.
//!
//! Shapes come out in page units relative to the import's own top-left at
//! `(0, 0)`; the editor offsets them to the paste point.

use std::{collections::HashMap, sync::Arc};

use glam::DVec2;
use libfreeform::{
	FreeformBlobs, FreeformBoardItem, FreeformColor, FreeformCompatibility,
	FreeformConnectorEndpoint, FreeformFlavor, FreeformFrame, FreeformInkStroke, FreeformItemKind,
	FreeformPaint, FreeformPasteboard, FreeformPath, FreeformPathCommand, FreeformText,
	FreeformTier, TsuValue, decode_pasteboard,
};
use stencil_color::Rgba8;
use stencil_image::Format;

use crate::model::{
	Align, Arrow, Asset, AssetId, Color, Crop, Easing, Form, Geo, Head, Heads, Ids, Image, Ink,
	InkPoint, Kind, Label, Line, Pen, Polygon, Pressure, Route, Shape, Stroke, Terminal, Text,
	TextStyle, VAlign, ZIndex,
};

/// The pasteboard types an import reads, besides the dynamic
/// `com.apple.freeform.CRLAsset.<id>` media flavors ([`wanted`] accepts
/// those too).
pub const FLAVORS: &[&str] = &[
	"com.apple.drawing",
	"com.apple.freeform.CRLNativeData",
	"com.apple.freeform.CRLNativeMetadata",
	"com.apple.freeform.TSUDescription",
	"public.png",
	"Apple PNG pasteboard type",
	"public.tiff",
	"NeXT TIFF v4.0 pasteboard type",
];

/// The prefix of the per-asset media flavors.
const ASSET_PREFIX: &str = "com.apple.freeform.CRLAsset.";

/// Whether a paste should read the pasteboard type `uti` for [`import`].
#[must_use]
pub fn wanted(uti: &str) -> bool {
	FLAVORS.contains(&uti)
		|| uti
			.get(..ASSET_PREFIX.len())
			.is_some_and(|prefix| prefix.eq_ignore_ascii_case(ASSET_PREFIX))
			&& uti.len() > ASSET_PREFIX.len()
}

/// Whether pasteboard type `uti` is one only Freeform writes (its ink,
/// object graph or media), not one of the renders every app's image copy
/// carries: a pasteboard with such a type is a Freeform copy.
#[must_use]
pub fn native(uti: &str) -> bool {
	wanted(uti)
		&& !matches!(
			uti,
			"public.png"
				| "Apple PNG pasteboard type"
				| "public.tiff"
				| "NeXT TIFF v4.0 pasteboard type"
		)
}

/// What a Freeform paste adds to a document.
#[derive(Clone, Debug, PartialEq)]
pub struct Import {
	/// The shapes, parents before their children. Top-level shapes have no
	/// parent and keys ordered back to front; their page bounds start at
	/// `(0, 0)`.
	pub shapes: Vec<Shape>,
	/// The image assets the shapes show, one per distinct [`AssetId`].
	pub assets: Vec<Asset>,
}

/// Decodes pasteboard `flavors` (exact type, bytes) and maps them to shapes
/// minted from `ids`; `None` when nothing usable decoded.
pub fn import(flavors: Vec<(String, Vec<u8>)>, ids: &mut Ids) -> Option<Import> {
	let flavors = flavors
		.into_iter()
		.map(|(uti, bytes)| FreeformFlavor { uti, bytes })
		.collect();
	let pasteboard = decode_pasteboard(FreeformBlobs { change_count: None, flavors });
	from_pasteboard(&pasteboard, ids)
}

/// [`import`] for an already decoded pasteboard.
pub fn from_pasteboard(pasteboard: &FreeformPasteboard, ids: &mut Ids) -> Option<Import> {
	let _span = tracing::debug_span!("freeform_import").entered();
	let mut cx = Cx { pasteboard, ids, assets: Vec::new(), unsupported: false };
	let mut nodes = cx.nodes();
	let native_failed = matches!(pasteboard.native, FreeformTier::Failed(_))
		|| matches!(
			&pasteboard.native,
			FreeformTier::Decoded(native)
				if matches!(native.compatibility, FreeformCompatibility::Unsupported { .. })
		);
	if nodes.is_empty() || cx.unsupported || native_failed {
		let mapped = std::mem::take(&mut cx.assets);
		if let Some(render) = cx.render() {
			tracing::debug!(
				mapped = nodes.len(),
				unsupported = cx.unsupported,
				native_failed,
				"freeform paste falls back to its render"
			);
			nodes = vec![render];
		} else {
			cx.assets = mapped;
		}
	}
	if nodes.is_empty() {
		return None;
	}
	let (lo, _) = union(&nodes)?;
	let mut shapes = Vec::new();
	for node in &mut nodes {
		node.shape.x -= lo.x;
		node.shape.y -= lo.y;
	}
	flatten(nodes, None, &mut shapes);
	crate::model::sanitize::shapes(&mut shapes);
	Some(Import { shapes, assets: cx.assets })
}

/// A mapped shape in its parent's space (the Freeform canvas for top-level
/// shapes until [`from_pasteboard`] rebases them) with its page-space bounds.
struct Node {
	shape:    Shape,
	children: Vec<Self>,
	lo:       DVec2,
	hi:       DVec2,
}

impl Node {
	/// A leaf at `origin` turned by `rotation`, bounded by `local` points.
	fn leaf(
		id: crate::model::Id,
		origin: DVec2,
		rotation: f64,
		kind: Kind,
		local: &[DVec2],
	) -> Self {
		let (sin, cos) = rotation.sin_cos();
		let mut lo = DVec2::splat(f64::INFINITY);
		let mut hi = DVec2::splat(f64::NEG_INFINITY);
		for p in local {
			let page = origin + DVec2::new(p.x * cos - p.y * sin, p.x * sin + p.y * cos);
			lo = lo.min(page);
			hi = hi.max(page);
		}
		if local.is_empty() {
			lo = origin;
			hi = origin;
		}
		let mut shape = Shape::new(id, ZIndex::first(), kind);
		shape.x = origin.x;
		shape.y = origin.y;
		shape.rotation = rotation;
		Self { shape, children: Vec::new(), lo, hi }
	}
}

/// The page bounds of `nodes`.
fn union(nodes: &[Node]) -> Option<(DVec2, DVec2)> {
	nodes.iter().fold(None, |acc, node| {
		Some(match acc {
			None => (node.lo, node.hi),
			Some((lo, hi)) => (lo.min(node.lo), hi.max(node.hi)),
		})
	})
}

/// Appends `nodes` (siblings, back to front) and their descendants with
/// fresh paint-order keys.
fn flatten(nodes: Vec<Node>, parent: Option<crate::model::Id>, out: &mut Vec<Shape>) {
	let keys = ZIndex::n_between(None, None, nodes.len());
	for (mut node, index) in nodes.into_iter().zip(keys) {
		node.shape.parent = parent;
		node.shape.index = index;
		let id = node.shape.id;
		out.push(node.shape);
		flatten(node.children, Some(id), out);
	}
}

/// Import state: the decoded pasteboard, the id source, the assets so far
/// and whether anything had to be left out.
struct Cx<'a> {
	pasteboard:  &'a FreeformPasteboard,
	ids:         &'a mut Ids,
	assets:      Vec<Asset>,
	unsupported: bool,
}

impl Cx<'_> {
	/// Every decoded tier as top-level nodes in paint order.
	fn nodes(&mut self) -> Vec<Node> {
		let pasteboard = self.pasteboard;
		let strokes = match &pasteboard.drawing {
			FreeformTier::Decoded(drawing) => drawing.strokes.as_slice(),
			FreeformTier::Absent | FreeformTier::Failed(_) => &[],
		};
		let mut drawing: Vec<Node> = strokes
			.iter()
			.filter_map(|stroke| self.ink(stroke, DVec2::ZERO))
			.collect();
		let native_ink = drawing.is_empty();
		let FreeformTier::Decoded(native) = &pasteboard.native else {
			return drawing;
		};
		let by_uuid: HashMap<&str, &FreeformBoardItem> = native
			.items
			.iter()
			.map(|item| (item.uuid.as_str(), item))
			.collect();
		let mut nodes = Vec::new();
		for item in native.items.iter().filter(|item| item.parent_id.is_none()) {
			if !native_ink && matches!(item.kind, FreeformItemKind::Ink { .. }) {
				// The drawing is the canonical ink; it takes the place of the
				// first native ink item in paint order.
				nodes.append(&mut drawing);
				continue;
			}
			self.item(item, &by_uuid, native_ink, &mut nodes);
		}
		drawing.append(&mut nodes);
		drawing
	}

	/// Appends the nodes one native board item maps to.
	fn item(
		&mut self,
		item: &FreeformBoardItem,
		by_uuid: &HashMap<&str, &FreeformBoardItem>,
		native_ink: bool,
		out: &mut Vec<Node>,
	) {
		let frame = item.geometry.frame;
		let opacity = item.style.opacity.map_or(1.0, |o| o.clamp(0.0, 1.0) as f32);
		let start = out.len();
		match (&item.kind, frame) {
			(FreeformItemKind::Group { child_ids, .. }, _) => {
				let mut children = Vec::new();
				for child in child_ids.iter().filter_map(|id| by_uuid.get(id.as_str())) {
					if native_ink || !matches!(child.kind, FreeformItemKind::Ink { .. }) {
						self.item(child, by_uuid, native_ink, &mut children);
					}
				}
				if let Some(group) = self.group(children) {
					out.push(group);
				}
			},
			(FreeformItemKind::Ink { strokes }, _) => {
				if native_ink {
					let offset = frame.map_or(DVec2::ZERO, |f| DVec2::new(f.x, f.y));
					out.extend(strokes.iter().filter_map(|stroke| self.ink(stroke, offset)));
				}
			},
			(_, None) => self.unsupported = true,
			(kind, Some(frame)) => {
				if let Some(node) = self.native(item, kind, frame) {
					out.push(node);
				} else {
					self.unsupported = true;
				}
			},
		}
		for node in &mut out[start..] {
			node.shape.opacity *= opacity;
		}
	}

	/// A group around `children` (in page space), which become local to it.
	fn group(&mut self, mut children: Vec<Node>) -> Option<Node> {
		let (lo, hi) = union(&children)?;
		for child in &mut children {
			child.shape.x -= lo.x;
			child.shape.y -= lo.y;
		}
		let mut shape = Shape::new(self.ids.mint(), ZIndex::first(), Kind::Group);
		shape.x = lo.x;
		shape.y = lo.y;
		Some(Node { shape, children, lo, hi })
	}

	/// One pressure stroke, its points rebased to their minimum corner.
	fn ink(&mut self, stroke: &FreeformInkStroke, offset: DVec2) -> Option<Node> {
		let t = stroke.transform;
		let page: Vec<(DVec2, f32)> = stroke
			.points
			.iter()
			.filter(|p| p.x.is_finite() && p.y.is_finite())
			.map(|p| {
				let at = DVec2::new(t.a * p.x + t.c * p.y + t.tx, t.b * p.x + t.d * p.y + t.ty);
				(at + offset, p.force.unwrap_or(0.5).clamp(0.0, 1.0) as f32)
			})
			.collect();
		if page.is_empty() || !page.iter().all(|(p, _)| p.is_finite()) {
			return None;
		}
		let lo = page
			.iter()
			.fold(DVec2::splat(f64::INFINITY), |lo, (p, _)| lo.min(*p));
		let hi = page
			.iter()
			.fold(DVec2::splat(f64::NEG_INFINITY), |hi, (p, _)| hi.max(*p));
		let points: Arc<[InkPoint]> = page
			.iter()
			.map(|&(p, pressure)| {
				let local = p - lo;
				InkPoint { x: local.x as f32, y: local.y as f32, pressure }
			})
			.collect();
		let widths: Vec<f64> = stroke
			.points
			.iter()
			.map(|p| p.width.unwrap_or(8.0))
			.collect();
		let size = (widths.iter().sum::<f64>() / widths.len().max(1) as f64).clamp(1.0, 64.0);
		let marker = stroke.ink_type.to_ascii_lowercase().contains("marker");
		let ink = Ink {
			pen: if marker { Pen::Highlighter } else { Pen::Ink },
			color: stroke
				.color
				.as_ref()
				.map_or(Color::Rgba(Rgba8([0, 0, 0, 255])), rgba),
			size: size as f32,
			points,
			pressure: Pressure::Real,
			thinning: if marker { 0.0 } else { 0.62 },
			smoothing: if marker { 0.5 } else { 0.62 },
			streamline: if marker { 0.38 } else { 0.28 },
			easing: if marker { Easing::Sine } else { Easing::Pen },
			nib: None,
			closed: false,
			fill: None,
			fill_style: Default::default(),
		};
		let mut node = Node::leaf(self.ids.mint(), lo, 0.0, Kind::Ink(ink), &[]);
		node.hi = hi;
		Some(node)
	}

	/// A non-ink, non-group item with a frame; `None` when it has no
	/// faithful mapping.
	fn native(
		&mut self,
		item: &FreeformBoardItem,
		kind: &FreeformItemKind,
		frame: FreeformFrame,
	) -> Option<Node> {
		if ![frame.x, frame.y, frame.w, frame.h, frame.rotation]
			.iter()
			.all(|v| v.is_finite())
		{
			return None;
		}
		let size = DVec2::new(frame.w, frame.h);
		// Freeform turns a frame about its center; shapes turn about their
		// local origin, so the origin is the turned top-left corner.
		let center = DVec2::new(frame.x, frame.y) + size / 2.0;
		let origin = center + DVec2::from_angle(frame.rotation).rotate(-size / 2.0);
		let corners = [DVec2::ZERO, DVec2::new(size.x, 0.0), size, DVec2::new(0.0, size.y)];
		let fill = paint(item.style.fill.as_ref());
		let stroke = item.style.stroke.as_ref();
		let stroke_color = stroke.and_then(|s| paint(Some(&s.paint)));
		let stroke_width = stroke.map_or(0.0, |s| s.width.max(0.0)) as f32;
		let class = item.class_name.as_deref().unwrap_or_default();
		let line_color = stroke_color
			.or(fill)
			.unwrap_or(Color::Rgba(Rgba8([0, 0, 0, 255])));
		let id = self.ids.mint();
		let leaf = |kind: Kind, local: &[DVec2]| Node::leaf(id, origin, frame.rotation, kind, local);
		Some(match kind {
			FreeformItemKind::Connector { tail, head, routing, path } => {
				let heads = Heads { start: head_of(tail), end: head_of(head), size: None };
				let stroke =
					Stroke { color: line_color, width: stroke_width.max(2.0), ..Stroke::default() };
				let points = path_points(path.as_ref());
				if let [first, middle @ .., last] = points.as_slice() {
					let route = route_of(routing.as_deref(), path.as_ref());
					let arrow = Arrow {
						start: Terminal { point: *first, bind: None },
						end: Terminal { point: *last, bind: None },
						route,
						bend: None,
						waypoints: middle.to_vec(),
						stroke,
						heads,
						label: String::new(),
						label_at: 0.5,
					};
					leaf(Kind::Arrow(arrow), &points)
				} else {
					let ends = [
						tail
							.point
							.map_or_else(|| DVec2::new(0.0, size.y), |p| DVec2::new(p.x, p.y)),
						head
							.point
							.map_or_else(|| DVec2::new(size.x, 0.0), |p| DVec2::new(p.x, p.y)),
					];
					leaf(
						Kind::Line(Line {
							start: ends[0],
							end: ends[1],
							stroke,
							heads,
							waypoints: Vec::new(),
							spline: false,
						}),
						&ends,
					)
				}
			},
			FreeformItemKind::StickyNote { text } => {
				// A note's color is its paper.
				let paper = fill.unwrap_or(Color::Rgba(Rgba8([255, 229, 138, 255])));
				let geo = Geo {
					form:       Form::Note,
					w:          size.x,
					h:          size.y,
					stroke:     Stroke { color: paper, ..Stroke::default() },
					fill:       None,
					label:      Label {
						text:  text.as_ref().map_or_else(String::new, |t| t.plain.clone()),
						style: text_style(text.as_ref(), Align::Center, VAlign::Middle),
					},
					fill_style: Default::default(),
					grown:      DVec2::ZERO,
				};
				leaf(Kind::Geo(geo), &corners)
			},
			FreeformItemKind::TextBox { text } => text_box(text.as_ref(), size, &leaf),
			FreeformItemKind::Shape { .. } if hint(item, "textbox") => text_box(None, size, &leaf),
			FreeformItemKind::Url { url, title } => {
				let label = title
					.as_ref()
					.or(url.as_ref())
					.filter(|l| !l.trim().is_empty())?;
				let text = Text {
					text:     label.clone(),
					w:        size.x,
					h:        size.y,
					style:    TextStyle {
						align: Align::Start,
						valign: VAlign::Top,
						..TextStyle::default()
					},
					autosize: false,
				};
				leaf(Kind::Text(text), &corners)
			},
			FreeformItemKind::Shape { .. } | FreeformItemKind::Unknown
				if frame.w.abs() < 0.01 || frame.h.abs() < 0.01 =>
			{
				let stroke =
					Stroke { color: line_color, width: stroke_width.max(2.0), ..Stroke::default() };
				let ends = [DVec2::ZERO, size];
				let line = Line {
					start: ends[0],
					end: ends[1],
					stroke,
					heads: Heads::default(),
					waypoints: Vec::new(),
					spline: false,
				};
				leaf(Kind::Line(line), &ends)
			},
			FreeformItemKind::Shape { preset, path } => {
				let stroke = Stroke {
					color: stroke_color.unwrap_or(Color::Rgba(Rgba8([0, 0, 0, 255]))),
					width: stroke_width,
					..Stroke::default()
				};
				let points = path_points(path.as_ref());
				if points.len() >= 3 {
					let polygon = Polygon {
						points: points.clone(),
						stroke,
						fill,
						label: Label::default(),
						fill_style: Default::default(),
						grown: DVec2::ZERO,
					};
					leaf(Kind::Polygon(polygon), &points)
				} else {
					let preset = preset.as_deref().unwrap_or_default().to_ascii_lowercase();
					let form = if ["oval", "circle", "ellipse"]
						.iter()
						.any(|k| preset.contains(k))
					{
						Form::Ellipse
					} else if preset.contains("triangle") {
						Form::Triangle
					} else if preset.contains("diamond") {
						Form::Diamond
					} else if preset.contains("hexagon") {
						Form::Hexagon
					} else if preset.contains("parallelogram") {
						Form::Parallelogram
					} else if preset.contains("star") {
						Form::Star
					} else if preset.contains("cylinder") || preset.contains("database") {
						Form::Cylinder
					} else {
						Form::Rect
					};
					let geo = Geo {
						form,
						w: size.x,
						h: size.y,
						stroke,
						fill,
						label: Label::default(),
						fill_style: Default::default(),
						grown: DVec2::ZERO,
					};
					leaf(Kind::Geo(geo), &corners)
				}
			},
			FreeformItemKind::Image { asset_id, crop, .. } => {
				let asset = self.asset(asset_id.as_deref()?)?;
				let crop = crop.map(|c| Crop { x: c.x, y: c.y, w: c.w, h: c.h });
				leaf(Kind::Image(Image { asset, w: size.x, h: size.y, crop }), &corners)
			},
			FreeformItemKind::Media { asset_id, .. } => {
				let asset = self.asset(asset_id.as_deref()?)?;
				leaf(Kind::Image(Image { asset, w: size.x, h: size.y, crop: None }), &corners)
			},
			FreeformItemKind::Table { .. }
			| FreeformItemKind::File { .. }
			| FreeformItemKind::Usdz { .. }
			| FreeformItemKind::Unknown
			| FreeformItemKind::Group { .. }
			| FreeformItemKind::Ink { .. } => {
				tracing::debug!(class, "freeform item has no canvas mapping");
				return None;
			},
		})
	}

	/// The id of the picture in asset `id`'s captured bytes, adding it to
	/// the import's assets once; `None` without bytes or for non-images.
	fn asset(&mut self, id: &str) -> Option<AssetId> {
		let bytes = self.pasteboard.assets.get(id)?.bytes.as_deref()?;
		self.add_asset(bytes).map(|asset| asset.id)
	}

	/// Adds an encoded image to the import's assets (deduplicated by id).
	fn add_asset(&mut self, bytes: &[u8]) -> Option<&Asset> {
		let info = stencil_image::info(bytes).ok()?;
		let id = AssetId::of(bytes);
		let at = self
			.assets
			.iter()
			.position(|a| a.id == id)
			.unwrap_or_else(|| {
				self.assets.push(Asset {
					id,
					mime: info.format.mime().into(),
					width: info.width,
					height: info.height,
					bytes: Arc::from(bytes),
				});
				self.assets.len() - 1
			});
		self.assets.get(at)
	}

	/// The first decodable PNG/TIFF render as one image, sized in points by
	/// its stated density.
	fn render(&mut self) -> Option<Node> {
		let pasteboard = self.pasteboard;
		pasteboard.renders.iter().find_map(|render| {
			let info = stencil_image::info(&render.bytes).ok()?;
			if !matches!(info.format, Format::Png | Format::Tiff)
				|| info.width == 0
				|| info.height == 0
			{
				return None;
			}
			let scale = info
				.density
				.filter(|d| *d > 0.0)
				.map_or(1.0, |dpi| 72.0 / f64::from(dpi));
			let asset = self.add_asset(&render.bytes)?.id;
			let w = f64::from(info.width) * scale;
			let h = f64::from(info.height) * scale;
			let corners = [DVec2::ZERO, DVec2::new(w, h)];
			let image = Image { asset, w, h, crop: None };
			Some(Node::leaf(self.ids.mint(), DVec2::ZERO, 0.0, Kind::Image(image), &corners))
		})
	}
}

/// A text box `size` large from `text`.
fn text_box(
	text: Option<&FreeformText>,
	size: DVec2,
	leaf: &dyn Fn(Kind, &[DVec2]) -> Node,
) -> Node {
	let corners = [DVec2::ZERO, size];
	let text = Text {
		text:     text.map_or_else(String::new, |t| t.plain.clone()),
		w:        size.x,
		h:        size.y,
		style:    text_style(text, Align::Start, VAlign::Top),
		autosize: false,
	};
	leaf(Kind::Text(text), &corners)
}

/// The style of `text`'s first run over the given alignment defaults.
fn text_style(text: Option<&FreeformText>, align: Align, valign: VAlign) -> TextStyle {
	let defaults = TextStyle::default();
	let run = text.and_then(|t| t.runs.first());
	let valign = match text
		.and_then(|t| t.vertical_alignment.as_deref())
		.map(str::to_ascii_lowercase)
	{
		Some(v) if v.contains("top") => VAlign::Top,
		Some(v) if v.contains("bottom") => VAlign::Bottom,
		Some(v) if v.contains("middle") || v.contains("center") => VAlign::Middle,
		_ => valign,
	};
	let align = match run
		.and_then(|r| r.paragraph_alignment.as_deref())
		.map(str::to_ascii_lowercase)
	{
		Some(a) if a.contains("center") => Align::Center,
		Some(a) if a.contains("right") => Align::End,
		Some(a) if a.contains("left") => Align::Start,
		_ => align,
	};
	TextStyle {
		color: run
			.and_then(|r| paint(r.fill.as_ref()))
			.unwrap_or(Color::Rgba(Rgba8([15, 23, 42, 255]))),
		size: run
			.and_then(|r| r.font_size)
			.filter(|s| s.is_finite() && *s > 0.0)
			.map_or(defaults.size, |s| s as f32),
		align,
		valign,
		bold: run.and_then(|r| r.bold).unwrap_or(false),
		italic: run.and_then(|r| r.italic).unwrap_or(false),
		underline: run
			.and_then(|r| r.underline.as_deref())
			.is_some_and(|u| !u.is_empty() && !u.eq_ignore_ascii_case("none")),
	}
}

/// A Freeform color as straight 8-bit sRGB.
fn rgba(color: &FreeformColor) -> Color {
	let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
	Color::Rgba(Rgba8([byte(color.red), byte(color.green), byte(color.blue), byte(color.alpha)]))
}

/// A solid paint's color.
fn paint(paint: Option<&FreeformPaint>) -> Option<Color> {
	match paint? {
		FreeformPaint::Solid { color } => Some(rgba(color)),
		FreeformPaint::LinearGradient { stops, .. } | FreeformPaint::RadialGradient { stops, .. } => {
			stops.first().map(|stop| rgba(&stop.color))
		},
		FreeformPaint::Image { .. } | FreeformPaint::Unknown { .. } => None,
	}
}

/// The arrowhead a connector end's line-end decoration names.
fn head_of(end: &FreeformConnectorEndpoint) -> Head {
	let Some(name) = end.line_end.as_deref().map(str::to_ascii_lowercase) else {
		return Head::None;
	};
	if name.is_empty() || name.contains("none") {
		Head::None
	} else if name.contains("open") {
		Head::Open
	} else if name.contains("circle") || name.contains("dot") {
		Head::Dot
	} else if name.contains("diamond") || name.contains("square") {
		Head::Diamond
	} else if name.contains("bar") || name.contains("line") {
		Head::Bar
	} else {
		Head::Filled
	}
}

/// A connector's route from its routing name, or from its path's curves.
fn route_of(routing: Option<&str>, path: Option<&FreeformPath>) -> Route {
	let routing = routing.map_or_else(String::new, str::to_ascii_lowercase);
	let curved = path.is_some_and(|p| {
		p.commands.iter().any(|c| {
			matches!(c, FreeformPathCommand::Quadratic { .. } | FreeformPathCommand::Cubic { .. })
		})
	});
	if routing.contains("orthogonal") || routing.contains("corner") || routing.contains("elbow") {
		Route::Elbow
	} else if routing.contains("curve") || curved {
		Route::Curve
	} else {
		Route::Straight
	}
}

/// A local path's on-curve points, finite only.
fn path_points(path: Option<&FreeformPath>) -> Vec<DVec2> {
	path.map_or_else(Vec::new, |path| {
		path
			.commands
			.iter()
			.filter_map(|command| match command {
				FreeformPathCommand::Move { point }
				| FreeformPathCommand::Line { point }
				| FreeformPathCommand::Quadratic { point, .. }
				| FreeformPathCommand::Cubic { point, .. } => Some(DVec2::new(point.x, point.y)),
				FreeformPathCommand::Close => None,
			})
			.filter(|p| p.is_finite())
			.collect()
	})
}

/// Whether a manifest routing hint is `true`.
fn hint(item: &FreeformBoardItem, key: &str) -> bool {
	matches!(item.hints.get(key), Some(TsuValue::Bool(true)))
}

#[cfg(test)]
mod tests {
	use std::collections::BTreeMap;

	use libfreeform::{
		FreeformAsset, FreeformDrawing, FreeformGeometry, FreeformInkPoint, FreeformInkPointRole,
		FreeformNative, FreeformStyle, FreeformTransform,
	};

	use super::*;

	const DRAWING: &[u8] = include_bytes!("../tests/fixtures/freeform/ink-pen.drawing");
	const BOARD: &[u8] = include_bytes!("../tests/fixtures/freeform/real-board.crlnative");
	const BOARD_TSU: &[u8] = include_bytes!("../tests/fixtures/freeform/real-board.tsudescription");
	const MIXED: &[u8] = include_bytes!("../tests/fixtures/freeform/native-mixed.crlnative");
	const MIXED_TSU: &[u8] =
		include_bytes!("../tests/fixtures/freeform/native-mixed.tsudescription");

	fn flavor(uti: &str, bytes: &[u8]) -> (String, Vec<u8>) {
		(uti.into(), bytes.into())
	}

	fn png(width: u32, height: u32) -> Vec<u8> {
		let mut out = Vec::new();
		let pixels = vec![Rgba8([10, 20, 30, 255]); (width * height) as usize];
		stencil_image::encode_png(width, height, &pixels, &mut out).unwrap();
		out
	}

	fn top_left(import: &Import) -> DVec2 {
		import
			.shapes
			.iter()
			.filter(|s| s.parent.is_none())
			.fold(DVec2::splat(f64::INFINITY), |lo, s| lo.min(DVec2::new(s.x, s.y)))
	}

	fn assert_ordered(shapes: &[&Shape]) {
		assert!(shapes.windows(2).all(|w| w[0].index < w[1].index), "keys ascend back to front");
	}

	#[test]
	fn wanted_flavors() {
		assert!(wanted("com.apple.drawing"));
		assert!(wanted("public.png"));
		assert!(wanted("com.apple.freeform.CRLAsset.1234.png"));
		assert!(wanted("com.apple.freeform.crlasset.x"));
		assert!(!wanted("com.apple.freeform.CRLAsset."));
		assert!(!wanted("public.utf8-plain-text"));
	}

	#[test]
	fn pencilkit_strokes_keep_pressure_and_color() {
		let mut ids = Ids::new(1);
		let import = import(vec![flavor("com.apple.drawing", DRAWING)], &mut ids).unwrap();
		assert_eq!(import.shapes.len(), 2);
		assert!(import.assets.is_empty());
		assert_eq!(top_left(&import), DVec2::ZERO);
		let inks: Vec<&Ink> = import
			.shapes
			.iter()
			.map(|s| match &s.kind {
				Kind::Ink(ink) => ink,
				other => panic!("expected ink, got {other:?}"),
			})
			.collect();
		assert_eq!(inks[0].points.len(), 4);
		assert_eq!(inks[1].points.len(), 2);
		assert!((inks[0].points[0].pressure - 0.2).abs() < 1e-6);
		assert!((inks[1].points[0].pressure - 0.3).abs() < 1e-6);
		for ink in &inks {
			assert_eq!(ink.color, Color::Rgba(Rgba8([0xff, 0x42, 0x45, 0xff])));
			assert_eq!(ink.pen, Pen::Ink);
			assert_eq!(ink.pressure, Pressure::Real);
			assert!((1.0..=64.0).contains(&ink.size));
			// Points are rebased per stroke: each stroke's own minimum is 0.
			let min_x = ink.points.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
			let min_y = ink.points.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
			assert_eq!((min_x, min_y), (0.0, 0.0));
		}
		// The second stroke starts 40pt below the first's origin.
		assert!((import.shapes[1].y - 40.0).abs() < 1e-9);
		assert_ordered(&import.shapes.iter().collect::<Vec<_>>());
	}

	#[test]
	fn real_board_maps_native_items() {
		let mut ids = Ids::new(2);
		let import = import(
			vec![
				flavor("com.apple.freeform.CRLNativeData", BOARD),
				flavor("com.apple.freeform.TSUDescription", BOARD_TSU),
			],
			&mut ids,
		)
		.unwrap();
		// Ten items: three without a frame, a table and an image without bytes
		// have no mapping and there is no render to fall back to.
		let kinds: Vec<&str> = import
			.shapes
			.iter()
			.map(|s| match &s.kind {
				Kind::Geo(_) => "geo",
				Kind::Line(_) => "line",
				Kind::Text(_) => "text",
				other => panic!("unexpected {other:?}"),
			})
			.collect();
		assert_eq!(kinds, ["line", "geo", "geo", "geo", "line", "geo"]);
		let sticky = import
			.shapes
			.iter()
			.find_map(|s| match &s.kind {
				Kind::Geo(geo) if geo.form == Form::Note => Some(geo),
				_ => None,
			})
			.unwrap();
		assert_eq!((sticky.w, sticky.h), (200.0, 200.0));
		let lo = import
			.shapes
			.iter()
			.fold(DVec2::splat(f64::INFINITY), |lo, s| {
				let local = match &s.kind {
					Kind::Line(l) => l.start.min(l.end),
					_ => DVec2::ZERO,
				};
				let (sin, cos) = s.rotation.sin_cos();
				let turned = DVec2::new(local.x * cos - local.y * sin, local.x * sin + local.y * cos);
				lo.min(DVec2::new(s.x, s.y) + turned)
			});
		assert!(lo.x.abs() < 1e-6 && lo.y.abs() < 1e-6, "bounds start at the origin: {lo}");
	}

	#[test]
	fn unsupported_items_fall_back_to_the_render() {
		let mut ids = Ids::new(3);
		let render = png(8, 6);
		let import = import(
			vec![
				flavor("com.apple.freeform.CRLNativeData", MIXED),
				flavor("com.apple.freeform.TSUDescription", MIXED_TSU),
				flavor("public.png", &render),
			],
			&mut ids,
		)
		.unwrap();
		assert_eq!(import.shapes.len(), 1);
		let Kind::Image(image) = &import.shapes[0].kind else {
			panic!("expected an image")
		};
		assert_eq!((image.w, image.h), (8.0, 6.0));
		assert_eq!(import.assets.len(), 1);
		assert_eq!(import.assets[0].id, image.asset);
		assert_eq!(import.assets[0].mime, "image/png");
		assert_eq!((import.assets[0].width, import.assets[0].height), (8, 6));
	}

	#[test]
	fn garbage_and_empty_input_import_nothing() {
		let mut ids = Ids::new(4);
		assert!(import(Vec::new(), &mut ids).is_none());
		assert!(import(vec![flavor("com.apple.drawing", b"garbage")], &mut ids).is_none());
		assert!(
			import(vec![flavor("com.apple.freeform.CRLNativeData", b"\0\0\0")], &mut ids).is_none()
		);
		assert!(import(vec![flavor("public.png", b"not a png")], &mut ids).is_none());
		// Only unknown native items and no render: nothing to show.
		assert!(
			import(
				vec![
					flavor("com.apple.freeform.CRLNativeData", MIXED),
					flavor("com.apple.freeform.TSUDescription", MIXED_TSU),
				],
				&mut ids,
			)
			.is_none()
		);
	}

	fn item(uuid: &str, frame: Option<FreeformFrame>, kind: FreeformItemKind) -> FreeformBoardItem {
		FreeformBoardItem {
			index: 0,
			uuid: uuid.into(),
			parent_id: None,
			class_name: None,
			hints: BTreeMap::new(),
			geometry: FreeformGeometry { frame, ..FreeformGeometry::default() },
			style: FreeformStyle::default(),
			kind,
			record_ranges: Vec::new(),
			raw_data: Vec::new(),
		}
	}

	#[expect(clippy::unnecessary_wraps, reason = "items take an optional frame")]
	fn frame(x: f64, y: f64, w: f64, h: f64) -> Option<FreeformFrame> {
		Some(FreeformFrame { x, y, w, h, rotation: 0.0 })
	}

	fn marker() -> FreeformInkStroke {
		let point = |x, y, force| FreeformInkPoint {
			x,
			y,
			width: Some(20.0),
			force,
			..FreeformInkPoint::default()
		};
		FreeformInkStroke {
			ink_type:       "marker".into(),
			ink_identifier: "com.apple.ink.marker".into(),
			color:          Some(FreeformColor {
				color_space: "sRGB".into(),
				red:         1.0,
				green:       1.0,
				blue:        0.0,
				alpha:       0.5,
				hex:         "#ffff00".into(),
			}),
			transform:      FreeformTransform { tx: 5.0, ..FreeformTransform::default() },
			point_role:     FreeformInkPointRole::SplineControl,
			points:         vec![point(0.0, 0.0, None), point(30.0, 10.0, Some(0.9))],
			visible_ranges: None,
			random_seed:    None,
			raw_data:       Vec::new(),
		}
	}

	#[test]
	fn groups_parent_children_and_assets_dedupe() {
		let bytes = png(4, 2);
		let image = |asset: &str| FreeformItemKind::Image {
			asset_id: Some(asset.into()),
			crop:     None,
			mask:     None,
		};
		let mut a = item("A", frame(100.0, 200.0, 40.0, 20.0), image("one"));
		let mut b = item("B", frame(150.0, 260.0, 40.0, 20.0), image("two"));
		let mut ink =
			item("C", frame(90.0, 210.0, 0.0, 0.0), FreeformItemKind::Ink { strokes: vec![marker()] });
		for child in [&mut a, &mut b, &mut ink] {
			child.parent_id = Some("G".into());
		}
		let group = item("G", frame(0.0, 0.0, 0.0, 0.0), FreeformItemKind::Group {
			child_ids:         vec!["C".into(), "A".into(), "B".into()],
			counter_transform: None,
		});
		let text = item("T", frame(300.0, 300.0, 80.0, 30.0), FreeformItemKind::TextBox {
			text: Some(FreeformText { plain: "hello".into(), ..FreeformText::default() }),
		});
		let asset = |id: &str| FreeformAsset {
			id:             id.into(),
			filename:       None,
			uti:            None,
			bytes:          Some(bytes.clone()),
			premium:        None,
			intrinsic_size: None,
			raw_descriptor: Vec::new(),
		};
		let pasteboard = FreeformPasteboard {
			native: FreeformTier::Decoded(FreeformNative {
				items: vec![group, a, b, ink, text],
				..FreeformNative::default()
			}),
			assets: [("one".into(), asset("one")), ("two".into(), asset("two"))].into(),
			..FreeformPasteboard::default()
		};
		let import = from_pasteboard(&pasteboard, &mut Ids::new(5)).unwrap();
		assert_eq!(import.assets.len(), 1, "same bytes, one asset");
		assert_eq!(import.assets[0].id, AssetId::of(&bytes));
		assert_eq!(import.shapes.len(), 5);
		let group = &import.shapes[0];
		assert_eq!(group.kind, Kind::Group);
		assert_eq!(group.parent, None);
		let children: Vec<&Shape> = import
			.shapes
			.iter()
			.filter(|s| s.parent == Some(group.id))
			.collect();
		assert_eq!(children.len(), 3);
		assert_ordered(&children);
		let Kind::Ink(ink) = &children[0].kind else {
			panic!("ink first")
		};
		assert_eq!(ink.pen, Pen::Highlighter);
		assert_eq!(ink.color, Color::Rgba(Rgba8([255, 255, 0, 128])));
		assert_eq!(ink.size, 20.0);
		assert_eq!(ink.points[0].pressure, 0.5);
		assert!((ink.points[1].pressure - 0.9).abs() < 1e-6);
		// The group starts at the import origin; the ink (page x 95) is its
		// leftmost child and the first image (page y 200) its topmost.
		assert_eq!((group.x, group.y), (0.0, 0.0));
		assert_eq!((children[0].x, children[0].y), (0.0, 10.0));
		assert_eq!((children[1].x, children[1].y), (5.0, 0.0));
		assert_eq!((children[2].x, children[2].y), (55.0, 60.0));
		let tops: Vec<&Shape> = import
			.shapes
			.iter()
			.filter(|s| s.parent.is_none())
			.collect();
		assert_eq!(tops.len(), 2);
		assert_ordered(&tops);
		let Kind::Text(text) = &tops[1].kind else {
			panic!("text on top")
		};
		assert_eq!(text.text, "hello");
		assert_eq!((tops[1].x, tops[1].y), (205.0, 100.0));
		assert_eq!(top_left(&import), DVec2::ZERO);
	}

	#[test]
	fn drawing_replaces_native_ink() {
		let drawing =
			FreeformDrawing { strokes: vec![marker(), marker()], ..FreeformDrawing::default() };
		let native_ink =
			item("I", frame(0.0, 0.0, 10.0, 10.0), FreeformItemKind::Ink { strokes: vec![marker()] });
		let pasteboard = FreeformPasteboard {
			drawing: FreeformTier::Decoded(drawing),
			native: FreeformTier::Decoded(FreeformNative {
				items: vec![native_ink],
				..FreeformNative::default()
			}),
			..FreeformPasteboard::default()
		};
		let import = from_pasteboard(&pasteboard, &mut Ids::new(6)).unwrap();
		assert_eq!(import.shapes.len(), 2);
		assert!(
			import
				.shapes
				.iter()
				.all(|s| matches!(&s.kind, Kind::Ink(i) if i.pen == Pen::Highlighter))
		);
	}
}
