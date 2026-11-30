//! What a host's plugins provide.
//!
//! Every replica of the host's panes shares the catalog (sent in
//! `Welcome.plugins`), so windows, iOS and the web tab claim the same
//! commands and list the same block types without running Lua.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use stencil_i18n::{Locale, active_locale};
use stencil_lens::command::Command;

use crate::glob;

/// The built-in canvas block's kind, which no plugin defines: hosts with
/// [`Catalog::canvas`] run it natively.
pub const CANVAS: &str = "tern.canvas";

/// Every plugin a host found, with the problems that kept others out.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Catalog {
	/// Installed plugins, sorted by id.
	pub plugins:  Vec<Entry>,
	/// Directories that are not plugins, and why.
	pub problems: Vec<Problem>,
	/// Whether the host runs Luau with native code generation.
	pub jit:      bool,
	/// Whether this host supports the built-in [`CANVAS`] block.
	/// Missing on older hosts, which windows must not send canvas launches to.
	#[serde(default)]
	pub canvas:   bool,
}

/// One installed plugin.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
	/// Unique id (`k8s`).
	pub id:          String,
	/// Display name.
	pub name:        String,
	/// Free-form version.
	pub version:     String,
	/// One-line description (may be empty).
	pub description: String,
	/// Icon name (`stencil_surface::icons::named`).
	pub icon:        String,
	/// The manifest's `styles`, concatenated.
	pub css:         String,
	/// Block types it defines.
	pub blocks:      Vec<BlockType>,
	/// Command lenses it claims.
	pub lenses:      Vec<LensRule>,
	/// Whether it has a host-context entry.
	pub host:        bool,
	/// Whether it has a window-context entry.
	pub window:      bool,
	/// Whether it runs.
	pub status:      Status,
	/// Its hooks paused now for running over their budget (`timer`,
	/// `command <id>`, …); missing from older hosts.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub paused:      Vec<String>,
	/// Localized metadata by canonical language tag.
	#[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
	pub l10n:        BTreeMap<String, EntryL10n>,
}

/// Localized display metadata for one plugin and language tag.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryL10n {
	/// Display name in this locale.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub name:        Option<String>,
	/// Description in this locale.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub description: Option<String>,
}

impl Entry {
	/// The display name in the active locale, or the manifest name.
	#[must_use]
	pub fn localized_name(&self) -> &str {
		self.localized_name_for(&active_locale())
	}

	/// The display name for `locale`, or the manifest name.
	#[must_use]
	pub fn localized_name_for(&self, locale: &Locale) -> &str {
		self
			.localized(locale, |entry| entry.name.as_deref())
			.unwrap_or(&self.name)
	}

	/// The description in the active locale, or the manifest description.
	#[must_use]
	pub fn localized_description(&self) -> &str {
		self.localized_description_for(&active_locale())
	}

	/// The description for `locale`, or the manifest description.
	#[must_use]
	pub fn localized_description_for(&self, locale: &Locale) -> &str {
		self
			.localized(locale, |entry| entry.description.as_deref())
			.unwrap_or(&self.description)
	}

	fn localized(&self, locale: &Locale, field: fn(&EntryL10n) -> Option<&str>) -> Option<&str> {
		if self.l10n.is_empty() {
			return None;
		}
		locale
			.fallback_chain()
			.iter()
			.find_map(|locale| field(self.l10n.get(locale.tag())?))
	}
}

/// A plugin block type (kind `<plugin>.<id>`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockType {
	/// Id within the plugin.
	pub id:         String,
	/// Title ("New <title> block"; pane title fallback).
	pub title:      String,
	/// Icon name.
	pub icon:       String,
	/// File-name globs it opens ("Open with <title>").
	pub files:      Vec<String>,
	/// Whether the palette offers "New <title> block".
	pub palette:    bool,
	/// Whether the block has its tab to itself: it opens in a tab of its
	/// own and never splits, floats or shares that tab (older catalogs
	/// have none).
	#[serde(default, skip_serializing_if = "std::ops::Not::not")]
	pub fullscreen: bool,
	/// Localized titles by canonical language tag.
	#[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
	pub titles:     BTreeMap<String, String>,
}

