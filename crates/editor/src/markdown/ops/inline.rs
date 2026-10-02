//! A leaf's inline content as an editable model, and its serializer.
//!
//! [`Inline::of`] reads one leaf of a [`SourceMap`] into [`Piece`]s: every
//! run that is not a construct delimiter becomes a piece carrying the source
//! bytes it came from, the marks the delimiter pairs around it give it, and
//! the link it sits in. Delimiters themselves are not pieces: they are
//! *derived* by [`write`] from where the marks change. Edits change pieces
//! (drop visible text, give or take a mark, splice new text in) and write
//! the leaf again:
//!
//! - A construct is a maximal run of pieces sharing a mark (a link: the same
//!   link). Emptied constructs therefore lose their delimiters, adjacent ones
//!   merge, and a construct partly unmarked splits in two, each part reusing
//!   the original delimiter bytes (`__` stays `__`).
//! - Emphasis and strike never start or end on whitespace (CommonMark's
//!   flanking rules would turn their delimiters into literal text): the
//!   serializer moves whitespace, line breaks and container prefixes at a
//!   construct's edges outside it.
//! - Constructs nest: one that crosses another's end is split there. Code is
//!   innermost and holds no other marks; its backtick fence grows when its
//!   content holds a backtick run as long as the fence.
//! - Unchanged pieces write their original bytes, and original constructs their
//!   original delimiters in their original nesting order, so writing an
//!   unedited leaf reproduces it byte for byte; an edit changes bytes only
//!   around what it touched (the caller trims the common prefix and suffix
//!   before building the change).
//!
//! Non-delimiter markers inside a leaf (container prefixes on continuation
//! lines, trimmed spaces, `\r`) are [`Kind::Glue`] pieces: written verbatim,
//! transparent to constructs.

use std::borrow::Cow;

use stencil_markdown::{Marks, RunKind, SourceMap};

use super::Style;

/// No pair / no link.
pub const NONE: u32 = u32::MAX;
/// The marks that follow flanking rules (trimmed of edge whitespace).
const FLANKED: [Marks; 3] = [Marks::STRONG, Marks::EM, Marks::DEL];

/// What a piece is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
	/// Text drawn as written: caret stops between its characters.
	Text,
	/// An escape, entity or pad: drawn as a unit, stops at its ends.
	Unit,
	/// An atom: math, image, inline HTML, swatch.
	Atom,
	/// A soft line break (drawn as a space).
	Soft,
	/// A hard break.
	Break,
	/// Hidden syntax that is not a delimiter (a container prefix, trimmed
	/// whitespace, `\r`).
	Glue,
}

impl Kind {
	/// Whether the piece reads as whitespace at a construct's edge.
	const fn blank(self) -> bool {
		matches!(self, Self::Soft | Self::Break | Self::Glue)
	}

	/// Whether the piece has caret stops inside it.
	pub const fn visible(self) -> bool {
		!matches!(self, Self::Glue)
	}
}

/// One piece of a leaf's inline content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece<'a> {
	/// The source bytes it writes.
	pub text:  Cow<'a, str>,
	/// What it is.
	pub kind:  Kind,
	/// Strong, em, del and code marks (links are [`Self::link`]).
	pub marks: Marks,
	/// Index into [`Inline::links`], or [`NONE`].
	pub link:  u32,
	/// The original pair giving each of strong, em, del, code (whose
	/// delimiter bytes a construct opening here reuses), or [`NONE`].
	pub pairs: [u32; 4],
	/// Local source offset the piece came from ([`NONE`]: new text).
	pub from:  u32,
	/// What a unit draws (an escape without its backslash, an entity
	/// decoded); empty for other kinds.
	pub shown: Cow<'a, str>,
}

impl<'a> Piece<'a> {
	/// New text with `marks` inside link `link`.
	pub fn new(text: impl Into<Cow<'a, str>>, kind: Kind, marks: Marks, link: u32) -> Self {
		Self {
			text: text.into(),
			kind,
			marks,
			link,
			pairs: [NONE; 4],
			from: NONE,
			shown: Cow::Borrowed(""),
		}
	}

