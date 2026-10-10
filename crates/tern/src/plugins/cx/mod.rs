//! The `cx` window handlers get: userdata over `&mut Tern` made with
//! [`Lua::scope`], so it works only while the handler runs (a `cx` a plugin
//! keeps errors when used later), with one namespace per domain beside its
//! actions: `cx.session` (panes and tabs), `cx.layout` (arranging them),
//! `cx.canvas`, `cx.whiteboard`, `cx.browser`, … ([`SPACES`]).
//!
//! A new domain is a file with a scoped userdata (`app` and `caller`), a row
//! in [`SPACES`] and an arm in [`space`]; Carly's `cx` proxy and `help` read
//! [`SPACES`]. Methods for an existing namespace go in a domain file with
//! `methods<'a, M: UserDataMethods<SessionCx<'a>>>`, registered from
//! `SessionCx::add_methods` (likewise for `LayoutCx`). Stored contexts expire.
//!
//! Pane and tab ids cross into Lua as numbers ([`lua_id`]): Luau numbers are
//! doubles, so a remote host's tag moves from bit 56 down to bit 44, where
//! the id stays exact.

use std::{
	cell::{RefCell, RefMut},
	path::PathBuf,
	rc::Rc,
};

use mlua::{AnyUserData, Lua, LuaString, MetaMethod, Scope, Table, UserData, UserDataMethods};
use stencil_kit::ToastLevel;
use stencil_termview::TermHost;

use crate::{
	session::{Toast, hosts},
	view::{Tern, commands::Command, file},
};

pub mod actions;
pub mod agents;
mod ask;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
mod board;
mod browser;
pub mod canvas;
mod carly;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
mod db;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
mod docs;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
mod git;
mod layout;
pub mod layout_ext;
mod notebook;
pub mod places;
#[cfg(not(target_os = "ios"))]
pub mod procs;
mod read;
mod screen;
mod session;
pub mod settings;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
mod settle;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
mod whiteboard;
mod workspace;

/// Who a window context acts for.
#[derive(Clone, Debug)]
pub enum Caller {
	/// A loaded plugin's window half.
	Plugin(String),
	/// Carly's window VM.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	Carly {
		/// What started the turn, for arrangement Undo grouping only.
		origin: stencil_carly::Origin,
		/// The turn whose arrangement edits share an Undo snapshot.
		turn:   u64,
	},
}

impl Caller {
	/// Whether it is Carly, whose prompts light an agent's edge glow
	/// ([`Pane::carly_working`](crate::session::Pane::carly_working)); a
	/// plugin's do not.
	pub(crate) const fn is_carly(&self) -> bool {
		match self {
			Self::Plugin(_) => false,
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Self::Carly { .. } => true,
		}
	}
}

/// The session context passed to domain method registration.
pub(super) struct SessionCx<'a> {
	/// The scoped window.
	pub(super) app: Shared<'a>,
}

impl UserData for SessionCx<'_> {
	fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
		session::methods(methods);
		layout_ext::session_methods(methods);
		read::methods(methods);
		canvas::session_methods(methods);
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		settle::methods(methods);
	}
}

/// The layout context passed to domain method registration.
pub(super) struct LayoutCx<'a> {
	/// The scoped window.
	pub(super) app:    Shared<'a>,
	/// Caller identity for arrangement Undo grouping.
	pub(super) caller: Rc<Caller>,
}

impl UserData for LayoutCx<'_> {
	fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
		layout::methods(methods);
		layout_ext::methods(methods);
	}
}

/// The window every part of one `cx` reaches.
type Shared<'a> = Rc<RefCell<&'a mut Tern>>;

/// Where a remote host's tag sits in a Lua id.
const LUA_SHIFT: u32 = 44;
/// The daemon's own bits of a Lua id.
const LUA_NATIVE: u64 = (1 << LUA_SHIFT) - 1;

/// One `cx.<name>` namespace and the Luau type `tern.d.luau` declares for it.
pub struct Space {
	/// The field name (`cx.session`).
	pub name: &'static str,
	/// Its declared type (`SessionCx`), what Carly's `help` shows.
	pub luau: &'static str,
}

/// Every `cx` namespace, in `help` order.
pub const SPACES: &[Space] = &[
	Space { name: "session", luau: "SessionCx" },
	Space { name: "sessions", luau: "SessionsCx" },
	Space { name: "hosts", luau: "HostsCx" },
	Space { name: "layout", luau: "LayoutCx" },
	Space { name: "canvas", luau: "CanvasCx" },
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	Space { name: "whiteboard", luau: "WhiteboardCx" },
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	Space { name: "docs", luau: "DocsCx" },
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	Space { name: "board", luau: "BoardCx" },
	Space { name: "browser", luau: "BrowserCx" },
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	Space { name: "db", luau: "DbCx" },
	Space { name: "settings", luau: "SettingsCx" },
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	Space { name: "git", luau: "GitCx" },
	Space { name: "notebook", luau: "NotebookCx" },
	Space { name: "screen", luau: "ScreenCx" },
	Space { name: "actions", luau: "ActionsCx" },
	Space { name: "agents", luau: "AgentsCx" },
	#[cfg(not(target_os = "ios"))]
	Space { name: "procs", luau: "ProcsCx" },
];

