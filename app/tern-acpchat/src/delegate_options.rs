//! The last option list observed from each agent on this machine.

use std::{
	collections::BTreeMap,
	fs, io,
	path::{Path, PathBuf},
	sync::atomic::{AtomicU64, Ordering},
	time::{Duration, Instant, SystemTime},
};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use stencil_acp::{acp, ext::legacy};

use crate::config::{choices, select_of};

/// A snapshot suitable for the host-settings reply. Empty known lists mean
/// the agent has no option of that category, while absent files mean unknown.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
	/// A session has supplied its choices.
	pub known:  bool,
	/// Model ids and display names.
	pub model:  Vec<(String, String)>,
	/// Permission mode ids and display names.
	pub mode:   Vec<(String, String)>,
	/// Thought-level ids and display names.
	pub effort: Vec<(String, String)>,
	/// The agent's other options.
	#[serde(skip_serializing_if = "Vec::is_empty")]
	pub other:  Vec<Other>,
}

/// An option of an agent that is none of its model, mode and thought level.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Other {
	/// Its id.
	pub id:      String,
	/// What the agent calls it.
	pub name:    String,
	/// The values it takes: `true` and `false` for a switch.
	pub choices: Vec<String>,
}

/// The one of `modes` (ids and names) for an agent whose user is not there.
///
/// One that decides what is safe itself, else one that edits without asking.
/// Never one that asks for nothing at all; `None` leaves it to the agent.
pub fn unattended<'a>(modes: impl Iterator<Item = (&'a str, &'a str)> + Clone) -> Option<&'a str> {
	let words = |(id, name): (&'a str, &'a str)| [id.to_lowercase(), name.to_lowercase()];
	let full = |word: &String| {
		["full", "bypass", "yolo", "danger", "never", "skip"]
			.iter()
			.any(|bad| word.contains(bad))
	};
	let decides = |word: &String| {
		let first = word.split([' ', '-', '_']).next();
		first == Some("auto") && !word.contains("edit")
	};
	let edits = |word: &String| {
		let word = word.replace(['-', '_', ' '], "");
		["acceptedit", "autoedit", "workspacewrite"]
			.iter()
			.any(|good| word.contains(good))
	};
	let mut asked = modes.filter(|mode| !words(*mode).iter().any(full));
	asked
		.clone()
		.find(|mode| words(*mode).iter().any(decides))
		.or_else(|| asked.find(|mode| words(*mode).iter().any(edits)))
		.map(|(id, _)| id)
}

impl Options {
	pub(crate) fn observe(
		config: &[acp::SessionConfigOption],
		modes: Option<&acp::SessionModeState>,
		models: Option<&legacy::Models>,
	) -> Self {
		let values = |category| {
			select_of(config, &category).map(|(_, select)| {
				choices(select)
					.into_iter()
					.map(|o| (o.value.0.to_string(), o.name.clone()))
					.collect::<Vec<_>>()
			})
		};
		Self {
			known:  true,
			model:  values(acp::SessionConfigOptionCategory::Model).unwrap_or_else(|| {
				models.map_or_default(|m| {
					m.available
						.iter()
						.map(|m| (m.id.clone(), m.name.clone()))
						.collect()
				})
			}),
			mode:   values(acp::SessionConfigOptionCategory::Mode).unwrap_or_else(|| {
				modes.map_or_default(|m| {
					m.available_modes
						.iter()
						.map(|m| (m.id.0.to_string(), m.name.clone()))
						.collect()
				})
			}),
			effort: values(acp::SessionConfigOptionCategory::ThoughtLevel).unwrap_or_default(),
			other:  config.iter().filter_map(Other::of).collect(),
		}
	}

	pub(crate) fn save(&self, state: &Path, agent: &str) -> io::Result<()> {
		if !agent_id(agent) {
			return Err(io::Error::new(io::ErrorKind::InvalidInput, "Invalid agent id"));
		}
		let dir = state.join("delegate-options");
		fs::create_dir_all(&dir)?;
		static NEXT: AtomicU64 = AtomicU64::new(0);
		let serial = NEXT.fetch_add(1, Ordering::Relaxed);
		let temp = dir.join(format!("{agent}.{}.{serial}.tmp", std::process::id()));
		let result = (|| {
			let mut file = fs::OpenOptions::new()
				.write(true)
				.create_new(true)
				.open(&temp)?;
			serde_json::to_writer(&mut file, self)?;
			drop(file);
			fs::rename(&temp, dir.join(format!("{agent}.json")))
		})();
		if result.is_err() {
			let _ = fs::remove_file(temp);
		}
		if result.is_ok() {
			CACHE.lock().remove(state);
		}
		result
	}
}

