//! The database engine behind Tern's SQLite block: everything DB Browser for
//! SQLite does to a database, without a UI.
//!
//! - [`conn::Conn`] owns one SQLite connection: opening (read-only, new, in
//!   memory), attaching, the savepoints every edit happens in (write, revert,
//!   undo), pragmas, record edits, extensions, the `REGEXP` function and the
//!   log of every statement it runs.
//! - [`worker::Db`] runs a [`conn::Conn`] on its own thread: the UI hands it
//!   closures ([`worker::Db::call`]) and takes their results from a
//!   [`worker::Pending`] once the window's wake fires; a running statement can
//!   be interrupted.
//! - [`schema`] models tables, fields, constraints, indices, views and
//!   triggers, parsed from their `CREATE` statements ([`parse`] over [`lexer`])
//!   and generating them back; [`alter`] rebuilds a table into a new definition
//!   the way SQLite's documentation prescribes.
//! - [`run`] executes scripts statement by statement (Execute SQL); [`query`]
//!   and [`filter`] build the browsed table's filtered, sorted `SELECT`;
//!   [`regex`](crate::regex) is the PCRE-style dialect `REGEXP`, filters
//!   and Find and Replace share;
//!   [`rows`] caches its pages; [`data`] tells text, JSON, XML, images and
//!   binary apart; [`format`] holds display and conditional formats.
//! - [`csv`], [`import`] and [`export`] move data in and out (CSV, JSON, SQL
//!   dumps); [`project`] is the state DB4S keeps in `.sqbpro` files.
//!
//! Generated SQL quotes names through [`ident`].

pub mod alter;
pub mod conn;
pub mod csv;
pub mod data;
mod error;
pub mod export;
pub mod filter;
pub mod format;
pub mod ident;
pub mod import;
pub mod keywords;
pub mod lexer;
pub mod parse;
pub mod project;
pub mod query;
pub mod regex;
pub mod rows;
pub mod run;
pub mod schema;
pub mod value;
pub mod worker;

pub use error::{Error, Result};
pub use ident::ObjectId;
pub use value::{Class, Value};
pub use worker::{Db, Pending, Wake};
