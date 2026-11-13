//! Widgets plugins offer the widget bar (`tern.chrome.widget`).
//!
//! Either half may offer them. A window half's `render` runs in the window
//! for the focused pane. A host half's runs on its worker where the panes
//! run (the session daemon) when the widget is registered and at every
//! `tern.chrome.refresh`, and its [`HostWidget`]s reach every window
//! attached to that daemon, on this machine or another (`Reply::Widgets`,
//! a JSON array of them), so a widget can show state only the host has.
//!
//! The types cross the wire and build on every target; reading a spec or a
//! view from Lua ([`spec`], [`view`]) needs the VM.

use serde::{Deserialize, Serialize};

/// The style words a widget may offer: its text alone, or a bar, a ring
/// or a sparkline before it.
pub const STYLES: [&str; 4] = ["text", "bar", "ring", "graph"];

/// Most samples a view's `series` keeps (the newest).
pub const SERIES_MAX: usize = 120;

/// What a widget shows: its `render`'s result.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WidgetView {
	/// Its text.
	pub text:    String,
	/// Its icon's name, in place of the declared one.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub icon:    Option<String>,
	/// Its tone (`data-tone`: `accent`, `muted`, `error`, …).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub tone:    Option<String>,
	/// Its tooltip.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub title:   Option<String>,
	/// The action name a click runs (`new_tab`, `plugin.<plugin>.<id>`).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub command: Option<String>,
	/// How full its bar or ring is, 0–1.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub value:   Option<f32>,
	/// Its graph's samples, 0–1 each, oldest first.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub series:  Vec<f32>,
}

/// A widget a plugin's host half offers, with what it shows now.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HostWidget {
	/// The plugin's id.
	pub plugin:      String,
	/// The widget's id within the plugin.
	pub id:          String,
	/// Its name in the bar's editor.
	pub name:        String,
	/// What it shows, for the editor; empty when none.
	#[serde(default, skip_serializing_if = "String::is_empty")]
	pub description: String,
	/// Its icon's name.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub icon:        Option<String>,
	/// The style words it offers ([`STYLES`]): never empty, the first its
	/// default.
	pub styles:      Vec<String>,
	/// What its `render` returned last (`None`: nil, or it failed).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub view:        Option<WidgetView>,
}

#[cfg(not(target_arch = "wasm32"))]
pub use lua::{Spec, check_id, spec, view};

/// Reading specs and views from Lua.
#[cfg(not(target_arch = "wasm32"))]
mod lua {
	use mlua::{Function, Table, Value};

	use super::{SERIES_MAX, STYLES, WidgetView};
	use crate::manifest;

	/// A widget as `tern.chrome.widget`'s `spec` declares it.
	#[derive(Clone, Debug)]
	pub struct Spec {
		/// Its id within the plugin.
		pub id:          String,
		/// Its name.
		pub name:        String,
		/// What it shows (may be empty).
		pub description: String,
		/// Its icon's name.
		pub icon:        Option<String>,
		/// Its style words ([`STYLES`]), the default first.
		pub styles:      Vec<&'static str>,
		/// What it shows.
		pub render:      Function,
	}

	/// Errors unless `id` may name a widget (`^[a-z][a-z0-9-]{0,31}$`).
	///
	/// # Errors
	/// `tern.chrome.widget: bad id …`.
	pub fn check_id(id: &str) -> mlua::Result<()> {
		if manifest::valid_id(id) {
			return Ok(());
		}
		Err(mlua::Error::runtime(format!(
			"tern.chrome.widget: bad id `{id}` (a lowercase letter, then up to 31 lowercase letters, \
			 digits and `-`)"
		)))
	}

	/// Widget `id` (checked with [`check_id`]) as `tern.chrome.widget`'s
	/// `spec` declares it.
	///
	/// # Errors
	/// No name or render function, an unknown icon or style.
	pub fn spec(id: &str, spec: &Table) -> mlua::Result<Spec> {
		let fail = |why: String| mlua::Error::runtime(format!("tern.chrome.widget `{id}`: {why}"));
		let name: String = spec
			.get::<Option<String>>("name")?
			.ok_or_else(|| fail(String::from("no name")))?;
		let render: Function = spec
			.get::<Option<Function>>("render")?
			.ok_or_else(|| fail(String::from("no render function")))?;
		let icon = spec
			.get::<Option<String>>("icon")?
			.map(|name| {
				stencil_surface::icons::named(name.trim())
					.map(|icon| icon.name().to_owned())
					.ok_or_else(|| fail(format!("unknown icon `{name}`")))
			})
			.transpose()?;
		let mut styles = Vec::new();
		for word in spec
			.get::<Option<Vec<String>>>("styles")?
			.unwrap_or_else(|| vec![String::from("text")])
		{
			let style = STYLES
				.into_iter()
				.find(|s| *s == word)
				.ok_or_else(|| fail(format!("unknown style `{word}` (text, bar, ring or graph)")))?;
			if !styles.contains(&style) {
				styles.push(style);
			}
		}
		if styles.is_empty() {
			return Err(fail(String::from("no styles")));
		}
		Ok(Spec {
			id: id.to_owned(),
			name,
			description: spec
				.get::<Option<String>>("description")?
				.unwrap_or_default(),
			icon,
			styles,
			render,
		})
	}

