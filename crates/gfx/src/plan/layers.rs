//! Layers, caches, fragments and band rasters.

use super::*;

impl Canvas {
	/// Plans `layer`, the command before `cursor`, into `parent`; `top`
	/// when that is the root surface's walk (outside every layer).
	pub(super) fn plan_layer(
		&mut self,
		cx: &mut Cx<'_>,
		sh: &mut Access<'_>,
		cursor: &mut usize,
		parent: &mut Surf,
		layer: &Layer,
		top: bool,
	) {
		// The layer's px into the parent surface's (moved by its offset).
		let [ox, oy] = parent.offset;
		let to_parent = Mat4::from_translation(Vec3::new(ox, oy, 0.0)) * layer.transform;
		if self.plan_fragment_layer(cx, sh, cursor, parent, layer, &to_parent) {
			self.replay.forget();
			return;
		}
		let at = *cursor - 1;
		// What the fragments inside show keys its raster (`layer_showing`):
		// a replay patches no raster key.
		if !self.damage.hashes.refs_in(at).is_empty() {
			self.replay.forget();
		}
		let max = sh.max_dim as f32;
		let visible = parent.visible();
		let Some(geom) = layer_geom(layer, &to_parent, &visible, parent.scale, cx.scale, max) else {
			*cursor = self.damage.hashes.end[at];
			return;
		};
		let LayerGeom { opacity, destination_in, margin, filter_target, scale, offset, need, .. } =
			geom;
		let glyph_scale = layer
			.raster_scale
			.filter(|s| s.is_finite() && *s > 0.0)
			.unwrap_or(parent.glyph_scale);
		// Texel edges sit at local `(n - f) / scale`; `need` is the texel rect
		// the parent can see.
		let [fx, fy] = geom.phase();
		let origin_of = |r: [i64; 4]| geom.origin_of(r);
		// A producer-chosen raster translation already puts the texels on the
		// right grid; otherwise nudge 1:1 axis-aligned layers onto it.
		let m = if offset.is_some() {
			to_parent
		} else {
			snap_transform(&to_parent, origin_of(need), scale, parent)
		};
		let fold = (scale, opacity);
		let unfiltered = layer.filters.iter().all(|f| identity_filter(f, scale));
		let origin = origin_of(need);
		let need_src =
			Rect::new(origin[0], origin[1], need[2] as f32 / scale, need[3] as f32 / scale);
		// As with no filter, a folded group's colors blend into the parent
		// without rounding through an intermediate RGBA8 raster.
		let foldable_filters = layer.filters.is_empty()
			|| (unfiltered
				&& parent.can_inline_filtered(need_src.translate(m.w_axis.x, m.w_axis.y), scale));
		if foldable_filters
			&& let Some(shift) = self.folded(cx, sh, parent, layer, &m, fold, at, FOLD_UNITS)
		{
			// Removing a filtered raster must keep its texel-rounded reach,
			// including any padding reserved for a subthreshold blur.
			let bounds = if layer.filters.is_empty() {
				&layer.bounds
			} else {
				&need_src
			};
			self.plan_folded(cx, sh, cursor, parent, layer, bounds, shift, opacity, glyph_scale);
			return;
		}
		let backdrop = if layer.backdrop.is_empty() {
			None
		} else {
			layer
				.shape
				.as_ref()
				.map(|s| (s.bounds(), Radii::ZERO))
				.or(layer.backdrop_shape)
		};
		// Minified far below 1 texel per pixel: box-filter down so bilinear
		// compositing does not alias.
		let factor = minify_factor(scale / (parent.scale * transform_scale(&m, &need_src)));
		let frame = sh.frame;
		// A see-through layer's raster depends on its ancestors' content (the
		// backdrops inside read it), so it is never cached.
		let through = see_through(layer) && self.damage.hashes.backdrop_below[at];
		// The layer's content hash is relative to its anchor: the raster is
		// keyed by it and the anchor's phase on the texel grid, and placed
		// by the texel the anchor falls in, so a layer moved by whole texels
		// (scrolled, or shifted by content above) keeps its raster. Phases
		// are told apart in steps ([`PHASES`]): such a move changes them by
		// rounding alone, at coordinates that are not whole fractions.
		let step = |v: f32| (v * PHASES).round();
		let anchor = crate::damage::anchor(layer);
		let at_texel = [anchor[0] * scale + fx, anchor[1] * scale + fy].map(|v| step(v) / PHASES);
		let grid = [at_texel[0].floor(), at_texel[1].floor()];
		let phase = [at_texel[0] - grid[0], at_texel[1] - grid[1]];
		let grid = [grid[0] as i64, grid[1] as i64];
		// That texel's origin in local px, which cached items are relative to.
		let lift = [grid[0] as f32 / scale, grid[1] as f32 / scale];
		// What the fragments referenced inside show is part of the content:
		// a recording kept around a fragment that recorded anew still holds
		// the old one, while its references draw the newest.
		let content = self
			.damage
			.hashes
			.layer_showing(cx.scene, at, |id| cx.frags.get(id).map_or(0, |p| p.generation));
		let key = mix(content, hash_of(&(((scale, glyph_scale), [fx, fy].map(step)), phase)));
		let hit = !through
			&& self.caches.cache.get(&key).is_some_and(|e| {
				(e.created < frame || e.ordered)
					&& e.scale == scale
					&& e.offset.map(step) == [fx, fy].map(step)
					&& e.factor == factor
					&& e.complete
					&& contains(shift(e.rect, grid), need)
			});
		// A group whose content changed in the plan before too (a list
		// scrolled by what it holds, text streaming in) would get a new
		// raster plan after plan and reuse none: it draws straight into the
		// parent, as a small one does, until a plan finds it as it was.
		// Only one whose raster would have been copied texel for texel
		// ([`on_texels`]), and within the texels it would have shown: with
		// and without a raster it then shows the same pixels.
		let restless = !hit
			&& self
				.bufs
				.prev_layers
				.get(&at)
				.is_some_and(|&(was, missed)| missed && was != content);
		self.bufs.layers.insert(at, (content, !hit));
		if restless
			&& foldable_filters
			&& let Some(shift) = self.folded(cx, sh, parent, layer, &m, fold, at, usize::MAX)
			&& on_texels([need_src.x, need_src.y], shift, scale, parent)
		{
			self.plan_folded(cx, sh, cursor, parent, layer, &need_src, shift, opacity, glyph_scale);
			return;
		}
		// Where the layer's drawn items are read from: its cache entry, or
		// the planning scratch of its depth.
		let (out, rect, [uw, uh], items_at) = if hit {
			self.keep(sh, key);
			let e = &self.caches.cache[&key];
			let found = (Tex::Cache(key), shift(e.rect, grid), e.ext, None);
			*cursor = self.damage.hashes.end[at];
			found
		} else {
			// A key already rendered or sampled this frame (the same content on
			// two layers) keeps its raster: replacing it would retarget every
			// planned reference to `Tex::Cache(key)`.
			let cacheable = !through && self.caches.cache.get(&key).is_none_or(|e| e.used < frame);
			// Cached rasters cover more than is visible so small pans and
			// scrolls keep hitting.
			let rect = if cacheable {
				expand(need, geom.full, max)
			} else {
				need
			};
			let (w, h) = (rect[2] as u32, rect[3] as u32);
			let origin = origin_of(rect);
			let rel = shift(rect, [-grid[0], -grid[1]]);
			let direct = cacheable && unfiltered && factor == 1.0;
			let target = if direct {
				self.insert_cache(sh, cx.device, key, rel, scale, [fx, fy], factor, [w, h]);
				Tex::Cache(key)
			} else {
				Tex::Pool(self.acquire(sh, cx.device, w, h))
			};
			// A see-through layer's passes run inside the parent's pass stream
			// (after the parent's content so far), so backdrops inside can read
			// the ancestors' content.
			let saved = through.then(|| {
				self.surfaces.hold += 1;
				std::mem::take(&mut self.bufs.ops)
			});
			// The surface plans relative to `base`, near its raster.
			let base = rebase(origin);
			let rebased = |p: [f32; 2]| [p[0] - base[0], p[1] - base[1]];
			let from_base = Mat4::from_translation(Vec3::new(base[0], base[1], 0.0));
			self.surfaces.chain.push(ChainSurf {
				target,
				origin: rebased(origin),
				extent: [w, h],
				scale,
				to_parent: to_parent * from_base,
				see_through: through,
				anchor: rebased(anchor),
			});
			let depth = self.surfaces.chain.len() - 1;
			if self.surfaces.items.len() <= depth {
				self.surfaces.items.resize_with(depth + 1, Vec::new);
			}
			self.surfaces.items[depth].clear();
			if self.surfaces.nested.len() <= depth {
				self.surfaces.nested.resize_with(depth + 1, Vec::new);
			}
			self.surfaces.nested[depth].clear();
			self.surfaces.read_mid.truncate(depth);
			self.surfaces.read_mid.resize(depth + 1, false);
			let missing = self.bufs.missing;
			let mut surf = self.new_surf(sh, target, rebased(origin), [w, h], scale, [0.0; 4], depth);
			surf.glyph_scale = glyph_scale;
			surf.through = through;
			surf.anchor = rebased(anchor);
			surf.offset = [-base[0], -base[1]];
			if let Some((r, radii)) = &layer.clip {
				self.push_clip(&mut surf, r.translate(-base[0], -base[1]), *radii);
			}
			if let Some(shape) = &layer.shape {
				self.push_shape_clip(&mut surf, shape);
			}
			self.plan_cmds(cx, sh, cursor, &mut surf, false);
			self.flush_backdrops(cx.device, sh, &mut surf);
			// A culled or backdrop-only foreground would just clear its
			// raster to transparent. Only filters or destination-in can
			// make that transparent foreground affect the parent.
			let empty = unfiltered && !destination_in && surf.segs.is_empty();
			if !empty {
				self.emit(surf);
			}
			self.surfaces.chain.pop();
			if let Some(saved) = saved {
				let mine = std::mem::replace(&mut self.bufs.ops, saved);
				if !mine.is_empty() {
					parent.segs.push(Seg::Ops(mine));
				}
				self.surfaces.hold -= 1;
			}
			if empty {
				if direct {
					if let Some(entry) = self.caches.cache.remove(&key) {
						self.give_back(entry.target, frame);
					}
				} else {
					self.release(target);
				}
				if let Some((shape, radii)) = backdrop {
					self.plan_backdrop(cx, sh, parent, layer, &m, shape, radii, opacity);
				}
				return;
			}
			let mut ops = Vec::new();
			let filtered = if unfiltered {
				target
			} else {
				let space = DispSpace::identity(layer.bounds, origin);
				self.apply_filters(
					cx.device,
					sh,
					scale,
					target,
					[w, h],
					&layer.filters,
					false,
					&space,
					&mut ops,
					true,
				)
			};
			if filtered != target {
				self.release(target);
			}
			let (small, ext) =
				self.minify(sh, cx.device, filtered, [w, h], factor, &mut ops, !through);
			let out = if cacheable && small != Tex::Cache(key) {
				// The last pass writes the cache entry directly when it can.
				self.insert_cache(sh, cx.device, key, rel, scale, [fx, fy], factor, ext);
				if !retarget_last(&mut ops, small, Tex::Cache(key)) {
					ops.push(Op::Copy { src: small, dst: Tex::Cache(key), extent: ext });
				}
				if !through {
					self.release(small);
				}
				Tex::Cache(key)
			} else {
				small
			};
			if through {
				parent.segs.push(Seg::Ops(ops));
			} else {
				self.bufs.ops.extend(ops);
			}
			if let Some(e) = self
				.caches
				.cache
				.get_mut(&key)
				.filter(|e| e.created == frame && cacheable)
			{
				// Planned relative to `base`, cached relative to `lift`.
				let [dx, dy] = [base[0] - lift[0], base[1] - lift[1]];
				e.items.clear();
				e.items.extend(
					self.surfaces.items[depth]
						.iter()
						.map(|(b, h)| (b.translate(dx, dy), *h)),
				);
				e.nested.clone_from(&self.surfaces.nested[depth]);
				// A raster missing glyphs is drawn again next frame, not reused.
				e.complete = self.bufs.missing == missing;
			}
			(out, rect, ext, Some(depth))
		};
		if out == Tex::Cache(key)
			&& let Some(nested) = self.surfaces.nested.get_mut(parent.depth)
		{
			nested.push(key);
		}
		let origin = origin_of(rect);
		let src = Rect::new(origin[0], origin[1], rect[2] as f32 / scale, rect[3] as f32 / scale);
		// The composite reads the raster relative to `base` too, so the GPU
		// never sees the layer's far coordinates.
		let base = rebase(origin);
		let near = Rect::new(origin[0] - base[0], origin[1] - base[1], src.w, src.h);
		let near_used = Rect { w: uw as f32 * factor / scale, h: uh as f32 * factor / scale, ..near };
		if let Some((shape, radii)) = backdrop {
			self.plan_backdrop(cx, sh, parent, layer, &m, shape, radii, opacity);
		}
		let (mask_kind, mask_geo, mask_base, mask_n) =
			self.push_mask(layer.mask.as_ref(), [layer.bounds.x - base[0], layer.bounds.y - base[1]]);
		let dims = self.dims_of(out);
		let comp_at = self.bufs.comps.len();
		let comp = Comp {
			m:      (m * Mat4::from_translation(Vec3::new(base[0], base[1], 0.0))).to_cols_array(),
			quad:   r4(&near.outset(1.5 / scale)),
			src:    r4(&near_used),
			// Mask the entire texel footprint, not the geometric bounds:
			// fractional source edges already carry coverage in the parent.
			// Applying that edge coverage again leaves an unmasked fringe.
			shape:  if destination_in { r4(&near) } else { [0.0; 4] },
			sr0:    [0.0; 4],
			sr1:    [0.0; 4],
			mask:   mask_geo,
			params: [opacity, if destination_in { 2.0 } else { 0.0 }, parent.clip_f(), mask_kind],
			extra:  [uw as f32 / dims[0] as f32, uh as f32 / dims[1] as f32, mask_base, mask_n],
		};
		self.push_comp(parent, comp, Pipe::Comp(layer.blend), out);
		// A see-through layer's raster is produced among the parent's
		// segments, after any pending backdrop batch.
		if through
			&& let Some(batch) = parent.batch.as_mut()
			&& let Some(bounds) = parent.pending
		{
			batch.late.push(bounds);
		}
		parent.pending = None;
		// The parent sees the layer's own items through the composite (so a
		// change inside damages and invalidates only around that item): each
		// spread by the filters and minification, clipped to the raster.
		// Filters can change the pixels without changing the raster extent
		// (brightness, shadow color/direction, ...). Include them here too,
		// not just in the raster cache key, so parents redraw those pixels.
		let placed = hash_of(&(((rect.map(|v| v as f32), anchor), [scale, fx, fy, factor]), m));
		let how = mix(placed, composite_look(layer, &sh.images));
		let spread = margin + factor / scale;
		let clip = parent.clip_hash();
		if parent.depth >= self.surfaces.items.len() {
			return;
		}
		// A slotted layer composited at the top level: a replay patches its
		// opacity ([`Replay`]).
		let site = top && parent.depth == 0 && !through && layer.slot.is_some();
		let first = self.surfaces.items[parent.depth].len();
		let inside = self.replay.hashes.len();
		// Alpha-biased filters and destination-in affect transparent pixels
		// too. Track the full output even when there are no child draw items.
		let keyed = destination_in
			|| layer
				.filters
				.iter()
				.any(|f| matches!(f, Filter::ColorMatrix(rows) if rows[3][4] > 0.0));
		if keyed {
			let bounds = project_bounds(&m, &src).unwrap_or(parent.bounds);
			self.surfaces.items[parent.depth].push((bounds, mix(key, mix(how, clip))));
		}
		// Planned items are relative to `base`; cached ones relative to the
		// texel its anchor fell in.
		let (items, child_items, [dx, dy]) = match items_at {
			// The layer's chain depth is past its parent's.
			Some(depth) if depth > parent.depth => {
				let Ok([items, child]) = self.surfaces.items.get_disjoint_mut([parent.depth, depth])
				else {
					return;
				};
				(items, &*child, base)
			},
			Some(_) => return,
			None => match self.caches.cache.get(&key) {
				Some(e) => (&mut self.surfaces.items[parent.depth], &e.items, lift),
				None => return,
			},
		};
		for (b, h) in child_items {
			let local = b.translate(dx, dy).outset(spread);
			let local = filter_target
				.map_or(local, |target| local.union(&target))
				.intersect(&src);
			if local.is_empty() {
				continue;
			}
			let bounds = project_bounds(&m, &local).unwrap_or(parent.bounds);
			items.push((bounds, mix(mix(*h, how), clip)));
			if site {
				self.replay.hashes.push(*h);
			}
		}
		if let Some(slot) = layer.slot.filter(|_| site) {
			let end = self.surfaces.items[parent.depth].len();
			self.replay.sites.push(SlotSite {
				slot,
				cmd: at,
				comp: comp_at,
				transform: layer.transform,
				opacity,
				placed,
				clip,
				key: keyed.then_some(key),
				items: first..end,
				hashes: inside..self.replay.hashes.len(),
			});
		}
	}

