//! `MarkdownView` builds the same DOM as the page's `renderMarkdown` HTML: for
//! every oracle fixture (`crates/markdown/tests/fixtures`), the mounted `.md`
//! subtree equals the fixture's `html` parsed as a tree (tags, class sets,
//! attributes, inline styles, text), ignoring the `\n` text between blocks,
//! icon SVG internals, the diagram content of `.mmd` hosts (the page fills
//! those asynchronously), their `.mfig-zoom` mark (kit's drawing that opens on
//! a click), accessibility attributes (`role`, `aria-*`: kit's own semantics
//! on top of the page's markup), a heading's GitHub anchor (`data-anchor`,
//! which `#fragment` links find it by) and the lazy-layout hints kit puts on
//! top-level blocks (`content-visibility`, `contain-intrinsic-height`). Code
//! blocks (`pre > code`)
//! compare by text only: kit wraps each line in a `span` that its background
//! highlighter fills with `tk-*` runs, while the fixtures record the page's
//! blocks as plain code.
//!
//! The constructs the page does not render (math, swatches, images, …) are
//! checked against their documented kit markup.

use std::{
	cell::{Cell, RefCell},
	fmt::Write as _,
	fs,
	path::PathBuf,
	rc::Rc,
};

use serde_json::Value;
use stencil_markdown_view::MarkdownView;
use stencil_ui::{
	Component, HasUi, InlineStyle, InputEvent, Modifiers, NodeId, NodeKind, Pointer, PointerButton,
	ScrollBlock, Ui, css, input::selection_text,
};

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
	/// content and `.mfig-zoom`, a `code` in a `pre` keeps only its text,
	/// adjacent texts merge, and whitespace-only texts containing a newline
	/// outside `pre` go.
	fn element(
		tag: String,
		mut classes: Vec<String>,
		mut attrs: Vec<(String, String)>,
		style: String,
		children: Vec<Self>,
		in_pre: bool,
	) -> Self {
		classes.sort();
		attrs
			.retain(|(name, _)| name != "role" && !name.starts_with("aria-") && name != "data-anchor");
		attrs.sort();
		let opaque = tag == "svg" || classes.iter().any(|c| c == "mmd");
		if opaque {
			// `.failed` is the page's post-render state of a rejected diagram;
			// `.mfig-zoom` marks kit's drawing that opens on a click, `.turns`
			// a flowchart kit lays out the other way when that fits better.
			classes.retain(|c| c != "failed" && c != "mfig-zoom" && c != "turns");
		}
		if tag == "svg" {
			attrs.clear();
		}
		if tag == "code" && in_pre {
			let mut text = String::new();
			for child in &children {
				child.push_text(&mut text);
			}
			return Self::El { tag, classes, attrs, style, children: vec![Self::Text(text)] };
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

	/// Appends the node's text content to `out`.
	fn push_text(&self, out: &mut String) {
		match self {
			Self::Text(t) => out.push_str(t),
			Self::El { children, .. } => {
				for c in children {
					c.push_text(out);
				}
			},
		}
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
	let mut errors = Vec::new();
	let decls = css::parse_inline(css_text, Some(&mut errors));
	assert!(errors.is_empty(), "bad inline style {css_text:?}");
	format!("{:?}", InlineStyle::from(decls))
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
			// A link's tooltip names its target, which the page leaves to the
			// browser's status bar: the page's `title` is the author's alone.
			let target = node
				.attrs
				.iter()
				.find(|(k, _)| matches!(&*k.text(), "href" | "data-go"))
				.and_then(|(_, v)| v.text().map(std::borrow::Cow::into_owned));
			let attrs = node
				.attrs
				.iter()
				.filter_map(|(k, v)| {
					let (k, mut v) = (k.text().to_string(), v.text()?.into_owned());
					if let Some(target) = target.as_deref().filter(|_| k == "title") {
						if v == target {
							return None;
						}
						v = v
							.strip_suffix(&format!("\n{target}"))
							.unwrap_or(&v)
							.to_owned();
					}
					Some((k, v))
				})
				.collect();
			let style = node.inline.as_deref().map_or_default(|i| {
				let decls: Vec<_> = i
					.declarations()
					.into_iter()
					.filter(|d| {
						!matches!(
							d.property,
							css::Property::ContentVisibility | css::Property::ContainIntrinsicHeight
						)
					})
					.collect();
				if decls.is_empty() {
					String::new()
				} else {
					format!("{:?}", InlineStyle::from(decls))
				}
			});
			N::element(name, classes, attrs, style, children, in_pre)
		},
	}
}

#[test]
fn markdown_dom_matches_page_html() {
	let dir = PathBuf::from("../markdown/tests/fixtures");
	let mut paths: Vec<PathBuf> = fs::read_dir(&dir)
		.expect("markdown fixtures")
		.map(|e| e.expect("dir entry").path())
		.filter(|p| p.extension().is_some_and(|e| e == "json"))
		.collect();
	paths.sort();
	assert!(paths.len() > 50, "fixtures found: {}", paths.len());

	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui, &[&stencil_theme_geist::GEIST]);
	stencil_kit::add_sheets(&mut app.ui, stencil_markdown_view::SHEETS);
	<stencil_markdown_view::Markdown as stencil_ui::Plugin>::register();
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

		// The page hydrates every figure's Open button.
		let view = MarkdownView::default()
			.source(src)
			.skip_title(skip)
			.on_open(|_: &mut App, _, _, _| {});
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

/// Elements under `id` (depth first) with `class`.
fn with_class(ui: &Ui<App>, id: NodeId, class: &str) -> Vec<NodeId> {
	let mut out = Vec::new();
	if ui.has_class(id, class) {
		out.push(id);
	}
	for &c in ui.children(id) {
		out.extend(with_class(ui, c, class));
	}
	out
}

/// The element children of `id` as `(tag, id)` (pseudo-elements skipped).
fn elements(ui: &Ui<App>, id: NodeId) -> Vec<(&'static str, NodeId)> {
	ui.children(id)
		.iter()
		.filter(|&&c| ui.node(c).pseudo.is_none())
		.filter_map(|&c| match ui.node(c).kind {
			NodeKind::Element(tag) => Some((tag.name(), c)),
			NodeKind::Text(_) => None,
		})
		.collect()
}

/// An attribute's text.
fn attr(ui: &Ui<App>, id: NodeId, name: &str) -> Option<String> {
	ui.attr(id, name)
		.and_then(|v| v.text())
		.map(|v| v.into_owned())
}

