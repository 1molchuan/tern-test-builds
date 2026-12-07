//! Markdown parsed to a typed tree: CommonMark blocks and inlines with the GFM
//! extensions (tables, task lists, strikethrough, autolinks), TeX math, the
//! Stencil docs' callouts, severity pills, mermaid and SVG figures, and the
//! agent-transcript conveniences of omp (hex color swatches, extra rule
//! glyphs, orphan closing-fence repair, prompt tags like
//! `<rules_for_every_agent>` that wrap Markdown instead of turning it into
//! literal HTML).
//!
//! [`parse`] runs two hand-written state machines: the block machine splits
//! lines into container and leaf blocks (collecting link reference
//! definitions), then the inline machine tokenizes each leaf's text and
//! resolves emphasis with the CommonMark delimiter-run algorithm. No regular
//! expressions are involved.
//!
//! The tree borrows from the source: every string is a `&'a str` slice, or a
//! `Cow<'a, str>` where the value is not one contiguous slice in general
//! (entity decodes, content whose lines are interleaved with `>` / list
//! prefixes, the `mailto:` of a bare email); those borrow whenever they can.
//! Adjacent [`Inline::Text`] nodes are not merged.
//!
//! Nesting is bounded on any input: inside 32 open containers a `>` or list
//! marker stays text, and inside 32 open inline elements emphasis adds no
//! element, so the recursive consumers of the tree (renderers, retained
//! DOMs, drops) stay within their stack.
//!
//! Math is only delimited here ([`Inline::Math`], [`Block::Math`]); the TeX
//! is typeset by `stencil-tex`. [`math_span`] finds an inline span by the
//! same delimiter grammar, for a caller reading raw source (a stream typing
//! out, which shows a formula whole). Fenced code keeps its text verbatim
//! ([`Block::Code`]); views highlight it (`stencil_highlight`).
//!
//! Editors and incremental views: [`parse_mapped`] also returns a
//! [`SourceMap`] (every block's span, every piece of drawn text's source,
//! caret-position mapping); [`chunk_iter`] / [`chunks`] split a document
//! into top-level chunks that parse independently, and [`definitions`]
//! collects the link reference definitions a chunk parse
//! ([`parse_with`]) resolves against, so chunked parsing renders exactly
//! as a whole parse does.
//!
//! Copying: [`html::render`] turns Markdown into the semantic HTML a rich
//! clipboard carries; [`tsv::table`] a table into tab-separated values.
//!
//! The parse never interprets raw HTML, with one exception: an `<img>` tag
//! with a `src` is an [`Inline::Image`] (attributes in any case and order,
//! values quoted or not, entities decoded; `width` / `height` CSS lengths
//! become its [`ImageSize`]), and an HTML block of nothing but such tags is a
//! paragraph of those images. The tag's bytes map to the image atom, as
//! `![…](…)` does. [`markup`] reads the HTML a README writes the way GitHub
//! draws it, for the views to draw it so; any other HTML stays its source
//! in the views, colored by the pieces [`html_tokens`] splits it into.
//!
//! Link fragments name headings by GitHub's anchors ([`anchor`]).
//!
//! Editing (feature `editor`): `edit` is the rich Markdown editor — an
//! immutable document tree of blocks and marked inline content over this
//! parser's vocabulary, transactions with position mapping, commands,
//! keymaps and input rules, the bridge that keeps it in step with the
//! source text (only touched blocks are rewritten), and its stencil-ui view.

mod i18n;

pub mod anchor;
mod block;
mod chunk;
mod content;
#[cfg(feature = "editor")]
pub mod edit;
mod entity;
pub mod html;
mod inline;
mod link;
mod map;
pub mod markup;
mod math;
mod tag;
pub mod tsv;

use std::borrow::Cow;

use stencil_color::Rgba8;

