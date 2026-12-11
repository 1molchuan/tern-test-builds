//! Program surfaces in panes (the Tern Surface Protocol,
//! `docs/src/protocol/`).
//!
//! A program that speaks TSP (omp) describes its UI as documents the pane's
//! screen keeps (`stencil_term::surface`). Each pane mounts one
//! [`stencil_surface::View`] per surface: an inline surface's `main` region
//! in the grid's block for its anchor row, the live surface's `dock` pinned
//! to the pane's bottom and its overlays over the pane, a screen-mode
//! surface (overlays included) over the whole pane, hiding the inline one
//! until it closes. Every frame the views diff the documents (cheap when
//! nothing changed) with the frame's other writes ([`tick`], [`sync`]);
//! once the frame is laid out one coordinated pass settles the pane
//! ([`fit`]): the views materialize what their blocks show, layout measures
//! it, the grid places the view on the held reading position (the content
//! the user scrolled to, clamped while the blocks are too short for it)
//! and the views fit again, until nothing moves. The UI engine holds the
//! reading line and commits item measurements after layout-dependent fits;
//! provisional sizes are not persistent measurements. A frame with nothing
//! moving lays out once; one still settling asks for another frame.
//! Every drawn frame is acknowledged to the program
//! (`ack`, flow control in `docs/src/protocol/operations.md`); a pane out of
//! sight (another tab, its window covered or minimized) draws none, so its
//! screen acknowledges frames as it applies them
//! ([`stencil_term::Terminal::set_visible`]).
//! What the pane does to the program's view of it is reported as events:
//! `resize` when the columns or cell change, `visible` when the pane is
//! hidden or shown (the appearance goes out from
//! [`crate::session::Session::set_surface_view`]). A session daemon of
//! the sight level tells `visible` itself, from what every window shows
//! ([`stencil_term::Sight::FarEnd`]); a window going out of sight tells
//! the panes it alone shows ([`crate::session::Session::set_window_shown`]).
//!
//! A `media` node's slot gets its viewer from [`super::surface_media`]: its
//! view's [`Output::Media`] and [`Output::Unmedia`] go there as
//! [`Ask::Media`] and [`Ask::Unmedia`], those of a view unmounted when its
//! surface goes or changes mode included, and a surface that goes is
//! [`Ask::Gone`]. Thumbnail copies show the slots empty.
//!
//! Command blocks (`SurfaceMode::Block`) are closed, program-less surfaces:
//! they mount in their anchor row's place like a closed inline surface, are
//! never acknowledged, and what their views would tell a program is dropped.
//!
//! A single thumbnail darkroom job mounts copies into grid mirrors
//! ([`mirror`]). Copies sync and fit only during that job ([`sync_copies`]),
//! never on the primary pane's frame loop. Hidden primary panes are measured
//! at their real geometry without resizing the PTY or reporting visibility,
//! focus, viewport or input events.
//!
//! Find searches surface text too ([`find_hits`]): each occurrence of the
//! query in a node's text is a hit, which its view opens if folded away and
//! marks ([`stencil_surface::find`]), and the pane scrolls to. A command
//! block showing its lens's native view is searched in that view's nodes;
//! showing its raw output, it is one hit when that output's plain text holds
//! the query, ringed whole.
//!
//! World command (`surface-play`, [`Play`]): feeds a
//! recording of a program's TSP output (the SDKs' `TERN_TSP_RECORD` JSONL: one
//! `{"t","dir","verb","params","body"}` per message; the `out`
//! `o`/`t`/`s`/`f`/`x`/`b` messages are replayed, a hand-written `osc`
//! line, `{"dir":"out","verb":"osc","body":"2;Title"}`, is played as the
//! plain `ESC ] <body> BEL` omp prints around its frames, such as its
//! session title, and a hand-written `pty` line's body is printed as it is:
//! cursor moves, shapes and text at their times) into the focused pane, as
//! if the program had printed it after `omp` was typed at the prompt. `until`
//! stops after a frame (`<seq>`, or `<sf>#<seq>` for one surface's), `from`
//! starts after it (a second `surface-play` continuing the first). The pane
//! answers a recording like a live program (acks, events, errors), so the
//! first play restarts the pane as a stand-in `omp` that reads those
//! answers and ignores them ([`StandIn`]). Played at once, the whole range
//! lands in one frame; `paced` plays it at its recorded pace instead
//! (`<times>` faster, default 1) without holding up the script: each message
//! goes into the pane the play started in when its time comes on the
//! document clock ([`Plays`], [`pump`]), whichever pane has focus by then,
//! so a recorded turn streams in while the script moves elsewhere.

use std::{
	collections::VecDeque,
	fmt,
	hash::{Hash, Hasher},
	path::PathBuf,
	str::FromStr,
	sync::Arc,
};

use serde_json::{Value, json};
#[cfg(native)]
use stencil_harness::{CommandError, Settle};
use stencil_i18n::tr;
use stencil_math::{Size, Vec2};
use stencil_surface::{
	Chat, ChatWidth, Env, Hosts, Intro, Output, Ran, RunId, Shell, View,
	find::{Hit, Query},
};
use stencil_term::{RevealAt, SurfaceId, SurfaceMode, Terminal, surface::part};
use stencil_termview::{Align, Cover, Fit, Grid, Target, TermHost};
use stencil_ui::{EventKind, Key, KeyPress, Modifiers, NodeId, Ui, ui};
use stencil_window::grammar::{Arg, Grammar};

use super::{Tern, fixture::Fixture, lightbox, menus, runs, surface_media};
#[cfg(native)]
use crate::session::Pane;
use crate::{session::place::Place, settings::random_intro, view::notebook::output::Images};

/// Largest APC body the player sends in one message (the protocol's
/// default `apc` limit); longer ones are chunked.
#[cfg(native)]
const CHUNK: usize = 65_536;
/// Settle time after a played recording (ms): layout, then the views'
/// arrivals.
#[cfg(native)]
const PLAYED_MS: f64 = 450.0;

/// One surface's views in a pane.
struct Mounted {
	/// The surface.
	key:    SurfaceId,
	/// Its view in the pane.
	view:   View,
	/// Mounted over the whole pane (a screen-mode surface covering it as a
	/// page, [`stencil_term::Surfaces::covers`]).
	cover:  bool,
	/// Hidden while a screen surface stands in for it
	/// ([`stencil_term::Surfaces::stand_in`]), its DOM kept for its return.
	under:  bool,
	/// The last frame drawn (and acknowledged).
	seq:    u64,
	/// The last `reveal` request handled.
	reveal: u64,
	/// Views in thumbnails: the mirror and its view.
	copies: Vec<(NodeId, View)>,
	/// Primary outputs queued before a hidden capture started, and the
	/// media outputs of the capture ([`refresh_hidden`]). Capture-only
	/// layout events are discarded, but earlier user actions are not.
	held:   Vec<Output>,
	/// The part of its block shown at its last fit ([`View::fit`]): a
	/// change (a reflow, a scroll) fits it again and reads its marks
	/// ([`View::marks`]) again.
	fitted: Option<(f32, f32)>,
	/// Drawn since its marks were last read.
	remark: bool,
	/// The version of its blocks' extents ([`View::items_revision`]) its
	/// marks were last read at: a layout that measured its blocks anew
	/// moves it, and the marks are read again from those heights.
	marked: Option<stencil_ui::ItemsRevision>,
}

/// The docked tail's key (surface, structure generations) and the nodes its
/// floor, bare and slot parts were read as.
type Docked = ((SurfaceId, u64, u64), [Option<NodeId>; 3]);

/// A pane's surface views (see the module docs).
#[derive(Default)]
pub struct Views {
	/// Mounted surfaces.
	mounted:       Vec<Mounted>,
	/// A draw in the current window tick that its surface clock can reuse.
	staged:        Option<SyncStamp>,
	/// The last settled visible fit for this pane.
	fit_key:       Option<FitKey>,
	/// What the program was last told: columns, cell size, shown.
	told:          Option<(u16, (u32, u32), bool)>,
	/// What the program was last told of its checkout, when this window
	/// tells it itself: the live surface's handle and whether the window
	/// reads and shows it (the `checkout` event). The handle, not the wire
	/// id: a program restarted in the pane opens a surface under the same id
	/// (omp's first is always `s:1`) and must hear it again.
	checkout_told: Option<(SurfaceId, bool)>,
	/// Continuous motion or pending fits from the last [`Views::tick`].
	/// Frames drawn meanwhile run the app ([`Views::frame_pending`]).
	stepping:      bool,
	/// The media asks of views unmounted in [`Views::sync`] (their
	/// [`View::unmount`]), which the next [`Views::after_draw`] passes on
	/// before the mounted views' own.
	parted:        Vec<Ask>,
	/// Whether omp works on a turn ([`working`]), as last found for this
	/// surface with its dock at this subtree stamp ([`Views::works`]).
	working:       Option<((SurfaceId, Option<u64>), bool)>,
	/// The live inline view's floor, bare row and slot ([`Views::sync`]) as
	/// last read, with the surface, its document version and the UI
	/// document's structure generation they were read at: they move only
	/// with the DOM.
	docked:        Option<Docked>,
	/// The last [`HEARD`] events the views sent the program, oldest first:
	/// the window's `state` shows the focused pane's (`surface_events`).
	heard:         VecDeque<Value>,
	/// The live screen-mode surface on its way over the pane.
	page:          Option<Page>,
	/// The screen surface standing in for the inline one as last synced
	/// ([`stencil_term::Surfaces::stand_in`]): the pane goes to the end of
	/// whichever chat shows once it comes or goes.
	stand_in:      Option<stencil_term::StandIn>,
}

/// How many of the events sent to a pane's program [`Views`] keeps for
/// `state`.
const HEARD: usize = 16;

/// The live screen-mode surface (omp's rewind page, a fullscreen app) on its
/// way over the pane. Its view fills the cover unseen, its whole window at
/// once, while the pane shows what it showed ([`Cover::Warming`]); once the
/// window is whole ([`View::window_pending`]) it shows ([`Cover::On`]) and
/// paces later fills as a transcript does. So the page never shows empty,
/// half filled or scrolling to where it opens.
#[derive(Clone, Copy)]
struct Page {
	/// The surface.
	key:   SurfaceId,
	/// When its view drew the program's first frame (document ms).
	drawn: Option<f64>,
	/// It covers the pane.
	shown: bool,
}

/// How long a page may fill unseen after its first frame drew (ms) before
/// it shows as it stands: a window that never settles must not keep it out.
const WARM_MS: f64 = 250.0;

/// What a pane's views need from the window this frame.
#[derive(Clone)]
pub struct Cx {
	/// Window tick and window inputs for a draw that its clock can reuse.
	stage_tick:            Option<(u64, u64)>,
	/// Dark appearance.
	pub dark:              bool,
	/// Markdown headings scale by level (else annotated).
	pub sized_headings:    bool,
	/// Chats' Markdown headings, inline code and bullets take the theme's
	/// colors (else the text color).
	pub theme_markdown:    bool,
	/// Diffs without a program `mode` go side by side when wide.
	pub split_diffs:       bool,
	/// Columns per tab stop in code and diffs.
	pub tab_width:         u8,
	/// Runs of tool calls and thoughts fold under one head.
	pub fold_work:         bool,
	/// omp's thoughts stay open without their heads.
	pub expand_thoughts:   bool,
	/// Lines a folded thinking step shows before it is cut off.
	pub thought_lines:     u8,
	/// Code in chats wraps long lines.
	pub wrap_code:         bool,
	/// omp's composer draws its Markdown.
	pub markdown_composer: bool,
	/// omp's composer folds while its pane is unfocused (not "Keep composer
	/// open", [`stencil_surface::Env::fold_unfocused`]).
	pub fold_unfocused:    bool,
	/// How chat transcripts read.
	pub chat:              Chat,
	/// How wide Spine's column runs.
	pub chat_width:        ChatWidth,
	/// How an empty Reader chat opens; `None` (Random): each chat draws its
	/// own ([`crate::settings::random_intro`]).
	pub intro:             Option<Intro>,
	/// Programs' settings open as a window over the pane, not a sheet
	/// beside the chat ([`crate::settings::ProgramSettings`]).
	pub settings_window:   bool,
	/// The grid's font size (px).
	pub font:              f32,
	/// The interface's font size (px), which the views zoom by.
	pub ui_font:           f32,
	/// The pane is shown.
	pub visible:           bool,
	/// How wide a program's settings sheet docks (px,
	/// [`crate::settings::Settings::prefs_width`]).
	pub aside:             f32,
	/// Program composers keep a native selection ([`super::composer`]).
	pub native_editing:    bool,
	/// A plain click opens links ([`crate::settings::LinkClick::Click`]).
	pub plain_links:       bool,
	/// Command blocks show their native view ("Native command output").
	pub native_output:     bool,
	/// The window has keyboard focus: carets blink
	/// ([`stencil_surface::Env::window_focused`]).
	pub window_focused:    bool,
	/// The phone shell ([`stencil_surface::Env::phone`]).
	pub phone:             bool,
	/// The quick terminal's Summon card, which grows with its chat
	/// ([`stencil_surface::Env::compact`], [`super::quick::compact`]).
	pub compact:           bool,
	/// The window is the touch-first phone client at any width (a phone,
	/// a tablet, [`super::phone::client`]): its chats' composers offer +
	/// ([`PaneCx::attach`]), its keyboard having no paste of a photo or a
	/// file.
	pub touch_client:      bool,
	/// The window's image cache (the notebooks'): the `md` images of a
	/// pane's chats resolve through it, against the pane's directory
	/// ([`stencil_surface::Env::images`]).
	pub images:            Images,
	/// The routes of the attached remote hosts' pages: a chat's `web`
	/// pages load their host's files and `localhost`
	/// ([`stencil_surface::Env::web`], [`super::file::served`]).
	pub routes:            Vec<(crate::session::hosts::HostId, stencil_webview::WebAddresses)>,
}

impl Cx {
	/// The window's context for pane views.
	pub fn of(app: &Tern, visible: bool) -> Self {
		let env = app.session.surface_env();
		let mut cx = Self {
			stage_tick: None,
			dark: env.dark,
			sized_headings: app.session.settings.headings() == crate::settings::Headings::Sized,
			theme_markdown: app.session.settings.md_colors() == crate::settings::MarkdownColors::Theme,
			split_diffs: app.session.settings.surface_diffs == crate::settings::DiffLayout::Split,
			tab_width: app.session.settings.surface_tab_width,
			fold_work: app.session.settings.surface_fold_work,
			expand_thoughts: !app.session.settings.surface_fold_thinking,
			thought_lines: app.session.settings.surface_thought_lines,
			wrap_code: app.session.settings.surface_wrap,
			fold_unfocused: !app.session.settings.keep_composer_open,
			markdown_composer: app.session.settings.composer_text
				== crate::settings::ComposerText::Markdown,
			chat: app.session.settings.surface_chat,
			chat_width: app.session.settings.chat_width,
			intro: app
				.session
				.settings
				.welcome_intro
				.fixed(app.session.files.headless),
			settings_window: app.session.settings.program_settings
				== crate::settings::ProgramSettings::Window,
			font: f32::from(app.session.settings.font_size),
			ui_font: f32::from(app.session.settings.ui_size()),
			visible,
			aside: f32::from(app.session.settings.prefs_width),
			native_editing: app.session.settings.native_editing,
			plain_links: app.session.settings.link_click == crate::settings::LinkClick::Click,
			native_output: app.session.settings.command_lenses,
			window_focused: app.session.window_focused,
			phone: super::phone::on(app),
			#[cfg(any(target_os = "macos", target_os = "linux", windows))]
			compact: super::quick::compact(app),
			#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
			compact: false,
			touch_client: super::phone::client(app),
			images: app.notebooks.images.clone(),
			routes: routes(&app.session),
		};
		if visible && let Some(tick) = app.stage.surface_tick() {
			cx.stage_tick = Some((tick, cx.fit_context()));
		}
		cx
	}
}

