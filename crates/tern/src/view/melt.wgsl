// The melt's filter pass ([`crate::view::melt`]), its strip math line for
// line as in `melt.rs`. v0 = (progress, strip width in logical px, the
// seed's low and high 16 bits); v14 = (used extent in device px, device px
// per logical px, passes). Each strip shifts down by its fall share of the
// height in whole px; what it left is transparent.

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

fn filter_main(q: vec2i, pos: vec4f) -> vec4f {
	let strip = max(fp.v[0].y * fp.v[14].z, 1.0);
	let seed = u32(fp.v[0].z) | (u32(fp.v[0].w) << 16u);
	let column = u32(pos.x / strip);
	let off = i32(ceil(melt_fall(column, fp.v[0].x, seed) * fp.v[14].y));
	let sy = q.y - off;
	if sy < 0 {
		return vec4f(0.0);
	}
	return textureLoad(src, vec2i(q.x, sy), 0);
}
