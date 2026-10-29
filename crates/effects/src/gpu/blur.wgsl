// `variable-blur()` passes (blur.rs), a spatial registered filter with two
// passes: horizontal (pass 0, which may read a crop of its input in place
// from `spatial_src_at()`), then vertical. v4.x = sigma; `aux` is the mask,
// A8 when `fp.flags` bit 1 is set.

fn variable_blur(device: vec2f) -> vec4f {
	let at = spatial_src_at();
	let axis = select(vec2f(0.0, 1.0), vec2f(1.0, 0.0), fp.n == 0);
	let original = textureLoad(src, vec2i(device + at), 0);
	if fp.v[4].x <= 0.0 || any(fp.v[3].zw <= vec2f(0.0)) {
		return original;
	}
	let local = spatial_local(device);
	if local.z <= 1e-6 {
		return original;
	}
	let uv = (local.xy - fp.v[3].xy) / fp.v[3].zw;
	if any(uv < vec2f(0.0)) || any(uv > vec2f(1.0)) {
		return original;
	}
	let mask = textureSampleLevel(aux, lin, uv, 0.0);
	let amount = clamp(select(mask.a, mask.r, (fp.flags & 2u) != 0u), 0.0, 1.0);
	let projected_axis = spatial_device(local.xy + axis);
	if projected_axis.z <= 1e-6 {
		return original;
	}
	let axis_length = length(projected_axis.xy - device);
	let sigma = fp.v[4].x * amount * axis_length;
	if sigma <= 1e-4 || axis_length <= 1e-6 {
		return original;
	}
	// Each pixel gets its own Gaussian support and weights. This is a
	// separable spatially-varying approximation, never a fixed-blur crossfade.
	let spacing = max(1.0, sigma * 0.25);
	let radius = min(i32(ceil(3.0 * sigma / spacing)), 12);
	let step = axis * (spacing / axis_length);
	var sum = spatial_sample_local_at(local.xy, at);
	var weights = 1.0;
	let normalized_step = spacing / sigma;
	var ratio = exp(-0.5 * normalized_step * normalized_step);
	let ratio_step = ratio * ratio;
	var weight = 1.0;
	for (var i = 1; i <= radius; i++) {
		weight *= ratio;
		ratio *= ratio_step;
		let offset = step * f32(i);
		sum += (spatial_sample_local_at(local.xy - offset, at) + spatial_sample_local_at(local.xy + offset, at)) * weight;
		weights += 2.0 * weight;
	}
	return sum / max(weights, 1e-6);
}

fn filter_main(q: vec2i, pos: vec4f) -> vec4f {
	return variable_blur(pos.xy);
}
