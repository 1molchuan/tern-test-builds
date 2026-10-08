//! VRML97 syntax: a lexer over the UTF-8 bytes and a parser into a generic
//! node tree (`Node`s with named field `Value`s), with `DEF`/`USE`
//! resolved to shared nodes.
//!
//! Only the node types the scene evaluation reads keep their fields; other
//! nodes keep just their type (their bodies are skipped, brace-balanced).
//! `ROUTE` and `EXTERNPROTO` statements are skipped wherever they appear
//! (instances of an external prototype count as unknown nodes), as are X3D
//! ClassicVRML's `PROFILE`, `COMPONENT`, `META` and `UNIT` statements (without
//! counting).
//!
//! `PROTO` declarations keep their interface (field defaults) and the bytes
//! of their body. An instance reads its field values, then the body is parsed
//! again with those values in scope: a field written `name IS field` takes
//! the instance's value, and prototypes declared in the body are scoped to
//! it. The instance is the body's first node. `DEF`/`USE` names are scoped
//! (VRML97 §4.8.4): each instance body and each interface's default values
//! have their own namespace, and `USE` looks only there, never outside.
//! Instancing is bounded (depth and count, checked before the instance's
//! arguments are read, and bytes re-read) against recursive, nested and
//! exponential prototypes.
//!
//! Field values are bounded in aggregate (`MAX_VALUES` numbers, strings and
//! nodes, counting values `IS` copies): past it fields are dropped (node lists
//! keep the nodes before it), each counted in `skipped`. A malformed number
//! drops its whole field (counted) rather than shifting the tuples after it.
//!
//! A partial input drops a token that touches its end (a number may still be
//! growing) and leaves the nodes and lists still open unclosed
//! (`Node::closed`, `Value::Nums` flag); a prototype instance or declaration
//! still open gives nothing. A complete input tolerates missing closers at its
//! end, counting each in `skipped`.

use std::rc::Rc;

use rustc_hash::FxHashMap;

use crate::Input;

/// Nesting deeper than this is skipped (stack safety on hostile input).
pub const MAX_DEPTH: usize = 200;
/// Most prototype instances a file creates.
const MAX_INSTANCES: usize = 1 << 17;
/// Most prototype body bytes a file re-reads for its instances.
const MAX_INSTANCED_BYTES: usize = 1 << 26;
/// Most field values (numbers, strings by 8 bytes, nodes) a file holds,
/// counting those `IS` copies.
const MAX_VALUES: usize = 1 << 27;

/// Node types whose fields are read.
const READ: &[&[u8]] = &[
	b"Transform",
	b"Group",
	b"Anchor",
	b"Billboard",
	b"Collision",
	b"Switch",
	b"LOD",
	b"Shape",
	b"Appearance",
	b"Material",
	b"ImageTexture",
	b"PixelTexture",
	b"TextureTransform",
	b"Inline",
	b"Box",
	b"Sphere",
	b"Cylinder",
	b"Cone",
	b"IndexedFaceSet",
	b"IndexedLineSet",
	b"PointSet",
	b"ElevationGrid",
	b"Extrusion",
	b"Coordinate",
	b"Color",
	b"Normal",
	b"TextureCoordinate",
	b"Viewpoint",
];

/// Standard VRML97 node types that draw nothing here (lights, views,
/// sensors, interpolators, scripts …): skipped without counting.
const SILENT: &[&[u8]] = &[
	b"AudioClip",
	b"Background",
	b"ColorInterpolator",
	b"CoordinateInterpolator",
	b"CylinderSensor",
	b"DirectionalLight",
	b"Fog",
	b"FontStyle",
	b"MovieTexture",
	b"NavigationInfo",
	b"NormalInterpolator",
	b"OrientationInterpolator",
	b"PlaneSensor",
	b"PointLight",
	b"PositionInterpolator",
	b"ProximitySensor",
	b"ScalarInterpolator",
	b"Script",
	b"Sound",
	b"SphereSensor",
	b"SpotLight",
	b"TimeSensor",
	b"TouchSensor",
	b"VisibilitySensor",
	b"WorldInfo",
];

