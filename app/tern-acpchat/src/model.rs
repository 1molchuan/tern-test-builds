//! The transcript as the chat keeps it: structured entries folded from ACP
//! updates (`transcript.rs`), never pre-rendered text. Views (`view/*`)
//! derive TSP nodes from these.

use std::{borrow::Cow, path::PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use stencil_acp::{acp, ext, news::Notes};
use stencil_filetype::FileType;

use crate::{clips::Clips, composer, diagnostics::Problem, transcript::Cost};

/// A button on a transcript card (`row role="omp.btn"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardAction {
	/// Run the adapter install again.
	RetryInstall,
	/// Leave the chat for the agent's own interface.
	Passthrough,
	/// Respawn the agent and reopen its session.
	Restart,
	/// Reopen the sign-in overlay.
	SignIn,
	/// Send the failed turn's prompt again.
	Retry,
	/// Copy the error's message.
	CopyError,
	/// Open the model picker.
	ChangeModel,
}

impl CardAction {
	/// The button's label; `name` is the agent's.
	pub fn label(self, name: &str) -> String {
		match self {
			Self::RetryInstall => stencil_i18n::tr!("model.retry").into_owned(),
			Self::Passthrough => stencil_i18n::tr!("model.passthrough", name = name),
			Self::Restart => stencil_i18n::tr!("model.restart").into_owned(),
			Self::SignIn => stencil_i18n::tr!("model.sign_in").into_owned(),
			Self::Retry => stencil_i18n::tr!("model.retry").into_owned(),
			Self::CopyError => stencil_i18n::tr!("model.copy_error").into_owned(),
			Self::ChangeModel => stencil_i18n::tr!("model.change_model").into_owned(),
		}
	}

	/// The button's node key (and its click action).
	pub const fn key(self) -> &'static str {
		match self {
			Self::RetryInstall => "retry",
			Self::Passthrough => "passthrough",
			Self::Restart => "restart",
			Self::SignIn => "sign-in",
			Self::Retry => "retry-turn",
			Self::CopyError => "copy-error",
			Self::ChangeModel => "switch-model",
		}
	}

	/// The shortcut that does the same.
	pub const fn keys(self) -> Option<&'static str> {
		match self {
			Self::Retry => Some("F5"),
			Self::ChangeModel => Some("⌥P"),
			_ => None,
		}
	}
}

/// The color of a notice line (`omp.notice.<tone>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
	/// Neutral information.
	Info,
	/// Something worked.
	Success,
	/// Something degraded.
	Warning,
	/// Something failed.
	Error,
}

impl Tone {
	/// The role suffix and span token.
	pub const fn name(self) -> &'static str {
		match self {
			Self::Info => "info",
			Self::Success => "success",
			Self::Warning => "warning",
			Self::Error => "error",
		}
	}
}

/// How far an adapter install got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupState {
	/// Installing.
	Running,
	/// Installed.
	Done,
	/// The install failed.
	Failed,
}

/// One transcript entry.
#[derive(Clone, Debug)]
pub enum Entry {
	/// The opening card (agent logo, name, version, tip).
	Welcome,
	/// A user prompt.
	User(User),
	/// One assistant turn.
	Turn(Box<Turn>),
	/// A command the user ran themselves (`!command`), as a shell call.
	Shell(Box<Tool>),
	/// A line from the app.
	Notice {
		/// Its color.
		tone: Tone,
		/// The text.
		text: String,
		/// Where the text links to (a saved file's `file://` URL).
		href: Option<String>,
	},
	/// A failure card (`omp.error`) with optional buttons.
	Error {
		/// The head line ("Claude Code exited (exit status: 1)").
		title:   String,
		/// A badge after the title (an RPC code, an exit status).
		code:    Option<String>,
		/// The details (several lines, e.g. the agent's stderr tail).
		message: String,
		/// Buttons under the message.
		actions: Vec<CardAction>,
	},
	/// The adapter install card.
	Setup {
		/// The agent's name ("Setting up {name}").
		name:   String,
		/// The current step.
		step:   String,
		/// Installer output lines.
		output: Vec<String>,
		/// How far it got.
		state:  SetupState,
	},
	/// A background subagent or command ended.
	Receipt(Receipt),
	/// The agent's release notes (`omp.changelog`). For the user alone: they
	/// never reach the agent, a copy or a stored session. `None` once a newer
	/// card replaced it: it draws nothing, and no entry's index moves.
	News(Option<Notes>),
	/// A line where the conversation was cut.
	Divider(Divider),
	/// A side question and its answer (`/btw`): never part of the
	/// conversation.
	Aside(Aside),
}

/// Where the conversation was cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Divider {
	/// The user went back to here.
	Rewound {
		/// How many prompts went with what followed.
		turns: usize,
		/// The rewind can still be undone.
		undo:  bool,
	},
	/// This chat branched off another here.
	Branched,
}

/// A side question (`/btw`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Aside {
	/// What was asked.
	pub question: String,
	/// The answer so far (Markdown).
	pub answer:   String,
	/// Where it stands.
	pub state:    AsideState,
	/// Shown as one line.
	pub folded:   bool,
	/// Why its session stays with the agent, when it does.
	pub left:     Option<String>,
	/// The `messageId` the answer's last chunk carried.
	pub message:  Option<String>,
	/// The call it runs: its id and title.
	pub call:     Option<(String, String)>,
	/// A call came after the last text: the next one is its own paragraph.
	pub split:    bool,
}

impl Aside {
	/// `question`, being asked.
	pub const fn new(question: String) -> Self {
		Self {
			question,
			answer: String::new(),
			state: AsideState::Asking,
			folded: false,
			left: None,
			message: None,
			call: None,
			split: false,
		}
	}

