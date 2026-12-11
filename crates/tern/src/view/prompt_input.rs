//! Renderer-owned native prompt bar, multiline command editor, in-pane `?` Ask
//! session, shell history navigation / `Ctrl+R` reverse fuzzy search, and
//! Tier 1 + Tier 2 native completion trigger.
//!
//! The segment bar stays put across ordinary commands. Only an idle bridge
//! gets an editor; programs that draw their own interface get the whole pane.

#[cfg(native)]
use std::path::PathBuf;
use std::{
	cell::Cell,
	collections::BTreeMap,
	hash::{Hash, Hasher},
	path::Path,
	rc::Rc,
	sync::{
		LazyLock,
		atomic::{AtomicU64, Ordering},
	},
};

use parking_lot::Mutex;
use stencil_hash::HashSet;
use stencil_highlight::{HighlightStream, Lang, lookup};
use stencil_kit::{
	Atoms, HistoryDirection, KeyHandled, SubmitPolicy, TextArea, TextAreaHandle, mark_hits,
};
use stencil_prompt::{Context as PromptContext, Dir, Layout, Values, Vcs, icon_glyph};
use stencil_term::{
	BridgeReady, ResolveOptions, ShellDefs, ShellDialect, bridge, command, completion::ItemKind,
};
use stencil_textbuf::fuzzy::fuzzy;
use stencil_ui::{
	Component, Event, EventKind, FieldHighlight, Key, NodeId, Ui, css::HighlightName, gfx::Rect, ui,
};

use super::Tern;
use crate::{complete_engine, session::Pane};

/// Maximum entries retained in the in-memory shell history store (newest
/// first).
const MAX_HISTORY: usize = 10_000;

/// Maximum rows displayed in the inline `Ctrl+R` fuzzy history search list.
const MAX_HIST_ROWS: usize = 8;

/// Monotonic completion request ID generator shared across panes.
static NEXT_COMP_ID: AtomicU64 = AtomicU64::new(1);

/// Shared shell history store (lazy-loaded per shell dialect + live commands).
static SHELL_HISTORY: LazyLock<Mutex<ShellHistory>> =
	LazyLock::new(|| Mutex::new(ShellHistory::default()));

/// In-memory shell command history (newest first, deduplicated).
#[derive(Default)]
struct ShellHistory {
	loaded:  HashSet<ShellDialect>,
	entries: Vec<String>,
}

impl ShellHistory {
	/// Ensures the history file for `dialect` has been loaded at least once.
	fn ensure_loaded(&mut self, dialect: ShellDialect) {
		if !self.loaded.insert(dialect) {
			return;
		}
		#[cfg(native)]
		{
			let parsed = load_history_file(dialect);
			// Parsed entries come oldest-first from shell history files; fold them
			// in so newest entries end up first while preserving live session
			// commands already at the front.
			if parsed.is_empty() {
				return;
			}
			let mut seen: HashSet<String> = self.entries.iter().cloned().collect();
			for cmd in parsed.into_iter().rev() {
				if self.entries.len() >= MAX_HISTORY {
					break;
				}
				if !cmd.trim().is_empty() && seen.insert(cmd.clone()) {
					self.entries.push(cmd);
				}
			}
		}
	}

	/// Records a newly submitted command at the front (newest first).
	fn record(&mut self, cmd: &str) {
		if cmd.trim().is_empty() || cmd.starts_with(' ') {
			return;
		}
		if let Some(pos) = self.entries.iter().position(|e| e == cmd) {
			self.entries.remove(pos);
		}
		self.entries.insert(0, cmd.to_owned());
		if self.entries.len() > MAX_HISTORY {
			self.entries.truncate(MAX_HISTORY);
		}
	}
}

/// Visual tone of a rendered prompt segment chip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum SegmentTone {
	#[default]
	Default,
	Accent,
	Info,
	Success,
	Warning,
	Error,
	Muted,
}

impl SegmentTone {
	const fn class(self) -> Option<&'static str> {
		match self {
			Self::Default => None,
			Self::Accent => Some("tone-accent"),
			Self::Info => Some("tone-info"),
			Self::Success => Some("tone-success"),
			Self::Warning => Some("tone-warning"),
			Self::Error => Some("tone-error"),
			Self::Muted => Some("tone-muted"),
		}
	}

	fn parse(name: &str) -> Self {
		match name.trim() {
			"accent" => Self::Accent,
			"info" => Self::Info,
			"success" => Self::Success,
			"warning" => Self::Warning,
			"error" => Self::Error,
			"muted" => Self::Muted,
			_ => Self::Default,
		}
	}
}

/// One formatted prompt bar segment ready for DOM rendering.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RenderedSegment {
	pub name: String,
	pub icon: Option<String>,
	pub text: String,
	pub tone: SegmentTone,
}

/// Visual state of the prompt sigil (`❯` vs `?`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SigilState {
	#[default]
	Normal,
	Error,
	Ask,
}

/// Active `Ctrl+R` inline fuzzy history search state.
struct HistSearch {
	input:   NodeId,
	count:   NodeId,
	list:    NodeId,
	/// `(command, fuzzy_hit_char_indices)` for currently visible rows.
	matches: Vec<(String, Vec<usize>)>,
	sel:     usize,
}

/// Active in-pane `?` Ask state on desktop targets.
#[cfg(desktop)]
enum AskPanel {
	Live { session: Box<stencil_ask::AskSession>, rendered_key: u64 },
	Error(String),
}

/// Active in-pane `?` Ask state on non-desktop targets.
#[cfg(not(desktop))]
struct AskPanel {
	error: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PromptMode {
	Hidden,
	Editing,
	/// Show the submitted line instead of the editor until the next prompt.
	Running(u64),
}

impl PromptMode {
	fn next(self, pane: &Pane) -> Self {
		let Some(term) = pane.term.as_ref() else {
			return Self::Hidden;
		};
		let screen = term.screen();
		if pane.exited.is_some() || screen.alt_screen() {
			Self::Hidden
		} else if screen.bridge_ready() {
			Self::Editing
		} else if self != Self::Hidden && !screen.command_drew() && screen.surfaces().live().is_none()
		{
			// Retain the bar we already showed, never start one in a raw shell.
			Self::Running(pane.commands.generation)
		} else {
			Self::Hidden
		}
	}
}

/// Per-pane native prompt bar and command editor.
pub struct PromptInput {
	/// `.tn-pi` root element.
	root:            NodeId,
	/// `.tn-pi-ask` container for in-pane `?` Ask.
	ask_el:          NodeId,
	/// `.tn-pi-hist` container for `Ctrl+R` reverse search.
	hist_el:         NodeId,
	/// `.tn-pi-left` prompt segments container.
	left_el:         NodeId,
	/// `.tn-pi-right` prompt segments container.
	right_el:        NodeId,
	/// `.tn-pi-sigil` prompt marker (`❯` / `?`).
	sigil_el:        NodeId,
	/// Non-editable command line while the terminal owns the keyboard.
	command_el:      NodeId,
	/// Multiline native command editor.
	editor:          TextAreaHandle,
	/// Shared shell dialect used by the syntax highlight callback.
	dialect:         Rc<Cell<ShellDialect>>,
	mode:            PromptMode,
	/// Hash of the last rendered `.tn-pi-bar` segments.
	bar_fingerprint: u64,
	/// Last rendered sigil state.
	sigil_state:     SigilState,
	/// Current index in newest-first shell history (`None` = editing draft).
	history_cursor:  Option<usize>,
	/// Draft saved before stepping into history with Up/Down.
	history_draft:   String,
	/// Inline `Ctrl+R` reverse fuzzy search overlay.
	hist_search:     Option<HistSearch>,
	/// Active in-pane `?` Ask session or start error.
	ask:             Option<AskPanel>,
}

impl PromptInput {
	/// Mounts a hidden `.tn-pi` inside `parent` (`.tn-pane`, right after
	/// `.tn-body`).
	pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, pane: u64) -> Self {
		let r = ui!(ui, parent =>
			<div class="tn-pi" hidden>
				<div ref=ask class="tn-pi-ask" hidden/>
				<div ref=hist class="tn-pi-hist" hidden/>
				<div ref=bar class="tn-pi-bar">
					<div ref=left class="tn-pi-side tn-pi-left"/>
					<div ref=right class="tn-pi-side tn-pi-right"/>
				</div>
				<div ref=edit_row class="tn-pi-row">
					<span ref=sigil class="tn-pi-sigil">"❯"</span>
					<span ref=command class="tn-pi-command"/>
				</div>
			</div>
		);
		let dialect = Rc::new(Cell::new(ShellDialect::Zsh));
		let hl_dialect = Rc::clone(&dialect);
		let editor = TextArea::<Tern>::default()
			.min_rows(1)
			.max_rows(8)
			.spellcheck(false)
			.submit_policy(SubmitPolicy::Enter)
			.label("Command prompt")
			.highlight(move |text| highlight_input(hl_dialect.get(), text))
			.on_input(move |app: &mut Tern, value: &str| {
				on_editor_input(app, pane, value);
			})
			.on_submit(move |app: &mut Tern, value: &str| {
				on_editor_submit(app, pane, value);
			})
			.history(move |app: &mut Tern, dir: HistoryDirection, current: &str| {
				on_history_nav(app, pane, dir, current)
			})
			.on_key(move |app: &mut Tern, ev: &Event| on_editor_key(app, pane, ev))
			.mount(ui, r.edit_row);

		// Clicking or focusing inside `.tn-pi` claims the pane, matching
		// `.tn-body`.
		ui.on_capture(r.root, EventKind::PointerDown, move |app: &mut Tern, _| {
			super::stage::claim_pane(app, pane);
		});
		ui.on_capture(r.root, EventKind::FocusIn, move |app: &mut Tern, ev| {
			if app.ui.focused() == Some(ev.target) {
				super::stage::claim_pane(app, pane);
			}
		});

		Self {
			root: r.root,
			ask_el: r.ask,
			hist_el: r.hist,
			left_el: r.left,
			right_el: r.right,
			sigil_el: r.sigil,
			command_el: r.command,
			editor,
			dialect,
			mode: PromptMode::Hidden,
			bar_fingerprint: 0,
			sigil_state: SigilState::Normal,
			history_cursor: None,
			history_draft: String::new(),
			hist_search: None,
			ask: None,
		}
	}

	/// Whether this native prompt input is currently visible and accepting keys.
	#[must_use]
	pub const fn is_active(&self) -> bool {
		matches!(self.mode, PromptMode::Editing)
	}

