//! `tern.fs.{read,write,list,exists,mkdir,remove}`: synchronous file access
//! on the context's machine. Relative paths resolve against the plugin
//! directory; failures raise.

use std::{fs, path::PathBuf, rc::Rc};

use mlua::{Lua, LuaSerdeExt, Table};

use crate::vm::State;

/// Installs `tern.fs`.
pub(super) fn install(lua: &Lua, tern: &Table, state: &Rc<State>) -> mlua::Result<()> {
	let t = lua.create_table()?;
	let path = |state: &Rc<State>| {
		let state = Rc::clone(state);
		move |p: &str| -> PathBuf { state.resolve(p) }
	};
	let fail = |verb: &'static str| {
		move |p: &PathBuf, e: std::io::Error| {
			mlua::Error::runtime(format!("tern.fs.{verb} {}: {e}", p.display()))
		}
	};

	let at = path(state);
	t.set(
		"read",
		lua.create_function(move |lua, p: String| {
			let p = at(&p);
			let bytes = fs::read(&p).map_err(|e| fail("read")(&p, e))?;
			lua.create_string(bytes)
		})?,
	)?;
	let at = path(state);
	t.set(
		"write",
		lua.create_function(move |_, (p, text): (String, mlua::LuaString)| {
			let p = at(&p);
			fs::write(&p, text.as_bytes()).map_err(|e| fail("write")(&p, e))
		})?,
	)?;
	let at = path(state);
	t.set(
		"list",
		lua.create_function(move |lua, p: String| {
			let p = at(&p);
			let mut names: Vec<String> = fs::read_dir(&p)
				.map_err(|e| fail("list")(&p, e))?
				.filter_map(Result::ok)
				.map(|e| e.file_name().to_string_lossy().into_owned())
				.collect();
			names.sort();
			let list = lua.create_sequence_from(names)?;
			list.set_metatable(Some(lua.array_metatable()))?;
			Ok(list)
		})?,
	)?;
	let at = path(state);
	t.set("exists", lua.create_function(move |_, p: String| Ok(at(&p).exists()))?)?;
	let at = path(state);
	t.set(
		"mkdir",
		lua.create_function(move |_, p: String| {
			let p = at(&p);
			fs::create_dir_all(&p).map_err(|e| fail("mkdir")(&p, e))
		})?,
	)?;
	let at = path(state);
	t.set(
		"remove",
		lua.create_function(move |_, p: String| {
			let p = at(&p);
			let result = match fs::symlink_metadata(&p) {
				Ok(meta) if meta.is_dir() => fs::remove_dir_all(&p),
				_ => fs::remove_file(&p),
			};
			result.map_err(|e| fail("remove")(&p, e))
		})?,
	)?;
	tern.set("fs", t)
}
