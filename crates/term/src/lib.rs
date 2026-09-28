//! Kraken's terminal core: the user's shell on a pseudoterminal, parsed into
//! an xterm-256color screen grid with scrollback and selection, plus key
//! encoding. UI-independent: the app renders the grid and feeds keys.

mod cell;
mod keys;
mod pty;
mod screen;

pub use self::{
	cell::{Attrs, Color, xterm_rgb},
	keys::{KeyCode, Mods, encode_key, encode_paste},
	pty::{TermError, Terminal},
	screen::{Run, SCROLLBACK, Screen},
};
