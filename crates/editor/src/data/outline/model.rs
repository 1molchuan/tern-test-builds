//! The outline's row model: a tree flattened into the rows the outline
//! shows ([`flatten`]), how each container shows ([`shape`]), folded
//! previews, the filter, and what typing into a value means ([`convert`]).
//!
//! Rows are keyed by their node's path hash ([`step`]), which survives
//! edits and re-parses: folds, the selection and schema problems are kept
//! by it.

use std::{borrow::Cow, fmt::Write as _};

use stencil_data::{Format, New, NodeId, Seg, Tree, Value, schema::Type};
use stencil_hash::{HashMap, HashSet};

/// Row height (CSS px): every row, comment, grid line and chip row alike.
pub const ROW: f32 = 26.0;
/// Indent per level (CSS px).
pub const INDENT: f32 = 16.0;
/// Most columns a grid shows; wider records show as maps.
const GRID_COLS: usize = 8;
/// Most characters a cell previews, matching its maximum text width.
pub(super) const GRID_PREVIEW_COLS: usize = 40;
/// Most chips a scalar list shows inline.
const CHIPS_MAX: usize = 64;
/// Most characters of chip text a scalar list shows inline.
const CHIPS_CHARS: usize = 240;
/// Trees with more nodes open only their top level at first.
pub const BIG: usize = 5000;

/// What a row shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
	/// Line `line` of the comments above `node`.
	Comment {
		/// The commented node.
		node: NodeId,
		/// Which line of [`stencil_data::Comments::before`].
		line: u32,
	},
	/// A member or item: its key and value.
	Entry {
		/// The node.
		node: NodeId,
	},
	/// The column names of grid `list`.
	GridHead {
		/// The list of records.
		list: NodeId,
	},
	/// Record `item` of grid `list`.
	GridRow {
		/// The list of records.
		list: NodeId,
		/// The record (a map).
		item: NodeId,
	},
	/// `+ New row` under grid `list`.
	GridAdd {
		/// The list of records.
		list: NodeId,
	},
	/// The schema's `Add option…` under map `map`.
	AddOption {
		/// The map.
		map:   NodeId,
		/// How many properties the schema names that it lacks.
		count: u32,
	},
	/// Option `index` inherited from a base config (dim).
	Inherited {
		/// Index into the inherited options.
		index: u32,
	},
}

/// One row: what it shows, how deep, and its stable key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
	/// What it shows.
	pub kind:  Kind,
	/// Indent level.
	pub depth: u16,
	/// Its node's path hash (salted per kind for rows that are not the
	/// node's own entry): the selection and folds follow it.
	pub hash:  u64,
	/// It matches the filter (highlighted).
	pub hit:   bool,
}

/// How a node shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shape {
	/// A scalar value.
	Scalar,
	/// A map: one row per member.
	Map,
	/// A list: one row per item.
	List,
	/// A list of short scalars: chips on its own row.
	Chips,
	/// A list of same-shaped maps of scalars: a grid with these columns.
	Grid(Vec<String>),
}

/// A key step for [`step`].
#[derive(Clone, Copy, Debug)]
pub enum SegRef<'a> {
	/// A map member.
	Key(&'a str),
	/// A list item.
	Index(usize),
}

impl<'a> From<&'a Seg> for SegRef<'a> {
	fn from(seg: &'a Seg) -> Self {
		match seg {
			Seg::Key(k) => Self::Key(k),
			Seg::Index(i) => Self::Index(*i),
		}
	}
}

/// The root's path hash.
pub const ROOT_HASH: u64 = 0x9e37_79b9_7f4a_7c15;

/// The path hash of a child of the node hashed `parent` at `seg`.
pub fn step(parent: u64, seg: SegRef<'_>) -> u64 {
	match seg {
		SegRef::Key(k) => stencil_hash::hash((parent, 0u8, k)),
		SegRef::Index(i) => stencil_hash::hash((parent, 1u8, i)),
	}
}

/// The path hash of `path` from the root.
pub fn path_hash(path: &[Seg]) -> u64 {
	path.iter().fold(ROOT_HASH, |h, s| step(h, s.into()))
}

/// The path hash of node `id`.
pub fn node_hash(tree: &Tree, id: NodeId) -> u64 {
	path_hash(&tree.path(id))
}

/// The seg of child `child` of `parent` (its key, else its index).
fn seg_of(tree: &Tree, parent: NodeId, child: NodeId, index: usize) -> SegRef<'_> {
	let _ = parent;
	tree
		.node(child)
		.name()
		.map_or(SegRef::Index(index), SegRef::Key)
}

/// Salts for rows that are not their node's own entry.
pub mod salt {
	/// A grid's `+ New row`.
	pub const GRID_ADD: u64 = 0x51;
	/// A grid's head.
	pub const GRID_HEAD: u64 = 0x52;
	/// A map's `Add option…`.
	pub const ADD_OPTION: u64 = 0x53;
	/// An inherited option.
	pub const INHERITED: u64 = 0x54;
	/// A comment line.
	pub const COMMENT: u64 = 0x55;
}

/// A salted row key.
pub fn salted(hash: u64, salt: u64, n: u64) -> u64 {
	stencil_hash::hash((hash, salt, n))
}

