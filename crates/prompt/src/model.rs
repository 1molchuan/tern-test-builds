//! The prompt's data model: what the shell reports ([`ShellState`]), what
//! Tern's segments compute ([`Values`]), and the user's choice of segments
//! ([`Layout`]).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// What the shell reports at each prompt and while it is up.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellState {
	/// The last command line's exit status (the shell keeps it over empty
	/// lines).
	pub status:      i32,
	/// Every command's status when the last command line was a pipeline of
	/// 2+.
	pub pipestatus:  Vec<i32>,
	/// Milliseconds the last command line took; `None` when none ran since
	/// the previous prompt.
	pub duration_ms: Option<u64>,
	/// Background jobs.
	pub jobs:        u32,
	/// zsh's vi state: `insert`, `normal`, `visual`, `overtype`; empty
	/// elsewhere.
	pub vi:          String,
	/// The shell's effective uid (0 = root); `None` when unknown (Windows:
	/// elevated = 0).
	pub uid:         Option<u32>,
	/// The `TERN_PROMPT_ENV` variables that are set in the shell, by name
	/// (`PATH` and `HOME` included).
	pub env:         BTreeMap<String, String>,
}

/// Everything Tern's segments computed for a pane.
///
/// The core facts plus every other element as generic p10k segments. `cwd` is
/// the directory they were computed for: cwd-dependent values computed for
/// another directory than the current one are not drawn (no stale git or
/// directory after `cd`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Values {
	/// The directory the values were computed for.
	pub cwd:           String,
	/// The core facts.
	pub core:          Core,
	/// Element name → its segments (most have one; p10k elements may draw
	/// several).
	pub extra:         BTreeMap<String, Vec<Generic>>,
	/// Elements of `extra` whose values depend on the directory (hidden
	/// while `cwd` is stale). Empty: none do.
	pub cwd_dependent: BTreeSet<String>,
}

/// The core facts (what `ShellState` doesn't carry).
/// Every field is optional; an absent one is not applicable.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Core {
	/// `macos`, `windows`, a BSD, `android`, or Linux's `/etc/os-release` ID.
	pub os:      String,
	/// The working directory; `None` while it computes (draw the path
	/// alone then). Left out rather than `null`: older readers take a `Dir`.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub dir:     Option<Dir>,
	/// The git work tree the directory is in.
	pub vcs:     Option<Vcs>,
	/// direnv is active.
	pub direnv:  bool,
	/// `$VIRTUAL_ENV`.
	pub venv:    String,
	/// The conda environment's name.
	pub conda:   String,
	/// The project's Node version.
	pub node:    String,
	/// The project's Go version.
	pub go:      String,
	/// The project's Rust version.
	pub rust:    String,
	/// Who and where.
	pub context: Context,
	/// `HH:MM:SS`, local, 24h.
	pub time:    String,
}

/// A segment p10k draws generically: `_p9k_prompt_segment STATE BG FG ICON
/// CONTENT`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Generic {
	/// p10k state suffix (`""`, `"REMOTE"`, `"CHARGING"`, …): selects
	/// per-state parameters.
	pub state:   String,
	/// p10k's default background (color name or 0–255).
	pub bg:      String,
	/// p10k's default foreground (color name or 0–255).
	pub fg:      String,
	/// An icon name from p10k's table (`AWS_ICON`), or a literal glyph
	/// prefixed with U+0001.
	pub icon:    String,
	/// The text, plain (no prompt escapes).
	pub content: String,
	/// The native (tern) look's tone: `accent info success warning error
	/// muted`, or empty for the kind's default.
	pub tone:    String,
}

/// The default left-side elements for Tern's prompt bar.
const DEFAULT_LEFT: &[&str] = &["os_icon", "dir", "vcs"];