/// The routes of the attached remote hosts' pages ([`Cx::routes`]).
#[cfg_attr(wasm, expect(clippy::missing_const_for_fn, reason = "native asks the hosts' links"))]
fn routes(
	session: &crate::session::Session,
) -> Vec<(crate::session::hosts::HostId, stencil_webview::WebAddresses)> {
	#[cfg(native)]
	{
		session
			.hosts()
			.iter()
			.filter_map(|host| Some((host.id, super::file::served::host_addresses(session, host.id)?)))
			.collect()
	}
	#[cfg(not(native))]
	{
		let _ = session;
		Vec::new()
	}
}

/// What one pane adds to the window's [`Cx`] for its views.
#[derive(Clone, Debug)]
pub struct PaneCx<'a> {
	/// The pane.
	pub id:       u64,
	/// Where the pane works ([`crate::session::Pane::cwd`]): what the
	/// images of its chats' Markdown resolve relative sources against
	/// ([`stencil_surface::Env::images`]).
	pub dir:      PathBuf,
	/// The pane is its tab's focus: the composer unfolds; elsewhere it
	/// folds to its caption and usage ([`stencil_surface::Env::focused`]).
	pub focused:  bool,
	/// What the pane is called ([`crate::session::Pane::label`]): the
	/// folded composer's caption.
	pub caption:  &'a str,
	/// The pane's directory for the composer bar
	/// ([`stencil_surface::Env::place`]), none when the window shows it
	/// already (the widget bar's Directory widget, a pane header).
	pub place:    Option<&'a Place>,
	/// Shell code blocks offer Run ([`stencil_surface::Env::run_code`]):
	/// the pane's program runs on this machine ([`runs::here`]).
	pub run_code: bool,
	/// The omp profile the pane's program runs under
	/// ([`crate::session::Session::omp_profile`]); empty for the default.
	pub profile:  &'a str,
	/// The pull request of the branch the pane works on
	/// ([`crate::session::Session::pull_of`]).
	pub pull:     Option<&'a crate::pulls::Pull>,
	/// The checkout the pane works in ([`crate::session::ChatTags::git`]),
	/// for its composer bar chip.
	pub git:      Option<&'a stencil_surface::Checkout>,
	/// The window reads and shows this pane's checkout
	/// ([`crate::session::Session::shows_checkout`]): its program hears so
	/// (`checkout`) and reads none itself.
	pub checkout: bool,
	/// Pictures and files can be attached to its program's prompt
	/// ([`stencil_surface::Env::attach`], [`attaches`]).
	pub attach:   bool,
}

/// Whether pictures and files can be attached to `pane`'s program's prompt:
/// it reads pastes itself (mode 5522, as omp does), so what is pasted to it
/// reaches it wherever it runs ([`super::attach`]).
pub fn attaches(pane: &crate::session::Pane) -> bool {
	pane
		.term
		.as_ref()
		.is_some_and(|t| t.screen().paste_events())
}

/// What a view asked the window to do (menus, the clipboard, URLs, images).
pub enum Ask {
	/// Show node `node`'s context menu from surface `key` of pane `pane`.
	Menu {
		/// The pane.
		pane:  u64,
		/// The surface.
		key:   SurfaceId,
		/// The node.
		node:  String,
		/// The node's row it is for (a `table` row).
		item:  Option<String>,
		/// Viewport x.
		x:     f32,
		/// Viewport y.
		y:     f32,
		/// The entries.
		items: Vec<stencil_surface::view::MenuItem>,
		/// The element it rises out of ([`menus::rise`]), when one.
		from:  Option<NodeId>,
	},
	/// Show the text menu of pane `pane`'s focused field
	/// ([`menus::field_menu`]).
	FieldMenu {
		/// The pane.
		pane: u64,
		/// Viewport x.
		x:    f32,
		/// Viewport y.
		y:    f32,
	},
	/// Play this haptic ([`super::touch::haptic`]; the phone shell only).
	Haptic(stencil_surface::Haptic),
	/// A chat's full-screen page opened or closed: the phone's top bar
	/// shows the way back (`‹ Chat`) again.
	Paged,
	/// Offer what to attach to pane `pane`'s prompt ([`super::attach`]).
	Attach {
		/// The pane.
		pane:   u64,
		/// The composer's + button, which the menu opens from.
		anchor: NodeId,
	},
	/// Edit pane `pane`'s composer draft in the draft editor (its expand
	/// button, [`super::draft`]).
	EditDraft {
		/// The pane.
		pane: u64,
	},
	/// Type into pane `pane`'s composer: on a phone it unfolds over the
	/// keyboard ([`super::softkeys::resume`]); elsewhere it takes the keys.
	Compose {
		/// The pane.
		pane: u64,
	},
	/// Read file `path` (at most `limit` bytes of it) for read `id` of
	/// surface `key` of pane `pane` ([`super::surface_read`]).
	ReadFile {
		/// The pane.
		pane:  u64,
		/// The surface.
		key:   SurfaceId,
		/// The read.
		id:    stencil_surface::ReadId,
		/// The file, as the program named it.
		path:  String,
		/// Most bytes to read; `None`: all of it.
		limit: Option<u64>,
	},
	/// Tell surface `key` of pane `pane` what `path` is, for stat `id`
	/// ([`super::surface_read::stat`]).
	StatFile {
		/// The pane.
		pane: u64,
		/// The surface.
		key:  SurfaceId,
		/// The stat.
		id:   stencil_surface::ReadId,
		/// The path, as a link names it.
		path: String,
	},
	/// Show this file in the phone's Files page, from pane `pane`.
	ShowInFiles {
		/// The pane.
		pane: u64,
		/// The path (or `file://` URL).
		path: String,
	},
	/// Put this on the clipboard.
	Copy(String),
	/// Open this URL or path from pane `pane`, as a ⌘-click on the grid
	/// would (`TermHost::open_url`).
	Open {
		/// The pane.
		pane:   u64,
		/// The URL or path.
		target: String,
		/// The modifiers the click held.
		mods:   Modifiers,
	},
	/// Open the file a built-in lens's activated row names, from pane
	/// `pane`, as [`Ask::Open`] does, dropping the word the activating
	/// double click selected.
	OpenRow {
		/// The pane.
		pane:   u64,
		/// The row's file link: a `file://` URL or a path as written
		/// (`~/notes`).
		target: String,
	},
	/// Review the pane's checkout's changes over the tab
	/// ([`stencil_surface::Output::ReviewChanges`], its composer bar chip).
	ReviewChanges {
		/// The pane.
		pane: u64,
	},
	/// Pick a directory to move the pane's agent session to
	/// ([`stencil_surface::Output::MoveSession`], its composer bar's place
	/// chip): Move agent to directory
	/// ([`super::picker::Browse::MoveSession`]).
	MoveSession {
		/// The pane.
		pane: u64,
	},
	/// Show these images large, from the one at `at` ([`super::lightbox`]).
	Zoom {
		/// The images, their bytes from the screen's blob store.
		shots: Vec<lightbox::Shot>,
		/// The one clicked.
		at:    usize,
	},
	/// Let the user draw on this picture of a program's ([`super::annotate`]).
	Annotate {
		/// Where the drawing goes.
		target: super::annotate::Target,
		/// The picture, from the screen's blob store.
		bytes:  Arc<[u8]>,
		/// What it is called (may be empty).
		name:   String,
	},
	/// Show this mermaid diagram large ([`lightbox::open_diagram`]).
	Diagram(String),
	/// Show this standalone SVG figure large ([`lightbox::open_figure`]).
	Figure {
		/// The drawing as a standalone SVG.
		svg:    String,
		/// Its fence's source.
		source: String,
	},
	/// Show this 3D model fence large on the phone
	/// ([`lightbox::open_model`]).
	Model {
		/// The fence's language (`obj`, `wrl`).
		lang:   String,
		/// Its source.
		source: String,
	},
	/// Deliver an action from a native canvas to its owner in this window.
	Canvas {
		/// The pane.
		pane:  u64,
		/// The surface's action event.
		event: Value,
	},
	/// Pass this user event from plugin lens block `key` of pane `pane` to
	/// the plugin ([`crate::session::Session::block_event`]).
	Block {
		/// The pane.
		pane:  u64,
		/// The lens block.
		key:   SurfaceId,
		/// The event (`{"ev": …}`).
		event: Value,
	},
	/// Run a code block of surface `key` of pane `pane` ([`runs::start`]).
	Run {
		/// The pane.
		pane:  u64,
		/// The surface.
		key:   SurfaceId,
		/// The run its view reports on.
		id:    RunId,
		/// What runs it.
		shell: Shell,
		/// The code.
		code:  String,
		/// The folder its `md` node names (`cwd`), as written.
		cwd:   Option<String>,
	},
	/// Interrupt run `id` of surface `key` of pane `pane` ([`runs::stop`]).
	Stop {
		/// The pane.
		pane: u64,
		/// The surface.
		key:  SurfaceId,
		/// The run.
		id:   RunId,
	},
	/// End run `id` of surface `key` of pane `pane`, whose code block is
	/// gone ([`runs::forget`]).
	Forget {
		/// The pane.
		pane: u64,
		/// The surface.
		key:  SurfaceId,
		/// The run.
		id:   RunId,
	},
	/// Show file `path` in a viewer in slot `el` of `media` node `node` of
	/// surface `key` of pane `pane` ([`surface_media::mount`]).
	Media {
		/// The pane.
		pane: u64,
		/// The surface.
		key:  SurfaceId,
		/// The `media` node.
		node: String,
		/// Its slot, where the viewer mounts.
		el:   NodeId,
		/// The file.
		path: String,
		/// The git object of it to show instead (`HEAD`, a sha, `:0`).
		rev:  Option<String>,
		/// The pan/zoom group.
		link: Option<String>,
	},
	/// Drop the viewer of `media` node `node` of surface `key` of pane
	/// `pane`, whose slot went ([`surface_media::unmount`]).
	Unmedia {
		/// The pane.
		pane: u64,
		/// The surface.
		key:  SurfaceId,
		/// The `media` node.
		node: String,
	},
	/// Surface `key` of pane `pane` is gone: what its `media` slots kept
	/// goes with it ([`surface_media::forget`]).
	Gone {
		/// The pane.
		pane: u64,
		/// The surface.
		key:  SurfaceId,
	},
	/// Pane `pane`'s screen surface view failed: its crashed page fills the
	/// pane and takes its keys ([`super::stage::focus_grid`]).
	Crashed {
		/// The pane.
		pane: u64,
	},
}

/// The ask of a media output of surface `key` of pane `pane`
/// ([`Output::Media`], [`Output::Unmedia`]); `None` for any other output.
fn media_ask(pane: u64, key: SurfaceId, out: Output) -> Option<Ask> {
	match out {
		Output::Media { node, el, path, rev, link } => {
			Some(Ask::Media { pane, key, node, el, path, rev, link })
		},
		Output::Unmedia { node } => Some(Ask::Unmedia { pane, key, node }),
		_ => None,
	}
}

/// The file link of the row a lens's `activate` `event` names (a list's
/// item node, or a table's row): the last in the row's `label` (a rename's
/// new path), else the first anywhere in the row. `None` for any other
/// event and a row that names no file.
fn activated_file(doc: &stencil_term::Document, event: &Value) -> Option<String> {
	/// The file hrefs of the spans in `v` in order: `file://` URLs and paths
	/// as written (`~/notes`, [`crate::pathlink::linked`]).
	fn files(v: &Value, out: &mut Vec<String>) {
		match v {
			Value::Object(o) => {
				if let Some(href) = o.get("href").and_then(Value::as_str)
					&& (href.starts_with("file://") || crate::pathlink::linked(href).is_some())
				{
					out.push(href.to_owned());
				}
				o.values().for_each(|v| files(v, out));
			},
			Value::Array(a) => a.iter().for_each(|v| files(v, out)),
			_ => {},
		}
	}
	if event.get("ev").and_then(Value::as_str) != Some("activate") {
		return None;
	}
	let item = event.get("item").and_then(Value::as_str)?;
	let row = match doc.get(item) {
		Some(node) if node.kind() == stencil_term::Kind::Item => node.props(),
		_ => doc
			.get(event.get("id").and_then(Value::as_str)?)?
			.prop("rows")?
			.as_array()?
			.iter()
			.find(|r| r.get("id").and_then(Value::as_str) == Some(item))?
			.as_object()?,
	};
	let mut found = Vec::new();
	if let Some(label) = row.get("label") {
		files(label, &mut found);
	}
	if let Some(last) = found.pop() {
		return Some(last);
	}
	row.values().for_each(|v| files(v, &mut found));
	found.into_iter().next()
}

/// The measured cell of `grid` and its face's advance
/// ([`stencil_surface::Env::advance`]), else the pty's whole-pixel cell of
/// `screen` as wide as the advance: `--sf-cw` widths must hold as many
/// glyphs as they count.
fn cell(grid: &Grid, screen: &stencil_term::Screen) -> (Size, f32) {
	grid.cell().map_or_else(
		|| {
			let c = screen.cell_size();
			(Size::new(px(c.width), px(c.height)), px(c.width))
		},
		|cell| (cell.size(), cell.advance()),
	)
}

/// What a view of `surfaces` in pane `pane` syncs and fits with.
fn env<'a>(
	surfaces: &'a stencil_term::Surfaces,
	cx: &'a Cx,
	pane: &PaneCx<'a>,
	(cell, advance): (Size, f32),
	now: f64,
) -> Env<'a, Tern> {
	Env {
		surfaces,
		dark: cx.dark,
		font: cx.font,
		ui_font: cx.ui_font,
		cell,
		advance,
		now,
		visible: cx.visible,
		sized_headings: cx.sized_headings,
		theme_markdown: cx.theme_markdown,
		split_diffs: cx.split_diffs,
		tab_width: cx.tab_width,
		fold_work: cx.fold_work,
		expand_thoughts: cx.expand_thoughts,
		thought_lines: cx.thought_lines,
		wrap_code: cx.wrap_code,
		chat: cx.chat,
		chat_width: cx.chat_width,
		intro: cx.intro.unwrap_or_else(|| random_intro(pane.id)),
		settings_window: cx.settings_window,
		focused: pane.focused,
		// Summon's card is its chat: it never folds it into a pill.
		fold_unfocused: cx.fold_unfocused && !cx.compact,
		window_focused: cx.window_focused,
		phone: cx.phone,
		compact: cx.compact,
		caption: pane.caption,
		place: pane.place.map_or_default(|p| stencil_surface::Place {
			label: &p.label,
			path:  &p.path,
			icon:  p.icon,
		}),
		tags: stencil_surface::Tags {
			profile: pane.profile,
			pull:    pane.pull.map(|p| stencil_surface::Pull {
				number: p.number,
				url:    &p.url,
				title:  &p.title,
			}),
			git:     pane.git,
		},
		native_editing: cx.native_editing,
		markdown_composer: cx.markdown_composer,
		plain_links: cx.plain_links,
		run_code: pane.run_code,
		native_output: cx.native_output,
		// A chat's Markdown images: the pane's directory, its host's files
		// through its hub ([`crate::view::notebook::fetch_images`]), `data:`
		// URIs and addresses; the window's cache decodes them off the UI
		// thread.
		images: Some(cx.images.resolver(pane.id, pane.dir.clone(), None)),
		images_version: cx.images.revision(),
		attach: cx.touch_client && pane.attach,
		// The draft editor stands over the tab as a glimpse does: the
		// phone, which has no glimpses, keeps the composer's own.
		draft_editor: !cx.phone,
		web: cx
			.routes
			.iter()
			.find(|(host, _)| *host == crate::session::hosts::host_of(pane.id))
			.map(|(_, route)| route),
	}
}

