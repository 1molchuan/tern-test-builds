//! The form's logic apart from the DOM: which manifest a path is, its
//! dependency groups and rows, what the lockfile says about them, the text
//! the version popover writes, and edits that take several steps (moving a
//! dependency between tables, inserting into a table that may not exist).

use std::path::{Path, PathBuf};

use stencil_data::{EditError, Format, New, NodeId, Op, Seg, Splice, Tree, Value};
use stencil_deps::{
	Ecosystem, cargo,
	lock::{Lock, Package},
	npm,
	semver::{Flavor, Range as Req, Style, Version},
};

/// Which manifest a form shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Recipe {
	/// `package.json`.
	Npm,
	/// `Cargo.toml`.
	Cargo,
}

impl Recipe {
	/// The recipe of the file at `path`, by its name.
	pub fn of(path: &str) -> Option<Self> {
		let name = Path::new(path).file_name()?.to_str()?;
		if name.eq_ignore_ascii_case("package.json") {
			Some(Self::Npm)
		} else if name.eq_ignore_ascii_case("Cargo.toml") {
			Some(Self::Cargo)
		} else {
			None
		}
	}

	/// Its range syntax.
	pub const fn flavor(self) -> Flavor {
		match self {
			Self::Npm => Flavor::Npm,
			Self::Cargo => Flavor::Cargo,
		}
	}

	/// Its registry.
	pub const fn ecosystem(self) -> Ecosystem {
		match self {
			Self::Npm => Ecosystem::Npm,
			Self::Cargo => Ecosystem::Cargo,
		}
	}
}

/// A manifest as read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Manifest {
	/// `package.json`.
	Npm(npm::Manifest),
	/// `Cargo.toml`.
	Cargo(cargo::Manifest),
}

impl Manifest {
	/// Reads `text` as `recipe`'s manifest.
	pub fn parse(recipe: Recipe, text: &str) -> Option<Self> {
		match recipe {
			Recipe::Npm => npm::Manifest::parse(text).ok().map(Self::Npm),
			Recipe::Cargo => cargo::Manifest::parse(text).ok().map(Self::Cargo),
		}
	}

	/// The package's own name.
	pub fn name(&self) -> Option<&str> {
		match self {
			Self::Npm(m) => m.name.as_deref(),
			Self::Cargo(m) => m.package.as_ref()?.name.as_deref(),
		}
	}
}

/// A dependency table: a tab of the form.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Group {
	/// A `package.json` table.
	Npm(npm::Group),
	/// A `Cargo.toml` table, under `[target.'…']` when it names a target.
	Cargo(cargo::DepKind, Option<String>),
}

impl Group {
	/// The table's key in `Cargo.toml`.
	pub const fn cargo_table(kind: cargo::DepKind) -> &'static str {
		match kind {
			cargo::DepKind::Normal => "dependencies",
			cargo::DepKind::Dev => "dev-dependencies",
			cargo::DepKind::Build => "build-dependencies",
		}
	}

	/// The table's path from the root.
	pub fn path(&self) -> Vec<Seg> {
		match self {
			Self::Npm(g) => vec![Seg::key(g.key())],
			Self::Cargo(kind, None) => vec![Seg::key(Self::cargo_table(*kind))],
			Self::Cargo(kind, Some(t)) => {
				vec![Seg::key("target"), Seg::key(t.as_str()), Seg::key(Self::cargo_table(*kind))]
			},
		}
	}

	/// Every key a dependency table has at the root (new tables go after
	/// the last of them).
	pub const fn roots(recipe: Recipe) -> &'static [&'static str] {
		match recipe {
			Recipe::Npm => {
				&["dependencies", "devDependencies", "peerDependencies", "optionalDependencies"]
			},
			Recipe::Cargo => &["dependencies", "dev-dependencies", "build-dependencies", "target"],
		}
	}
}

/// Where a dependency comes from, as the form shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
	/// A registry: its version is a range.
	Registry,
	/// The workspace root's (`x.workspace = true`, npm `workspace:`).
	Workspace,
	/// A path (`path = "…"`, npm `file:`/`link:`).
	Path(String),
	/// A git repository or a URL.
	Git(String),
}

/// A dependency row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
	/// Its key.
	pub name:     String,
	/// The package it names (Cargo's `package = "…"`, else `name`).
	pub package:  String,
	/// The range or requirement as written.
	pub req:      Option<String>,
	/// Its table.
	pub group:    Group,
	/// Where from.
	pub origin:   Origin,
	/// Cargo `features`.
	pub features: Vec<String>,
	/// Cargo `optional = true`.
	pub optional: bool,
	/// Cargo `default-features` (false: `default-features = false`).
	pub defaults: bool,
}

