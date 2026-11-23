//! The window half of plugins: one Luau VM per plugin with a `window` entry,
//! on the UI thread ([`Window`], `Tern.plugins`).
//!
//! Loading runs each entry, whose `tern.command`, `tern.bind`,
//! `tern.override`, `tern.route`, `tern.chrome`, `tern.css`, `tern.on` and
//! `tern.carly` calls fill the plugin's handler tables. Every call that hands a
//! handler a `cx` goes through [`with`], which takes the runtime out of the
//! window for the call's duration: a handler that reaches a hook path again (an
//! override running the built-in command through `cx:command`) finds no
//! plugins there and runs Tern's own behavior, which is what keeps
//! overrides and routes from recursing.
//!
//! Budgets: chrome formatters (widgets' `render` among them) and `available`
//! 4 ms, everything else 50 ms
//! ([`stencil_plugins::vm::Vm::call`]); a failure becomes an error toast
//! "Plugin <name>: <hook> failed" with the error's first line.

use std::{
	cell::RefCell,
	collections::HashMap,
	hash::Hash,
	path::PathBuf,
	rc::Rc,
	time::{Duration, Instant},
};

use mlua::{Function, Lua, MultiValue, Table, Value};
use stencil_kit::ToastLevel;
use stencil_plugins::{
	catalog::{Entry, Problem, Status},
	clock::Clock,
	manifest::{self, Package, Paths},
	vm::{self, Children, Context, Failure, Setup, Vm},
	watch::Watcher,
	widget::{self, WidgetView},
};
use stencil_ui::Ui;

use super::{
	Command, Decision, Event, FilesButton, FilesInput, Formatters, LinkRequest, OpenRequest,
	PaneInput, Segment, StatusSource, TabInput, WidgetDecl, WinInput, cx, ops::lua_id,
};
use crate::{session::Toast, view::Tern};

pub mod carly;
mod secrets;

/// The budget of a chrome formatter or an `available` check.
const FORMATTER: Duration = Duration::from_millis(4);
/// The budget of every other window call.
const CALL: Duration = Context::Window.budget();
/// Most inputs a formatter's cache keeps before it starts over.
const CACHE_MAX: usize = 256;
/// The `tern.on` names the window context knows.
const EVENTS: [&str; 20] = [
	"window_start",
	"canvas_action",
	"canvas_resized",
	"widget_action",
	"budget",
	"agent_state",
	"focus",
	"pane_created",
	"pane_closed",
	"tab_created",
	"tab_closed",
	"command_started",
	"command_finished",
	"cwd",
	"title",
	"agent_finished",
	"float_moved",
	"session_ended",
	"process_exit",
	"unload",
];

/// The window half of this machine's plugins (`Tern.plugins`). The default
/// has none; it is also what stands in while a call has the runtime out
/// ([`with`]).
#[derive(Default)]
pub struct Window {
	/// The plugins with a window entry that loaded, by id.
	plugins:       Vec<WindowPlugin>,
	/// Every local plugin with its status here.
	entries:       Vec<Entry>,
	/// Directory entries that are not usable plugins.
	problems:      Vec<Problem>,
	/// The window entries that failed to load (id, error): a reload with
	/// the same failures does not toast them again.
	failed:        Vec<(String, String)>,
	/// The keymap's plugin layer: chord, action name.
	binds:         Vec<(String, String)>,
	/// The plugins' palette rows.
	commands:      Vec<Command>,
	/// The plugins' Files pane header buttons.
	files:         Vec<FilesButton>,
	/// Which chrome formatters exist.
	formatters:    Formatters,
	/// `tern.chrome.program_icon` choices, the first plugin's for a key
	/// (plugin id order); the session wears them ([`settle`]).
	program_icons: Vec<(String, stencil_tern_icons::Icon)>,
	/// The style sheets installed (`plugin:local:<id>:<name>`).
	sheets:        Vec<String>,
	/// Bumped on every (re)load and registration change.
	version:       u64,
	/// Loaded (the placeholder of [`with`] is not).
	live:          bool,
	/// The window settled and `window_start` ran.
	settled:       bool,
	/// A plugin called `tern.chrome.refresh`: the caches are dropped and the
	/// chrome redraws once a call that may render returns ([`with`]).
	redraw:        bool,
	/// The plugins whose `window_start` handlers ran (a reload doesn't run
	/// them again; a plugin new since does).
	started:       Vec<String>,
	/// A reload was asked while the runtime was out: [`with`] or [`poll`]
	/// runs it.
	reload_asked:  bool,
	/// User questions queued while a plugin handler has the runtime out.
	carly_asks:    Vec<String>,
	/// Watches the plugins directory (none for ephemeral sessions).
	watcher:       Option<Watcher>,
	/// The window's wake, once it exists: timers, processes and the
	/// watcher call it from other threads.
	wake:          stencil_thread::Later,
	/// `tern.chrome.tab_title` results by input.
	tab_titles:    RefCell<HashMap<TabInput, Option<String>>>,
	/// `tern.chrome.window_title` results by input.
	win_titles:    RefCell<HashMap<WinInput, Option<String>>>,
	/// `tern.chrome.status` results by input.
	statuses:      RefCell<HashMap<PaneInput, Vec<Segment>>>,
	/// The plugins' `tern.chrome.widget` widgets, by plugin id then
	/// registration order.
	widgets:       Vec<WidgetDecl>,
	/// Their renders by input.
	widget_views:  RefCell<WidgetViews>,
	/// Formatter failures waiting to be toasted ([`poll`]).
	failures:      RefCell<Vec<Toast>>,
	/// Each agent's state at the last look, while a plugin listens to
	/// `agent_state` ([`agent_states`]).
	agents:        Option<HashMap<u64, &'static str>>,
	/// When agents' states were last looked at.
	agents_at:     Option<Instant>,
	/// A look put off to then (the last was too recent).
	agents_due:    Option<Instant>,
	/// Each plugin's `tern.process.run` children, kept across reloads: one
	/// that ends after its VM is gone reaches the new VM's `process_exit`
	/// handlers.
	children:      HashMap<String, Children>,
}

/// One loaded plugin's window half.
struct WindowPlugin {
	/// Its VM.
	vm:       Vm,
	/// Its package directory (its sheets' `url()`s resolve there).
	dir:      PathBuf,
	/// What its entry registered.
	handlers: Rc<RefCell<Handlers>>,
}

/// What a plugin's window entry registered.
#[derive(Default)]
struct Handlers {
	/// `tern.command` rows.
	commands:      Vec<Def>,
	/// `tern.bind` and `keys`: chord, action name.
	binds:         Vec<(String, String)>,
	/// Function binds, `plugin.<id>.bind.<n>` naming the `n`th.
	funcs:         Vec<Function>,
	/// `tern.override`: command id, handler.
	overrides:     Vec<(String, Function)>,
	/// `tern.route.open` handlers.
	open:          Vec<Function>,
	/// `tern.route.link` handlers.
	link:          Vec<Function>,
	/// `tern.chrome.tab_title`.
	tab_title:     Option<Function>,
	/// `tern.chrome.window_title`.
	window_title:  Option<Function>,
	/// `tern.chrome.status`.
	status:        Option<Function>,
	/// `tern.chrome.widget` widgets, in registration order.
	widgets:       Vec<widget::Spec>,
	/// `tern.chrome.program_icon`: program key or command name
	/// (lowercase), icon.
	program_icons: Vec<(String, stencil_tern_icons::Icon)>,
	/// `tern.files.button` buttons.
	files:         Vec<ButtonDef>,
	/// `tern.on`: event name, handler.
	events:        Vec<(String, Function)>,
	/// Carly's documented exports.
	carly_exports: Vec<carly::Export>,
	/// Carly's request context provider.
	carly_context: Option<Function>,
	/// Cross-VM exports awaiting a callback.
	carly_pending: Vec<carly::Pending>,
	/// `tern.css` sheets not installed yet: name, source.
	sheets:        Vec<(String, String)>,
	/// Rows, binds, formatters or widgets changed since the window last read
	/// them.
	changed:       bool,
	/// `tern.chrome.refresh` was called since the window last read it.
	refresh:       bool,
	/// One of this plugin's formatters runs now (`tern.chrome.refresh`
	/// refuses: it would run the formatter again on every frame).
	formatting:    bool,
}

/// A `tern.command` row.
struct Def {
	/// Its id within the plugin.
	id:        String,
	/// Its label.
	title:     String,
	/// Its icon's name.
	icon:      String,
	/// Its palette group.
	group:     String,
	/// Whether it shows now.
	available: Option<Function>,
	/// What it does.
	run:       Function,
}

/// Plugin widgets' renders, each widget named by its index in
/// [`Window::widgets`]: with no pane focused, and by focused pane.
#[derive(Default)]
struct WidgetViews {
	/// With no pane focused.
	idle:  HashMap<usize, Option<WidgetView>>,
	/// By the focused pane.
	panes: HashMap<PaneInput, HashMap<usize, Option<WidgetView>>>,
}

/// A `tern.files.button` button.
struct ButtonDef {
	/// Its id within the plugin.
	id:    String,
	/// Its tooltip.
	title: String,
	/// Its icon's name.
	icon:  String,
	/// What a click runs.
	run:   Function,
}

impl Window {
	/// Bumps on every (re)load and whenever a plugin registers anew: the
	/// keymap, palette, CSS and chrome caches compare it.
	pub const fn version(&self) -> u64 {
		self.version
	}

	/// The keymap's plugin layer: chord, action name.
	pub fn binds(&self) -> &[(String, String)] {
		&self.binds
	}

	/// The plugins' palette rows (before their `available` checks).
	pub fn commands(&self) -> &[Command] {
		&self.commands
	}

