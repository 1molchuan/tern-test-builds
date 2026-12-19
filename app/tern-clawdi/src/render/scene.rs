//! Pose libraries: SVG-like node trees decoded from protobuf.
//!
//! The values the compositor queries every frame (ids, transforms, class
//! tokens, styles, path geometry, clip shapes) are parsed once at load, the
//! geometry retained as shared [`Path`]s so the renderer flattens it once per
//! scale, not once per frame.

use std::collections::HashMap;

use prost::Message as _;
use stencil_color::Rgb8;
use stencil_math::{DVec2, Rect, Vec2};
use stencil_path::{LineCap, LineJoin, Path, PathBuilder};
use tiny_skia::Transform;

use crate::{
	assets::pb,
	motion::ScrollReaction,
	pattern::model::parse_hex_rgb,
	render::path::{PathError, affine, numbers, parse_path, parse_transform},
};

/// The pose every lookup falls back to.
pub const IDLE_POSE: &str = "cat-idle-follow-v2";

/// Why a pose library could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum PoseLibraryError {
	/// The bytes are not a `PoseLibrary` message.
	#[error("pose library protobuf: {0}")]
	Decode(#[from] prost::DecodeError),
	/// A pose has no root node.
	#[error("pose `{0}` has no root node")]
	NoRoot(String),
	/// The library has no idle pose to fall back to.
	#[error("pose library has no `{IDLE_POSE}` pose")]
	MissingIdle,
	/// A procedural component's path data does not parse.
	#[error("pose component path: {0}")]
	ComponentPath(#[from] PathError),
}

/// The pose rectangle in pose units.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewBox {
	/// Left edge.
	pub x:      f64,
	/// Top edge.
	pub y:      f64,
	/// Width.
	pub width:  f64,
	/// Height.
	pub height: f64,
}

impl ViewBox {
	/// Parses `"x y w h"` (space or comma separated); `0 0 50 50` unless
	/// exactly four numbers are present.
	pub fn parse(raw: &str) -> Self {
		let nums: Vec<f64> = raw
			.split([' ', ','])
			.filter(|n| !n.is_empty())
			.filter_map(|n| n.parse::<f64>().ok())
			.collect();
		match nums[..] {
			[x, y, width, height] => Self { x, y, width, height },
			_ => Self { x: 0.0, y: 0.0, width: 50.0, height: 50.0 },
		}
	}

	/// Horizontal center.
	pub fn mid_x(&self) -> f64 {
		self.x + self.width / 2.0
	}

	/// Vertical center.
	pub fn mid_y(&self) -> f64 {
		self.y + self.height / 2.0
	}
}

/// Path data for the parts the renderer draws procedurally.
#[derive(Clone, Debug, Default)]
pub struct PoseComponents {
	/// Left ear outline, drawn at the node's `data-ear-position`.
	pub ear_left_path_d:  String,
	/// Right ear outline.
	pub ear_right_path_d: String,
	/// Tail outline, drawn into the node's `data-patch-frame`.
	pub tail_path_d:      String,
}

/// The parsed procedural component paths.
#[derive(Clone, Debug, Default)]
pub(crate) struct ComponentPaths {
	pub(crate) ear_left:  Option<Path>,
	pub(crate) ear_right: Option<Path>,
	pub(crate) tail:      Option<Path>,
}

/// A set of named poses plus the procedural components they share.
#[derive(Clone, Debug)]
pub struct PoseLibrary {
	components: PoseComponents,
	pub(crate) component_paths: ComponentPaths,
	poses: HashMap<String, Pose>,
}

impl PoseLibrary {
	/// Decodes a `PoseLibrary` message (`poses.pb`).
	pub fn from_pb(bytes: &[u8]) -> Result<Self, PoseLibraryError> {
		let library = pb::PoseLibrary::decode(bytes)?;
		let components = PoseComponents {
			ear_left_path_d:  library.ear_left_path_d,
			ear_right_path_d: library.ear_right_path_d,
			tail_path_d:      library.tail_path_d,
		};
		let poses = library
			.poses
			.into_iter()
			.map(|pose| {
				let root = pose
					.root
					.ok_or_else(|| PoseLibraryError::NoRoot(pose.name.clone()))?;
				Ok(Pose::new(pose.name, pose.file, pose.view_box, SceneNode::from_pb(root)))
			})
			.collect::<Result<_, PoseLibraryError>>()?;
		Self::new(components, poses)
	}

