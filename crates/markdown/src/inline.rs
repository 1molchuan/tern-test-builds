//! Inline parsing: port of the prototype's `inline()`.
//!
//! The prototype rewrites an HTML string in passes (code spans, escape, links,
//! strong, em, del) and hides code spans and links behind `\u0001N\u0002` slot
//! markers. This port runs the same regex passes over the *unescaped* text,
//! with single noncharacter markers standing in for the slot markers and the
//! tags, then folds the marked string into a tree. Escaping is transparent to
//! every later pass (entities introduce no `[`, `]`, `(`, `)`, `*`, `_`, `~` or
//! whitespace, and neither the entities' first nor last characters are in any
//! boundary class), and a tag behaves exactly like one opaque non-space
//! character in those passes, so the match positions are the prototype's.

use std::sync::LazyLock;

use regex::{Captures, Regex};

use crate::{Inline, is_artifact_path, is_space, js_regex};

/// Starts a slot reference (`SLOT_OPEN` digits `SLOT_CLOSE`).
const SLOT_OPEN: char = '\u{FDD0}';
/// Ends a slot reference.
const SLOT_CLOSE: char = '\u{FDD1}';
/// `<strong>`.
const STRONG_OPEN: char = '\u{FDD2}';
/// `</strong>`.
const STRONG_CLOSE: char = '\u{FDD3}';
/// `<em>`.
const EM_OPEN: char = '\u{FDD4}';
/// `</em>`.
const EM_CLOSE: char = '\u{FDD5}';
/// `<del>`.
const DEL_OPEN: char = '\u{FDD6}';
/// `</del>`.
const DEL_CLOSE: char = '\u{FDD7}';

/// Whether `c` is one of the internal markers.
const fn is_marker(c: char) -> bool {
	matches!(c, '\u{FDD0}'..='\u{FDD7}')
}

/// `` /`([^`]+)`/g ``.
static CODE: LazyLock<Regex> = LazyLock::new(|| js_regex(r"`([^`]+)`"));
/// `/\[([^\]]+)\]\(([^)\s]+)\)/g`.
static LINK: LazyLock<Regex> = LazyLock::new(|| js_regex(r"\[([^\]]+)\]\(([^){ws}]+)\)"));
/// `/\*\*([^*]+)\*\*/g`.
static STRONG: LazyLock<Regex> = LazyLock::new(|| js_regex(r"\*\*([^*]+)\*\*"));
/// `/(^|[\s(])\*([^*\s][^*]*?)\*(?=[\s).,;:]|$)/g` minus the lookahead (checked
/// by hand).
static EM_STAR: LazyLock<Regex> = LazyLock::new(|| js_regex(r"(^|[{ws}(])\*([^*{ws}][^*]*?)\*"));
/// `/(^|[\s(])_([^_\s][^_]*?)_(?=[\s).,;:]|$)/g` minus the lookahead (checked
/// by hand).
static EM_UNDERSCORE: LazyLock<Regex> =
	LazyLock::new(|| js_regex(r"(^|[{ws}(])_([^_{ws}][^_]*?)_"));
/// `/~~([^~]+)~~/g`.
static DEL: LazyLock<Regex> = LazyLock::new(|| js_regex(r"~~([^~]+)~~"));

/// Parse one line (or a space-joined paragraph) of inline markdown.
pub fn parse(src: &str) -> Vec<Inline> {
	let src: String = src.chars().filter(|&c| !is_marker(c)).collect();
	let mut slots: Vec<Option<Inline>> = Vec::new();

	let s = CODE.replace_all(&src, |c: &Captures| {
		let text = c[1].to_owned();
		let path = is_artifact_path(&text).then(|| text.clone());
		slot(&mut slots, Inline::Code { text, path })
	});
	let s = LINK.replace_all(&s, |c: &Captures| {
		let href = resolve_href(&c[2], &slots);
		let internal = is_artifact_path(&c[2]);
		let text = build(&c[1], &mut slots);
		slot(&mut slots, Inline::Link { text, href, internal })
	});
	let s = STRONG.replace_all(&s, format!("{STRONG_OPEN}${{1}}{STRONG_CLOSE}").as_str());
	let s = replace_em(&s, &EM_STAR);
	let s = replace_em(&s, &EM_UNDERSCORE);
	let s = DEL.replace_all(&s, format!("{DEL_OPEN}${{1}}{DEL_CLOSE}").as_str());
	build(&s, &mut slots)
}

/// Store `node` in a new slot and return its marker.
fn slot(slots: &mut Vec<Option<Inline>>, node: Inline) -> String {
	slots.push(Some(node));
	format!("{SLOT_OPEN}{}{SLOT_CLOSE}", slots.len() - 1)
}

/// A link target with any code-span slots put back as their `` `source` `` (the
/// prototype would splice the code span's HTML into the attribute).
fn resolve_href(href: &str, slots: &[Option<Inline>]) -> String {
	let mut out = String::with_capacity(href.len());
	let mut rest = href;
	while let Some(open) = rest.find(SLOT_OPEN) {
		out.push_str(&rest[..open]);
		let after = &rest[open + SLOT_OPEN.len_utf8()..];
		let Some(close) = after.find(SLOT_CLOSE) else {
			rest = after;
			continue;
		};
		if let Some(Some(Inline::Code { text, .. })) = after[..close]
			.parse::<usize>()
			.ok()
			.and_then(|n| slots.get(n))
		{
			out.push('`');
			out.push_str(text);
			out.push('`');
		}
		rest = &after[close + SLOT_CLOSE.len_utf8()..];
	}
	out.push_str(rest);
	out
}

