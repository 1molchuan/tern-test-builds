//! Content commands: glyph runs, SVG rasters, nodes, images, masks, strokes,
//! folds.

use super::*;

impl Canvas {
	/// Plans a glyph run whose command hashes to `hash`. An unclipped run
	/// planned last frame with the same content, scale and anchor (under the
	/// same atlas epoch) copies last frame's instances whenever it still
	/// lies within the visible rect (or culls in O(1) when disjoint from
	/// it), and a clipped run reuses its instances when the visible rect
	/// matches; only the clip and paint indices are this frame's.
	pub(super) fn glyph_run(
		&mut self,
		cx: &Cx<'_>,
		sh: &Shared,
		surf: &mut Surf,
		range: Range<usize>,
		effects: Option<Range<usize>>,
		paint: &Paint,
		hash: u64,
	) {
		let scale = surf.scale;
		// Glyph runs have no rect: their paints lie in the scene's px.
		let (paint_idx, color) = self.push_paint(paint, surf.offset, surf.offset, scale);
		if paint_idx == NONE && color.0[3] <= 0.0 {
			return;
		}
		let color = faded(color, surf.alpha);
		let vis = surf.visible();
		// Glyphs only drop clip levels, so the whole stack decides the
		// pipeline.
		let pathless = clips_pathless(&surf.clips, surf.clips.len());
		let pipe = if paint_idx == NONE && effects.is_none() && scale == surf.glyph_scale && pathless
		{
			Pipe::Text
		} else {
			self.prim_pipe(kind::GLYPH, pathless, paint_idx)
		};
		let start = self.bufs.prims.len() as u32;
		let offset = surf.offset.map(|v| if v == 0.0 { 0.0 } else { v });
		let key =
			mix(hash, hash_of(&(((scale, surf.glyph_scale), (surf.anchor, offset)), surf.alpha)));
		let epoch = sh.atlas.epoch();
		if let Some(run) = self.bufs.prev_runs.get(&key).filter(|r| r.epoch == epoch) {
			let hit = if !run.clipped {
				if let Some(span) = run.span {
					if span.disjoint(&vis) {
						self.bufs.runs.insert(key, GlyphRun {
							prims: start..start,
							bounds: None,
							epoch,
							span: None,
							wrote: None,
							vis,
							clipped: true,
							full: Some(span),
						});
						return;
					}
					run.vis == vis || span.inside(&vis)
				} else {
					self.bufs.runs.insert(key, GlyphRun {
						prims: start..start,
						wrote: None,
						..run.clone()
					});
					return;
				}
			} else if run.full.is_some_and(|s| s.disjoint(&vis)) {
				self.bufs.runs.insert(key, GlyphRun {
					prims: start..start,
					bounds: None,
					span: None,
					wrote: None,
					vis,
					..run.clone()
				});
				return;
			} else {
				run.vis == vis
			};
			if hit {
				let run = run.clone();
				self.bufs.prims.extend_from_slice(
					&self.bufs.prev_prims[run.prims.start as usize..run.prims.end as usize],
				);
				let wrote = self.clip_run(surf, start, run.span, run.wrote, paint_idx);
				// Its pages were marked used by the prepass (`Canvas::prepare`).
				let end = self.bufs.prims.len() as u32;
				if let Some(bounds) = run.bounds {
					surf.touch(bounds);
					surf.add_draw(pipe, Tex::Dummy, start..end, bounds);
				}
				self
					.bufs
					.runs
					.insert(key, GlyphRun { prims: start..end, wrote, ..run });
				return;
			}
		}
		let missing = self.bufs.missing;
		let mut bounds: Option<Rect> = None;
		let mut span: Option<Span> = None;
		let mut clipped = false;
		// The run's effects, sliced once (when its first glyph would).
		let run_effects = effects
			.as_ref()
			.filter(|_| !range.is_empty())
			.map(|r| &cx.scene.glyph_effects[r.clone()]);
		let placing = tracing::trace_span!("place_glyphs", count = range.len()).entered();
		for (i, g) in cx.scene.glyphs[range].iter().enumerate() {
			let effect = run_effects.and_then(|effects| effects.get(i)).copied();
			// The prepass placed every glyph that found room.
			let slot = match sh.atlas.lookup(g.key) {
				Lookup::Placed(slot) => slot,
				Lookup::Inkless => continue,
				Lookup::Absent => {
					self.bufs.missing += 1;
					continue;
				},
			};
			let mut ink = Rect::new(
				g.x + surf.offset[0] + slot.left as f32 / surf.glyph_scale,
				g.y + surf.offset[1] - slot.top as f32 / surf.glyph_scale,
				slot.w as f32 / surf.glyph_scale,
				slot.h as f32 / surf.glyph_scale,
			);
			let e = effect.unwrap_or_default();
			if effect.is_some() {
				if !e
					.offset
					.iter()
					.chain(e.scale.iter())
					.chain([e.opacity, e.blur].iter())
					.all(|v| v.is_finite())
					|| e.opacity <= 0.0
					|| e.scale[0] == 0.0
					|| e.scale[1] == 0.0
				{
					continue;
				}
				let size = [ink.w * e.scale[0].abs(), ink.h * e.scale[1].abs()];
				ink = Rect::new(
					ink.x + (ink.w - size[0]) * 0.5 + e.offset[0],
					ink.y + (ink.h - size[1]) * 0.5 + e.offset[1],
					size[0],
					size[1],
				);
			}
			let quad = ink.outset(3.0 * e.blur.max(0.0));
			if !quad.intersects(&vis) {
				clipped = true;
				continue;
			}
			if !(quad.x + quad.w > quad.x && quad.y + quad.h > quad.y) {
				clipped = true;
			}
			let mut p = prim(if slot.color {
				kind::GLYPH_COLOR
			} else {
				kind::GLYPH
			});
			p.quad = r4(&quad);
			p.rect = r4(&ink);
			p.p0 = [slot.page as f32, 0.0, 0.0, 0.0];
			if effect.is_some() || scale != surf.glyph_scale {
				p.kind = if slot.color {
					kind::GLYPH_COLOR_EFFECT
				} else {
					kind::GLYPH_EFFECT
				};
				p.p0 = [slot.page as f32, e.opacity.clamp(0.0, 1.0), e.blur.max(0.0), 0.0];
				p.r0 = [e.scale[0].signum(), e.scale[1].signum(), 0.0, 0.0];
			}
			p.p1 = [slot.x as f32, slot.y as f32, slot.w as f32, slot.h as f32];
			p.color = color;
			p.paint = paint_idx;
			span = Some(match span {
				Some(span) => span.with(&p.quad),
				None => Span::of(&p.quad),
			});
			bounds = Some(bounds.map_or(quad, |r| r.union(&quad)));
			self.bufs.prims.push(p);
		}
		drop(placing);
		// So far the instances hold no clip, and this paint.
		let wrote = self.clip_run(surf, start, span, Some((NONE, paint_idx)), paint_idx);
		// Every glyph uses the same pipeline and texture. Publish the run
		// once, retaining only the bounds of glyphs actually emitted.
		let end = self.bufs.prims.len() as u32;
		if let Some(bounds) = bounds {
			surf.touch(bounds);
			surf.add_draw(pipe, Tex::Dummy, start..end, bounds);
		}
		surf.missing |= self.bufs.missing != missing;
		// A glyph without room is retried next frame, not frozen out.
		if self.bufs.missing == missing {
			self.bufs.runs.insert(key, GlyphRun {
				prims: start..end,
				bounds,
				epoch,
				span,
				wrote,
				vis,
				clipped,
				full: if clipped { None } else { span },
			});
		}
	}