/// Mounts `src` in a laid-out 800px viewport; returns the app and the `.md`.
fn mount(src: &str) -> (App, NodeId) {
	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui, &[&stencil_theme_geist::GEIST]);
	stencil_kit::add_sheets(&mut app.ui, stencil_markdown_view::SHEETS);
	<stencil_markdown_view::Markdown as stencil_ui::Plugin>::register();
	<stencil_markdown_view::Markdown as stencil_ui::Plugin>::install(&mut app.ui);
	app.ui.set_viewport(800.0, 600.0, 1.0);
	let body = app.ui.body();
	let handle = Component::mount(MarkdownView::default().source(src), &mut app.ui, body);
	app.ui.update(0.0);
	(app, handle.root)
}

#[test]
fn math_typesets_to_an_em_sized_svg_or_shows_its_source() {
	let tex = r"\frac{a}{b}+e^{i\pi}";
	let (mut app, md) = mount(&format!("Inline ${tex}$ and broken $\\frac{{1}}$.\n\n$${tex}$$"));
	let ui = &mut app.ui;

	let spans = with_class(ui, md, "math");
	let [inline, broken] = spans[..] else {
		panic!("two math spans: {spans:?}")
	};
	let [("svg", svg)] = elements(ui, inline)[..] else {
		panic!("an svg in span.math")
	};
	let math = stencil_tex::render(tex, stencil_tex::Style::Inline).expect("typesets");
	let view_box: Vec<f32> = attr(ui, svg, "viewBox")
		.expect("viewBox")
		.split(' ')
		.map(|n| n.parse().expect("number"))
		.collect();
	let want = [0.0, -math.height, math.width, math.height + math.depth];
	assert!(
		view_box.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-4),
		"{view_box:?} vs {want:?}"
	);
	// The box keeps the formula's proportions (its size is in em).
	let r = ui.rect(svg);
	let ratio = math.width / (math.height + math.depth);
	assert!((r.w / r.h - ratio).abs() < 0.02, "{}x{} vs ratio {ratio}", r.w, r.h);
	assert_eq!(attr(ui, svg, "aria-label").as_deref(), Some(tex));

	let [("code", err)] = elements(ui, broken)[..] else {
		panic!("a code fallback")
	};
	assert!(ui.has_class(err, "math-err"));
	assert_eq!(ui.text_content(err), r"\frac{1}");
	assert!(attr(ui, err, "title").is_some_and(|t| !t.is_empty()));

	let display = with_class(ui, md, "math-display");
	let [block] = display[..] else {
		panic!("one display block: {display:?}")
	};
	assert!(matches!(elements(ui, block)[..], [("svg", _)]));
}

