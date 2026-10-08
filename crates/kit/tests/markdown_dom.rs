//! `MarkdownView` builds the same DOM as the page's `renderMarkdown` HTML: for
//! every oracle fixture (`crates/markdown/tests/fixtures`), the mounted `.md`
//! subtree equals the fixture's `html` parsed as a tree (tags, class sets,
//! attributes, inline styles, text), ignoring the `\n` text between blocks,
//! icon SVG internals, the diagram content of `.mmd` hosts (the page fills
//! those asynchronously), their `.mfig-zoom` mark (kit's drawing that opens on
//! a click) and accessibility attributes (`role`, `aria-*`: kit's own semantics
//! on top of the page's markup). Code blocks (`pre > code`)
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
use stencil_kit::MarkdownView;
use stencil_ui::{
	Component, HasUi, InlineStyle, InputEvent, Modifiers, NodeId, NodeKind, Pointer, PointerButton,
	Ui, css, input::selection_text,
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
		attrs.retain(|(name, _)| name != "role" && !name.starts_with("aria-"));
		attrs.sort();
		let opaque = tag == "svg" || classes.iter().any(|c| c == "mmd");
		if opaque {
			// `.failed` is the page's post-render state of a rejected diagram;
			// `.mfig-zoom` marks kit's drawing that opens on a click.
			classes.retain(|c| c != "failed" && c != "mfig-zoom");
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
			let attrs = node
				.attrs
				.iter()
				.filter_map(|(k, v)| v.text().map(|v| (k.text().to_string(), v.into_owned())))
				.collect();
			let style = node.inline.as_deref().map_or_default(|i| format!("{i:?}"));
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
	let errors = app.ui.add_sheet("select.css", ".md{user-select:text}");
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
fn svg_fences_draw_as_they_stream_and_show_a_broken_finish_as_code() {
	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui);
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
	assert_eq!(app.ui.box_size(svg), [300.0, 100.0], "sized by the root tag, as written");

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
	let [w, h] = app.ui.box_size(svg);
	assert!(w < 800.0 && (w / h - 10.0).abs() < 0.01, "{w}×{h}");
}

/// Clicks the middle of laid-out element `el`.
fn click(app: &mut App, el: NodeId) {
	let rect = app.ui.rect(el);
	let (x, y) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
	let ui_of: fn(&mut App) -> &mut Ui<App> = |app| &mut app.ui;
	let (button, pointer, mods) = (PointerButton::Primary, Pointer::MOUSE, Modifiers::default());
	Ui::handle_input(app, ui_of, InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
	Ui::handle_input(app, ui_of, InputEvent::PointerUp { x, y, button, pointer, mods });
	app.ui.update(0.0);
}

/// With sources on, a complete figure's Source toggle swaps its drawing for
/// its fence's code and back, its Copy copies that code and a click on its
/// drawing reports the figure; a figure still streaming offers none of them.
#[test]
fn complete_figures_toggle_copy_and_zoom() {
	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui);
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

#[test]
fn model_fences_draw_as_they_stream_and_show_an_empty_finish_as_code() {
	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui);
	app.ui.set_viewport(800.0, 600.0, 1.0);
	let body = app.ui.body();
	let stage = |ui: &Ui<App>, root: NodeId| {
		let [fig] = with_class(ui, root, "m3d")[..] else {
			panic!("one model figure")
		};
		assert_eq!(ui.node(fig).tag(), Some(stencil_ui::Tag::Figure));
		let [body] = with_class(ui, fig, "m3d-body")[..] else {
			panic!("one model body")
		};
		assert_eq!(attr(ui, body, "role").as_deref(), Some("img"));
		let [stage] = with_class(ui, body, "m3d-stage")[..] else {
			panic!("one stage")
		};
		stage
	};
	let head = |ui: &Ui<App>, root: NodeId| ui.text_content(with_class(ui, root, "mfig-head")[0]);
	let facts = |ui: &Ui<App>, root: NodeId| ui.text_content(with_class(ui, root, "m3d-facts")[0]);
	// Worker results show once the app's callbacks run, as a capture does.
	let settle = |app: &mut App| {
		while stencil_kit::model::settle_models() {
			app.ui.update(0.0);
			stencil_ui::run_callbacks(app);
		}
		app.ui.update(0.0);
	};

	let open = "Look:\n\n```obj\nv 0 0 0\nv 1 0";
	let view = MarkdownView::default().source(open).streaming(true);
	let mut handle = Component::mount(view, &mut app.ui, body);
	settle(&mut app);
	let size = app.ui.box_size(stage(&app.ui, handle.root));
	let figure = app.ui.box_size(with_class(&app.ui, handle.root, "m3d")[0]);
	assert!(
		size[0] == figure[0] && size[1] == 320.0,
		"the figure's width, a fixed height: {size:?} in {figure:?}"
	);
	assert_eq!(head(&app.ui, handle.root), "obj", "nothing has arrived");
	let [reset] = with_class(&app.ui, handle.root, "m3d-reset")[..] else {
		panic!("a reset button")
	};
	assert_eq!(attr(&app.ui, reset, "aria-label").as_deref(), Some("Reset view"));

	// Two whole faces arrived; the third is still being written.
	let partial = format!("{open} 0\nv 0 1 0\nv 1 1 0\nf 1 2 3\nf 2 4 3\nf 1 2");
	handle.set_source(&mut app.ui, &partial);
	settle(&mut app);
	assert_eq!(app.ui.box_size(stage(&app.ui, handle.root)), size, "the box holds still");
	assert_eq!(facts(&app.ui, handle.root), "2 triangles");

	handle.set_streaming(false);
	handle.set_source(&mut app.ui, &format!("{partial} 4\n```"));
	app.ui.update(0.0);
	assert_eq!(app.ui.box_size(stage(&app.ui, handle.root)), size, "finished, same box");
	assert_eq!(facts(&app.ui, handle.root), "3 triangles", "decided when it finished");

	// A point cloud counts its points; the language shows lowercased.
	let cloud = "~~~PLY\nply\nformat ascii 1.0\nelement vertex 3\nproperty float x\nproperty float \
	             y\nproperty float z\nend_header\n0 0 0\n1 0 0\n0 1 0\n~~~";
	handle.set_source(&mut app.ui, cloud);
	app.ui.update(0.0);
	stage(&app.ui, handle.root);
	assert_eq!(head(&app.ui, handle.root), "ply3 points");

	// A finished fence without geometry shows as its code.
	handle.set_source(&mut app.ui, "```obj\nv 0 0 0\n```");
	app.ui.update(0.0);
	assert!(with_class(&app.ui, handle.root, "m3d").is_empty());
	let [code] = with_class(&app.ui, handle.root, "code")[..] else {
		panic!("the empty model is one code block")
	};
	assert_eq!(
		app.ui
			.text_content(with_class(&app.ui, code, "code-head")[0])
			.trim_end_matches("Copy"),
		"obj"
	);

	// A mapped render (an editor) shows the code it edits.
	let src = "```obj\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n```";
	let (doc, map) = stencil_markdown::parse_mapped(
		src,
		&stencil_markdown::Options::default(),
		&stencil_markdown::Definitions::default(),
	);
	let root = app.ui.create(stencil_ui::Tag::Div);
	app.ui.add_class(root, "md");
	app.ui.append(body, root);
	let (mut runs, mut blocks, mut highlights) = (Vec::new(), Vec::new(), Vec::new());
	let hooks = stencil_kit::markdown::Hooks::default();
	let sink = stencil_kit::markdown::Sink { src, map: &map, runs: &mut runs, blocks: &mut blocks };
	stencil_kit::markdown::Builder::new(&mut app.ui, &hooks, &mut highlights)
		.sink(sink)
		.build(root, &doc);
	assert!(with_class(&app.ui, root, "m3d").is_empty());
	assert_eq!(with_class(&app.ui, root, "code").len(), 1, "the fence is its code block");
}

/// A finished model fence that holds no model is a code block to the window
/// too: scrolled deep into it, it keeps its lines' height and draws the lines
/// there, never collapsing to a stage-sized spacer (which threw a viewport
/// inside it back up).
#[test]
fn a_model_fence_shown_as_code_keeps_its_lines_deep_in_a_window() {
	// No `end_header`: the PLY never parses.
	let rows = (0..600).fold(String::new(), |mut s, i| {
		writeln!(s, "{i}.5 0 0").unwrap();
		s
	});
	let source = format!(
		"```ply\nply\nformat ascii 1.0\nelement vertex 600\nproperty float x\nproperty float \
		 y\nproperty float z\n\n{rows}```"
	);
	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui);
	app.ui.set_viewport(800.0, 600.0, 1.0);
	let body = app.ui.body();
	let view = MarkdownView::default().source(source).window(0.0..600.0);
	let mut handle = Component::mount(view, &mut app.ui, body);
	app.ui.update(0.0);
	for top in [0.0, 3000.0, 6000.0] {
		handle.set_window(&mut app.ui, Some(top..top + 600.0));
		app.ui.update(0.0);
		let height = app.ui.box_size(handle.root)[1];
		assert!(height > 600.0 * 20.0, "as tall as its lines at {top}: {height}");
	}
	assert!(with_class(&app.ui, handle.root, "m3d").is_empty());
	assert!(
		app.ui.text_content(handle.root).contains("285.5 0 0"),
		"the lines in the window are drawn"
	);
}

