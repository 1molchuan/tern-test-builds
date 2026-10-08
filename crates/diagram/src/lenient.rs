//! Repairs for sequence diagrams mermaid rejects although their intent is
//! plain.
//!
//! Mermaid's sequence lexer matches keywords, ignoring case, before
//! participant ids. A participant called `Box`, `End User` or `Note` can be
//! declared but not addressed: `App->>Box: …` and `Note over API,Box: …` are
//! parse errors in mermaid 11.16 and merman alike. [`repair`] renames such ids
//! to keyword-free ones and keeps the names as labels:
//!
//! ```text
//! participant Box as cloud box          participant _Box as cloud box
//! App->>Box: poll                  →    App->>_Box: poll
//! App->>End User: done                  participant _End_User as End User
//!                                       App->>_End_User: done
//! ```

use std::{fmt::Write, iter, ops::Range};

use rustc_hash::{FxHashMap, FxHashSet};

use crate::{Edit, apply_edits};

/// Words mermaid's sequence lexer takes for keywords where a participant id
/// belongs: merman-core's `initial_keyword_precedes_actor`, its menu keywords
/// and the line keywords `title`, `accTitle` and `accDescr`.
const KEYWORDS: &[&str] = &[
	"sequenceDiagram",
	"participant",
	"actor",
	"create",
	"destroy",
	"box",
	"loop",
	"rect",
	"opt",
	"alt",
	"else",
	"par",
	"par_over",
	"and",
	"critical",
	"option",
	"break",
	"end",
	"note",
	"autonumber",
	"off",
	"activate",
	"deactivate",
	"over",
	"links",
	"link",
	"properties",
	"details",
	"title",
	"accTitle",
	"accDescr",
];

/// Note placements, which mermaid matches as a prefix even inside a word.
const PLACEMENTS: &[&str] = &["left of", "right of"];

/// Message arrows in the order merman-core's `signal_type_at` tries them.
const ARROWS: &[&str] = &[
	r"--|\", r"--|/", r"--\\", r"--//", r"/|--", r"\|--", r"//--", r"\\--", r"-|\", r"-|/", r"-\\",
	r"-//", r"/|-", r"\|-", r"//-", r"\\-", "<<-->>", "<<->>", "-->>", "->>", "-->", "->", "--x",
	"-x", "--)", "-)",
];

/// How a statement mentions a participant.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
	/// A `participant`/`actor` declaration; `alias_at` is where ` as <id>`
	/// keeps the id as its label when it has no alias of its own.
	Declare { alias_at: Option<usize> },
	/// A message, note or link menu, which adds the participant when new.
	Use,
	/// `activate`, `deactivate` or `destroy`, which only refer to it.
	Refer,
}

/// A participant id as written in the source.
struct Ref<'a> {
	id:   &'a str,
	at:   Range<usize>,
	role: Role,
}

impl<'a> Ref<'a> {
	fn new(source: &'a str, at: Range<usize>, role: Role) -> Self {
		Self { id: &source[at.clone()], at, role }
	}
}

/// One statement's participant mentions, in source order.
struct Statement<'a> {
	/// Byte offset of its first character, where declarations it needs go.
	start:          usize,
	refs:           Vec<Ref<'a>>,
	/// A message whose sender mermaid reads as a keyword (`Box->>App: …`),
	/// which could also be that keyword's statement (`box …`).
	keyword_sender: bool,
}