	/// Appends `text` of message `message` to the answer: another message's,
	/// or one after a call, is a paragraph of its own.
	pub fn say(&mut self, text: &str, message: Option<String>) {
		let split = std::mem::take(&mut self.split) || self.message != message;
		if split && !self.answer.is_empty() {
			self.answer.truncate(self.answer.trim_end().len());
			self.answer.push_str("\n\n");
		}
		self.message = message;
		self.call = None;
		self.answer.push_str(text);
	}

	/// Ends as `state`, unless it ended before: whether it did now.
	pub fn end(&mut self, state: AsideState) -> bool {
		let ends = self.state == AsideState::Asking;
		if ends {
			self.state = state;
			self.call = None;
		}
		ends
	}
}

/// Where a side question stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AsideState {
	/// Waiting for the answer, or receiving it.
	Asking,
	/// Answered.
	Done,
	/// It got no answer, and why.
	Failed(String),
	/// Stopped by the user, or the agent went away.
	Stopped,
}

/// A user prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct User {
	/// Inserted into a running turn, which continues after this message.
	pub steer:       bool,
	/// What the user typed.
	pub text:        String,
	/// How many images went with it.
	pub images:      usize,
	/// Preview blob ids for the images with thumbnails.
	pub blobs:       Vec<String>,
	/// Resource links and embedded resources a replay carried, as chips.
	pub attachments: Vec<Attachment>,
	/// The long pastes in [`Self::text`], in order: each shows as a label.
	pub pastes:      Vec<String>,
	/// The images and media files that went with the text, to send again.
	pub sent:        Vec<composer::Attachment>,
	/// What went with the text, as the agent got it or replayed it: a rewind
	/// the agent can't make brings it to a new session. Bounded across the
	/// chat, the older ones going first.
	pub files:       Vec<acp::ContentBlock>,
	/// Its `messageId`, replayed or, from Claude, told soon after it was sent:
	/// replayed chunks of another id start another card.
	pub message:     Option<String>,
	/// The id of the session cursor right before it, once the agent told.
	pub cursor:      Option<String>,
	/// When it was sent (wall-clock ms).
	pub at:          u64,
}

impl User {
	/// Join the text and images of a replayed or echoed ACP prompt. A
	/// following text block locates the pictures between the two runs.
	/// Trailing images alone are also used by older chats as attachments.
	pub fn append_text(&mut self, text: &str, images: usize) {
		if !text.is_empty() && self.images > 0 {
			let placed = composer::image_labels(&self.text).count();
			for n in placed + 1..=self.images {
				self.text.push_str(&composer::image_label(n));
			}
		}
		self.text.push_str(text);
		self.images += images;
	}

	/// Takes the next `piece` of the same message in.
	pub fn join(&mut self, piece: Self) {
		self.append_text(&piece.text, piece.images);
		self.blobs.extend(piece.blobs);
		self.attachments.extend(piece.attachments);
		self.sent.extend(piece.sent);
		self.files.extend(piece.files);
	}

	/// The user's words, with any agent-only routing instructions removed.
	pub fn visible(&self) -> &str {
		tern_mentions::visible(&self.text)
	}

	/// A prompt of `text` sent at `at` with `images`, one optional preview
	/// blob each: those with one show as thumbnails, the rest are counted.
	pub fn live(text: String, images: Vec<Option<String>>, at: u64) -> Self {
		let mut user = Self::new(text, images.len(), at);
		user.blobs = images.into_iter().flatten().collect();
		user
	}

	/// A prompt of `text` with `images` images (counted, not shown), sent at
	/// `at`.
	pub const fn new(text: String, images: usize, at: u64) -> Self {
		Self {
			steer: false,
			text,
			images,
			blobs: Vec::new(),
			attachments: Vec::new(),
			pastes: Vec::new(),
			sent: Vec::new(),
			files: Vec::new(),
			message: None,
			cursor: None,
			at,
		}
	}
}

/// A resource shown as a chip (a resource link, an embedded resource, a
/// blob): its name, type and size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
	/// Its display name (the link's title or name, else the URI's last
	/// segment).
	pub name:  String,
	/// Its URI.
	pub uri:   String,
	/// Its MIME type, when known.
	pub mime:  Option<String>,
	/// Its size in bytes, when known.
	pub size:  Option<u64>,
	/// How many lines of it the agent got, when its text went along
	/// (`@file`).
	pub lines: Option<usize>,
}

impl Attachment {
	/// An ACP audio block, kept in `clips` so it can be played.
	pub fn of_audio(audio: &acp::AudioContent, clips: Option<&Clips>) -> Self {
		let kind = FileType::from_mime(&audio.mime_type);
		let name = kind.map_or(audio.mime_type.as_str(), |kind| kind.label());
		let size = base64_len(&audio.data);
		let uri = clips
			.and_then(|clips| clips.keep(&audio.data, size, kind))
			.and_then(|path| stencil_os::path::file_url(&path))
			.unwrap_or_default();
		Self {
			name: name.to_owned(),
			uri,
			mime: Some(audio.mime_type.clone()),
			size: Some(size),
			lines: None,
		}
	}

	/// Whether it is a recording, by its type.
	pub fn is_audio(&self) -> bool {
		self
			.mime
			.as_deref()
			.and_then(FileType::from_mime)
			.is_some_and(|kind| kind.class() == stencil_filetype::Class::Audio)
	}

