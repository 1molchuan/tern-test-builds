//! Scanners for data and style languages: JSON (keys vs values, JSONC
//! comments), TOML (tables, keys, multi-line strings, dates), YAML (keys,
//! typed scalars, anchors, flow collections, block scalars) and CSS
//! (selectors vs declarations, units, colors, at-rules).

use std::borrow::Cow;

use super::{
	Highlighter, Line, State, Token, is_word, is_word_start, number, open_comment, resume,
	string_body, string_close,
};

/// Tokenizes one JSON line.
pub(super) fn json(hl: &mut Highlighter, line: &mut Line<'_>) {
	if !resume(hl, line, None) {
		return;
	}
	while !line.done() {
		if line.spaces() {
			continue;
		}
		let b = line.byte();
		match b {
			b'"' => {
				let close = string_close(line, line.i, b'"', true);
				if let Some(close) = close.filter(|&c| line.at_byte(line.skip_spaces(c)) == b':') {
					line.emit(Token::Attr, close);
				} else {
					line.emit(Token::String, line.i + 1);
					string_body(line, "\"", true);
				}
			},
			b'/' if line.peek(1) == b'/' => line.emit_rest(Token::Comment),
			b'/' if line.peek(1) == b'*' => open_comment(hl, line, 2, None, Cow::Borrowed("*/")),
			b'-' if line.peek(1).is_ascii_digit() => {
				line.emit(Token::Number, line.i + 1);
				number(line);
			},
			b'0'..=b'9' => number(line),
			_ if is_word_start(b) => {
				let end = line.word_end(line.i, &[]);
				let token = if matches!(&line.s[line.i..end], "true" | "false" | "null") {
					Token::Constant
				} else {
					Token::Plain
				};
				line.emit(token, end);
			},
			_ => line.emit_char(Token::Punct),
		}
	}
}

/// Tokenizes one TOML line.
pub(super) fn toml(hl: &mut Highlighter, line: &mut Line<'_>) {
	if !resume(hl, line, None) {
		return;
	}
	line.spaces();
	if line.byte() == b'[' {
		table_header(line);
	}
	while !line.done() {
		if line.spaces() {
			continue;
		}
		let b = line.byte();
		let n = line.peek(1);
		match b {
			b'#' => line.emit_rest(Token::Comment),
			b'"' | b'\'' => toml_string(hl, line),
			b'0'..=b'9' => toml_number(line),
			b'+' | b'-' if n.is_ascii_digit() => toml_number(line),
			_ if is_word_start(b) || b == b'-' => {
				let end = line.word_end(line.i, b"-");
				let token = if is_toml_key(line, end) {
					Token::Attr
				} else {
					match &line.s[line.i..end] {
						"true" | "false" => Token::Constant,
						"inf" | "nan" => Token::Number,
						_ => Token::Plain,
					}
				};
				line.emit(token, end);
			},
			_ => line.emit_char(Token::Punct),
		}
	}
}

/// A `[table]` / `[[array.table]]` header: brackets and the dotted name.
fn table_header(line: &mut Line<'_>) {
	let double = line.peek(1) == b'[';
	let open = line.i + 1 + usize::from(double);
	line.emit(Token::Punct, open);
	let close = if double { "]]" } else { "]" };
	let end = line.s[open..].find(close).map_or(line.len(), |k| open + k);
	line.emit(Token::Type, end);
	line.emit(Token::Punct, end + close.len());
}

/// Whether the word or quoted key ending at `end` is a key: `=` or a dotted
/// key's `.` follows.
fn is_toml_key(line: &Line<'_>, end: usize) -> bool {
	matches!(line.at_byte(line.skip_spaces(end)), b'=' | b'.')
}

