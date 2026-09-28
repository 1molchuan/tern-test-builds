//! The repository dock: the kit [`Dock`] listing the open tabs, one mark per
//! repository (a new tab shows the Kraken mark) at the window's left edge.
//!
//! Each mark's pip says what the repository wants: its changed-path count
//! (`--ink-pen`), else how far it is behind its upstream (`↓N`, accent), else
//! a live dot while an operation runs. The title spells it out with the
//! branch and the switch key (`stencil · main · 3 changes  ⌘1`). Click or
//! ⌘1–9 switches, middle-click closes, right-click offers copy path / close,
//! drag reorders; `+` opens the repository menu ([`repo_menu`]: new tab,
//! open, clone, create, recents), shared with the topbar's switcher.

use stencil_icons::Icon;
use stencil_kit::{Dock, DockHandle, DockItem, DockPip, MenuItem};
use stencil_ui::Component;

use super::{Kraken, dialog::Form, fmt, menus};
use crate::{
	git::model::{Head, short},
	session::Tab,
};

/// The mounted dock and what it last showed.
#[derive(Default)]
pub struct DockView {
	/// The kit dock.
	handle: Option<DockHandle>,
	/// The items and active id last shown.
	shown:  Option<(Vec<DockItem>, String)>,
}

/// Mounts the dock under `<body>` (call before the sidebar, so it comes
/// first in reading order).
pub fn mount(app: &mut Kraken) {
	let body = app.ui.body();
	let dock = Dock::<Kraken>::new("Repositories")
		.keys("⌘")
		.add("Add a repository", "")
		.on_select(|app: &mut Kraken, id| {
			if let Some(at) = index(app, id) {
				app.session.select_tab(at);
				app.render();
			}
		})
		.on_close(|app: &mut Kraken, id| {
			if let Some(at) = index(app, id) {
				app.session.close_tab(at);
				app.render();
			}
		})
		.on_move(|app: &mut Kraken, id, to| {
			if let Some(at) = index(app, id) {
				app.session.move_tab(at, to);
				app.render();
			}
		})
		.on_menu(tab_menu)
		.on_add(|app: &mut Kraken, anchor| {
			let r = app.ui.rect(anchor);
			let items = repo_menu(app);
			menus::open_at(app, r.x + r.w + 8.0, r.y, items);
		});
	app.dock.handle = Some(Component::mount(dock, &mut app.ui, body));
}

/// Shows the session's tabs when they changed.
pub fn sync(app: &mut Kraken) {
	let items: Vec<DockItem> = app.session.tabs.iter().map(item).collect();
	let active = app.session.tab().id.to_string();
	if app
		.dock
		.shown
		.as_ref()
		.is_some_and(|(shown, on)| *shown == items && *on == active)
	{
		return;
	}
	if let Some(handle) = &app.dock.handle {
		handle.set_items(&mut app.ui, &items, Some(&active));
	}
	app.dock.shown = Some((items, active));
}

/// The index of the tab whose id is `id`.
fn index(app: &Kraken, id: &str) -> Option<usize> {
	let id: u64 = id.parse().ok()?;
	app.session.tabs.iter().position(|t| t.id == id)
}

/// What a repository wants, in order: changed paths, then commits to pull,
/// then a running operation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TabStatus<'a> {
	/// Changed working-tree paths.
	pub changes: usize,
	/// Commits the upstream has that HEAD lacks.
	pub behind:  u32,
	/// The first running operation's label.
	pub running: Option<&'a str>,
}

impl<'a> TabStatus<'a> {
	/// The status of `tab` (all clear for a new tab).
	pub fn of(tab: &'a Tab) -> Self {
		tab.repo.as_ref().map_or_else(Self::default, |repo| Self {
			changes: repo.snap.working.files.len(),
			behind:  repo
				.snap
				.branches
				.iter()
				.find(|b| b.current)
				.map_or(0, |b| b.behind),
			running: repo.running.first().map(|p| p.label.as_str()),
		})
	}

