//! Coordinate spaces, reference guards, and the SVG evaluator's ordinary walk.

use std::cell::{Cell, RefCell};

use smallvec::SmallVec;
use stencil_color::Rgba;
use stencil_css::{Property as P, Value};
use stencil_math::{Affine2, Rect, Size, Vec2};
use stencil_path::{Path, PathBuilder, Polylines, Seg, StrokeStyle};

use super::{
	self as eval, Attr, Blend, BoundsSink, ClipStep, Draw, Element, ElementRef, GroupKind,
	GroupStep, Host, ImageStep, Outline, PaintPart, PaintSpec, Placement, PointerEvents,
	ResolvedFill, ResolvedStroke, ResourceKey, RootViewport, Shape, ShapeStep, Shaper, Sink, Style,
	StyleColor, geometry, query::BorrowedShaper,
};
use crate::{BlendMode, Error, FillRule, LineCap, LineJoin, units::UnitsContext};

pub(super) const MAX_NODES: usize = 1_000_000;
pub(super) const MAX_DEPTH: usize = 128;

/// One root's styles, coordinate spaces, and in-progress reference stack.
pub struct Evaluator<'doc, H: Host> {
	pub(super) host:       &'doc H,
	pub(super) root:       H::Node,
	pub(super) root_style: H::Computed<'doc>,
	units:                 UnitsContext<'static>,
	pub(super) view:       geometry::View,
	pub(super) references: References<H::Node>,
	remaining:             Cell<usize>,
	pub(super) exhausted:  Cell<bool>,
}

pub(super) struct Environment<'a, P> {
	pub(super) units:         UnitsContext<'a>,
	pub(super) absolute:      Affine2,
	pub(super) world:         Affine2,
	pub(super) depth:         usize,
	pub(super) clip_only:     bool,
	pub(super) instance:      bool,
	pub(super) geometry_only: bool,
	pub(super) context:       Option<ContextPaint<'a, P>>,
}

impl<P> Copy for Environment<'_, P> {}
impl<P> Clone for Environment<'_, P> {
	fn clone(&self) -> Self {
		*self
	}
}

pub(super) struct ContextPaint<'a, P> {
	pub(super) fill:   Option<(&'a P, f32)>,
	pub(super) stroke: Option<(&'a P, f32)>,
	pub(super) world:  Affine2,
}

impl<P> Copy for ContextPaint<'_, P> {}
impl<P> Clone for ContextPaint<'_, P> {
	fn clone(&self) -> Self {
		*self
	}
}

impl<P> Environment<'_, P> {
	pub(super) fn transformed(self, transform: Affine2) -> Self {
		Self { absolute: self.absolute * transform, world: self.world * transform, ..self }
	}

	pub(super) const fn placement(self, local: Affine2) -> Placement {
		Placement { local, absolute: self.absolute, world: self.world }
	}
}

type Step<S, H> = GroupStep<<S as Sink<H>>::Clip, <S as Sink<H>>::Mask, <S as Sink<H>>::Filter>;

impl<'doc, H: Host> Evaluator<'doc, H> {
	/// Starts a traversal over a rooted SVG, with the supplied fallback viewport
	/// and font bases.
	///
	/// # Errors
	/// Returns [`Error::NotAnSvg`] when the root is not an SVG element.
	pub fn new(host: &'doc H, root: H::Node, mut units: UnitsContext) -> Result<Self, Error> {
		if host.kind(root) != Element::Svg {
			return Err(Error::NotAnSvg);
		}
		let view = host.view(root, || geometry::view(&ElementRef { host, node: root }));
		if let Some((rect, _)) = view {
			units.viewport = rect.size();
		}
		let root_style = host.style(root, None, &units, false);
		let mut units = style_units(units, &root_style).without_styles();
		units.root_font_size = units.font_size;
		Ok(Self {
			host,
			root,
			root_style,
			units,
			view,
			references: References::default(),
			remaining: Cell::new(MAX_NODES - 1),
			exhausted: Cell::new(false),
		})
	}

