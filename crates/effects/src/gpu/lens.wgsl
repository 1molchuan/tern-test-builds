// `analytic-lens()` pass (lens.rs), a spatial registered filter: v4 =
// per-channel strength, band; the refracting shape at data row `fp.row`.

fn analytic_lens(device: vec2f) -> vec4f {
	let original = textureLoad(src, vec2i(device), 0);
	let strength = fp.v[4].xyz;
	let band = fp.v[4].w;
	if all(strength == vec3f(0.0)) || band <= 0.0 {
		return original;
	}
	let local = spatial_local(device);
	if local.z <= 1e-6 {
		return original;
	}
	let sample = shape_sample(fp.row, local.xy);
	if sample.z >= 0.0 || sample.z <= -band {
		return original;
	}
	let depth = clamp(-sample.z / band, 0.0, 1.0);
	// A compact rim profile, zero at both the boundary and the flat core.
	// This is Stencil's public-math lens, not an Apple private glass shader.
	let profile = 4.0 * depth * (1.0 - depth);
	let direction = shape_unit(sample.xy) * profile;
	let red = spatial_sample_local(local.xy + direction * strength.x);
	let green = spatial_sample_local(local.xy + direction * strength.y);
	let blue = spatial_sample_local(local.xy + direction * strength.z);
	// A coherent alpha leaves equal/zero channel offsets an identity and
	// bounds every premultiplied output channel, including transparent edges.
	let alpha = max(red.a, max(green.a, blue.a));
	return vec4f(red.r, green.g, blue.b, alpha);
}

fn filter_main(q: vec2i, pos: vec4f) -> vec4f {
	return analytic_lens(pos.xy);
}