pub use self::{
	chunk::{ChunkIter, Definitions, chunk_iter, chunks, definitions},
	inline::plain,
	map::{AtomKind, BlockKind, BlockSpan, Marks, Pair, Pos, Run, RunKind, SourceMap},
	math::{Span as MathSpan, span_at as math_span},
	tag::{HtmlToken, TagKind, html_tag, html_tokens, is_void, needs_closing, open_elements},
};

/// Open containers ([`Block::Quote`], lists, their items) inside which a
/// `>` or list marker stays text, and open inline elements inside which
/// emphasis adds no element.
const MAX_DEPTH: usize = 32;

/// Parse options.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Options {
	/// Drop the first `#` heading when it is the first block (the doc view
	/// shows the title separately).
	pub skip_title:      bool,
	/// Keep the spaces and tabs ending a paragraph's or heading's lines as
	/// text, as typed (CommonMark drops them; an editor draws them so a
	/// typed space shows). Two or more before a line ending stay a hard
	/// break.
	pub trailing_spaces: bool,
	/// Make every line ending inside a paragraph or heading a hard break,
	/// as omp draws Markdown in a terminal and GitHub draws comments
	/// (CommonMark joins the lines with a space).
	pub breaks:          bool,
	/// Read math: `$…$` and `\(…\)` inline, `$$…$$`, `\[…\]` and
	/// `\begin{env}` blocks (on by default). Off, the delimiters are text,
	/// as in a model's thinking full of shell `$VAR`s.
	pub math:            bool,
}

impl Default for Options {
	fn default() -> Self {
		Self {
			skip_title:      false,
			trailing_spaces: false,
			breaks:          false,
			math:            true,
		}
	}
}

/// A parsed markdown document, borrowing from its source.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Document<'a> {
	/// Top-level blocks in source order.
	pub blocks: Vec<Block<'a>>,
}

/// A block-level node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block<'a> {
	/// ATX (`#` .. `######`) or setext (`===` / `---` underline) heading.
	Heading {
		/// Heading level, 1..=6.
		level:   u8,
		/// Slug of the heading's plain text (rendered as `id="h-{id}"`);
		/// the docs outline is the level-2 headings. Links name headings by
		/// GitHub's anchors instead ([`anchor`]).
		id:      String,
		/// Inline content.
		content: Vec<Inline<'a>>,
	},
	/// Paragraph.
	Paragraph(Vec<Inline<'a>>),
	/// Bullet or ordered list.
	List {
		/// Start number of an ordered list (`None`: bullet list).
		start: Option<u64>,
		/// Tight list (no blank line between or inside items): item
		/// paragraphs render without paragraph spacing.
		tight: bool,
		/// Whether any item is a task (`[ ]` / `[x]`).
		tasks: bool,
		/// Items in order.
		items: Vec<ListItem<'a>>,
	},
	/// GitHub-style `> [!KIND]` callout.
	Callout {
		/// Callout flavor.
		kind:   CalloutKind,
		/// Body blocks (after the `[!KIND]` marker line).
		blocks: Vec<Self>,
	},
	/// `>` blockquote.
	Quote(Vec<Self>),
	/// GFM table.
	Table {
		/// Column alignment, one per column (the delimiter row's, one per
		/// header cell).
		align: Vec<Align>,
		/// Header cells (none for an HTML table without a header row,
		/// [`markup`]: then `align` gives the columns).
		head:  Vec<Vec<Inline<'a>>>,
		/// Body rows, each padded/truncated to `align.len()` cells.
		rows:  Vec<Vec<Cell<'a>>>,
	},
	/// Fenced or indented code block (neither mermaid nor SVG). Views route
	/// fences by language: one a renderer claims draws as its figure
	/// (`stencil-markdown-view`'s embeds, such as `stencil-model`'s 3D
	/// models).
	Code {
		/// First word of the fence's info string as written (views compare it
		/// case-insensitively); empty when none and for indented code.
		lang:   &'a str,
		/// Code text verbatim (no trailing newline).
		text:   Cow<'a, str>,
		/// Whether the fence ended (at its closing fence or its container's
		/// end); `false` when the source ends inside it, as a streamed
		/// message does while the fence is still arriving. Indented code is
		/// always closed.
		closed: bool,
	},
	/// ```` ```mermaid ```` fence.
	Mermaid {
		/// Position among the mermaid fences of the enclosing (sub)document.
		index:  usize,
		/// Diagram source.
		source: Cow<'a, str>,
		/// Whether the fence ended (at its closing fence or its container's
		/// end); `false` when the source ends inside it, as a streamed
		/// message does while the diagram is still arriving.
		closed: bool,
	},
	/// ```` ```svg ```` fence: an SVG document drawn as a figure.
	Svg {
		/// SVG source.
		source: Cow<'a, str>,
		/// Whether the fence ended (at its closing fence or its container's
		/// end); `false` while a streamed message is still writing the
		/// drawing.
		closed: bool,
	},
	/// Display math: an own-line `$$ … $$` / `\[ … \]` block, a bare
	/// `\begin{env} … \end{env}` math environment, or a paragraph that is a
	/// single display-math span.
	Math {
		/// TeX source between the delimiters (a bare environment keeps its
		/// `\begin` / `\end`).
		tex: Cow<'a, str>,
	},
	/// Raw HTML block, as written (views draw what [`markup::html_block`]
	/// reads of it, else its source). A block of nothing but `<img>` tags is
	/// a [`Block::Paragraph`] of their images instead.
	Html(Cow<'a, str>),
	/// Thematic break (`---`, `***`, `___`, or three or more of `─ ━ ═ = – —`
	/// alone on a line).
	Rule,
}

/// One list item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListItem<'a> {
	/// `Some(done)` for task items.
	pub task:   Option<bool>,
	/// Item content; in a tight list its paragraphs render inline.
	pub blocks: Vec<Block<'a>>,
}

