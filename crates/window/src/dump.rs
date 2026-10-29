//! Document inspection for every driver.
//!
//! The layout dump written next to every shot (same shape as the reference
//! harness's `dom.json`, so `tools/compare` lines elements up by class path),
//! the visible element tree (`tree`), hit tests (`pick`) and selector queries
//! through the document's own CSS engine ([`Document::query_all`]), which also
//! aim the scenario's pointer, accessibility and web view commands; and the
//! document's web views ([`webviews_json`]).

use serde::Serialize;
use serde_json::{Value as Json, json};
#[cfg(not(target_arch = "wasm32"))]
use stencil_ui::a11y::{self, accesskit};
use stencil_ui::{
	ComputedStyle, Document, NodeId, NodeKind, ScrollBlock,
	color::{Rgba, Rgba8},
	css::{self, FontFamily, GenericFamily, Keyword, Property, Value},
	paint,
};

/// Most elements a `tree` returns.
const TREE_LIMIT: usize = 4000;
/// Longest text a `tree` element carries (chars).
const TEXT_LIMIT: usize = 200;

/// One element with a class attribute (`dumpDom` in `tools/ref/capture.ts`).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Element {
	/// Class path from `<body>`:
	/// `aside#sidebar>div.nav-group.g-runs>button.nav-row`.
	pub path:             String,
	/// `nth-of-type` path from `<body>`:
	/// `aside:nth-of-type(1)>div:nth-of-type(2)`.
	pub nth:              String,
	/// `getBoundingClientRect` `[x, y, width, height]` in CSS px (2 decimals).
	pub rect:             [f64; 4],
	/// Rendered: not `display: none` / `visibility: hidden`, non-empty box.
	pub visible:          bool,
	/// Computed `font-family`.
	pub font_family:      String,
	/// Computed `font-size`.
	pub font_size:        String,
	/// Computed `font-weight`.
	pub font_weight:      String,
	/// Computed `color`.
	pub color:            String,
	/// Computed `background-color`.
	pub background_color: String,
	/// Computed `opacity`.
	pub opacity:          String,
	/// Computed `transform` (`none` or `matrix(…)` / `matrix3d(…)`).
	pub transform:        String,
}

/// The dump's viewport block.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewportInfo {
	/// Viewport width in CSS px.
	pub width:               f32,
	/// Viewport height in CSS px.
	pub height:              f32,
	/// Device px per CSS px.
	pub device_scale_factor: f32,
}

/// The dump header.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Header<'a> {
	/// Scenario name.
	pub scenario:   &'a str,
	/// Shot name.
	pub shot:       &'a str,
	/// What rendered it (the app's binary name).
	pub page:       &'static str,
	/// Viewport.
	pub viewport:   ViewportInfo,
	/// `:root[data-theme]` (light when unset).
	pub theme:      String,
	/// Classes on `<html>`.
	pub html_class: String,
}

impl<'a> Header<'a> {
	/// The header for `doc` as `page` renders it now.
	pub fn new(doc: &Document, page: &'static str, scenario: &'a str, shot: &'a str) -> Self {
		let root = doc.root();
		let theme = doc
			.attr(root, "data-theme")
			.and_then(|v| v.text())
			.map_or_else(|| "light".to_owned(), |v| v.into_owned());
		let html_class = doc
			.node(root)
			.classes
			.iter()
			.map(|c| c.text().to_string())
			.collect::<Vec<_>>()
			.join(" ");
		Self {
			scenario,
			shot,
			page,
			viewport: ViewportInfo {
				width:               doc.viewport[0],
				height:              doc.viewport[1],
				device_scale_factor: doc.scale,
			},
			theme,
			html_class,
		}
	}
}

/// Whether `c` continues a CSS identifier.
const fn ident_char(c: char) -> bool {
	c.is_ascii_alphanumeric() || c == '-' || c == '_' || !c.is_ascii()
}

/// Rounds to 2 decimals like the harness's `r2`.
fn r2(v: f32) -> f64 {
	(f64::from(v) * 100.0).round() / 100.0
}