/// `source` with every sequence diagram participant id mermaid reads as a
/// keyword renamed and its name kept as the label; `None` when `source` is no
/// sequence diagram or has no such id.
///
/// Participants keep their order: one first added by a message or note gets
/// its declaration right before that statement, as do the participants that
/// statement adds before it.
pub fn repair(source: &str) -> Option<String> {
	let mut statements = statements(source, body_start(source)?);
	// A keyword-led message is taken for one only when the diagram names its
	// sender elsewhere, so `box`, `loop` or `alt` labels that hold an arrow
	// stay as written.
	let named: FxHashSet<&str> = statements
		.iter()
		.filter(|statement| !statement.keyword_sender)
		.flat_map(|statement| statement.refs.iter().map(|mention| mention.id))
		.collect();
	statements.retain(|statement| {
		!statement.keyword_sender
			|| statement
				.refs
				.first()
				.is_some_and(|sender| named.contains(sender.id))
	});

	let renamed = renamed(&statements);
	if renamed.is_empty() {
		return None;
	}
	let mut taken: FxHashSet<String> = statements
		.iter()
		.flat_map(|statement| &statement.refs)
		.map(|mention| mention.id.to_owned())
		.collect();
	let names: FxHashMap<&str, String> = renamed
		.into_iter()
		.map(|id| (id, fresh_id(id, &mut taken)))
		.collect();

	let mut edits = Vec::new();
	let mut seen = FxHashSet::default();
	for statement in &statements {
		let mut declarations = String::new();
		for mention in &statement.refs {
			let added = mention.role != Role::Refer && seen.insert(mention.id);
			let Some(name) = names.get(mention.id) else {
				continue;
			};
			edits.push(Edit { at: mention.at.clone(), text: name.clone() });
			match mention.role {
				Role::Declare { alias_at: Some(at) } => {
					edits.push(Edit { at: at..at, text: format!(" as {}", mention.id) });
				},
				Role::Use if added => {
					let _ = writeln!(declarations, "participant {name} as {}", mention.id);
				},
				_ => {},
			}
		}
		if !declarations.is_empty() {
			edits.push(Edit { at: statement.start..statement.start, text: declarations });
		}
	}
	let mut repaired = source.to_owned();
	apply_edits(&mut repaired, edits);
	Some(repaired)
}

/// Ids to rename, in order of first mention: those mermaid reads as keywords,
/// plus the participants a statement adds before one of those, whose
/// declarations then go before that statement in the same order.
fn renamed<'a>(statements: &[Statement<'a>]) -> Vec<&'a str> {
	let mut renamed: Vec<&str> = Vec::new();
	let mut seen = FxHashSet::default();
	for statement in statements {
		let mut added = Vec::new();
		for mention in &statement.refs {
			if keyword_led(mention.id) && !renamed.contains(&mention.id) {
				renamed.push(mention.id);
			}
			if mention.role != Role::Refer && seen.insert(mention.id) {
				added.push(mention);
			}
		}
		let last = added
			.iter()
			.rposition(|mention| mention.role == Role::Use && keyword_led(mention.id));
		if let Some(last) = last {
			for mention in &added[..=last] {
				if !renamed.contains(&mention.id) {
					renamed.push(mention.id);
				}
			}
		}
	}
	renamed
}

/// A keyword-free id for `id` that no participant uses: `_` and its letters
/// and digits, other characters as `_` (`End User` → `_End_User`).
fn fresh_id(id: &str, taken: &mut FxHashSet<String>) -> String {
	let base: String = iter::once('_')
		.chain(
			id.chars()
				.map(|c| if c.is_alphanumeric() { c } else { '_' }),
		)
		.collect();
	let mut name = base.clone();
	let mut n = 1;
	while !taken.insert(name.clone()) {
		n += 1;
		name = format!("{base}{n}");
	}
	name
}

/// Whether mermaid reads `id` as a keyword where a participant belongs.
fn keyword_led(id: &str) -> bool {
	KEYWORDS.iter().any(|word| starts_with_word(id, word))
		|| PLACEMENTS.iter().any(|placement| {
			id.get(..placement.len())
				.is_some_and(|head| head.eq_ignore_ascii_case(placement))
		})
}

/// Byte offset where the statements of the sequence diagram in `source`
/// begin: past front matter, comments and the `sequenceDiagram` header.
fn body_start(source: &str) -> Option<usize> {
	let mut offset = 0;
	let mut front_matter = false;
	for (index, line) in source.split_inclusive('\n').enumerate() {
		let start = offset;
		offset += line.len();
		let text = line.trim();
		if front_matter {
			front_matter = text != "---";
		} else if index == 0 && text == "---" {
			front_matter = true;
		} else if !text.is_empty() && !text.starts_with("%%") {
			let lead = line.len() - line.trim_start().len();
			return starts_with_word(&line[lead..], "sequenceDiagram")
				.then_some(start + lead + "sequenceDiagram".len());
		}
	}
	None
}

