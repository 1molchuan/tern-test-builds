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

use std::{borrow::Cow, sync::LazyLock};

use stencil_hash::HashMap;
use stencil_surface::Chat;
use stencil_tern_icons::Icon;
use stencil_ui::Shortcut;

use super::{Tern, find, hosts, keymap, menus, palette, picker, prefs, theme_picker, vtabs};
use crate::{
	layout::{Axis, Corner, Dir, Share},
	session::Scroll,
	settings::{
		self, BlockKind, FocusEdge, Headings, Layout, MarkdownColors, PaneHeaders, TabOrientation,
		ThemePref, prompt::Part as PromptPart,
	},
	widgets::Look,
};

/// Tern's documentation site (`docs/book.toml` publishes it there).
pub const DOCS_URL: &str = "https://docs.stencil.so/tern/";

/// The Custom Syntax Highlighting guide: how to give Tern a language.
pub const SYNTAXES_GUIDE_URL: &str = "https://docs.stencil.so/tern/guides/syntaxes.html";

/// Returns `$keywords` when provided, else an empty slice.
macro_rules! or_empty_keywords {
	($_id:expr) => {
		&[]
	};
	($_id:expr, $keywords:expr) => {
		$keywords
	};
}

/// Macro helper tying a command entry to its id in const contexts.
const fn entry_value(command: Command, _id: &str) -> Command {
	command
}

/// Macro helper counting command entries in const contexts.
const fn entry_one(_id: &str) -> usize {
	1
}

macro_rules! localized_keywords {
	($id:expr, $key:literal) => {
		stencil_i18n::tr!($key)
	};
	($id:expr) => {
		Cow::Borrowed("")
	};
}

/// Declares [`Command`] and its single-source descriptor tables:
/// [`Command::ALL`], [`Command::id`], [`Command::label`],
/// [`Command::keywords`], and [`Command::icon`].
macro_rules! define_commands {
	(
		$(
			$(#[$doc:meta])*
			$variant:ident $( ( $arg_ty:ty ) )? => [
				$(
					$( ( $($arg:tt)+ ) => )? {
						id: $id:expr,
						label: $label:expr,
						localized: $localized:expr,
						icon: $icon:expr,
						$( keywords: $keywords:expr, localized_keywords: $localized_keywords:literal, )?
					}
				),+ $(,)?
			]
		),* $(,)?
	) => {
		/// An app command.
		#[derive(Clone, Copy, Debug, PartialEq, Eq)]
		pub enum Command {
			$(
				$(#[$doc])*
				$variant $( ( $arg_ty ) )?,
			)*
		}

		/// Total number of concrete command entries in [`Command::ALL`].
		const COMMAND_COUNT: usize = 0 $( $( + entry_one($id) )+ )*;

		impl Command {
			/// Palette order.
			pub const ALL: [Self; COMMAND_COUNT] = [
				$(
					$(
						entry_value(Self::$variant $( ( $($arg)+ ) )?, $id),
					)+
				)*
			];

			/// Canonical English palette label.
			pub const fn english_label(self) -> &'static str {
				match self {
					$(
						$(
							Self::$variant $( ( $($arg)+ ) )? => $label,
						)+
					)*
				}
			}
			/// Palette label.
			pub fn label(self) -> Cow<'static, str> {
				match self {
					$(
						$(
							Self::$variant $( ( $($arg)+ ) )? => $localized,
						)+
					)*
				}
			}

			/// Localized aliases, separated by `|`; canonical aliases stay searchable too.
			pub fn localized_keywords(self) -> Cow<'static, str> {
				match self {
					$(
						$(
							Self::$variant $( ( $($arg)+ ) )? => localized_keywords!($id $(, $localized_keywords)?),
						)+
					)*
				}
			}

			/// Words the palette finds it by besides its label.
			pub const fn keywords(self) -> &'static [&'static str] {
				match self {
					$(
						$(
							Self::$variant $( ( $($arg)+ ) )? => or_empty_keywords!($id $(, $keywords)?),
						)+
					)*
				}
			}

			/// Its name in the keymap (`settings.json` `keybinds`, see `keymap`).
			pub const fn id(self) -> &'static str {
				match self {
					$(
						$(
							Self::$variant $( ( $($arg)+ ) )? => $id,
						)+
					)*
				}
			}

			/// Palette icon.
			pub const fn icon(self) -> Icon {
				match self {
					$(
						$(
							Self::$variant $( ( $($arg)+ ) )? => $icon,
						)+
					)*
				}
			}
		}
	};
}

/// O(1) index of [`Command::ALL`] by [`Command::id`].
static BY_ID: LazyLock<HashMap<&'static str, Command>> = LazyLock::new(|| {
	Command::ALL
		.into_iter()
		.map(|command| (command.id(), command))
		.collect()
});

