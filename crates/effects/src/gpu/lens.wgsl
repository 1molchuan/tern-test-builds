// `analytic-lens()` pass (lens.rs), a spatial registered filter: v4 =
// per-channel strength, band; the refracting shape at data row `fp.row`.

// `shape_sample`, returning a single-shape set (the common glass) before
// the union loop: keeping the loop off that path makes it measurably cheaper.
fn lens_shape(base: u32, p: vec2f) -> vec3f {
	let header = data[base];
	let count = min(u32(header.x), MAX_SHAPES);
	if count == 0u {
		return vec3f(0.0, 0.0, 1e9);
	}
	var result = shape_rrect_sample(p, data[base + 1u], data[base + 2u], data[base + 3u], data[base + 4u].x);
	if count == 1u {
		return shape_outline(result, header.z);
	}
	for (var i = 1u; i < count; i++) {
		let index = base + 1u + i * 4u;
		let sample = shape_rrect_sample(p, data[index], data[index + 1u], data[index + 2u], data[index + 3u].x);
		result = shape_smooth_union(result, sample, header.y);
	}
	return shape_outline(result, header.z);
}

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
	let sample = lens_shape(fp.row, local.xy);
	if sample.z >= 0.0 || sample.z <= -band {
		return original;
	}
	let depth = clamp(-sample.z / band, 0.0, 1.0);
	// A compact rim profile, zero at both the boundary and the flat core.
	// This is Stencil's public-math lens, not an Apple private glass shader.
	let profile = 4.0 * depth * (1.0 - depth);
	let direction = shape_unit(sample.xy) * profile;
	let red = spatial_sample_local(local.xy + direction * strength.x);
	// Equal strengths (a uniform condition) sample one point for all channels.
	if all(strength.yz == strength.xx) {
		return red;
	}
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