	/// A library of `poses`; one must be the idle pose.
	pub fn new(components: PoseComponents, poses: Vec<Pose>) -> Result<Self, PoseLibraryError> {
		let component_paths = ComponentPaths {
			ear_left:  parse_path(&components.ear_left_path_d)?,
			ear_right: parse_path(&components.ear_right_path_d)?,
			tail:      parse_path(&components.tail_path_d)?,
		};
		let poses: HashMap<String, Pose> = poses
			.into_iter()
			.map(|pose| (pose.name.clone(), pose))
			.collect();
		if !poses.contains_key(IDLE_POSE) {
			return Err(PoseLibraryError::MissingIdle);
		}
		Ok(Self { components, component_paths, poses })
	}

	/// The procedural component path data.
	pub const fn components(&self) -> &PoseComponents {
		&self.components
	}

	/// Every pose by name.
	pub const fn poses(&self) -> &HashMap<String, Pose> {
		&self.poses
	}

	/// The pose named `name`, if the library has it.
	pub fn get(&self, name: &str) -> Option<&Pose> {
		self.poses.get(name)
	}

	/// The pose named `name`, falling back to the idle pose.
	pub fn pose(&self, name: &str) -> &Pose {
		self
			.poses
			.get(name)
			.unwrap_or_else(|| &self.poses[IDLE_POSE])
	}
}

/// One pose: a node tree and the rectangle it is drawn in.
#[derive(Clone, Debug)]
pub struct Pose {
	/// The pose name (`cat-idle-follow-v2`, `jump-ing`, …).
	pub name:         String,
	/// The source SVG the tree was extracted from.
	pub file:         String,
	/// The raw `viewBox` attribute.
	pub view_box:     String,
	/// The node tree.
	pub root:         SceneNode,
	rect:             ViewBox,
	/// `clipPath`s by id.
	pub(crate) clips: HashMap<String, Clip>,
}

impl Pose {
	/// A pose; `view_box` and the clip paths are prepared once here.
	pub fn new(name: String, file: String, view_box: String, root: SceneNode) -> Self {
		fn collect(node: &SceneNode, clips: &mut HashMap<String, Clip>) {
			if node.tag == "clipPath"
				&& let Some(id) = &node.id
			{
				clips.insert(id.clone(), Clip::new(node));
			}
			node.children.iter().for_each(|child| collect(child, clips));
		}
		let rect = ViewBox::parse(&view_box);
		let mut clips = HashMap::new();
		collect(&root, &mut clips);
		Self { name, file, view_box, root, rect, clips }
	}

	/// The parsed view box.
	pub const fn view_box_rect(&self) -> ViewBox {
		self.rect
	}
}

/// A `clipPath`: the union of its shapes in its own space, built at load.
/// Only the toilet-paper strip (`paper-strip-mask`) moves: its height follows
/// the unroll.
#[derive(Clone, Debug)]
pub(crate) struct Clip {
	/// The shapes that never move.
	fixed:  Option<Path>,
	/// The paper strips and their transforms in clip space.
	strips: Vec<(RectGeometry, Transform)>,
}

impl Clip {
	fn new(clip: &SceneNode) -> Self {
		// Swift composes `transform.concatenating(node.transform)`.
		fn add(
			node: &SceneNode,
			transform: Transform,
			fixed: &mut PathBuilder,
			strips: &mut Vec<(RectGeometry, Transform)>,
		) {
			let transform = transform.post_concat(node.transform);
			let path = match node.tag.as_str() {
				"path" => node.attr("d").and_then(|d| parse_path(d).ok().flatten()),
				"rect" => node.rect(false).and_then(|geometry| {
					if node.is("paper-strip-mask") {
						strips.push((geometry, transform));
						None
					} else {
						geometry.path()
					}
				}),
				_ => None,
			};
			if let Some(path) = path.and_then(|path| path.transformed(&affine(transform))) {
				fixed.segs.extend_from_slice(path.segs());
			}
			for child in &node.children {
				add(child, transform, fixed, strips);
			}
		}
		let mut fixed = PathBuilder::new();
		let mut strips = Vec::new();
		for child in &clip.children {
			add(child, Transform::identity(), &mut fixed, &mut strips);
		}
		Self { fixed: fixed.finish(), strips }
	}

