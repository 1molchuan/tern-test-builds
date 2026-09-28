//! Persisted preferences and restored UI state.
//!
//! Covers every Preferences page (General, Profiles, SSH, External Tools,
//! Commit Signing, Notifications, Experimental, UI Customization, Editor,
//! Terminal, Encoding, Gitflow, AI) plus the layout the window restores
//! (theme, column widths, panes, tabs, recent repositories).
//!
//! Stored as pretty JSON in `settings.json` under [`config_dir`], written
//! atomically (temporary file + rename). A missing or unreadable file yields
//! the defaults; an unparsable one is moved aside to `settings.json.corrupt`
//! so the next save does not silently destroy it.

use std::{
	ffi::OsString,
	io,
	path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use stencil_git::{
	Encoding, GitConfig, Identity, Ssh,
	model::{PullMode, Whitespace},
	ops::Gitflow,
};

use crate::ai::AiConfig;

/// The settings file name inside [`config_dir`].
const FILE: &str = "settings.json";

/// How many recent repositories the welcome screen keeps.
pub const RECENT_LIMIT: usize = 20;

/// The smallest initial history depth (Preferences › General).
pub const MIN_INITIAL_COMMITS: usize = 200;

/// Environment variable that relocates the config and cache directories
/// (tests, screenshots, portable installs).
pub const CONFIG_DIR_ENV: &str = "KRAKEN_CONFIG_DIR";

/// The window's color scheme.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemePref {
	/// Follow the operating system.
	#[default]
	System,
	/// Always light.
	Light,
	/// Always dark.
	Dark,
}

/// The kind of ref the sidebar navigator lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SidebarKind {
	/// Local branches (a folder tree on `/`).
	#[default]
	Branches,
	/// Remote-tracking branches, per remote.
	Remotes,
	/// Tags.
	Tags,
	/// Stash entries.
	Stashes,
	/// Linked worktrees.
	Worktrees,
	/// Submodules.
	Submodules,
}

impl SidebarKind {
	/// Every kind in tab order.
	pub const ALL: [Self; 6] =
		[Self::Branches, Self::Remotes, Self::Tags, Self::Stashes, Self::Worktrees, Self::Submodules];

	/// The navigator key (`branches`, …).
	pub const fn key(self) -> &'static str {
		match self {
			Self::Branches => "branches",
			Self::Remotes => "remotes",
			Self::Tags => "tags",
			Self::Stashes => "stashes",
			Self::Worktrees => "worktrees",
			Self::Submodules => "submodules",
		}
	}

	/// The kind for navigator key `key`.
	pub fn from_key(key: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|k| k.key() == key)
	}
}

/// A repository offered on the welcome screen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recent {
	/// Display name (the directory name).
	pub name:   String,
	/// Worktree root.
	pub path:   PathBuf,
	/// When it was last opened, Unix epoch milliseconds.
	pub opened: i64,
}

/// A named commit identity (Preferences › Profiles).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
	/// Profile name shown in the selector; unique.
	pub name:     String,
	/// Author and committer used while this profile is selected.
	pub identity: Identity,
}

