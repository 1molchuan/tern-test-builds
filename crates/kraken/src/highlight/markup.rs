//! Markup scanners: HTML/XML (tags, attributes, comments, CDATA, entities,
//! `<script>`/`<style>` bodies highlighted as JavaScript/CSS) and Markdown
//! (block markers, inline spans, fenced code in its own language).

use std::borrow::Cow;

use super::{
	Highlighter, Lang, Line, State, Token, is_word_start, open_comment, resume, string_body,
	string_close,
};

/// Tokenizes one HTML or XML line.
pub(super) fn markup(hl: &mut Highlighter, line: &mut Line<'_>) {
	while !line.done() {
		match &hl.state {
			State::Tag { embed } => {
				let embed = *embed;
				tag_step(hl, line, embed);
			},
			State::Embed { .. } => embed_step(hl, line),
			State::Comment { .. } | State::Str { .. } => {
				if !resume(hl, line, None) {
					return;
				}
			},
			_ => text_step(hl, line),
		}
	}
}

/// One construct of element content: a comment, CDATA, declaration, tag
/// start, entity or a run of text.
fn text_step(hl: &mut Highlighter, line: &mut Line<'_>) {
	if line.at("<!--") {
		open_comment(hl, line, 4, None, Cow::Borrowed("-->"));
		return;
	}
	if line.at("<![CDATA[") {
		line.emit(Token::String, line.i + 9);
		if !string_body(line, "]]>", false) {
			hl.state = State::Str { end: Cow::Borrowed("]]>"), escapes: false };
		}
		return;
	}
	if line.at("<!") || line.at("<?") {
		let end = line.s[line.i..]
			.find('>')
			.map_or(line.len(), |k| line.i + k + 1);
		line.emit(Token::Keyword, end);
		return;
	}
	let b = line.byte();
	if b == b'<'
		&& line
			.at_byte(line.i + 1 + usize::from(line.peek(1) == b'/'))
			.is_ascii_alphabetic()
	{
		tag_open(hl, line);
		return;
	}
	if b == b'&'
		&& let Some(end) = entity_end(line)
	{
		line.emit(Token::Constant, end);
		return;
	}
	let mut k = line.char_end(line.i);
	while k < line.len() && !matches!(line.b[k], b'<' | b'&') {
		k += 1;
	}
	line.emit(Token::Plain, k);
}

/// The end of a character reference (`&amp;`, `&#x27;`) at the cursor.
fn entity_end(line: &Line<'_>) -> Option<usize> {
	let body = line.i + 1 + usize::from(line.peek(1) == b'#');
	let end = body
		+ line.b[body.min(line.len())..]
			.iter()
			.take(32)
			.take_while(|b| b.is_ascii_alphanumeric())
			.count();
	(end > body && line.at_byte(end) == b';').then_some(end + 1)
}

/// `<name` / `</name`: the element's attributes follow; an HTML `<script>`
/// or `<style>` start tag embeds its language after the `>`.
fn tag_open(hl: &mut Highlighter, line: &mut Line<'_>) {
	let closing = line.peek(1) == b'/';
	line.emit(Token::Punct, line.i + 1 + usize::from(closing));
	let end = line.word_end(line.i, b"-:.");
	let name = &line.s[line.i..end];
	let embed = if hl.lang != Lang::Html || closing {
		None
	} else if name.eq_ignore_ascii_case("script") {
		Some(Lang::JavaScript)
	} else if name.eq_ignore_ascii_case("style") {
		Some(Lang::Css)
	} else {
		None
	};
	line.emit(Token::Tag, end);
	hl.state = State::Tag { embed };
}

/// One token inside a tag: an attribute name, `=`, a value or the tag end.
fn tag_step(hl: &mut Highlighter, line: &mut Line<'_>, embed: Option<Lang>) {
	if line.spaces() {
		return;
	}
	let b = line.byte();
	match b {
		b'>' => {
			line.emit(Token::Punct, line.i + 1);
			hl.state = match embed {
				Some(lang) => State::Embed {
					inner: Some(Box::new(Highlighter::new(lang))),
					end:   Cow::Borrowed(if lang == Lang::Css {
						"</style"
					} else {
						"</script"
					}),
				},
				None => State::Normal,
			};
		},
		b'/' | b'?' if line.peek(1) == b'>' => {
			line.emit(Token::Punct, line.i + 2);
			hl.state = State::Normal;
		},
		b'"' | b'\'' => {
			let end = string_close(line, line.i, b, false).unwrap_or(line.len());
			line.emit(Token::String, end);
		},
		_ => {
			let value = line.b[..line.i]
				.iter()
				.rev()
				.find(|b| !b.is_ascii_whitespace())
				== Some(&b'=');
			let mut k = line.i;
			let ends = |k: usize| {
				let b = line.b[k];
				b.is_ascii_whitespace()
					|| matches!(b, b'=' | b'>' | b'"' | b'\'' | b'<')
					|| b == b'/' && line.at_byte(k + 1) == b'>'
			};
			while k < line.len() && !ends(k) {
				k = line.char_end(k);
			}
			if k == line.i {
				line.emit_char(Token::Punct);
			} else {
				line.emit(if value { Token::String } else { Token::Attr }, k);
			}
		},
	}
}

