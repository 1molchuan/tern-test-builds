//! Character and grapheme-cluster cell widths, kitty rules.
//!
//! Three questions decide how printed text reaches the grid:
//!
//! * [`char_width`] — how many cells one code point takes on its own: zero for
//!   combining marks, format characters, default-ignorables, controls and
//!   noncharacters; two for East Asian wide/fullwidth characters, emoji
//!   presentation and regional indicators; one otherwise. Ambiguous-width
//!   characters, private use and unassigned code points are all one cell wide,
//!   which is kitty's non-CJK default.
//! * [`Segmenter`] — whether a character joins the cell being built or starts a
//!   new one, i.e. UAX #29 extended grapheme clusters as kitty implements them:
//!   Hangul syllables, regional-indicator pairs, emoji ZWJ sequences, Indic
//!   conjuncts and the CR LF pair.
//! * [`cluster_width`] — the cells the finished cluster takes: the width of its
//!   first character, with U+FE0F adding a cell to a narrow emoji presentation
//!   base and U+FE0E removing one from a wide one.
//!
//! Widths come from [`xutf::width_char`]'s UAX #11 table, which already agrees
//! with kitty on wide/fullwidth = 2, ambiguous = 1 and private use = 1;
//! uses xutf's extended grapheme clusters ([`xutf::grapheme_indices_str`]),
//!
//! The integrator drives this per printed character, in this order:
//!
//! 1. `let continues = segmenter.step(c)`.
//! 2. If `continues` and the previous cell holds text, append `c` to that
//!    cell's cluster (the segmenter's answer decides *which* cell, the append
//!    is capped at [`MAX_CLUSTER_CHARS`]).
//! 3. Otherwise take `let width = char_width(c)`. A zero width character
//!    (`continues` may well be false: a soft hyphen or a lone combining mark
//!    breaks the cluster but still occupies no cell) is appended to the
//!    previous cell's cluster when there is one, and dropped when there is not.
//! 4. A width of one or two writes a new cell, whose cluster is the characters
//!    gathered since the last break; [`cluster_width`] gives the cells that
//!    cluster reserved, which differs from the first character's width only for
//!    the two variation selectors.

use std::cmp::Ordering;

/// combining characters can be appended to a cell.
pub(crate) const MAX_CLUSTER_CHARS: usize = 24;

/// The cells a lone code point occupies: 0, 1 or 2.
///
/// Zero covers combining marks and format characters (including the variation
/// selectors), default-ignorable code points, controls and noncharacters, all
/// of which kitty treats as adding nothing to a cell.
#[must_use]
pub(crate) fn char_width(c: char) -> u8 {
	let cp = c as u32;
	let block = (cp >> OVERRIDE_BLOCK_SHIFT) as usize;
	if OVERRIDE_BLOCKS[block / 64] >> (block % 64) & 1 != 0
		&& let Some(width) = range_lookup(&WIDTH_OVERRIDES, cp)
	{
		return width;
	}
	xutf::width_char(c).min(2) as u8
}

/// Code points per bit of [`OVERRIDE_BLOCKS`], as a shift.
const OVERRIDE_BLOCK_SHIFT: u32 = 12;

/// One bit per 4096 code points holding any of [`WIDTH_OVERRIDES`], so most
/// characters skip their binary search.
const OVERRIDE_BLOCKS: [u64; 5] = {
	let mut blocks = [0u64; 5];
	let mut i = 0;
	while i < WIDTH_OVERRIDES.len() {
		let (first, last, _) = WIDTH_OVERRIDES[i];
		let mut block = first >> OVERRIDE_BLOCK_SHIFT;
		while block <= last >> OVERRIDE_BLOCK_SHIFT {
			blocks[(block / 64) as usize] |= 1 << (block % 64);
			block += 1;
		}
		i += 1;
	}
	blocks
};

/// Whether `c` is one of the 26 regional indicator symbols (U+1F1E6…U+1F1FF),
/// which kitty pairs into flag clusters.
fn is_regional_indicator(c: char) -> bool {
	('\u{1f1e6}'..='\u{1f1ff}').contains(&c)
}

/// Whether `c` is a control character for segmentation, one of kitty's CR, LF
/// and Control classes: clusters break on both sides of these (UAX #29 GB4,
/// GB5, GB3).
fn in_control_class(c: char) -> bool {
	in_ranges(&CONTROL_CLASS, c as u32)
}

/// What the previous character left for kitty's regional-indicator rule; see
/// [`Segmenter::step`].
#[derive(Clone, Copy)]
enum Ri {
	/// The previous character was not a regional indicator.
	Other,
	/// The previous character was a regional indicator that started a cluster
	/// (its pair, if any, was already taken), so the next one starts a cluster
	/// too.
	Plain,
	/// The previous character was a regional indicator waiting for its pair.
	Pending,
}

/// Whether a variation selector can switch `c` between one and two cells,
/// presentation, plus the narrow emoji bases (`©`, the keycap bases, `❤`, …)
/// that U+FE0F widens.
///
/// The text path uses this for the variation selectors: U+FE0F widens a cell
/// whose last two characters are such a base and itself, U+FE0E narrows a
/// two-column one.
pub(crate) fn is_emoji_presentation_base(c: char) -> bool {
	in_ranges(&EMOJI_PRESENTATION_BASES, c as u32)
}