	/// A `resource_link`.
	pub fn of_link(link: &acp::ResourceLink) -> Self {
		let name = link
			.title
			.as_deref()
			.filter(|t| !t.is_empty())
			.unwrap_or(&link.name);
		Self {
			name:  if name.is_empty() {
				uri_name(&link.uri).to_owned()
			} else {
				name.to_owned()
			},
			uri:   link.uri.clone(),
			mime:  link.mime_type.clone(),
			size:  link.size.and_then(|s| u64::try_from(s).ok()),
			lines: None,
		}
	}

	/// An embedded resource: text (its size is the text's) or a blob (its
	/// size decoded from the base64 length).
	pub fn of_resource(resource: &acp::EmbeddedResourceResource) -> Option<Self> {
		let mut lines = None;
		let (uri, mime, size) = match resource {
			acp::EmbeddedResourceResource::TextResourceContents(t) => {
				lines = Some(t.text.lines().count());
				(&t.uri, t.mime_type.clone(), t.text.len() as u64)
			},
			acp::EmbeddedResourceResource::BlobResourceContents(b) => {
				(&b.uri, b.mime_type.clone(), base64_len(&b.blob))
			},
			_ => return None,
		};
		let name = stencil_encoding::percent::decode_str(uri_name(uri))
			.unwrap_or_else(|| uri_name(uri).into())
			.into_owned();
		Some(Self { name, uri: uri.clone(), mime, size: Some(size), lines })
	}
}

/// The last non-empty path segment of `uri` (the URI itself when it has
/// none).
fn uri_name(uri: &str) -> &str {
	let path = uri.split(['?', '#']).next().unwrap_or(uri);
	path.rsplit('/').find(|s| !s.is_empty()).unwrap_or(uri)
}

/// The decoded size of base64 `data` (whitespace and padding ignored).
fn base64_len(data: &str) -> u64 {
	let chars = data
		.bytes()
		.filter(|b| !b.is_ascii_whitespace() && *b != b'=')
		.count() as u64;
	chars * 3 / 4
}

/// How a note of the chat's own to the model begins (`app::notes`).
pub const OURS: &str = "[Tern] ";
/// How the conversation before a rewind is told to the model.
pub const PRIOR: &str = "Prior conversation (context only):";
/// How a command the user ran is told to the model.
pub const RAN: &str = "The user ran this shell command in the working directory (context only):";

/// How the notes the chat puts ahead of a prompt for the model alone begin.
pub const NOTES: &[&str] = &[OURS, PRIOR, RAN];

/// Whether a block the agent replays as the user's is one of [`NOTES`]:
/// Claude Code and Codex replay a prompt's blocks without their annotations,
/// so [`assistant_only`] does not know it.
pub fn own_note(block: &acp::ContentBlock) -> bool {
	matches!(block, acp::ContentBlock::Text(t) if NOTES.iter().any(|note| t.text.starts_with(note)))
}

/// Whether a content block is meant for the model only
/// (`annotations.audience` is exactly `["assistant"]`): not shown.
pub fn assistant_only(block: &acp::ContentBlock) -> bool {
	let annotations = match block {
		acp::ContentBlock::Text(t) => t.annotations.as_ref(),
		acp::ContentBlock::Image(i) => i.annotations.as_ref(),
		acp::ContentBlock::Audio(a) => a.annotations.as_ref(),
		acp::ContentBlock::ResourceLink(l) => l.annotations.as_ref(),
		acp::ContentBlock::Resource(r) => r.annotations.as_ref(),
		_ => None,
	};
	matches!(annotations.and_then(|a| a.audience.as_deref()), Some([acp::Role::Assistant]))
}

/// Where a turn stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnStatus {
	/// Streaming.
	Live,
	/// Finished.
	Done,
	/// The prompt request failed.
	Error,
	/// Cancelled by the user.
	Interrupted,
}

/// Token counts of one turn (`PromptResponse.usage`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
	/// All tokens.
	pub total:       u64,
	/// Input tokens.
	pub input:       u64,
	/// Output tokens.
	pub output:      u64,
	/// Prompt tokens read from the cache (`cachedReadTokens`).
	pub cache_read:  u64,
	/// Prompt tokens written to the cache (`cachedWriteTokens`).
	pub cache_write: u64,
	/// Output tokens spent on reasoning (`thoughtTokens`).
	pub reasoning:   u64,
}

impl Tokens {
	/// How much of the prompt came from the cache, in whole percent; `None`
	/// when the cache played no part.
	pub fn cache_hit(&self) -> Option<u64> {
		let prompt = self.input + self.cache_read + self.cache_write;
		(self.cache_read + self.cache_write > 0)
			.then(|| (self.cache_read * 100 + prompt / 2) / prompt.max(1))
	}

	/// `f` of each count of the two.
	pub fn with(self, other: Self, f: impl Fn(u64, u64) -> u64) -> Self {
		Self {
			total:       f(self.total, other.total),
			input:       f(self.input, other.input),
			output:      f(self.output, other.output),
			cache_read:  f(self.cache_read, other.cache_read),
			cache_write: f(self.cache_write, other.cache_write),
			reasoning:   f(self.reasoning, other.reasoning),
		}
	}
}

/// A failed prompt request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
	/// The JSON-RPC error code.
	pub code:    i64,
	/// Its message.
	pub message: String,
}