/// Replace one emphasis flavour, emulating the prototype's `(?=[\s).,;:]|$)`
/// lookahead: a match whose closing delimiter is followed by anything else is
/// rejected and the search resumes one character after its start, as a
/// backtracking engine would.
fn replace_em(s: &str, re: &Regex) -> String {
	let mut out = String::with_capacity(s.len() + 8);
	let mut last = 0;
	let mut pos = 0;
	while let Some(c) = re.captures_at(s, pos) {
		let whole = c.get(0).expect("group 0 always participates");
		let accepted = s[whole.end()..]
			.chars()
			.next()
			.is_none_or(|ch| is_space(ch) || matches!(ch, ')' | '.' | ',' | ';' | ':'));
		if accepted {
			out.push_str(&s[last..whole.start()]);
			out.push_str(&c[1]);
			out.push(EM_OPEN);
			out.push_str(&c[2]);
			out.push(EM_CLOSE);
			last = whole.end();
			pos = whole.end();
		} else {
			pos = whole.start() + s[whole.start()..].chars().next().map_or(1, char::len_utf8);
		}
	}
	out.push_str(&s[last..]);
	out
}

/// Formatting element kind while folding markers into a tree.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
	/// `**`.
	Strong,
	/// `*` / `_`.
	Em,
	/// `~~`.
	Del,
}

impl Kind {
	/// Wrap finished children in the matching node.
	const fn wrap(self, children: Vec<Inline>) -> Inline {
		match self {
			Self::Strong => Inline::Strong(children),
			Self::Em => Inline::Em(children),
			Self::Del => Inline::Del(children),
		}
	}
}

/// An open element (the root has no kind).
struct Frame {
	/// Element kind; `None` for the root.
	kind:     Option<Kind>,
	/// Children so far.
	children: Vec<Inline>,
}

/// Fold a marked string into inline nodes, consuming the slots it references.
///
/// Markers nest in all cases the prototype produces except when a `~~` or `_`
/// span crosses an earlier one; those are split the way an HTML parser splits
/// misnested formatting tags (close the inner element, close the target, reopen
/// the inner element).
fn build(s: &str, slots: &mut [Option<Inline>]) -> Vec<Inline> {
	let mut stack = vec![Frame { kind: None, children: Vec::new() }];
	let mut text = String::new();
	let mut chars = s.chars();
	while let Some(c) = chars.next() {
		if !is_marker(c) {
			text.push(c);
			continue;
		}
		flush(&mut stack, &mut text);
		match c {
			SLOT_OPEN => {
				let mut digits = String::new();
				for d in chars.by_ref() {
					if d == SLOT_CLOSE {
						break;
					}
					digits.push(d);
				}
				if let Some(node) = digits
					.parse::<usize>()
					.ok()
					.and_then(|n| slots.get_mut(n))
					.and_then(Option::take)
				{
					top(&mut stack).push(node);
				}
			},
			STRONG_OPEN => stack.push(Frame { kind: Some(Kind::Strong), children: Vec::new() }),
			EM_OPEN => stack.push(Frame { kind: Some(Kind::Em), children: Vec::new() }),
			DEL_OPEN => stack.push(Frame { kind: Some(Kind::Del), children: Vec::new() }),
			STRONG_CLOSE => close(&mut stack, Kind::Strong),
			EM_CLOSE => close(&mut stack, Kind::Em),
			DEL_CLOSE => close(&mut stack, Kind::Del),
			_ => {},
		}
	}
	flush(&mut stack, &mut text);
	while stack.len() > 1 {
		pop(&mut stack);
	}
	stack.pop().map(|f| f.children).unwrap_or_default()
}

/// Children of the innermost open element.
const fn top(stack: &mut [Frame]) -> &mut Vec<Inline> {
	&mut stack
		.last_mut()
		.expect("root frame is never popped")
		.children
}

/// Append pending text to the innermost element, merging with a preceding text
/// node.
fn flush(stack: &mut [Frame], text: &mut String) {
	if text.is_empty() {
		return;
	}
	let children = top(stack);
	if let Some(Inline::Text(prev)) = children.last_mut() {
		prev.push_str(text);
		text.clear();
	} else {
		children.push(Inline::Text(std::mem::take(text)));
	}
}

/// Close the innermost element and attach it to its parent (empty elements are
/// dropped).
fn pop(stack: &mut Vec<Frame>) {
	let Some(frame) = stack.pop() else { return };
	if let Some(kind) = frame.kind
		&& !frame.children.is_empty()
	{
		top(stack).push(kind.wrap(frame.children));
	}
}

/// Close the innermost open `kind`, splitting any elements opened after it.
fn close(stack: &mut Vec<Frame>, kind: Kind) {
	let Some(at) = stack.iter().rposition(|f| f.kind == Some(kind)) else {
		return;
	};
	// Close the elements above the target innermost-first (as `pop` would),
	// keeping their now empty frames to reopen afterwards.
	let mut above = stack.split_off(at + 1);
	let mut carry = None;
	for frame in above.iter_mut().rev() {
		let mut children = std::mem::take(&mut frame.children);
		children.extend(carry.take());
		carry = frame
			.kind
			.filter(|_| !children.is_empty())
			.map(|k| k.wrap(children));
	}
	top(stack).extend(carry);
	pop(stack);
	stack.append(&mut above);
}
