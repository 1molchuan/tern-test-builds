//! The sheet asking about a secret in a paste before it reaches the draft
//! (role `omp.overlay.hook-select`, docked over the composer; ← omp's
//! secret-paste prompt). Its head tells what was found, never the secret:
//! its first and last characters around a run of noise, its kind and length.
//! Under it a field names the secret (blank: a name of the chat's own, for
//! this chat only; a name: kept beyond it) and one row says it is no secret.
//! Enter takes the row with the keys; Esc pastes it as it is.

use std::collections::BTreeSet;

use tern_sdk::{Key, Node, spans, ui};

use crate::{
	composer::{Composer, KeyResult},
	history::History,
	msg::Msg,
	overlay::{Action, Effect, Overlay, Step, moved, msg},
	secrets::{self, Refused},
};

/// The sheet's key.
pub const KEY: &str = "secret";

/// What the user chose for a pasted secret.
#[derive(Clone, PartialEq, Eq)]
pub enum Answer {
	/// It is no secret: it goes into the draft as it is.
	Plain,
	/// The draft gets `$name` in its place.
	Named {
		name: String,
		/// Kept beyond this chat.
		keep: bool,
	},
}

/// What the sheet is told of the secret it asks about.
pub struct Asked {
	/// The sheet's heading.
	pub title: String,
	/// What the secret is ("GitHub token").
	pub what:  String,
	pub value: String,
	/// The name it gets when the field is left blank.
	pub blank: String,
	/// The names that hold another secret, which taking one replaces.
	pub held:  BTreeSet<String>,
	/// Whether a named secret is kept beyond the chat.
	pub keeps: bool,
}

/// The sheet asking about one pasted secret.
pub struct Secret {
	asked:   Asked,
	name:    Composer,
	/// The keys are on "Not a secret", not on the field.
	plain:   bool,
	/// Enter was refused the name as it reads.
	refused: bool,
	/// A secret was pasted where the name goes, and kept out of it.
	pasted:  bool,
	/// The composer has the keys under it.
	lent:    bool,
}

/// What stands for the secret's middle: of no secret's own characters.
const NOISE: &str = "x7Kq2mZp9v";

impl Secret {
	pub fn new(asked: Asked) -> Self {
		Self {
			asked,
			name: Composer::new(History::default()),
			plain: false,
			refused: false,
			pasted: false,
			lent: false,
		}
	}

	/// The variable the field names, `None` while it is blank.
	fn named(&self) -> Option<Result<String, Refused>> {
		let typed = self.name.text.trim();
		(!typed.is_empty()).then(|| secrets::name(typed, &self.asked.value))
	}

	/// What Enter does with the field as it reads, or why it will not.
	fn detail(&self) -> String {
		use stencil_i18n::tr;
		if self.pasted {
			return Refused::Tells.text();
		}
		match self.named() {
			None if self.asked.keeps => {
				tr!("overlays_secret.this_chat_only_type_a_name_to_keep_it").into_owned()
			},
			None => tr!("overlays_secret.this_chat_only").into_owned(),
			Some(Err(why)) => why.text(),
			Some(Ok(name)) if self.asked.held.contains(&name) => {
				tr!("overlays_secret.replaces_the_kept", name = name.as_str())
			},
			Some(Ok(name)) if self.asked.keeps => {
				tr!("overlays_secret.keeps_as", name = name.as_str())
			},
			Some(Ok(name)) => tr!("overlays_secret.this_chat_only_as", name = name.as_str()),
		}
	}

	/// The confirm button's label.
	fn verb(&self) -> String {
		use stencil_i18n::tr;
		if self.plain {
			tr!("overlays_secret.paste_as_text")
		} else if self.name.text.trim().is_empty() {
			tr!("overlays_secret.protect")
		} else if self.asked.keeps {
			tr!("overlays_secret.keep")
		} else {
			tr!("overlays_secret.use_name")
		}
		.into_owned()
	}

	/// Enter: takes the row with the keys.
	fn confirm(&mut self) -> Step {
		if self.plain {
			return Step::Finish(Effect::Secret(Answer::Plain));
		}
		match self.named() {
			None => Step::Finish(Effect::Secret(Answer::Named {
				name: self.asked.blank.clone(),
				keep: false,
			})),
			Some(Ok(name)) => {
				Step::Finish(Effect::Secret(Answer::Named { name, keep: self.asked.keeps }))
			},
			Some(Err(_)) => {
				self.refused = true;
				Step::Stay
			},
		}
	}

	/// The secret's ends and how much stands for what is between them: a
	/// quarter of it at most at the head, an eighth at the tail.
	fn ends(&self) -> (String, String, usize) {
		let chars: Vec<char> = self
			.asked
			.value
			.split_whitespace()
			.collect::<Vec<_>>()
			.join(" ")
			.chars()
			.collect();
		let head = (chars.len() / 4).min(8);
		let tail = (chars.len() / 8).min(4);
		let between = (chars.len() - head - tail).clamp(1, NOISE.len());
		(chars[..head].iter().collect(), chars[chars.len() - tail..].iter().collect(), between)
	}
}

