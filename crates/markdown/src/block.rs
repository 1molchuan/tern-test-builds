//! Block parsing: port of the prototype's `renderMarkdown` and `renderList`.

use std::sync::LazyLock;

use regex::Regex;

use crate::{
	Align, Block, CalloutKind, Cell, Document, ListItem, Severity, highlight, inline, is_blank,
	js_regex, trim,
};

/// ```` /^\s*(```|~~~)\s*([\w+-]*)\s*$/ ````.
static FENCE: LazyLock<Regex> =
	LazyLock::new(|| js_regex(r"^[{ws}]*(```|~~~)[{ws}]*([A-Za-z0-9_+-]*)[{ws}]*$"));
/// `/^(#{1,4})\s+(.*)$/`.
static HEADING: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^(#{1,4})[{ws}]+({dot}*)$"));
/// `/^\s*(-{3,}|\*{3,})\s*$/`.
static RULE: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^[{ws}]*(-{3,}|\*{3,})[{ws}]*$"));
/// `/^\s*>/`.
static QUOTE: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^[{ws}]*>"));
/// `/^\s*>\s?/`.
static QUOTE_PREFIX: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^[{ws}]*>[{ws}]?"));
/// `/^\[!(NOTE|TIP|WARNING|IMPORTANT|CAUTION)\]\s*$/i`; the name is checked by
/// [`CalloutKind::from_name`] (the JS `i` flag folds ASCII only).
static CALLOUT: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^\[!([A-Za-z]+)\][{ws}]*$"));
/// `/^\s*\|?\s*:?-{3,}:?\s*(\|\s*:?-{3,}:?\s*)*\|?\s*$/`.
static TABLE_DELIM: LazyLock<Regex> = LazyLock::new(|| {
	js_regex(r"^[{ws}]*\|?[{ws}]*:?-{3,}:?[{ws}]*(\|[{ws}]*:?-{3,}:?[{ws}]*)*\|?[{ws}]*$")
});
/// `/^\s*([-*+]|\d+\.)\s+/`.
static LIST_START: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^[{ws}]*([-*+]|[0-9]+\.)[{ws}]+"));
/// `/^\s{2,}\S/`.
static INDENTED: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^[{ws}]{2,}[^{ws}]"));
/// `` /^\s*(```|~~~|#{1,4}\s|>|[-*+]\s|\d+\.\s)/ ``.
static BLOCK_START: LazyLock<Regex> =
	LazyLock::new(|| js_regex(r"^[{ws}]*(```|~~~|#{1,4}[{ws}]|>|[-*+][{ws}]|[0-9]+\.[{ws}])"));
/// `/^(\s*)([-*+]|\d+\.)\s+(.*)$/`.
static LIST_ITEM: LazyLock<Regex> =
	LazyLock::new(|| js_regex(r"^([{ws}]*)([-*+]|[0-9]+\.)[{ws}]+({dot}*)$"));
/// `/^\[( |x|X)\]\s+(.*)$/`.
static TASK: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^\[( |x|X)\][{ws}]+({dot}*)$"));

/// Parse a whole source document.
pub fn parse(src: &str, skip_title: bool) -> Document {
	let src = src.replace("\r\n", "\n").replace('\r', "\n");
	let lines: Vec<&str> = src.split('\n').collect();
	let mut doc = Document::default();
	parse_lines(&lines, skip_title, &mut doc);
	doc
}

/// The body of `renderMarkdown` over pre-split lines, appending to `doc`.
fn parse_lines(lines: &[&str], skip_title: bool, doc: &mut Document) {
	let mut i = 0;
	let mut title_skipped = false;
	while i < lines.len() {
		let l = lines[i];
		if is_blank(l) {
			i += 1;
			continue;
		}

		if let Some(m) = FENCE.captures(l) {
			let fence = m.get(1).map_or("", |g| g.as_str());
			let lang = m.get(2).map_or("", |g| g.as_str()).to_ascii_lowercase();
			i += 1;
			let start = i;
			while i < lines.len() && !trim(lines[i]).starts_with(fence) {
				i += 1;
			}
			let code = lines[start..i].join("\n");
			i += 1;
			if lang == "mermaid" {
				doc.blocks
					.push(Block::Mermaid { index: doc.mermaid.len(), source: code.clone() });
				doc.mermaid.push(code);
			} else {
				let tokens = highlight(&code, &lang);
				doc.blocks.push(Block::Code { lang, tokens });
			}
			continue;
		}

		if let Some(m) = HEADING.captures(l) {
			let level = m[1].len() as u8;
			let text = trim(&m[2]);
			i += 1;
			if level == 1 && skip_title && !title_skipped && doc.blocks.is_empty() {
				title_skipped = true;
				continue;
			}
			let id = slug(text);
			doc.headings.push((level, id.clone(), text.to_owned()));
			doc.blocks
				.push(Block::Heading { level, id, content: inline::parse(text) });
			continue;
		}

		if RULE.is_match(l) {
			doc.blocks.push(Block::Rule);
			i += 1;
			continue;
		}

		if QUOTE.is_match(l) {
			let mut buf = Vec::new();
			while i < lines.len() && QUOTE.is_match(lines[i]) {
				buf.push(QUOTE_PREFIX.replace(lines[i], "").into_owned());
				i += 1;
			}
			let buf: Vec<&str> = buf.iter().map(String::as_str).collect();
			let kind = CALLOUT
				.captures(buf[0])
				.and_then(|m| CalloutKind::from_name(&m[1]));
			let body = if kind.is_some() { &buf[1..] } else { &buf[..] };
			let mut inner = Document::default();
			parse_lines(body, false, &mut inner);
			doc.blocks.push(match kind {
				Some(kind) => Block::Callout { kind, blocks: inner.blocks },
				None => Block::Quote(inner.blocks),
			});
			continue;
		}

		if l.contains('|') && i + 1 < lines.len() && TABLE_DELIM.is_match(lines[i + 1]) {
			let head = cells(l);
			let align: Vec<Align> = cells(lines[i + 1])
				.into_iter()
				.map(|a| match (a.starts_with(':'), a.ends_with(':')) {
					(true, true) => Align::Center,
					(_, true) => Align::Right,
					_ => Align::Left,
				})
				.collect();
			i += 2;
			let mut rows: Vec<Vec<Cell>> = Vec::new();
			while i < lines.len() && !is_blank(lines[i]) && lines[i].contains('|') {
				let row = cells(lines[i]);
				rows.push(
					(0..head.len())
						.map(|k| {
							let c = row.get(k).copied().unwrap_or("");
							match Severity::from_cell(c) {
								Some(level) => Cell::Severity { level, text: c.to_owned() },
								None => Cell::Inline(inline::parse(c)),
							}
						})
						.collect(),
				);
				i += 1;
			}
			let head: Vec<Vec<_>> = head.into_iter().map(inline::parse).collect();
			doc.blocks.push(Block::Table { align, head, rows });
			continue;
		}

		if LIST_START.is_match(l) {
			let mut buf = Vec::new();
			while i < lines.len() {
				let x = lines[i];
				if LIST_START.is_match(x) || (!is_blank(x) && INDENTED.is_match(x)) {
					buf.push(x);
					i += 1;
					continue;
				}
				if is_blank(x) && i + 1 < lines.len() && LIST_START.is_match(lines[i + 1]) {
					i += 1;
					continue;
				}
				break;
			}
			doc.blocks.push(list(&buf));
			continue;
		}

		let mut buf = Vec::new();
		while i < lines.len()
			&& !is_blank(lines[i])
			&& (buf.is_empty() || !BLOCK_START.is_match(lines[i]))
		{
			buf.push(trim(lines[i]));
			i += 1;
		}
		doc.blocks
			.push(Block::Paragraph(inline::parse(&buf.join(" "))));
	}
}

/// The prototype's `cells()`: trim, drop one outer pipe on each side, split,
/// trim each cell.
fn cells(s: &str) -> Vec<&str> {
	let t = trim(s);
	let t = t.strip_prefix('|').unwrap_or(t);
	let t = t.strip_suffix('|').unwrap_or(t);
	t.split('|').map(trim).collect()
}

/// The prototype's `slug()`: lowercase, strip tags, collapse non-`[a-z0-9]`
/// runs to `-`, trim `-`.
fn slug(s: &str) -> String {
	static TAG: LazyLock<Regex> = LazyLock::new(|| js_regex(r"<[^>]+>"));
	static NON_ALNUM: LazyLock<Regex> = LazyLock::new(|| js_regex(r"[^a-z0-9]+"));
	let lower = s.to_lowercase();
	let stripped = TAG.replace_all(&lower, "");
	let dashed = NON_ALNUM.replace_all(&stripped, "-");
	let d = dashed.strip_prefix('-').unwrap_or(&dashed);
	d.strip_suffix('-').unwrap_or(d).to_owned()
}

/// Length of the leading `\s*` in UTF-16 code units (every JS whitespace
/// character is in the BMP).
fn indent(s: &str) -> usize {
	s.chars().take_while(|&c| crate::is_space(c)).count()
}

/// Item under construction in [`list`].
struct RawItem<'a> {
	/// Item text, continuation lines appended with a space.
	text: String,
	/// Deeper lines, rendered as a nested list.
	sub:  Vec<&'a str>,
}

