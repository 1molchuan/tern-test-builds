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
//! windows of virtualized content (which also re-run when what their clip
//! viewport shows of them moves, or, for a sheet windowing its own
//! scroller, when its box changes size). Fits run deepest node first, so a card
//! clamps the body its children already fit; the texts at one depth share a
//! single layout (all shown whole, measured, then cut), so a resize lays out
//! once per depth rather than once per sibling. Output windows and carets
//! settle after the depth's geometry writes share a layout. A fit pass with
//! nothing due reads the layout and writes nothing; after one that changed
//! nothing, a fit is idle (it flushes no layout and reads no fitter) until
//! the surface document or what the view reads of the UI document changes
//! ([`State::fit_idle`]).
//!
//! `main` is an engine virtual container ([`stencil_ui::Document::sync_items`])
//! whose items are its blocks, keyed by id ([`Blocks`]): the engine keeps
//! each block's extent (laid out once mounted, else estimated from its
//! content rows, [`Wraps`]), picks the blocks `main`'s clip viewport
//! reaches after each layout and positions them by the persistent model. The
//! view mounts the blocks it wants ([`mount_main`]) as it syncs and fits. A
//! selection spanning the transcript keeps only the blocks holding its
//! ends mounted ([`stencil_ui::Document::set_items_copied`]), copying the
//! blocks between from the surface document
//! ([`stencil_ui::Document::set_item_text`]). A frame streaming into one
//! block restamps only the blocks stamped since the last sync. The host
//! holds its viewport's top on what shows there
//! ([`stencil_ui::Document::set_scroll_anchor`]: a box, or a block by its
//! slot), so blocks measured shorter or taller than estimated move the viewport
//! with what it shows rather than shift what it shows. Nested columns lay their
//! children out near the viewport after their first measurement
//! (`content-visibility: auto`, [`crate::flow`]).
//!
//! A host can have a shown view fill an empty `main` a few blocks a frame
//! ([`View::pace`]): a resumed session's transcript, or one the view never
//! showed, would otherwise mount, measure and lay out its whole window in
//! one frame. So does a view coming back into sight ([`View::returned`])
//! whose window moved off everything it holds (output arrived while it was
//! hidden). `main` stays transparent (`.sf-filling`) until the window holds
//! every block it wants, then fades in ([`Filling`]).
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
	cell::{Cell, RefCell},
	fmt::Write as _,
	hash::{Hash, Hasher},
	ops::Range,
	panic::{AssertUnwindSafe, catch_unwind},
	rc::Rc,
	sync::{
		Arc,
		atomic::{AtomicU64, Ordering},
	},
};

use serde_json::{Value, json};
use stencil_hash::{HashMap, HashSet};
use stencil_kit::motion::{Frame, frames, timing};
use stencil_markdown_view::OnImage;
use stencil_term::{
	Document, Kind, Node, ProgramFeatures, RevealAt, ScrollBy, Surface, SurfaceFont, SurfaceMode,
	Surfaces, surface::part,
};
use stencil_termview::{Docking, Mark};
use stencil_tern_icons::Icon;
use stencil_ui::{
	EditCommand, Event, EventKind, HasUi, HostText, InlineStyle, ItemsRevision, Modifiers, NodeId,
	NodeKind, PointerButton, SCOPE_ATTR, ScrollBehavior, ScrollBlock, Tag, Ui,
	anim::{AnimId, Fill},
	css::{Keyword, Length, Property, TimingFunction},
	gfx,
	input::Preedit,
	layout::PlacementEpoch,
};

use crate::{
	clock::{Format, Rate, Timers},
	find::{self, Hit},
	fold,
	kinds::{
		self, Children, chips,
		editing::{Motion, Op as EditOp, Sent as EditSent},
		editor::{Copied, Edited, Misspelling},
		run::{Ran, RunId, Shell},
	},
	props::{Extent, Props},
	text, thoughts,
};

/// The font size (px) the surface sheets are drawn for.
///
/// Tern's default, which its own pane sheets are drawn for too
/// (`--tn-zoom`), so a surface and a block beside it show the same px at the
/// same size. Each region is zoomed by `ui_font / DESIGN_FONT`
/// ([`Env::zoom`]), so every length the sheets set follows the interface's
/// font size, while text at `--sf-fs` keeps the terminal's ([`Env::font`]).
pub const DESIGN_FONT: f32 = 13.0;
/// The text line height (CSS px, zoomed like every region length) of a sans
/// region (`o` `font:"sans"`, class `sf-sans`): `--sf-lh` there, as the
/// `400 13px/18px` base text of `surface.css` draws it.
pub const SANS_LINE: f32 = 18.0;
/// The [`Env::tab_width`] hosts start from (Tern's default).
pub const TAB_WIDTH: u8 = 3;
/// Least height assumed for a `main` block never measured, in lines.
const ESTIMATE_LINES: f32 = 3.0;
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

/// What the host knows of the program besides where it works ([`Env::tags`]):
/// chips in the dock's composer bar after the place ([`sync_tags`],
/// `.sf-tags`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tags<'a> {
	/// The named omp profile the program runs under (`omp --profile work`),
	/// as omp's terminal status line tags its brand (`π-work`). Empty: the
	/// default profile, no chip.
	pub profile: &'a str,
	/// The pull request of the branch the program works on: a chip that
	/// opens it.
	pub pull:    Option<Pull<'a>>,
}

/// A pull request ([`Tags::pull`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pull<'a> {
	/// Its number (`#123`).
	pub number: u64,
	/// Its page, which a click opens.
	pub url:    &'a str,
	/// Its title, for the tooltip; empty when unknown.
	pub title:  &'a str,
}

/// [`Tags`] as drawn, for the next ones to compare with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Tagged {
	profile: String,
	pull:    Option<(u64, String, String)>,
}

impl Tagged {
	/// Whether these are what `tags` would draw.
	fn holds(&self, tags: Tags<'_>) -> bool {
		self.profile == tags.profile
			&& match (&self.pull, tags.pull) {
				(Some((n, url, title)), Some(p)) => *n == p.number && url == p.url && title == p.title,
				(None, None) => true,
				_ => false,
			}
	}

	/// Takes `tags`, reusing the strings' buffers.
	fn set(&mut self, tags: Tags<'_>) {
		tags.profile.clone_into(&mut self.profile);
		self.pull = tags
			.pull
			.map(|p| (p.number, p.url.to_owned(), p.title.to_owned()));
	}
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
#[derive(Clone)]
pub struct Env<'a, A: 'static> {
	/// The screen's surfaces: blobs and the clock.
	pub surfaces:          &'a Surfaces,
	/// Dark theme.
	pub dark:              bool,
	/// Reduce Motion (Tern's setting or the system's): static spinners and
	/// no shimmer; timers still tick.
	pub reduce_motion:     bool,
	/// The terminal's font size (px): the text at `--sf-fs`, on the
	/// terminal's cell.
	pub font:              f32,
	/// The host's interface font size (px): what the regions zoom by
	/// ([`Env::zoom`]), as the host's own sheets do.
	pub ui_font:           f32,
	/// The terminal's cell (w, h) in px.
	pub cell:              (f32, f32),
	/// The terminal face's own advance (px) at `font`, which the host's Cell
	/// width adjusted into `cell.0` (`cell.0` when unadjusted): machine text
	/// spaces its letters by the difference (`--sf-ls`) to keep to the cells.
	pub advance:           f32,
	/// Document time (ms, `ui.now`).
	pub now:               f64,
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
	/// Tern's "Tab width" setting: columns per tab stop in `code` and `diff`
	/// blocks and Markdown code (`--sf-tab` on the regions); diffs draw their
	/// indent guides by it.
	pub tab_width:         u8,
	/// Tern's "Fold tool calls" setting: runs of tool calls and thoughts in
	/// `main` fold under one "Worked · …" head ([`crate::fold`]), in every
	/// chat style; off (the default), every block shows.
	pub fold_work:         bool,
	/// Tern's "Expand thoughts" setting: thoughts (sections whose chat part
	/// is `thought`, [`is_thought`]) never fold, whatever their `collapsed` prop
	/// says ([`Cx::held_open`]); `.sf-thoughts-open` on the regions drops a
	/// finished thought's head and sets its text flush with the answer, the
	/// live one keeping its spinner and timer. Off (the default), they fold as
	/// the program says.
	pub expand_thoughts:   bool,
	/// Tern's "Wrap code" setting: `code` blocks without a `wrap` of their
	/// own and Markdown fences wrap long lines at the block's width
	/// (`.sf-wrap-code` on the regions) instead of scrolling sideways. A
	/// program's explicit `wrap` wins.
	pub wrap_code:         bool,
	/// Tern's "Chat style": how a transcript reads (the regions' `sf-chat-*`
	/// class; `omp-chat-*.css` draw each). Command blocks take none.
	pub chat:              Chat,
	/// The host pane is the one being typed in (its tab's focus).
	/// Unfocused (`.sf-unfocused` on the regions), carets hold steady and,
	/// with [`Env::fold_unfocused`], the composer folds.
	pub focused:           bool,
	/// Tern's "Keep composer open" setting, inverted: unfocused
	/// ([`Env::focused`] false), the dock's composer folds to one row — the
	/// caption, a preview of any unsent draft, and the usage — giving its
	/// room to the transcript (`.sf-folded` on the regions, [`sync_fold`]).
	/// Off, an unfocused composer stays open.
	pub fold_unfocused:    bool,
	/// The host window has keyboard focus. Blurred (`.sf-blurred` on the
	/// regions), carets hold steady and stop waking frames to blink.
	pub window_focused:    bool,
	/// The host is a phone shell (Tern's `html.tn-phone`): touch-sized rows,
	/// sheets, and taps that apply at once.
	pub phone:             bool,
	/// What the host calls the program (omp's session name, else its
	/// command): the folded composer's caption ([`fold`]'s sibling deco,
	/// `.sf-caption`). Empty: none.
	pub caption:           &'a str,
	/// Where the program works, as the host names it: a chip in the dock's
	/// composer bar ([`sync_place`], `.sf-place`).
	pub place:             Place<'a>,
	/// What else the host knows of the program (its omp profile, its
	/// branch's pull request): chips in the composer bar after the place
	/// ([`sync_tags`], `.sf-tags`).
	pub tags:              Tags<'a>,
	/// Tern's "Spine width": how wide the Spine chat style's column runs
	/// (`.sf-spine-wide`, `.sf-spine-full` on the regions); other styles keep
	/// their own measure.
	pub spine_width:       SpineWidth,
	/// Tern's "omp settings" choice: a program's settings page in `layer`
	/// (omp's `/settings`) opens as a window centered over the pane on a dim
	/// backdrop (`.sf-prefs.sf-window`), the pane's content staying whole
	/// under it; off, a sheet docked at the pane's right edge that the
	/// content narrows beside ([`View::aside`]).
	pub settings_window:   bool,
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
	/// The host's Markdown images (kit's [`OnImage`]): an `md` node
	/// resolves the sources of its `![alt](src)` images through it — a
	/// path, `file://`, `data:` or an address — and the host decodes them
	/// off the UI thread, answering [`Picture::Loading`] until the pixels
	/// are uploaded. `None`: every image shows its chip.
	///
	/// [`Picture::Loading`]: stencil_markdown_view::Picture::Loading
	pub images:            Option<OnImage<A>>,
	/// What the host's images have drawn from: a version the host bumps
	/// when an image lands ([`Env::images`]). A view that sees a new one
	/// asks its `md` images for their pixels again
	/// ([`kinds::md::arrived`]).
	pub images_version:    u64,
	/// The host can attach to the program's prompt (a phone's or tablet's
	/// photos, camera and files; a picture pasted as an image to a program
	/// that reads pastes, as omp does): the dock's composer bar leads with
	/// a + button ([`sync_attach`], [`Output::Attach`]).
	pub attach:            bool,
}

impl<A: 'static> Env<'_, A> {
	/// The regions' CSS `zoom`: the interface's font size over
	/// [`DESIGN_FONT`].
	pub fn zoom(&self) -> f32 {
		self.ui_font.max(1.0) / DESIGN_FONT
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

	/// The band the transcript fades out across at its end (px): it runs on
	/// under the dock, behind the rows floating over the composer (HUD,
	/// queue, working row), down to the composer's column ([`View::floor`])
	/// or, under a floating composer card, past it ([`Self::docking`]),
	/// instead of ending at a hard edge above the dock. This style's sheet
	/// keeps that band clear at the dock's top (its `.sf-dock` padding) for
	/// a dock with nothing over the composer. `None`: the transcript ends
	/// at the dock (Console's flush prompt line).
	pub const fn underlap(self) -> Option<f32> {
		match self {
			Self::Reader => Some(24.0),
			Self::Spine => Some(20.0),
			Self::Console => None,
		}
	}

	/// How this style's dock sits in the pane: the Reader's composer card
	/// floats clear of its edges, the scrollbar and the transcript running
	/// on beside and under it to the pane's bottom, and waits in the pane's
	/// middle while nothing is said yet ([`View::slot`]); the other docks lie
	/// flush across it.
	pub const fn docking(self) -> Docking {
		match self {
			Self::Reader => Docking::Floating,
			Self::Spine | Self::Console => Docking::Flush,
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

/// How wide Spine's column runs ([`Env::spine_width`]): the transcript, its
/// rail and the composer's text keep to it, centered in the pane.
#[derive(
	Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum SpineWidth {
	/// A 920px column, its prose on a 760px measure.
	#[default]
	Standard,
	/// A 1240px column, its prose on a 1080px measure.
	Wide,
	/// The pane's whole width, the prose with it.
	Full,
}

impl SpineWidth {
	/// Every width, in the picker's order.
	pub const ALL: [Self; 3] = [Self::Standard, Self::Wide, Self::Full];

	/// The name users see.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Standard => "Standard",
			Self::Wide => "Wide",
			Self::Full => "Full width",
		}
	}

	/// The class Spine's regions carry for it; none for the standard column.
	const fn class(self) -> Option<&'static str> {
		match self {
			Self::Standard => None,
			Self::Wide => Some("sf-spine-wide"),
			Self::Full => Some("sf-spine-full"),
		}
	}
}

/// What the view hands the host ([`View::take`]).
#[derive(Clone, Debug, PartialEq)]
pub enum Output {
	/// A TSP event for the program (`Screen::surface_event`), `sf` set.
	Event(Value),
	/// Text the user typed into a field that kept it while the program could
	/// not read input (`typeahead`), to send the program as typed
	/// (`Terminal::write`) now that it can.
	Typed(String),
	/// Press Escape for the program, as the keyboard would: a press on the
	/// backdrop of a panel that closes on a click outside it (an omp
	/// report sheet such as `/context`, [`kinds::overlay`]), which the
	/// program closes on Escape.
	Escape,
	/// Press these keys for the program, in order, as the keyboard would:
	/// a touch control standing in for keys the program reads (the phone's
	/// rewind steppers and branch pills).
	Press(Vec<stencil_term::Key>),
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
		/// The row of `node` it is for (a `table` row's id), handed back with
		/// the choice.
		item:  Option<String>,
		/// Viewport x (CSS px).
		x:     f32,
		/// Viewport y (CSS px).
		y:     f32,
		/// The node's (or row's) `menu` actions, then Copy.
		items: Vec<MenuItem>,
	},
	/// Show the focused field's text menu at viewport (`x`, `y`): a finger
	/// held still in that `editor` or `input` and lifted, or held on the
	/// dock's composer around it ([`composer_hold`]). The host offers
	/// Paste, and Cut, Copy and Select All as [`View::accepts`] takes them
	/// (native editing over a selection, text to select), in place of its
	/// own context menu.
	FieldMenu {
		/// Viewport x (CSS px).
		x: f32,
		/// Viewport y (CSS px).
		y: f32,
	},
	/// Scroll the pane so node `id` shows ([`View::offset`]), or the part
	/// `span` of it.
	Reveal {
		/// The node.
		id:   String,
		/// The part to show, `(top, height)` px down the node's box (a row
		/// of a table drawing only the rows near the viewport); `None`: all
		/// of it.
		span: Option<(f32, f32)>,
		/// Where it should land.
		at:   RevealAt,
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
	/// Show an `md` node's image large (a click on its drawn picture): the
	/// host resolves `src` as it did through [`Env::images`].
	Image {
		/// Its source as written.
		src:  String,
		/// What it is called: its alt text, else its file name.
		name: String,
	},
	/// Show this mermaid diagram large, to pan and zoom (its figure's
	/// Open, or a click on its drawing).
	Diagram(String),
	/// Show this SVG figure large, to pan and zoom (a click on its drawing).
	Figure {
		/// A standalone SVG drawn as the figure shows
		/// ([`stencil_diagram_view::figure::to_svg`]).
		svg:    String,
		/// The fence's source, which a viewer may show beside the drawing.
		source: String,
	},
	/// A click on a 3D model figure's drawing (`figure.m3d`, kit markdown's
	/// model fence embed): `figure` is its element, whose fence the host's
	/// model renderer knows (`stencil_model::fence_source`). A host whose
	/// inline models take no input (a phone, where a drag scrolls the
	/// transcript) shows the model large; others leave it be.
	Model {
		/// The `figure.m3d` element.
		figure: NodeId,
	},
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
		/// The folder to run it in as its `md` node names it (its `cwd`
		/// prop, as written: `~` and a relative path are the host's to
		/// resolve); `None`: where the program works.
		cwd:   Option<String>,
	},
	/// Attach to the prompt: the composer bar's + ([`Env::attach`]). The
	/// host offers where from (a phone's photos, its camera, its files)
	/// in a menu at the button and hands the program what is chosen: a
	/// picture as a pasted image, a file by its path.
	Attach {
		/// The + button, which the host's menu opens from.
		anchor: NodeId,
	},
	/// Interrupt run `id` (its Stop): what it started gets SIGINT, and is
	/// killed if it does not end soon.
	Stop(RunId),
	/// Run `id`'s code block left the document while it runs: end it; the
	/// view takes no more reports of it.
	Forget(RunId),
	/// Show file `path` in a media viewer mounted as a child of `el`, the
	/// `media` node `node`'s empty slot ([`kinds::viewer`]): sent when the
	/// node mounts and again whenever `path`, `rev` or `link` change, the
	/// viewer already mounted showing the new file.
	Media {
		/// The `media` node.
		node: String,
		/// Its slot (`div.sf-media`), where the viewer mounts.
		el:   NodeId,
		/// The file: absolute, or relative to the program's working
		/// directory.
		path: String,
		/// Show the git object `<rev>:<path in its repository>` instead of
		/// the file on disk (`HEAD`, a sha, `:0` for the index).
		rev:  Option<String>,
		/// Viewers of one surface with the same `link` pan and zoom
		/// together.
		link: Option<String>,
	},
	/// The slot of `media` node `node` went (removed, virtualized away, its
	/// view unmounted): drop the viewer mounted for it. Sent exactly once
	/// per [`Output::Media`] mount; a remount sends [`Output::Media`] again.
	Unmedia {
		/// The `media` node.
		node: String,
	},
	/// A drawing failure replaced the view by its crashed page. The page
	/// takes no keys by itself (a transcript's leaves them at the prompt): a
	/// host whose pane it fills gives them to its runner
	/// ([`View::focus_crash`]).
	Crashed,
	/// Play this haptic: a touch control the view draws was pressed, lifted
	/// or crossed a threshold ([`crate::haptic`]); hosts without an actuator
	/// drop it.
	Haptic(crate::Haptic),
	/// Show this file (a path or `file://` URL) in the host's file browser
	/// (Tern's phone: its Files page at the file's folder, the file marked):
	/// a tool card's Show in Files ([`crate::hold`]).
	ShowInFiles(String),
	/// A full-screen page ([`crate::page`]) opened or closed: a host whose
	/// chrome names the way back (Tern's phone: `‹ Chat`) refreshes it
	/// ([`View::page_open`]).
	Paged,
	/// Engage typing in this pane: unfold the composer and raise the
	/// keyboard (the hold menu's Edit & resend, [`crate::hold`]); hosts
	/// without a soft keyboard focus the composer.
	Compose,
	/// Read file `path` (absolute, a `file://` URL, or relative to the
	/// program's working directory, on the machine the program runs on)
	/// whole as text and hand it back under `id` ([`View::file_read`]). A
	/// kind asks with [`State::read_file`] and takes the answer with
	/// [`State::take_read`] on a later sync.
	ReadFile {
		/// The request.
		id:   ReadId,
		/// The file.
		path: String,
	},
}

/// A file read asked of the host ([`Output::ReadFile`]). Unique in the
/// process, so readers in several views never take each other's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ReadId(u64);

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

/// One context-menu entry (also the `menu` kind's rows): an `actions.menu`
/// string or item object ([`parse_menu`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MenuItem {
	/// The action id ([`View::menu_chosen`] takes it back); empty for a
	/// separator or header.
	pub act:      String,
	/// Its label (a header's title).
	pub label:    String,
	/// What the row is.
	pub row:      MenuRow,
	/// Leading icon name ([`crate::icons::named`]).
	pub icon:     Option<String>,
	/// Shortcut key names, drawn at the right (`["cmd", "L"]`).
	pub keys:     Vec<String>,
	/// A second line under the label (a rich row).
	pub detail:   Option<String>,
	/// A check item's state (`Some` makes it one).
	pub checked:  Option<bool>,
	/// The radio group a check item belongs to (drawn as a dot; choosing it
	/// unchecks the group's others).
	pub radio:    Option<String>,
	/// Disabled: `Some("")`, or `Some(reason)` (its tooltip).
	pub disabled: Option<String>,
	/// A destructive action.
	pub danger:   bool,
	/// Its submenu.
	pub items:    Vec<Self>,
}

/// What a [`MenuItem`] is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MenuRow {
	/// A choosable row.
	#[default]
	Item,
	/// A line between groups (`"-"`).
	Separator,
	/// A dim section title (`{"header": "…"}`).
	Header,
}

impl MenuItem {
	/// A plain item: action `act` labeled `label`.
	pub fn new(act: impl Into<String>, label: impl Into<String>) -> Self {
		Self { act: act.into(), label: label.into(), ..Self::default() }
	}

	/// Whether a click can choose it (an enabled item without a submenu).
	pub fn choosable(&self) -> bool {
		self.row == MenuRow::Item && self.disabled.is_none() && self.items.is_empty()
	}
}

/// Reads menu entries.
///
/// `"-"` is a separator, any other string an action id
/// (labeled from it), `{"header": "…"}` a section title, and an item object
/// `{id, label?, icon?, keys?, detail?, checked?, radio?, disabled?, danger?,
/// items?}`; anything else is skipped.
pub fn parse_menu(items: &[Value]) -> Vec<MenuItem> {
	items.iter().filter_map(parse_menu_item).collect()
}

/// One entry of [`parse_menu`].
fn parse_menu_item(v: &Value) -> Option<MenuItem> {
	match v {
		Value::String(s) if s == "-" => {
			Some(MenuItem { row: MenuRow::Separator, ..MenuItem::default() })
		},
		Value::String(s) => Some(MenuItem::new(s.clone(), label(s))),
		Value::Object(o) => {
			if o.get("separator").and_then(Value::as_bool) == Some(true) {
				return Some(MenuItem { row: MenuRow::Separator, ..MenuItem::default() });
			}
			let p = Props(o);
			if let Some(h) = p.str("header") {
				return Some(MenuItem {
					row: MenuRow::Header,
					label: h.to_owned(),
					..MenuItem::default()
				});
			}
			let act = p.str("id").or_else(|| p.str("act"))?.to_owned();
			let radio = p.str("radio").map(str::to_owned);
			let checked = match o.get("checked") {
				Some(Value::Bool(b)) => Some(*b),
				_ if radio.is_some() => Some(false),
				_ => None,
			};
			Some(MenuItem {
				label: p.str("label").map_or_else(|| label(&act), str::to_owned),
				icon: p.str("icon").map(str::to_owned),
				keys: match o.get("keys") {
					Some(Value::String(k)) => vec![k.clone()],
					_ => p
						.arr("keys")
						.iter()
						.filter_map(Value::as_str)
						.map(str::to_owned)
						.collect(),
				},
				detail: p.str("detail").map(str::to_owned),
				checked,
				radio,
				disabled: match o.get("disabled") {
					Some(Value::Bool(true)) => Some(String::new()),
					Some(Value::String(r)) => Some(r.clone()),
					_ => None,
				},
				danger: p.flag("danger"),
				items: parse_menu(p.arr("items")),
				row: MenuRow::Item,
				act,
			})
		},
		_ => None,
	}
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
	pub figure:   Option<(String, stencil_diagram_view::figure::Palette)>,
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
	st:     Rc<RefCell<State>>,
	/// A failed view's Reload button requests a fresh mount at the next entry.
	reload: Rc<Cell<bool>>,
	/// The crashed page while the view is failed ([`View::fail`]).
	crash:  Option<Crashed>,
}

/// A failed view's crashed page ([`notice`]).
struct Crashed {
	/// The page, in `main`.
	page: NodeId,
	/// Its runner.
	game: crate::dino::Dino,
	/// Why it failed (the page's details line).
	why:  String,
}

