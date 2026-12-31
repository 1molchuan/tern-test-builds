//! The question sheet (← Hermes `prompts.tsx` clarify) for form-mode
//! `elicitation/create` (one field per property of the requested schema)
//! and Cursor's `cursor/ask_question` (one choice block per question).
//! Strings and numbers are typed, enums and booleans are radio rows,
//! arrays of enums are checkboxes. A click or tap on a row picks it (a
//! checkbox flips), as Space does to the highlighted row, so the sheet
//! answers without keys (a phone's). Each field is checked against its
//! schema as it's answered, its problem shown under it; Submit is refused
//! while any field has one. Submit accepts, Decline (Skip) declines, Esc
//! cancels.
//!
//! Several questions come one at a time under a tab each (omp's
//! `omp.ask.head`), an answered one checked, and a Review tab after the last
//! shows every answer before they are sent; a form that is only typed into or
//! switched shows whole ([`Ask::steps`]).
//!
//! An answer an agent describes further (Claude Code's `preview`) shows it
//! under the answers while its row is highlighted. A note goes on the picked
//! answer where the agent takes one ([`Notes`]). ⌥H puts the questions aside
//! as one line over the composer; a message sent from the composer meanwhile
//! declines them ([`Overlay::skip`]).
//!
//! Fields Codex marks secret (`_meta.codex.isSecret`) show bullets, never
//! their text. Enter moves to the next field, or submits on the last; it
//! passes by omp's Other answer to a question it just picked an answer to
//! (`<key>__other`), so one Enter answers a one-question omp ask.
//!
//! A heading that already asks the first question (Codex's async questions)
//! stands in for that field's title, so the question reads once.

use std::{
	collections::{BTreeMap, BTreeSet},
	ops::Range,
	sync::LazyLock,
};

use serde_json::Value;
use stencil_acp::{acp, ext::cursor};
use tern_sdk::{Key, Node, ui};

use crate::{
	composer::{Composer, KeyResult},
	history::History,
	msg::Msg,
	overlay::{
		Action, Button, Choice, Effect, Overlay, Step, actions_after, actions_row, digit,
		hide_button, item_key, key_once, moved, msg, option_list, parked_node,
	},
	preview,
};

/// What a question sheet's key starts with ([`key_once`]).
const KEY: &str = "ask";

/// Suffix of omp's free-text "Other" property: `<key>__other` answers choice
/// `<key>` in the user's own words.
const OTHER_SUFFIX: &str = "__other";

/// Suffix of the free-text property beside choice `<key>` that Claude Code and
/// opencode send: the user's own answer.
const CUSTOM_SUFFIX: &str = "_custom";

/// What the names of Claude Code's questions start with. Beside a pick, its
/// free text is a note on it; opencode's would replace the pick.
const CLAUDE_QUESTION: &str = "question_";

/// Where Claude Code puts what an option has beyond ACP's fields (`_meta`).
const CLAUDE_OPTION: &str = "_claude/askUserQuestionOption";

/// What Claude Code says over several questions.
const CLAUDE_MESSAGE: &str = "Please answer the following questions.";

/// The Review tab's id.
const REVIEW: &str = "review";

/// The most characters of a question in its tab, as omp cuts them.
const TAB_CHARS: usize = 28;

/// One choice of a choice field.
struct Opt {
	/// What the answer carries (the enum value, Cursor's option id).
	value:   String,
	/// What the row shows.
	label:   String,
	/// The option's description, shown under its label.
	detail:  Option<String>,
	/// What it would look like, in Markdown.
	preview: Option<String>,
}

impl Opt {
	/// The choice of an untitled enum value.
	fn plain(value: &str) -> Self {
		Self { value: value.to_owned(), label: value.to_owned(), detail: None, preview: None }
	}

	/// The choice of a titled enum option.
	fn titled(option: &acp::EnumOption) -> Self {
		Self {
			value:   option.value.clone(),
			label:   option.title.clone(),
			detail:  option.description.clone().filter(|d| !d.trim().is_empty()),
			preview: option
				.meta
				.as_ref()
				.and_then(|meta| meta.get(CLAUDE_OPTION)?.get("preview")?.as_str())
				.map(preview::markdown)
				.filter(|preview| !preview.is_empty()),
		}
	}
}

/// What a typed string must satisfy.
#[derive(Default)]
struct TextRules {
	/// The fewest characters.
	min_length: Option<u32>,
	/// The most characters.
	max_length: Option<u32>,
	/// The pattern it must contain a match of (JSON Schema's unanchored
	/// ECMA semantics), with its source for the message.
	pattern:    Option<(Pattern, String)>,
	/// Its format.
	format:     Option<acp::StringFormat>,
}

/// A string field's compiled `pattern`: Rust's `regex` when it takes the
/// pattern, else Oniguruma for what `regex` refuses (lookaround,
/// backreferences).
enum Pattern {
	/// Compiled by `regex`.
	Rust(regex::Regex),
	/// Compiled by Oniguruma in [`ECMA`] syntax.
	Onig(onig::Regex),
}

/// Oniguruma's syntax for JSON Schema's ECMA-262 patterns. Oniguruma has no
/// ECMAScript flavor; Java's is the closest built-in one (ECMA's escapes
/// including `\uHHHH`, lookahead and lookbehind, backreferences, `^`/`$`
/// at the string's ends rather than Ruby's line anchors), with ES2018's
/// named groups `(?<name>…)` and `\k<name>` added. It lives in a static
/// because a compiled `onig::Regex` keeps pointing at its syntax.
static ECMA: LazyLock<onig::Syntax> = LazyLock::new(|| {
	let mut syntax = *onig::Syntax::java();
	syntax.enable_operators(
		onig::SyntaxOperator::SYNTAX_OPERATOR_QMARK_LT_NAMED_GROUP
			| onig::SyntaxOperator::SYNTAX_OPERATOR_ESC_K_NAMED_BACKREF,
	);
	syntax
});

impl Pattern {
	/// `source` compiled by `regex`, else by Oniguruma; both engines' errors
	/// when neither takes it.
	fn new(source: &str) -> Result<Self, (regex::Error, onig::Error)> {
		regex::Regex::new(source)
			.map(Self::Rust)
			.or_else(|by_regex| {
				onig::Regex::with_options(source, onig::RegexOptions::REGEX_OPTION_NONE, &ECMA)
					.map(Self::Onig)
					.map_err(|by_onig| (by_regex, by_onig))
			})
	}

	/// Whether `text` contains a match (JSON Schema searches, unanchored).
	fn found(&self, text: &str) -> bool {
		match self {
			Self::Rust(re) => re.is_match(text),
			Self::Onig(re) => re.find(text).is_some(),
		}
	}
}

/// How a field is answered.
enum Kind {
	/// Typed text.
	Text(TextRules),
	/// A typed number.
	Number {
		/// The smallest value.
		min: Option<f64>,
		/// The largest value.
		max: Option<f64>,
	},
	/// A typed whole number.
	Integer {
		/// The smallest value.
		min: Option<i64>,
		/// The largest value.
		max: Option<i64>,
	},
	/// One of these.
	One(Vec<Opt>),
	/// Any of these.
	Many {
		/// The choices.
		options: Vec<Opt>,
		/// The fewest picks.
		min:     Option<u64>,
		/// The most picks.
		max:     Option<u64>,
	},
	/// Yes or no.
	Bool,
}

/// `_meta.codex` of a property schema: `{isSecret?, isOther?, questionId?,
/// role?}`.
fn codex(meta: Option<&acp::Meta>) -> Option<&serde_json::Map<String, Value>> {
	meta?.get("codex")?.as_object()
}

/// One property of the form.
struct Field {
	/// The property name.
	name:      String,
	/// What the sheet calls it.
	label:     String,
	/// Its description.
	note:      Option<String>,
	/// Whether an answer is required.
	required:  bool,
	/// How it's answered.
	kind:      Kind,
	/// Typed text is shown as bullets.
	secret:    bool,
	/// The question a note field belongs to: a Codex `user_note` or an
	/// [`OTHER_SUFFIX`] answer.
	companion: Option<String>,
	/// The note is the user's own answer instead of a picked one (omp's
	/// Other), so Enter on its answered question passes it by.
	other:     bool,
	/// The typed answer.
	text:      Composer,
	/// The highlighted row of a choice field.
	selected:  usize,
	/// The chosen row of a radio field.
	chosen:    Option<usize>,
	/// The checked rows of a checkbox field.
	picked:    BTreeSet<usize>,
	/// The user answered it, so its problems show.
	touched:   bool,
	/// Where a note on the picked answer goes.
	notes:     Notes,
	/// The user's note on a picked answer: the row and the text.
	note_on:   Option<(usize, String)>,
}

/// A question as the sheet tells it to whoever answers without seeing it.
#[derive(serde::Serialize)]
struct Asked<'a> {
	/// The question.
	question: &'a str,
	/// What stands with it.
	#[serde(skip_serializing_if = "Option::is_none")]
	note:     Option<&'a str>,
	/// The answers to pick from.
	#[serde(skip_serializing_if = "Vec::is_empty")]
	choices:  Vec<Pick>,
	/// Several of them may be picked.
	multi:    bool,
	/// It takes an answer in other words.
	own:      bool,
	/// It needs an answer.
	required: bool,
	/// The answer is a secret.
	secret:   bool,
}

/// An answer to pick.
#[derive(serde::Serialize)]
struct Pick {
	/// What it says.
	label:  String,
	/// What stands under it.
	#[serde(skip_serializing_if = "Option::is_none")]
	detail: Option<String>,
}

/// How an agent takes a note on a picked answer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Notes {
	/// Not at all.
	#[default]
	None,
	/// As the free-text property beside the choice.
	Beside,
	/// In that property with the answer before it: the text replaces the pick.
	Instead,
	/// In the choice's own property, which takes any text.
	Within,
}

impl Field {
	/// A field of `kind` for property `name`.
	fn of(name: &str, label: Option<String>, note: Option<String>, kind: Kind) -> Self {
		Self {
			name: name.to_owned(),
			label: label
				.filter(|t| !t.trim().is_empty())
				.unwrap_or_else(|| name.to_owned()),
			note,
			required: false,
			kind,
			secret: false,
			companion: None,
			other: false,
			text: Composer::new(History::default()),
			selected: 0,
			chosen: None,
			picked: BTreeSet::new(),
			touched: false,
			notes: Notes::None,
			note_on: None,
		}
	}

