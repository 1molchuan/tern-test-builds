//! VM-owned SQLite connections shared by plugins and Carly. Every database
//! operation runs on the engine's ordered worker, never the window thread.

use std::{cell::RefCell, collections::HashMap, path::PathBuf, rc::Rc};

use mlua::{Lua, Table, UserData, UserDataMethods};
use serde_json::{Value as Json, json};
use stencil_sqlite::{
	Db,
	conn::{OpenOptions, Rows, Source, Target},
	ops::{Engine as _, Event, Op, Reply, Ticket},
};

use super::{Shared, borrow};
use crate::{plugins::pending, view::Tern};

/// The scoped database namespace exposed as `cx.db`.
pub(super) struct DbCx<'a> {
	/// The window whose wake drives worker completions.
	pub(super) app: Shared<'a>,
}

/// A connection's explicit write opt-in, not a caller-controlled handle field.
struct Database {
	/// The connection's ordered background worker.
	db:       Db,
	/// True only when `open` explicitly received `read_only = false`.
	writable: bool,
	/// Replies drained from the worker that their calls haven't taken yet.
	replies:  RefCell<HashMap<Ticket, Reply>>,
}

impl Database {
	/// The reply to `ticket` once it landed.
	fn reply(&self, ticket: Ticket) -> Option<Reply> {
		let mut replies = self.replies.borrow_mut();
		for (landed, event) in self.db.drain() {
			if let Event::Done(reply) = event {
				replies.insert(landed, *reply);
			}
		}
		replies.remove(&ticket)
	}
}

/// Connections live until their owning Lua VM is dropped.
#[derive(Clone, Default)]
struct Databases(Rc<RefCell<Connections>>);

/// The VM-local connection identities and their workers.
#[derive(Default)]
struct Connections {
	/// Last issued id; Luau numbers represent these exactly.
	next: u64,
	/// Only successfully opened connections are visible.
	open: HashMap<u64, Rc<Database>>,
}

/// Gets this VM's database registry without retaining its Lua state.
fn databases(lua: &Lua) -> Databases {
	if let Some(dbs) = lua.app_data_ref::<Databases>() {
		return dbs.clone();
	}
	let dbs = Databases::default();
	lua.set_app_data(dbs.clone());
	dbs
}

/// Resolves an opaque connection id in the VM that opened it.
fn database(lua: &Lua, id: u64) -> mlua::Result<Rc<Database>> {
	databases(lua)
		.0
		.borrow()
		.open
		.get(&id)
		.cloned()
		.ok_or_else(|| mlua::Error::runtime("db: unknown connection in this VM"))
}