	/// The only input that changes an animated clip's geometry.
	pub(crate) fn paper_height_key(&self, scroll_progress: f64) -> Option<u64> {
		(!self.strips.is_empty()).then(|| ScrollReaction::paper_height(scroll_progress).to_bits())
	}

	/// The clip with the paper unrolled to `scroll_progress`; `None` when it
	/// has no area (it clips everything away).
	pub(crate) fn path(&self, scroll_progress: f64) -> Option<Path> {
		if self.strips.is_empty() {
			return self.fixed.clone();
		}
		let fixed = self.fixed.as_ref().map_or(&[][..], Path::segs);
		let mut builder = PathBuilder::with_capacity(fixed.len() + 5 * self.strips.len());
		builder.segs.extend_from_slice(fixed);
		let height = ScrollReaction::paper_height(scroll_progress);
		for (geometry, transform) in &self.strips {
			let strip = RectGeometry { height, ..*geometry };
			if let Some(quad) = strip.quad(*transform) {
				builder.push_polyline(&quad, true);
			}
		}
		builder.finish()
	}
}

/// The class tokens that drive per-frame motion, as bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct MotionClasses(u16);

impl MotionClasses {
	/// `eye-l-blink`.
	pub const BLINK_LEFT: Self = Self(1 << 5);
	/// `eye-r-blink`.
	pub const BLINK_RIGHT: Self = Self(1 << 6);
	/// `breathe-anim`: the whole-body breathing scale.
	pub const BREATHE: Self = Self(1 << 0);
	/// `ear-twitch-l`.
	pub const EAR_TWITCH_LEFT: Self = Self(1 << 3);
	/// `ear-twitch-r`.
	pub const EAR_TWITCH_RIGHT: Self = Self(1 << 4);
	/// `hunting-body-grow`.
	pub const HUNTING_BODY_GROW: Self = Self(1 << 8);
	/// `hunting-tail-rise`.
	pub const HUNTING_TAIL_RISE: Self = Self(1 << 9);
	const NAMES: [(&'static str, Self); 11] = [
		("breathe-anim", Self::BREATHE),
		("tail-sway", Self::TAIL_SWAY),
		("whiskers-flex", Self::WHISKERS_FLEX),
		("ear-twitch-l", Self::EAR_TWITCH_LEFT),
		("ear-twitch-r", Self::EAR_TWITCH_RIGHT),
		("eye-l-blink", Self::BLINK_LEFT),
		("eye-r-blink", Self::BLINK_RIGHT),
		("pupil-left", Self::PUPIL),
		("pupil-right", Self::PUPIL),
		("hunting-body-grow", Self::HUNTING_BODY_GROW),
		("hunting-tail-rise", Self::HUNTING_TAIL_RISE),
	];
	/// `pupil-left` / `pupil-right`.
	pub const PUPIL: Self = Self(1 << 7);
	/// `tail-sway`.
	pub const TAIL_SWAY: Self = Self(1 << 1);
	/// `whiskers-flex`.
	pub const WHISKERS_FLEX: Self = Self(1 << 2);

	/// No motion.
	pub const fn empty() -> Self {
		Self(0)
	}

	/// Every bit of `other` is set.
	pub const fn contains(self, other: Self) -> bool {
		self.0 & other.0 == other.0
	}

	/// Any bit of `other` is set.
	pub const fn intersects(self, other: Self) -> bool {
		self.0 & other.0 != 0
	}

	/// Both sets of bits.
	pub const fn union(self, other: Self) -> Self {
		Self(self.0 | other.0)
	}

	fn from_classes<'a>(classes: impl Iterator<Item = &'a str> + Clone) -> Self {
		Self::NAMES
			.iter()
			.fold(Self::empty(), |flags, (name, bit)| {
				if classes.clone().any(|class| class == *name) {
					flags.union(*bit)
				} else {
					flags
				}
			})
	}
}