/// A token; words, numbers and strings borrow the input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tok<'a> {
	/// `{`
	Open,
	/// `}`
	Close,
	/// `[`
	ListOpen,
	/// `]`
	ListClose,
	/// An identifier (or `TRUE`, `FALSE`, `NULL`, a keyword).
	Word(&'a [u8]),
	/// A number as written.
	Num(&'a [u8]),
	/// A string's raw contents (escapes not yet resolved).
	Str(&'a [u8]),
}

/// Splits the input into tokens, with two tokens of lookahead.
struct Lexer<'a> {
	/// The input.
	bytes:   &'a [u8],
	/// The next unread byte.
	pos:     usize,
	/// Drop a token cut by the end of the input.
	partial: bool,
	/// Tokens read ahead.
	ahead:   [Option<Tok<'a>>; 2],
	/// Where each token read ahead starts.
	starts:  [usize; 2],
	/// How many of `ahead` are filled.
	filled:  usize,
	/// Where the token [`Lexer::lex`] returned last starts.
	start:   usize,
	/// Where the token consumed last starts.
	last:    usize,
}

impl<'a> Lexer<'a> {
	/// A lexer at the start of `bytes`.
	const fn new(bytes: &'a [u8], partial: bool) -> Self {
		Self {
			bytes,
			pos: 0,
			partial,
			ahead: [None; 2],
			starts: [0; 2],
			filled: 0,
			start: 0,
			last: 0,
		}
	}

	/// Where the next token (or the whitespace before it) starts.
	const fn mark(&self) -> usize {
		if self.filled > 0 {
			self.starts[0]
		} else {
			self.pos
		}
	}

	/// The token `k` (0 or 1) positions ahead.
	fn peek_at(&mut self, k: usize) -> Option<Tok<'a>> {
		while self.filled <= k {
			let tok = self.lex()?;
			self.ahead[self.filled] = Some(tok);
			self.starts[self.filled] = self.start;
			self.filled += 1;
		}
		self.ahead[k]
	}

	/// The next token, not consumed.
	fn peek(&mut self) -> Option<Tok<'a>> {
		self.peek_at(0)
	}

	/// Consumes the next token.
	fn next(&mut self) -> Option<Tok<'a>> {
		if self.filled == 0 {
			let tok = self.lex();
			self.last = self.start;
			return tok;
		}
		let tok = self.ahead[0];
		self.last = self.starts[0];
		self.ahead = [self.ahead[1], None];
		self.starts = [self.starts[1], 0];
		self.filled -= 1;
		tok
	}

	/// Reads one token from the bytes.
	fn lex(&mut self) -> Option<Tok<'a>> {
		let b = self.bytes;
		loop {
			while self.pos < b.len() && (b[self.pos].is_ascii_whitespace() || b[self.pos] == b',') {
				self.pos += 1;
			}
			let c = *b.get(self.pos)?;
			self.start = self.pos;
			let tok = match c {
				b'#' => {
					let rest = &b[self.pos..];
					self.pos += rest
						.iter()
						.position(|&c| c == b'\n' || c == b'\r')
						.unwrap_or(rest.len());
					continue;
				},
				b'{' => Tok::Open,
				b'}' => Tok::Close,
				b'[' => Tok::ListOpen,
				b']' => Tok::ListClose,
				b'"' => {
					let start = self.pos + 1;
					let mut i = start;
					while i < b.len() && b[i] != b'"' {
						i += if b[i] == b'\\' { 2 } else { 1 };
					}
					if i >= b.len() {
						self.pos = b.len();
						return (!self.partial).then_some(Tok::Str(&b[start.min(b.len())..]));
					}
					self.pos = i + 1;
					return Some(Tok::Str(&b[start..i]));
				},
				_ => {
					let start = self.pos;
					let len = b[start..]
						.iter()
						.position(|&c| {
							c.is_ascii_whitespace()
								|| matches!(c, b',' | b'{' | b'}' | b'[' | b']' | b'"' | b'#')
						})
						.unwrap_or(b.len() - start);
					self.pos = start + len;
					if self.pos == b.len() && self.partial {
						return None;
					}
					let word = &b[start..self.pos];
					return Some(if matches!(c, b'0'..=b'9' | b'+' | b'-' | b'.') {
						Tok::Num(word)
					} else {
						Tok::Word(word)
					});
				},
			};
			self.pos += 1;
			return Some(tok);
		}
	}
}

/// A number token's value: decimal, float or `0x` hex; None when malformed
/// or not finite.
fn number(token: &[u8]) -> Option<f64> {
	let (negative, digits) = match token.split_first() {
		Some((b'-', rest)) => (true, rest),
		Some((b'+', rest)) => (false, rest),
		_ => (false, token),
	};
	let value = if let Some(hex) = digits
		.strip_prefix(b"0x")
		.or_else(|| digits.strip_prefix(b"0X"))
	{
		let hex = std::str::from_utf8(hex).ok()?;
		let v = u64::from_str_radix(hex, 16).ok()? as f64;
		if negative { -v } else { v }
	} else {
		std::str::from_utf8(token).ok()?.parse::<f64>().ok()?
	};
	value.is_finite().then_some(value)
}

/// A string token's text, `\x` escapes resolved to `x`.
fn string(raw: &[u8]) -> String {
	let mut out = Vec::with_capacity(raw.len());
	let mut i = 0;
	while i < raw.len() {
		if raw[i] == b'\\' && i + 1 < raw.len() {
			i += 1;
		}
		out.push(raw[i]);
		i += 1;
	}
	String::from_utf8_lossy(&out).into_owned()
}

/// A parsed node: its type and the fields read.
#[derive(Debug)]
pub struct Node<'a> {
	/// The node type (`Transform`, `Shape` …).
	pub kind:   &'a [u8],
	/// The `DEF` name, if any.
	pub def:    Option<&'a [u8]>,
	/// Fields in order (a repeated field: the last wins).
	pub fields: Vec<(&'a [u8], Value<'a>)>,
	/// Whether its `}` arrived (a complete input counts as arrived).
	pub closed: bool,
}

/// A field value.
#[derive(Clone, Debug)]
pub enum Value<'a> {
	/// Numbers, and whether the list (or run) was complete.
	Nums(Vec<f64>, bool),
	/// Strings.
	Strs(Vec<String>),
	/// `TRUE`/`FALSE`.
	Bool(bool),
	/// One node, or `NULL`.
	Node(Option<Rc<Node<'a>>>),
	/// A node list.
	Nodes(Vec<Rc<Node<'a>>>),
}

impl Value<'_> {
	/// What it costs against `MAX_VALUES`.
	fn size(&self) -> usize {
		match self {
			Self::Nums(v, _) => v.len(),
			Self::Strs(v) => v.iter().map(|s| string_cost(s.len())).sum(),
			Self::Bool(_) | Self::Node(_) => 1,
			Self::Nodes(v) => v.len(),
		}
	}
}