	/// Returns the host supplying this traversal's data.
	pub const fn host(&self) -> &'doc H {
		self.host
	}

	/// Returns the standalone SVG size, before placement into a host layout.
	pub fn intrinsic_size(&self) -> Option<Size> {
		intrinsic_size(
			&self.element(self.root),
			eval::dimensions(&self.root_style),
			&self.root_units(),
			self.view,
		)
	}

	fn root_units(&self) -> UnitsContext<'_> {
		UnitsContext {
			font_style: Some(&self.root_style),
			root_style: Some(&self.root_style),
			..self.units
		}
	}

	/// Evaluates the root and all referenced resources into a sink's content
	/// target. Text is omitted when no mutable shaping backend is provided.
	///
	/// # Errors
	/// Returns [`Error::ElementsLimitReached`] if the evaluated content exceeds
	/// the traversal limit.
	pub fn evaluate<S: Sink<H>>(
		&self,
		sink: &mut S,
		root: RootViewport,
		shaping: Option<&mut S::Shaping<'_>>,
	) -> Result<S::Content, Error> {
		let mut draw = Draw { sink, shaping };
		self.remaining.set(MAX_NODES - 1);
		self.exhausted.set(false);
		let style = &self.root_style;
		let view = geometry::viewport(
			self.view,
			root.rect,
			root.zoom,
			root.clip_root && clips_overflow(style),
		);
		let authored = if root.transform_root {
			eval::transform_in(style, self.host.attribute_transform(self.root, style), root.rect)
				.unwrap_or(Affine2::IDENTITY)
		} else {
			Affine2::IDENTITY
		};
		let transform = authored * view.map_or(Affine2::ZERO, |view| view.transform);
		let env = Environment {
			units:         UnitsContext {
				viewport: view.map_or(Size::ZERO, |view| view.vp),
				..self.root_units()
			},
			absolute:      root.world * transform,
			world:         root.world * transform,
			depth:         0,
			clip_only:     false,
			instance:      false,
			geometry_only: false,
			context:       None,
		};
		let mut body = S::Content::default();
		let mut step = Self::step::<S>(GroupKind::Root, env.placement(transform));
		if let Some(view) = view.filter(|_| eval::display(style) && self.conditions(self.root)) {
			// A standalone root paints its CSS background over the viewport,
			// including any area outside the fitted viewBox. A host layout box
			// already paints its own background.
			if root.transform_root
				&& eval::visible(style)
				&& let Some(color) = eval::color(style, P::BackgroundColor)
				&& color.alpha() > 0.0
			{
				self.background(
					&mut draw,
					&mut body,
					color,
					root.rect.transform(&view.transform.inverse()),
					env,
				);
			}
			self.children(&mut draw, &mut body, self.root, style, env);
			self.effects(&mut draw, &mut body, self.root, style, env, None, &mut step);
		}
		step.viewport_clip = view.and_then(geometry::Viewport::clip_in_user_space);
		if self.exhausted.get() {
			return Err(Error::ElementsLimitReached);
		}
		let mut output = S::Content::default();
		draw
			.sink
			.group(self.host, &mut output, self.root, step, body);
		Ok(output)
	}

	fn background<S: Sink<H>>(
		&self,
		draw: &mut Draw<'_, '_, '_, H, S>,
		out: &mut S::Content,
		color: StyleColor,
		bounds: Rect,
		env: Environment<'_, S::Paint>,
	) {
		let mut path = PathBuilder::default();
		path.push_rect(bounds.x, bounds.y, bounds.w, bounds.h, 0.0, 0.0);
		let Some(path) = path.finish() else { return };
		let rule = FillRule::NonZero;
		let fill = ResolvedFill { paint: draw.sink.solid(color), opacity: color.alpha(), rule };
		draw.sink.shape(self.host, out, self.root, ShapeStep {
			path,
			kind: Shape::Rect,
			placement: env.placement(Affine2::IDENTITY),
			bounds,
			fill: Some(fill),
			stroke: None,
			pen: None,
			viewport_stroke: false,
			rule,
			order: Default::default(),
			rendering: Default::default(),
			visible: true,
			pointer_events: PointerEvents::None,
			clip_only: false,
		});
	}

	pub(super) const fn element(&self, node: H::Node) -> ElementRef<'doc, H> {
		ElementRef { host: self.host, node }
	}

	pub(super) fn visit(&self, depth: usize) -> bool {
		let remaining = self.remaining.get();
		if self.exhausted.get() || depth >= MAX_DEPTH || remaining == 0 {
			self.exhausted.set(true);
			return false;
		}
		self.remaining.set(remaining - 1);
		true
	}

	pub(super) fn transform(&self, node: H::Node, style: &H::Computed<'doc>) -> Affine2 {
		eval::transform(style, self.host.attribute_transform(node, style))
			.unwrap_or(Affine2::IDENTITY)
	}

	pub(super) fn style(
		&self,
		node: H::Node,
		parent: &H::Computed<'doc>,
		units: &UnitsContext,
		instance: bool,
	) -> H::Computed<'doc> {
		self.host.style(node, Some(parent), units, instance)
	}

	pub(super) fn definition_style(&self, node: H::Node, units: UnitsContext) -> H::Computed<'doc> {
		self.definition_style_with(node, units, |units, _| units)
	}

	pub(super) fn definition_style_with(
		&self,
		node: H::Node,
		units: UnitsContext<'_>,
		mut advance: impl for<'a> FnMut(UnitsContext<'a>, &'a H::Computed<'doc>) -> UnitsContext<'a>,
	) -> H::Computed<'doc> {
		let mut chain = SmallVec::<[H::Node; 8]>::new();
		let mut current = node;
		while current != self.root {
			chain.push(current);
			let Some(parent) = self.host.parent(current) else {
				break;
			};
			current = parent;
		}
		if chain.is_empty() {
			return self.host.style(node, None, &units, false);
		}
		let mut computed = None;
		for node in chain.into_iter().rev() {
			let parent = computed.as_ref().unwrap_or(&self.root_style);
			let units = advance(units, parent);
			computed = Some(self.style(node, parent, &units, false));
		}
		computed.expect("at least one definition element")
	}

	pub(super) fn conditions(&self, node: H::Node) -> bool {
		let element = self.element(node);
		element
			.attr(Attr::RequiredExtensions)
			.is_none_or(|value| value.trim().is_empty())
			&& element.attr(Attr::SystemLanguage).is_none_or(|value| {
				value
					.split(',')
					.map(str::trim)
					.filter(|tag| !tag.is_empty())
					.any(|tag| {
						self.host.languages().any(|language| {
							!language.is_empty()
								&& (tag.eq_ignore_ascii_case(language)
									|| (tag.as_bytes().get(language.len()) == Some(&b'-')
										&& tag
											.get(..language.len())
											.is_some_and(|prefix| prefix.eq_ignore_ascii_case(language))))
						})
					})
			})
	}

	pub(super) fn children<S: Sink<H>>(
		&self,
		draw: &mut Draw<'_, '_, '_, H, S>,
		out: &mut S::Content,
		node: H::Node,
		style: &H::Computed<'doc>,
		env: Environment<'_, S::Paint>,
	) {
		for child in self.host.children(node) {
			if self.exhausted.get() {
				break;
			}
			self.convert(draw, out, child, style, env, None);
		}
	}

	pub(super) fn convert<S: Sink<H>>(
		&self,
		draw: &mut Draw<'_, '_, '_, H, S>,
		out: &mut S::Content,
		node: H::Node,
		parent: &H::Computed<'doc>,
		env: Environment<'_, S::Paint>,
		overrides: Option<[Option<f32>; 2]>,
	) {
		use Element as E;
		let kind = self.host.kind(node);
		if matches!(kind, E::Characters | E::NonElement)
			|| env.clip_only && kind != E::Use && !clip_geometry(kind)
		{
			return;
		}
		let env = Environment { depth: env.depth + 1, ..env };
		if !self.visit(env.depth) {
			return;
		}
		if shape_kind(kind).is_none()
			&& !matches!(kind, E::G | E::A | E::Switch | E::Svg | E::Use | E::Image | E::Text)
			&& !(kind == E::Symbol && env.instance && overrides.is_some())
		{
			return;
		}
		if kind != E::Symbol && !self.conditions(node) {
			return;
		}
		let style = self.style(node, parent, &env.units, env.instance);
		if !eval::display(&style) {
			return;
		}
		let transform = if kind == E::Symbol {
			Affine2::IDENTITY
		} else {
			self.transform(node, &style)
		};
		if kind == E::Text {
			self.text(draw, out, node, style, env.transformed(transform), transform);
			return;
		}
		let env = Environment { units: style_units(env.units, &style), ..env };
		match kind {
			E::G | E::A | E::Switch => {
				let env = env.transformed(transform);
				let mut body = S::Content::default();
				if kind == E::Switch {
					if let Some(child) = self.host.children(node).find(|&child| {
						!matches!(
							self.host.kind(child),
							E::Characters
								| E::NonElement
								| E::Foreign
								| E::Other
								| E::UnknownFilterPrimitive
						) && self.conditions(child)
					}) {
						self.convert(draw, &mut body, child, &style, env, None);
					}
				} else {
					self.children(draw, &mut body, node, &style, env);
				}
				self.finish_group(
					draw,
					out,
					node,
					&style,
					GroupKind::Container,
					env,
					transform,
					body,
					None,
					None,
				);
			},
			E::Svg | E::Symbol => {
				let element = self.element(node);
				let bounds = geometry::nested_rect(
					&element,
					kind == E::Svg,
					eval::dimensions(&style),
					overrides.unwrap_or_default(),
					&env.units,
				);
				let view = self.host.view(node, || geometry::view(&element));
				let Some(view) = geometry::viewport(view, bounds, 1.0, clips_overflow(&style)) else {
					return;
				};
				let transform = transform * view.transform;
				let env = Environment {
					units: UnitsContext { viewport: view.vp, ..env.units },
					..env.transformed(transform)
				};
				let mut body = S::Content::default();
				self.children(draw, &mut body, node, &style, env);
				self.finish_group(
					draw,
					out,
					node,
					&style,
					GroupKind::Container,
					env,
					transform,
					body,
					None,
					view.clip_in_user_space(),
				);
			},
			E::Use => self.instance(draw, out, node, &style, env, transform),
			E::Image if !env.clip_only => self.image(draw, out, node, &style, env, transform),
			_ => {
				if let Some(shape) = shape_kind(kind) {
					self.shape(draw, out, node, shape, &style, env.transformed(transform), transform);
				}
			},
		}
	}

	fn instance<S: Sink<H>>(
		&self,
		draw: &mut Draw<'_, '_, '_, H, S>,
		out: &mut S::Content,
		node: H::Node,
		style: &H::Computed<'doc>,
		env: Environment<'_, S::Paint>,
		transform: Affine2,
	) {
		let element = self.element(node);
		let Some(target) = self.href(node) else {
			return;
		};
		if target == node || env.clip_only && !clip_geometry(self.host.kind(target)) {
			return;
		}
		let Some(_scope) = self
			.references
			.enter(target, Link::Closing, self.host.order(target))
		else {
			return;
		};
		if self.recursive_instance(target, node) {
			return;
		}
		let (translation, dims) =
			geometry::use_placement(&element, eval::dimensions(style), &env.units);
		let transform = transform * translation;
		let env = env.transformed(transform);
		let instance = Environment { instance: true, ..env };
		let mut body = S::Content::default();
		if env.clip_only || env.geometry_only {
			self.convert(draw, &mut body, target, style, instance, Some(dims));
		} else {
			let fill = eval::paint(style, P::Fill);
			let stroke = eval::paint(style, P::Stroke);
			// A use has no outline of its own. Object-relative context paint
			// uses the geometry of the entire instance in the use's user space.
			let bbox = if matches!(fill, PaintSpec::Url(..)) || matches!(stroke, PaintSpec::Url(..)) {
				self.instance_bounds(draw, target, style, env, dims)
			} else {
				Rect::ZERO
			};
			let fill = self.resolve_paint(draw, fill, bbox, env);
			let stroke = self.resolve_paint(draw, stroke, bbox, env);
			let context = ContextPaint {
				fill:   fill.as_ref().map(|(paint, alpha)| (paint, *alpha)),
				stroke: stroke.as_ref().map(|(paint, alpha)| (paint, *alpha)),
				world:  env.world,
			};
			self.convert(
				draw,
				&mut body,
				target,
				style,
				Environment { context: Some(context), ..instance },
				Some(dims),
			);
		}
		if !draw.sink.has_content(&body) {
			return;
		}
		self.finish_group(
			draw,
			out,
			node,
			style,
			GroupKind::Instance,
			env,
			transform,
			body,
			None,
			None,
		);
	}

	fn instance_bounds<S: Sink<H>>(
		&self,
		draw: &mut Draw<'_, '_, '_, H, S>,
		target: H::Node,
		style: &H::Computed<'doc>,
		env: Environment<'_, S::Paint>,
		dims: [Option<f32>; 2],
	) -> Rect {
		let mut sink = BoundsSink::<H::Node>::default();
		let mut shaping = draw.shaping.as_deref_mut().map(BorrowedShaper);
		let mut measure = Draw {
			sink:    &mut sink,
			shaping: shaping.as_mut().map(|shaper| shaper as &mut dyn Shaper),
		};
		let mut geometry = Default::default();
		self.convert(
			&mut measure,
			&mut geometry,
			target,
			style,
			Environment {
				absolute:      Affine2::IDENTITY,
				world:         Affine2::IDENTITY,
				depth:         env.depth,
				units:         env.units,
				clip_only:     false,
				instance:      true,
				geometry_only: true,
				context:       None,
			},
			Some(dims),
		);
		// Context paints use the instance group's local object bounds: each
		// child group's box is mapped into its parent before taking the union.
		// Tight bounds of the transformed outlines can be smaller.
		<BoundsSink<H::Node> as Sink<H>>::bounds(
			&mut sink,
			&mut geometry,
			env.placement(Affine2::IDENTITY),
		)
		.object
		.unwrap_or(Rect::ZERO)
	}

	fn recursive_instance(&self, target: H::Node, instance: H::Node) -> bool {
		// Check direct back-edges anywhere in the target subtree before drawing
		// it. Deeper chains share the same in-progress definition stack as all
		// resources.
		let mut parents = SmallVec::<[_; 8]>::new();
		parents.push(self.host.children(target));
		while let Some(children) = parents.last_mut() {
			if let Some(child) = children.next() {
				if self.host.kind(child) == Element::Use
					&& self
						.href(child)
						.is_some_and(|n| n == target || n == instance)
				{
					return true;
				}
				parents.push(self.host.children(child));
			} else {
				parents.pop();
			}
		}
		false
	}

	pub(super) fn href(&self, node: H::Node) -> Option<H::Node> {
		geometry::local_href(&self.element(node), |href| self.host.lookup(href))
	}

	pub(super) fn outline(
		&self,
		node: H::Node,
		style: &H::Computed<'doc>,
		units: UnitsContext,
	) -> Option<Path> {
		let shape = shape_kind(self.host.kind(node))?;
		let units = if matches!(shape, Shape::Path | Shape::Polyline | Shape::Polygon) {
			geometry::css_units(Size::default(), 0.0)
		} else {
			style_units(units, style)
		};
		let input = Outline {
			shape,
			size: if shape == Shape::Rect {
				eval::dimensions(style)
			} else {
				[None; 2]
			},
			radii: if matches!(shape, Shape::Rect | Shape::Ellipse) {
				eval::radii(style)
			} else {
				[None; 2]
			},
			units,
		};
		self.host.outline(node, input, || {
			use crate::units::Axis;
			let element = self.element(node);
			let size = (shape == Shape::Rect).then(|| {
				let [width, height] = input.size;
				let use_attr = |value: Option<f32>, name, axis| {
					value
						.or_else(|| geometry::length(&element, name, axis, &input.units))
						.unwrap_or_default()
				};
				Size::new(
					use_attr(width, Attr::Width, Axis::X),
					use_attr(height, Attr::Height, Axis::Y),
				)
			});
			let metrics = geometry::ShapeStyle { size, radii: input.radii };
			let mut builder = PathBuilder::default();
			geometry::outline(shape, &element, metrics, &input.units, &mut builder)
				.then(|| builder.finish())
				.flatten()
		})
	}

	#[expect(
		clippy::too_many_arguments,
		reason = "shape placement, style and active resource context"
	)]
	fn shape<S: Sink<H>>(
		&self,
		draw: &mut Draw<'_, '_, '_, H, S>,
		out: &mut S::Content,
		node: H::Node,
		kind: Shape,
		style: &H::Computed<'doc>,
		env: Environment<'_, S::Paint>,
		transform: Affine2,
	) {
		let visible = eval::visible(style);
		if env.clip_only && !visible {
			return;
		}
		let Some(path) = self.outline(node, style, env.units) else {
			return;
		};
		let bounds = self.host.tight_bounds(node, &path);
		let sequence = eval::paint_sequence(style);
		let rule = eval::fill_rule(
			style,
			if env.clip_only {
				P::ClipRule
			} else {
				P::FillRule
			},
		);
		let marker_ids = if visible && !env.clip_only && !env.geometry_only {
			eval::markers(style)
		} else {
			[None; 3]
		};
		let has_marker_references = marker_ids != [None; 3];
		let fill = if env.clip_only {
			Some((draw.sink.solid(StyleColor::Concrete(Rgba::WHITE)), 1.0))
		} else if kind != Shape::Line || has_marker_references {
			self.resolve_paint(draw, eval::paint(style, P::Fill), bounds, env)
		} else {
			None
		};
		let width = if env.clip_only || env.geometry_only {
			0.0
		} else {
			eval::stroke_width(style)
		};
		let viewport_stroke = eval::non_scaling_stroke(style);
		let mut stroke_paint = (width > 0.0 || has_marker_references)
			.then(|| self.resolve_paint(draw, eval::paint(style, P::Stroke), bounds, env))
			.flatten();
		let interaction = eval::pointer_events(style);
		let mut pen = (width > 0.0
			&& (stroke_paint.is_some()
				|| interaction.unpainted_stroke() && draw.sink.unpainted_strokes()))
		.then(|| {
			eval::stroke_pen(style, width, || {
				geometry::dash_scale(&self.element(node), 1.0, || {
					let mut lines = Polylines::default();
					path.flatten(0.01, &mut lines);
					lines.length()
				})
			})
		});
		let mut marker_body = S::Content::default();
		if has_marker_references {
			let context = ContextPaint {
				fill:   fill.as_ref().map(|(paint, alpha)| (paint, *alpha)),
				stroke: stroke_paint.as_ref().map(|(paint, alpha)| (paint, *alpha)),
				world:  env.world,
			};
			let marker_width = width
				* if viewport_stroke {
					stroke_scale(env.absolute, width)
				} else {
					1.0
				};
			self.emit_markers(draw, &mut marker_body, &path, marker_ids, marker_width, context, env);
		}
		let mut fill = fill
			.filter(|_| kind != Shape::Line || env.clip_only)
			.map(|(paint, alpha)| ResolvedFill {
				paint,
				opacity: if env.clip_only {
					1.0
				} else {
					eval::opacity(style, P::FillOpacity) * alpha
				},
				rule,
			});
		let mut body = S::Content::default();
		let has_fill = fill.is_some();
		let has_stroke = width > 0.0 && stroke_paint.is_some();
		let rendering = eval::shape_rendering(style);
		let mut emit = |draw: &mut Draw<'_, '_, '_, H, S>,
		                body: &mut S::Content,
		                path,
		                paint_fill: bool,
		                paint_stroke: bool| {
			let stroke = if paint_stroke && has_stroke {
				stroke_paint
					.take()
					.zip(pen.take())
					.map(|((paint, alpha), style_pen)| ResolvedStroke {
						paint,
						opacity: eval::opacity(style, P::StrokeOpacity) * alpha,
						style: style_pen,
						viewport_space: viewport_stroke,
					})
			} else {
				None
			};
			draw.sink.shape(self.host, body, node, ShapeStep {
				path,
				kind,
				placement: env.placement(Affine2::IDENTITY),
				bounds,
				fill: if paint_fill { fill.take() } else { None },
				stroke,
				pen: if has_stroke { None } else { pen.take() },
				viewport_stroke,
				rule,
				order: eval::paint_order(sequence),
				rendering,
				visible,
				pointer_events: interaction,
				clip_only: env.clip_only,
			});
		};
		let has_markers = draw.sink.has_content(&marker_body);
		let [first, middle, _] = sequence;
		let mut markers = Some(marker_body);
		if has_markers && first == PaintPart::Markers {
			draw.sink.append(&mut body, markers.take().unwrap());
		}
		if has_markers && middle == PaintPart::Markers && has_fill && has_stroke {
			emit(draw, &mut body, path.clone(), first == PaintPart::Fill, first == PaintPart::Stroke);
			draw.sink.append(&mut body, markers.take().unwrap());
			emit(draw, &mut body, path, first != PaintPart::Fill, first != PaintPart::Stroke);
		} else {
			let before = has_markers
				&& middle == PaintPart::Markers
				&& (first == PaintPart::Fill && !has_fill || first == PaintPart::Stroke && !has_stroke);
			if before {
				draw.sink.append(&mut body, markers.take().unwrap());
			}
			emit(draw, &mut body, path, true, true);
			if has_markers && let Some(markers) = markers {
				draw.sink.append(&mut body, markers);
			}
		}
		self.finish_group(
			draw,
			out,
			node,
			style,
			GroupKind::Leaf,
			env,
			transform,
			body,
			Some(bounds),
			None,
		);
	}

	fn image<S: Sink<H>>(
		&self,
		draw: &mut Draw<'_, '_, '_, H, S>,
		out: &mut S::Content,
		node: H::Node,
		style: &H::Computed<'doc>,
		env: Environment<'_, S::Paint>,
		transform: Affine2,
	) {
		let element = self.element(node);
		let dims = geometry::dimensions(&element, eval::dimensions(style), &env.units);
		if dims.into_iter().flatten().any(|size| size <= 0.0) {
			return;
		}
		let Some(href) = element.href() else { return };
		let Some((image, intrinsic)) = self.host.image(node, &href) else {
			return;
		};
		let size = geometry::intrinsic_viewport_size(
			dims,
			Some((Rect::from_origin_size(Vec2::ZERO, intrinsic), Default::default())),
			intrinsic,
		);
		let bbox = Rect::from_origin_size(geometry::origin(&element, &env.units), size);
		let Some((rect, clip)) =
			geometry::image_viewport(intrinsic, bbox, geometry::aspect(&element))
		else {
			return;
		};
		let position = Affine2::from_translation(rect.origin());
		let env = env.transformed(transform);
		let placed = env.transformed(position);
		let mut body = S::Content::default();
		draw.sink.image(self.host, &mut body, node, ImageStep {
			image,
			placement: placed.placement(Affine2::IDENTITY),
			size: rect.size(),
			visible: eval::visible(style),
			rendering: eval::image_rendering(style),
			pointer_events: eval::pointer_events(style),
		});
		if clip.is_none() && !has_effects::<H, S>(draw.sink, style, false) {
			self.finish_group(
				draw,
				out,
				node,
				style,
				GroupKind::Leaf,
				placed,
				transform * position,
				body,
				None,
				None,
			);
			return;
		}
		if position != Affine2::IDENTITY {
			let mut wrapper = S::Content::default();
			draw.sink.group(
				self.host,
				&mut wrapper,
				node,
				Self::step::<S>(GroupKind::Anonymous, placed.placement(position)),
				body,
			);
			body = wrapper;
		}
		self.finish_group(
			draw,
			out,
			node,
			style,
			GroupKind::Container,
			env,
			transform,
			body,
			Some(bbox),
			clip,
		);
	}

	pub(super) fn resource_children<S: Sink<H>>(
		&self,
		draw: &mut Draw<'_, '_, '_, H, S>,
		node: H::Node,
		style: &H::Computed<'doc>,
		env: Environment<'_, S::Paint>,
	) -> S::Content {
		let env = Environment {
			units: style_units(env.units, style),
			depth: env.depth + 1,
			instance: false,
			..env
		};
		let mut body = S::Content::default();
		if self.visit(env.depth) && (env.clip_only || eval::display(style)) {
			self.children(draw, &mut body, node, style, env);
		}
		body
	}

	pub(super) const fn step<S: Sink<H>>(kind: GroupKind, placement: Placement) -> Step<S, H> {
		GroupStep {
			kind,
			placement,
			viewport: Size::ZERO,
			opacity: 1.0,
			blend: Blend::Standard(BlendMode::Normal),
			isolate: false,
			clip: None,
			viewport_clip: None,
			mask: None,
			filters: Vec::new(),
			backdrop_filters: Vec::new(),
			effect_scope: false,
			visible: true,
			pointer_events: PointerEvents::VisiblePainted,
			clip_only: false,
		}
	}

	#[expect(clippy::too_many_arguments, reason = "completed group and its coordinate context")]
	pub(super) fn finish_group<S: Sink<H>>(
		&self,
		draw: &mut Draw<'_, '_, '_, H, S>,
		out: &mut S::Content,
		node: H::Node,
		style: &H::Computed<'doc>,
		kind: GroupKind,
		env: Environment<'_, S::Paint>,
		transform: Affine2,
		mut body: S::Content,
		bounds: Option<Rect>,
		viewport_clip: Option<Rect>,
	) {
		let mut step = Self::step::<S>(kind, env.placement(transform));
		self.effects(draw, &mut body, node, style, env, bounds, &mut step);
		step.viewport_clip = viewport_clip;
		draw.sink.group(self.host, out, node, step, body);
	}

	#[expect(
		clippy::too_many_arguments,
		reason = "finished content, object bounds and enclosing group"
	)]
	fn effects<S: Sink<H>>(
		&self,
		draw: &mut Draw<'_, '_, '_, H, S>,
		body: &mut S::Content,
		node: H::Node,
		style: &H::Computed<'doc>,
		env: Environment<'_, S::Paint>,
		bounds: Option<Rect>,
		step: &mut Step<S, H>,
	) {
		step.viewport = env.units.viewport;
		step.visible = eval::visible(style);
		step.clip_only = env.clip_only;
		step.pointer_events = eval::pointer_events(style);
		if env.geometry_only {
			return;
		}
		let clip = style.get(P::ClipPath);
		let clip_id = eval::reference(style, P::ClipPath);
		let inset = matches!(clip, Value::ClipInset(_));
		let mask = if env.clip_only {
			None
		} else {
			step.opacity = eval::opacity(style, P::Opacity);
			step.blend = eval::blend_mode(style);
			step.isolate = eval::isolate(style);
			eval::reference(style, P::MaskImage)
		};
		let registered = draw.sink.registered_filters();
		let supported = move |(_, spec): &(usize, eval::FilterSpec<'_>)| {
			registered || !matches!(spec, eval::FilterSpec::Registered { .. })
		};
		let mut filters = (!env.clip_only)
			.then(|| eval::filters(style, P::Filter).filter(supported))
			.into_iter()
			.flatten()
			.peekable();
		let mut backdrop = (!env.clip_only && draw.sink.backdrop_filters())
			.then(|| eval::filters(style, P::BackdropFilter).filter(supported))
			.into_iter()
			.flatten()
			.peekable();
		let resources = clip_id.is_some()
			|| inset
			|| mask.is_some()
			|| filters.peek().is_some()
			|| backdrop.peek().is_some();
		step.effect_scope = resources
			|| step.opacity < 1.0
			|| step.blend.tree_mode() != BlendMode::Normal
			|| step.isolate;
		if !resources {
			return;
		}
		let bbox = bounds.unwrap_or_else(|| {
			draw
				.sink
				.bounds(body, step.placement)
				.object
				.unwrap_or(Rect::ZERO)
		});
		if let Some(id) = clip_id {
			step.clip = self.clip(draw, id, bbox, env);
		} else if inset {
			step.clip = self.inset(draw, node, style, bbox, env);
		}
		if let Some(id) = mask {
			step.mask = self.mask(draw, id, bbox, env);
		}
		step.filters = self.resolve_filters(draw, node, P::Filter, bbox, env, filters);
		step.backdrop_filters =
			self.resolve_filters(draw, node, P::BackdropFilter, bbox, env, backdrop);
	}

	fn inset<S: Sink<H>>(
		&self,
		draw: &mut Draw<'_, '_, '_, H, S>,
		node: H::Node,
		style: &H::Computed<'doc>,
		bbox: Rect,
		env: Environment<'_, S::Paint>,
	) -> Option<S::Clip> {
		let Value::ClipInset(inset) = style.get(P::ClipPath) else {
			return None;
		};
		let x = style.length_context(bbox.w);
		let y = style.length_context(bbox.h);
		let [t, r, b, l] = [
			inset.top.resolve(&y),
			inset.right.resolve(&x),
			inset.bottom.resolve(&y),
			inset.left.resolve(&x),
		];
		let rect =
			Rect::new(bbox.x + l, bbox.y + t, (bbox.w - l - r).max(0.0), (bbox.h - t - b).max(0.0));
		let radii = inset
			.radii
			.each_ref()
			.map(|(rx, ry)| Vec2::new(rx.resolve(&x).max(0.0), ry.resolve(&y).max(0.0)));
		let mut content = S::Content::default();
		if let Some(path) = inset_outline(rect, radii) {
			let fill = ResolvedFill {
				paint:   draw.sink.solid(StyleColor::Concrete(Rgba::WHITE)),
				opacity: 1.0,
				rule:    FillRule::NonZero,
			};
			draw.sink.shape(self.host, &mut content, node, ShapeStep {
				path,
				kind: Shape::Rect,
				placement: Placement {
					local:    Affine2::IDENTITY,
					absolute: Affine2::IDENTITY,
					world:    env.world,
				},
				bounds: rect,
				fill: Some(fill),
				stroke: None,
				pen: None,
				viewport_stroke: false,
				rule: FillRule::NonZero,
				order: Default::default(),
				rendering: Default::default(),
				visible: true,
				pointer_events: PointerEvents::VisiblePainted,
				clip_only: true,
			});
		}
		Some(draw.sink.clip(
			self.host,
			node,
			ClipStep { transform: Affine2::IDENTITY, nested: None },
			content,
		))
	}

	pub(super) fn resource_key<P>(
		&self,
		node: H::Node,
		bbox: Rect,
		env: Environment<'_, P>,
	) -> Option<ResourceKey<H::Node>> {
		if !self.references.is_empty() || env.context.is_some() {
			return None;
		}
		// Metric-dependent lengths use the definition's own style and the
		// root style. Neither is inherited from the referencing element.
		let u = env.units;
		Some(ResourceKey {
			node,
			coords: [
				bbox.x,
				bbox.y,
				bbox.w,
				bbox.h,
				u.viewport.w,
				u.viewport.h,
				u.dpi,
				u.root_font_size,
				u.font_size,
				u.x_height,
			]
			.map(f32::to_bits),
		})
	}
}

