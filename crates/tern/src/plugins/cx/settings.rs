//! Whole-tree preferences shared by Carly and window plugins.

use std::collections::BTreeMap;

use mlua::{Table, UserData, UserDataMethods, Value as LuaValue};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use stencil_plugins::api::json as lua_json;

use super::{Shared, borrow, settings_schema};
use crate::{settings::Settings, view::Tern};

/// A scoped window's preferences.
pub(super) struct SettingsCx<'a> {
	/// The window owning these preferences.
	pub(super) app: Shared<'a>,
}

impl UserData for SettingsCx<'_> {
	fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
		methods.add_method("get", |lua, cx, key: String| {
			let app = borrow(&cx.app)?;
			let tree = tree(&app.session.settings).map_err(mlua::Error::runtime)?;
			read_value(lua, lookup(&tree, canonical(&key)).map_err(mlua::Error::runtime)?)
		});
		methods.add_method("set", |lua, cx, (key, value): (String, LuaValue)| {
			let value = lua_json::to_json(&value)?;
			let mut app = borrow(&cx.app)?;
			set_many(&mut app, &Map::from_iter([(key.clone(), value)]))
				.map_err(mlua::Error::runtime)?;
			let tree = tree(&app.session.settings).map_err(mlua::Error::runtime)?;
			read_value(lua, lookup(&tree, canonical(&key)).map_err(mlua::Error::runtime)?)
		});
		methods.add_method("set_many", |lua, cx, values: Table| {
			let value = lua_json::to_json(&LuaValue::Table(values))?;
			let changes = value
				.as_object()
				.ok_or_else(|| mlua::Error::runtime("expected a table"))?;
			let mut app = borrow(&cx.app)?;
			set_many(&mut app, changes).map_err(mlua::Error::runtime)?;
			leaf_table(lua, &list(&app.session.settings, "").map_err(mlua::Error::runtime)?)
		});
		methods.add_method("list", |lua, cx, prefix: Option<String>| {
			let app = borrow(&cx.app)?;
			leaf_table(
				lua,
				&list(&app.session.settings, prefix.as_deref().unwrap_or(""))
					.map_err(mlua::Error::runtime)?,
			)
		});
		methods.add_method("describe", |lua, cx, key: String| {
			let app = borrow(&cx.app)?;
			let description = describe(&app, &key).map_err(mlua::Error::runtime)?;
			let value = lua_json::from_json(lua, &description)?;
			if let LuaValue::Table(table) = &value {
				table.set("default", lua_json::from_json(lua, &description["default"])?)?;
			}
			Ok(value)
		});
		methods.add_method("themes", |lua, cx, ()| {
			let app = borrow(&cx.app)?;
			let themes: Vec<_> = app
				.session
				.themes
				.iter()
				.map(|theme| theme.name.as_str())
				.collect();
			lua_json::from_json(lua, &json!(themes))
		});
		methods.add_method("keybinds", |lua, cx, ()| {
			let app = borrow(&cx.app)?;
			let value =
				serde_json::to_value(&app.session.settings.keybinds).map_err(mlua::Error::external)?;
			lua_json::from_json(lua, &value)
		});
		methods.add_method("bind", |_, cx, (chord, actions): (String, LuaValue)| {
			let actions = lua_json::to_json(&actions)?;
			let mut app = borrow(&cx.app)?;
			bind(&mut app, &chord, actions).map_err(mlua::Error::runtime)
		});
		methods.add_method("unbind", |_, cx, chord: String| {
			let mut app = borrow(&cx.app)?;
			bind(&mut app, &chord, json!([])).map_err(mlua::Error::runtime)
		});
	}
}

fn read_value(lua: &mlua::Lua, value: &Value) -> mlua::Result<LuaValue> {
	if value.is_null() {
		Ok(LuaValue::Nil)
	} else {
		lua_json::from_json(lua, value)
	}
}