	/// Gives a glyph run's instances (`prims` from `start`, their quads
	/// within `span`) the clip each keeps on `surf` and `paint`: one walk of
	/// the clip stack for the run ([`kept_clips`]), and one per glyph only
	/// where the run crosses the edge of the clip it keeps. `wrote` is the
	/// clip and paint every instance holds already, if all hold the same;
	/// returns what they hold now, likewise.
	pub(super) fn clip_run(
		&mut self,
		surf: &Surf,
		start: u32,
		span: Option<Span>,
		wrote: Option<(u32, u32)>,
		paint: u32,
	) -> Option<(u32, u32)> {
		let (kept, settled) = kept_clips(&surf.clips, &span?);
		let prims = &mut self.bufs.prims[start as usize..];
		if !settled {
			let clips = &surf.clips[..kept];
			for p in prims {
				p.clip = clip_index(clips, kept_clips(clips, &Span::of(&p.quad)).0);
				p.paint = paint;
			}
			return None;
		}
		let now = (clip_index(&surf.clips, kept), paint);
		if wrote != Some(now) {
			for p in prims {
				p.clip = now.0;
				p.paint = now.1;
			}
		}
		Some(now)
	}

	/// Evaluates only retained raster/effect commands, at the active surface's
	/// final scale. Ordinary SVG geometry never reaches this path.
	pub(super) fn plan_svg_raster(
		&mut self,
		sh: &mut Access<'_>,
		surf: &mut Surf,
		source: &Arc<crate::svg::DeferredSvg>,
		transform: glam::Affine2,
	) {
		let [a, b, c, d, x, y] = transform.to_cols_array();
		if ![a, b, c, d, x, y].iter().all(|v| v.is_finite())
			|| transform.matrix2.determinant().abs() <= f32::MIN_POSITIVE
		{
			return;
		}
		let m = Mat4::from_cols(
			Vec4::new(a, b, 0.0, 0.0),
			Vec4::new(c, d, 0.0, 0.0),
			Vec4::Z,
			Vec4::new(x, y, 0.0, 1.0),
		);
		let bounds = source.bounds();
		let scale = surf.scale * crate::path::stretch(transform);
		if !scale.is_finite() || scale <= 0.0 || bounds.is_empty() {
			return;
		}
		let visible = inverse_bounds(&m, &surf.visible())
			.map_or(bounds, |visible| visible.outset(1.0 / scale).intersect(&bounds));
		if visible.is_empty() {
			return;
		}
		let need = texel_rect(&visible, scale, [0.0; 2], f32::MAX);
		// Canvases drawing SVG rasters are planned with write access.
		let Some((sh, gpu)) = sh.write() else {
			debug_assert!(false, "an SVG raster planned without write access to the shared state");
			return;
		};
		// Neighboring tiles sample a shared one-texel guard, but draw disjoint
		// quads so transformed tile boundaries never double-composite.
		// Leave two further texels for outward float-grid rounding in the
		// source, so upload never silently crops at the GPU dimension limit.
		let edge = i64::from(sh.max_dim.saturating_sub(4).max(1));
		let mut top = need[1];
		while top < need[1] + need[3] {
			let height = edge.min(need[1] + need[3] - top);
			let mut left = need[0];
			while left < need[0] + need[2] {
				let width = edge.min(need[0] + need[2] - left);
				let requested = [left - 1, top - 1, width + 2, height + 2];
				let cached = sh.svg_rasters.get_mut(&source.id()).and_then(|cache| {
					cache
						.entries
						.iter_mut()
						.find(|entry| entry.scale == scale && contains(entry.rect, requested))
				});
				let raster = if let Some(entry) = cached {
					entry.used = sh.frame;
					Some((entry.image, entry.bounds))
				} else {
					let clip = Rect::new(
						requested[0] as f32 / scale,
						requested[1] as f32 / scale,
						requested[2] as f32 / scale,
						requested[3] as f32 / scale,
					);
					let raster = match source.turbulence() {
						Some(noise) => source.grid(scale, clip).map(|grid| {
							let image = self.render_turbulence(sh, gpu, noise, scale, grid);
							(crate::ImageId(image), grid.placement)
						}),
						None => source.rasterize(scale, clip).map(|(pixmap, placement)| {
							let image = sh.upload_image(gpu, &crate::ImageData {
								width:  pixmap.width(),
								height: pixmap.height(),
								format: crate::ImageFormat::Rgba8Premul,
								bytes:  pixmap.take(),
							});
							(image, placement)
						}),
					};
					raster.map(|(image, placement)| {
						sh.svg_rasters
							.entry(source.id())
							.or_insert_with(|| SvgRasterCache {
								source:  Arc::downgrade(source),
								entries: Vec::new(),
							})
							.entries
							.push(SvgRasterEntry {
								rect: requested,
								scale,
								bounds: placement,
								image,
								used: sh.frame,
							});
						(image, placement)
					})
				};
				if let Some((image, placement)) = raster {
					let quad = Rect::new(
						left as f32 / scale,
						top as f32 / scale,
						width as f32 / scale,
						height as f32 / scale,
					);
					let comp = Comp {
						m:      m.to_cols_array(),
						quad:   r4(&quad),
						src:    r4(&placement),
						shape:  r4(&bounds),
						sr0:    [0.0; 4],
						sr1:    [0.0; 4],
						mask:   [0.0; 4],
						params: [1.0, 0.0, surf.clip_f(), 0.0],
						extra:  [1.0, 1.0, 0.0, 0.0],
					};
					self.push_comp(surf, comp, Pipe::Comp(BlendMode::Normal), Tex::Image(image.0));
				}
				left += width;
			}
			top += height;
		}
	}

