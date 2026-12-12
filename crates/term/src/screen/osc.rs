//! OSC sequences: routed by their numeric code.
//!
//! Every OSC kitty handles is dispatched here except the color ones (OSC 4,
//! 10-19, 21, 104, 110-119, 30001, 30101) and OSC 66, which live in their own
//! modules. Replies are framed with the terminator of the request that caused
//! them ([`frame_reply`]) and queued in `Screen::replies`.

use std::{
	path::{Path, PathBuf},
	sync::Arc,
};

use stencil_encoding::{base64::decode_python, percent};

use super::{Charset, EditorRows, Screen, ShellInput};
use crate::{
	PromptBar, PromptPart,
	cell::{Cell, Color, Pen, Prompt, PromptFrame, Style},
	clipboard::ClipboardAction,
	dnd::DndAction,
	events::Event,
	notify::{NotifyAction, ProgressState},
	parser::Osc,
	pointer::{PointerDefaults, PointerShape},
	status::{self, Records},
	transfer::TransferAction,
};

/// The rows the typed line `cmdline` takes when committed under a header
/// on a `cols`-wide screen after the input row's `prefix` frame cells,
/// wrapping as printing does.
fn committed_rows(cmdline: &str, cols: usize, prefix: usize) -> usize {
	let (mut rows, mut col) = (1, prefix);
	let mut chars = cmdline.chars().peekable();
	while let Some(ch) = chars.next() {
		let width = match ch {
			'\n' => {
				rows += 1;
				col = 0;
				continue;
			},
			'\r' if chars.peek() == Some(&'\n') => continue,
			'\t' => {
				col = (col / 8 + 1).saturating_mul(8).min(cols - 1).max(col);
				continue;
			},
			ch if ch.is_control() => 1,
			ch => usize::from(crate::width::char_width(ch)),
		};
		if col + width > cols {
			rows += 1;
			col = 0;
		}
		col += width;
	}
	rows
}

fn chevron() -> Cell {
	let pen = Pen { fg: Color::Indexed(112), ..Pen::default() };
	Cell::text('❯', Style::new(&pen), 0)
}

pub(super) fn frame_pen() -> Pen {
	Pen { fg: Color::Indexed(8), ..Pen::default() }
}

/// The per-prompt options of kitty's shell integration (`OSC 133;A`); a
/// `pub(super)` getter lets the resize code consult them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PromptSettings {
	/// Whether the shell redraws prompts at all (`redraw=0` turns it off).
	pub(crate) redraws_prompts:       bool,
	/// Whether the shell understands `special_key=1` cursor movement.
	pub(crate) uses_special_keys:     bool,
	/// Whether the shell asked for prompt click events (`click_events`).
	pub(crate) supports_click_events: bool,
	/// Whether those click events use coordinates relative to the prompt.
	pub(crate) relative_click_events: bool,
	/// Whether the shell prints the native prompt's header row itself
	/// (`tern_header=1`, Tern's own option).
	pub(crate) shell_header_row:      bool,
}

/// The `redraws_prompts` value a fresh prompt starts with, as in kitty.
const PROMPT_REDRAWS_DEFAULT: PromptSettings = PromptSettings {
	redraws_prompts:       true,
	uses_special_keys:     false,
	supports_click_events: false,
	relative_click_events: false,
	shell_header_row:      false,
};

impl Screen {
	/// The prompt options of the most recent `OSC 133;A`, for the resize code.
	pub(super) const fn prompt_settings(&self) -> &PromptSettings {
		&self.shell.prompt_settings
	}

	/// An OSC sequence.
	pub(super) fn osc_dispatch(&mut self, osc: &Osc<'_>) {
		let (code, payload) = split_code(osc.data);
		let number = std::str::from_utf8(code)
			.ok()
			.and_then(|c| c.parse::<u32>().ok());
		let bell = osc.bell;
		match number {
			Some(0) => self.set_titles(payload),
			Some(1) => self.set_icon(payload),
			Some(2) => self.set_title(payload),
			// OSC 7: the shell's working directory.
			Some(7) => self.set_cwd(payload),
			// OSC 8: hyperlinks.
			Some(8) => self.set_hyperlink(payload),
			// OSC 9;9: ConEmu's working directory; the rest of OSC 9 is
			// notifications and progress.
			Some(9) => match payload.strip_prefix(b"9;") {
				Some(dir) => self.set_cwd_path(dir),
				None => self.notify(osc, Which::Osc9, bell),
			},
			Some(99) => self.notify(osc, Which::Osc99, bell),
			Some(777) => self.notify(osc, Which::Osc777, bell),
			// OSC 1337 is not a notification despite the shared dispatch in
			// kitty: only its SetUserVar records are handled.
			Some(1337) => self.set_user_vars(payload),
			// OSC 22: pointer shapes.
			Some(22) => self.pointer(payload, bell),
			// OSC 52 and OSC 5522: the clipboard.
			Some(52) => self.clipboard(osc, false),
			Some(5522) => self.clipboard(osc, true),
			// OSC 72: drag and drop.
			Some(72) => self.dnd(osc),
			// OSC 133: shell integration marks.
			Some(133) => self.shell_mark(payload),
			// OSC 7501: what the program is doing.
			Some(7501) => self.program_status(payload, osc.data.len(), bell),
			// OSC 7577: how to resume the program after a terminal restart.
			Some(7577) => self.program_resume(payload, osc.data.len(), bell),
			// OSC 5113: file transfers.
			Some(5113) => self.transfer(payload),
			// systemd's OSC 3008 context protocol: ignored, as in kitty.
			Some(3008) => {},
			Some(n @ (4 | 10..=19 | 21 | 104 | 110..=119 | 30001 | 30101)) => self.osc_colors(n, osc),
			Some(66) => self.text_size(osc),
			_ => {},
		}
	}

	/// OSC 0/2: the window title.
	fn set_title(&mut self, payload: &[u8]) {
		let title = sanitize_title(payload);
		if title == self.titles.title {
			return;
		}
		self.titles.title = title;
		self.emit_title_changed();
	}

	/// OSC 0/1: the icon title.
	fn set_icon(&mut self, payload: &[u8]) {
		let icon = sanitize_title(payload);
		if icon == self.titles.icon_title {
			return;
		}
		self.titles.icon_title = icon;
		self.emit_title_changed();
	}

	/// OSC 0: both titles to the same value, reported as one change (kitty
	/// calls its two callbacks, but the event carries both titles so the
	/// embedder never sees a half-updated pair).
	fn set_titles(&mut self, payload: &[u8]) {
		let title = sanitize_title(payload);
		if title == self.titles.title && title == self.titles.icon_title {
			return;
		}
		self.titles.title.clone_from(&title);
		self.titles.icon_title = title;
		self.emit_title_changed();
	}

	/// Reports the current pair of titles to the embedder.
	fn emit_title_changed(&mut self) {
		self.events.push(Event::TitleChanged {
			title: self.titles.title.clone(),
			icon:  self.titles.icon_title.clone(),
		});
	}

	/// The working directory the shell last reported with OSC 7, if any.
	///
	/// The path only; the URL's host is [`Screen::cwd_host`]. It is cleared
	/// by a terminal reset.
	#[must_use]
	pub fn cwd(&self) -> Option<&Path> {
		self.shell.cwd.as_deref()
	}

	/// The host of the OSC 7 URL that reported [`Screen::cwd`]: `None` when
	/// the URL named none or `localhost` (kitty ignores it; an embedder can
	/// tell a remote shell's directory from a local one with it).
	#[must_use]
	pub fn cwd_host(&self) -> Option<&str> {
		self.shell.cwd_host.as_deref()
	}

	/// The OSC 1337 user variables, oldest first (at most 64). A variable
	/// removed with `SetUserVar=name` disappears from here.
	#[must_use]
	pub fn user_vars(&self) -> &[(String, String)] {
		&self.shell.user_vars
	}

	/// The exit status the shell last reported with `OSC 133 D`, 0 when it
	/// reported none.
	#[must_use]
	pub const fn last_exit_status(&self) -> i32 {
		self.shell.last_exit_status
	}

	/// Whether a command the shell started (`OSC 133;C`) is still running:
	/// until its `OSC 133;D` or the next prompt, the shell is not at one.
	#[must_use]
	pub const fn command_running(&self) -> bool {
		self.shell.command_running
	}

	/// Claims keyboard input for an integrated login shell (any name
	/// [`crate::ShellDialect::parse_name`] knows) before it can echo a partial
	/// line into the PTY. The first ready report still owns execution.
	pub fn begin_shell_startup(&mut self, shell: &str) {
		if let Some(shell) = crate::ShellDialect::parse_name(shell) {
			self.shell_starting(shell);
		}
	}

	/// The shell announced its startup files load (`tbr;s;<shell>`).
	pub(super) fn shell_starting(&mut self, shell: crate::ShellDialect) {
		if self.shell.bridge_active || self.shell.command_running {
			return;
		}
		self.shell.bridge_starting = Some(shell);
		self.touch();
	}

	/// While startup files load, an empty screen can show a local editor.
	/// Never cover output from those files or signal readiness to automation.
	#[must_use]
	pub fn bridge_starting(&self) -> Option<crate::ShellDialect> {
		let shell = self.shell.bridge_starting?;
		if self.alt_screen() || self.shell.command_running || self.rows < 2
			|| self.cursor.col != 0 || self.cursor.row != 0 || self.scroll.offset != 0
			|| self.used_rows() > 1
			// zsh's PROMPT_SP erases its marker by printing spaces and CR.
			|| self.grid[0].cells().iter().any(|c| !c.is_blank() && c.ch() != ' ')
		{
			return None;
		}
		Some(shell)
	}

	/// Whether the shell runs the native prompt (from its first `tbr;r;`
	/// until `tbr;q`).
	#[must_use]
	pub const fn bridge_active(&self) -> bool {
		self.shell.bridge_active
	}

	/// Whether the shell's own line editor reads keys under a native header
	/// (from the prompt's `OSC 133;B` until its `OSC 133;C` or the next
	/// prompt).
	#[must_use]
	pub const fn bridge_ready(&self) -> bool {
		self.shell.bridge_editing
	}

	/// The shell reported its next prompt (`tbr;r`) and its editor has not
	/// drawn it yet (`OSC 133;B`). Keys typed now would echo before the
	/// prompt; hold them until it is ready. Nothing else holds keys: a
	/// program's own prompt marks (a nested shell, ssh to an integrated
	/// host) and hooks reading input before the report never do.
	#[must_use]
	pub const fn bridge_pending(&self) -> bool {
		self.bridge_active()
			&& !self.alt_screen()
			&& (self.shell.bridge_next.is_some()
				|| (self.shell.bridge_prompt.is_some() && !self.bridge_ready()))
	}

	/// The last ready report (`tbr;r`), without its alias and wrapper
	/// tables: the status, pipeline statuses, duration, jobs, directory and
	/// shell of the previous command. Snapshots keep it, so a restored or
	/// attached screen shows what the live one does before the next report.
	#[must_use]
	pub const fn last_bridge_report(&self) -> Option<&crate::BridgeReady> {
		self.shell.bridge_report.as_ref()
	}

	/// The shell is at its own prompt, from its ready report until the
	/// prompt's command starts (`OSC 133;C`): the only time its editor
	/// waits for an answer to an accepted line (nushell replays a line
	/// typed ahead from its prompt hook, before the prompt is drawn).
	/// Programs print only after `C`.
	const fn bridge_at_prompt(&self) -> bool {
		!self.alt_screen() && (self.shell.bridge_next.is_some() || self.shell.bridge_prompt.is_some())
	}

	/// The header of the prompt being edited, or of the one a ready report
	/// announced. Submitted headers belong to their rows.
	#[must_use]
	pub fn prompt_bar(&self) -> Option<&PromptBar> {
		self
			.shell
			.bridge_prompt
			.as_deref()
			.or_else(|| self.shell.bridge_next.as_ref().map(|(_, bar)| &**bar))
	}

	/// Replaces the current prompt's segments without moving the editor, or
	/// changing earlier prompts when a delayed update arrives during output.
	pub fn set_prompt_bar(&mut self, bar: PromptBar) {
		if self.alt_screen() {
			return;
		}
		if let Some((_, next)) = &mut self.shell.bridge_next
			&& **next != bar
		{
			*next = Arc::new(bar.clone());
		}
		let Some(active) = &self.shell.bridge_prompt else {
			return;
		};
		if **active == bar {
			return;
		}
		let bar = Arc::new(bar);
		let header = if let Some(row) = self.bridge_header_row() {
			self.grid.get_mut(row)
		} else {
			// A one-row pane has already scrolled its header into history.
			self
				.scroll
				.history
				.len()
				.checked_sub(1)
				.and_then(|i| self.scroll.history.get_mut(i))
		};
		if let Some(line) = header
			&& matches!(line.prompt_frame(), PromptFrame::Header(_))
		{
			line.set_prompt_frame(PromptFrame::Header(bar.clone()));
		}
		self.shell.bridge_prompt = Some(bar);
		self.touch();
	}