/// Embedded code up to its end marker (any case) or the line end.
fn embed_step(hl: &mut Highlighter, line: &mut Line<'_>) {
	let State::Embed { inner, end } = &mut hl.state else {
		return;
	};
	let needle = end.as_bytes();
	let found = line.b[line.i..]
		.windows(needle.len())
		.position(|w| w.eq_ignore_ascii_case(needle))
		.map(|k| line.i + k);
	let stop = found.unwrap_or(line.len());
	match inner {
		Some(inner) => line.embed(inner, stop),
		None => line.emit(Token::String, stop),
	}
	if found.is_some() {
		hl.state = State::Normal;
	}
}

/// Tokenizes one Markdown line.
pub(super) fn markdown(hl: &mut Highlighter, line: &mut Line<'_>) {
	if let State::Embed { inner, end } = &mut hl.state {
		if fence_closes(line.s, end) {
			line.spaces();
			line.emit_rest(Token::Punct);
			hl.state = State::Normal;
			return;
		}
		match inner {
			Some(inner) => line.embed(inner, line.len()),
			None => line.emit_rest(Token::String),
		}
		return;
	}
	if matches!(hl.state, State::Comment { .. }) {
		if resume(hl, line, None) {
			inline(hl, line);
		}
		return;
	}
	if !block(hl, line) {
		inline(hl, line);
	}
}

/// Whether `s` closes a fence opened by `fence` (at least as many of the
/// same char, indented under 4 columns, nothing after).
fn fence_closes(s: &str, fence: &str) -> bool {
	let t = s.trim_start_matches(' ');
	let c = fence.as_bytes()[0];
	let run = t.bytes().take_while(|&b| b == c).count();
	s.len() - t.len() < 4 && run >= fence.len() && t[run..].trim().is_empty()
}

/// Block markers at the line start (fences, headings, rules, quotes, list
/// items); whether the line is done.
fn block(hl: &mut Highlighter, line: &mut Line<'_>) -> bool {
	let lead = line.skip_spaces(0);
	if lead >= 4 {
		return false;
	}
	line.emit(Token::Plain, lead);
	let text = line.s;
	let rest = &text[lead..];
	if (rest.starts_with("```") || rest.starts_with("~~~")) && fence_open(hl, line, rest) {
		return true;
	}
	let hashes = rest.bytes().take_while(|&b| b == b'#').count();
	if (1..=6).contains(&hashes) && matches!(rest.as_bytes().get(hashes), None | Some(b' ' | b'\t'))
	{
		line.emit_rest(Token::Keyword);
		return true;
	}
	if is_rule(rest) {
		line.emit_rest(Token::Punct);
		return true;
	}
	while line.byte() == b'>' {
		line.emit(Token::Punct, line.i + 1);
		line.spaces();
	}
	let b = line.byte();
	let digits = line.b[line.i..]
		.iter()
		.take_while(|b| b.is_ascii_digit())
		.count();
	let marker = if matches!(b, b'-' | b'*' | b'+') {
		1
	} else if (1..=9).contains(&digits) && matches!(line.peek(digits), b'.' | b')') {
		digits + 1
	} else {
		0
	};
	if marker > 0 && matches!(line.peek(marker), 0 | b' ' | b'\t') {
		line.emit(Token::Punct, line.i + marker);
		line.spaces();
		if line.at("[ ]") || line.at("[x]") || line.at("[X]") {
			line.emit(Token::Punct, line.i + 3);
		}
	}
	false
}

/// Opens a code fence (`rest` starts with three backticks or tildes);
/// `false` for a backtick run with backticks in its info string (inline
/// code).
fn fence_open(hl: &mut Highlighter, line: &mut Line<'_>, rest: &str) -> bool {
	let c = rest.as_bytes()[0];
	let run = rest.bytes().take_while(|&b| b == c).count();
	let info = rest[run..].trim();
	if c == b'`' && info.contains('`') {
		return false;
	}
	line.emit(Token::Punct, line.i + run);
	line.spaces();
	line.emit_rest(Token::Attr);
	let name = info
		.trim_start_matches(['{', '.'])
		.split(|c: char| c.is_whitespace() || matches!(c, ',' | '{' | '}'))
		.next()
		.unwrap_or("");
	hl.state = State::Embed {
		inner: Lang::from_name(name).map(|lang| Box::new(Highlighter::new(lang))),
		end:   Cow::Owned(rest[..run].to_owned()),
	};
	true
}

