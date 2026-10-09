//! The [`View`]: one surface document diffed into retained DOM.
//!
//! # Sync
//!
//! Every document node has a `version` (its own props, text or child list
//! changed) and a `subtree` stamp (anything at or below it changed). The view
//! keeps a [`Mounted`] record per node it drew with the stamps it drew, and
//! [`View::sync`] walks down from the three regions only into subtrees whose
//! stamp moved:
//!
//! - a new node gets its element (`.sf.sf-<kind>`, `data-id`, `data-role`) and
//!   its kind builds its insides ([`kinds::render`] with `first`);
//! - a node whose version moved gets its common props re-applied and its kind
//!   patches what changed (`props`);
//! - container kinds get their children reconciled into their slot (new ones
//!   mounted, gone ones dropped, moved ones re-inserted), and kinds that own
//!   their children (`list`, `status`) place them themselves through
//!   [`Cx::child`]. A node moved to another parent keeps its element, so its
//!   state and running motion, wherever the walk meets the two parents
//!   ([`release`]).
//! - a dropped node is removed with its element, except a dock node whose CSS
//!   declares an exit: its element stays as a [`Ghost`], out of the view's
//!   bookkeeping, until the exit is over; the line it held may glide its height
//!   shut, and a new dock child open ([`glide_in`]).
//!
//! The walk only writes: it reads the layout as last flushed and never
//! forces another. Once the host laid the frame out, [`View::fit`] runs the
//! **fit** pass for the nodes whose look depends on measured size:
//! truncation, priority dropping, preview clamps, mini terminal widths, and
//! windows of virtualized content (which also re-run when the host's
//! viewport over `main` moves, or, for a sheet windowing its own scroller,
//! when its box changes size). Fits run deepest node first, so a card
//! clamps the body its children already fit; the texts at one depth share a
//! single layout (all shown whole, measured, then cut), so a resize lays out
//! once per depth rather than once per sibling. Output windows and carets
//! settle after the depth's geometry writes share a layout. A fit pass with
//! nothing due reads the layout and writes nothing.
//!
//! `main` itself is virtualized once it holds many blocks, or blocks whose
//! extents add up to many lines, and the host gives a viewport: only blocks
//! near the viewport are mounted, the rest are two spacers sized from their
//! extents. Every window (`main`, a nested column, Markdown chunks, wrapped
//! code lines) keeps its items' extents in a [`stencil_ui::Extents`] by
//! item: each fit pass records what is mounted as laid out ([`measure_main`],
//! [`kinds::measure`]), whatever else is due, and a laid-out extent stands
//! until laid out again, through content changes, reflows and unmounts
//! ([`Retained`]); only an item never laid out stands in by an estimate
//! from its content. A frame streaming into one block restamps only the
//! blocks stamped since the last sync. The extents are the
//! host's ruler too ([`View::ruler`]): it holds its viewport's top as a
//! block and how far into it ([`stencil_termview::Spot`]), and so does a
//! sync or fit taking the viewport, so blocks it measures shorter or taller
//! than estimated move the viewport with what it shows rather than shift
//! what it shows, and the window picked after them stays on it. The window
//! moves only when the viewport and its overscan leave the blocks mounted
//! (a scroll past them, a new block at a followed tail, blocks settling
//! shorter), and keeps what is still near, so a viewport following a
//! growing tail or heights settling never unmount a block.
//!
//! A sync whose document version and host inputs are as the last one left
//! them, with nothing local waiting, does nothing.
//!
//! # Events
//!
//! Handlers need nothing from the host but [`HasUi`]: they share the view's
//! state through an `Rc`, record local view changes (a card collapsing, a
//! checkbox flipping) and queue [`Output`]s. Actions that need the document
//! (copy, open, select, a flip's `change` with its form's values) are
//! resolved on the next [`View::sync`].
//!
//! # Program stylesheets
//!
//! Each view has its own scope token (`sf<N>`), set as `data-scope`
//! ([`stencil_ui::SCOPE_ATTR`]) on its regions at mount. The surface's
//! stylesheets (TSP `s`) are installed as `tsp:<token>:<name>` confined to
//! the regions' content whenever [`Surface::sheets_version`] moves, a parse
//! error reported once per sheet version as an `error` event, and removed by
//! [`View::unmount`].

use std::{
	any::Any,
	borrow::Cow,
	cell::{Ref, RefCell},
	fmt::Write as _,
	hash::{Hash, Hasher},
	rc::Rc,
	sync::{
		Arc,
		atomic::{AtomicU64, Ordering},
	},
};

use rustc_hash::{FxHashMap, FxHashSet, FxHasher};
use serde_json::{Value, json};
use stencil_icons::Icon;
use stencil_kit::motion::{Frame, frames, timing};
use stencil_term::{
	Document, Kind, Node, ProgramFeatures, RevealAt, ScrollBy, Surface, SurfaceMode, Surfaces,
};
use stencil_termview::{BarEnd, Child, Mark, Ruler, Spot};
use stencil_ui::{
	EditCommand, Event, EventKind, Extents, HasUi, InlineStyle, Modifiers, NodeId, NodeKind,
	PointerButton, SCOPE_ATTR, ScrollBehavior, ScrollBlock, Tag, Ui,
	anim::{AnimId, Fill},
	color::Rgb8,
	css::{Keyword, Length, Property, TimingFunction},
	gfx,
	input::Preedit,
	paint::client_rect,
};

use crate::{
	clock::{Rate, Timer},
	find::{self, Hit},
	fold,
	kinds::{
		self, Children, chips,
		editing::{Motion, Op as EditOp},
		editor::{Edited, Misspelling},
		run::{Ran, RunId, Shell},
	},
	palette,
	props::{Extent, Props},
	text, thoughts,
};

/// The terminal font size (px) the surface sheets are drawn for.
///
/// Tern's default, which its own pane sheets are drawn for too
/// (`--tn-zoom`), so a surface and a block beside it show the same px at the
/// same size. Each region is zoomed by `font / DESIGN_FONT` ([`Env::zoom`]),
/// so every length the sheets set follows the terminal's font size.
pub const DESIGN_FONT: f32 = 13.0;
/// Blocks in `main` before it virtualizes (with a viewport).
const VIRTUAL_MIN: usize = 64;
/// Lines of measured or estimated block extents past which `main`
/// virtualizes (with a viewport) however few blocks it holds.
const VIRTUAL_LINES: f32 = 400.0;
/// Least height assumed for a `main` block never measured, in lines.
const ESTIMATE_LINES: f32 = 3.0;
/// Times one sync picks `main`'s window again after measuring it; what is
/// still moving after that waits for the next frame.
const WINDOW_ROUNDS: usize = 4;
/// Fewest columns a content estimate wraps text at.
const ESTIMATE_COLS: usize = 20;
/// Most characters of a prompt's text a scroll mark's label keeps.
const LABEL_CHARS: usize = 140;

/// Numbers the views' scope tokens ([`State::scope`]), process-wide.
static SCOPES: AtomicU64 = AtomicU64::new(0);

/// The host elements the regions mount into (see the crate docs).
#[derive(Clone, Copy, Debug)]
pub struct Hosts {
	/// Where `main` flows (the host's block in the pane; host sets the width).
	pub main:  NodeId,
	/// Pinned at the pane's bottom while the surface is live.
	pub dock:  NodeId,
	/// Covers the pane; overlays float in it.
	pub layer: NodeId,
}

/// Content requested by a host, including a bounded window before first layout.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Viewport {
	/// Render the complete document, for standalone full-content captures.
	#[default]
	All,
	/// Keep only estimated extents while this transcript block is offscreen.
	Hidden,
	/// A measured interval in pixels from `main`'s top.
	Range {
		/// First visible pixel.
		top:    f32,
		/// End of the visible interval.
		bottom: f32,
	},
	/// Bootstrap the followed tail before the block has a layout box.
	Tail {
		/// Available height in window pixels.
		height: f32,
	},
}

/// Where the program works, as the host names it ([`Env::place`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Place<'a> {
	/// What the chip reads (`stencil`, `~/notes`), its leading directories
	/// giving way before its last one. Empty: no chip (the host shows it
	/// elsewhere, or doesn't know).
	pub label: &'a str,
	/// The whole path: the chip's tooltip.
	pub path:  &'a str,
	/// The chip's icon: a folder, or the host's mark for the kind of
	/// directory (Tern: a scratch directory's trash, a worktree's tree).
	pub icon:  Icon,
}

/// A [`Place`] as drawn, for the next one to compare with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Placed {
	label: String,
	path:  String,
	icon:  Icon,
}

impl Placed {
	/// Whether this is `place`.
	fn holds(&self, place: Place<'_>) -> bool {
		self.label == place.label && self.path == place.path && self.icon == place.icon
	}

	/// Becomes `place`, reusing the strings' buffers.
	fn set(&mut self, place: Place<'_>) {
		place.label.clone_into(&mut self.label);
		place.path.clone_into(&mut self.path);
		self.icon = place.icon;
	}
}

/// Host state for one [`View::sync`] or [`View::fit`].
#[derive(Clone, Copy)]
pub struct Env<'a> {
	/// The screen's surfaces: blobs and the clock.
	pub surfaces:          &'a Surfaces,
	/// Dark theme.
	pub dark:              bool,
	/// Reduce Motion (Tern's setting or the system's): static spinners and
	/// no shimmer; timers still tick.
	pub reduce_motion:     bool,
	/// "Use program colors" (on by default): the surface's program palette
	/// colors its text, tones and tints ([`crate::palette`]).
	pub program_colors:    bool,
	/// The terminal's font size (px).
	pub font:              f32,
	/// The terminal's cell (w, h) in px.
	pub cell:              (f32, f32),
	/// Document time (ms, `ui.now`).
	pub now:               f64,
	/// The visible part of `main`; unknown first-layout bounds stay finite.
	pub viewport:          Viewport,
	/// Whether the pane is shown (motion pauses when not).
	pub visible:           bool,
	/// Tern's "Markdown headings" setting: `md` headings scale with their
	/// level; off (the default), they stay body size and are annotated
	/// (`.sf-h-annotated` on the regions: a dim `#` marker, bold heading
	/// color), as omp's terminal render does.
	pub sized_headings:    bool,
	/// Tern's "Edits" setting for `diff` nodes whose `mode` is absent or
	/// `auto`: side by side when the block is wide enough; off (the
	/// default), inline (unified). A program's explicit `mode` wins.
	pub split_diffs:       bool,
	/// Tern's "Fold tool calls" setting: runs of tool calls and thoughts in
	/// `main` fold under one "Worked · …" head ([`crate::fold`]), in every
	/// chat style; off (the default), every block shows.
	pub fold_work:         bool,
	/// Tern's "Chat style": how a transcript reads (the regions' `sf-chat-*`
	/// class; `omp-chat-*.css` draw each). Command blocks take none.
	pub chat:              Chat,
	/// The host pane is the one being typed in (its tab's focus). Unfocused
	/// (`.sf-unfocused` on the regions), the dock's composer folds to one
	/// row — the caption, a preview of any unsent draft, and the usage —
	/// giving its room to the transcript.
	pub focused:           bool,
	/// What the host calls the program (omp's session name, else its
	/// command): the folded composer's caption ([`fold`]'s sibling deco,
	/// `.sf-caption`). Empty: none.
	pub caption:           &'a str,
	/// Where the program works, as the host names it: a chip in the dock's
	/// composer bar ([`sync_place`], `.sf-place`).
	pub place:             Place<'a>,
	/// Tern's "Native composer editing" setting: editors keep a native
	/// selection ([`crate::kinds::editing`], [`View::edit`]) and a click
	/// places their caret, for a program that applies `edit` events
	/// ([`Surfaces::features`]), and undo goes to one that applies `undo`
	/// events; off, or for any other program, every key and click is the
	/// program's.
	pub native_editing:    bool,
	/// Tern's "Composer" setting: omp's composer draws its Markdown as it
	/// will read (emphasis, code, links, headings, lists, quotes styled; the
	/// syntax hidden until the caret reaches it, [`crate::kinds::editor`]);
	/// off, the text as typed.
	pub markdown_composer: bool,
	/// Tern's "Open links with" setting: a plain click on a link (a
	/// markdown `a[href]`, an `href` span) opens it ([`State::link_click`]);
	/// off, only ⌘-click.
	pub plain_links:       bool,
	/// The host runs shell code where the program works: the `sh`, `bash`
	/// and `zsh` fences of `main`'s markdown offer Run ([`kinds::run`],
	/// [`Output::Run`]). Off for a program on another machine.
	pub run_code:          bool,
	/// Tern's "Native command output" setting: a `block` shows its lens's
	/// native view; off, its raw output. A block the user switched with its
	/// Native/Raw control keeps that choice ([`kinds::block`]).
	pub native_output:     bool,
}

impl Env<'_> {
	/// The regions' CSS `zoom`: the terminal's font size over
	/// [`DESIGN_FONT`].
	pub fn zoom(&self) -> f32 {
		self.font.max(1.0) / DESIGN_FONT
	}
}

/// How a chat transcript (omp's `main`, composer and status) is drawn. One
/// document, three skins: each sets its region class and its own sheet
/// restyles the same DOM.
#[derive(
	Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum Chat {
	/// A conversation to read: Geist prose on a centered measure, tool calls
	/// as quiet rows with source cards, a rounded two-row composer and a
	/// footer of facts (`omp-chat-reader.css`).
	#[default]
	Reader,
	/// An activity timeline: every block a node on one rail, results as a
	/// tight table, the composer docked flush with the status line as its
	/// toolbar (`omp-chat-spine.css`).
	Spine,
	/// omp's terminal look: one mono face, a glyph gutter, tree rules,
	/// a prompt line and a flat segmented status bar
	/// (`omp-chat-console.css`).
	Console,
}

impl Chat {
	/// Every style, in the picker's order.
	pub const ALL: [Self; 3] = [Self::Reader, Self::Spine, Self::Console];

	/// The name users see.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Reader => "Reader",
			Self::Spine => "Spine",
			Self::Console => "Console",
		}
	}

	/// The band the transcript fades out across above the composer (px):
	/// it runs on under the dock, behind the rows floating over the
	/// composer (HUD, queue, working row), down to the composer's column
	/// ([`View::floor`]), instead of ending at a hard edge above the dock.
	/// This style's sheet keeps that band clear at the dock's top (its
	/// `.sf-dock` padding) for a dock with nothing over the composer.
	/// `None`: the transcript ends at the dock (Console's flush prompt
	/// line).
	pub const fn underlap(self) -> Option<f32> {
		match self {
			Self::Reader => Some(24.0),
			Self::Spine => Some(20.0),
			Self::Console => None,
		}
	}

	/// Where the pane's scrollbar ends under this style's dock: beside the
	/// Reader's composer card, which floats clear of the pane's right edge,
	/// it runs on to the pane's bottom; the flush docks end it at their top.
	pub const fn bar_end(self) -> BarEnd {
		match self {
			Self::Reader => BarEnd::Pane,
			Self::Spine | Self::Console => BarEnd::Dock,
		}
	}

	/// The class the regions carry.
	const fn class(self) -> &'static str {
		match self {
			Self::Reader => "sf-chat-reader",
			Self::Spine => "sf-chat-spine",
			Self::Console => "sf-chat-console",
		}
	}
}

/// What the view hands the host ([`View::take`]).
#[derive(Clone, Debug, PartialEq)]
pub enum Output {
	/// A TSP event for the program (`Screen::surface_event`), `sf` set.
	Event(Value),
	/// Put `text` on the clipboard (the `copy` action).
	Copy {
		/// What to copy.
		text: String,
		/// The node it came from, for the host to show the copy on
		/// ([`View::rect`]); `None` when the control that copied says so
		/// itself (a code block's Copy button reads "Copied").
		node: Option<String>,
	},
	/// Open this URL or path (the `open` action, ⌘-click). `mods` are the keys
	/// the click held, for hosts that open elsewhere by them (Tern: a
	/// `file://` URL in a file block, ⌥ beside).
	Open {
		/// The URL or path.
		target: String,
		/// The modifiers held (none for a menu's `open`).
		mods:   Modifiers,
	},
	/// Show a context menu at viewport (`x`, `y`); answer with
	/// [`View::menu_chosen`].
	Menu {
		/// The node the menu is for.
		node:  String,
		/// Viewport x (CSS px).
		x:     f32,
		/// Viewport y (CSS px).
		y:     f32,
		/// The node's `menu` actions, then Copy.
		items: Vec<MenuItem>,
	},
	/// Scroll the pane so node `id` shows ([`View::rect`]).
	Reveal {
		/// The node.
		id: String,
		/// Where it should land.
		at: RevealAt,
	},
	/// Show an image large (the `zoom` action, a click on an `image`): `images`
	/// are it and the images beside it (an attachment row), in order, the
	/// host stepping through them from `at`.
	Zoom {
		/// The images; each blob is in the screen's store.
		images: Vec<Zoomed>,
		/// The one clicked.
		at:     usize,
	},
	/// Show this mermaid diagram large, to pan and zoom (its figure's
	/// Open, or a click on its drawing).
	Diagram(String),
	/// Show this SVG figure large, to pan and zoom (a click on its drawing):
	/// a standalone SVG drawn as the figure shows
	/// ([`stencil_kit::figure::to_svg`]).
	Figure(String),
	/// Run `code` with `shell` where the program works (a shell code
	/// block's Run, [`Env::run_code`]) and report what becomes of it under
	/// `id` ([`View::ran`]).
	Run {
		/// The run.
		id:    RunId,
		/// What runs it (`<program> -c <code>`).
		shell: Shell,
		/// The code block's code.
		code:  String,
	},
	/// Interrupt run `id` (its Stop): what it started gets SIGINT, and is
	/// killed if it does not end soon.
	Stop(RunId),
	/// Run `id`'s code block left the document while it runs: end it; the
	/// view takes no more reports of it.
	Forget(RunId),
}

/// One image of an [`Output::Zoom`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Zoomed {
	/// Its blob id ([`stencil_term::Surfaces::blob`]).
	pub blob: String,
	/// What it is called (`alt`, else `title`; may be empty).
	pub name: String,
	/// Its file or page (`href`, else `path`), which the host may offer to open.
	pub href: Option<String>,
}

/// One context-menu entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuItem {
	/// The action id ([`View::menu_chosen`] takes it back).
	pub act:   String,
	/// Its label.
	pub label: String,
}

/// A rendered markdown block under a point ([`View::markdown_at`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownAt {
	/// The block's markdown as written.
	pub markdown: String,
	/// The mermaid source of the diagram under the point, when it is over
	/// one.
	pub diagram:  Option<String>,
	/// The SVG figure under the point, when it is over one: its source and
	/// the palette it draws with.
	pub figure:   Option<(String, stencil_kit::figure::Palette)>,
	/// The table under the point, when it is over one.
	pub table:    Option<CopiedTable>,
	/// The TeX source of the formula under the point (no delimiters), when
	/// it is over one.
	pub tex:      Option<String>,
}

/// A rendered markdown table's clipboard flavors ([`MarkdownAt::table`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopiedTable {
	/// Tab-separated values: a line per row, the header first
	/// ([`stencil_markdown::tsv::table`]).
	pub text: String,
	/// The table as semantic HTML ([`stencil_markdown::html`]).
	pub html: String,
}

/// One rendered surface (see the module docs).
pub struct View {
	/// State shared with the DOM handlers.
	st: Rc<RefCell<State>>,
}

/// When a kind's fit runs besides after its own render.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FitWhen {
	/// When the region's width changed.
	pub resize:   bool,
	/// When the visible interval changed, including nested scrolling.
	pub scroll:   bool,
	/// On every fit pass (overlays following anchors).
	pub always:   bool,
	/// When the node's own box changed size since the last fit pass (a sheet
	/// filling the pane that windows rows by its scroller's height: a pane
	/// growing taller keeps every region's width).
	pub box_size: bool,
}

/// What a render call is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pass {
	/// The node was just mounted: build everything.
	pub first: bool,
	/// The node's own props or text changed (always true with `first`).
	pub props: bool,
}

/// A node's local-state identity: its sibling-scoped key, or its id.
#[derive(Clone, Default)]
pub struct LocalKey<'a> {
	/// The parent of a keyed node; `None` for an unkeyed node.
	parent: Option<Cow<'a, str>>,
	/// The `key` prop, or the node id when unkeyed.
	value:  Cow<'a, str>,
}

impl LocalKey<'_> {
	/// Retains this identity for a DOM handler or a local-state write.
	pub fn into_owned(self) -> LocalKey<'static> {
		LocalKey {
			parent: self.parent.map(|parent| Cow::Owned(parent.into_owned())),
			value:  Cow::Owned(self.value.into_owned()),
		}
	}
}

/// Derives local-state identity without allocating for state lookups.
pub fn local_key(node: &Node) -> LocalKey<'_> {
	match Props(node.props()).str("key") {
		Some(key) => LocalKey {
			parent: Some(Cow::Borrowed(node.parent().unwrap_or_default())),
			value:  Cow::Borrowed(key),
		},
		None => LocalKey { parent: None, value: Cow::Borrowed(node.id()) },
	}
}

/// Boolean view state, with keyed siblings separate from unkeyed node ids.
#[derive(Default)]
pub struct LocalState {
	/// State of keyed nodes, grouped by parent id.
	keyed: FxHashMap<String, FxHashMap<String, bool>>,
	/// State of nodes without a `key`.
	ids:   FxHashMap<String, bool>,
}

impl LocalState {
	/// Reads a local choice without allocating an owned identity.
	pub fn get(&self, key: &LocalKey<'_>) -> Option<&bool> {
		match &key.parent {
			Some(parent) => self.keyed.get(parent.as_ref())?.get(key.value.as_ref()),
			None => self.ids.get(key.value.as_ref()),
		}
	}

	/// Remembers a local choice.
	pub fn insert(&mut self, key: LocalKey<'static>, value: bool) {
		match key.parent {
			Some(parent) => self.keyed.entry(parent.into_owned()).or_default(),
			None => &mut self.ids,
		}
		.insert(key.value.into_owned(), value);
	}

	/// Lets a changed program prop take ownership again.
	pub fn remove(&mut self, key: &LocalKey<'_>) {
		let states = match &key.parent {
			Some(parent) => self.keyed.get_mut(parent.as_ref()),
			None => Some(&mut self.ids),
		};
		if let Some(states) = states {
			states.remove(key.value.as_ref());
		}
	}
}