/// Whether `id` has no children to show as rows of their own.
fn scalar(tree: &Tree, id: NodeId) -> bool {
	!tree.node(id).value.is_container()
}

/// How node `id` shows (see [`Shape`]).
pub fn shape(tree: &Tree, id: NodeId) -> Shape {
	let node = tree.node(id);
	match node.value {
		Value::Map => Shape::Map,
		Value::List => {
			let kids = &node.children;
			if kids.is_empty() {
				return Shape::Chips;
			}
			if kids.len() <= CHIPS_MAX
				&& kids.iter().all(|&c| {
					let n = tree.node(c);
					scalar(tree, c) && n.comments.before.is_empty() && n.comments.after.is_none()
				}) {
				let chars: usize = kids.iter().map(|&c| chip_len(&tree.node(c).value)).sum();
				if chars <= CHIPS_CHARS {
					return Shape::Chips;
				}
			}
			grid_columns(tree, id).map_or(Shape::List, Shape::Grid)
		},
		_ => Shape::Scalar,
	}
}

/// About how wide a chip's text is (characters).
fn chip_len(value: &Value) -> usize {
	match value {
		Value::Str(s) | Value::Date(s) | Value::Number(s) => s.chars().count(),
		Value::Other { text, .. } => text.chars().count() + 4,
		Value::Bytes(b) => 12 + b.len().min(1),
		_ => 6,
	}
}

/// The columns of list `id` when its items are maps of scalars with the
/// same keys (in the first item's order).
pub fn grid_columns(tree: &Tree, id: NodeId) -> Option<Vec<String>> {
	let kids = &tree.node(id).children;
	let first = *kids.first()?;
	let head = tree.node(first);
	if head.value != Value::Map || head.children.is_empty() || head.children.len() > GRID_COLS {
		return None;
	}
	let names: Vec<&str> = head
		.children
		.iter()
		.map(|&c| tree.node(c).name().unwrap_or(""))
		.collect();
	let unique = names.iter().collect::<HashSet<_>>().len() == names.len();
	if !unique {
		return None;
	}
	// The first record's comments read as the grid's (they show above it).
	for (k, &item) in kids.iter().enumerate() {
		let n = tree.node(item);
		if n.value != Value::Map
			|| n.children.len() != names.len()
			|| (k > 0 && !n.comments.before.is_empty())
		{
			return None;
		}
		for &c in &n.children {
			let cell = tree.node(c);
			if !scalar(tree, c) || !cell.comments.before.is_empty() {
				return None;
			}
			if !names.contains(&cell.name().unwrap_or("")) {
				return None;
			}
		}
	}
	Some(names.into_iter().map(str::to_owned).collect())
}

/// Which containers are folded: the ones whose path hash is flipped from
/// the default (open, or only the top level of big trees).
#[derive(Clone, Debug, Default)]
pub struct Folds {
	/// Path hashes flipped from the default.
	flipped: HashSet<u64>,
}

impl Folds {
	/// Whether the container hashed `hash` at `depth` is open.
	pub fn open(&self, hash: u64, depth: usize, big: bool) -> bool {
		let default = !big || depth == 0;
		default != self.flipped.contains(&hash)
	}

	/// Opens or folds the container hashed `hash`.
	pub fn set(&mut self, hash: u64, depth: usize, big: bool, open: bool) {
		let default = !big || depth == 0;
		if open == default {
			self.flipped.remove(&hash);
		} else {
			self.flipped.insert(hash);
		}
	}
}

/// What else the outline shows besides the tree: schema options and
/// inherited config options.
#[derive(Clone, Copy, Debug, Default)]
pub struct Extras<'a> {
	/// Maps (by path hash) the schema names unset properties of, with how
	/// many.
	pub options:   Option<&'a HashMap<u64, u32>>,
	/// The map inherited options show under (by path hash) and their keys.
	pub inherited: Option<(u64, &'a [String])>,
}

/// The flattened rows and what the view lays them out with.
#[derive(Clone, Debug, Default)]
pub struct Rows {
	/// The rows, top to bottom.
	pub rows:   Vec<Row>,
	/// Every grid's columns and widths (CSS px), by list node.
	pub grids:  HashMap<NodeId, Grid>,
	/// Where the value column starts (CSS px from the row's start).
	pub values: f32,
	/// Entries the filter matched.
	pub hits:   usize,
}

/// A grid's columns.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Grid {
	/// Column names.
	pub columns: Vec<String>,
	/// Column widths (CSS px).
	pub widths:  Vec<f32>,
}

/// Average advance of a key character (13px sans) and a value character
/// (12px mono), CSS px.
const KEY_CH: f32 = 7.0;
/// See [`KEY_CH`].
const VAL_CH: f32 = 7.3;

