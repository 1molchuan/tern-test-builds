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

// The gradient of `channel` at lattice index `i` (wrapped), decoded from
// Skia's 16-bit fixed point.
fn gradient(channel: u32, i: i32) -> vec2<f32> {
	let k = channel * 256u + u32(i & 255);
	let v = u.gradients[k >> 2u][k & 3u];
	return vec2<f32>(f32(v & 0xffffu), f32(v >> 16u)) * (2.0 / 65535.0) - 1.0;
}

// Every channel's gradient at lattice index `i` dotted with `d`. One
// expression, not a loop writing `c[ch]`: FXC (Direct3D 12) can only write a
// vector component through a variable index by unrolling the loops around it,
// and the octave loop's data-dependent count fails that (X3511), failing the
// whole pipeline.
fn corner(i: i32, d: vec2<f32>) -> vec4<f32> {
	return vec4<f32>(
		dot(gradient(0u, i), d),
		dot(gradient(1u, i), d),
		dot(gradient(2u, i), d),
		dot(gradient(3u, i), d),
	);
}

fn lerp(a: vec4<f32>, b: vec4<f32>, t: f32) -> vec4<f32> {
	return a + (b - a) * t;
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
		let ix = selector(i32(lo.x));
		let iy = selector(i32(hi.x));
		let b00 = ix + i32(lo.y);
		let b10 = iy + i32(lo.y);
		let b01 = ix + i32(hi.y);
		let b11 = iy + i32(hi.y);
		let s = f * f * (3.0 - 2.0 * f);
		let a = lerp(corner(b00, f), corner(b10, f - vec2<f32>(1.0, 0.0)), s.x);
		let b = lerp(corner(b01, f - vec2<f32>(0.0, 1.0)), corner(b11, f - 1.0), s.x);
		var c = lerp(a, b, s.y);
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