	/// Renders `node` at the surface's device scale (capped at the texture
	/// size limit) when its rect can show, then composites the render like
	/// an image clipped to `radii`.
	#[cfg(feature = "custom-gpu")]
	pub(super) fn plan_node(
		&mut self,
		sh: &mut Access<'_>,
		surf: &mut Surf,
		rect: Rect,
		radii: Radii,
		node: &crate::node::NodeRef,
	) {
		let scale = surf.scale;
		if !(rect.w.is_finite()
			&& rect.h.is_finite()
			&& rect.w > 0.0
			&& rect.h > 0.0
			&& rect.outset(1.0 / scale).intersects(&surf.visible()))
		{
			return;
		}
		let (w, h) = (rect.w * scale, rect.h * scale);
		let fit = (sh.max_dim as f32 / w.max(h)).min(1.0);
		let size = [
			((w * fit).round() as u32).clamp(1, sh.max_dim),
			((h * fit).round() as u32).clamp(1, sh.max_dim),
		];
		// Canvases drawing nodes are planned with write access.
		let Some((shared, gpu)) = sh.write() else {
			debug_assert!(false, "a render node planned without write access to the shared state");
			return;
		};
		let Some(image) = self.render_node(shared, gpu, node, size, scale * fit) else {
			return;
		};
		self.image(sh, scale, surf, rect, radii, image, 1.0, Sampling::Linear);
	}

