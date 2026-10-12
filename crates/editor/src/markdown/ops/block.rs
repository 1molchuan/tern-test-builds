//! Block edits: Enter and Backspace at block edges, list indentation,
//! "Turn into…", slash-menu insertion, moving, duplicating and deleting
//! blocks, task toggles and code block languages.
//!
//! Blocks change by re-prefixing their lines (a list marker, `> `, `#`s)
//! and by moving whole lines; inline content goes through the leaf model so
//! its constructs stay whole. New syntax follows the document's
//! [`Style`](super::Style): its bullet, its line ending, its hard break.

use std::{borrow::Cow, fmt::Write as _};

use stencil_markdown::{BlockKind, BlockSpan, CalloutKind, RunKind};
use stencil_textbuf::{EditKind, Selection, Transaction};

use super::{
	Ctx, LocalEdit, Pending, blank_line, empty_lines, gap_after, gap_before, hollow_at, hollow_stop,
	inline::Kind, is_gap, is_hollow, ix, line_end, line_start, next_line, replace, trimmed,
};

/// What a block can be turned into (block menu, slash menu).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
	/// A paragraph.
	Text,
	/// A heading of this level (1–6).
	Heading(u8),
	/// A bulleted list item.
	Bullet,
	/// A numbered list item.
	Numbered,
	/// A to-do item.
	Todo,
	/// A quote.
	Quote,
	/// A callout.
	Callout(CalloutKind),
	/// A code block in this language (empty: none).
	Code(&'static str),
	/// A display math block.
	Math,
}

/// What the slash menu inserts besides the [`Turn`] kinds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Insert {
	/// A block of a [`Turn`] kind.
	Block(Turn),
	/// A mermaid diagram.
	Mermaid,
	/// A two-column table.
	Table,
	/// A thematic break.
	Divider,
	/// An image at this (relative) path.
	Image(String),
	/// Markdown as given (dropped files' links).
	Raw(String),
}

/// How much ⌫/⌦ removes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
	/// One character (grapheme).
	Char,
	/// To the word's edge (⌥⌫).
	Word,
	/// To the line's edge (⌘⌫).
	Line,
}

/// The document text `edits` produce from `ctx`'s source (tests and
/// validation).
fn tx(
	ctx: &Ctx,
	edits: Vec<LocalEdit>,
	sel: Selection,
	caret: usize,
	kind: EditKind,
) -> Transaction {
	ctx.tx(edits, sel, Selection::caret(caret), kind)
}

/// The line range of block `b`: from its first line's start to after its
/// last line's ending.
pub fn lines(ctx: &Ctx, b: u32) -> std::ops::Range<usize> {
	let span = &ctx.block(b).span;
	line_start(ctx.src, ix(span.start))..next_line(ctx.src, ix(span.end))
}

/// The block a block handle drags: the list item a leaf starts, else its
/// top-level block.
pub fn unit_of(ctx: &Ctx, leaf: u32) -> u32 {
	let mut b = leaf;
	loop {
		let block = ctx.block(b);
		if matches!(block.kind, BlockKind::ListItem { .. }) || block.parent == BlockSpan::ROOT {
			return b;
		}
		b = block.parent;
	}
}

/// The siblings of block `b` (same parent), in order.
pub fn siblings(ctx: &Ctx, b: u32) -> Vec<u32> {
	let parent = ctx.block(b).parent;
	(0..u32::try_from(ctx.map.blocks.len()).expect("blocks fit u32"))
		.filter(|&i| ctx.block(i).parent == parent)
		.collect()
}

/// ⏎: splits the block at the caret.
///
/// A paragraph gets a
/// blank line; a list item continues with the same marker, indentation and
/// task box (numbers increment only in a sequentially numbered list, which
/// stays sequential); an empty item outdents, or at the top level ends the
/// list; at a block's start an empty block opens above; at its end, below.
pub fn split(ctx: &Ctx, sel: Selection) -> Option<Transaction> {
	let a = ctx.local(sel.start())?;
	let b = ctx.local(sel.end())?;
	if is_gap(ctx, a) && a == b {
		// Another empty block below this one.
		let eol = ctx.style.eol;
		return Some(tx(ctx, vec![(a..a, eol.to_owned())], sel, a + eol.len(), EditKind::Insert));
	}
	let Some(leaf) = ctx.leaf_at(a) else {
		// An empty list item or quote has no leaf; an empty line inside one
		// is a stop of its own ([`empty_lines`]).
		if let Some(owner) = hollow_at(ctx, a) {
			return empty_item(ctx, sel, owner);
		}
		return empty_line_split(ctx, sel, a);
	};
	if !matches!(ctx.block(leaf).kind, BlockKind::Paragraph | BlockKind::Heading { .. }) {
		return None;
	}
	if ctx.leaf_at(b) != Some(leaf) {
		return super::delete(ctx, sel);
	}
	let mut m = ctx.model(leaf);
	let (pa, pb) = (m.position(a), m.position(b.min(m.end)));
	let cut = m.cut_range(pa, pb);
	m.pieces.drain(cut.clone());
	let right: Vec<_> = m.pieces.drain(cut.start..).collect();
	let left_empty = !m.pieces.iter().any(|p| p.kind.visible());
	let right_empty = !right.iter().any(|p| p.kind.visible());
	let eol = ctx.style.eol;
	let span = ctx.block(leaf).span.clone();
	if let Some(item) = ctx.item_of(leaf) {
		if left_empty && right_empty {
			return empty_item(ctx, sel, item);
		}
		let BlockKind::ListItem { marker, task } = &ctx.block(item).kind else {
			unreachable!("item_of returns list items");
		};
		let list = ctx.block(item).parent;
		let tight = matches!(ctx.block(list).kind, BlockKind::List { tight: true, .. });
		let indent = ctx.cont_prefix(item);
		let marker_text = ctx.text(ix(marker.start)..ix(marker.end));
		let spacing_end = task
			.as_ref()
			.map_or_else(|| ix(span.start), |t| ix(t.start));
		let spacing = ctx.text(ix(marker.end)..spacing_end);
		let (next_marker, renumber) = next_marker(ctx, list, item, marker_text);
		let task_text = if task.is_some() {
			let t = task.as_ref().expect("checked");
			format!("[ ]{}", ctx.text(ix(t.end)..ix(span.start)))
		} else {
			String::new()
		};
		let mut new = String::new();
		let left_caret = (!left_empty).then_some((m.pieces.len(), 0));
		let _ = left_caret;
		super::inline::write(&m.pieces, &m.links, ctx.src, ctx.map, ctx.style, &[], &mut new);
		let head_len = new.len();
		new.push_str(ctx.text(m.end..ix(span.end)));
		new.push_str(eol);
		if !tight {
			new.push_str(ctx.blank_prefix(item).as_str());
			new.push_str(eol);
		}
		let _ = write!(new, "{indent}{next_marker}{spacing}{task_text}");
		let caret_rel = new.len();
		let cont = ctx.cont_prefix(leaf);
		let right = reprefix(right, &cont);
		super::inline::write(&right, &m.links, ctx.src, ctx.map, ctx.style, &[], &mut new);
		let _ = head_len;
		let mut edits = vec![(m.start..ix(span.end), new)];
		let caret = m.start + caret_rel;
		edits.extend(renumber);
		let edits = minimal(ctx, edits);
		return Some(tx(ctx, edits, sel, caret, EditKind::Insert));
	}
	let top = ctx.block(leaf).parent == BlockSpan::ROOT;
	if top && left_empty && !right_empty {
		// An empty block above; the caret stays with the text.
		let start = line_start(ctx.src, ix(span.start));
		let (edit, _) = gap_before(ctx, start);
		let caret = a + edit.1.len();
		let mut edits = vec![edit];
		if b > a {
			let (del, _) = replace(ctx, sel.range(), "", Pending::default(), false)?;
			edits.extend(del);
		}
		return Some(tx(ctx, edits, sel, caret, EditKind::Insert));
	}
	if top && right_empty {
		// An empty block below.
		let mut edits = Vec::new();
		if b > a {
			let (del, _) = replace(ctx, sel.range(), "", Pending::default(), false)?;
			edits.extend(del);
		}
		// Deleting all of its text turned the paragraph into an empty block
		// (the edit took its line ending): another one goes below it, as ⏎
		// in an empty block adds.
		if let Some((range, text)) = edits.last_mut().filter(|(r, _)| r.end > ix(span.end)) {
			text.insert_str(0, eol);
			let caret = range.start + eol.len();
			return Some(tx(ctx, edits, sel, caret, EditKind::Insert));
		}
		let (edit, gap) = gap_after(ctx, ix(span.end));
		let delta: isize = edits
			.iter()
			.map(|(r, t): &LocalEdit| t.len() as isize - r.len() as isize)
			.sum();
		edits.push(edit);
		let caret = (gap as isize + delta) as usize;
		return Some(tx(ctx, edits, sel, caret, EditKind::Insert));
	}
	// A paragraph (a heading's second half is one) after a blank line.
	let mut new = String::new();
	super::inline::write(&m.pieces, &m.links, ctx.src, ctx.map, ctx.style, &[], &mut new);
	let suffix = ctx.text(m.end..ix(span.end));
	if !suffix.contains(['\n', '\r']) {
		new.push_str(suffix);
	}
	let blank = ctx.blank_prefix(leaf);
	let cont = ctx.cont_prefix(leaf);
	let _ = write!(new, "{eol}{blank}{eol}{cont}");
	let caret_rel = new.len();
	let right = reprefix(right, &cont);
	super::inline::write(&right, &m.links, ctx.src, ctx.map, ctx.style, &[], &mut new);
	if suffix.contains(['\n', '\r']) {
		// A setext heading: its underline stays under the first half.
		let underline = suffix.trim_start_matches(['\n', '\r']);
		new.insert_str(new.find(eol).unwrap_or(new.len()), &format!("{eol}{underline}"));
	}
	let range = m.start..ix(span.end);
	let caret = m.start
		+ caret_rel
		+ if suffix.contains(['\n', '\r']) {
			eol.len() + suffix.trim_start_matches(['\n', '\r']).len()
		} else {
			0
		};
	let edit = trimmed(ctx.src, range, &new);
	Some(tx(ctx, vec![edit], sel, caret, EditKind::Insert))
}