/// A number the way Chrome serializes computed values: at most 6
/// significant digits, no trailing zeros.
fn num(v: f32) -> String {
	let v = f64::from(v);
	if v == 0.0 || !v.is_finite() {
		return "0".to_owned();
	}
	let decimals = (5 - v.abs().log10().floor() as i32).max(0) as usize;
	let mut s = format!("{v:.decimals$}");
	if s.contains('.') {
		let len = s.trim_end_matches('0').trim_end_matches('.').len();
		s.truncate(len);
	}
	if s == "-0" { "0".to_owned() } else { s }
}

/// `rgb(r, g, b)` / `rgba(r, g, b, a)`.
fn color(c: Rgba) -> String {
	let Rgba8([r, g, b, _]) = c.to_rgba8();
	if c.a() >= 1.0 {
		format!("rgb({r}, {g}, {b})")
	} else {
		format!("rgba({r}, {g}, {b}, {})", num(c.a()))
	}
}

/// The CSS spelling of a generic family.
const fn generic(g: GenericFamily) -> &'static str {
	match g {
		GenericFamily::Serif => "serif",
		GenericFamily::SansSerif => "sans-serif",
		GenericFamily::Monospace => "monospace",
		GenericFamily::Cursive => "cursive",
		GenericFamily::Fantasy => "fantasy",
		GenericFamily::SystemUi => "system-ui",
		GenericFamily::UiMonospace => "ui-monospace",
		GenericFamily::UiSansSerif => "ui-sans-serif",
		GenericFamily::UiSerif => "ui-serif",
		GenericFamily::UiRounded => "ui-rounded",
	}
}

/// Whether a family name serializes unquoted: Chrome quotes every name that
/// is not a single identifier (`"SF Pro Text"`).
fn is_ident(name: &str) -> bool {
	let mut chars = name.chars();
	let start = match chars.next() {
		Some('-') => chars
			.clone()
			.next()
			.is_some_and(|c| c.is_alphabetic() || c == '_' || c == '-'),
		Some(c) => c.is_alphabetic() || c == '_' || !c.is_ascii(),
		None => false,
	};
	start && chars.all(ident_char)
}

/// Computed `font-family`.
fn font_family(style: &ComputedStyle) -> String {
	let Value::FontFamilies(list) = style.get(Property::FontFamily) else {
		return String::new();
	};
	let names: Vec<String> = list
		.iter()
		.map(|family| match family {
			FontFamily::Named(name) if is_ident(name) => name.clone(),
			FontFamily::Named(name) => {
				format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""))
			},
			FontFamily::Generic(g) => generic(*g).to_owned(),
		})
		.collect();
	names.join(", ")
}

/// Computed `font-weight` (the style stage always computes it to a number).
fn font_weight(style: &ComputedStyle) -> String {
	style
		.number(Property::FontWeight)
		.map_or_else(|| "400".to_owned(), num)
}

/// Computed `transform` (Chrome serializes the matrix, origin excluded).
fn transform(style: &ComputedStyle, width: f32, height: f32) -> String {
	let Value::Transforms(list) = style.get(Property::Transform) else {
		return "none".to_owned();
	};
	if list.is_empty() {
		return "none".to_owned();
	}
	let m = css::transform_matrix(list, &style.length_context(0.0), width, height);
	let flat =
		[2, 3, 6, 7, 8, 9, 11, 14].iter().all(|&i| m[i] == 0.0) && m[10] == 1.0 && m[15] == 1.0;
	let parts: Vec<String> = if flat {
		[0, 1, 4, 5, 12, 13].iter().map(|&i| num(m[i])).collect()
	} else {
		m.iter().map(|&v| num(v)).collect()
	};
	format!("{}({})", if flat { "matrix" } else { "matrix3d" }, parts.join(", "))
}

/// Element children of `node` (no text or generated pseudo-element nodes).
fn element_children(doc: &Document, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
	doc.children(node).iter().copied().filter(|&c| {
		let n = doc.node(c);
		!n.is_text() && n.pseudo.is_none()
	})
}

/// The element's tag name.
fn tag_name(doc: &Document, node: NodeId) -> &'static str {
	doc.node(node).tag().map_or_default(|t| t.name())
}

/// `id` attribute text, if non-empty.
fn id_of(doc: &Document, node: NodeId) -> Option<String> {
	doc.attr(node, "id")
		.and_then(|v| v.text())
		.filter(|v| !v.is_empty())
		.map(|v| v.into_owned())
}