/// The view's record of one drawn node.
pub struct Mounted {
	/// Its kind when drawn.
	pub kind:     Kind,
	/// Its element's tag ([`kinds::tag`]): another one remounts the node.
	pub tag:      Tag,
	/// How it draws its children ([`kinds::children`]): another way remounts
	/// the node.
	pub children: Children,
	/// The node's element.
	pub el:       NodeId,
	/// Where container kinds put their children (default: `el`).
	pub slot:     Option<NodeId>,
	/// The `version` drawn.
	pub version:  u64,
	/// The `subtree` stamp drawn.
	pub subtree:  u64,
	/// Children drawn, in order.
	pub kids:     Vec<String>,
	/// When the kind's fit runs (see [`FitWhen`]); `None`: never.
	pub fit:      Option<FitWhen>,
	/// Editors: the caret element (IME placement, `{caret}` anchors).
	pub caret:    Option<NodeId>,
	/// Its element's box size when a fit pass last took it
	/// ([`FitWhen::box_size`]).
	size:         [f32; 2],
	/// The visible interval last read by a scroll-dependent fitter.
	sight:        Option<(f32, f32)>,
	/// Whether the pointer handlers of `actions` are attached.
	handlers:     bool,
	/// The [`State::pass`] that last drew it.
	drawn:        u64,
	/// Kind-specific state.
	pub state:    Option<Box<dyn Any>>,
}

impl Mounted {
	/// The kind state as `T`, created by `Default` when absent (or of another
	/// type).
	pub fn state<T: Default + 'static>(&mut self) -> &mut T {
		if !self.state.as_ref().is_some_and(|s| s.is::<T>()) {
			self.state = Some(Box::new(T::default()));
		}
		self
			.state
			.as_mut()
			.and_then(|s| s.downcast_mut::<T>())
			.expect("state of type T")
	}

	/// The kind state as `T`, if present.
	pub fn get<T: 'static>(&self) -> Option<&T> {
		self.state.as_ref()?.downcast_ref::<T>()
	}
}

/// A pointer action waiting for the document (resolved in the next sync).
struct Act {
	/// The node.
	id:   String,
	/// What it does.
	what: Do,
	/// The modifiers held.
	mods: Modifiers,
}

/// What an [`Act`] does.
enum Do {
	/// Runs this action (`copy`, `open`, `select`, `activate` or custom).
	Action(String),
	/// Reports a control the user flipped ([`kinds::el::changed`]).
	Flip,
}

/// A node's `actions` prop.
#[derive(Clone, Debug, Default)]
struct Actions {
	/// Primary click.
	click:    Option<String>,
	/// Double click.
	dblclick: Option<String>,
	/// Context-menu entries.
	menu:     Vec<String>,
}

/// The folded composer's caption as drawn ([`sync_caption`]).
struct Caption {
	/// `div.sf-caption`.
	el:    NodeId,
	/// The name it shows ([`Env::caption`]).
	name:  String,
	/// The draft preview it shows ([`draft`]).
	draft: String,
}

/// Everything the view keeps between syncs, shared with its handlers.
pub struct State {
	/// The surface's wire id (`sf` of events).
	pub sf:              String,
	/// The `o` role the regions carry as `data-surface`.
	role:                Option<String>,
	/// The program's `hello` name (`omp`, `hermes`) the regions carry as
	/// `data-app`, so chat sheets can brand an agent's transcript.
	app:                 Option<String>,
	/// `.sf-main`, `.sf-dock`, `.sf-layer`.
	pub regions:         [NodeId; 3],
	/// The folded composer's caption deco, while it is drawn.
	caption:             Option<Caption>,
	/// The program's mark leading the composer bar ([`sync_brand`]), while
	/// drawn, and the app it was drawn for.
	brand:               Option<(NodeId, String)>,
	/// The directory chip in the composer bar ([`sync_place`]), while
	/// drawn, and the place it shows.
	place:               Option<(NodeId, Placed)>,
	/// What gave way in the composer bar at its last fit ([`crate::bar`]).
	pub(crate) bar:      crate::bar::Bar,
	/// The composer is folded ([`Env::focused`] was false last sync).
	folded:              bool,
	/// The composer's text rows' heights when last measured open (px), to
	/// unfold back to.
	fold_h:              FxHashMap<NodeId, f32>,
	/// Height motions, canceled when focus changes again before they land.
	fold_anims:          FxHashMap<NodeId, AnimId>,
	/// New unfocused rows measured at the frame's first layout, then folded.
	fold_due:            Vec<NodeId>,
	/// When the unfold under way lands (document ms): its caps come off at
	/// the first sync or timer after it.
	unfold_end:          Option<f64>,
	/// Drawn nodes by id.
	pub nodes:           FxHashMap<String, Mounted>,
	/// Drawn nodes whose parent let go of them while the document still
	/// holds them elsewhere ([`release`]): kept, element and all, for the
	/// parent they moved to; dropped when the sync ends undrawn.
	orphans:             FxHashMap<String, Mounted>,
	/// Elements still showing after what they drew left ([`Ghost`]).
	ghosts:              Vec<Ghost>,
	/// While [`drop_node`] lets go of a ghost's subtree: the ghost's
	/// element, which its descendants' elements leave with.
	ghosting:            Option<NodeId>,
	/// New dock children to reveal once laid out ([`glide_in`]).
	arrivals:            Vec<NodeId>,
	/// A glide of `main` waiting for the host to move it ([`Flip`]).
	flip:                Option<Flip>,
	/// The glide of `main` under way ([`settle_flip`]).
	flip_anim:           Option<AnimId>,
	/// Counts the syncs that walked the document ([`Mounted::drawn`]).
	pass:                u64,
	/// Shared raster uploads, retained briefly while blocks are virtualized.
	pub(crate) images:   kinds::media::ImageCache,
	/// [`Surfaces::blob_version`] the images were drawn with: a blob that
	/// came since may be one a drawn image waits for
	/// ([`kinds::media::arrived`]).
	blob_version:        u64,
	/// What windowed nodes a window unmounted measured of their items, by
	/// node id: a remount starts from it, not from estimates. Pruned of
	/// nodes gone from the document.
	pub(crate) retained: FxHashMap<String, Retained>,
	/// The document version `retained` was last pruned at.
	retained_at:         u64,
	/// The runs of `md` nodes' shell code blocks, whether drawn or not.
	pub(crate) runs:     kinds::run::Runs,
	/// The toasts shown, by node id, whether a window has their node
	/// mounted or not: what each showed (a remount shows it again only when
	/// it changed meanwhile) and its notice still up, kept over the dock
	/// ([`kinds::chrome::lift`]) and taken down with its node
	/// ([`kinds::chrome::prune`]).
	pub(crate) toasts:   FxHashMap<String, kinds::chrome::Toasted>,
	/// A copy of a view shown elsewhere ([`View::mount_copy`]): it shows no
	/// toasts, which the view it copies shows once.
	pub(crate) copy:     bool,
	/// Queued output.
	pub out:             Vec<Output>,
	/// DOM changed outside a sync (local toggles); the next sync reports it.
	pub dirty:           bool,
	/// Local collapse state by sibling-scoped `key` (else id): survives
	/// rebuilds with new ids under the same parent.
	pub collapsed:       LocalState,
	/// Local Native/Raw choice by sibling-scoped `key` (else id): true
	/// shows the raw output.
	pub raw:             LocalState,
	/// Local checked state by sibling-scoped `key` (else id), until the
	/// program changes the control ([`kinds::el`]).
	pub checks:          LocalState,
	/// [`Surface::listens`] at the last sync: controls flip only then.
	pub(crate) listens:  bool,
	/// The regions' scope token ([`SCOPE_ATTR`]), which the program's
	/// stylesheets are confined below.
	pub(crate) scope:    String,
	/// [`Surface::sheets_version`] installed.
	sheets_version:      u64,
	/// The program stylesheets installed, in cascade order: each name and a
	/// hash of its CSS.
	sheets:              Vec<(String, u64)>,
	/// Mounted `elapsed` timers: element and clock.
	pub timers:          FxHashMap<String, (NodeId, Timer)>,
	/// Mounted `rate` values: element, easing and unit.
	pub rates:           FxHashMap<String, (NodeId, Rate, String)>,
	/// Nodes whose fit must run next sync (local changes).
	pub refit:           Vec<String>,
	/// Pointer actions waiting for the document.
	acts:                Vec<Act>,
	/// `actions` of nodes that have them.
	actions:             FxHashMap<String, Actions>,
	/// Fits due in this pass, children before parents.
	fits:                Vec<String>,
	/// Nodes whose fit follows width, viewport or every pass.
	fitters:             FxHashMap<String, FitWhen>,
	/// Region widths at the last fit.
	widths:              [f32; 3],
	/// `main`'s width its extents were last taken at ([`respace`]).
	flow:                f32,
	/// The host viewport at the last fit.
	viewport:            Viewport,
	/// The host viewport this sync or fit took ([`State::sight`]).
	sight:               Option<Sight>,
	/// `main`: spacers above and below the mounted window.
	pads:                [NodeId; 2],
	/// `main`: resolved row gap and content top, in px.
	spacing:             (f32, f32),
	/// `main`: the work fold's heads by their run's first block
	/// ([`crate::fold`]).
	pub folds:           FxHashMap<String, fold::Head>,
	/// `main`: chains of consecutive thoughts by their lead section
	/// ([`crate::thoughts`]).
	pub thoughts:        FxHashMap<String, thoughts::Chain>,
	/// Last `reveal` serial handled.
	reveal:              u64,
	/// Last `scroll` serial handled; `None` until the first sync, which
	/// takes a request made before this view existed as handled.
	scroll:              Option<u64>,
	/// A screen surface's last `reveal`, kept in view while blocks above
	/// it settle to their heights (see [`repin`]): the node, where it
	/// lands, and `main`'s scroll after the last pin (`None`: not yet).
	pin:                 Option<(String, ScrollBlock, Option<[f32; 2]>)>,
	/// Focused node drawn.
	pub focus:           Option<String>,
	/// The editor drawing the host's IME composition ([`View::compose`]).
	composing:           Option<String>,
	/// [`Env::native_editing`] at the last sync, for a program that applies
	/// `edit` events.
	pub native_edit:     bool,
	/// The events the program applies beyond the core set.
	features:            ProgramFeatures,
	/// [`Env::plain_links`] at the last sync.
	plain_links:         bool,
	/// [`Env::run_code`] the DOM was drawn with.
	run_code:            bool,
	/// [`Env::native_output`] the DOM was drawn with.
	native_output:       bool,
	/// The host find's current match ([`View::set_hit`]).
	pub(crate) hit:      Option<find::Found>,
	/// Font and cell (1/100 px) the DOM was drawn with.
	look:                (u32, u32, u32),
	/// Program palette applied to the regions: on, palette version, dark
	/// variant (`None`: not applied).
	palette:             Option<(u64, bool)>,
	/// Whether the next pass re-renders every node (look changed).
	force:               bool,
	/// [`Env::split_diffs`] the DOM was drawn with.
	split_diffs:         bool,
	/// [`Env::fold_work`] the DOM was drawn with.
	fold_work:           bool,
	/// [`Env::markdown_composer`] the DOM was drawn with.
	markdown:            bool,
	/// [`Env::chat`] the DOM was drawn with.
	chat:                Chat,
	/// The line height (px) for estimates.
	pub line:            f32,
	/// The regions' zoom ([`Env::zoom`]). Measured lengths are window px; a
	/// length written into a region's styles is divided by it ([`Self::css`]),
	/// and the sheets' px constants mirrored in code are multiplied by it.
	pub zoom:            f32,
	/// The prompts [`View::marks`] last reported.
	prompts:             Vec<Prompt>,
	/// What the last full sync drew from (`None` before the first): while
	/// it holds and nothing local is pending, a sync is idle
	/// ([`State::idle`]).
	drawn:               Option<Drawn>,
	/// `main`'s window, kept in step with the document ([`Window`]).
	window:              Window,
	/// `layer` holds a `prefs` page ([`View::aside`]), as of the last sync
	/// that drew `layer`.
	aside:               bool,
}

/// What a full [`View::sync`] drew from besides the inputs [`State`] diffs
/// itself (look, palette, the redrawing settings).
struct Drawn {
	/// The document's version ([`Document::version`]): any node, the focus
	/// and the `reveal` and `scroll` requests.
	doc:      u64,
	/// Command output (no chat skin, [`is_output`]).
	output:   bool,
	/// [`Env::reduce_motion`], [`Env::visible`], [`Env::focused`] and
	/// [`Env::sized_headings`].
	flags:    [bool; 4],
	/// [`Env::caption`].
	caption:  String,
	/// [`Env::place`].
	place:    Placed,
	/// The content window requested by the host.
	viewport: Viewport,
}

impl Drawn {
	/// [`Drawn::flags`] of `env`.
	const fn flags(env: &Env<'_>) -> [bool; 4] {
		[env.reduce_motion, env.visible, env.focused, env.sized_headings]
	}

	/// Whether `surface` and `env` are what was drawn.
	fn holds(&self, surface: &Surface, env: &Env<'_>) -> bool {
		self.doc == surface.doc().version()
			&& self.output == is_output(surface)
			&& self.flags == Self::flags(env)
			&& self.caption == env.caption
			&& self.place.holds(env.place)
			&& self.viewport == env.viewport
	}

	/// Records `surface` and `env` as drawn into `slot`.
	fn record(slot: &mut Option<Self>, surface: &Surface, env: &Env<'_>) {
		let d = slot.get_or_insert_with(|| Self {
			doc:      0,
			output:   false,
			flags:    [false; 4],
			caption:  String::new(),
			place:    Placed::default(),
			viewport: Viewport::All,
		});
		d.doc = surface.doc().version();
		d.output = is_output(surface);
		d.flags = Self::flags(env);
		d.viewport = env.viewport;
		if d.caption != env.caption {
			env.caption.clone_into(&mut d.caption);
		}
		if !d.place.holds(env.place) {
			d.place.set(env.place);
		}
	}
}

/// What a windowed node measured of its items, kept by node id while a
/// window has the node unmounted ([`State::retained`]): mounted again, its
/// window starts from these extents, so its height and the place of what
/// it shows do not depend on how often it was virtualized.
pub(crate) enum Retained {
	/// A nested column's children by id ([`crate::flow`]).
	Flow(Extents<Arc<str>>),
	/// An `md` node's chunks ([`kinds::md`]).
	Md(kinds::md::Kept),
	/// A `code` node's wrapped lines by index ([`kinds::code`]).
	Code(Extents<usize>),
}

/// Whether `surface` is command output, not a transcript (a command block, a
/// flow surface): no chat skin, whose measure would center and narrow it; it
/// spans the pane.
const fn is_output(surface: &Surface) -> bool {
	matches!(surface.mode(), SurfaceMode::Block | SurfaceMode::Flow)
}

/// `main`'s windowing, kept in step with the document between syncs: a
/// streaming frame revisits only the blocks stamped since the last one, and
/// a scroll none.
struct Window {
	/// `main`'s `version` (its child list) `extents` and `sigs` follow;
	/// `u64::MAX`: take them again.
	version:     u64,
	/// `main`'s `subtree` stamp they were brought up to: only blocks
	/// stamped later changed since.
	subtree:     u64,
	/// Each block's extent by id, its margins and the row gap after it
	/// included (a block without a box takes neither): laid out whenever
	/// the block is drawn ([`measure_main`]), else estimated from its
	/// content rows.
	extents:     Extents<Arc<str>>,
	/// The blocks' content as their estimates count it.
	wraps:       Wraps,
	/// The extents as the host's ruler ([`View::ruler`]), from `main`'s
	/// content top.
	ruler:       Ruler,
	/// [`Extents::revision`] and the mounted blocks `ruler` was taken at.
	published:   (u64, usize, usize),
	/// Each block's [`decor_sig`], in `main`'s order.
	sigs:        Vec<u64>,
	/// Whether each block is a prompt ([`is_prompt`]), in `main`'s order:
	/// [`View::marks`] reads these instead of every block's props.
	prompts:     Vec<bool>,
	/// Index in `main`'s children of the first block mounted.
	first:       usize,
	/// A measurement moved a mounted block's extent: the next sync picks
	/// the window again.
	moved:       bool,
	/// First visible paint; offscreen overscan waits for it to complete.
	first_paint: Option<u64>,
	/// The first visible frame is painted; bounded overscan may now mount.
	prefetched:  bool,
	/// The spacers' heights as set (CSS px; NaN: not yet).
	pads:        [f32; 2],
	/// The elements placed in `main`, in order (spacers included).
	order:       Vec<NodeId>,
	/// `main`'s blocks as of the last pick, mounted or not: one mounted
	/// later that is listed here scrolled back into view.
	listed:      FxHashSet<Arc<str>>,
	/// `main`'s `version` `listed` follows (`u64::MAX`: none yet).
	listed_at:   u64,
	/// The previous `order`'s buffer, reused for the next.
	spare:       Vec<NodeId>,
}

impl Window {
	/// Nothing taken yet.
	fn new() -> Self {
		Self {
			version:     u64::MAX,
			subtree:     0,
			extents:     Extents::default(),
			wraps:       Wraps::default(),
			ruler:       Ruler { top: 0.0, children: Vec::new() },
			published:   (u64::MAX, 0, 0),
			sigs:        Vec::new(),
			prompts:     Vec::new(),
			first:       0,
			moved:       false,
			first_paint: None,
			prefetched:  false,
			pads:        [f32::NAN; 2],
			order:       Vec::new(),
			listed:      FxHashSet::with_hasher(rustc_hash::FxBuildHasher),
			listed_at:   u64::MAX,
			spare:       Vec::new(),
		}
	}
}

impl Window {
	/// The blocks' extent from `main`'s content top.
	fn total(&self) -> f32 {
		self.extents.total()
	}

	/// The blocks intersecting a main-relative pixel interval.
	fn band(&self, lo: f32, hi: f32) -> (usize, usize) {
		let top = self.ruler.top;
		let range = self.extents.range(lo - top, hi - top);
		(range.start, range.end)
	}

	/// Brings the ruler up to the extents, the blocks mounted from `first`
	/// (`mounted` many) lending their elements as anchors; an estimated
	/// block's part after its box is the row `gap`. Kept as it is while
	/// none of that moved.
	fn publish(&mut self, nodes: &FxHashMap<String, Mounted>, mounted: usize, gap: f32) {
		let key = (self.extents.revision(), self.first, mounted);
		if self.published == key {
			return;
		}
		self.published = key;
		let epoch = self.extents.epoch();
		let window = self.first..self.first + mounted;
		self.ruler.children.clear();
		self.ruler.children.extend((0..self.extents.len()).map(|i| {
			let element = window
				.contains(&i)
				.then(|| nodes.get(&**self.extents.key(i)).map(|m| m.el))
				.flatten();
			Child {
				id: self.extents.serial(i),
				px: self.extents.extent(i),
				after: if self.extents.measured(i) {
					self.extents.after(i)
				} else {
					gap
				},
				measured: if self.extents.exact(i) { epoch } else { 0 },
				element,
			}
		}));
	}
}

impl State {
	/// `px` window px as the CSS px of a region's styles, which its zoom
	/// multiplies back.
	pub fn css(&self, px: f32) -> f32 {
		px / self.zoom
	}

	/// The terminal's font size and cell (px) the DOM was drawn with.
	pub(crate) fn grid(&self) -> (f32, (f32, f32)) {
		let (font, w, h) = self.look;
		#[expect(clippy::cast_precision_loss, reason = "px in 1/100, far below 2^24")]
		let px = |v: u32| v as f32 / 100.0;
		(px(font), (px(w), px(h)))
	}

