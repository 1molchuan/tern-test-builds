//! HTML recognition: the raw-tag and comment scanner shared by inline HTML and
//! HTML block condition 7, and the CommonMark HTML-block start and end
//! conditions.

/// Block-level tag names of HTML block condition 6.
const BLOCK_TAGS: &[&str] = &[
	"address",
	"article",
	"aside",
	"base",
	"basefont",
	"blockquote",
	"body",
	"caption",
	"center",
	"col",
	"colgroup",
	"dd",
	"details",
	"dialog",
	"dir",
	"div",
	"dl",
	"dt",
	"fieldset",
	"figcaption",
	"figure",
	"footer",
	"form",
	"frame",
	"frameset",
	"h1",
	"h2",
	"h3",
	"h4",
	"h5",
	"h6",
	"head",
	"header",
	"hr",
	"html",
	"iframe",
	"legend",
	"li",
	"link",
	"main",
	"menu",
	"menuitem",
	"nav",
	"noframes",
	"ol",
	"optgroup",
	"option",
	"p",
	"param",
	"search",
	"section",
	"summary",
	"table",
	"tbody",
	"td",
	"tfoot",
	"th",
	"thead",
	"title",
	"tr",
	"track",
	"ul",
];

/// Raw-text tag names of HTML block condition 1.
const RAW_TAGS: &[&str] = &["pre", "script", "style", "textarea"];

/// Length of the HTML comment at the start of `s` (`<!--` … `-->`).
pub fn comment_len(s: &str) -> Option<usize> {
	let body = s.strip_prefix("<!--")?;
	body.find("-->").map(|end| 4 + end + 3)
}

/// Length of the tag name after `<` or `</` at `s[at..]`: an ASCII letter,
/// then letters, digits and `-`.
fn name_len(s: &[u8], at: usize) -> usize {
	match s.get(at) {
		Some(c) if c.is_ascii_alphabetic() => {
			1 + s[at + 1..]
				.iter()
				.take_while(|c| c.is_ascii_alphanumeric() || **c == b'-')
				.count()
		},
		_ => 0,
	}
}

/// Length of the open or closing tag at the start of `s`: `<` or `</`, a tag
/// name followed by whitespace, `>` or `/>`, then everything up to the first
/// `>` outside a quoted attribute value (the tag may span lines).
pub fn tag_len(s: &str) -> Option<usize> {
	let b = s.as_bytes();
	if b.first() != Some(&b'<') {
		return None;
	}
	let start = if b.get(1) == Some(&b'/') { 2 } else { 1 };
	let name = name_len(b, start);
	if name == 0 {
		return None;
	}
	match b.get(start + name) {
		Some(c) if c.is_ascii_whitespace() || *c == b'>' => {},
		Some(b'/') if b.get(start + name + 1) == Some(&b'>') => {},
		_ => return None,
	}
	let mut quote = None;
	for (i, &c) in b.iter().enumerate().skip(1) {
		match quote {
			Some(q) if c == q => quote = None,
			Some(_) => {},
			None if c == b'"' || c == b'\'' => quote = Some(c),
			None if c == b'>' => return Some(i + 1),
			None => {},
		}
	}
	None
}

/// The name of a tag [`tag_len`] accepted, as written.
pub fn tag_name(tag: &str) -> &str {
	let start = if tag.starts_with("</") { 2 } else { 1 };
	&tag[start..start + name_len(tag.as_bytes(), start)]
}

/// Whether a tag [`tag_len`] accepted is a closing tag.
pub fn is_closing(tag: &str) -> bool {
	tag.starts_with("</")
}

/// Whether a tag [`tag_len`] accepted is self-closing (`… />`).
pub fn is_self_closing(tag: &str) -> bool {
	tag[..tag.len() - 1].trim_end().ends_with('/')
}

/// How an HTML block ends (CommonMark start conditions 1 to 7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HtmlBlock {
	/// `<pre`, `<script`, `<style`, `<textarea`: ends at a line containing
	/// the matching end tag.
	Raw,
	/// `<!--`: ends at a line containing `-->`.
	Comment,
	/// `<?`: ends at a line containing `?>`.
	Instruction,
	/// `<!` + letter: ends at a line containing `>`.
	Declaration,
	/// `<![CDATA[`: ends at a line containing `]]>`.
	Cdata,
	/// A block-level tag (condition 6): ends at a blank line.
	Block,
	/// A lone complete tag (condition 7): ends at a blank line; cannot
	/// interrupt a paragraph.
	Tag,
}

impl HtmlBlock {
	/// The block starting at `line` (the text after the indentation), if any.
	pub fn start(line: &str) -> Option<Self> {
		let b = line.as_bytes();
		if b.first() != Some(&b'<') {
			return None;
		}
		if line.starts_with("<!--") {
			return Some(Self::Comment);
		}
		if line.starts_with("<?") {
			return Some(Self::Instruction);
		}
		if line.starts_with("<![CDATA[") {
			return Some(Self::Cdata);
		}
		if b.get(1) == Some(&b'!') && b.get(2).is_some_and(u8::is_ascii_alphabetic) {
			return Some(Self::Declaration);
		}
		let closing = b.get(1) == Some(&b'/');
		let start = if closing { 2 } else { 1 };
		let name = &line[start..start + name_len(b, start)];
		if name.is_empty() {
			return None;
		}
		let after = &b[start + name.len()..];
		let delimited = matches!(after.first(), None | Some(b' ' | b'\t' | b'>'));
		if !closing && delimited && RAW_TAGS.iter().any(|t| t.eq_ignore_ascii_case(name)) {
			return Some(Self::Raw);
		}
		if (delimited || after.starts_with(b"/>"))
			&& BLOCK_TAGS.iter().any(|t| t.eq_ignore_ascii_case(name))
		{
			return Some(Self::Block);
		}
		let tag = tag_len(line)?;
		(!RAW_TAGS.iter().any(|t| t.eq_ignore_ascii_case(name)) && line[tag..].trim().is_empty())
			.then_some(Self::Tag)
	}

	/// Whether `line` ends a block of this kind (blank-line kinds end
	/// before the blank line instead, see [`Self::ends_at_blank`]).
	pub fn ends_at(self, line: &str) -> bool {
		match self {
			Self::Raw => line.match_indices("</").any(|(i, _)| {
				let rest = &line.as_bytes()[i + 2..];
				RAW_TAGS.iter().any(|t| {
					rest.len() > t.len()
						&& rest[..t.len()].eq_ignore_ascii_case(t.as_bytes())
						&& rest[t.len()] == b'>'
				})
			}),
			Self::Comment => line.contains("-->"),
			Self::Instruction => line.contains("?>"),
			Self::Declaration => line.contains('>'),
			Self::Cdata => line.contains("]]>"),
			Self::Block | Self::Tag => false,
		}
	}

	/// Whether a blank line ends (and is not part of) the block.
	pub const fn ends_at_blank(self) -> bool {
		matches!(self, Self::Block | Self::Tag)
	}
}