/// Additional triggers for a kind's fit, besides its own render and changes
/// to layout geometry or laid-out availability anywhere in its DOM subtree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FitWhen {
	/// When the region's width changed.
	pub resize:   bool,
	/// When the visible interval changed, including nested scrolling.
	pub scroll:   bool,
	/// On every fit pass (overlays following anchors).
	pub always:   bool,
	/// When any of the view's dock or layer regions laid out (a tray whose
	/// tier and context line follow the pane's height and the composer's box,
	/// without running on steady frames when nothing in the dock or layer
	/// moved).
	pub regions:  bool,
	/// When this engine virtual container the kind mounts rows into wants
	/// other items than it holds, or its items' extents moved
	/// ([`stencil_ui::Document::items_revision`]): rows following the clip
	/// viewport without a fit on every pass.
	pub items:    Option<NodeId>,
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

	/// The identity of part `part` of this node (a `message`'s reaction chip),
	/// for local state kept per part.
	pub fn part(&self, part: &str) -> LocalKey<'static> {
		LocalKey {
			parent: self
				.parent
				.as_ref()
				.map(|parent| Cow::Owned(parent.to_string())),
			value:  Cow::Owned(format!("{}\u{1f}{part}", self.value)),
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

/// Whether `node` is a thought: its chat part is `thought` ([`part::chat`]).
pub fn is_thought(node: &Node) -> bool {
	part::chat(node) == Some(part::Chat::Thought)
}

/// Whether `node` is a thought the program hides: one streaming
/// ([`part::live`]) that it sends `collapsed`, as omp does only while its
/// thinking blocks are hidden (a finished hidden thought is not sent at all).
fn hidden_thought(node: &Node) -> bool {
	is_thought(node) && part::live(node) && Props(node.props()).flag("collapsed")
}

/// Boolean view state, with keyed siblings separate from unkeyed node ids.
#[derive(Default)]
pub struct LocalState {
	/// State of keyed nodes, grouped by parent id.
	keyed: HashMap<String, HashMap<String, bool>>,
	/// State of nodes without a `key`.
	ids:   HashMap<String, bool>,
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
	pub kind:         Kind,
	/// Its element's tag ([`kinds::tag`]): another one remounts the node.
	pub tag:          Tag,
	/// How it draws its children ([`kinds::children`]): another way remounts
	/// the node.
	pub children:     Children,
	/// The node's element.
	pub el:           NodeId,
	/// Where container kinds put their children (default: `el`).
	pub slot:         Option<NodeId>,
	/// The `version` drawn.
	pub version:      u64,
	/// The `subtree` stamp drawn.
	pub subtree:      u64,
	/// Children drawn, in order.
	pub kids:         Vec<String>,
	/// When the kind's fit runs (see [`FitWhen`]); `None`: never.
	pub fit:          Option<FitWhen>,
	/// Editors: the caret element (IME placement, `{caret}` anchors).
	pub caret:        Option<NodeId>,
	/// Its element's box size when a fit pass last took it
	/// ([`FitWhen::box_size`]).
	size:             [f32; 2],
	/// The visible interval a scroll-dependent fitter last fitted to, else
	/// last read by a fit pass ([`stencil_ui::Document::visible_part`]).
	sight:            Option<[f32; 2]>,
	/// Its [`FitWhen::items`] container's items revision when a fit pass
	/// last took it.
	items:            Option<ItemsRevision>,
	/// Subtree layout revision consumed by the last completed fit.
	layout:           u64,
	/// Dock and layer layout revisions consumed by the last completed fit
	/// ([`FitWhen::regions`]).
	region_rev:       [u64; 2],
	/// Whether the pointer handlers of `actions` are attached.
	handlers:         bool,
	/// Whether the pointer handlers of a `drag` container are attached
	/// ([`crate::drag`]).
	pub(crate) drags: bool,
	/// The [`State::pass`] that last drew it.
	drawn:            u64,
	/// Kind-specific state.
	pub state:        Option<Box<dyn Any>>,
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

	/// Whether nothing `when` has a fit pass run this node's fit for moved
	/// since the last pass took it ([`fit_pass`]): its subtree's layout, its
	/// box's size, what its clip viewports show of it, its rows' extents.
	/// Reads the layout as last flushed and takes nothing.
	fn fitted<A: 'static>(&self, ui: &Ui<A>, regions: [NodeId; 3], when: FitWhen) -> bool {
		ui.layout_revision(self.el) == self.layout
			&& (!when.regions
				|| [ui.layout_revision(regions[1]), ui.layout_revision(regions[2])] == self.region_rev)
			&& (!when.box_size || {
				let gfx::Size { w, h } = ui.box_size(self.el);
				self.size == [w, h]
			})
			&& (!when.scroll || self.sight == fit_sight(ui, self.el))
			&& when
				.items
				.is_none_or(|c| self.items == ui.items_revision(c))
	}
}

/// A pointer action waiting for the document (resolved in the next sync).
struct Act {
	/// The node.
	id:   String,
	/// The row of the node it acts on (a `table` row's id): the event names
	/// it as `item`.
	item: Option<String>,
	/// What it does.
	what: Do,
	/// The modifiers held.
	mods: Modifiers,
}

/// What an [`Act`] does.
enum Do {
	/// Runs this action (`toggle`, `copy`, `open`, `zoom`, `select`,
	/// `activate` or custom).
	Action(String),
	/// Reports a control the user flipped ([`kinds::el::changed`]).
	Flip,
	/// Copies a thought's text ([`crate::thoughts::text`]): its Copy button.
	CopyThought,
}

/// A node's `actions` prop.
#[derive(Clone, Debug, Default)]
struct Actions {
	/// Primary click.
	click:    Option<String>,
	/// Double click.
	dblclick: Option<String>,
	/// Context-menu entries.
	menu:     Vec<MenuItem>,
}

/// The composer bar's model and effort chips as last drawn, which an open
/// ask shows read-only in the bar's absence ([`sync_ask_bar`]).
#[derive(Clone, Default, PartialEq)]
struct BarChips {
	/// The model chip's icon name (its first `icon`).
	icon:   String,
	/// The model chip's text.
	model:  String,
	/// The session's thinking level ([`kinds::effort::session`]).
	level:  String,
	/// The effort chip's text.
	effort: String,
}

/// The read-only copy of the bar's chips in an open ask, as drawn
/// ([`sync_ask_bar`]).
struct AskBar {
	/// `div.sf-ask-bar`.
	el:    NodeId,
	/// What it shows.
	shown: BarChips,
	/// Its effort glyph.
	glyph: kinds::effort::Glyph,
}

/// The folded composer's caption as drawn ([`sync_caption`]).
struct Caption {
	/// `div.sf-caption`.
	el:     NodeId,
	/// The name it shows ([`Env::caption`]).
	name:   String,
	/// The draft preview it shows ([`draft`]).
	draft:  String,
	/// The composer's editor, which a click on the caption focuses.
	editor: Option<String>,
}

/// Everything the view keeps between syncs, shared with its handlers.
pub struct State {
	/// The surface's wire id (`sf` of events).
	pub sf:                 String,
	/// The `o` role the regions carry as `data-surface`.
	role:                   Option<String>,
	/// The program's `hello` name (`omp`, `hermes`) the regions carry as
	/// `data-app`, so chat sheets can brand an agent's transcript.
	app:                    Option<String>,
	/// `.sf-main`, `.sf-dock`, `.sf-layer`.
	pub regions:            [NodeId; 3],
	/// The folded composer's caption deco, while it is drawn.
	caption:                Option<Caption>,
	/// omp's subagents on the phone ([`crate::agents`]).
	pub(crate) agents:      crate::agents::Agents,
	/// The program's mark leading the composer bar ([`sync_brand`]), while
	/// drawn, and the app it was drawn for.
	brand:                  Option<(NodeId, String)>,
	/// The composer bar's + button ([`sync_attach`]), while drawn.
	attach:                 Option<NodeId>,
	/// The directory chip in the composer bar ([`sync_place`]), while
	/// drawn, and the place it shows.
	place:                  Option<(NodeId, Placed)>,
	/// The tag chips in the composer bar ([`sync_tags`]), while drawn, and
	/// the tags they show.
	tags:                   Option<(NodeId, Tagged)>,
	/// The transcript shows only its opening ([`opening`]) in a chat style
	/// whose composer floats, the live inline surface's (`.sf-fresh` on the
	/// regions): the composer waits in the pane's middle ([`View::slot`]).
	fresh:                  bool,
	/// The composer's place in the opening's welcome card ([`sync_slot`]),
	/// while drawn.
	slot:                   Option<NodeId>,
	/// The composer bar's chips as last read ([`sync_ask_bar`]), and the
	/// bar's subtree stamp they were read at.
	bar_chips:              (Option<u64>, BarChips),
	/// Their copy in an open ask ([`sync_ask_bar`]), while drawn.
	ask_bar:                Option<AskBar>,
	/// What gave way in the composer bar at its last fit ([`crate::bar`]).
	pub(crate) bar:         crate::bar::Bar,
	/// The phone's rewind controls ([`crate::rewind`]), while drawn.
	pub(crate) rewind:      crate::rewind::Rewind,
	/// The dock's tray node, while drawn ([`crate::tray`]).
	pub(crate) tray:        Option<String>,
	/// The regions tell the tray of presses outside it ([`crate::tray`]).
	pub(crate) tray_hooked: bool,
	/// [`Env::phone`] at the last sync: long presses open the hold menu.
	pub(crate) phone:       bool,
	/// A long press waiting for the next sync to open its hold menu
	/// ([`crate::hold`]).
	pub(crate) press:       Option<crate::hold::Press>,
	/// The open hold menu.
	pub(crate) hold:        Option<crate::hold::Hold>,
	/// The `drag` containers and `drop` targets, the drag under way and the
	/// drop waiting for the program ([`crate::drag`]).
	pub(crate) drag:        crate::drag::Drags,
	/// The open full-screen page ([`crate::page`]).
	pub(crate) page:        Option<crate::page::Page>,
	/// File texts the host read ([`View::file_read`]), or why not, waiting
	/// for the kind that asked ([`State::take_read`]).
	reads:                  HashMap<ReadId, Result<String, String>>,
	/// The composer is folded ([`Env::focused`] was false last sync).
	folded:                 bool,
	/// The composer's text rows' heights when last measured open (px), to
	/// unfold back to.
	fold_h:                 HashMap<NodeId, f32>,
	/// Height motions, canceled when focus changes again before they land.
	fold_anims:             HashMap<NodeId, AnimId>,
	/// New unfocused rows measured at the frame's first layout, then folded.
	fold_due:               Vec<NodeId>,
	/// When the unfold under way lands (document ms): its caps come off at
	/// the first sync or timer after it.
	unfold_end:             Option<f64>,
	/// Drawn nodes by id.
	pub nodes:              HashMap<String, Mounted>,
	/// Drawn nodes whose parent let go of them while the document still
	/// holds them elsewhere ([`release`]): kept, element and all, for the
	/// parent they moved to; dropped when the sync ends undrawn.
	orphans:                HashMap<String, Mounted>,
	/// Elements still showing after what they drew left ([`Ghost`]).
	ghosts:                 Vec<Ghost>,
	/// While [`drop_node`] lets go of a ghost's subtree: the ghost's
	/// element, which its descendants' elements leave with.
	ghosting:               Option<NodeId>,
	/// While [`drop_node`] lets go of a removed element's subtree: that
	/// element, whose removal takes its descendants' elements with it.
	removing:               Option<NodeId>,
	/// [`Env::visible`] at the last sync. Out of sight, a host lays the view
	/// out only for a picture of it (a thumbnail, a parked pane's face), so
	/// what comes to the dock or leaves it does so at once
	/// ([`State::motionless`]).
	visible:                bool,
	/// New dock children to reveal once laid out ([`glide_in`]).
	arrivals:               Vec<NodeId>,
	/// A glide of `main` waiting for the host to move it ([`Flip`]).
	flip:                   Option<Flip>,
	/// The glide of `main` under way ([`settle_flip`]).
	flip_anim:              Option<AnimId>,
	/// Layout transitions ([`crate::transition`]).
	pub(crate) transitions: crate::transition::Transitions,
	/// Counts the syncs that walked the document ([`Mounted::drawn`]).
	pass:                   u64,
	/// Shared raster uploads, retained briefly while blocks are virtualized.
	pub(crate) images:      kinds::media::ImageCache,
	/// [`Surfaces::blob_version`] the images were drawn with: a blob that
	/// came since may be one a drawn image waits for
	/// ([`kinds::media::arrived`]).
	blob_version:           u64,
	/// [`Env::images_version`] the `md` images were drawn with: one the
	/// host landed since may be what a drawn image waits for
	/// ([`kinds::md::arrived`]).
	images_version:         u64,
	/// The runs of `md` nodes' shell code blocks, whether drawn or not.
	pub(crate) runs:        kinds::run::Runs,
	/// The toasts shown, by node id, whether a window has their node
	/// mounted or not: what each showed (a remount shows it again only when
	/// it changed meanwhile) and its notice still up, kept over the dock
	/// ([`kinds::chrome::lift`]) and taken down with its node
	/// ([`kinds::chrome::prune`]).
	pub(crate) toasts:      HashMap<String, kinds::chrome::Toasted>,
	/// A copy of a view shown elsewhere ([`View::mount_copy`]): it shows no
	/// toasts, which the view it copies shows once.
	pub(crate) copy:        bool,
	/// Queued output.
	pub out:                Vec<Output>,
	/// DOM changed outside a sync (local toggles); the next sync reports it.
	pub dirty:              bool,
	/// Local collapse state by sibling-scoped `key` (else id): survives
	/// rebuilds with new ids under the same parent.
	pub collapsed:          LocalState,
	/// Local Native/Raw choice by sibling-scoped `key` (else id): true
	/// shows the raw output.
	pub raw:                LocalState,
	/// Local checked state by sibling-scoped `key` (else id), until the
	/// program changes the control ([`kinds::el`]).
	pub checks:             LocalState,
	/// Pane fractions the user dragged a `split` to, by sibling-scoped
	/// `key` (else id), until the program changes its `sizes`
	/// ([`kinds::split`]).
	pub splits:             HashMap<String, Vec<f32>>,
	/// [`Surface::listens`] at the last sync: controls flip only then.
	pub(crate) listens:     bool,
	/// The regions' scope token ([`SCOPE_ATTR`]), which the program's
	/// stylesheets are confined below.
	pub(crate) scope:       String,
	/// [`Surface::sheets_version`] installed.
	sheets_version:         u64,
	/// The program stylesheets installed, in cascade order: each name and a
	/// hash of its CSS.
	sheets:                 Vec<(String, u64)>,
	/// Mounted running `elapsed` timers: element and clock.
	pub timers:             Timers,
	/// `elapsed` nodes a kind shows in another format than the one sent
	/// (`kinds::motion::reformat`), by node id.
	pub(crate) formats:     HashMap<String, Format>,
	/// Mounted `rate` values: element, easing, unit and whether the text
	/// of its settled value is written (a tick then skips it).
	pub rates:              HashMap<String, (NodeId, Rate, String, bool)>,
	/// Streaming `md` nodes typing out, by id ([`kinds::md::pace`]).
	pub(crate) typing:      HashMap<String, kinds::md::Typing>,
	/// The `web` nodes' pages: which are live, which has the keyboard
	/// ([`kinds::web`]).
	pub(crate) webs:        kinds::web::Webs,
	/// Nodes whose fit must run next sync (local changes).
	pub refit:              Vec<String>,
	/// Pointer actions waiting for the document.
	acts:                   Vec<Act>,
	/// `actions` of nodes that have them.
	actions:                HashMap<String, Actions>,
	/// Fits due in this pass, children before parents.
	fits:                   Vec<String>,
	/// Nodes whose fit follows width, viewport, their rows' window or every
	/// pass.
	fitters:                HashMap<String, FitWhen>,
	/// Nodes with a `max.h` bound, whose cut [`clip_fades`] shows.
	clips:                  HashSet<String>,
	/// Region widths at the last fit.
	widths:                 [f32; 3],
	/// The regions' layout revisions when the last fit pass left every
	/// fitter but its `refit` fitted to the layout; `None` once a fitter is
	/// registered or changed since.
	fit_layout:             Option<[u64; 3]>,
	/// Document placement epoch when the last fit pass read every scroll
	/// fitter's `visible_part` (`None` until taken or once a fitter changes).
	fit_placement:          Option<PlacementEpoch>,
	/// `main`'s width its extents were last taken at ([`respace`]).
	flow:                   f32,
	/// `main`: resolved row gap and content top, in px.
	spacing:                (f32, f32),
	/// `main`: the work fold's heads by their run's first block
	/// ([`crate::fold`]).
	pub folds:              HashMap<String, fold::Head>,
	/// `main`: chains of consecutive thoughts by their lead section
	/// ([`crate::thoughts`]).
	pub thoughts:           HashMap<String, thoughts::Chain>,
	/// Last `reveal` serial handled.
	reveal:                 u64,
	/// Last `scroll` serial handled; `None` until the first sync, which
	/// takes a request made before this view existed as handled.
	scroll:                 Option<u64>,
	/// A screen surface's last `reveal` while its node waits to be drawn
	/// ([`repin`]): the node and where it lands.
	pin:                    Option<(String, ScrollBlock)>,
	/// Focused node drawn.
	pub focus:              Option<String>,
	/// The focus moved to a node since the last fit, which brings it into
	/// view ([`reveal_focus`]).
	focus_moved:            bool,
	/// The editor drawing the host's IME composition ([`View::compose`]).
	composing:              Option<String>,
	/// The editor whose caret and selection the host's text interaction
	/// draws ([`View::host_text`]).
	hosted:                 Option<String>,
	/// [`Env::native_editing`] at the last sync, for a program that applies
	/// `edit` events.
	pub native_edit:        bool,
	/// The events the program applies beyond the core set.
	features:               ProgramFeatures,
	/// [`Env::plain_links`] at the last sync.
	plain_links:            bool,
	/// [`Env::run_code`] the DOM was drawn with.
	run_code:               bool,
	/// [`Env::native_output`] the DOM was drawn with.
	native_output:          bool,
	/// The host find's current match ([`View::set_hit`]).
	pub(crate) hit:         Option<find::Found>,
	/// Font, interface font, cell and advance (1/100 px) the DOM was drawn
	/// with.
	look:                   (u32, u32, u32, u32, u32),
	/// Whether the next pass re-renders every node (look changed).
	pub(crate) force:       bool,
	/// [`Env::split_diffs`] the DOM was drawn with.
	split_diffs:            bool,
	/// [`Env::tab_width`] the DOM was drawn with.
	tab_width:              u8,
	/// [`Env::fold_work`] the DOM was drawn with.
	fold_work:              bool,
	/// [`Env::expand_thoughts`] the DOM was drawn with.
	expand_thoughts:        bool,
	/// [`Env::wrap_code`] the DOM was drawn with.
	wrap_code:              bool,
	/// [`Env::markdown_composer`] the DOM was drawn with.
	markdown:               bool,
	/// [`Env::chat`] the DOM was drawn with.
	chat:                   Chat,
	/// [`Env::spine_width`] the DOM was drawn with.
	spine_width:            SpineWidth,
	/// [`Env::settings_window`] the DOM was drawn with.
	settings_window:        bool,
	/// The terminal's line height (px): the grid the mono kinds draw on.
	/// Region text lines are [`Self::line_css`].
	pub line:               f32,
	/// The regions are sans (`o` `font:"sans"`, class `sf-sans`): base text
	/// in the UI face on [`SANS_LINE`] lines, machine kinds still mono.
	pub sans:               bool,
	/// The regions' zoom ([`Env::zoom`]). Measured lengths are window px; a
	/// length written into a region's styles is divided by it ([`Self::css`]),
	/// and the sheets' px constants mirrored in code are multiplied by it.
	pub zoom:               f32,
	/// The prompts [`View::marks`] last reported.
	prompts:                Vec<Prompt>,
	/// What the last full sync drew from (`None` before the first): while
	/// it holds and nothing local is pending, a sync is idle
	/// ([`State::idle`]).
	drawn:                  Option<Drawn>,
	/// The document version drawn before the latest change a sync drew
	/// (`None` until a sync follows the first): see [`State::arrived`].
	since:                  Option<u64>,
	/// `main`'s blocks, kept in step with the document ([`Blocks`]).
	blocks:                 Blocks,
	/// `layer` holds a `prefs` page ([`View::aside`]), as of the last sync
	/// that drew `layer`; never on a phone, where it is a full-width sheet.
	aside:                  bool,
	/// The host paces `main`'s first fill ([`View::pace`]).
	paced:                  bool,
	/// The paced first fill under way ([`Filling`]).
	fill:                   Option<Filling>,
	/// The view comes back into sight ([`View::returned`]), until the end
	/// of its next fit.
	back:                   bool,
	/// The engine virtual containers in the regions ([`State::track_items`]).
	tracked:                HashSet<NodeId>,
	/// What the last [`View::fit`] left ([`Settled`]), when it changed
	/// nothing in the UI document (else `None`): while it holds and nothing
	/// local waits, a fit is idle ([`State::fit_idle`]).
	settled:                Option<Settled>,
	/// The dock's composer and its bar as last found ([`composer_node`]).
	composer:               RefCell<ComposerIds>,
	/// The hosts of hover cards and the card shown ([`crate::hovercard`]).
	pub(crate) hover:       crate::hovercard::Hover,
	/// A panic while drawing ([`View::isolated`]).
	fault:                  Fault,
}

/// A panic of a [`View`]'s drawing code: the view, not the app, fails.
#[derive(Debug, Default)]
enum Fault {
	#[default]
	None,
	/// A DOM handler ([`Cx::on`]) panicked with this message: the next entry
	/// point fails the view.
	Pending(String),
	/// The view shows its crashed page in place of the document
	/// ([`View::fail`]); `told` once an entry point reported the change.
	Shown { told: bool },
}

thread_local! {
	/// How many isolated calls ([`catch`]) this thread is inside of.
	static ISOLATING: Cell<u32> = const { Cell::new(0) };
}

/// Whether this thread is running a [`View`]'s drawing code: a panic now
/// fails that view alone ([`View::sync`]), so a host's panic hook need not
/// tell the user the app stopped.
pub fn isolating() -> bool {
	ISOLATING.get() > 0
}

/// Runs `f` with the view state and the DOM once document time has
/// advanced `ms` past now (a kind's deadline, [`Ui::after`]), unless the
/// view failed meanwhile; a panic in it fails the view, as one in a
/// handler does ([`Cx::on`]). The kind cancels the timer it gets back when
/// the node goes ([`Ui::cancel_timer`]).
pub(crate) fn after<A: HasUi>(
	ui: &mut Ui<A>,
	rc: &Rc<RefCell<State>>,
	ms: f64,
	f: impl FnOnce(&mut State, &mut Ui<A>) + 'static,
) -> stencil_ui::TimerId {
	let rc = Rc::clone(rc);
	ui.after(ms, move |app: &mut A| {
		let Ok(mut st) = rc.try_borrow_mut() else {
			return;
		};
		if !matches!(st.fault, Fault::None) {
			return;
		}
		// The view fails at its next entry point, which a frame runs.
		if let Err(why) = catch(|| f(&mut st, app.ui())) {
			st.fault = Fault::Pending(why);
			let ui = app.ui();
			let now = ui.now;
			ui.wake_at(now);
		}
	})
}

/// Runs `f`, counted by [`isolating`]; `Err` with the panic's message.
fn catch<T>(f: impl FnOnce() -> T) -> Result<T, String> {
	ISOLATING.update(|n| n + 1);
	let caught = catch_unwind(AssertUnwindSafe(f));
	ISOLATING.update(|n| n.saturating_sub(1));
	caught.map_err(|payload| {
		payload
			.downcast_ref::<String>()
			.map(String::as_str)
			.or_else(|| payload.downcast_ref::<&str>().copied())
			.unwrap_or("(not a string)")
			.to_owned()
	})
}

/// The ids of the dock's composer column and its bar, found at a dock
/// `subtree` stamp: nothing at or below the dock (a role, a child list)
/// changes without moving it, so they stand until it moves.
#[derive(Default)]
struct ComposerIds {
	/// The dock's subtree stamp they were found at; `None`: never found.
	at:  Option<u64>,
	/// The composer column ([`composer_node`]).
	col: Option<Box<str>>,
	/// Its bar ([`composer_bar`]).
	bar: Option<Box<str>>,
}

/// What a full [`View::sync`] drew from besides the inputs [`State`] diffs
/// itself (look, the redrawing settings).
struct Drawn {
	/// The document's version ([`Document::version`]): any node, the focus
	/// and the `reveal` and `scroll` requests.
	doc:     u64,
	/// Command output (no chat skin, [`is_output`]).
	output:  bool,
	/// [`Env::reduce_motion`], [`Env::visible`], [`Env::focused`],
	/// [`Env::window_focused`], [`Env::sized_headings`],
	/// [`Env::fold_unfocused`], [`Env::attach`] and [`Env::settings_window`].
	flags:   [bool; 8],
	/// [`Env::caption`].
	caption: String,
	/// [`Env::place`].
	place:   Placed,
	/// [`Env::tags`].
	tags:    Tagged,
}

impl Drawn {
	/// [`Drawn::flags`] of `env`.
	const fn flags<A: 'static>(env: &Env<'_, A>) -> [bool; 8] {
		[
			env.reduce_motion,
			env.visible,
			env.focused,
			env.window_focused,
			env.sized_headings,
			env.fold_unfocused,
			env.attach,
			env.settings_window,
		]
	}

	/// Whether `surface` and `env` are what was drawn.
	fn holds<A: 'static>(&self, surface: &Surface, env: &Env<'_, A>) -> bool {
		self.doc == surface.doc().version()
			&& self.output == is_output(surface)
			&& self.flags == Self::flags(env)
			&& self.caption == env.caption
			&& self.place.holds(env.place)
			&& self.tags.holds(env.tags)
	}

	/// Records `surface` and `env` as drawn into `slot`.
	fn record<A: 'static>(slot: &mut Option<Self>, surface: &Surface, env: &Env<'_, A>) {
		let d = slot.get_or_insert_with(|| Self {
			doc:     0,
			output:  false,
			flags:   [false; 8],
			caption: String::new(),
			place:   Placed::default(),
			tags:    Tagged::default(),
		});
		d.doc = surface.doc().version();
		d.output = is_output(surface);
		d.flags = Self::flags(env);
		if d.caption != env.caption {
			env.caption.clone_into(&mut d.caption);
		}
		if !d.place.holds(env.place) {
			d.place.set(env.place);
		}
		if !d.tags.holds(env.tags) {
			d.tags.set(env.tags);
		}
	}
}

/// What the surface idle check sees of `el`.
fn fit_sight<A: 'static>(ui: &Ui<A>, el: NodeId) -> Option<[f32; 2]> {
	#[cfg(test)]
	FIT_SIGHT_READS.with(|reads| reads.set(reads.get() + 1));
	ui.visible_part(el)
}

#[cfg(test)]
thread_local! {
	static FIT_SIGHT_READS: Cell<usize> = const { Cell::new(0) };
}

/// What a [`View::fit`] that changed nothing left behind: while a later fit
/// finds it holding ([`State::fit_idle`]), it has nothing to do.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Settled {
	/// The UI document's generation: the same, nothing at all changed in it.
	generation: u64,
	/// The surface document's version ([`Document::version`]).
	doc:        u64,
	/// The document-wide inputs to placement and visibility.
	placement:  PlacementEpoch,
	/// The regions' layout revisions
	/// ([`stencil_ui::Document::layout_revision`]): the same, no box in the
	/// view moved, resized or reflowed.
	layout:     [u64; 3],
	/// What the host's clip viewports show of each region
	/// ([`stencil_ui::Document::visible_part`]): the same, the host neither
	/// scrolled the view nor resized what it shows through.
	sight:      [Option<[f32; 2]>; 3],
}