	/// The field for property `name`.
	fn new(name: &str, schema: &acp::ElicitationPropertySchema, required: bool) -> Self {
		let mut field = match schema {
			acp::ElicitationPropertySchema::String(s) => {
				let options: Option<Vec<Opt>> = s
					.one_of
					.as_ref()
					.map(|o| o.iter().map(Opt::titled).collect())
					.or_else(|| {
						s.enum_values
							.as_ref()
							.map(|v| v.iter().map(|e| Opt::plain(e)).collect())
					});
				let mut field = if let Some(options) = options {
					let chosen = s
						.default
						.as_ref()
						.and_then(|d| options.iter().position(|o| o.value == *d));
					let mut field =
						Self::of(name, s.title.clone(), s.description.clone(), Kind::One(options));
					field.chosen = chosen;
					field
				} else {
					let pattern = s.pattern.as_ref().and_then(|p| match Pattern::new(p) {
						Ok(re) => Some((re, p.clone())),
						Err((by_regex, by_onig)) => {
							tracing::debug!(field = name, pattern = %p, regex = %by_regex, onig = %by_onig, "ignoring an elicitation pattern neither regex engine takes");
							None
						},
					});
					let rules = TextRules {
						min_length: s.min_length,
						max_length: s.max_length,
						pattern,
						format: s.format,
					};
					let mut field =
						Self::of(name, s.title.clone(), s.description.clone(), Kind::Text(rules));
					if let Some(default) = &s.default {
						field.text.set(default.clone(), None);
					}
					field
				};
				if let Some(codex) = codex(s.meta.as_ref()) {
					field.secret = codex.get("isSecret").and_then(Value::as_bool) == Some(true);
					if codex.get("role").and_then(Value::as_str) == Some("user_note") {
						field.companion = codex
							.get("questionId")
							.and_then(Value::as_str)
							.map(str::to_owned);
					}
				}
				field
			},
			acp::ElicitationPropertySchema::Number(n) => {
				let kind = Kind::Number { min: n.minimum, max: n.maximum };
				let mut field = Self::of(name, n.title.clone(), n.description.clone(), kind);
				if let Some(default) = n.default {
					field.text.set(default.to_string(), None);
				}
				field.secret = secret(n.meta.as_ref());
				field
			},
			acp::ElicitationPropertySchema::Integer(n) => {
				let kind = Kind::Integer { min: n.minimum, max: n.maximum };
				let mut field = Self::of(name, n.title.clone(), n.description.clone(), kind);
				if let Some(default) = n.default {
					field.text.set(default.to_string(), None);
				}
				field.secret = secret(n.meta.as_ref());
				field
			},
			acp::ElicitationPropertySchema::Boolean(b) => {
				let mut field = Self::of(name, b.title.clone(), b.description.clone(), Kind::Bool);
				field.chosen = b.default.map(|d| usize::from(!d));
				field
			},
			acp::ElicitationPropertySchema::Array(a) => {
				let options: Vec<Opt> = match &a.items {
					acp::MultiSelectItems::String(s) => s.values.iter().map(|v| Opt::plain(v)).collect(),
					acp::MultiSelectItems::Titled(t) => t.options.iter().map(Opt::titled).collect(),
					_ => Vec::new(),
				};
				let picked = a
					.default
					.iter()
					.flatten()
					.filter_map(|d| options.iter().position(|o| o.value == *d))
					.collect();
				let kind = Kind::Many { options, min: a.min_items, max: a.max_items };
				let mut field = Self::of(name, a.title.clone(), a.description.clone(), kind);
				field.picked = picked;
				field
			},
			_ => Self::of(name, None, None, Kind::Text(TextRules::default())),
		};
		field.required = required;
		field.selected = field.chosen.unwrap_or(0);
		field
	}

	/// Whether the field is typed into.
	const fn typed(&self) -> bool {
		matches!(self.kind, Kind::Text(_) | Kind::Number { .. } | Kind::Integer { .. })
	}

	/// The rows of a choice field: `(label, detail)`.
	fn rows(&self) -> Vec<(std::borrow::Cow<'_, str>, Option<&str>)> {
		match &self.kind {
			Kind::One(o) | Kind::Many { options: o, .. } => o
				.iter()
				.map(|o| (std::borrow::Cow::Borrowed(o.label.as_str()), o.detail.as_deref()))
				.collect(),
			Kind::Bool => vec![
				(stencil_i18n::tr!("overlays_ask.yes"), None),
				(stencil_i18n::tr!("overlays_ask.no"), None),
			],
			Kind::Text(_) | Kind::Number { .. } | Kind::Integer { .. } => Vec::new(),
		}
	}

	/// The number of rows of a choice field.
	const fn count(&self) -> usize {
		match &self.kind {
			Kind::One(o) | Kind::Many { options: o, .. } => o.len(),
			Kind::Bool => 2,
			Kind::Text(_) | Kind::Number { .. } | Kind::Integer { .. } => 0,
		}
	}

	/// Activates row `i`: a radio row is chosen, a checkbox toggles.
	fn activate(&mut self, i: usize) {
		if i >= self.count() {
			return;
		}
		self.selected = i;
		self.touched = true;
		if matches!(self.kind, Kind::Many { .. }) {
			if !self.picked.remove(&i) {
				self.picked.insert(i);
			}
		} else {
			self.chosen = Some(i);
		}
	}

	/// What the rows chosen or checked say.
	fn labels(&self) -> Vec<String> {
		let rows = self.rows();
		let label = |i: usize| Some(recommended(&rows.get(i)?.0).0.to_owned());
		match self.kind {
			Kind::Many { .. } => self.picked.iter().filter_map(|&i| label(i)).collect(),
			_ => self.chosen.and_then(label).into_iter().collect(),
		}
	}

	/// The note on the answer picked.
	fn noted(&self) -> Option<&str> {
		let (row, note) = self.note_on.as_ref()?;
		(self.chosen == Some(*row)).then_some(note.as_str())
	}

	/// The question it asks: its description when that is the question and its
	/// title a tag for it (Claude Code, opencode), else its title.
	fn question(&self) -> &str {
		match &self.note {
			Some(note) if asks(note) && !asks(&self.label) => note,
			_ => &self.label,
		}
	}

	/// The values of the chosen or checked rows.
	fn choices(&self) -> Vec<String> {
		match &self.kind {
			Kind::One(options) => self
				.chosen
				.and_then(|i| options.get(i))
				.map(|o| o.value.clone())
				.into_iter()
				.collect(),
			Kind::Many { options, .. } => self
				.picked
				.iter()
				.filter_map(|&i| options.get(i))
				.map(|o| o.value.clone())
				.collect(),
			_ => Vec::new(),
		}
	}

	/// The answer, `Ok(None)` when unanswered, or what's wrong with it.
	fn value(&self) -> Result<Option<acp::ElicitationContentValue>, String> {
		let label = &self.label;
		let text = self.text.text.trim();
		let value = match &self.kind {
			Kind::Text(_) | Kind::Number { .. } | Kind::Integer { .. } if text.is_empty() => None,
			Kind::Text(rules) => {
				rules.check(label, text)?;
				Some(acp::ElicitationContentValue::String(text.to_owned()))
			},
			Kind::Number { min, max } => {
				let n = text
					.parse::<f64>()
					.ok()
					.filter(|n| n.is_finite())
					.ok_or_else(|| stencil_i18n::tr!("overlays_ask.must_be_a_number", label = label))?;
				bounds(label, n, *min, *max)?;
				Some(acp::ElicitationContentValue::Number(n))
			},
			Kind::Integer { min, max } => {
				let n = integer(text).ok_or_else(|| {
					stencil_i18n::tr!("overlays_ask.must_be_a_whole_number", label = label)
				})?;
				bounds(label, n, *min, *max)?;
				Some(acp::ElicitationContentValue::Integer(n))
			},
			Kind::One(_) => self
				.choices()
				.pop()
				.map(acp::ElicitationContentValue::String),
			Kind::Bool => self
				.chosen
				.map(|i| acp::ElicitationContentValue::Boolean(i == 0)),
			Kind::Many { min, max, .. } => {
				let picked = self.choices();
				if picked.is_empty() {
					None
				} else {
					let count = picked.len() as u64;
					if let Some(min) = *min
						&& count < min
					{
						return Err(stencil_i18n::tr!(
							"overlays_ask.pick_at_least_for",
							min = min,
							label = label
						));
					}
					if let Some(max) = *max
						&& count > max
					{
						return Err(stencil_i18n::tr!(
							"overlays_ask.pick_at_most_for",
							max = max,
							label = label
						));
					}
					Some(acp::ElicitationContentValue::StringArray(picked))
				}
			},
		};
		if value.is_none() && self.required {
			return Err(stencil_i18n::tr!("overlays_ask.needs_an_answer", label = label));
		}
		Ok(value)
	}

	/// What's wrong with the answer, when anything is.
	fn problem(&self) -> Option<String> {
		self.value().err()
	}

	/// The text the field shows: bullets for a secret (one per UTF-16 unit,
	/// so Tern's native edit offsets still match the real text).
	fn shown(&self) -> String {
		if self.secret {
			"•".repeat(self.text.text.encode_utf16().count())
		} else {
			self.text.text.clone()
		}
	}

	/// The typed field's placeholder.
	fn placeholder(&self) -> String {
		match &self.kind {
			_ if self.secret => stencil_i18n::tr!("overlays_ask.type_the_secret").into_owned(),
			Kind::Number { .. } | Kind::Integer { .. } => {
				stencil_i18n::tr!("overlays_ask.type_a_number").into_owned()
			},
			Kind::Text(rules) => match rules.format {
				Some(acp::StringFormat::Email) => "name@example.com".to_owned(),
				Some(acp::StringFormat::Uri) => "https://…".to_owned(),
				Some(acp::StringFormat::Date) => "YYYY-MM-DD".to_owned(),
				Some(acp::StringFormat::DateTime) => "YYYY-MM-DDTHH:MM:SSZ".to_owned(),
				_ => stencil_i18n::tr!("overlays_ask.type_your_answer").into_owned(),
			},
			_ => stencil_i18n::tr!("overlays_ask.type_your_answer").into_owned(),
		}
	}
}

/// Whether `_meta.codex.isSecret` is set.
fn secret(meta: Option<&acp::Meta>) -> bool {
	codex(meta)
		.and_then(|c| c.get("isSecret"))
		.and_then(Value::as_bool)
		== Some(true)
}

/// A whole number: an integer literal, or a number without a fraction
/// (`3.0`), as JSON Schema's `integer` accepts.
fn integer(text: &str) -> Option<i64> {
	text.parse::<i64>().ok().or_else(|| {
		let n = text.parse::<f64>().ok()?;
		// Exactly representable whole numbers only.
		(n.is_finite() && n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0).then_some(n as i64)
	})
}

/// `n` against `min..=max`.
fn bounds<T: PartialOrd + std::fmt::Display>(
	label: &str,
	n: T,
	min: Option<T>,
	max: Option<T>,
) -> Result<(), String> {
	if let Some(min) = min
		&& n < min
	{
		return Err(stencil_i18n::tr!(
			"overlays_ask.must_be_at_least",
			label = label,
			min = min.to_string()
		));
	}
	if let Some(max) = max
		&& n > max
	{
		return Err(stencil_i18n::tr!(
			"overlays_ask.must_be_at_most",
			label = label,
			max = max.to_string()
		));
	}
	Ok(())
}

impl TextRules {
	/// What's wrong with `text`, a non-empty answer.
	fn check(&self, label: &str, text: &str) -> Result<(), String> {
		let chars = text.chars().count();
		if let Some(min) = self.min_length
			&& chars < min as usize
		{
			return Err(stencil_i18n::tr!(
				"overlays_ask.needs_at_least_characters",
				label = label,
				min = min
			));
		}
		if let Some(max) = self.max_length
			&& chars > max as usize
		{
			return Err(stencil_i18n::tr!(
				"overlays_ask.takes_at_most_characters",
				label = label,
				max = max
			));
		}
		if let Some((re, source)) = &self.pattern
			&& !re.found(text)
		{
			return Err(stencil_i18n::tr!(
				"overlays_ask.must_match",
				label = label,
				source = source.as_str()
			));
		}
		let fits = match self.format {
			Some(acp::StringFormat::Email) => email(text),
			Some(acp::StringFormat::Uri) => uri(text),
			Some(acp::StringFormat::Date) => date(text),
			Some(acp::StringFormat::DateTime) => text.parse::<jiff::Timestamp>().is_ok(),
			_ => true,
		};
		if !fits {
			let what = match self.format {
				Some(acp::StringFormat::Email) => {
					stencil_i18n::tr!("overlays_ask.an_email_address").into_owned()
				},
				Some(acp::StringFormat::Uri) => {
					stencil_i18n::tr!("overlays_ask.a_uri_scheme").into_owned()
				},
				Some(acp::StringFormat::Date) => {
					stencil_i18n::tr!("overlays_ask.a_date_yyyy_mm_dd").into_owned()
				},
				_ => {
					stencil_i18n::tr!("overlays_ask.a_date_and_time_with_an_offset_yyyy_mm_ddthh_mm_ssz")
						.into_owned()
				},
			};
			return Err(stencil_i18n::tr!(
				"overlays_ask.must_be",
				label = label,
				what = what.as_str()
			));
		}
		Ok(())
	}
}

