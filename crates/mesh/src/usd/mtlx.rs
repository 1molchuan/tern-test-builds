//! `MaterialX` documents (`.mtlx`) as USD layers, the way USD's `usdMtlx`
//! file format plugin presents them: `/MaterialX/Materials/<material>`
//! Material prims (what stages reference, `@look.mtlx@</MaterialX/Materials>`)
//! whose `outputs:mtlx:surface` connects to the surface shader node. Each
//! material holds copies of the nodes and node graphs it uses, so it reads
//! the same through a reference to the Materials scope: nodes become
//! `Shader` prims with `info:id` set to their node definition
//! (`ND_standard_surface_surfaceshader`, `ND_image_color3`), node graphs
//! `NodeGraph` prims with their outputs, and inputs become `inputs:*`
//! attributes holding values (file names behind their `fileprefix`) or
//! connections (`nodename`, `nodegraph`/`output`, `interfacename`).

use quick_xml::{Reader, XmlVersion, events::Event};

use super::layer::{Layer, ListOp, Names, Value, set_field};
use crate::Error;

/// Most elements a document may hold (hostile input).
const MAX_ELEMENTS: usize = 1 << 20;

/// Deepest element nesting read.
const MAX_NESTING: usize = 64;

/// Whether `bytes` look like an XML document (a `MaterialX` layer).
pub fn sniff(bytes: &[u8]) -> bool {
	let text = bytes
		.strip_prefix(b"\xef\xbb\xbf")
		.unwrap_or(bytes)
		.trim_ascii_start();
	text.starts_with(b"<?xml") || text.starts_with(b"<materialx")
}

/// One XML element.
struct Element {
	/// Tag name.
	tag:      String,
	/// Attributes in order.
	attrs:    Vec<(String, String)>,
	/// Child elements in order.
	children: Vec<usize>,
}

impl Element {
	/// Attribute `key`.
	fn attr(&self, key: &str) -> Option<&str> {
		self
			.attrs
			.iter()
			.find(|(k, _)| k == key)
			.map(|(_, v)| v.as_str())
	}
}

/// Parses a `MaterialX` document into a layer.
pub fn parse(src: &[u8], names: &mut Names) -> Result<Layer, Error> {
	let elements = read(src)?;
	let Some(root) = elements.first().filter(|e| e.tag == "materialx") else {
		return Err(Error::Malformed(stencil_i18n::tr!("error.mtlx_no_materialx_root").into_owned()));
	};
	let mut doc = Doc {
		elements: &elements,
		names,
		layer: Layer::default(),
		prefix: root.attr("fileprefix").unwrap_or("").to_owned(),
	};
	let top = doc.layer.child(0, doc.names.intern("MaterialX"));
	define(&mut doc.layer, top, "Scope");
	let materials = doc.layer.child(top, doc.names.intern("Materials"));
	define(&mut doc.layer, materials, "Scope");
	set_field(&mut doc.layer.specs[0].fields, "defaultPrim", Value::Token("MaterialX".into()));
	for &m in &root.children {
		let element = &elements[m];
		if element.tag == "surfacematerial" || element.attr("type") == Some("material") {
			doc.material(m, materials);
		}
	}
	Ok(doc.layer)
}

/// Reads the element tree (element 0 the root).
fn read(src: &[u8]) -> Result<Vec<Element>, Error> {
	let text = std::str::from_utf8(src.strip_prefix(b"\xef\xbb\xbf").unwrap_or(src))
		.map_err(|_| Error::Malformed(stencil_i18n::tr!("error.mtlx_not_utf_8").into_owned()))?;
	let mut reader = Reader::from_str(text);
	let mut elements: Vec<Element> = Vec::new();
	let mut open: Vec<usize> = Vec::new();
	loop {
		let event = reader.read_event().map_err(|error| {
			Error::Malformed(stencil_i18n::tr!("error.mtlx", error = error.to_string()))
		})?;
		let (start, empty) = match &event {
			Event::Start(start) => (start, false),
			Event::Empty(start) => (start, true),
			Event::End(_) => {
				open.pop();
				continue;
			},
			Event::Eof => break,
			_ => continue,
		};
		if elements.len() >= MAX_ELEMENTS || open.len() >= MAX_NESTING {
			return Err(Error::Malformed(
				stencil_i18n::tr!("error.mtlx_too_many_elements").into_owned(),
			));
		}
		let tag = start.local_name().as_ref().to_owned();
		let mut attrs = Vec::new();
		for attr in start.attributes().flatten() {
			let key = attr.key.local_name().as_ref().to_owned();
			let value = attr
				.normalized_value(XmlVersion::Implicit1_0)
				.map_or_else(|_| attr.value.to_string(), |v| v.into_owned());
			attrs.push((key, value));
		}
		let id = elements.len();
		elements.push(Element { tag, attrs, children: Vec::new() });
		if let Some(&parent) = open.last() {
			elements[parent].children.push(id);
		} else if id != 0 {
			// A second root: ignored.
			elements.pop();
			continue;
		}
		if !empty {
			open.push(id);
		}
	}
	Ok(elements)
}

