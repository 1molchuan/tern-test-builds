//! The document as top-level chunks (plan §5.7 "incremental"): a mirror of
//! the text, its chunk boundaries, each chunk's parse (source map) and its
//! height, measured or estimated.
//!
//! An edit re-chunks only from the chunk before it up to the first
//! boundary that matches an old one past the edit (every chunk start is a
//! sync point of [`stencil_markdown::chunk_iter`]); chunks after it keep
//! their parse, DOM and measured height and shift by the edit's length
//! (O(chunks) additions, no re-parse). Chunk-local offsets plus a chunk
//! start mean nothing inside unaffected chunks moves.
//!
//! YAML front matter opening the document is a chunk of its own, parsed
//! as a fenced code block ([`parsed_text`]): the view shows it as the
//! document's properties in a YAML code view, never as a rule and a
//! heading.
//!
//! The link reference definitions of the whole document are kept here: a
//! change in them re-renders only the chunks that can hold a reference.
//!
//! Heights: every chunk has one, estimated from its line count until it is
//! mounted and measured (the estimate learns the measured pixels per line),
//! kept as prefix sums in f64 for `y ↔ chunk` lookups.

use std::{borrow::Cow, ops::Range, rc::Rc};

use memchr::memmem;
use stencil_markdown::{Definitions, Options, SourceMap, chunk_iter, definitions, parse_mapped};
use stencil_textbuf::ChangeSet;

use super::ops::{Found, Style};

/// Height assumed per source line before any chunk is measured (px).
pub const LINE_PX: f32 = 23.0;
/// Extra height assumed per chunk (block margins, px).
pub const CHUNK_PX: f32 = 12.0;

/// One top-level chunk.
pub struct Chunk {
	/// Where it starts in the document.
	pub start:    usize,
	/// Its length in bytes.
	pub len:      usize,
	/// Its source lines.
	pub lines:    u32,
	/// Its parse (dropped when its text changes).
	pub map:      Option<Rc<SourceMap>>,
	/// Its height (px), measured or estimated.
	pub height:   f32,
	/// Whether `height` was measured.
	pub measured: bool,
	/// Whether its DOM must be rebuilt before it is shown again (its text or
	/// the definitions it uses changed).
	pub stale:    bool,
	/// A stable identity (the view keys its DOM by it).
	pub key:      u64,
}

impl Chunk {
	/// The chunk's range in the document.
	pub const fn range(&self) -> Range<usize> {
		self.start..self.start + self.len
	}
}

/// What an update replaced: old chunk indices `old` became `new` (indices
/// after the update).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replaced {
	/// Replaced chunk indices, before.
	pub old:     Range<usize>,
	/// Their replacements, after.
	pub new:     Range<usize>,
	/// The replaced chunks' keys (their DOM goes).
	pub removed: Vec<u64>,
}

/// The chunked document (see the module docs).
pub struct Chunks {
	/// The text (a mirror of the document's rope).
	pub src:   String,
	/// Chunks in order; they tile `src`.
	pub list:  Vec<Chunk>,
	/// The whole document's link reference definitions.
	pub defs:  Rc<Definitions>,
	/// The document's conventions.
	pub style: Style,
	/// Which conventions the style scan settled.
	found:     Found,
	/// Prefix sums of heights (`list.len() + 1` entries) when current.
	prefix:    Vec<f64>,
	/// Whether `prefix` is stale.
	dirty:     bool,
	/// Measured pixels and lines so far (the per-line estimate).
	learned:   (f64, f64),
	/// The next chunk key.
	next_key:  u64,
}

/// The YAML front matter opening a document (a `---` line, the YAML, a
/// `---` or `...` line, as Jekyll, Hugo and Obsidian write it): where its
/// closing fence starts and where its closing line ends. Front matter
/// holding a backtick or tilde fence line is not read as such (the
/// editor shows it as a fenced code block).
pub fn front_matter(src: &str) -> Option<(usize, usize)> {
	let first = src.find('\n')?;
	if src[..first].trim_end_matches('\r') != "---" {
		return None;
	}
	let mut at = first + 1;
	while at < src.len() {
		let end = memchr::memchr(b'\n', &src.as_bytes()[at..]).map_or(src.len(), |k| at + k + 1);
		let line = src[at..end].trim_end_matches(['\n', '\r']);
		if line == "---" || line == "..." {
			return Some((at, end));
		}
		if line.starts_with("```") || line.starts_with("~~~") {
			return None;
		}
		at = end;
	}
	None
}

