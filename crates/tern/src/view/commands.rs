//! Every app command: its label, icon, keymap name and shortcut, and what
//! it does.
//!
//! The keyboard (`keys`), the palette and the menus all run commands
//! through [`Command::run`].
//!
//! The shortcut shown is the command's first chord in the keymap
//! (`keymap`): the user's where `settings.json` binds one, else the
//! preset's, else Tern's default (a ⌘ chord on Apple keyboards, kitty's
//! Ctrl+Shift one on PCs).

use stencil_surface::Chat;
use stencil_tern_icons::Icon;
use stencil_ui::Shortcut;

use super::{Tern, find, hosts, keymap, menus, palette, picker, prefs, theme_picker, vtabs};
use crate::{
	layout::{Axis, Corner, Dir},
	session::Scroll,
	settings::{
		self, BlockKind, Headings, Layout, PaneHeaders, TabOrientation, ThemePref,
		prompt::Part as PromptPart,
	},
	widgets::Look,
};

/// One-step font size change (px).
const FONT_STEP: u16 = 1;

/// Tern's documentation site (`docs/book.toml` publishes it there).
pub const DOCS_URL: &str = "https://docs.stencil.so/tern/";

/// An app command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
	/// Open a tab in the focused pane's directory.
	NewTab,
	/// Open another window with sessions of its own, kept apart from this
	/// window's by the session daemon ([`super::windows`]).
	NewWindow,
	/// The quick terminal: keep its focused terminal as a tab of the main
	/// window, its program running on ([`super::quick::keep`]).
	KeepQuick,
	/// Show Carly, the assistant, with the keys in her field; hide her when
	/// she shows ([`super::carly`]).
	Carly,
	/// Start a new conversation with Carly (she saves what matters from the
	/// last one first).
	CarlyNewConversation,
	/// Open Carly's scheduled tasks in Settings.
	CarlyTasks,
	/// Open a Carly block beside the focused one: the conversation with
	/// Carly as a chat ([`super::carly::block`]).
	NewCarlyBlock,
	/// Open the palette's session switcher.
	SwitchSession,
	/// Create a session with a random name and switch to it.
	NewSession,
	/// Rename the current session.
	RenameSession,
	/// Lock (or unlock) the current session against closing
	/// ([`super::guard`]).
	LockSession,
	/// Close the current session and end its programs.
	CloseSession,
	/// Move the current session up in the switcher (and the vertical tab
	/// list), among its host's sessions.
	MoveSessionUp,
	/// Move the current session down in the switcher (and the vertical tab
	/// list), among its host's sessions.
	MoveSessionDown,
	/// Fold every session's group in the vertical tab list.
	CollapseAllSessions,
	/// Unfold every session's group in the vertical tab list.
	ExpandAllSessions,
	/// Open a shell block beside the focused one.
	NewShellBlock,
	/// Open an agent block beside the focused one.
	NewAgentBlock,
	/// Open a blank browser block beside the focused one, its address field
	/// focused.
	NewBrowserBlock,
	/// Open a task-manager block (the machine's processes, Activity Monitor
	/// style) beside the focused one.
	NewTaskManagerBlock,
	/// Profile the process selected in the focused task-manager block: a
	/// profile block beside it samples its call stacks into a flame graph
	/// ([`super::profiler`]).
	ProfileProcess,
	/// Open a screen block beside the focused one: the display of the
	/// machine the current session runs on, live, with control
	/// ([`super::screen`]).
	NewScreenBlock,
	/// Stop the focused screen block controlling its host (view only): the
	/// way out when that host is this machine, whose input comes back to the
	/// block ([`super::screen::release_control`]).
	ReleaseScreen,
	/// Open a git block on the focused pane's checkout beside it
	/// ([`super::git`]).
	NewGitBlock,
	/// Review the focused pane's checkout's changes over the tab, or close
	/// the review showing (the Branch widget's click,
	/// [`super::git::review`]).
	ReviewChanges,
	/// Create a SQLite database (a save dialog) and open it in a SQLite
	/// block.
	NewDatabase,
	/// Open an in-memory SQLite database in a SQLite block.
	NewMemoryDatabase,
	/// Open a SQLite database (or DB4S project) file in a SQLite block.
	OpenDatabase,
	/// Open a SQLite database file read-only.
	OpenDatabaseReadOnly,
	/// The recently opened databases, to open one.
	OpenRecentDatabase,
	/// Open a new, unsaved Jupyter notebook (`Untitled.ipynb`, … in the
	/// focused pane's folder) in a notebook block; Save asks where to write it.
	NewNotebook,
	/// Open a Jupyter notebook (`.ipynb`) in a notebook block.
	OpenNotebook,
	/// Open the focused pane's project's task file (`TODO.md`, …; created
	/// with the first change) in a board block beside it ([`super::board`]).
	NewBoardBlock,
	/// Open a Markdown file in a board block.
	OpenBoard,
	/// Open the focused Markdown file block's file in a board block beside
	/// it.
	OpenAsBoard,
	/// Open a new, empty canvas in a block beside the focused pane, on its
	/// host ([`super::canvas`]).
	NewCanvasBlock,
	/// Open a canvas file (`.stx`) in a new canvas block.
	OpenCanvas,
	/// Open the focused pane's selected address (else a blank page) in a
	/// browser block beside it.
	OpenUrlInSplit,
	/// Focus the focused browser block's address field.
	FocusAddress,
	/// Open the focused browser block's Web Inspector (Edge's `DevTools` on
	/// Windows).
	InspectPage,
	/// Split the focused pane side by side.
	SplitRight,
	/// Split the focused pane stacked.
	SplitDown,
	/// Close the focused pane, or the window when no tab is open.
	ClosePane,
	/// Close the active tab (with the tabs picked with it,
	/// [`super::tabbar::picked`]), or the window when no tab is open.
	CloseTab,
	/// Reopen the tab closed last, where it was
	/// ([`crate::session::Session::reopen_closed_tab`]).
	ReopenClosedTab,
	/// Zoom the focused pane or restore it.
	Zoom,
	/// Even out the active tab's splits.
	Equalize,
	/// Focus the next pane.
	NextPane,
	/// Focus the previous pane.
	PrevPane,
	/// Activate the next tab.
	NextTab,
	/// Activate the previous tab.
	PrevTab,
	/// Activate the next tab across sessions: past a session's last tab,
	/// the next session's first.
	NextTabAcross,
	/// Activate the previous tab across sessions.
	PrevTabAcross,
	/// Move the active tab right.
	MoveTabRight,
	/// Move the active tab left.
	MoveTabLeft,
	/// Rename the active tab.
	Rename,
	/// Copy the focused pane's selection.
	Copy,
	/// Select all of the focused terminal's text: its composer's, else its
	/// scrollback and screen.
	SelectAll,
	/// Paste the clipboard into the focused pane.
	Paste,
	/// Paste the focused pane's selection into it.
	PasteSelection,
	/// Find in the focused pane's scrollback.
	Find,
	/// Scroll one line up.
	LineUp,
	/// Scroll one line down.
	LineDown,
	/// Scroll a page up.
	PageUp,
	/// Scroll a page down.
	PageDown,
	/// Scroll to the oldest line.
	ScrollTop,
	/// Scroll back to the live screen.
	ScrollBottom,
	/// Scroll to the previous prompt.
	PromptUp,
	/// Scroll to the next prompt.
	PromptDown,
	/// Scroll a chat (omp's) to the start of the reply above the view: a
	/// long one read from its end goes back to its start.
	ReplyStart,
	/// Write the focused pane's scrollback to a file and open it.
	OpenScrollback,
	/// Fold or unfold the long command output nearest the focused pane's
	/// view.
	FoldOutput,
	/// Clear the focused pane's screen and scrollback.
	Clear,
	/// Restart the focused pane's shell.
	Restart,
	/// Larger text.
	FontUp,
	/// Smaller text.
	FontDown,
	/// Default text size.
	FontReset,
	/// Open the theme picker (live preview).
	Theme,
	/// Open the glass HUD on its opacity slider (live).
	Opacity,
	/// Open the glass HUD on its blur slider (live).
	Blur,
	/// Follow the system appearance, or keep light or dark.
	Appearance(ThemePref),
	/// Copy selections as soon as they are made, or not.
	CopyOnSelect,
	/// Cycle automatic contrast correction: light themes, always, off.
	Contrast,
	/// Let programs (omp) draw native surfaces, or keep them to cells.
	NativeSurfaces,
	/// Surface Markdown headings: annotated, sized, or (`None`) the chat
	/// style's.
	SurfaceHeadings(Option<Headings>),
	/// Surface edits: inline or split.
	SurfaceDiffs,
	/// Fold runs of tool calls and thoughts in chat transcripts, or show them.
	SurfaceFold,
	/// Hold omp's thoughts open without their heads, or let them fold.
	ExpandThoughts,
	/// omp's composer: plain text or Markdown.
	ComposerText,
	/// Draw chat transcripts in this style.
	Chat(Chat),
	/// Draw shells' prompts natively in shells started from now on, or leave
	/// them to the shells.
	NativePrompt,
	/// Open Settings at the Prompt section to pick the native prompt's style.
	PromptStyle,
	/// Move this part of the native prompt's design to its next option.
	PromptPart(PromptPart),
	/// Open Settings at the native prompt's segment designer.
	PromptSegments,
	/// Collapse past native prompts to their prompt character, or keep a dim
	/// copy of each bar.
	PromptCollapse,
	/// Switch to the next layout.
	NextLayout,
	/// Switch to this layout.
	Layout(Layout),
	/// Open `settings.json`.
	OpenConfig,
	/// Re-read `settings.json`.
	ReloadConfig,
	/// Reload every host's plugins and the window's.
	ReloadPlugins,
	/// Write a snapshot of Tern's live state into the log folder, then open
	/// the folder in Files and the snapshot in a block.
	OpenLogs,
	/// Open Tern's state folder (session daemon state, hot-exit journals,
	/// crash log) in Files.
	OpenAppData,
	/// Quit Tern.
	Quit,
	/// Quit and start Tern again; panes keep running in the session daemon.
	RestartTern,
	/// Open (or close) the needs-attention inbox.
	Inbox,
	/// Clear every needs-attention entry.
	ClearInbox,
	/// Peek at the current session's tabs (or back).
	Peek,
	/// Mission Control: every block of every tab of every session (or back).
	MissionControl,
	/// Park the focused pane in the session's deck (`super::park`).
	ParkPane,
	/// Open the parked panes’ hand on the first card at the left; open,
	/// deal the selected card into the current tab.
	ParkedPanes,
	/// Switch the tab list between the top and the side.
	ToggleTabOrientation,
	/// Put the tab list along the top or down the side.
	Tabs(TabOrientation),
	/// Hide the vertical tab column to a strip at the window's edge, or show
	/// it again ([`super::sidebar::toggle`]).
	Sidebar,
	/// Show the tab shown before this one (again: back).
	ShowPreviousTab,
	/// Name the active tab after its panes' programs.
	TidyTabTitle,
	/// Copy a link that comes back to the active tab's omp chat later
	/// (`session_link`).
	CopySessionLink,
	/// Move keyboard focus to the tab list (its active tab).
	FocusTabs,
	/// When panes wear their headers.
	PaneHeaders(PaneHeaders),
	/// Put the widget bar away, keeping its widgets, or show it again
	/// ([`super::widgets::toggle`]).
	WidgetBar,
	/// Arrange, restyle, add and remove the widget bar's widgets.
	EditWidgets,
	/// How the widget bar sets its widgets apart.
	WidgetLook(Look),
	/// Pick the layout, material and density with a live preview.
	InterfaceStyle,
	/// Open a tab in a directory browsed from the focused pane's.
	GotoDirectory,
	/// Type a path picked from the focused pane's directory at its cursor.
	InsertPath,
	/// Show or hide the Files pane.
	Files,
	/// Focus the Files pane (showing it), or back to the focused block.
	FocusFiles,
	/// Reveal the active editor block's file in Files.
	RevealActiveFile,
	/// Reveal the focused block's directory in Files.
	RevealCwd,
	/// Pin the Files root to this tab, or follow the focused block again.
	FilesPin,
	/// Pick a folder and pin it as the Files root.
	OpenFolder,
	/// Upload files of this machine into the remote Files tree's folder.
	FilesUpload,
	/// Download the remote Files tree's selection to this machine.
	FilesDownload,
	/// Filter Files by path.
	FilesFilter,
	/// Collapse every folder in Files.
	FilesCollapseAll,
	/// Show or hide dotfiles in Files.
	FilesToggleHidden,
	/// Move the focused pane past its neighbor that way.
	MovePane(Dir),
	/// Move the focused pane into another tab.
	MovePaneToTab,
	/// Move the focused pane into a new tab of another session.
	MovePaneToSession,
	/// Move the focused pane into a new tab of another window (or a new
	/// one).
	MovePaneToWindow,
	/// Move the active tab, whole, to another window (or a new one).
	MoveTabToWindow,
	/// Pop the focused split pane out as a picture in picture, or return
	/// the focused picture in picture to a split.
	Pip,
	/// Dock the focused picture in picture beside its owner that way.
	PipDock(Dir),
	/// Move the focused picture in picture to a corner of its owner.
	PipCorner(Corner),
	/// Hide every picture in picture of the tab against its edge, or show
	/// them again.
	PipStashAll,
	/// Float the focused block over another block.
	PipOver,
	/// Open a blank browser block floating over the focused one.
	NewBrowserPip,
	/// Open the focused pane's selected address in a picture in picture.
	OpenUrlInPip,
	/// Open the palette's host switcher (the Hosts scope).
	SwitchHost,
	/// Pick which of the current remote host's windows this window shows.
	SwitchHostWindow,
	/// Connect to a remote host (address or a tailnet peer).
	AddRemoteHost,
	/// Show a QR code the phone's camera scans to connect to this machine.
	ConnectMobile,
	/// Pick a host to open a new session on.
	NewSessionOnHost,
	/// Pick a remote host to disconnect from.
	DisconnectHost,
	/// Pick a saved host that is not connected to forget.
	ForgetHost,
	/// Pick a remote host running an older Tern to update.
	UpdateRemoteHost,
	/// Send the active tab — its checkouts, panes and omp conversations — to a
	/// cloud machine and open it there.
	SendToCloud,
	/// Return the cloud tab and its conversations to this computer.
	BringBackFromCloud,
	/// Edit the focused checkout's cloud environment: the setup its machines
	/// start ready from ([`super::cloud_env`]).
	CloudEnvironment,
	/// Have omp draft the focused checkout's cloud environment on a fresh
	/// machine while you watch ([`crate::cloud::discover`]).
	SetUpCloudEnvironment,
	/// Open the preferences page (Settings…).
	Preferences,
	/// Put Clawdi, the desktop pet, on the desktop or take it away
	/// (`view::clawdi`).
	Clawdi,
	/// Show or hide the frames-per-second meter.
	Fps,
	/// Open or close the developer tools on this window (the runtime's
	/// devtools, `stencil_devtools`, bound here so the keys can be rebound or
	/// unbound).
	Devtools,
	/// Copy (and save) the window rendered offscreen on a backdrop of the
	/// theme's colors.
	Screenshot,
	/// List the commands alone (the palette's Commands scope, VS Code's
	/// Show All Commands).
	ShowCommands,
	/// Open a file (the palette's Files scope).
	OpenFile,
	/// Find text in the focused pane's project (the palette's Search scope).
	SearchProject,
	/// Open a new note (Markdown kept with the session) beside the
	/// focused block.
	NewNote,
	/// Show the current session's note (created the first time) beside
	/// the focused block; every tab of the session reaches it.
	SessionNote,
	/// Show the focused block's note (created the first time) beside it.
	PaneNote,
	/// Bring back the note closed last, while its Undo toast is up.
	ReopenNote,
	/// Save the focused file block.
	Save,
	/// Save the focused file block under another name.
	SaveAs,
	/// Drop the focused file block's unsaved changes.
	Revert,
	/// Markdown: switch between rendered and source.
	ToggleSource,
	/// Go to a line of the focused file block.
	GoToLine,
	/// Wrap long lines in files of this kind, or not.
	ToggleWrap,
	/// Go to the focused file's next git change (wrapping).
	NextChange,
	/// Go to the focused file's previous git change (wrapping).
	PrevChange,
	/// Fold every foldable range of the focused file block.
	FoldAll,
	/// Unfold everything in the focused file block.
	UnfoldAll,
	/// Reopen the focused file in another encoding.
	ReopenWithEncoding,
	/// Convert the focused file's line endings.
	LineEndings,
	/// Browse the focused file's folder from its location's crumbs, as a
	/// click on its name does.
	BrowseFolder,
	/// Show the focused file in Finder (the platform's file manager).
	RevealFile,
	/// Open the focused file in its default app.
	OpenFileOutside,
	/// Copy the focused file's path.
	CopyFilePath,
	/// Paste the focused file block's selection, with its path and lines,
	/// into an agent block's prompt without sending it
	/// ([`super::file::send`]).
	SendSelectionToAgent,
	/// Sign in to a Stencil account: the browser opens and the sign-in card
	/// waits for it.
	SignIn,
	/// Sign out of the Stencil account.
	SignOut,
	/// Ask the build service for a newer Tern now (desktop windows that
	/// update: `super::update`).
	CheckForUpdates,
	/// Open the release notes of every version up to this one, newest first,
	/// as a note (the What's new an update opens once, in full).
	ReleaseNotes,
	/// Open the macOS permissions guide: what Tern, and so the programs it
	/// runs, may do in Privacy & Security ([`super::permissions`]).
	MacosPermissions,
	/// Open Tern's documentation site ([`DOCS_URL`]) in the browser.
	Help,
	/// Install the downloaded build and start it (offered while one is
	/// pending).
	RestartToUpdate,
	/// Restart this machine's session daemon as this build's (whenever this
	/// window is attached to one it can restart: `super::daemon`).
	RestartSessionDaemon,
	/// Have Tern install omp, keep it up to date and put it on `PATH`
	/// (`super::managed`; offered until Tern manages it).
	InstallOmp,
	/// Ask build.stencil.so for a newer omp now (while Tern manages it).
	CheckOmpUpdates,
	/// Stop managing omp: remove Tern's omp, its link or `Path` entry.
	StopManagingOmp,
	/// Have Tern install ovnfs, keep it up to date and put it on `PATH`
	/// (`super::managed`; offered until Tern manages it).
	InstallOvnfs,
	/// Ask build.stencil.so for a newer ovnfs now (while Tern manages it).
	CheckOvnfsUpdates,
	/// Stop managing ovnfs: remove Tern's ovnfs, its link or `Path` entry.
	StopManagingOvnfs,
	/// Have Tern install ABKit, keep it up to date and link it at
	/// `~/.o2/lib/abkit` (`super::managed`; offered until Tern manages it).
	InstallAbkit,
	/// Ask build.stencil.so for a newer ABKit now (while Tern manages it).
	CheckAbkitUpdates,
	/// Stop managing ABKit: remove Tern's link and its versions nothing runs.
	StopManagingAbkit,
}