fn leaf_table(lua: &mlua::Lua, values: &Value) -> mlua::Result<Table> {
	let table = lua.create_table()?;
	if let Some(values) = values.as_object() {
		for (key, value) in values {
			table.set(key.as_str(), lua_json::from_json(lua, value)?)?;
		}
	}
	Ok(table)
}

fn canonical(key: &str) -> &str {
	key.strip_prefix("terminal.").unwrap_or(key)
}

fn tree(settings: &Settings) -> Result<Value, String> {
	serde_json::to_value(settings).map_err(|error| error.to_string())
}

fn lookup<'a>(tree: &'a Value, key: &str) -> Result<&'a Value, String> {
	let mut value = tree;
	for part in key.split('.') {
		value = value
			.get(part)
			.ok_or_else(|| format!("Unknown preference `{key}`."))?;
	}
	Ok(value)
}

fn flatten(value: &Value, prefix: &str, out: &mut BTreeMap<String, Value>) {
	if let Some(object) = value.as_object().filter(|object| {
		!object.is_empty() && (prefix.is_empty() || settings_schema::shape(prefix).kind == "object")
	}) {
		for (key, value) in object {
			let key = if prefix.is_empty() {
				key.clone()
			} else {
				format!("{prefix}.{key}")
			};
			flatten(value, &key, out);
		}
	} else {
		out.insert(prefix.to_owned(), value.clone());
	}
}

fn list(settings: &Settings, prefix: &str) -> Result<Value, String> {
	let mut values = BTreeMap::new();
	flatten(&tree(settings)?, "", &mut values);
	let prefix = canonical(prefix);
	values.retain(|key, _| key.starts_with(prefix));
	serde_json::to_value(values).map_err(|error| error.to_string())
}

/// Every preference as a dotted key with its value and [`meta`]: what
/// Carly's `inspect object="settings"` reads instead of a typed schema.
pub(crate) fn catalog(settings: &Settings) -> Result<Map<String, Value>, String> {
	let Value::Object(values) = list(settings, "")? else {
		return Err(String::from("settings must serialize as an object"));
	};
	values
		.into_iter()
		.map(|(key, value)| {
			let mut entry = meta(&key)?;
			entry.insert(String::from("value"), value);
			Ok((key, Value::Object(entry)))
		})
		.collect()
}

/// A preference's type, choices, effective range, nullability and Rust
/// documentation, shared by `describe` and [`catalog`]; absent facts are
/// left out.
fn meta(key: &str) -> Result<Map<String, Value>, String> {
	let shape = settings_schema::shape(key);
	let variants = match key {
		"layout" => json!(crate::settings::Layout::ALL.map(|choice| choice.label())),
		"keymap" => json!(crate::settings::KeymapPreset::ALL.map(|choice| choice.name())),
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		"cloud.size" => json!(crate::settings::cloud::MachineSize::ALL.map(|choice| choice.wire())),
		"prompt_style" => json!(stencil_term::PromptStyle::ALL.map(|style| style.name())),
		_ if key.starts_with("prompt_parts.") => prompt_part_choices(key),
		_ if !shape.variants.is_empty() => json!(shape.variants),
		_ => Value::Null,
	};
	let kind = if variants.is_array() {
		"enum"
	} else if shape.kind == "object" || key == "prompt_parts.layout" {
		"table"
	} else if matches!(key, "prompt_parts.line_end" | "prompt_parts.icons" | "prompt_parts.spaced") {
		"boolean"
	} else {
		shape.kind
	};
	let mut meta = Map::new();
	meta.insert(String::from("type"), json!(kind));
	if variants.is_array() {
		meta.insert(String::from("enum"), variants);
	}
	if let Some(range) = effective_range(key, shape.range)? {
		meta.insert(String::from("range"), range);
	}
	if shape.nullable && key != "status_bar" {
		meta.insert(String::from("nullable"), json!(true));
	}
	if key == "prompt_parts.layout" {
		// What `left` and `right` may list.
		meta.insert(String::from("elements"), json!(crate::settings::prompt_segment_names()));
	}
	if key == "prompt_parts.char" {
		meta.insert(String::from("custom"), json!("custom:<one or two columns>"));
	}
	let field = key.rsplit('.').next().unwrap_or(key);
	meta.insert(String::from("doc"), json!(settings_schema::doc(shape.owner, field)));
	Ok(meta)
}

