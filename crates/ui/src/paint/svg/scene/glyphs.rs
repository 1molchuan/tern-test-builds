use stencil_math::Affine2;
use stencil_path::PathBuilder;
use stencil_svg::{
	PaintOrder, TextRendering,
	eval::{Bounds, TextStep},
	text::TextPath,
};

use super::{
	Brush, Content, Emitter, Frame, LiveShaper, Op, Scratch, ShapeDraw, TextDraw, TextGeometry, map,
	merge,
};
use crate::{NodeId, gfx, paint::convert, style};

impl Scratch {
	/// Records glyph runs and their decorations in paint order.
	pub(super) fn record_text(
		&mut self,
		content: &mut Content,
		step: &TextStep<'_, NodeId, Brush>,
		shaping: &mut LiveShaper<'_>,
	) {
		let bounds = step.bounds();
		merge(
			&mut content.bounds,
			map(Bounds { object: Some(bounds), ink: None }, step.placement.local),
		);
		self.decorations(content, step, true);
		for run in step.runs() {
			let span = run.span;
			if !span.visible || span.opacity <= 0.0 || span.fill.is_none() && span.stroke.is_none() {
				continue;
			}
			let decorations = &span.decoration;
			let atlas = !step.clip_only
				&& step.rendering != TextRendering::GeometricPrecision
				&& span.stroke.is_none()
				&& matches!(span.text_path, TextPath::Linear)
				&& !(decorations.underline || decorations.overline || decorations.line_through)
				&& span
					.fill
					.as_ref()
					.is_some_and(|fill| matches!(fill.paint, Brush::Solid(_)))
				&& atlas_scale(step.placement.world).is_some()
				&& run
					.glyphs()
					.all(|glyph| glyph.placement.matrix2 == Affine2::IDENTITY.matrix2);
			let geometry = if atlas {
				let first = self.glyphs.len();
				self.glyphs.extend(run.glyphs());
				TextGeometry::Glyphs(first..self.glyphs.len())
			} else {
				let mut path = PathBuilder::default();
				run.append_outlines(shaping, &mut path);
				let Some(path) = path.finish() else { continue };
				TextGeometry::Outline(path)
			};
			let bounds = span.stroke.as_ref().map_or(bounds, |stroke| {
				let pad = stroke.style.width * stroke.style.miter_limit.max(1.0) * 0.5;
				bounds.outset(pad)
			});
			merge(
				&mut content.bounds,
				map(Bounds { object: None, ink: Some(bounds) }, step.placement.local),
			);
			let i = self.runs.len();
			self.runs.push(TextDraw {
				geometry,
				face: run.face,
				size: span.font_size,
				fill: span.fill.clone(),
				stroke: span.stroke.clone(),
				order: span.paint_order,
				opacity: if step.clip_only { 1.0 } else { span.opacity },
				bounds,
				local: step.placement.local,
				node: run.source.node,
				edges: if step.rendering == TextRendering::OptimizeSpeed {
					gfx::Edges::Crisp
				} else {
					gfx::Edges::Smooth
				},
			});
			self.push(content, Op::Text(i));
		}
		self.decorations(content, step, false);
	}

	fn decorations(
		&mut self,
		content: &mut Content,
		step: &TextStep<'_, NodeId, Brush>,
		before: bool,
	) {
		if step.clip_only {
			return;
		}
		for cluster in step.clusters() {
			if !cluster.span.visible || cluster.span.opacity <= 0.0 {
				continue;
			}
			for quad in cluster
				.decorations()
				.filter(|quad| quad.before_glyphs == before)
			{
				let (fill, stroke) = cluster.decoration_paint(quad.line);
				if fill.is_none() && stroke.is_none() {
					continue;
				}
				let mut path = PathBuilder::with_capacity(5);
				quad.append_to(&mut path);
				let Some(path) = path.finish() else { continue };
				let mut bounds = path.bounds();
				let mut stroke = stroke.cloned();
				if let Some(stroke) = &mut stroke {
					bounds = bounds.outset(stroke.style.width * 0.5);
					stroke.opacity *= cluster.span.opacity;
				}
				let mut fill = fill.cloned();
				if let Some(fill) = &mut fill {
					fill.opacity *= cluster.span.opacity;
				}
				merge(
					&mut content.bounds,
					map(Bounds { object: None, ink: Some(bounds) }, step.placement.local),
				);
				let i = self.shapes.len();
				self.shapes.push(ShapeDraw {
					path,
					fill,
					stroke,
					order: PaintOrder::FillAndStroke,
					edges: gfx::Edges::Smooth,
					local: step.placement.local,
				});
				self.push(content, Op::Shape(i));
			}
		}
	}

	/// Draws a text run using the glyph atlas when its placement permits.
	pub(super) fn draw_text(
		&self,
		e: &mut Emitter<'_>,
		run: &TextDraw,
		parent: Affine2,
		frame: Frame,
	) {
		let map = parent * run.local;
		let outlined;
		let path = match &run.geometry {
			TextGeometry::Outline(path) => path,
			TextGeometry::Glyphs(glyphs) => {
				let glyphs = &self.glyphs[glyphs.clone()];
				if let Some(scale) = atlas_scale(map)
					&& let Some(fill) = &run.fill
					&& let Some(paint) = fill.paint.native(map, fill.opacity * run.opacity)
				{
					let style = &e.doc.node(run.node).style.computed;
					let keys = e.fonts.run_glyphs(
						run.face,
						run.size * e.scale * scale,
						convert::glyph_mask(style, &paint),
						style::text_snap(style),
					);
					e.glyphs.clear();
					for glyph in glyphs {
						let p = map.transform_point2(glyph.placement.translation);
						let (key, x) = keys.key_for(glyph.glyph, p.x * e.scale + e.offset.x);
						e.glyphs.push(gfx::GlyphInstance {
							key: gfx::GlyphKey(key.0),
							x:   (x - e.offset.x) / e.scale,
							y:   e.snap_y(p.y),
						});
					}
					e.scene.glyphs(e.glyphs, &paint);
					return;
				}
				// A consumer can place a tile in a space not known until replay.
				let mut path = PathBuilder::default();
				for glyph in glyphs {
					e.fonts
						.outline_glyph(run.face, glyph.glyph, run.size, glyph.placement, &mut path);
				}
				let Some(path) = path.finish() else { return };
				outlined = path;
				&outlined
			},
		};
		let mut opacity = run.opacity;
		let layer = opacity < 1.0 && run.fill.is_some() && run.stroke.is_some();
		if layer {
			let mut layer = gfx::Layer::new(run.bounds.transform(&map).outset(1.0));
			layer.opacity = opacity;
			e.scene.push_layer(layer);
			opacity = 1.0;
		}
		self.outline(
			e,
			path,
			run.fill.as_ref(),
			run.stroke.as_ref(),
			run.order,
			map,
			frame,
			run.edges,
			opacity,
		);
		if layer {
			e.scene.pop_layer();
		}
	}
}

fn atlas_scale(map: Affine2) -> Option<f32> {
	let x = map.matrix2.x_axis;
	let y = map.matrix2.y_axis;
	(x.x > 0.0 && (x.x - y.y).abs() <= 1e-6 && x.y.abs() <= 1e-6 && y.x.abs() <= 1e-6).then_some(y.y)
}
