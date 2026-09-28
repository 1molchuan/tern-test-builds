//! Syntax highlighting for code views (native targets only: Oniguruma does
//! not build for wasm32).
//!
//! Syntect's grammars (its defaults plus vendored TypeScript, TSX, Astro,
//! Julia, Nix and Mermaid syntaxes) run on the Oniguruma regex engine, with
//! every scope folded into one of eleven [`Token`] categories styled by the
//! `.tk-*` classes of kit's `highlight.css` (loaded by [`crate::install`]).
//!
//! [`language`] resolves a path (and [`lookup`] a language name) to a
//! [`Lang`]; a [`HighlightStream`] carries parser state across
//! [`HighlightStream::push`]es, so highlighting a text in chunks of whole
//! lines gives exactly the spans of highlighting it at once. A [`Job`]
//! highlights streams of lines on a background thread for views that render
//! progressively. syntect compiles each grammar regex lazily on first use,
//! which costs hundreds of milliseconds for the big grammars; [`warm`] pays
//! that on a background thread at startup.

mod job;

use std::{cell::RefCell, ops::Range, sync::LazyLock};

use rustc_hash::FxHashMap;
use syntect::{
	parsing::{ParseState, Scope, ScopeStack, SyntaxDefinition, SyntaxReference, SyntaxSet},
	util::LinesWithEndings,
};

pub use self::job::Job;

/// A semantic highlighting category.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Token {
	/// Comments.
	Comment,
	/// Keywords, storage types and modifiers, diff headers.
	Keyword,
	/// Function names and calls.
	Function,
	/// Variables and other names.
	Variable,
	/// String and character literals.
	String,
	/// Numbers and constants.
	Number,
	/// Type, class, struct, enum, interface and trait names.
	Type,
	/// Operators and accessors.
	Operator,
	/// Other punctuation.
	Punctuation,
	/// Diff insertions (`markup.inserted`).
	Inserted,
	/// Diff deletions (`markup.deleted`).
	Deleted,
}

impl Token {
	/// Its `.tk-*` class.
	pub const fn class(self) -> &'static str {
		match self {
			Self::Comment => "tk-comment",
			Self::Keyword => "tk-keyword",
			Self::Function => "tk-function",
			Self::Variable => "tk-variable",
			Self::String => "tk-string",
			Self::Number => "tk-number",
			Self::Type => "tk-type",
			Self::Operator => "tk-operator",
			Self::Punctuation => "tk-punct",
			Self::Inserted => "tk-inserted",
			Self::Deleted => "tk-deleted",
		}
	}
}

/// The highlighted spans of one line: byte ranges on char boundaries, in
/// order, not overlapping, adjacent spans of one token merged; bytes outside
/// every span are plain.
pub type Spans = Vec<(Token, Range<usize>)>;

/// A resolved grammar.
#[derive(Clone, Copy)]
pub struct Lang(&'static SyntaxReference);

impl Lang {
	/// The grammar's name (`Rust`, `TypeScriptReact`, …).
	pub fn name(self) -> &'static str {
		&self.0.name
	}
}

impl std::fmt::Debug for Lang {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_tuple("Lang").field(&self.0.name).finish()
	}
}

impl PartialEq for Lang {
	fn eq(&self, other: &Self) -> bool {
		std::ptr::eq(self.0, other.0)
	}
}

impl Eq for Lang {}

/// Syntaxes bundled beyond syntect's defaults, which ship none of these.
const EXTRA_SYNTAXES: &[&str] = &[
	include_str!("syntaxes/Julia.sublime-syntax"),
	include_str!("syntaxes/Nix.sublime-syntax"),
	include_str!("syntaxes/Mermaid.sublime-syntax"),
	include_str!("syntaxes/TypeScript.sublime-syntax"),
	include_str!("syntaxes/TypeScriptReact.sublime-syntax"),
	include_str!("syntaxes/Astro.sublime-syntax"),
];

/// The grammars, built on first use.
static SYNTAX_SET: LazyLock<SyntaxSet> = LazyLock::new(|| {
	let mut builder = SyntaxSet::load_defaults_newlines().into_builder();
	// A vendored syntax that fails to parse is skipped rather than breaking
	// all highlighting; the tests guard against its absence.
	for src in EXTRA_SYNTAXES {
		if let Ok(def) = SyntaxDefinition::load_from_str(src, true, None) {
			builder.add(def);
		}
	}
	builder.build()
});

