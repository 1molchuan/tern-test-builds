//! When the agents that don't say so compact the context on their own: by
//! their rule, changed by the user's settings for them.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::transcript::Compacts;

/// The share of the window at which Codex compacts at the latest.
const CODEX: f64 = 0.9;
/// The share at which `OpenCode` does unless told how much to keep free.
const OPENCODE: f64 = 0.85;

/// When built-in agent `id` working in `cwd` compacts; `None` when it never
/// does or its rule isn't known.
pub(super) fn of(id: &str, cwd: &Path) -> Option<Compacts> {
	let home = std::env::home_dir()?;
	let read = |path: PathBuf| std::fs::read_to_string(path).ok();
	match id {
		"codex" => {
			let folder =
				std::env::var_os("CODEX_HOME").map_or_else(|| home.join(".codex"), PathBuf::from);
			Some(codex(&read(folder.join("config.toml")).unwrap_or_default()))
		},
		"opencode" => {
			let own = home.join(".config/opencode");
			// The project's settings win over the user's.
			let files = [&own, cwd].map(|folder| read(folder.join("opencode.json")));
			opencode(files.iter().flatten().map(String::as_str))
		},
		_ => None,
	}
}

/// Codex's rule under its `config.toml`: 90% of the window, or fewer tokens
/// when the user set `model_auto_compact_token_limit`.
fn codex(config: &str) -> Compacts {
	config
		.lines()
		.map(str::trim)
		// A profile's or another table's limit is not the default.
		.take_while(|line| !line.starts_with('['))
		.find_map(|line| {
			let value = line
				.strip_prefix("model_auto_compact_token_limit")?
				.trim_start()
				.strip_prefix('=')?;
			let value = value.split('#').next()?.trim().replace('_', "");
			value.parse().ok()
		})
		.map_or(Compacts::At(CODEX), |tokens| Compacts::Limit(CODEX, tokens))
}

/// `OpenCode`'s rule under its settings `files`, later ones winning:
/// `compaction: {auto, buffer}`.
fn opencode<'a>(files: impl Iterator<Item = &'a str>) -> Option<Compacts> {
	let mut auto = true;
	let mut buffer = None;
	for file in files {
		let Ok(settings) = serde_json::from_str::<Value>(file) else {
			continue;
		};
		let Some(compaction) = settings.get("compaction") else {
			continue;
		};
		auto = compaction
			.get("auto")
			.and_then(Value::as_bool)
			.unwrap_or(auto);
		buffer = compaction.get("buffer").and_then(Value::as_u64).or(buffer);
	}
	auto.then(|| buffer.map_or(Compacts::At(OPENCODE), Compacts::Buffer))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_users_settings_move_or_remove_the_point() {
		let at = |compacts: Compacts| compacts.share(200_000).map(|share| (share * 100.0).round());
		assert_eq!(at(codex("model = \"gpt-6\"\n")), Some(90.0));
		assert_eq!(at(codex("model_auto_compact_token_limit = 100_000 # early\n")), Some(50.0));
		assert_eq!(at(codex("[profiles.x]\nmodel_auto_compact_token_limit = 100000\n")), Some(90.0));
		assert_eq!(at(codex("model_auto_compact_token_limit = 999999")), Some(90.0));
		let of = |files: &[&str]| opencode(files.iter().copied()).and_then(at);
		assert_eq!(of(&[]), Some(85.0));
		assert_eq!(of(&[r#"{"compaction": {"buffer": 50000}}"#]), Some(75.0));
		assert_eq!(
			of(&[r#"{"compaction": {"buffer": 50000}}"#, r#"{"compaction": {"auto": false}}"#]),
			None
		);
	}
}