/// One assistant turn: thoughts, text and tool calls in arrival order.
#[derive(Clone, Debug)]
pub struct Turn {
	/// The parts, in order.
	pub blocks:      Vec<Block>,
	/// Calls subagents made: each is a child of a call in `blocks` (or of
	/// another nested call) through [`Tool::parent`] / [`Tool::children`],
	/// never a block of its own.
	pub nested:      Vec<Tool>,
	/// Where it stands.
	pub status:      TurnStatus,
	/// When it started (wall-clock ms).
	pub started:     u64,
	/// How long it ran, once ended (ms).
	pub took:        Option<u64>,
	/// When the agent first sent anything for it (wall-clock ms).
	pub first:       Option<u64>,
	/// Its tokens, when the agent reported them.
	pub usage:       Option<Tokens>,
	/// What it cost, when the session's cost moved during it.
	pub cost:        Option<Cost>,
	/// Output tokens per second as the agent measured them (Vibe).
	pub rate:        Option<f64>,
	/// The model that answered, when it isn't the one chosen: its name and
	/// the chosen one's.
	pub answered:    Option<(String, String)>,
	/// Why it stopped early ("Stopped at the output limit").
	pub warning:     Option<String>,
	/// The failed request, for `TurnStatus::Error`.
	pub error:       Option<Failure>,
	/// The agent's token accounting (`PromptResponse._meta.quota`): cached
	/// tokens and the per-model split for the usage footer's tooltip.
	pub quota:       Option<stencil_acp::ext::Quota>,
	/// What started a turn with no card of the user's: an agent-initiated
	/// one ("Background", "Goal"), or what the chat asked for itself
	/// ([`Self::own`]); `None` for a turn answering a prompt of the user's.
	pub source:      Option<String>,
	/// The chat, not the agent, started it: it answers a prompt of the
	/// chat's own.
	pub own:         bool,
	/// The agent's per-turn status line (fast-agent's
	/// `_meta["openhands.dev/metrics"].status_line`), shown in the footer.
	pub status_line: Option<String>,
	/// The `messageId` of the last text or thought block: a chunk of another
	/// id starts a new block.
	pub message:     Option<String>,
	/// The session cursor after what the agent did last when it told it.
	pub cursor:      Option<ext::Cursor>,
}

impl Turn {
	/// An empty turn in `status`, started at `now`.
	pub const fn new(status: TurnStatus, now: u64) -> Self {
		Self {
			blocks: Vec::new(),
			nested: Vec::new(),
			status,
			started: now,
			took: None,
			first: None,
			usage: None,
			cost: None,
			rate: None,
			answered: None,
			warning: None,
			error: None,
			quota: None,
			source: None,
			own: false,
			status_line: None,
			message: None,
			cursor: None,
		}
	}

	/// Whether `anchor` is right after the last thing the agent did in the
	/// turn.
	pub fn ends_at(&self, anchor: &ext::Anchor) -> bool {
		use ext::Anchor::{AfterCompaction, AfterMessage, AfterThought, AfterTool};
		self.blocks.iter().rev().find_map(|block| match block {
			Block::Text(_, id) => {
				Some(matches!((id, anchor), (Some(id), AfterMessage(at)) if id == at))
			},
			Block::Thinking(_) => {
				Some(matches!((&self.message, anchor), (Some(id), AfterThought(at)) if id == at))
			},
			Block::Tool(tool) => Some(matches!(anchor, AfterTool(at) if tool.id == *at)),
			Block::Compaction(c) => Some(matches!(anchor, AfterCompaction(at) if c.id == *at)),
			_ => None,
		}) == Some(true)
	}

	/// Whether the turn made calls after its last message with an id.
	pub fn calls_after_message(&self) -> bool {
		self
			.blocks
			.iter()
			.rev()
			.take_while(|block| !matches!(block, Block::Text(_, Some(_))))
			.any(|block| matches!(block, Block::Tool(_)))
	}

	/// The `messageId` of the turn's last text block that has one: where a
	/// rewind to the next prompt cuts the session.
	pub fn last_message(&self) -> Option<&str> {
		self.blocks.iter().rev().find_map(|b| match b {
			Block::Text(_, Some(id)) => Some(id.as_str()),
			_ => None,
		})
	}
}

/// A part of a turn.
#[derive(Clone, Debug)]
pub enum Block {
	/// Markdown text and the `messageId` its chunks carried.
	Text(String, Option<String>),
	/// A thought.
	Thinking(Thinking),
	/// A tool call.
	Tool(Box<Tool>),
	/// The agent's plan (one per turn, replaced on update).
	Plan(Vec<acp::PlanEntry>),
	/// A plan the agent keeps by id (`plan_update`), one per `planId`,
	/// replaced in place on each update.
	PlanDoc(PlanDoc),
	/// An image, by blob id.
	Image(String),
	/// An agent notice (`notice`), in arrival order.
	Notice(Notice),
	/// A context compaction (`compaction_update`), one per `compactionId`.
	Compaction(Compaction),
	/// A background subagent or command of an earlier turn ended.
	Receipt(Receipt),
	/// The agent sending a failed request again on its own, every try of one
	/// wait.
	Retry(Retry),
	/// A resource the agent sent that isn't drawn inline (a blob resource),
	/// as a chip.
	Attachment(Attachment),
}

/// A plan by id (`plan_update` / `plan_removed`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanDoc {
	/// `planId` (the fold key is `<id>/plan`).
	pub id:      String,
	/// What the latest update said.
	pub body:    PlanBody,
	/// `plan_removed` hid it.
	pub removed: bool,
}

/// The content of a [`PlanDoc`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanBody {
	/// Structured entries (the checklist).
	Items(Vec<acp::PlanEntry>),
	/// Inline Markdown.
	Markdown(String),
	/// A file holding the plan.
	File {
		/// Its URI.
		uri:  String,
		/// Its text, read when the update arrived (a local `file://` URI);
		/// `None` shows the URI as a link.
		text: Option<String>,
	},
}

/// An agent's advisory message (ACP `notice`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
	/// Its color, from the severity.
	pub tone:        Tone,
	/// The line that stands alone.
	pub title:       String,
	/// Detail or guidance under it.
	pub description: Option<String>,
}

