//! Focus-neutral arrangement operations shared by plugins and Carly.

use mlua::{Lua, Table, UserData, UserDataMethods, Value};

use super::{Caller, LayoutCx, SessionCx, app_id, borrow, layout::dir, lua_id};
/// Restores the session's visible focus and private focus-event bookkeeping.
pub(crate) use crate::session::Shown;
use crate::{
	layout::{Corner, Place},
	session::{
		Arrange, Arranged, Arrangement, Grouping, Rest, Session, TabColor, TabGroup, TabTree,
	},
	view::Tern,
};

/// Groups arrangement edits from one Carly turn into a single Undo snapshot.
pub(crate) fn begin(app: &mut Tern, caller: &Caller) {
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	if let Caller::Carly { origin, turn } = caller
		&& app
			.carly
			.arrangement
			.as_ref()
			.is_none_or(|(old, ..)| old != turn)
	{
		app.carly.arrangement = Some((*turn, *origin, app.session.snapshot()));
	}
	#[cfg(any(target_arch = "wasm32", target_os = "ios"))]
	let _ = (app, caller);
}

/// Whether an operation should reveal its result (the default).
pub(super) fn reveal(opts: Option<&Table>) -> mlua::Result<bool> {
	Ok(opts
		.map(|t| t.get::<Option<bool>>("focus"))
		.transpose()?
		.flatten()
		.unwrap_or(true))
}

/// Finishes a pane edit, either explicitly revealing it or restoring shown
/// focus.
pub(super) fn finish(app: &mut Tern, shown: Shown, pane: Option<u64>) {
	if let Some(pane) = pane {
		app.session.focus(pane);
	} else {
		shown.restore(&mut app.session);
	}
}

struct Snapshot(Arrangement);
impl UserData for Snapshot {}

