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
//! The judge is omp ([`ai::chat`]) asked for level probabilities as JSON;
//! [`parse_level`] reads them.

use std::fmt::Write as _;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
use std::{
	io::Read as _,
	path::Path,
	sync::{
		Arc,
		atomic::{AtomicBool, AtomicUsize, Ordering},
	},
};

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
use parking_lot::Mutex;
use serde_json::{Value, json};

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
use crate::{Repo, ai::AiConfig, lines};
use crate::{
	ai,
	model::{FileHunks, LineSel},
	ops::Op,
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
#[derive(Clone, Debug, PartialEq, Eq)]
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

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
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

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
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

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
/// Progress and result of a background run.
#[derive(Default)]
struct Shared {
	/// The latest progress line.
	progress: String,
	/// The finished plan or error (taken once).
	result:   Option<Result<Plan, String>>,
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
/// A background AI staging run.
pub struct Run {
	/// Progress and result.
	shared: Arc<Mutex<Shared>>,
	/// Set to stop early.
	cancel: Arc<AtomicBool>,
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
impl Run {
	/// Starts judging `repo`'s unstaged `tracked` and `untracked` paths
	/// against `instruction` on a background thread; `wake` runs after
	/// every progress update and at the end.
	///
	/// # Panics
	/// When the operating system cannot start a thread.
	pub fn spawn(
		repo: Repo,
		config: AiConfig,
		instruction: String,
		tracked: Vec<String>,
		untracked: Vec<String>,
		wake: impl Fn() + Send + Sync + 'static,
	) -> Self {
		let shared = Arc::new(Mutex::new(Shared::default()));
		let cancel = Arc::new(AtomicBool::new(false));
		let (s, c) = (Arc::clone(&shared), Arc::clone(&cancel));
		std::thread::Builder::new()
			.name(String::from("git-ai-stage"))
			.spawn(move || {
				let report = |line: String| {
					s.lock().progress = line;
					wake();
				};
				let result = run(&repo, &config, &instruction, &tracked, &untracked, &report, &c);
				match &result {
					Ok(plan) => tracing::debug!(
						matched_files = plan.outcome.matched_files,
						staged_hunks = plan.outcome.staged_hunks,
						whole_files = plan.outcome.whole_files,
						"ai staging planned"
					),
					Err(error) if c.load(Ordering::Relaxed) => {
						tracing::debug!(error = %error, "ai staging canceled");
					},
					Err(error) => tracing::warn!(error = %error, "ai staging failed"),
				}
				s.lock().result = Some(result);
				wake();
			})
			.expect("spawn the git-ai-stage thread");
		Self { shared, cancel }
	}

	/// The latest progress line.
	pub fn progress(&self) -> String {
		self.shared.lock().progress.clone()
	}

	/// The result, once (then `None`).
	pub fn take(&self) -> Option<Result<Plan, String>> {
		self.shared.lock().result.take()
	}

	/// Asks the run to stop (it answers with an error).
	pub fn cancel(&self) {
		self.cancel.store(true, Ordering::Relaxed);
	}
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
impl Drop for Run {
	fn drop(&mut self) {
		self.cancel();
	}
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
/// The whole run: read, judge, verify, decide.
fn run(
	repo: &Repo,
	config: &AiConfig,
	instruction: &str,
	tracked: &[String],
	untracked: &[String],
	report: &(dyn Fn(String) + Sync),
	cancel: &AtomicBool,
) -> Result<Plan, String> {
	if tracked.is_empty() && untracked.is_empty() {
		return Err(String::from("No unstaged changes to filter"));
	}
	report(String::from("Reading changes…"));
	let hunks = lines::unstaged_hunks(repo, tracked).map_err(|e| e.to_string())?;
	let heads = untracked
		.iter()
		.map(|path| (path.clone(), read_head(&repo.root.join(path))))
		.collect();
	let (units, paths) = units(hunks, heads);
	let total = units.len();
	let _span = tracing::debug_span!("ai_stage", units = total, files = paths.len()).entered();
	report(format!("Judging 0/{total} changes…"));
	let next = AtomicUsize::new(0);
	let settled = AtomicUsize::new(0);
	let results: Vec<Mutex<Option<Result<f64, String>>>> =
		(0..total).map(|_| Mutex::new(None)).collect();
	std::thread::scope(|scope| {
		for _ in 0..CONCURRENCY.min(total) {
			std::thread::Builder::new()
				.name(String::from("git-ai-judge"))
				.spawn_scoped(scope, || {
					loop {
						let at = next.fetch_add(1, Ordering::Relaxed);
						if at >= total || cancel.load(Ordering::Relaxed) {
							break;
						}
						let prompt = unit_prompt(instruction, &paths, &units[at]);
						let score = ai::chat(config, UNIT_SYSTEM, &prompt)
							.map_err(|e| e.to_string())
							.and_then(|reply| {
								parse_level(&reply, "part_of_it")
									.ok_or_else(|| String::from("unreadable judgment"))
							});
						*results[at].lock() = Some(score);
						let done = settled.fetch_add(1, Ordering::Relaxed) + 1;
						report(format!("Judging {done}/{total} changes…"));
					}
				})
				.expect("spawn a git-ai-judge thread");
		}
	});
	if cancel.load(Ordering::Relaxed) {
		return Err(String::from("AI staging was canceled"));
	}
	let results = results
		.into_iter()
		.map(|r| {
			r.into_inner()
				.unwrap_or_else(|| Err(String::from("not judged")))
		})
		.collect();
	let scores = verdicts(results)?;
	let ranked = candidates(&scores);
	let none = if ranked.is_empty() {
		None
	} else {
		report(String::from("Verifying…"));
		let picked: Vec<&Unit> = ranked.iter().map(|&at| &units[at]).collect();
		let reply = ai::chat(config, UNIT_SYSTEM, &verify_prompt(instruction, &picked))
			.map_err(|e| e.to_string())?;
		// An unreadable verification keeps the per-unit decisions.
		Some(parse_level(&reply, "none").unwrap_or(0.0))
	};
	if cancel.load(Ordering::Relaxed) {
		return Err(String::from("AI staging was canceled"));
	}
	let plan = decide(&units, paths.len(), &scores, none);
	if plan.op.is_some() {
		report(String::from("Staging…"));
	}
	Ok(plan)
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

	#[test]
	fn bound_cuts_long_text_with_an_ellipsis_line() {
		assert_eq!(bound("abc", 5), "abc");
		assert_eq!(bound("abcdef", 3), "abc\n…");
	}
}
