// Shared declarations for the primitive and composite pipelines.
// Everything is sRGB-encoded and premultiplied; nothing is linearized.
//
// `SAMPLING` is replaced when the module is built: `center` for
// single-sample targets, `sample` under MSAA, where the edge-coverage
// varyings are evaluated (and shaded) per sample.

struct Globals {
	origin: vec2f, // logical px at the target's top-left texel
	size: vec2f,   // target extent, device px
	scale: f32,    // device px per logical px
	edge: f32,     // edge ramp slope per device px (see `edge_cov`)
	pad0: f32,
	pad1: f32,
};

struct Prim {
	quad: vec4f,
	rect: vec4f,
	r0: vec4f, // tl.xy tr.xy
	r1: vec4f, // br.xy bl.xy
	p0: vec4f,
	p1: vec4f,
	color: vec4f,
	kind: u32,
	paint: u32,
	clip: u32,
	extra: u32,
};

struct Comp {
	m: mat4x4f,
	quad: vec4f,
	src: vec4f,
	shape: vec4f,
	sr0: vec4f,
	sr1: vec4f,
	mask: vec4f,
	params: vec4f, // opacity, mode, clip index (-1 none), mask kind
	extra: vec4f,  // used-extent ratio xy, mask stop index, mask stop count
};

const NONE: u32 = 0xffffffffu;

@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var<storage, read> prims: array<Prim>;
@group(0) @binding(2) var<storage, read> comps: array<Comp>;
@group(0) @binding(3) var<storage, read> data: array<vec4f>;
@group(0) @binding(4) var mono_atlas: texture_2d_array<f32>;
@group(0) @binding(5) var color_atlas: texture_2d_array<f32>;
@group(0) @binding(6) var lin: sampler;
@group(0) @binding(7) var near: sampler;
@group(1) @binding(0) var tex: texture_2d<f32>;

// Surface logical px -> clip space.
fn to_ndc(p: vec2f) -> vec2f {
	let d = (p - g.origin) * g.scale;
	return vec2f(d.x / g.size.x * 2.0 - 1.0, 1.0 - d.y / g.size.y * 2.0);
}

// Signed distance to an ellipse centered at the origin, for p in the first
// quadrant (Quilez's gradient-normalized approximation, exact for circles).
fn ellipse_sd(p: vec2f, r: vec2f) -> f32 {
	if abs(r.x - r.y) < 1e-3 {
		return length(p) - r.x;
	}
	let k0 = length(p / r);
	let k1 = length(p / (r * r));
	if k1 < 1e-6 {
		return -min(r.x, r.y);
	}
	return k0 * (k0 - 1.0) / k1;
}

// Signed distance (logical px) to a rect with per-corner elliptical radii.
fn rrect_sd(p: vec2f, rect: vec4f, r0: vec4f, r1: vec4f) -> f32 {
	let h = rect.zw * 0.5;
	let q = p - rect.xy - h;
	var r: vec2f;
	if q.x < 0.0 {
		r = select(r1.zw, r0.xy, q.y < 0.0);
	} else {
		r = select(r1.xy, r0.zw, q.y < 0.0);
	}
	let a = abs(q);
	let d = a - h + r;
	if d.x > 0.0 && d.y > 0.0 && r.x > 0.0 && r.y > 0.0 {
		return ellipse_sd(d, r);
	}
	let e = a - h;
	return length(max(e, vec2f(0.0))) + min(max(e.x, e.y), 0.0);
}

// Coverage of the shaded point (a pixel, or a sample under MSAA) at signed
// distance `d` (device px) inside (< 0) or outside an edge: a ramp
// 1 / g.edge device px wide centred on the edge, a step with
// anti-aliasing off.
fn edge_cov(d: f32) -> f32 {
	return clamp(0.5 - d * g.edge, 0.0, 1.0);
}

// Anti-aliased coverage of a rounded rect at device resolution.
fn rrect_cov(p: vec2f, rect: vec4f, r0: vec4f, r1: vec4f) -> f32 {
	return edge_cov(rrect_sd(p, rect, r0, r1) * g.scale);
}

// Abramowitz-Stegun 7.1.26, max abs error ~1.5e-7.
fn erf_approx(x: f32) -> f32 {
	let a = abs(x);
	let t = 1.0 / (1.0 + 0.3275911 * a);
	let poly = ((((1.061405429 * t - 1.453152027) * t + 1.421413741) * t - 0.284496736) * t
		+ 0.254829592) * t;
	return sign(x) * (1.0 - poly * exp(-a * a));
}

// Standard normal CDF of x / sigma.
fn phi(x: f32, sigma: f32) -> f32 {
	return 0.5 + 0.5 * erf_approx(x / (1.41421356 * sigma));
}

// Clip coverage from a clip record (rect, radii, radii) in `data`, at the
// surface point `p` (logical px).
fn clip_cov(idx: u32, p: vec2f) -> f32 {
	return rrect_cov(p, data[idx], data[idx + 1u], data[idx + 2u]);
}

// 4x4 ordered-dither offset in (-0.5, 0.5) for the device pixel `fp`.
fn bayer(fp: vec2f) -> f32 {
	let x = u32(fp.x) & 3u;
	let y = u32(fp.y) & 3u;
	let a = x ^ y;
	let v = ((a & 1u) << 3u) | ((y & 1u) << 2u) | (a & 2u) | ((y >> 1u) & 1u);
	return (f32(v) + 0.5) / 16.0 - 0.5;
}

// Gradient record at `base`:
//   [0] kind (0 linear, 1 radial), stop count, repeating, tiled
//   [1] linear x0 y0 x1 y1 | radial cx cy rx ry (surface px, or tile px when tiled)
//   [2] tile origin xy, tile size zw
//   [3 + 2i] stop offset, [4 + 2i] premultiplied stop color
fn gradient(base: u32, p_in: vec2f, fp: vec2f) -> vec4f {
	let h = data[base];
	let n = u32(h.y);
	let geo = data[base + 1u];
	var p = p_in;
	if h.w > 0.5 {
		let tile = data[base + 2u];
		let rel = p - tile.xy;
		p = rel - floor(rel / tile.zw) * tile.zw;
	}
	var t: f32;
	if h.x < 0.5 {
		let d = geo.zw - geo.xy;
		let l2 = dot(d, d);
		t = select(0.0, dot(p - geo.xy, d) / l2, l2 > 0.0);
	} else {
		t = length((p - geo.xy) / max(geo.zw, vec2f(1e-6)));
	}
	let s0 = base + 3u;
	let first = data[s0].x;
	let last = data[s0 + 2u * (n - 1u)].x;
	if h.z > 0.5 && last > first {
		let span = last - first;
		t = first + fract((t - first) / span) * span;
	}
	var c = data[s0 + 2u * (n - 1u) + 1u];
	if t <= first {
		c = data[s0 + 1u];
	} else {
		for (var i = 1u; i < n; i++) {
			let o1 = data[s0 + 2u * i].x;
			if t <= o1 {
				let o0 = data[s0 + 2u * (i - 1u)].x;
				let f = select(1.0, (t - o0) / (o1 - o0), o1 > o0);
				c = mix(data[s0 + 2u * (i - 1u) + 1u], data[s0 + 2u * i + 1u], clamp(f, 0.0, 1.0));
				break;
			}
		}
	}
	let dither = bayer(fp) / 255.0;
	return vec4f(clamp(c.rgb + vec3f(dither), vec3f(0.0), vec3f(c.a)), c.a);
}