/// The class path segment: `tag#id.class.class`.
pub fn segment(doc: &Document, node: NodeId) -> String {
	let mut seg = tag_name(doc, node).to_owned();
	if let Some(id) = id_of(doc, node) {
		seg.push('#');
		seg.push_str(&id);
	}
	for class in &doc.node(node).classes {
		seg.push('.');
		seg.push_str(&class.text());
	}
	seg
}

/// The `nth-of-type` segment of `node` among its element siblings.
fn nth_segment(doc: &Document, node: NodeId) -> String {
	let tag = doc.node(node).tag();
	let n = doc.parent(node).map_or(1, |parent| {
		element_children(doc, parent)
			.take_while(|&c| c != node)
			.filter(|&c| doc.node(c).tag() == tag)
			.count()
			+ 1
	});
	format!("{}:nth-of-type({n})", tag_name(doc, node))
}

/// The class path and nth path of `node` from `<body>` (as the harness
/// builds them while walking).
pub fn paths(doc: &Document, node: NodeId) -> (String, String) {
	let body = doc.body();
	let mut chain = vec![node];
	chain.extend(
		doc.ancestors(node)
			.take_while(|&a| a != body && a != doc.root()),
	);
	chain.reverse();
	let class_path = chain
		.iter()
		.map(|&n| segment(doc, n))
		.collect::<Vec<_>>()
		.join(">");
	let nth_path = chain
		.iter()
		.map(|&n| nth_segment(doc, n))
		.collect::<Vec<_>>()
		.join(">");
	(class_path, nth_path)
}

/// Dumps one element. `doc` must be flushed.
fn element(doc: &Document, node: NodeId, path: String, nth: String) -> Element {
	let r = paint::client_rect(doc, node);
	let n = doc.node(node);
	let style = &n.style.computed;
	let shown = !style.is(Property::Display, Keyword::None)
		&& !style.is(Property::Visibility, Keyword::Hidden)
		&& !style.is(Property::Visibility, Keyword::Collapse);
	Element {
		path,
		nth,
		rect: [r2(r.x), r2(r.y), r2(r.w), r2(r.h)],
		visible: shown && r.w > 0.0 && r.h > 0.0,
		font_family: font_family(style),
		font_size: format!("{}px", num(style.font_size())),
		font_weight: font_weight(style),
		color: color(style.color(Property::Color)),
		background_color: color(style.color(Property::BackgroundColor)),
		opacity: style
			.number(Property::Opacity)
			.map_or_else(|| "1".to_owned(), num),
		transform: transform(style, n.layout.width, n.layout.height),
	}
}

/// Every element with a class under `<body>`, in document order. Flushes
/// style and layout first.
pub fn elements(doc: &mut Document) -> Vec<Element> {
	doc.resolve_styles(doc.body());
	doc.flush();
	let doc = &*doc;
	let mut out = Vec::new();
	let mut stack: Vec<(NodeId, String, String)> = Vec::new();
	let push_children =
		|stack: &mut Vec<(NodeId, String, String)>, parent: NodeId, cp: &str, np: &str| {
			let children: Vec<NodeId> = element_children(doc, parent).collect();
			for &child in children.iter().rev() {
				let seg = segment(doc, child);
				let nth = nth_segment(doc, child);
				let cp = if cp.is_empty() {
					seg
				} else {
					format!("{cp}>{seg}")
				};
				let np = if np.is_empty() {
					nth
				} else {
					format!("{np}>{nth}")
				};
				stack.push((child, cp, np));
			}
		};
	push_children(&mut stack, doc.body(), "", "");
	while let Some((node, cp, np)) = stack.pop() {
		push_children(&mut stack, node, &cp, &np);
		if !doc.node(node).classes.is_empty() {
			out.push(element(doc, node, cp, np));
		}
	}
	out
}

/// Dumps `nodes` (e.g. selector matches), classless ones included.
pub fn elements_of(doc: &mut Document, nodes: &[NodeId]) -> Vec<Element> {
	for &node in nodes {
		doc.resolve_styles(node);
	}
	doc.flush();
	nodes
		.iter()
		.map(|&node| {
			let (cp, np) = paths(doc, node);
			element(doc, node, cp, np)
		})
		.collect()
}