/// Pieces moved to a new line: their line prefixes become `cont`.
fn reprefix<'a>(
	pieces: Vec<super::inline::Piece<'a>>,
	cont: &str,
) -> Vec<super::inline::Piece<'a>> {
	let mut out = Vec::with_capacity(pieces.len());
	let mut line_start = false;
	for p in pieces {
		if line_start {
			line_start = false;
			if !cont.is_empty() {
				out.push(super::inline::Piece::new(
					cont.to_owned(),
					Kind::Glue,
					p.marks,
					super::inline::NONE,
				));
			}
			// The line's old prefix goes; its content stays.
			if p.kind == Kind::Glue {
				continue;
			}
		}
		line_start = matches!(p.kind, Kind::Soft | Kind::Break);
		out.push(p);
	}
	// The new block starts at its first non-space character: splitting just
	// before a space would otherwise start the block with hidden indentation,
	// and four spaces make it an indented code block.
	while let Some(p) = out.first() {
		if p.kind == Kind::Glue || p.kind == Kind::Soft {
			out.remove(0);
			continue;
		}
		if p.kind != Kind::Text {
			break;
		}
		let off = p.text.len() - p.text.trim_start_matches([' ', '\t']).len();
		if off == 0 {
			break;
		}
		let text = match &p.text {
			Cow::Borrowed(s) => Cow::Borrowed(&s[off..]),
			Cow::Owned(s) => Cow::Owned(s[off..].to_owned()),
		};
		if text.is_empty() {
			out.remove(0);
		} else {
			out[0].text = text;
			break;
		}
	}
	out
}

/// Sorts local edits and drops no-ops.
fn minimal(ctx: &Ctx, edits: Vec<LocalEdit>) -> Vec<LocalEdit> {
	let mut out: Vec<LocalEdit> = edits
		.into_iter()
		.map(|(r, t)| trimmed(ctx.src, r, &t))
		.filter(|(r, t)| !(r.is_empty() && t.is_empty()))
		.collect();
	out.sort_by_key(|e| e.0.start);
	out
}

/// The marker a new item after `item` takes, and the renumbering of the
/// items after it when the list is numbered sequentially.
fn next_marker(ctx: &Ctx, list: u32, item: u32, marker: &str) -> (String, Vec<LocalEdit>) {
	let Some((n, delim)) = number(marker) else {
		return (marker.to_owned(), Vec::new());
	};
	let items: Vec<u32> = siblings_of(ctx, list);
	let numbers: Vec<Option<u64>> = items
		.iter()
		.map(|&i| match &ctx.block(i).kind {
			BlockKind::ListItem { marker, .. } => {
				number(ctx.text(ix(marker.start)..ix(marker.end))).map(|x| x.0)
			},
			_ => None,
		})
		.collect();
	let sequential = numbers.len() > 1
		&& numbers
			.windows(2)
			.all(|w| matches!(w, [Some(a), Some(b)] if *b == a + 1));
	if !sequential {
		return (marker.to_owned(), Vec::new());
	}
	let mut edits = Vec::new();
	let at = items.iter().position(|&i| i == item).unwrap_or(0);
	for (k, &i) in items.iter().enumerate().skip(at + 1) {
		if let BlockKind::ListItem { marker, .. } = &ctx.block(i).kind {
			let want = format!("{}{delim}", n + 1 + (k - at) as u64);
			edits.push((ix(marker.start)..ix(marker.end), want));
		}
	}
	(format!("{}{delim}", n + 1), edits)
}

/// The items of list `list`.
fn siblings_of(ctx: &Ctx, list: u32) -> Vec<u32> {
	(list + 1..u32::try_from(ctx.map.blocks.len()).expect("blocks fit u32"))
		.take_while(|&i| ix(ctx.block(i).span.start) <= ix(ctx.block(list).span.end))
		.filter(|&i| ctx.block(i).parent == list)
		.collect()
}

/// An ordered marker's number and delimiter (`12.` → (12, '.')).
fn number(marker: &str) -> Option<(u64, char)> {
	let delim = marker.chars().last().filter(|c| matches!(c, '.' | ')'))?;
	marker[..marker.len() - 1].parse().ok().map(|n| (n, delim))
}