pub(super) fn intrinsic_size(
	root: &impl geometry::Attrs,
	dimensions: [Option<f32>; 2],
	units: &UnitsContext,
	view: geometry::View,
) -> Option<Size> {
	let size = geometry::intrinsic_viewport_size(
		geometry::dimensions(root, dimensions, units),
		view,
		units.viewport,
	);
	geometry::positive_size(size).then_some(size)
}

pub(super) fn style_units<'a>(units: UnitsContext<'a>, style: &'a impl Style) -> UnitsContext<'a> {
	let font_size = style.font_size();
	UnitsContext { font_size, x_height: font_size * 0.5, font_style: Some(style), ..units }
}

pub(super) fn clips_overflow(style: &impl Style) -> bool {
	eval::overflow_clip(style).contains(&true)
}

fn has_effects<H: Host, S: Sink<H>>(sink: &S, style: &impl Style, clip_only: bool) -> bool {
	let has_filters = |property| {
		eval::filters(style, property).any(|(_, f)| {
			sink.registered_filters() || !matches!(f, eval::FilterSpec::Registered { .. })
		})
	};
	eval::reference(style, P::ClipPath).is_some()
		|| matches!(style.get(P::ClipPath), Value::ClipInset(_))
		|| (!clip_only
			&& (eval::reference(style, P::MaskImage).is_some()
				|| eval::opacity(style, P::Opacity) < 1.0
				|| eval::blend_mode(style).tree_mode() != BlendMode::Normal
				|| eval::isolate(style)
				|| has_filters(P::Filter)
				|| sink.backdrop_filters() && has_filters(P::BackdropFilter)))
}