impl Views {
	/// Mounts views for new surfaces, drops those of gone ones and diffs
	/// every view with its document ([`View::sync`]); true when any DOM
	/// changed.
	fn sync(
		&mut self,
		ui: &mut Ui<Tern>,
		grid: &mut Grid,
		term: &mut Terminal,
		cx: &Cx,
		pane: &PaneCx<'_>,
	) -> bool {
		let screen = term.screen();
		let surfaces = screen.surfaces();
		let stand_in = surfaces.stand_in();
		grid.set_underlap(cx.chat.underlap());
		grid.set_docking(cx.chat.docking());
		let mut changed = false;
		let mut at = 0;
		while at < self.mounted.len() {
			let key = self.mounted[at].key;
			let cover = surfaces.get(key).map(|s| surfaces.covers(s));
			if cover.is_some_and(|c| c == self.mounted[at].cover) {
				at += 1;
				continue;
			}
			let gone = self.mounted.swap_remove(at);
			let unmedia = gone.view.unmount(ui);
			self.parted.extend(
				gone
					.held
					.into_iter()
					.chain(unmedia)
					.filter_map(|out| media_ask(pane.id, key, out)),
			);
			for (_, copy) in gone.copies {
				// A copy's media slots stay empty: it tells the host nothing.
				drop(copy.unmount(ui));
			}
			if cover.is_none() {
				self.parted.push(Ask::Gone { pane: pane.id, key });
			}
			if !gone.cover {
				grid.drop_block(ui, key);
			}
			changed = true;
		}
		// Laid out before the views sync: a screen surface's first `reveal`
		// scrolls its `main`, which a cover out of layout can't.
		let page = surfaces.page().map(stencil_term::Surface::key);
		if self.page.map(|p| p.key) != page {
			self.page = page.map(|key| Page { key, drawn: None, shown: false });
		}
		grid.set_cover(ui, self.cover());
		let cell = cell(grid, screen);
		let tail = surfaces
			.iter()
			.rfind(|surface| !surfaces.covers(surface))
			.map(|surface| surface.key());
		for surface in surfaces.iter() {
			let key = surface.key();
			let cover = surfaces.covers(surface);
			if !self.mounted.iter().any(|m| m.key == key) {
				// A page's dock and overlays live in the cover with it: the
				// pane's dock and layer hold the inline surface's, hidden
				// with the rest of it while covered. A screen surface standing
				// in for the inline one draws where it does.
				let (main, dock, layer) = if cover {
					(grid.cover(), grid.cover(), grid.cover())
				} else {
					(grid.block(ui, key), grid.dock(), grid.layer())
				};
				let mut view = View::mount(ui, Hosts { main, dock, layer });
				// A transcript the pane first shows fills in over frames; a
				// page fills unseen at once ([`Page`]).
				view.pace(!cover);
				let mut m = Mounted {
					key,
					view,
					cover,
					under: false,
					seq: 0,
					reveal: 0,
					copies: Vec::new(),
					held: Vec::new(),
					fitted: None,
					remark: false,
					marked: None,
				};
				// Thumbnails already showing the pane (a level open while
				// the program opens a surface) copy it too: a screen one
				// covers them along with the pane.
				for mirror in grid.mirrors().to_vec() {
					copy(ui, grid, &mut m, mirror);
				}
				self.mounted.push(m);
			}
			let Some(m) = self.mounted.iter_mut().find(|m| m.key == key) else {
				continue;
			};
			let env = env(surfaces, cx, pane, cell, ui.now);
			let drawn = m.view.sync(ui, surface, &env);
			m.remark |= drawn;
			changed |= drawn;
			let under = stand_in.is_some_and(|s| s.inline == key);
			if under != m.under {
				m.under = under;
				m.view.set_hidden(ui, under);
				for (_, copy) in &m.copies {
					copy.set_hidden(ui, under);
				}
				if !under {
					m.view.returned();
				}
				changed = true;
			}
		}
		self.sync_dock(ui, grid, surfaces, tail);
		let works = tail
			.and_then(|key| surfaces.get(key))
			.is_some_and(|surface| self.works(surface));
		grid.set_live(ui, works);
		// The IME composition in the grid's field draws in the live view's
		// focused editor, at the caret the field sits at ([`Self::place_caret`]).
		let live = surfaces.live_id();
		let preedit = grid.composition(ui).cloned();
		for m in &mut self.mounted {
			m.view
				.compose(ui, preedit.as_ref().filter(|_| Some(m.key) == live));
		}
		// Another chat shows in the pane (a subagent's in place of the
		// session's, or the session's back): it opens at its end.
		if stand_in != self.stand_in {
			self.stand_in = stand_in;
			grid.scroll_to_end(ui, term);
		}
		changed
	}

	/// Installs the inline tail's composer floor, bare row and welcome slot.
	/// The structural stamp can move after the stage draw (e.g. on laying
	/// out its grid) even when no pane inputs or surface documents changed.
	fn sync_dock(
		&mut self,
		ui: &Ui<Tern>,
		grid: &mut Grid,
		surfaces: &stencil_term::Surfaces,
		tail: Option<SurfaceId>,
	) {
		self.docked = tail.and_then(|key| {
			let surface = surfaces.get(key)?;
			let at = (key, surface.doc().version(), ui.structure_generation());
			if let Some((seen, parts)) = self.docked
				&& seen == at
			{
				return Some((seen, parts));
			}
			let m = self.mounted.iter().find(|m| m.key == key)?;
			let floor = m.view.floor(ui, surface);
			let bare = floor.and_then(|f| m.view.bare(ui, f));
			Some((at, [floor, bare, m.view.slot(ui)]))
		});
		let [floor, bare, slot] = self.docked.map_or([None; 3], |(_, parts)| parts);
		grid.set_floor(floor);
		grid.set_bare(bare);
		grid.set_slot(slot);
	}

	/// Whether omp works on a turn in `surface` ([`working`]). Its dock is
	/// walked again only once the dock's subtree stamp moved (a frame
	/// changed something in it) or another surface is asked about: every
	/// frame asks, and most change nothing there.
	fn works(&mut self, surface: &stencil_term::Surface) -> bool {
		let at = (surface.key(), surface.doc().get("dock").map(|dock| dock.subtree()));
		if let Some((seen, found)) = self.working
			&& seen == at
		{
			return found;
		}
		let found = working(surface);
		self.working = Some((at, found));
		found
	}

	/// Fits the views to the laid-out frame ([`View::fit`]): every view,
	/// or with `moved` only those whose part of their block shown changed
	/// since their last fit (a draw of the grid scrolled them), and reads
	/// the marks of the views drawn, scrolled or measured anew since (their
	/// extents moved: marks read off an earlier layout would stay on heights
	/// already gone). True when the marks changed: the grid draws its track
	/// again.
	fn fit(
		&mut self,
		ui: &mut Ui<Tern>,
		grid: &mut Grid,
		term: &Terminal,
		cx: &Cx,
		pane: &PaneCx<'_>,
		moved: bool,
	) -> bool {
		let screen = term.screen();
		let surfaces = screen.surfaces();
		let cell = cell(grid, screen);
		let mut marked = false;
		// Back in sight (or warming up out of sight) since the program heard
		// the pane went: a window the output meanwhile moved off what a view
		// holds fills in over frames.
		let back = self.told.is_some_and(|(.., shown)| !shown);
		for m in &mut self.mounted {
			let Some(surface) = surfaces.get(m.key).filter(|_| !m.under) else {
				continue;
			};
			let measured = if m.cover {
				None
			} else {
				grid.block_view(m.key)
			};
			if !moved || measured != m.fitted {
				let env = env(surfaces, cx, pane, cell, ui.now);
				if back {
					m.view.returned();
				}
				m.remark |= m.view.fit(ui, surface, &env);
			}
			if m.cover {
				m.fitted = measured;
				continue;
			}
			let revision = m.view.items_revision(ui);
			// The scrollbar's minimap: the transcript's prompts, read off
			// the same layout as the track is drawn by.
			if m.remark || m.fitted != measured || m.marked != revision {
				m.remark = false;
				m.marked = revision;
				if let Some(marks) = m.view.marks(ui, surface) {
					grid.set_marks(m.key, marks);
					marked = true;
				}
			}
			m.fitted = measured;
		}
		marked
	}

	/// Reserves the grid's aside ([`Grid::set_aside`]) for a settings sheet
	/// docked in the live inline surface's layer: the grid (and the
	/// program) narrow beside it at the pane's right edge.
	fn reserve(&self, ui: &mut Ui<Tern>, grid: &mut Grid, term: &Terminal, cx: &Cx) {
		let covered = term.screen().surfaces().page().is_some();
		let aside = !covered && self.live(term).is_some_and(View::aside);
		grid.set_aside(ui, aside.then_some(cx.aside));
	}

	/// After the grid drew: acknowledges the frames now on screen, tells
	/// the program about size and visibility changes, handles `reveal`
	/// requests and collects what the views asked for.
	fn after_draw(
		&mut self,
		ui: &mut Ui<Tern>,
		grid: &mut Grid,
		term: &mut Terminal,
		pane: &PaneCx<'_>,
		cx: &Cx,
		asks: &mut Vec<Ask>,
	) {
		let checkout = pane.checkout;
		let (pane, dir) = (pane.id, pane.dir.as_path());
		let mut reveals = Vec::new();
		let mut events = Vec::new();
		let mut typed = String::new();
		let mut escape = false;
		let mut presses = Vec::new();
		asks.append(&mut self.parted);
		for m in &mut self.mounted {
			let Some(surface) = term.screen().surfaces().get(m.key) else {
				continue;
			};
			let (open, seq) = (surface.is_open(), surface.seq());
			// A command block's program has exited (or never listened): its
			// view's events go to the plugin whose lens shows it, if any.
			let block = surface.mode() == SurfaceMode::Block;
			let canvas = surface.role() == Some("plugin.tern.canvas");
			let plugin_lens = block
				&& surface
					.role()
					.is_some_and(|role| role.starts_with("lens.plugin."));
			if let Some(r) = surface.reveal()
				&& r.serial > m.reveal
			{
				m.reveal = r.serial;
				reveals.push((m.key, r.id.clone(), None, r.at));
			}
			if seq > m.seq {
				m.seq = seq;
				if open {
					let key = m.key;
					term.respond(|s| s.surface_rendered(key, seq));
				}
			}
			for out in m.held.drain(..).chain(m.view.take()) {
				match out {
					// Clicks, and splits let go of (`change`), go to the
					// canvas's owner.
					Output::Event(event) if canvas => {
						let ev = event.get("ev").and_then(Value::as_str);
						if matches!(ev, Some("action" | "change")) {
							asks.push(Ask::Canvas { pane, event });
						}
					},
					Output::Event(event) if plugin_lens => {
						asks.push(Ask::Block { pane, key: m.key, event });
					},
					// A built-in lens's row activated (a double click, a tap on
					// the phone): one that names a file opens it as ⌘-clicking
					// its path does.
					Output::Event(event) if block => {
						if let Some(target) = term
							.screen()
							.surfaces()
							.get(m.key)
							.and_then(|s| activated_file(s.doc(), &event))
						{
							asks.push(Ask::OpenRow { pane, target });
						}
					},
					Output::Event(event) => events.push(event),
					// Typing a field kept until its program could read it.
					Output::Typed(text) if open && !block => typed.push_str(&text),
					Output::Typed(_) => {},
					// A press outside a panel that closes on one.
					Output::Escape if open && !block => escape = true,
					Output::Escape => {},
					// A touch control pressing the program's keys.
					Output::Press(keys) if open && !block => presses.extend(keys),
					Output::Press(_) => {},
					// A transcript's crashed page leaves the keys at the prompt.
					Output::Crashed if m.cover => asks.push(Ask::Crashed { pane }),
					Output::Crashed => {},
					Output::Reveal { id, span, at } => reveals.push((m.key, id, span, at)),
					Output::Copy { text, node } => {
						// It shows where it came from, as a copied selection does.
						if let Some(rect) = node.and_then(|id| m.view.rect(ui, &id)) {
							grid.flash_copied_at(ui, rect);
						}
						asks.push(Ask::Copy(text));
					},
					Output::Open { target, mods } => asks.push(Ask::Open { pane, target, mods }),
					Output::ReviewChanges => asks.push(Ask::ReviewChanges { pane }),
					Output::MoveSession => asks.push(Ask::MoveSession { pane }),
					Output::ShowInFiles(path) => asks.push(Ask::ShowInFiles { pane, path }),
					Output::Paged => asks.push(Ask::Paged),
					Output::Compose => asks.push(Ask::Compose { pane }),
					Output::Attach { anchor } => asks.push(Ask::Attach { pane, anchor }),
					Output::EditDraft => asks.push(Ask::EditDraft { pane }),
					Output::ReadFile { id, path, limit } => {
						asks.push(Ask::ReadFile { pane, key: m.key, id, path, limit });
					},
					Output::StatFile { id, path } => {
						asks.push(Ask::StatFile { pane, key: m.key, id, path });
					},
					Output::Diagram(source) => asks.push(Ask::Diagram(source)),
					Output::Figure { svg, source } => asks.push(Ask::Figure { svg, source }),
					Output::Model { figure } => {
						if let Some((lang, source)) = stencil_model::fence_source(ui, figure) {
							asks.push(Ask::Model { lang, source });
						}
					},
					Output::Zoom { images, at } => {
						let shots = images
							.into_iter()
							.map(|z| lightbox::Shot {
								bytes:  z.bytes,
								name:   z.name,
								href:   z.href,
								source: None,
							})
							.collect();
						asks.push(Ask::Zoom { shots, at });
					},
					// A surface the program closed takes no drawing back: the
					// picture only shows large.
					Output::Annotate { node, blob, name } => {
						let surfaces = term.screen().surfaces();
						let Some(bytes) = surfaces.blob(&blob).map(|b| b.shared()) else {
							continue;
						};
						let sf = surfaces
							.get(m.key)
							.filter(|s| s.is_open() && s.listens())
							.map(|s| s.id().to_owned());
						asks.push(if let Some(sf) = sf {
							Ask::Annotate {
								target: super::annotate::Target { pane, sf, node },
								bytes,
								name,
							}
						} else {
							let shot = lightbox::Shot { bytes, name, href: None, source: None };
							Ask::Zoom { shots: vec![shot], at: 0 }
						});
					},
					// A chat's Markdown image, as its `md` resolved it (`env`).
					Output::Image { src, name } => {
						if let Some(shot) = cx.images.shot(pane, dir, None, &src, &name) {
							asks.push(Ask::Zoom { shots: vec![shot], at: 0 });
						}
					},
					Output::Run { id, shell, code, cwd } => {
						asks.push(Ask::Run { pane, key: m.key, id, shell, code, cwd });
					},
					Output::Stop(id) => asks.push(Ask::Stop { pane, key: m.key, id }),
					Output::Forget(id) => asks.push(Ask::Forget { pane, key: m.key, id }),
					out @ (Output::Media { .. } | Output::Unmedia { .. }) => {
						asks.extend(media_ask(pane, m.key, out));
					},
					Output::Menu { node, item, x, y, items, from } => {
						asks.push(Ask::Menu { pane, key: m.key, node, item, x, y, items, from });
					},
					Output::FieldMenu { x, y } => asks.push(Ask::FieldMenu { pane, x, y }),
					Output::Haptic(h) => asks.push(Ask::Haptic(h)),
				}
			}
		}
		let screen = term.screen();
		let cell = screen.cell_size();
		let told = (screen.cols(), (cell.width, cell.height), cx.visible);
		if self.told != Some(told)
			&& let Some(sf) = screen.surfaces().live().map(|s| s.id().to_owned())
		{
			let was = self.told;
			self.told = Some(told);
			let (cols, (w, h), visible) = told;
			// A daemon's pane, which other windows may show at other sizes,
			// hears its size from the daemon: the one it gives the program.
			if was.is_none_or(|(c, size, _)| (c, size) != (cols, (w, h)))
				&& !term.far_end_sizes_surfaces()
			{
				events.push(
					json!({"ev": "resize", "sf": sf, "cols": cols, "cell": {"w": w, "h": h}, "visible": visible}),
				);
			}
			// A daemon of the sight level tells it whether any window shows it.
			if was.is_some_and(|(.., v)| v != visible) && term.sight() != stencil_term::Sight::FarEnd {
				events.push(json!({"ev": "visible", "sf": sf, "visible": visible}));
			}
		}
		// The program hears whether the window reads and shows its checkout:
		// while it does, the program's own git and pull-request reads stand
		// down, and they come back when it stops. A daemon showing the pane
		// in several windows tells it what the window its sizes come from
		// says, else this window tells it.
		if let Some(live) = screen.surfaces().live() {
			let told = Some((live.key(), checkout));
			let sf = (self.checkout_told != told).then(|| live.id().to_owned());
			self.checkout_told = told;
			if !term.tell_checkout(checkout)
				&& let Some(sf) = sf
			{
				events.push(json!({"ev": "checkout", "sf": sf, "shown": checkout}));
			}
		}
		if !typed.is_empty() {
			term.write(typed.as_bytes());
		}
		if escape {
			let _ = term.press(stencil_term::Key::Escape, stencil_term::Mods::EMPTY);
		}
		for key in presses {
			let _ = term.press(key, stencil_term::Mods::EMPTY);
		}
		if !events.is_empty() {
			term.respond(|s| {
				for event in &events {
					s.surface_event(event);
				}
			});
			for event in events {
				self.hear(event);
			}
		}
		for (key, id, span, at) in reveals {
			self.reveal(ui, grid, term, key, &id, span, match at {
				RevealAt::Start => Align::Start,
				RevealAt::End => Align::End,
				RevealAt::Nearest => Align::Nearest,
			});
		}
		self.warm(ui, grid);
	}