	/// What node `id` was last laid out at (its margin box): as drawn now,
	/// else the total its window measured before it was unmounted; `None`
	/// when it never was. A parent window's estimate for an unmeasured
	/// child, better than its content rows.
	pub(crate) fn laid_out<A: 'static>(&self, ui: &Ui<A>, id: &str) -> Option<f32> {
		if let Some(m) = self
			.nodes
			.get(id)
			.filter(|m| ui.contains(m.el) && ui.node(m.el).layout.has_box)
		{
			return Some(block_height(ui, m.el, 0.0));
		}
		match self.retained.get(id)? {
			Retained::Flow(extents) => Some(extents.total()),
			Retained::Md(kept) => Some(kept.total()),
			Retained::Code(_) => None,
		}
	}

	/// Brings the host's ruler ([`View::ruler`]) up to `main`'s extents
	/// and the blocks it has mounted.
	fn publish(&mut self) {
		let mounted = self.nodes.get("main").map_or(0, |m| m.kids.len());
		self.window.publish(&self.nodes, mounted, self.spacing.0);
	}

	/// The extent of `main`'s block `id` (px, the gap after it included):
	/// laid out, else estimated; [`ESTIMATE_LINES`] for a block not taken
	/// yet.
	fn extent(&self, id: &str) -> f32 {
		let extents = &self.window.extents;
		extents
			.index(id)
			.map_or(self.line * ESTIMATE_LINES + self.spacing.0, |i| extents.extent(i))
	}

	/// Where `main`'s top-level block holding node `id` sits, drawn or not:
	/// its `(top, height)` in `main`'s px by the blocks' laid-out (else
	/// estimated) extents ([`State::extent`]). `None` when `id` is not in
	/// `main`.
	fn estimate(&self, doc: &Document, id: &str) -> Option<(f32, f32)> {
		let mut block = doc.get(id)?;
		while block.parent() != Some("main") {
			block = doc.get(block.parent()?)?;
		}
		let (gap, mut top) = self.spacing;
		for kid in doc.get("main")?.children() {
			let h = self.extent(kid);
			if **kid == *block.id() {
				return Some((top, (h - gap).max(0.0)));
			}
			top += h;
		}
		None
	}

	/// Takes the host's `viewport` over `main` for this sync or fit, with
	/// the spot at its top on the ruler the host placed it by: call before
	/// the pass changes any extent.
	fn set_sight(&mut self, viewport: Viewport) {
		self.sight = match viewport {
			Viewport::All => None,
			Viewport::Hidden => Some(Sight::Hidden),
			Viewport::Tail { height } => Some(Sight::Tail { height }),
			Viewport::Range { top, bottom } => {
				let end = self.window.ruler.top + self.window.total();
				let after = self
					.window
					.ruler
					.children
					.last()
					.map_or(0.0, |child| child.after);
				let tail =
					(!self.window.ruler.children.is_empty() && top > 0.0 && bottom >= end - after - 0.5)
						.then_some(bottom - end);
				Some(Sight::Range {
					px: (top, bottom),
					spot: self.window.ruler.spot(f64::from(top)),
					tail,
				})
			},
		};
	}

	/// The viewport over `main` as its blocks are now: the host's, moved
	/// with the spot at its top as blocks settle to new heights during the
	/// pass, as the host's next layout moves it.
	fn sight(&self) -> Option<(f32, f32)> {
		let (top, bottom, spot) = match self.sight? {
			Sight::Hidden => return Some((0.0, 0.0)),
			Sight::Tail { height } => {
				let total = self.window.ruler.top + self.window.total();
				return Some(((total - height).max(0.0), total.max(height)));
			},
			Sight::Range { px: (top, bottom), spot, tail } => {
				if let Some(padding) = tail {
					let end = self.window.ruler.top + self.window.total() + padding;
					return Some(((end - (bottom - top)).max(0.0), end));
				}
				(top, bottom, spot)
			},
		};
		let Some(at) = spot.and_then(|s| self.window.ruler.y(s)) else {
			return Some((top, bottom));
		};
		#[expect(clippy::cast_possible_truncation, reason = "px in a block")]
		let at = at as f32;
		Some((at, at + bottom - top))
	}

	/// Whether a sync with `surface`, `env` and their `look` and `palette`
	/// ([`View::sync`]) has nothing to draw: what the last one drew from
	/// holds, and nothing local (a toggle, an action, an unfolding
	/// composer) waits. Refits, windows to pick again and overlays
	/// following their anchors are [`View::fit`]'s.
	fn idle(
		&self,
		surface: &Surface,
		env: &Env<'_>,
		look: (u32, u32, u32),
		palette: Option<(u64, bool)>,
	) -> bool {
		!self.dirty
			&& !self.force
			&& self.acts.is_empty()
			&& self.unfold_end.is_none()
			&& self.look == look
			&& self.palette == palette
			&& self.split_diffs == env.split_diffs
			&& self.fold_work == env.fold_work
			&& self.markdown == env.markdown_composer
			&& self.chat == env.chat
			&& self.run_code == env.run_code
			&& self.native_output == env.native_output
			&& self.sf == surface.id()
			&& self.role.as_deref() == surface.role()
			&& self.app.as_deref() == env.surfaces.app()
			&& self.sheets_version == surface.sheets_version()
			&& self.blob_version == env.surfaces.blob_version()
			&& self.drawn.as_ref().is_some_and(|d| d.holds(surface, env))
	}

	/// Registers node `id`'s fit to run `when` ([`FitWhen`]).
	pub(crate) fn fitter(&mut self, id: &str, when: FitWhen) {
		match self.fitters.get_mut(id) {
			Some(old) => *old = when,
			None => {
				self.fitters.insert(id.to_owned(), when);
			},
		}
	}
}

/// The host's viewport over `main` as one sync or fit took it.
#[derive(Clone, Copy)]
enum Sight {
	Hidden,
	Tail { height: f32 },
	Range { px: (f32, f32), spot: Option<Spot>, tail: Option<f32> },
}

/// A prompt as [`View::marks`] last reported it.
struct Prompt {
	/// Its block's id.
	id:      Arc<str>,
	/// The block's `subtree` stamp its label was read at.
	subtree: u64,
	/// What was reported.
	mark:    Mark,
}

impl State {
	/// Whether node `id` has a click action of its own (`actions.click`),
	/// which a kind's default click gives way to.
	pub fn has_click(&self, id: &str) -> bool {
		self.actions.get(id).is_some_and(|a| a.click.is_some())
	}

	/// Queues the `change` of control `id`, which the user just flipped, for
	/// the next sync ([`kinds::el::changed`]).
	pub(crate) fn flipped(&mut self, id: &str) {
		self
			.acts
			.push(Act { id: id.to_owned(), what: Do::Flip, mods: Modifiers::default() });
		self.dirty = true;
	}

	/// Queues TSP event `value` with this surface's `sf`.
	pub fn event(&mut self, mut value: Value) {
		if let Some(obj) = value.as_object_mut() {
			obj.insert("sf".into(), Value::String(self.sf.clone()));
		}
		self.out.push(Output::Event(value));
	}

	/// Queues a refit of every drawn node in `kids` and below: previews
	/// inside a disclosure follow its open state, and output a tail clamp
	/// moved repicks its painted window. Takes the parent's kids, since a
	/// parent being rendered or fitted is out of `nodes`.
	pub fn refit_below(&mut self, kids: &[String]) {
		let mut stack = kids.to_vec();
		while let Some(kid) = stack.pop() {
			if let Some(m) = self.nodes.get(&kid) {
				stack.extend(m.kids.iter().cloned());
				if m.fit.is_some() {
					self.refit.push(kid);
				}
			}
		}
	}

	/// Renders node `id` again on the next sync with its props unchanged: a
	/// local choice its kind draws (a block's Native/Raw) that the document
	/// does not know about.
	pub fn redraw(&mut self, id: &str) {
		let mut at = Some(id.to_owned());
		while let Some(id) = at {
			if let Some(m) = self.nodes.get_mut(&id) {
				m.subtree = u64::MAX;
			}
			at = self
				.nodes
				.iter()
				.find(|(_, m)| m.kids.contains(&id))
				.map(|(parent, _)| parent.clone());
		}
		self.dirty = true;
	}

	/// Flips the local collapse state of card/section `id` (the `toggle`
	/// action): updates the DOM, tells the program and asks for a refit.
	pub fn toggle<A: 'static>(&mut self, ui: &mut Ui<A>, id: &str) {
		let Some(m) = self.nodes.get_mut(id) else {
			return;
		};
		let flipped = match m.kind {
			Kind::Tool => kinds::tool::toggle(ui, m),
			Kind::Agent | Kind::Checklist => kinds::work::toggle(ui, m),
			_ => kinds::layout::toggle(ui, m),
		};
		let Some(toggle) = flipped else {
			return;
		};
		let kids = m.kids.clone();
		let mut ev = json!({ "ev": "toggle", "id": id, "collapsed": toggle.collapsed });
		if toggle.key.parent.is_some() {
			ev["key"] = Value::String(toggle.key.value.to_string());
		}
		self.collapsed.insert(toggle.key, toggle.collapsed);
		self.refit_below(&kids);
		self.event(ev);
		self.refit.push(id.to_owned());
		self.dirty = true;
		if self.thoughts.contains_key(id) {
			thoughts::follow(ui, self, id, toggle.collapsed);
			// The chain's messages show or hide: measure `main` again.
			self.refit.push(String::from("main"));
		}
	}
}

/// The context of one sync: the document, the DOM and the view state.
pub struct Cx<'a, A: 'static> {
	/// The DOM.
	pub ui:            &'a mut Ui<A>,
	/// View state (borrowed from `rc` for the sync).
	pub st:            &'a mut State,
	/// The shared state, for handlers.
	pub rc:            &'a Rc<RefCell<State>>,
	/// Host state.
	pub env:           &'a Env<'a>,
	/// The surface drawn.
	pub surface:       &'a Surface,
	/// Estimated top of the node being mounted in `main`, before layout.
	pub(crate) origin: Option<f32>,
}

impl<'a, A: HasUi> Cx<'a, A> {
	/// The document (borrowed from the surface, not from the context, so
	/// nodes stay usable while the context mutates the DOM).
	pub const fn doc(&self) -> &'a Document {
		self.surface.doc()
	}

	/// Draws (mounts or patches) node `id` and returns its element; `None`
	/// when the document has no such node. Kinds that own their children
	/// call this for each child they place and list the placed ids in their
	/// [`Mounted::kids`].
	pub fn child(&mut self, id: &str) -> Option<NodeId> {
		sync_node(self, id)
	}

	/// Draws children `ids` into `slot`, in order, and returns the ids drawn
	/// (unknown ones are skipped). `slot` holds nothing else: whatever else is
	/// in it is detached. Kinds that own their children add the result to
	/// [`Mounted::kids`].
	pub fn place_children<S: AsRef<str>>(&mut self, slot: NodeId, ids: &[S]) -> Vec<String> {
		let mut els = Vec::with_capacity(ids.len());
		let mut placed = Vec::with_capacity(ids.len());
		for id in ids {
			let id = id.as_ref();
			if let Some(el) = sync_node(self, id) {
				els.push(el);
				placed.push(id.to_owned());
			}
		}
		place(self.ui, slot, &els);
		placed
	}

	/// Removes node `id`'s element and forgets it and its drawn
	/// descendants.
	pub fn drop_node(&mut self, id: &str) {
		drop_node(self.ui, self.st, self.surface.doc(), id);
	}

	/// Queues a TSP event.
	pub fn event(&mut self, value: Value) {
		self.st.event(value);
	}

	/// Subscribes `f` to `kind` on `el`; it gets the view state and the DOM.
	pub fn on(
		&mut self,
		el: NodeId,
		kind: EventKind,
		f: impl Fn(&mut State, &mut Ui<A>, &mut Event) + 'static,
	) {
		let rc = Rc::clone(self.rc);
		self.ui.on(el, kind, move |app: &mut A, ev| {
			if let Ok(mut st) = rc.try_borrow_mut() {
				f(&mut st, app.ui(), ev);
			}
		});
	}

	/// The text columns `width` px holds at the terminal's cell width, for
	/// wrapped-height estimates ([`Wraps`], [`text_rows`]): at least
	/// [`ESTIMATE_COLS`]; the viewport's width stands in before layout, and
	/// without a cell nothing wraps.
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a column count")]
	pub(crate) fn cols(&self, width: f32) -> usize {
		let width = if width > 0.0 {
			width
		} else {
			self.ui.viewport[0]
		};
		if width > 0.0 && self.env.cell.0 > 0.0 {
			((width / self.env.cell.0) as usize).max(ESTIMATE_COLS)
		} else {
			usize::MAX
		}
	}

	/// The host viewport's height over `main` (px); 0 without one.
	pub(crate) fn viewport_height(&self) -> f32 {
		self.st.sight().map_or(0.0, |(top, bottom)| bottom - top)
	}

	/// The part of `el` inside the host viewport, in px from `el`'s top:
	/// `None` when `el` is not in `main` or there is no viewport (all of it
	/// shows). An `el` out of the viewport gets the part of it within what
	/// `main` mounts around the viewport once that painted ([`State::bands`]):
	/// its content is then mounted and measured before it scrolls into
	/// view, rather than arriving as estimates that settle in sight. Needs
	/// layout (fits have it). All measurements are untransformed layout px;
	/// the host's sight is in main-content space, including main's scroll.
	pub fn visible_part(&self, el: NodeId) -> Option<(f32, f32)> {
		let sight = self.st.sight()?;
		let main = self.st.regions[0];
		if !self.ui.ancestors(el).any(|a| a == main) && self.origin.is_none() {
			return None;
		}
		if self.env.viewport == Viewport::Hidden {
			return Some((0.0, 0.0));
		}
		if !self.ui.node(el).layout.has_box {
			let origin = self.origin.unwrap_or(0.0);
			return Some(((sight.0 - origin).max(0.0), (sight.1 - origin).max(0.0)));
		}
		let y = self.ui.scrolled_offset_in(el, main)[1] + self.ui.node(main).scroll[1];
		let height = self.ui.box_size(el)[1];
		let part = |(top, bottom): (f32, f32)| {
			((top - y).clamp(0.0, height), (bottom - y).clamp(0.0, height))
		};
		let seen = part(sight);
		if seen.1 > seen.0 || !self.st.window.prefetched {
			return Some(seen);
		}
		let over = self.st.overscan(sight);
		Some(part((sight.0 - over, sight.1 + over)))
	}

	/// Whether `node` sits inside a collapsible card or section that is
	/// open: its own previews give way then (a `preview` applies while
	/// collapsed).
	pub fn opened(&self, node: &Node) -> bool {
		let doc = self.doc();
		let mut at = node.parent().and_then(|p| doc.get(p));
		while let Some(n) = at {
			if matches!(n.kind(), Kind::Card | Kind::Section) && Props(n.props()).flag("collapsible") {
				return !self.collapsed(n);
			}
			at = n.parent().and_then(|p| doc.get(p));
		}
		false
	}

	/// Whether node `id`'s card or section is collapsed: the local state by
	/// sibling-scoped `key` (else id) when toggled, else the `collapsed` prop.
	pub fn collapsed(&self, node: &Node) -> bool {
		let p = Props(node.props());
		self
			.st
			.collapsed
			.get(&local_key(node))
			.copied()
			.unwrap_or_else(|| p.flag("collapsed"))
	}
}

impl View {
	/// Mounts the three region elements into `hosts`, under a scope token of
	/// their own for the program's stylesheets.
	pub fn mount<A: HasUi>(ui: &mut Ui<A>, hosts: Hosts) -> Self {
		let scope = format!("sf{}", SCOPES.fetch_add(1, Ordering::Relaxed) + 1);
		let region = |ui: &mut Ui<A>, host: NodeId, class: &str| {
			let el = ui.create(Tag::Div);
			ui.add_class(el, "sf-region");
			ui.add_class(el, class);
			ui.set_attr(el, SCOPE_ATTR, scope.clone());
			ui.append(host, el);
			el
		};
		let main = region(ui, hosts.main, "sf-main");
		let dock = region(ui, hosts.dock, "sf-dock");
		let layer = region(ui, hosts.layer, "sf-layer");
		let pad = |ui: &mut Ui<A>| {
			let el = ui.create(Tag::Div);
			ui.add_class(el, "sf-pad");
			ui.set_attr(el, "aria-hidden", "true");
			el
		};
		let pads = [pad(ui), pad(ui)];
		let st = Rc::new(RefCell::new(State {
			sf: String::new(),
			role: None,
			app: None,
			regions: [main, dock, layer],
			caption: None,
			brand: None,
			place: None,
			bar: crate::bar::Bar::default(),
			folded: false,
			fold_h: FxHashMap::default(),
			fold_anims: FxHashMap::default(),
			fold_due: Vec::new(),
			unfold_end: None,
			nodes: FxHashMap::default(),
			orphans: FxHashMap::default(),
			ghosts: Vec::new(),
			ghosting: None,
			arrivals: Vec::new(),
			flip: None,
			flip_anim: None,
			pass: 0,
			images: kinds::media::ImageCache::default(),
			blob_version: 0,
			retained: FxHashMap::default(),
			retained_at: u64::MAX,
			runs: kinds::run::Runs::default(),
			toasts: FxHashMap::default(),
			copy: false,
			out: Vec::new(),
			dirty: false,
			collapsed: LocalState::default(),
			raw: LocalState::default(),
			checks: LocalState::default(),
			listens: false,
			scope,
			sheets_version: 0,
			sheets: Vec::new(),
			timers: FxHashMap::default(),
			rates: FxHashMap::default(),
			refit: Vec::new(),
			acts: Vec::new(),
			actions: FxHashMap::default(),
			fits: Vec::new(),
			fitters: FxHashMap::default(),
			widths: [0.0; 3],
			flow: 0.0,
			viewport: Viewport::All,
			sight: None,
			pads,
			spacing: (0.0, 0.0),
			folds: FxHashMap::default(),
			thoughts: FxHashMap::default(),
			reveal: 0,
			scroll: None,
			pin: None,
			focus: None,
			composing: None,
			native_edit: false,
			features: ProgramFeatures::default(),
			plain_links: false,
			run_code: false,
			native_output: false,
			hit: None,
			look: (0, 0, 0),
			palette: None,
			force: true,
			split_diffs: false,
			fold_work: false,
			markdown: false,
			chat: Chat::default(),
			line: 17.0,
			zoom: 1.0,
			prompts: Vec::new(),
			drawn: None,
			window: Window::new(),
			aside: false,
		}));
		for el in [main, dock, layer] {
			let rc = Rc::clone(&st);
			// A click on a link opens it ([`State::link_click`]).
			ui.on(el, EventKind::Click, move |app: &mut A, ev| {
				let Ok(mut st) = rc.try_borrow_mut() else {
					return;
				};
				if let Some(target) = st.link_click(app.ui(), ev) {
					st.out.push(Output::Open { target, mods: ev.mods });
					ev.stop();
				}
			});
		}
		Self { st }
	}

	/// [`View::mount`] for a copy of a view shown elsewhere (a thumbnail):
	/// it draws the same document but shows none of its `toast`s, which the
	/// view it copies shows.
	pub fn mount_copy<A: HasUi>(ui: &mut Ui<A>, hosts: Hosts) -> Self {
		let view = Self::mount(ui, hosts);
		view.st.borrow_mut().copy = true;
		view
	}