/// The rows of `manifest`, in its order.
pub fn rows(manifest: &Manifest) -> Vec<Row> {
	match manifest {
		Manifest::Npm(m) => m
			.deps
			.iter()
			.map(|d| Row {
				name:     d.name.clone(),
				package:  d.name.clone(),
				req:      Some(d.range.clone()),
				group:    Group::Npm(d.group),
				origin:   npm_origin(&d.range),
				features: Vec::new(),
				optional: d.group == npm::Group::Optional,
				defaults: true,
			})
			.collect(),
		Manifest::Cargo(m) => m
			.deps
			.iter()
			.map(|d| Row {
				name:     d.name.clone(),
				package:  d.package.clone().unwrap_or_else(|| d.name.clone()),
				req:      d.req.clone(),
				group:    Group::Cargo(d.kind, d.target.clone()),
				origin:   match &d.source {
					cargo::Source::Registry(_) => Origin::Registry,
					cargo::Source::Workspace => Origin::Workspace,
					cargo::Source::Path(p) => Origin::Path(p.clone()),
					cargo::Source::Git { url, .. } => Origin::Git(url.clone()),
				},
				features: d.features.clone(),
				optional: d.optional,
				defaults: d.default_features,
			})
			.collect(),
	}
}

/// Where an npm range points.
fn npm_origin(range: &str) -> Origin {
	if range.starts_with("workspace:") {
		Origin::Workspace
	} else if let Some(path) = range
		.strip_prefix("file:")
		.or_else(|| range.strip_prefix("link:"))
	{
		Origin::Path(path.to_owned())
	} else if range.contains("://") || range.starts_with("git") || range.starts_with("github:") {
		Origin::Git(range.to_owned())
	} else {
		Origin::Registry
	}
}

/// The tabs: each group with its count, in the form's order. The main
/// table always shows; the others only when they have rows.
pub fn groups(recipe: Recipe, rows: &[Row]) -> Vec<(Group, usize)> {
	let count = |g: &Group| rows.iter().filter(|r| &r.group == g).count();
	let mut out: Vec<(Group, usize)> = Vec::new();
	match recipe {
		Recipe::Npm => {
			for g in npm::Group::ALL {
				let g = Group::Npm(g);
				let n = count(&g);
				if n > 0 || g == Group::Npm(npm::Group::Prod) {
					out.push((g, n));
				}
			}
		},
		Recipe::Cargo => {
			for kind in [cargo::DepKind::Normal, cargo::DepKind::Dev, cargo::DepKind::Build] {
				let g = Group::Cargo(kind, None);
				let n = count(&g);
				if n > 0 || kind == cargo::DepKind::Normal {
					out.push((g, n));
				}
			}
			for r in rows {
				if matches!(r.group, Group::Cargo(_, Some(_)))
					&& !out.iter().any(|(g, _)| *g == r.group)
				{
					out.push((r.group.clone(), count(&r.group)));
				}
			}
		},
	}
	out
}

/// The lockfile beside a manifest in `dir`: npm's detected manager's
/// lockfile in `dir` or a parent, Cargo's `Cargo.lock` at the workspace
/// root.
pub fn find_lock(manifest: &Manifest, dir: &Path) -> Option<PathBuf> {
	match manifest {
		Manifest::Npm(m) => {
			let name = npm::Manager::detect(m, dir).lockfile();
			dir.ancestors().map(|d| d.join(name)).find(|p| p.is_file())
		},
		Manifest::Cargo(_) => {
			let root = cargo::workspace_root(dir).unwrap_or_else(|| dir.to_path_buf());
			Some(root.join("Cargo.lock")).filter(|p| p.is_file())
		},
	}
}

/// The package `name` locked for the manifest's package `member`: the
/// version its member entry depends on, else the one `req` allows, else
/// the first locked.
pub fn locked<'a>(
	lock: &'a Lock,
	member: Option<&str>,
	name: &str,
	req: Option<&Req>,
) -> Option<&'a Package> {
	let owner = lock
		.packages
		.iter()
		.position(|p| p.member && member.is_some_and(|m| p.name == m))
		.or_else(|| lock.packages.iter().position(|p| p.member));
	if let Some(owner) = owner
		&& let Some(&dep) = lock.packages[owner]
			.deps
			.iter()
			.find(|&&d| lock.packages.get(d).is_some_and(|p| p.name == name))
	{
		return lock.packages.get(dep);
	}
	let mut named = lock.packages.iter().filter(|p| p.name == name && !p.member);
	let first = named.clone().next();
	match req {
		Some(req) => named
			.find(|p| Version::parse(&p.version).is_some_and(|v| req.matches(&v)))
			.or(first),
		None => first,
	}
}