/// Flattens `tree` into rows: folded containers keep their children out,
/// `query` (lower case; empty: none) keeps matches and their ancestors.
/// `text` is the source (`None` for binary trees).
pub fn flatten(
	tree: &Tree,
	text: Option<&str>,
	folds: &Folds,
	query: &str,
	extras: Extras<'_>,
) -> Rows {
	let mut out = Rows::default();
	let big = tree.len() > BIG;
	let keep = (!query.is_empty()).then(|| filter(tree, text, query));
	let mut cx =
		Cx { tree, text, folds, big, keep: keep.as_ref(), extras, out: &mut out, key_w: 0.0 };
	let root = tree.root();
	for (line, _) in root
		.comments
		.before
		.iter()
		.enumerate()
		.filter(|_| keep.is_none())
	{
		cx.push(
			Kind::Comment { node: NodeId::ROOT, line: line as u32 },
			0,
			salted(ROOT_HASH, salt::COMMENT, line as u64),
			false,
		);
	}
	if root.value.is_container() {
		let grid = keep.is_none() && root.value == Value::List;
		match grid.then(|| grid_columns(tree, NodeId::ROOT)).flatten() {
			Some(columns) => cx.grid(NodeId::ROOT, ROOT_HASH, 0, columns),
			None => cx.children(NodeId::ROOT, ROOT_HASH, 0),
		}
	} else {
		cx.push(Kind::Entry { node: NodeId::ROOT }, 0, ROOT_HASH, false);
	}
	let key_w = cx.key_w;
	out.values = (key_w + 64.0).clamp(240.0, 400.0).round();
	out
}

/// Which nodes a filter keeps: `0` dropped, `1` kept (an ancestor of a
/// match, or inside a matched container), `2` matched.
fn filter(tree: &Tree, text: Option<&str>, query: &str) -> Vec<u8> {
	let mut keep = vec![0u8; tree.len()];
	let mut scratch = String::new();
	for id in tree.ids() {
		let node = tree.node(id);
		let key_hit = node
			.name()
			.is_some_and(|k| contains_ci(k, query, &mut scratch));
		let value_hit = !node.value.is_container() && {
			let lit = literal(tree, text, id);
			contains_ci(&lit, query, &mut scratch)
		};
		let inside = node.parent.is_some_and(|p| {
			keep[p.index()] == 2 && tree.node(p).value.is_container() && p != NodeId::ROOT
		});
		if key_hit || value_hit {
			keep[id.index()] = 2;
		} else if inside {
			keep[id.index()] = 1;
		}
	}
	// Ancestors of what is kept stay (children follow their parents in the
	// arena, so one backwards pass reaches every ancestor).
	for id in tree.ids().collect::<Vec<_>>().into_iter().rev() {
		if keep[id.index()] > 0
			&& let Some(p) = tree.node(id).parent
			&& keep[p.index()] == 0
		{
			keep[p.index()] = 1;
		}
	}
	keep
}

/// Whether `hay` holds `needle` (lower case), ignoring case.
pub fn contains_ci(hay: &str, needle: &str, scratch: &mut String) -> bool {
	if hay.is_ascii() && needle.is_ascii() {
		return hay
			.as_bytes()
			.windows(needle.len().max(1))
			.any(|w| w.eq_ignore_ascii_case(needle.as_bytes()))
			&& !needle.is_empty();
	}
	scratch.clear();
	scratch.extend(hay.chars().flat_map(char::to_lowercase));
	scratch.contains(needle)
}

/// Where `needle` (lower case) first shows in `hay`, ignoring case
/// (byte range of `hay`).
pub fn find_ci(hay: &str, needle: &str) -> Option<std::ops::Range<usize>> {
	if needle.is_empty() {
		return None;
	}
	let n = needle.chars().count();
	let starts: Vec<usize> = hay.char_indices().map(|(i, _)| i).collect();
	for (k, &at) in starts.iter().enumerate() {
		let mut it = hay[at..].chars().flat_map(char::to_lowercase);
		if needle.chars().all(|c| it.next() == Some(c)) {
			let end = starts.get(k + n).copied().unwrap_or(hay.len());
			return Some(at..end.min(hay.len()));
		}
	}
	None
}

/// The flattening walk.
struct Cx<'a, 'o> {
	tree:   &'a Tree,
	text:   Option<&'a str>,
	folds:  &'a Folds,
	big:    bool,
	keep:   Option<&'a Vec<u8>>,
	extras: Extras<'a>,
	out:    &'o mut Rows,
	key_w:  f32,
}

impl Cx<'_, '_> {
	fn push(&mut self, kind: Kind, depth: usize, hash: u64, hit: bool) {
		self
			.out
			.rows
			.push(Row { kind, depth: depth.min(u16::MAX as usize) as u16, hash, hit });
	}

	/// Rows for `parent`'s children at `depth`.
	fn children(&mut self, parent: NodeId, hash: u64, depth: usize) {
		let tree = self.tree;
		let node = tree.node(parent);
		for (i, &c) in node.children.iter().enumerate() {
			if self.keep.is_some_and(|k| k[c.index()] == 0) {
				continue;
			}
			let h = step(hash, seg_of(tree, parent, c, i));
			self.entry(c, h, depth);
		}
		if self.keep.is_none() && node.value == Value::Map {
			if let Some((at, keys)) = self.extras.inherited
				&& at == hash
			{
				for (k, key) in keys.iter().enumerate() {
					if tree.child(parent, key).is_none() {
						self.key_w = self
							.key_w
							.max(depth as f32 * INDENT + key.chars().count() as f32 * KEY_CH);
						self.push(
							Kind::Inherited { index: k as u32 },
							depth,
							salted(hash, salt::INHERITED, k as u64),
							false,
						);
					}
				}
			}
			if let Some(&count) = self.extras.options.and_then(|o| o.get(&hash))
				&& count > 0
			{
				self.push(
					Kind::AddOption { map: parent, count },
					depth,
					salted(hash, salt::ADD_OPTION, 0),
					false,
				);
			}
		}
	}