	pub(super) fn image(
		&mut self,
		sh: &Shared,
		scale: f32,
		surf: &mut Surf,
		rect: Rect,
		radii: Radii,
		id: u64,
		opacity: f32,
		sampling: Sampling,
	) {
		let Some(a8) = sh.images.get(&id).map(|e| e.a8) else {
			return;
		};
		let quad = rect.outset(1.0 / scale);
		if rect.is_empty() || opacity <= 0.0 || !quad.intersects(&surf.visible()) {
			return;
		}
		let (r0, r1) = radii4(&radii.clamped(&rect));
		let mut p = prim(kind::IMAGE);
		p.quad = r4(&quad);
		p.rect = r4(&rect);
		p.r0 = r0;
		p.r1 = r1;
		p.p0 = [opacity.min(1.0), flag(a8), flag(sampling == Sampling::Nearest), 0.0];
		p.p1 = [0.0, 0.0, 1.0, 1.0];
		self.push_prim(surf, p, Tex::Image(id));
	}

	pub(super) fn mask_prim(
		&mut self,
		sh: &Shared,
		scale: f32,
		surf: &mut Surf,
		rect: Rect,
		id: u64,
		paint: &Paint,
	) {
		let Some(a8) = sh.images.get(&id).map(|e| e.a8) else {
			return;
		};
		let quad = rect.outset(1.0 / scale);
		if rect.is_empty() || !quad.intersects(&surf.visible()) {
			return;
		}
		let (paint_idx, color) = self.push_paint(paint, [rect.x, rect.y], surf.offset, surf.scale);
		if paint_idx == NONE && color.0[3] <= 0.0 {
			return;
		}
		let mut p = prim(kind::MASK);
		p.quad = r4(&quad);
		p.rect = r4(&rect);
		p.p0 = [0.0, flag(!a8), 0.0, 0.0];
		p.p1 = [0.0, 0.0, 1.0, 1.0];
		p.color = color;
		p.paint = paint_idx;
		self.push_prim(surf, p, Tex::Image(id));
	}

