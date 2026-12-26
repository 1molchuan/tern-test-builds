//! Misspelled words in a prompt composer whose program does not mark them.
//!
//! omp finds its composer's typos itself and sends them as `typo`
//! decorations, a setting of its own. Any other program's prompt composer
//! has its text checked by the window's spell checker, as Tern's text fields
//! are ([`Document::check_text`]), and the words draw and offer their
//! guesses as `typo` decorations do.
//!
//! As omp does, it marks prose only ([`prose`]), never the word at the
//! caret, and until the next check lands the marks follow the edits
//! ([`follow`]).

use std::{borrow::Cow, cell::RefCell, ops::Range, rc::Weak};

use stencil_term::Node;
use stencil_ui::{Document, NodeId, Spelled};

use super::{Decor, Ed, Look, Preview, byte_to_utf16, utf16_to_byte};
use crate::{props::Props, view::State};

/// The longest text checked (bytes): past it a draft is a pasted document.
pub const MAX: usize = 20_000;

/// Whether the window checks `field`, a prompt composer's editor of program
/// `app`: not omp's, nor one nobody can edit.
pub fn checks(app: Option<&str>, field: &Node) -> bool {
	app.is_some_and(|app| app != "omp") && !Props(field.props()).flag("readonly")
}

/// The editor a check's words are for (its element's state).
struct Owner {
	state: Weak<RefCell<State>>,
	id:    String,
}

/// Has editor `id`, drawn by `el`, draw the words each check of its text
/// finds.
pub fn receive(ui: &mut Document, state: Weak<RefCell<State>>, el: NodeId, id: &str) {
	ui.set_state(el, Owner { state, id: id.to_owned() });
	ui.receive_action::<Spelled>(el, |ui, el, spelled| {
		let Some((state, id)) = ui
			.state::<Owner>(el)
			.and_then(|o| Some((o.state.upgrade()?, o.id.clone())))
		else {
			return true;
		};
		let mut st = state.borrow_mut();
		let Some(m) = st.nodes.get_mut(&id).filter(|m| m.el == el) else {
			return true;
		};
		let ed = m.state::<Ed>();
		let Some(d) = &ed.drawn else {
			return true;
		};
		// What the program draws as one thing (a file, a pasted text) is no
		// prose.
		let chips: Vec<Range<usize>> = ed
			.decor
			.iter()
			.filter(|x| x.atom == Some(true) || x.rich_atom.is_some() || x.plain.is_some())
			.map(|x| utf16_to_byte(&d.text, x.from)..utf16_to_byte(&d.text, x.to))
			.collect();
		let words = spelled
			.ranges
			.iter()
			.filter(|w| !chips.iter().any(|c| c.start < w.end && w.start < c.end))
			.cloned()
			.collect();
		let typos = prose(&d.text, words);
		if ed.typos != typos {
			ed.typos = typos;
			ed.reselect(ui, el);
			st.dirty = true;
		}
		true
	});
}

impl Ed {
	/// The decorations to draw over `text` with the caret at `cursor`
	/// (UTF-16): the program's, and the misspelled words but the one the
	/// caret is at, which is still being typed.
	pub(super) fn marks(&self, text: &str, cursor: usize) -> Cow<'_, [Decor]> {
		if self.typos.is_empty() {
			return Cow::Borrowed(&self.decor);
		}
		let caret = self.focused.then(|| utf16_to_byte(text, cursor));
		let typos = self
			.typos
			.iter()
			.filter(|r| caret.is_none_or(|at| at < r.start || r.end < at))
			.map(|r| Decor {
				from: byte_to_utf16(text, r.start),
				to: byte_to_utf16(text, r.end),
				s: "typo".to_owned(),
				..Decor::default()
			});
		self.decor.iter().cloned().chain(typos).collect()
	}
}

/// Whether `c` belongs to a word.
fn in_word(c: char) -> bool {
	c.is_alphanumeric() || matches!(c, '\'' | '\u{2019}')
}

/// Moves `words` of text `old` with the edit that made it `new`; the words
/// it touched go.
pub fn follow(words: &mut Vec<Range<usize>>, old: &str, new: &str) {
	if words.is_empty() {
		return;
	}
	let head: usize = old
		.chars()
		.zip(new.chars())
		.take_while(|(a, b)| a == b)
		.map(|(c, _)| c.len_utf8())
		.sum();
	let tail: usize = old[head..]
		.chars()
		.rev()
		.zip(new[head..].chars().rev())
		.take_while(|(a, b)| a == b)
		.map(|(c, _)| c.len_utf8())
		.sum();
	let end = old.len() - tail;
	words.retain_mut(|w| {
		if w.start >= end {
			*w = w.start - end + new.len() - tail..w.end - end + new.len() - tail;
		} else if w.end > head {
			return false;
		}
		// Letters typed against it made it another word.
		!new[..w.start].ends_with(in_word) && !new[w.end..].starts_with(in_word)
	});
}

