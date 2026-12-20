//! `tern.tools`: Tern's built-in host tools and workspace context exposed to
//! window plugins behind the existing capability model (`tools` /
//! `tools.write`). Every call executes through the same registry and
//! dispatcher Carly uses (`crate::view::carly::tools`).

use mlua::{AnyUserData, Lua, ObjectLike, Value};
use tern_plugins::vm::Vm;

use crate::plugins::cx;

fn current(lua: &Lua) -> mlua::Result<AnyUserData> {
	cx::current(lua).map_err(|_| mlua::Error::runtime("tern.tools needs a scoped window callback"))
}

/// Installs `tern.tools` (`list`, `context`, `call`) in a window plugin's VM.
pub(super) fn install(vm: &Vm) -> mlua::Result<()> {
	let lua = vm.lua();
	let tools = lua.create_table()?;
	tools.set(
		"list",
		lua.create_function(|lua, ()| current(lua)?.call_method::<Value>("_tools_list", ()))?,
	)?;
	tools.set(
		"context",
		lua.create_function(|lua, target: Option<i64>| {
			current(lua)?.call_method::<String>("_tools_context", target)
		})?,
	)?;
	tools.set(
		"call",
		lua.create_function(|lua, (name, args): (String, Option<Value>)| {
			current(lua)?.call_method::<AnyUserData>("_tools_call", (name, args))
		})?,
	)?;
	vm.api().set("tools", tools)
}

#[cfg(test)]
mod tests {
	use tern_plugins::{
		manifest::{self, Package, Paths},
		vm::Children,
	};

	use super::super::{Registry, Window, WindowPlugin, poll, run_action, settle};
	use crate::{session::Session, settings::Settings, view::Tern};

	fn window_with(
		entry: &str,
		capabilities: &[&str],
		grants: &[&str],
	) -> (Tern, tempfile::TempDir) {
		let dir = tempfile::tempdir().expect("tempdir");
		std::fs::write(dir.path().join("window.luau"), entry).expect("entry");
		let package = Package {
			dir: dir.path().to_path_buf(),
			manifest: manifest::Manifest {
				schema: 1,
				id: String::from("helper"),
				name: String::from("Helper"),
				version: String::from("0.1.0"),
				window: Some(String::from("window.luau")),
				capabilities: capabilities.iter().map(|s| (*s).to_owned()).collect(),
				..manifest::Manifest::default()
			},
			..Package::default()
		};
		let paths = Paths { plugins: dir.path().to_path_buf(), data: dir.path().join("data") };
		let plugin = WindowPlugin::start(
			&package,
			"window.luau",
			&paths,
			"test",
			stencil_thread::Wake::Noop,
			tern_plugins::clock::Clock::default(),
			&Children::default(),
		)
		.expect("window entry loads");
		let mut settings = Settings::default();
		if !grants.is_empty() {
			settings.plugin_grants.insert(
				String::from("helper/window"),
				grants.iter().map(|s| (*s).to_owned()).collect(),
			);
		}
		let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
		app.plugins = Window {
			registry: Registry { plugins: vec![plugin], live: true, ..Registry::default() },
			..Window::default()
		};
		app.plugins.rebuild();
		settle(&mut app);
		(app, dir)
	}

	fn result(app: &Tern) -> serde_json::Value {
		let raw: String = app.plugins.registry.plugins[0]
			.vm
			.lua()
			.globals()
			.get("RESULT")
			.expect("RESULT global set by plugin");
		serde_json::from_str(&raw).expect("valid json")
	}

