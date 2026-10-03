//! `tern.kv.get(key)` / `tern.kv.set(key, value?)`: JSON values in
//! `<data>/kv.json`, rewritten atomically (temp file + rename) on every set.
//!
//! Both halves of a plugin, and every window, share one file: each VM keeps
//! the map it last saw with the file's stamp and reads the file again when
//! the stamp changed, so a set never writes back another VM's stale copy.
//! An absent file is an empty store. Other I/O errors and invalid JSON raise
//! without replacing the last successful cache or allowing a set to write.

use std::{
	fs,
	path::Path,
	rc::Rc,
	sync::atomic::{AtomicU64, Ordering},
	time::SystemTime,
};

use mlua::{Lua, Table, Value};
use serde_json::{Map, Value as Json};

use super::json::{from_json, to_json};
use crate::vm::State;

#[cfg(test)]
mod tests;

/// Installs `tern.kv`.
pub(super) fn install(lua: &Lua, tern: &Table, state: &Rc<State>) -> mlua::Result<()> {
	let kv = lua.create_table()?;
	let st = Rc::clone(state);
	kv.set(
		"get",
		lua.create_function(move |lua, key: String| {
			let value = with_map(&st, |map| map.get(&key).cloned())?;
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
			})?
			.map_err(mlua::Error::external)?;
			let path = st.data.join("kv.json");
			write_atomic(&path, text.as_bytes()).map_err(mlua::Error::external)?;
			st.kv.borrow_mut().stamp = stamp(&path).map_err(mlua::Error::external)?;
			Ok(())
		})?,
	)?;
	tern.set("kv", kv)
}

/// A VM's copy of `kv.json` and the file's stamp when it was read or written.
#[derive(Debug, Default)]
pub(crate) struct Cache {
	/// The file's modification time and length; `None` when it was absent.
	stamp: Option<(SystemTime, u64)>,
	/// The store; `None` before the first read.
	map:   Option<Map<String, Json>>,
}

/// The modification time and length of the file at `path`.
fn stamp(path: &Path) -> std::io::Result<Option<(SystemTime, u64)>> {
	match fs::metadata(path) {
		Ok(meta) => Ok(Some((meta.modified()?, meta.len()))),
		Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
		Err(error) => Err(error),
	}
}

/// Runs `f` on the store, read from disk when this VM has not seen the file
/// as it is now.
fn with_map<R>(state: &State, f: impl FnOnce(&mut Map<String, Json>) -> R) -> mlua::Result<R> {
	let path = state.data.join("kv.json");
	let now = stamp(&path).map_err(mlua::Error::external)?;
	let mut cache = state.kv.borrow_mut();
	if cache.map.is_none() || cache.stamp != now {
		let map = match fs::read(&path) {
			Ok(bytes) => serde_json::from_slice(&bytes).map_err(mlua::Error::external)?,
			Err(error) if error.kind() == std::io::ErrorKind::NotFound => Map::new(),
			Err(error) => return Err(mlua::Error::external(error)),
		};
		cache.map = Some(map);
		cache.stamp = now;
	}
	Ok(f(cache.map.get_or_insert_default()))
}

/// Writes `bytes` to `path` through a sibling temp file and a rename, so
/// readers never see a partial file.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
	write_atomic_with(path, |tmp| fs::write(tmp, bytes))
}

/// Keeps cleanup identical for write and rename errors.
fn write_atomic_with(
	path: &Path,
	write: impl FnOnce(&Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
	/// Tells apart the temp files of VMs writing in one process at once.
	static NEXT: AtomicU64 = AtomicU64::new(0);
	if let Some(dir) = path.parent() {
		fs::create_dir_all(dir)?;
	}
	let mut tmp = path.as_os_str().to_owned();
	tmp.push(format!(".{}.{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
	let tmp = Path::new(&tmp);
	write(tmp)
		.and_then(|()| fs::rename(tmp, path))
		.inspect_err(|_| {
			let _ = fs::remove_file(tmp);
		})
}
