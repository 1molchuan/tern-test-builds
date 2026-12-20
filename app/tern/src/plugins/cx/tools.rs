//! Host tools (`tern.tools`) backed by the same registry and workspace context
//! as Carly (`crate::view::carly::tools`), gated by Tern's capability approval
//! model (`tools` for read-only discovery, context and read tools;
//! `tools.write` for mutating tools).

use std::time::Duration;

use mlua::{Lua, UserDataMethods, Value};
use serde_json::{Map, Value as Json, json};
use tern_carly::{Answer, Call, Origin};
use tern_plugins::{
	api::json::{from_json, to_json_at},
	replica::cap::authorize,
	vm::Awaitable,
};

use super::{Cx, app_id, borrow, cap::Grants};
use crate::{
	plugins::ops::Caller,
	session::hosts,
	view::{
		Tern,
		carly::tools::{self, Access, Outcome},
	},
};

/// Whether this caller may read (`tools`) and mutate (`tools.write`) through
/// `tern.tools`.
fn permissions(lua: &Lua, app: &Tern, caller: &Caller) -> mlua::Result<(bool, bool)> {
	if caller.is_carly() {
		return Ok((true, true));
	}
	let plugin = match caller {
		Caller::Plugin(id) => id.as_str(),
		Caller::Carly { .. } => "",
	};
	let declared = lua
		.app_data_ref::<Grants>()
		.map_or_else(Vec::new, |g| g.0.clone());
	let approved = app.session.plugin_approvals(hosts::LOCAL, plugin, "window");
	let names = authorize(&declared, approved);
	let can_read = names.iter().any(|name| name == "tools");
	if !can_read {
		return Err(mlua::Error::runtime("capability permission denied: tools"));
	}
	let can_write = names.iter().any(|name| name == "tools.write");
	Ok((can_read, can_write))
}

fn answer_json(answer: Answer) -> Json {
	let mut out = Map::with_capacity(3);
	out.insert(String::from("text"), Json::String(answer.text));
	out.insert(String::from("error"), Json::Bool(answer.error));
	if !answer.images.is_empty() {
		out.insert(
			String::from("images"),
			Json::Array(
				answer
					.images
					.into_iter()
					.map(|image| json!({ "mime": image.mime, "data": image.data }))
					.collect(),
			),
		);
	}
	Json::Object(out)
}

/// Registers the private `_tools_*` bridge methods called by `tern.tools`.
pub(super) fn methods<'a, M: UserDataMethods<Cx<'a>>>(methods: &mut M) {
	methods.add_method("_tools_list", |lua, cx, ()| {
		let app = borrow(&cx.app)?;
		let (_, can_write) = permissions(lua, &app, &cx.caller)?;
		let list = lua.create_table()?;
		for builtin in tools::plugin_builtins() {
			if !can_write && matches!(builtin.access, Access::Write) {
				continue;
			}
			let row = lua.create_table_with_capacity(0, 5)?;
			row.set("name", &*builtin.tool.name)?;
			row.set("label", &*builtin.tool.label)?;
			row.set("description", builtin.tool.description.as_str())?;
			row.set("parameters", from_json(lua, &builtin.tool.parameters)?)?;
			row.set("access", builtin.access.label())?;
			list.raw_push(row)?;
		}
		Ok(list)
	});

	methods.add_method("_tools_context", |lua, cx, target: Option<i64>| {
		let mut app = borrow(&cx.app)?;
		permissions(lua, &app, &cx.caller)?;
		let target = target.map(app_id).or_else(|| app.session.focus_id());
		Ok(tools::context(&mut app, target))
	});

	methods.add_method("_tools_call", |lua, cx, (name, raw_args): (String, Option<Value>)| {
		let mut app = borrow(&cx.app)?;
		let (_, can_write) = permissions(lua, &app, &cx.caller)?;
		let args = match raw_args {
			None | Some(Value::Nil) => Json::Object(Map::new()),
			Some(value) => {
				let json = to_json_at(&value, "args")?;
				if !json.is_object() {
					return Err(mlua::Error::runtime("tern.tools.call: args must be a table"));
				}
				json
			},
		};
		let builtin = tools::find_plugin_tool(&name)
			.ok_or_else(|| mlua::Error::runtime(format!("tern.tools.call: unknown tool `{name}`")))?;
		if builtin.writes(&args) && !can_write {
			return Err(mlua::Error::runtime("capability permission denied: tools.write"));
		}
		let call = Call { id: String::new(), name, args, origin: Origin::User };
		match tools::run_builtin(&mut app, builtin, &call, &cx.caller) {
			Outcome::Now(answer) => {
				let data = Awaitable::hold(lua, "tool")?;
				let id = data.borrow::<Awaitable>()?.id;
				let value = from_json(lua, &answer_json(answer))?;
				Awaitable::settle(lua, id, Ok(value));
				Ok(data)
			},
			Outcome::Wait(mut wait) => {
				let deadline = Some(wait.deadline() + Duration::from_secs(1));
				crate::plugins::pending::hold(lua, &mut app, "tool", deadline, move |app, now| {
					wait.step(app, now).map(|answer| Ok(answer_json(answer)))
				})
			},
		}
	});
}
