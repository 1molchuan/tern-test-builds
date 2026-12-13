//! Inline AI Assistant: anchored glass prompt bar + live streaming inline
//! diff hunks with per-hunk Accept/Reject, Accept All (`⌘⏎`), Reject All
//! (`Esc`), quick-action chips, and follow-up refinement.
//!
//! While a session is active, the document stays untouched until accepted:
//! - Original lines slated for removal/replacement are tinted red (`TINT_DEL`)
//!   with word-level diff highlights.
//! - Proposed inserted lines render directly below them as green phantom rows
//!   (`PHANTOM_AI_ADD`, `TINT_ADD`, `GIT_ADD`) via [`DisplayMap`].
//! - Accepting commits all accepted hunks in a single clean undoable
//!   [`Transaction`] (`EditKind::Replace`) so `⌘Z` reverts the entire AI
//!   transform in one step and OT syncs it cleanly to the daemon hub.

use std::ops::Range;

use smallvec::SmallVec;
use stencil_icons::Icon;
use stencil_textbuf::{ChangeSet, EditKind, Selection, Selections, Transaction};
use stencil_ui::{Event, Key, NodeId, Ui, css::Property as P, ui};

use crate::{CodeHost, CodeMut, CodeView, Document, eol_str, git};

/// Maximum context bytes gathered before the selected range.
const PREFIX_CONTEXT_BYTES: usize = 3_000;
/// Maximum context bytes gathered after the selected range.
const SUFFIX_CONTEXT_BYTES: usize = 2_000;
/// Maximum Myers edit distance before collapsing into one replacement hunk.
const MAX_DIFF_EDIT: usize = 4_096;
/// Maximum lines in one hunk for word-level diffing.
const MAX_WORD_DIFF_LINES: usize = 128;

/// Built-in quick-action prompt chips shown in the inline assistant bar.
pub const QUICK_ACTIONS: [(&str, &str); 5] = [
	("Fix", "Fix any bugs or issues in this code while preserving behavior."),
	("Refactor", "Refactor this code for clarity and maintainability."),
	("Explain", "Add concise explanatory comments describing how this code works."),
	("Add Tests", "Add thorough unit tests for this code."),
	("Document", "Add clear documentation comments for this code."),
];

/// Request handed to [`CodeHost::inline_ai_submit`] when the user submits or
/// refines an inline edit prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineAiRequest {
	/// User instruction (or follow-up refinement).
	pub prompt:         String,
	/// Original text of the targeted line range.
	pub selected_text:  String,
	/// Document byte range targeted for replacement.
	pub anchor_range:   Range<usize>,
	/// Zero-based line range targeted for replacement.
	pub anchor_lines:   Range<usize>,
	/// Surrounding code immediately before `anchor_range`.
	pub prefix_context: String,
	/// Surrounding code immediately after `anchor_range`.
	pub suffix_context: String,
	/// Language display name, if known.
	pub language:       Option<String>,
	/// Prior `(prompt, proposed_code)` turns for follow-up refinement.
	pub history:        Vec<(String, String)>,
}

/// Lifecycle state of an [`InlineAiSession`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InlineAiStatus {
	/// Prompt bar is open, awaiting user input.
	Idle,
	/// Provider is streaming chunks; diff hunks update live.
	Streaming,
	/// Response finished; user can accept/reject individual hunks or refine.
	Review,
	/// Provider reported an error; user can retry or dismiss.
	Error(String),
}

/// Resolution state of one [`AiHunk`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HunkState {
	/// Awaiting user decision.
	Pending,
	/// Marked accepted (will be applied on commit).
	Accepted,
	/// Marked rejected (original lines kept untouched).
	Rejected,
}

/// One diff hunk between the original targeted lines and the AI's proposal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiHunk {
	/// Stable hunk id within the current diff pass.
	pub id:        usize,
	/// Zero-based line range within `original_lines`.
	pub old_lines: Range<usize>,
	/// Zero-based line range within `proposed_lines`.
	pub new_lines: Range<usize>,
	/// Original lines removed/replaced by this hunk.
	pub deleted:   Vec<String>,
	/// Proposed lines inserted by this hunk.
	pub inserted:  Vec<String>,
	/// Current decision state.
	pub state:     HunkState,
	/// Word-level changed byte ranges on each line of `deleted`.
	pub word_old:  Vec<git::Marks>,
	/// Word-level changed byte ranges on each line of `inserted`.
	pub word_new:  Vec<git::Marks>,
}

/// Mounted DOM nodes for the floating glass prompt bar and per-hunk controls.
struct BarNodes {
	/// `.ed-ai-bar` floating glass container.
	root:     NodeId,
	/// `<input>` prompt field.
	input:    NodeId,
	/// Provider/model badge.
	provider: NodeId,
	/// Status / spinner / error line.
	status:   NodeId,
	/// Footer row containing hunk count, Accept All, Reject All.
	actions:  NodeId,
	/// Hunk summary counter text.
	summary:  NodeId,
	/// Per-hunk floating Accept/Reject controls `(hunk_id, node)`.
	hunks:    Vec<(usize, NodeId)>,
}

