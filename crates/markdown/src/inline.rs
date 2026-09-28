//! The inline machine: a left-to-right scanner over a leaf's text that emits
//! finished nodes (code spans, autolinks, raw HTML, math, entities, escapes,
//! swatches, breaks) and pending delimiters (`*` `_` `~~` runs, `[` / `![`
//! brackets), resolving links when their `]` arrives and emphasis with the
//! CommonMark "process emphasis" algorithm over a linked delimiter stack. The
//! flat entry list is then folded into the node tree.

use std::{borrow::Cow, cell::OnceCell};

use stencil_color::Rgba8;

use crate::{
	Inline,
	content::Content,
	entity, is_artifact_path,
	link::{self, Refs, Target},
	math, tag,
};

/// Parses a leaf's inline content.
pub fn parse<'a>(content: &Content<'a>, refs: &Refs<'a>) -> Vec<Inline<'a>> {
	let mut scanner = Scanner {
		content,
		s: content.as_str(),
		refs,
		entries: Vec::new(),
		delims: Vec::new(),
		top: None,
		brackets: Vec::new(),
		pending: 0,
		ticks: Ticks::default(),
		last: Last::default(),
	};
	scanner.scan();
	scanner.process_emphasis(0);
	scanner.build()
}

/// The plain text of `nodes` (text, code, math and link content; raw HTML
/// dropped; breaks as spaces), borrowed when `nodes` is one text node.
pub fn plain<'a>(nodes: &[Inline<'a>]) -> Cow<'a, str> {
	if let [Inline::Text(text)] = nodes {
		return text.clone();
	}
	let mut out = String::new();
	push_plain(&mut out, nodes);
	Cow::Owned(out)
}

/// Appends the plain text of `nodes` to `out`.
fn push_plain(out: &mut String, nodes: &[Inline<'_>]) {
	for node in nodes {
		match node {
			Inline::Text(text) | Inline::Code { text, .. } => out.push_str(text),
			Inline::Math { tex, .. } => out.push_str(tex),
			Inline::Swatch { text, .. } => out.push_str(text),
			Inline::Image { alt, .. } => out.push_str(alt),
			Inline::SoftBreak | Inline::Break => out.push(' '),
			Inline::Link { content, .. }
			| Inline::Strong(content)
			| Inline::Em(content)
			| Inline::Del(content) => push_plain(out, content),
			Inline::Html(_) => {},
		}
	}
}

/// Whether a link to `href` is kept: `http:`, `https:`, `mailto:` or no
/// scheme at all.
fn allowed(href: &str) -> bool {
	let Some(colon) = href.find(':') else {
		return true;
	};
	let scheme = &href[..colon];
	let is_scheme = scheme
		.bytes()
		.next()
		.is_some_and(|b| b.is_ascii_alphabetic())
		&& scheme
			.bytes()
			.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'));
	!is_scheme
		|| ["http", "https", "mailto"]
			.iter()
			.any(|s| scheme.eq_ignore_ascii_case(s))
}

/// Unicode whitespace in the CommonMark sense: the `Zs` category plus tab,
/// line feed, form feed and carriage return.
const fn is_space(c: char) -> bool {
	matches!(
		c,
		'\t' | '\n' | '\u{C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
			..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}'
	)
}

/// Unicode punctuation in the CommonMark sense (categories `P` and `S`):
/// ASCII punctuation and the punctuation and symbol blocks prose uses.
const fn is_punct(c: char) -> bool {
	if c.is_ascii() {
		return c.is_ascii_punctuation();
	}
	matches!(
		c,
		'\u{A1}'..='\u{A9}' |
			'\u{AB}'..='\u{AC}' |
			'\u{AE}'..='\u{B1}' |
			'\u{B4}' | '\u{B6}'..='\u{B8}' |
			'\u{BB}' | '\u{BF}' |
			'\u{D7}' | '\u{F7}' |
			'\u{2010}'..='\u{2027}' |
			'\u{2030}'..='\u{205E}' |
			'\u{20A0}'..='\u{20C0}' |
			'\u{2190}'..='\u{23FF}' |
			'\u{2500}'..='\u{27BF}' |
			'\u{2900}'..='\u{2BFF}' |
			'\u{2E00}'..='\u{2E7F}' |
			'\u{3001}'..='\u{3003}' |
			'\u{3008}'..='\u{3011}' |
			'\u{3014}'..='\u{301F}' |
			'\u{FE10}'..='\u{FE19}' |
			'\u{FE30}'..='\u{FE6B}' |
			'\u{FF01}'..='\u{FF0F}' |
			'\u{FF1A}'..='\u{FF20}' |
			'\u{FF3B}'..='\u{FF40}' |
			'\u{FF5B}'..='\u{FF65}' |
			'\u{1F300}'..='\u{1FAFF}'
	)
}

