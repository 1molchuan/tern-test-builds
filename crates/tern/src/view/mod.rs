//! Tern's views on the Stencil design system.
//!
//! One document ([`Tern`]) whose chrome follows the layout setting
//! ([`Layout`](crate::settings::Layout), `html.lay-*`). Every layout is
//! terminal-first: the tab bar ([`tabbar`]) and widget bar ([`widgets`]) frame
//! the panel, which holds the active tab's panes ([`stage`]: one
//! `stencil_termview::Grid` per pane, dividers, exit and error cards, the
//! empty state). Overlays: the ⌘K palette ([`palette`]), the find bar
//! ([`find`]), the rename field and context menus ([`menus`]), the
//! Notification Center its chrome badge opens ([`inbox`]) with the
//! banners announcing completed work ([`banners`]), the quick
//! pickers ([`picker`]: interface style, go to directory, insert path,
//! move pane to tab), the glass HUD's opacity and blur sliders ([`glass`]),
//! the host popover and the Add remote host dialog ([`hosts`]), the shell's
//! Tab completions under the cursor ([`complete`]), a file block's
//! breadcrumb picker ([`crumbs`]), a program's image shown
//! large ([`lightbox`]); the FPS meter is the devtools'
//! (`stencil_devtools::fps`). Tabs lie along the top or
//! down the side ([`vtabs`], ⇧⌘S), each with its Deck icon ([`deck`]), and are
//! dragged to new places in either list ([`tabdrag`]); panes
//! are dragged onto each other or onto tabs ([`panedrag`]); the widget bar
//! runs along the foot of every layout once it holds a widget, and edits
//! itself in place ([`widgets`]); tab peek and
//! Mission Control float over the panel ([`peek`]); parked panes wait in a
//! pile on the stage's bottom edge and rise from it as a hand ([`park`]);
//! three fingers swiping sideways cycle the tabs ([`tabswipe`]). Settings… (⌘,)
//! docks the preferences as a sheet at the stage's right edge, the panes live
//! beside it ([`prefs`], the kit's scaffold). Over everything, a desktop
//! window's sign-in card ([`account`]), offered once on the first start and
//! from the palette: signing in to a Stencil account is optional.
//! A desktop window updates itself ([`update`]): a Restart to
//! update pill in the chrome once a new build is ready. At the top right,
//! the assistant ([`carly`], ⌘ tapped twice): Siri's liquid glass pill over
//! her last answer, running on the user's omp (a browser tab's and an iOS
//! window's on their host).
//!
//! State lives in the [`Session`]; handlers call session methods and then
//! [`Tern::render`], which lets every module sync its DOM from the session
//! (each keeps what it last rendered and rebuilds only what changed).
//!
//! Profiles use trace-level spans for view sync, pane drawing, input dispatch
//! and overlay phases; coarse file, browser and relay operations use debug
//! spans. These are disabled in the default log, which records rare failures
//! without terminal text, typed keys, clipboard data or account details.
//! Browser navigation diagnostics include only the scheme and host.

pub mod account;
pub mod addstrip;
pub mod annotate;
pub mod app;
pub mod ask;
mod attach;
pub mod attention;
pub mod automation;
pub mod banners;
pub mod block_pill;
pub mod board;
pub mod browser;
pub mod canvas;
mod card;
pub mod carly;
pub mod chooser;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub mod clawdi;
#[cfg(desktop)]
pub mod cloud;
#[cfg(desktop)]
pub mod cloud_env;
pub mod commands;
pub mod complete;
mod composer;
pub mod crumbs;
pub mod csd;
#[cfg(native)]
pub mod daemon;
pub mod deck;
pub mod disasm;
pub mod dock;
pub mod draft;
mod edge_panel;
pub mod extrakeys;
#[cfg(native)]
mod favicons;
pub mod file;
pub mod files;
#[cfg(native)]
pub mod filesworld;
#[cfg(native)]
pub mod fileworld;
pub mod find;
pub mod fixture;
pub mod framing;
pub mod git;
#[cfg(native)]
pub mod gitworld;
pub mod glass;
pub mod glimpse;
pub mod guard;
#[cfg(native)]
pub mod hangs;
pub mod hosts;
pub mod inbox;
pub(crate) mod keymap;
pub(crate) mod keys;
pub mod lightbox;
pub mod link;
#[cfg(desktop)]
pub mod managed;
pub mod menus;
pub mod monochrome;
pub mod native_prompt;
#[cfg(native)]
pub mod navworld;
pub mod needs;
pub mod notebook;
pub mod notices;
#[cfg(native)]
pub mod open;
#[cfg(desktop)]
mod page_stills;
#[cfg(native)]
pub mod pair;
pub mod palette;
pub mod panedrag;
pub mod park;
pub mod path_preview;
pub mod pathask;
pub mod peek;
#[cfg(target_os = "macos")]
pub mod permissions;
pub mod phone;
pub mod phone_actions;
pub mod phone_agent;
pub mod phone_hosts;
pub mod phone_nav;
pub mod phone_new;
pub mod phone_peek;
pub mod phone_rise;
pub mod phone_search;
pub mod phone_sheet;
pub mod phone_swipe;
pub mod phone_switch;
pub mod phone_watch;
pub mod picker;
pub mod picture;
pub mod pip;
pub mod place;
pub mod plugins;
pub mod power_off;
pub mod prefs;
pub mod procs;
pub mod profiler;
#[cfg(native)]
pub mod push;
#[cfg(native)]
pub mod qol;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub mod quick;
pub mod quicklook;
pub mod read;
#[cfg(native)]
pub mod received;
pub(crate) mod reconnect;
pub mod record;
#[cfg(target_os = "macos")]
pub mod relocate;
#[cfg(native)]
pub mod remoteworld;
#[cfg(native)]
pub mod replay;
#[cfg(desktop)]
pub mod report;
pub mod runs;
#[cfg(native)]
pub mod scan;
pub mod screen;
#[cfg(native)]
pub mod screenshot;
pub mod secure;
#[cfg(desktop)]
pub mod session_link;
pub mod sessions;
#[cfg(native)]
pub mod sessworld;
pub mod shell;
pub mod sidebar;
pub mod softkeys;
pub mod sqlite;
pub mod stage;
pub mod standing;
pub mod summon;
pub mod surface;
pub mod surface_media;
pub mod surface_read;
pub mod tabbar;
pub mod tabcard;
pub mod tabdrag;
mod tabrow;
pub mod tabswipe;
pub mod term_actions;
pub mod term_blocks;
pub mod term_history;
pub mod term_run;
pub mod term_select;
pub mod termlinks;
pub mod theme_picker;
pub mod thumbs;
pub mod tmux;
pub mod touch;
mod transcript;
#[cfg(desktop)]
pub mod transfer;
#[cfg(desktop)]
pub mod update;
#[cfg(native)]
pub mod upload;
pub mod vtabs;
pub mod webdata;
pub mod widgets;
pub mod window;
pub mod windows;
pub(crate) mod woken;
pub mod workplane;
// The app's command line, scenarios and world commands: native binaries only.
#[cfg(native)]
pub mod world;
pub mod zoom;

use std::sync::Arc;

use stencil_kit::Theme;
use stencil_platform::Backdrop;
use stencil_termview::{GridMenu, GridMut, TermHost, TouchSelect};
use stencil_ui::{
	HasUi, NodeId, Sheet, Ui,
	css::{Keyword, Property},
	sheet,
};
use web_time::Instant;

use self::woken::{Source, Sources, Woken};
use crate::{
	session::{Clip, Polled, Session},
	settings::{LinkClick, LinkTarget, ThemePref},
};

/// The blocks the SQLite and notebook blocks' editor ids name, by their
/// index in it ([`editor_block_index`]): an editor id has room for 40 bits
/// of a block, not its pane id, which passes them once the daemon has
/// welcomed 256 windows over its life (each takes 2³² ids) or names another
/// host in its top byte. It grows by one entry the first time a block gets
/// an editor and never shrinks: ids already handed out live on in editor
/// state and the events that name it, so an index must keep naming its
/// block rather than be reused for another. Bounded in practice: one `u64`
/// per SQLite or notebook block the process ever edited, hundreds over a
/// long session, so kilobytes and a short scan.
static EDITOR_BLOCKS: parking_lot::Mutex<Vec<u64>> = parking_lot::Mutex::new(Vec::new());

/// The index the editor ids of block `block` name it by
/// ([`EDITOR_BLOCKS`]; [`editor_block`] reads it back).
pub(crate) fn editor_block_index(block: u64) -> u64 {
	let mut blocks = EDITOR_BLOCKS.lock();
	let index = blocks
		.iter()
		.position(|&known| known == block)
		.unwrap_or_else(|| {
			blocks.push(block);
			blocks.len() - 1
		});
	index as u64
}

/// The block editor ids name by `index` ([`editor_block_index`]).
pub(crate) fn editor_block(index: u64) -> Option<u64> {
	let index = usize::try_from(index).ok()?;
	EDITOR_BLOCKS.lock().get(index).copied()
}