	/// The plugins' Files pane header buttons, in plugin order.
	pub fn files_buttons(&self) -> &[FilesButton] {
		&self.files
	}

	/// This window's local plugins with their status and the window hooks
	/// paused now (Preferences › Plugins).
	pub fn loaded(&self) -> Vec<Entry> {
		let mut entries = self.entries.clone();
		for entry in &mut entries {
			if let Some(p) = self.plugins.iter().find(|p| p.vm.id() == entry.id) {
				entry.paused = p.vm.paused();
			}
		}
		entries
	}

	/// Plugins directory entries that are not usable plugins, and why.
	pub fn problems(&self) -> &[Problem] {
		&self.problems
	}

	/// Which chrome formatters the plugins registered.
	pub const fn formatters(&self) -> Formatters {
		self.formatters
	}

	/// Whether the window settled and `window_start` ran.
	pub const fn settled(&self) -> bool {
		self.settled
	}

	/// Tab `tab`'s title from the first plugin whose `tern.chrome.tab_title`
	/// gives one; computed once per distinct input until a reload,
	/// registration or `tern.chrome.refresh`.
	pub fn tab_title(&self, tab: &TabInput) -> Option<String> {
		if !self.formatters.tab {
			return None;
		}
		cached(&self.tab_titles, tab, || {
			self.plugins.iter().find_map(|p| {
				let func = p.handlers.borrow().tab_title.clone()?;
				self
					.format(p, "tab_title", &func, |lua| tab_table(lua, tab), title)
					.flatten()
			})
		})
	}

	/// The window's title from the first plugin whose
	/// `tern.chrome.window_title` gives one; cached as [`Self::tab_title`]
	/// is.
	pub fn window_title(&self, win: &WinInput) -> Option<String> {
		if !self.formatters.window {
			return None;
		}
		cached(&self.win_titles, win, || {
			self.plugins.iter().find_map(|p| {
				let func = p.handlers.borrow().window_title.clone()?;
				self
					.format(p, "window_title", &func, |lua| win_table(lua, win), title)
					.flatten()
			})
		})
	}

	/// Every plugin's status segments (the `status` widget's) for the
	/// focused pane `pane`, in plugin order; cached as [`Self::tab_title`]
	/// is.
	pub fn status(&self, pane: &PaneInput) -> Vec<Segment> {
		if !self.formatters.status {
			return Vec::new();
		}
		cached(&self.statuses, pane, || {
			self
				.plugins
				.iter()
				.flat_map(|p| {
					let Some(func) = p.handlers.borrow().status.clone() else {
						return Vec::new();
					};
					self
						.format(
							p,
							"status",
							&func,
							|lua| pane_value(lua, pane, &pane.value()),
							|_, v| segments(p.vm.id(), v),
						)
						.unwrap_or_default()
				})
				.collect()
		})
	}

	/// The plugins with a `tern.chrome.status` formatter, in plugin order
	/// (the order of [`Self::status`]'s segments).
	pub fn status_sources(&self) -> Vec<StatusSource> {
		self
			.plugins
			.iter()
			.filter(|p| p.handlers.borrow().status.is_some())
			.map(|p| {
				let id = p.vm.id();
				let entry = self.entries.iter().find(|e| e.id == id);
				StatusSource {
					id:     id.to_owned(),
					name:   entry.map_or_else(|| id.to_owned(), |e| e.name.clone()),
					icon:   entry
						.map(|e| e.icon.clone())
						.filter(|icon| !icon.is_empty()),
					paused: p.vm.paused().iter().any(|hook| hook == "status"),
				}
			})
			.collect()
	}

	/// Every widget the plugins offer, by plugin id then registration order.
	pub fn widgets(&self) -> Vec<WidgetDecl> {
		self.widgets.clone()
	}

	/// Whether plugin `plugin`'s window half offers widget `widget`.
	pub fn offers(&self, plugin: &str, widget: &str) -> bool {
		self
			.widgets
			.iter()
			.any(|w| w.plugin == plugin && w.id == widget)
	}

	/// Plugin `plugin`'s widget `widget` rendered for `pane` (None: no pane
	/// focused); None when it is not registered or its render returns nil
	/// or fails. Cached as [`Self::tab_title`] is.
	pub fn widget(
		&self,
		plugin: &str,
		widget: &str,
		pane: Option<&PaneInput>,
	) -> Option<WidgetView> {
		let at = self
			.widgets
			.iter()
			.position(|w| w.plugin == plugin && w.id == widget)?;
		{
			let views = self.widget_views.borrow();
			let seen = match pane {
				None => views.idle.get(&at),
				Some(pane) => views.panes.get(pane).and_then(|by| by.get(&at)),
			};
			if let Some(view) = seen {
				return view.clone();
			}
		}
		let view = self.render(plugin, widget, pane);
		let mut views = self.widget_views.borrow_mut();
		let by = match pane {
			None => &mut views.idle,
			Some(pane) => {
				if !views.panes.contains_key(pane) && views.panes.len() >= CACHE_MAX {
					views.panes.clear();
				}
				views.panes.entry(pane.clone()).or_default()
			},
		};
		by.insert(at, view.clone());
		view
	}

	/// Runs plugin `plugin`'s widget `widget`'s `render` for `pane`.
	fn render(&self, plugin: &str, widget: &str, pane: Option<&PaneInput>) -> Option<WidgetView> {
		let p = self.plugins.iter().find(|p| p.vm.id() == plugin)?;
		let func = p
			.handlers
			.borrow()
			.widgets
			.iter()
			.find(|w| w.id == widget)
			.map(|w| w.render.clone())?;
		let input = |lua: &Lua| {
			pane
				.map(|pane| pane_value(lua, pane, &pane.value()))
				.transpose()
		};
		self
			.format(p, &format!("widget {widget}"), &func, input, |_, v| widget::view(v))
			.flatten()
	}

	/// Runs plugin `plugin`'s pure formatter `func` on the arguments `input`
	/// builds, under the formatter budget; a failure is toasted at the next
	/// [`poll`].
	fn format<A: mlua::IntoLuaMulti, R>(
		&self,
		plugin: &WindowPlugin,
		hook: &str,
		func: &Function,
		input: impl FnOnce(&Lua) -> mlua::Result<A>,
		convert: impl FnOnce(&Lua, Value) -> mlua::Result<R>,
	) -> Option<R> {
		plugin.handlers.borrow_mut().formatting = true;
		let result = plugin.vm.call(hook, FORMATTER, |lua| {
			let value = func.call::<Value>(input(lua)?)?;
			convert(lua, value)
		});
		plugin.handlers.borrow_mut().formatting = false;
		match result {
			Ok(out) => Some(out),
			Err(failure) => {
				if let Some(toast) = toast(plugin, &failure) {
					self.failures.borrow_mut().push(toast);
				}
				None
			},
		}
	}

	/// Reads the binds, rows and formatters every plugin registered and
	/// drops the formatters' caches.
	fn rebuild(&mut self) {
		self.binds.clear();
		self.commands.clear();
		self.files.clear();
		self.formatters = Formatters::default();
		self.program_icons.clear();
		self.widgets.clear();
		for p in &self.plugins {
			let mut h = p.handlers.borrow_mut();
			h.changed = false;
			self.binds.extend(h.binds.iter().cloned());
			self
				.commands
				.extend(h.commands.iter().map(|d| d.command(p.vm.id())));
			self.files.extend(h.files.iter().map(|b| FilesButton {
				plugin: p.vm.id().to_owned(),
				id:     b.id.clone(),
				title:  b.title.clone(),
				icon:   b.icon.clone(),
			}));
			self.formatters.tab |= h.tab_title.is_some();
			self.formatters.window |= h.window_title.is_some();
			self.formatters.status |= h.status.is_some();
			self.widgets.extend(h.widgets.iter().map(|w| WidgetDecl {
				plugin:      p.vm.id().to_owned(),
				plugin_name: p.vm.name().to_owned(),
				id:          w.id.clone(),
				name:        w.name.clone(),
				description: w.description.clone(),
				icon:        w.icon.clone(),
				styles:      super::styles(&w.styles),
			}));
			for (key, icon) in &h.program_icons {
				if !self.program_icons.iter().any(|(k, _)| k == key) {
					self.program_icons.push((key.clone(), *icon));
				}
			}
		}
		self.version += 1;
		self.forget_formatted();
	}

	/// Drops the formatters' caches: the next chrome sync calls them again.
	fn forget_formatted(&self) {
		self.tab_titles.borrow_mut().clear();
		self.win_titles.borrow_mut().clear();
		self.statuses.borrow_mut().clear();
		*self.widget_views.borrow_mut() = WidgetViews::default();
	}
}

impl Def {
	/// Its palette row, for plugin `plugin`.
	fn command(&self, plugin: &str) -> Command {
		Command {
			action: format!("plugin.{plugin}.{}", self.id),
			title:  self.title.clone(),
			icon:   self.icon.clone(),
			group:  self.group.clone(),
		}
	}
}