/// Active inline AI edit session anchored to a document range.
pub struct InlineAiSession {
	/// Document byte range targeted for replacement (line-aligned).
	pub anchor_range:   Range<usize>,
	/// Zero-based line range targeted for replacement.
	pub anchor_lines:   Range<usize>,
	/// Original text snapshot of `anchor_range`.
	pub original_text:  String,
	/// Original lines (without line terminators).
	pub original_lines: Vec<String>,
	/// Whether `original_text` ended with a line break.
	trailing_newline:   bool,
	/// Document version when opened.
	pub base_version:   u64,
	/// Most recent submitted prompt.
	pub prompt:         String,
	/// Prior `(prompt, proposed_code)` turns for follow-up refinement.
	pub history:        Vec<(String, String)>,
	/// Current session status.
	pub status:         InlineAiStatus,
	/// Display label of the active AI model/provider.
	pub provider_label: String,
	/// Raw streamed output from the provider.
	pub streamed_raw:   String,
	/// Fence-stripped proposed code text.
	pub proposed_text:  String,
	/// Proposed lines (without line terminators).
	pub proposed_lines: Vec<String>,
	/// Live diff hunks between `original_lines` and `proposed_lines`.
	pub hunks:          Vec<AiHunk>,
	/// Floating UI nodes (present while mounted).
	nodes:              Option<BarNodes>,
}

impl InlineAiSession {
	/// Creates a headless session targeting `anchor_lines` / `anchor_range`
	/// with `original_text`.
	pub fn new(
		anchor_range: Range<usize>,
		anchor_lines: Range<usize>,
		original_text: String,
		base_version: u64,
		provider_label: impl Into<String>,
	) -> Self {
		let trailing_newline = original_text.ends_with('\n') || original_text.ends_with('\r');
		let original_lines = split_lines_lossless(&original_text);
		Self {
			anchor_range,
			anchor_lines,
			original_text,
			original_lines,
			trailing_newline,
			base_version,
			prompt: String::new(),
			history: Vec::new(),
			status: InlineAiStatus::Idle,
			provider_label: provider_label.into(),
			streamed_raw: String::new(),
			proposed_text: String::new(),
			proposed_lines: Vec::new(),
			hunks: Vec::new(),
			nodes: None,
		}
	}

	/// Appends a streamed chunk and recomputes inline diff hunks live.
	pub fn push_chunk(&mut self, chunk: &str) {
		if chunk.is_empty() {
			return;
		}
		self.streamed_raw.push_str(chunk);
		self.recompute_diff();
	}

	/// Replaces the streamed output cleanly and recomputes inline diff hunks.
	pub fn set_proposed(&mut self, proposed: &str) {
		proposed.clone_into(&mut self.streamed_raw);
		self.recompute_diff();
	}

	/// Recomputes `proposed_text`, `proposed_lines`, and `hunks` from
	/// `streamed_raw`.
	fn recompute_diff(&mut self) {
		self.proposed_text = extract_code_from_stream(&self.streamed_raw);
		self.proposed_lines = split_lines_lossless(&self.proposed_text);
		self.hunks = compute_hunks(&self.original_lines, &self.proposed_lines);
	}

	/// Number of hunks still in [`HunkState::Pending`].
	pub fn pending_count(&self) -> usize {
		self
			.hunks
			.iter()
			.filter(|h| h.state == HunkState::Pending)
			.count()
	}

	/// Number of hunks currently marked [`HunkState::Accepted`].
	pub fn accepted_count(&self) -> usize {
		self
			.hunks
			.iter()
			.filter(|h| h.state == HunkState::Accepted)
			.count()
	}

	/// Marks hunk `hunk_id` as accepted; returns `true` if found.
	pub fn mark_hunk_accepted(&mut self, hunk_id: usize) -> bool {
		let Some(h) = self.hunks.iter_mut().find(|h| h.id == hunk_id) else {
			return false;
		};
		h.state = HunkState::Accepted;
		true
	}

	/// Marks hunk `hunk_id` as rejected; returns `true` if found.
	pub fn mark_hunk_rejected(&mut self, hunk_id: usize) -> bool {
		let Some(h) = self.hunks.iter_mut().find(|h| h.id == hunk_id) else {
			return false;
		};
		h.state = HunkState::Rejected;
		true
	}

	/// Composes the final replacement string for `anchor_range` using `eol`.
	///
	/// When `accept_pending` is `true`, both [`HunkState::Accepted`] and
	/// [`HunkState::Pending`] hunks apply (Accept All); otherwise only
	/// explicitly [`HunkState::Accepted`] hunks apply.
	pub fn compose_result(&self, eol: &str, accept_pending: bool) -> String {
		let mut out_lines: Vec<&str> = Vec::with_capacity(self.original_lines.len() + 8);
		let mut cursor = 0usize;
		for h in &self.hunks {
			while cursor < h.old_lines.start && cursor < self.original_lines.len() {
				out_lines.push(&self.original_lines[cursor]);
				cursor += 1;
			}
			let apply =
				h.state == HunkState::Accepted || (accept_pending && h.state == HunkState::Pending);
			if apply {
				for line in &h.inserted {
					out_lines.push(line.as_str());
				}
			} else {
				for line in &h.deleted {
					out_lines.push(line.as_str());
				}
			}
			cursor = h.old_lines.end;
		}
		while cursor < self.original_lines.len() {
			out_lines.push(&self.original_lines[cursor]);
			cursor += 1;
		}
		let mut result = out_lines.join(eol);
		if self.trailing_newline && !out_lines.is_empty() {
			result.push_str(eol);
		}
		result
	}

