//! Executing a SQL tab (DB4S `MainWindow::executeQuery` driving
//! `RunSql`): the engine's [`Run`] steps one statement per worker job, so
//! the UI shows each statement's result, pages a returned query into the
//! results before the next one runs, asks before a statement would commit
//! and stops between statements or interrupts the one running.
//!
//! Execute (⌘⏎, F5, ⌘R) runs the selection when one is selected, else
//! everything; Execute current line (⇧F5) runs from just after the last
//! `;` before the caret's line to the line's end, finishing a statement
//! that runs past it. While it runs the tab's editor is read-only (error
//! positions stay valid), its chip shows a live dot, Execute is disabled
//! and Stop (⌘.) is not. A failing statement ends the run: its range gets
//! an error squiggle with SQLite's message (when error indicators are on)
//! and the caret jumps to where SQLite located the error. The message pane
//! reads exactly as DB4S's (`Execution finished without errors.` /
//! `Result: 3 rows returned in 12ms` / `At line 1:` / the statement); the
//! user's SQL log gets the run as one entry once it ends.

use std::time::Duration;

use stencil_editor::Diagnostic;
use stencil_sqlite::{
	Pending,
	conn::{Conn, Source as LogSource},
	ops::{Engine as _, Status},
	run::{self, Outcome, Run, Scope, Statement, Step},
	schema::Schema,
};
use stencil_window::{MessageBox, MessageKind};

use super::{Asked, results};
use crate::view::{
	Tern,
	sqlite::browse::model::{RowCount, Source},
};

/// A run's statements under way.
pub struct Running {
	/// The tab they run in.
	pub tab:       u32,
	/// What runs.
	scope:         Scope,
	/// The run, while no job holds it.
	run:           Option<Run>,
	/// The job stepping it.
	pending:       Option<Pending<Landed>>,
	/// A statement returning rows, waiting for its first page and count.
	waiting:       Option<Statement>,
	/// DB4S's `-- EXECUTING … IN 'tab'` header for the log.
	header:        String,
	/// Each statement's log entry.
	log:           Vec<String>,
	/// The last statement and its status.
	last:          Option<(Statement, String)>,
	/// Stop was asked for.
	stopping:      bool,
	/// Waiting for the commit question's answer.
	asking_commit: bool,
	/// Close this tab once the run ends (its close was confirmed).
	pub close_tab: Option<u32>,
	/// Run this next (the user replaced the run).
	then:          Option<Scope>,
	/// Statements done.
	done:          usize,
}

impl Running {
	/// For `state`.
	pub fn state(&self) -> serde_json::Value {
		serde_json::json!({
			"tab": self.tab,
			"scope": match self.scope { Scope::All => "all", Scope::Selection => "selection", Scope::Line => "line" },
			"statements": self.done,
			"waiting_rows": self.waiting.is_some(),
			"asking_commit": self.asking_commit,
			"stopping": self.stopping,
		})
	}
}

/// One step's result as the worker reports it.
struct Landed {
	/// The run, handed back.
	run:    Run,
	/// What the step did; `Err`: the engine failed (no database, a
	/// savepoint SQLite refused).
	step:   Result<Option<Step>, String>,
	/// The connection's status after it.
	status: Status,
	/// The schema, once a run that changed it ended.
	schema: Option<Schema>,
}

/// Steps `run` once on the worker.
fn step(c: &mut Conn, mut run: Run) -> Landed {
	let _span = tracing::debug_span!("sql_step").entered();
	let step = run.step(c).map_err(|e| e.to_string());
	finish_landed(c, run, step)
}

/// The report after a step.
fn finish_landed(c: &Conn, run: Run, step: Result<Option<Step>, String>) -> Landed {
	let schema = (run.done() && run.structure_changed()).then(|| c.schema().clone());
	Landed { run, step, status: stencil_sqlite::engine::status(c), schema }
}

/// The byte range DB4S executes for `scope` in `text` with the primary
/// selection `sel` and the caret `caret`: the selection when it holds
/// more than whitespace (and `scope` isn't Line), else everything; `None`
/// when there is nothing to run.
pub fn scope_of(scope: Scope, text: &str, sel: std::ops::Range<usize>) -> Option<Scope> {
	let scope = match scope {
		Scope::Line => Scope::Line,
		_ if !text.get(sel.clone()).unwrap_or("").trim().is_empty() => Scope::Selection,
		_ => Scope::All,
	};
	let body = match scope {
		Scope::Selection => text.get(sel).unwrap_or(""),
		_ => text,
	};
	let t = body.trim();
	(!t.is_empty() && t != ";").then_some(scope)
}

