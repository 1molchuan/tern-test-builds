//! AI-assisted selective staging ("what should we stage?"), ported from
//! `omp git`'s `ai-stage.ts`.
//!
//! Every unit of unstaged change — each hunk of a tracked text file, each
//! untracked file, each binary file — is one independent judgment against
//! the user's instruction, with the whole changed-path list as contrast,
//! fanned out over at most [`CONCURRENCY`] requests at once. A unit whose
//! "part of it" probability reaches [`STAGE_THRESHOLD`] is accepted. The
//! strongest accepted units then face one verification pick with an
//! explicit "none of these" answer: when "none" reaches [`NONE_THRESHOLD`]
//! nothing is staged (per-unit scores have no null hypothesis). Accepted
//! hunks are staged by their lines (a partial patch applied to the index,
//! `git apply --cached` semantics); accepted untracked and binary files
//! are staged whole — together one [`Op::StageSelection`].
//!
//! The units are read where the repository is ([`Job::StageUnits`]); the
//! judge is omp asked through a [`Gateway`] for level probabilities as JSON
//! ([`Judge`], a state machine the window steps as answers arrive);
//! [`parse_level`] reads them.
//!
//! [`Job::StageUnits`]: crate::worker::Job::StageUnits

use std::{collections::HashMap, fmt::Write as _};
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
use std::{io::Read as _, path::Path};

use serde_json::{Value, json};

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
use crate::{Repo, lines};
use crate::{
	ai::{self, Ai, Gateway},
	model::{FileHunks, LineSel},
	ops::Op,
	worker::Units,
};

/// Judgments in flight at once.
pub const CONCURRENCY: usize = 16;
/// Head-truncation bound for a unit's change text (characters).
const UNIT_CHARS: usize = 2400;
/// "Part of it" probability at or above which a unit is staged: genuine
/// matches score ≥ 0.7, same-area noise settles around 0.5–0.65.
pub const STAGE_THRESHOLD: f64 = 0.6;
/// Highest-scoring accepted units shown together in the verification pick.
const VERIFY_CANDIDATES: usize = 8;
/// Per-candidate change text bound in the verification pick.
const VERIFY_CHARS: usize = 600;
/// "None of these" probability at or above which nothing is staged.
pub const NONE_THRESHOLD: f64 = 0.5;

/// What one unit is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum UnitKind {
	/// One hunk of a modified file (its `+`/`-` lines).
	Hunk,
	/// The removed lines of a file being deleted.
	DeletedFile,
	/// The head of an untracked file.
	NewFile,
	/// A binary file (path only).
	Binary,
}

impl UnitKind {
	/// The name the judge sees.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Hunk => "hunk",
			Self::DeletedFile => "deleted file",
			Self::NewFile => "new file",
			Self::Binary => "binary",
		}
	}
}

/// One independently judged piece of the working tree.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Unit {
	/// The file.
	pub path:      String,
	/// A hunk's changed lines (staged by line); `None` for units staged
	/// whole.
	pub lines:     Option<Vec<LineSel>>,
	/// Untracked (whole-file units only).
	pub untracked: bool,
	/// What it is.
	pub kind:      UnitKind,
	/// Bounded `+`/`−` lines or untracked-file head; `None` for binaries.
	pub change:    Option<String>,
}

/// What a run staged, for the status line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
	/// Files with at least one accepted unit.
	pub matched_files: usize,
	/// Files considered.
	pub total_files:   usize,
	/// Accepted hunks.
	pub staged_hunks:  usize,
	/// Hunks considered.
	pub total_hunks:   usize,
	/// Accepted untracked and binary files.
	pub whole_files:   usize,
}

impl Outcome {
	/// Whether anything was accepted.
	pub const fn any(&self) -> bool {
		self.staged_hunks > 0 || self.whole_files > 0
	}