#[test]
fn a_streamed_vrml_fence_is_a_model_figure() {
	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui);
	app.ui.set_viewport(800.0, 600.0, 1.0);
	let body = app.ui.body();
	let open = "```wrl\n#VRML V2.0 utf8\nShape { geometry IndexedFaceSet {\n coord Coordinate { \
	            point [ 0 0 0, 1 0 0, 1 1 0, 0 1 0 ] }\n coordIndex [ 0 1 2 -1 0 2";
	let view = MarkdownView::default().source(open).streaming(true);
	let mut handle = Component::mount(view, &mut app.ui, body);
	while stencil_kit::model::settle_models() {
		app.ui.update(0.0);
		stencil_ui::run_callbacks(&mut app);
	}
	app.ui.update(0.0);
	let [fig] = with_class(&app.ui, handle.root, "m3d")[..] else {
		panic!("the streamed wrl fence is a model figure")
	};
	assert_eq!(with_class(&app.ui, fig, "m3d-stage").len(), 1);
	let head = app
		.ui
		.text_content(with_class(&app.ui, fig, "mfig-head")[0]);
	assert_eq!(head, "wrl1 triangle", "the closed face arrived, the open one not yet");

	handle.set_streaming(false);
	handle.set_source(&mut app.ui, &format!("{open} 3 -1 ]\n}} }}\n```"));
	app.ui.update(0.0);
	let facts = app
		.ui
		.text_content(with_class(&app.ui, handle.root, "m3d-facts")[0]);
	assert_eq!(facts, "2 triangles");
}

