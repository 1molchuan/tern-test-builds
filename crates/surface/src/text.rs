//! Text (`docs/src/elements/text.md`): styled spans, their DOM and the
//! fitting rules.
//!
//! The terminal owns truncation at the end, start or middle (path-aware:
//! whole directory components go first) and clamping to a number of lines.
//!
//! Surface text is set in the terminal's monospace face, so fitting counts
//! cells (a wide character, CJK or emoji, takes two) against the cell
//! width; the pure functions here
//! ([`truncate`], [`clamp_lines`]) do the counting and the text kind applies
//! their result after layout.
//!
//! Span DOM: a span with no style is a bare text node; a styled one is
//! `span.sf-t-<token>…` (omp theme tokens mapped by [`crate::tokens`],
//! colored by the host theme's variable for the token when it sets one);
//! `href` spans are `span.sf-link` that open on ⌘-click; `fx:"shimmer"` and
//! `fx:"pulse"` add `sf-fx-*`, their loops phased to the document clock so a
//! redrawn span carries on where the last one was. `icon` spans hold a Nerd
//! Font codepoint and render at icon metrics in the Nerd-patched mono face,
//! with a small gap when text follows. A Nerd codepoint anywhere else (an
//! editor's buffer, markdown prose) becomes such an `icon` span too
//! ([`icon_runs`]): drawn inline, a Nerd glyph is wider than its advance and
//! covers the space after it.

use serde_json::Value;
use stencil_textbuf::segment;
use stencil_ui::{
	NodeId, Tag, Ui,
	css::{Property as P, Value as CssValue},
};

use crate::tokens;

/// One styled run (`TspSpan`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Span {
	/// The text.
	pub t:    String,
	/// Style tokens, space-separated (`"muted path"`).
	pub s:    String,
	/// Effect: `shimmer`, `pulse` or empty.
	pub fx:   String,
	/// Link target.
	pub href: Option<String>,
}

/// How a text that does not fit is cut (`truncate`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Truncate {
	/// Keep the start: `abcd…`.
	#[default]
	End,
	/// Keep the end: `…wxyz`.
	Start,
	/// Keep both ends: `ab…yz`; path spans drop directories first.
	Middle,
}

impl Truncate {
	/// Parses the wire value; unknown values read as `End`.
	pub fn parse(value: Option<&str>) -> Self {
		match value {
			Some("start") => Self::Start,
			Some("middle") => Self::Middle,
			_ => Self::End,
		}
	}
}

/// The ellipsis every cut shows.
pub const ELLIPSIS: char = '…';

impl Span {
	/// An unstyled span.
	pub fn plain(text: &str) -> Self {
		Self { t: text.to_owned(), ..Self::default() }
	}

	/// Parses a `TspText`: a string is one plain span, an array holds span
	/// objects (strings inside it are plain spans too); anything else is
	/// empty.
	pub fn parse(value: &Value) -> Vec<Self> {
		match value {
			Value::String(s) => vec![Self::plain(s)],
			Value::Array(items) => items
				.iter()
				.filter_map(|item| match item {
					Value::String(s) => Some(Self::plain(s)),
					Value::Object(o) => Some(Self {
						t:    o
							.get("t")
							.and_then(Value::as_str)
							.unwrap_or_default()
							.to_owned(),
						s:    o
							.get("s")
							.and_then(Value::as_str)
							.unwrap_or_default()
							.to_owned(),
						fx:   o
							.get("fx")
							.and_then(Value::as_str)
							.unwrap_or_default()
							.to_owned(),
						href: o.get("href").and_then(Value::as_str).map(str::to_owned),
					}),
					_ => None,
				})
				.collect(),
			_ => Vec::new(),
		}
	}

	/// Whether the span's style names `token`.
	pub fn has(&self, token: &str) -> bool {
		self.s.split_ascii_whitespace().any(|t| t == token)
	}

