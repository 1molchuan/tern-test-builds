//! The AI assistant: commit help asked of omp, and the background worker
//! that runs its requests off the UI thread.
//!
//! Every request is one chat completion ([`chat`]: a system and a user
//! message) posted to the window's omp inference server ([`Omp`]), which
//! brings the user's sign-ins, model roles and fallbacks, so nothing here
//! holds a key; [`AiConfig::model`] is an omp model selector
//! ([`DEFAULT_MODEL`]: omp's `commit` role, else its `smol` one).
//!
//! Three tasks: [`AiTask::Explain`] (published commits: intent, impact and
//! affected components as concise Markdown), [`AiTask::Recompose`] (local
//! commits: a better message) and [`AiTask::Compose`] (a message for the
//! staged changes). Recompose asks for a JSON object `{"summary", "body"}`;
//! Compose uses llm-git's single-call ("fast") prompt and reply format — a
//! `# type(scope): summary` heading plus up to three `- detail` bullets —
//! so its messages match `omp commit`. Summaries are conventional-commit
//! subjects of at most [`SUMMARY_LIMIT`] characters and bodies are wrapped
//! at the same width. [`chat`] runs any other prompt (AI staging's
//! judgments).

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
use std::{
	collections::VecDeque,
	sync::{
		Arc,
		atomic::{AtomicU64, Ordering},
	},
	time::Instant,
};
use std::{fmt::Write as _, time::Duration};

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
use parking_lot::Mutex;
use serde_json::Value;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
use serde_json::json;

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
use crate::omp::{Omp, OmpError};

/// The omp model selector used when the settings name none: omp's
/// `commit` role, else its `smol` (fast) role.
pub const DEFAULT_MODEL: &str = "@commit,@smol";

/// The longest commit summary (and the body's wrap width), in characters.
pub const SUMMARY_LIMIT: usize = 72;

/// How long one request may take (omp's start included).
pub const TIMEOUT: Duration = Duration::from_secs(120);

/// The longest patch sent in a prompt, in bytes; longer patches are cut.
const MAX_PATCH: usize = 96 * 1024;

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
/// How to ask, and whom.
#[derive(Clone, Debug)]
pub struct AiConfig {
	/// omp `--model` selector: a model (`sonnet`,
	/// `anthropic/claude-sonnet-4-6`), a role (`@smol`) or a
	/// comma-separated list whose first available entry wins.
	pub model:   String,
	/// The window's omp inference server.
	pub omp:     Omp,
	/// Deadline of one request.
	pub timeout: Duration,
}

/// What to ask for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AiTask {
	/// Explain a published commit: intent, impact, affected components.
	Explain {
		/// Commit subject.
		subject: String,
		/// Commit body.
		body:    String,
		/// The commit's unified patch.
		patch:   String,
	},
	/// Propose a better message for a local commit.
	Recompose {
		/// Current subject.
		subject: String,
		/// Current body.
		body:    String,
		/// The commit's unified patch.
		patch:   String,
	},
	/// Write a message for the staged changes.
	Compose {
		/// The staged unified patch.
		patch: String,
	},
}

/// A successful answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AiReply {
	/// [`AiTask::Explain`]: Markdown prose.
	Explanation(String),
	/// [`AiTask::Recompose`] / [`AiTask::Compose`]: a commit message.
	Message {
		/// Subject line, at most [`SUMMARY_LIMIT`] characters.
		summary: String,
		/// Body wrapped at [`SUMMARY_LIMIT`] columns (may be empty).
		body:    String,
	},
}

/// One finished request, delivered by [`Ai::drain`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AiEvent {
	/// The answer.
	Reply(AiReply),
	/// The request or its answer failed (display text).
	Failed(String),
}