	/// What the cover does over the pane ([`Page`]).
	const fn cover(&self) -> Cover {
		match self.page {
			None => Cover::Off,
			Some(Page { shown: true, .. }) => Cover::On,
			Some(_) => Cover::Warming,
		}
	}

	/// Shows the page over the pane once its view drew a frame of the
	/// program's and holds the whole window a committed layout wants (the
	/// blocks a fit mounted are measured as the frame's layout batch
	/// commits, and their heights may move the window:
	/// [`stencil_ui::Document::frame_layout_pending`]), or [`WARM_MS`] after
	/// that frame; from then on its view paces fills as a transcript's does.
	/// Until then it asks for frames.
	fn warm(&mut self, ui: &mut Ui<Tern>, grid: &mut Grid) {
		let Some(page) = self.page.as_mut().filter(|p| !p.shown) else {
			return;
		};
		let Some(m) = self
			.mounted
			.iter_mut()
			.find(|m| m.key == page.key && m.cover && m.seq > 0)
		else {
			return;
		};
		let now = ui.now;
		let since = *page.drawn.get_or_insert(now);
		let whole = !ui.frame_layout_pending() && !m.view.window_pending(ui);
		if !whole && now - since < WARM_MS {
			ui.wake_at(now);
			return;
		}
		tracing::debug!(waited = now - since, whole, "page shown");
		page.shown = true;
		m.view.pace(true);
		grid.set_cover(ui, Cover::On);
		ui.wake_at(now);
	}

	/// Scrolls the pane so node `id` of surface `key` shows, or the part
	/// `span` (top, height down its box) of it, placed by `align`; nothing
	/// while the node is not mounted (virtualized away).
	fn reveal(
		&self,
		ui: &mut Ui<Tern>,
		grid: &mut Grid,
		term: &mut Terminal,
		key: SurfaceId,
		id: &str,
		span: Option<(f32, f32)>,
		align: Align,
	) {
		let Some((top, h)) = self.offset(ui, term, key, id) else {
			return;
		};
		let (top, h) = span.map_or((top, h), |(at, h)| (top + at, h));
		grid.reveal(ui, term, Target::Block { key, top, h }, align);
	}

	/// Node `id`'s (top, height) inside surface `key`'s block (px): exact
	/// when drawn, else its view's estimate (it may be virtualized away).
	pub fn offset(
		&self,
		ui: &mut Ui<Tern>,
		term: &Terminal,
		key: SurfaceId,
		id: &str,
	) -> Option<(f32, f32)> {
		let m = self.mounted.iter().find(|m| m.key == key && !m.cover)?;
		let surface = term.screen().surfaces().get(key)?;
		m.view.offset(ui, surface, id)
	}

	/// Keeps continuous motion on the repaint grid, or requests the next
	/// display frame with no grid. Discrete changes keep their deadlines
	/// even when one is closer than the next grid step.
	fn tick(&mut self, ui: &mut Ui<Tern>) -> bool {
		let now = ui.now;
		let mut next: Option<f64> = None;
		// A view hidden under a stand-in shows no motion till it returns.
		for m in self.mounted.iter_mut().filter(|m| !m.under) {
			let views = std::iter::once(&mut m.view).chain(m.copies.iter_mut().map(|(_, v)| v));
			for view in views {
				if let Some(due) = view.tick(ui, now) {
					next = Some(next.map_or(due, |n: f64| n.min(due)));
				}
			}
		}
		self.stepping = next.is_some_and(|due| due <= now);
		let Some(due) = next else {
			return false;
		};
		if self.stepping {
			let paced = ui
				.frame_policy()
				.next_tick(stencil_ui::anim::AnimClass::Repaint, now);
			let Some(at) = paced else {
				return true;
			};
			ui.wake_at(at);
			return false;
		}
		ui.wake_at(due);
		false
	}

	/// Whether a visible pane needs the app on the next frame drawn. A
	/// fit or an item commit can queue work after the last tick ran.
	pub(super) fn frame_pending(&self, ui: &Ui<Tern>) -> bool {
		self.stepping
			|| self
				.mounted
				.iter()
				.any(|m| !m.under && m.view.window_pending(ui))
	}

	/// Puts the grid's IME field at the live view's focused editor's caret
	/// ([`Grid::set_caret`]), where the frame's draws left it; there it
	/// takes a password while that editor is a secret field
	/// ([`View::secret`]: phone keyboards type one), and a Return keeps the
	/// view while that editor's sends are answered elsewhere
	/// ([`View::sends_stay`]: follow-ups to a side question's note). With
	/// no editor focused, an inline surface's program keeps the keys for
	/// what it draws (omp's ask walking its options), so they keep the view
	/// where it is ([`Grid::set_keys_held`]).
	fn place_caret(&self, ui: &mut Ui<Tern>, grid: &mut Grid, term: &Terminal) {
		let live = self.live(term);
		let caret = live.and_then(|v| v.caret(ui));
		let secret = caret.is_some() && live.is_some_and(|v| v.secret());
		ui.set_secret(grid.input(), secret);
		grid.set_caret(ui, caret);
		let surfaces = term.screen().surfaces();
		let surface = surfaces.live();
		let stays = caret.is_some() && live.zip(surface).is_some_and(|(v, s)| v.sends_stay(s));
		grid.set_composer_stays(stays);
		let inline =
			surface.is_some_and(|s| s.mode() == SurfaceMode::Inline) || surfaces.stand_in().is_some();
		grid.set_keys_held(caret.is_none() && inline);
	}

	/// Whether one of the pane's views shows a full-screen page or hold
	/// menu over the chat ([`View::page_open`]): the phone's Back closes it.
	pub fn page_open(&self) -> bool {
		self.mounted.iter().any(|m| m.view.page_open())
	}

	/// Closes the hold menu or page one of the pane's views shows; whether
	/// one closed.
	pub fn close_page(&mut self, ui: &mut Ui<Tern>) -> bool {
		self.mounted.iter_mut().any(|m| m.view.close_page(ui))
	}

	/// The view of `term`'s live surface: where the program's focused
	/// editor is ([`super::composer`]).
	pub fn live(&self, term: &Terminal) -> Option<&View> {
		let live = term.screen().surfaces().live_id()?;
		self.mounted.iter().find(|m| m.key == live).map(|m| &m.view)
	}

	/// Whether plain `PageUp` and `PageDown` page the pane for `term`'s live
	/// surface ([`View::pages_pane`]).
	pub fn pages(&self, ui: &Ui<Tern>, term: &Terminal) -> bool {
		let surfaces = term.screen().surfaces();
		surfaces
			.live()
			.zip(self.live(term))
			.is_some_and(|(surface, view)| view.pages_pane(ui, surfaces, surface))
	}

	/// The live view's focused editor as the host's text system reads it
	/// ([`View::host_text`]) while `shown`; every other view's editor stops
	/// being hosted.
	pub fn host_text(
		&mut self,
		ui: &mut Ui<Tern>,
		term: &Terminal,
		shown: bool,
	) -> Option<stencil_ui::HostText> {
		let live = term.screen().surfaces().live_id();
		let mut text = None;
		let mut found = false;
		for m in &mut self.mounted {
			let is_live = !found && Some(m.key) == live;
			found |= is_live;
			let t = m.view.host_text(ui, shown && is_live);
			if is_live {
				text = t;
			}
		}
		text
	}

	/// [`Views::live`], to edit through.
	pub fn live_mut(&mut self, term: &Terminal) -> Option<&mut View> {
		let live = term.screen().surfaces().live_id()?;
		self
			.mounted
			.iter_mut()
			.find(|m| m.key == live)
			.map(|m| &mut m.view)
	}

	/// Whether any surface is mounted.
	pub const fn is_empty(&self) -> bool {
		self.mounted.is_empty()
	}

	/// Whether surface `key` has a view.
	pub fn mounts(&self, key: SurfaceId) -> bool {
		self.mounted.iter().any(|m| m.key == key)
	}

	/// The screen surface's view while it shows its crashed page, which
	/// fills the pane.
	pub fn crashed_screen(&self) -> Option<&View> {
		self
			.mounted
			.iter()
			.find(|m| m.cover && m.view.crashed())
			.map(|m| &m.view)
	}

	/// Whether keyboard focus is on one of the views' crashed pages
	/// ([`View::crash_focused`]).
	pub fn crash_focused(&self, ui: &Ui<Tern>) -> bool {
		self.mounted.iter().any(|m| m.view.crash_focused(ui))
	}

	/// Whether one of the views has a popover open ([`View::popover_open`]).
	pub fn popover_open(&self, ui: &Ui<Tern>) -> bool {
		self.mounted.iter().any(|m| m.view.popover_open(ui))
	}

	/// Closes the views' open popovers ([`View::dismiss`]); whether any
	/// closed.
	pub fn dismiss(&mut self, ui: &mut Ui<Tern>) -> bool {
		let mut closed = false;
		for m in &mut self.mounted {
			closed |= m.view.dismiss(ui);
		}
		closed
	}

	/// Whether a web page one of the views shows has the keyboard
	/// ([`View::web_focused`]).
	pub fn web_focused(&self, ui: &Ui<Tern>) -> bool {
		self.mounted.iter().any(|m| m.view.web_focused(ui))
	}

	/// The last events the views sent the program, oldest first.
	pub fn heard(&self) -> impl Iterator<Item = &Value> {
		self.heard.iter()
	}

	/// Keeps `event`, just sent the program, among the last ([`Views::heard`]).
	fn hear(&mut self, event: Value) {
		if self.heard.len() == HEARD {
			self.heard.pop_front();
		}
		self.heard.push_back(event);
	}

	/// Puts `text` in the live view's composer editor `node` in place of its
	/// draft, the caret at byte `cursor`, telling the program
	/// ([`View::redraft`]); false when that editor is gone.
	pub fn redraft(
		&mut self,
		ui: &mut Ui<Tern>,
		term: &mut Terminal,
		node: &str,
		text: &str,
		cursor: usize,
	) -> bool {
		let Some(event) = self
			.live_mut(term)
			.and_then(|view| view.redraft(ui, node, text, cursor))
		else {
			return false;
		};
		term.respond(|s| s.surface_event(&event));
		self.hear(event);
		true
	}

	/// Moves the live view's program's session to directory `dir` (omp's
	/// `/move`, [`View::move_session`]); nothing while it shows no
	/// composer.
	pub fn move_session(&mut self, term: &mut Terminal, dir: &str) {
		let Some(event) = self.live(term).and_then(|view| view.move_session(dir)) else {
			return;
		};
		term.respond(|s| s.surface_event(&event));
		self.hear(event);
	}

	/// Whether a chat tray's cards ([`View::tray_focused`]) or an unfolded
	/// agent's head, where a reveal put the keyboard
	/// ([`View::thread_focused`]), have the keyboard: both keep it from the
	/// pane and pass on the keys they leave alike.
	pub fn tray_focused(&self, ui: &Ui<Tern>) -> bool {
		self
			.mounted
			.iter()
			.any(|m| m.view.tray_focused(ui) || m.view.thread_focused(ui))
	}

	/// Gives the keyboard to a view's shown Work Tape
	/// ([`View::hold_tape`]); whether one shows.
	pub fn hold_tape(&self, ui: &mut Ui<Tern>) -> bool {
		self.mounted.iter().any(|m| m.view.hold_tape(ui))
	}

	/// Whether a view shows a tray's closer look ([`View::look_open`]).
	pub fn look_open(&self) -> bool {
		self.mounted.iter().any(|m| m.view.look_open())
	}

	/// Closes the views' trays' closer looks ([`View::close_look`]), `now`
	/// the Escape's time; whether one was open.
	pub fn close_look(&mut self, now: f64) -> bool {
		let mut closed = false;
		for m in &mut self.mounted {
			closed |= m.view.close_look(now);
		}
		closed
	}

	/// Whether an Escape at `time` follows one a view's tray took
	/// ([`View::echoes_escape`]).
	pub fn echoes_escape(&self, time: f64) -> bool {
		self.mounted.iter().any(|m| m.view.echoes_escape(time))
	}

	/// Takes the keyboard back from the views' focused web page
	/// ([`View::blur_web`]); whether one had it.
	pub fn blur_web(&mut self, ui: &mut Ui<Tern>) -> bool {
		let mut left = false;
		for m in &mut self.mounted {
			left |= m.view.blur_web(ui);
		}
		left
	}

	/// Whether a `doc` one of the views shows is being edited with the
	/// keyboard ([`View::doc_editing`]).
	pub fn doc_editing(&self, ui: &Ui<Tern>) -> bool {
		self.mounted.iter().any(|m| m.view.doc_editing(ui))
	}

	/// Ends editing in the views' `doc`s ([`View::leave_doc`]); whether one
	/// was editing.
	pub fn leave_doc(&mut self, ui: &mut Ui<Tern>) -> bool {
		let mut left = false;
		for m in &mut self.mounted {
			left |= m.view.leave_doc(ui);
		}
		left
	}

	/// Shows surface `key`'s view what became of its run `id`
	/// ([`View::ran`]); false when the surface has no view.
	pub fn ran(&mut self, ui: &mut Ui<Tern>, key: SurfaceId, id: RunId, ran: Ran<'_>) -> bool {
		let Some(m) = self.mounted.iter_mut().find(|m| m.key == key) else {
			return false;
		};
		m.view.ran(ui, id, ran);
		m.remark = true;
		true
	}

	/// Hands surface `key`'s view the file read `id` asked for
	/// ([`View::file_read`]); false when the surface has no view.
	pub fn file_read(
		&mut self,
		key: SurfaceId,
		id: stencil_surface::ReadId,
		text: Result<String, String>,
	) -> bool {
		let Some(m) = self.mounted.iter_mut().find(|m| m.key == key) else {
			return false;
		};
		m.view.file_read(id, text);
		true
	}

	/// Hands surface `key`'s view what stat `id` found
	/// ([`View::file_stat`]); false when the surface has no view.
	pub fn file_stat(
		&mut self,
		key: SurfaceId,
		id: stencil_surface::ReadId,
		kind: stencil_surface::FileKind,
	) -> bool {
		let Some(m) = self.mounted.iter_mut().find(|m| m.key == key) else {
			return false;
		};
		m.view.file_stat(id, kind);
		true
	}

	/// Where run `id`'s output is in surface `key`'s block (top and height,
	/// px; [`View::run_offset`]), for the pane to scroll to.
	pub fn run_offset(
		&self,
		ui: &mut Ui<Tern>,
		term: &Terminal,
		key: SurfaceId,
		id: RunId,
	) -> Option<(f32, f32)> {
		let m = self.mounted.iter().find(|m| m.key == key && !m.cover)?;
		let surface = term.screen().surfaces().get(key)?;
		m.view.run_offset(ui, surface, id)
	}

