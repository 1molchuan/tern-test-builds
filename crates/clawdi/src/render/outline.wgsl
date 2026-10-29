// The sticker outline's filter pass ([`crate::render::outline`]): the
// input's alpha dilated by a square max filter, separably (pass 0 the rows,
// pass 1 the columns), filled with the color and drawn under the input.
// v0.x = radius in logical px, v1 = color (premultiplied); v14 = (used
// extent in device px, device px per logical px, passes). Taps past the
// extent are transparent. Without a whole device px of radius, or with a
// clear color, the input stays as it is.

// The most device px of radius (each pass takes `2 * radius + 1` taps).
const OUTLINE_MAX: f32 = 256.0;

// The radius in whole device px: rounded half away from zero, at most
// `OUTLINE_MAX`.
fn outline_px(radius: f32) -> i32 {
	let x = radius * fp.v[14].z;
	if !(x >= 0.0) {
		return 0;
	}
	let t = trunc(x);
	let r = select(t, t + 1.0, x - t >= 0.5);
	return i32(min(r, OUTLINE_MAX));
}

fn filter_main(q: vec2i, pos: vec4f) -> vec4f {
	let n = outline_px(fp.v[0].x);
	if n == 0 || fp.v[1].a <= 0.0 {
		return textureLoad(aux, q, 0);
	}
	let dir = select(vec2i(1, 0), vec2i(0, 1), fp.n == 1);
	let ext = vec2i(fp.v[14].xy);
	var m = 0.0;
	for (var i = -n; i <= n; i++) {
		let s = q + dir * i;
		if any(s < vec2i(0)) || any(s >= ext) {
			continue;
		}
		m = max(m, textureLoad(src, s, 0).a);
	}
	if fp.n == 0 {
		return vec4f(m);
	}
	let s = textureLoad(aux, q, 0);
	return s + fp.v[1] * m * (1.0 - s.a);
}
