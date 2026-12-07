//! Mounts the SVG markup that the live DOM painter can render and animate.

use std::borrow::Cow;

use stencil_encoding::hex;
use stencil_math::Size;
use stencil_svg::{
	units::{parse_href_id, parse_url_id},
	xml,
};

use crate::{Document, NodeId, Tag, css};

/// Largest SVG source accepted by the live mount; hosts can check it before
/// parsing.
pub const MAX_BYTES: usize = 256 * 1024;

/// Why an SVG could not be mounted as live DOM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
	/// The source exceeds [`MAX_BYTES`].
	TooLarge,
	/// The root is not an SVG element or its intrinsic size is invalid.
	InvalidSvg,
	/// The document needs the retained SVG renderer.
	Unsupported,
}

/// Mounts a parsed SVG under `parent`, before `before` or last, returning its
/// root and natural size.
///
/// With `Some(scope)`, IDs and local references get a prefix derived from the
/// scope name; distinct scopes isolate separate copies. With `None`, IDs and
/// references are kept as written for an already isolated document.
/// `tabindex` and namespaced attributes other than `XLink` `href` are not
/// copied.
///
/// # Errors
///
/// Rejects oversized, invalid or unsupported documents before changing the DOM.
/// Embedded CSS and unsupported SVG elements or attributes require a retained
/// drawing.
pub fn mount(
	doc: &mut Document,
	parent: NodeId,
	before: Option<NodeId>,
	source: &xml::Document<'_>,
	scope: Option<&str>,
) -> Result<(NodeId, Size), Error> {
	let input = source.input_text();
	if input.len() > MAX_BYTES {
		return Err(Error::TooLarge);
	}
	let root = source.root_element();
	if live_tag(root) != Some(Tag::Svg) {
		return Err(Error::InvalidSvg);
	}
	if !root
		.descendants()
		.filter(xml::Node::is_element)
		.all(representable)
	{
		return Err(Error::Unsupported);
	}
	let size = stencil_svg::probe(input.as_bytes()).ok_or(Error::InvalidSvg)?;
	let scope = scope.map(scope_prefix);
	let root = build(doc, root, Tag::Svg, scope.as_deref());
	doc.insert_before(parent, root, before);
	Ok((root, size))
}

// Derive the supported vocabulary from the DOM tags used by the live painter;
// XML names are case-sensitive, unlike HTML and CSS type names.
fn live_tag(node: xml::Node<'_, '_>) -> Option<Tag> {
	let name = node.tag_name();
	if !matches!(name.namespace(), None | Some(xml::SVG_NS)) {
		return None;
	}
	Tag::from_name(name.name())
		.filter(|tag| (tag.is_svg_content() || *tag == Tag::Svg) && tag.name() == name.name())
}

// In particular, elements missing from the DOM's SVG tags include `style`,
// `filter`, `image`, `textPath` and `switch`.
fn representable(node: xml::Node<'_, '_>) -> bool {
	live_tag(node).is_some()
		&& !node.attributes().any(|a| {
			matches!(
				(a.namespace(), a.name()),
				(None, "style" | "filter" | "requiredExtensions" | "systemLanguage")
					| (Some(xml::XML_NS), "space")
			)
		})
}

fn build(doc: &mut Document, node: xml::Node<'_, '_>, tag: Tag, scope: Option<&str>) -> NodeId {
	let el = doc.create(tag);
	for a in node.attributes() {
		let name = match (a.namespace(), a.name()) {
			(None, "tabindex") => continue,
			(None, name) => name,
			(Some(xml::XLINK_NS), "href") => "xlink:href",
			_ => continue,
		};
		let value = a.value();
		if name == "class" {
			for class in value.split_ascii_whitespace() {
				doc.add_class(el, class);
			}
		} else {
			let value = match (scope, name) {
				(Some(scope), "id") => format!("{scope}-{value}"),
				(Some(scope), "href" | "xlink:href") => {
					parse_href_id(value).map_or_else(|| value.to_owned(), |id| format!("#{scope}-{id}"))
				},
				(Some(scope), name)
					if value.contains('(')
						&& (name == "marker" || css::svg::presentation_property(name).is_some()) =>
				{
					scope_urls(value, scope)
				},
				_ => value.to_owned(),
			};
			doc.set_attr(el, name, value);
		}
	}
	for child in node.children() {
		if child.is_element() {
			let tag = live_tag(child).expect("validated SVG tag");
			let child = build(doc, child, tag, scope);
			doc.append(el, child);
		} else if matches!(tag, Tag::Text | Tag::Tspan) && child.is_text() {
			doc.append_text(el, child.text().unwrap_or_default());
		}
	}
	el
}

fn scope_prefix(scope: &str) -> Cow<'_, str> {
	// Keep the separator out of the prefix so `(a, b-c)` cannot collide
	// with `(a-b, c)`. Only the encoded form can start with an underscore.
	if scope.bytes().all(|b| b.is_ascii_alphanumeric()) {
		return Cow::Borrowed(scope);
	}
	let mut prefix = String::with_capacity(scope.len() * 2 + 1);
	prefix.push('_');
	hex::encode_into(scope.as_bytes(), &mut prefix);
	Cow::Owned(prefix)
}

