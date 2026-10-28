//! The engine's errors.

/// What went wrong in the engine.
#[derive(Debug, thiserror::Error)]
pub enum Error {
	/// SQLite refused (its message, as `sqlite3_errmsg` words it).
	#[cfg(not(target_arch = "wasm32"))]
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
	/// The operation was interrupted ([`crate::sqlite::Db::interrupt`]) or
	/// canceled.
	#[error("interrupted")]
	Interrupted,
	/// The database is open read-only and the operation would write
	/// (setting a savepoint, as DB4S refuses it).
	#[error("the database is read-only")]
	ReadOnly,
	/// A statement needs a collation SQLite doesn't have and the user has
	/// not allowed its stand-in yet (DB4S's "Collation needed! Proceed?"):
	/// ask, then [`crate::sqlite::conn::Conn::allow_collation`] and retry.
	#[error("no such collation sequence: {0}")]
	CollationNeeded(String),
	/// Anything else, worded for people.
	#[error("{0}")]
	Message(String),
}

#[cfg(not(target_arch = "wasm32"))]
impl From<rusqlite::Error> for Error {
	/// SQLite's errors, except `SQLITE_INTERRUPT` which is
	/// [`Error::Interrupted`] so callers tell a stop from a failure, and a
	/// missing collation, which is [`Error::CollationNeeded`] so the UI
	/// can ask for it.
	fn from(error: rusqlite::Error) -> Self {
		if let rusqlite::Error::SqliteFailure(_, Some(message)) = &error
			&& let Some(name) = crate::sqlite::conn::needed_collation(message)
		{
			return Self::CollationNeeded(name.to_owned());
		}
		match error.sqlite_error_code() {
			Some(rusqlite::ErrorCode::OperationInterrupted) => Self::Interrupted,
			_ => Self::Sqlite(error),
		}
	}
}

/// The engine's result.
pub type Result<T, E = Error> = std::result::Result<T, E>;