	/// Builds a single clean undoable [`Transaction`] replacing `anchor_range`
	/// with the composed accepted hunks (`None` when the resulting text equals
	/// `original_text`).
	pub fn build_commit_transaction(
		&self,
		doc: &Document,
		before: Selections,
		now: f64,
		accept_pending: bool,
	) -> Option<Transaction> {
		let eol = eol_str(doc.meta.stored.newline);
		let replacement = self.compose_result(eol, accept_pending);
		if replacement == self.original_text {
			return None;
		}
		let doc_len = doc.text.len();
		let start = self.anchor_range.start.min(doc_len);
		let end = self.anchor_range.end.min(doc_len).max(start);
		let mut b = ChangeSet::builder(doc_len);
		b.replace(start..end, replacement.as_str());
		let changes = b.finish();
		let caret = start + replacement.len();
		let after = Selections::single(Selection::caret(caret));
		Some(Transaction { changes, before, after, kind: EditKind::Replace, at_ms: now })
	}

	/// Returns `(anchor_line, count)` pairs for green phantom inserted rows of
	/// active (non-rejected) hunks.
	pub fn phantom_rows(&self) -> Vec<(usize, u32)> {
		let mut rows = Vec::new();
		for h in &self.hunks {
			if h.state == HunkState::Rejected || h.inserted.is_empty() {
				continue;
			}
			let at = self.anchor_lines.start + h.old_lines.end;
			rows.push((at, h.inserted.len() as u32));
		}
		rows
	}

	/// Number of inline-AI inserted phantom rows anchored above `line`.
	pub fn phantoms_above(&self, line: usize) -> u32 {
		self
			.hunks
			.iter()
			.filter(|h| h.state != HunkState::Rejected && !h.inserted.is_empty())
			.filter(|h| self.anchor_lines.start + h.old_lines.end == line)
			.map(|h| h.inserted.len() as u32)
			.sum()
	}

	/// The `k`-th inline-AI inserted phantom line anchored above `line`, plus
	/// its word-level diff marks.
	pub fn phantom_line(&self, line: usize, k: u32) -> Option<(&str, Option<&git::Marks>)> {
		let mut offset = k as usize;
		for h in &self.hunks {
			if h.state == HunkState::Rejected || h.inserted.is_empty() {
				continue;
			}
			if self.anchor_lines.start + h.old_lines.end != line {
				continue;
			}
			if offset < h.inserted.len() {
				return Some((h.inserted[offset].as_str(), h.word_new.get(offset)));
			}
			offset -= h.inserted.len();
		}
		None
	}

	/// Whether document line `line` is slated for deletion/replacement in an
	/// active (non-rejected) hunk, returning its word-level marks if any.
	pub fn deleted_line_marks(&self, line: usize) -> Option<Option<&git::Marks>> {
		if line < self.anchor_lines.start || line >= self.anchor_lines.end {
			return None;
		}
		let rel = line - self.anchor_lines.start;
		for h in &self.hunks {
			if h.state == HunkState::Rejected {
				continue;
			}
			if h.old_lines.contains(&rel) {
				return Some(h.word_old.get(rel - h.old_lines.start));
			}
		}
		None
	}
}

/// Splits `text` into lines without their `\r\n` or `\n` terminators.
/// An empty string produces an empty `Vec`.
pub(crate) fn split_lines_lossless(text: &str) -> Vec<String> {
	if text.is_empty() {
		return Vec::new();
	}
	let trimmed = text
		.strip_suffix("\r\n")
		.or_else(|| text.strip_suffix('\n'))
		.or_else(|| text.strip_suffix('\r'))
		.unwrap_or(text);
	if trimmed.is_empty() && text.len() <= 2 {
		return vec![String::new()];
	}
	trimmed
		.split('\n')
		.map(|line| line.strip_suffix('\r').unwrap_or(line).to_owned())
		.collect()
}

/// Strips optional surrounding markdown code fences from streamed AI output
/// (handles partial opening fences while streaming).
pub fn extract_code_from_stream(raw: &str) -> String {
	let trimmed_start = raw.trim_start_matches(['\r', '\n']);
	let Some(after_open) = trimmed_start.strip_prefix("```") else {
		return raw.to_owned();
	};
	// Wait until the opening fence line finishes (` ```rust\n`).
	let Some((_, body)) = after_open.split_once('\n') else {
		return String::new();
	};
	// Strip a closing ``` fence at the end when present.
	let body = body.trim_end_matches([' ', '\t']);
	if let Some(before_close) = body.strip_suffix("```") {
		let before_close = before_close
			.strip_suffix("\r\n")
			.or_else(|| before_close.strip_suffix('\n'))
			.unwrap_or(before_close);
		return before_close.to_owned();
	}
	if let Some(before_close) = body
		.strip_suffix("```\n")
		.or_else(|| body.strip_suffix("```\r\n"))
	{
		let before_close = before_close
			.strip_suffix("\r\n")
			.or_else(|| before_close.strip_suffix('\n'))
			.unwrap_or(before_close);
		return before_close.to_owned();
	}
	body.to_owned()
}