/// A hex color written as 3, 6 or 8 hex digits (no `#`; the 4-digit CSS form
/// is not a swatch).
fn hex_color(hex: &str) -> Option<Rgba8> {
	if hex.len() == 4 || hex.starts_with('#') {
		return None;
	}
	Rgba8::parse_hex(hex)
}

/// The color when `code` (trimmed) is exactly `#` + 3, 6 or 8 hex digits.
fn code_swatch(code: &str) -> Option<Rgba8> {
	hex_color(code.trim().strip_prefix('#')?)
}

/// Whether `b[at..]` starts a UUID (`8-4-4-4-12` hex digits).
fn uuid_at(b: &[u8], at: usize) -> bool {
	let mut i = at;
	for (k, len) in [8, 4, 4, 4, 12].into_iter().enumerate() {
		if k > 0 {
			if b.get(i) != Some(&b'-') {
				return false;
			}
			i += 1;
		}
		if b.len() < i + len || !b[i..i + len].iter().all(u8::is_ascii_hexdigit) {
			return false;
		}
		i += len;
	}
	true
}

/// Whether `b` starts with `prefix`, ASCII case-insensitively.
fn starts_with_ci(b: &[u8], prefix: &str) -> bool {
	b.len() >= prefix.len() && b[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

/// Whether `b` may appear in the local part of a bare email address.
const fn is_email_local(b: u8) -> bool {
	b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-')
}

/// Whether `b` may appear in a bare email's domain label.
const fn is_email_domain(b: u8) -> bool {
	b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')
}

/// Emphasis flavour of a matched delimiter pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Emph {
	/// `*` / `_`.
	Em,
	/// `**` / `__`.
	Strong,
	/// `~~`.
	Del,
}

/// A delimiter run in the entry list.
#[derive(Debug)]
struct Run {
	/// Source offset.
	start:      usize,
	/// Run length.
	len:        usize,
	/// Characters consumed from the left by closings.
	from_left:  usize,
	/// Characters consumed from the right by openings.
	from_right: usize,
	/// Closings, innermost first.
	closes:     Vec<Emph>,
	/// Openings, innermost first.
	opens:      Vec<Emph>,
}

/// A `[` or `![` in the entry list.
#[derive(Debug)]
struct Open<'a> {
	/// Image opener.
	image:  bool,
	/// Source offset of the opener.
	start:  usize,
	/// The target once its `]` resolved it.
	target: Option<Target<'a>>,
}