	/// Shows `hit` in surface `key`'s view as the find's current match
	/// ([`View::set_hit`]), clearing it from every other view; `None` clears
	/// them all.
	pub fn set_hit(&mut self, ui: &mut Ui<Tern>, hit: Option<(SurfaceId, &Hit)>) {
		for m in &mut self.mounted {
			let mine = hit
				.filter(|(key, _)| *key == m.key)
				.map(|(_, hit)| hit.clone());
			m.view.set_hit(ui, mine);
		}
	}

	/// Where the find's current match is in surface `key`'s block (top and
	/// height, px), once its view measured it ([`View::hit_offset`]).
	pub fn hit_offset(&self, key: SurfaceId) -> Option<(f32, f32)> {
		self
			.mounted
			.iter()
			.find(|m| m.key == key && !m.cover)?
			.view
			.hit_offset()
	}

	/// The viewport rectangle of the find's current match in surface `key`,
	/// once its view measured it.
	pub fn hit_rect(&self, ui: &mut Ui<Tern>, key: SurfaceId) -> Option<stencil_ui::gfx::Rect> {
		self
			.mounted
			.iter()
			.find(|m| m.key == key && !m.cover)?
			.view
			.hit_rect(ui)
	}

	/// The viewport rectangle of node `id` of surface `key`, when mounted.
	pub fn rect(
		&self,
		ui: &mut Ui<Tern>,
		key: SurfaceId,
		id: &str,
	) -> Option<stencil_ui::gfx::Rect> {
		self
			.mounted
			.iter()
			.find(|m| m.key == key)?
			.view
			.rect(ui, id)
	}

	/// The id of the native view command block `block` of surface `key`
	/// shows, `None` while it shows its raw output ([`View::block_native`]).
	fn block_native<'s>(
		&self,
		key: SurfaceId,
		surface: &'s stencil_term::Surface,
		block: &str,
	) -> Option<&'s str> {
		self
			.mounted
			.iter()
			.find(|m| m.key == key && !m.cover)?
			.view
			.block_native(surface, block)
	}

	/// The rendered markdown block under viewport point `at` in any of the
	/// pane's surfaces ([`View::markdown_at`]).
	pub fn markdown_at(&self, ui: &Ui<Tern>, at: Vec2) -> Option<stencil_surface::MarkdownAt> {
		self.mounted.iter().find_map(|m| m.view.markdown_at(ui, at))
	}

	/// Answers node `node`'s menu of surface `key` (for its row `item`):
	/// action `act` chosen.
	fn menu_chosen(&mut self, key: SurfaceId, node: &str, item: Option<&str>, act: &str) {
		if let Some(m) = self.mounted.iter_mut().find(|m| m.key == key) {
			m.view.menu_chosen(node, item, act);
		}
	}
}

/// Draws of the grid one [`fit`] makes at most: a draw scrolls the views,
/// whose fits may settle their blocks to heights the next draw lays out.
const DRAW_ROUNDS: usize = 3;

/// The inputs to a single pane draw within a window tick. A real frame
/// boundary always expires it: even a frozen document clock can have
/// pending view-local work on a tick that didn't render the stage.
#[derive(Clone, Copy, PartialEq)]
struct SyncStamp {
	tick:   u64,
	inputs: u64,
}

impl SyncStamp {
	fn of(ui: &Ui<Tern>, grid: &Grid, term: &Terminal, pane: &PaneCx<'_>, cx: &Cx) -> Option<Self> {
		let (tick, window) = cx.stage_tick?;
		let screen = term.screen();
		let surfaces = screen.surfaces();
		if surfaces.is_empty() {
			return None;
		}
		let mut hash = stencil_hash::hasher();
		let PaneCx { id, dir, focused, caption, place, run_code, profile, pull, attach, .. } = pane;
		(
			id,
			dir,
			focused,
			caption,
			place.map(|p| (&p.label, &p.path, std::mem::discriminant(&p.icon))),
			run_code,
			profile,
			pull.map(|p| (p.number, &p.url, &p.title)),
			attach,
		)
			.hash(&mut hash);
		let (cell, advance) = cell(grid, screen);
		(
			window,
			ui.now.to_bits(),
			cell.w.to_bits(),
			cell.h.to_bits(),
			advance.to_bits(),
			grid.composition(ui).map(|p| (&p.text, p.cursor)),
			screen.version(),
			surfaces.blob_version(),
		)
			.hash(&mut hash);
		// Parsed output and replacement screens take a new screen version;
		// include the document stamps for view-side changes as well.
		for s in surfaces.iter() {
			(s.key(), s.doc().version()).hash(&mut hash);
		}
		Some(Self { tick, inputs: hash.finish() })
	}
}

/// The writes of pane `pane`'s frame: syncs its surfaces' views and draws
/// its grid, both from the layout as last flushed; [`fit`] follows once
/// the frame is laid out.
pub fn sync(
	ui: &mut Ui<Tern>,
	grid: &mut Grid,
	views: &mut Views,
	term: &mut Terminal,
	pane: &PaneCx<'_>,
	cx: &Cx,
) {
	let _span = tracing::trace_span!("pane_draw", id = pane.id).entered();
	let stamp = SyncStamp::of(ui, grid, term, pane, cx);
	views.sync(ui, grid, term, cx, pane);
	views.staged = stamp;
	grid.draw(ui, term);
}

/// The fits of pane `pane`'s frame once it is laid out
/// ([`stencil_window::Doc::fit`]): [`plan`], the terminal taking the
/// planned size, then [`finish`]; true when the terminal took a new size.
#[expect(clippy::too_many_arguments, reason = "a pane's parts, borrowed apart")]
pub fn fit(
	ui: &mut Ui<Tern>,
	grid: &mut Grid,
	views: &mut Views,
	term: &mut Terminal,
	pane: &PaneCx<'_>,
	cx: &Cx,
	live: bool,
	asks: &mut Vec<Ask>,
) -> bool {
	let planned = plan(ui, grid, views, term, cx, live);
	if let Some(resize) = planned.fit.resize {
		resize.apply(term);
	}
	finish(ui, grid, views, term, pane, cx, planned, asks).resized
}

/// A pane's grid fitted to its element ([`plan`]), its terminal still at
/// the size it had.
#[derive(Clone, Copy, Debug)]
pub struct Planned {
	/// The terminal's columns and rows before the fit.
	size:    (u16, u16),
	/// The size the terminal takes before [`finish`], and whether the grid
	/// draws again.
	pub fit: Fit,
}

/// [`fit`]'s first half: reserves the views' edge and fits the grid.
///
/// The grid fits its element (`live`: its program still runs; an exited
/// one's transcript keeps its size). The host gives the terminal the planned
/// size ([`stencil_termview::Resize::apply`]), which [`finish`] expects done.
pub fn plan(
	ui: &mut Ui<Tern>,
	grid: &mut Grid,
	views: &Views,
	term: &Terminal,
	cx: &Cx,
	live: bool,
) -> Planned {
	let _span = tracing::trace_span!("pane_plan").entered();
	views.reserve(ui, grid, term, cx);
	let size = (term.screen().cols(), term.screen().rows());
	let fit = if live {
		grid.fit(ui, term)
	} else {
		Fit::default()
	};
	Planned { size, fit }
}

/// The inputs to one pane's last settled fit.
#[derive(Clone, Copy, PartialEq)]
struct FitKey {
	generation: u64,
	placement:  stencil_ui::layout::PlacementEpoch,
	session:    u64,
	screen:     u64,
	offset:     usize,
	surfaces:   u64,
	context:    u64,
}

impl FitKey {
	/// Captures a settled pane's inputs. Only mounted surfaces can need a
	/// fit or dispatch output; do not scan retired blocks in its scrollback.
	fn settled(
		ui: &Ui<Tern>,
		views: &Views,
		term: &Terminal,
		session: u64,
		context: impl FnOnce() -> u64,
	) -> Option<Self> {
		if ui.needs_flush() || !views.parted.is_empty() {
			return None;
		}
		let screen = term.screen();
		let surfaces = screen.surfaces();
		let mut hash = stencil_hash::hasher();
		(
			surfaces.len(),
			surfaces.blob_version(),
			screen.alt_screen(),
			screen.paste_events(),
			screen.cols(),
			screen.rows(),
		)
			.hash(&mut hash);
		let cell = screen.cell_size();
		(cell.width, cell.height).hash(&mut hash);
		for m in &views.mounted {
			let s = surfaces.get(m.key)?;
			if !m.held.is_empty()
				|| !m.view.fit_settled(ui, s)
				// A compositor slot can move an IME caret without a DOM change.
				|| (s.is_open()
					&& m.view.caret(ui).is_some_and(|caret| ui.placement_animating(caret)))
			{
				return None;
			}
			(m.key, m.cover, s.doc().version(), s.seq(), s.is_open()).hash(&mut hash);
		}
		Some(Self {
			generation: ui.generation(),
			placement: ui.placement_epoch(),
			session,
			screen: screen.version(),
			offset: screen.display_offset(),
			surfaces: hash.finish(),
			context: context(),
		})
	}
}

impl Cx {
	/// Window inputs to the pane's fit other than its clock.
	pub(super) fn fit_context(&self) -> u64 {
		let mut hash = stencil_hash::hasher();
		[
			self.dark,
			self.sized_headings,
			self.theme_markdown,
			self.split_diffs,
			self.fold_work,
			self.expand_thoughts,
			self.wrap_code,
			self.markdown_composer,
			self.fold_unfocused,
			self.settings_window,
			self.visible,
			self.native_editing,
			self.plain_links,
			self.native_output,
			self.window_focused,
			self.phone,
			self.compact,
			self.touch_client,
		]
		.hash(&mut hash);
		(
			self.tab_width,
			self.thought_lines,
			self.chat,
			self.chat_width,
			self.intro,
			self.font.to_bits(),
			self.ui_font.to_bits(),
			self.aside.to_bits(),
			self.images.revision(),
		)
			.hash(&mut hash);
		hash.finish()
	}
}

impl Views {
	/// Height needed by the controls open over this pane.
	pub(super) fn float_height(&self, ui: &Ui<Tern>) -> Option<f32> {
		self
			.mounted
			.iter()
			.filter_map(|m| m.view.float_height(ui))
			.reduce(f32::max)
	}

	/// Reuses a settled fit only while both its frame inputs and local view
	/// work are unchanged. The latter may be queued without a DOM write.
	pub(super) fn reuse_fit(
		&mut self,
		ui: &mut Ui<Tern>,
		term: &Terminal,
		session: u64,
		live: bool,
		context: impl FnOnce() -> u64,
	) -> bool {
		let Some(key) = self.fit_key.take() else {
			return false;
		};
		// A deferred prompt resize still has to reach the program at its
		// deadline.
		if (live && term.size_untold())
			|| key.generation != ui.generation()
			|| key.session != session
			|| Some(key) != FitKey::settled(ui, self, term, session, context)
		{
			return false;
		}
		let surfaces = term.screen().surfaces();
		for m in &self.mounted {
			m.view.prune_fit_images(ui, surfaces);
		}
		self.fit_key = Some(key);
		true
	}

	/// Retires a pane's proof when it leaves the visible stage.
	pub(super) const fn clear_fit(&mut self) {
		self.fit_key = None;
	}

	/// Records the proof from a completed visible fit.
	pub(super) fn record_fit(&mut self, ui: &Ui<Tern>, term: &Terminal, session: u64, context: u64) {
		self.fit_key = FitKey::settled(ui, self, term, session, || context);
	}
}

/// Whether a pane took a new size and whether its fit reached a fixed point.
pub(super) struct Finished {
	/// The terminal took a different row or column count.
	pub(super) resized: bool,
	/// The grid converged and output dispatch left its layout unchanged.
	pub(super) settled: bool,
}

/// [`fit`]'s second half, once the terminal took the size [`plan`] found.
///
/// Draws the grid again when its fit or its blocks' heights moved, fits
/// the views to the part of their blocks it then shows (drawing again
/// while their fits move what it lays out: materialize, lay out and
/// measure, place the view on its held anchor), while the engine holds the
/// keyed reading position. A pass that runs out of rounds asks for the
/// next frame and keeps that position. It then puts the IME field at a
/// surface caret and acknowledges what the pane shows; asks for the window
/// go to `asks`.
#[expect(clippy::too_many_arguments, reason = "a pane's parts, borrowed apart")]
pub(super) fn finish(
	ui: &mut Ui<Tern>,
	grid: &mut Grid,
	views: &mut Views,
	term: &mut Terminal,
	pane: &PaneCx<'_>,
	cx: &Cx,
	planned: Planned,
	asks: &mut Vec<Ask>,
) -> Finished {
	let _span = tracing::trace_span!("pane_fit", id = pane.id).entered();
	let resized = planned.size != (term.screen().cols(), term.screen().rows());
	// The blocks as the frame laid them out place the views' viewports
	// before the views fit to them. `laid_out` flushes first, so every draw
	// here reads the layout the fits left, with the line held in a block
	// where that layout moved it.
	if !grid.laid_out(ui) || planned.fit.draw {
		grid.draw(ui, term);
	}
	let mut draw = views.fit(ui, grid, term, cx, pane, false);
	let mut rounds = 0;
	let settled = loop {
		if grid.laid_out(ui) && !draw {
			break true;
		}
		// Still settling after the rounds (a long transcript's windows
		// measuring what they mounted): the next frame goes on from here
		// rather than leaving the view drawn on heights already gone, and
		// the reading position stays the one held.
		if rounds == DRAW_ROUNDS {
			let now = ui.now;
			ui.wake_at(now);
			break false;
		}
		rounds += 1;
		grid.draw(ui, term);
		draw = views.fit(ui, grid, term, cx, pane, true);
	};
	let generation = ui.generation();
	views.place_caret(ui, grid, term);
	views.after_draw(ui, grid, term, pane, cx, asks);
	let settled = settled && generation == ui.generation() && !ui.needs_flush();
	Finished { resized, settled }
}

/// Where the content pane `views` show across `band` starts.
///
/// `band` is viewport px, top and bottom; the result is the left edge
/// (viewport px) of the leftmost of their `main` regions' content there
/// ([`View::left`]), `None` while they show none there.
pub fn left(ui: &mut Ui<Tern>, views: &Views, band: [f32; 2]) -> Option<f32> {
	views
		.mounted
		.iter()
		.filter_map(|m| m.view.left(ui, band))
		.reduce(f32::min)
}

/// Where the content pane `views` show ends (viewport px): the lowest end
/// of their `main` regions' content ([`View::bottom`]), `None` while they
/// show none.
pub fn bottom(ui: &mut Ui<Tern>, views: &Views) -> Option<f32> {
	views
		.mounted
		.iter()
		.filter_map(|m| m.view.bottom(ui))
		.reduce(f32::max)
}

/// Refreshes a hidden primary at its real, temporarily laid-out geometry.
///
/// Unlike `fit`, this never resizes the terminal, moves its input field,
/// consumes view outputs or sends visibility/viewport events: the pane is shown
/// again on the content it was held on.
pub fn refresh_hidden(
	ui: &mut Ui<Tern>,
	grid: &mut Grid,
	views: &mut Views,
	term: &mut Terminal,
	pane: &PaneCx<'_>,
	cx: &Cx,
) -> bool {
	views.staged = None;
	for m in &mut views.mounted {
		m.held.extend(m.view.take());
	}
	views.sync(ui, grid, term, cx, pane);
	ui.flush();
	grid.draw(ui, term);
	let mut changed = views.fit(ui, grid, term, cx, pane, false);
	for _ in 0..DRAW_ROUNDS {
		if grid.laid_out(ui) && !changed {
			break;
		}
		grid.draw(ui, term);
		changed = views.fit(ui, grid, term, cx, pane, false);
	}
	let ready = settled_hidden(ui, grid, views) && !changed;
	for m in &mut views.mounted {
		// This pass isn't the program's visible viewport or an input event,
		// but the media viewers its slots need (or let go of) are real.
		let media = m
			.view
			.take()
			.into_iter()
			.filter(|out| matches!(out, Output::Media { .. } | Output::Unmedia { .. }));
		m.held.extend(media);
	}
	ready
}