	/// The rows of entry `id` (its comments, itself, its open children).
	fn entry(&mut self, id: NodeId, hash: u64, depth: usize) {
		let tree = self.tree;
		let node = tree.node(id);
		let comments = if self.keep.is_some() {
			0
		} else {
			node.comments.before.len()
		};
		for line in 0..comments {
			self.push(
				Kind::Comment { node: id, line: line as u32 },
				depth,
				salted(hash, salt::COMMENT, line as u64),
				false,
			);
		}
		let hit = self.keep.is_some_and(|k| k[id.index()] == 2);
		if hit {
			self.out.hits += 1;
		}
		let key_chars = node
			.name()
			.map_or_else(|| index_chars(tree, id), |k| k.chars().count());
		self.key_w = self
			.key_w
			.max(depth as f32 * INDENT + key_chars as f32 * KEY_CH);
		self.push(Kind::Entry { node: id }, depth, hash, hit);
		if !node.value.is_container() {
			return;
		}
		let filtering = self.keep.is_some();
		let open = filtering || self.folds.open(hash, depth, self.big);
		if !open {
			return;
		}
		match if filtering {
			Shape::List
		} else {
			shape(tree, id)
		} {
			Shape::Chips | Shape::Scalar => {},
			Shape::Grid(columns) => self.grid(id, hash, depth + 1, columns),
			Shape::Map | Shape::List => self.children(id, hash, depth + 1),
		}
	}

	/// The rows of grid `list` at `depth`.
	fn grid(&mut self, list: NodeId, hash: u64, depth: usize, columns: Vec<String>) {
		let tree = self.tree;
		let mut widths: Vec<f32> = columns
			.iter()
			.map(|c| c.chars().count() as f32 * KEY_CH)
			.collect();
		for &item in &tree.node(list).children {
			for &c in &tree.node(item).children {
				let Some(k) = columns
					.iter()
					.position(|n| Some(n.as_str()) == tree.node(c).name())
				else {
					continue;
				};
				let w = match &tree.node(c).value {
					Value::Bool(_) => 16.0,
					Value::Str(s) => preview_span(s, GRID_PREVIEW_COLS).1 as f32 * VAL_CH,
					_ => {
						literal(tree, self.text, c)
							.chars()
							.take(GRID_PREVIEW_COLS)
							.count() as f32
							* VAL_CH
					},
				};
				widths[k] = widths[k].max(w);
			}
		}
		for w in &mut widths {
			*w = (*w + 32.0).clamp(72.0, 320.0).round();
		}
		if let Some(&first) = tree.node(list).children.first() {
			let first_hash = step(hash, SegRef::Index(0));
			for line in 0..tree.node(first).comments.before.len() {
				let key = salted(first_hash, salt::COMMENT, line as u64);
				self.push(Kind::Comment { node: first, line: line as u32 }, depth, key, false);
			}
		}
		self.push(Kind::GridHead { list }, depth, salted(hash, salt::GRID_HEAD, 0), false);
		for (i, &item) in tree.node(list).children.iter().enumerate() {
			self.push(Kind::GridRow { list, item }, depth, step(hash, SegRef::Index(i)), false);
		}
		self.push(Kind::GridAdd { list }, depth, salted(hash, salt::GRID_ADD, 0), false);
		self.out.grids.insert(list, Grid { columns, widths });
	}
}

/// How many characters list item `id`'s index takes.
fn index_chars(tree: &Tree, id: NodeId) -> usize {
	tree
		.node(id)
		.parent
		.map_or(1, |p| tree.node(p).children.len().to_string().len())
}

/// The preview cutoff and spent columns. A line-break marker with space on
/// each side takes three columns; CRLF yields one marker rather than two.
pub(super) fn preview_span(s: &str, limit: usize) -> (usize, usize) {
	let mut used = 0;
	let mut chars = s.char_indices().peekable();
	while let Some((at, c)) = chars.next() {
		let cost = if matches!(c, '\r' | '\n') { 3 } else { 1 };
		if used + cost > limit {
			return (at, used);
		}
		used += cost;
		if c == '\r' {
			chars.next_if(|&(_, c)| c == '\n');
		}
	}
	(s.len(), used)
}

/// Scalar `id`'s value as it reads in the outline: a string unquoted, a
/// number as written in the source, the rest in their usual spelling.
pub fn literal<'a>(tree: &'a Tree, text: Option<&'a str>, id: NodeId) -> Cow<'a, str> {
	let node = tree.node(id);
	match &node.value {
		Value::Str(s) | Value::Date(s) => Cow::Borrowed(s),
		Value::Int(_) | Value::Float(_) | Value::Number(_) | Value::Null | Value::Bool(_)
			if let Some(src) = text.and_then(|t| t.get(node.span.clone()))
				&& !src.is_empty() =>
		{
			Cow::Borrowed(src.trim())
		},
		Value::Int(i) => Cow::Owned(i.to_string()),
		Value::Float(f) => Cow::Owned(f.to_string()),
		Value::Number(n) => Cow::Borrowed(n),
		Value::Bool(b) => Cow::Borrowed(if *b { "true" } else { "false" }),
		Value::Null => Cow::Borrowed("null"),
		Value::Bytes(b) => {
			let mut s = String::with_capacity(b.len().min(8) * 3);
			for byte in b.iter().take(8) {
				let _ = write!(s, "{byte:02x} ");
			}
			if b.len() > 8 {
				s.push('…');
			}
			Cow::Owned(s.trim_end().to_owned())
		},
		Value::Other { text, .. } => Cow::Borrowed(text),
		Value::Map | Value::List => Cow::Borrowed(""),
	}
}