/// A drag across rendered Markdown copies a table as tab-separated rows and
/// each formula as its delimited TeX, in its line.
#[test]
fn selected_tables_and_formulas_copy_as_text() {
	let (mut app, md) = mount(
		"Area $\\pi r^2$ here.\n\n| a | b |\n|---|---|\n| 1 | $x$ |\n|  | z \
		 |\n\n$$e^{i\\pi}$$\n\nafter",
	);
	let errors = app.ui.add_sheet("select.css", ".md{user-select:text}");
	assert!(errors.is_empty(), "{errors:?}");
	app.ui.update(0.0);
	let blocks = elements(&app.ui, md);
	let (first, last) = (app.ui.rect(blocks[0].1), app.ui.rect(blocks[blocks.len() - 1].1));
	let (pointer, mods) = (Pointer::MOUSE, Modifiers::default());
	let (x, y) = (first.x + 1.0, first.y + first.h / 2.0);
	let button = PointerButton::Primary;
	Ui::handle_input(&mut app, InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
	let (x, y) = (last.x + last.w - 1.0, last.y + last.h / 2.0);
	Ui::handle_input(&mut app, InputEvent::PointerMove { x, y, pointer, mods });
	Ui::handle_input(&mut app, InputEvent::PointerUp { x, y, button, pointer, mods });
	assert_eq!(
		selection_text(app.ui.document()),
		"Area $\\pi r^2$ here.\n\na\tb\n1\t$x$\n\tz\n\n$$e^{i\\pi}$$\n\nafter"
	);
}

#[test]
fn deep_inline_math_pushes_the_next_line_down() {
	let tex = r"\frac{1}{\frac{1}{\frac{1}{\sqrt{x^2+2}}}}";
	let (mut app, md) = mount(&format!("Rewrite ${tex}$ first.  \n**Then** switch."));
	let ui = &mut app.ui;
	let [span] = with_class(ui, md, "math")[..] else {
		panic!("one math span")
	};
	let [("svg", svg)] = elements(ui, span)[..] else {
		panic!("an svg in span.math")
	};
	let [("strong", next)] = elements(ui, elements(ui, md)[0].1)
		.into_iter()
		.filter(|&(tag, _)| tag == "strong")
		.collect::<Vec<_>>()[..]
	else {
		panic!("one strong")
	};
	let (f, n) = (ui.rect(svg), ui.rect(next));
	assert!(n.y >= f.y + f.h - 0.5, "formula bottom {} overlaps next line at {}", f.y + f.h, n.y);
}

#[test]
fn an_empty_item_keeps_a_line_under_before_bullets() {
	// A skin drawing bullets as an absolute `::before` (omp's Console and
	// Spine) has no marker to make room for: the item's own line must.
	let (mut app, md) = mount("- first\n-\n- third");
	let errors = app.ui.add_sheet(
		"bullets.css",
		".md ul{list-style:none}.md li{position:relative}.md \
		 li::before{content:'-';position:absolute;left:0;top:0}",
	);
	assert!(errors.is_empty(), "{errors:?}");
	app.ui.update(0.0);
	let ui = &mut app.ui;
	let [first, empty, third] = with_class(ui, md, "li-t")[..] else {
		panic!("three items")
	};
	let (f, e, t) = (ui.rect(first), ui.rect(empty), ui.rect(third));
	assert_eq!(e.h, f.h, "the empty item is a line tall");
	assert!(t.y >= e.y + e.h, "third at {} under the empty item's line ending {}", t.y, e.y + e.h);
}

/// README HTML draws as GitHub draws it: a centered linked logo, a heading
/// between a lone `<div align="center">` and its `</div>` centered, and a
/// paragraph's inline tags paired around its Markdown.
#[test]
fn readme_html_draws_as_github_draws_it() {
	let src = "<p align=\"center\">\n  <a href=\"https://x.test\"><img src=\"logo.png\" \
	           alt=\"Logo\" width=\"64\"></a>\n</p>\n\n<div align=\"center\">\n\n# \
	           Title\n\n</div>\n\nAfter <b>bold</b> <kbd>K</kbd>";
	let (app, md) = mount(src);
	let ui = &app.ui;
	let blocks = elements(ui, md);
	let tags: Vec<&str> = blocks.iter().map(|&(t, _)| t).collect();
	assert_eq!(tags, ["div", "div", "h1", "div", "p"]);

	let logo = blocks[0].1;
	assert!(ui.has_class(logo, "md-markup"));
	let [("div", centered)] = elements(ui, logo)[..] else {
		panic!("one aligned box");
	};
	assert!(ui.has_class(centered, "md-center"));
	let [("p", p)] = elements(ui, centered)[..] else {
		panic!("one paragraph");
	};
	let [("a", link)] = elements(ui, p)[..] else {
		panic!("one link");
	};
	assert_eq!(attr(ui, link, "href").as_deref(), Some("https://x.test"));
	assert_eq!(with_class(ui, link, "md-img").len(), 1);

	// The lone tags draw nothing; the heading between them is centered.
	assert!(elements(ui, blocks[1].1).is_empty());
	assert!(ui.has_class(blocks[2].1, "md-center"));
	assert_eq!(attr(ui, blocks[2].1, "data-anchor").as_deref(), Some("title"));
	assert!(!ui.has_class(blocks[4].1, "md-center"));

	let inline: Vec<&str> = elements(ui, blocks[4].1).iter().map(|&(t, _)| t).collect();
	assert_eq!(inline, ["strong", "code"]);
}

#[test]
fn extensions_render_their_documented_markup() {
	let src = "\
3. three\n4. four\n\n- loose one\n\n- loose two\n\nColor #1e90ff and `#ff000080`.\n\n![a \
	           logo](https://example.com/logo.png \"The logo\")\n\n**bold  \nbreak**\n\n##### \
	           Fifth\n\n<div><x-raw>raw</x-raw></div>\n\n```Rust\nfn main() {}\n```";
	let (app, md) = mount(src);
	let ui = &app.ui;
	let blocks = elements(ui, md);
	let tags: Vec<&str> = blocks.iter().map(|&(t, _)| t).collect();
	assert_eq!(tags, ["ol", "ul", "p", "p", "p", "h4", "div", "div"]);

	let ol = blocks[0].1;
	assert_eq!(attr(ui, ol, "start").as_deref(), Some("3"));
	// Loose items hold paragraphs; tight items inline text.
	let tight = elements(ui, elements(ui, ol)[0].1)[0].1;
	assert!(elements(ui, tight).is_empty());
	let loose = elements(ui, elements(ui, blocks[1].1)[0].1)[0].1;
	assert!(matches!(elements(ui, loose)[..], [("p", _)]));

	let swatch = with_class(ui, blocks[2].1, "swatch");
	assert_eq!(ui.text_content(swatch[0]), "#1e90ff");
	assert_eq!(with_class(ui, swatch[0], "chip").len(), 1);
	let code = elements(ui, blocks[2].1)
		.iter()
		.find(|&&(t, _)| t == "code")
		.expect("code")
		.1;
	assert!(matches!(elements(ui, code)[..], [("span", chip)] if ui.has_class(chip, "chip")));

	let img = with_class(ui, blocks[3].1, "md-img")[0];
	assert_eq!(ui.text_content(img), "a logo");
	assert_eq!(attr(ui, img, "title").as_deref(), Some("The logo"));

	// A break inside `**…**` splits the strong around a block break.
	let lines: Vec<&str> = elements(ui, blocks[4].1).iter().map(|&(t, _)| t).collect();
	assert_eq!(lines, ["strong", "span", "strong"]);

	assert!(ui.has_class(blocks[5].1, "h5"));
	assert!(ui.has_class(blocks[6].1, "md-html"));
	assert_eq!(ui.text_content(blocks[6].1), "<div><x-raw>raw</x-raw></div>");

	let code = blocks[7].1;
	assert_eq!(
		ui.text_content(with_class(ui, code, "code-head")[0])
			.trim_end_matches("Copy"),
		"rust"
	);
	let [("pre", pre)] = elements(ui, code)[1..] else {
		panic!("pre")
	};
	assert_eq!(ui.text_content(pre), "fn main() {}");
}

#[test]
fn links_are_titled_with_their_target_under_their_own_title() {
	let (app, root) = mount("[a](https://x.dev/a) [b](https://x.dev/b \"Bee\") [c](docs/c.md)");
	let ui = &app.ui;
	let titles: Vec<_> = elements(ui, elements(ui, root)[0].1)
		.into_iter()
		.map(|(_, n)| attr(ui, n, "title"))
		.collect();
	assert_eq!(titles, [
		Some("https://x.dev/a".to_owned()),
		Some("Bee\nhttps://x.dev/b".to_owned()),
		Some("docs/c.md".to_owned())
	]);
}

#[test]
fn figures_open_only_when_handled_and_wait_for_their_closing_fence() {
	let src = "```mermaid\ngraph LR\nA-->B\n```\n\n```mermaid\ngraph LR\nC-->";
	let (app, md) = mount(src);
	assert_eq!(with_class(&app.ui, md, "mfig").len(), 2);
	assert!(with_class(&app.ui, md, "mfig-open").is_empty(), "no handler, no Open button");

	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui, &[&stencil_theme_geist::GEIST]);
	stencil_kit::add_sheets(&mut app.ui, stencil_markdown_view::SHEETS);
	<stencil_markdown_view::Markdown as stencil_ui::Plugin>::register();
	let body = app.ui.body();
	let view = MarkdownView::default().source(src).streaming(true);
	let mut handle = Component::mount(view, &mut app.ui, body);
	let ui = &app.ui;
	assert_eq!(with_class(ui, handle.root, "mfig").len(), 1, "the closed fence is a figure");
	let [code] = with_class(ui, handle.root, "code")[..] else {
		panic!("the open fence is one code block")
	};
	assert_eq!(
		ui.text_content(with_class(ui, code, "code-head")[0])
			.trim_end_matches("Copy"),
		"mermaid"
	);
	assert!(handle.holds_diagram());

	handle.set_streaming(false);
	handle.set_source(&mut app.ui, src);
	assert_eq!(with_class(&app.ui, handle.root, "mfig").len(), 2, "streaming over: a figure");
	assert!(!handle.holds_diagram());
}