impl Settled {
	/// `regions` as `ui` lays them out and shows them now, drawn from
	/// surface document version `doc`. Reads the layout as last flushed.
	fn of<A: 'static>(ui: &Ui<A>, regions: [NodeId; 3], doc: u64) -> Self {
		Self {
			generation: ui.generation(),
			doc,
			placement: ui.placement_epoch(),
			layout: regions.map(|el| ui.layout_revision(el)),
			sight: regions.map(|el| fit_sight(ui, el)),
		}
	}
}

/// Whether `surface` is command output, not a transcript (a command block, a
/// flow surface): no chat skin, whose measure would center and narrow it; it
/// spans the pane.
const fn is_output(surface: &Surface) -> bool {
	matches!(surface.mode(), SurfaceMode::Block | SurfaceMode::Flow)
}

/// Blocks a paced first fill ([`Filling`]) mounts per frame.
const FILL_BLOCKS: usize = 3;
/// How long `main` takes to fade in once a paced fill ends (ms).
const FILL_FADE_MS: f64 = 140.0;

/// A paced first fill of `main`'s window ([`View::pace`]): from nothing,
/// [`FILL_BLOCKS`] blocks a frame, `main` transparent meanwhile
/// (`.sf-filling`). Scroll anchoring holds the line in view by the item
/// model, whichever blocks are mounted, so the window ends where mounting
/// it at once would put it.
#[derive(Clone, Copy, Debug)]
struct Filling {
	/// The frame (document ms) [`Self::left`] counts for.
	frame: f64,
	/// Blocks it may still mount this frame.
	left:  usize,
}

/// `main`'s blocks as the items of its engine virtual container, kept in
/// step with the document between syncs: a streaming frame revisits only
/// the blocks stamped since the last one, and a scroll none.
struct Blocks {
	/// `main`'s `version` (its child list) `keys` and `sigs` follow;
	/// `u64::MAX`: take them again.
	version:   u64,
	/// `main`'s `subtree` stamp they were brought up to: only blocks
	/// stamped later changed since.
	subtree:   u64,
	/// Each block's item key by id: never reused for another block.
	keys:      HashMap<Arc<str>, u64>,
	/// The last key handed out.
	next_key:  u64,
	/// The blocks' content as their estimates count it.
	wraps:     Wraps,
	/// Each block's [`decor_sig`], in `main`'s order.
	sigs:      Vec<u64>,
	/// Whether each block is a prompt ([`is_prompt`]), in `main`'s order:
	/// [`View::marks`] reads these instead of every block's props.
	prompts:   Vec<bool>,
	/// The blocks' elements mounted in `main` — the window and the engine's
	/// held blocks — in child order.
	order:     Vec<NodeId>,
	/// Scratch for the next child order, reused across sync and fit.
	next:      Vec<NodeId>,
	/// The blocks ever mounted: one mounted again scrolled back into view.
	listed:    HashSet<Arc<str>>,
	/// Scratch block indices mounted in `main`, reused across sync and fit.
	mounted:   Vec<usize>,
	/// Scratch `(index, el)` pairs for held blocks outside `main`'s window.
	held:      Vec<(usize, NodeId)>,
	/// Scratch previous `m.kids` buffer reused when mounted blocks change.
	prev_kids: Vec<String>,
}

impl Blocks {
	/// Nothing taken yet.
	fn new() -> Self {
		Self {
			version:   u64::MAX,
			subtree:   0,
			keys:      HashMap::default(),
			next_key:  0,
			wraps:     Wraps::default(),
			sigs:      Vec::new(),
			prompts:   Vec::new(),
			order:     Vec::new(),
			next:      Vec::new(),
			listed:    HashSet::default(),
			mounted:   Vec::new(),
			held:      Vec::new(),
			prev_kids: Vec::new(),
		}
	}
}

impl Drop for State {
	/// Leaves the finished highlights of the code and diff blocks still
	/// drawn in the app-wide [`kinds::code::Memo`], so a view showing them
	/// again (the session reopened, the pane back) paints them at once.
	fn drop(&mut self) {
		for m in self.nodes.values_mut().chain(self.orphans.values_mut()) {
			kinds::keep_highlight(m);
		}
	}
}

impl State {
	/// `px` window px as the CSS px of a region's styles, which its zoom
	/// multiplies back.
	pub fn css(&self, px: f32) -> f32 {
		px / self.zoom
	}

	/// The regions' text line height in their CSS px (`--sf-lh`):
	/// [`SANS_LINE`] in sans regions, else the terminal's line. Rows,
	/// strides and `{"lines":N}` extents of region text count in it; mono
	/// kinds (code, diff, editor, json) keep [`Self::line`].
	pub fn line_css(&self) -> f32 {
		if self.sans {
			SANS_LINE
		} else {
			self.css(self.line)
		}
	}

	/// [`Self::line_css`] in window px: what estimates and measured
	/// heights of region text count lines in.
	pub fn text_line(&self) -> f32 {
		if self.sans {
			SANS_LINE * self.zoom
		} else {
			self.line
		}
	}

	/// The terminal's font size, cell and face advance (px) the DOM was
	/// drawn with ([`Env::advance`]).
	pub(crate) fn grid(&self) -> (f32, (f32, f32), f32) {
		let (font, _, w, h, advance) = self.look;
		#[expect(clippy::cast_precision_loss, reason = "px in 1/100, far below 2^24")]
		let px = |v: u32| v as f32 / 100.0;
		(px(font), (px(w), px(h)), px(advance))
	}

	/// The index in `main`'s children of the top-level block holding node
	/// `id`; `None` when `id` is not in `main`.
	fn block_index(doc: &Document, id: &str) -> Option<usize> {
		let mut block = doc.get(id)?;
		while block.parent() != Some("main") {
			block = doc.get(block.parent()?)?;
		}
		doc.get("main")?
			.children()
			.iter()
			.position(|kid| **kid == *block.id())
	}

	/// Where `main`'s top-level block holding node `id` sits, drawn or not:
	/// its `(top, height)` in `main`'s px (from its border box) by the
	/// blocks' laid-out, else estimated, extents. `None` when `id` is not
	/// in `main` or `main`'s items are not taken yet.
	fn estimate<A: 'static>(&self, ui: &Ui<A>, doc: &Document, id: &str) -> Option<(f32, f32)> {
		let main = self.regions[0];
		let index = Self::block_index(doc, id)?;
		if index >= ui.items_len(main) {
			return None;
		}
		let e = ui.item_extent(main, index);
		let top = ui.node(main).layout().border[0] + ui.item_top(main, index);
		Some((top, (e.px - e.after).max(0.0)))
	}

	/// Whether a sync with `surface`, `env` and their `look`
	/// ([`View::sync`]) has nothing to draw: what the last one drew from
	/// holds, and nothing local (a toggle, an action, an unfolding
	/// composer) waits. Refits, windows to pick again and overlays
	/// following their anchors are [`View::fit`]'s.
	fn idle<A: 'static>(
		&self,
		surface: &Surface,
		env: &Env<'_, A>,
		look: (u32, u32, u32, u32, u32),
	) -> bool {
		!self.dirty
			&& !self.force
			&& self.acts.is_empty()
			&& self.unfold_end.is_none()
			&& self.look == look
			&& self.split_diffs == env.split_diffs
			&& self.tab_width == env.tab_width
			&& self.fold_work == env.fold_work
			&& self.expand_thoughts == env.expand_thoughts
			&& self.wrap_code == env.wrap_code
			&& self.markdown == env.markdown_composer
			&& self.chat == env.chat
			&& self.spine_width == env.spine_width
			&& self.run_code == env.run_code
			&& self.native_output == env.native_output
			&& self.sf == surface.id()
			&& self.role.as_deref() == surface.role()
			&& self.sans == (surface.font() == SurfaceFont::Sans)
			&& self.app.as_deref() == env.surfaces.app()
			&& self.sheets_version == surface.sheets_version()
			&& self.blob_version == env.surfaces.blob_version()
			&& self.images_version == env.images_version
			&& self.typing.values().all(|typing| !typing.ready(env.now))
			&& self.drawn.as_ref().is_some_and(|d| d.holds(surface, env))
	}

	/// Whether `node` changed with the latest document change a sync drew:
	/// it arrives as the view watches, rather than with the screen the view
	/// first draws, or comes back into reach as it was.
	pub(crate) fn arrived(&self, node: &Node) -> bool {
		self.since.is_some_and(|since| node.version() > since)
	}

	/// Whether a [`View::fit`] now would find nothing due and change
	/// nothing: the last one left the documents as it found them
	/// ([`Settled`]), the surface's (its `reveal` and `scroll` requests
	/// too) has not changed since, nothing local waits ([`State::quiet`]),
	/// and the UI document either has not changed at all (its generation
	/// moves with every DOM, style, layout and scroll change) or changed
	/// nothing the fits read ([`State::still`]).
	fn fit_idle<A: 'static>(&self, ui: &Ui<A>, surface: &Surface) -> bool {
		self.settled.is_some_and(|settled| {
			settled.doc == surface.doc().version() && self.ui_idle(ui, &settled)
		})
	}

	/// The UI-document half of [`Self::fit_idle`]: an unchanged generation
	/// and placement need no further reads, else [`Self::still`] decides.
	fn ui_idle<A: 'static>(&self, ui: &Ui<A>, settled: &Settled) -> bool {
		!ui.needs_flush()
			&& self.quiet(ui)
			&& ((settled.generation == ui.generation() && settled.placement == ui.placement_epoch())
				|| self.still(ui, settled))
	}

	/// Whether the UI document, changed since `settled` was taken, still
	/// shows this view what its fits read of it: the change was elsewhere
	/// in the window (another pane streaming, a row hovered).
	///
	/// It does not once any of these moved: style or layout work is pending
	/// (what the next flush lays out is not known yet); a region's layout
	/// revision (every box the fits measure is inside one: a node's size,
	/// the composer bar's width, a clipped node's overflow); what the host
	/// shows of a region (it scrolled or resized the view); `main`'s row
	/// gap; or what a fitter's own trigger watches ([`Mounted::fitted`]:
	/// scrolling inside the view, its rows' extents). Never on the phone,
	/// with a toast kept or a hover card drawn: their fits follow window
	/// positions, which none of the above tells.
	///
	/// The document's placement epoch is compared first: no layout pass,
	/// scroll or viewport change since `settled` moved none of the regions,
	/// what they show, or a fitter's box, sight or rows, so those reads
	/// (each [`stencil_ui::Document::visible_part`] an ancestor walk) are
	/// skipped while the last fit pass left its fitters fitted.
	fn still<A: 'static>(&self, ui: &Ui<A>, settled: &Settled) -> bool {
		let same_placement = settled.placement == ui.placement_epoch()
			&& (self.fit_layout.is_some() || self.fitters.is_empty());
		let regions = self.regions;
		!ui.needs_flush()
			&& !self.phone
			&& self.toasts.is_empty()
			&& (same_placement
				|| (regions.map(|el| ui.layout_revision(el)) == settled.layout
					&& regions.map(|el| fit_sight(ui, el)) == settled.sight
					&& self.fitters.iter().all(|(id, when)| {
						self
							.nodes
							.get(id)
							.is_none_or(|m| m.fitted(ui, regions, *when))
					})))
			&& spacing(ui, regions[0]) == self.spacing
			&& !ui
				.children(regions[2])
				.iter()
				.any(|&c| ui.has_class(c, "sf-hovercard"))
	}

	/// Whether nothing local waits for a fit: queued fits, arrivals, folds,
	/// a glide, a pin, a find match, the bar's own due fit, a paced fill to
	/// end ([`Filling`]). Windows that still want items and overlays fitted
	/// on every pass always fit.
	fn quiet<A: 'static>(&self, ui: &Ui<A>) -> bool {
		self.fill.is_none()
			&& self.refit.is_empty()
			&& self.fits.is_empty()
			&& self.arrivals.is_empty()
			&& self.fold_due.is_empty()
			&& self.orphans.is_empty()
			&& self.flip.is_none()
			&& !self.transitions.pending()
			&& self.pin.is_none()
			&& self.hit.is_none()
			&& self.scroll.is_some()
			&& !self.bar.due
			&& !ui.items_pending(self.regions[0])
			&& self.tracked.iter().all(|&c| !ui.items_pending(c))
			&& self
				.fitters
				.values()
				.all(|when| !when.always && when.items.is_none_or(|c| !ui.items_pending(c)))
	}

	/// Registers `container`, an engine virtual container a kind mounts
	/// items into ([`stencil_ui::Document::wanted_items`]), for
	/// [`View::window_pending`]. Idempotent; removed elements are dropped at
	/// the next sync.
	pub(crate) fn track_items(&mut self, container: NodeId) {
		self.tracked.insert(container);
	}

	/// Registers node `id`'s fit to run `when` ([`FitWhen`]).
	pub(crate) fn fitter(&mut self, id: &str, when: FitWhen) {
		match self.fitters.get_mut(id) {
			Some(old) if *old == when => {},
			Some(old) => {
				*old = when;
				self.fit_layout = None;
				self.fit_placement = None;
			},
			None => {
				self.fitters.insert(id.to_owned(), when);
				self.fit_layout = None;
				self.fit_placement = None;
			},
		}
	}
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
		self.acts.push(Act {
			id:   id.to_owned(),
			item: None,
			what: Do::Flip,
			mods: Modifiers::default(),
		});
		self.dirty = true;
	}

	/// Queues copying thought `id`'s text for the next sync, which has the
	/// document ([`crate::thoughts::copy_button`]).
	pub(crate) fn copy_thought(&mut self, id: &str) {
		self.acts.push(Act {
			id:   id.to_owned(),
			item: None,
			what: Do::CopyThought,
			mods: Modifiers::default(),
		});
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

	/// Flips the local collapse state of disclosure `id` (card, section,
	/// tool, agent; the `toggle` action, a head click or a preview button in
	/// it): updates the DOM, tells the program and asks for a refit. False
	/// when `id` is not a disclosure, so nothing flipped.
	pub fn toggle<A: 'static>(&mut self, ui: &mut Ui<A>, id: &str) -> bool {
		let Some(m) = self.nodes.get_mut(id) else {
			return false;
		};
		let flipped = match m.kind {
			Kind::Tool => kinds::tool::toggle(ui, m),
			Kind::Agent | Kind::Checklist => kinds::work::toggle(ui, m),
			_ => kinds::layout::toggle(ui, m),
		};
		let Some(toggle) = flipped else {
			return false;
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
		}
		true
	}
}

/// The context of one sync: the document, the DOM and the view state.
pub struct Cx<'a, A: 'static> {
	/// The DOM.
	pub ui:      &'a mut Ui<A>,
	/// View state (borrowed from `rc` for the sync).
	pub st:      &'a mut State,
	/// The shared state, for handlers.
	pub rc:      &'a Rc<RefCell<State>>,
	/// Host state.
	pub env:     &'a Env<'a, A>,
	/// The surface drawn.
	pub surface: &'a Surface,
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

	/// Queues text a field kept for the program ([`Output::Typed`]).
	pub fn typed(&mut self, text: String) {
		self.st.out.push(Output::Typed(text));
	}

	/// Subscribes `f` to `kind` on `el`; it gets the view state and the DOM.
	pub fn on(
		&mut self,
		el: NodeId,
		kind: EventKind,
		f: impl Fn(&mut State, &mut Ui<A>, &mut Event) + 'static,
	) {
		let h = self.handler(f);
		self.ui.on(el, kind, h);
	}

	/// [`Self::on`] in the capture phase: `f` runs before `el`'s own
	/// handlers, which an `ev.stop()` in it skips.
	pub fn on_capture(
		&mut self,
		el: NodeId,
		kind: EventKind,
		f: impl Fn(&mut State, &mut Ui<A>, &mut Event) + 'static,
	) {
		let h = self.handler(f);
		self.ui.on_capture(el, kind, h);
	}

