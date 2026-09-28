//! HTML serialisation that reproduces the prototype's `renderMarkdown` output
//! byte-for-byte (for the differential oracle; the app renders the typed tree
//! natively).

use std::fmt::Write as _;

use crate::{Align, Block, Cell, Document, Inline, ListItem, TokenClass, mermaid_kind};

/// The prototype's `IC.info` icon body.
const ICON_INFO: &str = r#"<circle cx="8" cy="8" r="6.25"/><path d="M8 7.25v3.75M8 4.9v.1"/>"#;
/// The prototype's `IC.warn` icon body.
const ICON_WARN: &str = r#"<path d="M8 2.25 14.25 13H1.75z"/><path d="M8 6.5v3M8 11.25v.1"/>"#;
/// The prototype's `IC.check` icon body.
const ICON_CHECK: &str = r#"<path d="m3.5 8.5 3 3 6-7"/>"#;
/// The prototype's `IC.diagram` icon body.
const ICON_DIAGRAM: &str = r#"<rect x="1.75" y="2" width="5.5" height="3.75" rx="1"/><rect x="8.75" y="10.25" width="5.5" height="3.75" rx="1"/><path d="M4.5 5.75V12.1h4.25"/>"#;
/// The prototype's `IC.open` icon body.
const ICON_OPEN: &str = r#"<path d="M6 3.25h6.75V10M12.5 3.5l-9 9"/>"#;

/// Render `doc` exactly as the prototype's `renderMarkdown(src, opt).html`.
pub fn to_html(doc: &Document) -> String {
	let mut out = String::new();
	blocks(&mut out, &doc.blocks);
	out
}

/// Blocks joined with `\n`.
fn blocks(out: &mut String, list: &[Block]) {
	for (i, b) in list.iter().enumerate() {
		if i > 0 {
			out.push('\n');
		}
		block(out, b);
	}
}

