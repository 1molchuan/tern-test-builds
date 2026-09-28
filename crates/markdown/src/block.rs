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

use crate::{
	Align, Block, CalloutKind, Cell, Document, Inline, ListItem, Severity,
	content::{self, Content, Line},
	inline,
	link::{self, Refs},
	math,
	tag::HtmlBlock,
};

/// Columns per tab stop.
const TAB_STOP: usize = 4;

/// Parses a whole document.
pub fn parse(src: &str, skip_title: bool) -> Document<'_> {
	let mut lines = split_lines(src);
	if let Some(orphan) = orphan_fence(&lines) {
		lines.remove(orphan);
	}
	let mut machine = Machine {
		src,
		lines: &lines,
		nodes: vec![Node::new(Kind::Document, 0)],
		open: vec![0],
		refs: Refs::default(),
		line_no: 0,
		cur: Cursor::new(""),
		unclosed: Vec::new(),
	};
	for i in 0..lines.len() {
		machine.line(i);
	}
	machine.close_from(0);
	let mut mermaid = 0;
	let mut blocks = machine.children(0, &mut mermaid);
	if skip_title && matches!(blocks.first(), Some(Block::Heading { level: 1, .. })) {
		blocks.remove(0);
	}
	Document { blocks }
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
		}) && cells(header).all(|c| !c.is_empty())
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
	let (at, _, info) = open?;
	if !info.is_empty() {
		return None;
	}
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
			Kind::Item { marker_offset, padding } => {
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
	},
	/// Paragraph lines.
	Paragraph(Vec<Line<'a>>),
	/// ATX or setext heading.
	Heading {
		/// Level 1..=6.
		level: u8,
		/// Content lines.
		lines: Vec<Line<'a>>,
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
}

impl<'a> Node<'a> {
	/// A new block.
	const fn new(kind: Kind<'a>, start_line: usize) -> Self {
		Self { kind, children: Vec::new(), last_line_blank: false, start_line }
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
struct Machine<'s, 'a> {
	/// The source.
	src:      &'a str,
	/// Its lines.
	lines:    &'s [SrcLine<'a>],
	/// Block arena (0 is the document).
	nodes:    Vec<Node<'a>>,
	/// Open blocks, outermost first.
	open:     Vec<usize>,
	/// Link reference definitions.
	refs:     Refs<'a>,
	/// Index of the current line.
	line_no:  usize,
	/// Position in the current line.
	cur:      Cursor<'a>,
	/// Math delimiters with no closer from a line on (lookahead cache).
	unclosed: Vec<(Unclosed<'a>, usize)>,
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

/// An ATX heading: level and content (closing `#`s removed).
fn atx_heading(rest: &str) -> Option<(u8, &str)> {
	let level = rest.bytes().take_while(|&b| b == b'#').count();
	let after = &rest[level..];
	if !(1..=6).contains(&level) || !(after.is_empty() || after.starts_with([' ', '\t'])) {
		return None;
	}
	let mut content = after.trim_matches([' ', '\t']);
	let without = content.trim_end_matches('#');
	if without.len() < content.len() && (without.is_empty() || without.ends_with([' ', '\t'])) {
		content = without.trim_end_matches([' ', '\t']);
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
/// trimmed.
fn row_cells(row: &str) -> Vec<Vec<&str>> {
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
		if slashes % 2 == 0 {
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
fn delimiter_row(row: &str) -> Option<Vec<Align>> {
	row_cells(row)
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
fn slug(content: &[Inline<'_>]) -> String {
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

impl<'a> Machine<'_, 'a> {
	/// Processes line `i`.
	fn line(&mut self, i: usize) {
		let line = self.lines[i];
		self.line_no = i;
		self.cur = Cursor::new(line.text);

		let mut matched = 0;
		for depth in 1..self.open.len() {
			match self.continues(depth) {
				Continues::Yes => matched = depth,
				Continues::No => break,
				Continues::Consumed => {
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
			let paragraph = matches!(self.kind(container), Kind::Paragraph(_));
			let para_like = paragraph || matches!(self.kind(container), Kind::Table { .. });
			let interrupting = para_like || (!all_matched && tip_paragraph);
			if !indented && rest.starts_with('>') {
				self.cur.advance_bytes(cur.nonspace + 1 - cur.offset);
				if matches!(self.cur.byte(self.cur.offset), Some(b' ' | b'\t')) {
					self.cur.advance_columns(1);
				}
				container = self.add(container, Kind::Quote);
				continue;
			}
			if !indented && let Some((level, text)) = atx_heading(rest) {
				let lines = vec![Line { pad: "", text, nl: "" }];
				container = self.add(container, Kind::Heading { level, lines });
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
				&& (kind != HtmlBlock::Tag || !interrupting)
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
				&& let Some(fence) = math::Fence::open(&line.text[cur.offset..])
				&& let Some(close) = self.math_close(container, fence)
			{
				container = self.add(container, Kind::Math { close, lines: Vec::new() });
				consumed = true;
				break;
			}
			if !indented
				&& let Some(name) = math::env_begin(&line.text[cur.offset..])
				&& let Some(end) = self.env_end(container - usize::from(para_like), name)
			{
				let mut lines = Vec::new();
				if paragraph
					&& let Kind::Paragraph(para) = &mut self.nodes[self.open[container]].kind
					&& para.last().is_some_and(|l| math::pulls_into_env(l.text))
				{
					lines.extend(para.pop());
				}
				container = self.add(container, Kind::Env { end, lines });
				break;
			}
			if !indented
				&& let Some(marker) = list_marker(rest)
				&& (!para_like
					|| (marker.start.is_none_or(|n| n == 1)
						&& !rest[marker.width..].trim_matches([' ', '\t']).is_empty()))
			{
				container = self.list_item(container, &marker);
				continue;
			}
			if indented && !tip_paragraph && !cur.blank {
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
			) && !(matches!(self.nodes[id].kind, Kind::Item { .. })
			&& self.nodes[id].children.is_empty()
			&& self.nodes[id].start_line == i);
		self.nodes[id].last_line_blank = last_line_blank;
		for &ancestor in &self.open[..container] {
			self.nodes[ancestor].last_line_blank = false;
		}
		if self.open.len() - 1 > container && tip_paragraph && !blank {
			let text = self.cur.rest_from_nonspace(line.nl);
			let tip = self.open[self.open.len() - 1];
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
			Kind::Html { kind, .. } => {
				cur.find_nonspace();
				if cur.blank && kind.ends_at_blank() {
					Continues::No
				} else {
					Continues::Yes
				}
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
		self.nodes.push(Node::new(kind, self.line_no));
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
					.last()
					.is_some_and(|l| l.text.trim_matches([' ', '\t']).is_empty())
				{
					lines.pop();
				}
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
		self.nodes[id].kind = Kind::Heading { level, lines };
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
		let align = delimiter_row(rest)?;
		if row_cells(head).len() != align.len() {
			return None;
		}
		let id = self.open[depth];
		if let Kind::Paragraph(lines) = &mut self.nodes[id].kind {
			lines.pop();
		}
		Some(self.add(depth, Kind::Table { align, head, rows: Vec::new() }))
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
		self.add(depth, Kind::Item { marker_offset: cur.indent, padding })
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
	fn children(&self, id: usize, mermaid: &mut usize) -> Vec<Block<'a>> {
		self.nodes[id]
			.children
			.iter()
			.filter_map(|&child| self.block(child, mermaid))
			.collect()
	}

	/// The AST of block `id`: `None` for a paragraph that held only
	/// reference definitions, and for the document and list items, which
	/// are never block children.
	fn block(&self, id: usize, mermaid: &mut usize) -> Option<Block<'a>> {
		let node = &self.nodes[id];
		Some(match &node.kind {
			Kind::Document | Kind::Item { .. } => return None,
			Kind::Quote => self.quote(id),
			Kind::List { start, tight, .. } => {
				let items: Vec<ListItem<'a>> = node
					.children
					.iter()
					.map(|&item| self.item(item, mermaid))
					.collect();
				let tasks = items.iter().any(|item| item.task.is_some());
				Block::List { start: *start, tight: *tight, tasks, items }
			},
			Kind::Paragraph(lines) => return self.paragraph(lines),
			Kind::Heading { level, lines } => {
				let content = inline::parse(&self.join_trimmed(lines), &self.refs);
				Block::Heading { level: *level, id: slug(&content), content }
			},
			Kind::Rule => Block::Rule,
			Kind::Fence { info, lines, .. } => {
				let lang = info.split([' ', '\t']).next().unwrap_or_default();
				let text = content::join(self.src, lines).into_cow();
				if lang.eq_ignore_ascii_case("mermaid") {
					*mermaid += 1;
					Block::Mermaid { index: *mermaid - 1, source: text }
				} else {
					Block::Code { lang, text }
				}
			},
			Kind::Indented(lines) => {
				Block::Code { lang: "", text: content::join(self.src, lines).into_cow() }
			},
			Kind::Html { lines, .. } => Block::Html(content::join(self.src, lines).into_cow()),
			Kind::Math { lines, .. } => Block::Math { tex: content::join(self.src, lines).into_cow() },
			Kind::Env { lines, .. } => Block::Math { tex: self.join_trimmed(lines).into_cow() },
			Kind::Table { align, head, rows } => self.table_block(align, head, rows),
		})
	}

	/// `lines` joined, the last one without trailing spaces and tabs.
	fn join_trimmed(&self, lines: &[Line<'a>]) -> Content<'a> {
		let mut lines = lines.to_vec();
		if let Some(last) = lines.last_mut() {
			last.text = last.text.trim_end_matches([' ', '\t']);
		}
		content::join(self.src, &lines)
	}

	/// A paragraph, or display math when it is a single display-math span.
	fn paragraph(&self, lines: &[Line<'a>]) -> Option<Block<'a>> {
		if lines.is_empty() {
			return None;
		}
		let mut content = inline::parse(&self.join_trimmed(lines), &self.refs);
		if let [Inline::Math { display: true, .. }] = content.as_slice()
			&& let Some(Inline::Math { tex, .. }) = content.pop()
		{
			return Some(Block::Math { tex });
		}
		Some(Block::Paragraph(content))
	}

	/// A block quote, or a callout when its first line is `[!KIND]`.
	fn quote(&self, id: usize) -> Block<'a> {
		let mut mermaid = 0;
		let children = &self.nodes[id].children;
		let marker = children
			.first()
			.and_then(|&first| match &self.nodes[first].kind {
				Kind::Paragraph(lines) => {
					let name = lines
						.first()?
						.text
						.trim_end_matches([' ', '\t'])
						.strip_prefix("[!")?
						.strip_suffix(']')?;
					CalloutKind::from_name(name).map(|kind| (kind, &lines[1..]))
				},
				_ => None,
			});
		let Some((kind, rest)) = marker else {
			return Block::Quote(self.children(id, &mut mermaid));
		};
		let mut blocks: Vec<Block<'a>> = self.paragraph(rest).into_iter().collect();
		blocks.extend(
			children[1..]
				.iter()
				.filter_map(|&child| self.block(child, &mut mermaid)),
		);
		Block::Callout { kind, blocks }
	}

	/// A list item; a leading `[ ]` / `[x]` / `[X]` then whitespace makes it
	/// a task.
	fn item(&self, id: usize, mermaid: &mut usize) -> ListItem<'a> {
		let children = &self.nodes[id].children;
		let task = children
			.first()
			.and_then(|&first| match &self.nodes[first].kind {
				Kind::Paragraph(lines) => {
					let text = lines.first()?.text;
					let done = match text.get(..3)? {
						"[ ]" => false,
						"[x]" | "[X]" => true,
						_ => return None,
					};
					let after = &text[3..];
					if !(after.is_empty() || after.starts_with([' ', '\t'])) {
						return None;
					}
					let mut rest = lines.clone();
					rest[0].text = after.trim_start_matches([' ', '\t']);
					if rest.len() > 1 && rest[0].text.is_empty() {
						rest.remove(0);
					}
					Some((done, rest))
				},
				_ => None,
			});
		let Some((done, rest)) = task else {
			return ListItem { task: None, blocks: self.children(id, mermaid) };
		};
		let mut blocks: Vec<Block<'a>> = if rest.iter().all(|l| l.text.is_empty()) {
			Vec::new()
		} else {
			self.paragraph(&rest).into_iter().collect()
		};
		blocks.extend(
			children[1..]
				.iter()
				.filter_map(|&child| self.block(child, mermaid)),
		);
		ListItem { task: Some(done), blocks }
	}

	/// A GFM table; rows are padded or truncated to the header's width.
	fn table_block(&self, align: &[Align], head: &'a str, rows: &[&'a str]) -> Block<'a> {
		let head: Vec<Vec<Inline<'a>>> = row_cells(head)
			.iter()
			.map(|pieces| inline::parse(&Content::new(self.src, pieces), &self.refs))
			.collect();
		let rows = rows
			.iter()
			.map(|row| {
				let mut cells = row_cells(row);
				cells.resize_with(head.len(), Vec::new);
				cells
					.iter()
					.map(|pieces| match pieces.as_slice() {
						[text] if let Some(level) = Severity::from_cell(text) => {
							Cell::Severity { level, text }
						},
						_ => Cell::Inline(inline::parse(&Content::new(self.src, pieces), &self.refs)),
					})
					.collect()
			})
			.collect();
		Block::Table { align: align.to_vec(), head, rows }
	}
}

/// Moves the link reference definitions at the start of a paragraph's
/// `lines` into `refs`.
fn extract_definitions<'a>(src: &'a str, lines: &mut Vec<Line<'a>>, refs: &mut Refs<'a>) {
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
