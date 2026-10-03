//! The `cx` window handlers get: userdata over `&mut Tern` made with
//! [`Lua::scope`], so it works only while the handler runs (a `cx` a plugin
//! keeps errors when used later), with `cx.session` (panes and tabs) and
//! `cx.layout` (arranging them) beside its actions.
//!
//! Pane and tab ids cross into Lua as numbers ([`lua_id`]): Luau numbers are
//! doubles, so a remote host's tag moves from bit 56 down to bit 44, where
//! the id stays exact.

use std::{
	cell::{RefCell, RefMut},
	path::PathBuf,
	rc::Rc,
};

use mlua::{AnyUserData, Lua, Table, UserData, UserDataFields, UserDataMethods};
use stencil_kit::ToastLevel;
use stencil_termview::TermHost;

use crate::{
	layout::{Dir, Place, Rect},
	session::{Launch, PluginBlock, Toast, hosts},
	view::{Tern, commands::Command, file},
};

/// The window every part of one `cx` reaches.
type Shared<'a> = Rc<RefCell<&'a mut Tern>>;

/// Where a remote host's tag sits in a Lua id.
const LUA_SHIFT: u32 = 44;
/// The daemon's own bits of a Lua id.
const LUA_NATIVE: u64 = (1 << LUA_SHIFT) - 1;

/// Runs `f` with a fresh `cx` over `app`. The `cx`, its `session` and its
/// `layout` stop working when `f` returns.
pub(super) fn scoped<R>(
	lua: &Lua,
	app: &mut Tern,
	f: impl FnOnce(AnyUserData) -> mlua::Result<R>,
) -> mlua::Result<R> {
	let app: Shared<'_> = Rc::new(RefCell::new(app));
	lua.scope(|scope| {
		let session = scope.create_userdata(SessionCx(Rc::clone(&app)))?;
		let layout = scope.create_userdata(LayoutCx(Rc::clone(&app)))?;
		let cx = scope.create_userdata(Cx { app: Rc::clone(&app), session, layout })?;
		f(cx)
	})
}

/// Pane or tab id `id` as a Lua number: exact in a double.
pub(super) fn lua_id(id: u64) -> i64 {
	let id = (u64::from(hosts::host_of(id)) << LUA_SHIFT) | (hosts::native(id) & LUA_NATIVE);
	i64::try_from(id).unwrap_or(i64::MAX)
}

/// The pane or tab id Lua number `n` names ([`lua_id`]'s inverse).
pub(super) fn app_id(n: i64) -> u64 {
	let n = n.cast_unsigned();
	let host = hosts::HostId::try_from(n >> LUA_SHIFT).unwrap_or(hosts::LOCAL);
	hosts::tagged(host, n & LUA_NATIVE)
}

/// The window, unless the `cx` is already in use further up the stack.
fn borrow<'b, 'a>(app: &'b Shared<'a>) -> mlua::Result<RefMut<'b, &'a mut Tern>> {
	app.try_borrow_mut()
		.map_err(|_| mlua::Error::runtime("cx is already in use"))
}

/// A side named `right`, `down`, `left` or `up`.
fn dir(name: &str) -> mlua::Result<Dir> {
	match name {
		"right" => Ok(Dir::Right),
		"down" => Ok(Dir::Down),
		"left" => Ok(Dir::Left),
		"up" => Ok(Dir::Up),
		_ => {
			Err(mlua::Error::runtime(format!("unknown direction `{name}` (right, down, left or up)")))
		},
	}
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

/// What a `launch` table asks a new pane to run (none: the shell).
fn launch(spec: Option<&Table>) -> mlua::Result<Launch> {
	let Some(spec) = spec else {
		return Ok(Launch::default());
	};
	let block = spec.get::<Option<String>>("block")?.map(|kind| -> mlua::Result<_> {
		Ok(PluginBlock { kind, args: spec.get::<Option<Vec<String>>>("args")?.unwrap_or_default() })
	});
	Ok(Launch {
		cwd:     spec.get::<Option<String>>("cwd")?.map(PathBuf::from),
		command: spec.get("command")?,
		block:   block.transpose()?,
	})
}

/// What `cx` is: the window's actions, with `session` and `layout` beside
/// them.
struct Cx<'a> {
	/// The window.
	app:     Shared<'a>,
	/// `cx.session`.
	session: AnyUserData,
	/// `cx.layout`.
	layout:  AnyUserData,
}