/// `local@domain.tld`, no spaces: the shape a mail address has.
fn email(text: &str) -> bool {
	let Some((local, domain)) = text.rsplit_once('@') else {
		return false;
	};
	!text.contains(char::is_whitespace)
		&& !local.is_empty()
		&& domain.contains('.')
		&& !domain.starts_with('.')
		&& !domain.ends_with('.')
		&& !domain.contains("..")
}

/// An absolute URI: an RFC 3986 scheme, `:`, then something, no spaces.
fn uri(text: &str) -> bool {
	let Some((scheme, rest)) = text.split_once(':') else {
		return false;
	};
	let mut chars = scheme.chars();
	chars.next().is_some_and(|c| c.is_ascii_alphabetic())
		&& chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
		&& !rest.is_empty()
		&& !text.contains(char::is_whitespace)
}

/// A full-date (`YYYY-MM-DD`) that exists on the calendar.
fn date(text: &str) -> bool {
	text.len() == 10 && text.parse::<jiff::civil::Date>().is_ok()
}

/// Question `label` as its tab names it: its first line, cut to
/// [`TAB_CHARS`].
fn tab_title(label: &str) -> String {
	let line = label.trim().lines().next().unwrap_or_default();
	if line.chars().count() <= TAB_CHARS {
		return line.to_owned();
	}
	let cut: String = line.chars().take(TAB_CHARS - 1).collect();
	format!("{}…", cut.trim_end())
}

/// Whether `text` is a question.
fn asks(text: &str) -> bool {
	text.trim_end().ends_with(['?', '？'])
}

/// Whether `message` only says that there are questions, which say it
/// themselves.
fn generic(message: &str) -> bool {
	matches!(message, CLAUDE_MESSAGE | "Questions")
		|| message.ends_with(" needs your input to continue.")
}

/// `label` without the mark of the answer the agent recommends, and whether it
/// had one.
fn recommended(label: &str) -> (&str, bool) {
	label
		.strip_prefix("(Recommended) ")
		.or_else(|| label.strip_suffix(" (Recommended)"))
		.filter(|text| !text.trim().is_empty())
		.map_or((label, false), |text| (text, true))
}

/// Who asked, so the answer goes back in their shape.
enum Reply {
	/// `elicitation/create`.
	Elicitation,
	/// `cursor/ask_question`.
	Cursor,
}

/// A note being written.
struct NoteDraft {
	/// The question's field.
	field: usize,
	/// The answer it is on.
	row:   usize,
	/// The text.
	text:  Composer,
}

/// One question request on screen.
pub struct Ask {
	/// Its overlay key.
	key:       String,
	/// The JSON-RPC id to answer.
	id:        Value,
	/// Who asked.
	reply:     Reply,
	/// What the agent asks.
	message:   String,
	/// The form's fields.
	fields:    Vec<Field>,
	/// The field holding the keys.
	at:        usize,
	/// A submit was tried: every field's problem shows.
	submitted: bool,
	/// The Review tab shows, before several answers are sent.
	review:    bool,
	/// The note being written.
	draft:     Option<NoteDraft>,
	/// Put aside to answer later.
	aside:     bool,
	/// The composer under it holds the keys: a message skips the questions.
	lent:      bool,
	/// The conversation needs a record of the answers: the agent draws none.
	records:   bool,
	/// The subagent that asks, in words; `None` for the agent itself.
	asker:     Option<String>,
}

impl Ask {
	/// The sheet for form request `id`.
	pub fn new(id: Value, message: String, form: &acp::ElicitationFormMode) -> Self {
		let schema = &form.requested_schema;
		let required: BTreeSet<&str> = schema
			.required
			.iter()
			.flatten()
			.map(String::as_str)
			.collect();
		let mut fields: Vec<Field> = schema
			.properties
			.iter()
			.map(|(name, prop)| Field::new(name, prop, required.contains(name.as_str())))
			.collect();
		for i in 0..fields.len() {
			let field = &fields[i];
			if field.companion.is_none()
				&& field.typed()
				&& let Some(question) = field.name.strip_suffix(OTHER_SUFFIX)
				&& let Some(parent) = fields.iter().find(|f| f.name == question && !f.typed())
			{
				// omp repeats the question in its generated hint. Keep any
				// instructions the agent supplied instead.
				let repeated = field
					.note
					.as_deref()
					.and_then(|note| note.strip_prefix("Optional free-form answer to: "))
					== Some(parent.label.as_str());
				let question = question.to_owned();
				let field = &mut fields[i];
				field.companion = Some(question);
				field.other = true;
				if repeated {
					field.note = None;
				}
			}
		}
		for i in 0..fields.len() {
			let field = &fields[i];
			let Some(question) = field
				.name
				.strip_suffix(CUSTOM_SUFFIX)
				.filter(|_| field.companion.is_none() && field.typed())
			else {
				continue;
			};
			let Some(parent) = fields.iter().position(|f| f.name == question && !f.typed()) else {
				continue;
			};
			let question = question.to_owned();
			// A multiple choice takes the text as one more answer.
			if matches!(fields[parent].kind, Kind::One(_)) {
				fields[parent].notes = if question.starts_with(CLAUDE_QUESTION) {
					Notes::Beside
				} else {
					Notes::Instead
				};
			}
			let field = &mut fields[i];
			field.companion = Some(question);
			field.other = true;
			// The agent's title and hint say again what the row is for.
			field.label = stencil_i18n::tr!("overlays_ask.other").into_owned();
			field.note = None;
		}
		let (notes, mut fields): (Vec<Field>, Vec<Field>) =
			fields.into_iter().partition(|f| f.companion.is_some());
		// A note field (a Codex note, an Other answer) follows its question.
		for note in notes {
			let at = fields
				.iter()
				.position(|f| note.companion.as_ref() == Some(&f.name))
				.map_or(fields.len(), |i| i + 1);
			fields.insert(at, note);
		}
		let message = if message.trim().is_empty() {
			schema.title.clone().unwrap_or_else(|| {
				stencil_i18n::tr!("overlays_ask.the_agent_has_a_question").into_owned()
			})
		} else {
			message
		};
		Self {
			key: key_once(KEY),
			id,
			reply: Reply::Elicitation,
			message,
			fields,
			at: 0,
			submitted: false,
			review: false,
			draft: None,
			aside: false,
			lent: false,
			records: true,
			asker: None,
		}
	}

	/// The sheet saying which subagent asks (`asker`).
	pub fn asked_by(mut self, asker: Option<String>) -> Self {
		self.asker = asker;
		self
	}

	/// The sheet for Cursor's `cursor/ask_question` `id`: one choice block
	/// per question (checkboxes when it allows several), answered with
	/// [`cursor::AskOutcome`].
	pub fn cursor(id: Value, request: cursor::AskQuestion) -> Self {
		let fields = request
			.questions
			.into_iter()
			.map(|q| {
				let options = q
					.options
					.into_iter()
					.map(|c| Opt { value: c.id, label: c.label, detail: None, preview: None })
					.collect();
				let kind = if q.allow_multiple {
					Kind::Many { options, min: None, max: None }
				} else {
					Kind::One(options)
				};
				Field::of(&q.id, Some(q.prompt), None, kind)
			})
			.collect();
		let message = request
			.title
			.filter(|t| !t.trim().is_empty())
			.unwrap_or_else(|| {
				stencil_i18n::tr!("overlays_ask.the_agent_has_a_question").into_owned()
			});
		Self {
			key: key_once(KEY),
			id,
			reply: Reply::Cursor,
			message,
			fields,
			at: 0,
			submitted: false,
			review: false,
			draft: None,
			aside: false,
			lent: false,
			records: true,
			asker: None,
		}
	}

	/// Whether the answers are recorded in the conversation.
	pub const fn recorded(mut self, records: bool) -> Self {
		self.records = records;
		self
	}

	/// Takes a note, or an answer of the user's own, on every single choice of
	/// an agent that reads any text there (Mistral Vibe): it sends no property
	/// for either.
	pub fn taking_any_text(mut self) -> Self {
		for i in (0..self.fields.len()).rev() {
			let field = &mut self.fields[i];
			if !matches!(field.kind, Kind::One(_)) || field.notes != Notes::None {
				continue;
			}
			field.notes = Notes::Within;
			let name = field.name.clone();
			let label = stencil_i18n::tr!("overlays_ask.other").into_owned();
			let mut own = Field::of(
				&format!("{name}{CUSTOM_SUFFIX}"),
				Some(label),
				None,
				Kind::Text(TextRules::default()),
			);
			own.companion = Some(name);
			own.other = true;
			self.fields.insert(i + 1, own);
		}
		self
	}

	/// The answer when the user turns the question down (Decline, Skip).
	fn decline(&self) -> Step {
		Step::Finish(self.declining())
	}

	/// What declines the questions.
	fn declining(&self) -> Effect {
		match self.reply {
			Reply::Elicitation => self.elicitation(acp::ElicitationAction::Decline),
			Reply::Cursor => self.cursor_reply(&cursor::AskOutcome::Skipped(None)),
		}
	}

	/// The answer when the user dismisses the sheet (Esc).
	fn cancel(&self) -> Step {
		Step::Finish(match self.reply {
			Reply::Elicitation => self.elicitation(acp::ElicitationAction::Cancel),
			Reply::Cursor => self.cursor_reply(&cursor::AskOutcome::Cancelled),
		})
	}

	/// The elicitation answer `action`.
	fn elicitation(&self, action: acp::ElicitationAction) -> Effect {
		let answered = matches!(action, acp::ElicitationAction::Accept(_));
		Effect::Elicitation {
			id:       self.id.clone(),
			response: acp::CreateElicitationResponse::new(action),
			asked:    self.records.then(|| self.asked(answered)),
		}
	}

	/// The Cursor answer `outcome`.
	fn cursor_reply(&self, outcome: &cursor::AskOutcome) -> Effect {
		Effect::Respond { id: self.id.clone(), result: outcome.to_result() }
	}

	/// The index of the text field beside question `i`.
	fn beside(&self, i: usize) -> Option<usize> {
		let next = self.fields.get(i + 1)?;
		(next.other && next.companion.as_ref() == Some(&self.fields[i].name)).then_some(i + 1)
	}

