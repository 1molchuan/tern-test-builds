//! What a language server finds wrong with the files an agent edited, shown
//! on the edits' cards.
//!
//! No agent reports it: the chat asks the process that opened it
//! ([`crate::Launch::diagnostics`]), once per edited file.

use std::path::PathBuf;

use flume::Receiver;
use serde::Deserialize;

/// An error or a warning in a file.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Problem {
	/// An error, else a warning.
	pub error:   bool,
	/// Its line, from 1.
	pub line:    u32,
	/// Its column, from 1, in characters.
	pub col:     u32,
	/// What is wrong.
	pub message: String,
	/// What found it (`rustc`).
	pub source:  Option<String>,
	/// The finder's code for it (`E0308`).
	pub code:    Option<String>,
}

/// A file to follow after an edit.
pub struct Watch {
	/// The file, absolute.
	pub path:   PathBuf,
	/// Takes the file's problems whenever they change, each list in place of
	/// the last.
	pub report: Box<dyn Fn(Vec<Problem>) + Send>,
	/// Disconnects once nobody wants them any more.
	pub stop:   Receiver<()>,
}

/// Starts following a file, without waiting for anything.
pub type DiagnosticsHook = Box<dyn Fn(Watch)>;