	/// The mark's pip: the change count (`99+` past 99), else `↓N`, else a
	/// live dot.
	pub fn pip(self) -> DockPip {
		if self.changes > 0 {
			let n = if self.changes > 99 {
				String::from("99+")
			} else {
				self.changes.to_string()
			};
			DockPip::Attention(n)
		} else if self.behind > 0 {
			DockPip::Accent(format!("↓{}", self.behind))
		} else if self.running.is_some() {
			DockPip::Live
		} else {
			DockPip::None
		}
	}

	/// Every fact, for the title: `3 changes · 2 behind · Fetching…`.
	fn words(self) -> Vec<String> {
		let mut words = Vec::new();
		if self.changes > 0 {
			words.push(fmt::count(self.changes, "change", "changes"));
		}
		if self.behind > 0 {
			words.push(format!("{} behind", self.behind));
		}
		if let Some(label) = self.running {
			words.push(label.to_owned());
		}
		words
	}
}

/// The dock item for `tab`.
fn item(tab: &Tab) -> DockItem {
	let id = tab.id.to_string();
	let Some(repo) = &tab.repo else {
		return DockItem::new(id, tab.title())
			.icon(Icon::Kraken)
			.detail("open, clone or create a repository");
	};
	let status = TabStatus::of(tab);
	let head = match &repo.snap.head {
		Head::Branch { name, .. } => name.clone(),
		Head::Detached { oid } => short(oid).to_owned(),
	};
	let mut detail = vec![head];
	detail.extend(status.words());
	DockItem::new(id, repo.snap.name.clone())
		.detail(detail.join(" · "))
		.pip(status.pip())
}

/// A mark's context menu: copy the repository's path, close the tab.
fn tab_menu(app: &mut Kraken, id: &str, x: f32, y: f32) {
	let Some(at) = index(app, id) else {
		return;
	};
	let mut items = Vec::new();
	if let Some(root) = app.session.tabs[at]
		.repo
		.as_ref()
		.map(|r| r.root.display().to_string())
	{
		items.push(
			MenuItem::new("Copy path")
				.lead(Icon::Copy)
				.on_click(move |app: &mut Kraken| menus::copy(app, &root)),
		);
		items.push(MenuItem::separator());
	}
	let tab = app.session.tabs[at].id;
	let close = MenuItem::new("Close tab").lead(Icon::X);
	let close = if at == app.session.active {
		close.sub("⌘W")
	} else {
		close
	};
	items.push(close.on_click(move |app: &mut Kraken| {
		if let Some(at) = app.session.tabs.iter().position(|t| t.id == tab) {
			app.session.close_tab(at);
			app.render();
		}
	}));
	menus::open_at(app, x, y, items);
}

/// The repository menu (dock `+`, topbar switcher): a new tab, open / clone
/// / create, and the recent repositories not already open.
pub fn repo_menu(app: &Kraken) -> Vec<MenuItem<Kraken>> {
	let mut items = vec![
		MenuItem::new("New tab")
			.lead(Icon::Plus)
			.sub("⌘T")
			.on_click(|app: &mut Kraken| {
				app.session.new_tab();
				app.render();
			}),
		MenuItem::separator(),
		MenuItem::new("Open repository…")
			.lead(Icon::Folder)
			.sub("⌘O")
			.on_click(|app: &mut Kraken| super::dialog::open(app, Form::OpenRepo)),
		MenuItem::new("Clone…")
			.lead(Icon::Download)
			.on_click(|app: &mut Kraken| super::dialog::open(app, Form::Clone)),
		MenuItem::new("Create repository…")
			.lead(Icon::Plus)
			.on_click(|app: &mut Kraken| super::dialog::open(app, Form::InitRepo)),
	];
	let open = |path: &std::path::Path| {
		app.session
			.tabs
			.iter()
			.any(|t| t.repo.as_ref().is_some_and(|r| r.root == path))
	};
	let recent: Vec<_> = app
		.session
		.settings
		.recent
		.iter()
		.filter(|r| !open(&r.path))
		.take(6)
		.cloned()
		.collect();
	if !recent.is_empty() {
		items.push(MenuItem::separator());
		for r in recent {
			let path = r.path.clone();
			items.push(
				MenuItem::new(r.name)
					.lead(Icon::History)
					.on_click(move |app: &mut Kraken| super::welcome::open_path(app, &path)),
			);
		}
	}
	items
}
