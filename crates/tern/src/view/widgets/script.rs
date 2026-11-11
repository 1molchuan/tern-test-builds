//! World commands for the widget bar (see `world`): place widgets, open
//! and close the editor, and lay out fixed data for the meters, usage and
//! clock so scenarios shoot the same pixels every run.

use stencil_harness::{CommandError, Settle};
use stencil_window::grammar::{Grammar, OnOff};

use super::{Tern, done, edit, editing};
use crate::widgets::{Look, Placed, Style};

/// Settle after a command (ms): the gallery's rise and the bar's FLIP.
const SETTLED_MS: f64 = 450.0;

/// A widget bar world command.
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
pub enum Script {
	/// Places the widgets the status line showed: directory, branch, last
	/// command, then (at the far end) scrollback, grid size and plugin
	/// segments.
	#[op("widgets classic")]
	Classic,
	/// Places these widgets, in order (`ID` or `ID@STYLE`: `cpu@ring`,
	/// `usage:anthropic`, `hello/greeting@bar`); none empties the bar.
	#[op("widgets set {ids...}")]
	Set(String),
	/// Opens or closes the editor (bare: opens it).
	#[op("widgets edit [{on}]")]
	Edit(Option<OnOff>),
	/// Stops the meters', usage and clock feeds and lays out fixed data.
	#[op("widgets fixture")]
	Fixture,
	/// Sets how the bar sets its widgets apart.
	#[op("widgets look {look}")]
	Look(Look),
	/// Pins the card of the bar's first widget `ID` (`cpu`,
	/// `usage:anthropic`), as a click on it does, settling once what it
	/// reads in the background arrived; bare: hides the card.
	#[op("widgets card [{id}]")]
	Card(Option<String>),
}

impl Script {
	/// Runs it.
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		match self {
			Self::Classic => app.session.set_widgets(crate::widgets::classic()),
			Self::Set(ids) => {
				let list = parse(ids).map_err(CommandError::Failed)?;
				app.session.set_widgets(list);
			},
			Self::Edit(on) => {
				if on.is_none_or(|on| on.on()) {
					edit(app);
				} else {
					done(app);
				}
			},
			Self::Fixture => {
				app.widgets.feeds.fixture(stencil_ui::clock::now());
			},
			Self::Look(look) => app.session.set_widget_look(*look),
			Self::Card(None) => super::cards::close(app),
			Self::Card(Some(id)) => {
				if !super::cards::open(app, id) {
					return Err(CommandError::Failed(format!(
						"widgets card: the bar shows no widget {id:?} with a card"
					)));
				}
				app.render();
				return Ok(Settle::Until { done: |app| !super::cards::busy(app), then: SETTLED_MS });
			},
		}
		app.render();
		Ok(Settle::After(SETTLED_MS))
	}
}

/// The widgets `ids` names (`ID` or `ID@STYLE`, by spaces).
fn parse(ids: &str) -> Result<Vec<Placed>, String> {
	ids.split_whitespace()
		.map(|word| {
			let (id, style) = match word.split_once('@') {
				Some((id, style)) => {
					let style: Style =
						serde_json::from_value(serde_json::Value::from(style)).map_err(|_| {
							format!("widgets: unknown style {style:?} (text, bar, ring, graph)")
						})?;
					(id, Some(style))
				},
				None => (word, None),
			};
			if crate::widgets::Kind::of(id).is_none() {
				return Err(format!("widgets: unknown widget {id:?}"));
			}
			Ok(Placed { id: id.to_owned(), style })
		})
		.collect()
}

/// The bar as `state` reports it: its widgets (`ID` or `ID@STYLE`), whether
/// it shows, whether the editor is open, and the widget whose card shows.
pub fn state(app: &Tern) -> serde_json::Value {
	let ids: Vec<String> = app
		.session
		.settings
		.widgets
		.iter()
		.map(|w| match w.style {
			Some(style) => format!("{}@{}", w.id, style.word()),
			None => w.id.clone(),
		})
		.collect();
	let html = app.ui.root();
	serde_json::json!({
		"ids": ids,
		"shown": app.ui.has_class(html, "tn-widgets"),
		"editing": editing(app),
		"card": super::cards::shown(app),
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn ids_carry_their_style_after_an_at() {
		assert_eq!(parse("cpu@ring usage:anthropic").expect("parse"), [
			Placed { id: String::from("cpu"), style: Some(Style::Ring) },
			Placed::new("usage:anthropic"),
		]);
		assert!(parse("").expect("none").is_empty());
		assert!(parse("cpu@sideways").is_err());
		assert!(parse("bogus").is_err());
	}
}