/// Computes line and word-level diff hunks between `old` and `new` lines.
pub fn compute_hunks(old: &[String], new: &[String]) -> Vec<AiHunk> {
	let old_hashes: Vec<u64> = old
		.iter()
		.map(|s| stencil_hash::hash(s.as_bytes()))
		.collect();
	let new_hashes: Vec<u64> = new
		.iter()
		.map(|s| stencil_hash::hash(s.as_bytes()))
		.collect();
	let prefix = old_hashes
		.iter()
		.zip(&new_hashes)
		.take_while(|(a, b)| a == b)
		.count();
	let suffix = old_hashes[prefix..]
		.iter()
		.rev()
		.zip(new_hashes[prefix..].iter().rev())
		.take_while(|(a, b)| a == b)
		.count();
	let o_mid = &old_hashes[prefix..old_hashes.len() - suffix];
	let n_mid = &new_hashes[prefix..new_hashes.len() - suffix];
	if o_mid.is_empty() && n_mid.is_empty() {
		return Vec::new();
	}
	let mut raw: Vec<(Range<usize>, Range<usize>)> = Vec::new();
	if o_mid.is_empty() {
		raw.push((prefix..prefix, prefix..prefix + n_mid.len()));
	} else if n_mid.is_empty() {
		raw.push((prefix..prefix + o_mid.len(), prefix..prefix));
	} else if let Some(runs) = stencil_diff::myers_diff_bounded(o_mid, n_mid, MAX_DIFF_EDIT) {
		let (mut oi, mut ni) = (prefix, prefix);
		for run in runs {
			let count = run.count as usize;
			if run.removed {
				match raw.last_mut() {
					Some((ro, rn)) if ro.end == oi && rn.end == ni => {
						ro.end = oi + count;
					},
					_ => raw.push((oi..oi + count, ni..ni)),
				}
				oi += count;
			} else if run.added {
				match raw.last_mut() {
					Some((ro, rn)) if ro.end == oi && rn.end == ni => {
						rn.end = ni + count;
					},
					_ => raw.push((oi..oi, ni..ni + count)),
				}
				ni += count;
			} else {
				oi += count;
				ni += count;
			}
		}
	} else {
		raw.push((prefix..prefix + o_mid.len(), prefix..prefix + n_mid.len()));
	}

	raw.into_iter()
		.enumerate()
		.map(|(id, (old_lines, new_lines))| {
			let deleted: Vec<String> = old[old_lines.clone()].to_vec();
			let inserted: Vec<String> = new[new_lines.clone()].to_vec();
			let (word_old, word_new) = compute_word_marks(&deleted, &inserted);
			AiHunk {
				id,
				old_lines,
				new_lines,
				deleted,
				inserted,
				state: HunkState::Pending,
				word_old,
				word_new,
			}
		})
		.collect()
}

/// Computes word-level diff marks for paired deleted and inserted lines.
fn compute_word_marks(
	deleted: &[String],
	inserted: &[String],
) -> (Vec<git::Marks>, Vec<git::Marks>) {
	let mut word_old = vec![SmallVec::new(); deleted.len()];
	let mut word_new = vec![SmallVec::new(); inserted.len()];
	let pairs = deleted.len().min(inserted.len()).min(MAX_WORD_DIFF_LINES);
	for i in 0..pairs {
		let (o, n) = stencil_diff::word_ranges(&deleted[i], &inserted[i]);
		word_old[i] = o
			.into_iter()
			.map(|r| r.start as u32..r.end as u32)
			.collect();
		word_new[i] = n
			.into_iter()
			.map(|r| r.start as u32..r.end as u32)
			.collect();
	}
	(word_old, word_new)
}

/// Computes the line-aligned target range `(anchor_range, anchor_lines)` for
/// the primary selection (or current caret line when selection is empty).
fn target_range(doc: &Document, sel: Selection) -> (Range<usize>, Range<usize>) {
	let text = &doc.text;
	let range = sel.range();
	let start_line = text.byte_to_line(range.start.min(text.len()));
	let end_line = if sel.is_empty() {
		start_line + 1
	} else {
		let end = range.end.min(text.len());
		let line = text.byte_to_line(end);
		if line > start_line && text.line_to_byte(line) == end {
			line
		} else {
			line + 1
		}
	};
	let end_line = end_line.min(text.len_lines()).max(start_line + 1);
	let byte_start = text.line_to_byte(start_line);
	let last_line = end_line - 1;
	let byte_end = text.line_range(last_line).end + text.line_end_len(last_line);
	(byte_start..byte_end, start_line..end_line)
}