#[test]
fn math_and_tikz_fences_draw_and_other_latex_stays_code() {
	let src = r"```math
a^2+b^2
```

```latex
d(x,x) = 0 \\
d(x,y) = d(y,x)
```

```latex
\documentclass{article}
\section{Intro}
```

```tikz
\draw[->] (0,0) -- (1,1) node[right] {$x$};
```

```tikz
\begin{axis}\addplot {x};\end{axis}
```";
	let (app, md) = mount(src);
	let ui = &app.ui;
	assert_eq!(
		with_class(ui, md, "math-display").len(),
		2,
		"the math fence and the LaTeX one of math"
	);
	let heads: Vec<String> = with_class(ui, md, "code")
		.into_iter()
		.map(|code| {
			ui.text_content(with_class(ui, code, "code-head")[0])
				.trim_end_matches("Copy")
				.to_owned()
		})
		.collect();
	assert_eq!(heads, ["latex", "tikz"], "document LaTeX and an axis picture stay code");
	let [fig] = with_class(ui, md, "sfig")[..] else {
		panic!("one TikZ figure")
	};
	assert_eq!(ui.text_content(with_class(ui, fig, "mfig-head")[0]), "tikz");
	let body = with_class(ui, fig, "sfig-body")[0];
	assert!(elements(ui, body).iter().any(|&(tag, _)| tag == "svg"), "the picture is drawn");

	// A fence still arriving is its code until it closes.
	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui, &[&stencil_theme_geist::GEIST]);
	stencil_kit::add_sheets(&mut app.ui, stencil_markdown_view::SHEETS);
	<stencil_markdown_view::Markdown as stencil_ui::Plugin>::register();
	let body = app.ui.body();
	let open = "```tikz\n\\draw (0,0) -- (1,1);";
	let view = MarkdownView::default().source(open).streaming(true);
	let mut handle = Component::mount(view, &mut app.ui, body);
	assert!(with_class(&app.ui, handle.root, "sfig").is_empty());
	assert_eq!(with_class(&app.ui, handle.root, "code").len(), 1);
	assert!(handle.holds_diagram());
	handle.set_streaming(false);
	handle.set_source(&mut app.ui, &format!("{open}\n```"));
	assert_eq!(with_class(&app.ui, handle.root, "sfig").len(), 1, "closed: a figure");
}

#[test]
fn svg_fences_draw_as_they_stream_and_show_a_broken_finish_as_code() {
	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui, &[&stencil_theme_geist::GEIST]);
	stencil_kit::add_sheets(&mut app.ui, stencil_markdown_view::SHEETS);
	<stencil_markdown_view::Markdown as stencil_ui::Plugin>::register();
	app.ui.set_viewport(800.0, 600.0, 1.0);
	let body = app.ui.body();
	let drawing = |ui: &Ui<App>, root: NodeId| {
		let [fig] = with_class(ui, root, "sfig")[..] else {
			panic!("one figure")
		};
		let [body] = with_class(ui, fig, "sfig-body")[..] else {
			panic!("one figure body")
		};
		elements(ui, body)
			.into_iter()
			.find_map(|(tag, el)| (tag == "svg").then_some(el))
	};
	let open = "Look:\n\n```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 300 100\"";
	let view = MarkdownView::default().source(open).streaming(true);
	let mut handle = Component::mount(view, &mut app.ui, body);
	assert_eq!(drawing(&app.ui, handle.root), None, "nothing to draw before the root tag ends");

	let partial =
		format!("{open}>\n<rect width=\"30\" height=\"40\" fill=\"var(--accent)\"/>\n<g><ci");
	handle.set_source(&mut app.ui, &partial);
	app.ui.update(0.0);
	let svg = drawing(&app.ui, handle.root).expect("the partial figure draws");
	assert_eq!(
		app.ui.box_size(svg),
		stencil_ui::gfx::Size::new(300.0, 100.0),
		"sized by the root tag, as written"
	);

	// A finished source that does not parse shows as its code.
	handle.set_streaming(false);
	handle.set_source(&mut app.ui, &format!("{partial}\n```"));
	assert!(with_class(&app.ui, handle.root, "sfig").is_empty());
	let [code] = with_class(&app.ui, handle.root, "code")[..] else {
		panic!("the broken figure is one code block")
	};
	assert_eq!(
		app.ui
			.text_content(with_class(&app.ui, code, "code-head")[0])
			.trim_end_matches("Copy"),
		"svg"
	);

	// A wide figure shrinks to the column, keeping its aspect.
	let wide =
		"```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"3000\" height=\"300\"/>\n```";
	handle.set_source(&mut app.ui, wide);
	app.ui.update(0.0);
	let svg = drawing(&app.ui, handle.root).expect("the finished figure draws");
	let stencil_ui::gfx::Size { w, h } = app.ui.box_size(svg);
	assert!(w < 800.0 && (w / h - 10.0).abs() < 0.01, "{w}×{h}");
}