impl Command {
	/// Palette order.
	pub const ALL: [Self; 240] = [
		Self::NewTab,
		Self::NewWindow,
		Self::KeepQuick,
		Self::Carly,
		Self::CarlyNewConversation,
		Self::CarlyTasks,
		Self::NewCarlyBlock,
		Self::SwitchSession,
		Self::NewSession,
		Self::RenameSession,
		Self::LockSession,
		Self::CloseSession,
		Self::MoveSessionUp,
		Self::MoveSessionDown,
		Self::CollapseAllSessions,
		Self::ExpandAllSessions,
		Self::SwitchHost,
		Self::SwitchHostWindow,
		Self::AddRemoteHost,
		Self::ConnectMobile,
		Self::NewSessionOnHost,
		Self::DisconnectHost,
		Self::ForgetHost,
		Self::UpdateRemoteHost,
		Self::SendToCloud,
		Self::BringBackFromCloud,
		Self::CloudEnvironment,
		Self::SetUpCloudEnvironment,
		Self::NewShellBlock,
		Self::NewAgentBlock,
		Self::NewBrowserBlock,
		Self::OpenUrlInSplit,
		Self::NewBrowserPip,
		Self::OpenUrlInPip,
		Self::NewTaskManagerBlock,
		Self::ProfileProcess,
		Self::NewScreenBlock,
		Self::ReleaseScreen,
		Self::NewGitBlock,
		Self::ReviewChanges,
		Self::NewDatabase,
		Self::NewMemoryDatabase,
		Self::OpenDatabase,
		Self::OpenDatabaseReadOnly,
		Self::OpenRecentDatabase,
		Self::NewNotebook,
		Self::OpenNotebook,
		Self::NewBoardBlock,
		Self::OpenBoard,
		Self::OpenAsBoard,
		Self::NewCanvasBlock,
		Self::OpenCanvas,
		Self::FocusAddress,
		Self::InspectPage,
		Self::SplitRight,
		Self::SplitDown,
		Self::Zoom,
		Self::Equalize,
		Self::NextPane,
		Self::PrevPane,
		Self::NextTab,
		Self::PrevTab,
		Self::NextTabAcross,
		Self::PrevTabAcross,
		Self::MoveTabRight,
		Self::MoveTabLeft,
		Self::Peek,
		Self::MissionControl,
		Self::ParkPane,
		Self::ParkedPanes,
		Self::Find,
		Self::Copy,
		Self::SelectAll,
		Self::Paste,
		Self::PasteSelection,
		Self::PromptUp,
		Self::PromptDown,
		Self::ReplyStart,
		Self::LineUp,
		Self::LineDown,
		Self::PageUp,
		Self::PageDown,
		Self::ScrollTop,
		Self::ScrollBottom,
		Self::OpenScrollback,
		Self::FoldOutput,
		Self::Clear,
		Self::Restart,
		Self::Rename,
		Self::FontUp,
		Self::FontDown,
		Self::FontReset,
		Self::Theme,
		Self::Opacity,
		Self::Blur,
		Self::Appearance(ThemePref::System),
		Self::Appearance(ThemePref::Light),
		Self::Appearance(ThemePref::Dark),
		Self::CopyOnSelect,
		Self::Contrast,
		Self::NativeSurfaces,
		Self::SurfaceHeadings(None),
		Self::SurfaceHeadings(Some(Headings::Annotated)),
		Self::SurfaceHeadings(Some(Headings::Sized)),
		Self::SurfaceDiffs,
		Self::SurfaceFold,
		Self::ExpandThoughts,
		Self::ComposerText,
		Self::Chat(Chat::Reader),
		Self::Chat(Chat::Spine),
		Self::Chat(Chat::Console),
		Self::NativePrompt,
		Self::PromptStyle,
		Self::PromptPart(PromptPart::Palette),
		Self::PromptPart(PromptPart::Fill),
		Self::PromptPart(PromptPart::Shape),
		Self::PromptPart(PromptPart::Frame),
		Self::PromptPart(PromptPart::LineEnd),
		Self::PromptPart(PromptPart::Gap),
		Self::PromptPart(PromptPart::Char),
		Self::PromptPart(PromptPart::Separator),
		Self::PromptPart(PromptPart::Git),
		Self::PromptPart(PromptPart::Dir),
		Self::PromptPart(PromptPart::Icons),
		Self::PromptPart(PromptPart::Clock),
		Self::PromptSegments,
		Self::PromptCollapse,
		Self::NextLayout,
		Self::Layout(Layout::Rail),
		Self::Layout(Layout::Float),
		Self::Layout(Layout::Tiles),
		Self::Layout(Layout::Studio),
		Self::Preferences,
		Self::Clawdi,
		Self::OpenConfig,
		Self::ReloadConfig,
		Self::ReloadPlugins,
		Self::OpenLogs,
		Self::OpenAppData,
		Self::ClosePane,
		Self::CloseTab,
		Self::ReopenClosedTab,
		Self::Quit,
		Self::RestartTern,
		Self::Inbox,
		Self::ClearInbox,
		Self::ShowPreviousTab,
		Self::TidyTabTitle,
		Self::CopySessionLink,
		Self::FocusTabs,
		Self::GotoDirectory,
		Self::InsertPath,
		Self::Files,
		Self::FocusFiles,
		Self::RevealActiveFile,
		Self::RevealCwd,
		Self::FilesPin,
		Self::OpenFolder,
		Self::FilesUpload,
		Self::FilesDownload,
		Self::FilesFilter,
		Self::FilesCollapseAll,
		Self::FilesToggleHidden,
		Self::MovePane(Dir::Left),
		Self::MovePane(Dir::Right),
		Self::MovePane(Dir::Up),
		Self::MovePane(Dir::Down),
		Self::MovePaneToTab,
		Self::MovePaneToSession,
		Self::MovePaneToWindow,
		Self::MoveTabToWindow,
		Self::Pip,
		Self::PipOver,
		Self::PipStashAll,
		Self::PipDock(Dir::Left),
		Self::PipDock(Dir::Right),
		Self::PipDock(Dir::Up),
		Self::PipDock(Dir::Down),
		Self::PipCorner(Corner::TopLeft),
		Self::PipCorner(Corner::TopRight),
		Self::PipCorner(Corner::BottomLeft),
		Self::PipCorner(Corner::BottomRight),
		Self::ToggleTabOrientation,
		Self::Tabs(TabOrientation::Horizontal),
		Self::Tabs(TabOrientation::Vertical),
		Self::Sidebar,
		Self::PaneHeaders(PaneHeaders::Never),
		Self::PaneHeaders(PaneHeaders::Split),
		Self::PaneHeaders(PaneHeaders::Always),
		Self::WidgetBar,
		Self::EditWidgets,
		Self::WidgetLook(Look::Plain),
		Self::WidgetLook(Look::Pills),
		Self::WidgetLook(Look::Outline),
		Self::WidgetLook(Look::Divided),
		Self::InterfaceStyle,
		Self::Screenshot,
		Self::Fps,
		Self::Devtools,
		Self::ShowCommands,
		Self::OpenFile,
		Self::SearchProject,
		Self::NewNote,
		Self::SessionNote,
		Self::PaneNote,
		Self::ReopenNote,
		Self::Save,
		Self::SaveAs,
		Self::Revert,
		Self::ToggleSource,
		Self::GoToLine,
		Self::ToggleWrap,
		Self::NextChange,
		Self::PrevChange,
		Self::FoldAll,
		Self::UnfoldAll,
		Self::ReopenWithEncoding,
		Self::LineEndings,
		Self::BrowseFolder,
		Self::RevealFile,
		Self::OpenFileOutside,
		Self::CopyFilePath,
		Self::SendSelectionToAgent,
		Self::SignIn,
		Self::SignOut,
		Self::CheckForUpdates,
		Self::ReleaseNotes,
		Self::MacosPermissions,
		Self::Help,
		Self::RestartToUpdate,
		Self::RestartSessionDaemon,
		Self::InstallOmp,
		Self::CheckOmpUpdates,
		Self::StopManagingOmp,
		Self::InstallOvnfs,
		Self::CheckOvnfsUpdates,
		Self::StopManagingOvnfs,
		Self::InstallAbkit,
		Self::CheckAbkitUpdates,
		Self::StopManagingAbkit,
	];

