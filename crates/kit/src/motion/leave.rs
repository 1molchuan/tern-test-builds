//! Exits the stylesheet gives: a surface whose `--leave` is a time stays
//! drawn that long once it closes, marked `.closing` (its exit animation's
//! cue) and `inert` (hits pass through it, keys and assistive tech leave
//! it), before whatever closed it takes it away. Without `--leave`, or
//! under reduced motion, it goes at once.
//!
//! ```css
//! .sheet { --leave: 240ms; }
//! .sheet.closing { animation: sheetOut var(--leave) linear both; }
//! ```
//!
//! Menus, popovers and the palette close through [`leave`]; an app's own
//! surfaces call it where they hide or remove themselves, and [`stay`]
//! where they open.

use stencil_ui::{HasUi, NodeId, TimerId, Ui};

/// The wait of a node leaving.
struct Leaving(TimerId);

/// How long `node`'s exit lasts (ms): its `--leave`; `None` without one or
/// under reduced motion.
pub fn exit<A>(ui: &Ui<A>, node: NodeId) -> Option<f64> {
	if ui.reduced_motion || !ui.contains(node) {
		return None;
	}
	let value = ui.node(node).style().computed.var_value("--leave")?;
	let value = value.trim();
	let ms = match value.strip_suffix("ms") {
		Some(ms) => ms.trim().parse().ok()?,
		None => value.strip_suffix('s')?.trim().parse::<f64>().ok()? * 1000.0,
	};
	(ms > 0.0).then_some(ms)
}

/// Closes `node` with its exit ([`exit`]), then `done` takes it away (hides
/// or removes it); `done` runs at once without one. Focus in `node` leaves
/// it. Leaving again restarts the wait; [`stay`] cancels it.
pub fn leave<A: HasUi>(ui: &mut Ui<A>, node: NodeId, done: impl FnOnce(&mut Ui<A>) + 'static) {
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
		let ui = app.ui();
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
pub fn leaving<A>(ui: &Ui<A>, node: NodeId) -> bool {
	ui.state::<Leaving>(node).is_some()
}

#[cfg(test)]
mod tests {
	use stencil_ui::{HasUi, Tag, Ui};

	use super::{leave, leaving, stay};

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

	/// Without an exit, or under reduced motion, the node goes at once.
	#[test]
	fn no_exit_or_reduced_motion_goes_at_once() {
		let (mut app, sheet) = app("0s");
		leave(&mut app.ui, sheet, move |ui| ui.remove(sheet));
		assert!(!app.ui.contains(sheet));
		let (mut app, sheet) = app_reduced();
		leave(&mut app.ui, sheet, move |ui| ui.remove(sheet));
		assert!(!app.ui.contains(sheet));
	}

	fn app_reduced() -> (App, stencil_ui::NodeId) {
		let (mut app, sheet) = app("200ms");
		app.ui.reduced_motion = true;
		(app, sheet)
	}
}