	/// Whether keyboard focus currently rests inside this prompt input (its
	/// editor, history search input, or Ask buttons).
	#[must_use]
	pub fn holds_focus(&self, ui: &Ui<Tern>) -> bool {
		ui.focused().is_some_and(|f| {
			f == self.editor.input
				|| self.hist_search.as_ref().is_some_and(|h| f == h.input)
				|| ui.closest(f, ".tn-pi") == Some(self.root)
		})
	}

	/// Focuses the multiline command editor.
	pub fn focus(&self, ui: &mut Ui<Tern>) {
		self.editor.focus(ui);
	}

	/// Caret rectangle of the command editor in viewport coordinates, if laid
	/// out.
	#[must_use]
	pub fn caret_rect(&self, ui: &Ui<Tern>) -> Option<Rect> {
		self.editor.caret_rect(ui)
	}

	/// Current shell dialect for this pane.
	#[must_use]
	pub fn dialect(&self) -> ShellDialect {
		self.dialect.get()
	}
}

// ---------------------------------------------------------------------------
// Sync, polling & raw-mode exit
// ---------------------------------------------------------------------------

/// Sends `bridge::encode_raw()` (`\x1eE\n`) to every pane whose bridged shell
/// is currently idle at its read loop so it smoothly exits into its own raw
/// interactive prompt.
pub fn exit_raw_bridges(app: &mut Tern) {
	let frame = bridge::encode_raw();
	for pane in &mut app.session.panes {
		if let Some(term) = pane.term.as_mut()
			&& term.screen().bridge_ready()
		{
			term.write(&frame);
		}
	}
}

/// Syncs every mounted pane's `PromptInput` (visibility, focus transitions,
/// prompt segment bar, sigil state, and active Ask sessions).
///
/// Returns `true` when the focused pane's prompt input transitioned between
/// active and inactive so the caller can run [`super::stage::focus_grid`].
pub fn sync(app: &mut Tern) -> bool {
	let _span = tracing::trace_span!("prompt_input_sync").entered();
	let native_on = app.session.settings.native_prompt;
	let layout = &app.session.settings.prompt_layout;
	let focused_pane = app.session.focus_id();

	let pane_ids: Vec<u64> = app.stage.prompt_input_panes().collect();
	let mut focus_transitioned = false;

	for pane_id in pane_ids {
		let Some(pane) = app.session.pane(pane_id) else {
			continue;
		};
		let Some(pi) = app.stage.prompt_input_mut(pane_id) else {
			continue;
		};
		let mode = if native_on {
			pi.mode.next(pane)
		} else {
			PromptMode::Hidden
		};
		if mode != pi.mode {
			if pi.is_active() {
				let was_focused = pi.holds_focus(&app.ui);
				close_hist_search_inner(&mut app.ui, pi);
				if was_focused {
					app.ui.blur();
					focus_transitioned |= focused_pane == Some(pane_id);
				}
			}
			pi.mode = mode;
			let running = matches!(mode, PromptMode::Running(_));
			app.ui.toggle_class(pi.root, "running", running);
			if running {
				// A fast command can finish before the first render, with
				// the next bridge-ready message still on its way.
				let line = pane
					.commands
					.running
					.as_ref()
					.map(|r| r.line.as_str())
					.or_else(|| pane.commands.last.as_ref().map(|r| r.line.as_str()));
				app.ui.set_text(pi.command_el, line.unwrap_or_default());
			} else {
				app.ui.set_text(pi.command_el, "");
				if pi.is_active() {
					app.ui.remove_attr(pi.root, "hidden");
					focus_transitioned |= focused_pane == Some(pane_id);
				} else {
					app.ui.set_attr(pi.root, "hidden", true);
				}
			}
		}
		if !pi.is_active() {
			continue;
		}

		let dialect = pane
			.bridge
			.as_ref()
			.map_or(ShellDialect::Zsh, |b| b.dialect);
		let prev_dialect = pi.dialect.replace(dialect);

		// Re-highlight if the shell dialect changed while text is present.
		if dialect != prev_dialect {
			let input = pi.editor.input;
			let val = app.ui.input_value(input).to_owned();
			if !val.is_empty() {
				Atoms::decorate(&mut app.ui, input, highlight_input(dialect, &val));
			}
		}

		let ready = pane.bridge.as_ref().map(|b| &b.last_ready);
		let cwd = ready
			.filter(|r| !r.cwd.is_empty())
			.map_or_else(|| pane.dir.path.to_string_lossy(), |r| r.cwd.as_str().into());
		sync_bar(&mut app.ui, pi, layout, pane.prompt_values.as_ref(), ready, &cwd);

		// Sync sigil state.
		let status = ready.map_or(0, |r| r.status);
		let text = app.ui.input_value(pi.editor.input).to_owned();
		sync_sigil(&mut app.ui, pi, status, &text);
	}

	// Poll active Ask sessions and update their DOM panels.
	poll(app);

	focus_transitioned
}

/// Polls every pane's active in-pane Ask session and re-renders `.tn-pi-ask`
/// whenever a session received new frames or changed phase.
pub fn poll(app: &mut Tern) {
	#[cfg(desktop)]
	{
		let pane_ids: Vec<u64> = app.stage.prompt_input_panes().collect();
		for pane_id in pane_ids {
			let changed = app
				.stage
				.prompt_input_mut(pane_id)
				.and_then(|pi| pi.ask.as_mut())
				.is_some_and(|panel| match panel {
					AskPanel::Live { session, .. } => session.poll(),
					AskPanel::Error(_) => false,
				});
			if changed {
				render_ask(app, pane_id);
			}
		}
	}
	#[cfg(not(desktop))]
	{
		let _ = app;
	}
}

/// Returns the active shell dialect of `pane` (defaults to `Zsh`).
#[must_use]
pub fn dialect_of(app: &Tern, pane: u64) -> ShellDialect {
	app.stage
		.prompt_input(pane)
		.map_or(ShellDialect::Zsh, PromptInput::dialect)
}

/// Splices a completion `replacement` into `pane`'s `PromptInput` `TextArea`,
/// replacing `word_start..cursor`, and refocuses the editor.
pub fn apply_completion(
	app: &mut Tern,
	pane: u64,
	word_start: usize,
	cursor: usize,
	replacement: &str,
) {
	let Some(pi) = app.stage.prompt_input(pane) else {
		return;
	};
	let editor = pi.editor;
	let current = editor.value(&app.ui);
	let (next, new_caret) = splice_completion(&current, word_start, cursor, replacement);
	editor.set_value(&mut app.ui, &next);
	let char_caret = next[..new_caret].chars().count();
	app.ui
		.select_input_range(editor.input, char_caret, char_caret);
	editor.focus(&mut app.ui);
	on_editor_input(app, pane, &next);
}

/// Erases one character before `cursor` in `pane`'s `PromptInput` `TextArea`
/// (used when Backspace is pressed on an empty completion filter).
pub fn erase_before(app: &mut Tern, pane: u64, cursor: usize) {
	let Some(pi) = app.stage.prompt_input(pane) else {
		return;
	};
	let editor = pi.editor;
	let current = editor.value(&app.ui);
	let end = current.floor_char_boundary(cursor.min(current.len()));
	if let Some((start, _)) = current[..end].char_indices().next_back() {
		let (next, new_caret) = splice_completion(&current, start, end, "");
		editor.set_value(&mut app.ui, &next);
		let char_caret = next[..new_caret].chars().count();
		app.ui
			.select_input_range(editor.input, char_caret, char_caret);
		on_editor_input(app, pane, &next);
	}
	editor.focus(&mut app.ui);
}

// ---------------------------------------------------------------------------
// Editor callbacks
// ---------------------------------------------------------------------------

fn on_editor_input(app: &mut Tern, pane: u64, value: &str) {
	let status = app
		.session
		.pane(pane)
		.and_then(|p| p.bridge.as_ref())
		.map_or(0, |b| b.last_ready.status);
	let Some(pi) = app.stage.prompt_input_mut(pane) else {
		return;
	};
	sync_sigil(&mut app.ui, pi, status, value);
}

fn on_history_nav(
	app: &mut Tern,
	pane: u64,
	dir: HistoryDirection,
	current: &str,
) -> Option<String> {
	let dialect = dialect_of(app, pane);
	let mut store = SHELL_HISTORY.lock();
	store.ensure_loaded(dialect);
	let pi = app.stage.prompt_input_mut(pane)?;
	match dir {
		HistoryDirection::Older => {
			if store.entries.is_empty() {
				return None;
			}
			let next_idx = match pi.history_cursor {
				None => {
					current.clone_into(&mut pi.history_draft);
					0
				},
				Some(i) if i + 1 < store.entries.len() => i + 1,
				Some(_) => return None,
			};
			pi.history_cursor = Some(next_idx);
			store.entries.get(next_idx).cloned()
		},
		HistoryDirection::Newer => match pi.history_cursor {
			None => None,
			Some(0) => {
				pi.history_cursor = None;
				Some(std::mem::take(&mut pi.history_draft))
			},
			Some(i) => {
				let next_idx = i - 1;
				pi.history_cursor = Some(next_idx);
				store.entries.get(next_idx).cloned()
			},
		},
	}
}

fn on_editor_key(app: &mut Tern, pane: u64, ev: &Event) -> KeyHandled {
	let Some(key) = ev.key else {
		return KeyHandled::Continue;
	};
	let held = ev.mods.physical(app.session.settings.keyboard().keymap());
	let plain = !(held.ctrl || held.meta || held.alt || held.shift);
	let ctrl = held.ctrl && !held.meta && !held.alt && !held.shift;

	match key {
		Key::Tab if plain => {
			trigger_completion(app, pane);
			KeyHandled::Handled
		},
		Key::Char('r') if ctrl => {
			toggle_hist_search(app, pane);
			KeyHandled::Handled
		},
		Key::Char('c') if ctrl => {
			if app
				.stage
				.prompt_input(pane)
				.is_some_and(|pi| pi.ask.is_some())
			{
				dismiss_ask(app, pane);
			} else if app
				.stage
				.prompt_input(pane)
				.is_some_and(|pi| pi.hist_search.is_some())
			{
				close_hist_search(app, pane);
			} else {
				clear_line(app, pane);
			}
			KeyHandled::Handled
		},
		Key::Escape if plain => {
			if app
				.stage
				.prompt_input(pane)
				.is_some_and(|pi| pi.ask.is_some())
			{
				dismiss_ask(app, pane);
				return KeyHandled::Handled;
			}
			if app
				.stage
				.prompt_input(pane)
				.is_some_and(|pi| pi.hist_search.is_some())
			{
				close_hist_search(app, pane);
				return KeyHandled::Handled;
			}
			KeyHandled::Continue
		},
		Key::Char('d') if ctrl => {
			let empty = app
				.stage
				.prompt_input(pane)
				.is_some_and(|pi| app.ui.input_value(pi.editor.input).is_empty());
			if empty {
				if let Some(term) = app.session.pane_mut(pane).and_then(|p| p.term.as_mut()) {
					term.write(b"\x04");
				}
				return KeyHandled::Handled;
			}
			KeyHandled::Continue
		},
		Key::Char('l') if ctrl => {
			app.session.clear(pane);
			if let (Some(grid), Some(term)) =
				(app.stage.grid_mut(pane), app.session.pane_mut(pane).and_then(|p| p.term.as_mut()))
			{
				grid.show_input(&mut app.ui, term);
			}
			app.render();
			KeyHandled::Handled
		},
		_ => KeyHandled::Continue,
	}
}