	/// Palette label.
	pub const fn label(self) -> &'static str {
		match self {
			Self::NewTab => "New tab",
			Self::NewWindow => "New window",
			Self::KeepQuick => "Keep as a tab in the main window",
			Self::Carly => "Ask Carly…",
			Self::CarlyNewConversation => "Carly: New conversation",
			Self::CarlyTasks => "Carly: Scheduled tasks",
			Self::NewCarlyBlock => "New Carly block",
			Self::SwitchSession => "Switch session…",
			Self::NewSession => "New session",
			Self::RenameSession => "Rename session…",
			Self::LockSession => "Lock session",
			Self::CloseSession => "Close session",
			Self::MoveSessionUp => "Move session up",
			Self::MoveSessionDown => "Move session down",
			Self::CollapseAllSessions => "Collapse all sessions",
			Self::ExpandAllSessions => "Expand all sessions",
			Self::NewShellBlock => "New shell block",
			Self::NewAgentBlock => "New agent block",
			Self::NewBrowserBlock => "New browser block…",
			Self::NewTaskManagerBlock => "New task-manager block",
			Self::ProfileProcess => "Profile process",
			Self::NewScreenBlock => "New screen block",
			Self::ReleaseScreen => "Stop controlling the screen",
			Self::NewGitBlock => "New git block",
			Self::ReviewChanges => "Review changes",
			Self::NewDatabase => "New database…",
			Self::NewMemoryDatabase => "New in-memory database",
			Self::OpenDatabase => "Open database…",
			Self::OpenDatabaseReadOnly => "Open database read-only…",
			Self::OpenRecentDatabase => "Open recent database",
			Self::NewNotebook => "New notebook",
			Self::OpenNotebook => "Open notebook…",
			Self::NewBoardBlock => "New board block",
			Self::OpenBoard => "Open board…",
			Self::OpenAsBoard => "Open as board",
			Self::NewCanvasBlock => "New canvas block",
			Self::OpenCanvas => "Open canvas file…",
			Self::OpenUrlInSplit => "Open URL in split",
			Self::FocusAddress => "Focus address field",
			Self::InspectPage => "Inspect page",
			Self::SplitRight => "Split right",
			Self::SplitDown => "Split down",
			Self::ClosePane => "Close block",
			Self::CloseTab => "Close tab",
			Self::ReopenClosedTab => "Reopen closed tab",
			Self::Zoom => "Zoom block",
			Self::Equalize => "Even out splits",
			Self::NextPane => "Next block",
			Self::PrevPane => "Previous block",
			Self::NextTab => "Next tab",
			Self::PrevTab => "Previous tab",
			Self::NextTabAcross => "Next tab across sessions",
			Self::PrevTabAcross => "Previous tab across sessions",
			Self::MoveTabRight => "Move tab right",
			Self::MoveTabLeft => "Move tab left",
			Self::Rename => "Rename tab…",
			Self::Copy => "Copy",
			Self::SelectAll => "Select all",
			Self::Paste => "Paste",
			Self::PasteSelection => "Paste selection",
			Self::Find => "Find in scrollback",
			Self::LineUp => "Scroll up a line",
			Self::LineDown => "Scroll down a line",
			Self::PageUp => "Scroll up a page",
			Self::PageDown => "Scroll down a page",
			Self::ScrollTop => "Scroll to top",
			Self::ScrollBottom => "Scroll to bottom",
			Self::PromptUp => "Jump to previous prompt",
			Self::PromptDown => "Jump to next prompt",
			Self::ReplyStart => "Jump to start of reply",
			Self::OpenScrollback => "Open scrollback in editor",
			Self::FoldOutput => "Fold or unfold long output",
			Self::Clear => "Clear screen and scrollback",
			Self::Restart => "Restart shell",
			Self::FontUp => "Increase font size",
			Self::FontDown => "Decrease font size",
			Self::FontReset => "Reset font size",
			Self::Theme => "Change theme…",
			Self::Opacity => "Change opacity…",
			Self::Blur => "Change blur…",
			Self::Appearance(ThemePref::System) => "System appearance",
			Self::Appearance(ThemePref::Light) => "Light appearance",
			Self::Appearance(ThemePref::Dark) => "Dark appearance",
			Self::CopyOnSelect => "Copy on select",
			Self::Contrast => "Automatic contrast correction",
			Self::NativeSurfaces => "Native program surfaces",
			Self::SurfaceHeadings(None) => "Markdown headings: Automatic",
			Self::SurfaceHeadings(Some(Headings::Annotated)) => "Markdown headings: Annotated",
			Self::SurfaceHeadings(Some(Headings::Sized)) => "Markdown headings: Sized",
			Self::SurfaceDiffs => "Edits: inline or split",
			Self::SurfaceFold => "Fold tool calls",
			Self::ExpandThoughts => "Expand thoughts",
			Self::ComposerText => "Composer: plain text or Markdown",
			Self::Chat(Chat::Reader) => "Chat style: Reader",
			Self::Chat(Chat::Spine) => "Chat style: Spine",
			Self::Chat(Chat::Console) => "Chat style: Console",
			Self::NativePrompt => "Native prompt",
			Self::PromptStyle => "Prompt style…",
			Self::PromptPart(PromptPart::Palette) => "Prompt: next colors",
			Self::PromptPart(PromptPart::Fill) => "Prompt: next fill",
			Self::PromptPart(PromptPart::Shape) => "Prompt: next shape",
			Self::PromptPart(PromptPart::Frame) => "Prompt: next frame",
			Self::PromptPart(PromptPart::LineEnd) => "Prompt: frame line end on or off",
			Self::PromptPart(PromptPart::Gap) => "Prompt: next gap",
			Self::PromptPart(PromptPart::Char) => "Prompt: next prompt character",
			Self::PromptPart(PromptPart::Separator) => "Prompt: next separators",
			Self::PromptPart(PromptPart::Git) => "Prompt: next git format",
			Self::PromptPart(PromptPart::Dir) => "Prompt: next directory format",
			Self::PromptPart(PromptPart::Icons) => "Prompt: icons on or off",
			Self::PromptPart(PromptPart::Clock) => "Prompt: next clock",
			Self::PromptSegments => "Prompt segments…",
			Self::PromptCollapse => "Collapse past prompts",
			Self::NextLayout => "Next layout",
			Self::Layout(Layout::Rail) => "Layout: Rail",
			Self::Layout(Layout::Float) => "Layout: Float",
			Self::Layout(Layout::Tiles) => "Layout: Tiles",
			Self::Layout(Layout::Studio) => "Layout: Studio",
			Self::Preferences => "Settings…",
			Self::Clawdi => "Desktop pet (Clawdi)",
			Self::OpenConfig => "Open settings.json",
			Self::ReloadConfig => "Reload settings",
			Self::ReloadPlugins => "Reload plugins",
			Self::OpenLogs => "Open logs and app state",
			Self::OpenAppData => "Open app data folder",
			Self::Quit => "Quit Tern",
			Self::RestartTern => "Restart Tern",
			Self::Inbox => "Show needs-attention inbox",
			Self::ClearInbox => "Clear needs-attention inbox",
			Self::Peek => "Peek at tabs",
			Self::MissionControl => "Mission Control",
			Self::ParkPane => "Park pane",
			Self::ParkedPanes => "Parked panes",
			Self::ToggleTabOrientation => "Toggle tab orientation",
			Self::Tabs(TabOrientation::Horizontal) => "Horizontal tabs",
			Self::Tabs(TabOrientation::Vertical) => "Vertical tabs",
			Self::Sidebar => "Show/hide sidebar",
			Self::ShowPreviousTab => "Show previous tab",
			Self::TidyTabTitle => "Tidy tab title",
			Self::CopySessionLink => "Copy link to session",
			Self::FocusTabs => "Focus tab list",
			Self::PaneHeaders(PaneHeaders::Never) => "Pane headers: Never",
			Self::PaneHeaders(PaneHeaders::Split) => "Pane headers: When split",
			Self::PaneHeaders(PaneHeaders::Always) => "Pane headers: Always",
			Self::WidgetBar => "Show/hide widget bar",
			Self::EditWidgets => "Edit widgets…",
			Self::WidgetLook(Look::Plain) => "Widget bar style: Plain",
			Self::WidgetLook(Look::Pills) => "Widget bar style: Pills",
			Self::WidgetLook(Look::Outline) => "Widget bar style: Outline",
			Self::WidgetLook(Look::Divided) => "Widget bar style: Divided",
			Self::InterfaceStyle => "Change interface style…",
			Self::GotoDirectory => "Go to directory…",
			Self::InsertPath => "Insert path…",
			Self::Files => "Show/hide files",
			Self::FocusFiles => "Focus Files",
			Self::RevealActiveFile => "Files: Reveal active file",
			Self::RevealCwd => "Files: Reveal directory",
			Self::FilesPin => "Files: Pin folder / Follow block",
			Self::OpenFolder => "Files: Open folder…",
			Self::FilesUpload => "Files: Upload files to remote folder…",
			Self::FilesDownload => "Files: Download to this machine",
			Self::FilesFilter => "Files: Filter…",
			Self::FilesCollapseAll => "Files: Collapse all",
			Self::FilesToggleHidden => "Files: Show/hide hidden files",
			Self::MovePane(Dir::Left) => "Move pane left",
			Self::MovePane(Dir::Right) => "Move pane right",
			Self::MovePane(Dir::Up) => "Move pane up",
			Self::MovePane(Dir::Down) => "Move pane down",
			Self::MovePaneToTab => "Move pane to tab…",
			Self::MovePaneToSession => "Move pane to session…",
			Self::MovePaneToWindow => "Move pane to window…",
			Self::MoveTabToWindow => "Move tab to window…",
			Self::Pip => "Picture in picture",
			Self::PipDock(Dir::Left) => "Dock picture in picture left",
			Self::PipDock(Dir::Right) => "Dock picture in picture right",
			Self::PipDock(Dir::Up) => "Dock picture in picture up",
			Self::PipDock(Dir::Down) => "Dock picture in picture down",
			Self::PipCorner(Corner::TopLeft) => "Move picture in picture to top left",
			Self::PipCorner(Corner::TopRight) => "Move picture in picture to top right",
			Self::PipCorner(Corner::BottomLeft) => "Move picture in picture to bottom left",
			Self::PipCorner(Corner::BottomRight) => "Move picture in picture to bottom right",
			Self::PipStashAll => "Hide pictures in picture",
			Self::PipOver => "Picture in picture over…",
			Self::NewBrowserPip => "New browser picture in picture",
			Self::OpenUrlInPip => "Open URL in picture in picture",
			Self::SwitchHost => "Switch host…",
			Self::SwitchHostWindow => "Switch host window…",
			Self::AddRemoteHost => "Add remote host…",
			Self::ConnectMobile => "Connect from mobile…",
			Self::NewSessionOnHost => "New session on host…",
			Self::DisconnectHost => "Disconnect from host…",
			Self::ForgetHost => "Forget saved host…",
			Self::UpdateRemoteHost => "Update remote host…",
			Self::SendToCloud => "Send to cloud",
			Self::BringBackFromCloud => "Bring back from cloud",
			Self::CloudEnvironment => "Cloud environment…",
			Self::SetUpCloudEnvironment => "Set up cloud environment…",
			Self::Fps => "Debug: Show FPS",
			Self::Devtools => "Toggle developer tools",
			Self::Screenshot => "Screenshot",
			Self::ShowCommands => "Show all commands",
			Self::OpenFile => "Open file…",
			Self::SearchProject => "Search in project…",
			Self::NewNote => "New note",
			Self::SessionNote => "Session note",
			Self::PaneNote => "Block note",
			Self::ReopenNote => "Reopen closed note",
			Self::Save => "Save",
			Self::SaveAs => "Save as…",
			Self::Revert => "Revert to saved",
			Self::ToggleSource => "Toggle Markdown source",
			Self::GoToLine => "Go to line…",
			Self::ToggleWrap => "Wrap lines",
			Self::NextChange => "Next change",
			Self::PrevChange => "Previous change",
			Self::FoldAll => "Fold all",
			Self::UnfoldAll => "Unfold all",
			Self::ReopenWithEncoding => "Reopen with encoding…",
			Self::LineEndings => "Convert line endings…",
			Self::BrowseFolder => "Browse folder…",
			Self::RevealFile => stencil_platform::in_file_manager!("Reveal file"),
			Self::OpenFileOutside => "Open file in default app",
			Self::CopyFilePath => "Copy file path",
			Self::SendSelectionToAgent => "Send selection to agent",
			Self::SignIn => "Sign in to Stencil",
			Self::SignOut => "Sign out of Stencil",
			Self::CheckForUpdates => "Check for updates",
			Self::ReleaseNotes => "What's new: release notes",
			Self::MacosPermissions => "Set up macOS permissions",
			Self::Help => "Help & documentation",
			Self::RestartToUpdate => "Restart to update",
			Self::RestartSessionDaemon => "Restart session daemon",
			Self::InstallOmp => "Install omp",
			Self::CheckOmpUpdates => "Check for omp updates",
			Self::StopManagingOmp => "Stop managing omp",
			Self::InstallOvnfs => "Install ovnfs",
			Self::CheckOvnfsUpdates => "Check for ovnfs updates",
			Self::StopManagingOvnfs => "Stop managing ovnfs",
			Self::InstallAbkit => "Install ABKit",
			Self::CheckAbkitUpdates => "Check for ABKit updates",
			Self::StopManagingAbkit => "Stop managing ABKit",
		}
	}

	/// Its label where it shows in `app` (palette, tab menu): Move tab
	/// left and right read up and down where the tabs run down a column
	/// (vertical tabs, rail's column).
	pub fn label_in(self, app: &Tern) -> &'static str {
		let column = || vtabs::vertical(app) || super::shell::layout(app) == Some(Layout::Rail);
		match self {
			Self::MoveTabLeft if column() => "Move tab up",
			Self::MoveTabRight if column() => "Move tab down",
			_ => self.label(),
		}
	}

	/// Words the palette finds it by besides its label.
	pub const fn keywords(self) -> &'static [&'static str] {
		match self {
			Self::Help => &["docs", "manual", "guide"],
			Self::SearchProject => &["find in files", "grep", "text"],
			Self::ReleaseNotes => &["changelog", "updates", "version", "news"],
			Self::MacosPermissions => &[
				"privacy",
				"security",
				"full disk access",
				"local network",
				"developer tools",
				"daemon",
			],
			Self::NextTabAcross | Self::PrevTabAcross => &["session"],
			Self::NewCarlyBlock => &["chat", "messages", "assistant"],
			Self::ParkPane => &["deck", "put away", "minimize"],
			Self::ParkedPanes => &["deck", "unpark", "bring back"],
			Self::MoveTabLeft => &["up"],
			Self::MoveTabRight => &["down"],
			Self::ReleaseScreen => &["release", "escape", "view only", "remote control"],
			Self::ForgetHost => &["remove", "delete", "remote"],
			Self::InstallOmp | Self::CheckOmpUpdates | Self::StopManagingOmp => {
				&["oh-my-pi", "agent", "coding agent", "path"]
			},
			Self::InstallOvnfs | Self::CheckOvnfsUpdates | Self::StopManagingOvnfs => {
				&["checkout", "copy-on-write", "worktree", "path"]
			},
			Self::InstallAbkit | Self::CheckAbkitUpdates | Self::StopManagingAbkit => {
				&["webkit", "web engine", "browser", "web view"]
			},
			_ => &[],
		}
	}

	/// Its name in the keymap (`settings.json` `keybinds`, see `keymap`).
	pub const fn id(self) -> &'static str {
		match self {
			Self::NewTab => "new_tab",
			Self::NewWindow => "new_window",
			Self::KeepQuick => "keep_quick",
			Self::Carly => "carly",
			Self::CarlyNewConversation => "carly_new_conversation",
			Self::CarlyTasks => "carly_tasks",
			Self::NewCarlyBlock => "new_carly_block",
			Self::SwitchSession => "switch_session",
			Self::NewSession => "new_session",
			Self::RenameSession => "rename_session",
			Self::LockSession => "lock_session",
			Self::CloseSession => "close_session",
			Self::MoveSessionUp => "move_session_up",
			Self::MoveSessionDown => "move_session_down",
			Self::CollapseAllSessions => "collapse_all_sessions",
			Self::ExpandAllSessions => "expand_all_sessions",
			Self::NewShellBlock => "new_shell_block",
			Self::NewAgentBlock => "new_agent_block",
			Self::NewBrowserBlock => "new_browser_block",
			Self::NewTaskManagerBlock => "new_task_manager_block",
			Self::ProfileProcess => "profile_process",
			Self::NewScreenBlock => "new_screen_block",
			Self::ReleaseScreen => "release_screen",
			Self::NewGitBlock => "new_git_block",
			Self::ReviewChanges => "review_changes",
			Self::NewDatabase => "new_database",
			Self::NewMemoryDatabase => "new_memory_database",
			Self::OpenDatabase => "open_database",
			Self::OpenDatabaseReadOnly => "open_database_read_only",
			Self::OpenRecentDatabase => "open_recent_database",
			Self::NewNotebook => "new_notebook",
			Self::OpenNotebook => "open_notebook",
			Self::NewBoardBlock => "new_board_block",
			Self::OpenBoard => "open_board",
			Self::OpenAsBoard => "open_as_board",
			Self::NewCanvasBlock => "new_canvas_block",
			Self::OpenCanvas => "open_canvas",
			Self::OpenUrlInSplit => "open_url_in_split",
			Self::FocusAddress => "focus_address",
			Self::InspectPage => "inspect_page",
			Self::SplitRight => "split_right",
			Self::SplitDown => "split_down",
			Self::ClosePane => "close_pane",
			Self::CloseTab => "close_tab",
			Self::ReopenClosedTab => "reopen_closed_tab",
			Self::Zoom => "zoom",
			Self::Equalize => "equalize",
			Self::NextPane => "next_pane",
			Self::PrevPane => "previous_pane",
			Self::NextTab => "next_tab",
			Self::PrevTab => "previous_tab",
			Self::NextTabAcross => "next_tab_across_sessions",
			Self::PrevTabAcross => "previous_tab_across_sessions",
			Self::MoveTabRight => "move_tab_right",
			Self::MoveTabLeft => "move_tab_left",
			Self::Rename => "rename_tab",
			Self::Copy => "copy",
			Self::SelectAll => "select_all",
			Self::Paste => "paste",
			Self::PasteSelection => "paste_selection",
			Self::Find => "find",
			Self::LineUp => "scroll_line_up",
			Self::LineDown => "scroll_line_down",
			Self::PageUp => "scroll_page_up",
			Self::PageDown => "scroll_page_down",
			Self::ScrollTop => "scroll_top",
			Self::ScrollBottom => "scroll_bottom",
			Self::PromptUp => "previous_prompt",
			Self::PromptDown => "next_prompt",
			Self::ReplyStart => "reply_start",
			Self::OpenScrollback => "open_scrollback",
			Self::FoldOutput => "toggle_output_fold",
			Self::Clear => "clear",
			Self::Restart => "restart",
			Self::FontUp => "increase_font_size",
			Self::FontDown => "decrease_font_size",
			Self::FontReset => "reset_font_size",
			Self::Theme => "theme",
			Self::Opacity => "opacity",
			Self::Blur => "blur",
			Self::Appearance(ThemePref::System) => "appearance:system",
			Self::Appearance(ThemePref::Light) => "appearance:light",
			Self::Appearance(ThemePref::Dark) => "appearance:dark",
			Self::CopyOnSelect => "copy_on_select",
			Self::Contrast => "contrast",
			Self::NativeSurfaces => "native_surfaces",
			Self::SurfaceHeadings(None) => "surface_headings:auto",
			Self::SurfaceHeadings(Some(Headings::Annotated)) => "surface_headings:annotated",
			Self::SurfaceHeadings(Some(Headings::Sized)) => "surface_headings:sized",
			Self::SurfaceDiffs => "surface_diffs",
			Self::SurfaceFold => "surface_fold",
			Self::ExpandThoughts => "expand_thoughts",
			Self::ComposerText => "composer_text",
			Self::Chat(Chat::Reader) => "chat:reader",
			Self::Chat(Chat::Spine) => "chat:spine",
			Self::Chat(Chat::Console) => "chat:console",
			Self::NativePrompt => "native_prompt",
			Self::PromptStyle => "prompt_style",
			Self::PromptPart(PromptPart::Palette) => "prompt_part:palette",
			Self::PromptPart(PromptPart::Fill) => "prompt_part:fill",
			Self::PromptPart(PromptPart::Shape) => "prompt_part:shape",
			Self::PromptPart(PromptPart::Frame) => "prompt_part:frame",
			Self::PromptPart(PromptPart::LineEnd) => "prompt_part:line_end",
			Self::PromptPart(PromptPart::Gap) => "prompt_part:gap",
			Self::PromptPart(PromptPart::Char) => "prompt_part:char",
			Self::PromptPart(PromptPart::Separator) => "prompt_part:separator",
			Self::PromptPart(PromptPart::Git) => "prompt_part:git",
			Self::PromptPart(PromptPart::Dir) => "prompt_part:dir",
			Self::PromptPart(PromptPart::Icons) => "prompt_part:icons",
			Self::PromptPart(PromptPart::Clock) => "prompt_part:clock",
			Self::PromptSegments => "prompt_segments",
			Self::PromptCollapse => "prompt_collapse",
			Self::NextLayout => "next_layout",
			Self::Layout(Layout::Rail) => "layout:rail",
			Self::Layout(Layout::Float) => "layout:float",
			Self::Layout(Layout::Tiles) => "layout:tiles",
			Self::Layout(Layout::Studio) => "layout:studio",
			Self::OpenConfig => "open_config",
			Self::ReloadConfig => "reload_config",
			Self::ReloadPlugins => "reload_plugins",
			Self::OpenLogs => "open_logs",
			Self::OpenAppData => "open_app_data",
			Self::Quit => "quit",
			Self::RestartTern => "restart_tern",
			Self::Inbox => "inbox",
			Self::ClearInbox => "clear_inbox",
			Self::Peek => "peek",
			Self::MissionControl => "mission_control",
			Self::ParkPane => "park_pane",
			Self::ParkedPanes => "parked_panes",
			Self::ToggleTabOrientation => "toggle_tab_orientation",
			Self::Tabs(TabOrientation::Horizontal) => "tabs:horizontal",
			Self::Tabs(TabOrientation::Vertical) => "tabs:vertical",
			Self::Sidebar => "toggle_sidebar",
			Self::ShowPreviousTab => "show_previous_tab",
			Self::TidyTabTitle => "tidy_tab_title",
			Self::CopySessionLink => "copy_session_link",
			Self::FocusTabs => "focus_tabs",
			Self::PaneHeaders(PaneHeaders::Never) => "pane_headers:never",
			Self::PaneHeaders(PaneHeaders::Split) => "pane_headers:split",
			Self::PaneHeaders(PaneHeaders::Always) => "pane_headers:always",
			Self::WidgetBar => "toggle_widget_bar",
			Self::EditWidgets => "edit_widgets",
			Self::WidgetLook(Look::Plain) => "widget_look:plain",
			Self::WidgetLook(Look::Pills) => "widget_look:pills",
			Self::WidgetLook(Look::Outline) => "widget_look:outline",
			Self::WidgetLook(Look::Divided) => "widget_look:divided",
			Self::InterfaceStyle => "interface_style",
			Self::GotoDirectory => "goto_directory",
			Self::InsertPath => "insert_path",
			Self::Files => "files",
			Self::FocusFiles => "focus_files",
			Self::RevealActiveFile => "reveal_active_file",
			Self::RevealCwd => "reveal_cwd",
			Self::FilesPin => "files_pin",
			Self::OpenFolder => "open_folder",
			Self::FilesUpload => "files_upload",
			Self::FilesDownload => "files_download",
			Self::FilesFilter => "files_filter",
			Self::FilesCollapseAll => "files_collapse_all",
			Self::FilesToggleHidden => "files_toggle_hidden",
			Self::MovePane(Dir::Left) => "move_pane:left",
			Self::MovePane(Dir::Right) => "move_pane:right",
			Self::MovePane(Dir::Up) => "move_pane:up",
			Self::MovePane(Dir::Down) => "move_pane:down",
			Self::MovePaneToTab => "move_pane_to_tab",
			Self::MovePaneToSession => "move_pane_to_session",
			Self::MovePaneToWindow => "move_pane_to_window",
			Self::MoveTabToWindow => "move_tab_to_window",
			Self::Pip => "pip",
			Self::PipDock(Dir::Left) => "pip_dock:left",
			Self::PipDock(Dir::Right) => "pip_dock:right",
			Self::PipDock(Dir::Up) => "pip_dock:up",
			Self::PipDock(Dir::Down) => "pip_dock:down",
			Self::PipCorner(Corner::TopLeft) => "pip_corner:top_left",
			Self::PipCorner(Corner::TopRight) => "pip_corner:top_right",
			Self::PipCorner(Corner::BottomLeft) => "pip_corner:bottom_left",
			Self::PipCorner(Corner::BottomRight) => "pip_corner:bottom_right",
			Self::PipStashAll => "pip_stash_all",
			Self::PipOver => "pip_over",
			Self::NewBrowserPip => "new_browser_pip",
			Self::OpenUrlInPip => "open_url_in_pip",
			Self::SwitchHost => "switch_host",
			Self::SwitchHostWindow => "switch_host_window",
			Self::AddRemoteHost => "add_remote_host",
			Self::ConnectMobile => "connect_mobile",
			Self::NewSessionOnHost => "new_session_on_host",
			Self::DisconnectHost => "disconnect_host",
			Self::ForgetHost => "forget_host",
			Self::UpdateRemoteHost => "update_remote_host",
			Self::SendToCloud => "send_to_cloud",
			Self::BringBackFromCloud => "bring_back_from_cloud",
			Self::CloudEnvironment => "cloud_environment",
			Self::SetUpCloudEnvironment => "set_up_cloud_environment",
			Self::Preferences => "preferences",
			Self::Clawdi => "clawdi",
			Self::Fps => "fps",
			Self::Devtools => "devtools",
			Self::Screenshot => "screenshot",
			Self::ShowCommands => "show_commands",
			Self::OpenFile => "open_file",
			Self::SearchProject => "search_project",
			Self::NewNote => "new_note",
			Self::SessionNote => "session_note",
			Self::PaneNote => "pane_note",
			Self::ReopenNote => "reopen_note",
			Self::Save => "save",
			Self::SaveAs => "save_as",
			Self::Revert => "revert",
			Self::ToggleSource => "toggle_source",
			Self::GoToLine => "go_to_line",
			Self::ToggleWrap => "toggle_wrap",
			Self::NextChange => "next_change",
			Self::PrevChange => "previous_change",
			Self::FoldAll => "fold_all",
			Self::UnfoldAll => "unfold_all",
			Self::ReopenWithEncoding => "reopen_with_encoding",
			Self::LineEndings => "line_endings",
			Self::BrowseFolder => "browse_folder",
			Self::RevealFile => "reveal_file",
			Self::OpenFileOutside => "open_file_outside",
			Self::CopyFilePath => "copy_file_path",
			Self::SendSelectionToAgent => "send_selection_to_agent",
			Self::SignIn => "sign_in",
			Self::SignOut => "sign_out",
			Self::CheckForUpdates => "check_for_updates",
			Self::ReleaseNotes => "release_notes",
			Self::MacosPermissions => "macos_permissions",
			Self::Help => "help",
			Self::RestartToUpdate => "restart_to_update",
			Self::RestartSessionDaemon => "restart_session_daemon",
			Self::InstallOmp => "install_omp",
			Self::CheckOmpUpdates => "check_omp_updates",
			Self::StopManagingOmp => "stop_managing_omp",
			Self::InstallOvnfs => "install_ovnfs",
			Self::CheckOvnfsUpdates => "check_ovnfs_updates",
			Self::StopManagingOvnfs => "stop_managing_ovnfs",
			Self::InstallAbkit => "install_abkit",
			Self::CheckAbkitUpdates => "check_abkit_updates",
			Self::StopManagingAbkit => "stop_managing_abkit",
		}
	}

	/// The tool an Install, Check for updates or Stop managing command acts
	/// on: ovnfs and ABKit for their own, omp for the rest.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	fn tool(self) -> &'static crate::managed::Tool {
		match self {
			Self::InstallOvnfs | Self::CheckOvnfsUpdates | Self::StopManagingOvnfs => {
				&crate::managed::OVNFS
			},
			Self::InstallAbkit | Self::CheckAbkitUpdates | Self::StopManagingAbkit => {
				&crate::managed::ABKIT
			},
			_ => &crate::managed::OMP,
		}
	}

	/// The command named `id` ([`Command::id`]).
	pub fn from_id(id: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|c| c.id() == id)
	}

	/// The keycaps of the chord shown for it (the keymap's first, else
	/// [`Command::native`]), empty when no key runs it.
	pub fn keys(self) -> Vec<&'static str> {
		let caps = keymap::shown_caps(&keymap::Action::Run(self));
		match self.native() {
			Some(chord) if caps.is_empty() => keymap::caps(&[chord]),
			_ => caps,
		}
	}

	/// The chord the grid and text fields take for it themselves on Apple
	/// keyboards, outside the keymap: ⌘C copies, ⌘V pastes.
	fn native(self) -> Option<Shortcut> {
		let spelled = match self {
			Self::Copy => "cmd+c",
			Self::Paste => "cmd+v",
			_ => return None,
		};
		(!keymap::keyboard().is_pc()).then(|| spelled.parse().expect("native chords parse"))
	}

	/// The command whose native chord `press` is ([`Command::native`]: ⌘C
	/// and ⌘V on Apple keyboards, which the menu bar runs outside the
	/// keymap); views that take every other key run these themselves.
	pub fn native_pressed(press: &stencil_ui::KeyPress) -> Option<Self> {
		[Self::Copy, Self::Paste].into_iter().find(|command| {
			command
				.native()
				.is_some_and(|chord| Shortcut::pressed(press).any(|s| s == chord))
		})
	}

	/// Tooltip: the label and its shortcut (`Split right  ⌘D`).
	pub fn title(self) -> String {
		let keys = self.shortcut();
		if keys.is_empty() {
			self.label().to_owned()
		} else {
			format!("{}  {keys}", self.label())
		}
	}

	/// Menu sub-label: the shortcut as one label (`⌘D`, `Ctrl+Shift+Enter`
	/// on PCs).
	pub fn shortcut(self) -> String {
		keymap::label(&self.keys())
	}

	/// Palette icon.
	pub const fn icon(self) -> Icon {
		match self {
			Self::NewTab | Self::NewWindow => Icon::Plus,
			Self::KeepQuick => Icon::Expand,
			Self::Carly | Self::CarlyNewConversation | Self::CarlyTasks => Icon::Sparkle,
			Self::NewCarlyBlock => Icon::Message,
			Self::SwitchSession => Icon::Layers,
			Self::NewSession => Icon::Plus,
			Self::RenameSession => Icon::Pen,
			Self::LockSession => Icon::Lock,
			Self::CloseSession => Icon::X,
			Self::MoveSessionUp => Icon::ChevUp,
			Self::MoveSessionDown => Icon::Chev,
			Self::CollapseAllSessions => Icon::ChevUp,
			Self::ExpandAllSessions => Icon::Chev,
			Self::NewShellBlock => Icon::Terminal,
			Self::NewAgentBlock => Icon::Sparkle,
			Self::NewBrowserBlock | Self::FocusAddress => Icon::Globe,
			Self::InspectPage => Icon::Code,
			Self::NewTaskManagerBlock => Icon::Activity,
			Self::ProfileProcess => Icon::Flame,
			Self::NewScreenBlock => Icon::Monitor,
			Self::ReleaseScreen => Icon::Eye,
			Self::NewGitBlock => Icon::Branch,
			Self::ReviewChanges => Icon::Diff,
			Self::NewDatabase
			| Self::NewMemoryDatabase
			| Self::OpenDatabase
			| Self::OpenDatabaseReadOnly
			| Self::OpenRecentDatabase => Icon::Database,
			Self::NewNotebook | Self::OpenNotebook => Icon::AppPython,
			Self::NewBoardBlock | Self::OpenBoard | Self::OpenAsBoard => Icon::Kanban,
			Self::NewCanvasBlock | Self::OpenCanvas => Icon::Sketch,
			Self::OpenUrlInSplit | Self::OpenUrlInPip => Icon::Link,
			Self::Pip | Self::PipOver | Self::NewBrowserPip | Self::PipCorner(Corner::BottomRight) => {
				Icon::Pip
			},
			Self::PipCorner(Corner::TopLeft) => Icon::PipTl,
			Self::PipCorner(Corner::TopRight) => Icon::PipTr,
			Self::PipCorner(Corner::BottomLeft) => Icon::PipBl,
			Self::PipDock(Dir::Left) => Icon::DockLeft,
			Self::PipDock(Dir::Right) => Icon::DockRight,
			Self::PipDock(Dir::Up) => Icon::DockUp,
			Self::PipDock(Dir::Down) => Icon::DockDown,
			Self::PipStashAll => Icon::EyeOff,
			Self::SplitRight | Self::Equalize => Icon::Split,
			Self::SplitDown => Icon::SplitDown,
			Self::ClosePane | Self::CloseTab | Self::Quit => Icon::X,
			Self::RestartTern => Icon::Repeat,
			Self::Inbox => Icon::Bell,
			Self::ClearInbox => Icon::Check,
			Self::Peek => Icon::Peek,
			Self::MissionControl => Icon::Grid,
			Self::ParkPane | Self::ParkedPanes => Icon::Cards,
			Self::Zoom => Icon::Expand,
			Self::NextPane
			| Self::NextTab
			| Self::NextTabAcross
			| Self::PromptDown
			| Self::LineDown
			| Self::PageDown => Icon::Chev,
			Self::PrevPane
			| Self::PrevTab
			| Self::PrevTabAcross
			| Self::PromptUp
			| Self::ReplyStart
			| Self::LineUp
			| Self::PageUp => Icon::ChevUp,
			Self::MoveTabRight => Icon::ChevR,
			Self::MoveTabLeft => Icon::Back,
			Self::ScrollTop => Icon::Push,
			Self::ScrollBottom => Icon::Pull,
			Self::Rename => Icon::Pen,
			Self::Copy => Icon::Copy,
			Self::SelectAll => Icon::Selection,
			Self::Paste | Self::PasteSelection => Icon::Doc,
			Self::Find => Icon::Search,
			Self::OpenScrollback => Icon::File,
			Self::FoldOutput => Icon::Expand,
			Self::Clear => Icon::Trash,
			Self::Restart => Icon::Rewind,
			Self::FontUp => Icon::ZoomIn,
			Self::FontDown => Icon::ZoomOut,
			Self::FontReset => Icon::Type,
			Self::Theme => Icon::Sun,
			Self::Opacity => Icon::Eye,
			Self::Blur => Icon::Blur,
			Self::Appearance(ThemePref::System) => Icon::Laptop,
			Self::Appearance(ThemePref::Light) => Icon::Sun,
			Self::Appearance(ThemePref::Dark) => Icon::Moon,
			Self::CopyOnSelect => Icon::Copy,
			Self::Contrast => Icon::Sliders,
			Self::NativeSurfaces => Icon::AppOmp,
			Self::SurfaceHeadings(_) => Icon::Type,
			Self::SurfaceDiffs => Icon::Diff,
			Self::SurfaceFold => Icon::Wrench,
			Self::ExpandThoughts => Icon::Brain,
			Self::ComposerText => Icon::Type,
			Self::Chat(_) => Icon::Message,
			Self::NativePrompt | Self::PromptCollapse => Icon::Terminal,
			Self::PromptStyle | Self::PromptPart(_) => Icon::Ink,
			Self::PromptSegments => Icon::ListOrdered,
			Self::NextLayout | Self::Layout(_) => Icon::Layers,
			Self::Preferences | Self::OpenConfig | Self::ReloadConfig => Icon::Sliders,
			Self::Clawdi => Icon::AppClaude,
			Self::ReloadPlugins => Icon::Puzzle,
			Self::OpenLogs => Icon::Bug,
			Self::OpenAppData => Icon::Database,
			Self::ToggleTabOrientation | Self::Tabs(TabOrientation::Vertical) | Self::Sidebar => {
				Icon::TabsV
			},
			Self::Tabs(TabOrientation::Horizontal) => Icon::TabsH,
			Self::ShowPreviousTab => Icon::History,
			Self::TidyTabTitle => Icon::Wand,
			Self::CopySessionLink => Icon::Link,
			Self::FocusTabs => Icon::TabsH,
			Self::PaneHeaders(_) => Icon::Layers,
			Self::WidgetBar => Icon::EyeOff,
			Self::EditWidgets => Icon::Sliders,
			Self::WidgetLook(_) => Icon::Sliders,
			Self::InterfaceStyle => Icon::Layers,
			Self::GotoDirectory => Icon::FolderGo,
			Self::InsertPath => Icon::PathInsert,
			Self::Files | Self::FocusFiles => Icon::Files,
			Self::RevealActiveFile => Icon::Eye,
			Self::RevealCwd => Icon::Terminal,
			Self::FilesPin => Icon::Pin,
			Self::OpenFolder => Icon::FolderGo,
			Self::FilesUpload => Icon::ArrowUp,
			Self::FilesDownload => Icon::Download,
			Self::FilesFilter => Icon::Funnel,
			Self::FilesCollapseAll => Icon::FolderMinus,
			Self::FilesToggleHidden => Icon::EyeOff,
			Self::MovePane(Dir::Left) => Icon::Back,
			Self::MovePane(Dir::Right) => Icon::ChevR,
			Self::MovePane(Dir::Up) => Icon::ChevUp,
			Self::MovePane(Dir::Down) => Icon::Chev,
			Self::MovePaneToTab => Icon::Split,
			Self::MovePaneToSession => Icon::Layers,
			Self::MovePaneToWindow | Self::MoveTabToWindow | Self::SwitchHostWindow => Icon::Monitor,
			Self::SwitchHost => Icon::Server,
			Self::AddRemoteHost | Self::NewSessionOnHost => Icon::Plus,
			Self::ConnectMobile => Icon::Smartphone,
			Self::DisconnectHost => Icon::X,
			Self::ForgetHost => Icon::Trash,
			Self::UpdateRemoteHost => Icon::Download,
			Self::SendToCloud => Icon::Rocket,
			Self::BringBackFromCloud => Icon::Download,
			Self::CloudEnvironment => Icon::Box,
			Self::SetUpCloudEnvironment => Icon::Sparkle,
			Self::Fps => Icon::Gauge,
			Self::Devtools => Icon::Code,
			Self::Screenshot => Icon::Image,
			Self::ShowCommands => Icon::Slash,
			Self::OpenFile => Icon::File,
			Self::SearchProject => Icon::Search,
			Self::NewNote | Self::SessionNote | Self::PaneNote => Icon::Pen,
			Self::ReopenNote | Self::ReopenClosedTab => Icon::Rewind,
			Self::Save | Self::SaveAs => Icon::Save,
			Self::Revert => Icon::Rewind,
			Self::ToggleSource => Icon::Markdown,
			Self::GoToLine => Icon::Hash,
			Self::ToggleWrap => Icon::CornerDownRight,
			Self::NextChange | Self::PrevChange => Icon::Diff,
			Self::FoldAll => Icon::ChevUp,
			Self::UnfoldAll => Icon::Chev,
			Self::ReopenWithEncoding | Self::LineEndings => Icon::FileCode,
			Self::BrowseFolder => Icon::FolderOpen,
			Self::RevealFile => Icon::FolderGo,
			Self::OpenFileOutside => Icon::Open,
			Self::CopyFilePath => Icon::Copy,
			Self::SendSelectionToAgent => Icon::Send,
			Self::SignIn => Icon::LogIn,
			Self::SignOut => Icon::LogOut,
			Self::CheckForUpdates => Icon::Fetch,
			Self::ReleaseNotes => Icon::History,
			Self::MacosPermissions => Icon::Shield,
			Self::Help => Icon::Help,
			Self::RestartToUpdate => Icon::Download,
			Self::RestartSessionDaemon => Icon::Server,
			Self::InstallOmp => Icon::Download,
			Self::CheckOmpUpdates => Icon::Fetch,
			Self::StopManagingOmp => Icon::X,
			Self::InstallOvnfs => Icon::Download,
			Self::CheckOvnfsUpdates => Icon::Fetch,
			Self::StopManagingOvnfs => Icon::X,
			Self::InstallAbkit => Icon::Download,
			Self::CheckAbkitUpdates => Icon::Fetch,
			Self::StopManagingAbkit => Icon::X,
		}
	}

	/// Whether the command can run now (the palette lists only those): file
	/// commands need a focused file block that can do them.
	pub fn available(self, app: &Tern) -> bool {
		let file = super::file::focused(app)
			.and_then(|id| app.session.pane(id))
			.and_then(|p| p.file());
		match self {
			Self::Save | Self::SaveAs | Self::Revert | Self::GoToLine | Self::ReopenWithEncoding => {
				file.is_some_and(|b| b.mode.is_text())
			},
			Self::LineEndings | Self::ToggleWrap | Self::FoldAll | Self::UnfoldAll => {
				file.is_some_and(|b| b.mode.is_code())
			},
			Self::ToggleSource => file.is_some_and(|b| b.kind == stencil_code::Kind::Markdown),
			Self::NextChange | Self::PrevChange => {
				super::file::focused(app).is_some_and(|id| super::file::has_changes(app, id))
			},
			Self::RevealFile | Self::OpenFileOutside | Self::CopyFilePath => file.is_some(),
			Self::SendSelectionToAgent => super::file::send::available(app),
			Self::MacosPermissions => cfg!(target_os = "macos"),
			Self::BrowseFolder => file.is_some_and(|b| !b.is_note()),
			// These act on a focused picture in picture.
			Self::PipDock(_) | Self::PipCorner(_) => super::pip::focused(app),
			Self::PipStashAll => app.session.tab().is_some_and(|t| !t.pips.is_empty()),
			// A pane to park; cards to draw.
			Self::ParkPane => app.session.focus_id().is_some(),
			Self::ParkedPanes => !app.session.park().is_empty(),
			// A terminal of this machine, and another window to take it
			// (or one this window can open).
			Self::MovePaneToWindow => {
				app.session
					.focus_id()
					.is_some_and(|id| app.session.can_hand_off(id))
					&& super::windows::can_move(app)
			},
			Self::MoveTabToWindow => {
				app.session
					.tab()
					.is_some_and(|t| app.session.can_hand_off_tab(t.id))
					&& super::windows::can_move(app)
			},
			// A connected remote host shown.
			Self::SwitchHostWindow => {
				let s = &app.session;
				cfg!(not(target_arch = "wasm32"))
					&& s.host(s.current_host()).is_some_and(|h| {
						!h.is_local() && h.state == crate::session::hosts::HostState::Connected
					})
			},
			Self::ReopenClosedTab => app.session.closed_tabs().next().is_some(),
			// A terminal grid holding the keys.
			Self::SelectAll => super::composer::focused_grid(app).is_some(),
			// Another session on the focused pane's host to take it.
			Self::MovePaneToSession => app.session.focus_id().is_some_and(|id| {
				app.session
					.host_spaces(crate::session::hosts::host_of(id))
					.len()
					> 1
			}),
			// Another session on the current one's host to pass.
			Self::MoveSessionUp | Self::MoveSessionDown => {
				let s = &app.session;
				s.host_spaces(crate::session::hosts::host_of(s.space)).len() > 1
			},
			// The vertical tab list, with a group to fold (or unfold).
			Self::CollapseAllSessions => {
				super::vtabs::vertical(app) && app.session.spaces.iter().any(|s| !s.folded)
			},
			Self::ExpandAllSessions => {
				super::vtabs::vertical(app) && app.session.spaces.iter().any(|s| s.folded)
			},
			// A desktop window, signed out or in.
			Self::SignIn => super::account::signed_out(app),
			Self::SignOut => super::account::signed_in(app),
			// A window that updates itself; Restart while a build is pending.
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
			Self::CheckForUpdates => super::update::applies(app),
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
			Self::RestartToUpdate => super::update::pending(app).is_some(),
			// The web client and iOS don't update or restart themselves.
			#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
			Self::CheckForUpdates | Self::RestartToUpdate | Self::RestartTern => false,
			#[cfg(not(target_arch = "wasm32"))]
			Self::RestartSessionDaemon => super::daemon::restartable(app),
			#[cfg(target_arch = "wasm32")]
			Self::RestartSessionDaemon => false,
			// A desktop window: Install until Tern manages omp, then the rest.
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
			Self::InstallOmp | Self::InstallOvnfs | Self::InstallAbkit => {
				let tool = self.tool();
				super::managed::applies(app, tool) && !super::managed::managed(app, tool)
			},
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
			Self::CheckOmpUpdates
			| Self::StopManagingOmp
			| Self::CheckOvnfsUpdates
			| Self::StopManagingOvnfs
			| Self::CheckAbkitUpdates
			| Self::StopManagingAbkit => {
				let tool = self.tool();
				super::managed::applies(app, tool) && super::managed::managed(app, tool)
			},
			#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
			Self::InstallOmp
			| Self::CheckOmpUpdates
			| Self::StopManagingOmp
			| Self::InstallOvnfs
			| Self::CheckOvnfsUpdates
			| Self::StopManagingOvnfs
			| Self::InstallAbkit
			| Self::CheckAbkitUpdates
			| Self::StopManagingAbkit => false,
			// A connected host running an older Tern.
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
			Self::UpdateRemoteHost => hosts::update::any(app),
			#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
			Self::UpdateRemoteHost => false,
			// A window that saves the hosts it adds (a browser tab has none).
			Self::ForgetHost => cfg!(not(target_arch = "wasm32")) && !app.session.is_ephemeral(),
			// A machine that serves its sessions: macOS, Linux and Windows.
			Self::ConnectMobile => {
				cfg!(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))
			},
			// A local tab with a pane in a git checkout, while no send runs
			// (signed in for Stencil Cloud).
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
			Self::SendToCloud => cfg!(cloud) && super::cloud::available(app),
			#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
			Self::SendToCloud => false,
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
			Self::BringBackFromCloud => cfg!(cloud) && super::cloud::back_unavailable(app).is_none(),
			#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
			Self::BringBackFromCloud => false,
			// This machine's pane in a git checkout, signed in for Stencil
			// Cloud.
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
			Self::CloudEnvironment => cfg!(cloud) && super::cloud_env::available(app),
			#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
			Self::CloudEnvironment => false,
			// Where Cloud environment… is offered, while no send runs.
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
			Self::SetUpCloudEnvironment => cfg!(cloud) && super::cloud::discover_available(app),
			#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
			Self::SetUpCloudEnvironment => false,
			// Where this machine's processes can be read, or the current
			// session's host's daemon reads its own.
			Self::NewTaskManagerBlock => {
				stencil_procs::SUPPORTED
					|| !crate::session::hosts::on_this_machine(app.session.current_host())
			},
			// One process selected in a focused task-manager block.
			Self::ProfileProcess => super::procs::profile_target(app).is_some(),
			// A focused screen block driving its host.
			Self::ReleaseScreen => super::screen::controlled(app),
			// Where this machine runs git, or the current session's host's
			// daemon runs it.
			Self::NewGitBlock => {
				stencil_git::IN_PROCESS
					|| !crate::session::hosts::on_this_machine(app.session.current_host())
			},
			// As a git block, over a desktop window (the phone has no glimpses).
			Self::ReviewChanges => Self::NewGitBlock.available(app) && !super::phone::on(app),
			// Databases open on any host: new and opened ones ask for a path
			// on the current host; the recent list names this machine's.
			Self::NewMemoryDatabase
			| Self::NewDatabase
			| Self::OpenDatabase
			| Self::OpenDatabaseReadOnly => true,
			Self::OpenRecentDatabase => {
				crate::session::hosts::on_this_machine(app.session.current_host())
			},
			// A Markdown file block has focus (on any host).
			Self::OpenAsBoard => super::board::markdown_file(app).is_some(),
			Self::NewCanvasBlock | Self::OpenCanvas => crate::session::canvas::SUPPORTED,
			Self::NewWindow => super::windows::can_open(app),
			// The quick terminal's focused block runs a program here.
			#[cfg(any(target_os = "macos", target_os = "linux", windows))]
			Self::KeepQuick => super::quick::keeps(app),
			#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
			Self::KeepQuick => false,
			// A column to hide: tabs down the side.
			Self::Sidebar => vtabs::vertical(app),
			// The focused pane shows a chat with a prompt.
			Self::ReplyStart => app
				.session
				.focus_id()
				.and_then(|id| app.stage.grid(id))
				.is_some_and(stencil_termview::Grid::has_marks),
			// A browser block to inspect.
			Self::InspectPage => super::browser::focused(app),
			// Only hosts that open the pet's window.
			Self::Clawdi => cfg!(any(target_os = "macos", target_os = "linux", windows)),
			// Only hosts that open the devtools' window, in builds with them.
			Self::Devtools => {
				cfg!(all(feature = "devtools", any(target_os = "macos", target_os = "linux", windows)))
			},
			Self::EditWidgets | Self::WidgetLook(_) => super::widgets::has_bar(app),
			// A bar with widgets to put away.
			Self::WidgetBar => super::widgets::hidden(app).is_some(),
			// The active tab runs an omp chat, in a desktop build.
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
			Self::CopySessionLink => super::session_link::tab_pane(app).is_some(),
			#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
			Self::CopySessionLink => false,
			// The devtools' meter.
			Self::Fps => cfg!(feature = "devtools"),
			// A desktop window's Files tree on a remote host (with a
			// selection, to download).
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
			Self::FilesUpload => super::files::ops::upload_dir(app, true).is_some(),
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
			Self::FilesDownload => super::files::ops::download_selection(app).is_some(),
			#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
			Self::FilesUpload | Self::FilesDownload => false,
			_ => true,
		}
	}

	/// Whether the command names the current state (the palette checks it).
	pub fn current(self, app: &Tern) -> bool {
		let s = &app.session;
		match self {
			Self::PipStashAll => s.pips_hidden(),
			Self::Tabs(tabs) => s.settings.tabs == tabs,
			Self::PaneHeaders(heads) => s.settings.pane_headers == heads,
			Self::WidgetLook(look) => s.settings.widget_look == look,
			Self::Clawdi => s.settings.clawdi,
			#[cfg(feature = "devtools")]
			Self::Fps => stencil_devtools::fps::is_open(&app.ui),
			Self::Layout(layout) => s.settings.layout == layout,
			Self::Chat(chat) => s.settings.surface_chat == chat,
			Self::SurfaceHeadings(headings) => s.settings.surface_headings == headings,
			Self::LockSession => s.is_locked(s.space),
			_ => false,
		}
	}

	/// Whether the command is destructive (the palette tints it).
	pub const fn danger(self) -> bool {
		matches!(self, Self::ClosePane | Self::CloseTab | Self::CloseSession | Self::Quit)
	}

	/// Runs the command and re-renders.
	pub fn run(self, app: &mut Tern) {
		let _span = tracing::trace_span!("ui_command", kind = self.id()).entered();
		// A plugin's `tern.override` may take it over (its `cx:command` runs
		// this built-in: the plugins are out of reach while it runs).
		if crate::plugins::override_command(app, self.id()) {
			return;
		}
		if matches!(
			self,
			Self::NewTab
				| Self::NewWindow
				| Self::NewShellBlock
				| Self::NewAgentBlock
				| Self::SplitRight
				| Self::SplitDown
				| Self::ClosePane
				| Self::CloseTab
				| Self::NextLayout
				| Self::Layout(_)
		) {
			tracing::debug!(kind = self.id(), "view operation requested");
		}
		menus::close(app);
		// Unwritten database changes ask first; the answer quits.
		if self == Self::Quit && super::sqlite::guard_quit(app) {
			return;
		}
		// Unsaved notebooks ask first too.
		if self == Self::Quit && super::notebook::guard_quit(app) {
			return;
		}
		// Busy programs ask as closing the last window does
		// (`confirm_close`); the answer quits.
		if self == Self::Quit && super::guard::quit(app) {
			return;
		}
		let s = &mut app.session;
		let font = s.settings.font_size;
		match self {
			Self::NewTab => s.new_tab(),
			Self::Carly => {
				super::carly::toggle(app);
				return;
			},
			Self::CarlyNewConversation => {
				super::carly::new_conversation(app);
				super::carly::summon(app);
				return;
			},
			Self::CarlyTasks => {
				super::prefs::open_carly_tasks(app);
				return;
			},
			Self::NewCarlyBlock => {
				super::carly::block::open(app);
				return;
			},
			Self::NewWindow => {
				palette::close(app);
				super::windows::request(app);
			},
			Self::KeepQuick => {
				palette::close(app);
				#[cfg(any(target_os = "macos", target_os = "linux", windows))]
				super::quick::keep(app);
			},
			Self::SwitchSession => {
				palette::toggle_scope(app, palette::Scope::Sessions);
				return;
			},
			Self::NewSession => {
				s.new_space(None);
			},
			Self::RenameSession => {
				palette::close(app);
				let (space, anchor) = (app.session.space, super::sessions::anchor(app));
				menus::rename_session(app, space, anchor);
				return;
			},
			Self::LockSession => {
				super::guard::toggle_lock(app);
				return;
			},
			Self::CloseSession => {
				let space = s.space;
				super::guard::close(app, super::guard::Target::Space(space));
				return;
			},
			Self::NewShellBlock => s.new_block(BlockKind::Shell),
			Self::NewAgentBlock => s.new_block(BlockKind::Agent),
			Self::NewBrowserBlock => {
				super::browser::open(app, "");
				return;
			},
			Self::NewDatabase => {
				palette::close(app);
				super::sqlite::new_database(app);
				return;
			},
			Self::NewMemoryDatabase => {
				super::sqlite::new_memory(app);
				return;
			},
			Self::OpenDatabase | Self::OpenDatabaseReadOnly => {
				palette::close(app);
				super::sqlite::open_dialog(app, self == Self::OpenDatabaseReadOnly);
				return;
			},
			Self::OpenRecentDatabase => {
				palette::close(app);
				super::sqlite::open_recent(app);
				return;
			},
			Self::NewNotebook => {
				palette::close(app);
				super::notebook::new_notebook(app);
				return;
			},
			Self::OpenNotebook => {
				palette::close(app);
				super::notebook::open_dialog(app);
				return;
			},
			Self::NewBoardBlock => {
				// Another host's block opens once its hub answered.
				palette::close(app);
				super::board::open(app);
				return;
			},
			Self::OpenBoard => {
				palette::close(app);
				super::board::open_dialog(app);
				return;
			},
			Self::OpenAsBoard => {
				super::board::open_focused_file(app);
				return;
			},
			Self::NewCanvasBlock => {
				palette::close(app);
				super::canvas::open(app);
				return;
			},
			Self::OpenCanvas => {
				palette::close(app);
				super::canvas::open_dialog(app);
				return;
			},
			Self::NewTaskManagerBlock => {
				super::procs::open(app);
				return;
			},
			Self::ProfileProcess => {
				if let Some((host, pid, name)) = super::procs::profile_target(app) {
					super::profiler::record(app, host, pid, &name);
				}
				return;
			},
			Self::NewScreenBlock => {
				super::screen::open(app);
				return;
			},
			Self::ReleaseScreen => {
				super::screen::release_control(app);
				return;
			},
			Self::NewGitBlock => {
				super::git::open(app);
				return;
			},
			Self::ReviewChanges => {
				super::git::review::toggle(app);
				return;
			},
			Self::OpenUrlInSplit => {
				let url = super::browser::offered(app).unwrap_or_default();
				super::browser::open(app, &url);
				return;
			},
			Self::FocusAddress => {
				if super::file::focused(app).is_some() {
					super::file::command(app, self);
				} else {
					super::browser::focus_field(app);
				}
				return;
			},
			Self::InspectPage => {
				super::browser::inspect(app);
				return;
			},
			Self::SplitRight => s.split(Axis::Row),
			Self::SplitDown => s.split(Axis::Column),
			Self::ClosePane => {
				let pane = s.focus_id().map(super::guard::Target::Pane);
				super::guard::close_or_window(app, pane);
				return;
			},
			Self::CloseTab => {
				let tab = s.tab().map(|t| super::guard::Target::Tab(t.id));
				// Tabs picked together close together.
				if !super::tabbar::close_picked(app) {
					super::guard::close_or_window(app, tab);
				}
				return;
			},
			Self::Zoom => {
				if super::pip::focused(app) {
					super::pip::toggle_expand(app);
					return;
				}
				app.session.toggle_zoom();
			},
			Self::Pip => {
				super::pip::toggle(app);
				return;
			},
			Self::PipDock(dir) => {
				super::pip::dock_focused(app, Some(dir));
				return;
			},
			Self::PipCorner(corner) => {
				super::pip::to_corner(app, corner);
				return;
			},
			Self::PipStashAll => {
				super::pip::stash_all(app);
				return;
			},
			Self::PipOver => {
				picker::open_pip_over(app);
				return;
			},
			Self::NewBrowserPip => {
				super::pip::new_browser(app, "");
				return;
			},
			Self::OpenUrlInPip => {
				let url = super::browser::offered(app).unwrap_or_default();
				super::pip::new_browser(app, &url);
				return;
			},
			Self::Equalize => {
				let floor = super::stage::floor(app);
				if let Some(id) = app.session.tab().map(|t| t.id) {
					app.session.equalize(id, floor);
				}
			},
			Self::NextPane => s.focus_cycle(1),
			Self::PrevPane => s.focus_cycle(-1),
			Self::NextTab => s.cycle_tab(1),
			Self::PrevTab => s.cycle_tab(-1),
			Self::NextTabAcross => s.cycle_tab_across(1),
			Self::PrevTabAcross => s.cycle_tab_across(-1),
			Self::MoveTabRight => s.move_tab(1),
			Self::MoveTabLeft => s.move_tab(-1),
			Self::MoveSessionUp => {
				let space = s.space;
				s.move_space(space, -1);
			},
			Self::MoveSessionDown => {
				let space = s.space;
				s.move_space(space, 1);
			},
			Self::CollapseAllSessions => s.set_all_folded(true),
			Self::ExpandAllSessions => s.set_all_folded(false),
			Self::Rename => {
				palette::close(app);
				menus::rename(app);
				return;
			},
			// The composer's text, else the grid's.
			Self::SelectAll => {
				palette::close(app);
				select_all(app);
				return;
			},
			// A surface `doc` being edited copies its own selection, else
			// the grid's or document's selection, else the composer's.
			Self::Copy => {
				if super::surface::doc_editing(app) {
					stencil_ui::Ui::handle_input(
						app,
						stencil_ui::InputEvent::Command(stencil_ui::EditCommand::Copy),
					);
					return;
				}
				let copied = app
					.session
					.focus_id()
					.is_some_and(|id| super::keys::copy(app, id));
				if !copied {
					super::composer::run(app, stencil_ui::EditCommand::Copy);
				}
				return;
			},
			// The clipboard is read on the host side (`Doc::sync`).
			Self::Paste => app.paste = Some(super::Paste::Pane),
			Self::PasteSelection => {
				let text = s
					.focused()
					.and_then(|p| p.term.as_ref())
					.and_then(|t| t.screen().selection_text())
					.filter(|t| !t.is_empty());
				if let (Some(text), Some(pane)) = (text, s.focus_id()) {
					super::ask::paste(app, pane, &text, Vec::new());
				}
			},
			Self::Find => {
				palette::close(app);
				let block = super::sqlite::find(app);
				let block = block || super::notebook::find(app);
				let block = block || super::board::find(app) || super::profiler::focus_filter(app);
				if !block && !super::procs::focus_filter(app) {
					find::open(app);
				}
				return;
			},
			Self::LineUp => scroll(app, Scroll::Lines(1)),
			Self::LineDown => scroll(app, Scroll::Lines(-1)),
			Self::PageUp => scroll(app, Scroll::Pages(1)),
			Self::PageDown => scroll(app, Scroll::Pages(-1)),
			Self::ScrollTop => scroll(app, Scroll::Top),
			Self::ScrollBottom => scroll(app, Scroll::Bottom),
			Self::PromptUp | Self::PromptDown => {
				let delta = if self == Self::PromptUp { -1 } else { 1 };
				jump_prompt(app, delta);
				return;
			},
			Self::ReplyStart => {
				jump_reply(app);
				return;
			},
			Self::OpenScrollback => open_scrollback(app),
			Self::FoldOutput => {
				fold_output(app);
				return;
			},
			Self::Clear => {
				if let Some(id) = s.focus_id() {
					// The phone asks first, naming what goes.
					if super::phone::on(app) {
						palette::close(app);
						super::term_run::confirm_clear(app, id);
						return;
					}
					app.session.clear(id);
				}
			},
			Self::Restart => {
				if let Some(id) = s.focus_id() {
					s.restart(id);
				}
			},
			Self::FontUp => s.zoom_font(font.saturating_add(FONT_STEP)),
			Self::FontDown => s.zoom_font(font.saturating_sub(FONT_STEP)),
			Self::FontReset => s.reset_font(),
			Self::Theme => {
				palette::close(app);
				theme_picker::open(app);
				return;
			},
			Self::Opacity => {
				super::glass::open(app, super::glass::Knob::Opacity);
				return;
			},
			Self::Blur => {
				super::glass::open(app, super::glass::Knob::Blur);
				return;
			},
			Self::Appearance(appearance) => s.set_appearance(appearance),
			Self::CopyOnSelect => s.toggle_copy_on_select(),
			Self::Contrast => s.cycle_contrast(),
			Self::NativeSurfaces => s.toggle_native_surfaces(),
			Self::SurfaceHeadings(headings) => s.set_surface_headings(headings),
			Self::SurfaceDiffs => s.toggle_surface_diffs(),
			Self::SurfaceFold => s.toggle_surface_fold(),
			Self::ExpandThoughts => s.toggle_expand_thoughts(),
			Self::ComposerText => s.toggle_composer_text(),
			Self::Chat(chat) => s.set_surface_chat(chat),
			Self::NativePrompt => s.toggle_native_prompt(),
			Self::PromptStyle => {
				prefs::open(app, Some(prefs::Page::Terminal));
				return;
			},
			Self::PromptPart(part) => s.set_prompt_parts(part.next(&s.settings.prompt_config())),
			Self::PromptCollapse => {
				let mut parts = s.settings.prompt_parts.clone();
				parts.collapse = !parts.collapse;
				s.set_prompt_parts(parts);
			},
			Self::PromptSegments => {
				prefs::open_prompt_segments(app);
				return;
			},
			Self::NextLayout => s.set_layout(s.settings.layout.next()),
			Self::Layout(layout) => s.set_layout(layout),
			Self::OpenConfig => open_config(app),
			Self::ReloadConfig => {
				s.reload_settings();
				super::keys::apply(app);
				stencil_kit::toast(&mut app.ui, "Reloaded settings", "settings.json");
			},
			Self::ReloadPlugins => {
				s.reload_plugins();
				crate::plugins::reload(app);
			},
			Self::OpenLogs => {
				palette::close(app);
				open_logs(app);
				return;
			},
			Self::OpenAppData => {
				palette::close(app);
				open_app_data(app);
				return;
			},
			Self::Quit => app.quit = true,
			Self::Inbox => {
				super::inbox::toggle(app);
				return;
			},
			Self::ClearInbox => {
				super::inbox::clear_all(app);
				return;
			},
			Self::Peek => {
				super::peek::toggle_peek(app);
				return;
			},
			Self::ParkPane => {
				palette::close(app);
				super::park::park_focused(app);
				return;
			},
			Self::ParkedPanes => {
				palette::close(app);
				super::park::raise(app);
				return;
			},
			Self::MissionControl => {
				super::peek::toggle_mission(app);
				return;
			},
			Self::ToggleTabOrientation => {
				palette::close(app);
				vtabs::toggle(app);
				return;
			},
			Self::Tabs(tabs) => {
				palette::close(app);
				if app.session.settings.tabs != tabs {
					vtabs::toggle(app);
				}
				return;
			},
			Self::Sidebar => {
				palette::close(app);
				super::sidebar::toggle(app);
			},
			Self::ShowPreviousTab => {
				s.show_previous_tab();
			},
			Self::TidyTabTitle => {
				if let Some((name, before)) = s.tidy_tab_title() {
					let sub = format!("was “{before}” · rename to undo");
					stencil_kit::toast(&mut app.ui, &format!("Tab is now “{name}”"), &sub);
				}
			},
			Self::CopySessionLink => {
				palette::close(app);
				#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
				super::session_link::copy(app);
			},
			Self::PaneHeaders(heads) => s.set_pane_headers(heads),
			Self::WidgetLook(look) => s.set_widget_look(look),
			Self::WidgetBar => {
				palette::close(app);
				super::widgets::toggle(app);
			},
			Self::EditWidgets => {
				palette::close(app);
				super::widgets::edit(app);
			},
			Self::InterfaceStyle => {
				picker::open_style(app);
				return;
			},
			Self::GotoDirectory => {
				picker::open_browse(app, picker::Browse::Goto);
				return;
			},
			Self::InsertPath => {
				picker::open_browse(app, picker::Browse::Insert);
				return;
			},
			Self::Files => {
				palette::close(app);
				super::files::toggle(app);
				return;
			},
			Self::FocusFiles => {
				palette::close(app);
				super::files::focus(app);
				return;
			},
			Self::FocusTabs => {
				palette::close(app);
				super::tabbar::focus_tabs(app);
				return;
			},
			Self::RevealActiveFile => {
				palette::close(app);
				super::files::reveal_active(app, true);
				return;
			},
			Self::RevealCwd => {
				palette::close(app);
				super::files::reveal_cwd(app);
				return;
			},
			Self::FilesPin => {
				palette::close(app);
				super::files::set_open(app, true);
				super::files::toggle_pin(app);
				return;
			},
			Self::OpenFolder => {
				palette::close(app);
				super::files::open_folder(app);
				return;
			},
			Self::FilesUpload => {
				palette::close(app);
				#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
				super::files::ops::upload_files(app, true);
				return;
			},
			Self::FilesDownload => {
				palette::close(app);
				#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
				super::files::ops::download(app);
				return;
			},
			Self::FilesFilter => {
				palette::close(app);
				super::files::set_open(app, true);
				app.render();
				super::files::input::open_filter(app);
				return;
			},
			Self::FilesCollapseAll => {
				palette::close(app);
				super::files::collapse_all(app);
				return;
			},
			Self::FilesToggleHidden => {
				s.settings.file_tree.hidden = !s.settings.file_tree.hidden;
				s.save_settings();
			},
			Self::MovePane(dir) => {
				s.move_focused(dir);
			},
			Self::MovePaneToTab => {
				picker::open_move(app);
				return;
			},
			Self::MovePaneToSession => {
				picker::open_move_to_session(app);
				return;
			},
			Self::MovePaneToWindow => {
				if let Some(pane) = app.session.focus_id() {
					picker::open_move_to_window(app, super::windows::Moving::Pane(pane));
				}
				return;
			},
			Self::MoveTabToWindow => {
				if let Some(tab) = app.session.tab().map(|t| t.id) {
					picker::open_move_to_window(app, super::windows::Moving::Tab(tab));
				}
				return;
			},
			Self::SwitchHostWindow => {
				#[cfg(not(target_arch = "wasm32"))]
				picker::open_host_windows(app, app.session.current_host());
				return;
			},
			Self::SwitchHost => {
				hosts::open_pick(app, hosts::Pick::Switch);
				return;
			},
			Self::AddRemoteHost => {
				hosts::open_dialog(app, "");
				return;
			},
			Self::ConnectMobile => {
				#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
				super::pair::open(app);
				return;
			},
			Self::NewSessionOnHost => {
				hosts::open_pick(app, hosts::Pick::NewSession);
				return;
			},
			Self::DisconnectHost => {
				hosts::open_pick(app, hosts::Pick::Disconnect);
				return;
			},
			Self::ForgetHost => {
				hosts::open_pick(app, hosts::Pick::Forget);
				return;
			},
			Self::UpdateRemoteHost => {
				hosts::open_pick(app, hosts::Pick::Update);
				return;
			},
			Self::SendToCloud => {
				palette::close(app);
				#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
				super::cloud::start(app);
				return;
			},
			Self::BringBackFromCloud => {
				palette::close(app);
				#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
				super::cloud::bring_back(app);
				return;
			},
			Self::CloudEnvironment => {
				palette::close(app);
				#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
				super::cloud_env::open(app);
				return;
			},
			Self::SetUpCloudEnvironment => {
				palette::close(app);
				#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
				super::cloud::set_up(app);
				return;
			},
			Self::Preferences => {
				prefs::toggle(app);
				return;
			},
			Self::Clawdi => s.set_clawdi(!s.settings.clawdi),
			Self::Fps => {
				#[cfg(feature = "devtools")]
				stencil_devtools::fps::toggle(&mut app.ui);
				return;
			},
			Self::Devtools => {
				#[cfg(all(feature = "devtools", not(target_arch = "wasm32")))]
				stencil_devtools::toggle(&app.ui);
				return;
			},
			Self::Screenshot => {
				screenshot(app);
				return;
			},
			Self::ShowCommands => {
				palette::toggle_scope(app, palette::Scope::Commands);
				return;
			},
			Self::OpenFile => {
				palette::open_scope(app, palette::Scope::Files);
				return;
			},
			Self::SearchProject => {
				palette::open_scope(app, palette::Scope::Search);
				return;
			},
			Self::NewNote => {
				palette::close(app);
				super::file::new_note(app);
				return;
			},
			Self::ReleaseNotes => {
				palette::close(app);
				if let Some(notes) =
					crate::changelog::releases(crate::changelog::CHANGELOG, crate::VERSION)
				{
					let _ = super::file::seeded_note(app, notes);
				}
				return;
			},
			Self::MacosPermissions => {
				palette::close(app);
				#[cfg(target_os = "macos")]
				super::permissions::open(app);
				return;
			},
			Self::Help => {
				palette::close(app);
				app.system.open_url(DOCS_URL);
				return;
			},
			Self::SessionNote => {
				palette::close(app);
				if app.session.session_note().is_some() {
					app.render();
				}
				return;
			},
			Self::PaneNote => {
				palette::close(app);
				if app.session.pane_note().is_some() {
					app.render();
				}
				return;
			},
			Self::ReopenClosedTab => {
				palette::close(app);
				app.session.reopen_closed_tab(None);
			},
			Self::ReopenNote => {
				palette::close(app);
				if !super::canvas::reopen_last(app) {
					super::file::reopen_last_note(app);
				}
				return;
			},
			Self::Save
			| Self::SaveAs
			| Self::Revert
			| Self::ToggleSource
			| Self::GoToLine
			| Self::ToggleWrap
			| Self::NextChange
			| Self::PrevChange
			| Self::FoldAll
			| Self::UnfoldAll
			| Self::ReopenWithEncoding
			| Self::LineEndings
			| Self::BrowseFolder
			| Self::RevealFile
			| Self::OpenFileOutside
			| Self::CopyFilePath => {
				palette::close(app);
				super::file::command(app, self);
				return;
			},
			// A file block's selection, or a git diff's.
			Self::SendSelectionToAgent => {
				palette::close(app);
				super::file::send::send(app);
				return;
			},
			Self::SignIn => {
				palette::close(app);
				super::account::sign_in(app, false);
				return;
			},
			Self::SignOut => {
				palette::close(app);
				super::account::sign_out(app);
				return;
			},
			Self::RestartSessionDaemon => {
				palette::close(app);
				#[cfg(not(target_arch = "wasm32"))]
				super::daemon::restart(app);
				return;
			},
			Self::InstallOmp
			| Self::CheckOmpUpdates
			| Self::StopManagingOmp
			| Self::InstallOvnfs
			| Self::CheckOvnfsUpdates
			| Self::StopManagingOvnfs
			| Self::InstallAbkit
			| Self::CheckAbkitUpdates
			| Self::StopManagingAbkit => {
				palette::close(app);
				#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
				match self {
					Self::InstallOmp | Self::InstallOvnfs | Self::InstallAbkit => {
						super::managed::install(app, self.tool());
					},
					Self::CheckOmpUpdates | Self::CheckOvnfsUpdates | Self::CheckAbkitUpdates => {
						super::managed::check(app, self.tool());
					},
					_ => super::managed::stop(app, self.tool()),
				}
			},
			Self::CheckForUpdates | Self::RestartToUpdate | Self::RestartTern => {
				palette::close(app);
				#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
				match self {
					Self::RestartToUpdate => super::update::restart(app),
					Self::RestartTern => super::update::relaunch(app),
					_ => super::update::check(app),
				}
			},
		}
		app.render();
	}
}