	/// Width in cells ([`cells`]; the surface face is monospace).
	pub fn width(&self) -> usize {
		cells(&self.t)
	}
}

/// Cells `s` takes in the monospace face: two for a wide character (CJK,
/// emoji), none for a combining mark or line break, one for the rest.
pub fn cells(s: &str) -> usize {
	s.chars().map(segment::char_width).sum()
}

/// The spans' text joined.
pub fn plain(spans: &[Span]) -> String {
	spans.iter().map(|s| s.t.as_str()).collect()
}

/// Width of `spans` in cells.
pub fn width(spans: &[Span]) -> usize {
	spans.iter().map(Span::width).sum()
}

/// Replaces `parent`'s children with `spans`.
pub fn render<A: 'static>(ui: &mut Ui<A>, parent: NodeId, spans: &[Span]) {
	ui.clear_children(parent);
	append(ui, parent, spans);
}

/// Whether `c` is a Private Use Area codepoint: a Nerd Font icon in omp's
/// text (the ranges omp's `normalizeIconSpans` splits out).
pub const fn is_icon(c: char) -> bool {
	matches!(c as u32, 0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD)
}

/// `spans` with every run of Nerd codepoints outside an `icon` span moved
/// into its own span, keeping the style and adding `icon`; `None` when there
/// is none.
pub fn icon_runs(spans: &[Span]) -> Option<Vec<Span>> {
	let bare = |s: &Span| !s.has("icon") && s.t.chars().any(is_icon);
	if !spans.iter().any(bare) {
		return None;
	}
	let mut out = Vec::with_capacity(spans.len() + 2);
	for span in spans {
		if !bare(span) {
			out.push(span.clone());
			continue;
		}
		let mut rest = span.t.as_str();
		while let Some(start) = rest.find(is_icon) {
			let end = rest[start..]
				.find(|c| !is_icon(c))
				.map_or(rest.len(), |n| start + n);
			if start > 0 {
				out.push(Span { t: rest[..start].to_owned(), ..span.clone() });
			}
			let s = if span.s.is_empty() {
				"icon".to_owned()
			} else {
				format!("{} icon", span.s)
			};
			out.push(Span { t: rest[start..end].to_owned(), s, ..span.clone() });
			rest = &rest[end..];
		}
		if !rest.is_empty() {
			out.push(Span { t: rest.to_owned(), ..span.clone() });
		}
	}
	Some(out)
}

/// Appends `spans` to `parent` (see the module docs for the DOM).
pub fn append<A: 'static>(ui: &mut Ui<A>, parent: NodeId, spans: &[Span]) {
	if let Some(split) = icon_runs(spans) {
		return append(ui, parent, &split);
	}
	for (i, span) in spans.iter().enumerate() {
		if span.t.is_empty() {
			continue;
		}
		let classes = tokens::span_classes(&span.s);
		let fx = matches!(span.fx.as_str(), "shimmer" | "pulse");
		let theme = tokens::theme_color(&span.s);
		if classes.is_empty() && !fx && span.href.is_none() && theme.is_none() {
			ui.append_text(parent, &span.t);
			continue;
		}
		let el = ui.create(Tag::Span);
		for class in &classes {
			ui.add_class(el, &format!("sf-t-{class}"));
		}
		if classes.contains(&"icon") {
			let next = spans[i + 1..].iter().find(|s| !s.t.is_empty());
			if next.is_some_and(|s| !s.t.starts_with(char::is_whitespace)) {
				ui.add_class(el, "gap");
			}
			ui.set_attr(el, "aria-hidden", "true");
		}
		if fx {
			effect(ui, el, &span.fx);
		}
		if let Some(href) = &span.href {
			ui.add_class(el, "sf-link");
			ui.set_attr(el, "data-href", href.clone());
			ui.set_attr(el, "title", format!("{href}  ⌘-click to open"));
		}
		if let Some(color) = &theme {
			ui.style(el).text(P::Color, color);
		}
		if classes.contains(&"key") && is_key_id(&span.t) {
			// A key id (`ctrl+r`, `shift+enter`) reads as its platform keycap
			// (`⌃R`).
			let cap: String = span.t.split('+').map(crate::kinds::chips::keycap).collect();
			ui.set_attr(el, "title", span.t.clone());
			ui.append_text(el, &cap);
		} else if classes.contains(&"path") {
			// Dim directory, strong file name, quiet position.
			let (file, position) = split_line_suffix(&span.t);
			let cut = file.rfind('/').map_or_default(|i| i + 1);
			if cut > 0 {
				let dir = ui.create(Tag::Span);
				ui.add_class(dir, "dir");
				ui.append_text(dir, &file[..cut]);
				ui.append(el, dir);
			}
			ui.append_text(el, &file[cut..]);
			if !position.is_empty() {
				let ln = ui.create(Tag::Span);
				ui.add_class(ln, "ln");
				ui.append_text(ln, position);
				ui.append(el, ln);
			}
		} else {
			ui.append_text(el, &span.t);
		}
		ui.append(parent, el);
	}
}