	/// The answers as the form's properties. Where a question takes a text
	/// beside its choice, a pick counts over a text typed as another answer,
	/// and the note on it goes where the agent looks for it.
	fn content(&self) -> BTreeMap<String, acp::ElicitationContentValue> {
		let mut content = BTreeMap::new();
		for (i, field) in self.fields.iter().enumerate() {
			let folded = field.other
				&& i > 0
				&& self.fields[i - 1].notes != Notes::None
				&& self.beside(i - 1) == Some(i);
			if folded {
				continue;
			}
			let mut value = field.value().ok().flatten();
			if field.notes != Notes::None {
				let beside = self.beside(i).map(|at| &self.fields[at]);
				let own = beside.map_or("", |f| f.text.text.trim());
				let note = field.noted();
				let text = match (field.notes, &value, note) {
					(Notes::Beside, Some(_), Some(note)) => Some(note.to_owned()),
					(Notes::Instead | Notes::Within, Some(_), Some(note)) => {
						value = None;
						Some(format!("{} — {note}", field.choices().join(", ")))
					},
					(_, Some(_), None) => None,
					(_, None, _) => Some(own.to_owned()).filter(|own| !own.is_empty()),
					(Notes::None, ..) => None,
				};
				if let Some(text) = text {
					let name = match (field.notes, beside) {
						(Notes::Beside | Notes::Instead, Some(beside)) => &beside.name,
						_ => &field.name,
					};
					content.insert(name.clone(), acp::ElicitationContentValue::String(text));
				}
			}
			if let Some(value) = value {
				content.insert(field.name.clone(), value);
			}
		}
		content
	}

	/// What the user answered question `i`: the labels picked or the text, and
	/// the note. A secret is only said to be there.
	fn said(&self, i: usize) -> (Option<String>, Option<&str>) {
		let field = &self.fields[i];
		let own = self
			.beside(i)
			.map(|at| self.fields[at].shown())
			.filter(|own| !own.trim().is_empty());
		let picked = match field.kind {
			_ if field.typed() => (!field.text.text.trim().is_empty()).then(|| field.shown()),
			Kind::Many { .. } => {
				let mut labels = field.labels();
				labels.extend(own.clone());
				Some(labels.join(", ")).filter(|labels| !labels.is_empty())
			},
			_ => field.labels().pop(),
		};
		(picked.or(own), field.noted())
	}

	/// The questions and, when `answered`, what the user said, in the shape of
	/// Claude Code's own ask call: the conversation draws both the same.
	fn asked(&self, answered: bool) -> Value {
		let (mut questions, mut answers, mut notes) =
			(Vec::new(), serde_json::Map::new(), serde_json::Map::new());
		for i in self.questions() {
			let field = &self.fields[i];
			let question = field.question().to_owned();
			let question = if self.titled() && !self.announces() {
				self.message.clone()
			} else {
				question
			};
			let options: Vec<Value> = field
				.rows()
				.iter()
				.map(|(label, _)| Value::from(recommended(label).0))
				.collect();
			let (said, note) = self.said(i);
			if answered && let Some(said) = said {
				answers.insert(question.clone(), said.into());
			}
			// Codex' note field stands beside the question too.
			let companion = self.fields.get(i + 1).filter(|f| {
				f.companion.as_ref() == Some(&field.name) && !f.other && !f.text.text.trim().is_empty()
			});
			let note = note
				.map(str::to_owned)
				.or_else(|| companion.map(Field::shown));
			if answered && let Some(note) = note {
				notes.insert(question.clone(), serde_json::json!({ "notes": note }));
			}
			questions.push(serde_json::json!({
				"question": question,
				"options": options,
				"multiSelect": matches!(field.kind, Kind::Many { .. }),
			}));
		}
		serde_json::json!({ "questions": questions, "answers": answers, "annotations": notes })
	}

	/// `sheet` telling every question it asks, in the `form` of its `request`
	/// prop, and taking all their answers at once: Tern has another agent
	/// answer them so (`tern::attention::Form`).
	fn told(&self, sheet: ui::Col<Msg>) -> ui::Col<Msg> {
		let form: Vec<Asked<'_>> = self
			.questions()
			.into_iter()
			.map(|i| {
				let field = &self.fields[i];
				let question = field.question();
				let titled = self.titled() && !self.announces();
				Asked {
					question: if titled { &self.message } else { question },
					note:     field.note.as_deref().filter(|note| *note != question),
					choices:  field
						.rows()
						.into_iter()
						.map(|(label, detail)| Pick {
							label:  recommended(&label).0.to_owned(),
							detail: detail.map(str::to_owned),
						})
						.collect(),
					multi:    matches!(field.kind, Kind::Many { .. }),
					own:      field.typed() || self.beside(i).is_some(),
					required: field.required,
					secret:   field.secret,
				}
			})
			.collect();
		let key = self.key.clone();
		sheet
			.prop(
				"request",
				serde_json::json!({ "id": format!("{:x}-{key}", std::process::id()), "form": form }),
			)
			.on_action_with("answer", move |action| {
				let answers = action.value.clone().unwrap_or_default();
				msg(&key, Action::Answer(serde_json::from_value(answers).unwrap_or_default()))
			})
	}

	/// Answers every question with `answers` and submits. An answer that is
	/// none of a question's leaves the sheet as it is.
	fn answer(&mut self, answers: &[Vec<String>]) -> Step {
		let questions = self.questions();
		if answers.len() != questions.len() {
			return Step::Stay;
		}
		let mut set: Vec<(usize, BTreeSet<usize>, Option<String>)> = Vec::new();
		for (&i, given) in questions.iter().zip(answers) {
			let field = &self.fields[i];
			let rows: Vec<String> = field
				.rows()
				.iter()
				.map(|(label, _)| recommended(label).0.to_owned())
				.collect();
			let (mut picked, mut own) = (BTreeSet::new(), Vec::new());
			for answer in given {
				match rows.iter().position(|row| row == answer) {
					Some(row) => {
						picked.insert(row);
					},
					None => own.push(answer.as_str()),
				}
			}
			let own = (!own.is_empty()).then(|| own.join(", "));
			let many = matches!(field.kind, Kind::Many { .. });
			if own.is_some() && !field.typed() && self.beside(i).is_none()
				|| !many && picked.len() + usize::from(own.is_some()) > 1
			{
				return Step::Stay;
			}
			set.push((i, picked, own));
		}
		self.draft = None;
		self.aside = false;
		for (i, picked, own) in set {
			let beside = self.beside(i);
			let field = &mut self.fields[i];
			field.touched = true;
			field.note_on = None;
			field.chosen = picked.first().copied().filter(|_| !field.typed());
			field.picked = picked;
			let words = if field.typed() { Some(i) } else { beside };
			if let Some(words) = words {
				self.fields[words].text.set(own.unwrap_or_default(), None);
			}
		}
		self.submit()
	}

	/// Submit: every field answered as its schema asks, or the sheet stays
	/// on the first field with a problem.
	fn submit(&mut self) -> Step {
		self.submitted = true;
		if let Some(i) = self.fields.iter().position(|f| f.problem().is_some()) {
			self.at = i;
			self.review = false;
			return Step::Stay;
		}
		Step::Finish(match self.reply {
			Reply::Elicitation => self.elicitation(acp::ElicitationAction::Accept(
				acp::ElicitationAcceptAction::new().content(self.content()),
			)),
			Reply::Cursor => {
				let answers = self
					.fields
					.iter()
					.map(|f| cursor::Answer { question_id: f.name.clone(), option_ids: f.choices() })
					.filter(|a| !a.option_ids.is_empty())
					.collect();
				self.cursor_reply(&cursor::AskOutcome::Answered(answers))
			},
		})
	}

	/// The user typed in field `i`: an answer of their own stands in place of
	/// the pick.
	fn typed_in(&mut self, i: usize) {
		self.fields[i].touched = true;
		if i > 0
			&& self.beside(i - 1) == Some(i)
			&& self.fields[i - 1].notes != Notes::None
			&& !self.fields[i].text.text.trim().is_empty()
		{
			self.fields[i - 1].chosen = None;
			self.fields[i - 1].note_on = None;
		}
	}

	/// Opens a note on the highlighted answer of the question holding the
	/// keys, when its agent takes one.
	fn write_note(&mut self) {
		let Some(field) = self.fields.get(self.at).filter(|f| f.notes != Notes::None) else {
			return;
		};
		let row = field.selected;
		let mut text = Composer::new(History::default());
		if let Some((at, note)) = &field.note_on
			&& *at == row
		{
			text.set(note.as_str(), None);
		}
		self.draft = Some(NoteDraft { field: self.at, row, text });
	}

	/// Saves the note being written, picking the answer it is on; a blank one
	/// takes the note away.
	fn save_note(&mut self) {
		let Some(draft) = self.draft.take() else {
			return;
		};
		let field = &mut self.fields[draft.field];
		let text = draft.text.text.trim();
		field.note_on = (!text.is_empty()).then(|| (draft.row, text.to_owned()));
		if field.note_on.is_some() {
			field.activate(draft.row);
		}
	}

	/// Enter: the next field, or submit on the last one. A question's Other
	/// answer is passed by, as the pick answers it.
	fn advance(&mut self) -> Step {
		if let Some(field) = self.fields.get_mut(self.at)
			&& !field.typed()
			&& !matches!(field.kind, Kind::Many { .. })
			&& field.chosen.is_none()
		{
			let selected = field.selected;
			field.activate(selected);
		}
		let name = &self.fields[self.at].name;
		let next = (self.at + 1..self.fields.len()).find(|&i| {
			let f = &self.fields[i];
			!(f.other && f.companion.as_ref() == Some(name))
		});
		if let Some(next) = next {
			self.at = next;
			Step::Stay
		} else {
			self.finish()
		}
	}

	/// Past the last question: several are looked over once before they are
	/// sent.
	fn finish(&mut self) -> Step {
		if self.review || self.steps().is_empty() {
			return self.submit();
		}
		self.review = true;
		Step::Stay
	}

	/// The first field of each question; a companion belongs to the question
	/// before it.
	fn questions(&self) -> Vec<usize> {
		(0..self.fields.len())
			.filter(|&i| i == 0 || self.fields[i].companion.is_none())
			.collect()
	}

	/// Whether the heading already asks the first field's question: it is that
	/// field's title, or the title and the count of the other questions, as
	/// codex-acp words a batch (`Which environment? (+1 more)`).
	fn heading_asks_first(&self) -> bool {
		let Some(rest) = self
			.fields
			.first()
			.and_then(|first| self.message.trim().strip_prefix(first.label.trim()))
		else {
			return false;
		};
		rest.is_empty()
			|| rest
				.strip_circumfix(" (+", " more)")
				.and_then(|count| count.parse::<usize>().ok())
				.is_some_and(|more| more + 1 == self.questions().len())
	}

	/// Whether the agent's message says nothing the questions don't.
	fn announces(&self) -> bool {
		generic(&self.message) || self.heading_asks_first()
	}

	/// Whether the sheet's title is the question: one alone, or the one in
	/// view.
	fn titled(&self) -> bool {
		let questions = self.questions();
		match questions.as_slice() {
			[one] => {
				self.heading_asks_first()
					|| !self.fields[*one].typed() && (generic(&self.message) || asks(&self.message))
			},
			_ => self.announces() && !self.steps().is_empty(),
		}
	}

	/// What the sheet asks now: the agent's message, or the question in view
	/// when the message only announces it.
	pub fn title(&self) -> &str {
		if self.announces() && self.titled() {
			let at = self.in_view(&self.steps()).start;
			self.fields[at].question()
		} else {
			&self.message
		}
	}

	/// Moves the keys to field `i`, out of the Review tab.
	fn go_to(&mut self, i: usize) {
		self.at = i;
		self.review = false;
		self.draft = None;
	}

	/// Moves the keys a field on, or back; the Review tab stands after the
	/// last.
	fn step_by(&mut self, back: bool) {
		let last = self.fields.len() - 1;
		let reviews = !self.steps().is_empty();
		match (back, self.review) {
			(false, true) => self.go_to(0),
			(true, true) => self.go_to(last),
			(false, false) if self.at < last => self.go_to(self.at + 1),
			(true, false) if self.at > 0 => self.go_to(self.at - 1),
			_ if reviews => self.review = true,
			(false, _) => self.go_to(0),
			(true, _) => self.go_to(last),
		}
	}