/// Splits the text printed at the cursor into cells.
///
/// One instance follows the cell currently being built: [`step`](Self::step)
/// is called for every character, including ones that break the cluster, and
/// the answer says whether the character continues the previous one's cell.
/// [`reset`](Self::reset) starts a new cell (a cursor move, an erase, …).
///
/// xutf's incremental [`xutf::Cluster`] follows the last UAX #29 cluster of
/// the characters stepped, so a character costs one table lookup and no
/// allocation.
pub(crate) struct Segmenter {
	cluster: Option<xutf::Cluster>,
	prev:    Option<char>,
	ri:      Ri,
}

impl Segmenter {
	/// A segmenter at the start of a cell.
	pub(crate) const fn new() -> Self {
		Self { cluster: None, prev: None, ri: Ri::Other }
	}

	/// Forget the cluster, ready for the first character of the next cell.
	pub(crate) const fn reset(&mut self) {
		self.cluster = None;
		self.prev = None;
		self.ri = Ri::Other;
	}

	/// Add `c`, returning whether it continues the cell being built (false:
	/// it starts a new one).
	///
	/// The first character of a cell always continues it: there is no break
	/// before the character that starts a cell.
	pub(crate) fn step(&mut self, c: char) -> bool {
		// A later character continues the cluster unless xutf starts a new
		// one with it: the last cluster of what was stepped, which kitty's
		// attaching a character that starts one anyway can leave behind a
		// few others.
		let base = match &mut self.cluster {
			None => {
				self.cluster = Some(xutf::Cluster::new(c));
				true
			},
			Some(cluster) => {
				cluster.push(c) || {
					*cluster = xutf::Cluster::new(c);
					false
				}
			},
		};
		let continues = if is_regional_indicator(c) {
			self.regional_indicator(base)
		} else {
			self.ri = Ri::Other;
			base
		};
		self.prev = Some(c);
		continues
	}

	/// kitty's regional-indicator rule, which its own segmenter implements by
	/// rewriting the indicator to a "waiting for its pair" state *inside* the
	/// branch that reacts to an indicator. A break caused earlier — by a
	/// control character before the indicator, or by a prepend character that
	/// the indicator joins — skips that branch, so the indicator starts the run
	/// unpaired and the pair forms one indicator later. UAX #29 instead counts
	/// the indicators of a run regardless of what opened it, which is what xutf
	/// implements, so the indicator decisions are made here instead.
	fn regional_indicator(&mut self, base: bool) -> bool {
		let (continues, next) = match self.ri {
			// The previous indicator waited for its pair.
			Ri::Pending => (true, Ri::Plain),
			// That pair was this one: a new pair starts after it.
			Ri::Plain => (false, Ri::Pending),
			Ri::Other if self.prev.is_none() => (true, Ri::Pending),
			// A prepend character joins the indicator without pairing it.
			Ri::Other if base => (true, Ri::Plain),
			// A control character before it breaks the run but leaves it
			// unpaired.
			Ri::Other if self.prev.is_some_and(in_control_class) => (false, Ri::Plain),
			// Anything else starts a run that pairs from here.
			Ri::Other => (false, Ri::Pending),
		};
		self.ri = next;
		continues
	}

	/// Whether `c` would continue the cell being built, without adding it.
	#[cfg(test)]
	fn peek(&mut self, c: char) -> bool {
		let (cluster, prev, ri) = (self.cluster, self.prev, self.ri);
		let continues = self.step(c);
		self.cluster = cluster;
		self.prev = prev;
		self.ri = ri;
		continues
	}
}

/// The cells the grapheme cluster `cluster` occupies: 0, 1 or 2.
///
/// This is the width of the cluster's first character — later characters of a
/// cluster never add a cell — except that U+FE0F turns a one-cell emoji
/// presentation base into a two-cell one and U+FE0E turns a two-cell one back
/// into a one-cell one. `cluster` is expected to be a single cluster, as
/// delimited by [`Segmenter`]; anything longer is reported as at most two
/// cells.
#[must_use]
pub(crate) fn cluster_width(cluster: &str) -> u8 {
	let mut segmenter = Segmenter::new();
	let mut prev = None;
	let mut prev_width = 0;
	let mut can_combine = false;
	let mut total: u8 = 0;
	for c in cluster.chars() {
		if segmenter.step(c) && can_combine {
			// A character that continues the cell adds nothing, but the two
			// variation selectors change the width of the base before them.
			match c {
				'\u{fe0f}' if prev.is_some_and(is_emoji_presentation_base) && prev_width == 1 => {
					total = (total + 1).min(2);
					prev_width = 2;
				},
				'\u{fe0e}' if prev.is_some_and(is_emoji_presentation_base) && prev_width == 2 => {
					total = total.saturating_sub(1);
					prev_width = 1;
				},
				'\u{fe0f}' | '\u{fe0e}' => prev_width = 0,
				_ => {},
			}
		} else {
			prev_width = char_width(c);
			total = (total + prev_width).min(2);
			can_combine = true;
		}
		prev = Some(c);
	}
	total.min(2)
}

/// The value of the sorted, disjoint `(first, last, value)` range containing
/// `cp`, if any.
fn range_lookup<T: Copy>(table: &[(u32, u32, T)], cp: u32) -> Option<T> {
	let cmp = |&(first, last, _)| {
		if cp < first {
			Ordering::Greater
		} else if cp > last {
			Ordering::Less
		} else {
			Ordering::Equal
		}
	};
	table.binary_search_by(cmp).ok().map(|i| table[i].2)
}

