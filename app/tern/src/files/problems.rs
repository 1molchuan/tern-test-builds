//! What a file's language server finds wrong with it right after something
//! other than an editor wrote it: an agent's edit, whose card in Tern's chat
//! shows it.
//!
//! A program on the hub's host asks with an
//! [`LspRequest`](super::wire::Request::LspRequest) of [`METHOD`] naming the
//! file. It runs on the servers the editor uses, one per workspace, found and
//! allowed the same way (Settings › Files & Editor › Language Servers): with
//! servers off, none installed or an unsupported file, it ends at once and
//! says why. Every answer holds all the file's errors and warnings, errors
//! first:
//!
//! ```json
//! [{"error": true, "line": 214, "col": 9, "message": "no field `timer`",
//!   "source": "rustc", "code": "E0609"}]
//! ```
//!
//! Servers publish as they go on checking, so answers keep coming, each in
//! place of the last, until the file changes again (they would be about text
//! that is gone), the asker leaves or [`FOLLOW`] is over. The file stays open
//! in its server that long, so a server an agent keeps busy isn't started for
//! each edit; it then stops as after any other file.

use std::{
	sync::Arc,
	time::{Duration, Instant},
};

use flume::{Receiver, RecvTimeoutError};
use serde_json::{Value, json};
use stencil_lsp::{
	LspManager,
	position::position_to_byte,
	types::{Diagnostic, DiagnosticSeverity},
};
use stencil_textbuf::Rope;

use super::{
	hub::QueryInput,
	lsp::{byte_to_scalar, query_error, query_text},
};

/// The method that follows a file's problems.
pub(crate) const METHOD: &str = "diagnostics";

/// How long a file rests before its server sees it: agents edit one file
/// several times in a row, and formatters run after them.
const SETTLE: Duration = Duration::from_secs(1);

/// How long a file is followed after its edit.
const FOLLOW: Duration = Duration::from_mins(5);

/// Most problems one answer holds.
const MAX: usize = 100;

/// Hands `report` the problems of `input`'s file each time they change, until
/// it is over; why it ended.
pub(super) fn follow(
	mgr: &Arc<LspManager>,
	stop: &Receiver<()>,
	input: QueryInput,
	report: impl Fn(&Value),
) -> String {
	let deadline = Instant::now() + FOLLOW;
	let canceled = || String::from("canceled: nobody follows the file");
	if stop.recv_timeout(SETTLE) != Err(RecvTimeoutError::Timeout) {
		return canceled();
	}
	let opened = input.resolve(stop).and_then(|(path, _)| {
		let text = query_text(&path)?;
		let watch = mgr
			.watch(path.clone(), text.snapshot())
			.map_err(|err| query_error(&err))?;
		Ok((path, text, watch))
	});
	let (path, text, watch) = match opened {
		Ok(opened) => opened,
		Err(why) => return why,
	};
	let mut last = None;
	loop {
		let heard = flume::Selector::new()
			.recv(&watch.published, |heard| {
				heard.map_err(|_| String::from("closed: no language server checks the file"))
			})
			.recv(stop, |_| Err(canceled()))
			.wait_deadline(deadline);
		let heard = match heard {
			Ok(Ok(heard)) => watch.published.try_iter().last().unwrap_or(heard),
			Ok(Err(why)) => return why,
			Err(_) => return String::from("closed: the file was followed long enough"),
		};
		match query_text(&path) {
			Ok(now) if now == text => {},
			Ok(_) => return format!("closed: {} changed since", path.display()),
			Err(why) => return why,
		}
		// An editor holds other text (unsaved, or not reloaded yet).
		if heard.text != text {
			continue;
		}
		let found = problems(&text, &heard.diagnostics);
		if last.as_ref() != Some(&found) {
			report(&found);
			last = Some(found);
		}
	}
}

/// The errors and warnings among `diagnostics` of `text`, errors first, then
/// in the file's order. Lines and columns count from 1, columns in characters.
fn problems(text: &Rope, diagnostics: &[Diagnostic]) -> Value {
	let mut found: Vec<_> = diagnostics
		.iter()
		.filter_map(|diagnostic| {
			let severity = diagnostic.severity.unwrap_or(DiagnosticSeverity::Error);
			matches!(severity, DiagnosticSeverity::Error | DiagnosticSeverity::Warning)
				.then_some((severity == DiagnosticSeverity::Warning, diagnostic))
		})
		.collect();
	found.sort_by_key(|&(warning, diagnostic)| (warning, diagnostic.range.start));
	found
		.into_iter()
		.take(MAX)
		.map(|(warning, diagnostic)| {
			let (line, col) = byte_to_scalar(text, position_to_byte(text, diagnostic.range.start));
			json!({
				"error": !warning,
				"line": line,
				"col": col,
				"message": diagnostic.message,
				"source": diagnostic.source,
				"code": diagnostic.code.as_ref().map(|code| match code {
					Value::String(code) => code.clone(),
					code => code.to_string(),
				}),
			})
		})
		.collect()
}