/// Every persisted preference and piece of restored UI state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
	// General.
	/// Background fetch interval in minutes (0 disables auto-fetch).
	pub auto_fetch_minutes:           u16,
	/// `fetch --prune` stale remote-tracking branches.
	pub auto_prune:                   bool,
	/// Update submodules after checkout and pull.
	pub keep_submodules_updated:      bool,
	/// Branch name for new repositories.
	pub default_branch_name:          String,
	/// How the toolbar's Pull button integrates.
	pub pull_mode:                    PullMode,
	/// Delete `*.orig` backups after a merge resolves.
	pub delete_orig_after_merge:      bool,
	/// Show commits unreachable from any branch.
	pub show_all_commits:             bool,
	/// Initial history depth (at least [`MIN_INITIAL_COMMITS`]).
	pub initial_commits:              usize,
	/// Load older history while scrolling near the bottom.
	pub lazy_load_commits:            bool,
	/// Reopen [`Self::tabs`] on launch.
	pub remember_tabs:                bool,
	/// Verbose git logging.
	pub extended_logging:             bool,
	/// Warn about conflicts with the upstream before merging.
	pub proactive_conflict_detection: bool,
	/// Share branch status with collaborators.
	pub share_branch_status:          bool,
	/// Show the agents panel.
	pub show_agents:                  bool,
	/// Spell-check commit messages.
	pub spell_check:                  bool,

	// Profiles.
	/// Commit identities.
	pub profiles: Vec<Profile>,
	/// The selected [`Profile::name`]; `None` uses git's own configuration.
	pub profile:  Option<String>,

	// SSH.
	/// Use the system SSH agent and `~/.ssh/config`.
	pub use_local_ssh_agent: bool,
	/// Private key path used when not using the agent.
	pub ssh_private_key:     String,
	/// Public key path (shown for copying to hosts).
	pub ssh_public_key:      String,

	// External tools.
	/// Editor command (`code --wait`); empty: the system handler.
	pub external_editor:              String,
	/// Terminal command.
	pub external_terminal:            String,
	/// Show the arguments passed when launching external tools.
	pub show_external_tool_arguments: bool,

	// Commit signing.
	/// `gpg.program`.
	pub gpg_program:             String,
	/// Signing key id (empty: git's default key).
	pub gpg_key_id:              String,
	/// `commit -S` by default.
	pub sign_commits_by_default: bool,
	/// `tag -s` by default.
	pub sign_tags_by_default:    bool,

	// Notifications.
	/// Toast when an operation succeeds.
	pub notify_operation_success: bool,
	/// Toast when an operation fails.
	pub notify_operation_failure: bool,
	/// Toast when a background fetch finishes.
	pub notify_fetch_results:     bool,

	// Experimental.
	/// Run [`Self::git_executable`] instead of `git` from `PATH`.
	pub use_git_executable: bool,
	/// Custom git executable.
	pub git_executable:     String,

	// UI customization, editor, terminal.
	/// Graph author column (name and avatar).
	pub show_commit_author: bool,
	/// Graph date column.
	pub show_commit_date:   bool,
	/// Graph SHA column.
	pub show_commit_sha:    bool,
	/// Diff and file view font size, px.
	pub editor_font_size:   u16,
	/// Embedded terminal font size, px.
	pub terminal_font_size: u16,

	// Repository defaults.
	/// Blob text encoding for diffs and the file view.
	pub encoding: Encoding,
	/// Branch names and prefixes offered by Initialize Gitflow.
	pub gitflow:  Gitflow,

	// Layout and restored UI state.
	/// Color scheme.
	pub theme:                ThemePref,
	/// Sidebar shrunk to the icon rail.
	pub sidebar_collapsed:    bool,
	/// The ref kind the sidebar lists.
	pub sidebar_kind:         SidebarKind,
	/// Graph branch/tag column width, px.
	pub ref_column_width:     f32,
	/// Graph lanes column width, px; `None` sizes it to the lane count.
	pub graph_column_width:   Option<f32>,
	/// Graph message column width, px.
	pub message_column_width: f32,
	/// Commit/WIP inspector width, px.
	pub inspector_width:      f32,
	/// Embedded terminal pane height, px.
	pub terminal_height:      f32,
	/// Side-by-side diff (else unified).
	pub diff_split:           bool,
	/// Show the whole file instead of the diff hunks.
	pub diff_file_view:       bool,
	/// Show one hunk at a time (hunk view).
	pub diff_hunk_view:       bool,
	/// Wrap long diff lines instead of scrolling them sideways.
	pub diff_wrap:            bool,
	/// How diffs treat whitespace (exact → ignore whitespace → ignore
	/// formatting).
	pub diff_whitespace:      Whitespace,
	/// File lists as a directory tree (else flat paths).
	pub path_tree:            bool,
	/// Recently opened repositories, newest first, at most
	/// [`RECENT_LIMIT`].
	pub recent:               Vec<Recent>,
	/// Open tabs' worktree roots (restored when [`Self::remember_tabs`]).
	pub tabs:                 Vec<PathBuf>,
	/// Index into [`Self::tabs`] of the active tab.
	pub active_tab:           usize,

	// AI (the `KRAKEN_AI_*` environment variables take precedence).
	/// Chat-completions URL; empty leaves AI unconfigured.
	pub ai_endpoint: String,
	/// Model id; empty uses the default model.
	pub ai_model:    String,
	/// Bearer key; empty sends no `Authorization` header.
	pub ai_key:      String,
}