/// The prototype's `renderList`.
fn list(lines: &[&str]) -> Block {
	let base = lines
		.iter()
		.filter(|l| LIST_START.is_match(l))
		.map(|l| indent(l))
		.min()
		.unwrap_or(usize::MAX);
	let mut raw: Vec<RawItem> = Vec::new();
	let mut ordered = None;
	for &l in lines {
		if is_blank(l) {
			continue;
		}
		let m = LIST_ITEM.captures(l);
		match m {
			Some(m) if m[1].chars().count() <= base => {
				if ordered.is_none() {
					ordered = Some(m[2].bytes().any(|b| b.is_ascii_digit()));
				}
				raw.push(RawItem { text: m[3].to_owned(), sub: Vec::new() });
			},
			m => {
				if let Some(cur) = raw.last_mut() {
					if m.is_some() || !cur.sub.is_empty() {
						cur.sub.push(l);
					} else {
						cur.text.push(' ');
						cur.text.push_str(trim(l));
					}
				}
			},
		}
	}
	let mut tasks = false;
	let items = raw
		.into_iter()
		.map(|it| {
			let (task, text) = match TASK.captures(&it.text) {
				Some(tm) => {
					tasks = true;
					(Some(&tm[1] != " "), tm.get(2).map_or("", |g| g.as_str()).to_owned())
				},
				None => (None, it.text.clone()),
			};
			let children = if it.sub.is_empty() {
				Vec::new()
			} else {
				vec![list(&it.sub)]
			};
			ListItem { task, content: inline::parse(&text), children }
		})
		.collect();
	Block::List { ordered: ordered.unwrap_or(false), tasks, items }
}