/// ⏎ (or ⌫, ⌦) in an empty list item or quote: outdent a nested item; an
/// item with items after it goes (a blank line there would only loosen the
/// list), the caret on the stop before it; otherwise its line becomes an
/// empty block, ending the list or quote there.
fn empty_item(ctx: &Ctx, sel: Selection, item: u32) -> Option<Transaction> {
	let parent = ctx.block(item).parent;
	let nested = matches!(ctx.block(item).kind, BlockKind::ListItem { .. })
		&& parent != BlockSpan::ROOT
		&& ctx.block(parent).parent != BlockSpan::ROOT
		&& matches!(ctx.block(ctx.block(parent).parent).kind, BlockKind::ListItem { .. });
	if nested {
		return indent(ctx, sel, true);
	}
	let span = &ctx.block(item).span;
	let (ls, le) = (line_start(ctx.src, ix(span.start)), line_end(ctx.src, ix(span.end)));
	if parent != BlockSpan::ROOT && ctx.block(parent).span.end > span.end {
		let caret = super::nav::left(ctx, hollow_stop(ctx, item), Unit::Char).unwrap_or(ls);
		let edit = (ls..next_line(ctx.src, le), String::new());
		return Some(tx(ctx, vec![edit], sel, caret, EditKind::Delete));
	}
	let eol = ctx.style.eol;
	let prev_blank = ls == 0 || blank_line(ctx.src, line_start(ctx.src, ls - 1));
	let next = next_line(ctx.src, le);
	let next_blank = next >= ctx.src.len() || blank_line(ctx.src, next);
	let mut text = String::new();
	if !prev_blank {
		text.push_str(eol);
	}
	let caret = ls + text.len();
	if !next_blank {
		text.push_str(eol);
	}
	Some(tx(ctx, vec![(ls..le, text)], sel, caret, EditKind::Insert))
}

/// The block whose empty line ([`empty_lines`]) holds local `at`: a list
/// item's marker line above the items it holds, or an empty line of a
/// quote, callout or list item.
fn empty_line_at(ctx: &Ctx, at: usize) -> Option<u32> {
	empty_lines(ctx)
		.into_iter()
		.find_map(|(stop, owner)| (stop == at).then_some(owner))
}

/// Whether an empty line's stop ([`empty_lines`]) lies strictly between
/// local `a` and `b`.
fn empty_between(ctx: &Ctx, a: usize, b: usize) -> bool {
	empty_lines(ctx)
		.into_iter()
		.any(|(stop, _)| a < stop && stop < b)
}

/// Whether `line` holds nothing but container syntax (`>` and whitespace).
fn container_only(line: &str) -> bool {
	line
		.trim_matches(|c: char| c == '>' || c == ' ' || c == '\t')
		.is_empty()
}

/// The end (before its line ending) of the last line before local `at`
/// holding content, if any.
fn prev_content_end(ctx: &Ctx, at: usize) -> Option<usize> {
	let mut ls = line_start(ctx.src, at);
	while ls > 0 {
		let prev = line_start(ctx.src, ls - 1);
		let le = line_end(ctx.src, prev);
		if !container_only(&ctx.src[prev..le]) {
			return Some(le);
		}
		ls = prev;
	}
	None
}

/// The start of the first line at or after local `at` holding content, if
/// any.
fn next_content_start(ctx: &Ctx, at: usize) -> Option<usize> {
	let mut ls = at;
	while ls < ctx.src.len() {
		let le = line_end(ctx.src, ls);
		if !container_only(&ctx.src[ls..le]) {
			return Some(ls);
		}
		let next = next_line(ctx.src, ls);
		if next <= ls {
			break;
		}
		ls = next;
	}
	None
}

/// ⏎ on an empty line inside a list item, quote or callout
/// ([`empty_lines`]): the line outdents out of `owner` into the enclosing
/// container.
///
/// The run of container-only lines around it (from the previous content
/// line to the next) becomes blank lines around an empty line at the
/// enclosing level — a top-level gap ([`super::is_gap`]) outside, or an
/// `empty_lines` stop of the enclosing item or quote. A list item's marker
/// line outdents into the previous sibling item (its children go back under
/// it, the empty line indented to that item's content).
fn empty_line_split(ctx: &Ctx, sel: Selection, at: usize) -> Option<Transaction> {
	let owner = empty_line_at(ctx, at)?;
	let ls = line_start(ctx.src, at);
	let eol = ctx.style.eol;
	let prefix = empty_line_outdent(ctx, owner);
	let prev = prev_content_end(ctx, ls).unwrap_or(ls);
	let next = next_content_start(ctx, next_line(ctx.src, at)).unwrap_or(ctx.src.len());
	let text = format!("{eol}{eol}{prefix}{eol}{eol}");
	let caret = prev + 2 * eol.len() + prefix.len();
	Some(tx(ctx, vec![(prev..next, text)], sel, caret, EditKind::Insert))
}

/// The prefix the empty line takes when it outdents out of `owner`: blank
/// at the top level, the enclosing container's prefix inside one, or the
/// content indent of a list item's marker line (which outdents into the
/// previous sibling item).
fn empty_line_outdent(ctx: &Ctx, owner: u32) -> String {
	match ctx.block(owner).kind {
		BlockKind::Quote | BlockKind::Callout => ctx.cont_prefix(owner),
		BlockKind::ListItem { .. } => {
			let first = (owner + 1..u32::try_from(ctx.map.blocks.len()).expect("blocks fit u32"))
				.find(|&k| ctx.block(k).parent == owner);
			first.map_or_else(String::new, |k| ctx.cont_prefix(k))
		},
		_ => String::new(),
	}
}

/// ⌫ on an empty line inside a list item or quote ([`empty_lines`]): the
/// split is undone — from the stop before to the caret goes, leaving the
/// caret there.
fn empty_line_backspace(ctx: &Ctx, sel: Selection, at: usize) -> Option<Transaction> {
	empty_line_at(ctx, at)?;
	let from = super::nav::left(ctx, at, Unit::Char)?;
	Some(tx(ctx, vec![(from..at, String::new())], sel, from, EditKind::Delete))
}

/// ⌦ on an empty line inside a list item or quote ([`empty_lines`]): the
/// line goes, pulling the next line up; the caret lands on the next
/// block's first stop, not inside the prefix it takes.
fn empty_line_delete(ctx: &Ctx, sel: Selection, at: usize) -> Option<Transaction> {
	empty_line_at(ctx, at)?;
	let ls = line_start(ctx.src, at);
	let end = next_line(ctx.src, ls);
	let to = super::nav::right(ctx, at, Unit::Char)?;
	let caret = to.checked_sub(end - ls)?;
	Some(tx(ctx, vec![(ls..end, String::new())], sel, caret, EditKind::Delete))
}

/// Whether a hollow block's stop lies strictly between local `a` and `b`.
fn hollow_between(ctx: &Ctx, a: usize, b: usize) -> bool {
	(0..u32::try_from(ctx.map.blocks.len()).expect("blocks fit u32"))
		.any(|h| is_hollow(ctx, h) && (a + 1..b).contains(&hollow_stop(ctx, h)))
}

