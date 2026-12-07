use std::{borrow::Cow, cell::RefCell, convert::Infallible};

use smallvec::SmallVec;
use stencil_hash::HashMap;
use stencil_math::{Affine2, Rect, Size};
use stencil_path::Path;
use stencil_svg::{
	PreserveAspectRatio,
	eval::{Attr, Element, Host, Outline, OutlineKey, Style, StyleColor},
	units::{UnitsContext, parse_transform, parse_url_id},
};

use super::{geometry, shaper::Cursor};
use crate::{
	Atom, AttrValue, ComputedStyle, Document, Node, NodeId, NodeKind, Tag,
	css::{Keyword, LengthContext, Property as P, Value},
	style,
};

#[cfg(test)]
mod tests;

thread_local! {
	/// The atom of every SVG attribute, indexed by its discriminant.
	static ATOMS: Box<[Atom]> = Attr::TEXTS.iter().map(|&text| Atom::new(text)).collect();
}

/// The stored value, used as the dependency key of retained SVG geometry.
fn attr_value(node: &Node, name: Attr) -> Option<&AttrValue> {
	node.attr(ATOMS.with(|atoms| atoms[name as usize]))
}

/// The geometry cached per DOM node, dropped with that node.
#[derive(Default)]
pub struct CachedPath {
	shape:     Option<KeptShape>,
	view:      Option<([Option<AttrValue>; 2], View)>,
	transform: Option<(AttrValue, Affine2)>,
}

type View = Option<(Rect, PreserveAspectRatio)>;

struct KeptShape {
	attrs:  [Option<AttrValue>; 4],
	input:  OutlineKey,
	path:   Option<Path>,
	bounds: Rect,
}

/// SVG nodes' geometry, shared by paint and read-only document queries.
pub type Paths = RefCell<HashMap<NodeId, CachedPath>>;

/// Exposes a live SVG subtree to the evaluator.
pub(super) struct Dom<'a> {
	/// Document supplying nodes and computed styles.
	pub(super) doc:   &'a Document,
	/// Root of this SVG subtree and its fragment lookup scope.
	pub(super) root:  NodeId,
	/// Per-node geometry cache.
	pub(super) paths: &'a Paths,
	/// Current text subtree shared with the shaper.
	pub(super) text:  &'a Cursor,
}

impl Dom<'_> {
	fn descendants(&self) -> impl Iterator<Item = NodeId> + '_ {
		let mut parents = SmallVec::<[_; 16]>::new();
		parents.push(std::slice::from_ref(&self.root).iter());
		std::iter::from_fn(move || {
			while let Some(children) = parents.last_mut() {
				if let Some(&node) = children.next() {
					let children = self.doc.children(node);
					if !children.is_empty() {
						parents.push(children.iter());
					}
					return Some(node);
				}
				parents.pop();
			}
			None
		})
	}

	fn kept_transform(&self, node: NodeId) -> Option<Affine2> {
		let value = attr_value(self.doc.node(node), Attr::Transform)?;
		let mut paths = self.paths.borrow_mut();
		let entry = paths.entry(node).or_default();
		if let Some((last, transform)) = &entry.transform
			&& last == value
		{
			return Some(*transform);
		}
		let transform = parse_transform(&value.text()?);
		entry.transform = Some((value.clone(), transform));
		Some(transform)
	}
}

/// Computed style and SVG-specific context for an evaluated node.
pub(super) struct UsedStyle<'doc> {
	css:      Cow<'doc, ComputedStyle>,
	viewport: Size,
	root:     bool,
	mask:     Option<&'doc str>,
}

impl Style for UsedStyle<'_> {
	fn get(&self, property: P) -> &Value {
		const NONE: Value = Value::Keyword(Keyword::None);
		const NORMAL: Value = Value::Keyword(Keyword::Normal);
		const OPAQUE: Value = Value::Number(1.0);
		// The outer node is also a CSS box. Its box layer already applies these
		// effects; fragment clip/mask references still address its SVG content.
		if self.root {
			match property {
				P::Opacity => return &OPAQUE,
				P::MixBlendMode | P::Isolation => return &NORMAL,
				P::Filter | P::BackdropFilter => return &NONE,
				P::ClipPath if matches!(self.css.get(property), Value::ClipInset(_)) => return &NONE,
				_ => {},
			}
		}
		if property == P::PointerEvents && self.css.is(property, Keyword::StencilWheel) {
			return &NONE;
		}
		self.css.get(property)
	}

	fn local_reference(&self, property: P) -> Option<&str> {
		if property == P::MaskImage {
			self.mask.and_then(parse_url_id)
		} else {
			None
		}
	}

	fn viewport(&self) -> Size {
		self.viewport
	}

	fn font_size(&self) -> f32 {
		self.css.font_size()
	}

	fn current_color(&self) -> StyleColor {
		StyleColor::Concrete(self.css.color(P::Color))
	}

	fn length_context(&self, percent_base: f32) -> LengthContext {
		self.css.length_context(percent_base)
	}
}

