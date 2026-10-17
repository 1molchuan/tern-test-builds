// Full-target filter passes: blit, resample, separable Gaussian, color
// matrix, backdrop extraction, drop-shadow tint/merge, outline dilation,
// displacement and the melt wipe.

struct FParams {
	mode: u32,
	n: i32,
	flags: u32,
	pad: u32,
	v: array<vec4f, 15>,
};

@group(0) @binding(0) var<uniform> fp: FParams;
@group(0) @binding(1) var lin: sampler;
@group(0) @binding(5) var<storage, read> data: array<vec4f>;
@group(1) @binding(0) var src: texture_2d<f32>;
@group(2) @binding(0) var aux: texture_2d<f32>;

@vertex
fn vs_full(@builtin(vertex_index) v: u32) -> @builtin(position) vec4f {
	let x = f32((v << 1u) & 2u);
	let y = f32(v & 2u);
	return vec4f(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

fn copy_pixel(q: vec2i) -> vec4f {
	let origin = select(vec2i(0), vec2i(fp.v[0].xy), fp.mode == 18u);
	return textureLoad(src, q - origin, 0);
}

// COPY and COPY_OFFSET alone, for the full-screen presentation blit: keeps
// the large filter shader's register requirements out of that pass.
@fragment
fn fs_copy(@builtin(position) pos: vec4f) -> @location(0) vec4f {
	return copy_pixel(vec2i(pos.xy));
}

fn weight(i: i32) -> f32 {
	let k = u32(abs(i));
	var w = fp.v[1u + k / 4u];
	return w[k % 4u];
}

fn mirror(x: i32, n: i32) -> i32 {
	if n <= 1 {
		return 0;
	}
	let period = 2 * n;
	var m = x % period;
	if m < 0 {
		m += period;
	}
	if m >= n {
		m = period - 1 - m;
	}
	return m;
}

// Flags bit 1: a color matrix folded into this pass (columns v8..v11, bias
// v12) applied to its result, on unpremultiplied values.
fn post(c: vec4f) -> vec4f {
	if (fp.flags & 2u) == 0u {
		return c;
	}
	let m = mat4x4f(fp.v[8], fp.v[9], fp.v[10], fp.v[11]);
	let r = clamp(m * unpremul(c) + fp.v[12], vec4f(0.0), vec4f(1.0));
	return vec4f(r.rgb * r.a, r.a);
}

// The melt's strip math, line for line as in `melt.rs`.
const MELT_STAGGER: f32 = 0.45;
const MELT_KNOT: u32 = 8u;
const MELT_JITTER: f32 = 0.12;

fn melt_hash(x: u32) -> u32 {
	let s = x * 747796405u + 2891336453u;
	let w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;
	return (w >> 22u) ^ w;
}

fn melt_unit(x: u32) -> f32 {
	return f32(melt_hash(x) >> 8u) / 16777216.0;
}

fn melt_delay(column: u32, seed: u32) -> f32 {
	let s = melt_hash(seed);
	let knot = column / MELT_KNOT;
	let f = f32(column % MELT_KNOT) / f32(MELT_KNOT);
	let t = f * f * (3.0 - 2.0 * f);
	let a = melt_unit(knot + s);
	let b = melt_unit(knot + 1u + s);
	let wave = (b - a) * t + a;
	let jitter = melt_unit(column + melt_hash(s));
	return MELT_STAGGER * ((1.0 - MELT_JITTER) * wave + MELT_JITTER * jitter);
}

fn melt_fall(column: u32, progress: f32, seed: u32) -> f32 {
	let t = clamp((progress - melt_delay(column, seed)) / (1.0 - MELT_STAGGER), 0.0, 1.0);
	return t * t;
}

fn unpremul(c: vec4f) -> vec4f {
	if c.a <= 0.0 {
		return vec4f(0.0);
	}
	return vec4f(c.rgb / c.a, c.a);
}

// New spatial modes share the map displacement origin convention, with
// full planar homographies (inverse v8..10, forward v11..13) for perspective
// backdrops. v6.zw is the used extent, not the pooled texture allocation.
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
	let sample = shape_sample(u32(fp.n), local.xy);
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

fn ripple(device: vec2f) -> vec4f {
	let original = textureLoad(src, vec2i(device), 0);
	let speed = fp.v[7].z;
	if speed <= 0.0 || fp.v[4].z <= 0.0 || fp.v[4].w == 0.0 {
		return original;
	}
	let local = spatial_local(device);
	if local.z <= 1e-6 {
		return original;
	}
	let delta = local.xy - fp.v[4].xy;
	let distance = length(delta);
	let age = fp.v[4].z - distance / speed;
	if age <= 0.0 || distance <= 1e-6 {
		return original;
	}
	// Finite propagation and temporal decay from Apple's public WWDC24
	// ripple sample; no private filter behavior is assumed.
	let amount = fp.v[4].w * sin(fp.v[7].x * age) * exp(-max(fp.v[7].y, 0.0) * age);
	return spatial_sample_local(local.xy + delta * (amount / distance));
}

// v7.xy: the source texel holding the target's texel 0 (whole texels; zero
// unless the pass reads a crop of a larger texture in place).
fn variable_blur(device: vec2f) -> vec4f {
	let at = fp.v[7].xy;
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
	let amount = clamp(select(mask.a, mask.r, fp.v[4].y > 0.5), 0.0, 1.0);
	let projected_axis = spatial_device(local.xy + fp.v[4].zw);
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
	let step = fp.v[4].zw * (spacing / axis_length);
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
	// Bend toward the nearest end of the destination as the material
	// narrows. The inverse map stays single-valued at every active time.
	let destination_above = destination.y + destination.w * 0.5 < bounds.y + bounds.w * 0.5;
	let throat = smoothstep(0.0, 1.0, clamp(select(v, 1.0 - v, destination_above), 0.0, 1.0));
	let bend = clamp(progress + fp.v[7].y * sin(3.14159265 * progress) * (2.0 * throat - 1.0), 0.0, 1.0);
	let left = mix(bounds.x, destination.x, bend);
	let width = max(mix(bounds.z, max(destination.z, 0.0), bend), 1e-4);
	let u = (local.x - left) / width;
	let normalized = vec2f(u, v);
	let dx = spatial_device(local + vec2f(1.0, 0.0));
	let dy = spatial_device(local + vec2f(0.0, 1.0));
	if dx.z <= 1e-6 || dy.z <= 1e-6 {
		return vec4f(0.0);
	}
	let extent = vec2f(length(dx.xy - device) * width, length(dy.xy - device) * height);
	let edge = clamp(min(normalized, vec2f(1.0) - normalized) * extent + vec2f(0.5), vec2f(0.0), vec2f(1.0));
	let coverage = edge.x * edge.y;
	if coverage <= 0.0 {
		return vec4f(0.0);
	}
	let source = bounds.xy + normalized * bounds.zw;
	return spatial_sample_local(source) * coverage;
}

fn snapshot_dissolve(device: vec2f) -> vec4f {
	let progress = clamp(fp.v[4].x, 0.0, 1.0);
	let original = textureLoad(src, vec2i(device), 0);
	if progress <= 0.0 {
		return original;
	}
	if progress >= 1.0 {
		return vec4f(0.0);
	}
	// Seeded two-local-pixel grains stay attached to the snapshot under
	// scrolling, transforms and high-DPI rasterization.
	let local = spatial_local(device);
	if local.z <= 1e-6 {
		return original;
	}
	let cell = vec2i(floor(local.xy * 0.5));
	let key = bitcast<u32>(cell.x) ^ melt_hash(bitcast<u32>(cell.y)) ^ bitcast<u32>(fp.n);
	let noise = 0.035 + 0.93 * melt_unit(key);
	return original * smoothstep(progress - 0.035, progress + 0.035, noise);
}

@fragment
fn fs_filter(@builtin(position) pos: vec4f) -> @location(0) vec4f {
	let q = vec2i(pos.xy);
	switch fp.mode {
		// COPY
		case 0u: {
			return copy_pixel(q);
		}
		// COPY_OFFSET: v0.xy is the destination's content origin.
		case 18u: {
			return copy_pixel(q);
		}
		// RESAMPLE: v0 = (ratio.xy, offset.xy) in source px, v1.xy = source
		// used extent; flags bit 0 keeps taps inside it (clamp-to-edge).
		case 1u: {
			let dims = vec2f(textureDimensions(src));
			var sp = pos.xy * fp.v[0].xy + fp.v[0].zw;
			if (fp.flags & 1u) != 0u {
				sp = clamp(sp, vec2f(0.5), max(fp.v[1].xy - vec2f(0.5), vec2f(0.5)));
			}
			return post(textureSampleLevel(src, lin, sp / dims, 0.0));
		}
		// BLUR: v0 = (dir.xy, used extent.xy), n = radius, weights from v1,
		// flags bit 0 = clamp to edge (else transparent outside).
		case 2u: {
			let n = min(fp.n, i32(MAX_TAPS));
			if n <= 1 {
				let dir = vec2i(fp.v[0].xy);
				let ext = vec2i(fp.v[0].zw);
				let clamp_edges = (fp.flags & 1u) != 0u;
				var sum = vec4f(0.0);
				for (var i = -n; i <= n; i++) {
					var s = q + dir * i;
					if clamp_edges {
						s = clamp(s, vec2i(0), ext - vec2i(1));
					} else if any(s < vec2i(0)) || any(s >= ext) {
						continue;
					}
					sum += textureLoad(src, s, 0) * weight(i);
				}
				return sum;
			}
			let dir = vec2i(fp.v[0].xy);
			let ext = vec2i(fp.v[0].zw);
			let dims = vec2f(textureDimensions(src));
			let clamp_edges = (fp.flags & 1u) != 0u;
			var sum = vec4f(0.0);
			// Merge adjacent Gaussian taps with the linear sampler. Clamp to
			// the used extent, not the potentially larger pooled allocation.
			for (var i = -n; i <= n; i += 2) {
				let a = q + dir * i;
				let b = q + dir * (i + 1);
				var wa = weight(i);
				var wb = 0.0;
				if i < n { wb = weight(i + 1); }
				if !clamp_edges {
					wa = select(wa, 0.0, any(a < vec2i(0)) || any(a >= ext));
					wb = select(wb, 0.0, any(b < vec2i(0)) || any(b >= ext));
				}
				let w = wa + wb;
				let ca = vec2f(clamp(a, vec2i(0), ext - vec2i(1)));
				let cb = vec2f(clamp(b, vec2i(0), ext - vec2i(1)));
				let uv = (mix(ca, cb, wb / max(w, 1e-20)) + vec2f(0.5)) / dims;
				sum += textureSampleLevel(src, lin, uv, 0.0) * w;
			}
			return sum;
		}
		// SVG masks multiply luminance by opacity. Premultiplied RGB
		// already carries that product, including antialiased edge pixels.
		case 15u: {
			let color = textureLoad(src, q, 0);
			return vec4f(0.0, 0.0, 0.0, dot(color.rgb, vec3f(0.2126, 0.7152, 0.0722)));
		}
		// MATRIX: v0..v3 = matrix columns, v4 = bias, on unpremultiplied RGBA.
		case 3u: {
			let u = unpremul(textureLoad(src, q, 0));
			let m = mat4x4f(fp.v[0], fp.v[1], fp.v[2], fp.v[3]);
			let r = clamp(m * u + fp.v[4], vec4f(0.0), vec4f(1.0));
			return vec4f(r.rgb * r.a, r.a);
		}
		// EXTRACT: v0 = (region origin.xy, region size.xy) in the source,
		// v1 = (margin, slot origin.xy in the extracted atlas, downsampling
		// factor), v2.xy = slot extent (region plus margins). The margin
		// mirrors the region's edges; past the slot (its guard band) the
		// slot's edge repeats. With a factor f > 1 the target holds the atlas
		// box-filtered by f (each texel the mean of its f x f atlas texels).
		case 4u: {
			let origin = vec2i(fp.v[0].xy);
			let size = vec2i(fp.v[0].zw);
			let f = max(i32(fp.v[1].w), 1);
			// A folded color matrix clamps each input separately, so only
			// merge box taps when no matrix is present.
			if f > 1 && (f % 2) == 0 && (fp.flags & 2u) == 0u {
				let slot = vec2i(fp.v[1].yz);
				let extent = vec2i(fp.v[2].xy) - vec2i(1);
				let margin = vec2i(i32(fp.v[1].x));
				let dims = vec2f(textureDimensions(src));
				var box = vec4f(0.0);
				for (var dy = 0; dy < f; dy += 2) {
					for (var dx = 0; dx < f; dx += 2) {
						let p = q * f + vec2i(dx, dy) - slot;
						let a = clamp(p, vec2i(0), extent) - margin;
						let b = clamp(p + vec2i(1), vec2i(0), extent) - margin;
						let ma = vec2i(mirror(a.x, size.x), mirror(a.y, size.y));
						let mb = vec2i(mirror(b.x, size.x), mirror(b.y, size.y));
						let uv = (vec2f(origin) + vec2f(ma + mb) * 0.5 + vec2f(0.5)) / dims;
						box += textureSampleLevel(src, lin, uv, 0.0);
					}
				}
				return box * (4.0 / f32(f * f));
			}
			var sum = vec4f(0.0);
			for (var dy = 0; dy < f; dy++) {
				for (var dx = 0; dx < f; dx++) {
					let p = q * f + vec2i(dx, dy);
					let local = clamp(p - vec2i(fp.v[1].yz), vec2i(0), vec2i(fp.v[2].xy) - vec2i(1));
					let rel = local - vec2i(i32(fp.v[1].x));
					let m = vec2i(mirror(rel.x, size.x), mirror(rel.y, size.y));
					sum += post(textureLoad(src, origin + m, 0));
				}
			}
			return sum / f32(f * f);
		}
		// TINT: v0 = premultiplied color, times source alpha.
		case 5u: {
			return fp.v[0] * textureLoad(src, q, 0).a;
		}
		// MERGE: source over aux shifted by v0.xy device px.
		case 6u: {
			let s = textureLoad(src, q, 0);
			let dims = vec2f(textureDimensions(aux));
			let sh = textureSampleLevel(aux, lin, (pos.xy - fp.v[0].xy) / dims, 0.0);
			return s + sh * (1.0 - s.a);
		}
		// DISPLACE: v0 = parent->local linear (cols), v1.xy = translation,
		// v2 = local->parent linear (cols), v3 = map rect (local),
		// v4.xyz = per-channel scale (logical px), v5 = (texture origin in
		// parent device px, scale), v6.xy = parent logical origin.
		case 7u: {
			let pdev = fp.v[5].xy + pos.xy;
			let sc = fp.v[5].z;
			let pp = fp.v[6].xy + pdev / sc;
			let inv = mat2x2f(fp.v[0].xy, fp.v[0].zw);
			let lp = inv * pp + fp.v[1].xy;
			let muv = (lp - fp.v[3].xy) / fp.v[3].zw;
			let mp = unpremul(textureSampleLevel(aux, lin, muv, 0.0));
			let off = mp.xy - vec2f(0.5);
			let fwd = mat2x2f(fp.v[2].xy, fp.v[2].zw);
			let dims = vec2f(textureDimensions(src));
			let r = textureSampleLevel(src, lin, (pos.xy + fwd * (off * fp.v[4].x) * sc) / dims, 0.0);
			let gg = textureSampleLevel(src, lin, (pos.xy + fwd * (off * fp.v[4].y) * sc) / dims, 0.0);
			let b = textureSampleLevel(src, lin, (pos.xy + fwd * (off * fp.v[4].z) * sc) / dims, 0.0);
			let a = 1.0 - (1.0 - r.a) * (1.0 - gg.a) * (1.0 - b.a);
			return vec4f(r.r, gg.g, b.b, a);
		}
		// FILL: v0 = premultiplied color.
		case 8u: {
			return fp.v[0];
		}
		// MELT: v0 = (progress, strip width in device px, used extent height
		// in device px), n = seed bits. Each strip shifts down by its fall
		// share of the height in whole px; what it left is transparent.
		case 9u: {
			let column = u32(pos.x / fp.v[0].y);
			let off = i32(ceil(melt_fall(column, fp.v[0].x, bitcast<u32>(fp.n)) * fp.v[0].z));
			let sy = q.y - off;
			if sy < 0 {
				return vec4f(0.0);
			}
			return textureLoad(src, vec2i(q.x, sy), 0);
		}
		case 10u: {
			return analytic_lens(pos.xy);
		}
		case 11u: {
			return ripple(pos.xy);
		}
		case 12u: {
			return variable_blur(pos.xy);
		}
		case 13u: {
			return snapshot_warp(pos.xy);
		}
		case 14u: {
			return snapshot_dissolve(pos.xy);
		}
		// DILATE: one direction of the outline's square max filter on alpha.
		// v0 = (dir.xy, used extent.xy), n = radius in device px; taps past
		// the extent are transparent. Without flags bit 2 every channel
		// holds the window's max alpha; with it (the second pass) that alpha
		// is filled with v1 (premultiplied color) and aux, the filter's
		// source, is drawn over it. Flags bit 3 takes the window's least
		// alpha instead (MONOCHROME's first pass), taps past the extent
		// counting as 0.
		case 16u: {
			let dir = vec2i(fp.v[0].xy);
			let ext = vec2i(fp.v[0].zw);
			let n = i32(min(u32(max(fp.n, 0)), MAX_DILATE));
			if (fp.flags & 8u) != 0u {
				var least = 1.0;
				for (var i = -n; i <= n; i++) {
					let s = q + dir * i;
					var a = 0.0;
					if all(s >= vec2i(0)) && all(s < ext) {
						a = textureLoad(src, s, 0).a;
					}
					least = min(least, a);
				}
				return vec4f(least);
			}
			var m = 0.0;
			for (var i = -n; i <= n; i++) {
				let s = q + dir * i;
				if any(s < vec2i(0)) || any(s >= ext) {
					continue;
				}
				m = max(m, textureLoad(src, s, 0).a);
			}
			if (fp.flags & 4u) == 0u {
				return vec4f(m);
			}
			let s = textureLoad(aux, q, 0);
			return s + fp.v[1] * m * (1.0 - s.a);
		}
		// MONOCHROME: v0 = the ink (premultiplied), v1.x = knockout, v2.xy =
		// used extent, n = stroke in device px. Coverage is alpha less
		// knockout times the (unpremultiplied) luminance, so antialiased edges
		// keep their weight, dark parts take the full ink and light ones lose
		// that share of it; within n px of the silhouette's edge (alpha above
		// its neighborhood's least) the ink stays full. With a stroke, aux
		// holds each pixel's least alpha along its row (DILATE with flags
		// bit 3) and this pass takes the least of its column of those.
		case 17u: {
			let s = textureLoad(src, q, 0);
			let light = select(0.0, dot(s.rgb, vec3f(0.2126, 0.7152, 0.0722)) / s.a, s.a > 0.0);
			var cover = s.a * (1.0 - fp.v[1].x * clamp(light, 0.0, 1.0));
			let n = i32(min(u32(max(fp.n, 0)), MAX_DILATE));
			if n > 0 {
				let ext = vec2i(fp.v[2].xy);
				var least = s.a;
				for (var dy = -n; dy <= n; dy++) {
					let p = q + vec2i(0, dy);
					var a = 0.0;
					if all(p >= vec2i(0)) && all(p < ext) {
						a = textureLoad(aux, p, 0).a;
					}
					least = min(least, a);
				}
				cover = max(cover, s.a - least);
			}
			return fp.v[0] * cover;
		}
		default: {}
	}
	return vec4f(0.0);
}