/// Where a context compaction stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompactionStatus {
	/// Compacting.
	Running,
	/// Compacted.
	Done,
	/// It failed.
	Failed,
	/// It was cancelled (or its turn ended first).
	Cancelled,
}

/// A context compaction, patched by `compaction_update` and grown by
/// `compaction_summary_chunk`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compaction {
	/// `compactionId` (the fold key is `<id>/compaction`).
	pub id:      String,
	/// Where it stands.
	pub status:  CompactionStatus,
	/// The summary of the earlier conversation it kept.
	pub summary: String,
	/// Tokens in context before it.
	pub before:  Option<u64>,
	/// Tokens in context after it.
	pub after:   Option<u64>,
	/// Whether `before` and `after` are the agent's own count of this
	/// compaction.
	pub exact:   bool,
	/// Why it failed.
	pub error:   Option<String>,
	/// When it started (wall-clock ms).
	pub started: u64,
	/// How long it ran, once settled (ms).
	pub took:    Option<u64>,
	/// The context window it made room in.
	pub window:  Option<u64>,
}

impl Compaction {
	/// Whether the context is still over 80% full after it.
	pub const fn still_full(&self) -> bool {
		matches!((self.after, self.window), (Some(after), Some(window)) if after * 5 > window * 4)
	}
}

/// How a background subagent or command ended, where it did in the
/// conversation: its own card may be far above.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
	/// Its call id.
	pub call:  String,
	/// A subagent, else a command.
	pub agent: bool,
	/// What it goes by.
	pub name:  String,
	/// How it ended.
	pub ended: ToolStatus,
	/// How long it ran (ms).
	pub took:  u64,
}

/// A run of retries: the request failed, the agent waits and sends it again.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Retry {
	/// Each failure, oldest first.
	pub tries: Vec<Try>,
	/// The turn went on or ended.
	pub over:  bool,
}

/// One failure of a [`Retry`] and the wait after it. Agents tell different
/// parts of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Try {
	/// Which retry comes next, from 1.
	pub attempt: Option<u32>,
	/// How many the agent makes before it gives up.
	pub of:      Option<u32>,
	/// Why the request failed.
	pub reason:  String,
	/// When it failed (wall-clock ms).
	pub at:      u64,
	/// When the next attempt goes (wall-clock ms).
	pub until:   Option<u64>,
}

/// A thought.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thinking {
	/// Its text.
	pub text:    String,
	/// When it started (wall-clock ms).
	pub started: u64,
	/// How long it lasted, once another block followed (ms).
	pub took:    Option<u64>,
}

/// A tool call's state as the tool node shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolStatus {
	/// Not started.
	Pending,
	/// Running.
	Running,
	/// Finished.
	Done,
	/// Failed.
	Error,
	/// Cut off by an interrupted turn.
	Cancelled,
}

impl ToolStatus {
	/// The status ACP reports.
	pub const fn from_acp(status: acp::ToolCallStatus) -> Self {
		match status {
			acp::ToolCallStatus::InProgress => Self::Running,
			acp::ToolCallStatus::Completed => Self::Done,
			acp::ToolCallStatus::Failed => Self::Error,
			_ => Self::Pending,
		}
	}

	/// Whether the call has settled.
	pub const fn settled(self) -> bool {
		matches!(self, Self::Done | Self::Error | Self::Cancelled)
	}

	/// The `status` prop.
	pub const fn name(self) -> &'static str {
		match self {
			Self::Pending => "pending",
			Self::Running => "running",
			Self::Done => "done",
			Self::Error => "error",
			Self::Cancelled => "cancelled",
		}
	}
}

/// Terminal output an agent streams in a tool's `_meta` (`terminal_info`,
/// `terminal_output`, `terminal_exit`: the Zed convention), kept for display.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TermBuf {
	/// The terminal's id.
	pub id:      String,
	/// Everything it printed.
	pub output:  String,
	/// Its exit code, once it exited.
	pub exit:    Option<i32>,
	/// Whether it exited, also when no exit code came (Claude reports none
	/// for a command that went to the background).
	pub ended:   bool,
	/// How long a command ran in the background, when the agent said (ms);
	/// [`Tool::took`] is only its launch.
	pub took:    Option<u64>,
	/// What the agent said about a background command's end (Claude's
	/// `Background command "…" completed (exit code 0)`).
	pub summary: Option<String>,
	/// The end of the file a background command writes to, followed while it
	/// runs ([`Tool::output_path`]).
	pub tail:    Option<String>,
	/// The user stopped it: however it ended, it didn't fail.
	pub stopped: bool,
}

