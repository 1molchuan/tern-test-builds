//! Paint servers and recursive drawing resources, evaluated through the
//! caller's sink.

use std::{array, cell::OnceCell};

use smallvec::SmallVec;
use stencil_css::{Property as P, Value};
use stencil_math::{Affine2, Rect, Size};
use stencil_path::Path;

use super::{
	self as eval, Attr, ClipStep, Draw, Element, Evaluator, GradientStep, GradientStop, GroupKind,
	Host, MaskStep, PaintSpec, PatternStep, ResolvedFill, Sink, Style,
	geometry::{self, Gradient, Template, TemplateKind},
	walk::{ContextPaint, Environment, Link, ReferenceScope, clips_overflow, style_units},
};
use crate::{
	FillRule,
	units::{FontLengthMetrics, UnitsContext, around},
};

// Paint templates need a definition style only when a raw length refers to it.
struct LengthStyle<C, F> {
	computed: OnceCell<C>,
	resolve:  F,
}

impl<C: Style, F: Fn() -> C> LengthStyle<C, F> {
	const fn new(resolve: F) -> Self {
		Self { computed: OnceCell::new(), resolve }
	}

	fn style(&self) -> &C {
		self.computed.get_or_init(&self.resolve)
	}
}

impl<C: Style, F: Fn() -> C> Style for LengthStyle<C, F> {
	fn get(&self, property: P) -> &Value {
		self.style().get(property)
	}

	fn viewport(&self) -> Size {
		self.style().viewport()
	}

	fn font_size(&self) -> f32 {
		self.style().font_size()
	}

	fn font_length_metrics(&self) -> FontLengthMetrics {
		self.style().font_length_metrics()
	}
}

impl<'doc, H: Host> Evaluator<'doc, H> {
	/// Resolves ordinary fill paint, retaining the already chosen winding rule.
	pub(super) fn resolve_fill<S: Sink<H>>(
		&self,
		draw: &mut Draw<'_, '_, '_, H, S>,
		style: &impl Style,
		bbox: Rect,
		rule: FillRule,
		env: Environment<'_, S::Paint>,
	) -> Option<ResolvedFill<S::Paint>> {
		self
			.resolve_paint(draw, eval::paint(style, P::Fill), bbox, env)
			.map(|(paint, alpha)| ResolvedFill {
				paint,
				opacity: eval::opacity(style, P::FillOpacity) * alpha,
				rule,
			})
	}

	pub(super) fn resolve_paint<S: Sink<H>>(
		&self,
		draw: &mut Draw<'_, '_, '_, H, S>,
		spec: PaintSpec<'_>,
		bbox: Rect,
		env: Environment<'_, S::Paint>,
	) -> Option<(S::Paint, f32)> {
		if env.geometry_only {
			return None;
		}
		let color = match spec {
			PaintSpec::None => return None,
			PaintSpec::Color(color) => color,
			PaintSpec::ContextFill | PaintSpec::ContextStroke => {
				let context = env.context?;
				let (paint, alpha) = if matches!(spec, PaintSpec::ContextFill) {
					context.fill
				} else {
					context.stroke
				}?;
				let map = env.world.inverse() * context.world;
				return Some((draw.sink.place_paint(paint.clone(), map)?, alpha));
			},
			PaintSpec::Url(id, fallback) => {
				if let Some(node) = self.host.lookup(id)
					&& let Some(kind) = template_kind(self.host.kind(node))
				{
					let key = self.resource_key(node, bbox, env);
					if let Some(paint) = key.and_then(|key| draw.sink.cached_paint(key)) {
						return Some(paint);
					}
					// Recursive paint is explicitly none, not a missing server
					// eligible for fallback.
					let scope = self
						.references
						.enter(node, Link::Paint, self.host.order(node))?;
					let paint = self.paint_server(draw, node, kind, &scope, bbox, env);
					if scope.cut() {
						return None;
					}
					if let Some(paint) = paint {
						if let Some(key) = key {
							draw.sink.cache_paint(key, &paint);
						}
						return Some(paint);
					}
				}
				fallback?
			},
		};
		Some((draw.sink.solid(color), color.alpha()))
	}