/// The statements from `body` on that mention participants: one per line or
/// `;`-separated part of one, skipping comments and `accDescr { … }` blocks.
fn statements(source: &str, body: usize) -> Vec<Statement<'_>> {
	let mut statements = Vec::new();
	let mut acc_descr = false;
	let mut line_start = body;
	for line in source[body..].split_inclusive('\n') {
		let start = line_start;
		line_start += line.len();
		if acc_descr {
			acc_descr = !line.contains('}');
			continue;
		}
		// `#` starts a comment wherever message and block text may hold it.
		let code = line.find(['#', '\n']).map_or(line, |end| &line[..end]);
		if code.trim_start().starts_with("%%") {
			continue;
		}
		let mut part_start = start;
		for part in code.split(';') {
			let at = part_start + (part.len() - part.trim_start().len());
			part_start += part.len() + 1;
			let text = part.trim();
			if text.is_empty() {
				continue;
			}
			if opens_acc_descr(text) {
				acc_descr = !text.contains('}');
				continue;
			}
			statements.extend(statement(source, at..at + text.len()));
		}
	}
	statements
}

/// Whether `text` opens a multi-line `accDescr { … }` block.
fn opens_acc_descr(text: &str) -> bool {
	let word = "accDescr";
	text
		.get(..word.len())
		.is_some_and(|head| head.eq_ignore_ascii_case(word))
		&& text[word.len()..].trim_start().starts_with('{')
}

/// The participants the trimmed statement `source[range]` mentions; `None`
/// when it mentions none.
fn statement(source: &str, range: Range<usize>) -> Option<Statement<'_>> {
	let Range { start, end } = range;
	let text = &source[range.clone()];
	let one = |refs| Some(Statement { start, refs, keyword_sender: false });

	let declared = keyword(text, "create").map_or(start, |n| start + n);
	let declaration_text = &source[declared..end];
	if let Some(n) =
		keyword(declaration_text, "participant").or_else(|| keyword(declaration_text, "actor"))
	{
		return one(vec![declaration(source, declared + n..end)?]);
	}
	if let Some(n) = keyword(text, "note")
		&& let Some(refs) = note(source, start + n..end)
	{
		return one(refs);
	}
	for word in ["activate", "deactivate", "destroy"] {
		if let Some(n) = keyword(text, word) {
			let at =
				id_until(source, start + n..end, |rest| rest.starts_with([',', ':', '<', '>', '@']))?;
			return one(vec![Ref::new(source, at, Role::Refer)]);
		}
	}
	for word in ["links", "link", "properties", "details"] {
		if let Some(n) = keyword(text, word)
			&& let Some(at) = labeled(source, start + n..end)
		{
			return one(vec![Ref::new(source, at, Role::Use)]);
		}
	}

	let refs = message(source, range)?;
	let keyword_sender = keyword_led(refs[0].id);
	Some(Statement { start, refs, keyword_sender })
}

/// The id of the declaration whose id starts `range`, and where its label
/// goes when it has no alias (after the id or its `@{ … }` config).
fn declaration(source: &str, range: Range<usize>) -> Option<Ref<'_>> {
	let text = &source[range.clone()];
	// As in mermaid, ` as ` ends the id only while the id has no whitespace.
	let mut spaced = false;
	let mut end = text.len();
	for (i, c) in text.char_indices() {
		if matches!(c, ',' | ':' | '<' | '>' | '@') {
			end = i;
			break;
		}
		if c.is_whitespace() {
			if !spaced && alias_follows(&text[i..]) {
				end = i;
				break;
			}
			spaced = true;
		}
	}
	let id = text[..end].trim_end();
	if id.is_empty() {
		return None;
	}
	let id_end = range.start + id.len();
	let after = &text[id.len()..];
	let (label_at, rest) = match after.trim_start().strip_prefix("@{") {
		Some(config) => {
			let close = config.find('}')?;
			(range.end - config.len() + close + 1, &config[close + 1..])
		},
		None => (id_end, after),
	};
	let alias_at = (!alias_follows(rest)).then_some(label_at);
	Some(Ref::new(source, range.start..id_end, Role::Declare { alias_at }))
}