/// A path and the position written after it: `src/a.ts:13-36` →
/// (`src/a.ts`, `:13-36`), `a.rs:7:2` → (`a.rs`, `:7:2`), `a.rs#L3-L9` →
/// (`a.rs`, `#L3-L9`); no position, (`raw`, "").
pub fn split_line_suffix(raw: &str) -> (&str, &str) {
	if let Some(at) = raw.rfind("#L")
		&& raw[at + 2..].starts_with(|c: char| c.is_ascii_digit())
		&& raw[at + 2..]
			.bytes()
			.all(|b| b.is_ascii_digit() || matches!(b, b'-' | b'L' | b'C'))
	{
		return raw.split_at(at);
	}
	let numbers = |tail: &str| {
		!tail.is_empty()
			&& tail
				.bytes()
				.all(|b| b.is_ascii_digit() || b == b'-' || b == b',')
	};
	let mut cut = raw.len();
	// At most `:line:col`; a drive (`C:x`) is no position.
	for _ in 0..2 {
		match raw[..cut].rfind(':') {
			Some(at) if numbers(&raw[at + 1..cut]) => cut = at,
			_ => break,
		}
	}
	raw.split_at(cut)
}

/// Whether `text` is a key id in omp's syntax: `+`-joined names without
/// spaces (`ctrl+r`, `f5`), not a lone `+` or free text.
fn is_key_id(text: &str) -> bool {
	!text.is_empty()
		&& !text.contains(char::is_whitespace)
		&& text.split('+').all(|part| !part.is_empty())
}

/// Puts span effect `fx` (`shimmer`, `pulse`) on `el`, over all the text
/// inside it: a shimmer is one band crossing the whole element.
///
/// Redraws recreate effect elements (an editor rebuilds its runs on every
/// keystroke, a working label on every new text), so the loop starts on the
/// document clock's phase, on the beat, and carries on instead of restarting.
pub fn effect<A: 'static>(ui: &mut Ui<A>, el: NodeId, fx: &str) {
	ui.add_class(el, &format!("sf-fx-{fx}"));
	let phase = ui.frame_policy().beat_floor(ui.now);
	// A negative delay: `Duration` cannot say it, so the seconds go in as-is.
	#[expect(clippy::cast_possible_truncation, reason = "CSS times are f32 seconds")]
	let delay = CssValue::Times([(-phase / 1000.0) as f32].into());
	ui.style(el).set(P::AnimationDelay, delay);
}