/// The grammars.
fn syntax_set() -> &'static SyntaxSet {
	&SYNTAX_SET
}

/// Language aliases: (names and extensions, syntax name), for languages
/// syntect lacks or names differently.
const LANG_ALIASES: &[(&[&str], &str)] = &[
	(&["ts", "mts", "cts", "typescript"], "TypeScript"),
	(&["tsx"], "TypeScriptReact"),
	(&["js", "jsx", "javascript", "mjs", "cjs"], "JavaScript"),
	(&["py", "python"], "Python"),
	(&["rb", "ruby"], "Ruby"),
	(&["jl", "julia"], "Julia"),
	(&["nix"], "Nix"),
	(&["mermaid", "mmd"], "Mermaid"),
	(&["rs", "rust"], "Rust"),
	(&["go", "golang"], "Go"),
	(&["java"], "Java"),
	(&["kt", "kotlin"], "Java"),
	(&["swift"], "Objective-C"),
	(&["c", "h"], "C"),
	(&["cpp", "cc", "cxx", "c++", "hpp", "hxx", "hh"], "C++"),
	(&["cs", "csharp"], "C#"),
	(&["php"], "PHP"),
	(&["sh", "bash", "zsh", "shell"], "Bash"),
	(&["ps1", "powershell"], "PowerShell"),
	(&["html", "htm", "vue", "svelte"], "HTML"),
	(&["astro"], "Astro"),
	(&["css"], "CSS"),
	(&["scss"], "SCSS"),
	(&["sass"], "Sass"),
	(&["less"], "LESS"),
	(&["json"], "JSON"),
	(&["yaml", "yml"], "YAML"),
	(&["toml"], "TOML"),
	(&["xml"], "XML"),
	(&["md", "markdown"], "Markdown"),
	(&["sql"], "SQL"),
	(&["lua"], "Lua"),
	(&["r"], "R"),
	(&["scala"], "Scala"),
	(&["clj", "clojure"], "Clojure"),
	(&["el", "elisp", "emacs-lisp", "emacslisp"], "Lisp"),
	(&["ex", "exs", "elixir"], "Ruby"),
	(&["erl", "erlang"], "Erlang"),
	(&["hs", "haskell"], "Haskell"),
	(&["ml", "ocaml"], "OCaml"),
	(&["vim"], "VimL"),
	(&["graphql", "gql"], "GraphQL"),
	(&["proto", "protobuf"], "Protocol Buffers"),
	(&["tf", "hcl", "terraform"], "Terraform"),
	(&["dockerfile", "docker", "containerfile"], "Dockerfile"),
	(&["makefile", "make", "just", "justfile"], "Makefile"),
	(&["cmake", "cmakelists"], "CMake"),
	(&["ini", "cfg", "conf", "config", "properties"], "INI"),
	(&["diff", "patch"], "Diff"),
	(&["gitignore", "gitattributes", "gitmodules"], "Git Ignore"),
];

/// The syntax name `lang` aliases (case-insensitive).
fn find_alias(lang: &str) -> Option<&'static str> {
	LANG_ALIASES
		.iter()
		.find(|(aliases, _)| aliases.iter().any(|a| lang.eq_ignore_ascii_case(a)))
		.map(|(_, target)| *target)
}

/// The grammar of a language token: a syntax name or token, a file
/// extension, else an alias.
fn find_syntax<'a>(ss: &'a SyntaxSet, lang: &str) -> Option<&'a SyntaxReference> {
	if lang.is_empty() {
		return None;
	}
	if let Some(syntax) = ss.find_syntax_by_token(lang) {
		return Some(syntax);
	}
	if let Some(syntax) = ss.find_syntax_by_extension(lang) {
		return Some(syntax);
	}
	let alias = find_alias(lang)?;
	ss.find_syntax_by_name(alias)
		.or_else(|| ss.find_syntax_by_token(alias))
}

/// The grammar of a language name, token or extension (`rust`, `tsx`,
/// `Makefile`).
pub fn lookup(lang: &str) -> Option<Lang> {
	find_syntax(syntax_set(), lang).map(Lang)
}

