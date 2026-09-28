//! Spell checking of text fields, the way Chromium (and so Electron) shows
//! it: misspelled words of editable text get a red dotted underline, and a
//! context menu offers replacements.
//!
//! The document does not check anything itself. A driver installs a
//! [`SpellChecker`] ([`Document::set_spell_checker`]), drains the
//! [`SpellRequest`]s edits and focus changes queue
//! ([`Document::take_spell_requests`]), checks them wherever it likes (a
//! worker thread, or synchronously with [`Document::check_spelling_now`])
//! and hands the misspelled ranges back ([`Document::apply_spelling`]).
//! Every request carries the field's text generation, which every value
//! change bumps; results for an older generation are dropped, so a slow
//! check never marks text that has changed since.
//!
//! Which fields are checked follows the HTML `spellcheck` attribute
//! ([`Document::spellchecks`]): `<textarea>` and text `<input>`s are checked
//! by default (Chromium's default for editable text), `spellcheck="false"`
//! (or `spellcheck={false}`) on the field or an ancestor turns it off,
//! `spellcheck="true"` turns it back on for a subtree, and `password`,
//! `email`, `url` and `number` inputs as well as `readonly` and `disabled`
//! fields are never checked. A field is first checked when it gains focus;
//! from then on every value change re-checks it.
//!
//! Between checks the known ranges follow edits: an edit before a
//! misspelling shifts it, an edit inside (or touching) it drops it. Like
//! Chromium, the word being typed is not marked while the caret is still in
//! it; the mark appears once the caret leaves the word.
//!
//! Paint draws the marks as a row of dots under the word, below the
//! baseline and without affecting layout, in the color of the inherited
//! `--spelling-error-color` custom property (default red).

use std::{ops::Range, sync::Arc};

use super::field;
use crate::{AttrValue, Document, NodeId, Tag};

/// Input types whose values are not prose (never spell-checked).
const UNCHECKED_TYPES: [&str; 4] = ["password", "email", "url", "number"];

/// A spelling service the driver provides (the platform's, or a
/// deterministic one headless).
///
/// Blocking and thread-safe, so drivers may call it from worker threads.
/// Ranges are UTF-8 byte ranges into the text passed, on character
/// boundaries.
pub trait SpellChecker: Send + Sync {
	/// The misspelled words of `text`.
	fn check(&self, text: &str) -> Vec<Range<usize>>;
	/// Replacement suggestions for the misspelled word at `word` in `text`,
	/// best first.
	fn guesses(&self, text: &str, word: Range<usize>) -> Vec<String>;
	/// Adds `word` to the user's dictionary.
	fn learn(&self, word: &str);
	/// Stops reporting `word` as misspelled (for the session).
	fn ignore(&self, word: &str);
}

/// A field whose text needs checking, drained with
/// [`Document::take_spell_requests`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpellRequest {
	/// The text field.
	pub field:      NodeId,
	/// Its value.
	pub text:       String,
	/// The value's generation; pass it back to [`Document::apply_spelling`].
	pub generation: u64,
}

/// A misspelled word shown in a text field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Misspelling {
	/// Byte range of the word in the field's value.
	pub range: Range<usize>,
	/// The word.
	pub word:  String,
}

/// Spelling state of a text field that has been checked.
#[derive(Clone, Debug, Default)]
pub(super) struct FieldSpelling {
	/// Misspelled byte ranges of the value, ascending and disjoint.
	ranges: Vec<Range<usize>>,
	/// The last value change was typing (or deleting) at the caret: the word
	/// under the caret is not marked until the caret leaves it.
	typing: bool,
}

/// Document-wide spelling state.
#[derive(Default)]
pub(super) struct SpellState {
	/// The installed checker (`None`: spell checking is off).
	checker: Option<Arc<dyn SpellChecker>>,
	/// Fields awaiting a check, oldest first, without duplicates.
	queued:  Vec<NodeId>,
}

/// Whether `c` belongs to a word (apostrophes join contractions).
fn is_word_char(c: char) -> bool {
	c.is_alphanumeric() || matches!(c, '\'' | '\u{2019}')
}

/// Whether field `node` is checked now: a checker is installed and the
/// field's `spellcheck` state is on.
fn active(doc: &Document, node: NodeId) -> bool {
	doc.input.spelling.checker.is_some() && doc.spellchecks(node)
}