/// Whether a hidden primary shows all it would where [`refresh_hidden`]
/// left it.
///
/// Its grid is laid out from its blocks' heights as they are, and no
/// view's window wants what it has not mounted. Views that never painted
/// learn what their windows show only from a painted frame, so the answer
/// before one is not final: a capture asks again once its frame was painted
/// (`park::face`).
pub fn settled_hidden(ui: &mut Ui<Tern>, grid: &Grid, views: &Views) -> bool {
	grid.laid_out(ui)
		&& views
			.mounted
			.iter()
			.all(|m| m.under || !m.view.window_pending(ui))
}

/// Syncs and fits the darkroom copies only, returning actual window
/// readiness. A first-painted Markdown window continues on a later frame;
/// it is never frozen after an arbitrary number of fit rounds.
pub fn sync_copies(
	ui: &mut Ui<Tern>,
	grid: &mut Grid,
	views: &mut Views,
	term: &Terminal,
	pane: &PaneCx<'_>,
	cx: &Cx,
) -> bool {
	let surfaces = term.screen().surfaces();
	let cell = cell(grid, term.screen());
	let mut ready = true;
	for m in &mut views.mounted {
		let Some(surface) = surfaces.get(m.key).filter(|_| !m.under) else {
			continue;
		};
		let env = env(surfaces, cx, pane, cell, ui.now);
		for (_, copy) in &mut m.copies {
			copy.sync(ui, surface, &env);
			ui.flush();
			let changed = copy.fit(ui, surface, &env);
			ready &= !changed && !copy.window_pending(ui) && !copy.pending_images();
		}
	}
	ready
}

/// Whether the focused pane's mounted diffs have received their syntax spans.
#[cfg(native)]
pub(super) fn highlighted(app: &Tern) -> bool {
	app.session
		.focus_id()
		.and_then(|id| app.stage.surfaces(id))
		.is_none_or(|views| {
			views
				.mounted
				.iter()
				.all(|m| !m.view.pending_diff_highlights())
		})
}

/// Advances the pane's views, syncing them first unless this window tick
/// already drew them with the same inputs. Motion and deadlines always run.
pub fn tick(
	ui: &mut Ui<Tern>,
	grid: &mut Grid,
	views: &mut Views,
	term: &mut Terminal,
	pane: &PaneCx<'_>,
	cx: &Cx,
) -> bool {
	let _span = tracing::trace_span!("pane_surface_tick", id = pane.id).entered();
	let drawn = views.staged.take().is_some_and(|stamp| {
		cx.stage_tick.is_some_and(|(tick, _)| tick == stamp.tick)
			&& Some(stamp) == SyncStamp::of(ui, grid, term, pane, cx)
			&& views.mounted.iter().all(|m| !m.view.sync_pending())
	});
	if !drawn {
		views.sync(ui, grid, term, cx, pane);
	} else if let Some(((tail, _, structure), _)) = views.docked
		&& structure != ui.structure_generation()
	{
		views.sync_dock(ui, grid, term.screen().surfaces(), Some(tail));
	}
	views.tick(ui)
}

/// The pane went out of sight (another tab): its live surface's program
/// hears it once (`visible:false`); the next draw reports it shown.
pub fn hide(views: &mut Views, term: &mut Terminal) {
	views.staged = None;
	let Some((cols, cell, true)) = views.told else {
		return;
	};
	views.told = Some((cols, cell, false));
	views.stepping = false;
	views.clear_fit();
	// Its daemon tells it, once no other window shows it either.
	if term.sight() == stencil_term::Sight::FarEnd {
		return;
	}
	let Some(sf) = term.screen().surfaces().live().map(|s| s.id().to_owned()) else {
		return;
	};
	term.respond(|s| s.surface_event(&json!({"ev": "visible", "sf": sf, "visible": false})));
}

/// The phone's levels above where pane `pane`'s live surface is
/// ([`super::phone_nav`]): above a subagent omp shows, the main session
/// and its ancestors ([`View::crumbs`]); none elsewhere.
pub fn phone_crumbs(app: &Tern, pane: u64) -> Vec<super::phone_nav::Crumb> {
	let surface = app
		.session
		.pane(pane)
		.and_then(|p| p.term.as_ref())
		.and_then(|t| t.screen().surfaces().live());
	let mut crumbs: Vec<_> = surface
		.map_or_default(View::crumbs)
		.into_iter()
		.map(|label| super::phone_nav::Crumb { label })
		.collect();
	// A full-screen page, a hold menu or omp's rewind page sits over the chat.
	let page = app.stage.surfaces(pane).is_some_and(Views::page_open);
	if page || surface.is_some_and(|s| s.role() == Some("omp.rewind")) {
		crumbs.push(super::phone_nav::Crumb { label: tr!("stage.surface.chat").into_owned() });
	}
	crumbs
}

/// Goes up `levels` of pane `pane`'s [`phone_crumbs`] ([`View::pop`]):
/// omp shows that agent once it answers.
pub fn phone_pop(app: &mut Tern, pane: u64, levels: usize) {
	// The chat's own pages come off first: the code page or hold menu, then
	// omp's rewind page (Escape cancels it, as the bar's Cancel does).
	if let Some((_, views)) = app.stage.surfaces_mut(pane)
		&& views.close_page(&mut app.ui)
	{
		app.render();
		return;
	}
	let Tern { session, stage, .. } = app;
	let Some(term) = session.pane(pane).and_then(|p| p.term.as_ref()) else {
		return;
	};
	let Some(surface) = term.screen().surfaces().live() else {
		return;
	};
	let rewinding = surface.role() == Some("omp.rewind");
	let Some(view) = stage.surfaces_mut(pane).and_then(|(_, v)| v.live_mut(term)) else {
		return;
	};
	if rewinding {
		if let Some(term) = app.session.pane_mut(pane).and_then(|p| p.term.as_mut()) {
			let _ = term.press(stencil_term::Key::Escape, stencil_term::Mods::EMPTY);
		}
		app.render();
		return;
	}
	if view.pop(surface, levels) {
		app.render();
	}
}

/// Whether the focused pane shows a surface popover or a tray's closer
/// look, which Escape closes ([`escape`]) rather than reaching the program.
pub fn popover_open(app: &Tern) -> bool {
	app.session
		.focus_id()
		.and_then(|id| app.stage.surfaces(id))
		.is_some_and(|views| views.popover_open(&app.ui) || views.look_open())
}

/// How soon after a ← a second one makes ←← (ms), as omp's own ←← does.
const LEFT_TAP_MS: f64 = 500.0;

/// The ← taps ←← is made of ([`tray_keys`]), one detector for the main
/// session and an agent's view.
///
/// When the ← that may start a pair went down
/// (event time, ms), and whether ← is held (a down then is an auto-repeat).
/// Any two ← in a row that are not auto-repeats, under [`LEFT_TAP_MS`]
/// apart, make ←←; there is no floor and no lockout, so a missed try works
/// again at once.
#[derive(Clone, Copy, Debug, Default)]
pub struct LeftTaps {
	at:   Option<f64>,
	held: bool,
}

impl LeftTaps {
	/// A ← went down at `time`: whether it makes ←← with the one before.
	/// An auto-repeat never does, and the pair starts over.
	pub fn down(&mut self, time: f64) -> bool {
		if self.held {
			self.at = None;
			return false;
		}
		self.held = true;
		match self.at.take() {
			Some(at) if time - at < LEFT_TAP_MS => true,
			_ => {
				self.at = Some(time);
				false
			},
		}
	}

	/// ← came up.
	pub const fn up(&mut self) {
		self.held = false;
	}

	/// Another key went down: the next ← starts a pair.
	pub const fn other(&mut self) {
		self.at = None;
	}
}

/// Whether the focused pane's live view would take ←← into its tray
/// ([`View::enters_tray`]).
fn enters_tray(app: &Tern) -> bool {
	let Some(id) = app.session.focus_id() else {
		return false;
	};
	let Some(term) = app.session.pane(id).and_then(|p| p.term.as_ref()) else {
		return false;
	};
	let Some(surface) = term.screen().surfaces().live() else {
		return false;
	};
	app.stage
		.surfaces(id)
		.and_then(|views| views.live(term))
		.is_some_and(|view| view.enters_tray(&app.ui, surface))
}

/// Whether the focused pane's chat has a glance, its tray, to move the
/// keyboard into ([`stencil_surface::tray::enterable`]): the glance key's
/// test ([`Command::FocusGlance`](super::commands::Command::FocusGlance)).
pub fn has_glance(app: &Tern) -> bool {
	let Some(id) = app.session.focus_id() else {
		return false;
	};
	let Some(term) = app.session.pane(id).and_then(|p| p.term.as_ref()) else {
		return false;
	};
	app.stage
		.surfaces(id)
		.and_then(|views| views.live(term))
		.is_some_and(|view| view.has_glance(&app.ui))
}

/// The glance key (⌘.): the keyboard goes into the focused chat's tray, its
/// cards coming in as ←← brings them; whether it did.
pub fn focus_glance(app: &mut Tern) -> bool {
	enter_tray(app)
}

/// ←← brings the keyboard into the focused pane's tray
/// ([`View::enter_tray`]); whether it did.
fn enter_tray(app: &mut Tern) -> bool {
	let Some(id) = app.session.focus_id() else {
		return false;
	};
	let Tern { session, stage, ui, .. } = app;
	let Some(term) = session.pane(id).and_then(|p| p.term.as_ref()) else {
		return false;
	};
	let entered = stage
		.surfaces_mut(id)
		.and_then(|(_, views)| views.live_mut(term))
		.is_some_and(|view| view.enter_tray(ui));
	if entered {
		app.render();
	}
	entered
}

/// The document's capture-phase key listener for omp's chats, ahead of the
/// composer's own keys:
///
/// - ←← ([`LeftTaps`]) with the composer's draft empty brings the keyboard into
///   the pane's tray when it has cards, in the main session and in an agent's
///   view alike: the first ← goes on to omp, the second is Tern's. Without a
///   tray to enter, in an agent's view, it goes back to the main session
///   ([`leave_agent`]), omp getting neither ←.
/// - A plain Escape right after one a tray took ([`View::echoes_escape`]) is
///   dropped when it would reach the program, which it would interrupt.
pub fn tray_keys(app: &mut Tern, ev: &mut stencil_ui::Event) {
	let Some(press) = ev.key_press() else {
		return;
	};
	let down = ev.kind == EventKind::KeyDown;
	let plain = press.mods == Modifiers::default();
	if press.key == Key::Escape && plain && down && echoed(app, ev.time) {
		ev.prevent();
		ev.stop();
		return;
	}
	if press.key != Key::Left || !plain {
		if down {
			app.input.left_taps.other();
		}
		return;
	}
	if !down {
		app.input.left_taps.up();
		return;
	}
	// In the tray ← is the tray's own: it moves the selection, and two of
	// them are no ←←.
	if tray_focused(app) {
		app.input.left_taps.other();
		return;
	}
	let pair = app.input.left_taps.down(ev.time);
	if enters_tray(app) {
		if pair && enter_tray(app) {
			ev.prevent();
			ev.stop();
		}
		return;
	}
	let escape = KeyPress::new(Key::Escape, Modifiers::default());
	if !leaves_agent(app, &escape) {
		return;
	}
	ev.prevent();
	ev.stop();
	if pair {
		leave_agent(app, &escape);
	}
}

/// Whether the keyboard is in the focused pane's tray.
fn tray_focused(app: &Tern) -> bool {
	app.session
		.focus_id()
		.and_then(|id| app.stage.surfaces(id))
		.is_some_and(|views| views.tray_focused(&app.ui))
}

/// Whether a plain Escape at `time` in the focused pane echoes one its tray
/// took and would now reach the program: the keyboard is neither in the
/// tray nor on a closer look, which take it themselves.
fn echoed(app: &Tern, time: f64) -> bool {
	app.session
		.focus_id()
		.and_then(|id| app.stage.surfaces(id))
		.is_some_and(|views| {
			views.echoes_escape(time) && !views.tray_focused(&app.ui) && !views.look_open()
		})
}

/// Whether `press` is one [`leave_agent`] takes from the focused pane's
/// program: a plain Escape while omp there shows a subagent with nothing
/// typed and nothing open over its composer ([`View::leaves_agent`]).
pub fn leaves_agent(app: &Tern, press: &KeyPress) -> bool {
	if press.mods != Modifiers::default() || press.key != Key::Escape {
		return false;
	}
	let Some(id) = app.session.focus_id() else {
		return false;
	};
	let Some(term) = app.session.pane(id).and_then(|p| p.term.as_ref()) else {
		return false;
	};
	let Some(surface) = term.screen().surfaces().live() else {
		return false;
	};
	app.stage
		.surfaces(id)
		.and_then(|views| views.live(term))
		.is_some_and(|view| view.leaves_agent(&app.ui, surface))
}

/// Whether `press` is one [`skip_held`] takes from the focused pane's
/// program: a plain ↑ or ↓ on omp's rewind page while its pick is among the
/// steps a work fold holds in one line ([`View::skips_held`]).
pub fn skips_held(app: &Tern, press: &KeyPress) -> bool {
	let Some(up) = held_step(press) else {
		return false;
	};
	let Some(id) = app.session.focus_id() else {
		return false;
	};
	let Some(term) = app.session.pane(id).and_then(|p| p.term.as_ref()) else {
		return false;
	};
	let Some(surface) = term.screen().surfaces().live() else {
		return false;
	};
	app.stage
		.surfaces(id)
		.and_then(|views| views.live(term))
		.is_some_and(|view| view.skips_held(surface, up))
}

/// Takes `press` when [`skips_held`] says so: the rewind page's pick moves
/// past the held steps' line in one press ([`View::skip_held`]), where omp
/// would step it through each of them. Whether it took `press`.
pub fn skip_held(app: &mut Tern, press: &KeyPress) -> bool {
	let Some(up) = held_step(press) else {
		return false;
	};
	let Some(id) = app.session.focus_id() else {
		return false;
	};
	let Tern { session, stage, .. } = app;
	let Some(term) = session.pane(id).and_then(|p| p.term.as_ref()) else {
		return false;
	};
	let Some(surface) = term.screen().surfaces().live() else {
		return false;
	};
	let skipped = stage
		.surfaces_mut(id)
		.and_then(|(_, views)| views.live_mut(term))
		.is_some_and(|view| view.skip_held(surface, up));
	if skipped {
		app.render();
	}
	skipped
}

/// Whether `press` is a plain ↑ (`Some(true)`) or ↓, the keys
/// [`skip_held`] reads.
fn held_step(press: &KeyPress) -> Option<bool> {
	if press.mods != Modifiers::default() {
		return None;
	}
	match press.key {
		Key::Up => Some(true),
		Key::Down => Some(false),
		_ => None,
	}
}

/// Takes `press` when [`leaves_agent`] says so: omp goes back to its main
/// session through its viewing row's way back ([`View::pop`]), as
/// `esc main` does, the program getting no key. Whether it took `press`.
pub fn leave_agent(app: &mut Tern, press: &KeyPress) -> bool {
	if !leaves_agent(app, press) {
		return false;
	}
	let Some(id) = app.session.focus_id() else {
		return false;
	};
	let Tern { session, stage, .. } = app;
	let Some(term) = session.pane(id).and_then(|p| p.term.as_ref()) else {
		return false;
	};
	let Some(surface) = term.screen().surfaces().live() else {
		return false;
	};
	let popped = stage
		.surfaces_mut(id)
		.and_then(|(_, views)| views.live_mut(term))
		.is_some_and(|view| view.pop(surface, usize::MAX));
	if popped {
		app.render();
	}
	popped
}

#[cfg(test)]
mod left_taps;

/// Escape closes the focused pane's open surface popovers; whether any was
/// open.
pub fn escape(app: &mut Tern) -> bool {
	let Some(id) = app.session.focus_id() else {
		return false;
	};
	let Tern { ui, stage, .. } = app;
	let now = ui.now;
	let closed = stage.surfaces_mut(id).is_some_and(|(_, views)| {
		// A tray's closer look closes from anywhere, never interrupting the
		// program as its own Escape would.
		let look = views.close_look(now);
		views.dismiss(ui) || look
	});
	if closed {
		app.render();
	}
	closed
}

