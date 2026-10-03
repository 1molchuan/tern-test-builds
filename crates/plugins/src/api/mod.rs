//! The `tern` module both contexts share.
//!
//! It holds identity, logging, JSON, time, timers, key-value storage, files,
//! processes, UI builders and parsers. Contexts add their own members
//! (`tern.block`, `tern.command`, …) to the table `install` returns.

use std::{rc::Rc, sync::LazyLock, time::Instant};

use mlua::{Lua, Table};

use crate::vm::State;

mod fs;
pub mod json;
pub(crate) mod kv;
mod log;
mod parse;
pub(crate) mod process;
pub(crate) mod timer;
mod ui;

/// Builds the `tern` table for the VM `state` belongs to.
pub(crate) fn install(lua: &Lua, state: &Rc<State>) -> mlua::Result<Table> {
	let tern = lua.create_table()?;
	tern.set("context", state.context.name())?;

	let plugin = lua.create_table()?;
	plugin.set("id", state.id.as_str())?;
	plugin.set("name", state.name.as_str())?;
	plugin.set("dir", state.dir.display().to_string())?;
	plugin.set("data", state.data.display().to_string())?;
	tern.set("plugin", plugin)?;

	let runtime = lua.create_table()?;
	runtime.set("os", std::env::consts::OS)?;
	runtime.set("jit", state.jit)?;
	tern.set("runtime", runtime)?;

	tern.set("now", lua.create_function(|_, ()| Ok(now_ms()))?)?;
	tern.set("getenv", lua.create_function(|_, name: String| Ok(std::env::var(name).ok()))?)?;

	log::install(lua, &tern, state)?;
	json::install(lua, &tern)?;
	timer::install(lua, &tern, state)?;
	kv::install(lua, &tern, state)?;
	fs::install(lua, &tern, state)?;
	process::install(lua, &tern, state)?;
	ui::install(lua, &tern)?;
	parse::install(lua, &tern)?;
	Ok(tern)
}

/// Milliseconds on a monotonic clock (since the first call in the process).
fn now_ms() -> f64 {
	static START: LazyLock<Instant> = LazyLock::new(Instant::now);
	START.elapsed().as_secs_f64() * 1000.0
}
