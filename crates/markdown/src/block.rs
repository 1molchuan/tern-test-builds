//! The block machine: CommonMark's line-by-line container/leaf algorithm.
//!
//! Each line first walks the open blocks, consuming container prefixes
//! (`>`, list-item indentation) and checking whether each open block
//! continues; then tries block starts (quotes, list items, headings, fences,
//! HTML, rules, tables, math) where the matched container allows new
//! children; then adds the rest of the line to the innermost open leaf, as a
//! lazy paragraph continuation, or to a new paragraph. Closed paragraphs give
//! up their leading link reference definitions. The finished block tree is
//! converted to the AST, running the inline machine on every leaf.
//!
//! Every block remembers where it starts and the last line it holds, so a
//! mapped parse ([`parse`] with a [`SourceMap`]) records each block's span
//! and tiles each leaf with runs as it converts: leaf text keeps its lines
//! (source slices), whose [`Origin`] maps the inline machine's runs back to
//! the source.

use std::borrow::Cow;

use crate::{
	Align, Block, CalloutKind, Cell, Definitions, Document, Inline, ListItem, MAX_DEPTH, Math,
	Options, Severity,
	content::{self, Content, Line, Origin, TextRuns, Tiler},
	inline,
	link::{self, Refs},
	map::{AtomKind, BlockKind, BlockSpan, Marks, Pair, RunKind, SourceMap},
	math,
	tag::{self, HtmlBlock},
};

/// Columns per tab stop.
const TAB_STOP: usize = 4;

/// Parses a document, resolving reference links against `defs` too (a
/// chunk of a larger document), and fills `map` when given.
pub fn parse<'a>(
	src: &'a str,
	opts: Options,
	defs: &Definitions,
	map: Option<&mut SourceMap>,
) -> Document<'a> {
	parse_filtered(src, opts, defs, map, None)
}

/// Prepares only the inline leaves intersecting a source-byte window.
pub fn parse_visible<'a>(
	src: &'a str,
	opts: Options,
	defs: &Definitions,
	window: std::ops::Range<usize>,
) -> Document<'a> {
	parse_filtered(src, opts, defs, None, Some(window))
}

fn parse_filtered<'a>(
	src: &'a str,
	opts: Options,
	defs: &Definitions,
	map: Option<&mut SourceMap>,
	window: Option<std::ops::Range<usize>>,
) -> Document<'a> {
	let lines = source_lines(src);
	let mut machine = Machine::new(src, &lines, defs);
	machine.window = window;
	machine.opts = opts;
	machine.run();
	let mut m = Mapper { map, parent: BlockSpan::ROOT };
	let mut mermaid = 0;
	let mut blocks = machine.children(0, &mut mermaid, &mut m);
	if opts.skip_title && matches!(blocks.first(), Some(Block::Heading { level: 1, .. })) {
		blocks.remove(0);
		if let Some(map) = m.map {
			drop_first(map);
		}
	}
	Document { blocks }
}

/// The link reference definitions `src` defines (block parsing only).
pub fn definitions(src: &str) -> Definitions {
	let lines = source_lines(src);
	let none = Definitions::default();
	let mut machine = Machine::new(src, &lines, &none);
	machine.run();
	let mut defs = Definitions::default();
	for (label, target) in machine.refs.into_local() {
		defs.define(label, target.href.into_owned(), target.title.map(Cow::into_owned));
	}
	defs
}

/// The lines of `src`, without an orphan closing fence.
fn source_lines(src: &str) -> Vec<SrcLine<'_>> {
	let mut lines = split_lines(src);
	if let Some(orphan) = orphan_fence(&lines) {
		lines.remove(orphan);
	}
	lines
}

/// Removes the first block of `map` (a top-level leaf) with its runs and
/// pairs, renumbering the rest.
fn drop_first(map: &mut SourceMap) {
	let first = map.blocks.remove(0);
	let runs = first.runs.end - first.runs.start;
	map.runs
		.drain(first.runs.start as usize..first.runs.end as usize);
	map.pairs.retain(|p| p.open >= first.runs.end);
	for pair in &mut map.pairs {
		pair.open -= runs;
		pair.close -= runs;
	}
	for block in &mut map.blocks {
		block.runs = block.runs.start - runs..block.runs.end - runs;
		if block.parent != BlockSpan::ROOT {
			block.parent -= 1;
		}
	}
}

/// A source line.
#[derive(Clone, Copy, Debug)]
struct SrcLine<'a> {
	/// Text without the line ending.
	text: &'a str,
	/// The line ending as `"\n"` (empty for a final line without one).
	nl:   &'a str,
}

/// Splits `src` at `\n`, `\r\n` and `\r`; a final line ending does not start
/// another line.
fn split_lines(src: &str) -> Vec<SrcLine<'_>> {
	let b = src.as_bytes();
	let mut lines = Vec::new();
	let mut start = 0;
	let mut i = 0;
	while i < b.len() {
		match b[i] {
			b'\n' => {
				lines.push(SrcLine { text: &src[start..i], nl: &src[i..=i] });
				i += 1;
				start = i;
			},
			b'\r' => {
				let crlf = b.get(i + 1) == Some(&b'\n');
				let nl = if crlf { &src[i + 1..i + 2] } else { "\n" };
				lines.push(SrcLine { text: &src[start..i], nl });
				i += if crlf { 2 } else { 1 };
				start = i;
			},
			_ => i += 1,
		}
	}
	if start < b.len() {
		lines.push(SrcLine { text: &src[start..], nl: "" });
	}
	lines
}

/// Up to three spaces of indentation, then a run of three or more backticks
/// or tildes: the run and the trimmed rest of the line.
fn fence_line(text: &str) -> Option<(&str, &str)> {
	let rest = text.trim_start_matches(' ');
	if text.len() - rest.len() > 3 {
		return None;
	}
	let ch = *rest.as_bytes().first()?;
	if ch != b'`' && ch != b'~' {
		return None;
	}
	let len = rest.bytes().take_while(|&c| c == ch).count();
	(len >= 3).then(|| (&rest[..len], rest[len..].trim()))
}

