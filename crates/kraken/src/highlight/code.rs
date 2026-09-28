//! The C-family scanner most languages share, configured per language by a
//! [`Spec`]: comments, string quotes and prefixes, char literals,
//! annotations, keyword tables and identifier heuristics (`name(` calls,
//! `Capitalized` types, `ALL_CAPS` constants). Language quirks (Rust
//! lifetimes and raw strings, C++ raw strings, Lua long brackets, Ruby
//! symbols and `=begin` blocks, Zig line strings, JSX elements) are special
//! cases here.

use std::borrow::Cow;

use super::{
	Highlighter, JsxFrame, Lang, Line, State, Token, is_word, is_word_start, number, open_comment,
	resume, string_body, string_close,
};

/// A string delimiter pair.
struct Quote {
	/// Opening delimiter.
	open:      &'static str,
	/// Closing delimiter.
	close:     &'static str,
	/// Backslash escapes apply.
	escapes:   bool,
	/// The string may continue on the next line.
	multiline: bool,
}

/// How `#` or `@` introduce annotations.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Attr {
	/// None.
	None,
	/// Rust `#[…]` / `#![…]`.
	Hash,
	/// Decorators and annotations: `@name.path`.
	At,
	/// C preprocessor lines: `#directive`.
	Preproc,
}

/// One language's lexical rules.
struct Spec {
	/// Line comment openers.
	line_comments:  &'static [&'static str],
	/// Block comment delimiters.
	block:          Option<(&'static str, &'static str)>,
	/// Block comments nest.
	nested:         bool,
	/// String quotes, longest opener first.
	strings:        &'static [Quote],
	/// Identifiers that prefix a quote (`r`, `b`, `f`, `u8`, `R` …); ones
	/// with an `r` make the string raw.
	prefixes:       &'static [&'static str],
	/// `'x'` is a char literal.
	chars:          bool,
	/// Annotation syntax.
	attr:           Attr,
	/// Reserved words.
	keywords:       &'static [&'static str],
	/// Builtin type names.
	types:          &'static [&'static str],
	/// Builtin constants.
	constants:      &'static [&'static str],
	/// Keywords whose next identifier is a function being defined.
	defs:           &'static [&'static str],
	/// `Capitalized` identifiers are types.
	caps_types:     bool,
	/// `ALL_CAPS` identifiers are constants.
	caps_constants: bool,
	/// Keywords match in any case (SQL).
	ignore_case:    bool,
	/// `$` is an identifier char (JavaScript).
	dollar:         bool,
}

/// `"…"` with escapes, one line.
const DQ: Quote = Quote { open: "\"", close: "\"", escapes: true, multiline: false };
/// `'…'` with escapes, one line.
const SQ: Quote = Quote { open: "'", close: "'", escapes: true, multiline: false };
/// `"…"` with escapes, across lines.
const DQ_ML: Quote = Quote { multiline: true, ..DQ };
/// `'…'` with escapes, across lines.
const SQ_ML: Quote = Quote { multiline: true, ..SQ };
/// `"""…"""` with escapes.
const TDQ: Quote =
	Quote { open: "\"\"\"", close: "\"\"\"", escapes: true, multiline: true };
/// `'''…'''` with escapes.
const TSQ: Quote = Quote { open: "'''", close: "'''", escapes: true, multiline: true };
/// `"""…"""` without escapes (Kotlin).
const TDQ_RAW: Quote = Quote { escapes: false, ..TDQ };
/// `` `…` `` with escapes, across lines (JS templates, Ruby commands).
const BT_ML: Quote = Quote { open: "`", close: "`", escapes: true, multiline: true };
/// `` `…` `` raw, across lines (Go).
const BT_RAW: Quote = Quote { escapes: false, ..BT_ML };

/// Defaults the language specs override.
const BASE: Spec = Spec {
	line_comments:  &["//"],
	block:          Some(("/*", "*/")),
	nested:         false,
	strings:        &[DQ],
	prefixes:       &[],
	chars:          false,
	attr:           Attr::None,
	keywords:       &[],
	types:          &[],
	constants:      &[],
	defs:           &[],
	caps_types:     true,
	caps_constants: true,
	ignore_case:    false,
	dollar:         false,
};

/// Rust.
const RUST: Spec = Spec {
	nested: true,
	strings: &[DQ_ML],
	prefixes: &["r", "b", "br", "c", "cr"],
	attr: Attr::Hash,
	keywords: &[
		"as",
		"async",
		"await",
		"break",
		"const",
		"continue",
		"crate",
		"dyn",
		"else",
		"enum",
		"extern",
		"fn",
		"for",
		"if",
		"impl",
		"in",
		"let",
		"loop",
		"match",
		"mod",
		"move",
		"mut",
		"pub",
		"ref",
		"return",
		"self",
		"Self",
		"static",
		"struct",
		"super",
		"trait",
		"type",
		"unsafe",
		"use",
		"where",
		"while",
		"yield",
		"union",
		"macro_rules",
		"gen",
	],
	types: &[
		"i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize",
		"f32", "f64", "bool", "char", "str",
	],
	constants: &["true", "false", "None", "Some", "Ok", "Err"],
	defs: &["fn"],
	..BASE
};