/// A TOML string (basic `"…"`, literal `'…'`, or their multi-line triple
/// forms) or a quoted key.
fn toml_string(hl: &mut Highlighter, line: &mut Line<'_>) {
	let quote = line.byte();
	let escapes = quote == b'"';
	let (open, close): (usize, &'static str) = match (line.at("\"\"\""), line.at("'''")) {
		(true, _) => (3, "\"\"\""),
		(_, true) => (3, "'''"),
		_ if escapes => (1, "\""),
		_ => (1, "'"),
	};
	if open == 1
		&& let Some(end) =
			string_close(line, line.i, quote, escapes).filter(|&e| is_toml_key(line, e))
	{
		line.emit(Token::Attr, end);
		return;
	}
	line.emit(Token::String, line.i + open);
	if !string_body(line, close, escapes) && open == 3 {
		hl.state = State::Str { end: Cow::Borrowed(close), escapes };
	}
}

/// A TOML number, date or time (`1_000`, `0xff`, `6.02e23`,
/// `1979-05-27T07:32:00Z`).
fn toml_number(line: &mut Line<'_>) {
	let mut k = line.i + 1;
	while k < line.len()
		&& (line.b[k].is_ascii_alphanumeric()
			|| matches!(line.b[k], b'_' | b':' | b'.' | b'+' | b'-'))
	{
		k += 1;
	}
	line.emit(Token::Number, k);
}

/// Tokenizes one YAML line.
pub(super) fn yaml(hl: &mut Highlighter, line: &mut Line<'_>) {
	if let State::Scalar { indent } = hl.state {
		let lead = line.skip_spaces(0);
		if lead == line.len() || lead > indent {
			line.emit_rest(Token::String);
			return;
		}
		hl.state = State::Normal;
	}
	if !resume(hl, line, None) {
		return;
	}
	if (line.at("---") || line.at("...")) && matches!(line.peek(3), 0 | b' ' | b'\t' | b'\r' | b'\n')
	{
		line.emit(Token::Punct, 3);
	}
	let indent = line.skip_spaces(0);
	let mut key = true;
	let mut flow = 0_u32;
	while !line.done() {
		if line.spaces() {
			continue;
		}
		let b = line.byte();
		let after_space = line.i == 0 || line.prev().is_ascii_whitespace();
		match b {
			b'#' if after_space => line.emit_rest(Token::Comment),
			b'-' | b'?' if flow == 0 && matches!(line.peek(1), 0 | b' ' | b'\t' | b'\r' | b'\n') => {
				line.emit(Token::Punct, line.i + 1);
				key = true;
			},
			b'[' | b'{' => {
				flow += 1;
				key = b == b'{';
				line.emit(Token::Punct, line.i + 1);
			},
			b']' | b'}' => {
				flow = flow.saturating_sub(1);
				line.emit(Token::Punct, line.i + 1);
			},
			b',' if flow > 0 => {
				key = true;
				line.emit(Token::Punct, line.i + 1);
			},
			b'|' | b'>' if flow == 0 && block_header(line).is_some() => {
				let end = block_header(line).unwrap_or(line.i + 1);
				line.emit(Token::Punct, end);
				hl.state = State::Scalar { indent };
			},
			_ => {
				if key && let Some(colon) = yaml_key(line, flow > 0) {
					let mut end = colon;
					while end > line.i && line.b[end - 1].is_ascii_whitespace() {
						end -= 1;
					}
					line.emit(Token::Attr, end);
					line.emit(Token::Plain, colon);
					line.emit(Token::Punct, colon + 1);
				} else {
					yaml_value(hl, line, flow > 0);
				}
				key = false;
			},
		}
	}
}

/// The end of a block scalar header (`|`, `>-`, `|2+`) at the cursor, when
/// only spaces or a comment follow it.
fn block_header(line: &Line<'_>) -> Option<usize> {
	let mut k = line.i + 1;
	while matches!(line.at_byte(k), b'-' | b'+' | b'0'..=b'9') {
		k += 1;
	}
	let rest = line.skip_spaces(k);
	(rest == line.len() || line.at_byte(rest) == b'#' && rest > k).then_some(k)
}

/// A mapping separator: `:` followed by whitespace or the line end (or a
/// flow terminator inside `[…]`/`{…}`).
const fn yaml_sep(b: u8, flow: bool) -> bool {
	matches!(b, 0 | b' ' | b'\t' | b'\r' | b'\n') || flow && matches!(b, b',' | b']' | b'}')
}