/// Clicks the middle of laid-out element `el`.
fn click(app: &mut App, el: NodeId) {
	let rect = app.ui.rect(el);
	let (x, y) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
	let (button, pointer, mods) = (PointerButton::Primary, Pointer::MOUSE, Modifiers::default());
	Ui::handle_input(app, InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
	Ui::handle_input(app, InputEvent::PointerUp { x, y, button, pointer, mods });
	app.ui.update(0.0);
}

/// GitHub's `<details><summary>…</summary>`, Markdown, `</details>` starts
/// closed, the Markdown between folded with it; its summary opens it and
/// shows that Markdown, and closes it again.
#[test]
fn details_spanning_blocks_fold_them_until_the_summary_opens_it() {
	let src = "<details>\n<summary>Click to expand</summary>\n\nHidden **content** \
	           here.\n\n</details>\n\nAfter.";
	let (mut app, md) = mount(src);
	let blocks = elements(&app.ui, md);
	let tags: Vec<&str> = blocks.iter().map(|&(t, _)| t).collect();
	assert_eq!(tags, ["div", "p", "div", "p"]);
	let (hidden, after) = (blocks[1].1, blocks[3].1);
	let [summary] = with_class(&app.ui, blocks[0].1, "md-summary")[..] else {
		panic!("one summary line");
	};
	assert_eq!(app.ui.text_content(summary), "Click to expand");
	assert!(app.ui.has_class(hidden, "md-shut"), "closed, as GitHub starts it");
	assert!(!app.ui.has_class(after, "md-shut"), "past its </details>");
	click(&mut app, summary);
	assert!(!app.ui.has_class(hidden, "md-shut"), "the summary opens it");
	assert_eq!(attr(&app.ui, summary, "aria-expanded").as_deref(), Some("true"));
	click(&mut app, summary);
	assert!(app.ui.has_class(hidden, "md-shut"), "and closes it");
}

/// A table with two prose columns draws each row as a record: the short
/// columns stay in the grid under their heads, the prose lists under the row
/// by its head, open until the row's first cell folds it. A table with one
/// prose column stays a grid.
/// A tab group shows its first panel; a click on another tab shows that
/// one instead, and the choice holds while the message streams on. A fold
/// starts closed and its summary opens it.
#[test]
fn tabs_switch_on_a_click_and_keep_the_choice_while_streaming() {
	// The group is the stream's last chunk: its closer re-renders it.
	let src = ":::details\nfolded\n:::\n\n:::tabs\n:::tab First\none\n:::\n:::tab\ntwo\n:::\n";
	let mut doc = Document::new();
	setup(&mut doc);
	<stencil_markdown_view::Markdown as stencil_ui::Plugin>::install(&mut doc);
	let body = doc.body();
	doc.update(0.0);
	let shown = |doc: &Document| -> Vec<String> {
		with_class(doc, handle_root(doc), "md-tab-panel")
			.into_iter()
			.filter(|&p| doc.has_class(p, "on"))
			.map(|p| doc.text_content(p))
			.collect()
	};
	let tabs = with_class(&doc, handle.root, "md-tab");
	let labels: Vec<String> = tabs.iter().map(|&t| doc.text_content(t)).collect();
	assert_eq!(labels, ["First", "Tab 2"]);
	assert_eq!(shown(&doc), ["one"]);
	click(&mut doc, tabs[1]);
	assert_eq!(shown(&doc), ["two"]);
	assert_eq!(attr(&doc, tabs[1], "aria-selected").as_deref(), Some("true"));
	handle.append(&mut doc, ":::\n");
	doc.update(0.0);
	assert_eq!(shown(&doc), ["two"], "a re-render keeps the chosen tab");
	let [fold] = with_class(&doc, handle.root, "md-details")[..] else {
		panic!("one fold");
	};
	assert!(!doc.has_class(fold, "open"), "a fold starts closed");
	let [summary] = with_class(&doc, fold, "md-summary")[..] else {
		panic!("one summary line");
	};
	assert_eq!(doc.text_content(summary), "Details");
	click(&mut doc, summary);
	assert!(doc.has_class(fold, "open"), "its summary opens it");
}

/// The `.md` root of the only view mounted in `doc`.
fn handle_root(doc: &Document) -> NodeId {
	with_class(doc, doc.body(), "md")[0]
}

#[test]
fn prose_columns_fold_under_their_row() {
	let long = "word ".repeat(40);
	let src = format!(
		"| Class | Files | Cause | Fix |\n|---|---:|---|---|\n| Real | 2 | {long}| {long}|\n| \
		 Artifact | 1 | short | short |\n\n| Name | Notes |\n|---|---|\n| a | {long}|"
	);
	let (mut app, md) = mount(&src);
	let ui = &app.ui;
	let tables = with_class(ui, md, "tbl");
	let [records, grid] = tables[..] else {
		panic!("two tables");
	};
	let texts = |els: &[(&str, NodeId)]| {
		els.iter()
			.map(|&(_, el)| ui.text_content(el).trim().to_owned())
			.collect::<Vec<_>>()
	};
	let table = elements(ui, records)[0].1;
	let groups = elements(ui, table);
	let head = elements(ui, groups[0].1)[0].1;
	assert_eq!(texts(&elements(ui, head)), ["Class", "Files"]);
	assert_eq!(with_class(ui, table, "md-rec").len(), 2, "a record per row");
	let rows = elements(ui, groups[1].1);
	let [(_, sum), (_, det)] = rows[..] else {
		panic!("a summary row over a details row");
	};
	assert_eq!(texts(&elements(ui, sum)), ["Real", "2"]);
	let list = elements(ui, elements(ui, det)[0].1)[0].1;
	let items = elements(ui, list);
	let labels: Vec<_> = items
		.iter()
		.filter(|&&(tag, _)| tag == "dt")
		.copied()
		.collect();
	assert_eq!(texts(&labels), ["Cause", "Fix"]);
	assert!(ui.node(det).layout().has_box, "open at first");
	let first = elements(ui, sum)[0].1;
	let grid_rows = with_class(ui, grid, "md-rec");
	assert!(grid_rows.is_empty(), "one prose column keeps the grid");

	click(&mut app, first);
	assert!(!app.ui.node(det).layout().has_box, "the first cell folds the details");
	assert_eq!(attr(&app.ui, sum, "aria-expanded").as_deref(), Some("false"));
	click(&mut app, first);
	assert!(app.ui.node(det).layout().has_box, "and opens them again");
}

/// With sources on, a complete figure's Source toggle swaps its drawing for
/// its fence's code and back, its Copy copies that code and a click on its
/// drawing reports the figure; a figure still streaming offers none of them.
#[test]
fn complete_figures_toggle_copy_and_zoom() {
	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui, &[&stencil_theme_geist::GEIST]);
	stencil_kit::add_sheets(&mut app.ui, stencil_markdown_view::SHEETS);
	<stencil_markdown_view::Markdown as stencil_ui::Plugin>::register();
	app.ui.set_viewport(800.0, 600.0, 1.0);
	let body = app.ui.body();
	let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 300 100\">\n<rect \
	           width=\"30\" height=\"40\"/>\n</svg>";
	let open = format!("```svg\n{svg}");
	let copied = Rc::new(RefCell::new(None));
	let zoomed = Rc::new(Cell::new(None));
	let view = MarkdownView::default()
		.source(open.as_str())
		.streaming(true)
		.sources(true)
		.on_copy({
			let copied = Rc::clone(&copied);
			move |_: &mut App, text: &str| *copied.borrow_mut() = Some(text.to_owned())
		})
		.on_zoom({
			let zoomed = Rc::clone(&zoomed);
			move |_: &mut App, fig| zoomed.set(Some(fig))
		});
	let mut handle = Component::mount(view, &mut app.ui, body);
	for class in ["mfig-source", "mfig-copy", "mfig-zoom"] {
		assert!(with_class(&app.ui, handle.root, class).is_empty(), "no {class} while streaming");
	}

	handle.set_streaming(false);
	handle.set_source(&mut app.ui, &format!("{open}\n```"));
	app.ui.update(0.0);
	let [fig] = with_class(&app.ui, handle.root, "sfig")[..] else {
		panic!("one figure")
	};
	let [drawing] = with_class(&app.ui, fig, "sfig-body")[..] else {
		panic!("one drawing")
	};
	let [toggle] = with_class(&app.ui, fig, "mfig-source")[..] else {
		panic!("one Source toggle")
	};
	let [copy] = with_class(&app.ui, fig, "mfig-copy")[..] else {
		panic!("one Copy")
	};
	click(&mut app, copy);
	assert_eq!(copied.borrow().as_deref(), Some(svg), "the fence's code, no closing newline");
	click(&mut app, drawing);
	assert_eq!(zoomed.get(), Some(fig));

	click(&mut app, toggle);
	assert_eq!(attr(&app.ui, toggle, "aria-pressed").as_deref(), Some("true"));
	let [code] = with_class(&app.ui, fig, "mfig-src")[..] else {
		panic!("the source view")
	};
	assert_eq!(app.ui.text_content(code), svg);
	assert!(app.ui.rect(code).h > 0.0 && app.ui.rect(drawing).h == 0.0, "the code stands in");

	click(&mut app, toggle);
	assert_eq!(attr(&app.ui, toggle, "aria-pressed").as_deref(), Some("false"));
	assert!(app.ui.rect(code).h == 0.0 && app.ui.rect(drawing).h > 0.0, "the drawing is back");
}