/// One tool call, merged from `tool_call` and its `tool_call_update`s.
#[derive(Clone, Debug)]
pub struct Tool {
	/// `toolCallId`.
	pub id:         String,
	/// omp's tool name (`bash`, `read`, `edit`, …; see [`tool_name`]).
	pub name:       String,
	/// The name the agent gave (`_meta.tool_name`, `_meta.claudeCode.toolName`
	/// or `name`), before aliasing.
	pub given:      Option<String>,
	/// The call's `_meta`, merged across updates: top-level keys replace,
	/// `claudeCode` merges by key (so `PostToolUse`'s
	/// `claudeCode.toolResponse` stays next to `toolName`). Terminal output
	/// is not kept here (see [`Tool::term`]).
	pub meta:       acp::Meta,
	/// The call that spawned this one (a subagent's call): Claude's
	/// `_meta.claudeCode.parentToolUseId`, or the Codex collab call whose
	/// receiver thread made it.
	pub parent:     Option<String>,
	/// The ids of the calls this one's subagents made, in arrival order (they
	/// live in [`Turn::nested`]).
	pub children:   Vec<String>,
	/// What this call's subagents said (message chunks addressed to it).
	pub said:       String,
	/// What this call's subagents thought.
	pub thought:    String,
	/// ACP's title.
	pub title:      String,
	/// ACP's kind.
	pub kind:       acp::ToolKind,
	/// Where it stands.
	pub status:     ToolStatus,
	/// What it produced.
	pub content:    Vec<acp::ToolCallContent>,
	/// The files it touches.
	pub locations:  Vec<acp::ToolCallLocation>,
	/// Its raw input.
	pub raw_input:  Option<Value>,
	/// Its raw output.
	pub raw_output: Option<Value>,
	/// When it started (wall-clock ms).
	pub started:    u64,
	/// How long it ran, once settled (ms).
	pub took:       Option<u64>,
	/// Terminal output streamed in `_meta`.
	pub term:       Option<TermBuf>,
	/// Uploaded images as (content index, blob id): `image` content items
	/// (a live read's first one from the file it read), and `resource_link`
	/// items naming a local image file (Codex's `view_image` sends only the
	/// path), in content order.
	pub images:     Vec<(usize, String)>,
	/// A state note the card shows (`disconnected`: a subagent whose session
	/// ended without a result, `needs input`: one waiting for the user).
	pub note:       Option<&'static str>,
	/// What is wrong with the files it edited, by absolute path: only files
	/// with problems, and only while no later edit changed them.
	pub problems:   Vec<(PathBuf, Vec<Problem>)>,
}

impl Tool {
	/// A call with nothing known but its id, started at `now`.
	pub fn new(id: String, now: u64) -> Self {
		Self {
			id,
			name: "tool".to_owned(),
			given: None,
			meta: acp::Meta::new(),
			parent: None,
			children: Vec::new(),
			said: String::new(),
			thought: String::new(),
			title: String::new(),
			kind: acp::ToolKind::Other,
			status: ToolStatus::Pending,
			content: Vec::new(),
			locations: Vec::new(),
			raw_input: None,
			raw_output: None,
			started: now,
			took: None,
			term: None,
			images: Vec::new(),
			note: None,
			problems: Vec::new(),
		}
	}

	/// The blob id of the image uploaded for content item `index`.
	pub fn image(&self, index: usize) -> Option<&str> {
		self
			.images
			.iter()
			.find(|(i, _)| *i == index)
			.map(|(_, blob)| blob.as_str())
	}

	/// Whether it is a command whose output the user keeps from the agent
	/// (`!!command`).
	pub fn private(&self) -> bool {
		self
			.raw_input
			.as_ref()
			.is_some_and(|input| input["private"] == true)
	}

	/// Whether this Bash or Monitor call settled while its process runs on: the
	/// agent left its terminal open (a foreground command's result carries its
	/// `terminal_exit`), and closes it when the process ends.
	pub fn detached(&self) -> bool {
		(self.name == "bash" || self.given.as_deref() == Some("Monitor"))
			&& self.status == ToolStatus::Done
			&& self.term.as_ref().is_some_and(|t| !t.ended)
	}

	/// Whether this is a command the agent runs in the background, or ran
	/// there.
	pub fn backgrounded(&self) -> bool {
		let flag = |input: &Value| input.get("run_in_background").and_then(Value::as_bool);
		self.given.as_deref() == Some("Monitor")
			|| self.raw_input.as_ref().and_then(flag) == Some(true)
			|| self.shell_pid().is_some()
			|| self
				.meta
				.get("claudeCode")
				.and_then(|claude| claude.get("toolResponse")?.get("backgroundTaskId"))
				.is_some_and(Value::is_string)
	}

	/// Whether this is Claude's `Workflow`, whose script runs agents in the
	/// background.
	pub fn runs_workflow(&self) -> bool {
		self.given.as_deref() == Some("Workflow")
	}

	/// Whether its card lists the agents its calls stand for, each in a row of
	/// its own: those of a workflow, or the threads of a Codex collab call.
	pub fn lists_agents(&self) -> bool {
		self.runs_workflow()
			|| self.raw_input.as_ref().is_some_and(|input| {
				input.get("receiverThreadIds").is_some() || input.get("agentThreadId").is_some()
			})
	}

	/// What the workflow this call runs is called.
	pub fn workflow_name(&self) -> Option<&str> {
		let response = || {
			let response = self.meta.get("claudeCode")?.get("toolResponse")?;
			response.get("workflowName")?.as_str()
		};
		response()
			.or_else(|| self.raw_input.as_ref()?.get("name")?.as_str())
			.filter(|name| !name.is_empty())
	}

	/// The process of a command `OpenCode` runs in the background: nothing
	/// else tells when it ends.
	pub fn shell_pid(&self) -> Option<u32> {
		let shell = ext::opencode::Shell::from_output(self.raw_output.as_ref()?)?;
		shell.pid.filter(|_| shell.running)
	}

	/// The file a background command writes its output to: Claude's
	/// `toolResponse.backgroundOutputPath`, or the one `OpenCode`'s answer
	/// names.
	pub fn output_path(&self) -> Option<&str> {
		let claude = self.meta.get("claudeCode").and_then(|claude| {
			claude
				.pointer("/toolResponse/backgroundOutputPath")?
				.as_str()
		});
		let named = || {
			self.shell_pid()?;
			self.content.iter().find_map(|content| match content {
				acp::ToolCallContent::Content(content) => match &content.content {
					acp::ContentBlock::Text(text) => text
						.text
						.lines()
						.find_map(|line| line.strip_prefix("Output is streaming to: "))
						.map(str::trim),
					_ => None,
				},
				_ => None,
			})
		};
		claude.or_else(named).filter(|path| !path.is_empty())
	}

