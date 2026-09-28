//! `MarkdownView` builds the same DOM as the page's `renderMarkdown` HTML: for
//! every oracle fixture (`crates/markdown/tests/fixtures`), the mounted `.md`
//! subtree equals the fixture's `html` parsed as a tree (tags, class sets,
//! attributes, inline styles, text), ignoring the `\n` text between blocks,
//! icon SVG internals, the diagram content of `.mmd` hosts (the page fills
//! those asynchronously) and accessibility attributes (`role`, `aria-*`: kit's
//! own semantics on top of the page's markup).

use std::{fmt::Write as _, fs, path::PathBuf};

use serde_json::Value;
use stencil_kit::MarkdownView;
use stencil_ui::{Component, HasUi, NodeId, NodeKind, Ui, css};

/// Minimal app hosting the view.
struct App {
	/// The UI under test.
	ui: Ui<Self>,
}

impl HasUi for App {
	fn ui(&mut self) -> &mut Ui<Self> {
		&mut self.ui
	}
}

/// A normalized DOM node.
#[derive(Debug, PartialEq)]
enum N {
	/// Element: tag, sorted classes, sorted other attributes, inline style
	/// declarations (debug-printed), children.
	El {
		tag:      String,
		classes:  Vec<String>,
		attrs:    Vec<(String, String)>,
		style:    String,
		children: Vec<Self>,
	},
	/// Text.
	Text(String),
}

impl N {
	/// Builds an element, applying the comparison rules: `role` / `aria-*`
	/// attributes go, `svg` keeps only its classes, `.mmd` hosts lose their
	/// content, adjacent texts merge, and whitespace-only texts containing a
	/// newline outside `pre` go.
	fn element(
		tag: String,
		mut classes: Vec<String>,
		mut attrs: Vec<(String, String)>,
		style: String,
		children: Vec<Self>,
		in_pre: bool,
	) -> Self {
		classes.sort();
		attrs.retain(|(name, _)| name != "role" && !name.starts_with("aria-"));
		attrs.sort();
		let opaque = tag == "svg" || classes.iter().any(|c| c == "mmd");
		if opaque {
			// `.failed` is the page's post-render state of a rejected diagram.
			classes.retain(|c| c != "failed");
		}
		if tag == "svg" {
			attrs.clear();
		}
		let mut merged: Vec<Self> = Vec::new();
		if !opaque {
			for child in children {
				match (merged.last_mut(), child) {
					(Some(Self::Text(prev)), Self::Text(t)) => prev.push_str(&t),
					(_, child) => merged.push(child),
				}
			}
			merged.retain(|c| match c {
				Self::Text(t) => {
					!t.is_empty()
						&& (in_pre || tag == "pre" || !(t.contains('\n') && t.trim().is_empty()))
				},
				Self::El { .. } => true,
			});
		}
		Self::El { tag, classes, attrs, style, children: merged }
	}

	/// Indented dump for failure messages.
	fn dump(&self, out: &mut String, depth: usize) {
		let pad = "  ".repeat(depth);
		match self {
			Self::Text(t) => {
				let _ = writeln!(out, "{pad}{t:?}");
			},
			Self::El { tag, classes, attrs, style, children } => {
				let _ = writeln!(out, "{pad}<{tag} class={classes:?} attrs={attrs:?} style={style}>");
				for c in children {
					c.dump(out, depth + 1);
				}
			},
		}
	}
}

/// Debug text of an inline style's declarations.
fn style_of(css_text: &str) -> String {
	if css_text.is_empty() {
		return String::new();
	}
	let (decls, errors) = css::parse_inline(css_text);
	assert!(errors.is_empty(), "bad inline style {css_text:?}");
	format!("{decls:?}")
}

/// Decodes the page's `esc()` entities.
fn unescape(s: &str) -> String {
	s.replace("&lt;", "<")
		.replace("&gt;", ">")
		.replace("&quot;", "\"")
		.replace("&#39;", "'")
		.replace("&amp;", "&")
}