/// The default right-side elements for Tern's prompt bar.
const DEFAULT_RIGHT: &[&str] = &[
	"status",
	"command_execution_time",
	"background_jobs",
	"asdf",
	"virtualenv",
	"pyenv",
	"goenv",
	"nodenv",
	"nvm",
	"nodeenv",
	"node_version",
	"go_version",
	"rust_version",
	"rbenv",
	"rvm",
	"fvm",
	"luaenv",
	"jenv",
	"plenv",
	"perlbrew",
	"phpenv",
	"scalaenv",
	"haskell_stack",
	"kubecontext",
	"terraform",
	"aws",
	"aws_eb_env",
	"azure",
	"gcloud",
	"google_app_cred",
	"toolbox",
	"context",
	"nordvpn",
	"ranger",
	"yazi",
	"nnn",
	"lf",
	"xplr",
	"vim_shell",
	"midnight_commander",
	"nix_shell",
	"chezmoi_shell",
	"todo",
	"timewarrior",
	"taskwarrior",
	"per_directory_history",
	"time",
];

/// A user's choice of elements (names as p10k spells them).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
	/// The bar's left side, in order.
	pub left:  Vec<String>,
	/// The bar's right side, in order.
	pub right: Vec<String>,
}

impl Layout {
	/// Tern's default layout of prompt segments.
	#[must_use]
	pub fn default_layout() -> Self {
		Self {
			left:  DEFAULT_LEFT.iter().map(|&e| e.to_owned()).collect(),
			right: DEFAULT_RIGHT.iter().map(|&e| e.to_owned()).collect(),
		}
	}

	/// Every element in the layout (left then right), for [`crate::Engine`].
	#[must_use]
	pub fn elements(&self) -> Vec<String> {
		self.left.iter().chain(&self.right).cloned().collect()
	}
}

/// A fixed prompt for previews.
///
/// A command that failed in 2.3s with one background job, in
/// `~/work/stencil/crates/termview`, a git checkout of `main` two commits
/// ahead with two changed files and one new one, a Node project, at 10:42:31.
#[must_use]
pub fn sample() -> (ShellState, Values) {
	let home = "/Users/can";
	let state = ShellState {
		status: 1,
		duration_ms: Some(2300),
		jobs: 1,
		env: BTreeMap::from([(String::from("HOME"), String::from(home))]),
		..ShellState::default()
	};
	let parts = ["work", "stencil", "crates", "termview"].map(String::from);
	let core = Core {
		os: String::from("macos"),
		dir: Some(Dir {
			root: String::from("~"),
			parts: parts.to_vec(),
			anchors: vec![1, 3],
			repo: Some(1),
			..Dir::default()
		}),
		vcs: Some(Vcs {
			branch: String::from("main"),
			commit: String::from("4f1c2d9e8b7a6f5e4d3c2b1a09f8e7d6c5b4a392"),
			remote: String::from("main"),
			remote_url: String::from("git@github.com:example/stencil.git"),
			ahead: 2,
			unstaged: 2,
			untracked: 1,
			..Vcs::default()
		}),
		node: String::from("22.11.0"),
		context: Context {
			user: String::from("can"),
			host: String::from("studio"),
			..Context::default()
		},
		time: String::from("10:42:31"),
		..Core::default()
	};
	let values = Values { cwd: format!("{home}/{}", parts.join("/")), core, ..Values::default() };
	(state, values)
}

/// [`Core::dir`]: the working directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Dir {
	/// `~`, `/` or a Windows drive root (`C:\`).
	pub root:     String,
	/// The components after the root.
	pub parts:    Vec<String>,
	/// The separator to draw between components.
	pub sep:      String,
	/// Indexes into `parts` of directories holding a project marker.
	pub anchors:  Vec<usize>,
	/// Index into `parts` of the git work tree's top; -1 for the root.
	pub repo:     Option<i64>,
	/// The directory is writable.
	pub writable: bool,
	/// Each part's shortest prefix that is unique among its siblings, for a
	/// long path.
	pub short:    Vec<String>,
}