/// One scanned piece of inline content.
#[derive(Debug)]
enum Entry<'a> {
	/// A finished node.
	Node(Inline<'a>),
	/// A bare autolink (a plain text inside another link).
	Bare {
		/// Link text as written.
		text: Cow<'a, str>,
		/// Target.
		href: Cow<'a, str>,
	},
	/// An emphasis delimiter run.
	Run(Run),
	/// A link or image opener.
	Open(Open<'a>),
	/// The `]…` that closed the innermost resolved opener.
	Close,
}

/// A delimiter-stack entry (a run that can open or close).
#[derive(Debug)]
struct Delim {
	/// Index of the run in the entry list.
	entry:     usize,
	/// `*`, `_` or `~`.
	ch:        u8,
	/// Characters not yet matched.
	len:       usize,
	/// Original run length.
	orig:      usize,
	/// Can open emphasis.
	can_open:  bool,
	/// Can close emphasis.
	can_close: bool,
	/// Previous delimiter still on the stack.
	prev:      Option<usize>,
	/// Next delimiter still on the stack.
	next:      Option<usize>,
}

/// A bracket-stack entry.
#[derive(Debug)]
struct Bracket {
	/// Index of the opener in the entry list.
	entry:  usize,
	/// `![`.
	image:  bool,
	/// Still allowed to form a link (links may not contain links).
	active: bool,
	/// Delimiter count when the bracket was pushed: delimiters from here on
	/// are inside the link text.
	bottom: usize,
	/// Offset of the link text.
	text:   usize,
}

/// Backtick runs seen, so unmatched code-span openers do not rescan.
#[derive(Debug, Default)]
struct Ticks {
	/// A scan reached the end of the text.
	exhausted: bool,
	/// Last offset seen for a run of each length.
	last:      Vec<usize>,
}

/// The inline scanner.
struct Scanner<'s, 'a> {
	/// The leaf's content.
	content:  &'s Content<'a>,
	/// Its text.
	s:        &'s str,
	/// Link reference definitions.
	refs:     &'s Refs<'a>,
	/// Scanned entries.
	entries:  Vec<Entry<'a>>,
	/// Delimiters (index = id, in source order).
	delims:   Vec<Delim>,
	/// Top of the delimiter stack.
	top:      Option<usize>,
	/// Open brackets.
	brackets: Vec<Bracket>,
	/// Start of the text not yet emitted.
	pending:  usize,
	/// Backtick cache.
	ticks:    Ticks,
	/// Terminator cache.
	last:     Last,
}

/// Offset of the last occurrence of each far-reaching terminator, found on
/// first use, so an opener with none after it fails without scanning.
#[derive(Debug, Default)]
struct Last {
	/// `>`.
	gt:        OnceCell<Option<usize>>,
	/// `-->`.
	comment:   OnceCell<Option<usize>>,
	/// `</`.
	close_tag: OnceCell<Option<usize>>,
	/// `\)`.
	paren:     OnceCell<Option<usize>>,
	/// `\]`.
	bracket:   OnceCell<Option<usize>>,
	/// `$$`.
	dollars:   OnceCell<Option<usize>>,
}

/// Whether `needle` (cached in `cell`) occurs in `s` at or after `from`.
fn occurs_from(cell: &OnceCell<Option<usize>>, s: &str, needle: &str, from: usize) -> bool {
	cell
		.get_or_init(|| s.rfind(needle))
		.is_some_and(|at| at >= from)
}

impl<'a> Scanner<'_, 'a> {
	/// Scans the whole text into entries.
	fn scan(&mut self) {
		let b = self.s.as_bytes();
		let mut pos = 0;
		while pos < b.len() {
			pos = match b[pos] {
				b'\n' => self.newline(pos),
				b'\\' => self.backslash(pos),
				b'`' => self.code_span(pos),
				b'*' | b'_' | b'~' => self.delim_run(pos),
				b'[' => self.open_bracket(pos, 1),
				b'!' if b.get(pos + 1) == Some(&b'[') => self.open_bracket(pos, 2),
				b']' => self.close_bracket(pos),
				b'<' => self.angle(pos),
				b'&' => self.entity(pos),
				b'$' => self.dollar(pos),
				b'#' => self.swatch(pos),
				c => self.word(pos, c),
			};
		}
		self.flush(b.len(), false);
	}

	/// Emits the pending text up to `end`, trimming trailing spaces and tabs
	/// when `end` is a line ending.
	fn flush(&mut self, end: usize, trim: bool) {
		let b = self.s.as_bytes();
		let mut end = end;
		if trim {
			while end > self.pending && matches!(b[end - 1], b' ' | b'\t') {
				end -= 1;
			}
		}
		if end > self.pending {
			let text = self.content.cow(self.pending..end);
			self.entries.push(Entry::Node(Inline::Text(text)));
		}
	}

	/// Emits the pending text before `start`, then `entry`; the text resumes
	/// at `end`.
	fn emit(&mut self, start: usize, end: usize, entry: Entry<'a>) -> usize {
		self.flush(start, false);
		self.entries.push(entry);
		self.pending = end;
		end
	}

	/// Offset past the spaces and tabs at `at`.
	fn skip_indent(&self, at: usize) -> usize {
		at + self.s.as_bytes()[at..]
			.iter()
			.take_while(|&&c| c == b' ' || c == b'\t')
			.count()
	}

	/// A line ending: soft break, or hard break after two spaces.
	fn newline(&mut self, pos: usize) -> usize {
		let b = self.s.as_bytes();
		let hard = pos >= 2 && b[pos - 1] == b' ' && b[pos - 2] == b' ';
		self.flush(pos, true);
		self.entries.push(Entry::Node(if hard {
			Inline::Break
		} else {
			Inline::SoftBreak
		}));
		self.pending = self.skip_indent(pos + 1);
		self.pending
	}

	/// `\`: `\(` / `\[` math, hard break, escaped punctuation, or a literal
	/// backslash.
	fn backslash(&mut self, pos: usize) -> usize {
		let next = self.s.as_bytes().get(pos + 1).copied();
		if matches!(next, Some(b'(' | b'['))
			&& let Some(end) = self.math(pos)
		{
			return end;
		}
		match next {
			Some(b'\n') => {
				let end = self.skip_indent(pos + 2);
				self.emit(pos, end, Entry::Node(Inline::Break))
			},
			Some(c) if c.is_ascii_punctuation() => {
				let text = self.content.cow(pos + 1..pos + 2);
				self.emit(pos, pos + 2, Entry::Node(Inline::Text(text)))
			},
			_ => pos + 1,
		}
	}

	/// A math span at `pos`, emitted.
	fn math(&mut self, pos: usize) -> Option<usize> {
		let far_closer = match self.s.as_bytes().get(pos..pos + 2) {
			Some(b"\\(") => Some((&self.last.paren, "\\)")),
			Some(b"\\[") => Some((&self.last.bracket, "\\]")),
			Some(b"$$") => Some((&self.last.dollars, "$$")),
			_ => None,
		};
		if let Some((cell, closer)) = far_closer
			&& !occurs_from(cell, self.s, closer, pos + 2)
		{
			return None;
		}
		let span = math::span_at(self.s, pos)?;
		let tex = self.content.cow(span.body);
		Some(self.emit(pos, span.end, Entry::Node(Inline::Math { tex, display: span.display })))
	}

	/// `$`: a math span, or a literal dollar.
	fn dollar(&mut self, pos: usize) -> usize {
		self.math(pos).unwrap_or(pos + 1)
	}

	/// Offset of the next backtick run of exactly `len` at or after `from`.
	fn closing_ticks(&mut self, from: usize, len: usize) -> Option<usize> {
		if self.ticks.exhausted && self.ticks.last.get(len).is_none_or(|&at| at < from) {
			return None;
		}
		let b = self.s.as_bytes();
		let mut i = from;
		while let Some(off) = b[i..].iter().position(|&c| c == b'`') {
			let start = i + off;
			let run = b[start..].iter().take_while(|&&c| c == b'`').count();
			if self.ticks.last.len() <= run {
				self.ticks.last.resize(run + 1, 0);
			}
			self.ticks.last[run] = start;
			if run == len {
				return Some(start);
			}
			i = start + run;
		}
		self.ticks.exhausted = true;
		None
	}

	/// A code span, or a literal backtick run.
	fn code_span(&mut self, pos: usize) -> usize {
		let b = self.s.as_bytes();
		let len = b[pos..].iter().take_while(|&&c| c == b'`').count();
		let Some(close) = self.closing_ticks(pos + len, len) else {
			return pos + len;
		};
		let mut body = pos + len..close;
		let spacey = |c: u8| c == b' ' || c == b'\n';
		if body.len() >= 2
			&& spacey(b[body.start])
			&& spacey(b[body.end - 1])
			&& !b[body.clone()].iter().all(|&c| spacey(c))
		{
			body = body.start + 1..body.end - 1;
		}
		let raw = &self.s[body.clone()];
		let text = if raw.contains('\n') {
			Cow::Owned(raw.replace('\n', " "))
		} else {
			self.content.cow(body)
		};
		self.emit(pos, close + len, Entry::Node(code(text)))
	}

	/// A `*`, `_` or `~` run: a delimiter when it can open or close,
	/// otherwise literal text.
	fn delim_run(&mut self, pos: usize) -> usize {
		let b = self.s.as_bytes();
		let ch = b[pos];
		let len = b[pos..].iter().take_while(|&&c| c == ch).count();
		let end = pos + len;
		let before = self.s[..pos].chars().next_back();
		let after = self.s[end..].chars().next();
		let (can_open, can_close) = if ch == b'~' {
			if len != 2 {
				return end;
			}
			(after.is_some_and(|c| !c.is_whitespace()), before.is_some_and(|c| !c.is_whitespace()))
		} else {
			let space_before = before.is_none_or(is_space);
			let space_after = after.is_none_or(is_space);
			let punct_before = before.is_some_and(is_punct);
			let punct_after = after.is_some_and(is_punct);
			let left = !space_after && (!punct_after || space_before || punct_before);
			let right = !space_before && (!punct_before || space_after || punct_after);
			if ch == b'*' {
				(left, right)
			} else {
				(left && (!right || punct_before), right && (!left || punct_after))
			}
		};
		if !can_open && !can_close {
			return end;
		}
		let run = Run {
			start: pos,
			len,
			from_left: 0,
			from_right: 0,
			closes: Vec::new(),
			opens: Vec::new(),
		};
		self.emit(pos, end, Entry::Run(run));
		let id = self.delims.len();
		if let Some(top) = self.top {
			self.delims[top].next = Some(id);
		}
		self.delims.push(Delim {
			entry: self.entries.len() - 1,
			ch,
			len,
			orig: len,
			can_open,
			can_close,
			prev: self.top,
			next: None,
		});
		self.top = Some(id);
		end
	}

	/// `[` (`width` 1) or `![` (`width` 2).
	fn open_bracket(&mut self, pos: usize, width: usize) -> usize {
		let image = width == 2;
		self.emit(pos, pos + width, Entry::Open(Open { image, start: pos, target: None }));
		self.brackets.push(Bracket {
			entry: self.entries.len() - 1,
			image,
			active: true,
			bottom: self.delims.len(),
			text: pos + width,
		});
		pos + width
	}

	/// `]`: closes the innermost bracket as a link or image when an inline
	/// target or a matching reference follows; otherwise literal.
	fn close_bracket(&mut self, pos: usize) -> usize {
		let Some(bracket) = self.brackets.pop() else {
			return pos + 1;
		};
		if !bracket.active {
			return pos + 1;
		}
		let resolved = self
			.inline_target(pos + 1)
			.or_else(|| self.reference_target(bracket.text, pos));
		let Some((target, end)) = resolved else {
			return pos + 1;
		};
		self.flush(pos, false);
		self.process_emphasis(bracket.bottom);
		if let Entry::Open(open) = &mut self.entries[bracket.entry] {
			open.target = Some(target);
		}
		self.entries.push(Entry::Close);
		self.pending = end;
		if !bracket.image {
			for b in &mut self.brackets {
				if !b.image {
					b.active = false;
				}
			}
		}
		end
	}

	/// An inline target `(dest "title")` at `at`.
	fn inline_target(&self, at: usize) -> Option<(Target<'a>, usize)> {
		let (s, b) = (self.s, self.s.as_bytes());
		if b.get(at) != Some(&b'(') {
			return None;
		}
		let (i, _) = link::skip_space(s, at + 1);
		if b.get(i) == Some(&b')') {
			return Some((Target { href: Cow::Borrowed(""), title: None }, i + 1));
		}
		let (dest, after) = link::destination(s, i)?;
		let (mut k, spaced) = link::skip_space(s, after);
		let mut title = None;
		if spaced && let Some((range, end)) = link::title(s, k) {
			title = Some(link::unescape(self.content, range));
			k = link::skip_space(s, end).0;
		}
		if b.get(k) != Some(&b')') {
			return None;
		}
		Some((Target { href: link::unescape(self.content, dest), title }, k + 1))
	}

	/// A reference target after the `]` at `close`: full `[label]`,
	/// collapsed `[]`, or shortcut (the link text itself).
	fn reference_target(&self, text: usize, close: usize) -> Option<(Target<'a>, usize)> {
		let at = close + 1;
		if let Some((label, end)) = link::label(self.s, at) {
			return self.refs.get(&self.s[label]).map(|t| (t.clone(), end));
		}
		let end = if self.s[at..].starts_with("[]") {
			at + 2
		} else {
			at
		};
		self
			.refs
			.get(&self.s[text..close])
			.map(|t| (t.clone(), end))
	}

	/// `<`: autolink, raw HTML (with omp's `<br>` / `<code>` / `<span>`
	/// normalizations), or a literal `<`.
	fn angle(&mut self, pos: usize) -> usize {
		if let Some(end) = self.autolink(pos) {
			return end;
		}
		let rest = &self.s[pos..];
		if rest.starts_with("<!--")
			&& occurs_from(&self.last.comment, self.s, "-->", pos + 4)
			&& let Some(len) = tag::comment_len(rest)
		{
			let raw = self.content.cow(pos..pos + len);
			return self.emit(pos, pos + len, Entry::Node(Inline::Html(raw)));
		}
		if !occurs_from(&self.last.gt, self.s, ">", pos) {
			return pos + 1;
		}
		let Some(len) = tag::tag_len(rest) else {
			return pos + 1;
		};
		let raw = &rest[..len];
		let name = tag::tag_name(raw);
		let end = pos + len;
		if name.eq_ignore_ascii_case("br") {
			return self.emit(pos, end, Entry::Node(Inline::Break));
		}
		if name.eq_ignore_ascii_case("span") || name.eq_ignore_ascii_case("text") {
			self.flush(pos, false);
			self.pending = end;
			return end;
		}
		if name.eq_ignore_ascii_case("code") {
			let close = (!tag::is_closing(raw) && !tag::is_self_closing(raw))
				.then(|| self.closing_code(end))
				.flatten();
			let Some((close, after)) = close else {
				self.flush(pos, false);
				self.pending = end;
				return end;
			};
			let text = link::unescape(self.content, end..close);
			let text = if text.contains('\n') {
				Cow::Owned(text.replace('\n', " "))
			} else {
				text
			};
			return self.emit(pos, after, Entry::Node(code(text)));
		}
		let raw = self.content.cow(pos..end);
		self.emit(pos, end, Entry::Node(Inline::Html(raw)))
	}

	/// The first `</code>` at or after `from`: its offset and the offset past
	/// it.
	fn closing_code(&self, from: usize) -> Option<(usize, usize)> {
		if !occurs_from(&self.last.close_tag, self.s, "</", from) {
			return None;
		}
		self.s[from..].match_indices("</").find_map(|(i, _)| {
			let at = from + i;
			let len = tag::tag_len(&self.s[at..])?;
			tag::tag_name(&self.s[at..at + len])
				.eq_ignore_ascii_case("code")
				.then_some((at, at + len))
		})
	}

	/// An angle autolink `<scheme:…>` or `<local@domain>`, emitted.
	fn autolink(&mut self, pos: usize) -> Option<usize> {
		let b = self.s.as_bytes();
		let start = pos + 1;
		let scheme = b[start..]
			.iter()
			.enumerate()
			.take_while(|&(i, c)| {
				c.is_ascii_alphabetic()
					|| (i > 0 && (c.is_ascii_digit() || matches!(c, b'+' | b'.' | b'-')))
			})
			.count();
		if (2..=32).contains(&scheme) && b.get(start + scheme) == Some(&b':') {
			let len = b[start + scheme + 1..]
				.iter()
				.take_while(|&&c| c > b' ' && c != b'<' && c != b'>' && c != 0x7f)
				.count();
			let close = start + scheme + 1 + len;
			if b.get(close) == Some(&b'>') {
				let text = self.content.cow(start..close);
				let entry = if allowed(&text) {
					Inline::Link {
						content:  vec![Inline::Text(text.clone())],
						href:     text,
						title:    None,
						internal: false,
					}
				} else {
					Inline::Text(text)
				};
				return Some(self.emit(pos, close + 1, Entry::Node(entry)));
			}
		}
		let close = start + self.email_len(start)?;
		if b.get(close) != Some(&b'>') {
			return None;
		}
		let text = self.content.cow(start..close);
		let href = Cow::Owned(format!("mailto:{text}"));
		let entry =
			Inline::Link { content: vec![Inline::Text(text)], href, title: None, internal: false };
		Some(self.emit(pos, close + 1, Entry::Node(entry)))
	}

	/// Length of the CommonMark autolink email address at `at`.
	fn email_len(&self, at: usize) -> Option<usize> {
		let b = self.s.as_bytes();
		let local = b[at..]
			.iter()
			.take_while(|&&c| c.is_ascii_alphanumeric() || b".!#$%&'*+/=?^_`{|}~-".contains(&c))
			.count();
		if local == 0 || b.get(at + local) != Some(&b'@') {
			return None;
		}
		let mut i = at + local + 1;
		loop {
			let label = b[i..]
				.iter()
				.take(63)
				.take_while(|&&c| c.is_ascii_alphanumeric() || c == b'-')
				.count();
			if label == 0 || b[i] == b'-' || b[i + label - 1] == b'-' {
				return None;
			}
			i += label;
			if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_alphanumeric) {
				i += 1;
			} else {
				return Some(i - at);
			}
		}
	}

	/// `&`: a character reference, or a literal ampersand.
	fn entity(&mut self, pos: usize) -> usize {
		match entity::decode(&self.s[pos..]) {
			Some((text, len)) => self.emit(pos, pos + len, Entry::Node(Inline::Text(text))),
			None => pos + 1,
		}
	}

	/// `#`: a hex color swatch (`#RGB` with a hex letter, `#RRGGBB`,
	/// `#RRGGBBAA`) not glued to a word, `#`, `&` or a UUID; otherwise a
	/// literal `#`.
	fn swatch(&mut self, pos: usize) -> usize {
		let b = self.s.as_bytes();
		let glued = self.s[..pos]
			.chars()
			.next_back()
			.is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '#' | '&'));
		if glued || uuid_at(b, pos + 1) {
			return pos + 1;
		}
		let digits = b[pos + 1..]
			.iter()
			.take_while(|c| c.is_ascii_hexdigit())
			.count();
		let end = pos + 1 + digits;
		let hex = &self.s[pos + 1..end];
		let word_after = b
			.get(end)
			.is_some_and(|&c| c.is_ascii_alphanumeric() || c == b'_');
		let needs_letter = digits == 3 && hex.bytes().all(|c| c.is_ascii_digit());
		if word_after || needs_letter {
			return pos + 1;
		}
		match (hex_color(hex), self.content.slice(pos..end)) {
			(Some(color), Some(text)) => {
				self.emit(pos, end, Entry::Node(Inline::Swatch { color, text }))
			},
			_ => pos + 1,
		}
	}

	/// Any other byte: a bare URL or email may start here.
	fn word(&mut self, pos: usize, c: u8) -> usize {
		if matches!(c, b'h' | b'H' | b'f' | b'F' | b'w' | b'W')
			&& let Some(end) = self.bare_url(pos)
		{
			return end;
		}
		let word_start = pos
			.checked_sub(1)
			.is_none_or(|p| !is_email_local(self.s.as_bytes()[p]) || self.s.as_bytes()[p] == b'_');
		if c.is_ascii_alphanumeric()
			&& word_start
			&& let Some(end) = self.bare_email(pos)
		{
			return end;
		}
		pos + 1
	}

	/// A GFM bare URL (`http://`, `https://`, `ftp://`, `www.`) at a left
	/// boundary (start, whitespace, `*`, `_`, `~`, `(`), trimmed of trailing
	/// punctuation, unbalanced `)` and an entity-like `&name;`. Inside link
	/// text it ends before `]`, so the enclosing link still closes.
	fn bare_url(&mut self, pos: usize) -> Option<usize> {
		let b = &self.s.as_bytes()[pos..];
		let www = starts_with_ci(b, "www.");
		let scheme = if www {
			4
		} else {
			["http://", "https://", "ftp://"]
				.into_iter()
				.find(|p| starts_with_ci(b, p))?
				.len()
		};
		let bounded = self.s[..pos]
			.chars()
			.next_back()
			.is_none_or(|c| c.is_whitespace() || matches!(c, '*' | '_' | '~' | '('));
		if !bounded {
			return None;
		}
		let rest = &self.s[pos..];
		let in_brackets = !self.brackets.is_empty();
		let mut end = rest
			.find(|c: char| c.is_whitespace() || c == '<' || (in_brackets && c == ']'))
			.unwrap_or(rest.len());
		let opens = rest[..end].bytes().filter(|&c| c == b'(').count();
		let mut closes = rest[..end].bytes().filter(|&c| c == b')').count();
		while end > scheme {
			match rest.as_bytes()[end - 1] {
				b';' => {
					let name = rest.as_bytes()[..end - 1]
						.iter()
						.rev()
						.take_while(|c| c.is_ascii_alphanumeric())
						.count();
					let amp = end - 1 - name;
					end = if name > 0 && amp > 0 && rest.as_bytes()[amp - 1] == b'&' {
						amp - 1
					} else {
						end - 1
					};
				},
				b'.' | b',' | b':' | b'!' | b'?' | b'*' | b'_' | b'~' => end -= 1,
				b')' if closes > opens => {
					closes -= 1;
					end -= 1;
				},
				_ => break,
			}
		}
		if end <= scheme {
			return None;
		}
		let text = self.content.cow(pos..pos + end);
		let href = if www {
			Cow::Owned(format!("http://{text}"))
		} else {
			text.clone()
		};
		let entry = if allowed(&href) {
			Entry::Bare { text, href }
		} else {
			Entry::Node(Inline::Text(text))
		};
		Some(self.emit(pos, pos + end, entry))
	}

	/// A GFM bare email address `local@domain.tld` starting a word.
	fn bare_email(&mut self, pos: usize) -> Option<usize> {
		let b = self.s.as_bytes();
		let local = b[pos..].iter().take_while(|&&c| is_email_local(c)).count();
		if b.get(pos + local) != Some(&b'@') {
			return None;
		}
		let label = |at: usize| b[at..].iter().take_while(|&&c| is_email_domain(c)).count();
		let mut end = pos + local + 1;
		let first = label(end);
		if first == 0 {
			return None;
		}
		end += first;
		let mut dots = 0;
		while b.get(end) == Some(&b'.') && label(end + 1) > 0 {
			end += 1 + label(end + 1);
			dots += 1;
		}
		if dots == 0 || matches!(b[end - 1], b'-' | b'_') {
			return None;
		}
		let text = self.content.cow(pos..end);
		let href = Cow::Owned(format!("mailto:{text}"));
		Some(self.emit(pos, end, Entry::Bare { text, href }))
	}

	/// Removes delimiter `id` from the stack.
	fn unlink(&mut self, id: usize) {
		let (prev, next) = (self.delims[id].prev, self.delims[id].next);
		if let Some(p) = prev {
			self.delims[p].next = next;
		}
		match next {
			Some(n) => self.delims[n].prev = prev,
			None => self.top = prev,
		}
	}

	/// The CommonMark "process emphasis" procedure over the delimiters with
	/// id `bottom` and above; they are all removed afterwards.
	fn process_emphasis(&mut self, bottom: usize) {
		let mut floors = [[[bottom; 2]; 3]; 3];
		let mut first = None;
		let mut cur = self.top;
		while let Some(c) = cur.filter(|&c| c >= bottom) {
			first = Some(c);
			cur = self.delims[c].prev;
		}
		let mut closer = first;
		while let Some(c) = closer {
			let d = &self.delims[c];
			if !d.can_close {
				closer = d.next;
				continue;
			}
			let class = match d.ch {
				b'*' => 0,
				b'_' => 1,
				_ => 2,
			};
			let slot = (class, d.orig % 3, usize::from(d.can_open));
			let floor = floors[slot.0][slot.1][slot.2];
			let mut opener = d.prev;
			let mut found = None;
			while let Some(o) = opener.filter(|&o| o >= floor) {
				let od = &self.delims[o];
				let odd_ok = !(d.can_open || od.can_close)
					|| d.orig.is_multiple_of(3)
					|| !(od.orig + d.orig).is_multiple_of(3);
				if od.ch == d.ch && od.can_open && (d.ch == b'~' || odd_ok) {
					found = Some(o);
					break;
				}
				opener = od.prev;
			}
			let Some(o) = found else {
				floors[slot.0][slot.1][slot.2] = c;
				let next = self.delims[c].next;
				if !self.delims[c].can_open {
					self.unlink(c);
				}
				closer = next;
				continue;
			};
			let ch = self.delims[c].ch;
			let n = if ch == b'~' || (self.delims[o].len >= 2 && self.delims[c].len >= 2) {
				2
			} else {
				1
			};
			let emph = match (ch, n) {
				(b'~', _) => Emph::Del,
				(_, 2) => Emph::Strong,
				_ => Emph::Em,
			};
			self.delims[o].len -= n;
			self.delims[c].len -= n;
			if let Entry::Run(run) = &mut self.entries[self.delims[o].entry] {
				run.opens.push(emph);
				run.from_right += n;
			}
			if let Entry::Run(run) = &mut self.entries[self.delims[c].entry] {
				run.closes.push(emph);
				run.from_left += n;
			}
			let mut between = self.delims[o].next;
			while let Some(x) = between.filter(|&x| x != c) {
				between = self.delims[x].next;
				self.unlink(x);
			}
			if self.delims[o].len == 0 {
				self.unlink(o);
			}
			closer = if self.delims[c].len == 0 {
				let next = self.delims[c].next;
				self.unlink(c);
				next
			} else {
				Some(c)
			};
		}
		while let Some(t) = self.top.filter(|&t| t >= bottom) {
			self.unlink(t);
		}
	}

	/// Folds the entries into the node tree.
	fn build(self) -> Vec<Inline<'a>> {
		let content = self.content;
		let mut tree = Tree::default();
		for entry in self.entries {
			match entry {
				Entry::Node(node) => tree.push(node),
				Entry::Bare { text, href } if tree.links == 0 => tree.push(Inline::Link {
					content: vec![Inline::Text(text)],
					href,
					title: None,
					internal: false,
				}),
				Entry::Bare { text, .. } => tree.push(Inline::Text(text)),
				Entry::Run(run) => {
					for _ in &run.closes {
						tree.close();
					}
					let text = run.start + run.from_left..run.start + run.len - run.from_right;
					if !text.is_empty() {
						tree.push(Inline::Text(content.cow(text)));
					}
					for &emph in run.opens.iter().rev() {
						tree.open(Frame::Emph(emph));
					}
				},
				Entry::Open(Open { image, target: Some(target), .. }) => tree.open(if image {
					Frame::Image(target)
				} else {
					Frame::Link(target)
				}),
				Entry::Open(Open { image, start, target: None }) => {
					let width = if image { 2 } else { 1 };
					tree.push(Inline::Text(content.cow(start..start + width)));
				},
				Entry::Close => tree.close(),
			}
		}
		while !tree.stack.is_empty() {
			tree.close();
		}
		tree.root
	}
}