/// The `layout.json` text: the header object with `elements` appended, one
/// element per line (the harness's `dom.json` layout).
pub fn layout_json(header: &Header<'_>, elements: &[Element]) -> String {
	let head = serde_json::to_string(header).unwrap_or_else(|_| "{}".to_owned());
	let head = head.strip_suffix('}').unwrap_or(&head);
	let sep = if head.len() > 1 { "," } else { "" };
	let lines: Vec<String> = elements
		.iter()
		.filter_map(|e| serde_json::to_string(e).ok())
		.collect();
	format!("{head}{sep}\"elements\":[\n{}\n]}}\n", lines.join(",\n"))
}

// ---------------------------------------------------------------------------
// Queries
// ---------------------------------------------------------------------------

/// Every element matching `selector`, in document order.
///
/// # Errors
/// The selector does not parse (the message quotes it).
pub fn query(doc: &mut Document, selector: &str) -> Result<Vec<NodeId>, String> {
	doc.flush();
	doc.query_all(selector)
		.map_err(|e| format!("bad selector `{selector}`: {}", e.message))
}

/// Whether `node`'s border box has area.
fn visible(doc: &mut Document, node: NodeId) -> bool {
	let r = doc.rect(node);
	r.w > 0.0 && r.h > 0.0
}

/// The center of the first visible element matching `selector` (else the
/// first match).
///
/// When the center does not hit the element, it is first centered in its
/// scroll containers, as Playwright scrolls a click or hover target into view.
///
/// # Errors
/// The selector does not parse or matches nothing.
pub fn center_of(doc: &mut Document, selector: &str) -> Result<[f32; 2], String> {
	let nodes = query(doc, selector)?;
	let node = nodes
		.iter()
		.copied()
		.find(|&n| visible(doc, n))
		.or_else(|| nodes.first().copied())
		.ok_or_else(|| format!("no element matches `{selector}`"))?;
	let r = doc.rect(node);
	let hit = paint::hit_test(doc, r.x + r.w / 2.0, r.y + r.h / 2.0);
	if hit.is_some_and(|h| h == node || doc.ancestors(h).any(|a| a == node)) {
		return Ok([r.x + r.w / 2.0, r.y + r.h / 2.0]);
	}
	doc.scroll_into_view(node, ScrollBlock::Center);
	let r = doc.rect(node);
	Ok([r.x + r.w / 2.0, r.y + r.h / 2.0])
}

/// The first element matching `selector` that has a web view
/// ([`Document::embed_web`]): where the scenario's `webview` delivers.
///
/// # Errors
/// The selector does not parse, or none of its matches has a web view.
pub fn web_target(doc: &mut Document, selector: &str) -> Result<NodeId, String> {
	query(doc, selector)?
		.into_iter()
		.find(|&n| doc.web_slot(n).is_some())
		.ok_or_else(|| format!("no element matching `{selector}` has a web view"))
}