const fn clip_geometry(kind: Element) -> bool {
	shape_kind(kind).is_some() || matches!(kind, Element::Text)
}

pub(super) const fn shape_kind(kind: Element) -> Option<Shape> {
	Some(match kind {
		Element::Path => Shape::Path,
		Element::Rect => Shape::Rect,
		Element::Ellipse => Shape::Ellipse,
		Element::Circle => Shape::Circle,
		Element::Line => Shape::Line,
		Element::Polygon => Shape::Polygon,
		Element::Polyline => Shape::Polyline,
		_ => return None,
	})
}

pub(super) fn stroke_scale(transform: Affine2, width: f32) -> f32 {
	let scale = transform.matrix2.determinant().abs().sqrt().recip();
	if scale.is_finite() && scale > 0.0 && (width * scale).is_finite() {
		scale
	} else {
		1.0
	}
}

pub(super) fn stroke_pad(shape: Shape, stroke: &StrokeStyle) -> f32 {
	let miter = (matches!(shape, Shape::Path | Shape::Rect | Shape::Polyline | Shape::Polygon)
		&& matches!(stroke.join, LineJoin::Miter | LineJoin::MiterClip))
	.then_some(stroke.miter_limit);
	geometry::stroke_padding(stroke.width, stroke.cap == LineCap::Square, miter)
}

