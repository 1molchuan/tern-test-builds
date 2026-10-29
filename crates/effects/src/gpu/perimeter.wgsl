// `perimeter-gradient()` paint (perimeter.rs): compiled into the primitive
// shader.

// Header: kind, stop count, phase, tiled; then rect, radii (two rows), tile
// rows and ordered stops (offset row, premultiplied color row).
fn perimeter_paint(base: u32, p: vec2f) -> vec4f {
	let header = data[base];
	let rect = data[base + 1u];
	let r0 = data[base + 2u];
	let r1 = data[base + 3u];
	var local = p;
	if header.w > 0.5 {
		let tile = paint_tile_local(p, data[base + 4u], data[base + 5u], true);
		if tile.z <= 0.0 {
			return vec4f(0.0);
		}
		local = tile.xy;
	}
	let at = border_perimeter(local, rect, r0, r1, vec4f(0.0));
	let lengths = perimeter_lengths(rect, r0, r1, vec4f(0.0));
	let total = dot(lengths, vec4f(1.0));
	var along = at.y;
	for (var i = 0u; i < u32(at.x); i++) {
		along += lengths[i];
	}
	var t = 0.0;
	if total > 1e-6 {
		t = fract(along / total + header.z);
	}
	return paint_stops(base + 6u, u32(header.y), t);
}

// The perimeter's rows follow the registered record's header row.
fn paint_main(pr: Prim, p: vec2f, fp: vec2f) -> vec4f {
	let base = pr.paint + 1u;
	if u32(data[base].y) == 0u {
		return vec4f(0.0);
	}
	return paint_dither(perimeter_paint(base, p), fp);
}