/// Executes the current tab of block `id` (`scope` All picks the
/// selection when there is one); asks first when statements already run.
pub fn execute(app: &mut Tern, id: u64, scope: Scope) {
	let Some(view) = app.stage.sqlite(id).filter(|v| v.is_open()) else {
		return;
	};
	if view.execute.running.is_some() {
		super::ask(
			app,
			id,
			MessageBox {
				kind:     MessageKind::Warning,
				title:    Some(String::from("Already executing")),
				message:  String::from(
					"You are already executing SQL statements. Do you want to stop them in order to \
					 execute the current statements instead? Note that this might leave the database \
					 in an inconsistent state.",
				),
				detail:   None,
				buttons:  vec![String::from("Stop and Execute"), String::from("Cancel")],
				default:  1,
				cancel:   Some(1),
				checkbox: None,
			},
			Asked::Replace(scope),
		);
		return;
	}
	super::complete::close(app, id);
	let error_indicators = app.session.settings.sqlite.error_indicators;
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.sqlite_mut(id) else {
		return;
	};
	let Some(db) = view.db.as_ref() else {
		return;
	};
	let x = &mut view.execute;
	let Some(tab) = x.tabs.get_mut(x.current) else {
		return;
	};
	let text = tab.doc.text.to_string();
	let sel = tab.code.selections().primary();
	let Some(scope) = scope_of(scope, &text, sel.range()) else {
		return;
	};
	let caret = sel.head;
	let range = sel.range();
	tab.code.set_diagnostics(ui, &tab.doc, Vec::new());
	let _ = error_indicators;
	tab.message = results::Message::default();
	tab.results.clear();
	tab.doc.meta.read_only = Some(String::from("Statements are executing in this tab"));
	x.res.shown = None;
	let header = scope.header(&tab.title);
	let key = tab.key;
	let pending = db.call(move |c| {
		let run = match scope {
			Scope::All => Run::all(c, &text),
			Scope::Selection => Run::selection(c, &text, range),
			Scope::Line => Run::line(c, &text, caret),
		};
		step(c, run)
	});
	x.strip_shown = None;
	tracing::debug!(block = id, tab = key, ?scope, "sql run started");
	x.running = Some(Running {
		tab: key,
		scope,
		run: None,
		pending: Some(pending),
		waiting: None,
		header,
		log: Vec::new(),
		last: None,
		stopping: false,
		asking_commit: false,
		close_tab: None,
		then: None,
		done: 0,
	});
	app.render();
}

/// Stops block `id`'s running statements: interrupts the one running and
/// runs no more.
pub fn stop(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let Some(r) = view.execute.running.as_mut() else {
		return;
	};
	r.stopping = true;
	tracing::debug!(block = id, tab = r.tab, "sql run stopping");
	if let Some(db) = &view.db {
		db.interrupt();
	}
	let idle = r.pending.is_none() && !r.asking_commit;
	if idle {
		next(app, id);
	}
	app.render();
}

/// Stops what runs, then runs `scope` (the answer to "already
/// executing").
pub fn replace(app: &mut Tern, id: u64, scope: Scope) {
	if let Some(r) = app
		.stage
		.sqlite_mut(id)
		.and_then(|v| v.execute.running.as_mut())
	{
		r.then = Some(scope);
	}
	stop(app, id);
}

/// The commit question's answer: allow runs the statement (committing
/// first), refuse ends the run with it failing.
pub fn commit_answer(app: &mut Tern, id: u64, allow: bool) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let Some(db) = view.db.as_ref() else {
		return;
	};
	let Some(r) = view.execute.running.as_mut() else {
		return;
	};
	r.asking_commit = false;
	tracing::debug!(block = id, allow, "sql run commit answered");
	let Some(mut run) = r.run.take() else {
		return;
	};
	r.pending = Some(if allow {
		run.allow_commit();
		db.call(move |c| step(c, run))
	} else {
		db.call(move |c| {
			let refused = run
				.refuse_commit(c)
				.map(|s| Some(Step::Statement(s)))
				.map_err(|e| e.to_string());
			finish_landed(c, run, refused)
		})
	});
	app.render();
}

/// Takes block `id`'s step results and the waiting statement's first
/// page; whether anything landed.
pub fn poll(app: &mut Tern, id: u64) -> bool {
	let landed = app
		.stage
		.sqlite_mut(id)
		.and_then(|v| v.execute.running.as_mut())
		.and_then(|r| r.pending.as_mut().and_then(Pending::take));
	if let Some(landed) = landed {
		apply(app, id, landed);
		return true;
	}
	rows_ready(app, id)
}

