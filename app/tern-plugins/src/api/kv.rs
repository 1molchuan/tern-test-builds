//! `tern.kv.get(key)` / `tern.kv.set(key, value?)`: JSON values in
//! `<data>/kv.json`, rewritten atomically (temp file + rename) on every set.
//!
//! Both halves of a plugin, and every window, share one file: each VM keeps
//! the map it last saw with the file's stamp and reads the file again when
//! the stamp changed, so a set never writes back another VM's stale copy.
//! An absent file is an empty store. Other I/O errors and invalid JSON raise
//! without replacing the last successful cache or allowing a set to write.

use std::{
	cell::RefMut,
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
	let path = st.data.join("kv.json");
	kv.set(
		"get",
		lua.create_function(move |lua, key: String| {
			let cache = load(&st, &path)?;
			cache
				.map
				.get(&key)
				.map_or(Ok(Value::Nil), |v| from_json(lua, v))
		})?,
	)?;
	let st = Rc::clone(state);
	let path = st.data.join("kv.json");
	kv.set(
		"set",
		lua.create_function(move |_, (key, value): (String, Value)| {
			let value = to_json(&value)?;
			let mut cache = load(&st, &path)?;
			if cache.stamp.is_none() {
				fs::create_dir_all(&st.data).map_err(mlua::Error::external)?;
			}
			// Don't serve a change that failed to reach disk. Take rather than
			// clone the map and publish it again only on a successful write.
			let mut map = std::mem::take(&mut *cache).map;
			if value.is_null() {
				map.remove(&key);
			} else {
				map.insert(key, value);
			}
			let bytes = serde_json::to_vec_pretty(&map).map_err(mlua::Error::external)?;
			write_atomic(&path, &bytes).map_err(mlua::Error::external)?;
			if let Some(stamp) = stamp(&path).map_err(mlua::Error::external)? {
				*cache = Cache { stamp: Some(stamp), map };
			}
			Ok(())
		})?,
	)?;
	tern.set("kv", kv)
}

/// A VM's copy of `kv.json` and the file's stamp when it was read or written.
#[derive(Debug, Default)]
pub struct Cache {
	/// The file's modification time and length; `None` when it was absent.
	stamp: Option<(SystemTime, u64)>,
	/// Empty when the file is absent, including before the first stat.
	map:   Map<String, Json>,
}

/// The modification time and length of the file at `path`.
fn stamp(path: &Path) -> std::io::Result<Option<(SystemTime, u64)>> {
	match fs::metadata(path) {
		Ok(meta) => Ok(Some((meta.modified()?, meta.len()))),
		Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
		Err(error) => Err(error),
	}
}

/// Check every call for writes from other VMs. An absent stamp already
/// tells us the store is empty; don't try to open the missing file too.
fn load<'a>(state: &'a State, path: &Path) -> mlua::Result<RefMut<'a, Cache>> {
	let now = stamp(path).map_err(mlua::Error::external)?;
	let mut cache = state.kv.borrow_mut();
	if cache.stamp != now {
		*cache = if now.is_some() {
			match fs::read(path) {
				Ok(bytes) => Cache {
					stamp: now,
					map:   serde_json::from_slice(&bytes).map_err(mlua::Error::external)?,
				},
				Err(error) if error.kind() == std::io::ErrorKind::NotFound => Cache::default(),
				Err(error) => return Err(mlua::Error::external(error)),
			}
		} else {
			Cache::default()
		};
	}
	Ok(cache)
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
	let mut tmp = path.as_os_str().to_owned();
	tmp.push(format!(".{}.{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
	let tmp = Path::new(&tmp);
	write(tmp)
		.and_then(|()| fs::rename(tmp, path))
		.inspect_err(|_| {
			let _ = fs::remove_file(tmp);
		})
}
