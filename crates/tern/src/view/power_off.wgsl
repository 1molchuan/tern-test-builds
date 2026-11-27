// The power-off's filter pass ([`crate::view::power_off`]). v0 = the beam's
// (width share, height share, white, alpha) and v1.xy its (glow, dim)
// (`Beam`); v14 = (used extent in device px, device px per logical px,
// passes). The captured frame shrinks about the middle into a rect at least
// a line thick, washed toward white. Around it lies black at the dim's
// opacity, and a halo adds light (alpha 0) over whatever lies under it.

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
		let last = vec2i(extent) - 1;
		let x = clamp(i32(s.x), 0, last.x);
		var sum = vec4f(0.0);
		for (var i = 0; i < POWER_TAPS; i += 1) {
			let y = s.y + zoom.y * ((f32(i) + 0.5) / f32(POWER_TAPS) - 0.5);
			sum += textureLoad(src, vec2i(x, clamp(i32(y), 0, last.y)), 0);
		}
		let washed = mix(sum / f32(POWER_TAPS), vec4f(1.0), fp.v[0].z);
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