fn clear_line(app: &mut Tern, pane: u64) {
	if let Some(pi) = app.stage.prompt_input_mut(pane) {
		pi.history_cursor = None;
		pi.history_draft.clear();
		pi.editor.set_value(&mut app.ui, "");
		on_editor_input(app, pane, "");
	}
}

fn on_editor_submit(app: &mut Tern, pane: u64, value: &str) {
	// An active Ask session takes priority, including on an empty line.
	#[cfg(desktop)]
	{
		let ask_action = app
			.stage
			.prompt_input_mut(pane)
			.and_then(|pi| pi.ask.as_mut())
			.map(|panel| match panel {
				AskPanel::Live { session, .. } => {
					if matches!(session.phase(), stencil_ask::Phase::Deciding { .. })
						&& value.trim().is_empty()
					{
						AskSubmit::Accept(session.accept())
					} else if !value.trim().is_empty() && !session.is_done() {
						session.submit(value);
						AskSubmit::Submitted
					} else if session.is_done() && value.trim().is_empty() {
						AskSubmit::Dismiss
					} else {
						AskSubmit::Noop
					}
				},
				AskPanel::Error(_) => AskSubmit::Dismiss,
			});
		if let Some(action) = ask_action {
			match action {
				AskSubmit::Accept(Some(cmd)) => accept_ask_command(app, pane, &cmd),
				AskSubmit::Accept(None) | AskSubmit::Dismiss => dismiss_ask(app, pane),
				AskSubmit::Submitted => {
					if let Some(pi) = app.stage.prompt_input(pane) {
						pi.editor.set_value(&mut app.ui, "");
					}
					on_editor_input(app, pane, "");
					render_ask(app, pane);
				},
				AskSubmit::Noop => {},
			}
			return;
		}
	}
	#[cfg(not(desktop))]
	if app
		.stage
		.prompt_input(pane)
		.is_some_and(|pi| pi.ask.is_some())
	{
		dismiss_ask(app, pane);
		return;
	}

	if let Some((_, question)) = parse_ask_prefix(value) {
		start_ask(app, pane, question);
		return;
	}

	// A blank line must not start a command: that would hide the prompt
	// and replace the previous command's exit status.
	if value.trim().is_empty() {
		clear_line(app, pane);
		return;
	}

	// Insert a newline if the command is incomplete.
	let dialect = dialect_of(app, pane);
	if !command::is_complete(dialect, value) {
		if let Some(pi) = app.stage.prompt_input(pane) {
			let editor = pi.editor;
			let state = app.ui.node(editor.input).input();
			let a = state.anchor();
			let c = state.caret();
			let (lo, hi) = (a.min(c).min(value.len()), a.max(c).min(value.len()));
			let lo = value.floor_char_boundary(lo);
			let hi = value.floor_char_boundary(hi);
			let mut next = String::with_capacity(value.len() + 1);
			next.push_str(&value[..lo]);
			next.push('\n');
			let new_byte = next.len();
			next.push_str(&value[hi..]);
			editor.set_value(&mut app.ui, &next);
			let char_pos = next[..new_byte].chars().count();
			app.ui.select_input_range(editor.input, char_pos, char_pos);
			on_editor_input(app, pane, &next);
		}
		return;
	}

	// Only the original command belongs in history, not its expansion.
	let (defs, git_external_diff) = app
		.session
		.pane(pane)
		.and_then(|p| p.bridge.as_ref())
		.map_or_else(
			|| (ShellDefs::default(), false),
			|b| {
				let ext = b
					.last_ready
					.env
					.get("GIT_EXTERNAL_DIFF")
					.is_some_and(|v| !v.is_empty());
				(b.defs.clone(), ext)
			},
		);

	let mut opts = ResolveOptions {
		acp_exe: if app.session.settings.agents.auto_acp == Some(false) {
			None
		} else {
			crate::exe().map(str::to_owned)
		},
		lenses: app.session.settings.command_lenses,
		ssh_exe: crate::exe().map(str::to_owned),
		no_tsp: !app.session.settings.native_surfaces,
		git_external_diff,
		..ResolveOptions::default()
	};
	if !app.session.settings.agents.keep_tui.is_empty() {
		opts
			.acp_clis
			.retain(|cli| !app.session.settings.agents.keep_tui.contains(cli));
	}

	let resolved = command::resolve(dialect, value, &defs, &opts);
	let no_history = value.starts_with(' ');
	if !no_history {
		SHELL_HISTORY.lock().record(&resolved.history_line);
	}
	let frame = bridge::encode_run(
		&resolved.history_line,
		&resolved.exec_line,
		resolved.no_aliases,
		no_history,
	);
	if let Some(term) = app.session.pane_mut(pane).and_then(|p| p.term.as_mut()) {
		term.write(&frame);
	}
	clear_line(app, pane);
}

// ---------------------------------------------------------------------------
// Tier 1 + Tier 2 native completion trigger
// ---------------------------------------------------------------------------

fn trigger_completion(app: &mut Tern, pane: u64) {
	let Some(pi) = app.stage.prompt_input(pane) else {
		return;
	};
	let editor = pi.editor;
	let line = editor.value(&app.ui);
	let cursor = app.ui.node(editor.input).input().caret();
	let anchor = editor
		.caret_rect(&app.ui)
		.unwrap_or_else(|| app.ui.rect(editor.root));

	let Some(p) = app.session.pane(pane) else {
		return;
	};
	let dialect = p.bridge.as_ref().map_or(ShellDialect::Zsh, |b| b.dialect);
	let dialect_str = p
		.bridge
		.as_ref()
		.map_or_else(|| dialect_name(dialect), |b| b.last_ready.shell.as_str());
	let cwd_str = p
		.bridge
		.as_ref()
		.filter(|b| !b.last_ready.cwd.is_empty())
		.map(|b| b.last_ready.cwd.as_str());
	let cwd_path = cwd_str.map_or(p.dir.path.as_path(), Path::new);

	let fallback_path = std::env::var("PATH").ok();
	let path_env = p
		.bridge
		.as_ref()
		.and_then(|b| b.last_ready.env.get("PATH").map(String::as_str))
		.or(fallback_path.as_deref());

	let mut env_key_set: HashSet<String> = HashSet::default();
	if let Some(b) = &p.bridge {
		env_key_set.extend(b.last_ready.env.keys().cloned());
	}
	#[cfg(native)]
	for (k, _) in std::env::vars() {
		env_key_set.insert(k);
	}
	let mut env_keys: Vec<String> = env_key_set.into_iter().collect();
	env_keys.sort();

	let empty_map = BTreeMap::new();
	let (aliases, functions) = p
		.bridge
		.as_ref()
		.map_or((&empty_map, &empty_map), |b| (&b.defs.aliases, &b.defs.wrappers));

	let id = NEXT_COMP_ID.fetch_add(1, Ordering::Relaxed);
	let ctx = complete_engine::Context {
		cwd: cwd_path,
		dialect: dialect_str,
		path_env,
		env_keys: &env_keys,
		aliases,
		functions,
	};
	let result = complete_engine::complete(id, &line, cursor, &ctx);

	if result.request.items.len() == 1 && !result.needs_shell_fallback {
		let item = &result.request.items[0];
		let replacement =
			format_completion_replacement(dialect, &item.word, item.kind, item.suffix.as_deref());
		apply_completion(app, pane, result.word_start, cursor, &replacement);
		return;
	}

	if !result.request.items.is_empty() {
		super::complete::open_native(app, pane, result.word_start, cursor, anchor, result.request);
	} else if result.needs_shell_fallback {
		super::complete::register_pending(
			app,
			pane,
			id,
			result.word_start,
			cursor,
			anchor,
			result.prefix,
			line.clone(),
		);
	}

	if result.needs_shell_fallback
		&& let Some(term) = app.session.pane_mut(pane).and_then(|p| p.term.as_mut())
	{
		term.write(&bridge::encode_complete(id, cursor, &line));
	}
}

/// Formats a completion candidate for insertion into the command buffer,
/// quoting path candidates that contain whitespace or shell metacharacters.
#[must_use]
pub(crate) fn format_completion_replacement(
	dialect: ShellDialect,
	word: &str,
	kind: ItemKind,
	suffix: Option<&str>,
) -> String {
	let is_path = matches!(kind, ItemKind::File | ItemKind::Dir | ItemKind::Link | ItemKind::Exec);
	let body = if is_path && needs_shell_quoting(word) {
		if let Some(rest) = word.strip_prefix("~/") {
			format!("~/{}", command::shell_quote(dialect, rest))
		} else {
			command::shell_quote(dialect, word)
		}
	} else {
		word.to_owned()
	};
	match suffix {
		Some(sfx) if !sfx.is_empty() && !body.ends_with(sfx) => format!("{body}{sfx}"),
		_ => body,
	}
}

fn needs_shell_quoting(word: &str) -> bool {
	word.chars().any(|c| {
		c.is_whitespace()
			|| matches!(
				c,
				'(' | ')'
					| '['
					| ']'
					| '{'
					| '}'
					| '&'
					| ';'
					| '|'
					| '<'
					| '>'
					| '$'
					| '`'
					| '\''
					| '"'
					| '\\'
					| '*'
					| '?'
					| '#'
					| '!'
			)
	})
}

/// Replaces `word_start..cursor` in `line` with `replacement`, returning
/// `(new_line, new_caret_byte_offset)`.
#[must_use]
pub(crate) fn splice_completion(
	line: &str,
	word_start: usize,
	cursor: usize,
	replacement: &str,
) -> (String, usize) {
	let start = line.floor_char_boundary(word_start.min(line.len()));
	let end = line.floor_char_boundary(cursor.min(line.len())).max(start);
	let mut out = String::with_capacity(line.len() - (end - start) + replacement.len());
	out.push_str(&line[..start]);
	out.push_str(replacement);
	let new_caret = out.len();
	out.push_str(&line[end..]);
	(out, new_caret)
}