	/// The first field of each question, when they are asked one at a time:
	/// there are several and one has answers to pick from. A companion belongs
	/// to the question before it. Empty when the sheet shows whole.
	fn steps(&self) -> Vec<usize> {
		let picks = self
			.fields
			.iter()
			.any(|f| matches!(f.kind, Kind::One(_) | Kind::Many { .. }));
		let questions = self.questions();
		if picks && questions.len() > 1 {
			questions
		} else {
			Vec::new()
		}
	}

	/// The fields on screen: those of the step holding the keys, else all.
	fn in_view(&self, steps: &[usize]) -> Range<usize> {
		let next = steps.partition_point(|&i| i <= self.at);
		let from = next.checked_sub(1).map_or(0, |step| steps[step]);
		from..steps.get(next).copied().unwrap_or(self.fields.len())
	}

	/// The tabs of `steps`, the answered ones checked.
	fn head(&self, steps: &[usize]) -> Node<Msg> {
		let sheet = self.key.clone();
		let mut tabs = ui::tabs()
			.key("tabs")
			.role("omp.ask.questions")
			.active(if self.review {
				REVIEW.to_owned()
			} else {
				format!("f{}", self.in_view(steps).start)
			})
			.on_select(move |step| msg(&sheet, Action::Focus(step.to_owned())));
		let ends = steps.iter().copied().skip(1).chain([self.fields.len()]);
		for (&from, to) in steps.iter().zip(ends) {
			let answered = self.fields[from..to]
				.iter()
				.any(|f| (f.companion.is_none() || f.other) && matches!(f.value(), Ok(Some(_))));
			let mut label = Vec::new();
			if answered {
				label.push(ui::span("✓ ").style("success"));
			}
			label.push(ui::span(tab_title(&self.fields[from].label)));
			tabs = tabs.tab(format!("f{from}"), label);
		}
		tabs =
			tabs.tab(REVIEW, vec![ui::span(stencil_i18n::tr!("overlays_ask.review").into_owned())]);
		ui::row()
			.align("center")
			.key("head")
			.role("omp.ask.head")
			.child(tabs)
			.into()
	}

	/// The field node `f<i>` an event's node id names.
	fn field_of(id: &str) -> Option<usize> {
		id.split('.')
			.find_map(|seg| seg.strip_prefix('f').and_then(|n| n.parse().ok()))
	}

	/// The rows of choice field `field`.
	fn choice_rows(field: &Field) -> Vec<Choice> {
		let many = matches!(field.kind, Kind::Many { .. });
		field
			.rows()
			.into_iter()
			.enumerate()
			.map(|(r, (label, detail))| {
				let (label, recommended) = recommended(&label);
				let mut choice = Choice::new(r.to_string(), label);
				choice.recommended = recommended;
				choice.detail = detail.map(str::to_owned);
				choice.note = field
					.note_on
					.as_ref()
					.filter(|(at, _)| *at == r)
					.map(|(_, note)| note.clone());
				if many {
					choice.role = "omp.ask.check";
					choice.checked = field.picked.contains(&r);
				} else {
					choice.checked = field.chosen == Some(r);
				}
				choice
			})
			.collect()
	}

	/// The note being written, right under its answer.
	fn draft_node(&self, draft: &NoteDraft, label: &str) -> Node<Msg> {
		let sheet = self.key.clone();
		ui::col()
			.gap("xs")
			.key("draft")
			.child(
				ui::text(stencil_i18n::tr!("overlays_ask.note_for", answer = label))
					.key("name")
					.role("omp.ask.note")
					.wrap("word"),
			)
			.child(
				ui::editor()
					.key("input")
					.role("omp.ask.input")
					.variant(ui::InputVariant::Field)
					.text(draft.text.text.as_str())
					.cursor(draft.text.cursor)
					.max_lines(4_u32)
					.on_edit(move |e| msg(&sheet, Action::Edit(e.clone())))
					.on_undo(msg(&self.key, Action::Undo)),
			)
			.into()
	}

	/// The node of field `i`; a companion answer stays with its question. The
	/// one the sheet's title asks says nothing twice.
	fn field_node(&self, id: &str, i: usize, field: &Field) -> Node<Msg> {
		let key = format!("f{i}");
		let (role, label) = if field.other {
			("omp.ask.other", "omp.ask.label")
		} else {
			("omp.ask.field", "omp.ask.heading")
		};
		let titled =
			field.companion.is_none() && (self.titled() || i == 0 && self.heading_asks_first());
		let question = field.question();
		let mut col = ui::col().role(role).gap("sm").key(key.as_str());
		if !titled {
			let mut head = vec![ui::span(question)];
			if field.required {
				head.push(ui::span(" *").style("dim"));
			}
			col = col.child(ui::text(head).key("label").role(label).wrap("word"));
		}
		if let Some(note) = field
			.note
			.as_deref()
			.filter(|note| *note != question && *note != self.title())
		{
			col = col.child(
				ui::text(ui::span(note).style("muted"))
					.key("note")
					.role("omp.ask.note")
					.wrap("word"),
			);
		}
		col = if field.typed() {
			let sheet = self.key.clone();
			let input = ui::input()
				.key("input")
				.role("omp.ask.input")
				.variant(ui::InputVariant::Field)
				.text(field.shown())
				.cursor(field.text.cursor)
				.placeholder(field.placeholder())
				.on_edit(move |e| msg(&sheet, Action::Edit(e.clone())))
				.on_undo(msg(&self.key, Action::Undo))
				.on_focus(msg(&self.key, Action::Focus(key)));
			col.child(input)
		} else {
			let choices = Self::choice_rows(field);
			let draft = self.draft.as_ref().filter(|draft| draft.field == i);
			let selected = (i == self.at && field.selected < choices.len())
				.then(|| format!("{id}.body.{key}.options.{}", field.selected));
			if let Some(draft) = draft {
				let (to, rest) = choices.split_at((draft.row + 1).min(choices.len()));
				let label = to.last().map_or("", |choice| choice.label.as_str());
				col = col
					.child(option_list(&self.key, "options", to, selected))
					.child(self.draft_node(draft, label));
				if !rest.is_empty() {
					col = col.child(option_list(&self.key, "rest", rest, None));
				}
			} else {
				col = col.child(option_list(&self.key, "options", &choices, selected));
				// Under the answers, so moving through them moves none.
				if let Kind::One(options) | Kind::Many { options, .. } = &field.kind
					&& let Some(preview) = options.get(field.selected).and_then(|o| o.preview.as_ref())
				{
					col = col.child(
						ui::md(preview.as_str())
							.key("preview")
							.role("omp.ask.preview"),
					);
				}
			}
			col
		};
		if (self.submitted || field.touched)
			&& let Some(problem) = field.problem()
		{
			col = col.child(
				ui::text(problem)
					.key("error")
					.role("omp.ask.error")
					.tone("error")
					.wrap("word"),
			);
		}
		col.into()
	}

	/// The Review tab: how many questions have no answer, then each with its
	/// own.
	fn review_nodes(&self) -> Vec<Node<Msg>> {
		let mut left = 0_usize;
		let mut answers = ui::kv().key("answers").role("omp.ask.answers");
		for i in self.questions() {
			let (said, note) = self.said(i);
			let mut value = if let Some(said) = said {
				vec![ui::span(said)]
			} else {
				left += 1;
				let none = stencil_i18n::tr!("overlays_ask.unanswered").into_owned();
				vec![ui::span(none).style("warning")]
			};
			if let Some(note) = note {
				value.push(ui::span("  ✎ ").style("dim"));
				value.push(ui::span(note.replace('\n', " ")).style("em"));
			}
			answers = answers.item(tab_title(&self.fields[i].label), value);
		}
		let mut nodes: Vec<Node<Msg>> = Vec::new();
		if left > 0 {
			nodes.push(
				ui::text(vec![
					ui::span(stencil_i18n::tr!("overlays_ask.count_unanswered", count = left))
						.style("warning"),
					ui::span(stencil_i18n::tr!("overlays_ask.submit_sends_the_rest").into_owned()),
				])
				.key("notice")
				.role("omp.ask.notice")
				.into(),
			);
		}
		nodes.push(answers.into());
		nodes
	}

	/// The field a choice row's item id names, its row highlighted and the
	/// field taking the keys.
	fn row(&mut self, item: &str) -> Option<(&mut Field, usize)> {
		let i = Self::field_of(item)?;
		let r = item_key(item).parse().ok()?;
		let field = self.fields.get_mut(i)?;
		self.at = i;
		field.selected = r;
		Some((field, r))
	}
}

impl Overlay for Ask {
	fn key(&self) -> &str {
		&self.key
	}

	fn docked(&self) -> bool {
		true
	}

	fn focus(&self, id: &str) -> Option<String> {
		if let Some(draft) = &self.draft {
			return Some(format!("{id}.body.f{}.draft.input", draft.field));
		}
		if self.review {
			return None;
		}
		let field = self.fields.get(self.at)?;
		let at = self.at;
		if field.typed() {
			Some(format!("{id}.body.f{at}.input"))
		} else {
			// Focus reveals this row even when the whole form, not the list,
			// scrolls.
			(field.selected < field.count())
				.then(|| format!("{id}.body.f{at}.options.{}", field.selected))
		}
	}

	fn node(&self, id: &str) -> Node<Msg> {
		let (decline, decline_label) = match self.reply {
			Reply::Elicitation => ("decline", stencil_i18n::tr!("overlays_ask.decline").into_owned()),
			Reply::Cursor => ("skip", stencil_i18n::tr!("overlays_ask.skip").into_owned()),
		};
		let decline = Button {
			act:     decline,
			label:   &decline_label,
			keys:    &["ctrl+d"],
			hint:    "ctrl+d",
			primary: false,
		};
		if self.aside {
			let kind = stencil_i18n::tr!("overlays_ask.question");
			let parked =
				parked_node(&self.key, "omp.overlay.ask.parked", &kind, self.title(), &decline);
			return self.told(parked).into();
		}
		let steps = self.steps();
		let shown = self.in_view(&steps);
		let last = self.review || steps.is_empty();
		let mut body =
			ui::col()
				.role("omp.ask.form")
				.key("body")
				.children(self.asker.as_deref().map(|asker| {
					ui::text(asker)
						.key("asker")
						.role("omp.ask.from")
						.tone("muted")
				}));
		body = if self.review {
			body.children(self.review_nodes())
		} else {
			body
				.child(
					ui::md(self.title())
						.key("question")
						.role("omp.ask.question"),
				)
				.children(shown.map(|i| self.field_node(id, i, &self.fields[i])))
		};
		if self.lent {
			body = body.child(
				ui::text(stencil_i18n::tr!("overlays_ask.a_message_skips").into_owned())
					.key("skips")
					.role("omp.ask.notice")
					.tone("warning"),
			);
		}
		let mut sheet = ui::col().key(self.key.as_str()).role("omp.overlay.ask");
		if !steps.is_empty() {
			sheet = sheet.child(self.head(&steps));
		}
		let sheet = sheet.child(body);
		if self.draft.is_some() {
			let (cancel, save) =
				(stencil_i18n::tr!("overlays_ask.cancel"), stencil_i18n::tr!("overlays_ask.save"));
			let buttons = [("cancel-note", &cancel, "escape"), ("save-note", &save, "enter")];
			let buttons = buttons.map(|(act, label, key)| (act, label, [key], key));
			let buttons: Vec<Button<'_>> = buttons
				.iter()
				.map(|(act, label, keys, hint)| Button {
					act,
					label,
					keys,
					hint,
					primary: *act == "save-note",
				})
				.collect();
			return self
				.told(sheet.child(actions_row(&self.key, &buttons)))
				.into();
		}
		let hint = if self.fields.len() > 1 && !self.review {
			stencil_i18n::tr!("overlays_ask.enter_tab_next_field").into_owned()
		} else {
			"enter".to_owned()
		};
		let (submit, submit_label) = if last {
			("submit", stencil_i18n::tr!("overlays_ask.submit"))
		} else {
			("next", stencil_i18n::tr!("overlays_ask.next"))
		};
		let note = stencil_i18n::tr!("overlays_ask.note");
		let takes_note = !self.review
			&& self
				.fields
				.get(self.at)
				.is_some_and(|field| field.notes != Notes::None);
		let mut buttons = Vec::with_capacity(3);
		if takes_note {
			buttons.push(Button {
				act:     "note",
				label:   &note,
				keys:    &["n"],
				hint:    "n",
				primary: false,
			});
		}
		buttons.push(decline);
		buttons.push(Button {
			act:     submit,
			label:   &submit_label,
			keys:    &["enter"],
			hint:    &hint,
			primary: true,
		});
		self
			.told(sheet.child(actions_after(Some(hide_button(&self.key)), &self.key, &buttons)))
			.into()
	}