impl Overlay for Secret {
	fn key(&self) -> &str {
		KEY
	}

	fn docked(&self) -> bool {
		true
	}

	/// The draft misses the paste until it is answered.
	fn holds_draft(&self) -> bool {
		true
	}

	fn lent(&mut self, lent: bool) {
		self.lent = lent;
	}

	fn focus(&self, id: &str) -> Option<String> {
		Some(format!("{id}.field.name"))
	}

	fn node(&self, id: &str) -> Node<Msg> {
		use stencil_i18n::tr;
		let (head, tail, between) = self.ends();
		let facts = tr!(
			"overlays_secret.kind_and_length",
			kind = self.asked.what.as_str(),
			count = self.asked.value.chars().count()
		);
		let line = ui::row()
			.align("center")
			.gap("md")
			.key("line")
			.role("omp.secret-paste.line")
			.child(
				ui::text(self.asked.title.as_str())
					.key("title")
					.role("omp.hook-select.title"),
			)
			.child(
				ui::row()
					.align("center")
					.key("value")
					.role("omp.secret-paste.value")
					.child(ui::text(ui::span(head).style("mono")).key("head"))
					.child(
						ui::text(ui::span(&NOISE[..between]).style("mono"))
							.key("censor")
							.role("omp.secret-paste.censor"),
					)
					.child(ui::text(ui::span(tail).style("mono")).key("tail")),
			)
			.child(
				ui::text(ui::span(facts).style("muted"))
					.key("facts")
					.role("omp.secret-paste.facts"),
			);
		let wrong = self.pasted || (self.refused && matches!(self.named(), Some(Err(_))));
		let field = ui::row()
			.align("center")
			.key("field")
			.role("omp.hook-select.field")
			.child(ui::icon("lock").key("icon"))
			.child(
				ui::input()
					.key("name")
					.text(self.name.text.as_str())
					.cursor(self.name.cursor)
					.placeholder(self.asked.blank.as_str())
					.on_edit(|e| msg(KEY, Action::Edit(e.clone())))
					.on_undo(msg(KEY, Action::Undo)),
			)
			.child(
				ui::text(ui::span(self.detail()).style(if wrong { "error" } else { "muted" }))
					.key("detail")
					.role("omp.hook-select.field-detail")
					.truncate("end")
					.lines(1_u32),
			);
		// The row Enter takes wears the plate; a refused name says so.
		let field = match (wrong, self.plain) {
			(true, _) => field.tone("error"),
			(false, false) => field.tone("accent"),
			(false, true) => field,
		};
		let mut list = ui::list()
			.key("list")
			.role("omp.hook-select.options")
			.on_select(|_| msg(KEY, Action::Select("plain".to_owned())))
			.on_activate(|_| msg(KEY, Action::Activate("plain".to_owned())))
			.child(
				ui::item(spans![tr!("overlays_secret.not_a_secret").into_owned()])
					.key("plain")
					.icon("eye")
					.detail(
						ui::span(tr!("overlays_secret.paste_it_as_text_the_model_reads").into_owned())
							.style("muted"),
					),
			);
		if self.plain {
			list = list.selected(format!("{id}.list.plain"));
		}
		let verb = self.verb();
		let actions = ui::row()
			.align("center")
			.gap("sm")
			.key("actions")
			.role("omp.actions")
			.child(
				ui::text(
					ui::span(tr!("overlays_secret.esc_pastes_it_as_text").into_owned()).style("muted"),
				)
				.key("help")
				.hidden(self.lent)
				.truncate("end")
				.lines(1_u32),
			)
			.child(ui::spacer().grow(1.0).key("fill"))
			.child(
				ui::row()
					.align("center")
					.gap("xs")
					.key("confirm")
					.role("omp.btn")
					.tone("accent")
					.title(format!("{verb}  enter"))
					.on_click(msg(KEY, Action::Act("confirm".to_owned())))
					.child(ui::text(verb.as_str()).key("label"))
					.child(ui::kbd(["enter"]).key("keys")),
			);
		ui::col()
			.key(KEY)
			.role("omp.overlay.hook-select")
			.child(
				ui::col()
					.gap("xs")
					.key("head")
					.role("omp.hook-select.head")
					.child(line),
			)
			.child(field)
			.child(list)
			.child(actions)
			.into()
	}

	fn key_press(&mut self, key: &Key) -> Step {
		if key.is("escape") {
			return Step::Finish(Effect::Secret(Answer::Plain));
		}
		if let Some(row) = moved(key, usize::from(self.plain), 2) {
			self.plain = row == 1;
			return Step::Stay;
		}
		if key.is("enter") {
			return self.confirm();
		}
		if self.plain {
			return Step::Stay;
		}
		(self.refused, self.pasted) = (false, false);
		match self.name.key(key) {
			KeyResult::Submit => self.confirm(),
			KeyResult::Handled | KeyResult::Ignored => Step::Stay,
		}
	}