/// The prototype's `icon(name, cls)`.
fn icon(out: &mut String, body: &str, class: &str) {
	let _ =
		write!(out, r#"<svg class="{class}" viewBox="0 0 16 16" aria-hidden="true">{body}</svg>"#);
}

/// One block.
fn block(out: &mut String, b: &Block) {
	match b {
		Block::Heading { level, id, content } => {
			let _ = write!(out, r#"<h{level} id="h-{id}">"#);
			inlines(out, content);
			let _ = write!(out, "</h{level}>");
		},
		Block::Paragraph(content) => {
			out.push_str("<p>");
			inlines(out, content);
			out.push_str("</p>");
		},
		Block::List { ordered, tasks, items } => list(out, *ordered, *tasks, items),
		Block::Callout { kind, blocks: body } => {
			let _ = write!(out, r#"<div class="callout {}">"#, kind.class());
			let svg = if kind.icon() == "warn" {
				ICON_WARN
			} else {
				ICON_INFO
			};
			icon(out, svg, "ico co-ic");
			out.push_str(r#"<div class="co-body">"#);
			blocks(out, body);
			out.push_str("</div></div>");
		},
		Block::Quote(body) => {
			out.push_str("<blockquote>");
			blocks(out, body);
			out.push_str("</blockquote>");
		},
		Block::Table { align, head, rows } => {
			out.push_str(r#"<div class="tbl"><table><thead><tr>"#);
			for (k, c) in head.iter().enumerate() {
				cell_open(out, "th", align.get(k).copied());
				inlines(out, c);
				out.push_str("</th>");
			}
			out.push_str("</tr></thead><tbody>");
			for row in rows {
				out.push_str("<tr>");
				for (k, c) in row.iter().enumerate() {
					cell_open(out, "td", align.get(k).copied());
					match c {
						Cell::Inline(content) => inlines(out, content),
						Cell::Severity { level, text } => {
							let _ = write!(out, r#"<span class="sev {}"><i></i>"#, level.class());
							esc(out, text);
							out.push_str("</span>");
						},
					}
					out.push_str("</td>");
				}
				out.push_str("</tr>");
			}
			out.push_str("</tbody></table></div>");
		},
		Block::Code { lang, tokens } => {
			out.push_str(r#"<div class="code"><div class="code-head"><span>"#);
			esc(out, if lang.is_empty() { "text" } else { lang });
			out.push_str(
				r#"</span><button class="btn sm quiet code-copy">Copy</button></div><pre><code>"#,
			);
			code_tokens(out, tokens);
			out.push_str("</code></pre></div>");
		},
		Block::Mermaid { index, source } => {
			let _ = write!(out, r#"<figure class="mfig" data-m="{index}"><div class="mfig-head">"#);
			icon(out, ICON_DIAGRAM, "ico");
			out.push_str("<span>mermaid · ");
			esc(out, mermaid_kind(source));
			out.push_str(
				r#"</span><span class="grow"></span><button class="btn sm quiet mfig-open">"#,
			);
			icon(out, ICON_OPEN, "ico");
			out.push_str(r#"Open</button></div><div class="mfig-body mmd"></div></figure>"#);
		},
		Block::Rule => out.push_str("<hr>"),
	}
}

/// `<th>` / `<td>` with the column's alignment style.
fn cell_open(out: &mut String, tag: &str, align: Option<Align>) {
	match align {
		Some(Align::Center) => {
			let _ = write!(out, r#"<{tag} style="text-align:center">"#);
		},
		Some(Align::Right) => {
			let _ = write!(out, r#"<{tag} style="text-align:right">"#);
		},
		Some(Align::Left) | None => {
			let _ = write!(out, "<{tag}>");
		},
	}
}

/// The prototype's `renderList` output for one list.
fn list(out: &mut String, ordered: bool, tasks: bool, items: &[ListItem]) {
	let tag = if ordered { "ol" } else { "ul" };
	let _ = write!(out, "<{tag}{}>", if tasks { r#" class="tasks""# } else { "" });
	for item in items {
		match item.task {
			Some(true) => {
				out.push_str(r#"<li class="task done"><span class="cb on">"#);
				icon(out, ICON_CHECK, "ico");
				out.push_str("</span>");
			},
			Some(false) => out.push_str(r#"<li class="task"><span class="cb"></span>"#),
			None => out.push_str("<li>"),
		}
		out.push_str(r#"<span class="li-t">"#);
		inlines(out, &item.content);
		for child in &item.children {
			block(out, child);
		}
		out.push_str("</span></li>");
	}
	let _ = write!(out, "</{tag}>");
}

/// Highlighted code, as the prototype's `hl()` output.
fn code_tokens(out: &mut String, tokens: &[(TokenClass, String)]) {
	for (class, text) in tokens {
		match class.css_class() {
			Some(cls) => {
				let _ = write!(out, r#"<span class="{cls}">"#);
				esc(out, text);
				out.push_str("</span>");
			},
			None => esc(out, text),
		}
	}
}

/// Inline nodes.
fn inlines(out: &mut String, nodes: &[Inline]) {
	for n in nodes {
		match n {
			Inline::Text(t) => esc(out, t),
			Inline::Code { text, path: Some(path) } => {
				out.push_str(r#"<code class="ref" data-go=""#);
				esc(out, path);
				out.push_str(r#"">"#);
				esc(out, text);
				out.push_str("</code>");
			},
			Inline::Code { text, path: None } => {
				out.push_str("<code>");
				esc(out, text);
				out.push_str("</code>");
			},
			Inline::Link { text, href, internal: true } => {
				out.push_str(r#"<span class="ilink" data-go=""#);
				esc(out, href);
				out.push_str(r#"">"#);
				inlines(out, text);
				out.push_str("</span>");
			},
			Inline::Link { text, href, internal: false } => {
				out.push_str(r#"<a href=""#);
				esc(out, href);
				out.push_str(r#"" target="_blank" rel="noreferrer">"#);
				inlines(out, text);
				out.push_str("</a>");
			},
			Inline::Strong(c) => wrap(out, "strong", c),
			Inline::Em(c) => wrap(out, "em", c),
			Inline::Del(c) => wrap(out, "del", c),
		}
	}
}

/// `<tag>children</tag>`.
fn wrap(out: &mut String, tag: &str, children: &[Inline]) {
	let _ = write!(out, "<{tag}>");
	inlines(out, children);
	let _ = write!(out, "</{tag}>");
}

/// The prototype's `esc()`.
fn esc(out: &mut String, s: &str) {
	for c in s.chars() {
		match c {
			'&' => out.push_str("&amp;"),
			'<' => out.push_str("&lt;"),
			'>' => out.push_str("&gt;"),
			'"' => out.push_str("&quot;"),
			'\'' => out.push_str("&#39;"),
			_ => out.push(c),
		}
	}
}
