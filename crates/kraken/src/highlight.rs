//! Syntax highlighting for the file and diff views.
//!
//! [`language`] picks a [`Lang`] from a path and a [`Highlighter`]
//! tokenizes a file line by line, carrying block comments, multi-line
//! strings, heredocs, YAML block scalars and embedded code (Markdown
//! fences, HTML `<script>`/`<style>`) from one line to the next.
//!
//! Hand-written scanners, no regexes: each line is one left-to-right pass.
//! [`Highlighter::line`] returns byte ranges on char boundaries that cover
//! the whole line in order, adjacent spans of the same token merged.
//!
//! Markup languages reuse the code tokens: Markdown headings are
//! [`Token::Keyword`], bold [`Token::Constant`], emphasis [`Token::Type`],
//! inline code and fence bodies without a known language [`Token::String`],
//! link text [`Token::Function`]; HTML/XML elements are [`Token::Tag`] and
//! their attributes [`Token::Attr`].

mod code;
mod data;
mod markup;
mod shell;

use std::{borrow::Cow, ops::Range};

/// A language the [`Highlighter`] knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lang {
	/// Rust.
	Rust,
	/// JavaScript.
	JavaScript,
	/// JavaScript with JSX elements.
	Jsx,
	/// TypeScript.
	TypeScript,
	/// TypeScript with JSX elements.
	Tsx,
	/// Python.
	Python,
	/// Go.
	Go,
	/// C.
	C,
	/// C++.
	Cpp,
	/// Java.
	Java,
	/// Kotlin.
	Kotlin,
	/// Swift.
	Swift,
	/// Ruby.
	Ruby,
	/// POSIX shell, Bash and Zsh.
	Shell,
	/// TOML.
	Toml,
	/// YAML.
	Yaml,
	/// JSON (comments allowed, as in JSONC).
	Json,
	/// CSS, SCSS and Less.
	Css,
	/// HTML.
	Html,
	/// XML (SVG, plists, …).
	Xml,
	/// Markdown.
	Markdown,
	/// SQL.
	Sql,
	/// Lua.
	Lua,
	/// Zig.
	Zig,
	/// Dart.
	Dart,
}

impl Lang {
	/// The language of a file extension (without the dot, any case).
	pub fn from_extension(ext: &str) -> Option<Self> {
		Some(match ext.to_ascii_lowercase().as_str() {
			"rs" => Self::Rust,
			"js" | "mjs" | "cjs" => Self::JavaScript,
			"jsx" => Self::Jsx,
			"ts" | "mts" | "cts" => Self::TypeScript,
			"tsx" => Self::Tsx,
			"py" | "pyi" | "pyw" => Self::Python,
			"go" => Self::Go,
			"c" | "h" => Self::C,
			"cc" | "cpp" | "cxx" | "c++" | "hpp" | "hh" | "hxx" | "h++" | "ipp" | "inl" | "mm" => {
				Self::Cpp
			},
			"java" => Self::Java,
			"kt" | "kts" => Self::Kotlin,
			"swift" => Self::Swift,
			"rb" | "rake" | "gemspec" | "ru" => Self::Ruby,
			"sh" | "bash" | "zsh" | "ksh" | "fish" | "command" => Self::Shell,
			"toml" => Self::Toml,
			"yml" | "yaml" => Self::Yaml,
			"json" | "jsonc" | "json5" | "geojson" | "webmanifest" => Self::Json,
			"css" | "scss" | "less" => Self::Css,
			"html" | "htm" | "xhtml" | "vue" | "svelte" => Self::Html,
			"xml" | "svg" | "plist" | "xsd" | "xsl" | "xslt" | "csproj" | "storyboard" | "xib" => {
				Self::Xml
			},
			"md" | "markdown" | "mdx" => Self::Markdown,
			"sql" => Self::Sql,
			"lua" => Self::Lua,
			"zig" => Self::Zig,
			"dart" => Self::Dart,
			_ => return None,
		})
	}

	/// The language a short name means: a Markdown fence info string
	/// (`rust`, `py`, `c++`, `console` …) or any extension.
	pub fn from_name(name: &str) -> Option<Self> {
		Some(match name.to_ascii_lowercase().as_str() {
			"rust" => Self::Rust,
			"javascript" | "node" => Self::JavaScript,
			"typescript" => Self::TypeScript,
			"python" | "python3" | "py3" => Self::Python,
			"golang" => Self::Go,
			"objc" | "objective-c" => Self::C,
			"cplusplus" | "objective-c++" => Self::Cpp,
			"kotlin" => Self::Kotlin,
			"ruby" => Self::Ruby,
			"shell" | "console" | "shellsession" | "sh-session" | "terminal" => Self::Shell,
			"html5" => Self::Html,
			"postgres" | "postgresql" | "mysql" | "sqlite" | "psql" => Self::Sql,
			"yaml-frontmatter" => Self::Yaml,
			name => return Self::from_extension(name),
		})
	}
}

/// The language of the file at `path` (by extension or well-known name).
pub fn language(path: &str) -> Option<Lang> {
	let file = path
		.rsplit(['/', '\\'])
		.next()
		.unwrap_or(path)
		.to_ascii_lowercase();
	match file.as_str() {
		".bashrc" | ".bash_profile" | ".bash_aliases" | ".zshrc" | ".zprofile" | ".zshenv"
		| ".profile" | ".envrc" => return Some(Lang::Shell),
		"gemfile" | "rakefile" | "podfile" | "brewfile" | "vagrantfile" => return Some(Lang::Ruby),
		"cargo.lock" | "pipfile" | "poetry.lock" | "uv.lock" => return Some(Lang::Toml),
		".prettierrc" | ".eslintrc" | ".babelrc" | "tsconfig.json" => return Some(Lang::Json),
		_ => {},
	}
	Lang::from_extension(file.rsplit_once('.')?.1)
}