/// JavaScript reserved words.
const JS_KEYWORDS: &[&str] = &[
	"async",
	"await",
	"break",
	"case",
	"catch",
	"class",
	"const",
	"continue",
	"debugger",
	"default",
	"delete",
	"do",
	"else",
	"export",
	"extends",
	"finally",
	"for",
	"from",
	"function",
	"if",
	"import",
	"in",
	"instanceof",
	"let",
	"new",
	"of",
	"return",
	"static",
	"super",
	"switch",
	"this",
	"throw",
	"try",
	"typeof",
	"var",
	"void",
	"while",
	"with",
	"yield",
];

/// JavaScript.
const JS: Spec = Spec {
	strings: &[DQ, SQ, BT_ML],
	attr: Attr::At,
	keywords: JS_KEYWORDS,
	constants: &["true", "false", "null", "undefined", "NaN", "Infinity"],
	defs: &["function"],
	dollar: true,
	..BASE
};

/// TypeScript.
const TS: Spec = Spec {
	keywords: &[
		"async",
		"await",
		"break",
		"case",
		"catch",
		"class",
		"const",
		"continue",
		"debugger",
		"default",
		"delete",
		"do",
		"else",
		"export",
		"extends",
		"finally",
		"for",
		"from",
		"function",
		"if",
		"import",
		"in",
		"instanceof",
		"let",
		"new",
		"of",
		"return",
		"static",
		"super",
		"switch",
		"this",
		"throw",
		"try",
		"typeof",
		"var",
		"void",
		"while",
		"with",
		"yield",
		"abstract",
		"as",
		"asserts",
		"declare",
		"enum",
		"implements",
		"infer",
		"interface",
		"is",
		"keyof",
		"module",
		"namespace",
		"override",
		"private",
		"protected",
		"public",
		"readonly",
		"satisfies",
		"type",
		"unique",
	],
	types: &["string", "number", "boolean", "any", "unknown", "never", "object", "symbol", "bigint"],
	..JS
};

/// Python.
const PYTHON: Spec = Spec {
	line_comments: &["#"],
	block: None,
	strings: &[TDQ, TSQ, DQ, SQ],
	prefixes: &["r", "b", "f", "u", "t", "rb", "br", "fr", "rf"],
	attr: Attr::At,
	keywords: &[
		"and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif",
		"else", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda",
		"nonlocal", "not", "or", "pass", "raise", "return", "try", "while", "with", "yield", "match",
		"case", "self", "cls",
	],
	types: &[
		"int",
		"float",
		"str",
		"bool",
		"bytes",
		"list",
		"dict",
		"set",
		"tuple",
		"object",
		"complex",
		"frozenset",
		"bytearray",
		"type",
	],
	constants: &["True", "False", "None", "NotImplemented", "Ellipsis", "__name__"],
	defs: &["def"],
	..BASE
};

/// Go.
const GO: Spec = Spec {
	strings: &[DQ, BT_RAW],
	chars: true,
	keywords: &[
		"break",
		"case",
		"chan",
		"const",
		"continue",
		"default",
		"defer",
		"else",
		"fallthrough",
		"for",
		"func",
		"go",
		"goto",
		"if",
		"import",
		"interface",
		"map",
		"package",
		"range",
		"return",
		"select",
		"struct",
		"switch",
		"type",
		"var",
	],
	types: &[
		"bool",
		"byte",
		"complex64",
		"complex128",
		"error",
		"float32",
		"float64",
		"int",
		"int8",
		"int16",
		"int32",
		"int64",
		"rune",
		"string",
		"uint",
		"uint8",
		"uint16",
		"uint32",
		"uint64",
		"uintptr",
		"any",
		"comparable",
	],
	constants: &["true", "false", "nil", "iota"],
	defs: &["func"],
	caps_types: false,
	..BASE
};

/// C builtin types.
const C_TYPES: &[&str] = &[
	"void",
	"char",
	"short",
	"int",
	"long",
	"float",
	"double",
	"signed",
	"unsigned",
	"bool",
	"size_t",
	"ssize_t",
	"ptrdiff_t",
	"int8_t",
	"int16_t",
	"int32_t",
	"int64_t",
	"uint8_t",
	"uint16_t",
	"uint32_t",
	"uint64_t",
	"intptr_t",
	"uintptr_t",
	"wchar_t",
	"char8_t",
	"char16_t",
	"char32_t",
	"FILE",
];