define_commands! {
	/// Open a tab in the focused pane's directory.
	NewTab => [{
		id: "new_tab",
		label: "New tab",
		localized: stencil_i18n::tr!("core.commands.new_tab"),
		icon: Icon::Plus,
	}],
	/// Open another window with sessions of its own, kept apart from this
	/// window's by the session daemon ([`super::windows`]).
	NewWindow => [{
		id: "new_window",
		label: "New window",
		localized: stencil_i18n::tr!("core.commands.new_window"),
		icon: Icon::Plus,
	}],
	/// The quick terminal: keep its focused terminal as a tab of the main
	/// window, its program running on ([`super::quick::keep`]).
	KeepQuick => [{
		id: "keep_quick",
		label: "Keep as a tab in the main window",
		localized: stencil_i18n::tr!("core.commands.keep_quick"),
		icon: Icon::Expand,
	}],
	/// Show Carly, the assistant, with the keys in her field; hide her when
	/// she shows ([`super::carly`]).
	Carly => [{
		id: "carly",
		label: "Ask Carly…",
		localized: stencil_i18n::tr!("core.commands.carly"),
		icon: Icon::Sparkle,
	}],
	/// Start a new conversation with Carly (she saves what matters from the
	/// last one first).
	CarlyNewConversation => [{
		id: "carly_new_conversation",
		label: "Carly: New conversation",
		localized: stencil_i18n::tr!("core.commands.carly_new_conversation"),
		icon: Icon::Sparkle,
	}],
	/// Open Carly's scheduled tasks in Settings.
	CarlyTasks => [{
		id: "carly_tasks",
		label: "Carly: Scheduled tasks",
		localized: stencil_i18n::tr!("core.commands.carly_tasks"),
		icon: Icon::Sparkle,
	}],
	/// Open a Carly block beside the focused one: the conversation with
	/// Carly as a chat ([`super::carly::block`]).
	NewCarlyBlock => [{
		id: "new_carly_block",
		label: "New Carly block",
		localized: stencil_i18n::tr!("core.commands.new_carly_block"),
		icon: Icon::Message,
		keywords: &["chat", "messages", "assistant"],
		localized_keywords: "core.command_keywords.new_carly_block",
	}],
	/// Open the palette's session switcher.
	SwitchSession => [{
		id: "switch_session",
		label: "Switch session…",
		localized: stencil_i18n::tr!("core.commands.switch_session"),
		icon: Icon::Layers,
	}],
	/// Open the palette's Panes scope: every session's panes, ↵ switching
	/// to the pane's session.
	FindPane => [{
		id: "find_pane",
		label: "Find pane in all sessions…",
		localized: stencil_i18n::tr!("core.commands.find_pane"),
		icon: Icon::Search,
		keywords: &["search panes", "go to pane", "tabs", "every session"],
		localized_keywords: "core.command_keywords.find_pane",
	}],
	/// Open the palette's Running scope: the panes of every session where a
	/// command or an agent works, or a program waits on you.
	ShowRunning => [{
		id: "show_running",
		label: "Show running tabs…",
		localized: stencil_i18n::tr!("core.commands.show_running"),
		icon: Icon::Activity,
		keywords: &["active", "busy", "working", "agents", "filter tabs", "every session"],
		localized_keywords: "core.command_keywords.show_running",
	}],
	/// Create a session with a random name and switch to it.
	NewSession => [{
		id: "new_session",
		label: "New session",
		localized: stencil_i18n::tr!("core.commands.new_session"),
		icon: Icon::Plus,
	}],
	/// Rename the current session.
	RenameSession => [{
		id: "rename_session",
		label: "Rename session…",
		localized: stencil_i18n::tr!("core.commands.rename_session"),
		icon: Icon::Pen,
	}],
	/// Lock (or unlock) the current session against closing
	/// ([`super::guard`]).
	LockSession => [{
		id: "lock_session",
		label: "Lock session",
		localized: stencil_i18n::tr!("core.commands.lock_session"),
		icon: Icon::Lock,
	}],
	/// Close the current session and end its programs.
	CloseSession => [{
		id: "close_session",
		label: "Close session",
		localized: stencil_i18n::tr!("core.commands.close_session"),
		icon: Icon::X,
	}],
	/// Move the current session up in the switcher (and the vertical tab
	/// list), among its host's sessions.
	MoveSessionUp => [{
		id: "move_session_up",
		label: "Move session up",
		localized: stencil_i18n::tr!("core.commands.move_session_up"),
		icon: Icon::ChevUp,
	}],
	/// Move the current session down in the switcher (and the vertical tab
	/// list), among its host's sessions.
	MoveSessionDown => [{
		id: "move_session_down",
		label: "Move session down",
		localized: stencil_i18n::tr!("core.commands.move_session_down"),
		icon: Icon::Chev,
	}],
	/// Fold every session's group in the vertical tab list.
	CollapseAllSessions => [{
		id: "collapse_all_sessions",
		label: "Collapse all sessions",
		localized: stencil_i18n::tr!("core.commands.collapse_all_sessions"),
		icon: Icon::ChevUp,
	}],
	/// Unfold every session's group in the vertical tab list.
	ExpandAllSessions => [{
		id: "expand_all_sessions",
		label: "Expand all sessions",
		localized: stencil_i18n::tr!("core.commands.expand_all_sessions"),
		icon: Icon::Chev,
	}],
	/// Open the palette's host switcher (the Hosts scope).
	SwitchHost => [{
		id: "switch_host",
		label: "Switch host…",
		localized: stencil_i18n::tr!("core.commands.switch_host"),
		icon: Icon::Server,
	}],
	/// Pick which of the current remote host's windows this window shows.
	SwitchHostWindow => [{
		id: "switch_host_window",
		label: "Switch host window…",
		localized: stencil_i18n::tr!("core.commands.switch_host_window"),
		icon: Icon::Monitor,
	}],
	/// Connect to a remote host (address or a tailnet peer).
	AddRemoteHost => [{
		id: "add_remote_host",
		label: "Add remote host…",
		localized: stencil_i18n::tr!("core.commands.add_remote_host"),
		icon: Icon::Plus,
	}],
	/// Show a QR code the phone's camera scans to connect to this machine.
	ConnectMobile => [{
		id: "connect_mobile",
		label: "Connect from mobile…",
		localized: stencil_i18n::tr!("core.commands.connect_mobile"),
		icon: Icon::Smartphone,
	}],
	/// Pick a host to open a new session on.
	NewSessionOnHost => [{
		id: "new_session_on_host",
		label: "New session on host…",
		localized: stencil_i18n::tr!("core.commands.new_session_on_host"),
		icon: Icon::Plus,
	}],
	/// Pick a remote host to disconnect from.
	DisconnectHost => [{
		id: "disconnect_host",
		label: "Disconnect from host…",
		localized: stencil_i18n::tr!("core.commands.disconnect_host"),
		icon: Icon::X,
	}],
	/// Pick a saved host that is not connected to forget.
	ForgetHost => [{
		id: "forget_host",
		label: "Forget saved host…",
		localized: stencil_i18n::tr!("core.commands.forget_host"),
		icon: Icon::Trash,
		keywords: &["remove", "delete", "remote"],
		localized_keywords: "core.command_keywords.forget_host",
	}],
	/// Pick a remote host running an older Tern to update.
	UpdateRemoteHost => [{
		id: "update_remote_host",
		label: "Update remote host…",
		localized: stencil_i18n::tr!("core.commands.update_remote_host"),
		icon: Icon::Download,
	}],
	/// Send the active tab — its checkouts, panes and omp conversations — to a
	/// cloud machine and open it there.
	SendToCloud => [{
		id: "send_to_cloud",
		label: "Send to cloud",
		localized: stencil_i18n::tr!("core.commands.send_to_cloud"),
		icon: Icon::Rocket,
	}],
	/// Return the cloud tab and its conversations to this computer.
	BringBackFromCloud => [{
		id: "bring_back_from_cloud",
		label: "Bring back from cloud",
		localized: stencil_i18n::tr!("core.commands.bring_back_from_cloud"),
		icon: Icon::Download,
	}],
	/// Edit the focused checkout's cloud environment: the setup its machines
	/// start ready from ([`super::cloud_env`]).
	CloudEnvironment => [{
		id: "cloud_environment",
		label: "Cloud environment…",
		localized: stencil_i18n::tr!("core.commands.cloud_environment"),
		icon: Icon::Box,
	}],
	/// Have omp draft the focused checkout's cloud environment on a fresh
	/// machine while you watch ([`crate::cloud::discover`]).
	SetUpCloudEnvironment => [{
		id: "set_up_cloud_environment",
		label: "Set up cloud environment…",
		localized: stencil_i18n::tr!("core.commands.set_up_cloud_environment"),
		icon: Icon::Sparkle,
	}],
	/// Open a shell block beside the focused one.
	NewShellBlock => [{
		id: "new_shell_block",
		label: "New shell block",
		localized: stencil_i18n::tr!("core.commands.new_shell_block"),
		icon: Icon::Terminal,
	}],
	/// Open an agent block beside the focused one.
	NewAgentBlock => [{
		id: "new_agent_block",
		label: "New agent block",
		localized: stencil_i18n::tr!("core.commands.new_agent_block"),
		icon: Icon::Sparkle,
	}],
	/// Open a blank browser block beside the focused one, its address field
	/// focused.
	NewBrowserBlock => [{
		id: "new_browser_block",
		label: "New browser block…",
		localized: stencil_i18n::tr!("core.commands.new_browser_block"),
		icon: Icon::Globe,
	}],
	/// Open the focused pane's selected address (else a blank page) in a
	/// browser block beside it.
	OpenUrlInSplit => [{
		id: "open_url_in_split",
		label: "Open URL in split",
		localized: stencil_i18n::tr!("core.commands.open_url_in_split"),
		icon: Icon::Link,
	}],
	/// Open a blank browser block floating over the focused one.
	NewBrowserPip => [{
		id: "new_browser_pip",
		label: "New browser picture in picture",
		localized: stencil_i18n::tr!("core.commands.new_browser_pip"),
		icon: Icon::Pip,
	}],
	/// Open the focused pane's selected address in a picture in picture.
	OpenUrlInPip => [{
		id: "open_url_in_pip",
		label: "Open URL in picture in picture",
		localized: stencil_i18n::tr!("core.commands.open_url_in_pip"),
		icon: Icon::Link,
	}],
	/// Open a task-manager block (the machine's processes, Activity Monitor
	/// style) beside the focused one.
	NewTaskManagerBlock => [{
		id: "new_task_manager_block",
		label: "New task-manager block",
		localized: stencil_i18n::tr!("core.commands.new_task_manager_block"),
		icon: Icon::Activity,
	}],
	/// Profile the process selected in the focused task-manager block: a
	/// profile block beside it samples its call stacks into a flame graph
	/// ([`super::profiler`]).
	ProfileProcess => [{
		id: "profile_process",
		label: "Profile process",
		localized: stencil_i18n::tr!("core.commands.profile_process"),
		icon: Icon::Flame,
	}],
	/// Open a screen block beside the focused one: the display of the
	/// machine the current session runs on, live, with control
	/// ([`super::screen`]).
	NewScreenBlock => [{
		id: "new_screen_block",
		label: "New screen block",
		localized: stencil_i18n::tr!("core.commands.new_screen_block"),
		icon: Icon::Monitor,
	}],
	/// Stop the focused screen block controlling its host (view only): the
	/// way out when that host is this machine, whose input comes back to the
	/// block ([`super::screen::release_control`]).
	ReleaseScreen => [{
		id: "release_screen",
		label: "Stop controlling the screen",
		localized: stencil_i18n::tr!("core.commands.release_screen"),
		icon: Icon::Eye,
		keywords: &["release", "escape", "view only", "remote control"],
		localized_keywords: "core.command_keywords.release_screen",
	}],
	/// Show the focused screen block over the whole window, the window full
	/// screen, or put it back ([`super::screen::set_full`]).
	ScreenFullScreen => [{
		id: "screen_full_screen",
		label: "Screen full screen",
		localized: stencil_i18n::tr!("core.commands.screen_full_screen"),
		icon: Icon::FullScreen,
		keywords: &["zoom", "presentation", "remote screen"],
		localized_keywords: "core.command_keywords.screen_full_screen",
	}],
	/// Grab the focused screen block's pointer (its motion drives the
	/// host's pointer, every key but the release chord goes to the host) or
	/// let it go ([`super::screen::grab`]).
	ScreenGrab => [{
		id: "screen_grab",
		label: "Grab the screen's pointer",
		localized: stencil_i18n::tr!("core.commands.screen_grab"),
		icon: Icon::Lock,
		keywords: &["mouse", "capture", "lock", "remote control"],
		localized_keywords: "core.command_keywords.screen_grab",
	}],
	/// Open a git block on the focused pane's checkout beside it
	/// ([`super::git`]).
	NewGitBlock => [{
		id: "new_git_block",
		label: "New git block",
		localized: stencil_i18n::tr!("core.commands.new_git_block"),
		icon: Icon::Branch,
	}],
	/// Open a Files (Explorer/Finder) block in the focused pane's directory
	/// ([`super::explorer`]).
	NewFilesBlock => [{
		id: "new_files_block",
		label: "New files block",
		localized: Cow::Borrowed("New files block"),
		icon: Icon::Folder,
	}],
	/// Review the focused pane's checkout's changes over the tab, or close
	/// the review showing (the Branch widget's click,
	/// [`super::git::review`]).
	ReviewChanges => [{
		id: "review_changes",
		label: "Review changes",
		localized: stencil_i18n::tr!("core.commands.review_changes"),
		icon: Icon::Diff,
	}],
	/// Create a SQLite database (a save dialog) and open it in a SQLite
	/// block.
	NewDatabase => [{
		id: "new_database",
		label: "New database…",
		localized: stencil_i18n::tr!("core.commands.new_database"),
		icon: Icon::Database,
	}],
	/// Open an in-memory SQLite database in a SQLite block.
	NewMemoryDatabase => [{
		id: "new_memory_database",
		label: "New in-memory database",
		localized: stencil_i18n::tr!("core.commands.new_memory_database"),
		icon: Icon::Database,
	}],
	/// Open a SQLite database (or DB4S project) file in a SQLite block.
	OpenDatabase => [{
		id: "open_database",
		label: "Open database…",
		localized: stencil_i18n::tr!("core.commands.open_database"),
		icon: Icon::Database,
	}],
	/// Open a SQLite database file read-only.
	OpenDatabaseReadOnly => [{
		id: "open_database_read_only",
		label: "Open database read-only…",
		localized: stencil_i18n::tr!("core.commands.open_database_read_only"),
		icon: Icon::Database,
	}],
	/// The recently opened databases, to open one.
	OpenRecentDatabase => [{
		id: "open_recent_database",
		label: "Open recent database",
		localized: stencil_i18n::tr!("core.commands.open_recent_database"),
		icon: Icon::Database,
	}],
	/// Open a new, unsaved Jupyter notebook (`Untitled.ipynb`, … in the
	/// focused pane's folder) in a notebook block; Save asks where to write it.
	NewNotebook => [{
		id: "new_notebook",
		label: "New notebook",
		localized: stencil_i18n::tr!("core.commands.new_notebook"),
		icon: Icon::AppPython,
	}],
	/// Open a Jupyter notebook (`.ipynb`) in a notebook block.
	OpenNotebook => [{
		id: "open_notebook",
		label: "Open notebook…",
		localized: stencil_i18n::tr!("core.commands.open_notebook"),
		icon: Icon::AppPython,
	}],
	/// Open the focused pane's project's task file (`TODO.md`, …; created
	/// with the first change) in a board block beside it ([`super::board`]).
	NewBoardBlock => [{
		id: "new_board_block",
		label: "New board block",
		localized: stencil_i18n::tr!("core.commands.new_board_block"),
		icon: Icon::Kanban,
	}],
	/// Open a Markdown file in a board block.
	OpenBoard => [{
		id: "open_board",
		label: "Open board…",
		localized: stencil_i18n::tr!("core.commands.open_board"),
		icon: Icon::Kanban,
	}],
	/// Open the focused Markdown file block's file in a board block beside
	/// it.
	OpenAsBoard => [{
		id: "open_as_board",
		label: "Open as board",
		localized: stencil_i18n::tr!("core.commands.open_as_board"),
		icon: Icon::Kanban,
	}],
	/// Open a new, empty canvas in a block beside the focused pane, on its
	/// host ([`super::canvas`]).
	NewCanvasBlock => [{
		id: "new_canvas_block",
		label: "New canvas block",
		localized: stencil_i18n::tr!("core.commands.new_canvas_block"),
		icon: Icon::Sketch,
	}],
	/// Open a Workplane, a plane of agents, in a tab of its own
	/// ([`super::workplane`]).
	NewWorkplane => [{
		id: "new_workplane",
		label: "New Workplane",
		localized: stencil_i18n::tr!("core.commands.new_workplane"),
		icon: Icon::Diagram,
		keywords: &["agents", "canvas", "dispatch", "plane"],
		localized_keywords: "core.command_keywords.new_workplane",
	}],
	/// Open a canvas file (`.stx`) in a new canvas block.
	OpenCanvas => [{
		id: "open_canvas",
		label: "Open canvas file…",
		localized: stencil_i18n::tr!("core.commands.open_canvas"),
		icon: Icon::Sketch,
	}],
	/// Focus the focused browser block's address field.
	FocusAddress => [{
		id: "focus_address",
		label: "Focus address field",
		localized: stencil_i18n::tr!("core.commands.focus_address"),
		icon: Icon::Globe,
	}],
	/// Open the focused browser block's Web Inspector (Edge's `DevTools` on
	/// Windows).
	InspectPage => [{
		id: "inspect_page",
		label: "Inspect page",
		localized: stencil_i18n::tr!("core.commands.inspect_page"),
		icon: Icon::Code,
	}],
	/// Split the focused pane side by side.
	SplitRight => [{
		id: "split_right",
		label: "Split right",
		localized: stencil_i18n::tr!("core.commands.split_right"),
		icon: Icon::Split,
	}],
	/// Split the focused pane stacked.
	SplitDown => [{
		id: "split_down",
		label: "Split down",
		localized: stencil_i18n::tr!("core.commands.split_down"),
		icon: Icon::SplitDown,
	}],
	/// Zoom the focused pane or restore it.
	Zoom => [{
		id: "zoom",
		label: "Zoom block",
		localized: stencil_i18n::tr!("core.commands.zoom"),
		icon: Icon::Expand,
	}],
	/// Even out the active tab's splits.
	Equalize => [{
		id: "equalize",
		label: "Even out splits",
		localized: stencil_i18n::tr!("core.commands.equalize"),
		icon: Icon::Split,
	}],
	/// Grow the focused pane within the split holding it.
	GrowPane => [{
		id: "grow_pane",
		label: "Grow block",
		localized: stencil_i18n::tr!("core.commands.grow_pane"),
		icon: Icon::Split,
		keywords: &["resize", "split", "bigger", "larger", "divider"],
		localized_keywords: "core.command_keywords.grow_pane",
	}],
	/// Shrink the focused pane within the split holding it.
	ShrinkPane => [{
		id: "shrink_pane",
		label: "Shrink block",
		localized: stencil_i18n::tr!("core.commands.shrink_pane"),
		icon: Icon::Split,
		keywords: &["resize", "split", "smaller", "divider"],
		localized_keywords: "core.command_keywords.shrink_pane",
	}],
	/// Give the focused pane a preset share of the split holding it.
	SizePane(Share) => [
		(Share::Third) => {
			id: "size_pane:third",
			label: "Size block to 1/3",
			localized: stencil_i18n::tr!("core.commands.size_pane_third"),
			icon: Icon::Split,
		},
		(Share::Half) => {
			id: "size_pane:half",
			label: "Size block to 1/2",
			localized: stencil_i18n::tr!("core.commands.size_pane_half"),
			icon: Icon::Split,
		},
		(Share::TwoThirds) => {
			id: "size_pane:two_thirds",
			label: "Size block to 2/3",
			localized: stencil_i18n::tr!("core.commands.size_pane_two_thirds"),
			icon: Icon::Split,
		},
	],
	/// Focus the next pane.
	NextPane => [{
		id: "next_pane",
		label: "Next block",
		localized: stencil_i18n::tr!("core.commands.next_pane"),
		icon: Icon::Chev,
	}],
	/// Focus the previous pane.
	PrevPane => [{
		id: "previous_pane",
		label: "Previous block",
		localized: stencil_i18n::tr!("core.commands.previous_pane"),
		icon: Icon::ChevUp,
	}],
	/// Activate the next tab.
	NextTab => [{
		id: "next_tab",
		label: "Next tab",
		localized: stencil_i18n::tr!("core.commands.next_tab"),
		icon: Icon::Chev,
	}],
	/// Activate the previous tab.
	PrevTab => [{
		id: "previous_tab",
		label: "Previous tab",
		localized: stencil_i18n::tr!("core.commands.previous_tab"),
		icon: Icon::ChevUp,
	}],
	/// Activate the next tab across sessions: past a session's last tab,
	/// the next session's first.
	NextTabAcross => [{
		id: "next_tab_across_sessions",
		label: "Next tab across sessions",
		localized: stencil_i18n::tr!("core.commands.next_tab_across_sessions"),
		icon: Icon::Chev,
		keywords: &["session"],
		localized_keywords: "core.command_keywords.next_tab_across_sessions",
	}],
	/// Activate the previous tab across sessions.
	PrevTabAcross => [{
		id: "previous_tab_across_sessions",
		label: "Previous tab across sessions",
		localized: stencil_i18n::tr!("core.commands.previous_tab_across_sessions"),
		icon: Icon::ChevUp,
		keywords: &["session"],
		localized_keywords: "core.command_keywords.previous_tab_across_sessions",
	}],
	/// Move the active tab right.
	MoveTabRight => [{
		id: "move_tab_right",
		label: "Move tab right",
		localized: stencil_i18n::tr!("core.commands.move_tab_right"),
		icon: Icon::ChevR,
		keywords: &["down"],
		localized_keywords: "core.command_keywords.move_tab_right",
	}],
	/// Move the active tab left.
	MoveTabLeft => [{
		id: "move_tab_left",
		label: "Move tab left",
		localized: stencil_i18n::tr!("core.commands.move_tab_left"),
		icon: Icon::Back,
		keywords: &["up"],
		localized_keywords: "core.command_keywords.move_tab_left",
	}],
	/// Peek at the current session's tabs (or back).
	Peek => [{
		id: "peek",
		label: "Peek at tabs",
		localized: stencil_i18n::tr!("core.commands.peek"),
		icon: Icon::Peek,
	}],
	/// Mission Control: every block of every tab of every session (or back).
	MissionControl => [{
		id: "mission_control",
		label: "Mission Control",
		localized: stencil_i18n::tr!("core.commands.mission_control"),
		icon: Icon::Grid,
	}],
	/// Park the focused pane in the session's deck (`super::park`).
	ParkPane => [{
		id: "park_pane",
		label: "Park pane",
		localized: stencil_i18n::tr!("core.commands.park_pane"),
		icon: Icon::Cards,
		keywords: &["deck", "put away", "minimize"],
		localized_keywords: "core.command_keywords.park_pane",
	}],
	/// Open the parked panes’ hand on the first card at the left; open,
	/// deal the selected card into the current tab.
	ParkedPanes => [{
		id: "parked_panes",
		label: "Parked panes",
		localized: stencil_i18n::tr!("core.commands.parked_panes"),
		icon: Icon::Cards,
		keywords: &["deck", "unpark", "bring back"],
		localized_keywords: "core.command_keywords.parked_panes",
	}],
	/// Find in the focused pane's scrollback.
	Find => [{
		id: "find",
		label: "Find in scrollback",
		localized: stencil_i18n::tr!("core.commands.find"),
		icon: Icon::Search,
	}],
	/// Copy the focused pane's selection.
	Copy => [{
		id: "copy",
		label: "Copy",
		localized: stencil_i18n::tr!("core.commands.copy"),
		icon: Icon::Copy,
	}],
	/// Select all of the focused terminal's text: its composer's, else its
	/// scrollback and screen.
	SelectAll => [{
		id: "select_all",
		label: "Select all",
		localized: stencil_i18n::tr!("core.commands.select_all"),
		icon: Icon::Selection,
	}],
	/// Paste the clipboard into the focused pane.
	Paste => [{
		id: "paste",
		label: "Paste",
		localized: stencil_i18n::tr!("core.commands.paste"),
		icon: Icon::Doc,
	}],
	/// Paste the focused pane's selection into it.
	PasteSelection => [{
		id: "paste_selection",
		label: "Paste selection",
		localized: stencil_i18n::tr!("core.commands.paste_selection"),
		icon: Icon::Doc,
	}],
	/// Scroll to the previous prompt.
	PromptUp => [{
		id: "previous_prompt",
		label: "Jump to previous prompt",
		localized: stencil_i18n::tr!("core.commands.previous_prompt"),
		icon: Icon::ChevUp,
	}],
	/// Scroll to the next prompt.
	PromptDown => [{
		id: "next_prompt",
		label: "Jump to next prompt",
		localized: stencil_i18n::tr!("core.commands.next_prompt"),
		icon: Icon::Chev,
	}],
	/// Scroll a chat (omp's) to the start of the reply above the view: a
	/// long one read from its end goes back to its start.
	ReplyStart => [{
		id: "reply_start",
		label: "Jump to start of reply",
		localized: stencil_i18n::tr!("core.commands.reply_start"),
		icon: Icon::ChevUp,
	}],
	/// Edit the focused chat's draft in the editor ([`super::draft`]); in
	/// the editor, put it back in the composer.
	EditDraft => [{
		id: "edit_draft",
		label: "Edit Draft in Editor",
		localized: stencil_i18n::tr!("core.commands.edit_draft"),
		icon: Icon::Expand,
		keywords: &["composer", "prompt", "external editor", "expand"],
		localized_keywords: "core.command_keywords.edit_draft",
	}],
	/// Move the keyboard into the focused chat's glance, its tray of agents
	/// and jobs ([`super::surface::focus_glance`]).
	FocusGlance => [{
		id: "focus_glance",
		label: "Focus Glance",
		localized: stencil_i18n::tr!("core.commands.focus_glance"),
		icon: Icon::Activity,
		keywords: &["tray", "fleet", "agents", "jobs", "subagents"],
		localized_keywords: "core.command_keywords.focus_glance",
	}],
	/// Scroll one line up.
	LineUp => [{
		id: "scroll_line_up",
		label: "Scroll up a line",
		localized: stencil_i18n::tr!("core.commands.scroll_line_up"),
		icon: Icon::ChevUp,
	}],
	/// Scroll one line down.
	LineDown => [{
		id: "scroll_line_down",
		label: "Scroll down a line",
		localized: stencil_i18n::tr!("core.commands.scroll_line_down"),
		icon: Icon::Chev,
	}],
	/// Scroll a page up.
	PageUp => [{
		id: "scroll_page_up",
		label: "Scroll up a page",
		localized: stencil_i18n::tr!("core.commands.scroll_page_up"),
		icon: Icon::ChevUp,
	}],
	/// Scroll a page down.
	PageDown => [{
		id: "scroll_page_down",
		label: "Scroll down a page",
		localized: stencil_i18n::tr!("core.commands.scroll_page_down"),
		icon: Icon::Chev,
	}],
	/// Scroll to the oldest line.
	ScrollTop => [{
		id: "scroll_top",
		label: "Scroll to top",
		localized: stencil_i18n::tr!("core.commands.scroll_top"),
		icon: Icon::Push,
	}],
	/// Scroll back to the live screen.
	ScrollBottom => [{
		id: "scroll_bottom",
		label: "Scroll to bottom",
		localized: stencil_i18n::tr!("core.commands.scroll_bottom"),
		icon: Icon::Pull,
	}],
	/// Write the focused pane's scrollback to a file and open it.
	OpenScrollback => [{
		id: "open_scrollback",
		label: "Open scrollback in editor",
		localized: stencil_i18n::tr!("core.commands.open_scrollback"),
		icon: Icon::File,
	}],
	/// Fold or unfold the long command output nearest the focused pane's
	/// view.
	FoldOutput => [{
		id: "toggle_output_fold",
		label: "Fold or unfold long output",
		localized: stencil_i18n::tr!("core.commands.toggle_output_fold"),
		icon: Icon::Expand,
	}],
	/// Clear the focused pane's screen and scrollback.
	Clear => [{
		id: "clear",
		label: "Clear screen and scrollback",
		localized: stencil_i18n::tr!("core.commands.clear"),
		icon: Icon::Trash,
	}],
	/// Restart the focused pane's shell.
	Restart => [{
		id: "restart",
		label: "Restart shell",
		localized: stencil_i18n::tr!("core.commands.restart"),
		icon: Icon::Rewind,
	}],
	/// Rename the active tab.
	Rename => [{
		id: "rename_tab",
		label: "Rename tab…",
		localized: stencil_i18n::tr!("core.commands.rename_tab"),
		icon: Icon::Pen,
	}],
	/// Larger text.
	FontUp => [{
		id: "increase_font_size",
		label: "Increase font size",
		localized: stencil_i18n::tr!("core.commands.increase_font_size"),
		icon: Icon::ZoomIn,
	}],
	/// Smaller text.
	FontDown => [{
		id: "decrease_font_size",
		label: "Decrease font size",
		localized: stencil_i18n::tr!("core.commands.decrease_font_size"),
		icon: Icon::ZoomOut,
	}],
	/// Default text size.
	FontReset => [{
		id: "reset_font_size",
		label: "Reset font size",
		localized: stencil_i18n::tr!("core.commands.reset_font_size"),
		icon: Icon::Type,
	}],
	/// Open the theme picker (live preview).
	Theme => [{
		id: "theme",
		label: "Change theme…",
		localized: stencil_i18n::tr!("core.commands.theme"),
		icon: Icon::Sun,
	}],
	/// Adjust the window's colors live.
	AdjustColors => [{
		id: "adjust_colors",
		label: "Adjust colors…",
		localized: stencil_i18n::tr!("core.commands.adjust_colors"),
		icon: Icon::Palette,
		keywords: &["brightness", "luminance", "contrast", "gamma", "saturation", "vibrance", "warmth", "temperature", "color adjustments"],
		localized_keywords: "core.command_keywords.adjust_colors",
	}],
	/// Restore the unfiltered theme without changing the theme selection.
	ResetColors => [{
		id: "reset_colors",
		label: "Reset color adjustments",
		localized: stencil_i18n::tr!("core.commands.reset_colors"),
		icon: Icon::Undo,
	}],
	/// Open the HUD on the glass's opacity slider (live).
	Opacity => [{
		id: "opacity",
		label: "Change opacity…",
		localized: stencil_i18n::tr!("core.commands.opacity"),
		icon: Icon::Eye,
	}],
	/// Open the HUD on the glass's blur slider (live).
	Blur => [{
		id: "blur",
		label: "Change blur…",
		localized: stencil_i18n::tr!("core.commands.blur"),
		icon: Icon::Blur,
	}],
	/// Open the HUD on the pane cards' gaps (live).
	Gaps => [{
		id: "gaps",
		label: "Change gaps…",
		localized: stencil_i18n::tr!("core.commands.gaps"),
		icon: Icon::Split,
		keywords: &["spacing", "gutter", "margin", "padding"],
		localized_keywords: "core.command_keywords.gaps",
	}],
	/// Flip the window between light and dark (System stays in Settings).
	ToggleAppearance => [{
		id: "toggle_appearance",
		label: "Toggle appearance",
		localized: stencil_i18n::tr!("core.commands.toggle_appearance"),
		icon: Icon::Moon,
		keywords: &["dark", "light", "mode", "theme", "appearance"],
		localized_keywords: "core.command_keywords.toggle_appearance",
	}],
	/// Copy selections as soon as they are made, or not.
	CopyOnSelect => [{
		id: "copy_on_select",
		label: "Copy on select",
		localized: stencil_i18n::tr!("core.commands.copy_on_select"),
		icon: Icon::Copy,
	}],
	/// Let programs (omp) draw native surfaces, or keep them to cells.
	NativeSurfaces => [{
		id: "native_surfaces",
		label: "Native program surfaces",
		localized: stencil_i18n::tr!("core.commands.native_surfaces"),
		icon: Icon::AppOmp,
	}],
	/// Surface Markdown headings: annotated, sized, or (`None`) the chat
	/// style's.
	SurfaceHeadings(Option<Headings>) => [
		(None) => {
			id: "surface_headings:auto",
			label: "Markdown headings: Automatic",
			localized: stencil_i18n::tr!("core.commands.surface_headings_auto"),
			icon: Icon::Type,
		},
		(Some(Headings::Annotated)) => {
			id: "surface_headings:annotated",
			label: "Markdown headings: Annotated",
			localized: stencil_i18n::tr!("core.commands.surface_headings_annotated"),
			icon: Icon::Type,
		},
		(Some(Headings::Sized)) => {
			id: "surface_headings:sized",
			label: "Markdown headings: Sized",
			localized: stencil_i18n::tr!("core.commands.surface_headings_sized"),
			icon: Icon::Type,
		},
	],
	/// Surface Markdown colors: plain, the theme's, or (`None`) the chat
	/// style's.
	SurfaceMdColors(Option<MarkdownColors>) => [
		(None) => {
			id: "surface_md_colors:auto",
			label: "Markdown colors: Automatic",
			localized: stencil_i18n::tr!("core.commands.surface_md_colors_auto"),
			icon: Icon::Palette,
		},
		(Some(MarkdownColors::Plain)) => {
			id: "surface_md_colors:plain",
			label: "Markdown colors: Plain",
			localized: stencil_i18n::tr!("core.commands.surface_md_colors_plain"),
			icon: Icon::Palette,
		},
		(Some(MarkdownColors::Theme)) => {
			id: "surface_md_colors:theme",
			label: "Markdown colors: Theme",
			localized: stencil_i18n::tr!("core.commands.surface_md_colors_theme"),
			icon: Icon::Palette,
		},
	],
	/// Surface edits: inline or split.
	SurfaceDiffs => [{
		id: "surface_diffs",
		label: "Edits: inline or split",
		localized: stencil_i18n::tr!("core.commands.surface_diffs"),
		icon: Icon::Diff,
	}],
	/// Fold agent work in chat transcripts under one head, or show each call.
	FoldWork => [{
		id: "fold_work",
		label: "Fold work",
		localized: stencil_i18n::tr!("core.commands.fold_work"),
		icon: Icon::Wrench,
		keywords: &["fold tool calls", "fold work", "work", "worked", "group tool calls"],
		localized_keywords: "core.command_keywords.fold_work",
	}],
	/// Fold thoughts in chat transcripts to their heads, or show them in full.
	FoldThinking => [{
		id: "fold_thinking",
		label: "Fold thinking",
		localized: stencil_i18n::tr!("core.commands.fold_thinking"),
		icon: Icon::Brain,
		keywords: &["fold thinking", "fold reasoning", "thinking", "thoughts", "reasoning", "expand thoughts", "show thinking"],
		localized_keywords: "core.command_keywords.fold_thinking",
	}],
	/// omp's composer: plain text or Markdown.
	ComposerText => [{
		id: "composer_text",
		label: "Composer: plain text or Markdown",
		localized: stencil_i18n::tr!("core.commands.composer_text"),
		icon: Icon::Type,
	}],
	/// Draw chat transcripts in this style.
	Chat(Chat) => [
		(Chat::Reader) => {
			id: "chat:reader",
			label: "Chat style: Reader",
			localized: stencil_i18n::tr!("core.commands.chat_reader"),
			icon: Icon::Message,
		},
		(Chat::Spine) => {
			id: "chat:spine",
			label: "Chat style: Spine",
			localized: stencil_i18n::tr!("core.commands.chat_spine"),
			icon: Icon::Message,
		},
		(Chat::Console) => {
			id: "chat:console",
			label: "Chat style: Console",
			localized: stencil_i18n::tr!("core.commands.chat_console"),
			icon: Icon::Message,
		},
	],
	/// Draw shells' prompts natively in shells started from now on, or leave
	/// them to the shells.
	NativePrompt => [{
		id: "native_prompt",
		label: "Native prompt",
		localized: stencil_i18n::tr!("core.commands.native_prompt"),
		icon: Icon::Terminal,
	}],
	/// Open Settings at the Prompt section to pick the native prompt's style.
	PromptStyle => [{
		id: "prompt_style",
		label: "Prompt style…",
		localized: stencil_i18n::tr!("core.commands.prompt_style"),
		icon: Icon::Ink,
	}],
	/// Move this part of the native prompt's design to its next option.
	PromptPart(PromptPart) => [
		(PromptPart::Palette) => {
			id: "prompt_part:palette",
			label: "Prompt: next colors",
			localized: stencil_i18n::tr!("core.commands.prompt_part_palette"),
			icon: Icon::Ink,
		},
		(PromptPart::Fill) => {
			id: "prompt_part:fill",
			label: "Prompt: next fill",
			localized: stencil_i18n::tr!("core.commands.prompt_part_fill"),
			icon: Icon::Ink,
		},
		(PromptPart::Shape) => {
			id: "prompt_part:shape",
			label: "Prompt: next shape",
			localized: stencil_i18n::tr!("core.commands.prompt_part_shape"),
			icon: Icon::Ink,
		},
		(PromptPart::Frame) => {
			id: "prompt_part:frame",
			label: "Prompt: next frame",
			localized: stencil_i18n::tr!("core.commands.prompt_part_frame"),
			icon: Icon::Ink,
		},
		(PromptPart::LineEnd) => {
			id: "prompt_part:line_end",
			label: "Prompt: frame line end on or off",
			localized: stencil_i18n::tr!("core.commands.prompt_part_line_end"),
			icon: Icon::Ink,
		},
		(PromptPart::Gap) => {
			id: "prompt_part:gap",
			label: "Prompt: next gap",
			localized: stencil_i18n::tr!("core.commands.prompt_part_gap"),
			icon: Icon::Ink,
		},
		(PromptPart::Char) => {
			id: "prompt_part:char",
			label: "Prompt: next prompt character",
			localized: stencil_i18n::tr!("core.commands.prompt_part_char"),
			icon: Icon::Ink,
		},
		(PromptPart::Separator) => {
			id: "prompt_part:separator",
			label: "Prompt: next separators",
			localized: stencil_i18n::tr!("core.commands.prompt_part_separator"),
			icon: Icon::Ink,
		},
		(PromptPart::Git) => {
			id: "prompt_part:git",
			label: "Prompt: next git format",
			localized: stencil_i18n::tr!("core.commands.prompt_part_git"),
			icon: Icon::Ink,
		},
		(PromptPart::Dir) => {
			id: "prompt_part:dir",
			label: "Prompt: next directory format",
			localized: stencil_i18n::tr!("core.commands.prompt_part_dir"),
			icon: Icon::Ink,
		},
		(PromptPart::Icons) => {
			id: "prompt_part:icons",
			label: "Prompt: icons on or off",
			localized: stencil_i18n::tr!("core.commands.prompt_part_icons"),
			icon: Icon::Ink,
		},
		(PromptPart::Clock) => {
			id: "prompt_part:clock",
			label: "Prompt: next clock",
			localized: stencil_i18n::tr!("core.commands.prompt_part_clock"),
			icon: Icon::Ink,
		},
	],
	/// Open Settings at the native prompt's segment designer.
	PromptSegments => [{
		id: "prompt_segments",
		label: "Prompt segments…",
		localized: stencil_i18n::tr!("core.commands.prompt_segments"),
		icon: Icon::ListOrdered,
	}],
	/// Collapse past native prompts to their prompt character, or keep a dim
	/// copy of each bar.
	PromptCollapse => [{
		id: "prompt_collapse",
		label: "Collapse past prompts",
		localized: stencil_i18n::tr!("core.commands.prompt_collapse"),
		icon: Icon::Terminal,
	}],
	/// Switch to the next layout.
	NextLayout => [{
		id: "next_layout",
		label: "Next layout",
		localized: stencil_i18n::tr!("core.commands.next_layout"),
		icon: Icon::Layers,
	}],
	/// Switch to this layout.
	Layout(Layout) => [
		(Layout::Rail) => {
			id: "layout:rail",
			label: "Layout: Rail",
			localized: stencil_i18n::tr!("core.commands.layout_rail"),
			icon: Icon::Layers,
		},
		(Layout::Float) => {
			id: "layout:float",
			label: "Layout: Float",
			localized: stencil_i18n::tr!("core.commands.layout_float"),
			icon: Icon::Layers,
		},
		(Layout::Tiles) => {
			id: "layout:tiles",
			label: "Layout: Tiles",
			localized: stencil_i18n::tr!("core.commands.layout_tiles"),
			icon: Icon::Layers,
		},
		(Layout::Studio) => {
			id: "layout:studio",
			label: "Layout: Studio",
			localized: stencil_i18n::tr!("core.commands.layout_studio"),
			icon: Icon::Layers,
		},
		(Layout::Dock) => {
			id: "layout:dock",
			label: "Layout: Dock",
			localized: stencil_i18n::tr!("core.commands.layout_dock"),
			icon: Icon::Layers,
		},
	],
	/// Open the preferences page (Settings…).
	Preferences => [{
		id: "preferences",
		label: "Settings…",
		localized: stencil_i18n::tr!("core.commands.preferences"),
		icon: Icon::Sliders,
	}],
	/// Put Clawdi, the desktop pet, on the desktop or take it away
	/// (`view::clawdi`).
	Clawdi => [{
		id: "clawdi",
		label: "Desktop pet (Clawdi)",
		localized: stencil_i18n::tr!("core.commands.clawdi"),
		icon: Icon::AppClaude,
	}],
	/// Open `settings.json`.
	OpenConfig => [{
		id: "open_config",
		label: "Open settings.json",
		localized: stencil_i18n::tr!("core.commands.open_config"),
		icon: Icon::Sliders,
	}],
	/// Re-read `settings.json`.
	ReloadConfig => [{
		id: "reload_config",
		label: "Reload settings",
		localized: stencil_i18n::tr!("core.commands.reload_config"),
		icon: Icon::Sliders,
	}],
	/// Reload every host's plugins and the window's.
	ReloadPlugins => [{
		id: "reload_plugins",
		label: "Reload plugins",
		localized: stencil_i18n::tr!("core.commands.reload_plugins"),
		icon: Icon::Puzzle,
	}],
	/// Write a snapshot of Tern's live state into the log folder, then open
	/// the folder in Files and the snapshot in a block.
	OpenLogs => [{
		id: "open_logs",
		label: "Open logs and app state",
		localized: stencil_i18n::tr!("core.commands.open_logs"),
		icon: Icon::Bug,
	}],
	/// Open Tern's state folder (session daemon state, hot-exit journals,
	/// crash log) in Files.
	OpenAppData => [{
		id: "open_app_data",
		label: "Open app data folder",
		localized: stencil_i18n::tr!("core.commands.open_app_data"),
		icon: Icon::Database,
	}],
	/// Open Tern's syntax folder ([`crate::syntaxes::folder`]) in Files,
	/// made first when missing (native: a browser tab has none).
	OpenSyntaxesFolder => [{
		id: "open_syntaxes_folder",
		label: "Open syntaxes folder",
		localized: stencil_i18n::tr!("core.commands.open_syntaxes_folder"),
		icon: Icon::FileCode,
		keywords: &["syntax", "highlighting", "grammar", "language", "sublime"],
		localized_keywords: "core.command_keywords.open_syntaxes_folder",
	}],
	/// Close the focused pane, or the window when no tab is open.
	ClosePane => [{
		id: "close_pane",
		label: "Close block",
		localized: stencil_i18n::tr!("core.commands.close_pane"),
		icon: Icon::X,
	}],
	/// Close the active tab (with the tabs picked with it,
	/// [`super::tabbar::picked`]), or the window when no tab is open.
	CloseTab => [{
		id: "close_tab",
		label: "Close tab",
		localized: stencil_i18n::tr!("core.commands.close_tab"),
		icon: Icon::X,
	}],
	/// Reopen the tab closed last, where it was
	/// ([`crate::session::Session::reopen_closed_tab`]).
	ReopenClosedTab => [{
		id: "reopen_closed_tab",
		label: "Reopen closed tab",
		localized: stencil_i18n::tr!("core.commands.reopen_closed_tab"),
		icon: Icon::Rewind,
	}],
	/// Quit Tern.
	Quit => [{
		id: "quit",
		label: "Quit Tern",
		localized: stencil_i18n::tr!("core.commands.quit"),
		icon: Icon::X,
	}],
	/// Quit and start Tern again; panes keep running in the session daemon.
	RestartTern => [{
		id: "restart_tern",
		label: "Restart Tern",
		localized: stencil_i18n::tr!("core.commands.restart_tern"),
		icon: Icon::Repeat,
	}],
	/// Open (or close) the Notification Center (the needs-attention inbox).
	Inbox => [{
		id: "inbox",
		label: "Show needs-attention inbox",
		localized: stencil_i18n::tr!("core.commands.inbox"),
		icon: Icon::Bell,
	}],
	/// Peek at the pane that has waited on you longest out of sight; again:
	/// the next one.
	PeekNextWaiting => [{
		id: "peek_next_waiting",
		label: "Peek next waiting",
		localized: stencil_i18n::tr!("phone.inbox.peek_next_waiting"),
		icon: Icon::Peek,
	}],
	/// Clear every needs-attention entry.
	ClearInbox => [{
		id: "clear_inbox",
		label: "Clear needs-attention inbox",
		localized: stencil_i18n::tr!("core.commands.clear_inbox"),
		icon: Icon::Check,
	}],
	/// Show the tab shown before this one (again: back).
	ShowPreviousTab => [{
		id: "show_previous_tab",
		label: "Show previous tab",
		localized: stencil_i18n::tr!("core.commands.show_previous_tab"),
		icon: Icon::History,
	}],
	/// Name the active tab after its panes' programs.
	TidyTabTitle => [{
		id: "tidy_tab_title",
		label: "Tidy tab title",
		localized: stencil_i18n::tr!("core.commands.tidy_tab_title"),
		icon: Icon::Wand,
	}],
	/// Copy a link that comes back to the active tab's omp chat later
	/// (`session_link`). Its id predates the label, which says chat so it
	/// never reads as one of Tern's sessions.
	CopySessionLink => [{
		id: "copy_session_link",
		label: "Copy link to chat",
		localized: stencil_i18n::tr!("core.commands.copy_chat_link"),
		icon: Icon::Link,
	}],
	/// Record the focused pane's output and upload it to live.omp.sh, or
	/// stop recording it (`record`).
	RecordPane => [{
		id: "record_pane",
		label: "Record pane",
		localized: stencil_i18n::tr!("core.commands.record_pane"),
		icon: Icon::Record,
		keywords: &[
			"record",
			"recording",
			"clip",
			"cast",
			"screencast",
			"asciinema",
			"share",
			"live",
		],
		localized_keywords: "core.command_keywords.record_pane",
	}],
	/// Move keyboard focus to the tab list (its active tab).
	FocusTabs => [{
		id: "focus_tabs",
		label: "Focus tab list",
		localized: stencil_i18n::tr!("core.commands.focus_tabs"),
		icon: Icon::TabsH,
	}],
	/// Open a tab in a directory browsed from the focused pane's.
	GotoDirectory => [{
		id: "goto_directory",
		label: "Go to directory…",
		localized: stencil_i18n::tr!("core.commands.goto_directory"),
		icon: Icon::FolderGo,
	}],
	/// Type a path picked from the focused pane's directory at its cursor.
	InsertPath => [{
		id: "insert_path",
		label: "Insert path…",
		localized: stencil_i18n::tr!("core.commands.insert_path"),
		icon: Icon::PathInsert,
	}],
	/// Show or hide the Files pane.
	Files => [{
		id: "files",
		label: "Show/hide files",
		localized: stencil_i18n::tr!("core.commands.files"),
		icon: Icon::Files,
	}],
	/// Focus the Files pane (showing it), or back to the focused block.
	FocusFiles => [{
		id: "focus_files",
		label: "Focus Files",
		localized: stencil_i18n::tr!("core.commands.focus_files"),
		icon: Icon::Files,
	}],
	/// Show Files on its file tree tab and focus it.
	FocusFileTree => [{
		id: "focus_file_tree",
		label: "Focus File Tree",
		localized: stencil_i18n::tr!("core.commands.focus_file_tree"),
		icon: Icon::Files,
	}],
	/// Show Files on its Changes tab and focus it.
	FocusChanges => [{
		id: "focus_changes",
		label: "Focus Changes",
		localized: stencil_i18n::tr!("core.commands.focus_changes"),
		icon: Icon::Diff,
	}],
	/// Show Files on its Branches & Tags tab and focus it.
	FocusBranches => [{
		id: "focus_branches",
		label: "Focus Branches & Tags",
		localized: stencil_i18n::tr!("core.commands.focus_branches"),
		icon: Icon::Branch,
	}],
	/// Reveal the active editor block's file in Files.
	RevealActiveFile => [{
		id: "reveal_active_file",
		label: "Files: Reveal active file",
		localized: stencil_i18n::tr!("core.commands.reveal_active_file"),
		icon: Icon::Eye,
	}],
	/// Reveal the focused block's directory in Files.
	RevealCwd => [{
		id: "reveal_cwd",
		label: "Files: Reveal directory",
		localized: stencil_i18n::tr!("core.commands.reveal_cwd"),
		icon: Icon::Terminal,
	}],
	/// Pin the Files root to this tab, or follow the focused block again.
	FilesPin => [{
		id: "files_pin",
		label: "Files: Pin folder / Follow block",
		localized: stencil_i18n::tr!("core.commands.files_pin"),
		icon: Icon::Pin,
	}],
	/// Pick a folder and pin it as the Files root.
	OpenFolder => [{
		id: "open_folder",
		label: "Files: Open folder…",
		localized: stencil_i18n::tr!("core.commands.open_folder"),
		icon: Icon::FolderGo,
	}],
	/// Upload files of this machine into the remote Files tree's folder.
	FilesUpload => [{
		id: "files_upload",
		label: "Files: Upload files to remote folder…",
		localized: stencil_i18n::tr!("core.commands.files_upload"),
		icon: Icon::ArrowUp,
	}],
	/// Download the remote Files tree's selection to this machine.
	FilesDownload => [{
		id: "files_download",
		label: "Files: Download to this machine",
		localized: stencil_i18n::tr!("core.commands.files_download"),
		icon: Icon::Download,
	}],
	/// Filter Files by path.
	FilesFilter => [{
		id: "files_filter",
		label: "Files: Filter…",
		localized: stencil_i18n::tr!("core.commands.files_filter"),
		icon: Icon::Funnel,
	}],
	/// Collapse every folder in Files.
	FilesCollapseAll => [{
		id: "files_collapse_all",
		label: "Files: Collapse all",
		localized: stencil_i18n::tr!("core.commands.files_collapse_all"),
		icon: Icon::FolderMinus,
	}],
	/// Show or hide dotfiles in Files.
	FilesToggleHidden => [{
		id: "files_toggle_hidden",
		label: "Files: Show/hide hidden files",
		localized: stencil_i18n::tr!("core.commands.files_toggle_hidden"),
		icon: Icon::EyeOff,
	}],
	/// Move the focused pane past its neighbor that way.
	MovePane(Dir) => [
		(Dir::Left) => {
			id: "move_pane:left",
			label: "Move pane left",
			localized: stencil_i18n::tr!("core.commands.move_pane_left"),
			icon: Icon::Back,
		},
		(Dir::Right) => {
			id: "move_pane:right",
			label: "Move pane right",
			localized: stencil_i18n::tr!("core.commands.move_pane_right"),
			icon: Icon::ChevR,
		},
		(Dir::Up) => {
			id: "move_pane:up",
			label: "Move pane up",
			localized: stencil_i18n::tr!("core.commands.move_pane_up"),
			icon: Icon::ChevUp,
		},
		(Dir::Down) => {
			id: "move_pane:down",
			label: "Move pane down",
			localized: stencil_i18n::tr!("core.commands.move_pane_down"),
			icon: Icon::Chev,
		},
	],
	/// Move the focused pane into another tab.
	MovePaneToTab => [{
		id: "move_pane_to_tab",
		label: "Move pane to tab…",
		localized: stencil_i18n::tr!("core.commands.move_pane_to_tab"),
		icon: Icon::Split,
	}],
	/// Move the focused pane into a new tab of another session.
	MovePaneToSession => [{
		id: "move_pane_to_session",
		label: "Move pane to session…",
		localized: stencil_i18n::tr!("core.commands.move_pane_to_session"),
		icon: Icon::Layers,
	}],
	/// Move the focused pane into a new tab of another window (or a new
	/// one).
	MovePaneToWindow => [{
		id: "move_pane_to_window",
		label: "Move pane to window…",
		localized: stencil_i18n::tr!("core.commands.move_pane_to_window"),
		icon: Icon::Monitor,
	}],
	/// Move the active tab, whole, to another window (or a new one).
	MoveTabToWindow => [{
		id: "move_tab_to_window",
		label: "Move tab to window…",
		localized: stencil_i18n::tr!("core.commands.move_tab_to_window"),
		icon: Icon::Monitor,
	}],
	/// Pop the focused split pane out as a picture in picture, or return
	/// the focused picture in picture to a split.
	Pip => [{
		id: "pip",
		label: "Picture in picture",
		localized: stencil_i18n::tr!("core.commands.pip"),
		icon: Icon::Pip,
	}],
	/// Float the focused block over another block.
	PipOver => [{
		id: "pip_over",
		label: "Picture in picture over…",
		localized: stencil_i18n::tr!("core.commands.pip_over"),
		icon: Icon::Pip,
	}],
	/// Hide every picture in picture of the tab against its edge, or show
	/// them again.
	PipStashAll => [{
		id: "pip_stash_all",
		label: "Hide pictures in picture",
		localized: stencil_i18n::tr!("core.commands.pip_stash_all"),
		icon: Icon::EyeOff,
	}],
	/// Dock the focused picture in picture beside its owner that way.
	PipDock(Dir) => [
		(Dir::Left) => {
			id: "pip_dock:left",
			label: "Dock picture in picture left",
			localized: stencil_i18n::tr!("core.commands.pip_dock_left"),
			icon: Icon::DockLeft,
		},
		(Dir::Right) => {
			id: "pip_dock:right",
			label: "Dock picture in picture right",
			localized: stencil_i18n::tr!("core.commands.pip_dock_right"),
			icon: Icon::DockRight,
		},
		(Dir::Up) => {
			id: "pip_dock:up",
			label: "Dock picture in picture up",
			localized: stencil_i18n::tr!("core.commands.pip_dock_up"),
			icon: Icon::DockUp,
		},
		(Dir::Down) => {
			id: "pip_dock:down",
			label: "Dock picture in picture down",
			localized: stencil_i18n::tr!("core.commands.pip_dock_down"),
			icon: Icon::DockDown,
		},
	],
	/// Move the focused picture in picture to a corner of its owner.
	PipCorner(Corner) => [
		(Corner::TopLeft) => {
			id: "pip_corner:top_left",
			label: "Move picture in picture to top left",
			localized: stencil_i18n::tr!("core.commands.pip_corner_top_left"),
			icon: Icon::PipTl,
		},
		(Corner::TopRight) => {
			id: "pip_corner:top_right",
			label: "Move picture in picture to top right",
			localized: stencil_i18n::tr!("core.commands.pip_corner_top_right"),
			icon: Icon::PipTr,
		},
		(Corner::BottomLeft) => {
			id: "pip_corner:bottom_left",
			label: "Move picture in picture to bottom left",
			localized: stencil_i18n::tr!("core.commands.pip_corner_bottom_left"),
			icon: Icon::PipBl,
		},
		(Corner::BottomRight) => {
			id: "pip_corner:bottom_right",
			label: "Move picture in picture to bottom right",
			localized: stencil_i18n::tr!("core.commands.pip_corner_bottom_right"),
			icon: Icon::Pip,
		},
	],
	/// Switch the tab list between the top and the side.
	ToggleTabOrientation => [{
		id: "toggle_tab_orientation",
		label: "Toggle tab orientation",
		localized: stencil_i18n::tr!("core.commands.toggle_tab_orientation"),
		icon: Icon::TabsV,
	}],
	/// Put the tab list along the top or down the side.
	Tabs(TabOrientation) => [
		(TabOrientation::Horizontal) => {
			id: "tabs:horizontal",
			label: "Horizontal tabs",
			localized: stencil_i18n::tr!("core.commands.tabs_horizontal"),
			icon: Icon::TabsH,
		},
		(TabOrientation::Vertical) => {
			id: "tabs:vertical",
			label: "Vertical tabs",
			localized: stencil_i18n::tr!("core.commands.tabs_vertical"),
			icon: Icon::TabsV,
		},
	],
	/// Hide the vertical tab column to a strip at the window's edge, or show
	/// it again ([`super::sidebar::toggle`]).
	Sidebar => [{
		id: "toggle_sidebar",
		label: "Show/hide sidebar",
		localized: stencil_i18n::tr!("core.commands.toggle_sidebar"),
		icon: Icon::TabsV,
	}],
	/// When panes wear their headers.
	PaneHeaders(PaneHeaders) => [
		(PaneHeaders::Never) => {
			id: "pane_headers:never",
			label: "Pane headers: Never",
			localized: stencil_i18n::tr!("core.commands.pane_headers_never"),
			icon: Icon::Layers,
		},
		(PaneHeaders::Split) => {
			id: "pane_headers:split",
			label: "Pane headers: When split",
			localized: stencil_i18n::tr!("core.commands.pane_headers_split"),
			icon: Icon::Layers,
		},
		(PaneHeaders::Always) => {
			id: "pane_headers:always",
			label: "Pane headers: Always",
			localized: stencil_i18n::tr!("core.commands.pane_headers_always"),
			icon: Icon::Layers,
		},
	],
	/// Put the widget bar away, keeping its widgets, or show it again
	/// ([`super::widgets::toggle`]).
	WidgetBar => [{
		id: "toggle_widget_bar",
		label: "Show/hide widget bar",
		localized: stencil_i18n::tr!("core.commands.toggle_widget_bar"),
		icon: Icon::EyeOff,
	}],
	/// Arrange, restyle, add and remove the widget bar's widgets.
	EditWidgets => [{
		id: "edit_widgets",
		label: "Edit widgets…",
		localized: stencil_i18n::tr!("core.commands.edit_widgets"),
		icon: Icon::Sliders,
	}],
	/// How the widget bar sets its widgets apart.
	WidgetLook(Look) => [
		(Look::Plain) => {
			id: "widget_look:plain",
			label: "Widget bar style: Plain",
			localized: stencil_i18n::tr!("core.commands.widget_look_plain"),
			icon: Icon::Sliders,
		},
		(Look::Pills) => {
			id: "widget_look:pills",
			label: "Widget bar style: Pills",
			localized: stencil_i18n::tr!("core.commands.widget_look_pills"),
			icon: Icon::Sliders,
		},
		(Look::Outline) => {
			id: "widget_look:outline",
			label: "Widget bar style: Outline",
			localized: stencil_i18n::tr!("core.commands.widget_look_outline"),
			icon: Icon::Sliders,
		},
		(Look::Divided) => {
			id: "widget_look:divided",
			label: "Widget bar style: Divided",
			localized: stencil_i18n::tr!("core.commands.widget_look_divided"),
			icon: Icon::Sliders,
		},
	],
	/// Pick the layout, material and density with a live preview.
	InterfaceStyle => [{
		id: "interface_style",
		label: "Change interface style…",
		localized: stencil_i18n::tr!("core.commands.interface_style"),
		icon: Icon::Layers,
	}],
	/// Choose the interface language.
	ChangeLanguage => [{
		id: "change_language",
		label: "Change language…",
		localized: stencil_i18n::tr!("language.command"),
		icon: Icon::Globe,
		keywords: &["language", "locale"],
		localized_keywords: "core.command_keywords.change_language",
	}],
	/// Copy (and save) the window rendered offscreen on a backdrop of the
	/// theme's colors.
	Screenshot => [{
		id: "screenshot",
		label: "Screenshot",
		localized: stencil_i18n::tr!("core.commands.screenshot"),
		icon: Icon::Image,
	}],
	/// Show or hide the frames-per-second meter.
	Fps => [{
		id: "fps",
		label: "Debug: Show FPS",
		localized: stencil_i18n::tr!("core.commands.fps"),
		icon: Icon::Gauge,
	}],
	/// Open or close the developer tools on this window (the runtime's
	/// devtools, `stencil_devtools`, bound here so the keys can be rebound or
	/// unbound).
	Devtools => [{
		id: "devtools",
		label: "Toggle developer tools",
		localized: stencil_i18n::tr!("core.commands.devtools"),
		icon: Icon::Code,
	}],
	/// List the commands alone (the palette's Commands scope, VS Code's
	/// Show All Commands).
	ShowCommands => [{
		id: "show_commands",
		label: "Show all commands",
		localized: stencil_i18n::tr!("core.commands.show_commands"),
		icon: Icon::Slash,
	}],
	/// Open a file (the palette's Files scope).
	OpenFile => [{
		id: "open_file",
		label: "Open file…",
		localized: stencil_i18n::tr!("core.commands.open_file"),
		icon: Icon::File,
	}],
	/// Find text in the focused pane's project: the search bar that drops
	/// from the top of the window (also Find pressed twice).
	SearchProject => [{
		id: "search_project",
		label: "Search in project…",
		localized: stencil_i18n::tr!("core.commands.search_project"),
		icon: Icon::Search,
		keywords: &["find in files", "grep", "text"],
		localized_keywords: "core.command_keywords.search_project",
	}],
	/// Search and replace across the focused pane's project.
	ReplaceInProject => [{
		id: "replace_in_project",
		label: "Replace in project…",
		localized: Cow::Borrowed("Replace in project…"),
		icon: Icon::Diff,
	}],
	/// The project search pinned to the focused pane's folder (a file's
	/// own folder), searched alone rather than its whole project.
	SearchFolder => [{
		id: "search_folder",
		label: "Search in current folder…",
		localized: stencil_i18n::tr!("core.commands.search_folder"),
		icon: Icon::Search,
		keywords: &["find in folder", "find in files", "grep", "directory"],
		localized_keywords: "core.command_keywords.search_folder",
	}],
	/// Format the focused text document using the configured or detected
	/// external formatter.
	FormatDocument => [{
		id: "format_document",
		label: "Format document",
		localized: Cow::Borrowed("Format document"),
		icon: Icon::Code,
	}],
	/// Format the primary selection in the focused text document.
	FormatSelection => [{
		id: "format_selection",
		label: "Format selection",
		localized: Cow::Borrowed("Format selection"),
		icon: Icon::Code,
	}],
	/// Toggle automatic formatting on save (`files.format_on_save`).
	ToggleFormatOnSave => [{
		id: "toggle_format_on_save",
		label: "Toggle format on save",
		localized: Cow::Borrowed("Toggle format on save"),
		icon: Icon::Check,
	}],
	/// Jump to a symbol in the focused file (`⇧⌘O`).
	DocumentSymbols => [{
		id: "document_symbols",
		label: "Go to symbol in file…",
		localized: Cow::Borrowed("Go to symbol in file…"),
		icon: Icon::Hash,
	}],
	/// Jump to a symbol across the project workspace (`⌘T`).
	WorkspaceSymbols => [{
		id: "workspace_symbols",
		label: "Go to symbol in workspace…",
		localized: Cow::Borrowed("Go to symbol in workspace…"),
		icon: Icon::FileCode,
	}],
	/// Open a new note (Markdown kept with the session) beside the
	/// focused block.
	NewNote => [{
		id: "new_note",
		label: "New note",
		localized: stencil_i18n::tr!("core.commands.new_note"),
		icon: Icon::Pen,
	}],
	/// Show the current session's note (created the first time) beside
	/// the focused block; every tab of the session reaches it.
	SessionNote => [{
		id: "session_note",
		label: "Session note",
		localized: stencil_i18n::tr!("core.commands.session_note"),
		icon: Icon::Pen,
	}],
	/// Show the focused block's note (created the first time) beside it.
	PaneNote => [{
		id: "pane_note",
		label: "Block note",
		localized: stencil_i18n::tr!("core.commands.pane_note"),
		icon: Icon::Pen,
	}],
	/// Bring back the note closed last, while its Undo toast is up.
	ReopenNote => [{
		id: "reopen_note",
		label: "Reopen closed note",
		localized: stencil_i18n::tr!("core.commands.reopen_note"),
		icon: Icon::Rewind,
	}],
	/// Save the focused file block.
	Save => [{
		id: "save",
		label: "Save",
		localized: stencil_i18n::tr!("core.commands.save"),
		icon: Icon::Save,
	}],
	/// Save the focused file block under another name.
	SaveAs => [{
		id: "save_as",
		label: "Save as…",
		localized: stencil_i18n::tr!("core.commands.save_as"),
		icon: Icon::Save,
	}],
	/// Drop the focused file block's unsaved changes.
	Revert => [{
		id: "revert",
		label: "Revert to saved",
		localized: stencil_i18n::tr!("core.commands.revert"),
		icon: Icon::Rewind,
	}],
	/// Markdown: switch between rendered and source.
	ToggleSource => [{
		id: "toggle_source",
		label: "Toggle Markdown source",
		localized: stencil_i18n::tr!("core.commands.toggle_source"),
		icon: Icon::Markdown,
	}],
	/// Go to a line of the focused file block.
	GoToLine => [{
		id: "go_to_line",
		label: "Go to line…",
		localized: stencil_i18n::tr!("core.commands.go_to_line"),
		icon: Icon::Hash,
	}],
	/// Wrap long lines in files of this kind, or not.
	ToggleWrap => [{
		id: "toggle_wrap",
		label: "Wrap lines",
		localized: stencil_i18n::tr!("core.commands.toggle_wrap"),
		icon: Icon::CornerDownRight,
	}],
	/// Pin enclosing scope headers at the top of code editors while scrolling.
	ToggleStickyScroll => [{
		id: "toggle_sticky_scroll",
		label: "Toggle sticky scroll",
		localized: stencil_i18n::tr!("core.commands.toggle_sticky_scroll"),
		icon: Icon::AlignLeft,
	}],
	/// Download the focused file's on-demand Tree-sitter WebAssembly grammar.
	DownloadGrammar => [{
		id: "download_grammar",
		label: "Download Tree-sitter grammar",
		localized: stencil_i18n::tr!("core.commands.download_grammar"),
		icon: Icon::Download,
	}],
	/// Enable or disable Vim modal editing in file editors.
	ToggleVimMode => [{
		id: "toggle_vim_mode",
		label: "Toggle Vim mode",
		localized: Cow::Borrowed("Toggle Vim mode"),
		icon: Icon::Terminal,
	}],
	/// Insert a TextMate/LSP snippet into the focused file editor.
	InsertSnippet => [{
		id: "insert_snippet",
		label: "Insert snippet…",
		localized: Cow::Borrowed("Insert snippet…"),
		icon: Icon::FileCode,
	}],
	/// Jump backward in the workspace navigation jump list.
	NavigateBack => [{
		id: "navigate_back",
		label: "Navigate back",
		localized: Cow::Borrowed("Navigate back"),
		icon: Icon::Back,
	}],
	/// Jump forward in the workspace navigation jump list.
	NavigateForward => [{
		id: "navigate_forward",
		label: "Navigate forward",
		localized: Cow::Borrowed("Navigate forward"),
		icon: Icon::ChevR,
	}],
	/// Toggle inline git blame annotations in code views.
	ToggleGitBlame => [{
		id: "toggle_git_blame",
		label: "Toggle Git Blame",
		localized: stencil_i18n::tr!("core.commands.toggle_git_blame"),
		icon: Icon::Commit,
	}],
	/// Toggle the age-tinted git blame gutter lane in code views.
	ToggleGitBlameGutter => [{
		id: "toggle_git_blame_gutter",
		label: "Toggle Git Blame Gutter",
		localized: stencil_i18n::tr!("core.commands.toggle_git_blame_gutter"),
		icon: Icon::Commit,
	}],
	/// Toggle the GPU-painted code minimap beside the scrollbar rail.
	ToggleMinimap => [{
		id: "toggle_minimap",
		label: "Toggle Minimap",
		localized: stencil_i18n::tr!("core.commands.toggle_minimap"),
		icon: Icon::FileCode,
	}],
	/// Toggle programming font ligatures in code views.
	ToggleFontLigatures => [{
		id: "toggle_font_ligatures",
		label: "Toggle Font Ligatures",
		localized: stencil_i18n::tr!("core.commands.toggle_font_ligatures"),
		icon: Icon::Type,
	}],
	/// Cycle gutter line number mode (Absolute → Relative → Hybrid → Off).
	CycleLineNumberMode => [{
		id: "cycle_line_number_mode",
		label: "Cycle Line Number Mode",
		localized: stencil_i18n::tr!("core.commands.cycle_line_number_mode"),
		icon: Icon::Hash,
	}],
	/// Cycle whitespace rendering mode (None → Selection → Boundary → Trailing → All).
	CycleWhitespaceMode => [{
		id: "cycle_whitespace_mode",
		label: "Cycle Whitespace Rendering",
		localized: stencil_i18n::tr!("core.commands.cycle_whitespace_mode"),
		icon: Icon::Type,
	}],
	/// Go to the focused file's next git change (wrapping).
	NextChange => [{
		id: "next_change",
		label: "Next change",
		localized: stencil_i18n::tr!("core.commands.next_change"),
		icon: Icon::Diff,
	}],
	/// Go to the focused file's previous git change (wrapping).
	PrevChange => [{
		id: "previous_change",
		label: "Previous change",
		localized: stencil_i18n::tr!("core.commands.previous_change"),
		icon: Icon::Diff,
	}],
	/// Enable or disable daemon-side Language Servers (LSP).
	ToggleLsp => [{
		id: "toggle_lsp",
		label: "Toggle Language Server (LSP)",
		localized: Cow::Borrowed("Toggle Language Server (LSP)"),
		icon: Icon::Code,
		keywords: &["lsp", "language server", "intellisense", "code intelligence"],
		localized_keywords: "core.commands.toggle_wrap",
	}],
	/// Restart the active language server for the focused file (or all servers).
	RestartLsp => [{
		id: "restart_lsp",
		label: "Restart Language Server",
		localized: Cow::Borrowed("Restart Language Server"),
		icon: Icon::Refresh,
		keywords: &["lsp", "language server", "reload"],
		localized_keywords: "core.commands.toggle_wrap",
	}],
	/// Jump to the symbol definition under the caret via LSP.
	LspGoToDefinition => [{
		id: "lsp_go_to_definition",
		label: "Go to Definition",
		localized: Cow::Borrowed("Go to Definition"),
		icon: Icon::ArrowRight,
		keywords: &["lsp", "definition", "jump", "symbol"],
		localized_keywords: "core.commands.go_to_line",
	}],
	/// Jump to the symbol type definition under the caret via LSP.
	LspGoToTypeDefinition => [{
		id: "lsp_go_to_type_definition",
		label: "Go to Type Definition",
		localized: Cow::Borrowed("Go to Type Definition"),
		icon: Icon::ArrowRight,
		keywords: &["lsp", "type", "definition"],
		localized_keywords: "core.commands.go_to_line",
	}],
	/// Jump to the symbol implementation under the caret via LSP.
	LspGoToImplementation => [{
		id: "lsp_go_to_implementation",
		label: "Go to Implementation",
		localized: Cow::Borrowed("Go to Implementation"),
		icon: Icon::ArrowRight,
		keywords: &["lsp", "implementation", "trait", "interface"],
		localized_keywords: "core.commands.go_to_line",
	}],
	/// Find all references to the symbol under the caret via LSP.
	LspFindReferences => [{
		id: "lsp_find_references",
		label: "Find References",
		localized: Cow::Borrowed("Find References"),
		icon: Icon::Search,
		keywords: &["lsp", "references", "usages"],
		localized_keywords: "core.commands.go_to_line",
	}],
	/// Rename the symbol under the caret across workspace files via LSP.
	LspRenameSymbol => [{
		id: "lsp_rename_symbol",
		label: "Rename Symbol",
		localized: Cow::Borrowed("Rename Symbol"),
		icon: Icon::Pen,
		keywords: &["lsp", "rename", "refactor"],
		localized_keywords: "core.commands.go_to_line",
	}],
	/// Show available LSP quick-fixes and refactorings at the caret.
	LspCodeActions => [{
		id: "lsp_code_actions",
		label: "Code Actions",
		localized: Cow::Borrowed("Code Actions"),
		icon: Icon::Sparkle,
		keywords: &["lsp", "quick fix", "refactor", "actions"],
		localized_keywords: "core.commands.go_to_line",
	}],
	/// Show LSP hover documentation at the caret.
	LspHover => [{
		id: "lsp_hover",
		label: "Hover",
		localized: Cow::Borrowed("Hover"),
		icon: Icon::Info,
		keywords: &["lsp", "hover", "documentation", "type"],
		localized_keywords: "core.commands.go_to_line",
	}],
	/// Jump to the next diagnostic in the focused file (wrapping).
	LspNextDiagnostic => [{
		id: "lsp_next_diagnostic",
		label: "Next Diagnostic",
		localized: Cow::Borrowed("Next Diagnostic"),
		icon: Icon::Warn,
		keywords: &["lsp", "error", "warning", "diagnostic", "problem"],
		localized_keywords: "core.commands.next_change",
	}],
	/// Jump to the previous diagnostic in the focused file (wrapping).
	LspPrevDiagnostic => [{
		id: "lsp_prev_diagnostic",
		label: "Previous Diagnostic",
		localized: Cow::Borrowed("Previous Diagnostic"),
		icon: Icon::Warn,
		keywords: &["lsp", "error", "warning", "diagnostic", "problem"],
		localized_keywords: "core.commands.previous_change",
	}],
	/// Trigger LSP autocomplete popup at the caret.
	LspTriggerCompletion => [{
		id: "lsp_trigger_completion",
		label: "Trigger Autocomplete",
		localized: Cow::Borrowed("Trigger Autocomplete"),
		icon: Icon::Code,
		keywords: &["lsp", "complete", "autocomplete", "suggest"],
		localized_keywords: "core.commands.toggle_wrap",
	}],
	/// Fold every foldable range of the focused file block.
	FoldAll => [{
		id: "fold_all",
		label: "Fold all",
		localized: stencil_i18n::tr!("core.commands.fold_all"),
		icon: Icon::ChevUp,
	}],
	/// Unfold everything in the focused file block.
	UnfoldAll => [{
		id: "unfold_all",
		label: "Unfold all",
		localized: stencil_i18n::tr!("core.commands.unfold_all"),
		icon: Icon::Chev,
	}],
	/// Reopen the focused file in another encoding.
	ReopenWithEncoding => [{
		id: "reopen_with_encoding",
		label: "Reopen with encoding…",
		localized: stencil_i18n::tr!("core.commands.reopen_with_encoding"),
		icon: Icon::FileCode,
	}],
	/// Convert the focused file's line endings.
	LineEndings => [{
		id: "line_endings",
		label: "Convert line endings…",
		localized: stencil_i18n::tr!("core.commands.line_endings"),
		icon: Icon::FileCode,
	}],
	/// Browse the focused file's folder from its location's crumbs, as a
	/// click on its name does.
	BrowseFolder => [{
		id: "browse_folder",
		label: "Browse folder…",
		localized: stencil_i18n::tr!("core.commands.browse_folder"),
		icon: Icon::FolderOpen,
	}],
	/// Show the focused file in Finder (the platform's file manager).
	RevealFile => [{
		id: "reveal_file",
		label: if cfg!(target_os = "macos") {
			"Reveal file in Finder"
		} else if cfg!(windows) {
			"Reveal file in File Explorer"
		} else {
			"Reveal file in File Manager"
		},
		localized: stencil_platform::in_file_manager_label(&stencil_i18n::tr!("core.commands.reveal_file")).into(),
		icon: Icon::FolderGo,
	}],
	/// Open the focused file in its default app.
	OpenFileOutside => [{
		id: "open_file_outside",
		label: "Open file in default app",
		localized: stencil_i18n::tr!("core.commands.open_file_outside"),
		icon: Icon::Open,
	}],
	/// Copy the focused file's path.
	CopyFilePath => [{
		id: "copy_file_path",
		label: "Copy file path",
		localized: stencil_i18n::tr!("core.commands.copy_file_path"),
		icon: Icon::Copy,
	}],
	/// Copy the focused file's path relative to its project root.
	CopyRelativePath => [{
		id: "copy_relative_path",
		label: "Copy relative path",
		localized: stencil_i18n::tr!("core.commands.copy_relative_path"),
		icon: Icon::Copy,
	}],
	/// Paste the focused file block's selection, with its path and lines,
	/// into an agent block's prompt without sending it
	/// ([`super::file::send`]).
	SendSelectionToAgent => [{
		id: "send_selection_to_agent",
		label: "Send selection to agent",
		localized: stencil_i18n::tr!("core.commands.send_selection_to_agent"),
		icon: Icon::Send,
	}],
	/// Open the Inline AI Edit prompt bar anchored to the current selection or
	/// caret in the focused code view ([`super::file::inline_ai`]).
	InlineAiEdit => [{
		id: "inline_ai_edit",
		label: "Inline AI edit…",
		localized: Cow::Borrowed("Inline AI edit…"),
		icon: Icon::Sparkle,
	}],
	/// Toggle automatic ghost-text AI edit predictions after typing pauses
	/// ([`super::file::predict`]).
	ToggleEditPredictions => [{
		id: "toggle_edit_predictions",
		label: "Toggle edit predictions",
		localized: Cow::Borrowed("Toggle edit predictions"),
		icon: Icon::Sparkle,
	}],
	/// Trigger an edit prediction immediately at the primary caret
	/// ([`super::file::predict`]).
	TriggerEditPrediction => [{
		id: "trigger_edit_prediction",
		label: "Trigger edit prediction",
		localized: Cow::Borrowed("Trigger edit prediction"),
		icon: Icon::Wand,
	}],
	/// Sign in to a Stencil account: the browser opens and the sign-in card
	/// waits for it.
	SignIn => [{
		id: "sign_in",
		label: "Sign in to Stencil",
		localized: stencil_i18n::tr!("core.commands.sign_in"),
		icon: Icon::LogIn,
	}],
	/// Sign out of the Stencil account.
	SignOut => [{
		id: "sign_out",
		label: "Sign out of Stencil",
		localized: stencil_i18n::tr!("core.commands.sign_out"),
		icon: Icon::LogOut,
	}],
	/// Ask the build service for a newer Tern now (desktop windows that
	/// update: `super::update`).
	CheckForUpdates => [{
		id: "check_for_updates",
		label: "Check for updates",
		localized: stencil_i18n::tr!("core.commands.check_for_updates"),
		icon: Icon::Fetch,
	}],
	/// Open the release notes of every version up to this one, newest first,
	/// as a note (the What's new an update opens once, in full).
	ReleaseNotes => [{
		id: "release_notes",
		label: "What's new: release notes",
		localized: stencil_i18n::tr!("core.commands.release_notes"),
		icon: Icon::History,
		keywords: &["changelog", "updates", "version", "news"],
		localized_keywords: "core.command_keywords.release_notes",
	}],
	/// Open the macOS permissions guide: what Tern, and so the programs it
	/// runs, may do in Privacy & Security ([`super::permissions`]).
	MacosPermissions => [{
		id: "macos_permissions",
		label: "Set up macOS permissions",
		localized: stencil_i18n::tr!("core.commands.macos_permissions"),
		icon: Icon::Shield,
		keywords: &[
			"privacy",
			"security",
			"full disk access",
			"local network",
			"developer tools",
			"daemon",
		],
		localized_keywords: "core.command_keywords.macos_permissions",
	}],
	/// Open Tern's documentation site ([`DOCS_URL`]) in the browser.
	Help => [{
		id: "help",
		label: "Help & documentation",
		localized: stencil_i18n::tr!("core.commands.help"),
		icon: Icon::Help,
		keywords: &["docs", "manual", "guide"],
		localized_keywords: "core.command_keywords.help",
	}],
	/// Open Tern's manual, built in, in a file block: its contents page,
	/// whose links lead through the book ([`super::manual`]).
	OpenManual => [{
		id: "open_manual",
		label: "Open Tern manual",
		localized: stencil_i18n::tr!("core.commands.open_manual"),
		icon: Icon::Help,
		keywords: &["docs", "documentation", "manual", "guide", "offline", "help"],
		localized_keywords: "core.command_keywords.open_manual",
	}],
	/// Search Tern's manual in the palette ([`palette::Scope::Manual`]).
	SearchManual => [{
		id: "search_manual",
		label: "Search Tern manual…",
		localized: stencil_i18n::tr!("core.commands.search_manual"),
		icon: Icon::Search,
		keywords: &["docs", "documentation", "manual", "guide", "offline", "help"],
		localized_keywords: "core.command_keywords.search_manual",
	}],
	/// Profile Tern while the user shows what is slow, then send the
	/// profile to the Tern team (save it, in a development build); while
	/// profiling, finish it ([`super::report`]).
	ReportPerformance => [{
		id: "report_performance",
		label: "Report performance issue",
		localized: stencil_i18n::tr!("core.commands.report_performance"),
		icon: Icon::Activity,
		keywords: &["slow", "lag", "profile", "trace", "perf", "feedback"],
		localized_keywords: "core.command_keywords.report_performance",
	}],
	/// Write the Tern team about a problem or a wish, optionally with a
	/// screenshot of the window ([`super::report`]).
	ReportIssue => [{
		id: "report_issue",
		label: "Report issue or feature request…",
		localized: stencil_i18n::tr!("core.commands.report_issue"),
		icon: Icon::Message,
		keywords: &["bug", "feedback", "feature", "idea", "suggestion", "support"],
		localized_keywords: "core.command_keywords.report_issue",
	}],
	/// Install the downloaded build and start it (offered while one is
	/// pending).
	RestartToUpdate => [{
		id: "restart_to_update",
		label: "Restart to update",
		localized: stencil_i18n::tr!("core.commands.restart_to_update"),
		icon: Icon::Download,
	}],
	/// Restart this machine's session daemon as this build's (whenever this
	/// window is attached to one it can restart: `super::daemon`).
	RestartSessionDaemon => [{
		id: "restart_session_daemon",
		label: "Restart session daemon",
		localized: stencil_i18n::tr!("core.commands.restart_session_daemon"),
		icon: Icon::Server,
	}],
	/// Have Tern install omp, keep it up to date and put it on `PATH`
	/// (`super::managed`; offered until Tern manages it).
	InstallOmp => [{
		id: "install_omp",
		label: "Install omp",
		localized: stencil_i18n::tr!("core.commands.install_omp"),
		icon: Icon::Download,
		keywords: &["oh-my-pi", "agent", "coding agent", "path"],
		localized_keywords: "core.command_keywords.install_omp",
	}],
	/// Ask build.stencil.so for a newer omp now (while Tern manages it).
	CheckOmpUpdates => [{
		id: "check_omp_updates",
		label: "Check for omp updates",
		localized: stencil_i18n::tr!("core.commands.check_omp_updates"),
		icon: Icon::Fetch,
		keywords: &["oh-my-pi", "agent", "coding agent", "path"],
		localized_keywords: "core.command_keywords.check_omp_updates",
	}],
	/// Stop managing omp: remove Tern's omp, its link or `Path` entry.
	StopManagingOmp => [{
		id: "stop_managing_omp",
		label: "Stop managing omp",
		localized: stencil_i18n::tr!("core.commands.stop_managing_omp"),
		icon: Icon::X,
		keywords: &["oh-my-pi", "agent", "coding agent", "path"],
		localized_keywords: "core.command_keywords.stop_managing_omp",
	}],
	/// Have Tern install ovnfs, keep it up to date and put it on `PATH`
	/// (`super::managed`; offered until Tern manages it).
	InstallOvnfs => [{
		id: "install_ovnfs",
		label: "Install ovnfs",
		localized: stencil_i18n::tr!("core.commands.install_ovnfs"),
		icon: Icon::Download,
		keywords: &["checkout", "copy-on-write", "worktree", "path"],
		localized_keywords: "core.command_keywords.install_ovnfs",
	}],
	/// Ask build.stencil.so for a newer ovnfs now (while Tern manages it).
	CheckOvnfsUpdates => [{
		id: "check_ovnfs_updates",
		label: "Check for ovnfs updates",
		localized: stencil_i18n::tr!("core.commands.check_ovnfs_updates"),
		icon: Icon::Fetch,
		keywords: &["checkout", "copy-on-write", "worktree", "path"],
		localized_keywords: "core.command_keywords.check_ovnfs_updates",
	}],
	/// Stop managing ovnfs: remove Tern's ovnfs, its link or `Path` entry.
	StopManagingOvnfs => [{
		id: "stop_managing_ovnfs",
		label: "Stop managing ovnfs",
		localized: stencil_i18n::tr!("core.commands.stop_managing_ovnfs"),
		icon: Icon::X,
		keywords: &["checkout", "copy-on-write", "worktree", "path"],
		localized_keywords: "core.command_keywords.stop_managing_ovnfs",
	}],
	/// Have Tern install ABKit, keep it up to date and link it at
	/// `~/.o2/lib/abkit` (`super::managed`; offered until Tern manages it).
	InstallAbkit => [{
		id: "install_abkit",
		label: "Install ABKit",
		localized: stencil_i18n::tr!("core.commands.install_abkit"),
		icon: Icon::Download,
		keywords: &["webkit", "web engine", "browser", "web view"],
		localized_keywords: "core.command_keywords.install_abkit",
	}],
	/// Ask build.stencil.so for a newer ABKit now (while Tern manages it).
	CheckAbkitUpdates => [{
		id: "check_abkit_updates",
		label: "Check for ABKit updates",
		localized: stencil_i18n::tr!("core.commands.check_abkit_updates"),
		icon: Icon::Fetch,
		keywords: &["webkit", "web engine", "browser", "web view"],
		localized_keywords: "core.command_keywords.check_abkit_updates",
	}],
	/// Stop managing ABKit: remove Tern's link and its versions nothing runs.
	StopManagingAbkit => [{
		id: "stop_managing_abkit",
		label: "Stop managing ABKit",
		localized: stencil_i18n::tr!("core.commands.stop_managing_abkit"),
		icon: Icon::X,
		keywords: &["webkit", "web engine", "browser", "web view"],
		localized_keywords: "core.command_keywords.stop_managing_abkit",
	}],
}