fn inset_outline(rect: Rect, radii: [Vec2; 4]) -> Option<Path> {
	if rect.is_empty() {
		return None;
	}
	let [tl, tr, br, bl] = radii;
	let ratio = |extent: f32, radii: f32| if radii > extent { extent / radii } else { 1.0 };
	let k = ratio(rect.w, tl.x + tr.x)
		.min(ratio(rect.w, bl.x + br.x))
		.min(ratio(rect.h, tl.y + bl.y))
		.min(ratio(rect.h, tr.y + br.y));
	let [tl, tr, br, bl] = radii.map(|r| r * k);
	if [tl, tr, br, bl].iter().all(|r| *r == Vec2::ZERO) {
		let mut path = PathBuilder::default();
		path.push_rect(rect.x, rect.y, rect.w, rect.h, 0.0, 0.0);
		return path.finish();
	}
	let [l, t, r, b] = [rect.x, rect.y, rect.right(), rect.bottom()];
	let v = Vec2::new;
	let c = 1.0 - 0.552_284_8;
	PathBuilder {
		segs: vec![
			Seg::Move(v(l + tl.x, t)),
			Seg::Line(v(r - tr.x, t)),
			Seg::Cubic(v(r - tr.x * c, t), v(r, t + tr.y * c), v(r, t + tr.y)),
			Seg::Line(v(r, b - br.y)),
			Seg::Cubic(v(r, b - br.y * c), v(r - br.x * c, b), v(r - br.x, b)),
			Seg::Line(v(l + bl.x, b)),
			Seg::Cubic(v(l + bl.x * c, b), v(l, b - bl.y * c), v(l, b - bl.y)),
			Seg::Line(v(l, t + tl.y)),
			Seg::Cubic(v(l, t + tl.y * c), v(l + tl.x * c, t), v(l + tl.x, t)),
			Seg::Close,
		],
	}
	.finish()
}

