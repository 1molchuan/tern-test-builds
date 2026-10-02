//! The AI assistant: an OpenAI-compatible chat-completions client and the
//! background worker that runs its requests off the UI thread.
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
//! judgments). The reply text is read from `/choices/0/message/content`
//! (`OpenAI`) or a top-level `content` (Anthropic-style), either a string or an
//! array of text parts.
//!
//! Without an endpoint the assistant is unconfigured: [`Ai::submit`] queues
//! [`AiEvent::Unconfigured`] at once instead of making a request. The bearer
//! key is optional (local servers need none).

use std::{
	collections::VecDeque,
	fmt::Write as _,
	sync::{
		Arc,
		atomic::{AtomicU64, Ordering},
	},
	time::{Duration, Instant},
};

use parking_lot::Mutex;
use serde_json::{Value, json};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

/// The model used when neither the environment nor the settings name one.
pub const DEFAULT_MODEL: &str = "claude-sonnet-4-6";

/// The longest commit summary (and the body's wrap width), in characters.
pub const SUMMARY_LIMIT: usize = 72;

/// Environment variable naming the chat-completions URL.
pub const ENDPOINT_ENV: &str = "TERN_AI_ENDPOINT";

/// Environment variable holding the bearer key.
pub const KEY_ENV: &str = "TERN_AI_API_KEY";

/// Environment variable naming the model.
pub const MODEL_ENV: &str = "TERN_AI_MODEL";

/// The longest patch sent in a prompt, in bytes; longer patches are cut.
const MAX_PATCH: usize = 96 * 1024;

/// Completion budget for one reply.
const MAX_TOKENS: u32 = 1024;

/// `User-Agent` of every outbound HTTP request.
pub(crate) const USER_AGENT: &str = concat!("Tern/", env!("CARGO_PKG_VERSION"));

/// Where and how to ask.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiConfig {
	/// Full chat-completions URL; empty means unconfigured.
	pub endpoint: String,
	/// Bearer key; empty sends no `Authorization` header.
	pub key:      String,
	/// Model id.
	pub model:    String,
	/// Whole-request deadline (connect, send, generate, receive).
	pub timeout:  Duration,
}

impl Default for AiConfig {
	fn default() -> Self {
		Self {
			endpoint: String::new(),
			key:      String::new(),
			model:    String::from(DEFAULT_MODEL),
			timeout:  Duration::from_secs(120),
		}
	}
}

impl AiConfig {
	/// The configuration from `TERN_AI_ENDPOINT`, `TERN_AI_API_KEY` and
	/// `TERN_AI_MODEL` alone.
	pub fn from_env() -> Self {
		Self::resolve(|key| std::env::var(key).ok(), "", "", "")
	}

	/// Each field from the environment `var` when set and non-empty, else
	/// the given preference, else the default (no endpoint, no key,
	/// [`DEFAULT_MODEL`]).
	pub fn resolve(
		var: impl Fn(&str) -> Option<String>,
		endpoint: &str,
		key: &str,
		model: &str,
	) -> Self {
		let pick = |name: &str, preference: &str, default: &str| {
			var(name)
				.map(|value| value.trim().to_owned())
				.filter(|value| !value.is_empty())
				.or_else(|| Some(preference.trim().to_owned()).filter(|value| !value.is_empty()))
				.unwrap_or_else(|| String::from(default))
		};
		Self {
			endpoint: pick(ENDPOINT_ENV, endpoint, ""),
			key: pick(KEY_ENV, key, ""),
			model: pick(MODEL_ENV, model, DEFAULT_MODEL),
			..Self::default()
		}
	}

	/// Whether requests can be made (an endpoint is set).
	pub fn is_configured(&self) -> bool {
		!self.endpoint.trim().is_empty()
	}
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
	/// No endpoint is configured; nothing was sent.
	Unconfigured,
	/// The answer.
	Reply(AiReply),
	/// The request or its answer failed (display text).
	Failed(String),
}