	pub(super) fn stroke(
		&mut self,
		scale: f32,
		surf: &mut Surf,
		pts: &[[f32; 2]],
		width: f32,
		paint: &Paint,
		dash: Option<&Dash>,
		round_caps: bool,
	) {
		if pts.len() < 2 || width <= 0.0 || !width.is_finite() {
			return;
		}
		let hw = width * 0.5;
		let pad = hw + 1.0 / scale;
		let mut bb = Rect::new(pts[0][0], pts[0][1], 0.0, 0.0);
		for p in pts {
			bb = bb.union(&Rect::new(p[0], p[1], 0.0, 0.0));
		}
		let area = bb.outset(pad).intersect(&surf.visible());
		if area.is_empty() {
			return;
		}
		// Strokes have no rect: their paints lie in the scene's px.
		let (paint_idx, color) = self.push_paint(paint, surf.offset, surf.offset, surf.scale);
		if paint_idx == NONE && color.0[3] <= 0.0 {
			return;
		}
		let pts_base = self.bufs.data.len() as u32;
		let mut cum = 0.0_f32;
		let mut prev = pts[0];
		for p in pts {
			cum += ((p[0] - prev[0]).powi(2) + (p[1] - prev[1]).powi(2)).sqrt();
			self.bufs.data.push([p[0], p[1], cum, 0.0]);
			prev = *p;
		}
		let (mut dash_base, mut ndash, mut total, mut offset) = (0u32, 0u32, 1.0_f32, 0.0_f32);
		if let Some(d) = dash {
			let valid = !d.pattern.is_empty() && d.pattern.iter().all(|v| v.is_finite() && *v >= 0.0);
			let sum: f32 = d.pattern.iter().sum();
			if valid && sum > 0.0 {
				let reps = if d.pattern.len() % 2 == 1 { 2 } else { 1 };
				dash_base = self.bufs.data.len() as u32;
				// Lengths with their running sums before and after, which
				// the shader binary-searches.
				let mut acc = 0.0_f32;
				for _ in 0..reps {
					for v in &d.pattern {
						self.bufs.data.push([*v, acc, acc + *v, 0.0]);
						acc += *v;
					}
				}
				ndash = (d.pattern.len() * reps) as u32;
				total = sum * reps as f32;
				offset = if d.offset.is_finite() { d.offset } else { 0.0 };
			}
		}
		let hdr = self.push_data(&[
			[pts_base as f32, pts.len() as f32, dash_base as f32, ndash as f32],
			[total, offset, flag(round_caps), 0.0],
		]);
		for (t, list) in stroke_tiles(pts, area, pad, STROKE_MIN_TILE / scale) {
			let base = self.bufs.data.len() as u32;
			for chunk in list.chunks(4) {
				let mut v = [0.0_f32; 4];
				for (k, s) in chunk.iter().enumerate() {
					v[k] = *s as f32;
				}
				self.bufs.data.push(v);
			}
			let mut p = prim(kind::STROKE);
			p.quad = r4(&t);
			p.rect = p.quad;
			p.p0 = [hw, hdr as f32, base as f32, list.len() as f32];
			p.color = color;
			p.paint = paint_idx;
			self.push_prim(surf, p, Tex::Dummy);
		}
	}

