//! `markdown::ops` on before/after sources, and properties over the oracle
//! fixtures: random edits change no byte outside the edited block and its
//! seams, and the result re-parses to the intended structure.
//!
//! Sources mark the selection inline: `‸` a caret, `«` … `»` a selection
//! (anchor at `«`).

use std::{fs, path::PathBuf};

use stencil_markdown::{Definitions, Marks, SourceMap, parse_mapped};
use stencil_textbuf::{Selection, Transaction};

use super::{
	Ctx, Pending, Style,
	block::{self, Insert, Turn, Unit},
	inline::{Inline, Kind},
	table,
};

/// Parses `src`.
fn map(src: &str) -> SourceMap {
	parse_mapped(src, &super::PARSE, &Definitions::default()).1
}

/// A marked-up source's text and selection.
fn marked(s: &str) -> (String, Selection) {
	let mut text = String::new();
	let (mut anchor, mut head) = (None, None);
	for c in s.chars() {
		match c {
			'‸' => {
				anchor = Some(text.len());
				head = Some(text.len());
			},
			'«' => anchor = Some(text.len()),
			'»' => head = Some(text.len()),
			c => text.push(c),
		}
	}
	let anchor = anchor.expect("a caret or selection");
	(text, Selection::new(anchor, head.unwrap_or(anchor)))
}

/// `text` with `sel` marked up.
fn mark(text: &str, sel: Selection) -> String {
	let mut out = text.to_owned();
	if sel.is_empty() {
		out.insert(sel.head, '‸');
	} else {
		let (a, b) = (sel.start(), sel.end());
		let (first, second) = if sel.is_backward() {
			('»', '«')
		} else {
			('«', '»')
		};
		out.insert(b, second);
		out.insert(a, first);
	}
	out
}

/// Applies `op` to the marked-up `before`; the result marked up.
fn run(before: &str, op: impl Fn(&Ctx, Selection) -> Option<Transaction>) -> String {
	let (text, sel) = marked(before);
	let m = map(&text);
	let style = Style::default();
	let ctx = Ctx::whole(&text, &m, &style);
	let tx = op(&ctx, sel).unwrap_or_else(|| panic!("op applies to {before:?}"));
	let mut out = text.clone();
	tx.changes.apply_to_string(&mut out);
	mark(&out, tx.after.primary())
}

/// Types `s`.
fn typing(s: &'static str) -> impl Fn(&Ctx, Selection) -> Option<Transaction> {
	move |ctx, sel| super::insert(ctx, sel, s, Pending::default())
}

#[test]
fn typing_inherits_the_run_on_the_left() {
	assert_eq!(run("a‸b", typing("x")), "ax‸b");
	assert_eq!(run("**b‸** c", typing("x")), "**bx‸** c");
	assert_eq!(run("a ‸**b**", typing("x")), "a x‸**b**");
	// Never extends a link at its end.
	assert_eq!(run("[l‸](u) c", typing("x")), "[l](u)x‸ c");
	assert_eq!(run("**[l‸](u)**", typing("x")), "**[l](u)x‸**");
}

#[test]
fn whitespace_at_a_constructs_edge_goes_outside_it() {
	assert_eq!(run("**bold‸**", typing(" ")), "**bold** ‸");
	// The next character continues the construct over the space.
	let out = run("**bold** ‸", |ctx, sel| {
		super::insert(ctx, sel, "x", Pending { on: Marks::STRONG, off: Marks::NONE })
	});
	assert_eq!(out, "**bold x‸**");
}

#[test]
fn pending_marks_wrap_typed_text() {
	let on =
		|m| move |ctx: &Ctx, sel| super::insert(ctx, sel, "x", Pending { on: m, off: Marks::NONE });
	assert_eq!(run("a ‸b", on(Marks::STRONG)), "a **x‸**b");
	assert_eq!(run("a ‸b", on(Marks::EM)), "a *x‸*b");
	let off = |ctx: &Ctx, sel| {
		super::insert(ctx, sel, "x", Pending { on: Marks::NONE, off: Marks::STRONG })
	};
	assert_eq!(run("**ab‸cd**", off), "**ab**x‸**cd**");
}

#[test]
fn deleting_keeps_constructs_whole_and_drops_emptied_ones() {
	let del = |ctx: &Ctx, sel| super::delete(ctx, sel);
	assert_eq!(run("a «**b**» c", del), "a ‸ c");
	assert_eq!(run("a **«b»c** d", del), "a ‸**c** d");
	assert_eq!(run("a «b **c»d** e", del), "a ‸**d** e");
	assert_eq!(run("*a «b* c» d", del), "*a* ‸ d");
	assert_eq!(run("x «`code`» y", del), "x ‸ y");
}