/// What a span of source is, for coloring.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Token {
	/// A reserved word (`fn`, `if`, `SELECT`), a Markdown heading.
	Keyword,
	/// A type name or builtin type, a Rust lifetime, a TOML table header.
	Type,
	/// A string or char literal, heredoc or block scalar body.
	String,
	/// A numeric literal (with its suffix or unit).
	Number,
	/// A comment.
	Comment,
	/// A called or defined function, a macro, a shell command.
	Function,
	/// `true`/`null`/`None`, `ALL_CAPS` names, string escapes, symbols,
	/// shell variables, HTML entities.
	Constant,
	/// Operators, brackets and separators.
	Punct,
	/// Attributes, decorators, annotations, preprocessor directives, object
	/// keys (JSON, TOML, YAML), CSS properties, markup attributes.
	Attr,
	/// A markup element name (HTML, XML, JSX), a CSS type selector.
	Tag,
	/// Anything else: identifiers, whitespace, text.
	Plain,
}

impl Token {
	/// Lowercase name, for style classes (`tok-keyword` …).
	pub const fn name(self) -> &'static str {
		match self {
			Self::Keyword => "keyword",
			Self::Type => "type",
			Self::String => "string",
			Self::Number => "number",
			Self::Comment => "comment",
			Self::Function => "function",
			Self::Constant => "constant",
			Self::Punct => "punct",
			Self::Attr => "attr",
			Self::Tag => "tag",
			Self::Plain => "plain",
		}
	}
}

/// Tokenizes one file line by line; feed every line in order (the state
/// carries constructs spanning lines). Clone it to checkpoint a position.
#[derive(Clone, Debug, PartialEq)]
pub struct Highlighter {
	/// The language.
	lang:  Lang,
	/// What the previous line left open.
	state: State,
	/// Brace nesting (CSS: declarations vs selectors).
	depth: u32,
}