fn describe(app: &Tern, key: &str) -> Result<Value, String> {
	let key = canonical(key);
	let defaults = tree(&Settings::default())?;
	let mut meta = meta(key)?;
	meta.insert(String::from("default"), lookup(&defaults, key)?.clone());
	if matches!(key, "theme_dark" | "theme_light") {
		let themes: Vec<_> = app
			.session
			.themes
			.iter()
			.map(|theme| theme.name.as_str())
			.collect();
		meta.insert(String::from("type"), json!("enum"));
		meta.insert(String::from("enum"), json!(themes));
	}
	Ok(Value::Object(meta))
}

fn effective_range(key: &str, range: Option<Value>) -> Result<Option<Value>, String> {
	let Some(mut range) = range else {
		return Ok(None);
	};
	for edge in ["min", "max"] {
		let mut value = tree(&Settings::default())?;
		replace(&mut value, key, range[edge].clone())?;
		let mut settings: Settings =
			serde_json::from_value(value).map_err(|error| error.to_string())?;
		settings.clamp();
		range[edge] = lookup(&tree(&settings)?, key)?.clone();
	}
	Ok(Some(range))
}

fn replace(tree: &mut Value, key: &str, value: Value) -> Result<(), String> {
	let mut slot = tree;
	for part in key.split('.') {
		slot = slot
			.get_mut(part)
			.ok_or_else(|| format!("Unknown preference `{key}`."))?;
	}
	if key != "keybinds" {
		if let Some(incoming) = value.as_object().filter(|_| slot.is_object()) {
			for (field, value) in incoming {
				replace(slot, field, value.clone())?;
			}
			return Ok(());
		}
	}
	*slot = value;
	Ok(())
}

/// The names a prompt part (`prompt_parts.<part>`) takes, `null` for one
/// that isn't a choice of names.
fn prompt_part_choices(key: &str) -> Value {
	use stencil_term::prompt_bar::design::{
		Clock, DirFormat, Fill, Frame, Gap, GitFormat, Palette, PromptChar, Separator,
	};
	/// The stored names of `all`.
	fn names<T: Copy>(all: &[T], name: fn(T) -> &'static str) -> Value {
		json!(all.iter().map(|&c| name(c)).collect::<Vec<_>>())
	}
	match key.trim_start_matches("prompt_parts.") {
		"palette" => names(Palette::ALL, Palette::name),
		"fill" => names(Fill::ALL, Fill::name),
		"shape" => names(&stencil_term::PromptShape::ALL, stencil_term::PromptShape::name),
		"frame" => names(Frame::ALL, Frame::name),
		"gap" => names(Gap::ALL, Gap::name),
		"char" => json!(
			PromptChar::ALL
				.iter()
				.map(PromptChar::name)
				.collect::<Vec<_>>()
		),
		"separator" => names(Separator::ALL, Separator::name),
		"git" => names(GitFormat::ALL, GitFormat::name),
		"dir" => names(DirFormat::ALL, DirFormat::name),
		"clock" => names(Clock::ALL, Clock::name),
		_ => Value::Null,
	}
}