/// C.
const C: Spec = Spec {
	prefixes: &["L", "u", "U", "u8"],
	chars: true,
	attr: Attr::Preproc,
	keywords: &[
		"auto",
		"break",
		"case",
		"const",
		"continue",
		"default",
		"do",
		"else",
		"enum",
		"extern",
		"for",
		"goto",
		"if",
		"inline",
		"register",
		"restrict",
		"return",
		"sizeof",
		"static",
		"struct",
		"switch",
		"typedef",
		"union",
		"volatile",
		"while",
		"_Alignas",
		"_Alignof",
		"_Atomic",
		"_Bool",
		"_Generic",
		"_Noreturn",
		"_Static_assert",
		"_Thread_local",
	],
	types: C_TYPES,
	constants: &["true", "false", "NULL", "nullptr"],
	caps_types: false,
	..BASE
};

/// C++.
const CPP: Spec = Spec {
	prefixes: &["L", "u", "U", "u8", "R", "LR", "uR", "UR", "u8R"],
	keywords: &[
		"auto",
		"break",
		"case",
		"const",
		"continue",
		"default",
		"do",
		"else",
		"enum",
		"extern",
		"for",
		"goto",
		"if",
		"inline",
		"register",
		"return",
		"sizeof",
		"static",
		"struct",
		"switch",
		"typedef",
		"union",
		"volatile",
		"while",
		"alignas",
		"alignof",
		"and",
		"asm",
		"catch",
		"class",
		"concept",
		"consteval",
		"constexpr",
		"constinit",
		"co_await",
		"co_return",
		"co_yield",
		"decltype",
		"delete",
		"explicit",
		"export",
		"friend",
		"mutable",
		"namespace",
		"new",
		"noexcept",
		"not",
		"operator",
		"or",
		"private",
		"protected",
		"public",
		"requires",
		"static_assert",
		"static_cast",
		"dynamic_cast",
		"reinterpret_cast",
		"const_cast",
		"template",
		"this",
		"thread_local",
		"throw",
		"try",
		"typeid",
		"typename",
		"using",
		"virtual",
		"xor",
		"override",
		"final",
	],
	caps_types: true,
	..C
};

/// Java.
const JAVA: Spec = Spec {
	strings: &[TDQ, DQ],
	chars: true,
	attr: Attr::At,
	keywords: &[
		"abstract",
		"assert",
		"break",
		"case",
		"catch",
		"class",
		"continue",
		"default",
		"do",
		"else",
		"enum",
		"extends",
		"final",
		"finally",
		"for",
		"if",
		"implements",
		"import",
		"instanceof",
		"interface",
		"native",
		"new",
		"package",
		"private",
		"protected",
		"public",
		"return",
		"static",
		"strictfp",
		"super",
		"switch",
		"synchronized",
		"this",
		"throw",
		"throws",
		"transient",
		"try",
		"volatile",
		"while",
		"var",
		"record",
		"sealed",
		"permits",
		"yield",
	],
	types: &["boolean", "byte", "char", "double", "float", "int", "long", "short", "void"],
	constants: &["true", "false", "null"],
	..BASE
};

/// Kotlin.
const KOTLIN: Spec = Spec {
	nested: true,
	strings: &[TDQ_RAW, DQ],
	keywords: &[
		"as",
		"break",
		"class",
		"continue",
		"do",
		"else",
		"for",
		"fun",
		"if",
		"in",
		"interface",
		"is",
		"object",
		"package",
		"return",
		"super",
		"this",
		"throw",
		"try",
		"typealias",
		"typeof",
		"val",
		"var",
		"when",
		"while",
		"by",
		"catch",
		"constructor",
		"finally",
		"get",
		"import",
		"init",
		"set",
		"where",
		"abstract",
		"annotation",
		"companion",
		"const",
		"crossinline",
		"data",
		"enum",
		"external",
		"final",
		"infix",
		"inline",
		"inner",
		"internal",
		"lateinit",
		"noinline",
		"open",
		"operator",
		"out",
		"override",
		"private",
		"protected",
		"public",
		"reified",
		"sealed",
		"suspend",
		"tailrec",
		"vararg",
		"value",
	],
	types: &[],
	defs: &["fun"],
	..JAVA
};

/// Swift.
const SWIFT: Spec = Spec {
	nested: true,
	strings: &[TDQ, DQ],
	attr: Attr::At,
	keywords: &[
		"associatedtype",
		"class",
		"deinit",
		"enum",
		"extension",
		"fileprivate",
		"func",
		"import",
		"init",
		"inout",
		"internal",
		"let",
		"open",
		"operator",
		"private",
		"precedencegroup",
		"protocol",
		"public",
		"rethrows",
		"static",
		"struct",
		"subscript",
		"typealias",
		"var",
		"break",
		"case",
		"catch",
		"continue",
		"default",
		"defer",
		"do",
		"else",
		"fallthrough",
		"for",
		"guard",
		"if",
		"in",
		"repeat",
		"return",
		"throw",
		"switch",
		"where",
		"while",
		"as",
		"is",
		"try",
		"throws",
		"async",
		"await",
		"some",
		"any",
		"self",
		"Self",
		"super",
		"convenience",
		"dynamic",
		"final",
		"indirect",
		"lazy",
		"mutating",
		"nonmutating",
		"optional",
		"override",
		"required",
		"unowned",
		"weak",
		"willSet",
		"didSet",
		"get",
		"set",
		"actor",
		"nonisolated",
		"isolated",
	],
	constants: &["true", "false", "nil"],
	defs: &["func"],
	..BASE
};

