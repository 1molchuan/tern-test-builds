//! The terminal core Kraken and Tern embed: the user's shell on a
//! pseudoterminal, parsed into a kitty-compatible screen model (grid,
//! scrollback, selection, graphics, colors, shell integration) plus key and
//! mouse encoding. UI-independent: the app renders the grid (see
//! `stencil-termview`) and feeds input.

// Modules are private and `pub(crate)` marks their crate-internal API; the
// nursery lint would rather see a bare `pub` there.
#![allow(clippy::redundant_pub_crate, reason = "pub(crate) marks crate-internal API")]

mod cell;
mod clipboard;
mod colors;
mod config;
mod dnd;
mod events;
mod graphics;
mod keys;
mod mods;
mod mouse;
mod notify;
mod parser;
mod pointer;
mod pty;
mod reflow;
mod screen;
mod shell;
mod terminfo;
mod transfer;
mod width;

pub use self::{
	cell::{Attrs, Color, Multicell, Prompt, Underline},
	clipboard::{
		ClipboardPolicy, ClipboardStatus, ClipboardTarget, PermissionAnswer, PermissionRequest,
		Protocol, ReadRequest,
	},
	colors::{Palette, PaletteGenerate, ResolvedColors, Rgb, Role, Theme, TransparentColor},
	config::{Config, StripTrailingSpaces, URL_PREFIXES},
	dnd::{
		DndAction, DragData, DragImage, DragNotify, DragRequest, DropOffer, DropOps, Errno, FsObject,
	},
	events::Event,
	graphics::{
		CellSize, Ctx, Graphics, ImageView, Outcome, ParseError, PlaceholderSpan, PlacementView,
		Scroll, placeholders_in_row,
	},
	keys::{Key, KeyAction, KeyEvent, Keypad, Media, ModifierKey, encode_key, encode_paste},
	mods::Mods,
	mouse::{MouseAction, MouseButton, MouseEvent},
	notify::{Notification, NotifyActions, NotifySupport, Occasion, ProgressState, Urgency},
	pointer::PointerShape,
	pty::{SYNC_TIMEOUT, ShellIntegration, SpawnOptions, TermError, Terminal},
	screen::{
		CommandOutput, CursorShape, ExtraCursor, MAX_MARK_GROUP, Marker, Run, Screen, SelectionMode,
	},
	terminfo::QueryInfo,
	transfer::{TransferAction, TransferDirection, TransferPath, TransferRequest},
};