/// Registers the extended tab and pane arrangement methods.
pub(super) fn methods<'a, M: UserDataMethods<LayoutCx<'a>>>(methods: &mut M) {
	methods.add_method("move_to_tab", |_, cx, (pane, tab, opts): (i64, i64, Option<Table>)| {
		let reveal = reveal(opts.as_ref())?;
		let mut app = borrow(&cx.app)?;
		let pane = app_id(pane);
		let index = app.session.tabs.iter().position(|t| t.id == app_id(tab));
		begin(&mut app, &cx.caller);
		let shown = Shown::capture(&app.session);

		let ok = index.is_some_and(|at| app.session.move_pane_to_tab(pane, at));
		finish(&mut app, shown, (ok && reveal).then_some(pane));
		Ok((ok, (!ok).then_some("unknown tab, block already there, or block on another host")))
	});
	methods.add_method(
		"move_to_new_tab",
		|_, cx, (pane, session, opts): (i64, Option<i64>, Option<Table>)| {
			let reveal = reveal(opts.as_ref())?;
			let mut app = borrow(&cx.app)?;
			let pane = app_id(pane);
			begin(&mut app, &cx.caller);
			let shown = Shown::capture(&app.session);

			let ok = match session {
				Some(space) => app.session.move_pane_to_space(pane, app_id(space)),
				None => app.session.move_pane_to_new_tab(pane),
			};
			let tab = ok
				.then(|| {
					app.session
						.tab_of(pane)
						.map(|at| lua_id(app.session.tabs[at].id))
				})
				.flatten();
			finish(&mut app, shown, (ok && reveal).then_some(pane));
			Ok((
				tab,
				(!ok).then(|| {
					String::from("unknown block/session, sole block already there, or another host")
				}),
			))
		},
	);
	methods.add_method(
		"float",
		|_, cx, (pane, over, corner, opts): (i64, Option<i64>, Option<String>, Option<Table>)| {
			let reveal = reveal(opts.as_ref())?;
			let corner = corner.as_deref().map(parse_corner).transpose()?;
			let mut app = borrow(&cx.app)?;
			let pane = app_id(pane);
			begin(&mut app, &cx.caller);
			let shown = Shown::capture(&app.session);

			let ok = if let Some(over) = over {
				let corner = corner
					.or_else(|| app.session.pip(pane).map(|p| p.corner))
					.unwrap_or(Corner::BottomRight);
				app.session
					.move_pane(pane, app_id(over), Place::Float(corner))
			} else if let Some(pip) = app.session.pip(pane) {
				let (owner, old) = (pip.owner, pip.corner);
				app.session.place_pip(pane, owner, corner.unwrap_or(old))
			} else {
				app.session.float(pane, None, corner)
			};
			let focus = app.session.pip(pane).map(|p| p.owner);
			finish(&mut app, shown, (ok && reveal).then_some(focus).flatten());
			Ok((ok, (!ok).then_some("picture in picture needs another tiled block on the same host")))
		},
	);
	methods.add_method(
		"dock",
		|_, cx, (pane, target, side, opts): (i64, Option<i64>, Option<String>, Option<Table>)| {
			let reveal = reveal(opts.as_ref())?;
			let side = side.as_deref().map(dir).transpose()?;
			let mut app = borrow(&cx.app)?;
			let pane = app_id(pane);
			begin(&mut app, &cx.caller);
			let shown = Shown::capture(&app.session);

			let ok = app.session.dock_pip(pane, target.map(app_id), side, None);
			finish(&mut app, shown, (ok && reveal).then_some(pane));
			Ok((ok, (!ok).then_some("block is not floating, or target is not a leaf of its tab")))
		},
	);
	methods.add_method("park", |_, cx, pane: i64| {
		let mut app = borrow(&cx.app)?;
		let pane = app_id(pane);
		// Panes in a tab are never parked.
		let ok = app.session.tab_of(pane).is_some();
		if ok {
			begin(&mut app, &cx.caller);
			crate::view::park::park(&mut app, pane);
		}
		Ok((ok, (!ok).then_some("unknown block, or block already parked")))
	});
	methods.add_method("unpark", |_, cx, (pane, opts): (i64, Option<Table>)| {
		let reveal = reveal(opts.as_ref())?;
		let mut app = borrow(&cx.app)?;
		let pane = app_id(pane);
		begin(&mut app, &cx.caller);
		let shown = Shown::capture(&app.session);

		let ok = app.session.deal(pane);
		finish(&mut app, shown, (ok && reveal).then_some(pane));
		Ok((ok, (!ok).then_some("block is not parked")))
	});
	methods.add_method("even", |_, cx, tab: i64| {
		let mut app = borrow(&cx.app)?;

		let floor = crate::view::stage::floor(&app);
		begin(&mut app, &cx.caller);
		app.session.equalize(app_id(tab), floor);
		Ok(())
	});
	methods.add_method("name_tab", |_, cx, (tab, name): (i64, Option<String>)| {
		let mut app = borrow(&cx.app)?;

		begin(&mut app, &cx.caller);
		app.session.name_tab(app_id(tab), name.as_deref());
		Ok(())
	});
	methods.add_method("color_tab", |_, cx, (tab, color): (i64, Option<String>)| {
		let color = color
			.as_deref()
			.map(parse_color)
			.transpose()
			.map_err(mlua::Error::runtime)?;
		let mut app = borrow(&cx.app)?;

		begin(&mut app, &cx.caller);
		app.session.color_tab(app_id(tab), color);
		Ok(())
	});
	methods.add_method("order_tab", |_, cx, (tab, position): (i64, usize)| {
		let mut app = borrow(&cx.app)?;

		begin(&mut app, &cx.caller);
		app.session
			.move_tab_to(app_id(tab), position.saturating_sub(1));
		Ok(())
	});
	methods.add_method("rename_session", |_, cx, (session, name): (i64, String)| {
		let mut app = borrow(&cx.app)?;
		let session = app_id(session);
		if name.trim().is_empty() {
			return Ok((false, Some("session name is blank")));
		}
		if app.session.space_of(session).is_none() {
			return Ok((false, Some("unknown session")));
		}

		begin(&mut app, &cx.caller);
		app.session.rename_space(session, name);
		Ok((true, None))
	});
	methods.add_method("snapshot", |_, cx, ()| Ok(Snapshot(borrow(&cx.app)?.session.snapshot())));
	methods.add_method("restore", |_, cx, snap: mlua::AnyUserData| {
		let snap = snap.borrow::<Snapshot>()?;
		let mut app = borrow(&cx.app)?;

		begin(&mut app, &cx.caller);
		let shown = Shown::capture(&app.session);
		let result = app.session.restore(&snap.0);
		shown.restore(&mut app.session);
		Ok(match result {
			Ok(()) => (true, None),
			Err(why) => (false, Some(why.to_owned())),
		})
	});
	methods.add_method("arrange", |lua, cx, spec: Table| {
		let mut app = borrow(&cx.app)?;
		let spec = match arrange_spec(&app.session, &spec) {
			Ok(spec) => spec,
			Err(why) => return Ok((None, Some(why.to_string()))),
		};

		begin(&mut app, &cx.caller);
		let result = app.session.arrange(&spec);
		match result {
			Ok(arranged) => Ok((Some(arranged_table(lua, &arranged)?), None)),
			Err(why) => Ok((None, Some(why))),
		}
	});
}