/// Queues a check of field `node` (when it is checked at all), marking it
/// as checked.
fn request(doc: &mut Document, node: NodeId) {
	if !active(doc, node) {
		return;
	}
	let input = &mut doc.node_mut(node).input;
	input.spelling.get_or_insert_with(Box::default);
	let queued = &mut doc.input.spelling.queued;
	if !queued.contains(&node) {
		queued.push(node);
	}
}

/// Bytes `from..to` of field `node`'s value were replaced by `text`
/// (`typing`: by typing or deleting at the caret): known misspellings
/// before the edit stay, ones after it shift, ones the edit touches go, and
/// the field is queued for a check.
pub(super) fn edited(
	doc: &mut Document,
	node: NodeId,
	from: usize,
	to: usize,
	text: &str,
	typing: bool,
) {
	let input = &mut doc.node_mut(node).input;
	if let Some(state) = input.spelling.as_deref_mut() {
		let removed = to - from;
		let inserted = text.len();
		// An insertion right after (before) a word leaves it alone when it
		// starts (ends) with a separator.
		let apart_after = removed == 0 && text.chars().next().is_some_and(|c| !is_word_char(c));
		let apart_before =
			removed == 0 && text.chars().next_back().is_some_and(|c| !is_word_char(c));
		state.ranges.retain_mut(|r| {
			if r.end < from || (r.end == from && apart_after) {
				true
			} else if r.start > to || (r.start == to && apart_before) {
				r.start = r.start - removed + inserted;
				r.end = r.end - removed + inserted;
				true
			} else {
				false
			}
		});
		state.typing = typing;
	}
	request(doc, node);
}

/// Field `node`'s value was replaced wholesale (undo, redo, a script's
/// `value`): its misspellings go, and it is re-checked if it was checked
/// before or has focus.
pub(super) fn replaced(doc: &mut Document, node: NodeId) {
	let focused = doc.input.focused == Some(node);
	let input = &mut doc.node_mut(node).input;
	let checked = match input.spelling.as_deref_mut() {
		Some(state) => {
			state.ranges.clear();
			state.typing = false;
			true
		},
		None => false,
	};
	if checked || focused {
		request(doc, node);
	}
}

/// The caret of field `node` is about to move to `caret` (`anchor`) without
/// a value change: typing ends once it leaves the word it was in.
pub(super) fn caret_moving(doc: &mut Document, node: NodeId, caret: usize, anchor: usize) {
	let input = &doc.node(node).input;
	let Some(state) = input.spelling.as_deref() else {
		return;
	};
	if !state.typing {
		return;
	}
	let (start, end) = super::textops::word_at(&input.value, input.caret);
	if caret == anchor && (start..=end).contains(&caret) {
		return;
	}
	let marks = !state.ranges.is_empty();
	if let Some(state) = doc.node_mut(node).input.spelling.as_deref_mut() {
		state.typing = false;
	}
	if marks {
		doc.mark_paint(node);
	}
}

/// Field `node` gained focus: it is (re-)checked.
pub(super) fn focused(doc: &mut Document, node: NodeId) {
	request(doc, node);
}

/// Field `node` lost focus: the word being typed is done.
pub(super) fn blurred(doc: &mut Document, node: NodeId) {
	if let Some(state) = doc.node_mut(node).input.spelling.as_deref_mut() {
		state.typing = false;
	}
}

/// The misspelled ranges of field `node` to show now, ascending (value byte
/// offsets): none while spell checking is off for it, and not the word
/// under the caret while it is being typed or composed.
pub(crate) fn shown(doc: &Document, node: NodeId) -> Vec<Range<usize>> {
	if !active(doc, node) {
		return Vec::new();
	}
	let input = &doc.node(node).input;
	let Some(state) = input.spelling.as_deref() else {
		return Vec::new();
	};
	let editing = doc.input.focused == Some(node) && (state.typing || input.preedit.is_some());
	let caret = input.caret;
	state
		.ranges
		.iter()
		.filter(|r| !(editing && r.start <= caret && caret <= r.end))
		.cloned()
		.collect()
}