fn scope_urls(value: &str, scope: &str) -> String {
	// The usual single fragment needs only one allocation. Compound values,
	// like fill with a fallback color, use CSS tokenization and escaping.
	let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_');
	if let Some(id) = parse_url_id(value)
		&& id.bytes().all(plain)
	{
		return format!("url(#{scope}-{id})");
	}
	css::rewrite_urls(value, &mut |url| parse_href_id(url).map(|id| format!("#{scope}-{id}")))
		.into_owned()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn references_resolve_in_their_own_copy() {
		let source = xml::Document::parse(r##"<svg xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:custom="urn:custom">
<defs><linearGradient id="g"/><path id="p"/></defs>
<path fill="URL( '#g' )" stroke="url(#g) currentColor" data-value="url(#g)" tabindex="0" custom:value="discarded"/>
<use href=" #p "/><use xlink:href="#p"/>
</svg>"##)
		.unwrap();
		let mut doc = Document::new();
		let body = doc.body();
		let last = doc.create(Tag::Div);
		doc.append(body, last);
		let (first, _) = mount(&mut doc, body, Some(last), &source, Some("a")).unwrap();
		let (second, _) = mount(&mut doc, body, Some(last), &source, Some("b")).unwrap();
		assert_eq!(doc.children(body), [first, second, last]);
		for (root, scope) in [(first, "a"), (second, "b")] {
			let [defs, path, use_href, use_xlink] = doc.children(root) else {
				panic!("SVG children")
			};
			let [gradient, target] = doc.children(*defs) else {
				panic!("SVG definitions")
			};
			let attr = |node, name| {
				doc.attr(node, name)
					.and_then(crate::AttrValue::text)
					.unwrap()
			};
			let fill = attr(*path, "fill");
			let paint = parse_url_id(&fill).unwrap();
			assert_eq!(paint, format!("{scope}-g"));
			assert_eq!(doc.query_all_in(root, &format!("#{paint}")).unwrap(), [*gradient]);
			let Ok(css::Value::PaintUrl(stroke)) =
				css::parse_value(css::Property::Stroke, &attr(*path, "stroke"))
			else {
				panic!("stroke keeps its paint server and fallback");
			};
			assert_eq!(*stroke, (format!("#{paint}"), css::PaintFallback::CurrentColor));
			for (node, name) in [(*use_href, "href"), (*use_xlink, "xlink:href")] {
				let href = attr(node, name);
				let id = parse_href_id(&href).unwrap();
				assert_eq!(id, format!("{scope}-p"));
				assert_eq!(doc.query_all_in(root, &href).unwrap(), [*target]);
				assert_eq!(doc.query_all(&href).unwrap(), [*target]);
			}
			assert_eq!(attr(*path, "data-value"), "url(#g)");
			assert!(doc.attr(*path, "tabindex").is_none());
			assert!(doc.attr(*path, "value").is_none());
		}
	}

	#[test]
	fn scope_and_source_id_cannot_be_confused() {
		let source = xml::Document::parse("<svg><path id='b-c'/><path id='c'/></svg>").unwrap();
		let mut doc = Document::new();
		let body = doc.body();
		let (first, _) = mount(&mut doc, body, None, &source, Some("a")).unwrap();
		let (second, _) = mount(&mut doc, body, None, &source, Some("a-b")).unwrap();
		let id = |node| {
			doc.attr(node, "id")
				.and_then(crate::AttrValue::text)
				.unwrap()
		};
		assert_ne!(id(doc.children(first)[0]), id(doc.children(second)[1]));
	}

	#[test]
	fn unsupported_markup_does_not_change_the_document() {
		let mut doc = Document::new();
		let body = doc.body();
		let before = doc.nodes.len();
		for unsupported in [
			"<style>rect { fill: red; }</style>",
			"<rect style='fill:red'/>",
			"<rect filter='url(#f)'/>",
			"<defs><filter id='f'/></defs>",
			"<image/>",
			"<text><textPath>caption</textPath></text>",
			"<switch/>",
			"<foreign:g xmlns:foreign='urn:other'/>",
		] {
			let input = format!("<svg><g><path/>{unsupported}</g></svg>");
			let source = xml::Document::parse(&input).unwrap();
			assert_eq!(mount(&mut doc, body, None, &source, None), Err(Error::Unsupported));
			assert!(doc.children(body).is_empty());
			assert_eq!(doc.nodes.len(), before);
		}
	}

	#[test]
	fn natural_size_uses_the_probe_rules() {
		let mut doc = Document::new();
		let body = doc.body();
		for input in [
			"<svg viewBox='10,20,80,40'/>",
			"<svg width='50%' viewBox='0 0 80 40'/>",
			"<svg width='2in' height='1in' viewBox='0 0 90 90'/>",
			"<svg/>",
		] {
			let source = xml::Document::parse(input).unwrap();
			let (_, size) = mount(&mut doc, body, None, &source, None).unwrap();
			assert_eq!(Some(size), stencil_svg::probe(input.as_bytes()));
		}
	}
}