	/// `f` as a DOM handler with the view state, failing the view on a panic.
	fn handler(
		&self,
		f: impl Fn(&mut State, &mut Ui<A>, &mut Event) + 'static,
	) -> impl Fn(&mut A, &mut Event) + 'static {
		let rc = Rc::clone(self.rc);
		move |app: &mut A, ev| {
			let Ok(mut st) = rc.try_borrow_mut() else {
				return;
			};
			if !matches!(st.fault, Fault::None) {
				return;
			}
			// The view fails at its next entry point, which a frame runs.
			if let Err(why) = catch(|| f(&mut st, app.ui(), ev)) {
				st.fault = Fault::Pending(why);
				let ui = app.ui();
				let now = ui.now;
				ui.wake_at(now);
			}
		}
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
			self.ui.viewport.w
		};
		if width > 0.0 && self.env.cell.0 > 0.0 {
			((width / self.env.cell.0) as usize).max(ESTIMATE_COLS)
		} else {
			usize::MAX
		}
	}

	/// The disclosure `node` sits in: its nearest collapsible card,
	/// section or tool ancestor; `None` outside any.
	pub fn disclosure(&self, node: &Node) -> Option<&'a Node> {
		let doc = self.doc();
		let mut at = node.parent().and_then(|p| doc.get(p));
		while let Some(n) = at {
			if matches!(n.kind(), Kind::Card | Kind::Section | Kind::Tool)
				&& Props(n.props()).flag("collapsible")
			{
				return Some(n);
			}
			at = n.parent().and_then(|p| doc.get(p));
		}
		None
	}

	/// Whether `node`'s disclosure ([`Self::disclosure`]) is open: its own
	/// previews give way then (a `preview` applies while collapsed).
	pub fn opened(&self, node: &Node) -> bool {
		self.disclosure(node).is_some_and(|d| !self.collapsed(d))
	}

	/// The id of `node`'s disclosure ([`Self::disclosure`]) while it is
	/// folded: a preview's button opens it ([`State::toggle`]) rather than
	/// expanding only its own block.
	pub fn folded(&self, node: &Node) -> Option<String> {
		self
			.disclosure(node)
			.filter(|d| self.collapsed(d))
			.map(|d| d.id().to_owned())
	}

	/// Whether node `id`'s card, section or tool is collapsed: the local state
	/// by sibling-scoped `key` (else id) when toggled, else the `collapsed`
	/// prop; never for a thought [`Self::held_open`].
	pub fn collapsed(&self, node: &Node) -> bool {
		if self.held_open(node) {
			return false;
		}
		let p = Props(node.props());
		self
			.st
			.collapsed
			.get(&local_key(node))
			.copied()
			.unwrap_or_else(|| p.flag("collapsed"))
	}

	/// Whether `node` is a thought section ([`is_thought`]) with
	/// [`Env::expand_thoughts`] on: it stays open and offers no toggle. Not a
	/// thought the program sends folded while it streams: omp folds a live
	/// one only when its thinking is hidden (Ctrl+T), which Tern's setting
	/// must not undo.
	pub fn held_open(&self, node: &Node) -> bool {
		self.env.expand_thoughts
			&& node.kind() == Kind::Section
			&& is_thought(node)
			&& !hidden_thought(node)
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
		let st = Rc::new(RefCell::new(State {
			sf: String::new(),
			role: None,
			app: None,
			regions: [main, dock, layer],
			caption: None,
			agents: crate::agents::Agents::default(),
			brand: None,
			attach: None,
			place: None,
			tags: None,
			fresh: false,
			slot: None,
			bar_chips: (None, BarChips::default()),
			ask_bar: None,
			bar: crate::bar::Bar::default(),
			rewind: crate::rewind::Rewind::default(),
			tray: None,
			tray_hooked: false,
			phone: false,
			press: None,
			drag: crate::drag::Drags::default(),
			hold: None,
			page: None,
			reads: HashMap::default(),
			folded: false,
			fold_h: HashMap::default(),
			fold_anims: HashMap::default(),
			fold_due: Vec::new(),
			unfold_end: None,
			nodes: HashMap::default(),
			orphans: HashMap::default(),
			ghosts: Vec::new(),
			ghosting: None,
			removing: None,
			visible: false,
			arrivals: Vec::new(),
			flip: None,
			flip_anim: None,
			transitions: crate::transition::Transitions::default(),
			pass: 0,
			images: kinds::media::ImageCache::default(),
			blob_version: 0,
			images_version: 0,
			runs: kinds::run::Runs::default(),
			toasts: HashMap::default(),
			copy: false,
			out: Vec::new(),
			dirty: false,
			collapsed: LocalState::default(),
			raw: LocalState::default(),
			checks: LocalState::default(),
			listens: false,
			splits: HashMap::default(),
			scope,
			sheets_version: 0,
			sheets: Vec::new(),
			timers: Timers::default(),
			formats: HashMap::default(),
			rates: HashMap::default(),
			typing: HashMap::default(),
			webs: kinds::web::Webs::default(),
			refit: Vec::new(),
			acts: Vec::new(),
			actions: HashMap::default(),
			fits: Vec::new(),
			fitters: HashMap::default(),
			clips: HashSet::default(),
			widths: [0.0; 3],
			fit_layout: None,
			fit_placement: None,
			flow: 0.0,
			spacing: (0.0, 0.0),
			folds: HashMap::default(),
			thoughts: HashMap::default(),
			reveal: 0,
			scroll: None,
			pin: None,
			focus: None,
			focus_moved: false,
			composing: None,
			hosted: None,
			native_edit: false,
			features: ProgramFeatures::default(),
			plain_links: false,
			run_code: false,
			native_output: false,
			hit: None,
			look: (0, 0, 0, 0, 0),
			force: true,
			split_diffs: false,
			tab_width: 0,
			fold_work: false,
			expand_thoughts: false,
			wrap_code: false,
			markdown: false,
			chat: Chat::default(),
			spine_width: SpineWidth::default(),
			settings_window: false,
			line: 17.0,
			sans: false,
			zoom: 1.0,
			prompts: Vec::new(),
			drawn: None,
			since: None,
			blocks: Blocks::new(),
			aside: false,
			paced: false,
			fill: None,
			back: false,
			tracked: HashSet::default(),
			settled: None,
			composer: RefCell::default(),
			hover: crate::hovercard::Hover::default(),
			fault: Fault::None,
		}));
		crate::hold::listen(ui, &st, main);
		let rc = Rc::clone(&st);
		ui.on(dock, EventKind::PointerDown, move |app: &mut A, ev| {
			if let Ok(mut st) = rc.try_borrow_mut() {
				composer_hold(&mut st, app.ui(), ev);
			}
		});
		for el in [main, dock, layer] {
			let rc = Rc::clone(&st);
			// A press outside a `web` node's focused page takes the keyboard
			// back from it ([`kinds::web::pressed`]).
			ui.on_capture(el, EventKind::PointerDown, move |app: &mut A, ev| {
				if let Ok(mut st) = rc.try_borrow_mut() {
					kinds::web::pressed(&mut st, app.ui(), &rc, ev.target);
				}
			});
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
		Self { st, reload: Rc::new(Cell::new(false)), crash: None }
	}

	/// Has the view, while shown ([`Env::visible`]), fill an empty `main` a
	/// few blocks a frame, transparent until its window is whole, then
	/// fading in: the frame that first shows a long transcript costs a few
	/// blocks, not its whole window. Hidden syncs (thumbnails, captures)
	/// mount at once.
	pub fn pace(&mut self, on: bool) {
		self.st.borrow_mut().paced = on;
	}

	/// The host shows the view again after it was out of sight (a tab
	/// shown again); call before its next [`View::fit`]. In that fit, a
	/// paced view ([`View::pace`]) whose window no longer shares a block
	/// with what it holds (output arrived meanwhile) fills it in as it does
	/// a first one. A jump while shown (find, scrolling to the end) still
	/// mounts at once.
	pub fn returned(&mut self) {
		self.st.borrow_mut().back = true;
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
	/// A panic drawing the document fails this view alone: it shows a
	/// crashed page until Reload remounts it ([`View::fail`]).
	pub fn sync<A: HasUi>(&mut self, ui: &mut Ui<A>, surface: &Surface, env: &Env<'_, A>) -> bool {
		self
			.isolated(ui, |view, ui| view.sync_now(ui, surface, env))
			.unwrap_or_else(|changed| changed)
	}

	/// [`View::sync`], panics unguarded.
	///
	/// Idle when the document and the host's inputs are as the last sync
	/// left them and nothing local waits.
	fn sync_now<A: HasUi>(&self, ui: &mut Ui<A>, surface: &Surface, env: &Env<'_, A>) -> bool {
		let _span = tracing::trace_span!("surface_apply", nodes = surface.doc().len()).entered();
		let rc = Rc::clone(&self.st);
		let mut guard = rc.borrow_mut();
		let st = &mut *guard;
		st.features = env.surfaces.features();
		st.native_edit = env.native_editing && st.features.edit;
		st.plain_links = env.plain_links;
		st.phone = env.phone;
		st.visible = env.visible;
		st.listens = surface.listens();
		// A new font, zoom or cell redraws every node; colors are CSS
		// variables.
		#[expect(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			reason = "px sizes, rounded to 1/100"
		)]
		let look = {
			let px = |v: f32| (v * 100.0) as u32;
			(px(env.font), px(env.ui_font), px(env.cell.0), px(env.cell.1), px(env.advance))
		};
		if st.idle(surface, env, look) {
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
		// `o`'s `font` picks the regions' face and text line (`--sf-lh`),
		// which every node sizes by: a new one redraws them all.
		let sans = surface.font() == SurfaceFont::Sans;
		let refont = st.sans != sans;
		if refont {
			st.sans = sans;
			for &el in &st.regions {
				ui.toggle_class(el, "sf-sans", sans);
			}
		}
		if refont || st.look != look || st.tab_width != env.tab_width {
			// Diffs draw their indent guides by the tab width.
			st.force = true;
			st.look = look;
			st.tab_width = env.tab_width;
			st.line = env.cell.1.max(1.0);
			st.zoom = env.zoom();
			// The grid metrics in the regions' own (zoomed) px, so they come
			// out exact; `--sf-zoom` unzooms the host's px (`--tv-aside`).
			// `--sf-lh` is the regions' text line, `--sf-grid-lh` the
			// terminal's, which mono kinds keep in sans regions; `--sf-ls`
			// spaces the terminal's face out (or in) to its cell width.
			let style = InlineStyle::new()
				.with(Property::Zoom, st.zoom)
				.with_var("--sf-zoom", st.zoom)
				.with_var("--sf-fs", Length::Px(st.css(env.font)))
				.with_var("--sf-lh", Length::Px(st.line_css()))
				.with_var("--sf-grid-lh", Length::Px(st.css(st.line)))
				.with_var("--sf-cw", Length::Px(st.css(env.cell.0)))
				.with_var("--sf-ls", Length::Px(st.css(env.cell.0 - env.advance)))
				.with_var("--sf-tab", f32::from(env.tab_width));
			for &el in &st.regions {
				ui.set_style(el, style.clone());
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
		// Thoughts take their foldability while rendering: a new choice
		// redraws them.
		if st.expand_thoughts != env.expand_thoughts {
			st.expand_thoughts = env.expand_thoughts;
			st.force = true;
			changed = true;
		}
		// Code blocks take their wrapping while rendering: a new choice
		// redraws and measures them again.
		if st.wrap_code != env.wrap_code {
			st.wrap_code = env.wrap_code;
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
		if st.chat != env.chat
			|| st.spine_width != env.spine_width
			|| st.settings_window != env.settings_window
		{
			st.chat = env.chat;
			st.spine_width = env.spine_width;
			st.settings_window = env.settings_window;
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
		// The chat style restyles a chat's transcript ([`Surface::chat_styled`]);
		// another program's view looks as its kinds draw, whatever the user's
		// chat style.
		let chat_skin = !is_output(surface) && surface.chat_styled();
		let folded = composer_folds(env, st, surface.doc());
		st.fresh = chat_skin
			&& env.chat.docking() == Docking::Floating
			&& !env.phone
			&& surface.mode() == SurfaceMode::Inline
			&& env.surfaces.live_id() == Some(surface.key())
			&& opening(surface.doc()).is_some();
		for &el in &st.regions {
			ui.toggle_class(el, "sf-still", env.reduce_motion);
			ui.toggle_class(el, "sf-paused", !env.visible);
			ui.toggle_class(el, "sf-unfocused", !env.focused);
			ui.toggle_class(el, "sf-folded", folded);
			ui.toggle_class(el, "sf-blurred", !env.window_focused);
			ui.toggle_class(el, "sf-h-annotated", !env.sized_headings);
			ui.toggle_class(el, "sf-thoughts-open", env.expand_thoughts);
			ui.toggle_class(el, "sf-wrap-code", env.wrap_code);
			ui.toggle_class(el, "sf-fresh", st.fresh);
			for chat in Chat::ALL {
				ui.toggle_class(el, chat.class(), chat_skin && chat == env.chat);
			}
			let spine = chat_skin && env.chat == Chat::Spine;
			for width in SpineWidth::ALL {
				if let Some(class) = width.class() {
					ui.toggle_class(el, class, spine && width == env.spine_width);
				}
			}
		}
		if let Some(drawn) = &st.drawn
			&& drawn.doc != surface.doc().version()
		{
			st.since = Some(drawn.doc);
		}
		let mut cx = Cx { ui, st, rc: &rc, env, surface };
		resolve_acts(&mut cx);
		changed |= crate::hold::sync(&mut cx);
		changed |= crate::page::sync(&mut cx);
		let reflow = cx.st.force | respace(&mut cx);
		// Where keyed boxes show, before the regions change.
		crate::transition::before(&mut cx);
		// After `before`: a dropped child glides on from where it landed.
		crate::drag::sync(&mut cx);
		let doc = surface.doc();
		let force = cx.st.force;
		cx.st.pass += 1;
		for (i, region) in ["main", "dock", "layer"].into_iter().enumerate() {
			let el = cx.st.regions[i];
			let stale = match (doc.get(region), cx.st.nodes.get(region)) {
				(Some(node), Some(m)) => force || m.subtree != node.subtree(),
				(Some(_), None) | (None, Some(_)) => true,
				(None, None) => false,
			};
			if stale || (i == 0 && reflow && doc.get(region).is_some()) {
				changed |= sync_region(&mut cx, region, el, reflow);
				if i == 1 {
					kinds::forms_phone::sync(&mut cx);
				}
				if i == 2 {
					let layer = cx.st.regions[2];
					let ui = &*cx.ui;
					let in_layer =
						|m: &Mounted| ui.contains(m.el) && ui.ancestors(m.el).any(|a| a == layer);
					// A phone's settings are a full-width sheet, and a settings
					// window floats over the pane: docked nowhere.
					cx.st.aside = !cx.env.phone
						&& !cx.env.settings_window
						&& cx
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
							Kind::Prefs => cx.env.settings_window && !cx.env.phone,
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
		crate::transition::collect(&mut cx);
		// After the regions drew the hosts; before `force` ends, which redraws
		// an open card too.
		changed |= crate::hovercard::sync(&mut cx);
		cx.st.force = false;
		let mut decos = sync_caption(&mut cx);
		// The tray first: the phone's agents controls work from its chip.
		decos |= crate::tray::sync(&mut cx);
		decos |= crate::agents::sync(&mut cx);
		decos |= sync_brand(&mut cx);
		decos |= sync_attach(&mut cx);
		changed |= sync_slot(&mut cx);
		decos |= sync_place(&mut cx);
		decos |= sync_tags(&mut cx);
		decos |= sync_ask_bar(&mut cx);
		decos |= crate::rewind::sync(&mut cx);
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
		let images = env.images_version;
		if cx.st.images_version != images {
			cx.st.images_version = images;
			changed |= kinds::md::arrived(&mut cx);
		}
		changed |= kinds::md::pace(&mut cx);
		kinds::web::sync(&mut cx);
		sweep_orphans(&mut cx);
		kinds::chrome::prune(cx.ui, cx.st, doc);
		kinds::run::prune(cx.st, doc);
		kinds::md::prune(cx.st, doc);
		let ui = &*cx.ui;
		cx.st.tracked.retain(|&c| ui.contains(c));
		Drawn::record(&mut cx.st.drawn, surface, env);
		changed
	}

	/// The frame's fits, once the host laid out what [`View::sync`] wrote
	/// (see the module docs): follows `main`'s width and spacing, mounts the
	/// blocks its clip viewport now wants ([`mount_main`]), handles a new
	/// `reveal`, runs the fits due deepest first, a `scroll` request, brings
	/// a newly focused node into view ([`reveal_focus`]), drops evicted
	/// image uploads and keeps a pinned `reveal` in view.
	/// Local pointer actions resolve here too, without waiting for a later tick.
	/// Returns whether the DOM changed: the host lays out again before it
	/// measures `main`.
	///
	/// Reads the layout as it is: nothing is flushed unless a fit wrote
	/// what the next one reads. Idle (nothing is flushed, fitted or written)
	/// while the last fit changed nothing and since then neither the
	/// surface document nor what the view reads of the UI document changed
	/// ([`State::fit_idle`]): a still frame costs no fit work, nor does one
	/// that only changed another part of the window.
	///
	/// A `main` out of the render tree (its host hidden, as a pane in a tab
	/// out of sight is) has no layout to read. The fits wait until it is
	/// rendered again.
	///
	/// A panic fails this view alone, as in [`View::sync`].
	pub fn fit<A: HasUi>(&mut self, ui: &mut Ui<A>, surface: &Surface, env: &Env<'_, A>) -> bool {
		self
			.isolated(ui, |view, ui| view.fit_now(ui, surface, env))
			.unwrap_or_else(|changed| changed)
	}

	/// Whether a host can reuse the result of the last fit without missing
	/// a queued fit, fault, reload or output. Hosts still prune evicted
	/// surface blobs on a hit with [`Self::prune_fit_images`].
	pub fn fit_settled<A: 'static>(&self, ui: &Ui<A>, surface: &Surface) -> bool {
		let st = self.st.borrow();
		!self.reload.get()
			&& matches!(st.fault, Fault::None)
			&& !st.dirty
			&& st.out.is_empty()
			&& st.settled.is_some_and(|settled| {
				settled.doc == surface.doc().version()
					&& settled.placement == ui.placement_epoch()
					&& st.quiet(ui)
					&& st.still(ui, &settled)
			})
	}

	/// Performs the upload housekeeping an idle fit would have done.
	pub fn prune_fit_images<A: 'static>(&self, ui: &mut Ui<A>, surfaces: &Surfaces) {
		self.st.borrow_mut().images.prune(ui, surfaces);
	}

	/// [`View::fit`], panics unguarded.
	fn fit_now<A: HasUi>(&self, ui: &mut Ui<A>, surface: &Surface, env: &Env<'_, A>) -> bool {
		let _span = tracing::trace_span!("surface_fit").entered();
		let mut changed = false;
		for round in 0..4 {
			// Forced layouts may select windows during fitting, but item extents
			// are published only after layout-dependent callbacks have settled.
			ui.begin_layout_batch();
			changed |= self.fit_once(ui, surface, env);
			let committed = ui.end_layout_batch();
			changed |= committed;
			if !committed {
				break;
			}
			// A standalone fit owns the commit: its final geometry must reach
			// overlays, find matches and scroll requests before returning. A
			// host's outer batch owns this convergence when this batch is nested.
			self.st.borrow_mut().settled = None;
			if round == 3 {
				let now = ui.now;
				ui.wake_at(now);
			}
		}
		let mut st = self.st.borrow_mut();
		st.back = false;
		// What the tick steps a frame at a time (pending items, a paced
		// fill, refits) may begin in this fit: it asks for that tick, on the
		// document's repaint grid as the host paces it ([`Self::tick`]).
		if ui.items_pending(st.regions[0]) || st.fill.is_some() || !st.refit.is_empty() {
			let now = ui.now;
			let policy = ui.frame_policy();
			ui.wake_at(
				policy
					.next_tick(stencil_ui::anim::AnimClass::Repaint, now)
					.unwrap_or(now),
			);
		}
		changed
	}

	/// Fits against one layout snapshot; [`Self::fit`] commits its measurements
	/// and repeats when that commit moves the geometry these callbacks read.
	fn fit_once<A: HasUi>(&self, ui: &mut Ui<A>, surface: &Surface, env: &Env<'_, A>) -> bool {
		let dirty = self.st.borrow().dirty;
		let synced = dirty && self.sync_now(ui, surface, env);
		let rc = Rc::clone(&self.st);
		let mut guard = rc.borrow_mut();
		let st = &mut *guard;
		// Layout another writer left pending may move what this view reads:
		// the fit is told idle only once that is flushed.
		let pending = ui.needs_flush();
		let mut idle = !synced && st.fit_idle(ui, surface);
		if !idle {
			// A host fitting outside its frame lays out first.
			ui.flush();
			if !ui.node(st.regions[0]).layout().has_box {
				// Nothing shows: what arrived meanwhile is simply there when it
				// does.
				st.arrivals.clear();
				st.flip = None;
				st.transitions.skip();
				return synced;
			}
			idle = pending && !synced && st.fit_idle(ui, surface);
		}
		// The blob store evicts on its own clock: an idle fit still lets go
		// of the uploads it dropped.
		if idle {
			if let Some(settled) = &mut st.settled {
				settled.generation = ui.generation();
				settled.placement = ui.placement_epoch();
			}
			st.images.prune(ui, env.surfaces);
			return false;
		}
		let at = ui.generation();
		let mut cx = Cx { ui, st, rc: &rc, env, surface };
		measure_fold(&mut cx);
		glide_in(&mut cx);
		crate::transition::play(&mut cx);
		let reflow = respace(&mut cx);
		let main = cx.st.regions[0];
		let mut changed = synced;
		// The window the last layout wants: what scrolled into reach mounts,
		// what left it goes ([`mount_main`]).
		if (reflow || cx.ui.items_pending(main))
			&& (surface.doc().get("main").is_some() || cx.st.nodes.contains_key("main"))
		{
			changed |= sync_region(&mut cx, "main", main, reflow);
			// Blocks mount here first (a new child list waits for this
			// layout's window): list their keyed boxes too.
			crate::transition::collect(&mut cx);
		}
		// The welcome card mounts with main's window: its slot with it.
		changed |= sync_slot(&mut cx);
		// A fork's strip mounts as it scrolls into reach: its pills with it.
		changed |= crate::rewind::sync(&mut cx);
		// Before the fits: the bar leaves its facts to their own fit.
		changed |= crate::bar::fit(&mut cx);
		reveal(&mut cx);
		changed |= fit_pass(&mut cx);
		sweep_orphans(&mut cx);
		clip_fades(&mut cx);
		changed |= crate::hovercard::fit(&mut cx);
		changed |= kinds::chrome::lift(&mut cx);
		scroll(&mut cx);
		reveal_focus(&mut cx);
		cx.st.images.prune(cx.ui, env.surfaces);
		repin(&mut cx);
		changed |= find::fit(&mut cx);
		end_fill(&mut cx);
		let settled = (cx.ui.generation() == at && !cx.ui.needs_flush())
			.then(|| Settled::of(&*cx.ui, cx.st.regions, surface.doc().version()));
		cx.st.settled = settled;
		changed
	}

	/// Advances terminal-clocked text (timers, rates) and removes the
	/// [`Ghost`]s whose exit is over; asks for the frames typing streams
	/// step on ([`kinds::md::pace`], in the next sync). Returns the next
	/// deadline in document ms, `Some(now)` for work that needs the next
	/// frame (motion or an unmounted part of `main`), or `None` when idle.
	///
	/// A panic fails this view alone, as in [`View::sync`].
	pub fn tick<A: HasUi>(&mut self, ui: &mut Ui<A>, now: f64) -> Option<f64> {
		match self.isolated(ui, |view, ui| view.tick_now(ui, now)) {
			Ok(next) => next,
			Err(_) => self
				.crash
				.as_ref()
				.and_then(|crash| crash.game.tick(ui, now).then_some(now)),
		}
	}

	/// Whether a drawing failure currently replaces this view's document.
	pub fn crashed(&self) -> bool {
		!matches!(self.st.borrow().fault, Fault::None)
	}

	/// Whether keyboard focus is on the crashed page (its runner, its
	/// Reload button); false while the view draws its surface.
	pub fn crash_focused<A: 'static>(&self, ui: &Ui<A>) -> bool {
		self.crash.as_ref().is_some_and(|crash| {
			ui.focused()
				.is_some_and(|f| ui.inclusive_ancestors(f).any(|n| n == crash.page))
		})
	}

	/// Reloads a failed view as its crashed page's Reload button does: a
	/// fresh mount at the next entry point ([`View::tick`], [`View::sync`]).
	/// Nothing while the view draws its surface.
	pub fn reload<A: HasUi>(&self, ui: &mut Ui<A>) {
		if self.crash.is_some() {
			self.reload.set(true);
			let now = ui.now;
			ui.wake_at(now);
		}
	}

	/// Why the view failed, as its crashed page's details line says; `None`
	/// while it draws its surface.
	pub fn crash_why(&self) -> Option<&str> {
		self.crash.as_ref().map(|crash| crash.why.as_str())
	}

	/// Gives the crashed page's runner the keys unless focus is already on
	/// the page; nothing while the view draws its surface.
	pub fn focus_crash<A: HasUi>(&self, ui: &mut Ui<A>) {
		if let Some(crash) = &self.crash
			&& !self.crash_focused(ui)
		{
			crash.game.focus(ui);
		}
	}

	/// Developer crash injection: panics inside the same isolation boundary
	/// as a drawing failure, including the host's panic hook and reporting.
	pub fn crash<A: HasUi>(&mut self, ui: &mut Ui<A>, why: &str) {
		let _ = self.isolated(ui, |_, _| panic!("{why}"));
	}

	/// [`View::tick`], panics unguarded.
	fn tick_now<A: 'static>(&self, ui: &mut Ui<A>, now: f64) -> Option<f64> {
		let mut guard = self.st.borrow_mut();
		let st = &mut *guard;
		let mut next: Option<f64> = reap(ui, st, now);
		let mut due = |t: f64| next = Some(next.map_or(t, |n| n.min(t)));
		if ui.items_pending(st.regions[0]) || st.fill.is_some() || !st.refit.is_empty() {
			due(now);
		}
		if let Some(t) = st.timers.tick(ui, now) {
			due(t);
		}
		for (el, rate, unit, settled) in st.rates.values_mut() {
			// A settled rate's text is its target's, written once.
			let moving = rate.moving(now);
			if !moving && *settled {
				continue;
			}
			let text = crate::clock::rate_text(rate.value(now), unit);
			if ui.text_content(*el) != text {
				ui.set_text(*el, &text);
			}
			*settled = !moving;
			if moving {
				due(now);
			}
		}
		if let Some(t) = st.runs.tick(ui, now) {
			due(t);
		}
		for typing in st.typing.values() {
			if let Some(t) = typing.due() {
				due(t);
			}
		}
		if let Some(t) = crate::hovercard::tick(ui, st, now) {
			due(t);
		}
		if let Some(t) = crate::drag::tick(ui, st, now) {
			due(t);
		}
		if let Some(t) = crate::tray::tick(ui, st, now) {
			due(t);
		}
		next
	}

	/// Shows what became of run `id` ([`Output::Run`]) under its code block,
	/// now or once the block is drawn; nothing for a run it no longer
	/// keeps (cleared, run again, its block gone).
	pub fn ran<A: HasUi>(&mut self, ui: &mut Ui<A>, id: RunId, ran: Ran<'_>) {
		let _ = self.isolated(ui, |view, ui| kinds::run::ran(&mut view.st.borrow_mut(), ui, id, ran));
	}

	/// Hands the view the file read `id` asked for ([`Output::ReadFile`]):
	/// its text, or why it could not be read. The next sync gives it to the
	/// kind that asked ([`State::take_read`]); a read nobody waits for any
	/// more is kept until the view goes.
	pub fn file_read(&mut self, id: ReadId, text: Result<String, String>) {
		let mut st = self.st.borrow_mut();
		st.reads.insert(id, text);
		st.dirty = true;
	}

	/// Runs entry point `f` unless the view failed. A panic in it, or a DOM
	/// handler's since the last entry point, fails the view
	/// ([`View::fail`]). `Err(changed)` when the view is failed: `changed`
	/// once it newly shows its crashed page, so the host re-measures it.
	fn isolated<A: HasUi, T>(
		&mut self,
		ui: &mut Ui<A>,
		f: impl FnOnce(&mut Self, &mut Ui<A>) -> T,
	) -> Result<T, bool> {
		if self.reload.replace(false) {
			self.remount(ui);
		}
		let pending = {
			let mut st = self.st.borrow_mut();
			match &mut st.fault {
				Fault::None => None,
				Fault::Pending(why) => Some(std::mem::take(why)),
				Fault::Shown { told } => return Err(!std::mem::replace(told, true)),
			}
		};
		let why = match pending {
			Some(why) => why,
			None => match catch(|| f(self, ui)) {
				Ok(value) => return Ok(value),
				Err(why) => why,
			},
		};
		self.fail(ui, &why);
		Err(true)
	}

	/// Remounts without keeping half-written drawing state. Only the host's
	/// wire id, copy flag and outstanding media releases survive.
	fn remount<A: HasUi>(&mut self, ui: &mut Ui<A>) -> bool {
		let (regions, sf, copy, paced) = {
			let st = self.st.borrow();
			(st.regions, st.sf.clone(), st.copy, st.paced)
		};
		let [Some(main), Some(dock), Some(layer)] = regions.map(|el| ui.parent(el)) else {
			return false;
		};
		let old = std::mem::replace(self, Self::mount(ui, Hosts { main, dock, layer }));
		let out = catch(|| old.unmount(ui)).unwrap_or_else(|_| {
			for el in regions {
				if ui.parent(el).is_some() {
					ui.remove(el);
				}
			}
			Vec::new()
		});
		let mut st = self.st.borrow_mut();
		st.sf = sf;
		st.copy = copy;
		st.paced = paced;
		st.out = out;
		true
	}

	/// Replaces a failed view by a crashed page in the same hosts and tells
	/// the host ([`Output::Crashed`]).
	fn fail<A: HasUi>(&mut self, ui: &mut Ui<A>, why: &str) {
		tracing::error!(
			sf = self.st.borrow().sf,
			panic = why,
			"a surface view panicked; it shows a crashed page instead"
		);
		if !self.remount(ui) {
			self.st.borrow_mut().fault = Fault::Shown { told: true };
			return;
		}
		let main = {
			let mut st = self.st.borrow_mut();
			st.fault = Fault::Shown { told: false };
			st.out.push(Output::Crashed);
			st.regions[0]
		};
		self.crash = Some(notice(ui, main, why, &self.reload));
	}

	/// The version of `main`'s blocks' extents ([`Ui::items_revision`]):
	/// where they sit (and so the marks, [`View::marks`]) moves only when it
	/// does.
	pub fn items_revision<A: 'static>(&self, ui: &Ui<A>) -> Option<ItemsRevision> {
		ui.items_revision(self.st.borrow().regions[0])
	}

	/// Whether virtual windows still need another fit before capture:
	/// `main` or a kind's engine virtual container ([`State::track_items`])
	/// wants items it has not mounted, `main` still fills in paced
	/// ([`View::pace`]), or layout-dependent fits remain queued.
	/// Excludes animation timers and continuously positioned overlays.
	/// Raster readiness is reported separately by [`Self::pending_images`].
	pub fn window_pending<A: 'static>(&self, ui: &Ui<A>) -> bool {
		let st = self.st.borrow();
		(ui.contains(st.regions[0]) && ui.items_pending(st.regions[0]))
			|| st
				.tracked
				.iter()
				.any(|&c| ui.contains(c) && ui.items_pending(c))
			|| st.fill.is_some()
			|| !st.refit.is_empty()
			|| (!st.fitters.is_empty()
				&& st.fit_layout != Some(st.regions.map(|el| ui.layout_revision(el)))
				&& st.fitters.keys().any(|id| {
					st.nodes
						.get(id)
						.is_some_and(|m| ui.layout_revision(m.el) != m.layout)
				}))
	}

	/// Whether diffs mounted in this view still have syntax spans arriving.
	pub fn pending_diff_highlights(&self) -> bool {
		self
			.st
			.borrow()
			.nodes
			.values()
			.any(kinds::diff::highlight_pending)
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
		let el = st.nodes.get(composer_node(&st, surface.doc())?.id())?.el;
		ui.inclusive_ancestors(el)
			.find(|&a| ui.parent(a) == Some(dock))
	}

	/// The composer's place in an empty chat: `div.sf-slot` closing omp's
	/// welcome card while the transcript shows only its opening, in a chat
	/// style whose composer floats ([`sync_slot`]). The host seats its dock
	/// over it ([`stencil_termview::Grid::set_slot`]), the welcome's lockup
	/// above and omp's notices under; `None` once something is said.
	pub fn slot<A: 'static>(&self, ui: &Ui<A>) -> Option<NodeId> {
		let st = self.st.borrow();
		st.slot.filter(|&el| st.fresh && ui.contains(el))
	}

	/// The first of the dock's children over its `floor` ([`View::floor`])
	/// drawn bare, without a fill of its own (the activity line, not the
	/// pills of the chat parts `hud` and `queue`): the transcript running on
	/// under the dock blurs from just above it
	/// ([`stencil_termview::Grid::set_bare`]). `None` while none shows.
	pub fn bare<A: 'static>(&self, ui: &Ui<A>, floor: NodeId) -> Option<NodeId> {
		let dock = self.st.borrow().regions[1];
		let filled = [part::Chat::Hud, part::Chat::Queue].map(part::Chat::name);
		ui.children(dock)
			.iter()
			.copied()
			.take_while(|&c| c != floor)
			.find(|&c| {
				ui.node(c).layout().has_box
					&& !ui
						.attr(c, "data-chat-part")
						.and_then(|v| v.text())
						.is_some_and(|name| filled.contains(&&*name))
			})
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

	/// Where what `main` shows ends: the bottom edge (viewport px) of its
	/// last child with a box, where a chat's transcript ends above the dock.
	/// `None` while it shows nothing.
	pub fn bottom<A: 'static>(&self, ui: &mut Ui<A>) -> Option<f32> {
		let main = self.st.borrow().regions[0];
		(0..ui.children(main).len()).rev().find_map(|i| {
			let el = ui.children(main)[i];
			let r = ui.rect(el);
			(r.w > 0.0 && r.h > 0.0).then_some(r.y + r.h)
		})
	}

	/// The natural height of `main` (px, after layout).
	pub fn height<A: 'static>(&self, ui: &mut Ui<A>) -> f32 {
		let main = self.st.borrow().regions[0];
		ui.flush();
		ui.box_size(main).h
	}

	/// Everything queued since the last call, oldest first.
	pub fn take(&mut self) -> Vec<Output> {
		std::mem::take(&mut self.st.borrow_mut().out)
	}

	/// The host's answer to an [`Output::Menu`]: runs action `act` on
	/// `node` (on its row `item`, as the menu named it), resolved on the
	/// next sync.
	pub fn menu_chosen(&mut self, node: &str, item: Option<&str>, act: &str) {
		self.st.borrow_mut().acts.push(Act {
			id:   node.to_owned(),
			item: item.map(str::to_owned),
			what: Do::Action(act.to_owned()),
			mods: Modifiers::default(),
		});
	}

	/// Back (the mouse's Back button, the phone's Back): goes up one level
	/// from the subagent omp shows, to its parent ([`View::pop`] by one);
	/// false while omp shows its main session.
	pub fn back(&mut self, surface: &Surface) -> bool {
		self.pop(surface, 1)
	}

	/// Whether a plain Escape, or a second ← in a row, takes omp from the
	/// subagent it shows back to its main session, as its viewing row offers
	/// (`esc main`) and omp's own Esc and ←← do on an empty draft: omp shows
	/// a subagent ([`View::crumbs`]), its focus is the dock's composer with
	/// nothing typed in it, and nothing is open over it (a picker, panel or
	/// sheet in `layer`, a list at the caret, a HUD popover). A host taking
	/// the key goes there with [`View::pop`] (to the root).
	pub fn leaves_agent<A: 'static>(&self, ui: &Ui<A>, surface: &Surface) -> bool {
		let doc = surface.doc();
		let layered = doc
			.get("layer")
			.is_some_and(|layer| doc.children(layer).any(|n| n.kind() != Kind::Toast));
		if layered || ancestors(doc).is_empty() {
			return false;
		}
		let st = self.st.borrow();
		// A tray's closer look takes the Escape first ([`View::close_look`]).
		if list_at_caret(ui, &st) || kinds::work::popover_open(&st, ui) || crate::tray::look_open(&st)
		{
			return false;
		}
		let dock = st.regions[1];
		focused_editor(&st).is_some_and(|m| {
			m.kind == Kind::Editor
				&& ui.contains(m.el)
				&& ui.ancestors(m.el).any(|a| a == dock)
				&& kinds::editor::is_blank(ui, m)
		})
	}

	/// The levels above the subagent the dock shows, root first: the main
	/// session (the composer's `exit` part, the way back to it), then the
	/// ancestors its `crumb` parts name. Empty while the main session shows.
	pub fn crumbs(surface: &Surface) -> Vec<String> {
		ancestors(surface.doc())
			.into_iter()
			.map(|l| l.label)
			.collect()
	}

	/// The subagent omp shows, for a host's title ([`crate::agents::viewing`]);
	/// `None` on its main session.
	pub fn viewing(surface: &Surface) -> Option<crate::agents::Viewing> {
		crate::agents::viewing(surface.doc())
	}

	/// Opens omp's agent hub, as a click on the HUD's agents segment does,
	/// on the next sync; false while omp shows none.
	pub fn open_hub(&mut self) -> bool {
		let mut st = self.st.borrow_mut();
		let Some(hub) = st.agents.hub() else {
			return false;
		};
		queue_act(&mut st, &hub, None, "agents.open", Modifiers::default());
		true
	}

	/// Stops the turn omp runs (the composer's Stop) on the next sync; false
	/// while omp shows no composer.
	pub fn interrupt(&mut self) -> bool {
		let mut st = self.st.borrow_mut();
		let Some(composer) = st.agents.composer() else {
			return false;
		};
		queue_act(&mut st, &composer, None, "interrupt", Modifiers::default());
		true
	}

	/// Kills subagent `agent`: opens the agent hub, which runs its Kill on
	/// that agent as it draws; false while omp shows no hub to open.
	pub fn kill(&mut self, agent: &str) -> bool {
		if !self.open_hub() {
			return false;
		}
		self.st.borrow_mut().agents.defer("kill", agent);
		true
	}

	/// Goes up `levels` of [`View::crumbs`] (at least one; past the root, to
	/// the root): runs the click action of the crumb there (the exit for the
	/// main session) on the next sync, as a click on it does; false while
	/// there is no level above.
	pub fn pop(&mut self, surface: &Surface, levels: usize) -> bool {
		let mut above = ancestors(surface.doc());
		if above.is_empty() {
			return false;
		}
		let at = above.len() - levels.clamp(1, above.len());
		let Level { node, act, .. } = above.swap_remove(at);
		let mut st = self.st.borrow_mut();
		st.acts.push(Act {
			id:   node,
			item: None,
			what: Do::Action(act),
			mods: Modifiers::default(),
		});
		st.dirty = true;
		true
	}

	/// Whether one of the view's `web` pages has the keyboard (a click gave
	/// it, [`kinds::web`]) and shows: key presses that reach the host are
	/// the page's, not the program's, until the host takes the keyboard back
	/// ([`View::blur_web`], Escape).
	pub fn web_focused<A: 'static>(&self, ui: &Ui<A>) -> bool {
		kinds::web::focused(&self.st.borrow(), ui)
	}

	/// Takes the keyboard back from the view's focused `web` page (Escape):
	/// the page goes passive again, live for a while yet; whether one had
	/// it.
	pub fn blur_web<A: HasUi>(&mut self, ui: &mut Ui<A>) -> bool {
		let rc = Rc::clone(&self.st);
		let mut st = rc.borrow_mut();
		kinds::web::blur(&mut st, ui, &rc)
	}

	/// Whether keyboard focus is in the tray's cards ([`crate::tray`]): the
	/// keys they do not take go on to the program as from its composer,
	/// which the host gives the keyboard back to.
	pub fn tray_focused<A: 'static>(&self, ui: &Ui<A>) -> bool {
		crate::tray::focused(&self.st.borrow(), ui)
	}

	/// Whether ←← from the composer brings the keyboard into the view's
	/// tray ([`crate::tray::enterable`]): it has cards, the dock's composer
	/// has the keyboard with nothing typed (blanks count as nothing) and
	/// nothing is open over it.
	pub fn enters_tray<A: 'static>(&self, ui: &Ui<A>, surface: &Surface) -> bool {
		let doc = surface.doc();
		let layered = doc
			.get("layer")
			.is_some_and(|layer| doc.children(layer).any(|n| n.kind() != Kind::Toast));
		let st = self.st.borrow();
		if layered
			|| !crate::tray::enterable(&st, ui)
			|| crate::tray::focused(&st, ui)
			|| list_at_caret(ui, &st)
		{
			return false;
		}
		let dock = st.regions[1];
		focused_editor(&st).is_some_and(|m| {
			m.kind == Kind::Editor
				&& ui.contains(m.el)
				&& ui.ancestors(m.el).any(|a| a == dock)
				&& kinds::editor::is_blank(ui, m)
		})
	}

	/// ←← from the host: brings the tray's cards in with the keyboard on
	/// them ([`crate::tray::enter_keys`]); whether it did.
	pub fn enter_tray<A: 'static>(&mut self, ui: &mut Ui<A>) -> bool {
		crate::tray::enter_keys(&mut self.st.borrow_mut(), ui)
	}

	/// Whether the tray shows a closer look, which a plain Escape closes
	/// wherever the keyboard is ([`View::close_look`]).
	pub fn look_open(&self) -> bool {
		crate::tray::look_open(&self.st.borrow())
	}

	/// Closes the tray's closer look (an Escape at `now` outside the tray);
	/// whether one was open.
	pub fn close_look(&mut self, now: f64) -> bool {
		crate::tray::close_look(&mut self.st.borrow_mut(), now)
	}

	/// Whether a plain Escape at `time` comes right after one the tray took
	/// ([`crate::tray::ESC_ECHO_MS`]): the host drops it instead of passing
	/// it to the program.
	pub fn echoes_escape(&self, time: f64) -> bool {
		crate::tray::echoes_escape(&self.st.borrow(), time)
	}

	/// Whether one of the view's `doc` nodes is being edited with focus in
	/// it ([`kinds::doc`]): the keys that reach the host are its own, never
	/// the program's, until Escape ([`View::leave_doc`]) or a press outside
	/// ends the editing.
	pub fn doc_editing<A: 'static>(&self, ui: &Ui<A>) -> bool {
		kinds::doc::editing(&self.st.borrow(), ui)
	}

	/// Ends editing in the view's `doc` nodes (Escape): their edits go to
	/// the program, focus goes back where it was before; whether one was
	/// editing.
	pub fn leave_doc<A: 'static>(&mut self, ui: &mut Ui<A>) -> bool {
		kinds::doc::leave_all(&mut self.st.borrow_mut(), ui)
	}

	/// Whether a popover the view draws over the pane is open (a HUD todo
	/// list's), which Escape ([`View::dismiss`]) or input outside it closes.
	pub fn popover_open<A: 'static>(&self, ui: &Ui<A>) -> bool {
		kinds::work::popover_open(&self.st.borrow(), ui)
	}

	/// Closes the open popovers (Escape), as their own button does; whether
	/// any closed.
	pub fn dismiss<A: HasUi>(&mut self, ui: &mut Ui<A>) -> bool {
		kinds::work::dismiss(&mut self.st.borrow_mut(), ui)
	}

	/// Whether a full-screen page (the phone's code or output page,
	/// [`crate::page`]) covers the transcript: the phone's Back closes it
	/// ([`View::close_page`]).
	pub fn page_open(&self) -> bool {
		self.st.borrow().page.is_some()
	}

	/// Closes the hold menu, else the full-screen page; whether one closed.
	pub fn close_page<A: 'static>(&mut self, ui: &mut Ui<A>) -> bool {
		let mut st = self.st.borrow_mut();
		crate::hold::close(&mut st, ui) || crate::page::close(&mut st, ui)
	}

	/// Whether `layer` holds a `prefs` page, which draws as a sheet docked
	/// at the pane's right edge: the host reserves that edge
	/// (`stencil_termview::Grid::set_aside`) so `main` and `dock` end beside
	/// it.
	pub fn aside(&self) -> bool {
		self.st.borrow().aside
	}

	/// Whether the focused editor takes `op` now, keeping it for its program
	/// (typeahead, [`kinds::editor::keeps`]) or through native editing
	/// ([`crate::kinds::editing`]): hosts keep the keys it applies to from
	/// the program.
	pub fn accepts<A: 'static>(&self, ui: &Ui<A>, op: EditOp<'_>) -> bool {
		let st = self.st.borrow();
		if open_picker(ui, &st).is_some_and(|(_, m)| picker_takes(m, op)) {
			return true;
		}
		if let Some(m) = focused_editor(&st) {
			if kinds::editor::keeps(m, op) {
				return true;
			}
			if kinds::editor::holds(m) {
				return false;
			}
		}
		edits_natively(ui, &st, op)
			&& st
				.focus
				.as_ref()
				.and_then(|id| st.nodes.get(id))
				.is_some_and(|m| {
					matches!(m.kind, Kind::Editor | Kind::Input) && kinds::editor::accepts(ui, m, op)
				})
	}

	/// Whether plain `PageUp` and `PageDown` page the pane instead of reaching
	/// the program, as a chat app's message field pages its history:
	/// `surface` is inline and not suspended (its `main` scrolls with the
	/// pane), the focus is the `dock`'s editor (omp's composer) and no list
	/// is open at its caret (omp's autocomplete, which pages with them).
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

	/// Applies `op` to the focused editor: keeps it for its program
	/// (typeahead, an empty [`Edited`]), or natively: its selection moves, or
	/// the host gets the `edit` event (its `sf` set) to send the program and
	/// text for the clipboard. `None` when it does not apply
	/// ([`View::accepts`]).
	pub fn edit<A: 'static>(&mut self, ui: &mut Ui<A>, op: EditOp<'_>) -> Option<Edited> {
		let mut st = self.st.borrow_mut();
		let st = &mut *st;
		let picker = open_picker(ui, st)
			.filter(|(_, m)| picker_takes(m, op))
			.map(|(id, _)| id.to_owned());
		if let Some(id) = picker {
			let sf = st.sf.clone();
			let m = st.nodes.get_mut(&id)?;
			let edited = picker_edit(ui, m, &id, &sf, op);
			st.dirty = true;
			return Some(edited);
		}
		let id = st.focus.clone()?;
		let m = st.nodes.get_mut(&id)?;
		if !matches!(m.kind, Kind::Editor | Kind::Input) {
			return None;
		}
		if kinds::editor::keep(ui, m, op) {
			st.refit.push(id);
			st.dirty = true;
			return Some(Edited::default());
		}
		if kinds::editor::holds(m) || !edits_natively(ui, st, op) {
			return None;
		}
		let m = st.nodes.get_mut(&id)?;
		let mut edited = kinds::editor::edit(ui, m, &id, op)?;
		if let Some(Value::Object(ev)) = &mut edited.event {
			ev.insert("sf".into(), Value::String(st.sf.clone()));
		}
		st.refit.push(id);
		st.dirty = true;
		Some(edited)
	}

	/// The host wrote `sent` to the program at the focused editor's caret
	/// ([`kinds::editor::sent`]): native editing and [`View::host_text`] work
	/// on what its text and caret will be until its frames show them.
	pub fn sent<A: 'static>(&mut self, ui: &Ui<A>, sent: EditSent<'_>) {
		let mut st = self.st.borrow_mut();
		let st = &mut *st;
		let Some(m) = st.focus.as_ref().and_then(|id| st.nodes.get_mut(id)) else {
			return;
		};
		if matches!(m.kind, Kind::Editor | Kind::Input) {
			kinds::editor::sent(ui, m, sent);
		}
	}

	/// The focused editor's text for the host's text system
	/// ([`kinds::editor::host_text`]) while `shown` (the host shows it
	/// there: Tern's focused pane, the editor its composer) and native
	/// editing applies to it (the setting is on and the program applies
	/// `edit` events); `None` otherwise.
	///
	/// While it is shown and the host's text interaction draws its caret and
	/// selection ([`stencil_ui::HostCaps::text_interaction`]), the editor
	/// is `.hosted` ([`kinds::editor::set_hosted`]); otherwise none is.
	pub fn host_text<A: 'static>(&mut self, ui: &mut Ui<A>, shown: bool) -> Option<HostText> {
		let mut st = self.st.borrow_mut();
		let st = &mut *st;
		let text = if shown && st.native_edit {
			st.focus
				.as_ref()
				.and_then(|id| st.nodes.get_mut(id))
				.filter(|m| matches!(m.kind, Kind::Editor | Kind::Input) && ui.contains(m.el))
				.and_then(|m| kinds::editor::host_text(ui, m))
		} else {
			None
		};
		let hosted = st
			.focus
			.clone()
			.filter(|_| text.is_some() && ui.host_config().caps.text_interaction);
		if st.hosted != hosted {
			if let Some(m) = st.hosted.as_ref().and_then(|id| st.nodes.get_mut(id)) {
				kinds::editor::set_hosted(ui, m, false);
			}
			st.hosted = hosted;
		}
		// Every time: a node drawn anew under the same id lost the mark, and
		// the typing expected at its caret follows the program's echoes.
		if let Some(m) = st.hosted.as_ref().and_then(|id| st.nodes.get_mut(id)) {
			kinds::editor::set_hosted(ui, m, true);
		}
		text
	}

	/// The host's text system moved the focused editor's selection to
	/// `anchor..focus`: UTF-16 offsets into the text [`View::host_text`]
	/// last gave ([`kinds::editor::select`]). Returns the `edit` event (its
	/// `sf` set) to send the program when its caret moved; `None` when
	/// native editing does not apply.
	pub fn host_select<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		anchor: usize,
		focus: usize,
	) -> Option<Edited> {
		let mut st = self.st.borrow_mut();
		let st = &mut *st;
		if !st.native_edit {
			return None;
		}
		let id = st.focus.clone()?;
		let m = st
			.nodes
			.get_mut(&id)
			.filter(|m| matches!(m.kind, Kind::Editor | Kind::Input))?;
		if kinds::editor::holds(m) {
			return None;
		}
		let mut edited = kinds::editor::select(ui, m, &id, anchor, focus)?;
		if let Some(Value::Object(ev)) = &mut edited.event {
			ev.insert("sf".into(), Value::String(st.sf.clone()));
		}
		st.refit.push(id);
		st.dirty = true;
		Some(edited)
	}

	/// Takes the typing the program has yet to get (typeahead): the text a
	/// field sent as its prop cleared that the host has not taken
	/// ([`Output::Typed`], which [`View::take`] hands over only after the
	/// next draw), then what the focused editor still keeps
	/// ([`kinds::editor::send_kept`]). Hosts write it to the program, as
	/// typed, ahead of the key about to go to it, so keys typed since the
	/// prop cleared never overtake it. `None` when there is none.
	pub fn send_kept(&mut self) -> Option<String> {
		let mut st = self.st.borrow_mut();
		let st = &mut *st;
		let mut text = String::new();
		for out in st.out.extract_if(.., |out| matches!(out, Output::Typed(_))) {
			if let Output::Typed(sent) = out {
				text.push_str(&sent);
			}
		}
		let kept = st
			.focus
			.as_ref()
			.and_then(|id| st.nodes.get_mut(id))
			.filter(|m| matches!(m.kind, Kind::Editor | Kind::Input))
			.and_then(kinds::editor::send_kept);
		if let Some(kept) = kept {
			text.push_str(&kept);
		}
		(!text.is_empty()).then_some(text)
	}

	/// Whether the focused editor is a `secret` field: the host's input
	/// field standing in for it takes a password
	/// ([`stencil_ui::Document::set_secret`]).
	pub fn secret(&self) -> bool {
		let st = self.st.borrow();
		st.focus
			.as_ref()
			.and_then(|id| st.nodes.get(id))
			.is_some_and(|m| {
				matches!(m.kind, Kind::Editor | Kind::Input) && kinds::editor::is_secret(m)
			})
	}

	/// Draws the host's IME composition `preedit` at the focused editor's
	/// caret, and none in any other (`None`: no composition). Keys and the
	/// commit still go to the program, whose next frame shows the text; a
	/// pointer action commits it first ([`commit_composition`]).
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
		let hit = ui.hit_test(at[0], at[1])?;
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

	/// The id of the native view command block `block` (a `block` node of
	/// `surface`) shows, `None` while it shows its raw output: the user's
	/// Native/Raw pick, else [`Env::native_output`] as last synced.
	pub fn block_native<'s>(&self, surface: &'s Surface, block: &str) -> Option<&'s str> {
		let doc = surface.doc();
		let st = self.st.borrow();
		kinds::block::shown_native(&st, doc, doc.get(block)?, st.native_output)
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
		st.estimate(ui, surface.doc(), id)
	}

	/// Where the output of run `id` ([`Output::Run`]) is in `main`'s px
	/// (top and height), for a host scrolling to it: its output panel while
	/// its code block is drawn, else its `md` node as [`View::offset`] has
	/// it. `None` for a run the view no longer keeps.
	pub fn run_offset<A: 'static>(
		&self,
		ui: &mut Ui<A>,
		surface: &Surface,
		id: RunId,
	) -> Option<(f32, f32)> {
		let node = {
			let st = self.st.borrow();
			let main = st.regions[0];
			let (el, node) = kinds::run::place(&st, ui, id)?;
			if let Some(el) = el.filter(|&el| ui.ancestors(el).any(|a| a == main)) {
				let (r, top) = (ui.rect(el), ui.rect(main));
				return Some((r.y - top.y, r.h));
			}
			node.to_owned()
		};
		self.offset(ui, surface, &node)
	}

	/// The chat's prompts (`main`'s blocks whose chat part is `prompt`) as the
	/// scrollbar marks of the surface's block
	/// ([`stencil_termview::Grid::set_marks`]): each one's top in the block,
	/// where the reply after it starts and its text. `None` while they are as
	/// last reported.
	///
	/// In step with `main`, every top is where the engine places its block
	/// ([`Ui::item_top`]: as laid out while mounted, else by the extents
	/// the last layout measured, which the host lays the block out by): a
	/// prompt keeps its mark as its block is mounted and released, and the
	/// marks move only when the extents do ([`View::items_revision`]). Out
	/// of step, a drawn prompt is read off its box and the others are
	/// estimated.
	pub fn marks<A: 'static>(&self, ui: &mut Ui<A>, surface: &Surface) -> Option<Vec<Mark>> {
		let mut st = self.st.borrow_mut();
		let st = &mut *st;
		let doc = surface.doc();
		let main = st.regions[0];
		// `main`'s padding box in its block.
		let base = ui
			.parent(main)
			.map_or_default(|block| ui.offset_in(main, block)[1] + ui.node(main).layout().border[0]);
		let mut origin = None;
		let main_node = doc.get("main");
		let ids = main_node.map_or_default(Node::children);
		// In step with `main`, the engine has every block as its item and
		// `blocks` whether it is a prompt: no block's id or props need
		// looking up.
		let blocks = &st.blocks;
		let len = ui.items_len(main);
		let in_step = main_node.is_some_and(|m| m.version() == blocks.version)
			&& len == ids.len()
			&& blocks.prompts.len() == ids.len();
		let unknown = st.text_line().mul_add(ESTIMATE_LINES, st.spacing.0);
		// Where item `i` starts in the block, and the reply after it: the
		// next block taking room.
		let top_of = |ui: &Ui<A>, i: usize| base + ui.item_top(main, i);
		let reply_of = |ui: &Ui<A>, i: usize| {
			(i + 1..len)
				.find(|&j| ui.item_extent(main, j).px > 0.0)
				.map(|j| top_of(ui, j))
		};
		let (mut n, mut y, mut changed) = (0, st.spacing.1, false);
		for (i, id) in ids.iter().enumerate() {
			let below = y;
			y += unknown;
			let prompt = if in_step {
				blocks.prompts[i]
			} else {
				doc.get(id).is_some_and(is_prompt)
			};
			if !prompt {
				continue;
			}
			let Some(node) = doc.get(id) else {
				continue;
			};
			let drawn = st
				.nodes
				.get(&**id)
				.filter(|m| !in_step && ui.contains(m.el) && ui.ancestors(m.el).any(|a| a == main));
			let (top, reply) = if in_step {
				(top_of(ui, i), reply_of(ui, i))
			} else if let Some(m) = drawn {
				let origin = *origin.get_or_insert_with(|| ui.rect(main).y);
				(ui.rect(m.el).y - origin, None)
			} else {
				(below, None)
			};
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
					if (p.mark.top - top).abs() >= 0.5
						|| p.mark.reply.is_some() != reply.is_some()
						|| p
							.mark
							.reply
							.zip(reply)
							.is_some_and(|(was, now)| (was - now).abs() >= 0.5)
					{
						p.mark.top = top;
						p.mark.reply = reply;
						changed = true;
					}
				},
				_ => {
					let mark = Mark { top, reply, label: prompt_label(doc, node).into() };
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
	/// Returns what the host must still do about its media viewers, as it
	/// would on [`View::take`]'s outputs: the [`Output::Media`] and
	/// [`Output::Unmedia`] not taken yet, then an [`Output::Unmedia`] for
	/// every `media` slot still mounted. The other untaken outputs are
	/// dropped with the view.
	#[must_use]
	pub fn unmount<A: 'static>(self, ui: &mut Ui<A>) -> Vec<Output> {
		let mut st = self.st.borrow_mut();
		let st = &mut *st;
		let mut out: Vec<Output> = std::mem::take(&mut st.out)
			.into_iter()
			.filter(|o| matches!(o, Output::Media { .. } | Output::Unmedia { .. }))
			.collect();
		for m in st.nodes.values().chain(st.orphans.values()) {
			kinds::viewer::unmount(&mut out, m);
		}
		for m in st.nodes.values_mut().chain(st.orphans.values_mut()) {
			kinds::web::discard(ui, &mut st.webs, m);
		}
		kinds::web::clear(ui, &mut st.webs, st.regions);
		st.images.clear(ui);
		for (name, _) in &st.sheets {
			ui.remove_sheet(&sheet_name(&st.scope, name));
		}
		// A whole view goes, often as the one replacing it mounts: its nodes'
		// storage is freed over the frames after.
		for &el in &st.regions {
			ui.discard(el);
		}
		out
	}
}

