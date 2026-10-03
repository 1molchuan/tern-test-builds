//! wasm32, where the engine is absent: a [`Job`] takes lines as the native
//! one does and publishes no spans, so its views show them plain.

use std::{ops::Range, sync::Arc};

use super::{Exact, Grammar, Lines, Run, Spans};

/// A highlight job that leaves every line plain.
#[derive(Debug, Default)]
pub struct Job;

#[allow(
	clippy::unused_self,
	clippy::needless_pass_by_value,
	reason = "the native job's API, whose arguments only an engine would use"
)]
impl Job {
	/// Starts a job; no line of it ever gets spans.
	pub fn start(_grammar: Grammar, _wake: impl Fn() + Send + Sync + 'static) -> Self {
		Self
	}

	/// Always `false`: nothing waits for spans.
	pub const fn pending(&self) -> bool {
		false
	}

	/// Takes `lines` on `stream`; they stay plain.
	pub fn push(&self, _stream: usize, _lines: Arc<[String]>) {}

	/// Takes source-backed lines on `stream`; they stay plain.
	pub fn push_source(&self, _stream: usize, _source: Arc<str>, _rows: Arc<[Range<usize>]>) {}

	/// Takes a discontinuity on `stream`.
	pub const fn reset(&self, _stream: usize) {}

	/// Always `false`: no batch is ever published.
	pub const fn sync(&mut self) -> bool {
		false
	}

	/// Always `None`: every line is plain.
	pub const fn spans(&self, _stream: usize, _line: usize) -> Option<&Spans> {
		None
	}
}

/// An incremental highlighter that leaves every line plain (the native
/// tracker's API).
#[derive(Debug, Default)]
pub struct Tracker {
	/// Lines of the current text.
	len: usize,
}

#[allow(
	clippy::unused_self,
	clippy::needless_pass_by_value,
	reason = "the native tracker's API, whose arguments only an engine would use"
)]
impl Tracker {
	/// Starts tracking `text`; no line of it ever gets spans.
	pub fn start(
		_grammar: Grammar,
		text: Arc<dyn Lines>,
		_wake: impl Fn() + Send + Sync + 'static,
	) -> Self {
		Self { len: text.len() }
	}

	/// Takes the next snapshot.
	pub fn edit(&mut self, text: Arc<dyn Lines>, _at: usize, _removed: usize, _inserted: usize) {
		self.len = text.len();
	}

	/// Takes the viewport's rows and columns.
	pub const fn want(&mut self, _rows: Range<usize>, _cols: Option<usize>) {}

	/// Always `None`: nothing is ever published.
	pub const fn sync(&mut self) -> Option<Range<usize>> {
		None
	}

	/// Always `None`: every line is plain.
	pub const fn spans(&self, _line: usize) -> Option<(&[Run], Exact)> {
		None
	}

	/// Always `false`: there is no engine to lex with.
	pub const fn lex_now(&mut self, _line: usize, _text: &str) -> bool {
		false
	}

	/// Every line is final (plain).
	pub const fn progress(&self) -> (usize, usize) {
		(self.len, self.len)
	}

	/// Takes a grammar; lines stay plain.
	pub fn set_grammar(&mut self, _grammar: Grammar) {}

	/// Takes a pause; nothing is ever published anyway.
	pub const fn pause(&mut self, _on: bool) {}
}