/// Text starting at document offset `base` as the parser reads it: from
/// the document's start, the front matter's fences read as backtick
/// fences (the same length, so every offset holds) and it parses as one
/// fenced code block; elsewhere the text itself.
pub fn parsed_text(src: &str, base: usize) -> Cow<'_, str> {
	let Some((close, _)) = (base == 0).then(|| front_matter(src)).flatten() else {
		return Cow::Borrowed(src);
	};
	let mut text = String::with_capacity(src.len());
	text.push_str("```");
	text.push_str(&src[3..close]);
	text.push_str("```");
	text.push_str(&src[close + 3..]);
	Cow::Owned(text)
}

/// The chunk ranges of `src` from `from` on (a chunk start): the front
/// matter is one chunk of its own.
fn chunk_ranges(src: &str, from: usize) -> impl Iterator<Item = Range<usize>> + '_ {
	let head = if from == 0 {
		front_matter(src).map(|(_, end)| end)
	} else {
		None
	};
	let start = head.unwrap_or(from);
	head
		.map(|end| 0..end)
		.into_iter()
		.chain(chunk_iter(&src[start..]).map(move |r| r.start + start..r.end + start))
}

/// Lines in `text` (at least one).
fn line_count(text: &str) -> u32 {
	let n = memchr::memchr_iter(b'\n', text.as_bytes()).count();
	u32::try_from(n.max(1)).unwrap_or(u32::MAX)
}

/// Whether `text` may hold a link reference definition.
fn may_define(text: &str) -> bool {
	memmem::find(text.as_bytes(), b"]:").is_some()
}

impl Chunks {
	/// Chunks over `src` (line endings `eol` for new syntax).
	pub fn new(src: String, eol: &'static str) -> Self {
		let mut out = Self {
			src,
			list: Vec::new(),
			defs: Rc::new(Definitions::default()),
			style: Style { eol, ..Style::default() },
			found: Found::default(),
			prefix: Vec::new(),
			dirty: true,
			learned: (0.0, 0.0),
			next_key: 0,
		};
		out.reset();
		out
	}

	/// Re-chunks everything (a reset or a lost change log).
	pub fn reset(&mut self) {
		let ranges: Vec<Range<usize>> = chunk_ranges(&self.src, 0).collect();
		self.list.clear();
		for r in ranges {
			let chunk = self.chunk(r);
			self.list.push(chunk);
		}
		self.defs = Rc::new(definitions(&self.src));
		self.found = Found::default();
		self.dirty = true;
	}

	/// A new, unparsed chunk over `r`.
	fn chunk(&mut self, r: Range<usize>) -> Chunk {
		let lines = line_count(&self.src[r.clone()]);
		let key = self.next_key;
		self.next_key += 1;
		let mut c = Chunk {
			start: r.start,
			len: r.len(),
			lines,
			map: None,
			height: 0.0,
			measured: false,
			stale: true,
			key,
		};
		c.height = self.estimate(&c);
		c
	}

	/// The estimated height of `c`.
	fn estimate(&self, c: &Chunk) -> f32 {
		let per_line = if self.learned.1 > 0.0 {
			(self.learned.0 / self.learned.1) as f32
		} else {
			LINE_PX
		};
		c.lines as f32 * per_line + CHUNK_PX
	}

	/// Replaces the whole text (the document was reset, or the view fell
	/// behind its change log).
	pub fn set_text(&mut self, src: String) {
		self.src = src;
		self.reset();
	}

	/// Applies `changes` (an edit of the document) and re-chunks around
	/// them; returns what it replaced, and whether the definitions changed
	/// (every chunk that may use one is then [`Chunk::stale`]).
	pub fn apply(&mut self, changes: &ChangeSet) -> (Option<Replaced>, bool) {
		let edits = changes.edits();
		let (Some(first), Some(last)) = (edits.first(), edits.last()) else {
			return (None, false);
		};
		let (lo, hi) = (first.range.start, last.range.end);
		let _span = tracing::trace_span!("md_rechunk", edits = edits.len()).entered();
		let delta: isize = edits
			.iter()
			.map(|e| e.text.len() as isize - e.range.len() as isize)
			.sum();
		let hi_new = (hi as isize + delta) as usize;
		// Does any old text in the range define references?
		let old_defines = !self.list.is_empty()
			&& self.list[self.index_of(lo)..=self.index_of(hi.min(self.src.len().saturating_sub(1)))]
				.iter()
				.any(|c| may_define(&self.src[c.range()]));
		changes.apply_to_string(&mut self.src);
		let replaced = self.rechunk(lo, hi, hi_new, delta);
		let new_defines = self.list[replaced.new.clone()]
			.iter()
			.any(|c| may_define(&self.src[c.range()]));
		let defs_changed = (old_defines || new_defines) && self.refresh_defs();
		(Some(replaced), defs_changed)
	}