// ---------------------------------------------------------------------------
// In-pane `?` Ask
// ---------------------------------------------------------------------------

#[cfg(desktop)]
enum AskSubmit {
	Accept(Option<String>),
	Submitted,
	Dismiss,
	Noop,
}

/// Detects a leading `?` Ask prefix (allowing leading whitespace).
///
/// Returns `(question_mark_byte_offset, trimmed_question)`.
#[must_use]
pub(crate) fn parse_ask_prefix(text: &str) -> Option<(usize, &str)> {
	let trimmed = text.trim_start();
	let rest = trimmed.strip_prefix('?')?;
	let mark_pos = text.len() - trimmed.len();
	Some((mark_pos, rest.trim()))
}

fn start_ask(app: &mut Tern, pane: u64, question: &str) {
	let question = question.to_owned();
	if let Some(pi) = app.stage.prompt_input(pane) {
		pi.editor.set_value(&mut app.ui, "");
	}
	on_editor_input(app, pane, "");

	#[cfg(desktop)]
	{
		let (dialect, last, status, cwd) = {
			let Some(p) = app.session.pane(pane) else {
				return;
			};
			let dialect = p.bridge.as_ref().map_or(ShellDialect::Zsh, |b| b.dialect);
			let last = p.commands.last.as_ref().map(|f| f.line.clone());
			let status = p
				.bridge
				.as_ref()
				.map(|b| b.last_ready.status)
				.or_else(|| p.commands.last.as_ref().map(|f| f.status));
			let cwd = p
				.bridge
				.as_ref()
				.filter(|b| !b.last_ready.cwd.is_empty())
				.map_or_else(|| p.dir.path.clone(), |b| PathBuf::from(&b.last_ready.cwd));
			(dialect, last, status, cwd)
		};
		let model = std::env::var("TERN_ASK_MODEL")
			.ok()
			.filter(|s| !s.is_empty())
			.unwrap_or_else(|| stencil_ask::MODEL.to_owned());
		let thinking = std::env::var("TERN_ASK_THINKING")
			.ok()
			.filter(|s| !s.is_empty())
			.unwrap_or_else(|| stencil_ask::THINKING.to_owned());
		let request = stencil_ask::Request {
			question,
			omp: crate::omp::command(),
			model,
			thinking,
			shell: Some(dialect_name(dialect).to_owned()),
			last,
			status,
			cwd,
			out: None,
		};
		let wake = app.source_wake(super::woken::Source::Session);
		let panel = match stencil_ask::AskSession::start(request, move || wake.wake()) {
			Ok(session) => AskPanel::Live { session: Box::new(session), rendered_key: 0 },
			Err(err) => AskPanel::Error(err.to_string()),
		};
		if let Some(pi) = app.stage.prompt_input_mut(pane) {
			pi.ask = Some(panel);
		}
		render_ask(app, pane);
	}
	#[cfg(not(desktop))]
	{
		let _ = question;
		if let Some(pi) = app.stage.prompt_input_mut(pane) {
			pi.ask = Some(AskPanel { error: String::from("Ask is only available on desktop.") });
		}
		render_ask(app, pane);
	}
}

#[cfg(desktop)]
fn accept_ask_command(app: &mut Tern, pane: u64, cmd: &str) {
	dismiss_ask(app, pane);
	if let Some(pi) = app.stage.prompt_input(pane) {
		let editor = pi.editor;
		editor.set_value(&mut app.ui, cmd);
		let end = cmd.chars().count();
		app.ui.select_input_range(editor.input, end, end);
		editor.focus(&mut app.ui);
		on_editor_input(app, pane, cmd);
	}
}

fn dismiss_ask(app: &mut Tern, pane: u64) {
	let Some(pi) = app.stage.prompt_input_mut(pane) else {
		return;
	};
	#[cfg(desktop)]
	if let Some(AskPanel::Live { mut session, .. }) = pi.ask.take() {
		session.dismiss();
	}
	#[cfg(not(desktop))]
	{
		pi.ask = None;
	}
	let ask_el = pi.ask_el;
	let editor = pi.editor;
	app.ui.clear_children(ask_el);
	app.ui.set_attr(ask_el, "hidden", true);
	editor.focus(&mut app.ui);
}

#[cfg(desktop)]
fn accept_open_proposal(app: &mut Tern, pane: u64) {
	let cmd = app
		.stage
		.prompt_input_mut(pane)
		.and_then(|pi| match pi.ask.as_mut() {
			Some(AskPanel::Live { session, .. }) => session.accept(),
			_ => None,
		});
	if let Some(cmd) = cmd {
		accept_ask_command(app, pane, &cmd);
	}
}

fn render_ask(app: &mut Tern, pane: u64) {
	#[cfg(desktop)]
	{
		use stencil_ask::{Entry, Phase, StepState, Verdict, tail};

		let Some(pi) = app.stage.prompt_input_mut(pane) else {
			return;
		};
		let ask_el = pi.ask_el;
		let Some(panel) = pi.ask.as_mut() else {
			app.ui.clear_children(ask_el);
			app.ui.set_attr(ask_el, "hidden", true);
			return;
		};
		app.ui.remove_attr(ask_el, "hidden");
		match panel {
			AskPanel::Error(msg) => {
				let msg = msg.clone();
				app.ui.clear_children(ask_el);
				let ui = &mut app.ui;
				ui!(ui, ask_el =>
					<div class="tn-pi-ask-row">
						<span class="tn-pi-ask-mark err">"✕"</span>
						<span class="tn-pi-ask-body err">{msg}</span>
						<button class="tn-pi-ask-btn" on:click={move |app: &mut Tern, _| dismiss_ask(app, pane)}>"Dismiss"</button>
					</div>
				);
			},
			AskPanel::Live { session, rendered_key } => {
				// Compute a quick fingerprint to skip redundant DOM rebuilds.
				let mut h = stencil_hash::hasher();
				session.entries().len().hash(&mut h);
				format!("{:?}", session.phase()).hash(&mut h);
				session.live().thought.len().hash(&mut h);
				session.live().text.len().hash(&mut h);
				session.live().steps.len().hash(&mut h);
				for step in &session.live().steps {
					step.name.hash(&mut h);
					step.target.hash(&mut h);
					(step.state as u8).hash(&mut h);
				}
				let key = h.finish();
				if *rendered_key == key {
					return;
				}
				*rendered_key = key;

				let entries: Vec<Entry> = session.entries().to_vec();
				let phase = session.phase().clone();
				let status_info = session.status();
				let live_verb = status_info.verb.into_owned();
				let live_target = status_info.target.map(str::to_owned);
				let live_said = tail(status_info.said);
				let live_thought = status_info.thought;
				let steps = session.live().steps.clone();

				app.ui.clear_children(ask_el);
				let ui = &mut app.ui;
				for (idx, entry) in entries.iter().enumerate() {
					match entry {
						Entry::Prompt(q) => {
							ui!(ui, ask_el =>
								<div class="tn-pi-ask-row">
									<span class="tn-pi-ask-mark">"?"</span>
									<span class="tn-pi-ask-body strong">{q.clone()}</span>
								</div>
							);
						},
						Entry::Asked(q) => {
							ui!(ui, ask_el =>
								<div class="tn-pi-ask-row">
									<span class="tn-pi-ask-mark">"?"</span>
									<span class="tn-pi-ask-body strong">{q.clone()}</span>
								</div>
							);
						},
						Entry::Answer(a) => {
							ui!(ui, ask_el =>
								<div class="tn-pi-ask-row">
									<span class="tn-pi-ask-mark muted">"↳"</span>
									<span class="tn-pi-ask-body">{a.clone()}</span>
								</div>
							);
						},
						Entry::Change(c) => {
							ui!(ui, ask_el =>
								<div class="tn-pi-ask-row">
									<span class="tn-pi-ask-mark muted">"✎"</span>
									<span class="tn-pi-ask-body muted">{c.clone()}</span>
								</div>
							);
						},
						Entry::Reply(r) => {
							ui!(ui, ask_el =>
								<div class="tn-pi-ask-row">
									<span class="tn-pi-ask-mark">"✻"</span>
									<span class="tn-pi-ask-body">{r.clone()}</span>
								</div>
							);
						},
						Entry::Proposal(p) => {
							let open = matches!(phase, Phase::Deciding { at, .. } if at == idx);
							let prop = ui!(ui, ask_el =>
								<div class="tn-pi-ask-prop">
									<div ref=why class="tn-pi-ask-why">{p.why.clone()}</div>
									<div class="tn-pi-ask-cmd">{p.command.clone()}</div>
									<div ref=actions class="tn-pi-ask-actions"/>
								</div>
							);
							if p.why.is_empty() {
								ui.set_attr(prop.why, "hidden", true);
							}
							if open {
								let act_host = prop.actions;
								ui!(ui, act_host =>
									<button class="tn-pi-ask-btn primary"
										on:click={move |app: &mut Tern, _| accept_open_proposal(app, pane)}>"Use ↵"</button>
								);
								ui!(ui, act_host =>
									<button class="tn-pi-ask-btn"
										on:click={move |app: &mut Tern, _| dismiss_ask(app, pane)}>"Dismiss Esc"</button>
								);
								ui!(ui, act_host =>
									<span class="tn-pi-ask-hint">"Enter to use · type to revise · Esc to dismiss"</span>
								);
							} else {
								ui.add_class(prop.root, "past");
								let badge = match p.state {
									Verdict::Used => "Used",
									Verdict::Revised => "Revised",
									Verdict::Dismissed => "Dismissed",
									Verdict::Open => "",
								};
								if badge.is_empty() {
									ui.set_attr(prop.actions, "hidden", true);
								} else {
									let act_host = prop.actions;
									ui!(ui, act_host => <span class="tn-pi-ask-hint">{badge}</span>);
								}
							}
						},
						Entry::Failed(why) => {
							ui!(ui, ask_el =>
								<div class="tn-pi-ask-row">
									<span class="tn-pi-ask-mark err">"✕"</span>
									<span class="tn-pi-ask-body err">{why.clone()}</span>
								</div>
							);
						},
						Entry::Stopped => {
							ui!(ui, ask_el =>
								<div class="tn-pi-ask-row">
									<span class="tn-pi-ask-mark muted">"✕"</span>
									<span class="tn-pi-ask-body muted">"Stopped"</span>
								</div>
							);
						},
					}
				}

				match phase {
					Phase::Working => {
						let live_row = ui!(ui, ask_el =>
							<div class="tn-pi-ask-live">
								<span class="tn-pi-ask-mark">"✻"</span>
								<span class="tn-pi-ask-verb">{live_verb}</span>
								<span ref=tail_el class="tn-pi-ask-tail"/>
								<div ref=steps_el class="tn-pi-ask-steps"/>
								<button class="tn-pi-ask-btn"
									on:click={move |app: &mut Tern, _| dismiss_ask(app, pane)}>"Stop Esc"</button>
							</div>
						);
						let tail_text = match live_target {
							Some(target) if live_said.is_empty() => target,
							Some(target) => format!("{target} — {live_said}"),
							None => live_said,
						};
						ui.set_text(live_row.tail_el, &tail_text);
						ui.toggle_class(live_row.tail_el, "thought", live_thought);
						for step in steps.iter().rev().take(6).rev() {
							let label = if step.target.is_empty() {
								step.name.clone()
							} else {
								format!("{}: {}", step.name, step.target)
							};
							let chip =
								ui!(ui, live_row.steps_el => <span class="tn-pi-ask-step">{label}</span>)
									.root;
							match step.state {
								StepState::Running => ui.add_class(chip, "run"),
								StepState::Failed => ui.add_class(chip, "fail"),
								StepState::Done => {},
							}
						}
					},
					Phase::Prompting => {
						ui!(ui, ask_el =>
							<div class="tn-pi-ask-actions">
								<span class="tn-pi-ask-hint">"Type a question and press Enter · Esc to cancel"</span>
								<button class="tn-pi-ask-btn"
									on:click={move |app: &mut Tern, _| dismiss_ask(app, pane)}>"Cancel"</button>
							</div>
						);
					},
					Phase::Answering { .. } => {
						ui!(ui, ask_el =>
							<div class="tn-pi-ask-actions">
								<span class="tn-pi-ask-hint">"Type your answer and press Enter · Esc to cancel"</span>
								<button class="tn-pi-ask-btn"
									on:click={move |app: &mut Tern, _| dismiss_ask(app, pane)}>"Cancel"</button>
							</div>
						);
					},
					Phase::Over(_) => {
						ui!(ui, ask_el =>
							<div class="tn-pi-ask-actions">
								<span class="tn-pi-ask-hint">"Press Enter or Esc to close"</span>
								<button class="tn-pi-ask-btn"
									on:click={move |app: &mut Tern, _| dismiss_ask(app, pane)}>"Close"</button>
							</div>
						);
					},
					Phase::Deciding { .. } => {},
				}
			},
		}
	}
	#[cfg(not(desktop))]
	{
		let Some(pi) = app.stage.prompt_input(pane) else {
			return;
		};
		let ask_el = pi.ask_el;
		let Some(panel) = &pi.ask else {
			app.ui.clear_children(ask_el);
			app.ui.set_attr(ask_el, "hidden", true);
			return;
		};
		let msg = panel.error.clone();
		app.ui.remove_attr(ask_el, "hidden");
		app.ui.clear_children(ask_el);
		let ui = &mut app.ui;
		ui!(ui, ask_el =>
			<div class="tn-pi-ask-row">
				<span class="tn-pi-ask-mark err">"✕"</span>
				<span class="tn-pi-ask-body err">{msg}</span>
				<button class="tn-pi-ask-btn" on:click={move |app: &mut Tern, _| dismiss_ask(app, pane)}>"Dismiss"</button>
			</div>
		);
	}
}

