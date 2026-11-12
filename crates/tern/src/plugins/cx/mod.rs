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
//! doubles, so this machine's ids go as they are and a remote host's are
//! packed below 2^53, where the id stays exact.

use std::{
	cell::{RefCell, RefMut},
	rc::Rc,
};

use mlua::{AnyUserData, Lua, LuaString, MetaMethod, Scope, Table, UserData, UserDataMethods};
use stencil_kit::ToastLevel;

use crate::{
	daemon::identity::WINDOW_KEY_ENV,
	plugins::ops::{Caller, app_id, lua_id},
	session::Toast,
	view::{Tern, commands::Command, file},
};

pub mod actions;
pub mod agents;
mod ask;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod board;
mod browser;
pub mod canvas;
mod carly;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod db;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod docs;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod git;
mod layout;
pub mod layout_ext;
mod notebook;
pub mod places;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod procs;
mod read;
mod screen;
mod session;
pub mod settings;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod settle;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod whiteboard;
mod workspace;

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
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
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
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	Space { name: "whiteboard", luau: "WhiteboardCx" },
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	Space { name: "docs", luau: "DocsCx" },
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	Space { name: "board", luau: "BoardCx" },
	Space { name: "browser", luau: "BrowserCx" },
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	Space { name: "db", luau: "DbCx" },
	Space { name: "settings", luau: "SettingsCx" },
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	Space { name: "git", luau: "GitCx" },
	Space { name: "notebook", luau: "NotebookCx" },
	Space { name: "screen", luau: "ScreenCx" },
	Space { name: "actions", luau: "ActionsCx" },
	Space { name: "agents", luau: "AgentsCx" },
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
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
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		"whiteboard" => scope.create_userdata(whiteboard::WhiteboardCx { app, caller }),
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		"docs" => scope.create_userdata(docs::DocsCx { app, caller }),
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		"board" => scope.create_userdata(board::BoardCx { app }),
		"browser" => scope.create_userdata(browser::BrowserCx { app }),
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		"db" => scope.create_userdata(db::DbCx { app }),
		"settings" => scope.create_userdata(settings::SettingsCx { app }),
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		"git" => scope.create_userdata(git::GitCx { app }),
		"notebook" => scope.create_userdata(notebook::NotebookCx { app }),
		"screen" => scope.create_userdata(screen::ScreenCx { app }),
		"actions" => scope.create_userdata(actions::ActionsCx { app }),
		"agents" => scope.create_userdata(agents::AgentsCx { app, caller }),
		#[cfg(not(any(target_os = "ios", target_os = "android")))]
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
	// Processes the call starts script this window: its key, which a
	// reconnect may have changed since the last call.
	stencil_plugins::vm::Vm::set_process_env(lua, WINDOW_KEY_ENV, app.session.window_key());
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

/// The window, unless the `cx` is already in use further up the stack.
fn borrow<'b, 'a>(app: &'b Shared<'a>) -> mlua::Result<RefMut<'b, &'a mut Tern>> {
	app.try_borrow_mut()
		.map_err(|_| mlua::Error::runtime("cx is already in use"))
}

