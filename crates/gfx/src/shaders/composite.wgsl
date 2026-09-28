// Layer and backdrop compositing under a 4x4 transform. Appended to common.wgsl.

struct COut {
	@builtin(position) pos: vec4f,
	@location(0) local: vec2f,
	@location(1) @interpolate(flat) idx: u32,
};

@vertex
fn vs_comp(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> COut {
	let c = comps[i];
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
	return o;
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
	} else {
		t = length((lp - c.mask.xy) / max(c.mask.zw, vec2f(1e-6)));
	}
	let base = u32(c.extra.z);
	let n = u32(c.extra.w);
	if n == 0u {
		return 1.0;
	}
	if t <= data[base].x {
		return data[base].y;
	}
	for (var i = 1u; i < n; i++) {
		let s1 = data[base + i];
		if t <= s1.x {
			let s0 = data[base + i - 1u];
			let f = select(1.0, (t - s0.x) / (s1.x - s0.x), s1.x > s0.x);
			return mix(s0.y, s1.y, clamp(f, 0.0, 1.0));
		}
	}
	return data[base + n - 1u].y;
}

@fragment
fn fs_comp(in: COut) -> @location(0) vec4f {
	let c = comps[in.idx];
	let lp = in.local;
	// Local px per device px, for anti-aliasing edges under any transform.
	let px = max(max(length(dpdx(lp)), length(dpdy(lp))), 1e-6);
	var color: vec4f;
	var cov = 1.0;
	if c.params.y < 0.5 {
		let uv = (lp - c.src.xy) / c.src.zw * c.extra.xy;
		color = textureSampleLevel(tex, lin, uv, 0.0);
		let e = vec4f(c.src.xy, c.src.zw);
		cov = clamp(0.5 - rrect_sd(lp, e, vec4f(0.0), vec4f(0.0)) / px, 0.0, 1.0);
	} else {
		let uv = (in.pos.xy - c.src.xy) / c.src.zw * c.extra.xy;
		color = textureSampleLevel(tex, lin, uv, 0.0);
	}
	if c.shape.z > 0.0 {
		cov *= clamp(0.5 - rrect_sd(lp, c.shape, c.sr0, c.sr1) / px, 0.0, 1.0);
	}
	if c.params.z >= 0.0 {
		let pp = g.origin + in.pos.xy / g.scale;
		cov *= clip_cov(u32(c.params.z), pp);
	}
	return color * (c.params.x * cov * mask_alpha(c, lp));
}