#[test]
fn a_zoom_over_an_inline_model_never_scrolls_the_page() {
	use stencil_ui::ScrollPhase::{Began, Changed, Ended, None as Idle};

	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui);
	let errors = app
		.ui
		.add_sheet("scroller.css", ".scroller{height:300px;overflow:auto}");
	assert!(errors.is_empty(), "{errors:?}");
	app.ui.set_viewport(800.0, 600.0, 1.0);
	let scroller = app.ui.create(stencil_ui::Tag::Div);
	app.ui.add_class(scroller, "scroller");
	let body = app.ui.body();
	app.ui.append(body, scroller);
	let filler = "Words.\n\n".repeat(12);
	let src = format!("{filler}```obj\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n```\n\n{filler}");
	let handle = Component::mount(MarkdownView::default().source(&src), &mut app.ui, scroller);
	app.ui.update(0.0);
	let [stage] = with_class(&app.ui, handle.root, "m3d-stage")[..] else {
		panic!("one stage")
	};
	app.ui.set_scroll(scroller, 0.0, 400.0);
	app.ui.update(0.0);
	let r = app.ui.rect(stage);
	let (x, y) = (r.x + r.w / 2.0, r.y.max(0.0) + 20.0);
	assert!(y < 300.0, "the stage shows in the scroller at {r:?}");
	let top = app.ui.node(scroller).scroll[1];
	let ctrl = Modifiers { ctrl: true, ..Modifiers::default() };
	let mut t = 0.0;
	let mut wheel = |app: &mut App, dy: f32, precise: bool, phase, momentum, mods| {
		t += 16.0;
		Ui::handle_input(app, |app| &mut app.ui, InputEvent::Wheel {
			x,
			y,
			dx: 0.0,
			dy,
			precise,
			phase,
			momentum,
			mods,
		});
		app.ui.update(t);
		app.ui.node(scroller).scroll[1]
	};

	// A mouse wheel tick with Ctrl zooms the model only.
	assert_eq!(wheel(&mut app, 100.0, false, Idle, Idle, ctrl), top);
	// A trackpad zoom keeps its whole gesture, including the momentum that
	// coasts on after Ctrl is let go.
	for (dy, phase, momentum, mods) in [
		(4.0, Began, Idle, ctrl),
		(12.0, Changed, Idle, ctrl),
		(0.0, Ended, Idle, ctrl),
		(18.0, Idle, Began, Modifiers::default()),
		(9.0, Idle, Changed, Modifiers::default()),
		(0.0, Idle, Ended, Modifiers::default()),
	] {
		assert_eq!(wheel(&mut app, dy, true, phase, momentum, mods), top, "{phase:?} {momentum:?}");
	}
	// Without Ctrl the wheel scrolls the page past the model.
	assert!(wheel(&mut app, 100.0, false, Idle, Idle, Modifiers::default()) > top);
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
fn finite_markdown_windows_bound_cold_rows_and_reveal_source_matches() {
	let list = (0..10_500).fold(String::new(), |mut s, i| {
		writeln!(s, "- item-{i:05}").unwrap();
		s
	});
	let table: String = format!(
		"| Name | Value |\n|---|---|\n{}",
		(0..10_500).fold(String::new(), |mut s, i| {
			writeln!(s, "| row-{i:05} | {i} |").unwrap();
			s
		})
	);
	let code: String = format!(
		"```text\n{}\n```",
		(0..10_500)
			.map(|i| format!("line-{i:05}"))
			.collect::<Vec<_>>()
			.join("\n")
	);
	for (source, selector, needle) in [
		(list, "li", "item-09000"),
		(table, "tbody > tr", "row-09000"),
		(code, "pre > code > span:not(.md-window-space)", "line-09000"),
	] {
		let mut app = App { ui: Ui::new() };
		stencil_kit::install(&mut app.ui);
		let body = app.ui.body();
		let mut handle = Component::mount(
			MarkdownView::default().source(&source).window(0.0..600.0),
			&mut app.ui,
			body,
		);
		let mounted = |ui: &Ui<App>| ui.query_all(selector).expect("row selector").len();
		assert!(mounted(&app.ui) > 0 && mounted(&app.ui) < 100, "bounded cold {selector}");
		assert!(!app.ui.text_content(handle.root).contains(needle), "tail initially unmounted");
		let at = source.find(needle).expect("source match");
		let y = handle.reveal_source(&mut app.ui, at, 600.0);
		assert!(y > 0.0);
		assert!(
			app.ui.text_content(handle.root).contains(needle),
			"reveal previously unseen {selector}"
		);
		assert!(mounted(&app.ui) < 100, "scroll keeps a bounded row window");
		assert!(
			handle.visible_source().contains(&at),
			"mounted byte interval contains the revealed match"
		);
		let (row_source, row_el) = handle.source_row(at).expect("exact mounted row source");
		assert!(row_source.contains(&at));
		assert!(
			app.ui.text_content(row_el).contains(needle),
			"find scopes to source content, not control labels"
		);
		assert!(handle.visible_source().start > 0, "omitted prefix stays source-addressable");
		assert_eq!(handle.source(), source, "find/copy retain the complete source");

		handle.set_window(&mut app.ui, Some(0.0..0.0));
		assert_eq!(mounted(&app.ui), 0, "hidden interval mounts no rows, not overscan");
		assert!(handle.visible_source().is_empty());
		handle.set_window(&mut app.ui, None);
		assert_eq!(mounted(&app.ui), 10_500, "explicit full capture restores every row");
		assert_eq!(handle.visible_source(), 0..source.len());
	}
}