/// How a definition on the reference stack was reached, which decides where a
/// cycle through it is cut.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Link {
	/// The target of a `use` or `feImage`, or a filter. Cut its closing link.
	Closing,
	/// A marker instantiated on a shape.
	Marker,
	/// A paint server.
	Paint,
	/// A clip path or mask.
	Resource,
}

struct Reference<N> {
	node:  N,
	link:  Link,
	order: usize,
	cut:   bool,
}

/// The definitions whose conversion is in progress, outermost first.
pub(super) struct References<N> {
	active: RefCell<SmallVec<[Reference<N>; 8]>>,
}

impl<N> Default for References<N> {
	fn default() -> Self {
		Self { active: RefCell::default() }
	}
}

impl<N: Copy + Eq> References<N> {
	pub(super) fn is_empty(&self) -> bool {
		self.active.borrow().is_empty()
	}

	pub(super) fn contains(&self, id: N) -> bool {
		self.active.borrow().iter().any(|frame| frame.node == id)
	}

	pub(super) fn enter(&self, id: N, link: Link, order: usize) -> Option<ReferenceScope<'_, N>> {
		let scope = ReferenceScope { references: self, base: self.active.borrow().len() };
		scope.push(id, link, order).then_some(scope)
	}
}

/// Keeps definitions on the reference stack until their content and effects
/// have been converted.
pub(super) struct ReferenceScope<'a, N> {
	references: &'a References<N>,
	base:       usize,
}