	/// Mask kind, geometry (offset by `origin`), stop index and count. Stop
	/// rows are `[offset, alpha, repeating, 0]`.
	pub(super) fn push_mask(
		&mut self,
		mask: Option<&Mask>,
		origin: [f32; 2],
	) -> (f32, [f32; 4], f32, f32) {
		let Some(mask) = mask else {
			return (0.0, [0.0; 4], 0.0, 0.0);
		};
		let (k, geo, stops, repeating) = match mask {
			Mask::Linear { start, end, stops, repeating } => (
				1.0,
				[start[0] + origin[0], start[1] + origin[1], end[0] + origin[0], end[1] + origin[1]],
				stops,
				*repeating,
			),
			Mask::Radial { center, radius, stops, repeating } => (
				2.0,
				[center[0] + origin[0], center[1] + origin[1], radius[0], radius[1]],
				stops,
				*repeating,
			),
			Mask::Conic { center, angle, stops, repeating } => {
				(3.0, [center[0] + origin[0], center[1] + origin[1], *angle, 0.0], stops, *repeating)
			},
		};
		if stops.is_empty() {
			return (0.0, [0.0; 4], 0.0, 0.0);
		}
		let base = self.bufs.data.len() as f32;
		let mut prev = f32::NEG_INFINITY;
		for (o, a) in stops {
			let o = o.max(prev);
			prev = o;
			self
				.bufs
				.data
				.push([o, a.clamp(0.0, 1.0), flag(repeating), 0.0]);
		}
		(k, geo, base, stops.len() as f32)
	}

	/// Whether `layer` (the command at `at`, landing in `parent` through `m`
	/// at `scale` texels per px with `opacity`) draws the same straight into
	/// `parent`, without a raster and a pass of its own; then where its local
	/// px land in `parent`'s. That holds for a layer that only moves by a
	/// translation, clips and fades at most `most` draws at the parent's
	/// density: nothing blends or filters the group as a whole, no backdrop
	/// inside reads it, and when it fades, every draw can take the opacity
	/// itself (solid paints, images, composites) and no two can overlap (one
	/// draw, or bounds known apart, which at most [`FOLD_UNITS`] are), so
	/// fading each is fading the group.
	pub(super) fn folded(
		&self,
		cx: &Cx<'_>,
		sh: &Shared,
		parent: &Surf,
		layer: &Layer,
		m: &Mat4,
		(scale, opacity): (f32, f32),
		at: usize,
		most: usize,
	) -> Option<[f32; 2]> {
		let plain = layer.backdrop.is_empty()
			&& layer.mask.is_none()
			&& layer.blend == BlendMode::Normal
			&& !self.damage.hashes.backdrop_below[at]
			&& (scale - parent.scale).abs() <= parent.scale * 1e-3;
		let (sx, sy, tx, ty) = axis_aligned(m).filter(|_| plain)?;
		if (sx - 1.0).abs() > 1e-6 || (sy - 1.0).abs() > 1e-6 {
			return None;
		}
		let cmds = &cx.scene.cmds;
		let end = self.damage.hashes.end[at];
		if !matches!(cmds.get(end - 1), Some(Cmd::PopLayer)) {
			return None;
		}
		// Inside a folded layer that fades, its draws fade with that one's.
		let fades = opacity * parent.alpha < 1.0;
		let most = if fades { most.min(FOLD_UNITS) } else { most };
		let solid = |paint: &Paint| matches!(paint, Paint::Solid(_));
		// Bounds of each draw, in the layer's px, where the command tells.
		let mut units = [None; FOLD_UNITS];
		let mut count = 0;
		let mut clips = 0_usize;
		let mut next = at + 1;
		while next < end - 1 {
			let i = next;
			next += 1;
			let (bounds, fadable) = match &cmds[i] {
				Cmd::PushClip(..) | Cmd::PushPathClip { .. } => {
					clips += 1;
					continue;
				},
				Cmd::PopClip => {
					// One the raster's own surface would ignore.
					clips = clips.checked_sub(1)?;
					continue;
				},
				Cmd::PopLayer => return None,
				Cmd::PushLayer(inner) => {
					// A nested layer composites as one draw; blending it with
					// the group's content alone needs the group's raster.
					next = self.damage.hashes.end[i];
					let inner = sh.slots.resolve(inner);
					if inner.blend != BlendMode::Normal {
						return None;
					}
					// Its filters spread it; a registered one who knows where.
					let custom = |f: &Filter| matches!(f, Filter::Custom { .. });
					let spread = inner.bounds.outset(filter_margin(&inner.filters));
					let bounds = if inner.filters.iter().any(custom) {
						None
					} else {
						project_bounds(&inner.transform, &spread)
					};
					(bounds, true)
				},
				Cmd::Fill { rect, paint, .. }
				| Cmd::Ring { rect, paint, .. }
				| Cmd::Mask { rect, paint, .. } => (Some(*rect), solid(paint)),
				Cmd::Border { rect, .. } | Cmd::Image { rect, .. } | Cmd::Fragment { rect, .. } => {
					(Some(*rect), true)
				},
				Cmd::FillShape { shape, paint } => (Some(shape.bounds()), solid(paint)),
				Cmd::Shadow { .. } => (None, true),
				Cmd::Glyphs { paint, .. }
				| Cmd::GlyphsEffects { paint, .. }
				| Cmd::FillPath { paint, .. }
				| Cmd::StrokePath { paint, .. }
				| Cmd::Stroke { paint, .. } => (None, solid(paint)),
				_ => (None, false),
			};
			if count == most || (fades && !fadable) {
				return None;
			}
			if let Some(unit) = units.get_mut(count) {
				*unit = bounds;
			}
			count += 1;
		}
		if fades && count > 1 {
			// Apart by more than their antialiased edges.
			let pad = 1.0 / scale;
			for (i, a) in units[..count].iter().enumerate() {
				let a = (*a)?.outset(pad);
				for b in &units[i + 1..count] {
					if a.intersects(&(*b)?) {
						return None;
					}
				}
			}
		}
		Some([tx, ty])
	}