/// Whether `cp` falls inside a range of the sorted, disjoint table.
fn in_ranges(table: &[(u32, u32)], cp: u32) -> bool {
	let cmp = |&(first, last)| {
		if cp < first {
			Ordering::Greater
		} else if cp > last {
			Ordering::Less
		} else {
			Ordering::Equal
		}
	};
	table.binary_search_by(cmp).is_ok()
}

/// Code points whose width kitty reports differently from
/// [`xutf::width_char`], as `(first, last, cells)`, sorted and disjoint.
///
/// Derived by comparing kitty's own width table (Unicode 17.0.0, the version
/// its generated `char-props-data.h` carries) with xutf's, which tracks the
/// same Unicode version:
///
///   folds `Mn`, `Mc` and `Me` alike into its zero width combining set; the
///   Tifinagh consonant joiner U+2D7F; the `Cf` prepended concatenation marks
///   (U+0600…U+0604, U+06DD, U+110BD, U+110CD), interlinear annotation
///   characters (U+FFF9…U+FFFB) and Egyptian hieroglyph format controls
///   (U+13430…U+1343F); and the noncharacters (U+FDD0…U+FDEF and the last two
///   code points of every plane), which kitty rejects as invalid. xutf counts
///   all of these as one cell.
/// * `1` — the conjoining Hangul jamo vowels and trailing consonants
///   (U+1161…U+11FF, U+D7B0…U+D7C6 and U+D7CB…U+D7FB), the letters with the
///   Prepend grapheme break property (U+0D4E, U+111C2/U+111C3, U+113D1,
///   U+1193F, U+11941, U+11A84…U+11A89, U+11D46, U+11F02), U+A8FA and
///   U+FF9E/U+FF9F, all of which xutf counts as zero width, plus U+17A4, which
///   it gives two cells.
/// * `2` — the regional indicators (U+1F1E6…U+1F1FF) and the emoji modifier
///   bases without emoji presentation (U+261D, U+26F9, U+270C/U+270D,
///   U+1F3CB/U+1F3CC, U+1F574/U+1F575, U+1F590), which xutf gives one cell, and
///   the East Asian wide characters xutf counts as zero width: the marks
///   U+302A…U+302F, U+3099/U+309A, U+16FE4 and U+16FF0/U+16FF1, and the Hangul
///   filler U+3164. kitty makes these two cells wide before it applies its
///   combining rule, so the wide width wins.
///
/// If xutf is upgraded, these ranges must be re-derived.
const WIDTH_OVERRIDES: [(u32, u32, u8); 219] = [
	(0x600, 0x604, 0),
	(0x6dd, 0x6dd, 0),
	(0x903, 0x903, 0),
	(0x93b, 0x93b, 0),
	(0x93e, 0x940, 0),
	(0x949, 0x94c, 0),
	(0x94e, 0x94f, 0),
	(0x982, 0x983, 0),
	(0x9bf, 0x9c0, 0),
	(0x9c7, 0x9c8, 0),
	(0x9cb, 0x9cc, 0),
	(0xa03, 0xa03, 0),
	(0xa3e, 0xa40, 0),
	(0xa83, 0xa83, 0),
	(0xabe, 0xac0, 0),
	(0xac9, 0xac9, 0),
	(0xacb, 0xacc, 0),
	(0xb02, 0xb03, 0),
	(0xb40, 0xb40, 0),
	(0xb47, 0xb48, 0),
	(0xb4b, 0xb4c, 0),
	(0xbbf, 0xbbf, 0),
	(0xbc1, 0xbc2, 0),
	(0xbc6, 0xbc8, 0),
	(0xbca, 0xbcc, 0),
	(0xc01, 0xc03, 0),
	(0xc41, 0xc44, 0),
	(0xc82, 0xc83, 0),
	(0xcbe, 0xcbe, 0),
	(0xcc1, 0xcc1, 0),
	(0xcc3, 0xcc4, 0),
	(0xcf3, 0xcf3, 0),
	(0xd02, 0xd03, 0),
	(0xd3f, 0xd40, 0),
	(0xd46, 0xd48, 0),
	(0xd4a, 0xd4c, 0),
	(0xd4e, 0xd4e, 1),
	(0xd82, 0xd83, 0),
	(0xdd0, 0xdd1, 0),
	(0xdd8, 0xdde, 0),
	(0xdf2, 0xdf3, 0),
	(0xf3e, 0xf3f, 0),
	(0xf7f, 0xf7f, 0),
	(0x102b, 0x102c, 0),
	(0x1031, 0x1031, 0),
	(0x1038, 0x1038, 0),
	(0x103b, 0x103c, 0),
	(0x1056, 0x1057, 0),
	(0x1062, 0x1064, 0),
	(0x1067, 0x106d, 0),
	(0x1083, 0x1084, 0),
	(0x1087, 0x108c, 0),
	(0x108f, 0x108f, 0),
	(0x109a, 0x109c, 0),
	(0x1161, 0x11ff, 1),
	(0x17a4, 0x17a4, 1),
	(0x17b6, 0x17b6, 0),
	(0x17be, 0x17c5, 0),
	(0x17c7, 0x17c8, 0),
	(0x1923, 0x1926, 0),
	(0x1929, 0x192b, 0),
	(0x1930, 0x1931, 0),
	(0x1933, 0x1938, 0),
	(0x1a19, 0x1a1a, 0),
	(0x1a55, 0x1a55, 0),
	(0x1a57, 0x1a57, 0),
	(0x1a61, 0x1a61, 0),
	(0x1a63, 0x1a64, 0),
	(0x1a6d, 0x1a72, 0),
	(0x1b04, 0x1b04, 0),
	(0x1b3e, 0x1b41, 0),
	(0x1b82, 0x1b82, 0),
	(0x1ba1, 0x1ba1, 0),
	(0x1ba6, 0x1ba7, 0),
	(0x1be7, 0x1be7, 0),
	(0x1bea, 0x1bec, 0),
	(0x1bee, 0x1bee, 0),
	(0x1c24, 0x1c2b, 0),
	(0x1c34, 0x1c35, 0),
	(0x1ce1, 0x1ce1, 0),
	(0x1cf7, 0x1cf7, 0),
	(0x261d, 0x261d, 2),
	(0x26f9, 0x26f9, 2),
	(0x270c, 0x270d, 2),
	(0x2d7f, 0x2d7f, 0),
	(0x302a, 0x302f, 2),
	(0x3099, 0x309a, 2),
	(0x3164, 0x3164, 2),
	(0xa823, 0xa824, 0),
	(0xa827, 0xa827, 0),
	(0xa880, 0xa881, 0),
	(0xa8b4, 0xa8c3, 0),
	(0xa8fa, 0xa8fa, 1),
	(0xa952, 0xa952, 0),
	(0xa983, 0xa983, 0),
	(0xa9b4, 0xa9b5, 0),
	(0xa9ba, 0xa9bb, 0),
	(0xa9be, 0xa9bf, 0),
	(0xaa2f, 0xaa30, 0),
	(0xaa33, 0xaa34, 0),
	(0xaa4d, 0xaa4d, 0),
	(0xaa7b, 0xaa7b, 0),
	(0xaa7d, 0xaa7d, 0),
	(0xaaeb, 0xaaeb, 0),
	(0xaaee, 0xaaef, 0),
	(0xaaf5, 0xaaf5, 0),
	(0xabe3, 0xabe4, 0),
	(0xabe6, 0xabe7, 0),
	(0xabe9, 0xabea, 0),
	(0xabec, 0xabec, 0),
	(0xd7b0, 0xd7c6, 1),
	(0xd7cb, 0xd7fb, 1),
	(0xfdd0, 0xfdef, 0),
	(0xff9e, 0xff9f, 1),
	(0xfff9, 0xfffb, 0),
	(0xfffe, 0xffff, 0),
	(0x11000, 0x11000, 0),
	(0x11002, 0x11002, 0),
	(0x11082, 0x11082, 0),
	(0x110b0, 0x110b2, 0),
	(0x110b7, 0x110b8, 0),
	(0x110bd, 0x110bd, 0),
	(0x110cd, 0x110cd, 0),
	(0x1112c, 0x1112c, 0),
	(0x11145, 0x11146, 0),
	(0x11182, 0x11182, 0),
	(0x111b3, 0x111b5, 0),
	(0x111bf, 0x111bf, 0),
	(0x111c2, 0x111c3, 1),
	(0x111ce, 0x111ce, 0),
	(0x1122c, 0x1122e, 0),
	(0x11232, 0x11233, 0),
	(0x112e0, 0x112e2, 0),
	(0x11302, 0x11303, 0),
	(0x1133f, 0x1133f, 0),
	(0x11341, 0x11344, 0),
	(0x11347, 0x11348, 0),
	(0x1134b, 0x1134c, 0),
	(0x11362, 0x11363, 0),
	(0x113b9, 0x113ba, 0),
	(0x113ca, 0x113ca, 0),
	(0x113cc, 0x113cd, 0),
	(0x113d1, 0x113d1, 1),
	(0x11435, 0x11437, 0),
	(0x11440, 0x11441, 0),
	(0x11445, 0x11445, 0),
	(0x114b1, 0x114b2, 0),
	(0x114b9, 0x114b9, 0),
	(0x114bb, 0x114bc, 0),
	(0x114be, 0x114be, 0),
	(0x114c1, 0x114c1, 0),
	(0x115b0, 0x115b1, 0),
	(0x115b8, 0x115bb, 0),
	(0x115be, 0x115be, 0),
	(0x11630, 0x11632, 0),
	(0x1163b, 0x1163c, 0),
	(0x1163e, 0x1163e, 0),
	(0x116ac, 0x116ac, 0),
	(0x116ae, 0x116af, 0),
	(0x1171e, 0x1171e, 0),
	(0x11720, 0x11721, 0),
	(0x11726, 0x11726, 0),
	(0x1182c, 0x1182e, 0),
	(0x11838, 0x11838, 0),
	(0x11931, 0x11935, 0),
	(0x11937, 0x11938, 0),
	(0x1193f, 0x1193f, 1),
	(0x11940, 0x11940, 0),
	(0x11941, 0x11941, 1),
	(0x11942, 0x11942, 0),
	(0x119d1, 0x119d3, 0),
	(0x119dc, 0x119df, 0),
	(0x119e4, 0x119e4, 0),
	(0x11a39, 0x11a39, 0),
	(0x11a57, 0x11a58, 0),
	(0x11a84, 0x11a89, 1),
	(0x11a97, 0x11a97, 0),
	(0x11b61, 0x11b61, 0),
	(0x11b65, 0x11b65, 0),
	(0x11b67, 0x11b67, 0),
	(0x11c2f, 0x11c2f, 0),
	(0x11c3e, 0x11c3e, 0),
	(0x11ca9, 0x11ca9, 0),
	(0x11cb1, 0x11cb1, 0),
	(0x11cb4, 0x11cb4, 0),
	(0x11d46, 0x11d46, 1),
	(0x11d8a, 0x11d8e, 0),
	(0x11d93, 0x11d94, 0),
	(0x11d96, 0x11d96, 0),
	(0x11ef5, 0x11ef6, 0),
	(0x11f02, 0x11f02, 1),
	(0x11f03, 0x11f03, 0),
	(0x11f34, 0x11f35, 0),
	(0x11f3e, 0x11f3f, 0),
	(0x13430, 0x1343f, 0),
	(0x1612a, 0x1612c, 0),
	(0x16f51, 0x16f87, 0),
	(0x16fe4, 0x16fe4, 2),
	(0x16ff0, 0x16ff1, 2),
	(0x1f1e6, 0x1f1ff, 2),
	(0x1f3cb, 0x1f3cc, 2),
	(0x1f574, 0x1f575, 2),
	(0x1f590, 0x1f590, 2),
	(0x1fffe, 0x1ffff, 0),
	(0x2fffe, 0x2ffff, 0),
	(0x3fffe, 0x3ffff, 0),
	(0x4fffe, 0x4ffff, 0),
	(0x5fffe, 0x5ffff, 0),
	(0x6fffe, 0x6ffff, 0),
	(0x7fffe, 0x7ffff, 0),
	(0x8fffe, 0x8ffff, 0),
	(0x9fffe, 0x9ffff, 0),
	(0xafffe, 0xaffff, 0),
	(0xbfffe, 0xbffff, 0),
	(0xcfffe, 0xcffff, 0),
	(0xdfffe, 0xdffff, 0),
	(0xefffe, 0xeffff, 0),
	(0xffffe, 0xfffff, 0),
	(0x10fffe, 0x10ffff, 0),
];

