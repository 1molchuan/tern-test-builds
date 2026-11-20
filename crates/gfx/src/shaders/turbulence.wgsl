// Chrome's SVG noise (`feTurbulence`, optionally followed by `feColorMatrix`)
// into one SVG raster image: Skia's Perlin noise shader at float precision,
// its 8-bit premultiplied store, then the color filters Blink folds into the
// draw of that result (the color matrix and every `color-interpolation-filters`
// conversion), unpremultiplied and in float. Output: premultiplied sRGB.
// Parameters: `TurbulenceParams` (gpu_types.rs), built by svg/turbulence.rs.

const FRACTAL: u32 = 1u;
const STITCH: u32 = 2u;
const LINEAR: u32 = 4u;
const MATRIX: u32 = 8u;
const MATRIX_LINEAR: u32 = 16u;

struct Turbulence {
	offset:    vec2<f32>,
	scale:     f32,
	octaves:   u32,
	freq:      vec2<f32>,
	stitch:    vec2<f32>,
	flags:     u32,
	pad0:      u32,
	pad1:      u32,
	pad2:      u32,
	matrix:    mat4x4<f32>,
	bias:      vec4<f32>,
	selector:  array<vec4<u32>, 16>,
	gradients: array<vec4<u32>, 256>,
}

@group(0) @binding(0) var<uniform> u: Turbulence;

// One triangle over the whole target.
@vertex
fn vs_turbulence(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
	let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
	return vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
}

// Skia's lattice permutation at `i` (wrapped to 0..256).
fn selector(i: i32) -> i32 {
	let k = u32(i & 255);
	return i32((u.selector[k >> 4u][(k >> 2u) & 3u] >> ((k & 3u) * 8u)) & 255u);
}

// Every channel's gradient word at lattice index `j` (0..256).
fn words(j: u32) -> vec4<u32> {
	let k = j >> 2u;
	let c = j & 3u;
	return vec4<u32>(u.gradients[k][c], u.gradients[k + 64u][c], u.gradients[k + 128u][c], u.gradients[k + 192u][c]);
}

struct GradientColumn {
	lo: vec4<u32>,
	hi: vec4<u32>,
}

// The vertically adjacent gradients at `j` and `(j + 1) % 256`.
// Adjacent words share a vector unless `j` is its last word.
fn adjacent_words(j: u32) -> GradientColumn {
	let k = j >> 2u;
	let c = j & 3u;
	let a0 = u.gradients[k];
	let a1 = u.gradients[k + 64u];
	let a2 = u.gradients[k + 128u];
	let a3 = u.gradients[k + 192u];
	let lo = vec4<u32>(a0[c], a1[c], a2[c], a3[c]);
	if c == 3u {
		let n = (k + 1u) & 63u;
		return GradientColumn(lo, vec4<u32>(u.gradients[n].x, u.gradients[n + 64u].x, u.gradients[n + 128u].x, u.gradients[n + 192u].x));
	}
	let b = select(vec4<u32>(a0.y, a1.y, a2.y, a3.y), vec4<u32>(a0.z, a1.z, a2.z, a3.z), c == 1u);
	return GradientColumn(lo, select(b, vec4<u32>(a0.w, a1.w, a2.w, a3.w), c == 2u));
}

// A gradient word decoded from Skia's 16-bit fixed point.
fn decode(v: u32) -> vec2<f32> {
	return vec2<f32>(f32(v & 0xffffu), f32(v >> 16u)) * (2.0 / 65535.0) - 1.0;
}

// Every channel's gradient (words `w`) dotted with `d`.
fn dots(w: vec4<u32>, d: vec2<f32>) -> vec4<f32> {
	return vec4<f32>(dot(decode(w.x), d), dot(decode(w.y), d), dot(decode(w.z), d), dot(decode(w.w), d));
}

fn lerp(a: vec4<f32>, b: vec4<f32>, t: f32) -> vec4<f32> {
	return a + (b - a) * t;
}

// The noise of the lattice cell at fraction `f` whose corners' gradient words
// are `w00` (low x, low y) .. `w11`.
fn cell(w00: vec4<u32>, w10: vec4<u32>, w01: vec4<u32>, w11: vec4<u32>, f: vec2<f32>) -> vec4<f32> {
	let s = f * f * (3.0 - 2.0 * f);
	let a = lerp(dots(w00, f), dots(w10, f - vec2<f32>(1.0, 0.0)), s.x);
	let b = lerp(dots(w01, f - vec2<f32>(0.0, 1.0)), dots(w11, f - 1.0), s.x);
	return lerp(a, b, s.y);
}

