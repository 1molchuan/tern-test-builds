//! Text fields as AccessKit text runs: one run per visual line (split every
//! [`MAX_RUN`] characters), characters as grapheme clusters, geometry from
//! the field's shaped paragraph, and the caret / selection as positions in
//! the runs. Edit contexts ([`crate::input::edit`]) expose the text window
//! their app reports the same way: one run per line of the window, line
//! boxes from the app, run ids offset by the window's first buffer line.

use accesskit::{Node, NodeId as AkId, Role, TextPosition, TextSelection};
use glam::Mat4;
use slotmap::Key;
use stencil_textbuf::segment;

use super::build::ak_rect;
use crate::{Document, NodeId, Tag, gfx, input::AccessibleText, paint, text::Paragraph};

/// The most characters in one run (word starts are `u8` character indices).
const MAX_RUN: usize = 255;

/// What a password field shows for each character.
const MASK: char = '•';

/// One text run: a byte range of the field value on one line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
	/// First byte.
	pub(crate) start: usize,
	/// End byte (exclusive).
	pub(crate) end:   usize,
	/// Paragraph line (`None` without layout).
	line:             Option<usize>,
	/// The next run continues the same line.
	continued:        bool,
}

/// The end of the character (grapheme cluster, or a lone scalar value in a
/// cluster too long for a `u8` length) starting at `at`.
pub fn next_char(s: &str, at: usize) -> usize {
	let next = segment::next_grapheme(s, at);
	if u8::try_from(next - at).is_ok() {
		next
	} else {
		at + s[at..].chars().next().map_or(0, char::len_utf8)
	}
}

/// The byte offset of character `index` of `s` (clamped to its end).
fn char_to_byte(s: &str, index: usize) -> usize {
	let mut at = 0;
	for _ in 0..index {
		if at >= s.len() {
			break;
		}
		at = next_char(s, at);
	}
	at
}

/// The laid-out value of text field `field` (`None` before layout, while
/// empty (the placeholder shows) and while composing).
fn paragraph(doc: &Document, field: NodeId) -> Option<&Paragraph> {
	let n = doc.node(field);
	let para = &n.layout.inline.as_ref()?.paragraph;
	(!n.input.value.is_empty() && n.input.preedit.is_none() && !para.lines.is_empty())
		.then_some(para)
}

/// Splits bytes `start..end` of `s` into runs of at most [`MAX_RUN`]
/// characters (at least one, possibly empty).
fn split(s: &str, start: usize, end: usize, line: Option<usize>, out: &mut Vec<Run>) {
	let mut at = start;
	loop {
		let from = at;
		let mut count = 0;
		while at < end && count < MAX_RUN {
			at = next_char(s, at).min(end);
			count += 1;
		}
		out.push(Run { start: from, end: at, line, continued: at < end });
		if at >= end {
			break;
		}
	}
}

/// The text runs of text field `field` into `out`: one per visual line (a
/// hard line break ends its line's last run), the whole value without
/// layout.
pub fn runs(doc: &Document, field: NodeId, out: &mut Vec<Run>) {
	out.clear();
	let value = doc.node(field).input.value.as_str();
	let Some(para) = paragraph(doc, field) else {
		split(value, 0, value.len(), None, out);
		return;
	};
	let mut start = 0;
	for line in 0..para.lines.len() {
		let end = para.lines.get(line + 1).map_or(value.len(), |next| {
			// A bidi line's logical start is not at its left end.
			let at = if para.is_bidi() {
				para
					.line_bounds(line + 1)
					.map_or(value.len(), |(first, _)| first.1)
			} else {
				para.hit(f32::NEG_INFINITY, next.y + next.height * 0.5).1
			};
			segment::snap(value, at).clamp(start, value.len())
		});
		split(value, start, end, Some(line), out);
		start = end;
	}
}

/// The text runs of the window `text` of an edit context into `out`: one per
/// line (the `\n` ends its line's last run), `line` numbering the window's
/// lines.
pub fn edit_runs(text: &AccessibleText, out: &mut Vec<Run>) {
	out.clear();
	let value = text.text.as_str();
	let mut start = 0;
	for (line, part) in value.split_inclusive('\n').enumerate() {
		split(value, start, start + part.len(), Some(line), out);
		start += part.len();
	}
	if out.is_empty() || value.ends_with('\n') {
		// An empty window, or the empty last line after a final newline.
		let line = out.last().and_then(|r| r.line).map_or(0, |l| l + 1);
		out.push(Run {
			start:     value.len(),
			end:       value.len(),
			line:      Some(line),
			continued: false,
		});
	}
}

/// The run index an edit context's run ids start at: the window's first
/// buffer line (wrapped into the id space), so a line keeps its id while
/// the window scrolls.
pub const fn edit_base(text: &AccessibleText) -> usize {
	text.start_line & ((1 << 30) - 1)
}

