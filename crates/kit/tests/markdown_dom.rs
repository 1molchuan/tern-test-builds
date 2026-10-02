//! `MarkdownView` builds the same DOM as the page's `renderMarkdown` HTML: for
//! every oracle fixture (`crates/markdown/tests/fixtures`), the mounted `.md`
//! subtree equals the fixture's `html` parsed as a tree (tags, class sets,
//! attributes, inline styles, text), ignoring the `\n` text between blocks,
//! icon SVG internals, the diagram content of `.mmd` hosts (the page fills
//! those asynchronously) and accessibility attributes (`role`, `aria-*`: kit's
//! own semantics on top of the page's markup). Code blocks (`pre > code`)
//! compare by text only: kit wraps each line in a `span` that its background
//! highlighter fills with `tk-*` runs, while the fixtures record the page's
//! blocks as plain code.
//!
//! The constructs the page does not render (math, swatches, images, …) are
//! checked against their documented kit markup.

use std::{fmt::Write as _, fs, path::PathBuf};

use serde_json::Value;
use stencil_kit::MarkdownView;
use stencil_ui::{
	Component, HasUi, InputEvent, Modifiers, NodeId, NodeKind, Pointer, PointerButton, Ui, css,
	input::selection_text,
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
	/// content, a `code` in a `pre` keeps only its text, adjacent texts
	/// merge, and whitespace-only texts containing a newline outside `pre` go.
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
		.filter(|p| p.extension().is_some_and(|e| e == "json"))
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
	stencil_kit::install(&mut app.ui);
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
	let math = stencil_math::render(tex, stencil_math::Style::Inline).expect("typesets");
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
	let errors = app.ui.add_sheet("select.css", ".md{user-select:text}", 0);
	assert!(errors.is_empty(), "{errors:?}");
	app.ui.update(0.0);
	let blocks = elements(&app.ui, md);
	let (first, last) = (app.ui.rect(blocks[0].1), app.ui.rect(blocks[blocks.len() - 1].1));
	let ui_of: fn(&mut App) -> &mut Ui<App> = |app| &mut app.ui;
	let (pointer, mods) = (Pointer::MOUSE, Modifiers::default());
	let (x, y) = (first.x + 1.0, first.y + first.h / 2.0);
	let button = PointerButton::Primary;
	Ui::handle_input(&mut app, ui_of, InputEvent::PointerDown {
		x,
		y,
		button,
		clicks: 1,
		pointer,
		mods,
	});
	let (x, y) = (last.x + last.w - 1.0, last.y + last.h / 2.0);
	Ui::handle_input(&mut app, ui_of, InputEvent::PointerMove { x, y, pointer, mods });
	Ui::handle_input(&mut app, ui_of, InputEvent::PointerUp { x, y, button, pointer, mods });
	assert_eq!(
		selection_text(app.ui.document()),
		"Area $\\pi r^2$ here.\na\tb\n1\t$x$\n\tz\n$$e^{i\\pi}$$\nafter"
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
fn extensions_render_their_documented_markup() {
	let src = "\
3. three\n4. four\n\n- loose one\n\n- loose two\n\nColor #1e90ff and `#ff000080`.\n\n![a \
	           logo](https://example.com/logo.png \"The logo\")\n\n**bold  \nbreak**\n\n##### \
	           Fifth\n\n<div>raw</div>\n\n```Rust\nfn main() {}\n```";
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
	assert_eq!(ui.text_content(blocks[6].1), "<div>raw</div>");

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
fn figures_open_only_when_handled_and_wait_for_their_closing_fence() {
	let src = "```mermaid\ngraph LR\nA-->B\n```\n\n```mermaid\ngraph LR\nC-->";
	let (app, md) = mount(src);
	assert_eq!(with_class(&app.ui, md, "mfig").len(), 2);
	assert!(with_class(&app.ui, md, "mfig-open").is_empty(), "no handler, no Open button");

	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui);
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
fn streaming_code_keeps_its_colors_between_highlight_batches() {
	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui);
	let body = app.ui.body();
	let mut source = String::from("```ts\nconst first = 1;\nconst second = 2");
	let mut handle =
		Component::mount(MarkdownView::default().source(&source).streaming(true), &mut app.ui, body);
	stencil_kit::highlight::settle();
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
	stencil_kit::highlight::settle();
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
	stencil_kit::install(&mut app.ui);
	let body = app.ui.body();
	let mut handle = Component::mount(
		MarkdownView::default()
			.source("```ts\n/*\nconst value = \"é\";")
			.streaming(true),
		&mut app.ui,
		body,
	);
	let settle = |app: &mut App| {
		stencil_kit::highlight::settle();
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
	assert!(stencil_kit::highlight::settle(), "fills wait to apply");
	let now = app.ui.now;
	app.ui.update(now);
	stencil_ui::run_callbacks(&mut app);
	assert!(!stencil_kit::highlight::settle(), "one callback run applies every fill");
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
