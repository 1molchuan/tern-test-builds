// Layer and backdrop compositing under a 4x4 transform. Appended to common.wgsl.

struct COut {
	@builtin(position) pos: vec4f,
	@location(0) local: vec2f,
	@location(1) @interpolate(flat) idx: u32,
	// `local` again for edge coverage (per sample under MSAA; textures are
	// read at the pixel center `local`).
	@location(2) @interpolate(perspective, SAMPLING) edge: vec2f,
	// Device px from the target's top-left (where clips are evaluated) times
	// w, then w: the quotient is interpolated linearly in screen space without
	// `linear` interpolation, which GLSL ES (the GL backend) lacks.
	@location(3) @interpolate(perspective, SAMPLING) dev: vec3f,
};

fn comp_vertex(c: Comp, v: u32, i: u32) -> COut {
	let corner = vec2f(f32(v & 1u), f32(v >> 1u));
	let lp = c.quad.xy + corner * c.quad.zw;
	let h = c.m * vec4f(lp, 0.0, 1.0);
	// Clip-space position scaled by w so the rasterizer's divide yields the
	// projected point and varyings stay perspective-correct.
	let d = (h.xy - g.origin * h.w) * g.scale;
	var o: COut;
	o.pos = vec4f(d.x / g.size.x * 2.0 - h.w, h.w - d.y / g.size.y * 2.0, 0.0, h.w);
	o.local = lp;
	o.idx = i;
	o.edge = lp;
	o.dev = vec3f(d, h.w);
	return o;
}