/// A table body cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cell<'a> {
	/// Ordinary inline content.
	Inline(Vec<Inline<'a>>),
	/// A cell whose whole text is `high` / `medium` / `low` (any ASCII case),
	/// rendered as a pill.
	Severity {
		/// Severity level.
		level: Severity,
		/// Cell text as written (the pill label).
		text:  &'a str,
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

impl Cell<'_> {
	/// The characters of the cell's plain text ([`plain`]): a table view
	/// tells prose columns from short ones by it.
	pub fn text_len(&self) -> usize {
		match self {
			Self::Inline(content) => inline::plain_len(content),
			Self::Severity { text, .. } => text.chars().count(),
		}
	}
}

impl Severity {
	/// Parses a whole cell text, ASCII case-insensitively.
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
	/// No alignment given (`---`) or `:---`: start-aligned.
	#[default]
	Left,
	/// `:---:`.
	Center,
	/// `---:`.
	Right,
}

/// Callout flavor (`> [!NOTE]` etc.).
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
	/// Parses a marker name, ASCII case-insensitively.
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

	/// Icon name the docs draw: `warn` for warning/caution, `info` otherwise.
	pub const fn icon(self) -> &'static str {
		match self {
			Self::Warning | Self::Caution => "warn",
			_ => "info",
		}
	}
}