	fn parked(&self) -> bool {
		self.aside
	}

	fn resume(&mut self) {
		self.aside = false;
	}

	fn lent(&mut self, lent: bool) {
		self.lent = lent;
	}

	fn skip(&self) -> Option<Effect> {
		Some(self.declining())
	}

	fn key_press(&mut self, key: &Key) -> Step {
		if let Some(draft) = &mut self.draft {
			if key.is("escape") {
				self.draft = None;
			} else if draft.text.key(key) == KeyResult::Submit {
				self.save_note();
			}
			return Step::Stay;
		}
		let count = self.fields.len();
		if key.is("escape") {
			return self.cancel();
		}
		if key.is("ctrl+d") {
			return self.decline();
		}
		if key.is("alt+h") {
			self.aside = true;
			return Step::Stay;
		}
		if count == 0 {
			return if key.is("enter") {
				self.submit()
			} else {
				Step::Stay
			};
		}
		if key.is("tab") || key.is("shift+tab") {
			self.step_by(key.shift);
			return Step::Stay;
		}
		if self.review {
			return if key.is("enter") {
				self.submit()
			} else {
				Step::Stay
			};
		}
		let field = &mut self.fields[self.at];
		if field.typed() {
			if key.is("up") || key.is("down") {
				self.at = if key.is("up") {
					(self.at + count - 1) % count
				} else {
					(self.at + 1) % count
				};
				return Step::Stay;
			}
			return match field.text.key(key) {
				KeyResult::Submit => self.advance(),
				KeyResult::Handled => {
					self.typed_in(self.at);
					Step::Stay
				},
				KeyResult::Ignored => Step::Stay,
			};
		}
		let rows = field.count();
		if let Some(to) = moved(key, field.selected, rows) {
			field.selected = to;
		} else if let Some(r) = digit(key, rows) {
			field.activate(r);
		} else if key.is("space") {
			let selected = field.selected;
			field.activate(selected);
		} else if key.is("enter") {
			return self.advance();
		} else if key.is("n") {
			self.write_note();
		}
		Step::Stay
	}

	fn paste(&mut self, text: &str) -> bool {
		if let Some(draft) = &mut self.draft {
			draft
				.text
				.splice(draft.text.cursor, draft.text.cursor, text);
			return true;
		}
		let Some(field) = self.fields.get_mut(self.at).filter(|f| f.typed()) else {
			return false;
		};
		let at = field.text.cursor;
		field.text.splice(at, at, text);
		self.typed_in(self.at);
		true
	}

