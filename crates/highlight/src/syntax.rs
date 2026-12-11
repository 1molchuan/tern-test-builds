//! The syntect engine: grammars, scope-to-[`Token`] folding and the
//! stateful [`HighlightStream`].

use std::{cell::RefCell, ops::Range, sync::LazyLock};
#[cfg(native)]
use std::{
	path::{Path, PathBuf},
	sync::OnceLock,
};

use stencil_hash::HashMap;
#[cfg(native)]
use stencil_thread::Qos;
#[cfg(native)]
use syntect::parsing::SyntaxDefinition;
use syntect::{
	parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet},
	util::LinesWithEndings,
};

use super::{
	isa::Isa,
	token::{Spans, Token},
};

/// A resolved grammar.
#[derive(Clone, Copy)]
pub struct Lang(&'static SyntaxReference);

impl Lang {
	/// The grammar's name (`Rust`, `TypeScriptReact`, …).
	pub fn name(self) -> &'static str {
		&self.0.name
	}

	/// A fresh parser state for this grammar (the start of a text).
	pub(super) fn fresh(self) -> (ParseState, ScopeStack) {
		(ParseState::new(self.0), ScopeStack::new())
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

/// The folder of the user's own grammars ([`user_syntaxes`]).
#[cfg(native)]
static USER_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Adds the `*.sublime-syntax` grammars in `dir` to the grammar set.
///
/// They cover the languages the built-in grammars do not know and win a
/// lookup by name or extension they share with a built-in one (name a
/// grammar `Rust` or list `rs` and it highlights Rust).
///
/// Must run before the first highlight (the set is built once, on first use,
/// and reads the folder then): a later call, or a second one, is ignored with
/// a warning. A missing folder adds nothing; a grammar that does not load is
/// skipped with a warning, the rest still load. Grammars use syntect's
/// [Sublime syntax](https://www.sublimetext.com/docs/syntax.html) format;
/// their scopes fold into [`Token`]s as the built-in ones' do.
#[cfg(native)]
pub fn user_syntaxes(dir: PathBuf) {
	if LazyLock::get(&SYNTAX_SET).is_some() {
		tracing::warn!(dir = %dir.display(), "grammars already loaded: user grammars ignored");
	} else if let Err(dir) = USER_DIR.set(dir) {
		tracing::warn!(dir = %dir.display(), "user grammar folder already set: ignored");
	}
}

/// The grammars: bat's set (`two-face`) plus the vendored `syntaxes/`,
/// precompiled by `build.rs` (each grammar's contexts decompress on its
/// first use), plus the user's ([`user_syntaxes`]).
#[cfg(native)]
static SYNTAX_SET: LazyLock<SyntaxSet> = LazyLock::new(|| {
	let _span = tracing::debug_span!("load_syntaxes").entered();
	let started = std::time::Instant::now();
	let set: SyntaxSet = syntect::dumps::from_uncompressed_data(include_bytes!(concat!(
		env!("OUT_DIR"),
		"/syntaxes.packdump"
	)))
	.expect("the grammar dump build.rs wrote");
	let set = match USER_DIR.get() {
		Some(dir) => with_user_grammars(set, dir),
		None => set,
	};
	tracing::info!(
		grammars = set.syntaxes().len(),
		elapsed = ?started.elapsed(),
		"grammar set loaded"
	);
	set
});

/// `set` with the grammars of `dir` linked in after its own, so they win
/// every lookup they share with one; `set` itself when `dir` has none.
#[cfg(native)]
fn with_user_grammars(set: SyntaxSet, dir: &Path) -> SyntaxSet {
	let defs = read_user_grammars(dir);
	if defs.is_empty() {
		return set;
	}
	let mut builder = set.into_builder();
	for def in defs {
		builder.add(def);
	}
	builder.build()
}

/// The grammars in `dir`'s `*.sublime-syntax` files, in file name order. A
/// file that does not read or parse (a regex that does not compile
/// included) is skipped with a warning.
#[cfg(native)]
fn read_user_grammars(dir: &Path) -> Vec<SyntaxDefinition> {
	let Ok(entries) = std::fs::read_dir(dir) else {
		return Vec::new();
	};
	let mut files: Vec<PathBuf> = entries
		.flatten()
		.map(|entry| entry.path())
		.filter(|path| path.extension().is_some_and(|ext| ext == "sublime-syntax"))
		.collect();
	files.sort();
	files
		.into_iter()
		.filter_map(|path| {
			let loaded = std::fs::read_to_string(&path)
				.map_err(|e| e.to_string())
				.and_then(|src| {
					let stem = path.file_stem().and_then(|s| s.to_str());
					SyntaxDefinition::load_from_str(&src, true, stem).map_err(|e| e.to_string())
				});
			loaded
				.inspect_err(|error| {
					tracing::warn!(file = %path.display(), %error, "user grammar skipped");
				})
				.ok()
		})
		.collect()
}

// Regexes in the dump are compiled lazily. Use the pack prevalidated by
// two-face for fancy-regex: deserializing the Oniguruma dump would succeed
// but unsupported patterns would panic when a line first reached them.
#[cfg(wasm)]
static SYNTAX_SET: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);

/// The grammars.
pub fn syntax_set() -> &'static SyntaxSet {
	&SYNTAX_SET
}

/// Language aliases: (names and extensions, syntax name), checked before the
/// grammars' own names and extensions: kit's pick where grammars claim the
/// same extension (`fs`, `asm`) and the code-block names of grammars named
/// otherwise (`fsharp`, `gdscript`).
const LANG_ALIASES: &[(&[&str], &str)] = &[
	(&["ts", "mts", "cts", "typescript"], "TypeScript"),
	(&["tsx"], "TypeScriptReact"),
	// bat's set keeps syntect's old `JavaScript` beside `JavaScript (Babel)`;
	// the old one never returns on deeply nested code.
	(&["js", "jsx", "javascript", "mjs", "cjs"], "JavaScript (Babel)"),
	(&["py", "python"], "Python"),
	(&["rb", "ruby"], "Ruby"),
	(&["jl", "julia"], "Julia"),
	(&["nix"], "Nix"),
	(&["mermaid", "mmd"], "Mermaid"),
	(&["tla", "tlaplus", "tla+"], "TLA+"),
	(&["rs", "rust"], "Rust"),
	(&["go", "golang"], "Go"),
	(&["java"], "Java"),
	(&["kt", "kts", "kotlin"], "Kotlin"),
	(&["swift"], "Swift"),
	(&["c"], "C"),
	(&["cpp", "cc", "cxx", "c++", "hpp", "hxx", "hh"], "C++"),
	(&["cs", "csharp"], "C#"),
	(&["wgsl"], "WGSL"),
	(&["hlsl", "hlsli"], "HLSL"),
	(&["metal", "msl"], "Metal"),
	(&["cu", "cuh", "cuda"], "CUDA"),
	(&["ptx"], "PTX"),
	(&["php"], "PHP"),
	(&["sh", "bash", "zsh", "shell"], "Bash"),
	(&["ps1", "powershell"], "PowerShell"),
	(&["html", "htm"], "HTML"),
	(&["vue"], "Vue Component"),
	(&["svelte"], "Svelte"),
	(&["astro"], "Astro"),
	(&["css"], "CSS"),
	(&["scss"], "SCSS"),
	(&["sass"], "Sass"),
	(&["less"], "Less"),
	(&["json"], "JSON"),
	(&["yaml", "yml"], "YAML"),
	(&["toml"], "TOML"),
	(&["xml"], "XML"),
	(&["md", "markdown"], "Markdown"),
	// TikZ is TeX: LaTeX's grammar reads it.
	(&["tikz"], "LaTeX"),
	(&["sql"], "SQL"),
	// Luau (Roblox, app plugins) is Lua plus types: Lua's grammar reads it.
	(&["lua", "luau"], "Lua"),
	(&["r"], "R"),
	(&["scala"], "Scala"),
	(&["clj", "clojure"], "Clojure"),
	(&["el", "elisp", "emacs-lisp", "emacslisp"], "Lisp"),
	(&["ex", "exs", "elixir"], "Elixir"),
	(&["erl", "erlang"], "Erlang"),
	(&["hs", "haskell"], "Haskell"),
	(&["ml", "ocaml"], "OCaml"),
	(&["vim"], "VimL"),
	(&["graphql", "gql"], "GraphQL"),
	(&["proto", "protobuf"], "Protocol Buffer"),
	(&["tf", "hcl", "terraform"], "Terraform"),
	(&["dockerfile", "docker", "containerfile"], "Dockerfile"),
	(&["makefile", "make", "just", "justfile"], "Makefile"),
	(&["cmake", "cmakelists"], "CMake"),
	(&["ini", "cfg", "conf", "config"], "INI"),
	(&["diff", "patch"], "Diff"),
	(&["gitignore"], "Git Ignore"),
	(&["gitattributes"], "Git Attributes"),
	// GLSL claims `.fs` too, for fragment shaders that mostly say `.frag`.
	(&["fs", "fsharp"], "F#"),
	(&["fortran"], "Fortran (Modern)"),
	(&["gdscript", "godot"], "GDScript (Godot Engine)"),
	(&["apache", "apacheconf"], "Apache Conf"),
	(&["ll", "llvm", "llvm-ir"], "LLVM IR"),
	(&["x86asm", "x86", "x86_64", "x86-64", "x64", "amd64", "nasm", "masm", "yasm"], "x86 Assembly"),
	(&["arm64", "aarch64"], "ARM64 Assembly"),
	// Assembly that names no instruction set reads as this machine's (`s`
	// stays R's, whose grammar claims it; `.s` files resolve in [`language`]).
	(&["asm", "assembly", "gas"], assembly(Isa::HOST)),
];

/// The grammar of `isa`'s assembly.
const fn assembly(isa: Isa) -> &'static str {
	match isa {
		Isa::X86 => "x86 Assembly",
		Isa::Arm64 => "ARM64 Assembly",
	}
}