impl CodeView {
	/// Opens the Inline AI Assistant bar anchored to the current selection (or
	/// primary caret line). Dismisses any active ghost text.
	pub fn open_inline_ai<A: CodeHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		provider_label: &str,
	) {
		self.catch_up(doc);
		if doc.read_only() {
			return;
		}
		self.clear_ghost_text(ui, doc);
		self.close_inline_ai(ui, doc);
		let sel = self.sels.primary();
		let (anchor_range, anchor_lines) = target_range(doc, sel);
		let original_text = doc.text.text(anchor_range.clone()).into_owned();
		let mut session = InlineAiSession::new(
			anchor_range,
			anchor_lines,
			original_text,
			doc.version,
			provider_label,
		);
		session.nodes = Some(mount_bar(ui, self.nodes.root, self.id, self.slot, provider_label));
		let input = session.nodes.as_ref().map(|n| n.input);
		self.inline_ai = Some(session);
		self.place_inline_ai(ui, doc);
		if let Some(input) = input {
			ui.focus(input);
		}
	}

	/// Whether an inline AI session is currently open.
	pub const fn has_inline_ai(&self) -> bool {
		self.inline_ai.is_some()
	}

	/// Current inline AI session, if open.
	pub const fn inline_ai(&self) -> Option<&InlineAiSession> {
		self.inline_ai.as_ref()
	}

	/// Updates the provider badge label shown in the inline AI bar.
	pub fn set_inline_ai_provider<A: 'static>(&mut self, ui: &mut Ui<A>, label: &str) {
		let Some(session) = self.inline_ai.as_mut() else {
			return;
		};
		label.clone_into(&mut session.provider_label);
		if let Some(nodes) = &session.nodes {
			ui.set_text(nodes.provider, label);
		}
	}

	/// Closes the inline AI session and removes its floating bar and diff
	/// previews, returning focus to the editor.
	pub fn close_inline_ai<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		let Some(session) = self.inline_ai.take() else {
			return;
		};
		unmount_bar(ui, session.nodes);
		self.invalidate_inline_ai_rows();
		self.sync_phantoms(true);
		self.layout(ui, doc);
		self.focus(ui);
	}

	/// Submits `prompt` for the active inline AI session, returning the
	/// constructed [`InlineAiRequest`] for the host to dispatch.
	pub fn submit_inline_ai<A: CodeHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		prompt: &str,
	) -> Option<InlineAiRequest> {
		self.catch_up(doc);
		let prompt = prompt.trim();
		if prompt.is_empty() {
			return None;
		}
		let session = self.inline_ai.as_mut()?;
		// Record previous turn into follow-up history when refining.
		if !session.prompt.is_empty() && !session.proposed_text.is_empty() {
			let prev_prompt = std::mem::take(&mut session.prompt);
			let prev_code = session.proposed_text.clone();
			session.history.push((prev_prompt, prev_code));
		}
		prompt.clone_into(&mut session.prompt);
		session.status = InlineAiStatus::Streaming;
		session.streamed_raw.clear();
		session.proposed_text.clear();
		session.proposed_lines.clear();
		session.hunks.clear();
		let anchor_range = session.anchor_range.clone();
		let anchor_lines = session.anchor_lines.clone();
		let selected_text = session.original_text.clone();
		let history = session.history.clone();

		let text = &doc.text;
		let pre_start = text.floor_char(anchor_range.start.saturating_sub(PREFIX_CONTEXT_BYTES));
		let prefix_context = text
			.text(pre_start..anchor_range.start.min(text.len()))
			.into_owned();
		let suf_end = text.ceil_char((anchor_range.end + SUFFIX_CONTEXT_BYTES).min(text.len()));
		let suffix_context = text
			.text(anchor_range.end.min(text.len())..suf_end)
			.into_owned();
		let language = crate::language_name(&doc.meta.grammar());

		self.sync_inline_ai_ui(ui, doc);
		Some(InlineAiRequest {
			prompt: prompt.to_owned(),
			selected_text,
			anchor_range,
			anchor_lines,
			prefix_context,
			suffix_context,
			language,
			history,
		})
	}

	/// Appends a streamed response chunk and updates inline diff hunks live.
	pub fn push_inline_ai_chunk<A: CodeHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &Document,
		chunk: &str,
	) {
		let Some(session) = self.inline_ai.as_mut() else {
			return;
		};
		if !matches!(session.status, InlineAiStatus::Streaming) {
			return;
		}
		session.push_chunk(chunk);
		self.refresh_inline_ai_diff(ui, doc);
	}

	/// Marks streaming complete and transitions to [`InlineAiStatus::Review`].
	pub fn finish_inline_ai<A: CodeHost>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		let Some(session) = self.inline_ai.as_mut() else {
			return;
		};
		session.status = InlineAiStatus::Review;
		session.recompute_diff();
		self.refresh_inline_ai_diff(ui, doc);
	}

	/// Marks the active request as failed with `error`.
	pub fn fail_inline_ai<A: CodeHost>(&mut self, ui: &mut Ui<A>, doc: &Document, error: &str) {
		let Some(session) = self.inline_ai.as_mut() else {
			return;
		};
		session.status = InlineAiStatus::Error(error.to_owned());
		self.sync_inline_ai_ui(ui, doc);
	}

	/// Accepts a single hunk `hunk_id`. When no pending hunks remain, commits
	/// all accepted hunks in one clean undoable [`Transaction`] and closes the
	/// session.
	pub fn accept_inline_ai_hunk<A: CodeHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &mut Document,
		hunk_id: usize,
	) -> Option<Transaction> {
		let all_settled = {
			let session = self.inline_ai.as_mut()?;
			if !session.mark_hunk_accepted(hunk_id) {
				return None;
			}
			session.pending_count() == 0
		};
		if all_settled {
			return self.commit_inline_ai(ui, doc, false);
		}
		self.refresh_inline_ai_diff(ui, doc);
		None
	}

	/// Rejects a single hunk `hunk_id`. When no pending hunks remain, commits
	/// any previously accepted hunks (if any) and closes the session.
	pub fn reject_inline_ai_hunk<A: CodeHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &mut Document,
		hunk_id: usize,
	) -> Option<Transaction> {
		let (all_settled, any_accepted) = {
			let session = self.inline_ai.as_mut()?;
			if !session.mark_hunk_rejected(hunk_id) {
				return None;
			}
			(session.pending_count() == 0, session.accepted_count() > 0)
		};
		if all_settled {
			if any_accepted {
				return self.commit_inline_ai(ui, doc, false);
			}
			self.close_inline_ai(ui, doc);
			return None;
		}
		self.refresh_inline_ai_diff(ui, doc);
		None
	}

	/// Accepts all pending and accepted hunks in one clean undoable
	/// [`Transaction`] and closes the session.
	pub fn accept_all_inline_ai<A: CodeHost>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &mut Document,
	) -> Option<Transaction> {
		self.commit_inline_ai(ui, doc, true)
	}

	/// Rejects all hunks and closes the inline AI session without modifying
	/// the document.
	pub fn reject_all_inline_ai<A: 'static>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		self.close_inline_ai(ui, doc);
	}

	/// Applies accepted (and optionally pending) hunks as one undoable
	/// [`Transaction`], closes the bar, and returns the transaction.
	fn commit_inline_ai<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		doc: &mut Document,
		accept_pending: bool,
	) -> Option<Transaction> {
		self.catch_up(doc);
		if doc.read_only() {
			self.close_inline_ai(ui, doc);
			return None;
		}
		let session = self.inline_ai.take()?;
		let tx = session.build_commit_transaction(doc, self.sels.clone(), ui.now, accept_pending);
		unmount_bar(ui, session.nodes);
		self.invalidate_inline_ai_rows();
		self.sync_phantoms(true);
		if let Some(tx) = tx {
			self.apply(ui, doc, &tx);
			self.focus(ui);
			Some(tx)
		} else {
			self.layout(ui, doc);
			self.focus(ui);
			None
		}
	}

	/// Invalidates rows touched by inline AI diff previews and updates DOM UI.
	fn refresh_inline_ai_diff<A: CodeHost>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		self.invalidate_inline_ai_rows();
		self.sync_phantoms(true);
		self.sync_inline_ai_ui(ui, doc);
		self.layout(ui, doc);
	}

	/// Marks all inline-AI affected frame rows dirty for refill.
	fn invalidate_inline_ai_rows(&self) {
		for row in &mut self.rows.frame.borrow_mut().rows {
			if row.ghost.is_some() || row.tint != 0 {
				row.line = usize::MAX;
			}
		}
	}

	/// Synchronizes the floating glass bar's text, status, actions, and
	/// per-hunk Accept/Reject micro-toolbars.
	fn sync_inline_ai_ui<A: CodeHost>(&mut self, ui: &mut Ui<A>, doc: &Document) {
		let (id, slot) = (self.id, self.slot);
		let root = self.nodes.root;
		let Some(session) = self.inline_ai.as_mut() else {
			return;
		};
		let (status_text, streaming, error, show_actions) = match &session.status {
			InlineAiStatus::Idle => (String::new(), false, false, false),
			InlineAiStatus::Streaming => {
				let n = session.hunks.len();
				let msg = if n == 0 {
					String::from("Generating…")
				} else {
					format!("Streaming… ({n} {})", if n == 1 { "hunk" } else { "hunks" })
				};
				(msg, true, false, false)
			},
			InlineAiStatus::Review => {
				let pending = session.pending_count();
				let accepted = session.accepted_count();
				let msg = if session.hunks.is_empty() {
					String::from("No changes proposed")
				} else if accepted > 0 {
					format!("{pending} pending · {accepted} accepted")
				} else {
					format!("{pending} {}", if pending == 1 { "hunk" } else { "hunks" })
				};
				(msg, false, false, !session.hunks.is_empty())
			},
			InlineAiStatus::Error(err) => (err.clone(), false, true, false),
		};
		let pending_ids: Vec<usize> = if matches!(session.status, InlineAiStatus::Review) {
			session
				.hunks
				.iter()
				.filter(|h| h.state == HunkState::Pending)
				.map(|h| h.id)
				.collect()
		} else {
			Vec::new()
		};
		let Some(nodes) = session.nodes.as_mut() else {
			return;
		};
		ui.set_text(nodes.status, &status_text);
		ui.toggle_class(nodes.root, "streaming", streaming);
		ui.toggle_class(nodes.root, "error", error);
		ui.toggle_class(nodes.root, "review", show_actions);
		if show_actions {
			ui.set_text(nodes.summary, &status_text);
			ui.set_attr(nodes.input, "placeholder", "Follow up to refine… (⌘⏎ accept all)");
		} else {
			ui.set_text(nodes.summary, "");
			ui.set_attr(nodes.input, "placeholder", "Ask AI to edit… (⏎ submit, Esc cancel)");
		}
		ui.toggle_class(nodes.actions, "on", show_actions);

		// Rebuild per-hunk Accept/Reject floating controls for pending hunks.
		for (_, node) in nodes.hunks.drain(..) {
			ui.remove(node);
		}
		for hid in pending_ids {
			let hbar = ui!(ui, root =>
				<div class="ed-ai-hunk" role="toolbar" aria-label="AI diff hunk"
					on:pointerdown={|_app: &mut A, ev| ev.stop()}>
					<button class="ed-ai-hb accept" title="Accept hunk"
						on:click={move |app: &mut A, _| hunk_accept(app, id, slot, hid)}>
						<i:check class="ed-ai-ico"/><span>"Accept"</span>
					</button>
					<button class="ed-ai-hb reject" title="Reject hunk"
						on:click={move |app: &mut A, _| hunk_reject(app, id, slot, hid)}>
						<i:x class="ed-ai-ico"/><span>"Reject"</span>
					</button>
				</div>
			)
			.root;
			nodes.hunks.push((hid, hbar));
		}
		self.place_inline_ai(ui, doc);
	}

	/// Positions the floating glass prompt bar above/below the targeted range
	/// and aligns each pending hunk's micro-toolbar with its first visual row.
	pub(crate) fn place_inline_ai<A: 'static>(&self, ui: &mut Ui<A>, doc: &Document) {
		const BAR_EST_H: f64 = 96.0;
		const HUNK_BAR_H: f64 = 24.0;
		let Some(m) = self.font.metrics else {
			return;
		};
		let Some(session) = self.inline_ai.as_ref() else {
			return;
		};
		let Some(nodes) = session.nodes.as_ref() else {
			return;
		};
		let last = doc.text.len_lines().saturating_sub(1);
		let start_line = session.anchor_lines.start.min(last);
		let end_line = session.anchor_lines.end.saturating_sub(1).min(last);
		let top_vis = self.text.map.top_of(start_line);
		let bot_vis = self.text.map.row_of(end_line) + u64::from(self.text.map.line_rows(end_line));
		let row_h = f64::from(m.h);
		let view_h = f64::from(self.text.size[1]).max(200.0);
		let z = f64::from(ui.current_zoom(nodes.root));
		let bar_h = BAR_EST_H * z;
		let top_y = (top_vis as f64).mul_add(row_h, -self.offset());
		let bot_y = (bot_vis as f64).mul_add(row_h, -self.offset());
		let y = if top_y >= bar_h + 8.0 {
			top_y - bar_h - 6.0
		} else if bot_y + bar_h + 8.0 <= view_h {
			bot_y + 6.0
		} else {
			8.0
		};
		let y = y.clamp(6.0, (view_h - bar_h - 6.0).max(6.0));
		ui.style(nodes.root).set(P::Top, y / z);

		for &(hid, node) in &nodes.hunks {
			let Some(h) = session.hunks.iter().find(|h| h.id == hid) else {
				continue;
			};
			let anchor_line = (session.anchor_lines.start + h.old_lines.start).min(last);
			let row = if h.old_lines.is_empty() {
				self.text.map.top_of(anchor_line)
			} else {
				self.text.map.row_of(anchor_line)
			};
			let hz = f64::from(ui.current_zoom(node));
			let hy = (row as f64).mul_add(row_h, -self.offset()) + (row_h - HUNK_BAR_H * hz) * 0.5;
			ui.style(node).set(P::Top, hy / hz);
		}
	}
}