/// Takes a framed screenshot of the window ([`super::screenshot`]).
#[cfg(not(target_arch = "wasm32"))]
fn screenshot(app: &mut Tern) {
	super::screenshot::take(app);
	app.render();
}

/// A browser tab cannot read its canvas back: says so.
#[cfg(target_arch = "wasm32")]
fn screenshot(app: &mut Tern) {
	stencil_kit::toast_level(
		&mut app.ui,
		stencil_kit::ToastLevel::Info,
		"Screenshots need the Tern app",
		"A browser tab cannot read its window back",
	);
}

/// Scrolls the focused pane's view through its grid (surface blocks count
/// by the pixel).
fn scroll(app: &mut Tern, by: Scroll) {
	let Some(id) = app.session.focus_id() else {
		return;
	};
	let Tern { ui, session, stage, .. } = app;
	let (Some(term), Some(grid)) =
		(session.pane_mut(id).and_then(|p| p.term.as_mut()), stage.grid_mut(id))
	else {
		return;
	};
	let page = i32::from(term.screen().rows().saturating_sub(1).max(1));
	match by {
		Scroll::Lines(n) => grid.scroll_by(ui, term, n),
		Scroll::Pages(n) => grid.scroll_by(ui, term, n.saturating_mul(page)),
		Scroll::Top => grid.scroll_by(ui, term, i32::MAX),
		Scroll::Bottom => grid.scroll_to_end(ui, term),
	}
}