#[test]
fn deleting_across_blocks_joins_them() {
	let del = |ctx: &Ctx, sel| super::delete(ctx, sel);
	assert_eq!(run("# Ti«tle\n\npa»ra", del), "# Ti‸ra");
	assert_eq!(run("> a«b\n\nc»d", del), "> a‸d");
	assert_eq!(run("one «**two**\n\n**th»ree**", del), "one ‸**ree**");
}

#[test]
fn replacing_everything_from_a_raw_block_takes_the_trailing_lines_once() {
	// ⌘A over a document starting with front matter or raw HTML (blocks
	// without inline content), then typing: the join removes the last
	// block with its line ending, where the range's trailing lines start
	// (the two edits overlapped).
	assert_eq!(run("«---\ntitle: x\n---\n\nPara\n»", typing("x")), "x‸");
	assert_eq!(run("«<details>\n\nShown.\n\n</details>\n\nPara\n\n»", typing("x")), "x‸");
	let del = |ctx: &Ctx, sel| super::delete(ctx, sel);
	assert_eq!(run("«---\ntitle: x\n---\n\nPara\n»", del), "‸");
	// From empty lines into a paragraph: emptying it took the empty lines
	// the typed text replaces.
	assert_eq!(run("«\n\n| a | b |»", typing("&amp;")), "&amp;‸");
}

#[test]
fn enter_over_all_of_a_paragraph_opens_a_block_below_the_emptied_one() {
	// As deleting the text, then ⏎ in the empty block it leaves (`‸\n\n`
	// becomes `\n‸\n\n`). The deletion takes the paragraph's line ending,
	// where the block below used to go: the two edits overlapped.
	let split = |ctx: &Ctx, sel| block::split(ctx, sel);
	assert_eq!(run("«👩🏽\u{200d}💻»\n\n", split), "\n‸\n");
	assert_eq!(run("«x»\n\n", split), "\n‸\n");
}

#[test]
fn toggling_marks_wraps_and_unwraps_exactly() {
	let t = |m| move |ctx: &Ctx, sel| super::toggle(ctx, sel, m);
	// The selection keeps the same visible text; its ends sit inside the
	// constructs (left affinity), where typing would continue them.
	assert_eq!(run("a «bc» d", t(Marks::STRONG)), "a «**bc»** d");
	assert_eq!(run("**a«b»c**", t(Marks::STRONG)), "**a**«b»**c**");
	// Unwrapping mid-word: `__` cannot close there, so the block writes `**`.
	assert_eq!(run("__a«b»c__", t(Marks::STRONG)), "**a**«b»**c**");
	assert_eq!(run("__a__ «b» __c__", t(Marks::STRONG)), "__a__ «**b»** __c__");
	assert_eq!(run("«**abc**»", t(Marks::STRONG)), "«abc»");
	assert_eq!(run("«a **b**»", t(Marks::STRONG)), "«**a b»**");
	// `***` would be one run: the new emphasis takes `_` there.
	assert_eq!(run("«a **b**»", t(Marks::EM)), "«_a **b»**_");
	// Over "a b" (not all strong) strong applies to all; over "a" it goes.
	assert_eq!(run("«***a** b*»", t(Marks::STRONG)), "«***a b»***");
	assert_eq!(run("***«a»** b*", t(Marks::STRONG)), "«*a» b*");
	assert_eq!(run("«a *b*»", t(Marks::CODE)), "«`a b»`");
	assert_eq!(run("«`a*b`»", t(Marks::CODE)), "«a\\*b»");
	// `_` cannot mark part of a word; the document's style gives way.
	let text = "foo«bar»";
	let (src, sel) = marked(text);
	let m = map(&src);
	let style = Style { em: "_", ..Style::default() };
	let ctx = Ctx::whole(&src, &m, &style);
	let tx = super::toggle(&ctx, sel, Marks::EM).expect("toggles");
	let mut out = src.clone();
	tx.changes.apply_to_string(&mut out);
	assert_eq!(out, "foo*bar*");
}

#[test]
fn links_wrap_and_unwrap() {
	assert_eq!(
		run("«ab» c", |ctx, sel| super::link(ctx, sel, "https://x.y")),
		"«[ab»](https://x.y) c"
	);
	assert_eq!(run("[a‸b](old) c", |ctx, sel| super::link(ctx, sel, "new")), "[a‸b](new) c");
	assert_eq!(
		run("x [a‸b](u \"t\")", |ctx, sel| super::link(ctx, sel, "v w")),
		"x [a‸b](<v w> \"t\")"
	);
	assert_eq!(run("x [a‸b](u) y", super::unlink), "x a‸b y");
}