/// A `spellcheck` state from an attribute value (`None`: invalid, the
/// parent's applies).
fn spellcheck_state(value: &AttrValue) -> Option<bool> {
	match value {
		AttrValue::Bool(on) => Some(*on),
		AttrValue::Str(s) if s.is_empty() || s.eq_ignore_ascii_case("true") => Some(true),
		AttrValue::Str(s) if s.eq_ignore_ascii_case("false") => Some(false),
		AttrValue::Str(_) | AttrValue::Num(_) => None,
	}
}

impl Document {
	/// Whether text field `field` is spell-checked by its markup (HTML
	/// `spellcheck`): `<textarea>` and text `<input>`s are unless the nearest
	/// `spellcheck` attribute on it or an ancestor says `false`;
	/// `password`, `email`, `url` and `number` inputs and `readonly` or
	/// `disabled` fields never are. `false` for anything else.
	pub fn spellchecks(&self, field: NodeId) -> bool {
		if !self.contains(field) {
			return false;
		}
		let n = self.node(field);
		match n.tag() {
			Some(Tag::Textarea) => {},
			Some(Tag::Input) => {
				let kind = self.attr(field, "type").and_then(AttrValue::text);
				if kind.is_some_and(|t| UNCHECKED_TYPES.iter().any(|u| t.eq_ignore_ascii_case(u))) {
					return false;
				}
			},
			_ => return false,
		}
		if self.attr(field, "readonly").is_some() || self.attr(field, "disabled").is_some() {
			return false;
		}
		let mut at = Some(field);
		while let Some(node) = at {
			let n = self.node(node);
			// Read the raw value: `spellcheck={false}` is stored as
			// `Bool(false)`, which attribute lookups treat as absent.
			let state = n
				.attrs
				.iter()
				.find(|(name, _)| name.is("spellcheck"))
				.and_then(|(_, value)| spellcheck_state(value));
			if let Some(on) = state {
				return on;
			}
			at = n.parent;
		}
		true
	}

	/// Installs the spelling service (`None` turns spell checking off and
	/// hides every mark) and re-checks the fields checked so far and the
	/// focused one.
	pub fn set_spell_checker(&mut self, checker: Option<Arc<dyn SpellChecker>>) {
		self.input.spelling.checker = checker;
		self.recheck_spelling();
	}

	/// The installed spelling service.
	pub fn spell_checker(&self) -> Option<&Arc<dyn SpellChecker>> {
		self.input.spelling.checker.as_ref()
	}

	/// Queues a new check of every field checked so far and of the focused
	/// one (after the dictionary or the `spellcheck` attributes changed);
	/// without a checker, drops every mark.
	pub fn recheck_spelling(&mut self) {
		let on = self.input.spelling.checker.is_some();
		let checked: Vec<NodeId> = self
			.nodes
			.iter()
			.filter(|(_, n)| n.input.spelling.is_some())
			.map(|(id, _)| id)
			.collect();
		for node in checked {
			if !on && let Some(state) = self.node_mut(node).input.spelling.as_deref_mut() {
				state.ranges.clear();
			}
			self.mark_paint(node);
			request(self, node);
		}
		if let Some(node) = self.focused()
			&& field::is_field(self, node)
		{
			request(self, node);
		}
		if !on {
			self.input.spelling.queued.clear();
		}
	}

	/// Takes the queued checks: one per field, with its current value and
	/// generation (fields removed or no longer checked are skipped).
	pub fn take_spell_requests(&mut self) -> Vec<SpellRequest> {
		let queued = std::mem::take(&mut self.input.spelling.queued);
		queued
			.into_iter()
			.filter(|&node| field::is_field(self, node) && active(self, node))
			.map(|node| {
				let input = &self.node(node).input;
				SpellRequest { field: node, text: input.value.clone(), generation: input.generation }
			})
			.collect()
	}

	/// Applies a check of field `field`'s text at `generation`: `ranges`
	/// become its misspellings (ranges out of bounds or off character
	/// boundaries are skipped). Returns `false`, changing nothing, when the
	/// value changed since (`generation` is stale), the field is gone, or it
	/// is no longer checked.
	pub fn apply_spelling(
		&mut self,
		field: NodeId,
		generation: u64,
		ranges: Vec<Range<usize>>,
	) -> bool {
		if !field::is_field(self, field) || !active(self, field) {
			return false;
		}
		let input = &mut self.node_mut(field).input;
		if input.generation != generation {
			return false;
		}
		let value = &input.value;
		let mut ranges: Vec<Range<usize>> = ranges
			.into_iter()
			.filter(|r| {
				r.start < r.end
					&& r.end <= value.len()
					&& value.is_char_boundary(r.start)
					&& value.is_char_boundary(r.end)
			})
			.collect();
		ranges.sort_unstable_by_key(|r| r.start);
		let mut end = 0;
		ranges.retain(|r| {
			let apart = r.start >= end;
			end = end.max(r.end);
			apart
		});
		let state = input.spelling.get_or_insert_with(Box::default);
		if state.ranges != ranges {
			state.ranges = ranges;
			self.mark_paint(field);
		}
		true
	}