	/// Moves a fresh target into the layer cache under `key` (returning any
	/// previous entry's target to the pool).
	pub(super) fn insert_cache(
		&mut self,
		sh: &Shared,
		device: &gpu::Device,
		key: u64,
		rect: [i64; 4],
		scale: f32,
		offset: [f32; 2],
		factor: f32,
		ext: [u32; 2],
	) {
		let target = self.take_target(sh, device, ext[0], ext[1]);
		let frame = sh.frame;
		let entry = CacheEntry {
			target,
			rect,
			scale,
			offset,
			factor,
			ext,
			created: frame,
			used: frame,
			ordered: self.surfaces.hold == 0,
			complete: true,
			items: Vec::new(),
			nested: Vec::new(),
			content: 0,
		};
		if let Some(old) = self.caches.cache.insert(key, entry) {
			self.give_back(old.target, frame);
		}
	}

	/// Marks the cache entry `key` and every entry its raster was drawn from
	/// used this frame, so a reused raster keeps its nested layers' rasters
	/// for when it is redrawn.
	pub(super) fn keep(&mut self, sh: &Shared, key: u64) {
		let frame = sh.frame;
		let mut stack = vec![key];
		while let Some(k) = stack.pop() {
			if let Some(e) = self.caches.cache.get_mut(&k)
				&& e.used != frame
			{
				e.used = frame;
				stack.extend_from_slice(&e.nested);
			}
		}
	}

