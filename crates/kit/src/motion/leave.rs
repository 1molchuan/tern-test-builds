//! Exits the stylesheet gives: a surface whose `--leave` is a time stays
//! drawn that long once it closes, marked `.closing` (its exit animation's
//! cue) and `inert` (hits pass through it, keys and assistive tech leave
//! it), before whatever closed it takes it away. Without `--leave` it goes
//! at once. Under reduced motion a surface with an exit still leaves, over
//! [`REDUCED_FADE_MS`] (the stylesheet's reduced `.closing` is a plain
//! fade): fewer and gentler, never a one-frame vanish.
//!
//! ```css
//! .sheet { --leave: var(--leave-sheet); }
//! .sheet.closing { animation: sheetOut var(--leave) linear both; }
//! ```
//!
//! Kit menus, popovers, dialogs, select lists and the palette close through
//! [`leave`]; an app's own surfaces call it where they hide or remove
//! themselves, and [`stay`] where they open. Code generic over `A: 'static`
//! (a handle's `close`) leaves with [`leave_prepared`], once whoever mounted
//! the surface (knowing `A: HasUi`) called [`prepare_leave`] on it.

use stencil_ui::{Document, HasUi, NodeId, TimerId, Ui};

use super::REDUCED_FADE_MS;

/// The wait of a node leaving.
struct Leaving(TimerId);

/// How a timer reaches the document from the app ([`prepare_leave`]).
struct Reach<A: 'static>(fn(&mut A) -> &mut Ui<A>);

/// How long `node`'s exit lasts (ms): its `--leave` ([`REDUCED_FADE_MS`]
/// under reduced motion); `None` without one.
pub fn exit(doc: &Document, node: NodeId) -> Option<f64> {
	if !doc.contains(node) {
		return None;
	}
	let value = doc.node(node).style().computed.var_value("--leave")?;
	let value = value.trim();
	let ms = match value.strip_suffix("ms") {
		Some(ms) => ms.trim().parse().ok()?,
		None => value.strip_suffix('s')?.trim().parse::<f64>().ok()? * 1000.0,
	};
	if ms <= 0.0 {
		return None;
	}
	Some(if doc.reduced_motion {
		REDUCED_FADE_MS
	} else {
		ms
	})
}

/// Closes `node` with its exit ([`exit`]), then `done` takes it away (hides
/// or removes it); `done` runs at once without one. Focus in `node` leaves
/// it. Leaving again restarts the wait; [`stay`] cancels it.
pub fn leave<A: HasUi>(ui: &mut Ui<A>, node: NodeId, done: impl FnOnce(&mut Ui<A>) + 'static) {
	start(ui, node, A::ui, done);
}

/// Lets [`leave_prepared`] give `node` its exit from code that knows only
/// `A: 'static`. Kit menus, popovers, dialogs and select lists call it as
/// they mount.
pub fn prepare_leave<A: HasUi>(ui: &mut Ui<A>, node: NodeId) {
	ui.set_state(node, Reach::<A>(A::ui));
}

/// [`leave`] for a node [`prepare_leave`] prepared; `done` runs at once
/// for one it did not.
pub fn leave_prepared<A: 'static>(
	ui: &mut Ui<A>,
	node: NodeId,
	done: impl FnOnce(&mut Ui<A>) + 'static,
) {
	if let Some(reach) = ui.state::<Reach<A>>(node).map(|r| r.0) {
		start(ui, node, reach, done);
	} else {
		stay(ui, node);
		done(ui);
	}
}

/// [`leave`], the timer reaching the document through `reach`.
fn start<A: 'static>(
	ui: &mut Ui<A>,
	node: NodeId,
	reach: fn(&mut A) -> &mut Ui<A>,
	done: impl FnOnce(&mut Ui<A>) + 'static,
) {
	stay(ui, node);
	let Some(ms) = exit(ui, node) else {
		done(ui);
		return;
	};
	if ui
		.focused()
		.is_some_and(|f| ui.inclusive_ancestors(f).any(|a| a == node))
	{
		ui.blur();
	}
	ui.add_class(node, "closing");
	ui.set_attr(node, "inert", true);
	let timer = ui.after(ms, move |app: &mut A| {
		let ui = reach(app);
		if ui.take_state::<Leaving>(node).is_some() {
			ui.remove_class(node, "closing");
			ui.remove_attr(node, "inert");
			done(ui);
		}
	});
	ui.set_state(node, Leaving(timer));
}

