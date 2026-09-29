//! Preferences: the kit's preferences page ([`stencil_kit::prefs`]) over the
//! panel.
//!
//! The nav lists the pages in two groups: app-wide preferences and the
//! active repository's settings (off without one; LFS, sparse checkout and
//! git-flow state load from the repository when shown). Each page is
//! sections of rows built with the kit's controls, plus Kraken's path field
//! ([`path`], with the path picker). Every change lands in [`Settings`] and
//! is saved (which also pushes the git and AI configuration to the
//! workers). Esc or Done closes.
//!
//! The page rebuilds when the page, the repository, its state or the
//! profiles change, or on an explicit [`refresh`].

mod pages;

use std::{path::PathBuf, rc::Rc};

use stencil_icons::Icon;
use stencil_kit::prefs::{self as kit, Group, PrefsApp, refresh, row, save, save_soon, section};
use stencil_ui::NodeId;

use super::{
	Kraken,
	pathpick::{self, Kind, Picker},
};
use crate::{
	git::read::RepoPrefs,
	settings::{Profile, Settings},
};

/// Reads a setting.
type Get<T> = kit::Get<Kraken, T>;
/// Writes a setting.
type Set<T> = kit::Set<Kraken, T>;

/// A preferences page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
	/// Fetching, history, repositories.
	General,
	/// Theme, graph columns, layout.
	Appearance,
	/// Commit identities.
	Profiles,
	/// SSH agent and keys.
	Ssh,
	/// GPG signing.
	Signing,
	/// External editor and terminal.
	Tools,
	/// Which results notify.
	Notifications,
	/// Diff and file views.
	Editor,
	/// The embedded terminal.
	Terminal,
	/// The AI provider.
	Ai,
	/// Experimental switches.
	Experimental,
	/// Blob text encoding (repository group).
	Encoding,
	/// git-flow names and initialization.
	Gitflow,
	/// Git LFS patterns and operations.
	Lfs,
	/// Sparse checkout paths.
	Sparse,
}

impl Page {
	/// Every page in nav order.
	pub const ALL: [Self; 15] = [
		Self::General,
		Self::Appearance,
		Self::Profiles,
		Self::Ssh,
		Self::Signing,
		Self::Tools,
		Self::Notifications,
		Self::Editor,
		Self::Terminal,
		Self::Ai,
		Self::Experimental,
		Self::Encoding,
		Self::Gitflow,
		Self::Lfs,
		Self::Sparse,
	];

	/// The page belongs to the active repository (needs one open).
	pub const fn repo(self) -> bool {
		matches!(self, Self::Encoding | Self::Gitflow | Self::Lfs | Self::Sparse)
	}

	/// The page's slug (shot view names: `prefs-<slug>`).
	pub const fn slug(self) -> &'static str {
		match self {
			Self::General => "general",
			Self::Appearance => "appearance",
			Self::Profiles => "profiles",
			Self::Ssh => "ssh",
			Self::Signing => "signing",
			Self::Tools => "tools",
			Self::Notifications => "notifications",
			Self::Editor => "editor",
			Self::Terminal => "terminal",
			Self::Ai => "ai",
			Self::Experimental => "experimental",
			Self::Encoding => "encoding",
			Self::Gitflow => "gitflow",
			Self::Lfs => "lfs",
			Self::Sparse => "sparse",
		}
	}

	/// The page with `slug`.
	pub fn from_slug(slug: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|p| p.slug() == slug)
	}
}

