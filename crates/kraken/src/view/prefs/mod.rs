//! Preferences: a full page over the panel.
//!
//! A left nav lists the pages in two groups: app-wide preferences and the
//! active repository's settings (disabled without one; LFS, sparse
//! checkout and git-flow state load from the repository when shown). The
//! right side is a document: eyebrow (`01 · General`), headline, lead, then
//! sections of rows, each a label, a hint and a control: switches,
//! steppers, text fields (committed as typed, saved shortly after),
//! segmented choices and path fields with the path picker. Every change
//! lands in [`Settings`] and is saved (which also pushes the git and AI
//! configuration to the workers). Esc or Done closes.
//!
//! The page rebuilds only when its structure changes (page, repository,
//! repository state, profiles, explicit refreshes), keeping its scroll
//! position; controls update in place.

mod pages;

use std::{path::PathBuf, rc::Rc};

use stencil_icons::Icon;
use stencil_ui::{Event, NodeId, ScrollBehavior, ui};

use super::{
	Kraken,
	pathpick::{self, Kind, Picker},
};
use crate::{
	git::read::RepoPrefs,
	settings::{Profile, Settings},
};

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

	/// The nav label.
	pub const fn title(self) -> &'static str {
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

	/// The page belongs to the active repository (needs one open).
	pub const fn repo(self) -> bool {
		matches!(self, Self::Encoding | Self::Gitflow | Self::Lfs | Self::Sparse)
	}

	/// The nav icon.
	const fn icon(self) -> Icon {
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

	/// The page headline.
	const fn headline(self) -> &'static str {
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

	/// The lead paragraph.
	const fn lead(self) -> &'static str {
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

/// What the page last showed (rebuilds when it changes).
#[derive(Clone, Debug, PartialEq)]
struct Shown {
	/// The page.
	page:     Page,
	/// The active repository root and name.
	repo:     Option<(PathBuf, String)>,
	/// Its LFS / sparse / git-flow state.
	prefs:    Option<RepoPrefs>,
	/// Profiles and the selected one.
	profiles: (Vec<Profile>, Option<String>),
	/// Explicit refreshes.
	rev:      u64,
}

/// The mounted preferences.
#[derive(Default)]
pub struct Prefs {
	/// The open page.
	page:                Option<Page>,
	/// `.kp`, the page root.
	root:                NodeId,
	/// The nav column.
	nav:                 NodeId,
	/// The document scroller.
	scroll:              NodeId,
	/// The document.
	doc:                 NodeId,
	/// What the page last showed.
	shown:               Option<Shown>,
	/// Bumped to force a rebuild.
	rev:                 u64,
	/// Debounced saves: the latest request.
	save_seq:            u64,
	/// Settings changed but not yet saved.
	dirty:               bool,
	/// The AI key field is being edited.
	pub(super) edit_key: bool,
	/// Path pickers on the page.
	pub(super) pickers:  Vec<Picker>,
}

impl Prefs {
	/// Whether preferences are showing.
	pub const fn is_open(&self) -> bool {
		self.page.is_some()
	}
}

/// Whether preferences are showing.
pub const fn is_open(app: &Kraken) -> bool {
	app.prefs.is_open()
}

/// Opens preferences at `page` (the last page, else General); repository
/// pages fall back to General without a repository and load its state.
pub fn open(app: &mut Kraken, page: Option<Page>) {
	super::menus::close(app);
	let has_repo = app.session.repo().is_some();
	let page = page.or(app.prefs.page).unwrap_or(Page::General);
	let page = if page.repo() && !has_repo {
		Page::General
	} else {
		page
	};
	show(app, page);
}

/// Switches to `page`.
fn show(app: &mut Kraken, page: Page) {
	if page.repo() {
		app.session.with_repo(|repo, _| repo.load_prefs());
	}
	app.prefs.edit_key = false;
	app.prefs.page = Some(page);
	app.render();
}

/// Closes preferences (saving pending edits).
pub fn close(app: &mut Kraken) {
	if app.prefs.page.take().is_none() {
		return;
	}
	flush(app);
	app.render();
}

/// Saves edits still waiting for their debounce.
fn flush(app: &mut Kraken) {
	if app.prefs.dirty {
		app.prefs.dirty = false;
		app.prefs.save_seq += 1;
		app.session.save_settings();
	}
}

/// Mounts the page skeleton into the panel's page region.
pub fn mount(app: &mut Kraken) {
	let page = app.regions.page;
	let ui = &mut app.ui;
	let r = ui!(ui, page =>
		<div class="kp">
			<nav ref=nav class="kp-nav" aria-label="Preferences"/>
			<div ref=scroll class="kp-scroll">
				<div ref=doc class="kp-doc"/>
			</div>
			<div class="kp-top">
				<span class="kbd">"esc"</span>
				<button class="btn sm" on:click={|app: &mut Kraken, _| close(app)}><i:check/>"Done"</button>
			</div>
		</div>
	);
	app.prefs.root = r.root;
	app.prefs.nav = r.nav;
	app.prefs.scroll = r.scroll;
	app.prefs.doc = r.doc;
}

/// What the page shows for the session.
fn shown(app: &Kraken, page: Page) -> Shown {
	let repo = app.session.repo();
	Shown {
		page,
		repo: repo.map(|r| (r.root.clone(), r.snap.name.clone())),
		prefs: repo.and_then(|r| r.prefs.clone()),
		profiles: (app.session.settings.profiles.clone(), app.session.settings.profile.clone()),
		rev: app.prefs.rev,
	}
}

/// Shows or hides the page and rebuilds it when its structure changed.
pub fn sync(app: &mut Kraken) {
	let root = app.prefs.root;
	let Some(mut page) = app.prefs.page else {
		app.ui.remove_class(root, "on");
		app.prefs.shown = None;
		return;
	};
	if page.repo() && app.session.repo().is_none() {
		page = Page::General;
		app.prefs.page = Some(page);
	}
	app.ui.add_class(root, "on");
	let next = shown(app, page);
	if app.prefs.shown.as_ref() == Some(&next) {
		return;
	}
	let same_page = app.prefs.shown.as_ref().is_some_and(|s| s.page == page);
	let top = if same_page {
		app.ui.node(app.prefs.scroll).scroll[1]
	} else {
		0.0
	};
	nav(app, page, next.repo.as_ref().map(|(_, name)| name.as_str()));
	app.prefs.pickers.clear();
	let doc = app.prefs.doc;
	app.ui.clear_children(doc);
	app.ui.toggle_class(doc, "arrive", !same_page);
	header(app, page);
	pages::build(app, page);
	app.ui
		.scroll_to(app.prefs.scroll, 0.0, top, ScrollBehavior::Instant);
	app.prefs.shown = Some(next);
}

/// Rebuilds the nav with `page` highlighted.
fn nav(app: &mut Kraken, page: Page, repo: Option<&str>) {
	let nav = app.prefs.nav;
	let ui = &mut app.ui;
	ui.clear_children(nav);
	ui!(ui, nav =>
		<div class="kp-brand"><span class="kp-mark"><i:sliders/></span><span>"Preferences"</span></div>
	);
	let groups: [(&str, Option<String>, bool); 2] = [
		("App", None, false),
		("Repository", Some(repo.map_or_else(|| String::from("none open"), str::to_owned)), true),
	];
	for (label, meta, repo_group) in groups {
		let group = ui!(ui, nav =>
			<div class="nav-group kp-group">
				<div class="nav-head">{label}if let Some(meta) = meta { <span class="n">{meta}</span> }</div>
				<div ref=items class="kp-items"/>
			</div>
		);
		let disabled = repo_group && repo.is_none();
		for p in Page::ALL.into_iter().filter(|p| p.repo() == repo_group) {
			ui!(ui, group.items =>
				<button class="nav-row" class:on={p == page} class:off={disabled}
					title={if disabled { String::from("Open a repository first") } else { String::new() }}
					on:click={move |app: &mut Kraken, _| {
						if !(p.repo() && app.session.repo().is_none()) {
							show(app, p);
						}
					}}>
					{p.icon()}<span class="lbl">{p.title()}</span>
				</button>
			);
		}
	}
}

/// The eyebrow, headline and lead.
fn header(app: &mut Kraken, page: Page) {
	let index = Page::ALL.iter().position(|&p| p == page).unwrap_or(0) + 1;
	let doc = app.prefs.doc;
	let ui = &mut app.ui;
	ui!(ui, doc =>
		<header class="kp-head">
			<div class="kp-eyebrow mono">{format!("{index:02} · {}", page.title())}</div>
			<h1 class="kp-title">{page.headline()}</h1>
			<p class="kp-lead">{page.lead()}</p>
		</header>
	);
}

// ------------------------------------------------------------ persistence

/// Saves the settings now and re-renders (discrete controls).
fn save(app: &mut Kraken) {
	app.prefs.dirty = false;
	app.prefs.save_seq += 1;
	app.session.save_settings();
	app.render();
}

/// Saves shortly after the last keystroke (text fields).
fn save_soon(app: &mut Kraken) {
	app.prefs.dirty = true;
	app.prefs.save_seq += 1;
	let seq = app.prefs.save_seq;
	app.ui.after(450.0, move |app: &mut Kraken| {
		if app.prefs.save_seq == seq && app.prefs.dirty {
			save(app);
		}
	});
}

/// Forces the page to rebuild on the next render.
const fn refresh(app: &mut Kraken) {
	app.prefs.rev += 1;
}

// --------------------------------------------------------------- controls

/// Reads a setting.
type Get<T> = fn(&Settings) -> T;
/// Writes a setting.
type Set<T> = fn(&mut Settings, T);

/// A titled group of rows; returns the group.
fn section(app: &mut Kraken, title: &str) -> NodeId {
	let doc = app.prefs.doc;
	let ui = &mut app.ui;
	ui!(ui, doc =>
		<section class="kp-sec">
			<h2 class="kp-sec-t">{title.to_owned()}</h2>
			<div ref=rows class="kp-rows"/>
		</section>
	)
	.rows
}

/// A row with `label` and `hint`; returns the control slot.
fn row(app: &mut Kraken, sec: NodeId, label: &str, hint: &str) -> NodeId {
	let ui = &mut app.ui;
	ui!(ui, sec =>
		<div class="kp-row">
			<div class="kp-lbl">
				<div class="t">{label.to_owned()}</div>
				if !hint.is_empty() { <div class="h">{hint.to_owned()}</div> }
			</div>
			<div ref=ctl class="kp-ctl"/>
		</div>
	)
	.ctl
}

/// A switch row.
fn switch(app: &mut Kraken, sec: NodeId, label: &str, hint: &str, get: Get<bool>, set: Set<bool>) {
	let on = get(&app.session.settings);
	let ctl = row(app, sec, label, hint);
	let ui = &mut app.ui;
	ui!(ui, ctl =>
		<button class="kp-sw" class:on={on} role="switch" aria-label={label.to_owned()}
			on:click={move |app: &mut Kraken, ev: &mut Event| {
				let on = !get(&app.session.settings);
				set(&mut app.session.settings, on);
				app.ui.toggle_class(ev.current, "on", on);
				save(app);
			}}><i class="knob"/></button>
	);
}

/// How a stepper shows and bounds its value.
struct Steps {
	/// Smallest value.
	min:  i64,
	/// Largest value.
	max:  i64,
	/// Increment.
	step: i64,
	/// Unit after the number.
	unit: &'static str,
	/// Shown instead of the minimum (`Off`).
	zero: Option<&'static str>,
}

/// The stepper's label for `v`.
fn step_label(v: i64, steps: &Steps) -> String {
	match steps.zero {
		Some(zero) if v == steps.min => zero.to_owned(),
		_ if steps.unit.is_empty() => v.to_string(),
		_ => format!("{v} {}", steps.unit),
	}
}

/// A − value + row.
fn stepper(
	app: &mut Kraken,
	sec: NodeId,
	label: &str,
	hint: &str,
	get: Get<i64>,
	set: Set<i64>,
	steps: Steps,
) {
	let v = get(&app.session.settings);
	let ctl = row(app, sec, label, hint);
	let steps = Rc::new(steps);
	let (less, more) = (format!("Decrease {label}"), format!("Increase {label}"));
	let ui = &mut app.ui;
	let r = ui!(ui, ctl =>
		<div class="kp-step">
			<button ref=minus aria-label={less.clone()} title={less}><i:minus/></button>
			<span ref=value class="v mono">{step_label(v, &steps)}</span>
			<button ref=plus aria-label={more.clone()} title={more}><i:plus/></button>
		</div>
	);
	for (button, sign) in [(r.minus, -1), (r.plus, 1)] {
		let (steps, value) = (Rc::clone(&steps), r.value);
		ui.on(button, stencil_ui::EventKind::Click, move |app: &mut Kraken, _| {
			let old = get(&app.session.settings);
			let new = (old + sign * steps.step).clamp(steps.min, steps.max);
			if new != old {
				set(&mut app.session.settings, new);
				app.ui.set_text(value, &step_label(new, &steps));
				save(app);
			}
		});
	}
}

/// A text field row (saved shortly after typing).
fn text(
	app: &mut Kraken,
	sec: NodeId,
	label: &str,
	hint: &str,
	placeholder: &str,
	get: Get<String>,
	set: Set<String>,
) {
	let v = get(&app.session.settings);
	let ctl = row(app, sec, label, hint);
	text_input(app, ctl, placeholder, &v, set);
}

/// A text input bound to a setting.
fn text_input(
	app: &mut Kraken,
	parent: NodeId,
	placeholder: &str,
	value: &str,
	set: Set<String>,
) -> NodeId {
	let ui = &mut app.ui;
	let input = ui!(ui, parent =>
		<input class="kp-in mono" placeholder={placeholder.to_owned()} autocomplete="off" spellcheck="false"
			on:input={move |app: &mut Kraken, ev: &mut Event| {
				let v = app.ui.input_value(ev.current).to_owned();
				set(&mut app.session.settings, v);
				save_soon(app);
			}}/>
	)
	.root;
	ui.set_input_value(input, value);
	input
}

/// A segmented choice row.
fn segmented<T: Copy + PartialEq + 'static>(
	app: &mut Kraken,
	sec: NodeId,
	label: &str,
	hint: &str,
	options: &[(T, &str)],
	get: Get<T>,
	set: Set<T>,
) {
	let current = get(&app.session.settings);
	let ctl = row(app, sec, label, hint);
	let ui = &mut app.ui;
	let seg = ui!(ui, ctl => <div class="kp-seg" role="radiogroup"/>).root;
	for &(value, name) in options {
		ui!(ui, seg =>
			<button class:on={value == current} role="radio"
				on:click={move |app: &mut Kraken, ev: &mut Event| {
					if let Some(seg) = app.ui.closest(ev.current, ".kp-seg") {
						for b in app.ui.children(seg).to_vec() {
							app.ui.toggle_class(b, "on", b == ev.current);
						}
					}
					set(&mut app.session.settings, value);
					save(app);
				}}>{name.to_owned()}</button>
		);
	}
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

/// A row of buttons; returns the slot.
fn actions(app: &mut Kraken, sec: NodeId, label: &str, hint: &str) -> NodeId {
	let ctl = row(app, sec, label, hint);
	app.ui.add_class(ctl, "acts");
	ctl
}

#[cfg(test)]
mod tests {
	use super::{Page, Steps, step_label};

	#[test]
	fn pages_round_trip_their_slugs_and_group() {
		for page in Page::ALL {
			assert_eq!(Page::from_slug(page.slug()), Some(page));
		}
		let repo: Vec<_> = Page::ALL.into_iter().filter(|p| p.repo()).collect();
		assert_eq!(repo, [Page::Encoding, Page::Gitflow, Page::Lfs, Page::Sparse]);
		assert_eq!(Page::from_slug("nope"), None);
	}

	#[test]
	fn stepper_labels_name_the_minimum() {
		let steps = Steps { min: 0, max: 60, step: 1, unit: "min", zero: Some("Off") };
		assert_eq!(step_label(0, &steps), "Off");
		assert_eq!(step_label(5, &steps), "5 min");
		let plain = Steps { min: 8, max: 24, step: 1, unit: "", zero: None };
		assert_eq!(step_label(8, &plain), "8");
	}
}