	/// Appends `text` (a progressive load's chunk).
	pub fn append(&mut self, text: &str) -> (Option<Replaced>, bool) {
		let at = self.src.len();
		let changes = ChangeSet::insert(at, at, text);
		self.apply(&changes)
	}

	/// Reads the definitions again; true when they changed (stale marks
	/// set).
	fn refresh_defs(&mut self) -> bool {
		let defs = definitions(&self.src);
		if *self.defs == defs {
			return false;
		}
		self.defs = Rc::new(defs);
		for c in &mut self.list {
			if memchr::memchr(b'[', &self.src.as_bytes()[c.range()]).is_some() {
				c.map = None;
				c.stale = true;
			}
		}
		true
	}

	/// Re-chunks after an edit of old range `lo..hi` (now `lo..hi_new`),
	/// shifting later chunks by `delta`.
	fn rechunk(&mut self, lo: usize, hi: usize, hi_new: usize, delta: isize) -> Replaced {
		if self.list.is_empty() {
			let ranges: Vec<Range<usize>> = chunk_ranges(&self.src, 0).collect();
			let n = ranges.len();
			for r in ranges {
				let c = self.chunk(r);
				self.list.push(c);
			}
			self.dirty = true;
			return Replaced { old: 0..0, new: 0..n, removed: Vec::new() };
		}
		// Start one chunk early: the edit may join it with the next.
		let first = self.index_of(lo).saturating_sub(1);
		let from = self.list[first].start;
		let mut fresh: Vec<Range<usize>> = Vec::new();
		let mut resume = self.list.len();
		for r in chunk_ranges(&self.src, from) {
			if r.start >= hi_new && r.start > from {
				// Old chunks from here on are unchanged if one starts here.
				let old = (r.start as isize - delta) as usize;
				if let Some(k) = self.find_start(old, hi) {
					resume = k;
					break;
				}
			}
			fresh.push(r);
		}
		let old = first..resume;
		// Keep measured heights where a chunk's replacement starts at the
		// same place (typing inside it): no layout jump before remeasuring.
		let kept: Vec<(usize, f32, bool)> = self.list[old.clone()]
			.iter()
			.map(|c| (c.start, c.height, c.measured))
			.collect();
		// A chunk before the edit that kept its range stays as it is (its
		// parse, DOM and identity): typing re-chunks only its own chunk.
		let mut olds: Vec<Option<Chunk>> = self.list.drain(old.clone()).map(Some).collect();
		let mut new_chunks = Vec::with_capacity(fresh.len());
		for r in fresh {
			if r.end <= lo
				&& let Some(slot) = olds
					.iter_mut()
					.find(|c| c.as_ref().is_some_and(|c| c.range() == r))
			{
				new_chunks.push(slot.take().expect("found"));
				continue;
			}
			let mut c = self.chunk(r);
			if let Some(&(_, h, m)) = kept.iter().find(|k| k.0 == c.start) {
				c.height = h;
				c.measured = m;
			}
			new_chunks.push(c);
		}
		let n = new_chunks.len();
		let removed = olds.into_iter().flatten().map(|c| c.key).collect();
		self.list.splice(old.start..old.start, new_chunks);
		for c in &mut self.list[first + n..] {
			c.start = (c.start as isize + delta) as usize;
		}
		self.dirty = true;
		Replaced { old, new: first..first + n, removed }
	}

	/// The index of the old chunk starting at old offset `at`, at or after
	/// the edit's old end `hi` (a sync point).
	fn find_start(&self, at: usize, hi: usize) -> Option<usize> {
		if at < hi {
			return None;
		}
		let k = self.list.partition_point(|c| c.start < at);
		(self.list.get(k).is_some_and(|c| c.start == at)).then_some(k)
	}