	/// The piece's length in bytes.
	pub fn len(&self) -> usize {
		self.text.len()
	}

	/// Whether the piece has no bytes.
	pub fn is_empty(&self) -> bool {
		self.text.is_empty()
	}
}

/// A link's delimiters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link<'a> {
	/// `[` (or `<` for an autolink).
	pub open:  Cow<'a, str>,
	/// `](…)`, `][ref]`, `]` (or `>`).
	pub close: Cow<'a, str>,
}

/// A leaf's inline content (see the module docs).
#[derive(Clone, Debug, Default)]
pub struct Inline<'a> {
	/// Local offset where the content starts (after the leaf's prefix).
	pub start:  usize,
	/// Local offset where it ends (before the leaf's suffix).
	pub end:    usize,
	/// The pieces in order.
	pub pieces: Vec<Piece<'a>>,
	/// The links pieces point into.
	pub links:  Vec<Link<'a>>,
}

/// The index of `mark` in [`Piece::pairs`].
const fn slot(mark: Marks) -> usize {
	match mark.bits() {
		1 => 0,
		2 => 1,
		4 => 2,
		_ => 3,
	}
}

/// `range` of `src`.
fn at<'s>(src: &'s str, range: &std::ops::Range<u32>) -> &'s str {
	&src[range.start as usize..range.end as usize]
}

/// `marks` without `mark`.
pub const fn without(marks: Marks, mark: Marks) -> Marks {
	marks_from(marks.bits() & !mark.bits())
}

/// Marks from raw bits.
pub const fn marks_from(bits: u8) -> Marks {
	let mut m = Marks::NONE;
	if bits & Marks::STRONG.bits() != 0 {
		m = m.union(Marks::STRONG);
	}
	if bits & Marks::EM.bits() != 0 {
		m = m.union(Marks::EM);
	}
	if bits & Marks::DEL.bits() != 0 {
		m = m.union(Marks::DEL);
	}
	if bits & Marks::CODE.bits() != 0 {
		m = m.union(Marks::CODE);
	}
	if bits & Marks::LINK.bits() != 0 {
		m = m.union(Marks::LINK);
	}
	m
}

impl<'a> Inline<'a> {
	/// Reads leaf `leaf` of `map` (parsed from `src`). Leading and trailing
	/// non-delimiter markers (a heading's `#`s, a closing sequence, a setext
	/// underline) stay outside the content.
	pub fn of(src: &'a str, map: &SourceMap, leaf: u32) -> Self {
		let block = &map.blocks[leaf as usize];
		let runs = block.runs.start as usize..block.runs.end as usize;
		// Pairs whose delimiters sit in this leaf, by run.
		let first_pair = map
			.pairs
			.partition_point(|p| (p.open as usize) < runs.start);
		let pairs = &map.pairs[first_pair..];
		let mut role = vec![NONE; runs.len()];
		for (k, pair) in pairs.iter().enumerate() {
			if pair.open as usize >= runs.end {
				break;
			}
			let k = u32::try_from(first_pair + k).expect("pair count fits u32");
			role[pair.open as usize - runs.start] = k;
			role[pair.close as usize - runs.start] = k;
		}
		let delim = |i: usize| role[i - runs.start] != NONE;
		let plain = |i: usize| map.runs[i].kind == RunKind::Marker && !delim(i);
		let mut lo = runs.start;
		while lo < runs.end && plain(lo) {
			lo += 1;
		}
		// Trailing syntax stays outside (a closing `#` sequence, a setext
		// underline); trimmed trailing spaces are content-side glue, so
		// text typed after them joins the content.
		let mut hi = runs.end;
		while hi > lo
			&& plain(hi - 1)
			&& !at(src, &map.runs[hi - 1].src)
				.bytes()
				.all(|b| b == b' ' || b == b'\t')
		{
			hi -= 1;
		}
		let start = if lo < runs.end {
			map.runs[lo].src.start as usize
		} else {
			block.span.end as usize
		};
		let end = if hi > lo {
			map.runs[hi - 1].src.end as usize
		} else {
			start
		};
		let mut out = Self { start, end, pieces: Vec::with_capacity(hi - lo), links: Vec::new() };
		// The open constructs while sweeping: (pair, mark, link id).
		let mut open: Vec<(u32, Marks, u32)> = Vec::new();
		for i in lo..hi {
			let run = &map.runs[i];
			let pair = role[i - runs.start];
			if pair != NONE {
				let p = map.pairs[pair as usize];
				if p.open as usize == i {
					let link = if p.mark == Marks::LINK {
						out.links.push(Link {
							open:  Cow::Borrowed(at(src, &run.src)),
							close: Cow::Borrowed(at(src, &map.runs[p.close as usize].src)),
						});
						u32::try_from(out.links.len() - 1).expect("links fit u32")
					} else {
						NONE
					};
					open.push((pair, p.mark, link));
				} else if let Some(k) = open.iter().rposition(|o| o.0 == pair) {
					open.remove(k);
				}
				continue;
			}
			let kind = match run.kind {
				RunKind::Text(_) => Kind::Text,
				RunKind::Escape | RunKind::Entity | RunKind::Pad(_) => Kind::Unit,
				RunKind::Atom(_) => Kind::Atom,
				RunKind::SoftBreak => Kind::Soft,
				RunKind::Break => Kind::Break,
				RunKind::Marker => Kind::Glue,
			};
			let mut piece = Piece::new(at(src, &run.src), kind, Marks::NONE, NONE);
			piece.from = run.src.start;
			if kind == Kind::Unit {
				piece.shown = run.visible(src);
			}
			for &(pair, mark, link) in &open {
				if mark == Marks::LINK {
					piece.link = link;
				} else {
					piece.marks |= mark;
					piece.pairs[slot(mark)] = pair;
				}
			}
			out.pieces.push(piece);
		}
		out
	}