/// Scrolls the focused pane `delta` prompts (shell integration marks).
fn jump_prompt(app: &mut Tern, delta: i32) {
	let Some(id) = app.session.focus_id() else {
		return;
	};
	let Tern { ui, session, stage, .. } = app;
	if let (Some(term), Some(grid)) =
		(session.pane_mut(id).and_then(|p| p.term.as_mut()), stage.grid_mut(id))
	{
		grid.scroll_to_prompt(ui, term, delta);
	}
}

/// Scrolls the focused pane's chat to the start of the reply above its
/// view ([`stencil_termview::Grid::scroll_to_reply`]).
fn jump_reply(app: &mut Tern) {
	let Some(id) = app.session.focus_id() else {
		return;
	};
	let Tern { ui, session, stage, .. } = app;
	if let (Some(term), Some(grid)) =
		(session.pane_mut(id).and_then(|p| p.term.as_mut()), stage.grid_mut(id))
	{
		grid.scroll_to_reply(ui, term);
	}
}

/// Folds or unfolds the long command output nearest the focused pane's
/// view ([`stencil_termview::Grid::toggle_fold`]).
fn fold_output(app: &mut Tern) {
	let Some(id) = app.session.focus_id() else {
		return;
	};
	let Tern { ui, session, stage, .. } = app;
	if let (Some(term), Some(grid)) =
		(session.pane_mut(id).and_then(|p| p.term.as_mut()), stage.grid_mut(id))
	{
		grid.toggle_fold(ui, term);
	}
}