/// disjoint `(first, last)` ranges: those it would render with an emoji
/// presentation, together with the narrow emoji bases (U+0023, U+002A, the
/// digits, `©`, `®`, `™`, the arrows, the keycap bases, U+2764, …) that U+FE0F
/// widens. Taken from the same generated table as [`WIDTH_OVERRIDES`].
const EMOJI_PRESENTATION_BASES: [(u32, u32); 151] = [
	(0x23, 0x23),
	(0x2a, 0x2a),
	(0x30, 0x39),
	(0xa9, 0xa9),
	(0xae, 0xae),
	(0x203c, 0x203c),
	(0x2049, 0x2049),
	(0x2122, 0x2122),
	(0x2139, 0x2139),
	(0x2194, 0x2199),
	(0x21a9, 0x21aa),
	(0x231a, 0x231b),
	(0x2328, 0x2328),
	(0x23cf, 0x23cf),
	(0x23e9, 0x23f3),
	(0x23f8, 0x23fa),
	(0x24c2, 0x24c2),
	(0x25aa, 0x25ab),
	(0x25b6, 0x25b6),
	(0x25c0, 0x25c0),
	(0x25fb, 0x25fe),
	(0x2600, 0x2604),
	(0x260e, 0x260e),
	(0x2611, 0x2611),
	(0x2614, 0x2615),
	(0x2618, 0x2618),
	(0x261d, 0x261d),
	(0x2620, 0x2620),
	(0x2622, 0x2623),
	(0x2626, 0x2626),
	(0x262a, 0x262a),
	(0x262e, 0x262f),
	(0x2638, 0x263a),
	(0x2640, 0x2640),
	(0x2642, 0x2642),
	(0x2648, 0x2653),
	(0x265f, 0x2660),
	(0x2663, 0x2663),
	(0x2665, 0x2666),
	(0x2668, 0x2668),
	(0x267b, 0x267b),
	(0x267e, 0x267f),
	(0x2692, 0x2697),
	(0x2699, 0x2699),
	(0x269b, 0x269c),
	(0x26a0, 0x26a1),
	(0x26a7, 0x26a7),
	(0x26aa, 0x26ab),
	(0x26b0, 0x26b1),
	(0x26bd, 0x26be),
	(0x26c4, 0x26c5),
	(0x26c8, 0x26c8),
	(0x26ce, 0x26cf),
	(0x26d1, 0x26d1),
	(0x26d3, 0x26d4),
	(0x26e9, 0x26ea),
	(0x26f0, 0x26f5),
	(0x26f7, 0x26fa),
	(0x26fd, 0x26fd),
	(0x2702, 0x2702),
	(0x2705, 0x2705),
	(0x2708, 0x270d),
	(0x270f, 0x270f),
	(0x2712, 0x2712),
	(0x2714, 0x2714),
	(0x2716, 0x2716),
	(0x271d, 0x271d),
	(0x2721, 0x2721),
	(0x2728, 0x2728),
	(0x2733, 0x2734),
	(0x2744, 0x2744),
	(0x2747, 0x2747),
	(0x274c, 0x274c),
	(0x274e, 0x274e),
	(0x2753, 0x2755),
	(0x2757, 0x2757),
	(0x2763, 0x2764),
	(0x2795, 0x2797),
	(0x27a1, 0x27a1),
	(0x27b0, 0x27b0),
	(0x27bf, 0x27bf),
	(0x2934, 0x2935),
	(0x2b05, 0x2b07),
	(0x2b1b, 0x2b1c),
	(0x2b50, 0x2b50),
	(0x2b55, 0x2b55),
	(0x3030, 0x3030),
	(0x303d, 0x303d),
	(0x3297, 0x3297),
	(0x3299, 0x3299),
	(0x1f004, 0x1f004),
	(0x1f0cf, 0x1f0cf),
	(0x1f170, 0x1f171),
	(0x1f17e, 0x1f17f),
	(0x1f18e, 0x1f18e),
	(0x1f191, 0x1f19a),
	(0x1f1e6, 0x1f1ff),
	(0x1f201, 0x1f202),
	(0x1f21a, 0x1f21a),
	(0x1f22f, 0x1f22f),
	(0x1f232, 0x1f23a),
	(0x1f250, 0x1f251),
	(0x1f300, 0x1f321),
	(0x1f324, 0x1f393),
	(0x1f396, 0x1f397),
	(0x1f399, 0x1f39b),
	(0x1f39e, 0x1f3f0),
	(0x1f3f3, 0x1f3f5),
	(0x1f3f7, 0x1f4fd),
	(0x1f4ff, 0x1f53d),
	(0x1f549, 0x1f54e),
	(0x1f550, 0x1f567),
	(0x1f56f, 0x1f570),
	(0x1f573, 0x1f57a),
	(0x1f587, 0x1f587),
	(0x1f58a, 0x1f58d),
	(0x1f590, 0x1f590),
	(0x1f595, 0x1f596),
	(0x1f5a4, 0x1f5a5),
	(0x1f5a8, 0x1f5a8),
	(0x1f5b1, 0x1f5b2),
	(0x1f5bc, 0x1f5bc),
	(0x1f5c2, 0x1f5c4),
	(0x1f5d1, 0x1f5d3),
	(0x1f5dc, 0x1f5de),
	(0x1f5e1, 0x1f5e1),
	(0x1f5e3, 0x1f5e3),
	(0x1f5e8, 0x1f5e8),
	(0x1f5ef, 0x1f5ef),
	(0x1f5f3, 0x1f5f3),
	(0x1f5fa, 0x1f64f),
	(0x1f680, 0x1f6c5),
	(0x1f6cb, 0x1f6d2),
	(0x1f6d5, 0x1f6d8),
	(0x1f6dc, 0x1f6e5),
	(0x1f6e9, 0x1f6e9),
	(0x1f6eb, 0x1f6ec),
	(0x1f6f0, 0x1f6f0),
	(0x1f6f3, 0x1f6fc),
	(0x1f7e0, 0x1f7eb),
	(0x1f7f0, 0x1f7f0),
	(0x1f90c, 0x1f93a),
	(0x1f93c, 0x1f945),
	(0x1f947, 0x1f9ff),
	(0x1fa70, 0x1fa7c),
	(0x1fa80, 0x1fa8a),
	(0x1fa8e, 0x1fac6),
	(0x1fac8, 0x1fac8),
	(0x1facd, 0x1fadc),
	(0x1fadf, 0x1faea),
	(0x1faef, 0x1faf8),
];