/// The app's own stylesheets in cascade order: after kit's, termview's and
/// the surfaces', before the file views'. `shell.css` and `prefs.css` are
/// registered as `tern-*` so a `css` control command names one sheet, not
/// kit's namesake too.
const SHEETS: &[Sheet] = &[
	sheet!("tern-shell.css", "../../styles/shell.css"),
	sheet!("stage.css", "../../styles/stage.css"),
	sheet!("tmux.css", "../../styles/tmux.css"),
	sheet!("place.css", "../../styles/place.css"),
	sheet!("overlays.css", "../../styles/overlays.css"),
	sheet!("layouts.css", "../../styles/layouts.css"),
	sheet!("themes.css", "../../styles/themes.css"),
	sheet!("inbox.css", "../../styles/inbox.css"),
	sheet!("banners.css", "../../styles/banners.css"),
	sheet!("needs.css", "../../styles/needs.css"),
	sheet!("report.css", "../../styles/report.css"),
	sheet!("peek.css", "../../styles/peek.css"),
	sheet!("park.css", "../../styles/park.css"),
	sheet!("tabswipe.css", "../../styles/tabswipe.css"),
	sheet!("deck.css", "../../styles/deck.css"),
	sheet!("tabs.css", "../../styles/tabs.css"),
	sheet!("tab-card.css", "../../styles/tab-card.css"),
	sheet!("quick.css", "../../styles/quick.css"),
	sheet!("picker.css", "../../styles/picker.css"),
	sheet!("sessions.css", "../../styles/sessions.css"),
	sheet!("hosts.css", "../../styles/hosts.css"),
	sheet!("pair.css", "../../styles/pair.css"),
	sheet!("received.css", "../../styles/received.css"),
	sheet!("scan.css", "../../styles/scan.css"),
	sheet!("style.css", "../../styles/style.css"),
	sheet!("tern-prefs.css", "../../styles/prefs.css"),
	// Settings on the phone (html.tn-phone): the stack, its pages and sheets.
	sheet!("phone-settings.css", "../../styles/phone-settings.css"),
	sheet!("phone-settings-appearance.css", "../../styles/phone-settings-appearance.css"),
	sheet!("phone-settings-cards.css", "../../styles/phone-settings-cards.css"),
	sheet!("phone-settings-hosts.css", "../../styles/phone-settings-hosts.css"),
	sheet!("phone-settings-pair.css", "../../styles/phone-settings-pair.css"),
	sheet!("files.css", "../../styles/files.css"),
	sheet!("procs.css", "../../styles/procs.css"),
	sheet!("widgets.css", "../../styles/widgets.css"),
	sheet!("widget-skin-cwd.css", "../../styles/skins/cwd.css"),
	sheet!("widget-skin-git.css", "../../styles/skins/git.css"),
	sheet!("widget-skin-run.css", "../../styles/skins/run.css"),
	sheet!("widget-skin-lines.css", "../../styles/skins/lines.css"),
	sheet!("widget-skin-size.css", "../../styles/skins/size.css"),
	sheet!("widget-skin-status.css", "../../styles/skins/status.css"),
	sheet!("widget-skin-cpu.css", "../../styles/skins/cpu.css"),
	sheet!("widget-skin-memory.css", "../../styles/skins/memory.css"),
	sheet!("widget-skin-gpu.css", "../../styles/skins/gpu.css"),
	sheet!("widget-skin-disk.css", "../../styles/skins/disk.css"),
	sheet!("widget-skin-network.css", "../../styles/skins/network.css"),
	sheet!("widget-skin-load.css", "../../styles/skins/load.css"),
	sheet!("widget-skin-agents.css", "../../styles/skins/agents.css"),
	sheet!("widget-skin-clock.css", "../../styles/skins/clock.css"),
	sheet!("widget-skin-usage.css", "../../styles/skins/usage.css"),
	sheet!("widget-cards.css", "../../styles/widget-cards.css"),
	sheet!("widget-card-cwd.css", "../../styles/cards/cwd.css"),
	sheet!("widget-card-git.css", "../../styles/cards/git.css"),
	sheet!("widget-card-run.css", "../../styles/cards/run.css"),
	sheet!("widget-card-lines.css", "../../styles/cards/lines.css"),
	sheet!("widget-card-size.css", "../../styles/cards/size.css"),
	sheet!("widget-card-status.css", "../../styles/cards/status.css"),
	sheet!("widget-card-cpu.css", "../../styles/cards/cpu.css"),
	sheet!("widget-card-memory.css", "../../styles/cards/memory.css"),
	sheet!("widget-card-gpu.css", "../../styles/cards/gpu.css"),
	sheet!("widget-card-disk.css", "../../styles/cards/disk.css"),
	sheet!("widget-card-network.css", "../../styles/cards/network.css"),
	sheet!("widget-card-load.css", "../../styles/cards/load.css"),
	sheet!("widget-card-agents.css", "../../styles/cards/agents.css"),
	sheet!("widget-card-clock.css", "../../styles/cards/clock.css"),
	sheet!("widget-card-usage.css", "../../styles/cards/usage.css"),
	sheet!("widget-card-version.css", "../../styles/cards/version.css"),
	sheet!("widget-card-plugin.css", "../../styles/cards/plugin.css"),
	sheet!("profiler.css", "../../styles/profiler.css"),
	sheet!("disasm.css", "../../styles/disasm.css"),
	sheet!("screen.css", "../../styles/screen.css"),
	sheet!("sqlite.css", "../../styles/sqlite.css"),
	sheet!("sqlite-browse.css", "../../styles/sqlite-browse.css"),
	sheet!("sqlite-cell.css", "../../styles/sqlite-cell.css"),
	sheet!("sqlite-plot.css", "../../styles/sqlite-plot.css"),
	sheet!("sqlite-columns.css", "../../styles/sqlite-columns.css"),
	sheet!("sqlite-dialogs.css", "../../styles/sqlite-dialogs.css"),
	sheet!("sqlite-execute.css", "../../styles/sqlite-execute.css"),
	sheet!("sqlite-structure.css", "../../styles/sqlite-structure.css"),
	sheet!("notebook.css", "../../styles/notebook.css"),
	sheet!("notebook-output.css", "../../styles/notebook-output.css"),
	sheet!("board.css", "../../styles/board.css"),
	stencil_canvas::view::SHEET,
	sheet!("canvas-block.css", "../../styles/canvas-block.css"),
	sheet!("studio.css", "../../styles/studio.css"),
	sheet!("dock.css", "../../styles/dock.css"),
	sheet!("pip.css", "../../styles/pip.css"),
	sheet!("glimpse.css", "../../styles/glimpse.css"),
	sheet!("draft.css", "../../styles/draft.css"),
	sheet!("complete.css", "../../styles/complete.css"),
	sheet!("native-prompt.css", "../../styles/native-prompt.css"),
	sheet!("crumbs.css", "../../styles/crumbs.css"),
	sheet!("signin.css", "../../styles/signin.css"),
	sheet!("update.css", "../../styles/update.css"),
	sheet!("permissions.css", "../../styles/permissions.css"),
	sheet!("cloud.css", "../../styles/cloud.css"),
	sheet!("cloud-env.css", "../../styles/cloud-env.css"),
	sheet!("git.css", "../../styles/git.css"),
	sheet!("git-graph.css", "../../styles/git-graph.css"),
	sheet!("git-inspector.css", "../../styles/git-inspector.css"),
	sheet!("git-diff.css", "../../styles/git-diff.css"),
	sheet!("git-refs.css", "../../styles/git-refs.css"),
	sheet!("git-dialog.css", "../../styles/git-dialog.css"),
	sheet!("git-prefs.css", "../../styles/git-prefs.css"),
	sheet!("git-phone.css", "../../styles/git-phone.css"),
	sheet!("carly.css", "../../styles/carly.css"),
	sheet!("carly-block.css", "../../styles/carly-block.css"),
	sheet!("chooser.css", "../../styles/chooser.css"),
	sheet!("workplane.css", "../../styles/workplane.css"),
	sheet!("workplane-ring.css", "../../styles/workplane-ring.css"),
	sheet!("workplane-xp.css", "../../styles/workplane-xp.css"),
	// The blocks on the phone (html.tn-phone only): their action pill, then
	// each block's phone layout.
	sheet!("block-pill.css", "../../styles/block-pill.css"),
	sheet!("sqlite-phone.css", "../../styles/sqlite-phone.css"),
	sheet!("sqlite-phone-query.css", "../../styles/sqlite-phone-query.css"),
	sheet!("notebook-phone.css", "../../styles/notebook-phone.css"),
	sheet!("board-phone.css", "../../styles/board-phone.css"),
	sheet!("procs-phone.css", "../../styles/procs-phone.css"),
	sheet!("profiler-phone.css", "../../styles/profiler-phone.css"),
	sheet!("canvas-phone.css", "../../styles/canvas-phone.css"),
	sheet!("browser-phone.css", "../../styles/browser-phone.css"),
	sheet!("path-preview.css", "../../styles/path-preview.css"),
	// Last: the phone shell restyles the window's chrome, and the press feel
	// lies over its rows and buttons.
	sheet!("phone.css", "../../styles/phone.css"),
	sheet!("file-phone.css", "../../styles/file-phone.css"),
	sheet!("file-phone-code.css", "../../styles/file-phone-code.css"),
	sheet!("file-phone-diff.css", "../../styles/file-phone-diff.css"),
	sheet!("file-phone-hex.css", "../../styles/file-phone-hex.css"),
	sheet!("file-phone-media.css", "../../styles/file-phone-media.css"),
	sheet!("file-phone-table.css", "../../styles/file-phone-table.css"),
	// The phone's attention: banners over its top bar, the Attention sheet,
	// a lost connection.
	sheet!("attention.css", "../../styles/attention.css"),
	sheet!("touch.css", "../../styles/touch.css"),
	sheet!("phone-sheet.css", "../../styles/phone-sheet.css"),
	sheet!("phone-agent.css", "../../styles/phone-agent.css"),
	sheet!("term-actions.css", "../../styles/term-actions.css"),
	sheet!("extrakeys.css", "../../styles/extrakeys.css"),
	sheet!("term-select.css", "../../styles/term-select.css"),
	sheet!("term-blocks.css", "../../styles/term-blocks.css"),
	sheet!("term-run.css", "../../styles/term-run.css"),
	sheet!("term-find.css", "../../styles/term-find.css"),
	sheet!("git-repo-phone.css", "../../styles/git-repo-phone.css"),
	sheet!("phone-peek.css", "../../styles/phone-peek.css"),
];

/// Puts `clip` on the clipboard: its text, HTML, and any structured custom
/// flavors (such as omp's `RichText` payload) a program offered.
fn copy(app: &mut Tern, clip: Clip) {
	if clip.custom.is_empty() {
		match clip.html {
			Some(html) => app.ui.copy_html(clip.text, html),
			None => app.ui.copy(clip.text),
		}
	} else {
		app.system.set_clipboard(stencil_window::ClipboardData {
			text: Some(clip.text),
			html: clip.html,
			custom: clip.custom,
			..Default::default()
		});
	}
}

/// Where a clipboard paste waiting for the host goes ([`Tern::paste`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paste {
	/// The focused pane's program (bracketed when it asked).
	Pane,
	/// The focused editor or text field.
	Text,
}

/// The pastes Tern's own controls asked for while the clipboard is the
/// host's to hand over ([`Tern::paste_held`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeldPaste {
	/// What [`Tern::paste`] held.
	pub to:    Option<Paste>,
	/// The Files pane asked to paste into its folder.
	pub files: bool,
}

/// Where the regions mount (see [`shell`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct Regions {
	/// `#sidebar`, the vertical tab column.
	pub sidebar: NodeId,
	/// `#panel`.
	pub panel:   NodeId,
}