/// The document's web views, in the order they were embedded.
///
/// As a window would show them (headless, which has none, reports the same):
/// the element (class path), the address, the title the page reported, whether
/// the app hides it, whether it has keyboard focus, where it shows (`box`,
/// CSS px; `null` while out of sight), its place in the stacking order
/// (`order`, 0 at the back; `null` while out of sight), its corner
/// `radius` (top-left, top-right, bottom-right, bottom-left), the `clip`
/// its ancestors leave (`null`: none), its `alpha`, whether it takes
/// clicks (`interactive`) and the wheel (`wheel`), whether its page shows
/// scrollbars (`scrollbars`), its box-to-viewport
/// `transform` (column-major; `null` for a translation with a uniform
/// scale) and whether that tilts it off the axes (`tilted`), the page
/// `zoom` a uniform scale shows it at (layout kept), the `holes` cut for what
/// floats above it (`box`, `radius`), whether the app froze it (`frozen`) and
/// whether a still stands in for it (`standIn`).
pub fn webviews_json(doc: &mut Document) -> Json {
	let mut layers: Vec<stencil_ui::WebLayer> = Vec::new();
	let mut holes: Vec<stencil_ui::WebHole> = Vec::new();
	doc.web_layers(&mut layers, &mut holes);
	doc.web_slots()
		.iter()
		.map(|s| s.node)
		.map(|node| {
			let slot = doc.web_slot(node).cloned();
			let layer = layers.iter().find(|l| l.node == node);
			let order = layers
				.iter()
				.filter(|l| l.rect.is_some())
				.position(|l| l.node == node && l.rect.is_some());
			let shown = layer.filter(|l| l.rect.is_some());
			let tilted = shown.and_then(|l| l.transform).is_some_and(|m| {
				// Anything but scale and translation: rotation, skew or
				// perspective.
				m[1] != 0.0
					|| m[2] != 0.0
					|| m[3] != 0.0
					|| m[4] != 0.0
					|| m[6] != 0.0
					|| m[7] != 0.0
					|| m[8] != 0.0
					|| m[9] != 0.0
					|| m[11] != 0.0
			});
			json!({
				"element": paths(doc, node).0,
				"url": slot.as_ref().map(|s| &s.url),
				"title": slot.as_ref().map(|s| &s.title),
				"hidden": slot.as_ref().is_some_and(|s| s.hidden),
				"focused": slot.as_ref().is_some_and(|s| s.focused),
				"box": shown.and_then(|l| l.rect),
				"order": order,
				"radius": shown.map(|l| l.radius),
				"clip": shown.and_then(|l| l.clip),
				"alpha": shown.map(|l| l.alpha),
				"interactive": shown.map(|l| l.interactive),
				"wheel": shown.map(|l| l.wheel),
				"scrollbars": shown.map(|l| l.scrollbars),
				"transform": shown.and_then(|l| l.transform).map(|m| m.to_vec()),
				"zoom": shown.map(|l| l.zoom),
				"pageZoom": shown.map(|l| l.page_zoom),
				"tilted": tilted,
				"holes": shown.map_or_else(Vec::new, |l| {
					holes[l.holes.clone()]
						.iter()
						.map(|h| json!({ "box": h.rect, "radius": h.radius }))
						.collect()
				}),
				"frozen": slot.as_ref().is_some_and(|s| s.frozen),
				"standIn": slot.as_ref().is_some_and(|s| s.stand_in),
			})
		})
		.collect()
}

/// The AccessKit request for the scenario's `a11y` `action` with `data` on
/// the first element matching `selector`.
///
/// # Errors
/// The selector does not parse or matches nothing, or a text selection's
/// target is not a text field.
#[cfg(not(target_arch = "wasm32"))]
pub fn a11y_request(
	doc: &mut Document,
	selector: &str,
	action: accesskit::Action,
	data: &crate::scenario::A11yData,
) -> Result<accesskit::ActionRequest, String> {
	use crate::scenario::A11yData;
	let node = query(doc, selector)?
		.first()
		.copied()
		.ok_or_else(|| format!("no element matches `{selector}`"))?;
	let data = match data {
		A11yData::None => None,
		A11yData::Offset(x, y) => {
			Some(accesskit::ActionData::SetScrollOffset(accesskit::Point::new(*x, *y)))
		},
		A11yData::Text(text) => Some(accesskit::ActionData::Value(text.as_str().into())),
		A11yData::Selection(anchor, focus) => {
			let selection = a11y::field_selection(doc, node, *anchor, *focus)
				.ok_or_else(|| format!("`{selector}` is not a text field"))?;
			Some(accesskit::ActionData::SetTextSelection(selection))
		},
	};
	Ok(accesskit::ActionRequest {
		action,
		target_tree: accesskit::TreeId::ROOT,
		target_node: a11y::node_id(node),
		data,
	})
}

/// `dump [selector]`: the layout dump of every classed element, or of the
/// selector's matches.
///
/// # Errors
/// The selector does not parse.
pub fn dump_json(
	doc: &mut Document,
	page: &'static str,
	scenario: &str,
	selector: Option<&str>,
) -> Result<Json, String> {
	let elements = match selector {
		None => elements(doc),
		Some(selector) => {
			let nodes = query(doc, selector)?;
			elements_of(doc, &nodes)
		},
	};
	let header = Header::new(doc, page, scenario, "dump");
	Ok(json!({ "header": header, "elements": elements }))
}

/// `pick x y`: the element hit at a viewport point, with its paths and rect.
pub fn pick_json(doc: &mut Document, x: f32, y: f32) -> Json {
	doc.flush();
	let Some(node) = paint::hit_test(doc, x, y) else {
		return Json::Null;
	};
	let (path, nth) = paths(doc, node);
	let r = paint::client_rect(doc, node);
	json!({ "path": path, "nth": nth, "rect": [r.x, r.y, r.w, r.h] })
}