/// kitty's CR, LF and Control grapheme break classes, as sorted, disjoint
/// `(first, last)` ranges: the C0 and C1 controls (CR and LF among them), the
/// `Cf` format characters, the line and paragraph separators, and the tag and
/// other default-ignorable ranges — without U+200C and U+200D (which extend a
/// cluster) and the prepend characters. Only kitty's regional-indicator rule
/// needs them; taken from the same generated table as [`WIDTH_OVERRIDES`].
const CONTROL_CLASS: [(u32, u32); 17] = [
	(0x0, 0x1f),
	(0x7f, 0x9f),
	(0xad, 0xad),
	(0x61c, 0x61c),
	(0x180e, 0x180e),
	(0x200b, 0x200b),
	(0x200e, 0x200f),
	(0x2028, 0x202e),
	(0x2060, 0x206f),
	(0xfeff, 0xfeff),
	(0xfff0, 0xfffb),
	(0x13430, 0x1343f),
	(0x1bca0, 0x1bca3),
	(0x1d173, 0x1d17a),
	(0xe0000, 0xe001f),
	(0xe0080, 0xe00ff),
	(0xe01f0, 0xe0fff),
];

#[cfg(test)]
mod tests {
	use super::*;

	/// The characters the tests build clusters from, spelled out.
	const A: char = 'a';
	const COMBINING_ACUTE: char = '\u{301}';
	const SOFT_HYPHEN: char = '\u{ad}';
	const VS15: char = '\u{fe0e}';
	const VS16: char = '\u{fe0f}';
	const ZWJ: char = '\u{200d}';
	const HEART: char = '\u{2764}';
	const GRINNING: char = '\u{1f600}';