/// A failed AI request.
#[derive(Debug, thiserror::Error)]
pub enum AiError {
	/// omp could not be asked or answered with an error.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	#[error(transparent)]
	Omp(#[from] OmpError),
	/// The reply carried no text.
	#[error("omp replied with nothing")]
	NoContent,
	/// The reply held no usable commit summary.
	#[error("AI reply has no commit summary")]
	NoSummary,
}

/// The system and user messages for `task`.
pub fn prompt(task: &AiTask) -> (&'static str, String) {
	match task {
		AiTask::Explain { subject, body, patch } => (
			"You explain source-control changes accurately. Never invent changes absent from the \
			 supplied patch.",
			format!(
				"Explain this Git commit for a teammate reading the history. Reply in concise \
				 Markdown with three short sections: **Intent** (why it was made), **Impact** (what \
				 behaves differently) and **Affected components** (a bullet list of the modules, \
				 files or APIs touched). No preamble.\n\n{}",
				commit_context(subject, body, patch)
			),
		),
		AiTask::Recompose { subject, body, patch } => (
			MESSAGE_SYSTEM,
			format!(
				"Rewrite this commit's message so it describes the patch accurately.\n\n{}\n\n{}",
				message_format(),
				commit_context(subject, body, patch)
			),
		),
		AiTask::Compose { patch } => (
			CONVENTIONAL_SYSTEM,
			format!(
				"<file_changes>\n{}</file_changes>\n\n<diff>\n{}\n</diff>",
				patch_stat(patch),
				cut_patch(patch)
			),
		),
	}
}

/// llm-git's single-call commit prompt (`prompts/fast.md`), verbatim.
const CONVENTIONAL_SYSTEM: &str =
	"Senior engineer writing a conventional commit message. Respond in markdown for easier parsing.

Rules:
- Inputs: `stat`, `scope_candidates`, `user_context`, `diff`. `diff` is the source of truth; the \
	 rest are hints only.
- `type`: best conventional commit type for the dominant change. `<commit_types>` guidance, when \
	 provided, overrides your priors — follow its descriptions, notes, and disambiguation rules \
	 (e.g. prompt/template files under `prompts/` are functional changes, not `docs`).
- `scope`: narrow lowercase module/component only when the diff clearly supports it. Prefer \
	 `scope_candidates`. Omit `(scope)` if unclear, cross-cutting, repo-wide, or no single scope \
	 covers most of the change.
- `summary`: specific past-tense phrase, no type prefix, no trailing period, ≤72 characters.
- `details`: 0-3 past-tense sentences, each ending with a period. Only material changes; skip \
	 renames, imports, formatting, incidental churn.
- Mixed or noisy diff → summarize the main cohesive change; conservative scope over guessing.
- Never invent behavior, file contents, or reasons not visible in the diff.

Self-check before finalizing:
- summary fits length and tense rules
- type matches the actual change
- scope justified, or omitted
- details within 0-3, meaningful only
- all claims grounded in the provided diff

<output_format>
You MUST return the result in this format WITHOUT the fences:
```
# type(scope): summary

- detail 1
- detail 2
```

Omit the `(scope)` if there is no clear scope. Omit the detail bullets entirely if there are no \
	 material details.
</output_format>";

/// A `git diff --stat`-style summary of a unified patch (llm-git's
/// `<file_changes>`): ` path | n +++--` per file and a totals line.
pub fn patch_stat(patch: &str) -> String {
	let mut files: Vec<(String, usize, usize)> = Vec::new();
	for line in patch.lines() {
		if let Some(rest) = line.strip_prefix("diff --git ") {
			let path = rest
				.rsplit_once(" b/")
				.map_or(rest, |(_, b)| b)
				.trim_matches('"');
			files.push((path.to_owned(), 0, 0));
		} else if let Some(file) = files.last_mut() {
			if line.starts_with('+') && !line.starts_with("+++") {
				file.1 += 1;
			} else if line.starts_with('-') && !line.starts_with("---") {
				file.2 += 1;
			}
		}
	}
	if files.is_empty() {
		return String::new();
	}
	let (mut adds, mut dels) = (0, 0);
	let mut out = String::new();
	for (path, a, d) in &files {
		adds += a;
		dels += d;
		let _ = writeln!(
			out,
			" {path} | {} {}{}",
			a + d,
			"+".repeat(*a.min(&40)),
			"-".repeat(*d.min(&40))
		);
	}
	let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
	let _ = writeln!(
		out,
		" {} changed, {}(+), {}(-)",
		plural(files.len(), "file"),
		plural(adds, "insertion"),
		plural(dels, "deletion")
	);
	out
}

/// A commit message `(summary, body)` from an llm-git-format reply.
///
/// The `# type(scope): summary` heading (the `#` optional) and its `- detail`
/// bullets, or a JSON `{type, scope, summary, details}` object; anything else
/// is read by [`parse_message`]. The body lists the details as `- ` bullets,
/// the form `omp git` fills its commit form with.
pub fn parse_conventional(content: &str) -> Option<(String, String)> {
	let text = strip_fences(content);
	if let Some(object) = json_object(text)
		&& let Some(summary) = object.get("summary").and_then(Value::as_str)
		&& let Some(kind) = object.get("type").and_then(Value::as_str)
	{
		let scope = object
			.get("scope")
			.and_then(Value::as_str)
			.map(str::trim)
			.filter(|s| !["", "null", "none", "(none)"].contains(&s.to_lowercase().as_str()));
		let details: Vec<String> = match object.get("details").or_else(|| object.get("body")) {
			Some(Value::Array(items)) => items
				.iter()
				.filter_map(|item| {
					item
						.as_str()
						.or_else(|| item.get("text").and_then(Value::as_str))
				})
				.map(str::to_owned)
				.collect(),
			Some(Value::String(text)) => bullets(text),
			_ => Vec::new(),
		};
		return conventional(kind.trim(), scope, summary, &details);
	}
	let lines: Vec<&str> = text.lines().map(str::trim).collect();
	let heading = lines
		.iter()
		.enumerate()
		.find_map(|(at, line)| split_heading(line).map(|parts| (at, parts)));
	let Some((at, (kind, scope, summary))) = heading else {
		return parse_message(content);
	};
	conventional(kind, scope, summary, &bullets(&lines[at + 1..].join("\n")))
		.or_else(|| parse_message(content))
}

/// `type`, `scope` and summary of a `# type(scope)!: summary` line.
fn split_heading(line: &str) -> Option<(&str, Option<&str>, &str)> {
	let line = line.trim_start_matches('#').trim();
	let (head, summary) = line.split_once(':')?;
	let head = head.trim_end_matches('!');
	let (kind, scope) = match head.split_once('(') {
		Some((kind, scope)) => (kind, Some(scope.strip_suffix(')')?)),
		None => (head, None),
	};
	let valid = COMMIT_TYPES
		.iter()
		.any(|t| t.eq_ignore_ascii_case(kind.trim()));
	valid.then_some((kind.trim(), scope.map(str::trim).filter(|s| !s.is_empty()), summary.trim()))
}

/// llm-git's conventional commit types.
const COMMIT_TYPES: [&str; 11] =
	["feat", "fix", "refactor", "docs", "test", "perf", "build", "ci", "chore", "style", "revert"];

/// The `- ` / `* ` bullet texts of `text` (continuation lines joined).
fn bullets(text: &str) -> Vec<String> {
	let mut out: Vec<String> = Vec::new();
	for line in text.lines().map(str::trim) {
		if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
			out.push(item.trim().to_owned());
		} else if !line.is_empty()
			&& let Some(last) = out.last_mut()
		{
			last.push(' ');
			last.push_str(line);
		}
	}
	out
}