	/// Diffs `surface` into the DOM (see the module docs): the frame's
	/// writes, read from the layout as last flushed and never forcing
	/// another; [`View::fit`] follows once the host laid the frame out.
	/// Returns whether the DOM changed, so the host re-measures `main`.
	///
	/// Idle when the document and the host's inputs are as the last sync
	/// left them and nothing local waits.
	pub fn sync<A: HasUi>(&mut self, ui: &mut Ui<A>, surface: &Surface, env: &Env<'_>) -> bool {
		let _span = tracing::trace_span!("surface_apply", nodes = surface.doc().len()).entered();
		let rc = Rc::clone(&self.st);
		let mut guard = rc.borrow_mut();
		let st = &mut *guard;
		st.features = env.surfaces.features();
		st.native_edit = env.native_editing && st.features.edit;
		st.plain_links = env.plain_links;
		st.listens = surface.listens();
		// A new font or cell redraws every node; colors are CSS variables.
		#[expect(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			reason = "px sizes, rounded to 1/100"
		)]
		let look =
			((env.font * 100.0) as u32, (env.cell.0 * 100.0) as u32, (env.cell.1 * 100.0) as u32);
		let palette = env
			.program_colors
			.then(|| surface.palette())
			.flatten()
			.map(|p| (p.version, env.dark));
		if st.idle(surface, env, look, palette) {
			return false;
		}
		let mut changed = std::mem::take(&mut st.dirty);
		// Before the sheets: their `error` events carry the surface id.
		if st.sf != surface.id() {
			surface.id().clone_into(&mut st.sf);
		}
		// The `o` role names the page (`omp.rewind`): sheets style a screen by
		// it. Not `data-role`, which the region nodes' props own. An adopting
		// `o` may replace it on the same surface.
		if st.role.as_deref() != surface.role() {
			st.role = surface.role().map(str::to_owned);
			for &el in &st.regions {
				match surface.role() {
					Some(role) => ui.set_attr(el, "data-surface", role.to_owned()),
					None => ui.remove_attr(el, "data-surface"),
				}
			}
			changed = true;
		}
		if st.app.as_deref() != env.surfaces.app() {
			st.app = env.surfaces.app().map(str::to_owned);
			for &el in &st.regions {
				match env.surfaces.app() {
					Some(app) => ui.set_attr(el, "data-app", app.to_owned()),
					None => ui.remove_attr(el, "data-app"),
				}
			}
			changed = true;
		}
		// The program's stylesheets restyle the regions.
		changed |= sync_sheets(ui, st, surface);
		if st.look != look || st.palette != palette {
			st.force |= st.look != look;
			st.look = look;
			st.palette = palette;
			st.line = env.cell.1.max(1.0);
			st.zoom = env.zoom();
			let vars =
				palette.map_or_else(Vec::new, |_| program_vars(ui, st.regions[0], surface, env.dark));
			// The grid metrics in the regions' own (zoomed) px, so they come
			// out exact; `--sf-zoom` unzooms the host's px (`--tv-aside`).
			let mut style = InlineStyle::new()
				.with(Property::Zoom, st.zoom)
				.with_var("--sf-zoom", st.zoom)
				.with_var("--sf-fs", Length::Px(st.css(env.font)))
				.with_var("--sf-lh", Length::Px(st.css(env.cell.1)))
				.with_var("--sf-cw", Length::Px(st.css(env.cell.0)));
			for (name, value) in &vars {
				style = style.with_var(name, value);
			}
			for &el in &st.regions {
				ui.set_style(el, style.clone());
				ui.toggle_class(el, "sf-pal", palette.is_some());
			}
			changed = true;
		}
		// Diffs pick their layout while rendering: a new choice redraws them.
		if st.split_diffs != env.split_diffs {
			st.split_diffs = env.split_diffs;
			st.force = true;
			changed = true;
		}
		// `main` heads and folds its runs while rendering: a new choice
		// redraws it and measures it again.
		if st.fold_work != env.fold_work {
			st.fold_work = env.fold_work;
			st.force = true;
			changed = true;
		}
		// The composer draws its text while rendering: a new choice redraws it.
		if st.markdown != env.markdown_composer {
			st.markdown = env.markdown_composer;
			st.force = true;
			changed = true;
		}
		// A new chat style changes every block's size: measure and fit again.
		if st.chat != env.chat {
			st.chat = env.chat;
			st.force = true;
			changed = true;
		}
		// Code blocks offer Run while rendering: a new answer redraws them.
		if st.run_code != env.run_code {
			st.run_code = env.run_code;
			st.force = true;
			changed = true;
		}
		// Command blocks pick Native or Raw while rendering: a new default
		// redraws them.
		if st.native_output != env.native_output {
			st.native_output = env.native_output;
			st.force = true;
			changed = true;
		}
		let output = is_output(surface);
		for &el in &st.regions {
			ui.toggle_class(el, "sf-still", env.reduce_motion);
			ui.toggle_class(el, "sf-paused", !env.visible);
			ui.toggle_class(el, "sf-unfocused", !env.focused);
			ui.toggle_class(el, "sf-h-annotated", !env.sized_headings);
			for chat in Chat::ALL {
				ui.toggle_class(el, chat.class(), !output && chat == env.chat);
			}
		}
		let mut cx = Cx { ui, st, rc: &rc, env, surface, origin: None };
		resolve_acts(&mut cx);
		cx.st.set_sight(env.viewport);
		if cx.st.force {
			cx.st.window.extents.invalidate();
		}
		let reflow = cx.st.force | respace(&mut cx);
		let doc = surface.doc();
		if cx.st.retained_at != doc.version() {
			cx.st.retained_at = doc.version();
			cx.st.retained.retain(|id, _| doc.get(id).is_some());
		}
		let force = cx.st.force;
		cx.st.pass += 1;
		for (i, region) in ["main", "dock", "layer"].into_iter().enumerate() {
			let el = cx.st.regions[i];
			let stale = match (doc.get(region), cx.st.nodes.get(region)) {
				(Some(node), Some(m)) => {
					force
						|| m.subtree != node.subtree()
						|| (i == 0
							&& cx
								.st
								.drawn
								.as_ref()
								.is_none_or(|drawn| drawn.viewport != env.viewport))
				},
				(Some(_), None) | (None, Some(_)) => true,
				(None, None) => false,
			};
			if stale || (i == 0 && reflow && doc.get(region).is_some()) {
				changed |= sync_region(&mut cx, region, el, reflow);
				if i == 2 {
					let layer = cx.st.regions[2];
					let ui = &*cx.ui;
					let in_layer =
						|m: &Mounted| ui.contains(m.el) && ui.ancestors(m.el).any(|a| a == layer);
					cx.st.aside = cx
						.st
						.nodes
						.values()
						.any(|m| m.kind == Kind::Prefs && in_layer(m));
					// A sheet over the pane (a picker, a modal or full
					// overlay) dims and blurs `main` and `dock`: their
					// motion holds (`.sf-covered`) so the backdrop under it
					// stays as rendered instead of being blurred again on
					// every frame.
					let covered = cx.st.nodes.values().any(|m| {
						let sheet = match m.kind {
							Kind::Picker => true,
							Kind::Overlay => ui.has_class(m.el, "modal") || ui.has_class(m.el, "sz-full"),
							_ => false,
						};
						sheet && in_layer(m)
					});
					let [main, dock, _] = cx.st.regions;
					cx.ui.toggle_class(main, "sf-covered", covered);
					cx.ui.toggle_class(dock, "sf-covered", covered);
				}
			}
		}
		cx.st.force = false;
		let mut decos = sync_caption(&mut cx);
		decos |= sync_brand(&mut cx);
		decos |= sync_place(&mut cx);
		// The bar holds other decos, or its items measure anew: fit it again.
		cx.st.bar.due |= decos || reflow;
		changed |= decos;
		sync_fold(&mut cx);
		changed |= refocus(&mut cx);
		let blobs = env.surfaces.blob_version();
		if cx.st.blob_version != blobs {
			cx.st.blob_version = blobs;
			changed |= kinds::media::arrived(&mut cx);
		}
		sweep_orphans(&mut cx);
		kinds::chrome::prune(cx.ui, cx.st, doc);
		kinds::run::prune(cx.st, doc);
		Drawn::record(&mut cx.st.drawn, surface, env);
		cx.st.publish();
		changed
	}

	/// The frame's fits, once the host laid out what [`View::sync`] wrote
	/// (see the module docs): follows `main`'s width, spacing and viewport
	/// (picking its window again only when the viewport leaves it), handles
	/// a new `reveal`, runs the fits due deepest first, a `scroll` request,
	/// drops evicted image uploads and keeps a pinned `reveal` in view.
	/// Local pointer actions resolve here too, without waiting for a later tick.
	/// Returns whether the DOM changed: the host lays out again before it
	/// measures `main`.
	///
	/// Reads the layout as it is: nothing is flushed unless a fit wrote
	/// what the next one reads.
	///
	/// A `main` out of the render tree (its host hidden, as a pane in a tab
	/// out of sight is) has no layout to read: every block in it would
	/// measure 0 px, collapsing the ruler the host holds its viewport by.
	/// The fits wait until it is rendered again.
	pub fn fit<A: HasUi>(&mut self, ui: &mut Ui<A>, surface: &Surface, env: &Env<'_>) -> bool {
		let _span = tracing::trace_span!("surface_fit").entered();
		let dirty = self.st.borrow().dirty;
		let synced = dirty && self.sync(ui, surface, env);
		let rc = Rc::clone(&self.st);
		let mut guard = rc.borrow_mut();
		let st = &mut *guard;
		// A host fitting outside its frame lays out first.
		ui.flush();
		if !ui.node(st.regions[0]).layout.has_box {
			// Nothing shows: what arrived meanwhile is simply there when it does.
			st.arrivals.clear();
			st.flip = None;
			return synced;
		}
		let mut cx = Cx { ui, st, rc: &rc, env, surface, origin: None };
		measure_fold(&mut cx);
		glide_in(&mut cx);
		if !cx.st.window.prefetched
			&& cx
				.st
				.window
				.first_paint
				.is_some_and(|first| cx.ui.painted_frames() > first)
		{
			cx.st.window.prefetched = true;
			cx.st.window.moved = true;
		}
		cx.st.set_sight(env.viewport);
		let reflow = respace(&mut cx);
		let viewport_moved = cx.st.viewport != env.viewport;
		cx.st.viewport = env.viewport;
		let main = cx.st.regions[0];
		let mut changed = synced;
		if (reflow || viewport_moved)
			&& (surface.doc().get("main").is_some() || cx.st.nodes.contains_key("main"))
		{
			changed |= sync_region(&mut cx, "main", main, reflow);
		}
		// Before the fits: the bar leaves its facts to their own fit.
		changed |= crate::bar::fit(&mut cx);
		reveal(&mut cx);
		changed |= fit_pass(&mut cx, viewport_moved);
		// The window was picked by estimates; measured, its blocks can end
		// short of the viewport, which would paint the spacer below them
		// until the next frame. Picked again until it holds.
		for _ in 0..WINDOW_ROUNDS {
			if !cx.st.window.moved {
				break;
			}
			changed |= sync_region(&mut cx, "main", main, false);
			changed |= fit_pass(&mut cx, false);
		}
		sweep_orphans(&mut cx);
		changed |= kinds::chrome::lift(&mut cx);
		scroll(&mut cx);
		cx.st.images.prune(cx.ui, env.surfaces);
		repin(cx.ui, cx.st);
		changed |= find::fit(&mut cx);
		cx.st.publish();
		changed
	}

	/// Advances terminal-clocked text (timers, rates) and removes the
	/// [`Ghost`]s whose exit is over. Returns when it next needs a call
	/// (document ms), `None` when nothing moves; now while `main`'s window
	/// is still settling, so the next fit runs on the next frame rather than
	/// on the next input.
	pub fn tick<A: 'static>(&mut self, ui: &mut Ui<A>, now: f64) -> Option<f64> {
		let mut st = self.st.borrow_mut();
		let mut next: Option<f64> = reap(ui, &mut st, now);
		let mut due = |t: f64| next = Some(next.map_or(t, |n| n.min(t)));
		if st.window.moved {
			due(now);
		}
		for (el, timer) in st.timers.values() {
			let text = timer.text(now);
			if ui.text_content(*el) != text {
				ui.toggle_class(*el, "sf-fast", timer.fast(now));
				ui.set_text(*el, &text);
			}
			if let Some(t) = timer.due(now) {
				due(t);
			}
		}
		for (el, rate, unit) in st.rates.values() {
			let text = crate::clock::rate_text(rate.value(now), unit);
			if ui.text_content(*el) != text {
				ui.set_text(*el, &text);
			}
			if rate.moving(now) {
				due(now + 16.0);
			}
		}
		if let Some(t) = st.runs.tick(ui, now) {
			due(t);
		}
		next
	}

	/// Shows what became of run `id` ([`Output::Run`]) under its code block,
	/// now or once the block is drawn; nothing for a run it no longer
	/// keeps (cleared, run again, its block gone).
	pub fn ran<A: 'static>(&mut self, ui: &mut Ui<A>, id: RunId, ran: Ran<'_>) {
		kinds::run::ran(&mut self.st.borrow_mut(), ui, id, ran);
	}

	/// Where `main`'s blocks sit, as the last sync or fit laid them out
	/// (measured, or estimated while unmeasured): the host holds its
	/// viewport's top by it ([`stencil_termview::Grid::set_ruler`]), and
	/// gives the next sync and fit the viewport it places by it. Kept up
	/// only while the host gives a viewport.
	pub fn ruler(&self) -> Ref<'_, Ruler> {
		Ref::map(self.st.borrow(), |st| &st.window.ruler)
	}

	/// Whether virtual windows still need a painted frame and another fit
	/// before capture. Includes nested prose, code, lists and data windows;
	/// excludes animation timers and continuously positioned overlays.
	/// Raster readiness is reported separately by [`Self::pending_images`].
	pub fn window_pending(&self) -> bool {
		let st = self.st.borrow();
		(st.window.first_paint.is_some() && !st.window.prefetched)
			|| st.window.moved
			|| st.fitters.values().any(|when| when.scroll && when.always)
	}

	/// Whether raster callbacks still need to land before a headless capture.
	pub fn pending_images(&self) -> bool {
		self.st.borrow().images.pending_images()
	}

	/// The dock's child holding omp's composer (its column, or the strip a
	/// chat style lays it on) as drawn: the transcript running on under
	/// the dock ends at its top ([`stencil_termview::Grid::set_floor`],
	/// [`Chat::underlap`]). `None` while omp shows no composer.
	pub fn floor<A: 'static>(&self, ui: &Ui<A>, surface: &Surface) -> Option<NodeId> {
		let st = self.st.borrow();
		let dock = st.regions[1];
		let el = st.nodes.get(composer_node(surface.doc())?.id())?.el;
		ui.inclusive_ancestors(el)
			.find(|&a| ui.parent(a) == Some(dock))
	}

	/// Where what `main` shows across `band` (viewport px, top and bottom)
	/// starts: the left edge (viewport px) of its leftmost child there,
	/// which a chat style lays on a measure centered in a wide pane
	/// ([`Chat`]). `None` while none shows there.
	pub fn left<A: 'static>(&self, ui: &mut Ui<A>, band: [f32; 2]) -> Option<f32> {
		let main = self.st.borrow().regions[0];
		(0..ui.children(main).len())
			.map(|i| {
				let el = ui.children(main)[i];
				ui.rect(el)
			})
			.filter(|r| r.w > 0.0 && r.h > 0.0 && r.y < band[1] && r.y + r.h > band[0])
			.map(|r| r.x)
			.reduce(f32::min)
	}

	/// The natural height of `main` (px, after layout).
	pub fn height<A: 'static>(&self, ui: &mut Ui<A>) -> f32 {
		let main = self.st.borrow().regions[0];
		ui.flush();
		ui.box_size(main)[1]
	}

	/// Everything queued since the last call, oldest first.
	pub fn take(&mut self) -> Vec<Output> {
		std::mem::take(&mut self.st.borrow_mut().out)
	}

	/// The host's answer to an [`Output::Menu`]: runs action `act` on
	/// `node` (resolved on the next sync).
	pub fn menu_chosen(&mut self, node: &str, act: &str) {
		self.st.borrow_mut().acts.push(Act {
			id:   node.to_owned(),
			what: Do::Action(act.to_owned()),
			mods: Modifiers::default(),
		});
	}

	/// The mouse's Back button: runs the click action of omp's `esc main`
	/// row (role `omp.composer.exit`, drawn while viewing a subagent) on the
	/// next sync, as a click on it does; false when none is drawn.
	pub fn back<A: 'static>(&mut self, ui: &Ui<A>) -> bool {
		let mut st = self.st.borrow_mut();
		let exit = st.nodes.iter().find(|(_, m)| {
			ui.contains(m.el)
				&& ui
					.attr(m.el, "data-role")
					.and_then(|v| v.text())
					.is_some_and(|r| r == "omp.composer.exit")
		});
		let Some((id, act)) = exit.and_then(|(id, _)| {
			let act = st.actions.get(id)?.click.clone()?;
			Some((id.clone(), act))
		}) else {
			return false;
		};
		st.acts
			.push(Act { id, what: Do::Action(act), mods: Modifiers::default() });
		st.dirty = true;
		true
	}

	/// Whether `layer` holds a `prefs` page, which draws as a sheet docked
	/// at the pane's right edge: the host reserves that edge
	/// (`stencil_termview::Grid::set_aside`) so `main` and `dock` end beside
	/// it.
	pub fn aside(&self) -> bool {
		self.st.borrow().aside
	}

	/// Whether native editing ([`crate::kinds::editing`]) applies `op` to
	/// the focused editor now: hosts keep the keys it applies to from the
	/// program.
	pub fn accepts<A: 'static>(&self, ui: &Ui<A>, op: EditOp<'_>) -> bool {
		let st = self.st.borrow();
		edits_natively(ui, &st, op)
			&& st
				.focus
				.as_ref()
				.and_then(|id| st.nodes.get(id))
				.is_some_and(|m| {
					matches!(m.kind, Kind::Editor | Kind::Input) && kinds::editor::accepts(ui, m, op)
				})
	}

	/// Whether plain `PageUp` and `PageDown` page the pane instead of reaching the
	/// program, as a chat app's message field pages its history: `surface`
	/// is inline and not suspended (its `main` scrolls with the pane), the
	/// focus is the `dock`'s editor (omp's composer) and no list is open at
	/// its caret (omp's autocomplete, which pages with them).
	pub fn pages_pane<A: 'static>(&self, ui: &Ui<A>, surface: &Surface) -> bool {
		if surface.mode() != SurfaceMode::Inline || surface.doc().suspended() {
			return false;
		}
		let st = self.st.borrow();
		let dock = st.regions[1];
		let composing = st
			.focus
			.as_ref()
			.and_then(|id| st.nodes.get(id))
			.is_some_and(|m| {
				m.kind == Kind::Editor && ui.contains(m.el) && ui.ancestors(m.el).any(|a| a == dock)
			});
		composing && !list_at_caret(ui, &st)
	}

	/// Applies `op` to the focused editor natively: its selection moves, or
	/// the host gets the `edit` event (its `sf` set) to send the program and
	/// text for the clipboard. `None` when it does not apply
	/// ([`View::accepts`]).
	pub fn edit<A: 'static>(&mut self, ui: &mut Ui<A>, op: EditOp<'_>) -> Option<Edited> {
		let mut st = self.st.borrow_mut();
		let st = &mut *st;
		if !edits_natively(ui, st, op) {
			return None;
		}
		let id = st.focus.clone()?;
		let m = st.nodes.get_mut(&id)?;
		if !matches!(m.kind, Kind::Editor | Kind::Input) {
			return None;
		}
		let mut edited = kinds::editor::edit(ui, m, &id, op)?;
		if let Some(Value::Object(ev)) = &mut edited.event {
			ev.insert("sf".into(), Value::String(st.sf.clone()));
		}
		st.refit.push(id);
		st.dirty = true;
		Some(edited)
	}

	/// Draws the host's IME composition `preedit` at the focused editor's
	/// caret, and none in any other (`None`: no composition). Keys and the
	/// commit still go to the program, whose next frame shows the text.
	pub fn compose<A: 'static>(&mut self, ui: &mut Ui<A>, preedit: Option<&Preedit>) {
		let mut st = self.st.borrow_mut();
		let st = &mut *st;
		let preedit = preedit.filter(|p| !p.text.is_empty());
		let target = preedit.and_then(|_| st.focus.clone()).filter(|id| {
			st.nodes
				.get(id)
				.is_some_and(|m| matches!(m.kind, Kind::Editor | Kind::Input))
		});
		if st.composing != target
			&& let Some(old) = st.composing.take()
			&& let Some(m) = st.nodes.get_mut(&old)
			&& kinds::editor::compose(ui, m, None)
		{
			st.refit.push(old);
			st.dirty = true;
		}
		st.composing.clone_from(&target);
		if let Some(id) = target
			&& let Some(m) = st.nodes.get_mut(&id)
			&& kinds::editor::compose(ui, m, preedit)
		{
			st.refit.push(id);
			st.dirty = true;
		}
	}

	/// The misspelled word drawn under viewport point `at` in an editor, with
	/// its replacement guesses: a context menu offers them, a pick goes
	/// through [`View::replace`]. `None` off a `typo` decoration, without a
	/// spell checker, or when the program does not apply `edit` events.
	pub fn misspelling_at<A: 'static>(&self, ui: &Ui<A>, at: [f32; 2]) -> Option<Misspelling> {
		let st = self.st.borrow();
		if !st.features.edit {
			return None;
		}
		st.nodes
			.iter()
			.filter(|(_, m)| matches!(m.kind, Kind::Editor | Kind::Input) && ui.contains(m.el))
			.find_map(|(id, m)| kinds::editor::misspelling_at(ui, m, id, at))
	}

	/// The rendered markdown block (a top-level block of an `md` node) drawn
	/// under viewport point `at`, with the diagram, table or formula under
	/// it, for a context menu to copy; `None` over anything else.
	pub fn markdown_at<A: 'static>(&self, ui: &Ui<A>, at: [f32; 2]) -> Option<MarkdownAt> {
		let hit = stencil_ui::paint::hit_test(ui.document(), at[0], at[1])?;
		let st = self.st.borrow();
		st.nodes
			.values()
			.filter(|m| m.kind == Kind::Md)
			.find_map(|m| kinds::md::block_of(ui, m, hit))
	}

	/// The `edit` event (its `sf` set) replacing `typo` with `with`, for the
	/// host to send the program; `None` when the editor is gone or its text
	/// no longer holds the word.
	pub fn replace(&self, typo: &Misspelling, with: &str) -> Option<Value> {
		let st = self.st.borrow();
		let mut event = kinds::editor::replace(st.nodes.get(&typo.node)?, typo, with)?;
		if let Value::Object(ev) = &mut event {
			ev.insert("sf".into(), Value::String(st.sf.clone()));
		}
		Some(event)
	}

	/// The focused editor's drawn caret element, if any.
	pub fn caret<A: 'static>(&self, ui: &Ui<A>) -> Option<NodeId> {
		let st = self.st.borrow();
		let caret = st.nodes.get(st.focus.as_deref()?)?.caret?;
		ui.contains(caret).then_some(caret)
	}

	/// The viewport rect of node `id`, `None` when not drawn (virtualized
	/// away or unknown).
	pub fn rect<A: 'static>(&self, ui: &mut Ui<A>, id: &str) -> Option<gfx::Rect> {
		let el = self.st.borrow().nodes.get(id)?.el;
		ui.contains(el).then(|| ui.rect(el))
	}

	/// Node `id`'s `(top, height)` in `main`'s px: exact when drawn, else
	/// estimated from its top-level block's measured (or estimated) height,
	/// so a host can scroll to a virtualized node and refine with
	/// [`View::rect`] once it is drawn. `None` when `id` is not in `main`.
	pub fn offset<A: 'static>(
		&self,
		ui: &mut Ui<A>,
		surface: &Surface,
		id: &str,
	) -> Option<(f32, f32)> {
		let st = self.st.borrow();
		let main = st.regions[0];
		if let Some(m) = st.nodes.get(id)
			&& ui.contains(m.el)
			&& ui.ancestors(m.el).any(|a| a == main)
		{
			let (r, top) = (ui.rect(m.el), ui.rect(main));
			return Some((r.y - top.y, r.h));
		}
		st.estimate(surface.doc(), id)
	}

	/// omp's prompts (the `omp.user` blocks of `main`) as the scrollbar
	/// marks of the surface's block ([`stencil_termview::Grid::set_marks`]):
	/// each one's top in `main` (exact when drawn, else estimated as
	/// [`View::offset`] does) and its text. `None` while they are as last
	/// reported.
	pub fn marks<A: 'static>(&self, ui: &mut Ui<A>, surface: &Surface) -> Option<Vec<Mark>> {
		let mut st = self.st.borrow_mut();
		let st = &mut *st;
		let doc = surface.doc();
		let main = st.regions[0];
		let origin = ui.rect(main).y;
		let top = st.spacing.1;
		let main_node = doc.get("main");
		let ids = main_node.map_or(&[][..], Node::children);
		// In step with `main`, the window has every block's extent and whether
		// it is a prompt: no block's id or props need looking up.
		let window = &st.window;
		let in_step = main_node.is_some_and(|m| m.version() == window.version)
			&& window.ruler.children.len() == ids.len()
			&& window.prompts.len() == ids.len();
		let (mut n, mut y, mut changed) = (0, top, false);
		for (i, id) in ids.iter().enumerate() {
			let below = y;
			let prompt = if in_step {
				y += window.ruler.children[i].px;
				window.prompts[i]
			} else {
				y += st.extent(id);
				doc.get(id).is_some_and(is_prompt)
			};
			if !prompt {
				continue;
			}
			let Some(node) = doc.get(id) else {
				continue;
			};
			let top = st
				.nodes
				.get(&**id)
				.filter(|m| ui.contains(m.el) && ui.ancestors(m.el).any(|a| a == main))
				.map_or(below, |m| ui.rect(m.el).y - origin);
			match st.prompts.get_mut(n) {
				Some(p) if p.id == *id => {
					if p.subtree != node.subtree() {
						p.subtree = node.subtree();
						let label = prompt_label(doc, node);
						if *p.mark.label != *label {
							p.mark.label = label.into();
							changed = true;
						}
					}
					if (p.mark.top - top).abs() >= 0.5 {
						p.mark.top = top;
						changed = true;
					}
				},
				_ => {
					let mark = Mark { top, label: prompt_label(doc, node).into() };
					st.prompts
						.insert(n, Prompt { id: Arc::clone(id), subtree: node.subtree(), mark });
					changed = true;
				},
			}
			n += 1;
		}
		if st.prompts.len() > n {
			st.prompts.truncate(n);
			changed = true;
		}
		changed.then(|| st.prompts.iter().map(|p| p.mark.clone()).collect())
	}

	/// Shows `hit` as the host find's current match, or clears it with
	/// `None`: the next fits open what hides it and mark it
	/// ([`crate::find`]). The same match again changes nothing.
	pub fn set_hit<A: 'static>(&mut self, ui: &mut Ui<A>, hit: Option<Hit>) {
		find::set(ui, &mut self.st.borrow_mut(), hit);
	}

	/// Where the current match is in `main` (top and height, px), once a fit
	/// drew and measured it: where the host scrolls its pane to. `None` before
	/// that, and while its node is not drawn (virtualized away).
	pub fn hit_offset(&self) -> Option<(f32, f32)> {
		find::offset(&self.st.borrow())
	}

	/// The current match's viewport rect, once measured ([`View::hit_offset`]).
	pub fn hit_rect<A: 'static>(&self, ui: &mut Ui<A>) -> Option<gfx::Rect> {
		find::rect(ui, &self.st.borrow())
	}

	/// Removes the regions, their handlers and the program's stylesheets.
	pub fn unmount<A: 'static>(self, ui: &mut Ui<A>) {
		let mut st = self.st.borrow_mut();
		st.images.clear(ui);
		for (name, _) in &st.sheets {
			ui.remove_sheet(&sheet_name(&st.scope, name));
		}
		for &el in &st.regions {
			ui.remove(el);
		}
		for pad in st.pads {
			if ui.contains(pad) {
				ui.remove(pad);
			}
		}
	}
}

