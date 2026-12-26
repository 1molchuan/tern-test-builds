//! A paste that holds secrets, held back until the user said what each is:
//! one sheet a secret (`overlays::secret`), the first paste first. It then
//! goes where it was pasted with `$NAME` for every secret given a name, which
//! the agent's shells have from that moment (`crate::secrets`). The model is
//! told how to use a name ahead of the first prompt that uses it.

use std::collections::BTreeSet;

use stencil_acp::acp;

use super::App;
use crate::{
	model::{Entry, Tone},
	overlays::secret::{self, Answer, Asked, Secret},
	secrets::detect::{self, Found},
};

/// Where a paste goes once its secrets are answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum To {
	/// The prompt being written.
	Draft,
	/// The message to the subagent on screen.
	Aside,
}

/// A paste held back.
pub(super) struct Held {
	text:  String,
	found: Vec<Found>,
	/// What each secret answered so far goes in as: its name, or as it is.
	names: Vec<Option<String>>,
	to:    To,
}

impl Held {
	fn value(&self, at: usize) -> &str {
		&self.text[self.found[at].range.clone()]
	}

	/// The paste with `$NAME` for each secret that was given one.
	fn named(&self) -> String {
		let mut text = String::with_capacity(self.text.len());
		let mut from = 0;
		for (hit, name) in self.found.iter().zip(&self.names) {
			let Some(name) = name else {
				continue;
			};
			text.push_str(&self.text[from..hit.range.start]);
			text.push('$');
			text.push_str(name);
			from = hit.range.end;
		}
		text.push_str(&self.text[from..]);
		text
	}
}

impl App {
	/// Holds pasted `text` back when it has a secret in it, to ask about;
	/// false when it has none, or its agent's shells could not be given one.
	pub(super) fn guard_paste(&mut self, text: &str, to: To) -> bool {
		if !self.secrets.guards() {
			return false;
		}
		let found = detect::find(text);
		if found.is_empty() {
			return false;
		}
		// A sheet that went without an answer (its session closed under it)
		// left its paste behind: nothing waits on it.
		if !self.overlays.contains(secret::KEY) {
			self.held.clear();
		}
		self
			.held
			.push_back(Held { text: text.to_owned(), found, names: Vec::new(), to });
		if self.held.len() == 1 {
			self.ask_secret();
		}
		true
	}

	/// Asks about the next secret of the paste held first, past those whose
	/// answer is known; a paste answered whole goes where it was pasted.
	fn ask_secret(&mut self) {
		while let Some(mut held) = self.held.pop_front() {
			let mut reused = BTreeSet::new();
			let asks = loop {
				let at = held.names.len();
				if at == held.found.len() {
					break false;
				}
				// The same secret again in one paste was answered already.
				let again = (0..at).find(|&earlier| held.value(earlier) == held.value(at));
				if let Some(earlier) = again {
					let name = held.names[earlier].clone();
					held.names.push(name);
					continue;
				}
				let what = held.found[at].kind.label();
				let Some(name) = self.secrets.known(held.value(at), &what) else {
					break true;
				};
				reused.insert(format!("${name}"));
				held.names.push(Some(name));
			};
			if !reused.is_empty() {
				let names = reused.into_iter().collect::<Vec<_>>().join(", ");
				self.hint(stencil_i18n::tr!("app_guard.a_secret_you_gave_before", names = names));
			}
			if asks {
				let at = held.names.len();
				let value = held.value(at).to_owned();
				// Counted by what is asked: one secret pasted twice is one.
				let all: BTreeSet<&str> = (0..held.found.len()).map(|i| held.value(i)).collect();
				let before: BTreeSet<&str> = (0..at).map(|i| held.value(i)).collect();
				let title = if all.len() > 1 {
					stencil_i18n::tr!(
						"app_guard.secret_detected_of",
						nth = before.len() + 1,
						count = all.len()
					)
				} else {
					stencil_i18n::tr!("app_guard.secret_detected").into_owned()
				};
				let kind = held.found[at].kind;
				let sheet = Secret::new(Asked {
					title,
					what: kind.label(),
					blank: self.secrets.unnamed(kind.usual_name()),
					held: self.secrets.held(&value),
					keeps: self.secrets.keeps(),
					value,
				});
				self.held.push_front(held);
				self.overlays.open(sheet);
				return;
			}
			self.land(&held);
		}
	}