impl Default for Settings {
	fn default() -> Self {
		Self {
			auto_fetch_minutes: 5,
			auto_prune: true,
			keep_submodules_updated: true,
			default_branch_name: String::from("main"),
			pull_mode: PullMode::FastForward,
			delete_orig_after_merge: false,
			show_all_commits: false,
			initial_commits: 500,
			lazy_load_commits: true,
			remember_tabs: true,
			extended_logging: false,
			proactive_conflict_detection: false,
			share_branch_status: false,
			show_agents: true,
			spell_check: true,
			profiles: Vec::new(),
			profile: None,
			use_local_ssh_agent: true,
			ssh_private_key: String::new(),
			ssh_public_key: String::new(),
			external_editor: String::new(),
			external_terminal: String::from(default_terminal()),
			show_external_tool_arguments: false,
			gpg_program: String::from("gpg"),
			gpg_key_id: String::new(),
			sign_commits_by_default: false,
			sign_tags_by_default: false,
			notify_operation_success: true,
			notify_operation_failure: true,
			notify_fetch_results: true,
			use_git_executable: false,
			git_executable: String::from("git"),
			show_commit_author: false,
			show_commit_date: true,
			show_commit_sha: true,
			editor_font_size: 12,
			terminal_font_size: 12,
			encoding: Encoding::Utf8,
			gitflow: Gitflow::default(),
			theme: ThemePref::System,
			sidebar_collapsed: false,
			sidebar_kind: SidebarKind::Branches,
			ref_column_width: 180.0,
			graph_column_width: None,
			message_column_width: 420.0,
			inspector_width: 360.0,
			terminal_height: 240.0,
			diff_split: false,
			diff_file_view: false,
			diff_hunk_view: false,
			diff_wrap: false,
			diff_whitespace: Whitespace::Exact,
			path_tree: false,
			recent: Vec::new(),
			tabs: Vec::new(),
			active_tab: 0,
			ai_endpoint: String::new(),
			ai_model: String::new(),
			ai_key: String::new(),
		}
	}
}

impl Settings {
	/// The saved settings, or the defaults when there are none or they
	/// cannot be read. Never fails.
	pub fn load() -> Self {
		config_dir().map_or_else(Self::default, |dir| Self::load_from(&dir))
	}

	/// The settings saved in `dir`, or the defaults (see [`Self::load`]).
	pub fn load_from(dir: &Path) -> Self {
		let path = dir.join(FILE);
		let Ok(text) = std::fs::read(&path) else {
			return Self::default();
		};
		let Ok(mut settings) = serde_json::from_slice::<Self>(&text) else {
			// Keep the unreadable file for the user instead of overwriting it
			// on the next save; failing to move it only costs that copy.
			let _ = std::fs::rename(&path, dir.join(format!("{FILE}.corrupt")));
			return Self::default();
		};
		settings.normalize();
		settings
	}

	/// Writes the settings to [`config_dir`] atomically.
	pub fn save(&self) -> io::Result<()> {
		let dir = config_dir()
			.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no configuration directory"))?;
		self.save_to(&dir)
	}

	/// Writes the settings to `dir/settings.json` atomically (temporary file
	/// + rename), creating `dir`.
	pub fn save_to(&self, dir: &Path) -> io::Result<()> {
		std::fs::create_dir_all(dir)?;
		let text = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
		let tmp = dir.join(format!("{FILE}.tmp"));
		std::fs::write(&tmp, text)?;
		std::fs::rename(&tmp, dir.join(FILE))
	}

	/// The git call settings these preferences imply: the executable, the
	/// selected profile's identity, SSH, signing and blob encoding.
	pub fn git_config(&self) -> GitConfig {
		let program = self.git_executable.trim();
		let gpg_program = self.gpg_program.trim();
		GitConfig {
			program:      String::from(if self.use_git_executable && !program.is_empty() {
				program
			} else {
				"git"
			}),
			identity:     self.identity().cloned(),
			ssh:          Ssh {
				use_agent:   self.use_local_ssh_agent,
				private_key: self.ssh_private_key.trim().to_owned(),
			},
			sign_commits: self.sign_commits_by_default,
			sign_tags:    self.sign_tags_by_default,
			gpg_program:  String::from(if gpg_program.is_empty() {
				"gpg"
			} else {
				gpg_program
			}),
			gpg_key:      self.gpg_key_id.trim().to_owned(),
			encoding:     self.encoding,
		}
	}