/// The offset of the `:` ending a mapping key at the cursor, if there is
/// one.
fn yaml_key(line: &Line<'_>, flow: bool) -> Option<usize> {
	let b = line.byte();
	if b == b'"' || b == b'\'' {
		let close = string_close(line, line.i, b, b == b'"')?;
		let colon = line.skip_spaces(close);
		return (line.at_byte(colon) == b':' && yaml_sep(line.at_byte(colon + 1), flow))
			.then_some(colon);
	}
	if matches!(b, b'[' | b'{' | b'&' | b'*' | b'!' | b'|' | b'>' | b'%' | b'@' | b'`' | b'#') {
		return None;
	}
	let mut k = line.i;
	while k < line.len() {
		let c = line.b[k];
		if c == b':' && yaml_sep(line.at_byte(k + 1), flow) {
			return Some(k);
		}
		if c == b'#' && k > line.i && line.b[k - 1].is_ascii_whitespace()
			|| flow && matches!(c, b',' | b'[' | b']' | b'{' | b'}')
		{
			return None;
		}
		k = line.char_end(k);
	}
	None
}

/// A YAML value: a quoted string, anchor, alias, tag or plain scalar.
fn yaml_value(hl: &mut Highlighter, line: &mut Line<'_>, flow: bool) {
	let b = line.byte();
	match b {
		b'"' | b'\'' => {
			let (end, escapes) = if b == b'"' {
				("\"", true)
			} else {
				("'", false)
			};
			line.emit(Token::String, line.i + 1);
			if !string_body(line, end, escapes) {
				hl.state = State::Str { end: Cow::Borrowed(end), escapes };
			}
		},
		b'&' | b'*' if is_word(line.peek(1)) => {
			let end = line.word_end(line.i + 1, b"-.");
			line.emit(Token::Type, end);
		},
		b'!' => {
			let mut k = line.i + 1;
			while k < line.len() && !line.b[k].is_ascii_whitespace() {
				k = line.char_end(k);
			}
			line.emit(Token::Type, k);
		},
		_ => {
			let start = line.i;
			let mut k = start;
			while k < line.len() {
				let c = line.b[k];
				if c == b'#' && k > start && line.b[k - 1].is_ascii_whitespace()
					|| flow && matches!(c, b',' | b']' | b'}')
				{
					break;
				}
				k = line.char_end(k);
			}
			while k > start && line.b[k - 1].is_ascii_whitespace() {
				k -= 1;
			}
			let k = k.max(line.char_end(start));
			line.emit(scalar_token(&line.s[start..k]), k);
		},
	}
}

/// The token of a plain YAML scalar: booleans and nulls are constants,
/// numbers numbers, anything else a string.
fn scalar_token(v: &str) -> Token {
	match v {
		"true" | "True" | "TRUE" | "false" | "False" | "FALSE" | "yes" | "Yes" | "YES" | "no"
		| "No" | "NO" | "on" | "On" | "ON" | "off" | "Off" | "OFF" | "null" | "Null" | "NULL"
		| "~" => Token::Constant,
		_ if is_yaml_number(v) => Token::Number,
		_ => Token::String,
	}
}

/// Whether `v` is a YAML int or float (`12`, `-1.5e3`, `0x1f`, `0o17`,
/// `.inf`, `.nan`).
fn is_yaml_number(v: &str) -> bool {
	let t = v.strip_prefix(['+', '-']).unwrap_or(v);
	if matches!(t, ".inf" | ".Inf" | ".INF" | ".nan" | ".NaN" | ".NAN") {
		return true;
	}
	if let Some(hex) = t.strip_prefix("0x") {
		return !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit() || b == b'_');
	}
	if let Some(oct) = t.strip_prefix("0o") {
		return !oct.is_empty() && oct.bytes().all(|b| matches!(b, b'0'..=b'7' | b'_'));
	}
	let b = t.as_bytes();
	let (mut digits, mut dot, mut exp) = (false, false, false);
	let mut k = 0;
	while k < b.len() {
		match b[k] {
			b'0'..=b'9' => digits = true,
			b'_' => {},
			b'.' if !dot && !exp => dot = true,
			b'e' | b'E' if digits && !exp => {
				exp = true;
				if matches!(b.get(k + 1), Some(b'+' | b'-')) {
					k += 1;
				}
			},
			_ => return false,
		}
		k += 1;
	}
	digits
}

