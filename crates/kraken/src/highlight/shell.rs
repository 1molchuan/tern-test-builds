//! The shell scanner (sh, Bash, Zsh): commands in command position,
//! keywords, assignments, `$` expansions (also inside double quotes),
//! quotes spanning lines, comments and heredocs.

use std::borrow::Cow;

use super::{Highlighter, Line, State, Token, is_word, is_word_start, resume, string_body};

/// Reserved words and the builtins that shape control flow and scope.
const KEYWORDS: &[&str] = &[
	"if", "then", "else", "elif", "fi", "case", "esac", "for", "select", "while", "until", "do",
	"done", "in", "function", "time", "coproc", "return", "break", "continue", "exit", "local",
	"export", "readonly", "declare", "typeset", "unset", "shift", "source", "alias", "eval", "exec",
	"trap", "set", "let",
];

/// Keywords a command follows.
const LEADS: &[&str] =
	&["if", "then", "else", "elif", "while", "until", "do", "time", "exec", "eval", "coproc"];

/// Tokenizes one shell line.
pub(super) fn line(hl: &mut Highlighter, line: &mut Line<'_>) {
	match &hl.state {
		State::Heredoc { end, strip } => {
			let text = if *strip {
				line.s.trim_start_matches('\t')
			} else {
				line.s
			};
			let closes = text.trim_end_matches(['\r', '\n']) == &**end;
			line.emit_rest(if closes { Token::Punct } else { Token::String });
			if closes {
				hl.state = State::Normal;
			}
			return;
		},
		State::Str { end, .. } if end.as_ref() == "\"" => {
			if !double_quoted(line) {
				return;
			}
			hl.state = State::Normal;
		},
		_ => {
			if !resume(hl, line, None) {
				return;
			}
		},
	}
	let mut command = true;
	let mut heredoc = None;
	while !line.done() {
		if line.spaces() {
			continue;
		}
		let b = line.byte();
		match b {
			b'#' if line.i == 0 || matches!(line.prev(), b' ' | b'\t' | b';' | b'(' | b'|' | b'&') => {
				line.emit_rest(Token::Comment);
			},
			b'"' => {
				line.emit(Token::String, line.i + 1);
				if !double_quoted(line) {
					hl.state = State::Str { end: Cow::Borrowed("\""), escapes: true };
				}
				command = false;
			},
			b'\'' => {
				line.emit(Token::String, line.i + 1);
				if !string_body(line, "'", false) {
					hl.state = State::Str { end: Cow::Borrowed("'"), escapes: false };
				}
				command = false;
			},
			b'$' => command = expansion(line),
			b'<' if line.at("<<") && !line.at("<<<") => heredoc = heredoc_start(line),
			b'\\' => line.emit(Token::Punct, line.char_end(line.i + 1)),
			b';' | b'|' | b'&' | b'(' | b')' | b'{' | b'`' => {
				line.emit(Token::Punct, line.i + 1);
				command = true;
			},
			_ if is_meta(b) => line.emit_char(Token::Punct),
			_ => word(line, &mut command),
		}
	}
	if let Some((end, strip)) = heredoc
		&& hl.state == State::Normal
	{
		hl.state = State::Heredoc { end, strip };
	}
}

/// Bytes that end a shell word.
const fn is_meta(b: u8) -> bool {
	b.is_ascii_whitespace()
		|| matches!(
			b,
			b';'
				| b'|' | b'&'
				| b'(' | b')'
				| b'<' | b'>'
				| b'"' | b'\''
				| b'$' | b'`'
				| b'\\' | b'{'
				| b'}'
		)
}

/// A word: a keyword, a command, an assignment (`NAME=value`), a number or
/// an argument; updates whether a command comes next.
fn word(line: &mut Line<'_>, command: &mut bool) {
	let start = line.i;
	let mut k = start;
	while k < line.len() && !is_meta(line.b[k]) {
		k = line.char_end(k);
	}
	let text = line.s;
	let w = &text[start..k];
	if *command
		&& let Some(eq) = w.find('=')
		&& eq > 0
		&& w.as_bytes()[..eq].iter().all(|&b| is_word(b))
	{
		line.emit(Token::Attr, start + eq);
		line.emit(Token::Punct, start + eq + 1);
		line.emit(Token::String, k);
		return;
	}
	let token = if KEYWORDS.contains(&w) && (*command || w == "in") {
		*command = LEADS.contains(&w) || w == "function";
		Token::Keyword
	} else if *command {
		*command = false;
		Token::Function
	} else if w.bytes().all(|b| b.is_ascii_digit()) {
		Token::Number
	} else {
		Token::Plain
	};
	line.emit(token, k);
}

/// A `$` expansion at the cursor (`$name`, `${…}`, `$1`, `$?`) as a
/// constant, or the `$(` / `$((` opening a substitution; whether a
/// command comes next.
fn expansion(line: &mut Line<'_>) -> bool {
	let n = line.peek(1);
	match n {
		b'{' => {
			let end = line.s[line.i..]
				.find('}')
				.map_or(line.len(), |k| line.i + k + 1);
			line.emit(Token::Constant, end);
		},
		b'(' => {
			let arith = line.peek(2) == b'(';
			line.emit(Token::Punct, line.i + 2 + usize::from(arith));
			return !arith;
		},
		_ if is_word_start(n) => {
			let end = line.word_end(line.i + 1, &[]);
			line.emit(Token::Constant, end);
		},
		b'0'..=b'9' | b'@' | b'*' | b'#' | b'?' | b'$' | b'!' | b'-' => {
			line.emit(Token::Constant, line.i + 2);
		},
		_ => line.emit(Token::Punct, line.i + 1),
	}
	false
}

/// A double-quoted body from the cursor through the closing quote, with
/// `\` escapes and `$` expansions; whether it closed on this line.
fn double_quoted(line: &mut Line<'_>) -> bool {
	let mut k = line.i;
	while k < line.len() {
		match line.b[k] {
			b'\\' => {
				line.emit(Token::String, k);
				line.emit(Token::Constant, line.char_end(k + 1));
				k = line.i;
			},
			b'"' => {
				line.emit(Token::String, k + 1);
				return true;
			},
			b'$'
				if is_word_start(line.at_byte(k + 1))
					|| matches!(
						line.at_byte(k + 1),
						b'{' | b'(' | b'0'..=b'9' | b'@' | b'*' | b'#' | b'?' | b'!'
					) =>
			{
				line.emit(Token::String, k);
				expansion(line);
				k = line.i;
			},
			_ => k = line.char_end(k),
		}
	}
	line.emit(Token::String, k);
	false
}

/// `<<WORD`, `<<-WORD`, `<<'WORD'`: the operator and delimiter; returns the
/// delimiter the body ends with and whether leading tabs are stripped.
fn heredoc_start(line: &mut Line<'_>) -> Option<(Box<str>, bool)> {
	let strip = line.peek(2) == b'-';
	line.emit(Token::Punct, line.i + 2 + usize::from(strip));
	line.spaces();
	let start = line.i;
	let quote = line.byte();
	let text = line.s;
	let (delim, end) = if matches!(quote, b'\'' | b'"') {
		let close = text[start + 1..]
			.find(char::from(quote))
			.map(|k| start + 1 + k)?;
		(&text[start + 1..close], close + 1)
	} else {
		let mut k = start;
		while k < line.len() && !is_meta(line.b[k]) {
			k = line.char_end(k);
		}
		(&text[start..k], k)
	};
	line.emit(Token::String, end);
	(!delim.is_empty()).then(|| (delim.into(), strip))
}