/// Cancels `node`'s exit ([`leave`]): opened again while it leaves, it is
/// itself again at once and `done` never runs.
pub fn stay<A>(ui: &mut Ui<A>, node: NodeId) {
	if let Some(Leaving(timer)) = ui.take_state::<Leaving>(node) {
		ui.cancel_timer(timer);
		ui.remove_class(node, "closing");
		ui.remove_attr(node, "inert");
	}
}

/// Whether `node` is leaving ([`leave`]).
pub fn leaving(doc: &Document, node: NodeId) -> bool {
	doc.state::<Leaving>(node).is_some()
}

#[cfg(test)]
mod tests {
	use stencil_ui::{HasUi, Tag, Ui};

	use super::{leave, leave_prepared, leaving, prepare_leave, stay};

	struct App {
		ui: Ui<Self>,
	}

	impl HasUi for App {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	/// An app whose `.sheet` leaves over `leave` (CSS text), with one sheet.
	fn app(leave: &str) -> (App, stencil_ui::NodeId) {
		let mut app = App { ui: Ui::new() };
		app.ui
			.add_sheet("leave", &format!(".sheet {{ --leave: {leave}; }}"));
		let body = app.ui.body();
		let sheet = app.ui.create(Tag::Div);
		app.ui.add_class(sheet, "sheet");
		app.ui.append(body, sheet);
		app.ui.update(0.0);
		(app, sheet)
	}

	/// Runs what is due at `ms` on the document clock.
	fn at(app: &mut App, ms: f64) {
		app.ui.update(ms);
		stencil_ui::run_callbacks(app);
	}

	/// The sheet stays drawn, inert, for its exit and goes when it ends.
	#[test]
	fn a_declared_exit_keeps_the_node_until_it_ends() {
		let (mut app, sheet) = app("0.2s");
		leave(&mut app.ui, sheet, move |ui| ui.remove(sheet));
		assert!(app.ui.contains(sheet) && app.ui.has_class(sheet, "closing"));
		assert!(app.ui.attr(sheet, "inert").is_some());
		at(&mut app, 150.0);
		assert!(app.ui.contains(sheet), "still leaving at 150ms");
		at(&mut app, 210.0);
		assert!(!app.ui.contains(sheet), "gone once the exit ended");
	}

	/// Opened again while it leaves, the node is itself again and stays.
	#[test]
	fn staying_cancels_the_exit() {
		let (mut app, sheet) = app("200ms");
		leave(&mut app.ui, sheet, move |ui| ui.remove(sheet));
		stay(&mut app.ui, sheet);
		assert!(!leaving(&app.ui, sheet) && !app.ui.has_class(sheet, "closing"));
		at(&mut app, 400.0);
		assert!(app.ui.contains(sheet), "the cancelled exit takes nothing away");
	}

	/// Without an exit the node goes at once.
	#[test]
	fn no_exit_goes_at_once() {
		let (mut app, sheet) = app("0s");
		leave(&mut app.ui, sheet, move |ui| ui.remove(sheet));
		assert!(!app.ui.contains(sheet));
	}

	/// Under reduced motion an exit is a short fade, not a vanish.
	#[test]
	fn reduced_motion_leaves_over_a_short_fade() {
		let (mut app, sheet) = app("400ms");
		app.ui.reduced_motion = true;
		leave(&mut app.ui, sheet, move |ui| ui.remove(sheet));
		assert!(app.ui.contains(sheet) && app.ui.has_class(sheet, "closing"));
		at(&mut app, 160.0);
		assert!(!app.ui.contains(sheet), "gone after the 150ms fade");
	}

	/// Generic code leaves a prepared node with its exit, an unprepared one
	/// at once.
	#[test]
	fn prepared_nodes_leave_from_generic_code() {
		fn close<A: 'static>(ui: &mut Ui<A>, node: stencil_ui::NodeId) {
			leave_prepared(ui, node, move |ui| ui.remove(node));
		}
		let (mut app, sheet) = app("200ms");
		close(&mut app.ui, sheet);
		assert!(!app.ui.contains(sheet), "not prepared: at once");
		let (mut app, sheet) = self::app("200ms");
		prepare_leave(&mut app.ui, sheet);
		close(&mut app.ui, sheet);
		assert!(app.ui.contains(sheet) && leaving(&app.ui, sheet));
		at(&mut app, 210.0);
		assert!(!app.ui.contains(sheet));
	}
}
