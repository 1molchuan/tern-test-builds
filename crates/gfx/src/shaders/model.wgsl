// 3D models (`Scene::model`): depth-tested triangles lit in eye space (two-
// sided unless the material is one-sided, whose back faces the pipeline
// culls), unlit 1 px lines and camera-facing square point splats. Inputs are
// straight sRGB; lighting runs in linear light; the output is sRGB-encoded
// and premultiplied, like everything else the renderer blends. Fragments
// whose alpha comes out zero are discarded: they never write depth.

struct View {
	// Object -> clip space.
	clip:  mat4x4<f32>,
	// Object -> eye space (rigid, uniform scale).
	view:  mat4x4<f32>,
	// Diffuse of materials without one, straight sRGB.
	base:  vec4<f32>,
	// Render target size, device px.
	size:  vec2<f32>,
	// Point splat width, device px.
	point: f32,
	pad:   f32,
}

struct Material {
	// Straight sRGB diffuse (used when params.w > 0.5, else View.base).
	diffuse:  vec4<f32>,
	// Straight sRGB specular color; alpha scales it.
	specular: vec4<f32>,
	// Straight sRGB emissive color; alpha scales it.
	emissive: vec4<f32>,
	// x: shininess, y: opacity, z: unlit, w: has diffuse.
	params:   vec4<f32>,
	// x, y: map wrap along u, v (0 repeat, 1 clamp to edge, 2 once: outside
	// 0..=1 no map); z: vertex colors on; w: one-sided.
	options:  vec4<f32>,
}

// Alpha below which a fragment is discarded: half an 8-bit step.
const ALPHA_CUT: f32 = 0.5 / 255.0;

@group(0) @binding(0) var<uniform> u: View;
@group(1) @binding(0) var<uniform> mat: Material;
@group(1) @binding(1) var map: texture_2d<f32>;
@group(1) @binding(2) var map_sampler: sampler;

struct VertexIn {
	@location(0) position: vec3<f32>,
	@location(1) normal:   vec3<f32>,
	@location(2) uv:       vec2<f32>,
	@location(3) color:    vec4<f32>,
}

struct VertexOut {
	@builtin(position) position: vec4<f32>,
	@location(0) eye:    vec3<f32>,
	@location(1) normal: vec3<f32>,
	@location(2) uv:     vec2<f32>,
	@location(3) color:  vec4<f32>,
}

@vertex
fn vs_mesh(v: VertexIn) -> VertexOut {
	var out: VertexOut;
	out.position = u.clip * vec4<f32>(v.position, 1.0);
	out.eye = (u.view * vec4<f32>(v.position, 1.0)).xyz;
	out.normal = (u.view * vec4<f32>(v.normal, 0.0)).xyz;
	out.uv = v.uv;
	out.color = v.color;
	return out;
}

// One instance per point: a 4-vertex strip square `u.point` device px wide
// around the projected center.
@vertex
fn vs_point(v: VertexIn, @builtin(vertex_index) corner: u32) -> VertexOut {
	let c = vec2<f32>(f32(corner & 1u), f32(corner >> 1u)) * 2.0 - 1.0;
	let center = u.clip * vec4<f32>(v.position, 1.0);
	var out: VertexOut;
	out.position = center + vec4<f32>(c * u.point / max(u.size, vec2<f32>(1.0)) * center.w, 0.0, 0.0);
	out.eye = (u.view * vec4<f32>(v.position, 1.0)).xyz;
	out.normal = vec3<f32>(0.0);
	out.uv = v.uv;
	out.color = v.color;
	return out;
}

// The diffuse map at `uv` per the material's wrap: clamped axes sample their
// edge texels' centers (no bleed from the opposite edge through the
// repeating sampler), once-only axes outside 0..=1 give opaque white (no
// map). Call in uniform control flow.
fn sample_map(uv: vec2<f32>) -> vec4<f32> {
	let wrap = mat.options.xy;
	let half = 0.5 / max(vec2<f32>(textureDimensions(map)), vec2<f32>(1.0));
	let clamped = clamp(uv, half, vec2<f32>(1.0) - half);
	let texel = textureSample(map, map_sampler, select(uv, clamped, wrap > vec2<f32>(0.5)));
	let outside = (uv < vec2<f32>(0.0)) | (uv > vec2<f32>(1.0));
	return select(texel, vec4<f32>(1.0), any(outside & (wrap > vec2<f32>(1.5))));
}