#[test]
fn finite_fence_source_rows_remain_exact_after_crlf_normalization() {
	let source = format!(
		"```text\r\n{}\r\n```",
		(0..10_500)
			.map(|i| format!("crlf-{i:05}"))
			.collect::<Vec<_>>()
			.join("\r\n")
	);
	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui);
	let body = app.ui.body();
	let mut handle = Component::mount(
		MarkdownView::default().source(&source).window(0.0..600.0),
		&mut app.ui,
		body,
	);
	let at = source.find("crlf-09000").expect("match");
	handle.reveal_source(&mut app.ui, at, 600.0);
	let (bytes, row) = handle
		.source_row(at)
		.expect("normalized row source mapping");
	assert!(bytes.contains(&at));
	assert!(app.ui.text_content(row).contains("crlf-09000"));
	assert!(handle.visible_source().contains(&at));
	assert!(
		app.ui
			.query_all("pre > code > span:not(.md-window-space)")
			.expect("rows")
			.len()
			< 100
	);
}

#[test]
fn finite_nested_markdown_lists_defer_invisible_leaf_content_and_reveal_tail() {
	let source = format!(
		"- outer\n{}",
		(0..10_500).fold(String::new(), |mut s, i| {
			writeln!(s, "  - nested-{i:05} **strong** [link](https://example.com/{i})").unwrap();
			s
		})
	);
	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui);
	let body = app.ui.body();
	let mut handle = Component::mount(
		MarkdownView::default().source(&source).window(0.0..600.0),
		&mut app.ui,
		body,
	);
	assert!(app.ui.query_all("li").expect("items").len() < 100);
	assert!(!app.ui.text_content(handle.root).contains("nested-09000"));
	let at = source.find("nested-09000").expect("source match");
	handle.reveal_source(&mut app.ui, at, 600.0);
	assert!(app.ui.text_content(handle.root).contains("nested-09000"));
	assert!(handle.visible_source().contains(&at));
	assert!(app.ui.query_all("li").expect("items").len() < 100);
}

