//! `tern.kv.get(key)` / `tern.kv.set(key, value?)`: JSON values in
//! `<data>/kv.json`, rewritten atomically (temp file + rename) on every set.

use std::{fs, path::Path, rc::Rc};

use mlua::{Lua, Table, Value};
use serde_json::{Map, Value as Json};

use super::json::{from_json, to_json};
use crate::vm::State;

/// Installs `tern.kv`.
pub(super) fn install(lua: &Lua, tern: &Table, state: &Rc<State>) -> mlua::Result<()> {
	let kv = lua.create_table()?;
	let st = Rc::clone(state);
	kv.set(
		"get",
		lua.create_function(move |lua, key: String| {
			let value = with_map(&st, |map| map.get(&key).cloned());
			value.map_or(Ok(Value::Nil), |v| from_json(lua, &v))
		})?,
	)?;
	let st = Rc::clone(state);
	kv.set(
		"set",
		lua.create_function(move |_, (key, value): (String, Value)| {
			let value = to_json(&value)?;
			let text = with_map(&st, |map| {
				if value.is_null() {
					map.remove(&key);
				} else {
					map.insert(key, value);
				}
				serde_json::to_string_pretty(map)
			})
			.map_err(mlua::Error::external)?;
			write_atomic(&st.data.join("kv.json"), text.as_bytes())
				.map_err(|e| mlua::Error::runtime(format!("tern.kv.set: {e}")))
		})?,
	)?;
	tern.set("kv", kv)
}

/// Runs `f` on the store, read from disk on first use.
fn with_map<R>(state: &State, f: impl FnOnce(&mut Map<String, Json>) -> R) -> R {
	let mut kv = state.kv.borrow_mut();
	let map = kv.get_or_insert_with(|| {
		fs::read(state.data.join("kv.json"))
			.ok()
			.and_then(|bytes| serde_json::from_slice(&bytes).ok())
			.unwrap_or_default()
	});
	f(map)
}

/// Writes `bytes` to `path` through a sibling temp file and a rename, so
/// readers never see a partial file.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
	if let Some(dir) = path.parent() {
		fs::create_dir_all(dir)?;
	}
	let mut tmp = path.as_os_str().to_owned();
	tmp.push(format!(".{}.tmp", std::process::id()));
	fs::write(&tmp, bytes)?;
	fs::rename(&tmp, path).inspect_err(|_| {
		let _ = fs::remove_file(&tmp);
	})
}