impl<N: Copy + Eq> ReferenceScope<'_, N> {
	/// Follows a link to `id`, or cuts it when `id` is already being resolved.
	pub(super) fn push(&self, id: N, link: Link, order: usize) -> bool {
		let mut active = self.references.active.borrow_mut();
		let Some(start) = active.iter().position(|frame| frame.node == id) else {
			active.push(Reference { node: id, link, order, cut: false });
			return true;
		};
		if matches!(link, Link::Resource | Link::Paint) {
			// A marker entered from a mask must not become an unmasked silhouette
			// in that mask. A recursive fill, by contrast, drops only the paint
			// and leaves the marker's other paint layers intact.
			let cycle = &mut active[start..];
			if link == Link::Resource
				&& let Some(marker) = cycle
					.iter_mut()
					.rev()
					.find(|frame| frame.link == Link::Marker)
			{
				marker.cut = true;
			} else if let Some(first) = cycle
				.iter_mut()
				.filter(|frame| frame.link == link)
				.min_by_key(|frame| frame.order)
				&& first.node != id
			{
				first.cut = true;
			}
		}
		false
	}

	/// Whether the link that entered the definition at `offset` was cut while
	/// it was resolved.
	pub(super) fn cut_at(&self, offset: usize) -> bool {
		self.references.active.borrow()[self.base + offset].cut
	}

	/// Whether a link this scope followed was cut while it was resolved.
	pub(super) fn cut(&self) -> bool {
		self.references.active.borrow()[self.base..]
			.iter()
			.any(|frame| frame.cut)
	}

	pub(super) fn truncate(&self, len: usize) {
		self
			.references
			.active
			.borrow_mut()
			.truncate(self.base + len);
	}
}

impl<N> Drop for ReferenceScope<'_, N> {
	fn drop(&mut self) {
		self.references.active.borrow_mut().truncate(self.base);
	}
}