#[test]
fn enter_splits_blocks_by_kind() {
	let split = |ctx: &Ctx, sel| block::split(ctx, sel);
	assert_eq!(run("ab‸cd", split), "ab\n\n‸cd");
	assert_eq!(run("**ab‸cd**", split), "**ab**\n\n‸**cd**");
	assert_eq!(run("# He‸ad", split), "# He\n\n‸ad");
	assert_eq!(run("> ab‸cd", split), "> ab\n>\n> ‸cd");
	assert_eq!(run("- ab‸cd", split), "- ab\n- ‸cd");
	assert_eq!(run("- [x] a‸", split), "- [x] a\n- [ ] ‸");
	assert_eq!(run("1. a‸\n2. b", split), "1. a\n2. ‸\n3. b");
	assert_eq!(run("1. a‸\n1. b", split), "1. a\n1. ‸\n1. b");
	assert_eq!(run("- a\n\n- b‸", split), "- a\n\n- b\n\n- ‸");
	// An empty item ends the list; a nested one outdents.
	assert_eq!(run("- a\n- ‸", split), "- a\n\n‸");
	assert_eq!(run("- a\n  - b\n  - ‸", split), "- a\n  - b\n- ‸");
	// Edges open an empty block (a gap) above or below.
	assert_eq!(run("a‸\n\nb", split), "a\n\n‸\n\nb");
	assert_eq!(run("a‸", split), "a\n\n‸\n");
	assert_eq!(run("# H‸\ntext", split), "# H\n\n‸\n\ntext");
	assert_eq!(run("x\n\n‸ab", split), "x\n\n\n\n‸ab");
}

#[test]
fn gaps_are_empty_blocks() {
	let (src, _) = marked("a\n\n‸\n\nb");
	let m = map(&src);
	let style = Style::default();
	let ctx = Ctx::whole(&src, &m, &style);
	assert_eq!(super::gaps(&ctx), vec![3]);
	let (src, _) = marked("a\n\n\nb‸");
	let m = map(&src);
	let ctx = Ctx::whole(&src, &m, &style);
	assert!(super::gaps(&ctx).is_empty(), "two blank lines are one separator");
	let m = map("");
	let ctx = Ctx::whole("", &m, &style);
	assert_eq!(super::gaps(&ctx), vec![0]);
	// Typing in a gap starts a paragraph.
	assert_eq!(run("a\n\n‸\n\nb", typing("x")), "a\n\nx‸\n\nb");
}

#[test]
fn backspace_at_a_block_start_follows_notion() {
	let bs = |ctx: &Ctx, sel| block::backspace(ctx, sel, Unit::Char);
	assert_eq!(run("# ‸Head", bs), "‸Head");
	assert_eq!(run("- a\n- ‸b", bs), "- a\n\n‸b");
	assert_eq!(run("> ‸a\n> b", bs), "‸a\nb");
	assert_eq!(run("> [!NOTE]\n> ‸a", bs), "‸a");
	assert_eq!(run("a\n\n‸b", bs), "a‸b");
	assert_eq!(run("**a**\n\n‸*b*", bs), "**a‸***b*");
	assert_eq!(run("a\n\n‸\n\nb", bs), "a‸\n\n\nb");
	assert_eq!(run("ab‸c", bs), "a‸c");
	assert_eq!(run("a**b**‸c", bs), "a‸c");
	assert_eq!(run("a \\*‸c", bs), "a ‸c");
	assert_eq!(run("a &amp;‸c", bs), "a ‸c");
	assert_eq!(run("one two‸", |ctx, sel| block::backspace(ctx, sel, Unit::Word)), "one ‸");
	let text = "```\ncode\n```\n\n‸b";
	let (src, sel) = marked(text);
	let m = map(&src);
	let style = Style::default();
	assert!(
		block::backspace(&Ctx::whole(&src, &m, &style), sel, Unit::Char).is_none(),
		"the editor selects the code block"
	);
}

#[test]
fn delete_forward_joins_the_next_block() {
	let del = |ctx: &Ctx, sel| block::delete_forward(ctx, sel, Unit::Char);
	assert_eq!(run("a‸\n\n# b", del), "a‸b");
	assert_eq!(run("a‸bc", del), "a‸c");
}

#[test]
fn hard_breaks_follow_the_document() {
	assert_eq!(run("a‸b", block::hard_break), "a\\\n‸b");
	assert_eq!(run("> a‸b", block::hard_break), "> a\\\n> ‸b");
}

