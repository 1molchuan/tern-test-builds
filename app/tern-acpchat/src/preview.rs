//! The preview of a question's option as Markdown ([`markdown`]). Claude Code
//! sends Markdown, a drawing in plain characters, or a fragment of HTML,
//! without saying which. And the line that says in short what a longer
//! Markdown text is about ([`gist`]).

/// Elements whose content is not text to read.
const DROPPED: [&str; 9] =
	["script", "style", "head", "template", "svg", "iframe", "object", "noscript", "title"];

/// `source` as Markdown: a drawing keeps its columns in a code block, HTML is
/// reduced to its text and structure, Markdown stays as it is.
pub fn markdown(source: &str) -> String {
	let source = source.trim_matches(['\n', '\r']).trim_end();
	if is_html(source) {
		from_html(source)
	} else if is_drawing(source) {
		format!("```\n{source}\n```")
	} else {
		source.to_owned()
	}
}

/// The first line of prose in Markdown `source`, without its marks: no
/// heading, code, table, rule or HTML. `None` when there is none.
pub fn gist(source: &str) -> Option<String> {
	let mut fence: Option<&str> = None;
	for line in source.lines() {
		let line = line.trim();
		if let Some(open) = fence {
			if line.starts_with(open) {
				fence = None;
			}
			continue;
		}
		fence = ["```", "~~~"].into_iter().find(|f| line.starts_with(f));
		let text = unlisted(line);
		let rule = text
			.chars()
			.all(|c| matches!(c, '-' | '*' | '_' | '=' | ' '));
		if fence.is_some() || rule || text.starts_with(['#', '|', '<']) {
			continue;
		}
		let text = unmarked(text);
		if !text.trim().is_empty() {
			return Some(text.trim().to_owned());
		}
	}
	None
}

/// `line` without the quote, list and task marks it opens with.
fn unlisted(mut line: &str) -> &str {
	loop {
		let number = line.trim_start_matches(|c: char| c.is_ascii_digit());
		let rest = ["> ", "- ", "* ", "+ ", "[ ] ", "[x] ", "[X] "]
			.into_iter()
			.find_map(|mark| line.strip_prefix(mark))
			.or_else(|| {
				let rest = number
					.strip_prefix(". ")
					.or_else(|| number.strip_prefix(") "));
				rest.filter(|_| number.len() < line.len())
			});
		match rest {
			Some(rest) => line = rest.trim_start(),
			None => return line,
		}
	}
}

/// `line` without its emphasis marks and backticks, a link as its words. What
/// stands in backticks stays as it is, as does a mark that closes nothing.
fn unmarked(line: &str) -> String {
	let mut out = String::with_capacity(line.len());
	let mut rest = line;
	while let Some(c) = rest.chars().next() {
		if c == '`'
			&& let Some((code, after)) = rest[1..].split_once('`')
		{
			out.push_str(code);
			rest = after;
			continue;
		}
		if c == '['
			&& let Some((label, after)) = rest[1..].split_once("](")
			&& let Some((_, after)) = after.split_once(')')
		{
			out.push_str(&unmarked(label));
			rest = after;
			continue;
		}
		let mark = ["**", "__", "~~", "*", "_"]
			.into_iter()
			.find(|mark| rest.starts_with(mark))
			.filter(|_| !out.ends_with(char::is_alphanumeric));
		if let Some(mark) = mark
			&& let Some((inner, after)) = rest[mark.len()..].split_once(mark)
			&& !inner.is_empty()
			&& !inner.starts_with(' ')
			&& !inner.ends_with(' ')
			&& !after.starts_with(char::is_alphanumeric)
		{
			out.push_str(&unmarked(inner));
			rest = after;
			continue;
		}
		out.push(c);
		rest = &rest[c.len_utf8()..];
	}
	out
}

/// Whether `source` opens with a tag, a comment or a doctype.
fn is_html(source: &str) -> bool {
	let rest = source.trim_start().strip_prefix('<');
	rest.is_some_and(|rest| {
		rest.starts_with(|c: char| c.is_ascii_alphabetic() || c == '!') && rest.contains('>')
	})
}

/// Whether `source` is drawn in characters: box-drawing ones, or a `+--` edge.
/// One with a fence of its own says so itself.
fn is_drawing(source: &str) -> bool {
	let edge = |line: &str| {
		let line = line.trim_start();
		line.starts_with("+-") || line.starts_with("+=")
	};
	!source.contains("```")
		&& (source.contains(|c| matches!(c, '\u{2500}'..='\u{259f}')) || source.lines().any(edge))
}