/// Whether `row`'s locked `version` falls outside its range.
pub fn outside(row: &Row, flavor: Flavor, version: &str) -> bool {
	let (Some(req), Some(v)) =
		(row.req.as_deref().and_then(|r| Req::parse(r, flavor)), Version::parse(version))
	else {
		return false;
	};
	!req.matches(&v)
}

/// The rows the lock is behind on: a registry dependency it lacks, or
/// locks at a version outside its range (npm peers aside: managers may
/// leave them out).
pub fn stale<'a>(
	recipe: Recipe,
	rows: &'a [Row],
	lock: &Lock,
	member: Option<&str>,
) -> Vec<&'a Row> {
	let flavor = recipe.flavor();
	rows
		.iter()
		.filter(|r| r.origin == Origin::Registry && r.group != Group::Npm(npm::Group::Peer))
		.filter(|r| {
			let Some(req) = r.req.as_deref().and_then(|t| Req::parse(t, flavor)) else {
				return false;
			};
			match locked(lock, member, &r.package, Some(&req)) {
				None => true,
				Some(p) => Version::parse(&p.version).is_some_and(|v| !req.matches(&v)),
			}
		})
		.collect()
}

/// The other versions of `name` in the lock than `version`, newest first.
pub fn also<'a>(lock: &'a Lock, name: &str, version: &str) -> Vec<&'a str> {
	let mut out: Vec<&str> = lock
		.packages
		.iter()
		.filter(|p| p.name == name && p.version != version)
		.map(|p| p.version.as_str())
		.collect();
	out.sort_by(|a, b| Version::parse(b).cmp(&Version::parse(a)));
	out.dedup();
	out
}

/// The requirement that would let `req` take `other` (a duplicate's
/// version), written as `req` is.
pub fn unify(req: &str, flavor: Flavor, other: &str) -> Option<String> {
	let r = Req::parse(req, flavor)?;
	let v = Version::parse(other)?;
	if r.matches(&v) || r.style() == Style::Other {
		return None;
	}
	Some(r.with(&v, r.style()))
}

/// The version a range starts at: `^1.2` → `1.2.0`, `~0.13` → `0.13.0`,
/// `=1.0.1` → `1.0.1` (`None`: no version to read).
pub fn floor(text: &str) -> Option<Version> {
	let t = text.trim().trim_start_matches(['^', '~', '=', 'v', ' ']);
	let t = t.split([' ', ',', '|']).next()?;
	let (core, rest) = match t.find(['-', '+']) {
		Some(i) => (&t[..i], &t[i..]),
		None => (t, ""),
	};
	let parts: Vec<&str> = core.split('.').collect();
	if parts.is_empty()
		|| parts.len() > 3
		|| parts
			.iter()
			.any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
	{
		return None;
	}
	let mut full = parts.join(".");
	for _ in parts.len()..3 {
		full.push_str(".0");
	}
	full.push_str(rest);
	Version::parse(&full)
}

/// `version` written fresh in `style`.
pub fn fresh(version: &Version, style: Style, flavor: Flavor) -> String {
	match (style, flavor) {
		(Style::Tilde, _) => format!("~{version}"),
		(Style::Exact, Flavor::Npm) => version.to_string(),
		(Style::Exact, Flavor::Cargo) => format!("={version}"),
		(Style::Caret | Style::Other, Flavor::Npm) => format!("^{version}"),
		(Style::Caret | Style::Other, Flavor::Cargo) => version.to_string(),
	}
}

/// What the version popover writes for range `current`: `pick` (or the
/// version `current` starts at) in `style`, keeping how `current` is
/// written where it can (`None`: nothing to write).
pub fn rewrite(
	current: &str,
	flavor: Flavor,
	pick: Option<&Version>,
	style: Style,
) -> Option<String> {
	let base = pick.cloned().or_else(|| floor(current))?;
	Some(match Req::parse(current, flavor) {
		Some(r) if r.style() != Style::Other && style != Style::Other => r.with(&base, style),
		_ => fresh(&base, style, flavor),
	})
}

