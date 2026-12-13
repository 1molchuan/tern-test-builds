//! Window-owned awaitables: operations whose result comes from the window
//! later (terminal output, a host connecting, a git job, a kernel run), each
//! held by the Lua VM that asked and settled when its check answers.
//!
//! A domain registers one with [`hold`] and a [`Check`]; [`poll`] runs every
//! check each window poll (and on a short timer while any is pending) and
//! settles finished ones into their VM. [`cancel`] fails a VM's pending ones
//! when its state resets.

use std::time::{Duration, Instant};

use mlua::{AnyUserData, Lua};
use serde_json::Value as Json;
use stencil_plugins::{api::json::from_json, vm::Awaitable};

use crate::view::Tern;
#[cfg(desktop)]
use crate::view::carly::tools;

/// Asks whether a window operation finished: `Some` with its result once it
/// has one (it is not asked again), `None` while it still runs.
pub type Check = Box<dyn FnMut(&mut Tern, Instant) -> Option<Result<Json, String>>>;

/// How often pending operations are looked at between window polls.
const TICK: Duration = Duration::from_millis(16);

/// A window operation whose result belongs to a particular Lua VM.
pub struct Pending {
	/// The VM holding the awaitable.
	lua:      Lua,
	/// The awaitable's id in that VM.
	id:       u64,
	/// Asks whether it finished.
	check:    Check,
	/// When it fails as timed out if `check` hasn't answered (`None`: never,
	/// e.g. a kernel run the user can interrupt).
	deadline: Option<Instant>,
	/// What it is (`settle`, `host`), for the timeout message.
	kind:     &'static str,
}

/// Returns an awaitable of `kind` in `lua` that `check` settles, or that
/// fails as timed out at `deadline`.
pub fn hold(
	lua: &Lua,
	app: &mut Tern,
	kind: &'static str,
	deadline: Option<Instant>,
	check: impl FnMut(&mut Tern, Instant) -> Option<Result<Json, String>> + 'static,
) -> mlua::Result<AnyUserData> {
	let data = Awaitable::hold(lua, kind)?;
	let id = data.borrow::<Awaitable>()?.id;
	app.carly
		.pending
		.push(Pending { lua: lua.clone(), id, check: Box::new(check), deadline, kind });
	poll(app);
	Ok(data)
}

/// Registers a terminal settle using the same OSC 133 wait as `send_input`:
/// the screen's last lines once the command finished or `ms` passed.
#[cfg(desktop)]
pub fn settle(lua: &Lua, app: &mut Tern, pane: u64, ms: u64) -> mlua::Result<AnyUserData> {
	let wait = tools::settle(app, pane, ms).map_err(mlua::Error::runtime)?;
	// `finish` answers at its own deadline; the slack only catches a gone
	// window.
	let deadline = Some(tools::deadline(&wait) + Duration::from_secs(1));
	hold(lua, app, "settle", deadline, move |app, now| {
		tools::finish(app, &wait, now).map(|answer| {
			if answer.error {
				Err(answer.text)
			} else {
				Ok(Json::String(answer.text))
			}
		})
	})
}

/// Fails every operation held by `lua` (its conversation is being reset).
pub fn cancel(app: &mut Tern, lua: &Lua) {
	super::cx::cap::cancel(app, lua);
	super::window::carly::cancel(app, lua, None);
	crate::view::automation::cancel(app, lua);
	let pending = std::mem::take(&mut app.carly.pending);
	for pending in pending {
		if pending.lua.current_thread() == lua.current_thread() {
			Awaitable::settle(
				&pending.lua,
				pending.id,
				Err(stencil_i18n::tr!("cli.plugins_pending.lua_state_reset").into_owned()),
			);
		} else {
			app.carly.pending.push(pending);
		}
	}
}

/// Settles finished or timed-out operations into their VM and schedules the
/// next look while any remain.
pub fn poll(app: &mut Tern) {
	let now = Instant::now();
	let pending = std::mem::take(&mut app.carly.pending);
	for mut pending in pending {
		let result = match (pending.check)(app, now) {
			Some(result) => result,
			None if pending.deadline.is_some_and(|at| now >= at) => Err(stencil_i18n::tr!(
				"cli.plugins_pending.timed_out",
				value_1 = stencil_i18n::Arg::display(&pending.kind),
			)),
			None => {
				app.carly.pending.push(pending);
				continue;
			},
		};
		// A top-level null is "nothing" (`nil`); nested nulls keep
		// `tern.json.null`.
		let value = result.and_then(|json| match json {
			Json::Null => Ok(mlua::Value::Nil),
			json => from_json(&pending.lua, &json).map_err(|e| e.to_string()),
		});
		Awaitable::settle(&pending.lua, pending.id, value);
	}
	let Some(due) = app
		.carly
		.pending
		.iter()
		.map(|pending| pending.deadline.map_or(now + TICK, |at| at.min(now + TICK)))
		.min()
	else {
		return;
	};
	if app
		.carly
		.pending_timer
		.is_none_or(|timer| timer <= now || timer > due)
	{
		app.carly.pending_timer = Some(due);
		let owner = app.ui.root();
		app.ui.after_for(
			owner,
			due.saturating_duration_since(now).as_secs_f64() * 1000.0 + 1.0,
			// A frame-rate poll: what it delivers renders itself.
			|doc| {
				crate::view::defer_tracked(doc, |app| {
					app.carly.pending_timer = None;
					app.poll();
				});
			},
		);
	}
}