/// Registers sessions, tab matching and split-tree inspection.
pub(super) fn session_methods<'a, M: UserDataMethods<SessionCx<'a>>>(methods: &mut M) {
	methods.add_method("sessions", |lua, cx, ()| {
		let app = borrow(&cx.app)?;
		let list = lua.create_table()?;
		for space in &app.session.spaces {
			let t = lua.create_table()?;
			t.set("id", lua_id(space.id))?;
			t.set("name", space.name.as_str())?;
			t.set("current", space.id == app.session.space)?;
			t.set("locked", space.locked)?;
			t.set(
				"tabs",
				lua.create_sequence_from(
					app.session
						.tabs
						.iter()
						.filter(|t| t.space == space.id)
						.map(|t| lua_id(t.id)),
				)?,
			)?;
			list.push(t)?;
		}
		Ok(list)
	});
	methods.add_method("layout", |lua, cx, tab: i64| {
		let app = borrow(&cx.app)?;
		let Some(layout) = app.session.tree(app_id(tab)) else {
			return Ok(None);
		};
		let t = lua.create_table()?;
		t.set("tab", lua_id(layout.tab))?;
		t.set("root", tree_table(lua, &layout.root)?)?;
		t.set("focus", lua_id(layout.focus))?;
		t.set("zoomed", layout.zoomed)?;
		let floats = lua.create_table()?;
		for float in layout.floats {
			let f = lua.create_table()?;
			f.set("pane", lua_id(float.pane))?;
			f.set("over", lua_id(float.over))?;
			f.set("corner", corner_name(float.corner))?;
			floats.push(f)?;
		}
		t.set("floats", floats)?;
		Ok(Some(t))
	});
	methods.add_method("find_tab", |_, cx, (spec, space): (String, Option<i64>)| {
		let app = borrow(&cx.app)?;
		Ok(app
			.session
			.find_tab(&spec, space.map_or(app.session.space, app_id))
			.map(lua_id))
	});
	methods.add_method("find_session", |_, cx, spec: String| {
		Ok(borrow(&cx.app)?.session.find_space(&spec).map(lua_id))
	});
	methods.add_method("tab_of", |_, cx, pane: i64| {
		let app = borrow(&cx.app)?;
		Ok(app
			.session
			.tab_of(app_id(pane))
			.map(|at| lua_id(app.session.tabs[at].id)))
	});
}

/// Parses the tab menu's color labels.
pub(crate) fn parse_color(name: &str) -> Result<TabColor, String> {
	TabColor::ALL
		.into_iter()
		.find(|c| c.key() == name)
		.ok_or_else(|| format!("unknown tab color `{name}`"))
}

fn parse_corner(name: &str) -> mlua::Result<Corner> {
	match name {
		"tl" => Ok(Corner::TopLeft),
		"tr" => Ok(Corner::TopRight),
		"bl" => Ok(Corner::BottomLeft),
		"br" => Ok(Corner::BottomRight),
		_ => Err(mlua::Error::runtime(format!("unknown corner `{name}` (tl, tr, bl, br)"))),
	}
}

/// The plugin API's compact PiP corner key.
pub(crate) const fn corner_name(corner: Corner) -> &'static str {
	match corner {
		Corner::TopLeft => "tl",
		Corner::TopRight => "tr",
		Corner::BottomLeft => "bl",
		Corner::BottomRight => "br",
	}
}

fn tree_table(lua: &Lua, tree: &TabTree) -> mlua::Result<Table> {
	let t = lua.create_table()?;
	match tree {
		TabTree::Pane(id) => t.set("pane", lua_id(*id))?,
		TabTree::Split { axis, ratio, a, b } => {
			t.set(
				"split",
				if *axis == crate::layout::Axis::Row {
					"right"
				} else {
					"down"
				},
			)?;
			t.set("ratio", *ratio)?;
			t.set(1, tree_table(lua, a)?)?;
			t.set(2, tree_table(lua, b)?)?;
		},
	}
	Ok(t)
}

fn arranged_table(lua: &Lua, arranged: &Arranged) -> mlua::Result<Table> {
	let list = lua.create_table()?;
	for tab in &arranged.tabs {
		let t = lua.create_table()?;
		t.set("id", lua_id(tab.id))?;
		t.set("position", tab.position)?;
		t.set("name", tab.name.as_str())?;
		t.set("blocks", lua.create_sequence_from(tab.blocks.iter().copied().map(lua_id))?)?;
		list.push(t)?;
	}
	Ok(list)
}

