// Full-target filter passes: blit, resample, separable Gaussian, color
// matrix, backdrop extraction, drop-shadow tint/merge, displacement and the
// melt wipe.

struct FParams {
	mode: u32,
	n: i32,
	flags: u32,
	pad: u32,
	v: array<vec4f, 15>,
};

@group(0) @binding(0) var<uniform> fp: FParams;
@group(0) @binding(1) var lin: sampler;
@group(1) @binding(0) var src: texture_2d<f32>;
@group(2) @binding(0) var aux: texture_2d<f32>;

@vertex
fn vs_full(@builtin(vertex_index) v: u32) -> @builtin(position) vec4f {
	let x = f32((v << 1u) & 2u);
	let y = f32(v & 2u);
	return vec4f(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

fn weight(i: i32) -> f32 {
	let k = u32(abs(i));
	var w = fp.v[1u + k / 4u];
	return w[k % 4u];
}

fn mirror(x: i32, n: i32) -> i32 {
	if n <= 1 {
		return 0;
	}
	let period = 2 * n;
	var m = x % period;
	if m < 0 {
		m += period;
	}
	if m >= n {
		m = period - 1 - m;
	}
	return m;
}

// Flags bit 1: a color matrix folded into this pass (columns v8..v11, bias
// v12) applied to its result, on unpremultiplied values.
fn post(c: vec4f) -> vec4f {
	if (fp.flags & 2u) == 0u {
		return c;
	}
	let m = mat4x4f(fp.v[8], fp.v[9], fp.v[10], fp.v[11]);
	let r = clamp(m * unpremul(c) + fp.v[12], vec4f(0.0), vec4f(1.0));
	return vec4f(r.rgb * r.a, r.a);
}

// The melt's strip math, line for line as in `melt.rs`.
const MELT_STAGGER: f32 = 0.45;
const MELT_KNOT: u32 = 8u;
const MELT_JITTER: f32 = 0.12;

fn melt_hash(x: u32) -> u32 {
	let s = x * 747796405u + 2891336453u;
	let w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;
	return (w >> 22u) ^ w;
}

fn melt_unit(x: u32) -> f32 {
	return f32(melt_hash(x) >> 8u) / 16777216.0;
}

fn melt_delay(column: u32, seed: u32) -> f32 {
	let s = melt_hash(seed);
	let knot = column / MELT_KNOT;
	let f = f32(column % MELT_KNOT) / f32(MELT_KNOT);
	let t = f * f * (3.0 - 2.0 * f);
	let a = melt_unit(knot + s);
	let b = melt_unit(knot + 1u + s);
	let wave = (b - a) * t + a;
	let jitter = melt_unit(column + melt_hash(s));
	return MELT_STAGGER * ((1.0 - MELT_JITTER) * wave + MELT_JITTER * jitter);
}

fn melt_fall(column: u32, progress: f32, seed: u32) -> f32 {
	let t = clamp((progress - melt_delay(column, seed)) / (1.0 - MELT_STAGGER), 0.0, 1.0);
	return t * t;
}

fn unpremul(c: vec4f) -> vec4f {
	if c.a <= 0.0 {
		return vec4f(0.0);
	}
	return vec4f(c.rgb / c.a, c.a);
}

@fragment
fn fs_filter(@builtin(position) pos: vec4f) -> @location(0) vec4f {
	let q = vec2i(pos.xy);
	switch fp.mode {
		// COPY
		case 0u: {
			return textureLoad(src, q, 0);
		}
		// RESAMPLE: v0 = (ratio.xy, offset.xy) in source px, v1.xy = source
		// used extent; flags bit 0 keeps taps inside it (clamp-to-edge).
		case 1u: {
			let dims = vec2f(textureDimensions(src));
			var sp = pos.xy * fp.v[0].xy + fp.v[0].zw;
			if (fp.flags & 1u) != 0u {
				sp = clamp(sp, vec2f(0.5), max(fp.v[1].xy - vec2f(0.5), vec2f(0.5)));
			}
			return post(textureSampleLevel(src, lin, sp / dims, 0.0));
		}
		// BLUR: v0 = (dir.xy, used extent.xy), n = radius, weights from v1,
		// flags bit 0 = clamp to edge (else transparent outside).
		case 2u: {
			let dir = vec2i(fp.v[0].xy);
			let ext = vec2i(fp.v[0].zw);
			let clamp_edges = (fp.flags & 1u) != 0u;
			var sum = vec4f(0.0);
			for (var i = -fp.n; i <= fp.n; i++) {
				var s = q + dir * i;
				if clamp_edges {
					s = clamp(s, vec2i(0), ext - vec2i(1));
				} else if any(s < vec2i(0)) || any(s >= ext) {
					continue;
				}
				sum += textureLoad(src, s, 0) * weight(i);
			}
			return sum;
		}
		// MATRIX: v0..v3 = matrix columns, v4 = bias, on unpremultiplied RGBA.
		case 3u: {
			let u = unpremul(textureLoad(src, q, 0));
			let m = mat4x4f(fp.v[0], fp.v[1], fp.v[2], fp.v[3]);
			let r = clamp(m * u + fp.v[4], vec4f(0.0), vec4f(1.0));
			return vec4f(r.rgb * r.a, r.a);
		}
		// EXTRACT: v0 = (region origin.xy, region size.xy) in the source,
		// v1 = (margin, slot origin.xy in the extracted atlas, downsampling
		// factor), v2.xy = slot extent (region plus margins). The margin
		// mirrors the region's edges; past the slot (its guard band) the
		// slot's edge repeats. With a factor f > 1 the target holds the atlas
		// box-filtered by f (each texel the mean of its f x f atlas texels).
		case 4u: {
			let origin = vec2i(fp.v[0].xy);
			let size = vec2i(fp.v[0].zw);
			let f = max(i32(fp.v[1].w), 1);
			var sum = vec4f(0.0);
			for (var dy = 0; dy < f; dy++) {
				for (var dx = 0; dx < f; dx++) {
					let p = q * f + vec2i(dx, dy);
					let local = clamp(p - vec2i(fp.v[1].yz), vec2i(0), vec2i(fp.v[2].xy) - vec2i(1));
					let rel = local - vec2i(i32(fp.v[1].x));
					let m = vec2i(mirror(rel.x, size.x), mirror(rel.y, size.y));
					sum += post(textureLoad(src, origin + m, 0));
				}
			}
			return sum / f32(f * f);
		}
		// TINT: v0 = premultiplied color, times source alpha.
		case 5u: {
			return fp.v[0] * textureLoad(src, q, 0).a;
		}
		// MERGE: source over aux shifted by v0.xy device px.
		case 6u: {
			let s = textureLoad(src, q, 0);
			let dims = vec2f(textureDimensions(aux));
			let sh = textureSampleLevel(aux, lin, (pos.xy - fp.v[0].xy) / dims, 0.0);
			return s + sh * (1.0 - s.a);
		}
		// DISPLACE: v0 = parent->local linear (cols), v1.xy = translation,
		// v2 = local->parent linear (cols), v3 = map rect (local),
		// v4.xyz = per-channel scale (logical px), v5 = (texture origin in
		// parent device px, scale), v6.xy = parent logical origin.
		case 7u: {
			let pdev = fp.v[5].xy + pos.xy;
			let sc = fp.v[5].z;
			let pp = fp.v[6].xy + pdev / sc;
			let inv = mat2x2f(fp.v[0].xy, fp.v[0].zw);
			let lp = inv * pp + fp.v[1].xy;
			let muv = (lp - fp.v[3].xy) / fp.v[3].zw;
			let mp = unpremul(textureSampleLevel(aux, lin, muv, 0.0));
			let off = mp.xy - vec2f(0.5);
			let fwd = mat2x2f(fp.v[2].xy, fp.v[2].zw);
			let dims = vec2f(textureDimensions(src));
			let r = textureSampleLevel(src, lin, (pos.xy + fwd * (off * fp.v[4].x) * sc) / dims, 0.0);
			let gg = textureSampleLevel(src, lin, (pos.xy + fwd * (off * fp.v[4].y) * sc) / dims, 0.0);
			let b = textureSampleLevel(src, lin, (pos.xy + fwd * (off * fp.v[4].z) * sc) / dims, 0.0);
			let a = 1.0 - (1.0 - r.a) * (1.0 - gg.a) * (1.0 - b.a);
			return vec4f(r.r, gg.g, b.b, a);
		}
		// FILL: v0 = premultiplied color.
		case 8u: {
			return fp.v[0];
		}
		// MELT: v0 = (progress, strip width in device px, used extent height
		// in device px), n = seed bits. Each strip shifts down by its fall
		// share of the height in whole px; what it left is transparent.
		case 9u: {
			let column = u32(pos.x / fp.v[0].y);
			let off = i32(ceil(melt_fall(column, fp.v[0].x, bitcast<u32>(fp.n)) * fp.v[0].z));
			let sy = q.y - off;
			if sy < 0 {
				return vec4f(0.0);
			}
			return textureLoad(src, vec2i(q.x, sy), 0);
		}
		default: {}
	}
	return vec4f(0.0);
}
