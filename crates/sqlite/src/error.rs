//! The engine's errors.

/// What went wrong in the engine.
#[derive(Debug, thiserror::Error)]
pub enum Error {
	/// SQLite refused (its message, as `sqlite3_errmsg` words it).
	#[error("{0}")]
	Sqlite(rusqlite::Error),
	/// Reading or writing a file.
	#[error("{0}")]
	Io(#[from] std::io::Error),
	/// SQL the engine could not parse (a `CREATE` statement, a filter).
	#[error("{0}")]
	Parse(String),
	/// No database is open.
	#[error("no database is open")]
	Closed,
	/// The operation was interrupted ([`crate::Db::interrupt`]) or canceled.
	#[error("interrupted")]
	Interrupted,
	/// The database is open read-only and the operation would write
	/// (setting a savepoint, as DB4S refuses it).
	#[error("the database is read-only")]
	ReadOnly,
	/// Anything else, worded for people.
	#[error("{0}")]
	Message(String),
}

impl From<rusqlite::Error> for Error {
	/// SQLite's errors, except `SQLITE_INTERRUPT` which is
	/// [`Error::Interrupted`] so callers tell a stop from a failure.
	fn from(error: rusqlite::Error) -> Self {
		match error.sqlite_error_code() {
			Some(rusqlite::ErrorCode::OperationInterrupted) => Self::Interrupted,
			_ => Self::Sqlite(error),
		}
	}
}

/// The engine's result.
pub type Result<T, E = Error> = std::result::Result<T, E>;