	/// The selected profile's identity, when one is selected, exists and is
	/// complete.
	pub fn identity(&self) -> Option<&Identity> {
		let name = self.profile.as_deref()?;
		self
			.profiles
			.iter()
			.find(|profile| profile.name == name)
			.map(|profile| &profile.identity)
			.filter(|identity| !identity.name.trim().is_empty() && !identity.email.trim().is_empty())
	}

	/// The AI provider settings: `KRAKEN_AI_*` environment variables, then
	/// these preferences, then the default model.
	pub fn ai_config(&self) -> AiConfig {
		AiConfig::resolve(
			|key| std::env::var(key).ok(),
			&self.ai_endpoint,
			&self.ai_key,
			&self.ai_model,
		)
	}

	/// The history depth to load first.
	pub fn commit_limit(&self) -> usize {
		self.initial_commits.max(MIN_INITIAL_COMMITS)
	}

	/// Records that the repository at `path` was just opened: moves it to
	/// the front of [`Self::recent`] and drops the oldest past
	/// [`RECENT_LIMIT`].
	pub fn touch_recent(&mut self, path: &Path) {
		self.push_recent(path, jiff::Timestamp::now().as_millisecond());
	}

	/// [`Self::touch_recent`] at `opened` (epoch milliseconds).
	fn push_recent(&mut self, path: &Path, opened: i64) {
		self.recent.retain(|recent| recent.path != path);
		let name = path
			.file_name()
			.map_or_else(|| path.display().to_string(), |name| name.to_string_lossy().into_owned());
		self
			.recent
			.insert(0, Recent { name, path: path.to_path_buf(), opened });
		self.recent.truncate(RECENT_LIMIT);
	}

	/// Clamps values a hand-edited or older file may carry out of range.
	fn normalize(&mut self) {
		self.initial_commits = self.initial_commits.max(MIN_INITIAL_COMMITS);
		self.recent.truncate(RECENT_LIMIT);
		self.active_tab = self.active_tab.min(self.tabs.len().saturating_sub(1));
	}
}

/// The platform's terminal launcher.
const fn default_terminal() -> &'static str {
	if cfg!(target_os = "macos") {
		"open -a Terminal"
	} else if cfg!(windows) {
		"cmd /c start cmd"
	} else {
		"x-terminal-emulator"
	}
}

/// Where settings live: `$KRAKEN_CONFIG_DIR`, else `~/Library/Application
/// Support/Kraken` (macOS), `%APPDATA%\Kraken` (Windows) or
/// `$XDG_CONFIG_HOME/kraken` (`~/.config/kraken`). `None` without a home
/// directory.
pub fn config_dir() -> Option<PathBuf> {
	dirs(|key| std::env::var_os(key)).map(|(config, _)| config)
}

/// Where caches live (snapshots, avatars): `$KRAKEN_CONFIG_DIR/cache`, else
/// `~/Library/Caches/Kraken` (macOS), `%LOCALAPPDATA%\Kraken` (Windows) or
/// `$XDG_CACHE_HOME/kraken` (`~/.cache/kraken`).
pub fn cache_dir() -> Option<PathBuf> {
	dirs(|key| std::env::var_os(key)).map(|(_, cache)| cache)
}