	/// `Staged 2 of 9 hunks + 1 whole file (2/5 files matched)`, or
	/// `No changes matched "…"`.
	pub fn message(&self, instruction: &str) -> String {
		if !self.any() {
			return format!("No changes matched \u{201c}{}\u{201d}", instruction.trim());
		}
		let mut parts = Vec::new();
		if self.staged_hunks > 0 {
			parts.push(format!("{} of {} hunks", self.staged_hunks, self.total_hunks));
		}
		if self.whole_files > 0 {
			let s = if self.whole_files == 1 { "" } else { "s" };
			parts.push(format!("{} whole file{s}", self.whole_files));
		}
		format!(
			"Staged {} ({}/{} files matched)",
			parts.join(" + "),
			self.matched_files,
			self.total_files
		)
	}
}

/// The decision of a run: the op that stages the accepted units (`None`
/// when nothing matched) and the counts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
	/// What stages the accepted units.
	pub op:      Option<Op>,
	/// Counts for the status line.
	pub outcome: Outcome,
}

/// `text` head-truncated to `limit` characters with an ellipsis line.
pub fn bound(text: &str, limit: usize) -> String {
	match text.char_indices().nth(limit) {
		Some((cut, _)) => format!("{}\n…", &text[..cut]),
		None => text.to_owned(),
	}
}