/// The syntax name `lang` aliases (case-insensitive).
fn find_alias(lang: &str) -> Option<&'static str> {
	LANG_ALIASES
		.iter()
		.find(|(aliases, _)| aliases.iter().any(|a| lang.eq_ignore_ascii_case(a)))
		.map(|(_, target)| *target)
}

/// The grammar of a language token: an alias, else a file extension or a
/// syntax name (the last grammar that claims it).
fn find_syntax<'a>(ss: &'a SyntaxSet, lang: &str) -> Option<&'a SyntaxReference> {
	if lang.is_empty() {
		return None;
	}
	match find_alias(lang) {
		Some(alias) => ss
			.find_syntax_by_name(alias)
			.or_else(|| ss.find_syntax_by_token(alias)),
		None => ss.find_syntax_by_token(lang),
	}
}

/// The grammar of a language name, token or extension (`rust`, `tsx`,
/// `Makefile`).
pub fn lookup(lang: &str) -> Option<Lang> {
	find_syntax(syntax_set(), lang).map(Lang)
}

/// The grammar for a file path.
///
/// Special file names (`Dockerfile*`, `Containerfile`, `justfile`,
/// `CMakeLists.txt`, `Makefile`, `.emacs`), assembly (`.s`, `.S`, `.asm`:
/// the instruction set a word of the path names, else this machine's for
/// `.s` and x86, NASM's and MASM's, for `.asm`), the whole file name where a
/// grammar lists it (`requirements.txt`, `nginx.conf`, `go.mod`), then the
/// longest compound extension a grammar lists (`blade.php` before `php` in
/// `view.blade.php`), else the extension (for a dotfile, its name after the
/// dot).
pub fn language(path: &str) -> Option<Lang> {
	let base = path.rsplit(['/', '\\']).next().unwrap_or(path);
	let lower = base.to_ascii_lowercase();
	let ext = lower.rsplit_once('.').map(|(_, ext)| ext);
	let special = match lower.as_str() {
		"containerfile" => Some("dockerfile"),
		"justfile" => Some("just"),
		"cmakelists.txt" => Some("cmake"),
		"makefile" | "gnumakefile" => Some("makefile"),
		".emacs" => Some("emacs-lisp"),
		name if name == "dockerfile" || name.starts_with("dockerfile.") => Some("dockerfile"),
		_ if ext == Some("s") => Some(assembly(Isa::named(path).unwrap_or(Isa::HOST))),
		_ if ext == Some("asm") => Some(assembly(Isa::named(path).unwrap_or(Isa::X86))),
		_ => None,
	};
	if let Some(lang) = special {
		return lookup(lang);
	}
	let ss = syntax_set();
	let compound = base
		.match_indices('.')
		.map(|(at, _)| &base[at + 1..])
		.filter(|suffix| suffix.contains('.'));
	std::iter::once(base)
		.chain(compound)
		.find_map(|name| ss.find_syntax_by_extension(name))
		.map(Lang)
		.or_else(|| ext.and_then(lookup))
}

