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

// Every channel's gradient word at lattice index `j` (0..256). A
// variable-component read fetches the whole vector (16 bytes per lane), the
// noise's bottleneck at high frequencies, so the octave loop only uses this
// on stitch seams.
fn words(j: u32) -> vec4<u32> {
	return vec4<u32>(u.gradients[j >> 2u][j & 3u], u.gradients[(256u + j) >> 2u][j & 3u], u.gradients[(512u + j) >> 2u][j & 3u], u.gradients[(768u + j) >> 2u][j & 3u]);
}

// Word `(j + 1) % 256` of `channel`'s gradients, given `a`, the vector
// holding word `j`: from `a` unless `j` is its last word, else the next
// vector's first, read as one constant component (4 bytes).
fn next_word(a: vec4<u32>, channel: u32, j: u32) -> u32 {
	let c = j & 3u;
	let next = u.gradients[(channel * 256u + ((j + 1u) & 255u)) >> 2u].x;
	return select(select(a.y, a.z, c == 1u), select(a.w, next, c == 3u), c >= 2u);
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
	for (var octave = 0u; octave < u.octaves; octave++) {
		var lo = floor(v);
		var hi = lo + 1.0;
		let f = v - lo;
		if (u.flags & STITCH) != 0u {
			lo -= select(vec2<f32>(0.0), stitch, lo >= stitch);
			hi -= select(vec2<f32>(0.0), stitch, hi >= stitch);
		}
		// The cell's high corners are the lattice indices after the low ones
		// (their gradient words follow in the same tables) except on a stitch
		// seam, which redoes the cell with general reads.
		let l = vec2<i32>(lo);
		let h = vec2<i32>(hi);
		let kx = u32(l.x & 255);
		let sx = u.selector[kx >> 4u];
		let ix = i32((sx[(kx >> 2u) & 3u] >> ((kx & 3u) * 8u)) & 255u);
		let j00 = u32((ix + l.y) & 255);
		let a0 = u.gradients[j00 >> 2u];
		let a1 = u.gradients[(256u + j00) >> 2u];
		let a2 = u.gradients[(512u + j00) >> 2u];
		let a3 = u.gradients[(768u + j00) >> 2u];
		let w00 = vec4<u32>(a0[j00 & 3u], a1[j00 & 3u], a2[j00 & 3u], a3[j00 & 3u]);
		let ky = (kx + 1u) & 255u;
		let sy = select(sx[(ky >> 2u) & 3u], u.selector[ky >> 4u].x, (ky & 15u) == 0u);
		let iy = i32((sy >> ((ky & 3u) * 8u)) & 255u);
		let j10 = u32((iy + l.y) & 255);
		let c0 = u.gradients[j10 >> 2u];
		let c1 = u.gradients[(256u + j10) >> 2u];
		let c2 = u.gradients[(512u + j10) >> 2u];
		let c3 = u.gradients[(768u + j10) >> 2u];
		let w10 = vec4<u32>(c0[j10 & 3u], c1[j10 & 3u], c2[j10 & 3u], c3[j10 & 3u]);
		let w01 = vec4<u32>(next_word(a0, 0u, j00), next_word(a1, 1u, j00), next_word(a2, 2u, j00), next_word(a3, 3u, j00));
		let w11 = vec4<u32>(next_word(c0, 0u, j10), next_word(c1, 1u, j10), next_word(c2, 2u, j10), next_word(c3, 3u, j10));
		var c = cell(w00, w10, w01, w11, f);
		if (u.flags & STITCH) != 0u && any(((h - l) & vec2<i32>(255)) != vec2<i32>(1)) {
			let iy = selector(h.x);
			c = cell(w00, words(u32((iy + l.y) & 255)), words(u32((ix + h.y) & 255)), words(u32((iy + h.y) & 255)), f);
		}
		if (u.flags & FRACTAL) == 0u {
			c = abs(c);
		}
		sum += c * ratio;
		v *= 2.0;
		stitch *= 2.0;
		ratio *= 0.5;
	}
	if (u.flags & FRACTAL) != 0u {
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