/// ⇧⏎: a hard break (the document's style) at the caret. Not in headings
/// or tables, which cannot hold one.
pub fn hard_break(ctx: &Ctx, sel: Selection) -> Option<Transaction> {
	let a = ctx.local(sel.start())?;
	let leaf = ctx.leaf_at(a)?;
	if !matches!(ctx.block(leaf).kind, BlockKind::Paragraph) {
		return None;
	}
	let text = format!("{}{}{}", ctx.style.hard_break, ctx.style.eol, ctx.cont_prefix(leaf));
	let (edits, caret) = replace(ctx, sel.range(), &text, Pending::default(), false)?;
	Some(tx(ctx, edits, sel, caret, EditKind::Insert))
}

/// ⌫ with a collapsed caret (`unit`: how much).
///
/// At a block's start: a
/// heading, list item or quote loses its marker first (it becomes a
/// paragraph); a paragraph joins the text block before it. An empty
/// block goes. `None` where nothing applies (the document's start, or the
/// block before is not text: the editor selects it instead).
pub fn backspace(ctx: &Ctx, sel: Selection, unit: Unit) -> Option<Transaction> {
	if !sel.is_empty() {
		return super::delete(ctx, sel);
	}
	let a = ctx.local(sel.head)?;
	if is_gap(ctx, a) {
		let (range, caret) = if a == 0 {
			(0..next_line(ctx.src, 0), 0)
		} else {
			let prev = ctx
				.leaves()
				.filter(|&l| ix(ctx.block(l).span.end) < a)
				.last();
			let caret = prev.map_or(a - 1, |l| ctx.last_stop(l));
			let prev_end = line_start(ctx.src, a - 1);
			(line_end(ctx.src, prev_end)..a, caret)
		};
		let caret = caret.min(range.start);
		return Some(tx(ctx, vec![(range, String::new())], sel, caret, EditKind::Delete));
	}
	let Some(leaf) = ctx.leaf_at(a) else {
		if let Some(owner) = hollow_at(ctx, a) {
			return empty_item(ctx, sel, owner);
		}
		return empty_line_backspace(ctx, sel, a);
	};
	if a > ctx.first_stop(leaf) {
		let from = super::nav::left(ctx, a, unit)?;
		let (edits, caret) = replace(ctx, ctx.base + from..sel.head, "", Pending::default(), false)?;
		return Some(tx(ctx, edits, sel, caret, EditKind::Delete));
	}
	let span = ctx.block(leaf).span.clone();
	if let BlockKind::Heading { .. } = ctx.block(leaf).kind {
		let m = ctx.model(leaf);
		let mut edits = vec![(ix(span.start)..m.start, String::new())];
		if m.end < ix(span.end) {
			edits.push((m.end..ix(span.end), String::new()));
		}
		return Some(tx(ctx, edits, sel, ix(span.start), EditKind::Delete));
	}
	if let Some(item) = ctx.item_of(leaf) {
		let BlockKind::ListItem { marker, .. } = &ctx.block(item).kind else {
			unreachable!("item_of returns list items");
		};
		let ls = line_start(ctx.src, ix(marker.start));
		let mut edits = Vec::new();
		let prev_blank = ls == 0 || blank_line(ctx.src, line_start(ctx.src, ls - 1));
		let blank = format!("{}{}", ctx.blank_prefix(item), ctx.style.eol);
		if !prev_blank {
			edits.push((ls..ls, blank.clone()));
		}
		edits.push((ix(marker.start)..ix(span.start), String::new()));
		let shift = if prev_blank { 0 } else { blank.len() };
		let caret = ix(marker.start) + shift;
		return Some(tx(ctx, edits, sel, caret, EditKind::Delete));
	}
	let parent = ctx.block(leaf).parent;
	if parent != BlockSpan::ROOT
		&& matches!(ctx.block(parent).kind, BlockKind::Quote | BlockKind::Callout)
		&& parent + 1 == leaf
	{
		return Some(unquote(ctx, sel, parent, leaf));
	}
	let prev = ctx.prev_leaf(leaf)?;
	let from = ctx.last_stop(prev);
	// Not across an empty list item, quote or empty line between them: the
	// editor selects that block instead.
	if !ctx.is_inline(prev)
		|| matches!(ctx.block(prev).kind, BlockKind::Table { .. })
		|| hollow_between(ctx, from, a)
		|| empty_between(ctx, from, a)
	{
		return None;
	}
	let (edits, caret) = replace(ctx, ctx.base + from..sel.head, "", Pending::default(), false)?;
	Some(tx(ctx, edits, sel, caret, EditKind::Delete))
}

/// Takes the first leaf of a quote or callout out of it: its lines lose
/// the innermost `>`, and a callout loses its `[!KIND]` line.
fn unquote(ctx: &Ctx, sel: Selection, quote: u32, leaf: u32) -> Transaction {
	let span = ctx.block(leaf).span.clone();
	let mut edits = Vec::new();
	if ctx.block(quote).kind == BlockKind::Callout {
		let q = line_start(ctx.src, ix(ctx.block(quote).span.start));
		let marker_end = line_start(ctx.src, ix(span.start));
		edits.push((q..marker_end, String::new()));
	}
	let mut at = line_start(ctx.src, ix(span.start));
	let mut caret = ix(span.start);
	let mut removed = edits
		.iter()
		.map(|(r, _): &LocalEdit| r.len())
		.sum::<usize>();
	caret -= removed.min(caret);
	let first_line = at;
	while at <= ix(span.end) && at < ctx.src.len() {
		let line = &ctx.src[at..line_end(ctx.src, at)];
		let lead = line
			.bytes()
			.take_while(|b| matches!(b, b' ' | b'>'))
			.count();
		if let Some(gt) = line[..lead].rfind('>') {
			let n = if line.as_bytes().get(gt + 1) == Some(&b' ') {
				2
			} else {
				1
			};
			if at == first_line {
				caret -= n.min(caret);
			}
			edits.push((at + gt..at + gt + n, String::new()));
			removed += n;
		}
		let next = next_line(ctx.src, at);
		if next == at {
			break;
		}
		at = next;
	}
	let _ = removed;
	tx(ctx, edits, sel, caret, EditKind::Delete)
}

/// ⌦ with a collapsed caret: the next character (word, line end); at a
/// block's end, the next text block joins this one; an empty block after
/// goes.
pub fn delete_forward(ctx: &Ctx, sel: Selection, unit: Unit) -> Option<Transaction> {
	if !sel.is_empty() {
		return super::delete(ctx, sel);
	}
	let a = ctx.local(sel.head)?;
	if is_gap(ctx, a) {
		let next = next_line(ctx.src, a);
		return Some(tx(ctx, vec![(a..next, String::new())], sel, a, EditKind::Delete));
	}
	let Some(leaf) = ctx.leaf_at(a) else {
		if let Some(owner) = hollow_at(ctx, a) {
			return empty_item(ctx, sel, owner);
		}
		return empty_line_delete(ctx, sel, a);
	};
	if a < ctx.last_stop(leaf) {
		let to = super::nav::right(ctx, a, unit)?;
		let (edits, caret) = replace(ctx, sel.head..ctx.base + to, "", Pending::default(), false)?;
		return Some(tx(ctx, edits, sel, caret, EditKind::Delete));
	}
	let end = ix(ctx.block(leaf).span.end);
	let after = next_line(ctx.src, end);
	let next_gap = (after..ctx.src.len()).find(|&g| is_gap(ctx, g) && line_start(ctx.src, g) == g);
	let next = ctx.next_leaf(leaf);
	if let Some(g) = next_gap
		&& next.is_none_or(|n| g < ix(ctx.block(n).span.start))
	{
		let range = line_end(ctx.src, g - 1)..g;
		return Some(tx(ctx, vec![(range, String::new())], sel, a, EditKind::Delete));
	}
	let next = next?;
	let to = ctx.first_stop(next);
	if !ctx.is_inline(next)
		|| matches!(ctx.block(next).kind, BlockKind::Table { .. })
		|| hollow_between(ctx, a, to)
	{
		return None;
	}
	// An empty line between: it goes, never the text after it (which stays
	// under its item or in its quote).
	if let Some(stop) = empty_lines(ctx)
		.into_iter()
		.map(|(s, _)| s)
		.find(|&s| a < s && s < to)
	{
		return Some(tx(ctx, vec![(a..stop, String::new())], sel, a, EditKind::Delete));
	}
	let (edits, caret) = replace(ctx, sel.head..ctx.base + to, "", Pending::default(), false)?;
	Some(tx(ctx, edits, sel, caret, EditKind::Delete))
}