/// A thematic break or setext underline: three or more of one of `-`,
/// `=`, `*`, `_`, spaces allowed.
fn is_rule(rest: &str) -> bool {
	let marks: Vec<u8> = rest.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
	marks.len() >= 3
		&& matches!(marks[0], b'-' | b'=' | b'*' | b'_')
		&& marks.iter().all(|&b| b == marks[0])
}

/// Inline spans: escapes, code, emphasis, links, autolinks, HTML.
fn inline(hl: &mut Highlighter, line: &mut Line<'_>) {
	while !line.done() {
		let i = line.i;
		match line.byte() {
			b'\\' if line.peek(1).is_ascii_punctuation() => line.emit(Token::Punct, i + 2),
			b'`' => code_span(line),
			b'*' | b'_' => emphasis(line, Token::Type, Token::Constant),
			b'~' if line.peek(1) == b'~' => emphasis(line, Token::Comment, Token::Comment),
			b'!' if line.peek(1) == b'[' && link(line, i + 1) => {},
			b'[' if link(line, i) => {},
			b'<' if line.at("<!--") => open_comment(hl, line, 4, None, Cow::Borrowed("-->")),
			b'<' => angle(line),
			_ => {
				let mut k = line.char_end(i);
				while k < line.len()
					&& !matches!(line.b[k], b'\\' | b'`' | b'*' | b'_' | b'~' | b'!' | b'[' | b'<')
				{
					k += 1;
				}
				line.emit(Token::Plain, k);
			},
		}
	}
}

/// An inline code span closed by the same backtick run (or the run itself
/// as text).
fn code_span(line: &mut Line<'_>) {
	let run = line.b[line.i..].iter().take_while(|&&b| b == b'`').count();
	let fence = &line.s[line.i..line.i + run];
	match line.s[line.i + run..].find(fence) {
		Some(k) => line.emit(Token::String, line.i + run + k + run),
		None => line.emit(Token::Plain, line.i + run),
	}
}

/// `*em*` / `_em_` as `single`, `**strong**` / `__strong__` / `~~del~~` as
/// `double`; an unmatched or intraword `_` delimiter is text.
fn emphasis(line: &mut Line<'_>, single: Token, double: Token) {
	let c = line.byte();
	let run = line.b[line.i..].iter().take_while(|&&b| b == c).count();
	let len = if c == b'~' { 2 } else { run.min(2) };
	let intraword = c == b'_' && line.prev().is_ascii_alphanumeric();
	let opens = !intraword && !matches!(line.at_byte(line.i + len), 0 | b' ' | b'\t');
	let delim = &line.b[line.i..line.i + len];
	let close = opens
		.then(|| {
			(line.i + len + 1..line.len()).find(|&k| {
				line.b[k..].starts_with(delim)
					&& !line.b[k - 1].is_ascii_whitespace()
					&& line.at_byte(k + len) != c
					&& !(c == b'_' && line.at_byte(k + len).is_ascii_alphanumeric())
			})
		})
		.flatten();
	match close {
		Some(k) => line.emit(if len == 2 { double } else { single }, k + len),
		None => line.emit(Token::Plain, line.i + run),
	}
}

/// A link or image (`[text](url)`, `[text][ref]`) whose `[` is at `open`
/// (the cursor is on it or on the image's `!`); whether one was found.
fn link(line: &mut Line<'_>, open: usize) -> bool {
	let Some(close) = line.s[open..].find(']').map(|k| open + k) else {
		return false;
	};
	let (end_char, target_token) = match line.at_byte(close + 1) {
		b'(' => (')', Token::String),
		b'[' => (']', Token::Attr),
		_ => return false,
	};
	let Some(end) = line.s[close + 2..].find(end_char).map(|k| close + 2 + k) else {
		return false;
	};
	line.emit(Token::Punct, open + 1);
	line.emit(Token::Function, close);
	line.emit(Token::Punct, close + 2);
	line.emit(target_token, end);
	line.emit(Token::Punct, end + 1);
	true
}

/// `<…>`: an autolink (a string) or inline HTML (a tag); a lone `<` is
/// text.
fn angle(line: &mut Line<'_>) {
	let n = line.peek(1);
	let close = line.s[line.i..].find('>').map(|k| line.i + k + 1);
	match close {
		Some(end) if is_word_start(n) || n == b'/' => {
			let inner = &line.s[line.i + 1..end - 1];
			let autolink = inner.contains("://") || inner.starts_with("mailto:");
			line.emit(if autolink { Token::String } else { Token::Tag }, end);
		},
		_ => line.emit(Token::Plain, line.i + 1),
	}
}
