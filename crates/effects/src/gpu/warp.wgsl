// `snapshot-warp()` pass (warp.rs), a spatial registered filter: v4 = the
// local target rect, v7 = progress, curvature.

fn snapshot_warp(device: vec2f) -> vec4f {
	let progress = clamp(fp.v[7].x, 0.0, 1.0);
	if progress <= 0.0 {
		return textureLoad(src, vec2i(device), 0);
	}
	if progress >= 1.0 || any(fp.v[3].zw <= vec2f(0.0)) {
		return vec4f(0.0);
	}
	let bounds = fp.v[3];
	let destination = fp.v[4];
	let local_position = spatial_local(device);
	if local_position.z <= 1e-6 {
		return vec4f(0.0);
	}
	let local = local_position.xy;
	let top = mix(bounds.y, destination.y, progress);
	let height = max(mix(bounds.w, max(destination.w, 0.0), progress), 1e-4);
	let v = (local.y - top) / height;
	// Vertical coverage is independent of the bend. Reject empty rows before
	// evaluating the bend or the horizontal projection, preserving the feather.
	let dy = spatial_device(local + vec2f(0.0, 1.0));
	if dy.z <= 1e-6 {
		return vec4f(0.0);
	}
	let extent_y = length(dy.xy - device) * height;
	let edge_y = clamp(min(v, 1.0 - v) * extent_y + 0.5, 0.0, 1.0);
	if edge_y <= 0.0 {
		return vec4f(0.0);
	}
	// Bend toward the nearest end of the destination as the material
	// narrows. The inverse map stays single-valued at every active time.
	// Zero curvature contributes exactly zero; the uniform branch skips its
	// trigonometry and throat calculation for straight contractions.
	var bend = progress;
	if fp.v[7].y != 0.0 {
		let destination_above = destination.y + destination.w * 0.5 < bounds.y + bounds.w * 0.5;
		let throat = smoothstep(0.0, 1.0, clamp(select(v, 1.0 - v, destination_above), 0.0, 1.0));
		bend = clamp(progress + fp.v[7].y * sin(3.14159265 * progress) * (2.0 * throat - 1.0), 0.0, 1.0);
	}
	let left = mix(bounds.x, destination.x, bend);
	let width = max(mix(bounds.z, max(destination.z, 0.0), bend), 1e-4);
	let u = (local.x - left) / width;
	let normalized = vec2f(u, v);
	let dx = spatial_device(local + vec2f(1.0, 0.0));
	if dx.z <= 1e-6 {
		return vec4f(0.0);
	}
	let extent_x = length(dx.xy - device) * width;
	let edge_x = clamp(min(u, 1.0 - u) * extent_x + 0.5, 0.0, 1.0);
	let coverage = edge_x * edge_y;
	if coverage <= 0.0 {
		return vec4f(0.0);
	}
	let source = bounds.xy + normalized * bounds.zw;
	return spatial_sample_local(source) * coverage;
}

fn filter_main(q: vec2i, pos: vec4f) -> vec4f {
	return snapshot_warp(pos.xy);
}