/// What a string of `len` bytes costs against `MAX_VALUES`.
const fn string_cost(len: usize) -> usize {
	1 + len / 8
}

impl<'a> Node<'a> {
	/// The value of field `name`.
	fn get(&self, name: &[u8]) -> Option<&Value<'a>> {
		self
			.fields
			.iter()
			.rev()
			.find(|(n, _)| *n == name)
			.map(|(_, v)| v)
	}

	/// Whether field `name` was given.
	pub fn has(&self, name: &[u8]) -> bool {
		self.get(name).is_some()
	}

	/// Whether it is of type `kind`.
	pub fn is(&self, kind: &[u8]) -> bool {
		self.kind == kind
	}

	/// The numbers of field `name` and whether they were complete (an absent
	/// field is an empty complete list).
	pub fn nums(&self, name: &[u8]) -> (&[f64], bool) {
		match self.get(name) {
			Some(Value::Nums(v, closed)) => (v, *closed),
			_ => (&[], true),
		}
	}

	/// The first `N` numbers of field `name` as `f32`, or `default` when it
	/// has fewer.
	pub fn floats<const N: usize>(&self, name: &[u8], default: [f32; N]) -> [f32; N] {
		match self.nums(name).0 {
			v if v.len() >= N => std::array::from_fn(|i| v[i] as f32),
			_ => default,
		}
	}

	/// The number of field `name`, or `default`.
	pub fn float(&self, name: &[u8], default: f32) -> f32 {
		self.floats(name, [default])[0]
	}

	/// The integer of field `name`, or `default`.
	pub fn int(&self, name: &[u8], default: i64) -> i64 {
		match self.nums(name).0.first() {
			Some(&v) if v.fract() == 0.0 && v.abs() < 1e15 => v as i64,
			_ => default,
		}
	}

	/// The boolean of field `name`, or `default`.
	pub fn flag(&self, name: &[u8], default: bool) -> bool {
		match self.get(name) {
			Some(Value::Bool(b)) => *b,
			_ => default,
		}
	}

	/// The strings of field `name`.
	pub fn strs(&self, name: &[u8]) -> &[String] {
		match self.get(name) {
			Some(Value::Strs(v)) => v,
			_ => &[],
		}
	}

	/// The nodes of field `name` (one for an `SFNode`, none for `NULL`).
	pub fn children(&self, name: &[u8]) -> &[Rc<Self>] {
		match self.get(name) {
			Some(Value::Node(Some(node))) => std::slice::from_ref(node),
			Some(Value::Nodes(nodes)) => nodes,
			_ => &[],
		}
	}

	/// The (first) node of field `name`.
	pub fn child(&self, name: &[u8]) -> Option<&Self> {
		self.children(name).first().map(|n| &**n)
	}
}

/// The parsed file.
pub struct Parsed<'a> {
	/// Top-level nodes in order.
	pub roots:   Vec<Rc<Node<'a>>>,
	/// Constructs skipped: unknown node types, `Text`, stray tokens, `USE` of
	/// an unknown name, malformed or over-budget fields, closers missing at
	/// the end of a complete input.
	pub skipped: usize,
}

/// Parses VRML97 `bytes`.
pub fn parse(bytes: &[u8], input: Input) -> Parsed<'_> {
	parse_limited(bytes, input, MAX_VALUES)
}

/// [`parse`] holding at most `max_values` field values.
fn parse_limited(bytes: &[u8], input: Input, max_values: usize) -> Parsed<'_> {
	let mut parser = Parser {
		lex: Lexer::new(bytes, input == Input::Partial),
		defs: vec![FxHashMap::default()],
		protos: Vec::new(),
		env: Env::default(),
		skipped: 0,
		complete: input == Input::Complete,
		depth: 0,
		instances: 0,
		reread: 0,
		values: 0,
		max_values,
	};
	let mut roots = Vec::new();
	while let Some(tok) = parser.lex.peek() {
		match tok {
			Tok::Word(_) => roots.extend(parser.statement()),
			Tok::Open | Tok::ListOpen => {
				parser.lex.next();
				parser.skip_balanced();
				parser.skipped += 1;
			},
			_ => {
				parser.lex.next();
				parser.skipped += 1;
			},
		}
	}
	Parsed { roots, skipped: parser.skipped }
}

/// A prototype's interface: each field's (or event's) name and default
/// value (None for events).
type Interface<'a> = Vec<(&'a [u8], Option<Value<'a>>)>;

/// A `PROTO` declaration.
#[derive(Debug)]
struct Proto<'a> {
	/// Fields with their defaults.
	fields: Interface<'a>,
	/// The body between its braces, parsed again per instance.
	body:   &'a [u8],
}

/// The field values of the prototype instance whose body is being parsed.
#[derive(Default)]
struct Env<'a> {
	/// The prototype (None outside any body).
	proto: Option<Rc<Proto<'a>>>,
	/// Values the instance gave (the last of a repeated field wins).
	args:  Interface<'a>,
}