/// The pane string `spec` names: a Lua id written out ([`app_id`]: what
/// `cx` hands out, `tern ls`'s ids on this machine), else what
/// [`Session::resolve`](crate::session::Session::resolve) makes of it
/// (`@focused`, a title, a program name).
fn resolve_spec(session: &crate::session::Session, spec: &str) -> Option<u64> {
	spec
		.trim()
		.parse::<i64>()
		.ok()
		.and_then(|n| session.resolve(&app_id(n).to_string()))
		.or_else(|| session.resolve(spec))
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
				crate::plugins::ops::layout::begin(&mut app, &cx.caller);
				let shown = layout_ext::Shown::capture(&app.session);

				let result = crate::plugins::ops::layout::open(&mut app, &target, how.as_deref())
					.map_err(mlua::Error::runtime);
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
			borrow(&cx.app)?.ui.copy(text);
			Ok(())
		});
		// What `tern … --window` takes and `tern inspect` lists: "" for the
		// first window.
		methods.add_method("window_key", |_, cx, ()| {
			Ok(borrow(&cx.app)?.session.window_key().to_owned())
		});
		methods.add_method(
			"new_block",
			|_, cx, (kind, args, how, opts):
				(String, Option<Vec<String>>, Option<String>, Option<Table>)| {
				let reveal = layout_ext::reveal(opts.as_ref())?;
				let placement = layout_ext::Placement::parse(opts.as_ref())?;
				let mut app = borrow(&cx.app)?;
				let shown = layout_ext::Shown::capture(&app.session);
				let focus = app.session.focus_id();
				let how = match how.as_deref() {
					None => file::Where::Default,
					Some(name) => super::how(name, focus)
						.ok_or_else(|| mlua::Error::runtime(format!("unknown how `{name}`")))?,
				};
				let how = placement.place(&app.session, how)?;
				let host = app.session.current_host();
				let pane = app.session
					.new_plugin_block(host, &kind, args.unwrap_or_default(), None, how);
				if let Some(pane) = pane {
					placement.size(&mut app, pane, how);
				}
				if !reveal { shown.restore(&mut app.session); }
				Ok(pane.map(lua_id))
			},
		);
	}
}

#[cfg(all(test, unix))]
mod tests {
	use std::{path::PathBuf, time::Duration};

	use mlua::MultiValue;
	use stencil_plugins::{
		clock::Clock,
		vm::{Context, Owner, Profile, Setup, Vm},
	};

	use super::{Caller, scoped};
	use crate::{session::Session, settings::Settings, view::Tern};

	/// Generous: a loaded test run must not trip the window's budget.
	const BUDGET: Duration = Duration::from_secs(10);

	struct Dir(PathBuf);
	impl Drop for Dir {
		fn drop(&mut self) {
			let _ = std::fs::remove_dir_all(&self.0);
		}
	}

	/// Runs `code` as a plugin handler with `cx` in scope.
	fn run<R: mlua::FromLuaMulti>(vm: &Vm, app: &mut Tern, code: &str) -> R {
		vm.call("test", BUDGET, |lua| {
			scoped(lua, app, &Caller::Plugin(String::from("test")), |cx| {
				lua.globals().set("cx", cx)?;
				lua.load(code).eval::<R>()
			})
		})
		.expect("the handler runs")
	}

	#[test]
	fn a_plugin_knows_its_window_key_and_its_processes_script_that_window() {
		let dir = Dir(std::env::temp_dir().join(format!("tern-cx-key-{}", std::process::id())));
		std::fs::create_dir_all(&dir.0).expect("VM dir");
		let vm = Vm::new(Setup {
			context: Context::Window,
			owner:   Owner { id: "test".into(), name: "Test".into(), dir: dir.0.clone() },
			data:    dir.0.join("data"),
			wake:    stencil_thread::Wake::Noop,
			clock:   Clock::default(),
			profile: Profile::Plugin,
		})
		.expect("VM");
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		assert_eq!(run::<String>(&vm, &mut app, "return cx:window_key()"), "");
		app.session.set_window_key(String::from("2"));
		assert_eq!(run::<String>(&vm, &mut app, "return cx:window_key()"), "2");
		run::<()>(
			&vm,
			&mut app,
			r#"tern.process.run({"sh", "-c", "printf %s \"$TERN_WINDOW_KEY\""}, function(r) got = r.stdout end)"#,
		);
		let deadline = std::time::Instant::now() + BUDGET;
		let ready = loop {
			let ready = vm.ready();
			if !ready.is_empty() {
				break ready;
			}
			assert!(std::time::Instant::now() < deadline, "the process ended");
			std::thread::sleep(Duration::from_millis(10));
		};
		for r in ready {
			vm.call(r.hook, BUDGET, |_| r.func.call::<()>(MultiValue::from_vec(r.args)))
				.expect("the callback runs");
		}
		assert_eq!(run::<String>(&vm, &mut app, "return got"), "2");
	}
}