/// Ruby.
const RUBY: Spec = Spec {
	line_comments: &["#"],
	block: None,
	strings: &[DQ_ML, SQ_ML, BT_ML],
	attr: Attr::At,
	keywords: &[
		"BEGIN",
		"END",
		"alias",
		"and",
		"begin",
		"break",
		"case",
		"class",
		"def",
		"defined?",
		"do",
		"else",
		"elsif",
		"end",
		"ensure",
		"for",
		"if",
		"in",
		"module",
		"next",
		"not",
		"or",
		"redo",
		"rescue",
		"retry",
		"return",
		"self",
		"super",
		"then",
		"undef",
		"unless",
		"until",
		"when",
		"while",
		"yield",
		"__FILE__",
		"__LINE__",
		"require",
		"require_relative",
		"include",
		"extend",
		"raise",
		"attr_reader",
		"attr_writer",
		"attr_accessor",
		"private",
		"protected",
		"public",
	],
	constants: &["true", "false", "nil"],
	defs: &["def"],
	..BASE
};

/// Lua.
const LUA: Spec = Spec {
	line_comments: &["--"],
	block: None,
	strings: &[DQ, SQ],
	keywords: &[
		"and", "break", "do", "else", "elseif", "end", "for", "function", "goto", "if", "in",
		"local", "not", "or", "repeat", "return", "then", "until", "while",
	],
	constants: &["true", "false", "nil"],
	defs: &["function"],
	caps_types: false,
	..BASE
};

/// Zig.
const ZIG: Spec = Spec {
	block: None,
	chars: true,
	attr: Attr::At,
	keywords: &[
		"addrspace",
		"align",
		"allowzero",
		"and",
		"anyframe",
		"anytype",
		"asm",
		"async",
		"await",
		"break",
		"callconv",
		"catch",
		"comptime",
		"const",
		"continue",
		"defer",
		"else",
		"enum",
		"errdefer",
		"error",
		"export",
		"extern",
		"fn",
		"for",
		"if",
		"inline",
		"linksection",
		"noalias",
		"noinline",
		"nosuspend",
		"opaque",
		"or",
		"orelse",
		"packed",
		"pub",
		"resume",
		"return",
		"struct",
		"suspend",
		"switch",
		"test",
		"threadlocal",
		"try",
		"union",
		"unreachable",
		"usingnamespace",
		"var",
		"volatile",
		"while",
	],
	types: &[
		"i8",
		"u8",
		"i16",
		"u16",
		"i32",
		"u32",
		"i64",
		"u64",
		"i128",
		"u128",
		"isize",
		"usize",
		"f16",
		"f32",
		"f64",
		"f80",
		"f128",
		"bool",
		"void",
		"noreturn",
		"type",
		"anyerror",
		"comptime_int",
		"comptime_float",
		"c_int",
		"c_uint",
		"c_long",
		"c_ulong",
		"c_char",
		"anyopaque",
	],
	constants: &["true", "false", "null", "undefined"],
	defs: &["fn"],
	..BASE
};

/// Dart.
const DART: Spec = Spec {
	nested: true,
	strings: &[TDQ, TSQ, DQ, SQ],
	prefixes: &["r"],
	attr: Attr::At,
	keywords: &[
		"abstract",
		"as",
		"assert",
		"async",
		"await",
		"base",
		"break",
		"case",
		"catch",
		"class",
		"const",
		"continue",
		"covariant",
		"default",
		"deferred",
		"do",
		"else",
		"enum",
		"export",
		"extends",
		"extension",
		"external",
		"factory",
		"final",
		"finally",
		"for",
		"get",
		"hide",
		"if",
		"implements",
		"import",
		"in",
		"interface",
		"is",
		"late",
		"library",
		"mixin",
		"new",
		"on",
		"operator",
		"part",
		"required",
		"rethrow",
		"return",
		"sealed",
		"set",
		"show",
		"static",
		"super",
		"switch",
		"sync",
		"this",
		"throw",
		"try",
		"typedef",
		"var",
		"when",
		"while",
		"with",
		"yield",
	],
	types: &["int", "double", "num", "bool", "dynamic", "void"],
	constants: &["true", "false", "null"],
	..BASE
};