#[test]
fn tab_nests_and_shift_tab_lifts_list_items() {
	let tab = |ctx: &Ctx, sel| block::indent(ctx, sel, false);
	let untab = |ctx: &Ctx, sel| block::indent(ctx, sel, true);
	assert_eq!(run("- a\n- ‸b", tab), "- a\n  - ‸b");
	assert_eq!(run("- a\n- ‸b\n  - c", tab), "- a\n  - ‸b\n    - c");
	assert_eq!(run("1. a\n2. ‸b", tab), "1. a\n   1. ‸b");
	assert_eq!(run("- a\n  - ‸b", untab), "- a\n- ‸b");
	assert_eq!(run("- a\n  - ‸b\n  - c", untab), "- a\n- ‸b\n  - c");
	assert_eq!(run("- a\n- «b\n- c»", tab), "- a\n  - «b\n  - c»");
	let (src, sel) = marked("- ‸a");
	let m = map(&src);
	let style = Style::default();
	assert!(
		block::indent(&Ctx::whole(&src, &m, &style), sel, false).is_none(),
		"a first item has nothing to nest under"
	);
}

#[test]
fn turn_into_rewrites_only_the_block_syntax() {
	let t = |k| move |ctx: &Ctx, sel| block::turn(ctx, sel, k);
	assert_eq!(run("‸abc", t(Turn::Heading(2))), "## ‸abc");
	assert_eq!(run("# ‸abc", t(Turn::Text)), "‸abc");
	assert_eq!(run("Ti‸tle\n===", t(Turn::Heading(3))), "### ‸Title");
	assert_eq!(run("‸a\nb", t(Turn::Quote)), "> ‸a\n> b");
	assert_eq!(run("‸a **b**", t(Turn::Bullet)), "- ‸a **b**");
	assert_eq!(run("- ‸a", t(Turn::Todo)), "- [ ] ‸a");
	assert_eq!(run("- [x] ‸a", t(Turn::Numbered)), "1. ‸a");
	assert_eq!(run("‸a\nb", t(Turn::Code("rust"))), "```rust\n‸a\nb\n```");
	assert_eq!(run("- a\n- ‸b\n- c", t(Turn::Heading(1))), "- a\n\n# ‸b\n\n- c");
}

#[test]
fn slash_menu_inserts_canonical_markdown_for_the_new_block_only() {
	let ins = |what: Insert| {
		move |ctx: &Ctx, sel: Selection| {
			let q = sel.head - 3..sel.head;
			block::insert_block(ctx, sel, q, &what)
		}
	};
	assert_eq!(run("a\n\n/h1‸", ins(Insert::Block(Turn::Heading(1)))), "a\n\n# ‸");
	assert_eq!(run("a\n\n/co‸", ins(Insert::Block(Turn::Code("")))), "a\n\n```\n‸\n```");
	assert_eq!(run("text /h1‸\n\nb", ins(Insert::Block(Turn::Bullet))), "text\n\n- ‸\n\nb");
	assert_eq!(run("a\n\n/di‸", ins(Insert::Divider)), "a\n\n---\n\n‸\n");
}

#[test]
fn blocks_move_verbatim() {
	assert_eq!(run("‸a\n\nb", |ctx, sel| block::move_by(ctx, sel, 0, true)), "b\n\n‸a");
	assert_eq!(run("a\n\n**‸b**\n", |ctx, sel| block::move_by(ctx, sel, 1, false)), "**‸b**\n\na\n");
	// Numbers stay in place in a numbered list.
	let src = "1. a\n2. ‸b";
	let out = run(src, |ctx, sel| {
		let item = block::unit_of(ctx, ctx.leaf_at(sel.head).expect("a leaf"));
		block::move_by(ctx, sel, item, false)
	});
	assert_eq!(out, "1. ‸b\n2. a");
	assert_eq!(run("‸a\n\nb\n\nc", |ctx, sel| block::move_to(ctx, sel, 0, 7)), "b\n\nc\n\n‸a");
	assert_eq!(run("a\n\nb\n\n‸c", |ctx, sel| block::move_to(ctx, sel, 2, 0)), "‸c\n\na\n\nb");
	assert_eq!(run("‸a\n\nb", |ctx, sel| block::duplicate(ctx, sel, 0)), "a\n\n‸a\n\nb");
	assert_eq!(run("‸a\n\nb\n\nc", |ctx, sel| block::delete_blocks(ctx, sel, &[1])), "a\n\n‸c");
}

#[test]
fn task_boxes_toggle_one_byte() {
	let toggle = |ctx: &Ctx, sel| block::toggle_task(ctx, sel, 1);
	assert_eq!(run("- [ ] ‸a", toggle), "- [x] ‸a");
	assert_eq!(run("- [x] ‸a", toggle), "- [ ] ‸a");
}