/// The AccessKit id of run `index` of field `field`: the field's slot index
/// with the run number above bit 32 (which stays clear, so it never equals
/// an element id).
pub(super) fn run_id(field: NodeId, index: usize) -> AkId {
	let slot = field.data().as_ffi() & 0xffff_ffff;
	AkId(((index as u64 + 1) << 33) | slot)
}

/// The run index of run id `id` of field `field`.
pub fn run_index(field: NodeId, id: AkId) -> Option<usize> {
	let slot = field.data().as_ffi() & 0xffff_ffff;
	if id.0 & 0x1_ffff_ffff != slot {
		return None;
	}
	usize::try_from(id.0 >> 33).ok()?.checked_sub(1)
}

/// The run position of byte `byte` (runs numbered from `base`): in the run
/// containing it, at the end of the last run past the end.
fn position(value: &str, field: NodeId, runs: &[Run], base: usize, byte: usize) -> TextPosition {
	let index = runs
		.iter()
		.position(|r| byte < r.end)
		.unwrap_or(runs.len() - 1);
	let run = runs[index];
	let mut at = run.start;
	let mut character_index = 0;
	while at < run.end {
		let next = next_char(value, at);
		if next > byte {
			break;
		}
		at = next;
		character_index += 1;
	}
	TextPosition { node: run_id(field, base + index), character_index }
}

/// The selection from byte `anchor` to byte `focus` of field `field` (runs
/// numbered from `base`).
pub(super) fn selection(
	value: &str,
	field: NodeId,
	runs: &[Run],
	base: usize,
	(anchor, focus): (usize, usize),
) -> TextSelection {
	TextSelection {
		anchor: position(value, field, runs, base, anchor),
		focus:  position(value, field, runs, base, focus),
	}
}

/// The value byte offset of `pos` in field `field`'s runs (numbered from
/// `base`; `None` for a position in another node).
pub fn byte_of(
	value: &str,
	field: NodeId,
	runs: &[Run],
	base: usize,
	pos: TextPosition,
) -> Option<usize> {
	let run = runs.get(run_index(field, pos.node)?.checked_sub(base)?)?;
	let mut at = run.start;
	for _ in 0..pos.character_index {
		if at >= run.end {
			break;
		}
		at = next_char(value, at).min(run.end);
	}
	Some(at)
}

/// [`super::field_selection`].
pub(super) fn char_selection(
	doc: &Document,
	field: NodeId,
	anchor: usize,
	focus: usize,
) -> Option<TextSelection> {
	if !doc.contains(field) || !doc.node(field).tag().is_some_and(Tag::is_text_field) {
		return None;
	}
	let mut list = Vec::new();
	runs(doc, field, &mut list);
	let value = doc.node(field).input.value.as_str();
	let range = (char_to_byte(value, anchor), char_to_byte(value, focus));
	Some(selection(value, field, &list, 0, range))
}

/// Glyph geometry of one paragraph line.
#[derive(Default)]
struct LineGeom {
	/// Line index these are for.
	line:     Option<usize>,
	/// `(cluster byte, pen x)` in logical order.
	clusters: Vec<(usize, f32)>,
	/// Left edge of the line's content.
	start:    f32,
	/// Right edge of the line's content.
	end:      f32,
	/// Byte where the line ends.
	last:     usize,
}

impl LineGeom {
	/// Loads line `line` of `para`, which ends at byte `last`.
	fn load(&mut self, para: &Paragraph, line: usize, last: usize) {
		self.line = Some(line);
		self.last = last;
		self.clusters.clear();
		let (mut start, mut end) = (f32::INFINITY, f32::NEG_INFINITY);
		for run in para.lines[line].runs.iter().filter(|r| r.span == 0) {
			start = start.min(run.x);
			end = end.max(run.x + run.width);
			self
				.clusters
				.extend(run.glyphs.iter().map(|g| (g.cluster as usize, g.x)));
		}
		if start > end {
			(start, end) = (0.0, 0.0);
		}
		self
			.clusters
			.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
		self.clusters.dedup_by_key(|c| c.0);
		(self.start, self.end) = (start, end);
	}

	/// Pen x of the character at byte `at`.
	fn x(&self, value: &str, at: usize) -> f32 {
		if at >= self.last || value[at..].starts_with('\n') {
			return self.end;
		}
		match self.clusters.partition_point(|c| c.0 <= at) {
			0 => self.start,
			i => self.clusters[i - 1].1,
		}
	}
}