impl Default for Dir {
	fn default() -> Self {
		Self {
			root:     String::from("/"),
			parts:    Vec::new(),
			sep:      String::from("/"),
			anchors:  Vec::new(),
			repo:     None,
			writable: true,
			short:    Vec::new(),
		}
	}
}

/// [`Core::vcs`]: the git work tree, named after gitstatus's `VCS_STATUS_*`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Vcs {
	/// The local branch; empty when detached.
	pub branch:           String,
	/// A tag at HEAD.
	pub tag:              String,
	/// HEAD's full hash; empty before the first commit.
	pub commit:           String,
	/// The upstream branch, without the remote.
	pub remote:           String,
	/// The upstream's remote URL.
	pub remote_url:       String,
	/// Commits ahead of the upstream.
	pub ahead:            u32,
	/// Commits behind the upstream.
	pub behind:           u32,
	/// Commits ahead of the push remote.
	pub push_ahead:       u32,
	/// Commits behind the push remote.
	pub push_behind:      u32,
	/// Stashes.
	pub stashes:          u32,
	/// The operation in progress (`merge`, `rebase-i`, …).
	pub action:           String,
	/// Conflicted files.
	pub conflicted:       u32,
	/// Staged changes.
	pub staged:           u32,
	/// Unstaged changes.
	pub unstaged:         u32,
	/// Untracked files.
	pub untracked:        u32,
	/// Staged deletions.
	pub staged_deleted:   u32,
	/// Unstaged deletions.
	pub unstaged_deleted: u32,
	/// HEAD's subject has the word `wip`.
	pub wip:              bool,
	/// The shell is still computing: this is the previous state.
	pub loading:          bool,
}

impl Vcs {
	/// Nothing is known yet: computing the first status.
	pub const fn unknown(&self) -> bool {
		self.loading && self.branch.is_empty() && self.commit.is_empty() && self.tag.is_empty()
	}
}

/// [`Core::context`]: who and where.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Context {
	/// The user name.
	pub user: String,
	/// The host name, up to its first dot.
	pub host: String,
	/// Running as root (an elevated administrator on Windows).
	pub root: bool,
	/// Over SSH.
	pub ssh:  bool,
	/// Under sudo.
	pub sudo: bool,
}