#[test]
fn tables_keep_cell_bytes_and_alignment() {
	let src = "| a  | b |\n|----|---|\n| x‸  | y |";
	assert_eq!(
		run(src, |ctx, sel| table::typed(ctx, sel, "z", Pending::default())),
		"| a  | b |\n|----|---|\n| xz‸ | y |"
	);
	assert_eq!(
		run("| a | b |\n|---|---|\n| x‸ | y |", |ctx, sel| table::typed(
			ctx,
			sel,
			"|",
			Pending::default()
		)),
		"| a | b |\n|---|---|\n| x\\|‸ | y |"
	);
	assert_eq!(
		run("| a | b |\n|---|---|\n| x‸ | y |", |ctx, sel| table::insert_row(ctx, sel, 0, 2, true)),
		"| a | b |\n|---|---|\n| x | y |\n| ‸  |   |"
	);
	assert_eq!(
		run("| a | b |\n|---|---|\n| x‸ | y |", |ctx, sel| table::insert_col(ctx, sel, 0, 0, true)),
		"| a | ‸ | b |\n|---| --- |---|\n| x |  | y |"
	);
	assert_eq!(
		run("| a | b |\n|---|---|\n| x‸ | y |", |ctx, sel| table::delete_col(ctx, sel, 0, 1)),
		"| ‸a |\n|---|\n| x |"
	);
	assert_eq!(
		run("| a | b |\n|---|---|\n| x‸ | y |", |ctx, sel| table::set_align(
			ctx,
			sel,
			0,
			1,
			Some(stencil_markdown::Align::Center)
		)),
		"| a | b |\n|---|:---:|\n| x‸ | y |"
	);
	// Tab goes to the next cell's end; past the last cell, a new row.
	let (src, sel) = marked("| a | b |\n|---|---|\n| x‸ | y |");
	let m = map(&src);
	let style = Style::default();
	let ctx = Ctx::whole(&src, &m, &style);
	match table::step(&ctx, sel, false, false) {
		Some(table::Move::To(at)) => assert_eq!(&src[..at], "| a | b |\n|---|---|\n| x | y"),
		_ => panic!("moves to the next cell"),
	}
}

#[test]
fn copy_keeps_constructs_whole() {
	let copy = |before: &str| {
		let (src, sel) = marked(before);
		let m = map(&src);
		let style = Style::default();
		super::copy(&Ctx::whole(&src, &m, &style), sel)
	};
	assert_eq!(copy("**b«ol»d**"), "**ol**");
	assert_eq!(copy("x\n\n«# A\n\n- b\n- c»\n\ny"), "# A\n\n- b\n- c");
	assert_eq!(copy("[li«nk](u) te»xt"), "[nk](u) te");
}

#[test]
fn navigation_skips_hidden_syntax() {
	let src = "a **b** \\* c".to_owned();
	let m = map(&src);
	let style = Style::default();
	let ctx = Ctx::whole(&src, &m, &style);
	let mut at = 0;
	let mut stops = vec![at];
	while let Some(next) = super::nav::right(&ctx, at, Unit::Char) {
		if next == at {
			break;
		}
		at = next;
		stops.push(at);
	}
	// a, space, b, space, \*, space, c.
	assert_eq!(stops, vec![0, 1, 2, 5, 8, 10, 11, 12]);
	let mut back = vec![at];
	while let Some(prev) = super::nav::left(&ctx, at, Unit::Char) {
		at = prev;
		back.push(at);
	}
	assert_eq!(back.first(), Some(&12));
	assert_eq!(back.last(), Some(&0));
}

/// Every caret stop of `src`, walking → from the first, then ← back.
fn stops(src: &str) -> (Vec<usize>, Vec<usize>) {
	let m = map(src);
	let style = Style::default();
	let ctx = Ctx::whole(src, &m, &style);
	let walk = |from: usize, step: &dyn Fn(usize) -> Option<usize>| {
		let mut out = vec![from];
		let mut at = from;
		while let Some(next) = step(at).filter(|&n| n != at) {
			at = next;
			out.push(at);
		}
		out
	};
	let right = walk(0, &|at| super::nav::right(&ctx, at, Unit::Char));
	let last = *right.last().expect("a stop");
	let left = walk(last, &|at| super::nav::left(&ctx, at, Unit::Char));
	(right, left)
}

#[test]
fn empty_list_items_and_quotes_are_caret_stops() {
	// `a`, the empty item after `- `, `b`: → and ← both pass through it.
	let (right, left) = stops("a\n\n- \n\nb");
	assert_eq!(right, vec![0, 1, 5, 7, 8]);
	assert_eq!(left, vec![8, 7, 5, 1, 0]);
	let (right, _) = stops("- a\n- \n- b");
	assert!(right.contains(&6), "the middle item's stop: {right:?}");
	let (right, _) = stops("a\n\n> \n\nb");
	assert!(right.contains(&5), "an empty quote's stop: {right:?}");
	let (right, _) = stops("- [ ] \n\nb");
	assert_eq!(right.first(), Some(&0));
	assert!(right.contains(&6), "an empty task's stop after its box: {right:?}");
}