impl BlockType {
	/// The title in the active locale, or the manifest title.
	#[must_use]
	pub fn localized_title(&self) -> &str {
		self.localized_title_for(&active_locale())
	}

	/// The title for `locale`, or the manifest title.
	#[must_use]
	pub fn localized_title_for(&self, locale: &Locale) -> &str {
		if self.titles.is_empty() {
			return &self.title;
		}
		locale
			.fallback_chain()
			.iter()
			.find_map(|locale| self.titles.get(locale.tag()))
			.unwrap_or(&self.title)
	}
}

/// A lens and the command globs it claims.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LensRule {
	/// Id within the plugin.
	pub id:       String,
	/// Globs over `program args…`.
	pub patterns: Vec<String>,
}

/// Whether a plugin runs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
	/// Loaded and running.
	#[default]
	Ready,
	/// Turned off in settings.
	Disabled,
	/// Its entry failed to load.
	Failed(String),
}

/// A plugins-directory entry that isn't a usable plugin.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
	/// The directory (or `.path` link) concerned.
	pub dir:   String,
	/// What is wrong with it.
	pub error: String,
}

impl Catalog {
	/// The catalog as JSON.
	#[must_use]
	pub fn to_json(&self) -> String {
		serde_json::to_string(self).unwrap_or_default()
	}

	/// A catalog from [`Catalog::to_json`] output.
	///
	/// # Errors
	/// When `text` is not a catalog.
	pub fn from_json(text: &str) -> Result<Self, String> {
		serde_json::from_str(text).map_err(|e| e.to_string())
	}

	/// The Ready plugin and block type of `kind` (`plugin.block`).
	#[must_use]
	pub fn block(&self, kind: &str) -> Option<(&Entry, &BlockType)> {
		let (plugin, block) = kind.split_once('.')?;
		let entry = self.ready().find(|e| e.id == plugin)?;
		let ty = entry.blocks.iter().find(|b| b.id == block)?;
		Some((entry, ty))
	}

	/// The Ready block types whose `files` globs match `file_name` (ASCII
	/// case-insensitive), in catalog order.
	#[must_use]
	pub fn openers(&self, file_name: &str) -> Vec<(&Entry, &BlockType)> {
		self
			.ready()
			.flat_map(|e| e.blocks.iter().map(move |b| (e, b)))
			.filter(|(_, b)| {
				b.files
					.iter()
					.any(|p| glob::matches_ignore_case(p, file_name))
			})
			.collect()
	}

	/// The lens (`plugin.lens`) claiming `cmd`: the first Ready plugin by id,
	/// then the first of its lenses in manifest order, with a pattern
	/// matching `program` and its arguments joined by single spaces.
	#[must_use]
	pub fn claim(&self, cmd: &Command<'_>) -> Option<String> {
		let has_lens = |e: &&Entry| !e.lenses.is_empty();
		if !self.ready().any(|e| has_lens(&e)) {
			return None;
		}
		let mut text = cmd.program.clone();
		for arg in &cmd.args {
			text.push(' ');
			text.push_str(arg);
		}
		let mut entries: Vec<&Entry> = self.ready().filter(has_lens).collect();
		entries.sort_by(|a, b| a.id.cmp(&b.id));
		entries.into_iter().find_map(|e| {
			e.lenses
				.iter()
				.find(|l| l.patterns.iter().any(|p| glob::matches(p, &text)))
				.map(|l| format!("{}.{}", e.id, l.id))
		})
	}

	/// The Ready plugins.
	pub fn ready(&self) -> impl Iterator<Item = &Entry> {
		self.plugins.iter().filter(|e| e.status == Status::Ready)
	}
}

#[cfg(test)]
mod tests {
	use stencil_lens::Invocation;

	use super::*;

