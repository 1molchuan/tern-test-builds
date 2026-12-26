//! Vim's modal editing of the prompt, over [`stencil_vim`].
//!
//! The engine works on a rope and says what to change; the composer keeps
//! the text, the undo history and the folded pastes. Insert mode is the
//! composer's ordinary editing. Enter sends in every mode but a `/` or `:`
//! line, and what the engine has no command for stays the chat's: Esc with
//! nothing pending, and ↑/↓ or `j`/`k` past the edge, which step through the
//! prompts sent before.

use stencil_textbuf::{Rope, Selections};
use stencil_vim::{HostAction, KeyStroke, VimContext, VimKey, VimMode, VimMods, VimState};
use tern_sdk::Key;

use crate::{composer::Composer, history::Dir};

/// The Vim side of one composer.
#[derive(Debug)]
pub struct Vim {
	state: VimState,
	/// The selection of a visual mode: its anchor byte and its head's.
	range: Option<(usize, usize)>,
}

impl Default for Vim {
	/// Ready to type, as the composer is without Vim.
	fn default() -> Self {
		let mut vim = Self { state: VimState::new(), range: None };
		vim.insert();
		vim
	}
}

/// `key` for the engine; `None` for ⌘ chords and keys Vim has no name for.
fn stroke(key: &Key) -> Option<KeyStroke> {
	if key.meta {
		return None;
	}
	let mods = VimMods { ctrl: key.ctrl, alt: key.alt, shift: key.shift };
	let key = match key.name.as_str() {
		"enter" => VimKey::Enter,
		"escape" => VimKey::Escape,
		"backspace" => VimKey::Backspace,
		"delete" => VimKey::Delete,
		"tab" if key.shift => VimKey::BackTab,
		"tab" => VimKey::Tab,
		"left" => VimKey::Left,
		"right" => VimKey::Right,
		"up" => VimKey::Up,
		"down" => VimKey::Down,
		"home" => VimKey::Home,
		"end" => VimKey::End,
		"pageup" => VimKey::PageUp,
		"pagedown" => VimKey::PageDown,
		"space" => VimKey::Char(' '),
		"paste" => return None,
		name => {
			let typed = key.text.as_deref().filter(|_| !key.ctrl && !key.alt);
			let mut chars = typed.unwrap_or(name).chars();
			let c = chars.next().filter(|_| chars.next().is_none())?;
			VimKey::Char(c)
		},
	};
	Some(KeyStroke { key, mods })
}

impl Vim {
	/// Goes to insert mode, whatever was under way.
	pub fn insert(&mut self) {
		self.state.reset_to_normal();
		self.range = None;
		self.state.handle_key(
			KeyStroke::char('i'),
			&Rope::new(),
			&Selections::caret(0),
			&VimContext::default(),
		);
	}

	/// The mode as its chip shows it; a `/` or `:` line shows as typed.
	pub fn label(&self) -> String {
		match self.state.status().cmdline {
			Some((prompt, line)) => format!("{}{line}", prompt.prefix()),
			None => self.state.mode().badge().to_owned(),
		}
	}

	/// Where a visual selection starts, in bytes.
	pub fn anchor(&self) -> Option<usize> {
		self.range.map(|(anchor, _)| anchor)
	}

	/// Handles `key`; see [`Composer::vim_key`].
	#[expect(clippy::option_option, reason = "outer: Vim took the key; inner: what it yanked")]
	pub fn key(&mut self, key: &Key, draft: &mut Composer) -> Option<Option<String>> {
		let stroke = stroke(key)?;
		let mode = self.state.mode();
		if matches!(mode, VimMode::Insert | VimMode::Replace) && !stroke.is_cancel() {
			// What is typed is remembered for `.` and macros.
			match stroke.key {
				VimKey::Backspace | VimKey::Tab => self.state.record_insert_special(stroke.key),
				_ => {
					if let Some(text) = key.typed() {
						self.state.record_insert_text(text);
					}
				},
			}
			return None;
		}
		let command = matches!(mode, VimMode::CommandLine(_));
		if stroke.key == VimKey::Enter && !command || self.state.swallows(stroke) {
			return None;
		}
		let idle = mode == VimMode::Normal && self.state.status().pending.is_empty();
		if idle {
			// Nothing to leave: Esc is the chat's, and so are the keys of an
			// empty draft that ask it for help or to quit.
			if stroke.is_cancel()
				|| draft.text.is_empty() && (stroke.plain_char() == Some('?') || key.is("ctrl+d"))
			{
				return None;
			}
			let dir = match (stroke.key, stroke.mods.ctrl) {
				(VimKey::Up, _) | (VimKey::Char('k'), false) => Some(Dir::Up),
				(VimKey::Down, _) | (VimKey::Char('j'), false) => Some(Dir::Down),
				_ => None,
			};
			if let Some(dir) = dir
				&& draft.on_edge(dir)
			{
				draft.browse_history(dir);
				return Some(None);
			}
		}
		let rope = Rope::from(draft.text.as_str());
		let sels = match self.range {
			Some((anchor, head)) if head <= rope.len() && anchor <= rope.len() => {
				Selections::single(stencil_textbuf::Selection::new(anchor, head))
			},
			_ => Selections::caret(draft.at()),
		};
		let out = self
			.state
			.handle_key(stroke, &rope, &sels, &VimContext::default());
		if !out.handled {
			return None;
		}
		let typing = matches!(self.state.mode(), VimMode::Insert | VimMode::Replace);
		let head = out.sels.as_ref().map(|s| s.primary().head);
		if let Some(changes) = out.changes {
			let mut text = draft.text.clone();
			changes.apply_to_string(&mut text);
			let at = head.unwrap_or_else(|| changes.map(draft.at(), stencil_textbuf::Bias::After));
			draft.rewrite(&text, at.min(text.len()), typing);
			self.state.on_changes(&changes);
		} else if let Some(head) = head {
			draft.move_to(head);
		}
		match out.action {
			Some(HostAction::Undo(n)) => (0..n).for_each(|_| draft.undo()),
			Some(HostAction::Redo(n)) => (0..n).for_each(|_| draft.redo()),
			_ => {},
		}
		self.range = out
			.sels
			.filter(|_| self.state.mode().is_visual())
			.map(|s| (s.primary().anchor, s.primary().head));
		draft.touch();
		Some(out.clipboard)
	}
}