	/// The chunk holding document offset `at` (the last chunk past the end).
	pub fn index_of(&self, at: usize) -> usize {
		self
			.list
			.partition_point(|c| c.start <= at)
			.saturating_sub(1)
	}

	/// Chunk `i`'s parse (parsed on first need).
	pub fn map(&mut self, i: usize) -> Rc<SourceMap> {
		if let Some(map) = &self.list[i].map {
			return Rc::clone(map);
		}
		let range = self.list[i].range();
		let _span = tracing::trace_span!("md_parse_chunk", bytes = range.len()).entered();
		let (_, map) = parse_mapped(
			&parsed_text(&self.src[range.clone()], range.start),
			&Options::default(),
			&self.defs,
		);
		let map = Rc::new(map);
		self.scan_style(&map, i);
		self.list[i].map = Some(Rc::clone(&map));
		map
	}

	/// Learns the document's conventions from chunk `i`'s parse until all
	/// are found (in document order where it matters: the scan of a chunk
	/// earlier than any seen so far wins).
	fn scan_style(&mut self, map: &SourceMap, i: usize) {
		if self.found.all() {
			return;
		}
		let range = self.list[i].range();
		let src = &self.src[range];
		let mut style = self.style.clone();
		style.scan(src, map, &mut self.found);
		self.style = style;
	}

	/// Settles the document's conventions by scanning chunks from the top
	/// (a formatting op needs the document's *first* emphasis): at most
	/// until each is found.
	pub fn settle_style(&mut self) {
		let mut i = 0;
		while !self.found.all() && i < self.list.len() {
			let _ = self.map(i);
			i += 1;
		}
		// What never appears keeps its default; stop scanning.
		self.found = Found { em: true, strong: true, bullet: true, hard_break: true };
	}

	/// The document offset range of chunks `r`.
	pub fn span(&self, r: Range<usize>) -> Range<usize> {
		let start = self.list.get(r.start).map_or(self.src.len(), |c| c.start);
		let end = r
			.end
			.checked_sub(1)
			.and_then(|k| self.list.get(k))
			.map_or(start, |c| c.start + c.len);
		start..end
	}

	/// The parse of chunks `r` together (one chunk: its cached parse).
	pub fn region(&mut self, r: Range<usize>) -> (usize, Rc<SourceMap>) {
		if r.len() == 1 {
			let map = self.map(r.start);
			return (self.list[r.start].start, map);
		}
		let span = self.span(r);
		let (_, map) = parse_mapped(
			&parsed_text(&self.src[span.clone()], span.start),
			&Options::default(),
			&self.defs,
		);
		(span.start, Rc::new(map))
	}

	/// Sets chunk `i`'s measured height; true when it changed.
	pub fn measure(&mut self, i: usize, h: f32) -> bool {
		let c = &mut self.list[i];
		if !c.measured {
			self.learned.0 += f64::from(h);
			self.learned.1 += f64::from(c.lines);
		}
		c.measured = true;
		if (c.height - h).abs() < 0.25 {
			return false;
		}
		c.height = h;
		self.dirty = true;
		true
	}

	/// Brings the prefix sums up to date.
	fn sums(&mut self) {
		if !self.dirty && self.prefix.len() == self.list.len() + 1 {
			return;
		}
		self.prefix.clear();
		self.prefix.reserve(self.list.len() + 1);
		let mut y = 0.0;
		self.prefix.push(0.0);
		for c in &self.list {
			y += f64::from(c.height);
			self.prefix.push(y);
		}
		self.dirty = false;
	}

	/// The top of chunk `i` (px from the document's top).
	pub fn y_of(&mut self, i: usize) -> f64 {
		self.sums();
		self.prefix[i.min(self.list.len())]
	}

	/// The total height.
	pub fn total(&mut self) -> f64 {
		self.sums();
		self.prefix.last().copied().unwrap_or(0.0)
	}

	/// The chunk at `y` and how far into it `y` is.
	pub fn at_y(&mut self, y: f64) -> (usize, f64) {
		self.sums();
		if self.list.is_empty() {
			return (0, 0.0);
		}
		let k = self
			.prefix
			.partition_point(|&p| p <= y)
			.saturating_sub(1)
			.min(self.list.len() - 1);
		(k, y - self.prefix[k])
	}
}