/// A failed AI request.
#[derive(Debug, thiserror::Error)]
pub enum AiError {
	/// Transport failure or timeout.
	#[error("AI request failed: {0}")]
	Transport(#[from] ureq::Error),
	/// A non-2xx response, with the provider's error message when it sent one.
	#[error("AI endpoint answered HTTP {status}{}", if .message.is_empty() { String::new() } else { format!(": {}", .message) })]
	Status {
		/// HTTP status.
		status:  u16,
		/// The provider's error text.
		message: String,
	},
	/// The response was not JSON.
	#[error("AI response is not JSON: {0}")]
	Json(#[from] serde_json::Error),
	/// The response carried no text.
	#[error("AI response has no text")]
	NoContent,
	/// The reply held no usable commit summary.
	#[error("AI reply has no commit summary")]
	NoSummary,
}

/// The HTTP agent for outbound requests (AI, avatars): rustls with the
/// platform's trust store, `timeout` for the whole request (connecting
/// within at most 10 s), non-2xx statuses returned as responses.
pub(crate) fn http_agent(timeout: Duration) -> ureq::Agent {
	let tls = TlsConfig::builder()
		.provider(TlsProvider::Rustls)
		.root_certs(RootCerts::PlatformVerifier)
		.build();
	ureq::Agent::config_builder()
		.tls_config(tls)
		.timeout_global(Some(timeout))
		.timeout_connect(Some(timeout.min(Duration::from_secs(10))))
		.http_status_as_error(false)
		.user_agent(USER_AGENT)
		.build()
		.into()
}

/// The chat-completions request body for `task`.
pub fn request_body(model: &str, task: &AiTask) -> Value {
	let (system, user) = prompt(task);
	chat_body(model, system, &user, MAX_TOKENS)
}

/// A chat-completions request body: one system and one user message.
pub fn chat_body(model: &str, system: &str, user: &str, max_tokens: u32) -> Value {
	json!({
		"model": model,
		"max_tokens": max_tokens,
		"temperature": 0.2,
		"messages": [
			{"role": "system", "content": system},
			{"role": "user", "content": user},
		],
	})
}

/// The system and user messages for `task`.
fn prompt(task: &AiTask) -> (&'static str, String) {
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

/// Runs `task` against `config.endpoint` and parses the answer.
pub fn complete(config: &AiConfig, task: &AiTask) -> Result<AiReply, AiError> {
	let content = send(config, &request_body(&config.model, task))?;
	parse_reply(task, &content)
		.inspect_err(|error| tracing::warn!(error = %error, "unusable chat reply"))
}

/// Runs one system + user prompt against `config.endpoint`; the reply text.
pub fn chat(
	config: &AiConfig,
	system: &str,
	user: &str,
	max_tokens: u32,
) -> Result<String, AiError> {
	send(config, &chat_body(&config.model, system, user, max_tokens))
}

/// The host of `url` (without scheme, credentials, path or query), for logs;
/// empty when there is none.
pub(crate) fn url_host(url: &str) -> &str {
	let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
	let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
	authority.rsplit('@').next().unwrap_or_default()
}

/// Posts a chat-completions `body`; the reply text. Logs the request's
/// host, model, status, latency and token counts, never its content.
fn send(config: &AiConfig, body: &Value) -> Result<String, AiError> {
	let host = url_host(config.endpoint.trim());
	let _span = tracing::debug_span!("ai_request", host, model = %config.model).entered();
	let started = Instant::now();
	let result = post(config, body);
	match &result {
		Ok(_) => {
			tracing::debug!(
				host,
				model = %config.model,
				elapsed = ?started.elapsed(),
				"chat request answered"
			);
		},
		Err(AiError::Status { status, .. }) => {
			tracing::warn!(
				host,
				model = %config.model,
				status,
				elapsed = ?started.elapsed(),
				"chat request refused"
			);
		},
		Err(error) => {
			tracing::warn!(
				host,
				model = %config.model,
				error = %error,
				elapsed = ?started.elapsed(),
				"chat request failed"
			);
		},
	}
	result
}

/// [`send`] without the logging.
fn post(config: &AiConfig, body: &Value) -> Result<String, AiError> {
	let body = body.to_string();
	let agent = http_agent(config.timeout);
	let mut request = agent
		.post(config.endpoint.trim())
		.header("Content-Type", "application/json")
		.header("Accept", "application/json");
	let key = config.key.trim();
	if !key.is_empty() {
		request = request.header("Authorization", format!("Bearer {key}"));
	}
	let mut response = request.send(body)?;
	let status = response.status().as_u16();
	let bytes = response.body_mut().read_to_vec()?;
	if !(200..300).contains(&status) {
		return Err(AiError::Status { status, message: error_message(&bytes) });
	}
	let envelope: Value = serde_json::from_slice(&bytes)?;
	tracing::debug!(
		status,
		response_bytes = bytes.len(),
		prompt_tokens = envelope
			.pointer("/usage/prompt_tokens")
			.and_then(serde_json::Value::as_u64),
		completion_tokens = envelope
			.pointer("/usage/completion_tokens")
			.and_then(serde_json::Value::as_u64),
		"chat response"
	);
	reply_content(&envelope).ok_or(AiError::NoContent)
}

/// The provider's error text from a failed response body: `/error/message`,
/// a top-level `message` or `error` string, else the start of the body.
fn error_message(bytes: &[u8]) -> String {
	let text = String::from_utf8_lossy(bytes);
	let from_json = serde_json::from_str::<Value>(&text).ok().and_then(|value| {
		[value.pointer("/error/message"), value.get("message"), value.get("error")]
			.into_iter()
			.flatten()
			.find_map(Value::as_str)
			.map(str::to_owned)
	});
	from_json.unwrap_or_else(|| text.trim().chars().take(200).collect())
}

/// The reply text of a chat-completions envelope: `/choices/0/message/content`
/// or a top-level `content`, each a string or an array of text parts.
pub fn reply_content(envelope: &Value) -> Option<String> {
	envelope
		.pointer("/choices/0/message/content")
		.and_then(text_of)
		.or_else(|| envelope.get("content").and_then(text_of))
}

/// A string, or the concatenated `text` of an array of parts; `None` when
/// blank.
fn text_of(value: &Value) -> Option<String> {
	let text = match value {
		Value::String(text) => text.clone(),
		Value::Array(parts) => parts
			.iter()
			.filter_map(|part| {
				part
					.as_str()
					.or_else(|| part.get("text").and_then(Value::as_str))
			})
			.collect(),
		_ => return None,
	};
	(!text.trim().is_empty()).then_some(text)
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

/// Finished requests awaiting [`Ai::drain`], tagged with their ticket.
type Inbox = Arc<Mutex<VecDeque<(u64, AiEvent)>>>;

/// The shared wake callback.
type Wake = Arc<dyn Fn() + Send + Sync>;

/// A request for the worker thread.
struct Job {
	/// Its ticket.
	ticket: u64,
	/// The configuration at submission.
	config: AiConfig,
	/// What to ask.
	task:   AiTask,
}

/// The assistant: one `git-ai` worker thread answering requests in
/// submission order.
pub struct Ai {
	/// Requests for the worker; dropping it ends the thread.
	jobs:   kanal::Sender<Job>,
	/// Finished requests.
	inbox:  Inbox,
	/// Runs after each queued event.
	wake:   Wake,
	/// Configuration for new requests.
	config: AiConfig,
	/// The next ticket.
	next:   AtomicU64,
}

impl Ai {
	/// Starts the worker; `wake` runs (on the worker thread, or the caller's
	/// for [`AiEvent::Unconfigured`]) after each event is queued.
	///
	/// # Panics
	/// When the operating system cannot start a thread.
	pub fn spawn(config: AiConfig, wake: impl Fn() + Send + Sync + 'static) -> Self {
		let (jobs, receiver) = kanal::unbounded::<Job>();
		let inbox = Inbox::default();
		let wake: Wake = Arc::new(wake);
		let (thread_inbox, thread_wake) = (Arc::clone(&inbox), Arc::clone(&wake));
		std::thread::Builder::new()
			.name(String::from("git-ai"))
			.spawn(move || {
				tracing::debug!("chat worker started");
				for job in receiver {
					let event = match complete(&job.config, &job.task) {
						Ok(reply) => AiEvent::Reply(reply),
						Err(error) => AiEvent::Failed(error.to_string()),
					};
					thread_inbox.lock().push_back((job.ticket, event));
					thread_wake();
				}
				tracing::debug!("chat worker stopped");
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

	/// Queues `task`; returns its ticket (monotonic). When unconfigured the
	/// ticket's [`AiEvent::Unconfigured`] is queued immediately.
	pub fn submit(&self, task: AiTask) -> u64 {
		let ticket = self.next.fetch_add(1, Ordering::Relaxed);
		let job = Job { ticket, config: self.config.clone(), task };
		let event = if job.config.is_configured() {
			if self.jobs.send(job).is_ok() {
				return ticket;
			}
			tracing::warn!(ticket, "the AI worker stopped; dropping the request");
			AiEvent::Failed(String::from("the AI worker stopped"))
		} else {
			AiEvent::Unconfigured
		};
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
	use std::{
		io::{BufRead, BufReader, Read, Write},
		net::TcpListener,
		thread::JoinHandle,
	};

	use super::*;

	/// Serves one HTTP request on a loopback port with `status` and `body`;
	/// the handle yields the raw request (head and body).
	fn serve(status: u16, body: &'static str) -> (String, JoinHandle<String>) {
		let listener = TcpListener::bind("127.0.0.1:0").unwrap();
		let url = format!("http://{}/v1/chat/completions", listener.local_addr().unwrap());
		let handle = std::thread::spawn(move || {
			let (stream, _) = listener.accept().unwrap();
			let mut reader = BufReader::new(stream);
			let mut head = String::new();
			let mut length = 0;
			loop {
				let mut line = String::new();
				reader.read_line(&mut line).unwrap();
				if let Some((name, value)) = line.split_once(':')
					&& name.eq_ignore_ascii_case("content-length")
				{
					length = value.trim().parse().unwrap();
				}
				head.push_str(&line);
				if line == "\r\n" || line.is_empty() {
					break;
				}
			}
			let mut request = vec![0; length];
			reader.read_exact(&mut request).unwrap();
			let response = format!(
				"HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: \
				 {}\r\nConnection: close\r\n\r\n{body}",
				body.len()
			);
			reader.get_mut().write_all(response.as_bytes()).unwrap();
			head + &String::from_utf8(request).unwrap()
		});
		(url, handle)
	}

	/// A configuration pointing at `url`.
	fn config(url: &str, key: &str) -> AiConfig {
		AiConfig {
			endpoint: url.to_owned(),
			key:      key.to_owned(),
			model:    String::from("test-model"),
			timeout:  Duration::from_secs(10),
		}
	}

	/// A Recompose task.
	fn recompose() -> AiTask {
		AiTask::Recompose {
			subject: String::from("wip"),
			body:    String::new(),
			patch:   String::from("+fn main() {}"),
		}
	}

	#[test]
	fn request_body_has_model_and_system_user_messages() {
		let body = request_body("m", &recompose());
		assert_eq!(body["model"], "m");
		let messages = body["messages"].as_array().unwrap();
		assert_eq!(messages.len(), 2);
		assert_eq!(messages[0]["role"], "system");
		assert_eq!(messages[1]["role"], "user");
		let user = messages[1]["content"].as_str().unwrap();
		assert!(user.contains("Subject: wip"));
		assert!(user.contains("+fn main() {}"));
		assert!(user.contains("\"summary\""));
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
	fn resolve_prefers_environment_then_settings_then_default() {
		let env = |key: &str| (key == MODEL_ENV).then(|| String::from("env-model"));
		let config = AiConfig::resolve(env, " https://x/v1 ", "", "pref-model");
		assert_eq!(config.endpoint, "https://x/v1");
		assert_eq!(config.model, "env-model");
		assert_eq!(config.key, "");
		assert!(config.is_configured());
		let config = AiConfig::resolve(|_| None, "", "", "");
		assert_eq!(config.model, DEFAULT_MODEL);
		assert!(!config.is_configured());
	}

	#[test]
	fn reply_content_reads_openai_and_top_level_shapes() {
		let openai = json!({"choices": [{"message": {"content": "hi"}}]});
		assert_eq!(reply_content(&openai).as_deref(), Some("hi"));
		let parts =
			json!({"content": [{"type": "text", "text": "a"}, {"type": "text", "text": "b"}]});
		assert_eq!(reply_content(&parts).as_deref(), Some("ab"));
		let top = json!({"choices": [{"message": {"content": null}}], "content": "top"});
		assert_eq!(reply_content(&top).as_deref(), Some("top"));
		assert_eq!(reply_content(&json!({"choices": []})), None);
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
	fn complete_posts_json_with_bearer_and_parses_the_message() {
		let (url, server) = serve(
			200,
			r#"{"choices":[{"message":{"role":"assistant","content":"```json\n{\"summary\":\"feat: add main\",\"body\":\"Adds an entry point.\"}\n```"}}]}"#,
		);
		let reply = complete(&config(&url, "sekret"), &recompose()).unwrap();
		assert_eq!(reply, AiReply::Message {
			summary: String::from("feat: add main"),
			body:    String::from("Adds an entry point."),
		});
		let request = server.join().unwrap();
		assert!(request.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"));
		let lower = request.to_ascii_lowercase();
		assert!(lower.contains("authorization: bearer sekret\r\n"));
		assert!(lower.contains("content-type: application/json\r\n"));
		let (_, body) = request.split_once("\r\n\r\n").unwrap();
		let body: Value = serde_json::from_str(body).unwrap();
		assert_eq!(body, request_body("test-model", &recompose()));
	}

	#[test]
	fn complete_without_key_sends_no_authorization() {
		let (url, server) = serve(200, r#"{"content":[{"type":"text","text":"**Intent** …"}]}"#);
		let task = AiTask::Explain {
			subject: String::from("s"),
			body:    String::new(),
			patch:   String::new(),
		};
		let reply = complete(&config(&url, ""), &task).unwrap();
		assert_eq!(reply, AiReply::Explanation(String::from("**Intent** …")));
		assert!(
			!server
				.join()
				.unwrap()
				.to_ascii_lowercase()
				.contains("authorization:")
		);
	}

	#[test]
	fn complete_reports_status_with_provider_message() {
		let (url, server) = serve(401, r#"{"error":{"message":"invalid key"}}"#);
		let error = complete(&config(&url, "bad"), &recompose()).unwrap_err();
		assert_eq!(error.to_string(), "AI endpoint answered HTTP 401: invalid key");
		server.join().unwrap();
	}

	#[test]
	fn unconfigured_submit_queues_an_immediate_event() {
		let woken = Arc::new(AtomicU64::new(0));
		let counter = Arc::clone(&woken);
		let ai = Ai::spawn(AiConfig::default(), move || {
			counter.fetch_add(1, Ordering::Relaxed);
		});
		let ticket = ai.submit(recompose());
		assert_eq!(ai.drain(), vec![(ticket, AiEvent::Unconfigured)]);
		assert_eq!(woken.load(Ordering::Relaxed), 1);
		assert!(ai.drain().is_empty());
	}

	#[test]
	fn worker_answers_in_order_and_wakes() {
		let (url, server) = serve(200, r#"{"choices":[{"message":{"content":"Explained."}}]}"#);
		let (sender, woken) = kanal::unbounded();
		let ai = Ai::spawn(config(&url, ""), move || {
			let _ = sender.send(());
		});
		let task =
			AiTask::Explain { subject: String::new(), body: String::new(), patch: String::new() };
		let ticket = ai.submit(task);
		woken.recv_timeout(Duration::from_secs(10)).unwrap();
		assert_eq!(ai.drain(), vec![(
			ticket,
			AiEvent::Reply(AiReply::Explanation(String::from("Explained.")))
		)]);
		server.join().unwrap();
	}
}
