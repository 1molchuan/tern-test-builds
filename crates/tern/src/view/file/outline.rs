//! A file's outline for the phone's Jump sheet ([`outline`]): its
//! declarations and headings with their lines, read from the text by
//! their leading words (no grammar), so it costs one pass over the lines.

use stencil_textbuf::Rope;

/// The most lines an outline reads: past them a file lists what came
/// before.
const MAX_LINES: usize = 50_000;
/// The most symbols an outline lists.
const MAX_SYMBOLS: usize = 400;
/// How deep a declaration may be indented to count (columns): top-level
/// items and their members (`impl` methods), not locals.
const MAX_INDENT: usize = 4;

/// A symbol of a file's outline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol {
	/// What it is (`fn`, `struct`, `class`, `#`…), as the language says it.
	pub kind: &'static str,
	/// Its name.
	pub name: String,
	/// Its line (0-based).
	pub line: usize,
}

/// The declaration words an outline knows, each with the kind it shows.
const WORDS: &[(&str, &str)] = &[
	("fn", "fn"),
	("struct", "struct"),
	("enum", "enum"),
	("trait", "trait"),
	("impl", "impl"),
	("mod", "mod"),
	("type", "type"),
	("union", "union"),
	("macro_rules!", "macro"),
	("function", "fn"),
	("class", "class"),
	("interface", "interface"),
	("def", "def"),
	("func", "func"),
];

/// The words that may lead a declaration without naming it.
const LEADS: &[&str] = &[
	"pub",
	"pub(crate)",
	"pub(super)",
	"export",
	"default",
	"async",
	"unsafe",
	"const",
	"extern",
	"static",
	"abstract",
	"public",
	"private",
	"protected",
	"final",
	"declare",
];

/// The outline of `doc`: prefers the Tree-sitter AST outline when a fresh
/// syntax tree is available, falling back to the heuristic line scanner for
/// unsupported languages or while parsing.
pub fn outline_doc(doc: &stencil_code::Document, markdown: bool) -> Vec<Symbol> {
	if let Some(roots) = doc.ast_outline()
		&& !roots.is_empty()
	{
		return stencil_ast::flatten(&roots)
			.into_iter()
			.take(MAX_SYMBOLS)
			.map(|(_, sym)| Symbol {
				kind: sym.kind.short_label(),
				name: sym.name.clone(),
				line: sym.start_line,
			})
			.collect();
	}
	outline(&doc.text, markdown)
}

/// The outline of `text` (Markdown: its headings).
pub fn outline(text: &Rope, markdown: bool) -> Vec<Symbol> {
	let mut out = Vec::new();
	let mut fenced = false;
	for line in 0..text.len_lines().min(MAX_LINES) {
		if out.len() >= MAX_SYMBOLS {
			break;
		}
		let s = text.line(line);
		let s = s.trim_end_matches(['\n', '\r']);
		let symbol = if markdown {
			if s.trim_start().starts_with("```") {
				fenced = !fenced;
				continue;
			}
			if fenced { None } else { heading(s, line) }
		} else {
			declaration(s, line)
		};
		out.extend(symbol);
	}
	out
}

/// A Markdown heading on `s` (line `line`).
fn heading(s: &str, line: usize) -> Option<Symbol> {
	let hashes = s.bytes().take_while(|&b| b == b'#').count();
	if hashes == 0 || hashes > 6 || !s[hashes..].starts_with(' ') {
		return None;
	}
	let name = s[hashes..].trim().trim_end_matches('#').trim();
	(!name.is_empty()).then(|| Symbol { kind: "#", name: name.to_owned(), line })
}

/// A declaration on `s` (line `line`): leading words, a declaration word,
/// then its name.
fn declaration(s: &str, line: usize) -> Option<Symbol> {
	let indent = s.len() - s.trim_start().len();
	if indent > MAX_INDENT || s.trim_start().starts_with(['/', '#', '*', '-']) {
		return None;
	}
	let mut words = s.split_whitespace().peekable();
	while words.peek().is_some_and(|w| LEADS.contains(w)) {
		words.next();
	}
	let word = words.next()?;
	// `impl<'a>`: the word before its generics.
	let word = word.split_once('<').map_or(word, |(w, _)| w);
	let &(_, kind) = WORDS.iter().find(|(w, _)| *w == word)?;
	let rest: String = words.collect::<Vec<_>>().join(" ");
	let name = if kind == "impl" {
		// `impl<'a> Display for Job<'a> {`: what it implements, for what.
		rest
			.split(['{', ';'])
			.next()
			.unwrap_or_default()
			.trim()
			.to_owned()
	} else {
		rest
			.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
			.next()
			.unwrap_or_default()
			.to_owned()
	};
	(!name.is_empty()).then_some(Symbol { kind, name, line })
}

/// The symbol line `line` is in: the last one at or above it.
pub fn current(symbols: &[Symbol], line: usize) -> Option<usize> {
	symbols.iter().rposition(|s| s.line <= line)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn names(text: &str, markdown: bool) -> Vec<(&'static str, String, usize)> {
		outline(&Rope::from(text), markdown)
			.into_iter()
			.map(|s| (s.kind, s.name, s.line))
			.collect()
	}

	#[test]
	fn rust_declarations_list_with_their_lines_and_locals_stay_out() {
		let text = "use std::fmt;\n\npub enum Task {\n    A,\n}\n\nimpl Display for Job<'_> {\n    \
		            fn fmt(&self) {\n            fn local() {}\n    }\n}\npub(crate) async fn \
		            main() {}\n";
		assert_eq!(names(text, false), vec![
			("enum", String::from("Task"), 2),
			("impl", String::from("Display for Job<'_>"), 6),
			("fn", String::from("fmt"), 7),
			("fn", String::from("main"), 11),
		]);
	}

	#[test]
	fn other_languages_name_their_functions_and_classes() {
		let text = "export default class Queue {\n}\ndef run(x):\n  pass\nfunc main() {\n}\n";
		assert_eq!(names(text, false), vec![
			("class", String::from("Queue"), 0),
			("def", String::from("run"), 2),
			("func", String::from("main"), 4),
		]);
	}

	#[test]
	fn markdown_lists_headings_but_not_fenced_hashes() {
		let text = "# Field notes\ntext\n```sh\n# not a heading\n```\n## Lists ##\n#nospace\n";
		assert_eq!(names(text, true), vec![
			("#", String::from("Field notes"), 0),
			("#", String::from("Lists"), 5),
		]);
	}

	#[test]
	fn the_current_symbol_is_the_last_at_or_above_the_line() {
		let symbols = outline(&Rope::from("fn a() {}\n\nfn b() {}\n"), false);
		assert_eq!(current(&symbols, 0), Some(0));
		assert_eq!(current(&symbols, 1), Some(0));
		assert_eq!(current(&symbols, 2), Some(1));
		assert_eq!(current(&[], 3), None);
	}
}