/// Pushes the text run nodes of edit context `node` showing window `text`
/// (runs `runs` from [`edit_runs`], border box to viewport `m`) to `out` and
/// their ids to `kids`. A run's bounds are its line's reported box (the
/// element's box without one); characters carry lengths and word starts.
pub(super) fn push_edit_runs(
	doc: &Document,
	node: NodeId,
	text: &AccessibleText,
	runs: &[Run],
	m: &Mat4,
	out: &mut Vec<(AkId, Node)>,
	kids: &mut Vec<AkId>,
) {
	let value = text.text.as_str();
	let base = edit_base(text);
	let layout = &doc.node(node).layout;
	let element = gfx::Rect::new(0.0, 0.0, layout.width, layout.height);
	let words = segment::word_starts(value);
	for (index, run) in runs.iter().enumerate() {
		let mut ak = Node::new(Role::TextRun);
		let mut lengths = Vec::new();
		let mut starts = Vec::new();
		let mut at = run.start;
		while at < run.end {
			let next = next_char(value, at).min(run.end);
			lengths.push(u8::try_from(next - at).unwrap_or(u8::MAX));
			if words.binary_search(&at).is_ok() {
				starts.push(u8::try_from(lengths.len() - 1).unwrap_or(u8::MAX));
			}
			at = next;
		}
		let local = run
			.line
			.and_then(|line| text.line_rects.get(line))
			.copied()
			.unwrap_or(element);
		ak.set_bounds(ak_rect(paint::map_rect(m, &local)));
		ak.set_value(&value[run.start..run.end]);
		ak.set_character_lengths(lengths);
		ak.set_word_starts(starts);
		if run.continued {
			ak.set_next_on_line(run_id(node, base + index + 1));
		}
		if index > 0 && runs[index - 1].continued {
			ak.set_previous_on_line(run_id(node, base + index - 1));
		}
		let id = run_id(node, base + index);
		out.push((id, ak));
		kids.push(id);
	}
}

/// Pushes the text run nodes of text field `field` (runs `runs`, border box
/// to viewport `m`) to `out` and their ids to `kids`; `masked` shows every
/// character as a bullet.
pub(super) fn push_runs(
	doc: &Document,
	field: NodeId,
	runs: &[Run],
	m: &Mat4,
	masked: bool,
	out: &mut Vec<(AkId, Node)>,
	kids: &mut Vec<AkId>,
) {
	let n = doc.node(field);
	let value = n.input.value.as_str();
	let para = paragraph(doc, field);
	let origin = n.layout.inline.as_ref().map_or([0.0; 2], |i| i.origin);
	let scroll = if n.tag() == Some(Tag::Textarea) {
		n.scroll
	} else {
		[n.input.scroll_x, 0.0]
	};
	let l = &n.layout;
	let content = gfx::Rect::new(
		l.border[3] + l.padding[3],
		l.border[0] + l.padding[0],
		(l.width - l.border[1] - l.border[3] - l.padding[1] - l.padding[3]).max(0.0),
		(l.height - l.border[0] - l.border[2] - l.padding[0] - l.padding[2]).max(0.0),
	);
	let words = segment::word_starts(value);
	let mut geom = LineGeom::default();
	for (index, run) in runs.iter().enumerate() {
		let mut node = Node::new(Role::TextRun);
		let mut lengths = Vec::new();
		let mut starts = Vec::new();
		let mut xs = Vec::new();
		let mut widths = Vec::new();
		let line = para.zip(run.line);
		if let Some((para, line)) = line
			&& geom.line != Some(line)
		{
			let last = runs[index..]
				.iter()
				.take_while(|r| r.line == Some(line))
				.last()
				.map_or(run.end, |r| r.end);
			geom.load(para, line, last);
		}
		let mut at = run.start;
		while at < run.end {
			let next = next_char(value, at).min(run.end);
			let len = if masked { MASK.len_utf8() } else { next - at };
			lengths.push(u8::try_from(len).unwrap_or(u8::MAX));
			if words.binary_search(&at).is_ok() {
				starts.push(u8::try_from(lengths.len() - 1).unwrap_or(u8::MAX));
			}
			if line.is_some() {
				let x = geom.x(value, at);
				let end = if next < geom.last && !value[next..].starts_with('\n') {
					geom.x(value, next)
				} else {
					geom.end
				};
				xs.push(x);
				widths.push(if value[at..].starts_with('\n') {
					0.0
				} else {
					(end - x).max(0.0)
				});
			}
			at = next;
		}
		let text = if masked {
			std::iter::repeat_n(MASK, lengths.len()).collect()
		} else {
			value[run.start..run.end].to_owned()
		};
		let local = match (para, run.line) {
			(Some(para), Some(line)) => {
				let x0 = xs
					.first()
					.copied()
					.unwrap_or_else(|| geom.x(value, run.start));
				let x1 = xs.last().zip(widths.last()).map_or(x0, |(x, w)| x + w);
				for x in &mut xs {
					*x -= x0;
				}
				node.set_character_positions(std::mem::take(&mut xs));
				node.set_character_widths(widths);
				let l = &para.lines[line];
				gfx::Rect::new(
					origin[0] + x0 - scroll[0],
					origin[1] + l.y - scroll[1],
					x1 - x0,
					l.height,
				)
			},
			_ => content,
		};
		node.set_bounds(ak_rect(paint::map_rect(m, &local)));
		node.set_value(text);
		node.set_character_lengths(lengths);
		node.set_word_starts(starts);
		if run.continued {
			node.set_next_on_line(run_id(field, index + 1));
		}
		if index > 0 && runs[index - 1].continued {
			node.set_previous_on_line(run_id(field, index - 1));
		}
		let id = run_id(field, index);
		out.push((id, node));
		kids.push(id);
	}
}