/// Applies a step's result.
fn apply(app: &mut Tern, id: u64, landed: Landed) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	view.status = landed.status;
	if let Some(schema) = landed.schema {
		view.set_schema(schema);
	}
	let Some(r) = view.execute.running.as_mut() else {
		return;
	};
	r.pending = None;
	r.run = Some(landed.run);
	match landed.step {
		Err(message) => {
			let tab = r.tab;
			tracing::warn!(block = id, error = %message, "sql run step failed");
			if let Some(i) = view.execute.index(tab) {
				view.execute.tabs[i].message = results::Message {
					text:  format!("Execution finished with errors.\n{message}"),
					error: true,
				};
			}
			end(app, id);
		},
		Ok(None) => end(app, id),
		Ok(Some(Step::NeedsCommit { .. })) => {
			tracing::debug!(block = id, "sql run asks before committing");
			r.asking_commit = true;
			super::ask(
				app,
				id,
				MessageBox {
					kind:     MessageKind::Question,
					title:    Some(String::from("Commit changes?")),
					message:  String::from(
						"Setting PRAGMA values or vacuuming will commit your current transaction.\nAre \
						 you sure?",
					),
					detail:   None,
					buttons:  vec![String::from("Yes"), String::from("No")],
					default:  1,
					cancel:   Some(1),
					checkbox: None,
				},
				Asked::Commit,
			);
		},
		Ok(Some(Step::Statement(statement))) => statement_ran(app, id, statement),
	}
}

/// Shows what `statement` did and goes on (or ends the run).
fn statement_ran(app: &mut Tern, id: u64, statement: Statement) {
	let settings = app.session.settings.sqlite.clone();
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.sqlite_mut(id) else {
		return;
	};
	let Some(db) = view.db.as_ref() else {
		return;
	};
	let x = &mut view.execute;
	let Some(r) = x.running.as_mut() else {
		return;
	};
	r.done += 1;
	let key = r.tab;
	let Some(i) = x.index(key) else {
		// The tab closed: the run goes on without showing anything.
		if let Some(r) = x.running.as_mut() {
			r.last = Some((statement.clone(), statement.status(None, Duration::ZERO)));
		}
		next(app, id);
		return;
	};
	let tab = &mut x.tabs[i];
	x.res.shown = None;
	match &statement.outcome {
		Outcome::Rows { sql } => {
			tab.results
				.start_query(db, Source::new(sql.clone(), &settings), sql.clone());
			if let Some(r) = x.running.as_mut() {
				r.waiting = Some(statement);
			}
			return;
		},
		Outcome::Returned { rows } => tab.results.set_rows(rows.clone()),
		Outcome::Error { message, offset } => {
			let at = offset
				.unwrap_or(statement.range.start)
				.min(tab.doc.text.len());
			if settings.error_indicators {
				let range = statement.range.start.min(tab.doc.text.len())
					..statement.range.end.min(tab.doc.text.len());
				tab.code
					.set_diagnostics(ui, &tab.doc, vec![Diagnostic::error(range, message.clone())]);
			}
			tab.code.set_caret(ui, &tab.doc, at);
			tab.code.reveal(ui, &tab.doc, at, true);
		},
		Outcome::Changed { .. } | Outcome::Ok | Outcome::Interrupted => {},
	}
	let status = statement.status(None, Duration::ZERO);
	record(app, id, statement, status);
	next(app, id);
}

/// Logs `statement` with `status` and shows it in the message pane.
fn record(app: &mut Tern, id: u64, statement: Statement, status: String) {
	let Some(x) = app.stage.sqlite_mut(id).map(|v| &mut v.execute) else {
		return;
	};
	let Some(r) = x.running.as_mut() else {
		return;
	};
	r.log.push(statement.log_text(&status));
	let error = !statement.ok();
	let text = statement.result_text(&status);
	let key = r.tab;
	r.last = Some((statement, status));
	if let Some(i) = x.index(key) {
		x.tabs[i].message = results::Message { text, error };
	}
}