/// A quiet, full-pane crash page; its game sleeps until explicitly started.
fn notice<A: HasUi>(ui: &mut Ui<A>, main: NodeId, why: &str, reload: &Rc<Cell<bool>>) -> Crashed {
	let node = |ui: &mut Ui<A>, parent: NodeId, tag: Tag, class: &str| {
		let el = ui.create(tag);
		ui.add_class(el, class);
		ui.append(parent, el);
		el
	};
	ui.add_class(main, "sf-crashed");
	let page = node(ui, main, Tag::Div, "sf-crash");
	let inner = node(ui, page, Tag::Div, "sf-crash-in");
	let icon = node(ui, inner, Tag::Div, "sf-crash-icon");
	ui.set_attr(icon, "aria-hidden", "true");
	// Original inline pixel art: a dog-eared page with a small sad face.
	for class in ["fold", "eye left", "eye right", "mouth"] {
		let pixel = node(ui, icon, Tag::Span, "sf-crash-pixel");
		for class in class.split_whitespace() {
			ui.add_class(pixel, class);
		}
	}
	let title = node(ui, inner, Tag::H1, "sf-crash-title");
	ui.append_text(title, "Aw, Snap!");
	let text = node(ui, inner, Tag::Div, "sf-crash-copy");
	// The phone's copy says what Reload keeps (crash.css).
	ui.append_text(text, "This pane crashed. Reload it to try again");
	let kept = node(ui, text, Tag::Span, "sf-crash-kept");
	ui.append_text(kept, "; the shell's session and scrollback are kept");
	ui.append_text(text, ".");
	let details = node(ui, inner, Tag::Div, "sf-crash-details");
	ui.set_attr(details, "role", "status");
	ui.append_text(details, why);
	let button = node(ui, inner, Tag::Button, "sf-crash-reload");
	ui.set_attr(button, "title", "Reload this pane");
	ui.append_text(button, "Reload");
	let reload = Rc::clone(reload);
	ui.on(button, EventKind::Click, move |app: &mut A, ev| {
		reload.set(true);
		let ui = app.ui();
		let now = ui.now;
		ui.wake_at(now);
		ev.stop();
	});
	Crashed { page, game: crate::dino::Dino::mount(ui, inner), why: why.to_owned() }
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
		let mut hasher = stencil_hash::hasher();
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
	let text = first_md(doc, node).map_or_default(Node::text);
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

/// Resolves queued pointer actions against the document.
fn resolve_acts<A: HasUi>(cx: &mut Cx<'_, A>) {
	for Act { id, item, what, mods } in std::mem::take(&mut cx.st.acts) {
		let Some(node) = cx.doc().get(&id) else {
			continue;
		};
		let act = match what {
			Do::Flip => {
				kinds::el::changed(cx, node);
				continue;
			},
			Do::CopyThought => {
				let text = crate::thoughts::text(cx.doc(), node);
				if !text.is_empty() {
					cx.st.out.push(Output::Copy { text, node: Some(id) });
				}
				continue;
			},
			Do::Action(act) => act,
		};
		if item.is_none() && crate::agents::local(cx, &id, &act) {
			continue;
		}
		if cx.st.phone
			&& let Some(h) = crate::hold::feel(node, &act)
		{
			cx.st.out.push(Output::Haptic(h));
		}
		if let Some(item) = item {
			resolve_item_act(cx, &id, node, &item, &act, mods);
			continue;
		}
		match act.as_str() {
			"toggle" => {
				if !cx.st.toggle(cx.ui, &id) {
					send_action(cx, &id, node, &act, None, mods);
				}
			},
			"copy" => {
				// A node with an `href` (a "Copy link" button) copies the link, not
				// its label; a command block copies its raw output as plain text.
				// With nothing to copy, the action is the plugin's.
				let text = if node.kind() == Kind::Block {
					cx.surface.block_text().unwrap_or_default()
				} else {
					Props(node.props())
						.str("href")
						.map_or_else(|| copy_text(cx.doc(), node), str::to_owned)
				};
				if text.is_empty() {
					send_action(cx, &id, node, &act, None, mods);
				} else {
					cx.st.out.push(Output::Copy { text, node: Some(id) });
				}
			},
			"open" => {
				let p = Props(node.props());
				match p.str("href").or_else(|| p.str("path")) {
					Some(target) => cx
						.st
						.out
						.push(Output::Open { target: target.to_owned(), mods }),
					None => send_action(cx, &id, node, &act, None, mods),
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
					None => {
						if let Some((_, z)) = zoomed(node) {
							(vec![z], 0)
						} else {
							send_action(cx, &id, node, &act, None, mods);
							continue;
						}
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
			_ => send_action(cx, &id, node, &act, None, mods),
		}
	}
}

/// Resolves action `act` on row `item` of `node` (a `table` row): `select`
/// and `activate` name the row to the program, `copy` copies its cells, and
/// the rest are `action` events carrying `item`.
fn resolve_item_act<A: HasUi>(
	cx: &mut Cx<'_, A>,
	id: &str,
	node: &Node,
	item: &str,
	act: &str,
	mods: Modifiers,
) {
	match act {
		"select" | "activate" => cx.st.event(json!({ "ev": act, "id": id, "item": item })),
		"copy" => {
			let text = kinds::data::row_text(node, item).unwrap_or_default();
			cx.st
				.out
				.push(Output::Copy { text, node: Some(id.to_owned()) });
		},
		_ => send_action(cx, id, node, act, Some(item), mods),
	}
}

/// Tells the program about action `act` on `node` (`{"ev":"action"}`): a
/// custom action, or a built-in one with nothing to act on (`toggle` on a
/// node that does not fold, `open` without an `href` or `path`, `zoom` off
/// an image), which would otherwise do nothing at all.
fn send_action<A: HasUi>(
	cx: &mut Cx<'_, A>,
	id: &str,
	node: &Node,
	act: &str,
	item: Option<&str>,
	mods: Modifiers,
) {
	// `act=value` (a picker's scope menu) sends the value apart.
	let mut ev = match act.split_once('=') {
		Some((act, value)) => json!({ "ev": "action", "id": id, "act": act, "value": value }),
		None => json!({ "ev": "action", "id": id, "act": act }),
	};
	if let Some(item) = item {
		ev["item"] = json!(item);
	} else if let Some(checked) = menu_check(cx.st, id, act) {
		// A check or radio entry of the node's context menu: its new state.
		ev["checked"] = json!(checked);
	}
	let names: Vec<&str> =
		[(mods.shift, "shift"), (mods.secondary, "ctrl"), (mods.alt, "alt"), (mods.primary, "meta")]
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
}

/// The state choosing check or radio entry `act` of node `id`'s `actions.menu`
/// gives it (a radio stays on); `None` for any other entry.
fn menu_check(st: &State, id: &str, act: &str) -> Option<bool> {
	fn find<'a>(items: &'a [MenuItem], act: &str) -> Option<&'a MenuItem> {
		items.iter().find_map(|i| {
			if i.act == act {
				Some(i)
			} else {
				find(&i.items, act)
			}
		})
	}
	let item = find(&st.actions.get(id)?.menu, act)?;
	let on = item.checked?;
	Some(item.radio.is_some() || !on)
}

/// The text `copy` puts on the clipboard: markdown source for `md`, raw
/// text for `code`/`ansi`/`text`, else the subtree's leaf text (an `el`'s
/// own text first).
pub(crate) fn copy_text(doc: &Document, node: &Node) -> String {
	if node.kind() == Kind::Stacktrace {
		return kinds::stacktrace::text(node);
	}
	if !node.text().is_empty() && node.kind() != Kind::El {
		return node.text().to_owned();
	}
	let p = Props(node.props());
	let own = text::copy(&p.spans_or_text());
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

/// What omp's viewing row calls its main session among the levels above a
/// subagent ([`View::crumbs`]): its way back names no agent.
const MAIN_LEVEL: &str = "Main";

/// A level above the subagent omp shows ([`ancestors`]).
pub(crate) struct Level {
	/// What it is called.
	pub(crate) label: String,
	/// The node whose click goes there.
	pub(crate) node:  String,
	/// That click's action.
	pub(crate) act:   String,
}

/// The levels above the subagent the dock shows, root first: the main
/// session (the composer's `exit` part), then each `crumb` part in order,
/// each with a click action. Empty without a way back.
pub(crate) fn ancestors(doc: &Document) -> Vec<Level> {
	let Some(dock) = doc.get("dock") else {
		return Vec::new();
	};
	let mut root = None;
	let mut crumbs = Vec::new();
	let mut stack = vec![dock];
	while let Some(node) = stack.pop() {
		let p = Props(node.props());
		let level = part::composer(node);
		if matches!(level, Some("exit" | "crumb"))
			&& let Some(act) = p.obj("actions").and_then(|a| a.str("click"))
		{
			let exit = level == Some("exit");
			let level = Level {
				label: if exit {
					MAIN_LEVEL.to_owned()
				} else {
					p.str("text").unwrap_or_default().to_owned()
				},
				node:  node.id().to_owned(),
				act:   act.to_owned(),
			};
			if exit {
				root = Some(level);
			} else {
				crumbs.push(level);
			}
		}
		let at = stack.len();
		stack.extend(doc.children(node));
		stack[at..].reverse();
	}
	let Some(root) = root else {
		return Vec::new();
	};
	let mut out = Vec::with_capacity(crumbs.len() + 1);
	out.push(root);
	out.extend(crumbs);
	out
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

/// The chat's welcome card while `doc`'s transcript has nothing said yet:
/// `main` holds the card (a `card` whose chat part is `welcome`) and
/// otherwise only what a chat shows before the first prompt (spacers,
/// toasts, role-less text, notices). Stops at the first child that is none
/// of these, so a long transcript costs its first few children.
fn opening(doc: &Document) -> Option<&Node> {
	let mut welcome = None;
	for node in doc.children(doc.get("main")?) {
		match (node.kind(), part::chat(node)) {
			(Kind::Card, Some(part::Chat::Welcome)) => welcome = Some(node),
			(_, Some(part::Chat::Notice)) => {},
			(Kind::Spacer | Kind::Toast, _) => {},
			(Kind::Text, None) if Props(node.props()).str("role").is_none() => {},
			_ => return None,
		}
	}
	welcome
}

/// The dock's composer column (omp's `omp.editor*`) node in `doc`, if omp
/// shows one.
pub(crate) fn composer_node<'d>(st: &State, doc: &'d Document) -> Option<&'d Node> {
	let [col, _] = composer_parts(st, doc);
	col
}

/// The bar (`omp.composer.bar`) of the dock's composer ([`composer_node`]).
pub(crate) fn composer_bar<'d>(st: &State, doc: &'d Document) -> Option<&'d Node> {
	let [_, bar] = composer_parts(st, doc);
	bar
}