/// An inline node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Inline<'a> {
	/// Plain text (escapes and entities decoded).
	Text(Cow<'a, str>),
	/// Soft line break (a newline inside a paragraph): renders as a space.
	SoftBreak,
	/// Hard line break (two trailing spaces or a backslash before the
	/// newline, or `<br>`).
	Break,
	/// Code span.
	Code {
		/// Code text (CommonMark-normalized: newlines to spaces, one padding
		/// space stripped from each side).
		text:   Cow<'a, str>,
		/// Whether the text is a workspace artifact path (`docs/*.md`,
		/// `diagrams/*.mmd`): a clickable ref.
		path:   bool,
		/// The color when the whole span is a hex color (`#1e90ff`).
		swatch: Option<Rgba8>,
	},
	/// A hex color in prose (`#1e90ff`), drawn with a chip before it.
	Swatch {
		/// The color.
		color: Rgba8,
		/// The text as written, including `#`.
		text:  &'a str,
	},
	/// Link: inline `[text](href "title")`, reference `[text][ref]` /
	/// `[text][]` / `[text]`, angle autolink `<https://…>`, or a bare URL,
	/// `www.` host or email. Only `http:`, `https:`, `mailto:`, `file:` and
	/// scheme-less (relative) targets become links; any other scheme
	/// (`javascript:`, `data:`, …) leaves just the content.
	Link {
		/// Link content.
		content:  Vec<Self>,
		/// Target (entities and escapes decoded; `mailto:` / `http://` added
		/// to bare emails and `www.` hosts).
		href:     Cow<'a, str>,
		/// Title, when given.
		title:    Option<Cow<'a, str>>,
		/// Whether `href` is a workspace artifact path (opens in-app instead of
		/// a browser).
		internal: bool,
	},
	/// Image `![alt](src "title")` (or a reference image), or an HTML
	/// `<img src="…">` tag: inline, or an HTML block of nothing but such tags,
	/// which is a paragraph of them.
	Image {
		/// Alt text (the plain text of the description, a tag's `alt`).
		alt:   Cow<'a, str>,
		/// Source (a tag's `src`, entities decoded).
		src:   Cow<'a, str>,
		/// Title, when given.
		title: Option<Cow<'a, str>>,
		/// The display size a tag's `width` / `height` ask for (natural for
		/// `![…](…)`).
		size:  ImageSize,
		/// The `<img>` tag as written, when the image is one: editors write
		/// it back as is, so its bytes are never rewritten.
		tag:   Option<Cow<'a, str>>,
	},
	/// `**strong**` / `__strong__`.
	Strong(Vec<Self>),
	/// `*em*` / `_em_`.
	Em(Vec<Self>),
	/// `~~del~~`.
	Del(Vec<Self>),
	/// Math span: `$…$`, `\(…\)` (inline) or `$$…$$`, `\[…\]` (display).
	Math {
		/// TeX source between the delimiters.
		tex:     Cow<'a, str>,
		/// Display style (`$$` / `\[`).
		display: bool,
	},
	/// Raw inline HTML tag or comment, shown as literal text (an `<img>` tag
	/// with a `src` is an [`Self::Image`] instead).
	Html(Cow<'a, str>),
}

/// The display size an `<img>` tag asks for.
///
/// An axis without a length
/// follows the picture's aspect ratio; both given, the picture fits inside
/// that box keeping its ratio; neither, it shows at its natural size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImageSize {
	/// The `width` attribute, when a valid length.
	pub width:  Option<Length>,
	/// The `height` attribute, when a valid length.
	pub height: Option<Length>,
}

impl ImageSize {
	/// Whether neither axis is given (the picture's natural size).
	pub const fn is_natural(self) -> bool {
		self.width.is_none() && self.height.is_none()
	}
}

/// A CSS length an `<img>` tag's `width` / `height` gives: a unitless
/// number or `px`, `%`, `vw`, `vh`, `ch` or `em` (units in any case).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Length {
	/// The magnitude: finite, never negative.
	pub value: f32,
	/// Its unit.
	pub unit:  LengthUnit,
}

// `value` is never NaN, so equality is reflexive.
impl Eq for Length {}

impl Length {
	/// The length `value` writes, as an `<img>` tag's `width` / `height`
	/// reads it, surrounding whitespace aside: a number of digits with at
	/// most one `.`, then no unit (px), `px`, `%`, `vw`, `vh`, `ch` or `em`
	/// in any case. `None` for anything else (signs, exponents, `auto`,
	/// other units).
	pub fn parse(value: &str) -> Option<Self> {
		tag::length(value)
	}
}