	/// A widget's `render` result (nil: nothing to show).
	///
	/// # Errors
	/// Neither a table nor nil, or a field of the wrong type.
	pub fn view(value: Value) -> mlua::Result<Option<WidgetView>> {
		let t = match value {
			Value::Nil => return Ok(None),
			Value::Table(t) => t,
			_ => return Err(mlua::Error::runtime("a widget's render returns a view table or nil")),
		};
		let string = |key: &str| field(&t, key, "a string", lua_string);
		let text = string("text")?
			.ok_or_else(|| mlua::Error::runtime("a widget view's `text` is a string"))?;
		let value = field(&t, "value", "a number", |v| lua_number(&v))?;
		let series = field(&t, "series", "a list of numbers", |v| {
			let Value::Table(list) = v else {
				return None;
			};
			list
				.sequence_values::<Value>()
				.map(|n| n.ok().as_ref().and_then(lua_number).map(unit))
				.collect::<Option<Vec<f32>>>()
		})?;
		let mut series = series.unwrap_or_default();
		series.drain(..series.len().saturating_sub(SERIES_MAX));
		Ok(Some(WidgetView {
			text,
			icon: string("icon")?,
			tone: string("tone")?,
			title: string("title")?,
			command: string("command")?,
			value: value.filter(|v| !v.is_nan()).map(unit),
			series,
		}))
	}

	/// Field `key` of view `t` (nil: `None`) as `read` takes it; a value
	/// `read` refuses fails, saying the field is `what`.
	fn field<T>(
		t: &Table,
		key: &str,
		what: &str,
		read: impl FnOnce(Value) -> Option<T>,
	) -> mlua::Result<Option<T>> {
		match t.get::<Value>(key)? {
			Value::Nil => Ok(None),
			value => read(value)
				.map(Some)
				.ok_or_else(|| mlua::Error::runtime(format!("a widget view's `{key}` is {what}"))),
		}
	}

	/// A Lua string's text (`None` for anything else).
	fn lua_string(value: Value) -> Option<String> {
		match value {
			Value::String(s) => s.to_str().ok().map(|s| s.to_owned()),
			_ => None,
		}
	}

	/// A Lua number's value (`None` for anything else).
	const fn lua_number(value: &Value) -> Option<f64> {
		match *value {
			Value::Integer(n) => Some(n as f64),
			Value::Number(n) => Some(n),
			_ => None,
		}
	}

	/// `n` clamped to 0–1; NaN reads as 0.
	const fn unit(n: f64) -> f32 {
		if n.is_nan() {
			0.0
		} else {
			n.clamp(0.0, 1.0) as f32
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn wire_shape() {
		let widgets = vec![
			HostWidget {
				plugin: "kata".into(),
				id: "held".into(),
				name: "Held runs".into(),
				styles: vec!["text".into()],
				view: Some(WidgetView { text: "2 held".into(), ..WidgetView::default() }),
				..HostWidget::default()
			},
			HostWidget {
				plugin:      "kata".into(),
				id:          "load".into(),
				name:        "Load".into(),
				description: "Worker load".into(),
				icon:        Some("gauge".into()),
				styles:      vec!["bar".into(), "text".into()],
				view:        None,
			},
		];
		let json = serde_json::to_string(&widgets).unwrap();
		assert_eq!(
			json,
			r#"[{"plugin":"kata","id":"held","name":"Held runs","styles":["text"],"view":{"text":"2 held"}},{"plugin":"kata","id":"load","name":"Load","description":"Worker load","icon":"gauge","styles":["bar","text"]}]"#
		);
		assert_eq!(serde_json::from_str::<Vec<HostWidget>>(&json).unwrap(), widgets);
	}
}