/// The app: its document, the session and every mounted view.
pub struct Tern {
	/// The document.
	pub ui:             Ui<Self>,
	/// App state.
	pub session:        Session,
	/// The locale revision last applied to the document and plugins.
	locale_rev:         u64,
	/// The last active language tag announced to plugins.
	last_locale:        stencil_i18n::Locale,
	/// The setting last applied; harness overrides can change independently.
	language:           stencil_i18n::LanguagePref,
	/// The applied theme.
	pub theme:          Theme,
	/// The system appearance is dark (for [`ThemePref::System`]).
	pub dark:           bool,
	/// Mount points.
	pub regions:        Regions,
	/// Tab bar refs.
	pub tabbar:         tabbar::Tabbar,
	/// The dock layout's join with what stands on the dock.
	pub dock:           dock::Dock,
	/// The card of the tab under the pointer.
	pub tabcard:        tabcard::TabCard,
	/// The widget bar, its editor and feeds.
	pub widgets:        widgets::Widgets,
	/// The top bar height the window's traffic lights were last centered
	/// in (window px, [`tabbar::titlebar_height`]).
	pub lights:         Option<f64>,
	/// What the window was last told to show behind its content.
	pub backdrop:       Option<Backdrop>,
	/// How far the home indicator reaches up into the window (points), as
	/// `--tn-home` on `<html>` ([`window::set_home_indicator`]).
	pub home_indicator: f64,
	/// How far the status bar reaches down into the window (points), as
	/// `--tn-top` on `<html>` ([`window::set_status_bar`]).
	pub status_bar:     f64,
	/// How far the surface runs on past the window's right edge (points), as
	/// `--tn-over` on `<html>` ([`window::set_overscan`]).
	#[cfg(target_os = "ios")]
	pub overscan:       f64,
	/// The panes.
	pub stage:          stage::Stage,
	/// The ⌘K palette.
	pub palette:        palette::Palette,
	/// The find bar.
	pub find:           find::Find,
	/// The open context menu or rename field.
	pub menus:          menus::Menus,
	/// Input under way ([`Input`]).
	pub input:          Input,
	/// ⌘Q or the window asked to quit.
	pub quit:           bool,
	/// The running world command's real-time state.
	#[cfg(native)]
	pub script:         world::Script,
	/// Shell calls to the system (open files and links).
	pub system:         stencil_system::System,
	/// Quick pickers (interface style, go to directory, insert path, move
	/// pane, send a selection to an agent).
	pub picker:         picker::Picker,
	/// The agent blocks, the one focused most recently first: where Send
	/// Selection to Agent goes ([`file::send::note_focus`]).
	pub agents_seen:    Vec<u64>,
	/// The native shell completion popover.
	pub complete:       complete::Complete,
	/// A file block's breadcrumb picker.
	pub crumbs:         crumbs::Crumbs,
	/// The vertical tab list.
	pub vtabs:          vtabs::Vtabs,
	/// The vertical tab column's auto-hide.
	pub sidebar:        sidebar::Sidebar,
	/// A pane being dragged to a new place.
	pub pane_drag:      panedrag::PaneDrag,
	/// A tab being dragged to a new place in its list.
	pub tab_drag:       tabdrag::TabDrag,
	/// The theme picker.
	pub theme_picker:   theme_picker::ThemePicker,
	/// The glass HUD.
	pub glass:          glass::Hud,
	/// The colors the window is tinted with (compared, not the catalog
	/// index: omp's themes reload while Tern runs).
	pub tint:           Option<crate::themes::Variant>,
	/// The CSS theme laid over [`Self::tint`] ([`crate::themes::Theme::sheet`]).
	pub overlay:        Option<Arc<str>>,
	/// The needs-attention inbox: its badges and the Notification Center.
	pub inbox:          inbox::Inbox,
	/// The notification banners announcing new inbox entries.
	pub banners:        banners::Banners,
	/// The system notifications new inbox entries post while Tern is in
	/// the background.
	pub notices:        notices::Notices,
	/// What lets remote hosts notify a phone while Tern is closed: its
	/// registration, the grants held and a pushed notification's click.
	#[cfg(native)]
	pub push:           push::View,
	/// Pictures another app shared with Tern, waiting for the chat they go
	/// to ([`received`]).
	#[cfg(native)]
	pub received:       received::Received,
	/// Pane recordings: the clips this window uploads ([`record`]).
	pub recorder:       record::Recorder,
	/// The phone shell's views ([`PhoneUi`]).
	pub phone_ui:       PhoneUi,
	/// Tab peek and Mission Control.
	pub peek:           peek::Peek,
	/// Parked panes: the pile and the hand.
	pub park:           park::View,
	/// Retained tab frames, shared by both overview levels.
	pub thumbs:         thumbs::Thumbs,
	/// The tabs' and parked cards' text faces waiting for their ink fit
	/// ([`deck::fit_faces`]).
	pub faces:          deck::Faces,
	/// Three fingers swiping between tabs.
	pub tabswipe:       tabswipe::TabSwipe,
	/// The command log and the History sheet ([`term_history`]).
	pub history:        term_history::History,
	/// The window's wake until the first frame is up (then the session's
	/// shells start; see [`window`]).
	pub launch:         window::Launch,
	/// When the window wakes ([`ViewWakes`]).
	pub wakes:          ViewWakes,
	/// The session buttons.
	pub sessions:       sessions::Sessions,
	/// The host buttons, popover and Add remote host dialog.
	pub hosts:          hosts::Hosts,
	/// The preferences page.
	pub prefs:          prefs::Prefs,
	/// The Files pane (the file tree).
	pub tree:           files::TreeView,
	/// The native menu bar ([`window::menu_bar`]).
	pub bar:            stencil_window::Menus,
	/// Secure Keyboard Entry as the window last showed it.
	pub secure:         secure::Secure,
	/// The window controls drawn without server-side decorations.
	pub csd:            stencil_chrome::controls::WindowControls,
	/// Pinching the font size.
	pub zoom:           zoom::Zoom,
	/// Pictures in picture: drags, flights, decks, stash tabs.
	pub pip:            pip::Pips,
	/// The glimpse's scrim and light dismiss.
	pub glimpse:        glimpse::Glimpses,
	/// Panes waiting on you summoned to the middle ([`summon`]).
	pub summon:         summon::Summons,
	/// What waits on you across every tab and session ([`crate::needs`])
	/// and its cards ([`needs`]); boxed, `Tern::new` builds it on the heap.
	pub needs:          Box<needs::Needs>,
	/// A chat composer's draft in the editor ([`draft`]).
	pub draft:          draft::DraftEditor,
	/// The panes' pastes whose pictures encode off the UI thread
	/// ([`window::Pastes`]).
	pub pastes:         window::Pastes,
	/// Open files: their documents and the file service.
	pub files:          file::Files,
	/// The task-manager blocks' sampler and samples.
	pub procs:          procs::Procs,
	/// The SQLite blocks' wake, native dialogs and pending projects.
	pub sqlite:         sqlite::Sqlite,
	/// The notebook blocks' wake, native dialogs and image cache.
	pub notebooks:      notebook::Notebooks,
	/// New board block's look on another host, and plugins' closed boards.
	pub boards:         board::Boards,
	/// The canvas blocks' links to their hosts' canvases, dialogs and
	/// closed canvases.
	pub canvases:       canvas::Canvases,
	/// The pointer lock and full screen the window holds for its screen
	/// blocks.
	pub screen_hold:    screen::WindowHold,
	/// The profile blocks' recordings and file reads.
	pub profiles:       profiler::Profiles,
	/// The disassembler blocks' worker sessions and probes.
	pub disasm:         disasm::DisasmManager,
	/// The force-click peek over a file block.
	pub quicklook:      quicklook::QuickLook,
	/// A surface image shown large.
	pub lightbox:       lightbox::Lightbox,
	/// A surface image being drawn on ([`annotate`]).
	pub annotator:      annotate::Annotator,
	/// The media viewers in surfaces' `media` nodes.
	pub surface_media:  surface_media::SurfaceMedia,
	/// The file reads surface views asked for.
	pub surface_reads:  surface_read::SurfaceReads,
	/// Recordings playing at their recorded pace (`surface-play … paced`).
	#[cfg(native)]
	pub plays:          surface::Plays,
	/// `tern record` recordings playing back (`session-replay`).
	#[cfg(native)]
	pub replays:        replay::Replays,
	/// Shell code blocks' runs ([`runs`]).
	pub runs:           runs::Runs,
	/// Scripts driving browser blocks' pages ([`automation`]).
	pub automation:     automation::Automation,
	/// `tern open --wait` commands of the programs this window runs.
	#[cfg(native)]
	pub opens:          open::Opens,
	/// ⌘-click on file paths in terminal output.
	pub links:          termlinks::TermLinks,
	/// Confirmations of programs' requests and pastes, waiting for answers.
	pub asks:           ask::Asks,
	/// Closing the window was confirmed ([`guard`]): the next sync closes it.
	pub close_window:   bool,
	/// Last observed `settings.native_prompt` value, so toggling it off writes
	/// the leave frame (`Screen::bridge_leave_frame`) to live bridged panes
	/// once.
	native_prompt_seen: bool,
	/// The window's questions and offers about this machine's daemon
	/// ([`DaemonPrompts`]).
	#[cfg(native)]
	pub daemon_ux:      DaemonPrompts,
	/// The GPUs that stopped responding while windows drew ([`hangs`]).
	#[cfg(native)]
	pub hangs:          hangs::Hangs,
	/// The release notes since the version launched before this one
	/// ([`crate::changelog`]), waiting to open as a note once the window
	/// has settled.
	pub whats_new:      Option<String>,
	/// The Stencil account and its sign-in card.
	pub account:        account::View,
	/// What only a desktop window runs ([`Desktop`]).
	#[cfg(desktop)]
	pub desktop:        Desktop,
	/// The signed-in account's profile picture on its avatars.
	pub picture:        picture::Picture,
	/// This window among the process's windows.
	pub windows:        windows::Window,
	/// This machine's files on their way to a remote host's pane or Carly
	/// ([`upload`]).
	#[cfg(native)]
	pub uploads:        upload::Uploads,
	/// The searches Google predicts for what is typed into browser blocks'
	/// address fields ([`browser::Predictions`]).
	#[cfg(native)]
	pub predictions:    browser::Predictions,
	/// The icons browser blocks' pages name, loaded for their tabs
	/// ([`favicons::Icons`]).
	#[cfg(native)]
	pub icons:          favicons::Icons,
	/// The in-app scanner for pairing codes ([`scan`]).
	#[cfg(native)]
	pub scan:           scan::Sheet,
	/// What the git blocks and the Files pane's git tabs share.
	pub git:            git::Git,
	/// Carly, the assistant: her pill, last answer and agent.
	pub carly:          carly::Carly,
	/// The window half of this machine's plugins ([`crate::plugins`]).
	pub plugins:        crate::plugins::Window,
	/// The remote hosts' plugin style sheets ([`plugins::sync_css`]).
	pub plugin_sheets:  plugins::Sheets,
	/// The fonts of `tern web serve`'s host a browser tab loads for the
	/// characters its own lack ([`crate::web::fonts`]).
	#[cfg(wasm)]
	pub web_fonts:      crate::web::fonts::Fonts,
	/// The browser page driving this document, rather than a daemon.
	#[cfg(wasm)]
	pub embed:          Option<crate::web::embed::State>,
	/// The session's private home ([`Session::private_home`]). The last field:
	/// it goes after everything above ended its programs.
	#[cfg(unix)]
	_home:              Option<Arc<stencil_login::home::Home>>,
}