/// The dock's composer column and its bar, searched for again only once the
/// dock's subtree stamp moved ([`ComposerIds`]).
fn composer_parts<'d>(st: &State, doc: &'d Document) -> [Option<&'d Node>; 2] {
	let Some(dock) = doc.get("dock") else {
		return [None, None];
	};
	let mut ids = st.composer.borrow_mut();
	if ids.at != Some(dock.subtree()) {
		let col = find(doc, dock, |n| part::composer(n) == Some("composer"));
		let bar = col.and_then(|col| find(doc, col, |n| part::composer(n) == Some("bar")));
		*ids = ComposerIds {
			at:  Some(dock.subtree()),
			col: col.map(|n| n.id().into()),
			bar: bar.map(|n| n.id().into()),
		};
	}
	[ids.col.as_deref(), ids.bar.as_deref()].map(|id| id.and_then(|id| doc.get(id)))
}

/// The dock's composer ([`composer_node`]) as drawn.
pub(crate) fn composer<A: HasUi>(cx: &Cx<'_, A>) -> Option<NodeId> {
	Some(cx.st.nodes.get(composer_node(cx.st, cx.doc())?.id())?.el)
}

/// The focused node, when it is an `editor` or `input` drawn.
fn focused_editor(st: &State) -> Option<&Mounted> {
	let m = st.nodes.get(st.focus.as_ref()?)?;
	matches!(m.kind, Kind::Editor | Kind::Input).then_some(m)
}

/// The picker open in `layer` (its node id and mounted state), when there is
/// one: its query is the field select all works on ([`picker_takes`]).
fn open_picker<'s, A: 'static>(ui: &Ui<A>, st: &'s State) -> Option<(&'s String, &'s Mounted)> {
	let layer = st.regions[2];
	st.nodes.iter().find(|(_, m)| {
		m.kind == Kind::Picker && ui.contains(m.el) && ui.ancestors(m.el).any(|a| a == layer)
	})
}

/// Whether picker `m` takes `op` for its program's query, which the
/// program keeps and edits from its keys: select all while it has a query
/// ([`kinds::picker::select_all`]), and, while that is selected, what
/// replaces or takes it (typing, a paste, ⌫ and the deletes, cut, copy).
/// Every other key stays the program's.
fn picker_takes(m: &Mounted, op: EditOp<'_>) -> bool {
	if kinds::picker::query(m).is_none() {
		return false;
	}
	match op {
		EditOp::Command(EditCommand::SelectAll) => true,
		EditOp::Insert(_) => kinds::picker::selected(m),
		EditOp::Command(cmd) => {
			kinds::picker::selected(m)
				&& matches!(
					cmd,
					EditCommand::Copy
						| EditCommand::Cut
						| EditCommand::DeleteBackward
						| EditCommand::DeleteForward
						| EditCommand::DeleteWordBackward
						| EditCommand::DeleteWordForward
						| EditCommand::DeleteToLineStart
				)
		},
	}
}

/// Applies `op` to picker `m`'s (node `id`, surface `sf`) query
/// ([`picker_takes`]): select all selects it whole; copy copies it; with it
/// selected, cut, a delete or typing asks the program to clear it (the
/// picker's `clear` action) and ends the selection, typed text then going
/// on to the program as typed ([`Edited::pass`]).
fn picker_edit<A: 'static>(
	ui: &mut Ui<A>,
	m: &mut Mounted,
	id: &str,
	sf: &str,
	op: EditOp<'_>,
) -> Edited {
	let query = kinds::picker::query(m).unwrap_or_default().to_owned();
	let clear = || Some(json!({ "ev": "action", "id": id, "act": "clear", "sf": sf }));
	let edited = match op {
		EditOp::Command(EditCommand::SelectAll) => {
			kinds::picker::select_all(ui, m, true);
			return Edited::default();
		},
		EditOp::Command(EditCommand::Copy) => {
			return Edited { copy: Some(Copied::text(query)), ..Edited::default() };
		},
		EditOp::Command(EditCommand::Cut) => {
			Edited { event: clear(), copy: Some(Copied::text(query)), ..Edited::default() }
		},
		EditOp::Insert(_) => Edited { event: clear(), pass: true, ..Edited::default() },
		EditOp::Command(_) => Edited { event: clear(), ..Edited::default() },
	};
	kinds::picker::select_all(ui, m, false);
	edited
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
					.attr(c, "data-composer-part")
					.and_then(|v| v.text())
					.is_some_and(|r| matches!(&*r, "fold-row" | "attachments"))
		})
		.collect()
}

/// Measures new folded rows and remembers open heights at the frame's layout.
fn measure_fold<A: HasUi>(cx: &mut Cx<'_, A>) {
	if cx.st.folded {
		for row in std::mem::take(&mut cx.st.fold_due) {
			if cx.ui.contains(row) {
				let h = cx.ui.box_size(row).h;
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
		let h = cx.ui.box_size(row).h;
		if h > 0.0 {
			cx.st.fold_h.insert(row, h);
		}
	}
}

/// Moves a row from its last laid-out height to its new cap without a flush.
fn fold_row<A: HasUi>(cx: &mut Cx<'_, A>, row: NodeId, height: f32) {
	let from = cx.st.css(cx.ui.box_size(row).h);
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

/// Whether the dock's composer folds to its one row: the pane lost the keys
/// ([`Env::focused`]) where the user ([`Env::fold_unfocused`]) and the
/// composer (`foldUnfocused`) let it fold, or the program folds it itself
/// (`folded`: its keys are elsewhere in its document, such as on omp's
/// question above the composer).
fn composer_folds<A>(env: &Env<'_, A>, st: &State, doc: &Document) -> bool {
	composer_node(st, doc).is_some_and(|n| {
		let p = Props(n.props());
		p.bool("folded").unwrap_or(false)
			|| (!env.focused && env.fold_unfocused && p.bool("foldUnfocused").unwrap_or(true))
	})
}

/// Folds from the last frame's geometry; unfolded rows grow freely once motion
/// lands.
fn sync_fold<A: HasUi>(cx: &mut Cx<'_, A>) {
	let folded = composer_folds(cx.env, cx.st, cx.doc());
	let flipped = cx.st.folded != folded;
	cx.st.folded = folded;
	let rows = composer_rows(cx);
	cx.st.fold_h.retain(|row, _| cx.ui.contains(*row));
	cx.st.fold_anims.retain(|row, _| cx.ui.contains(*row));
	if folded {
		cx.st.unfold_end = None;
		for &row in &rows {
			if !cx.env.reduce_motion && !cx.ui.node(row).layout().has_box {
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
		&& let Some(chips) = find(doc, col, |n| part::composer(n) == Some("attachments"))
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
	let agent = crate::agents::caption(cx);
	let name = agent.as_deref().unwrap_or(cx.env.caption);
	let col = composer_node(cx.st, cx.doc());
	let draft = col.map_or_default(|col| draft(cx.doc(), col));
	let host = col
		.filter(|_| !name.is_empty() || !draft.is_empty())
		.and_then(|_| bar_el(cx));
	let editor = col
		.and_then(|col| find(cx.doc(), col, |n| n.kind() == Kind::Editor))
		.map(|n| n.id().to_owned());
	let old = cx.st.caption.take().filter(|c| cx.ui.contains(c.el));
	let Some(host) = host else {
		let Some(old) = old else {
			return false;
		};
		cx.ui.remove(old.el);
		return true;
	};
	let mut changed = false;
	let mut cap = match old {
		Some(cap) => cap,
		None => {
			let el = cx.ui.create(Tag::Div);
			cx.ui.add_class(el, "sf-deco");
			cx.ui.add_class(el, "sf-caption");
			// The folded row stands for the composer: a click on it brings the
			// keys to its editor, as a click into the editor does. A program
			// that folds its composer while its keys are elsewhere (`folded`)
			// unfolds it there.
			cx.on(el, EventKind::Click, |st, _, _| {
				let id = st.caption.as_ref().and_then(|c| c.editor.clone());
				if let Some(id) = id.filter(|id| st.focus.as_ref() != Some(id)) {
					st.event(json!({ "ev": "focus", "id": id }));
				}
			});
			Caption { el, name: String::new(), draft: String::new(), editor: None }
		},
	};
	cap.editor = editor;
	if cx.ui.parent(cap.el) != Some(host) {
		let first = cx.ui.children(host).first().copied();
		cx.ui.insert_before(host, cap.el, first);
		changed = true;
	}
	cx.ui.toggle_class(cap.el, "ag-viewing", agent.is_some());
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
	let host = bar_el(cx).zip(crate::icons::named(app));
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

/// The composer's own buttons, whose press is never a paste: +, Send,
/// Stop and Skip & send.
const COMPOSER_BUTTONS: &str = concat!(
	".sf-attach,",
	"[data-role='omp.composer.send'],",
	"[data-role='omp.composer.stop'],",
	"[data-role='omp.composer.skip']",
);

/// A finger held on the dock's composer outside its focused field (the bar
/// and its chips, the folded caption, the card around the text): the
/// composer's, never the pane's context menu, which is no menu for a
/// thumb. What a finger holds a composer for is Paste: the host is asked
/// for the field's menu where the finger is ([`Output::FieldMenu`]), as a
/// hold in the field asks on its lift ([`kinds::editor`]). Held on one of
/// its buttons ([`COMPOSER_BUTTONS`]), nothing opens.
fn composer_hold<A: 'static>(st: &mut State, ui: &Ui<A>, ev: &mut Event) {
	// The finger's own press is still down (an assistive context menu
	// request has none, and a mouse's secondary button is the pane's).
	if ev.button != PointerButton::Secondary
		|| !ui.direct(ev.pointer)
		|| ui.input().pressed() != Some(PointerButton::Primary)
		|| ui
			.closest(ev.target, "[data-composer-part='composer']")
			.is_none()
	{
		return;
	}
	ev.prevent();
	ev.stop();
	if ui.closest(ev.target, COMPOSER_BUTTONS).is_none() {
		st.out.push(Output::FieldMenu { x: ev.x, y: ev.y });
	}
}

/// Keeps + as a `button.sf-deco.sf-attach` leading the dock's composer bar
/// (after the program's mark) while the host can attach to the prompt
/// ([`Env::attach`]): a tap asks the host what to attach
/// ([`Output::Attach`]). Nowhere without a bar. True when the DOM changed.
fn sync_attach<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let host = bar_el(cx).filter(|_| cx.env.attach);
	let old = cx.st.attach.take().filter(|&el| cx.ui.contains(el));
	let Some(host) = host else {
		let Some(el) = old else {
			return false;
		};
		cx.ui.remove(el);
		return true;
	};
	let el = old.unwrap_or_else(|| {
		let el = cx.ui.create(Tag::Button);
		cx.ui.add_class(el, "sf-deco");
		cx.ui.add_class(el, "sf-attach");
		cx.ui.set_attr(el, "aria-label", "Attach");
		cx.ui.set_attr(el, "title", "Attach");
		cx.ui.set_attr(el, "aria-haspopup", "menu");
		chips::append_icon(cx.ui, el, Icon::Plus);
		// The keys stay in the prompt: its keyboard, and the composer on
		// it, stay put under the menu.
		cx.on(el, EventKind::PointerDown, |_, _, ev| ev.keep_focus());
		cx.on(el, EventKind::Click, move |st, _, ev| {
			ev.stop();
			st.out.push(Output::Attach { anchor: el });
		});
		el
	});
	// After the mark when it leads the bar, else first.
	let brand = cx
		.st
		.brand
		.as_ref()
		.map(|&(b, _)| b)
		.filter(|&b| cx.ui.parent(b) == Some(host));
	let kids = cx.ui.children(host);
	let at = brand
		.and_then(|b| kids.iter().position(|&k| k == b))
		.map_or(0, |i| i + 1);
	let next = kids.get(at).copied();
	let placed = next == Some(el);
	if !placed {
		cx.ui.insert_before(host, el, next);
	}
	cx.st.attach = Some(el);
	!placed
}

/// Keeps the composer's place in an empty chat ([`State::fresh`]) as a
/// `div.sf-deco.sf-slot` closing the welcome card ([`opening`]): `.open`
/// while fresh, as tall as the dock with room around it (the chat sheet's,
/// by the host's `--tv-dock-h`), where the host seats the dock
/// ([`View::slot`]). Once something is said it closes (the sheet's
/// transition) and stays, empty, with its card. True when the DOM changed.
fn sync_slot<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let old = cx.st.slot.filter(|&el| cx.ui.contains(el));
	let card = cx
		.st
		.fresh
		.then(|| opening(cx.doc()))
		.flatten()
		.and_then(|n| cx.st.nodes.get(n.id()))
		.map(|m| m.el);
	let Some(card) = card else {
		if let Some(el) = old {
			cx.ui.toggle_class(el, "open", false);
		}
		cx.st.slot = old;
		return false;
	};
	let el = old.unwrap_or_else(|| {
		let el = cx.ui.create(Tag::Div);
		cx.ui.add_class(el, "sf-deco");
		cx.ui.add_class(el, "sf-slot");
		cx.ui.set_attr(el, "aria-hidden", "true");
		el
	});
	let moved = cx.ui.children(card).last() != Some(&el);
	if moved {
		cx.ui.append(card, el);
	}
	cx.ui.toggle_class(el, "open", true);
	cx.st.slot = Some(el);
	moved
}

/// Keeps the directory the program works in ([`Env::place`]) as a
/// `div.sf-deco.sf-place` in the dock's composer bar, before omp's facts
/// (`omp.composer.extras`, else at the bar's end): its icon, then the
/// label's leading directories (`span.sf-place-dir`, ellipsized first), the
/// `/` after them (`span.sf-place-sep`) and its last directory
/// (`span.sf-place-leaf`), the whole path in its tooltip. Nowhere
/// without a bar or a place. True when the DOM changed.
fn sync_place<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let place = cx.env.place;
	let col = composer_node(cx.st, cx.doc()).filter(|_| !place.label.is_empty());
	let host = col.and_then(|_| bar_el(cx));
	let extras = col
		.and_then(|col| find(cx.doc(), col, |n| part::composer(n) == Some("extras")))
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

/// Fills place chip `el` with `place`: its icon, then, when the label has a
/// `/` before its last directory, `span.sf-place-dir` (the label before
/// that `/`, absent for a root's `/tmp`) and `span.sf-place-sep` (the `/`),
/// then `span.sf-place-leaf`; the path as the tooltip. The `/` stands apart
/// so that an ellipsized dir still reads as a path (`stencil/cra…/src`).
fn draw_place<A: 'static>(ui: &mut Ui<A>, el: NodeId, place: Place<'_>) {
	ui.clear_children(el);
	chips::append_icon(ui, el, place.icon);
	let label = place.label;
	let (dir, sep, leaf) = match label.trim_end_matches('/').rfind('/') {
		Some(i) => (&label[..i], "/", &label[i + 1..]),
		None => ("", "", label),
	};
	for (class, text) in [("sf-place-dir", dir), ("sf-place-sep", sep), ("sf-place-leaf", leaf)] {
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

/// Keeps what the host knows of the program besides its directory
/// ([`Env::tags`]) as a `div.sf-deco.sf-tags` in the dock's composer bar,
/// right after the place chip (else where that would go, [`sync_place`]):
/// `span.sf-profile` naming the omp profile (omp's mark, then the name) and
/// `span.sf-pull` (a link) with the branch's pull request (`#123`, its title in
/// the tooltip), which opens it ([`Output::Open`]). Nowhere without a bar or a
/// tag. True when the DOM changed.
fn sync_tags<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let tags = cx.env.tags;
	let shown = !tags.profile.is_empty() || tags.pull.is_some();
	let col = composer_node(cx.st, cx.doc()).filter(|_| shown);
	let host = col.and_then(|_| bar_el(cx));
	let extras = col
		.and_then(|col| find(cx.doc(), col, |n| part::composer(n) == Some("extras")))
		.and_then(|n| cx.st.nodes.get(n.id()))
		.map(|m| m.el);
	let old = cx.st.tags.take().filter(|(el, _)| cx.ui.contains(*el));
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
		cx.ui.add_class(el, "sf-tags");
		cx.on(el, EventKind::Click, |st: &mut State, ui, ev| {
			let Some(pull) = ui.closest(ev.target, ".sf-pull") else {
				return;
			};
			let Some(url) = ui.attr(pull, "data-href").and_then(|v| v.text()) else {
				return;
			};
			ev.stop();
			st.out
				.push(Output::Open { target: url.into_owned(), mods: ev.mods });
		});
		(el, Tagged::default())
	});
	// After the place chip when it is drawn, else before omp's facts.
	let place = cx
		.st
		.place
		.as_ref()
		.map(|&(p, _)| p)
		.filter(|&p| cx.ui.parent(p) == Some(host));
	let kids = cx.ui.children(host);
	let before = match place {
		Some(p) => kids
			.iter()
			.position(|&k| k == p)
			.and_then(|i| kids.get(i + 1).copied())
			.filter(|&k| k != el),
		None => extras.filter(|&e| cx.ui.parent(e) == Some(host)),
	};
	let at = kids.iter().position(|&k| k == el);
	let placed = at.is_some_and(|i| match (place, before) {
		(Some(p), _) => i > 0 && kids[i - 1] == p,
		(None, Some(b)) => kids.get(i + 1) == Some(&b),
		(None, None) => i + 1 == kids.len(),
	});
	if !placed {
		cx.ui.insert_before(host, el, before);
		changed = true;
	}
	if !drawn.holds(tags) {
		draw_tags(cx.ui, el, tags);
		drawn.set(tags);
		changed = true;
	}
	cx.st.tags = Some((el, drawn));
	changed
}

/// Fills tags chip `el` with `tags` ([`sync_tags`]).
fn draw_tags<A: 'static>(ui: &mut Ui<A>, el: NodeId, tags: Tags<'_>) {
	ui.clear_children(el);
	if !tags.profile.is_empty() {
		let s = ui.create(Tag::Span);
		ui.add_class(s, "sf-profile");
		chips::append_icon(ui, s, Icon::PiMark);
		let t = ui.create(Tag::Span);
		ui.append_text(t, tags.profile);
		ui.append(s, t);
		ui.set_attr(s, "title", format!("omp profile {}", tags.profile));
		ui.append(el, s);
	}
	if let Some(pull) = tags.pull {
		let a = ui.create(Tag::Span);
		ui.add_class(a, "sf-pull");
		ui.set_attr(a, "role", "link");
		ui.set_attr(a, "data-href", pull.url.to_owned());
		chips::append_icon(ui, a, Icon::Merge);
		let t = ui.create(Tag::Span);
		ui.append_text(t, &format!("#{}", pull.number));
		ui.append(a, t);
		let title = if pull.title.is_empty() {
			format!("Pull request #{}: open it", pull.number)
		} else {
			format!("#{} {}", pull.number, pull.title)
		};
		ui.set_attr(a, "aria-label", format!("Pull request #{}", pull.number));
		ui.set_attr(a, "title", title);
		ui.append(el, a);
	}
}

/// Keeps the composer bar's model and effort chips, as last drawn, in an
/// open ask (a composer that [`part::asks`], which takes the draft's place and
/// its bar with it) as a read-only `div.sf-deco.sf-ask-bar` in the ask's
/// footer (its [`part::ask_actions`] row, before the spacer that pushes the
/// answer actions to the end, else first), so it takes no height from the
/// question: `span.sf-ask-model` (the model's icon and name) and
/// `span.sf-ask-effort` (the level's glyph and label). Gone once the
/// composer returns. True when the DOM changed.
fn sync_ask_bar<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let doc = cx.doc();
	if let Some(bar) = composer_bar(cx.st, doc)
		&& cx.st.bar_chips.0 != Some(bar.subtree())
	{
		let chips = bar_chips(cx.st, doc, bar);
		cx.st.bar_chips = (Some(bar.subtree()), chips);
	}
	let chips = &cx.st.bar_chips.1;
	let shows = !chips.model.is_empty() || !chips.level.is_empty() || !chips.effort.is_empty();
	let actions = composer_node(cx.st, doc)
		.filter(|col| shows && part::asks(col))
		.and_then(|col| doc.children(col).filter(|n| part::ask_actions(n)).last());
	let host = actions.and_then(|n| cx.st.nodes.get(n.id())).map(|m| m.el);
	let spacer = actions
		.and_then(|n| doc.children(n).find(|k| k.kind() == Kind::Spacer))
		.and_then(|k| cx.st.nodes.get(k.id()))
		.map(|m| m.el);
	let old = cx.st.ask_bar.take().filter(|b| cx.ui.contains(b.el));
	let Some(host) = host else {
		let Some(old) = old else {
			return false;
		};
		cx.ui.remove(old.el);
		return true;
	};
	let mut changed = false;
	let mut drawn = old.unwrap_or_else(|| {
		let el = cx.ui.create(Tag::Div);
		cx.ui.add_class(el, "sf-deco");
		cx.ui.add_class(el, "sf-ask-bar");
		AskBar { el, shown: BarChips::default(), glyph: kinds::effort::Glyph::default() }
	});
	let before = spacer
		.filter(|&s| cx.ui.parent(s) == Some(host))
		.or_else(|| cx.ui.children(host).first().copied());
	let kids = cx.ui.children(host);
	let placed = kids
		.iter()
		.position(|&k| k == drawn.el)
		.is_some_and(|i| before.is_none_or(|b| b == drawn.el || kids.get(i + 1) == Some(&b)));
	if !placed {
		cx.ui
			.insert_before(host, drawn.el, before.filter(|&b| b != drawn.el));
		changed = true;
	}
	if drawn.shown != cx.st.bar_chips.1 {
		draw_ask_bar(cx.ui, drawn.el, &cx.st.bar_chips.1, &mut drawn.glyph);
		drawn.shown = cx.st.bar_chips.1.clone();
		changed = true;
	}
	cx.st.ask_bar = Some(drawn);
	changed
}