	fn action(&mut self, action: Action) -> Step {
		match action {
			Action::Edit(edit) => {
				self.name.edit(&edit);
				(self.plain, self.refused, self.pasted) = (false, false, false);
			},
			Action::Undo => self.name.undo(),
			Action::Focus(_) => self.plain = false,
			Action::Select(_) => self.plain = true,
			Action::Activate(_) => return Step::Finish(Effect::Secret(Answer::Plain)),
			Action::Act(act) if act == "confirm" => return self.confirm(),
			_ => {},
		}
		Step::Stay
	}

	/// A paste while it asks is the name: never the draft's, which this
	/// secret is on its way to. A secret pasted for a name is not drawn.
	fn paste(&mut self, text: &str) -> bool {
		let text = text.trim();
		self.pasted = text.contains(&self.asked.value) || !secrets::detect::find(text).is_empty();
		if !self.pasted {
			let at = self.name.cursor;
			self.name.splice(at, at, text);
		}
		(self.plain, self.refused) = (false, false);
		true
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::view::tools::testkit;

	const VALUE: &str = "ghp_a1B2a1B2a1B2a1B2a1B2a1B2a1B2a1B2a1B2";

	fn sheet(keeps: bool) -> Secret {
		Secret::new(Asked {
			title: "Secret detected".to_owned(),
			what: "GitHub token".to_owned(),
			value: VALUE.to_owned(),
			blank: "GITHUB_TOKEN".to_owned(),
			held: BTreeSet::from(["OLD_TOKEN".to_owned()]),
			keeps,
		})
	}

	fn typed(sheet: &mut Secret, text: &str) {
		for c in text.chars() {
			let name = if c == ' ' {
				"space".to_owned()
			} else {
				c.to_string()
			};
			let step = sheet.key_press(&Key { name, text: Some(c.to_string()), ..Key::default() });
			assert!(matches!(step, Step::Stay));
		}
	}

	fn enter(sheet: &mut Secret) -> Option<Answer> {
		match sheet.key_press(&Key { name: "enter".into(), ..Key::default() }) {
			Step::Finish(Effect::Secret(answer)) => Some(answer),
			_ => None,
		}
	}

	fn drawn(sheet: &Secret) -> String {
		format!("{:?}", sheet.node("dock.composer.dialog.secret"))
	}

	#[test]
	fn the_sheet_never_draws_the_secret_and_a_blank_name_is_for_this_chat() {
		let mut sheet = sheet(true);
		let node = drawn(&sheet);
		assert!(!node.contains(VALUE) && !node.contains("a1B2a1B2a1B2a1B2"), "{node}");
		assert!(node.contains("ghp_a1B2") && node.contains("GitHub token"), "its ends and its kind");
		let node = sheet.node("d");
		let field = testkit::all(&node, "input");
		assert_eq!(field[0].props()["placeholder"], "GITHUB_TOKEN");
		let answer = enter(&mut sheet);
		assert!(answer == Some(Answer::Named { name: "GITHUB_TOKEN".to_owned(), keep: false }));
	}

	#[test]
	fn a_typed_name_is_kept_as_a_variable_and_one_that_cannot_be_is_refused_in_place() {
		let mut sheet = sheet(true);
		typed(&mut sheet, "deploy token");
		assert!(drawn(&sheet).contains("DEPLOY_TOKEN"), "what Enter keeps it as");
		let answer = enter(&mut sheet);
		assert!(answer == Some(Answer::Named { name: "DEPLOY_TOKEN".to_owned(), keep: true }));

		let mut sheet = self::sheet(true);
		typed(&mut sheet, "path");
		assert!(enter(&mut sheet).is_none(), "the shell's own variable");
		assert!(drawn(&sheet).contains("\"error\""));
		// The secret pasted where its name goes is no name.
		let mut sheet = self::sheet(true);
		assert!(sheet.paste(VALUE));
		let node = drawn(&sheet);
		assert!(!node.contains("a1B2a1B2a1B2") && node.contains("\"error\""), "{node}");
		typed(&mut sheet, "x");
		assert!(!drawn(&sheet).contains("\"error\""), "said until the name is typed");

		// Without a vault a name is this chat's.
		let mut sheet = self::sheet(false);
		typed(&mut sheet, "old_token");
		let answer = enter(&mut sheet);
		assert!(answer == Some(Answer::Named { name: "OLD_TOKEN".to_owned(), keep: false }));
	}

	#[test]
	fn the_row_under_the_field_and_esc_paste_it_as_it_is() {
		let mut sheet = sheet(true);
		typed(&mut sheet, "name");
		let down = sheet.key_press(&Key { name: "down".into(), ..Key::default() });
		assert!(matches!(down, Step::Stay));
		assert!(enter(&mut sheet) == Some(Answer::Plain));
		let mut sheet = self::sheet(true);
		let esc = sheet.key_press(&Key { name: "escape".into(), ..Key::default() });
		assert!(matches!(esc, Step::Finish(Effect::Secret(Answer::Plain))));
	}
}
