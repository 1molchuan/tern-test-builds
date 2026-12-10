//! `pnpm-lock.yaml` (lockfile versions 5 to 9).

use std::collections::BTreeMap;

use yaml_rust::{Yaml, YamlLoader};

use super::{Graph, NPM_REGISTRY, split_at_name};
use crate::Error;

/// An importer's dependency tables.
const IMPORTER: [&str; 3] = ["dependencies", "devDependencies", "optionalDependencies"];
/// A package's (peers are listed under `dependencies`).
const PACKAGE: [&str; 2] = ["dependencies", "optionalDependencies"];

/// A scalar as text (numbers and booleans as written).
pub(super) fn scalar(yaml: &Yaml) -> Option<String> {
	match yaml {
		Yaml::String(s) | Yaml::Real(s) => Some(s.clone()),
		Yaml::Integer(i) => Some(i.to_string()),
		Yaml::Boolean(b) => Some(b.to_string()),
		_ => None,
	}
}

/// A map's entries with scalar keys, in file order.
pub(super) fn entries(yaml: &Yaml) -> impl Iterator<Item = (String, &Yaml)> {
	yaml
		.as_hash()
		.into_iter()
		.flatten()
		.filter_map(|(k, v)| Some((scalar(k)?, v)))
}

/// `(name, version spec)` of every dependency `tables` of `entry` list.
fn deps(entry: &Yaml, tables: &[&str]) -> Vec<(String, String)> {
	tables
		.iter()
		.flat_map(|t| entries(&entry[*t]))
		.filter_map(|(name, value)| {
			let version = scalar(value).or_else(|| scalar(&value["version"]))?;
			Some((name, version))
		})
		.collect()
}

/// Reads `pnpm-lock.yaml`: `importers` (or a single project's top-level
/// tables) are the members, `packages` and `snapshots` the rest.
pub(super) fn parse(text: &str) -> Result<Graph, Error> {
	let docs = YamlLoader::load_from_str(text).map_err(|e| Error::Syntax(e.to_string()))?;
	let Some(doc) = docs.first().filter(|d| d.as_hash().is_some()) else {
		return Err(Error::Syntax("not a pnpm lockfile".into()));
	};
	let importers: Vec<(String, &Yaml)> = if doc["importers"].as_hash().is_some() {
		entries(&doc["importers"]).collect()
	} else {
		vec![(".".to_owned(), doc)]
	};
	let importer_deps: Vec<Vec<(String, String)>> =
		importers.iter().map(|(_, i)| deps(i, &IMPORTER)).collect();
	// Members are named by the links other members make to them.
	let mut names: BTreeMap<String, &str> = BTreeMap::new();
	for ((path, _), deps) in importers.iter().zip(&importer_deps) {
		for (name, version) in deps {
			if let Some(target) = version.strip_prefix("link:") {
				names.insert(join(path, target), name);
			}
		}
	}
	let mut graph = Graph::default();
	let mut members = BTreeMap::new();
	for (path, _) in &importers {
		let id = graph.member(names.get(path).copied().unwrap_or(path), "");
		members.insert(path.clone(), id);
	}
	let mut pending = Vec::new();
	for table in ["packages", "snapshots"] {
		for (key, entry) in entries(&doc[table]) {
			let Some((name, version)) = package_key(&key) else {
				continue;
			};
			let id = graph.package(&name, &version);
			let resolution = &entry["resolution"];
			if resolution.as_hash().is_some() {
				let source = resolution["tarball"]
					.as_str()
					.map(str::to_owned)
					.or_else(|| {
						let repo = resolution["repo"].as_str()?;
						Some(format!("git+{repo}#{}", resolution["commit"].as_str().unwrap_or_default()))
					});
				let checksum = resolution["integrity"].as_str().map(str::to_owned);
				graph.describe(id, Some(source.unwrap_or_else(|| NPM_REGISTRY.to_owned())), checksum);
			}
			pending.push((id, None, deps(entry, &PACKAGE)));
		}
	}
	for ((path, _), deps) in importers.iter().zip(importer_deps) {
		pending.push((members[path], Some(path.as_str()), deps));
	}
	for (id, importer, deps) in pending {
		for (name, version) in deps {
			let target = match (version.strip_prefix("link:"), importer) {
				(Some(link), Some(path)) => members.get(&join(path, link)).copied(),
				(Some(_), None) => None,
				(None, _) => {
					let (name, version) = dep_key(&name, &version);
					graph.by_key.get(&(name, version)).copied()
				},
			};
			if let Some(to) = target {
				graph.depend(id, to);
			}
		}
	}
	Ok(graph)
}

/// The name and version a `packages`/`snapshots` key names: `/name@1.0.0`
/// (v6), `name@1.0.0(peer@2.0.0)` (v9), `/name/1.0.0_peer@2.0.0` (v5).
fn package_key(key: &str) -> Option<(String, String)> {
	let key = key.strip_prefix('/').unwrap_or(key);
	let key = key.split('(').next().unwrap_or(key);
	if let Some((name, version)) = split_at_name(key).filter(|(name, _)| valid_name(name)) {
		return Some((name.to_owned(), version.to_owned()));
	}
	// v5: `name/version`, the scope's slash part of the name.
	let cut = if key.starts_with('@') {
		key.match_indices('/').nth(1)
	} else {
		key.match_indices('/').next()
	};
	let (at, _) = cut?;
	let version = &key[at + 1..];
	Some((key[..at].to_owned(), version.split('_').next().unwrap_or(version).to_owned()))
}