	fn paint_server<S: Sink<H>>(
		&self,
		draw: &mut Draw<'_, '_, '_, H, S>,
		node: H::Node,
		kind: TemplateKind,
		scope: &ReferenceScope<'_, H::Node>,
		bbox: Rect,
		env: Environment<'_, S::Paint>,
	) -> Option<(S::Paint, f32)> {
		let mut chain = SmallVec::<[H::Node; 8]>::new();
		geometry::template_chain(node, kind, &mut chain, |node| {
			let target = self.href(node)?;
			(!self.references.contains(target))
				.then_some((target, template_kind(self.host.kind(target))?))
		})?;
		let template = Template::new(&chain, |node| self.element(node));
		let length_style = LengthStyle::new(|| self.definition_style(node, env.units));
		let units = UnitsContext { font_style: Some(&length_style), ..env.units };
		let transform = |units, matrix| {
			let style = self.definition_style(node, units);
			around(matrix, eval::transform_origin(&style))
		};
		if kind == TemplateKind::Pattern {
			for &id in &chain[1..] {
				scope.push(id, Link::Paint, self.host.order(id));
			}
			let tile = geometry::pattern_tile(&template, Some(bbox), units, transform)?;
			let source = template.find(|id, element| {
				element
					.children()
					.any(|child| {
						!matches!(
							child.kind(),
							Element::Title
								| Element::Desc
								| Element::Metadata
								| Element::Characters
								| Element::NonElement
								| Element::Foreign
						)
					})
					.then_some(id)
			})?;
			let units = UnitsContext { viewport: tile.content.vp, ..env.units };
			let transform = tile.content.transform;
			let body_env =
				Environment { units, absolute: transform, world: transform, clip_only: false, ..env };
			let style = self.definition_style(source, env.units);
			let body = self.resource_children(draw, source, &style, body_env);
			return Some((
				draw.sink.pattern(
					self.host,
					node,
					PatternStep {
						rect:      tile.rect,
						transform: tile.transform,
						content:   body_env.placement(transform),
					},
					body,
				),
				1.0,
			));
		}
		// Object-relative coordinates are undefined on a degenerate outline,
		// including when the gradient collapses to a single color.
		if bbox.is_empty() && geometry::gradient_uses_bbox(&template) {
			return None;
		}
		let source = template.find(|id, element| {
			element
				.children()
				.any(|child| child.kind() == Element::Stop)
				.then_some(id)
		})?;
		let style = self.definition_style(source, env.units);
		let stops = self
			.element(source)
			.children()
			.filter(|stop| stop.kind() == Element::Stop)
			.map(|stop| {
				let style = self.style(stop.node, &style, &env.units, false);
				(geometry::stop_offset(&stop), eval::stop_color(&style))
			});
		Some(
			match geometry::gradient(
				stops,
				|| {
					geometry::gradient_geometry(
						&template,
						kind,
						Some(bbox),
						units,
						|n| template_kind(n.kind()) == Some(kind),
						transform,
					)
				},
				|offset, (color, opacity)| GradientStop { offset, color, opacity },
			)? {
				Gradient::Solid((color, opacity)) => (draw.sink.solid(color), opacity * color.alpha()),
				Gradient::Paint { transform, kind, spread, stops } => (
					draw
						.sink
						.gradient(self.host, node, GradientStep { transform, kind, spread, stops }),
					1.0,
				),
			},
		)
	}

	pub(super) fn clip<S: Sink<H>>(
		&self,
		draw: &mut Draw<'_, '_, '_, H, S>,
		id: &str,
		bbox: Rect,
		env: Environment<'_, S::Paint>,
	) -> Option<S::Clip> {
		let node = self
			.host
			.lookup(id)
			.filter(|&node| self.host.kind(node) == Element::ClipPath)?;
		let key = self.resource_key(node, bbox, env);
		if let Some(clip) = key.and_then(|key| draw.sink.cached_clip(key)) {
			return Some(clip);
		}
		let clip = self.effect_chain(
			draw,
			node,
			Element::ClipPath,
			P::ClipPath,
			env.units,
			|draw, node, style, nested| {
				let element = self.element(node);
				let object = geometry::object_units(&element, Attr::ClipPathUnits, false);
				let space = geometry::clip_space(object, env.units.viewport, || Some(bbox))?;
				let reference = if object {
					bbox
				} else {
					Rect::new(0.0, 0.0, space.viewport.w, space.viewport.h)
				};
				let authored =
					eval::transform_in(style, self.host.attribute_transform(node, style), reference)
						.unwrap_or(Affine2::IDENTITY);
				let transform = authored * space.transform;
				let units = UnitsContext { viewport: space.viewport, ..env.units };
				let clip_env = Environment {
					units,
					absolute: Affine2::IDENTITY,
					world: env.world * transform,
					clip_only: true,
					..env
				};
				let content = self.resource_children(draw, node, style, clip_env);
				Some(
					draw
						.sink
						.clip(self.host, node, ClipStep { transform, nested }, content),
				)
			},
		)?;
		if let Some(key) = key {
			draw.sink.cache_clip(key, &clip);
		}
		Some(clip)
	}

	pub(super) fn mask<S: Sink<H>>(
		&self,
		draw: &mut Draw<'_, '_, '_, H, S>,
		id: &str,
		bbox: Rect,
		env: Environment<'_, S::Paint>,
	) -> Option<S::Mask> {
		let node = self
			.host
			.lookup(id)
			.filter(|&node| self.host.kind(node) == Element::Mask)?;
		let key = self.resource_key(node, bbox, env);
		if let Some(mask) = key.and_then(|key| draw.sink.cached_mask(key)) {
			return Some(mask);
		}
		let mask = self.effect_chain(
			draw,
			node,
			Element::Mask,
			P::MaskImage,
			env.units,
			|draw, node, style, nested| {
				let units = UnitsContext { font_style: Some(style), ..env.units };
				let geometry = geometry::mask_geometry(&self.element(node), &units, || Some(bbox))?;
				let space = geometry.content;
				let units = UnitsContext { viewport: space.viewport, ..env.units };
				let mask_env = Environment {
					units,
					absolute: space.transform,
					world: env.world * space.transform,
					clip_only: false,
					..env
				};
				let content = self.resource_children(draw, node, style, mask_env);
				Some(draw.sink.mask(
					self.host,
					node,
					MaskStep {
						rect: geometry.region,
						kind: eval::mask_type(style),
						nested,
						content: mask_env.placement(space.transform),
					},
					content,
				))
			},
		)?;
		if let Some(key) = key {
			draw.sink.cache_mask(key, &mask);
		}
		Some(mask)
	}