/// Writes command output a pane's scrollback keeps only in part (the
/// whole of it, [`stencil_termview::TermHost::grid_output`]) to a
/// temporary file and opens it in the default editor, as
/// [`open_scrollback`] does the scrollback.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn open_output(app: &mut Tern, pane: u64, text: String) {
	let path = std::env::temp_dir().join(format!(
		"tern-output-{}-{pane}-{}.txt",
		std::process::id(),
		jiff::Timestamp::now().as_millisecond()
	));
	match std::fs::write(&path, text) {
		Ok(()) => app.system.open_path(path),
		Err(error) => stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Error,
			"Could not write the command's output",
			&error.to_string(),
		),
	}
}

/// A browser tab has no files or editors: says so.
#[cfg(target_arch = "wasm32")]
pub(crate) fn open_output(app: &mut Tern, _pane: u64, _text: String) {
	stencil_kit::toast_level(
		&mut app.ui,
		stencil_kit::ToastLevel::Info,
		"The whole output needs the Tern app",
		"A browser tab has no editor to open it in",
	);
}

/// Writes the focused pane's scrollback to a temporary file and opens it in
/// the default editor.
#[cfg(not(target_arch = "wasm32"))]
fn open_scrollback(app: &mut Tern) {
	let Some(pane) = app.session.focused() else {
		return;
	};
	let Some(text) = pane.term.as_ref().map(|t| t.screen().scrollback_text()) else {
		return;
	};
	let path =
		std::env::temp_dir().join(format!("tern-scrollback-{}-{}.txt", std::process::id(), pane.id));
	match std::fs::write(&path, text) {
		Ok(()) => app.system.open_path(path),
		Err(error) => stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Error,
			"Could not write the scrollback",
			&error.to_string(),
		),
	}
}

