//! The terminal drawer: the active tab's shell under the graph column.
//!
//! A header (title, working directory, grid size, restart, hide) over a
//! [`stencil_termview::Grid`], which draws the terminal and routes keys,
//! text, the mouse and the wheel back to the shell. The drawer mounts one
//! grid and shows whichever tab is active in it: [`sync`] resets it when the
//! tab (or its shell) changes, and [`TermHost::grid`] hands out that grid
//! with the active tab's terminal whatever id it is asked for.

use stencil_icons::Icon;
use stencil_kit::MenuItem;
use stencil_term::Terminal;
use stencil_termview::{Grid, GridMenu, GridMut, TermHost};
use stencil_ui::{Key, KeyPress, Modifiers, NodeId, ui};

use super::{Kraken, menus};

/// The mounted terminal drawer.
#[derive(Default)]
pub struct TermView {
	/// `.kt`.
	root:  NodeId,
	/// Header title.
	title: NodeId,
	/// Header working directory.
	cwd:   NodeId,
	/// Header grid size.
	size:  NodeId,
	/// The grid showing the active tab's terminal.
	grid:  Grid,
	/// The tab id and whether it had a terminal when last drawn.
	key:   Option<(u64, bool)>,
	/// The drawer showed at the last sync.
	open:  bool,
}

/// The drawer's single grid serves every tab: whatever `id` the grid's
/// handlers pass, it is the drawer grid with the active tab's terminal
/// ([`sync`] resets it when the active tab changes).
impl TermHost for Kraken {
	fn grid(&mut self, _id: u64) -> Option<GridMut<'_, Self>> {
		Some(GridMut {
			ui:   &mut self.ui,
			grid: &mut self.terminal.grid,
			term: self.session.tab_mut().term.as_mut(),
		})
	}

	fn grid_menu(&mut self, _id: u64, menu: GridMenu) {
		context_menu(self, menu.x, menu.y, menu.selected);
	}

	/// ⌃\` toggles the drawer.
	fn grid_keeps(&self, press: &KeyPress) -> bool {
		press.key == Key::Char('`') && press.mods.ctrl
	}

	/// Through the window's system integration (a failure becomes a note).
	fn open_url(&mut self, _id: u64, url: &str, _mods: Modifiers) {
		self.system.open_url(url);
	}
}

/// Mounts the drawer's header and grid (after the shell's resize grip).
pub fn mount(app: &mut Kraken) {
	let drawer = app.regions.drawer;
	let ui = &mut app.ui;
	let r = ui!(ui, drawer =>
		<div class="kt">
			<header class="kt-head">
				<span class="kt-mark"><i:terminal/></span>
				<span ref=title class="kt-title"/>
				<span ref=cwd class="kt-cwd"/>
				<span class="kt-sp"/>
				<span ref=size class="kt-size"/>
				<button class="icon-btn kt-btn" title="Restart shell" aria-label="Restart shell"
					on:click={|app: &mut Kraken, _| restart(app)}><i:rewind/></button>
				<button class="icon-btn kt-btn" title="Hide terminal  ⌃`" aria-label="Hide terminal"
					on:click={|app: &mut Kraken, _| hide(app)}><i:x/></button>
			</header>
			<div ref=body class="kt-body">
				<div class="kt-idle">
					<i:terminal/>
					<span>"The shell is not running"</span>
					<button class="btn sm" on:click={|app: &mut Kraken, _| restart(app)}>"Start shell"</button>
				</div>
			</div>
		</div>
	);
	let grid = Grid::mount(ui, r.body, 0);
	app.terminal = TermView {
		root: r.root,
		title: r.title,
		cwd: r.cwd,
		size: r.size,
		grid,
		..TermView::default()
	};
}