/// A folded container's preview: `{ url, pool }` or `[3]`.
pub fn preview(tree: &Tree, id: NodeId) -> String {
	let node = tree.node(id);
	match node.value {
		Value::Map => {
			if node.children.is_empty() {
				return "{}".into();
			}
			let mut s = String::from("{ ");
			for (i, &c) in node.children.iter().enumerate() {
				let key = tree.node(c).name().unwrap_or("");
				if i > 0 && s.len() + key.len() > 36 {
					s.push_str(", …");
					break;
				}
				if i > 0 {
					s.push_str(", ");
				}
				s.push_str(key);
			}
			s.push_str(" }");
			s
		},
		Value::List => format!("[{}]", node.children.len()),
		_ => String::new(),
	}
}

/// A value typed into the inline editor, as it will be written.
#[derive(Clone, Debug, PartialEq)]
pub enum Typed {
	/// `null`.
	Null,
	/// A boolean.
	Bool(bool),
	/// An integer.
	Int(i64),
	/// A float.
	Float(f64),
	/// A string.
	Str(String),
	/// Raw syntax of the format (arrays, tables, hex numbers, dates).
	Literal(String),
}

impl Typed {
	/// The edit value.
	pub fn as_new(&self) -> New<'_> {
		match self {
			Self::Null => New::Null,
			Self::Bool(b) => New::Bool(*b),
			Self::Int(i) => New::Int(*i),
			Self::Float(f) => New::Float(*f),
			Self::Str(s) => New::Str(s),
			Self::Literal(s) => New::Literal(s),
		}
	}
}

/// What `input` typed over a value that was `was` (`None`: a new value)
/// means in `format`, the schema allowing `types` (empty: any).
///
/// Types are kept where the input allows: an integer stays an integer when
/// it parses as one, a string stays a string, a leading `"` makes a
/// string; raw syntax (arrays, tables, hex, dates) becomes a literal for
/// the format to check. INI, properties and dotenv values are strings.
pub fn convert(input: &str, was: Option<&Value>, format: Format, types: &[Type]) -> Typed {
	if matches!(format, Format::Ini | Format::Properties | Format::Env) {
		return Typed::Str(input.to_owned());
	}
	if let Some(rest) = input.strip_prefix('"') {
		if !rest.is_empty()
			&& rest.ends_with('"')
			&& let Ok(s) = serde_json::from_str::<String>(input)
		{
			return Typed::Str(s);
		}
		return Typed::Str(rest.strip_suffix('"').unwrap_or(rest).to_owned());
	}
	let only = |t: Type| !types.is_empty() && types.iter().all(|&x| x == t || x == Type::Null);
	if only(Type::String) && input.trim() != "null" {
		return Typed::Str(input.to_owned());
	}
	let t = input.trim();
	let allows = |t: Type| {
		types.is_empty()
			|| types.contains(&t)
			|| (t == Type::Integer && types.contains(&Type::Number))
	};
	match was {
		Some(Value::Str(_)) if types.is_empty() || types.contains(&Type::String) => {
			return Typed::Str(input.to_owned());
		},
		Some(Value::Int(_)) => {
			if let Ok(i) = t.parse::<i64>() {
				return Typed::Int(i);
			}
		},
		Some(Value::Float(_)) => {
			if numeric(t)
				&& let Ok(f) = t.parse::<f64>()
			{
				return Typed::Float(f);
			}
		},
		Some(Value::Bool(_)) => match t {
			"true" => return Typed::Bool(true),
			"false" => return Typed::Bool(false),
			_ => {},
		},
		_ => {},
	}
	infer(input, format, &allows)
}

/// Whether `t` looks like a decimal number (a digit, no letters but an
/// exponent).
fn numeric(t: &str) -> bool {
	t.bytes().any(|b| b.is_ascii_digit())
		&& t
			.bytes()
			.all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E'))
}

/// A new value's type from its text alone.
fn infer(input: &str, format: Format, allows: &dyn Fn(Type) -> bool) -> Typed {
	let t = input.trim();
	if t.is_empty() {
		return Typed::Str(String::new());
	}
	if allows(Type::Boolean) {
		match t {
			"true" => return Typed::Bool(true),
			"false" => return Typed::Bool(false),
			_ => {},
		}
	}
	let null = t == "null" || (format == Format::Yaml && t == "~");
	if null && format != Format::Toml && allows(Type::Null) {
		return Typed::Null;
	}
	if allows(Type::Integer)
		&& let Ok(i) = t.parse::<i64>()
	{
		return Typed::Int(i);
	}
	if allows(Type::Number)
		&& numeric(t)
		&& let Ok(f) = t.parse::<f64>()
	{
		return Typed::Float(f);
	}
	let raw = t.starts_with('[')
		|| t.starts_with('{')
		|| (number_syntax(t) && (allows(Type::Number) || allows(Type::Integer)))
		|| (format == Format::Toml && date_syntax(t))
		|| (matches!(format, Format::Toml | Format::Yaml | Format::Json5) && t.starts_with('\''));
	if raw {
		return Typed::Literal(t.to_owned());
	}
	Typed::Str(input.to_owned())
}