	/// Whether the running command (since its `OSC 133;C`; the pane's
	/// program without shell integration) began a synchronized update
	/// (?2026 / BSU): it draws its frames in the cells, not on a surface.
	#[must_use]
	pub const fn command_drew(&self) -> bool {
		self.shell.command_drew
	}

	/// Where the last command the shell started (`OSC 133;C`) began its
	/// output: an absolute row, counted as [`Screen::lines_pushed`] counts
	/// (the live screen's top row is `lines_pushed()`), so a viewer can
	/// scroll back to it while the scrollback keeps it.
	#[must_use]
	pub const fn command_row(&self) -> Option<u64> {
		self.shell.command_row
	}

	/// The progress the running program reported with `OSC 9;4` (state and
	/// percent) until it clears it, its shell command ends (`OSC 133;D`, as
	/// [`Event::CommandFinished`] tells the embedder) or a hard reset.
	/// Snapshots keep it: a program reports it as its work starts, before a
	/// window attaching later was there to see [`Event::Progress`].
	#[must_use]
	pub fn progress(&self) -> Option<(ProgressState, u8)> {
		self.host.notifications.progress()
	}

	/// What the program says it is doing (OSC 7501, `OSC 9;4` standing in
	/// until it reports): every record, until a shell prompt or its exit
	/// drops all but the `done` and `error` ones, or a full reset drops
	/// them all. Snapshots keep them.
	#[must_use]
	pub const fn status(&self) -> &Records {
		&self.host.status
	}

	/// The process attached to the terminal exited: its records go, but for
	/// `done` and `error` ones, which wait to be seen (see
	/// [`crate::status`]).
	pub fn program_exited(&mut self) {
		self.change_status(Records::exited);
	}

	/// Reports a changed current record, distinguishing a new id or state
	/// from a metadata update ([`Event::Status`]).
	pub(super) fn change_status(&mut self, change: impl FnOnce(&mut Records) -> status::Change) {
		let change = change(&mut self.host.status);
		if change.changed {
			self.events.push(Event::Status(status::Update {
				record:  self.host.status.current().cloned(),
				entered: change.entered,
			}));
		}
	}

	/// OSC 7501: a program status report, or the feature query (`?`), which
	/// gets the same body back. `len` is the OSC's payload length: a report
	/// whose whole sequence is past the protocol's limit is discarded.
	fn program_status(&mut self, body: &[u8], len: usize, bell: bool) {
		let whole = b"\x1b]".len() + len + if bell { 1 } else { 2 };
		if whole > status::MAX_SEQUENCE {
			tracing::debug!(bytes = whole, "program status report too long");
			return;
		}
		if body == b"?" {
			self.push_reply(bell, b"7501;?");
			return;
		}
		self.change_status(|records| records.report(body));
	}

	/// Installs the per-terminal OSC 7577 authentication token.
	pub fn set_resume_token(&mut self, token: crate::resume::Token) {
		self.host.resume.set_token(token);
	}

	/// The per-terminal OSC 7577 authentication token, if enabled.
	#[must_use]
	pub const fn resume_token(&self) -> Option<&crate::resume::Token> {
		self.host.resume.token()
	}

	/// OSC 7577: a program resume report. Verified against this terminal's
	/// token and wall clock; ignored reports have no effect, while
	/// authenticated reports emit [`Event::Resume`].
	fn program_resume(&mut self, body: &[u8], len: usize, bell: bool) {
		let whole = b"\x1b]".len() + len + if bell { 1 } else { 2 };
		if let Some(report) = self.host.resume.verify(body, whole) {
			self.events.push(Event::Resume(report));
		}
	}

	/// The mouse pointer shape in effect on the active screen: the top of its
	/// stack, or the configured default when the program set none (the
	/// embedder may override it while the mouse is grabbed or a hyperlink is
	/// hovered).
	#[must_use]
	pub fn pointer_shape(&self) -> PointerShape {
		self.host.pointers[usize::from(self.alt_screen())]
			.current()
			.unwrap_or(self.config.default_pointer_shape)
	}

	/// OSC 7: the shell's working directory, as `file://host/path` or kitty's
	/// own `kitty-shell-cwd://host/path`; the host is kept beside the path.
	fn set_cwd(&mut self, payload: &[u8]) {
		let (path, host) = parse_osc7(&String::from_utf8_lossy(payload));
		self.change_cwd(path, host);
	}

	/// OSC 9;9: `ConEmu`'s working directory, a path as this system names it,
	/// bare or in double quotes, with no host: what Windows Terminal reads,
	/// so what cmd prompts set up for it, oh-my-posh and nushell send. An
	/// empty path says nothing.
	fn set_cwd_path(&mut self, payload: &[u8]) {
		let text = String::from_utf8_lossy(payload).replace('\0', "");
		let text = text.trim();
		let path = text.strip_circumfix('"', '"').unwrap_or(text);
		if !path.is_empty() {
			self.change_cwd(Some(PathBuf::from(path)), None);
		}
	}

	/// Keeps the working directory a shell reported, telling the embedder
	/// when it changed.
	fn change_cwd(&mut self, path: Option<PathBuf>, host: Option<String>) {
		if path == self.shell.cwd && host == self.shell.cwd_host {
			return;
		}
		self.shell.cwd = path;
		self.shell.cwd_host = host;
		self.events.push(Event::CwdChanged {
			path: self.shell.cwd.clone(),
			host: self.shell.cwd_host.clone(),
		});
	}

	/// OSC 8: `params;url`, where `params` is a colon separated list that may
	/// carry `id=`. A missing `;` is malformed and ignored, as in kitty.
	fn set_hyperlink(&mut self, payload: &[u8]) {
		let Some(boundary) = payload.iter().position(|&b| b == b';') else {
			return;
		};
		let params = &payload[..boundary];
		let url = &payload[boundary + 1..];
		let id = params
			.split(|&b| b == b':')
			.find_map(|token| token.strip_prefix(b"id=").filter(|v| !v.is_empty()));
		self.activate_hyperlink(id, url);
	}

	/// OSC 9, 99 and 777: desktop notifications and `ConEmu` progress.
	fn notify(&mut self, osc: &Osc<'_>, which: Which, bell: bool) {
		let actions = match which {
			Which::Osc9 => self.host.notifications.osc9(osc.data),
			Which::Osc99 => self.host.notifications.osc99(osc.data),
			Which::Osc777 => self.host.notifications.osc777(osc.data),
		};
		for action in actions {
			match action {
				NotifyAction::Show(notification) => self.events.push(Event::Notification(notification)),
				NotifyAction::Close(id) => self.events.push(Event::CloseNotification(id)),
				NotifyAction::Reply(bytes) => self.push_reply(bell, &bytes),
				NotifyAction::Progress { state, percent } => {
					self.events.push(Event::Progress { state, percent });
					self.change_status(|records| records.progress(state, percent));
				},
			}
		}
	}

	/// OSC 1337: `SetUserVar=name=base64value` records separated by `;`.
	/// Everything else in OSC 1337 is ignored, as in kitty.
	fn set_user_vars(&mut self, payload: &[u8]) {
		let text = String::from_utf8_lossy(payload);
		for record in text.split(';') {
			let (key, val) = record.split_once('=').unwrap_or((record, ""));
			if key != "SetUserVar" {
				continue;
			}
			let (name, value) = val.split_once('=').unwrap_or((val, ""));
			let name = sanitize_control_codes(name).replace('\n', " ");
			// `SetUserVar=name` without a value (and without even the second
			// `=`) removes the variable.
			if value.is_empty() && !val.contains('=') {
				self.set_user_var(&name, None);
				continue;
			}
			let decoded = if value.is_empty() {
				Vec::new()
			} else {
				match decode_python(value.as_bytes()) {
					Some(bytes) => bytes,
					// Invalid base64 makes kitty abort the whole escape code.
					None => return,
				}
			};
			let sanitized =
				sanitize_control_codes(&String::from_utf8_lossy(&decoded)).replace('\n', " ");
			self.set_user_var(&name, Some(sanitized));
		}
	}

	/// Stores (or removes) one user variable, keeping kitty's 64-entry bound.
	fn set_user_var(&mut self, name: &str, value: Option<String>) {
		let name = name.to_owned();
		self
			.shell
			.user_vars
			.retain(|(existing, _)| *existing != name);
		if self.shell.user_vars.len() > 64 {
			self.shell.user_vars.remove(0);
		}
		if let Some(text) = &value {
			self.shell.user_vars.push((name.clone(), text.clone()));
		}
		self.events.push(Event::UserVar { name, value });
	}

	/// The shell-integration mark (`OSC 133`) of the row `row` shows,
	/// honoring the scroll offset like [`Screen::runs`].
	#[must_use]
	pub fn prompt_mark(&self, row: u16) -> Prompt {
		self
			.visible_line(usize::from(row))
			.map_or(Prompt::None, |line| line.prompt)
	}

	/// Whether the shell waits for a command: the cursor is on a line the
	/// shell marked as its prompt (`OSC 133;A`, shell integration).
	#[must_use]
	pub fn at_shell_prompt(&self) -> bool {
		self
			.grid
			.get(self.cursor.row)
			.is_some_and(|line| matches!(line.prompt, Prompt::Start | Prompt::Secondary))
			|| (self.bridge_ready() && !self.alt_screen())
	}

	/// OSC 22: the mouse pointer shape. `payload` is what follows `22;`
	/// (which is what [`crate::pointer::PointerStack::handle`] wants), not
	/// the whole escape code.
	fn pointer(&mut self, payload: &[u8], bell: bool) {
		let defaults = PointerDefaults {
			default: self.config.default_pointer_shape,
			grabbed: self.config.pointer_shape_when_grabbed,
		};
		let index = usize::from(self.alt_screen());
		let update = self.host.pointers[index].handle(payload, defaults);
		if let Some(reply) = update.reply {
			self.push_reply(bell, &reply);
		}
		if update.modified {
			let shape = self.host.pointers[index]
				.current()
				.unwrap_or(self.config.default_pointer_shape);
			self.events.push(Event::PointerShape(shape));
		}
	}

	/// OSC 52 (plain text) and OSC 5522 (MIME packets): the clipboard.
	fn clipboard(&mut self, osc: &Osc<'_>, extended: bool) {
		let actions = if extended {
			self.host.clipboard.osc5522(osc.data)
		} else {
			self.host.clipboard.osc52(osc.data, osc.more)
		};
		self.handle_clipboard_actions(actions, osc.bell);
	}

	/// Runs the actions the clipboard module returned.
	pub(super) fn handle_clipboard_actions(&mut self, actions: Vec<ClipboardAction>, bell: bool) {
		for action in actions {
			match action {
				ClipboardAction::Write { target, data } => {
					self.events.push(Event::ClipboardWrite { target, data });
				},
				ClipboardAction::Read(request) => {
					self.events.push(Event::ClipboardRead(request));
				},
				ClipboardAction::AskPermission(request) => {
					self.events.push(Event::ClipboardPermission(request));
				},
				ClipboardAction::Reply(bytes) => self.push_reply(bell, &bytes),
				ClipboardAction::ReadAnswer(payloads) => {
					for payload in payloads {
						self.push_read_answer(bell, &payload);
					}
				},
			}
		}
	}

	/// OSC 72: drag and drop.
	fn dnd(&mut self, osc: &Osc<'_>) {
		// `Dnd::osc72` wants the bytes after `72;`.
		let Some(payload) = after_code(osc.data) else {
			return;
		};
		let actions = self.host.dnd.osc72(payload);
		self.handle_dnd_actions(actions);
	}

	/// Runs the actions the drag-and-drop module returned: replies go to the
	/// program, everything else to the embedder.
	pub(super) fn handle_dnd_actions(&mut self, actions: Vec<DndAction>) {
		for action in actions {
			match action {
				DndAction::Reply(bytes) => self.replies.extend_from_slice(&bytes),
				other => self.events.push(Event::Dnd(other)),
			}
		}
	}

	/// The live header's row in the grid, independent of cursor motion by a
	/// line editor.
	pub(super) fn bridge_header_row(&self) -> Option<usize> {
		let active = self.shell.bridge_prompt.as_ref()?;
		let is_header = |line: &crate::cell::Line| matches!(line.prompt_frame(), PromptFrame::Header(bar) if Arc::ptr_eq(active, bar));
		if let Some(row) = self
			.shell
			.bridge_header
			.and_then(|abs| usize::try_from(abs.checked_sub(self.scroll.pushed)?).ok())
			.filter(|&row| row < self.rows && is_header(&self.grid[row]))
		{
			return Some(row);
		}
		if let Some(row) = self.cursor.row.checked_sub(1)
			&& is_header(&self.grid[row])
		{
			return Some(row);
		}
		self.grid.iter().rposition(is_header)
	}

	/// The live header's absolute row, in the grid or scrolled into the
	/// history by a long line or a hook's output.
	fn bridge_header_abs(&self) -> Option<u64> {
		let active = self.shell.bridge_prompt.as_ref()?;
		self
			.shell
			.bridge_header
			.filter(|&abs| {
				self.line_at_abs(abs).is_some_and(
					|line| matches!(line.prompt_frame(), PromptFrame::Header(bar) if Arc::ptr_eq(active, bar)),
				)
			})
			.or_else(|| {
				self
					.bridge_header_row()
					.map(|row| self.scroll.pushed + row as u64)
			})
	}

