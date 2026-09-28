//! Port of the prototype's regex code highlighter `hl()`.

use std::sync::LazyLock;

use regex::Regex;

use crate::{TokenClass, js_regex};

/// The prototype's `KW` alternation, in its order (alternation order decides
/// `in` vs `interface`).
const KW: &str = "import|from|export|const|let|var|function|return|if|else|await|async|new|type|interface|throw|for|of|in|true|false|null|undefined|as|default|class|extends|try|catch";

/// Build the token regex with the given line-comment alternative.
///
/// Groups: 1 comment, 2 string, 3 number, 4 keyword, 5 function name. The
/// prototype's `(?=\()` lookahead after the function name is written as a
/// consumed `\(`; group 5 ends where the prototype's match ends.
fn token_regex(comment: &str) -> Regex {
	let string = r#"('(?:\\{dot}|[^'\\\n])*'|"(?:\\{dot}|[^"\\\n])*"|`(?:\\{dot}|[^`\\])*`)"#;
	let number = r"((?-u:\b)[0-9][0-9_]*(?:\.[0-9]+)?(?-u:\b))";
	let function = r"([A-Za-z_$][A-Za-z0-9_$]*)\(";
	js_regex(&format!("{comment}|{string}|{number}|(?-u:\\b)({KW})(?-u:\\b)|{function}"))
}

/// Token regex for languages with `#` comments.
static HASH: LazyLock<Regex> = LazyLock::new(|| token_regex(r"(#[^\n]*)"));
/// Token regex for languages with `//` comments.
static SLASH: LazyLock<Regex> = LazyLock::new(|| token_regex(r"(//[^\n]*)"));

/// Highlight `code` as the prototype's `hl(code, lang)` does.
///
/// `lang` is matched as given (the
/// renderer passes it lowercased); `yaml`, `yml`, `bash`, `sh`, `shell`,
/// `toml`, `ini` and `env` use `#` comments, everything else `//`. The token
/// texts concatenate to `code`; empty plain runs are omitted.
pub fn highlight(code: &str, lang: &str) -> Vec<(TokenClass, String)> {
	let hash = matches!(lang, "yaml" | "yml" | "bash" | "sh" | "shell" | "toml" | "ini" | "env");
	let re = if hash { &*HASH } else { &*SLASH };
	let mut out = Vec::new();
	let mut last = 0;
	while let Some(c) = re.captures_at(code, last) {
		let start = c.get(0).expect("group 0 always participates").start();
		let (class, end) = if let Some(m) = c.get(1) {
			(TokenClass::Comment, m.end())
		} else if let Some(m) = c.get(2) {
			(TokenClass::String, m.end())
		} else if let Some(m) = c.get(3) {
			(TokenClass::Number, m.end())
		} else if let Some(m) = c.get(4) {
			(TokenClass::Keyword, m.end())
		} else {
			(TokenClass::Function, c.get(5).expect("the last alternative matched").end())
		};
		if start > last {
			out.push((TokenClass::Plain, code[last..start].to_owned()));
		}
		out.push((class, code[start..end].to_owned()));
		last = end;
	}
	if last < code.len() {
		out.push((TokenClass::Plain, code[last..].to_owned()));
	}
	out
}