/// Mounts the floating glass Inline AI bar into `parent`.
fn mount_bar<A: CodeHost>(
	ui: &mut Ui<A>,
	parent: NodeId,
	id: u64,
	slot: u32,
	provider_label: &str,
) -> BarNodes {
	let r = ui!(ui, parent =>
		<div class="ed-ai-bar" role="dialog" aria-label="Inline AI Edit"
			on:pointerdown={|_app: &mut A, ev| ev.stop()}>
			<div class="ed-ai-top">
				<i:sparkle class="ed-ai-spark"/>
				<input ref=input class="ed-ai-in"
					placeholder="Ask AI to edit… (⏎ submit, Esc cancel)"
					aria-label="Inline AI prompt"
					spellcheck="false"
					autocomplete="off"
					on:keydown={move |app: &mut A, ev| bar_keydown(app, id, slot, ev)}/>
				<span ref=provider class="ed-ai-model">{provider_label}</span>
				<button class="ed-ai-btn submit" title="Submit prompt (⏎)"
					on:click={move |app: &mut A, _| bar_submit_from_input(app, id, slot)}>
					<i:send class="ed-ai-ico"/>
				</button>
				<button class="ed-ai-btn close" title="Cancel (Esc)" aria-label="Cancel"
					on:click={move |app: &mut A, _| bar_cancel(app, id, slot)}>
					<i:x class="ed-ai-ico"/>
				</button>
			</div>
			<div ref=chips class="ed-ai-chips"/>
			<div class="ed-ai-foot">
				<span ref=status class="ed-ai-status" aria-live="polite"/>
				<div ref=actions class="ed-ai-actions">
					<span ref=summary class="ed-ai-count"/>
					<button class="ed-ai-ab accept" title="Accept all hunks (⌘⏎)"
						on:click={move |app: &mut A, _| bar_accept_all(app, id, slot)}>
						<i:check class="ed-ai-ico"/><span>"Accept All"</span>
					</button>
					<button class="ed-ai-ab reject" title="Reject all hunks (Esc)"
						on:click={move |app: &mut A, _| bar_cancel(app, id, slot)}>
						<i:x class="ed-ai-ico"/><span>"Reject"</span>
					</button>
				</div>
			</div>
		</div>
	);
	for (label, prompt) in QUICK_ACTIONS {
		ui!(ui, r.chips =>
			<button class="ed-ai-chip" title={prompt}
				on:click={move |app: &mut A, _| bar_submit(app, id, slot, prompt)}>{label}</button>
		);
	}
	BarNodes {
		root:     r.root,
		input:    r.input,
		provider: r.provider,
		status:   r.status,
		actions:  r.actions,
		summary:  r.summary,
		hunks:    Vec::new(),
	}
}