/// A key pressed while the focused pane's chat tray has the keyboard
/// ([`Views::tray_focused`]).
///
/// The tray took its own keys before this; the
/// rest go on as from its composer, which gets the keyboard back first so
/// native editing and its keybinds read it there
/// ([`stencil_termview::keydown`], [`super::keys::edits_grid`]). Whether
/// the key went to the program (or its text input), so the window's
/// shortcuts stand down; chords the window keeps stay with them, the tray
/// keeping the keyboard.
pub fn tray_key(app: &mut Tern, ev: &mut stencil_ui::Event) -> bool {
	let Some(id) = app.session.focus_id() else {
		return false;
	};
	if !app
		.stage
		.surfaces(id)
		.is_some_and(|views| views.tray_focused(&app.ui))
	{
		return false;
	}
	let (Some(press), Some(tray)) = (ev.key_press(), app.ui.focused()) else {
		return false;
	};
	app.ui.blur();
	super::stage::focus_grid(app);
	stencil_termview::keydown(app, id, ev);
	if ev.is_stopped() || ev.is_prevented() {
		return ev.is_stopped();
	}
	if !super::keys::edits_grid(app, &press) {
		app.ui.focus(tray);
	}
	false
}

/// Whether a web page in the focused pane's chat has the keyboard (a click
/// into a page omp showed).
///
/// The keys that reach the window are the page's,
/// not the program's, until Escape hands the keyboard back
/// ([`leave_web`]).
pub fn web_focused(app: &Tern) -> bool {
	app.session
		.focus_id()
		.and_then(|id| app.stage.surfaces(id))
		.is_some_and(|views| views.web_focused(&app.ui))
}

/// Escape hands the keyboard back from the focused pane's web page to its
/// chat, the page passive again; whether a page had it.
pub fn leave_web(app: &mut Tern) -> bool {
	let Some(id) = app.session.focus_id() else {
		return false;
	};
	let Tern { ui, stage, .. } = app;
	let left = stage
		.surfaces_mut(id)
		.is_some_and(|(_, views)| views.blur_web(ui));
	if left {
		app.render();
	}
	left
}

/// Whether a `doc` in the focused pane's surfaces is being edited (a
/// double click into an omp plan).
///
/// The keys that reach the window are its
/// own, not the program's, until Escape ([`leave_doc`]) or a press outside
/// ends the editing.
pub fn doc_editing(app: &Tern) -> bool {
	app.session
		.focus_id()
		.and_then(|id| app.stage.surfaces(id))
		.is_some_and(|views| views.doc_editing(&app.ui))
}

/// Escape ends editing in the focused pane's `doc`, focus going back to the
/// pane; whether one was editing.
pub fn leave_doc(app: &mut Tern) -> bool {
	let Some(id) = app.session.focus_id() else {
		return false;
	};
	let Tern { ui, stage, .. } = app;
	let left = stage
		.surfaces_mut(id)
		.is_some_and(|(_, views)| views.leave_doc(ui));
	if left {
		app.render();
	}
	left
}

/// Does what the views asked of the window.
pub fn answer(app: &mut Tern, asks: Vec<Ask>) {
	for ask in asks {
		match ask {
			Ask::Copy(text) => {
				app.ui.copy(text);
				super::touch::haptic(app, super::touch::Haptic::Success);
			},
			Ask::Canvas { pane, event } => crate::plugins::canvas_event(app, pane, event),
			Ask::Open { pane, target, mods } => app.open_url(pane, &target, mods),
			Ask::OpenRow { pane, target } => {
				app.ui.clear_selection();
				app.open_url(pane, &target, Modifiers::default());
			},
			Ask::ReviewChanges { pane } => {
				if app.session.focus_id() != Some(pane) {
					app.session.focus(pane);
				}
				super::git::review::toggle(app);
			},
			Ask::MoveSession { pane } => {
				if app.session.focus_id() != Some(pane) {
					app.session.focus(pane);
				}
				super::picker::open_browse(app, super::picker::Browse::MoveSession);
			},
			Ask::Paged => app.render(),
			Ask::Compose { pane } => {
				if app.session.focus_id() != Some(pane) {
					app.session.focus(pane);
				}
				super::softkeys::resume(app, true);
				super::stage::focus_grid(app);
				app.render();
			},
			Ask::ReadFile { pane, key, id, path, limit } => {
				super::surface_read::ask(app, pane, key, id, &path, limit);
			},
			Ask::StatFile { pane, key, id, path } => {
				super::surface_read::stat(app, pane, key, id, &path);
			},
			Ask::ShowInFiles { pane, path } => {
				let path = path.strip_prefix("file://").unwrap_or(&path);
				super::files::phone::open_at(
					app,
					crate::session::hosts::host_of(pane),
					std::path::Path::new(path),
				);
			},
			Ask::Zoom { shots, at } => lightbox::open(app, shots, at),
			Ask::Annotate { target, bytes, name } => {
				super::annotate::open(app, target, &bytes, &name);
			},
			Ask::Diagram(source) => lightbox::open_diagram(app, &source),
			Ask::Figure { svg, source } => lightbox::open_figure(app, svg, source),
			Ask::Model { lang, source } => lightbox::open_model(app, &lang, source),
			Ask::Block { pane, key, event } => {
				app.session.block_event(pane, key.get(), event.to_string());
			},
			Ask::Run { pane, key, id, shell, code, cwd } => {
				runs::start(app, pane, key, id, shell, code, cwd.as_deref());
			},
			Ask::Stop { pane, key, id } => runs::stop(app, pane, key, id),
			Ask::Forget { pane, key, id } => runs::forget(app, pane, key, id),
			Ask::Media { pane, key, node, el, path, rev, link } => {
				surface_media::mount(app, pane, key, node, el, path, rev, link);
			},
			Ask::Unmedia { pane, key, node } => surface_media::unmount(app, pane, key, node),
			Ask::Gone { pane, key } => surface_media::forget(app, pane, key),
			Ask::Crashed { pane } => {
				if app.session.focus_id() == Some(pane) {
					super::stage::focus_grid(app);
				}
			},
			Ask::Menu { pane, key, node, item, x, y, items, from } => {
				let detail = if super::phone::on(app) {
					Detail::Line
				} else {
					Detail::Tooltip
				};
				let items = kit_menu(pane, key, &node, item.as_deref(), items, detail);
				match from {
					Some(from) => menus::rise(app, from, x, y, items),
					None => menus::open_at(app, x, y, items),
				};
			},
			Ask::FieldMenu { pane, x, y } => menus::field_menu(app, pane, x, y),
			Ask::Attach { pane, anchor } => super::attach::menu(app, pane, anchor),
			Ask::EditDraft { pane } => {
				super::draft::open(app, pane);
			},
			Ask::Haptic(h) => super::touch::haptic(app, haptic(h)),
		}
	}
}

/// The phone's feel for a view's [`stencil_surface::Haptic`].
const fn haptic(h: stencil_surface::Haptic) -> super::touch::Haptic {
	use stencil_surface::Haptic as S;

	use super::touch::Haptic as T;
	match h {
		S::Selection => T::Selection,
		S::Light => T::Light,
		S::Medium => T::Medium,
		S::Rigid => T::Rigid,
		S::Success => T::Success,
		S::Warning => T::Warning,
		S::Error => T::Error,
	}
}

/// Where a surface menu row shows its detail line
/// ([`stencil_surface::view::MenuItem::detail`]).
#[derive(Clone, Copy)]
enum Detail {
	/// As its tooltip, which a resting pointer shows.
	Tooltip,
	/// As a second line under its label: on the phone, where nothing hovers.
	Line,
}

/// Kit menu items for a surface node's context-menu `items`: icons, keycaps,
/// checks, radios, disabled and danger rows, separators, titles and
/// submenus; a detail line shows as `detail` says. Choosing one answers
/// [`stencil_surface::View::menu_chosen`] for node `node` (row `item`).
fn kit_menu(
	pane: u64,
	key: SurfaceId,
	node: &str,
	item: Option<&str>,
	items: Vec<stencil_surface::view::MenuItem>,
	detail: Detail,
) -> Vec<stencil_kit::MenuItem<Tern>> {
	use stencil_surface::view::MenuRow;
	items
		.into_iter()
		.map(|entry| match entry.row {
			MenuRow::Separator => stencil_kit::MenuItem::separator(),
			MenuRow::Header => stencil_kit::MenuItem::section(entry.label),
			MenuRow::Item if !entry.items.is_empty() => {
				let sub = kit_menu(pane, key, node, item, entry.items, detail);
				let mut row =
					stencil_kit::MenuItem::submenu(entry.label, sub).disabled(entry.disabled.is_some());
				if let Some(icon) = entry
					.icon
					.as_deref()
					.and_then(stencil_surface::icons::named)
				{
					row = row.lead(icon);
				}
				row
			},
			MenuRow::Item => {
				let (node, item, act) = (node.to_owned(), item.map(str::to_owned), entry.act);
				let mut row = stencil_kit::MenuItem::new(entry.label)
					.disabled(entry.disabled.is_some())
					.on_click(move |app: &mut Tern| {
						if let Some((_, views)) = app.stage.surfaces_mut(pane) {
							views.menu_chosen(key, &node, item.as_deref(), &act);
						}
						app.render();
					});
				if let Some(icon) = entry
					.icon
					.as_deref()
					.and_then(stencil_surface::icons::named)
				{
					row = row.lead(icon);
				}
				if !entry.keys.is_empty() {
					let caps: Vec<String> = entry
						.keys
						.iter()
						.map(|key| stencil_kit::keycap(key))
						.collect();
					row = row.sub(crate::view::menus::chord(&caps));
				}
				if let Some(on) = entry.checked {
					row = if entry.radio.is_some() {
						row.radio(on)
					} else {
						row.checked(on)
					};
				}
				if entry.danger {
					row = row.danger();
				}
				match (entry.disabled.filter(|r| !r.is_empty()), entry.detail, detail) {
					(Some(reason), ..) => row.title(reason),
					(None, Some(line), Detail::Line) => row.detail(line),
					(None, Some(tip), Detail::Tooltip) => row.title(tip),
					(None, None, _) => row,
				}
			},
		})
		.collect()
}

/// Mounts views of pane `pane`'s surfaces into its grid's mirror `mirror` (a
/// thumbnail).
///
/// Inline ones go into the mirror's copies of their blocks, with the dock
/// and overlays in the mirror too; screen-mode ones into the mirror's copy
/// of the cover ([`Grid::mirror_cover`]), which shows instead of the
/// mirrored cells while the pane is covered.
pub fn mirror(app: &mut Tern, pane: u64, mirror: NodeId) {
	let Tern { ui, stage, .. } = app;
	let Some((grid, views)) = stage.surfaces_mut(pane) else {
		return;
	};
	for m in &mut views.mounted {
		copy(ui, grid, m, mirror);
	}
}

/// Mounts a copy of `m`'s view into `grid`'s mirror `mirror`: a screen
/// surface's into the mirror's cover, an inline one's into the mirror's
/// copy of its block, with the mirror's dock and layer ([`mirror_regions`]).
fn copy(ui: &mut Ui<Tern>, grid: &mut Grid, m: &mut Mounted, mirror: NodeId) {
	let hosts = if m.cover {
		let Some(cover) = grid.mirror_cover(ui, mirror) else {
			return;
		};
		Hosts { main: cover, dock: cover, layer: cover }
	} else {
		let Some(main) = grid.mirror_block(ui, mirror, m.key) else {
			return;
		};
		let (dock, layer) = mirror_regions(ui, mirror);
		Hosts { main, dock, layer }
	};
	let view = View::mount_copy(ui, hosts);
	view.set_hidden(ui, m.under);
	m.copies.push((mirror, view));
}

/// Mirror `mirror`'s `.tv-dock` and `.tv-layer`, which its inline surfaces'
/// copies share; created on first use.
fn mirror_regions(ui: &mut Ui<Tern>, mirror: NodeId) -> (NodeId, NodeId) {
	let found = ui.children(mirror).iter().find_map(|&wrap| {
		let kids = ui.children(wrap);
		match *kids {
			[dock, layer] if ui.has_class(dock, "tv-dock") && ui.has_class(layer, "tv-layer") => {
				Some((dock, layer))
			},
			_ => None,
		}
	});
	if let Some(regions) = found {
		return regions;
	}
	let r = ui!(ui, mirror =>
		<div>
			<div ref=dock class="tv-dock"/>
			<div ref=layer class="tv-layer"/>
		</div>
	);
	(r.dock, r.layer)
}

/// Unmounts the views mounted into mirror `mirror` of pane `pane` (before
/// the grid removes it).
pub fn unmirror(app: &mut Tern, pane: u64, mirror: NodeId) {
	let Tern { ui, stage, .. } = app;
	let Some((_, views)) = stage.surfaces_mut(pane) else {
		return;
	};
	for m in &mut views.mounted {
		for (_, view) in m.copies.extract_if(.., |(node, _)| *node == mirror) {
			// A copy's media slots stay empty: it tells the host nothing.
			drop(view.unmount(ui));
		}
	}
}

// ---------------------------------------------------------------- find

/// A find hit inside a surface: an occurrence of the query in a node's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeHit {
	/// The surface.
	pub key: SurfaceId,
	/// The surface's anchor range row (orders hits among the grid's).
	pub row: i64,
	/// The node.
	pub id:  String,
	/// Which occurrence in the node's own text, from 0; `None`: the whole
	/// node (a command block).
	pub nth: Option<usize>,
}

/// Whether the chat works on a turn: its dock holds the working row
/// ([`part::Chat::Working`]), which the phone's back pill names the turn of
/// ([`Grid::set_live`]).
fn working(surface: &stencil_term::Surface) -> bool {
	let doc = surface.doc();
	let mut stack: Vec<_> = doc.get("dock").into_iter().collect();
	while let Some(node) = stack.pop() {
		if part::chat(node) == Some(part::Chat::Working) {
			return true;
		}
		stack.extend(doc.children(node));
	}
	false
}

/// Every occurrence of `query` in the nodes of `term`'s inline surfaces
/// (a command block's: those of the native view `views` show it in), by
/// anchor row, then document order, then place in the node.
pub fn find_hits(term: &Terminal, views: &Views, query: &Query) -> Vec<NodeHit> {
	let screen = term.screen();
	let mut hits = Vec::new();
	for (row, key) in screen.anchors() {
		let Some(surface) = screen.surfaces().get(key) else {
			continue;
		};
		let doc = surface.doc();
		let Some(main) = doc.get("main") else {
			continue;
		};
		// A command block showing its lens's native view is searched there;
		// showing its raw output, it is found by that output's text and
		// rings as a whole.
		let root = if surface.mode() == SurfaceMode::Block {
			let Some(block) = main.children().first() else {
				continue;
			};
			if let Some(native) = views
				.block_native(key, surface, block)
				.and_then(|id| doc.get(id))
			{
				native
			} else {
				if surface
					.block_text()
					.is_some_and(|text| query.find_in(&text).next().is_some())
				{
					hits.push(NodeHit { key, row, id: block.to_string(), nth: None });
				}
				continue;
			}
		} else {
			main
		};
		let mut stack = vec![root];
		while let Some(node) = stack.pop() {
			let n = query.find_in(&node_text(node)).count();
			hits.extend((0..n).map(|nth| NodeHit {
				key,
				row,
				id: node.id().to_owned(),
				nth: Some(nth),
			}));
			let mark = stack.len();
			stack.extend(doc.children(node));
			stack[mark..].reverse();
		}
	}
	hits
}

/// Whether a node of one of `term`'s surfaces (their documents and lens
/// blocks' native views) holds `text` in its own text.
#[cfg(native)]
pub fn shows(term: &Terminal, text: &str) -> bool {
	term.screen().surfaces().iter().any(|surface| {
		let doc = surface.doc();
		let mut stack: Vec<_> = ["main", "native"]
			.into_iter()
			.filter_map(|id| doc.get(id))
			.collect();
		while let Some(node) = stack.pop() {
			if node_text(node).contains(text) {
				return true;
			}
			stack.extend(doc.children(node));
		}
		false
	})
}