impl Other {
	/// `option`, unless it is told apart already.
	fn of(option: &acp::SessionConfigOption) -> Option<Self> {
		use acp::SessionConfigOptionCategory as Category;
		if matches!(option.category, Some(Category::Model | Category::Mode | Category::ThoughtLevel))
		{
			return None;
		}
		let choices = match &option.kind {
			acp::SessionConfigKind::Select(select) => choices(select)
				.into_iter()
				.map(|o| o.value.0.to_string())
				.collect(),
			acp::SessionConfigKind::Boolean(_) => vec!["true".into(), "false".into()],
			_ => return None,
		};
		Some(Self { id: option.id.0.to_string(), name: option.name.clone(), choices })
	}
}

fn agent_id(id: &str) -> bool {
	id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
		&& id.len() <= 64
		&& id
			.bytes()
			.all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

// Coalesce a settings page's queries. Other processes' writes become visible
// within this interval. At refresh, unchanged files keep their parsed values.
const REFRESH: Duration = Duration::from_millis(250);
static CACHE: Mutex<BTreeMap<PathBuf, CachedOptions>> = Mutex::new(BTreeMap::new());

#[derive(Default)]
struct CachedOptions {
	checked: Option<Instant>,
	files:   BTreeMap<PathBuf, (SystemTime, u64)>,
	options: BTreeMap<String, Options>,
	#[cfg(test)]
	reads:   usize,
}

impl CachedOptions {
	fn read(&mut self, state: &Path, now: Instant) -> &BTreeMap<String, Options> {
		if self
			.checked
			.is_some_and(|last| now.saturating_duration_since(last) < REFRESH)
		{
			return &self.options;
		}
		self.checked = Some(now);
		let dir = state.join("delegate-options");
		let entries = match fs::read_dir(&dir) {
			Ok(entries) => entries,
			Err(error) => {
				if error.kind() == io::ErrorKind::NotFound {
					self.files.clear();
					self.options.clear();
				}
				return &self.options;
			},
		};
		let mut files = BTreeMap::new();
		let mut options = BTreeMap::new();
		for entry in entries.flatten() {
			let path = entry.path();
			let Some(id) = path
				.file_stem()
				.and_then(|s| s.to_str())
				.filter(|id| agent_id(id))
			else {
				continue;
			};
			if path.extension().is_none_or(|s| s != "json") {
				continue;
			}
			let Ok(meta) = entry.metadata() else { continue };
			let Ok(modified) = meta.modified() else {
				continue;
			};
			let stamp = (modified, meta.len());
			if self.files.get(&path) == Some(&stamp) {
				if let Some(value) = self.options.get(id) {
					options.insert(id.to_owned(), value.clone());
				}
			} else {
				#[cfg(test)]
				{
					self.reads += 1;
				}
				if let Ok(bytes) = fs::read(&path)
					&& let Ok(value) = serde_json::from_slice(&bytes)
				{
					options.insert(id.to_owned(), value);
				}
			}
			files.insert(path, stamp);
		}
		self.files = files;
		self.options = options;
		&self.options
	}
}

/// The latest cached choices, refreshed at most every 250 ms. This never
/// starts an agent. Same-process saves invalidate immediately.
pub fn read_all(state: &Path) -> BTreeMap<String, Options> {
	CACHE
		.lock()
		.entry(state.to_owned())
		.or_default()
		.read(state, Instant::now())
		.clone()
}

/// A config update replaces the categories it owns. Legacy models and modes
/// remain available when configOptions doesn't supply those categories.
pub(crate) fn update_config(state: &Path, agent: &str, config: &[acp::SessionConfigOption]) {
	let mut snapshot = read_all(state).remove(agent).unwrap_or_default();
	let observed = Options::observe(config, None, None);
	if select_of(config, &acp::SessionConfigOptionCategory::Model).is_some() {
		snapshot.model = observed.model;
	}
	if select_of(config, &acp::SessionConfigOptionCategory::Mode).is_some() {
		snapshot.mode = observed.mode;
	}
	snapshot.effort = observed.effort;
	snapshot.other = observed.other;
	snapshot.known = true;
	if let Err(error) = snapshot.save(state, agent) {
		tracing::warn!(agent, %error, "could not cache agent options");
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn an_agent_on_its_own_gets_the_mode_that_decides_never_the_one_that_allows_all() {
		let pick = |modes: &[(&'static str, &'static str)]| unattended(modes.iter().copied());
		let claude = [
			("default", "Manual"),
			("acceptEdits", "Accept edits"),
			("plan", "Plan"),
			("auto", "Auto"),
			("bypassPermissions", "Bypass permissions"),
		];
		assert_eq!(pick(&claude), Some("auto"));
		assert_eq!(pick(&claude[..3]), Some("acceptEdits"));
		let codex = [
			("read-only", "Read-only"),
			("workspace-write", "Workspace access"),
			("agent", "Auto review"),
			("agent-full-access", "Full access"),
		];
		assert_eq!(pick(&codex), Some("agent"));
		assert_eq!(pick(&codex[..2]), Some("workspace-write"));
		assert_eq!(pick(&[("plan", "Plan"), ("yolo", "Auto everything (yolo)")]), None);
	}

	#[test]
	fn delegate_options_reuse_reads_and_detect_external_process_changes() {
		const CHILD_DIR: &str = "TERN_DELEGATE_OPTIONS_TEST_CHILD";
		if let Some(dir) = std::env::var_os(CHILD_DIR) {
			let updated = Options {
				known: true,
				model: vec![(String::from("external-new-model"), String::from("New"))],
				..Options::default()
			};
			updated.save(Path::new(&dir), "codex").unwrap();
			assert_eq!(read_all(Path::new(&dir))["codex"], updated);
			return;
		}
		let dir = tempfile::tempdir().unwrap();
		let initial = Options { known: true, ..Options::default() };
		initial.save(dir.path(), "codex").unwrap();
		initial.save(dir.path(), "claude").unwrap();
		let mut cache = CachedOptions::default();
		let now = Instant::now();
		assert_eq!(cache.read(dir.path(), now)["codex"], initial);
		assert_eq!(cache.reads, 2);
		for _ in 0..10 {
			assert_eq!(cache.read(dir.path(), now)["claude"], initial);
		}
		cache.read(dir.path(), now + REFRESH);
		assert_eq!(cache.reads, 2, "unchanged files keep parsed contents after refresh");
		let status = std::process::Command::new(std::env::current_exe().unwrap())
			.args(["--exact", "delegate_options::tests::delegate_options_reuse_reads_and_detect_external_process_changes"])
			.env(CHILD_DIR, dir.path())
			.status().unwrap();
		assert!(status.success());
		assert_eq!(cache.read(dir.path(), now + REFRESH)["codex"], initial);
		assert_eq!(
			cache.read(dir.path(), now + REFRESH * 2)["codex"].model[0].0,
			"external-new-model"
		);
		assert_eq!(cache.reads, 3, "only the changed agent is reread");
		fs::remove_file(dir.path().join("delegate-options/codex.json")).unwrap();
		assert!(
			!cache
				.read(dir.path(), now + REFRESH * 3)
				.contains_key("codex")
		);
		assert_eq!(cache.reads, 3);
	}

	#[test]
	fn delegate_options_extract_config_groups_and_legacy_fallbacks() {
		let config: Vec<acp::SessionConfigOption> = serde_json::from_value(json!([
			{"id":"model","name":"Model","category":"model","type":"select","currentValue":"m1","options":[{"group":"provider","name":"Provider","options":[{"value":"m1","name":"First"},{"value":"m2","name":"Second"}]}]},
			{"id":"effort","name":"Thinking","category":"thought_level","type":"select","currentValue":"high","options":[{"value":"high","name":"High"}]}
		])).unwrap();
		let modes: acp::SessionModeState = serde_json::from_value(
			json!({"currentModeId":"plan","availableModes":[{"id":"plan","name":"Plan"}]}),
		)
		.unwrap();
		let legacy = legacy::Models::from_response(&json!({"models":{"currentModelId":"old","availableModels":[{"modelId":"old","name":"Old model"}]}})).unwrap();
		let options = Options::observe(&config, Some(&modes), Some(&legacy));
		assert!(options.known);
		assert_eq!(options.model, [("m1".into(), "First".into()), ("m2".into(), "Second".into())]);
		assert_eq!(options.effort, [("high".into(), "High".into())]);
		assert_eq!(options.mode, [("plan".into(), "Plan".into())]);
		let options = Options::observe(&[], Some(&modes), Some(&legacy));
		assert_eq!(options.model, [("old".into(), "Old model".into())]);
		assert!(options.effort.is_empty());
	}

	#[test]
	fn delegate_options_cache_survives_restart_and_replaces_only_one_agent() {
		let dir = tempfile::tempdir().unwrap();
		assert!(read_all(dir.path()).is_empty());
		let first =
			Options { known: true, model: vec![("m1".into(), "First".into())], ..Options::default() };
		first.save(dir.path(), "codex").unwrap();
		first.save(dir.path(), "claude").unwrap();
		let latest = Options { known: true, ..Options::default() };
		latest.save(dir.path(), "codex").unwrap();
		let cached = read_all(dir.path());
		assert_eq!(cached["codex"], latest);
		assert_eq!(cached["claude"], first);
		assert!(!cached.contains_key("never-started-agent"));
		fs::write(dir.path().join("delegate-options/broken.json"), b"partial").unwrap();
		assert!(!read_all(dir.path()).contains_key("broken"));
		assert!(first.save(dir.path(), "../outside").is_err());
	}
}