	/// Composites the canvas of `fragment` (planned before this canvas, with
	/// the newest version referenced this frame) with its local
	/// `[0, 0, size]` mapped onto `rect`, like a layer raster: snapped onto
	/// the surface's pixel grid when drawn 1:1, minified (and kept in the
	/// layer cache while the canvas is unchanged) when drawn smaller. The
	/// surface records one item per damage tile of the canvas, so while the
	/// reference stays put only the tiles the canvas redrew damage it. A
	/// reference that cannot show, to the canvas being planned or to one
	/// that drew nothing ([`Published::blank`]) draws nothing.
	/// `top` when the reference is in the root surface's walk (outside every
	/// layer): composited 1:1 there, a replay patches its items ([`Replay`]).
	pub(super) fn plan_fragment(
		&mut self,
		cx: &Cx<'_>,
		sh: &Shared,
		surf: &mut Surf,
		rect: Rect,
		fragment: &Fragment,
		top: bool,
	) {
		// Neither depends on what the canvas shows.
		if cx.me == Some(fragment.id) || !fragment_shows(&rect, &surf.visible()) {
			return;
		}
		let Some(f) = cx.frags.get(fragment.id).filter(|f| !f.blank) else {
			self.replay.forget();
			return;
		};
		let [w, h] = f.size;
		let (sx, sy) = (rect.w / w, rect.h / h);
		if f.scale <= 0.0 || !(sx.is_finite() && sy.is_finite() && sx != 0.0 && sy != 0.0) {
			self.replay.forget();
			return;
		}
		// The canvas holds a window of the fragment, `px` texels from `at`
		// (whole tiles: its texel grid is the fragment's).
		let (rs, px) = (f.scale, f.px);
		let origin = f.at.map(|t| t as f32 / rs);
		let src = Rect::new(origin[0], origin[1], px[0] as f32 / rs, px[1] as f32 / rs);
		let placed = Mat4::from_translation(Vec3::new(rect.x, rect.y, 0.0))
			* Mat4::from_scale(Vec3::new(sx, sy, 1.0));
		let m = snap_transform(&placed, [0.0; 2], rs, surf);
		let factor = minify_factor(rs / (surf.scale * transform_scale(&m, &src)));
		let canvas = Tex::Fragment(fragment.id);
		let frame = sh.frame;
		let key = mix(mix(fragment.id.get(), f.generation), hash_of(&(factor, rs)));
		let (out, [uw, uh]) = if factor <= 1.0 {
			(canvas, px)
		} else if let Some(e) = self
			.caches
			.cache
			.get(&key)
			.filter(|e| (e.created < frame || e.ordered) && e.factor == factor)
		{
			let ext = e.ext;
			self.keep(sh, key);
			(Tex::Cache(key), ext)
		} else {
			let device = cx.device;
			let mut ops = Vec::new();
			let (small, ext) = self.minify(sh, device, canvas, px, factor, &mut ops, true);
			// A key already sampled this frame keeps its raster (see
			// `plan_layer`).
			let out = if self.caches.cache.get(&key).is_none_or(|e| e.used < frame) {
				let [x, y] = f.at.map(i64::from);
				let texels = [x, y, i64::from(px[0]), i64::from(px[1])];
				self.insert_cache(sh, device, key, texels, rs, [0.0; 2], factor, ext);
				if !retarget_last(&mut ops, small, Tex::Cache(key)) {
					ops.push(Op::Copy { src: small, dst: Tex::Cache(key), extent: ext });
				}
				self.release(small);
				Tex::Cache(key)
			} else {
				small
			};
			self.bufs.ops.extend(ops);
			(out, ext)
		};
		if out == Tex::Cache(key)
			&& let Some(nested) = self.surfaces.nested.get_mut(surf.depth)
		{
			nested.push(key);
		}
		// The canvas's frame target is a bucket holding `px`.
		let dims = if out == canvas {
			f.dims
		} else {
			self.dims_of(out)
		};
		let used = Rect::new(origin[0], origin[1], uw as f32 * factor / rs, uh as f32 * factor / rs);
		let comp = Comp {
			m:      m.to_cols_array(),
			quad:   r4(&src.outset(1.5 / rs)),
			src:    r4(&used),
			shape:  [0.0; 4],
			sr0:    [0.0; 4],
			sr1:    [0.0; 4],
			mask:   [0.0; 4],
			params: [1.0, 0.0, surf.clip_f(), 0.0],
			extra:  [uw as f32 / dims[0] as f32, uh as f32 / dims[1] as f32, 0.0, 0.0],
		};
		self.push_comp(surf, comp, Pipe::Comp(BlendMode::Normal), out);
		surf.pending = None;
		let direct = top && surf.depth == 0 && out == canvas;
		if !direct {
			self.replay.forget();
		}
		let Some(items) = self.surfaces.items.get_mut(surf.depth) else {
			return;
		};
		let first = items.len();
		let tiles = self.replay.tiles.len();
		// Where it lands relative to the surface's anchor, how it is sampled
		// and clipped: a change of any redraws the whole reference.
		let anchored = Mat4::from_translation(Vec3::new(-surf.anchor[0], -surf.anchor[1], 0.0)) * m;
		let how = mix(hash_of(&(anchored, ((rs, factor), f.size))), surf.clip_hash());
		let tile = crate::damage::TILE;
		let nx = px[0].div_ceil(tile).max(1);
		let spread = factor / rs;
		// The canvas tiles a replay patches the items of ([`Replay`]).
		let used_tiles = &mut self.replay.tiles;
		if f.tiles.len() <= 4 {
			// A handful of axis-aligned rects cost less than a cache lookup.
			let layout = (tile as f32 / rs, spread, nx);
			for (i, &hash) in f.tiles.iter().enumerate() {
				if let Some(bounds) = project_fragment_tile(&m, origin, src, surf.bounds, layout, i) {
					items.push((bounds, mix(hash, how)));
					if direct {
						used_tiles.push(i as u32);
					}
				}
			}
		} else {
			for (i, bounds, hash) in self.damage.fragment_tiles.items(
				frame,
				&m,
				origin,
				src,
				surf.bounds,
				(rs, spread, nx),
				&f.tiles,
			) {
				items.push((bounds, mix(hash, how)));
				if direct {
					used_tiles.push(i as u32);
				}
			}
		}
		if direct {
			let end = self.surfaces.items[0].len();
			self.replay.uses.push(FragUse {
				id: fragment.id,
				items: first..end,
				tiles: tiles..self.replay.tiles.len(),
				how,
				seen: Composited::of(f),
			});
		}
	}