	fn effect_chain<'s, 'b, 'f, S: Sink<H>, R>(
		&self,
		draw: &mut Draw<'s, 'b, 'f, H, S>,
		mut node: H::Node,
		kind: Element,
		property: P,
		units: UnitsContext,
		mut build: impl FnMut(
			&mut Draw<'s, 'b, 'f, H, S>,
			H::Node,
			&H::Computed<'doc>,
			Option<R>,
		) -> Option<R>,
	) -> Option<R> {
		const MAX_CHAIN_DEPTH: usize = 128;
		let scope = self
			.references
			.enter(node, Link::Resource, self.host.order(node))?;
		let mut frames = Vec::new();
		loop {
			let style = self.definition_style(node, units);
			let next = eval::reference(&style, property)
				.and_then(|id| self.host.lookup(id))
				.filter(|&node| self.host.kind(node) == kind);
			frames.push((node, style));
			let Some(next) = next else { break };
			if frames.len() == MAX_CHAIN_DEPTH {
				return None;
			}
			if !scope.push(next, Link::Resource, self.host.order(next)) {
				break;
			}
			node = next;
		}
		let mut nested = None;
		while let Some((node, style)) = frames.pop() {
			let depth = frames.len();
			nested = build(draw, node, &style, nested);
			if scope.cut_at(depth) {
				nested = None;
			}
			scope.truncate(depth);
		}
		nested
	}

	#[expect(
		clippy::too_many_arguments,
		reason = "marker geometry, context paint and parent placement"
	)]
	pub(super) fn emit_markers<S: Sink<H>>(
		&self,
		draw: &mut Draw<'_, '_, '_, H, S>,
		out: &mut S::Content,
		path: &Path,
		ids: [Option<&str>; 3],
		width: f32,
		context: ContextPaint<'_, S::Paint>,
		env: Environment<'_, S::Paint>,
	) {
		let indices: [usize; 3] =
			array::from_fn(|i| ids[..i].iter().position(|id| *id == ids[i]).unwrap_or(i));
		let markers: [_; 3] = array::from_fn(|i| {
			if indices[i] != i {
				return None;
			}
			let node = self.host.lookup(ids[i]?)?;
			if self.host.kind(node) != Element::Marker || self.references.contains(node) {
				return None;
			}
			let style = self.definition_style_with(node, env.units, style_units);
			let units = style_units(env.units, &style);
			let geometry =
				geometry::marker(&self.element(node), width, units, clips_overflow(&style))?;
			Some((node, style, geometry))
		});
		if markers.iter().all(Option::is_none) {
			return;
		}
		for vertex in path.marker_vertices() {
			let Some((node, style, geometry)) =
				markers[indices[geometry::marker_index(vertex.position)]].as_ref()
			else {
				continue;
			};
			let node = *node;
			let placement = geometry.place(vertex);
			let view = geometry.viewport;
			let outer = env.transformed(placement);
			let marker_env = Environment {
				units: UnitsContext { viewport: view.vp, ..style_units(env.units, style) },
				context: Some(context),
				clip_only: false,
				..outer.transformed(view.transform)
			};
			if !marker_env.absolute.is_finite() {
				continue;
			}
			let Some(scope) = self
				.references
				.enter(node, Link::Marker, self.host.order(node))
			else {
				continue;
			};
			let body = self.resource_children(draw, node, style, marker_env);
			let has_body = draw.sink.has_content(&body);
			let local = if view.clip.is_some() {
				view.transform
			} else {
				placement * view.transform
			};
			let mut marker = S::Content::default();
			self.finish_group(
				draw,
				&mut marker,
				node,
				style,
				GroupKind::Resource,
				marker_env,
				local,
				body,
				None,
				None,
			);
			if scope.cut() || !has_body {
				continue;
			}
			if let Some(clip) = view.clip {
				let mut step = Self::step::<S>(GroupKind::Resource, outer.placement(placement));
				step.viewport_clip = Some(clip);
				draw.sink.group(self.host, out, node, step, marker);
			} else {
				draw.sink.append(out, marker);
			}
		}
	}
}

const fn template_kind(element: Element) -> Option<TemplateKind> {
	match element {
		Element::LinearGradient => Some(TemplateKind::Linear),
		Element::RadialGradient => Some(TemplateKind::Radial),
		Element::Pattern => Some(TemplateKind::Pattern),
		_ => None,
	}
}