/// Unmounts the floating bar and any per-hunk controls.
fn unmount_bar<A: 'static>(ui: &mut Ui<A>, nodes: Option<BarNodes>) {
	let Some(nodes) = nodes else {
		return;
	};
	for (_, node) in nodes.hunks {
		ui.remove(node);
	}
	ui.remove(nodes.root);
}

/// Key handling inside the Inline AI prompt input.
fn bar_keydown<A: CodeHost>(app: &mut A, id: u64, slot: u32, ev: &mut Event) {
	let Some(press) = ev.key_press() else {
		return;
	};
	match press.key {
		Key::Escape => {
			ev.prevent();
			ev.stop();
			bar_cancel(app, id, slot);
		},
		Key::Enter if press.mods.primary => {
			ev.prevent();
			ev.stop();
			let in_review = app
				.code(id, slot)
				.and_then(|c| c.view.inline_ai.as_ref())
				.is_some_and(|s| matches!(s.status, InlineAiStatus::Review) && !s.hunks.is_empty());
			if in_review {
				bar_accept_all(app, id, slot);
			} else {
				bar_submit_from_input(app, id, slot);
			}
		},
		Key::Enter if !press.mods.shift => {
			ev.prevent();
			ev.stop();
			bar_submit_from_input(app, id, slot);
		},
		_ => {},
	}
}