/// The phone shell's views: its top bar and drawer, bottom sheet, agent
/// pill, split peek, terminal touch parts, software keys, Attention sheet
/// and lost-link word.
#[derive(Default)]
pub struct PhoneUi {
	/// The phone's Attention sheet and its quiet finish in sight.
	pub attention:   attention::Attention,
	/// The phone's word on a lost connection.
	pub link:        link::Link,
	/// The phone shell: its top bar and drawer.
	pub bar:         phone::Phone,
	/// The phone's bottom sheet, when one is open.
	pub sheet:       phone_sheet::PhoneSheet,
	/// The top bar's pill for an omp subagent on the phone.
	pub agent:       phone_agent::Pill,
	/// The phone's edit menu over a terminal's touch selection.
	pub term_select: term_select::State,
	/// The phone's running, exited and crashed terminal parts: the Stop
	/// pill, the confirm sheet, the crash bar.
	pub term_run:    term_run::TermRun,
	/// The phone's peek at a split tab's other panes.
	pub peek:        phone_peek::PhonePeek,
	/// The menu risen out of the phone's composer.
	pub rise:        phone_rise::Rise,
	/// The software keyboard on a touch client: what raises it, its key row.
	pub softkeys:    softkeys::SoftKeys,
}

/// What only a desktop window runs: updates, managed tools, Send to
/// cloud, pairing, session links, transfers, reports, the permissions
/// guide, the quick terminal and the desktop pet.
#[cfg(desktop)]
#[derive(Default)]
pub struct Desktop {
	/// The macOS permissions guide ([`permissions`]).
	#[cfg(target_os = "macos")]
	pub permissions:   permissions::View,
	/// The quick terminal's side of this window, when it is the quick
	/// terminal ([`quick`]).
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	pub quick:         Option<quick::Quick>,
	/// The desktop pet's setting as this window last saw it.
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	pub clawdi:        clawdi::Seen,
	/// Auto update: the updater, where it stands, the Restart pills.
	pub update:        update::View,
	/// The managers of omp, ovnfs and ABKit: where each stands.
	pub managed:       managed::Views,
	/// Send to cloud: the running job, the machines, the progress pills.
	pub cloud:         cloud::View,
	/// The Cloud environment… sheet, while it is open.
	pub cloud_env:     cloud_env::Sheet,
	/// The Connect from mobile sheet ([`pair`]).
	pub pair:          pair::Sheet,
	/// Session links being looked up in the daemon ([`session_link`]).
	pub session_links: session_link::Lookups,
	/// Files moved between this machine and a remote host ([`transfer`]).
	pub transfers:     transfer::Transfers,
	/// Report performance issue's recording and the Report issue dialog
	/// ([`report`]).
	pub report:        report::View,
}

/// Input under way: key sequences and taps, pastes waiting for the host,
/// the last press and the pane showing its composer to the host's text
/// system.
#[derive(Default)]
pub struct Input {
	/// The key sequence under way (tmux's prefix, then a key).
	pub sequence:   keys::Sequence,
	/// The modifier taps under way (⌘ twice asks Carly).
	pub taps:       keys::Taps,
	/// The ← taps omp's ←← is made of ([`surface::tray_keys`]).
	pub left_taps:  surface::LeftTaps,
	/// A clipboard paste waiting for the host
	/// ([`Doc::sync`](stencil_window::Doc::sync)).
	pub paste:      Option<Paste>,
	/// The pastes waiting for the host's own Paste, where only that one
	/// reads the clipboard (iOS, [`window`]'s `ask_paste`): until it is
	/// chosen, or the user does something else.
	pub paste_held: Option<HeldPaste>,
	/// Where the last pointer press landed (viewport px): where the host's
	/// Paste shows for a paste one of Tern's controls asked for, the finger
	/// that tapped the control having lifted by then.
	pub pressed_at: Option<stencil_ui::gfx::Vec2>,
	/// The pane whose grid's input field shows its composer to the host's
	/// text system ([`composer::publish`]).
	pub host_text:  Option<u64>,
}

/// When the window wakes: its tagged wake producers, the timers for held
/// synchronized updates and plugin timers, and output waiting to render.
#[derive(Default)]
pub struct ViewWakes {
	/// Pending wake producers, shared with callbacks installed on workers.
	woken:             Option<Woken>,
	/// When the timer re-polling for a held synchronized update fires, so one
	/// timer covers every pane's hold ([`Self::wake_for_sync`]).
	pub sync_wake:     Option<Instant>,
	/// Output a window wake parsed has yet to reach the views that show
	/// screens: they re-render once in the next frame's tick, however many
	/// wakes delivered output before it ([`Self::poll_deferred`]).
	pub screens_stale: bool,
	/// When the timer re-polling for the plugins' next timer fires
	/// ([`Self::wake_for_plugins`]).
	pub plugin_wake:   Option<Instant>,
	/// App time (ms) of the frame asked for the host halves' next timer on a
	/// headless session's clock ([`Self::tick_plugin_clock`]).
	#[cfg(desktop)]
	pub plugin_due:    Option<f64>,
}

/// The window's questions and offers about this machine's daemon.
#[cfg(native)]
#[derive(Default)]
pub struct DaemonPrompts {
	/// The question whether to replace a stale daemon is open
	/// ([`daemon::ask`]).
	pub asking:  bool,
	/// The outdated daemon was upgraded or its restart offered
	/// ([`daemon::offer`]).
	pub offered: bool,
	/// The card offering to restart a daemon whose code identity macOS
	/// privacy holds against its programs ([`daemon::renew`]).
	#[cfg(target_os = "macos")]
	pub renew:   daemon::Renew,
}

/// A wake producer [`Tern::poll_producers`] drains: the sources whose news
/// it consumes and what drains it.
struct Producer {
	/// The sources that wake it, any one of them enough; empty: every poll.
	wakes: &'static [Source],
	/// What drains it.
	poll:  fn(&mut Tern),
}

/// The service, file, host, account and agent producers in producer→consumer
/// order: a consumer comes after every producer whose results it reads.
const PRODUCERS: &[Producer] = &[
	#[cfg(wasm)]
	Producer { wakes: &[Source::WebFonts], poll: crate::web::fonts::land },
	#[cfg(wasm)]
	Producer { wakes: &[Source::WebEmbed], poll: crate::web::embed::poll },
	Producer { wakes: &[Source::Git], poll: poll_git_state },
	Producer { wakes: &[Source::Picker, Source::Browse], poll: picker::poll },
	Producer { wakes: &[Source::Browse], poll: crumbs::poll },
	Producer { wakes: &[Source::FileTree], poll: files::poll },
	Producer { wakes: &[Source::Palette, Source::Browse], poll: palette::poll },
	Producer { wakes: &[Source::Files], poll: file::poll },
	Producer { wakes: &[Source::Procs], poll: procs::poll },
	// A remote host's meters and widget cards' processes arrive as process
	// replies.
	Producer { wakes: &[Source::Widgets, Source::Procs], poll: widgets::poll },
	// The load the tab card shows arrives as process replies too.
	Producer { wakes: &[Source::Procs], poll: tabcard::poll },
	Producer { wakes: &[Source::Screen], poll: screen::poll },
	#[cfg(native)]
	Producer { wakes: &[Source::Scan], poll: scan::poll },
	Producer { wakes: &[Source::Git, Source::Files], poll: git::poll },
	Producer { wakes: &[Source::Sqlite, Source::Files], poll: sqlite::poll },
	// These views consume file-service handles after file::poll applied the
	// hub replies, as well as their own worker results.
	Producer { wakes: &[Source::Notebooks, Source::Files], poll: notebook::poll },
	Producer { wakes: &[Source::Files], poll: board::poll },
	Producer { wakes: &[Source::Canvases], poll: canvas::poll },
	Producer { wakes: &[Source::Profiles, Source::Files], poll: profiler::poll },
	Producer { wakes: &[Source::Disasm], poll: disasm::poll },
	Producer { wakes: &[Source::Termlinks, Source::Files], poll: termlinks::poll },
	#[cfg(native)]
	Producer { wakes: &[Source::Hosts], poll: hosts::poll },
	#[cfg(native)]
	Producer { wakes: &[Source::Open], poll: open::poll },
	#[cfg(desktop)]
	Producer { wakes: &[Source::Account], poll: account::poll },
	#[cfg(native)]
	Producer { wakes: &[Source::Picture], poll: picture::poll },
	#[cfg(desktop)]
	Producer { wakes: &[Source::Update], poll: update::poll },
	#[cfg(desktop)]
	Producer { wakes: &[Source::Managed], poll: managed::poll },
	// Signing in can start the Stencil keeper without a cloud reply.
	#[cfg(desktop)]
	Producer { wakes: &[Source::Cloud, Source::Account], poll: cloud::poll },
	#[cfg(desktop)]
	Producer { wakes: &[Source::CloudEnv], poll: cloud_env::poll },
	#[cfg(desktop)]
	Producer { wakes: &[Source::Pair], poll: pair::poll },
	#[cfg(desktop)]
	Producer { wakes: &[Source::SessionLinks], poll: session_link::poll },
	#[cfg(native)]
	Producer { wakes: &[Source::Upload], poll: poll_uploads },
	#[cfg(desktop)]
	Producer { wakes: &[Source::Recordings], poll: record::poll_uploads },
	#[cfg(desktop)]
	Producer { wakes: &[Source::Reports], poll: report::poll },
	#[cfg(native)]
	Producer { wakes: &[Source::Push], poll: push::poll },
	#[cfg(native)]
	Producer { wakes: &[Source::Predictions], poll: browser::poll },
	#[cfg(native)]
	Producer { wakes: &[Source::Icons], poll: favicons::poll },
	#[cfg(native)]
	Producer { wakes: &[], poll: crate::plugins::pending::poll },
	#[cfg(desktop)]
	Producer { wakes: &[Source::Workplane], poll: workplane::artifacts::poll },
	Producer { wakes: &[Source::Carly], poll: carly::poll_news },
	Producer { wakes: &[Source::Drafts], poll: draft::poll },
	Producer { wakes: &[Source::Pastes], poll: window::poll_pastes },
];