/// SQL.
const SQL: Spec = Spec {
	line_comments: &["--"],
	strings: &[
		Quote { open: "'", close: "'", escapes: false, multiline: true },
		Quote { open: "\"", close: "\"", escapes: false, multiline: false },
		Quote { open: "`", close: "`", escapes: false, multiline: false },
	],
	keywords: &[
		"select",
		"from",
		"where",
		"and",
		"or",
		"not",
		"insert",
		"into",
		"values",
		"update",
		"set",
		"delete",
		"create",
		"table",
		"drop",
		"alter",
		"add",
		"column",
		"index",
		"view",
		"primary",
		"key",
		"foreign",
		"references",
		"unique",
		"default",
		"check",
		"constraint",
		"join",
		"inner",
		"left",
		"right",
		"full",
		"outer",
		"cross",
		"natural",
		"on",
		"as",
		"group",
		"by",
		"order",
		"having",
		"limit",
		"offset",
		"union",
		"all",
		"distinct",
		"case",
		"when",
		"then",
		"else",
		"end",
		"is",
		"in",
		"like",
		"ilike",
		"between",
		"exists",
		"asc",
		"desc",
		"with",
		"recursive",
		"returning",
		"begin",
		"commit",
		"rollback",
		"transaction",
		"if",
		"replace",
		"trigger",
		"function",
		"procedure",
		"returns",
		"language",
		"declare",
		"grant",
		"revoke",
		"cascade",
		"using",
		"schema",
		"database",
		"explain",
		"analyze",
		"temporary",
		"temp",
		"over",
		"partition",
		"window",
		"filter",
		"conflict",
		"do",
		"nothing",
		"exclude",
		"lateral",
		"fetch",
		"next",
		"rows",
		"only",
	],
	types: &[
		"int",
		"integer",
		"bigint",
		"smallint",
		"tinyint",
		"serial",
		"bigserial",
		"decimal",
		"numeric",
		"real",
		"float",
		"double",
		"precision",
		"char",
		"varchar",
		"text",
		"blob",
		"boolean",
		"bool",
		"date",
		"time",
		"timestamp",
		"timestamptz",
		"interval",
		"uuid",
		"json",
		"jsonb",
		"bytea",
	],
	constants: &["null", "true", "false"],
	caps_types: false,
	caps_constants: false,
	ignore_case: true,
	..BASE
};

/// The spec of a C-family `lang`.
const fn spec(lang: Lang) -> &'static Spec {
	match lang {
		Lang::Rust => &RUST,
		Lang::TypeScript | Lang::Tsx => &TS,
		Lang::Python => &PYTHON,
		Lang::Go => &GO,
		Lang::C => &C,
		Lang::Cpp => &CPP,
		Lang::Java => &JAVA,
		Lang::Kotlin => &KOTLIN,
		Lang::Swift => &SWIFT,
		Lang::Ruby => &RUBY,
		Lang::Lua => &LUA,
		Lang::Zig => &ZIG,
		Lang::Dart => &DART,
		Lang::Sql => &SQL,
		_ => &JS,
	}
}

/// What the previous token said about the next identifier.
#[derive(Clone, Copy, Default)]
struct Ctx {
	/// It follows a definition keyword (`fn`, `def` …).
	def:          bool,
	/// It follows `return` (JSX may start).
	after_return: bool,
}

/// Tokenizes one line of a C-family language.
pub(super) fn line(hl: &mut Highlighter, line: &mut Line<'_>) {
	let spec = spec(hl.lang);
	let nest = if spec.nested {
		spec.block.map(|(open, _)| open)
	} else {
		None
	};
	if !resume(hl, line, nest) {
		return;
	}
	let mut ctx = Ctx::default();
	while !line.done() {
		match jsx_top(hl) {
			Some(JsxFrame::Tag { closing }) => {
				jsx_attr(hl, line, closing);
				continue;
			},
			Some(JsxFrame::Children) => {
				jsx_text(hl, line);
				continue;
			},
			_ => {},
		}
		if line.spaces() || comment(hl, line, spec) {
			continue;
		}
		let before = std::mem::take(&mut ctx);
		token(hl, line, spec, &mut ctx, before);
	}
}

/// Scans a comment at the cursor, if one starts there.
fn comment(hl: &mut Highlighter, line: &mut Line<'_>, spec: &Spec) -> bool {
	if hl.lang == Lang::Lua
		&& line.at("--")
		&& let Some(close) = long_bracket(line, line.i + 2)
	{
		open_comment(hl, line, 2 + close.len(), None, Cow::Owned(close));
		return true;
	}
	if hl.lang == Lang::Ruby && line.i == 0 && line.at("=begin") {
		line.emit_rest(Token::Comment);
		hl.state = State::Lines { end: "=end" };
		return true;
	}
	if spec.line_comments.iter().any(|c| line.at(c)) {
		line.emit_rest(Token::Comment);
		return true;
	}
	if let Some((open, close)) = spec.block
		&& line.at(open)
	{
		let nest = spec.nested.then_some(open);
		open_comment(hl, line, open.len(), nest, Cow::Borrowed(close));
		return true;
	}
	false
}