	/// A primary prompt ends the previous program even without a `133;D`.
	fn start_prompt(&mut self, status: i32) {
		// Finishing an unwrapped capture and releasing a surface anchor
		// can move the cursor; both precede placement of the prompt.
		self.lens_finish(status);
		self.finish_command(status);
		self.change_status(Records::prompt);
		self.discard_surfaces();
		self.scroll.reached = 0;
	}

	/// Retire the last frame only when its replacement is ready. The
	/// header's row becomes the separator between commands, so output,
	/// selections and surface anchors keep their absolute line numbers.
	fn compact_bridge_prompt(&mut self) {
		let is_header =
			|line: &crate::cell::Line| matches!(line.prompt_frame(), PromptFrame::Header(_));
		let Some(header) = self
			.shell
			.bridge_header
			.take()
			.filter(|&abs| self.line_at_abs(abs).is_some_and(is_header))
			.or_else(|| {
				self
					.grid
					.iter()
					.rposition(is_header)
					.map(|row| self.scroll.pushed + row as u64)
			})
			.or_else(|| self.shell.command_marks.entries.back().map(|&(abs, _)| abs))
		else {
			return;
		};
		self.retire_frame(header);
	}

	/// Retires the frame whose header is on row `header` (absolute): the
	/// header's row loses its mark and its input row its frame, the painted
	/// `╰─` turning into a chevron. Cells the shell printed stay as they are.
	fn retire_frame(&mut self, header: u64) {
		let Some(line) = self.line_at_abs_mut(header) else {
			return;
		};
		if !matches!(line.prompt_frame(), PromptFrame::Header(_)) {
			return;
		}
		line.set_prompt_frame(PromptFrame::None);
		if let Some(input) = self.line_at_abs_mut(header + 1)
			&& matches!(input.prompt_frame(), PromptFrame::Input)
		{
			input.set_prompt_frame(PromptFrame::None);
			let style = Style::new(&frame_pen());
			if input.cells().first() == Some(&Cell::text('╰', style, 0)) {
				input.set(0, chevron());
				if input.cells().get(1) == Some(&Cell::text('─', style, 0)) {
					input.set(1, Cell::BLANK);
				}
			}
		}
	}

	/// A ready report announces the shell's next prompt
	/// ([`Screen::bridge_frame`] draws it). A blank line keeps the segments
	/// of the prompt it leaves; otherwise the directory stands in until the
	/// host renders the segments. Commands a program's own marks started
	/// inside the last one are over: the shell is back.
	pub(super) fn take_bridge_report(&mut self, ready: &crate::BridgeReady) {
		self.shell.bridge_active = true;
		self.shell.bridge_nested = 0;
		if let Some(shell) = crate::ShellDialect::parse_name(&ready.shell) {
			self.shell.bridge_shell = shell;
		}
		self.shell.bridge_report = Some(crate::BridgeReady {
			v:           ready.v,
			shell:       ready.shell.clone(),
			cwd:         ready.cwd.clone(),
			status:      ready.status,
			pipestatus:  ready.pipestatus.clone(),
			duration_ms: ready.duration_ms,
			jobs:        ready.jobs,
			uid:         ready.uid,
			env:         ready.env.clone(),
			aliases:     None,
			wrappers:    None,
		});
		// Each table comes when it changed; an empty one clears it.
		if let Some(aliases) = &ready.aliases {
			self.shell.bridge_defs.aliases.clone_from(aliases);
		}
		if let Some(wrappers) = &ready.wrappers {
			self.shell.bridge_defs.wrappers.clone_from(wrappers);
		}
		self.shell.bridge_ext_diff = ready
			.env
			.get("GIT_EXTERNAL_DIFF")
			.is_some_and(|diff| !diff.is_empty());
		self.announce_bridge_prompt(ready.status, &ready.cwd);
	}

	/// The next prompt's frame waits for its `OSC 133;A`: the header shown
	/// (a blank line's) or the directory `cwd` standing in for the segments.
	pub(super) fn announce_bridge_prompt(&mut self, status: i32, cwd: &str) {
		let bar = self.shell.bridge_prompt.clone().unwrap_or_else(|| {
			let dir = cwd
				.rsplit(['/', '\\'])
				.find(|s| !s.is_empty())
				.unwrap_or("/");
			let mut text = format!(" {dir} ");
			text.retain(|c| !c.is_control());
			Arc::new(PromptBar {
				left:  vec![PromptPart {
					text,
					pen: Pen { fg: Color::Indexed(15), bg: Color::Indexed(4), ..Pen::default() },
				}],
				right: Vec::new(),
			})
		});
		self.shell.bridge_next = Some((status, bar));
	}

	/// How accepted lines run when this screen's terminal owns the
	/// pseudoterminal: the agent CLIs that open as chats and ssh routing
	/// ([`crate::bridge::answer`]). Lens hints and agent chats follow the
	/// surface env as it is when a line is accepted
	/// ([`Screen::set_surface_env`]: `lenses`, `enabled`), and
	/// `--no-ext-diff` the shell's `GIT_EXTERNAL_DIFF`, whatever `options`
	/// say. Without options, lines run as typed. Mirrors answer nothing:
	/// their replies never reach the shell.
	pub fn set_command_options(&mut self, options: crate::command::ResolveOptions) {
		self.shell.bridge_options = Some(Arc::new(options));
	}

	/// The editor accepted `line` (`tbr;x`) and reads one answer frame. Only
	/// the shell at its own prompt gets one: anything printing an accept
	/// after the prompt's command started (a program's output) gets none.
	/// Until then every accept is answered: a kept line is edited on, and
	/// a line the editor continues (fish goes on with a trailing `\` after
	/// a run answer) is accepted again whole. Each shell checks that the
	/// frame it reads answers the line it sent.
	pub(super) fn bridge_accept(&mut self, line: String) {
		if !self.bridge_at_prompt() {
			tracing::debug!(bytes = line.len(), "bridge accept outside the editor's prompt");
			return;
		}
		let frame = self.bridge_answer(&line);
		// The editor finishes its line from where its cursor is.
		self.shell.bridge_line_rows =
			Some(EditorRows { low: self.scroll.pushed + self.cursor.row as u64, end: None });
		self.replies.extend_from_slice(&frame);
		self.events.push(Event::BridgeAccept(line));
	}

	/// The frame answering an accepted `line`.
	fn bridge_answer(&self, line: &str) -> Vec<u8> {
		let env = self.tsp.surfaces.env;
		let (lenses, no_tsp, ext_diff) = (env.lenses, !env.enabled, self.shell.bridge_ext_diff);
		let adjusted;
		let options = match &self.shell.bridge_options {
			Some(options)
				if (options.lenses, options.no_tsp, options.git_external_diff)
					== (lenses, no_tsp, ext_diff) =>
			{
				&**options
			},
			other => {
				adjusted = crate::command::ResolveOptions {
					lenses,
					no_tsp,
					git_external_diff: ext_diff,
					..other.as_deref().cloned().unwrap_or_default()
				};
				&adjusted
			},
		};
		let mut frame =
			crate::bridge::answer(self.shell.bridge_shell, line, &self.shell.bridge_defs, options);
		self.end_frame_for_console(self.shell.bridge_shell, &mut frame);
		frame
	}

	/// The frame that has the shell leave the native prompt for its own
	/// (`\x1eE\n`), ended as this shell's editor reads frames. Send it only
	/// while the editor reads keys ([`Screen::bridge_ready`]).
	#[must_use]
	pub fn bridge_leave_frame(&self) -> Vec<u8> {
		self.leave_frame(self.shell.bridge_shell)
	}

	fn leave_frame(&self, shell: crate::ShellDialect) -> Vec<u8> {
		let mut frame = vec![crate::bridge::FRAME_PREFIX, b'E', b'\n'];
		self.end_frame_for_console(shell, &mut frame);
		frame
	}

	/// A shell an older Tern set up reported a prompt in another protocol
	/// version (it outlived an update) and waits for a frame: the leave
	/// frame, which every version reads, sends it back to its own prompt.
	pub(super) fn bridge_legacy(&mut self, shell: Option<crate::ShellDialect>) {
		let frame = self.leave_frame(shell.unwrap_or(self.shell.bridge_shell));
		self.replies.extend_from_slice(&frame);
	}

	/// Behind a `ConPTY` a nushell frame ends with RS CR: the console host
	/// turns an LF into Ctrl+Enter, which nushell's `term query` never reads
	/// as text, and a CR alone is what Enter types ahead. The other shells
	/// read keys, Ctrl+Enter's LF included.
	fn end_frame_for_console(&self, shell: crate::ShellDialect, frame: &mut Vec<u8>) {
		if self.behind_conpty() && shell == crate::ShellDialect::Nu && frame.last() == Some(&b'\n') {
			frame.pop();
			frame.extend_from_slice(&[crate::bridge::FRAME_PREFIX, b'\r']);
		}
	}

	/// A native prompt's `OSC 133;A;tern_header=1`: the shell prints the
	/// header's row itself, and the header marks the row the prompt starts
	/// on; the cursor stays and no row is added, removed or reused, so a
	/// console host keeping its own copy of the screen (`ConPTY`) addresses
	/// the same rows. After a ready report it begins a frame: the last one
	/// compacts (its header's row becomes the separator, its input row a
	/// chevron; a blank line's keeps both rows). Without a report the editor
	/// redraws its prompt (a reset, a resize, a clear, a menu) and the mark
	/// moves to the row it starts on. The shell's prompt draws the input row
	/// below.
	///
	/// A redraw never stops the editor reading keys: only a new prompt does,
	/// until its `OSC 133;B`.
	pub(super) fn bridge_frame(&mut self) {
		self.shell.bridge_starting = None;
		if let Some((status, bar)) = self.shell.bridge_next.take() {
			self.shell.bridge_editing = false;
			self.shell.bridge_line_rows = None;
			self.start_prompt(status);
			self.compact_bridge_prompt();
			self.shell.bridge_prompt = Some(bar);
		}
		self.mark_bridge_header();
	}

	/// Marks the cursor's row as the active header without moving the
	/// cursor (the shell breaks the row itself). A redraw elsewhere (bash
	/// below its own completion list) retires the frame it leaves, wherever
	/// that scrolled, as a compacted one: its header's row loses the mark,
	/// its input row the frame, and the painted `╰─` turns into a chevron.
	fn mark_bridge_header(&mut self) {
		let Some(bar) = self.shell.bridge_prompt.clone() else {
			return;
		};
		let row = self.cursor.row;
		let abs = self.scroll.pushed + row as u64;
		let shows = |line: &crate::cell::Line| matches!(line.prompt_frame(), PromptFrame::Header(shown) if Arc::ptr_eq(shown, &bar));
		if let Some(old) = self.shell.bridge_header.filter(|&old| old != abs)
			&& self.line_at_abs(old).is_some_and(shows)
		{
			self.retire_frame(old);
		}
		for other in (0..self.rows).filter(|&other| other != row) {
			if shows(&self.grid[other]) {
				self.retire_frame(self.scroll.pushed + other as u64);
			}
		}
		// The header's row starts a line of its own, whatever wrapped into
		// it (bash ends an open line with `$COLUMNS` spaces, which wrap from
		// column 0 while it has not heard of a narrower size): a rewrap that
		// joined it to the row above would take the frame off its row.
		if let Some(above) = abs.checked_sub(1).and_then(|abs| self.line_at_abs_mut(abs)) {
			above.wrapped = false;
		}
		let line = &mut self.grid[row];
		line.reset(self.cols);
		line.prompt = Prompt::Start;
		line.set_prompt_frame(PromptFrame::Header(bar));
		self.shell.bridge_header = Some(abs);
		self.shell.prompt_redraw = false;
	}

	pub(super) fn draw_bridge_prefix(&mut self) {
		let line = &mut self.grid[self.cursor.row];
		line.reset(self.cols);
		line.set_prompt_frame(PromptFrame::Input);
		let style = Style::new(&frame_pen());
		let width = (self.cols - 1).min(3);
		for (col, ch) in "╰─ ".chars().take(width).enumerate() {
			line.set(col, Cell::text(ch, style, 0));
		}
		self.cursor.col = width;
		self.cursor.wrap_pending = false;
		self.shell.prompt_input = Some((1, width));
	}

	/// The shell left the native prompt (`tbr;q`). The header's row stays,
	/// as the shell printed it; the input row loses its frame (some shells
	/// print their own prompt below it, not over it).
	pub(super) fn bridge_quit(&mut self) {
		let header = self.bridge_header_row();
		self.shell.bridge_active = false;
		self.shell.bridge_next = None;
		self.shell.bridge_prompt = None;
		self.shell.bridge_editing = false;
		self.shell.bridge_starting = None;
		self.shell.bridge_header = None;
		self.shell.bridge_line_rows = None;
		self.shell.bridge_nested = 0;
		let Some(header) = header else {
			return;
		};
		self.grid[header].set_prompt_frame(PromptFrame::None);
		if let Some(line) = self.grid.get_mut(header + 1)
			&& matches!(line.prompt_frame(), PromptFrame::Input)
		{
			line.set_prompt_frame(PromptFrame::None);
			let style = Style::new(&frame_pen());
			for (col, ch) in ['╰', '─'].into_iter().enumerate() {
				if line.cells().get(col) == Some(&Cell::text(ch, style, 0)) {
					line.set(col, Cell::BLANK);
				}
			}
		}
	}