/// Re-renders when the session's git state changed: repositories it tracks
/// report status on their own workers.
fn poll_git_state(app: &mut Tern) {
	if app.session.poll_git() {
		app.render();
	}
}

/// Drains uploads and, on the desktop, transfers: both report on the
/// upload wake.
#[cfg(native)]
fn poll_uploads(app: &mut Tern) {
	upload::poll(app);
	#[cfg(desktop)]
	transfer::poll(app);
}

impl Tern {
	/// Whether this window is a chrome-free embedded terminal.
	pub const fn is_embed(&self) -> bool {
		#[cfg(wasm)]
		{
			self.embed.is_some()
		}
		#[cfg(not(wasm))]
		{
			false
		}
	}

	/// Whether this window is the quick terminal ([`quick`]; never off the
	/// desktop).
	pub const fn is_quick(&self) -> bool {
		#[cfg(any(target_os = "macos", target_os = "linux", windows))]
		return self.desktop.quick.is_some();
		#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
		false
	}

	/// Boots the document over `session`: design system, stylesheets, the
	/// shell and every view, then the first render.
	pub fn new(mut session: Session) -> Self {
		if session.ephemeral() {
			crate::i18n::init();
		} else {
			crate::i18n::init_locale(&session.settings.language);
		}
		let language = session.settings.language.clone();
		let locale_rev = stencil_i18n::revision();
		let last_locale = stencil_i18n::active_locale();
		session.set_plugin_locale(&last_locale);
		let mut ui = <Self as stencil_window::App>::new_ui();
		ui.sync_locale();
		ui.set_reversible_animations(&["dockFace"]);
		stencil_kit::install(&mut ui, &[&stencil_theme_geist::GEIST, &stencil_shell::PRODUCT]);
		stencil_kit::add_sheets(&mut ui, stencil_markdown_view::SHEETS);
		stencil_termview::add_symbols(&mut ui.fonts);
		// Standalone figure exports can precede the first mounted diagram.
		stencil_diagram_view::adopt_fonts(&ui.fonts);
		stencil_kit::add_sheets(&mut ui, &[stencil_termview::SHEET]);
		stencil_kit::add_sheets(&mut ui, stencil_surface::SHEETS);
		stencil_kit::add_sheets(&mut ui, SHEETS);
		stencil_kit::add_sheets(&mut ui, stencil_editor::SHEETS);
		// The renderer builds the power-off's pipeline with the first frame,
		// not with the first power-off.
		power_off::filter();
		let git = git::Git::default();
		#[cfg(unix)]
		let home = session.private_home();
		let native_prompt_seen = session.settings.native_prompt;
		let mut app = Self {
			ui,
			session,
			locale_rev,
			last_locale,
			language,
			theme: Theme::Light,
			dark: false,
			regions: Regions::default(),
			tabbar: tabbar::Tabbar::default(),
			dock: dock::Dock::default(),
			tabcard: tabcard::TabCard::default(),
			widgets: widgets::Widgets::default(),
			lights: None,
			backdrop: None,
			home_indicator: 0.0,
			status_bar: 0.0,
			#[cfg(target_os = "ios")]
			overscan: 0.0,
			stage: stage::Stage::default(),
			palette: palette::Palette::default(),
			find: find::Find::default(),
			menus: menus::Menus::default(),
			input: Input::default(),
			quit: false,
			#[cfg(native)]
			script: world::Script::default(),
			system: stencil_system::System::default(),
			picker: picker::Picker::default(),
			agents_seen: Vec::new(),
			complete: complete::Complete::default(),
			crumbs: crumbs::Crumbs::default(),
			vtabs: vtabs::Vtabs::default(),
			sidebar: sidebar::Sidebar::default(),
			pane_drag: panedrag::PaneDrag::default(),
			tab_drag: tabdrag::TabDrag::default(),
			theme_picker: theme_picker::ThemePicker::default(),
			glass: glass::Hud::default(),
			tint: None,
			overlay: None,
			inbox: inbox::Inbox::default(),
			banners: banners::Banners::default(),
			notices: notices::Notices::default(),
			#[cfg(native)]
			push: push::View::default(),
			#[cfg(native)]
			received: received::Received::default(),
			recorder: record::Recorder::default(),
			phone_ui: PhoneUi::default(),
			peek: peek::Peek::default(),
			park: park::View::default(),
			thumbs: thumbs::Thumbs::default(),
			faces: deck::Faces::default(),
			tabswipe: tabswipe::TabSwipe::default(),
			history: term_history::History::default(),
			launch: window::Launch::default(),
			wakes: ViewWakes::default(),
			sessions: sessions::Sessions::default(),
			hosts: hosts::Hosts::default(),
			prefs: prefs::Prefs::default(),
			tree: files::TreeView::default(),
			bar: stencil_window::Menus::default(),
			secure: secure::Secure::default(),
			csd: stencil_chrome::controls::WindowControls::default(),
			zoom: zoom::Zoom::default(),
			pip: pip::Pips::default(),
			glimpse: glimpse::Glimpses::default(),
			summon: summon::Summons::default(),
			needs: Box::default(),
			draft: draft::DraftEditor::default(),
			pastes: window::Pastes::default(),
			files: file::Files::default(),
			procs: procs::Procs::default(),
			sqlite: sqlite::Sqlite::default(),
			notebooks: notebook::Notebooks::default(),
			boards: board::Boards::default(),
			canvases: canvas::Canvases::default(),
			screen_hold: screen::WindowHold::default(),
			profiles: profiler::Profiles::default(),
			disasm: disasm::DisasmManager::default(),
			quicklook: quicklook::QuickLook::default(),
			lightbox: lightbox::Lightbox::default(),
			annotator: annotate::Annotator::default(),
			surface_media: surface_media::SurfaceMedia::default(),
			surface_reads: surface_read::SurfaceReads::default(),
			#[cfg(native)]
			plays: surface::Plays::default(),
			#[cfg(native)]
			replays: replay::Replays::default(),
			runs: runs::Runs::default(),
			automation: automation::Automation::default(),
			#[cfg(native)]
			opens: open::Opens::default(),
			links: termlinks::TermLinks::default(),
			asks: ask::Asks::default(),
			close_window: false,
			native_prompt_seen,
			#[cfg(native)]
			daemon_ux: DaemonPrompts::default(),
			#[cfg(native)]
			hangs: hangs::Hangs::default(),
			whats_new: None,
			account: account::View::default(),
			#[cfg(desktop)]
			desktop: Desktop::default(),
			picture: picture::Picture::default(),
			windows: windows::Window::default(),
			#[cfg(native)]
			uploads: upload::Uploads::default(),
			#[cfg(native)]
			predictions: browser::Predictions::default(),
			#[cfg(native)]
			icons: favicons::Icons::default(),
			#[cfg(native)]
			scan: scan::Sheet::default(),
			git,
			carly: carly::Carly::default(),
			#[cfg(native)]
			plugins: crate::plugins::Window::default(),
			#[cfg(wasm)]
			plugins: crate::plugins::Window,
			plugin_sheets: plugins::Sheets::default(),
			#[cfg(wasm)]
			web_fonts: crate::web::fonts::Fonts::default(),
			#[cfg(wasm)]
			embed: None,
			#[cfg(unix)]
			_home: home,
		};
		#[cfg(native)]
		app.session.enable_open_routes();
		// Browser blocks draw the pages they showed before at once; headless
		// sessions leave no files and keep none.
		#[cfg(desktop)]
		if !app.session.ephemeral() {
			page_stills::install(&mut app.ui);
		}
		// After the app's sheets (plugin CSS cascades over them), before the
		// keymap is first applied (it layers the plugins' binds).
		crate::plugins::load(&mut app);
		shell::mount(&mut app);
		picker::mount(&mut app);
		complete::mount(&mut app);
		crumbs::mount(&mut app);
		panedrag::mount(&mut app);
		theme_picker::mount(&mut app);
		glass::mount(&mut app);
		banners::mount(&mut app);
		needs::mount(&mut app);
		notices::mount(&mut app);
		peek::mount(&mut app);
		park::mount(&mut app);
		tabswipe::mount(&mut app);
		softkeys::mount(&mut app);
		zoom::mount(&mut app);
		pip::mount(&mut app);
		glimpse::mount(&mut app);
		summon::mount(&mut app);
		draft::mount(&mut app);
		sessions::mount(&mut app);
		hosts::mount(&mut app);
		prefs::mount(&mut app);
		#[cfg(desktop)]
		update::mount(&mut app);
		#[cfg(desktop)]
		cloud::mount(&mut app);
		git::mount(&mut app);
		carly::mount(&mut app);
		link::mount(&mut app);
		app.render();
		app
	}

	/// Picks and saves the interface language, applying even in a headless run.
	pub fn set_language(&mut self, language: stencil_i18n::LanguagePref) {
		if self.session.settings.language != language {
			self.session.settings.language = language;
			self.session.save_settings();
		}
		self.apply_language();
		self.render();
	}

	/// Applies a changed setting without clearing an unrelated harness override.
	fn apply_language(&mut self) {
		self.language = self.session.settings.language.clone();
		let locale = stencil_i18n::apply_preference(&self.language);
		if self.session.ephemeral() || stencil_i18n::pinned().is_some() {
			stencil_i18n::set_harness_locale(Some(locale));
		}
	}

	/// Re-renders every view from the session and shows queued toasts and
	/// clipboard writes; waits a frame while the power-off captures the
	/// last one ([`power_off::hold`]).
	pub fn render(&mut self) {
		let _span = tracing::trace_span!("view_render").entered();
		#[cfg(any(target_os = "macos", target_os = "linux", windows))]
		clawdi::changed(self);
		// Blocks closed since: what scripts did with them goes.
		automation::forget_gone(self);
		// Before the power-off: closing the session shown powers the window
		// off. The quick terminal keeps its sessions: it hides with a fresh
		// shell in an emptied one (`quick::refill`).
		if !self.is_quick() {
			self.session.close_empty_spaces();
		}
		if power_off::hold(self) {
			return;
		}
		self.wakes.screens_stale = false;
		if !self.render_host_and_theme() {
			return;
		}
		self.render_chrome_layout();
		self.render_stage();
		self.render_chrome_details();
		self.render_overlays_and_effects();
	}