	fn entry(id: &str, status: Status, lenses: &[(&str, &[&str])]) -> Entry {
		Entry {
			id: id.into(),
			name: id.to_uppercase(),
			version: "1".into(),
			icon: "puzzle".into(),
			lenses: lenses
				.iter()
				.map(|(id, patterns)| LensRule {
					id:       (*id).into(),
					patterns: patterns.iter().map(|p| (*p).into()).collect(),
				})
				.collect(),
			host: true,
			status,
			..Entry::default()
		}
	}

	fn claim(catalog: &Catalog, line: &str) -> Option<String> {
		let run = Invocation { line, typed: line, cwd: None };
		Command::parse(&run).and_then(|cmd| catalog.claim(&cmd))
	}

	#[test]
	fn claim_order() {
		let catalog = Catalog {
			plugins: vec![
				entry("zeta", Status::Ready, &[("all", &["kubectl *"])]),
				entry("beta", Status::Ready, &[
					("get", &["kubectl get *", "k get *"]),
					("any", &["kubectl *"]),
				]),
				entry("alpha", Status::Disabled, &[("get", &["kubectl get *"])]),
				entry("aardvark", Status::Failed("boom".into()), &[("x", &["kubectl *"])]),
			],
			..Catalog::default()
		};
		assert_eq!(claim(&catalog, "kubectl get pods").as_deref(), Some("beta.get"));
		assert_eq!(claim(&catalog, "FOO=1 k get pods -A").as_deref(), Some("beta.get"));
		assert_eq!(claim(&catalog, "kubectl logs x").as_deref(), Some("beta.any"));
		assert_eq!(claim(&catalog, "kubectl get pods | grep x"), None);
		assert_eq!(claim(&catalog, "Kubectl get pods"), None);
		assert_eq!(claim(&catalog, "ls"), None);
	}

	#[test]
	fn blocks_and_openers() {
		let mut ready = entry("k8s", Status::Ready, &[]);
		ready.blocks = vec![BlockType {
			id: "pods".into(),
			title: "Pods".into(),
			icon: "boxes".into(),
			files: vec!["*.yaml".into()],
			palette: true,
			..BlockType::default()
		}];
		let mut off = ready.clone();
		off.id = "off".into();
		off.status = Status::Disabled;
		let catalog = Catalog { plugins: vec![ready, off], ..Catalog::default() };
		assert_eq!(catalog.block("k8s.pods").map(|(e, b)| (&*e.id, &*b.id)), Some(("k8s", "pods")));
		assert!(catalog.block("off.pods").is_none());
		assert!(catalog.block("k8s.nope").is_none());
		assert!(catalog.block("k8s").is_none());
		let openers = catalog.openers("Deploy.YAML");
		assert_eq!(openers.len(), 1);
		assert_eq!(openers[0].0.id, "k8s");
		assert!(catalog.openers("deploy.json").is_empty());
	}

	#[test]
	fn json_round_trip() {
		let mut a = entry("a", Status::Ready, &[("l", &["a *"])]);
		a.css = ".x{}".into();
		a.blocks = vec![BlockType { id: "b".into(), title: "B".into(), ..BlockType::default() }];
		let catalog = Catalog {
			plugins:  vec![
				a,
				entry("b", Status::Disabled, &[]),
				entry("c", Status::Failed("bad".into()), &[]),
			],
			problems: vec![Problem { dir: "/p/x".into(), error: "no plugin.toml".into() }],
			jit:      true,
			canvas:   true,
		};
		let json = catalog.to_json();
		assert!(json.contains(r#""status":"ready""#), "{json}");
		assert!(json.contains(r#""status":"disabled""#), "{json}");
		assert!(json.contains(r#""status":{"failed":"bad"}"#), "{json}");
		assert_eq!(Catalog::from_json(&json), Ok(catalog));
		assert!(Catalog::from_json("{").is_err());
		let old = r#"{"plugins":[],"problems":[],"jit":false}"#;
		assert!(!Catalog::from_json(old).unwrap().canvas);
	}
}