/// The waiting statement's result arrived (its first page and count, or
/// SQLite's error): its status, then the next statement.
fn rows_ready(app: &mut Tern, id: u64) -> bool {
	let Some(view) = app.stage.sqlite(id) else {
		return false;
	};
	let x = &view.execute;
	let Some(r) = x.running.as_ref().filter(|r| r.waiting.is_some()) else {
		return false;
	};
	let model = x.index(r.tab).and_then(|i| x.tabs[i].results.query());
	let outcome = match model {
		None => Some(Err(String::from("the results went away"))),
		Some(m) if m.error().is_some() => Some(Err(m.error().unwrap_or_default().to_owned())),
		Some(m) if !m.busy() && m.first_page().is_some() => {
			let rows = match m.count() {
				RowCount::Complete(n) | RowCount::Partial(n) => n,
				RowCount::Unknown => m.rows(),
			};
			Some(Ok((u64::try_from(rows).unwrap_or(u64::MAX), m.first_page().unwrap_or_default())))
		},
		Some(_) if r.stopping => Some(Ok((0, Duration::ZERO))),
		Some(_) => None,
	};
	let Some(outcome) = outcome else {
		return false;
	};
	let error_indicators = app.session.settings.sqlite.error_indicators;
	let Tern { ui, stage, .. } = app;
	let Some(view) = stage.sqlite_mut(id) else {
		return false;
	};
	let x = &mut view.execute;
	let Some(mut statement) = x.running.as_mut().and_then(|r| r.waiting.take()) else {
		return false;
	};
	let status = match outcome {
		Ok((rows, fetch)) => statement.status(Some(rows), fetch),
		Err(message) => {
			// A model error ends the run like a failing statement.
			if let Some(i) = x.running.as_ref().and_then(|r| x.index(r.tab)) {
				let tab = &mut x.tabs[i];
				let len = tab.doc.text.len();
				if error_indicators {
					let range = statement.range.start.min(len)..statement.range.end.min(len);
					tab.code
						.set_diagnostics(ui, &tab.doc, vec![Diagnostic::error(range, message.clone())]);
				}
				tab.code
					.set_caret(ui, &tab.doc, statement.range.start.min(len));
			}
			if let Some(r) = x.running.as_mut() {
				r.stopping = true;
			}
			statement.outcome = Outcome::Error { message: message.clone(), offset: None };
			message
		},
	};
	x.res.shown = None;
	record(app, id, statement, status);
	next(app, id);
	true
}

/// Steps on, or ends the run when it is done or was stopped.
fn next(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let Some(db) = view.db.as_ref() else {
		return;
	};
	let Some(r) = view.execute.running.as_mut() else {
		return;
	};
	let failed = r.last.as_ref().is_some_and(|(s, _)| !s.ok());
	let Some(mut run) = r.run.take() else {
		return;
	};
	if run.done() || failed {
		r.run = Some(run);
		end(app, id);
		return;
	}
	r.pending = Some(if r.stopping {
		// Stopped between statements: the run ends (and rereads the
		// schema when it changed it).
		db.call(move |c| {
			let stopped = run.stop(c).map(|()| None).map_err(|e| e.to_string());
			finish_landed(c, run, stopped)
		})
	} else {
		db.call(move |c| step(c, run))
	});
}

/// Ends block `id`'s run: the message pane's summary, the user's log
/// entry, the editor writable again, the data and schema refreshed.
fn end(app: &mut Tern, id: u64) {
	let Some(view) = app.stage.sqlite_mut(id) else {
		return;
	};
	let Some(r) = view.execute.running.take() else {
		return;
	};
	tracing::debug!(
		block = id,
		tab = r.tab,
		statements = r.done,
		stopped = r.stopping,
		ok = r.last.as_ref().is_none_or(|(s, _)| s.ok()),
		"sql run ended"
	);
	view.data_seq += 1;
	view.execute.strip_shown = None;
	view.execute.res.shown = None;
	if let Some(i) = view.execute.index(r.tab) {
		let tab = &mut view.execute.tabs[i];
		tab.doc.meta.read_only = None;
		if let Some((statement, status)) = &r.last {
			tab.message = results::Message {
				text:  run::finished_text(statement, status),
				error: !statement.ok(),
			};
		}
	}
	if let Some(db) = &view.db {
		let mut entry = r.header.clone();
		for line in &r.log {
			entry.push('\n');
			entry.push_str(line);
		}
		db.log().push(LogSource::User, entry);
	}
	if let Some(key) = r.close_tab {
		super::tabs::close(app, id, key);
	}
	// A database close waiting for the run to stop goes on.
	super::close::stopped(app, id);
	if let Some(scope) = r.then {
		execute(app, id, scope);
	}
	app.render();
}

#[cfg(test)]
mod tests {
	use stencil_sqlite::run::Scope;

	use super::scope_of;

	#[test]
	fn a_selection_runs_only_when_it_holds_sql() {
		let text = "SELECT 1;\nSELECT 2;";
		assert_eq!(scope_of(Scope::All, text, 0..9), Some(Scope::Selection));
		assert_eq!(
			scope_of(Scope::All, text, 9..10),
			Some(Scope::All),
			"a newline selected is no selection"
		);
		assert_eq!(scope_of(Scope::All, text, 3..3), Some(Scope::All));
		assert_eq!(
			scope_of(Scope::Line, text, 0..9),
			Some(Scope::Line),
			"the line ignores the selection"
		);
	}

	#[test]
	fn nothing_to_run_does_nothing() {
		assert_eq!(scope_of(Scope::All, "  ;  ", 0..0), None);
		assert_eq!(scope_of(Scope::All, "\n\n", 0..0), None);
		assert_eq!(scope_of(Scope::All, "SELECT 1; ", 9..10), Some(Scope::All));
	}
}