	/// The command `cmdline` started: what was typed replaces the editor's
	/// own drawing of it (highlighted, with a suggestion, or rewritten to
	/// what Tern ran) on the rows from `input` the editor drew it on
	/// ([`EditorRows`]), when it fits them. Rows below them hold what hooks
	/// printed before the command started, and keep it; the cursor stays
	/// where the editor (or the hooks) left it.
	fn commit_bridge_line(&mut self, input: u64, rows: EditorRows, cmdline: &str) {
		let pushed = self.scroll.pushed;
		let Some(first) = input
			.checked_sub(pushed)
			.and_then(|row| usize::try_from(row).ok())
			.filter(|&row| row < self.rows)
		else {
			return;
		};
		let at = pushed + self.cursor.row as u64;
		let end = rows.end.unwrap_or_else(|| rows.low.max(at)).max(input);
		let last = usize::try_from(end - pushed).map_or(self.rows - 1, |row| row.min(self.rows - 1));
		let prefix = (self.cols - 1).min(3);
		if committed_rows(cmdline, self.cols, prefix) > last + 1 - first {
			return;
		}
		let cursor = (self.cursor.row, self.cursor.col, self.cursor.wrap_pending);
		self.cursor.row = first;
		self.cursor.col = 0;
		self.cursor.wrap_pending = false;
		self.erase_rows(first, last + 1);
		self.draw_bridge_prefix();
		// The editor's rows bound the line even where the estimate is off.
		let margins = (self.vt.top, self.vt.bottom);
		(self.vt.top, self.vt.bottom) = (first, last);
		self.commit_bridge_input(cmdline);
		(self.vt.top, self.vt.bottom) = margins;
		(self.cursor.row, self.cursor.col, self.cursor.wrap_pending) = cursor;
	}

	/// The bridge turned the tty's echo off. Paint the submitted spelling
	/// as text, never as VT input. Only line breaks and tabs move the cursor.
	fn commit_bridge_input(&mut self, cmdline: &str) {
		let style = std::mem::replace(&mut self.cursor.style, Style::DEFAULT);
		let link = std::mem::take(&mut self.vt.active_link);
		let charset = std::mem::replace(&mut self.vt.charsets[self.vt.shift], Charset::Ascii);
		let wrap = std::mem::replace(&mut self.modes.autowrap, true);
		let mut start = 0;
		for (i, ch) in cmdline.match_indices(char::is_control) {
			if start < i {
				self.print_text(&cmdline[start..i], false);
			}
			start = i + ch.len();
			match ch {
				"\n" => {
					self.cursor.col = 0;
					self.cursor.wrap_pending = false;
					self.index();
				},
				"\r" if cmdline[start..].starts_with('\n') => {},
				"\t" => self.control_tab(),
				_ => self.print_text("�", false),
			}
		}
		if start < cmdline.len() {
			self.print_text(&cmdline[start..], false);
		}
		self.modes.autowrap = wrap;
		self.vt.charsets[self.vt.shift] = charset;
		self.vt.active_link = link;
		self.cursor.style = style;
	}

	/// OSC 133: shell integration marks. The marks and their options are
	/// ASCII and matched as bytes; only a command line is decoded as text.
	fn shell_mark(&mut self, payload: &[u8]) {
		let _span = tracing::trace_span!("shell_integration", bytes = payload.len()).entered();
		if payload.is_empty() || self.cursor.row >= self.rows {
			tracing::debug!(
				kind = "osc133",
				bytes = payload.len(),
				"malformed shell integration mark"
			);
			return;
		}
		let (mark, rest) = (payload[0], &payload[1..]);
		let params = rest.strip_prefix(b";");
		match mark {
			b'A' => {
				// The shell starts (or continues) a prompt; the options of the
				// previous prompt are forgotten.
				self.shell.prompt_settings = PROMPT_REDRAWS_DEFAULT;
				let mut kind = Prompt::Start;
				parse_prompt_mark(rest, &mut kind, &mut self.shell.prompt_settings);
				// Under the native prompt the header marks the prompt's
				// start; continuation prompts stay within its input. A
				// prompt without `tern_header=1`, or with neither a report
				// announcing it nor a frame on screen, is a program's own (a
				// nested shell): marked as a raw one, it ends nothing of the
				// native prompt's.
				if self.shell.bridge_active
					&& !self.alt_screen()
					&& self.shell.prompt_settings.shell_header_row
					&& (self.shell.bridge_next.is_some() || self.shell.bridge_prompt.is_some())
				{
					if kind == Prompt::Start {
						self.shell.prompt_input = None;
						self.bridge_frame();
					}
					return;
				}
				self.shell.prompt_input = None;
				if kind == Prompt::Start && !self.shell.bridge_active {
					self.start_prompt(0);
				}
				self.grid[self.cursor.row].prompt = kind;
			},
			b'B' => {
				self.shell.bridge_starting = None;
				if self.shell.bridge_prompt.is_some() && !self.alt_screen() {
					self.shell.bridge_editing = true;
					self.shell.bridge_line_rows =
						Some(EditorRows { low: self.scroll.pushed + self.cursor.row as u64, end: None });
					if let Some(row) = self.bridge_header_row().map(|row| row + 1)
						&& row < self.rows
					{
						self.grid[row].set_prompt_frame(PromptFrame::Input);
						// A row the shell broke into may hold an older mark.
						// Its frame's glyphs are painted here: the shell
						// leaves their cells blank, since Windows consoles
						// write what their code page lacks as `?`.
						self.grid[row].prompt = Prompt::None;
						if self.cols > 3 {
							let style = Style::new(&frame_pen());
							self.grid[row].set(0, Cell::text('╰', style, 0));
							self.grid[row].set(1, Cell::text('─', style, 0));
						}
					}
				}
				self.shell.prompt_redraw = false;
				self.shell.prompt_input = self
					.prompt_row()
					.filter(|_| !self.alt_screen() && !self.shell.command_running)
					.map(|first| {
						// A prompt filling its row exactly leaves the wrap
						// pending: input starts at the next row's first cell,
						// not on the prompt's last one.
						let below = self.cursor.row - first;
						if self.cursor.wrap_pending {
							(below + 1, 0)
						} else {
							(below, self.cursor.col)
						}
					});
			},
			b'C' => {
				// A program's own shell integration inside the native
				// prompt's command (a nested shell) starts commands of its
				// own: their ends are not this command's.
				if self.shell.bridge_active
					&& self.shell.command_running
					&& self.shell.bridge_prompt.is_none()
				{
					self.shell.bridge_nested += 1;
					return;
				}
				// Everything after `C;` starts with `cmdline=` or
				// `cmdline_url=`.
				let (cmdline, expanded) = params
					.filter(|params| params.starts_with(b"cmdline"))
					.map_or_else(
						|| (String::new(), None),
						|params| command_lines(&String::from_utf8_lossy(params)),
					);
				// Remember the absolute prompt row before a multiline command
				// can scroll it away. Output, marks and the lens begin only
				// after the bridge has committed the submitted command.
				let mark_row = if self.shell.bridge_prompt.is_some() && !self.alt_screen() {
					// The header's row, also after a long line or a hook's
					// output scrolled it into the history.
					let header = self.bridge_header_abs();
					let mark = header.unwrap_or_else(|| {
						self.scroll.pushed + self.prompt_start_row().unwrap_or(self.cursor.row) as u64
					});
					self.shell.bridge_prompt = None;
					self.shell.bridge_editing = false;
					let rows = self.shell.bridge_line_rows.take();
					if let Some(header) = header
						&& !cmdline.is_empty()
					{
						let input = header + 1;
						let rows = rows.unwrap_or(EditorRows { low: input, end: None });
						self.commit_bridge_line(input, rows, &cmdline);
					}
					mark
				} else {
					self.scroll.pushed + self.prompt_start_row().unwrap_or(self.cursor.row) as u64
				};
				self.shell.prompt_input = None;
				self.shell.prompt_redraw = false;
				self.set_command_mark_at(mark_row, crate::cell::CommandMark::default());
				self.shell.command_mark_row = Some(mark_row);
				self.shell.command_started_at = Some(web_time::Instant::now());
				self.grid[self.cursor.row].prompt = Prompt::Output;
				self.shell.command_row = Some(self.scroll.pushed + self.cursor.row as u64);
				tracing::debug!("shell command started");
				self.shell.command_running = true;
				self.shell.command_drew = false;
				self.shell.command_input = Some(ShellInput {
					key_depth:    self.vt.key_flags[0].depth(),
					paste_events: self.modes.paste_events,
				});
				self.elide_started();
				self.lens_open(&cmdline, expanded.as_deref());
				self.events.push(Event::CommandStarted { cmdline });
			},
			b'D' => {
				if self.shell.bridge_nested > 0 {
					self.shell.bridge_nested -= 1;
					return;
				}
				self.shell.prompt_input = None;
				let status = params
					.and_then(|params| std::str::from_utf8(params).ok())
					.and_then(|params| params.parse::<i32>().ok())
					.unwrap_or(0);
				self.lens_finish(status);
				self.finish_command(status);
			},
			_ => {},
		}
	}