	/// The cells `s` takes, after checking that it is a single cluster.
	fn cells(s: &str) -> u8 {
		assert_eq!(clusters(s).len(), 1, "{s:?} is not one cluster");
		cluster_width(s)
	}

	/// The clusters `s` splits into.
	fn clusters(s: &str) -> Vec<String> {
		let mut segmenter = Segmenter::new();
		let mut out: Vec<String> = Vec::new();
		for c in s.chars() {
			if !segmenter.step(c) || out.is_empty() {
				out.push(String::new());
			}
			out.last_mut().unwrap().push(c);
		}
		out
	}

	/// Whether `c` continues the grapheme cluster `cluster` rather than
	/// starting a new cell, per kitty's segmentation: the cluster is replayed
	/// through [`Segmenter::step`] so the state the decisions depend on is
	/// rebuilt. An empty cluster is the state before a cell's first character,
	/// which always continues.
	fn continues_cluster(cluster: &str, c: char) -> bool {
		if cluster.is_empty() {
			return true;
		}
		let mut segmenter = Segmenter::new();
		for ch in cluster.chars() {
			segmenter.step(ch);
		}
		segmenter.step(c)
	}

	#[test]
	fn single_character_widths() {
		assert_eq!(char_width(A), 1);
		assert_eq!(char_width(' '), 1);
		// Combining marks, format characters and the variation selectors take
		// no cell.
		assert_eq!(char_width(COMBINING_ACUTE), 0);
		assert_eq!(char_width(SOFT_HYPHEN), 0);
		assert_eq!(char_width(VS16), 0);
		assert_eq!(char_width(VS15), 0);
		assert_eq!(char_width('\u{200b}'), 0); // zero width space
		// Controls and delete.
		assert_eq!(char_width('\0'), 0);
		assert_eq!(char_width('\u{1b}'), 0);
		assert_eq!(char_width('\u{7f}'), 0);
		assert_eq!(char_width('\u{85}'), 0);
		// Noncharacters are invalid, not one cell.
		assert_eq!(char_width('\u{fdd0}'), 0);
		assert_eq!(char_width('\u{fffe}'), 0);
		assert_eq!(char_width('\u{1fffe}'), 0);
		// CJK ideographs and fullwidth forms.
		assert_eq!(char_width('\u{4e00}'), 2);
		assert_eq!(char_width('\u{ff21}'), 2);
		assert_eq!(char_width('\u{3000}'), 2);
		// Ambiguous width is one cell outside a CJK context.
		assert_eq!(char_width('\u{a1}'), 1);
		assert_eq!(char_width('\u{2018}'), 1);
		// Private use (including kitty's image placeholder) and unassigned.
		assert_eq!(char_width('\u{e000}'), 1);
		assert_eq!(char_width('\u{10eeee}'), 1);
		assert_eq!(char_width('\u{378}'), 1);
	}

