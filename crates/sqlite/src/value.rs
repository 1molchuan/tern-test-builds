//! A cell's value as SQLite stores it: one of its five storage classes.

use std::fmt;

use rusqlite::types::{ToSqlOutput, ValueRef};

/// One SQLite value. Text that is not valid UTF-8 is read as
/// [`Value::Text`] decoded lossily unless the caller decodes the bytes
/// through a table encoding first ([`Value::from_text_bytes`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Value {
	/// SQL `NULL`.
	#[default]
	Null,
	/// A 64-bit integer.
	Integer(i64),
	/// A 64-bit float.
	Real(f64),
	/// Text.
	Text(String),
	/// Bytes.
	Blob(Vec<u8>),
}

/// A value's storage class, the `typeof()` of SQL.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Class {
	/// `null`.
	Null,
	/// `integer`.
	Integer,
	/// `real`.
	Real,
	/// `text`.
	Text,
	/// `blob`.
	Blob,
}

impl Value {
	/// The storage class.
	pub const fn class(&self) -> Class {
		match self {
			Self::Null => Class::Null,
			Self::Integer(_) => Class::Integer,
			Self::Real(_) => Class::Real,
			Self::Text(_) => Class::Text,
			Self::Blob(_) => Class::Blob,
		}
	}

	/// Whether it is `NULL`.
	pub const fn is_null(&self) -> bool {
		matches!(self, Self::Null)
	}

	/// Text read from the database as raw bytes, decoded through
	/// `encoding` when given, else as UTF-8 (lossily).
	pub fn from_text_bytes(bytes: &[u8], encoding: Option<&'static encoding_rs::Encoding>) -> Self {
		match encoding {
			Some(encoding) => Self::Text(encoding.decode_without_bom_handling(bytes).0.into_owned()),
			None => Self::Text(String::from_utf8_lossy(bytes).into_owned()),
		}
	}

	/// Reads a column of a row as SQLite returned it.
	pub fn from_ref(value: ValueRef<'_>, encoding: Option<&'static encoding_rs::Encoding>) -> Self {
		match value {
			ValueRef::Null => Self::Null,
			ValueRef::Integer(i) => Self::Integer(i),
			ValueRef::Real(f) => Self::Real(f),
			ValueRef::Text(bytes) => Self::from_text_bytes(bytes, encoding),
			ValueRef::Blob(bytes) => Self::Blob(bytes.to_vec()),
		}
	}

	/// The value as text the way SQLite's `CAST(x AS TEXT)` shows numbers;
	/// blobs as lossy UTF-8; `NULL` as empty.
	pub fn text(&self) -> std::borrow::Cow<'_, str> {
		use std::borrow::Cow;
		match self {
			Self::Null => Cow::Borrowed(""),
			Self::Integer(i) => Cow::Owned(i.to_string()),
			Self::Real(f) => Cow::Owned(real_text(*f)),
			Self::Text(s) => Cow::Borrowed(s),
			Self::Blob(b) => String::from_utf8_lossy(b),
		}
	}

	/// The value's bytes: text and blobs as stored, numbers as their text.
	pub fn bytes(&self) -> std::borrow::Cow<'_, [u8]> {
		use std::borrow::Cow;
		match self {
			Self::Text(s) => Cow::Borrowed(s.as_bytes()),
			Self::Blob(b) => Cow::Borrowed(b),
			other => Cow::Owned(other.text().into_owned().into_bytes()),
		}
	}
}

/// A float as SQLite prints it: `1.0`, `0.5`, `1.0e+20`.
pub fn real_text(f: f64) -> String {
	if f.is_finite() && f.fract() == 0.0 && f.abs() < 1e15 {
		format!("{f:.1}")
	} else {
		format!("{f}")
	}
}

impl fmt::Display for Value {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(&self.text())
	}
}

impl rusqlite::ToSql for Value {
	fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
		Ok(ToSqlOutput::Borrowed(match self {
			Self::Null => ValueRef::Null,
			Self::Integer(i) => ValueRef::Integer(*i),
			Self::Real(f) => ValueRef::Real(*f),
			Self::Text(s) => ValueRef::Text(s.as_bytes()),
			Self::Blob(b) => ValueRef::Blob(b),
		}))
	}
}

impl rusqlite::types::FromSql for Value {
	fn column_result(value: ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
		Ok(Self::from_ref(value, None))
	}
}

#[cfg(test)]
mod tests {
	use super::real_text;

	#[test]
	fn reals_print_as_sqlite_does() {
		assert_eq!(real_text(1.0), "1.0");
		assert_eq!(real_text(0.5), "0.5");
		assert_eq!(real_text(-3.0), "-3.0");
	}
}