/// The style after `style` when ⇥ cycles the popover's segments.
pub const fn cycle(style: Style) -> Style {
	match style {
		Style::Caret => Style::Tilde,
		Style::Tilde => Style::Exact,
		Style::Exact | Style::Other => Style::Caret,
	}
}

/// The line the popover's footer shows: the entry ⏎ writes.
pub fn writes(recipe: Recipe, name: &str, text: &str) -> String {
	match recipe {
		Recipe::Npm => format!("\"{name}\": \"{text}\""),
		Recipe::Cargo => format!("{name} = \"{text}\""),
	}
}

/// The order key of a name (case aside).
fn order(name: &str) -> String {
	name.to_lowercase()
}

/// Whether `names` are in alphabetical order.
pub fn is_sorted(names: &[&str]) -> bool {
	names.windows(2).all(|w| order(w[0]) <= order(w[1]))
}

/// Where `new` goes among `names`: its alphabetical place when they are
/// sorted, else the end.
pub fn insert_index(names: &[&str], new: &str) -> usize {
	if is_sorted(names) {
		let key = order(new);
		names.partition_point(|n| order(n) <= key)
	} else {
		names.len()
	}
}

/// `text` with `key` = `value` inserted into the table at `table`: at its
/// alphabetical place when the table is sorted, else last. A missing table
/// (and any missing one above it) is created first, after the last of the
/// root's `roots` keys.
///
/// # Errors
///
/// What [`stencil_data::edit`] refuses.
pub fn insert(
	tree: &Tree,
	text: &str,
	table: &[Seg],
	roots: &[&str],
	key: &str,
	value: New<'_>,
) -> Result<String, EditError> {
	let mut at = NodeId::ROOT;
	let mut depth = 0;
	while depth < table.len() {
		match tree.find(&table[..=depth]) {
			Some(id) if tree.node(id).value == Value::Map => {
				at = id;
				depth += 1;
			},
			Some(_) => return Err(EditError::Missing),
			None => break,
		}
	}
	let names: Vec<&str> = tree
		.node(at)
		.children
		.iter()
		.filter_map(|&c| tree.node(c).name())
		.collect();
	if depth == table.len() {
		let index = insert_index(&names, key);
		let splices =
			stencil_data::edit(tree, text, &Op::Insert { parent: at, index, key: Some(key), value })?;
		return Ok(stencil_data::apply(text, &splices));
	}
	let name = table[depth].to_string();
	let index = if depth == 0 {
		tree
			.node(at)
			.children
			.iter()
			.rposition(|&c| tree.node(c).name().is_some_and(|n| roots.contains(&n)))
			.map_or(names.len(), |i| i + 1)
	} else {
		insert_index(&names, &name)
	};
	let splices = stencil_data::edit(tree, text, &Op::Insert {
		parent: at,
		index,
		key: Some(&name),
		value: New::Map,
	})?;
	let grown = stencil_data::apply(text, &splices);
	let tree = stencil_data::parse(tree.format, &grown);
	if !tree.errors.is_empty() {
		return Err(EditError::Broken);
	}
	insert(&tree, &grown, table, roots, key, value)
}

/// `text` with map member `node` moved into the table at `to` (see
/// [`insert`]): removed, then inserted with its value.
///
/// # Errors
///
/// What [`stencil_data::edit`] refuses.
pub fn move_entry(
	tree: &Tree,
	text: &str,
	node: NodeId,
	to: &[Seg],
	roots: &[&str],
) -> Result<String, EditError> {
	let n = tree.get(node).ok_or(EditError::Missing)?;
	let key = n.name().ok_or(EditError::Missing)?.to_owned();
	let json = tree.to_json(node);
	let removed = stencil_data::apply(text, &stencil_data::edit(tree, text, &Op::Remove { node })?);
	let after = stencil_data::parse(tree.format, &removed);
	let literal = &text[n.span.clone()];
	let json_family = matches!(tree.format, Format::Json | Format::Jsonc | Format::Json5);
	let value = match &n.value {
		Value::Str(s) => New::Str(s),
		_ if n.inline || json_family => New::Literal(literal),
		_ => New::Json(&json),
	};
	insert(&after, &removed, to, roots, &key, value)
}