/// The units of the tracked files' hunks (in order) followed by the
/// untracked files (`None` head: binary or unreadable), and every path.
pub fn units(
	tracked: Vec<FileHunks>,
	untracked: Vec<(String, Option<String>)>,
) -> (Vec<Unit>, Vec<String>) {
	let mut out = Vec::new();
	let mut paths = Vec::new();
	for file in tracked {
		paths.push(file.path.clone());
		if file.binary {
			out.push(Unit {
				path:      file.path,
				lines:     None,
				untracked: false,
				kind:      UnitKind::Binary,
				change:    None,
			});
			continue;
		}
		let kind = if file.deleted {
			UnitKind::DeletedFile
		} else {
			UnitKind::Hunk
		};
		for hunk in file.hunks {
			out.push(Unit {
				path: file.path.clone(),
				lines: Some(hunk.lines),
				untracked: false,
				kind,
				change: Some(bound(&hunk.change, UNIT_CHARS)),
			});
		}
	}
	for (path, head) in untracked {
		paths.push(path.clone());
		let kind = if head.is_some() {
			UnitKind::NewFile
		} else {
			UnitKind::Binary
		};
		out.push(Unit { path, lines: None, untracked: true, kind, change: head });
	}
	(out, paths)
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
/// The head of an untracked file as text (`…` marks a longer file);
/// `None` when it is binary (a NUL) or unreadable.
pub fn read_head(path: &Path) -> Option<String> {
	let mut file = std::fs::File::open(path).ok()?;
	let size = file.metadata().ok()?.len();
	let mut bytes = Vec::new();
	// Four bytes per character bounds the UTF-8 head generously.
	file
		.by_ref()
		.take(UNIT_CHARS as u64 * 4)
		.read_to_end(&mut bytes)
		.ok()?;
	if bytes.contains(&0) {
		return None;
	}
	let text = String::from_utf8_lossy(&bytes);
	let head = bound(&text, UNIT_CHARS);
	let cut = head.len() != text.len() || size > bytes.len() as u64;
	Some(if cut && !head.ends_with('…') {
		format!("{head}\n…")
	} else {
		head
	})
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
/// The units of `repo`'s unstaged changes to the `tracked` paths (their
/// hunks) and the `untracked` files (their heads) ([`Job::StageUnits`]).
///
/// [`Job::StageUnits`]: crate::worker::Job::StageUnits
pub fn read_units(repo: &Repo, tracked: &[String], untracked: &[String]) -> Result<Units, String> {
	let hunks = lines::unstaged_hunks(repo, tracked).map_err(|e| e.to_string())?;
	let heads = untracked
		.iter()
		.map(|path| (path.clone(), read_head(&repo.root.join(path))))
		.collect();
	let (units, paths) = units(hunks, heads);
	Ok(Units { units, paths })
}

/// System message of a unit judgment.
const UNIT_SYSTEM: &str = "You judge which working-tree changes belong to a git commit the user \
                           described. Reply with one JSON object and nothing else.";

/// The level descriptions of a unit judgment.
const LEVELS: [(&str, &str); 3] = [
	("unrelated", "Unrelated: different work that happens to be in the same tree."),
	(
		"tangential",
		"Tangential: same file, area, or vocabulary, but the user's words do not actually describe \
		 this particular change.",
	),
	(
		"part_of_it",
		"Part of it: the user's words describe this particular change (its content, its kind of \
		 edit, or this file by name).",
	),
];

/// The user message judging `unit` against `instruction`.
pub fn unit_prompt(instruction: &str, all_paths: &[String], unit: &Unit) -> String {
	let mut state = json!({
		"instruction": instruction,
		"all_changed_files": all_paths,
		"path": unit.path,
		"kind": unit.kind.label(),
	});
	if let Some(change) = &unit.change {
		state["change"] = Value::from(change.as_str());
	}
	let mut text = String::from(
		"The user is staging a git commit out of a working tree with many unrelated changes and \
		 described which changes they want. `all_changed_files` lists every changed path for \
		 contrast; the state then shows one unit of change: its `path`, its `kind` (`hunk`: the \
		 added + and removed − lines of one hunk of a modified file; `deleted file`: the head of \
		 the removed − lines of a file being deleted; `new file`: the head of an untracked file; \
		 `binary`: path only), and `change`. How much does this unit belong to what the user \
		 described?\n\nLevels:\n",
	);
	for (key, text_of) in LEVELS {
		let _ = writeln!(text, "- `{key}`: {text_of}");
	}
	let _ = write!(
		text,
		"\nState:\n```json\n{state:#}\n```\n\nReply with the probability of each level, summing to \
		 1: {{\"unrelated\": 0.0, \"tangential\": 0.0, \"part_of_it\": 0.0}}."
	);
	text
}

/// The user message of the verification pick over `candidates` (keys
/// `c0`, `c1`, … and `none`).
pub fn verify_prompt(instruction: &str, candidates: &[&Unit]) -> String {
	let listed: Vec<Value> = candidates
		.iter()
		.enumerate()
		.map(|(at, unit)| {
			let mut c =
				json!({ "key": format!("c{at}"), "path": unit.path, "kind": unit.kind.label() });
			if let Some(change) = &unit.change {
				c["change"] = Value::from(bound(change, VERIFY_CHARS));
			}
			c
		})
		.collect();
	let state = json!({ "instruction": instruction, "candidates": listed });
	let keys: Vec<String> = (0..candidates.len())
		.map(|at| format!("\"c{at}\": 0.0"))
		.collect();
	format!(
		"The user is staging a git commit and described which changes they want. `candidates` are \
		 the changed units in the tree that scored highest for that description, each with its \
		 path, kind, and changed lines. Which candidate is most clearly the change the user \
		 described — or is none of them actually it? `none`: none of the candidates is the change \
		 the user described; they only share an area or vocabulary with \
		 it.\n\nState:\n```json\n{state:#}\n```\n\nReply with the probability of each answer, \
		 summing to 1: {{{}, \"none\": 0.0}}.",
		keys.join(", ")
	)
}

/// The probability of `key` in a reply of level probabilities.
///
/// The probabilities are normalized over the numeric values; a nested
/// `probabilities` object and `key` spelled with spaces are accepted, and a
/// bare `{"level": key}` or `{"answer": key}` counts as certainty. `None` when
/// the reply holds no usable answer.
pub fn parse_level(reply: &str, key: &str) -> Option<f64> {
	let object = ai::json_object(ai::strip_fences(reply))?;
	let nested = object
		.get("probabilities")
		.and_then(Value::as_object)
		.cloned();
	let object = nested.unwrap_or(object);
	let normal = |k: &str| k.trim().to_lowercase().replace([' ', '-'], "_");
	let named = ["level", "answer", "choice", "confidence"];
	let numbers: Vec<(String, f64)> = object
		.iter()
		.filter_map(|(k, v)| v.as_f64().map(|p| (normal(k), p.max(0.0))))
		.filter(|(k, _)| !named.contains(&k.as_str()))
		.collect();
	let total: f64 = numbers.iter().map(|(_, p)| p).sum();
	if total > 0.0 {
		let p = numbers
			.iter()
			.find(|(k, _)| *k == key)
			.map_or(0.0, |(_, p)| *p);
		return Some((p / total).clamp(0.0, 1.0));
	}
	["level", "answer", "choice"]
		.iter()
		.find_map(|name| object.get(*name).and_then(Value::as_str))
		.map(|answer| if normal(answer) == key { 1.0 } else { 0.0 })
}

/// Per-unit scores from settled judgments: a failed one scores 0 so one
/// flaky request cannot sink the run — unless every one failed, which
/// means the endpoint is broken and the first error surfaces.
pub fn verdicts(results: Vec<Result<f64, String>>) -> Result<Vec<f64>, String> {
	if let Some(Err(first)) = results.first()
		&& results.iter().all(Result::is_err)
	{
		return Err(first.clone());
	}
	Ok(results.into_iter().map(|r| r.unwrap_or(0.0)).collect())
}

/// The indices of the verification candidates: accepted units by score,
/// best first, at most [`VERIFY_CANDIDATES`].
pub fn candidates(scores: &[f64]) -> Vec<usize> {
	let mut ranked: Vec<usize> = (0..scores.len())
		.filter(|&i| scores[i] >= STAGE_THRESHOLD)
		.collect();
	ranked.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
	ranked.truncate(VERIFY_CANDIDATES);
	ranked
}

/// The plan for `units` scored `scores`, given the verification's "none"
/// probability (`None` when there was nothing to verify).
pub fn decide(units: &[Unit], total_files: usize, scores: &[f64], none: Option<f64>) -> Plan {
	let rejected = none.is_some_and(|p| p >= NONE_THRESHOLD);
	let mut outcome = Outcome {
		total_files,
		total_hunks: units.iter().filter(|u| u.lines.is_some()).count(),
		..Outcome::default()
	};
	let mut lines: Vec<(String, Vec<LineSel>)> = Vec::new();
	let mut files = Vec::new();
	let mut matched: Vec<&str> = Vec::new();
	for (unit, &score) in units.iter().zip(scores) {
		if rejected || score < STAGE_THRESHOLD {
			continue;
		}
		if !matched.contains(&unit.path.as_str()) {
			matched.push(&unit.path);
		}
		if let Some(picks) = &unit.lines {
			outcome.staged_hunks += 1;
			match lines.iter_mut().find(|(p, _)| *p == unit.path) {
				Some((_, all)) => all.extend_from_slice(picks),
				None => lines.push((unit.path.clone(), picks.clone())),
			}
		} else {
			outcome.whole_files += 1;
			files.push(unit.path.clone());
		}
	}
	outcome.matched_files = matched.len();
	let op = outcome.any().then_some(Op::StageSelection { lines, files });
	Plan { op, outcome }
}

/// What a judgment ticket in flight waits for.
#[derive(Clone, Copy, Debug)]
enum Slot {
	/// The judgment of the unit at this index.
	Unit(usize),
	/// The verification pick.
	Verify,
}

/// One AI staging run's judgments, decided into a [`Plan`].
///
/// Posts up to [`CONCURRENCY`] unit judgments at once through a [`Gateway`],
/// then the verification pick. It starts no thread: the window steps it with
/// the answers that arrived.
#[derive(Debug)]
pub struct Judge {
	/// What the user asked to stage.
	instruction: String,
	/// The model and deadline asked.
	ai:          Ai,
	/// The units judged.
	units:       Vec<Unit>,
	/// Every changed path (contrast for the judge).
	paths:       Vec<String>,
	/// The next unit to post.
	next:        usize,
	/// Tickets in flight.
	in_flight:   HashMap<u64, Slot>,
	/// Each unit's settled judgment.
	results:     Vec<Option<Result<f64, String>>>,
	/// Units judged so far.
	settled:     usize,
	/// The units' scores once every one settled (the verification waits).
	scores:      Option<Vec<f64>>,
	/// The latest progress line.
	progress:    String,
}

impl Judge {
	/// Judges `units` against `instruction`, asking `ai`'s model.
	pub fn new(instruction: String, ai: Ai, units: Units) -> Self {
		let Units { units, paths } = units;
		let total = units.len();
		Self {
			instruction,
			ai,
			results: vec![None; total],
			units,
			paths,
			next: 0,
			in_flight: HashMap::new(),
			settled: 0,
			scores: None,
			progress: format!("Judging 0/{total} changes…"),
		}
	}

	/// Takes its answers out of `answers`, then posts up to [`CONCURRENCY`]
	/// judgments through `gateway` (numbered from `tickets` on), then the
	/// verification; `Some` once decided.
	pub fn step(
		&mut self,
		gateway: &dyn Gateway,
		tickets: &mut u64,
		answers: &mut Vec<(u64, Result<Value, String>)>,
	) -> Option<Result<Plan, String>> {
		let (mine, others): (Vec<_>, Vec<_>) = std::mem::take(answers)
			.into_iter()
			.partition(|(ticket, _)| self.in_flight.contains_key(ticket));
		*answers = others;
		for (ticket, answer) in mine {
			match self.in_flight.remove(&ticket) {
				Some(Slot::Unit(at)) => {
					let score = ai::content(answer).and_then(|reply| {
						parse_level(&reply, "part_of_it")
							.ok_or_else(|| String::from("unreadable judgment"))
					});
					self.results[at] = Some(score);
					self.settled += 1;
				},
				Some(Slot::Verify) => return Some(self.verified(answer)),
				None => {},
			}
		}
		if self.scores.is_some() {
			return None;
		}
		let total = self.units.len();
		while self.next < total && self.in_flight.len() < CONCURRENCY {
			let at = self.next;
			self.next += 1;
			let prompt = unit_prompt(&self.instruction, &self.paths, &self.units[at]);
			let ticket = take_ticket(tickets);
			self
				.ai
				.post(gateway, ticket, &self.ai.chat(UNIT_SYSTEM, &prompt));
			self.in_flight.insert(ticket, Slot::Unit(at));
		}
		self.progress = format!("Judging {}/{total} changes…", self.settled);
		if self.settled < total {
			return None;
		}
		let results = self
			.results
			.iter_mut()
			.map(|r| r.take().unwrap_or_else(|| Err(String::from("not judged"))))
			.collect();
		let scores = match verdicts(results) {
			Ok(scores) => scores,
			Err(error) => return Some(Err(error)),
		};
		let ranked = candidates(&scores);
		if ranked.is_empty() {
			return Some(Ok(decide(&self.units, self.paths.len(), &scores, None)));
		}
		let picked: Vec<&Unit> = ranked.iter().map(|&at| &self.units[at]).collect();
		let prompt = verify_prompt(&self.instruction, &picked);
		let ticket = take_ticket(tickets);
		self
			.ai
			.post(gateway, ticket, &self.ai.chat(UNIT_SYSTEM, &prompt));
		self.in_flight.insert(ticket, Slot::Verify);
		self.scores = Some(scores);
		self.progress = String::from("Verifying…");
		None
	}

	/// The plan once the verification answered: an unreadable pick keeps
	/// the per-unit decisions, a failed one fails the run.
	fn verified(&self, answer: Result<Value, String>) -> Result<Plan, String> {
		let reply = ai::content(answer)?;
		let none = parse_level(&reply, "none").unwrap_or(0.0);
		let scores = self.scores.as_deref().unwrap_or_default();
		Ok(decide(&self.units, self.paths.len(), scores, Some(none)))
	}

	/// The latest progress line.
	pub fn progress(&self) -> &str {
		&self.progress
	}

	/// The tickets still in flight (to cancel when it is dropped early).
	pub fn tickets(&self) -> impl Iterator<Item = u64> + '_ {
		self.in_flight.keys().copied()
	}
}

/// The next ticket of `tickets`.
const fn take_ticket(tickets: &mut u64) -> u64 {
	let ticket = *tickets;
	*tickets += 1;
	ticket
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::model::HunkLines;

	fn hunk(change: &str, new: u32) -> HunkLines {
		HunkLines { lines: vec![LineSel { old: None, new: Some(new) }], change: change.to_owned() }
	}

	fn tree() -> (Vec<Unit>, Vec<String>) {
		let tracked = vec![
			FileHunks {
				path:    String::from("src/login.rs"),
				binary:  false,
				deleted: false,
				hunks:   vec![hunk("+redirect", 3), hunk("+log", 40)],
			},
			FileHunks {
				path:    String::from("logo.png"),
				binary:  true,
				deleted: false,
				hunks:   Vec::new(),
			},
			FileHunks {
				path:    String::from("old.rs"),
				binary:  false,
				deleted: true,
				hunks:   vec![HunkLines {
					lines:  vec![LineSel { old: Some(1), new: None }],
					change: String::from("-fn old() {}"),
				}],
			},
		];
		let untracked = vec![
			(String::from("notes.md"), Some(String::from("# Notes"))),
			(String::from("blob"), None),
		];
		units(tracked, untracked)
	}

	#[test]
	fn units_cover_hunks_binaries_deletions_and_untracked_files() {
		let (units, paths) = tree();
		let kinds: Vec<(&str, UnitKind, bool)> = units
			.iter()
			.map(|u| (u.path.as_str(), u.kind, u.lines.is_some()))
			.collect();
		assert_eq!(kinds, [
			("src/login.rs", UnitKind::Hunk, true),
			("src/login.rs", UnitKind::Hunk, true),
			("logo.png", UnitKind::Binary, false),
			("old.rs", UnitKind::DeletedFile, true),
			("notes.md", UnitKind::NewFile, false),
			("blob", UnitKind::Binary, false),
		]);
		assert_eq!(paths, ["src/login.rs", "logo.png", "old.rs", "notes.md", "blob"]);
		assert!(units[5].untracked && !units[2].untracked);
	}

	/// Whether `p` is within rounding of `expected`.
	fn near(p: Option<f64>, expected: f64) -> bool {
		p.is_some_and(|p| (p - expected).abs() < 1e-9)
	}

	#[test]
	fn replies_parse_as_normalized_level_probabilities() {
		let reply = "```json\n{\"unrelated\": 0.1, \"tangential\": 0.2, \"part_of_it\": 0.7}\n```";
		assert!(near(parse_level(reply, "part_of_it"), 0.7));
		// Unnormalized, spaced keys, nested under `probabilities`, prose around.
		let spaced = "Sure! {\"probabilities\": {\"Unrelated\": 1, \"Part of it\": 3}}";
		assert!(near(parse_level(spaced, "part_of_it"), 0.75));
		assert!(near(parse_level("{\"level\": \"part of it\"}", "part_of_it"), 1.0));
		assert!(near(parse_level("{\"answer\": \"c1\"}", "none"), 0.0));
		assert!(near(parse_level("{\"c0\": 0.2, \"none\": 0.8}", "none"), 0.8));
		assert_eq!(parse_level("no idea", "part_of_it"), None);
		assert_eq!(parse_level("{\"level\": 2}", "part_of_it"), None);
	}

	#[test]
	fn threshold_and_verification_decide_what_stages() {
		let (units, paths) = tree();
		let scores = [0.9, 0.59, 0.61, 0.2, 0.8, 0.0];
		let plan = decide(&units, paths.len(), &scores, Some(0.1));
		assert_eq!(plan.outcome, Outcome {
			matched_files: 3,
			total_files:   5,
			staged_hunks:  1,
			total_hunks:   3,
			whole_files:   2,
		});
		assert_eq!(
			plan.op,
			Some(Op::StageSelection {
				lines: vec![(String::from("src/login.rs"), vec![LineSel { old: None, new: Some(3) }])],
				files: vec![String::from("logo.png"), String::from("notes.md")],
			})
		);
		assert_eq!(
			plan.outcome.message("login"),
			"Staged 1 of 3 hunks + 2 whole files (3/5 files matched)"
		);
		// Verification answering "none" stages nothing.
		let rejected = decide(&units, paths.len(), &scores, Some(0.5));
		assert_eq!(rejected.op, None);
		assert_eq!(rejected.outcome.message(" login "), "No changes matched \u{201c}login\u{201d}");
		// Candidates are the accepted units, best first.
		assert_eq!(candidates(&scores), [0, 4, 2]);
	}

	#[test]
	fn one_failed_judgment_scores_zero_but_all_failing_surfaces() {
		let mixed = vec![Ok(0.8), Err(String::from("timeout"))];
		assert_eq!(verdicts(mixed), Ok(vec![0.8, 0.0]));
		let broken = vec![Err(String::from("401")), Err(String::from("401 again"))];
		assert_eq!(verdicts(broken), Err(String::from("401")));
		assert_eq!(verdicts(Vec::new()), Ok(Vec::new()));
	}

	/// A gateway answering every post from a script by the prompt's path:
	/// units of `src/login.rs` and `notes.md` are part of it, the rest not,
	/// and the verification says "c0".
	#[derive(Default)]
	struct Scripted {
		/// Answers not drained yet.
		answers: std::cell::RefCell<Vec<(u64, Result<Value, String>)>>,
		/// Most posts in flight at once.
		posted:  std::cell::Cell<usize>,
	}

	impl Gateway for Scripted {
		fn post(&self, ticket: u64, path: &str, body: &Value, _: std::time::Duration) {
			assert_eq!(path, ai::CHAT_PATH);
			let user = body["messages"][1]["content"].as_str().unwrap_or_default();
			let reply = if user.contains("`candidates`") {
				"{\"c0\": 0.9, \"none\": 0.1}"
			} else if user.contains("\"path\": \"src/login.rs\"")
				|| user.contains("\"path\": \"notes.md\"")
			{
				"{\"unrelated\": 0.1, \"tangential\": 0.1, \"part_of_it\": 0.8}"
			} else {
				"{\"unrelated\": 0.9, \"tangential\": 0.1, \"part_of_it\": 0.0}"
			};
			let answer = json!({ "choices": [{ "message": { "content": reply } }] });
			self.answers.borrow_mut().push((ticket, Ok(answer)));
			self.posted.set(self.posted.get() + 1);
		}

		fn cancel(&self, _: u64) {}

		fn drain(&self) -> Vec<(u64, Result<Value, String>)> {
			std::mem::take(&mut *self.answers.borrow_mut())
		}
	}

	#[test]
	fn a_scripted_gateway_drives_the_judge_to_a_plan() {
		let (units, paths) = tree();
		let gateway = Scripted::default();
		let mut judge = Judge::new(String::from("login"), Ai::new(""), Units { units, paths });
		let mut tickets = 1;
		let mut answers = Vec::new();
		let mut plan = None;
		for _ in 0..10 {
			if let Some(decided) = judge.step(&gateway, &mut tickets, &mut answers) {
				plan = Some(decided);
				break;
			}
			answers = gateway.drain();
		}
		let plan = plan.expect("decided").expect("planned");
		// Six units judged, then one verification.
		assert_eq!(gateway.posted.get(), 7);
		assert_eq!(tickets, 8);
		assert_eq!(plan.outcome.staged_hunks, 2);
		assert_eq!(plan.outcome.whole_files, 1);
		assert_eq!(judge.tickets().count(), 0);
	}

	#[test]
	fn bound_cuts_long_text_with_an_ellipsis_line() {
		assert_eq!(bound("abc", 5), "abc");
		assert_eq!(bound("abcdef", 3), "abc\n…");
	}
}