/// Tab (`out` false) / ⇧Tab (`out` true) on the list items the selection
/// touches.
///
/// An item nests under the item before it, or moves out to its
/// parent's level (the items after it become its children, as their
/// indentation now says). `None` outside lists, for a first item (Tab) or
/// a top-level item (⇧Tab).
pub fn indent(ctx: &Ctx, sel: Selection, out: bool) -> Option<Transaction> {
	let (a, b) = (ctx.local(sel.start())?, ctx.local(sel.end())?);
	let items: Vec<u32> = (0..u32::try_from(ctx.map.blocks.len()).expect("blocks fit u32"))
		.filter(|&i| matches!(ctx.block(i).kind, BlockKind::ListItem { .. }))
		.filter(|&i| {
			let s = &ctx.block(i).span;
			let first_line_end = line_end(ctx.src, ix(s.start));
			ix(s.start) <= b && a <= first_line_end.max(ix(s.start))
				|| (ix(s.start) <= a && a <= ix(s.end) && innermost(ctx, i, a))
		})
		.collect();
	// Nested items move with their parent.
	let items: Vec<u32> = items
		.iter()
		.copied()
		.filter(|&i| !items.iter().any(|&o| o != i && contains(ctx, o, i)))
		.collect();
	if items.is_empty() {
		return None;
	}
	let mut edits: Vec<LocalEdit> = Vec::new();
	for &item in &items {
		let BlockKind::ListItem { marker, .. } = &ctx.block(item).kind else {
			continue;
		};
		let icol = ix(marker.start) - line_start(ctx.src, ix(marker.start));
		let lines = lines_of(ctx, item);
		if out {
			let list = ctx.block(item).parent;
			let parent = ctx.block(list).parent;
			if parent == BlockSpan::ROOT {
				return None;
			}
			let BlockKind::ListItem { marker: pm, .. } = &ctx.block(parent).kind else {
				return None;
			};
			let pcol = ix(pm.start) - line_start(ctx.src, ix(pm.start));
			let delta = icol.saturating_sub(pcol);
			for ls in lines {
				let line = &ctx.src[ls..line_end(ctx.src, ls)];
				if line.trim().is_empty() {
					continue;
				}
				let lead = line.bytes().take_while(|&b| b == b' ').count();
				let from = icol.saturating_sub(delta).min(lead);
				let to = icol.min(lead);
				if to > from {
					edits.push((ls + from..ls + to, String::new()));
				}
			}
		} else {
			// An empty item under a text line would read as a setext
			// underline (`a` / `  -`): it nests once it has text.
			let empty = ctx
				.map
				.blocks
				.get(ix(item) + 1)
				.is_none_or(|n| n.parent != item);
			if empty {
				return None;
			}
			let prev = siblings(ctx, item)
				.into_iter()
				.take_while(|&s| s != item)
				.last()?;
			let pcol = content_col(ctx, prev)?;
			let delta = pcol.saturating_sub(icol);
			if delta == 0 {
				return None;
			}
			let pad = " ".repeat(delta);
			for ls in lines {
				let line = &ctx.src[ls..line_end(ctx.src, ls)];
				if line.trim().is_empty() {
					continue;
				}
				let lead = line.bytes().take_while(|&b| b == b' ' || b == b'>').count();
				edits.push((ls + icol.min(lead)..ls + icol.min(lead), pad.clone()));
			}
			// A numbered item starting a new nested list counts from 1.
			let marker_text = ctx.text(ix(marker.start)..ix(marker.end));
			if let Some((_, delim)) = number(marker_text)
				&& !has_child_list(ctx, prev)
			{
				edits.push((ix(marker.start)..ix(marker.end), format!("1{delim}")));
			}
		}
	}
	edits.sort_by_key(|e| e.0.start);
	let edits = minimal(ctx, edits);
	let changes_before = |p: usize| -> isize {
		edits
			.iter()
			.filter(|(r, _)| r.end <= p)
			.map(|(r, t)| t.len() as isize - r.len() as isize)
			.sum()
	};
	let map = |p: usize| (p as isize + changes_before(p)).max(0) as usize;
	let after = Selection::new(map(a), map(b));
	let after = if sel.is_backward() {
		Selection::new(after.head, after.anchor)
	} else {
		after
	};
	Some(ctx.tx(edits, sel, after, EditKind::Replace))
}

/// Whether `item` is the innermost list item containing `at`.
fn innermost(ctx: &Ctx, item: u32, at: usize) -> bool {
	!(item + 1..u32::try_from(ctx.map.blocks.len()).expect("blocks fit u32")).any(|i| {
		matches!(ctx.block(i).kind, BlockKind::ListItem { .. }) && contains(ctx, item, i) && {
			let s = &ctx.block(i).span;
			ix(s.start) <= at && at <= ix(s.end)
		}
	})
}

/// Whether block `outer` contains block `inner`.
fn contains(ctx: &Ctx, outer: u32, inner: u32) -> bool {
	let mut b = ctx.block(inner).parent;
	while b != BlockSpan::ROOT {
		if b == outer {
			return true;
		}
		b = ctx.block(b).parent;
	}
	false
}

/// Whether list item `item` holds a list.
fn has_child_list(ctx: &Ctx, item: u32) -> bool {
	(item + 1..u32::try_from(ctx.map.blocks.len()).expect("blocks fit u32"))
		.take_while(|&i| contains(ctx, item, i))
		.any(|i| ctx.block(i).parent == item && matches!(ctx.block(i).kind, BlockKind::List { .. }))
}

/// The line starts of block `b`.
fn lines_of(ctx: &Ctx, b: u32) -> Vec<usize> {
	let span = &ctx.block(b).span;
	let mut out = Vec::new();
	let mut at = line_start(ctx.src, ix(span.start));
	while at <= ix(span.end) {
		out.push(at);
		let next = next_line(ctx.src, at);
		if next == at || next > ix(span.end) {
			break;
		}
		at = next;
	}
	out
}

/// The column where list item `item`'s content starts.
fn content_col(ctx: &Ctx, item: u32) -> Option<usize> {
	let first = item + 1;
	let start = if (first as usize) < ctx.map.blocks.len() && ctx.block(first).parent == item {
		ix(ctx.block(first).span.start)
	} else {
		let BlockKind::ListItem { marker, .. } = &ctx.block(item).kind else {
			return None;
		};
		ix(marker.end) + 1
	};
	Some(start - line_start(ctx.src, start))
}