/// The grammar for a file path.
///
/// Special file names (`Dockerfile*`, `Containerfile`, `justfile`,
/// `CMakeLists.txt`, `Makefile`, `.emacs`), else the extension (for a dotfile,
/// its name after the dot), else the whole file name.
pub fn language(path: &str) -> Option<Lang> {
	let base = path.rsplit(['/', '\\']).next().unwrap_or(path);
	let lower = base.to_ascii_lowercase();
	let special = match lower.as_str() {
		"containerfile" => Some("dockerfile"),
		"justfile" => Some("just"),
		"cmakelists.txt" => Some("cmake"),
		"makefile" | "gnumakefile" => Some("makefile"),
		".emacs" => Some("emacs-lisp"),
		name if name == "dockerfile" || name.starts_with("dockerfile.") => Some("dockerfile"),
		_ => None,
	};
	if let Some(lang) = special {
		return lookup(lang);
	}
	let ext = lower.rsplit_once('.').map(|(_, ext)| ext);
	ext.and_then(lookup).or_else(|| {
		// Whole file names syntect lists among its extensions (`Gemfile`).
		syntax_set().find_syntax_by_extension(base).map(Lang)
	})
}

/// Scopes each category starts with, checked in order: the first category
/// with a prefix of a scope wins.
const SCOPE_TOKENS: &[(&[&str], Token)] = &[
	(&["comment"], Token::Comment),
	(&["markup.inserted"], Token::Inserted),
	(&["markup.deleted"], Token::Deleted),
	(&["meta.diff.header", "meta.diff.range"], Token::Keyword),
	(&["string", "constant.character", "meta.string"], Token::String),
	(&["constant.numeric", "constant.integer"], Token::Number),
	(&["keyword", "storage.type", "storage.modifier"], Token::Keyword),
	(
		&["entity.name.function", "support.function", "meta.function-call", "variable.function"],
		Token::Function,
	),
	(
		&[
			"entity.name.type",
			"support.type",
			"support.class",
			"entity.name.class",
			"entity.name.struct",
			"entity.name.enum",
			"entity.name.interface",
			"entity.name.trait",
		],
		Token::Type,
	),
	(&["keyword.operator", "punctuation.accessor"], Token::Operator),
	(&["punctuation"], Token::Punctuation),
	(&["variable", "entity.name", "meta.path"], Token::Variable),
	(&["constant"], Token::Number),
];

/// [`SCOPE_TOKENS`] with its scopes parsed.
static SCOPE_MATCHERS: LazyLock<Vec<(Vec<Scope>, Token)>> = LazyLock::new(|| {
	SCOPE_TOKENS
		.iter()
		.map(|(scopes, token)| {
			let scopes = scopes
				.iter()
				.map(|s| Scope::new(s).expect("a valid scope"))
				.collect();
			(scopes, *token)
		})
		.collect()
});

/// The category of one scope (uncached).
fn scope_token(scope: Scope) -> Option<Token> {
	SCOPE_MATCHERS
		.iter()
		.find(|(prefixes, _)| prefixes.iter().any(|p| p.is_prefix_of(scope)))
		.map(|(_, token)| *token)
}

thread_local! {
	/// Scope → category, per thread.
	static SCOPE_CACHE: RefCell<FxHashMap<Scope, Option<Token>>> =
		RefCell::new(FxHashMap::default());
}

/// The category of a scope stack: its innermost categorized scope.
fn stack_token(stack: &ScopeStack) -> Option<Token> {
	SCOPE_CACHE.with(|cache| {
		let mut cache = cache.borrow_mut();
		stack
			.as_slice()
			.iter()
			.rev()
			.find_map(|&scope| *cache.entry(scope).or_insert_with(|| scope_token(scope)))
	})
}

/// Stateful highlighter over a stream of lines.
///
/// Carries syntect's parser state across [`Self::push`]es, so highlighting
/// a text in chunks of whole lines gives the same spans as highlighting it in
/// one push. Only the final chunk may lack a trailing newline. Without a
/// grammar every line comes back plain.
pub struct HighlightStream {
	/// Parser and scope state; `None` passes through.
	state: Option<(ParseState, ScopeStack)>,
}

impl HighlightStream {
	/// A stream of `lang` source (plain without one).
	pub fn new(lang: Option<Lang>) -> Self {
		Self { state: lang.map(|lang| (ParseState::new(lang.0), ScopeStack::new())) }
	}

	/// Whether a grammar highlights this stream.
	pub const fn supported(&self) -> bool {
		self.state.is_some()
	}