/// Syncs the drawer with the active tab's terminal: resets on tab or shell
/// changes, focuses the input when the drawer opens, fits the grid to the
/// drawer and redraws the header and what changed.
pub fn sync(app: &mut Kraken) {
	let tab = app.session.tab();
	let key = (tab.id, tab.term.is_some());
	if !tab.term_open {
		if app.terminal.open {
			app.terminal.open = false;
			if app.terminal.grid.focused(&app.ui) {
				app.ui.blur();
			}
		}
		return;
	}
	if app.terminal.key != Some(key) {
		app.terminal.grid.reset(&mut app.ui);
		app.terminal.key = Some(key);
	}
	app.ui.toggle_class(app.terminal.root, "idle", !key.1);
	if !app.terminal.open {
		app.terminal.open = true;
		focus(app);
	}
	let cwd = working_dir(app);
	let font = app.session.settings.terminal_font_size;
	let Kraken { ui, session, terminal: v, .. } = app;
	let Some(term) = session.tab_mut().term.as_mut() else {
		return;
	};
	v.grid.set_font(font);
	v.grid.fit(ui, term);
	v.grid.draw(ui, term);
	let (title, place) = titles(term, &cwd);
	let screen = term.screen();
	ui.set_text(v.title, &title);
	ui.set_text(v.cwd, &place);
	ui.set_text(v.size, &format!("{} × {}", screen.cols(), screen.rows()));
}

/// Follows drawer resizes, shows IME composition, reports focus and blinks
/// the cursor; returns whether frames are needed.
pub fn tick(app: &mut Kraken, _now_ms: f64) -> bool {
	if !app.terminal.open {
		return false;
	}
	let Kraken { ui, session, terminal, focused, .. } = app;
	terminal
		.grid
		.tick(ui, session.tab_mut().term.as_mut(), *focused)
}

/// Gives the terminal keyboard focus.
pub fn focus(app: &mut Kraken) {
	app.terminal.grid.focus(&mut app.ui);
}

/// Restarts the active tab's shell.
fn restart(app: &mut Kraken) {
	app.session.restart_terminal();
	app.terminal.key = None;
	app.render();
	focus(app);
}

/// Hides the drawer (the shell keeps running).
fn hide(app: &mut Kraken) {
	app.session.set_terminal(false);
	app.render();
}

/// The header title and working-directory label: the program's title
/// (OSC 0/2) when it set one, else the shell's name and the directory it
/// started in.
fn titles(term: &Terminal, cwd: &str) -> (String, String) {
	let title = term.title().trim();
	if !title.is_empty() {
		return (title.to_owned(), String::new());
	}
	let shell = std::env::var("SHELL").ok();
	let name = shell
		.as_deref()
		.and_then(|s| s.rsplit(['/', '\\']).next())
		.filter(|s| !s.is_empty())
		.unwrap_or(if cfg!(windows) { "cmd" } else { "sh" });
	(name.to_owned(), cwd.to_owned())
}

/// Where the shell started (the repository root, else home), `~`-abbreviated.
fn working_dir(app: &Kraken) -> String {
	let home = stencil_platform::user::home();
	let dir = app
		.session
		.repo()
		.map(|r| r.root.clone())
		.or_else(|| home.clone());
	let Some(dir) = dir else {
		return String::new();
	};
	if let Some(rest) = home.as_deref().and_then(|h| dir.strip_prefix(h).ok()) {
		if rest.as_os_str().is_empty() {
			return String::from("~");
		}
		return format!("~/{}", rest.display());
	}
	dir.display().to_string()
}

/// The grid's context menu: copy (when text is `selected`), restart, hide.
fn context_menu(app: &mut Kraken, x: f32, y: f32, selected: bool) {
	let mut items = Vec::new();
	if selected {
		items.push(
			MenuItem::new("Copy")
				.lead(Icon::Copy)
				.on_click(|app: &mut Kraken| {
					let Kraken { ui, session, terminal, .. } = app;
					terminal.grid.copy(ui, session.tab().term.as_ref());
				}),
		);
		items.push(MenuItem::separator());
	}
	items.push(
		MenuItem::new("Restart shell")
			.lead(Icon::Rewind)
			.on_click(restart),
	);
	items.push(MenuItem::new("Hide terminal").lead(Icon::X).on_click(hide));
	menus::open_at(app, x, y, items);
}