#[test]
fn empty_list_items_edit_like_notion() {
	let bs = |ctx: &Ctx, sel| block::backspace(ctx, sel, Unit::Char);
	let del = |ctx: &Ctx, sel| block::delete_forward(ctx, sel, Unit::Char);
	let split = block::split;
	// Typing fills the item; after a bare marker, past a space.
	assert_eq!(run("- a\n- ‸", typing("x")), "- a\n- x‸");
	assert_eq!(run("- a\n-‸", typing("x")), "- a\n- x‸");
	assert_eq!(run(">‸", typing("x")), "> x‸");
	// ⏎ or ⌫ in the last item ends the list with an empty block.
	assert_eq!(run("- a\n- ‸", split), "- a\n\n‸");
	assert_eq!(run("- a\n- ‸", bs), "- a\n\n‸");
	assert_eq!(run("- a\n- ‸", del), "- a\n\n‸");
	assert_eq!(run("> ‸", split), "‸");
	// With items after it, the item goes (a blank line would only loosen
	// the list) and the caret lands on the stop before it.
	assert_eq!(run("- a\n- ‸\n- b", split), "- a‸\n- b");
	assert_eq!(run("- a\n- ‸\n- b", bs), "- a‸\n- b");
	// Nested, it outdents.
	assert_eq!(run("- a\n  - b\n  - ‸", bs), "- a\n  - b\n- ‸");
	// Text after an empty item does not join across it: the editor selects
	// the item instead.
	let (src, sel) = marked("a\n\n- \n\n‸b");
	let m = map(&src);
	let style = Style::default();
	assert!(block::backspace(&Ctx::whole(&src, &m, &style), sel, Unit::Char).is_none());
	let (src, sel) = marked("a‸\n\n- \n\nb");
	let m = map(&src);
	assert!(block::delete_forward(&Ctx::whole(&src, &m, &style), sel, Unit::Char).is_none());
}

/// The oracle fixtures' sources.
fn fixtures() -> Vec<(String, String)> {
	let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../markdown/tests/fixtures");
	let dir = if dir.exists() {
		dir
	} else {
		PathBuf::from("/work/stencil/crates/markdown/tests/fixtures")
	};
	let mut out = Vec::new();
	for entry in fs::read_dir(&dir).expect("fixtures") {
		let path = entry.expect("entry").path();
		if path.extension().is_some_and(|e| e == "json") {
			let json: serde_json::Value =
				serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("json");
			if let Some(src) = json.get("src").and_then(|s| s.as_str()) {
				out.push((
					path
						.file_name()
						.expect("name")
						.to_string_lossy()
						.into_owned(),
					src.to_owned(),
				));
			}
		}
	}
	out.sort();
	out
}

/// A small deterministic generator.
struct Rng(u64);

impl Rng {
	/// The next value.
	fn next(&mut self) -> u64 {
		self.0 ^= self.0 << 13;
		self.0 ^= self.0 >> 7;
		self.0 ^= self.0 << 17;
		self.0
	}

	/// A value below `n`.
	fn below(&mut self, n: usize) -> usize {
		(self.next() % n.max(1) as u64) as usize
	}
}

/// Each visible character of leaf `leaf` with its marks.
fn styled(src: &str, map: &SourceMap, leaf: u32) -> Vec<(char, u8)> {
	let m = Inline::of(src, map, leaf);
	let mut out = Vec::new();
	for p in &m.pieces {
		let text: &str = match p.kind {
			Kind::Text | Kind::Atom => &p.text,
			Kind::Unit => &p.shown,
			Kind::Soft => " ",
			Kind::Break => "\n",
			Kind::Glue => "",
		};
		let bits = p.marks.bits()
			| if p.link == super::inline::NONE {
				0
			} else {
				Marks::LINK.bits()
			};
		out.extend(text.chars().map(|c| (c, bits)));
	}
	out
}

/// A check of a result's styled text.
type Want = Box<dyn Fn(&[(char, u8)]) -> bool>;

/// Whether a leaf's drawn characters are `want`, up to whitespace at its
/// ends (a block's edge whitespace is not content).
fn same_text(after: &[(char, u8)], want: &[char]) -> bool {
	let a: String = after.iter().map(|c| c.0).collect();
	let w: String = want.iter().collect();
	a.trim() == w.trim()
}