/// An app with a 600px-tall scroller in an 800×600 viewport, to mount a
/// view in.
fn scrolled_app() -> (App, NodeId) {
	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui, &[&stencil_theme_geist::GEIST]);
	stencil_kit::add_sheets(&mut app.ui, stencil_markdown_view::SHEETS);
	<stencil_markdown_view::Markdown as stencil_ui::Plugin>::register();
	let errors = app
		.ui
		.add_sheet("scroller.css", ".scroller{height:600px;overflow:auto}");
	assert!(errors.is_empty(), "{errors:?}");
	app.ui.set_viewport(800.0, 600.0, 1.0);
	let scroller = app.ui.create(stencil_ui::Tag::Div);
	app.ui.add_class(scroller, "scroller");
	let body = app.ui.body();
	app.ui.append(body, scroller);
	(app, scroller)
}

/// Whether code line `line` (an inline span in a `span.md-lines` group) is
/// laid out: its group is not skipped, so it holds inline layout.
fn laid_out(ui: &Ui<App>, line: NodeId) -> bool {
	ui.parent(line)
		.is_some_and(|group| group_laid_out(ui, group))
}

/// Whether line group `group` lays its lines out (a skipped
/// `content-visibility: auto` box is a leaf without inline layout).
fn group_laid_out(ui: &Ui<App>, group: NodeId) -> bool {
	ui.node(group).layout().inline.is_some()
}

/// The code lines laid out under every line group.
fn laid_out_lines(ui: &Ui<App>) -> usize {
	ui.query_all(".md-lines")
		.expect("group selector")
		.into_iter()
		.filter(|&group| group_laid_out(ui, group))
		.map(|group| {
			ui.children(group)
				.iter()
				.filter(|&&c| matches!(ui.node(c).kind, NodeKind::Element(_)))
				.count()
		})
		.sum()
}

#[test]
fn streaming_code_keeps_its_colors_between_highlight_batches() {
	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui, &[&stencil_theme_geist::GEIST]);
	stencil_kit::add_sheets(&mut app.ui, stencil_markdown_view::SHEETS);
	<stencil_markdown_view::Markdown as stencil_ui::Plugin>::register();
	let body = app.ui.body();
	let mut source = String::from("```ts\nconst first = 1;\nconst second = 2");
	let mut handle =
		Component::mount(MarkdownView::default().source(&source).streaming(true), &mut app.ui, body);
	stencil_highlight::settle();
	app.ui.update(0.0);
	stencil_ui::run_callbacks(&mut app);
	let root = handle.root;
	let keywords = |ui: &Ui<App>| {
		with_class(ui, root, "tk-keyword")
			.into_iter()
			.map(|el| ui.text_content(el))
			.filter(|text| text == "const")
			.collect::<Vec<_>>()
	};
	let before = keywords(&app.ui);
	assert_eq!(before, ["const", "const"]);
	for delta in ["0", ";\n", "const third = 3;", "\n```"] {
		source.push_str(delta);
		handle.set_source(&mut app.ui, &source);
		assert_eq!(
			keywords(&app.ui).get(..before.len()),
			Some(before.as_slice()),
			"visible keywords must not flash back to plain text on {delta:?}"
		);
	}
	stencil_highlight::settle();
	app.ui.update(0.0);
	stencil_ui::run_callbacks(&mut app);
	assert_eq!(keywords(&app.ui), ["const", "const", "const"]);
	let code = with_class(&app.ui, handle.root, "code")[0];
	let pre = elements(&app.ui, code)[1].1;
	assert_eq!(app.ui.text_content(pre), "const first = 1;\nconst second = 20;\nconst third = 3;");
}

#[test]
fn streaming_code_updates_context_and_discards_obsolete_highlights() {
	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui, &[&stencil_theme_geist::GEIST]);
	stencil_kit::add_sheets(&mut app.ui, stencil_markdown_view::SHEETS);
	<stencil_markdown_view::Markdown as stencil_ui::Plugin>::register();
	let body = app.ui.body();
	let mut handle = Component::mount(
		MarkdownView::default()
			.source("```ts\n/*\nconst value = \"é\";")
			.streaming(true),
		&mut app.ui,
		body,
	);
	let settle = |app: &mut App| {
		stencil_highlight::settle();
		app.ui.update(0.0);
		stencil_ui::run_callbacks(app);
	};
	settle(&mut app);
	assert!(
		with_class(&app.ui, handle.root, "tk-comment")
			.iter()
			.any(|&el| app.ui.text_content(el).contains("const value"))
	);

	handle.set_source(&mut app.ui, "```ts\n// closed\nconst value = \"é\";");
	handle.set_source(&mut app.ui, "```ts\n// closed\nconst value = \"ê\";");
	settle(&mut app);
	assert!(
		with_class(&app.ui, handle.root, "tk-keyword")
			.iter()
			.any(|&el| app.ui.text_content(el) == "const"),
		"changing an earlier line must re-highlight the unchanged following code"
	);
	handle.set_source(&mut app.ui, "```ts\n// closed\nconst value = \"ë\";");
	handle.set_source(&mut app.ui, "```text\n// closed\nconst value = \"latest\";");
	settle(&mut app);
	let code = with_class(&app.ui, handle.root, "code")[0];
	let pre = elements(&app.ui, code)[1].1;
	assert_eq!(app.ui.text_content(pre), "// closed\nconst value = \"latest\";");
	assert!(with_class(&app.ui, handle.root, "tk-keyword").is_empty());
	assert!(with_class(&app.ui, handle.root, "tk-comment").is_empty());
	assert!(with_class(&app.ui, handle.root, "tk-string").is_empty());
}

/// Lines of a long code block.
fn numbered(prefix: &str, n: usize, sep: &str) -> String {
	(0..n)
		.map(|i| format!("{prefix}-{i:05}"))
		.collect::<Vec<_>>()
		.join(sep)
}

