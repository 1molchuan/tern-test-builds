//! Actions and user-initiated questions shared by plugins and Carly.

use mlua::{MultiValue, UserDataMethods};

use super::{Cx, borrow};

/// Registers actions and the private bridge used by Carly's persistent plugin
/// proxy.
pub(super) fn methods<'a, M: UserDataMethods<Cx<'a>>>(methods: &mut M) {
	{
		use stencil_carly::schedule::TaskId;
		use stencil_plugins::api::json::{from_json, to_json_at};

		methods.add_method("_carly_schedule", |_, cx, spec: mlua::Value| {
			let mut app = borrow(&cx.app)?;
			let spec = to_json_at(&spec, "spec")?;
			crate::view::carly::tasks::add(&mut app, spec, cx.caller.by())
				.map(|id| id.0)
				.map_err(mlua::Error::runtime)
		});
		methods.add_method("_carly_tasks", |lua, cx, ()| {
			let app = borrow(&cx.app)?;
			from_json(lua, &crate::view::carly::tasks::info(&app))
		});
		methods.add_method("_carly_cancel", |_, cx, id: mlua::Value| {
			let id = match id {
				mlua::Value::Integer(id) => u32::try_from(id).ok(),
				mlua::Value::Number(id)
					if id.is_finite()
						&& id.fract() == 0.0
						&& (0.0..=f64::from(u32::MAX)).contains(&id) =>
				{
					Some(id as u32)
				},
				_ => None,
			}
			.ok_or_else(|| {
				mlua::Error::runtime(
					stencil_i18n::tr!("cli.plugins_cx_carly.id_expected_an_integer_from_to")
						.into_owned(),
				)
			})?;
			let mut app = borrow(&cx.app)?;
			Ok(crate::view::carly::tasks::cancel(&mut app, TaskId(id)))
		});
	}
	methods.add_method("action", |_, cx, name: String| {
		let mut app = borrow(&cx.app)?;
		super::actions::shortcut(&mut app, &name).map_err(mlua::Error::runtime)?;
		Ok(())
	});
	{
		methods.add_method("ask_carly", |_, cx, text: String| {
			if text.trim().is_empty() {
				return Err(mlua::Error::runtime(
					stencil_i18n::tr!("cli.plugins_cx_carly.cx_ask_carly_needs_a_question").into_owned(),
				));
			}
			let mut app = borrow(&cx.app)?;
			super::super::window::ask_carly(&mut app, text);
			Ok(())
		});
		methods.add_method(
			"_plugin_has",
			|_, cx, (id, name): (mlua::LuaString, Option<mlua::LuaString>)| {
				let app = borrow(&cx.app)?;
				let id = id.to_str()?;
				let name = name.as_ref().map(mlua::LuaString::to_str).transpose()?;
				Ok(super::super::window::carly::visible(&app, &id, name.as_deref()))
			},
		);
		methods.add_method("_plugin_help", |_, cx, id: Option<mlua::LuaString>| {
			let app = borrow(&cx.app)?;
			let id = id.as_ref().map(mlua::LuaString::to_str).transpose()?;
			Ok(super::super::window::carly::help(&app, id.as_deref()))
		});
		methods.add_method("_plugin_export", |lua, cx, mut args: MultiValue| {
			let id = args.pop_front().ok_or_else(|| {
				mlua::Error::runtime(
					stencil_i18n::tr!("cli.plugins_cx_carly.missing_plugin_id").into_owned(),
				)
			})?;
			let name = args.pop_front().ok_or_else(|| {
				mlua::Error::runtime(
					stencil_i18n::tr!("cli.plugins_cx_carly.missing_export_name").into_owned(),
				)
			})?;
			let (mlua::Value::String(id), mlua::Value::String(name)) = (id, name) else {
				return Err(mlua::Error::runtime(
					stencil_i18n::tr!("cli.plugins_cx_carly.plugin_id_and_export_name_must_be")
						.into_owned(),
				));
			};
			let mut app = borrow(&cx.app)?;
			let id = id.to_str()?;
			let name = name.to_str()?;
			super::super::window::carly::call(lua, &mut app, &cx.caller, &id, &name, args)
		});
	}
}

#[cfg(test)]
mod tests {
	use crate::{plugins::ops::Caller, session::Session, settings::Settings, view::Tern};

	#[test]
	fn schedule_api_uses_scoped_callers_and_validates_fields() {
		let lua = mlua::Lua::new();
		let carly = lua.create_table().unwrap();
		crate::plugins::install_carly_tasks(&lua, &carly).unwrap();
		lua.globals().set("carly", carly).unwrap();
		assert!(
			lua.load("return carly.tasks()")
				.eval::<mlua::Value>()
				.unwrap_err()
				.to_string()
				.contains("needs a scoped window callback")
		);

		let mut app = Tern::new(Session::new(Settings::default(), std::env::temp_dir(), true));
		let caller = Caller::Plugin(String::from("scheduler"));
		super::super::scoped(&lua, &mut app, &caller, |_| {
			lua.load(
				r#"
				local id = carly.schedule({
					title = "API test", when = "every 30m", prompt = "Check the build.",
				})
				local task
				for _, row in carly.tasks() do
					if row.id == id then task = row end
				end
				assert(task and task.title == "API test" and task.by == "plugin:scheduler")
				assert(task.next ~= nil and task.paused == false)
				local ok, err = pcall(carly.schedule, {title = 12, when = "every 30m"})
				assert(not ok and string.find(tostring(err), "title:"))
				ok, err = pcall(carly.cancel, 0.5)
				assert(not ok and string.find(tostring(err), "id:"))
				assert(carly.cancel(0) == false)
				assert(carly.cancel(id) == true and carly.cancel(id) == false)
				return true
			"#,
			)
			.eval::<bool>()
		})
		.unwrap();
		assert!(super::super::current(&lua).is_err(), "the scoped registry must be cleared");
	}
}