impl<'a> Env<'a> {
	/// The value field `name` is bound to (None inside: an event, or no
	/// value); None when the prototype has no such field.
	#[expect(
		clippy::option_option,
		reason = "absent field and valueless field (an event) are distinct outcomes"
	)]
	fn lookup(&self, name: &[u8]) -> Option<Option<&Value<'a>>> {
		if let Some((_, value)) = self.args.iter().rev().find(|(field, _)| *field == name) {
			return Some(value.as_ref());
		}
		let proto = self.proto.as_ref()?;
		let (_, value) = proto.fields.iter().find(|(field, _)| *field == name)?;
		Some(value.as_ref())
	}
}

/// Parse state.
struct Parser<'a> {
	/// The tokens (of the file, or of the body being instanced).
	lex:        Lexer<'a>,
	/// `DEF` names: the file's, then one scope per prototype body or
	/// interface being parsed; `USE` looks only in the last.
	defs:       Vec<FxHashMap<&'a [u8], Rc<Node<'a>>>>,
	/// Prototypes in scope, later declarations last.
	protos:     Vec<(&'a [u8], Rc<Proto<'a>>)>,
	/// The field values of the instance whose body is being parsed.
	env:        Env<'a>,
	/// Constructs skipped.
	skipped:    usize,
	/// The input is complete.
	complete:   bool,
	/// Current nesting.
	depth:      usize,
	/// Prototype instances created.
	instances:  usize,
	/// Prototype body bytes re-read.
	reread:     usize,
	/// Field values held (`MAX_VALUES`).
	values:     usize,
	/// The most field values it may hold.
	max_values: usize,
}

impl<'a> Parser<'a> {
	/// The input ended inside an open construct: whether to treat it as
	/// closed (complete input, counted) or not (partial).
	const fn ended(&mut self) -> bool {
		if self.complete {
			self.skipped += 1;
		}
		self.complete
	}

	/// Charges `cost` field values against the budget; false (nothing
	/// charged) when they do not fit.
	const fn charge(&mut self, cost: usize) -> bool {
		let fits = self.values + cost <= self.max_values;
		if fits {
			self.values += cost;
		}
		fits
	}

	/// Skips to the closer matching an opener just consumed; false when the
	/// input ended first.
	fn skip_balanced(&mut self) -> bool {
		let mut depth = 1usize;
		while let Some(tok) = self.lex.next() {
			match tok {
				Tok::Open | Tok::ListOpen => depth += 1,
				Tok::Close | Tok::ListClose => {
					depth -= 1;
					if depth == 0 {
						return true;
					}
				},
				_ => {},
			}
		}
		false
	}

	/// Skips an opener-delimited block if one is next.
	fn skip_block(&mut self) {
		if matches!(self.lex.peek(), Some(Tok::Open | Tok::ListOpen)) {
			self.lex.next();
			self.skip_balanced();
		}
	}

	/// `ROUTE a.b TO c.d` and `EXTERNPROTO name [ … ] url` (skipped), `PROTO
	/// name [ … ] { … }` (declared), X3D's `PROFILE name`, `COMPONENT
	/// name:level`, `META "key" "value"` and `UNIT category name factor`
	/// (skipped). False when `word` is not one of them.
	fn directive(&mut self, word: &[u8]) -> bool {
		match word {
			b"PROFILE" => {
				if matches!(self.lex.peek(), Some(Tok::Word(_))) {
					self.lex.next();
				}
			},
			b"COMPONENT" => {
				let Some(Tok::Word(name)) = self.lex.peek() else {
					return true;
				};
				self.lex.next();
				// `name:1`, `name: 1` or `name : 1`.
				let level = if self.lex.peek() == Some(Tok::Word(b":")) {
					self.lex.next();
					true
				} else {
					name.ends_with(b":")
				};
				if level && matches!(self.lex.peek(), Some(Tok::Num(_))) {
					self.lex.next();
				}
			},
			b"META" => {
				for _ in 0..2 {
					if matches!(self.lex.peek(), Some(Tok::Str(_))) {
						self.lex.next();
					}
				}
			},
			b"UNIT" => {
				for _ in 0..2 {
					if matches!(self.lex.peek(), Some(Tok::Word(_))) {
						self.lex.next();
					}
				}
				if matches!(self.lex.peek(), Some(Tok::Num(_))) {
					self.lex.next();
				}
			},
			b"ROUTE" => {
				for _ in 0..3 {
					if matches!(self.lex.peek(), Some(Tok::Word(_))) {
						self.lex.next();
					}
				}
			},
			b"EXTERNPROTO" => {
				if matches!(self.lex.peek(), Some(Tok::Word(_))) {
					self.lex.next();
				}
				self.skip_block();
				if matches!(self.lex.peek(), Some(Tok::Str(_))) {
					self.lex.next();
				} else {
					self.skip_block();
				}
			},
			b"PROTO" => self.proto(),
			_ => return false,
		}
		true
	}