impl UserData for Cx<'_> {
	fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
		fields.add_field_method_get("session", |_, cx| Ok(cx.session.clone()));
		fields.add_field_method_get("layout", |_, cx| Ok(cx.layout.clone()));
	}

	fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
		methods.add_method("run", |_, cx, (pane, text): (i64, String)| {
			let mut app = borrow(&cx.app)?;
			let pane = app_id(pane);
			let term = app
				.session
				.pane_mut(pane)
				.and_then(|p| p.term.as_mut())
				.ok_or_else(|| mlua::Error::runtime("no program runs in that pane"))?;
			term.write(text.as_bytes());
			Ok(())
		});
		methods.add_method("open", |_, cx, (target, how): (String, Option<String>)| {
			let mut app = borrow(&cx.app)?;
			open(&mut app, &target, how.as_deref())
		});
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
			|_, cx, (kind, args, how): (String, Option<Vec<String>>, Option<String>)| {
				let mut app = borrow(&cx.app)?;
				let focus = app.session.focus_id();
				let how = match how.as_deref() {
					None => file::Where::Default,
					Some(name) => super::how(name, focus)
						.ok_or_else(|| mlua::Error::runtime(format!("unknown how `{name}`")))?,
				};
				let host = app.session.current_host();
				Ok(app
					.session
					.new_plugin_block(host, &kind, args.unwrap_or_default(), None, how)
					.map(lua_id))
			},
		);
	}
}

/// `cx:open(target, how?)`: Tern's own open (routes don't run again). With
/// `how`, a path opens in a file block there; anything else opens as a
/// link from the focused pane would.
fn open(app: &mut Tern, target: &str, how: Option<&str>) -> mlua::Result<()> {
	let focus = app.session.focus_id();
	if let Some(name) = how {
		let how = super::how(name, focus)
			.ok_or_else(|| mlua::Error::runtime(format!("unknown how `{name}`")))?;
		let path = file::file_url(target).or_else(|| match focus {
			Some(id) => file::link_path(app, id, target),
			None => std::path::Path::new(target)
				.is_absolute()
				.then(|| (PathBuf::from(target), None, None)),
		});
		if let Some((path, line, col)) = path {
			let host = focus.map_or(hosts::LOCAL, hosts::host_of);
			file::open(app, file::Open { file: file::FileRef { host, path }, line, col, how });
			return Ok(());
		}
	}
	app.open_url(focus.unwrap_or_default(), target, stencil_ui::Modifiers::default());
	Ok(())
}

/// `cx.session`: the window's panes and tabs.
struct SessionCx<'a>(Shared<'a>);

impl UserData for SessionCx<'_> {
	fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
		methods.add_method("panes", |lua, cx, ()| {
			let app = borrow(&cx.0)?;
			let s = &app.session;
			let list = lua.create_table()?;
			for pane in s
				.panes
				.iter()
				.filter(|p| s.tabs.iter().any(|t| t.holds(p.id)))
			{
				list.push(super::window::pane_table(lua, &super::PaneInput::of(pane))?)?;
			}
			Ok(list)
		});
		methods.add_method("tabs", |lua, cx, ()| {
			let app = borrow(&cx.0)?;
			let list = lua.create_table()?;
			for tab in &app.session.tabs {
				let input = super::TabInput::of(&app.session, tab);
				list.push(super::window::tab_table(lua, &input)?)?;
			}
			Ok(list)
		});
		methods.add_method("focused", |_, cx, ()| Ok(borrow(&cx.0)?.session.focus_id().map(lua_id)));
		methods.add_method("resolve", |_, cx, spec: String| {
			Ok(borrow(&cx.0)?.session.resolve(&spec).map(lua_id))
		});
	}
}

/// `cx.layout`: arranging panes and tabs. Focus is this window's own: other
/// windows don't follow.
struct LayoutCx<'a>(Shared<'a>);

impl UserData for LayoutCx<'_> {
	fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
		methods.add_method("new_tab", |_, cx, spec: Option<Table>| {
			let launch = launch(spec.as_ref())?;
			Ok(borrow(&cx.0)?.session.new_tab_with(launch).map(lua_id))
		});
		methods.add_method("split", |_, cx, (target, side, spec): (i64, String, Option<Table>)| {
			let side = dir(&side)?;
			let launch = launch(spec.as_ref())?;
			Ok(borrow(&cx.0)?
				.session
				.split_at(app_id(target), side, launch)
				.map(lua_id))
		});
		methods.add_method("focus", |_, cx, pane: i64| {
			borrow(&cx.0)?.session.focus(app_id(pane));
			Ok(())
		});
		methods.add_method("close", |_, cx, pane: i64| {
			borrow(&cx.0)?.session.close_pane(app_id(pane));
			Ok(())
		});
		methods.add_method("move", |_, cx, (pane, target, side): (i64, i64, String)| {
			let side = dir(&side)?;
			Ok(borrow(&cx.0)?
				.session
				.move_pane(app_id(pane), app_id(target), Place::Edge(side)))
		});
		methods.add_method("resize", |_, cx, (pane, side, cells): (i64, String, f64)| {
			let side = dir(&side)?;
			let mut app = borrow(&cx.0)?;
			Ok(resize(&mut app, app_id(pane), side, cells))
		});
		methods.add_method("tab", |_, cx, spec: Table| {
			let mut app = borrow(&cx.0)?;
			workspace(&mut app, &spec)
		});
	}
}