/// Number literals beyond plain decimals: `0x1F`, `0o17`, `0b101`,
/// `1_000`, `+5`, `inf`, `nan`.
fn number_syntax(t: &str) -> bool {
	let body = t.strip_prefix(['+', '-']).unwrap_or(t);
	let radix = ["0x", "0o", "0b"].iter().any(|p| body.starts_with(p)) && body.len() > 2;
	let grouped = body.contains('_')
		&& body
			.bytes()
			.all(|b| b.is_ascii_digit() || matches!(b, b'_' | b'.'));
	radix || grouped || matches!(body, "inf" | "nan" | "Infinity" | "NaN")
}

/// A TOML date, time or date-time.
fn date_syntax(t: &str) -> bool {
	let b = t.as_bytes();
	let date =
		b.len() >= 10 && b[..4].iter().all(u8::is_ascii_digit) && b[4] == b'-' && b[7] == b'-';
	let time = b.len() >= 5 && b[..2].iter().all(u8::is_ascii_digit) && b[2] == b':';
	date || time
}

/// The type hint the inline editor shows: the schema's type, else the
/// value's.
pub fn hint(was: Option<&Value>, types: &[Type]) -> &'static str {
	if let Some(t) = types.iter().find(|&&t| t != Type::Null) {
		return match t {
			Type::String => "string",
			Type::Integer => "integer",
			Type::Number => "number",
			Type::Boolean => "boolean",
			Type::Object => "object",
			Type::Array => "array",
			Type::Null => "null",
		};
	}
	match was {
		Some(Value::Str(_)) => "string",
		Some(Value::Int(_)) => "integer",
		Some(Value::Float(_) | Value::Number(_)) => "number",
		Some(Value::Bool(_)) => "boolean",
		Some(Value::Null) => "null",
		Some(Value::Date(_)) => "date",
		Some(Value::Map) => "object",
		Some(Value::List) => "array",
		_ => "value",
	}
}

/// The text the inline editor starts with for scalar `id`.
pub fn edit_text(tree: &Tree, text: Option<&str>, id: NodeId) -> String {
	match &tree.node(id).value {
		Value::Str(s) => s.clone(),
		_ => literal(tree, text, id).into_owned(),
	}
}

/// A dotted path for Copy Path: `server.port`, `jobs[0].name`,
/// `["a.b"].c` for keys that are not plain words.
pub fn dotted(path: &[Seg]) -> String {
	let mut s = String::new();
	for seg in path {
		match seg {
			Seg::Key(k)
				if !k.is_empty()
					&& k
						.chars()
						.all(|c| c.is_alphanumeric() || c == '_' || c == '-') =>
			{
				if !s.is_empty() {
					s.push('.');
				}
				s.push_str(k);
			},
			Seg::Key(k) => {
				let _ = write!(s, "[{}]", serde_json::Value::String(k.clone()));
			},
			Seg::Index(i) => {
				let _ = write!(s, "[{i}]");
			},
		}
	}
	s
}

/// The row of node `id` among `rows` (its entry row, else its grid row).
pub fn row_of(rows: &[Row], id: NodeId) -> Option<usize> {
	rows.iter().position(|r| match r.kind {
		Kind::Entry { node } => node == id,
		Kind::GridRow { item, .. } => item == id,
		_ => false,
	})
}

/// The node row `row` stands for (a comment's node, a grid's list, an
/// option's map).
pub const fn node_of(row: &Row) -> Option<NodeId> {
	match row.kind {
		Kind::Entry { node } | Kind::Comment { node, .. } => Some(node),
		Kind::GridRow { item, .. } => Some(item),
		Kind::GridHead { list } | Kind::GridAdd { list } => Some(list),
		Kind::AddOption { map, .. } => Some(map),
		Kind::Inherited { .. } => None,
	}
}

/// Whether the keyboard selection may rest on `row`.
pub const fn selectable(row: &Row) -> bool {
	!matches!(row.kind, Kind::Comment { .. } | Kind::GridHead { .. })
}

/// A key for a copy of member `name` in a map that has `taken` keys:
/// `name_copy`, `name_copy2`, …
pub fn copy_key(name: &str, taken: &dyn Fn(&str) -> bool) -> String {
	let base = format!("{name}_copy");
	if !taken(&base) {
		return base;
	}
	let mut n = 2;
	loop {
		let key = format!("{base}{n}");
		if !taken(&key) {
			return key;
		}
		n += 1;
	}
}

#[cfg(test)]
mod tests {
	use stencil_data::{Comment, Comments, Key, Node};

	use super::*;

	/// A small builder over [`Tree`] without spans.
	struct B(Tree);

	impl B {
		fn new(root: Value) -> Self {
			Self(Tree::new(Format::Json, Node::new(root, 0..0)))
		}

		fn key(&mut self, parent: NodeId, key: &str, value: Value) -> NodeId {
			self.0.add(parent, Node {
				key: Some(Key { name: key.into(), span: 0..0 }),
				..Node::new(value, 0..0)
			})
		}