// ---------------------------------------------------------------------------
// Ctrl+R inline fuzzy history search
// ---------------------------------------------------------------------------

fn toggle_hist_search(app: &mut Tern, pane: u64) {
	if app
		.stage
		.prompt_input(pane)
		.is_some_and(|pi| pi.hist_search.is_some())
	{
		close_hist_search(app, pane);
		return;
	}
	let dialect = dialect_of(app, pane);
	SHELL_HISTORY.lock().ensure_loaded(dialect);

	let Some(pi) = app.stage.prompt_input_mut(pane) else {
		return;
	};
	let host = pi.hist_el;
	app.ui.clear_children(host);
	app.ui.remove_attr(host, "hidden");
	let ui = &mut app.ui;
	let r = ui!(ui, host =>
		<div class="tn-pi-hist-q">
			<span class="tn-pi-hist-lbl">"History"</span>
			<input ref=input class="tn-pi-hist-in" autocomplete="off" spellcheck="false"
				placeholder="Search command history…"
				on:input={move |app: &mut Tern, _| update_hist_search(app, pane)}
				on:keydown={move |app: &mut Tern, ev| on_hist_key(app, pane, ev)}/>
			<span ref=count class="tn-pi-hist-n"/>
		</div>
	);
	let list = ui!(ui, host => <div class="tn-pi-hist-list"/>).root;
	pi.hist_search =
		Some(HistSearch { input: r.input, count: r.count, list, matches: Vec::new(), sel: 0 });
	update_hist_search(app, pane);
	app.ui.focus(r.input);
}

fn close_hist_search_inner(ui: &mut Ui<Tern>, pi: &mut PromptInput) {
	if pi.hist_search.take().is_some() {
		ui.clear_children(pi.hist_el);
		ui.set_attr(pi.hist_el, "hidden", true);
	}
}

fn close_hist_search(app: &mut Tern, pane: u64) {
	let Some(pi) = app.stage.prompt_input_mut(pane) else {
		return;
	};
	close_hist_search_inner(&mut app.ui, pi);
	let editor = pi.editor;
	editor.focus(&mut app.ui);
}

fn update_hist_search(app: &mut Tern, pane: u64) {
	let query = {
		let Some(pi) = app.stage.prompt_input(pane) else {
			return;
		};
		let Some(hs) = &pi.hist_search else {
			return;
		};
		app.ui.input_value(hs.input).to_owned()
	};
	let matches = rank_history(&query);
	let Some(pi) = app.stage.prompt_input_mut(pane) else {
		return;
	};
	let Some(hs) = &mut pi.hist_search else {
		return;
	};
	hs.matches = matches;
	hs.sel = 0;
	render_hist_matches(&mut app.ui, pane, hs);
}

fn rank_history(query: &str) -> Vec<(String, Vec<usize>)> {
	let store = SHELL_HISTORY.lock();
	if query.is_empty() {
		return store
			.entries
			.iter()
			.take(MAX_HIST_ROWS)
			.map(|cmd| (cmd.clone(), Vec::new()))
			.collect();
	}
	let mut scored: Vec<(f64, usize, String, Vec<usize>)> = store
		.entries
		.iter()
		.enumerate()
		.filter_map(|(idx, cmd)| {
			let m = fuzzy(query, cmd)?;
			Some((m.score, idx, cmd.clone(), m.hits))
		})
		.collect();
	scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
	scored
		.into_iter()
		.take(MAX_HIST_ROWS)
		.map(|(_, _, cmd, hits)| (cmd, hits))
		.collect()
}

fn render_hist_matches(ui: &mut Ui<Tern>, pane: u64, hs: &HistSearch) {
	ui.clear_children(hs.list);
	ui.set_text(hs.count, &format!("{} matches", hs.matches.len()));
	if hs.matches.is_empty() {
		ui!(ui, hs.list => <div class="tn-pi-hist-empty">"No matching commands"</div>);
		return;
	}
	for (idx, (cmd, hits)) in hs.matches.iter().enumerate() {
		let row = ui!(ui, hs.list =>
			<div class="tn-pi-hist-item"
				on:pointerdown={|_: &mut Tern, ev| ev.prevent()}
				on:click={move |app: &mut Tern, _| accept_hist_match(app, pane, idx)}/>
		)
		.root;
		ui.toggle_class(row, "cur", idx == hs.sel);
		let display = cmd.replace('\n', " ↵ ");
		if display.len() == cmd.len() {
			mark_hits(ui, row, cmd, hits);
		} else {
			ui.set_text(row, &display);
		}
	}
}

fn accept_hist_match(app: &mut Tern, pane: u64, idx: usize) {
	let chosen = app
		.stage
		.prompt_input(pane)
		.and_then(|pi| pi.hist_search.as_ref())
		.and_then(|hs| hs.matches.get(idx))
		.map(|(cmd, _)| cmd.clone());
	close_hist_search(app, pane);
	if let Some(cmd) = chosen
		&& let Some(pi) = app.stage.prompt_input_mut(pane)
	{
		pi.history_cursor = None;
		let editor = pi.editor;
		editor.set_value(&mut app.ui, &cmd);
		let end = cmd.chars().count();
		app.ui.select_input_range(editor.input, end, end);
		editor.focus(&mut app.ui);
		on_editor_input(app, pane, &cmd);
	}
}

fn on_hist_key(app: &mut Tern, pane: u64, ev: &mut Event) {
	let Some(key) = ev.key else {
		return;
	};
	let held = ev.mods.physical(app.session.settings.keyboard().keymap());
	let ctrl = held.ctrl && !held.meta && !held.alt && !held.shift;
	let plain = !(held.ctrl || held.meta || held.alt || held.shift);

	let step: Option<isize> = match key {
		Key::Down if plain => Some(1),
		Key::Up if plain => Some(-1),
		Key::Char('r' | 'n') if ctrl => Some(1),
		Key::Char('p') if ctrl => Some(-1),
		Key::Enter if plain => {
			ev.prevent();
			ev.stop();
			let sel = app
				.stage
				.prompt_input(pane)
				.and_then(|pi| pi.hist_search.as_ref())
				.map_or(0, |hs| hs.sel);
			accept_hist_match(app, pane, sel);
			return;
		},
		Key::Escape if plain => {
			ev.prevent();
			ev.stop();
			close_hist_search(app, pane);
			return;
		},
		Key::Char('c' | 'g') if ctrl => {
			ev.prevent();
			ev.stop();
			close_hist_search(app, pane);
			return;
		},
		_ => None,
	};

	if let Some(delta) = step {
		ev.prevent();
		ev.stop();
		if let Some(pi) = app.stage.prompt_input_mut(pane)
			&& let Some(hs) = &mut pi.hist_search
			&& !hs.matches.is_empty()
		{
			let len = hs.matches.len().cast_signed();
			hs.sel = (hs.sel.cast_signed() + delta)
				.rem_euclid(len)
				.cast_unsigned();
			render_hist_matches(&mut app.ui, pane, hs);
		}
	}
}

// ---------------------------------------------------------------------------
// Syntax highlighting
// ---------------------------------------------------------------------------

const fn dialect_name(dialect: ShellDialect) -> &'static str {
	match dialect {
		ShellDialect::Zsh => "zsh",
		ShellDialect::Bash => "bash",
		ShellDialect::Fish => "fish",
		ShellDialect::PowerShell => "pwsh",
		ShellDialect::Nu => "nu",
		ShellDialect::Xonsh => "xonsh",
	}
}