@vertex
fn vs_comp(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> COut {
	return comp_vertex(comps[i], v, i);
}

// Instance metadata read once per vertex and passed flat, rather than a
// storage-buffer struct fetched in every fragment of a viewport-sized
// composite.
struct FlatCompOut {
	@builtin(position) pos: vec4f,
	@location(0) local: vec2f,
	@location(1) @interpolate(perspective, SAMPLING) edge: vec2f,
	@location(2) @interpolate(perspective, SAMPLING) dev: vec3f,
	@location(3) @interpolate(flat) src: vec4f,
	@location(4) @interpolate(flat) shape: vec4f,
	@location(5) @interpolate(flat) sr0: vec4f,
	@location(6) @interpolate(flat) sr1: vec4f,
	@location(7) @interpolate(flat) mask: vec4f,
	@location(8) @interpolate(flat) params: vec4f,
	@location(9) @interpolate(flat) extra: vec4f,
};

@vertex
fn vs_comp_flat(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FlatCompOut {
	let c = comps[i];
	let base = comp_vertex(c, v, i);
	return FlatCompOut(base.pos, base.local, base.edge, base.dev,
		c.src, c.shape, c.sr0, c.sr1, c.mask, c.params, c.extra);
}

fn mask_alpha(c: Comp, lp: vec2f) -> f32 {
	let kind = c.params.w;
	if kind < 0.5 {
		return 1.0;
	}
	var t: f32;
	if kind < 1.5 {
		let d = c.mask.zw - c.mask.xy;
		let l2 = dot(d, d);
		t = select(0.0, dot(lp - c.mask.xy, d) / l2, l2 > 0.0);
	} else if kind < 2.5 {
		t = length((lp - c.mask.xy) / max(c.mask.zw, vec2f(1e-6)));
	} else {
		t = conic_offset(lp, c.mask.xy, c.mask.z);
	}
	// Stop rows: offset, alpha, repeating flag.
	let base = u32(c.extra.z);
	let n = u32(c.extra.w);
	if n == 0u {
		return 1.0;
	}
	let first = data[base].x;
	let last = data[base + n - 1u].x;
	if data[base].z > 0.5 && last > first {
		let span = last - first;
		t = first + fract((t - first) / span) * span;
	}
	if t <= data[base].x {
		return data[base].y;
	}
	let i = stop_search(base, 1u, n, t, false);
	if i >= n {
		return data[base + n - 1u].y;
	}
	let s0 = data[base + i - 1u];
	let s1 = data[base + i];
	let f = select(1.0, (t - s0.x) / (s1.x - s0.x), s1.x > s0.x);
	return mix(s0.y, s1.y, clamp(f, 0.0, 1.0));
}

fn shade_comp(in: COut, c: Comp) -> vec4f {
	let lp = in.local;
	let ep = in.edge;
	// Local px per device px, for anti-aliasing edges under any transform.
	let px = max(max(length(dpdx(lp)), length(dpdy(lp))), 1e-6);
	// 0 layer, 1 backdrop, 2 destination-in mask, 3 backdrop punch.
	let mode = u32(c.params.y + 0.5);
	var color: vec4f;
	var cov = 1.0;
	if mode == 0u || mode == 2u {
		let uv = (lp - c.src.xy) / c.src.zw * c.extra.xy;
		color = textureSampleLevel(tex, lin, uv, 0.0);
		let e = vec4f(c.src.xy, c.src.zw);
		cov = edge_cov(rrect_sd(ep, e, vec4f(0.0), vec4f(0.0)) / px);
	} else {
		let uv = (in.pos.xy - c.src.xy) / c.src.zw * c.extra.xy;
		color = textureSampleLevel(tex, lin, uv, 0.0);
	}
	// Destination-in must act on transparent mask pixels, but outside the
	// group's raster footprint or the parent's clip its neutral factor is
	// one, not zero. The raster footprint includes fractional geometry-edge
	// texels; reusing geometric bounds here would leave unmasked fringes.
	// Source edge coverage and composite coverage are distinct.
	let source_cov = cov;
	if mode == 2u {
		cov = 1.0;
	}
	if SHAPE_CLIPS && c.shape.z < 0.0 {
		cov *= edge_cov(shape_sample(u32(c.sr0.x), ep).z / px);
		if c.sr0.y >= 0.0 {
			cov *= clip_cov_at_scale(u32(c.sr0.y), ep, 1.0 / px);
		}
	} else if c.shape.z > 0.0 {
		cov *= edge_cov(rrect_sd(ep, c.shape, c.sr0, c.sr1) / px);
	}
	if c.params.z >= 0.0 {
		cov *= clip_cov(u32(c.params.z), g.origin + in.dev.xy / in.dev.z / g.scale);
	}
	if mode == 2u {
		let alpha = color.a * source_cov * c.params.x * mask_alpha(c, lp);
		return vec4f(0.0, 0.0, 0.0, mix(1.0, alpha, cov));
	}
	let k = c.params.x * cov * mask_alpha(c, lp);
	if mode == 3u {
		// Destination-out before the backdrop's mode-1 composite F·k over
		// the destination D, so the pair leaves F·k + D·(1 - k): the
		// filtered backdrop replaces the unfiltered one under the shape
		// instead of lying over it. Removing p of D makes D's remaining
		// share (1 - p)(1 - k·Fa) equal 1 - k. Zero over an opaque result
		// (Fa = 1), which keeps that case exactly the plain composite.
		let d = 1.0 - k * color.a;
		let p = select(0.0, clamp(k * (1.0 - color.a) / d, 0.0, 1.0), d > 1e-5);
		return vec4f(0.0, 0.0, 0.0, p);
	}
	return color * k;
}

@fragment
fn fs_comp(in: COut) -> @location(0) vec4f {
	return shade_comp(in, comps[in.idx]);
}

@fragment
fn fs_comp_flat(in: FlatCompOut) -> @location(0) vec4f {
	var c: Comp;
	c.src = in.src;
	c.shape = in.shape;
	c.sr0 = in.sr0;
	c.sr1 = in.sr1;
	c.mask = in.mask;
	c.params = in.params;
	c.extra = in.extra;
	return shade_comp(COut(in.pos, in.local, 0u, in.edge, in.dev), c);
}

@fragment
fn fs_comp_blit(in: FlatCompOut) -> @location(0) vec4f {
	let uv = (in.local - in.src.xy) / in.src.zw * in.extra.xy;
	return textureSampleLevel(tex, lin, uv, 0.0) * in.params.x;
}