/// Reveals source byte `at` of `handle` as a find would: scrolls its source
/// element into view and lays out, again while that lays out a closer box
/// (a list item in a list that was skipped); returns the last element.
fn reveal(app: &mut App, handle: &stencil_markdown_view::MarkdownHandle<App>, at: usize) -> NodeId {
	let mut el = handle.source_element(&app.ui, at).expect("drawn source");
	for _ in 0..3 {
		app.ui.scroll_into_view(el, ScrollBlock::Start);
		app.ui.update(0.0);
		let next = handle.source_element(&app.ui, at).expect("drawn source");
		if next == el {
			break;
		}
		el = next;
	}
	el
}

/// Whether the clip viewport shows part of `el` (an inline code line: of
/// its line group).
fn shown(ui: &Ui<App>, el: NodeId) -> bool {
	ui.inclusive_ancestors(el)
		.find(|&n| ui.node(n).layout().has_box)
		.and_then(|n| ui.visible_part(n))
		.is_some_and(|[top, bottom]| bottom > top)
}

#[test]
fn a_long_code_block_lays_out_only_the_line_groups_near_view() {
	let source = format!("```text\n{}\n```", numbered("line", 10_500, "\n"));
	let (mut app, scroller) = scrolled_app();
	let handle = Component::mount(MarkdownView::default().source(&source), &mut app.ui, scroller);
	app.ui.update(0.0);
	let cold = laid_out_lines(&app.ui);
	assert!(cold > 0 && cold < 300, "bounded cold lines: {cold}");
	let groups = app.ui.query_all(".md-lines").expect("groups");
	assert_eq!(groups.len(), 10_500_usize.div_ceil(stencil_markdown_view::FENCE_GROUP));
	// A group never laid out stands in by its lines at kit's estimated
	// code line (21.25px).
	let far = groups[100];
	assert_eq!(app.ui.box_size(far).h, 64.0 * 21.25);
	assert!(!group_laid_out(&app.ui, far), "a far group lays out no lines");

	let at = source.find("line-09000").expect("match");
	let (bytes, line) = handle.source_row(at).expect("the line's row");
	assert!(bytes.contains(&at));
	assert_eq!(app.ui.text_content(line), "line-09000");
	assert!(!laid_out(&app.ui, line), "a far line is not laid out");
	assert_eq!(Some(reveal(&mut app, &handle, at)), app.ui.parent(line), "its line group");
	assert!(laid_out(&app.ui, line) && shown(&app.ui, line), "revealed");
	assert!(laid_out_lines(&app.ui) < 300, "scrolling keeps the laid-out lines bounded");
	assert!(handle.visible_source(&app.ui).contains(&at));
	assert_eq!(handle.source(), source, "find/copy keep the complete source");
}

#[test]
fn list_items_and_table_rows_reveal_their_source() {
	let list = (0..10_500).fold(String::new(), |mut s, i| {
		writeln!(s, "- item-{i:05}").unwrap();
		s
	});
	let table = format!(
		"| Name | Value |\n|---|---|\n{}",
		(0..10_500).fold(String::new(), |mut s, i| {
			writeln!(s, "| row-{i:05} | {i} |").unwrap();
			s
		})
	);
	let nested = format!(
		"- outer\n{}",
		(0..10_500).fold(String::new(), |mut s, i| {
			writeln!(s, "  - nested-{i:05} **strong** [link](https://example.com/{i})").unwrap();
			s
		})
	);
	let lead = "Words.\n\n".repeat(40);
	for (source, tag, needle) in
		[(list, "li", "item-09000"), (table, "tr", "row-09000"), (nested, "li", "nested-09000")]
	{
		let source = format!("{lead}{source}");
		let (mut app, scroller) = scrolled_app();
		let handle = Component::mount(MarkdownView::default().source(&source), &mut app.ui, scroller);
		app.ui.update(0.0);
		let at = source.find(needle).expect("match");
		let (bytes, row) = handle.source_row(at).expect("the row drawing the match");
		assert!(bytes.contains(&at));
		assert_eq!(app.ui.node(row).tag().map(|t| t.name()), Some(tag));
		assert!(app.ui.text_content(row).contains(needle));
		assert!(!app.ui.text_content(row).contains("outer"), "the innermost row");
		assert!(!shown(&app.ui, row));
		assert!(!handle.visible_source(&app.ui).contains(&at));
		assert_eq!(reveal(&mut app, &handle, at), row);
		assert!(shown(&app.ui, row), "{needle} revealed");
		assert!(handle.visible_source(&app.ui).contains(&at));
	}
}

#[test]
fn fence_source_rows_stay_exact_after_crlf_normalization() {
	let source = format!("```text\r\n{}\r\n```", numbered("crlf", 10_500, "\r\n"));
	let (mut app, scroller) = scrolled_app();
	let handle = Component::mount(MarkdownView::default().source(&source), &mut app.ui, scroller);
	app.ui.update(0.0);
	let at = source.find("crlf-09000").expect("match");
	let group = reveal(&mut app, &handle, at);
	let (bytes, line) = handle
		.source_row(at)
		.expect("normalized row source mapping");
	assert_eq!(app.ui.parent(line), Some(group));
	assert!(bytes.contains(&at));
	assert!(app.ui.text_content(line).contains("crlf-09000"));
	assert!(laid_out(&app.ui, line));
	assert!(handle.visible_source(&app.ui).contains(&at));
	assert!(laid_out_lines(&app.ui) < 300);
}

#[test]
fn long_lists_keep_reference_links_and_task_positions() {
	let source: String = format!(
		"{}{}",
		(0..10_500).fold(String::new(), |mut s, i| {
			writeln!(s, "- [ ] [task-{i:05}][target]").unwrap();
			s
		}),
		"\n[target]: https://example.com/full \"Resolved\"\n"
	);
	let (mut app, scroller) = scrolled_app();
	let handle = Component::mount(MarkdownView::default().source(&source), &mut app.ui, scroller);
	app.ui.update(0.0);
	let links = app.ui.query_all("li a").expect("links");
	assert_eq!(links.len(), 10_500);
	assert!(links.iter().all(|&node| {
		app.ui
			.attr(node, "href")
			.and_then(|v| v.text())
			.is_some_and(|v| v == "https://example.com/full")
	}));
	let row = reveal(&mut app, &handle, source.find("task-09000").expect("match"));
	assert!(shown(&app.ui, row));
	assert!(app.ui.text_content(row).contains("task-09000"));
}