impl Host for Dom<'_> {
	type Computed<'doc>
		= UsedStyle<'doc>
	where
		Self: 'doc;
	// The live SVG tag set does not include image elements.
	type Image = Infallible;
	type Node = NodeId;

	fn kind(&self, node: NodeId) -> Element {
		match &self.doc.node(node).kind {
			NodeKind::Text(_) => Element::Characters,
			NodeKind::Element(tag) if *tag == Tag::Svg || tag.is_svg_content() => {
				Element::from_name(tag.name())
			},
			NodeKind::Element(_) => Element::Foreign,
		}
	}

	fn children(&self, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
		self.doc.children(node).iter().copied()
	}

	fn parent(&self, node: NodeId) -> Option<NodeId> {
		(self.root != node).then(|| self.doc.parent(node)).flatten()
	}

	fn order(&self, node: NodeId) -> usize {
		self
			.descendants()
			.position(|id| id == node)
			.unwrap_or(usize::MAX)
	}

	fn attr(&self, node: NodeId, name: Attr) -> Option<Cow<'_, str>> {
		attr_value(self.doc.node(node), name)?.text()
	}

	fn number_or(
		&self,
		node: NodeId,
		name: Attr,
		parse: impl FnOnce(&str) -> Option<f32>,
	) -> Option<f32> {
		match attr_value(self.doc.node(node), name)? {
			#[expect(clippy::cast_possible_truncation, reason = "SVG lengths use f32 coordinates")]
			AttrValue::Num(n) => Some(*n as f32),
			AttrValue::Str(s) => parse(s),
			AttrValue::Bool(_) => None,
		}
	}

	fn begin_text(&self, node: NodeId) {
		self.text.begin(node);
	}

	fn characters(&self, node: NodeId) -> Option<&str> {
		let NodeKind::Text(text) = &self.doc.node(node).kind else {
			return None;
		};
		Some(text)
	}

	fn lookup(&self, id: &str) -> Option<NodeId> {
		self.descendants().find(|&node| {
			self
				.doc
				.node(node)
				.attr(crate::Atom::ID)
				.and_then(AttrValue::text)
				.is_some_and(|text| text == id)
		})
	}

	fn languages(&self) -> impl Iterator<Item = &str> + '_ {
		let language = self
			.doc
			.node(self.doc.root())
			.attr(crate::Atom::new("lang"));
		match language {
			Some(AttrValue::Str(lang)) => Some(lang.as_ref()),
			_ => None,
		}
		.into_iter()
	}

	fn style<'doc>(
		&'doc self,
		node: NodeId,
		parent: Option<&UsedStyle<'doc>>,
		units: &UnitsContext,
		instance: bool,
	) -> UsedStyle<'doc> {
		let n = self.doc.node(node);
		let css = match parent.filter(|_| instance) {
			Some(parent) => Cow::Owned(style::svg_instance_style(self.doc, node, &parent.css)),
			None => Cow::Borrowed(&*n.style.computed),
		};
		let mask = match attr_value(n, Attr::Mask) {
			Some(AttrValue::Str(value)) => Some(value.as_ref()),
			_ => None,
		};
		UsedStyle { css, viewport: units.viewport, root: node == self.root, mask }
	}

	fn image(&self, _node: NodeId, _href: &str) -> Option<(Infallible, Size)> {
		None
	}

	fn attribute_transform(&self, node: NodeId, style: &UsedStyle<'_>) -> Option<(Affine2, bool)> {
		let Size { w, h } = style.viewport;
		let authored = geometry::transform(&style.css, w, h)
			.and_then(super::affine)
			.or_else(|| self.kept_transform(node));
		let set = super::super::look::Look::of_node(self.doc.node(node)).transforms;
		let extension = (set != 0)
			.then(|| {
				let origin = geometry::origin(&style.css, P::TransformOrigin, w, h);
				crate::extension::transform(self.doc, node, origin, set).and_then(super::affine)
			})
			.flatten();
		extension
			.map(|m| m * authored.unwrap_or(Affine2::IDENTITY))
			.or(authored)
			.map(|m| (m, false))
	}

	fn view(&self, node: NodeId, parse: impl FnOnce() -> View) -> View {
		let n = self.doc.node(node);
		let values = [attr_value(n, Attr::ViewBox), attr_value(n, Attr::PreserveAspectRatio)];
		values[0]?;
		let mut paths = self.paths.borrow_mut();
		let entry = paths.entry(node).or_default();
		if let Some((last, view)) = &entry.view
			&& last.each_ref().map(Option::as_ref) == values
		{
			return *view;
		}
		let view = parse();
		entry.view = Some((values.map(|value| value.cloned()), view));
		view
	}

	fn tight_bounds(&self, node: NodeId, path: &Path) -> Rect {
		self
			.paths
			.borrow()
			.get(&node)
			.and_then(|entry| entry.shape.as_ref())
			.map_or_else(|| path.tight_bounds(), |shape| shape.bounds)
	}

	fn outline(
		&self,
		node: NodeId,
		input: Outline<'_>,
		build: impl FnOnce() -> Option<Path>,
	) -> Option<Path> {
		let n = self.doc.node(node);
		let names = input.attributes();
		let values: [_; 4] = std::array::from_fn(|i| {
			let &name = names.get(i)?;
			match name {
				Attr::Width if input.size[0].is_some() => None,
				Attr::Height if input.size[1].is_some() => None,
				_ => attr_value(n, name),
			}
		});
		let input = input.fallback_cache_key(values.map(|value| match value {
			Some(AttrValue::Str(value)) => Some(value.as_ref()),
			_ => None,
		}));
		let mut paths = self.paths.borrow_mut();
		let entry = paths.entry(node).or_default();
		if let Some(kept) = &entry.shape
			&& kept.input == input
			&& kept.attrs.each_ref().map(Option::as_ref) == values
		{
			return kept.path.clone();
		}
		let path = build();
		let kept = entry.shape.get_or_insert_with(|| KeptShape {
			attrs: [None, None, None, None],
			input,
			path: None,
			bounds: Rect::ZERO,
		});
		kept.attrs = values.map(|value| value.cloned());
		kept.input = input;
		if path.as_ref().map(Path::segs) != kept.path.as_ref().map(Path::segs) {
			kept.bounds = path.as_ref().map_or(Rect::ZERO, Path::tight_bounds);
			kept.path = path;
		}
		kept.path.clone()
	}
}