	/// Highlights the next chunk: the spans of each of its lines (ranges
	/// within the line, excluding its line break).
	pub fn push(&mut self, chunk: &str) -> Vec<Spans> {
		let lines = LinesWithEndings::from(chunk);
		let Some((parse, stack)) = &mut self.state else {
			return lines.map(|_| Vec::new()).collect();
		};
		let ss = syntax_set();
		lines
			.map(|line| highlight_line(line, ss, parse, stack))
			.collect()
	}
}

/// Parses `line` (with its line break), advancing `parse` and `stack`, and
/// returns its spans.
fn highlight_line(
	line: &str,
	ss: &SyntaxSet,
	parse: &mut ParseState,
	stack: &mut ScopeStack,
) -> Spans {
	// A parse error leaves the line plain.
	let Ok(ops) = parse.parse_line(line, ss) else {
		return Vec::new();
	};
	let body = line.trim_end_matches(['\n', '\r']).len();
	let mut spans: Spans = Vec::new();
	let mut emit = |range: Range<usize>, stack: &ScopeStack| {
		let range = range.start.min(body)..range.end.min(body);
		if range.is_empty() {
			return;
		}
		let Some(token) = stack_token(stack) else {
			return;
		};
		// Adjacent spans of the same token merge.
		let merge = spans.last().is_some_and(|(last, prev)| {
			let touches = prev.end == range.start;
			*last == token && touches
		});
		if merge {
			if let Some((_, prev)) = spans.last_mut() {
				prev.end = range.end;
			}
		} else {
			spans.push((token, range));
		}
	};
	let mut prev = 0;
	for (offset, op) in ops {
		let offset = offset.min(line.len());
		if offset > prev {
			emit(prev..offset, stack);
		}
		prev = offset;
		// A malformed op sequence only loses styling.
		let _ = stack.apply(&op);
	}
	if prev < line.len() {
		emit(prev..line.len(), stack);
	}
	spans
}