	/// The model position of local source offset `offset`: (piece, byte in
	/// it). Offsets inside a delimiter snap to the next piece's start; an
	/// offset at a piece's end stays on it (left affinity).
	pub fn position(&self, offset: usize) -> (usize, usize) {
		for (i, p) in self.pieces.iter().enumerate() {
			if p.from == NONE {
				continue;
			}
			let from = p.from as usize;
			let to = from + p.len();
			if offset < from {
				return (i, 0);
			}
			if offset < to {
				return match p.kind {
					Kind::Text | Kind::Glue => (i, offset - from),
					_ if offset == from => (i, 0),
					_ => (i, p.len()),
				};
			}
			if offset == to {
				return (i, p.len());
			}
		}
		self
			.pieces
			.last()
			.map_or((0, 0), |p| (self.pieces.len() - 1, p.len()))
	}

	/// Splits the piece at `(piece, byte)` so a piece boundary falls there;
	/// returns the index of the piece starting at the position (the piece
	/// count when it is the end).
	pub fn cut(&mut self, (i, b): (usize, usize)) -> usize {
		let Some(p) = self.pieces.get(i) else {
			return self.pieces.len();
		};
		if b == 0 {
			return i;
		}
		if b >= p.len() {
			return i + 1;
		}
		debug_assert!(matches!(p.kind, Kind::Text | Kind::Glue), "units split only at their ends");
		let mut right = p.clone();
		right.text = match &p.text {
			Cow::Borrowed(s) => Cow::Borrowed(&s[b..]),
			Cow::Owned(s) => Cow::Owned(s[b..].to_owned()),
		};
		if right.from != NONE {
			right.from += u32::try_from(b).expect("leaf fits u32");
		}
		let left = &mut self.pieces[i];
		left.text = match &left.text {
			Cow::Borrowed(s) => Cow::Borrowed(&s[..b]),
			Cow::Owned(s) => Cow::Owned(s[..b].to_owned()),
		};
		self.pieces.insert(i + 1, right);
		i + 1
	}

	/// Cuts at both ends of `from..to` (model positions); returns the piece
	/// index range between them.
	pub fn cut_range(&mut self, from: (usize, usize), to: (usize, usize)) -> std::ops::Range<usize> {
		let b = self.cut(to);
		let before = self.pieces.len();
		let a = self.cut(from);
		let b = b + (self.pieces.len() - before);
		a..b
	}