/// A color reference in pose data, resolved against the pattern and heat
/// tint at draw time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorRef {
	/// `none` / `transparent`: not painted.
	None,
	/// `black`.
	Black,
	/// `white`.
	White,
	/// `var(--cat-outline …)`: the pattern's outline color.
	Outline,
	/// `var(--eye-bg-color …)`.
	EyeBg,
	/// `var(--eye-color-left …)`.
	EyeLeft,
	/// `var(--eye-color-right …)`.
	EyeRight,
	/// `var(--eye-color …)`.
	Eye,
	/// `var(--cat-color)` and anything unrecognized: the (tinted) fur color.
	Fur,
	/// A literal `#RRGGBB` (an invalid literal is black, like `NSColor(hex:)`).
	Hex(Rgb8),
}

impl ColorRef {
	/// Classifies a `fill` / `stroke` attribute value.
	pub fn parse(raw: &str) -> Self {
		let trimmed = raw.trim();
		match trimmed.to_lowercase().as_str() {
			"none" | "transparent" => return Self::None,
			"black" => return Self::Black,
			"white" => return Self::White,
			_ => {},
		}
		if trimmed.contains("--cat-outline") {
			Self::Outline
		} else if trimmed.contains("--eye-bg-color") {
			Self::EyeBg
		} else if trimmed.contains("--eye-color-left") {
			Self::EyeLeft
		} else if trimmed.contains("--eye-color-right") {
			Self::EyeRight
		} else if trimmed.contains("--eye-color") {
			Self::Eye
		} else if trimmed.contains("--cat-color") {
			Self::Fur
		} else if trimmed.starts_with('#') {
			Self::Hex(parse_hex_rgb(trimmed).unwrap_or(Rgb8([0, 0, 0])))
		} else {
			Self::Fur
		}
	}
}

/// The drawing attributes a node sets (unset ones inherit).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NodeStyle {
	/// `fill`.
	pub fill:         Option<ColorRef>,
	/// `stroke`.
	pub stroke:       Option<ColorRef>,
	/// `stroke-width`.
	pub stroke_width: Option<f32>,
	/// `stroke-linecap`.
	pub line_cap:     Option<LineCap>,
	/// `stroke-linejoin`.
	pub line_join:    Option<LineJoin>,
	/// `data-heat-overlay` is present: literal colors take the pattern tint.
	pub heat_overlay: bool,
}

impl NodeStyle {
	fn parse(attrs: &HashMap<String, String>) -> Self {
		let attr = |key: &str| attrs.get(key).map(String::as_str);
		Self {
			fill:         attr("fill").map(ColorRef::parse),
			stroke:       attr("stroke").map(ColorRef::parse),
			stroke_width: attr("stroke-width").and_then(|w| w.parse::<f32>().ok()),
			line_cap:     attr("stroke-linecap").map(|raw| match raw.trim().to_lowercase().as_str() {
				"round" => LineCap::Round,
				"square" => LineCap::Square,
				_ => LineCap::Butt,
			}),
			line_join:    attr("stroke-linejoin").map(|raw| {
				match raw.trim().to_lowercase().as_str() {
					"round" => LineJoin::Round,
					"bevel" => LineJoin::Bevel,
					_ => LineJoin::Miter,
				}
			}),
			heat_overlay: attrs.contains_key("data-heat-overlay"),
		}
	}
}

/// A rectangle in pose units.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RectGeometry {
	/// Left edge.
	pub x:      f64,
	/// Top edge.
	pub y:      f64,
	/// Width.
	pub width:  f64,
	/// Height.
	pub height: f64,
}

impl RectGeometry {
	/// The rectangle in drawing units.
	pub(crate) const fn to_rect(self) -> Rect {
		Rect::new(self.x as f32, self.y as f32, self.width as f32, self.height as f32)
	}

	/// Appends a valid rectangle in drawing units.
	pub(super) fn append(self, builder: &mut PathBuilder) {
		if let Some(corners) = self.corners() {
			builder.push_polyline(&corners, true);
		}
	}

	/// The rectangle as a closed path; `None` when inverted or not finite.
	fn path(self) -> Option<Path> {
		PathBuilder::from_rect(self.to_rect())
	}

