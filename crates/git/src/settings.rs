//! Git preferences: what Preferences › Git edits and the git block views
//! restore.
//!
//! Covers the git, identity (profiles), SSH, signing, external editor,
//! notification, encoding, gitflow and AI settings plus the layout the git
//! views keep (graph columns, inspector width, diff modes, path tree, folded
//! Refs sections). Tern persists them inside its own settings file (under
//! `git`); every field defaults when absent.

use serde::{Deserialize, Serialize};

use crate::{
	Encoding, GitConfig, Identity, Ssh,
	ai::AiConfig,
	model::{PullMode, Whitespace},
	ops::Gitflow,
};

/// The smallest initial history depth (Preferences › Git).
pub const MIN_INITIAL_COMMITS: usize = 200;

/// A named commit identity (Preferences › Git › Profiles).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
	/// Profile name shown in the selector; unique.
	pub name:     String,
	/// Author and committer used while this profile is selected.
	pub identity: Identity,
}

/// Every persisted git preference and piece of restored git view state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GitSettings {
	// Fetching and history.
	/// Background fetch interval in minutes (0 disables auto-fetch).
	pub auto_fetch_minutes:  u16,
	/// `fetch --prune` stale remote-tracking branches.
	pub auto_prune:          bool,
	/// Branch name for new repositories.
	pub default_branch_name: String,
	/// How the toolbar's Pull button integrates.
	pub pull_mode:           PullMode,
	/// Initial history depth (at least [`MIN_INITIAL_COMMITS`]).
	pub initial_commits:     usize,
	/// Load older history while scrolling near the bottom.
	pub lazy_load_commits:   bool,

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
	/// Public key path (the one "Copy public key" reads).
	pub ssh_public_key:      String,

	// External tools.
	/// Editor command (`code --wait`); empty: the system handler.
	pub external_editor: String,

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
	/// Note when an operation succeeds.
	pub notify_operation_success: bool,
	/// Note when an operation fails.
	pub notify_operation_failure: bool,
	/// Note when a background fetch finishes.
	pub notify_fetch_results:     bool,

	// Executable.
	/// Run [`Self::git_executable`] instead of `git` from `PATH`.
	pub use_git_executable: bool,
	/// Custom git executable.
	pub git_executable:     String,

	// Graph columns.
	/// Graph author column (name and avatar).
	pub show_commit_author: bool,
	/// Graph date column.
	pub show_commit_date:   bool,
	/// Graph SHA column.
	pub show_commit_sha:    bool,

	// Repository defaults.
	/// Blob text encoding for diffs and the file view.
	pub encoding: Encoding,
	/// Branch names and prefixes offered by Initialize Gitflow.
	pub gitflow:  Gitflow,

	// Layout and restored view state.
	/// Refs tab sections folded by a click on their title, by kind key
	/// (`tags`, `remotes`, …).
	pub sidebar_folded:       Vec<String>,
	/// Graph branch/tag column width, px.
	pub ref_column_width:     f32,
	/// Graph lanes column width, px; `None` sizes it to the lane count.
	pub graph_column_width:   Option<f32>,
	/// Graph message column width, px.
	pub message_column_width: f32,
	/// Commit inspector width, px.
	pub inspector_width:      f32,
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

	// AI (the `TERN_AI_*` environment variables take precedence).
	/// Chat-completions URL; empty leaves AI unconfigured.
	pub ai_endpoint: String,
	/// Model id; empty uses the default model.
	pub ai_model:    String,
	/// Bearer key; empty sends no `Authorization` header.
	pub ai_key:      String,
}

impl Default for GitSettings {
	fn default() -> Self {
		Self {
			auto_fetch_minutes:       5,
			auto_prune:               true,
			default_branch_name:      String::from("main"),
			pull_mode:                PullMode::FastForward,
			initial_commits:          500,
			lazy_load_commits:        true,
			profiles:                 Vec::new(),
			profile:                  None,
			use_local_ssh_agent:      true,
			ssh_private_key:          String::new(),
			ssh_public_key:           String::new(),
			external_editor:          String::new(),
			gpg_program:              String::from("gpg"),
			gpg_key_id:               String::new(),
			sign_commits_by_default:  false,
			sign_tags_by_default:     false,
			notify_operation_success: true,
			notify_operation_failure: true,
			notify_fetch_results:     true,
			use_git_executable:       false,
			git_executable:           String::from("git"),
			show_commit_author:       false,
			show_commit_date:         true,
			show_commit_sha:          true,
			encoding:                 Encoding::Utf8,
			gitflow:                  Gitflow::default(),
			sidebar_folded:           Vec::new(),
			ref_column_width:         180.0,
			graph_column_width:       None,
			message_column_width:     420.0,
			inspector_width:          360.0,
			diff_split:               false,
			diff_file_view:           false,
			diff_hunk_view:           false,
			diff_wrap:                false,
			diff_whitespace:          Whitespace::Exact,
			path_tree:                false,
			ai_endpoint:              String::new(),
			ai_model:                 String::new(),
			ai_key:                   String::new(),
		}
	}
}

impl GitSettings {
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

	/// The AI provider settings: `TERN_AI_*` environment variables, then
	/// these preferences, then the default model.
	pub fn ai_config(&self) -> AiConfig {
		AiConfig::resolve(
			|key| std::env::var(key).ok(),
			&self.ai_endpoint,
			&self.ai_key,
			&self.ai_model,
		)
	}

	/// The history depth to load first (a hand-edited depth below
	/// [`MIN_INITIAL_COMMITS`] is raised to it).
	pub fn commit_limit(&self) -> usize {
		self.initial_commits.max(MIN_INITIAL_COMMITS)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Settings with every section changed from the defaults.
	fn configured() -> GitSettings {
		GitSettings {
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
			graph_column_width: Some(96.0),
			diff_split: true,
			diff_wrap: true,
			diff_whitespace: Whitespace::IgnoreFormatting,
			ai_model: String::from("local-model"),
			..GitSettings::default()
		}
	}

	#[test]
	fn round_trips_and_missing_fields_default() {
		let settings = configured();
		let text = serde_json::to_string(&settings).unwrap();
		assert_eq!(serde_json::from_str::<GitSettings>(&text).unwrap(), settings);
		let partial: GitSettings =
			serde_json::from_str(r#"{"auto_fetch_minutes": 9, "unknown": 1}"#).unwrap();
		assert_eq!(partial, GitSettings { auto_fetch_minutes: 9, ..GitSettings::default() });
	}

	#[test]
	fn commit_limit_clamps_to_the_minimum() {
		let settings = GitSettings { initial_commits: 10, ..GitSettings::default() };
		assert_eq!(settings.commit_limit(), MIN_INITIAL_COMMITS);
	}

	#[test]
	fn git_config_maps_preferences() {
		assert_eq!(GitSettings::default().git_config(), GitConfig::default());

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
}