	/// Whether the content draws nothing (no visible piece).
	pub fn is_empty(&self) -> bool {
		!self.pieces.iter().any(|p| p.kind.visible())
	}

	/// The visible text (drawn characters, soft breaks as spaces); used to
	/// turn a block into code or math, and by the tests.
	pub fn plain(&self) -> String {
		let mut out = String::new();
		for p in &self.pieces {
			match p.kind {
				Kind::Text | Kind::Atom => out.push_str(&p.text),
				Kind::Unit => out.push_str(&p.shown),
				Kind::Soft => out.push(' '),
				Kind::Break => out.push('\n'),
				Kind::Glue => {},
			}
		}
		out
	}
}

/// A position between pieces' bytes: (piece, byte).
type P = (usize, usize);

/// One construct to write.
#[derive(Clone, Copy, Debug)]
struct Ext {
	/// Where it opens.
	start: P,
	/// Where it closes.
	end:   P,
	/// Its mark ([`Marks::LINK`] for links).
	mark:  Marks,
	/// Link id ([`NONE`] otherwise).
	link:  u32,
	/// The original pair whose delimiter bytes it reuses ([`NONE`]: new).
	pair:  u32,
	/// Nesting rank when two constructs span the same pieces (lower =
	/// outer).
	rank:  u32,
}

/// Whether byte `b` of text is whitespace for flanking purposes.
const fn space(b: u8) -> bool {
	matches!(b, b' ' | b'\t' | b'\n' | b'\r')
}

/// The first non-blank position in pieces `s..e` (from `(s, 0)`), or `None`.
fn trim_start(pieces: &[Piece], s: usize, e: usize) -> Option<P> {
	for (i, p) in pieces.iter().enumerate().take(e).skip(s) {
		match p.kind {
			k if k.blank() => {},
			Kind::Text => {
				if let Some(j) = p.text.bytes().position(|b| !space(b)) {
					return Some((i, j));
				}
			},
			_ => return Some((i, 0)),
		}
	}
	None
}

/// The position after the last non-blank byte in pieces `s..e`.
fn trim_end(pieces: &[Piece], s: usize, e: usize) -> Option<P> {
	for i in (s..e).rev() {
		let p = &pieces[i];
		match p.kind {
			k if k.blank() => {},
			Kind::Text => {
				if let Some(j) = p.text.bytes().rposition(|b| !space(b)) {
					return Some((i, j + 1));
				}
			},
			_ => return Some((i, p.len())),
		}
	}
	None
}

/// Whether position `a` is at or before `b` (the end of a piece comes
/// before the start of the next).
fn le(a: P, b: P) -> bool {
	a <= b
}

/// Whether a piece reads as whitespace between constructs.
fn blank(p: &Piece) -> bool {
	p.kind.blank() || (p.kind == Kind::Text && p.text.bytes().all(space))
}

/// Which pieces carry `mark` when writing: their own marks, plus
/// whitespace between two pieces with the mark when one of those is new
/// text (typing on after a space at a construct's end continues it: `**a**
/// ` then `x` writes `**a x**`). Untouched text keeps its own shape.
fn carriers(pieces: &[Piece], mark: Marks) -> Vec<bool> {
	let mut has: Vec<bool> = pieces.iter().map(|p| p.marks.contains(mark)).collect();
	if mark == Marks::CODE || mark == Marks::DEL {
		return has;
	}
	let mut i = 0;
	while i < pieces.len() {
		if has[i] || !blank(&pieces[i]) {
			i += 1;
			continue;
		}
		let s = i;
		while i < pieces.len() && !has[i] && blank(&pieces[i]) {
			i += 1;
		}
		let (Some(l), Some(r)) = (s.checked_sub(1), (i < pieces.len()).then_some(i)) else {
			continue;
		};
		if has[l] && has[r] && (pieces[l].from == NONE || pieces[r].from == NONE) {
			has[s..i].fill(true);
		}
	}
	has
}