/// The heading, list or quote syntax a block of kind `turn` starts with.
fn opener(ctx: &Ctx, turn: Turn) -> String {
	match turn {
		Turn::Heading(n) => format!("{} ", "#".repeat(usize::from(n.clamp(1, 6)))),
		Turn::Bullet => format!("{} ", ctx.style.bullet),
		Turn::Numbered => "1. ".to_owned(),
		Turn::Todo => format!("{} [ ] ", ctx.style.bullet),
		Turn::Quote => "> ".to_owned(),
		Turn::Callout(k) => format!("> [!{}]{}> ", k.class().to_ascii_uppercase(), ctx.style.eol),
		Turn::Text | Turn::Code(_) | Turn::Math => String::new(),
	}
}

/// "Turn into…": the text block at the caret becomes `turn`.
///
/// Its inline content is kept (code and math take its visible text, one line
/// per line). A list item turned into another list kind keeps its place in the
/// list; anything else leaves the list or quote it started.
pub fn turn(ctx: &Ctx, sel: Selection, turn: Turn) -> Option<Transaction> {
	let a = ctx.local(sel.head)?;
	let leaf = ctx.leaf_at(a)?;
	if !matches!(ctx.block(leaf).kind, BlockKind::Paragraph | BlockKind::Heading { .. }) {
		return None;
	}
	let span = ctx.block(leaf).span.clone();
	let m = ctx.model(leaf);
	let eol = ctx.style.eol;
	let list_kind = matches!(turn, Turn::Bullet | Turn::Numbered | Turn::Todo);
	// A list item changing list kind: only its marker and task box.
	if let Some(item) = ctx.item_of(leaf)
		&& list_kind
		&& matches!(ctx.block(leaf).kind, BlockKind::Paragraph)
	{
		let BlockKind::ListItem { marker, task } = &ctx.block(item).kind else {
			unreachable!("item_of returns list items");
		};
		let new_marker = match turn {
			Turn::Numbered => number(ctx.text(ix(marker.start)..ix(marker.end)))
				.map_or_else(|| "1.".to_owned(), |(n, d)| format!("{n}{d}")),
			_ => ctx.style.bullet.to_owned(),
		};
		let mut edits = vec![(ix(marker.start)..ix(marker.end), new_marker)];
		match (turn, task) {
			(Turn::Todo, None) => edits.push((ix(span.start)..ix(span.start), "[ ] ".to_owned())),
			(Turn::Bullet | Turn::Numbered, Some(t)) => {
				edits.push((ix(t.start)..ix(span.start), String::new()));
			},
			_ => {},
		}
		let edits = minimal(ctx, edits);
		let caret = map_through(&edits, a);
		return Some(tx(ctx, edits, sel, caret, EditKind::Replace));
	}
	// The block leaves its own list item or quote.
	let (from, keep) = if let Some(item) = ctx.item_of(leaf) {
		(line_start(ctx.src, ix(ctx.block(item).span.start)), ctx.cont_prefix(item))
	} else {
		let parent = ctx.block(leaf).parent;
		if parent != BlockSpan::ROOT
			&& matches!(ctx.block(parent).kind, BlockKind::Quote | BlockKind::Callout)
			&& turn != Turn::Quote
		{
			let q = ctx.block(parent).span.start;
			(line_start(ctx.src, ix(q)), ctx.cont_prefix(parent))
		} else {
			(line_start(ctx.src, ix(span.start)), ctx.cont_prefix(leaf))
		}
	};
	let first_line = line_start(ctx.src, ix(span.start));
	let replace_from = from.max(first_line);
	let mut new = String::new();
	let caret_rel;
	match turn {
		Turn::Code(_) | Turn::Math => {
			let text = code_text(&m);
			let (open, close) = if let Turn::Code(lang) = turn {
				let fence = "`".repeat(longest_fence(&text).max(2) + 1);
				(format!("{fence}{lang}"), fence)
			} else {
				("$$".to_owned(), "$$".to_owned())
			};
			let _ = write!(new, "{keep}{open}{eol}");
			caret_rel = new.len();
			for (k, line) in text.split('\n').enumerate() {
				if k > 0 {
					new.push_str(eol);
				}
				let _ = write!(new, "{keep}{line}");
			}
			let _ = write!(new, "{eol}{keep}{close}");
		},
		_ => {
			let head = opener(ctx, turn);
			let cont = if turn == Turn::Quote || matches!(turn, Turn::Callout(_)) {
				format!("{keep}> ")
			} else if list_kind {
				format!("{keep}{}", " ".repeat(head.chars().count()))
			} else {
				keep.clone()
			};
			let head = head.replace(eol, &format!("{eol}{keep}"));
			let _ = write!(new, "{keep}{head}");
			caret_rel = new.len();
			let mut pieces = reprefix(m.pieces.clone(), &cont);
			if matches!(turn, Turn::Heading(_)) {
				// Headings are one line.
				pieces.retain(|p| p.kind != Kind::Glue);
				for p in &mut pieces {
					if matches!(p.kind, Kind::Soft | Kind::Break) {
						p.text = " ".into();
						p.kind = Kind::Text;
					}
				}
			}
			super::inline::write(&pieces, &m.links, ctx.src, ctx.map, ctx.style, &[], &mut new);
		},
	}
	// A block leaving a list or quote needs blank lines around it, or the
	// lines next to it would continue it.
	let end_line = line_end(ctx.src, ix(span.end));
	let prev_blank = replace_from == 0 || blank_line(ctx.src, line_start(ctx.src, replace_from - 1));
	let pre = if prev_blank {
		String::new()
	} else {
		format!("{}{eol}", keep.trim_end())
	};
	let next = next_line(ctx.src, end_line);
	if next < ctx.src.len() && !blank_line(ctx.src, next) {
		let _ = write!(new, "{eol}{}", keep.trim_end());
	}
	new.insert_str(0, &pre);
	let replaced = replace_from..end_line;
	let caret = replaced.start + pre.len() + caret_rel;
	let edit = trimmed(ctx.src, replaced, &new);
	Some(tx(ctx, vec![edit], sel, caret, EditKind::Replace))
}

/// Where local offset `p` goes through ascending `edits`.
fn map_through(edits: &[LocalEdit], p: usize) -> usize {
	let mut delta: isize = 0;
	for (r, t) in edits {
		if r.end <= p {
			delta += t.len() as isize - r.len() as isize;
		}
	}
	(p as isize + delta).max(0) as usize
}

/// A leaf's visible text for a code or math block: breaks become line
/// endings, units their visible text, atoms their source.
fn code_text(m: &super::inline::Inline) -> String {
	let mut out = String::new();
	for p in &m.pieces {
		match p.kind {
			Kind::Text | Kind::Atom => out.push_str(&p.text),
			Kind::Unit => out.push_str(&p.shown),
			Kind::Soft | Kind::Break => out.push('\n'),
			Kind::Glue => {},
		}
	}
	out
}

/// The longest run of backticks in `text` (a fence must be longer).
fn longest_fence(text: &str) -> usize {
	let (mut best, mut run) = (0, 0);
	for b in text.bytes() {
		run = if b == b'`' { run + 1 } else { 0 };
		best = best.max(run);
	}
	best
}