/// `prompt_parts`: each part `null` (the preset's) or one of its names
/// ([`prompt_part_choices`]; the prompt character also `custom:<text>`),
/// the switches booleans, the layout `left` and `right` lists of known
/// element names.
fn validate_parts(parts: &Value) -> Result<(), String> {
	let parts = parts.as_object().ok_or("prompt_parts must be a table")?;
	for (part, value) in parts {
		let key = format!("prompt_parts.{part}");
		match part.as_str() {
			"collapse" if !value.is_boolean() => {
				return Err(String::from("prompt_parts.collapse must be a boolean"));
			},
			"line_end" | "icons" | "spaced" if !(value.is_null() || value.is_boolean()) => {
				return Err(format!("{key} is null or a boolean"));
			},
			"layout" => validate_layout(value)?,
			"char" if !value.is_null() => {
				value
					.as_str()
					.and_then(stencil_term::prompt_bar::design::PromptChar::parse)
					.ok_or_else(|| {
						format!(
							"Unknown {key}; describe lists its values (or custom:<one or two columns>)."
						)
					})?;
			},
			_ => {
				let choices = prompt_part_choices(&key);
				if let (Some(choices), false) = (choices.as_array(), value.is_null())
					&& !choices.contains(value)
				{
					return Err(format!("Unknown {key}; describe lists its values."));
				}
			},
		}
	}
	Ok(())
}

/// `prompt_parts.layout`: `null`, or `left` and `right` lists of known
/// element names.
fn validate_layout(value: &Value) -> Result<(), String> {
	if value.is_null() {
		return Ok(());
	}
	let layout = value
		.as_object()
		.and_then(|_| serde_json::from_value::<stencil_term::Layout>(value.clone()).ok())
		.ok_or("prompt_parts.layout is null or {\"left\": [names], \"right\": [names]}")?;
	let known = crate::settings::prompt_segment_names();
	match layout
		.left
		.iter()
		.chain(&layout.right)
		.find(|name| !known.contains(&name.as_str()))
	{
		Some(name) => {
			Err(format!("Unknown prompt segment `{name}`; describe prompt_parts.layout lists them."))
		},
		None => Ok(()),
	}
}

fn validate_special(value: &Value, app: &Tern) -> Result<(), String> {
	let layout = value["layout"].as_str().ok_or("layout must be a string")?;
	if !crate::settings::Layout::ALL
		.iter()
		.any(|choice| choice.label() == layout)
	{
		return Err(format!("Unknown layout `{layout}`."));
	}
	let keymap = value["keymap"].as_str().ok_or("keymap must be a string")?;
	if !crate::settings::KeymapPreset::ALL
		.iter()
		.any(|choice| choice.name() == keymap)
	{
		return Err(format!("Unknown keymap `{keymap}`."));
	}
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	{
		let size = value["cloud"]["size"]
			.as_str()
			.ok_or("cloud.size must be a string")?;
		if !crate::settings::cloud::MachineSize::ALL
			.iter()
			.any(|choice| choice.wire() == size)
		{
			return Err(format!("Unknown cloud size `{size}`."));
		}
	}
	if !value["status_bar"].is_boolean() {
		return Err(String::from("status_bar must be a boolean"));
	}
	if crate::settings::CellAdjust::deserialize(&value["adjust_cell_height"]).is_err() {
		return Err(String::from(
			"adjust_cell_height takes whole px (2, -1) or a percentage (\"20%\").",
		));
	}
	if !value["prompt_style"]
		.as_str()
		.is_some_and(|name| stencil_term::PromptStyle::parse(name).is_some())
	{
		return Err(String::from("Unknown prompt_style; describe lists its values."));
	}
	validate_parts(&value["prompt_parts"])?;
	for (key, previous) in [
		("theme_dark", &app.session.settings.theme_dark),
		("theme_light", &app.session.settings.theme_light),
	] {
		if value[key].as_str() == previous.as_deref() {
			continue;
		}
		if let Some(name) = value[key].as_str() {
			if !app.session.themes.iter().any(|theme| theme.name == name) {
				return Err(format!(
					"Unknown theme `{name}`. inspect object=settings and cx.settings:themes() list \
					 themes."
				));
			}
		}
	}
	Ok(())
}