/// The constructs of `pieces`, nested (see the module docs).
fn extents(pieces: &[Piece], map: &SourceMap) -> Vec<Ext> {
	let mut out = Vec::new();
	let rank_of = |pair: u32, fallback: u32| {
		if pair == NONE {
			u32::MAX / 2 + fallback
		} else {
			map.pairs[pair as usize].open
		}
	};
	for mark in FLANKED.into_iter().chain([Marks::CODE]) {
		let carry = carriers(pieces, mark);
		let mut i = 0;
		while i < pieces.len() {
			if !carry[i] {
				i += 1;
				continue;
			}
			let s = i;
			while i < pieces.len() && carry[i] {
				i += 1;
			}
			let (start, end) = if mark == Marks::CODE {
				((s, 0), (i - 1, pieces[i - 1].len()))
			} else {
				match (trim_start(pieces, s, i), trim_end(pieces, s, i)) {
					(Some(a), Some(b)) if a < b => (a, b),
					_ => continue,
				}
			};
			let pair = pieces[s..i]
				.iter()
				.map(|p| p.pairs[slot(mark)])
				.find(|&p| p != NONE)
				.unwrap_or(NONE);
			let fallback = match mark.bits() {
				1 => 1,
				2 => 2,
				4 => 3,
				_ => 9,
			};
			out.push(Ext { start, end, mark, link: NONE, pair, rank: rank_of(pair, fallback) });
		}
	}
	let mut i = 0;
	while i < pieces.len() {
		let link = pieces[i].link;
		if link == NONE {
			i += 1;
			continue;
		}
		let s = i;
		while i < pieces.len() && pieces[i].link == link {
			i += 1;
		}
		// Links are outermost among constructs over the same pieces.
		out.push(Ext {
			start: (s, 0),
			end: (i - 1, pieces[i - 1].len()),
			mark: Marks::LINK,
			link,
			pair: NONE,
			rank: 0,
		});
	}
	nest(&mut out, pieces);
	out
}

/// Splits constructs that cross another's end so all of them nest.
fn nest(exts: &mut Vec<Ext>, pieces: &[Piece]) {
	loop {
		exts.sort_by(|a, b| {
			a.start
				.cmp(&b.start)
				.then(b.end.cmp(&a.end))
				.then(inner(a).cmp(&inner(b)))
				.then(a.rank.cmp(&b.rank))
		});
		let mut split = None;
		let mut stack: Vec<usize> = Vec::new();
		'outer: for k in 0..exts.len() {
			while let Some(&top) = stack.last() {
				if le(exts[top].end, exts[k].start) {
					stack.pop();
				} else {
					break;
				}
			}
			if let Some(&top) = stack.last()
				&& exts[k].end > exts[top].end
			{
				split = Some((k, exts[top].end));
				break 'outer;
			}
			stack.push(k);
		}
		let Some((k, at)) = split else {
			return;
		};
		let mut rest = exts[k];
		exts[k].end = at;
		rest.start = if at.1 >= pieces[at.0].len() {
			(at.0 + 1, 0)
		} else {
			at
		};
		if FLANKED.contains(&rest.mark) {
			// The remainder must not start on whitespace either.
			let end = rest.end.0 + 1;
			match trim_start(pieces, rest.start.0, end) {
				Some(s) if s.0 > rest.start.0 || s.1 >= rest.start.1 => rest.start = s,
				_ => rest.start = rest.end,
			}
		}
		if rest.start < rest.end {
			exts.push(rest);
		}
		if exts[k].start >= exts[k].end {
			exts.remove(k);
		}
	}
}

/// Code is innermost whatever its extent.
fn inner(e: &Ext) -> u8 {
	u8::from(e.mark == Marks::CODE)
}

/// The byte before position `p` in the written content, if any.
fn byte_before(pieces: &[Piece], (i, b): P) -> Option<u8> {
	if b > 0 {
		return pieces[i].text.as_bytes().get(b - 1).copied();
	}
	pieces[..i]
		.iter()
		.rev()
		.find_map(|p| p.text.as_bytes().last().copied())
}

/// The byte after position `p`.
fn byte_after(pieces: &[Piece], (i, b): P) -> Option<u8> {
	if let Some(p) = pieces.get(i)
		&& let Some(&c) = p.text.as_bytes().get(b)
	{
		return Some(c);
	}
	pieces
		.get(i + 1..)?
		.iter()
		.find_map(|p| p.text.as_bytes().first().copied())
}