/// Marks spec `id` a complete `def` of `type_name`.
fn define(layer: &mut Layer, id: u32, type_name: &str) {
	let spec = &mut layer.specs[id as usize];
	set_field(&mut spec.fields, "specifier", Value::Token("def".into()));
	set_field(&mut spec.fields, "typeName", Value::Token(type_name.into()));
	spec.complete = true;
}

/// The document being translated.
struct Doc<'e, 'n> {
	/// Its elements.
	elements: &'e [Element],
	/// The stage's names.
	names:    &'n mut Names,
	/// The layer built.
	layer:    Layer,
	/// The document's `fileprefix`.
	prefix:   String,
}

/// Where a node's connections point: the prim holding its siblings, and
/// the material holding top-level node graphs.
#[derive(Clone)]
struct Scope {
	/// Spec of the prim holding the sibling nodes.
	spec:     u32,
	/// Its path.
	path:     String,
	/// Spec of the material.
	material: u32,
	/// The material's path.
	root:     String,
	/// The node graph's elements (None: the document's top level).
	graph:    Option<usize>,
	/// The file prefix in effect.
	prefix:   String,
}

impl Doc<'_, '_> {
	/// The top-level element named `name`.
	fn top(&self, name: &str) -> Option<usize> {
		self.elements[0]
			.children
			.iter()
			.copied()
			.find(|&c| self.elements[c].attr("name") == Some(name))
	}

	/// The child of `parent` (an element) named `name`.
	fn named_child(&self, parent: usize, name: &str) -> Option<usize> {
		self.elements[parent]
			.children
			.iter()
			.copied()
			.find(|&c| self.elements[c].attr("name") == Some(name))
	}

	/// The material element `m` as a Material prim under `parent`.
	fn material(&mut self, m: usize, parent: u32) {
		let elements = self.elements;
		let element = &elements[m];
		let Some(name) = element.attr("name") else {
			return;
		};
		let id = self.layer.child(parent, self.names.intern(name));
		define(&mut self.layer, id, "Material");
		let root = format!("/MaterialX/Materials/{name}");
		let scope = Scope {
			spec:     id,
			path:     root.clone(),
			material: id,
			root:     root.clone(),
			graph:    None,
			prefix:   self.prefix_of(m, &self.prefix),
		};
		for &input in &element.children {
			let input = &elements[input];
			if input.tag != "input" {
				continue;
			}
			let output = match input.attr("name") {
				Some("surfaceshader") => "outputs:mtlx:surface",
				Some("displacementshader") => "outputs:mtlx:displacement",
				Some("volumeshader") => "outputs:mtlx:volume",
				_ => continue,
			};
			let Some(node) = input.attr("nodename") else {
				continue;
			};
			if !self.ensure_node(&scope, node) {
				continue;
			}
			let target =
				format!("{root}/{node}.outputs:{}", input.attr("output").unwrap_or("surface"));
			self.connect(id, output, "token", target);
		}
	}

	/// The `fileprefix` in effect inside element `e` given the outer one.
	fn prefix_of(&self, e: usize, outer: &str) -> String {
		self.elements[e]
			.attr("fileprefix")
			.unwrap_or(outer)
			.to_owned()
	}

	/// Copies sibling node `name` of `scope` into the scope's prim (once);
	/// false when there is no such node.
	fn ensure_node(&mut self, scope: &Scope, name: &str) -> bool {
		let key = self.names.intern(name);
		if self.layer.children.contains_key(&(scope.spec, key)) {
			return true;
		}
		let found = match scope.graph {
			Some(graph) => self.named_child(graph, name),
			None => self.top(name),
		};
		let Some(e) = found else {
			return false;
		};
		if self.elements[e].tag == "nodegraph" {
			return false;
		}
		self.node(e, scope, key);
		true
	}

	/// Copies the top-level node graph `name` into the scope's material
	/// (once); false when there is no such graph.
	fn ensure_graph(&mut self, scope: &Scope, name: &str) -> bool {
		let key = self.names.intern(name);
		if self.layer.children.contains_key(&(scope.material, key)) {
			return true;
		}
		let Some(g) = self
			.top(name)
			.filter(|&g| self.elements[g].tag == "nodegraph")
		else {
			return false;
		};
		let id = self.layer.child(scope.material, key);
		define(&mut self.layer, id, "NodeGraph");
		let path = format!("{}/{name}", scope.root);
		let inner = Scope {
			spec:     id,
			path:     path.clone(),
			material: scope.material,
			root:     scope.root.clone(),
			graph:    Some(g),
			prefix:   self.prefix_of(g, &self.prefix),
		};
		let elements = self.elements;
		for &c in &elements[g].children {
			let child = &elements[c];
			match child.tag.as_str() {
				"input" => self.input(id, child, &inner),
				"output" => {
					let (Some(out), Some(node)) = (child.attr("name"), child.attr("nodename")) else {
						continue;
					};
					if !self.ensure_node(&inner, node) {
						continue;
					}
					let target =
						format!("{path}/{node}.outputs:{}", child.attr("output").unwrap_or("out"));
					let ty = child.attr("type").unwrap_or("float");
					self.connect(id, &format!("outputs:{out}"), ty, target);
				},
				_ => {},
			}
		}
		true
	}