/// Validates a whole patch before applying it through normal preference
/// mutators.
pub(crate) fn set_many(app: &mut Tern, changes: &Map<String, Value>) -> Result<(), String> {
	let mut value = tree(&app.session.settings)?;
	let mut keys = Vec::new();
	for (key, change) in changes {
		let key = canonical(key);
		if keys.iter().any(|other: &&str| {
			*other == key
				|| other
					.strip_prefix(key)
					.is_some_and(|rest| rest.starts_with('.'))
				|| key
					.strip_prefix(*other)
					.is_some_and(|rest| rest.starts_with('.'))
		}) {
			return Err(format!("Overlapping preference `{key}`."));
		}
		keys.push(key);
		replace(&mut value, key, change.clone())?;
	}
	validate_special(&value, app)?;
	let next: Settings = serde_json::from_value(value).map_err(|error| error.to_string())?;
	let old = &app.session.settings;
	let keys = old.keybinds != next.keybinds
		|| old.keymap != next.keymap
		|| old.keymap_prefix != next.keymap_prefix
		|| old.swap_ctrl_cmd != next.swap_ctrl_cmd;
	if keys {
		let (_, mut errors) = crate::view::keymap::Keymap::new(&next, &[]);
		if !errors.is_empty() {
			let (_, previous) = crate::view::keymap::Keymap::new(old, &[]);
			errors.retain(|error| !previous.contains(error));
			if !errors.is_empty() {
				return Err(errors.join("; "));
			}
		}
	}
	let plugins = old.plugins != next.plugins || old.plugins_disabled != next.plugins_disabled;
	app.session.apply_settings(next);
	if keys {
		crate::view::keys::apply(app);
	}
	if plugins {
		app.session.reload_plugins();
		crate::plugins::reload(app);
	}
	Ok(())
}

fn bind(app: &mut Tern, chord: &str, actions: Value) -> Result<(), String> {
	let mut keybinds =
		serde_json::to_value(&app.session.settings.keybinds).map_err(|error| error.to_string())?;
	keybinds
		.as_object_mut()
		.ok_or("keybinds must be a table")?
		.insert(chord.to_owned(), actions);
	set_many(app, &Map::from_iter([(String::from("keybinds"), keybinds)]))
}