/// `nerdfont-v3` icons from powerlevel10k (`internal/icons.zsh`, MIT license;
/// see `crates/prompt/NOTICE.md`), sorted by name with trailing padding
/// trimmed.
const ICONS: &[(&str, &str)] = &[
	("ANDROID_ICON", "\u{f17b}"),
	("APPLE_ICON", "\u{f179}"),
	("ARCH_ICON", "\u{e266}"),
	("AWS_EB_ICON", "\u{f1bd}"),
	("AWS_ICON", "\u{f270}"),
	("AZURE_ICON", "\u{ebd8}"),
	("BACKGROUND_JOBS_ICON", "\u{f013}"),
	("BATTERY_ICON", "\u{f240}"),
	("BUN_ICON", "\u{e76f}"),
	("CARRIAGE_RETURN_ICON", "↵"),
	("CHEZMOI_ICON", "\u{f015}"),
	("DATE_ICON", "\u{f073}"),
	("DIRENV_ICON", "▼"),
	("DISK_ICON", "\u{f0a0}"),
	("DOTNET_CORE_ICON", "\u{e77f}"),
	("DOTNET_ICON", "\u{e77f}"),
	("DROPBOX_ICON", "\u{f16b}"),
	("ELIXIR_ICON", "\u{e62d}"),
	("ERLANG_ICON", "\u{e7b1}"),
	("ETC_ICON", "\u{f013}"),
	("EXECUTION_TIME_ICON", "\u{f252}"),
	("FAIL_ICON", "\u{f00d}"),
	("FLUTTER_ICON", "F"),
	("FOLDER_ICON", "\u{f115}"),
	("FREEBSD_ICON", "\u{f30c}"),
	("GCLOUD_ICON", "\u{f02ad}"),
	("GOLANG_ICON", "\u{e626}"),
	("GO_ICON", "\u{e626}"),
	("HASKELL_ICON", "\u{e61f}"),
	("HISTORY_ICON", "\u{f1da}"),
	("HOME_ICON", "\u{f015}"),
	("HOME_SUB_ICON", "\u{f07c}"),
	("JAVA_ICON", "\u{e738}"),
	("JULIA_ICON", "\u{e624}"),
	("KUBERNETES_ICON", "\u{f10fe}"),
	("LARAVEL_ICON", "\u{e73f}"),
	("LF_ICON", "lf"),
	("LINUX_ALMALINUX_ICON", "\u{f31d}"),
	("LINUX_ALPINE_ICON", "\u{f300}"),
	("LINUX_AMZN_ICON", "\u{f270}"),
	("LINUX_AOSC_ICON", "\u{f301}"),
	("LINUX_ARCH_ICON", "\u{f303}"),
	("LINUX_ARTIX_ICON", "\u{f31f}"),
	("LINUX_CENTOS_ICON", "\u{f304}"),
	("LINUX_COREOS_ICON", "\u{f305}"),
	("LINUX_DEBIAN_ICON", "\u{f306}"),
	("LINUX_DEVUAN_ICON", "\u{f307}"),
	("LINUX_ELEMENTARY_ICON", "\u{f309}"),
	("LINUX_ENDEAVOUROS_ICON", "\u{f322}"),
	("LINUX_FEDORA_ICON", "\u{f30a}"),
	("LINUX_GENTOO_ICON", "\u{f30d}"),
	("LINUX_GUIX_ICON", "\u{f325}"),
	("LINUX_ICON", "\u{f17c}"),
	("LINUX_KALI_ICON", "\u{f327}"),
	("LINUX_MAGEIA_ICON", "\u{f310}"),
	("LINUX_MANJARO_ICON", "\u{f312}"),
	("LINUX_MINT_ICON", "\u{f30e}"),
	("LINUX_NEON_ICON", "\u{f17c}"),
	("LINUX_NIXOS_ICON", "\u{f313}"),
	("LINUX_OPENSUSE_ICON", "\u{f314}"),
	("LINUX_RASPBIAN_ICON", "\u{f315}"),
	("LINUX_RHEL_ICON", "\u{f111b}"),
	("LINUX_ROCKY_ICON", "\u{f32b}"),
	("LINUX_SABAYON_ICON", "\u{f317}"),
	("LINUX_SLACKWARE_ICON", "\u{f319}"),
	("LINUX_UBUNTU_ICON", "\u{f31b}"),
	("LINUX_VOID_ICON", "\u{f32e}"),
	("LOAD_ICON", "\u{f080}"),
	("LOCK_ICON", "\u{f023}"),
	("LUA_ICON", "\u{e620}"),
	("MIDNIGHT_COMMANDER_ICON", "mc"),
	("NETWORK_ICON", "\u{f0378}"),
	("NIX_SHELL_ICON", "\u{f313}"),
	("NNN_ICON", "nnn"),
	("NODEJS_ICON", "\u{e617}"),
	("NODE_ICON", "\u{e617}"),
	("NORDVPN_ICON", "\u{f023}"),
	("OK_ICON", "\u{f00c}"),
	("PACKAGE_ICON", "\u{f03d7}"),
	("PERL_ICON", "\u{e769}"),
	("PHP_ICON", "\u{e608}"),
	("POSTGRES_ICON", "\u{e76e}"),
	("PROXY_ICON", "↔"),
	("PUBLIC_IP_ICON", "\u{f0ac}"),
	("PYTHON_ICON", "\u{e73c}"),
	("RAM_ICON", "\u{f0e4}"),
	("RANGER_ICON", "\u{f00b}"),
	("ROOT_ICON", "\u{e614}"),
	("RUBY_ICON", "\u{f219}"),
	("RUST_ICON", "\u{e7a8}"),
	("SCALA_ICON", "\u{e737}"),
	("SERVER_ICON", "\u{f0ae}"),
	("SSH_ICON", "\u{f489}"),
	("SUDO_ICON", "\u{f09c}"),
	("SUNOS_ICON", "\u{f185}"),
	("SWAP_ICON", "\u{f464}"),
	("SWIFT_ICON", "\u{e755}"),
	("SYMFONY_ICON", "\u{e757}"),
	("TASKWARRIOR_ICON", "\u{f4a0}"),
	("TERRAFORM_ICON", "\u{f1bb}"),
	("TEST_ICON", "\u{f188}"),
	("TIMEWARRIOR_ICON", "\u{f49b}"),
	("TIME_ICON", "\u{f017}"),
	("TODO_ICON", "☑"),
	("TOOLBOX_ICON", "\u{e20f}"),
	("VCS_BOOKMARK_ICON", "\u{f461}"),
	("VCS_BRANCH_ICON", "\u{f126}"),
	("VCS_COMMIT_ICON", "\u{e729}"),
	("VCS_GIT_ARCHLINUX_ICON", "\u{f303}"),
	("VCS_GIT_AZURE_ICON", "\u{ebe8}"),
	("VCS_GIT_BITBUCKET_ICON", "\u{e703}"),
	("VCS_GIT_CODEBERG_ICON", "\u{f1d3}"),
	("VCS_GIT_DEBIAN_ICON", "\u{f306}"),
	("VCS_GIT_FREEBSD_ICON", "\u{f30c}"),
	("VCS_GIT_FREEDESKTOP_ICON", "\u{f296}"),
	("VCS_GIT_GITEA_ICON", "\u{f1d3}"),
	("VCS_GIT_GITHUB_ICON", "\u{f113}"),
	("VCS_GIT_GITLAB_ICON", "\u{f296}"),
	("VCS_GIT_GNOME_ICON", "\u{f296}"),
	("VCS_GIT_GNU_ICON", "\u{e779}"),
	("VCS_GIT_ICON", "\u{f1d3}"),
	("VCS_GIT_KDE_ICON", "\u{f296}"),
	("VCS_GIT_LINUX_ICON", "\u{f17c}"),
	("VCS_GIT_SOURCEHUT_ICON", "\u{f1db}"),
	("VCS_HG_ICON", "\u{f0c3}"),
	("VCS_INCOMING_CHANGES_ICON", "\u{f01a}"),
	("VCS_LOADING_ICON", ""),
	("VCS_OUTGOING_CHANGES_ICON", "\u{f01b}"),
	("VCS_REMOTE_BRANCH_ICON", "\u{e728}"),
	("VCS_STAGED_ICON", "\u{f055}"),
	("VCS_STASH_ICON", "\u{f01c}"),
	("VCS_SVN_ICON", "\u{e72d}"),
	("VCS_TAG_ICON", "\u{f02b}"),
	("VCS_UNSTAGED_ICON", "\u{f06a}"),
	("VCS_UNTRACKED_ICON", "\u{f059}"),
	("VIM_ICON", "\u{e62b}"),
	("VPN_ICON", "\u{f023}"),
	("WIFI_ICON", "\u{f1eb}"),
	("WINDOWS_ICON", "\u{f17a}"),
	("XPLR_ICON", "xplr"),
	("YAZI_ICON", "\u{f00b}"),
];

/// The nerd-font glyph p10k's icon table has for icon `name` (`AWS_ICON`),
/// with trailing padding trimmed; a name starting with U+0001 is the glyph
/// itself. `None` for an unknown name.
#[must_use]
pub fn icon_glyph(name: &str) -> Option<&str> {
	if let Some(glyph) = name.strip_prefix('\x01') {
		return Some(glyph);
	}
	let i = ICONS.binary_search_by(|(n, _)| (*n).cmp(name)).ok()?;
	Some(ICONS[i].1)
}