	/// Node element `e` as a Shader prim named `key` in `scope`.
	fn node(&mut self, e: usize, scope: &Scope, key: u32) {
		let elements = self.elements;
		let element = &elements[e];
		let id = self.layer.child(scope.spec, key);
		define(&mut self.layer, id, "Shader");
		let nodedef = element.attr("nodedef").map_or_else(
			|| format!("ND_{}_{}", element.tag, element.attr("type").unwrap_or("float")),
			str::to_owned,
		);
		let spec = self.layer.specs[id as usize].property_mut("info:id");
		set_field(&mut spec.fields, "typeName", Value::Token("token".into()));
		set_field(&mut spec.fields, "default", Value::Token(nodedef.into()));
		let inner = Scope { prefix: self.prefix_of(e, &scope.prefix), ..scope.clone() };
		for &c in &element.children {
			let child = &elements[c];
			if child.tag == "input" {
				self.input(id, child, &inner);
			}
		}
	}

	/// An `<input>` of the prim `id` (a node or node graph in `scope`).
	fn input(&mut self, id: u32, input: &Element, scope: &Scope) {
		let Some(name) = input.attr("name") else {
			return;
		};
		let ty = input.attr("type").unwrap_or("float");
		let attr = format!("inputs:{name}");
		let output = input.attr("output");
		if let Some(node) = input.attr("nodename") {
			if self.ensure_node(scope, node) {
				let target = format!("{}/{node}.outputs:{}", scope.path, output.unwrap_or("out"));
				self.connect(id, &attr, ty, target);
			}
			return;
		}
		if let Some(graph) = input.attr("nodegraph") {
			if self.ensure_graph(scope, graph) {
				let target = format!("{}/{graph}.outputs:{}", scope.root, output.unwrap_or("out"));
				self.connect(id, &attr, ty, target);
			}
			return;
		}
		if let Some(interface) = input.attr("interfacename")
			&& scope.graph.is_some()
		{
			self.connect(id, &attr, ty, format!("{}.inputs:{interface}", scope.path));
			return;
		}
		let Some(text) = input.attr("value") else {
			return;
		};
		let prefix = input.attr("fileprefix").unwrap_or(&scope.prefix);
		let value = value(ty, text, prefix);
		let prop = self.layer.specs[id as usize].property_mut(&attr);
		set_field(&mut prop.fields, "typeName", Value::Token(usd_type(ty).into()));
		set_field(&mut prop.fields, "default", value);
	}

	/// Connects attribute `attr` of prim `id` to `target`.
	fn connect(&mut self, id: u32, attr: &str, ty: &str, target: String) {
		let prop = self.layer.specs[id as usize].property_mut(attr);
		set_field(&mut prop.fields, "typeName", Value::Token(usd_type(ty).into()));
		let op = ListOp { explicit: Some(vec![target.into()]), ..ListOp::default() };
		set_field(&mut prop.fields, "connectionPaths", Value::PathOp(op));
	}
}

/// The USD type name of a `MaterialX` type.
fn usd_type(ty: &str) -> &'static str {
	match ty {
		"integer" => "int",
		"boolean" => "bool",
		"color3" => "color3f",
		"color4" => "color4f",
		"vector2" => "float2",
		"vector3" => "float3",
		"vector4" => "float4",
		"filename" => "asset",
		"string" => "string",
		"float" => "float",
		_ => "token",
	}
}

/// The value of a `MaterialX` input of type `ty` written `text`.
fn value(ty: &str, text: &str, prefix: &str) -> Value {
	let numbers = || {
		text
			.split(',')
			.filter_map(|n| n.trim().parse::<f64>().ok())
			.collect::<Vec<_>>()
	};
	match ty {
		"float" => text
			.trim()
			.parse::<f64>()
			.map_or(Value::Blocked, Value::Real),
		"integer" => text
			.trim()
			.parse::<i64>()
			.map_or(Value::Blocked, Value::Int),
		"boolean" => Value::Bool(text.trim() == "true"),
		"color3" | "color4" | "vector2" | "vector3" | "vector4" | "matrix33" | "matrix44" => {
			Value::Tuple(numbers())
		},
		"filename" => Value::Asset(format!("{prefix}{}", text.trim()).into()),
		_ => Value::Token(text.into()),
	}
}
