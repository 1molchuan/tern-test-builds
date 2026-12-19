//! A prompt picker whose selection rewinds the current transcript.

use jiff::{Timestamp, tz::TimeZone};

use super::{Pick, Picker, Row};
use crate::{model::Entry, transcript::Transcript};

impl Picker {
	/// Lists prompts newest first, limiting agents without cut support to the
	/// first prompt.
	pub fn rewind(transcript: &Transcript, can_cut: bool) -> Option<Self> {
		let first = transcript.first_prompt()?;
		let items = transcript.items();
		let last = if can_cut { items.len() } else { first + 1 };
		let zone = TimeZone::system();
		let mut picker = Self::new(
			"rewind",
			stencil_i18n::tr!("overlays_picker.title_rewind").into_owned(),
			"history",
			"overlays_picker.noun_prompts",
		);
		picker.verb = "overlays_picker.verb_edit";
		picker.rows = items[..last]
			.iter()
			.enumerate()
			.rev()
			.filter_map(|(entry, item)| {
				let Entry::User(user) = &item.entry else {
					return None;
				};
				let detail = i64::try_from(user.at)
					.ok()
					.filter(|&at| at > 0)
					.and_then(|at| Timestamp::from_millisecond(at).ok())
					.map(|at| at.to_zoned(zone.clone()).strftime("%I:%M %p").to_string());
				Some(Row {
					id: entry.to_string(),
					label: user.text.lines().next().unwrap_or_default().to_owned(),
					detail,
					group: None,
					facts: Default::default(),
					title: None,
					pick: Pick::Rewind(entry),
				})
			})
			.collect();
		picker.selected = picker.rows.first().map(|row| row.id.clone());
		Some(picker)
	}
}

#[cfg(test)]
mod tests {
	use tern_sdk::Key;

	use super::*;
	use crate::{
		model::{Tone, User},
		overlay::{Effect, Overlay, Step},
	};

	/// Navigation reaches every eligible entry and cannot reach an unsupported
	/// cut.
	#[test]
	fn enter_rewinds_only_to_eligible_prompts() {
		let mut chat = Transcript::new();
		chat.notice(Tone::Info, "connected");
		let first = chat.push(Entry::User(User::new("same".into(), 0, 1000)));
		chat.notice(Tone::Info, "done");
		let last = chat.push(Entry::User(User::new("same".into(), 0, 2000)));
		for (can_cut, expected, count) in [(true, last, 2), (false, first, 1)] {
			let mut picker = Picker::rewind(&chat, can_cut).unwrap();
			assert_eq!(picker.rows.len(), count);
			assert!(
				matches!(picker.key_press(&Key::named("enter")), Step::Finish(Effect::Rewind(i)) if i == expected)
			);
			picker.key_press(&Key::named("down"));
			assert!(
				matches!(picker.key_press(&Key::named("enter")), Step::Finish(Effect::Rewind(i)) if i == first)
			);
		}
	}
}