	/// Ends the current command, if one was started with `OSC 133;C` (kitty
	/// ignores an end mark that has no matching start).
	fn finish_command(&mut self, exit_status: i32) {
		if !self.shell.command_running {
			return;
		}
		self.shell.command_running = false;
		self.shell.last_exit_status = exit_status;
		let duration_ms = self
			.shell
			.command_started_at
			.take()
			.map(|started| u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
		if let Some(abs) = self.shell.command_mark_row.take() {
			self.set_command_mark_at(abs, crate::cell::CommandMark {
				status: Some(exit_status),
				duration_ms,
			});
		}
		// Long output folds.
		self.elide_finished();
		// Input modes a killed program changed and never reset go back to the
		// shell's: keyboard frames it pushed on the main screen (the shell's
		// own, at or below the depth, stay) and paste events.
		if let Some(input) = self.shell.command_input.take() {
			self.vt.key_flags[0].truncate(input.key_depth);
			self.modes.paste_events = input.paste_events;
		}
		// A program that died mid-work leaves its report up.
		self
			.host
			.notifications
			.set_progress(ProgressState::Unset, 0);
		self.change_status(|records| records.progress(ProgressState::Unset, 0));
		tracing::debug!(status = exit_status, "shell command finished");
		self.events.push(Event::CommandFinished { exit_status });
	}

	/// OSC 5113: a file transfer.
	fn transfer(&mut self, payload: &[u8]) {
		let actions = self.host.transfers.handle(payload);
		self.handle_transfer_actions(actions);
	}

	/// Runs the actions the file-transfer module returned and drains the
	/// batches of bulk replies it produces.
	pub(super) fn handle_transfer_actions(&mut self, actions: Vec<TransferAction>) {
		for action in actions {
			match action {
				TransferAction::Reply(bytes) => self.replies.extend_from_slice(&bytes),
				TransferAction::Ask(request) => self.events.push(Event::TransferRequest(request)),
				// The session ended; an embedder dialog for it can be closed.
				TransferAction::Done { .. } => {},
			}
		}
		let mut more = self.host.transfers.poll();
		while !more.is_empty() {
			for action in more {
				match action {
					TransferAction::Reply(bytes) => self.replies.extend_from_slice(&bytes),
					TransferAction::Ask(request) => self.events.push(Event::TransferRequest(request)),
					TransferAction::Done { .. } => {},
				}
			}
			more = self.host.transfers.poll();
		}
	}

	/// Queues `payload` as an OSC reply, terminated like the request that
	/// caused it: BEL for a BEL-terminated request, ST otherwise.
	pub(super) fn push_reply(&mut self, bell: bool, payload: &[u8]) {
		let framed = frame_reply(bell, payload);
		self.replies.extend_from_slice(&framed);
	}

	/// Queues `payload` as one packet of a clipboard read's answer, framed
	/// like the request that caused it. The screen keeps the packets whole
	/// ([`Screen::take_read_answers`]), so a multi-megabyte answer is
	/// written behind the program's input without holding up a key.
	pub(super) fn push_read_answer(&mut self, bell: bool, payload: &[u8]) {
		self.answers.push(frame_reply(bell, payload));
	}

	/// DCS `@kitty-cmd`: a remote-control command (the bytes after the
	/// prefix, the JSON object included).
	pub(super) fn remote_control(&mut self, command: &[u8]) {
		self.events.push(Event::RemoteControl(command.to_vec()));
	}
}

/// Which of the three notification escape codes arrived.
#[derive(Clone, Copy, Debug)]
enum Which {
	/// `OSC 9` (also `ConEmu` progress).
	Osc9,
	/// `OSC 99`.
	Osc99,
	/// `OSC 777`.
	Osc777,
}

/// Splits an OSC payload into its numeric code and the rest.
fn split_code(data: &[u8]) -> (&[u8], &[u8]) {
	match data.iter().position(|&b| b == b';') {
		Some(i) => (&data[..i], &data[i + 1..]),
		None => (data, &[]),
	}
}

/// The bytes after the first `;` of an OSC payload, if there is one.
fn after_code(data: &[u8]) -> Option<&[u8]> {
	data.iter().position(|&b| b == b';').map(|i| &data[i + 1..])
}

/// Frames an OSC reply: `ESC ] payload` plus `BEL` or `ESC \`.
pub(super) fn frame_reply(bell: bool, payload: &[u8]) -> Vec<u8> {
	let mut out = Vec::with_capacity(payload.len() + 4);
	out.extend_from_slice(b"\x1b]");
	out.extend_from_slice(payload);
	if bell {
		out.push(0x07);
	} else {
		out.extend_from_slice(b"\x1b\\");
	}
	out
}

/// `payload`, decoded like [`String::from_utf8_lossy`]: control characters
/// are dropped, then runs of whitespace become one space. Unlike
/// [`sanitize_control_codes`], `DEL` and the C0 separators survive here
/// (kitty's title regexes do not list them).
fn sanitize_title(payload: &[u8]) -> String {
	let mut out = String::with_capacity(payload.len());
	let mut in_space = false;
	// A dropped control character leaves `in_space` alone: the runs of
	// whitespace are those of the text without it.
	let mut push = |c: char| {
		if matches!(c, '\u{0}'..='\u{19}' | '\u{80}'..='\u{9f}') {
			return;
		}
		let space = c.is_whitespace();
		if !(space && in_space) {
			out.push(if space { ' ' } else { c });
		}
		in_space = space;
	};
	for chunk in payload.utf8_chunks() {
		chunk.valid().chars().for_each(&mut push);
		if !chunk.invalid().is_empty() {
			push(char::REPLACEMENT_CHARACTER);
		}
	}
	out
}

/// Drops `\0`-`\t`, `\x0b`-`\x1f` and `DEL`-`\x9f` (so `\n` survives and the
/// caller can turn it into a space).
fn sanitize_control_codes(text: &str) -> String {
	text
		.chars()
		.filter(|&c| !matches!(c, '\u{0}'..='\u{9}' | '\u{b}'..='\u{1f}' | '\u{7f}'..='\u{9f}'))
		.collect()
}

/// The path and host of an OSC 7 URL: `(None, None)` for a non-URL or an
/// empty path, else [`path_from_osc7`] and the URL's authority (percent
/// decoded for `file://`), `None` when empty or `localhost`.
fn parse_osc7(url: &str) -> (Option<PathBuf>, Option<String>) {
	let Some((authority, path)) = path_from_osc7(url) else {
		return (None, None);
	};
	let host = Some(authority).filter(|h| !h.is_empty() && !h.eq_ignore_ascii_case("localhost"));
	(Some(path), host)
}

/// The path of a `file://` or `kitty-shell-cwd://` URL, percent decoded, with
/// NULs removed, and the URL's authority; a non-URL, or an empty path, is
/// `None`.
///
/// The path is spelled as the shell's machine names it: [`windows_path`] on
/// Windows, and on any machine for a drive path (`/C:/x`, [`drive_url`]),
/// which only a Windows shell reports: a Mac or browser window showing a
/// remote Windows host's pane hands it back to that host, whose git and file
/// system read `C:\x`, not `/C:/x`.
fn path_from_osc7(url: &str) -> Option<(String, PathBuf)> {
	let (host, path) = if let Some(rest) = url.strip_prefix("kitty-shell-cwd://") {
		let slash = rest.find('/')?;
		(rest[..slash].to_owned(), rest[slash..].to_owned())
	} else {
		let rest = url.strip_prefix("file://")?;
		let slash = rest.find('/')?;
		let (host, rest) = rest.split_at(slash);
		let end = rest.find(['?', '#']).unwrap_or(rest.len());
		(
			percent::decode_str_lossy(host).into_owned(),
			percent::decode_str_lossy(&rest[..end]).into_owned(),
		)
	};
	let path = path.replace('\0', "");
	if path.is_empty() {
		return None;
	}
	let path = if cfg!(windows) || drive_url(&path) {
		windows_path(&path)
	} else {
		path
	};
	Some((host.replace('\0', ""), PathBuf::from(path)))
}

/// A file URL's path as Windows names it: `/C:/x` is the drive path `C:\x`
/// (RFC 8089's form for a drive letter), `/c/x` (MSYS's, as Git Bash writes
/// it) is `C:\x`, `//server/share` the UNC path `\\server\share`, and every
/// `/` a `\`.
fn windows_path(path: &str) -> String {
	let bytes = path.as_bytes();
	let msys = bytes.len() >= 2
		&& bytes[0] == b'/'
		&& bytes[1].is_ascii_alphabetic()
		&& matches!(bytes.get(2), None | Some(b'/'));
	if msys {
		let mut native = format!("{}:", char::from(bytes[1].to_ascii_uppercase()));
		native.push_str(&path[2..].replace('/', "\\"));
		if native.len() == 2 {
			native.push('\\');
		}
		return native;
	}
	let drive = drive_url(path);
	let mut native = if drive { &path[1..] } else { path }.replace('/', "\\");
	// `C:` alone is the drive's current directory, not its root.
	if drive && native.len() == 2 {
		native.push('\\');
	}
	native
}

/// Whether a file URL's path is RFC 8089's form of a Windows drive path:
/// `/C:` or `/C:/x`.
fn drive_url(path: &str) -> bool {
	let bytes = path.as_bytes();
	bytes.len() >= 3
		&& bytes[0] == b'/'
		&& bytes[1].is_ascii_alphabetic()
		&& bytes[2] == b':'
		&& matches!(bytes.get(3), None | Some(b'/'))
}

/// Parses the options of an `OSC 133;A` mark.
fn parse_prompt_mark(options: &[u8], kind: &mut Prompt, settings: &mut PromptSettings) {
	for token in options.split(|&b| b == b';') {
		match token {
			b"k=s" => *kind = Prompt::Secondary,
			b"redraw=0" => settings.redraws_prompts = false,
			b"tern_header=1" => settings.shell_header_row = true,
			b"special_key=1" => settings.uses_special_keys = true,
			b"click_events=1" => {
				settings.supports_click_events = true;
				settings.relative_click_events = false;
			},
			b"click_events=2" => {
				settings.supports_click_events = true;
				settings.relative_click_events = true;
			},
			_ => {},
		}
	}
}

/// The typed and, when the shell sent one, the alias-expanded command line
/// of a `133;C` mark's parameters: `cmdline=` (or `cmdline_url=`, which
/// takes the rest of the mark as kitty does) and `cmdline_expanded=`, each
/// `%q`-quoted and separated by unquoted `;`.
fn command_lines(params: &str) -> (String, Option<String>) {
	if params.starts_with("cmdline_url=") {
		return (decode_cmdline(params), None);
	}
	let mut typed = String::new();
	let mut expanded = None;
	for param in split_quoted(params) {
		match param.split_once('=') {
			Some(("cmdline_expanded", value)) => expanded = Some(first_shell_word(value)),
			Some(("cmdline" | "cmdline_url", _)) => typed = decode_cmdline(param),
			_ => {},
		}
	}
	(typed, expanded)
}

/// `text` split at every `;` outside shell quotes and backslash escapes.
fn split_quoted(text: &str) -> Vec<&str> {
	let mut out = Vec::new();
	let mut quote: Option<u8> = None;
	let mut start = 0;
	let mut escaped = false;
	for (i, byte) in text.bytes().enumerate() {
		if escaped {
			escaped = false;
			continue;
		}
		match (quote, byte) {
			(Some(b'\''), b'\'') | (Some(b'"'), b'"') => quote = None,
			(Some(b'\''), _) => {},
			(_, b'\\') => escaped = true,
			(None, b'\'' | b'"') => quote = Some(byte),
			(None, b';') => {
				out.push(&text[start..i]);
				start = i + 1;
			},
			_ => {},
		}
	}
	out.push(&text[start..]);
	out
}

/// `cmdline=<shell quoted value>` gives that value with its quoting removed
/// (the shells send the whole command line as one word, `%q`-encoded, so the
/// first shell word *is* the command line), `cmdline_url=<url>` a percent
/// decoded string, anything else is empty.
fn decode_cmdline(text: &str) -> String {
	let (kind, value) = text.split_once('=').unwrap_or((text, ""));
	match kind {
		"cmdline" => first_shell_word(value),
		"cmdline_url" => percent::decode_str_lossy(value).into_owned(),
		_ => String::new(),
	}
}

/// The first word of a shell quoted string, with `'…'`, `"…"`, backslash
/// escapes and backslash-newline continuations resolved.
fn first_shell_word(text: &str) -> String {
	let mut chars = text.chars().peekable();
	while chars.peek().is_some_and(|c| c.is_whitespace()) {
		chars.next();
	}
	let mut out = String::new();
	let mut quote: Option<char> = None;
	while let Some(c) = chars.next() {
		match (quote, c) {
			(Some('\''), '\'') => quote = None,
			(Some('\''), _) => out.push(c),
			(Some('"'), '"') => quote = None,
			(Some('"'), '\\') => {
				if let Some(escaped) = chars.next() {
					out.push(escaped);
				}
			},
			(Some('"'), _) => out.push(c),
			// Any other quote character (only the two above are ever stored).
			(Some(_), _) => out.push(c),
			(None, '\'' | '"') => quote = Some(c),
			(None, '\\') => {
				if chars.peek() == Some(&'\n') {
					chars.next();
				} else if let Some(escaped) = chars.next() {
					out.push(escaped);
				}
			},
			(None, c) if c.is_whitespace() => break,
			(None, _) => out.push(c),
		}
	}
	out
}

#[cfg(test)]
mod tests {
	use std::path::Path;

	use stencil_encoding::base64::{Engine as _, STANDARD, decode_python};

	use super::{Screen, windows_path};
	use crate::{
		cell::Prompt,
		clipboard::{ClipboardTarget, PermissionAnswer},
		events::Event,
		notify::ProgressState,
		pointer::PointerShape,
		status::{State, Update},
	};

	/// Feeds `bytes` and returns everything they produced, as the pty would
	/// write it: plain replies first, then clipboard read answer packets.
	fn feed(screen: &mut Screen, bytes: &[u8]) -> Vec<u8> {
		screen.feed(bytes);
		let mut out = screen.take_replies();
		out.extend(screen.take_read_answers().concat());
		out
	}

	/// Feeds an escape sequence written as text.
	fn osc(screen: &mut Screen, text: &str) -> Vec<u8> {
		feed(screen, text.as_bytes())
	}

	#[test]
	fn titles_are_sanitized_and_reported_once() {
		let mut screen = Screen::new(10, 2);
		osc(&mut screen, "\x1b]2;a\x00\x01 \t\n\x0c\rb\x07");
		assert_eq!(screen.title(), "a b");
		assert_eq!(screen.take_events(), vec![Event::TitleChanged {
			title: "a b".to_owned(),
			icon:  String::new(),
		}]);
		// Setting the same title again changes nothing.
		osc(&mut screen, "\x1b]2;a b\x1b\\");
		assert!(screen.take_events().is_empty());
		// Bytes that are not UTF-8 decode as in `String::from_utf8_lossy`.
		feed(&mut screen, b"\x1b]2;\xff\xfe x  \x01 y\x07");
		assert_eq!(screen.title(), "\u{fffd}\u{fffd} x y");
		screen.take_events();
		osc(&mut screen, "\x1b]2;a b\x1b\\");
		screen.take_events();
		// OSC 1 sets only the icon.
		osc(&mut screen, "\x1b]1;icon\x07");
		assert_eq!(screen.title(), "a b");
		assert_eq!(screen.titles.icon_title, "icon");
		assert_eq!(screen.take_events(), vec![Event::TitleChanged {
			title: "a b".to_owned(),
			icon:  "icon".to_owned(),
		}]);
		// OSC 0 sets both, and an empty title resets to "".
		osc(&mut screen, "\x1b]0;both\x07");
		assert_eq!((screen.title(), screen.titles.icon_title.as_str()), ("both", "both"));
		screen.take_events();
		osc(&mut screen, "\x1b]0;\x07");
		assert_eq!((screen.title(), screen.titles.icon_title.as_str()), ("", ""));
		assert_eq!(screen.take_events(), vec![Event::TitleChanged {
			title: String::new(),
			icon:  String::new(),
		}]);
	}