fn to_linear(c: vec3<f32>) -> vec3<f32> {
	let s = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
	return select(pow((s + 0.055) / 1.055, vec3<f32>(2.4)), s / 12.92, s <= vec3<f32>(0.04045));
}

fn to_srgb(c: vec3<f32>) -> vec3<f32> {
	let l = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
	return select(1.055 * pow(l, vec3<f32>(1.0 / 2.4)) - 0.055, l * 12.92, l <= vec3<f32>(0.0031308));
}

// Linear albedo and alpha: diffuse (or base) x vertex color (white when the
// material ignores them) x texel (the texture is premultiplied; a missing
// one is opaque white) x opacity.
fn albedo(texel: vec4<f32>, vertex: vec4<f32>) -> vec4<f32> {
	let d = select(u.base, mat.diffuse, mat.params.w > 0.5);
	let color = select(vec4<f32>(1.0), vertex, mat.options.z > 0.5);
	let t = select(vec3<f32>(0.0), texel.rgb / texel.a, texel.a > 0.0);
	let rgb = to_linear(d.rgb) * to_linear(color.rgb) * to_linear(t);
	let a = clamp(d.a * color.a * texel.a * mat.params.y, 0.0, 1.0);
	return vec4<f32>(rgb, a);
}

fn premultiplied(linear: vec3<f32>, a: f32) -> vec4<f32> {
	return vec4<f32>(to_srgb(linear) * a, a);
}

// Key light (upper left, in front), dimmer fill (lower right), toward the
// light, eye space.
const KEY: vec3<f32> = vec3<f32>(-0.4558, 0.6838, 0.5698);
const KEY_LIGHT: f32 = 0.8;
const FILL: vec3<f32> = vec3<f32>(0.7493, -0.2043, 0.6299);
const FILL_LIGHT: f32 = 0.3;
const SKY: f32 = 0.24;
const GROUND: f32 = 0.1;

@fragment
fn fs_lit(in: VertexOut) -> @location(0) vec4<f32> {
	// Derivatives and texture taps first, in uniform control flow.
	let face = cross(dpdx(in.eye), dpdy(in.eye));
	let texel = sample_map(in.uv);
	let base = albedo(texel, in.color);
	if base.a < ALPHA_CUT {
		discard;
	}
	if mat.params.z > 0.5 {
		return premultiplied(base.rgb, base.a);
	}
	let to_eye = select(vec3<f32>(0.0, 0.0, 1.0), normalize(-in.eye), dot(in.eye, in.eye) > 1e-20);
	var n = in.normal;
	// A normal the vertices carry has a side; one derived here does not.
	var authored = true;
	if dot(n, n) < 1e-12 {
		n = face;
		authored = false;
	}
	if dot(n, n) < 1e-24 {
		n = to_eye;
	}
	n = normalize(n);
	// Two-sided (or sideless): the side facing the eye is lit. One-sided
	// triangles show their front only and keep their normals as authored.
	if (!authored || mat.options.w < 0.5) && dot(n, to_eye) < 0.0 {
		n = -n;
	}
	let ambient = mix(GROUND, SKY, n.y * 0.5 + 0.5);
	let key = max(dot(n, KEY), 0.0);
	let fill = max(dot(n, FILL), 0.0);
	var light = base.rgb * (ambient + KEY_LIGHT * key + FILL_LIGHT * fill);
	let shininess = max(mat.params.x, 1.0);
	let spec_color = to_linear(mat.specular.rgb) * clamp(mat.specular.a, 0.0, 1.0);
	let key_spec = select(0.0, pow(max(dot(n, normalize(KEY + to_eye)), 0.0), shininess), key > 0.0);
	let fill_spec =
		select(0.0, pow(max(dot(n, normalize(FILL + to_eye)), 0.0), shininess), fill > 0.0);
	light += spec_color * (KEY_LIGHT * key_spec + FILL_LIGHT * fill_spec);
	light += to_linear(mat.emissive.rgb) * clamp(mat.emissive.a, 0.0, 1.0);
	return premultiplied(light, base.a);
}

@fragment
fn fs_unlit(in: VertexOut) -> @location(0) vec4<f32> {
	let texel = sample_map(in.uv);
	let base = albedo(texel, in.color);
	if base.a < ALPHA_CUT {
		discard;
	}
	return premultiplied(base.rgb, base.a);
}