/// The one splice that turns `old` into `new` (their common start and end
/// kept).
pub fn splice(old: &str, new: &str) -> Splice {
	let mut start = old
		.bytes()
		.zip(new.bytes())
		.take_while(|(a, b)| a == b)
		.count();
	while !old.is_char_boundary(start) || !new.is_char_boundary(start) {
		start -= 1;
	}
	let max = old.len().min(new.len()) - start;
	let mut end = old
		.bytes()
		.rev()
		.zip(new.bytes().rev())
		.take(max)
		.take_while(|(a, b)| a == b)
		.count();
	while !old.is_char_boundary(old.len() - end) || !new.is_char_boundary(new.len() - end) {
		end -= 1;
	}
	Splice { range: start..old.len() - end, text: new[start..new.len() - end].to_owned() }
}

/// How a "More fields" row previews its value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Preview {
	/// As text (`{ node }`, `[3]`, `"MIT"`).
	Text(String),
	/// `workspace = true` alone: inherited from the workspace.
	Workspace,
}

/// A key as a preview shows it: bare when it reads as a name, else quoted.
fn shown_key(key: &str) -> String {
	if !key.is_empty()
		&& key
			.bytes()
			.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
	{
		key.to_owned()
	} else {
		format!("\"{key}\"")
	}
}

/// Node `id`'s value in a line: a map's first keys, a list's length, a
/// scalar as written.
pub fn preview(tree: &Tree, text: &str, id: NodeId) -> Preview {
	const MAX: usize = 36;
	let node = tree.node(id);
	match &node.value {
		Value::Map => {
			if node.children.len() == 1
				&& tree.node(node.children[0]).name() == Some("workspace")
				&& tree.node(node.children[0]).value == Value::Bool(true)
			{
				return Preview::Workspace;
			}
			let mut s = String::from("{ ");
			for (i, &c) in node.children.iter().enumerate() {
				// A dotted table (`[a.docs.rs]`) reads as its dotted key.
				let mut key = shown_key(tree.node(c).name().unwrap_or_default());
				let mut at = tree.node(c);
				while at.value == Value::Map && at.span.is_empty() && at.children.len() == 1 {
					at = tree.node(at.children[0]);
					key.push('.');
					key.push_str(&shown_key(at.name().unwrap_or_default()));
				}
				if i > 0 && s.len() + key.len() > MAX {
					s.push_str(", …");
					break;
				}
				if i > 0 {
					s.push_str(", ");
				}
				s.push_str(&key);
			}
			s.push_str(" }");
			Preview::Text(if node.children.is_empty() {
				String::from("{ }")
			} else {
				s
			})
		},
		Value::List => Preview::Text(format!("[{}]", node.children.len())),
		_ => {
			let raw = text.get(node.span.clone()).unwrap_or_default();
			let line = raw.lines().next().unwrap_or_default();
			let mut out: String = line.chars().take(MAX).collect();
			if out.len() < raw.len() {
				out.push('…');
			}
			Preview::Text(out)
		},
	}
}

/// The `[package]` fields Cargo's form shows itself.
pub const CARGO_PACKAGE: &[&str] =
	&["name", "version", "edition", "rust-version", "license", "description"];

/// The "More fields" rows: top-level keys the form doesn't show (and
/// Cargo's other `[package]` fields), with their paths and labels.
pub fn more(tree: &Tree, recipe: Recipe) -> Vec<(Vec<Seg>, String)> {
	let fields = match recipe {
		Recipe::Npm => npm::Manifest::FIELDS,
		Recipe::Cargo => cargo::Manifest::FIELDS,
	};
	let mut out = Vec::new();
	if !tree.errors.is_empty() || tree.root().value != Value::Map {
		return out;
	}
	for &c in &tree.root().children {
		let Some(name) = tree.node(c).name() else {
			continue;
		};
		if !fields.contains(&name) {
			out.push((vec![Seg::key(name)], name.to_owned()));
		}
	}
	if recipe == Recipe::Cargo
		&& let Some(pkg) = tree.child(NodeId::ROOT, "package")
	{
		for &c in &tree.node(pkg).children {
			let Some(name) = tree.node(c).name() else {
				continue;
			};
			if !CARGO_PACKAGE.contains(&name) {
				out.push((vec![Seg::key("package"), Seg::key(name)], format!("package.{name}")));
			}
		}
	}
	out
}

