//! The engines behind Tern's database block, without a UI.
//!
//! - [`sqlite`]: SQLite databases, everything the block does to one:
//!   connections, schema model, queries, edits, import and export, on a worker
//!   thread. The block's engine; other kinds of data open through it.
//! - [`parquet`]: Apache Parquet files as SQLite virtual tables, read in place
//!   (native targets only). Every [`sqlite::conn::Conn`] can create them, and
//!   opening a Parquet file opens such a table.
//!
//! A new kind of database goes in a module of its own beside these.

#[cfg(not(target_arch = "wasm32"))]
pub mod parquet;
pub mod sqlite;