/// Scans one token (not whitespace or a comment) at the cursor.
fn token(
	hl: &mut Highlighter,
	line: &mut Line<'_>,
	spec: &'static Spec,
	ctx: &mut Ctx,
	before: Ctx,
) {
	let lang = hl.lang;
	if let Some(quote) = spec.strings.iter().find(|q| line.at(q.open)) {
		open_string(hl, line, quote, false);
		return;
	}
	let b = line.byte();
	let next = line.peek(1);
	match b {
		b'0'..=b'9' => number(line),
		b'\'' if lang == Lang::Rust => rust_apostrophe(line),
		b'\'' if spec.chars => char_literal(line),
		b'#' if spec.attr == Attr::Hash && (next == b'[' || line.at("#![")) => bracket_attr(line),
		b'#' if spec.attr == Attr::Preproc && line.line_start() => preproc(line),
		b'@'
			if spec.attr == Attr::At
				&& (is_word_start(next) || lang == Lang::Ruby && next == b'@') =>
		{
			at_attr(line);
		},
		b'$' if lang == Lang::Ruby && is_word_start(next) => at_attr(line),
		b':'
			if lang == Lang::Ruby
				&& is_word_start(next)
				&& line.prev() != b':'
				&& !is_word(line.prev()) =>
		{
			let end = line.word_end(line.i + 1, &[]);
			line.emit(Token::Constant, end);
		},
		b'\\' if lang == Lang::Zig && next == b'\\' => line.emit_rest(Token::String),
		b'[' if lang == Lang::Lua && long_bracket(line, line.i).is_some() => {
			lua_long_string(hl, line);
		},
		b'<' if matches!(lang, Lang::Jsx | Lang::Tsx) && jsx_opens(line, before.after_return) => {
			jsx_open(hl, line);
		},
		_ if is_word_start(b) || spec.dollar && b == b'$' => word(hl, line, spec, ctx, before.def),
		_ => punct(hl, line),
	}
}

/// Opens a string at the cursor; a multi-line one left open carries over.
fn open_string(hl: &mut Highlighter, line: &mut Line<'_>, quote: &'static Quote, raw: bool) {
	line.emit(Token::String, line.i + quote.open.len());
	let escapes = quote.escapes && !raw;
	if !string_body(line, quote.close, escapes) && quote.multiline {
		hl.state = State::Str { end: Cow::Borrowed(quote.close), escapes };
	}
}

/// Scans an identifier: a keyword, constant, type, function or plain name
/// (or the prefix of a string).
fn word(hl: &mut Highlighter, line: &mut Line<'_>, spec: &Spec, ctx: &mut Ctx, def: bool) {
	let lang = hl.lang;
	let start = line.i;
	let extra: &[u8] = if spec.dollar { b"$" } else { &[] };
	let mut end = line.word_end(line.char_end(start), extra);
	let text = line.s;
	let w = &text[start..end];
	let next = line.at_byte(end);
	if matches!(next, b'"' | b'\'' | b'#')
		&& spec.prefixes.iter().any(|p| p.eq_ignore_ascii_case(w))
		&& prefixed_string(hl, line, w, end)
	{
		return;
	}
	let bang = matches!(next, b'?' | b'!') && line.at_byte(end + 1) != b'=';
	let token = if lang == Lang::Rust && next == b'!' && bang {
		end += 1;
		Token::Function
	} else {
		if lang == Lang::Ruby && bang {
			end += 1;
		}
		classify(spec, &text[start..end], line.at_byte(end), def)
	};
	line.emit(token, end);
	ctx.def = spec.defs.contains(&w);
	ctx.after_return = w == "return";
}

/// The token of identifier `w`, followed by byte `next`; `def` when a
/// definition keyword precedes it.
fn classify(spec: &Spec, w: &str, next: u8, def: bool) -> Token {
	let has = |list: &[&str]| {
		if spec.ignore_case {
			list.iter().any(|k| k.eq_ignore_ascii_case(w))
		} else {
			list.contains(&w)
		}
	};
	if def {
		return Token::Function;
	}
	if has(spec.keywords) {
		return Token::Keyword;
	}
	if has(spec.constants) {
		return Token::Constant;
	}
	if has(spec.types) {
		return Token::Type;
	}
	let upper = w.as_bytes()[0].is_ascii_uppercase();
	let caps = is_caps(w);
	if next == b'(' {
		return if spec.caps_types && upper && !caps {
			Token::Type
		} else {
			Token::Function
		};
	}
	if spec.caps_constants && caps {
		Token::Constant
	} else if spec.caps_types && upper {
		Token::Type
	} else {
		Token::Plain
	}
}