/// The model and effort chips of composer bar `bar`.
fn bar_chips(st: &State, doc: &Document, bar: &Node) -> BarChips {
	let mut out = BarChips::default();
	for n in doc.children(bar) {
		match part::composer(n) {
			Some("model") => {
				out.icon.clear();
				if let Some(name) = doc
					.children(n)
					.find(|k| k.kind() == Kind::Icon)
					.and_then(|k| Props(k.props()).str("name"))
				{
					out.icon.push_str(name);
				}
				out.model = copy_text(doc, n).replace('\n', " ");
			},
			Some("effort") => out.effort = copy_text(doc, n).replace('\n', " "),
			_ => {},
		}
	}
	out.level = kinds::effort::session(st, doc).map_or_default(|(_, level)| level);
	out
}

/// Fills ask bar `el` with `shown` (see [`sync_ask_bar`]), its effort glyph
/// drawn anew into `glyph`, still.
fn draw_ask_bar<A: 'static>(
	ui: &mut Ui<A>,
	el: NodeId,
	shown: &BarChips,
	glyph: &mut kinds::effort::Glyph,
) {
	ui.clear_children(el);
	*glyph = kinds::effort::Glyph::default();
	if !shown.model.is_empty() {
		let model = ui.create(Tag::Span);
		ui.add_class(model, "sf-ask-model");
		if let Some(icon) = crate::icons::named(&shown.icon) {
			chips::append_icon(ui, model, icon);
		}
		let name = ui.create(Tag::Span);
		ui.append_text(name, &shown.model);
		ui.append(model, name);
		ui.append(el, model);
	}
	if !shown.level.is_empty() || !shown.effort.is_empty() {
		let effort = ui.create(Tag::Span);
		ui.add_class(effort, "sf-ask-effort");
		if !shown.level.is_empty() {
			let g = ui.create(Tag::Span);
			ui.add_class(g, "sf-effort");
			kinds::effort::paint(ui, g, glyph, &shown.level, true);
			ui.append(effort, g);
		}
		if !shown.effort.is_empty() {
			let label = ui.create(Tag::Span);
			ui.append_text(label, &shown.effort);
			ui.append(effort, label);
		}
		ui.append(el, effort);
	}
	ui.set_attr(el, "title", "Model and thinking effort; change them once the question is answered");
}

/// The drawn element of the composer's bar ([`composer_bar`]).
fn bar_el<A: HasUi>(cx: &Cx<'_, A>) -> Option<NodeId> {
	composer_bar(cx.st, cx.doc())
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
/// `main` keeps its [`Blocks`] in step with the document rather than
/// walking every block: it mounts the blocks the engine wants
/// ([`mount_main`]), a streaming frame restamps the blocks stamped since the
/// last, and the work fold and thought chains are found again only when
/// what they read of a block ([`decor_sig`]) changed, marked again when
/// that or the blocks mounted changed. After a `reflow` (width, spacing or
/// look) the blocks never laid out are estimated again.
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
			cx.st.blocks = Blocks::new();
			cx.st.fill = None;
			cx.ui.remove_class(el, "sf-filling");
			cx.ui.clear_items(el);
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
	let mut decor = false;
	let fresh = blocks(cx, node, reflow, &mut decor);
	// A new child list leaves the engine's window as of the old one: the
	// blocks mounted, followed to where they are now, stay until the next
	// layout says what it wants.
	let wanted = if fresh {
		cx.ui.mounted_items(el)
	} else {
		cx.ui.wanted_items(el)
	};
	let mounted = mount_main(cx, node, &mut m, wanted);
	m.version = node.version();
	m.subtree = node.subtree();
	cx.st.nodes.insert(id.to_owned(), m);
	// Blocks mounted, unmounted or drawn anew take the marks again; the
	// runs and chains are found again only when what they read changed.
	if decor || mounted {
		fold::sync(cx, node, el, decor);
		thoughts::sync(cx, node, decor);
	}
	stale || mounted
}

/// Whether `main`'s block `block` is a prompt (chat part `prompt`), which
/// [`View::marks`] reports.
fn is_prompt(block: &Node) -> bool {
	part::chat(block) == Some(part::Chat::Prompt)
}