/// Shared TypeScript warm source; a macro so `concat!` can extend it for TSX.
macro_rules! warm_typescript {
	() => {
		r#"import { readFile } from "node:fs/promises";
import type { Foo } from "./foo";
export * from "./bar";
/** Doc comment. */
// line comment
export interface Options<T extends object = {}> { readonly name?: string; items: T[]; [key: string]: unknown }
export type Mode = "a" | "b" | `c-${string}`;
enum Color { Red = 1, Green = "g" }
declare module "x" {}
@decorator()
export abstract class Service<T> extends Base implements Api {
	#count = 0;
	private static readonly map = new Map<string, number>();
	constructor(private readonly dep: Dep) { super(); }
	get value(): number { return this.#count; }
	async *run(this: Service<T>, ...args: unknown[]): AsyncGenerator<T> {
		const { a, b: [c, ...d] } = obj ?? {};
		let re = /ab+c/gi, n = 0x1f + 1_000n + 1.5e3;
		for await (const x of stream) { yield x as T; }
		try { await fn?.(a!, <T>b); } catch (err) { throw new Error(`bad ${err}`); } finally { n++; }
		switch (a) { case 1: break; default: return; }
		const arrow = async <U,>(u: U): Promise<U> => u satisfies U;
		label: while (n-- > 0 && !done || x instanceof Y) continue label;
		return typeof x === "string" ? x : void 0;
	}
}
function f(this: void, x?: number, cb: (e: Error) => void = () => {}): asserts x is number {}
"#
	};
}

/// Representative sources [`warm`] parses: entering the common contexts of
/// the big grammars compiles their regexes, which then live in the shared
/// syntax set for every later parse on any thread.
const WARM_SNIPPETS: &[(&str, &str)] = &[
	("ts", warm_typescript!()),
	(
		"tsx",
		concat!(
			warm_typescript!(),
			r#"export const C = (p: Props) => <div className="x" onClick={() => go(p.id)}>{p.children}<Foo<T> bar /></div>;
"#
		),
	),
	(
		"js",
		r"import x from 'y';
export default async function f(a = 1, ...b) { const { c } = a; return `t${c}` ?? null; }
class A { #p = 1; static m() { return /re/g.test(this.#p); } }
",
	),
	(
		"bash",
		r#"#!/usr/bin/env bash
# comment
set -euo pipefail
export FOO="bar $HOME ${VAR:-default} $(date +%s)"
for f in *.ts; do echo "$f" | grep -E 'x+' >> out.txt 2>&1; done
if [[ -n "$1" && $# -gt 0 ]]; then cd "$(dirname "$0")" || exit 1; fi
case "$x" in a|b) echo 'one' ;; *) printf '%s\n' "$x" ;; esac
fn() { local arr=(1 2 3); echo "${arr[@]}" $((1 + 2)); }
cat <<EOF
heredoc $x
EOF
git log --oneline -n 5 && bun test || true
"#,
	),
	(
		"python",
		r#"import os
from typing import Any
@dataclass
class A(Base):
    """Doc."""
    def f(self, x: int = 1, *args, **kw) -> str:
        # comment
        s = f"v {x!r:>4}" + 'y' + r"\d" + b"z"
        return [i for i in range(10) if i % 2] or {k: v for k, v in kw.items()}
async def g(): await h(); lambda y: y ** 2
"#,
	),
	(
		"rust",
		r##"use std::collections::HashMap;
/// Doc
#[derive(Debug, Clone)]
pub struct S<'a, T: Clone> { field: &'a [T], n: u32 }
impl<T> Trait for S<'_, T> where T: Send {
    fn f(&mut self, x: Option<i64>) -> Result<(), Box<dyn Error>> {
        let v = vec![1, 2]; let s = "str\n"; let c = 'c'; let r = r#"raw"#;
        match x { Some(n) if n > 0 => println!("{n}"), _ => {} }
        Ok(())
    }
}
"##,
	),
	(
		"markdown",
		r"# Title
Some **bold**, _italic_, `code`, [link](http://x.y) and ![img](a.png).
> quote
- item
  1. nested
| a | b |
|---|---|
| 1 | 2 |
```ts
const x = 1;
```
---
",
	),
];

/// Builds the grammars and scope matchers and compiles the regexes of the
/// commonly highlighted languages, on background threads (one per warm
/// snippet); returns at once.
pub fn warm() {
	let spawned = std::thread::Builder::new()
		.name(String::from("stencil-highlight-warm"))
		.spawn(|| {
			let ss = syntax_set();
			LazyLock::force(&SCOPE_MATCHERS);
			std::thread::scope(|scope| {
				for &(lang, code) in WARM_SNIPPETS {
					scope.spawn(move || {
						let Some(syntax) = find_syntax(ss, lang) else {
							return;
						};
						let mut parse = ParseState::new(syntax);
						for line in LinesWithEndings::from(code) {
							if parse.parse_line(line, ss).is_err() {
								break;
							}
						}
					});
				}
			});
		});
	// Without the thread the first highlight pays the compile cost instead.
	drop(spawned);
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The token of the first byte of `needle` on line `line` of `code`
	/// highlighted as `lang` (`None`: plain).
	fn token_at(lang: &str, code: &str, line: usize, needle: &str) -> Option<Token> {
		let spans = HighlightStream::new(Some(lookup(lang).expect("a grammar"))).push(code);
		let text = code.lines().nth(line).expect("the line");
		let at = text
			.find(needle)
			.unwrap_or_else(|| panic!("{needle:?} in {text:?}"));
		spans[line]
			.iter()
			.find(|(_, r)| r.contains(&at))
			.map(|(t, _)| *t)
	}

	/// A warm entry whose language fails to resolve is silently skipped,
	/// which would quietly bring back the first-highlight stall.
	#[test]
	fn warm_snippet_languages_resolve() {
		for (lang, _) in WARM_SNIPPETS {
			assert!(lookup(lang).is_some(), "warm snippet language {lang} has no syntax");
		}
	}

	#[test]
	fn stream_chunks_match_whole_text() {
		let code = "def f():\n\tx = \"\"\"doc\n\tstring\"\"\"\n\treturn x\n";
		let python = lookup("python");
		let whole = HighlightStream::new(python).push(code);
		let mut stream = HighlightStream::new(python);
		let chunked: Vec<Spans> = ["def f():\n", "\tx = \"\"\"doc\n\tstring\"\"\"\n", "\treturn x\n"]
			.into_iter()
			.flat_map(|chunk| stream.push(chunk))
			.collect();
		assert_eq!(chunked, whole);
		assert_eq!(whole.len(), 4);
		// The block string's second line is still a string: state carried over
		// (a bare docstring would be a documentation comment).
		assert_eq!(token_at("python", code, 2, "string"), Some(Token::String));
	}

	#[test]
	fn unknown_language_passes_through() {
		let mut stream = HighlightStream::new(None);
		assert!(!stream.supported());
		assert_eq!(stream.push("a\nb"), vec![Vec::new(), Vec::new()]);
		assert!(stream.push("").is_empty());
	}

	#[test]
	fn spans_stay_within_the_line_and_merge() {
		let code = "// one two\r\nlet x = 1;";
		let lines = HighlightStream::new(lookup("rust")).push(code);
		assert_eq!(lines.len(), 2);
		assert!(lines[0].iter().all(|(_, r)| r.end <= "// one two".len()));
		assert!(lines[1].iter().all(|(_, r)| r.end <= "let x = 1;".len()));
		// "one two" is one comment span, not one per word.
		let comment = lines[0].iter().find(|(t, _)| *t == Token::Comment);
		assert!(comment.is_some_and(|(_, r)| r.contains(&3) && r.contains(&9)), "{lines:?}");
		assert_eq!(token_at("rust", code, 1, "let"), Some(Token::Keyword));
	}

	#[test]
	fn language_by_path() {
		let name = |path: &str| language(path).map(Lang::name);
		assert_eq!(name("src/main.rs"), Some("Rust"));
		assert_eq!(name("a/b.ts"), Some("TypeScript"));
		assert_eq!(name("App.TSX"), Some("TypeScriptReact"));
		assert_eq!(name("x.mjs"), Some("JavaScript"));
		assert_eq!(name("sub/Makefile"), Some("Makefile"));
		assert_eq!(name("page.astro"), Some("Astro"));
		assert_eq!(name("flake.nix"), Some("Nix"));
		assert_eq!(name("README"), None);
		assert_eq!(name("data.unknownext"), None);
	}

	#[test]
	fn highlights_nix_vendored_syntax() {
		let code = "{ pkgs ? import <nixpkgs> {} }:\nlet message = \"hello\"; in pkgs.writeText \
		            \"msg\" message # greeting\n";
		assert_eq!(token_at("nix", code, 1, "let"), Some(Token::Keyword));
		assert_eq!(token_at("nix", code, 1, "hello"), Some(Token::String));
		assert_eq!(token_at("nix", code, 1, "greeting"), Some(Token::Comment));
	}

	#[test]
	fn highlights_mermaid_vendored_syntax() {
		assert!(lookup("mmd").is_some());
		let code = "graph TD\n  A[\"Start\"] --> B\n  %% note\n";
		assert_eq!(token_at("mermaid", code, 0, "graph"), Some(Token::Keyword));
		assert_eq!(token_at("mermaid", code, 1, "Start"), Some(Token::String));
		assert_eq!(token_at("mermaid", code, 1, "-->"), Some(Token::Keyword));
		assert_eq!(token_at("mermaid", code, 2, "note"), Some(Token::Comment));
	}

	/// With the JavaScript grammar, TS type annotations corrupted parser
	/// state and a later template literal painted the rest of the file as a
	/// string.
	#[test]
	fn typescript_template_literal_does_not_leak_string_state() {
		let code = "function icons(): Record<\"close\" | \"hunk\", string> {\n\treturn \
		            {};\n}\nfunction chip(label: string): string {\n\tconst text = ` ${label} \
		            `;\n\treturn text;\n}\nconst zzz = 1;\n";
		let last = code.lines().count() - 1;
		assert_eq!(token_at("ts", code, last, "const"), Some(Token::Keyword));
		assert_eq!(token_at("ts", code, last, "1"), Some(Token::Number));
	}

	/// `.astro` needs its own grammar: HTML treats the `---` TypeScript
	/// frontmatter as plain text.
	#[test]
	fn highlights_astro_vendored_syntax() {
		let code = "---\nimport { Menu } from '@lucide/astro';\nconst locale = \
		            localeOf(path);\n---\n\n<a class=\"nav\">{locale === 'tr' ? 'EN' : 'TR'}</a>\n";
		assert_eq!(token_at("astro", code, 1, "import"), Some(Token::Keyword));
		assert_eq!(token_at("astro", code, 1, "@lucide"), Some(Token::String));
		assert_eq!(token_at("astro", code, 2, "localeOf"), Some(Token::Function));
		assert_eq!(token_at("astro", code, 5, "a "), Some(Token::Variable));
		assert_eq!(token_at("astro", code, 5, "tr"), Some(Token::String));
	}
}