/// What a tag does to the Markdown written so far.
struct Out {
	/// The Markdown.
	text: String,
	/// Inside `pre`: spaces and line breaks stay.
	pre:  bool,
}

impl Out {
	/// Ends the block: the next text starts after `breaks` line breaks, or the
	/// blank line there is.
	fn block(&mut self, breaks: usize) {
		let kept = self.text.trim_end_matches([' ', '\n']).len();
		let own = self.text[kept..].matches('\n').count();
		self.text.truncate(kept);
		if kept > 0 {
			self
				.text
				.extend(std::iter::repeat_n('\n', breaks.max(own.min(2))));
		}
	}

	/// Adds the text between two tags.
	fn words(&mut self, raw: &str) {
		let text = decode(raw);
		if self.pre {
			// A fence in it must not end ours.
			self.text.push_str(&text.replace("```", "'''"));
			return;
		}
		for (at, word) in text.split_whitespace().enumerate() {
			let spaced = at > 0 || text.starts_with(char::is_whitespace);
			if spaced && !self.text.is_empty() && !self.text.ends_with([' ', '\n']) {
				self.text.push(' ');
			}
			for c in word.chars() {
				// Text that reads as markup is text.
				if matches!(c, '<' | '*' | '_' | '`' | '[' | ']' | '\\' | '!') {
					self.text.push('\\');
				}
				self.text.push(c);
			}
		}
		if text.ends_with(char::is_whitespace) && !self.text.ends_with([' ', '\n']) {
			self.text.push(' ');
		}
	}

	/// Opens or closes element `name`.
	fn tag(&mut self, name: &str, open: bool) {
		match name {
			"br" => self.block(1),
			"h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
				self.block(2);
				if open {
					let level = usize::from(name.as_bytes()[1] - b'0');
					self.text.extend(std::iter::repeat_n('#', level));
					self.text.push(' ');
				}
			},
			"li" if open => {
				self.block(1);
				self.text.push_str("- ");
			},
			"li" | "tr" | "dt" | "dd" | "option" => self.block(1),
			"td" | "th" if !open => self.text.push(' '),
			"p" | "div" | "section" | "article" | "header" | "footer" | "main" | "nav" | "aside"
			| "ul" | "ol" | "dl" | "table" | "form" | "figure" | "blockquote" | "hr" | "button" => {
				self.block(2);
			},
			"pre" if open != self.pre => {
				if open {
					self.block(2);
					self.text.push_str("```\n");
				} else {
					self.text.truncate(self.text.trim_end().len());
					self.text.push_str("\n```\n\n");
				}
				self.pre = open;
			},
			"strong" | "b" if !self.pre => self.text.push_str("**"),
			"em" | "i" if !self.pre => self.text.push('*'),
			_ => {},
		}
	}
}

/// The text and structure of `html`: no attribute, script, style or picture
/// gets through, and text that looks like markup stays text.
fn from_html(html: &str) -> String {
	let mut out = Out { text: String::with_capacity(html.len()), pre: false };
	let mut rest = html;
	while let Some(lt) = rest.find('<') {
		let after = &rest[lt + 1..];
		if let Some(comment) = after.strip_prefix("!--") {
			out.words(&rest[..lt]);
			rest = comment.find("-->").map_or("", |end| &comment[end + 3..]);
			continue;
		}
		if !after.starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?')) {
			// Not a tag: a bare `<` in the text.
			out.words(&rest[..=lt]);
			rest = after;
			continue;
		}
		out.words(&rest[..lt]);
		let Some(end) = tag_end(after) else {
			// It never ends: nothing after it is known to be text.
			rest = "";
			break;
		};
		let (tag, tail) = (&after[..end], &after[end + 1..]);
		rest = tail;
		let open = !tag.starts_with('/');
		let name: String = tag
			.trim_start_matches('/')
			.chars()
			.take_while(char::is_ascii_alphanumeric)
			.collect::<String>()
			.to_ascii_lowercase();
		if open && !tag.ends_with('/') && DROPPED.contains(&name.as_str()) {
			rest = after_close(tail, &name);
			continue;
		}
		out.tag(&name, open);
	}
	out.words(rest);
	if out.pre {
		out.text.push_str("\n```");
	}
	out.text.trim().to_owned()
}