/// The top-level block holding local offset `at` (its line range with the
/// blank lines around it: the block and its seams).
fn block_region(ctx: &Ctx, at: usize) -> std::ops::Range<usize> {
	let top = ctx
		.map
		.blocks
		.iter()
		.filter(|b| b.parent == stencil_markdown::BlockSpan::ROOT)
		.find(|b| (b.span.start as usize) <= at && at <= b.span.end as usize);
	let Some(top) = top else {
		return at..at;
	};
	let mut s = super::line_start(ctx.src, top.span.start as usize);
	while s > 0 && super::blank_line(ctx.src, super::line_start(ctx.src, s - 1)) {
		s = super::line_start(ctx.src, s - 1);
	}
	let mut e = super::next_line(ctx.src, top.span.end as usize);
	while e < ctx.src.len() && super::blank_line(ctx.src, e) {
		e = super::next_line(ctx.src, e);
	}
	s..e
}

#[test]
fn random_inline_edits_keep_other_bytes_and_the_intended_structure() {
	let style = Style::default();
	let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
	let mut checked = 0;
	for (name, src) in fixtures() {
		let m = map(&src);
		let ctx = Ctx::whole(&src, &m, &style);
		let leaves: Vec<u32> = ctx
			.leaves()
			.filter(|&l| {
				matches!(
					ctx.block(l).kind,
					stencil_markdown::BlockKind::Paragraph | stencil_markdown::BlockKind::Heading { .. }
				)
			})
			.filter(|&l| ctx.first_stop(l) < ctx.last_stop(l))
			.collect();
		if leaves.is_empty() {
			continue;
		}
		for _ in 0..40 {
			let leaf = leaves[rng.below(leaves.len())];
			let vis = super::nav::Visible::of(&ctx, leaf);
			let chars: Vec<usize> = vis
				.text
				.char_indices()
				.map(|(i, _)| i)
				.chain([vis.text.len()])
				.collect();
			let v1 = chars[rng.below(chars.len())];
			let v2 = chars[rng.below(chars.len())];
			let (v1, v2) = (v1.min(v2), v1.max(v2));
			let (a, b) = (vis.to_source(&ctx, v1), vis.to_source(&ctx, v2));
			let before = styled(&src, &m, leaf);
			let vis_chars = |v: usize| vis.text[..v].chars().count();
			let (c1, c2) = (vis_chars(v1), vis_chars(v2));
			let op = rng.below(4);
			let mark = [Marks::STRONG, Marks::EM, Marks::DEL][rng.below(3)];
			let (tx, want): (Option<Transaction>, Want) = match op {
				0 => {
					let t = super::insert(&ctx, Selection::caret(a), "x", Pending::default());
					let mut want: Vec<char> = before.iter().map(|c| c.0).collect();
					want.insert(c1, 'x');
					(t, Box::new(move |after: &[(char, u8)]| same_text(after, &want)))
				},
				1 if b > a => {
					let t = super::delete(&ctx, Selection::new(a, b));
					let mut want: Vec<char> = before.iter().map(|c| c.0).collect();
					want.drain(c1..c2);
					(t, Box::new(move |after: &[(char, u8)]| same_text(after, &want)))
				},
				2 | 3 if b > a => {
					let t = super::toggle(&ctx, Selection::new(a, b), mark);
					let all = before[c1..c2]
						.iter()
						.filter(|c| !matches!(c.0, ' ' | '\n'))
						.all(|c| c.1 & mark.bits() != 0);
					let before = before.clone();
					(
						t,
						Box::new(move |after: &[(char, u8)]| {
							after.len() == before.len()
								&& after.iter().zip(&before).enumerate().all(|(k, (x, y))| {
									x.0 == y.0
										&& (x.0.is_whitespace()
											|| y.1 & Marks::CODE.bits() != 0
											|| if (c1..c2).contains(&k) {
												(x.1 & mark.bits() != 0) != all
											} else {
												(x.1 & !mark.bits()) == (y.1 & !mark.bits()) || x.1 == y.1
											})
								})
						}),
					)
				},
				_ => continue,
			};
			let Some(tx) = tx else {
				continue;
			};
			let allowed = block_region(&ctx, a);
			for e in tx.changes.edits() {
				assert!(
					allowed.start <= e.range.start && e.range.end <= allowed.end,
					"{name}: op {op} changed {:?} outside its block {allowed:?}",
					e.range
				);
			}
			let mut out = src.clone();
			tx.changes.apply_to_string(&mut out);
			let m2 = map(&out);
			let ctx2 = Ctx::whole(&out, &m2, &style);
			let caret = tx.after.primary().start();
			// A block whose text all went may have no leaf left (an empty
			// list item).
			let after = ctx2
				.leaf_at(caret)
				.or_else(|| ctx2.leaf_at(caret.saturating_sub(1)))
				.map_or_else(Vec::new, |l| styled(&out, &m2, l));
			// A toggle's code text keeps its characters, not its marks; a
			// block deleted whole leaves nothing to compare.
			let emptied = op == 1
				&& before[..c1]
					.iter()
					.chain(&before[c2..])
					.all(|c| c.0.is_whitespace());
			assert!(
				!(!emptied && !want(&after) && !before.iter().any(|c| c.1 & Marks::CODE.bits() != 0)),
				"{name}: op {op} on {:?} gave {:?}\nbefore {:?}\nafter  {:?}",
				&src[allowed.clone()],
				&out[allowed.start
					..(allowed.end as isize + out.len() as isize - src.len() as isize) as usize],
				before.iter().map(|c| c.0).collect::<String>(),
				after.iter().map(|c| c.0).collect::<String>()
			);
			checked += 1;
		}
	}
	assert!(checked > 500, "exercised {checked} edits");
}