	#[test]
	fn tools_require_approval_and_separate_read_from_write() {
		let entry = r#"
			local tern = require("tern")
			tern.command({
				id = "probe",
				title = "Probe",
				run = function()
					local ok_list, err_list = pcall(tern.tools.list)
					local ok_ctx, err_ctx = pcall(tern.tools.context)
					local ok_call, err_call = pcall(tern.tools.call, "inspect", { object = "window" })
					RESULT = tern.json.encode({
						list = not ok_list and string.find(tostring(err_list), "permission denied: tools", 1, true) ~= nil,
						ctx = not ok_ctx and string.find(tostring(err_ctx), "permission denied: tools", 1, true) ~= nil,
						call = not ok_call and string.find(tostring(err_call), "permission denied: tools", 1, true) ~= nil,
					})
				end,
			})
		"#;
		// Declared in manifest, not yet approved by user -> denied.
		let (mut app, _dir) = window_with(entry, &["tools", "tools.write"], &[]);
		assert!(run_action(&mut app, "plugin.helper.probe"));
		assert_eq!(result(&app), serde_json::json!({ "list": true, "ctx": true, "call": true }));

		// Approved for read-only `tools`: list hides write-only tools, read calls
		// succeed, write calls fail.
		let read_entry = r#"
			local tern = require("tern")
			tern.command({
				id = "read",
				title = "Read",
				run = function()
					local list = tern.tools.list()
					local has_inspect, has_open, has_lua = false, false, false
					for _, t in list do
						if t.name == "inspect" then has_inspect = true end
						if t.name == "open" then has_open = true end
						if t.name == "lua" then has_lua = true end
					end
					local ctx = tern.tools.context()
					local ok_write, err_write = pcall(tern.tools.call, "open", { tab = 1 })
					local ok_sess_write, err_sess_write = pcall(tern.tools.call, "session", { operation = "create", name = "x" })
					tern.tools.call("inspect", { object = "window" }):next(function(res, err)
						RESULT = tern.json.encode({
							has_inspect = has_inspect,
							has_open = has_open,
							has_lua = has_lua,
							has_outline = string.find(ctx, "Window outline:", 1, true) ~= nil,
							write_denied = not ok_write and string.find(tostring(err_write), "permission denied: tools.write", 1, true) ~= nil,
							sess_write_denied = not ok_sess_write and string.find(tostring(err_sess_write), "permission denied: tools.write", 1, true) ~= nil,
							inspect_ok = err == nil and res ~= nil and res.error == false and string.find(res.text, "session", 1, true) ~= nil,
						})
					end)
				end,
			})
		"#;
		let (mut app, _dir) = window_with(read_entry, &["tools", "tools.write"], &["tools"]);
		assert!(run_action(&mut app, "plugin.helper.read"));
		poll(&mut app);
		assert_eq!(
			result(&app),
			serde_json::json!({
				"has_inspect": true,
				"has_open": false,
				"has_lua": false,
				"has_outline": true,
				"write_denied": true,
				"sess_write_denied": true,
				"inspect_ok": true,
			})
		);
	}

	#[test]
	fn tools_write_grants_mutating_host_tools_and_keeps_lua_private() {
		let entry = r#"
			local tern = require("tern")
			tern.command({
				id = "act",
				title = "Act",
				run = function(cx)
					local first = cx.session:focused()
					local list = tern.tools.list()
					local has_open, has_lua = false, false
					for _, t in list do
						if t.name == "open" then has_open = true end
						if t.name == "lua" then has_lua = true end
					end
					local ok_lua, err_lua = pcall(tern.tools.call, "lua", { code = "return 1" })
					tern.tools.call("run_command", { command = "new_tab" }):next(function(tab_res)
						tern.tools.call("open", { block = tostring(first) }):next(function(open_res, err, cx2)
							RESULT = tern.json.encode({
								has_open = has_open,
								has_lua = has_lua,
								lua_unknown = not ok_lua and string.find(tostring(err_lua), "unknown tool", 1, true) ~= nil,
								tab_ok = tab_res ~= nil and tab_res.error == false,
								open_ok = open_res ~= nil and open_res.error == false and err == nil,
								refocused = cx2.session:focused() == first,
							})
						end)
					end)
				end,
			})
		"#;
		let (mut app, _dir) =
			window_with(entry, &["tools", "tools.write"], &["tools", "tools.write"]);
		assert!(run_action(&mut app, "plugin.helper.act"));
		poll(&mut app);
		poll(&mut app);
		assert_eq!(
			result(&app),
			serde_json::json!({
				"has_open": true,
				"has_lua": false,
				"lua_unknown": true,
				"tab_ok": true,
				"open_ok": true,
				"refocused": true,
			})
		);
	}

	#[test]
	fn tools_reject_calls_outside_a_scoped_window_callback() {
		let entry = r#"
			local tern = require("tern")
			local ok, err = pcall(tern.tools.list)
			assert(not ok and string.find(tostring(err), "scoped window callback", 1, true))
		"#;
		let (_app, _dir) = window_with(entry, &["tools"], &["tools"]);
	}
}
