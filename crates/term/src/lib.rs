//! The terminal core Tern embeds: the user's shell on a
//! pseudoterminal, parsed into a kitty-compatible screen model (grid,
//! scrollback, selection, graphics, colors, shell integration) plus key and
//! mouse encoding. UI-independent: the app renders the grid (see
//! `stencil-termview`) and feeds input.
//!
//! Profiling uses chunk-level `pty_read` → `pty_parse` → `vt` spans;
//! scrollback packing and reflow have separate batch spans. Parser states,
//! individual cells and terminal contents are never traced.

// Modules are private and `pub(crate)` marks their crate-internal API; the
// nursery lint would rather see a bare `pub` there.
#![allow(clippy::redundant_pub_crate, reason = "pub(crate) marks crate-internal API")]

#[cfg(feature = "bench")]
pub mod bench;
pub mod bridge;
mod cell;
mod clipboard;
mod colors;
pub mod command;
pub mod completion;
mod config;
mod dnd;
mod events;
mod graphics;
mod i18n;
mod keys;
mod kitten;
mod lens;
mod mods;
mod mouse;
mod notify;
mod parser;
mod pb;
mod pointer;
mod prompt;
mod pty;
mod reflow;
pub mod resume;
mod screen;
#[cfg(native)]
mod shell;
#[cfg(unix)]
mod shm;
pub mod status;
pub mod surface;
mod terminfo;
mod transfer;
mod width;

#[cfg(unix)]
pub use self::pty::ssh_command;
#[cfg(native)]
pub use self::pty::{PATH_PREPEND_ENV, ShellIntegration, SpawnOptions, TermError, terminfo_dir};
pub use self::{
	bridge::{BridgeAccept, BridgeMessage, BridgeReady},
	cell::{Attrs, Color, CommandMark, Multicell, Pen, Prompt, Underline},
	clipboard::{
		ClipboardPolicy, ClipboardStatus, ClipboardTarget, PermissionAnswer, PermissionRequest,
		Protocol, ReadRequest,
	},
	colors::{Palette, PaletteGenerate, ResolvedColors, Role, Theme, TransparentColor},
	command::{ResolveOptions, ResolvedCommand, ShellDefs, ShellDialect},
	config::{Config, SURFACE_BUDGET, StripTrailingSpaces, URL_PREFIXES},
	dnd::{
		DndAction, DragData, DragImage, DragNotify, DragRequest, DropOffer, DropOps, Errno, FsObject,
	},
	events::Event,
	graphics::{
		CellSize, Ctx, Graphics, ImageView, Outcome, PLACEHOLDER_CHAR, ParseError, PlaceholderSpan,
		PlacementView, RelayedImage, Scroll, Upload, UploadState, diacritic_number,
		placeholders_in_row,
	},
	keys::{
		Key, KeyAction, KeyEvent, Keypad, Media, ModifierKey, encode_key, encode_other_key,
		encode_paste,
	},
	lens::{Invocation, LENS_CAP, LENS_TICK, Lens, Lenses, OutputLine, output_lines},
	mods::Mods,
	mouse::{MouseAction, MouseButton, MouseEvent},
	notify::{
		FilterError, Notification, NotificationFilter, NotifyActions, NotifySupport, Occasion,
		ProgressState, Urgency,
	},
	pointer::PointerShape,
	prompt::{PromptBar, PromptPart},
	pty::{Inbox, Link, SYNC_TIMEOUT, ScreenSummary, Sight, SurfaceClock, Tee, Terminal},
	screen::{
		Capture, CaptureFormat, CellUrl, CommandOutput, Corrupt, CursorShape, ExtraCursor,
		HistoryParts, MAX_MARK_GROUP, Marker, MarkerClick, Run, Screen, SearchSnapshot,
		SelectionMode, Shown, join_history, split_history,
	},
	surface::{
		Blob, Document, Kind, NamedMedia, Node, ProgramFeatures, ProgramSheet, RelayedBlob, Reveal,
		RevealAt, ScrollBy, ScrollRequest, StandIn, Surface, SurfaceBlind, SurfaceEnv, SurfaceFont,
		SurfaceId, SurfaceMode, SurfaceState, Surfaces, TermProgram,
		blob_cache::prune as prune_blob_cache, wire::tsp_chunks,
	},
	terminfo::QueryInfo,
	transfer::{TransferAction, TransferDirection, TransferPath, TransferRequest},
};