/// Whether `text` is whitespace and then a declaration's `as <label>`.
fn alias_follows(text: &str) -> bool {
	let rest = text.trim_start();
	rest.len() < text.len() && keyword(rest, "as").is_some()
}

/// The participants of the note whose placement starts `range` (`left of A:
/// …`, `right of A: …`, `over A: …`, `over A,B: …`).
fn note(source: &str, range: Range<usize>) -> Option<Vec<Ref<'_>>> {
	let text = &source[range.clone()];
	let n = PLACEMENTS
		.iter()
		.chain(&["over"])
		.find_map(|placement| keyword(text, placement))?;
	let first = id_until(source, range.start + n..range.end, actor_stop)?;
	let rest = source[first.end..range.end].trim_start();
	let mut refs = vec![Ref::new(source, first, Role::Use)];
	match rest.strip_prefix(',') {
		Some(after) => {
			let second = labeled(source, range.end - after.len()..range.end)?;
			refs.push(Ref::new(source, second, Role::Use));
		},
		None if rest.starts_with(':') => {},
		None => return None,
	}
	Some(refs)
}

/// The sender and receiver of the message `source[range]` (`A->>B: …`,
/// `A->>+B: …`, `A()->>()B: …`).
fn message(source: &str, range: Range<usize>) -> Option<Vec<Ref<'_>>> {
	let from = id_until(source, range.clone(), actor_stop)?;
	let mut rest = source[from.end..range.end].trim_start();
	rest = rest.strip_prefix("()").map_or(rest, str::trim_start);
	rest = rest[arrow_at(rest)?.len()..].trim_start();
	rest = rest.strip_prefix(['+', '-']).map_or(rest, str::trim_start);
	rest = rest.strip_prefix("()").unwrap_or(rest);
	let to = labeled(source, range.end - rest.len()..range.end)?;
	Some(vec![Ref::new(source, from, Role::Use), Ref::new(source, to, Role::Use)])
}

/// The id starting `range` when a `:` and the statement's text follow it.
fn labeled(source: &str, range: Range<usize>) -> Option<Range<usize>> {
	let at = id_until(source, range.clone(), actor_stop)?;
	source[at.end..range.end]
		.trim_start()
		.starts_with(':')
		.then_some(at)
}

/// Where a participant id ends in a message, note or menu, as in mermaid.
fn actor_stop(rest: &str) -> bool {
	rest.starts_with([',', ':', '<', '>', '+', '/', '\\', '(', ')'])
		|| rest.starts_with("--")
		|| arrow_at(rest).is_some()
}

/// The message arrow `rest` starts with.
fn arrow_at(rest: &str) -> Option<&'static str> {
	ARROWS.iter().copied().find(|arrow| rest.starts_with(arrow))
}

/// The trimmed id at the start of `range`, ending where `stop` holds for the
/// rest of the range.
fn id_until(
	source: &str,
	range: Range<usize>,
	stop: impl Fn(&str) -> bool,
) -> Option<Range<usize>> {
	let text = &source[range.clone()];
	let lead = text.len() - text.trim_start().len();
	let text = &text[lead..];
	let end = text
		.char_indices()
		.map(|(i, _)| i)
		.find(|&i| stop(&text[i..]))
		.unwrap_or(text.len());
	let id = text[..end].trim_end();
	let start = range.start + lead;
	(!id.is_empty()).then(|| start..start + id.len())
}

/// Length of `word` (ignoring ASCII case) and the whitespace after it when
/// `text` starts with both.
fn keyword(text: &str, word: &str) -> Option<usize> {
	let head = text.get(..word.len())?;
	let rest = &text[word.len()..];
	let gap = rest.len() - rest.trim_start().len();
	(head.eq_ignore_ascii_case(word) && gap > 0).then_some(word.len() + gap)
}

/// Whether `text` starts with `word`, ignoring ASCII case, and no letter,
/// digit or `_` follows: how mermaid's lexer matches keywords.
fn starts_with_word(text: &str, word: &str) -> bool {
	text
		.get(..word.len())
		.is_some_and(|head| head.eq_ignore_ascii_case(word))
		&& !text[word.len()..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
}