/// Tokenizes one CSS (SCSS, Less) line.
pub(super) fn css(hl: &mut Highlighter, line: &mut Line<'_>) {
	if !resume(hl, line, None) {
		return;
	}
	let mut decl = hl.depth > 0 && !line.s[line.i..].contains('{');
	let mut value = false;
	let mut bracket = false;
	while !line.done() {
		if line.spaces() {
			continue;
		}
		let (b, n) = (line.byte(), line.peek(1));
		match b {
			b'/' if n == b'*' => open_comment(hl, line, 2, None, Cow::Borrowed("*/")),
			b'/' if n == b'/' && (line.i == 0 || line.prev().is_ascii_whitespace()) => {
				line.emit_rest(Token::Comment);
			},
			b'"' | b'\'' => {
				line.emit(Token::String, line.i + 1);
				string_body(line, if b == b'"' { "\"" } else { "'" }, true);
			},
			b'{' => {
				hl.depth += 1;
				(decl, value) = (true, false);
				line.emit(Token::Punct, line.i + 1);
			},
			b'}' => {
				hl.depth = hl.depth.saturating_sub(1);
				(decl, value) = (false, false);
				line.emit(Token::Punct, line.i + 1);
			},
			b';' => {
				value = false;
				line.emit(Token::Punct, line.i + 1);
			},
			b':' if decl && !value => {
				value = true;
				line.emit(Token::Punct, line.i + 1);
			},
			b':' if !decl => {
				let name = line.i + 1 + usize::from(n == b':');
				let end = line.word_end(name, b"-");
				line.emit(
					if end > name {
						Token::Keyword
					} else {
						Token::Punct
					},
					end.max(line.i + 1),
				);
			},
			b'@' | b'!' if is_word_start(n) => {
				let end = line.word_end(line.i + 1, b"-");
				line.emit(Token::Keyword, end);
				if b == b'@' {
					(decl, value) = (true, false);
				}
			},
			b'#' if is_word(n) || n == b'-' => {
				let end = line.word_end(line.i + 1, b"-");
				line.emit(if decl { Token::Number } else { Token::Constant }, end);
			},
			b'.' if n.is_ascii_digit() => css_number(line),
			b'.' if !decl && (is_word_start(n) || n == b'-') => {
				let end = line.word_end(line.i + 1, b"-");
				line.emit(Token::Type, end);
			},
			b'0'..=b'9' => css_number(line),
			b'-' | b'+' if n.is_ascii_digit() || n == b'.' && line.peek(2).is_ascii_digit() => {
				css_number(line);
			},
			b'[' | b']' => {
				bracket = b == b'[';
				line.emit(Token::Punct, line.i + 1);
			},
			_ if is_word_start(b) || b == b'-' && (is_word_start(n) || n == b'-') => {
				let end = line.word_end(line.i, b"-");
				let token = if line.at_byte(end) == b'(' {
					Token::Function
				} else if bracket || decl && !value && line.at_byte(line.skip_spaces(end)) == b':' {
					Token::Attr
				} else if decl {
					Token::Constant
				} else {
					Token::Tag
				};
				line.emit(token, end);
			},
			_ => line.emit_char(Token::Punct),
		}
	}
}

/// A CSS number with its sign and unit (`-1.5em`, `50%`, `.5s`).
fn css_number(line: &mut Line<'_>) {
	let mut k = line.i + usize::from(matches!(line.byte(), b'-' | b'+'));
	while k < line.len() && (line.b[k].is_ascii_digit() || line.b[k] == b'.') {
		k += 1;
	}
	if line.at_byte(k) == b'%' {
		k += 1;
	} else {
		while k < line.len() && line.b[k].is_ascii_alphabetic() {
			k += 1;
		}
	}
	line.emit(Token::Number, k);
}