impl kit::Page for Page {
	fn title(self) -> &'static str {
		match self {
			Self::General => "General",
			Self::Appearance => "Appearance",
			Self::Profiles => "Profiles",
			Self::Ssh => "SSH",
			Self::Signing => "Signing",
			Self::Tools => "External tools",
			Self::Notifications => "Notifications",
			Self::Editor => "Editor",
			Self::Terminal => "Terminal",
			Self::Ai => "AI",
			Self::Experimental => "Experimental",
			Self::Encoding => "Encoding",
			Self::Gitflow => "Gitflow",
			Self::Lfs => "LFS",
			Self::Sparse => "Sparse checkout",
		}
	}

	fn icon(self) -> Icon {
		match self {
			Self::General => Icon::Sliders,
			Self::Appearance => Icon::Sun,
			Self::Profiles => Icon::User,
			Self::Ssh => Icon::Key,
			Self::Signing => Icon::Lock,
			Self::Tools => Icon::Open,
			Self::Notifications => Icon::Bell,
			Self::Editor => Icon::Code,
			Self::Terminal => Icon::Terminal,
			Self::Ai => Icon::Sparkle,
			Self::Experimental => Icon::Bolt,
			Self::Encoding => Icon::Type,
			Self::Gitflow => Icon::Flow,
			Self::Lfs => Icon::Database,
			Self::Sparse => Icon::Funnel,
		}
	}

	fn headline(self) -> &'static str {
		match self {
			Self::General => "Fetching, history and tabs",
			Self::Appearance => "Theme and graph columns",
			Self::Profiles => "Commit identities",
			Self::Ssh => "SSH agent and keys",
			Self::Signing => "Commit and tag signing",
			Self::Tools => "External editor and terminal",
			Self::Notifications => "What Kraken tells you about",
			Self::Editor => "Diffs and file views",
			Self::Terminal => "The embedded terminal",
			Self::Ai => "AI assistant",
			Self::Experimental => "Early features",
			Self::Encoding => "Text encoding",
			Self::Gitflow => "git-flow branches",
			Self::Lfs => "Large file storage",
			Self::Sparse => "Sparse checkout",
		}
	}

	fn lead(self) -> &'static str {
		match self {
			Self::General => {
				"How often Kraken talks to your remotes, how much history it reads first, and what it \
				 restores."
			},
			Self::Appearance => {
				"Light, dark or following the system, and which columns the commit graph shows."
			},
			Self::Profiles => {
				"Named author identities for commits, tags and merges. Pick one to override git's own \
				 user.name and user.email."
			},
			Self::Ssh => {
				"How git authenticates to SSH remotes: through your agent and ~/.ssh/config, or with a \
				 specific key."
			},
			Self::Signing => "GPG signatures for new commits and tags.",
			Self::Tools => "Commands Kraken runs to open a repository or file outside the app.",
			Self::Notifications => {
				"Toasts for finished operations. Everything still lands in the bell list."
			},
			Self::Editor => "The diff surface and file view.",
			Self::Terminal => "The shell drawer under the graph (⌃`).",
			Self::Ai => {
				"An OpenAI-compatible chat-completions endpoint for explaining commits and writing \
				 messages. KRAKEN_AI_* environment variables take precedence."
			},
			Self::Experimental => "Switches for behaviour that is still settling.",
			Self::Encoding => "How blob bytes decode to text in diffs and the file view.",
			Self::Gitflow => {
				"Branch names and prefixes git-flow uses, and initializing it in this repository."
			},
			Self::Lfs => "Patterns .gitattributes routes through Git LFS, and LFS transfers.",
			Self::Sparse => "Check out only some directories of this repository (cone mode).",
		}
	}
}

/// What the pages' structure depends on besides the page: the active
/// repository's root and name, its LFS / sparse / git-flow state, and the
/// profiles with the selected one.
type Key = (Option<(PathBuf, String)>, Option<RepoPrefs>, (Vec<Profile>, Option<String>));

/// The mounted preferences.
#[derive(Default)]
pub struct Prefs {
	/// The kit page.
	kit:                 kit::Prefs<Kraken>,
	/// The AI key field is being edited.
	pub(super) edit_key: bool,
	/// Path pickers on the page.
	pub(super) pickers:  Vec<Picker>,
}

impl Prefs {
	/// Whether preferences are showing.
	pub const fn is_open(&self) -> bool {
		self.kit.is_open()
	}
}

impl PrefsApp for Kraken {
	type Key = Key;
	type Page = Page;
	type Settings = Settings;

	fn prefs(&mut self) -> &mut kit::Prefs<Self> {
		&mut self.prefs.kit
	}