	fn action(&mut self, action: Action) -> Step {
		match action {
			Action::Act(act) => match act.as_str() {
				"submit" => self.submit(),
				// The next question, this one's answer left as it is: only a key
				// picks the highlighted row.
				"next" => {
					let end = self.in_view(&self.steps()).end;
					if end < self.fields.len() {
						self.go_to(end);
					} else {
						self.review = true;
					}
					Step::Stay
				},
				"decline" | "skip" => self.decline(),
				act => {
					match act {
						"note" => self.write_note(),
						"save-note" => self.save_note(),
						"cancel-note" => self.draft = None,
						"hide" => self.aside = true,
						"show" => self.aside = false,
						_ => {},
					}
					Step::Stay
				},
			},
			Action::Answer(answers) => self.answer(&answers),
			Action::Edit(edit) => {
				if let Some(draft) = &mut self.draft {
					draft.text.edit(&edit);
				} else if let Some(i) = Self::field_of(&edit.id)
					&& let Some(field) = self.fields.get_mut(i)
				{
					self.at = i;
					field.text.edit(&edit);
					self.typed_in(i);
				}
				Step::Stay
			},
			Action::Undo => {
				if let Some(draft) = &mut self.draft {
					draft.text.undo();
				} else if let Some(field) = self.fields.get_mut(self.at) {
					field.text.undo();
				}
				Step::Stay
			},
			Action::Focus(key) => {
				if key == REVIEW {
					self.review = true;
					self.draft = None;
				} else if let Some(i) = Self::field_of(&key)
					// A focus event can still name a field from the previous Ask.
					&& i < self.fields.len()
				{
					self.go_to(i);
				}
				Step::Stay
			},
			Action::Select(item) => {
				if let Some((field, r)) = self.row(&item) {
					field.activate(r);
				}
				Step::Stay
			},
			// The double click's two clicks picked the row already (a
			// checkbox flipped and back, as anywhere else).
			Action::Activate(item) => {
				self.row(&item);
				Step::Stay
			},
			_ => Step::Stay,
		}
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;
	use crate::view::tools::testkit::all;

	/// The sheet for a form request with `schema`.
	fn form(schema: Value) -> Ask {
		let form: acp::ElicitationFormMode = serde_json::from_value(json!({
			"sessionId": "s1",
			"requestedSchema": schema,
		}))
		.expect("a valid form");
		Ask::new(json!(7), "Questions".into(), &form)
	}

	/// The heading and the field titles on the sheet, in order.
	fn titles(ask: &Ask) -> Vec<String> {
		let sheet = ask.node("dock.composer.dialog.ask");
		let heading = all(&sheet, "md")
			.into_iter()
			.filter_map(|node| node.props().get("text")?.as_str().map(str::to_owned));
		let labels = all(&sheet, "text")
			.into_iter()
			.filter(|node| {
				node
					.props()
					.get("role")
					.is_some_and(|role| role == "omp.ask.heading" || role == "omp.ask.label")
			})
			.filter_map(|node| node.props()["spans"][0]["t"].as_str().map(str::to_owned));
		heading.chain(labels).collect()
	}

	/// The sheet codex-acp's async questions open: `message` over a choice
	/// with its note, and `more`.
	fn codex_async(message: &str, more: Option<Value>) -> Ask {
		let mut properties = json!({
			"question_0": {"type": "string", "title": "Which environment?", "oneOf": [
				{"const": "Staging", "title": "Staging"},
				{"const": "None of the above", "title": "None of the above"},
			], "_meta": {"codex": {"isOther": true}}},
			"question_0_note": {"type": "string", "title": "Additional answer or note", "_meta": {"codex": {"questionId": "question_0", "role": "user_note"}}},
		});
		if let Some(more) = more {
			properties["question_1"] = more;
		}
		let form: acp::ElicitationFormMode = serde_json::from_value(json!({
			"sessionId": "s1",
			"requestedSchema": {"type": "object", "properties": properties},
		}))
		.expect("a valid form");
		Ask::new(json!(7), message.into(), &form)
	}

	#[test]
	fn a_heading_that_asks_the_first_question_is_its_title() {
		const NOTE: &str = "Additional answer or note";
		assert_eq!(titles(&codex_async("Which environment?", None)), ["Which environment?", NOTE]);
		assert_eq!(titles(&codex_async(" Which environment?\n", None))[1..], [NOTE]);

		// Several come one at a time, each its sheet's title.
		let second = json!({"type": "string", "title": "Anything else?"});
		let mut batch = codex_async("Which environment? (+1 more)", Some(second));
		assert_eq!(titles(&batch), ["Which environment?", NOTE]);
		batch.action(Action::Focus("f2".into()));
		assert_eq!(titles(&batch), ["Anything else?"]);
	}

	#[test]
	fn a_heading_that_asks_something_else_leaves_every_title() {
		const NOTE: &str = "Additional answer or note";
		for message in
			["Codex has a question", "Which environment? Pick one", "Which environment? (+4 more)"]
		{
			assert_eq!(titles(&codex_async(message, None)), [message, "Which environment?", NOTE]);
		}
		// Another question's title is not this one's.
		let second = Some(json!({"type": "string", "title": "Anything else?"}));
		assert_eq!(titles(&codex_async("Anything else?", second)), [
			"Anything else?",
			"Which environment?",
			NOTE
		]);
	}

	/// A key that types `c`.
	fn typed(c: &str) -> Key {
		Key { name: c.to_owned(), text: Some(c.to_owned()), ..Key::default() }
	}

	/// Types `text` into the focused field.
	fn type_text(ask: &mut Ask, text: &str) {
		for c in text.chars() {
			ask.key_press(&typed(&c.to_string()));
		}
	}

	/// The problem of a one-field form with property `schema` answered
	/// `text`.
	fn problem(schema: Value, text: &str) -> Option<String> {
		let mut ask = form(json!({"type": "object", "properties": {"x": schema}}));
		ask.fields[0].text.set(text, None);
		ask.fields[0].problem()
	}

	#[test]
	fn typed_constraints() {
		let table: &[(Value, &str, bool)] = &[
			(json!({"type": "string", "minLength": 3}), "ab", false),
			(json!({"type": "string", "minLength": 3}), "abc", true),
			(json!({"type": "string", "maxLength": 3}), "abcd", false),
			// Characters, not bytes.
			(json!({"type": "string", "maxLength": 3}), "äöü", true),
			(json!({"type": "string", "pattern": "^[a-z]+$"}), "abc", true),
			(json!({"type": "string", "pattern": "^[a-z]+$"}), "abc1", false),
			// Unanchored, as JSON Schema searches.
			(json!({"type": "string", "pattern": "[0-9]"}), "ab1c", true),
			// An invalid pattern is no constraint.
			(json!({"type": "string", "pattern": "(["}), "anything", true),
			// Lookaround `regex` refuses falls back to Oniguruma.
			(json!({"type": "string", "pattern": "^(?!admin$).+$"}), "admin", false),
			(json!({"type": "string", "pattern": "^(?!admin$).+$"}), "administrator", true),
			(json!({"type": "string", "pattern": "(?<=@)example\\.com"}), "me@example.com", true),
			(json!({"type": "string", "pattern": "(?<=@)example\\.com"}), "example.com", false),
			// Backreferences, named the ES2018 way.
			(json!({"type": "string", "pattern": "^(?<c>.)\\k<c>$"}), "aa", true),
			(json!({"type": "string", "pattern": "^(?<c>.)\\k<c>$"}), "ab", false),
			(json!({"type": "string", "format": "email"}), "a@b.co", true),
			(json!({"type": "string", "format": "email"}), "a@b", false),
			(json!({"type": "string", "format": "email"}), "a b@c.de", false),
			(json!({"type": "string", "format": "uri"}), "https://x.dev/a", true),
			(json!({"type": "string", "format": "uri"}), "x.dev", false),
			(json!({"type": "string", "format": "date"}), "2024-02-29", true),
			(json!({"type": "string", "format": "date"}), "2023-02-29", false),
			(json!({"type": "string", "format": "date"}), "2024-06-19T10:00:00Z", false),
			(json!({"type": "string", "format": "date-time"}), "2024-06-19T10:00:00Z", true),
			(json!({"type": "string", "format": "date-time"}), "2024-06-19T10:00:00+02:00", true),
			(json!({"type": "string", "format": "date-time"}), "2024-06-19", false),
			(json!({"type": "number", "minimum": 1.5}), "1.4", false),
			(json!({"type": "number", "maximum": 2}), "2", true),
			(json!({"type": "number"}), "two", false),
			(json!({"type": "integer", "minimum": 1, "maximum": 10}), "0", false),
			(json!({"type": "integer", "minimum": 1, "maximum": 10}), "10", true),
			(json!({"type": "integer", "minimum": 1, "maximum": 10}), "11", false),
			(json!({"type": "integer"}), "2.5", false),
			(json!({"type": "integer"}), "3.0", true),
			// An optional empty answer is omitted, never checked.
			(json!({"type": "string", "minLength": 3}), "", true),
		];
		for (schema, text, ok) in table {
			assert_eq!(problem(schema.clone(), text).is_none(), *ok, "{schema} with {text:?}");
		}
	}

	#[test]
	fn required_and_multiselect_bounds() {
		let mut ask = form(json!({
			"type": "object",
			"properties": {
				"tags": {"type": "array", "minItems": 2, "maxItems": 2, "items": {"type": "string", "enum": ["a", "b", "c"]}},
			},
			"required": ["tags"],
		}));
		assert!(
			ask.fields[0]
				.problem()
				.is_some_and(|p| p.contains("needs an answer"))
		);
		ask.fields[0].activate(0);
		assert!(
			ask.fields[0]
				.problem()
				.is_some_and(|p| p.contains("at least 2"))
		);
		ask.fields[0].activate(1);
		assert_eq!(ask.fields[0].problem(), None);
		ask.fields[0].activate(2);
		assert!(
			ask.fields[0]
				.problem()
				.is_some_and(|p| p.contains("at most 2"))
		);
	}

	#[test]
	fn submit_is_blocked_while_a_field_has_a_problem_and_errors_show_inline() {
		let mut ask = form(json!({
			"type": "object",
			"properties": {"name": {"type": "string", "minLength": 2}},
			"required": ["name"],
		}));
		type_text(&mut ask, "a");
		assert!(
			format!("{:?}", ask.node("dock.composer.dialog.ask")).contains("at least 2"),
			"shown as the user types"
		);
		assert!(matches!(ask.key_press(&Key::named("enter")), Step::Stay));
		type_text(&mut ask, "b");
		match ask.key_press(&Key::named("enter")) {
			Step::Finish(Effect::Elicitation { response, .. }) => {
				let response = serde_json::to_value(response).expect("serializable");
				assert_eq!(response["content"]["name"], "ab");
			},
			_ => panic!("a valid answer submits"),
		}
	}

	#[test]
	fn enum_descriptions_show_under_their_choice() {
		let ask = form(json!({
			"type": "object",
			"properties": {"pick": {"type": "string", "oneOf": [
				{"const": "a", "title": "Alpha", "description": "The first one"},
			]}},
		}));
		assert!(format!("{:?}", ask.node("dock.composer.dialog.ask")).contains("The first one"));
	}

	#[test]
	fn a_codex_secret_never_renders_its_text() {
		let mut ask = form(json!({
			"type": "object",
			"properties": {"token": {"type": "string", "title": "Token", "_meta": {"codex": {"isSecret": true}}}},
		}));
		type_text(&mut ask, "hunter2");
		assert_eq!(ask.fields[0].text.text, "hunter2");
		let node = format!("{:?}", ask.node("dock.composer.dialog.ask"));
		assert!(!node.contains("hunter2"));
		assert!(node.contains("•••••••"));
	}

	#[test]
	fn a_codex_other_note_follows_its_question() {
		let mut ask = form(json!({
			"type": "object",
			"properties": {
				"a_q": {"type": "string", "oneOf": [
					{"const": "Yes", "title": "Yes"},
					{"const": "None of the above", "title": "None of the above", "description": "Provide a different answer in the note field."},
				], "_meta": {"codex": {"isOther": true}}},
				"b": {"type": "string"},
				"z_note": {"type": "string", "title": "Additional answer or note", "_meta": {"codex": {"questionId": "a_q", "role": "user_note"}}},
			},
			"required": ["a_q", "b"],
		}));
		let names: Vec<&str> = ask.fields.iter().map(|f| f.name.as_str()).collect();
		assert_eq!(names, ["a_q", "z_note", "b"]);
		assert!(ask.fields[1].typed());
		ask.key_press(&Key::named("enter"));
		assert_eq!(ask.fields[ask.at].name, "z_note", "Enter visits a Codex note");
	}

	/// omp's form of choice `db`, its Other answer, and `more`.
	fn omp_ask(more: Option<Value>) -> Ask {
		let mut properties = json!({
			"db": {"type": "string", "title": "Store", "oneOf": [
				{"const": "sqlite", "title": "SQLite"},
				{"const": "pg", "title": "Postgres"},
			]},
			"db__other": {"type": "string", "title": "Store — Other", "description": "Your own answer instead"},
		});
		if let Some(more) = more {
			properties["more"] = more;
		}
		form(json!({"type": "object", "properties": properties}))
	}

	/// The content a submitted sheet accepts with.
	fn accepted(step: Step) -> Value {
		match step {
			Step::Finish(Effect::Elicitation { response, .. }) => {
				serde_json::to_value(response).expect("serializable")["content"].clone()
			},
			_ => panic!("the sheet submits"),
		}
	}

	#[test]
	fn stale_focus_keeps_typing_in_the_current_ask_field() {
		let mut ask = form(json!({
			"type": "object",
			"properties": {"city": {"type": "string"}, "country": {"type": "string"}},
		}));
		ask.action(Action::Focus("f1".into()));
		type_text(&mut ask, "Ja");
		ask.action(Action::Focus("f2".into()));
		type_text(&mut ask, "pan");
		assert_eq!(accepted(ask.key_press(&Key::named("enter"))), json!({"country": "Japan"}));
	}

	#[test]
	fn one_enter_answers_an_omp_question_past_its_other_answer() {
		let mut ask = omp_ask(None);
		ask.key_press(&Key::named("down"));
		assert_eq!(accepted(ask.key_press(&Key::named("enter"))), json!({"db": "pg"}));

		let mut ask = omp_ask(None);
		ask.key_press(&Key::named("tab"));
		type_text(&mut ask, "duckdb");
		assert_eq!(accepted(ask.key_press(&Key::named("enter"))), json!({"db__other": "duckdb"}));

		let mut ask = omp_ask(Some(json!({"type": "string"})));
		assert!(matches!(ask.key_press(&Key::named("enter")), Step::Stay));
		assert_eq!(ask.fields[ask.at].name, "more", "the next question, not the Other answer");
	}

	#[test]
	fn a_paste_goes_into_the_other_answer_not_past_a_choice() {
		let mut ask = omp_ask(None);
		assert!(!ask.paste("duckdb"), "the choice list takes no text");
		ask.key_press(&Key::named("tab"));
		assert!(ask.paste("duck"));
		type_text(&mut ask, "db");
		assert_eq!(accepted(ask.key_press(&Key::named("enter"))), json!({"db__other": "duckdb"}));
	}

	/// Cursor's two-question fixture.
	fn cursor_ask() -> Ask {
		Ask::cursor(json!(3), cursor::AskQuestion {
			tool_call_id: "tc1".into(),
			title:        Some("Pick".into()),
			questions:    vec![
				cursor::Question {
					id:             "q1".into(),
					prompt:         "Which db?".into(),
					options:        vec![
						cursor::Choice { id: "pg".into(), label: "Postgres".into() },
						cursor::Choice { id: "my".into(), label: "MySQL".into() },
					],
					allow_multiple: false,
				},
				cursor::Question {
					id:             "q2".into(),
					prompt:         "Which tools?".into(),
					options:        vec![
						cursor::Choice { id: "a".into(), label: "A".into() },
						cursor::Choice { id: "b".into(), label: "B".into() },
					],
					allow_multiple: true,
				},
			],
		})
	}

	/// The result a finished step answers with.
	fn respond(step: Step) -> Value {
		match step {
			Step::Finish(Effect::Respond { id, result }) => {
				assert_eq!(id, json!(3));
				result
			},
			_ => panic!("the sheet answers the request"),
		}
	}

	#[test]
	fn cursor_answers_from_keys() {
		let mut ask = cursor_ask();
		ask.key_press(&Key::named("down"));
		assert!(
			matches!(ask.key_press(&Key::named("enter")), Step::Stay),
			"Enter picks MySQL, next question"
		);
		ask.key_press(&Key::named("1"));
		ask.key_press(&Key::named("2"));
		assert!(matches!(ask.key_press(&Key::named("enter")), Step::Stay), "the Review tab first");
		let result = respond(ask.key_press(&Key::named("enter")));
		let expected = cursor::AskOutcome::Answered(vec![
			cursor::Answer { question_id: "q1".into(), option_ids: vec!["my".into()] },
			cursor::Answer { question_id: "q2".into(), option_ids: vec!["a".into(), "b".into()] },
		]);
		assert_eq!(result, expected.to_result());
	}

	#[test]
	fn moving_between_questions_moves_only_the_highlight() {
		fn highlighted(ask: &Ask) -> Vec<String> {
			all(&ask.node("dock.composer.dialog.ask"), "list")
				.into_iter()
				.filter_map(|node| node.props().get("selected")?.as_str().map(str::to_owned))
				.collect()
		}

		let mut ask = omp_ask(Some(json!({"type": "boolean"})));
		ask.key_press(&Key::named("2"));
		assert_eq!(highlighted(&ask), ["dock.composer.dialog.ask.body.f0.options.1"]);
		ask.key_press(&Key::named("tab"));
		assert!(highlighted(&ask).is_empty(), "Other has the keys");
		ask.key_press(&Key::named("tab"));
		assert_eq!(highlighted(&ask), ["dock.composer.dialog.ask.body.f2.options.0"]);
		ask.key_press(&Key::named("enter"));
		assert_eq!(accepted(ask.key_press(&Key::named("enter"))), json!({"db":"pg","more":true}));
	}

	#[test]
	fn a_recommendation_does_not_change_the_enum_value_sent_back() {
		let mut ask = form(json!({
			"type": "object",
			"properties": {"db": {"type": "string", "enum": ["(Recommended) SQLite", "Postgres"]}},
		}));
		let sheet = ask.node("dock.composer.dialog.ask");
		let option = all(&sheet, "item")
			.into_iter()
			.find(|node| node.props().contains_key("value"))
			.expect("recommended choice");
		assert_eq!(option.props()["label"][0]["t"], "SQLite");
		assert_eq!(
			accepted(ask.key_press(&Key::named("enter"))),
			json!({"db": "(Recommended) SQLite"})
		);
	}

	#[test]
	fn clicks_answer_without_keys() {
		let mut ask = cursor_ask();
		let click = |ask: &mut Ask, row: &str| {
			ask.action(Action::Select(format!("dock.composer.dialog.ask.body.{row}")));
		};
		click(&mut ask, "f0.options.1");
		click(&mut ask, "f1.options.0");
		click(&mut ask, "f1.options.1");
		click(&mut ask, "f1.options.0");
		// A double click on a checkbox: two clicks, then `activate`.
		click(&mut ask, "f1.options.1");
		click(&mut ask, "f1.options.1");
		ask.action(Action::Activate("dock.composer.dialog.ask.body.f1.options.1".into()));
		let result = respond(ask.action(Action::Act("submit".into())));
		let expected = cursor::AskOutcome::Answered(vec![
			cursor::Answer { question_id: "q1".into(), option_ids: vec!["my".into()] },
			cursor::Answer { question_id: "q2".into(), option_ids: vec!["b".into()] },
		]);
		assert_eq!(result, expected.to_result());
	}

	/// The sheet's tabs as `(id, title)`, and the active one.
	fn tabs(ask: &Ask) -> Option<(Vec<(String, String)>, String)> {
		let sheet = ask.node("dock.composer.dialog.ask");
		let tabs = all(&sheet, "tabs").into_iter().next()?;
		let items = tabs.props()["items"].as_array().expect("tabs").clone();
		let title = |label: &Value| {
			let spans = label.as_array().expect("spans");
			spans
				.iter()
				.filter_map(|s| s["t"].as_str())
				.collect::<String>()
		};
		let items = items
			.iter()
			.map(|t| (t["id"].as_str().expect("an id").to_owned(), title(&t["label"])))
			.collect();
		Some((items, tabs.props()["active"].as_str().expect("active").to_owned()))
	}

	/// The questions on screen.
	fn questions(ask: &Ask) -> usize {
		let sheet = ask.node("dock.composer.dialog.ask");
		all(&sheet, "col")
			.into_iter()
			.filter(|n| n.props().get("role").and_then(Value::as_str) == Some("omp.ask.field"))
			.count()
	}

	#[test]
	fn several_questions_come_one_at_a_time_under_their_tabs() {
		let mut ask = cursor_ask();
		let titles = |a: &str, b: &str| {
			vec![("f0".into(), a.into()), ("f1".into(), b.into()), ("review".into(), "Review".into())]
		};
		assert_eq!(tabs(&ask), Some((titles("Which db?", "Which tools?"), "f0".into())));
		assert_eq!(questions(&ask), 1);

		// Next leaves the question open: it picks no row the user did not.
		assert!(matches!(ask.action(Action::Act("next".into())), Step::Stay));
		assert_eq!(tabs(&ask), Some((titles("Which db?", "Which tools?"), "f1".into())));
		// A tab goes back, and Enter picks and moves on.
		ask.action(Action::Focus("f0".into()));
		ask.key_press(&Key::named("enter"));
		assert_eq!(tabs(&ask), Some((titles("✓ Which db?", "Which tools?"), "f1".into())));
		ask.key_press(&Key::named("1"));
		// Every answer once more before they go.
		assert!(matches!(ask.key_press(&Key::named("enter")), Step::Stay));
		assert_eq!(tabs(&ask).expect("tabs").1, "review");
		let sheet = ask.node("dock.composer.dialog.ask");
		let answers = &all(&sheet, "kv")[0].props()["items"];
		assert_eq!(answers[0]["v"][0]["t"], "Postgres");
		assert_eq!(answers[1]["v"][0]["t"], "A");
		let expected = cursor::AskOutcome::Answered(vec![
			cursor::Answer { question_id: "q1".into(), option_ids: vec!["pg".into()] },
			cursor::Answer { question_id: "q2".into(), option_ids: vec!["a".into()] },
		]);
		assert_eq!(respond(ask.key_press(&Key::named("enter"))), expected.to_result());
	}

	#[test]
	fn a_problem_brings_its_question_back() {
		let mut ask = form(json!({
			"type": "object",
			"properties": {
				"a": {"type": "string", "enum": ["x", "y"]},
				"b": {"type": "string", "enum": ["x", "y"]},
			},
			"required": ["a", "b"],
		}));
		ask.action(Action::Act("next".into()));
		ask.key_press(&Key::named("1"));
		ask.key_press(&Key::named("enter"));
		let review = format!("{:?}", ask.node("dock.composer.dialog.ask"));
		assert!(review.contains("1 unanswered"), "{review}");
		assert!(matches!(ask.key_press(&Key::named("enter")), Step::Stay));
		assert_eq!(tabs(&ask).expect("tabs").1, "f0");
		assert!(format!("{:?}", ask.node("dock.composer.dialog.ask")).contains("needs an answer"));
	}

	#[test]
	fn an_other_answer_checks_its_question_and_shares_its_tab() {
		let mut ask = omp_ask(Some(json!({"type": "string", "title": "Anything else"})));
		ask.key_press(&Key::named("tab"));
		type_text(&mut ask, "duckdb");
		let (items, active) = tabs(&ask).expect("tabs");
		assert_eq!(items, [
			("f0".into(), "✓ Store".into()),
			("f2".into(), "Anything else".into()),
			("review".into(), "Review".into())
		]);
		assert_eq!(active, "f0", "the Other answer is on its question's step");
	}

	#[test]
	fn one_question_or_a_form_to_type_into_has_no_tabs() {
		assert_eq!(tabs(&omp_ask(None)), None);
		let ask = form(json!({"type": "object", "properties": {
			"host": {"type": "string"},
			"port": {"type": "integer"},
			"tls": {"type": "boolean"},
		}}));
		assert_eq!(tabs(&ask), None);
		assert_eq!(questions(&ask), 3);
	}

	#[test]
	fn a_long_question_is_cut_in_its_tab_at_a_character() {
		assert_eq!(tab_title("Which db?\nPick one."), "Which db?");
		assert_eq!(
			tab_title("Replay buffer: what should a frame keep?"),
			"Replay buffer: what should…"
		);
		let long = "é".repeat(TAB_CHARS);
		assert_eq!(tab_title(&long), long);
		assert_eq!(tab_title(&format!("{long}é")).chars().count(), TAB_CHARS);
	}

	#[test]
	fn cursor_skip_and_cancel() {
		let mut ask = cursor_ask();
		assert_eq!(
			respond(ask.key_press(&Key { name: "d".into(), ctrl: true, ..Key::default() })),
			cursor::AskOutcome::Skipped(None).to_result()
		);
		let mut ask = cursor_ask();
		assert_eq!(
			respond(ask.action(Action::Act("skip".into()))),
			cursor::AskOutcome::Skipped(None).to_result()
		);
		let mut ask = cursor_ask();
		assert_eq!(
			respond(ask.key_press(&Key::named("escape"))),
			cursor::AskOutcome::Cancelled.to_result()
		);
	}

	/// Claude Code's form: a single choice with previews and its free text,
	/// then a multiple choice with its own.
	fn claude_ask() -> Ask {
		let option = |label: &str, preview: &str| json!({"const": label, "title": label, "_meta": {"_claude/askUserQuestionOption": {"preview": preview}}});
		let form: acp::ElicitationFormMode = serde_json::from_value(json!({
			"sessionId": "s1",
			"requestedSchema": {"type": "object", "properties": {
				"question_0": {"type": "string", "title": "Layout", "description": "Which layout?",
					"oneOf": [option("Stacked", "+--+\n|A |\n+--+"), option("Side by side", "<b>B</b><script>x()</script>")]},
				"question_0_custom": {"type": "string", "title": "Other", "description": "Type your own answer."},
				"question_1": {"type": "array", "title": "Extras", "description": "Which extras?",
					"items": {"anyOf": [{"const": "Tests", "title": "Tests"}, {"const": "Lint", "title": "Lint"}]}},
				"question_1_custom": {"type": "string", "title": "Other", "description": "Add your own."},
			}},
		}))
		.expect("a valid form");
		Ask::new(json!(7), CLAUDE_MESSAGE.into(), &form)
	}

	/// The Markdown nodes on screen with `role`.
	fn texts(ask: &Ask, role: &str) -> Vec<String> {
		all(&ask.node("dock.composer.dialog.ask"), "md")
			.into_iter()
			.filter(|md| md.props().get("role").and_then(Value::as_str) == Some(role))
			.map(|md| md.props()["text"].as_str().expect("a text").to_owned())
			.collect()
	}

	#[test]
	fn the_highlighted_answer_shows_its_preview_and_the_question_is_the_title() {
		let mut ask = claude_ask();
		assert_eq!(texts(&ask, "omp.ask.question"), ["Which layout?"]);
		assert_eq!(texts(&ask, "omp.ask.preview"), ["```\n+--+\n|A |\n+--+\n```"]);
		ask.key_press(&Key::named("down"));
		assert_eq!(texts(&ask, "omp.ask.preview"), ["**B**"]);
	}

	#[test]
	fn a_note_goes_beside_the_pick_and_an_own_answer_replaces_it() {
		let finish = |ask: &mut Ask| {
			ask.action(Action::Focus(REVIEW.into()));
			accepted(ask.key_press(&Key::named("enter")))
		};
		// Writing a note picks the answer it is on.
		let mut ask = claude_ask();
		ask.key_press(&Key::named("down"));
		ask.key_press(&typed("n"));
		type_text(&mut ask, "below 80 columns");
		ask.key_press(&Key::named("enter"));
		assert_eq!(
			finish(&mut ask),
			json!({"question_0": "Side by side", "question_0_custom": "below 80 columns"})
		);

		// A pick made after typing counts, without the text as its note.
		let mut ask = claude_ask();
		ask.key_press(&Key::named("1"));
		ask.key_press(&Key::named("tab"));
		type_text(&mut ask, "grid");
		assert_eq!(finish(&mut ask), json!({"question_0_custom": "grid"}));
		let mut ask = claude_ask();
		ask.key_press(&Key::named("tab"));
		type_text(&mut ask, "grid");
		ask.key_press(&Key { shift: true, ..Key::named("tab") });
		ask.action(Action::Select("dock.composer.dialog.ask.body.f0.options.0".into()));
		// Beside several picks the text is one more answer.
		ask.action(Action::Select("dock.composer.dialog.ask.body.f2.options.0".into()));
		ask.action(Action::Focus("f3".into()));
		type_text(&mut ask, "docs");
		assert_eq!(
			finish(&mut ask),
			json!({"question_0": "Stacked", "question_1": ["Tests"], "question_1_custom": "docs"})
		);
	}

	#[test]
	fn an_agent_that_reads_any_text_gets_the_note_in_the_answer() {
		let schema = json!({"type": "object", "properties": {
			"db": {"type": "string", "title": "Which one?", "oneOf": [{"const": "pg", "title": "pg"}]},
		}});
		let mut ask = form(schema.clone()).taking_any_text();
		ask.key_press(&typed("n"));
		type_text(&mut ask, "16 or later");
		ask.key_press(&Key::named("enter"));
		assert_eq!(accepted(ask.key_press(&Key::named("enter"))), json!({"db": "pg — 16 or later"}));
		let mut ask = form(schema).taking_any_text();
		ask.key_press(&Key::named("tab"));
		type_text(&mut ask, "sqlite");
		assert_eq!(accepted(ask.key_press(&Key::named("enter"))), json!({"db": "sqlite"}));
	}

	#[test]
	fn a_record_of_the_answers_never_holds_a_secret() {
		let mut ask = form(json!({"type": "object", "properties": {
			"token": {"type": "string", "title": "Token", "_meta": {"codex": {"isSecret": true}}},
		}}));
		type_text(&mut ask, "hunter2");
		let Step::Finish(Effect::Elicitation { asked: Some(asked), .. }) =
			ask.key_press(&Key::named("enter"))
		else {
			panic!("a recorded answer");
		};
		assert_eq!(asked["answers"]["Token"], "•••••••");
	}
}