	/// Plans `layer` without a raster of its own when its only content is one
	/// fragment reference drawn 1:1 and its only effects are opacity, a mask
	/// and spatial filters confined to an area ([`crate::Spatial::area`]): the
	/// fragment's canvas composites straight into `parent` under the layer's
	/// mask down to the blurred band, and only the band gets a raster,
	/// filtered from the canvas with the blurs' reach above it and kept
	/// while the canvas tiles it reads are unchanged. So a change elsewhere
	/// in the fragment redraws its canvas tile and nothing more, and the
	/// parent records the canvas per damage tile as [`Self::plan_fragment`]
	/// does. False, with nothing planned, for any other layer, or a fragment
	/// drawn smaller than its canvas or not yet drawn. `to_parent` maps the
	/// layer's px into the parent's.
	pub(super) fn plan_fragment_layer(
		&mut self,
		cx: &Cx<'_>,
		sh: &Shared,
		cursor: &mut usize,
		parent: &mut Surf,
		layer: &Layer,
		to_parent: &Mat4,
	) -> bool {
		let at = *cursor - 1;
		let (Some(&end), Some(Cmd::Fragment { rect, fragment })) =
			(self.damage.hashes.end.get(at), cx.scene.cmds.get(at + 1))
		else {
			return false;
		};
		let plain = end == at + 3
			&& layer.backdrop.is_empty()
			&& layer.shape.is_none()
			&& layer.clip.is_none()
			&& layer.blend == BlendMode::Normal
			&& layer.opacity.is_finite()
			&& layer.filters.iter().all(
				|f| matches!(f, Filter::Custom { kind, params, .. } if kind.area(params).is_some()),
			);
		if !plain || cx.me == Some(fragment.id) {
			return false;
		}
		let Some(f) = cx.frags.get(fragment.id) else {
			return false;
		};
		let (rs, px) = (f.scale, f.px);
		if rs <= 0.0 || (rect.w - f.size[0]).abs() > 1e-3 || (rect.h - f.size[1]).abs() > 1e-3 {
			return false;
		}
		// Canvas-local px: the layer's local px less the reference's origin;
		// the canvas holds its window from `origin`.
		let origin = f.at.map(|t| t as f32 / rs);
		let src = Rect::new(origin[0], origin[1], px[0] as f32 / rs, px[1] as f32 / rs);
		let placed = *to_parent * Mat4::from_translation(Vec3::new(rect.x, rect.y, 0.0));
		let m = snap_transform(&placed, [0.0; 2], rs, parent);
		if minify_factor(rs / (parent.scale * transform_scale(&m, &src))) > 1.0 {
			return false;
		}
		*cursor = end;
		let opacity = layer.opacity.clamp(0.0, 1.0);
		let shown = project_bounds(&m, &src).is_some_and(|b| fragment_shows(&b, &parent.visible()));
		if opacity <= 0.0 || !shown {
			return true;
		}
		let to_canvas = |r: &Rect| r.translate(-rect.x, -rect.y);
		// The blurred band, from its first row to the canvas's bottom and on
		// whole texels, so the canvas above it and the band's raster meet on
		// the texel grid.
		let band = layer
			.filters
			.iter()
			.filter_map(|f| match f {
				Filter::Custom { kind, params, .. } => kind.area(params).map(|area| to_canvas(&area)),
				_ => None,
			})
			.reduce(|a, b| a.union(&b))
			.map(|area| area.intersect(&src))
			.filter(|area| !area.is_empty())
			.map(|area| {
				let top = (area.y * rs).floor() / rs;
				Rect::new(src.x, top, src.w, src.bottom() - top)
			});
		let (mask_kind, mask_geo, mask_base, mask_n) =
			self.push_mask(layer.mask.as_ref(), [layer.bounds.x - rect.x, layer.bounds.y - rect.y]);
		let comp = |quad: Rect, src: Rect, extra: [f32; 2], clip: f32| Comp {
			m:      m.to_cols_array(),
			quad:   r4(&quad),
			src:    r4(&src),
			shape:  [0.0; 4],
			sr0:    [0.0; 4],
			sr1:    [0.0; 4],
			mask:   mask_geo,
			params: [opacity, 0.0, clip, mask_kind],
			extra:  [extra[0], extra[1], mask_base, mask_n],
		};
		// Quads reach past the canvas's edges for their anti-aliasing, but
		// the canvas and the band meet exactly at the band's top.
		let pad = 1.5 / rs;
		let split = band.map_or_else(|| src.bottom() + pad, |b| b.y);
		let top = Rect::new(src.x - pad, src.y - pad, src.w + 2.0 * pad, split - src.y + pad);
		let canvas = Tex::Fragment(fragment.id);
		if top.h > 0.0 {
			// The canvas's frame target is a bucket holding `px`.
			let ratio = [px[0] as f32 / f.dims[0] as f32, px[1] as f32 / f.dims[1] as f32];
			let c = comp(top, src, ratio, parent.clip_f());
			self.push_comp(parent, c, Pipe::Comp(BlendMode::Normal), canvas);
		}
		let banded = band.map(|band| {
			let b = self.band_raster(cx, sh, layer, rect, (fragment.id, f), band);
			let dims = self.dims_of(b.tex);
			let ext = [b.read.w * rs, b.read.h * rs];
			let quad = Rect::new(band.x - pad, band.y, band.w + 2.0 * pad, band.h + pad);
			let extra = [ext[0] / dims[0] as f32, ext[1] / dims[1] as f32];
			let c = comp(quad, b.read, extra, parent.clip_f());
			self.push_comp(parent, c, Pipe::Comp(BlendMode::Normal), b.tex);
			if b.tex == Tex::Cache(b.key)
				&& let Some(nested) = self.surfaces.nested.get_mut(parent.depth)
			{
				nested.push(b.key);
			}
			(band, b.shows)
		});
		parent.pending = None;
		let Some(items) = self.surfaces.items.get_mut(parent.depth) else {
			return true;
		};
		// As `plan_fragment`: one item per canvas tile above the band, and the
		// band as one, each under where and how the whole composites.
		let anchored =
			Mat4::from_translation(Vec3::new(-parent.anchor[0], -parent.anchor[1], 0.0)) * m;
		let how = mix(
			hash_of(&(anchored, (rs, f.size))),
			mix(composite_params(layer, &sh.images), parent.clip_hash()),
		);
		let above = Rect::new(src.x, src.y, src.w, split.min(src.bottom()) - src.y);
		let tile = crate::damage::TILE;
		let nx = px[0].div_ceil(tile).max(1);
		let t = tile as f32 / rs;
		for (i, hash) in f.tiles.iter().enumerate() {
			let (tx, ty) = ((i as u32 % nx) as f32, (i as u32 / nx) as f32);
			let local = Rect::new(origin[0] + tx * t, origin[1] + ty * t, t, t).intersect(&above);
			if !local.is_empty() {
				items.push((project_bounds(&m, &local).unwrap_or(parent.bounds), mix(*hash, how)));
			}
		}
		if let Some((band, shows)) = banded {
			items.push((project_bounds(&m, &band).unwrap_or(parent.bounds), mix(shows, how)));
		}
		true
	}