	/// The user's answer for the secret asked about.
	pub(super) fn secret_answered(&mut self, answer: Answer) {
		let Some(held) = self.held.front_mut() else {
			return;
		};
		let at = held.names.len();
		let name = match answer {
			Answer::Plain => None,
			Answer::Named { name, keep } => {
				let (value, what) = (held.value(at).to_owned(), held.found[at].kind.label());
				match self.secrets.give(&name, &value, &what, keep) {
					Ok(()) if keep => {
						self.hint(stencil_i18n::tr!("app_guard.kept_as", name = name.as_str()));
					},
					Ok(()) => {
						self.hint(stencil_i18n::tr!(
							"app_guard.protected_as_for_this_chat",
							name = name.as_str()
						));
					},
					Err(why) => {
						self.transcript.notice(
							Tone::Warning,
							stencil_i18n::tr!("app_guard.could_not_keep", name = name.as_str(), why = why),
						);
					},
				}
				Some(name)
			},
		};
		if let Some(held) = self.held.front_mut() {
			held.names.push(name);
		}
		self.ask_secret();
	}

	/// Puts an answered paste where it was pasted.
	fn land(&mut self, held: &Held) {
		let text = held.named();
		// The subagent it was for may be gone by now: the draft keeps it.
		if held.to == To::Aside
			&& let Some(aside) = self.aside()
		{
			let at = aside.cursor;
			aside.splice(at, at, &text);
		} else {
			let at = self.draft.composer.cursor;
			self.draft.composer.paste(at, at, &text);
		}
		self.screen.dirty = true;
	}

	/// What the model is to know of the secrets `text` names before it reads
	/// it, for the agent alone: on a session's first prompt from here, of
	/// those the conversation named before too (one opened again has them
	/// back, and a new one's model was told of none).
	pub(super) fn brief_secrets(&mut self, text: &str) -> Option<acp::ContentBlock> {
		let earlier: Vec<&str> = if self.briefed == self.session.id {
			Vec::new()
		} else {
			self.briefed.clone_from(&self.session.id);
			self.secrets.untold();
			let said = self.transcript.items().iter();
			said
				.filter_map(|item| match &item.entry {
					Entry::User(user) => Some(user.text.as_str()),
					_ => None,
				})
				.collect()
		};
		let brief = self
			.secrets
			.brief(earlier.into_iter().chain(std::iter::once(text)))?;
		Some(acp::ContentBlock::Text(
			acp::TextContent::new(brief)
				.annotations(acp::Annotations::new().audience(vec![acp::Role::Assistant])),
		))
	}

	/// `/secrets`: tells the names kept; `/secrets forget NAME` forgets one.
	pub(super) fn secrets_command(&mut self, arg: &str) {
		let mut words = arg.split_whitespace();
		match (words.next(), words.next()) {
			(None, _) => {
				let names = self.secrets.kept_names();
				let text = if names.is_empty() {
					stencil_i18n::tr!("app_guard.no_secret_is_kept").into_owned()
				} else {
					let names: Vec<String> = names.iter().map(|name| format!("${name}")).collect();
					stencil_i18n::tr!("app_guard.kept_secrets", names = names.join(", "))
				};
				self.transcript.notice(Tone::Info, text);
			},
			(Some("forget"), Some(name)) => {
				let name = name.trim_start_matches('$');
				if !self.secrets.kept_names().iter().any(|kept| kept == name) {
					return self.hint(stencil_i18n::tr!("app_guard.no_secret_named", name = name));
				}
				match self.secrets.forget(name) {
					Ok(()) => self.hint(stencil_i18n::tr!("app_guard.forgot", name = name)),
					Err(why) => {
						self.transcript.notice(
							Tone::Warning,
							stencil_i18n::tr!("app_guard.could_not_forget", name = name, why = why),
						);
					},
				}
			},
			_ => self.hint(stencil_i18n::tr!("app_guard.secrets_usage").into_owned()),
		}
	}
}