	/// The four corners in clip space, clockwise from the top left.
	fn quad(self, transform: Transform) -> Option<[Vec2; 4]> {
		let m = affine(transform);
		let corners = self.corners()?.map(|p| m.transform_point2(p));
		corners.iter().all(|p| p.is_finite()).then_some(corners)
	}

	fn corners(self) -> Option<[Vec2; 4]> {
		let r = self.to_rect();
		let (right, bottom) = (r.right(), r.bottom());
		(right.is_finite() && bottom.is_finite() && right > r.x && bottom > r.y).then(|| {
			let v = Vec2::new;
			[v(r.x, r.y), v(right, r.y), v(right, bottom), v(r.x, bottom)]
		})
	}
}

/// One SVG element of a pose.
#[derive(Clone, Debug)]
pub struct SceneNode {
	/// Element name (`svg`, `g`, `path`, `rect`, `defs`, `clipPath`, …).
	pub tag:             String,
	/// Raw attributes.
	pub attrs:           HashMap<String, String>,
	/// Child elements in paint order.
	pub children:        Vec<Self>,
	/// The `id` attribute.
	pub id:              Option<String>,
	/// The `transform` attribute as a matrix; identity when absent.
	pub transform:       Transform,
	/// Motion hooks among the class tokens.
	pub motion:          MotionClasses,
	/// Drawing attributes.
	pub style:           NodeStyle,
	classes:             Vec<String>,
	/// The outline it fills and strokes: the path data of a `path`, the
	/// rectangle of a `rect`.
	pub(crate) geometry: Option<Path>,
	pub(crate) clip_id:  Option<String>,
}

impl SceneNode {
	/// A node; attribute-derived values are parsed here. Path data that does
	/// not parse draws nothing (like the Swift renderer's `try?`).
	pub fn new(tag: String, attrs: HashMap<String, String>, children: Vec<Self>) -> Self {
		let id = attrs.get("id").cloned();
		let transform = parse_transform(attrs.get("transform").map(String::as_str));
		let classes: Vec<String> = attrs.get("class").map_or_default(|raw| {
			raw.split(' ')
				.filter(|c| !c.is_empty())
				.map(str::to_owned)
				.collect()
		});
		let motion = MotionClasses::from_classes(classes.iter().map(String::as_str));
		let style = NodeStyle::parse(&attrs);
		let clip_id = attrs.get("clip-path").and_then(|raw| {
			let rest = &raw[raw.find('#')? + 1..];
			Some(rest[..rest.find(')').unwrap_or(rest.len())].to_owned())
		});
		let mut node = Self {
			tag,
			attrs,
			children,
			id,
			transform,
			motion,
			style,
			classes,
			geometry: None,
			clip_id,
		};
		node.geometry = match node.tag.as_str() {
			"path" => node.attr("d").and_then(|d| match parse_path(d) {
				Ok(path) => path,
				Err(error) => {
					tracing::warn!(%error, d, "skipping unparsable pose path");
					None
				},
			}),
			"rect" => node.rect(false).and_then(RectGeometry::path),
			_ => None,
		};
		node
	}

	fn from_pb(node: pb::Node) -> Self {
		let attrs = node
			.attrs
			.into_iter()
			.map(|attr| (attr.name, attr.value))
			.collect();
		Self::new(node.tag, attrs, node.children.into_iter().map(Self::from_pb).collect())
	}

	/// The attribute `key`.
	pub fn attr(&self, key: &str) -> Option<&str> {
		self.attrs.get(key).map(String::as_str)
	}

	/// Whether `name` is among the class tokens.
	pub fn has_class(&self, name: &str) -> bool {
		self.classes.iter().any(|class| class == name)
	}

	/// Whether the id is `id`.
	pub fn is(&self, id: &str) -> bool {
		self.id.as_deref() == Some(id)
	}

	/// The attribute `key` as a number, 0 when absent or not a number.
	pub fn number(&self, key: &str) -> f64 {
		self
			.attr(key)
			.and_then(|raw| raw.parse::<f64>().ok())
			.unwrap_or(0.0)
	}