/// Whether `name` can be an npm package name: a slash only after a scope.
fn valid_name(name: &str) -> bool {
	let slashes = name.matches('/').count();
	if name.starts_with('@') {
		slashes == 1
	} else {
		slashes == 0
	}
}

/// The package dependency `name` locked at `version` is: `1.0.0(peer@2)`,
/// an alias's `other@1.0.0`, or a whole key (`/name@1.0.0`).
fn dep_key(name: &str, version: &str) -> (String, String) {
	if version.starts_with('/')
		&& let Some(key) = package_key(version)
	{
		return key;
	}
	let version = version.split('(').next().unwrap_or(version);
	// An alias names its package; a v5 peer suffix (`1.0.0_react@18`) starts
	// with the version.
	let alias = split_at_name(version).filter(|(n, _)| !n.starts_with(|c: char| c.is_ascii_digit()));
	if let Some((alias, version)) = alias {
		return (alias.to_owned(), version.to_owned());
	}
	(name.to_owned(), version.split('_').next().unwrap_or(version).to_owned())
}

/// Importer path `target` relative to importer `base` (`.` is the root).
fn join(base: &str, target: &str) -> String {
	let mut parts: Vec<&str> = base
		.split('/')
		.filter(|p| !p.is_empty() && *p != ".")
		.collect();
	for part in target.split('/') {
		match part {
			"" | "." => {},
			".." => {
				parts.pop();
			},
			part => parts.push(part),
		}
	}
	if parts.is_empty() {
		".".to_owned()
	} else {
		parts.join("/")
	}
}

#[cfg(test)]
mod tests {
	use crate::lock::Lock;

	fn rows(lock: &Lock) -> Vec<String> {
		lock
			.packages
			.iter()
			.map(|p| {
				let deps: Vec<String> = p
					.deps
					.iter()
					.map(|&d| format!("{}@{}", lock.packages[d].name, lock.packages[d].version))
					.collect();
				format!(
					"{}{}@{} -> [{}]",
					if p.member { "*" } else { "" },
					p.name,
					p.version,
					deps.join(", ")
				)
			})
			.collect()
	}

	const V9: &str = r"lockfileVersion: '9.0'

settings:
  autoInstallPeers: true

importers:

  .:
    dependencies:
      '@app/ui':
        specifier: workspace:*
        version: link:packages/ui
      react-dom:
        specifier: ^18.3.1
        version: 18.3.1(react@18.3.1)
    devDependencies:
      string-width-cjs:
        specifier: npm:string-width@^4.2.0
        version: string-width@4.2.3

  packages/ui:
    dependencies:
      react:
        specifier: ^18.3.1
        version: 18.3.1

packages:

  react-dom@18.3.1:
    resolution: {integrity: sha512-rd}
    peerDependencies:
      react: ^18.3.1

  react@18.3.1:
    resolution: {integrity: sha512-r}

  string-width@4.2.3:
    resolution: {integrity: sha512-sw}

  left-pad@1.3.0:
    resolution: {tarball: https://example.com/left-pad-1.3.0.tgz}

snapshots:

  react-dom@18.3.1(react@18.3.1):
    dependencies:
      react: 18.3.1
      scheduler: 0.23.2

  react@18.3.1: {}

  string-width@4.2.3: {}

  left-pad@1.3.0: {}
";

	#[test]
	fn reads_v9() {
		let lock = Lock::parse("pnpm-lock.yaml", V9).expect("parses");
		assert_eq!(rows(&lock), [
			"*.@ -> [@app/ui@, react-dom@18.3.1, string-width@4.2.3]",
			"*@app/ui@ -> [react@18.3.1]",
			"left-pad@1.3.0 -> []",
			"react@18.3.1 -> []",
			"react-dom@18.3.1 -> [react@18.3.1]",
			"string-width@4.2.3 -> []",
		]);
		assert_eq!(lock.packages[3].checksum.as_deref(), Some("sha512-r"));
		assert_eq!(
			lock.packages[2].source.as_deref(),
			Some("https://example.com/left-pad-1.3.0.tgz")
		);
		assert_eq!(lock.why(3, 5), [vec![1, 3], vec![0, 1, 3], vec![0, 4, 3]]);
	}

	const V6: &str = r"lockfileVersion: '6.0'

dependencies:
  debug:
    specifier: ^4.3.0
    version: 4.3.7

packages:

  /debug@4.3.7:
    resolution: {integrity: sha512-debug}
    dependencies:
      ms: 2.1.3
    dev: false

  /ms@2.1.3:
    resolution: {integrity: sha512-ms}
    dev: false
";

	#[test]
	fn reads_v6_single_project() {
		let lock = Lock::parse("pnpm-lock.yaml", V6).expect("parses");
		assert_eq!(rows(&lock), [
			"*.@ -> [debug@4.3.7]",
			"debug@4.3.7 -> [ms@2.1.3]",
			"ms@2.1.3 -> []"
		]);
	}

	#[test]
	fn keys_and_paths() {
		let key = |k| super::package_key(k).expect(k);
		assert_eq!(
			key("/@babel/core@7.25.2(supports-color@8.1.1)"),
			("@babel/core".into(), "7.25.2".into())
		);
		assert_eq!(
			key("/@babel/core/7.25.2_supports-color@8.1.1"),
			("@babel/core".into(), "7.25.2".into())
		);
		assert_eq!(super::join("packages/ui", "../core"), "packages/core");
		assert_eq!(super::join(".", "packages/ui"), "packages/ui");
		assert_eq!(super::join("packages/ui", "../.."), ".");
	}
}