/// The canonical Markdown of a new block (slash menu), and the caret's
/// offset in it.
fn new_block(ctx: &Ctx, what: &Insert) -> (String, usize) {
	let eol = ctx.style.eol;
	match what {
		Insert::Block(Turn::Code(lang)) => {
			let t = format!("```{lang}{eol}{eol}```");
			(t, 3 + lang.len() + eol.len())
		},
		Insert::Block(Turn::Math) => (format!("$${eol}{eol}$$"), 2 + eol.len()),
		Insert::Block(turn) => {
			let t = opener(ctx, *turn);
			let n = t.len();
			(t, n)
		},
		Insert::Mermaid => {
			let t = format!("```mermaid{eol}graph TD{eol}  A --> B{eol}```");
			(t, 10 + eol.len())
		},
		Insert::Table => {
			let t = format!("| Column 1 | Column 2 |{eol}| --- | --- |{eol}|  |  |");
			(t, 2)
		},
		Insert::Divider => ("---".to_owned(), 3),
		Insert::Image(path) => {
			let t = format!("![]({})", super::destination_of(path));
			// An empty path waits to be typed; a real one gets alt text.
			let caret = if path.is_empty() { t.len() - 1 } else { 2 };
			(t, caret)
		},
		Insert::Raw(text) => (text.clone(), text.len()),
	}
}

/// The slash menu's choice: `query` goes and the block becomes `what`.
///
/// `query` is the document range of the typed `/…`,
/// possibly empty for the `+` handle. The block becomes `what`
/// when nothing else is left in it, else `what` is inserted after it as a
/// new block. A divider leaves the caret in an empty block after it.
pub fn insert_block(
	ctx: &Ctx,
	sel: Selection,
	query: std::ops::Range<usize>,
	what: &Insert,
) -> Option<Transaction> {
	let q = ctx.local(query.start)?..ctx.local(query.end)?;
	let at = q.start;
	let eol = ctx.style.eol;
	let (mut text, mut caret_rel) = new_block(ctx, what);
	if *what == Insert::Divider {
		let _ = write!(text, "{eol}{eol}");
		caret_rel = text.len();
		text.push_str(eol);
	}
	let (range, empty_after) = if is_gap(ctx, at)
		|| (q.is_empty() && is_gap(ctx, line_start(ctx.src, at)))
	{
		let g = line_start(ctx.src, at);
		(g..line_end(ctx.src, g), true)
	} else {
		let leaf = ctx.leaf_at(at)?;
		let span = ctx.block(leaf).span.clone();
		// Does the block hold anything besides the query?
		let mut m = ctx.model(leaf);
		let cut = m.cut_range(m.position(q.start), m.position(q.end));
		m.pieces.drain(cut);
		let empty = m.is_empty();
		if empty && ctx.block(leaf).parent == BlockSpan::ROOT {
			(line_start(ctx.src, ix(span.start))..ix(span.end), true)
		} else {
			// Remove the query (and the space before it at the block's
			// end), then add the block after this one.
			let unit = unit_of(ctx, leaf);
			let top = ctx.top(unit);
			let end = ix(ctx.block(top).span.end);
			let mut query = query;
			if q.end >= ctx.last_stop(leaf) && q.start > 0 && ctx.src.as_bytes()[q.start - 1] == b' ' {
				query.start -= 1;
			}
			let (mut edits, _) = replace(ctx, query, "", Pending::default(), false)?;
			let (gap, gap_at) = gap_after(ctx, end);
			edits.push((gap.0.clone(), String::new()));
			// The new block goes where the gap would be.
			let lead = &gap.1[..gap_at - end];
			let mut ins = format!("{lead}{text}");
			let tail_eols = gap.1.len() - (gap_at - end);
			if tail_eols > 0 {
				ins.push_str(&gap.1[gap_at - end..]);
			}
			let caret_local = end + lead.len() + caret_rel;
			let delta: isize = edits
				.iter()
				.map(|(r, t)| t.len() as isize - r.len() as isize)
				.sum();
			edits.pop();
			edits.push((end..end, ins));
			let edits = minimal(ctx, edits);
			let caret = (caret_local as isize + delta) as usize;
			return Some(tx(ctx, edits, sel, caret, EditKind::Replace));
		}
	};
	let caret = range.start + caret_rel;
	let _ = empty_after;
	Some(tx(ctx, vec![(range, text)], sel, caret, EditKind::Replace))
}

/// Toggles list item `item`'s task box (`[ ]` ↔ `[x]`): one byte.
pub fn toggle_task(ctx: &Ctx, sel: Selection, item: u32) -> Option<Transaction> {
	let BlockKind::ListItem { task: Some(t), .. } = &ctx.block(item).kind else {
		return None;
	};
	let mid = ix(t.start) + 1;
	let now = ctx.src.as_bytes()[mid];
	let new = if now == b' ' { "x" } else { " " };
	let head = sel.head.saturating_sub(ctx.base).min(ctx.src.len());
	let anchor = sel.anchor.saturating_sub(ctx.base).min(ctx.src.len());
	Some(ctx.tx(
		vec![(mid..mid + 1, new.to_owned())],
		sel,
		Selection::new(anchor, head),
		EditKind::Replace,
	))
}

/// Sets code block `code`'s info string (the language chip).
pub fn set_info(ctx: &Ctx, sel: Selection, code: u32, info: &str) -> Option<Transaction> {
	let BlockKind::Code { info: range, open, .. } = &ctx.block(code).kind else {
		return None;
	};
	if open.is_empty()
		|| !ctx
			.text(ix(open.start)..ix(open.end))
			.starts_with(['`', '~'])
	{
		return None;
	}
	let range = ix(range.start)..ix(range.end);
	let old_len = range.len();
	let map = |p: usize| {
		let l = p.saturating_sub(ctx.base);
		if l >= range.end {
			l + info.len() - old_len
		} else {
			l
		}
	};
	let after = Selection::new(map(sel.anchor), map(sel.head));
	Some(ctx.tx(vec![(range, info.to_owned())], sel, after, EditKind::Replace))
}

/// Moves `unit` (a top-level block or a list item) past its neighboring sibling
/// (⌥↑ / ⌥↓).
///
/// The moved bytes are the block's lines
/// verbatim; separators stay where they were, and a numbered list keeps
/// its numbers in place.
pub fn move_by(ctx: &Ctx, sel: Selection, unit: u32, down: bool) -> Option<Transaction> {
	let sibs = siblings(ctx, unit);
	let k = sibs.iter().position(|&s| s == unit)?;
	let other = if down {
		*sibs.get(k + 1)?
	} else {
		*sibs.get(k.checked_sub(1)?)?
	};
	let (first, second) = if down { (unit, other) } else { (other, unit) };
	swap(ctx, sel, first, second, unit)
}