#[test]
fn finite_markdown_preserves_reference_links_and_task_positions() {
	let source: String = format!(
		"{}{}",
		(0..10_500).fold(String::new(), |mut s, i| {
			writeln!(s, "- [ ] [task-{i:05}][target]").unwrap();
			s
		}),
		"\n[target]: https://example.com/full \"Resolved\"\n"
	);
	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui);
	let body = app.ui.body();
	let mut handle = Component::mount(
		MarkdownView::default().source(&source).window(0.0..400.0),
		&mut app.ui,
		body,
	);
	let y = handle.source_y(source.find("task-09000").expect("match"));
	handle.set_window(&mut app.ui, Some(y..y + 400.0));
	let links = app.ui.query_all("li a").expect("links");
	assert!(!links.is_empty() && links.len() < 100);
	assert!(links.iter().all(|&node| {
		app.ui
			.attr(node, "href")
			.and_then(|v| v.text())
			.is_some_and(|v| v == "https://example.com/full")
	}));
	let items = app.ui.query_all("li").expect("items");
	assert!(items.iter().all(|&node| {
		app.ui
			.attr(node, "aria-setsize")
			.and_then(|v| v.text())
			.is_some_and(|v| v == "10500")
	}));
	let first = items[0];
	let pos = app
		.ui
		.attr(first, "aria-posinset")
		.and_then(|v| v.text())
		.expect("source position")
		.parse::<usize>()
		.expect("number");
	assert!(pos > 8900 && pos < 9100, "the mounted slice retains global item ordinals");
	assert!(app.ui.text_content(handle.root).contains("task-09000"));
}