/// A code span node for `text`.
fn code(text: Cow<'_, str>) -> Inline<'_> {
	let path = is_artifact_path(&text);
	let swatch = code_swatch(&text);
	Inline::Code { text, path, swatch }
}

/// An open element while folding entries.
enum Frame<'a> {
	/// Emphasis.
	Emph(Emph),
	/// Link.
	Link(Target<'a>),
	/// Image.
	Image(Target<'a>),
}

/// The tree under construction.
#[derive(Default)]
struct Tree<'a> {
	/// Top-level nodes.
	root:  Vec<Inline<'a>>,
	/// Open elements with their children.
	stack: Vec<(Frame<'a>, Vec<Inline<'a>>)>,
	/// Open links.
	links: usize,
}

impl<'a> Tree<'a> {
	/// Children of the innermost open element.
	fn top(&mut self) -> &mut Vec<Inline<'a>> {
		match self.stack.last_mut() {
			Some((_, children)) => children,
			None => &mut self.root,
		}
	}

	/// Appends a node to the innermost open element.
	fn push(&mut self, node: Inline<'a>) {
		self.top().push(node);
	}

	/// Opens an element.
	fn open(&mut self, frame: Frame<'a>) {
		if matches!(frame, Frame::Link(_)) {
			self.links += 1;
		}
		self.stack.push((frame, Vec::new()));
	}

	/// Closes the innermost element into its parent. A link whose scheme is
	/// not allowed leaves its content in place.
	fn close(&mut self) {
		let Some((frame, children)) = self.stack.pop() else {
			return;
		};
		let node = match frame {
			Frame::Emph(Emph::Em) => Inline::Em(children),
			Frame::Emph(Emph::Strong) => Inline::Strong(children),
			Frame::Emph(Emph::Del) => Inline::Del(children),
			Frame::Image(Target { href, title }) => {
				Inline::Image { alt: plain(&children), src: href, title }
			},
			Frame::Link(Target { href, title }) => {
				self.links -= 1;
				if !allowed(&href) {
					self.top().extend(children);
					return;
				}
				let internal = is_artifact_path(&href);
				Inline::Link { content: children, href, title, internal }
			},
		};
		self.push(node);
	}
}