	/// Drains the queued checks and runs them on the installed checker right
	/// away (headless drivers and tests; windows check off the UI thread).
	pub fn check_spelling_now(&mut self) {
		let Some(checker) = self.input.spelling.checker.clone() else {
			self.input.spelling.queued.clear();
			return;
		};
		for request in self.take_spell_requests() {
			let ranges = checker.check(&request.text);
			self.apply_spelling(request.field, request.generation, ranges);
		}
	}

	/// The misspelled words text field `field` shows, in order.
	pub fn misspellings(&self, field: NodeId) -> Vec<Misspelling> {
		if !field::is_field(self, field) {
			return Vec::new();
		}
		let value = &self.node(field).input.value;
		shown(self, field)
			.into_iter()
			.map(|range| Misspelling { word: value[range.clone()].to_owned(), range })
			.collect()
	}

	/// The misspelled word text field `field` shows under viewport point
	/// `(x, y)` (the target of a context menu), if any. Needs layout.
	pub fn misspelling_at(&self, field: NodeId, x: f32, y: f32) -> Option<Misspelling> {
		if !field::is_field(self, field) {
			return None;
		}
		let at = field::offset_at(self, field, [x, y])?;
		self.misspellings(field)
			.into_iter()
			.find(|m| m.range.start <= at && at <= m.range.end)
	}

	/// Replacement suggestions for `misspelling` in text field `field`, best
	/// first (empty without a checker).
	pub fn spelling_guesses(&self, field: NodeId, misspelling: &Misspelling) -> Vec<String> {
		let Some(checker) = &self.input.spelling.checker else {
			return Vec::new();
		};
		if !field::is_field(self, field) {
			return Vec::new();
		}
		let value = &self.node(field).input.value;
		if value.get(misspelling.range.clone()) != Some(misspelling.word.as_str()) {
			return Vec::new();
		}
		checker.guesses(value, misspelling.range.clone())
	}

	/// Replaces bytes `range` of text field `field`'s value with `text` as
	/// one undoable edit that fires `Input` (a chosen spelling guess), with
	/// the caret after it. Returns `false`, changing nothing, when `range` is
	/// not on character boundaries of the value or the field is composing.
	pub fn replace_misspelling(&mut self, field: NodeId, range: Range<usize>, text: &str) -> bool {
		if !field::is_field(self, field) {
			return false;
		}
		let input = &self.node(field).input;
		let value = &input.value;
		if input.preedit.is_some()
			|| range.start > range.end
			|| range.end > value.len()
			|| !value.is_char_boundary(range.start)
			|| !value.is_char_boundary(range.end)
		{
			return false;
		}
		field::replace(self, field, range.start, range.end, text);
		true
	}

	/// Adds `word` to the user's dictionary through the checker ("Learn
	/// Spelling"): its marks go at once, and checked fields are re-checked.
	pub fn learn_spelling(&mut self, word: &str) {
		if let Some(checker) = self.input.spelling.checker.clone() {
			checker.learn(word);
			self.forget_misspelling(word);
		}
	}

	/// Stops marking `word` for this session through the checker ("Ignore
	/// Spelling"): its marks go at once, and checked fields are re-checked.
	pub fn ignore_spelling(&mut self, word: &str) {
		if let Some(checker) = self.input.spelling.checker.clone() {
			checker.ignore(word);
			self.forget_misspelling(word);
		}
	}

	/// Drops the marks of `word` in every field, then re-checks them.
	fn forget_misspelling(&mut self, word: &str) {
		for (_, n) in &mut self.nodes {
			let input = &mut n.input;
			if let Some(state) = input.spelling.as_deref_mut() {
				let value = &input.value;
				state.ranges.retain(|r| &value[r.clone()] != word);
			}
		}
		self.recheck_spelling();
	}
}