	#[test]
	fn emoji_widths() {
		assert_eq!(char_width(GRINNING), 2);
		assert_eq!(char_width(HEART), 1); // text presentation until U+FE0F
		assert_eq!(char_width('\u{a9}'), 1); // © stays narrow
		assert_eq!(char_width('9'), 1); // a keycap base
		assert_eq!(char_width('\u{261d}'), 2); // emoji presentation, East Asian neutral
		assert_eq!(char_width('\u{1f3fb}'), 2); // a skin tone modifier alone
		assert_eq!(char_width('\u{1f1e6}'), 2); // a regional indicator alone
	}

	#[test]
	fn hangul_and_indic_widths() {
		// The Hangul jamo vowels and trailing consonants are one cell wide,
		// though xutf counts them as zero.
		assert_eq!(char_width('\u{1161}'), 1);
		assert_eq!(char_width('\u{11a8}'), 1);
		assert_eq!(char_width('\u{1100}'), 2);
		// Spacing combining marks and the Indic virama take no cell.
		assert_eq!(char_width('\u{93e}'), 0);
		assert_eq!(char_width('\u{94d}'), 0);
	}

	#[test]
	fn ascii_and_combining_clusters() {
		assert_eq!(cells(&A.to_string()), 1);
		assert_eq!(cells(&format!("{A}{COMBINING_ACUTE}")), 1); // á
		assert_eq!(cells(&COMBINING_ACUTE.to_string()), 0); // a lone combining mark
		assert!(continues_cluster(&A.to_string(), COMBINING_ACUTE));
		assert!(!continues_cluster(&A.to_string(), 'b'));
		assert!(continues_cluster("", 'b')); // the first character of a cell
	}

	#[test]
	fn zwj_family_emoji_is_one_cluster() {
		let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
		let man = '\u{1f468}';
		let woman = '\u{1f469}';
		assert_eq!(cells(family), 2);
		assert!(continues_cluster(&format!("{man}{ZWJ}"), ZWJ));
		assert!(continues_cluster(&format!("{man}{ZWJ}"), woman));
		// A pictograph after a ZWJ only joins when a pictograph leads it.
		assert!(!continues_cluster(&format!("{A}{ZWJ}"), woman));
	}

	#[test]
	fn regional_indicator_pairs() {
		let (u, s, a) = ('\u{1f1fa}', '\u{1f1f8}', '\u{1f1e6}');
		let flag = format!("{u}{s}");
		assert_eq!(cells(&flag), 2);
		assert!(continues_cluster(&u.to_string(), s));
		// A third regional indicator starts a new cluster.
		assert!(!continues_cluster(&flag, a));
		let mut segmenter = Segmenter::new();
		for c in flag.chars() {
			segmenter.step(c);
		}
		assert!(!segmenter.step(a));
		assert!(segmenter.peek(a)); // the pair after the odd one begins again
	}

	#[test]
	fn variation_selectors() {
		// Emoji presentation makes a narrow emoji base two cells wide.
		assert_eq!(cells(&format!("{HEART}{VS16}")), 2);
		assert_eq!(cells(&format!("#{VS16}")), 2); // a keycap base
		// Text presentation takes a wide emoji back to one cell.
		assert_eq!(cells(&format!("{GRINNING}{VS15}")), 1);
		// Neither selector changes a base that is not an emoji base…
		assert_eq!(cells(&format!("{A}{VS16}")), 1);
		assert_eq!(cells(&format!("{A}{VS15}")), 1);
		// …nor widens an already wide emoji base.
		assert_eq!(cells(&format!("{GRINNING}{VS16}")), 2);
		// A lone selector takes no cell of its own.
		assert_eq!(cells(&VS16.to_string()), 0);
		assert!(continues_cluster(&HEART.to_string(), VS16));
		assert!(continues_cluster(&GRINNING.to_string(), VS15));
	}