/// The fence left open after pairing every fence line of `lines` in order
/// (an opener with a later closer of its character, at least as long, with
/// no info string), when it has no info string: the line the orphan-fence
/// repair may drop.
fn unpaired_bare(lines: &[SrcLine<'_>]) -> Option<usize> {
	let mut open: Option<(usize, &str, &str)> = None;
	for (i, line) in lines.iter().enumerate() {
		let Some((marker, info)) = fence_line(line.text) else {
			continue;
		};
		match open {
			None => open = Some((i, marker, info)),
			Some((_, m, _))
				if marker.as_bytes()[0] == m.as_bytes()[0]
					&& marker.len() >= m.len()
					&& info.is_empty() =>
			{
				open = None;
			},
			Some(_) => {},
		}
	}
	open
		.filter(|(_, _, info)| info.is_empty())
		.map(|(at, ..)| at)
}

/// Whether the orphan-fence repair drops a line of `src` ([`orphan_fence`]:
/// what comes before and after the unpaired fence decides it).
pub fn drops_orphan_fence(src: &str) -> bool {
	orphan_fence(&split_lines(src)).is_some()
}

/// Whether the orphan-fence repair may drop a line of `src`: a bare fence
/// stays open after pairing its fences. Without one, parsing `src` reads
/// every line as written.
pub fn may_drop_orphan_fence(src: &str) -> bool {
	unpaired_bare(&split_lines(src)).is_some()
}

/// Whether `line` is a GFM table delimiter row under `header` in the strict
/// sense the orphan-fence repair uses: both have pipes, at least two cells,
/// equal counts, `:?-{3,}:?` delimiter cells and no empty header cell.
fn strict_table_delimiter(line: &str, header: &str) -> bool {
	fn cells(s: &str) -> impl Iterator<Item = &str> {
		let t = s.trim();
		let t = t.strip_prefix('|').unwrap_or(t);
		let t = t.strip_suffix('|').unwrap_or(t);
		t.split('|').map(str::trim)
	}
	if !line.contains('|') || !header.contains('|') {
		return false;
	}
	let count = cells(line).count();
	count >= 2
		&& cells(header).count() == count
		&& cells(line).all(|c| {
			let d = c.strip_prefix(':').unwrap_or(c);
			let d = d.strip_suffix(':').unwrap_or(d);
			d.len() >= 3 && d.bytes().all(|b| b == b'-')
		})
		&& cells(header).all(|c| !c.is_empty())
}

/// Whether the trimmed line before an orphan fence introduces a code sample:
/// it ends with the word `code`, `example`, `markdown`, `output`, `snippet`
/// or `source` (any case), optionally followed by `:`.
fn introduces_code(line: &str) -> bool {
	let t = line.trim_end();
	let t = t.strip_suffix(':').unwrap_or(t).trim_end();
	["code", "example", "markdown", "output", "snippet", "source"]
		.iter()
		.any(|word| {
			t.len() >= word.len()
				&& t.is_char_boundary(t.len() - word.len())
				&& t[t.len() - word.len()..].eq_ignore_ascii_case(word)
				&& !t[..t.len() - word.len()]
					.bytes()
					.next_back()
					.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
		})
}

/// The index of an orphan closing fence to drop (omp's model-output repair):
/// a bare fence left unmatched after pairing all fences, preceded by prose
/// that does not introduce code, and followed by both an ATX heading and a
/// GFM table delimiter row. Opened there, it would swallow the rest of the
/// document as code.
fn orphan_fence(lines: &[SrcLine<'_>]) -> Option<usize> {
	let at = unpaired_bare(lines)?;
	let previous = lines[..at]
		.iter()
		.rev()
		.map(|l| l.text.trim())
		.find(|t| !t.is_empty())?;
	if previous.ends_with(':') || introduces_code(previous) {
		return None;
	}
	let mut heading = false;
	let mut table = false;
	for i in at + 1..lines.len() {
		let text = lines[i].text;
		let rest = text.trim_start_matches(' ');
		heading |= text.len() - rest.len() <= 3 && {
			let hashes = rest.bytes().take_while(|&b| b == b'#').count();
			(1..=6).contains(&hashes) && {
				let after = &rest[hashes..];
				after.starts_with([' ', '\t']) && !after.trim().is_empty()
			}
		};
		table |= strict_table_delimiter(text, lines[i - 1].text);
		if heading && table {
			return Some(at);
		}
	}
	None
}

/// Position while consuming a line (cmark's offset/column bookkeeping, with
/// tabs expanded to tab stops of 4).
#[derive(Clone, Copy, Debug)]
struct Cursor<'a> {
	/// The line.
	line:            &'a str,
	/// Byte offset.
	offset:          usize,
	/// Column of `offset`.
	column:          usize,
	/// The tab at `offset` is partly consumed.
	partial:         bool,
	/// Offset of the first non-space character at or after `offset`.
	nonspace:        usize,
	/// Column of `nonspace`.
	nonspace_column: usize,
	/// `nonspace_column - column`.
	indent:          usize,
	/// Nothing but spaces and tabs remain.
	blank:           bool,
}

impl<'a> Cursor<'a> {
	/// A cursor at the start of `line`.
	fn new(line: &'a str) -> Self {
		let mut cur = Self {
			line,
			offset: 0,
			column: 0,
			partial: false,
			nonspace: 0,
			nonspace_column: 0,
			indent: 0,
			blank: false,
		};
		cur.find_nonspace();
		cur
	}

	/// The byte at `at`.
	fn byte(&self, at: usize) -> Option<u8> {
		self.line.as_bytes().get(at).copied()
	}

	/// Locates the first non-space character from `offset` (reusing the
	/// last result while `offset` has not reached it).
	fn find_nonspace(&mut self) {
		if self.nonspace <= self.offset {
			let mut to_tab = TAB_STOP - self.column % TAB_STOP;
			self.nonspace = self.offset;
			self.nonspace_column = self.column;
			loop {
				match self.byte(self.nonspace) {
					Some(b' ') => {
						self.nonspace += 1;
						self.nonspace_column += 1;
						to_tab -= 1;
						if to_tab == 0 {
							to_tab = TAB_STOP;
						}
					},
					Some(b'\t') => {
						self.nonspace += 1;
						self.nonspace_column += to_tab;
						to_tab = TAB_STOP;
					},
					_ => break,
				}
			}
		}
		self.indent = self.nonspace_column - self.column;
		self.blank = self.nonspace >= self.line.len();
	}

	/// Advances by `count` columns (a tab may be partly consumed).
	fn advance_columns(&mut self, mut count: usize) {
		while count > 0 {
			match self.byte(self.offset) {
				Some(b'\t') => {
					let to_tab = TAB_STOP - self.column % TAB_STOP;
					if to_tab > count {
						self.partial = true;
						self.column += count;
						count = 0;
					} else {
						self.partial = false;
						self.column += to_tab;
						self.offset += 1;
						count -= to_tab;
					}
				},
				Some(_) => {
					self.partial = false;
					self.offset += 1;
					self.column += 1;
					count -= 1;
				},
				None => break,
			}
		}
	}

	/// Advances by `count` bytes (whole tabs).
	fn advance_bytes(&mut self, count: usize) {
		for _ in 0..count {
			match self.byte(self.offset) {
				Some(b'\t') => self.column += TAB_STOP - self.column % TAB_STOP,
				Some(_) => self.column += 1,
				None => break,
			}
			self.offset += 1;
			self.partial = false;
		}
	}

	/// The rest of the line from `offset` as a leaf line.
	fn rest(&self, nl: &'a str) -> Line<'a> {
		if self.partial {
			const SPACES: &str = "    ";
			let pad = &SPACES[..TAB_STOP - self.column % TAB_STOP];
			return Line { pad, text: &self.line[self.offset + 1..], nl };
		}
		Line { pad: "", text: &self.line[self.offset..], nl }
	}

	/// The rest of the line from `nonspace` as a leaf line.
	fn rest_from_nonspace(&self, nl: &'a str) -> Line<'a> {
		Line { pad: "", text: &self.line[self.nonspace..], nl }
	}

	/// Consumes the container prefix of a quote or list item, when the line
	/// continues it. `has_children`: the item already holds a block (a blank
	/// line continues only such items).
	fn continues_container(&mut self, kind: &Kind<'_>, has_children: bool) -> bool {
		match *kind {
			Kind::Quote => {
				self.find_nonspace();
				if self.indent > 3 || self.byte(self.nonspace) != Some(b'>') {
					return false;
				}
				self.advance_bytes(self.nonspace + 1 - self.offset);
				if matches!(self.byte(self.offset), Some(b' ' | b'\t')) {
					self.advance_columns(1);
				}
				true
			},
			Kind::Item { marker_offset, padding, .. } => {
				self.find_nonspace();
				if self.indent >= marker_offset + padding {
					self.advance_columns(marker_offset + padding);
					true
				} else if self.blank && has_children {
					self.advance_bytes(self.nonspace - self.offset);
					true
				} else {
					false
				}
			},
			Kind::List { .. } | Kind::Document => true,
			_ => false,
		}
	}
}

/// Kind and content of a block in the tree.
#[derive(Clone, Debug)]
enum Kind<'a> {
	/// The root.
	Document,
	/// `>` block quote (a callout when its first line is `[!KIND]`).
	Quote,
	/// List of items.
	List {
		/// Start number of an ordered list.
		start:  Option<u64>,
		/// Bullet character, or the ordered delimiter (`.` / `)`).
		marker: u8,
		/// Tight (computed when closed).
		tight:  bool,
	},
	/// List item.
	Item {
		/// Columns before the marker.
		marker_offset: usize,
		/// Marker width plus the spaces after it: the content indent.
		padding:       usize,
		/// Marker width in bytes.
		width:         usize,
	},
	/// Paragraph lines.
	Paragraph(Vec<Line<'a>>),
	/// ATX or setext heading.
	Heading {
		/// Level 1..=6.
		level:     u8,
		/// Content lines.
		lines:     Vec<Line<'a>>,
		/// A setext heading's underline (from its first non-space).
		underline: Option<&'a str>,
	},
	/// Thematic break.
	Rule,
	/// Fenced code.
	Fence {
		/// `` ` `` or `~`.
		ch:     u8,
		/// Fence length.
		len:    usize,
		/// Indentation of the opening fence (removed from content lines).
		indent: usize,
		/// Info string.
		info:   &'a str,
		/// Content lines.
		lines:  Vec<Line<'a>>,
	},
	/// Indented code lines.
	Indented(Vec<Line<'a>>),
	/// HTML block.
	Html {
		/// Start condition.
		kind:  HtmlBlock,
		/// Lines.
		lines: Vec<Line<'a>>,
	},
	/// Own-line `$$` / `\[` display math.
	Math {
		/// Line index of the closing delimiter.
		close: usize,
		/// Body lines.
		lines: Vec<Line<'a>>,
	},
	/// Bare `\begin{env}` … `\end{env}` math environment.
	Env {
		/// Line index of the line holding `\end{env}`.
		end:   usize,
		/// Lines.
		lines: Vec<Line<'a>>,
	},
	/// GFM table.
	Table {
		/// Column alignments.
		align: Vec<Align>,
		/// Header row.
		head:  &'a str,
		/// Delimiter row.
		delim: &'a str,
		/// Body rows.
		rows:  Vec<&'a str>,
	},
}

impl Kind<'_> {
	/// Whether a block of this kind may hold a child of kind `child`.
	const fn can_contain(&self, child: &Self) -> bool {
		match self {
			Self::Document | Self::Quote | Self::Item { .. } => !matches!(child, Self::Item { .. }),
			Self::List { .. } => matches!(child, Self::Item { .. }),
			_ => false,
		}
	}

	/// Whether the block takes the rest of the line verbatim (no block
	/// starts are tried inside it).
	const fn is_verbatim(&self) -> bool {
		matches!(
			self,
			Self::Fence { .. }
				| Self::Indented(_)
				| Self::Html { .. }
				| Self::Math { .. }
				| Self::Env { .. }
		)
	}
}

/// A block in the tree.
#[derive(Debug)]
struct Node<'a> {
	/// Kind and content.
	kind:            Kind<'a>,
	/// Child block ids.
	children:        Vec<usize>,
	/// The last line added inside this block was blank.
	last_line_blank: bool,
	/// Line the block started on.
	start_line:      usize,
	/// Source offset the block starts at (its first non-space character;
	/// the indentation of indented code).
	start:           usize,
	/// The last line the block holds (a closing fence or delimiter, a
	/// setext underline, a quote's last `>` line).
	last_line:       usize,
}

impl<'a> Node<'a> {
	/// A new block starting at source offset `start` of line `start_line`.
	const fn new(kind: Kind<'a>, start_line: usize, start: usize) -> Self {
		Self {
			kind,
			children: Vec::new(),
			last_line_blank: false,
			start_line,
			start,
			last_line: start_line,
		}
	}
}

/// Outcome of checking whether an open block continues on a line.
enum Continues {
	/// It continues.
	Yes,
	/// It does not (it and the blocks inside it close unless the line is a
	/// lazy paragraph continuation).
	No,
	/// The line closed it (a closing fence or math delimiter) and is done.
	Consumed,
}

/// The block machine's state.
struct Machine<'s, 'a, 'd> {
	/// The source.
	src:       &'a str,
	/// Its lines.
	lines:     &'s [SrcLine<'a>],
	/// Block arena (0 is the document).
	nodes:     Vec<Node<'a>>,
	/// Open blocks, outermost first.
	open:      Vec<usize>,
	/// Link reference definitions.
	refs:      Refs<'a, 'd>,
	/// Source offset where a block started on the current line begins.
	here:      usize,
	/// Index of the current line.
	line_no:   usize,
	/// Position in the current line.
	cur:       Cursor<'a>,
	/// Math delimiters with no closer from a line on (lookahead cache).
	unclosed:  Vec<(Unclosed<'a>, usize)>,
	/// The fence still open at the end of the source.
	eof_fence: Option<usize>,
	/// Inline leaves outside this source interval are deferred.
	window:    Option<std::ops::Range<usize>>,
	/// How it parses: trailing spaces, line breaks, math.
	opts:      Options,
}

/// A math opener whose closer a lookahead searches for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unclosed<'a> {
	/// An own-line display block.
	Fence(math::Fence),
	/// A bare environment (`\end{name}` never occurs in a container prefix,
	/// so a miss holds at any depth).
	Env(&'a str),
}

/// A list marker at the start of a line's content.
struct Marker {
	/// Start number of an ordered marker.
	start: Option<u64>,
	/// Bullet character or ordered delimiter.
	ch:    u8,
	/// Marker width in bytes.
	width: usize,
}

/// The list marker at the start of `rest`, followed by a space, tab or the
/// line end.
fn list_marker(rest: &str) -> Option<Marker> {
	let b = rest.as_bytes();
	let (start, ch, width) = match b.first()? {
		c @ (b'-' | b'+' | b'*') => (None, *c, 1),
		c if c.is_ascii_digit() => {
			let digits = b.iter().take_while(|c| c.is_ascii_digit()).count();
			let delim = *b.get(digits)?;
			if digits > 9 || (delim != b'.' && delim != b')') {
				return None;
			}
			(rest[..digits].parse().ok(), delim, digits + 1)
		},
		_ => return None,
	};
	matches!(b.get(width), None | Some(b' ' | b'\t')).then_some(Marker { start, ch, width })
}

/// An ATX heading: level and content (closing `#`s removed; trailing spaces
/// and tabs too unless `spaces` keeps them).
fn atx_heading(rest: &str, spaces: bool) -> Option<(u8, &str)> {
	let level = rest.bytes().take_while(|&b| b == b'#').count();
	let after = &rest[level..];
	if !(1..=6).contains(&level) || !(after.is_empty() || after.starts_with([' ', '\t'])) {
		return None;
	}
	let mut content = after.trim_start_matches([' ', '\t']);
	let trimmed = content.trim_end_matches([' ', '\t']);
	let without = trimmed.trim_end_matches('#');
	if without.len() < trimmed.len() && (without.is_empty() || without.ends_with([' ', '\t'])) {
		content = without.trim_end_matches([' ', '\t']);
	} else if !spaces {
		content = trimmed;
	}
	u8::try_from(level).ok().map(|level| (level, content))
}

/// An opening code fence: character and length (a backtick fence's info
/// string may not contain backticks).
fn fence_open(rest: &str) -> Option<(u8, usize)> {
	let ch = *rest.as_bytes().first()?;
	if ch != b'`' && ch != b'~' {
		return None;
	}
	let len = rest.bytes().take_while(|&c| c == ch).count();
	(len >= 3 && !(ch == b'`' && rest[len..].contains('`'))).then_some((ch, len))
}

/// Whether `rest` closes a fence of `len` `ch`s.
fn fence_closes(rest: &str, ch: u8, len: usize) -> bool {
	let run = rest.bytes().take_while(|&c| c == ch).count();
	run >= len && rest[run..].bytes().all(|c| c == b' ' || c == b'\t')
}

/// A setext underline: level 1 for `=`, 2 for `-`.
fn setext_underline(rest: &str) -> Option<u8> {
	let t = rest.trim_end_matches([' ', '\t']);
	if !t.is_empty() && t.bytes().all(|b| b == b'=') {
		Some(1)
	} else if !t.is_empty() && t.bytes().all(|b| b == b'-') {
		Some(2)
	} else {
		None
	}
}

/// A thematic break: three or more of one of `-*_` (CommonMark) or
/// `─━═=–—` (omp's section dividers), spaces and tabs allowed between.
fn is_rule(rest: &str) -> bool {
	let mut chars = rest.chars().filter(|&c| c != ' ' && c != '\t');
	let Some(first) = chars.next() else {
		return false;
	};
	if !matches!(first, '-' | '*' | '_' | '─' | '━' | '═' | '=' | '–' | '—') {
		return false;
	}
	let mut count = 1;
	for c in chars {
		if c != first {
			return false;
		}
		count += 1;
	}
	count >= 3
}

/// Splits a table row into cells, each as the source pieces that remain
/// once the backslashes of `\|` are dropped: outer pipes removed, cells
/// trimmed. When `opts` reads math, pipes inside a math span (`$|x|$`,
/// `\(\|v\|\)`) belong to the TeX and neither split nor unescape.
fn row_cells(row: &str, opts: Options) -> Vec<Vec<&str>> {
	let t = row.trim_matches([' ', '\t']);
	let t = t.strip_prefix('|').unwrap_or(t);
	let b = t.as_bytes();
	let mut end = t.len();
	if t.ends_with('|') {
		let slashes = b[..end - 1]
			.iter()
			.rev()
			.take_while(|&&c| c == b'\\')
			.count();
		if slashes.is_multiple_of(2) {
			end -= 1;
		}
	}
	let mut cells = Vec::new();
	let mut pieces = Vec::new();
	let mut piece = 0;
	let mut i = 0;
	while i < end {
		match b[i] {
			b'\\' if b.get(i + 1) == Some(&b'|') => {
				pieces.push(&t[piece..i]);
				piece = i + 1;
				i += 2;
			},
			b'$' | b'\\' if let Some(span) = opts.math.span(&t[..end], i) => i = span.end,
			b'\\' => i += 2,
			b'|' => {
				pieces.push(&t[piece..i]);
				cells.push(trim_pieces(std::mem::take(&mut pieces)));
				piece = i + 1;
				i += 1;
			},
			_ => i += 1,
		}
	}
	pieces.push(&t[piece..end.min(t.len())]);
	cells.push(trim_pieces(pieces));
	cells
}

/// Trims spaces and tabs off the ends of a cell's pieces.
fn trim_pieces(mut pieces: Vec<&str>) -> Vec<&str> {
	if let Some(first) = pieces.first_mut() {
		*first = first.trim_start_matches([' ', '\t']);
	}
	if let Some(last) = pieces.last_mut() {
		*last = last.trim_end_matches([' ', '\t']);
	}
	pieces.retain(|p| !p.is_empty());
	pieces
}

/// Column alignments of a delimiter row, when `row` is one (every cell
/// `:?-+:?`).
fn delimiter_row(row: &str, opts: Options) -> Option<Vec<Align>> {
	row_cells(row, opts)
		.into_iter()
		.map(|cell| {
			let [cell] = cell.as_slice() else {
				return None;
			};
			let left = cell.starts_with(':');
			let right = cell.len() > 1 && cell.ends_with(':');
			let dashes = &cell[usize::from(left)..cell.len() - usize::from(right)];
			if dashes.is_empty() || !dashes.bytes().all(|b| b == b'-') {
				return None;
			}
			Some(match (left, right) {
				(true, true) => Align::Center,
				(false, true) => Align::Right,
				_ => Align::Left,
			})
		})
		.collect()
}

/// The heading slug: lowercase plain text, runs of anything but `[a-z0-9]`
/// collapsed to `-`, no leading or trailing `-`.
pub fn slug(content: &[Inline<'_>]) -> String {
	let text = inline::plain(content);
	let mut out = String::with_capacity(text.len());
	let mut dash = false;
	for c in text.chars().flat_map(char::to_lowercase) {
		if c.is_ascii_lowercase() || c.is_ascii_digit() {
			if dash && !out.is_empty() {
				out.push('-');
			}
			dash = false;
			out.push(c);
		} else {
			dash = true;
		}
	}
	out
}

impl<'s, 'a, 'd> Machine<'s, 'a, 'd> {
	/// A machine over `lines` of `src`, resolving references against `defs`
	/// too.
	fn new(src: &'a str, lines: &'s [SrcLine<'a>], defs: &'d Definitions) -> Self {
		Self {
			src,
			lines,
			nodes: vec![Node::new(Kind::Document, 0, 0)],
			open: vec![0],
			refs: Refs::new(defs),
			here: 0,
			line_no: 0,
			cur: Cursor::new(""),
			unclosed: Vec::new(),
			eof_fence: None,
			window: None,
			opts: Options::default(),
		}
	}

	/// Runs the machine over every line and closes the document.
	fn run(&mut self) {
		for i in 0..self.lines.len() {
			self.line(i);
		}
		// A fence is a leaf: when one is open it is the innermost open block.
		self.eof_fence = self
			.open
			.last()
			.copied()
			.filter(|&id| matches!(self.nodes[id].kind, Kind::Fence { .. }));
		self.close_from(0);
	}

	/// Source offset of `s`, a slice of the source.
	fn at(&self, s: &str) -> usize {
		content::offset_in(self.src, s).expect("block text is a source slice")
	}

	/// Source offset of the end of line `i` (before its line ending).
	fn line_end(&self, i: usize) -> usize {
		let line = self.lines[i].text;
		self.at(line) + line.len()
	}

	/// Source offset where leaf line `line` starts (at the tab its pad
	/// stands for).
	fn line_start(&self, line: &Line<'a>) -> usize {
		self.at(line.text) - usize::from(!line.pad.is_empty())
	}

	/// Source offset where leaf line `line` ends.
	fn leaf_line_end(&self, line: &Line<'a>) -> usize {
		self.at(line.text) + line.text.len()
	}

	/// Processes line `i`.
	fn line(&mut self, i: usize) {
		let line = self.lines[i];
		self.line_no = i;
		self.cur = Cursor::new(line.text);
		let line_at = self.at(line.text);

		let mut matched = 0;
		for depth in 1..self.open.len() {
			match self.continues(depth) {
				Continues::Yes => {
					matched = depth;
					let id = self.open[depth];
					if matches!(self.nodes[id].kind, Kind::Quote) {
						self.nodes[id].last_line = i;
					}
				},
				Continues::No => break,
				Continues::Consumed => {
					let id = self.open[depth];
					self.nodes[id].last_line = i;
					self.close_from(depth);
					return;
				},
			}
		}
		let all_matched = matched == self.open.len() - 1;
		let tip_paragraph = matches!(self.kind(self.open.len() - 1), Kind::Paragraph(_));
		let mut container = matched;
		let mut consumed = false;

		loop {
			if self.kind(container).is_verbatim() {
				break;
			}
			self.cur.find_nonspace();
			let cur = self.cur;
			let indented = cur.indent >= 4;
			let rest = &line.text[cur.nonspace..];
			self.here = line_at + cur.nonspace;
			let paragraph = matches!(self.kind(container), Kind::Paragraph(_));
			let para_like = paragraph || matches!(self.kind(container), Kind::Table { .. });
			let interrupting = para_like || (!all_matched && tip_paragraph);
			if !indented && rest.starts_with('>') && self.nests(container) {
				self.cur.advance_bytes(cur.nonspace + 1 - cur.offset);
				if matches!(self.cur.byte(self.cur.offset), Some(b' ' | b'\t')) {
					self.cur.advance_columns(1);
				}
				container = self.add(container, Kind::Quote);
				continue;
			}
			if !indented && let Some((level, text)) = atx_heading(rest, self.opts.trailing_spaces) {
				let lines = vec![Line { pad: "", text, nl: "" }];
				let heading = Kind::Heading { level, lines, underline: None };
				container = self.add(container, heading);
				consumed = true;
				break;
			}
			if !indented && let Some((ch, len)) = fence_open(rest) {
				let info = rest[len..].trim_matches([' ', '\t']);
				let fence = Kind::Fence { ch, len, indent: cur.indent, info, lines: Vec::new() };
				container = self.add(container, fence);
				consumed = true;
				break;
			}
			if !indented
				&& let Some(kind) = HtmlBlock::start(rest)
				&& (kind != HtmlBlock::Tag || !interrupting || !tag::reread_inline(tag::tag_name(rest)))
			{
				container = self.add(container, Kind::Html { kind, lines: Vec::new() });
				break;
			}
			if !indented
				&& paragraph
				&& let Some(level) = setext_underline(rest)
				&& self.setext(container, level)
			{
				consumed = true;
				break;
			}
			if !indented
				&& paragraph
				&& let Some(table) = self.table(container, rest)
			{
				container = table;
				consumed = true;
				break;
			}
			if !indented && is_rule(rest) {
				container = self.add(container, Kind::Rule);
				consumed = true;
				break;
			}
			if !indented
				&& !interrupting
				&& self.opts.math != Math::Off
				&& let Some(fence) = math::Fence::open(&line.text[cur.offset..])
				&& (self.opts.math != Math::Double || fence == math::Fence::Dollars)
				&& let Some(close) = self.math_close(container, fence)
			{
				container = self.add(container, Kind::Math { close, lines: Vec::new() });
				consumed = true;
				break;
			}
			if !indented
				&& matches!(self.opts.math, Math::On | Math::Strict)
				&& let Some(name) = math::env_begin(&line.text[cur.offset..])
				&& let Some(end) = self.env_end(container - usize::from(para_like), name)
			{
				let mut lines = Vec::new();
				if paragraph && let Kind::Paragraph(para) = &mut self.nodes[self.open[container]].kind {
					lines.extend(para.pop_if(|l| math::pulls_into_env(l.text)));
				}
				if let Some(first) = lines.first() {
					self.here = self.at(first.text);
				}
				container = self.add(container, Kind::Env { end, lines });
				break;
			}
			if !indented
				&& self.nests(container)
				&& let Some(marker) = list_marker(rest)
				&& (!para_like
					|| (marker.start.is_none_or(|n| n == 1)
						&& !rest[marker.width..].trim_matches([' ', '\t']).is_empty()))
			{
				container = self.list_item(container, &marker);
				continue;
			}
			if indented && !tip_paragraph && !cur.blank {
				self.here = line_at + cur.offset;
				self.cur.advance_columns(TAB_STOP);
				container = self.add(container, Kind::Indented(Vec::new()));
				break;
			}
			break;
		}

		self.cur.find_nonspace();
		let blank = self.cur.blank;
		let id = self.open[container];
		if blank && let Some(&last) = self.nodes[id].children.last() {
			self.nodes[last].last_line_blank = true;
		}
		let last_line_blank = blank
			&& !matches!(
				self.nodes[id].kind,
				Kind::Quote
					| Kind::Heading { .. }
					| Kind::Rule
					| Kind::Fence { .. }
					| Kind::Math { .. }
			)
			&& !(matches!(self.nodes[id].kind, Kind::Item { .. })
				&& self.nodes[id].children.is_empty()
				&& self.nodes[id].start_line == i);
		self.nodes[id].last_line_blank = last_line_blank;
		for &ancestor in &self.open[..container] {
			self.nodes[ancestor].last_line_blank = false;
		}
		if self.open.len() - 1 > container && tip_paragraph && !blank {
			let text = self.cur.rest_from_nonspace(line.nl);
			let tip = self.open[self.open.len() - 1];
			self.nodes[tip].last_line = i;
			if let Kind::Paragraph(lines) = &mut self.nodes[tip].kind {
				lines.push(text);
			}
			return;
		}
		self.close_from(container + 1);
		if consumed {
			return;
		}
		let rest = self.cur.rest(line.nl);
		let text = self.cur.rest_from_nonspace(line.nl);
		let line_no = self.line_no;
		self.nodes[id].last_line = line_no;
		match &mut self.nodes[id].kind {
			Kind::Fence { lines, .. } | Kind::Indented(lines) | Kind::Math { lines, .. } => {
				lines.push(rest);
			},
			Kind::Env { lines, end } => {
				lines.push(rest);
				if *end == line_no {
					self.close_from(container);
				}
			},
			Kind::Html { kind, lines } => {
				lines.push(rest);
				if kind.ends_at(rest.text) {
					self.close_from(container);
				}
			},
			Kind::Paragraph(lines) => lines.push(text),
			Kind::Table { rows, .. } => rows.push(text.text),
			Kind::Heading { .. } | Kind::Rule => {},
			Kind::Document | Kind::Quote | Kind::List { .. } | Kind::Item { .. } => {
				if !blank {
					self.here = line_at + self.cur.nonspace;
					self.add(container, Kind::Paragraph(vec![text]));
				}
			},
		}
	}

	/// Kind of the open block at `depth`.
	fn kind(&self, depth: usize) -> &Kind<'a> {
		&self.nodes[self.open[depth]].kind
	}

	/// Whether the open block at `depth` continues on the current line,
	/// consuming its prefix.
	fn continues(&mut self, depth: usize) -> Continues {
		let id = self.open[depth];
		let has_children = !self.nodes[id].children.is_empty();
		let cur = &mut self.cur;
		match &self.nodes[id].kind {
			kind @ (Kind::Quote | Kind::Item { .. } | Kind::List { .. } | Kind::Document) => {
				if cur.continues_container(kind, has_children) {
					Continues::Yes
				} else {
					Continues::No
				}
			},
			&Kind::Fence { ch, len, indent, .. } => {
				cur.find_nonspace();
				if cur.indent <= 3 && fence_closes(&cur.line[cur.nonspace..], ch, len) {
					return Continues::Consumed;
				}
				let mut left = indent;
				while left > 0 && matches!(cur.byte(cur.offset), Some(b' ' | b'\t')) {
					cur.advance_columns(1);
					left -= 1;
				}
				Continues::Yes
			},
			Kind::Indented(_) => {
				cur.find_nonspace();
				if cur.indent >= TAB_STOP {
					cur.advance_columns(TAB_STOP);
					Continues::Yes
				} else if cur.blank {
					cur.advance_bytes(cur.nonspace - cur.offset);
					Continues::Yes
				} else {
					Continues::No
				}
			},
			Kind::Html { kind, lines } => {
				cur.find_nonspace();
				let ends = if cur.blank {
					kind.ends_at_blank()
				} else {
					lines.last().is_some_and(|last| {
						kind.ends_before(last.text, &cur.line[cur.nonspace..], cur.indent)
					})
				};
				if ends { Continues::No } else { Continues::Yes }
			},
			Kind::Paragraph(_) | Kind::Table { .. } => {
				cur.find_nonspace();
				if cur.blank {
					Continues::No
				} else {
					Continues::Yes
				}
			},
			Kind::Heading { .. } | Kind::Rule => Continues::No,
			&Kind::Math { close, .. } => {
				if close == self.line_no {
					Continues::Consumed
				} else {
					Continues::Yes
				}
			},
			Kind::Env { .. } => Continues::Yes,
		}
	}

	/// Whether a `>` or list marker opens a container under the open block
	/// at `depth`: from [`MAX_DEPTH`] on they stay text, so the tree nests
	/// no deeper. An open list still takes sibling items.
	fn nests(&self, depth: usize) -> bool {
		depth < MAX_DEPTH || matches!(self.kind(depth), Kind::List { .. })
	}

	/// Adds a block of `kind` under the open block at `depth` (closing the
	/// unmatched blocks below it, and going up while the parent cannot hold
	/// `kind`); returns the new block's depth.
	fn add(&mut self, depth: usize, kind: Kind<'a>) -> usize {
		self.close_from(depth + 1);
		let mut depth = depth;
		while !self.kind(depth).can_contain(&kind) {
			self.close_from(depth);
			depth -= 1;
		}
		let id = self.nodes.len();
		self.nodes.push(Node::new(kind, self.line_no, self.here));
		let parent = self.open[depth];
		self.nodes[parent].children.push(id);
		self.open.push(id);
		depth + 1
	}

	/// Closes the open blocks at `depth` and deeper.
	fn close_from(&mut self, depth: usize) {
		while self.open.len() > depth {
			let Some(id) = self.open.pop() else {
				break;
			};
			self.finalize(id);
		}
	}

	/// Finishes a closed block: paragraphs give up their leading reference
	/// definitions, indented code its trailing blank lines, lists get their
	/// tightness.
	fn finalize(&mut self, id: usize) {
		match &mut self.nodes[id].kind {
			Kind::Paragraph(lines) => extract_definitions(self.src, lines, &mut self.refs),
			Kind::Indented(lines) => {
				while lines
					.pop_if(|l| l.text.trim_matches([' ', '\t']).is_empty())
					.is_some()
				{}
			},
			Kind::List { .. } => {
				let tight = self.is_tight(id);
				if let Kind::List { tight: t, .. } = &mut self.nodes[id].kind {
					*t = tight;
				}
			},
			_ => {},
		}
	}

	/// CommonMark list tightness: no item is followed by a blank line before
	/// the next item, and no item has a blank line between its blocks.
	fn is_tight(&self, list: usize) -> bool {
		let items = &self.nodes[list].children;
		items.iter().enumerate().all(|(k, &item)| {
			let has_next = k + 1 < items.len();
			if self.nodes[item].last_line_blank && has_next {
				return false;
			}
			let subs = &self.nodes[item].children;
			subs
				.iter()
				.enumerate()
				.all(|(j, &sub)| !((has_next || j + 1 < subs.len()) && self.ends_with_blank(sub)))
		})
	}

	/// Whether a block ends with a blank line (looking into the last item
	/// of lists).
	fn ends_with_blank(&self, id: usize) -> bool {
		let mut cur = Some(id);
		while let Some(c) = cur {
			if self.nodes[c].last_line_blank {
				return true;
			}
			cur = match self.nodes[c].kind {
				Kind::List { .. } | Kind::Item { .. } => self.nodes[c].children.last().copied(),
				_ => None,
			};
		}
		false
	}

	/// Turns the paragraph at `depth` into a setext heading, unless nothing
	/// but reference definitions is left in it.
	fn setext(&mut self, depth: usize, level: u8) -> bool {
		let id = self.open[depth];
		let Kind::Paragraph(lines) = &mut self.nodes[id].kind else {
			return false;
		};
		extract_definitions(self.src, lines, &mut self.refs);
		if lines.is_empty() {
			return false;
		}
		let lines = std::mem::take(lines);
		let underline = Some(&self.cur.line[self.cur.nonspace..]);
		self.nodes[id].kind = Kind::Heading { level, lines, underline };
		self.nodes[id].last_line = self.line_no;
		true
	}

	/// Starts a table when `rest` is a delimiter row whose cell count
	/// matches the last line of the paragraph at `depth` (its header); the
	/// earlier paragraph lines stay a paragraph. Returns the table's depth.
	fn table(&mut self, depth: usize, rest: &'a str) -> Option<usize> {
		let Kind::Paragraph(lines) = self.kind(depth) else {
			return None;
		};
		let head = lines.last()?.text;
		if !rest.contains('|') && !head.contains('|') {
			return None;
		}
		let align = delimiter_row(rest, self.opts)?;
		if row_cells(head, self.opts).len() != align.len() {
			return None;
		}
		let id = self.open[depth];
		if let Kind::Paragraph(lines) = &mut self.nodes[id].kind {
			lines.pop();
		}
		self.here = self.at(head);
		Some(self.add(depth, Kind::Table { align, head, delim: rest, rows: Vec::new() }))
	}

	/// Starts a list item (and a list, unless the open one continues).
	fn list_item(&mut self, depth: usize, marker: &Marker) -> usize {
		let cur = self.cur;
		self
			.cur
			.advance_bytes(cur.nonspace + marker.width - cur.offset);
		let save = self.cur;
		while self.cur.column - save.column <= 5
			&& matches!(self.cur.byte(self.cur.offset), Some(b' ' | b'\t'))
		{
			self.cur.advance_columns(1);
		}
		let spaces = self.cur.column - save.column;
		let padding = if !(1..5).contains(&spaces) || self.cur.offset >= self.cur.line.len() {
			self.cur = save;
			if spaces > 0 {
				self.cur.advance_columns(1);
			}
			marker.width + 1
		} else {
			marker.width + spaces
		};
		let continues = matches!(
			*self.kind(depth),
			Kind::List { start, marker: m, .. } if m == marker.ch && start.is_some() == marker.start.is_some()
		);
		let mut depth = depth;
		if !continues {
			let list = Kind::List { start: marker.start, marker: marker.ch, tight: true };
			depth = self.add(depth, list);
		}
		let item = Kind::Item { marker_offset: cur.indent, padding, width: marker.width };
		self.add(depth, item)
	}

	/// The cursor past the prefixes of the open containers down to `depth`
	/// on line `i`, when they all continue there (items are assumed to hold
	/// a block, so blank lines continue them).
	fn containers_continue(&self, i: usize, depth: usize) -> Option<Cursor<'a>> {
		let mut cur = Cursor::new(self.lines[i].text);
		for d in 1..=depth {
			if !cur.continues_container(self.kind(d), true) {
				return None;
			}
		}
		Some(cur)
	}

	/// Line index of the delimiter closing an own-line display block opened
	/// on the current line inside the container at `depth`: the body is at
	/// least one line and not blank, and every line up to the closer stays
	/// inside the container.
	fn math_close(&mut self, depth: usize, fence: math::Fence) -> Option<usize> {
		let unclosed = Unclosed::Fence(fence);
		if depth == 0 && self.is_unclosed(unclosed) {
			return None;
		}
		let mut blank = true;
		for i in self.line_no + 1..self.lines.len() {
			let cur = self.containers_continue(i, depth)?;
			let rest = &cur.line[cur.offset..];
			if i > self.line_no + 1 && fence.closes(rest) {
				return (!blank).then_some(i);
			}
			blank &= rest.trim().is_empty();
		}
		if depth == 0 {
			self.unclosed.push((unclosed, self.line_no));
		}
		None
	}

	/// Whether a lookahead from an earlier line already found no closer for
	/// `unclosed` up to the end.
	fn is_unclosed(&self, unclosed: Unclosed<'a>) -> bool {
		self
			.unclosed
			.iter()
			.any(|&(u, line)| u == unclosed && line <= self.line_no)
	}

	/// Line index holding the `\end{name}` of a bare environment begun on
	/// the current line, with no blank line before it and every line inside
	/// the container at `depth`.
	fn env_end(&mut self, depth: usize, name: &'a str) -> Option<usize> {
		if math::env_ends(self.cur.line, name) {
			return Some(self.line_no);
		}
		let unclosed = Unclosed::Env(name);
		if self.is_unclosed(unclosed) {
			return None;
		}
		for i in self.line_no + 1..self.lines.len() {
			let cur = self.containers_continue(i, depth)?;
			let rest = &cur.line[cur.offset..];
			if rest.trim().is_empty() {
				return None;
			}
			if math::env_ends(rest, name) {
				return Some(i);
			}
		}
		self.unclosed.push((unclosed, self.line_no));
		None
	}

	/// The AST of the children of block `id`; `mermaid` numbers the mermaid
	/// fences of the enclosing (sub)document.
	fn children(&self, id: usize, mermaid: &mut usize, m: &mut Mapper<'_>) -> Vec<Block<'a>> {
		self.nodes[id]
			.children
			.iter()
			.filter_map(|&child| self.block(child, mermaid, m))
			.collect()
	}

	/// The AST of block `id`: `None` for a paragraph that held only
	/// reference definitions, and for the document and list items, which
	/// are never block children.
	fn block(&self, id: usize, mermaid: &mut usize, m: &mut Mapper<'_>) -> Option<Block<'a>> {
		let node = &self.nodes[id];
		Some(match &node.kind {
			Kind::Document | Kind::Item { .. } => return None,
			Kind::Quote => self.quote(id, m),
			Kind::List { start, tight, .. } => {
				let kind = BlockKind::List { ordered: start.is_some(), tight: *tight };
				let open = m.open(kind, node.start);
				let items: Vec<ListItem<'a>> = node
					.children
					.iter()
					.map(|&item| self.item(item, mermaid, m))
					.collect();
				m.close(open, node.start);
				let tasks = items.iter().any(|item| item.task.is_some());
				Block::List { start: *start, tight: *tight, tasks, items }
			},
			Kind::Paragraph(lines) => return self.paragraph(lines, m),
			Kind::Heading { level, lines, underline } => {
				self.heading(node, *level, lines, *underline, m)
			},
			Kind::Rule => {
				m.leaf(BlockKind::Rule, node.start..self.line_end(node.start_line), |_| {});
				Block::Rule
			},
			Kind::Fence { len, info, lines, .. } => {
				let lang = info.split([' ', '\t']).next().unwrap_or_default();
				let text = content::join(self.src, lines).into_cow();
				let span = node.start..self.line_end(node.last_line);
				if lang.eq_ignore_ascii_case("mermaid") {
					*mermaid += 1;
					m.atom(BlockKind::Mermaid, span, AtomKind::Mermaid);
					Block::Mermaid {
						index:  *mermaid - 1,
						source: text,
						closed: self.eof_fence != Some(id),
					}
				} else {
					// An SVG fence maps as the code block it is written as (editors
					// edit its source in place); the tree draws it.
					if m.on() {
						let opened = self.line_end(node.start_line);
						let body = self.body(lines).unwrap_or(opened..opened);
						let info = self.at(info)..self.at(info) + info.len();
						let kind = BlockKind::Code {
							open: content::to_u32(&(node.start..node.start + len)),
							info: content::to_u32(&info),
							body: content::to_u32(&body),
						};
						m.leaf(kind, span, |t| code_runs(self.src, lines, &text, t));
					}
					let closed = self.eof_fence != Some(id);
					if lang.eq_ignore_ascii_case("svg") {
						Block::Svg { source: text, closed }
					} else {
						Block::Code { lang, text, closed }
					}
				}
			},
			Kind::Indented(lines) => {
				let text = content::join(self.src, lines).into_cow();
				if m.on()
					&& let Some(body) = self.body(lines)
				{
					let kind = BlockKind::Code {
						open: content::to_u32(&(node.start..body.start)),
						info: content::to_u32(&(body.start..body.start)),
						body: content::to_u32(&body),
					};
					m.leaf(kind, node.start..body.end, |t| code_runs(self.src, lines, &text, t));
				}
				Block::Code { lang: "", text, closed: true }
			},
			Kind::Html { lines, .. } => {
				let img = |line: &Line<'_>| {
					let text = line.text.trim_ascii_start().as_bytes();
					text.len() > 4 && text[..4].eq_ignore_ascii_case(b"<img")
				};
				if lines.first().is_some_and(img)
					&& tag::only_images(content::join(self.src, lines).as_str())
				{
					// A paragraph of the images, each tag one image atom.
					let lines: Vec<Line<'a>> = lines
						.iter()
						.map(|line| Line { pad: "", text: line.text.trim_ascii_start(), nl: line.nl })
						.collect();
					return self.paragraph(&lines, m);
				}
				if let Some(body) = self.body(lines) {
					m.atom(BlockKind::Html, body, AtomKind::Html);
				}
				Block::Html(content::join(self.src, lines).into_cow())
			},
			Kind::Math { lines, close } => {
				m.atom(BlockKind::Math, node.start..self.line_end(*close), AtomKind::Math);
				Block::Math { tex: content::join(self.src, lines).into_cow() }
			},
			Kind::Env { lines, .. } => {
				if let Some(body) = self.body(lines) {
					m.atom(BlockKind::Math, body, AtomKind::Math);
				}
				Block::Math { tex: content::join(self.src, &trimmed(lines)).into_cow() }
			},
			Kind::Table { align, head, delim, rows } => {
				self.table_block(node, align, (head, delim), rows, m)
			},
		})
	}

	/// Source range of leaf `lines`: from the first one's start to the last
	/// one's end; `None` without lines.
	fn body(&self, lines: &[Line<'a>]) -> Option<std::ops::Range<usize>> {
		let (first, last) = (lines.first()?, lines.last()?);
		Some(self.line_start(first)..self.leaf_line_end(last))
	}

	/// A paragraph's or heading's `lines` as inline content: the last one's
	/// trailing spaces and tabs dropped unless kept.
	fn content_lines(&self, lines: &[Line<'a>]) -> Vec<Line<'a>> {
		if self.opts.trailing_spaces {
			lines.to_vec()
		} else {
			trimmed(lines)
		}
	}

	/// Inline content, with its runs when mapping.
	fn inlines(&self, content: &Content<'a>, m: &Mapper<'_>) -> (Vec<Inline<'a>>, Option<TextRuns>) {
		if !m.on()
			&& let Some(window) = &self.window
			&& content
				.source_range(self.src)
				.is_some_and(|span| span.end <= window.start || span.start >= window.end)
		{
			return (Vec::new(), None);
		}
		if m.on() {
			let mut runs = TextRuns::default();
			let nodes = inline::parse_mapped(content, &self.refs, self.opts, &mut runs);
			(nodes, Some(runs))
		} else {
			(inline::parse(content, &self.refs, self.opts), None)
		}
	}

	/// A heading: ATX (its line from `node.start`) or setext (content lines
	/// and `underline`).
	fn heading(
		&self,
		node: &Node<'a>,
		level: u8,
		lines: &[Line<'a>],
		underline: Option<&'a str>,
		m: &mut Mapper<'_>,
	) -> Block<'a> {
		let lines = self.content_lines(lines);
		let (content, runs) = self.inlines(&content::join(self.src, &lines), m);
		if let Some(runs) = runs {
			let (span, marker) = match underline {
				None => {
					let span = node.start..self.line_end(node.start_line);
					(span, node.start..node.start + usize::from(level))
				},
				Some(u) => {
					let at = self.at(u);
					let span = self.line_start(&lines[0])..self.line_end(node.last_line);
					(span, at..at + u.trim_end_matches([' ', '\t']).len())
				},
			};
			let kind = BlockKind::Heading { level, marker: content::to_u32(&marker) };
			m.leaf(kind, span, |t| Origin::of_lines(self.src, &lines).emit(&runs, t));
		}
		Block::Heading { level, id: slug(&content), content }
	}

	/// A paragraph, or display math when it is a single display-math span.
	fn paragraph(&self, lines: &[Line<'a>], m: &mut Mapper<'_>) -> Option<Block<'a>> {
		let (first, last) = (lines.first()?, lines.last()?);
		let span = self.line_start(first)..self.leaf_line_end(last);
		let lines = self.content_lines(lines);
		let (mut content, runs) = self.inlines(&content::join(self.src, &lines), m);
		if let [Inline::Math { display: true, .. }] = content.as_slice()
			&& let Some(Inline::Math { tex, .. }) = content.pop()
		{
			m.atom(BlockKind::Math, span, AtomKind::Math);
			return Some(Block::Math { tex });
		}
		if let Some(runs) = runs {
			m.leaf(BlockKind::Paragraph, span, |t| Origin::of_lines(self.src, &lines).emit(&runs, t));
		}
		Some(Block::Paragraph(content))
	}

	/// A block quote, or a callout when its first line is `[!KIND]`.
	fn quote(&self, id: usize, m: &mut Mapper<'_>) -> Block<'a> {
		let mut mermaid = 0;
		let node = &self.nodes[id];
		let children = &node.children;
		let marker = children
			.first()
			.and_then(|&first| match &self.nodes[first].kind {
				Kind::Paragraph(lines) => {
					let name = lines
						.first()?
						.text
						.trim_end_matches([' ', '\t'])
						.strip_circumfix("[!", ']')?;
					CalloutKind::from_name(name).map(|kind| (kind, &lines[1..]))
				},
				_ => None,
			});
		let map_kind = if marker.is_some() {
			BlockKind::Callout
		} else {
			BlockKind::Quote
		};
		let open = m.open(map_kind, node.start);
		let block = match marker {
			None => Block::Quote(self.children(id, &mut mermaid, m)),
			Some((kind, rest)) => {
				let mut blocks: Vec<Block<'a>> = self.paragraph(rest, m).into_iter().collect();
				blocks.extend(
					children[1..]
						.iter()
						.filter_map(|&child| self.block(child, &mut mermaid, m)),
				);
				Block::Callout { kind, blocks }
			},
		};
		m.close(open, self.line_end(node.last_line));
		block
	}

	/// A list item; a leading `[ ]` / `[x]` / `[X]` then whitespace makes it
	/// a task.
	fn item(&self, id: usize, mermaid: &mut usize, m: &mut Mapper<'_>) -> ListItem<'a> {
		let node = &self.nodes[id];
		let width = match node.kind {
			Kind::Item { width, .. } => width,
			_ => 0,
		};
		let children = &node.children;
		let task = children
			.first()
			.and_then(|&first| match &self.nodes[first].kind {
				Kind::Paragraph(lines) => {
					let text = lines.first()?.text;
					let (checkbox, after) = text.split_at_checked(3)?;
					let done = match checkbox {
						"[ ]" => false,
						"[x]" | "[X]" => true,
						_ => return None,
					};
					if !(after.is_empty() || after.starts_with([' ', '\t'])) {
						return None;
					}
					let mut rest = lines.clone();
					rest[0].text = after.trim_start_matches([' ', '\t']);
					if rest.len() > 1 && rest[0].text.is_empty() {
						rest.remove(0);
					}
					Some((done, rest, self.at(text)))
				},
				_ => None,
			});
		let marker = node.start..node.start + width;
		let task_range = task.as_ref().map(|&(_, _, at)| at..at + 3);
		let own_end = task_range.as_ref().map_or(marker.end, |t| t.end);
		let kind = BlockKind::ListItem {
			marker: content::to_u32(&marker),
			task:   task_range.as_ref().map(content::to_u32),
		};
		let open = m.open(kind, node.start);
		let item = match task {
			None => ListItem { task: None, blocks: self.children(id, mermaid, m) },
			Some((done, rest, _)) => {
				let mut blocks: Vec<Block<'a>> = if rest.iter().all(|l| l.text.is_empty()) {
					Vec::new()
				} else {
					self.paragraph(&rest, m).into_iter().collect()
				};
				blocks.extend(
					children[1..]
						.iter()
						.filter_map(|&child| self.block(child, mermaid, m)),
				);
				ListItem { task: Some(done), blocks }
			},
		};
		m.close(open, own_end);
		item
	}

	/// A GFM table; rows are padded or truncated to the header's width.
	fn table_block(
		&self,
		node: &Node<'a>,
		align: &[Align],
		(head, delim): (&'a str, &'a str),
		rows: &[&'a str],
		m: &mut Mapper<'_>,
	) -> Block<'a> {
		let src = self.src;
		// With a map: each drawn cell's pieces and runs, in source order.
		let mut cells: Vec<(Vec<&'a str>, TextRuns)> = Vec::new();
		let head_cells: Vec<Vec<Inline<'a>>> = row_cells(head, self.opts)
			.into_iter()
			.map(|pieces| {
				let (nodes, runs) = self.inlines(&Content::new(src, &pieces), m);
				if let Some(runs) = runs {
					cells.push((pieces, runs));
				}
				nodes
			})
			.collect();
		let body = rows
			.iter()
			.map(|row| {
				let mut row_pieces = row_cells(row, self.opts);
				row_pieces.resize_with(head_cells.len(), Vec::new);
				row_pieces
					.into_iter()
					.map(|pieces| match pieces.as_slice() {
						&[text] if let Some(level) = Severity::from_cell(text) => {
							if m.on() {
								let mut runs = TextRuns::default();
								runs.push(0..text.len(), RunKind::Text(Marks::NONE));
								cells.push((pieces, runs));
							}
							Cell::Severity { level, text }
						},
						_ => {
							let (nodes, runs) = self.inlines(&Content::new(src, &pieces), m);
							if let Some(runs) = runs {
								cells.push((pieces, runs));
							}
							Cell::Inline(nodes)
						},
					})
					.collect()
			})
			.collect();
		if m.on() {
			let line = |s: &str| content::to_u32(&(self.at(s)..self.at(s) + s.len()));
			let mut spans = vec![line(head), line(delim)];
			spans.extend(rows.iter().map(|row| line(row)));
			let span = self.at(head)..self.line_end(node.last_line);
			m.leaf(BlockKind::Table { rows: spans }, span, |t| {
				for (pieces, runs) in &cells {
					Origin::of_pieces(src, pieces).emit(runs, t);
				}
			});
		}
		Block::Table { align: align.to_vec(), head: head_cells, rows: body }
	}
}

/// `lines` with the last one's trailing spaces and tabs dropped.
fn trimmed<'a>(lines: &[Line<'a>]) -> Vec<Line<'a>> {
	let mut lines = lines.to_vec();
	if let Some(last) = lines.last_mut() {
		last.text = last.text.trim_end_matches([' ', '\t']);
	}
	lines
}

/// The runs of a code block's `lines` (joined: `text`): each line's text and
/// each line ending (drawn as `\n`) its own text run, tabs' padding as pads.
fn code_runs(src: &str, lines: &[Line<'_>], text: &str, tiler: &mut Tiler<'_>) {
	let mut runs = TextRuns::default();
	let mut at = 0;
	for nl in memchr::memchr_iter(b'\n', text.as_bytes()) {
		runs.push(at..nl, RunKind::Text(Marks::NONE));
		runs.push(nl..nl + 1, RunKind::Text(Marks::NONE));
		at = nl + 1;
	}
	runs.push(at..text.len(), RunKind::Text(Marks::NONE));
	Origin::of_lines(src, lines).emit(&runs, tiler);
}

/// Records the source map while the AST is built (a no-op without one).
struct Mapper<'m> {
	/// The map being filled.
	map:    Option<&'m mut SourceMap>,
	/// Index of the enclosing block.
	parent: u32,
}

/// An opened container: its index and the enclosing block's.
type Opened = Option<(u32, u32)>;

/// A block or run index.
fn index(n: usize) -> u32 {
	u32::try_from(n).expect("mapped parses have under 4 Gi blocks and runs")
}

impl Mapper<'_> {
	/// Whether a map is being filled.
	const fn on(&self) -> bool {
		self.map.is_some()
	}

	/// Opens a container of `kind` starting at `start`; its children follow.
	fn open(&mut self, kind: BlockKind, start: usize) -> Opened {
		let map = self.map.as_deref_mut()?;
		let at = index(map.blocks.len());
		let runs = index(map.runs.len());
		let start = index(start);
		map.blocks.push(BlockSpan {
			span: start..start,
			parent: self.parent,
			kind,
			runs: runs..runs,
		});
		let outer = std::mem::replace(&mut self.parent, at);
		Some((at, outer))
	}

	/// Closes a container: it ends at `end` or its last child's end.
	fn close(&mut self, opened: Opened, end: usize) {
		let Some((at, outer)) = opened else {
			return;
		};
		self.parent = outer;
		let Some(map) = self.map.as_deref_mut() else {
			return;
		};
		let mut end = index(end);
		let mut last = map.blocks.len() - 1;
		if last > at as usize {
			// The last direct child ends last: walk up from the last block.
			while map.blocks[last].parent != at {
				last = map.blocks[last].parent as usize;
			}
			end = end.max(map.blocks[last].span.end);
		}
		let runs = index(map.runs.len());
		let block = &mut map.blocks[at as usize];
		block.span.end = end.max(block.span.start);
		block.runs.end = runs;
	}

	/// Adds a leaf of `kind` over `span`, its runs from `emit` (the rest of
	/// the span tiled with markers).
	fn leaf(
		&mut self,
		kind: BlockKind,
		span: std::ops::Range<usize>,
		emit: impl FnOnce(&mut Tiler<'_>),
	) {
		let Some(map) = self.map.as_deref_mut() else {
			return;
		};
		let (runs, pairs) = (map.runs.len(), map.pairs.len());
		let mut tiler = Tiler::new(&mut map.runs, &mut map.pairs, span.start);
		emit(&mut tiler);
		tiler.finish(span.end);
		map.pairs[pairs..].sort_unstable_by_key(|p: &Pair| p.open);
		map.blocks.push(BlockSpan {
			span: content::to_u32(&span),
			parent: self.parent,
			kind,
			runs: index(runs)..index(map.runs.len()),
		});
	}

	/// Adds a leaf drawn as one atom.
	fn atom(&mut self, kind: BlockKind, span: std::ops::Range<usize>, atom: AtomKind) {
		if self.on() {
			self.leaf(kind, span.clone(), |t| t.push(span, RunKind::Atom(atom)));
		}
	}
}

/// Moves the link reference definitions at the start of a paragraph's
/// `lines` into `refs`.
fn extract_definitions<'a>(src: &'a str, lines: &mut Vec<Line<'a>>, refs: &mut Refs<'a, '_>) {
	if !lines.first().is_some_and(|l| l.text.starts_with('[')) {
		return;
	}
	let text = content::join(src, lines);
	let mut at = 0;
	while let Some((label, target, end)) = link::definition(&text, at) {
		refs.define(label, target);
		at = end;
	}
	content::advance(lines, at);
	if lines.iter().all(|l| l.text.is_empty()) {
		lines.clear();
	}
}