/// The document-wide name of program stylesheet `name` of the view with
/// scope token `scope`.
fn sheet_name(scope: &str, name: &str) -> String {
	format!("tsp:{scope}:{name}")
}

/// Installs `surface`'s stylesheets confined to the view's regions (see the
/// module docs): a sheet whose CSS changed is replaced in its place (its
/// parse errors reported), a new one added last, a vanished one removed.
/// Sheets that changed their order are all installed again. False when
/// [`Surface::sheets_version`] is as installed.
fn sync_sheets<A: 'static>(ui: &mut Ui<A>, st: &mut State, surface: &Surface) -> bool {
	if st.sheets_version == surface.sheets_version() {
		return false;
	}
	st.sheets_version = surface.sheets_version();
	let sheets = surface.sheets();
	let mut installed = std::mem::take(&mut st.sheets);
	// The sheets both lists hold, in each one's order.
	let old = installed
		.iter()
		.map(|(n, _)| n.as_str())
		.filter(|n| sheets.iter().any(|s| s.name == *n));
	let new = sheets
		.iter()
		.map(|s| s.name.as_str())
		.filter(|n| installed.iter().any(|(m, _)| m == n));
	if !old.eq(new) {
		for (name, _) in std::mem::take(&mut installed) {
			ui.remove_sheet(&sheet_name(&st.scope, &name));
		}
	}
	let mut next = Vec::with_capacity(sheets.len());
	for sheet in sheets {
		let mut hasher = FxHasher::default();
		sheet.css.hash(&mut hasher);
		let hash = hasher.finish();
		if !installed.contains(&(sheet.name.clone(), hash)) {
			let errors =
				ui.replace_scoped_sheet(&sheet_name(&st.scope, &sheet.name), &sheet.css, &st.scope);
			if !errors.is_empty() {
				let msg: Vec<String> = errors
					.iter()
					.map(|e| format!("{}:{}: {}", e.line, e.column, e.message))
					.collect();
				st.event(json!({ "ev": "error", "sheet": sheet.name, "msg": msg.join("; ") }));
			}
		}
		next.push((sheet.name.clone(), hash));
	}
	for (name, _) in &installed {
		if !next.iter().any(|(n, _)| n == name) {
			ui.remove_sheet(&sheet_name(&st.scope, name));
		}
	}
	st.sheets = next;
	true
}

/// A prompt's text for its scroll mark: its first Markdown's, on one line
/// and cut at [`LABEL_CHARS`]; empty when it has none (only images).
fn prompt_label(doc: &Document, node: &Node) -> String {
	fn first_md<'a>(doc: &'a Document, node: &'a Node) -> Option<&'a Node> {
		if node.kind() == Kind::Md {
			return Some(node);
		}
		doc.children(node).find_map(|kid| first_md(doc, kid))
	}
	let text = first_md(doc, node).map_or("", Node::text);
	let mut label = String::new();
	let mut chars = 0;
	for word in text.split_whitespace() {
		let len = word.chars().count();
		if chars + len >= LABEL_CHARS {
			if chars == 0 {
				label.extend(word.chars().take(LABEL_CHARS - 1));
			}
			label.push('…');
			break;
		}
		if chars > 0 {
			label.push(' ');
			chars += 1;
		}
		label.push_str(word);
		chars += len;
	}
	label
}

/// The program palette of `surface` as custom properties for the `dark`
/// variant, contrast-corrected against the surface background the regions
/// show (`--tv-bg` on `region`) and the theme's ANSI colors.
fn program_vars<A: 'static>(
	ui: &mut Ui<A>,
	region: NodeId,
	surface: &Surface,
	dark: bool,
) -> Vec<(String, String)> {
	let Some(p) = surface.palette() else {
		return Vec::new();
	};
	ui.resolve_styles(region);
	let style = Rc::clone(&ui.node(region).style.computed);
	let color = |name: &str| style.var_color(name).map(|c| c.to_rgba8().rgb());
	let fallback = if dark {
		Rgb8([11, 11, 12])
	} else {
		Rgb8([252, 252, 251])
	};
	let bg = color("--tv-bg").unwrap_or(fallback);
	let anchors: Vec<Rgb8> = (1..=6)
		.chain(9..=14)
		.filter_map(|i| color(&format!("--ansi{i}")))
		.collect();
	palette::resolve(palette::variant(&p.dark, &p.light, dark), bg, &anchors)
}

/// Resolves queued pointer actions against the document.
fn resolve_acts<A: HasUi>(cx: &mut Cx<'_, A>) {
	for Act { id, what, mods } in std::mem::take(&mut cx.st.acts) {
		let Some(node) = cx.doc().get(&id) else {
			continue;
		};
		let act = match what {
			Do::Flip => {
				kinds::el::changed(cx, node);
				continue;
			},
			Do::Action(act) => act,
		};
		match act.as_str() {
			"toggle" => cx.st.toggle(cx.ui, &id),
			"copy" => {
				// A node with an `href` (a "Copy link" button) copies the link, not
				// its label; a command block copies its raw output as plain text.
				let text = if node.kind() == Kind::Block {
					cx.surface.block_text().unwrap_or_default()
				} else {
					Props(node.props())
						.str("href")
						.map_or_else(|| copy_text(cx.doc(), node), str::to_owned)
				};
				cx.st.out.push(Output::Copy { text, node: Some(id) });
			},
			"open" => {
				let p = Props(node.props());
				if let Some(target) = p.str("href").or_else(|| p.str("path")) {
					cx.st
						.out
						.push(Output::Open { target: target.to_owned(), mods });
				}
			},
			"zoom" => {
				// The images beside it step with it (a message's attachments).
				let zoomed = |n: &Node| {
					let p = Props(n.props());
					let blob = p.str("blob").filter(|_| n.kind() == Kind::Image)?;
					cx.env.surfaces.blob(blob)?;
					Some((n.id().to_owned(), Zoomed {
						blob: blob.to_owned(),
						name: p
							.str("alt")
							.or_else(|| p.str("title"))
							.unwrap_or_default()
							.to_owned(),
						href: p.str("href").or_else(|| p.str("path")).map(str::to_owned),
					}))
				};
				let doc = cx.doc();
				let row: Vec<(String, Zoomed)> = node
					.parent()
					.and_then(|p| doc.get(p))
					.map_or_default(|p| doc.children(p).filter_map(zoomed).collect());
				let at = row.iter().position(|(n, _)| *n == id);
				let (images, at) = match at {
					Some(at) => (row.into_iter().map(|(_, z)| z).collect(), at),
					None => match zoomed(node) {
						Some((_, z)) => (vec![z], 0),
						None => continue,
					},
				};
				cx.st.out.push(Output::Zoom { images, at });
			},
			"select" | "activate" => {
				// The list an item belongs to; a lone node is its own list.
				let list = node
					.parent()
					.filter(|p| cx.doc().get(p).is_some_and(|n| n.kind() == Kind::List));
				let mut ev = json!({ "ev": act, "id": list.unwrap_or(&id), "item": id });
				if let Some(values) = kinds::el::values(cx.doc(), node, cx.st) {
					ev["values"] = values;
				}
				cx.st.event(ev);
			},
			_ => {
				// `act=value` (a picker's scope menu) sends the value apart.
				let mut ev = match act.split_once('=') {
					Some((act, value)) => {
						json!({ "ev": "action", "id": id, "act": act, "value": value })
					},
					None => json!({ "ev": "action", "id": id, "act": act }),
				};
				let names: Vec<&str> =
					[(mods.shift, "shift"), (mods.ctrl, "ctrl"), (mods.alt, "alt"), (mods.meta, "meta")]
						.into_iter()
						.filter_map(|(on, name)| on.then_some(name))
						.collect();
				if !names.is_empty() {
					ev["mods"] = json!(names);
				}
				if let Some(values) = kinds::el::values(cx.doc(), node, cx.st) {
					ev["values"] = values;
				}
				cx.st.event(ev);
			},
		}
	}
}

/// The text `copy` puts on the clipboard: markdown source for `md`, raw
/// text for `code`/`ansi`/`text`, else the subtree's leaf text (an `el`'s
/// own text first).
fn copy_text(doc: &Document, node: &Node) -> String {
	if !node.text().is_empty() && node.kind() != Kind::El {
		return node.text().to_owned();
	}
	let p = Props(node.props());
	let own = text::plain(&p.spans_or_text());
	let mut out = own;
	for child in doc.children(node) {
		let t = copy_text(doc, child);
		if !t.is_empty() {
			if !out.is_empty() {
				out.push('\n');
			}
			out.push_str(&t);
		}
	}
	out
}

/// The first node under `root` whose role satisfies `role`, depth first.
pub(crate) fn find_role<'d>(
	doc: &'d Document,
	root: &'d Node,
	role: impl Fn(&str) -> bool,
) -> Option<&'d Node> {
	find(doc, root, |node| Props(node.props()).str("role").is_some_and(&role))
}

/// The first node under `root` (itself included) satisfying `want`, depth
/// first.
fn find<'d>(doc: &'d Document, root: &'d Node, want: impl Fn(&Node) -> bool) -> Option<&'d Node> {
	let mut stack = vec![root];
	while let Some(node) = stack.pop() {
		if want(node) {
			return Some(node);
		}
		let at = stack.len();
		stack.extend(doc.children(node));
		stack[at..].reverse();
	}
	None
}

/// The dock's composer column (omp's `omp.editor*`) node in `doc`, if omp
/// shows one.
pub(crate) fn composer_node(doc: &Document) -> Option<&Node> {
	find_role(doc, doc.get("dock")?, |r| r.starts_with("omp.editor"))
}

/// The dock's composer ([`composer_node`]) as drawn.
fn composer<A: HasUi>(cx: &Cx<'_, A>) -> Option<NodeId> {
	Some(cx.st.nodes.get(composer_node(cx.doc())?.id())?.el)
}

/// Whether native editing may take `op` from the program, whichever editor
/// has the focus: it is on, the program applies what `op` would send it
/// (undo needs the `undo` feature), and `op` is not a list's key.
fn edits_natively<A: 'static>(ui: &Ui<A>, st: &State, op: EditOp<'_>) -> bool {
	st.native_edit
		&& (st.features.undo || op != EditOp::Command(EditCommand::Undo))
		&& !lists_at_caret(ui, st, op)
}

/// Whether `op` is a plain ↑/↓ while a list is open at the caret (omp's
/// autocomplete): the program's keys, which walk the list.
fn lists_at_caret<A: 'static>(ui: &Ui<A>, st: &State, op: EditOp<'_>) -> bool {
	let EditOp::Command(cmd) = op else {
		return false;
	};
	Motion::of(cmd).is_some_and(|(m, extend)| m.is_vertical() && !extend) && list_at_caret(ui, st)
}

/// Whether an `overlay` anchored at an editor's caret (omp's autocomplete
/// list) is drawn.
fn list_at_caret<A: 'static>(ui: &Ui<A>, st: &State) -> bool {
	st.nodes
		.values()
		.any(|m| m.kind == Kind::Overlay && ui.contains(m.el) && ui.has_class(m.el, "at-caret"))
}

/// How long the composer's explicit height motion takes (ms).
const FOLD_MS: f64 = 320.0;

/// The composer's rows whose height closes while the pane is unfocused.
fn composer_rows<A: HasUi>(cx: &Cx<'_, A>) -> Vec<NodeId> {
	let Some(col) = composer(cx) else {
		return Vec::new();
	};
	cx.ui
		.children(col)
		.iter()
		.copied()
		.filter(|&c| {
			cx.ui.has_class(c, "sf-editor")
				|| cx
					.ui
					.attr(c, "data-role")
					.and_then(|v| v.text())
					.is_some_and(|r| {
						matches!(&*r, "omp.composer.focus" | "omp.composer.line" | "omp.composer.chips")
					})
		})
		.collect()
}

/// Measures new folded rows and remembers open heights at the frame's layout.
fn measure_fold<A: HasUi>(cx: &mut Cx<'_, A>) {
	if cx.st.folded {
		for row in std::mem::take(&mut cx.st.fold_due) {
			if cx.ui.contains(row) {
				let h = cx.ui.box_size(row)[1];
				if h > 0.0 {
					cx.st.fold_h.insert(row, h);
				}
				fold_row(cx, row, 0.0);
			}
		}
		return;
	}
	cx.st.fold_due.clear();
	if cx.st.unfold_end.is_some() {
		return;
	}
	for row in composer_rows(cx) {
		let h = cx.ui.box_size(row)[1];
		if h > 0.0 {
			cx.st.fold_h.insert(row, h);
		}
	}
}

/// Moves a row from its last laid-out height to its new cap without a flush.
fn fold_row<A: HasUi>(cx: &mut Cx<'_, A>, row: NodeId, height: f32) {
	let from = cx.st.css(cx.ui.box_size(row)[1]);
	let to = cx.st.css(height);
	if let Some(anim) = cx.st.fold_anims.remove(&row) {
		cx.ui.anim_cancel(anim);
	}
	cx.ui.style(row).set(Property::MaxHeight, to);
	if !cx.env.reduce_motion && (from - to).abs() > 0.5 {
		let anim = cx.ui.animate(
			row,
			frames([
				Frame::new().set(Property::MaxHeight, format!("{from}px")),
				Frame::new().set(Property::MaxHeight, format!("{to}px")),
			]),
			timing(FOLD_MS, TimingFunction::CubicBezier(0.2, 0.7, 0.2, 1.0), Fill::None),
		);
		cx.st.fold_anims.insert(row, anim);
	}
}

/// Folds from the last frame's geometry; unfolded rows grow freely once motion
/// lands.
fn sync_fold<A: HasUi>(cx: &mut Cx<'_, A>) {
	let folded = !cx.env.focused;
	let flipped = cx.st.folded != folded;
	cx.st.folded = folded;
	let rows = composer_rows(cx);
	cx.st.fold_h.retain(|row, _| cx.ui.contains(*row));
	cx.st.fold_anims.retain(|row, _| cx.ui.contains(*row));
	if folded {
		cx.st.unfold_end = None;
		for &row in &rows {
			if !cx.env.reduce_motion && !cx.ui.node(row).layout.has_box {
				if !cx.st.fold_due.contains(&row) {
					cx.st.fold_due.push(row);
				}
			} else if flipped {
				fold_row(cx, row, 0.0);
			} else {
				// Rows rebuilt while folded start capped too.
				cx.ui.style(row).set(Property::MaxHeight, 0.0);
			}
		}
	} else if flipped {
		for &row in &rows {
			if cx.env.reduce_motion {
				if let Some(anim) = cx.st.fold_anims.remove(&row) {
					cx.ui.anim_cancel(anim);
				}
				cx.ui.style(row).clear(Property::MaxHeight);
			} else {
				let h = cx
					.st
					.fold_h
					.get(&row)
					.copied()
					.unwrap_or(cx.st.line + 4.0 * cx.st.zoom);
				fold_row(cx, row, h);
			}
		}
		if !cx.env.reduce_motion {
			let end = cx.env.now + FOLD_MS;
			cx.st.unfold_end = Some(end);
			let rc = Rc::clone(cx.rc);
			cx.ui.after(FOLD_MS + 40.0, move |app: &mut A| {
				let Ok(mut st) = rc.try_borrow_mut() else {
					return;
				};
				if st.folded || st.unfold_end != Some(end) {
					return;
				}
				st.unfold_end = None;
				let ui = app.ui();
				for &row in &rows {
					if ui.contains(row) {
						ui.style(row).clear(Property::MaxHeight);
					}
				}
			});
		}
	} else if cx.st.unfold_end.is_some_and(|end| cx.env.now >= end) {
		cx.st.unfold_end = None;
		for &row in &rows {
			cx.ui.style(row).clear(Property::MaxHeight);
		}
	}
}

/// Longest draft preview the caption carries (chars); CSS ellipsizes it to
/// the bar long before.
const DRAFT_CHARS: usize = 160;

/// What composer `col` holds unsent, as the folded caption previews it: its
/// editor's text on one line (whitespace runs as one space, at most
/// [`DRAFT_CHARS`]), else how many attachments wait. Empty: nothing.
fn draft(doc: &Document, col: &Node) -> String {
	let mut out = String::new();
	if let Some(editor) = find(doc, col, |n| n.kind() == Kind::Editor) {
		for word in editor.text().split_whitespace() {
			if out.len() >= DRAFT_CHARS {
				break;
			}
			if !out.is_empty() {
				out.push(' ');
			}
			out.push_str(word);
		}
		if let Some((cut, _)) = out.char_indices().nth(DRAFT_CHARS) {
			out.truncate(cut);
		}
	}
	if out.is_empty()
		&& let Some(chips) = find_role(doc, col, |r| r == "omp.composer.chips")
		&& !Props(chips.props()).flag("hidden")
	{
		match doc.children(chips).count() {
			0 => {},
			1 => out.push_str("1 attachment"),
			n => {
				let _ = write!(out, "{n} attachments");
			},
		}
	}
	out
}

/// Keeps the folded composer's caption as a `div.sf-deco.sf-caption` in the
/// dock's composer bar (omp's `omp.composer.bar` row; `place` leaves
/// `.sf-deco` children alone, `order` in CSS puts it first): the name
/// ([`Env::caption`]) and, while the composer holds one, a preview of the
/// unsent draft ([`draft`]), so a folded pane still shows what waits in it.
/// Nowhere when there is no bar, or neither name nor draft. True when the
/// DOM changed.
fn sync_caption<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let name = cx.env.caption;
	let col = composer_node(cx.doc());
	let draft = col.map_or_default(|col| draft(cx.doc(), col));
	let host = col
		.filter(|_| !name.is_empty() || !draft.is_empty())
		.and_then(|col| bar_el(cx, col));
	let old = cx.st.caption.take().filter(|c| cx.ui.contains(c.el));
	let Some(host) = host else {
		let Some(old) = old else {
			return false;
		};
		cx.ui.remove(old.el);
		return true;
	};
	let mut changed = false;
	let mut cap = old.unwrap_or_else(|| {
		let el = cx.ui.create(Tag::Div);
		cx.ui.add_class(el, "sf-deco");
		cx.ui.add_class(el, "sf-caption");
		Caption { el, name: String::new(), draft: String::new() }
	});
	if cx.ui.parent(cap.el) != Some(host) {
		let first = cx.ui.children(host).first().copied();
		cx.ui.insert_before(host, cap.el, first);
		changed = true;
	}
	if cap.name != name || cap.draft != draft {
		draw_caption(cx.ui, cap.el, name, &draft);
		name.clone_into(&mut cap.name);
		cap.draft = draft;
		changed = true;
	}
	cx.st.caption = Some(cap);
	changed
}

/// Keeps the program's mark (its app icon: omp's, hermes's) as a
/// `div.sf-deco.sf-brand` leading the dock's composer bar, for chat styles
/// that draw the bar as a status strip led by it (Console); others hide it.
/// A program that never said `hello` but speaks omp's composer roles is omp;
/// an app without an icon gets no mark. True when the DOM changed.
fn sync_brand<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let app = cx.env.surfaces.app().unwrap_or("omp");
	let host = composer_node(cx.doc())
		.and_then(|col| bar_el(cx, col))
		.zip(crate::icons::named(app));
	let mut old = cx.st.brand.take().filter(|(el, _)| cx.ui.contains(*el));
	if let Some((el, drawn)) = &old
		&& (host.is_none() || drawn != app)
	{
		cx.ui.remove(*el);
		old = None;
		if host.is_none() {
			return true;
		}
	}
	let Some((host, icon)) = host else {
		return false;
	};
	let el = old.map_or_else(
		|| {
			let el = cx.ui.create(Tag::Div);
			cx.ui.add_class(el, "sf-deco");
			cx.ui.add_class(el, "sf-brand");
			cx.ui.set_attr(el, "title", app.to_owned());
			chips::append_icon(cx.ui, el, icon);
			el
		},
		|(el, _)| el,
	);
	let moved = cx.ui.parent(el) != Some(host);
	if moved {
		let first = cx.ui.children(host).first().copied();
		cx.ui.insert_before(host, el, first);
	}
	cx.st.brand = Some((el, app.to_owned()));
	moved
}

/// Keeps the directory the program works in ([`Env::place`]) as a
/// `div.sf-deco.sf-place` in the dock's composer bar, before omp's facts
/// (`omp.composer.extras`, else at the bar's end): its icon, then the
/// label's leading directories (`span.sf-place-dir`, ellipsized first) and
/// last one (`span.sf-place-leaf`), the whole path in its tooltip. Nowhere
/// without a bar or a place. True when the DOM changed.
fn sync_place<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let place = cx.env.place;
	let col = composer_node(cx.doc()).filter(|_| !place.label.is_empty());
	let host = col.and_then(|col| bar_el(cx, col));
	let extras = col
		.and_then(|col| find_role(cx.doc(), col, |r| r == "omp.composer.extras"))
		.and_then(|n| cx.st.nodes.get(n.id()))
		.map(|m| m.el);
	let old = cx.st.place.take().filter(|(el, _)| cx.ui.contains(*el));
	let Some(host) = host else {
		let Some((el, _)) = old else {
			return false;
		};
		cx.ui.remove(el);
		return true;
	};
	let mut changed = false;
	let (el, mut drawn) = old.unwrap_or_else(|| {
		let el = cx.ui.create(Tag::Div);
		cx.ui.add_class(el, "sf-deco");
		cx.ui.add_class(el, "sf-place");
		(el, Placed::default())
	});
	let before = extras.filter(|&e| cx.ui.parent(e) == Some(host));
	let kids = cx.ui.children(host);
	let placed = kids
		.iter()
		.position(|&k| k == el)
		.is_some_and(|i| before.is_none() || kids.get(i + 1).copied() == before);
	if !placed {
		cx.ui.insert_before(host, el, before);
		changed = true;
	}
	if !drawn.holds(place) {
		draw_place(cx.ui, el, place);
		drawn.set(place);
		changed = true;
	}
	cx.st.place = Some((el, drawn));
	changed
}

