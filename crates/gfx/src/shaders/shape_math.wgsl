// Pure shape math, included by both primitive/composite and filter shaders.
// xy is an analytic outward normal; z is signed distance in local px.
// Elliptical and superelliptical corners use a gradient-normalized implicit
// distance (exact on the contour, and everywhere for circular corners).
// Away from noncircular contours the implicit normal approximates the
// distance gradient, just as the distance approximates Euclidean distance.
// These are public SDF techniques, not recovered private Apple shaders.

fn shape_unit(v: vec2f) -> vec2f {
	let size = length(v);
	if size <= 1e-6 {
		return vec2f(0.0);
	}
	return v / size;
}

fn shape_rrect_sample(p: vec2f, rect: vec4f, r0: vec4f, r1: vec4f, exponent: f32) -> vec3f {
	// `push_shape` (plan.rs), the only writer of shape records, drops
	// empty/nonfinite rectangles and clamps every exponent to 2..8.
	let half_extent = rect.zw * 0.5;
	let q = p - rect.xy - half_extent;
	let side = vec2f(select(-1.0, 1.0, q.x >= 0.0), select(-1.0, 1.0, q.y >= 0.0));
	var r: vec2f;
	if q.x < 0.0 {
		r = select(r1.zw, r0.xy, q.y < 0.0);
	} else {
		r = select(r1.xy, r0.zw, q.y < 0.0);
	}
	r = max(r, vec2f(0.0));
	let edge = abs(q) - half_extent;
	let d = edge + r;
	if all(d > vec2f(0.0)) && all(r > vec2f(1e-6)) {
		let e = exponent;
		let u = d / r;
		// Scaling by the larger axis first keeps the powers bounded even well
		// outside the shape and makes that axis's term one, so only the minor
		// axis needs a power: norm = largest * (1 + ratio^e)^(1/e).
		let largest = max(u.x, u.y);
		let ratio = min(u.x, u.y) / largest;
		let minor = exp2((e - 1.0) * log2(ratio));
		let sum = 1.0 + minor * ratio;
		let root = exp2(log2(sum) / e);
		let norm = largest * root;
		// (u / norm)^(e - 1) = (u / largest)^(e - 1) * root / sum.
		let lead = select(vec2f(minor, 1.0), vec2f(1.0, minor), u.x >= u.y);
		let grad = lead * (root / sum) / r;
		let slope = max(length(grad), 1e-6);
		return vec3f(side * grad / slope, (norm - 1.0) / slope);
	}
	let outside = max(edge, vec2f(0.0));
	let size = length(outside);
	if size > 1e-6 {
		return vec3f(side * outside / size, size);
	}
	if edge.x > edge.y {
		return vec3f(side.x, 0.0, edge.x);
	}
	return vec3f(0.0, side.y, edge.y);
}

// A set's outline: the band `width` px wide just inside the contour
// (`width` zero: the interior, unchanged). Its distance is to the nearer of
// the contour and the band's inner edge, where the normal turns to face out
// of the band, into the interior.
fn shape_outline(sample: vec3f, width: f32) -> vec3f {
	if width <= 0.0 {
		return sample;
	}
	// A smooth union's blended distance grows slower than a px per px where
	// its shapes' normals oppose (a neck's flanks). The blended normal's
	// length is that slope: dividing by it keeps the band as wide there as
	// along a lone shape.
	let d = sample.z / max(length(sample.xy), 0.1);
	let inner = -(d + width);
	if inner > d {
		return vec3f(-sample.xy, inner);
	}
	return vec3f(sample.xy, d);
}

// Polynomial smooth-min (Inigo Quilez). Its gradient blends input gradients;
// using the analytic normals above approximates that gradient for noncircular
// corners. No raster map or four extra SDF evaluations is needed for a lens.
fn shape_smooth_union(a: vec3f, b: vec3f, smoothness: f32) -> vec3f {
	if smoothness <= 1e-6 {
		return select(b, a, a.z <= b.z);
	}
	let h = clamp(0.5 + 0.5 * (b.z - a.z) / smoothness, 0.0, 1.0);
	return vec3f(mix(b.xy, a.xy, h), mix(b.z, a.z, h) - smoothness * h * (1.0 - h));
}