impl UserData for DbCx<'_> {
	fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
		methods.add_method("open", |lua, cx, (path, opts): (String, Option<Table>)| {
			let read_only = opts
				.as_ref()
				.map(|o| o.get::<Option<bool>>("read_only"))
				.transpose()?
				.flatten()
				.unwrap_or(true);
			let mut app = borrow(&cx.app)?;
			let path = PathBuf::from(path);
			let path = if path.is_absolute() {
				path
			} else {
				app.session
					.focused()
					.map_or_else(crate::session::home_dir, |p| p.cwd.clone())
					.join(path)
			};
			let db = Rc::new(Database {
				db:       Db::spawn(app.sqlite.wake()),
				writable: !read_only,
				replies:  RefCell::default(),
			});
			// Each engine quotes on its own thread: this one as the settings say.
			let opened = db.db.submit(Op::Open {
				target:  Target::File { path, read_only },
				options: OpenOptions::default(),
				quotes:  app.session.settings.sqlite.quotes,
				project: None,
			});
			let dbs = databases(lua);
			let id = {
				let mut connections = dbs.0.borrow_mut();
				if connections.next >= (1_u64 << 53) - 1 {
					return Err(mlua::Error::runtime("db: connection ids exhausted"));
				}
				connections.next += 1;
				connections.next
			};
			pending::hold(
				lua,
				&mut app,
				"db.open",
				None,
				Box::new(move |_, _| {
					db.reply(opened).map(|reply| match reply {
						Reply::Opened(Ok(_)) => {
							dbs.0.borrow_mut().open.insert(id, Rc::clone(&db));
							Ok(json!(id))
						},
						Reply::Opened(Err(error)) => Err(error),
						_ => Err(String::from("db: the engine answered something else")),
					})
				}),
			)
		});
		methods.add_method("tables", |lua, cx, id: u64| {
			let db = database(lua, id)?;
			let op = Op::Rows {
				sql:      String::from(
					"SELECT name FROM main.sqlite_schema WHERE type IN ('table', 'view') AND \
					 substr(name, 1, 7) != 'sqlite_' ORDER BY name",
				),
				limit:    None,
				readonly: false,
			};
			let mut app = borrow(&cx.app)?;
			hold(lua, &mut app, db, op, |reply| {
				let rows = rows(reply)?;
				Ok(Json::Array(rows.rows.into_iter().flatten().map(cell).collect()))
			})
		});
		methods.add_method("schema", |lua, cx, (id, table): (u64, String)| {
			let db = database(lua, id)?;
			let sql = format!(
				"SELECT sql FROM main.sqlite_schema WHERE type IN ('table', 'view') AND name = {}",
				stencil_sqlite::ident::string(&table),
			);
			let mut app = borrow(&cx.app)?;
			hold(lua, &mut app, db, Op::Value { sql }, move |reply| {
				let Reply::Value(value) = reply else {
					return Err(String::from("db: the engine answered something else"));
				};
				let value = value?;
				if value.is_null() {
					Err(format!("db: no table or view `{table}`"))
				} else {
					Ok(cell(value))
				}
			})
		});
		methods.add_method("query", |lua, cx, (id, sql, opts): (u64, String, Option<Table>)| {
			let limit = opts
				.as_ref()
				.map(|o| o.get::<Option<u64>>("limit"))
				.transpose()?
				.flatten()
				.unwrap_or(1000);
			let db = database(lua, id)?;
			let op = Op::Rows { sql, limit: Some(limit), readonly: true };
			let mut app = borrow(&cx.app)?;
			hold(lua, &mut app, db, op, |reply| rows(reply).map(result))
		});
		methods.add_method("exec", |lua, cx, (id, sql): (u64, String)| {
			let db = database(lua, id)?;
			if !db.writable {
				return Err(mlua::Error::runtime("db.exec requires open(path, {read_only = false})"));
			}
			let op = Op::ExecClean { sql, source: Source::User };
			let mut app = borrow(&cx.app)?;
			hold(lua, &mut app, db, op, |reply| match reply {
				Reply::Landed(landed) => landed.result.map(|_| Json::Null),
				_ => Err(String::from("db: the engine answered something else")),
			})
		});
	}
}

/// Sends `op` to `db`'s worker and keeps the worker alive until `finish`
/// settles its reply into the requesting VM.
fn hold(
	lua: &Lua,
	app: &mut Tern,
	db: Rc<Database>,
	op: Op,
	mut finish: impl FnMut(Reply) -> Result<Json, String> + 'static,
) -> mlua::Result<mlua::AnyUserData> {
	let ticket = db.db.submit(op);
	pending::hold(lua, app, "db", None, Box::new(move |_, _| db.reply(ticket).map(&mut finish)))
}

/// The rows an [`Op::Rows`] read.
fn rows(reply: Reply) -> Result<Rows, String> {
	match reply {
		Reply::Rows(rows) => rows,
		_ => Err(String::from("db: the engine answered something else")),
	}
}

/// Encodes cells losslessly across the JSON-to-Luau awaitable bridge.
fn cell(value: stencil_sqlite::Value) -> Json {
	match value {
		stencil_sqlite::Value::Null => Json::Null,
		stencil_sqlite::Value::Integer(n) if n.unsigned_abs() > (1_u64 << 53) => {
			json!({"integer": n.to_string()})
		},
		stencil_sqlite::Value::Integer(n) => json!(n),
		stencil_sqlite::Value::Real(n) if !n.is_finite() => json!({"real": n.to_string()}),
		stencil_sqlite::Value::Real(n) => json!(n),
		stencil_sqlite::Value::Text(s) => Json::String(s),
		stencil_sqlite::Value::Blob(bytes) => json!({"blob": bytes}),
	}
}

/// The public query result: positional rows aligned with column names.
fn result(rows: Rows) -> Json {
	json!({
		"columns": rows.columns,
		"rows": rows.rows.into_iter().map(|row| row.into_iter().map(cell).collect::<Vec<_>>())
			.collect::<Vec<_>>(),
	})
}
