//! `tern.timer(ms, fn) -> handle` and `handle:cancel()`. Timers fire through
//! [`crate::vm::Vm::ready`] once due; the owner schedules its wake-up from
//! [`crate::vm::Vm::next_deadline`].

use std::{
	rc::{Rc, Weak},
	time::{Duration, Instant},
};

use mlua::{Function, Lua, Table, UserData, UserDataMethods};

use crate::vm::{Ready, State};

/// A pending timer.
pub struct Timer {
	/// Its id (the handle's).
	id:      u64,
	/// When it fires.
	pub due: Instant,
	/// The callback.
	func:    Function,
	/// The owner's policy scope when registered.
	scope:   u64,
}

/// What `tern.timer` returns.
struct Handle {
	/// The timer's id.
	id:    u64,
	/// The VM's state (gone once the VM is).
	state: Weak<State>,
}

impl UserData for Handle {
	fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
		methods.add_method("cancel", |_, handle, ()| {
			if let Some(state) = handle.state.upgrade() {
				state.timers.borrow_mut().retain(|t| t.id != handle.id);
			}
			Ok(())
		});
	}
}

/// Installs `tern.timer`.
pub(super) fn install(lua: &Lua, tern: &Table, state: &Rc<State>) -> mlua::Result<()> {
	let weak = Rc::downgrade(state);
	tern.set(
		"timer",
		lua.create_function(move |_, (ms, func): (f64, Function)| {
			if !ms.is_finite() {
				return Err(mlua::Error::runtime("tern.timer: ms must be finite"));
			}
			// A negative delay is due at once.
			let due = Duration::try_from_secs_f64(ms.max(0.0) / 1000.0)
				.ok()
				.and_then(|delay| Instant::now().checked_add(delay))
				.ok_or_else(|| mlua::Error::runtime("tern.timer: ms is too large"))?;
			let state = weak
				.upgrade()
				.ok_or_else(|| mlua::Error::runtime("the plugin is gone"))?;
			let id = state.id();
			let scope = state.callback_scope.get();
			state
				.timers
				.borrow_mut()
				.push(Timer { id, due, func, scope });
			Ok(Handle { id, state: Rc::downgrade(&state) })
		})?,
	)
}

/// Removes and returns the timers due at `now`.
pub fn due(state: &State, now: Instant) -> Vec<(Instant, Ready)> {
	state
		.timers
		.borrow_mut()
		.extract_if(.., |t| t.due <= now)
		.map(|t| (t.due, Ready { hook: "timer", scope: t.scope, func: t.func, args: Vec::new() }))
		.collect()
}
