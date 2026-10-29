// CSS `monochrome()`'s filter passes ([`crate::view::monochrome`]). v0 =
// the ink (premultiplied), v1 = (knockout, stroke in logical px); v14 =
// (used extent in device px, device px per logical px, passes). The
// single-pass kind draws the ink; the stroked kind's pass 0 takes each
// pixel's least alpha along its row within the stroke, and pass 1 (`src` =
// those rows, `aux` = the filter's input) draws the ink, keeping it full
// where the column of row minima dips (the silhouette's edge).

// The stroke in whole device px, at most MAX_DILATE: the product rounded
// half away from zero (Rust's `f32::round`), NaN as 0.
fn mono_stroke() -> i32 {
	let x = max(fp.v[1].y * fp.v[14].z, 0.0);
	let f = floor(x);
	let r = select(f, f + 1.0, x - f >= 0.5);
	return i32(min(r, f32(MAX_DILATE)));
}

fn filter_main(q: vec2i, pos: vec4f) -> vec4f {
	let ext = vec2i(fp.v[14].xy);
	let n = mono_stroke();
	if fp.v[14].w > 1.0 && fp.n == 0 {
		// One row of the square window's least alpha; taps past the extent
		// count as 0.
		var least = 1.0;
		for (var i = -n; i <= n; i++) {
			let s = q + vec2i(i, 0);
			var a = 0.0;
			if all(s >= vec2i(0)) && all(s < ext) {
				a = textureLoad(src, s, 0).a;
			}
			least = min(least, a);
		}
		return vec4f(least);
	}
	// Coverage is alpha less knockout times the (unpremultiplied)
	// luminance, so antialiased edges keep their weight, dark parts take
	// the full ink and light ones lose that share of it; within n px of the
	// silhouette's edge (alpha above its neighborhood's least) the ink stays
	// full.
	let s = textureLoad(aux, q, 0);
	let light = select(0.0, dot(s.rgb, vec3f(0.2126, 0.7152, 0.0722)) / s.a, s.a > 0.0);
	var cover = s.a * (1.0 - fp.v[1].x * clamp(light, 0.0, 1.0));
	if fp.v[14].w > 1.0 && n > 0 {
		var least = s.a;
		for (var dy = -n; dy <= n; dy++) {
			let p = q + vec2i(0, dy);
			var a = 0.0;
			if all(p >= vec2i(0)) && all(p < ext) {
				a = textureLoad(src, p, 0).a;
			}
			least = min(least, a);
		}
		cover = max(cover, s.a - least);
	}
	return fp.v[0] * cover;
}
