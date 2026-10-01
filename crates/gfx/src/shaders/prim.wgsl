// Instanced uber-shader for every 2D primitive. Appended to common.wgsl.

struct VOut {
	@builtin(position) pos: vec4f,
	@location(0) @interpolate(perspective, SAMPLING) p: vec2f,
	@location(1) @interpolate(flat) idx: u32,
};

@vertex
fn vs_prim(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> VOut {
	let pr = prims[i];
	let corner = vec2f(f32(v & 1u), f32(v >> 1u));
	let p = pr.quad.xy + corner * pr.quad.zw;
	var o: VOut;
	o.pos = vec4f(to_ndc(p), 0.0, 1.0);
	o.p = p;
	o.idx = i;
	return o;
}

fn paint(pr: Prim, p: vec2f, fp: vec2f) -> vec4f {
	if pr.paint == NONE {
		return pr.color;
	}
	return gradient(pr.paint, p, fp);
}

// Quarter-ellipse arc length (Ramanujan), 0 when either radius is.
fn quarter_arc(r: vec2f) -> f32 {
	if r.x <= 0.0 || r.y <= 0.0 {
		return 0.0;
	}
	return 0.78539816 * (3.0 * (r.x + r.y) - sqrt((3.0 * r.x + r.y) * (r.x + 3.0 * r.y)));
}

// Position of p along the border's centerline: (side t r b l, arc length s
// from the side's start, side length). Each side runs clockwise from the
// middle of its leading corner arc to the middle of its trailing one, so
// every corner sits on a pattern boundary shared by its two sides.
fn border_perimeter(p: vec2f, rect: vec4f, r0: vec4f, r1: vec4f, w: vec4f) -> vec3f {
	let c0 = rect.xy + vec2f(w.w, w.x) * 0.5;
	let c1 = rect.xy + rect.zw - vec2f(w.y, w.z) * 0.5;
	// Centerline radii per corner tl tr br bl.
	var r = array<vec2f, 4>(
		max(r0.xy - vec2f(w.w, w.x) * 0.5, vec2f(0.0)),
		max(r0.zw - vec2f(w.y, w.x) * 0.5, vec2f(0.0)),
		max(r1.xy - vec2f(w.y, w.z) * 0.5, vec2f(0.0)),
		max(r1.zw - vec2f(w.w, w.z) * 0.5, vec2f(0.0)),
	);
	for (var k = 0u; k < 4u; k++) {
		if r[k].x <= 0.0 || r[k].y <= 0.0 {
			r[k] = vec2f(0.0);
		}
	}
	var arc = array<f32, 4>(quarter_arc(r[0]), quarter_arc(r[1]), quarter_arc(r[2]), quarter_arc(r[3]));
	let straight = vec4f(
		c1.x - r[1].x - c0.x - r[0].x,
		c1.y - r[2].y - c0.y - r[1].y,
		c1.x - r[2].x - c0.x - r[3].x,
		c1.y - r[3].y - c0.y - r[0].y,
	);
	var len = array<f32, 4>(
		max(arc[0] * 0.5 + straight.x + arc[1] * 0.5, 0.0),
		max(arc[1] * 0.5 + straight.y + arc[2] * 0.5, 0.0),
		max(arc[2] * 0.5 + straight.z + arc[3] * 0.5, 0.0),
		max(arc[3] * 0.5 + straight.w + arc[0] * 0.5, 0.0),
	);
	var ws = array<f32, 4>(w.x, w.y, w.z, w.w);
	// Outward normals of sides t r b l.
	var n = array<vec2f, 4>(vec2f(0.0, -1.0), vec2f(1.0, 0.0), vec2f(0.0, 1.0), vec2f(-1.0, 0.0));
	var centers = array<vec2f, 4>(
		c0 + r[0],
		vec2f(c1.x - r[1].x, c0.y + r[1].y),
		c1 - r[2],
		vec2f(c0.x + r[3].x, c1.y - r[3].y),
	);
	// Corner k joins side (k + 3) % 4 (leading) to side k (trailing).
	for (var k = 0u; k < 4u; k++) {
		let e = (k + 3u) % 4u;
		let d = p - centers[k];
		let a = dot(d, n[e]);
		let b = dot(d, n[k]);
		if a <= 0.0 || b <= 0.0 {
			continue;
		}
		// Radius along n[e] is x for the left / right sides, y otherwise.
		let rk = select(r[k].yx, r[k], (k & 1u) == 0u);
		let div = select(vec2f(max(ws[e], 1e-3), max(ws[k], 1e-3)), rk, rk.x > 0.0);
		let t = atan2(b / div.y, a / div.x) * 0.63661977;
		if t < 0.5 {
			return vec3f(f32(e), len[e] - arc[k] * (0.5 - t), len[e]);
		}
		return vec3f(f32(k), arc[k] * (t - 0.5), len[k]);
	}
	// Straight part: the nearest centerline edge.
	let dist = vec4f(abs(p.y - c0.y), abs(p.x - c1.x), abs(p.y - c1.y), abs(p.x - c0.x));
	var side = 0u;
	var best = dist.x;
	for (var i = 1u; i < 4u; i++) {
		if dist[i] < best {
			best = dist[i];
			side = i;
		}
	}
	var s: f32;
	switch side {
		case 0u: { s = p.x - c0.x - r[0].x; }
		case 1u: { s = p.y - c0.y - r[1].y; }
		case 2u: { s = c1.x - r[2].x - p.x; }
		default: { s = c1.y - r[3].y - p.y; }
	}
	return vec3f(f32(side), arc[side] * 0.5 + s, len[side]);
}

// Coverage of the dashed (style 1) or dotted (style 2) pattern at p on a
// border side of width `w`, `ring` being the plain ring coverage: a whole
// number of periods per side, a dash or dot centered on each corner.
fn border_pattern(p: vec2f, pr: Prim, ring: f32) -> f32 {
	let at = border_perimeter(p, pr.rect, pr.r0, pr.r1, pr.p0);
	let side = u32(at.x);
	let style = pr.p1[side];
	if style < 0.5 {
		return ring;
	}
	let w = pr.p0[side];
	let unit = select(max(3.0 * w, 2.0), w, style > 1.5);
	let per = at.z / max(1.0, round(at.z / (2.0 * unit)));
	if per <= 0.0 {
		return ring;
	}
	let along = at.y - round(at.y / per) * per;
	if style > 1.5 {
		let across = rrect_sd(p, pr.rect, pr.r0, pr.r1) + w * 0.5;
		return edge_cov((length(vec2f(along, across)) - w * 0.5) * g.scale);
	}
	return ring * edge_cov((abs(along) - per * 0.25) * g.scale);
}

// Fill (p0 == 0), uniform ring or per-side border (p0 = widths t r b l,
// p1 = styles t r b l: 0 solid, 1 dashed, 2 dotted).
fn shade_rrect(pr: Prim, p: vec2f, fp: vec2f) -> vec4f {
	let outer = rrect_cov(p, pr.rect, pr.r0, pr.r1);
	if outer <= 0.0 {
		return vec4f(0.0);
	}
	let w = pr.p0;
	if all(w == vec4f(0.0)) {
		return paint(pr, p, fp) * outer;
	}
	let ir = vec4f(pr.rect.x + w.w, pr.rect.y + w.x, pr.rect.z - w.y - w.w, pr.rect.w - w.x - w.z);
	var inner = 0.0;
	if ir.z > 0.0 && ir.w > 0.0 {
		let i0 = max(pr.r0 - vec4f(w.w, w.x, w.y, w.x), vec4f(0.0));
		let i1 = max(pr.r1 - vec4f(w.y, w.z, w.w, w.z), vec4f(0.0));
		inner = rrect_cov(p, ir, i0, i1);
	}
	var cov = outer * (1.0 - inner);
	if cov <= 0.0 {
		return vec4f(0.0);
	}
	if any(pr.p1 != vec4f(0.0)) {
		cov = border_pattern(p, pr, cov);
		if cov <= 0.0 {
			return vec4f(0.0);
		}
	}
	if pr.extra == NONE {
		return paint(pr, p, fp) * cov;
	}
	// Side ownership: the side whose width-normalized distance is smallest;
	// equal normalized distances trace the outer->inner corner diagonal.
	let big = 1e9;
	var d = array<f32, 4>(
		select(big, (p.y - pr.rect.y) / w.x, w.x > 0.0),
		select(big, (pr.rect.x + pr.rect.z - p.x) / w.y, w.y > 0.0),
		select(big, (pr.rect.y + pr.rect.w - p.y) / w.z, w.z > 0.0),
		select(big, (p.x - pr.rect.x) / w.w, w.w > 0.0),
	);
	var ws = array<f32, 4>(w.x, w.y, w.z, w.w);
	var m1 = 0u;
	for (var i = 1u; i < 4u; i++) {
		if d[i] < d[m1] {
			m1 = i;
		}
	}
	var m2 = select(0u, 1u, m1 == 0u);
	for (var i = 0u; i < 4u; i++) {
		if i != m1 && d[i] < d[m2] {
			m2 = i;
		}
	}
	let c1 = data[pr.extra + m1];
	let c2 = data[pr.extra + m2];
	var color = c1;
	if d[m2] < big {
		let s = (d[m2] - d[m1]) * min(ws[m1], ws[m2]) * g.scale * 0.70710678;
		color = mix(c2, c1, edge_cov(-s));
	}
	return color * cov;
}

// Gaussian-blurred rounded rect: exact erf across x, 16-step erf-weighted
// quadrature down y with the corner-adjusted horizontal extent per step.
fn blurred_rrect(p: vec2f, rect: vec4f, r0: vec4f, r1: vec4f, sigma: f32) -> f32 {
	if rect.z <= 0.0 || rect.w <= 0.0 {
		return 0.0;
	}
	let top = rect.y;
	let bottom = rect.y + rect.w;
	let left = rect.x;
	let right = rect.x + rect.z;
	let lo = max(top, p.y - 3.0 * sigma);
	let hi = min(bottom, p.y + 3.0 * sigma);
	if hi <= lo {
		return 0.0;
	}
	let tl = r0.xy;
	let tr = r0.zw;
	let br = r1.xy;
	let bl = r1.zw;
	let steps = 16u;
	let dy = (hi - lo) / f32(steps);
	var prev = phi(lo - p.y, sigma);
	var sum = 0.0;
	for (var i = 0u; i < steps; i++) {
		let y1 = lo + dy * f32(i + 1u);
		let ym = y1 - 0.5 * dy;
		let next = phi(y1 - p.y, sigma);
		let wgt = next - prev;
		prev = next;
		var xl = left;
		if tl.y > 0.0 && ym < top + tl.y {
			let k = (top + tl.y - ym) / tl.y;
			xl = left + tl.x * (1.0 - sqrt(max(0.0, 1.0 - k * k)));
		} else if bl.y > 0.0 && ym > bottom - bl.y {
			let k = (ym - bottom + bl.y) / bl.y;
			xl = left + bl.x * (1.0 - sqrt(max(0.0, 1.0 - k * k)));
		}
		var xr = right;
		if tr.y > 0.0 && ym < top + tr.y {
			let k = (top + tr.y - ym) / tr.y;
			xr = right - tr.x * (1.0 - sqrt(max(0.0, 1.0 - k * k)));
		} else if br.y > 0.0 && ym > bottom - br.y {
			let k = (ym - bottom + br.y) / br.y;
			xr = right - br.x * (1.0 - sqrt(max(0.0, 1.0 - k * k)));
		}
		if xr > xl {
			sum += wgt * (phi(p.x - xl, sigma) - phi(p.x - xr, sigma));
		}
	}
	return clamp(sum, 0.0, 1.0);
}

// Outer shadows are clipped to outside the box, inset shadows to inside.
// rect/r0/r1 = shadow shape, p1 = box rect, data[extra..extra+2] = box radii,
// p0 = (sigma, inset).
fn shade_shadow(pr: Prim, p: vec2f) -> vec4f {
	let sigma = pr.p0.x;
	let inset = pr.p0.y > 0.5;
	let box_cov = rrect_cov(p, pr.p1, data[pr.extra], data[pr.extra + 1u]);
	var shape: f32;
	if sigma * g.scale < 0.1 {
		if pr.rect.z <= 0.0 || pr.rect.w <= 0.0 {
			shape = 0.0;
		} else {
			shape = rrect_cov(p, pr.rect, pr.r0, pr.r1);
		}
	} else {
		shape = blurred_rrect(p, pr.rect, pr.r0, pr.r1, sigma);
	}
	if inset {
		return pr.color * (box_cov * (1.0 - shape));
	}
	return pr.color * (shape * (1.0 - box_cov));
}

// Signed distance to the part [u0, u1] (arc length from `a`) of a line with
// unit direction `dir`; each end is round (capsule) or butt (box).
fn interval_sd(p: vec2f, a: vec2f, dir: vec2f, u0: f32, u1: f32, c0: bool, c1: bool, hw: f32) -> f32 {
	let rel = p - a;
	let u = dot(rel, dir);
	let v = abs(dot(rel, vec2f(-dir.y, dir.x)));
	let c = 0.5 * (u0 + u1);
	let hl = 0.5 * (u1 - u0);
	let qx = abs(u - c) - hl;
	let rnd = select(c1, c0, u < c);
	if rnd {
		return length(vec2f(max(qx, 0.0), v)) - hw;
	}
	let e = vec2f(qx, v - hw);
	return length(max(e, vec2f(0.0))) + min(max(e.x, e.y), 0.0);
}

// Clips a dash interval (arc length) to a segment and measures it.
fn dash_sd(
	p: vec2f,
	a: vec4f,
	dir: vec2f,
	len: f32,
	s_lo: f32,
	s_hi: f32,
	first: bool,
	last: bool,
	round_caps: bool,
	hw: f32,
) -> f32 {
	var u0 = s_lo - a.z;
	var u1 = s_hi - a.z;
	if u1 < 0.0 || u0 > len {
		return 1e9;
	}
	var c0 = round_caps;
	var c1 = round_caps;
	if u0 <= 0.0 {
		u0 = 0.0;
		c0 = !first || round_caps;
	}
	if u1 >= len {
		u1 = len;
		c1 = !last || round_caps;
	}
	return interval_sd(p, a.xy, dir, u0, u1, c0, c1, hw);
}

// One stroke tile: p0 = (half width, header index, segment list index, count).
// Header: [pts, npts, dash, ndash], [dash total, dash offset, round caps, 0].
// Points: (x, y, cumulative length, 0). Segment list: 4 indices per vec4.
fn shade_stroke(pr: Prim, p: vec2f) -> f32 {
	let hw = pr.p0.x;
	let hdr = u32(pr.p0.y);
	let list = u32(pr.p0.z);
	let count = u32(pr.p0.w);
	let h0 = data[hdr];
	let h1 = data[hdr + 1u];
	let pts = u32(h0.x);
	let npts = u32(h0.y);
	let dash = u32(h0.z);
	let ndash = u32(h0.w);
	let total = h1.x;
	let offset = h1.y;
	let round_caps = h1.z > 0.5;
	var best = 1e9;
	for (var k = 0u; k < count; k++) {
		var word = data[list + k / 4u];
		let seg = u32(word[k % 4u]);
		let a = data[pts + seg];
		let b = data[pts + seg + 1u];
		let first = seg == 0u;
		let last = seg + 2u >= npts;
		let ab = b.xy - a.xy;
		let len = length(ab);
		var dir = vec2f(1.0, 0.0);
		if len > 1e-6 {
			dir = ab / len;
		}
		if ndash == 0u {
			let c0 = !first || round_caps;
			let c1 = !last || round_caps;
			best = min(best, interval_sd(p, a.xy, dir, 0.0, len, c0, c1, hw));
			continue;
		}
		let u = clamp(dot(p - a.xy, dir), 0.0, len);
		let s = a.z + u;
		let x = s + offset;
		let local = x - floor(x / total) * total;
		var acc = 0.0;
		var j = ndash - 1u;
		for (var i = 0u; i < ndash; i++) {
			let l = data[dash + i].x;
			if local < acc + l {
				j = i;
				break;
			}
			acc += l;
		}
		let start = s - (local - acc);
		let lj = data[dash + j].x;
		if (j & 1u) == 0u {
			best = min(best, dash_sd(p, a, dir, len, start, start + lj, first, last, round_caps, hw));
		} else {
			let lp = data[dash + j - 1u].x;
			let ln = data[dash + (j + 1u) % ndash].x;
			best = min(best, dash_sd(p, a, dir, len, start - lp, start, first, last, round_caps, hw));
			best = min(best, dash_sd(p, a, dir, len, start + lj, start + lj + ln, first, last, round_caps, hw));
		}
	}
	return edge_cov(best * g.scale);
}

// The center of the pixel holding the surface point `p` (logical px): where
// textures are read, so MSAA's per-sample shading keeps glyphs and images
// as sharp as a pixel-rate pass draws them.
fn pixel_center(p: vec2f) -> vec2f {
	return g.origin + (floor((p - g.origin) * g.scale) + 0.5) / g.scale;
}

@fragment
fn fs_prim(in: VOut) -> @location(0) vec4f {
	let pr = prims[in.idx];
	let p = in.p;
	let fp = in.pos.xy;
	let pc = pixel_center(p);
	var clip = 1.0;
	if pr.clip != NONE {
		clip = clip_cov(pr.clip, p);
		if clip <= 0.0 {
			discard;
		}
	}
	var out = vec4f(0.0);
	switch pr.kind {
		case 0u: {
			out = shade_rrect(pr, p, fp);
		}
		case 1u: {
			out = shade_shadow(pr, p);
		}
		case 2u: {
			let uv = pr.p1;
			let local = clamp(floor((pc - pr.quad.xy) * g.scale), vec2f(0.0), uv.zw - vec2f(1.0));
			let a = textureLoad(mono_atlas, vec2i(uv.xy + local), i32(pr.p0.x), 0).r;
			out = paint(pr, p, fp) * a;
		}
		case 3u: {
			let uv = pr.p1;
			let local = clamp(floor((pc - pr.quad.xy) * g.scale), vec2f(0.0), uv.zw - vec2f(1.0));
			let c = textureLoad(color_atlas, vec2i(uv.xy + local), i32(pr.p0.x), 0);
			out = c * paint(pr, p, fp).a;
		}
		case 4u: {
			let uv = pr.p1.xy + (pc - pr.rect.xy) / pr.rect.zw * pr.p1.zw;
			// p0.z: nearest sampling (pixel-accurate zoom), as a texel fetch:
			// GLSL binds a texture to one sampler, so `tex` takes only `lin`.
			var c: vec4f;
			if pr.p0.z > 0.5 {
				let dims = vec2f(textureDimensions(tex));
				let texel = clamp(floor(uv * dims), vec2f(0.0), dims - vec2f(1.0));
				c = textureLoad(tex, vec2i(texel), 0);
			} else {
				c = textureSampleLevel(tex, lin, uv, 0.0);
			}
			if pr.p0.y > 0.5 {
				c = vec4f(c.r);
			}
			out = c * (pr.p0.x * rrect_cov(p, pr.rect, pr.r0, pr.r1));
		}
		case 5u: {
			let uv = pr.p1.xy + (pc - pr.rect.xy) / pr.rect.zw * pr.p1.zw;
			let c = textureSampleLevel(tex, lin, uv, 0.0);
			let a = select(c.r, c.a, pr.p0.y > 0.5);
			let inside = rrect_cov(p, pr.rect, vec4f(0.0), vec4f(0.0));
			out = paint(pr, p, fp) * (a * inside);
		}
		case 6u: {
			out = paint(pr, p, fp) * shade_stroke(pr, p);
		}
		default: {}
	}
	return out * clip;
}