/// `tree [selector]`: the visible element tree under `<body>` (boxless
/// wrappers skipped, their visible descendants lifted), or the visible
/// elements matching `selector` with their full text.
///
/// # Errors
/// The selector does not parse.
pub fn tree_json(doc: &mut Document, selector: Option<&str>) -> Result<Json, String> {
	if let Some(selector) = selector {
		let mut nodes = query(doc, selector)?;
		nodes.retain(|&n| visible(doc, n));
		let total = nodes.len();
		let list: Vec<Json> = nodes
			.into_iter()
			.take(TREE_LIMIT)
			.map(|n| tree_element(doc, n, true))
			.collect();
		return Ok(json!({ "count": total, "nodes": list }));
	}
	let mut budget = TREE_LIMIT;
	doc.flush();
	let body = doc.body();
	let tree = tree(doc, body, &mut budget);
	Ok(json!({ "tree": tree, "truncated": budget == 0 }))
}

/// The visible children of `node` as tree elements.
fn tree(doc: &mut Document, node: NodeId, budget: &mut usize) -> Vec<Json> {
	let mut out = Vec::new();
	for child in doc.children(node).to_vec() {
		if *budget == 0 {
			break;
		}
		let n = doc.node(child);
		if n.tag().is_none() || n.pseudo.is_some() {
			continue;
		}
		if visible(doc, child) {
			*budget -= 1;
			let mut value = tree_element(doc, child, false);
			let kids = tree(doc, child, budget);
			if !kids.is_empty()
				&& let Some(map) = value.as_object_mut()
			{
				map.insert(String::from("children"), Json::Array(kids));
			}
			out.push(value);
		} else {
			out.extend(tree(doc, child, budget));
		}
	}
	out
}

/// Whether `node` is a text field.
fn is_field(doc: &Document, node: NodeId) -> bool {
	doc.node(node)
		.tag()
		.is_some_and(stencil_ui::Tag::is_text_field)
}

/// One tree element: tag, id, classes, text (its own text nodes, or all
/// text when `deep`), a few attributes, the value of fields and the
/// misspelled words they mark (`misspelled`), focus, its web view's address
/// and title (`web`), rect.
fn tree_element(doc: &mut Document, node: NodeId, deep: bool) -> Json {
	let r = doc.rect(node);
	let n = doc.node(node);
	let mut map = serde_json::Map::new();
	map.insert(String::from("tag"), json!(tag_name(doc, node)));
	if let Some(id) = id_of(doc, node) {
		map.insert(String::from("id"), json!(id));
	}
	let classes: Vec<String> = n.classes.iter().map(|c| c.text().to_string()).collect();
	if !classes.is_empty() {
		map.insert(String::from("class"), json!(classes.join(" ")));
	}
	let text = if deep {
		doc.text_content(node)
	} else {
		n.children
			.iter()
			.filter_map(|&c| match &doc.node(c).kind {
				NodeKind::Text(t) => Some(t.as_str()),
				NodeKind::Element(_) => None,
			})
			.collect::<Vec<_>>()
			.join(" ")
	};
	let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
	if !text.is_empty() {
		map.insert(String::from("text"), json!(text.chars().take(TEXT_LIMIT).collect::<String>()));
	}
	for attr in ["title", "placeholder", "aria-selected", "role", "disabled"] {
		if let Some(v) = doc.attr(node, attr).and_then(|v| v.text()) {
			map.insert(attr.to_owned(), json!(v));
		}
	}
	if is_field(doc, node) {
		map.insert(String::from("value"), json!(doc.input_value(node)));
		let misspelled: Vec<String> = doc.misspellings(node).into_iter().map(|m| m.word).collect();
		if !misspelled.is_empty() {
			map.insert(String::from("misspelled"), json!(misspelled));
		}
	}
	if doc.focused() == Some(node) {
		map.insert(String::from("focused"), json!(true));
	}
	if let Some(slot) = doc.web_slot(node) {
		map.insert(String::from("web"), json!({ "url": slot.url, "title": slot.title }));
	}
	map.insert(String::from("rect"), json!([r.x, r.y, r.w, r.h]));
	Json::Object(map)
}

/// The focused element as `tag#id.class…` (`null` when none).
pub fn focused_json(doc: &Document) -> Json {
	doc.focused()
		.map_or(Json::Null, |node| json!(segment(doc, node)))
}