	/// The command a shell call runs.
	pub fn command(&self) -> Option<&str> {
		let input = self.raw_input.as_ref()?;
		["command", "CommandLine"]
			.iter()
			.find_map(|key| input.get(*key)?.as_str())
	}

	/// What a command goes by: what the agent says it does, else its first
	/// line.
	pub fn command_name(&self) -> &str {
		let input = self.raw_input.as_ref();
		let named = ["description", "toolSummary", "command", "CommandLine"]
			.iter()
			.find_map(|key| input?.get(*key)?.as_str().filter(|text| !text.is_empty()))
			.unwrap_or(&self.title);
		let line = named.trim().lines().next().unwrap_or_default();
		if line.is_empty() {
			return "Bash";
		}
		&line[..line.floor_char_boundary(240)]
	}

	/// Re-derives [`Tool::name`] (see [`tool_name`]).
	pub fn resolve(&mut self) {
		self.name = tool_name(self).into_owned();
	}

	/// Whether this call joins a run of reads drawn as one group (omp's
	/// `ReadToolGroupComponent`): a `read` of a file, not of a URL.
	pub fn groups_as_read(&self) -> bool {
		self.name == "read"
			&& self
				.raw_input
				.as_ref()
				.is_none_or(|i| i.get("url").is_none())
	}

	/// The terminal ids this call shows: `terminal` content, then the
	/// `_meta` buffer's.
	pub fn terminals(&self) -> impl Iterator<Item = &str> {
		self
			.content
			.iter()
			.filter_map(|c| match c {
				acp::ToolCallContent::Terminal(t) => Some(&*t.terminal_id.0),
				_ => None,
			})
			.chain(self.term.as_ref().map(|t| t.id.as_str()))
	}
}

/// The call a subagent's update belongs to, from its `_meta`: Claude's
/// `claudeCode.parentToolUseId`, else fast-agent's `parentToolCallId`.
pub fn meta_parent(meta: Option<&acp::Meta>) -> Option<String> {
	meta?
		.get("claudeCode")
		.and_then(|c| c.get("parentToolUseId"))
		.and_then(Value::as_str)
		.filter(|s| !s.is_empty())
		.map(str::to_owned)
		.or_else(|| ext::parent_tool_call(meta))
}

/// The name an agent gave a tool, from a call's `_meta` (`tool_name`, then
/// `claudeCode.toolName`).
pub fn meta_name(meta: Option<&acp::Meta>) -> Option<String> {
	let meta = meta?;
	meta
		.get("tool_name")
		.and_then(Value::as_str)
		.or_else(|| meta.get("claudeCode")?.get("toolName")?.as_str())
		.filter(|s| !s.is_empty())
		.map(str::to_owned)
}

/// The canonical name of a call, from everything the call says about
/// itself: one per omp shape the view draws (`bash`, `proc`, `grep`, `glob`,
/// `find`, `read`, `edit`, `write`, `notebook`, `web_search`, `task`, `ask`,
/// `plan_mode`, `skill`, `todo`, `agent_control`, `review`, `compaction`,
/// `eval`, `image` for image generation), an MCP call's `mcp__server__tool`,
/// else `tool`:
///
/// - MCP: a given `mcp__…` name; Codex `mcpToolCall` (`_meta.is_mcp_tool_call`
///   or `rawInput {server, tool}`) and Antigravity's `call_mcp_tool` (`rawInput
///   {ServerName, ToolName}`) → `mcp__<server>__<tool>`; Codex MCP startup
///   failures (title `mcp__<server>__startup`) keep their title.
/// - Copilot's subagent calls, which have no name (`agent_type` and `prompt` in
///   the input) → `task`.
/// - Codex items without a name: guardian reviews (`guardian_assessment:` ids)
///   → `review`; fuzzy file search (`fuzzyFileSearch.` ids) → `find`; collab
///   and legacy subagent items (`receiverThreadIds` / `agentThreadId`) →
///   `task`; `webSearch` → `web_search`; `contextCompaction` → `compaction`;
///   `fileChange` → `edit` (`write` when it adds exactly one file).
/// - A given name through the aliases (Claude's tools, Codex's `exec_command` /
///   `write_stdin` / `view_image`, Antigravity's `run_command` / `edit_file` /
///   `manage_task` / …, common ACP agents'). Codex names non-terminal commands
///   `exec_command` too: their kind decides (`read` → `read`, or `glob` for
///   `List files …`; `search` → `grep`).
/// - Else ACP's kind; an unknown given name (a Codex dynamic tool, a Claude
///   tool without a shape) is `tool`.
pub fn tool_name(tool: &Tool) -> Cow<'static, str> {
	if let Some(mcp) = mcp_name(tool) {
		return Cow::Owned(mcp);
	}
	let input = |key: &str| tool.raw_input.as_ref().and_then(|i| i.get(key));
	if tool.id.starts_with("guardian_assessment:") {
		return Cow::Borrowed("review");
	}
	if tool.id.starts_with("fuzzyFileSearch.") {
		return Cow::Borrowed("find");
	}
	if input("receiverThreadIds").is_some()
		|| input("senderThreadId").is_some()
		|| (input("agentThreadId").is_some() && input("activityKind").is_some())
	{
		return Cow::Borrowed("task");
	}
	if input("type").and_then(Value::as_str) == Some("webSearch")
		|| (tool.given.is_none() && input("query").is_some() && input("action").is_some())
	{
		return Cow::Borrowed("web_search");
	}
	if let Some(given) = tool.given.as_deref() {
		return Cow::Borrowed(alias(&given.to_ascii_lowercase(), tool));
	}
	if input("agent_type").is_some() && input("prompt").is_some() {
		return Cow::Borrowed("task");
	}
	Cow::Borrowed(match tool.kind {
		acp::ToolKind::Think | acp::ToolKind::Other
			if todo_name(&tool.title.to_ascii_lowercase()).is_some() =>
		{
			"todo"
		},
		_ if tool.title == "Run invoke_subagent" => "task",
		acp::ToolKind::Think if tool.title == "Compact conversation" => "compaction",
		acp::ToolKind::Edit if adds_one_file(tool) => "write",
		acp::ToolKind::Edit | acp::ToolKind::Delete | acp::ToolKind::Move => "edit",
		acp::ToolKind::Read | acp::ToolKind::Search => by_kind(tool),
		acp::ToolKind::Execute => "bash",
		acp::ToolKind::Fetch => "read",
		acp::ToolKind::SwitchMode => "plan_mode",
		_ => "tool",
	})
}