/// Scopes each category starts with, checked in order: the first category
/// with a prefix of a scope wins, so narrower prefixes come before the
/// broader ones they share a start with.
const SCOPE_TOKENS: &[(&[&str], Token)] = &[
	(&["comment.block.documentation", "comment.line.documentation"], Token::DocComment),
	(&["comment"], Token::Comment),
	(&["markup.inserted"], Token::Inserted),
	(&["markup.deleted"], Token::Deleted),
	(&["meta.diff.header", "meta.diff.range"], Token::Keyword),
	// Before `entity.name` (a Markdown heading's text) and `punctuation`.
	(
		&["markup.heading", "entity.name.section.markdown", "punctuation.definition.heading"],
		Token::Heading,
	),
	// Before `string` (`string.other.link`); a link's text has no scope of
	// its own inside `meta.link`.
	(&["markup.underline.link", "meta.link", "meta.image", "string.other.link"], Token::Link),
	// Before `string`, `constant.character` and `constant.other`.
	(
		&[
			"constant.character.escape",
			"constant.character.entity",
			"constant.other.placeholder",
			"constant.other.format-spec",
		],
		Token::Escape,
	),
	// Inline code reads as a literal. Not `meta.string`: it spans a whole
	// string, interpolations included, and grammars clear only `string.*`
	// inside `{x}`, `#{x}` or `$(x)`.
	(&["string", "constant.character", "markup.raw.inline"], Token::String),
	(&["constant.numeric", "constant.integer"], Token::Number),
	// Before `storage.modifier` (shader attributes) and `variable` (an
	// attribute's or decorator's name; its `#`/`@` stays punctuation).
	(
		&["support.macro", "entity.name.macro", "variable.annotation", "storage.modifier.attribute"],
		Token::Macro,
	),
	// Before `keyword`, which prefixes `keyword.operator`.
	(&["keyword.operator", "punctuation.accessor"], Token::Operator),
	(&["keyword", "storage.type", "storage.modifier"], Token::Keyword),
	(
		&["entity.name.function", "support.function", "meta.function-call", "variable.function"],
		Token::Function,
	),
	// Before `entity.name.tag` (TOML and YAML keys), `support.type` and
	// `variable`.
	(
		&[
			"entity.name.tag.toml",
			"entity.name.tag.yaml",
			"support.type.property-name",
			"support.variable.property",
			"meta.object-literal.key",
			"meta.mapping.key",
			"entity.other.attribute-name",
			"variable.other.member",
			"variable.other.property",
			"variable.other.object.property",
			"variable.object.property",
			"variable.other.key",
		],
		Token::Property,
	),
	(&["entity.name.tag"], Token::Tag),
	// Before `entity.name`, `variable` and the `constant` catch-all.
	(
		&[
			"constant.language",
			"constant.other",
			"support.constant",
			"entity.name.constant",
			"variable.other.enummember",
		],
		Token::Constant,
	),
	(
		&[
			"entity.name.type",
			"support.type",
			"support.class",
			"entity.name.table",
			"entity.name.section",
			"entity.name.class",
			"entity.name.struct",
			"entity.name.enum",
			"entity.name.interface",
			"entity.name.trait",
		],
		Token::Type,
	),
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
	static SCOPE_CACHE: RefCell<HashMap<Scope, Option<Token>>> =
		RefCell::new(HashMap::default());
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
/// grammar every line comes back plain. A clone goes on from the same state.
#[derive(Clone)]
pub struct HighlightStream {
	/// Parser and scope state; `None` passes through.
	state: Option<(ParseState, ScopeStack)>,
}

impl HighlightStream {
	/// A stream of `lang` source (plain without one).
	pub fn new(lang: Option<Lang>) -> Self {
		Self { state: lang.map(Lang::fresh) }
	}

	/// Whether a grammar highlights this stream.
	pub const fn supported(&self) -> bool {
		self.state.is_some()
	}

	/// Advances one line; a tracker can skip producing spans offscreen.
	#[cfg(wasm)]
	pub(super) fn scan(
		&mut self,
		line: &str,
		emit: Option<&mut dyn FnMut(Token, Range<usize>)>,
	) -> bool {
		self
			.state
			.as_mut()
			.is_some_and(|(parse, stack)| scan_line(line, syntax_set(), parse, stack, emit))
	}

	/// Highlights the next chunk: the spans of each of its lines (ranges
	/// within the line, excluding its line break).
	pub fn push(&mut self, chunk: &str) -> Vec<Spans> {
		let lines = LinesWithEndings::from(chunk);
		let Some((parse, stack)) = &mut self.state else {
			return lines.map(|_| Vec::new()).collect();
		};
		let ss = syntax_set();
		let mut failed = 0_usize;
		let out: Vec<Spans> = lines
			.map(|line| {
				let (spans, parsed) = highlight_line(line, ss, parse, stack);
				failed += usize::from(!parsed);
				spans
			})
			.collect();
		if failed > 0 {
			tracing::debug!(failed, lines = out.len(), "syntect could not parse some lines");
		}
		out
	}
}

/// Parses `line` (with its line break), advancing `parse` and `stack`, and
/// returns its spans and whether it parsed.
fn highlight_line(
	line: &str,
	ss: &SyntaxSet,
	parse: &mut ParseState,
	stack: &mut ScopeStack,
) -> (Spans, bool) {
	let mut spans: Spans = Vec::new();
	let parsed = scan_line(
		line,
		ss,
		parse,
		stack,
		Some(&mut |token, range| push_merged(&mut spans, token, range)),
	);
	(spans, parsed)
}

/// Parses `line` (with its line break), advancing `parse` and `stack`, and
/// hands `emit` each categorized run in order (within the line's body,
/// unmerged); without `emit` it only advances the state. A parse error
/// leaves the line plain and returns `false`.
pub fn scan_line(
	line: &str,
	ss: &SyntaxSet,
	parse: &mut ParseState,
	stack: &mut ScopeStack,
	mut emit: Option<&mut dyn FnMut(Token, Range<usize>)>,
) -> bool {
	let Ok(ops) = parse.parse_line(line, ss) else {
		return false;
	};
	let body = line.trim_end_matches(['\n', '\r']).len();
	let mut run = |range: Range<usize>, stack: &ScopeStack| {
		let Some(emit) = emit.as_deref_mut() else {
			return;
		};
		let range = range.start.min(body)..range.end.min(body);
		if range.is_empty() {
			return;
		}
		if let Some(token) = stack_token(stack) {
			emit(token, range);
		}
	};
	let mut prev = 0;
	for (offset, op) in ops {
		let offset = offset.min(line.len());
		if offset > prev {
			run(prev..offset, stack);
		}
		prev = offset;
		// A malformed op sequence only loses styling.
		let _ = stack.apply(&op);
	}
	if prev < line.len() {
		run(prev..line.len(), stack);
	}
	true
}

/// Appends a run to a line's spans, merging it into the previous span when
/// that one has the same token and touches it.
pub fn push_merged<P: Copy + PartialEq>(
	spans: &mut Vec<(Token, Range<P>)>,
	token: Token,
	range: Range<P>,
) {
	if let Some((last, prev)) = spans.last_mut()
		&& *last == token
		&& prev.end == range.start
	{
		prev.end = range.end;
		return;
	}
	spans.push((token, range));
}

/// Shared TypeScript warm source; a macro so `concat!` can extend it for TSX.
#[cfg(native)]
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
#[cfg(native)]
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

/// Warms the grammars, scope matchers and regexes of commonly highlighted
/// languages.
///
/// Jobs run in the user pool (one per warm snippet); this returns at once.
/// The first highlight waits on the grammars this builds.
#[cfg(native)]
pub fn warm() {
	let pool = stencil_thread::pool(Qos::User);
	pool.spawn(move || {
		let _span = tracing::debug_span!("warm_highlighter").entered();
		let ss = syntax_set();
		LazyLock::force(&SCOPE_MATCHERS);
		for &(lang, code) in WARM_SNIPPETS {
			pool.spawn(move || {
				let _span = tracing::debug_span!("warm_grammar", lang).entered();
				let Some(syntax) = find_syntax(ss, lang) else {
					tracing::debug!(lang, "no grammar to warm");
					return;
				};
				let mut parse = ParseState::new(syntax);
				for line in LinesWithEndings::from(code) {
					if let Err(e) = parse.parse_line(line, ss) {
						tracing::debug!(lang, error = %e, "warm snippet failed to parse");
						break;
					}
				}
			});
		}
	});
}

#[cfg(all(test, native))]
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

	/// Every alias must reach its own target grammar: a target with no grammar
	/// (a misspelled or renamed syntax name) leaves its language plain without
	/// any error.
	#[test]
	fn every_alias_resolves_to_its_target() {
		let ss = syntax_set();
		let wrong: Vec<_> = LANG_ALIASES
			.iter()
			.flat_map(|(aliases, target)| aliases.iter().map(move |alias| (*alias, *target)))
			.filter_map(|(alias, target)| {
				let want = ss
					.find_syntax_by_name(target)
					.or_else(|| ss.find_syntax_by_token(target))
					.map(Lang);
				let found = lookup(alias);
				(want.is_none() || found != want).then_some((alias, target, found))
			})
			.collect();
		assert!(wrong.is_empty(), "aliases missing their target (alias, target, found): {wrong:?}");
	}

	/// Code inside a Python f-string's `{…}` painted as string: the grammar
	/// clears `string` there but keeps `meta.string` around the whole literal,
	/// which counted as string.
	#[test]
	fn interpolated_code_is_not_string() {
		let code = "s = f\"a {b} c\"\n";
		assert_eq!(token_at("python", code, 0, "a "), Some(Token::String));
		assert_eq!(token_at("python", code, 0, "b}"), None);
		assert_eq!(token_at("python", code, 0, " c"), Some(Token::String));
	}

	/// Every vendored grammar parses a representative line without a parse
	/// error (an include it can't resolve in bat's set would fail here).
	#[test]
	fn vendored_grammars_parse() {
		for (lang, code) in [
			("cmake", "cmake_minimum_required(VERSION 3.10)\nstring(REGEX MATCH \"a+\" out \"aa\")\n"),
			("ini", "[s]\nk=v ; c\n"),
			("gitignore", "# c\n!/target/*.rs\n"),
			("kt", "fun main() { val s = \"x$y\" }\n"),
			("sk", "kernel k(a: global bf16[M, K]) threads(128) { let x = a[0, 0]; }\n"),
			("blade", "@if($a) {{ $b }} @endif\n@php $c = 1; @endphp\n{{-- note --}}\n"),
		] {
			let lang_ref = lookup(lang).unwrap_or_else(|| panic!("{lang}"));
			let (mut parse, _) = lang_ref.fresh();
			for line in LinesWithEndings::from(code) {
				assert!(parse.parse_line(line, syntax_set()).is_ok(), "{lang}: {line:?}");
			}
		}
	}

	#[test]
	fn sklang_folds_into_tokens() {
		let code = "// head\nkernel gemm[BK: int = 16](a: global bf16[M, K], out: global f32[8]) \
		            threads(256) grid(1) {\n\tpipe ab: stages(4) { a: bf16x2[8, BK] }\n\tvar acc: \
		            warpgroup f32[64, 8] = 0.0;\n\tconsume ab @defer(1) { acc += ab.a @ ab.b.T; \
		            }\n\tfor i in tid..0xFF step nthreads { out[i] = max(warp.sum(1_000), 1e-5) as \
		            f32; }\n}\n";
		assert_eq!(token_at("sk", code, 0, "head"), Some(Token::Comment));
		assert_eq!(token_at("sk", code, 1, "kernel"), Some(Token::Keyword));
		assert_eq!(token_at("sk", code, 1, "gemm"), Some(Token::Function));
		assert_eq!(token_at("sk", code, 1, "int"), Some(Token::Type));
		assert_eq!(token_at("sk", code, 1, "global"), Some(Token::Keyword));
		assert_eq!(token_at("sk", code, 1, "bf16"), Some(Token::Type));
		assert_eq!(token_at("sk", code, 1, "threads"), Some(Token::Keyword));
		assert_eq!(token_at("sk", code, 1, "grid"), Some(Token::Keyword));
		assert_eq!(token_at("sk", code, 2, "ab"), Some(Token::Type));
		assert_eq!(token_at("sk", code, 2, "stages"), Some(Token::Keyword));
		assert_eq!(token_at("sk", code, 2, "bf16x2"), Some(Token::Type));
		assert_eq!(token_at("sk", code, 3, "acc"), Some(Token::Variable));
		assert_eq!(token_at("sk", code, 3, "warpgroup"), Some(Token::Keyword));
		assert_eq!(token_at("sk", code, 3, "0.0"), Some(Token::Number));
		assert_eq!(token_at("sk", code, 4, "defer"), Some(Token::Macro));
		// Matmul has a space after its `@`: an operator, not an attribute.
		assert_eq!(token_at("sk", code, 4, "@ ab"), Some(Token::Operator));
		assert_eq!(token_at("sk", code, 5, "for"), Some(Token::Keyword));
		assert_eq!(token_at("sk", code, 5, "tid"), Some(Token::Constant));
		assert_eq!(token_at("sk", code, 5, "0xFF"), Some(Token::Number));
		assert_eq!(token_at("sk", code, 5, "max"), Some(Token::Function));
		assert_eq!(token_at("sk", code, 5, "warp.sum"), Some(Token::Function));
		assert_eq!(token_at("sk", code, 5, "1_000"), Some(Token::Number));
		assert_eq!(token_at("sk", code, 5, "1e-5"), Some(Token::Number));
		assert_eq!(token_at("sk", code, 5, "as"), Some(Token::Operator));
		// Indexing is not a call.
		assert_eq!(token_at("sk", code, 5, "out["), None);
	}

	/// A user grammar's language resolves by extension and name, wins over a
	/// built-in grammar claiming the same, and a broken file is skipped
	/// without costing the rest.
	#[test]
	fn user_grammars_join_and_override() {
		let dir = tempfile::tempdir().expect("a temp dir");
		let write = |name: &str, src: &str| {
			std::fs::write(dir.path().join(name), src).expect("a written grammar");
		};
		write(
			"zed.sublime-syntax",
			"%YAML 1.2\n---\nname: Zed\nfile_extensions: [zed]\nscope: source.zed\ncontexts:\n  \
			 main:\n    - match: '\\bwidget\\b'\n      scope: keyword.control.zed\n    - match: \
			 '#.*'\n      scope: comment.line.zed\n",
		);
		// Replaces the built-in `.ini`.
		write(
			"ini.sublime-syntax",
			"%YAML 1.2\n---\nname: INI\nfile_extensions: [ini]\nscope: source.ini\ncontexts:\n  \
			 main:\n    - match: 'mine'\n      scope: keyword.control.ini\n",
		);
		write("broken.sublime-syntax", "name: [unclosed\n");
		write(
			"badregex.sublime-syntax",
			"%YAML 1.2\n---\nname: Bad\nfile_extensions: [bad]\nscope: source.bad\ncontexts:\n  \
			 main:\n    - match: '(unclosed'\n      scope: keyword.control.bad\n",
		);
		write(
			"badref.sublime-syntax",
			"%YAML 1.2\n---\nname: Ref\nfile_extensions: [ref]\nscope: source.ref\ncontexts:\n  \
			 main:\n    - match: 'x'\n      push: nowhere\n",
		);
		write("notes.txt", "not a grammar");
		let set = with_user_grammars(
			syntect::dumps::from_uncompressed_data(include_bytes!(concat!(
				env!("OUT_DIR"),
				"/syntaxes.packdump"
			)))
			.expect("the dump"),
			dir.path(),
		);
		let find = |token: &str| set.find_syntax_by_token(token).map(|s| s.name.as_str());
		assert_eq!(find("zed"), Some("Zed"));
		assert_eq!(find("ini"), Some("INI"));
		assert_eq!(find("bad"), None);
		// An unresolved context reference links to nothing, as in any set.
		assert_eq!(find("ref"), Some("Ref"));
		assert_eq!(find("rs"), Some("Rust"));
		let ini = set.find_syntax_by_token("ini").expect("INI");
		assert_eq!(ini.file_extensions, ["ini"], "the user's INI replaced bat's");
		let mut parse = ParseState::new(set.find_syntax_by_token("zed").expect("Zed"));
		let mut stack = ScopeStack::new();
		let mut tokens = Vec::new();
		scan_line(
			"widget # c\n",
			&set,
			&mut parse,
			&mut stack,
			Some(&mut |token, range| tokens.push((token, range))),
		);
		assert_eq!(tokens, [(Token::Keyword, 0..6), (Token::Comment, 7..10)]);
	}

	#[test]
	fn missing_user_folder_adds_nothing() {
		assert!(read_user_grammars(Path::new("/nonexistent/stencil/syntaxes")).is_empty());
	}

	#[test]
	fn ini_folds_into_tokens() {
		let code = "; top\n[core]\nname = \"x y\" # c\nsize: 12\nbare = some value\nok=true\n";
		assert_eq!(token_at("ini", code, 0, "top"), Some(Token::Comment));
		assert_eq!(token_at("ini", code, 1, "core"), Some(Token::Type));
		assert_eq!(token_at("ini", code, 2, "name"), Some(Token::Property));
		assert_eq!(token_at("ini", code, 2, "x y"), Some(Token::String));
		assert_eq!(token_at("ini", code, 2, "c"), Some(Token::Comment));
		assert_eq!(token_at("ini", code, 3, "12"), Some(Token::Number));
		assert_eq!(token_at("ini", code, 4, "some value"), Some(Token::String));
		assert_eq!(token_at("ini", code, 5, "true"), Some(Token::Constant));
	}

	#[test]
	fn toml_folds_into_tokens() {
		let code = "# top\n[package]\nname = \"stencil\"\nversion = 3\nok = true\n[[bin]]\n";
		assert_eq!(token_at("toml", code, 0, "top"), Some(Token::Comment));
		assert_eq!(token_at("toml", code, 1, "package"), Some(Token::Type));
		assert_eq!(token_at("toml", code, 1, "["), Some(Token::Punctuation));
		assert_eq!(token_at("toml", code, 2, "name"), Some(Token::Property));
		assert_eq!(token_at("toml", code, 2, "stencil"), Some(Token::String));
		assert_eq!(token_at("toml", code, 3, "3"), Some(Token::Number));
		assert_eq!(token_at("toml", code, 4, "true"), Some(Token::Constant));
		assert_eq!(token_at("toml", code, 5, "bin"), Some(Token::Type));
	}

	/// Regression: unclosed `test('…', async () => {` lines nested syntect's
	/// old JavaScript grammar past its stack cap, where it grew the stack
	/// without consuming input and highlighting never returned.
	#[test]
	fn deeply_nested_javascript_returns() {
		let code = "test('example', async () => {\n".repeat(20);
		let (tx, rx) = flume::unbounded();
		stencil_thread::Builder::new("nested-js", stencil_thread::Qos::User)
			.spawn(move || {
				let _ = tx.send(HighlightStream::new(lookup("javascript")).push(&code).len());
			})
			.expect("spawned the highlighting thread");
		let lines = rx
			.recv_timeout(std::time::Duration::from_secs(10))
			.expect("highlighting nested JavaScript did not return");
		assert_eq!(lines, 20);
	}

	#[test]
	fn language_by_path() {
		let name = |path: &str| language(path).map(Lang::name);
		assert_eq!(name("src/main.rs"), Some("Rust"));
		assert_eq!(name("a/b.ts"), Some("TypeScript"));
		assert_eq!(name("App.TSX"), Some("TypeScriptReact"));
		assert_eq!(name("x.mjs"), Some("JavaScript (Babel)"));
		assert_eq!(name("sub/Makefile"), Some("Makefile"));
		assert_eq!(name("page.astro"), Some("Astro"));
		// A compound extension a grammar lists beats the last one.
		assert_eq!(name("resources/views/x.blade.php"), Some("Blade"));
		assert_eq!(name("x.php"), Some("PHP"));
		assert_eq!(name("flake.nix"), Some("Nix"));
		assert_eq!(name("shaders/blur.wgsl"), Some("WGSL"));
		assert_eq!(name("Common.hlsli"), Some("HLSL"));
		assert_eq!(name("post.fx"), Some("HLSL"));
		assert_eq!(name("Shaders.metal"), Some("Metal"));
		assert_eq!(name("kernels/scan.cu"), Some("CUDA"));
		assert_eq!(name("include/reduce.CUH"), Some("CUDA"));
		assert_eq!(name("build/scale.ptx"), Some("PTX"));
		assert_eq!(name("plugins/init.luau"), Some("Lua"));
		assert_eq!(name("src/app.gleam"), Some("Gleam"));
		assert_eq!(name("opt/a.ll"), Some("LLVM IR"));
		assert_eq!(name("arch/arm64/kernel/head.S"), Some("ARM64 Assembly"));
		assert_eq!(name("runtime/asm_amd64.s"), Some("x86 Assembly"));
		assert_eq!(name("start.s"), Some(assembly(Isa::HOST)));
		assert_eq!(name("win/arm64/thunk.asm"), Some("ARM64 Assembly"));
		assert_eq!(name("boot.asm"), Some("x86 Assembly"));
		assert_eq!(name("src/main.zig"), Some("Zig"));
		assert_eq!(name("App.vue"), Some("Vue Component"));
		// An alias beats a grammar claiming the extension (GLSL's `.fs`).
		assert_eq!(name("Program.fs"), Some("F#"));
		// A whole file name a grammar lists beats its extension.
		assert_eq!(name("app/requirements.txt"), Some("Requirements.txt"));
		assert_eq!(name("notes.txt"), Some("Plain Text"));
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
		assert_eq!(token_at("mermaid", code, 1, "-->"), Some(Token::Operator));
		assert_eq!(token_at("mermaid", code, 2, "note"), Some(Token::Comment));
	}

	#[test]
	fn wgsl_folds_into_tokens() {
		let code = "/* outer /* nested */ still */\nstruct VertexOutput { @builtin(position) pos: \
		            vec4f, }\n@group(0) @binding(1) var<storage, read_write> buf: array<vec4<f32>, \
		            4>;\n@vertex fn vs_main(@location(0) uv: vec2f) -> VertexOutput {\n\tlet lt = i \
		            < n && j > m; // cmp\n\treturn VertexOutput(vec4f(uv, 0.5h, 1.0), 0x1fu);\n}\n";
		assert_eq!(token_at("wgsl", code, 0, "still"), Some(Token::Comment));
		assert_eq!(token_at("wgsl", code, 1, "struct"), Some(Token::Keyword));
		assert_eq!(token_at("wgsl", code, 1, "VertexOutput"), Some(Token::Type));
		assert_eq!(token_at("wgsl", code, 1, "@builtin"), Some(Token::Macro));
		assert_eq!(token_at("wgsl", code, 1, "position"), None);
		assert_eq!(token_at("wgsl", code, 1, "vec4f"), Some(Token::Type));
		assert_eq!(token_at("wgsl", code, 2, "<"), Some(Token::Punctuation));
		assert_eq!(token_at("wgsl", code, 2, "storage"), Some(Token::Keyword));
		assert_eq!(token_at("wgsl", code, 2, "read_write"), Some(Token::Keyword));
		assert_eq!(token_at("wgsl", code, 2, "array"), Some(Token::Type));
		assert_eq!(token_at("wgsl", code, 2, "f32"), Some(Token::Keyword));
		assert_eq!(token_at("wgsl", code, 2, "4>"), Some(Token::Number));
		assert_eq!(token_at("wgsl", code, 3, "vs_main"), Some(Token::Function));
		assert_eq!(token_at("wgsl", code, 3, "->"), Some(Token::Punctuation));
		// A comparison opens no template list.
		assert_eq!(token_at("wgsl", code, 4, "<"), Some(Token::Operator));
		assert_eq!(token_at("wgsl", code, 4, "cmp"), Some(Token::Comment));
		assert_eq!(token_at("wgsl", code, 5, "return"), Some(Token::Keyword));
		assert_eq!(token_at("wgsl", code, 5, "0.5h"), Some(Token::Number));
		assert_eq!(token_at("wgsl", code, 5, "0x1fu"), Some(Token::Number));
	}

	#[test]
	fn hlsl_folds_into_tokens() {
		let code = "#include \"common.hlsli\"\ncbuffer Frame : register(b0) { float4x4 ViewProj; \
		            };\nTexture2D<float4> tex : register(t0);\n[numthreads(8, 8, 1)]\nvoid \
		            main(uint3 id : SV_DispatchThreadID, linear float2 uv : TEXCOORD0) {\n\tfloat \
		            sample = a < b ? c : d; /* end */\n\tresult[id.xy] = tex.SampleLevel(samp, uv, \
		            0) * 0.5f;\n}\n";
		assert_eq!(token_at("hlsl", code, 0, "#include"), Some(Token::Keyword));
		assert_eq!(token_at("hlsl", code, 0, "common"), Some(Token::String));
		assert_eq!(token_at("hlsl", code, 1, "cbuffer"), Some(Token::Keyword));
		assert_eq!(token_at("hlsl", code, 1, "Frame"), Some(Token::Type));
		assert_eq!(token_at("hlsl", code, 1, "register"), Some(Token::Keyword));
		assert_eq!(token_at("hlsl", code, 1, "float4x4"), Some(Token::Type));
		assert_eq!(token_at("hlsl", code, 1, "ViewProj"), None);
		assert_eq!(token_at("hlsl", code, 2, "Texture2D"), Some(Token::Type));
		assert_eq!(token_at("hlsl", code, 2, "<"), Some(Token::Punctuation));
		assert_eq!(token_at("hlsl", code, 3, "numthreads"), Some(Token::Macro));
		assert_eq!(token_at("hlsl", code, 3, "8"), Some(Token::Number));
		assert_eq!(token_at("hlsl", code, 4, "main"), Some(Token::Function));
		assert_eq!(token_at("hlsl", code, 4, "uint3"), Some(Token::Type));
		assert_eq!(token_at("hlsl", code, 4, "SV_DispatchThreadID"), Some(Token::Keyword));
		assert_eq!(token_at("hlsl", code, 4, "linear"), Some(Token::Keyword));
		assert_eq!(token_at("hlsl", code, 4, "TEXCOORD0"), Some(Token::Keyword));
		// Modifier words used as names, a comparison and a ternary's false
		// branch stay ordinary code.
		assert_eq!(token_at("hlsl", code, 5, "sample"), None);
		assert_eq!(token_at("hlsl", code, 5, "<"), Some(Token::Operator));
		assert_eq!(token_at("hlsl", code, 5, "d;"), None);
		assert_eq!(token_at("hlsl", code, 5, "end"), Some(Token::Comment));
		assert_eq!(token_at("hlsl", code, 6, "["), Some(Token::Punctuation));
		assert_eq!(token_at("hlsl", code, 6, "SampleLevel"), Some(Token::Function));
		assert_eq!(token_at("hlsl", code, 6, "0.5f"), Some(Token::Number));
	}

	#[test]
	fn metal_folds_into_tokens() {
		let code = "#include <metal_stdlib>\nusing namespace metal;\nstruct VertexOut { float4 \
		            position [[position]]; half2 uv [[user(locn0)]]; };\nfragment half4 \
		            frag(VertexOut in [[stage_in]], texture2d<half, access::sample> tex \
		            [[texture(0)]], constant float &k [[buffer(1)]]) {\n\tchar c = 'x'; uint n = \
		            1'000u;\n\treturn tex.sample(s, float2(in.uv)) * half(k > 0.5h);\n}\n";
		assert_eq!(token_at("metal", code, 0, "#include"), Some(Token::Keyword));
		assert_eq!(token_at("metal", code, 0, "metal_stdlib"), Some(Token::String));
		assert_eq!(token_at("metal", code, 1, "namespace"), Some(Token::Keyword));
		assert_eq!(token_at("metal", code, 2, "VertexOut"), Some(Token::Type));
		assert_eq!(token_at("metal", code, 2, "float4"), Some(Token::Type));
		assert_eq!(token_at("metal", code, 2, "position "), None);
		assert_eq!(token_at("metal", code, 2, "[["), Some(Token::Punctuation));
		assert_eq!(token_at("metal", code, 2, "position]]"), Some(Token::Macro));
		assert_eq!(token_at("metal", code, 2, "user"), Some(Token::Macro));
		assert_eq!(token_at("metal", code, 2, "locn0"), None);
		assert_eq!(token_at("metal", code, 3, "fragment"), Some(Token::Keyword));
		assert_eq!(token_at("metal", code, 3, "half4"), Some(Token::Type));
		assert_eq!(token_at("metal", code, 3, "frag("), Some(Token::Function));
		assert_eq!(token_at("metal", code, 3, "stage_in"), Some(Token::Macro));
		assert_eq!(token_at("metal", code, 3, "texture2d"), Some(Token::Type));
		assert_eq!(token_at("metal", code, 3, "half,"), Some(Token::Keyword));
		assert_eq!(token_at("metal", code, 3, "::"), Some(Token::Operator));
		assert_eq!(token_at("metal", code, 3, "texture("), Some(Token::Macro));
		assert_eq!(token_at("metal", code, 3, "constant"), Some(Token::Keyword));
		assert_eq!(token_at("metal", code, 3, "buffer"), Some(Token::Macro));
		assert_eq!(token_at("metal", code, 4, "'x'"), Some(Token::String));
		assert_eq!(token_at("metal", code, 4, "1'000u"), Some(Token::Number));
		assert_eq!(token_at("metal", code, 5, "return"), Some(Token::Keyword));
		assert_eq!(token_at("metal", code, 5, "sample"), Some(Token::Function));
		assert_eq!(token_at("metal", code, 5, ">"), Some(Token::Operator));
		assert_eq!(token_at("metal", code, 5, "0.5h"), Some(Token::Number));
	}

	#[test]
	fn cuda_folds_into_tokens() {
		let code = "#include <cuda_runtime.h>\ntemplate <typename T>\n__global__ void \
		            __launch_bounds__(256) scale(T *__restrict__ out, const float4 *in, int n) \
		            {\n\t__shared__ __half tile[256];\n\tint i = blockIdx.x * blockDim.x + \
		            threadIdx.x;\n\tif (i < n) out[i] = in[i].x * 2.0f;\n}\nvoid run() {\n\tdim3 \
		            grid((n + 255) / 256);\n\tscale<float><<<grid, 256, 0, stream>>>(out, in, n >> \
		            1);\n\tcudaError_t err = cudaMemcpy(h, d, bytes, cudaMemcpyDeviceToHost);\n#if \
		            __CUDA_ARCH__ >= 800\n\tconst char *src = R\"x(__global__ void k() {})x\";\n}\n";
		assert_eq!(token_at("cuda", code, 0, "#include"), Some(Token::Keyword));
		assert_eq!(token_at("cuda", code, 0, "cuda_runtime"), Some(Token::String));
		assert_eq!(token_at("cuda", code, 1, "typename"), Some(Token::Keyword));
		assert_eq!(token_at("cuda", code, 2, "__global__"), Some(Token::Keyword));
		assert_eq!(token_at("cuda", code, 2, "__launch_bounds__"), Some(Token::Macro));
		assert_eq!(token_at("cuda", code, 2, "256"), Some(Token::Number));
		assert_eq!(token_at("cuda", code, 2, "scale"), Some(Token::Function));
		assert_eq!(token_at("cuda", code, 2, "__restrict__"), Some(Token::Keyword));
		assert_eq!(token_at("cuda", code, 2, "float4"), Some(Token::Type));
		assert_eq!(token_at("cuda", code, 3, "__shared__"), Some(Token::Keyword));
		assert_eq!(token_at("cuda", code, 3, "__half"), Some(Token::Type));
		assert_eq!(token_at("cuda", code, 4, "blockIdx"), Some(Token::Variable));
		assert_eq!(token_at("cuda", code, 4, "threadIdx"), Some(Token::Variable));
		// A comparison opens no template list.
		assert_eq!(token_at("cuda", code, 5, "<"), Some(Token::Operator));
		assert_eq!(token_at("cuda", code, 5, "2.0f"), Some(Token::Number));
		assert_eq!(token_at("cuda", code, 8, "dim3"), Some(Token::Type));
		// A launch: the kernel is a call, `<<<`/`>>>` bracket its
		// configuration, and shifts stay operators.
		assert_eq!(token_at("cuda", code, 9, "scale"), Some(Token::Function));
		assert_eq!(token_at("cuda", code, 9, "<<<"), Some(Token::Punctuation));
		assert_eq!(token_at("cuda", code, 9, "stream"), None);
		assert_eq!(token_at("cuda", code, 9, ">>>"), Some(Token::Punctuation));
		assert_eq!(token_at("cuda", code, 9, ">> 1"), Some(Token::Operator));
		assert_eq!(token_at("cuda", code, 10, "cudaError_t"), Some(Token::Type));
		assert_eq!(token_at("cuda", code, 10, "cudaMemcpy("), Some(Token::Function));
		assert_eq!(token_at("cuda", code, 10, "cudaMemcpyDeviceToHost"), Some(Token::Constant));
		assert_eq!(token_at("cuda", code, 11, "#if"), Some(Token::Keyword));
		assert_eq!(token_at("cuda", code, 11, "__CUDA_ARCH__"), Some(Token::Macro));
		// A raw string ends only at its own delimiter.
		assert_eq!(token_at("cuda", code, 12, "__global__"), Some(Token::String));
		assert_eq!(token_at("cuda", code, 12, "})x"), Some(Token::String));
		assert_eq!(token_at("cuda", code, 12, ";"), Some(Token::Punctuation));
	}

	#[test]
	fn gleam_folds_into_tokens() {
		let code = "//// Module docs.\nimport gleam/io\n/// Adds one.\n@deprecated(\"use \
		            add\")\npub fn inc(by amount: Int, _unused: Int) -> Int {\n\tlet xs = [1, \
		            0x1F]\n\tio.println(\"a\\tb\" <> int.to_string(amount))\n\tamount |> add(to: 1) \
		            // note\n}\npub type Shape { Circle(radius: Float) }\n";
		assert_eq!(token_at("gleam", code, 0, "Module"), Some(Token::DocComment));
		assert_eq!(token_at("gleam", code, 1, "import"), Some(Token::Keyword));
		assert_eq!(token_at("gleam", code, 2, "Adds"), Some(Token::DocComment));
		assert_eq!(token_at("gleam", code, 3, "@deprecated"), Some(Token::Macro));
		assert_eq!(token_at("gleam", code, 3, "use add"), Some(Token::String));
		assert_eq!(token_at("gleam", code, 4, "pub"), Some(Token::Keyword));
		assert_eq!(token_at("gleam", code, 4, "fn"), Some(Token::Keyword));
		assert_eq!(token_at("gleam", code, 4, "inc"), Some(Token::Function));
		assert_eq!(token_at("gleam", code, 4, "by"), Some(Token::Property));
		assert_eq!(token_at("gleam", code, 4, "Int"), Some(Token::Type));
		assert_eq!(token_at("gleam", code, 4, "->"), Some(Token::Operator));
		assert_eq!(token_at("gleam", code, 5, "let"), Some(Token::Keyword));
		assert_eq!(token_at("gleam", code, 5, "0x1F"), Some(Token::Number));
		assert_eq!(token_at("gleam", code, 6, "println"), Some(Token::Function));
		assert_eq!(token_at("gleam", code, 6, "\\t"), Some(Token::Escape));
		assert_eq!(token_at("gleam", code, 6, "<>"), Some(Token::Operator));
		assert_eq!(token_at("gleam", code, 7, "|>"), Some(Token::Operator));
		assert_eq!(token_at("gleam", code, 7, "to:"), Some(Token::Property));
		assert_eq!(token_at("gleam", code, 7, "note"), Some(Token::Comment));
		assert_eq!(token_at("gleam", code, 9, "type"), Some(Token::Keyword));
		assert_eq!(token_at("gleam", code, 9, "Circle"), Some(Token::Type));
		assert_eq!(token_at("gleam", code, 9, "radius"), Some(Token::Property));
	}

	#[test]
	fn tla_folds_into_tokens() {
		let code = concat!(
			"---- MODULE Clock ----\n",
			"EXTENDS Naturals, Sequences\n",
			"VARIABLES hr, log\n",
			"\\* line comment\n",
			"(* outer (* nested *) still comment *)\n",
			"Init == /\\ hr = \\h1F /\\ log = <<>>\n",
			"Tick(n) == IF hr' = \"a\\tb\" THEN Len(log) ELSE r.field + 1..5\n",
			"Rec == [a |-> 1, b |-> TRUE]\n",
			"Spec == Init /\\ [][Next]_vars /\\ WF_vars(Next)\n",
			"<1>2. \\A x \\in Nat : x >= 0\n",
			"====\n",
		);
		assert_eq!(token_at("tla", code, 0, "MODULE"), Some(Token::Keyword));
		assert_eq!(token_at("tla", code, 0, "Clock"), Some(Token::Variable));
		assert_eq!(token_at("tla", code, 1, "EXTENDS"), Some(Token::Keyword));
		assert_eq!(token_at("tla", code, 1, "Sequences"), Some(Token::Variable));
		assert_eq!(token_at("tla", code, 2, "VARIABLES"), Some(Token::Keyword));
		assert_eq!(token_at("tla", code, 2, "hr"), None);
		assert_eq!(token_at("tla", code, 3, "line"), Some(Token::Comment));
		assert_eq!(token_at("tla", code, 4, "still"), Some(Token::Comment));
		assert_eq!(token_at("tla", code, 5, "Init"), Some(Token::Function));
		assert_eq!(token_at("tla", code, 5, "/\\"), Some(Token::Operator));
		assert_eq!(token_at("tla", code, 5, "\\h1F"), Some(Token::Number));
		assert_eq!(token_at("tla", code, 6, "Tick"), Some(Token::Function));
		assert_eq!(token_at("tla", code, 6, "IF"), Some(Token::Keyword));
		assert_eq!(token_at("tla", code, 6, "'"), Some(Token::Operator));
		assert_eq!(token_at("tla", code, 6, "\\t"), Some(Token::Escape));
		assert_eq!(token_at("tla", code, 6, "Len"), Some(Token::Function));
		assert_eq!(token_at("tla", code, 6, "field"), Some(Token::Property));
		assert_eq!(token_at("tla", code, 6, "5"), Some(Token::Number));
		assert_eq!(token_at("tla", code, 7, "a |->"), Some(Token::Property));
		assert_eq!(token_at("tla", code, 7, "TRUE"), Some(Token::Constant));
		assert_eq!(token_at("tla", code, 8, "WF_"), Some(Token::Keyword));
		assert_eq!(token_at("tla", code, 8, "[]"), Some(Token::Operator));
		assert_eq!(token_at("tla", code, 9, "<1>2."), Some(Token::Variable));
		assert_eq!(token_at("tla", code, 9, "\\A"), Some(Token::Operator));
		assert_eq!(token_at("tla", code, 9, "Nat"), Some(Token::Type));
		assert_eq!(token_at("tla", code, 10, "===="), Some(Token::Punctuation));
		// A function's domain is not a record field.
		let func = "F == [x \\in S |-> x]\n";
		assert_eq!(token_at("tla", func, 0, "S |->"), None);
	}

	#[test]
	fn llvm_ir_folds_into_tokens() {
		let code = concat!(
			"; ModuleID = 'a.c'\n",
			"%struct.P = type { i32, [4 x i8] }\n",
			"@.str = private constant [3 x i8] c\"h\\0A\\00\", align 1\n",
			"define dso_local i32 @add(i32 noundef %a, ptr %p) #0 {\n",
			"entry:\n",
			"  %0 = load i32, ptr %p, align 4, !tbaa !5\n",
			"  %call = call i32 (ptr, ...) @printf(ptr @.str, double 1.000000e+00, double \
			 0x3FF0000000000000)\n",
			"  br i1 true, label %entry, label %exit\n",
			"}\n",
			"!5 = !DILocation(line: 3, scope: !4, flags: DIFlagPrototyped)\n",
		);
		assert_eq!(token_at("llvm", code, 0, "ModuleID"), Some(Token::Comment));
		assert_eq!(token_at("llvm", code, 1, "%struct.P"), Some(Token::Type));
		assert_eq!(token_at("llvm", code, 1, "type"), Some(Token::Keyword));
		assert_eq!(token_at("llvm", code, 1, "i32"), Some(Token::Type));
		assert_eq!(token_at("llvm", code, 1, "4"), Some(Token::Number));
		assert_eq!(token_at("llvm", code, 1, "x i8"), Some(Token::Operator));
		assert_eq!(token_at("llvm", code, 2, "@.str"), Some(Token::Variable));
		assert_eq!(token_at("llvm", code, 2, "private"), Some(Token::Keyword));
		assert_eq!(token_at("llvm", code, 2, "c\"h"), Some(Token::String));
		assert_eq!(token_at("llvm", code, 2, "\\0A"), Some(Token::Escape));
		assert_eq!(token_at("llvm", code, 3, "define"), Some(Token::Keyword));
		assert_eq!(token_at("llvm", code, 3, "@add"), Some(Token::Function));
		assert_eq!(token_at("llvm", code, 3, "%a"), Some(Token::Variable));
		assert_eq!(token_at("llvm", code, 3, "ptr"), Some(Token::Type));
		assert_eq!(token_at("llvm", code, 3, "#0"), Some(Token::Macro));
		// A block's label is a name, where a metadata field (`line:`) is a key.
		assert_eq!(token_at("llvm", code, 4, "entry"), Some(Token::Variable));
		assert_eq!(token_at("llvm", code, 5, "%0"), Some(Token::Variable));
		assert_eq!(token_at("llvm", code, 5, "="), Some(Token::Operator));
		assert_eq!(token_at("llvm", code, 5, "load"), Some(Token::Keyword));
		assert_eq!(token_at("llvm", code, 5, "4,"), Some(Token::Number));
		assert_eq!(token_at("llvm", code, 5, "!tbaa"), Some(Token::Macro));
		assert_eq!(token_at("llvm", code, 6, "..."), Some(Token::Punctuation));
		assert_eq!(token_at("llvm", code, 6, "@printf"), Some(Token::Function));
		assert_eq!(token_at("llvm", code, 6, "1.000000e+00"), Some(Token::Number));
		assert_eq!(token_at("llvm", code, 6, "0x3FF"), Some(Token::Number));
		assert_eq!(token_at("llvm", code, 7, "true"), Some(Token::Constant));
		assert_eq!(token_at("llvm", code, 7, "label"), Some(Token::Type));
		assert_eq!(token_at("llvm", code, 9, "!DILocation"), Some(Token::Type));
		assert_eq!(token_at("llvm", code, 9, "line"), Some(Token::Property));
		assert_eq!(token_at("llvm", code, 9, "3"), Some(Token::Number));
		assert_eq!(token_at("llvm", code, 9, "!4"), Some(Token::Macro));
		assert_eq!(token_at("llvm", code, 9, "DIFlagPrototyped"), Some(Token::Constant));
	}

	/// nvcc's output: a statement continued by its trailing comma and a
	/// `call.uni` spread over lines keep their operands' colors, and a
	/// missing `;` ends the instruction with its line.
	#[test]
	fn ptx_folds_into_tokens() {
		let code = concat!(
			".version 8.4\n",
			".target sm_90a, texmode_independent\n",
			".extern .func (.param .b32 func_retval0) vprintf\n",
			".global .align 4 .f32 scale = 0f3F800000;\n",
			".visible .entry _Z5scalePfi(\n",
			"\t.param .u64 _Z5scalePfi_param_0,\n",
			"\t.param .u32 _Z5scalePfi_param_1\n",
			")\n",
			"{\n",
			"\t.reg .pred \t%p<2>;\n",
			"\tld.param.u64 \t%rd1, [_Z5scalePfi_param_0];\n",
			"\tmov.u32 \t%r1, %tid.x; // lane\n",
			"\tsetp.ge.s32 \t%p1, %r1, 0x20;\n",
			"\t@!%p1 bra.uni \t$L__BB0_2;\n",
			"\tcp.async.bulk.shared::cluster.global [%r2], [%rd1+16], 128;\n",
			"\tcall.uni (retval0), \n",
			"\tvprintf, \n",
			"\t(\n",
			"\tparam0\n",
			"\t);\n",
			"$L__BB0_2:\n",
			"\tmov.u32 %r3, 1 /* no semicolon */\n",
			"\tret;\n",
			"\t@p add.s32 j, j, 1;\n",
			"\t@!p bra L1;\n",
			"}\n",
		);
		let ptx = |line, needle| token_at("ptx", code, line, needle);
		assert_eq!(ptx(0, ".version"), Some(Token::Macro));
		assert_eq!(ptx(0, "8.4"), Some(Token::Number));
		assert_eq!(ptx(1, "sm_90a"), Some(Token::Constant));
		assert_eq!(ptx(1, "texmode"), Some(Token::Constant));
		assert_eq!(ptx(2, ".func"), Some(Token::Macro));
		assert_eq!(ptx(2, ".b32"), Some(Token::Type));
		assert_eq!(ptx(2, "func_retval0"), Some(Token::Variable));
		assert_eq!(ptx(2, "vprintf"), Some(Token::Function));
		assert_eq!(ptx(3, "4"), Some(Token::Number));
		assert_eq!(ptx(3, ".f32"), Some(Token::Type));
		assert_eq!(ptx(3, "scale"), Some(Token::Variable));
		assert_eq!(ptx(3, "="), Some(Token::Operator));
		assert_eq!(ptx(3, "0f3F800000"), Some(Token::Number));
		assert_eq!(ptx(4, ".entry"), Some(Token::Macro));
		assert_eq!(ptx(4, "_Z5scalePfi"), Some(Token::Function));
		assert_eq!(ptx(5, ".param"), Some(Token::Macro));
		assert_eq!(ptx(5, ".u64"), Some(Token::Type));
		assert_eq!(ptx(5, "_Z5scalePfi_param_0"), Some(Token::Variable));
		// Carried over by the comma: still a declaration, not an instruction.
		assert_eq!(ptx(6, ".param"), Some(Token::Macro));
		assert_eq!(ptx(6, "_Z5scalePfi_param_1"), Some(Token::Variable));
		assert_eq!(ptx(9, ".pred"), Some(Token::Type));
		assert_eq!(ptx(9, "%p"), Some(Token::Variable));
		assert_eq!(ptx(9, "<"), Some(Token::Punctuation));
		assert_eq!(ptx(9, "2"), Some(Token::Number));
		assert_eq!(ptx(10, "ld.param.u64"), Some(Token::Keyword));
		assert_eq!(ptx(10, "%rd1"), Some(Token::Variable));
		assert_eq!(ptx(10, "["), Some(Token::Punctuation));
		assert_eq!(ptx(10, "_Z5scalePfi_param_0"), Some(Token::Variable));
		assert_eq!(ptx(11, "mov.u32"), Some(Token::Keyword));
		assert_eq!(ptx(11, "%tid"), Some(Token::Constant));
		assert_eq!(ptx(11, ".x"), Some(Token::Constant));
		assert_eq!(ptx(11, "lane"), Some(Token::Comment));
		assert_eq!(ptx(12, "0x20"), Some(Token::Number));
		assert_eq!(ptx(13, "@!"), Some(Token::Operator));
		assert_eq!(ptx(13, "%p1"), Some(Token::Variable));
		assert_eq!(ptx(13, "bra.uni"), Some(Token::Keyword));
		assert_eq!(ptx(13, "$L__BB0_2"), Some(Token::Function));
		assert_eq!(ptx(14, "cluster"), Some(Token::Keyword));
		assert_eq!(ptx(14, "+"), Some(Token::Operator));
		assert_eq!(ptx(14, "16"), Some(Token::Number));
		assert_eq!(ptx(15, "call.uni"), Some(Token::Keyword));
		assert_eq!(ptx(15, "retval0"), Some(Token::Variable));
		// The callee and arguments on the call's later lines.
		assert_eq!(ptx(16, "vprintf"), Some(Token::Function));
		assert_eq!(ptx(18, "param0"), Some(Token::Variable));
		assert_eq!(ptx(19, ";"), Some(Token::Punctuation));
		assert_eq!(ptx(20, "$L__BB0_2"), Some(Token::Function));
		assert_eq!(ptx(21, "no semicolon"), Some(Token::Comment));
		assert_eq!(ptx(22, "ret"), Some(Token::Keyword));
		// A predicate named without `%` guards the instruction after it.
		assert_eq!(ptx(23, "@"), Some(Token::Operator));
		assert_eq!(ptx(23, "p"), Some(Token::Variable));
		assert_eq!(ptx(23, "add.s32"), Some(Token::Keyword));
		assert_eq!(ptx(23, "j"), Some(Token::Variable));
		assert_eq!(ptx(24, "@!"), Some(Token::Operator));
		assert_eq!(ptx(24, "p"), Some(Token::Variable));
		assert_eq!(ptx(24, "bra"), Some(Token::Keyword));
		assert_eq!(ptx(24, "L1"), Some(Token::Function));
	}

	/// AT&T (compiler output), Intel and NASM syntax in one grammar.
	#[test]
	fn x86_assembly_folds_into_tokens() {
		let code = concat!(
			"\t.globl\tmain                    # -- Begin function main\n",
			"main:                                   # @main\n",
			"\tpushq\t%rbp\n",
			"\tmovl\t$0, -4(%rbp)\n",
			"\tleaq\t.L.str(%rip), %rdi\n",
			"\tcall\tprintf@PLT\n",
			"\tjne\t.LBB0_2\n",
			"\tmov\tdword ptr [rbp - 8], 0x1F ; intel\n",
			"\tlock xadd\tqword ptr [rax], rcx\n",
			"msg\tdb\t\"hi\\n\", 10, 0FFh\n",
			"section .text\n",
			"#include <asm/unistd.h>\n",
			"\tvmovaps\tzmm1{k1}{z}, zmm2\n",
		);
		let x86 = |line, needle| token_at("x86asm", code, line, needle);
		assert_eq!(x86(0, ".globl"), Some(Token::Macro));
		assert_eq!(x86(0, "main"), Some(Token::Variable));
		assert_eq!(x86(0, "Begin"), Some(Token::Comment));
		assert_eq!(x86(1, "main"), Some(Token::Function));
		assert_eq!(x86(1, "@main"), Some(Token::Comment));
		assert_eq!(x86(2, "pushq"), Some(Token::Keyword));
		assert_eq!(x86(2, "%rbp"), Some(Token::Constant));
		assert_eq!(x86(3, "$0"), Some(Token::Number));
		assert_eq!(x86(3, "4("), Some(Token::Number));
		assert_eq!(x86(3, "("), Some(Token::Punctuation));
		assert_eq!(x86(3, "%rbp"), Some(Token::Constant));
		assert_eq!(x86(4, ".L.str"), Some(Token::Variable));
		assert_eq!(x86(4, "%rip"), Some(Token::Constant));
		assert_eq!(x86(5, "call"), Some(Token::Keyword));
		assert_eq!(x86(5, "printf"), Some(Token::Function));
		assert_eq!(x86(5, "@PLT"), Some(Token::Keyword));
		assert_eq!(x86(6, "jne"), Some(Token::Keyword));
		assert_eq!(x86(6, ".LBB0_2"), Some(Token::Function));
		assert_eq!(x86(7, "dword"), Some(Token::Type));
		assert_eq!(x86(7, "ptr"), Some(Token::Keyword));
		assert_eq!(x86(7, "rbp"), Some(Token::Constant));
		assert_eq!(x86(7, "-"), Some(Token::Operator));
		assert_eq!(x86(7, "0x1F"), Some(Token::Number));
		assert_eq!(x86(7, "intel"), Some(Token::Comment));
		assert_eq!(x86(8, "lock"), Some(Token::Keyword));
		assert_eq!(x86(8, "xadd"), Some(Token::Keyword));
		assert_eq!(x86(8, "rcx"), Some(Token::Constant));
		// NASM data: a label without a colon, then its definition.
		assert_eq!(x86(9, "msg"), Some(Token::Function));
		assert_eq!(x86(9, "db"), Some(Token::Macro));
		assert_eq!(x86(9, "hi"), Some(Token::String));
		assert_eq!(x86(9, "\\n"), Some(Token::Escape));
		assert_eq!(x86(9, "0FFh"), Some(Token::Number));
		assert_eq!(x86(10, "section"), Some(Token::Macro));
		assert_eq!(x86(10, ".text"), Some(Token::Variable));
		assert_eq!(x86(11, "#include"), Some(Token::Keyword));
		assert_eq!(x86(11, "asm/unistd"), Some(Token::String));
		assert_eq!(x86(12, "zmm1"), Some(Token::Constant));
		assert_eq!(x86(12, "k1"), Some(Token::Constant));
		assert_eq!(x86(12, "zmm2"), Some(Token::Constant));
	}

	/// Apple (clang) and GNU syntax in one grammar; `#` is an immediate
	/// inside a statement and a comment at its start.
	#[test]
	fn arm64_assembly_folds_into_tokens() {
		let code = concat!(
			"\t.globl\t_main                           ; -- Begin function main\n",
			"_main:                                  ; @main\n",
			"\tstp\tx29, x30, [sp, #-16]!\n",
			"\tadrp\tx0, l_.str@PAGE\n",
			"\tadd\tx0, x0, :lo12:.L.str\n",
			"\tbl\t_printf\n",
			"\tb.ne\tLBB0_2\n",
			"\tcbz\tw8, LBB0_3\n",
			"\tcsel\tw0, w8, wzr, lt\n",
			"\tld1\t{v0.16b, v1.16b}, [x1], #32\n",
			"\tadd\tx0, x1, w2, uxtw #2 // scaled\n",
			"\tmrs\tx8, TPIDR_EL0\n",
			"#APP\n",
			"#include <asm/assembler.h>\n",
			"\tfmov\td0, #1.5\n",
			"SYM_FUNC_START(memcpy)\n",
			"\tb.ge\t1b\n",
		);
		let arm = |line, needle| token_at("arm64", code, line, needle);
		assert_eq!(arm(0, ".globl"), Some(Token::Macro));
		assert_eq!(arm(0, "_main"), Some(Token::Variable));
		assert_eq!(arm(0, "Begin"), Some(Token::Comment));
		assert_eq!(arm(1, "_main"), Some(Token::Function));
		assert_eq!(arm(1, "@main"), Some(Token::Comment));
		assert_eq!(arm(2, "stp"), Some(Token::Keyword));
		assert_eq!(arm(2, "x29"), Some(Token::Constant));
		assert_eq!(arm(2, "sp"), Some(Token::Constant));
		assert_eq!(arm(2, "["), Some(Token::Punctuation));
		assert_eq!(arm(2, "#-16"), Some(Token::Number));
		assert_eq!(arm(2, "!"), Some(Token::Operator));
		assert_eq!(arm(3, "l_.str"), Some(Token::Variable));
		assert_eq!(arm(3, "@PAGE"), Some(Token::Keyword));
		assert_eq!(arm(4, ":lo12:"), Some(Token::Keyword));
		assert_eq!(arm(4, ".L.str"), Some(Token::Variable));
		assert_eq!(arm(5, "bl"), Some(Token::Keyword));
		assert_eq!(arm(5, "_printf"), Some(Token::Function));
		assert_eq!(arm(6, "b.ne"), Some(Token::Keyword));
		assert_eq!(arm(6, "ne"), Some(Token::Keyword));
		assert_eq!(arm(6, "LBB0_2"), Some(Token::Function));
		assert_eq!(arm(7, "w8"), Some(Token::Constant));
		assert_eq!(arm(7, "LBB0_3"), Some(Token::Function));
		assert_eq!(arm(8, "csel"), Some(Token::Keyword));
		assert_eq!(arm(8, "wzr"), Some(Token::Constant));
		assert_eq!(arm(8, "lt"), Some(Token::Constant));
		assert_eq!(arm(9, "{"), Some(Token::Punctuation));
		assert_eq!(arm(9, "v0.16b"), Some(Token::Constant));
		assert_eq!(arm(9, "#32"), Some(Token::Number));
		assert_eq!(arm(10, "uxtw"), Some(Token::Operator));
		assert_eq!(arm(10, "#2"), Some(Token::Number));
		assert_eq!(arm(10, "scaled"), Some(Token::Comment));
		assert_eq!(arm(11, "TPIDR_EL0"), Some(Token::Constant));
		assert_eq!(arm(12, "APP"), Some(Token::Comment));
		assert_eq!(arm(13, "#include"), Some(Token::Keyword));
		assert_eq!(arm(14, "d0"), Some(Token::Constant));
		assert_eq!(arm(14, "#1.5"), Some(Token::Number));
		assert_eq!(arm(15, "SYM_FUNC_START"), Some(Token::Keyword));
		assert_eq!(arm(15, "memcpy"), Some(Token::Variable));
		assert_eq!(arm(16, "1b"), Some(Token::Function));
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
		assert_eq!(token_at("astro", code, 5, "a "), Some(Token::Tag));
		assert_eq!(token_at("astro", code, 5, "class"), Some(Token::Property));
		assert_eq!(token_at("astro", code, 5, "tr"), Some(Token::String));
	}

	/// The scopes over the first byte of `needle` on line `line` of `code`
	/// parsed as `lang`, outermost first.
	fn scopes_at(lang: &str, code: &str, line: usize, needle: &str) -> Vec<String> {
		let (mut parse, mut stack) = lookup(lang).expect("a grammar").fresh();
		for (n, text) in LinesWithEndings::from(code).enumerate() {
			let ops = parse
				.parse_line(text, syntax_set())
				.expect("the line parses");
			let at = if n == line {
				text
					.find(needle)
					.unwrap_or_else(|| panic!("{needle:?} in {text:?}"))
			} else {
				usize::MAX
			};
			for (_, op) in ops.iter().take_while(|(pos, _)| *pos <= at) {
				stack.apply(op).expect("a well-formed scope op");
			}
			if n == line {
				return stack.as_slice().iter().map(|s| s.build_string()).collect();
			}
		}
		panic!("no line {line} in {code:?}");
	}

	/// Blade reads as VS Code's Blade support does: PHP inside directives'
	/// parentheses, echoes and `@php` blocks; HTML around them; escapes,
	/// email addresses, Alpine attributes and `@verbatim` left alone.
	#[test]
	fn highlights_blade_vendored_syntax() {
		let code = "@if($a) {{ $b }} @endif\n@php $c = 1; @endphp\n{{-- note --}}\n<a href=\"{{ \
		            $url }}\" @click=\"go\">me@example.com @{{ raw }}</a>\n@verbatim {{ $no }} \
		            @endverbatim\n";
		let php = |line: usize, needle: &str| {
			let scopes = scopes_at("blade", code, line, needle);
			assert!(scopes.iter().any(|s| s.starts_with("source.php")), "{needle}: {scopes:?}");
			let php = |s: &String| s.rsplit_once('.').is_some_and(|(_, last)| last == "php");
			assert!(scopes.last().is_some_and(php), "{needle}: {scopes:?}");
		};
		php(0, "$a");
		php(0, "$b");
		php(1, "$c");
		php(3, "$url");
		let comment = scopes_at("blade", code, 2, "note");
		assert!(comment.iter().any(|s| s == "comment.block.blade"), "{comment:?}");
		assert_eq!(token_at("blade", code, 0, "if"), Some(Token::Keyword));
		assert_eq!(token_at("blade", code, 0, "b }}"), Some(Token::Variable));
		assert_eq!(token_at("blade", code, 0, "endif"), Some(Token::Keyword));
		assert_eq!(token_at("blade", code, 1, "php"), Some(Token::Keyword));
		assert_eq!(token_at("blade", code, 1, "c ="), Some(Token::Variable));
		assert_eq!(token_at("blade", code, 1, "endphp"), Some(Token::Keyword));
		assert_eq!(token_at("blade", code, 2, "note"), Some(Token::Comment));
		assert_eq!(token_at("blade", code, 3, "a "), Some(Token::Tag));
		assert_ne!(token_at("blade", code, 3, "click"), Some(Token::Keyword));
		assert_ne!(token_at("blade", code, 3, "example"), Some(Token::Keyword));
		assert_eq!(token_at("blade", code, 3, "raw"), None);
		assert_eq!(token_at("blade", code, 4, "verbatim"), Some(Token::Keyword));
		assert_eq!(token_at("blade", code, 4, "no }}"), None);
	}

	/// syntect's bundled Rust grammar opened a generic at `<` after `=>`,
	/// and a `"` inside it popped the generic while eating the quote, so
	/// `ui!` markup inverted string state for the rest of the file.
	#[test]
	fn rust_macro_markup_does_not_leak_string_state() {
		let code =
			"fn f() {\n\tui!(ui, parent => <span class=\"who\">{by}</span>);\n\tlet x = 1;\n}\n";
		assert_eq!(token_at("rust", code, 1, "who"), Some(Token::String));
		assert_eq!(token_at("rust", code, 2, "let"), Some(Token::Keyword));
		assert_eq!(token_at("rust", code, 2, "1"), Some(Token::Number));
	}

	/// Rust's `identifier` bound its `\b` to one alternative only, so the
	/// `impl … for` lookahead could split a long type name every way it can
	/// and ran out Oniguruma's retry limit (46 ms a line), which fails the
	/// match: the line colored unlike the same line with a short name.
	#[test]
	fn rust_impl_for_survives_long_type_names() {
		let long = "impl Dispatch<ZwpLinuxBufferParamsV1, BufferData> for State {}\n";
		let short = "impl Dispatch<Zwp, BufferData> for State {}\n";
		for word in ["Dispatch", "BufferData", "for", "State"] {
			assert_eq!(token_at("rust", long, 0, word), token_at("rust", short, 0, word), "{word}");
		}
	}

	/// bat's Markdown repeated a repeating element in its table and emphasis
	/// lookaheads (`(?:x+)+`): a line of many code spans backtracked into
	/// Oniguruma's retry limit (40 to 70 ms a line), which fails the match,
	/// so a table row read as a paragraph.
	#[test]
	fn markdown_table_row_survives_many_code_spans() {
		let code = "Env: `OLLAMA_HOST`, `SKETCH`, `MODELS` (csv), `STRATEGIES` (`ground`|`svg`), \
		            `MAXTOK`, `TEMP`, `NUM_CTX`, `THINK`.\n";
		assert_eq!(token_at("md", code, 0, "|"), Some(Token::Punctuation));
	}

	#[test]
	fn rust_richer_categories() {
		let code = "/// Docs\n#[derive(Debug)]\nstruct S { field: u8 }\nfn f() -> Option<u8> { let \
		            t = true; println!(\"a\\n{t}\"); None }\n";
		assert_eq!(token_at("rust", code, 0, "Docs"), Some(Token::DocComment));
		assert_eq!(token_at("rust", code, 1, "derive"), Some(Token::Macro));
		assert_eq!(token_at("rust", code, 1, "#"), Some(Token::Punctuation));
		assert_eq!(token_at("rust", code, 2, "field"), Some(Token::Property));
		assert_eq!(token_at("rust", code, 3, "Option"), Some(Token::Type));
		assert_eq!(token_at("rust", code, 3, "true"), Some(Token::Constant));
		assert_eq!(token_at("rust", code, 3, "println"), Some(Token::Macro));
		assert_eq!(token_at("rust", code, 3, "a\\n"), Some(Token::String));
		assert_eq!(token_at("rust", code, 3, "\\n"), Some(Token::Escape));
		assert_eq!(token_at("rust", code, 3, "{t}"), Some(Token::Escape));
		assert_eq!(token_at("rust", code, 3, "None"), Some(Token::Constant));
	}

	#[test]
	fn typescript_richer_categories() {
		let code = "/** Doc. */\n@sealed\nclass A {}\nconst o = { key: \"a\\tb\", on: true, off: \
		            null };\no.key;\nenum E { Red }\n";
		assert_eq!(token_at("ts", code, 0, "Doc"), Some(Token::DocComment));
		assert_eq!(token_at("ts", code, 1, "@"), Some(Token::Punctuation));
		assert_eq!(token_at("ts", code, 1, "sealed"), Some(Token::Macro));
		assert_eq!(token_at("ts", code, 3, "key"), Some(Token::Property));
		assert_eq!(token_at("ts", code, 3, "\\t"), Some(Token::Escape));
		assert_eq!(token_at("ts", code, 3, "true"), Some(Token::Constant));
		assert_eq!(token_at("ts", code, 3, "null"), Some(Token::Constant));
		assert_eq!(token_at("ts", code, 4, "key"), Some(Token::Property));
		assert_eq!(token_at("ts", code, 5, "Red"), Some(Token::Constant));
	}

	#[test]
	fn markup_richer_categories() {
		let html = "<div id=\"main\">&amp; hi</div>\n";
		assert_eq!(token_at("html", html, 0, "div"), Some(Token::Tag));
		assert_eq!(token_at("html", html, 0, "id"), Some(Token::Property));
		assert_eq!(token_at("html", html, 0, "main"), Some(Token::String));
		assert_eq!(token_at("html", html, 0, "amp"), Some(Token::Escape));
		let md = "# Title\nSee [docs](https://x.y) and `code`.\n";
		assert_eq!(token_at("markdown", md, 0, "#"), Some(Token::Heading));
		assert_eq!(token_at("markdown", md, 0, "Title"), Some(Token::Heading));
		assert_eq!(token_at("markdown", md, 1, "See"), None);
		assert_eq!(token_at("markdown", md, 1, "docs"), Some(Token::Link));
		assert_eq!(token_at("markdown", md, 1, "https"), Some(Token::Link));
		assert_eq!(token_at("markdown", md, 1, "code"), Some(Token::String));
	}

	#[test]
	fn python_go_json_richer_categories() {
		let py = "@dataclass\nclass A:\n    \"\"\"Doc.\"\"\"\n    x = None\n";
		assert_eq!(token_at("python", py, 0, "dataclass"), Some(Token::Macro));
		assert_eq!(token_at("python", py, 2, "Doc"), Some(Token::DocComment));
		assert_eq!(token_at("python", py, 3, "None"), Some(Token::Constant));
		let go = "package main\nvar s = \"a\\n\"\nvar p = nil\n";
		assert_eq!(token_at("go", go, 1, "\\n"), Some(Token::Escape));
		assert_eq!(token_at("go", go, 2, "nil"), Some(Token::Constant));
		let json = "{\"a\": true, \"b\": \"x\\ty\"}\n";
		assert_eq!(token_at("json", json, 0, "true"), Some(Token::Constant));
		assert_eq!(token_at("json", json, 0, "\\t"), Some(Token::Escape));
	}
}
