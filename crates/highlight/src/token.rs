//! What highlighting yields: [`Token`] categories over byte ranges
//! ([`Spans`]), on every target (wasm32 has no engine to produce them, but
//! views that store or style spans compile unchanged).

use std::ops::Range;

/// A semantic highlighting category.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Token {
	/// Comments.
	Comment,
	/// Documentation comments (`///`, `/** */`, docstrings).
	DocComment,
	/// Keywords, storage types and modifiers, diff headers.
	Keyword,
	/// Function names and calls.
	Function,
	/// Macros, attributes and decorators: code that rewrites code
	/// (`println!`, `#[derive]`, `@decorator`).
	Macro,
	/// Variables and other names.
	Variable,
	/// Fields, properties, object and config keys, markup attribute names.
	Property,
	/// String and character literals.
	String,
	/// Escapes and format placeholders inside strings (`\n`, `{x}`, `%d`),
	/// markup entities (`&amp;`).
	Escape,
	/// Numbers.
	Number,
	/// Language and named constants (`true`, `None`, `nil`, `MAX`, enum
	/// members).
	Constant,
	/// Type, class, struct, enum, interface and trait names.
	Type,
	/// Markup tag names (HTML, XML, JSX, CSS type selectors).
	Tag,
	/// Markup headings.
	Heading,
	/// Markup links: their text and target.
	Link,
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
			Self::DocComment => "tk-doc",
			Self::Keyword => "tk-keyword",
			Self::Function => "tk-function",
			Self::Macro => "tk-macro",
			Self::Variable => "tk-variable",
			Self::Property => "tk-property",
			Self::String => "tk-string",
			Self::Escape => "tk-escape",
			Self::Number => "tk-number",
			Self::Constant => "tk-constant",
			Self::Type => "tk-type",
			Self::Tag => "tk-tag",
			Self::Heading => "tk-heading",
			Self::Link => "tk-link",
			Self::Operator => "tk-operator",
			Self::Punctuation => "tk-punct",
			Self::Inserted => "tk-inserted",
			Self::Deleted => "tk-deleted",
		}
	}

	/// Its `--tk-*` color variable (defined per theme by `highlight.css`),
	/// for painters that read it through computed style.
	pub const fn var(self) -> &'static str {
		match self {
			Self::Comment => "--tk-comment",
			Self::DocComment => "--tk-doc",
			Self::Keyword => "--tk-keyword",
			Self::Function => "--tk-function",
			Self::Macro => "--tk-macro",
			Self::Variable => "--tk-variable",
			Self::Property => "--tk-property",
			Self::String => "--tk-string",
			Self::Escape => "--tk-escape",
			Self::Number => "--tk-number",
			Self::Constant => "--tk-constant",
			Self::Type => "--tk-type",
			Self::Tag => "--tk-tag",
			Self::Heading => "--tk-heading",
			Self::Link => "--tk-link",
			Self::Operator => "--tk-operator",
			Self::Punctuation => "--tk-punct",
			Self::Inserted => "--tk-inserted",
			Self::Deleted => "--tk-deleted",
		}
	}

	/// Whether it marks literal or prose text rather than code (strings,
	/// their escapes, comments), where brackets don't pair with code's.
	pub const fn is_text(self) -> bool {
		matches!(self, Self::String | Self::Escape | Self::Comment | Self::DocComment)
	}
}

/// One span of a [`super::Tracker`] line: a token over a byte range.
pub type Run = (Token, Range<u32>);

/// A text a [`super::Tracker`] highlights, by line: an immutable snapshot
/// (a rope version), replaced wholesale on every edit.
pub trait Lines: Send + Sync + 'static {
	/// Its number of lines.
	fn len(&self) -> usize;

	/// Whether it has no lines.
	fn is_empty(&self) -> bool {
		self.len() == 0
	}

	/// Writes line `i` (without its terminator) into `out`, replacing its
	/// contents and reusing its buffer.
	fn line(&self, i: usize, out: &mut String);
}

/// How far a [`super::Tracker`]'s spans for a line can be trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Exact {
	/// Lexed from the text's true parser state at the line.
	Exact,
	/// Lexed from a guessed state (a jump far past the exact pass); replaced
	/// when the exact pass arrives.
	Speculative,
}

/// The highlighted spans of one line: byte ranges on char boundaries, in
/// order, not overlapping, adjacent spans of one token merged; bytes outside
/// every span are plain.
pub type Spans = Vec<(Token, Range<usize>)>;