/// Applies Carly's `configure` patch (`{"settings": {key: value}}`, the keys
/// [`catalog`] lists, dotted or nested) through [`set_many`] and returns the
/// patched leaves' new values.
///
/// # Errors
///
/// Arguments other than one settings object, a number outside its key's
/// effective range (which [`set_many`] would clamp instead), or anything
/// [`set_many`] rejects; nothing applies then.
pub(crate) fn configure(app: &mut Tern, args: &Value) -> Result<Map<String, Value>, String> {
	let patch = args
		.as_object()
		.filter(|args| args.len() == 1)
		.and_then(|args| args.get("settings"))
		.and_then(Value::as_object)
		.ok_or("configure takes one settings object.")?;
	let mut leaves = BTreeMap::new();
	for (key, value) in patch {
		flatten(value, canonical(key), &mut leaves);
	}
	for (key, value) in &leaves {
		let Some(range) = effective_range(key, settings_schema::shape(key).range)? else {
			continue;
		};
		let outside = value.as_f64().is_some_and(|number| {
			range["min"].as_f64().is_some_and(|min| number < min)
				|| range["max"].as_f64().is_some_and(|max| number > max)
		});
		if outside {
			return Err(format!("{key} must be {}–{}.", range["min"], range["max"]));
		}
	}
	set_many(app, patch)?;
	let tree = tree(&app.session.settings)?;
	leaves
		.into_keys()
		.map(|key| {
			let value = lookup(&tree, &key)?.clone();
			Ok((key, value))
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{
		plugins::cx::{Caller, scoped},
		session::Session,
		settings::ThemePref,
	};

	fn settings_app() -> Tern {
		Tern::new(Session::new(Settings::default(), std::env::temp_dir(), true))
	}

	#[test]
	fn settings_namespace_whole_tree_metadata_and_lua_mutations() {
		let mut app = settings_app();
		let lua = mlua::Lua::new();
		scoped(&lua, &mut app, &Caller::Plugin(String::from("settings-test")), |cx| {
			lua.globals().set("cx", cx)?;
			lua.load(
				r#"
				local all = cx.settings:list()
				assert(all["carly.model"] ~= nil)
				assert(all["sqlite.editor_font_size"] ~= nil)
				assert(all["theme_dark"] ~= nil)
				local font = cx.settings:describe("terminal.font_size")
				assert(font.type == "integer" and font.range.min > 0)
				assert(string.find(font.doc, "Grid font size"))
				local figure = cx.settings:describe("notebook.figure_format")
				assert(figure.type == "enum" and figure.enum[1] == "png")
				assert(cx.settings:set("opacity", 101) == 100)
				cx.settings:set_many({["carly.model"] = "@default",
					notebook = {start_on_open = true}})
				assert(cx.settings:get("carly.model") == "@default")
				assert(cx.settings:get("notebook.start_on_open") == true)
				cx.settings:set("files.auto_save", {after_delay = 1200})
				assert(cx.settings:list()["files.auto_save"].after_delay == 1200)
				assert(cx.settings:describe("files.auto_save").enum[2] == "after_delay")
				cx.settings:bind("cmd+shift+h", "new_tab")
				assert(cx.settings:keybinds()["cmd+shift+h"] == "new_tab")
				cx.settings:unbind("cmd+shift+h")
				assert(#cx.settings:keybinds()["cmd+shift+h"] == 0)
				cx.settings:set("theme_dark", nil)
				assert(cx.settings:get("theme_dark") == nil)
			"#,
			)
			.exec()
		})
		.expect("settings Lua");
		assert!(app.session.ephemeral());
	}

	#[test]
	fn settings_namespace_rejects_invalid_atomic_and_overlapping_patches() {
		let mut app = settings_app();
		let before = app.session.settings.clone();
		for patch in [
			json!({"font_size": 17, "notebook.no_such_key": true}),
			json!({"notebook": {"start_on_open": true, "no_such_key": true}}),
			json!({"notebook": {}, "notebook.start_on_open": true}),
			json!({"layout": "Typo"}),
			json!({"keymap": "Typo"}),
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			json!({"cloud.size": "Typo"}),
			json!({"prompt_style": "Typo"}),
			json!({"prompt_parts.palette": "Typo"}),
			json!({"prompt_parts": {"shape": "zigzag"}}),
			json!({"prompt_parts.char": "custom:abc"}),
			json!({"prompt_parts.icons": "yes"}),
			json!({"prompt_parts.collapse": null}),
			json!({"prompt_parts.no_such_part": "x"}),
			json!({"prompt_parts.layout": {"left": ["no_such_segment"]}}),
			json!({"prompt_parts.layout": ["dir"]}),
			json!({"adjust_cell_height": "tall"}),
			json!({"carly.model": false}),
			json!({"keybinds": {"cmd+shift+h": "not_a_real_action"}}),
		] {
			assert!(set_many(&mut app, patch.as_object().unwrap()).is_err(), "{patch}");
			assert_eq!(app.session.settings, before);
		}
	}

	#[test]
	fn settings_namespace_metadata_matches_every_default_leaf() {
		let app = settings_app();
		let values = list(&Settings::default(), "").expect("preferences");
		for key in values.as_object().unwrap().keys() {
			let description = describe(&app, key).unwrap_or_else(|why| panic!("{key}: {why}"));
			assert!(!description["type"].as_str().unwrap().is_empty(), "{key}");
			assert!(!description["doc"].as_str().unwrap().is_empty(), "{key}");
			assert_eq!(description["default"], values[key], "{key}");
		}
		assert_eq!(describe(&app, "opacity").unwrap()["range"], json!({"min": 0, "max": 100}));
		assert_eq!(
			describe(&app, "prompt_parts.shape").unwrap()["enum"],
			json!(["auto", "rounded", "pill", "arrow", "slanted", "square", "chips", "fade"])
		);
		let palette = describe(&app, "prompt_parts.palette").unwrap();
		assert_eq!(palette["type"], "enum");
		assert_eq!(palette["nullable"], true);
		assert!(palette["enum"].as_array().unwrap().contains(&json!("nord")));
		assert_eq!(palette["doc"], "The colors.");
		assert_eq!(describe(&app, "prompt_parts.icons").unwrap()["type"], "boolean");
		let segments = describe(&app, "prompt_parts.layout").unwrap();
		assert_eq!(segments["type"], "table");
		assert_eq!(segments["nullable"], true);
		assert!(
			segments["elements"]
				.as_array()
				.unwrap()
				.contains(&json!("kubecontext"))
		);
		assert_eq!(
			describe(&app, "notebook.autosave_secs").unwrap()["range"]["max"],
			json!(crate::settings::notebook::MAX_AUTOSAVE_SECS)
		);
	}

	#[test]
	fn prompt_parts_take_known_names_custom_characters_layouts_and_null() {
		let mut app = settings_app();
		let patch = json!({
			"prompt_parts.palette": "nord",
			"prompt_parts.char": "custom:»",
			"prompt_parts.icons": false,
			"prompt_parts.layout": {"left": ["dir", "vcs"], "right": ["kubecontext"]},
		});
		set_many(&mut app, patch.as_object().unwrap()).expect("known parts");
		let parts = &app.session.settings.prompt_parts;
		assert_eq!(parts.palette, Some(stencil_term::prompt_bar::design::Palette::Nord));
		assert_eq!(parts.char, stencil_term::prompt_bar::design::PromptChar::custom("»"));
		assert_eq!(parts.icons, Some(false));
		let layout = parts.layout.clone().expect("stored");
		assert_eq!(layout.left, ["dir", "vcs"]);
		assert_eq!(layout.right, ["kubecontext"]);
		let reset = json!({"prompt_parts.palette": null, "prompt_parts.layout": null});
		set_many(&mut app, reset.as_object().unwrap()).expect("null");
		assert_eq!(app.session.settings.prompt_parts.palette, None);
		assert_eq!(app.session.settings.prompt_parts.layout, None);
	}

	#[test]
	fn configure_updates_advanced_settings_and_rejects_invalid_patches_atomically() {
		let mut app = settings_app();
		let before = app.session.settings.clone();
		for patch in [
			json!({"opacity": 101}),
			json!({"font_size": 16, "frame_latency": 4}),
			json!({"notebook": {"autosave_secs": crate::settings::notebook::MAX_AUTOSAVE_SECS + 1}}),
			json!({"font_size": 16, "not_a_setting": true}),
			json!({"layout": "unknown"}),
		] {
			assert!(configure(&mut app, &json!({"settings": patch})).is_err(), "{patch}");
			assert_eq!(app.session.settings, before);
		}
		assert!(configure(&mut app, &json!({})).is_err());
		let changed = configure(
			&mut app,
			&json!({"settings": {
				"theme": "Light",
				"terminal.font_size": 16,
				"frame_latency": 3,
				"adjust_cell_height": "20%",
				"carly.model": "@default",
				"notebook": {"start_on_open": true}
			}}),
		)
		.expect("full settings update");
		assert_eq!(changed["font_size"], 16);
		assert_eq!(changed["notebook.start_on_open"], true);
		assert_eq!(changed.len(), 6, "{changed:?}");
		assert_eq!(app.session.settings.theme, ThemePref::Light);
		assert_eq!(app.session.settings.font_size, 16);
		assert_eq!(app.session.settings.frame_latency, 3);
		assert_eq!(
			app.session.settings.adjust_cell_height,
			crate::settings::CellAdjust::Percent(20.0)
		);
		assert_eq!(app.session.settings.carly.model, "@default");
		assert!(app.session.settings.notebook.start_on_open);
	}
}