fn arrange_spec(s: &Session, table: &Table) -> mlua::Result<Arrange> {
	let session = table
		.get::<Option<Value>>("session")?
		.map(|v| match v {
			Value::String(name) => s
				.find_space(&name.to_str()?)
				.ok_or_else(|| mlua::Error::runtime("unknown session")),
			Value::Integer(id) => Ok(app_id(id)),
			Value::Number(id) => Ok(app_id(id as i64)),
			_ => Err(mlua::Error::runtime("session must be an id or name")),
		})
		.transpose()?;
	let space = session.unwrap_or(s.space);
	let rest = match table.get::<Option<String>>("rest")?.as_deref() {
		None | Some("keep") => Rest::Keep,
		Some("last") => Rest::Last,
		_ => return Err(mlua::Error::runtime("rest must be keep or last")),
	};
	let mut tabs = Vec::new();
	for group in table.get::<Table>("tabs")?.sequence_values::<Table>() {
		let group = group?;
		let tab = group
			.get::<Option<Value>>("tab")?
			.map(|v| match v {
				Value::String(name) => s.find_tab(&name.to_str()?, space).ok_or_else(|| {
					mlua::Error::runtime(format!("unknown tab `{}`", name.to_string_lossy()))
				}),
				Value::Integer(id) => Ok(app_id(id)),
				Value::Number(id) => Ok(app_id(id as i64)),
				_ => Err(mlua::Error::runtime("tab must be an id or tab spec")),
			})
			.transpose()?;
		let mut blocks = Vec::new();
		for pane in group.get::<Table>("blocks")?.sequence_values::<Value>() {
			blocks.push(match pane? {
				Value::Integer(id) => app_id(id),
				Value::Number(id) => app_id(id as i64),
				Value::String(name) => s.resolve(&name.to_str()?).ok_or_else(|| {
					mlua::Error::runtime(format!("unknown block `{}`", name.to_string_lossy()))
				})?,
				_ => return Err(mlua::Error::runtime("blocks must contain ids or block specs")),
			});
		}
		let split = group
			.get::<Option<String>>("split")?
			.map(|name| grouping(&name))
			.transpose()
			.map_err(mlua::Error::runtime)?;
		let color = group
			.get::<Option<String>>("color")?
			.map(|name| parse_color(&name))
			.transpose()
			.map_err(mlua::Error::runtime)?;
		tabs.push(TabGroup { tab, name: group.get("name")?, color, blocks, split });
	}
	Ok(Arrange { session, tabs, rest })
}

/// Parses a declarative group's layout name.
pub(crate) fn grouping(name: &str) -> Result<Grouping, String> {
	match name {
		"columns" => Ok(Grouping::Columns),
		"rows" => Ok(Grouping::Rows),
		"grid" => Ok(Grouping::Grid),
		_ => Err(format!("unknown grouping `{name}`")),
	}
}

#[cfg(all(test, not(any(target_arch = "wasm32", target_os = "ios"))))]
mod tests {
	use std::path::PathBuf;

	use super::*;
	use crate::{
		plugins::cx,
		settings::{ConfirmClose, Settings},
	};

	fn app() -> Tern {
		let mut s = Session::new(Settings::default(), PathBuf::from("/tmp"), true);
		s.split(crate::layout::Axis::Row);
		s.new_tab();
		Tern::new(s)
	}

	fn carly() -> Caller {
		Caller::Carly {
			origin: stencil_carly::Origin::Task(stencil_carly::schedule::TaskId(0)),
			turn:   17,
		}
	}

	fn run(app: &mut Tern, caller: &Caller, code: &str) -> mlua::Result<mlua::MultiValue> {
		let lua = Lua::new();
		cx::scoped(&lua, app, caller, |cx| {
			lua.globals().set("cx", cx)?;
			lua.load(code).eval()
		})
	}

	#[test]
	fn carly_edits_creates_and_focuses_with_normal_plugin_behavior() {
		let mut app = app();
		run(
			&mut app,
			&carly(),
			"
			local tabs = cx.session:tabs()
			local p = cx.layout:split(tabs[1].pane, 'down', nil, {focus=true})
			cx.layout:name_tab(tabs[1].id, 'Build')
			cx.layout:color_tab(tabs[1].id, 'teal')
			cx.layout:order_tab(tabs[1].id, 2)
			assert(p and cx.session:focused() == p)
			cx.layout:focus(tabs[2].pane)
			assert(cx.session:focused() == tabs[2].pane)
			local pane = cx.layout:new_tab()
			assert(pane and cx.session:focused() == pane)
		",
		)
		.expect("Carly edits");
		assert_eq!(app.carly.arrangement.as_ref().map(|(turn, ..)| *turn), Some(17));
	}

