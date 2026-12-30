//! The configuration files of built-in agents, on the machine running
//! the chat. Only paths go to the settings page. The editor reads and
//! saves the documents, including files that don't exist yet.

use std::path::{Path, PathBuf};

use stencil_os::user::Env;

pub(super) struct File {
	pub id:   &'static str,
	pub path: PathBuf,
}

/// A project can have its own settings below the checkout root. Prefer
/// the nearest existing file, otherwise offer a new one at the root.
fn project(cwd: &Path, home: Option<&Path>, names: &[&str]) -> PathBuf {
	for dir in cwd.ancestors() {
		if Some(dir) == home {
			break;
		}
		if let Some(file) = names
			.iter()
			.map(|name| dir.join(name))
			.find(|p| p.is_file())
		{
			return file;
		}
		if dir.join(".git").exists() {
			return dir.join(names[0]);
		}
	}
	cwd.join(names[0])
}

pub(super) fn paths(agent: &str, cwd: &Path, env: Env<'_>) -> Vec<File> {
	let home = env.home();
	let project_file = |names: &[&str]| project(cwd, home.as_deref(), names);
	let mut files = Vec::<File>::new();
	let mut add = |id, path: PathBuf| {
		if path.is_absolute() && !files.iter().any(|file| file.path == path) {
			files.push(File { id, path });
		}
	};
	let var = |key: &str| env.path(key).map(|path| cwd.join(path));
	let folder =
		|key: &str, default: &str| var(key).or_else(|| home.as_ref().map(|dir| dir.join(default)));
	match agent {
		"claude" => {
			if let Some(dir) = folder("CLAUDE_CONFIG_DIR", ".claude") {
				add("user", dir.join("settings.json"));
			}
			add("project", project_file(&[".claude/settings.json"]));
			add("local", project_file(&[".claude/settings.local.json"]));
		},
		"codex" => {
			if let Some(dir) = folder("CODEX_HOME", ".codex") {
				add("user", dir.join("config.toml"));
			}
			add("project", project_file(&[".codex/config.toml"]));
		},
		"copilot" => {
			if let Some(dir) = folder("COPILOT_HOME", ".copilot") {
				add("user", dir.join("settings.json"));
			}
			if let Some(repo) = cwd.ancestors().find(|dir| dir.join(".git").exists()) {
				add("project", repo.join(".github/copilot/settings.json"));
				add("local", repo.join(".github/copilot/settings.local.json"));
			}
		},
		"agy" => {
			if let Some(home) = home {
				add("user", home.join(".gemini/antigravity-cli/settings.json"));
			}
		},
		"vibe" => {
			if let Some(dir) = folder("VIBE_HOME", ".vibe") {
				add("user", dir.join("config.toml"));
			}
			add("project", project_file(&[".vibe/config.toml"]));
		},
		"opencode" => {
			if let Some(file) = var("OPENCODE_CONFIG") {
				add("custom", file);
			}
			let user = folder("XDG_CONFIG_HOME", ".config").map(|dir| dir.join("opencode"));
			for (id, dir) in [("directory", var("OPENCODE_CONFIG_DIR")), ("user", user)] {
				let Some(dir) = dir else { continue };
				let json = dir.join("opencode.json");
				let jsonc = dir.join("opencode.jsonc");
				add(id, if jsonc.is_file() { jsonc } else { json });
			}
			add(
				"project",
				project_file(&[
					"opencode.json",
					"opencode.jsonc",
					".opencode/opencode.json",
					".opencode/opencode.jsonc",
				]),
			);
		},
		_ => {},
	}
	files
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn opencode_finds_jsonc_and_honors_overrides_in_a_nested_checkout() {
		let repo = tempfile::tempdir().unwrap();
		let root = repo.path();
		let cwd = root.join("src");
		let config = root.join("user/opencode");
		std::fs::create_dir_all(&config).unwrap();
		std::fs::create_dir(root.join(".git")).unwrap();
		std::fs::create_dir(&cwd).unwrap();
		std::fs::write(config.join("opencode.jsonc"), "// user").unwrap();
		std::fs::write(root.join("opencode.jsonc"), "// project").unwrap();
		let var = |key: &str| match key {
			"XDG_CONFIG_HOME" => Some(root.join("user").into_os_string()),
			"OPENCODE_CONFIG" => Some("test.json".into()),
			_ => None,
		};
		let files = paths("opencode", &cwd, Env::new(&var));
		let file = |id| &files.iter().find(|f| f.id == id).unwrap().path;
		assert_eq!(file("custom"), &cwd.join("test.json"));
		assert_eq!(file("user"), &config.join("opencode.jsonc"));
		assert_eq!(file("project"), &root.join("opencode.jsonc"));
	}
}
