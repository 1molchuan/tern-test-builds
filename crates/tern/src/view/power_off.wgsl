// The power-off's filter pass ([`crate::view::power_off`]). v0 = the beam's
// (width share, height share, white, alpha) and v1.xyz its (glow, dim,
// blur sigma in logical px) (`Beam`); v14 = (used extent in device px,
// device px per logical px, passes). The captured frame shrinks about the
// middle into a rect at least a line thick, washed toward white, Gaussian
// blurred while the sigma is above zero (the quiet exit; the CRT keeps it
// at zero). Around it lies black at the dim's opacity, and a halo adds
// light (alpha 0) over whatever lies under it.

// Half the line's thickness, logical px.
const POWER_LINE: f32 = 1.0;
// The halo's core and bloom (Gaussian sigmas, logical px) and the core's share.
const POWER_CORE: f32 = 2.5;
const POWER_BLOOM: f32 = 16.0;
const POWER_CORE_SHARE: f32 = 0.6;
// Phosphor tint of the halo.
const POWER_TINT: vec3f = vec3f(0.74, 0.87, 1.0);
// Source rows averaged into a squeezed row.
const POWER_TAPS: i32 = 8;
// Blur taps on each side of the center, per axis, and their spacing in
// sigmas: a 7x7 bilinear grid out to 2.25 sigmas.
const POWER_BLUR_REACH: i32 = 3;
const POWER_BLUR_STEP: f32 = 0.75;

// The frame at source point `s` (device px) blurred with `sigma` (device
// px), reading only the used extent.
fn power_blur(s: vec2f, sigma: f32, extent: vec2f) -> vec4f {
	let dims = vec2f(textureDimensions(src));
	var sum = vec4f(0.0);
	var total = 0.0;
	for (var j = -POWER_BLUR_REACH; j <= POWER_BLUR_REACH; j += 1) {
		for (var i = -POWER_BLUR_REACH; i <= POWER_BLUR_REACH; i += 1) {
			let o = vec2f(f32(i), f32(j)) * POWER_BLUR_STEP;
			let w = exp(-0.5 * dot(o, o));
			let p = clamp(s + o * sigma, vec2f(0.5), extent - 0.5);
			sum += w * textureSampleLevel(src, lin, p / dims, 0.0);
			total += w;
		}
	}
	return sum / total;
}

fn filter_main(q: vec2i, pos: vec4f) -> vec4f {
	let extent = fp.v[14].xy;
	let scale = fp.v[14].z;
	let mid = extent * 0.5;
	let half = max(mid * fp.v[0].xy, vec2f(POWER_LINE * scale));
	let from_mid = abs(pos.xy - mid);
	// Coverage of the rect, antialiased over a device px at each edge.
	let edge = clamp(half + 0.5 - from_mid, vec2f(0.0), vec2f(1.0));
	let inside = edge.x * edge.y;
	var picture = vec4f(0.0);
	if inside > 0.0 {
		// Source px per target px: a squeezed row averages the rows it
		// stands for; unsqueezed, every tap reads the same texel.
		let zoom = mid / half;
		let s = mid + (pos.xy - mid) * zoom;
		var color = vec4f(0.0);
		let sigma = fp.v[1].z * scale;
		if sigma > 0.0 {
			color = power_blur(s, sigma, extent);
		} else {
			let last = vec2i(extent) - 1;
			let x = clamp(i32(s.x), 0, last.x);
			var sum = vec4f(0.0);
			for (var i = 0; i < POWER_TAPS; i += 1) {
				let y = s.y + zoom.y * ((f32(i) + 0.5) / f32(POWER_TAPS) - 0.5);
				sum += textureLoad(src, vec2i(x, clamp(i32(y), 0, last.y)), 0);
			}
			color = sum / f32(POWER_TAPS);
		}
		let washed = mix(color, vec4f(1.0), fp.v[0].z);
		picture = washed * (fp.v[0].w * inside);
	}
	let gap = length(max(from_mid - half, vec2f(0.0))) / scale;
	let g2 = gap * gap;
	let falloff = POWER_CORE_SHARE * exp(-g2 / (POWER_CORE * POWER_CORE))
		+ (1.0 - POWER_CORE_SHARE) * exp(-g2 / (POWER_BLOOM * POWER_BLOOM));
	let outside = 1.0 - inside;
	let halo = fp.v[1].x * outside * falloff;
	return vec4f(picture.rgb + POWER_TINT * halo, picture.a + fp.v[1].y * outside);
}