/// Moves pane `pane`'s nearest divider toward `side` by about `cells` of
/// its cells (negative: the other way); false when no split runs that way.
fn resize(app: &mut Tern, pane: u64, side: Dir, cells: f64) -> bool {
	let side = if cells < 0.0 {
		match side {
			Dir::Left => Dir::Right,
			Dir::Right => Dir::Left,
			Dir::Up => Dir::Down,
			Dir::Down => Dir::Up,
		}
	} else {
		side
	};
	let s = &app.session;
	let Some(tab) = s.tabs.iter().find(|t| t.root.contains(pane)) else {
		return false;
	};
	let (rects, _) = tab.root.layout(Rect::FULL);
	let Some(rect) = rects.iter().find(|(id, _)| *id == pane).map(|(_, r)| *r) else {
		return false;
	};
	let (cols, rows) = s
		.pane(pane)
		.and_then(|p| p.term.as_ref())
		.map_or((80, 24), |t| (t.screen().cols(), t.screen().rows()));
	let (share, count) = match side {
		Dir::Left | Dir::Right => (rect.w, cols),
		Dir::Up | Dir::Down => (rect.h, rows),
	};
	let step = (cells.abs() as f32) * share / f32::from(count.max(1));
	let floor = crate::view::stage::floor(app);
	app.session.resize_pane(pane, side, step, floor)
}

/// `cx.layout:tab(spec)`: a tab whose first leaf runs `spec`'s leftmost
/// launch, split by successive [`Session::split_at`]s into `spec`'s tree
/// (`[1]` and `[2]` the sides of `split`; `cwd` inherited downwards), named
/// `spec.name`; returns the tab's id (`None`: the first leaf could not
/// start) and, when a pane could not start, an error naming it. A split
/// whose new side could not start is left out with its subtree while the
/// rest is built.
///
/// [`Session::split_at`]: crate::session::Session::split_at
fn workspace(app: &mut Tern, spec: &Table) -> mlua::Result<(Option<i64>, Option<String>)> {
	let cwd: Option<String> = spec.get("cwd")?;
	let first = leaf(spec, cwd.as_deref())?;
	let what = describe(&first);
	let Some(pane) = app.session.new_tab_with(first) else {
		return Ok((None, Some(format!("could not start {what}"))));
	};
	let mut missing = Vec::new();
	let filled = fill(app, spec, pane, cwd.as_deref(), &mut missing);
	let tab = app
		.session
		.tabs
		.iter()
		.find(|t| t.root.contains(pane))
		.map(|t| t.id);
	if let (Some(tab), Some(name)) = (tab, spec.get::<Option<String>>("name")?) {
		app.session.name_tab(tab, Some(&name));
	}
	filled?;
	let error = (!missing.is_empty()).then(|| format!("could not start {}", missing.join(", ")));
	Ok((tab.map(lua_id), error))
}

/// How an error names the pane `launch` would have run.
fn describe(launch: &Launch) -> String {
	match (&launch.block, &launch.command) {
		(Some(block), _) => format!("block `{}`", block.kind),
		(None, Some(command)) => format!("`{command}`"),
		(None, None) => String::from("a shell"),
	}
}

/// What the leftmost leaf of `spec` runs (`cwd` from above unless a node on
/// the way names its own).
fn leaf(spec: &Table, cwd: Option<&str>) -> mlua::Result<Launch> {
	let own: Option<String> = spec.get("cwd")?;
	let cwd = own.as_deref().or(cwd);
	if let Some(first) = spec.get::<Option<Table>>(1)? {
		return leaf(&first, cwd);
	}
	let mut launch = launch(spec.get::<Option<Table>>("launch")?.as_ref())?;
	if launch.cwd.is_none() {
		launch.cwd = cwd.map(PathBuf::from);
	}
	Ok(launch)
}

/// Lays `spec`'s tree out from pane `pane`, which already runs its leftmost
/// leaf. A split whose new side could not start is left out with its
/// subtree and named in `missing`; the rest is still built.
fn fill(
	app: &mut Tern,
	spec: &Table,
	pane: u64,
	cwd: Option<&str>,
	missing: &mut Vec<String>,
) -> mlua::Result<()> {
	let own: Option<String> = spec.get("cwd")?;
	let cwd = own.as_deref().or(cwd);
	let (Some(first), Some(second)) = (spec.get::<Option<Table>>(1)?, spec.get::<Option<Table>>(2)?)
	else {
		return Ok(());
	};
	let side = dir(
		spec
			.get::<Option<String>>("split")?
			.as_deref()
			.unwrap_or("right"),
	)?;
	let launch = leaf(&second, cwd)?;
	let what = describe(&launch);
	let other = app.session.split_at(pane, side, launch);
	fill(app, &first, pane, cwd, missing)?;
	match other {
		Some(other) => fill(app, &second, other, cwd, missing),
		None => {
			missing.push(what);
			Ok(())
		},
	}
}
