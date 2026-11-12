//! Whole-tree preferences: Carly's `inspect settings` and `configure` tools
//! and `cx.settings`.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::{
	settings::{Settings, schema},
	view::Tern,
};

/// `key` without the `terminal.` prefix its leaves also answer to.
pub fn canonical(key: &str) -> &str {
	key.strip_prefix("terminal.").unwrap_or(key)
}

/// `settings` as a JSON tree.
pub fn tree(settings: &Settings) -> Result<Value, String> {
	serde_json::to_value(settings).map_err(|error| error.to_string())
}

/// The value at dotted `key` in `tree`.
pub fn lookup<'a>(tree: &'a Value, key: &str) -> Result<&'a Value, String> {
	let mut value = tree;
	for part in key.split('.') {
		value = value
			.get(part)
			.ok_or_else(|| format!("Unknown preference `{key}`."))?;
	}
	Ok(value)
}

fn flatten(value: &Value, prefix: &str, out: &mut BTreeMap<String, Value>) {
	if let Some(object) = value
		.as_object()
		.filter(|object| !object.is_empty() && (prefix.is_empty() || schema::is_section(prefix)))
	{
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

/// Every leaf under dotted `prefix` with its value.
pub fn list(settings: &Settings, prefix: &str) -> Result<Value, String> {
	let mut values = BTreeMap::new();
	flatten(&tree(settings)?, "", &mut values);
	let prefix = canonical(prefix);
	values.retain(|key, _| key.starts_with(prefix));
	serde_json::to_value(values).map_err(|error| error.to_string())
}

/// Every preference as a dotted key with its value and [`meta`]: what
/// Carly's `inspect object="settings"` reads instead of a typed schema.
pub fn catalog(settings: &Settings) -> Result<Map<String, Value>, String> {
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
	let shape = schema::shape(key);
	let variants = match key {
		"layout" => json!(crate::settings::Layout::ALL.map(|choice| choice.label())),
		"keymap" => json!(crate::settings::KeymapPreset::ALL.map(|choice| choice.name())),
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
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
	if shape.nullable {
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
	meta.insert(String::from("doc"), json!(schema::doc(shape.owner, field)));
	Ok(meta)
}

/// What `describe` says about `key`: its metadata and default (and the theme
/// names for the theme keys).
pub fn describe(app: &Tern, key: &str) -> Result<Value, String> {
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
	if key != "keybinds"
		&& let Some(incoming) = value.as_object().filter(|_| slot.is_object())
	{
		for (field, value) in incoming {
			replace(slot, field, value.clone())?;
		}
		return Ok(());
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
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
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
	let widgets = value["widgets"]
		.as_array()
		.ok_or("widgets must be a list of {id, style} objects")?;
	for widget in widgets {
		if widget["id"].as_str().is_none_or(str::is_empty) {
			return Err(String::from("Each widget needs a non-empty string `id`."));
		}
		let style = &widget["style"];
		if !style.is_null() && style.as_str().is_none_or(str::is_empty) {
			return Err(format!(
				"A widget's `style` is the word of one it offers (\"graph\"), not {style}."
			));
		}
	}
	for key in ["adjust_cell_width", "adjust_cell_height"] {
		if stencil_kit::cell::CellAdjust::deserialize(&value[key]).is_err() {
			return Err(format!("{key} takes whole px (2, -1) or a percentage (\"20%\")."));
		}
	}
	if value["prompt_style"]
		.as_str()
		.is_none_or(|name| stencil_term::PromptStyle::parse(name).is_none())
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
		if let Some(name) = value[key].as_str()
			&& !app.session.themes.iter().any(|theme| theme.name == name)
		{
			return Err(format!(
				"Unknown theme `{name}`. inspect object=settings and cx.settings:themes() list themes."
			));
		}
	}
	Ok(())
}

/// Validates a whole patch before applying it through normal preference
/// mutators.
pub fn set_many(app: &mut Tern, changes: &Map<String, Value>) -> Result<(), String> {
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

/// Binds `chord` to `actions` in the keybinds.
pub fn bind(app: &mut Tern, chord: &str, actions: Value) -> Result<(), String> {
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
pub fn configure(app: &mut Tern, args: &Value) -> Result<Map<String, Value>, String> {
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
		let Some(range) = effective_range(key, schema::shape(key).range)? else {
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