/// A browser tab has no files or editors: says so.
#[cfg(target_arch = "wasm32")]
fn open_scrollback(app: &mut Tern) {
	stencil_kit::toast_level(
		&mut app.ui,
		stencil_kit::ToastLevel::Info,
		"Open scrollback needs the Tern app",
		"A browser tab has no editor to open it in",
	);
}

/// Opens `settings.json` (saving the current settings first so it exists).
fn open_config(app: &mut Tern) {
	app.session.save_settings();
	if let Some(dir) = settings::config_dir() {
		app.system.open_path(dir.join("settings.json"));
	}
}

/// The live state snapshot's name in the log folder ([`open_logs`]).
#[cfg(not(target_arch = "wasm32"))]
const STATE_SNAPSHOT: &str = "tern-state.json";

/// Open logs and app state: writes the log's buffered lines out and a
/// snapshot of what Tern shows (`Tern::state`, the control protocol's
/// `state`) with the folders Tern keeps its files in to `tern-state.json`
/// in the log folder, then opens the folder in Files and the snapshot in a
/// preview block. The snapshot holds the running command line and the
/// selection: it is written only when asked for.
#[cfg(not(target_arch = "wasm32"))]
fn open_logs(app: &mut Tern) {
	use stencil_sys::user::Env;

	use super::file::{FileRef, Open, Where};

	let Some(dir) = stencil_trace::log_dir().map(std::path::Path::to_path_buf) else {
		stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Info,
			"Tern keeps no logs here",
			"There is no home folder to keep them in",
		);
		return;
	};
	stencil_trace::flush();
	let shown = |dir: Option<std::path::PathBuf>| dir.map(|d| d.display().to_string());
	let snapshot = serde_json::json!({
		"written": jiff::Zoned::now().to_string(),
		"pid": std::process::id(),
		"folders": {
			"logs": dir.display().to_string(),
			"state": shown(crate::daemon::state_dir()),
			"settings": shown(settings::config_dir()),
			"cache": shown(Env::current().cache_dir("Tern")),
		},
		"state": app.state(),
	});
	let path = dir.join(STATE_SNAPSHOT);
	let written = std::fs::create_dir_all(&dir).and_then(|()| {
		let text = serde_json::to_string_pretty(&snapshot).map_err(std::io::Error::other)?;
		std::fs::write(&path, text)
	});
	super::files::open_dir(app, &FileRef::local(dir));
	match written {
		Ok(()) => {
			super::file::open(app, Open::new(FileRef::local(path), Where::Preview));
		},
		Err(error) => {
			tracing::warn!(path = %path.display(), error = %error, "cannot write the state snapshot");
			stencil_kit::toast_level(
				&mut app.ui,
				stencil_kit::ToastLevel::Error,
				"Could not write the app state",
				&error.to_string(),
			);
		},
	}
}