/// `spans` cut to at most `max` cells by `mode`, an ellipsis where text went.
///
/// Unchanged when they fit. [`Truncate::Middle`] first shortens a
/// `path` span by whole leading directory components (`…/src/cell.rs`),
/// then cuts the middle of the whole text if that was not enough.
pub fn truncate(spans: &[Span], max: usize, mode: Truncate) -> Vec<Span> {
	let total = width(spans);
	if total <= max {
		return spans.to_vec();
	}
	if max == 0 {
		return Vec::new();
	}
	if mode == Truncate::Middle
		&& let Some(at) = spans.iter().position(|s| s.has("path"))
	{
		let excess = total - max;
		let path = &spans[at].t;
		if let Some(short) = shorten_path(path, excess) {
			let mut out = spans.to_vec();
			out[at].t = short;
			if width(&out) <= max {
				return out;
			}
			return cut(&out, max, mode);
		}
	}
	cut(spans, max, mode)
}

/// `path` with leading directory components replaced by `…/` until it is at
/// least `excess` cells shorter; `None` when even `…/<file>` is not.
fn shorten_path(path: &str, excess: usize) -> Option<String> {
	let len = cells(path);
	let parts: Vec<&str> = path.split('/').collect();
	// Drop 1..n-1 leading components; the file name always stays.
	(1..parts.len()).find_map(|drop| {
		let rest = parts[drop..].join("/");
		let short = format!("{ELLIPSIS}/{rest}");
		(len.saturating_sub(cells(&short)) >= excess).then_some(short)
	})
}

/// `spans` cut by characters to at most `max` cells, the ellipsis counted.
fn cut(spans: &[Span], max: usize, mode: Truncate) -> Vec<Span> {
	let total = width(spans);
	let keep = max.saturating_sub(1);
	let (head, tail) = match mode {
		Truncate::End => (keep, 0),
		Truncate::Start => (0, keep),
		Truncate::Middle => (keep.div_ceil(2), keep / 2),
	};
	let from = total.saturating_sub(tail);
	// Keep the characters wholly within cells [0, head) and those starting
	// at `from` or later (a wide character across the cut goes); the
	// ellipsis goes before the first character not kept at the head,
	// styled like the span it interrupts.
	let mut out = Vec::new();
	let mut at = 0;
	let mut placed = false;
	for span in spans {
		let mut text = String::new();
		for c in span.t.chars() {
			let w = segment::char_width(c);
			let in_head = at < head && at + w <= head;
			if !in_head && !placed {
				placed = true;
				text.push(ELLIPSIS);
			}
			if in_head || at >= from {
				text.push(c);
			}
			at += w;
		}
		if !text.is_empty() {
			out.push(Span { t: text, ..span.clone() });
		}
	}
	out
}

/// How lines wrap (`wrap`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Wrap {
	/// Break between words, words longer than a line by character.
	#[default]
	Word,
	/// Break anywhere.
	Char,
	/// Never break (the text is one line per `\n`).
	None,
}

impl Wrap {
	/// Parses the wire value; unknown values read as `Word`.
	pub fn parse(value: Option<&str>) -> Self {
		match value {
			Some("char") => Self::Char,
			Some("none") => Self::None,
			_ => Self::Word,
		}
	}
}

/// How many leading characters of `text` fit in `lines` lines of `cols`
/// cells when wrapped by `wrap`; `None` when all of it fits.
pub fn fits_in_lines(text: &str, cols: usize, lines: usize, wrap: Wrap) -> Option<usize> {
	let cols = cols.max(1);
	let chars: Vec<char> = text.chars().collect();
	let mut line = 0;
	let mut at = 0;
	while at < chars.len() {
		if line == lines {
			return Some(at);
		}
		// The characters of this visual line: up to `cols`, stopping at `\n`.
		let rest = &chars[at..];
		let newline = rest.iter().position(|&c| c == '\n');
		let limit = newline.unwrap_or(rest.len());
		let take = if wrap == Wrap::None {
			// One visual line per logical line; the overflow is clipped.
			limit
		} else if limit <= cols {
			limit
		} else if wrap == Wrap::Char {
			cols
		} else {
			// Break after the last space within the line, else mid-word.
			rest[..=cols]
				.iter()
				.rposition(|c| c.is_whitespace())
				.map_or(cols, |space| space + 1)
		};
		at += take;
		if at < chars.len() && chars[at] == '\n' && take == limit {
			at += 1;
		}
		line += 1;
	}
	None
}