	/// A `PROTO` declaration (its keyword consumed): declared once its
	/// interface and body are both closed. Too deep: skipped.
	fn proto(&mut self) {
		let Some(Tok::Word(name)) = self.lex.peek() else {
			self.skipped += 1;
			return;
		};
		self.lex.next();
		if self.depth >= MAX_DEPTH {
			self.skipped += 1;
			self.skip_block();
			self.skip_block();
			return;
		}
		let fields = if self.lex.peek() == Some(Tok::ListOpen) {
			self.lex.next();
			self.depth += 1;
			self.defs.push(FxHashMap::default());
			let fields = self.interface();
			self.defs.pop();
			self.depth -= 1;
			fields
		} else {
			None
		};
		let body = if self.lex.peek() == Some(Tok::Open) {
			self.lex.next();
			let start = self.lex.mark();
			let bytes = self.lex.bytes;
			self
				.skip_balanced()
				.then(|| &bytes[start..self.lex.last.max(start)])
		} else {
			None
		};
		match (fields, body) {
			(Some(fields), Some(body)) => self.protos.push((name, Rc::new(Proto { fields, body }))),
			_ if self.complete => self.skipped += 1,
			_ => {},
		}
	}

	/// A prototype interface (its `[` consumed; its default values in their
	/// own `DEF` scope); None while still open.
	fn interface(&mut self) -> Option<Interface<'a>> {
		/// Words that start a declaration (VRML97, then X3D).
		const KEYWORDS: [&[u8]; 8] = [
			b"field",
			b"exposedField",
			b"eventIn",
			b"eventOut",
			b"initializeOnly",
			b"inputOutput",
			b"inputOnly",
			b"outputOnly",
		];
		let mut fields = Vec::new();
		loop {
			match self.lex.next() {
				None => return self.ended().then_some(fields),
				Some(Tok::ListClose) => return Some(fields),
				Some(Tok::Word(keyword)) if KEYWORDS.contains(&keyword) => {
					let (Some(Tok::Word(_)), Some(Tok::Word(name))) = (self.lex.next(), self.lex.next())
					else {
						self.skipped += 1;
						continue;
					};
					let valued = matches!(
						keyword,
						b"field" | b"exposedField" | b"initializeOnly" | b"inputOutput"
					);
					let value = match self.lex.peek() {
						_ if !valued => None,
						None | Some(Tok::ListClose) => None,
						Some(Tok::Word(next)) if KEYWORDS.contains(&next) => None,
						Some(_) => self.value(),
					};
					fields.push((name, value));
				},
				Some(Tok::Open | Tok::ListOpen) => {
					self.skip_balanced();
					self.skipped += 1;
				},
				Some(_) => self.skipped += 1,
			}
		}
	}

	/// The prototype named `kind` in scope (the latest declaration).
	fn find_proto(&self, kind: &[u8]) -> Option<Rc<Proto<'a>>> {
		self
			.protos
			.iter()
			.rev()
			.find(|(name, _)| *name == kind)
			.map(|(_, proto)| Rc::clone(proto))
	}

	/// A node or prototype instance of type `kind` (just consumed).
	fn construct(&mut self, kind: &'a [u8]) -> Option<Rc<Node<'a>>> {
		match self.find_proto(kind) {
			Some(proto) => self.instance(proto),
			None => self.node(kind).map(Rc::new),
		}
	}

	/// An instance of `proto` (its name consumed): its field values, then its
	/// body's first node parsed with them. Nothing until its `}` arrived.
	/// Depth and instance budgets are charged before the field values are
	/// read (they may nest instances themselves).
	fn instance(&mut self, proto: Rc<Proto<'a>>) -> Option<Rc<Node<'a>>> {
		match self.lex.peek() {
			Some(Tok::Open) => {
				self.lex.next();
			},
			None => return None,
			_ => {
				self.skipped += 1;
				return None;
			},
		}
		if self.depth >= MAX_DEPTH
			|| self.instances >= MAX_INSTANCES
			|| self.reread + proto.body.len() > MAX_INSTANCED_BYTES
		{
			self.skipped += 1;
			self.skip_balanced();
			return None;
		}
		self.instances += 1;
		self.depth += 1;
		let node = self.instantiate(proto);
		self.depth -= 1;
		node
	}

	/// [`Parser::instance`] past its `{` and budget checks.
	fn instantiate(&mut self, proto: Rc<Proto<'a>>) -> Option<Rc<Node<'a>>> {
		let mut args: Interface<'a> = Vec::new();
		let closed = loop {
			match self.lex.next() {
				None => break self.ended(),
				Some(Tok::Close) => break true,
				Some(Tok::Word(word)) => {
					let value = self.value();
					if !proto.fields.iter().any(|(name, _)| *name == word) {
						self.skipped += 1;
					} else if value.is_some() {
						args.push((word, value));
					}
				},
				Some(Tok::Open | Tok::ListOpen) => {
					self.skip_balanced();
					self.skipped += 1;
				},
				Some(_) => self.skipped += 1,
			}
		};
		if !closed {
			return None;
		}
		self.reread += proto.body.len();
		let lex = std::mem::replace(&mut self.lex, Lexer::new(proto.body, false));
		let env = std::mem::replace(&mut self.env, Env { proto: Some(proto), args });
		let complete = std::mem::replace(&mut self.complete, true);
		let protos = self.protos.len();
		self.defs.push(FxHashMap::default());
		let mut first = None;
		while first.is_none() {
			match self.lex.peek() {
				None => break,
				Some(Tok::Word(_)) => first = self.statement(),
				Some(Tok::Open | Tok::ListOpen) => {
					self.lex.next();
					self.skip_balanced();
					self.skipped += 1;
				},
				Some(_) => {
					self.lex.next();
					self.skipped += 1;
				},
			}
		}
		self.defs.pop();
		self.protos.truncate(protos);
		self.complete = complete;
		self.env = env;
		self.lex = lex;
		first
	}

	/// A statement at a node position (the next token is a word): a node,
	/// `DEF`, `USE`, or a skipped directive.
	fn statement(&mut self) -> Option<Rc<Node<'a>>> {
		let Some(Tok::Word(word)) = self.lex.next() else {
			return None;
		};
		match word {
			b"DEF" => {
				let Some(Tok::Word(name)) = self.lex.peek() else {
					self.skipped += 1;
					return None;
				};
				self.lex.next();
				let Some(Tok::Word(kind)) = self.lex.next() else {
					self.skipped += 1;
					return None;
				};
				let mut node = self.construct(kind)?;
				if let Some(unique) = Rc::get_mut(&mut node) {
					unique.def = Some(name);
				}
				if let Some(scope) = self.defs.last_mut() {
					scope.insert(name, Rc::clone(&node));
				}
				Some(node)
			},
			b"USE" => {
				let Some(Tok::Word(name)) = self.lex.next() else {
					return None;
				};
				let node = self.defs.last().and_then(|scope| scope.get(name)).cloned();
				if node.is_none() {
					self.skipped += 1;
				}
				node
			},
			_ if self.directive(word) => None,
			kind => self.construct(kind),
		}
	}

	/// A node of type `kind` (just consumed): `{` and its body.
	fn node(&mut self, kind: &'a [u8]) -> Option<Node<'a>> {
		match self.lex.peek() {
			Some(Tok::Open) => {
				self.lex.next();
			},
			None => return None,
			_ => {
				self.skipped += 1;
				return None;
			},
		}
		let mut node = Node { kind, def: None, fields: Vec::new(), closed: false };
		if !READ.contains(&kind) || self.depth >= MAX_DEPTH {
			if !SILENT.contains(&kind) {
				self.skipped += 1;
			}
			node.closed = self.skip_balanced() || self.complete;
			return Some(node);
		}
		self.depth += 1;
		loop {
			match self.lex.next() {
				None => {
					node.closed = self.ended();
					break;
				},
				Some(Tok::Close) => {
					node.closed = true;
					break;
				},
				Some(Tok::Word(word)) => {
					if !self.directive(word)
						&& let Some(value) = self.value()
					{
						node.fields.push((word, value));
					}
				},
				Some(Tok::Open | Tok::ListOpen) => {
					self.skip_balanced();
					self.skipped += 1;
				},
				Some(_) => self.skipped += 1,
			}
		}
		self.depth -= 1;
		Some(node)
	}

	/// A field value; None when none follows (nothing consumed) or it was
	/// dropped (malformed or over budget; counted).
	fn value(&mut self) -> Option<Value<'a>> {
		let value = match self.lex.peek()? {
			Tok::ListOpen => {
				self.lex.next();
				return self.list();
			},
			Tok::Num(_) => {
				let mut nums = Vec::new();
				let mut bad = false;
				while let Some(Tok::Num(t)) = self.lex.peek() {
					self.lex.next();
					match number(t) {
						Some(v) if !bad && self.charge(1) => nums.push(v),
						_ => bad = true,
					}
				}
				if bad {
					self.skipped += 1;
					return None;
				}
				let closed = self.complete || self.lex.peek().is_some();
				Value::Nums(nums, closed)
			},
			Tok::Str(_) => {
				let mut strs = Vec::new();
				let mut bad = false;
				while let Some(Tok::Str(s)) = self.lex.peek() {
					self.lex.next();
					if !bad && self.charge(string_cost(s.len())) {
						strs.push(string(s));
					} else {
						bad = true;
					}
				}
				if bad {
					self.skipped += 1;
					return None;
				}
				Value::Strs(strs)
			},
			Tok::Word(b"TRUE") => {
				self.lex.next();
				Value::Bool(true)
			},
			Tok::Word(b"FALSE") => {
				self.lex.next();
				Value::Bool(false)
			},
			Tok::Word(b"NULL") => {
				self.lex.next();
				Value::Node(None)
			},
			Tok::Word(b"IS") => {
				self.lex.next();
				let Some(Tok::Word(name)) = self.lex.next() else {
					self.skipped += 1;
					return None;
				};
				// An event (no value) gives nothing; an unknown name is skipped,
				// and so is a copy over budget.
				let size = self.env.lookup(name).map(|value| value.map(Value::size));
				return match size {
					None => {
						self.skipped += 1;
						None
					},
					Some(None) => None,
					Some(Some(size)) if !self.charge(size) => {
						self.skipped += 1;
						None
					},
					Some(Some(_)) => self.env.lookup(name).flatten().cloned(),
				};
			},
			Tok::Word(b"DEF" | b"USE") => Value::Node(self.statement()),
			Tok::Word(_) if self.lex.peek_at(1) == Some(Tok::Open) => Value::Node(self.statement()),
			_ => {
				self.skipped += 1;
				return None;
			},
		};
		Some(value)
	}

	/// A `[ … ]` list (its `[` consumed): numbers, strings or nodes. A
	/// malformed number or string list over budget drops the whole list
	/// (counted); a node list over budget keeps the nodes before it.
	fn list(&mut self) -> Option<Value<'a>> {
		let mut nums = Vec::new();
		let mut strs = Vec::new();
		let mut nodes = Vec::new();
		// A number or string was malformed or over budget.
		let mut bad = false;
		// A node was over budget.
		let mut cut = false;
		let closed = loop {
			match self.lex.peek() {
				None => break self.ended(),
				Some(Tok::ListClose) => {
					self.lex.next();
					break true;
				},
				Some(Tok::Close) => {
					// The enclosing node ends: this list was never closed.
					self.skipped += 1;
					break true;
				},
				Some(Tok::Num(t)) => {
					self.lex.next();
					match number(t) {
						Some(v) if !bad && self.charge(1) => nums.push(v),
						_ => bad = true,
					}
				},
				Some(Tok::Str(s)) => {
					self.lex.next();
					if !bad && self.charge(string_cost(s.len())) {
						strs.push(string(s));
					} else {
						bad = true;
					}
				},
				Some(Tok::Word(b"TRUE" | b"FALSE" | b"NULL")) => {
					self.lex.next();
				},
				Some(Tok::Word(_)) => {
					if let Some(node) = self.statement() {
						if !cut && self.charge(1) {
							nodes.push(node);
						} else {
							cut = true;
						}
					}
				},
				Some(Tok::Open | Tok::ListOpen) => {
					self.lex.next();
					self.skip_balanced();
					self.skipped += 1;
				},
			}
		};
		if cut {
			self.skipped += 1;
		}
		if !nodes.is_empty() {
			Some(Value::Nodes(nodes))
		} else if bad {
			self.skipped += 1;
			None
		} else if !strs.is_empty() {
			Some(Value::Strs(strs))
		} else {
			Some(Value::Nums(nums, closed))
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn tokens(text: &str, input: Input) -> Vec<Tok<'_>> {
		let mut lex = Lexer::new(text.as_bytes(), input == Input::Partial);
		std::iter::from_fn(|| lex.next()).collect()
	}

	#[test]
	fn lexes_comments_commas_strings() {
		let toks = tokens("#VRML V2.0 utf8\nA{x 1,2 # c\n\"a\\\"}\" [-0x1F]}", Input::Complete);
		assert_eq!(toks, [
			Tok::Word(b"A"),
			Tok::Open,
			Tok::Word(b"x"),
			Tok::Num(b"1"),
			Tok::Num(b"2"),
			Tok::Str(b"a\\\"}"),
			Tok::ListOpen,
			Tok::Num(b"-0x1F"),
			Tok::ListClose,
			Tok::Close,
		]);
		assert_eq!(string(b"a\\\"}\\\\"), "a\"}\\");
		assert_eq!(number(b"-0x1F"), Some(-31.0));
		assert_eq!(number(b"1.5e2"), Some(150.0));
		assert_eq!(number(b".5"), Some(0.5));
		assert_eq!(number(b"1e999"), None);
		assert_eq!(number(b"-"), None);
	}

	#[test]
	fn partial_drops_a_cut_token() {
		assert_eq!(tokens("x 12", Input::Partial), [Tok::Word(b"x")]);
		assert_eq!(tokens("x 12 ", Input::Partial), [Tok::Word(b"x"), Tok::Num(b"12")]);
		assert_eq!(tokens("x 12]", Input::Partial), [
			Tok::Word(b"x"),
			Tok::Num(b"12"),
			Tok::ListClose
		]);
		assert_eq!(tokens("x \"ab", Input::Partial), [Tok::Word(b"x")]);
		assert_eq!(tokens("x 12", Input::Complete), [Tok::Word(b"x"), Tok::Num(b"12")]);

		let parsed = parse(b"Coordinate { point [ 1 2 3 4 5 6 7", Input::Partial);
		let (nums, closed) = parsed.roots[0].nums(b"point");
		assert_eq!(nums, [1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
		assert!(!closed);
		assert!(!parsed.roots[0].closed);
		assert_eq!(parsed.skipped, 0);
	}

	#[test]
	fn def_use_proto_route_and_unknown_nodes() {
		let text = br#"
			PROTO Thing [ field SFNode n Group { children [] } ] { Group { } }
			EXTERNPROTO Far [ field SFVec3f v ] [ "a.wrl#Far" "b.wrl" ]
			DEF M Material { diffuseColor 1 0 0 }
			Thing { n NULL }
			Viewpoint { description "a } brace" }
			Inline { url "x.wrl" }
			Shape { appearance Appearance { material USE M } geometry USE Missing }
			ROUTE A.b TO C.d
		"#;
		let parsed = parse(text, Input::Complete);
		let kinds: Vec<&[u8]> = parsed.roots.iter().map(|n| n.kind).collect();
		// The instance of Thing is its body's Group.
		assert_eq!(kinds, [&b"Material"[..], b"Group", b"Viewpoint", b"Inline", b"Shape"]);
		// USE Missing.
		assert_eq!(parsed.skipped, 1);
		let shape = &parsed.roots[4];
		let material = shape
			.child(b"appearance")
			.unwrap()
			.child(b"material")
			.unwrap();
		assert!(std::ptr::eq(material, &*parsed.roots[0]));
		assert_eq!(material.def, Some(&b"M"[..]));
		assert_eq!(material.floats(b"diffuseColor", [0.0; 3]), [1.0, 0.0, 0.0]);
	}

	#[test]
	fn complete_tolerates_missing_closers() {
		let parsed = parse(b"Group { children [ Shape { geometry Box { size 1 2 3", Input::Complete);
		let group = &parsed.roots[0];
		assert!(group.closed);
		let shape = group.child(b"children").unwrap();
		assert!(shape.child(b"geometry").unwrap().closed);
		// Box, Shape, children list, Group.
		assert_eq!(parsed.skipped, 4);
	}

	#[test]
	fn deep_nesting_is_cut_off() {
		let text = "Group { children ".repeat(1000);
		let parsed = parse(text.as_bytes(), Input::Partial);
		assert_eq!(parsed.roots.len(), 1);
	}

	#[test]
	fn comments_end_at_carriage_returns() {
		let toks = tokens("#VRML V2.0 utf8\rA { # c\rx 1 # d\r\n}", Input::Complete);
		assert_eq!(toks, [Tok::Word(b"A"), Tok::Open, Tok::Word(b"x"), Tok::Num(b"1"), Tok::Close]);
	}

	#[test]
	fn x3d_statements_are_skipped_silently() {
		let parsed = parse(
			b"#X3D V3.3 utf8\nPROFILE Immersive\nCOMPONENT Geometry2D:1\nCOMPONENT NURBS : 2\n\
			  COMPONENT H: 1\nMETA \"generator\" \"x\"\nUNIT length metre 1\n\
			  PROTO P [ initializeOnly SFFloat r 2 inputOnly SFFloat set_r ] { Sphere { radius IS r } }\n\
			  Group { } P { }",
			Input::Complete,
		);
		let kinds: Vec<&[u8]> = parsed.roots.iter().map(|n| n.kind).collect();
		assert_eq!(kinds, [&b"Group"[..], b"Sphere"]);
		assert_eq!(parsed.roots[1].float(b"radius", 0.0), 2.0);
		assert_eq!(parsed.skipped, 0);
	}

	#[test]
	fn nested_instance_arguments_hit_the_depth_limit() {
		let n = 50_000;
		for (proto, open, close) in [
			(
				"PROTO P [ field SFNode child NULL ] { Group { children IS child } }",
				"P { child ",
				" }",
			),
			("PROTO P [ field MFNode kids [] ] { Group { children IS kids } }", "P { kids [ ", " ] }"),
		] {
			let text = format!("{proto}\n{}NULL{}", open.repeat(n), close.repeat(n));
			for input in [Input::Complete, Input::Partial] {
				let parsed = parse(text.as_bytes(), input);
				assert!(parsed.skipped > 0, "{open}");
				assert!(parsed.roots.len() <= 1);
			}
			let cut = &text[..text.len() / 2];
			assert!(parse(cut.as_bytes(), Input::Partial).roots.is_empty());
		}
	}

	#[test]
	fn values_past_the_budget_are_dropped() {
		let parsed = parse_limited(
			b"Coordinate { point [1 2 3 4 5 6 7 8 9] } Coordinate { point [1 2 3] }",
			Input::Complete,
			10,
		);
		assert_eq!(parsed.roots[0].nums(b"point").0.len(), 9);
		assert!(!parsed.roots[1].has(b"point"));
		assert_eq!(parsed.skipped, 1);

		// Node lists keep the nodes before the limit.
		let parsed =
			parse_limited(b"Group { children [ Group {} Group {} Group {} ] }", Input::Complete, 2);
		assert_eq!(parsed.roots[0].children(b"children").len(), 2);
		assert_eq!(parsed.skipped, 1);

		// Values `IS` copies count.
		let parsed = parse_limited(
			b"PROTO P [ field MFFloat v [1 2 3 4] ] { Coordinate { point IS v } } P { } P { } P { }",
			Input::Complete,
			10,
		);
		let points: Vec<usize> = parsed
			.roots
			.iter()
			.map(|n| n.nums(b"point").0.len())
			.collect();
		assert_eq!(points, [4, 0, 0]);
		assert_eq!(parsed.skipped, 2);
	}

	#[test]
	fn a_malformed_number_drops_its_field() {
		let parsed = parse(
			b"Coordinate { point [0 0 0, 1.2.3 1 1, 2 2 2] }\nTransform { translation 1 1e999 2 \
			  scale 2 2 2 }",
			Input::Complete,
		);
		assert!(!parsed.roots[0].has(b"point"), "no tuple shifts");
		assert!(!parsed.roots[1].has(b"translation"));
		assert_eq!(parsed.roots[1].floats(b"scale", [0.0; 3]), [2.0; 3]);
		assert_eq!(parsed.skipped, 2);
	}

	#[test]
	fn def_use_scopes_stop_at_prototypes() {
		let parsed = parse(
			b"DEF N Box { size 1 1 1 }
			PROTO P [ field SFNode n DEF N Sphere { } ] { Group { children IS n } }
			PROTO Q [ ] { Group { children USE N } }
			Shape { geometry USE N }
			P { } Q { }",
			Input::Complete,
		);
		let shape = &parsed.roots[1];
		let geometry = shape.child(b"geometry").map(|g| g.kind);
		assert_eq!(geometry, Some(&b"Box"[..]), "the interface's N does not replace the outer");
		let p: Vec<&[u8]> = parsed.roots[2]
			.children(b"children")
			.iter()
			.map(|n| n.kind)
			.collect();
		assert_eq!(p, [&b"Sphere"[..]]);
		assert!(parsed.roots[3].children(b"children").is_empty(), "a body cannot USE outer N");
		// USE N in Q's body.
		assert_eq!(parsed.skipped, 1);
	}
}