/// Builds namespace `name` ([`SPACES`]) for one scoped call.
fn space<'scope, 'env>(
	name: &str,
	scope: &'scope Scope<'scope, 'env>,
	app: &Shared<'env>,
	caller: &Rc<Caller>,
) -> mlua::Result<AnyUserData> {
	let app = Rc::clone(app);
	let caller = Rc::clone(caller);
	match name {
		"session" => scope.create_userdata(SessionCx { app }),
		"sessions" => scope.create_userdata(places::SessionsCx { app }),
		"hosts" => scope.create_userdata(places::HostsCx { app }),
		"layout" => scope.create_userdata(LayoutCx { app, caller }),
		"canvas" => scope.create_userdata(canvas::CanvasCx { app, caller }),
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		"whiteboard" => scope.create_userdata(whiteboard::WhiteboardCx { app, caller }),
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		"docs" => scope.create_userdata(docs::DocsCx { app, caller }),
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		"board" => scope.create_userdata(board::BoardCx { app }),
		"browser" => scope.create_userdata(browser::BrowserCx { app }),
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		"db" => scope.create_userdata(db::DbCx { app }),
		"settings" => scope.create_userdata(settings::SettingsCx { app }),
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		"git" => scope.create_userdata(git::GitCx { app }),
		"notebook" => scope.create_userdata(notebook::NotebookCx { app }),
		"screen" => scope.create_userdata(screen::ScreenCx { app }),
		"actions" => scope.create_userdata(actions::ActionsCx { app }),
		"agents" => scope.create_userdata(agents::AgentsCx { app, caller }),
		#[cfg(not(target_os = "ios"))]
		"procs" => scope.create_userdata(procs::ProcsCx { app }),
		_ => Err(mlua::Error::runtime(format!("no cx namespace `{name}`"))),
	}
}

/// Runs `f` with a fresh `cx` over `app`. The `cx` and its namespaces stop
/// working when `f` returns.
pub fn scoped<R>(
	lua: &Lua,
	app: &mut Tern,
	caller: &Caller,
	f: impl FnOnce(AnyUserData) -> mlua::Result<R>,
) -> mlua::Result<R> {
	let caller = Rc::new(caller.clone());
	let app: Shared<'_> = Rc::new(RefCell::new(app));
	lua.scope(|scope| {
		let spaces = SPACES
			.iter()
			.map(|s| Ok((s.name, space(s.name, scope, &app, &caller)?)))
			.collect::<mlua::Result<Vec<_>>>()?;
		let cx = scope.create_userdata(Cx { app: Rc::clone(&app), caller, spaces })?;
		let previous: Option<AnyUserData> = lua.named_registry_value("tern.window.cx")?;
		lua.set_named_registry_value("tern.window.cx", cx.clone())?;
		let result = f(cx);
		lua.set_named_registry_value("tern.window.cx", previous)?;
		result
	})
}

/// The current scoped window, never a context saved by plugin code.
pub fn current(lua: &Lua) -> mlua::Result<AnyUserData> {
	lua.named_registry_value::<Option<AnyUserData>>("tern.window.cx")?
		.ok_or_else(|| mlua::Error::runtime("tern.carly: needs a scoped window callback"))
}

/// Pane or tab id `id` as a Lua number: exact in a double.
pub fn lua_id(id: u64) -> i64 {
	let id = (u64::from(hosts::host_of(id)) << LUA_SHIFT) | (hosts::native(id) & LUA_NATIVE);
	i64::try_from(id).unwrap_or(i64::MAX)
}

/// The pane or tab id Lua number `n` names ([`lua_id`]'s inverse).
pub fn app_id(n: i64) -> u64 {
	let n = n.cast_unsigned();
	let host = hosts::HostId::try_from(n >> LUA_SHIFT).unwrap_or(hosts::LOCAL);
	hosts::tagged(host, n & LUA_NATIVE)
}

/// The window, unless the `cx` is already in use further up the stack.
fn borrow<'b, 'a>(app: &'b Shared<'a>) -> mlua::Result<RefMut<'b, &'a mut Tern>> {
	app.try_borrow_mut()
		.map_err(|_| mlua::Error::runtime("cx is already in use"))
}

/// A toast level named `success`, `info` or `error`.
fn level(name: &str) -> mlua::Result<ToastLevel> {
	match name {
		"success" => Ok(ToastLevel::Success),
		"info" => Ok(ToastLevel::Info),
		"error" => Ok(ToastLevel::Error),
		_ => {
			Err(mlua::Error::runtime(format!("unknown toast level `{name}` (success, info or error)")))
		},
	}
}

