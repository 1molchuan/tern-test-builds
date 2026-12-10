//! Behavior of the parser's edge rules: emphasis flanking, strict
//! strikethrough, math delimiters, autolinks, link policy, swatches, block
//! structure, and borrowing from the source.

use std::{borrow::Cow, fmt::Write as _};

use stencil_color::Rgba8;
use stencil_markdown::{
	Block, CalloutKind, Cell, HtmlToken, Inline, Length, ListItem, Math, Options, html_tokens, parse,
};

/// The blocks of `src`.
fn blocks(src: &str) -> Vec<Block<'_>> {
	parse(src, &Options::default()).blocks
}

/// The inline content of `src`, which must be a single paragraph.
fn inlines(src: &str) -> Vec<Inline<'_>> {
	match blocks(src).as_slice() {
		[Block::Paragraph(content)] => content.clone(),
		other => panic!("expected one paragraph, got {other:?}"),
	}
}

/// A text node.
const fn text(s: &str) -> Inline<'_> {
	Inline::Text(Cow::Borrowed(s))
}

/// The plain text of inline nodes (text only), for compact assertions.
fn flat(nodes: &[Inline<'_>]) -> String {
	let mut out = String::new();
	for n in nodes {
		match n {
			Inline::Text(t) => out.push_str(t),
			Inline::SoftBreak => out.push('\n'),
			Inline::Em(c) => {
				out.push_str("<em>");
				out.push_str(&flat(c));
				out.push_str("</em>");
			},
			Inline::Strong(c) => {
				out.push_str("<strong>");
				out.push_str(&flat(c));
				out.push_str("</strong>");
			},
			Inline::Del(c) => {
				out.push_str("<del>");
				out.push_str(&flat(c));
				out.push_str("</del>");
			},
			Inline::Link { content, href, .. } => {
				let _ = write!(out, "<a {href}>{}</a>", flat(content));
			},
			Inline::Math { tex, display } => {
				let _ = write!(out, "<math {display}>{tex}</math>");
			},
			Inline::Code { text, .. } => {
				let _ = write!(out, "<code>{text}</code>");
			},
			Inline::Swatch { text, .. } => {
				let _ = write!(out, "<swatch>{text}</swatch>");
			},
			Inline::Html(raw) => {
				let _ = write!(out, "<html>{raw}</html>");
			},
			Inline::Break => out.push_str("<br>"),
			Inline::Image { alt, src, .. } => {
				let _ = write!(out, "<img {src}>{alt}</img>");
			},
		}
	}
	out
}

/// Rendering of a one-paragraph document through [`flat`].
fn render(src: &str) -> String {
	flat(&inlines(src))
}

#[test]
fn underscore_does_not_emphasize_inside_words_but_star_does() {
	assert_eq!(render("snake_case_name and foo_bar_"), "snake_case_name and foo_bar_");
	assert_eq!(render("2*3*4"), "2<em>3</em>4");
	assert_eq!(render("_a_b and *a*b"), "_a_b and <em>a</em>b");
	assert_eq!(render("**bold with *em* inside**"), "<strong>bold with <em>em</em> inside</strong>");
	assert_eq!(render("***both***"), "<em><strong>both</strong></em>");
	assert_eq!(render("a * b *"), "a * b *");
}

#[test]
fn underscore_flanking_reads_whole_cjk_characters_and_full_width_punctuation() {
	// Between ideographs `_` is intraword; after `）` it only opens and is left
	// over. Full-width `，` and `：` are punctuation, so `_强调_` emphasizes.
	assert_eq!(
		render("请选择_选项：（推荐）_继续，_强调_：完成"),
		"请选择_选项：（推荐）_继续，<em>强调</em>：完成"
	);
}

#[test]
fn emphasis_rule_of_three_and_leftover_delimiters() {
	assert_eq!(render("*foo**bar**baz*"), "<em>foo<strong>bar</strong>baz</em>");
	assert_eq!(render("**foo*"), "*<em>foo</em>");
	assert_eq!(render("*foo**bar*"), "<em>foo**bar</em>");
}

#[test]
fn strikethrough_is_strict() {
	assert_eq!(render("~~gone~~ stays"), "<del>gone</del> stays");
	assert_eq!(render("~~ spaced~~ and ~~spaced ~~"), "~~ spaced~~ and ~~spaced ~~");
	assert_eq!(render("~single~"), "~single~");
	assert_eq!(render("x ~~~triple~~~ and ~~a~~~"), "x ~~~triple~~~ and ~~a~~~");
	assert_eq!(render("~~del **bold**~~"), "<del>del <strong>bold</strong></del>");
}

#[test]
fn dollar_math_follows_the_anti_currency_rules() {
	assert_eq!(render("costs $5 and $10"), "costs $5 and $10");
	assert_eq!(render("$x^2$ and $$y$$"), "<math false>x^2</math> and <math true>y</math>");
	assert_eq!(render("$ x$ and $x $"), "$ x$ and $x $");
	assert_eq!(render("$x$5 more"), "$x$5 more");
	assert_eq!(
		render("${first}-${last} and ${}^{14}$C"),
		"${first}-${last} and <math false>{}^{14}</math>C"
	);
	assert_eq!(render("\\$x$ literal"), "$x$ literal");
	assert_eq!(render("$a\nb$"), "$a\nb$");
	assert_eq!(render("$x `code` y$"), "$x <code>code</code> y$");
	assert_eq!(render("$$ $$"), "$$ $$");
	let about = "only with $$ ig, and unlike streaming, only on $$ closure";
	assert_eq!(render(about), about, "words between the delimiters are prose");
	assert_eq!(render("so $it is$ ok"), "so $it is$ ok");
	assert_eq!(
		render(r"$$ \text{so on} $$, $x and y$, $$ab + cd$$"),
		r"<math true> \text{so on} </math>, <math false>x and y</math>, <math true>ab + cd</math>"
	);
	assert_eq!(
		render("\\(a \\\\) b\\) and \\[\\]"),
		"<math false>a \\\\) b</math> and <math true></math>"
	);
}

#[test]
fn dollar_math_does_not_close_inside_a_brace_group() {
	assert_eq!(
		render(r"$\colorbox{yellow}{$\det(A)=0$}$, then $b$"),
		r"<math false>\colorbox{yellow}{$\det(A)=0$}</math>, then <math false>b</math>"
	);
	assert_eq!(render(r"$\{$ and $}x$"), r"<math false>\{</math> and <math false>}x</math>");
	assert_eq!(render("${a$ b"), "${a$ b");
}

#[test]
fn display_math_blocks() {
	let doc = blocks("$$\na\n\nb\n$$\n\n$$\\frac12$$\n\n\\[\nx\n\\]");
	let tex: Vec<&str> = doc
		.iter()
		.map(|b| match b {
			Block::Math { tex } => tex.as_ref(),
			other => panic!("expected math, got {other:?}"),
		})
		.collect();
	assert_eq!(tex, ["a\n\nb", "\\frac12", "x"]);
	assert!(matches!(&blocks("$$\nnot closed")[..], [Block::Paragraph(_)]));
	assert!(
		matches!(&blocks("text\n$$\nx\n$$")[..], [Block::Paragraph(c)] if matches!(c[..], [_, Inline::SoftBreak, Inline::Math { display: true, .. }])),
		"a block opener cannot interrupt a paragraph"
	);
}

#[test]
fn bare_math_environments_become_display_math() {
	let doc = blocks("Solve:\nf(x) =\n\\begin{cases} 1 \\\\\n0\n\\end{cases}\nafter");
	assert_eq!(doc.len(), 3, "{doc:?}");
	assert!(matches!(&doc[0], Block::Paragraph(c) if c == &[text("Solve:")]));
	assert!(
		matches!(&doc[1], Block::Math { tex } if tex == "f(x) =\n\\begin{cases} 1 \\\\\n0\n\\end{cases}")
	);
	assert!(matches!(&blocks("\\begin{tabular}\nx\n\\end{tabular}")[..], [Block::Paragraph(_)]));
	assert!(
		!blocks("\\begin{align}\na\n\nb\n\\end{align}")
			.iter()
			.any(|b| matches!(b, Block::Math { .. })),
		"a blank line inside ends the candidate"
	);
	assert!(matches!(&blocks("\\begin{align*}x\\end{align*}")[..], [Block::Math { .. }]));
}

#[test]
fn bare_autolinks_trim_and_respect_left_boundaries() {
	assert_eq!(
		render("(see https://a.b/c). and https://a.b/(c)"),
		"(see <a https://a.b/c>https://a.b/c</a>). and <a https://a.b/(c)>https://a.b/(c)</a>"
	);
	assert_eq!(render("www.x.com, now"), "<a http://www.x.com>www.x.com</a>, now");
	assert_eq!(render("~/meta/www.share/x and xhttp://a.b"), "~/meta/www.share/x and xhttp://a.b");
	assert_eq!(render("*https://a.b/c*"), "<em><a https://a.b/c>https://a.b/c</a></em>");
	assert_eq!(render("mail me@x.org. or a@b"), "mail <a mailto:me@x.org>me@x.org</a>. or a@b");
	assert_eq!(render("[see http://a.b](x)"), "<a x>see http://a.b</a>");
}

#[test]
fn only_web_mail_file_and_relative_links_survive() {
	assert_eq!(render("[x](javascript:alert(1)) [y](data:text/html,z)"), "x y");
	// omp hands a finished reply's links over resolved to `file:` URLs.
	assert_eq!(
		render("[a.rs](file:///work/a.rs#L3) <file:///b%20c.md>"),
		"<a file:///work/a.rs#L3>a.rs</a> <a file:///b%20c.md>file:///b%20c.md</a>"
	);
	// A bare `file://` URL links as a bare web URL does (tern-sdk#19).
	assert_eq!(
		render("see file:///tmp/x/page.html."),
		"see <a file:///tmp/x/page.html>file:///tmp/x/page.html</a>."
	);
	assert_eq!(render("<ftp://f.org/x> ftp://f.org/y"), "ftp://f.org/x ftp://f.org/y");
	assert_eq!(
		render("[m](MAILTO:a@b.c) <HTTPS://a.b>"),
		"<a MAILTO:a@b.c>m</a> <a HTTPS://a.b>HTTPS://a.b</a>"
	);
	match &inlines("[d](docs/a.md) [e](https://docs/a.md)")[..] {
		[Inline::Link { internal: true, .. }, _, Inline::Link { internal: false, .. }] => {},
		other => panic!("{other:?}"),
	}
}

#[test]
fn swatches_in_prose_are_strict() {
	let found: Vec<String> = inlines(
		"#abc #123 #6C5E #fff8 #1e90ff #1e90ff80 foo#fff &#fff #fffg #1e90ffa \
		 #01234567-89ab-cdef-0123-456789abcdef (#ABC)",
	)
	.iter()
	.filter_map(|n| match n {
		Inline::Swatch { text, .. } => Some((*text).to_owned()),
		_ => None,
	})
	.collect();
	assert_eq!(found, ["#abc", "#1e90ff", "#1e90ff80", "#ABC"]);
	match &inlines("#1e90ff80")[..] {
		[Inline::Swatch { color, .. }] => assert_eq!(*color, Rgba8([0x1e, 0x90, 0xff, 0x80])),
		other => panic!("{other:?}"),
	}
	match &inlines("`#123` `#12`")[..] {
		[Inline::Code { swatch: Some(c), .. }, _, Inline::Code { swatch: None, .. }] => {
			assert_eq!(*c, Rgba8([0x11, 0x22, 0x33, 0xff]));
		},
		other => panic!("{other:?}"),
	}
}

#[test]
fn setext_underlines_win_over_custom_rules() {
	assert!(matches!(&blocks("Para\n===")[..], [Block::Heading { level: 1, .. }]));
	assert!(matches!(&blocks("Para\n---")[..], [Block::Heading { level: 2, .. }]));
	assert!(matches!(&blocks("===\n\n───\n\n━ ━ ━\n\n— — —")[..], [
		Block::Rule,
		Block::Rule,
		Block::Rule,
		Block::Rule
	]));
	assert!(matches!(&blocks("Para\n= = =")[..], [Block::Paragraph(_), Block::Rule]));
	assert!(matches!(&blocks("Para\n═══")[..], [Block::Paragraph(_), Block::Rule]));
	assert!(matches!(&blocks("==")[..], [Block::Paragraph(_)]));
}

#[test]
fn list_tightness() {
	let tight = |src: &str| match &blocks(src)[..] {
		[Block::List { tight, .. }] => *tight,
		other => panic!("{other:?}"),
	};
	assert!(tight("- a\n- b"));
	assert!(!tight("- a\n\n- b"));
	assert!(!tight("- a\n\n  b"));
	assert!(tight("- a\n  - b\n- c"));
	assert!(tight("- ```\n  x\n\n  y\n  ```\n- z"), "blank lines in a fence do not loosen");
	assert!(!tight("1. a\n\n   b\n2. c"));
}

#[test]
fn list_structure_follows_markers_and_indentation() {
	let doc = blocks("1. a\n1) b\n- c\n+ d");
	assert_eq!(doc.len(), 4, "a changed marker starts a new list: {doc:?}");
	match &blocks("3. x\n4. y")[..] {
		[Block::List { start: Some(3), items, .. }] => assert_eq!(items.len(), 2),
		other => panic!("{other:?}"),
	}
	assert!(
		matches!(&blocks("para\n2. not a list")[..], [Block::Paragraph(_)]),
		"only a list starting at 1 interrupts a paragraph"
	);
	match &blocks("- a\n  - b\n    c\n")[..] {
		[Block::List { items, .. }] => {
			assert!(matches!(&items[0].blocks[..], [Block::Paragraph(_), Block::List { .. }]));
		},
		other => panic!("{other:?}"),
	}
}

#[test]
fn task_items() {
	match &blocks("- [ ] open\n- [x] done\n- [X] upper\n- [y] no\n- [ ]tight")[..] {
		[Block::List { tasks: true, items, .. }] => {
			let tasks: Vec<Option<bool>> = items.iter().map(|i| i.task).collect();
			assert_eq!(tasks, [Some(false), Some(true), Some(true), None, None]);
			assert!(matches!(&items[0].blocks[..], [Block::Paragraph(c)] if c == &[text("open")]));
		},
		other => panic!("{other:?}"),
	}
}

#[test]
fn lazy_continuation_extends_paragraphs_only() {
	match &blocks("> a\nb")[..] {
		[Block::Quote(inner)] => assert!(matches!(&inner[..], [Block::Paragraph(c)] if c.len() == 3)),
		other => panic!("{other:?}"),
	}
	assert!(matches!(&blocks("> a\n\nb")[..], [Block::Quote(_), Block::Paragraph(_)]));
	assert!(matches!(&blocks("> a\n---")[..], [Block::Quote(_), Block::Rule]));
	match &blocks("> [!WARNING]\n> body\nlazy")[..] {
		[Block::Callout { kind: CalloutKind::Warning, blocks }] => {
			assert!(matches!(&blocks[..], [Block::Paragraph(c)] if c.len() == 3));
		},
		other => panic!("{other:?}"),
	}
	assert!(matches!(&blocks("> [!NOTE] text")[..], [Block::Quote(_)]));
}

/// The deepest container nesting in `blocks` (quotes, callouts, lists and
/// items each count) and the plain text of its innermost paragraph.
fn deepest(blocks: &[Block<'_>]) -> (usize, String) {
	blocks
		.iter()
		.map(|block| match block {
			Block::Quote(inner) | Block::Callout { blocks: inner, .. } => {
				let (depth, text) = deepest(inner);
				(depth + 1, text)
			},
			Block::List { items, .. } => items
				.iter()
				.map(|item| {
					let (depth, text) = deepest(&item.blocks);
					(depth + 2, text)
				})
				.max_by_key(|(depth, _)| *depth)
				.unwrap_or((1, String::new())),
			Block::Paragraph(content) => (0, flat(content)),
			_ => (0, String::new()),
		})
		.max_by_key(|(depth, _)| *depth)
		.unwrap_or_default()
}

/// The deepest inline element nesting in `nodes`.
fn inline_depth(nodes: &[Inline<'_>]) -> usize {
	nodes
		.iter()
		.map(|n| match n {
			Inline::Em(c) | Inline::Strong(c) | Inline::Del(c) | Inline::Link { content: c, .. } => {
				inline_depth(c) + 1
			},
			_ => 0,
		})
		.max()
		.unwrap_or(0)
}

#[test]
fn containers_past_the_depth_limit_stay_text() {
	let quotes = format!("{}x", "> ".repeat(100));
	let (depth, text) = deepest(&blocks(&quotes));
	assert_eq!(depth, 32);
	assert_eq!(text, format!("{}x", "> ".repeat(68)), "the markers past the limit stay text");
	let lists = format!("{}x", "- ".repeat(100));
	let (depth, text) = deepest(&blocks(&lists));
	assert_eq!(depth, 32);
	assert_eq!(text, format!("{}x", "- ".repeat(84)));
	// A list opened at the limit still takes its sibling items.
	let at_limit = "> ".repeat(31);
	match deepest_list(&blocks(&format!("{at_limit}- a\n{at_limit}- b"))) {
		Some(items) => assert_eq!(items, 2),
		None => panic!("no list at the limit"),
	}
}

/// The item count of the innermost list in `blocks`, through quotes.
fn deepest_list(blocks: &[Block<'_>]) -> Option<usize> {
	blocks.iter().find_map(|block| match block {
		Block::Quote(inner) => deepest_list(inner),
		Block::List { items, .. } => Some(items.len()),
		_ => None,
	})
}

#[test]
fn emphasis_past_the_depth_limit_adds_no_element() {
	let stars = "*".repeat(200);
	let src = format!("{stars}x{stars}");
	let content = inlines(&src);
	assert_eq!(inline_depth(&content), 32);
	assert!(flat(&content).contains('x'));
	let src = format!("[{stars}x{stars}](https://a.b)");
	assert_eq!(inline_depth(&inlines(&src)), 32, "a link counts toward the limit");
}

#[test]
fn table_needs_matching_delimiter_row() {
	assert!(matches!(&blocks("| a | b |\n| --- |")[..], [Block::Paragraph(_)]));
	assert!(matches!(&blocks("a | b\n--- | --- | ---")[..], [Block::Paragraph(_)]));
	match &blocks("intro\n| a | b\\|c |\n| :-: | --: |\n| 1 |\n| x | y | z |\nlazy row\n\nafter")[..]
	{
		[Block::Paragraph(_), Block::Table { head, rows, align }, Block::Paragraph(_)] => {
			assert_eq!(head.len(), 2);
			assert_eq!(flat(&head[1]), "b|c");
			assert_eq!(align.len(), 2);
			assert_eq!(rows.len(), 3);
			assert!(rows.iter().all(|r| r.len() == 2));
			assert!(matches!(&rows[0][1], Cell::Inline(c) if c.is_empty()));
		},
		other => panic!("{other:?}"),
	}
	match &blocks("| Sev |\n| --- |\n| High |\n| high risk |")[..] {
		[Block::Table { rows, .. }] => {
			assert!(matches!(rows[0][0], Cell::Severity { text: "High", .. }));
			assert!(matches!(rows[1][0], Cell::Inline(_)));
		},
		other => panic!("{other:?}"),
	}
}

#[test]
fn table_pipes_inside_math_stay_in_the_formula() {
	let src = "| a | b |\n| - | - |\n| $|x|$ | \\(\\|v\\|\\) |\n| $5 | $10 |";
	let [Block::Table { rows, .. }] = &blocks(src)[..] else {
		panic!("one table")
	};
	let tex: Vec<Vec<String>> = rows
		.iter()
		.map(|row| {
			row.iter()
				.map(|cell| match cell {
					Cell::Inline(content) => format!("{content:?}"),
					other => panic!("{other:?}"),
				})
				.collect()
		})
		.collect();
	assert!(tex[0][0].contains(r#"Math { tex: "|x|""#), "{tex:?}");
	assert!(tex[0][1].contains(r#"Math { tex: "\\|v\\|""#), "{tex:?}");
	assert_eq!(rows[1].len(), 2, "currency still splits");
}

#[test]
fn entities_decode() {
	assert_eq!(
		render("&amp; &copy; &#65; &#x1F600; &#0; &#xD800; &bogus; &MDASH; &mdash;"),
		"& © A 😀 \u{FFFD} \u{FFFD} &bogus; &MDASH; —"
	);
	assert!(
		inlines("&hellip;")
			.iter()
			.all(|n| matches!(n, Inline::Text(Cow::Borrowed(_))))
	);
	match &inlines("[x](a&amp;b \"t&quot;\")")[..] {
		[Inline::Link { href, title: Some(title), .. }] => {
			assert_eq!(href, "a&b");
			assert_eq!(title, "t\"");
		},
		other => panic!("{other:?}"),
	}
}

#[test]
fn reference_labels_match_case_and_space_insensitively() {
	let src = "[Foo  Bar]: /first 'T'\n[foo bar]: /second\n\n[x][FOO\nbar] [foo bar] [Foo Bar][] \
	           [y][nope] [nope]";
	assert_eq!(
		render_doc(src),
		"<a /first>x</a> <a /first>foo bar</a> <a /first>Foo Bar</a> [y][nope] [nope]"
	);
	assert!(blocks("[a]: /u").is_empty(), "a definition renders nothing");
	assert!(matches!(&blocks("[a]: /u\nText\n===")[..], [Block::Heading { level: 1, .. }]));
}

/// [`flat`] of the last paragraph of `src`.
fn render_doc(src: &str) -> String {
	match blocks(src).last() {
		Some(Block::Paragraph(content)) => flat(content),
		other => panic!("{other:?}"),
	}
}

#[test]
fn inline_html_normalizations() {
	assert_eq!(
		render("a<br>b <span class=\"x\">kept</span> <b title=\"a>b\">x</b> <!-- c -->"),
		"a<br>b kept <html><b title=\"a>b\"></html>x<html></b></html> <html><!-- c --></html>"
	);
	assert_eq!(render("<code>a &lt; b</code> and <code>open"), "<code>a < b</code> and open");
	assert!(
		matches!(&blocks("<div>\n*x*\n</div>")[..], [Block::Html(raw)] if raw == "<div>\n*x*\n</div>")
	);
}

#[test]
fn a_lone_tag_line_wraps_markdown_instead_of_swallowing_it() {
	// Agent prompts wrap Markdown in their own tags, no blank line after them.
	let src = "<done>\nIt holds:\n- one\n- two\n</done>\n\n<rules_for_every_agent>\n- three";
	let doc = blocks(src);
	let [
		Block::Html(done),
		Block::Paragraph(_),
		Block::List { items, .. },
		Block::Html(close),
		Block::Html(rules),
		Block::List { .. },
	] = &doc[..]
	else {
		panic!("{doc:?}");
	};
	assert_eq!((&**done, &**close, &**rules), ("<done>", "</done>", "<rules_for_every_agent>"));
	// The closing tag under the item's text stays on its own line.
	assert!(matches!(&items[1].blocks[..], [Block::Paragraph(c)] if flat(c) == "two"));
	let doc = blocks("<settings>\nA = 1\nB = 2\n</settings>");
	assert!(
		matches!(&doc[..], [Block::Html(_), Block::Paragraph(_), Block::Html(c)] if &**c == "</settings>"),
		"{doc:?}"
	);
	// A tag the inline parser reads as something else stays in the text.
	assert!(matches!(&blocks("a\n<br>\nb")[..], [Block::Paragraph(_)]));
	// Markup lines, a tag still open across lines and lines indented 4+
	// columns stay in the block.
	let html = "<picture>\n  <source srcset=\"a\">\n<img\n  src=\"b\">\n    text\n</picture>";
	assert!(matches!(&blocks(html)[..], [Block::Html(raw)] if raw == html));
	assert_eq!(render("a <file_path> b"), "a <html><file_path></html> b");
}

/// A tag image's `(src, alt, title, width, height)`, sizes as CSS text.
fn tag_image<'a>(node: &'a Inline<'_>) -> (&'a str, &'a str, Option<&'a str>, String, String) {
	let Inline::Image { src, alt, title, size, tag: Some(_) } = node else {
		panic!("expected an <img> tag image, got {node:?}");
	};
	let css = |len: Option<Length>| {
		len.map_or_else(String::new, |l| format!("{}{}", l.value, l.unit.suffix()))
	};
	(&**src, &**alt, title.as_deref(), css(size.width), css(size.height))
}

#[test]
fn img_tags_are_images_sized_by_css_lengths() {
	let doc = blocks(
		"Look:\n\n<img src=\"shot.png\" alt=\"Shot\" width=\"50%\">\n\nand <img src='a.png' \
		 height=40px> inline",
	);
	let [Block::Paragraph(look), Block::Paragraph(shot), Block::Paragraph(prose)] = &doc[..] else {
		panic!("{doc:?}");
	};
	assert_eq!(flat(look), "Look:");
	let [img] = &shot[..] else { panic!("{shot:?}") };
	assert_eq!(tag_image(img), ("shot.png", "Shot", None, "50%".into(), String::new()));
	let [and, img, rest] = &prose[..] else {
		panic!("{prose:?}")
	};
	assert_eq!((and, rest), (&text("and "), &text(" inline")));
	assert_eq!(tag_image(img), ("a.png", "", None, String::new(), "40px".into()));

	// A block of several tags is a paragraph of them, in order.
	let doc = blocks("<img src=a.png>\n  <IMG SRC=\"b.png\" />");
	let [Block::Paragraph(imgs)] = &doc[..] else {
		panic!("{doc:?}")
	};
	let srcs: Vec<&str> = imgs
		.iter()
		.filter(|n| !matches!(n, Inline::SoftBreak))
		.map(|n| tag_image(n).0)
		.collect();
	assert_eq!(srcs, ["a.png", "b.png"]);

	// Any case and order, every quoting, entities decoded, the first of a
	// name winning, other attributes ignored.
	let nodes = inlines(
		"x <img Title='T &quot;q&quot;' class=pic WIDTH=12.5em height=\"3Ch\" alt=\"A &amp; B\" \
		 src=x.png?a=1&amp;b=2 src=other.png>",
	);
	assert_eq!(
		tag_image(&nodes[1]),
		("x.png?a=1&b=2", "A & B", Some("T \"q\""), "12.5em".into(), "3ch".into())
	);
	let nodes = inlines("x <img src=a.png width=20 height=10vh>");
	let (.., width, height) = tag_image(&nodes[1]);
	assert_eq!((width.as_str(), height.as_str()), ("20px", "10vh"));

	// Sizes CSS does not take leave the natural size.
	for bad in ["auto", "-5", "+5", "1e3", "NaN", "5pt", "", "1.2.3", "px"] {
		let src = format!("x <img src=a.png width=\"{bad}\" height=\"{bad}\">");
		let nodes = inlines(&src);
		let (.., width, height) = tag_image(&nodes[1]);
		assert_eq!((width.as_str(), height.as_str()), ("", ""), "{bad:?}");
	}

	// Without a src, or mixed with other markup, it stays raw HTML.
	assert_eq!(
		render("a <img alt=x> <img src=\"\"> b"),
		"a <html><img alt=x></html> <html><img src=\"\"></html> b"
	);
	let wrapped = "<p align=\"center\"><img src=a.png></p>";
	assert!(matches!(&blocks(wrapped)[..], [Block::Html(raw)] if raw == wrapped));
	assert!(matches!(&blocks("<div>x</div>")[..], [Block::Html(raw)] if raw == "<div>x</div>"));
	assert!(matches!(&blocks("<img>")[..], [Block::Html(raw)] if raw == "<img>"));
	assert!(matches!(&blocks("<img src=a.png>\ntext")[..], [
		Block::Paragraph(_),
		Block::Paragraph(_)
	]));
	// A closing tag is no image.
	assert_eq!(render("a </img> b"), "a <html></img></html> b");
}

#[test]
fn html_tokens_split_raw_html_into_colored_pieces() {
	use HtmlToken::{Attr, Comment, Name, Punct, Text, Value};
	let pieces = |raw| {
		let mut out = Vec::new();
		html_tokens(raw, |token, text| out.push((token, text)));
		out
	};
	assert_eq!(pieces(r#"<img src="a>b" alt=x hidden/>"#), [
		(Punct, "<"),
		(Name, "img"),
		(Text, " "),
		(Attr, "src"),
		(Punct, "="),
		(Value, r#""a>b""#),
		(Text, " "),
		(Attr, "alt"),
		(Punct, "="),
		(Value, "x"),
		(Text, " "),
		(Attr, "hidden"),
		(Punct, "/>"),
	]);
	// Text keeps a `<` that opens no tag; an unterminated comment runs on.
	assert_eq!(pieces("a < b <!-- c --> <br />\n</rules_for_every_agent> <!x"), [
		(Text, "a < b "),
		(Comment, "<!-- c -->"),
		(Text, " "),
		(Punct, "<"),
		(Name, "br"),
		(Text, " "),
		(Punct, "/>"),
		(Text, "\n"),
		(Punct, "</"),
		(Name, "rules_for_every_agent"),
		(Punct, ">"),
		(Text, " "),
		(Comment, "<!x"),
	]);
}

#[test]
fn orphan_closing_fence_is_dropped_only_in_rich_documents() {
	let repaired = blocks("Prose.\n```\n## Heading\n| a | b |\n|---|---|\n| 1 | 2 |");
	assert!(matches!(&repaired[..], [
		Block::Paragraph(_),
		Block::Heading { .. },
		Block::Table { .. }
	]));
	let example = blocks("Example:\n```\n## Heading\n| a | b |\n|---|---|");
	assert!(matches!(&example[..], [Block::Paragraph(_), Block::Code { .. }]));
	let plain = blocks("Prose.\n```\n## Heading only");
	assert!(matches!(&plain[..], [Block::Paragraph(_), Block::Code { .. }]));
}

#[test]
fn mermaid_indices_restart_in_quotes() {
	let doc = blocks("```mermaid\na\n```\n> ```mermaid\n> b\n> ```\n\n- ```Mermaid\n  c\n  ```");
	match &doc[..] {
		[Block::Mermaid { index: 0, .. }, Block::Quote(q), Block::List { items, .. }] => {
			assert!(matches!(&q[..], [Block::Mermaid { index: 0, .. }]));
			assert!(
				matches!(&items[0].blocks[..], [Block::Mermaid { index: 1, source, .. }] if source == "c")
			);
		},
		other => panic!("{other:?}"),
	}
}

#[test]
fn only_a_mermaid_fence_the_source_ends_inside_is_open() {
	let closed = |src: &str| match &blocks(src)[..] {
		[Block::Mermaid { closed, .. }] => *closed,
		other => panic!("{other:?}"),
	};
	assert!(closed("```mermaid\na\n```"));
	assert!(!closed("```mermaid\na\n``"));
	assert!(!closed("```mermaid\na\n"));
	match &blocks("- ```mermaid\n  a\n  ```\n- ```mermaid\n  b")[..] {
		[Block::List { items, .. }] => assert!(matches!(&items[..], [
			ListItem { blocks: first, .. },
			ListItem { blocks: last, .. },
		] if matches!(&first[..], [Block::Mermaid { closed: true, .. }])
			&& matches!(&last[..], [Block::Mermaid { closed: false, .. }]))),
		other => panic!("{other:?}"),
	}
	// Its container's end closes a fence too.
	match &blocks("> ```mermaid\n> a\n\nafter")[..] {
		[Block::Quote(q), Block::Paragraph(_)] => {
			assert!(matches!(&q[..], [Block::Mermaid { closed: true, .. }]));
		},
		other => panic!("{other:?}"),
	}
}

#[test]
fn svg_fences_are_figures_by_their_first_info_word() {
	let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\"/>";
	let fig = |src: &str| match &blocks(src)[..] {
		[Block::Svg { source, closed }] => Some((source.to_string(), *closed)),
		[Block::Code { .. }] => None,
		other => panic!("{other:?}"),
	};
	assert_eq!(fig(&format!("```svg\n{svg}\n```")), Some((svg.to_owned(), true)));
	assert_eq!(fig(&format!("~~~SVG title=x\n{svg}\n~~~")), Some((svg.to_owned(), true)));
	assert_eq!(fig(&format!("```Svg\t\n{svg}")), Some((svg.to_owned(), false)), "still open");
	assert_eq!(fig(&format!("```svgz\n{svg}\n```")), None);
	assert_eq!(fig(&format!("```xml svg\n{svg}\n```")), None);
	assert_eq!(fig(&format!("    {svg}")), None, "indented code is code");
	// Nested in containers, closed by the container's end.
	match &blocks("> ```svg\n> <svg/>\n\n- ```svg\n  <svg>")[..] {
		[Block::Quote(q), Block::List { items, .. }] => {
			assert!(matches!(&q[..], [Block::Svg { closed: true, .. }]));
			assert!(matches!(
				&items[0].blocks[..],
				[Block::Svg { source, closed: false }] if source == "<svg>"
			));
		},
		other => panic!("{other:?}"),
	}
}

#[test]
fn fences_keep_their_first_info_word_as_written_and_whether_they_ended() {
	let fence = |src: &str| match &blocks(src)[..] {
		[Block::Code { lang, text, closed }] => (lang.to_string(), text.to_string(), *closed),
		other => panic!("{other:?}"),
	};
	let obj = "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3";
	assert_eq!(fence(&format!("```obj\n{obj}\n```")), ("obj".to_owned(), obj.to_owned(), true));
	assert_eq!(
		fence("~~~PLY binary\nply\nformat ascii 1.0\n~~~"),
		("PLY".to_owned(), "ply\nformat ascii 1.0".to_owned(), true),
		"the language as written"
	);
	assert_eq!(
		fence(&format!("```glTF\n{obj}")),
		("glTF".to_owned(), obj.to_owned(), false),
		"still open"
	);
	assert_eq!(fence("    a\n    b"), (String::new(), "a\nb".to_owned(), true), "indented");
	// Its container's end closes a fence too.
	match &blocks("> ```usda\n> a\n\n- ```stl\n  b")[..] {
		[Block::Quote(q), Block::List { items, .. }] => {
			assert!(matches!(&q[..], [Block::Code { lang: "usda", closed: true, .. }]));
			assert!(matches!(&items[0].blocks[..], [Block::Code { lang: "stl", closed: false, .. }]));
		},
		other => panic!("{other:?}"),
	}
}

#[test]
fn skip_title_drops_only_a_leading_h1() {
	let opts = Options { skip_title: true, ..Options::default() };
	assert!(matches!(&parse("# T\n\nx", &opts).blocks[..], [Block::Paragraph(_)]));
	assert_eq!(parse("x\n\n# T", &opts).blocks.len(), 2);
	assert!(matches!(&parse("## T", &opts).blocks[..], [Block::Heading { level: 2, .. }]));
}

#[test]
fn trailing_spaces_keeps_line_end_spaces_as_text() {
	let opts = Options { trailing_spaces: true, ..Options::default() };
	let doc = parse("# T  \n\n## U ## \n\na \nb  \nc \n", &opts);
	match &doc.blocks[..] {
		[
			Block::Heading { content: t, .. },
			Block::Heading { content: u, .. },
			Block::Paragraph(p),
		] => {
			assert_eq!(t, &[text("T  ")]);
			assert_eq!(u, &[text("U")], "a closing sequence stays syntax");
			assert_eq!(p, &[text("a "), Inline::SoftBreak, text("b"), Inline::Break, text("c ")]);
		},
		other => panic!("{other:?}"),
	}
	assert_eq!(inlines("a \nb  \nc "), [
		text("a"),
		Inline::SoftBreak,
		text("b"),
		Inline::Break,
		text("c")
	]);
}

#[test]
fn breaks_makes_every_line_ending_a_hard_break() {
	let opts = Options { breaks: true, ..Options::default() };
	let doc = parse("a \nb  \n*c\nd*\n\ne", &opts);
	match &doc.blocks[..] {
		[Block::Paragraph(p), Block::Paragraph(e)] => {
			assert_eq!(p, &[
				text("a"),
				Inline::Break,
				text("b"),
				Inline::Break,
				Inline::Em(vec![text("c"), Inline::Break, text("d")]),
			]);
			assert_eq!(e, &[text("e")], "a blank line still ends the paragraph");
		},
		other => panic!("{other:?}"),
	}
}

#[test]
fn math_off_reads_its_delimiters_as_text() {
	let opts = Options { math: Math::Off, ..Options::default() };
	let shell = "($HOME), a != b; R=$HOME is shared";
	assert!(
		inlines(shell)
			.iter()
			.any(|n| matches!(n, Inline::Math { .. })),
		"math by default"
	);
	let [Block::Paragraph(p)] = &parse(shell, &opts).blocks[..] else {
		panic!("one paragraph")
	};
	assert_eq!(flat(p), shell);
	let [Block::Paragraph(p)] = &parse(r"\(x\) $$y$$", &opts).blocks[..] else {
		panic!("one paragraph")
	};
	assert_eq!(flat(p), "(x) $$y$$", "an escaped paren, then dollars");
	for block in ["$$\nz\n$$", "\\[\nz\n\\]", "\\begin{align}\nz\n\\end{align}"] {
		assert!(
			matches!(&parse(block, &opts).blocks[..], [Block::Paragraph(_)]),
			"{block:?} is a paragraph"
		);
	}
	let table = "| a | b |\n| - | - |\n| $|x|$ |";
	let [Block::Table { rows, .. }] = &parse(table, &opts).blocks[..] else {
		panic!("one table")
	};
	assert_eq!(rows[0][..], [Cell::Inline(vec![text("$")]), Cell::Inline(vec![text("x")])]);
}

#[test]
fn strict_math_reads_shell_as_text_and_tex_apart_from_words_as_math() {
	let opts = Options { math: Math::Strict, ..Options::default() };
	let strict = |src: &str| match &parse(src, &opts).blocks[..] {
		[Block::Paragraph(p)] => flat(p),
		other => panic!("{other:?}"),
	};
	for shell in [
		"($HOME), so a != b; R=$HOME is shared",
		"PATH=$HOME/bin:$PATH",
		"echo \"$A$B\" > ${A}${B}.log",
		"cd $(dirname $0)/$(basename $1)",
		"grep ^a$|^b$ and kill $$ || echo $$",
		"costs $5 and $10",
	] {
		assert_eq!(strict(shell), shell);
	}
	assert_eq!(
		strict(r"let $x$ and ($\sum_i x_i$), the $k$-th of $n$."),
		r"let <math false>x</math> and (<math false>\sum_i x_i</math>), the <math false>k</math>-th of <math false>n</math>."
	);
	assert_eq!(
		strict(r"$\{a\}$ then ${n \choose k}$"),
		r"<math false>\{a\}</math> then <math false>{n \choose k}</math>"
	);
	assert!(
		matches!(&parse("$$ E = mc^2 $$", &opts).blocks[..], [Block::Math { tex }] if tex == " E = mc^2 "),
		"a padded span filling its paragraph"
	);
	assert_eq!(strict("so\n$$ x = y $$\nhere"), "so\n<math true> x = y </math>\nhere");
	assert_eq!(strict("so $$ x $$ here, $$y$$"), "so $$ x $$ here, <math true>y</math>");
}

#[test]
fn double_math_reads_only_closed_double_dollars() {
	let opts = Options { math: Math::Double, ..Options::default() };
	let para = |src: &str| match &parse(src, &opts).blocks[..] {
		[Block::Paragraph(p)] => flat(p),
		other => panic!("{other:?}"),
	};
	assert_eq!(
		para("and fix $$O(n^2)$$ if relevant"),
		"and fix <math true>O(n^2)</math> if relevant"
	);
	assert_eq!(para("echo $foo$$O(n^2)$$"), "echo $foo<math true>O(n^2)</math>");
	for plain in [
		"and fix $O(n^2)$ if relevant",
		"unclosed $$O(n^2)",
		"half closed $$O(n^2)$",
		"escaped \\$$O(n^2)$$",
		"`$$O(n^2)$$`",
	] {
		assert!(!para(plain).contains("<math"), "{plain:?} must stay plain text under Math::Double");
	}
	assert!(
		matches!(&parse("$$\nx^2\n$$", &opts).blocks[..], [Block::Math { tex }] if tex == "x^2")
	);
	for block in ["$$\nx^2", "\\[\nz\n\\]", "\\begin{align}\nz\n\\end{align}"] {
		assert!(
			matches!(&parse(block, &opts).blocks[..], [Block::Paragraph(_)]),
			"{block:?} must stay paragraph under Math::Double"
		);
	}
}

#[test]
fn heading_ids_slug_the_plain_text() {
	match &blocks("## Rate *limiting* for `POST /login` <b>x</b> — ok ##")[..] {
		[Block::Heading { id, .. }] => assert_eq!(id, "rate-limiting-for-post-login-x-ok"),
		other => panic!("{other:?}"),
	}
}

#[test]
fn plain_text_borrows_from_the_source() {
	let borrowed = |nodes: &[Inline<'_>]| {
		nodes.iter().all(|n| match n {
			Inline::Text(t) | Inline::Code { text: t, .. } => matches!(t, Cow::Borrowed(_)),
			_ => true,
		})
	};
	let src = "Line one `code`\r\nline two \\* x\n\n> quoted line\n> and **another**\n\n| a | `b` \
	           |\n|---|---|\n| c | d |";
	for block in blocks(src) {
		match block {
			Block::Paragraph(c) => assert!(borrowed(&c), "{c:?}"),
			Block::Quote(inner) => match &inner[..] {
				[Block::Paragraph(c)] => {
					assert!(borrowed(c), "{c:?}");
					assert!(
						matches!(&c[..], [_, Inline::SoftBreak, _, Inline::Strong(s)] if borrowed(s))
					);
				},
				other => panic!("{other:?}"),
			},
			Block::Table { head, rows, .. } => {
				assert!(head.iter().all(|c| borrowed(c)));
				assert!(
					rows
						.iter()
						.flatten()
						.all(|c| matches!(c, Cell::Inline(c) if borrowed(c)))
				);
			},
			other => panic!("{other:?}"),
		}
	}
	match &blocks("```ts\nlet a;\nlet b;\n```\n\n$$\nx\n\ny\n$$")[..] {
		[
			Block::Code { text: Cow::Borrowed(code), lang: "ts", closed: true },
			Block::Math { tex: Cow::Borrowed(tex) },
		] => {
			assert_eq!(*code, "let a;\nlet b;");
			assert_eq!(*tex, "x\n\ny");
		},
		other => panic!("{other:?}"),
	}
}