	/// Sets the host config and the appearance the settings and the system
	/// select, syncs the plugin CSS and applies the phone shell. Returns false
	/// if the locale hook already performed the render.
	fn render_host_and_theme(&mut self) -> bool {
		if self.language != self.session.settings.language {
			self.apply_language();
		}
		if stencil_i18n::revision() != self.locale_rev {
			stencil_window::Doc::locale_changed(self);
			return false;
		}
		let settings = &self.session.settings;
		let host = stencil_ui::HostConfig {
			prefs: stencil_ui::HostPrefs {
				rubber_band:   settings.overscroll,
				finger_swipes: !self.is_embed() && settings.three_finger_swipes,
				smooth_scroll: settings.smooth_scroll,
				wheel_scale:   settings.wheel_scale(),
				middle_paste:  settings.middle_paste.pref(),
				pc_keys:       settings.keyboard() == stencil_termview::Keyboard::Swapped,
			},
			..*self.ui.host_config()
		};
		self.ui.set_host_config(host);
		self.apply_text_snap();
		self.apply_theme(true);
		plugins::sync_css(self);
		phone::apply(self);
		true
	}

	/// Syncs the chrome's layout views (shell, zoom, pickers, tabs, sidebar,
	/// sessions, picture, hosts).
	fn render_chrome_layout(&mut self) {
		shell::sync(self);
		zoom::sync(self);
		picker::sync_style(self);
		vtabs::sync(self);
		sidebar::sync(self);
		sessions::sync(self);
		picture::sync(self);
		hosts::sync(self);
	}

	/// Syncs what waits on you, the summoned panes, the stage, the secure
	/// keyboard entry and the window controls.
	fn render_stage(&mut self) {
		let native = self.session.settings.native_prompt;
		if self.native_prompt_seen && !native {
			native_prompt::exit_raw_bridges(self);
		}
		self.native_prompt_seen = native;
		self.needs.model.sync(&self.session, self.ui.now);
		summon::sync(self);
		stage::sync(self);
		secure::sync(self);
		// After the stage's files marked the window edited.
		csd::sync(self);
	}

	/// Syncs the chrome's detail views after the stage: the tab bar once (tab
	/// details, the Find tool's pressed state and the widget bar see closed
	/// panes and updated grid state in this render), then the drag, phone and
	/// block views.
	fn render_chrome_details(&mut self) {
		tabbar::sync(self);
		tabdrag::sync(self);
		phone::sync(self);
		phone_sheet::sync(self);
		phone_peek::sync(self);
		softkeys::sync(self);
		term_run::sync(self);
		git::sync(self);
		prefs::sync(self);
		files::sync(self);
	}

	/// Syncs the overlays, effects, toasts and clipboard writes and publishes
	/// the session.
	fn render_overlays_and_effects(&mut self) {
		peek::sync(self);
		park::sync(self);
		find::sync(self);
		palette::sync(self);
		// Before the badge counts what the banners still hold.
		needs::sync(self);
		banners::sync(self);
		inbox::sync(self);
		notices::sync(self);
		#[cfg(native)]
		push::sync(self);
		#[cfg(native)]
		received::sync(self);
		attention::sync(self);
		link::sync(self);
		complete::sync(self);
		crumbs::sync(self);
		file::send::note_focus(self);
		account::sync(self);
		#[cfg(desktop)]
		update::sync(self);
		#[cfg(desktop)]
		cloud::sync(self);
		carly::configure(self);
		#[cfg(native)]
		daemon::offer(self);
		#[cfg(target_os = "macos")]
		daemon::renew(self);
		#[cfg(desktop)]
		self.session.toast_repo_notes();
		for toast in self.session.out.take_toasts() {
			match toast.pane {
				// The pane's banner or summoned card says it already.
				Some(id) if banners::shows(self, id) || summon::holds(self, id) => {},
				Some(id) => stencil_kit::toast_click(
					&mut self.ui,
					toast.level,
					&toast.text,
					&toast.sub,
					move |app: &mut Self| {
						app.session.focus(id);
						app.render();
					},
				),
				None => stencil_kit::toast_level(&mut self.ui, toast.level, &toast.text, &toast.sub),
			}
		}
		if let Some(clip) = self.session.out.take_clipboard() {
			copy(self, clip);
		}
		if let Some(text) = self.session.out.take_primary() {
			self.ui.set_primary_selection(text);
		}
		ask::sync(self);
		#[cfg(native)]
		open::sync(self);
		self.session.publish();
	}

	/// Pastes `text` into pane `pane` at its cursor (bracketed when its
	/// program asked; the clipboard's other `flavors` offered to one that
	/// reads pastes itself) and brings the pane's view back to the live end,
	/// as typing does ([`stencil_termview::Grid::show_input`]).
	pub fn paste_into(&mut self, pane: u64, text: &str, flavors: Vec<(String, Vec<u8>)>) {
		stencil_termview::release_held(self, pane);
		native_prompt::sending(self, pane);
		self.session.submitting(pane, text.as_bytes());
		composer::send_kept(self, pane);
		// What a paste does to the composer is the program's to tell.
		composer::sent(self, pane, stencil_surface::EditSent::Other);
		self.session.paste_into(pane, text, flavors);
		if let Some(GridMut { ui, grid, term: Some(term) }) = self.grid(pane) {
			grid.show_input(ui, term);
		}
	}

	/// Polls every module for input and timers; output alone re-syncs only
	/// the views that show screens ([`Self::render_screens`]).
	pub fn poll(&mut self) {
		let _ = self.poll_then(Sources::all(), Self::render_screens);
	}

	/// [`Self::poll`] after feeding a pane bytes no poll sees (text and cursor
	/// moves): re-syncs the screens unless the poll already rendered them.
	#[cfg(native)]
	pub(super) fn poll_and_render_screens(&mut self) {
		if !self.poll_then(Sources::all(), Self::render_screens) {
			self.render_screens();
		}
	}

	/// Gives a view-owned job its own source, retaining headless session wakes.
	fn source_wake(&self, source: Source) -> stencil_thread::Wake {
		self
			.wakes
			.woken
			.as_ref()
			.map_or_else(|| self.session.waker_for(source), |woken| woken.tagged(source))
	}

	/// Drains woken producers and shared consumers, deferring screen-only
	/// renders until the next frame ([`Self::render_stale_screens`]).
	/// Untagged refreshes retain a full poll.
	pub fn poll_deferred(&mut self) {
		let sources = self
			.wakes
			.woken
			.as_ref()
			.map_or(Sources::all(), Woken::take);
		self.poll_then(sources, |app| app.wakes.screens_stale = true);
	}

	/// Re-renders the screens' views when output left them stale.
	pub fn render_stale_screens(&mut self) {
		if std::mem::take(&mut self.wakes.screens_stale) {
			self.render_screens();
		}
	}

	/// Drains selected producers and cross-fed consumers in dependency order;
	/// true when the session's changes rendered (in full or the screens).
	fn poll_then(&mut self, sources: Sources, screens: fn(&mut Self)) -> bool {
		let _span = tracing::trace_span!("view_poll").entered();
		self.poll_producers(sources);
		let rendered = self.poll_session_and_find(sources, screens);
		self.poll_shared_and_tail(sources);
		rendered
	}

	/// Drains the [`PRODUCERS`] the woken `sources` select, in table order.
	fn poll_producers(&mut self, sources: Sources) {
		for producer in PRODUCERS {
			if producer.wakes.is_empty() || producer.wakes.iter().any(|&source| sources.has(source)) {
				(producer.poll)(self);
			}
		}
	}

	/// Drains shell runs, background scrollback search results and the session,
	/// re-syncing screens once when any changed without a full render; true
	/// when either ran.
	fn poll_session_and_find(&mut self, sources: Sources, screens: fn(&mut Self)) -> bool {
		let mut changed = false;
		let mut rendered = false;
		if sources.has(Source::Runs) {
			changed |= runs::poll(self);
		}
		if sources.has(Source::Find) {
			changed |= find::poll(self);
		}
		if sources.has(Source::Session) {
			// Out of sight the platform stops frames, but wakes still poll.
			self.session.set_window_shown(!self.ui.occluded());
			let polled = self.session.poll();
			// An agent that drew may have written: its sheet's card and
			// tiles follow.
			if polled != Polled::Nothing {
				workplane::heard(self);
			}
			// Hosts whose daemon came back hand it to their block sessions
			// before anything renders them.
			reconnect::poll(self);
			// A recording that started, paused, filled or ended shows on its
			// pane; a clip that came back goes up.
			let polled = if record::poll(self) {
				Polled::State
			} else {
				polled
			};
			match polled {
				Polled::State => {
					self.render();
					changed = false;
					rendered = true;
				},
				Polled::Screens => changed = true,
				Polled::Nothing => {},
			}
		}
		if changed {
			screens(self);
			rendered = true;
		}
		rendered
	}

	/// Drains shared cross-producer consumers and the common window tail.
	fn poll_shared_and_tail(
		&mut self,
		#[cfg_attr(not(desktop), expect(unused_variables, reason = "only desktop polls by source"))]
		sources: Sources,
	) {
		// Shared checks consume state changed by any producer. Carly's agent
		// traffic is source-gated above; her tool waits can depend on PTYs,
		// browser scripts or files and must see every drain.
		carly::poll_shared(self);
		// In-pane ? Ask sessions stream frames on their own reader threads.
		native_prompt::poll(self);
		// Read git objects have landed before media resolves their handles.
		surface_media::poll(self);
		surface_read::poll(self);
		// Files remote hosts' pages asked for go out to their hubs.
		#[cfg(native)]
		file::served::poll(self);
		// A password prompt's start or end may be all a wake brings.
		secure::sync(self);
		plugins::effects(self);
		#[cfg(desktop)]
		if sources.has(Source::Prefs) {
			prefs::poll(self);
		}
		match self.session.out.take_window_reload() {
			Some(plugin) if !plugin.is_empty() => crate::plugins::reload_one(self, &plugin),
			Some(_) => crate::plugins::reload(self),
			None => {},
		}
		let auto_updates = self.session.out.take_auto_updates();
		#[cfg(desktop)]
		for host in auto_updates {
			hosts::update::auto(self, host);
		}
		#[cfg(not(desktop))]
		let _ = auto_updates;
		// `tern restart`: Restart Tern.
		#[cfg(desktop)]
		if self.session.out.take_relaunch() {
			update::relaunch(self);
		}
		// The sessions were stopped at the tray or with `tern daemon stop`:
		// Quit Tern, which keeps them.
		#[cfg(any(target_os = "macos", target_os = "linux", windows))]
		if self.session.out.take_quit() {
			self.quit = true;
		}
		#[cfg(any(target_os = "macos", target_os = "linux", windows))]
		for what in self.session.out.take_shows() {
			windows::tray_asked(self, what);
		}
		self.wake_for_sync();
		automation::run(self);
		if let Some(due) = crate::plugins::poll(self) {
			self.wake_for_plugins(due);
		}
	}