/// What `cx` is: the window's actions, with its namespaces ([`SPACES`])
/// beside them.
struct Cx<'a> {
	/// The window.
	app:    Shared<'a>,
	/// The caller's identity.
	caller: Rc<Caller>,
	/// The namespaces, by name ([`SPACES`]).
	spaces: Vec<(&'static str, AnyUserData)>,
}

impl UserData for Cx<'_> {
	fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
		carly::methods(methods);
		ask::methods(methods);
		methods.add_meta_method(MetaMethod::ToString, |_, _, ()| Ok("<cx>"));
		// Methods win; any other key is a namespace or nil.
		methods.add_meta_method(MetaMethod::Index, |_, cx, key: LuaString| {
			let key = key.to_str()?;
			Ok(cx
				.spaces
				.iter()
				.find(|(name, _)| *name == &*key)
				.map(|(_, space)| space.clone()))
		});
		methods.add_method("run", |_, cx, (pane, text): (i64, String)| {
			let mut app = borrow(&cx.app)?;
			let pane = app
				.session
				.pane_mut(app_id(pane))
				.ok_or_else(|| mlua::Error::runtime("no program runs in that pane"))?;
			let term = pane
				.term
				.as_mut()
				.ok_or_else(|| mlua::Error::runtime("no program runs in that pane"))?;
			term.write(text.as_bytes());
			// A line Carly submits to an agent is her prompt.
			if cx.caller.is_carly() && text.ends_with('\r') && !text.trim().is_empty() {
				pane.carly_prompted();
			}
			Ok(())
		});
		methods.add_method(
			"open",
			|_, cx, (target, how, opts): (String, Option<String>, Option<Table>)| {
				let reveal = layout_ext::reveal(opts.as_ref())?;
				let mut app = borrow(&cx.app)?;
				layout_ext::begin(&mut app, &cx.caller);
				let shown = layout_ext::Shown::capture(&app.session);

				let result = open(&mut app, &target, how.as_deref());
				if !reveal {
					shown.restore(&mut app.session);
				}
				result
			},
		);
		methods.add_method("command", |_, cx, id: String| {
			let command = Command::from_id(&id)
				.ok_or_else(|| mlua::Error::runtime(format!("unknown command `{id}`")))?;
			let mut app = borrow(&cx.app)?;
			command.run(&mut app);
			Ok(())
		});
		methods.add_method(
			"toast",
			|_, cx, (level_name, text, sub): (String, String, Option<String>)| {
				let level = level(&level_name)?;
				let mut app = borrow(&cx.app)?;
				app.session.toasts.push(Toast {
					level,
					text,
					sub: sub.unwrap_or_default(),
					pane: None,
				});
				Ok(())
			},
		);
		methods.add_method("copy", |_, cx, text: String| {
			borrow(&cx.app)?.ui.input.copied = Some(text);
			Ok(())
		});
		methods.add_method(
			"new_block",
			|_, cx, (kind, args, how, opts):
				(String, Option<Vec<String>>, Option<String>, Option<Table>)| {
				let reveal = layout_ext::reveal(opts.as_ref())?;
				let mut app = borrow(&cx.app)?;
				let shown = layout_ext::Shown::capture(&app.session);
				let focus = app.session.focus_id();
				let how = match how.as_deref() {
					None => file::Where::Default,
					Some(name) => super::how(name, focus)
						.ok_or_else(|| mlua::Error::runtime(format!("unknown how `{name}`")))?,
				};
				let host = app.session.current_host();
				let pane = app.session
					.new_plugin_block(host, &kind, args.unwrap_or_default(), None, how);
				if !reveal { shown.restore(&mut app.session); }
				Ok(pane.map(lua_id))
			},
		);
	}
}

/// Opens paths and URLs with the window plugin API's placement behavior.
fn open(app: &mut Tern, target: &str, how: Option<&str>) -> mlua::Result<()> {
	let focus = app.session.focus_id();
	if let Some(name) = how {
		let how = super::how(name, focus)
			.ok_or_else(|| mlua::Error::runtime(format!("unknown how `{name}`")))?;
		let host = focus.map_or(hosts::LOCAL, hosts::host_of);
		let path = file::file_url(target, host).or_else(|| match focus {
			Some(id) => file::link_path(app, id, target),
			None => std::path::Path::new(target)
				.is_absolute()
				.then(|| (PathBuf::from(target), None, None)),
		});
		if let Some((path, line, col)) = path {
			file::open(app, file::Open { file: file::FileRef { host, path }, line, col, how });
			return Ok(());
		}
	}
	app.open_url(focus.unwrap_or_default(), target, stencil_ui::Modifiers::default());
	Ok(())
}