	/// The raster of `band` (canvas-local px, on whole texels) of fragment
	/// `id`'s canvas `f`, referenced at `rect` in `layer`, put through the
	/// layer's filters: read from the canvas with the filters' reach around
	/// it. Cached under where it lies and the filters, it is reused while the
	/// canvas tiles it reads are unchanged and filtered again into the same
	/// target when they change, so a band refreshed every frame allocates
	/// nothing.
	pub(super) fn band_raster(
		&mut self,
		cx: &Cx<'_>,
		sh: &Shared,
		layer: &Layer,
		rect: &Rect,
		(id, f): (FragmentId, &Published),
		band: Rect,
	) -> BandRaster {
		let (rs, px) = (f.scale, f.px);
		let reach = filter_margin(&layer.filters);
		let texel = |v: f32, up: bool| {
			let t = v * rs;
			(if up { t.ceil() } else { t.floor() }) as i64
		};
		// Texels of the fragment's full raster, within the canvas's window
		// (`px` of them from `at`).
		let [ax, ay] = f.at.map(i64::from);
		let read = band.outset(reach);
		let x0 = texel(read.x, false).max(ax);
		let y0 = texel(read.y, false).max(ay);
		let x1 = texel(read.right(), true).min(ax + i64::from(px[0]));
		let y1 = texel(read.bottom(), true).min(ay + i64::from(px[1]));
		let ext = [(x1 - x0).max(1) as u32, (y1 - y0).max(1) as u32];
		let origin = [x0 as f32 / rs, y0 as f32 / rs];
		let read = Rect::new(origin[0], origin[1], ext[0] as f32 / rs, ext[1] as f32 / rs);
		// The band's identity: the canvas, the texels it covers and the
		// filters; and what it shows: the canvas tiles it reads.
		let mut h = stencil_hash::hasher();
		h.write_u64(id.get());
		for v in [x0, y0, x1, y1] {
			h.write_i64(v);
		}
		h.write_u64(filters_hash(&layer.filters, &sh.images));
		[layer.bounds.x - rect.x, layer.bounds.y - rect.y, rs].feed(&mut h);
		let key = h.finish();
		let tile = i64::from(crate::damage::TILE);
		let nx = i64::from(px[0].div_ceil(crate::damage::TILE).max(1));
		let mut h = stencil_hash::hasher();
		for ty in (y0 - ay).div_euclid(tile)..=(y1 - 1 - ay).div_euclid(tile) {
			for tx in (x0 - ax).div_euclid(tile)..=(x1 - 1 - ax).div_euclid(tile) {
				let i = usize::try_from(ty * nx + tx).unwrap_or(usize::MAX);
				h.write_u64(f.tiles.get(i).copied().unwrap_or(0));
			}
		}
		// Never 0, which marks other rasters.
		let content = h.finish() | 1;
		let frame = sh.frame;
		let entry = self.caches.cache.get(&key);
		if entry.is_some_and(|e| {
			e.content == content && e.ext == ext && e.complete && (e.created < frame || e.ordered)
		}) {
			self.keep(sh, key);
			return BandRaster { tex: Tex::Cache(key), read, key, shows: content };
		}
		// A target this frame has not sampled yet takes the new pixels.
		let refill =
			entry.is_some_and(|e| e.used < frame && e.target.w >= ext[0] && e.target.h >= ext[1]);
		let device = cx.device;
		let mut ops = Vec::new();
		let map = layer.bounds.translate(-rect.x, -rect.y);
		let mut space = DispSpace::identity(map, origin);
		// The first filter pass reads the band's texels straight from the
		// canvas (every filter here has an area and reads crops in place,
		// see `plan_fragment_layer`), so no copy of them is made first.
		space.src_at = [(x0 - ax) as f32, (y0 - ay) as f32];
		let canvas = Tex::Fragment(id);
		let mut filtered = self.apply_filters(
			device,
			sh,
			rs,
			canvas,
			ext,
			&layer.filters,
			false,
			&space,
			&mut ops,
			true,
		);
		if filtered == canvas {
			// No filter ran (masks not uploaded): the band is the canvas's
			// texels, copied out.
			let target = Tex::Pool(self.acquire(sh, device, ext[0], ext[1]));
			let mut surf =
				self.new_surf(sh, target, origin, ext, rs, [0.0; 4], self.surfaces.chain.len());
			let copy = Comp {
				m:      Mat4::IDENTITY.to_cols_array(),
				quad:   r4(&read),
				src:    [ax as f32 / rs, ay as f32 / rs, px[0] as f32 / rs, px[1] as f32 / rs],
				shape:  [0.0; 4],
				sr0:    [0.0; 4],
				sr1:    [0.0; 4],
				mask:   [0.0; 4],
				params: [1.0, 0.0, surf.clip_f(), 0.0],
				extra:  [px[0] as f32 / f.dims[0] as f32, px[1] as f32 / f.dims[1] as f32, 0.0, 0.0],
			};
			self.push_comp(&mut surf, copy, Pipe::Comp(BlendMode::Normal), canvas);
			self.emit(surf);
			filtered = target;
		}
		let texels = [x0, y0, i64::from(ext[0]), i64::from(ext[1])];
		let ordered = self.surfaces.hold == 0;
		let cached = if refill {
			true
		} else if self.caches.cache.get(&key).is_none_or(|e| e.used < frame) {
			self.insert_cache(sh, device, key, texels, rs, [0.0; 2], 1.0, ext);
			true
		} else {
			false
		};
		let out = if cached {
			if !retarget_last(&mut ops, filtered, Tex::Cache(key)) {
				ops.push(Op::Copy { src: filtered, dst: Tex::Cache(key), extent: ext });
			}
			self.release(filtered);
			if let Some(e) = self.caches.cache.get_mut(&key) {
				e.rect = texels;
				e.ext = ext;
				e.created = frame;
				e.used = frame;
				e.ordered = ordered;
				e.complete = true;
				e.content = content;
			}
			Tex::Cache(key)
		} else {
			filtered
		};
		self.bufs.ops.extend(ops);
		BandRaster { tex: out, read, key, shows: content }
	}

	/// The backdrop root's chain index and, per surface from it up to the top
	/// of the chain, the map from that surface's px to the top surface's px.
	pub(super) fn chain_maps(&self) -> (usize, Vec<Mat4>) {
		let n = self.surfaces.chain.len() - 1;
		let mut root = n;
		while root > 0 && self.surfaces.chain[root].see_through {
			root -= 1;
		}
		let mut maps = vec![Mat4::IDENTITY; n - root + 1];
		for i in (root..n).rev() {
			maps[i - root] = maps[i + 1 - root] * self.surfaces.chain[i + 1].to_parent.inverse();
		}
		(root, maps)
	}
}