/// Parses the renderer's (well-formed) HTML into normalized nodes.
fn parse_html(html: &str) -> Vec<N> {
	/// An open element on the parse stack.
	struct Open {
		tag:      String,
		classes:  Vec<String>,
		attrs:    Vec<(String, String)>,
		style:    String,
		children: Vec<N>,
	}
	let mut stack = vec![Open {
		tag:      "div".into(),
		classes:  vec![],
		attrs:    vec![],
		style:    String::new(),
		children: vec![],
	}];
	let in_pre = |stack: &[Open]| stack.iter().any(|o| o.tag == "pre");
	let mut rest = html;
	while !rest.is_empty() {
		if let Some(after) = rest.strip_prefix("</") {
			let end = after.find('>').expect("closing tag end");
			let open = stack.pop().expect("balanced tags");
			assert_eq!(open.tag, &after[..end], "mismatched close in {html}");
			let pre = in_pre(&stack);
			let node = N::element(open.tag, open.classes, open.attrs, open.style, open.children, pre);
			stack.last_mut().expect("parent").children.push(node);
			rest = &after[end + 1..];
		} else if let Some(after) = rest.strip_prefix('<') {
			let end = after.find('>').expect("tag end");
			let mut inner = &after[..end];
			rest = &after[end + 1..];
			let self_closing = inner.ends_with('/');
			if self_closing {
				inner = &inner[..inner.len() - 1];
			}
			let name_end = inner.find([' ', '/']).unwrap_or(inner.len());
			let tag = inner[..name_end].to_owned();
			let mut a = inner[name_end..].trim_start();
			let mut open =
				Open { tag, classes: vec![], attrs: vec![], style: String::new(), children: vec![] };
			while !a.is_empty() {
				let eq = a.find('=').expect("attribute value");
				let name = a[..eq].trim().to_owned();
				let v = &a[eq + 2..];
				let close = v.find('"').expect("attribute end");
				let value = unescape(&v[..close]);
				a = v[close + 1..].trim_start();
				match name.as_str() {
					"class" => {
						open.classes = value.split_ascii_whitespace().map(str::to_owned).collect();
					},
					"style" => open.style = style_of(&value),
					_ => open.attrs.push((name, value)),
				}
			}
			if self_closing || open.tag == "hr" {
				let pre = in_pre(&stack);
				let node = N::element(open.tag, open.classes, open.attrs, open.style, vec![], pre);
				stack.last_mut().expect("parent").children.push(node);
			} else {
				stack.push(open);
			}
		} else {
			let end = rest.find('<').unwrap_or(rest.len());
			stack
				.last_mut()
				.expect("parent")
				.children
				.push(N::Text(unescape(&rest[..end])));
			rest = &rest[end..];
		}
	}
	assert_eq!(stack.len(), 1, "unclosed tags in {html}");
	let root = stack.pop().expect("root");
	match N::element(root.tag, vec![], vec![], String::new(), root.children, false) {
		N::El { children, .. } => children,
		N::Text(_) => unreachable!(),
	}
}

/// Normalizes the mounted subtree under `id`.
fn from_dom(ui: &Ui<App>, id: NodeId, in_pre: bool) -> N {
	let node = ui.node(id);
	match &node.kind {
		NodeKind::Text(t) => N::Text(t.clone()),
		NodeKind::Element(tag) => {
			let name = tag.name().to_owned();
			let pre = in_pre || name == "pre";
			let children = ui
				.children(id)
				.iter()
				.filter(|&&c| ui.node(c).pseudo.is_none())
				.map(|&c| from_dom(ui, c, pre))
				.collect();
			let classes = node.classes.iter().map(|c| c.text().to_string()).collect();
			let attrs = node
				.attrs
				.iter()
				.filter_map(|(k, v)| v.text().map(|v| (k.text().to_string(), v.into_owned())))
				.collect();
			let style = if node.inline_style.is_empty() {
				String::new()
			} else {
				format!("{:?}", node.inline_style)
			};
			N::element(name, classes, attrs, style, children, in_pre)
		},
	}
}

#[test]
fn markdown_dom_matches_page_html() {
	let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../markdown/tests/fixtures");
	let mut paths: Vec<PathBuf> = fs::read_dir(&dir)
		.expect("markdown fixtures")
		.map(|e| e.expect("dir entry").path())
		.filter(|p| p.extension().is_some_and(|e| e == "json") && !p.ends_with("highlight.json"))
		.collect();
	paths.sort();
	assert!(paths.len() > 50, "fixtures found: {}", paths.len());

	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui);
	let body = app.ui.body();
	let mut failures = String::new();
	for path in &paths {
		let name = path
			.file_stem()
			.and_then(|s| s.to_str())
			.unwrap_or_default();
		let fx: Value = serde_json::from_str(&fs::read_to_string(path).expect("read fixture"))
			.expect("fixture JSON");
		let src = fx["src"].as_str().expect("src");
		let skip = fx["skipTitle"].as_bool().unwrap_or(false);
		let want = parse_html(fx["html"].as_str().expect("html"));

		let view = MarkdownView::default().source(src).skip_title(skip);
		let handle = Component::mount(view, &mut app.ui, body);
		let got = match from_dom(&app.ui, handle.root, false) {
			N::El { tag, classes, children, .. } => {
				assert_eq!((tag.as_str(), classes.as_slice()), ("div", ["md".to_owned()].as_slice()));
				children
			},
			N::Text(_) => unreachable!(),
		};
		if got != want {
			let (mut g, mut w) = (String::new(), String::new());
			for n in &got {
				n.dump(&mut g, 1);
			}
			for n in &want {
				n.dump(&mut w, 1);
			}
			let at = g.lines().zip(w.lines()).take_while(|(a, b)| a == b).count();
			let ctx = |s: &str| {
				s.lines()
					.skip(at.saturating_sub(3))
					.take(8)
					.collect::<Vec<_>>()
					.join("\n")
			};
			let _ = writeln!(
				failures,
				"{name}: DOM differs at line {at}\n--- ours\n{}\n--- page\n{}",
				ctx(&g),
				ctx(&w)
			);
		}
		app.ui.remove(handle.root);
	}
	assert!(failures.is_empty(), "{failures}");
}
