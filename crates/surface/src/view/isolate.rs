//! Isolation of the view's drawing code: a panic fails the view, not the app
//! ([`View::isolated`]).

use super::*;

thread_local! {
	/// How many isolated calls ([`catch`]) this thread is inside of.
	static ISOLATING: Cell<u32> = const { Cell::new(0) };
}

/// Whether this thread is running a [`View`]'s drawing code: a panic now
/// fails that view alone ([`View::sync`]), so a host's panic hook need not
/// tell the user the app stopped.
pub fn isolating() -> bool {
	ISOLATING.get() > 0
}

/// Runs `f` with the view state and the DOM once document time has
/// advanced `ms` past now (a kind's deadline, [`Ui::after`]), unless the
/// view failed meanwhile; a panic in it fails the view, as one in a
/// handler does ([`Cx::on`]). The kind cancels the timer it gets back when
/// the node goes ([`Ui::cancel_timer`]).
pub fn after<A: HasUi>(
	ui: &mut Ui<A>,
	rc: &Rc<RefCell<State>>,
	ms: f64,
	f: impl FnOnce(&mut State, &mut Ui<A>) + 'static,
) -> stencil_ui::TimerId {
	let rc = Rc::clone(rc);
	ui.after(ms, move |app: &mut A| {
		let Ok(mut st) = rc.try_borrow_mut() else {
			return;
		};
		if !matches!(st.fault, Fault::None) {
			return;
		}
		// The view fails at its next entry point, which a frame runs.
		if let Err(why) = catch(|| f(&mut st, app.ui())) {
			st.fault = Fault::Pending(why);
			let ui = app.ui();
			let now = ui.now;
			ui.wake_at(now);
		}
	})
}

/// Runs `f`, counted by [`isolating`]; `Err` with the panic's message.
pub(super) fn catch<T>(f: impl FnOnce() -> T) -> Result<T, String> {
	ISOLATING.update(|n| n + 1);
	let caught = catch_unwind(AssertUnwindSafe(f));
	ISOLATING.update(|n| n.saturating_sub(1));
	caught.map_err(|payload| {
		payload
			.downcast_ref::<String>()
			.map(String::as_str)
			.or_else(|| payload.downcast_ref::<&str>().copied())
			.unwrap_or("(not a string)")
			.to_owned()
	})
}