#[test]
fn finite_markdown_reuses_measured_typography_without_full_row_mounting() {
	let source = (0..10_500).fold(String::new(), |mut s, i| {
		writeln!(s, "- sized-{i:05}").unwrap();
		s
	});
	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui);
	app.ui.set_viewport(800.0, 600.0, 1.0);
	let body = app.ui.body();
	let mut handle = Component::mount(
		MarkdownView::default().source(&source).window(0.0..400.0),
		&mut app.ui,
		body,
	);
	let at = source.find("sized-09000").expect("match");
	let estimated = handle.source_y(at);
	let errors = app
		.ui
		.add_sheet("large-md-type.css", ".md li{line-height:80px}");
	assert!(errors.is_empty(), "{errors:?}");
	app.ui.update(0.0);
	let _ = app.ui.rect(handle.root);
	handle.set_window(&mut app.ui, Some(0.0..400.0));
	assert!(
		handle.source_y(at) > estimated * 2.0,
		"measured typography updates unseen row estimates"
	);
	handle.reveal_source(&mut app.ui, at, 400.0);
	assert!(app.ui.text_content(handle.root).contains("sized-09000"));
	assert!(app.ui.query_all("li").expect("rows").len() < 100);
}

#[test]
fn finite_markdown_keeps_its_rows_when_measuring_moves_none_in_or_out() {
	let source = (0..20).fold(String::new(), |mut s, i| {
		writeln!(s, "- item-{i:02}").unwrap();
		s
	});
	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui);
	app.ui.set_viewport(800.0, 600.0, 1.0);
	let body = app.ui.body();
	let window = Some(0.0..2000.0);
	let mut handle = Component::mount(
		MarkdownView::default().source(&source).window(0.0..2000.0),
		&mut app.ui,
		body,
	);
	app.ui.update(0.0);
	handle.set_window(&mut app.ui, window.clone());
	// A streamed append: its new row is measured at the next window call.
	handle.set_source(&mut app.ui, &format!("{source}- item-20\n"));
	app.ui.update(0.0);
	let rows = app.ui.query_all("li").expect("rows");
	assert_eq!(rows.len(), 21, "the window holds every row");
	handle.set_window(&mut app.ui, window);
	assert_eq!(
		app.ui.query_all("li").expect("rows"),
		rows,
		"a window mounting the same rows keeps their elements, measured or not"
	);
}

#[test]
fn finite_code_copy_uses_complete_source_not_visible_spans() {
	use std::{cell::RefCell, rc::Rc};
	let code = (0..10_500)
		.map(|i| format!("line-{i:05}"))
		.collect::<Vec<_>>()
		.join("\n");
	let copied = Rc::new(RefCell::new(String::new()));
	let capture = Rc::clone(&copied);
	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui);
	app.ui.set_viewport(800.0, 600.0, 1.0);
	let body = app.ui.body();
	let handle = Component::mount(
		MarkdownView::default()
			.source(format!("```text\n{code}\n```"))
			.window(0.0..400.0)
			.on_copy(move |_: &mut App, text| *capture.borrow_mut() = text.to_owned()),
		&mut app.ui,
		body,
	);
	assert!(!app.ui.text_content(handle.root).contains("line-09000"));
	let button = with_class(&app.ui, handle.root, "code-copy")[0];
	let rect = app.ui.rect(button);
	let (x, y) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
	let pointer = Pointer::MOUSE;
	let mods = Modifiers::default();
	let button = PointerButton::Primary;
	Ui::handle_input(&mut app, |app| &mut app.ui, InputEvent::PointerDown {
		x,
		y,
		button,
		clicks: 1,
		pointer,
		mods,
	});
	Ui::handle_input(&mut app, |app| &mut app.ui, InputEvent::PointerUp {
		x,
		y,
		button,
		pointer,
		mods,
	});
	assert_eq!(*copied.borrow(), code);
}

#[test]
fn finite_code_lines_stack_one_per_row() {
	let code = (0..40)
		.map(|i| format!("let x{i} = {i};"))
		.collect::<Vec<_>>()
		.join("\n");
	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui);
	app.ui.set_viewport(800.0, 600.0, 1.0);
	let body = app.ui.body();
	let _md = Component::mount(
		MarkdownView::default()
			.source(format!("```rust\n{code}\n```"))
			.window(0.0..300.0),
		&mut app.ui,
		body,
	);
	app.ui.update(0.0);
	let rows = app
		.ui
		.query_all("pre > code > span:not(.md-window-space)")
		.expect("rows");
	assert!(rows.len() > 1, "the window mounts several lines");
	let rects: Vec<_> = rows.iter().map(|&row| app.ui.rect(row)).collect();
	for pair in rects.windows(2) {
		assert!(
			pair[1].y >= pair[0].y + pair[0].h - 0.5 && (pair[1].x - pair[0].x).abs() < 0.5,
			"each line starts a row under the last: {rects:?}"
		);
	}
}