/// `ALL_CAPS` (two or more chars, at least one letter).
fn is_caps(w: &str) -> bool {
	w.len() > 1
		&& w.bytes().any(|b| b.is_ascii_uppercase())
		&& w
			.bytes()
			.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

/// Scans a string whose prefix `w` ends at `end` (before the quote);
/// `false` when it is no string after all (the caller scans a word).
fn prefixed_string(hl: &mut Highlighter, line: &mut Line<'_>, w: &str, end: usize) -> bool {
	let lang = hl.lang;
	let next = line.at_byte(end);
	let raw = w.bytes().any(|b| b | 0x20 == b'r');
	match lang {
		Lang::Rust if raw => {
			let hashes = line.b[end..].iter().take_while(|&&b| b == b'#').count();
			if line.at_byte(end + hashes) != b'"' {
				return false;
			}
			let close = format!("\"{}", "#".repeat(hashes));
			line.emit(Token::String, end + hashes + 1);
			raw_body(hl, line, close);
			true
		},
		Lang::Cpp if raw => {
			let open = end + 1;
			let paren = line.b[open.min(line.len())..]
				.iter()
				.take(17)
				.position(|&b| b == b'(');
			let (b'"', Some(paren)) = (next, paren) else {
				return false;
			};
			let close = format!("){}\"", &line.s[open..open + paren]);
			line.emit(Token::String, open + paren + 1);
			raw_body(hl, line, close);
			true
		},
		_ if next == b'#' => false,
		_ => {
			line.emit(Token::String, end);
			if next == b'\'' && lang == Lang::Rust {
				rust_apostrophe(line);
			} else if next == b'\'' && matches!(lang, Lang::C | Lang::Cpp) {
				char_literal(line);
			} else if let Some(quote) = spec(lang).strings.iter().find(|q| line.at(q.open)) {
				open_string(hl, line, quote, raw);
			}
			true
		},
	}
}

/// Scans a raw string body up to `close`, carrying it over when open.
fn raw_body(hl: &mut Highlighter, line: &mut Line<'_>, close: String) {
	if !string_body(line, &close, false) {
		hl.state = State::Str { end: Cow::Owned(close), escapes: false };
	}
}

/// Rust `'`: a char literal (`'x'`, `'\n'`, `'é'`) or a lifetime (`'a`).
fn rust_apostrophe(line: &mut Line<'_>) {
	let k = line.i + 1;
	if line.at_byte(k) == b'\\' {
		char_literal(line);
		return;
	}
	let after = line.char_end(k);
	if k < line.len() && line.at_byte(after) == b'\'' {
		line.emit(Token::String, after + 1);
	} else if is_word_start(line.at_byte(k)) {
		let end = line.word_end(k, &[]);
		line.emit(Token::Type, end);
	} else {
		line.emit(Token::Punct, k);
	}
}

/// A `'…'` char literal on one line.
fn char_literal(line: &mut Line<'_>) {
	line.emit(Token::String, line.i + 1);
	string_body(line, "'", true);
}

/// Rust `#[…]` / `#![…]` through the matching bracket (or the line end).
fn bracket_attr(line: &mut Line<'_>) {
	let mut k = line.i + 1;
	let mut depth = 0_u32;
	while k < line.len() {
		match line.b[k] {
			b'[' => depth += 1,
			b']' => {
				depth -= 1;
				if depth == 0 {
					k += 1;
					break;
				}
			},
			b'"' => {
				k = string_close(line, k, b'"', true).unwrap_or(line.len());
				continue;
			},
			_ => {},
		}
		k += 1;
	}
	line.emit(Token::Attr, k);
}

/// A C preprocessor directive; `#include <…>` paths are strings.
fn preproc(line: &mut Line<'_>) {
	let name = line.skip_spaces(line.i + 1);
	let end = line.word_end(name, &[]);
	let text = line.s;
	let directive = &text[name..end];
	line.emit(Token::Attr, end);
	if matches!(directive, "include" | "include_next" | "import") {
		line.spaces();
		if line.byte() == b'<'
			&& let Some(close) = line.b[line.i..].iter().position(|&b| b == b'>')
		{
			line.emit(Token::String, line.i + close + 1);
		}
	}
}

/// A decorator or annotation (`@name.path`), a Ruby `@ivar`, `@@cvar` or
/// `$global`.
fn at_attr(line: &mut Line<'_>) {
	let mut k = line.i + 1;
	while matches!(line.at_byte(k), b'@' | b'$') {
		k += 1;
	}
	k = line.word_end(k, &[]);
	while line.at_byte(k) == b'.' && is_word_start(line.at_byte(k + 1)) {
		k = line.word_end(k + 1, &[]);
	}
	line.emit(Token::Attr, k);
}

/// The closing delimiter of a Lua long bracket (`[[`, `[==[`) opening at
/// `k`.
fn long_bracket(line: &Line<'_>, k: usize) -> Option<String> {
	if line.at_byte(k) != b'[' {
		return None;
	}
	let level = line.b[k + 1..].iter().take_while(|&&b| b == b'=').count();
	(line.at_byte(k + 1 + level) == b'[').then(|| format!("]{}]", "=".repeat(level)))
}

/// A Lua long string (`[[…]]`, `[==[…]==]`).
fn lua_long_string(hl: &mut Highlighter, line: &mut Line<'_>) {
	let Some(close) = long_bracket(line, line.i) else {
		return;
	};
	line.emit(Token::String, line.i + close.len());
	raw_body(hl, line, close);
}

/// Whether the `<` at the cursor opens a JSX element: a name (not a
/// `<T,>` generic), `>` or `/` follows, and an operator, bracket or
/// `return` precedes.
fn jsx_opens(line: &Line<'_>, after_return: bool) -> bool {
	let (n1, n2) = (line.peek(1), line.peek(2));
	let starts = n1.is_ascii_alphabetic()
		|| n1 == b'>'
		|| n1 == b'/' && (n2.is_ascii_alphabetic() || n2 == b'>');
	let name_end = line.word_end(line.i + 1, b".-:");
	if !starts || line.at_byte(name_end) == b',' || line.s[name_end..].starts_with(" extends ") {
		return false;
	}
	let before = line.b[..line.i]
		.iter()
		.rev()
		.find(|b| !b.is_ascii_whitespace());
	after_return
		|| matches!(
			before,
			None
				| Some(
					b'('
						| b'=' | b','
						| b';' | b'{'
						| b'}' | b'?'
						| b':' | b'&'
						| b'|' | b'>'
						| b'[' | b'!'
				)
		)
}

/// The innermost JSX frame, outside JSX `None`.
fn jsx_top(hl: &Highlighter) -> Option<JsxFrame> {
	match &hl.state {
		State::Jsx(frames) => frames.last().copied(),
		_ => None,
	}
}

/// Enters a JSX frame.
fn jsx_push(hl: &mut Highlighter, frame: JsxFrame) {
	match &mut hl.state {
		State::Jsx(frames) => frames.push(frame),
		state => *state = State::Jsx(vec![frame]),
	}
}

/// Leaves the innermost JSX frame; back to code when none is left.
fn jsx_pop(hl: &mut Highlighter) {
	if let State::Jsx(frames) = &mut hl.state {
		frames.pop();
		if frames.is_empty() {
			hl.state = State::Normal;
		}
	}
}

/// `<name` / `</name` of a JSX element; its attributes follow.
fn jsx_open(hl: &mut Highlighter, line: &mut Line<'_>) {
	line.emit(Token::Punct, line.i + 1);
	let closing = line.byte() == b'/';
	if closing {
		line.emit(Token::Punct, line.i + 1);
	}
	let end = line.word_end(line.i, b".-:");
	line.emit(Token::Tag, end);
	jsx_push(hl, JsxFrame::Tag { closing });
}

/// Element children: text up to a nested tag or a `{…}` expression.
fn jsx_text(hl: &mut Highlighter, line: &mut Line<'_>) {
	match line.byte() {
		b'<' => jsx_open(hl, line),
		b'{' => {
			line.emit(Token::Punct, line.i + 1);
			jsx_push(hl, JsxFrame::Expr { braces: 1 });
		},
		_ => {
			let mut k = line.char_end(line.i);
			while k < line.len() && !matches!(line.b[k], b'<' | b'{') {
				k += 1;
			}
			line.emit(Token::Plain, k);
		},
	}
}

/// One token inside a JSX tag (outside `{…}`): `>` enters the children of
/// a start tag and leaves them after an end tag, `/>` closes the element.
fn jsx_attr(hl: &mut Highlighter, line: &mut Line<'_>, closing: bool) {
	if line.spaces() {
		return;
	}
	match line.byte() {
		b'>' => {
			line.emit(Token::Punct, line.i + 1);
			jsx_pop(hl);
			if closing {
				if jsx_top(hl) == Some(JsxFrame::Children) {
					jsx_pop(hl);
				}
			} else {
				jsx_push(hl, JsxFrame::Children);
			}
		},
		b'/' if line.peek(1) == b'>' => {
			line.emit(Token::Punct, line.i + 2);
			jsx_pop(hl);
		},
		b'{' => {
			line.emit(Token::Punct, line.i + 1);
			jsx_push(hl, JsxFrame::Expr { braces: 1 });
		},
		b'"' => {
			line.emit(Token::String, line.i + 1);
			string_body(line, "\"", false);
		},
		b'\'' => {
			line.emit(Token::String, line.i + 1);
			string_body(line, "'", false);
		},
		b if is_word_start(b) => {
			let end = line.word_end(line.i, b"-:");
			line.emit(Token::Attr, end);
		},
		_ => line.emit_char(Token::Punct),
	}
}

/// An operator or bracket; tracks `{…}` nesting of JSX expressions.
fn punct(hl: &mut Highlighter, line: &mut Line<'_>) {
	let b = line.byte();
	line.emit_char(Token::Punct);
	if let State::Jsx(frames) = &mut hl.state
		&& let Some(JsxFrame::Expr { braces }) = frames.last_mut()
	{
		match b {
			b'{' => *braces += 1,
			b'}' => *braces -= 1,
			_ => return,
		}
		if *braces == 0 {
			jsx_pop(hl);
		}
	}
}