/// Those of `words` that read as prose in `text`: not in code, math, a
/// command's line, a path, a URL, a mention (`@file`, `#name`), a flag or an
/// identifier.
pub fn prose(text: &str, mut words: Vec<Range<usize>>) -> Vec<Range<usize>> {
	words.retain(|w| plain(text, w));
	if words.is_empty() {
		return words;
	}
	let preview = Preview::parse(text);
	let mut code: Vec<Range<usize>> = preview
		.looks(text.len(), None)
		.into_iter()
		.filter(|&(_, look)| {
			[Look::CODE, Look::PRE, Look::FENCE]
				.into_iter()
				.any(|code| look.contains(code))
		})
		.map(|(bytes, _)| bytes)
		.collect();
	code.extend(preview.math(None).into_iter().map(|m| m.range));
	words.retain(|w| !code.iter().any(|c| c.start < w.end && w.start < c.end));
	words
}

/// Whether the word at `word` reads as prose by what is written around it.
fn plain(text: &str, word: &Range<usize>) -> bool {
	let line = text[..word.start].rfind('\n').map_or(0, |i| i + 1);
	if text[line..]
		.trim_start_matches([' ', '\t'])
		.starts_with('/')
	{
		return false;
	}
	let start = text[..word.start]
		.char_indices()
		.rev()
		.find(|(_, c)| c.is_whitespace())
		.map_or(0, |(i, c)| i + c.len_utf8());
	let end = text[word.end..]
		.find(char::is_whitespace)
		.map_or(text.len(), |i| word.end + i);
	let token = text[start..end]
		.trim_start_matches(['(', '"', '\'', '“', '‘', '*', '_'])
		.trim_end_matches(|c: char| ".,;:!?)\"'”’*_…".contains(c));
	if token.starts_with('-') || token.contains(|c: char| "\\/@#_=:{}[]<>~$".contains(c)) {
		return false;
	}
	let mut last = None;
	for c in token.chars() {
		let camel = c.is_uppercase() && last.is_some_and(char::is_lowercase);
		// A file's or a host's name.
		let dotted = last == Some('.') && c.is_alphanumeric();
		if camel || dotted || c.is_numeric() {
			return false;
		}
		last = Some(c);
	}
	true
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The words of `text` spelled `teh` or `Teh` that read as prose.
	fn marked(text: &str) -> usize {
		let words = text
			.match_indices("teh")
			.map(|(at, word)| at..at + word.len())
			.collect();
		prose(text, words).len()
	}

	#[test]
	fn code_paths_links_mentions_and_commands_are_not_prose() {
		for text in
			["fix teh bug", "(teh) bug", "teh: a bug", "**teh** bug", "修复 teh 错误", "say \"teh\"."]
		{
			assert_eq!(marked(text), 1, "{text}");
		}
		for text in [
			"run `teh cmd` now",
			"```\nteh\n```",
			"see src/teh/a",
			"see teh.rs",
			"https://teh.dev",
			"@teh",
			"/teh",
			"/plan teh thing",
			"#teh",
			"--teh",
			"teh_name",
			"tehName",
			"teh2",
		] {
			assert_eq!(marked(text), 0, "{text}");
		}
		assert_eq!(marked("`teh` teh\n/x teh\nteh"), 2);
	}

	#[test]
	#[expect(clippy::single_range_in_vec_init, reason = "one marked word is one range")]
	fn marks_follow_edits_around_them_and_go_with_edits_in_them() {
		let moved = |old: &str, new: &str| {
			let at = old.find("teh").expect("the word");
			let mut words = vec![at..at + 3];
			follow(&mut words, old, new);
			words
		};
		assert_eq!(moved("fix teh bug", "please fix teh bug"), [11..14]);
		assert_eq!(moved("fix teh bug", "fix teh big bug"), [4..7]);
		assert_eq!(moved("teh", "teh "), [0..3]);
		assert_eq!(moved("é teh", "éé teh"), [5..8]);
		assert!(moved("fix teh bug", "fix the bug").is_empty());
		assert!(moved("fix teh", "fix tehn").is_empty(), "another word now");
		assert!(moved("fix teh", "").is_empty());
	}
}