#[test]
fn finite_markdown_does_not_mount_overscan_before_a_real_paint() {
	let source = format!("```not-a-grammar\n{}\n```", "line\n".repeat(10_500));
	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui);
	let body = app.ui.body();
	let mut handle = Component::mount(
		MarkdownView::default().source(source).window(0.0..100.0),
		&mut app.ui,
		body,
	);
	let rows = |ui: &Ui<App>| {
		ui.query_all("pre > code > span:not(.md-window-space)")
			.expect("rows")
			.len()
	};
	let initial = rows(&app.ui);
	assert!(initial <= 3, "cold mount renders only the finite visible body");
	assert!(handle.window_pending(), "host requests an actual visible paint before overscan");
	stencil_kit::highlight::settle();
	app.ui.update(0.0);
	stencil_ui::run_callbacks(&mut app);
	handle.set_window(&mut app.ui, Some(0.0..100.0));
	assert_eq!(rows(&app.ui), initial, "due callbacks are not proof that the view painted");
	assert!(handle.window_pending());
}

#[test]
fn finite_streaming_fence_keeps_hidden_tail_and_full_copy_source() {
	let source = format!(
		"```text\n{}",
		(0..10_500).fold(String::new(), |mut s, i| {
			writeln!(s, "stream-{i:05}").unwrap();
			s
		})
	);
	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui);
	let body = app.ui.body();
	let mut handle = Component::mount(
		MarkdownView::default()
			.source(&source)
			.streaming(true)
			.window(0.0..400.0),
		&mut app.ui,
		body,
	);
	let appended = format!("{source}new-tail\n```");
	handle.set_source(&mut app.ui, &appended);
	assert!(!app.ui.text_content(handle.root).contains("new-tail"));
	let y = handle.source_y(appended.find("new-tail").expect("tail"));
	handle.set_window(&mut app.ui, Some(y - 100.0..y + 400.0));
	assert!(app.ui.text_content(handle.root).contains("new-tail"));
	assert!(
		app.ui
			.query_all("pre > code > span:not(.md-window-space)")
			.expect("rows")
			.len()
			< 100
	);
}

#[test]
fn finite_code_highlighting_keeps_multiline_context_after_tail_reveal() {
	let source = format!(
		"```ts\n/*\n{}tail-comment\n*/\nconst after = 1;\n```",
		"comment line\n".repeat(10_500)
	);
	let mut app = App { ui: Ui::new() };
	stencil_kit::install(&mut app.ui);
	let body = app.ui.body();
	let mut handle = Component::mount(
		MarkdownView::default().source(&source).window(0.0..400.0),
		&mut app.ui,
		body,
	);
	stencil_kit::highlight::settle();
	app.ui.update(0.0);
	stencil_ui::run_callbacks(&mut app);
	let y = handle.source_y(source.find("tail-comment").expect("match"));
	handle.set_window(&mut app.ui, Some(y - 100.0..y + 400.0));
	assert!(
		with_class(&app.ui, handle.root, "tk-comment")
			.iter()
			.any(|&node| app.ui.text_content(node).contains("tail-comment")),
		"tail rows use the full source parser state, not a fresh visible-slice lexer"
	);
	handle.set_source(&mut app.ui, &source.replace("const after = 1;", "const after = 10;"));
	assert!(
		with_class(&app.ui, handle.root, "tk-comment")
			.iter()
			.any(|&node| app.ui.text_content(node).contains("tail-comment")),
		"streamed source replacement retains the visible multiline colors before the new batch"
	);
	assert!(
		with_class(&app.ui, handle.root, "tk-keyword")
			.iter()
			.any(|&node| app.ui.text_content(node) == "const")
	);
	assert!(
		app.ui
			.query_all("pre > code > span:not(.md-window-space)")
			.expect("rows")
			.len()
			< 100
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