/// What the work fold ([`fold`]) and the thought chains ([`thoughts`]) read
/// of `main`'s block `block`, hashed: its kind, role and chat part; a tool's or
/// card's `title`, `name` and `took`; a message's children's kinds and whether
/// they think, and the thinking ones' props. Text streaming into a message, or
/// arguments into a tool, leaves it be.
fn decor_sig(doc: &Document, block: &Node) -> u64 {
	let role = Props(block.props()).str("role").unwrap_or_default();
	let mut h = stencil_hash::hasher();
	block.kind().as_str().hash(&mut h);
	role.hash(&mut h);
	Props(block.props()).str("chatPart").hash(&mut h);
	match block.kind() {
		Kind::Tool | Kind::Card => {
			let p = Props(block.props());
			p.str("title").hash(&mut h);
			p.str("name").hash(&mut h);
			p.num("took").map(f64::to_bits).hash(&mut h);
		},
		Kind::Col | Kind::Message if part::reply_shaped(block) => {
			for kid in doc.children(block) {
				let thinking = is_thought(kid);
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

/// Brings `main`'s items ([`Blocks`], the engine's keyed items of `main`)
/// up to date with its blocks; true when its child list was taken anew. A
/// block keeps its laid-out extent by key whatever moves around it; one
/// not laid out yet stands in by its content rows ([`Wraps`]), counted
/// again when its content changes or a `rebuild` (a reflow) rewraps it.
/// Takes every block again after a change to `main`'s child list, else
/// only those stamped since the last call; sets `decor` when a block's
/// [`decor_sig`] changed (or all were taken).
fn blocks<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, rebuild: bool, decor: &mut bool) -> bool {
	let main = cx.st.regions[0];
	let width = cx.ui.node(main).layout().width;
	let cols = cx.cols(width);
	let doc = cx.doc();
	let ids = node.children();
	let force = cx.st.force;
	let line = cx.st.text_line();
	let b = &mut cx.st.blocks;
	let stamp = |id: &str| doc.get(id).map_or_default(Node::subtree);
	// A new child list (or a redraw of everything) takes every mark again. A
	// document read anew (a remote session's after reconnects) can list other
	// blocks under the same `version`: blocks without a key, which the passes
	// below look up.
	let fresh = force
		|| b.version != node.version()
		|| b.sigs.len() != ids.len()
		|| ((rebuild || b.subtree != node.subtree())
			&& ids.iter().any(|id| !b.keys.contains_key(id)));
	if fresh {
		let mut old = std::mem::take(&mut b.keys);
		b.keys.reserve(ids.len());
		for id in ids {
			let key = old.remove(id).unwrap_or_else(|| {
				b.next_key += 1;
				b.next_key
			});
			b.keys.insert(Arc::clone(id), key);
		}
		let (keys, wraps) = (&b.keys, &mut b.wraps);
		cx.ui
			.sync_items(main, ids.iter().map(|id| (keys[id], stamp(id))), |i, _| {
				wraps.rows(doc, &ids[i], cols).max(ESTIMATE_LINES) * line
			});
		cx.ui.set_items_copied(main, true);
		b.sigs.clear();
		b.prompts.clear();
		for id in ids {
			let block = doc.get(id);
			b.sigs.push(block.map_or_default(|n| decor_sig(doc, n)));
			b.prompts.push(block.is_some_and(is_prompt));
		}
		b.wraps.retain(|id| keys.contains_key(id));
		b.listed.retain(|id| keys.contains_key(id));
		*decor = true;
		b.version = node.version();
	} else if b.subtree != node.subtree() {
		// Stamps only grow: the blocks stamped past the last call are the
		// ones that changed since.
		let seen = b.subtree;
		for (i, id) in ids.iter().enumerate() {
			let Some(block) = doc.get(id).filter(|n| n.subtree() > seen) else {
				continue;
			};
			let wraps = &mut b.wraps;
			cx.ui.restamp_item(main, b.keys[id], block.subtree(), || {
				wraps.rows(doc, id, cols).max(ESTIMATE_LINES) * line
			});
			let sig = decor_sig(doc, block);
			if b.sigs[i] != sig {
				b.sigs[i] = sig;
				*decor = true;
			}
			b.prompts[i] = is_prompt(block);
		}
	}
	if rebuild {
		// Rewrapped: what was never laid out is counted at the new width.
		cx.ui.constrain_items(main, width, line);
		for id in ids {
			let px = b.wraps.rows(doc, id, cols).max(ESTIMATE_LINES) * line;
			cx.ui.set_item_estimate(main, b.keys[id], px);
		}
	}
	b.subtree = node.subtree();
	fresh
}

/// Blocks' content as their wrapped-height estimates count it, by block id:
/// a reflow estimates the blocks never laid out at its new width from
/// these, reading a block's content again only once its `subtree` stamp
/// moved.
#[derive(Default)]
pub(crate) struct Wraps(HashMap<Arc<str>, Wrap>);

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

/// The rows `node`'s content takes wrapped at `cols` columns, roughly
/// ([`Wraps::rows`] uncached): a nested child's height estimate.
pub(crate) fn content_rows(doc: &Document, node: &Node, cols: usize) -> f32 {
	Wrap::of(doc, node).rows(cols)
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
						.map_or_default(stencil_textbuf::segment::width);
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

/// Mounts `main`'s blocks `wanted` (the engine's window, clamped to the
/// blocks) as its children in order, releasing the blocks leaving it and
/// drawing the ones staying (a block stamped since is patched), and tells
/// the engine ([`stencil_ui::Document::set_mounted_items_held`]). Beyond the
/// window it mounts the blocks the engine holds
/// ([`stencil_ui::Document::held_items`]: a pinned block, and in a copied
/// container those holding the selection's ends), so a selection spanning
/// the transcript keeps only its ends mounted; the text of the blocks
/// between comes from the surface document
/// ([`stencil_ui::Document::set_item_text`]). True when the blocks mounted
/// changed.
fn mount_main<A: HasUi>(
	cx: &mut Cx<'_, A>,
	node: &Node,
	m: &mut Mounted,
	wanted: Range<usize>,
) -> bool {
	let main = cx.st.regions[0];
	let ids = node.children();
	let wanted = wanted.start.min(ids.len())..wanted.end.min(ids.len());
	let wanted = paced(cx, wanted);
	// The blocks the engine keeps mounted outside the window, ascending.
	let mut held = cx.ui.held_items(main);
	held.retain(|i| *i < ids.len() && !wanted.contains(i));
	// Their place among the children: before the window when they precede
	// it, after it when they follow.
	let ordered = || {
		held
			.iter()
			.copied()
			.filter(|&i| i < wanted.start)
			.chain(wanted.clone())
			.chain(held.iter().copied().filter(|&i| i >= wanted.end))
	};
	let ordered_len = held.len() + (wanted.end - wanted.start);
	let same = m.kids.len() == ordered_len
		&& m
			.kids
			.iter()
			.zip(ordered())
			.all(|(a, i)| a.as_str() == &*ids[i]);
	if !same {
		let mut prev_kids = std::mem::take(&mut cx.st.blocks.prev_kids);
		std::mem::swap(&mut prev_kids, &mut m.kids);
		if ordered_len <= 16 {
			for old in prev_kids.drain(..) {
				if !ordered().any(|i| &*ids[i] == old.as_str()) {
					release(cx.ui, cx.st, cx.surface.doc(), &old, node.id());
				}
			}
		} else {
			let mut live = HashSet::with_capacity_and_hasher(ordered_len, Default::default());
			live.extend(ordered().map(|i| &*ids[i]));
			for old in prev_kids.drain(..) {
				if !live.contains(old.as_str()) {
					release(cx.ui, cx.st, cx.surface.doc(), &old, node.id());
				}
			}
		}
		cx.st.blocks.prev_kids = prev_kids;
	}
	let mut order = std::mem::take(&mut cx.st.blocks.next);
	order.clear();
	order.reserve(ordered_len);
	// What `order` mounts, by block index: held blocks before the window, the
	// window as far as it mounts, held blocks after it.
	let mut mounted = std::mem::take(&mut cx.st.blocks.mounted);
	mounted.clear();
	let mut held_pairs = std::mem::take(&mut cx.st.blocks.held);
	held_pairs.clear();
	for i in held.iter().copied().filter(|&i| i < wanted.start) {
		if let Some(el) = mount_block(cx, &ids[i]) {
			order.push(el);
			held_pairs.push((i, el));
			if !same {
				mounted.push(i);
			}
		}
	}
	let first = order.len();
	for i in wanted.clone() {
		let Some(el) = mount_block(cx, &ids[i]) else {
			break;
		};
		order.push(el);
		if !same {
			mounted.push(i);
		}
	}
	let len = order.len() - first;
	for i in held.iter().copied().filter(|&i| i >= wanted.end) {
		if let Some(el) = mount_block(cx, &ids[i]) {
			order.push(el);
			held_pairs.push((i, el));
			if !same {
				mounted.push(i);
			}
		}
	}
	if !same {
		m.kids.clear();
		m.kids.reserve(mounted.len());
		for &i in &mounted {
			m.kids.push(ids[i].to_string());
			if !cx.st.blocks.listed.contains(&*ids[i]) {
				cx.st.blocks.listed.insert(Arc::clone(&ids[i]));
			}
		}
	}
	let range = wanted.start..wanted.start + len;
	// The selected blocks the app keeps unmounted: copying takes their text
	// from the surface document instead of mounting every block between a
	// selection's ends.
	let doc = cx.doc();
	for i in cx.ui.missing_item_texts(main) {
		let Some(block) = ids.get(i).and_then(|id| doc.get(id)) else {
			continue;
		};
		let text: Rc<str> = Rc::from(copy_text(doc, block));
		// An md block copies its source in the DOM ([`kinds::md`]): its text
		// is set apart by a blank line like it.
		cx.ui.set_item_text(main, i, text, block.kind() == Kind::Md);
	}
	if order == cx.st.blocks.order && cx.ui.mounted_items(main) == range {
		cx.st.blocks.next = order;
		cx.st.blocks.mounted = mounted;
		cx.st.blocks.held = held_pairs;
		return false;
	}
	place(cx.ui, main, &order);
	cx.ui
		.set_mounted_items_held(main, range.start, &order[first..first + len], &held_pairs);
	cx.st.blocks.next = std::mem::replace(&mut cx.st.blocks.order, order);
	cx.st.blocks.mounted = mounted;
	cx.st.blocks.held = held_pairs;
	true
}

/// Mounts or draws block `id` of `main` ([`sync_node`]). A block mounted
/// before scrolls back rather than arriving: `.sf-back` skips its arrival
/// animations, which would fade in every block a scroll remounts.
fn mount_block<A: HasUi>(cx: &mut Cx<'_, A>, id: &Arc<str>) -> Option<NodeId> {
	let back = !cx.st.nodes.contains_key(&**id) && cx.st.blocks.listed.contains(id);
	let el = sync_node(cx, id)?;
	if back {
		cx.ui.add_class(el, "sf-back");
	}
	Some(el)
}

/// The part of `wanted` (indices into `main`'s blocks) to mount now: all of
/// it, unless a paced fill ([`Filling`]) runs or starts (a shown, paced
/// view wanting more than [`FILL_BLOCKS`] blocks, whose `main` holds
/// nothing, or none of them in the frame it came back into sight in,
/// [`View::returned`]): then the blocks mounted so far within it (else its
/// first), grown by what this frame may still mount, alternately after and
/// before them.
fn paced<A: HasUi>(cx: &mut Cx<'_, A>, wanted: Range<usize>) -> Range<usize> {
	if !(cx.st.paced && cx.env.visible) {
		return wanted;
	}
	let main = cx.st.regions[0];
	let mounted = cx.ui.mounted_items(main);
	let now = cx.ui.now;
	let held = mounted.start.max(wanted.start)..mounted.end.min(wanted.end);
	let back = cx.st.back && held.is_empty();
	let fill = match &mut cx.st.fill {
		Some(fill) => fill,
		None if (mounted.is_empty() || back) && wanted.len() > FILL_BLOCKS => {
			tracing::debug!(sf = cx.st.sf, blocks = wanted.len(), "paced fill started");
			cx.ui.add_class(main, "sf-filling");
			cx.st.fill.insert(Filling { frame: f64::NAN, left: 0 })
		},
		None => return wanted,
	};
	if fill.frame != now {
		fill.frame = now;
		fill.left = FILL_BLOCKS;
	}
	let (mut lo, mut hi) = if held.is_empty() {
		(wanted.start, wanted.start)
	} else {
		(held.start, held.end)
	};
	while fill.left > 0 && (lo > wanted.start || hi < wanted.end) {
		if hi < wanted.end {
			hi += 1;
			fill.left -= 1;
		}
		if fill.left > 0 && lo > wanted.start {
			lo -= 1;
			fill.left -= 1;
		}
	}
	lo..hi
}

/// Ends the paced first fill ([`Filling`]) once `main` holds every block
/// its window wants and this frame mounted none for it (the measurements
/// of the last it mounted may widen the window): `main` fades in (at once
/// under reduced motion, or when a hidden sync completed it).
fn end_fill<A: HasUi>(cx: &mut Cx<'_, A>) {
	let main = cx.st.regions[0];
	let Some(fill) = cx.st.fill else {
		return;
	};
	let mounting = cx.env.visible && fill.frame == cx.ui.now && fill.left < FILL_BLOCKS;
	if mounting || cx.ui.items_pending(main) {
		return;
	}
	cx.st.fill = None;
	tracing::debug!(sf = cx.st.sf, blocks = cx.ui.mounted_items(main).len(), "paced fill ended");
	cx.ui.remove_class(main, "sf-filling");
	if !cx.env.visible || cx.ui.reduced_motion || cx.ui.has_class(main, "sf-still") {
		return;
	}
	cx.ui.animate(
		main,
		frames([Frame::new().set(Property::Opacity, "0"), Frame::new().set(Property::Opacity, "1")]),
		timing(FILL_FADE_MS, stencil_kit::motion::OUT, Fill::None),
	);
}

/// Puts `els` under `slot` in order, moving only what is out of place;
/// anything else in `slot` is detached, except generated pseudo-elements,
/// text nodes (an `el`'s text, before its children), the view's own
/// `.sf-deco` elements (the work fold's heads, placed after) and
/// [`Ghost`]s, which stay where they are until their exit is over.
/// Elements move as by [`stencil_ui::Document::lift`]: one placed again by
/// the next update, here or under another slot, keeps its motion.
pub(crate) fn place<A: 'static>(ui: &mut Ui<A>, slot: NodeId, els: &[NodeId]) {
	let kids = ui.children(slot);
	if kids == els {
		return;
	}
	let items = kids.iter().copied().filter(|&c| {
		let node = ui.node(c);
		node.pseudo.is_none()
			&& !matches!(node.kind, NodeKind::Text(_))
			&& !ui.has_class(c, "sf-deco")
			&& !ui.has_class(c, "sf-ghost")
	});
	if items.clone().eq(els.iter().copied()) {
		return;
	}
	let mut cur: Vec<NodeId> = items.collect();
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
	let ids = node.children();
	if m.kids.len() == ids.len() && m.kids.iter().zip(ids).all(|(a, b)| **a == **b) {
		// Descendant props changed, not membership: reuse the tracked ids.
		// A changed child can still replace its element, so place its result.
		let mut els = Vec::with_capacity(ids.len());
		m.kids.retain(|id| {
			let Some(el) = sync_node(cx, id) else {
				return false;
			};
			els.push(el);
			true
		});
		place(cx.ui, slot, &els);
		return;
	}
	for old in std::mem::take(&mut m.kids) {
		if !ids.iter().any(|id| **id == *old) {
			release(cx.ui, cx.st, cx.surface.doc(), &old, node.id());
		}
	}
	m.kids = cx.place_children(slot, ids);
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
			items: None,
			layout: 0,
			region_rev: [0; 2],
			handlers: false,
			drags: false,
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
			// revealed once laid out, what it pushes up gliding ([`Flip`]);
			// out of sight it is simply there.
			let took = revive(cx.ui, cx.st, id);
			if node.parent() == Some("dock") && cx.st.drawn.is_some() && !took && cx.st.visible {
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
	crate::drag::kids(cx, node, &m);
	if props {
		// After the kind drew: it may keep the card to a part it built.
		let host = kinds::card_host(&m);
		cx.st.hover.host(host, id, node.card().is_some());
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
/// ghost until it is over, its descendants' elements with it. Descendants'
/// elements inside a removed element go with its one removal.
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
	let removing = st.removing;
	let removed = !inside && exit.is_none() && !st.regions.contains(&m.el) && ui.contains(m.el);
	let taken = removed && removing.is_some_and(|r| ui.ancestors(m.el).any(|a| a == r));
	if removed && !taken {
		st.removing = Some(m.el);
	}
	for kid in &m.kids {
		release(ui, st, doc, kid, id);
	}
	st.ghosting = outer;
	st.removing = removing;
	kinds::unmount(ui, st, doc.get(id).map(|_| id), &mut m);
	st.timers.remove(id);
	st.formats.remove(id);
	if m.kind == Kind::Agent {
		st.timers.remove(&kinds::work::sub_timer(id));
	}
	st.rates.remove(id);
	st.fitters.remove(id);
	st.actions.remove(id);
	st.hover.forget(kinds::card_host(&m));
	crate::transition::forget(st, id);
	if inside || st.regions.contains(&m.el) || !ui.contains(m.el) {
		return;
	}
	// A keyed box of a layout transition: held until the sync tells where
	// its key went ([`crate::transition`]).
	if exit.is_none() && crate::transition::leave(ui, st, m.el) {
		return;
	}
	if taken {
		return;
	}
	match exit {
		Some(ms) => ghost(ui, st, id, m.el, ms),
		None if m.kids.is_empty() => ui.remove(m.el),
		// A drawn subtree (a block leaving `main`'s window): gone at once,
		// its storage freed off the frame that mounts what replaces it.
		None => ui.discard(m.el),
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
	let text = ui.node(el).style().computed.var(name)?.trim();
	let ms = match text.strip_suffix("ms") {
		Some(ms) => ms.trim().parse::<f64>().ok()?,
		None => text.strip_suffix('s')?.trim().parse::<f64>().ok()? * 1000.0,
	};
	(ms > 0.0).then_some(ms)
}

/// How long dropped `el` leaves for ([`Ghost`]): its `--sf-exit` when it is
/// laid out in the dock of a view in sight ([`State::visible`]).
fn exit_ms<A: 'static>(ui: &Ui<A>, st: &State, el: NodeId) -> Option<f64> {
	if !st.visible || !ui.contains(el) || !ui.node(el).layout().has_box {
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
	let took = ui.node(g.el).layout().has_box;
	ui.remove(g.el);
	took
}

/// Arms a [`Flip`] of `main` from where it shows now (the last layout, a
/// running flip included, which this one takes over). None while `main`
/// shows nowhere to glide from: its view is out of sight
/// ([`State::visible`]), or that layout gave it no box (a pane just laid
/// out again, whose transcript would glide in from the window's top).
fn arm_flip<A: 'static>(ui: &mut Ui<A>, st: &mut State, ms: Option<f64>) {
	let main = st.regions[0];
	if !st.visible || !ui.node(main).layout().has_box {
		return;
	}
	let from = ui.rect_now(main).y;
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
	let by = flip.from - ui.rect_now(main).y;
	if by.abs() < 0.5 {
		flip.tries = flip.tries.saturating_sub(1);
		st.flip = (flip.tries > 0).then_some(flip);
		return st.flip.is_some();
	}
	if !st.motionless(ui) {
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
			if let Some(ms) = g.glide.filter(|_| ui.node(g.el).layout().has_box) {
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
		if !ui.contains(el) || !ui.node(el).layout().has_box {
			continue;
		}
		let Some(glide) = var_ms(ui, el, "--sf-glide-in") else {
			continue;
		};
		ms = Some(ms.map_or(glide, |m: f64| m.max(glide)));
		if cx.st.motionless(ui) {
			continue;
		}
		let h = cx.st.css(ui.node(el).layout().height);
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
		.style()
		.computed
		.var("--sf-zoom")
		.and_then(|z| z.trim().parse::<f32>().ok())
		.filter(|z| *z > 0.0)
		.unwrap_or(1.0);
	let width = node.layout().width / zoom;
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
	/// Whether the view plays none of its own motion (the dock's reveals and
	/// glides, layout transitions): motion is reduced (the system's, or the
	/// host's `.sf-still`), or the view is out of sight ([`Env::visible`]),
	/// where a host lays it out only for a picture of it and what arrived
	/// shows as arrived.
	pub(crate) fn motionless<A: 'static>(&self, ui: &Ui<A>) -> bool {
		ui.reduced_motion || ui.has_class(self.regions[0], "sf-still") || !self.visible
	}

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
	set_attr_opt(ui, el, "data-composer-part", part::composer(node));
	set_attr_opt(ui, el, "data-chat-part", part::chat(node).map(part::Chat::name));
	// A thought still streaming: Expand thoughts leaves its head
	// (omp-transcript.css).
	set_attr_opt(ui, el, "data-live", (is_thought(node) && part::live(node)).then_some("true"));
	set_attr_opt(ui, el, "data-tone", p.tone());
	set_attr_opt(ui, el, "data-mark", p.str("mark"));
	// Like an `href` span: ⌘-click opens it, and sheets can tell URLs from
	// paths (`[data-href^="http"]`).
	set_attr_opt(ui, el, "data-href", p.str("href"));
	// An open hover card stands in for the tooltip ([`crate::hovercard`]).
	// A button without a `title` shows its label and keycaps.
	let own = (node.kind() == Kind::Button)
		.then(|| kinds::button::node_tooltip(node))
		.flatten();
	let title = if cx.st.hover.silences(el) {
		Some("")
	} else {
		own.as_deref().or_else(|| p.str("title"))
	};
	set_attr_opt(ui, el, "title", title);
	set_attr_opt(ui, el, "aria-label", p.str("aria"));
	ui.toggle_class(el, "sf-hidden", p.flag("hidden"));
	let container = crate::transition::note(cx.st, node);
	ui.toggle_class(el, "sf-transition", container);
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
	if clips {
		cx.st.clips.insert(node.id().to_owned());
	} else if cx.st.clips.remove(node.id()) {
		cx.ui.remove_class(el, "sf-clipped");
	}
	let style = crate::flow::skippable(cx, node, style);
	// Inline style is common-prop territory; kinds style children instead.
	cx.ui.set_style(el, style);
	common_actions(cx, node, m);
	crate::drag::props(cx, node, m);
}

/// Records `actions` and attaches the pointer handlers once.
fn common_actions<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let id = node.id().to_owned();
	let button = node.kind() == Kind::Button;
	// A button without `actions` still clicks (an empty map allocates nothing).
	let none = serde_json::Map::new();
	let Some(a) = Props(node.props())
		.obj("actions")
		.or_else(|| button.then_some(Props(&none)))
	else {
		cx.st.actions.remove(&id);
		cx.ui.remove_class(m.el, "sf-act");
		return;
	};
	let mut actions = Actions {
		click:    a.str("click").map(str::to_owned),
		dblclick: a.str("dblclick").map(str::to_owned),
		menu:     parse_menu(a.arr("menu")),
	};
	if button {
		// A button clicks with `click` when the program names no act;
		// disabled or busy, it sends nothing.
		actions.click = kinds::button::sends(node);
		if actions.click.is_none() {
			actions.dblclick = None;
		}
	}
	// A button's own sheet gives it the hand (or the arrow while inert).
	cx.ui.toggle_class(
		m.el,
		"sf-act",
		!button && (actions.click.is_some() || actions.dblclick.is_some()),
	);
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
		let items = menu_entries(actions.menu.clone(), "Copy");
		ev.stop();
		st.out
			.push(Output::Menu { node: menu_id.clone(), item: None, x: ev.x, y: ev.y, items });
	});
}

/// A context menu's entries for `menu` actions, then Copy (labeled `copy`)
/// unless `menu` has its own.
pub(crate) fn menu_items(menu: &[String], copy: &str) -> Vec<MenuItem> {
	menu_entries(
		menu
			.iter()
			.map(|act| MenuItem::new(act.clone(), label(act)))
			.collect(),
		copy,
	)
}

/// Context-menu entries `items` (parsed [`parse_menu`]), then Copy (labeled
/// `copy`, after a separator when the last entry is not one) unless an entry
/// at any depth is `copy`.
pub(crate) fn menu_entries(mut items: Vec<MenuItem>, copy: &str) -> Vec<MenuItem> {
	fn has_copy(items: &[MenuItem]) -> bool {
		items.iter().any(|i| i.act == "copy" || has_copy(&i.items))
	}
	if !has_copy(&items) {
		// Rich menus (any icon, keys or separator) set Copy apart.
		let rich = items
			.iter()
			.any(|i| i.row != MenuRow::Item || i.icon.is_some() || !i.keys.is_empty());
		if rich && items.last().is_some_and(|i| i.row != MenuRow::Separator) {
			items.push(MenuItem { row: MenuRow::Separator, ..MenuItem::default() });
		}
		items.push(MenuItem { icon: rich.then(|| "copy".to_owned()), ..MenuItem::new("copy", copy) });
	}
	items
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

/// Runs a pointer action: `toggle` of a disclosure locally at once, the rest
/// on the next sync, after the composition under way
/// ([`commit_composition`]).
pub fn run_action<A: 'static>(st: &mut State, ui: &mut Ui<A>, id: &str, act: &str, ev: &Event) {
	if act == "toggle" && st.toggle(ui, id) {
		return;
	}
	commit_composition(st, ui);
	queue_act(st, id, None, act, ev.mods);
}

/// Runs pointer action `act` on row `item` of node `id` (a `table` row,
/// which is data, not a node) on the next sync, after the composition
/// under way ([`commit_composition`]): its event names the row as `item`.
pub fn run_item_action<A: 'static>(
	st: &mut State,
	ui: &mut Ui<A>,
	id: &str,
	item: &str,
	act: &str,
	ev: &Event,
) {
	commit_composition(st, ui);
	queue_act(st, id, Some(item), act, ev.mods);
}

/// Commits the IME composition the focused editor draws ([`View::compose`])
/// ahead of a pointer action for the program.
///
/// The host's focused field, which holds it, takes it as the input
/// method's commit would ([`stencil_ui::Document::commit_composition`]),
/// so the program reads
/// the text before the action (a password still composing on a phone
/// keyboard as Submit is tapped) and the input method never commits it
/// again.
pub fn commit_composition<A: 'static>(st: &State, ui: &mut Ui<A>) {
	if st.composing.is_some()
		&& let Some(field) = ui.focused()
	{
		ui.commit_composition(field);
	}
}

impl State {
	/// Asks the host to read file `path` whole ([`Output::ReadFile`]); the
	/// text comes back under the id this returns ([`Self::take_read`]).
	pub fn read_file(&mut self, path: &str) -> ReadId {
		static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
		let id = ReadId(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
		self
			.out
			.push(Output::ReadFile { id, path: path.to_owned() });
		id
	}

	/// The text read `id` brought ([`View::file_read`]), or why the file
	/// could not be read; `None` until it arrives. Taking it forgets it.
	pub fn take_read(&mut self, id: ReadId) -> Option<Result<String, String>> {
		self.reads.remove(&id)
	}
}

/// Queues action `act` on node `id` (row `item` of it) for the next sync.
pub(crate) fn queue_act(st: &mut State, id: &str, item: Option<&str>, act: &str, mods: Modifiers) {
	st.acts.push(Act {
		id: id.to_owned(),
		item: item.map(str::to_owned),
		what: Do::Action(act.to_owned()),
		mods,
	});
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
		if ev.mods.primary {
			return stencil_termview::link_at(ui, ev.target);
		}
		// A citation (its chip, pill or cited run, a sources row) opens on a
		// plain click everywhere.
		if !ev.mods.shift
			&& !click_selected(ui)
			&& ui
				.closest(ev.target, ".sf-cite,.sf-cite-list .src")
				.is_some()
		{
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
		mods.primary || (self.plain_links && !mods.shift)
	}
}

/// A menu label for action id `act` (`open-file` → `Open file`).
pub(crate) fn label(act: &str) -> String {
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
	cx.st.focus_moved = focus.is_some();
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
		cx.st.pin = Some((r.id.clone(), block));
		return;
	}
	cx.st
		.out
		.push(Output::Reveal { id: r.id.clone(), span: None, at: r.at });
}

/// Brings the node the focus moved to into view, after the fits so heights
/// are current, as a `reveal` to `nearest` would: a field the program
/// focuses below the fold of a form or a sheet scrolls into it. Only inside
/// a scroll view of `dock` or `layer`, so the composer and what sits beside
/// it never move, and the pane stays put; a node in `main` is the host's to
/// scroll.
fn reveal_focus<A: HasUi>(cx: &mut Cx<'_, A>) {
	if !std::mem::take(&mut cx.st.focus_moved) {
		return;
	}
	let focused = cx.st.focus.as_ref().and_then(|id| cx.st.nodes.get(id));
	let Some(el) = focused.map(|m| m.el) else {
		return;
	};
	let regions = cx.st.regions;
	let mut scrolls = false;
	let region = cx.ui.inclusive_ancestors(el).skip(1).find(|&at| {
		if regions.contains(&at) {
			return true;
		}
		scrolls |= cx.ui.user_scrollable(at)[1];
		false
	});
	if scrolls && region.is_some_and(|region| region != regions[0]) {
		cx.ui.scroll_into_view(el, ScrollBlock::Nearest);
	}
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
	let serial = request.map_or_default(|s| s.serial);
	let Some(handled) = cx.st.scroll.replace(serial) else {
		return;
	};
	let Some(s) = request.filter(|s| s.serial > handled) else {
		return;
	};
	// Key repeat between two syncs: every step since the last one handled.
	let steps = (s.serial - handled).min(s.steps);
	let (id, by) = (s.id.clone(), s.by);
	// From the node's slot: a `scroll` node scrolls the view inside it.
	let Some(mut at) = cx.st.nodes.get(&id).map(|m| m.slot.unwrap_or(m.el)) else {
		return;
	};
	let scroller = loop {
		let scrolls = matches!(
			cx.ui.node(at).style().computed.keyword(Property::OverflowY),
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
	let line = cx.st.line_css().max(1.0);
	let page = (cx.ui.client_size(scroller).h - line).max(line);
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

/// Scrolls a screen surface's `main` to its pinned `reveal` node once it
/// is drawn, after the fits, and lets it go: scroll anchoring holds it in
/// view as blocks above it settle to their heights.
///
/// Until then, while `main`'s window leaves the node's block out, scrolls
/// to the block's place as the engine holds it
/// ([`stencil_ui::Document::reveal_item`]) for the next layout to mount,
/// again after every fit: the blocks a seek mounts trade their estimated
/// heights for measured ones while anchoring holds the line above them,
/// moving the block away from where it was sought (on a long session, past
/// the window). A node gone from the document, or not drawn by its mounted
/// block, lets go.
fn repin<A: HasUi>(cx: &mut Cx<'_, A>) {
	let Some((id, block)) = cx.st.pin.take() else {
		return;
	};
	if let Some(el) = cx.st.nodes.get(&id).map(|m| m.el) {
		cx.ui.scroll_into_view(el, block);
		return;
	}
	let main = cx.st.regions[0];
	let Some(index) = State::block_index(cx.doc(), &id) else {
		return;
	};
	if cx.ui.mounted_items(main).contains(&index) {
		return;
	}
	cx.ui.reveal_item(main, index, block);
	cx.st.pin = Some((id, block));
}

/// Takes `main`'s spacing ([`spacing`]) and width from the layout as it
/// is; true when either changed since its extents were taken (a reflow:
/// [`blocks`] estimates the blocks never laid out again).
fn respace<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let main = cx.st.regions[0];
	let spacing = spacing(cx.ui, main);
	let width = cx.ui.node(main).layout().width;
	let reflow = cx.st.spacing != spacing || cx.st.flow != width;
	cx.st.spacing = spacing;
	cx.st.flow = width;
	reflow
}

/// `main`'s resolved row gap and content top (px), after layout.
fn spacing<A: 'static>(ui: &Ui<A>, main: NodeId) -> (f32, f32) {
	let main = ui.node(main);
	(
		main.style().computed.px(Property::RowGap, 0.0),
		main.layout().border[0] + main.layout().padding[0],
	)
}

/// Runs pending fits; true only when they changed the rendered document.
fn fit_pass<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	// The blocks just mounted, the bar's fit and a reveal wrote: the
	// triggers below read the layout with them in.
	if cx.ui.frame_layout_pending() {
		cx.ui.flush();
	}
	let widths = cx.st.regions.map(|el| cx.ui.box_size(el).w);
	let resized = widths != cx.st.widths;
	cx.st.widths = widths;
	let regions = cx.st.regions;
	let mut layout = regions.map(|el| cx.ui.layout_revision(el));
	let placement = cx.ui.placement_epoch();
	// No box in any region moved since the last pass left the fitters
	// fitted: only those watching their box, scrolling, rows or every pass
	// can be due (a box size is compared with the one the last check took).
	let still = !resized && cx.st.fit_layout == Some(layout);
	// No layout pass, scroll or viewport change since the last pass: no
	// box's visible interval or box size moved, so skip ancestor walks.
	let same_placement = still && cx.st.fit_placement == Some(placement);
	// A fitter registered while the fits run clears it again.
	cx.st.fit_layout = Some(layout);
	cx.st.fit_placement = Some(placement);
	let mut due = std::mem::take(&mut cx.st.refit);
	due.append(&mut cx.st.fits);
	let ui = &*cx.ui;
	for (id, when) in &cx.st.fitters {
		if same_placement && !when.always && when.items.is_none() {
			continue;
		}
		if still && !when.box_size && !when.scroll && !when.always && when.items.is_none() {
			continue;
		}
		let mut m = cx.st.nodes.get_mut(id);
		let laid_out = m
			.as_ref()
			.is_some_and(|m| ui.layout_revision(m.el) != m.layout);
		let region_moved = when.regions
			&& m
				.as_ref()
				.is_some_and(|m| [layout[1], layout[2]] != m.region_rev);
		// Taken on every pass, so a size is compared with the last one seen
		// even when another trigger runs the fit.
		let boxed = !same_placement
			&& when.box_size
			&& m.as_mut().is_some_and(|m| {
				let gfx::Size { w, h } = ui.box_size(m.el);
				let size = [w, h];
				std::mem::replace(&mut m.size, size) != size
			});
		let scrolled = !same_placement
			&& when.scroll
			&& m.as_mut().is_some_and(|m| {
				let sight = ui.visible_part(m.el);
				std::mem::replace(&mut m.sight, sight) != sight
			});
		let windowed = when.items.is_some_and(|c| {
			let revision = ui.items_revision(c);
			let moved = m
				.as_mut()
				.is_some_and(|m| std::mem::replace(&mut m.items, revision) != revision);
			moved || ui.items_pending(c)
		});
		if laid_out
			|| region_moved
			|| boxed
			|| scrolled
			|| windowed
			|| (resized && when.resize)
			|| when.always
		{
			due.push(id.clone());
		}
	}
	let before = cx.ui.generation();
	// A fit can expose skipped descendants without changing the region or
	// exact visible interval. Drain their layout revisions in this batch,
	// deepest first. Cap oscillating fits; queued work wakes the next frame.
	for round in 0..FIT_ROUNDS {
		// Each level ends laid out, and nothing is written past the last.
		run_fits(cx, due);
		// Every fitter was fitted to `layout`: when no region's layout moved
		// and none registered, none of theirs did.
		let now = regions.map(|el| cx.ui.layout_revision(el));
		if cx.ui.needs_flush() || now != layout || cx.st.fit_layout.is_none() {
			layout = now;
			cx.st.fit_placement = None;
			for (id, when) in &cx.st.fitters {
				if cx.st.nodes.get(id).is_some_and(|m| {
					cx.ui.layout_revision(m.el) != m.layout
						|| (when.regions && [now[1], now[2]] != m.region_rev)
				}) {
					cx.st.refit.push(id.clone());
				}
			}
		}
		if round + 1 == FIT_ROUNDS || cx.st.refit.is_empty() {
			break;
		}
		due = std::mem::take(&mut cx.st.refit);
	}
	if cx.st.fit_layout.is_some() {
		let clean = !cx.ui.needs_flush();
		cx.st.fit_layout = clean.then_some(layout);
		if !clean || cx.ui.placement_epoch() != placement {
			cx.st.fit_placement = None;
		}
	}
	if !cx.st.refit.is_empty() {
		let now = cx.ui.now;
		cx.ui.wake_at(now);
	}
	cx.ui.generation() != before
}

/// Marks each `max.h`-bounded node whose content runs past its bound
/// `sf-clipped`, which fades its last lines out (`surface.css`): a cut then
/// reads as more below, not as a broken view. Forgets nodes no longer drawn.
fn clip_fades<A: HasUi>(cx: &mut Cx<'_, A>) {
	if cx.st.clips.is_empty() {
		return;
	}
	if cx.ui.needs_flush() {
		cx.ui.flush();
	}
	let (ui, st) = (&mut *cx.ui, &mut *cx.st);
	st.clips.retain(|id| {
		let Some(m) = st.nodes.get(id) else {
			return false;
		};
		let cut = ui.max_scroll(m.el)[1] > 0.5;
		ui.toggle_class(m.el, "sf-clipped", cut);
		true
	});
}

/// Fit rounds one [`fit_pass`] runs at most.
const FIT_ROUNDS: usize = 3;

/// Whether `kind` restores natural geometry in [`kinds::unfit`].
const fn has_unfit(kind: Kind) -> bool {
	matches!(kind, Kind::Text | Kind::Status | Kind::Breadcrumb)
}

/// Whether `kind` runs layout-dependent work in [`kinds::fit`].
const fn has_fit(kind: Kind) -> bool {
	matches!(
		kind,
		Kind::Card
			| Kind::Text
			| Kind::Diff
			| Kind::Code
			| Kind::Shell
			| Kind::Ansi
			| Kind::Rows
			| Kind::Kv
			| Kind::Table
			| Kind::Tree
			| Kind::Json
			| Kind::Md
			| Kind::Doc
			| Kind::Editor
			| Kind::Input
			| Kind::Status
			| Kind::Overlay
			| Kind::Picker
			| Kind::Effort
			| Kind::Prefs
			| Kind::Tool
			| Kind::Checklist
			| Kind::Chart
			| Kind::Breadcrumb
			| Kind::Nav
			| Kind::Skeleton
			| Kind::Select
			| Kind::Web
			| Kind::Col
			| Kind::Menu
			| Kind::Menubar
	)
}

/// Whether `kind` runs post-fit settling in [`kinds::settle`].
const fn has_settle(kind: Kind) -> bool {
	matches!(
		kind,
		Kind::Ansi
			| Kind::Rows
			| Kind::Editor
			| Kind::Input
			| Kind::Code
			| Kind::List
			| Kind::Tabs
			| Kind::Md
			| Kind::Scroll
	)
}

/// Runs the fits of `due` once each, deepest first.
fn run_fits<A: HasUi>(cx: &mut Cx<'_, A>, mut due: Vec<String>) {
	if due.is_empty() {
		return;
	}
	if due.len() > 1 {
		let mut seen = HashSet::default();
		due.retain(|id| seen.insert(id.clone()));
	}
	let doc = cx.doc();
	let mut items: Vec<(usize, Kind, String)> = Vec::with_capacity(due.len());
	for id in due {
		let Some(m) = cx.st.nodes.get_mut(&id) else {
			continue;
		};
		if !cx.ui.layout_ready(m.el) {
			// Placeholder geometry cannot fit content. Becoming laid out changes
			// this revision and schedules the callback with real dimensions.
			m.layout = cx.ui.layout_revision(m.el);
			continue;
		}
		let kind = m.kind;
		let mut depth = 0_usize;
		let mut at = doc.get(&id).and_then(Node::parent);
		while let Some(parent) = at {
			depth += 1;
			at = doc.get(parent).and_then(Node::parent);
		}
		items.push((depth, kind, id));
	}
	if items.is_empty() {
		return;
	}
	// Deepest first (stable, so siblings keep their queue order): a card
	// measures its body only after the output inside it rewrapped, whatever
	// order the fitters map yields on a resize.
	items.sort_by_key(|(depth, ..)| std::cmp::Reverse(*depth));
	for level in items.chunk_by(|a, b| a.0 == b.0) {
		if level.iter().any(|(_, k, _)| has_unfit(*k)) {
			// Siblings read one layout: restore natural sizes together, measure,
			// then apply their fits before any parent reads their new geometry.
			for (_, k, id) in level {
				if has_unfit(*k) {
					with_mounted(cx, id, kinds::unfit);
				}
			}
			// Only when one restored something: the layout the fits measure is
			// otherwise the one the pass (or the level before) just flushed.
			if cx.ui.needs_flush() {
				cx.ui.flush();
			}
		}
		for (_, k, id) in level {
			if has_fit(*k) {
				with_mounted(cx, id, kinds::fit);
			}
		}
		if level.iter().any(|(_, k, _)| has_settle(*k)) {
			// Every fitter observes its final output, not a transient natural size
			// restored by `unfit`. Stable writes must not schedule itself again.
			if cx.ui.needs_flush() {
				cx.ui.flush();
			}
			for (_, k, id) in level {
				if has_settle(*k) {
					with_mounted(cx, id, kinds::settle);
				}
			}
		}
		if cx.ui.needs_flush() {
			cx.ui.flush();
		}
		let region_rev =
			[cx.ui.layout_revision(cx.st.regions[1]), cx.ui.layout_revision(cx.st.regions[2])];
		for (_, _, id) in level {
			if let Some(m) = cx.st.nodes.get_mut(id) {
				m.layout = cx.ui.layout_revision(m.el);
				m.region_rev = region_rev;
				// What the fit drew for, not what the pass began with: a
				// sibling's fit can push the node out of sight before the
				// host scrolls it back, which the pass-start reading equals.
				if m.fit.is_some_and(|when| when.scroll) {
					m.sight = cx.ui.visible_part(m.el);
				}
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
	let Some((key, mut m)) = cx.st.nodes.remove_entry(id) else {
		return;
	};
	f(cx, node, &mut m);
	if let Some(when) = m.fit {
		cx.st.fitter(id, when);
	}
	cx.st.nodes.insert(key, m);
}

#[cfg(test)]
mod tests {
	use stencil_ui::{HasUi, Tag, Ui, css::Property};

	use super::{FIT_SIGHT_READS, Hosts, Settled, View, isolating, spacing};

	struct App {
		ui: Ui<Self>,
	}

	impl HasUi for App {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	#[test]
	fn a_settled_fit_holds_while_only_another_part_of_the_window_lays_out() {
		let mut ui = Ui::<App>::new();
		let body = ui.body();
		let [main, dock, layer, other] = [(); 4].map(|()| {
			let el = ui.create(Tag::Div);
			ui.append(body, el);
			el
		});
		let regions = [main, dock, layer];
		let grow = |ui: &mut Ui<App>, parent| {
			let el = ui.create(Tag::Div);
			ui.style(el).set(Property::Height, 10.0);
			ui.append(parent, el);
			ui.flush();
		};
		ui.flush();
		let settled = Settled::of(&ui, regions, 7);
		grow(&mut ui, other);
		let elsewhere = Settled::of(&ui, regions, 7);
		assert_ne!(elsewhere.generation, settled.generation, "the document did change");
		assert_ne!(elsewhere.placement, settled.placement);
		assert_eq!((elsewhere.layout, elsewhere.sight), (settled.layout, settled.sight));
		grow(&mut ui, dock);
		assert_ne!(Settled::of(&ui, regions, 7).layout, settled.layout, "a region grew");
	}

	#[test]
	fn a_paint_animation_keeps_settled_fit_without_reading_visibility() {
		let mut ui = Ui::<App>::new();
		let css = "html,body{margin:0}.port{overflow:hidden;height:40px}
			.sf-main{height:80px}.pulse{animation:pulse 1s linear infinite}
			@keyframes pulse{from{background-color:#000}to{background-color:#fff}}";
		assert!(ui.add_sheet("fit.css", css).is_empty());
		let body = ui.body();
		let host = ui.create(Tag::Div);
		ui.add_class(host, "port");
		ui.append(body, host);
		let pulse = ui.create(Tag::Div);
		ui.add_class(pulse, "pulse");
		ui.append(body, pulse);
		let view = View::mount(&mut ui, Hosts { main: host, dock: host, layer: host });
		ui.update(0.0);
		ui.update(16.0);
		let mut st = view.st.borrow_mut();
		st.spacing = spacing(&ui, st.regions[0]);
		st.scroll = Some(0);
		let settled = Settled::of(&ui, st.regions, 7);
		st.settled = Some(settled);
		FIT_SIGHT_READS.with(|n| n.set(0));

		ui.update(32.0);
		assert_ne!(ui.generation(), settled.generation, "the animation changed the document");
		assert_eq!(ui.placement_epoch(), settled.placement);
		assert!(st.ui_idle(&ui, &settled));
		assert_eq!(st.settled, Some(settled));
		assert_eq!(FIT_SIGHT_READS.with(|n| n.get()), 0);

		ui.set_scroll(host, 0.0, 10.0);
		ui.flush();
		assert_ne!(ui.placement_epoch(), settled.placement);
		assert!(!st.still(&ui, &settled), "scrolling exposes a different slice");
		assert_eq!(FIT_SIGHT_READS.with(|n| n.get()), 3);
	}

	#[test]
	fn a_panic_drawing_a_view_leaves_a_crashed_page_in_its_hosts_alone() {
		let mut ui = Ui::<App>::new();
		let body = ui.body();
		let [main, dock, layer] = [(); 3].map(|()| {
			let el = ui.create(Tag::Div);
			ui.append(body, el);
			el
		});
		let mut view = View::mount(&mut ui, Hosts { main, dock, layer });
		let before = view.st.borrow().regions;
		let failed = view.isolated(&mut ui, |_, _| -> u8 { panic!("drawing went wrong") });
		assert_eq!(failed, Err(true), "the failure is a change the host lays out");
		assert!(!isolating(), "the depth unwinds with the panic");
		let after = view.st.borrow().regions;
		assert!(before.iter().all(|&el| ui.parent(el).is_none()), "the half-drawn regions go");
		assert_eq!(after.map(|el| ui.parent(el)), [Some(main), Some(dock), Some(layer)]);
		let shown = ui.text_content(after[0]);
		assert!(shown.contains("drawing went wrong"), "the crashed page names the panic: {shown}");
		assert_eq!(view.isolated(&mut ui, |_, _| unreachable!()), Err::<(), _>(true));
		assert_eq!(view.isolated(&mut ui, |_, _| unreachable!()), Err::<(), _>(false));
		assert_eq!(ui.text_content(view.st.borrow().regions[0]), shown, "the crashed page stays");

		view.reload.set(true);
		let failed = view.isolated(&mut ui, |_, _| -> () { panic!("failed again on reload") });
		assert_eq!(failed, Err(true), "a fresh draw can fail through the same boundary");
		let shown = ui.text_content(view.st.borrow().regions[0]);
		assert!(shown.contains("failed again on reload"), "Reload does not suppress a fresh panic");
	}
}