		fn item(&mut self, parent: NodeId, value: Value) -> NodeId {
			self.0.add(parent, Node::new(value, 0..0))
		}

		fn comment(&mut self, id: NodeId, text: &str) {
			self.0.node_mut(id).comments =
				Comments { before: vec![Comment { text: text.into(), span: 0..0 }], after: None };
		}
	}

	fn s(v: &str) -> Value {
		Value::Str(v.into())
	}

	/// The config of the outline mockup.
	fn config() -> (Tree, [NodeId; 6]) {
		let mut b = B::new(Value::Map);
		let server = b.key(NodeId::ROOT, "server", Value::Map);
		b.comment(server, "Server settings. Restart required.");
		b.key(server, "host", s("0.0.0.0"));
		let port = b.key(server, "port", Value::Int(9090));
		let features = b.key(NodeId::ROOT, "features", Value::Map);
		let beta = b.key(features, "beta", Value::List);
		b.item(beta, s("search"));
		b.item(beta, s("export"));
		let jobs = b.key(NodeId::ROOT, "jobs", Value::List);
		for (name, every, on) in [("cleanup", "1h", true), ("digest", "24h", false)] {
			let job = b.item(jobs, Value::Map);
			b.key(job, "name", s(name));
			b.key(job, "every", s(every));
			b.key(job, "enabled", Value::Bool(on));
		}
		(b.0, [server, port, features, beta, jobs, NodeId::ROOT])
	}

	fn kinds(rows: &Rows) -> Vec<(&'static str, u16)> {
		rows
			.rows
			.iter()
			.map(|r| {
				let k = match r.kind {
					Kind::Comment { .. } => "comment",
					Kind::Entry { .. } => "entry",
					Kind::GridHead { .. } => "head",
					Kind::GridRow { .. } => "record",
					Kind::GridAdd { .. } => "new row",
					Kind::AddOption { .. } => "add option",
					Kind::Inherited { .. } => "inherited",
				};
				(k, r.depth)
			})
			.collect()
	}

	#[test]
	fn rows_carry_comments_chips_and_grids() {
		let (tree, [_, _, _, beta, jobs, _]) = config();
		assert_eq!(shape(&tree, beta), Shape::Chips);
		assert_eq!(
			shape(&tree, jobs),
			Shape::Grid(vec!["name".into(), "every".into(), "enabled".into()])
		);
		let rows = flatten(&tree, None, &Folds::default(), "", Extras::default());
		assert_eq!(kinds(&rows), [
			("comment", 0),
			("entry", 0),
			("entry", 1),
			("entry", 1),
			("entry", 0),
			("entry", 1),
			("entry", 0),
			("head", 1),
			("record", 1),
			("record", 1),
			("new row", 1),
		]);
		assert_eq!(rows.grids[&jobs].columns.len(), 3);
	}

	#[test]
	fn grids_need_same_shaped_records() {
		let mut b = B::new(Value::List);
		let a = b.item(NodeId::ROOT, Value::Map);
		b.key(a, "id", Value::Int(1));
		let c = b.item(NodeId::ROOT, Value::Map);
		b.key(c, "name", s("x"));
		assert_eq!(shape(&b.0, NodeId::ROOT), Shape::List);
		let mut b = B::new(Value::List);
		let a = b.item(NodeId::ROOT, Value::Map);
		let deep = b.key(a, "tags", Value::List);
		b.item(deep, s("x"));
		assert_eq!(shape(&b.0, NodeId::ROOT), Shape::List);
		// A JSON Lines root of uniform records is a grid at the top level.
		let mut b = B::new(Value::List);
		b.0.stream = true;
		for i in 0..3 {
			let r = b.item(NodeId::ROOT, Value::Map);
			b.key(r, "id", Value::Int(i));
			b.key(r, "ok", Value::Bool(true));
		}
		let rows = flatten(&b.0, None, &Folds::default(), "", Extras::default());
		assert_eq!(kinds(&rows), [
			("head", 0),
			("record", 0),
			("record", 0),
			("record", 0),
			("new row", 0)
		]);
	}

	#[test]
	fn long_or_commented_scalar_lists_are_rows() {
		let mut b = B::new(Value::List);
		let x = b.item(NodeId::ROOT, s("a"));
		b.item(NodeId::ROOT, s("b"));
		assert_eq!(shape(&b.0, NodeId::ROOT), Shape::Chips);
		b.comment(x, "first");
		assert_eq!(shape(&b.0, NodeId::ROOT), Shape::List);
		let mut b = B::new(Value::List);
		for _ in 0..3 {
			b.item(NodeId::ROOT, s(&"x".repeat(100)));
		}
		assert_eq!(shape(&b.0, NodeId::ROOT), Shape::List);
	}

	#[test]
	fn folding_hides_children_by_path() {
		let (tree, [server, ..]) = config();
		let mut folds = Folds::default();
		let h = node_hash(&tree, server);
		folds.set(h, 0, false, false);
		let rows = flatten(&tree, None, &folds, "", Extras::default());
		assert_eq!(rows.rows.len(), 9);
		assert!(!folds.open(h, 0, false));
		assert_eq!(preview(&tree, server), "{ host, port }");
		folds.set(h, 0, false, true);
		assert_eq!(
			flatten(&tree, None, &folds, "", Extras::default())
				.rows
				.len(),
			11
		);
		// Big trees open their top level only.
		assert!(folds.open(h, 0, true));
		assert!(!folds.open(h, 1, true));
	}