impl WindowPlugin {
	/// Runs `package`'s window entry `entry` in a fresh VM of the window
	/// with key `key` (`TERN_WINDOW_KEY` for its processes; each call with
	/// a `cx` sets it again, [`cx::scoped`]), its processes joining
	/// `children`.
	fn start(
		package: &Package,
		entry: &str,
		paths: &Paths,
		key: &str,
		wake: stencil_thread::Wake,
		children: &Children,
	) -> Result<Self, String> {
		let vm = Vm::new(Setup {
			context: Context::Window,
			owner:   vm::Owner::from(package),
			profile: vm::Profile::Plugin,
			data:    package.data_dir(paths),
			wake:    wake.clone(),
			// Window halves keep real time: `Tern::wake_for_plugins` wakes
			// the window for their timers on it.
			clock:   Clock::default(),
		})?;
		vm.join(children);
		Vm::set_process_env(vm.lua(), crate::daemon::identity::WINDOW_KEY_ENV, key);
		// No pane runs them: a pane this window's process was started from
		// must not take `tern` commands to that pane's window
		// (`crate::daemon::script::pane_here`).
		Vm::set_process_env(vm.lua(), crate::daemon::identity::PANE_ENV, "");
		Vm::set_process_env(vm.lua(), crate::daemon::identity::PANE_SOCKET_ENV, "");
		let handlers = Rc::new(RefCell::new(Handlers::default()));
		install(&vm, &handlers, wake).map_err(|e| e.to_string())?;
		vm.run(&package.path(entry))?;
		Ok(Self { vm, dir: package.dir.clone(), handlers })
	}
}

/// Adds the window context's members to `vm`'s `tern` table, registering
/// into `handlers`; `wake` wakes the window (`tern.chrome.refresh`).
fn install(
	vm: &Vm,
	handlers: &Rc<RefCell<Handlers>>,
	wake: stencil_thread::Wake,
) -> mlua::Result<()> {
	carly::install(vm, handlers)?;
	secrets::install(vm)?;
	let lua = vm.lua();
	let tern = vm.api();
	let plugin = vm.id().to_owned();
	let name = vm.name().to_owned();

	let h = Rc::clone(handlers);
	let (id, group) = (plugin.clone(), name);
	tern.set(
		"command",
		lua.create_function(move |_, def: Table| {
			let cmd: String = def.get("id")?;
			if !valid_name(&cmd) || cmd == "bind" {
				return Err(mlua::Error::runtime(format!(
					"tern.command: bad id `{cmd}` (letters, digits, `_` and `-`; not `bind`)"
				)));
			}
			let icon = def
				.get::<Option<String>>("icon")?
				.and_then(|i| stencil_surface::icons::named(&i))
				.map_or("puzzle", |i| i.name())
				.to_owned();
			let keys: Option<Vec<String>> = def.get("keys")?;
			let row = Def {
				title: def.get("title")?,
				icon,
				group: def
					.get::<Option<String>>("group")?
					.unwrap_or_else(|| group.clone()),
				available: def.get("available")?,
				run: def.get("run")?,
				id: cmd,
			};
			let action = format!("plugin.{id}.{}", row.id);
			let mut h = h.borrow_mut();
			h.commands.retain(|d| d.id != row.id);
			h.commands.push(row);
			for chord in keys.unwrap_or_default() {
				h.binds.push((chord, action.clone()));
			}
			h.changed = true;
			Ok(())
		})?,
	)?;

	let h = Rc::clone(handlers);
	let id = plugin;
	tern.set(
		"bind",
		lua.create_function(move |_, (chord, action): (String, Value)| {
			let mut h = h.borrow_mut();
			let name = match action {
				Value::String(s) => s.to_str()?.to_owned(),
				Value::Function(f) => {
					h.funcs.push(f);
					format!("plugin.{id}.bind.{}", h.funcs.len() - 1)
				},
				_ => return Err(mlua::Error::runtime("tern.bind: the action is a name or a function")),
			};
			h.binds.push((chord, name));
			h.changed = true;
			Ok(())
		})?,
	)?;

	let h = Rc::clone(handlers);
	tern.set(
		"override",
		lua.create_function(move |_, (command, func): (String, Function)| {
			if crate::view::commands::Command::from_id(&command).is_none() {
				return Err(mlua::Error::runtime(format!(
					"tern.override: unknown command `{command}`"
				)));
			}
			h.borrow_mut().overrides.push((command, func));
			Ok(())
		})?,
	)?;

	let route = lua.create_table()?;
	let h = Rc::clone(handlers);
	route.set(
		"open",
		lua.create_function(move |_, func: Function| {
			h.borrow_mut().open.push(func);
			Ok(())
		})?,
	)?;
	let h = Rc::clone(handlers);
	route.set(
		"link",
		lua.create_function(move |_, func: Function| {
			h.borrow_mut().link.push(func);
			Ok(())
		})?,
	)?;
	tern.set("route", route)?;

	let chrome = lua.create_table()?;
	type Slot = fn(&mut Handlers) -> &mut Option<Function>;
	let slots: [(&str, Slot); 3] = [
		("tab_title", |h| &mut h.tab_title),
		("window_title", |h| &mut h.window_title),
		("status", |h| &mut h.status),
	];
	for (key, slot) in slots {
		let h = Rc::clone(handlers);
		chrome.set(
			key,
			lua.create_function(move |_, func: Function| {
				let mut h = h.borrow_mut();
				*slot(&mut h) = Some(func);
				h.changed = true;
				Ok(())
			})?,
		)?;
	}
	let h = Rc::clone(handlers);
	chrome.set(
		"widget",
		lua.create_function(move |_, (id, spec): (String, Option<Table>)| {
			widget::check_id(&id)?;
			let def = spec.map(|spec| widget::spec(&id, &spec)).transpose()?;
			let mut h = h.borrow_mut();
			match def {
				None => h.widgets.retain(|w| w.id != id),
				Some(def) => match h.widgets.iter_mut().find(|w| w.id == def.id) {
					Some(old) => *old = def,
					None => h.widgets.push(def),
				},
			}
			h.changed = true;
			Ok(())
		})?,
	)?;
	let h = Rc::clone(handlers);
	chrome.set(
		"program_icon",
		lua.create_function(move |_, (program, icon): (String, Option<String>)| {
			let key = program.trim().to_lowercase();
			if key.is_empty() {
				return Err(mlua::Error::runtime("tern.chrome.program_icon: empty program"));
			}
			let icon = icon
				.map(|name| {
					stencil_surface::icons::named(name.trim()).ok_or_else(|| {
						mlua::Error::runtime(format!("tern.chrome.program_icon: unknown icon `{name}`"))
					})
				})
				.transpose()?;
			let mut h = h.borrow_mut();
			h.program_icons.retain(|(k, _)| *k != key);
			if let Some(icon) = icon {
				h.program_icons.push((key, icon));
			}
			h.changed = true;
			Ok(())
		})?,
	)?;
	let h = Rc::clone(handlers);
	chrome.set(
		"refresh",
		lua.create_function(move |_, ()| {
			let mut h = h.borrow_mut();
			if h.formatting {
				return Err(mlua::Error::runtime("tern.chrome.refresh: not from a formatter"));
			}
			h.refresh = true;
			drop(h);
			wake.wake();
			Ok(())
		})?,
	)?;
	tern.set("chrome", chrome)?;

	let files = lua.create_table()?;
	let h = Rc::clone(handlers);
	files.set(
		"button",
		lua.create_function(move |_, def: Table| {
			let id: String = def.get("id")?;
			if !valid_name(&id) {
				return Err(mlua::Error::runtime(format!(
					"tern.files.button: bad id `{id}` (letters, digits, `_` and `-`)"
				)));
			}
			let icon = def
				.get::<Option<String>>("icon")?
				.and_then(|i| stencil_surface::icons::named(&i))
				.map_or("puzzle", |i| i.name())
				.to_owned();
			let button = ButtonDef { title: def.get("title")?, icon, run: def.get("run")?, id };
			let mut h = h.borrow_mut();
			match h.files.iter_mut().find(|b| b.id == button.id) {
				Some(old) => *old = button,
				None => h.files.push(button),
			}
			h.changed = true;
			Ok(())
		})?,
	)?;
	tern.set("files", files)?;

	let h = Rc::clone(handlers);
	tern.set(
		"css",
		lua.create_function(move |_, (sheet, source): (String, String)| {
			if !valid_name(&sheet) || sheet == "styles" {
				return Err(mlua::Error::runtime(format!(
					"tern.css: bad name `{sheet}` (letters, digits, `_` and `-`; not `styles`)"
				)));
			}
			h.borrow_mut().sheets.push((sheet, source));
			Ok(())
		})?,
	)?;

	let h = Rc::clone(handlers);
	tern.set(
		"on",
		lua.create_function(move |_, (event, func): (String, Function)| {
			if !EVENTS.contains(&event.as_str()) {
				return Err(mlua::Error::runtime(format!("tern.on: unknown window event `{event}`")));
			}
			h.borrow_mut().events.push((event, func));
			Ok(())
		})?,
	)?;
	Ok(())
}