/// A construct left open at the end of a line.
#[derive(Clone, Debug, PartialEq)]
enum State {
	/// Nothing open.
	Normal,
	/// A block comment closing with `end`, `depth` levels deep (nesting
	/// languages).
	Comment { end: Cow<'static, str>, depth: u32 },
	/// A string closing with `end`.
	Str { end: Cow<'static, str>, escapes: bool },
	/// Whole comment lines until one starting with `end` (Ruby `=begin`).
	Lines { end: &'static str },
	/// Inside a markup tag's attributes; `embed` is the language of the
	/// element body (`<script>`, `<style>`).
	Tag { embed: Option<Lang> },
	/// Inside JSX: the open tags, element bodies and `{…}` expressions,
	/// innermost last (never empty).
	Jsx(Vec<JsxFrame>),
	/// Embedded code closing with `end`: a Markdown fence (at a line start;
	/// `inner` is `None` for an unknown language) or an HTML raw-text
	/// element (anywhere, any case).
	Embed { inner: Option<Box<Highlighter>>, end: Cow<'static, str> },
	/// A YAML block scalar: lines indented deeper than `indent`.
	Scalar { indent: usize },
	/// A shell heredoc closing with the line `end` (leading tabs stripped
	/// with `strip`).
	Heredoc { end: Box<str>, strip: bool },
}

/// One level of JSX nesting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JsxFrame {
	/// A tag's attributes (`closing` for `</name>`).
	Tag { closing: bool },
	/// An element's children (text and nested elements).
	Children,
	/// A `{…}` expression, `braces` levels of `{` open.
	Expr { braces: u32 },
}

impl Highlighter {
	/// A highlighter at the start of a `lang` file.
	pub const fn new(lang: Lang) -> Self {
		Self { lang, state: State::Normal, depth: 0 }
	}

	/// The language.
	pub const fn lang(&self) -> Lang {
		self.lang
	}

	/// Tokenizes the next line (without or with its line break): ordered
	/// byte ranges covering all of `text`.
	pub fn line(&mut self, text: &str) -> Vec<(Token, Range<usize>)> {
		let mut line = Line::new(text);
		match self.lang {
			Lang::Shell => shell::line(self, &mut line),
			Lang::Json => data::json(self, &mut line),
			Lang::Toml => data::toml(self, &mut line),
			Lang::Yaml => data::yaml(self, &mut line),
			Lang::Css => data::css(self, &mut line),
			Lang::Html | Lang::Xml => markup::markup(self, &mut line),
			Lang::Markdown => markup::markdown(self, &mut line),
			_ => code::line(self, &mut line),
		}
		line.finish()
	}
}

/// A cursor over one line collecting its spans.
struct Line<'a> {
	/// The text.
	s:     &'a str,
	/// The text's bytes.
	b:     &'a [u8],
	/// Everything before this offset is emitted.
	i:     usize,
	/// Emitted spans.
	spans: Vec<(Token, Range<usize>)>,
}

impl<'a> Line<'a> {
	/// A cursor at the start of `s`.
	const fn new(s: &'a str) -> Self {
		Self { s, b: s.as_bytes(), i: 0, spans: Vec::new() }
	}

	/// The line's length in bytes.
	const fn len(&self) -> usize {
		self.b.len()
	}

	/// Everything is emitted.
	const fn done(&self) -> bool {
		self.i >= self.b.len()
	}

	/// The byte at the cursor (`0` at the end).
	fn byte(&self) -> u8 {
		self.at_byte(self.i)
	}

	/// The byte at `k` (`0` past the end).
	fn at_byte(&self, k: usize) -> u8 {
		self.b.get(k).copied().unwrap_or(0)
	}

	/// The byte `k` after the cursor (`0` past the end).
	fn peek(&self, k: usize) -> u8 {
		self.at_byte(self.i + k)
	}

	/// The byte before the cursor (`0` at the start).
	fn prev(&self) -> u8 {
		self.i.checked_sub(1).map_or(0, |k| self.b[k])
	}

	/// Whether the text at the cursor starts with `pat`.
	fn at(&self, pat: &str) -> bool {
		self.b[self.i.min(self.len())..].starts_with(pat.as_bytes())
	}

	/// Whether only whitespace precedes the cursor.
	fn line_start(&self) -> bool {
		self.b[..self.i].iter().all(u8::is_ascii_whitespace)
	}

	/// The end of the char starting at `k`.
	fn char_end(&self, k: usize) -> usize {
		(k + utf8_len(self.at_byte(k))).min(self.len())
	}

	/// Emits the cursor up to `end` as `token`.
	fn emit(&mut self, token: Token, end: usize) {
		let end = end.min(self.len());
		if end > self.i {
			self.push(token, self.i..end);
			self.i = end;
		}
	}

	/// Emits the one char at the cursor as `token`.
	fn emit_char(&mut self, token: Token) {
		self.emit(token, self.char_end(self.i));
	}

	/// Emits the rest of the line as `token`.
	fn emit_rest(&mut self, token: Token) {
		self.emit(token, self.len());
	}

	/// Emits a run of whitespace at the cursor as plain; whether there was
	/// any.
	fn spaces(&mut self) -> bool {
		let end = self.skip_spaces(self.i);
		let any = end > self.i;
		self.emit(Token::Plain, end);
		any
	}

	/// The first non-whitespace offset at or after `k`.
	const fn skip_spaces(&self, mut k: usize) -> usize {
		while k < self.len() && self.b[k].is_ascii_whitespace() {
			k += 1;
		}
		k
	}

	/// The end of a word starting at `k` (word bytes plus `extra`).
	fn word_end(&self, mut k: usize, extra: &[u8]) -> usize {
		while k < self.len() && (is_word(self.b[k]) || extra.contains(&self.b[k])) {
			k += 1;
		}
		k
	}

	/// Appends a span, merging it into the previous one of the same token.
	fn push(&mut self, token: Token, range: Range<usize>) {
		if let Some(last) = self.spans.last_mut()
			&& last.0 == token
			&& last.1.end == range.start
		{
			last.1.end = range.end;
		} else {
			self.spans.push((token, range));
		}
	}

	/// Emits the cursor up to `end` tokenized by `inner` (embedded code).
	fn embed(&mut self, inner: &mut Highlighter, end: usize) {
		let start = self.i;
		for (token, range) in inner.line(&self.s[start..end]) {
			self.push(token, range.start + start..range.end + start);
		}
		self.i = end;
	}

	/// The spans, the unscanned rest as plain.
	fn finish(mut self) -> Vec<(Token, Range<usize>)> {
		self.emit_rest(Token::Plain);
		self.spans
	}
}

/// Byte length of the UTF-8 sequence led by `b` (1 for continuation or
/// invalid bytes, which a `&str` never starts a char with).
const fn utf8_len(b: u8) -> usize {
	match b {
		0xc0..=0xdf => 2,
		0xe0..=0xef => 3,
		0xf0..=0xff => 4,
		_ => 1,
	}
}

/// Identifier bytes: ASCII alphanumerics, `_` and all non-ASCII bytes (so
/// Unicode identifiers stay whole and spans end on char boundaries).
const fn is_word(b: u8) -> bool {
	b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

/// Bytes that can start an identifier.
const fn is_word_start(b: u8) -> bool {
	b.is_ascii_alphabetic() || b == b'_' || b >= 0x80
}

/// Scans a string body from the cursor up to and including `end`, escapes
/// (`\x`) as constants; whether it closed on this line.
fn string_body(line: &mut Line<'_>, end: &str, escapes: bool) -> bool {
	let mut k = line.i;
	while k < line.len() {
		if escapes && line.b[k] == b'\\' {
			line.emit(Token::String, k);
			k = escape_end(line, k);
			line.emit(Token::Constant, k);
			continue;
		}
		if line.b[k..].starts_with(end.as_bytes()) {
			line.emit(Token::String, k + end.len());
			return true;
		}
		k = line.char_end(k);
	}
	line.emit(Token::String, k);
	false
}

/// The end of the escape sequence starting with the `\` at `k`: the next
/// char, plus the hex digits or braces of `\x`, `\u`, `\U`.
fn escape_end(line: &Line<'_>, k: usize) -> usize {
	let mut end = line.char_end(k + 1);
	if matches!(line.at_byte(k + 1), b'x' | b'u' | b'U') {
		let limit = (end + 10).min(line.len());
		while end < limit && (line.b[end].is_ascii_hexdigit() || matches!(line.b[end], b'{' | b'}')) {
			let close = line.b[end] == b'}';
			end += 1;
			if close {
				break;
			}
		}
	}
	end.min(line.len())
}

/// Scans a block comment body from the cursor, `depth` levels deep, nesting
/// on `open` when given; returns the depth left open (0: closed).
fn comment_body(line: &mut Line<'_>, open: Option<&str>, end: &str, mut depth: u32) -> u32 {
	let mut k = line.i;
	while k < line.len() {
		let rest = &line.b[k..];
		if open.is_some_and(|o| rest.starts_with(o.as_bytes())) {
			depth += 1;
			k += open.map_or(1, str::len);
		} else if rest.starts_with(end.as_bytes()) {
			depth -= 1;
			k += end.len();
			if depth == 0 {
				break;
			}
		} else {
			k = line.char_end(k);
		}
	}
	line.emit(Token::Comment, k);
	depth
}

/// Opens a block comment whose opener (`open_len` bytes) is at the cursor;
/// leaves the state open when it does not close on this line.
fn open_comment(
	hl: &mut Highlighter,
	line: &mut Line<'_>,
	open_len: usize,
	nest: Option<&str>,
	end: Cow<'static, str>,
) {
	line.emit(Token::Comment, line.i + open_len);
	let depth = comment_body(line, nest, &end, 1);
	if depth > 0 {
		hl.state = State::Comment { end, depth };
	}
}

/// Continues a comment or string left open by the previous line; whether
/// the rest of the line is ordinary code (`false`: the line is done).
fn resume(hl: &mut Highlighter, line: &mut Line<'_>, nest: Option<&str>) -> bool {
	match &mut hl.state {
		State::Comment { end, depth } => {
			*depth = comment_body(line, nest, end, *depth);
			if *depth > 0 {
				return false;
			}
		},
		State::Str { end, escapes } => {
			if !string_body(line, end, *escapes) {
				return false;
			}
		},
		State::Lines { end } => {
			let closes = line.s.starts_with(*end);
			line.emit_rest(Token::Comment);
			if closes {
				hl.state = State::Normal;
			}
			return false;
		},
		_ => return true,
	}
	hl.state = State::Normal;
	true
}

/// Scans a C-style number at the cursor: `0x`/`0b`/`0o` prefixes, `_`
/// separators, a fraction, an exponent and a trailing suffix (`u8`, `f64`,
/// `L`, `n`).
fn number(line: &mut Line<'_>) {
	let mut k = line.i;
	let digits = |line: &Line<'_>, mut k: usize, hex: bool| {
		while k < line.len()
			&& (line.b[k].is_ascii_digit()
				|| line.b[k] == b'_'
				|| (hex && line.b[k].is_ascii_hexdigit()))
		{
			k += 1;
		}
		k
	};
	if line.at_byte(k) == b'0' && matches!(line.at_byte(k + 1) | 0x20, b'x' | b'b' | b'o') {
		k = digits(line, k + 2, line.at_byte(k + 1) | 0x20 == b'x');
	} else {
		k = digits(line, k, false);
		if line.at_byte(k) == b'.' && line.at_byte(k + 1).is_ascii_digit() {
			k = digits(line, k + 1, false);
		}
		if line.at_byte(k) | 0x20 == b'e' {
			let sign = usize::from(matches!(line.at_byte(k + 1), b'+' | b'-'));
			if line.at_byte(k + 1 + sign).is_ascii_digit() {
				k = digits(line, k + 1 + sign, false);
			}
		}
	}
	k = line.word_end(k, &[]);
	line.emit(Token::Number, k);
}

/// The closing offset (after the quote) of a single-line string whose
/// opening `quote` is at `k`, honouring backslash escapes when `escapes`.
const fn string_close(line: &Line<'_>, k: usize, quote: u8, escapes: bool) -> Option<usize> {
	let mut j = k + 1;
	while j < line.len() {
		match line.b[j] {
			b'\\' if escapes => j += 2,
			b if b == quote => return Some(j + 1),
			_ => j += 1,
		}
	}
	None
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Tokenizes `lines` with a fresh highlighter; per line, the tokens and
	/// their text.
	fn lex(lang: Lang, lines: &[&str]) -> Vec<Vec<(Token, String)>> {
		let mut hl = Highlighter::new(lang);
		lines
			.iter()
			.map(|text| {
				let spans = hl.line(text);
				check_cover(text, &spans);
				spans
					.into_iter()
					.map(|(t, r)| (t, text[r].to_owned()))
					.collect()
			})
			.collect()
	}

	/// Asserts `spans` cover `text` in order on char boundaries.
	fn check_cover(text: &str, spans: &[(Token, Range<usize>)]) {
		let mut at = 0;
		for (_, r) in spans {
			assert_eq!(r.start, at, "gap or overlap in {text:?}: {spans:?}");
			assert!(r.end > r.start, "empty span in {text:?}");
			assert!(text.is_char_boundary(r.start) && text.is_char_boundary(r.end));
			at = r.end;
		}
		assert_eq!(at, text.len(), "uncovered tail in {text:?}");
	}

	/// The token of the first span whose text is `needle` on line `line`.
	fn tok(lexed: &[Vec<(Token, String)>], line: usize, needle: &str) -> Token {
		lexed[line]
			.iter()
			.find(|(_, s)| s == needle)
			.map_or_else(|| panic!("no span {needle:?} in {:?}", lexed[line]), |(t, _)| *t)
	}

	/// Whether line `line` is one span of `token`.
	fn whole(lexed: &[Vec<(Token, String)>], line: usize, token: Token) -> bool {
		lexed[line].len() == 1 && lexed[line][0].0 == token
	}

	#[test]
	fn picks_languages_by_extension_and_name() {
		assert_eq!(language("src/main.rs"), Some(Lang::Rust));
		assert_eq!(language("a/B.TSX"), Some(Lang::Tsx));
		assert_eq!(language("x/Gemfile"), Some(Lang::Ruby));
		assert_eq!(language("Cargo.lock"), Some(Lang::Toml));
		assert_eq!(language("~/.zshrc"), Some(Lang::Shell));
		assert_eq!(language("README"), None);
		assert_eq!(language("a.unknown"), None);
		assert_eq!(Lang::from_name("c++"), Some(Lang::Cpp));
		assert_eq!(Lang::from_name("Python"), Some(Lang::Python));
		assert_eq!(Lang::from_name("console"), Some(Lang::Shell));
	}

	#[test]
	fn rust_keywords_strings_numbers_and_escapes() {
		let l =
			lex(Lang::Rust, &[r#"pub fn main() -> u32 { let s = "a\"b\n"; 0x1f_u32 + 1.5e3f64 }"#]);
		assert_eq!(tok(&l, 0, "pub"), Token::Keyword);
		assert_eq!(tok(&l, 0, "main"), Token::Function);
		assert_eq!(tok(&l, 0, "u32"), Token::Type);
		assert_eq!(tok(&l, 0, "\"a"), Token::String);
		assert_eq!(tok(&l, 0, "\\\""), Token::Constant);
		assert_eq!(tok(&l, 0, "b"), Token::String);
		assert_eq!(tok(&l, 0, "\\n"), Token::Constant);
		assert_eq!(tok(&l, 0, "0x1f_u32"), Token::Number);
		assert_eq!(tok(&l, 0, "1.5e3f64"), Token::Number);
	}

	#[test]
	fn rust_lifetimes_differ_from_chars() {
		let l = lex(Lang::Rust, &[
			r"fn f<'a>(x: &'a str) -> char { if x == 'b' { '\n' } else { b'z' as char } }",
		]);
		assert_eq!(tok(&l, 0, "'a"), Token::Type);
		assert_eq!(tok(&l, 0, "'b'"), Token::String);
		assert_eq!(tok(&l, 0, "\\n"), Token::Constant);
		assert_eq!(tok(&l, 0, "b'z'"), Token::String);
		let l = lex(Lang::Rust, &["let c = '\u{e9}'; let s: &'static str = \"\";"]);
		assert_eq!(tok(&l, 0, "'\u{e9}'"), Token::String);
		assert_eq!(tok(&l, 0, "'static"), Token::Type);
	}

	#[test]
	fn rust_nested_block_comments_span_lines() {
		let l =
			lex(Lang::Rust, &["let a = 1; /* outer /* inner */", "still comment */ let b", "fn x"]);
		assert_eq!(tok(&l, 0, "let"), Token::Keyword);
		assert_eq!(tok(&l, 0, "/* outer /* inner */"), Token::Comment);
		assert_eq!(tok(&l, 1, "still comment */"), Token::Comment);
		assert_eq!(tok(&l, 1, "let"), Token::Keyword);
		assert_eq!(tok(&l, 2, "fn"), Token::Keyword);
	}

	#[test]
	fn rust_raw_strings_attributes_and_macros() {
		let l = lex(Lang::Rust, &[
			r##"#[derive(Debug)] let r = r#"a "q" \n"#; println!("x"); Some(CONST)"##,
		]);
		assert_eq!(tok(&l, 0, "#[derive(Debug)]"), Token::Attr);
		assert_eq!(tok(&l, 0, r##"r#"a "q" \n"#"##), Token::String);
		assert_eq!(tok(&l, 0, "println!"), Token::Function);
		assert_eq!(tok(&l, 0, "Some"), Token::Constant);
		assert_eq!(tok(&l, 0, "CONST"), Token::Constant);
		let l = lex(Lang::Rust, &["let s = \"multi", "line\"; x"]);
		assert_eq!(tok(&l, 1, "line\""), Token::String);
		assert_eq!(tok(&l, 1, " x"), Token::Plain);
	}

	#[test]
	fn python_triple_quotes_and_prefixes() {
		let l = lex(Lang::Python, &[
			"@dataclass",
			"def f(x):  # note",
			"    s = f'{x}\\n' + r'\\d'",
			"    return \"\"\"doc",
			"    still\"\"\" if True else None",
		]);
		assert_eq!(tok(&l, 0, "@dataclass"), Token::Attr);
		assert_eq!(tok(&l, 1, "def"), Token::Keyword);
		assert_eq!(tok(&l, 1, "f"), Token::Function);
		assert_eq!(tok(&l, 1, "# note"), Token::Comment);
		assert_eq!(tok(&l, 2, "f'{x}"), Token::String);
		assert_eq!(tok(&l, 2, "\\n"), Token::Constant);
		assert_eq!(tok(&l, 2, "r'\\d'"), Token::String);
		assert_eq!(tok(&l, 3, "\"\"\"doc"), Token::String);
		assert_eq!(tok(&l, 4, "    still\"\"\""), Token::String);
		assert_eq!(tok(&l, 4, "True"), Token::Constant);
		assert_eq!(tok(&l, 4, "None"), Token::Constant);
	}

	#[test]
	fn javascript_templates_regex_free_and_jsx() {
		let l = lex(Lang::Tsx, &[
			"const x: number = `a ${b}",
			"c`; // done",
			"return <Box id=\"a\" on={() => f(1)}>hi</Box>;",
			"const g = <T,>(v: T) => <p>if this {v}<b/></p>;",
			"let z",
		]);
		assert_eq!(tok(&l, 0, "const"), Token::Keyword);
		assert_eq!(tok(&l, 0, "number"), Token::Type);
		assert_eq!(tok(&l, 0, "`a ${b}"), Token::String);
		assert_eq!(tok(&l, 1, "c`"), Token::String);
		assert_eq!(tok(&l, 1, "// done"), Token::Comment);
		assert_eq!(tok(&l, 2, "Box"), Token::Tag);
		assert_eq!(tok(&l, 2, "id"), Token::Attr);
		assert_eq!(tok(&l, 2, "\"a\""), Token::String);
		assert_eq!(tok(&l, 2, "f"), Token::Function);
		assert_eq!(tok(&l, 2, "1"), Token::Number);
		assert_eq!(l[2].iter().filter(|(t, _)| *t == Token::Tag).count(), 2);
		assert_eq!(tok(&l, 3, "T"), Token::Type);
		assert_eq!(tok(&l, 3, "p"), Token::Tag);
		assert_eq!(tok(&l, 3, "if this "), Token::Plain);
		assert_eq!(tok(&l, 3, "b"), Token::Tag);
		assert_eq!(tok(&l, 4, "let"), Token::Keyword);
		let l = lex(Lang::TypeScript, &["if (a < b && c<d) {}"]);
		assert!(l[0].iter().all(|(t, _)| *t != Token::Tag));
	}

	#[test]
	fn jsx_attributes_span_lines() {
		let l = lex(Lang::Jsx, &["<Foo", "  bar={x + 1}", "  baz='q'", "/>", "let y"]);
		assert_eq!(tok(&l, 0, "Foo"), Token::Tag);
		assert_eq!(tok(&l, 1, "bar"), Token::Attr);
		assert_eq!(tok(&l, 1, "1"), Token::Number);
		assert_eq!(tok(&l, 2, "'q'"), Token::String);
		assert_eq!(tok(&l, 4, "let"), Token::Keyword);
	}

	#[test]
	fn go_c_and_cpp() {
		let l = lex(Lang::Go, &["func main() { s := `raw", "text`; r := 'x'; fmt.Println(nil) }"]);
		assert_eq!(tok(&l, 0, "func"), Token::Keyword);
		assert_eq!(tok(&l, 0, "main"), Token::Function);
		assert_eq!(tok(&l, 1, "text`"), Token::String);
		assert_eq!(tok(&l, 1, "'x'"), Token::String);
		assert_eq!(tok(&l, 1, "Println"), Token::Function);
		assert_eq!(tok(&l, 1, "nil"), Token::Constant);
		let l =
			lex(Lang::C, &["#include <stdio.h>", "int main(void) { return MAX_N; } /* a", "b */"]);
		assert_eq!(tok(&l, 0, "#include"), Token::Attr);
		assert_eq!(tok(&l, 0, "<stdio.h>"), Token::String);
		assert_eq!(tok(&l, 1, "int"), Token::Type);
		assert_eq!(tok(&l, 1, "MAX_N"), Token::Constant);
		assert!(whole(&l, 2, Token::Comment));
		let l = lex(Lang::Cpp, &["auto s = R\"x(a\"b)x\"; nullptr"]);
		assert_eq!(tok(&l, 0, "R\"x(a\"b)x\""), Token::String);
		assert_eq!(tok(&l, 0, "nullptr"), Token::Constant);
	}

	#[test]
	fn jvm_swift_dart_zig_lua_sql() {
		let l = lex(Lang::Java, &["@Override public String f() { return \"\"\"", "  block\"\"\"; }"]);
		assert_eq!(tok(&l, 0, "@Override"), Token::Attr);
		assert_eq!(tok(&l, 0, "String"), Token::Type);
		assert_eq!(tok(&l, 1, "  block\"\"\""), Token::String);
		let l = lex(Lang::Kotlin, &["fun f(x: Int) = when (x) { else -> null }"]);
		assert_eq!(tok(&l, 0, "fun"), Token::Keyword);
		assert_eq!(tok(&l, 0, "f"), Token::Function);
		assert_eq!(tok(&l, 0, "Int"), Token::Type);
		let l = lex(Lang::Swift, &["guard let x = y else { return nil }"]);
		assert_eq!(tok(&l, 0, "guard"), Token::Keyword);
		let l = lex(Lang::Dart, &["final s = r'\\n'; // c"]);
		assert_eq!(tok(&l, 0, "r'\\n'"), Token::String);
		let l = lex(Lang::Zig, &["const s = \\\\ line", "pub fn f() u8 {}"]);
		assert_eq!(tok(&l, 0, "\\\\ line"), Token::String);
		assert_eq!(tok(&l, 1, "u8"), Token::Type);
		let l = lex(Lang::Lua, &["local s = [[long", "string]] --[==[ c", "]==] return nil"]);
		assert_eq!(tok(&l, 0, "[[long"), Token::String);
		assert_eq!(tok(&l, 1, "string]]"), Token::String);
		assert_eq!(tok(&l, 1, "--[==[ c"), Token::Comment);
		assert_eq!(tok(&l, 2, "]==]"), Token::Comment);
		assert_eq!(tok(&l, 2, "return"), Token::Keyword);
		let l = lex(Lang::Sql, &["select count(*) from t where name = 'it''s' -- c"]);
		assert_eq!(tok(&l, 0, "select"), Token::Keyword);
		assert_eq!(tok(&l, 0, "count"), Token::Function);
		assert_eq!(tok(&l, 0, "'it''s'"), Token::String);
		assert_eq!(tok(&l, 0, "-- c"), Token::Comment);
	}

	#[test]
	fn ruby_symbols_ivars_and_block_comments() {
		let l = lex(Lang::Ruby, &["def ok?(x) = @y[:key] || nil", "=begin", "doc", "=end", "end"]);
		assert_eq!(tok(&l, 0, "ok?"), Token::Function);
		assert_eq!(tok(&l, 0, "@y"), Token::Attr);
		assert_eq!(tok(&l, 0, ":key"), Token::Constant);
		assert!(whole(&l, 2, Token::Comment));
		assert!(whole(&l, 3, Token::Comment));
		assert_eq!(tok(&l, 4, "end"), Token::Keyword);
	}

	#[test]
	#[expect(clippy::literal_string_with_formatting_args, reason = "shell `${…}` expansions")]
	fn shell_commands_variables_and_heredocs() {
		let l = lex(Lang::Shell, &[
			"if [ -n \"$HOME\" ]; then echo ${X:-1} # c",
			"FOO=bar cat <<-'EOF'",
			"  $not a var",
			"\tEOF",
			"fi",
		]);
		assert_eq!(tok(&l, 0, "if"), Token::Keyword);
		assert_eq!(tok(&l, 0, "$HOME"), Token::Constant);
		assert_eq!(tok(&l, 0, "echo"), Token::Function);
		assert_eq!(tok(&l, 0, "${X:-1}"), Token::Constant);
		assert_eq!(tok(&l, 0, "# c"), Token::Comment);
		assert_eq!(tok(&l, 1, "FOO"), Token::Attr);
		assert_eq!(tok(&l, 1, "cat"), Token::Function);
		assert_eq!(tok(&l, 1, "'EOF'"), Token::String);
		assert!(whole(&l, 2, Token::String));
		assert_eq!(tok(&l, 4, "fi"), Token::Keyword);
	}

	#[test]
	fn json_keys_differ_from_values() {
		let l = lex(Lang::Json, &[r#"{"name": "x\"y", "n": -1.5e2, "ok": true, "v": null} // c"#]);
		assert_eq!(tok(&l, 0, "\"name\""), Token::Attr);
		assert_eq!(tok(&l, 0, "\"n\""), Token::Attr);
		assert_eq!(tok(&l, 0, "\"x"), Token::String);
		assert_eq!(tok(&l, 0, "\\\""), Token::Constant);
		assert_eq!(tok(&l, 0, "-1.5e2"), Token::Number);
		assert_eq!(tok(&l, 0, "true"), Token::Constant);
		assert_eq!(tok(&l, 0, "null"), Token::Constant);
		assert_eq!(tok(&l, 0, "// c"), Token::Comment);
	}

	#[test]
	fn toml_tables_keys_and_multiline_strings() {
		let l = lex(Lang::Toml, &[
			"[package.metadata]",
			"name = \"kraken\" # c",
			"a.b = 1979-05-27T07:32:00Z",
			"s = '''",
			"raw \\n'''",
			"flag = true",
		]);
		assert_eq!(tok(&l, 0, "package.metadata"), Token::Type);
		assert_eq!(tok(&l, 1, "name"), Token::Attr);
		assert_eq!(tok(&l, 1, "\"kraken\""), Token::String);
		assert_eq!(tok(&l, 1, "# c"), Token::Comment);
		assert_eq!(tok(&l, 2, "a"), Token::Attr);
		assert_eq!(tok(&l, 2, "1979-05-27T07:32:00Z"), Token::Number);
		assert!(whole(&l, 4, Token::String));
		assert_eq!(tok(&l, 5, "true"), Token::Constant);
	}

	#[test]
	fn yaml_keys_scalars_and_block_scalars() {
		let l = lex(Lang::Yaml, &[
			"---",
			"name: &anchor build # c",
			"- key: 12",
			"  url: http://x.io/a:b",
			"run: |",
			"  echo: hi",
			"",
			"  more",
			"next: [a, 1, null]",
		]);
		assert_eq!(tok(&l, 0, "---"), Token::Punct);
		assert_eq!(tok(&l, 1, "name"), Token::Attr);
		assert_eq!(tok(&l, 1, "&anchor"), Token::Type);
		assert_eq!(tok(&l, 1, "build"), Token::String);
		assert_eq!(tok(&l, 1, "# c"), Token::Comment);
		assert_eq!(tok(&l, 2, "key"), Token::Attr);
		assert_eq!(tok(&l, 2, "12"), Token::Number);
		assert_eq!(tok(&l, 3, "http://x.io/a:b"), Token::String);
		assert!(whole(&l, 5, Token::String));
		assert!(whole(&l, 7, Token::String));
		assert_eq!(tok(&l, 8, "next"), Token::Attr);
		assert_eq!(tok(&l, 8, "a"), Token::String);
		assert_eq!(tok(&l, 8, "1"), Token::Number);
		assert_eq!(tok(&l, 8, "null"), Token::Constant);
	}

	#[test]
	fn css_selectors_properties_and_values() {
		let l = lex(Lang::Css, &[
			"@media (max-width: 600px) {",
			"  .card > a:hover, #main {",
			"    color: #fff !important; margin: -1.5em calc(100% - 2px);",
			"    /* note",
			"    */ --x: var(--y);",
			"  }",
			"}",
		]);
		assert_eq!(tok(&l, 0, "@media"), Token::Keyword);
		assert_eq!(tok(&l, 0, "600px"), Token::Number);
		assert_eq!(tok(&l, 1, ".card"), Token::Type);
		assert_eq!(tok(&l, 1, "a"), Token::Tag);
		assert_eq!(tok(&l, 1, ":hover"), Token::Keyword);
		assert_eq!(tok(&l, 1, "#main"), Token::Constant);
		assert_eq!(tok(&l, 2, "color"), Token::Attr);
		assert_eq!(tok(&l, 2, "#fff"), Token::Number);
		assert_eq!(tok(&l, 2, "!important"), Token::Keyword);
		assert_eq!(tok(&l, 2, "-1.5em"), Token::Number);
		assert_eq!(tok(&l, 2, "calc"), Token::Function);
		assert_eq!(tok(&l, 4, "    */"), Token::Comment);
		assert_eq!(tok(&l, 4, "--x"), Token::Attr);
		assert_eq!(tok(&l, 4, "var"), Token::Function);
	}

	#[test]
	fn html_tags_attributes_comments_and_embedded_script() {
		let l = lex(Lang::Html, &[
			"<!DOCTYPE html><div class=\"a\" hidden>x &amp; y<!-- c",
			"--></div><script>",
			"let a = 1; </script><br/>",
		]);
		assert_eq!(tok(&l, 0, "<!DOCTYPE html>"), Token::Keyword);
		assert_eq!(tok(&l, 0, "div"), Token::Tag);
		assert_eq!(tok(&l, 0, "class"), Token::Attr);
		assert_eq!(tok(&l, 0, "\"a\""), Token::String);
		assert_eq!(tok(&l, 0, "hidden"), Token::Attr);
		assert_eq!(tok(&l, 0, "&amp;"), Token::Constant);
		assert_eq!(tok(&l, 0, "<!-- c"), Token::Comment);
		assert_eq!(tok(&l, 1, "-->"), Token::Comment);
		assert_eq!(tok(&l, 1, "script"), Token::Tag);
		assert_eq!(tok(&l, 2, "let"), Token::Keyword);
		assert_eq!(tok(&l, 2, "1"), Token::Number);
		assert_eq!(tok(&l, 2, "script"), Token::Tag);
		assert_eq!(tok(&l, 2, "br"), Token::Tag);
		let l = lex(Lang::Xml, &["<?xml version=\"1.0\"?>", "<a x='1'", "   y=\"2\"/>"]);
		assert!(whole(&l, 0, Token::Keyword));
		assert_eq!(tok(&l, 2, "y"), Token::Attr);
	}

	#[test]
	fn markdown_blocks_inline_and_fences() {
		let l = lex(Lang::Markdown, &[
			"# Title",
			"- a **bold** and *em* with `code` and [link](http://x)",
			"```rust",
			"fn main() {}",
			"```",
			"snake_case_word stays plain",
		]);
		assert!(whole(&l, 0, Token::Keyword));
		assert_eq!(tok(&l, 1, "-"), Token::Punct);
		assert_eq!(tok(&l, 1, "**bold**"), Token::Constant);
		assert_eq!(tok(&l, 1, "*em*"), Token::Type);
		assert_eq!(tok(&l, 1, "`code`"), Token::String);
		assert_eq!(tok(&l, 1, "link"), Token::Function);
		assert_eq!(tok(&l, 1, "http://x"), Token::String);
		assert_eq!(tok(&l, 2, "rust"), Token::Attr);
		assert_eq!(tok(&l, 3, "fn"), Token::Keyword);
		assert_eq!(tok(&l, 3, "main"), Token::Function);
		assert!(whole(&l, 4, Token::Punct));
		assert!(whole(&l, 5, Token::Plain));
	}

	#[test]
	fn every_language_covers_arbitrary_lines() {
		let lines = [
			"",
			"  \t",
			"héllo wörld «ünïcode» 日本語 🚀 'é' \"ü\" `ß`",
			"a<b>c</d> {x: [1, 2.5e-3, 0x_ff]} /* /* */ // # -- ; @x $y ${z} 'q",
			"\\ \\\\ \" ' ` ''' \"\"\" [[ ]] <!-- --> <<EOF r#\" R\"( ~~~ ``` ** __ ![a](b",
			"=begin ::: ??? !!! &&& ||| ... ,,, ]]] }}} ))) |> -> => :: #[ #![ @@ %{ }%",
		];
		let langs = [
			Lang::Rust,
			Lang::JavaScript,
			Lang::Jsx,
			Lang::TypeScript,
			Lang::Tsx,
			Lang::Python,
			Lang::Go,
			Lang::C,
			Lang::Cpp,
			Lang::Java,
			Lang::Kotlin,
			Lang::Swift,
			Lang::Ruby,
			Lang::Shell,
			Lang::Toml,
			Lang::Yaml,
			Lang::Json,
			Lang::Css,
			Lang::Html,
			Lang::Xml,
			Lang::Markdown,
			Lang::Sql,
			Lang::Lua,
			Lang::Zig,
			Lang::Dart,
		];
		for lang in langs {
			let mut hl = Highlighter::new(lang);
			for _ in 0..2 {
				for text in lines {
					check_cover(text, &hl.line(text));
				}
			}
		}
	}
}