/// Fills place chip `el` with `place`: its icon, `span.sf-place-dir` (the
/// label up to its last `/`) when there is one, `span.sf-place-leaf`, the
/// path as the tooltip.
fn draw_place<A: 'static>(ui: &mut Ui<A>, el: NodeId, place: Place<'_>) {
	ui.clear_children(el);
	chips::append_icon(ui, el, place.icon);
	let label = place.label;
	let (dir, leaf) = match label.trim_end_matches('/').rfind('/') {
		Some(i) if i + 1 < label.len() => label.split_at(i + 1),
		_ => ("", label),
	};
	for (class, text) in [("sf-place-dir", dir), ("sf-place-leaf", leaf)] {
		if text.is_empty() {
			continue;
		}
		let s = ui.create(Tag::Span);
		ui.add_class(s, class);
		ui.append_text(s, text);
		ui.append(el, s);
	}
	ui.set_attr(el, "title", place.path.to_owned());
}

/// The drawn element of composer column `col`'s bar (`omp.composer.bar`).
fn bar_el<A: HasUi>(cx: &Cx<'_, A>, col: &Node) -> Option<NodeId> {
	find_role(cx.doc(), col, |r| r == "omp.composer.bar")
		.and_then(|n| cx.st.nodes.get(n.id()))
		.map(|m| m.el)
}

/// Fills caption `el`: `span.sf-caption-name`, then `span.sf-caption-draft`
/// (a pen and the preview) when `draft` isn't empty, `.sf-drafted` on `el`
/// meanwhile.
fn draw_caption<A: 'static>(ui: &mut Ui<A>, el: NodeId, name: &str, draft: &str) {
	ui.clear_children(el);
	ui.toggle_class(el, "sf-drafted", !draft.is_empty());
	if !name.is_empty() {
		let n = ui.create(Tag::Span);
		ui.add_class(n, "sf-caption-name");
		ui.append_text(n, name);
		ui.append(el, n);
	}
	let title = if draft.is_empty() {
		name.to_owned()
	} else {
		let d = ui.create(Tag::Span);
		ui.add_class(d, "sf-caption-draft");
		chips::append_icon(ui, d, Icon::Pen);
		let t = ui.create(Tag::Span);
		ui.append_text(t, draft);
		ui.append(d, t);
		ui.append(el, d);
		if name.is_empty() {
			format!("Draft: {draft}")
		} else {
			format!("{name}\nDraft: {draft}")
		}
	};
	ui.set_attr(el, "title", title);
}

/// Draws region `id` (`main`, `dock` or `layer`) into its element; true
/// when the DOM changed.
///
/// `main` keeps its [`Window`] in step with the document rather than
/// walking every block: a scroll or a settled measurement only picks the
/// window again, a streaming frame revisits the blocks stamped since the
/// last, and the work fold and thought chains are taken again only when
/// what they read of a block ([`decor_sig`]) or the blocks mounted
/// changed. After a `reflow` (width, spacing or look) every extent is
/// taken again.
fn sync_region<A: HasUi>(cx: &mut Cx<'_, A>, id: &str, el: NodeId, reflow: bool) -> bool {
	let Some(node) = cx.doc().get(id) else {
		if let Some(m) = cx.st.nodes.remove(id) {
			for kid in m.kids {
				release(cx.ui, cx.st, cx.surface.doc(), &kid, id);
			}
		}
		if id == "main" {
			for (_, head) in cx.st.folds.drain() {
				cx.ui.remove(head.el);
			}
			cx.st.thoughts.clear();
			cx.st.window = Window::new();
		}
		return true;
	};
	let mut m = cx
		.st
		.nodes
		.remove(id)
		.unwrap_or_else(|| Mounted::new(node, el));
	let stale = cx.st.force || m.subtree != node.subtree();
	if m.version != node.version() || cx.st.force {
		let p = Props(node.props());
		set_attr_opt(cx.ui, el, "data-role", p.str("role"));
	}
	if id != "main" {
		reconcile(cx, node, &mut m, el);
		m.version = node.version();
		m.subtree = node.subtree();
		cx.st.nodes.insert(id.to_owned(), m);
		return true;
	}
	cx.st.window.moved = false;
	let mut order = std::mem::take(&mut cx.st.window.spare);
	order.clear();
	let mut decor = false;
	let mut changed = stale;
	// The extents follow `main` drawn whole too: every block it lays out is
	// measured, so a later window starts from what it took.
	let virtual_main = windowed(cx, node, reflow, &mut decor);
	if cx.env.viewport != Viewport::All && virtual_main {
		changed |= sync_window(cx, node, &mut m, &mut order);
		if order != cx.st.window.order {
			place(cx.ui, el, &order);
		}
	} else {
		// The spacers belong to a virtualized `main`: `dock` and `layer`
		// redraws leave them be.
		for pad in cx.st.pads {
			if cx.ui.contains(pad) && cx.ui.parent(pad).is_some() {
				cx.ui.detach(pad);
			}
		}
		cx.st.window.first = 0;
		decor |= stale;
		reconcile(cx, node, &mut m, el);
		order.extend(
			m.kids
				.iter()
				.filter_map(|kid| cx.st.nodes.get(kid).map(|k| k.el)),
		);
	}
	m.version = node.version();
	m.subtree = node.subtree();
	cx.st.nodes.insert(id.to_owned(), m);
	// Blocks mounted, unmounted or drawn anew take the marks again.
	if order != cx.st.window.order {
		changed = true;
		decor = true;
	}
	cx.st.window.spare = std::mem::replace(&mut cx.st.window.order, order);
	if decor {
		fold::sync(cx, node, el);
		thoughts::sync(cx, node);
	}
	if stale || decor {
		cx.st.fits.push(id.to_owned());
	}
	let pending = cx
		.st
		.window
		.first_paint
		.is_some_and(|first| cx.ui.painted_frames() <= first);
	cx.st
		.fitter(id, FitWhen { resize: true, scroll: true, always: pending, ..FitWhen::default() });
	changed
}

/// Whether `main`'s block `block` is one of omp's prompts (`omp.user`), which
/// [`View::marks`] reports.
fn is_prompt(block: &Node) -> bool {
	Props(block.props()).str("role") == Some("omp.user")
}

/// What the work fold ([`fold`]) and the thought chains ([`thoughts`]) read
/// of `main`'s block `block`, hashed: its kind and role; a tool's or card's
/// props; a message's children's kinds and whether they think, and the
/// thinking ones' props. Text streaming into a message leaves it be.
fn decor_sig(doc: &Document, block: &Node) -> u64 {
	let role = Props(block.props()).str("role").unwrap_or_default();
	let mut h = FxHasher::default();
	block.kind().as_str().hash(&mut h);
	role.hash(&mut h);
	match block.kind() {
		Kind::Tool | Kind::Card => block.version().hash(&mut h),
		Kind::Col if role.starts_with("omp.assistant") => {
			for kid in doc.children(block) {
				let thinking = Props(kid.props())
					.str("role")
					.is_some_and(|r| r.starts_with("omp.thinking"));
				kid.kind().as_str().hash(&mut h);
				thinking.hash(&mut h);
				if thinking {
					kid.id().hash(&mut h);
					kid.version().hash(&mut h);
				}
			}
		},
		_ => {},
	}
	h.finish()
}

/// Brings `main`'s block extents ([`Window::extents`]) up to date and
/// returns whether it virtualizes: it holds more than [`VIRTUAL_MIN`]
/// blocks or they add up to more than [`VIRTUAL_LINES`] lines. A block
/// keeps its laid-out extent by id whatever moves around it; one not laid
/// out yet stands in by its content rows ([`Wraps`]), counted again when
/// its content changes or a `rebuild` (a reflow) rewraps it. Takes
/// every block again after a change to `main`'s child list, else only
/// those stamped since the last call; sets `decor` when a block's
/// [`decor_sig`] changed (or all were taken).
fn windowed<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, rebuild: bool, decor: &mut bool) -> bool {
	let cols = cx.cols(cx.ui.node(cx.st.regions[0]).layout.width);
	let doc = cx.doc();
	let ids = node.children();
	let st = &mut *cx.st;
	let (line, gap) = (st.line, st.spacing.0);
	let stamp = |id: &str| doc.get(id).map_or(0, Node::subtree);
	let window = &mut st.window;
	let wraps = &mut window.wraps;
	let mut estimate = |id: &Arc<str>| {
		wraps
			.rows(doc, id, cols)
			.max(ESTIMATE_LINES)
			.mul_add(line, gap)
	};
	// A new child list (or a redraw of everything) takes every mark again.
	let fresh = st.force || window.version != node.version() || window.extents.len() != ids.len();
	if fresh {
		window
			.extents
			.sync(ids.iter().map(|id| (Arc::clone(id), stamp(id))), |_, id| estimate(id));
		window.sigs.clear();
		window.prompts.clear();
		for id in ids {
			let block = doc.get(id);
			window.sigs.push(block.map_or(0, |b| decor_sig(doc, b)));
			window.prompts.push(block.is_some_and(is_prompt));
		}
		*decor = true;
		window.version = node.version();
	} else if window.subtree != node.subtree() {
		// Stamps only grow: the blocks stamped past the last call are the
		// ones that changed since.
		let seen = window.subtree;
		for (i, id) in ids.iter().enumerate() {
			let Some(block) = doc.get(id).filter(|b| b.subtree() > seen) else {
				continue;
			};
			window
				.extents
				.restamp(&**id, block.subtree(), || estimate(id));
			let sig = decor_sig(doc, block);
			if window.sigs[i] != sig {
				window.sigs[i] = sig;
				*decor = true;
			}
			window.prompts[i] = is_prompt(block);
		}
	}
	if rebuild {
		// Rewrapped: what was never laid out is counted at the new width.
		for (i, id) in ids.iter().enumerate() {
			if !window.extents.measured(i) {
				window.extents.set_estimate_at(i, estimate(id));
			}
		}
	}
	if fresh {
		let extents = &window.extents;
		window.wraps.retain(|id| extents.index(id).is_some());
	}
	window.subtree = node.subtree();
	let total = window.total();
	// The sight reads the ruler as the extents now stand.
	st.publish();
	cx.env.viewport == Viewport::Hidden || ids.len() > VIRTUAL_MIN || total > line * VIRTUAL_LINES
}

/// Blocks' content as their wrapped-height estimates count it, by block id:
/// a reflow estimates the blocks never laid out at its new width from
/// these, reading a block's content again only once its `subtree` stamp
/// moved.
#[derive(Default)]
pub(crate) struct Wraps(FxHashMap<Arc<str>, Wrap>);

impl Wraps {
	/// The rows block `id`'s content takes wrapped at `cols` columns,
	/// roughly: the text, terminal lines and diff lines of its subtree. 0
	/// for a block not in `doc`.
	pub(crate) fn rows(&mut self, doc: &Document, id: &Arc<str>, cols: usize) -> f32 {
		let Some(block) = doc.get(id) else {
			return 0.0;
		};
		if let Some(wrap) = self.0.get_mut(&**id) {
			if wrap.stamp != block.subtree() {
				*wrap = Wrap::of(doc, block);
			}
			return wrap.rows(cols);
		}
		let wrap = Wrap::of(doc, block);
		let rows = wrap.rows(cols);
		self.0.insert(Arc::clone(id), wrap);
		rows
	}

	/// Forgets the blocks `keep` turns down.
	pub(crate) fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
		self.0.retain(|id, _| keep(id));
	}
}

/// One block's content counted for [`Wraps`]: the lines that wrap kept by
/// width, the rest as rows.
struct Wrap {
	/// The block's `subtree` stamp when counted.
	stamp: u64,
	/// Rows at any width an estimate wraps at (at least [`ESTIMATE_COLS`]):
	/// the lines no wider, terminal lines and diff hunk heads.
	fixed: usize,
	/// The cells of each line wider than [`ESTIMATE_COLS`].
	wide:  Vec<u32>,
}

impl Wrap {
	/// Counts `block`'s subtree ([`content_lines`]).
	fn of(doc: &Document, block: &Node) -> Self {
		let mut fixed = 0;
		let mut wide = Vec::new();
		content_lines(doc, block, |cells, filled| {
			if cells > ESTIMATE_COLS {
				wide.push(u32::try_from(cells).unwrap_or(u32::MAX));
			} else if cells > 0 || filled {
				fixed += 1;
			}
		});
		Self { stamp: block.subtree(), fixed, wide }
	}

	/// The rows it takes wrapped at `cols` columns.
	#[expect(clippy::cast_precision_loss, reason = "a row count")]
	fn rows(&self, cols: usize) -> f32 {
		debug_assert!(cols >= ESTIMATE_COLS, "estimates wrap at {ESTIMATE_COLS} columns or more");
		let wrapped: usize = self
			.wide
			.iter()
			.map(|&cells| (cells as usize).div_ceil(cols))
			.sum();
		(self.fixed + wrapped) as f32
	}
}

/// Walks the lines of `block`'s subtree as wrapped-height estimates count
/// them: its texts split at newlines, terminal lines (a row each) and diff
/// lines. `line` takes each line's cells (a wide character, CJK or emoji,
/// takes two) and whether it takes a row even when empty: every line but a
/// text's last.
fn content_lines(doc: &Document, block: &Node, line: impl FnMut(usize, bool)) {
	let mut lines = Lines { col: 0, line };
	let mut stack = vec![block];
	while let Some(node) = stack.pop() {
		match node.prop("text") {
			Some(Value::String(s)) => lines.text(s),
			Some(Value::Array(spans)) => {
				for span in spans {
					let text = match span {
						Value::String(s) => s.as_str(),
						Value::Object(o) => o.get("t").and_then(Value::as_str).unwrap_or_default(),
						_ => "",
					};
					lines.push(text);
				}
				lines.end();
			},
			_ => {},
		}
		if let Some(Value::Array(rows)) = node.prop("lines") {
			for _ in rows {
				(lines.line)(0, true);
			}
		}
		if let Some(Value::Array(hunks)) = node.prop("hunks") {
			// A diff's lines wrap: one row each at least.
			for hunk in hunks {
				(lines.line)(0, true);
				for diff_line in hunk
					.get("lines")
					.and_then(Value::as_array)
					.into_iter()
					.flatten()
				{
					let cells = diff_line
						.as_str()
						.map_or(0, stencil_textbuf::segment::width);
					(lines.line)(cells, true);
				}
			}
		}
		stack.extend(doc.children(node));
	}
}

/// The rows text `s` takes wrapped at `cols` columns, every line at least
/// one (a blank line stands in for the margin between Markdown blocks).
#[expect(clippy::cast_precision_loss, reason = "a row count")]
pub(crate) fn text_rows(s: &str, cols: usize) -> f32 {
	let mut rows = 0;
	let line = |cells: usize, filled: bool| {
		let wrapped = cells.div_ceil(cols);
		rows += if filled { wrapped.max(1) } else { wrapped };
	};
	Lines { col: 0, line }.text(s);
	rows as f32
}

/// Splits texts into lines for `line` ([`content_lines`]), the open line
/// carried across the runs of one text.
struct Lines<F> {
	/// Cells on the open line.
	col:  usize,
	/// Takes each line ended: its cells and whether it takes a row even
	/// when empty.
	line: F,
}

impl<F: FnMut(usize, bool)> Lines<F> {
	/// Adds `s` to the open line, ending a line at each newline.
	fn push(&mut self, s: &str) {
		for (i, piece) in s.split('\n').enumerate() {
			if i > 0 {
				(self.line)(self.col, true);
				self.col = 0;
			}
			self.col += stencil_textbuf::segment::width(piece);
		}
	}

	/// Ends the open line, which takes no row when empty.
	fn end(&mut self) {
		(self.line)(self.col, false);
		self.col = 0;
	}

	/// The lines of one text.
	fn text(&mut self, s: &str) {
		self.push(s);
		self.end();
	}
}

/// The blocks around a viewport `main` mounts ([`State::bands`]), as
/// (first, end) indices.
struct Bands {
	/// Those the viewport and an overscan of its height (at least 20
	/// lines) each way reach: the window holds at least these.
	need: (usize, usize),
	/// Within twice the overscan: a window picked again keeps those of its
	/// blocks.
	keep: (usize, usize),
	/// Within three times the overscan: a window holding the needed blocks
	/// stays as it is while it reaches no further.
	hold: (usize, usize),
}

impl State {
	/// How far past `viewport` `main` mounts once it painted (px): its
	/// height, at least 20 lines.
	fn overscan(&self, (top, bottom): (f32, f32)) -> f32 {
		(bottom - top).max(self.line * 20.0)
	}

	/// The [`Bands`] of `viewport` by the [`Window`]'s extents.
	fn bands(&self, viewport: (f32, f32)) -> Bands {
		let (top, bottom) = viewport;
		let over = self.overscan(viewport);
		let around = |n: f32| {
			self
				.window
				.band(n.mul_add(-over, top), n.mul_add(over, bottom))
		};
		Bands {
			need: around(if self.window.prefetched { 1.0 } else { 0.0 }),
			keep: around(2.0),
			hold: around(3.0),
		}
	}
}

/// Where `main`'s mounted blocks `kids` sit among its children `ids`
/// (from the first of them still there to the last, end exclusive);
/// `first` is where the first sat when mounted.
fn held(ids: &[Arc<str>], first: usize, kids: &[String]) -> Option<(usize, usize)> {
	let at = |id: &str, hint: usize| {
		if ids.get(hint).is_some_and(|b| **b == *id) {
			Some(hint)
		} else {
			ids.iter().position(|b| **b == *id)
		}
	};
	let start = kids
		.iter()
		.enumerate()
		.find_map(|(i, k)| at(k, first + i))?;
	let end = kids
		.iter()
		.enumerate()
		.rev()
		.find_map(|(i, k)| at(k, first + i))?;
	(start <= end).then_some((start, end + 1))
}

/// `main` virtualized: mounts the blocks near the viewport between two
/// spacers sized from the blocks' extents ([`windowed`]), and lists what
/// `main` should hold in `order` (the caller places it). True when a
/// spacer's height changed.
///
/// The window moves only when the viewport and its overscan leave it, or
/// it reaches past the [`Bands::hold`]: then it takes the blocks they reach
/// and keeps those mounted within the [`Bands::keep`], so a viewport
/// following a growing tail, a scroll within the window or heights
/// settling unmount nothing, and blocks left far behind go together.
fn sync_window<A: HasUi>(
	cx: &mut Cx<'_, A>,
	node: &Node,
	m: &mut Mounted,
	order: &mut Vec<NodeId>,
) -> bool {
	let viewport = cx.st.sight().unwrap_or((0.0, f32::MAX));
	let frames = cx.ui.painted_frames();
	let pending =
		cx.env.viewport != Viewport::Hidden && viewport.1 > viewport.0 && !cx.st.window.prefetched;
	let gap = cx.st.spacing.0;
	let ids = node.children();
	let Bands { need, keep, hold } = if cx.env.viewport == Viewport::Hidden {
		Bands { need: (0, 0), keep: (0, 0), hold: (0, 0) }
	} else {
		cx.st.bands(viewport)
	};
	let (first, last) = match held(ids, cx.st.window.first, &m.kids) {
		Some((f, l)) if f <= need.0 && need.1 <= l && hold.0 <= f && l <= hold.1 => (f, l),
		Some((f, l)) if f <= need.1 && need.0 <= l => {
			(f.min(need.0).max(keep.0), l.max(need.1).min(keep.1))
		},
		_ => need,
	};
	let space = cx.st.window.extents.span(first..last);
	let window = &ids[first..last];
	// The same blocks as last time (a scroll within them, a settled
	// measurement): nothing to unmount or list again.
	let same = m.kids.len() == window.len() && m.kids.iter().zip(window).all(|(a, b)| **a == **b);
	if !same {
		let live: FxHashSet<&str> = window.iter().map(|id| &**id).collect();
		for old in std::mem::take(&mut m.kids) {
			if !live.contains(old.as_str()) {
				release(cx.ui, cx.st, cx.surface.doc(), &old, node.id());
			}
		}
		m.kids.extend(window.iter().map(|id| id.to_string()));
	}
	cx.st.window.first = first;
	if pending && first < last {
		cx.st.window.first_paint.get_or_insert(frames);
		let now = cx.ui.now;
		cx.ui.wake_at(now);
	}
	let [pad_top, pad_bottom] = cx.st.pads;
	if space.above > 0.0 {
		order.push(pad_top);
	}
	for (index, id) in window.iter().enumerate() {
		let top = cx.st.window.ruler.top + cx.st.window.extents.top(first + index);
		let origin = cx.origin.replace(top);
		// A block `main` already listed at the last pick scrolls back into
		// the window rather than arriving: `.sf-back` skips its arrival
		// animations, which would fade in every block a scroll remounts.
		let back = !cx.st.nodes.contains_key(&**id) && cx.st.window.listed.contains(id);
		if let Some(el) = sync_node(cx, id) {
			if back {
				cx.ui.add_class(el, "sf-back");
			}
			order.push(el);
		}
		cx.origin = origin;
	}
	if cx.st.window.listed_at != node.version() {
		cx.st.window.listed_at = node.version();
		cx.st
			.window
			.listed
			.retain(|old| ids.iter().any(|id| id == old));
	}
	cx.st.window.listed.extend(window.iter().cloned());
	if space.below > 0.0 {
		order.push(pad_bottom);
	}
	// A spacer replaces the omitted blocks' extents minus its own gap.
	// Empty spacers stay detached so :first-child still names the first block.
	let mut moved = false;
	for (i, (pad, space)) in [(pad_top, space.above), (pad_bottom, space.below)]
		.into_iter()
		.enumerate()
	{
		let height = cx.st.css((space - gap).max(0.0));
		if cx.st.window.pads[i] != height {
			cx.st.window.pads[i] = height;
			cx.ui
				.set_style(pad, InlineStyle::new().with(Property::Height, height));
			moved = true;
		}
	}
	moved
}

/// Puts `els` under `slot` in order, moving only what is out of place;
/// anything else in `slot` is detached, except generated pseudo-elements,
/// text nodes (an `el`'s text, before its children), the view's own
/// `.sf-deco` elements (the work fold's heads, placed after) and
/// [`Ghost`]s, which stay where they are until their exit is over.
/// Elements move as by [`stencil_ui::Document::lift`]: one placed again by
/// the next update, here or under another slot, keeps its motion.
pub(crate) fn place<A: 'static>(ui: &mut Ui<A>, slot: NodeId, els: &[NodeId]) {
	let mut cur: Vec<NodeId> = ui
		.children(slot)
		.iter()
		.copied()
		.filter(|&c| {
			let node = ui.node(c);
			node.pseudo.is_none()
				&& !matches!(node.kind, NodeKind::Text(_))
				&& !ui.has_class(c, "sf-deco")
				&& !ui.has_class(c, "sf-ghost")
		})
		.collect();
	if cur == els {
		return;
	}
	for stale in cur.iter().copied().filter(|c| !els.contains(c)) {
		ui.lift(stale);
	}
	cur.retain(|c| els.contains(c));
	for (i, &el) in els.iter().enumerate() {
		if cur.get(i) == Some(&el) {
			continue;
		}
		ui.lift(el);
		ui.insert_before(slot, el, cur.get(i).copied());
		if let Some(at) = cur.iter().position(|&c| c == el) {
			cur.remove(at);
		}
		cur.insert(i, el);
	}
}