/// The longest run of backticks in `pieces` `s..=e`.
fn longest_ticks(pieces: &[Piece], s: usize, e: usize) -> usize {
	let (mut best, mut run) = (0, 0);
	for p in &pieces[s..=e.min(pieces.len() - 1)] {
		for b in p.text.bytes() {
			if b == b'`' {
				run += 1;
				best = best.max(run);
			} else {
				run = 0;
			}
		}
	}
	best
}

/// A construct's opening and closing delimiters.
fn delimiters<'s>(
	ext: &Ext,
	pieces: &[Piece],
	links: &'s [Link],
	src: &'s str,
	map: &SourceMap,
	style: &Style,
) -> (Cow<'s, str>, Cow<'s, str>) {
	if ext.mark == Marks::LINK {
		let link = &links[ext.link as usize];
		return (Cow::Borrowed(&*link.open), Cow::Borrowed(&*link.close));
	}
	if ext.mark == Marks::CODE {
		let ticks = longest_ticks(pieces, ext.start.0, ext.end.0);
		if ext.pair != NONE {
			let p = map.pairs[ext.pair as usize];
			let open = at(src, &map.runs[p.open as usize].src);
			let close = at(src, &map.runs[p.close as usize].src);
			if open.bytes().filter(|&b| b == b'`').count() > ticks {
				return (Cow::Borrowed(open), Cow::Borrowed(close));
			}
		}
		let fence = "`".repeat(ticks + 1);
		let pad =
			byte_after(pieces, ext.start) == Some(b'`') || byte_before(pieces, ext.end) == Some(b'`');
		return if pad {
			(Cow::Owned(format!("{fence} ")), Cow::Owned(format!(" {fence}")))
		} else {
			(Cow::Owned(fence.clone()), Cow::Owned(fence))
		};
	}
	if ext.pair != NONE {
		let p = map.pairs[ext.pair as usize];
		let (open, close) =
			(at(src, &map.runs[p.open as usize].src), at(src, &map.runs[p.close as usize].src));
		if style.stars && open.starts_with('_') {
			let star = |d: &str| Cow::Borrowed(if d.len() >= 2 { "**" } else { "*" });
			return (star(open), star(close));
		}
		return (Cow::Borrowed(open), Cow::Borrowed(close));
	}
	let d = match ext.mark.bits() {
		1 => style.strong,
		2 => style.em,
		_ => "~~",
	};
	// `_` cannot open or close inside a word: fall back to `*`.
	let d = if d.starts_with('_')
		&& (style.stars
			|| byte_before(pieces, ext.start).is_some_and(|b| b.is_ascii_alphanumeric())
			|| byte_after(pieces, ext.end).is_some_and(|b| b.is_ascii_alphanumeric()))
	{
		if d.len() == 2 { "**" } else { "*" }
	} else {
		d
	};
	(Cow::Borrowed(d), Cow::Borrowed(d))
}

/// Where a position is written: the end of a piece is the start of the
/// next.
fn place(pieces: &[Piece], (i, b): P) -> P {
	if b >= pieces.get(i).map_or(0, Piece::len) && i + 1 < pieces.len() {
		(i + 1, 0)
	} else {
		(i, b)
	}
}