	#[test]
	fn filter_keeps_matches_and_ancestors() {
		let (tree, [server, port, ..]) = config();
		let rows = flatten(&tree, None, &Folds::default(), "9090", Extras::default());
		let nodes: Vec<_> = rows.rows.iter().filter_map(node_of).collect();
		assert_eq!(nodes, [server, port]);
		assert_eq!(rows.hits, 1);
		assert!(rows.rows[1].hit && !rows.rows[0].hit);
		// Values match too; a matched container keeps what it holds.
		let rows = flatten(
			&tree,
			None,
			&Folds::default(),
			"EXPORT".to_lowercase().as_str(),
			Extras::default(),
		);
		assert_eq!(rows.hits, 1);
		let rows = flatten(&tree, None, &Folds::default(), "server", Extras::default());
		assert_eq!(
			rows
				.rows
				.iter()
				.filter(|r| matches!(r.kind, Kind::Entry { .. }))
				.count(),
			3
		);
		assert_eq!(find_ci("Größe", "öß"), Some(2..6));
		assert_eq!(find_ci("Server", "ver"), Some(3..6));
	}

	#[test]
	fn extras_add_inherited_and_option_rows() {
		let (tree, [server, ..]) = config();
		let h = node_hash(&tree, server);
		let mut options = HashMap::default();
		options.insert(h, 7);
		let keys = ["host".to_owned(), "strict".to_owned()];
		let extras = Extras { options: Some(&options), inherited: Some((h, &keys)) };
		let rows = flatten(&tree, None, &Folds::default(), "", extras);
		let k = kinds(&rows);
		// `host` is set here, so only `strict` is inherited.
		assert_eq!(&k[2..6], [("entry", 1), ("entry", 1), ("inherited", 1), ("add option", 1)]);
		assert!(matches!(rows.rows[5].kind, Kind::AddOption { count: 7, .. }));
	}

	#[test]
	fn input_keeps_types() {
		let int = Value::Int(1);
		let string = s("x");
		assert_eq!(convert("9090", Some(&int), Format::Toml, &[]), Typed::Int(9090));
		assert_eq!(convert("90a", Some(&int), Format::Toml, &[]), Typed::Str("90a".into()));
		assert_eq!(convert("0x1F", Some(&int), Format::Toml, &[]), Typed::Literal("0x1F".into()));
		assert_eq!(convert("1.5", Some(&int), Format::Json, &[]), Typed::Float(1.5));
		assert_eq!(convert("42", Some(&string), Format::Json, &[]), Typed::Str("42".into()));
		assert_eq!(convert("true", Some(&string), Format::Yaml, &[]), Typed::Str("true".into()));
		assert_eq!(convert("\"42", None, Format::Json, &[]), Typed::Str("42".into()));
		assert_eq!(convert("\"a\\tb\"", None, Format::Json, &[]), Typed::Str("a\tb".into()));
		assert_eq!(convert("true", None, Format::Json, &[]), Typed::Bool(true));
		assert_eq!(convert("null", None, Format::Json, &[]), Typed::Null);
		assert_eq!(convert("null", None, Format::Toml, &[]), Typed::Str("null".into()));
		assert_eq!(convert("[1, 2]", None, Format::Toml, &[]), Typed::Literal("[1, 2]".into()));
		assert_eq!(
			convert("1979-05-27", None, Format::Toml, &[]),
			Typed::Literal("1979-05-27".into())
		);
		assert_eq!(convert("1979-05-27", None, Format::Json, &[]), Typed::Str("1979-05-27".into()));
		assert_eq!(convert("hello", None, Format::Json, &[]), Typed::Str("hello".into()));
		assert_eq!(convert("", None, Format::Json, &[]), Typed::Str(String::new()));
		// INI family values are strings; the schema's types win over guesses.
		assert_eq!(convert("8080", None, Format::Env, &[]), Typed::Str("8080".into()));
		assert_eq!(convert("8080", None, Format::Json, &[Type::String]), Typed::Str("8080".into()));
		assert_eq!(convert("8080", Some(&string), Format::Json, &[Type::Integer]), Typed::Int(8080));
		assert_eq!(convert("1.0", Some(&Value::Float(2.0)), Format::Json, &[]), Typed::Float(1.0));
		assert_eq!(convert("false", Some(&Value::Bool(true)), Format::Json, &[]), Typed::Bool(false));
		assert_eq!(hint(Some(&int), &[]), "integer");
		assert_eq!(hint(Some(&int), &[Type::Null, Type::String]), "string");
	}

	#[test]
	fn paths_and_copy_keys() {
		let path = [Seg::key("jobs"), Seg::Index(0), Seg::key("a.b")];
		assert_eq!(dotted(&path), "jobs[0][\"a.b\"]");
		assert_eq!(dotted(&[Seg::key("server"), Seg::key("port")]), "server.port");
		let taken = |k: &str| k == "a_copy";
		assert_eq!(copy_key("a", &taken), "a_copy2");
		let (tree, [_, port, ..]) = config();
		assert_eq!(node_hash(&tree, port), path_hash(&[Seg::key("server"), Seg::key("port")]));
		assert_eq!(literal(&tree, None, port), "9090");
	}
}