fn dialect_lang(dialect: ShellDialect) -> Option<Lang> {
	match dialect {
		ShellDialect::Zsh => lookup("zsh"),
		ShellDialect::Bash => lookup("bash"),
		ShellDialect::PowerShell => lookup("powershell"),
		ShellDialect::Fish => lookup("fish").or_else(|| lookup("sh")),
		ShellDialect::Nu => lookup("sh"),
		ShellDialect::Xonsh => lookup("python").or_else(|| lookup("sh")),
	}
}

/// Computes `FieldHighlight` ranges for the command editor buffer.
fn highlight_input(dialect: ShellDialect, text: &str) -> Vec<FieldHighlight> {
	if text.is_empty() {
		return Vec::new();
	}
	if let Some((mark_pos, _)) = parse_ask_prefix(text) {
		let mut out = vec![FieldHighlight {
			range:     mark_pos..mark_pos + 1,
			highlight: HighlightName::new("pi-ask-mark"),
		}];
		if mark_pos + 1 < text.len() {
			out.push(FieldHighlight {
				range:     (mark_pos + 1)..text.len(),
				highlight: HighlightName::new("pi-ask-text"),
			});
		}
		return out;
	}
	let lang = dialect_lang(dialect);
	let line_spans = HighlightStream::new(lang).push(text);
	let mut out = Vec::new();
	let mut offset = 0;
	for (line, spans) in text.split_inclusive('\n').zip(line_spans) {
		for (token, range) in spans {
			let start = offset + range.start;
			let end = (offset + range.end).min(text.len());
			if start < end {
				out.push(FieldHighlight {
					range:     start..end,
					highlight: HighlightName::new(token.class()),
				});
			}
		}
		offset += line.len();
	}
	out
}

// ---------------------------------------------------------------------------
// Native prompt bar formatting & DOM sync
// ---------------------------------------------------------------------------

fn sync_sigil(ui: &mut Ui<Tern>, pi: &mut PromptInput, status: i32, text: &str) {
	let desired = if parse_ask_prefix(text).is_some() {
		SigilState::Ask
	} else if status != 0 {
		SigilState::Error
	} else {
		SigilState::Normal
	};
	if pi.sigil_state == desired {
		return;
	}
	pi.sigil_state = desired;
	ui.toggle_class(pi.sigil_el, "err", desired == SigilState::Error);
	ui.toggle_class(pi.sigil_el, "ask", desired == SigilState::Ask);
	ui.set_text(
		pi.sigil_el,
		if desired == SigilState::Ask {
			"?"
		} else {
			"❯"
		},
	);
}

fn sync_bar(
	ui: &mut Ui<Tern>,
	pi: &mut PromptInput,
	layout: &Layout,
	values: Option<&Values>,
	ready: Option<&BridgeReady>,
	cwd: &str,
) {
	let (left, right) = format_segments(layout, values, ready, cwd);
	let mut h = stencil_hash::hasher();
	left.hash(&mut h);
	right.hash(&mut h);
	let fp = h.finish();
	if pi.bar_fingerprint == fp {
		return;
	}
	pi.bar_fingerprint = fp;

	render_side(ui, pi.left_el, &left);
	render_side(ui, pi.right_el, &right);
}

fn render_side(ui: &mut Ui<Tern>, host: NodeId, segs: &[RenderedSegment]) {
	ui.clear_children(host);
	for seg in segs {
		let node = ui!(ui, host => <span class="tn-pi-seg"/>).root;
		if let Some(cls) = seg.tone.class() {
			ui.add_class(node, cls);
		}
		if let Some(ic) = seg.icon.as_deref().filter(|s| !s.is_empty()) {
			ui!(ui, node => <span class="tn-pi-seg-ic" aria-hidden="true">{ic.to_owned()}</span>);
		}
		if !seg.text.is_empty() {
			ui!(ui, node => <span class="tn-pi-seg-tx">{seg.text.clone()}</span>);
		}
	}
}

/// Formats the left and right segments of `.tn-pi-bar` from `layout`,
/// `values`, `ready`, and `cwd`.
#[must_use]
pub(crate) fn format_segments(
	layout: &Layout,
	values: Option<&Values>,
	ready: Option<&BridgeReady>,
	cwd: &str,
) -> (Vec<RenderedSegment>, Vec<RenderedSegment>) {
	let fresh = values.is_some_and(|v| v.cwd == cwd);
	let mut left = Vec::with_capacity(layout.left.len());
	let mut right = Vec::with_capacity(layout.right.len());
	for name in &layout.left {
		format_one_segment(name, values, ready, cwd, fresh, &mut left);
	}
	for name in &layout.right {
		format_one_segment(name, values, ready, cwd, fresh, &mut right);
	}
	(left, right)
}

fn format_one_segment(
	name: &str,
	values: Option<&Values>,
	ready: Option<&BridgeReady>,
	cwd: &str,
	fresh: bool,
	out: &mut Vec<RenderedSegment>,
) {
	let core = values.map(|v| &v.core);
	match name {
		"os_icon" => {
			if let Some(os) = core.map(|c| c.os.as_str()).filter(|s| !s.is_empty())
				&& let Some(glyph) = os_icon_glyph(os)
			{
				out.push(RenderedSegment {
					name: name.to_owned(),
					icon: Some(glyph.to_owned()),
					text: String::new(),
					tone: SegmentTone::Muted,
				});
			}
		},
		"dir" => {
			let (icon_name, text) = if fresh && let Some(dir) = core.and_then(|c| c.dir.as_ref()) {
				format_dir(dir)
			} else if !cwd.is_empty() {
				let home = ready.and_then(|r| r.env.get("HOME").map(String::as_str));
				let display = shorten_home(cwd, home);
				let icon = if display == "~" {
					"HOME_ICON"
				} else if display.starts_with("~/") {
					"HOME_SUB_ICON"
				} else {
					"FOLDER_ICON"
				};
				(icon, display)
			} else {
				return;
			};
			out.push(RenderedSegment {
				name: name.to_owned(),
				icon: icon_glyph(icon_name).map(str::to_owned),
				text,
				tone: SegmentTone::Info,
			});
		},
		"vcs" => {
			if fresh
				&& let Some(vcs) = core.and_then(|c| c.vcs.as_ref())
				&& !vcs.unknown()
			{
				let (icon_name, text, tone) = format_vcs(vcs);
				if !text.is_empty() {
					out.push(RenderedSegment {
						name: name.to_owned(),
						icon: icon_glyph(icon_name).map(str::to_owned),
						text,
						tone,
					});
				}
			}
		},
		"status" => {
			if let Some(r) = ready {
				let failed = r.status != 0 || r.pipestatus.iter().any(|&s| s != 0);
				if failed {
					let text = if r.pipestatus.len() > 1 {
						r.pipestatus
							.iter()
							.map(i32::to_string)
							.collect::<Vec<_>>()
							.join("|")
					} else {
						r.status.to_string()
					};
					out.push(RenderedSegment {
						name: name.to_owned(),
						icon: icon_glyph("FAIL_ICON").map(str::to_owned),
						text,
						tone: SegmentTone::Error,
					});
				}
			}
		},
		"command_execution_time" => {
			if let Some(ms) = ready.map(|r| r.duration_ms).filter(|&ms| ms >= 1000) {
				out.push(RenderedSegment {
					name: name.to_owned(),
					icon: icon_glyph("EXECUTION_TIME_ICON").map(str::to_owned),
					text: format_duration_ms(ms),
					tone: SegmentTone::Warning,
				});
			}
		},
		"background_jobs" => {
			if let Some(jobs) = ready.map(|r| r.jobs).filter(|&j| j > 0) {
				out.push(RenderedSegment {
					name: name.to_owned(),
					icon: icon_glyph("BACKGROUND_JOBS_ICON").map(str::to_owned),
					text: jobs.to_string(),
					tone: SegmentTone::Info,
				});
			}
		},
		"direnv" => {
			if core.is_some_and(|c| c.direnv) {
				out.push(RenderedSegment {
					name: name.to_owned(),
					icon: icon_glyph("DIRENV_ICON").map(str::to_owned),
					text: String::from("direnv"),
					tone: SegmentTone::Warning,
				});
			}
		},
		"virtualenv" => {
			if let Some(venv) = core.map(|c| c.venv.as_str()).filter(|s| !s.is_empty()) {
				let label = venv
					.trim_end_matches(['/', '\\'])
					.rsplit(['/', '\\'])
					.next()
					.filter(|s| !s.is_empty())
					.unwrap_or(venv);
				out.push(RenderedSegment {
					name: name.to_owned(),
					icon: icon_glyph("PYTHON_ICON").map(str::to_owned),
					text: label.to_owned(),
					tone: SegmentTone::Info,
				});
			}
		},
		"anaconda" => {
			if let Some(conda) = core.map(|c| c.conda.as_str()).filter(|s| !s.is_empty()) {
				out.push(RenderedSegment {
					name: name.to_owned(),
					icon: icon_glyph("PYTHON_ICON").map(str::to_owned),
					text: conda.to_owned(),
					tone: SegmentTone::Info,
				});
			}
		},
		"node_version" => {
			if let Some(v) = core.map(|c| c.node.as_str()).filter(|s| !s.is_empty()) {
				out.push(RenderedSegment {
					name: name.to_owned(),
					icon: icon_glyph("NODE_ICON").map(str::to_owned),
					text: v.to_owned(),
					tone: SegmentTone::Success,
				});
			}
		},
		"go_version" => {
			if let Some(v) = core.map(|c| c.go.as_str()).filter(|s| !s.is_empty()) {
				out.push(RenderedSegment {
					name: name.to_owned(),
					icon: icon_glyph("GO_ICON").map(str::to_owned),
					text: v.to_owned(),
					tone: SegmentTone::Info,
				});
			}
		},
		"rust_version" => {
			if let Some(v) = core.map(|c| c.rust.as_str()).filter(|s| !s.is_empty()) {
				out.push(RenderedSegment {
					name: name.to_owned(),
					icon: icon_glyph("RUST_ICON").map(str::to_owned),
					text: v.to_owned(),
					tone: SegmentTone::Warning,
				});
			}
		},
		"context" => {
			if let Some(ctx) = core.map(|c| &c.context)
				&& let Some(seg) = format_context(name, ctx)
			{
				out.push(seg);
			}
		},
		"time" => {
			if let Some(t) = core.map(|c| c.time.as_str()).filter(|s| !s.is_empty()) {
				out.push(RenderedSegment {
					name: name.to_owned(),
					icon: icon_glyph("TIME_ICON").map(str::to_owned),
					text: t.to_owned(),
					tone: SegmentTone::Muted,
				});
			}
		},
		_ => {
			if let Some(v) = values
				&& let Some(generics) = v.extra.get(name)
				&& (fresh || !v.cwd_dependent.contains(name))
			{
				for g in generics {
					let icon = icon_glyph(&g.icon)
						.filter(|s| !s.is_empty())
						.map(str::to_owned);
					let text = g.content.trim().to_owned();
					if icon.is_none() && text.is_empty() {
						continue;
					}
					out.push(RenderedSegment {
						name: name.to_owned(),
						icon,
						text,
						tone: SegmentTone::parse(&g.tone),
					});
				}
			}
		},
	}
}

