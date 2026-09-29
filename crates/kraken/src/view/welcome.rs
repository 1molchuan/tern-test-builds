//! The welcome screen: what a tab without a repository shows.
//!
//! A centered composition: the Kraken mark in a soft pulsing ring, the
//! headline, three action tiles (open, clone, create — each opening its
//! form dialog, with its shortcut), a progress line while a clone or init
//! runs, and the recent repositories (name, folder, when last opened; a
//! click opens, × forgets). Keyboard hints close the page.

use std::path::{Path, PathBuf};

use stencil_icons::Icon;
use stencil_ui::{Event, NodeId, ui};

use super::{
	Kraken,
	dialog::{self, Form},
	fmt, pathpick,
};

/// One recent repository as shown.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
	/// Display name.
	name:   String,
	/// Worktree root.
	path:   PathBuf,
	/// Last opened, epoch milliseconds.
	opened: i64,
	/// The folder still exists.
	exists: bool,
}

/// What the screen last showed.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Shown {
	/// Recent repositories.
	recent:   Vec<Row>,
	/// The clone or init in progress.
	creating: Option<String>,
}

/// The mounted welcome screen.
#[derive(Default)]
pub struct Welcome {
	/// `.kw`, the page root.
	root:  NodeId,
	/// The centered column.
	inner: NodeId,
	/// What it last showed (`None` while hidden).
	shown: Option<Shown>,
}

/// An action tile: icon, label, description, shortcut keys, action.
type Tile = (Icon, &'static str, &'static str, &'static [&'static str], fn(&mut Kraken));

/// Mounts the (hidden) welcome root into the page region.
pub fn mount(app: &mut Kraken) {
	let page = app.regions.page;
	let ui = &mut app.ui;
	let r = ui!(ui, page => <div class="kw"><div ref=inner class="kw-inner"/></div>);
	app.welcome.root = r.root;
	app.welcome.inner = r.inner;
}

/// Shows the screen on repository-less tabs and rebuilds it when the
/// recent list or the progress line changed.
pub fn sync(app: &mut Kraken) {
	let visible = app.session.repo().is_none() && !super::prefs::is_open(app);
	let root = app.welcome.root;
	app.ui.toggle_class(root, "on", visible);
	if !visible {
		app.welcome.shown = None;
		return;
	}
	let next = Shown {
		recent:   app
			.session
			.settings
			.recent
			.iter()
			.map(|r| Row {
				name:   r.name.clone(),
				path:   r.path.clone(),
				opened: r.opened,
				exists: r.path.is_dir(),
			})
			.collect(),
		creating: app.session.creating.clone(),
	};
	if app.welcome.shown.as_ref() == Some(&next) {
		return;
	}
	build(app, &next);
	app.welcome.shown = Some(next);
}

/// Rebuilds the column.
fn build(app: &mut Kraken, shown: &Shown) {
	let inner = app.welcome.inner;
	let arrive = app.welcome.shown.is_none();
	let ui = &mut app.ui;
	ui.clear_children(inner);
	ui.toggle_class(inner, "arrive", arrive);
	ui!(ui, inner =>
		<div class="kw-hero">
			<div class="kw-ring"><i class="r1"/><i class="r2"/><i:kraken/></div>
			<h1 class="kw-title">"Open a repository"</h1>
			<p class="kw-lead">"Kraken works on git repositories on this machine. Open one, clone one, or start a new one."</p>
		</div>
	);
	let tiles = ui!(ui, inner => <div class="kw-tiles"/>).root;
	let actions: [Tile; 3] = [
		(Icon::Folder, "Open…", "A folder inside a git worktree", &["⌘", "O"], |app| {
			dialog::open(app, Form::OpenRepo);
		}),
		(Icon::Download, "Clone…", "From GitHub, Gitea or any URL", &["⇧", "⌘", "O"], |app| {
			dialog::open(app, Form::Clone);
		}),
		(Icon::Plus, "Create…", "Start a new repository", &["⇧", "⌘", "N"], |app| {
			dialog::open(app, Form::InitRepo);
		}),
	];
	for (icon, label, desc, keys, act) in actions {
		let r = ui!(ui, tiles =>
			<button class="kw-tile" on:click={move |app: &mut Kraken, _| act(app)}>
				<span class="kw-tile-ic">{icon}</span>
				<span class="kw-tile-t">{label}</span>
				<span class="kw-tile-d">{desc}</span>
				<span ref=keys class="kbds"/>
			</button>
		);
		for key in keys {
			ui!(ui, r.keys => <span class="kbd">{*key}</span>);
		}
	}
	if let Some(label) = &shown.creating {
		ui!(ui, inner => <div class="kw-busy"><i class="kw-spin"/><span>{label.clone()}</span><span class="dim">"…"</span></div>);
	}
	recent(app, inner, &shown.recent);
	let ui = &mut app.ui;
	ui!(ui, inner =>
		<div class="kw-foot">
			<span><span class="kbds"><span class="kbd">"⌘"</span><span class="kbd">"K"</span></span>"Search or run"</span>
			<span><span class="kbds"><span class="kbd">"⌘"</span><span class="kbd">"T"</span></span>"New tab"</span>
			<span><span class="kbds"><span class="kbd">"⌘"</span><span class="kbd">","</span></span>"Preferences"</span>
		</div>
	);
}

/// The recent repositories list.
fn recent(app: &mut Kraken, inner: NodeId, rows: &[Row]) {
	let now = fmt::now();
	let home = stencil_platform::user::home();
	let ui = &mut app.ui;
	let sec = ui!(ui, inner =>
		<section class="kw-recent">
			<div class="kw-sec-head"><span>"Recent"</span><span class="n mono">{rows.len().to_string()}</span></div>
			<div ref=list class="kw-list"/>
		</section>
	);
	if rows.is_empty() {
		ui!(ui, sec.list => <div class="kw-empty"><i:history/><span>"Repositories you open show up here."</span></div>);
		return;
	}
	for row in rows {
		let (open, forget) = (row.path.clone(), row.path.clone());
		let dir = row
			.path
			.parent()
			.map(|p| pathpick::tilde(p, home.as_deref()))
			.unwrap_or_default();
		let when = if row.exists {
			fmt::ago(row.opened / 1000, now)
		} else {
			String::from("missing")
		};
		let r = ui!(ui, sec.list =>
			<div class="kw-row" class:missing={!row.exists} title={row.path.display().to_string()}
				on:click={move |app: &mut Kraken, _| open_path(app, &open)}>
				<span ref=av class="kw-av">{stencil_kit::initials(&row.name)}</span>
				<span class="kw-nm">{row.name.clone()}</span>
				<span class="kw-dir mono">{dir}</span>
				<span class="kw-when mono">{when}</span>
				<button class="icon-btn kw-x" title="Remove from recent"
					on:click={move |app: &mut Kraken, ev: &mut Event| {
						ev.stop();
						forget_path(app, &forget);
					}}><i:x/></button>
			</div>
		);
		ui.set_style_prop(r.av, "background", &stencil_kit::avatar_background(&row.name));
	}
}

/// Removes `path` from the recent repositories.
fn forget_path(app: &mut Kraken, path: &Path) {
	app.session.settings.recent.retain(|r| r.path != path);
	app.session.save_settings();
	app.render();
}

/// Opens the repository at `path` (noting failures).
pub fn open_path(app: &mut Kraken, path: &Path) {
	if let Err(error) = app.session.open(path) {
		app.session
			.notes
			.push(crate::session::notes::Level::Error, "Could not open", error);
	}
	app.render();
}