	/// Schedules a poll for when the plugins' earliest timer is due (one
	/// timer at a time, moved earlier when a sooner one appears).
	fn wake_for_plugins(&mut self, due: Instant) {
		let now = Instant::now();
		if self.wakes.plugin_wake.is_some_and(|w| w > now && w <= due) {
			return;
		}
		self.wakes.plugin_wake = Some(due);
		let ms = due.saturating_duration_since(now).as_secs_f64() * 1000.0 + 1.0;
		self.ui.after(ms, |app: &mut Self| app.poll());
	}

	/// Moves a headless session's plugin clock to app time `now_ms` (the
	/// host halves' timers due by then run on their workers, which the frame
	/// waits for: [`crate::session::Session::plugin_clock_work`]), and asks
	/// for a frame when the next one comes due, so a session idling between
	/// commands fires it too. Nothing in a window, whose plugins run on real
	/// time.
	#[cfg(desktop)]
	pub(crate) fn tick_plugin_clock(&mut self, now_ms: f64) {
		let Some(due) = self.session.tick_plugin_clock(now_ms) else {
			return;
		};
		if self
			.wakes
			.plugin_due
			.is_some_and(|at| at > now_ms && at <= due)
		{
			return;
		}
		self.wakes.plugin_due = Some(due);
		// Its frame moves the clock to the timer: nothing more to do then.
		self.ui.after(due - now_ms, |_: &mut Self| {});
	}

	/// Schedules a poll for when the earliest held synchronized update times
	/// out: a program that never ends its block would otherwise freeze its
	/// pane until some unrelated wake.
	fn wake_for_sync(&mut self) {
		let Some(due) = self.session.sync_deadline() else {
			return;
		};
		let now = Instant::now();
		if self.wakes.sync_wake.is_some_and(|w| w > now && w <= due) {
			return;
		}
		self.wakes.sync_wake = Some(due);
		let ms = due.saturating_duration_since(now).as_secs_f64() * 1000.0 + 1.0;
		self.ui.after(ms, |app: &mut Self| app.poll());
	}

	/// Re-syncs the views that read panes' screens after output that
	/// changed nothing else: the stage's grids, then the line counts and
	/// sizes the widget bar, the pane rows and the tabs show, previews in
	/// tab peek and parked panes, and find's matches. The rest of the chrome,
	/// the theme and the published structure depend on the session's state
	/// alone.
	fn render_screens(&mut self) {
		let _span = tracing::trace_span!("screens").entered();
		#[cfg(any(target_os = "macos", target_os = "linux", windows))]
		clawdi::changed(self);
		if power_off::hold(self) {
			return;
		}
		self.wakes.screens_stale = false;
		stage::sync(self);
		tabbar::sync(self);
		tabdrag::sync(self);
		phone::sync(self);
		peek::screens_changed(self);
		park::screens_changed(self);
		find::sync(self);
		// A chat turning attachments on lists it among where shared
		// pictures can go.
		#[cfg(native)]
		received::sync(self);
	}

	/// The appearance the settings and the system select: which of the dark
	/// and light theme choices applies ([`crate::session::Session::theme`]).
	pub const fn wanted_theme(&self) -> Theme {
		match self.session.settings.theme {
			ThemePref::Light => Theme::Light,
			ThemePref::Dark => Theme::Dark,
			ThemePref::System => {
				if self.dark {
					Theme::Dark
				} else {
					Theme::Light
				}
			},
		}
	}

	/// Whether the dark theme choice applies.
	pub const fn dark_slot(&self) -> bool {
		matches!(self.wanted_theme(), Theme::Dark)
	}

	/// Snaps every glyph in the window to whole pixels while
	/// [`crate::settings::Settings::snap_text`] is on: `-stencil-text-snap`
	/// on the root, which elements inherit unless CSS sets their own.
	fn apply_text_snap(&mut self) {
		let snap = self.session.settings.snap_text;
		let root = self.ui.root();
		let mut style = self.ui.style(root);
		if snap {
			style.set(Property::StencilTextSnap, Keyword::Pixel);
		} else {
			style.clear(Property::StencilTextSnap);
		}
	}

	/// Shows the theme a preview picked ([`theme_picker::shown`]) without
	/// re-rendering the views, which draw from the appearance: only a
	/// preview that turns it renders them all ([`Self::render`]). With
	/// `fade`, the whole window cross-fades to it ([`Self::apply_theme`]).
	pub fn show_theme(&mut self, fade: bool) {
		if self.apply_theme(fade) {
			self.render();
		}
	}

	/// Whether the shown theme ([`theme_picker::shown`]) differs from the
	/// colors or the appearance the window wears.
	fn theme_differs(&mut self) -> bool {
		theme_picker::catalog(self);
		let shown = theme_picker::shown(self);
		self.session.themes.get(shown).is_some_and(|chosen| {
			let theme = if chosen.dark {
				Theme::Dark
			} else {
				Theme::Light
			};
			self.tint != Some(chosen.variant)
				|| self.overlay != chosen.sheet
				|| theme != self.theme
				|| Theme::current(&self.ui) != theme
				|| self.ui.preferences().dark != self.dark_slot()
		})
	}

	/// Sets `data-theme` to the shown theme's own appearance (the picker's
	/// preview, else the preferences gallery's, else the choice for the
	/// wanted appearance), and re-tints the window and the programs when
	/// the shown colors changed. True when the appearance turned.
	///
	/// The document's color scheme (`prefers-color-scheme`, `light-dark()`)
	/// follows the wanted appearance here, with the theme's tokens, rather
	/// than when the system's changes (the window's `preferences` keeps the
	/// scheme the document has): scheme, `data-theme` and tokens
	/// land in one pass, so a flip restyles each element once and the
	/// cross-fade's capture shows the old appearance whole.
	///
	/// With `fade`, once tinted, nothing changes in this frame: the window's
	/// next paint is captured and the change lands after it, the whole
	/// window (chrome and content alike) cross-fading from that capture
	/// ([`stencil_effects::screen::play_then`]). No element transitions its
	/// colors: a flip restyles once.
	pub(crate) fn apply_theme(&mut self, fade: bool) -> bool {
		if fade && self.tint.is_some() && self.theme_differs() {
			// One capture covers every change asked for before it lands:
			// the change applies whatever the shown theme is by then.
			if !stencil_effects::screen::capture_pending(&self.ui) {
				stencil_effects::screen::play_then(
					&mut self.ui,
					stencil_effects::screen::ScreenTransition::FADE,
					|app: &mut Self| app.show_theme(false),
				);
			}
			return false;
		}
		theme_picker::catalog(self);
		let shown = theme_picker::shown(self);
		let Some(chosen) = self.session.themes.get(shown) else {
			return false;
		};
		let (variant, sheet, theme) = (
			chosen.variant,
			chosen.sheet.clone(),
			if chosen.dark {
				Theme::Dark
			} else {
				Theme::Light
			},
		);
		let mut turned = theme != self.theme || Theme::current(&self.ui) != theme;
		if turned {
			self.theme = theme;
			theme.apply(&mut self.ui);
			git::theme_changed(self);
		}
		let scheme = self.dark_slot();
		if self.ui.preferences().dark != scheme {
			let preferences = self.ui.preferences();
			self
				.ui
				.set_preferences(stencil_ui::Preferences { dark: scheme, ..preferences });
			turned = true;
		}
		if self.tint != Some(variant) || self.overlay != sheet {
			self.tint = Some(variant);
			theme_picker::tint(self, &variant, sheet.as_deref());
			self.overlay = sheet;
			self.session.set_colors(crate::profile::theme(&variant));
		}
		self.session.set_surface_view(theme == Theme::Dark);
		stage::sync_profiles(self);
		turned
	}
}

impl HasUi for Tern {
	fn ui(&mut self) -> &mut Ui<Self> {
		&mut self.ui
	}
}