/// Reconciles `node`'s children into `slot`.
fn reconcile<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, slot: NodeId) {
	if crate::flow::reconcile(cx, node, m, slot) {
		return;
	}
	let ids = node.children();
	for old in std::mem::take(&mut m.kids) {
		if !ids.iter().any(|id| **id == *old) {
			release(cx.ui, cx.st, cx.surface.doc(), &old, node.id());
		}
	}
	if node.id() == "main" && cx.env.viewport != Viewport::All {
		let mut top = cx.st.window.ruler.top;
		let mut order = Vec::with_capacity(ids.len());
		m.kids.clear();
		for (index, id) in ids.iter().enumerate() {
			let origin = cx.origin.replace(top);
			if let Some(el) = cx.child(id) {
				order.push(el);
				m.kids.push(id.to_string());
			}
			cx.origin = origin;
			top += cx
				.st
				.window
				.ruler
				.children
				.get(index)
				.map_or(cx.st.line, |child| child.px);
		}
		place(cx.ui, slot, &order);
	} else {
		m.kids = cx.place_children(slot, ids);
	}
}

impl Mounted {
	/// A fresh record for `node`'s element `el`.
	fn new(node: &Node, el: NodeId) -> Self {
		Self {
			kind: node.kind(),
			tag: kinds::tag(node),
			children: kinds::children(node),
			el,
			slot: None,
			version: u64::MAX,
			subtree: u64::MAX,
			kids: Vec::new(),
			fit: None,
			caret: None,
			size: [0.0; 2],
			sight: None,
			handlers: false,
			drawn: 0,
			state: None,
		}
	}
}

/// Draws node `id` (see the module docs) and returns its element.
fn sync_node<A: HasUi>(cx: &mut Cx<'_, A>, id: &str) -> Option<NodeId> {
	let Some(node) = cx.doc().get(id) else {
		tracing::debug!(id = id, "unknown surface node");
		drop_node(cx.ui, cx.st, cx.surface.doc(), id);
		return None;
	};
	// Moved here from a parent that let go of it earlier in this sync.
	if !cx.st.orphans.is_empty()
		&& let Some(m) = cx.st.orphans.remove(id)
	{
		cx.st.nodes.insert(id.to_owned(), m);
	}
	let kind = node.kind();
	let drawn = cx.st.pass;
	if !cx.st.force
		&& let Some(m) = cx.st.nodes.get_mut(id)
		&& m.kind == kind
		&& m.subtree == node.subtree()
	{
		m.drawn = drawn;
		return Some(m.el);
	}
	let existing = cx.st.nodes.remove(id);
	let (tag, children) = (kinds::tag(node), kinds::children(node));
	let (mut m, first) = match existing {
		Some(m) if m.kind == kind && m.tag == tag && m.children == children => (m, false),
		old => {
			if let Some(old) = old {
				// The kind or the element (an `el`'s `tag`) changed under the
				// same id: start over.
				cx.st.nodes.insert(id.to_owned(), old);
				drop_node(cx.ui, cx.st, cx.surface.doc(), id);
			}
			let el = cx.ui.create(tag);
			cx.ui.add_class(el, "sf");
			cx.ui.add_class(el, &format!("sf-{}", kind.as_str()));
			cx.ui.set_attr(el, "data-id", id.to_owned());
			// Drawn again while its last element is still leaving: that exit
			// ends now, the new element in its room. A new dock child is
			// revealed once laid out, what it pushes up gliding ([`Flip`]).
			let took = revive(cx.ui, cx.st, id);
			if node.parent() == Some("dock") && cx.st.drawn.is_some() && !took {
				cx.st.arrivals.push(el);
				if cx.st.flip.is_none() {
					arm_flip(cx.ui, cx.st, None);
				}
			}
			(Mounted::new(node, el), true)
		},
	};
	let props = first || m.version != node.version() || cx.st.force;
	if props {
		common(cx, node, &mut m);
	}
	let pass = Pass { first, props };
	match children {
		Children::Slot => {
			if props {
				kinds::render(cx, node, &mut m, pass);
			}
			let slot = m.slot.unwrap_or(m.el);
			reconcile(cx, node, &mut m, slot);
			if matches!(kind, Kind::Col | Kind::Row) {
				// A stack showing nothing takes no room, gaps of its parent
				// included; an empty one that grows is a spacer and stays.
				let spacer =
					m.kids.is_empty() && Props(node.props()).num("grow").is_some_and(|g| g > 0.0);
				let void = !spacer
					&& !crate::flow::active(&m)
					&& m.kids.iter().all(|kid| {
						cx.st.nodes.get(kid).is_none_or(|k| {
							cx.ui.has_class(k.el, "sf-void") || cx.ui.has_class(k.el, "sf-hidden")
						})
					});
				cx.ui.toggle_class(m.el, "sf-void", void);
			}
		},
		Children::Own => {
			let old = std::mem::take(&mut m.kids);
			kinds::render(cx, node, &mut m, pass);
			for kid in old {
				if !m.kids.contains(&kid) {
					release(cx.ui, cx.st, cx.surface.doc(), &kid, id);
				}
			}
		},
		Children::None => {
			if props {
				kinds::render(cx, node, &mut m, pass);
			}
		},
	}
	if let Some(when) = m.fit {
		cx.st.fitter(id, when);
		if props || children != Children::None {
			cx.st.fits.push(id.to_owned());
		}
	} else {
		// The kind no longer fits (a list that stopped virtualizing).
		cx.st.fitters.remove(id);
	}
	m.version = node.version();
	m.subtree = node.subtree();
	m.drawn = drawn;
	let el = m.el;
	cx.st.nodes.insert(id.to_owned(), m);
	Some(el)
}

/// Lets go of drawn node `id`, which its parent `from` no longer draws.
/// Gone from the document, or still `from`'s child there (a window or a
/// rebuild leaving it out), it is dropped ([`drop_node`]). Moved to another
/// parent, it keeps its element, and so its state and motion: untouched
/// when that parent already drew it in this sync, else lifted out and kept
/// in [`State::orphans`] for that parent ([`sweep_orphans`] drops it if
/// none draws it).
pub(crate) fn release<A: 'static>(
	ui: &mut Ui<A>,
	st: &mut State,
	doc: &Document,
	id: &str,
	from: &str,
) {
	let moved = doc.get(id).is_some_and(|node| node.parent() != Some(from));
	if !moved {
		drop_node(ui, st, doc, id);
		return;
	}
	if st.nodes.get(id).is_none_or(|m| m.drawn == st.pass) {
		return;
	}
	let m = st.nodes.remove(id).expect("looked up");
	if ui.contains(m.el) {
		ui.lift(m.el);
	}
	st.orphans.insert(id.to_owned(), m);
}

/// Drops the orphans no parent drew in this sync ([`release`]).
fn sweep_orphans<A: HasUi>(cx: &mut Cx<'_, A>) {
	// Dropping an orphan can orphan the descendants moved out of it.
	while !cx.st.orphans.is_empty() {
		for (id, m) in std::mem::take(&mut cx.st.orphans) {
			cx.st.nodes.insert(id.clone(), m);
			drop_node(cx.ui, cx.st, cx.surface.doc(), &id);
		}
	}
}

/// Removes node `id`'s element and every drawn descendant's record; a
/// descendant moved elsewhere is let go of instead ([`release`]). A dock
/// element that declares an exit (`--sf-exit`, see [`Ghost`]) stays as a
/// ghost until it is over, its descendants' elements with it.
fn drop_node<A: 'static>(ui: &mut Ui<A>, st: &mut State, doc: &Document, id: &str) {
	let Some(mut m) = st.nodes.remove(id) else {
		return;
	};
	let outer = st.ghosting;
	let inside = outer.is_some_and(|g| ui.contains(m.el) && ui.ancestors(m.el).any(|a| a == g));
	let exit = if outer.is_none() {
		exit_ms(ui, st, m.el)
	} else {
		None
	};
	if exit.is_some() {
		st.ghosting = Some(m.el);
	}
	for kid in &m.kids {
		release(ui, st, doc, kid, id);
	}
	st.ghosting = outer;
	kinds::unmount(ui, st, doc.get(id).map(|_| id), &mut m);
	st.timers.remove(id);
	if m.kind == Kind::Agent {
		st.timers.remove(&kinds::work::sub_timer(id));
	}
	st.rates.remove(id);
	st.fitters.remove(id);
	st.actions.remove(id);
	if inside || st.regions.contains(&m.el) || !ui.contains(m.el) {
		return;
	}
	match exit {
		Some(ms) => ghost(ui, st, id, m.el, ms),
		None => ui.remove(m.el),
	}
}

/// A spring of `ms` plays out over this many times its duration (a smooth
/// spring has settled by then).
const SPRING_TAIL: f64 = 1.25;
/// How long a swapped text takes to narrow to a shorter one ([`swap_text`]),
/// as a smooth spring's duration (ms).
const SWAP_GLIDE_MS: f64 = 300.0;
/// Fits and ticks a [`Flip`] waits for the host to move `main` before it
/// lets go.
const FLIP_TRIES: u8 = 4;

/// An element still showing after what it drew left, for its exit: a
/// dropped dock node's ([`drop_node`]) or a part a kind lets go of
/// ([`State::linger`]: a label's old text). It is no drawn node: [`place`]
/// leaves it where it is, nothing looks it up by id, and [`View::tick`]
/// removes it once its time is up.
///
/// CSS decides which dock nodes leave this way, by custom properties
/// (times; unset or zero: none):
/// - `--sf-exit`: how long the exit takes. The element gets `.sf-ghost`, whose
///   rules play it, and `inert` and `aria-hidden` (no input, focus or
///   accessibility node); its `data-id` goes. It keeps its layout box
///   meanwhile, so nothing moves while it fades.
/// - `--sf-glide-out`: once it is gone, what its height held up glides down on
///   a smooth spring of this duration ([`Flip`]).
/// - `--sf-glide-in`: a new child of the dock takes its height at once and is
///   revealed upward on a smooth spring (`transform` and `clip-path`, its
///   layout box put), while what it pushed up glides there ([`glide_in`]).
///
/// Height changes are thus one step each: the host lays its pane out once,
/// and the motion is transforms alone (skill §6: measure, change, measure,
/// flip). Custom properties inherit: a role declaring them resets them below
/// it. Drawing the node again in a later sync ends its exit at once
/// ([`revive`]), so a turn that comes back mid-exit leaves no ghost.
struct Ghost {
	/// The node it drew; `None` for a kind's part.
	id:    Option<String>,
	/// The element.
	el:    NodeId,
	/// When it goes (document ms).
	until: f64,
	/// The sync ([`State::pass`]) it began in.
	pass:  u64,
	/// Its `--sf-glide-out`: how long what it held up glides once it goes.
	glide: Option<f64>,
}

/// A FLIP of `main` around a dock height change: where `main` showed before
/// it (viewport px), and the spring it glides from there to where the host
/// puts it once laid out ([`settle_flip`]).
#[derive(Clone, Copy)]
struct Flip {
	/// `main`'s top before the change, as shown (transforms included).
	from:  f32,
	/// The glide's spring duration (ms); `None` until an arrival's CSS says
	/// ([`glide_in`]).
	ms:    Option<f64>,
	/// Fits and ticks left to see `main` move.
	tries: u8,
}

/// Custom property `name` of `el` as a time in ms (`120ms`, `.3s`); `None`
/// unless set and positive.
fn var_ms<A: 'static>(ui: &Ui<A>, el: NodeId, name: &str) -> Option<f64> {
	let text = ui.node(el).style.computed.var(name)?.trim();
	let ms = match text.strip_suffix("ms") {
		Some(ms) => ms.trim().parse::<f64>().ok()?,
		None => text.strip_suffix('s')?.trim().parse::<f64>().ok()? * 1000.0,
	};
	(ms > 0.0).then_some(ms)
}

/// How long dropped `el` leaves for ([`Ghost`]): its `--sf-exit` when it is
/// laid out in the dock.
fn exit_ms<A: 'static>(ui: &Ui<A>, st: &State, el: NodeId) -> Option<f64> {
	if !ui.contains(el) || !ui.node(el).layout.has_box {
		return None;
	}
	let ms = var_ms(ui, el, "--sf-exit")?;
	ui.ancestors(el).any(|a| a == st.regions[1]).then_some(ms)
}

/// Turns dropped node `id`'s element `el` into a [`Ghost`] leaving over
/// `exit` ms.
fn ghost<A: 'static>(ui: &mut Ui<A>, st: &mut State, id: &str, el: NodeId, exit: f64) {
	let glide = var_ms(ui, el, "--sf-glide-out");
	ui.remove_attr(el, "data-id");
	ui.set_attr(el, "inert", "");
	ui.set_attr(el, "aria-hidden", "true");
	ui.add_class(el, "sf-ghost");
	let until = ui.now + exit;
	st.ghosts
		.push(Ghost { id: Some(id.to_owned()), el, until, pass: st.pass, glide });
}

/// Ends the exit of a [`Ghost`] of node `id` begun in an earlier sync (one
/// begun in this sync is the old element of a node drawn anew under its id,
/// its kind changed: it keeps leaving): removes it. True when it still took
/// room, which the new element takes over (no reveal, nothing moves).
fn revive<A: 'static>(ui: &mut Ui<A>, st: &mut State, id: &str) -> bool {
	let Some(at) = st
		.ghosts
		.iter()
		.position(|g| g.pass != st.pass && g.id.as_deref() == Some(id))
	else {
		return false;
	};
	let g = st.ghosts.swap_remove(at);
	if !ui.contains(g.el) {
		return false;
	}
	let took = ui.node(g.el).layout.has_box;
	ui.remove(g.el);
	took
}

/// Arms a [`Flip`] of `main` from where it shows now (the last layout, a
/// running flip included, which this one takes over).
fn arm_flip<A: 'static>(ui: &mut Ui<A>, st: &mut State, ms: Option<f64>) {
	let main = st.regions[0];
	let from = client_rect(ui, main).y;
	if let Some(anim) = st.flip_anim.take() {
		ui.anim_cancel(anim);
	}
	st.flip = Some(Flip { from, ms, tries: FLIP_TRIES });
}

/// Plays an armed [`Flip`] once the host has moved `main` (read from the
/// layout as it is, never forcing one): `main` slides from where it showed
/// to its new place on `transform` alone. True while it still waits.
fn settle_flip<A: 'static>(ui: &mut Ui<A>, st: &mut State) -> bool {
	let Some(mut flip) = st.flip.take() else {
		return false;
	};
	let Some(ms) = flip.ms else {
		return false;
	};
	let main = st.regions[0];
	let by = flip.from - client_rect(ui, main).y;
	if by.abs() < 0.5 {
		flip.tries = flip.tries.saturating_sub(1);
		st.flip = (flip.tries > 0).then_some(flip);
		return st.flip.is_some();
	}
	let still = ui.reduced_motion || ui.has_class(main, "sf-still");
	if !still {
		#[expect(clippy::cast_possible_truncation, reason = "a spring's duration in seconds")]
		let easing = TimingFunction::Spring { duration: (ms / 1000.0) as f32, bounce: 0.0 };
		st.flip_anim = Some(ui.animate(
			main,
			frames([
				Frame::new().set(Property::Transform, format!("translateY({}px)", st.css(by))),
				Frame::new().set(Property::Transform, "translateY(0px)"),
			]),
			timing(ms * SPRING_TAIL, easing, Fill::None),
		));
	}
	false
}

/// Removes the [`Ghost`]s whose time is up (or whose element went with its
/// parent), arming the glide of what one held up, and plays a [`Flip`] the
/// host's layout has made due; returns when the next is due (document ms).
fn reap<A: 'static>(ui: &mut Ui<A>, st: &mut State, now: f64) -> Option<f64> {
	let mut next: Option<f64> = None;
	let mut due = |t: f64| next = Some(next.map_or(t, |n: f64| n.min(t)));
	let mut gone = None;
	st.ghosts.retain(|g| {
		if !ui.contains(g.el) {
			return false;
		}
		if now >= g.until {
			if let Some(ms) = g.glide.filter(|_| ui.node(g.el).layout.has_box) {
				gone = Some(gone.map_or(ms, |m: f64| m.max(ms)));
			}
			ui.remove(g.el);
			return false;
		}
		due(g.until);
		true
	});
	// The removals are not laid out yet: `main` shows where it was, and what
	// they held up glides down from there.
	if gone.is_some() {
		arm_flip(ui, st, gone);
	}
	if settle_flip(ui, st) || st.flip.is_some() {
		due(now);
	}
	next
}

/// Reveals the dock's new children that declare `--sf-glide-in`, now laid
/// out, upward from their bottom edge (`clip-path` and `transform`, their
/// layout boxes put), and gives the [`Flip`] armed when they arrived its
/// spring, so what they pushed up glides there.
fn glide_in<A: HasUi>(cx: &mut Cx<'_, A>) {
	let mut ms = None;
	for el in std::mem::take(&mut cx.st.arrivals) {
		let ui = &mut *cx.ui;
		if !ui.contains(el) || !ui.node(el).layout.has_box {
			continue;
		}
		let Some(glide) = var_ms(ui, el, "--sf-glide-in") else {
			continue;
		};
		ms = Some(ms.map_or(glide, |m: f64| m.max(glide)));
		if ui.reduced_motion || ui.has_class(cx.st.regions[0], "sf-still") {
			continue;
		}
		let h = cx.st.css(ui.node(el).layout.height);
		#[expect(clippy::cast_possible_truncation, reason = "a spring's duration in seconds")]
		let easing = TimingFunction::Spring { duration: (glide / 1000.0) as f32, bounce: 0.0 };
		ui.animate(
			el,
			frames([
				Frame::new()
					.set(Property::Transform, format!("translateY({}px)", (h * 0.25).min(4.0)))
					.set(Property::ClipPath, "inset(100% 0px 0px 0px)"),
				Frame::new()
					.set(Property::Transform, "translateY(0px)")
					.set(Property::ClipPath, "inset(0% 0px 0px 0px)"),
			]),
			timing(glide * SPRING_TAIL, easing, Fill::None),
		);
	}
	match (&mut cx.st.flip, ms) {
		(Some(flip), Some(ms)) if flip.ms.is_none() => flip.ms = Some(ms),
		(Some(flip), None) if flip.ms.is_none() => cx.st.flip = None,
		_ => {},
	}
	settle_flip(cx.ui, cx.st);
}

/// Starts a text swap on `el` where its CSS sets `--sf-swap` (a time): its
/// children move into a `span.sf-was` laid over what the caller draws next,
/// and `.sf-swap-a`/`.sf-swap-b` flip, so the CSS plays the old text out and
/// the new one in (an animation restarts on its new name). A shorter new
/// text narrows `el` on a smooth spring of [`SWAP_GLIDE_MS`] rather than at
/// once, so what sits beside it glides. A swap still under way is cut
/// short. Returns the `span.sf-was` and how long it stays, for
/// [`State::linger`]; `None`, `el` untouched, where the CSS asks for no swap.
pub(crate) fn swap_text<A: 'static>(ui: &mut Ui<A>, el: NodeId) -> Option<(NodeId, f64)> {
	let ms = var_ms(ui, el, "--sf-swap")?;
	let node = ui.node(el);
	// Layout is in window px; the region's zoom (`--sf-zoom`) unzooms it.
	let zoom = node
		.style
		.computed
		.var("--sf-zoom")
		.and_then(|z| z.trim().parse::<f32>().ok())
		.filter(|z| *z > 0.0)
		.unwrap_or(1.0);
	let width = node.layout.width / zoom;
	let still = ui.reduced_motion || ui.ancestors(el).any(|a| ui.has_class(a, "sf-still"));
	if width > 0.0 && !still {
		#[expect(clippy::cast_possible_truncation, reason = "a spring's duration in seconds")]
		let easing =
			TimingFunction::Spring { duration: (SWAP_GLIDE_MS / 1000.0) as f32, bounce: 0.0 };
		ui.animate(
			el,
			frames([
				Frame::new().set(Property::MinWidth, format!("{width}px")),
				Frame::new().set(Property::MinWidth, "0px"),
			]),
			timing(SWAP_GLIDE_MS * SPRING_TAIL, easing, Fill::None),
		);
	}
	let was = ui.create(Tag::Span);
	ui.add_class(was, "sf-was");
	for kid in ui.children(el).to_vec() {
		if ui.node(kid).pseudo.is_some() {
			continue;
		}
		if ui.has_class(kid, "sf-was") {
			ui.remove(kid);
		} else {
			ui.lift(kid);
			ui.append(was, kid);
		}
	}
	ui.append(el, was);
	let a = ui.has_class(el, "sf-swap-a");
	ui.toggle_class(el, "sf-swap-a", !a);
	ui.toggle_class(el, "sf-swap-b", a);
	Some((was, ms))
}

impl State {
	/// Keeps `el`, a part of a drawn node its CSS plays out (a label's old
	/// text), for `ms` before removing it ([`Ghost`]).
	pub(crate) fn linger<A: 'static>(&mut self, ui: &mut Ui<A>, el: NodeId, ms: f64) {
		ui.set_attr(el, "aria-hidden", "true");
		self
			.ghosts
			.push(Ghost { id: None, el, until: ui.now + ms, pass: self.pass, glide: None });
	}
}

/// Sets or removes attribute `name`.
fn set_attr_opt<A: 'static>(ui: &mut Ui<A>, el: NodeId, name: &str, value: Option<&str>) {
	match value {
		Some(v) => ui.set_attr(el, name, v.to_owned()),
		None => ui.remove_attr(el, name),
	}
}