impl Command {
	/// Its label where it shows in `app` (palette, tab menu): Move tab
	/// left and right read up and down where the tabs run down a column
	/// (vertical tabs, rail's column).
	pub fn label_in(self, app: &Tern) -> Cow<'static, str> {
		match self {
			Self::MoveTabLeft if vtabs::column(app) => stencil_i18n::tr!("core.commands.move_tab_up"),
			Self::MoveTabRight if vtabs::column(app) => {
				stencil_i18n::tr!("core.commands.move_tab_down")
			},
			Self::RecordPane if super::record::focused_recording(app) => {
				stencil_i18n::tr!("core.commands.stop_recording")
			},
			#[cfg(desktop)]
			Self::ReportPerformance if super::report::profiling(app) => {
				stencil_i18n::tr!("core.commands.finish_profiling")
			},
			_ => self.label(),
		}
	}

	/// The tool an Install, Check for updates or Stop managing command acts
	/// on: ovnfs and ABKit for their own, omp for the rest.
	#[cfg(desktop)]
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
		BY_ID.get(id).copied()
	}

	/// The keycaps of the chord shown for it (the keymap's first, else
	/// [`Command::native`]), empty when no key runs it.
	pub fn keys(self) -> Vec<Cow<'static, str>> {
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
			self.label().into_owned()
		} else {
			format!("{}  {keys}", self.label())
		}
	}

	/// Menu sub-label: the shortcut as one label (`⌘D`, `Ctrl+Shift+Enter`
	/// on PCs).
	pub fn shortcut(self) -> String {
		keymap::label(&self.keys())
	}

	/// Whether the command can run now (the palette lists only those): file
	/// commands need a focused file block that can do them.
	pub fn available(self, app: &Tern) -> bool {
		let file = super::file::focused(app)
			.and_then(|id| app.session.pane(id))
			.and_then(|p| p.file());
		if super::draft::value_focused(app) {
			match self {
				Self::Save | Self::GoToLine | Self::ToggleWrap => return true,
				Self::SaveAs | Self::Revert | Self::ToggleSource | Self::ReopenWithEncoding => {
					return false;
				},
				_ => {},
			}
		}
		match self {
			// The outline and the forms edit the text in place.
			Self::Save | Self::SaveAs | Self::Revert => file.is_some_and(|b| {
				b.mode.is_text()
					|| (b.kind.is_text()
						&& matches!(
							b.mode,
							stencil_code::Mode::Outline
								| stencil_code::Mode::Form
								| stencil_code::Mode::Packages
								| stencil_code::Mode::Rules
						))
			}),
			Self::GoToLine
			| Self::ReopenWithEncoding
			| Self::FormatDocument
			| Self::FormatSelection
			| Self::DocumentSymbols => file.is_some_and(|b| b.mode.is_text()),
			Self::LineEndings
			| Self::ToggleWrap
			| Self::ToggleStickyScroll
			| Self::InsertSnippet
			| Self::ToggleGitBlame
			| Self::ToggleGitBlameGutter
			| Self::ToggleMinimap
			| Self::ToggleFontLigatures
			| Self::CycleLineNumberMode
			| Self::CycleWhitespaceMode
			| Self::FoldAll
			| Self::UnfoldAll => file.is_some_and(|b| b.mode.is_code()),
			Self::ToggleVimMode => true,
			Self::NavigateBack | Self::NavigateForward => file.is_some(),
			Self::DownloadGrammar => cfg!(desktop) && file.is_some_and(|b| b.mode.is_code()),
			Self::ToggleSource => file.is_some_and(|b| {
				matches!(
					b.kind,
					stencil_code::Kind::Markdown
						| stencil_code::Kind::Markup
						| stencil_code::Kind::Diagram
						| stencil_code::Kind::Data
						| stencil_code::Kind::Manifest
						| stencil_code::Kind::Lockfile
						| stencil_code::Kind::Tasks
						| stencil_code::Kind::Rules
				)
			}),
			Self::NextChange | Self::PrevChange => {
				super::file::focused(app).is_some_and(|id| super::file::has_changes(app, id))
			},
			Self::ToggleLsp => true,
			Self::RestartLsp => app.session.settings.lsp.enabled,
			Self::LspNextDiagnostic
			| Self::LspPrevDiagnostic
			| Self::LspGoToDefinition
			| Self::LspGoToTypeDefinition
			| Self::LspGoToImplementation
			| Self::LspFindReferences
			| Self::LspRenameSymbol
			| Self::LspCodeActions
			| Self::LspHover
			| Self::LspTriggerCompletion => {
				super::file::focused(app).is_some_and(|id| super::file::supports_lsp(app, id, self))
			},
			Self::RevealFile | Self::OpenFileOutside | Self::CopyFilePath | Self::CopyRelativePath => {
				file.is_some()
			},
			Self::FocusChanges | Self::FocusBranches => super::files::in_repo(app),
			Self::SendSelectionToAgent => super::file::send::available(app),
			Self::InlineAiEdit | Self::TriggerEditPrediction => super::file::inline_ai::available(app),
			Self::ToggleEditPredictions => true,
			Self::MacosPermissions => cfg!(target_os = "macos"),
			// The book is built into desktop windows.
			Self::OpenManual | Self::SearchManual => cfg!(desktop),
			Self::OpenSyntaxesFolder => cfg!(native),
			Self::BrowseFolder => file.is_some_and(|b| !b.is_note()),
			// These act on a focused picture in picture.
			Self::PipDock(_) | Self::PipCorner(_) => super::pip::focused(app),
			Self::PipStashAll => app.session.tab().is_some_and(|t| !t.pips.is_empty()),
			// A block sharing a split to grow, shrink or size within it.
			Self::GrowPane | Self::ShrinkPane | Self::SizePane(_) => app.session.focused_in_split(),
			// A pane to park, or to move in with another tab's: a block that
			// has its tab to itself stays with it.
			Self::ParkPane | Self::MovePaneToTab => app
				.session
				.focus_id()
				.is_some_and(|id| !app.session.indivisible(id)),
			// Cards to draw.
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
			// A connected remote host shown, one window of it at a time.
			Self::SwitchHostWindow => {
				let s = &app.session;
				cfg!(native)
					&& s.host(s.current_host()).is_some_and(|h| {
						!h.is_local()
							&& h.link.state == crate::session::hosts::HostState::Connected
							&& !h
								.link
								.client()
								.is_some_and(crate::daemon::client::Client::shows_every)
					})
			},
			Self::ReopenClosedTab => app.session.closed_tabs().next().is_some(),
			// A tidy title that differs from the one the tab has.
			Self::TidyTabTitle => app
				.session
				.tab()
				.is_some_and(|t| app.session.tidy_name(t.id).is_some()),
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
			// A terminal whose daemon records panes (Stop recording on one
			// recorded).
			Self::RecordPane => super::record::available(app),
			Self::SignOut => super::account::signed_in(app),
			// A window that updates itself; Restart while a build is pending.
			#[cfg(desktop)]
			Self::CheckForUpdates => super::update::applies(app),
			#[cfg(desktop)]
			Self::RestartToUpdate => super::update::pending(app).is_some(),
			// The web client and iOS don't update or restart themselves.
			#[cfg(not(desktop))]
			Self::CheckForUpdates | Self::RestartToUpdate | Self::RestartTern => false,
			#[cfg(native)]
			Self::RestartSessionDaemon => super::daemon::restartable(app),
			#[cfg(wasm)]
			Self::RestartSessionDaemon => false,
			// A desktop window: Install until Tern manages omp, then the rest.
			#[cfg(desktop)]
			Self::InstallOmp | Self::InstallOvnfs | Self::InstallAbkit => {
				let tool = self.tool();
				super::managed::applies(app, tool) && !super::managed::managed(app, tool)
			},
			#[cfg(desktop)]
			Self::CheckOmpUpdates
			| Self::StopManagingOmp
			| Self::CheckOvnfsUpdates
			| Self::StopManagingOvnfs
			| Self::CheckAbkitUpdates
			| Self::StopManagingAbkit => {
				let tool = self.tool();
				super::managed::applies(app, tool) && super::managed::managed(app, tool)
			},
			#[cfg(not(desktop))]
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
			#[cfg(desktop)]
			Self::UpdateRemoteHost => hosts::update::any(app),
			#[cfg(not(desktop))]
			Self::UpdateRemoteHost => false,
			// A window that saves the hosts it adds (a browser tab has none).
			Self::ForgetHost => cfg!(native) && !app.session.is_ephemeral(),
			// A machine that serves its sessions: macOS, Linux and Windows.
			Self::ConnectMobile => {
				cfg!(desktop)
			},
			// A local tab with a pane in a git checkout, while no send runs
			// (signed in for Stencil Cloud).
			#[cfg(desktop)]
			Self::SendToCloud => cfg!(cloud) && super::cloud::available(app),
			#[cfg(not(desktop))]
			Self::SendToCloud => false,
			#[cfg(desktop)]
			Self::BringBackFromCloud => cfg!(cloud) && super::cloud::back_unavailable(app).is_none(),
			#[cfg(not(desktop))]
			Self::BringBackFromCloud => false,
			// This machine's pane in a git checkout, signed in for Stencil
			// Cloud.
			#[cfg(desktop)]
			Self::CloudEnvironment => cfg!(cloud) && super::cloud_env::available(app),
			#[cfg(not(desktop))]
			Self::CloudEnvironment => false,
			// Where Cloud environment… is offered, while no send runs.
			#[cfg(desktop)]
			Self::SetUpCloudEnvironment => cfg!(cloud) && super::cloud::discover_available(app),
			#[cfg(not(desktop))]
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
			// A focused screen block.
			Self::ScreenFullScreen => super::screen::focused(app),
			// A focused screen block whose pointer and keys go to its host.
			Self::ScreenGrab => super::screen::drives(app),
			// Where this machine runs git, or the current session's host's
			// daemon runs it.
			Self::NewGitBlock => {
				stencil_git::IN_PROCESS
					|| !crate::session::hosts::on_this_machine(app.session.current_host())
			},
			Self::NewFilesBlock => true,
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
			// Builds that offer the Workplane (`cfg(workplane)`, build.rs).
			Self::NewWorkplane => cfg!(workplane),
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
				.and_then(|id| app.stage.grid(&app.ui, id))
				.is_some_and(stencil_termview::Grid::has_marks),
			// The draft editor is open, or the focused pane's composer holds
			// a draft.
			Self::EditDraft => super::draft::available(app),
			// The focused chat shows a tray with cards.
			Self::FocusGlance => super::surface::has_glance(app),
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
			#[cfg(desktop)]
			Self::CopySessionLink => super::session_link::tab_pane(app).is_some(),
			#[cfg(not(desktop))]
			Self::CopySessionLink => false,
			// The devtools' meter.
			Self::Fps => cfg!(feature = "devtools"),
			// A desktop window, which keeps and sends reports; one
			// performance report at a time.
			#[cfg(desktop)]
			Self::ReportPerformance => super::report::performance_available(app),
			#[cfg(not(desktop))]
			Self::ReportPerformance | Self::ReportIssue => false,
			// A desktop window's Files tree on a remote host (with a
			// selection, to download).
			#[cfg(desktop)]
			Self::FilesUpload => super::files::ops::upload_dir(app, true).is_some(),
			#[cfg(desktop)]
			Self::FilesDownload => super::files::ops::download_selection(app).is_some(),
			#[cfg(not(desktop))]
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
			Self::SurfaceMdColors(colors) => s.settings.surface_md_colors == colors,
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
				super::prefs::open_carly_tasks(app, None);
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
			Self::FindPane => {
				palette::toggle_scope(app, palette::Scope::Panes);
				return;
			},
			Self::ShowRunning => {
				palette::toggle_scope(app, palette::Scope::Running);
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
			Self::NewWorkplane => {
				// A key or a plugin runs it unlisted: only where it's offered.
				if cfg!(workplane) {
					super::workplane::open(app);
				}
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
			Self::ScreenFullScreen => {
				super::screen::toggle_focused_full(app);
				return;
			},
			Self::ScreenGrab => {
				super::screen::toggle_focused_grab(app);
				return;
			},
			Self::NewGitBlock => {
				super::git::open(app);
				return;
			},
			Self::NewFilesBlock => {
				super::explorer::open(app);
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
			Self::GrowPane | Self::ShrinkPane => {
				let floor = super::stage::floor(app);
				app.session.grow_focused(self == Self::GrowPane, floor);
			},
			Self::SizePane(share) => {
				let floor = super::stage::floor(app);
				app.session.size_focused(share, floor);
			},
			Self::NextPane => s.focus_cycle(1),
			Self::PrevPane => s.focus_cycle(-1),
			Self::NextTab | Self::PrevTab => {
				let step = if self == Self::NextTab { 1 } else { -1 };
				super::stage::head(app, step);
				app.session.cycle_tab(step);
			},
			Self::NextTabAcross | Self::PrevTabAcross => {
				let step = if self == Self::NextTabAcross { 1 } else { -1 };
				super::stage::head(app, step);
				app.session.cycle_tab_across(step);
			},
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
					app.ui
						.handle_input(stencil_ui::InputEvent::Command(stencil_ui::EditCommand::Copy));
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
			Self::Paste => app.input.paste = Some(super::Paste::Pane),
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
				// Find again where a find already has the keyboard widens it
				// to the project.
				if super::search::has_focus(app) {
					super::search::open(app, None);
					return;
				}
				if find::has_focus(app) {
					find::widen(app);
					return;
				}
				let block = super::sqlite::find(app);
				let block = block || super::notebook::find(app);
				let block = block
					|| super::board::find(app)
					|| super::profiler::focus_filter(app)
					|| super::disasm::focus_filter(app);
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
			Self::EditDraft => {
				palette::close(app);
				super::draft::toggle(app);
				return;
			},
			Self::FocusGlance => {
				palette::close(app);
				super::surface::focus_glance(app);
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
			Self::FontUp => super::zoom::step_font(app, Some(1)),
			Self::FontDown => super::zoom::step_font(app, Some(-1)),
			Self::FontReset => super::zoom::step_font(app, None),
			Self::Theme => {
				palette::close(app);
				theme_picker::open(app);
				return;
			},
			Self::AdjustColors => {
				super::hud::open_colors(app);
				return;
			},
			Self::ResetColors => super::colors::reset(app),
			Self::Opacity => {
				super::hud::open(app, super::hud::Knob::Opacity);
				return;
			},
			Self::Blur => {
				super::hud::open(app, super::hud::Knob::Blur);
				return;
			},
			Self::Gaps => {
				super::hud::open(app, super::hud::Knob::PaneGap);
				return;
			},
			Self::ToggleAppearance => {
				let pref = if app.dark_slot() {
					ThemePref::Light
				} else {
					ThemePref::Dark
				};
				app.session.set_appearance(pref);
			},
			Self::CopyOnSelect => s.toggle_copy_on_select(),
			Self::NativeSurfaces => s.toggle_native_surfaces(),
			Self::SurfaceHeadings(headings) => s.set_surface_headings(headings),
			Self::SurfaceMdColors(colors) => s.set_surface_md_colors(colors),
			Self::SurfaceDiffs => s.toggle_surface_diffs(),
			Self::FoldWork => s.toggle_surface_fold_work(),
			Self::FoldThinking => s.toggle_surface_fold_thinking(),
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
				stencil_kit::toast(
					&mut app.ui,
					&stencil_i18n::tr!("core.command_feedback.reloaded_settings"),
					"settings.json",
				);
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
			Self::OpenSyntaxesFolder => {
				palette::close(app);
				#[cfg(native)]
				open_syntaxes_folder(app);
				return;
			},
			Self::Quit => app.quit = true,
			Self::Inbox => {
				super::inbox::shortcut(app);
				return;
			},
			Self::PeekNextWaiting => {
				super::inbox::peek_next_waiting(app);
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
					let sub = stencil_i18n::tr!(
						"core.command_feedback.was_before_rename_to_undo",
						before = &before,
					);
					let title =
						stencil_i18n::tr!("core.command_feedback.tab_is_now_name", name = &name,);
					stencil_kit::toast(&mut app.ui, &title, &sub);
				}
			},
			Self::CopySessionLink => {
				palette::close(app);
				#[cfg(desktop)]
				super::session_link::copy(app);
			},
			Self::RecordPane => {
				palette::close(app);
				super::record::toggle_focused(app);
				return;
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
			Self::ChangeLanguage => {
				picker::open_language(app);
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
			Self::FocusFileTree => {
				palette::close(app);
				super::files::focus_on(app, crate::filetree::FilesTab::Files);
				return;
			},
			Self::FocusChanges => {
				palette::close(app);
				super::files::focus_on(app, crate::filetree::FilesTab::Changes);
				return;
			},
			Self::FocusBranches => {
				palette::close(app);
				super::files::focus_on(app, crate::filetree::FilesTab::Refs);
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
				#[cfg(desktop)]
				super::files::ops::upload_files(app, true);
				return;
			},
			Self::FilesDownload => {
				palette::close(app);
				#[cfg(desktop)]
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
				#[cfg(native)]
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
				#[cfg(desktop)]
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
				#[cfg(desktop)]
				super::cloud::start(app);
				return;
			},
			Self::BringBackFromCloud => {
				palette::close(app);
				#[cfg(desktop)]
				super::cloud::bring_back(app);
				return;
			},
			Self::CloudEnvironment => {
				palette::close(app);
				#[cfg(desktop)]
				super::cloud_env::open(app);
				return;
			},
			Self::SetUpCloudEnvironment => {
				palette::close(app);
				#[cfg(desktop)]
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
				#[cfg(all(feature = "devtools", native))]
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
				super::search::open(app, None);
				return;
			},
			Self::ReplaceInProject => {
				super::search::open_replace(app);
				return;
			},
			Self::SearchFolder => {
				super::search::open_here(app);
				return;
			},
			Self::FormatDocument => {
				palette::close(app);
				// The language server formats first when enabled; the external
				// formatter (rustfmt, prettier, …) is the fallback.
				if !super::file::request_format(app)
					&& let Some(id) = super::file::focused(app)
				{
					super::file::format_document(app, id);
				}
				return;
			},
			Self::FormatSelection => {
				palette::close(app);
				if let Some(id) = super::file::focused(app) {
					super::file::format_selection(app, id);
				}
				return;
			},
			Self::ToggleFormatOnSave => {
				palette::close(app);
				let next = !app.session.settings.files.format_on_save;
				app.session.settings.files.format_on_save = next;
				app.session.save_settings();
				stencil_kit::toast(
					&mut app.ui,
					if next {
						"Format on save enabled"
					} else {
						"Format on save disabled"
					},
					"",
				);
				return;
			},
			Self::DocumentSymbols => {
				palette::open_scope(app, palette::Scope::Symbols);
				return;
			},
			Self::WorkspaceSymbols => {
				palette::open_scope(app, palette::Scope::WorkspaceSymbols);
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
			Self::OpenManual => {
				palette::close(app);
				#[cfg(desktop)]
				super::manual::open(app, None, None, super::file::Where::Default);
				return;
			},
			Self::SearchManual => {
				palette::open_scope(app, palette::Scope::Manual);
				return;
			},
			Self::ReportPerformance => {
				palette::close(app);
				#[cfg(desktop)]
				super::report::performance(app);
				return;
			},
			Self::ReportIssue => {
				palette::close(app);
				#[cfg(desktop)]
				super::report::feedback(app);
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
			| Self::ToggleStickyScroll
			| Self::DownloadGrammar
			| Self::InsertSnippet
			| Self::NavigateBack
			| Self::NavigateForward
			| Self::ToggleGitBlame
			| Self::ToggleGitBlameGutter
			| Self::ToggleMinimap
			| Self::ToggleFontLigatures
			| Self::CycleLineNumberMode
			| Self::CycleWhitespaceMode
			| Self::NextChange
			| Self::PrevChange
			| Self::FoldAll
			| Self::UnfoldAll
			| Self::ReopenWithEncoding
			| Self::LineEndings
			| Self::BrowseFolder
			| Self::RevealFile
			| Self::OpenFileOutside
			| Self::CopyFilePath
			| Self::CopyRelativePath
			| Self::ToggleLsp
			| Self::RestartLsp
			| Self::LspGoToDefinition
			| Self::LspGoToTypeDefinition
			| Self::LspGoToImplementation
			| Self::LspFindReferences
			| Self::LspRenameSymbol
			| Self::LspCodeActions
			| Self::LspHover
			| Self::LspNextDiagnostic
			| Self::LspPrevDiagnostic
			| Self::LspTriggerCompletion => {
				palette::close(app);
				super::file::command(app, self);
				return;
			},
			Self::ToggleVimMode => {
				palette::close(app);
				super::file::toggle_vim_mode(app);
				return;
			},
			// A file block's selection, or a git diff's.
			Self::SendSelectionToAgent => {
				palette::close(app);
				super::file::send::send(app);
				return;
			},
			Self::InlineAiEdit => {
				palette::close(app);
				super::file::inline_ai::open(app);
				return;
			},
			Self::ToggleEditPredictions => {
				palette::close(app);
				super::file::predict::toggle(app);
				return;
			},
			Self::TriggerEditPrediction => {
				palette::close(app);
				super::file::predict::trigger_now(app);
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
				#[cfg(native)]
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
				#[cfg(desktop)]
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
				#[cfg(desktop)]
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
#[cfg(native)]
fn screenshot(app: &mut Tern) {
	super::screenshot::take(app);
	app.render();
}

/// A browser tab cannot read its canvas back: says so.
#[cfg(wasm)]
fn screenshot(app: &mut Tern) {
	stencil_kit::toast_level(
		&mut app.ui,
		stencil_kit::ToastLevel::Info,
		&stencil_i18n::tr!("core.command_feedback.screenshots_need_the_tern_app"),
		&stencil_i18n::tr!("core.command_feedback.a_browser_tab_cannot_read_its_window_back"),
	);
}

/// Scrolls the focused pane's view through its grid (surface blocks count
/// by the pixel).
fn scroll(app: &mut Tern, by: Scroll) {
	let Some(id) = app.session.focus_id() else {
		return;
	};
	let Some(handle) = app.stage.grid_handle(id) else {
		return;
	};
	let Tern { ui, session, .. } = app;
	let Some(term) = session.pane_mut(id).and_then(|p| p.term.as_mut()) else {
		return;
	};
	let page = i32::from(term.screen().rows().saturating_sub(1).max(1));
	handle.with_term(ui, Some(term), |grid, ui, term| {
		let Some(term) = term else { return };
		match by {
			Scroll::Lines(n) => grid.scroll_by(ui, term, n),
			Scroll::Pages(n) => grid.scroll_by(ui, term, n.saturating_mul(page)),
			Scroll::Top => grid.scroll_by(ui, term, i32::MAX),
			Scroll::Bottom => grid.scroll_to_end(ui, term),
		}
	});
}

/// Scrolls the focused pane `delta` prompts (shell integration marks).
fn jump_prompt(app: &mut Tern, delta: i32) {
	let Some(id) = app.session.focus_id() else {
		return;
	};
	let Some(handle) = app.stage.grid_handle(id) else {
		return;
	};
	let Tern { ui, session, .. } = app;
	if let Some(term) = session.pane_mut(id).and_then(|p| p.term.as_mut()) {
		handle.with_term(ui, Some(term), |grid, ui, term| {
			if let Some(term) = term {
				grid.scroll_to_prompt(ui, term, delta);
			}
		});
	}
}

/// Scrolls the focused pane's chat to the start of the reply above its
/// view ([`stencil_termview::Grid::scroll_to_reply`]).
fn jump_reply(app: &mut Tern) {
	let Some(id) = app.session.focus_id() else {
		return;
	};
	let Some(handle) = app.stage.grid_handle(id) else {
		return;
	};
	let Tern { ui, session, .. } = app;
	if let Some(term) = session.pane_mut(id).and_then(|p| p.term.as_mut()) {
		handle.with_term(ui, Some(term), |grid, ui, term| {
			if let Some(term) = term {
				grid.scroll_to_reply(ui, term);
			}
		});
	}
}

/// Folds or unfolds the long command output nearest the focused pane's
/// view ([`stencil_termview::Grid::toggle_fold`]).
fn fold_output(app: &mut Tern) {
	let Some(id) = app.session.focus_id() else {
		return;
	};
	let Some(handle) = app.stage.grid_handle(id) else {
		return;
	};
	let Tern { ui, session, .. } = app;
	if let Some(term) = session.pane_mut(id).and_then(|p| p.term.as_mut()) {
		handle.with_term(ui, Some(term), |grid, ui, term| {
			if let Some(term) = term {
				grid.toggle_fold(ui, term);
			}
		});
	}
}

/// Writes command output a pane's scrollback keeps only in part (the
/// whole of it, [`stencil_termview::TermAction::Output`]) to a
/// temporary file and opens it in the external editor, as
/// [`open_scrollback`] does the scrollback.
#[cfg(native)]
pub(crate) fn open_output(app: &mut Tern, pane: u64, text: String) {
	let path = std::env::temp_dir().join(format!(
		"tern-output-{}-{pane}-{}.txt",
		std::process::id(),
		jiff::Timestamp::now().as_millisecond()
	));
	match std::fs::write(&path, text) {
		#[cfg(desktop)]
		Ok(()) if !app.session.settings.git.external_editor.trim().is_empty() => {
			let line = app.session.settings.git.external_editor.clone();
			super::git::menus::spawn_line(app, &line, &path, &stencil_i18n::tr!("git.menus.editor"));
		},
		Ok(()) => app.system.open_path(path),
		Err(error) => stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Error,
			&stencil_i18n::tr!("core.command_feedback.could_not_write_the_command_s_output"),
			&error.to_string(),
		),
	}
}

/// A browser tab has no files or editors: says so.
#[cfg(wasm)]
pub(crate) fn open_output(app: &mut Tern, _pane: u64, _text: String) {
	stencil_kit::toast_level(
		&mut app.ui,
		stencil_kit::ToastLevel::Info,
		&stencil_i18n::tr!("core.command_feedback.the_whole_output_needs_the_tern_app"),
		&stencil_i18n::tr!("core.command_feedback.a_browser_tab_has_no_editor_to_open_it"),
	);
}

/// Writes the focused pane's scrollback to a temporary file and opens it in
/// the external editor (Settings › Files), else the default application.
#[cfg(native)]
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
		#[cfg(desktop)]
		Ok(()) if !app.session.settings.git.external_editor.trim().is_empty() => {
			let line = app.session.settings.git.external_editor.clone();
			super::git::menus::spawn_line(app, &line, &path, &stencil_i18n::tr!("git.menus.editor"));
		},
		Ok(()) => app.system.open_path(path),
		Err(error) => stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Error,
			&stencil_i18n::tr!("core.command_feedback.could_not_write_the_scrollback"),
			&error.to_string(),
		),
	}
}

/// A browser tab has no files or editors: says so.
#[cfg(wasm)]
fn open_scrollback(app: &mut Tern) {
	stencil_kit::toast_level(
		&mut app.ui,
		stencil_kit::ToastLevel::Info,
		&stencil_i18n::tr!("core.command_feedback.open_scrollback_needs_the_tern_app"),
		&stencil_i18n::tr!("core.command_feedback.a_browser_tab_has_no_editor_to_open_it"),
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
#[cfg(native)]
const STATE_SNAPSHOT: &str = "tern-state.json";

/// Open logs and app state: has the log's buffered lines written out, writes
/// a snapshot of what Tern shows (`Tern::state`, the control protocol's
/// `state`) with the folders Tern keeps its files in to `tern-state.json`
/// in the log folder, then opens the folder in Files and the snapshot in a
/// preview block. The snapshot holds the running command line and the
/// selection: it is written only when asked for.
#[cfg(native)]
fn open_logs(app: &mut Tern) {
	use stencil_sys::user::Env;

	use super::file::{FileRef, Open, Where};

	let Some(dir) = stencil_trace::log_dir().map(std::path::Path::to_path_buf) else {
		stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Info,
			&stencil_i18n::tr!("core.command_feedback.tern_keeps_no_logs_here"),
			&stencil_i18n::tr!("core.command_feedback.there_is_no_home_folder_to_keep_them_in"),
		);
		return;
	};
	stencil_trace::flush_soon();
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
				&stencil_i18n::tr!("core.command_feedback.could_not_write_the_app_state"),
				&error.to_string(),
			);
		},
	}
}

/// A browser tab keeps its log in the browser's console: says so.
#[cfg(wasm)]
fn open_logs(app: &mut Tern) {
	stencil_kit::toast_level(
		&mut app.ui,
		stencil_kit::ToastLevel::Info,
		&stencil_i18n::tr!("core.command_feedback.the_log_is_in_the_browser_s_console"),
		&stencil_i18n::tr!("core.command_feedback.localstorage_stencil_log_sets_what_it_shows"),
	);
}

/// Open app data folder: Tern's state folder in Files (the session
/// daemon's state, hot-exit journals, the crash log; settings.json too on
/// macOS).
#[cfg(native)]
fn open_app_data(app: &mut Tern) {
	match crate::daemon::state_dir() {
		Some(dir) => super::files::open_dir(app, &super::file::FileRef::local(dir)),
		None => stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Info,
			&stencil_i18n::tr!("core.command_feedback.tern_keeps_no_app_data_here"),
			&stencil_i18n::tr!("core.command_feedback.there_is_no_home_folder_to_keep_it_in"),
		),
	}
}

/// Open syntaxes folder: Tern's syntax folder in Files, made when missing
/// (grammars dropped into it apply as they are saved).
#[cfg(native)]
fn open_syntaxes_folder(app: &mut Tern) {
	let Some(dir) = crate::syntaxes::folder() else {
		stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Info,
			&stencil_i18n::tr!("core.command_feedback.tern_keeps_no_syntaxes_here"),
			&stencil_i18n::tr!("core.command_feedback.there_is_no_home_folder_to_keep_it_in"),
		);
		return;
	};
	if let Err(error) = std::fs::create_dir_all(&dir) {
		stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Error,
			&stencil_i18n::tr!("core.command_feedback.cannot_make_the_syntaxes_folder"),
			&error.to_string(),
		);
		return;
	}
	super::files::open_dir(app, &super::file::FileRef::local(dir));
}

/// A browser tab keeps no files.
#[cfg(wasm)]
fn open_app_data(app: &mut Tern) {
	stencil_kit::toast_level(
		&mut app.ui,
		stencil_kit::ToastLevel::Info,
		&stencil_i18n::tr!("core.command_feedback.app_data_needs_the_tern_app"),
		&stencil_i18n::tr!("core.command_feedback.a_browser_tab_keeps_no_files"),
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
	if let Some(handle) = app.stage.grid_handle(id) {
		handle.with_term(&mut app.ui, app.session.term_or_mirror_mut(id), |grid, doc, term| {
			if let Some(term) = term {
				grid.select_all(doc, term);
			}
		});
	}
	true
}

/// Moves focus to the pane in direction `dir`.
///
/// The Files pane, left of the stage, is the left edge's neighbor while
/// [`settings::Settings::focus_enters_files`] is on: ← from a block along
/// that edge goes into it while it shows. → from it goes back to the block
/// along that edge focused last, either way. With nothing further that
/// way, [`settings::Settings::focus_edge`] decides: a move along the tab
/// list (←/→ under tabs along the top, ↑/↓ beside side tabs) selects the
/// previous or next tab
/// ([`Session::cross_tab`](crate::session::Session::cross_tab)), or focus
/// wraps to the opposite edge of the tab
/// ([`Session::focus_wrap`](crate::session::Session::focus_wrap)).
pub fn focus_dir(app: &mut Tern, dir: Dir) {
	if super::files::has_focus(app) {
		let moved = if dir == Dir::Right {
			app.session.focus_edge(Dir::Left)
		} else {
			app.session.settings.focus_edge == FocusEdge::Tab
				&& along_tabs(app, dir)
				&& app.session.cross_tab(dir)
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
	} else if dir == Dir::Left && app.session.settings.focus_enters_files && super::files::shows(app)
	{
		super::files::enter(app);
	} else {
		let moved = match app.session.settings.focus_edge {
			FocusEdge::Stop => false,
			FocusEdge::Tab => along_tabs(app, dir) && app.session.cross_tab(dir),
			FocusEdge::Wrap => {
				let along = caret_along(app, dir);
				app.session.focus_wrap(dir, along)
			},
		};
		if moved {
			app.render();
		}
	}
}

/// Where the focused pane's caret sits across a move in `dir`, from 0 (top,
/// or left for ↑/↓) to 1; the middle when the pane shows no caret.
fn caret_along(app: &mut Tern, dir: Dir) -> f32 {
	let Some(id) = app.session.focus_id() else {
		return 0.5;
	};
	let Tern { ui, session, stage, .. } = app;
	let Some(root) = stage.pane_root(id) else {
		return 0.5;
	};
	let frame = ui.rect(root).raw();
	let caret = session
		.pane(id)
		.and_then(|p| p.term.as_ref())
		.and_then(|term| stage.caret(ui, id, term));
	let Some(caret) = caret else {
		return 0.5;
	};
	let (at, lo, len) = match dir.axis() {
		Axis::Row => (caret.y + caret.h / 2.0, frame.y, frame.h),
		Axis::Column => (caret.x + caret.w / 2.0, frame.x, frame.w),
	};
	if len > 0.0 {
		((at - lo) / len).clamp(0.0, 1.0)
	} else {
		0.5
	}
}

/// Whether `dir` runs along the tab list.
fn along_tabs(app: &Tern, dir: Dir) -> bool {
	let along = if vtabs::vertical(app) {
		Axis::Column
	} else {
		Axis::Row
	};
	dir.axis() == along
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

#[cfg(test)]
mod tests;