/// A given name (lowercased) through the aliases.
fn alias(given: &str, tool: &Tool) -> &'static str {
	match given {
		"bash" | "powershell" | "shell" | "local_shell" | "run_shell_command" | "run_command" => {
			"bash"
		},
		"exec_command" => match tool.kind {
			acp::ToolKind::Read | acp::ToolKind::Search => by_kind(tool),
			_ => "bash",
		},
		"write_stdin" | "bashoutput" | "taskoutput" | "killshell" | "killbash" | "manage_task" => {
			"proc"
		},
		"read" | "read_file" | "view_image" | "webfetch" | "web_fetch" | "fetch" => "read",
		"notebookedit" | "notebookread" => "notebook",
		"edit" | "multiedit" | "apply_patch" | "patch" | "replace" | "str_replace" | "edit_file" => {
			"edit"
		},
		"write" | "write_file" | "create_file" => "write",
		"grep" | "search_file_content" => "grep",
		"glob" | "ls" | "list_directory" => "glob",
		"find" | "fuzzy_file_search" => "find",
		"websearch" | "web_search" | "google_web_search" | "search_web" => "web_search",
		"task" | "agent" | "invoke_subagent" | "subagent" | "workflow" => "task",
		_ if todo_name(given).is_some() => "todo",
		"exitplanmode" | "enterplanmode" | "createplan" => "plan_mode",
		"askuserquestion" | "ask_user_question" | "question" | "ask" => "ask",
		// OpenCode's code mode.
		"execute"
			if tool
				.raw_input
				.as_ref()
				.is_some_and(|i| i.get("code").is_some()) =>
		{
			"eval"
		},
		"skill" => "skill",
		"sendmessage" | "taskstop" | "listagents" | "monitor" | "send_message"
		| "manage_subagents" => "agent_control",
		"compact" => "compaction",
		"generateimage" | "generate_image" | "image_generation" | "imagegeneration" => "image",
		_ => "tool",
	}
}

/// The operation behind a todo card. Some ACP agents only send the tool's
/// title, and others use snake case for the same calls.
pub fn todo_name(lower: &str) -> Option<&'static str> {
	Some(match lower {
		"todowrite" | "todo_write" | "write_todos" | "todo" | "updatetodos" | "update_todos"
		| "update_plan" => "TodoWrite",
		"taskcreate" | "task_create" => "TaskCreate",
		"taskupdate" | "task_update" => "TaskUpdate",
		"tasklist" | "task_list" => "TaskList",
		"taskget" | "task_get" => "TaskGet",
		_ => return None,
	})
}

/// A read- or search-kind call without a telling name (Codex's non-terminal
/// commands): `List files …` → `glob`, other reads → `read`, searches → `grep`.
fn by_kind(tool: &Tool) -> &'static str {
	match tool.kind {
		acp::ToolKind::Search => "grep",
		_ if tool.title.starts_with("List files") => "glob",
		_ => "read",
	}
}

/// Whether the call's diffs add exactly one file (Codex `fileChange` with one
/// `add` block: omp's write).
fn adds_one_file(tool: &Tool) -> bool {
	let mut diffs = tool.content.iter().filter_map(|c| match c {
		acp::ToolCallContent::Diff(d) => Some(d),
		_ => None,
	});
	matches!((diffs.next(), diffs.next()), (Some(d), None) if d.old_text.is_none())
}

/// An MCP call's `mcp__server__tool` name.
fn mcp_name(tool: &Tool) -> Option<String> {
	if let Some(given) = tool.given.as_deref()
		&& given.starts_with("mcp__")
	{
		return Some(given.to_owned());
	}
	let input = tool.raw_input.as_ref();
	let field = |key: &str| input?.get(key)?.as_str().filter(|s| !s.is_empty());
	let flagged = tool
		.meta
		.get("is_mcp_tool_call")
		.and_then(Value::as_bool)
		.unwrap_or(false);
	if let (Some(server), Some(name)) = (field("server"), field("tool"))
		&& (flagged || input.is_some_and(|i| i.get("arguments").is_some()))
	{
		return Some(format!("mcp__{server}__{name}"));
	}
	if tool.given.as_deref() == Some("call_mcp_tool")
		&& let (Some(server), Some(name)) = (field("ServerName"), field("ToolName"))
	{
		return Some(format!("mcp__{server}__{name}"));
	}
	if flagged && let Some(rest) = tool.title.strip_prefix("mcp.") {
		let (server, name) = rest.split_once('.')?;
		return Some(format!("mcp__{server}__{name}"));
	}
	(tool.given.is_none() && tool.title.starts_with("mcp__") && !tool.title.contains(' '))
		.then(|| tool.title.clone())
}