	#[test]
	fn osc7_reports_the_working_directory() {
		let mut screen = Screen::new(10, 2);
		osc(&mut screen, "\x1b]7;file://host/tmp/x\x07");
		assert_eq!(screen.cwd(), Some(Path::new("/tmp/x")));
		assert_eq!(screen.cwd_host(), Some("host"));
		assert_eq!(screen.take_events(), vec![Event::CwdChanged {
			path: Some("/tmp/x".into()),
			host: Some("host".into()),
		}]);
		// Percent escapes are decoded and any query or fragment dropped.
		osc(&mut screen, "\x1b]7;file://host/tmp/a%20b?q#f\x07");
		assert_eq!(screen.cwd(), Some(Path::new("/tmp/a b")));
		// A file URL with no authority, or `localhost`, names no host.
		osc(&mut screen, "\x1b]7;file:///tmp/c\x07");
		assert_eq!((screen.cwd(), screen.cwd_host()), (Some(Path::new("/tmp/c")), None));
		osc(&mut screen, "\x1b]7;file://LocalHost/tmp/c\x07");
		assert_eq!(screen.cwd_host(), None);
		// kitty's own scheme.
		osc(&mut screen, "\x1b]7;kitty-shell-cwd://box.lan/tmp/y\x07");
		assert_eq!((screen.cwd(), screen.cwd_host()), (Some(Path::new("/tmp/y")), Some("box.lan")));
		// The same path from another host is a change.
		screen.take_events();
		osc(&mut screen, "\x1b]7;file://other/tmp/y\x07");
		assert_eq!(screen.take_events(), vec![Event::CwdChanged {
			path: Some("/tmp/y".into()),
			host: Some("other".into()),
		}]);
		// Anything else, and an empty path, clear both.
		osc(&mut screen, "\x1b]7;not-a-url\x07");
		assert_eq!((screen.cwd(), screen.cwd_host()), (None, None));
		assert_eq!(screen.take_events(), vec![Event::CwdChanged { path: None, host: None }]);
		osc(&mut screen, "\x1b]7;not-a-url\x07");
		assert!(screen.take_events().is_empty(), "an unchanged cwd raises nothing");
	}

	#[test]
	fn osc7_from_a_wsl_shell_names_a_windows_directory_on_this_machine() {
		// The integration in WSL writes the directory as Windows names it
		// (`wsl` flag): the distribution's share, or a mounted drive.
		let mut screen = Screen::new(10, 2);
		osc(&mut screen, "\x1b]7;file:////wsl.localhost/Ubuntu/home/me/a%20b\x07");
		let share = if cfg!(windows) {
			r"\\wsl.localhost\Ubuntu\home\me\a b"
		} else {
			"//wsl.localhost/Ubuntu/home/me/a b"
		};
		assert_eq!((screen.cwd(), screen.cwd_host()), (Some(Path::new(share)), None));
	}