/// A browser tab keeps its log in the browser's console: says so.
#[cfg(target_arch = "wasm32")]
fn open_logs(app: &mut Tern) {
	stencil_kit::toast_level(
		&mut app.ui,
		stencil_kit::ToastLevel::Info,
		"The log is in the browser's console",
		"localStorage.STENCIL_LOG sets what it shows",
	);
}

/// Open app data folder: Tern's state folder in Files (the session
/// daemon's state, hot-exit journals, the crash log; settings.json too on
/// macOS).
#[cfg(not(target_arch = "wasm32"))]
fn open_app_data(app: &mut Tern) {
	match crate::daemon::state_dir() {
		Some(dir) => super::files::open_dir(app, &super::file::FileRef::local(dir)),
		None => stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Info,
			"Tern keeps no app data here",
			"There is no home folder to keep it in",
		),
	}
}

/// A browser tab keeps no files.
#[cfg(target_arch = "wasm32")]
fn open_app_data(app: &mut Tern) {
	stencil_kit::toast_level(
		&mut app.ui,
		stencil_kit::ToastLevel::Info,
		"App data needs the Tern app",
		"A browser tab keeps no files",
	);
}

/// Selects all of the focused terminal's text: its composer's while native
/// editing applies there, else everything its scrollback and screen hold.
/// False when no terminal grid holds the keys.
pub fn select_all(app: &mut Tern) -> bool {
	let Some(id) = super::composer::focused_grid(app) else {
		return false;
	};
	if super::composer::run(app, stencil_ui::EditCommand::SelectAll) {
		return true;
	}
	if let Some(stencil_termview::GridMut { ui, grid, term: Some(term) }) =
		stencil_termview::TermHost::grid(app, id)
	{
		grid.select_all(ui, term);
	}
	true
}

/// Moves focus to the pane in direction `dir`.
///
/// The Files pane, left of the stage, is the left edge's neighbor while
/// [`settings::Settings::focus_enters_files`] is on: ← from a block along
/// that edge goes into it while it shows. → from it goes back to the block
/// along that edge focused last, either way. With nothing further that
/// way, a move along the tab list (←/→ under tabs along the top, ↑/↓ beside
/// side tabs) selects the previous or next tab while
/// [`settings::Settings::focus_crosses_tabs`] is on
/// ([`Session::cross_tab`](crate::session::Session::cross_tab)).
pub fn focus_dir(app: &mut Tern, dir: Dir) {
	if super::files::has_focus(app) {
		let moved = if dir == Dir::Right {
			app.session.focus_edge(Dir::Left)
		} else {
			crosses_tabs(app, dir) && app.session.cross_tab(dir)
		};
		if moved {
			app.ui.blur();
			app.render();
			super::stage::focus_grid(app);
		}
		return;
	}
	if app.session.focus_dir(dir) {
		app.render();
	} else if dir == Dir::Left
		&& app.session.settings.focus_enters_files
		&& super::files::shows(app)
	{
		super::files::enter(app);
	} else if crosses_tabs(app, dir) && app.session.cross_tab(dir) {
		app.render();
	}
}

/// Whether a focus move in direction `dir` that finds nothing goes on to
/// the next tab: [`settings::Settings::focus_crosses_tabs`] is on and `dir`
/// runs along the tab list.
fn crosses_tabs(app: &Tern, dir: Dir) -> bool {
	let along = if vtabs::vertical(app) {
		Axis::Column
	} else {
		Axis::Row
	};
	app.session.settings.focus_crosses_tabs && dir.axis() == along
}

/// Moves the focused pane's nearest divider in direction `dir`.
pub fn resize(app: &mut Tern, dir: Dir) {
	if super::pip::focused(app) {
		super::pip::key_resize(app, dir);
		return;
	}
	let floor = super::stage::floor(app);
	app.session.resize(dir, floor);
	app.render();
}