/// Reads the prompt `<input>` and submits it (or accepts all if empty in
/// Review).
fn bar_submit_from_input<A: CodeHost>(app: &mut A, id: u64, slot: u32) {
	let (prompt, in_review) = {
		let Some(CodeMut { ui, view, .. }) = app.code(id, slot) else {
			return;
		};
		let Some(session) = view.inline_ai.as_ref() else {
			return;
		};
		let text = session
			.nodes
			.as_ref()
			.map_or_default(|n| ui.input_value(n.input).to_owned());
		let review = matches!(session.status, InlineAiStatus::Review) && !session.hunks.is_empty();
		(text, review)
	};
	if prompt.trim().is_empty() && in_review {
		bar_accept_all(app, id, slot);
	} else {
		bar_submit(app, id, slot, &prompt);
	}
}

/// Submits `prompt` and notifies [`CodeHost::inline_ai_submit`].
fn bar_submit<A: CodeHost>(app: &mut A, id: u64, slot: u32, prompt: &str) {
	let req = {
		let Some(CodeMut { ui, view, doc }) = app.code(id, slot) else {
			return;
		};
		if let Some(nodes) = view.inline_ai.as_ref().and_then(|s| s.nodes.as_ref()) {
			ui.set_input_value(nodes.input, "");
		}
		view.submit_inline_ai(ui, &doc, prompt)
	};
	if let Some(req) = req {
		app.inline_ai_submit(id, slot, req);
	}
}

/// Cancels streaming or rejects all and closes the bar.
fn bar_cancel<A: CodeHost>(app: &mut A, id: u64, slot: u32) {
	let was_streaming = app
		.code(id, slot)
		.and_then(|c| c.view.inline_ai.as_ref())
		.is_some_and(|s| matches!(s.status, InlineAiStatus::Streaming));
	if was_streaming {
		app.inline_ai_cancel(id, slot);
	}
	if let Some(CodeMut { ui, view, doc }) = app.code(id, slot) {
		view.close_inline_ai(ui, &doc);
	}
}

/// Accepts all hunks, commits as one undoable transaction, and notifies host.
fn bar_accept_all<A: CodeHost>(app: &mut A, id: u64, slot: u32) {
	let tx = {
		let Some(CodeMut { ui, view, mut doc }) = app.code(id, slot) else {
			return;
		};
		view.accept_all_inline_ai(ui, &mut doc)
	};
	if let Some(tx) = tx {
		app.edited(id, &tx);
		app.selection_changed(id);
	}
}

/// Accepts one hunk from its micro-toolbar.
fn hunk_accept<A: CodeHost>(app: &mut A, id: u64, slot: u32, hunk_id: usize) {
	let tx = {
		let Some(CodeMut { ui, view, mut doc }) = app.code(id, slot) else {
			return;
		};
		view.accept_inline_ai_hunk(ui, &mut doc, hunk_id)
	};
	if let Some(tx) = tx {
		app.edited(id, &tx);
		app.selection_changed(id);
	}
}

/// Rejects one hunk from its micro-toolbar.
fn hunk_reject<A: CodeHost>(app: &mut A, id: u64, slot: u32, hunk_id: usize) {
	let tx = {
		let Some(CodeMut { ui, view, mut doc }) = app.code(id, slot) else {
			return;
		};
		view.reject_inline_ai_hunk(ui, &mut doc, hunk_id)
	};
	if let Some(tx) = tx {
		app.edited(id, &tx);
		app.selection_changed(id);
	}
}
