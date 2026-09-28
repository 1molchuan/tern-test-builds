//! Markdown dialect of the Stencil docs (callouts, tables, task lists, fenced
//! code, mermaid) parsed to a typed tree, plus the code highlighter.
//!
//! This is a port of the prototype's `renderMarkdown` / `inline` / `hl`
//! (index.html L1065-1201). [`parse`] produces a typed [`Document`];
//! [`to_html`] reproduces the prototype's HTML byte-for-byte and exists for the
//! differential oracle (`tools/oracle/markdown/gen.ts`).
//!
//! JS semantics are kept exactly: `\s` / `trim` use the ECMAScript whitespace
//! set, `\w` / `\d` / `\b` are ASCII, `.` excludes line terminators. Known
//! intentional differences, none of which occur in real content:
//! - formatting spans whose delimiters cross (`**a ~~b** c~~`) become properly
//!   nested nodes (as a browser's HTML parser would build them) instead of the
//!   prototype's crossing tags;
//! - a code span inside a link target stays `` `source` `` instead of
//!   spliced-in `<code>` HTML;
//! - table cells named like `Object.prototype` members (`constructor`,
//!   `toString`, …) are not severity pills;
//! - the noncharacters U+FDD0..=U+FDD7 are internal markers and are dropped
//!   from inline text (the prototype reserves U+0001/U+0002 instead).

mod block;
mod highlight;
mod html;
mod inline;

use std::sync::LazyLock;

use regex::Regex;

pub use crate::{highlight::highlight, html::to_html};

/// Parse options (the prototype's `opt` argument of `renderMarkdown`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Options {
	/// Drop the first `# ` heading when it is the first block (the doc view
	/// shows the title separately).
	pub skip_title: bool,
}

/// A parsed markdown document.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Document {
	/// Top-level blocks in source order.
	pub blocks:   Vec<Block>,
	/// Every top-level heading as `(level, id, raw text)`; `id` is the slug
	/// without the `h-` prefix. The prototype's outline (`heads`) is the
	/// level-2 subset.
	pub headings: Vec<(u8, String, String)>,
	/// Sources of the top-level mermaid fences, indexed by
	/// [`Block::Mermaid::index`].
	pub mermaid:  Vec<String>,
}

/// A block-level node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
	/// `#` .. `####` heading.
	Heading {
		/// Heading level, 1..=4.
		level:   u8,
		/// Slug of the raw heading text (rendered as `id="h-{id}"`).
		id:      String,
		/// Inline content.
		content: Vec<Inline>,
	},
	/// Paragraph; consecutive lines are joined with a single space.
	Paragraph(Vec<Inline>),
	/// Bullet or ordered list (the first item decides which).
	List {
		/// Whether the first item used a `1.` marker.
		ordered: bool,
		/// Whether any item is a task (`[ ]` / `[x]`).
		tasks:   bool,
		/// Items in order.
		items:   Vec<ListItem>,
	},
	/// GitHub-style `> [!KIND]` callout.
	Callout {
		/// Callout flavour.
		kind:   CalloutKind,
		/// Body blocks (the lines after the `[!KIND]` marker).
		blocks: Vec<Self>,
	},
	/// Plain `>` blockquote.
	Quote(Vec<Self>),
	/// GFM table.
	Table {
		/// Column alignment from the delimiter row (may be shorter or longer than
		/// `head`).
		align: Vec<Align>,
		/// Header cells.
		head:  Vec<Vec<Inline>>,
		/// Body rows, each padded/truncated to `head.len()` cells.
		rows:  Vec<Vec<Cell>>,
	},
	/// Fenced code block (non-mermaid).
	Code {
		/// Lowercased fence language; empty when none was given (shown as
		/// `text`).
		lang:   String,
		/// Highlighted tokens; their concatenation is the code verbatim.
		tokens: Vec<(TokenClass, String)>,
	},
	/// ```` ```mermaid ```` fence.
	Mermaid {
		/// Position among the mermaid fences of the enclosing (sub)document, as
		/// the prototype's `data-m`.
		index:  usize,
		/// Diagram source.
		source: String,
	},
	/// Thematic break (`---` / `***`).
	Rule,
}

/// One list item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListItem {
	/// `Some(done)` for task items.
	pub task:     Option<bool>,
	/// Inline content (continuation lines joined with spaces).
	pub content:  Vec<Inline>,
	/// Nested blocks (a nested list when the item has indented sub-items).
	pub children: Vec<Block>,
}

/// A table body cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cell {
	/// Ordinary inline content.
	Inline(Vec<Inline>),
	/// A cell whose whole text is `high` / `medium` / `low` (any ASCII case),
	/// rendered as a pill.
	Severity {
		/// Severity level.
		level: Severity,
		/// Cell text as written (the pill label).
		text:  String,
	},
}

/// Severity pill level used in audit tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Severity {
	/// `high`.
	High,
	/// `medium`.
	Medium,
	/// `low`.
	Low,
}

impl Severity {
	/// Parse a whole cell text, ASCII case-insensitively.
	pub fn from_cell(text: &str) -> Option<Self> {
		[Self::High, Self::Medium, Self::Low]
			.into_iter()
			.find(|s| text.eq_ignore_ascii_case(s.class()))
	}

	/// Lowercase name, used as the CSS class.
	pub const fn class(self) -> &'static str {
		match self {
			Self::High => "high",
			Self::Medium => "medium",
			Self::Low => "low",
		}
	}
}