/// `type(scope): summary` (clamped) and the details as a bullet body.
fn conventional(
	kind: &str,
	scope: Option<&str>,
	summary: &str,
	details: &[String],
) -> Option<(String, String)> {
	let summary = summary.trim().trim_end_matches('.');
	if summary.is_empty() || kind.is_empty() {
		return None;
	}
	let kind = kind.to_lowercase();
	let head =
		scope.map_or_else(|| format!("{kind}: {summary}"), |s| format!("{kind}({s}): {summary}"));
	let body = details
		.iter()
		.map(|d| d.trim())
		.filter(|d| !d.is_empty())
		.map(|d| format!("- {d}"))
		.collect::<Vec<_>>()
		.join("\n");
	Some((clamp_summary(&head), wrap(&body, SUMMARY_LIMIT)))
}

/// System message of the commit-message tasks.
const MESSAGE_SYSTEM: &str = "You write accurate conventional Git commit messages from supplied \
                              changes. Never invent changes absent from the patch.";

/// The reply-format instructions of the commit-message tasks.
fn message_format() -> String {
	format!(
		"Reply with one JSON object and nothing else: {{\"summary\": \"…\", \"body\": \"…\"}}. \
		 `summary` is a conventional-commit subject (`type(scope): description`, imperative mood, \
		 no trailing period) of at most {SUMMARY_LIMIT} characters. `body` explains what changed \
		 and why in plain text wrapped at {SUMMARY_LIMIT} columns, using `\\n` for line breaks; \
		 leave it empty for trivial changes."
	)
}