/// `spans` clamped to `lines` lines of `cols` cells (the `lines` prop), ending
/// in an ellipsis when cut; unchanged when they fit.
pub fn clamp_lines(spans: &[Span], cols: usize, lines: usize, wrap: Wrap) -> Vec<Span> {
	let text = plain(spans);
	let Some(keep) = fits_in_lines(&text, cols, lines, wrap) else {
		return spans.to_vec();
	};
	let kept: Vec<char> = text.chars().take(keep).collect();
	let trimmed = |mut end: usize| {
		while end > 0 && kept[end - 1].is_whitespace() {
			end -= 1;
		}
		end
	};
	// Drop the space the last line breaks at first: it hangs past the edge
	// in CSS, but the ellipsis that replaces it takes a cell of its own.
	let mut end = trimmed(keep);
	// Then make room for the ellipsis when the last line is full.
	let cols = cols.max(1);
	let start = lines
		.checked_sub(1)
		.and_then(|n| fits_in_lines(&text, cols, n, wrap))
		.unwrap_or(0);
	if end.saturating_sub(start) >= cols {
		end = trimmed(start + cols - 1);
	}
	let kept_cells: usize = kept[..end].iter().copied().map(segment::char_width).sum();
	cut(spans, kept_cells + 1, Truncate::End)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn positions_split_off_paths() {
		assert_eq!(split_line_suffix("src/a.ts:13-36"), ("src/a.ts", ":13-36"));
		assert_eq!(split_line_suffix("src/a.ts:7:2"), ("src/a.ts", ":7:2"));
		assert_eq!(split_line_suffix("src/a.ts#L3-L9"), ("src/a.ts", "#L3-L9"));
		assert_eq!(split_line_suffix("src/a.ts"), ("src/a.ts", ""));
		assert_eq!(split_line_suffix("docs/a.md#Lists"), ("docs/a.md#Lists", ""));
		assert_eq!(split_line_suffix("C:x"), ("C:x", ""));
	}

	fn span(t: &str, s: &str) -> Span {
		Span { t: t.into(), s: s.into(), ..Span::default() }
	}

	#[test]
	fn nerd_runs_split_into_icon_spans_keeping_the_style() {
		let spans = [span("\u{f03e} #1 and \u{f15c}\u{f0219}", "accent"), span("x", "")];
		assert_eq!(icon_runs(&spans).expect("split"), [
			span("\u{f03e}", "accent icon"),
			span(" #1 and ", "accent"),
			span("\u{f15c}\u{f0219}", "accent icon"),
			span("x", ""),
		]);
		assert_eq!(icon_runs(&[span("\u{f03e}", "")]).expect("split"), [span("\u{f03e}", "icon")]);
		assert_eq!(icon_runs(&[span("\u{f03e}", "icon"), span("plain", "")]), None);
	}

	#[test]
	fn fitting_text_is_untouched() {
		let spans = [span("hello", "")];
		assert_eq!(truncate(&spans, 5, Truncate::Middle), spans);
	}

	#[test]
	fn end_start_and_middle_keep_their_ends_and_count_the_ellipsis() {
		let spans = [span("abcdefghij", "")];
		assert_eq!(plain(&truncate(&spans, 5, Truncate::End)), "abcd…");
		assert_eq!(plain(&truncate(&spans, 5, Truncate::Start)), "…ghij");
		assert_eq!(plain(&truncate(&spans, 5, Truncate::Middle)), "ab…ij");
		assert_eq!(plain(&truncate(&spans, 1, Truncate::End)), "…");
		assert!(truncate(&spans, 0, Truncate::End).is_empty());
	}

	#[test]
	fn wide_characters_take_two_cells_and_are_never_split() {
		let spans = [span("캐시 읽기", "")];
		assert_eq!(width(&spans), 9);
		assert_eq!(truncate(&spans, 9, Truncate::End), spans);
		assert_eq!(plain(&truncate(&spans, 6, Truncate::End)), "캐시 …");
		assert_eq!(plain(&truncate(&spans, 5, Truncate::End)), "캐시…");
		assert_eq!(plain(&truncate(&spans, 5, Truncate::Start)), "…읽기");
		assert_eq!(plain(&truncate(&spans, 6, Truncate::Middle)), "캐…기");
	}

	#[test]
	fn cuts_across_spans_keep_each_spans_style() {
		let spans = [span("Edited ", "muted"), span("main.rs", "path")];
		let out = truncate(&spans, 10, Truncate::End);
		assert_eq!(out, [span("Edited ", "muted"), span("ma…", "path")]);
	}

	#[test]
	fn middle_drops_whole_directories_of_a_path_span_first() {
		let spans = [span("Edited ", "muted"), span("crates/term/src/cell.rs", "path")];
		// 30 cells; 25 allowed: dropping `crates/` alone saves 5 (… plus /).
		let out = truncate(&spans, 25, Truncate::Middle);
		assert_eq!(plain(&out), "Edited …/term/src/cell.rs");
		let out = truncate(&spans, 20, Truncate::Middle);
		assert_eq!(plain(&out), "Edited …/src/cell.rs");
	}

	#[test]
	fn middle_falls_back_to_a_plain_middle_cut_when_the_file_name_alone_is_too_long() {
		let spans = [span("a/very-long-file-name.rs", "path")];
		let out = truncate(&spans, 10, Truncate::Middle);
		assert_eq!(plain(&out).chars().count(), 10);
		assert!(plain(&out).contains('…'));
	}

	#[test]
	fn word_wrap_breaks_after_spaces_and_counts_newlines_as_breaks() {
		// A word ending exactly at the edge stays on the line.
		assert_eq!(fits_in_lines("aaa bbb ccc", 7, 1, Wrap::Word), Some(8));
		assert_eq!(fits_in_lines("aaa bbb ccc", 7, 2, Wrap::Word), None);
		assert_eq!(fits_in_lines("aaaa bbbb cccc", 7, 1, Wrap::Word), Some(5));
		assert_eq!(fits_in_lines("aaaa bbbb cccc", 7, 2, Wrap::Word), Some(10));
		assert_eq!(
			fits_in_lines("abcdefghijk", 4, 1, Wrap::Word),
			Some(4),
			"a long word breaks mid-word"
		);
		assert_eq!(fits_in_lines("abcdefghij", 4, 2, Wrap::Char), Some(8));
		assert_eq!(fits_in_lines("one\ntwo\nthree", 80, 2, Wrap::Word), Some(8));
		assert_eq!(fits_in_lines("", 10, 0, Wrap::Word), None);
	}

	#[test]
	fn clamp_ends_the_last_kept_line_in_an_ellipsis() {
		let spans = [span("one two three four five", "")];
		assert_eq!(plain(&clamp_lines(&spans, 9, 2, Wrap::Word)), "one two three…");
		assert_eq!(
			plain(&clamp_lines(&[span("line one\nline two\nline three", "")], 40, 2, Wrap::Word)),
			"line one\nline two…"
		);
		assert_eq!(clamp_lines(&spans, 80, 2, Wrap::Word), spans);
	}

	#[test]
	fn clamp_keeps_the_ellipsis_inside_a_last_line_that_fills_the_width() {
		// `bbbbbbb` fills the 7-cell second line exactly and a space follows.
		let out = plain(&clamp_lines(&[span("aaa bbbbbbb ccc", "")], 7, 2, Wrap::Word));
		assert_eq!(out, "aaa bbbbbb…");
		let out = plain(&clamp_lines(&[span("abcdefg hij", "")], 7, 1, Wrap::Char));
		assert_eq!(out, "abcdef…");
	}
}