/// The Cargo dependencies a feature turns on, through the features it
/// enables (each once, in order).
pub fn enabled_deps(features: &[cargo::Feature], name: &str) -> Vec<String> {
	let mut deps = Vec::new();
	let mut seen = vec![name.to_owned()];
	let mut stack = vec![name.to_owned()];
	while let Some(f) = stack.pop() {
		let Some(feature) = features.iter().find(|x| x.name == f) else {
			continue;
		};
		for e in &feature.enables {
			match e {
				cargo::Enable::Feature(g) => {
					if !seen.contains(g) {
						seen.push(g.clone());
						stack.push(g.clone());
					}
				},
				cargo::Enable::Dep(d) | cargo::Enable::DepFeature { dep: d, weak: false, .. } => {
					if !deps.contains(d) {
						deps.push(d.clone());
					}
				},
				cargo::Enable::DepFeature { weak: true, .. } => {},
			}
		}
	}
	deps
}

/// How an enable is written in `[features]`.
pub fn enable_text(e: &cargo::Enable) -> String {
	match e {
		cargo::Enable::Feature(f) => f.clone(),
		cargo::Enable::Dep(d) => format!("dep:{d}"),
		cargo::Enable::DepFeature { dep, feature, weak } => {
			format!("{dep}{}/{feature}", if *weak { "?" } else { "" })
		},
	}
}