// Skia's `perlin_noise` stage at user point `p`: premultiplied, clamped.
fn noise(p: vec2<f32>) -> vec4<f32> {
	var v = (p + 0.5) * u.freq;
	var stitch = u.stitch;
	var sum = vec4<f32>(0.0);
	var ratio = 1.0;
	let stitched = (u.flags & STITCH) != 0u;
	let fractal = (u.flags & FRACTAL) != 0u;
	// Blink caps octaves at nine even if the SVG asks for more.
	let octaves = min(u.octaves, 9u);
	for (var octave = 0u; octave < octaves; octave++) {
		let lo = floor(v);
		let f = v - lo;
		var l = vec2<i32>(lo) & vec2<i32>(255);
		var h = l + 1;
		if stitched {
			let hi = lo + 1.0;
			l = vec2<i32>(lo - select(vec2<f32>(0.0), stitch, lo >= stitch)) & vec2<i32>(255);
			h = vec2<i32>(hi - select(vec2<f32>(0.0), stitch, hi >= stitch)) & vec2<i32>(255);
			stitch *= 2.0;
		}
		let kx = u32(l.x);
		let sx = u.selector[kx >> 4u];
		let ix = i32((sx[(kx >> 2u) & 3u] >> ((kx & 3u) * 8u)) & 255u);
		let j00 = u32((ix + l.y) & 255);
		var left: GradientColumn;
		var right: GradientColumn;
		// On a stitch seam, the high corner need not follow the low one
		// in the permutation or gradient tables.
		if stitched && any(((h - l) & vec2<i32>(255)) != vec2<i32>(1)) {
			let iy = selector(h.x);
			left = GradientColumn(words(j00), words(u32((ix + h.y) & 255)));
			right = GradientColumn(words(u32((iy + l.y) & 255)), words(u32((iy + h.y) & 255)));
		} else {
			let ky = (kx + 1u) & 255u;
			let sy = select(sx[(ky >> 2u) & 3u], u.selector[ky >> 4u].x, (ky & 15u) == 0u);
			let iy = i32((sy >> ((ky & 3u) * 8u)) & 255u);
			left = adjacent_words(j00);
			right = adjacent_words(u32((iy + l.y) & 255));
		}
		var c = cell(left.lo, right.lo, left.hi, right.hi, f);
		if !fractal {
			c = abs(c);
		}
		sum += c * ratio;
		v *= 2.0;
		ratio *= 0.5;
	}
	if fractal {
		sum = sum * 0.5 + 0.5;
	}
	let c = saturate(sum);
	return vec4<f32>(c.rgb * c.a, c.a);
}

fn unpremultiply(c: vec4<f32>) -> vec4<f32> {
	if c.a == 0.0 {
		return vec4<f32>(0.0);
	}
	return vec4<f32>(c.rgb / c.a, c.a);
}

fn to_srgb(c: vec3<f32>) -> vec3<f32> {
	let x = saturate(c);
	return select(1.055 * pow(x, vec3<f32>(1.0 / 2.4)) - 0.055, x * 12.92, x <= vec3<f32>(0.0031308));
}

fn to_linear(c: vec3<f32>) -> vec3<f32> {
	let x = saturate(c);
	return select(pow((x + 0.055) / 1.055, vec3<f32>(2.4)), x / 12.92, x <= vec3<f32>(0.04045));
}

@fragment
fn fs_turbulence(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
	let stored = floor(noise((u.offset + pos.xy) / u.scale) * 255.0 + 0.5) / 255.0;
	// With neither filter, the premultiplied bytes go straight to the RGBA8 target.
	if (u.flags & (LINEAR | MATRIX)) == 0u {
		return stored;
	}
	var c = unpremultiply(stored);
	var linear = (u.flags & LINEAR) != 0u;
	if (u.flags & MATRIX) != 0u {
		let to = (u.flags & MATRIX_LINEAR) != 0u;
		if linear && !to {
			c = vec4<f32>(to_srgb(c.rgb), c.a);
		} else if !linear && to {
			c = vec4<f32>(to_linear(c.rgb), c.a);
		}
		c = saturate(u.matrix * c + u.bias);
		linear = to;
	}
	if linear {
		c = vec4<f32>(to_srgb(c.rgb), c.a);
	}
	return vec4<f32>(c.rgb * c.a, c.a);
}