#[test]
fn code_copy_hands_over_the_complete_source() {
	use std::{cell::RefCell, rc::Rc};
	let code = numbered("line", 10_500, "\n");
	let copied = Rc::new(RefCell::new(String::new()));
	let capture = Rc::clone(&copied);
	let (mut app, scroller) = scrolled_app();
	let handle = Component::mount(
		MarkdownView::default()
			.source(format!("```text\n{code}\n```"))
			.on_copy(move |_: &mut App, text| *capture.borrow_mut() = text.to_owned()),
		&mut app.ui,
		scroller,
	);
	app.ui.update(0.0);
	let button = with_class(&app.ui, handle.root, "code-copy")[0];
	let rect = app.ui.rect(button);
	let (x, y) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
	let pointer = Pointer::MOUSE;
	let mods = Modifiers::default();
	let button = PointerButton::Primary;
	Ui::handle_input(&mut app, InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
	Ui::handle_input(&mut app, InputEvent::PointerUp { x, y, button, pointer, mods });
	assert_eq!(*copied.borrow(), code);
}

#[test]
fn grouped_code_lines_stack_one_per_row_across_groups() {
	let code = (0..100)
		.map(|i| format!("let x{i} = {i};"))
		.collect::<Vec<_>>()
		.join("\n");
	let (mut app, scroller) = scrolled_app();
	let handle = Component::mount(
		MarkdownView::default().source(format!("```rust\n{code}\n```")),
		&mut app.ui,
		scroller,
	);
	app.ui.update(0.0);
	let groups = app.ui.query_all(".md-lines").expect("groups");
	assert_eq!(groups.len(), 2);
	let pre = app.ui.query_all("pre").expect("pre")[0];
	assert_eq!(app.ui.text_content(pre), code, "copy reads one line per row");
	// Where the groups meet, both are near the viewport.
	app.ui.set_scroll(scroller, 0.0, 1000.0);
	app.ui.update(0.0);
	assert!(
		groups.iter().all(|&group| group_laid_out(&app.ui, group)),
		"both groups are near the viewport"
	);
	// 64 lines then 36: the newline ending a group adds no row.
	let [a, b] = [groups[0], groups[1]].map(|group| app.ui.box_size(group).h);
	assert!(a > 0.0 && (a / 64.0 - b / 36.0).abs() < 0.5, "one row per line: {a} {b}");
	assert!(
		(app.ui.rect(groups[1]).y - (app.ui.rect(groups[0]).y + a)).abs() < 0.5,
		"the groups stack"
	);
	let _ = handle;
}

#[test]
fn a_streamed_fence_keeps_its_far_tail_lazy() {
	let source = format!(
		"```text\n{}",
		(0..10_500).fold(String::new(), |mut s, i| {
			writeln!(s, "stream-{i:05}").unwrap();
			s
		})
	);
	let (mut app, scroller) = scrolled_app();
	let mut handle = Component::mount(
		MarkdownView::default().source(&source).streaming(true),
		&mut app.ui,
		scroller,
	);
	let appended = format!("{source}new-tail\n```");
	handle.set_source(&mut app.ui, &appended);
	app.ui.update(0.0);
	let at = appended.find("new-tail").expect("tail");
	let (_, tail) = handle.source_row(at).expect("the tail line");
	assert!(!laid_out(&app.ui, tail));
	assert_eq!(Some(reveal(&mut app, &handle, at)), app.ui.parent(tail));
	assert!(laid_out(&app.ui, tail) && shown(&app.ui, tail));
	assert!(laid_out_lines(&app.ui) < 300);
}

#[test]
fn far_code_highlighting_keeps_multiline_context() {
	let source = format!(
		"```ts\n/*\n{}tail-comment\n*/\nconst after = 1;\n```",
		"comment line\n".repeat(10_500)
	);
	let (mut app, scroller) = scrolled_app();
	let mut handle =
		Component::mount(MarkdownView::default().source(&source), &mut app.ui, scroller);
	let settle = |app: &mut App| {
		while stencil_highlight::settle() {
			app.ui.update(0.0);
			stencil_ui::run_callbacks(app);
		}
		app.ui.update(0.0);
		stencil_ui::run_callbacks(app);
	};
	settle(&mut app);
	reveal(&mut app, &handle, source.find("tail-comment").expect("match"));
	settle(&mut app);
	let root = handle.root;
	let tail_comment = |ui: &Ui<App>| {
		with_class(ui, root, "tk-comment")
			.iter()
			.any(|&node| ui.text_content(node).contains("tail-comment"))
	};
	assert!(tail_comment(&app.ui), "the tail keeps the comment opened lines before");
	handle.set_source(&mut app.ui, &source.replace("const after = 1;", "const after = 10;"));
	assert!(tail_comment(&app.ui), "a source update keeps the colors before the new batch");
	assert!(
		with_class(&app.ui, handle.root, "tk-keyword")
			.iter()
			.any(|&node| app.ui.text_content(node) == "const")
	);
}

#[test]
fn code_blocks_highlight_in_the_background() {
	let (mut app, md) = mount("```ts\n/* one\ntwo */\nconst x = 1;\n```\n\n```nolang\nplain\n```");
	let pres = |ui: &Ui<App>| {
		with_class(ui, md, "code")
			.into_iter()
			.map(|c| elements(ui, c)[1].1)
			.collect::<Vec<_>>()
	};
	let [ts, plain] = pres(&app.ui)[..] else {
		panic!("two code blocks")
	};
	let lines = |ui: &Ui<App>, pre: NodeId| elements(ui, elements(ui, pre)[0].1);
	// Plain at mount: every line is a text-only span.
	assert!(
		lines(&app.ui, ts)
			.iter()
			.all(|&(_, l)| elements(&app.ui, l).is_empty())
	);
	assert!(stencil_highlight::settle(), "fills wait to apply");
	let now = app.ui.now;
	app.ui.update(now);
	stencil_ui::run_callbacks(&mut app);
	assert!(!stencil_highlight::settle(), "one callback run applies every fill");
	let ui = &app.ui;
	assert_eq!(ui.text_content(ts), "/* one\ntwo */\nconst x = 1;");
	let [one, two, three] = lines(ui, ts)[..] else {
		panic!("three lines")
	};
	// The comment continues across lines: they parse as one text.
	for (_, line) in [one, two] {
		assert_eq!(with_class(ui, line, "tk-comment").len(), 1, "comment line");
	}
	assert!(!with_class(ui, three.1, "tk-keyword").is_empty(), "keyword line");
	assert!(
		lines(ui, plain)
			.iter()
			.all(|&(_, l)| elements(ui, l).is_empty()),
		"an unknown language stays plain"
	);
}