/// The unit of a [`Length`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LengthUnit {
	/// CSS px (a unitless number too).
	Px,
	/// Percent of the column (as a width; views read a height's as `vh`).
	Percent,
	/// Percent of the window's width.
	Vw,
	/// Percent of the window's height.
	Vh,
	/// Character cells.
	Ch,
	/// The font size.
	Em,
}

impl LengthUnit {
	/// The unit as CSS writes it.
	pub const fn suffix(self) -> &'static str {
		match self {
			Self::Px => "px",
			Self::Percent => "%",
			Self::Vw => "vw",
			Self::Vh => "vh",
			Self::Ch => "ch",
			Self::Em => "em",
		}
	}
}

/// Parses markdown source into a typed [`Document`].
#[allow(
	clippy::trivially_copy_pass_by_ref,
	reason = "options are passed by reference so new non-Copy options do not change the signature"
)]
pub fn parse<'a>(src: &'a str, opts: &Options) -> Document<'a> {
	let _parse = tracing::trace_span!("markdown_parse", bytes = src.len()).entered();
	block::parse(src, *opts, &Definitions::default(), None)
}

/// Parses a chunk of a larger document ([`chunks`]).
///
/// Reference links also resolve against the whole document's `defs`
/// ([`definitions`]), which win over the chunk's own, as the first
/// definition of a label does in a whole parse.
#[allow(
	clippy::trivially_copy_pass_by_ref,
	reason = "options are passed by reference so new non-Copy options do not change the signature"
)]
pub fn parse_with<'a>(src: &'a str, opts: &Options, defs: &Definitions) -> Document<'a> {
	let _parse = tracing::trace_span!("markdown_parse", bytes = src.len()).entered();
	block::parse(src, *opts, defs, None)
}

/// Prepares a read-only source window, retaining the full block/list/table
/// structure but deferring inline parsing of leaves outside `window`.
///
/// Off-window inline vectors are empty until the caller prepares a new
/// window. Keep the original source authoritative for copy/find; this
/// partial tree is not suitable for serialization or source-map editing.
/// Whole-document reference definitions still resolve normally.
#[allow(clippy::trivially_copy_pass_by_ref, reason = "matches the parse options API")]
pub fn parse_visible<'a>(
	src: &'a str,
	opts: &Options,
	defs: &Definitions,
	window: std::ops::Range<usize>,
) -> Document<'a> {
	block::parse_visible(src, *opts, defs, window)
}

/// [`parse_with`], also mapping the document to its source (see
/// [`SourceMap`]); offsets are relative to `src`.
#[allow(
	clippy::trivially_copy_pass_by_ref,
	reason = "options are passed by reference so new non-Copy options do not change the signature"
)]
pub fn parse_mapped<'a>(
	src: &'a str,
	opts: &Options,
	defs: &Definitions,
) -> (Document<'a>, SourceMap) {
	let _parse = tracing::trace_span!("markdown_parse", bytes = src.len()).entered();
	let mut map = SourceMap::default();
	let doc = block::parse(src, *opts, defs, Some(&mut map));
	(doc, map)
}

/// The diagram kind shown in a mermaid figure header: the first word of the
/// source, or `diagram`.
pub fn mermaid_kind(source: &str) -> &str {
	match source.split_whitespace().next() {
		Some(word) => word,
		None => "diagram",
	}
}

/// Whether `s` is a workspace artifact path: `docs/` or `diagrams/`, then a
/// name of ASCII letters, digits, `_`, `.` and `-`, ending in `.md` or `.mmd`.
pub fn is_artifact_path(s: &str) -> bool {
	let Some(file) = s
		.strip_prefix("docs/")
		.or_else(|| s.strip_prefix("diagrams/"))
	else {
		return false;
	};
	let name = file
		.strip_suffix(".md")
		.or_else(|| file.strip_suffix(".mmd"));
	name.is_some_and(|n| {
		!n.is_empty()
			&& n
				.bytes()
				.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
	})
}