impl TermHost for Tern {
	fn grid(&mut self, id: u64) -> Option<GridMut<'_, Self>> {
		let Self { ui, session, stage, .. } = self;
		let grid = stage.grid_mut(id)?;
		let term = session.term_or_mirror_mut(id);
		Some(GridMut { ui, grid, term })
	}

	/// A tmux pane mirror's overlay grid opens its host pane's menu.
	fn grid_menu(&mut self, id: u64, mut menu: GridMenu) {
		let id = self.session.mirror_host(id).unwrap_or(id);
		if term_blocks::sha_menu(self, id, menu.x, menu.y) {
			return;
		}
		let copy = stencil_surface::EditOp::Command(stencil_ui::EditCommand::Copy);
		menu.selected = menu.selected || composer::accepts(self, copy);
		menus::pane_menu(self, id, menu);
	}

	fn grid_keeps(&self, press: &stencil_ui::KeyPress) -> bool {
		transcript::takes(self, press)
			|| composer::takes(self, press)
			|| native_prompt::takes(self, press)
			|| keys::kept(self, press)
			|| keys::closes_popover(self, press)
			|| surface::leaves_agent(self, press)
			// A chat's web page has the keyboard: no key is the program's.
			|| surface::web_focused(self)
	}

	fn grid_pages(&self, id: u64) -> bool {
		let term = self.session.pane(id).and_then(|p| p.term.as_ref());
		term
			.zip(self.stage.surfaces(id))
			.is_some_and(|(term, views)| views.pages(&self.ui, term))
	}

	/// While its pane's agent starts ([`composer::holds`]) or its shell
	/// prepares a native prompt ([`native_prompt::holds`]).
	fn grid_holds(&mut self, id: u64, input: stencil_termview::Sending<'_>) -> bool {
		composer::holds(self, id, input) || native_prompt::holds(self, id)
	}

	fn grid_text(&mut self, _id: u64, text: &str) -> bool {
		// Nor is text, while a chat's web page has the keyboard.
		surface::web_focused(self) || extrakeys::text(self, text) || composer::insert(self, text)
	}

	fn grid_sending(&mut self, id: u64, input: stencil_termview::Sending<'_>) {
		native_prompt::sending(self, id);
		match input {
			stencil_termview::Sending::Key(stencil_term::Key::Enter, _) => {
				self.session.submitting(id, b"\r");
			},
			stencil_termview::Sending::Text(text) | stencil_termview::Sending::Paste(text) => {
				self.session.submitting(id, text.as_bytes());
			},
			stencil_termview::Sending::Key(..) => {},
		}
		summon::sending(self, id, input);
		composer::send_kept(self, id);
		composer::sending(self, id, input);
	}

	fn grid_select(&mut self, id: u64, anchor: usize, focus: usize) -> bool {
		composer::select(self, id, anchor, focus)
	}

	/// Through kitty's `paste_actions` ([`ask::paste`]).
	fn grid_paste(&mut self, id: u64, text: &str) {
		ask::paste(self, id, text, Vec::new());
	}

	fn grid_typed(&mut self, id: u64) {
		tabbar::typed(self);
		summon::typed(self);
		pip::typed(self, id);
		park::dodge(self);
	}

	/// A `file://` link, or a target that is a path (`./README.md`,
	/// `docs/a.md:12`, `~/x`: relative to the pane's directory), opens the
	/// file in a file block (⌥: beside, else the default place; a host that
	/// is not this machine resolves to the pane's host), a folder on this
	/// machine in the Files pane; a path that is not there on this machine
	/// is a toast naming it. A web link opens
	/// where [`crate::settings::Settings::link_target`] says (⌥: the other
	/// place), anything else through the window's system integration (a
	/// failure becomes a toast). Surface links (`surface::Ask::Open`) open
	/// here too. Plugins' `tern.route.link` handlers decide first
	/// ([`routed_link`]), and their `tern.route.open` handlers see the
	/// files.
	fn open_url(&mut self, id: u64, url: &str, mods: stencil_ui::Modifiers) {
		// A link in a tmux pane mirror's overlay opens from its host pane.
		let id = self.session.mirror_host(id).unwrap_or(id);
		if self.is_embed() || !routed_link(self, id, url, mods) {
			follow_link(self, id, url, mods, true);
		}
	}

	/// Readies the server of a web link the pointer rests on, when a click
	/// would open it in a browser block ([`browser::warm_link`]).
	fn link_rested(&mut self, id: u64, url: &str) {
		if self.is_embed() {
			return;
		}
		let id = self.session.mirror_host(id).unwrap_or(id);
		browser::warm_link(self, id, url);
	}

	/// [`Self::open_url`] once [`ask::hyperlink`] allows it.
	fn open_hyperlink(&mut self, id: u64, url: &str, mods: stencil_ui::Modifiers) {
		let link = url.to_owned();
		ask::hyperlink(self, url, move |app| app.open_url(id, &link, mods));
	}

	fn plain_links(&self) -> bool {
		self.session.settings.link_click == LinkClick::Click
	}

	/// omp's subagent view goes up to the subagent's parent, as its crumb
	/// (or, under the main session, its `esc main` pill) does.
	fn grid_back(&mut self, id: u64) {
		let Self { session, stage, .. } = self;
		let Some(term) = session.term_or_mirror_mut(id) else {
			return;
		};
		let Some(surface) = term.screen().surfaces().live() else {
			return;
		};
		let Some(view) = stage.surfaces_mut(id).and_then(|(_, v)| v.live_mut(term)) else {
			return;
		};
		if view.back(surface) {
			self.render();
		}
	}

	/// Copy on select, when the setting asks for it.
	fn grid_selected(&mut self, id: u64) {
		if self.session.settings.copy_on_select {
			keys::copy(self, id);
		}
	}

	/// A command's whole output, past what the scrollback keeps, opens in
	/// the default editor ([`commands::open_output`]).
	fn grid_output(&mut self, id: u64, text: String) {
		commands::open_output(self, id, text);
	}

	/// A finger selects cells with handles on the phone shell.
	fn touch_select(&self) -> bool {
		phone::on(self)
	}

	/// A long press on a path or URL [`termlinks`] recognizes lifts its
	/// preview ([`path_preview::hold`]) rather than selecting the word.
	fn grid_hold(&mut self, id: u64, x: f32, y: f32) -> bool {
		path_preview::hold(self, id, x, y)
	}

	/// The phone's edit menu and haptics ([`term_select::event`]).
	fn grid_touch_select(&mut self, id: u64, what: TouchSelect) {
		term_select::event(self, id, what);
	}

	/// A touch control over the cells did its thing ([`term_blocks::control`]).
	fn grid_control(&mut self, _id: u64, control: stencil_termview::Control) {
		term_blocks::control(self, control);
	}

	/// The phone's turn-rail scrubber: an impact as it grabs, a tick per
	/// turn crossed.
	fn grid_scrubbed(&mut self, _id: u64, scrub: stencil_termview::Scrub) {
		touch::haptic(self, match scrub {
			stencil_termview::Scrub::Grab => touch::Haptic::Light,
			stencil_termview::Scrub::Turn => touch::Haptic::Selection,
		});
	}
}

/// Runs what the plugins' `tern.route.link` handlers decide for link `url`
/// clicked in pane `id` with `mods` held: a plugin block (beside the pane
/// with ⌥), another URL (handled built-in, routes not asked again), a path
/// (opened in a file block on the pane's host), or nothing more. False when
/// no handler decided, so the caller's own handling runs.
pub(crate) fn routed_link(app: &mut Tern, id: u64, url: &str, mods: stencil_ui::Modifiers) -> bool {
	use crate::plugins::{Decision, LinkRequest, Mods};
	let link = LinkRequest {
		url:  url.to_owned(),
		pane: app.session.pane(id).map(|p| p.id),
		mods: Mods { cmd: mods.primary, alt: mods.alt, shift: mods.shift, ctrl: mods.secondary },
	};
	let how = if mods.alt {
		file::Where::Beside
	} else {
		file::Where::Default
	};
	match crate::plugins::route_link(app, &link) {
		None => return false,
		Some(Decision::Handled) => {},
		Some(Decision::Url(url)) => follow_link(app, id, &url, mods, false),
		Some(Decision::Path { path, how: named }) => {
			let host = crate::session::hosts::host_of(id);
			let how = named
				.and_then(|h| crate::plugins::how(&h, app.session.focus_id()))
				.unwrap_or(how);
			let file = file::FileRef { host, path: std::path::PathBuf::from(path) };
			file::open(app, file::Open::new(file, how));
		},
		Some(Decision::Block { kind, args }) => {
			let (host, cwd) = match app.session.pane(id) {
				Some(pane) => (crate::session::hosts::host_of(id), Some(pane.dir.path.clone())),
				None => (app.session.current_host(), None),
			};
			if cwd.is_some() {
				app.session.focus(id);
			}
			app.session.routed_plugin_block(host, &kind, args, cwd, how);
		},
	}
	app.render();
	true
}

/// The built-in handling of link `url` in pane `id` with `mods` held
/// ([`TermHost::open_url`]): an in-page `#fragment` the pane's Markdown
/// heading it names ([`reveal_heading`]), a file in a file block
/// (`routes`: through the plugins' `tern.route.open` handlers first), a
/// folder in the Files pane, a web link in a browser block or the browser,
/// anything else but a [`plugin_scheme`] through the system.
pub(crate) fn follow_link(
	app: &mut Tern,
	id: u64,
	url: &str,
	mods: stencil_ui::Modifiers,
	routes: bool,
) {
	if url.starts_with('#') {
		if !reveal_heading(app, id, url) {
			tracing::debug!(fragment = url, "no heading the link names in the pane");
		}
		return;
	}
	#[cfg(wasm)]
	if app.is_embed() {
		crate::web::embed::open_url(app, url);
		return;
	}
	let host = crate::session::hosts::host_of(id);
	let (target, written) = match file::file_url(url, host, file::pane_dir(app, id)) {
		Some(target) => (Some(target), false),
		None => (file::link_path(app, id, url), true),
	};
	if let Some((path, line, col)) = target {
		if written && crate::session::hosts::on_this_machine(host) && !path.exists() {
			app.session.out.toast(crate::session::Toast {
				level: stencil_kit::ToastLevel::Error,
				text:  stencil_i18n::tr!("core.view.file_not_found").into_owned(),
				sub:   path.display().to_string(),
				pane:  Some(id),
			});
			app.render();
			return;
		}
		app.session.focus(id);
		#[cfg(native)]
		if host == crate::session::hosts::LOCAL && path.is_dir() {
			files::open_dir(app, &file::FileRef { host, path });
			return;
		}
		let how = if mods.alt {
			file::Where::Beside
		} else {
			file::Where::Default
		};
		let open = file::Open { file: file::FileRef { host, path }, line, col, how };
		if routes {
			file::open_from(app, open, crate::plugins::Origin::Link);
		} else if file::open_web_page(app, &open).is_none() {
			file::open(app, open);
		}
		return;
	}
	let in_tern = app.session.settings.link_target == LinkTarget::Tern;
	if browser::is_web(url) && in_tern != mods.alt {
		app.session.focus(id);
		browser::open(app, url);
	} else if plugin_scheme(url) {
		tracing::info!(url, "no plugin claimed the link; dropped");
	} else {
		app.system.open_url(url);
	}
}

/// Scrolls pane `id` to the Markdown heading link fragment `fragment`
/// names ([`heading_in`]: an agent chat's, a plugin view's, any `.md` view
/// it draws). False when the pane shows none.
pub(crate) fn reveal_heading(app: &mut Tern, id: u64, fragment: &str) -> bool {
	let Some(heading) = app
		.stage
		.pane_root(id)
		.and_then(|pane| heading_in(&app.ui, pane, fragment))
	else {
		return false;
	};
	app.ui
		.scroll_into_view(heading, stencil_ui::ScrollBlock::Start);
	true
}

/// The heading of a Markdown view under `root` link fragment `fragment`
/// names, anchored as GitHub anchors headings ([`stencil_markdown::anchor`]:
/// each view's repeated headings numbered `-1`, `-2`, …): the first that
/// matches, in document order.
fn heading_in<A: 'static>(ui: &Ui<A>, root: NodeId, fragment: &str) -> Option<NodeId> {
	use stencil_markdown::anchor::{self, Slugger};
	let want = anchor::fragment(fragment);
	let headings = ui.query_all(".md [data-anchor]").ok()?;
	// Each view numbers its own repeats.
	let mut views: Vec<(NodeId, Slugger)> = Vec::new();
	headings.into_iter().find(|&h| {
		if !ui.inclusive_ancestors(h).any(|n| n == root) {
			return false;
		}
		let Some(slug) = ui
			.attr(h, "data-anchor")
			.and_then(|v| v.text())
			.map(std::borrow::Cow::into_owned)
		else {
			return false;
		};
		let Some(view) = ui.closest(h, ".md") else {
			return false;
		};
		let at = if let Some(at) = views.iter().position(|(v, _)| *v == view) {
			at
		} else {
			views.push((view, Slugger::default()));
			views.len() - 1
		};
		views[at].1.unique(&slug) == want
	})
}

/// `url` is in one of Tern's plugin schemes (`tern-<plugin>:`), which no
/// other application handles: one no plugin claims is dropped, not handed
/// to the system.
fn plugin_scheme(url: &str) -> bool {
	url.split_once(':').is_some_and(|(scheme, _)| {
		scheme.len() > "tern-".len()
			&& scheme
				.get(.."tern-".len())
				.is_some_and(|s| s.eq_ignore_ascii_case("tern-"))
			&& scheme
				.bytes()
				.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
	})
}

#[cfg(test)]
mod tests;