fn os_icon_glyph(os: &str) -> Option<&'static str> {
	let icon_name = match os.to_ascii_lowercase().as_str() {
		"macos" | "darwin" => "APPLE_ICON",
		"windows" => "WINDOWS_ICON",
		"android" => "ANDROID_ICON",
		"freebsd" => "FREEBSD_ICON",
		"ubuntu" => "LINUX_UBUNTU_ICON",
		"arch" => "LINUX_ARCH_ICON",
		"debian" => "LINUX_DEBIAN_ICON",
		"fedora" => "LINUX_FEDORA_ICON",
		"nixos" => "LINUX_NIXOS_ICON",
		"alpine" => "LINUX_ALPINE_ICON",
		"gentoo" => "LINUX_GENTOO_ICON",
		"opensuse" => "LINUX_OPENSUSE_ICON",
		"centos" => "LINUX_CENTOS_ICON",
		"rhel" => "LINUX_RHEL_ICON",
		"rocky" => "LINUX_ROCKY_ICON",
		"manjaro" => "LINUX_MANJARO_ICON",
		"void" => "LINUX_VOID_ICON",
		_ => "LINUX_ICON",
	};
	icon_glyph(icon_name)
}

fn format_dir(dir: &Dir) -> (&'static str, String) {
	let mut text = dir.root.clone();
	for part in &dir.parts {
		if !text.is_empty() && !text.ends_with(dir.sep.as_str()) {
			text.push_str(&dir.sep);
		}
		text.push_str(part);
	}
	let icon = if !dir.writable {
		"LOCK_ICON"
	} else if dir.root == "~" && dir.parts.is_empty() {
		"HOME_ICON"
	} else if dir.root == "~" {
		"HOME_SUB_ICON"
	} else {
		"FOLDER_ICON"
	};
	(icon, text)
}

fn shorten_home(cwd: &str, home: Option<&str>) -> String {
	if let Some(home) = home.filter(|h| !h.is_empty() && *h != "/") {
		let home = home.trim_end_matches('/');
		if cwd == home {
			return String::from("~");
		}
		if let Some(rest) = cwd.strip_prefix(home)
			&& rest.starts_with('/')
		{
			return format!("~{rest}");
		}
	}
	cwd.to_owned()
}

fn format_vcs(vcs: &Vcs) -> (&'static str, String, SegmentTone) {
	let icon = if vcs.remote_url.contains("github") {
		"VCS_GIT_GITHUB_ICON"
	} else if vcs.remote_url.contains("gitlab") {
		"VCS_GIT_GITLAB_ICON"
	} else if vcs.remote_url.contains("bitbucket") {
		"VCS_GIT_BITBUCKET_ICON"
	} else {
		"VCS_GIT_ICON"
	};
	let mut parts: Vec<String> = Vec::new();
	if !vcs.branch.is_empty() {
		parts.push(vcs.branch.clone());
	} else if !vcs.tag.is_empty() {
		parts.push(format!("#{}", vcs.tag));
	} else if !vcs.commit.is_empty() {
		let short: String = vcs.commit.chars().take(8).collect();
		parts.push(format!("@{short}"));
	}
	if !vcs.action.is_empty() {
		parts.push(vcs.action.clone());
	}
	if vcs.behind > 0 {
		parts.push(format!("⇣{}", vcs.behind));
	}
	if vcs.ahead > 0 {
		parts.push(format!("⇡{}", vcs.ahead));
	}
	if vcs.stashes > 0 {
		parts.push(format!("*{}", vcs.stashes));
	}
	if vcs.conflicted > 0 {
		parts.push(format!("~{}", vcs.conflicted));
	}
	if vcs.staged > 0 {
		parts.push(format!("+{}", vcs.staged));
	}
	if vcs.unstaged > 0 {
		parts.push(format!("!{}", vcs.unstaged));
	}
	if vcs.untracked > 0 {
		parts.push(format!("?{}", vcs.untracked));
	}
	let tone = if vcs.conflicted > 0 {
		SegmentTone::Error
	} else if vcs.staged > 0 || vcs.unstaged > 0 || vcs.untracked > 0 || !vcs.action.is_empty() {
		SegmentTone::Warning
	} else {
		SegmentTone::Success
	};
	(icon, parts.join(" "), tone)
}

fn format_context(name: &str, ctx: &PromptContext) -> Option<RenderedSegment> {
	if !(ctx.root || ctx.ssh || ctx.sudo) {
		return None;
	}
	let text = if ctx.host.is_empty() {
		ctx.user.clone()
	} else if ctx.user.is_empty() {
		ctx.host.clone()
	} else {
		format!("{}@{}", ctx.user, ctx.host)
	};
	if text.is_empty() {
		return None;
	}
	let (icon, tone) = if ctx.root {
		("ROOT_ICON", SegmentTone::Error)
	} else if ctx.sudo {
		("SUDO_ICON", SegmentTone::Warning)
	} else {
		("SSH_ICON", SegmentTone::Muted)
	};
	Some(RenderedSegment {
		name: name.to_owned(),
		icon: icon_glyph(icon).map(str::to_owned),
		text,
		tone,
	})
}

fn format_duration_ms(ms: u64) -> String {
	if ms < 60_000 {
		format!("{:.1}s", ms as f64 / 1000.0)
	} else if ms < 3_600_000 {
		let secs = ms / 1000;
		format!("{}m {}s", secs / 60, secs % 60)
	} else {
		let mins = ms / 60_000;
		format!("{}h {}m", mins / 60, mins % 60)
	}
}

// ---------------------------------------------------------------------------
// Shell history file loading & parsers
// ---------------------------------------------------------------------------

#[cfg(native)]
fn load_history_file(dialect: ShellDialect) -> Vec<String> {
	let Some(path) = history_file_path(dialect) else {
		return Vec::new();
	};
	let Ok(bytes) = std::fs::read(&path) else {
		return Vec::new();
	};
	match dialect {
		ShellDialect::Zsh => parse_zsh_history(&bytes),
		ShellDialect::Bash => parse_bash_history(&String::from_utf8_lossy(&bytes)),
		ShellDialect::Fish => parse_fish_history(&String::from_utf8_lossy(&bytes)),
		ShellDialect::PowerShell => parse_pwsh_history(&String::from_utf8_lossy(&bytes)),
		ShellDialect::Nu | ShellDialect::Xonsh => {
			parse_bash_history(&String::from_utf8_lossy(&bytes))
		},
	}
}

#[cfg(native)]
fn history_file_path(dialect: ShellDialect) -> Option<PathBuf> {
	let home = std::env::var_os("HOME")
		.or_else(|| std::env::var_os("USERPROFILE"))
		.map(PathBuf::from);
	match dialect {
		ShellDialect::Zsh => {
			if let Some(p) = std::env::var_os("HISTFILE").filter(|v| !v.is_empty()) {
				let pb = PathBuf::from(p);
				if pb.is_file() {
					return Some(pb);
				}
			}
			home.map(|h| h.join(".zsh_history"))
		},
		ShellDialect::Bash => {
			if let Some(p) = std::env::var_os("HISTFILE").filter(|v| !v.is_empty()) {
				let pb = PathBuf::from(p);
				if pb.is_file() {
					return Some(pb);
				}
			}
			home.map(|h| h.join(".bash_history"))
		},
		ShellDialect::Fish => {
			if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
				return Some(PathBuf::from(xdg).join("fish/fish_history"));
			}
			home.map(|h| h.join(".local/share/fish/fish_history"))
		},
		ShellDialect::PowerShell => {
			#[cfg(windows)]
			{
				std::env::var_os("APPDATA").map(|a| {
					PathBuf::from(a)
						.join("Microsoft/Windows/PowerShell/PSReadLine/ConsoleHost_history.txt")
				})
			}
			#[cfg(not(windows))]
			{
				if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
					return Some(
						PathBuf::from(xdg).join("powershell/PSReadLine/ConsoleHost_history.txt"),
					);
				}
				home.map(|h| h.join(".local/share/powershell/PSReadLine/ConsoleHost_history.txt"))
			}
		},
		ShellDialect::Nu => home.map(|h| h.join(".config/nushell/history.txt")),
		ShellDialect::Xonsh => home.map(|h| h.join(".xonsh_history")),
	}
}

/// Parses `~/.zsh_history` bytes (handling zsh's extended `: <ts>:<dur>;`
/// prefix, trailing `\` multiline continuations, and zsh metafied bytes).
#[cfg(any(native, test))]
#[must_use]
pub(crate) fn parse_zsh_history(bytes: &[u8]) -> Vec<String> {
	let unmeta = unmeta_zsh(bytes);
	let text = String::from_utf8_lossy(&unmeta);
	let mut out = Vec::new();
	let mut current: Option<String> = None;

	for raw in text.lines() {
		let line = raw.strip_suffix('\r').unwrap_or(raw);
		if let Some(mut buf) = current.take() {
			buf.push('\n');
			if let Some(cont) = strip_zsh_continuation(line) {
				buf.push_str(cont);
				current = Some(buf);
			} else {
				buf.push_str(line);
				if !buf.trim().is_empty() {
					out.push(buf);
				}
			}
			continue;
		}
		let body = strip_zsh_extended_prefix(line);
		if let Some(cont) = strip_zsh_continuation(body) {
			current = Some(cont.to_owned());
		} else if !body.trim().is_empty() {
			out.push(body.to_owned());
		}
	}
	if let Some(buf) = current
		&& !buf.trim().is_empty()
	{
		out.push(buf);
	}
	out
}

/// Decodes zsh's metafied byte encoding (`0x83` followed by `byte ^ 0x20`).
#[cfg(any(native, test))]
fn unmeta_zsh(bytes: &[u8]) -> Vec<u8> {
	let mut out = Vec::with_capacity(bytes.len());
	let mut i = 0;
	while i < bytes.len() {
		if bytes[i] == 0x83 && i + 1 < bytes.len() {
			out.push(bytes[i + 1] ^ 0x20);
			i += 2;
		} else {
			out.push(bytes[i]);
			i += 1;
		}
	}
	out
}

