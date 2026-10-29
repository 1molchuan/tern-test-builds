// Plane mapping of a spatial registered filter (`Spatial` in custom.rs):
// follows filter_common.wgsl, shape_math.wgsl and shape_data.wgsl, precedes
// the kind's `filter_main`.
//
// The planner writes the map displacement origin convention, with full
// planar homographies (inverse v8..10, forward v11..13) for perspective
// backdrops. v6.zw is the used extent, not the pooled texture allocation.
// Flags bit 0: clamp to the used extent instead of fading out past it.

// Returned z is the homogeneous divisor: nonpositive/near-zero is invalid.
fn spatial_local(device: vec2f) -> vec3f {
	let scale = max(fp.v[5].z, 1e-6);
	let parent = fp.v[6].xy + (fp.v[5].xy + device) / scale;
	let projected = mat3x3f(fp.v[8].xyz, fp.v[9].xyz, fp.v[10].xyz) * vec3f(parent, 1.0);
	if projected.z <= 1e-6 {
		return vec3f(0.0, 0.0, projected.z);
	}
	return vec3f(projected.xy / projected.z, projected.z);
}

fn spatial_device(local: vec2f) -> vec3f {
	let projected = mat3x3f(fp.v[11].xyz, fp.v[12].xyz, fp.v[13].xyz) * vec3f(local, 1.0);
	if projected.z <= 1e-6 {
		return vec3f(0.0, 0.0, projected.z);
	}
	let device = (projected.xy / projected.z - fp.v[6].xy) * fp.v[5].z - fp.v[5].xy;
	return vec3f(device, projected.z);
}

// The texel of `src` holding the target's texel 0 (whole texels; zero
// unless this pass reads a crop of a larger texture in place).
fn spatial_src_at() -> vec2f {
	return fp.v[1].zw;
}

// Bilinear source sampling with explicit used-extent boundaries: neither
// clamping nor transparent extension can read stale pooled texture texels.
fn spatial_sample(device: vec2f) -> vec4f {
	return spatial_sample_at(device, vec2f(0.0));
}

// `spatial_sample` from a source whose texel `at` holds the target's texel
// 0 (a crop read in place): boundaries stay in target device px, only the
// texture address moves.
fn spatial_sample_at(device: vec2f, at: vec2f) -> vec4f {
	let extent = fp.v[6].zw;
	if any(extent <= vec2f(0.0)) {
		return vec4f(0.0);
	}
	var coverage = 1.0;
	if (fp.flags & 1u) == 0u {
		let edge = clamp(min(device + vec2f(0.5), extent + vec2f(0.5) - device), vec2f(0.0), vec2f(1.0));
		coverage = edge.x * edge.y;
		if coverage <= 0.0 {
			return vec4f(0.0);
		}
	}
	let inside = clamp(device, vec2f(0.5), max(extent - vec2f(0.5), vec2f(0.5)));
	return textureSampleLevel(src, lin, (inside + at) / vec2f(textureDimensions(src)), 0.0) * coverage;
}

fn spatial_sample_local(local: vec2f) -> vec4f {
	return spatial_sample_local_at(local, vec2f(0.0));
}

fn spatial_sample_local_at(local: vec2f, at: vec2f) -> vec4f {
	let projected = spatial_device(local);
	if projected.z <= 1e-6 {
		return vec4f(0.0);
	}
	return spatial_sample_at(projected.xy, at);
}