/// Whether `name` is a command id or sheet name: ASCII letters, digits,
/// `_` and `-`, not empty.
fn valid_name(name: &str) -> bool {
	!name.is_empty()
		&& name
			.bytes()
			.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `cache[key]`, computed by `compute` the first time.
fn cached<K: Hash + Eq + Clone, V: Clone>(
	cache: &RefCell<HashMap<K, V>>,
	key: &K,
	compute: impl FnOnce() -> V,
) -> V {
	if let Some(value) = cache.borrow().get(key) {
		return value.clone();
	}
	let value = compute();
	let mut cache = cache.borrow_mut();
	if cache.len() >= CACHE_MAX {
		cache.clear();
	}
	cache.insert(key.clone(), value.clone());
	value
}

/// The toast for `failure` in `plugin` (none for a hook already disabled:
/// its trip was toasted).
fn toast(plugin: &WindowPlugin, failure: &Failure) -> Option<Toast> {
	if failure.disabled {
		tracing::debug!(plugin = plugin.vm.id(), hook = failure.hook, "paused plugin hook skipped");
		return None;
	}
	tracing::warn!(plugin = plugin.vm.id(), hook = failure.hook, error = %failure.message, "plugin handler failed");
	let (text, sub) = failure.toast(plugin.vm.name());
	Some(Toast { level: ToastLevel::Error, text, sub, pane: None })
}

/// A formatter's string result (nil: none).
fn title(_: &Lua, value: Value) -> mlua::Result<Option<String>> {
	match value {
		Value::Nil => Ok(None),
		Value::String(s) => Ok(Some(s.to_str()?.to_owned()).filter(|t| !t.is_empty())),
		_ => Err(mlua::Error::runtime("a title formatter returns a string or nil")),
	}
}

/// A status formatter's segments (nil: none), as plugin `plugin`'s.
fn segments(plugin: &str, value: Value) -> mlua::Result<Vec<Segment>> {
	let Value::Table(list) = value else {
		return match value {
			Value::Nil => Ok(Vec::new()),
			_ => Err(mlua::Error::runtime("a status formatter returns a list of segments or nil")),
		};
	};
	list
		.sequence_values::<Table>()
		.map(|segment| {
			let segment = segment?;
			Ok(Segment {
				plugin:  plugin.to_owned(),
				text:    segment.get("text")?,
				icon:    segment.get("icon")?,
				tone:    segment.get("tone")?,
				command: segment.get("command")?,
			})
		})
		.collect()
}

/// Whether a Lua value counts as true.
const fn truthy(value: &Value) -> bool {
	!matches!(value, Value::Nil | Value::Boolean(false))
}

/// A route's decision (nil: none).
fn decision(value: Value) -> mlua::Result<Option<Decision>> {
	let table = match value {
		Value::Nil => return Ok(None),
		Value::Table(table) => table,
		_ => return Err(mlua::Error::runtime("a route returns a decision table or nil")),
	};
	if let Some(kind) = table.get::<Option<String>>("block")? {
		let args: Option<Vec<String>> = table.get("args")?;
		return Ok(Some(Decision::Block { kind, args: args.unwrap_or_default() }));
	}
	if let Some(url) = table.get::<Option<String>>("url")? {
		return Ok(Some(Decision::Url(url)));
	}
	if let Some(path) = table.get::<Option<String>>("path")? {
		let how: Option<String> = table.get("how")?;
		if let Some(how) = how.as_deref()
			&& super::how(how, None).is_none()
		{
			return Err(mlua::Error::runtime(format!("a route decision has an unknown how `{how}`")));
		}
		return Ok(Some(Decision::Path { path, how }));
	}
	if table.get::<Option<bool>>("handled")? == Some(true) {
		return Ok(Some(Decision::Handled));
	}
	Err(mlua::Error::runtime("a route decision sets block, url, path or handled = true"))
}

/// Tab `tab` as `tern.chrome.tab_title` and `cx.session:tabs()` see it.
pub(super) fn tab_table(lua: &Lua, tab: &TabInput) -> mlua::Result<Table> {
	let t = lua.create_table()?;
	t.set("id", lua_id(tab.id))?;
	t.set("session", lua_id(tab.session))?;
	t.set("color", tab.color)?;
	t.set("position", tab.position)?;
	t.set("pane", lua_id(tab.pane))?;
	t.set("name", tab.name.as_deref())?;
	t.set("cwd", tab.cwd.as_str())?;
	t.set("program", tab.program.as_str())?;
	t.set("title", tab.title.as_str())?;
	t.set("panes", tab.panes)?;
	t.set("busy", tab.busy)?;
	Ok(t)
}

/// The window as `tern.chrome.window_title` sees it.
fn win_table(lua: &Lua, win: &WinInput) -> mlua::Result<Table> {
	let t = lua.create_table()?;
	t.set("space", win.space.as_str())?;
	t.set("tab", win.tab.as_deref())?;
	t.set("pane", win.pane.map(lua_id))?;
	t.set("cwd", win.cwd.as_deref())?;
	t.set("tabs", win.tabs)?;
	Ok(t)
}

/// Pane `pane` as the window's session inspection sees it.
pub(super) fn pane_table(lua: &Lua, pane: &PaneInput) -> mlua::Result<Table> {
	pane_value(lua, pane, &pane.info())
}

/// Converts a pane projection while keeping Lua ids exact.
fn pane_value(lua: &Lua, pane: &PaneInput, value: &serde_json::Value) -> mlua::Result<Table> {
	let Value::Table(t) = stencil_plugins::api::json::from_json(lua, value)? else {
		return Err(mlua::Error::runtime("pane information is not a table"));
	};
	t.set("pane", lua_id(pane.pane))?;
	t.set("tab", pane.tab.map(lua_id))?;
	Ok(t)
}

/// `event`'s payload.
fn event_table(lua: &Lua, event: &Event) -> mlua::Result<Table> {
	let t = lua.create_table()?;
	match event {
		Event::Focus { pane, tab } => {
			t.set("pane", lua_id(*pane))?;
			t.set("tab", lua_id(*tab))?;
		},
		Event::PaneCreated { pane } | Event::PaneClosed { pane } => t.set("pane", lua_id(*pane))?,
		Event::TabCreated { tab } | Event::TabClosed { tab } => t.set("tab", lua_id(*tab))?,
		Event::CommandStarted { pane, line } => {
			t.set("pane", lua_id(*pane))?;
			t.set("line", line.as_str())?;
		},
		Event::CommandFinished { pane, line, status, took_ms } => {
			t.set("pane", lua_id(*pane))?;
			t.set("line", line.as_str())?;
			t.set("status", *status)?;
			t.set("took_ms", *took_ms)?;
		},
		Event::Cwd { pane, path } => {
			t.set("pane", lua_id(*pane))?;
			t.set("path", path.as_str())?;
		},
		Event::Title { pane, title } => {
			t.set("pane", lua_id(*pane))?;
			t.set("title", title.as_str())?;
		},
		Event::AgentFinished { pane, end } => {
			t.set("pane", lua_id(*pane))?;
			t.set("result", end.name())?;
		},
		Event::AgentState { pane, old, new } => {
			t.set("pane", lua_id(*pane))?;
			t.set("old", *old)?;
			t.set("new", *new)?;
		},
		Event::FloatMoved { pane, tab, over, corner, stashed, docked } => {
			t.set("pane", lua_id(*pane))?;
			t.set("tab", lua_id(*tab))?;
			t.set("over", lua_id(*over))?;
			t.set("corner", corner.map(super::ops::layout::corner_name))?;
			t.set("stashed", stashed.map(super::ops::layout::side_name))?;
			t.set("docked", docked.map(super::ops::layout::dir_name))?;
		},
		Event::SessionEnded { session, name, shown } => {
			t.set("session", lua_id(*session))?;
			t.set("name", name.as_str())?;
			t.set("shown", *shown)?;
		},
	}
	Ok(t)
}

/// A `budget` event's payload: a hook paused (with its budget and the
/// pause, in ms) or resumed.
fn budget_table(lua: &Lua, notice: &vm::Notice) -> mlua::Result<Table> {
	let t = lua.create_table()?;
	let ms = |d: u128| u64::try_from(d).unwrap_or(u64::MAX);
	match notice {
		vm::Notice::Paused { hook, ms: budget, paused_for } => {
			t.set("hook", hook.as_str())?;
			t.set("state", "paused")?;
			t.set("ms", ms(*budget))?;
			t.set("paused_ms", ms(paused_for.as_millis()))?;
		},
		vm::Notice::Resumed { hook } => {
			t.set("hook", hook.as_str())?;
			t.set("state", "resumed")?;
		},
	}
	Ok(t)
}

/// Hands plugin `p`'s `tern.on("budget")` handlers its hooks that paused
/// or resumed since the last look (the VM logged each).
fn budget_events(p: &WindowPlugin, app: &mut Tern) {
	let notices = p.vm.notices();
	if notices.is_empty() {
		return;
	}
	let funcs: Vec<Function> = p
		.handlers
		.borrow()
		.events
		.iter()
		.filter(|(e, _)| e == "budget")
		.map(|(_, f)| f.clone())
		.collect();
	for notice in &notices {
		for func in &funcs {
			let args = |lua: &Lua| -> mlua::Result<MultiValue> {
				Ok(MultiValue::from_vec(vec![Value::Table(budget_table(lua, notice)?)]))
			};
			invoke(p, app, "budget", CALL, func, args, |_| Ok(()));
		}
	}
}

/// Plugin `p`'s `tern.on(name)` handlers.
fn handlers(p: &WindowPlugin, name: &str) -> Vec<Function> {
	p.handlers
		.borrow()
		.events
		.iter()
		.filter(|(e, _)| e == name)
		.map(|(_, f)| f.clone())
		.collect()
}

/// Runs plugin `p`'s `unload` handlers: a reload replaces it, or it was
/// turned off.
fn unload(p: &WindowPlugin, app: &mut Tern) {
	for func in &handlers(p, "unload") {
		invoke(p, app, "unload", CALL, func, |_| Ok(MultiValue::new()), |_| Ok(()));
	}
}

/// Hands plugin `p`'s `process_exit` handlers the ends of children an
/// earlier VM of it started.
fn process_exits(p: &WindowPlugin, app: &mut Tern) {
	let exits = p.vm.exits();
	if exits.is_empty() {
		return;
	}
	let funcs = handlers(p, "process_exit");
	for exit in &exits {
		for func in &funcs {
			let args = |lua: &Lua| -> mlua::Result<MultiValue> {
				Ok(MultiValue::from_vec(vec![Value::Table(exit.table(lua)?)]))
			};
			invoke(p, app, "process_exit", CALL, func, args, |_| Ok(()));
		}
	}
}

/// How often agents' states are compared at most ([`agent_states`]).
const AGENT_LOOK: Duration = Duration::from_millis(250);

/// Adds an `agent_state` event to `events` for every agent whose state
/// (`cx.agents:list()`'s) changed since the last look, while a plugin
/// listens; looks at most every [`AGENT_LOOK`].
fn agent_states(app: &mut Tern, events: &mut Vec<Event>) {
	let listens = app.plugins.plugins.iter().any(|p| {
		p.handlers
			.borrow()
			.events
			.iter()
			.any(|(e, _)| e == "agent_state")
	});
	let w = &mut app.plugins;
	if !listens {
		w.agents = None;
		w.agents_due = None;
		return;
	}
	let now = Instant::now();
	if w.agents_at.is_some_and(|at| now < at + AGENT_LOOK) {
		w.agents_due = w.agents_at.map(|at| at + AGENT_LOOK);
		return;
	}
	w.agents_at = Some(now);
	w.agents_due = None;
	let states: HashMap<u64, &'static str> =
		super::ops::agents::agents(&app.session, super::ops::agents::AgentScope {
			all_sessions: true,
		})
		.map(|pane| (pane.id, cx::agents::state(pane)))
		.collect();
	// The first look only learns the states.
	if let Some(before) = &app.plugins.agents {
		let mut changed: Vec<Event> = states
			.iter()
			.filter(|&(pane, new)| before.get(pane) != Some(new))
			.map(|(&pane, &new)| Event::AgentState { pane, old: before.get(&pane).copied(), new })
			.collect();
		changed.sort_by_key(|e| match e {
			Event::AgentState { pane, .. } => *pane,
			_ => 0,
		});
		events.extend(changed);
	}
	app.plugins.agents = Some(states);
}

/// Runs `f` with the runtime out of `app` (re-entered hook paths find no
/// plugins), then puts it back: installs the sheets and reads the
/// registrations the call made, runs a reload asked meanwhile, and (with
/// `render`) re-renders when the call changed the session or queued
/// toasts.
fn with<R>(app: &mut Tern, render: bool, f: impl FnOnce(&Window, &mut Tern) -> R) -> R {
	let window = std::mem::take(&mut app.plugins);
	let (version, toasts) = (app.session.version, app.session.toasts.len());
	let out = f(&window, app);
	let inner = std::mem::replace(&mut app.plugins, window);
	app.plugins.reload_asked |= inner.reload_asked;
	settle(app);
	for text in inner.carly_asks {
		crate::view::carly::ask(app, &text);
	}
	if render && app.plugins.live && app.plugins.reload_asked {
		reload(app);
	}
	if render && (app.session.version != version || app.session.toasts.len() != toasts) {
		app.plugins.redraw = false;
		app.render();
	} else if render && std::mem::take(&mut app.plugins.redraw) {
		crate::view::tabbar::sync(app);
	}
	out
}

/// Installs the sheets plugins added with `tern.css` and, when they
/// registered rows, binds or formatters, reads them (and the keymap
/// follows); a registration or `tern.chrome.refresh` drops the formatters'
/// caches and asks for a chrome redraw.
fn settle(app: &mut Tern) {
	carly::poll(&app.plugins);
	let Window { plugins, sheets, .. } = &mut app.plugins;
	let (mut changed, mut refresh) = (false, false);
	for p in plugins.iter() {
		let mut h = p.handlers.borrow_mut();
		changed |= h.changed;
		refresh |= std::mem::take(&mut h.refresh);
		for (name, source) in h.sheets.drain(..) {
			let id = p.vm.id();
			let source = super::css::resolve_urls(&source, id, Some(&p.dir));
			install_sheet(&mut app.ui, sheets, &format!("plugin:local:{id}:{name}"), &source);
		}
	}
	if refresh {
		app.plugins.forget_formatted();
		app.plugins.redraw = true;
	}
	if changed {
		app.plugins.rebuild();
		app.plugins.redraw = true;
		crate::view::keys::apply(app);
	}
	// The stand-in of a call in progress ([`with`]) has none to give.
	if app.plugins.live && app.session.plugin_icons != app.plugins.program_icons {
		app.session
			.set_plugin_icons(app.plugins.program_icons.clone());
	}
}

/// Puts sheet `name` (`src`) in place, last in the cascade the first time,
/// and remembers it in `names`.
fn install_sheet(ui: &mut Ui<Tern>, names: &mut Vec<String>, name: &str, src: &str) {
	let errors = ui.replace_sheet(name, src);
	if !errors.is_empty() {
		tracing::warn!(sheet = name, errors = ?errors, "plugin style sheet has errors");
	}
	if !names.iter().any(|n| n == name) {
		names.push(name.to_owned());
	}
}

/// Calls plugin `plugin`'s handler `func` (hook `hook`, under `budget`)
/// with `args` and a fresh `cx` after them; `convert` reads its result.
/// A failure becomes a toast and `None`.
fn invoke<R>(
	plugin: &WindowPlugin,
	app: &mut Tern,
	hook: &str,
	budget: Duration,
	func: &Function,
	args: impl FnOnce(&Lua) -> mlua::Result<MultiValue>,
	convert: impl FnOnce(Value) -> mlua::Result<R>,
) -> Option<R> {
	let result = plugin.vm.call(hook, budget, |lua| {
		let mut args = args(lua)?;
		cx::scoped(lua, app, &super::ops::Caller::Plugin(plugin.vm.id().to_owned()), |cx| {
			args.push_back(Value::UserData(cx));
			convert(func.call::<Value>(args)?)
		})
	});
	match result {
		Ok(out) => Some(out),
		Err(failure) => {
			if let Some(toast) = toast(plugin, &failure) {
				app.session.toasts.push(toast);
			}
			None
		},
	}
}

/// Loads this machine's plugins into the window (`Tern::new`, after the
/// sheets, before the keymap is first applied): their styles, window
/// entries and the watch on their directory. Failures become toasts.
pub fn load(app: &mut Tern) {
	let wake = app.plugins.wake.clone();
	let version = app.plugins.version;
	// Headless runs stay deterministic: their windows start without
	// plugins, and load them only when asked (world command `plugins
	// fixtures`).
	let wanted = !app.session.ephemeral();
	app.plugins = start(app, wanted, wake, version, &[], HashMap::new());
	settle(app);
}

/// Drops and recreates every plugin's VM, sheets and keymap layer.
///
/// The watcher, Reload plugins and Preferences ask for it; every plugin's
/// `unload` handlers run first, and `window_start` runs only for plugins
/// whose handlers never ran in this window. Asked during a plugin call, it
/// runs once the call returns.
pub fn reload(app: &mut Tern) {
	if !app.plugins.live {
		app.plugins.reload_asked = true;
		return;
	}
	let mut old = std::mem::take(&mut app.plugins);
	for p in &old.plugins {
		unload(p, app);
	}
	carly::reload(&old);
	for name in &old.sheets {
		app.ui.remove_sheet(name);
	}
	let wake = old.wake.clone();
	let (settled, started, version) = (old.settled, std::mem::take(&mut old.started), old.version);
	let failed = std::mem::take(&mut old.failed);
	let children = std::mem::take(&mut old.children);
	drop(old);
	let wanted = !app.session.ephemeral() || super::overridden();
	app.plugins = start(app, wanted, wake, version, &failed, children);
	app.plugins.started = started;
	settle(app);
	crate::view::keys::apply(app);
	if settled {
		window_start(app);
	}
	app.render();
}

/// A loaded runtime: every allowed package's styles, every window entry
/// run, the directory watched (`wanted` false: none of them), the plugins'
/// processes joining their `children`. Load failures are toasted unless
/// they are exactly `prior`'s.
fn start(
	app: &mut Tern,
	wanted: bool,
	wake: stencil_thread::Later,
	version: u64,
	prior: &[(String, String)],
	children: HashMap<String, Children>,
) -> Window {
	let _span = tracing::debug_span!("plugins_window_load").entered();
	let mut window = Window { live: true, version, wake, children, ..Window::default() };
	let Some(paths) = super::paths().filter(|_| wanted) else {
		window.rebuild();
		return window;
	};
	let switches = super::switches_for(&app.session);
	let installed = manifest::load(&paths.plugins);
	for problem in &installed.problems {
		tracing::warn!(dir = problem.dir, error = problem.error, "not a usable plugin");
	}
	let vm_wake = stencil_thread::Wake::Later(window.wake.clone());
	let mut toasts = Vec::new();
	for package in &installed.packages {
		start_package(app, &mut window, package, &paths, &switches, &vm_wake, &mut toasts);
	}
	if window.failed != prior {
		app.session.toasts.extend(toasts);
	}
	tracing::debug!(count = window.plugins.len(), "plugin window halves loaded");
	window.problems.clone_from(&installed.problems);
	if !app.session.ephemeral() {
		window.watcher = Some(Watcher::new(&paths.plugins, &installed, vm_wake));
	}
	window.rebuild();
	window
}

/// Loads `package` into `window` when `switches` allow it: its styles and
/// its window entry, run in a fresh VM. A failure to load is logged, kept
/// in `window.failed` and queued in `toasts`.
fn start_package(
	app: &mut Tern,
	window: &mut Window,
	package: &Package,
	paths: &Paths,
	switches: &manifest::Switches,
	vm_wake: &stencil_thread::Wake,
	toasts: &mut Vec<Toast>,
) {
	let id = package.id();
	if !switches.allows(id) {
		window.entries.push(package.entry(Status::Disabled));
		return;
	}
	if !package.css.is_empty() {
		install_sheet(
			&mut app.ui,
			&mut window.sheets,
			&format!("plugin:local:{id}:styles"),
			&super::css::resolve_urls(&package.css, id, Some(&package.dir)),
		);
	}
	let status = match package.manifest.window.as_deref() {
		None => Status::Ready,
		Some(entry) => {
			let children = window.children.entry(id.to_owned()).or_default();
			let key = app.session.window_key();
			match WindowPlugin::start(package, entry, paths, key, vm_wake.clone(), children) {
				Ok(plugin) => {
					window.plugins.push(plugin);
					Status::Ready
				},
				Err(error) => {
					tracing::warn!(plugin = id, %error, "plugin window entry failed to load");
					let sub = error.lines().next().unwrap_or_default().to_owned();
					toasts.push(Toast {
						level: ToastLevel::Error,
						text: format!("Plugin {} failed to load", package.manifest.name),
						sub,
						pane: None,
					});
					window.failed.push((id.to_owned(), error.clone()));
					Status::Failed(error)
				},
			}
		},
	};
	window.entries.push(package.entry(status));
}

/// Reloads plugin `id` alone.
///
/// Drops and recreates plugin `id`'s VM, sheets and registrations only
/// (`tern plugin reload <id>`); the other plugins keep running as they
/// are. Its `window_start` handlers don't run again, as with [`reload`];
/// asked during a plugin call, every plugin reloads once the call returns.
pub fn reload_one(app: &mut Tern, id: &str) {
	if !app.plugins.live {
		app.plugins.reload_asked = true;
		return;
	}
	let _span = tracing::debug_span!("plugins_window_reload_one", plugin = id).entered();
	let mut window = std::mem::take(&mut app.plugins);
	if let Some(at) = window.plugins.iter().position(|p| p.vm.id() == id) {
		let old = window.plugins.remove(at);
		unload(&old, app);
		// Its unanswered Carly exports fail before its VM goes.
		carly::reload(&Window { plugins: vec![old], ..Window::default() });
	}
	let prefix = format!("plugin:local:{id}:");
	for name in window.sheets.iter().filter(|s| s.starts_with(&prefix)) {
		app.ui.remove_sheet(name);
	}
	window.sheets.retain(|s| !s.starts_with(&prefix));
	window.entries.retain(|e| e.id != id);
	let failed_before = window.failed.iter().find(|(f, _)| f == id).cloned();
	window.failed.retain(|(f, _)| f != id);
	let mut toasts = Vec::new();
	if let Some(paths) = super::paths() {
		let switches = super::switches_for(&app.session);
		let installed = manifest::load(&paths.plugins);
		if let Some(package) = installed.packages.iter().find(|p| p.id() == id) {
			let vm_wake = stencil_thread::Wake::Later(window.wake.clone());
			start_package(app, &mut window, package, &paths, &switches, &vm_wake, &mut toasts);
		}
	}
	window.entries.sort_by(|a, b| a.id.cmp(&b.id));
	window.plugins.sort_by(|a, b| a.vm.id().cmp(b.vm.id()));
	// The same failure as before is not toasted again.
	if window.failed.iter().find(|(f, _)| f == id) != failed_before.as_ref() {
		app.session.toasts.extend(toasts);
	}
	window.rebuild();
	app.plugins = window;
	settle(app);
	crate::view::keys::apply(app);
	app.render();
}

/// Gives the plugins the window's wake (timers, processes and the
/// directory watch wake it from other threads).
pub fn set_wake(app: &mut Tern, wake: stencil_thread::Wake) {
	app.plugins.wake.set(wake);
}

/// Queues a user question until the runtime and its context providers are back
/// in the window.
pub fn ask_carly(app: &mut Tern, text: String) {
	app.plugins.carly_asks.push(text);
}

/// Runs plugin action `name`: `plugin.<plugin>.<id>` (a `tern.command`)
/// or `plugin.<plugin>.bind.<n>` (a function bind). False when no loaded
/// plugin has it.
pub fn run_action(app: &mut Tern, name: &str) -> bool {
	let Some((plugin, what)) = name
		.strip_prefix("plugin.")
		.and_then(|rest| rest.split_once('.'))
	else {
		return false;
	};
	with(app, true, |w, app| {
		let Some(p) = w.plugins.iter().find(|p| p.vm.id() == plugin) else {
			return false;
		};
		let (hook, func) = {
			let h = p.handlers.borrow();
			match what.strip_prefix("bind.") {
				Some(n) => (
					format!("bind {n}"),
					n.parse::<usize>()
						.ok()
						.and_then(|n| h.funcs.get(n).cloned()),
				),
				None => (
					format!("command {what}"),
					h.commands
						.iter()
						.find(|d| d.id == what)
						.map(|d| d.run.clone()),
				),
			}
		};
		let Some(func) = func else {
			return false;
		};
		invoke(p, app, &hook, CALL, &func, |_| Ok(MultiValue::new()), |_| Ok(()));
		true
	})
}

/// Runs plugin `plugin`'s Files pane button `id` (`tern.files.button`)
/// with the pane as `files` and a fresh `cx`. False when no loaded plugin
/// has it.
pub fn files_button(app: &mut Tern, plugin: &str, id: &str, files: &FilesInput) -> bool {
	with(app, true, |w, app| {
		let Some(p) = w.plugins.iter().find(|p| p.vm.id() == plugin) else {
			return false;
		};
		let func = p
			.handlers
			.borrow()
			.files
			.iter()
			.find(|b| b.id == id)
			.map(|b| b.run.clone());
		let Some(func) = func else {
			return false;
		};
		let hook = format!("files button {id}");
		let args = |lua: &Lua| -> mlua::Result<MultiValue> {
			Ok(MultiValue::from_vec(vec![Value::Table(files_table(lua, files)?)]))
		};
		invoke(p, app, &hook, CALL, &func, args, |_| Ok(()));
		true
	})
}

/// The Files pane as a `tern.files.button` handler sees it.
fn files_table(lua: &Lua, files: &FilesInput) -> mlua::Result<Table> {
	let t = lua.create_table()?;
	t.set("root", files.root.as_deref())?;
	t.set("host", files.host.as_str())?;
	t.set("selection", lua.create_sequence_from(files.selection.iter().map(String::as_str))?)?;
	t.set("tab", files.tab)?;
	Ok(t)
}

/// Runs the plugins' overrides of built-in command `id` (top of
/// `Command::run`), in plugin order until one returns true: then the
/// built-in is skipped (true).
pub fn override_command(app: &mut Tern, id: &str) -> bool {
	let overridden = app
		.plugins
		.plugins
		.iter()
		.any(|p| p.handlers.borrow().overrides.iter().any(|(c, _)| c == id));
	if !overridden {
		return false;
	}
	with(app, true, |w, app| {
		let hook = format!("override {id}");
		w.plugins.iter().any(|p| {
			let funcs: Vec<Function> = p
				.handlers
				.borrow()
				.overrides
				.iter()
				.filter(|(c, _)| c == id)
				.map(|(_, f)| f.clone())
				.collect();
			funcs.iter().any(|func| {
				invoke(p, app, &hook, CALL, func, |_| Ok(MultiValue::new()), |v| Ok(truthy(&v)))
					.unwrap_or(false)
			})
		})
	})
}

/// Runs only `owner`'s canvas handlers, stopping at the first truthy result.
pub(super) fn canvas_action(app: &mut Tern, owner: &str, event: &serde_json::Value) -> bool {
	with(app, true, |w, app| {
		let Some(p) = w.plugins.iter().find(|p| p.vm.id() == owner) else {
			return false;
		};
		let funcs: Vec<Function> = p
			.handlers
			.borrow()
			.events
			.iter()
			.filter(|(name, _)| name == "canvas_action")
			.map(|(_, func)| func.clone())
			.collect();
		funcs.iter().any(|func| {
			invoke(
				p,
				app,
				"canvas_action",
				CALL,
				func,
				|lua| Ok(MultiValue::from_vec(vec![Value::Table(super::canvas_table(lua, event)?)])),
				|value| Ok(truthy(&value)),
			)
			.unwrap_or(false)
		})
	})
}

/// Runs every one of `owner`'s `canvas_resized` handlers on `event`: the
/// user let go of a split they dragged in one of its canvases.
pub(super) fn canvas_resized(app: &mut Tern, owner: &str, event: &serde_json::Value) {
	with(app, true, |w, app| {
		let Some(p) = w.plugins.iter().find(|p| p.vm.id() == owner) else {
			return;
		};
		let funcs: Vec<Function> = p
			.handlers
			.borrow()
			.events
			.iter()
			.filter(|(name, _)| name == "canvas_resized")
			.map(|(_, func)| func.clone())
			.collect();
		for func in &funcs {
			invoke(
				p,
				app,
				"canvas_resized",
				CALL,
				func,
				|lua| Ok(MultiValue::from_vec(vec![Value::Table(super::canvas_table(lua, event)?)])),
				|_| Ok(()),
			);
		}
	});
}

/// Runs only `plugin`'s `widget_action` handlers on `action`, a click on a
/// button of one of its widget cards, stopping at the first truthy result.
pub(super) fn widget_action(app: &mut Tern, plugin: &str, action: &widget::WidgetAction) -> bool {
	with(app, true, |w, app| {
		let Some(p) = w.plugins.iter().find(|p| p.vm.id() == plugin) else {
			return false;
		};
		let funcs: Vec<Function> = p
			.handlers
			.borrow()
			.events
			.iter()
			.filter(|(name, _)| name == "widget_action")
			.map(|(_, func)| func.clone())
			.collect();
		funcs.iter().any(|func| {
			invoke(
				p,
				app,
				"widget_action",
				CALL,
				func,
				|lua| {
					let ev = lua.create_table()?;
					ev.set("widget", action.widget.as_str())?;
					ev.set("row", action.row.as_str())?;
					ev.set("act", action.act.as_str())?;
					Ok(MultiValue::from_vec(vec![Value::Table(ev)]))
				},
				|value| Ok(truthy(&value)),
			)
			.unwrap_or(false)
		})
	})
}

/// The first plugin decision on file open `req` (`tern.route.open`);
/// `None`: the built-in open runs.
pub fn route_open(app: &mut Tern, req: &OpenRequest) -> Option<Decision> {
	route(
		app,
		"route.open",
		|h| &h.open,
		|lua| {
			let t = lua.create_table()?;
			t.set("path", req.path.as_str())?;
			t.set("line", req.line)?;
			t.set("col", req.col)?;
			t.set("host", req.host.as_str())?;
			t.set("how", req.how.as_str())?;
			t.set("origin", req.origin.name())?;
			Ok(t)
		},
	)
}

/// The first plugin decision on link click `link` (`tern.route.link`);
/// `None`: the built-in handling runs.
pub fn route_link(app: &mut Tern, link: &LinkRequest) -> Option<Decision> {
	route(
		app,
		"route.link",
		|h| &h.link,
		|lua| {
			let t = lua.create_table()?;
			t.set("url", link.url.as_str())?;
			t.set("pane", link.pane.map(lua_id))?;
			let mods = lua.create_table()?;
			mods.set("cmd", link.mods.cmd)?;
			mods.set("alt", link.mods.alt)?;
			mods.set("shift", link.mods.shift)?;
			mods.set("ctrl", link.mods.ctrl)?;
			t.set("mods", mods)?;
			Ok(t)
		},
	)
}

/// Asks the route handlers `pick` chooses, in plugin order, with the
/// request `req` builds, until one decides.
fn route(
	app: &mut Tern,
	hook: &str,
	pick: impl Fn(&Handlers) -> &Vec<Function>,
	req: impl Fn(&Lua) -> mlua::Result<Table>,
) -> Option<Decision> {
	if app
		.plugins
		.plugins
		.iter()
		.all(|p| pick(&p.handlers.borrow()).is_empty())
	{
		return None;
	}
	with(app, true, |w, app| {
		w.plugins.iter().find_map(|p| {
			let funcs = pick(&p.handlers.borrow()).clone();
			funcs.iter().find_map(|func| {
				let args = |lua: &Lua| -> mlua::Result<MultiValue> {
					Ok(MultiValue::from_vec(vec![Value::Table(req(lua)?)]))
				};
				invoke(p, app, hook, CALL, func, args, decision).flatten()
			})
		})
	})
}

/// The plugins' palette rows whose `available` check passes now (4 ms
/// each; a failing check hides its row).
pub fn palette_commands(app: &mut Tern) -> Vec<Command> {
	if app.plugins.commands.is_empty() {
		return Vec::new();
	}
	with(app, false, |w, app| {
		let mut rows = Vec::new();
		for p in &w.plugins {
			let defs: Vec<(Command, Option<Function>)> = p
				.handlers
				.borrow()
				.commands
				.iter()
				.map(|d| (d.command(p.vm.id()), d.available.clone()))
				.collect();
			for (row, available) in defs {
				let shown = available.is_none_or(|func| {
					let hook = format!("available {}", row.action);
					invoke(
						p,
						app,
						&hook,
						FORMATTER,
						&func,
						|_| Ok(MultiValue::new()),
						|v| Ok(truthy(&v)),
					)
					.unwrap_or(false)
				});
				if shown {
					rows.push(row);
				}
			}
		}
		rows
	})
}

/// Runs the plugins' `window_start` handlers once the session settled
/// (`Doc::tick`), each plugin's once per window.
pub fn window_start(app: &mut Tern) {
	if !app.plugins.live {
		return;
	}
	app.plugins.settled = true;
	let fresh: Vec<String> = app
		.plugins
		.plugins
		.iter()
		.map(|p| p.vm.id().to_owned())
		.filter(|id| !app.plugins.started.contains(id))
		.collect();
	if fresh.is_empty() {
		return;
	}
	app.plugins.started.extend(fresh.iter().cloned());
	with(app, true, |w, app| {
		for p in w
			.plugins
			.iter()
			.filter(|p| fresh.iter().any(|id| id == p.vm.id()))
		{
			let funcs: Vec<Function> = p
				.handlers
				.borrow()
				.events
				.iter()
				.filter(|(e, _)| e == "window_start")
				.map(|(_, f)| f.clone())
				.collect();
			for func in &funcs {
				invoke(p, app, "window_start", CALL, func, |_| Ok(MultiValue::new()), |_| Ok(()));
			}
		}
	});
}

/// Runs what waited for the render (`Tern::poll`); returns when the next
/// timer is due.
///
/// Reloads after a change on disk or a reload asked meanwhile, toasts
/// formatter failures, hands the session's events to `tern.on` handlers
/// and runs due timers and ended processes and requests (each with a fresh
/// `cx`).
pub fn poll(app: &mut Tern) -> Option<Instant> {
	let _span = tracing::trace_span!("plugins_poll").entered();
	let dirty = app.plugins.watcher.as_ref().is_some_and(Watcher::dirty);
	if app.plugins.live && (dirty || app.plugins.reload_asked) {
		reload(app);
	}
	let failures = app.plugins.failures.take();
	let mut events = std::mem::take(&mut app.session.plugin_events);
	agent_states(app, &mut events);
	crate::view::carly::tasks::events(app, &events);
	crate::view::term_history::events(app, &events);
	if !app.plugins.plugins.is_empty() {
		with(app, true, |w, app| {
			for event in &events {
				let name = event.name();
				for p in &w.plugins {
					let funcs: Vec<Function> = p
						.handlers
						.borrow()
						.events
						.iter()
						.filter(|(e, _)| e == name)
						.map(|(_, f)| f.clone())
						.collect();
					for func in &funcs {
						let args = |lua: &Lua| -> mlua::Result<MultiValue> {
							Ok(MultiValue::from_vec(vec![Value::Table(event_table(lua, event)?)]))
						};
						invoke(p, app, name, CALL, func, args, |_| Ok(()));
					}
				}
			}
			for p in &w.plugins {
				for ready in p.vm.ready() {
					let Some(ready) = p.vm.unpaused(ready) else {
						continue;
					};
					let vm::Ready { hook, func, args, .. } = ready;
					invoke(p, app, hook, CALL, &func, |_| Ok(MultiValue::from_vec(args)), |_| Ok(()));
				}
			}
			for p in &w.plugins {
				process_exits(p, app);
				budget_events(p, app);
			}
		});
	}
	for (pane, event, canvas) in app.session.take_canvas_actions() {
		super::deliver_canvas_action(app, pane, &canvas, &event);
	}
	if !failures.is_empty() {
		app.session.toasts.extend(failures);
		app.render();
	}
	let deadline = app
		.plugins
		.plugins
		.iter()
		.flat_map(|p| p.vm.next_deadline().into_iter().chain(p.vm.pause_end()))
		.chain(app.plugins.agents_due)
		.min();
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	let deadline = deadline
		.into_iter()
		.chain(carly::deadline(&app.plugins))
		.min();
	deadline
}

/// Makes plugin `id`, whose window entry `entry` is written into `dir`,
/// `app`'s only window plugin (tests elsewhere in the crate).
#[cfg(test)]
pub(crate) fn load_entry(app: &mut Tern, dir: &std::path::Path, id: &str, entry: &str) {
	std::fs::write(dir.join("window.luau"), entry).expect("entry");
	let package = Package {
		dir:      dir.to_path_buf(),
		manifest: manifest::Manifest {
			schema: 1,
			id: id.to_owned(),
			name: id.to_owned(),
			version: String::from("0.1.0"),
			window: Some(String::from("window.luau")),
			..manifest::Manifest::default()
		},
		css:      String::new(),
	};
	let paths = Paths { plugins: dir.to_path_buf(), data: dir.join("data") };
	let plugin = WindowPlugin::start(
		&package,
		"window.luau",
		&paths,
		"test",
		stencil_thread::Wake::Noop,
		&Children::default(),
	)
	.expect("the entry loads");
	app.plugins = Window { plugins: vec![plugin], live: true, ..Window::default() };
	app.plugins.rebuild();
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{session::Session, settings::Settings};

	/// A Files pane button registered again under its id keeps its place
	/// with the new title and run; an unknown icon reads as `puzzle`; a
	/// click hands the handler the pane's folder, host, tab and selection
	/// and a `cx`, and what it registers meanwhile shows once it returns.
	#[test]
	fn files_buttons_replace_by_id_and_run_with_the_panes_folder_and_selection() {
		let dir = tempfile::tempdir().expect("tmp");
		let entry = r#"
			local tern = require("tern")
			local function noop() end
			local ok, err = pcall(tern.files.button, { id = "bad id", title = "x", run = noop })
			assert(not ok and string.find(tostring(err), "bad id", 1, true))
			tern.files.button({ id = "probe", title = "First", run = noop })
			tern.files.button({ id = "plain", title = "Plain", icon = "no-such-icon", run = noop })
			tern.files.button({
				id = "probe",
				title = "Probe",
				icon = "sparkle",
				run = function(files, cx)
					assert(cx ~= nil, "a cx follows the pane")
					tern.files.button({
						id = "probe",
						title = string.format("%s|%s|%s|%s", files.root, files.host, files.tab,
							table.concat(files.selection, ",")),
						icon = "sparkle",
						run = noop,
					})
				end,
			})
		"#;
		std::fs::write(dir.path().join("window.luau"), entry).expect("entry");
		let package = Package {
			dir:      dir.path().to_path_buf(),
			manifest: manifest::Manifest {
				schema: 1,
				id: String::from("probe"),
				name: String::from("Probe"),
				version: String::from("0.1.0"),
				window: Some(String::from("window.luau")),
				..manifest::Manifest::default()
			},
			css:      String::new(),
		};
		let paths = Paths { plugins: dir.path().to_path_buf(), data: dir.path().join("data") };
		let plugin = WindowPlugin::start(
			&package,
			"window.luau",
			&paths,
			"test",
			stencil_thread::Wake::Noop,
			&Children::default(),
		)
		.expect("the entry loads");
		let mut app = Tern::new(Session::new(Settings::default(), std::env::temp_dir(), true));
		app.plugins = Window { plugins: vec![plugin], live: true, ..Window::default() };
		app.plugins.rebuild();
		let button = |id: &str, title: &str, icon: &str| FilesButton {
			plugin: String::from("probe"),
			id:     id.to_owned(),
			title:  title.to_owned(),
			icon:   icon.to_owned(),
		};
		assert_eq!(app.plugins.files_buttons(), [
			button("probe", "Probe", "sparkle"),
			button("plain", "Plain", "puzzle"),
		]);

		let files = FilesInput {
			root:      Some(String::from("/work")),
			host:      String::from("box"),
			selection: vec![String::from("/work/a.rs"), String::from("/work/docs")],
			tab:       "files",
		};
		assert!(files_button(&mut app, "probe", "probe", &files));
		assert_eq!(
			app.plugins.files_buttons()[0].title,
			"/work|box|files|/work/a.rs,/work/docs",
			"the handler saw the pane, and its registration took effect when it returned"
		);
		assert!(!files_button(&mut app, "probe", "missing", &files), "no such button");
		assert!(!files_button(&mut app, "nobody", "probe", &files), "no such plugin");
	}

	/// The vertical sidebar's rows take their titles from
	/// `tern.chrome.tab_title`, as the horizontal tabs do.
	#[test]
	fn the_tab_title_formatter_titles_the_vertical_sidebar() {
		let dir = tempfile::tempdir().expect("tmp");
		let entry = r#"
			local tern = require("tern")
			tern.chrome.tab_title(function(tab) return "Formatted" end)
		"#;
		std::fs::write(dir.path().join("window.luau"), entry).expect("entry");
		let package = Package {
			dir:      dir.path().to_path_buf(),
			manifest: manifest::Manifest {
				schema: 1,
				id: String::from("titles"),
				name: String::from("Titles"),
				version: String::from("0.1.0"),
				window: Some(String::from("window.luau")),
				..manifest::Manifest::default()
			},
			css:      String::new(),
		};
		let paths = Paths { plugins: dir.path().to_path_buf(), data: dir.path().join("data") };
		let plugin = WindowPlugin::start(
			&package,
			"window.luau",
			&paths,
			"test",
			stencil_thread::Wake::Noop,
			&Children::default(),
		)
		.expect("the entry loads");
		let settings =
			Settings { tabs: crate::settings::TabOrientation::Vertical, ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
		app.plugins = Window { plugins: vec![plugin], live: true, ..Window::default() };
		app.plugins.rebuild();
		app.render();
		let labels: Vec<String> = app
			.ui
			.query_all(".tn-vt [aria-label]")
			.expect("parses")
			.into_iter()
			.filter_map(|n| app.ui.attr(n, "aria-label")?.text().map(|t| t.into_owned()))
			.collect();
		assert!(
			labels.iter().any(|l| l.starts_with("Formatted")),
			"a sidebar row shows the formatted title: {labels:?}"
		);
	}

	/// `tern.chrome.program_icon` choices reach the session once read, the
	/// first plugin's (in id order) for a program winning; nil takes one
	/// back, and an unknown icon or an empty program raises.
	#[test]
	fn program_icons_reach_the_session_first_plugin_first() {
		let dir = tempfile::tempdir().expect("tmp");
		let start = |id: &str, entry: &str| {
			let root = dir.path().join(id);
			std::fs::create_dir_all(&root).expect("dir");
			std::fs::write(root.join("window.luau"), entry).expect("entry");
			let package = Package {
				dir:      root.clone(),
				manifest: manifest::Manifest {
					schema: 1,
					id: id.to_owned(),
					name: id.to_owned(),
					version: String::from("0.1.0"),
					window: Some(String::from("window.luau")),
					..manifest::Manifest::default()
				},
				css:      String::new(),
			};
			let paths = Paths { plugins: dir.path().to_path_buf(), data: root.join("data") };
			WindowPlugin::start(
				&package,
				"window.luau",
				&paths,
				"test",
				stencil_thread::Wake::Noop,
				&Children::default(),
			)
			.expect("the entry loads")
		};
		let alpha = start(
			"alpha",
			r#"
			local tern = require("tern")
			local ok, err = pcall(tern.chrome.program_icon, "codex", "no-such-icon")
			assert(not ok and string.find(tostring(err), "unknown icon", 1, true))
			ok, err = pcall(tern.chrome.program_icon, " ", "sparkle")
			assert(not ok and string.find(tostring(err), "empty program", 1, true))
			tern.chrome.program_icon("Codex", "provider:openai")
			tern.chrome.program_icon("vim", "sparkle")
			tern.chrome.program_icon("vim", nil)
		"#,
		);
		let beta = start(
			"beta",
			r#"
			local tern = require("tern")
			tern.chrome.program_icon("codex", "sparkle")
			tern.chrome.program_icon("npm", "box")
		"#,
		);
		let mut app = Tern::new(Session::new(Settings::default(), std::env::temp_dir(), true));
		app.plugins = Window { plugins: vec![alpha, beta], live: true, ..Window::default() };
		app.plugins.rebuild();
		settle(&mut app);
		assert_eq!(app.session.plugin_icons, [
			(String::from("codex"), stencil_tern_icons::Icon::ProviderOpenai),
			(String::from("npm"), stencil_tern_icons::Icon::Box),
		]);
	}

	/// A canvas split the user let go of keeps its shares as its `sizes`
	/// (what `cx.canvas:get` reads and a recreated canvas draws), and every
	/// `canvas_resized` handler of its owner hears of it with them.
	#[test]
	fn a_canvas_split_let_go_of_keeps_its_shares_and_tells_its_owner() {
		use serde_json::json;
		use stencil_plugins::{
			block::canvas::{self, Change},
			catalog::CANVAS,
		};

		let dir = tempfile::tempdir().expect("tmp");
		let entry = r#"
			local tern = require("tern")
			local seen
			tern.on("canvas_resized", function(ev, cx)
				local kept = cx.canvas:get(ev.pane).view.p.sizes
				seen = string.format("%s %s %s %s %s", ev.owner, ev.node, ev.sizes[1],
					ev.sizes[2], kept[1])
			end)
			tern.on("canvas_resized", function(ev, cx)
				cx:toast("info", seen .. ", also heard")
			end)
		"#;
		std::fs::write(dir.path().join("window.luau"), entry).expect("entry");
		let package = Package {
			dir:      dir.path().to_path_buf(),
			manifest: manifest::Manifest {
				schema: 1,
				id: String::from("probe"),
				name: String::from("Probe"),
				version: String::from("0.1.0"),
				window: Some(String::from("window.luau")),
				..manifest::Manifest::default()
			},
			css:      String::new(),
		};
		let paths = Paths { plugins: dir.path().to_path_buf(), data: dir.path().join("data") };
		let plugin = WindowPlugin::start(
			&package,
			"window.luau",
			&paths,
			"test",
			stencil_thread::Wake::Noop,
			&Children::default(),
		)
		.expect("the entry loads");
		let mut app = Tern::new(Session::new(Settings::default(), std::env::temp_dir(), true));
		app.plugins = Window { plugins: vec![plugin], live: true, ..Window::default() };
		app.plugins.rebuild();
		let pane = app
			.session
			.new_plugin_block(
				crate::session::hosts::LOCAL,
				CANVAS,
				Vec::new(),
				None,
				crate::session::file::Where::Beside,
			)
			.expect("a canvas");
		let open = Change::from_value(&json!({
			"owner": "probe", "title": "Tasks",
			"view": {"k": "split", "p": {"key": "regions", "dir": "col", "sizes": [0.4, 0.6]},
				"c": [{"k": "col"}, {"k": "col"}]},
		}))
		.expect("a canvas change");
		app.session.write_canvas(pane, canvas::envelope(&open));
		// Handlers' toasts as the window shows them (rendering takes them out
		// of the session's queue).
		let shown = |app: &Tern| -> Vec<String> {
			let ui = &app.ui;
			ui.children(ui.body())
				.iter()
				.copied()
				.filter(|&node| ui.has_class(node, "toast"))
				.map(|node| ui.text_content(node))
				.collect()
		};
		let before = shown(&app).len();
		// What the split sends as the user lets go of its handle.
		let release = json!({"ev": "change", "id": "main.regions", "value": [0.55, 0.45]});
		crate::plugins::canvas_event(&mut app, pane, release);
		let kept = crate::plugins::cx::canvas::get(&app.session, pane)
			.and_then(|c| c.view)
			.expect("the canvas's view");
		assert_eq!(kept["p"]["sizes"], json!([0.55, 0.45]));
		assert_eq!(kept["p"]["dir"], "col", "the rest of the split as it was");
		assert_eq!(shown(&app)[before..], ["probe main.regions 0.55 0.45 0.55, also heard"]);
		// A `change` of a node that is no split: nothing kept, nobody told.
		let other = json!({"ev": "change", "id": "main.regions.0", "value": [1.0]});
		crate::plugins::canvas_event(&mut app, pane, other);
		assert_eq!(shown(&app).len(), before + 1);
	}
}