	fn settings(&mut self) -> &mut Settings {
		&mut self.session.settings
	}

	fn save_settings(&mut self) {
		self.session.save_settings();
	}

	fn render(&mut self) {
		Self::render(self);
	}

	fn key(&self) -> Key {
		let repo = self.session.repo();
		let settings = &self.session.settings;
		(
			repo.map(|r| (r.root.clone(), r.snap.name.clone())),
			repo.and_then(|r| r.prefs.clone()),
			(settings.profiles.clone(), settings.profile.clone()),
		)
	}

	fn groups(&self) -> Vec<Group<Page>> {
		let repo = self.session.repo();
		let (app, repository): (Vec<Page>, Vec<Page>) =
			Page::ALL.into_iter().partition(|p| !p.repo());
		vec![Group::new("App", app), Group {
			label: "Repository",
			meta:  Some(repo.map_or_else(|| String::from("none open"), |r| r.snap.name.clone())),
			pages: repository,
			off:   repo.is_none().then_some("Open a repository first"),
		}]
	}

	fn build(&mut self, page: Page) {
		pages::build(self, page);
	}

	fn showing(&mut self, page: Page) {
		if page.repo() {
			self.session.with_repo(|repo, _| repo.load_prefs());
		}
		self.prefs.edit_key = false;
	}

	fn clearing(&mut self) {
		self.prefs.pickers.clear();
	}
}

/// Whether preferences are showing.
pub const fn is_open(app: &Kraken) -> bool {
	app.prefs.is_open()
}

/// Opens preferences at `page` (the open page, else General); repository
/// pages fall back to General without a repository and load its state.
pub fn open(app: &mut Kraken, page: Option<Page>) {
	super::menus::close(app);
	let has_repo = app.session.repo().is_some();
	let page = page.or(app.prefs.kit.page()).unwrap_or(Page::General);
	let page = if page.repo() && !has_repo {
		Page::General
	} else {
		page
	};
	kit::show(app, page);
}

/// Closes preferences (saving pending edits).
pub fn close(app: &mut Kraken) {
	kit::close(app);
}

/// Mounts the page into the panel's page region.
pub fn mount(app: &mut Kraken) {
	let page = app.regions.page;
	kit::mount(app, page, kit::Options {
		title:  "Preferences",
		search: false,
		form:   kit::Form::Page,
	});
}

/// Shows or hides the page and rebuilds it when its structure changed; a
/// repository page whose repository closed falls back to General.
pub fn sync(app: &mut Kraken) {
	if app.prefs.kit.page().is_some_and(Page::repo) && app.session.repo().is_none() {
		app.prefs.kit.redirect(Page::General);
	}
	kit::sync(app);
}

/// A path field row with the (drop-down) path picker.
fn path(
	app: &mut Kraken,
	sec: NodeId,
	label: &str,
	hint: &str,
	kind: Kind,
	placeholder: &str,
	get: Get<String>,
	set: Set<String>,
) {
	let v = get(&app.session.settings);
	let ctl = row(app, sec, label, hint);
	app.ui.add_class(ctl, "wide");
	let opts = pathpick::Opts {
		value: &v,
		placeholder,
		kind,
		inline: false,
		on_change: Rc::new(move |app: &mut Kraken, text: &str| {
			set(&mut app.session.settings, text.to_owned());
			save_soon(app);
		}),
	};
	let picker = pathpick::mount(app, ctl, &opts);
	app.prefs.pickers.push(picker);
}

#[cfg(test)]
mod tests {
	use super::Page;

	#[test]
	fn pages_round_trip_their_slugs_and_group() {
		for page in Page::ALL {
			assert_eq!(Page::from_slug(page.slug()), Some(page));
		}
		let repo: Vec<_> = Page::ALL.into_iter().filter(|p| p.repo()).collect();
		assert_eq!(repo, [Page::Encoding, Page::Gitflow, Page::Lfs, Page::Sparse]);
		assert_eq!(Page::from_slug("nope"), None);
	}
}