/// A node's own searchable text: its primary text, the text of its span
/// props (`spans`, `head`, `label`, `detail`, `value`) and a data node's
/// rows ([`stencil_surface::kinds::data::find_text`]).
fn node_text(node: &stencil_term::Node) -> String {
	let mut text = node.text().to_owned();
	for prop in ["spans", "head", "label", "detail", "value"] {
		if let Some(spans) = node.prop(prop).and_then(Value::as_array) {
			for t in spans
				.iter()
				.filter_map(|s| s.get("t").and_then(Value::as_str))
			{
				text.push_str(t);
			}
		}
	}
	let rows = stencil_surface::kinds::data::find_text(node);
	if !rows.is_empty() {
		if !text.is_empty() {
			text.push('\n');
		}
		text.push_str(&rows);
	}
	text
}

// ---------------------------------------------------------------- play

/// The `surface-play` world command (see the module docs).
#[derive(Clone, Debug, PartialEq, Grammar)]
pub enum Play {
	/// Replays a surface protocol recording into the focused pane, restarted
	/// as a stand-in `omp` first.
	///
	/// `from` starts after a frame (continuing a play in the focused pane),
	/// `until` stops after one; `paced` plays it at its recorded pace instead
	/// of at once.
	#[op("surface-play {file} [from {from}] [until {until}] [paced]")]
	Recording {
		/// The recording (JSONL).
		file:  Fixture,
		/// Start after this frame.
		from:  Option<Mark>,
		/// Stop after this frame.
		until: Option<Mark>,
		/// Play at the recorded pace, else at once.
		paced: bool,
	},
	/// Replays a surface protocol recording at its recorded pace, this many
	/// times faster.
	#[op("surface-play {file} [from {from}] [until {until}] paced {times}")]
	Faster {
		/// The recording (JSONL).
		file:  Fixture,
		/// Start after this frame.
		from:  Option<Mark>,
		/// Stop after this frame.
		until: Option<Mark>,
		/// How many times faster than recorded.
		times: Times,
	},
}

/// How many times faster than recorded a paced play goes: finite and over
/// zero.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Times(f64);

impl FromStr for Times {
	type Err = &'static str;

	fn from_str(s: &str) -> Result<Self, Self::Err> {
		s.parse::<f64>()
			.ok()
			.filter(|t| t.is_finite() && *t > 0.0)
			.map(Self)
			.ok_or("a speed is a number over 0")
	}
}

impl fmt::Display for Times {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}", self.0)
	}
}

impl Arg for Times {}

/// A frame of a recording: `<seq>` (the first frame with that sequence
/// number, whatever its surface) or `<sf>#<seq>` (surface `sf`'s).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
	/// The surface's wire id, when given.
	pub sf:  Option<String>,
	/// The frame's sequence number.
	pub seq: u64,
}

impl Mark {
	/// Whether frame `body` is this one.
	#[cfg(native)]
	fn is(&self, body: &Value) -> bool {
		body.get("s").and_then(Value::as_u64) == Some(self.seq)
			&& self
				.sf
				.as_deref()
				.is_none_or(|sf| body.get("sf").and_then(Value::as_str) == Some(sf))
	}
}

/// `<seq>` or `<sf>#<seq>`.
impl FromStr for Mark {
	type Err = &'static str;

	fn from_str(word: &str) -> Result<Self, Self::Err> {
		const BAD: &str = "a frame is <seq> or <sf>#<seq>";
		match word.rsplit_once('#') {
			Some((sf, seq)) => {
				Ok(Self { sf: Some(sf.to_owned()), seq: seq.parse().map_err(|_| BAD)? })
			},
			None => Ok(Self { sf: None, seq: word.parse().map_err(|_| BAD)? }),
		}
	}
}

impl fmt::Display for Mark {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match &self.sf {
			Some(sf) => write!(f, "{sf}#{}", self.seq),
			None => write!(f, "{}", self.seq),
		}
	}
}

impl Arg for Mark {}

impl Play {
	/// The pace: this many times faster than recorded; `None`: at once.
	#[cfg(native)]
	const fn pace(&self) -> Option<f64> {
		match self {
			Self::Recording { paced: true, .. } => Some(1.0),
			Self::Recording { paced: false, .. } => None,
			Self::Faster { times: Times(times), .. } => Some(*times),
		}
	}

	/// Feeds the recording into the focused pane: at once ([`feed`]), or
	/// paced ([`Plays`]).
	#[cfg(native)]
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		let (Self::Recording { file, from, until, .. } | Self::Faster { file, from, until, .. }) =
			self;
		let text = std::fs::read_to_string(file.path())
			.map_err(|e| CommandError::Failed(format!("{}: {e}", file.path().display())))?;
		let absent = app
			.session
			.focused()
			.is_none_or(|pane| StandIn::of(pane) == StandIn::Absent);
		if from.is_some() && absent {
			return Err(CommandError::Failed(String::from(
				"surface-play from <frame> continues a recording playing in the focused pane",
			)));
		}
		let messages =
			messages(&text, from.as_ref(), until.as_ref()).map_err(CommandError::Failed)?;
		let Some(times) = self.pace() else {
			return feed(
				app,
				&messages
					.into_iter()
					.flat_map(|(_, bytes)| bytes)
					.collect::<Vec<_>>(),
			);
		};
		let Some(pane) = listener(app)? else {
			return Ok(Settle::Retry(listening));
		};
		if app.plays.playing.iter().any(|p| p.pane == pane) {
			return Err(CommandError::Failed(String::from(
				"a paced recording is still playing in the focused pane",
			)));
		}
		let first = messages.first().map_or_default(|(t, _)| *t);
		let queue = messages
			.into_iter()
			.map(|(t, bytes)| (t - first, bytes))
			.collect();
		app.plays
			.playing
			.push(Paced { pane, times, start: app.ui.now, queue });
		pump(app);
		Ok(Settle::NONE)
	}
}

/// Recordings playing at their recorded pace (`surface-play … paced`), each
/// into the pane it started in; [`pump`] feeds them on the document clock.
#[cfg(native)]
#[derive(Default)]
pub struct Plays {
	/// The recordings with messages still to feed.
	playing: Vec<Paced>,
	/// When the pending [`pump`] timer fires (document ms).
	wake:    Option<f64>,
}

/// A recording playing at its pace ([`Plays`]).
#[cfg(native)]
struct Paced {
	/// The pane it plays into.
	pane:  u64,
	/// How many times faster than recorded.
	times: f64,
	/// Document time (ms) its first message was due.
	start: f64,
	/// Messages not fed yet, in order: recorded ms after the first, bytes.
	queue: VecDeque<(f64, Vec<u8>)>,
}

/// Feeds every paced recording's messages due by now into its pane (one
/// whose pane closed stops), applies what they raised, and sets a timer for
/// the next one due.
#[cfg(native)]
fn pump(app: &mut Tern) {
	let now = app.ui.now;
	let Tern { plays, session, .. } = app;
	if plays.wake.is_some_and(|w| w <= now) {
		plays.wake = None;
	}
	let mut fed = false;
	let mut next: Option<f64> = None;
	plays.playing.retain_mut(|play| {
		let Some(term) = session.pane_mut(play.pane).and_then(|p| p.term.as_mut()) else {
			return false;
		};
		let due = |at: f64| play.start + at / play.times;
		while let Some((_, bytes)) = play.queue.pop_front_if(|(at, _)| due(*at) <= now) {
			term.screen_mut().feed(&bytes);
			fed = true;
		}
		let Some((at, _)) = play.queue.front() else {
			return false;
		};
		let at = due(*at);
		next = Some(next.map_or(at, |n: f64| n.min(at)));
		true
	});
	if let Some(due) = next
		&& plays.wake.is_none_or(|w| due < w)
	{
		plays.wake = Some(due);
		app.ui.after(due - now, pump);
	}
	if fed {
		// Fed bytes raise events (titles, surface changes) that only a poll
		// applies, and the silent stand-in never wakes one; text and cursor
		// moves (`pty` lines) change only the screens, which no poll sees.
		app.poll_and_render_screens();
	}
}

/// Feeds `bytes` into the focused pane as if its program printed them, once
/// the stand-in runs there ([`listener`]), then runs again once it listens.
///
/// # Errors
/// No pane has focus.
#[cfg(native)]
pub fn feed(app: &mut Tern, bytes: &[u8]) -> Result<Settle<Tern>, CommandError> {
	let Some(id) = listener(app)? else {
		return Ok(Settle::Retry(listening));
	};
	if let Some(term) = app.session.pane_mut(id).and_then(|p| p.term.as_mut()) {
		term.screen_mut().feed(bytes);
	}
	// Fed bytes raise events (titles, surface changes) that only a poll
	// applies, and the silent stand-in never wakes one.
	app.session.poll();
	app.render();
	Ok(Settle::After(PLAYED_MS))
}

/// The focused pane once the stand-in listens there (see [`StandIn`]);
/// `None` while it starts, restarting the pane as the stand-in first.
///
/// # Errors
/// No pane has focus.
#[cfg(native)]
fn listener(app: &mut Tern) -> Result<Option<u64>, CommandError> {
	let unfocused = || CommandError::Failed(String::from("no pane has focus"));
	let id = app.session.focus_id().ok_or_else(unfocused)?;
	let pane = app.session.pane_mut(id).ok_or_else(unfocused)?;
	match StandIn::of(pane) {
		StandIn::Listening => Ok(Some(id)),
		StandIn::Starting => Ok(None),
		StandIn::Absent => {
			pane.agent.command = Some(String::from(STAND_IN));
			app.session.restart(id);
			Ok(None)
		},
	}
}

/// Whether the focused pane is ready to play a recording.
///
/// A recording plays over a program that reads what the pane answers it
/// (acks, `resize`/`visible` events, errors) as omp would. A shell would
/// read them as typing and redraw its prompt over the anchor rows, so the
/// pane is restarted as a block running the stand-in ([`STAND_IN`]) through
/// the login shell, the way an agent block runs its command: no prompt,
/// no shell integration, the same screen on every machine.
#[cfg(native)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StandIn {
	/// It runs, echo off, and reads: play.
	Listening,
	/// The pane was restarted as the stand-in, which has not set up yet.
	Starting,
	/// The pane runs something else.
	Absent,
}

/// The stand-in: titles the pane `omp`, turns echo and line editing off
/// (long answers never wait on a line), hides the cursor as omp does before
/// its first frame, then reads its input into nothing until Ctrl+C. The
/// cursor goes only after the terminal is set up, so a hidden cursor means
/// it listens.
#[cfg(native)]
const STAND_IN: &str =
	"stty -echo -icanon; printf '\\033]2;omp\\007\\033[?25l'; exec cat >/dev/null";

#[cfg(native)]
impl StandIn {
	/// Where `pane` is.
	fn of(pane: &Pane) -> Self {
		if pane.agent.command.as_deref() != Some(STAND_IN) {
			return Self::Absent;
		}
		let set_up = pane.alive()
			&& pane
				.term
				.as_ref()
				.is_some_and(|t| t.screen().cursor().is_none());
		if set_up {
			Self::Listening
		} else {
			Self::Starting
		}
	}
}

/// The focused pane's stand-in listens (a [`Settle::Retry`] condition).
#[cfg(native)]
fn listening(app: &Tern) -> bool {
	app.session
		.focus_id()
		.and_then(|id| app.session.pane(id))
		.is_some_and(|p| StandIn::of(p) == StandIn::Listening)
}

/// The terminal-bound bytes of a recording's `out` `q`/`o`/`t`/`f`/`x`/`b`
/// messages after frame `from` and through frame `until`, one entry per
/// message with its recorded time `t` (ms; a line without one keeps the
/// previous line's): each as `ESC _ tsp;<verb>[;<params>];<body> ESC \`,
/// chunked past [`CHUNK`], its `osc` lines as `ESC ] <body> BEL` and its
/// `pty` lines as their bodies. A blob recorded as its size only (`<N base64
/// chars>`) is left out.
///
/// # Errors
/// A line that is not JSON.
#[cfg(native)]
fn messages(
	recording: &str,
	from: Option<&Mark>,
	until: Option<&Mark>,
) -> Result<Vec<(f64, Vec<u8>)>, String> {
	let mut played = Vec::new();
	let mut started = from.is_none();
	let mut chunks = 0u32;
	let mut t = 0.0;
	for (n, line) in recording
		.lines()
		.enumerate()
		.filter(|(_, l)| !l.trim().is_empty())
	{
		let message: Value =
			serde_json::from_str(line).map_err(|e| format!("line {}: {e}", n + 1))?;
		t = message.get("t").and_then(Value::as_f64).unwrap_or(t);
		let verb = message
			.get("verb")
			.and_then(Value::as_str)
			.unwrap_or_default();
		if message.get("dir").and_then(Value::as_str) != Some("out")
			|| !matches!(verb, "q" | "o" | "t" | "s" | "f" | "x" | "b" | "osc" | "pty")
		{
			continue;
		}
		let body = message.get("body").cloned().unwrap_or(Value::Null);
		let frame = verb == "f";
		if !started {
			started = frame && from.is_some_and(|m| m.is(&body));
			continue;
		}
		let mut out = Vec::new();
		if verb == "osc" || verb == "pty" {
			if let Some(text) = body.as_str() {
				if verb == "osc" {
					out.extend_from_slice(b"\x1b]");
					out.extend_from_slice(text.as_bytes());
					out.push(0x07);
				} else {
					out.extend_from_slice(text.as_bytes());
				}
				played.push((t, out));
			}
			continue;
		}
		let (params, payload) = if verb == "b" {
			let Some(data) = body.as_str().filter(|b| !b.starts_with('<')) else {
				continue;
			};
			let params: String = message
				.get("params")
				.and_then(Value::as_object)
				.map_or_default(|p| {
					p.iter()
						.filter_map(|(k, v)| Some(format!(";{k}={}", v.as_str()?)))
						.collect()
				});
			(params, data.to_owned())
		} else {
			(String::new(), body.to_string())
		};
		if payload.len() <= CHUNK {
			encode(&mut out, verb, &params, None, payload.as_bytes());
		} else {
			chunks += 1;
			let id = format!("p{chunks}");
			let parts: Vec<&[u8]> = stencil_term::tsp_chunks(payload.as_bytes(), CHUNK).collect();
			for (i, part) in parts.iter().enumerate() {
				encode(&mut out, verb, &params, Some((&id, i + 1 < parts.len())), part);
			}
		}
		played.push((t, out));
		if frame && until.is_some_and(|m| m.is(&body)) {
			break;
		}
	}
	Ok(played)
}

/// The bytes `surface-play` feeds for the whole of `recording`.
#[cfg(test)]
pub(crate) fn recorded(recording: &str) -> Vec<u8> {
	messages(recording, None, None)
		.expect("a TSP recording")
		.into_iter()
		.flat_map(|(_, bytes)| bytes)
		.collect()
}

/// Appends one TSP message:
/// `ESC _ tsp;<verb><params>[;c=<id>[;m=1]];<body> ESC \` (`params` is
/// `;k=v…` or empty).
#[cfg(native)]
fn encode(out: &mut Vec<u8>, verb: &str, params: &str, chunk: Option<(&str, bool)>, body: &[u8]) {
	out.extend_from_slice(b"\x1b_tsp;");
	out.extend_from_slice(verb.as_bytes());
	out.extend_from_slice(params.as_bytes());
	if let Some((id, more)) = chunk {
		out.extend_from_slice(format!(";c={id}").as_bytes());
		if more {
			out.extend_from_slice(b";m=1");
		}
	}
	out.push(b';');
	out.extend_from_slice(body);
	out.extend_from_slice(b"\x1b\\");
}

/// A cell dimension as px.
#[expect(clippy::cast_precision_loss, reason = "cell sizes are small")]
const fn px(v: u32) -> f32 {
	v as f32
}

#[cfg(test)]
mod tests;