	/// Plans `layer`, which [`Self::folded`] found to need no raster, as
	/// part of `parent`: its commands (up to its pop) draw there with their
	/// px moved to `shift`, within `bounds` (local px: the layer's, or the
	/// texels a raster of it would have held) and under its clips, with its
	/// `opacity`, at its glyph density. Their items are told apart by where
	/// the layer lands and how it fades, which their own hashes (relative to
	/// its anchor) leave out.
	pub(super) fn plan_folded(
		&mut self,
		cx: &mut Cx<'_>,
		sh: &mut Access<'_>,
		cursor: &mut usize,
		parent: &mut Surf,
		layer: &Layer,
		bounds: &Rect,
		shift: [f32; 2],
		opacity: f32,
		glyph_scale: f32,
	) {
		let outer = (parent.offset, parent.anchor, parent.glyph_scale, parent.alpha);
		let clips = parent.clips.len();
		let first = self.surfaces.items.get(parent.depth).map_or(0, Vec::len);
		let anchor = crate::damage::anchor(layer);
		let landed = [anchor[0] + shift[0], anchor[1] + shift[1]];
		let placed = [landed[0] - parent.anchor[0], landed[1] - parent.anchor[1]];
		parent.offset = shift;
		parent.anchor = landed;
		parent.glyph_scale = glyph_scale;
		parent.alpha *= opacity;
		let how = hash_of(&(parent.alpha, placed));
		// What the raster would leave out: content past the layer's bounds,
		// clip and shape.
		let moved = |r: &Rect| r.translate(shift[0], shift[1]);
		self.push_clip(parent, moved(bounds), Radii::ZERO);
		if let Some((r, radii)) = &layer.clip {
			self.push_clip(parent, moved(r), *radii);
		}
		if let Some(shape) = &layer.shape {
			self.push_shape_clip(parent, shape);
		}
		self.plan_cmds(cx, sh, cursor, parent, false);
		parent.clips.truncate(clips);
		(parent.offset, parent.anchor, parent.glyph_scale, parent.alpha) = outer;
		parent.pending = None;
		if let Some(items) = self.surfaces.items.get_mut(parent.depth) {
			for (_, hash) in items.iter_mut().skip(first) {
				*hash = mix(*hash, how);
			}
		}
	}
}