	/// The `x/y/width/height` rectangle; `None` unless both sides are
	/// positive. With `including_transform`, a rect without `x`/`y` takes its
	/// origin from its `transform`'s first translation.
	pub fn rect(&self, including_transform: bool) -> Option<RectGeometry> {
		let width = self.number("width");
		let height = self.number("height");
		if width <= 0.0 || height <= 0.0 {
			return None;
		}
		let (x, y) = if including_transform
			&& self.attr("x").is_none()
			&& self.attr("y").is_none()
			&& let Some(origin) = self.attr("transform").and_then(translate_point)
		{
			(origin.x, origin.y)
		} else {
			(self.number("x"), self.number("y"))
		};
		Some(RectGeometry { x, y, width, height })
	}

	/// `data-patch-frame` (`x y w h`), or for ears `data-ear-position` with a
	/// unit size.
	pub fn patch_frame(&self) -> Option<RectGeometry> {
		let raw = match self.attr("data-patch-frame") {
			Some(raw) => raw.to_owned(),
			None if self.id.as_deref().is_some_and(|id| id.starts_with("ear")) => {
				format!("{} 1 1", self.attr("data-ear-position")?)
			},
			None => return None,
		};
		match numbers(&raw)[..] {
			[x, y, width, height, ..] => Some(RectGeometry {
				x:      f64::from(x),
				y:      f64::from(y),
				width:  f64::from(width),
				height: f64::from(height),
			}),
			_ => None,
		}
	}

	/// The first node (depth first, self included) with id `id`.
	pub fn find(&self, id: &str) -> Option<&Self> {
		if self.is(id) {
			return Some(self);
		}
		self.children.iter().find_map(|child| child.find(id))
	}
}

/// The first `translate`-style pair inside the parentheses of a transform.
fn translate_point(raw: &str) -> Option<DVec2> {
	let open = raw.find('(')?;
	let close = open + 1 + raw[open + 1..].find(')')?;
	let nums = numbers(&raw[open + 1..close]);
	let x = *nums.first()?;
	Some(DVec2::new(f64::from(x), nums.get(1).copied().map_or_default(f64::from)))
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{assets, render::PetSkin, state::PetPose};

	fn contains(node: &SceneNode, predicate: &dyn Fn(&SceneNode) -> bool) -> bool {
		predicate(node) || node.children.iter().any(|child| contains(child, predicate))
	}

	#[test]
	fn extracted_svg_stroke_attributes_survive_resource_generation() {
		let poses = assets::pose_library(PetSkin::Cat);
		assert!(contains(&poses.pose("jump-ing").root, &|node| {
			node.attr("stroke") == Some("var(--cat-outline, #FFFFFF)")
		}));
		assert!(contains(&poses.pose("stretch-pose-default").root, &|node| {
			node.attr("stroke-linecap") == Some("round")
				&& node.attr("stroke-linejoin") == Some("round")
		}));
	}

	#[test]
	fn flower_library_has_every_pose_with_face_rig() {
		let library = assets::pose_library(PetSkin::FlowerClaude);
		let mut names: Vec<&str> = library.poses().keys().map(String::as_str).collect();
		names.sort_unstable();
		let mut expected: Vec<&str> = PetPose::ALL.iter().map(|pose| pose.name()).collect();
		expected.sort_unstable();
		assert_eq!(names, expected);
		let idle = &library.pose(PetPose::Idle.name()).root;
		for id in ["face-js", "eyes-js", "pupil-left", "pupil-right"] {
			assert!(idle.find(id).is_some(), "missing {id}");
		}
		for pose in PetPose::ALL {
			if pose != PetPose::StretchStart {
				assert!(
					library.pose(pose.name()).root.find("petals").is_some(),
					"{pose:?} missing crown"
				);
			}
		}
	}

	#[test]
	fn color_refs_resolve_var_fallback_chains() {
		assert_eq!(
			ColorRef::parse("var(--eye-color-left, var(--eye-color, var(--cat-color)))"),
			ColorRef::EyeLeft
		);
		assert_eq!(ColorRef::parse("var(--cat-outline, #FFFFFF)"), ColorRef::Outline);
		assert_eq!(ColorRef::parse(" None "), ColorRef::None);
		assert_eq!(ColorRef::parse("#c8552f"), ColorRef::Hex(Rgb8([0xc8, 0x55, 0x2f])));
		assert_eq!(ColorRef::parse("red"), ColorRef::Fur);
	}
}