/// A commit's message and patch as prompt context.
fn commit_context(subject: &str, body: &str, patch: &str) -> String {
	let body = body.trim();
	let body = if body.is_empty() { "(none)" } else { body };
	format!(
		"Subject: {}\n\nBody:\n{body}\n\nPatch:\n```diff\n{}\n```",
		subject.trim(),
		cut_patch(patch)
	)
}

/// `patch` cut to [`MAX_PATCH`] bytes on a line boundary, with a marker.
fn cut_patch(patch: &str) -> String {
	let patch = patch.trim_end();
	if patch.len() <= MAX_PATCH {
		return patch.to_owned();
	}
	let mut end = MAX_PATCH;
	while !patch.is_char_boundary(end) {
		end -= 1;
	}
	let end = patch[..end].rfind('\n').unwrap_or(end);
	format!("{}\n… patch truncated ({} bytes omitted)", &patch[..end], patch.len() - end)
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
/// Asks omp for `task` and parses the answer.
pub fn complete(config: &AiConfig, task: &AiTask) -> Result<AiReply, AiError> {
	let (system, user) = prompt(task);
	let content = chat(config, system, &user)?;
	parse_reply(task, &content)
		.inspect_err(|error| tracing::warn!(error = %error, "unusable AI reply"))
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
/// Asks omp one system + user prompt; the reply text.
///
/// Blocks until omp answers or [`AiConfig::timeout`] passes. Logs the model
/// asked for, the one that answered and the latency, never the content.
pub fn chat(config: &AiConfig, system: &str, user: &str) -> Result<String, AiError> {
	let _span = tracing::debug_span!("ai_request", model = %config.model).entered();
	let started = Instant::now();
	let body = json!({
		"model": config.model,
		"stream": false,
		"messages": [
			{ "role": "system", "content": system },
			{ "role": "user", "content": user },
		],
	});
	let result = config
		.omp
		.post("/v1/chat/completions", &body, config.timeout)
		.map_err(AiError::from)
		.and_then(|reply| {
			let answered_by = reply
				.get("model")
				.and_then(Value::as_str)
				.unwrap_or_default();
			tracing::debug!(
				model = %config.model,
				answered_by,
				elapsed = ?started.elapsed(),
				"omp answered"
			);
			reply
				.pointer("/choices/0/message/content")
				.and_then(Value::as_str)
				.filter(|text| !text.trim().is_empty())
				.map(str::to_owned)
				.ok_or(AiError::NoContent)
		});
	if let Err(error) = &result {
		tracing::warn!(
			model = %config.model,
			error = %error,
			elapsed = ?started.elapsed(),
			"omp request failed"
		);
	}
	result
}

/// Interprets the reply text for `task`.
pub fn parse_reply(task: &AiTask, content: &str) -> Result<AiReply, AiError> {
	match task {
		AiTask::Explain { .. } => {
			let text = content.trim();
			if text.is_empty() {
				return Err(AiError::NoContent);
			}
			Ok(AiReply::Explanation(text.to_owned()))
		},
		AiTask::Recompose { .. } => {
			let (summary, body) = parse_message(content).ok_or(AiError::NoSummary)?;
			Ok(AiReply::Message { summary, body })
		},
		AiTask::Compose { .. } => {
			let (summary, body) = parse_conventional(content).ok_or(AiError::NoSummary)?;
			Ok(AiReply::Message { summary, body })
		},
	}
}

/// A commit message `(summary, body)` from a reply.
///
/// Reads the `{"summary", "body"}` object (inside a code fence or
/// surrounding prose; `subject`/`message` accepted as aliases), else plain
/// text whose first line is the summary. The summary is clamped to
/// [`SUMMARY_LIMIT`] and the body wrapped at that width.
pub fn parse_message(content: &str) -> Option<(String, String)> {
	let text = strip_fences(content);
	let object = json_object(text);
	let (summary, body) = if let Some(object) = &object {
		let field = |names: &[&str]| {
			names
				.iter()
				.find_map(|name| object.get(*name).and_then(Value::as_str))
		};
		let summary = field(&["summary", "subject", "title"])?;
		(clamp_summary(summary), field(&["body", "message", "description"]).unwrap_or(""))
	} else {
		let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
		(clamp_summary(first), rest)
	};
	if summary.is_empty() {
		return None;
	}
	Some((summary, wrap(body.trim(), SUMMARY_LIMIT)))
}

/// The inside of the first fenced code block, or the trimmed text when it
/// has none.
pub(crate) fn strip_fences(content: &str) -> &str {
	let text = content.trim();
	let Some(start) = text.find("```") else {
		return text;
	};
	// The rest of the opening fence line is its info string (`json`).
	let inner = text[start + 3..]
		.split_once('\n')
		.map_or("", |(_, rest)| rest);
	inner.find("```").map_or(inner, |end| &inner[..end]).trim()
}

/// The JSON object `text` is, or the one spanning its first `{` to its
/// last `}`.
pub(crate) fn json_object(text: &str) -> Option<serde_json::Map<String, Value>> {
	let parse = |text: &str| match serde_json::from_str(text) {
		Ok(Value::Object(object)) => Some(object),
		_ => None,
	};
	parse(text).or_else(|| {
		let start = text.find('{')?;
		let end = text.rfind('}')?;
		(start < end).then(|| parse(&text[start..=end])).flatten()
	})
}

/// One line, no trailing period, at most [`SUMMARY_LIMIT`] characters (cut
/// at a word boundary when one is in the second half).
fn clamp_summary(summary: &str) -> String {
	let line = summary.split_whitespace().collect::<Vec<_>>().join(" ");
	let line = line.trim_end_matches('.');
	let Some((cut, _)) = line.char_indices().nth(SUMMARY_LIMIT) else {
		return line.to_owned();
	};
	let head = &line[..cut];
	let head = if line[cut..].starts_with(' ') {
		head
	} else {
		head
			.rfind(' ')
			.filter(|&space| space >= cut / 2)
			.map_or(head, |space| &head[..space])
	};
	head
		.trim_end()
		.trim_end_matches(['.', ',', ':', ';'])
		.to_owned()
}

/// `text` with lines longer than `width` characters wrapped at word
/// boundaries; continuation lines keep the indentation and list-marker
/// width of their first line. Fenced code blocks are left alone.
fn wrap(text: &str, width: usize) -> String {
	let mut out = Vec::new();
	let mut fenced = false;
	for line in text.lines() {
		if line.trim_start().starts_with("```") {
			fenced = !fenced;
		}
		if fenced || line.chars().count() <= width {
			out.push(line.trim_end().to_owned());
			continue;
		}
		let prefix = line_prefix(line);
		let hang = " ".repeat(prefix.chars().count());
		let mut current = prefix.to_owned();
		let mut empty = true;
		for word in line[prefix.len()..].split_whitespace() {
			let fits = current.chars().count() + 1 + word.chars().count() <= width;
			if !empty && !fits {
				out.push(std::mem::replace(&mut current, hang.clone()));
				empty = true;
			}
			if !empty {
				current.push(' ');
			}
			current.push_str(word);
			empty = false;
		}
		out.push(current);
	}
	out.join("\n")
}

/// Leading indentation plus a list marker (`- `, `* `, `1. `) of `line`.
fn line_prefix(line: &str) -> &str {
	let indent = line.len() - line.trim_start().len();
	let rest = &line[indent..];
	let marker = if rest.starts_with("- ") || rest.starts_with("* ") {
		2
	} else {
		let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
		if digits > 0 && rest[digits..].starts_with(". ") {
			digits + 2
		} else {
			0
		}
	};
	&line[..indent + marker]
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
/// Finished requests awaiting [`Ai::drain`], tagged with their ticket.
type Inbox = Arc<Mutex<VecDeque<(u64, AiEvent)>>>;

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
/// The shared wake callback.
type Wake = Arc<dyn Fn() + Send + Sync>;

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
/// A request for the worker thread.
struct Job {
	/// Its ticket.
	ticket: u64,
	/// The configuration at submission.
	config: AiConfig,
	/// What to ask.
	task:   AiTask,
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
/// The assistant: one `git-ai` worker thread answering requests in
/// submission order.
pub struct Ai {
	/// Requests for the worker; dropping it ends the thread.
	jobs:   crossbeam_channel::Sender<Job>,
	/// Finished requests.
	inbox:  Inbox,
	/// Runs after each queued event.
	wake:   Wake,
	/// Configuration for new requests.
	config: AiConfig,
	/// The next ticket.
	next:   AtomicU64,
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
impl Ai {
	/// Starts the worker; `wake` runs (on the worker thread, or the caller's
	/// when the worker is gone) after each event is queued.
	///
	/// # Panics
	/// When the operating system cannot start a thread.
	pub fn spawn(config: AiConfig, wake: impl Fn() + Send + Sync + 'static) -> Self {
		let (jobs, receiver) = crossbeam_channel::unbounded::<Job>();
		let inbox = Inbox::default();
		let wake: Wake = Arc::new(wake);
		let (thread_inbox, thread_wake) = (Arc::clone(&inbox), Arc::clone(&wake));
		std::thread::Builder::new()
			.name(String::from("git-ai"))
			.spawn(move || {
				tracing::debug!("AI worker started");
				for job in receiver {
					let event = match complete(&job.config, &job.task) {
						Ok(reply) => AiEvent::Reply(reply),
						Err(error) => AiEvent::Failed(error.to_string()),
					};
					thread_inbox.lock().push_back((job.ticket, event));
					thread_wake();
				}
				tracing::debug!("AI worker stopped");
			})
			.expect("spawn the git-ai thread");
		Self { jobs, inbox, wake, config, next: AtomicU64::new(1) }
	}

	/// Replaces the configuration used by later requests.
	pub fn configure(&mut self, config: AiConfig) {
		self.config = config;
	}

	/// The configuration for new requests.
	pub const fn config(&self) -> &AiConfig {
		&self.config
	}

	/// Queues `task`; returns its ticket (monotonic).
	pub fn submit(&self, task: AiTask) -> u64 {
		let ticket = self.next.fetch_add(1, Ordering::Relaxed);
		let job = Job { ticket, config: self.config.clone(), task };
		if self.jobs.send(job).is_ok() {
			return ticket;
		}
		tracing::warn!(ticket, "the AI worker stopped; dropping the request");
		let event = AiEvent::Failed(String::from("the AI worker stopped"));
		self.inbox.lock().push_back((ticket, event));
		(self.wake)();
		ticket
	}

	/// Takes every finished request, oldest first.
	pub fn drain(&self) -> Vec<(u64, AiEvent)> {
		self.inbox.lock().drain(..).collect()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Asks the stand-in omp server ([`crate::omp::tests::fake`]) for `model`.
	#[cfg(unix)]
	fn fake(model: &str) -> AiConfig {
		AiConfig {
			model:   model.to_owned(),
			omp:     crate::omp::tests::fake(),
			timeout: Duration::from_secs(10),
		}
	}

	/// An Explain task.
	#[cfg(unix)]
	fn explain() -> AiTask {
		AiTask::Explain {
			subject: String::from("Add main"),
			body:    String::new(),
			patch:   String::from("+fn main() {}"),
		}
	}

	#[test]
	#[cfg(unix)]
	fn complete_reads_the_chat_reply() {
		let reply = complete(&fake("@smol"), &explain()).unwrap();
		assert_eq!(reply, AiReply::Explanation(String::from("answer from @smol")));
	}

	#[test]
	fn long_patches_are_cut_on_a_line_boundary() {
		let patch = "+line\n".repeat(MAX_PATCH);
		let cut = cut_patch(&patch);
		assert!(cut.len() < MAX_PATCH + 100);
		let (kept, marker) = cut.rsplit_once('\n').unwrap();
		assert!(kept.ends_with("+line"));
		assert!(marker.starts_with("… patch truncated"));
	}

	#[test]
	fn parse_message_accepts_fenced_plain_and_embedded_json() {
		let expected = Some((String::from("feat(ui): add avatars"), String::from("Why.")));
		assert_eq!(
			parse_message(
				"```json\n{\"summary\": \"feat(ui): add avatars\", \"body\": \"Why.\"}\n```"
			),
			expected
		);
		assert_eq!(
			parse_message("{\"summary\": \"feat(ui): add avatars.\", \"body\": \"Why.\"}"),
			expected
		);
		assert_eq!(
			parse_message(
				"Here you go:\n{\"subject\": \"feat(ui): add avatars\", \"body\": \"Why.\"} Enjoy"
			),
			expected
		);
		assert_eq!(parse_message("feat(ui): add avatars\n\nWhy."), expected);
		assert_eq!(parse_message("{\"body\": \"no summary\"}"), None);
		assert_eq!(parse_message("   "), None);
	}

	#[test]
	fn compose_reads_llm_git_markdown_json_and_falls_back() {
		let markdown =
			"# feat(graph): added lane colors\n\n- Painted each lane.\n- Kept trunk pinned.\n";
		assert_eq!(
			parse_conventional(markdown),
			Some((
				String::from("feat(graph): added lane colors"),
				String::from("- Painted each lane.\n- Kept trunk pinned.")
			))
		);
		let fenced = "Sure:\n```\nfix: repaired login redirect.\n```";
		assert_eq!(
			parse_conventional(fenced),
			Some((String::from("fix: repaired login redirect"), String::new()))
		);
		let json = r#"{"type": "Refactor", "scope": "none", "summary": "split view", "details": ["Moved code."]}"#;
		assert_eq!(
			parse_conventional(json),
			Some((String::from("refactor: split view"), String::from("- Moved code.")))
		);
		// Not llm-git shaped: the plain message parser answers.
		assert_eq!(
			parse_conventional("{\"summary\": \"feat: x\", \"body\": \"Why.\"}"),
			Some((String::from("feat: x"), String::from("Why.")))
		);
		assert_eq!(parse_conventional("   "), None);
	}

	#[test]
	fn patch_stat_counts_each_file() {
		let patch = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1,2 \
		             @@\n-x\n+y\n+z\ndiff --git a/b.md b/b.md\n--- a/b.md\n+++ b/b.md\n@@ -1 +0,0 \
		             @@\n-gone\n";
		assert_eq!(
			patch_stat(patch),
			" a.rs | 3 ++-\n b.md | 1 -\n 2 files changed, 2 insertions(+), 2 deletions(-)\n"
		);
	}

	#[test]
	fn summary_is_clamped_at_a_word_boundary() {
		let long =
			"fix(graph): keep the trunk pinned to lane zero when the head moves between branches";
		let summary = clamp_summary(long);
		assert!(summary.chars().count() <= SUMMARY_LIMIT);
		assert!(long.starts_with(&summary));
		assert!(!summary.ends_with(' '));
		assert_eq!(long.as_bytes()[summary.len()], b' ');
		let word = "x".repeat(100);
		assert_eq!(clamp_summary(&word).chars().count(), SUMMARY_LIMIT);
	}

	#[test]
	fn body_wraps_long_lines_and_hangs_list_items() {
		let body = format!("- {}\nshort\n```\n{}\n```", "word ".repeat(30), "code ".repeat(30));
		let wrapped = wrap(&body, SUMMARY_LIMIT);
		let lines: Vec<&str> = wrapped.lines().collect();
		assert!(lines[0].starts_with("- word"));
		assert!(lines[1].starts_with("  word"));
		assert!(
			lines
				.iter()
				.take_while(|l| !l.starts_with("```"))
				.all(|l| l.chars().count() <= SUMMARY_LIMIT)
		);
		assert!(lines.contains(&"short"));
		assert!(
			lines
				.iter()
				.any(|l| l.chars().count() > SUMMARY_LIMIT && l.starts_with("code"))
		);
	}

	#[test]
	#[cfg(unix)]
	fn worker_answers_off_thread_and_wakes() {
		let (sender, woken) = crossbeam_channel::unbounded();
		let ai = Ai::spawn(fake("@smol"), move || {
			let _ = sender.send(());
		});
		let ticket = ai.submit(explain());
		woken.recv_timeout(Duration::from_secs(10)).unwrap();
		let events = ai.drain();
		assert!(
			matches!(
				events.as_slice(),
				[(t, AiEvent::Reply(AiReply::Explanation(text)))]
					if *t == ticket && text == "answer from @smol"
			),
			"{events:?}"
		);
	}
}