/// A civil date `(year, month 1–12)` of Unix second `secs`.
pub fn year_month(secs: i64) -> (i64, u32) {
	// Howard Hinnant's days-to-civil.
	let z = secs.div_euclid(86_400) + 719_468;
	let era = z.div_euclid(146_097);
	let doe = z - era * 146_097;
	let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
	let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
	let mp = (5 * doy + 2) / 153;
	let m = if mp < 10 { mp + 3 } else { mp - 9 };
	let y = yoe + era * 400 + i64::from(m <= 2);
	(y, u32::try_from(m).unwrap_or(1))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_popover_rewrites_in_the_chosen_style() {
		let v = Version::parse("3.24.1").unwrap();
		assert_eq!(
			rewrite("^3.23.8", Flavor::Npm, Some(&v), Style::Caret).as_deref(),
			Some("^3.24.1")
		);
		assert_eq!(
			rewrite("^3.23.8", Flavor::Npm, Some(&v), Style::Tilde).as_deref(),
			Some("~3.24.1")
		);
		assert_eq!(
			rewrite("^3.23.8", Flavor::Npm, Some(&v), Style::Exact).as_deref(),
			Some("3.24.1")
		);
		// No version picked: the range's own, restyled.
		assert_eq!(rewrite("^3.23.8", Flavor::Npm, None, Style::Tilde).as_deref(), Some("~3.23.8"));
		// A tag is no range: written fresh.
		assert_eq!(
			rewrite("latest", Flavor::Npm, Some(&v), Style::Caret).as_deref(),
			Some("^3.24.1")
		);
		let two = Version::parse("2.0.0").unwrap();
		assert_eq!(rewrite("1", Flavor::Cargo, Some(&two), Style::Caret).as_deref(), Some("2"));
		assert_eq!(rewrite("1", Flavor::Cargo, Some(&two), Style::Exact).as_deref(), Some("=2.0.0"));
		assert_eq!(writes(Recipe::Npm, "zod", "^3.24.1"), "\"zod\": \"^3.24.1\"");
		assert_eq!(writes(Recipe::Cargo, "serde", "1"), "serde = \"1\"");
		assert_eq!(cycle(Style::Caret), Style::Tilde);
		assert_eq!(cycle(Style::Exact), Style::Caret);
	}

	#[test]
	fn floors_read_partial_versions() {
		assert_eq!(floor("^1.2").map(|v| v.to_string()).as_deref(), Some("1.2.0"));
		assert_eq!(floor("~0.13").map(|v| v.to_string()).as_deref(), Some("0.13.0"));
		assert_eq!(floor("=1.0.1-rc.1").map(|v| v.to_string()).as_deref(), Some("1.0.1-rc.1"));
		assert_eq!(floor(">=1 <2"), None);
		assert_eq!(floor("latest"), None);
		assert_eq!(floor("1.x"), None);
	}

	#[test]
	fn alphabetical_inserts_only_into_sorted_tables() {
		assert_eq!(insert_index(&["clsx", "react", "zod"], "lodash"), 1);
		assert_eq!(insert_index(&["clsx", "react", "zod"], "zzz"), 3);
		assert_eq!(insert_index(&["@a/b", "Clsx", "react"], "clsy"), 2);
		assert_eq!(insert_index(&["react", "clsx"], "lodash"), 2);
		assert_eq!(insert_index(&[], "a"), 0);
	}

	fn lock(packages: &[(&str, &str, bool, &[usize])]) -> Lock {
		Lock {
			ecosystem: Ecosystem::Npm,
			packages:  packages
				.iter()
				.map(|&(name, version, member, deps)| Package {
					name: name.into(),
					version: version.into(),
					source: None,
					checksum: None,
					deps: deps.to_vec(),
					member,
				})
				.collect(),
		}
	}

	fn row(name: &str, range: &str, group: npm::Group) -> Row {
		Row {
			name:     name.into(),
			package:  name.into(),
			req:      Some(range.into()),
			group:    Group::Npm(group),
			origin:   npm_origin(range),
			features: Vec::new(),
			optional: false,
			defaults: true,
		}
	}

	#[test]
	fn the_lock_is_stale_when_a_range_moved_past_it_or_a_dep_is_missing() {
		let lock = lock(&[
			("web", "1.0.0", true, &[1, 2]),
			("react", "18.3.1", false, &[]),
			("react-router", "7.0.2", false, &[]),
		]);
		let rows = [
			row("react", "^18.3.1", npm::Group::Prod),
			row("react-router", "^7.1.0", npm::Group::Prod),
			row("zod", "^3.23.8", npm::Group::Dev),
			row("react-dom", "^18", npm::Group::Peer),
			row("ui", "workspace:*", npm::Group::Prod),
		];
		let stale: Vec<&str> = stale(Recipe::Npm, &rows, &lock, Some("web"))
			.iter()
			.map(|r| r.name.as_str())
			.collect();
		assert_eq!(stale, ["react-router", "zod"]);
		assert!(outside(&rows[1], Flavor::Npm, "7.0.2"));
		assert!(!outside(&rows[0], Flavor::Npm, "18.3.1"));
	}

	#[test]
	fn the_member_entry_decides_which_version_is_locked() {
		let lock = lock(&[
			("app", "0.1.0", true, &[2]),
			("bitflags", "1.3.2", false, &[]),
			("bitflags", "2.6.0", false, &[]),
		]);
		assert_eq!(
			locked(&lock, Some("app"), "bitflags", None).map(|p| p.version.as_str()),
			Some("2.6.0")
		);
		assert_eq!(also(&lock, "bitflags", "1.3.2"), ["2.6.0"]);
		assert!(unify("1.3", Flavor::Cargo, "2.6.0").is_some());
		assert_eq!(unify("2", Flavor::Cargo, "2.6.0"), None);
	}

	#[test]
	fn moving_between_groups_removes_and_inserts_in_order() {
		let text = "{\n  \"dependencies\": {\n    \"react\": \"^18.3.1\",\n    \"zod\": \
		            \"^3.23.8\"\n  },\n  \"devDependencies\": {\n    \"vite\": \"^6.0.0\",\n    \
		            \"vitest\": \"^2.1.0\"\n  }\n}\n";
		let tree = stencil_data::parse(Format::Json, text);
		let zod = tree
			.find(&[Seg::key("dependencies"), Seg::key("zod")])
			.unwrap();
		let roots = Group::roots(Recipe::Npm);
		let moved = move_entry(&tree, text, zod, &[Seg::key("devDependencies")], roots).unwrap();
		assert_eq!(
			moved,
			"{\n  \"dependencies\": {\n    \"react\": \"^18.3.1\"\n  },\n  \"devDependencies\": {\n    \"vite\": \"^6.0.0\",\n    \"vitest\": \"^2.1.0\",\n    \"zod\": \"^3.23.8\"\n  }\n}\n"
		);
		// A missing table is created after the last dependency table.
		let react = tree
			.find(&[Seg::key("dependencies"), Seg::key("react")])
			.unwrap();
		let moved = move_entry(&tree, text, react, &[Seg::key("peerDependencies")], roots).unwrap();
		let after = stencil_data::parse(Format::Json, &moved);
		assert!(after.errors.is_empty());
		let keys: Vec<&str> = after
			.root()
			.children
			.iter()
			.filter_map(|&c| after.node(c).name())
			.collect();
		assert_eq!(keys, ["dependencies", "devDependencies", "peerDependencies"]);
		assert_eq!(
			after.to_json(after.find(&[Seg::key("peerDependencies")]).unwrap()),
			serde_json::json!({"react": "^18.3.1"})
		);
		// One splice turns the old text into the new.
		let s = splice(text, &moved);
		assert_eq!(stencil_data::apply(text, &[s]), moved);
	}

	#[test]
	fn moving_a_crate_keeps_its_inline_table() {
		let text = "[dependencies]\nserde = { version = \"1\", features = [\"derive\"] }\ntokio = \
		            \"1\"\n\n[dev-dependencies]\ninsta = \"1\"\n";
		let tree = stencil_data::parse(Format::Toml, text);
		let serde = tree
			.find(&[Seg::key("dependencies"), Seg::key("serde")])
			.unwrap();
		let moved = move_entry(
			&tree,
			text,
			serde,
			&[Seg::key("dev-dependencies")],
			Group::roots(Recipe::Cargo),
		)
		.unwrap();
		assert_eq!(
			moved,
			"[dependencies]\ntokio = \"1\"\n\n[dev-dependencies]\ninsta = \"1\"\nserde = { version = \
			 \"1\", features = [\"derive\"] }\n"
		);
	}

	#[test]
	fn splices_are_minimal() {
		let s = splice("abcXYZdef", "abcQdef");
		assert_eq!((s.range, s.text.as_str()), (3..6, "Q"));
		let s = splice("aa", "aaa");
		assert_eq!(stencil_data::apply("aa", &[s]), "aaa");
		let s = splice("é1", "é2");
		assert_eq!((s.range, s.text.as_str()), (2..3, "2"));
	}

	#[test]
	fn previews_summarize_values() {
		let text = "{\"exports\": {\".\": 1, \"./styles.css\": 2}, \"list\": [1, 2, 3], \"lints\": \
		            {\"workspace\": true}, \"s\": \"MIT\"}";
		let tree = stencil_data::parse(Format::Json, text);
		let at = |k: &str| tree.find(&[Seg::key(k)]).unwrap();
		assert_eq!(
			preview(&tree, text, at("exports")),
			Preview::Text("{ \".\", \"./styles.css\" }".into())
		);
		assert_eq!(preview(&tree, text, at("list")), Preview::Text("[3]".into()));
		assert_eq!(preview(&tree, text, at("lints")), Preview::Workspace);
		assert_eq!(preview(&tree, text, at("s")), Preview::Text("\"MIT\"".into()));
		let text = "[package]\nname = \"x\"\n\n[package.metadata.docs.rs]\nall-features = true\n";
		let tree = stencil_data::parse(Format::Toml, text);
		let meta = tree
			.find(&[Seg::key("package"), Seg::key("metadata")])
			.unwrap();
		assert_eq!(preview(&tree, text, meta), Preview::Text("{ docs.rs }".into()));
	}

	#[test]
	fn scripts_run_with_the_detected_manager() {
		let dir = std::env::temp_dir().join(format!("stencil-form-{}", std::process::id()));
		std::fs::create_dir_all(&dir).unwrap();
		std::fs::write(dir.join("bun.lock"), "{}").unwrap();
		let manifest = npm::Manifest::default();
		let manager = npm::Manager::detect(&manifest, &dir);
		assert_eq!(manager.run("dev"), "bun run dev");
		assert_eq!(manager.install(), "bun install");
		let with_pm =
			npm::Manifest { package_manager: Some("pnpm@9.0.0".into()), ..npm::Manifest::default() };
		assert_eq!(npm::Manager::detect(&with_pm, &dir).run("build"), "pnpm run build");
		std::fs::remove_dir_all(&dir).unwrap();
	}

	#[test]
	fn features_reach_deps_through_other_features() {
		let f =
			|name: &str, enables: Vec<cargo::Enable>| cargo::Feature { name: name.into(), enables };
		let features = [
			f("default", vec![
				cargo::Enable::Feature("std".into()),
				cargo::Enable::Feature("kitty".into()),
			]),
			f("std", vec![]),
			f("kitty", vec![
				cargo::Enable::Dep("image".into()),
				cargo::Enable::DepFeature {
					dep:     "flate2".into(),
					feature: "zlib".into(),
					weak:    false,
				},
				cargo::Enable::DepFeature {
					dep:     "serde".into(),
					feature: "std".into(),
					weak:    true,
				},
			]),
		];
		assert_eq!(enabled_deps(&features, "default"), ["image", "flate2"]);
		assert_eq!(enable_text(&features[2].enables[2]), "serde?/std");
	}

	#[test]
	fn civil_dates() {
		assert_eq!(year_month(0), (1970, 1));
		assert_eq!(year_month(1_712_000_000), (2024, 4));
	}
}
