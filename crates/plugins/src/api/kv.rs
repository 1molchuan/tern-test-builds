//! `tern.kv.get(key)` / `tern.kv.set(key, value?)`: JSON values in
//! `<data>/kv.json`, rewritten atomically (temp file + rename) on every set.
//!
//! Both halves of a plugin, and every window, share one file: each VM keeps
//! the map it last saw with the file's stamp and reads the file again when
//! the stamp changed, so a set never writes back another VM's stale copy.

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
			let path = st.data.join("kv.json");
			write_atomic(&path, text.as_bytes())
				.map_err(|e| mlua::Error::runtime(format!("tern.kv.set: {e}")))?;
			st.kv.borrow_mut().stamp = stamp(&path);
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
fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
	let meta = fs::metadata(path).ok()?;
	Some((meta.modified().ok()?, meta.len()))
}

/// Runs `f` on the store, read from disk when this VM has not seen the file
/// as it is now.
fn with_map<R>(state: &State, f: impl FnOnce(&mut Map<String, Json>) -> R) -> R {
	let path = state.data.join("kv.json");
	let now = stamp(&path);
	let mut cache = state.kv.borrow_mut();
	if cache.map.is_none() || cache.stamp != now {
		cache.map = Some(
			fs::read(&path)
				.ok()
				.and_then(|bytes| serde_json::from_slice(&bytes).ok())
				.unwrap_or_default(),
		);
		cache.stamp = now;
	}
	f(cache.map.get_or_insert_default())
}

/// Writes `bytes` to `path` through a sibling temp file and a rename, so
/// readers never see a partial file.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
	/// Tells apart the temp files of VMs writing in one process at once.
	static NEXT: AtomicU64 = AtomicU64::new(0);
	if let Some(dir) = path.parent() {
		fs::create_dir_all(dir)?;
	}
	let mut tmp = path.as_os_str().to_owned();
	tmp.push(format!(".{}.{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
	fs::write(&tmp, bytes)?;
	fs::rename(&tmp, path).inspect_err(|_| {
		let _ = fs::remove_file(&tmp);
	})
}