/// Strips zsh's `: <timestamp>:<elapsed>;` header when present.
#[cfg(any(native, test))]
fn strip_zsh_extended_prefix(line: &str) -> &str {
	let Some(rest) = line.strip_prefix(": ") else {
		return line;
	};
	let Some((meta, cmd)) = rest.split_once(';') else {
		return line;
	};
	let Some((ts, dur)) = meta.split_once(':') else {
		return line;
	};
	if !ts.is_empty()
		&& ts.bytes().all(|b| b.is_ascii_digit())
		&& !dur.is_empty()
		&& dur.bytes().all(|b| b.is_ascii_digit())
	{
		cmd
	} else {
		line
	}
}

/// If `line` ends with an unescaped trailing `\`, returns the prefix without
/// it.
#[cfg(any(native, test))]
fn strip_zsh_continuation(line: &str) -> Option<&str> {
	let trailing = line.bytes().rev().take_while(|&b| b == b'\\').count();
	if trailing % 2 == 1 {
		Some(&line[..line.len() - 1])
	} else {
		None
	}
}

/// Parses `~/.bash_history` plain lines (ignoring empty lines and bash
/// `#<timestamp>` lines).
#[cfg(any(native, test))]
#[must_use]
pub(crate) fn parse_bash_history(text: &str) -> Vec<String> {
	text
		.lines()
		.map(|l| l.strip_suffix('\r').unwrap_or(l))
		.filter(|l| {
			let t = l.trim();
			if t.is_empty() {
				return false;
			}
			// Skip bash HISTTIMEFORMAT timestamp lines (`#1700000000`).
			if let Some(digits) = t.strip_prefix('#')
				&& !digits.is_empty()
				&& digits.bytes().all(|b| b.is_ascii_digit())
			{
				return false;
			}
			true
		})
		.map(str::to_owned)
		.collect()
}

/// Parses fish's `fish_history` YAML-like format (`- cmd: <escaped>`).
#[cfg(any(native, test))]
#[must_use]
pub(crate) fn parse_fish_history(text: &str) -> Vec<String> {
	let mut out = Vec::new();
	for raw in text.lines() {
		let line = raw.strip_suffix('\r').unwrap_or(raw);
		if let Some(cmd) = line.strip_prefix("- cmd: ") {
			let unescaped = unescape_fish_cmd(cmd);
			if !unescaped.trim().is_empty() {
				out.push(unescaped);
			}
		}
	}
	out
}

#[cfg(any(native, test))]
fn unescape_fish_cmd(s: &str) -> String {
	let mut out = String::with_capacity(s.len());
	let mut chars = s.chars();
	while let Some(ch) = chars.next() {
		if ch == '\\' {
			match chars.next() {
				Some('n') => out.push('\n'),
				Some('\\') => out.push('\\'),
				Some(other) => {
					out.push('\\');
					out.push(other);
				},
				None => out.push('\\'),
			}
		} else {
			out.push(ch);
		}
	}
	out
}

/// Parses PowerShell `ConsoleHost_history.txt` (joining trailing `` ` ``
/// continuation lines when present).
#[cfg(any(native, test))]
#[must_use]
pub(crate) fn parse_pwsh_history(text: &str) -> Vec<String> {
	let mut out = Vec::new();
	let mut current: Option<String> = None;
	for raw in text.lines() {
		let line = raw.strip_suffix('\r').unwrap_or(raw);
		if let Some(mut buf) = current.take() {
			buf.push('\n');
			if let Some(cont) = line.strip_suffix('`') {
				buf.push_str(cont);
				current = Some(buf);
			} else {
				buf.push_str(line);
				if !buf.trim().is_empty() {
					out.push(buf);
				}
			}
			continue;
		}
		if let Some(cont) = line.strip_suffix('`') {
			current = Some(cont.to_owned());
		} else if !line.trim().is_empty() {
			out.push(line.to_owned());
		}
	}
	if let Some(buf) = current
		&& !buf.trim().is_empty()
	{
		out.push(buf);
	}
	out
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
	use std::collections::{BTreeMap, BTreeSet};

	use stencil_prompt::{Context, Core, Dir, Generic, Layout, Values, Vcs};
	use stencil_term::{BridgeReady, ShellDialect, completion::ItemKind};

	use super::*;

	#[test]
	fn zsh_history_parses_extended_timestamps_and_multiline_continuations() {
		let raw = concat!(
			": 1700000000:0;git status\n",
			": 1700000010:3;for f in *.rs; do\\\n",
			"  echo \"$f\"\\\n",
			"done\n",
			"plain line\n",
			": 1700000020:0;echo foo\\\\\n",
		)
		.as_bytes();
		let parsed = parse_zsh_history(raw);
		assert_eq!(parsed, vec![
			"git status",
			"for f in *.rs; do\n  echo \"$f\"\ndone",
			"plain line",
			"echo foo\\\\",
		]);
	}

	#[test]
	fn bash_history_parses_plain_lines_and_skips_timestamps() {
		let raw = "#1700000000\ncargo test\n\n# a real comment\n#1700000005\ngit diff\n";
		assert_eq!(parse_bash_history(raw), vec!["cargo test", "# a real comment", "git diff"]);
	}

	#[test]
	fn fish_history_parses_cmd_entries_and_unescapes_newlines() {
		let raw =
			"- cmd: git status\n  when: 1700000000\n- cmd: echo a\\nb\\\\c\n  when: 1700000001\n";
		assert_eq!(parse_fish_history(raw), vec!["git status", "echo a\nb\\c"]);
	}

	#[test]
	fn pwsh_history_parses_lines_and_backtick_continuations() {
		let raw = "Get-ChildItem\r\nGet-Process `\r\n| Select-Object -First 5\r\n\r\n";
		assert_eq!(parse_pwsh_history(raw), vec![
			"Get-ChildItem",
			"Get-Process \n| Select-Object -First 5",
		]);
	}

	#[test]
	fn format_segments_renders_core_bridge_and_extra_segments() {
		let layout = Layout {
			left:  vec![
				String::from("os_icon"),
				String::from("dir"),
				String::from("vcs"),
				String::from("direnv"),
			],
			right: vec![
				String::from("status"),
				String::from("command_execution_time"),
				String::from("background_jobs"),
				String::from("rust_version"),
				String::from("aws"),
				String::from("context"),
				String::from("time"),
			],
		};
		let values = Values {
			cwd:           String::from("/Users/can/work/tern"),
			core:          Core {
				os: String::from("macos"),
				dir: Some(Dir {
					root: String::from("~"),
					parts: vec![String::from("work"), String::from("tern")],
					sep: String::from("/"),
					writable: true,
					..Dir::default()
				}),
				vcs: Some(Vcs {
					branch: String::from("main"),
					ahead: 2,
					staged: 1,
					unstaged: 3,
					untracked: 1,
					remote_url: String::from("git@github.com:stencil-hq/tern.git"),
					..Vcs::default()
				}),
				direnv: true,
				rust: String::from("1.86.0"),
				context: Context {
					user: String::from("can"),
					host: String::from("prod"),
					ssh: true,
					..Context::default()
				},
				time: String::from("12:34:56"),
				..Core::default()
			},
			extra:         BTreeMap::from([(String::from("aws"), vec![Generic {
				icon: String::from("AWS_ICON"),
				content: String::from("dev-us-east"),
				tone: String::from("warning"),
				..Generic::default()
			}])]),
			cwd_dependent: BTreeSet::new(),
		};
		let ready = BridgeReady {
			v:           1,
			shell:       String::from("zsh"),
			cwd:         String::from("/Users/can/work/tern"),
			status:      2,
			pipestatus:  Vec::new(),
			duration_ms: 2300,
			jobs:        1,
			uid:         Some(501),
			env:         BTreeMap::new(),
			aliases:     None,
			wrappers:    None,
		};

		let (left, right) = format_segments(&layout, Some(&values), Some(&ready), &ready.cwd);
		assert_eq!(left.len(), 4);
		assert_eq!(left[0].name, "os_icon");
		assert_eq!(left[0].icon.as_deref(), icon_glyph("APPLE_ICON"));
		assert_eq!(left[1].text, "~/work/tern");
		assert_eq!(left[2].text, "main ⇡2 +1 !3 ?1");
		assert_eq!(left[2].tone, SegmentTone::Warning);
		assert_eq!(left[3].text, "direnv");

		let right_names: Vec<&str> = right.iter().map(|s| s.name.as_str()).collect();
		assert_eq!(right_names, [
			"status",
			"command_execution_time",
			"background_jobs",
			"rust_version",
			"aws",
			"context",
			"time",
		]);
		assert_eq!(right[0].text, "2");
		assert_eq!(right[0].tone, SegmentTone::Error);
		assert_eq!(right[1].text, "2.3s");
		assert_eq!(right[2].text, "1");
		assert_eq!(right[3].text, "1.86.0");
		assert_eq!(right[4].text, "dev-us-east");
		assert_eq!(right[4].icon.as_deref(), icon_glyph("AWS_ICON"));
		assert_eq!(right[5].text, "can@prod");
		assert_eq!(right[6].text, "12:34:56");
	}

	#[test]
	fn ask_prefix_detection_and_question_extraction() {
		assert_eq!(parse_ask_prefix("? list big files"), Some((0, "list big files")));
		assert_eq!(parse_ask_prefix("   ?   how to rebase  "), Some((3, "how to rebase")));
		assert_eq!(parse_ask_prefix("?"), Some((0, "")));
		assert_eq!(parse_ask_prefix("git status"), None);
		assert_eq!(parse_ask_prefix("echo ?"), None);
		assert_eq!(parse_ask_prefix(""), None);
	}

	#[test]
	fn completion_buffer_splice_replaces_word_and_preserves_tail() {
		let (next, caret) = splice_completion("git ch --stat", 4, 6, "checkout");
		assert_eq!(next, "git checkout --stat");
		assert_eq!(caret, 12);

		let (next, caret) = splice_completion("ls sr", 3, 5, "src/");
		assert_eq!(next, "ls src/");
		assert_eq!(caret, 7);

		// UTF-8 safe splice.
		let (next, caret) = splice_completion("echo café ba", 11, 13, "bar");
		assert_eq!(next, "echo café bar");
		assert_eq!(caret, 14);
	}

	#[test]
	fn format_completion_replacement_quotes_paths_with_spaces() {
		assert_eq!(
			format_completion_replacement(ShellDialect::Zsh, "My File.txt", ItemKind::File, None,),
			"'My File.txt'"
		);
		assert_eq!(
			format_completion_replacement(ShellDialect::Zsh, "src", ItemKind::Dir, Some("/"),),
			"src/"
		);
		assert_eq!(
			format_completion_replacement(ShellDialect::Zsh, "${HOME", ItemKind::Env, Some("}"),),
			"${HOME}"
		);
	}
}