#[cfg(test)]
mod tests {
	use stencil_textbuf::ChangeSet;

	use super::Chunks;

	/// The chunk ranges a fresh chunking gives.
	fn fresh(src: &str) -> Vec<std::ops::Range<usize>> {
		super::chunk_ranges(src, 0).collect()
	}

	/// A deterministic generator.
	struct Rng(u64);

	impl Rng {
		fn below(&mut self, n: usize) -> usize {
			self.0 ^= self.0 << 13;
			self.0 ^= self.0 >> 7;
			self.0 ^= self.0 << 17;
			(self.0 % n.max(1) as u64) as usize
		}
	}

	#[test]
	fn incremental_rechunking_equals_a_fresh_chunking() {
		let pieces = [
			"# Title\n",
			"\n",
			"para\n",
			"- item\n",
			"  more\n",
			"```\n",
			"code\n",
			"$$\n",
			"x\n",
			"> quote\n",
			"| a | b |\n",
			"|---|---|\n",
			"[r]: http://x\n",
			"text [r]\n",
			"---\n",
		];
		let mut rng = Rng(0x2545_f491_4f6c_dd1d);
		let mut src = String::new();
		for _ in 0..200 {
			src.push_str(pieces[rng.below(pieces.len())]);
		}
		let mut chunks = Chunks::new(src.clone(), "\n");
		for _ in 0..400 {
			let at = rng.below(src.len() + 1);
			let at = (0..=at)
				.rev()
				.find(|&k| src.is_char_boundary(k))
				.unwrap_or(0);
			let del = rng.below(12).min(src.len() - at);
			let del = (0..=del)
				.rev()
				.find(|&k| src.is_char_boundary(at + k))
				.unwrap_or(0);
			let text = pieces[rng.below(pieces.len())];
			let changes = ChangeSet::replace(src.len(), at..at + del, text);
			changes.apply_to_string(&mut src);
			chunks.apply(&changes);
			assert_eq!(chunks.src, src);
			let got: Vec<_> = chunks.list.iter().map(|c| c.range()).collect();
			assert_eq!(got, fresh(&src), "after editing at {at}");
		}
	}

	#[test]
	fn heights_stay_put_for_chunks_an_edit_does_not_touch() {
		let src = (0..300)
			.map(|i| format!("Paragraph {i} with some words.\n\n"))
			.collect::<Vec<_>>()
			.concat();
		let mut chunks = Chunks::new(src, "\n");
		for i in 0..chunks.list.len() {
			chunks.measure(i, 40.0 + (i % 7) as f32);
		}
		let before: Vec<(u64, f32)> = chunks.list.iter().map(|c| (c.key, c.height)).collect();
		let y_before = chunks.y_of(200);
		// Typing inside chunk 100.
		let at = chunks.list[100].start + 3;
		let changes = ChangeSet::insert(chunks.src.len(), at, "xyz");
		let (replaced, _) = chunks.apply(&changes);
		let replaced = replaced.expect("an edit");
		assert!(
			replaced.new.len() <= 2 && replaced.new.start >= 99,
			"only the edited chunk (and its neighbor) re-chunk"
		);
		for (k, c) in chunks.list.iter().enumerate() {
			if !replaced.new.contains(&k) {
				assert!(
					before.iter().any(|b| b.0 == c.key && b.1 == c.height),
					"chunk {k} kept its height and identity"
				);
			}
		}
		// The edited chunk kept its measured height: nothing below moves.
		assert_eq!(chunks.y_of(200), y_before);
		// Measuring again only changes what differs.
		assert!(!chunks.measure(150, chunks.list[150].height));
	}

	#[test]
	fn estimates_learn_from_measurements() {
		let src = (0..100)
			.map(|i| format!("line {i}\nline\n\n"))
			.collect::<Vec<_>>()
			.concat();
		let mut chunks = Chunks::new(src, "\n");
		let est = chunks.list[50].height;
		for i in 0..10 {
			chunks.measure(i, 100.0);
		}
		let text = chunks.src.clone();
		chunks.set_text(text);
		assert!(chunks.list[80].height > est, "new chunks use the learned per-line height");
		let y = chunks.y_of(40) + 5.0;
		let (k, dy) = chunks.at_y(y);
		assert_eq!((k, dy), (40, 5.0));
	}
}