#[test]
fn writing_an_unedited_leaf_reproduces_it() {
	let style = Style::default();
	for (name, src) in fixtures() {
		let m = map(&src);
		let ctx = Ctx::whole(&src, &m, &style);
		for leaf in ctx.leaves().filter(|&l| ctx.is_inline(l)) {
			let model = ctx.model(leaf);
			let ((range, text), _) = ctx.rewrite(&model, &[]);
			assert!(
				range.is_empty() && text.is_empty(),
				"{name}: leaf {leaf} rewrote {range:?} to {text:?}"
			);
		}
	}
}
#[test]
fn empty_lines_in_lists_and_quotes_take_their_keys() {
	let bs = |ctx: &Ctx, sel| block::backspace(ctx, sel, Unit::Char);
	let del = |ctx: &Ctx, sel| block::delete_forward(ctx, sel, Unit::Char);
	let split = block::split;
	// ⏎ at the end of an item with children leaves an empty item taking
	// them. On that empty line ⌫ undoes the split, ⏎ outdents the line into
	// the previous item (its children go back under it, the empty line a
	// caret stop between its text and them) and ⌦ pulls the next line up
	// with the caret on its first stop. None may eat the children.
	assert_eq!(
		run("- Parent item\n- ‸\n  - child 0\n  - child 1\n", bs),
		"- Parent item‸\n  - child 0\n  - child 1\n"
	);
	assert_eq!(
		run("- Parent item\n- ‸\n  - child 0\n  - child 1\n", split),
		"- Parent item\n\n  ‸\n\n  - child 0\n  - child 1\n"
	);
	assert_eq!(
		run("- Parent item\n- ‸\n  - child 0\n  - child 1\n", del),
		"- Parent item\n  - ‸child 0\n  - child 1\n"
	);
	// ⌦ at the end of the line above goes through the empty line, not the
	// children.
	assert_eq!(run("- Parent item‸\n- \n  - child 0\n", del), "- Parent item‸\n  - child 0\n");
	// A quote's empty line: ⌫ undoes the split, ⏎ ends the quote there (a
	// top-level gap, the text after stays a quote below), ⌦ pulls the next
	// quote line up.
	assert_eq!(
		run("> Quoted paragraph\n>\n> ‸\n>\n> quoted line 0\n", bs),
		"> Quoted paragraph‸\n>\n> quoted line 0\n"
	);
	assert_eq!(
		run("> Quoted paragraph\n>\n> ‸\n>\n> quoted line 0\n", split),
		"> Quoted paragraph\n\n‸\n\n> quoted line 0\n"
	);
	assert_eq!(
		run("> Quoted paragraph\n>\n> ‸\n>\n> quoted line 0\n", del),
		"> Quoted paragraph\n>\n>\n> ‸quoted line 0\n"
	);
	assert_eq!(
		run("> Quoted paragraph‸\n>\n> \n>\n> quoted line 0\n", del),
		"> Quoted paragraph‸\n>\n> quoted line 0\n"
	);
}

#[test]
fn splitting_before_a_space_starts_at_the_text() {
	let split = block::split;
	// The new block drops the leading spaces at the split point.
	assert_eq!(run("foo‸ bar", split), "foo\n\n‸bar");
	assert_eq!(run("- foo‸ bar", split), "- foo\n- ‸bar");
	assert_eq!(run("> foo‸ bar", split), "> foo\n>\n> ‸bar");
	assert_eq!(run("## foo‸ bar", split), "## foo\n\n‸bar");
	// Spaces before the caret on the first line stay.
	assert_eq!(run("ab ‸cd", split), "ab \n\n‸cd");
	// Repeated ⏎ never builds indentation into a code block.
	let mut s = "foo‸ bar".to_owned();
	for _ in 0..3 {
		s = run(&s, split);
	}
	assert_eq!(s, "foo\n\n\n\n\n\n‸bar");
	assert!(
		s.lines().all(|l| !l.starts_with([' ', '\t'])) && !s.contains("    "),
		"no leading spaces or code block: {s:?}"
	);
	// The empty line a quote ends with becomes a gap after it.
	assert_eq!(run("> para\n>\n> ‸\n", split), "> para\n\n‸\n\n");
}