/// Applies the common props to `m.el`.
fn common<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let p = Props(node.props());
	let el = m.el;
	let ui = &mut *cx.ui;
	set_attr_opt(ui, el, "data-role", p.str("role"));
	set_attr_opt(ui, el, "data-tone", p.tone());
	set_attr_opt(ui, el, "data-mark", p.str("mark"));
	// Like an `href` span: ⌘-click opens it, and sheets can tell URLs from
	// paths (`[data-href^="http"]`).
	set_attr_opt(ui, el, "data-href", p.str("href"));
	set_attr_opt(ui, el, "title", p.str("title"));
	set_attr_opt(ui, el, "aria-label", p.str("aria"));
	ui.toggle_class(el, "sf-hidden", p.flag("hidden"));
	let mut style = InlineStyle::new();
	if let Some(g) = p.num("grow") {
		style = style.with(Property::FlexGrow, g);
	}
	if let Some(s) = p.num("shrink") {
		style = style.with(Property::FlexShrink, s);
	}
	match p.get("basis") {
		Some(Value::Number(n)) => {
			#[expect(clippy::cast_possible_truncation, reason = "a CSS percentage")]
			let pct = (n.as_f64().unwrap_or(0.0) * 100.0) as f32;
			style = style.with(Property::FlexBasis, Length::Percent(pct));
		},
		Some(Value::String(s)) if s == "content" => {
			style = style
				.with(Property::FlexBasis, Keyword::Auto)
				.with(Property::FlexShrink, 0.0);
		},
		_ => {},
	}
	for (prop, props) in [
		("min", [Property::MinWidth, Property::MinHeight]),
		("max", [Property::MaxWidth, Property::MaxHeight]),
	] {
		let Some(bounds) = p.obj(prop) else { continue };
		for (axis, property) in ["w", "h"].into_iter().zip(props) {
			// A status segment's `min.w` is how far its strip's fit lets it
			// truncate (the last one standing goes below it), not a floor.
			if node.kind() == Kind::Seg && prop == "min" && axis == "w" {
				continue;
			}
			if let Some(e) = bounds.get(axis).and_then(Extent::parse) {
				style = style.with_text(property, &e.css());
			}
		}
	}
	let clips = p
		.obj("max")
		.and_then(|max| max.get("h"))
		.and_then(Extent::parse)
		.is_some();
	ui.toggle_class(el, "sf-clip", clips);
	// Inline style is common-prop territory; kinds style children instead.
	ui.set_style(el, style);
	common_actions(cx, node, m);
}

/// Records `actions` and attaches the pointer handlers once.
fn common_actions<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let id = node.id().to_owned();
	let Some(a) = Props(node.props()).obj("actions") else {
		cx.st.actions.remove(&id);
		cx.ui.remove_class(m.el, "sf-act");
		return;
	};
	let actions = Actions {
		click:    a.str("click").map(str::to_owned),
		dblclick: a.str("dblclick").map(str::to_owned),
		menu:     a
			.arr("menu")
			.iter()
			.filter_map(Value::as_str)
			.map(str::to_owned)
			.collect(),
	};
	cx.ui
		.toggle_class(m.el, "sf-act", actions.click.is_some() || actions.dblclick.is_some());
	cx.st.actions.insert(id.clone(), actions);
	if m.handlers {
		return;
	}
	m.handlers = true;
	let (click_id, dbl_id, menu_id) = (id.clone(), id.clone(), id);
	cx.on(m.el, EventKind::Click, move |st, ui, ev| {
		let Some(act) = st.actions.get(&click_id).and_then(|a| a.click.clone()) else {
			return;
		};
		if st.link_click(ui, ev).is_some() || click_selected(ui) {
			return;
		}
		ev.stop();
		run_action(st, ui, &click_id, &act, ev);
	});
	cx.on(m.el, EventKind::DblClick, move |st, ui, ev| {
		let Some(act) = st.actions.get(&dbl_id).and_then(|a| a.dblclick.clone()) else {
			return;
		};
		ev.stop();
		run_action(st, ui, &dbl_id, &act, ev);
	});
	cx.on(m.el, EventKind::PointerDown, move |st, _ui, ev| {
		if ev.button != PointerButton::Secondary {
			return;
		}
		let Some(actions) = st.actions.get(&menu_id) else {
			return;
		};
		if actions.menu.is_empty() {
			return;
		}
		let mut items: Vec<MenuItem> = actions
			.menu
			.iter()
			.map(|act| MenuItem { act: act.clone(), label: label(act) })
			.collect();
		if !actions.menu.iter().any(|a| a == "copy") {
			items.push(MenuItem { act: "copy".into(), label: "Copy".into() });
		}
		ev.stop();
		st.out
			.push(Output::Menu { node: menu_id.clone(), x: ev.x, y: ev.y, items });
	});
}

/// Whether the click being handled ended a text selection.
///
/// The press began one and the drag extended it over text (or ⇧ extended
/// one). A plain press collapses any earlier selection, so a plain click
/// finds none. Such a click ends selecting (to copy), not a press of what it
/// lands on: heads stay folded or open and click actions do not run.
pub fn click_selected<A: 'static>(ui: &Ui<A>) -> bool {
	!stencil_ui::input::selection_text(ui).is_empty()
}

/// Runs a pointer action: `toggle` locally at once, the rest on the next
/// sync.
pub fn run_action<A: 'static>(st: &mut State, ui: &mut Ui<A>, id: &str, act: &str, ev: &Event) {
	if act == "toggle" {
		st.toggle(ui, id);
		return;
	}
	st.acts
		.push(Act { id: id.to_owned(), what: Do::Action(act.to_owned()), mods: ev.mods });
	st.dirty = true;
}

impl State {
	/// Runs node `id`'s click action as a click `ev` on its element would,
	/// for a deco standing in for it (the composer bar's merged effort
	/// glyph, [`crate::bar`]); false when it has none.
	pub(crate) fn click<A: 'static>(&mut self, ui: &mut Ui<A>, id: &str, ev: &Event) -> bool {
		let Some(act) = self.actions.get(id).and_then(|a| a.click.clone()) else {
			return false;
		};
		run_action(self, ui, id, &act, ev);
		true
	}

	/// The link click `ev` opens; `None` for other clicks. The regions open
	/// it, so handlers inside (click actions, list items) leave such clicks
	/// alone.
	///
	/// ⌘-click opens any link ([`stencil_termview::link_at`]: a node's
	/// `href` included). Under [`Env::plain_links`] a plain click opens an
	/// inline one (a markdown `a[href]` or `.ilink`, an `href` span, a file
	/// path in markdown) unless ⇧ is held or the click ended a text
	/// selection; a node's `href` (a tool card's) keeps to ⌘, since a plain
	/// click there folds or runs its action.
	pub fn link_click<A: 'static>(&self, ui: &Ui<A>, ev: &Event) -> Option<String> {
		if ev.mods.meta {
			return stencil_termview::link_at(ui, ev.target);
		}
		if !self.plain_links || ev.mods.shift || click_selected(ui) {
			return None;
		}
		let inline = ui.closest(ev.target, "a[href],.ilink,.sf-link")?;
		stencil_termview::link_at(ui, inline)
	}

	/// Whether a click with `mods` opens a link where one is (a mini
	/// terminal's URLs): ⌘, or no ⇧ under [`Env::plain_links`].
	pub const fn link_mods(&self, mods: Modifiers) -> bool {
		mods.meta || (self.plain_links && !mods.shift)
	}
}

/// A menu label for action id `act` (`open-file` → `Open file`).
fn label(act: &str) -> String {
	let words = act.replace(['-', '_'], " ");
	let mut chars = words.chars();
	chars
		.next()
		.map_or_default(|c| c.to_uppercase().chain(chars).collect())
}

/// Redraws the nodes whose focus changed (editors show their caret).
fn refocus<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let focus = cx.doc().focus().map(str::to_owned);
	if focus == cx.st.focus {
		return false;
	}
	let old = std::mem::replace(&mut cx.st.focus, focus.clone());
	for id in [old, focus].into_iter().flatten() {
		let Some(node) = cx.doc().get(&id) else {
			continue;
		};
		let Some(mut m) = cx.st.nodes.remove(&id) else {
			continue;
		};
		kinds::render(cx, node, &mut m, Pass { first: false, props: true });
		cx.st.nodes.insert(id, m);
	}
	true
}

/// Handles a new `reveal` request: lists scroll their own item; for a
/// node in `main`, a screen surface scrolls its own `main` and the host
/// scrolls the pane; a node in `dock` or `layer` (a sheet's section)
/// scrolls the containers it sits in, the pane staying put.
fn reveal<A: HasUi>(cx: &mut Cx<'_, A>) {
	let surface = cx.surface;
	let Some(r) = surface.reveal() else { return };
	if r.serial <= cx.st.reveal {
		return;
	}
	cx.st.reveal = r.serial;
	let doc = cx.doc();
	let (mut listed, mut in_main) = (false, false);
	let mut at = doc.get(&r.id).and_then(Node::parent);
	while let Some(parent) = at {
		let Some(node) = doc.get(parent) else { break };
		if !listed
			&& node.kind() == Kind::List
			&& let Some(mut m) = cx.st.nodes.remove(parent)
		{
			kinds::list::reveal(cx, node, &mut m, &r.id, r.at);
			cx.st.nodes.insert(parent.to_owned(), m);
			listed = true;
		}
		in_main |= parent == "main";
		at = node.parent();
	}
	let block = match r.at {
		RevealAt::Start => ScrollBlock::Start,
		RevealAt::End => ScrollBlock::End,
		RevealAt::Nearest => ScrollBlock::Nearest,
	};
	if !in_main {
		if let Some(el) = cx.st.nodes.get(&r.id).map(|m| m.el) {
			cx.ui.scroll_into_view(el, block);
		}
		return;
	}
	if surface.mode() == SurfaceMode::Screen {
		seek(cx, &r.id);
		cx.st.pin = Some((r.id.clone(), block, None));
		return;
	}
	cx.st
		.out
		.push(Output::Reveal { id: r.id.clone(), at: r.at });
}

/// Brings a screen surface's `reveal` node that `main`'s window left out
/// into it, so [`repin`] finds it drawn: the window is picked again around
/// its block's estimated place ([`State::estimate`]), a viewport above and
/// below, which holds what shows however the reveal aligns it. The host's
/// next viewport, at the scroll [`repin`] lands on, takes over from there.
fn seek<A: HasUi>(cx: &mut Cx<'_, A>, id: &str) {
	if cx.st.nodes.contains_key(id) {
		return;
	}
	let Some((top, h)) = cx.st.estimate(cx.doc(), id) else {
		return;
	};
	let view = cx.ui.client_size(cx.st.regions[0])[1];
	cx.st
		.set_sight(Viewport::Range { top: (top - view).max(0.0), bottom: top + h + view });
	cx.st.window.moved = true;
}

/// Handles a new `scroll` request, after the fits so heights are current:
/// moves the nearest scroll container at or above the node (an `ansi`
/// block that scrolls itself, a list, a picker pane, a screen surface's
/// `main`) by a line, a page less a line, or to an end. The scroll event it
/// queues lets a following `ansi` block unpin or, at the end, follow again.
/// An inline surface's `main` scrolls with the pane, which the program
/// doesn't drive.
fn scroll<A: HasUi>(cx: &mut Cx<'_, A>) {
	let request = cx.surface.scroll();
	let serial = request.map_or(0, |s| s.serial);
	let Some(handled) = cx.st.scroll.replace(serial) else {
		return;
	};
	let Some(s) = request.filter(|s| s.serial > handled) else {
		return;
	};
	// Key repeat between two syncs: every step since the last one handled.
	let steps = (s.serial - handled).min(s.steps);
	let (id, by) = (s.id.clone(), s.by);
	let Some(mut at) = cx.st.nodes.get(&id).map(|m| m.el) else {
		return;
	};
	let scroller = loop {
		let scrolls = matches!(
			cx.ui.node(at).style.computed.keyword(Property::OverflowY),
			Some(Keyword::Auto | Keyword::Scroll)
		);
		if scrolls && cx.ui.max_scroll(at)[1] > 0.5 {
			break at;
		}
		if cx.st.regions.contains(&at) {
			return;
		}
		match cx.ui.parent(at) {
			Some(parent) => at = parent,
			None => return,
		}
	};
	let [left, top] = cx.ui.node(scroller).scroll;
	let line = cx.st.css(cx.env.cell.1).max(1.0);
	let page = (cx.ui.client_size(scroller)[1] - line).max(line);
	#[expect(clippy::cast_precision_loss, reason = "a handful of key presses")]
	let steps = steps as f32;
	let to = match by {
		ScrollBy::LineUp => top - line * steps,
		ScrollBy::LineDown => top + line * steps,
		ScrollBy::PageUp => top - page * steps,
		ScrollBy::PageDown => top + page * steps,
		ScrollBy::Start => 0.0,
		ScrollBy::End => cx.ui.max_scroll(scroller)[1],
	};
	if scroller == cx.st.regions[0] {
		cx.st.pin = None;
	}
	cx.ui.scroll_to(scroller, left, to, ScrollBehavior::Instant);
}

/// Scrolls a screen surface's `main` to its pinned `reveal` node, after
/// the fits, on every sync: blocks above it keep settling to their
/// heights (fits, highlighting, images) after the first scroll. A scroll
/// the view didn't make (the wheel) unpins it.
fn repin<A: 'static>(ui: &mut Ui<A>, st: &mut State) {
	let Some((id, block, at)) = st.pin.take() else {
		return;
	};
	let main = st.regions[0];
	if at.is_some_and(|a| a != ui.node(main).scroll) {
		return;
	}
	let Some(el) = st.nodes.get(&id).map(|m| m.el) else {
		return;
	};
	ui.scroll_into_view(el, block);
	let now = ui.node(main).scroll;
	st.pin = Some((id, block, Some(now)));
}

/// Takes `main`'s spacing ([`spacing`]) and width from the layout as it
/// is; true when either changed since its extents were taken (a reflow:
/// [`windowed`] takes them all again).
fn respace<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let main = cx.st.regions[0];
	let spacing = spacing(cx.ui, main);
	let width = cx.ui.node(main).layout.width;
	let reflow = cx.st.spacing != spacing || cx.st.flow != width;
	// Extents laid out before a reflow stay the window's until their blocks
	// are laid out again ([`Extents::invalidate`]): estimates would window
	// `main` by guesses, unmounting the blocks on screen for a frame (they
	// fade back in with their arrival) on every width a split animates
	// through. Only the gap each extent includes is carried over exactly.
	if cx.st.flow != width {
		cx.st.window.extents.invalidate();
	}
	if cx.st.spacing.0 != spacing.0 {
		cx.st
			.window
			.extents
			.shift_measures(spacing.0 - cx.st.spacing.0);
	}
	cx.st.spacing = spacing;
	cx.st.window.ruler.top = spacing.1;
	cx.st.flow = width;
	reflow
}

/// `main`'s resolved row gap and content top (px), after layout.
fn spacing<A: 'static>(ui: &Ui<A>, main: NodeId) -> (f32, f32) {
	let main = ui.node(main);
	(main.style.computed.px(Property::RowGap, 0.0), main.layout.border[0] + main.layout.padding[0])
}

/// Runs pending fits; true only when they changed the rendered document.
fn fit_pass<A: HasUi>(cx: &mut Cx<'_, A>, viewport_moved: bool) -> bool {
	cx.ui.flush();
	let widths = cx.st.regions.map(|el| cx.ui.box_size(el)[0]);
	let resized = widths != cx.st.widths;
	cx.st.widths = widths;
	let mut due = std::mem::take(&mut cx.st.refit);
	due.append(&mut cx.st.fits);
	for (id, when) in &cx.st.fitters {
		// Taken on every pass, so a size is compared with the last one seen
		// even when another trigger runs the fit.
		let boxed = when.box_size
			&& cx.st.nodes.get_mut(id).is_some_and(|m| {
				let size = cx.ui.box_size(m.el);
				std::mem::replace(&mut m.size, size) != size
			});
		let scrolled = when.scroll
			&& cx
				.st
				.nodes
				.get(id)
				.map(|m| cx.visible_part(m.el))
				.is_some_and(|sight| {
					cx.st
						.nodes
						.get_mut(id)
						.is_some_and(|m| std::mem::replace(&mut m.sight, sight) != sight)
				});
		if boxed
			|| scrolled
			|| (resized && when.resize)
			|| (viewport_moved && when.scroll)
			|| when.always
		{
			due.push(id.clone());
		}
	}
	// Measure upon render: every window records its mounted items as laid
	// out in every pass, whatever else is due, so an item settling (an image
	// decoding, a figure drawing, a nested window filling in) moves its
	// extent the frame it happens; one that moved fits its window again.
	let windows: Vec<String> = cx
		.st
		.fitters
		.keys()
		.filter(|id| {
			cx.doc()
				.get(id)
				.is_some_and(|n| matches!(n.kind(), Kind::Col | Kind::Md | Kind::Code))
		})
		.cloned()
		.collect();
	for id in windows {
		let mut moved = false;
		with_mounted(cx, &id, |cx, node, m| moved = kinds::measure(cx, node, m));
		if moved {
			due.push(id);
		}
	}
	if cx.st.nodes.contains_key("main") {
		due.push(String::from("main"));
	}
	let before = cx.ui.generation();
	// Fits may queue more (a tail clamp moving the output in its body):
	// those run in this pass, so nothing paints for a layout already gone.
	// Rounds are capped against fits that keep queueing; the rest waits for
	// the next sync.
	for round in 0..FIT_ROUNDS {
		run_fits(cx, due);
		if round + 1 == FIT_ROUNDS || cx.st.refit.is_empty() {
			break;
		}
		due = std::mem::take(&mut cx.st.refit);
	}
	cx.ui.generation() != before
}

/// Fit rounds one [`fit_pass`] runs at most.
const FIT_ROUNDS: usize = 3;

/// Runs the fits of `due` once each, deepest first.
fn run_fits<A: HasUi>(cx: &mut Cx<'_, A>, mut due: Vec<String>) {
	let mut seen = FxHashSet::default();
	due.retain(|id| seen.insert(id.clone()));
	// Deepest first (stable, so siblings keep their queue order): a card
	// measures its body only after the output inside it rewrapped, whatever
	// order the fitters map yields on a resize.
	let doc = cx.doc();
	let mut due: Vec<(usize, String)> = due
		.into_iter()
		.map(|id| {
			let mut depth = 0_usize;
			let mut at = doc.get(&id).and_then(Node::parent);
			while let Some(parent) = at {
				depth += 1;
				at = doc.get(parent).and_then(Node::parent);
			}
			(depth, id)
		})
		.collect();
	due.sort_by_key(|(depth, _)| std::cmp::Reverse(*depth));
	for level in due.chunk_by(|a, b| a.0 == b.0) {
		// Siblings read one layout: restore natural sizes together, measure,
		// then apply their fits before any parent reads their new geometry.
		for (_, id) in level {
			with_mounted(cx, id, kinds::unfit);
		}
		cx.ui.flush();
		let mut settle = false;
		for (_, id) in level {
			if id == "main" {
				measure_main(cx);
				continue;
			}
			settle |= cx.doc().get(id).is_some_and(|n| {
				matches!(
					n.kind(),
					Kind::Ansi | Kind::Rows | Kind::Editor | Kind::Input | Kind::Code | Kind::List
				)
			}) || cx.st.runs.shows(cx.ui, id);
			with_mounted(cx, id, kinds::fit);
		}
		// Output windows and carets read the geometry their fits just wrote.
		if settle {
			cx.ui.flush();
			for (_, id) in level {
				with_mounted(cx, id, kinds::settle);
			}
		}
	}
}

/// Runs `f` on node `id` and its mounted state, when both exist.
pub(crate) fn with_mounted<A: HasUi>(
	cx: &mut Cx<'_, A>,
	id: &str,
	f: impl FnOnce(&mut Cx<'_, A>, &Node, &mut Mounted),
) {
	let Some(node) = cx.doc().get(id) else {
		return;
	};
	let Some(mut m) = cx.st.nodes.remove(id) else {
		return;
	};
	f(cx, node, &mut m);
	if let Some(when) = m.fit {
		cx.st.fitter(id, when);
	}
	cx.st.nodes.insert(id.to_owned(), m);
}

/// The space a laid-out transcript block or fold head occupies, including
/// its margins and following gap; hidden blocks contribute neither.
pub(crate) fn block_height<A: 'static>(ui: &Ui<A>, el: NodeId, gap: f32) -> f32 {
	block_space(ui, el, gap).0
}

/// [`block_height`] and the part of it after the block's box: its bottom
/// margin and the gap.
fn block_space<A: 'static>(ui: &Ui<A>, el: NodeId, gap: f32) -> (f32, f32) {
	let node = ui.node(el);
	if !node.layout.has_box {
		return (0.0, 0.0);
	}
	let width = ui.parent(el).map_or(0.0, |parent| {
		let layout = &ui.node(parent).layout;
		layout.width - layout.border[1] - layout.border[3] - layout.padding[1] - layout.padding[3]
	});
	let after = node.style.computed.px(Property::MarginBottom, width) + gap;
	let top = node.style.computed.px(Property::MarginTop, width);
	(node.layout.height + top + after, after)
}

/// Records the extents of `main`'s mounted blocks as laid out ([`Window`]):
/// what every later window places its spacers and the host its viewport by.
fn measure_main<A: HasUi>(cx: &mut Cx<'_, A>) {
	let Some(m) = cx.st.nodes.get("main") else {
		return;
	};
	let gap = cx.st.spacing.0;
	let first = cx.st.window.first;
	let mut changed = false;
	for id in &m.kids {
		let Some(node) = cx.st.nodes.get(id) else {
			continue;
		};
		// A folded block takes no room; a fold head counts toward the block
		// it heads.
		let (own, after) = block_space(cx.ui, node.el, gap);
		let px = own + fold::head_height(cx.ui, cx.st, id, gap);
		changed |= cx.st.window.extents.record(id.as_str(), px, after);
	}
	// The sight reads the ruler as the extents now stand.
	cx.st.publish();
	// New heights move the window only once the viewport and its overscan
	// reach past the blocks mounted (they settled shorter); without a
	// viewport `main` never windows, so they leave the mounted blocks be.
	if changed && let Some(viewport) = cx.st.sight() {
		let need = cx.st.bands(viewport).need;
		let kids = cx.st.nodes.get("main").map_or(0, |m| m.kids.len());
		cx.st.window.moved |= need.0 < first || first + kids < need.1;
	}
}
