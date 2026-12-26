//! The prompts sent before (Ctrl+R), as omp's history lists them: each with
//! its folder and how long ago it was sent, found by either too.

use jiff::Timestamp;
use serde_json::{Value, json};

use super::{Pick, Picker, Row, ago, day, sessions::home_relative, stamp};
use crate::history::Sent;

impl Picker {
	/// The prompts sent before (`history`, oldest first), newest first and
	/// each once; picking one puts it in the composer.
	pub fn prompts(history: &[Sent], now: Timestamp) -> Self {
		let mut picker = Self::new(
			"prompts",
			stencil_i18n::tr!("overlays_picker.title_prompts").into_owned(),
			"history",
			"overlays_picker.noun_prompts",
		);
		picker.size = "md";
		picker.verb = "overlays_picker.verb_edit";
		picker.columns = vec![json!({"format": "time", "id": "when"})];
		let home = stencil_os::user::home();
		let mut seen = stencil_hash::HashSet::default();
		picker.rows = history
			.iter()
			.rev()
			.filter(|sent| seen.insert(sent.text.as_str()))
			.enumerate()
			.map(|(i, sent)| {
				let label = sent.text.split_whitespace().collect::<Vec<_>>().join(" ");
				let mut row = Row::new(i.to_string(), label, Pick::Prompt(sent.text.clone())).detail(
					sent
						.cwd
						.as_deref()
						.map(|cwd| home_relative(cwd, home.as_deref())),
				);
				if let Some(at) = sent.at.and_then(|at| Timestamp::from_second(at).ok()) {
					let stamp = stamp(at);
					row.facts.insert("when".into(), Value::String(ago(at, now)));
					row.search = format!("{} {stamp}", day(at, now));
					row.title = Some(stamp);
				}
				row
			})
			.collect();
		picker.selected = picker.rows.first().map(|r| r.id.clone());
		picker
	}
}