/// Swaps adjacent siblings `first` and `second`; the selection follows
/// `moved`.
fn swap(ctx: &Ctx, sel: Selection, first: u32, second: u32, moved: u32) -> Option<Transaction> {
	let (s1, s2) = (ctx.block(first).span.clone(), ctx.block(second).span.clone());
	let (l1, l2) = (line_start(ctx.src, ix(s1.start)), line_start(ctx.src, ix(s2.start)));
	let (e1, e2) = (ix(s1.end), ix(s2.end));
	let mut t1 = ctx.text(l1..e1).to_owned();
	let mut t2 = ctx.text(l2..e2).to_owned();
	// Keep ordered numbers where they are.
	if let (BlockKind::ListItem { marker: m1, .. }, BlockKind::ListItem { marker: m2, .. }) =
		(&ctx.block(first).kind, &ctx.block(second).kind)
	{
		let (n1, n2) = (ctx.text(ix(m1.start)..ix(m1.end)), ctx.text(ix(m2.start)..ix(m2.end)));
		if number(n1).is_some() && number(n2).is_some() {
			let (o1, o2) = (ix(m1.start) - l1, ix(m2.start) - l2);
			t1.replace_range(o1..o1 + n1.len(), n2);
			t2.replace_range(o2..o2 + n2.len(), n1);
		}
	}
	let between = ctx.text(e1..l2);
	let new = format!("{t2}{between}{t1}");
	let head = ctx.local(sel.head)?;
	let anchor = ctx.local(sel.anchor)?;
	let shift = |p: usize| -> usize {
		if moved == first && (l1..=e1).contains(&p) {
			// Moved down: it now starts after t2 and the separator.
			p - l1 + l1 + t2.len() + between.len()
		} else if moved == second && (l2..=e2).contains(&p) {
			p - l2 + l1
		} else {
			p
		}
	};
	let after = Selection::new(shift(anchor), shift(head));
	Some(ctx.tx(vec![(l1..e2, new)], sel, after, EditKind::Replace))
}

/// Moves `unit` so it lands before sibling-level position `to`: a block handle
/// drop.
///
/// `to` is the local line start of the block it goes before, or the region's
/// end. Top-level blocks move among top-level positions, list
/// items among their list's items. Seams are normalized at the two cut
/// points only: one blank line between top-level blocks.
pub fn move_to(ctx: &Ctx, sel: Selection, unit: u32, to: usize) -> Option<Transaction> {
	let span = ctx.block(unit).span.clone();
	let (ls, le) = (line_start(ctx.src, ix(span.start)), ix(span.end));
	if (ls..=next_line(ctx.src, le)).contains(&to) {
		return None;
	}
	let eol = ctx.style.eol;
	let item = matches!(ctx.block(unit).kind, BlockKind::ListItem { .. });
	let list = ctx.block(unit).parent;
	let loose = item && matches!(ctx.block(list).kind, BlockKind::List { tight: false, .. });
	let body = ctx.text(ls..le);
	// What goes: the block's lines and the blank lines after it (before it
	// when it is the last thing).
	let mut cut_end = next_line(ctx.src, le);
	while cut_end < ctx.src.len() && blank_line(ctx.src, cut_end) && !item {
		cut_end = next_line(ctx.src, cut_end);
	}
	let mut cut_start = ls;
	if cut_end >= ctx.src.len() && !item {
		while cut_start > 0 && blank_line(ctx.src, line_start(ctx.src, cut_start - 1)) {
			cut_start = line_start(ctx.src, cut_start - 1);
		}
		if cut_start > 0 {
			// Keep the line ending that ends the text before.
			cut_start = line_end(ctx.src, line_start(ctx.src, cut_start - 1));
		}
		cut_end = ctx.src.len();
	}
	let sep = if item {
		if loose {
			format!("{}{eol}", ctx.blank_prefix(unit))
		} else {
			String::new()
		}
	} else {
		eol.to_owned()
	};
	let (ins, caret_at) = if to >= ctx.src.len() {
		let ends = ctx.src.ends_with(['\n', '\r']);
		let lead = if ends { sep } else { format!("{eol}{sep}") };
		let trail = if ends { eol } else { "" };
		(format!("{lead}{body}{trail}"), lead.len())
	} else {
		(format!("{body}{eol}{sep}"), 0)
	};
	let head = ctx.local(sel.head)?;
	let rel = head.saturating_sub(ls).min(body.len());
	let mut edits = vec![(cut_start..cut_end, String::new()), (to..to, ins)];
	edits.sort_by_key(|e| e.0.start);
	let removed = cut_end - cut_start;
	let dest = if to > cut_start { to - removed } else { to };
	let caret = dest + caret_at + rel;
	Some(tx(ctx, edits, sel, caret, EditKind::Replace))
}

/// Duplicates `unit` below itself (⌘D in block selection).
pub fn duplicate(ctx: &Ctx, sel: Selection, unit: u32) -> Option<Transaction> {
	let span = ctx.block(unit).span.clone();
	let (ls, le) = (line_start(ctx.src, ix(span.start)), ix(span.end));
	let eol = ctx.style.eol;
	let item = matches!(ctx.block(unit).kind, BlockKind::ListItem { .. });
	let sep = if item {
		String::new()
	} else {
		format!("{eol}{}", ctx.blank_prefix(unit))
	};
	let body = ctx.text(ls..le);
	let ins = format!("{eol}{sep}{body}");
	let head = ctx.local(sel.head)?;
	let caret = le + eol.len() + sep.len() + head.saturating_sub(ls).min(body.len());
	Some(tx(ctx, vec![(le..le, ins)], sel, caret, EditKind::Replace))
}

/// Deletes `units` (block selection ⌫): their lines and the blank lines
/// after each (before it when it is the last thing).
pub fn delete_blocks(ctx: &Ctx, sel: Selection, units: &[u32]) -> Option<Transaction> {
	let mut ranges: Vec<std::ops::Range<usize>> = units
		.iter()
		.map(|&u| {
			let span = ctx.block(u).span.clone();
			let item = matches!(ctx.block(u).kind, BlockKind::ListItem { .. });
			let mut s = line_start(ctx.src, ix(span.start));
			let mut e = next_line(ctx.src, ix(span.end));
			while !item && e < ctx.src.len() && blank_line(ctx.src, e) {
				e = next_line(ctx.src, e);
			}
			if e >= ctx.src.len() && !item {
				while s > 0 && blank_line(ctx.src, line_start(ctx.src, s - 1)) {
					s = line_start(ctx.src, s - 1);
				}
				if s > 0 {
					// Keep the line ending that ends the text before.
					s = line_end(ctx.src, line_start(ctx.src, s - 1));
					e = ctx.src.len();
				}
			}
			s..e
		})
		.collect();
	ranges.sort_by_key(|r| r.start);
	let mut merged: Vec<std::ops::Range<usize>> = Vec::new();
	for r in ranges {
		match merged.last_mut() {
			Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
			_ => merged.push(r),
		}
	}
	let caret = merged.first()?.start;
	let edits = merged.into_iter().map(|r| (r, String::new())).collect();
	Some(tx(ctx, edits, sel, caret, EditKind::Delete))
}

/// Whether the run at local `at` is a block atom's (math, mermaid, HTML
/// block, rule): one caret stop, edited through its popover.
pub fn is_block_atom(ctx: &Ctx, leaf: u32) -> bool {
	matches!(
		ctx.block(leaf).kind,
		BlockKind::Math | BlockKind::Mermaid | BlockKind::Html | BlockKind::Rule
	) || ctx.map.runs[ix(ctx.block(leaf).runs.start)..ix(ctx.block(leaf).runs.end)]
		.iter()
		.all(|r| matches!(r.kind, RunKind::Marker | RunKind::Atom(_)))
		&& !ctx.is_inline(leaf)
}