	#[test]
	fn regional_indicator_runs_follow_kitty() {
		let (u, s, a) = ('\u{1f1fa}', '\u{1f1f8}', '\u{1f1e6}');
		// A run starting a cell pairs from its first indicator.
		let run = clusters(&format!("{u}{s}{a}"));
		assert_eq!(run, [format!("{u}{s}"), a.to_string()]);
		assert_eq!(cluster_width(&run[0]), 2);
		// A run opening after a control character starts unpaired: kitty breaks
		// before the second indicator and pairs the second with the third.
		let after_cr = clusters(&format!("\r{u}{s}{a}"));
		assert_eq!(after_cr, ["\r".to_string(), u.to_string(), format!("{s}{a}")]);
		assert_eq!(cluster_width(&after_cr[1]), 2);
		assert_eq!(cluster_width(&after_cr[2]), 2);
		// A prepend character joins the first indicator without pairing it.
		let after_prepend = clusters(&format!("\u{600}{u}{s}"));
		assert_eq!(after_prepend, [format!("\u{600}{u}"), s.to_string()]);
	}

	#[test]
	fn skin_tone_modifier_stays_in_the_cluster() {
		let (thumbs_up, tone) = ('\u{1f44d}', '\u{1f3fb}');
		assert_eq!(cells(&format!("{thumbs_up}{tone}")), 2);
		assert!(continues_cluster(&thumbs_up.to_string(), tone));
	}

	#[test]
	fn hangul_syllable_cluster() {
		let (l, v, t) = ('\u{1100}', '\u{1161}', '\u{11a8}');
		assert_eq!(cells(&format!("{l}{v}{t}")), 2);
		assert!(continues_cluster(&l.to_string(), v));
		assert!(continues_cluster(&format!("{l}{v}"), t));
		// A vowel after a trailing consonant starts a new cluster.
		assert!(!continues_cluster(&t.to_string(), v));
	}

	#[test]
	fn devanagari_conjuncts() {
		let (ka, virama, ssa) = ('\u{915}', '\u{94d}', '\u{937}');
		let conjunct = format!("{ka}{virama}{ssa}");
		assert_eq!(cells(&conjunct), 1);
		assert!(continues_cluster(&format!("{ka}{virama}"), ssa));
		// The linker needs a consonant before it.
		assert!(!continues_cluster(&format!("{A}{virama}"), ssa));
		// An independent vowel starts a new cluster.
		assert!(!continues_cluster(&conjunct, '\u{905}'));
	}

	#[test]
	fn crlf_prepend_and_zero_width_breaks() {
		// CR LF is one cluster.
		assert!(continues_cluster("\r", '\n'));
		assert!(!continues_cluster("\n", '\r'));
		assert_eq!(cells("\r\n"), 0);
		// A soft hyphen is a control character for segmentation: it breaks the
		// cluster on both sides, then takes no cell.
		assert!(!continues_cluster(" ", SOFT_HYPHEN));
		assert!(!continues_cluster(&SOFT_HYPHEN.to_string(), ' '));
		assert_eq!(char_width(SOFT_HYPHEN), 0);
		// A prepend character joins what follows it, but not what precedes it,
		// and takes no cell.
		assert!(continues_cluster("\u{600}", A));
		assert!(!continues_cluster(&A.to_string(), '\u{600}'));
		assert_eq!(char_width('\u{600}'), 0);
	}

	#[test]
	fn segmenter_splits_a_run_like_the_free_function() {
		let text = format!("{A}{COMBINING_ACUTE}\u{301}{GRINNING}{ZWJ}\u{1f469}\u{1f1fa}\u{1f1f8}");
		let parts = clusters(&text);
		// The two acutes, the couple, then the flag.
		assert_eq!(parts.len(), 3);
		assert_eq!(parts[0], format!("{A}{COMBINING_ACUTE}\u{301}"));
		assert_eq!(cluster_width(&parts[0]), 1);
		assert_eq!(parts[1], format!("{GRINNING}{ZWJ}\u{1f469}"));
		assert_eq!(cluster_width(&parts[1]), 2);
		assert_eq!(parts[2], "\u{1f1fa}\u{1f1f8}");
		assert_eq!(cluster_width(&parts[2]), 2);
		// The free function finds the same breaks.
		let mut cluster = String::new();
		let mut breaks = 0;
		for c in text.chars() {
			if !cluster.is_empty() && !continues_cluster(&cluster, c) {
				breaks += 1;
			}
			cluster.push(c);
		}
		assert_eq!(breaks, parts.len() - 1);
		// reset() starts a new cluster even in the middle of one.
		let mut segmenter = Segmenter::new();
		assert!(segmenter.step(A));
		assert!(!segmenter.step(A));
		segmenter.reset();
		assert!(segmenter.step(A));
		assert!(continues_cluster("", A));
	}

	#[test]
	fn cluster_char_limit() {
		assert_eq!(MAX_CLUSTER_CHARS, 24);
		// A whole cell's worth of combining marks is one cluster; a character
		// beyond the cap continues it as well, since the cap belongs to
		// whoever appends to the cell.
		let mut cluster = A.to_string();
		for _ in 1..MAX_CLUSTER_CHARS {
			assert!(continues_cluster(&cluster, COMBINING_ACUTE));
			cluster.push(COMBINING_ACUTE);
		}
		assert_eq!(cluster.chars().count(), MAX_CLUSTER_CHARS);
		assert_eq!(cluster_width(&cluster), 1);
		assert!(continues_cluster(&cluster, COMBINING_ACUTE));
	}
}