/// New emphasis whose delimiter would touch another construct's delimiter
/// of the same character (`*semi*` then `**` over `; x` writes `*semi***;`,
/// one run that cannot open) switches to the other character (`__`) where
/// that is valid: `_` needs a non-word neighbor at each end.
fn separate(exts: &[Ext], texts: &mut [(Cow<str>, Cow<str>)], pieces: &[Piece]) {
	for k in 0..exts.len() {
		let e = &exts[k];
		if e.pair != NONE || !FLANKED.contains(&e.mark) || e.mark == Marks::DEL {
			continue;
		}
		let c = texts[k].0.as_bytes().first().copied().unwrap_or(0);
		let at = [place(pieces, e.start), place(pieces, e.end)];
		let touching = |p: P| {
			exts.iter().enumerate().any(|(j, o)| {
				j != k
					&& ((place(pieces, o.start) == p && texts[j].0.as_bytes().last() == Some(&c))
						|| (place(pieces, o.end) == p && texts[j].1.as_bytes().first() == Some(&c)))
			})
		};
		if !at.iter().any(|&p| touching(p)) {
			continue;
		}
		let alt = if c == b'*' { b'_' } else { b'*' };
		if alt == b'_' {
			// Each end needs a non-word character outside it, or another
			// delimiter in between.
			let open_ok = touching(at[0])
				|| !byte_before(pieces, e.start).is_some_and(|b| b.is_ascii_alphanumeric());
			let close_ok = touching(at[1])
				|| !byte_after(pieces, e.end).is_some_and(|b| b.is_ascii_alphanumeric());
			if !open_ok || !close_ok {
				continue;
			}
		}
		let d: &'static str = match (alt, texts[k].0.len()) {
			(b'_', 2) => "__",
			(b'_', _) => "_",
			(_, 2) => "**",
			_ => "*",
		};
		texts[k] = (Cow::Borrowed(d), Cow::Borrowed(d));
	}
}

/// One delimiter to write at a position.
struct Event<'s> {
	/// Where.
	at:    P,
	/// Closing delimiters come before opening ones at one position.
	open:  bool,
	/// Order among events of the same kind at one position.
	order: usize,
	/// The bytes.
	text:  Cow<'s, str>,
}

/// Writes `pieces` (with `links`, delimiters from `map`/`src` or `style`) to
/// `out`.
///
/// Returns the output offset of each model position in `carets`
/// (left affinity: before delimiters closing or opening there), relative to
/// where writing started.
pub fn write(
	pieces: &[Piece],
	links: &[Link],
	src: &str,
	map: &SourceMap,
	style: &Style,
	carets: &[P],
	out: &mut String,
) -> Vec<usize> {
	let base = out.len();
	let mut found = vec![usize::MAX; carets.len()];
	let mark = |found: &mut Vec<usize>, i: usize, b: usize, at: usize| {
		for (k, c) in carets.iter().enumerate() {
			if found[k] == usize::MAX && c.0 == i && c.1 == b {
				found[k] = at - base;
			}
		}
	};
	let exts = extents(pieces, map);
	let mut texts: Vec<(Cow<str>, Cow<str>)> = exts
		.iter()
		.map(|e| delimiters(e, pieces, links, src, map, style))
		.collect();
	separate(&exts, &mut texts, pieces);
	let mut events: Vec<Event> = Vec::with_capacity(exts.len() * 2);
	for (k, (e, (open, close))) in exts.iter().zip(texts).enumerate() {
		// Outer (earlier in nesting order) opens first and closes last.
		events.push(Event { at: e.start, open: true, order: k, text: open });
		events.push(Event { at: e.end, open: false, order: usize::MAX - k, text: close });
	}
	events.sort_by(|a, b| {
		a.at
			.cmp(&b.at)
			.then(a.open.cmp(&b.open))
			.then(a.order.cmp(&b.order))
	});
	let mut ev = events.iter().peekable();
	for (i, p) in pieces.iter().enumerate() {
		let mut b = 0;
		loop {
			mark(&mut found, i, b, out.len());
			while let Some(e) = ev.peek()
				&& e.at.0 == i
				&& e.at.1 <= b
			{
				out.push_str(&e.text);
				ev.next();
			}
			if b >= p.len() {
				break;
			}
			let next = ev
				.peek()
				.filter(|e| e.at.0 == i)
				.map_or(p.len(), |e| e.at.1.min(p.len()));
			for (k, c) in carets.iter().enumerate() {
				if found[k] == usize::MAX && c.0 == i && c.1 > b && c.1 < next {
					found[k] = out.len() + c.1 - b - base;
				}
			}
			out.push_str(&p.text[b..next]);
			b = next;
		}
	}
	for e in ev {
		out.push_str(&e.text);
	}
	for f in &mut found {
		if *f == usize::MAX {
			*f = out.len() - base;
		}
	}
	found
}