/// Where the tag that opens `text` ends: its `>` outside quotes.
fn tag_end(text: &str) -> Option<usize> {
	let mut quote = None;
	text.bytes().position(|b| {
		match (quote, b) {
			(Some(open), _) if open == b => quote = None,
			(None, b'"' | b'\'') => quote = Some(b),
			(None, b'>') => return true,
			_ => {},
		}
		false
	})
}

/// What follows the end tag of `name` in `text`; nothing when it has none.
fn after_close<'a>(text: &'a str, name: &str) -> &'a str {
	text
		.match_indices("</")
		.map(|(at, _)| &text[at + 2..])
		.find(|tail| {
			tail
				.get(..name.len())
				.is_some_and(|own| own.eq_ignore_ascii_case(name))
		})
		.and_then(|tail| tail.find('>').map(|end| &tail[end + 1..]))
		.unwrap_or("")
}

/// `text` with the character references a preview has decoded.
fn decode(text: &str) -> String {
	let mut out = String::with_capacity(text.len());
	let mut rest = text;
	while let Some(at) = rest.find('&') {
		out.push_str(&rest[..at]);
		let tail = &rest[at + 1..];
		let named = tail.find(';').filter(|&end| end <= 8).and_then(|end| {
			let c = match &tail[..end] {
				"amp" => '&',
				"lt" => '<',
				"gt" => '>',
				"quot" => '"',
				"apos" => '\'',
				"nbsp" => ' ',
				"mdash" => '—',
				"ndash" => '–',
				"hellip" => '…',
				"middot" => '·',
				"bull" => '•',
				"rarr" => '→',
				"larr" => '←',
				"check" => '✓',
				"times" => '×',
				number => {
					let number = number.strip_prefix('#')?;
					let code = match number.strip_prefix(['x', 'X']) {
						Some(hex) => u32::from_str_radix(hex, 16).ok()?,
						None => number.parse().ok()?,
					};
					char::from_u32(code).filter(|c| !c.is_control())?
				},
			};
			Some((c, end))
		});
		if let Some((c, end)) = named {
			out.push(c);
			rest = &tail[end + 1..];
		} else {
			out.push('&');
			rest = tail;
		}
	}
	out.push_str(rest);
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_drawing_keeps_its_columns_and_markdown_stays() {
		let boxed = "+-----+\n|  a  |\n+-----+";
		assert_eq!(markdown(boxed), format!("```\n{boxed}\n```"));
		assert_eq!(markdown("┌──┐\n└──┘"), "```\n┌──┐\n└──┘\n```");
		for own in ["```\n+--+\n```", "| a | b |\n|---|---|\n| 1 | 2 |", "- one\n- **two**"] {
			assert_eq!(markdown(own), own);
		}
	}

	#[test]
	fn a_gist_is_the_first_prose_without_its_marks() {
		let plan = "## Cause\n\n```sh\nrm x\n```\n| a |\n---\n1. [ ] **Drop** the `*.js` in \
		            [the _build_](https://x.dev), 2*3 snake_case\n\nMore";
		assert_eq!(gist(plan).as_deref(), Some("Drop the *.js in the build, 2*3 snake_case"));
		assert_eq!(gist("Keep * and _x"), Some("Keep * and _x".to_owned()));
		assert_eq!(gist("# Only\n\n```\ncode\n```"), None);
	}

	#[test]
	fn html_keeps_its_text_and_structure_and_nothing_that_acts() {
		let html = "<div class=\"card\"><h2>Side <b>by</b> side</h2><ul><li>Header</li><li>5 &lt; 6 \
		            &amp; more</li></ul><pre>a  b\nc</pre></div>";
		assert_eq!(
			markdown(html),
			"## Side **by** side\n\n- Header\n- 5 \\< 6 & more\n\n```\na  b\nc\n```"
		);
		let hostile = "<p onclick=\"steal('>')\">ok<script>alert(1)</script><style>p{}</style>\
		               <img src=\"https://x.dev/t.png\"> &lt;img src=x&gt; ![a](https://x.dev)</p>\
		               <SCRIPT>more";
		assert_eq!(markdown(hostile), "ok \\<img src=x> \\!\\[a\\](https://x.dev)");
		assert_eq!(markdown("<p>cut <a href=\"x"), "cut");
	}
}