	#[test]
	fn osc7_names_a_windows_drive_as_windows_does_on_any_machine() {
		// PowerShell on a remote Windows host, seen from a Mac: the host's
		// git and file system read the directory only as Windows spells it.
		let mut screen = Screen::new(10, 2);
		osc(&mut screen, "\x1b]7;file://DESKTOP-1/C%3A/Users/me/My%20Repo\x07");
		let want = (Some(Path::new(r"C:\Users\me\My Repo")), Some("DESKTOP-1"));
		assert_eq!((screen.cwd(), screen.cwd_host()), want);
		osc(&mut screen, "\x1b]7;file:///d:\x07");
		assert_eq!(screen.cwd(), Some(Path::new(r"d:\")));
		// A colon further on is no drive.
		osc(&mut screen, "\x1b]7;file:///C:x/y\x07");
		let colon = if cfg!(windows) { r"\C:x\y" } else { "/C:x/y" };
		assert_eq!(screen.cwd(), Some(Path::new(colon)));
	}

	#[test]
	fn osc9_9_reports_the_working_directory_not_a_notification() {
		let mut screen = Screen::new(10, 2);
		osc(&mut screen, "\x1b]9;9;\"C:\\Users\\me\\My Project\"\x1b\\");
		assert_eq!(screen.take_events(), vec![Event::CwdChanged {
			path: Some(r"C:\Users\me\My Project".into()),
			host: None,
		}]);
		// cmd's `$P` comes bare, and replaces an OSC 7 directory and its host.
		osc(&mut screen, "\x1b]7;file://box/tmp\x07");
		osc(&mut screen, "\x1b]9;9;D:\\src\x07");
		assert_eq!((screen.cwd(), screen.cwd_host()), (Some(Path::new(r"D:\src")), None));
		// An empty path says nothing.
		screen.take_events();
		osc(&mut screen, "\x1b]9;9;\x07");
		osc(&mut screen, "\x1b]9;9;\"\"\x07");
		assert!(screen.take_events().is_empty());
		assert_eq!(screen.cwd(), Some(Path::new(r"D:\src")));
	}

	#[test]
	fn file_url_paths_name_windows_drives_and_shares() {
		assert_eq!(windows_path("/C:/Users/a%b"), r"C:\Users\a%b");
		assert_eq!(windows_path("/d:"), r"d:\");
		assert_eq!(windows_path("/C:"), r"C:\");
		assert_eq!(windows_path("//server/share/dir"), r"\\server\share\dir");
		// Git Bash's (MSYS) drive form.
		assert_eq!(windows_path("/c/Users/me"), r"C:\Users\me");
		assert_eq!(windows_path("/c"), r"C:\");
		assert_eq!(windows_path("/d/"), r"D:\");
		// Not a drive: a longer name, or a colon further on.
		assert_eq!(windows_path("/cd/x"), r"\cd\x");
		assert_eq!(windows_path("/C:x"), r"\C:x");
		assert_eq!(windows_path("/tmp/x"), r"\tmp\x");
		assert_eq!(windows_path("/"), r"\");
	}

	#[test]
	fn osc1337_sets_and_removes_user_variables() {
		let mut screen = Screen::new(10, 2);
		// "hello" base64 encoded.
		osc(&mut screen, "\x1b]1337;SetUserVar=greeting=aGVsbG8=\x07");
		assert_eq!(screen.user_vars(), &[("greeting".to_owned(), "hello".to_owned())][..]);
		assert_eq!(screen.take_events(), vec![Event::UserVar {
			name:  "greeting".to_owned(),
			value: Some("hello".to_owned()),
		}]);
		// Several records in one escape code; an empty value is an empty
		// string, not a removal.
		osc(&mut screen, "\x1b]1337;SetUserVar=a=Yg==;SetUserVar=b=\x07");
		assert_eq!(
			screen.user_vars(),
			&[
				("greeting".to_owned(), "hello".to_owned()),
				("a".to_owned(), "b".to_owned()),
				("b".to_owned(), String::new()),
			][..]
		);
		screen.take_events();
		// No second `=` removes the variable.
		osc(&mut screen, "\x1b]1337;SetUserVar=a\x07");
		assert_eq!(
			screen.user_vars(),
			&[("greeting".to_owned(), "hello".to_owned()), ("b".to_owned(), String::new())][..]
		);
		assert_eq!(screen.take_events(), vec![Event::UserVar { name: "a".to_owned(), value: None }]);
		// Every other OSC 1337 command is ignored.
		osc(&mut screen, "\x1b]1337;CurrentDir=/tmp\x07");
		assert_eq!(screen.user_vars().len(), 2);
		assert!(screen.take_events().is_empty());
	}

	#[test]
	fn automatic_submission_requires_a_complete_prompt_not_startup_text() {
		let mut screen = Screen::new(80, 8);
		screen.feed(b"Startup question: ");
		assert!(!screen.shell_prompt_ready());
		osc(&mut screen, "\x1b]133;B\x07");
		assert!(!screen.shell_prompt_ready(), "B without a prompt is not readiness");
		osc(&mut screen, "\x1b]133;A\x07");
		screen.feed(b"Partial prompt");
		assert!(screen.at_prompt());
		assert!(!screen.shell_prompt_ready(), "prompt start is not prompt completion");
		osc(&mut screen, "\x1b]133;B\x07");
		assert!(screen.shell_prompt_ready());
		osc(&mut screen, "\x1b]133;C\x07");
		assert!(!screen.shell_prompt_ready());
		osc(&mut screen, "\x1b]133;D;130\x07");
		assert!(!screen.shell_prompt_ready(), "an interrupted command is not a prompt");
		osc(&mut screen, "\x1b]133;A\x07");
		assert!(!screen.shell_prompt_ready(), "slow prompt hook");
		osc(&mut screen, "\x1b]133;B\x07");
		assert!(screen.shell_prompt_ready());
		screen.feed(b"\x1bc");
		assert!(!screen.shell_prompt_ready(), "reset discards prompt readiness");
	}

	#[test]
	fn the_input_start_is_where_the_prompt_ended_and_moves_with_it() {
		let mut screen = Screen::new(20, 3);
		screen.feed(b"out\r\n\x1b]133;A\x07$ \x1b]133;B\x07ls");
		assert_eq!(screen.input_start(), Some((1, 2)));
		screen.feed(b"\x1b[?25l\r\n\r\n");
		assert_eq!(screen.input_start(), Some((0, 2)), "it scrolls with the prompt, cursor hidden");
		osc(&mut screen, "\x1b]133;C\x07");
		assert_eq!(screen.input_start(), None, "a command runs");
	}

	#[test]
	fn a_prompt_filling_its_row_starts_the_input_on_the_next() {
		let mut screen = Screen::new(10, 3);
		screen.feed(b"\x1b]133;A\x07$ 1234567>\x1b]133;B\x07");
		assert_eq!(screen.input_start(), Some((1, 0)));
	}

	#[test]
	fn the_input_start_survives_a_snapshot() {
		let mut screen = Screen::new(20, 3);
		screen.feed(b"out\r\n\x1b]133;A\x07$ \x1b]133;B\x07ls");
		let copy = Screen::restore(&screen.save(), crate::Config::default()).expect("restores");
		assert_eq!(copy.input_start(), Some((1, 2)));
	}

	#[test]
	fn osc133_marks_rows_and_reports_commands() {
		let mut screen = Screen::new(10, 4);
		// A prompt starts at the cursor row.
		osc(&mut screen, "\x1b]133;A\x07");
		assert_eq!(screen.prompt_mark(0), Prompt::Start);
		assert!(screen.take_events().is_empty(), "an A without a command raises nothing");
		// A secondary prompt marks the row differently and keeps its options.
		osc(&mut screen, "\x1b]133;A;k=s;redraw=0;special_key=1;click_events=2\x07");
		assert_eq!(screen.prompt_mark(0), Prompt::Secondary);
		assert!(!screen.prompt_settings().redraws_prompts);
		assert!(screen.prompt_settings().uses_special_keys);
		assert!(screen.prompt_settings().supports_click_events);
		assert!(screen.prompt_settings().relative_click_events);
		// A plain A starts a fresh prompt: all options are forgotten.
		osc(&mut screen, "\x1b]133;A\x07");
		assert!(screen.prompt_settings().redraws_prompts);
		assert!(!screen.prompt_settings().uses_special_keys);
		assert!(!screen.prompt_settings().supports_click_events);
		assert_eq!(screen.prompt_mark(0), Prompt::Start);
		// C marks the output and reports the command line. The shells encode
		// the whole command line as one shell word with `%q`, so `ls\ -la`
		// decodes to the whole line, spaces included.
		osc(&mut screen, "\x1b]133;C;cmdline=ls\\ -la\x07");
		assert_eq!(screen.prompt_mark(0), Prompt::Output);
		assert_eq!(screen.take_events(), vec![Event::CommandStarted {
			cmdline: "ls -la".to_owned(),
		}]);
		// Quotes are resolved too.
		osc(&mut screen, "\x1b]133;C;cmdline=echo\\ \\\"hi\\ there\\\"\x07");
		assert_eq!(screen.take_events(), vec![Event::CommandStarted {
			cmdline: "echo \"hi there\"".to_owned(),
		}]);
		// D ends it with the reported status.
		osc(&mut screen, "\x1b]133;D;42\x07");
		assert_eq!(screen.last_exit_status(), 42);
		assert_eq!(screen.take_events(), vec![Event::CommandFinished { exit_status: 42 }]);
		// A stored status survives a following mark with no status, and a D
		// without a command does nothing.
		osc(&mut screen, "\x1b]133;D\x07");
		assert_eq!(screen.last_exit_status(), 42);
		assert!(screen.take_events().is_empty());
		// `cmdline_url=` is percent decoded.
		osc(&mut screen, "\x1b]133;C;cmdline_url=%2Fbin%2Fsh\x07");
		assert_eq!(screen.take_events(), vec![Event::CommandStarted {
			cmdline: "/bin/sh".to_owned(),
		}]);
		// A following A ends the running command with status 0.
		osc(&mut screen, "\x1b]133;A\x07");
		assert_eq!(screen.last_exit_status(), 0);
		assert_eq!(screen.take_events(), vec![Event::CommandFinished { exit_status: 0 }]);
	}

	#[test]
	fn a_command_that_resets_the_terminal_still_finishes() {
		// `reset` and `kitten __benchmark__` send RIS, a program may send
		// DECSTR: the shell's command runs on and its D still ends it.
		for reset in ["\x1b]\x1b\\\x1bc", "\x1b[!p"] {
			let mut screen = Screen::new(10, 4);
			osc(&mut screen, "\x1b]133;A\x07$ \x1b]133;C;cmdline=reset\x07");
			screen.take_events();
			osc(&mut screen, reset);
			assert!(screen.command_running(), "{reset:?}");
			osc(&mut screen, "\x1b]133;D;0\x07");
			assert_eq!(
				screen.take_events(),
				vec![Event::CommandFinished { exit_status: 0 }],
				"{reset:?}"
			);
		}
	}

	#[test]
	fn redraws_prompt_only_at_a_prompt_the_shell_redraws() {
		let mut screen = Screen::new(10, 4);
		// No shell integration: no prompt known.
		osc(&mut screen, "out\r\n");
		assert!(!screen.redraws_prompt());
		// A two-line prompt: the cursor sits on the unmarked second line.
		osc(&mut screen, "\x1b]133;A\x07top\r\n$ ls");
		assert!(screen.redraws_prompt());
		// Running a command: the cursor is in its output.
		osc(&mut screen, "\x1b]133;C\x07\r\nfile\r\n");
		assert!(!screen.redraws_prompt());
		// A shell that never redraws.
		osc(&mut screen, "\x1b]133;A;redraw=0\x07$ ");
		assert!(!screen.redraws_prompt());
		// The alternate screen is the program's, whatever the main one shows.
		osc(&mut screen, "\x1b]133;A\x07$ \x1b[?1049h");
		assert!(!screen.redraws_prompt());
	}

	#[test]
	fn osc22_sets_the_pointer_shape_and_answers_queries() {
		let mut screen = Screen::new(10, 2);
		assert_eq!(screen.pointer_shape(), PointerShape::Text, "kitty's default is `beam`");
		// A BEL terminated query is answered with BEL, an ST one with ST.
		assert_eq!(osc(&mut screen, "\x1b]22;?__current__\x07"), b"\x1b]22;0\x07");
		assert_eq!(osc(&mut screen, "\x1b]22;?__default__\x1b\\"), b"\x1b]22;text\x1b\\");
		// Setting a shape raises the event the embedder applies.
		assert!(osc(&mut screen, "\x1b]22;wait\x07").is_empty());
		assert_eq!(screen.take_events(), vec![Event::PointerShape(PointerShape::Wait)]);
		assert_eq!(screen.pointer_shape(), PointerShape::Wait);
		assert_eq!(osc(&mut screen, "\x1b]22;?__current__\x07"), b"\x1b]22;wait\x07");
		// An unknown name changes nothing but is still applied (kitty
		// re-applies the pointer outside its per-name loop).
		osc(&mut screen, "\x1b]22;no-such-shape\x07");
		assert_eq!(screen.take_events(), vec![Event::PointerShape(PointerShape::Wait)]);
		// The alternate screen keeps its own stack.
		osc(&mut screen, "\x1b[?1049h");
		assert!(screen.alt_screen(), "mode 1049 enters the alternate screen");
		assert_eq!(screen.pointer_shape(), PointerShape::Text);
		osc(&mut screen, "\x1b]22;crosshair\x07");
		assert_eq!(screen.pointer_shape(), PointerShape::Crosshair);
		screen.take_events();
		osc(&mut screen, "\x1b[?1049l");
		assert_eq!(screen.pointer_shape(), PointerShape::Wait);
	}

	/// The states of the [`Event::Status`] events `screen` queued.
	fn statuses(screen: &mut Screen) -> Vec<Option<State>> {
		screen
			.take_events()
			.into_iter()
			.filter_map(|e| match e {
				Event::Status(update) => Some(update.record.map(|r| r.state)),
				_ => None,
			})
			.collect()
	}

	#[test]
	fn program_status_is_queried_reported_and_outlived() {
		let mut screen = Screen::new(10, 2);
		// The query gets its body back, terminated like the request.
		assert_eq!(osc(&mut screen, "\x1b]7501;?\x1b\\"), b"\x1b]7501;?\x1b\\");
		assert_eq!(osc(&mut screen, "\x1b]7501;?\x07"), b"\x1b]7501;?\x07");
		assert!(screen.take_events().is_empty());
		// Each change of the current state is an event; a repeat is not.
		osc(&mut screen, "\x1b]7501;state=working:app=omp\x07");
		osc(&mut screen, "\x1b]7501;state=working:app=omp\x07");
		osc(&mut screen, "\x1b]7501;state=blocked:kind=question:app=omp:msg=T2s/\x07");
		assert_eq!(statuses(&mut screen), [Some(State::Working), Some(State::Blocked)]);
		assert_eq!(screen.status().current().and_then(|r| r.msg.as_deref()), Some("Ok?"));
		// A new prompt drops what was under way; `done` waits to be seen.
		osc(&mut screen, "\x1b]7501;state=done:id=sub\x07\x1b]133;A\x07");
		assert_eq!(statuses(&mut screen), [Some(State::Done)]);
		osc(&mut screen, "\x1b]7501;state=working\x07");
		screen.program_exited();
		assert_eq!(statuses(&mut screen), [Some(State::Working), Some(State::Done)]);
		// A full reset drops everything.
		osc(&mut screen, "\x1bc");
		assert_eq!(statuses(&mut screen), [None]);
		// A sequence past 4096 bytes is discarded whole.
		let long = format!("\x1b]7501;state=done:x={}\x1b\\", "a".repeat(4096 - 21));
		assert_eq!(long.len(), 4097);
		osc(&mut screen, &long);
		assert!(screen.status().is_empty());
		osc(&mut screen, &long.replacen("x=a", "x=", 1));
		assert_eq!(statuses(&mut screen), [Some(State::Done)]);
	}

	#[test]
	fn program_status_updates_metadata_and_selects_other_records_in_the_same_state() {
		let mut screen = Screen::new(10, 2);
		let take = |screen: &mut Screen| {
			screen
				.take_events()
				.into_iter()
				.filter_map(|e| match e {
					Event::Status(Update { record: Some(record), entered }) => {
						Some((record.id, record.state, record.msg, entered))
					},
					_ => None,
				})
				.collect::<Vec<_>>()
		};
		osc(&mut screen, "\x1b]7501;state=blocked:id=build/a:msg=Rmlyc3Q/\x07");
		assert_eq!(take(&mut screen), [(
			String::from("build/a"),
			State::Blocked,
			Some(String::from("First?")),
			true
		)]);
		osc(&mut screen, "\x1b]7501;state=blocked:id=build/a:msg=TmV4dD8=\x07");
		assert_eq!(take(&mut screen), [(
			String::from("build/a"),
			State::Blocked,
			Some(String::from("Next?")),
			false
		)]);
		osc(&mut screen, "\x1b]7501;state=blocked:id=build/a:msg=TmV4dD8=\x07");
		assert!(take(&mut screen).is_empty(), "an identical report is not a new event");
		osc(&mut screen, "\x1b]7501;state=blocked:id=build/b\x07");
		assert_eq!(take(&mut screen), [(String::from("build/b"), State::Blocked, None, true)]);
		osc(&mut screen, "\x1b]7501;state=clear:id=build/b\x07");
		assert_eq!(take(&mut screen), [(
			String::from("build/a"),
			State::Blocked,
			Some(String::from("Next?")),
			true
		)]);
		osc(&mut screen, "\x1b]7501;state=working:id=build/a:progress=25\x07");
		take(&mut screen);
		osc(&mut screen, "\x1b]7501;state=working:id=build/a:progress=75\x07");
		assert_eq!(take(&mut screen), [(String::from("build/a"), State::Working, None, false)]);
		assert_eq!(screen.status().current().and_then(|r| r.progress), Some(75));
	}

	#[test]
	fn progress_stands_in_for_status_until_its_command_ends() {
		let mut screen = Screen::new(10, 2);
		osc(&mut screen, "\x1b]133;C\x07\x1b]9;4;3\x07");
		assert_eq!(statuses(&mut screen), [Some(State::Working)]);
		// The command ends with its progress up: the status goes with it.
		osc(&mut screen, "\x1b]133;D;1\x07");
		assert_eq!(statuses(&mut screen), [None]);
		// A program reporting for itself is not overruled by its progress.
		osc(&mut screen, "\x1b]133;C\x07\x1b]7501;state=idle\x07\x1b]9;4;3\x07");
		assert_eq!(statuses(&mut screen), [Some(State::Idle)]);
	}

	#[test]
	fn notifications_arrive_as_events() {
		let mut screen = Screen::new(10, 2);
		osc(&mut screen, "\x1b]9;hello\x07");
		let events = screen.take_events();
		let [Event::Notification(notification)] = events.as_slice() else {
			panic!("expected one notification, got {events:?}");
		};
		assert_eq!((notification.title.as_str(), notification.body.as_str()), ("hello", ""));
		// ConEmu progress (the status it stands in for follows it).
		osc(&mut screen, "\x1b]9;4;1;50\x07");
		assert_eq!(
			screen.take_events().first(),
			Some(&Event::Progress { state: ProgressState::Set, percent: 50 })
		);
		// OSC 777 (rxvt-unicode).
		osc(&mut screen, "\x1b]777;notify;title;body\x07");
		let shown = screen.take_events();
		let [Event::Notification(notification)] = shown.as_slice() else {
			panic!("expected one notification, got {shown:?}");
		};
		assert_eq!((notification.title.as_str(), notification.body.as_str()), ("title", "body"));
		// The OSC 99 capability query is mirrored with the request's own
		// terminator.
		let query_bytes = osc(&mut screen, "\x1b]99;i=7:p=?\x07");
		let query = String::from_utf8(query_bytes).unwrap();
		assert!(query.starts_with("\x1b]99;i=7:p=?;a=focus,report:"), "{query:?}");
		assert!(query.ends_with('\x07'), "{query:?}");
		assert!(query.contains("p=title,body,?,close,icon,alive,buttons"), "{query:?}");
		// Close requests become close events.
		osc(&mut screen, "\x1b]99;i=7:p=close\x07");
		assert!(screen.take_events().is_empty(), "an untracked id is not closed");
	}

	#[test]
	fn osc52_writes_reads_and_chunking() {
		let mut screen = Screen::new(10, 2);
		// Writing is allowed by kitty's default policy.
		osc(&mut screen, "\x1b]52;c;aGk=\x07");
		assert_eq!(screen.take_events(), vec![Event::ClipboardWrite {
			target: ClipboardTarget::Clipboard,
			data:   vec![("text/plain".to_owned(), b"hi".to_vec())],
		}]);
		// Reading asks the user first (kitty's default policy), and the
		// answer produces the read request.
		osc(&mut screen, "\x1b]52;p;?\x07");
		let prompted = screen.take_events();
		let [Event::ClipboardPermission(permission)] = prompted.as_slice() else {
			panic!("expected a permission prompt, got {prompted:?}");
		};
		assert_eq!(
			(permission.target, permission.for_write),
			(ClipboardTarget::PrimarySelection, false)
		);
		assert!(screen.take_events().is_empty());
		let prompt = permission.clone();
		screen.resolve_clipboard_permission(&prompt, PermissionAnswer::Always);
		let answered = screen.take_events();
		let [Event::ClipboardRead(read)] = answered.as_slice() else {
			panic!("expected a read request, got {answered:?}");
		};
		assert_eq!(read.target, ClipboardTarget::PrimarySelection);
		assert_eq!(read.mimes, ["text/plain"]);
		// Answering the read queues the base64 text reply as one escape code.
		let request = read.clone();
		screen.clipboard_read(&request, "text/plain", b"hi");
		assert_eq!(screen.take_read_answers(), vec![b"\x1b]52;p;aGk=\x1b\\".to_vec()]);
	}

	#[test]
	fn osc52_writes_chunked_payloads() {
		// A payload larger than the parser's escape-code limit arrives in
		// pieces; the screen must accumulate it into one write.
		let mut screen = Screen::new(10, 2);
		let data: Vec<u8> = (0..300_000u32).map(|i| b'a' + (i % 26) as u8).collect();
		let encoded = STANDARD.encode(&data);
		let mut escape = Vec::with_capacity(encoded.len() + 8);
		escape.extend_from_slice(b"\x1b]52;c;");
		escape.extend_from_slice(encoded.as_bytes());
		escape.push(0x07);
		feed(&mut screen, &escape);
		assert_eq!(screen.take_events(), vec![Event::ClipboardWrite {
			target: ClipboardTarget::Clipboard,
			data:   vec![("text/plain".to_owned(), data)],
		}]);
	}

	#[test]
	fn osc52_chunked_primary_write_keeps_its_target() {
		let mut screen = Screen::new(10, 2);
		let data: Vec<u8> = (0..300_000u32).map(|i| b'a' + (i % 26) as u8).collect();
		let encoded = STANDARD.encode(&data);
		let mut escape = Vec::with_capacity(encoded.len() + 8);
		escape.extend_from_slice(b"\x1b]52;p;");
		escape.extend_from_slice(encoded.as_bytes());
		escape.push(0x07);
		feed(&mut screen, &escape);
		assert_eq!(screen.take_events(), vec![Event::ClipboardWrite {
			target: ClipboardTarget::PrimarySelection,
			data:   vec![("text/plain".to_owned(), data)],
		}]);
		// With no write in flight, an empty where field means the clipboard.
		osc(&mut screen, "\x1b]52;;aGk=\x07");
		assert_eq!(screen.take_events(), vec![Event::ClipboardWrite {
			target: ClipboardTarget::Clipboard,
			data:   vec![("text/plain".to_owned(), b"hi".to_vec())],
		}]);
	}

	#[test]
	fn osc5522_reads_and_writes() {
		let mut screen = Screen::new(10, 2);
		// A write needs no prompt; its mime type and data live in the
		// metadata section and the payload.
		osc(&mut screen, "\x1b]5522;type=write\x07");
		osc(&mut screen, "\x1b]5522;type=wdata:mime=dGV4dC9wbGFpbg==;aGk=\x07");
		assert!(screen.take_events().is_empty(), "the data is not committed yet");
		osc(&mut screen, "\x1b]5522;type=wdata\x07");
		assert_eq!(screen.take_events(), vec![Event::ClipboardWrite {
			target: ClipboardTarget::Clipboard,
			data:   vec![("text/plain".to_owned(), b"hi".to_vec())],
		}]);
		// A read is prompted (kitty's default policy asks), and the answer
		// produces a read request whose reply is a 5522 OK / DATA / DONE
		// sequence.
		osc(&mut screen, "\x1b]5522;type=read;dGV4dC9wbGFpbg==\x07");
		let prompted = screen.take_events();
		let [Event::ClipboardPermission(permission)] = prompted.as_slice() else {
			panic!("expected a permission prompt, got {prompted:?}");
		};
		assert_eq!(permission.target, ClipboardTarget::Clipboard);
		let prompt = permission.clone();
		screen.resolve_clipboard_permission(&prompt, PermissionAnswer::Allow);
		let answered = screen.take_events();
		let [Event::ClipboardRead(read)] = answered.as_slice() else {
			panic!("expected a read request, got {answered:?}");
		};
		assert_eq!(read.mimes, ["text/plain"]);
		let request = read.clone();
		screen.clipboard_read(&request, "text/plain", b"hi");
		let replies = String::from_utf8(screen.take_read_answers().concat()).unwrap();
		assert!(replies.contains("5522;type=read:status=OK"), "{replies:?}");
		assert!(replies.contains("status=DATA:mime=dGV4dC9wbGFpbg==;"), "{replies:?}");
		assert!(replies.contains("status=DONE"), "{replies:?}");
	}

	#[test]
	fn a_paste_event_answers_the_following_read_itself() {
		// The embedder refuses every read (Tern does): the pasted data must
		// still reach the program.
		let mut screen = Screen::new(10, 2);
		let packets = screen.paste_event(
			ClipboardTarget::Clipboard,
			vec![("text/plain".to_owned(), b"hi".to_vec())],
			"pw123",
		);
		let text = String::from_utf8(packets.concat()).unwrap();
		assert!(text.contains("status=OK") && text.contains("status=DONE"), "{text:?}");
		// The program reads the announced type with the one-time password: the
		// screen answers with the pasted bytes, asking the embedder nothing.
		let read = "\x1b]5522;type=read:name=UGFzdGUgZXZlbnQ=:pw=cHcxMjM=;dGV4dC9wbGFpbg==\x1b\\";
		let replies = String::from_utf8(osc(&mut screen, read)).unwrap();
		assert_eq!(screen.take_events(), vec![]);
		assert_eq!(
			replies,
			"\x1b]5522;type=read:status=OK\x1b\\\x1b]5522;type=read:status=DATA:\
			 mime=dGV4dC9wbGFpbg==;aGk=\x1b\\\x1b]5522;type=read:status=DONE\x1b\\"
		);
		// Spent: the same password now goes through the policy, which asks.
		osc(&mut screen, read);
		assert!(matches!(screen.take_events().as_slice(), [Event::ClipboardPermission(_)]));
	}

	#[test]
	fn osc5113_asks_for_permission_and_answers() {
		let mut screen = Screen::new(10, 2);
		osc(&mut screen, "\x1b]5113;ac=send;id=s1\x07");
		let asked = screen.take_events();
		let [Event::TransferRequest(request)] = asked.as_slice() else {
			panic!("expected a transfer request, got {asked:?}");
		};
		assert_eq!(request.id, "s1");
		let id = request.id.clone();
		screen.permit_transfer(&id, false);
		let replies = String::from_utf8(screen.take_replies()).unwrap();
		assert!(replies.starts_with("\x1b]5113;ac=status;id=s1;st="), "{replies:?}");
		// The status is base64 on the wire ("EPERM:User refused the transfer").
		let encoded = replies
			.split("st=")
			.nth(1)
			.unwrap()
			.trim_end_matches("\x1b\\");
		let decoded = decode_python(encoded.as_bytes()).expect("status is base64");
		let status = String::from_utf8(decoded).unwrap();
		assert!(status.starts_with("EPERM"), "{status:?}");
	}

	#[test]
	fn osc72_answers_queries_and_reports_drags() {
		let mut screen = Screen::new(10, 2);
		// `t=q` is answered with a complete escape code (the drag protocol
		// frames its own replies, so the request's terminator is not used).
		let query = osc(&mut screen, "\x1b]72;t=q\x07");
		assert_eq!(query, b"\x1b]72;t=q\x1b\\");
		// Opting in to drops, then an OS drag over the window is forwarded to
		// the program.
		osc(&mut screen, "\x1b]72;t=a\x07");
		assert!(screen.take_events().is_empty(), "the ack is not an embedder event");
		screen.drag_enter((3, 1), (24, 16), &crate::dnd::DropOffer {
			mimes:     vec!["text/plain".to_owned()],
			ops:       crate::dnd::DropOps::Copy,
			from_self: false,
		});
		let replies = String::from_utf8(screen.take_replies()).unwrap();
		assert!(replies.starts_with("\x1b]72;t=m:"), "{replies:?}");
		assert!(screen.take_events().is_empty());
	}

	#[test]
	fn clipboard_refusals_follow_the_policy() {
		// Reads denied, writes allowed.
		let no_reads =
			crate::clipboard::ClipboardPolicy::from_option_string("write-clipboard write-primary");
		let config =
			crate::config::Config { clipboard: no_reads, ..crate::config::Config::default() };
		let mut screen = Screen::with_config(10, 2, config);
		// A refused read gets the empty text reply, framed with the request's
		// own terminator, and never prompts.
		assert_eq!(osc(&mut screen, "\x1b]52;c;?\x07"), b"\x1b]52;c;\x07");
		assert_eq!(osc(&mut screen, "\x1b]52;p;?\x1b\\"), b"\x1b]52;p;\x1b\\");
		assert!(screen.take_events().is_empty());
		// Writes are allowed, so they produce the event.
		osc(&mut screen, "\x1b]52;c;aGk=\x07");
		assert_eq!(screen.take_events().len(), 1);
		// The other way round: a refused write is silent (OSC 52 cannot
		// report it).
		let no_writes = crate::clipboard::ClipboardPolicy::from_option_string("read-clipboard");
		let config =
			crate::config::Config { clipboard: no_writes, ..crate::config::Config::default() };
		let mut screen = Screen::with_config(10, 2, config);
		assert!(osc(&mut screen, "\x1b]52;c;aGk=\x07").is_empty());
		assert!(screen.take_events().is_empty());
	}

	#[test]
	fn a_5522_write_can_need_permission() {
		// Writes denied by the policy, but the program offers a name and a
		// password, so the user is asked once.
		let no_writes =
			crate::clipboard::ClipboardPolicy::from_option_string("read-clipboard read-primary");
		let config =
			crate::config::Config { clipboard: no_writes, ..crate::config::Config::default() };
		let mut screen = Screen::with_config(10, 2, config);
		// `name=app`, `pw=pw` (base64).
		osc(&mut screen, "\x1b]5522;type=write:name=YXBw:pw=cHc=\x07");
		let prompted = screen.take_events();
		let [Event::ClipboardPermission(permission)] = prompted.as_slice() else {
			panic!("expected a permission prompt, got {prompted:?}");
		};
		assert!(permission.for_write, "this is a write prompt");
		let prompt = permission.clone();
		// `Always` remembers the password for the rest of the session.
		screen.resolve_clipboard_permission(&prompt, PermissionAnswer::Always);
		osc(&mut screen, "\x1b]5522;type=wdata:mime=dGV4dC9wbGFpbg==;aGk=\x07");
		osc(&mut screen, "\x1b]5522;type=wdata\x07");
		assert_eq!(screen.take_events(), vec![Event::ClipboardWrite {
			target: ClipboardTarget::Clipboard,
			data:   vec![("text/plain".to_owned(), b"hi".to_vec())],
		}]);
		// The same password is granted now: no second prompt.
		osc(&mut screen, "\x1b]5522;type=write:name=YXBw:pw=cHc=\x07");
		assert!(screen.take_events().is_empty());
		osc(&mut screen, "\x1b]5522;type=wdata:mime=dGV4dC9wbGFpbg==;aGk=\x07");
		osc(&mut screen, "\x1b]5522;type=wdata\x07");
		assert_eq!(screen.take_events().len(), 1);
	}

	#[test]
	fn kitty_remote_control_is_reported_but_not_executed() {
		let mut screen = Screen::new(10, 2);
		feed(&mut screen, b"\x1bP@kitty-cmd{\"cmd\":\"ls\"}\x1b\\");
		assert_eq!(screen.take_events(), vec![Event::RemoteControl(b"{\"cmd\":\"ls\"}".to_vec())]);
		// systemd's OSC 3008 is ignored, as in kitty.
		osc(&mut screen, "\x1b]3008;user=1\x07");
		assert!(screen.take_events().is_empty());
	}

	/// What Ctrl+C sends with the screen's keyboard flags.
	fn ctrl_c(screen: &Screen) -> Vec<u8> {
		use crate::{
			keys::{Key, KeyAction, KeyEvent, encode_key},
			mods::Mods,
		};
		let event = KeyEvent {
			key:             Key::Char('c'),
			mods:            Mods::CTRL,
			action:          KeyAction::Press,
			shifted_key:     None,
			base_layout_key: None,
			text:            "",
		};
		encode_key(&event, screen.key_flags(), false)
	}

	#[test]
	fn command_end_pops_keyboard_flags_the_command_left() {
		let mut screen = Screen::new(10, 2);
		osc(&mut screen, "\x1b]133;A\x07\x1b]133;B\x07\x1b]133;C\x07");
		// The program pushes and is killed before popping.
		feed(&mut screen, b"\x1b[>1u\x1b[>3u");
		assert_eq!(ctrl_c(&screen), b"\x1b[99;5u");
		osc(&mut screen, "\x1b]133;D;137\x07");
		assert_eq!(screen.key_flags(), 0);
		assert_eq!(ctrl_c(&screen), b"\x03");
	}

	#[test]
	fn command_end_leaves_the_shells_keyboard_flags() {
		// The shell pushes at its prompt and pops before the command.
		let mut screen = Screen::new(10, 2);
		feed(&mut screen, b"\x1b]133;A\x07\x1b[>1u\x1b]133;B\x07\x1b[<u\x1b]133;C\x07");
		osc(&mut screen, "\x1b]133;D;0\x07");
		assert_eq!(screen.key_flags(), 0);
		// Its next prompt pushes again; the end of the next command keeps that.
		feed(&mut screen, b"\x1b]133;A\x07\x1b[>1u\x1b]133;B\x07");
		assert_eq!(screen.key_flags(), 1);
		// It pops only after 133;C: nothing is pushed back at the end.
		feed(&mut screen, b"\x1b]133;C\x07\x1b[<u");
		osc(&mut screen, "\x1b]133;D;0\x07");
		assert_eq!(screen.key_flags(), 0);
		// A frame pushed at the prompt and kept over the command stays.
		feed(&mut screen, b"\x1b]133;A\x07\x1b[>1u\x1b]133;B\x07\x1b]133;C\x07\x1b[>3u");
		osc(&mut screen, "\x1b]133;D;0\x07");
		assert_eq!(screen.key_flags(), 1);
	}

	#[test]
	fn command_end_turns_off_paste_events_the_command_left() {
		let mut screen = Screen::new(10, 2);
		osc(&mut screen, "\x1b]133;A\x07\x1b]133;B\x07\x1b]133;C\x07");
		// An omp turns paste events on and is killed before turning them off.
		feed(&mut screen, b"\x1b[?5522h");
		assert!(screen.paste_events());
		osc(&mut screen, "\x1b]133;D;137\x07");
		assert!(!screen.paste_events(), "the shell would type the packets out");
		// A prompt that ends a command whose end went unreported does too.
		osc(&mut screen, "\x1b]133;A\x07\x1b]133;B\x07\x1b]133;C\x07");
		feed(&mut screen, b"\x1b[?5522h");
		osc(&mut screen, "\x1b]133;A\x07");
		assert!(!screen.paste_events());
		// Turned on at the prompt and kept over the command, they stay.
		feed(&mut screen, b"\x1b[?5522h\x1b]133;B\x07\x1b]133;C\x07");
		osc(&mut screen, "\x1b]133;D;0\x07");
		assert!(screen.paste_events());
	}

	#[test]
	fn keyboard_flags_stay_without_a_command_end() {
		let mut screen = Screen::new(10, 2);
		// No shell integration at all.
		feed(&mut screen, b"\x1b[>1u");
		assert_eq!(screen.key_flags(), 1);
		// A started command that never reports its end.
		feed(&mut screen, b"\x1b]133;C\x07\x1b[>3u\x1b[0m");
		assert_eq!(screen.key_flags(), 3);
		assert_eq!(ctrl_c(&screen), b"\x1b[99;5u");
	}
}