/// The config and cache directories from the environment `var`.
fn dirs(var: impl Fn(&str) -> Option<OsString>) -> Option<(PathBuf, PathBuf)> {
	let set = |key: &str| {
		var(key)
			.filter(|value| !value.is_empty())
			.map(PathBuf::from)
	};
	if let Some(dir) = set(CONFIG_DIR_ENV) {
		let cache = dir.join("cache");
		return Some((dir, cache));
	}
	if cfg!(windows) {
		let roaming = set("APPDATA")?;
		let local = set("LOCALAPPDATA").unwrap_or_else(|| roaming.clone());
		return Some((roaming.join("Kraken"), local.join("Kraken")));
	}
	let home = set("HOME");
	if cfg!(target_os = "macos") {
		let library = home?.join("Library");
		return Some((library.join("Application Support/Kraken"), library.join("Caches/Kraken")));
	}
	let config = set("XDG_CONFIG_HOME").or_else(|| home.as_ref().map(|h| h.join(".config")))?;
	let cache = set("XDG_CACHE_HOME").or_else(|| home.as_ref().map(|h| h.join(".cache")))?;
	Some((config.join("kraken"), cache.join("kraken")))
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A unique scratch directory under the system temp dir, removed on drop.
	struct TempDir(PathBuf);

	impl TempDir {
		/// Creates `kraken-settings-<tag>-<pid>-<nanos>`.
		fn new(tag: &str) -> Self {
			let nanos = jiff::Timestamp::now().as_nanosecond();
			let dir = std::env::temp_dir()
				.join(format!("kraken-settings-{tag}-{}-{nanos}", std::process::id()));
			std::fs::create_dir_all(&dir).unwrap();
			Self(dir)
		}
	}

	impl Drop for TempDir {
		fn drop(&mut self) {
			let _ = std::fs::remove_dir_all(&self.0);
		}
	}

	/// Settings with every section changed from the defaults.
	fn configured() -> Settings {
		Settings {
			auto_fetch_minutes: 17,
			auto_prune: false,
			pull_mode: PullMode::Rebase,
			initial_commits: 1000,
			profiles: vec![Profile {
				name:     String::from("work"),
				identity: Identity {
					name:  String::from("Ada"),
					email: String::from("ada@example.com"),
				},
			}],
			profile: Some(String::from("work")),
			use_local_ssh_agent: false,
			ssh_private_key: String::from("/keys/id_ed25519"),
			sign_commits_by_default: true,
			encoding: Encoding::Latin1,
			gitflow: Gitflow { develop: String::from("dev"), ..Gitflow::default() },
			theme: ThemePref::Dark,
			graph_column_width: Some(96.0),
			diff_split: true,
			diff_wrap: true,
			diff_whitespace: Whitespace::IgnoreFormatting,
			tabs: vec![PathBuf::from("/a"), PathBuf::from("/b")],
			active_tab: 1,
			ai_model: String::from("local-model"),
			..Settings::default()
		}
	}

	#[test]
	fn round_trips_through_the_config_dir_env() {
		let temp = TempDir::new("env");
		// SAFETY: the only test in this crate that writes the environment, and
		// it is the only reader of `KRAKEN_CONFIG_DIR`.
		unsafe { std::env::set_var(CONFIG_DIR_ENV, &temp.0) };
		assert_eq!(config_dir().as_deref(), Some(temp.0.as_path()));
		assert_eq!(cache_dir(), Some(temp.0.join("cache")));
		let settings = configured();
		settings.save().unwrap();
		let loaded = Settings::load();
		// SAFETY: as above.
		unsafe { std::env::remove_var(CONFIG_DIR_ENV) };
		assert_eq!(loaded, settings);
		assert!(!temp.0.join("settings.json.tmp").exists());
	}

	#[test]
	fn missing_file_and_missing_fields_use_defaults() {
		let temp = TempDir::new("missing");
		assert_eq!(Settings::load_from(&temp.0), Settings::default());
		std::fs::write(temp.0.join(FILE), r#"{"auto_fetch_minutes": 9, "unknown": 1}"#).unwrap();
		let loaded = Settings::load_from(&temp.0);
		assert_eq!(loaded, Settings { auto_fetch_minutes: 9, ..Settings::default() });
	}

	#[test]
	fn corrupt_file_yields_defaults_and_is_kept_aside() {
		let temp = TempDir::new("corrupt");
		std::fs::write(temp.0.join(FILE), "{ not json").unwrap();
		assert_eq!(Settings::load_from(&temp.0), Settings::default());
		assert_eq!(
			std::fs::read_to_string(temp.0.join("settings.json.corrupt")).unwrap(),
			"{ not json"
		);
		assert!(!temp.0.join(FILE).exists());
	}

	#[test]
	fn load_clamps_out_of_range_values() {
		let temp = TempDir::new("clamp");
		let mut settings = Settings {
			initial_commits: 10,
			tabs: vec![PathBuf::from("/a")],
			active_tab: 5,
			..Settings::default()
		};
		settings.recent = (0..30)
			.map(|i| Recent {
				name:   i.to_string(),
				path:   PathBuf::from(format!("/{i}")),
				opened: i,
			})
			.collect();
		settings.save_to(&temp.0).unwrap();
		let loaded = Settings::load_from(&temp.0);
		assert_eq!(loaded.initial_commits, MIN_INITIAL_COMMITS);
		assert_eq!(loaded.recent.len(), RECENT_LIMIT);
		assert_eq!(loaded.active_tab, 0);
	}

	#[test]
	fn recent_is_newest_first_deduplicated_and_limited() {
		let mut settings = Settings::default();
		for i in 0..25 {
			settings.push_recent(&PathBuf::from(format!("/repos/r{i}")), i);
		}
		assert_eq!(settings.recent.len(), RECENT_LIMIT);
		assert_eq!(settings.recent[0].path, PathBuf::from("/repos/r24"));
		assert_eq!(settings.recent[RECENT_LIMIT - 1].path, PathBuf::from("/repos/r5"));

		settings.push_recent(Path::new("/repos/r10"), 100);
		assert_eq!(settings.recent.len(), RECENT_LIMIT);
		assert_eq!(settings.recent[0], Recent {
			name:   String::from("r10"),
			path:   PathBuf::from("/repos/r10"),
			opened: 100,
		});
		assert_eq!(
			settings
				.recent
				.iter()
				.filter(|r| r.path.ends_with("r10"))
				.count(),
			1
		);
		assert_eq!(settings.recent[1].path, PathBuf::from("/repos/r24"));
	}

	#[test]
	fn git_config_maps_preferences() {
		assert_eq!(Settings::default().git_config(), GitConfig::default());

		let mut settings = configured();
		settings.gpg_key_id = String::from(" ABC123 ");
		settings.git_executable = String::from("/opt/git/bin/git");
		let config = settings.git_config();
		assert_eq!(config.program, "git", "custom executable needs use_git_executable");
		assert_eq!(
			config.identity,
			Some(Identity { name: String::from("Ada"), email: String::from("ada@example.com") })
		);
		assert_eq!(config.ssh, Ssh {
			use_agent:   false,
			private_key: String::from("/keys/id_ed25519"),
		});
		assert!(config.sign_commits);
		assert!(!config.sign_tags);
		assert_eq!(config.gpg_key, "ABC123");
		assert_eq!(config.encoding, Encoding::Latin1);

		settings.use_git_executable = true;
		assert_eq!(settings.git_config().program, "/opt/git/bin/git");
		settings.git_executable = String::from("  ");
		assert_eq!(settings.git_config().program, "git");
	}

	#[test]
	fn identity_requires_an_existing_complete_profile() {
		let mut settings = configured();
		settings.profile = Some(String::from("home"));
		assert_eq!(settings.git_config().identity, None);
		settings.profile = None;
		assert_eq!(settings.identity(), None);
		settings.profile = Some(String::from("work"));
		settings.profiles[0].identity.email.clear();
		assert_eq!(settings.identity(), None);
	}

	#[test]
	fn dirs_follow_the_platform_and_override() {
		let env = |pairs: &'static [(&'static str, &'static str)]| {
			move |key: &str| {
				pairs
					.iter()
					.find(|(k, _)| *k == key)
					.map(|(_, v)| OsString::from(v))
			}
		};
		assert_eq!(
			dirs(env(&[(CONFIG_DIR_ENV, "/x"), ("HOME", "/home/u")])),
			Some((PathBuf::from("/x"), PathBuf::from("/x/cache")))
		);
		let home = dirs(env(&[("HOME", "/home/u")]));
		if cfg!(target_os = "macos") {
			assert_eq!(
				home,
				Some((
					PathBuf::from("/home/u/Library/Application Support/Kraken"),
					PathBuf::from("/home/u/Library/Caches/Kraken")
				))
			);
		} else if !cfg!(windows) {
			assert_eq!(
				home,
				Some((PathBuf::from("/home/u/.config/kraken"), PathBuf::from("/home/u/.cache/kraken")))
			);
		}
		assert_eq!(dirs(env(&[])), None);
	}
}