	#[test]
	fn carly_creation_reveals_an_initially_empty_window() {
		let mut app = app();
		while let Some(id) = app.session.panes.first().map(|p| p.id) {
			app.session.close_pane(id);
		}
		run(&mut app, &carly(), "assert(cx.layout:new_tab())").expect("create");
		assert_eq!(app.session.tabs.len(), 1);
		assert!(app.session.tab().is_some());
		assert!(app.session.focus_id().is_some());
	}

	#[test]
	fn callers_share_revealing_moves_and_raw_closes() {
		for caller in [Caller::Plugin(String::from("test")), carly()] {
			let mut app = app();
			let moved = app.session.tabs[0].root.leaves()[0];
			let target = app.session.tabs[1].focus;
			run(
				&mut app,
				&caller,
				&format!(
					"assert(select('#', cx.layout:move({}, {}, 'down')) == 1)",
					lua_id(moved),
					lua_id(target)
				),
			)
			.expect("move");
			assert_eq!(app.session.focus_id(), Some(moved));
			app.session.set_locked(app.session.space, true);
			app.session.settings.confirm_close = ConfirmClose::Always;
			run(
				&mut app,
				&caller,
				&format!("assert(select('#', cx.layout:close({})) == 0)", lua_id(moved)),
			)
			.expect("raw close");
			assert!(app.session.pane(moved).is_none());
		}
	}

	#[test]
	fn carly_can_opt_out_of_reveal_and_arrange_errors_remain_values() {
		let mut app = app();
		let focus = app.session.focus_id();
		run(
			&mut app,
			&carly(),
			"
			assert(cx.layout:new_tab(nil, {focus=false}))
			local tabs, err = cx.layout:arrange({tabs={{blocks={'missing block'}}}})
			assert(tabs == nil and string.find(err, 'unknown block'))
		",
		)
		.expect("focus option and error");
		assert_eq!(app.session.focus_id(), focus);
	}

	#[test]
	fn park_and_unpark_move_a_block_through_the_deck_and_refuse_as_values() {
		let mut app = app();
		let parked = app.session.tabs[0].root.leaves()[1];
		let focus = app.session.focus_id();
		run(
			&mut app,
			&carly(),
			&format!(
				"
				local p = {}
				assert(cx.layout:park(p))
				local ok, err = cx.layout:park(p)
				assert(not ok and err)
				local info = cx.session:pane(p)
				assert(info.parked and info.tab == nil)
				assert(cx.layout:unpark(p, {{focus=false}}))
				ok, err = cx.layout:unpark(p)
				assert(not ok and err)
			",
				lua_id(parked)
			),
		)
		.expect("park and unpark");
		assert_eq!(app.session.focus_id(), focus, "focus=false keeps the shown block");
		assert!(app.session.tab().is_some_and(|t| t.holds(parked)), "dealt into the shown tab");
	}

	#[test]
	fn carly_browser_mutations_reach_the_normal_executor() {
		use stencil_plugins::vm::{Context, Owner, Profile, Setup, Vm};

		struct Dir(PathBuf);
		impl Drop for Dir {
			fn drop(&mut self) {
				let _ = std::fs::remove_dir_all(&self.0);
			}
		}
		let unique = std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.expect("clock")
			.as_nanos();
		let dir =
			Dir(std::env::temp_dir().join(format!("tern-cx-browser-{}-{unique}", std::process::id())));
		std::fs::create_dir_all(&dir.0).expect("VM directory");
		let vm = Vm::new(Setup {
			context: Context::Window,
			owner:   Owner {
				id:   String::from("test"),
				name: String::from("Test"),
				dir:  dir.0.clone(),
			},
			data:    dir.0.join("data"),
			wake:    std::sync::Arc::new(|| {}),
			profile: Profile::Plugin,
		})
		.expect("VM");
		let mut app = app();
		cx::scoped(vm.lua(), &mut app, &carly(), |cx| {
			vm.lua().globals().set("cx", cx)?;
			vm.lua()
				.load(
					"
				assert(cx.browser:call({op='input', block=cx.session:focused(), text='hello'}))
			",
				)
				.exec()
		})
		.expect("browser awaitable");
	}
}