/// Table column alignment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Align {
	/// Default (start) alignment; also what `:---` produces.
	#[default]
	Left,
	/// `:---:`.
	Center,
	/// `---:`.
	Right,
}

/// Callout flavour (`> [!NOTE]` etc.).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CalloutKind {
	/// `[!NOTE]`.
	Note,
	/// `[!TIP]`.
	Tip,
	/// `[!WARNING]`.
	Warning,
	/// `[!IMPORTANT]`.
	Important,
	/// `[!CAUTION]`.
	Caution,
}

impl CalloutKind {
	/// Parse a marker name, ASCII case-insensitively.
	pub fn from_name(name: &str) -> Option<Self> {
		[Self::Note, Self::Tip, Self::Warning, Self::Important, Self::Caution]
			.into_iter()
			.find(|k| name.eq_ignore_ascii_case(k.class()))
	}

	/// Lowercase name, used as the CSS class.
	pub const fn class(self) -> &'static str {
		match self {
			Self::Note => "note",
			Self::Tip => "tip",
			Self::Warning => "warning",
			Self::Important => "important",
			Self::Caution => "caution",
		}
	}

	/// Icon name the prototype draws: `warn` for warning/caution, `info`
	/// otherwise.
	pub const fn icon(self) -> &'static str {
		match self {
			Self::Warning | Self::Caution => "warn",
			_ => "info",
		}
	}
}

/// An inline node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Inline {
	/// Plain text (unescaped).
	Text(String),
	/// Code span.
	Code {
		/// Code text verbatim.
		text: String,
		/// Workspace artifact path when the text is one (`docs/*.md`,
		/// `diagrams/*.mmd`): a clickable ref.
		path: Option<String>,
	},
	/// `[text](href)` link.
	Link {
		/// Link text (only text and code spans; the prototype does not format
		/// inside links).
		text:     Vec<Self>,
		/// Target (unescaped).
		href:     String,
		/// Whether `href` is a workspace artifact path (opens in-app instead of a
		/// new tab).
		internal: bool,
	},
	/// `**strong**`.
	Strong(Vec<Self>),
	/// `*em*` / `_em_`.
	Em(Vec<Self>),
	/// `~~del~~`.
	Del(Vec<Self>),
}

/// Highlighter token class (the prototype's `t-*` span classes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TokenClass {
	/// Unhighlighted text.
	Plain,
	/// Keyword (`t-k`).
	Keyword,
	/// String or template literal (`t-s`).
	String,
	/// Number (`t-n`).
	Number,
	/// Line comment (`t-c`).
	Comment,
	/// Identifier followed by `(` (`t-f`).
	Function,
}

impl TokenClass {
	/// The prototype's CSS class for the token span; `None` for plain text.
	pub const fn css_class(self) -> Option<&'static str> {
		match self {
			Self::Plain => None,
			Self::Keyword => Some("t-k"),
			Self::String => Some("t-s"),
			Self::Number => Some("t-n"),
			Self::Comment => Some("t-c"),
			Self::Function => Some("t-f"),
		}
	}
}

/// Parse markdown source into a typed [`Document`] (port of `renderMarkdown`).
#[allow(
	clippy::trivially_copy_pass_by_ref,
	reason = "options are passed by reference so new non-Copy options do not change the signature"
)]
pub fn parse(src: &str, opts: &Options) -> Document {
	block::parse(src, opts.skip_title)
}

/// The diagram kind shown in a mermaid figure header: the first word of the
/// source, or `diagram`.
pub fn mermaid_kind(source: &str) -> &str {
	match trim(source).split(is_space).next() {
		Some(word) if !word.is_empty() => word,
		_ => "diagram",
	}
}

/// Whether `s` is a workspace artifact path (the prototype's `ART_PATH`).
pub fn is_artifact_path(s: &str) -> bool {
	static ART_PATH: LazyLock<Regex> =
		LazyLock::new(|| js_regex(r"^(docs|diagrams)/[A-Za-z0-9_.-]+\.(md|mmd)$"));
	ART_PATH.is_match(s)
}

/// ECMAScript `WhiteSpace` + `LineTerminator` (the set `\s` and `trim` use), as
/// a regex class body.
const WS_CLASS: &str = r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// ECMAScript `.` without the `s` flag (anything but a line terminator).
const DOT_CLASS: &str = r"[^\n\r\x{2028}\x{2029}]";

/// Compile a pattern written with `{ws}` (JS `\s` class body) and `{dot}` (JS
/// `.`) placeholders.
pub(crate) fn js_regex(pattern: &str) -> Regex {
	let src = pattern
		.replace("{ws}", WS_CLASS)
		.replace("{dot}", DOT_CLASS);
	Regex::new(&src).unwrap_or_else(|e| panic!("invalid built-in pattern {src}: {e}"))
}

/// Whether `c` matches JS `\s`.
pub(crate) const fn is_space(c: char) -> bool {
	matches!(
		c,
		'\t' | '\n' | '\u{B}' | '\u{C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
			..='\u{200A}'
				| '\u{2028}'
				| '\u{2029}'
				| '\u{202F}'
				| '\u{205F}'
				| '\u{3000}'
				| '\u{FEFF}'
	)
}

/// JS `String.prototype.trim`.
pub(crate) fn trim(s: &str) -> &str {
	s.trim_matches(is_space)
}

/// JS `/^\s*$/.test(s)`.
pub(crate) fn is_blank(s: &str) -> bool {
	s.chars().all(is_space)
}
