//! Tern on the generic runtime ([`stencil_window::App`]): the window, the
//! headless boot, the world commands scenario scripts (and `tern shot`)
//! drive, and the `state` JSON.
//!
//! World commands:
//! - `ready`: wait until every visible pane shows its shell prompt.
//! - `git-read`: wait until the focused pane's directory has been read for its
//!   git part ([`crate::gitinfo`]; a checkout or not).
//! - `link-read`: wait until the path under the pointer (link modifier held)
//!   has been checked for existence ([`super::termlinks`]).
//! - `run "<command>"`: type a command line and Enter into the focused pane,
//!   then let it print for a moment (real time). `{fixtures}` in it is the
//!   committed file fixtures' absolute directory
//!   (`crates/tern/goldens/fixtures/files`), so scenarios can `cd` there
//!   wherever the shells start. Fixture and named-scenario roots honor
//!   `STENCIL_FIXTURE_ROOT`, which names the app crate directory (for Tern,
//!   `crates/tern`, containing `goldens`; plugins are in the sibling
//!   `../plugins/fixtures`). Developer builds default to the checkout. Shipping
//!   builds require this override only for built-in fixtures; explicit file
//!   paths and ordinary commands work without it.
//! - `expect "<text>"`: wait (real time) until the focused pane's grid shows
//!   `text` on one row: a shell's echo of typed or dropped input, a command's
//!   output. Fails at the harness timeout.
//! - `completing`: wait (real time) until the completion popover is open: the
//!   focused pane's shell answered Tab ([`super::complete`]). Fails at the
//!   harness timeout.
//! - `split right|down`, `close`, `zoom`, `equalize`, `focus
//!   left|right|up|down|next|prev`, `resize left|right|up|down`.
//! - `tab new|next|prev|close|<n>`, `rename "<name>"`.
//! - `palette ["<query>"]`, `find "<query>"`, `context pane|tab` (the pane or
//!   tab popover menu), `font <px>`, `font-family [bold|italic|bold-italic]
//!   "<families>"`, `font-weight <n>`, `adjust-cell-height <px>|<n>%`, `ui-font
//!   "<families>"`, `code-font "<families>"`.
//! - `layout rail|float|tiles|studio`.
//! - `decorations system|lights|buttons`: the system's window controls, or the
//!   ones Tern draws in their place: macOS's traffic lights or Linux's and
//!   Windows' title bar buttons (see [`super::csd`]).
//! - `glass <opacity>`: the window glass at Opacity `<opacity>` %, as a window
//!   draws it: the page stays translucent offscreen too (headless frames are
//!   otherwise opaque, with no desktop behind them), so shots keep the alpha a
//!   desktop would show through and can be composited over one.
//! - `alert bell ["<detail>"]|done <status> "<command>" [<seconds>]|exited
//!   <status>|waiting "<message>"`: a needs-attention entry on the focused
//!   pane; `inbox [go|clear|close]`: open the inbox, go to its selected entry,
//!   clear it, close it.
//! - `theme [dark|light] "<name>"`, `themes ["<name>"]`, `scroll <lines>`,
//!   `copy`: see [`super::qol`].
//! - `melt [progress]`: close the current session (the melt plays over its last
//!   frame) and let `progress` (0–1, default 1) of the melt play;
//!   `freeze-anims` after it holds the frame mid-melt.
//! - `tabs …`, `filter …`, `status-bar …`, `pane-headers …`, `style …`,
//!   `interface-style`, `picker …`, `goto …`, `insert-path …`, `running …`,
//!   `drag-pane …`, `move-pane …`, `tidy`, `previous-tab`, `cross-session-click
//!   …`: see [`super::navworld`].
//! - `session new|switch|rename|close|lock …`, `sessions ["<query>"]`, `block
//!   shell|agent`, `agent-command "<command>"`, `confirm-close …`: see
//!   [`super::sessworld`].
//! - `surface-play "<file.jsonl>" [from <frame>] [until <frame>]`: replay a
//!   recording of a program's surface protocol output into the focused pane,
//!   which it restarts as a stand-in `omp` first (see [`super::surface`]).
//! - `feed "<file>"`: print a file's text into the focused pane as if its
//!   program wrote it (lines end in CR LF, `\e` is ESC, `\a` BEL), through the
//!   same stand-in: prompts, bars and output drawn from fixed bytes.
//! - `remote loopback|state|identity|service|add|stage|peers|ssh-hosts|setup|
//!   setup-step|setup-fail|setup-offer|popover|hosts|switch|disconnect|rtt|
//!   hold|release|peer-join|peer-leave …`: remote hosts, played by an
//!   in-process daemon; see [`super::remoteworld`].
//! - `plugins fixtures`: this process's plugins become
//!   `crates/plugins/fixtures`, loaded into the window now, host halves
//!   included (no daemon: one's plugins are its own), under the `plugins` and
//!   `plugins_disabled` that `settings.json` saves (a headless session's
//!   settings are otherwise the defaults); `plugins run <action>` runs an
//!   action by name as a key would (`new_tab`, `plugin.hello.say_hi`); `plugins
//!   expect "<text>"` waits (real time) until a surface of the focused pane (a
//!   plugin block, a lens block's native view) shows `text`.
//! - `prefs [<page>]`, `prefs search "<query>"`, `prefs preview "<theme>"`,
//!   `prefs known-hosts "<file>"`, `prefs close`: the preferences page (see
//!   [`super::prefs::Script`]).
//! - `browser open ["<address or search>"]`, `browser address`: browser blocks
//!   (see [`super::browser::Script`]); what their pages report is the
//!   scenario's `webview` (`webview ".tn-pane.on .kit-web-page" title "…"`).
//! - `file open|mode|goto|select|zoom|find|save|disk|delete-on-disk|
//!   fixture|scratch|offset|menu|choose|change|peek|autosave|wait …`: file
//!   blocks (see [`super::fileworld`]); `state.file_blocks[]` describes them.
//! - `procs open|sort <column>|tree on|off|filter "<text>"|select
//!   "<name>"|menu|quit [force]`: task-manager blocks (see
//!   [`super::procs::Script`]); `state.task_manager_blocks` describes them.
//! - `screen open|display ID|main|fit|actual|control on|off|click X Y|key
//!   NAME|type "<text>"|wait`: screen blocks (see
//!   [`super::screen::world::Script`]); headless runs share the synthetic test
//!   pattern, never the real screen; `state.screen_blocks` describes them.
//! - `git open|select|search|loading|diff|find|pick|context|set|whitespace|ai|
//!   tab|refs|dialog|menu|peek|wait …`: git blocks and the Files pane's Changes
//!   and Refs tabs over a fixture repository or a directory (see
//!   [`super::gitworld`]; desktop); `state.git_blocks.blocks[]` describes them.
//! - `sqlite fixture NAME [ro]|open PATH [ro]|new PATH|memory|area NAME|sheet
//!   NAME|off|log on|off|write|revert|undo|exec "<sql>"|close` and `sqlite
//!   <area> …`: SQLite blocks (see [`super::sqlite::world::Script`]);
//!   `state.sqlite_blocks.blocks[]` describes them.
//! - `notebook fixture NAME|new|open PATH|select N|edit|command|type TEXT|run
//!   [all|N]|insert above|below [KIND]|kind KIND|delete|undo|redo| move
//!   up|down|merge|split|collapse input|output|clear [all]|interrupt|
//!   restart|save|wait|sheet NAME|none|find|find-next|find-previous|replace|
//!   find-close|find-option|complete|accept|inspect|help …`: notebook blocks
//!   with the real kernel (see [`super::notebook::world::Script`]; desktop);
//!   `state.notebook_blocks` describes them.
//! - `board fixture NAME|new|open PATH|view board|list|hide-done on|off|select
//!   "<text>"|lane N|key CHORD|type "<text>"|commit|filter "<text>"|fold N|
//!   menu [lane]|drag LANE SLOT [hold] "<card>"|write "<markdown>"|wait`: board
//!   blocks (see [`super::board::world::Script`]); `state.board_blocks`
//!   describes them.
//! - `canvas new|second|tool T|draw X,Y X,Y …|rect X Y W H|text X Y "<text>"|
//!   key K|select-all|look clean|mono|sketch|wait`: canvas blocks (see
//!   [`super::canvas::world::Script`]); `state.canvas_blocks` describes them.
//! - `profile fixture NAME|open PATH|record|stop|zoom "<function>"|root|
//!   select|hover|pick "<function>"|none|find "<text>"|invert on|off|idle
//!   on|off|thread "<name>"|all|sort self|total`: profile blocks (see
//!   [`super::profiler::Script`]): a committed report from
//!   goldens/fixtures/profile, or a recording of the focused task-manager
//!   block's selected process; `state.profile_blocks` describes them.
//! - `peek [strip|mission|close]`: tab peek (default) or Mission Control at
//!   rest, or back to the terminal (the gesture is the harness's `swipe up|down
//!   [X Y] [to P] [hold]`).
//! - `account signed-out|waiting|waitlisted ["<username>"]|failed
//!   "<message>"|signed-in ["<username>"] [picture "<file>"]`: the closed-beta
//!   gate in that state, as if the window were gated (headless runs never are;
//!   see [`super::gate::Script`]).
//! - `carly open|close|new|paste|ask|queue|stream|reply|step|command|fail|tool|
//!   lua|voice|heard|said|task|last|ok|context …`: Carly, the assistant, in a
//!   state without omp, or one of her Tern tools run for real (see
//!   [`super::carly::world::Script`]; desktop); `state.carly` describes her.
//! - `update idle|checking|downloading <percent>|ready|installed|failed
//!   "<message>"|unsupported "<message>"`: the auto update in that status, as
//!   if the updater reported it (a fixed release, 0.2.0 (abcdef0); ready
//!   announces it; see [`super::update::Script`]).

use std::{
	fmt,
	io::IsTerminal as _,
	path::{Path, PathBuf},
	time::{Duration, Instant},
};

use serde_json::{Value, json};
use stencil_termview::GridMenu;
use stencil_window::{
	CommandError, Mode, Settle,
	scenario::{self, Args},
};

use super::{Tern, csd::Controls, find, menus, palette, stage};
use crate::{
	layout::{Axis, Dir},
	profile::FontStyle,
	session::{Alert, Session, TabColor, display_path},
	settings::{CellAdjust, Layout, Settings, ThemePref},
};

/// Settle time after a command (ms): animations, then the theme.
const SETTLED_MS: f64 = 450.0;
/// How long `run` lets a command print (real time).
const RUN_OUTPUT: Duration = Duration::from_millis(1200);

/// A world command (see the module docs).
#[derive(Clone, Debug, PartialEq)]
pub enum World {
	/// `ready`.
	Ready,
	/// `git-read`.
	GitRead,
	/// `link-read`.
	LinkRead,
	/// `run "<command>"`.
	Run(String),
	/// `expect "<text>"`.
	Expect(String),
	/// `completing`.
	Completing,
	/// `split right|down`.
	Split(Axis),
	/// `close`.
	Close,
	/// `zoom`.
	Zoom,
	/// `equalize`.
	Equalize,
	/// `focus <dir>` (`next`/`prev`: reading order).
	Focus(Step),
	/// `resize <dir>`.
	Resize(Dir),
	/// `tab new|next|prev|close|<n>`.
	Tab(TabOp),
	/// `rename "<name>"`.
	Rename(String),
	/// `palette ["<query>"]`.
	Palette(String),
	/// `find "<query>"`.
	Find(String),
	/// `context pane|tab`.
	Context(bool),
	/// `font <px>`.
	Font(u16),
	/// `font-family [bold|italic|bold-italic] "<families>"`: the Font
	/// setting (empty: the built-in faces), or the style's font setting
	/// (empty: Font's families in that style).
	FontFamily(FontStyle, String),
	/// `font-weight <n>`: the Font weight setting.
	FontWeight(u16),
	/// `adjust-cell-height <px>|<n>%`: the Line height setting.
	CellHeight(CellAdjust),
	/// `ui-font "<families>"`: the UI font setting (empty: the built-in face).
	UiFont(String),
	/// `code-font "<families>"`: the Code font setting (empty: the built-in
	/// face).
	CodeFont(String),
	/// `decorations system|lights|buttons`: who draws the window controls
	/// ([`super::csd`]).
	Decorations(Controls),
	/// `glass <opacity>`: the window glass at that opacity (%), translucent
	/// offscreen too.
	Glass(u8),
	/// `layout <name>`.
	Layout(Layout),
	/// `alert …`.
	Alert(super::inbox::Seed),
	/// `inbox [go|clear|close]`.
	Inbox(super::inbox::Op),
	/// `peek [strip|mission|close]`: tab peek or Mission Control at rest.
	Peek(super::peek::Level),
	/// `melt [progress]`.
	Melt(super::melt::Progress),
	/// `theme …`, `themes …`, `scroll …`, `copy`.
	Qol(super::qol::Qol),
	/// Tabs and navigation: `tabs …`, `goto …`, `drag-pane …` and more.
	Nav(super::navworld::Nav),
	/// Sessions and blocks: `session …`, `sessions …`, `block …`,
	/// `agent-command …`.
	Sess(super::sessworld::Sess),
	/// Remote hosts: `remote …`.
	Remote(super::remoteworld::Remote),
	/// The preferences page: `prefs …`.
	Prefs(super::prefs::Script),
	/// `surface-play "<file.jsonl>" [from <frame>] [until <frame>]`.
	SurfacePlay(super::surface::Play),
	/// `feed "<file>"`.
	Feed(PathBuf),
	/// Browser blocks: `browser …`.
	Browser(super::browser::Script),
	/// Pictures in picture: `pip …`.
	Pip(super::pip::Script),
	/// The Files pane: `files …`.
	Files(super::filesworld::Files),
	/// File blocks: `file …`.
	File(super::fileworld::File),
	/// Task-manager blocks: `procs …`.
	Procs(super::procs::Script),
	/// Screen blocks: `screen …`.
	Screen(super::screen::world::Script),
	/// Git blocks: `git …`.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	Git(super::gitworld::Git),
	/// SQLite blocks: `sqlite …`.
	Sqlite(super::sqlite::world::Script),
	/// Notebook blocks: `notebook …`.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	Notebook(super::notebook::world::Script),
	/// Board blocks: `board …`.
	Board(super::board::world::Script),
	/// Canvas blocks: `canvas …`.
	Canvas(super::canvas::world::Script),
	/// Profile blocks: `profile …`.
	Profile(super::profiler::Script),
	/// The closed-beta gate: `account …`.
	Account(super::gate::Script),
	/// Auto update: `update …`.
	#[cfg(not(target_os = "ios"))]
	Update(super::update::Script),
	/// Kick off to cloud's pill: `kickoff …`.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	Kickoff(super::kickoff::Script),
	/// Carly: `carly …`.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	Carly(super::carly::world::Script),
	/// Plugins: `plugins fixtures`, `plugins run <action>`.
	Plugins(Plugins),
}

/// What `plugins` does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plugins {
	/// `plugins fixtures`: this process's plugins are the repository's
	/// fixtures (`crates/plugins/fixtures`), loaded now under the saved
	/// `plugins` and `plugins_disabled`; only without a daemon, whose
	/// plugins are its own.
	Fixtures,
	/// `plugins run <action>`: runs an action by name, as a key would
	/// (`new_tab`, `plugin.hello.say_hi`).
	Run(String),
	/// `plugins expect "<text>"`: waits (real time) until a surface of the
	/// focused pane (a plugin block's view, a lens block's native view)
	/// shows `text`.
	Expect(String),
}

/// Where `focus` moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
	/// Towards a side.
	Dir(Dir),
	/// Along reading order.
	Cycle(isize),
}

/// What `tab` does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabOp {
	/// Open one.
	New,
	/// Move along.
	Cycle(isize),
	/// Close the active one.
	Close,
	/// Activate this one (1-based).
	Select(usize),
}

/// Real-time state of a running world command.
#[derive(Debug, Default)]
pub struct Script {
	/// A deadline the current wait runs to.
	until:  Option<Instant>,
	/// The text `expect` waits for.
	expect: Option<String>,
}

/// `left|right|up|down`.
fn dir(word: &str) -> Option<Dir> {
	match word {
		"left" => Some(Dir::Left),
		"right" => Some(Dir::Right),
		"up" => Some(Dir::Up),
		"down" => Some(Dir::Down),
		_ => None,
	}
}

/// `left|right|up|down`, as a direction word.
const fn dir_name(d: Dir) -> &'static str {
	match d {
		Dir::Left => "left",
		Dir::Right => "right",
		Dir::Up => "up",
		Dir::Down => "down",
	}
}

impl scenario::World for World {
	type App = Tern;

	fn parse(a: &Args<'_>) -> Option<Result<Self, String>> {
		let text = || a.text();
		let word = || a.text().map(|t| t.trim().to_owned());
		// A font setting's families: empty (the built-in face) without one.
		let font_list = || match a.args {
			[] => Ok(String::new()),
			_ => a.text(),
		};
		let parsed = match a.head {
			"ready" => Ok(Self::Ready),
			"git-read" => Ok(Self::GitRead),
			"link-read" => Ok(Self::LinkRead),
			"run" => text().map(Self::Run),
			"expect" => text().map(Self::Expect),
			"completing" => Ok(Self::Completing),
			"split" => word().and_then(|w| match w.as_str() {
				"right" => Ok(Self::Split(Axis::Row)),
				"down" => Ok(Self::Split(Axis::Column)),
				_ => Err(String::from("split takes right or down")),
			}),
			"close" => Ok(Self::Close),
			"zoom" => Ok(Self::Zoom),
			"equalize" => Ok(Self::Equalize),
			"focus" => word().and_then(|w| match w.as_str() {
				"next" => Ok(Self::Focus(Step::Cycle(1))),
				"prev" => Ok(Self::Focus(Step::Cycle(-1))),
				w => dir(w)
					.map(|d| Self::Focus(Step::Dir(d)))
					.ok_or_else(|| String::from("focus takes left, right, up, down, next or prev")),
			}),
			"resize" => word().and_then(|w| {
				dir(&w)
					.map(Self::Resize)
					.ok_or_else(|| String::from("resize takes left, right, up or down"))
			}),
			"tab" => word().and_then(|w| match w.as_str() {
				"new" => Ok(Self::Tab(TabOp::New)),
				"next" => Ok(Self::Tab(TabOp::Cycle(1))),
				"prev" => Ok(Self::Tab(TabOp::Cycle(-1))),
				"close" => Ok(Self::Tab(TabOp::Close)),
				n => n
					.parse::<usize>()
					.ok()
					.filter(|&n| n > 0)
					.map(|n| Self::Tab(TabOp::Select(n)))
					.ok_or_else(|| String::from("tab takes new, next, prev, close or a number")),
			}),
			"rename" => text().map(Self::Rename),
			"palette" => Ok(Self::Palette(a.text().unwrap_or_default())),
			"find" => text().map(Self::Find),
			"context" => word().and_then(|w| match w.as_str() {
				"pane" => Ok(Self::Context(true)),
				"tab" => Ok(Self::Context(false)),
				_ => Err(String::from("context takes pane or tab")),
			}),
			"decorations" => word().and_then(|w| match w.as_str() {
				"system" => Ok(Self::Decorations(Controls::System)),
				"lights" => Ok(Self::Decorations(Controls::Lights)),
				"buttons" => Ok(Self::Decorations(Controls::Buttons)),
				_ => Err(String::from("decorations takes system, lights or buttons")),
			}),
			"glass" => word().and_then(|w| {
				w.parse()
					.ok()
					.filter(|&o| o <= 100)
					.map(Self::Glass)
					.ok_or_else(|| String::from("glass takes an opacity from 0 to 100"))
			}),
			"font" => word().and_then(|w| {
				w.parse()
					.map(Self::Font)
					.map_err(|_| String::from("font takes a size in px"))
			}),
			"font-family" => match a.args {
				[families] => Ok(Self::FontFamily(FontStyle::Regular, families.text.clone())),
				[style, families] => FontStyle::from_word(&style.text)
					.filter(|&s| s != FontStyle::Regular)
					.map(|s| Self::FontFamily(s, families.text.clone()))
					.ok_or_else(|| String::from("font-family takes bold, italic or bold-italic")),
				[] => Ok(Self::FontFamily(FontStyle::Regular, String::new())),
				_ => Err(String::from("font-family takes [bold|italic|bold-italic] \"<families>\"")),
			},
			"font-weight" => word().and_then(|w| {
				w.parse()
					.map(Self::FontWeight)
					.map_err(|_| String::from("font-weight takes a weight (100–900)"))
			}),
			"adjust-cell-height" => word().and_then(|w| {
				CellAdjust::parse(&w).map(Self::CellHeight).ok_or_else(|| {
					String::from("adjust-cell-height takes whole px (2, -1) or a percentage (20%)")
				})
			}),
			"ui-font" => font_list().map(Self::UiFont),
			"code-font" => font_list().map(Self::CodeFont),
			"layout" => word().and_then(|w| {
				Layout::ALL
					.into_iter()
					.find(|l| l.label().eq_ignore_ascii_case(&w))
					.map(Self::Layout)
					.ok_or_else(|| String::from("layout takes rail, float, tiles or studio"))
			}),
			"alert" => super::inbox::Seed::parse(&words(a)).map(Self::Alert),
			"inbox" => super::inbox::Op::parse(&words(a)).map(Self::Inbox),
			"peek" => match a
				.text()
				.map(|t| t.trim().to_owned())
				.unwrap_or_default()
				.as_str()
			{
				"" | "strip" => Ok(Self::Peek(super::peek::Level::Peek)),
				"mission" => Ok(Self::Peek(super::peek::Level::Mission)),
				"close" => Ok(Self::Peek(super::peek::Level::Closed)),
				_ => Err(String::from("peek takes strip, mission or close")),
			},
			"melt" if a.args.is_empty() => Ok(Self::Melt(super::melt::Progress::END)),
			"melt" => text().and_then(|w| super::melt::Progress::parse(w.trim()).map(Self::Melt)),
			"surface-play" => super::surface::Play::parse(&words(a), fixture).map(Self::SurfacePlay),
			"feed" => text().and_then(|path| fixture(&path)).map(Self::Feed),
			head @ ("theme" | "themes" | "scroll" | "copy") => {
				return super::qol::Qol::parse(head, &words(a)).map(|q| q.map(Self::Qol));
			},
			head @ ("tabs"
			| "filter"
			| "status-bar"
			| "pane-headers"
			| "style"
			| "interface-style"
			| "picker"
			| "goto"
			| "insert-path"
			| "running"
			| "drag-pane"
			| "move-pane"
			| "tidy"
			| "previous-tab"
			| "cross-session-click") => {
				let text: Vec<&str> = a.args.iter().map(|t| t.text.as_str()).collect();
				return super::navworld::Nav::parse(head, Some(text.join(" ")))
					.map(|n| n.map(Self::Nav));
			},
			head @ ("session" | "sessions" | "block" | "agent-command" | "new-blocks"
			| "confirm-close") => {
				let text: Vec<&str> = a.args.iter().map(|t| t.text.as_str()).collect();
				return super::sessworld::Sess::parse(head, Some(text.join(" ")))
					.map(|n| n.map(Self::Sess));
			},
			head @ "remote" => {
				let text: Vec<&str> = a.args.iter().map(|t| t.text.as_str()).collect();
				return super::remoteworld::Remote::parse(head, Some(text.join(" ")))
					.map(|n| n.map(Self::Remote));
			},
			"prefs" => super::prefs::Script::parse(&words(a), fixture).map(Self::Prefs),
			"browser" => super::browser::Script::parse(&words(a)).map(Self::Browser),
			"pip" => super::pip::Script::parse(&words(a)).map(Self::Pip),
			"files" => super::filesworld::Files::parse(&words(a)).map(Self::Files),
			"file" => super::fileworld::File::parse(&words(a), fixture).map(Self::File),
			"procs" => super::procs::Script::parse(&words(a)).map(Self::Procs),
			"screen" => super::screen::world::Script::parse(&words(a)).map(Self::Screen),
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			"git" => super::gitworld::Git::parse(&words(a), fixture).map(Self::Git),
			"sqlite" => super::sqlite::world::Script::parse(&words(a)).map(Self::Sqlite),
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			"notebook" => super::notebook::world::Script::parse(&words(a)).map(Self::Notebook),
			"board" => super::board::world::Script::parse(&words(a)).map(Self::Board),
			"canvas" => super::canvas::world::Script::parse(&words(a)).map(Self::Canvas),
			"profile" => super::profiler::Script::parse(&words(a)).map(Self::Profile),
			"account" => super::gate::Script::parse(&words(a), fixture).map(Self::Account),
			#[cfg(not(target_os = "ios"))]
			"update" => super::update::Script::parse(&words(a)).map(Self::Update),
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			"kickoff" => super::kickoff::Script::parse(&words(a)).map(Self::Kickoff),
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			"carly" => super::carly::world::Script::parse(&words(a)).map(Self::Carly),
			"plugins" => match words(a).as_slice() {
				["fixtures"] => Ok(Self::Plugins(Plugins::Fixtures)),
				["run", action] => Ok(Self::Plugins(Plugins::Run((*action).to_owned()))),
				["expect", text] => Ok(Self::Plugins(Plugins::Expect((*text).to_owned()))),
				_ => Err(String::from("plugins takes fixtures, run <action> or expect \"<text>\"")),
			},
			_ => return None,
		};
		Some(parsed)
	}

	fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		let _span = tracing::trace_span!("world_command").entered();
		let s = &mut app.session;
		match self {
			Self::Ready => return Ok(Settle::Until { done: ready, then: SETTLED_MS }),
			Self::GitRead => {
				app.render();
				return Ok(Settle::Until { done: git_read, then: SETTLED_MS });
			},
			Self::LinkRead => {
				return Ok(Settle::Until { done: link_read, then: 100.0 });
			},
			Self::Run(line) => {
				let term = s
					.focus_id()
					.and_then(|id| s.pane_mut(id))
					.and_then(|p| p.term.as_mut())
					.ok_or_else(|| CommandError::Failed(String::from("no running shell has focus")))?;
				#[allow(
					clippy::literal_string_with_formatting_args,
					reason = "`{fixtures}` is the scenario command's own placeholder"
				)]
				let line = if line.contains("{fixtures}") {
					let fixtures = stencil_window::fixture_root!()
						.map_err(|e| CommandError::Failed(e.to_string()))?
						.join(super::fileworld::FIXTURES);
					std::borrow::Cow::Owned(line.replace("{fixtures}", &fixtures.to_string_lossy()))
				} else {
					std::borrow::Cow::Borrowed(line.as_str())
				};
				term.write(format!("{line}\r").as_bytes());
				app.script.until = Some(Instant::now() + RUN_OUTPUT);
				return Ok(Settle::Until { done: deadline, then: 100.0 });
			},
			Self::Expect(text) => {
				if s.focused().and_then(|p| p.term.as_ref()).is_none() {
					return Err(CommandError::Failed(String::from("expect: no terminal has focus")));
				}
				app.script.expect = Some(text.clone());
				return Ok(Settle::Until { done: expected, then: 100.0 });
			},
			Self::Completing => {
				return Ok(Settle::Until { done: super::complete::is_open, then: SETTLED_MS });
			},
			Self::Split(axis) => s.split(*axis),
			Self::Close => s.close_focused(),
			Self::Zoom => s.toggle_zoom(),
			Self::Equalize => {
				let floor = super::stage::floor(app);
				if let Some(id) = app.session.tab().map(|t| t.id) {
					app.session.equalize(id, floor);
				}
			},
			Self::Focus(Step::Dir(d)) => {
				s.focus_dir(*d);
			},
			Self::Focus(Step::Cycle(n)) => s.focus_cycle(*n),
			Self::Resize(d) => {
				let floor = super::stage::floor(app);
				app.session.resize(*d, floor);
			},
			Self::Tab(TabOp::New) => s.new_tab(),
			Self::Tab(TabOp::Cycle(n)) => s.cycle_tab(*n),
			Self::Tab(TabOp::Close) => {
				let active = s.active;
				s.close_tab(active);
			},
			Self::Tab(TabOp::Select(n)) => s.select_tab(n - 1),
			Self::Rename(name) => s.rename_tab(Some(name)),
			Self::Palette(query) => {
				palette::open(app);
				palette::set_query(app, query);
				return Ok(Settle::After(SETTLED_MS));
			},
			Self::Find(query) => {
				find::open(app);
				find::set_query(app, query);
				return Ok(Settle::After(SETTLED_MS));
			},
			Self::Context(pane) => {
				app.render();
				open_menu(app, *pane);
				return Ok(Settle::After(SETTLED_MS));
			},
			Self::Decorations(controls) => super::csd::force(app, *controls),
			Self::Glass(opacity) => {
				s.settings.opacity = *opacity;
				s.save_settings();
				stencil_kit::set_glass(&mut app.ui);
			},
			Self::Font(px) => s.set_font(*px),
			Self::FontFamily(style, families) => {
				style.typed_mut(&mut s.settings).clone_from(families);
				s.save_settings();
			},
			Self::FontWeight(weight) => {
				s.settings.font_weight = *weight;
				s.settings.clamp();
				s.save_settings();
			},
			Self::CellHeight(adjust) => {
				s.settings.adjust_cell_height = *adjust;
				s.save_settings();
			},
			Self::UiFont(families) => {
				s.settings.ui_font.clone_from(families);
				s.save_settings();
			},
			Self::CodeFont(families) => {
				s.settings.code_font.clone_from(families);
				s.save_settings();
			},
			Self::Layout(layout) => {
				tracing::debug!(kind = ?layout, "layout switching");
				s.set_layout(*layout);
			},
			Self::Alert(seed) => seed.apply(s).map_err(CommandError::Failed)?,
			Self::Inbox(op) => {
				app.render();
				op.run(app).map_err(CommandError::Failed)?;
				return Ok(Settle::After(SETTLED_MS));
			},
			Self::Peek(level) => {
				app.render();
				super::peek::show(app, *level);
				return Ok(Settle::Until { done: super::peek::ready, then: SETTLED_MS });
			},
			Self::Melt(progress) => return Ok(super::melt::run(app, *progress)),
			Self::Qol(command) => {
				command.run(app)?;
				return Ok(Settle::After(SETTLED_MS));
			},
			Self::Nav(command) => return command.run(app),
			Self::Sess(command) => return command.run(app),
			Self::Remote(command) => return command.run(app),
			Self::Prefs(script) => {
				app.render();
				return script.run(app);
			},
			Self::SurfacePlay(play) => {
				app.render();
				return play.run(app);
			},
			Self::Feed(path) => {
				let text = std::fs::read_to_string(path)
					.map_err(|e| CommandError::Failed(format!("{}: {e}", path.display())))?;
				app.render();
				return super::surface::feed(app, &printed(&text));
			},
			Self::Browser(script) => {
				app.render();
				return script.run(app);
			},
			Self::Pip(script) => return script.run(app),
			Self::Files(command) => return command.run(app),
			Self::File(command) => return command.run(app),
			Self::Procs(script) => {
				app.render();
				return script.run(app);
			},
			Self::Screen(script) => {
				app.render();
				return script.run(app);
			},
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Self::Git(command) => {
				app.render();
				return command.run(app);
			},
			Self::Sqlite(script) => {
				app.render();
				return script.run(app);
			},
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Self::Notebook(script) => {
				app.render();
				return script.run(app);
			},
			Self::Board(script) => {
				app.render();
				return script.run(app);
			},
			Self::Canvas(script) => {
				app.render();
				return script.run(app);
			},
			Self::Profile(script) => {
				app.render();
				return script.run(app);
			},
			Self::Account(script) => return script.run(app),
			#[cfg(not(target_os = "ios"))]
			Self::Update(script) => return script.run(app),
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Self::Kickoff(script) => return script.run(app),
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Self::Carly(script) => return script.run(app),
			Self::Plugins(Plugins::Fixtures) => {
				if app.session.attached() {
					return Err(CommandError::Failed(String::from(
						"plugins fixtures: a daemon runs this machine's panes, with its own plugins",
					)));
				}
				let fixtures = stencil_window::fixture_root!()
					.map_err(|e| CommandError::Failed(e.to_string()))?
					.join("../plugins/fixtures");
				crate::plugins::use_dir(fixtures);
				// Both halves read their switches from the session's settings,
				// which a headless session starts at the defaults.
				let saved = crate::settings::Settings::load();
				app.session.settings.plugins = saved.plugins;
				app.session.settings.plugins_disabled = saved.plugins_disabled;
				app.session.reload_plugins();
				crate::plugins::reload(app);
				return Ok(Settle::After(SETTLED_MS));
			},
			Self::Plugins(Plugins::Run(name)) => {
				let action = name
					.parse::<super::keymap::Action>()
					.map_err(|e| CommandError::Failed(e.to_string()))?;
				super::keys::run(app, action);
				return Ok(Settle::After(SETTLED_MS));
			},
			Self::Plugins(Plugins::Expect(text)) => {
				app.script.expect = Some(text.clone());
				return Ok(Settle::Until { done: surface_expected, then: SETTLED_MS });
			},
		}
		app.render();
		// New shells start in the background: wait for their prompts.
		Ok(Settle::Until { done: ready, then: SETTLED_MS })
	}
}

/// Opens the pane menu over the focused pane or the tab menu under the
/// active tab.
fn open_menu(app: &mut Tern, pane: bool) {
	if !pane {
		let anchor = super::tabbar::anchor(app);
		let r = app.ui.rect(anchor);
		menus::tab_menu(app, r.x, r.y + r.h + 6.0);
		return;
	}
	let Some(id) = app.session.focus_id() else {
		return;
	};
	let r = app.ui.rect(app.regions.panel);
	let menu = GridMenu { x: r.x + r.w * 0.5, y: r.y + r.h * 0.3, ..Default::default() };
	menus::pane_menu(app, id, menu);
}

/// Canonical DSL spelling; parses back to the same command.
impl fmt::Display for World {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Ready => write!(f, "ready"),
			Self::GitRead => write!(f, "git-read"),
			Self::LinkRead => write!(f, "link-read"),
			Self::Run(line) => write!(f, "run {line:?}"),
			Self::Expect(text) => write!(f, "expect {text:?}"),
			Self::Completing => write!(f, "completing"),
			Self::Split(Axis::Row) => write!(f, "split right"),
			Self::Split(Axis::Column) => write!(f, "split down"),
			Self::Close => write!(f, "close"),
			Self::Zoom => write!(f, "zoom"),
			Self::Equalize => write!(f, "equalize"),
			Self::Focus(Step::Dir(d)) => write!(f, "focus {}", dir_name(*d)),
			Self::Focus(Step::Cycle(n)) => write!(f, "focus {}", if *n > 0 { "next" } else { "prev" }),
			Self::Resize(d) => write!(f, "resize {}", dir_name(*d)),
			Self::Tab(TabOp::New) => write!(f, "tab new"),
			Self::Tab(TabOp::Cycle(n)) => write!(f, "tab {}", if *n > 0 { "next" } else { "prev" }),
			Self::Tab(TabOp::Close) => write!(f, "tab close"),
			Self::Tab(TabOp::Select(n)) => write!(f, "tab {n}"),
			Self::Rename(name) => write!(f, "rename {name:?}"),
			Self::Palette(q) if q.is_empty() => write!(f, "palette"),
			Self::Palette(q) => write!(f, "palette {q:?}"),
			Self::Find(q) => write!(f, "find {q:?}"),
			Self::Context(pane) => write!(f, "context {}", if *pane { "pane" } else { "tab" }),
			Self::Decorations(controls) => write!(f, "decorations {}", match controls {
				Controls::System => "system",
				Controls::Lights => "lights",
				Controls::Buttons => "buttons",
			}),
			Self::Glass(opacity) => write!(f, "glass {opacity}"),
			Self::Font(px) => write!(f, "font {px}"),
			Self::FontFamily(FontStyle::Regular, families) => write!(f, "font-family {families:?}"),
			Self::FontFamily(style, families) => {
				write!(f, "font-family {} {families:?}", style.word())
			},
			Self::FontWeight(weight) => write!(f, "font-weight {weight}"),
			Self::CellHeight(adjust) => write!(f, "adjust-cell-height {adjust}"),
			Self::UiFont(families) => write!(f, "ui-font {families:?}"),
			Self::CodeFont(families) => write!(f, "code-font {families:?}"),
			Self::Layout(layout) => write!(f, "layout {}", layout.label().to_lowercase()),
			Self::Alert(seed) => write!(f, "alert {seed}"),
			Self::Inbox(op) => write!(f, "{op}"),
			Self::Peek(level) => write!(f, "peek {}", match level {
				super::peek::Level::Closed => "close",
				super::peek::Level::Peek => "strip",
				super::peek::Level::Mission => "mission",
			}),
			Self::Melt(progress) => write!(f, "melt {progress}"),
			Self::Qol(command) => write!(f, "{command}"),
			Self::Nav(command) => write!(f, "{command}"),
			Self::Sess(command) => write!(f, "{command}"),
			Self::Remote(command) => write!(f, "{command}"),
			Self::Files(command) => write!(f, "{command}"),
			Self::File(command) => write!(f, "{command}"),
			Self::Procs(script) => write!(f, "{script}"),
			Self::Screen(script) => write!(f, "{script}"),
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Self::Git(command) => write!(f, "{command}"),
			Self::Sqlite(script) => write!(f, "{script}"),
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Self::Notebook(script) => write!(f, "{script}"),
			Self::Board(script) => write!(f, "{script}"),
			Self::Canvas(script) => write!(f, "{script}"),
			Self::Profile(script) => write!(f, "{script}"),
			Self::Prefs(script) => write!(f, "{script}"),
			Self::SurfacePlay(play) => write!(f, "{play}"),
			Self::Feed(path) => write!(f, "feed {:?}", path.display().to_string()),
			Self::Browser(script) => write!(f, "{script}"),
			Self::Pip(script) => write!(f, "{script}"),
			Self::Account(script) => write!(f, "{script}"),
			#[cfg(not(target_os = "ios"))]
			Self::Update(script) => write!(f, "{script}"),
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Self::Kickoff(script) => write!(f, "{script}"),
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Self::Carly(script) => write!(f, "{script}"),
			Self::Plugins(Plugins::Fixtures) => write!(f, "plugins fixtures"),
			Self::Plugins(Plugins::Run(name)) => write!(f, "plugins run {name}"),
			Self::Plugins(Plugins::Expect(text)) => write!(f, "plugins expect {text:?}"),
		}
	}
}

/// Whether every visible pane shows its prompt (or ended).
pub(super) fn ready(app: &Tern) -> bool {
	app.session.tab().is_none_or(|t| {
		t.visible()
			.iter()
			.filter_map(|&id| app.session.pane(id))
			.all(|p| !p.alive() || !p.body.is_program() || p.at_prompt())
	})
}

/// Whether the focused pane's directory has been read for its git part.
fn git_read(app: &Tern) -> bool {
	app.session
		.focused()
		.is_none_or(|p| app.session.git.has_read(&p.cwd))
}

/// Whether the path under the pointer has been checked for existence.
fn link_read(app: &Tern) -> bool {
	!super::termlinks::pending(app)
}

/// Whether the focused pane's grid shows the text `expect` waits for on
/// one of its rows.
fn expected(app: &Tern) -> bool {
	let Some(text) = app.script.expect.as_deref() else {
		return true;
	};
	app.session
		.focused()
		.and_then(|p| p.term.as_ref())
		.is_some_and(|t| {
			let screen = t.screen();
			(0..screen.rows()).any(|row| {
				screen
					.runs(row)
					.into_iter()
					.map(|r| r.text)
					.collect::<String>()
					.contains(text)
			})
		})
}

/// Whether a surface of the focused pane shows the `plugins expect` text.
fn surface_expected(app: &Tern) -> bool {
	let Some(text) = app.script.expect.as_deref() else {
		return true;
	};
	app.session
		.focused()
		.and_then(|p| p.term.as_ref())
		.is_some_and(|t| super::surface::shows(t, text))
}

/// Whether the `run` deadline passed.
fn deadline(app: &Tern) -> bool {
	app.script.until.is_none_or(|t| Instant::now() >= t)
}

/// A fixture path: as given when it exists from the current directory,
/// else under the crate (goldens run from the repository or the crate).
fn fixture(path: &str) -> Result<PathBuf, String> {
	let given = PathBuf::from(path.trim());
	if given.is_absolute() || given.exists() {
		Ok(given)
	} else {
		stencil_window::fixture_root!()
			.map(|root| root.join(given))
			.map_err(|e| e.to_string())
	}
}

/// What `feed` prints for fixture text `text`: its lines ending in CR LF
/// (none after the last), `\e` as ESC and `\a` as BEL.
fn printed(text: &str) -> Vec<u8> {
	text
		.strip_suffix('\n')
		.unwrap_or(text)
		.replace("\\e", "\x1b")
		.replace("\\a", "\x07")
		.replace('\n', "\r\n")
		.into_bytes()
}

/// A command's arguments as text.
fn words<'a>(a: &'a Args<'_>) -> Vec<&'a str> {
	a.args.iter().map(|t| t.text.as_str()).collect()
}

/// What `tern help` says: the window, the daemon's commands `main.rs` runs
/// before the runtime, the environment, and (`tern help dev`) the world
/// commands above.
const HELP: stencil_window::Help = stencil_window::Help {
	about:       "a multiplexing terminal",
	commands:    &[
		(
			"tern [DIR]",
			"open a window with a tab in DIR, beside the sessions the daemon keeps (also --dir DIR, \
			 which only a fresh session starts in; default: the current directory from a shell or, \
			 on Linux, a file manager, else home)",
		),
		("tern FILE[:LINE[:COL]]", "open a window in FILE's directory, FILE in a tab"),
		(
			"tern -e COMMAND [ARGS...]",
			"open a window with a tab running COMMAND in the current directory (first argument \
			 only: how desktops start a terminal for a command)",
		),
		(
			"tern open [--split right|down|--tab|--preview] [--wait] PATH[:LINE[:COL]]...",
			"show files in file blocks beside the block it runs in, starting Tern when none runs; \
			 --wait returns once they close, so EDITOR='tern open --wait' works",
		),
		(
			"tern ls|inspect|new|split|run|move|pip|dock|rename|focus|close|kill|wait|keep-open|send|\
			 capture|process|events|browser ...",
			"script sessions from the command line, every window following live, with Tern \
			 running or inside a Tern pane (`tern COMMAND --help` shows a command's arguments)",
		),
		("tern whoami [--json]", "the identity chain of the pane it runs in"),
		(
			"tern ssh [SSH ARGUMENTS...]",
			"ssh as Tern's shells run it, copying Tern's terminfo entry to a host that lacks it \
			 (else TERM=xterm-256color there), for scripts, tmux bindings and `command ssh`",
		),
		("tern --version", "this build's version and commit (also -V)"),
		(
			"tern plugin list|reload|dir|install|remove|link|unlink|types ...",
			"manage the plugins in the plugins directory (`tern plugin --help`)",
		),
		(
			"tern daemon [--socket PATH]",
			"the session daemon keeping panes' programs alive between windows (windows start it)",
		),
		(
			"tern remote serve|install|login|trust|hosts|discover ...",
			"remoting: the network service in front of session daemons, and its tools",
		),
		(
			"tern web serve [--listen ADDR:PORT] [--token FILE] [--assets DIR] [--allow-origin \
			 ORIGIN]... [--access FILE]",
			"serve the web client and the daemon to browsers",
		),
	],
	environment: &[
		("TERN_CONFIG_DIR=DIR", "where settings.json and the rest of Tern's state live"),
		("TERN_DAEMON_SOCKET=PATH", "the session daemon's socket"),
		(
			"TERN_AUTH_URL=ORIGIN",
			"sign in to the Stencil account the closed beta requires at ORIGIN (default \
			 https://auth.stencil.so)",
		),
		(
			"TERN_BUILD_URL=ORIGIN",
			"take updates from the build service at ORIGIN (default https://build.stencil.so)",
		),
	],
	world:       &[
		("ready", "wait until every visible pane shows its shell prompt"),
		("git-read", "wait until the focused pane's directory has been read for its git part"),
		("link-read", "wait until the path under the pointer has been checked for existence"),
		(
			"run \"<command>\"",
			"type a command line and Enter into the focused pane and let it print ({fixtures}: the \
			 file fixtures' directory)",
		),
		("expect \"<text>\"", "wait until the focused pane shows text on one row"),
		("completing", "wait until the completion popover is open"),
		("split right|down", "split the focused pane"),
		("close", "close the focused pane"),
		("zoom", "zoom the focused pane"),
		("equalize", "even out the split"),
		("focus left|right|up|down|next|prev", "move the focus"),
		("resize left|right|up|down", "resize the focused pane"),
		("tab new|next|prev|close|<n>", "open, switch to or close a tab"),
		("rename \"<name>\"", "rename the active tab"),
		("palette [\"<query>\"]", "open the command palette"),
		("find \"<query>\"", "find in the focused pane's scrollback"),
		("context pane|tab", "open the pane or tab popover menu"),
		("font <px>", "set the font size"),
		("font-family \"<families>\"", "set the Font setting (empty: the built-in faces)"),
		(
			"font-family bold|italic|bold-italic \"<families>\"",
			"set the Bold, Italic or Bold italic font setting (empty: Font's families)",
		),
		("font-weight <n>", "set the grid's Font weight (100–900)"),
		(
			"adjust-cell-height <px>|<n>%",
			"set Line height: whole px or a percentage added to each grid row",
		),
		("ui-font \"<families>\"", "set the UI font (empty: the built-in face)"),
		("code-font \"<families>\"", "set the Code font (empty: the built-in face)"),
		(
			"decorations system|lights|buttons",
			"the system's window controls, or Tern's traffic lights or title bar buttons",
		),
		("layout rail|float|tiles|studio", "switch the window layout"),
		(
			"alert bell|done|exited|waiting|agent-done ...",
			"a needs-attention entry on the focused pane (`alert` alone: its arguments)",
		),
		("inbox [go|clear|close]", "open the inbox, go to its selected entry, clear it or close it"),
		("peek [strip|mission|close]", "tab peek, Mission Control at rest, or back to the terminal"),
		("melt [<progress>]", "close the current session, playing progress (0–1) of the melt"),
		("theme [dark|light] \"<name>\"", "keep the named omp theme for its appearance (or the one given)"),
		("themes [\"<name>\"]", "open the theme picker, arrowed to the theme"),
		("scroll <lines>", "scroll the focused pane back (negative: towards the live end)"),
		("copy", "copy the focused pane's selection"),
		("tabs [horizontal|vertical|toggle]", "the tab orientation (bare: toggle)"),
		("tabs autohide on|off", "hide the vertical tab column at the window's edge"),
		("filter \"<query>\"", "type into the vertical tab list's filter"),
		("status-bar [on|off]", "show the status line (default: toggle)"),
		("pane-headers never|split|always", "when panes wear their headers"),
		("style <layout>|glass|clear|solid|islands|compact", "keep that interface style option"),
		("interface-style", "open Change interface style"),
		("picker up|down [n]|enter|split|esc", "arrow, choose (⌘↵: split) or cancel the open picker"),
		("goto [\"<path/query>\"]", "open Go to directory"),
		("insert-path [\"<path/query>\"]", "open Insert path"),
		("running \"<command line>\"", "the focused pane reports that command as running"),
		(
			"drag-pane <n> [<m> left|right|up|down|center|tl|tr|bl|br]",
			"pick up pane n and hover it over pane m's drop zone",
		),
		(
			"move-pane left|right|up|down|tab <n> [\"<session>\"]|new-tab|session \"<session>\"",
			"move the focused pane",
		),
		("tidy", "Tidy tab title"),
		("previous-tab", "Show previous tab"),
		("cross-session-click switch|stay", "what a press on another session's tab does"),
		("session new [\"<name>\"]", "create a session and switch to it"),
		(
			"session switch|rename \"<name>\"",
			"switch to a session, or rename the current one",
		),
		("session close|lock", "close the current session, or lock or unlock it"),
		("confirm-close never|running|always", "the Confirm before closing setting"),
		("sessions [\"<query>\"]", "open the session switcher"),
		("block shell|agent", "a shell or agent block beside the focused pane"),
		("agent-command \"<command>\"", "what agent blocks run"),
		("new-blocks shell|agent", "what new tabs and splits open"),
		(
			"glass <opacity>",
			"the window glass at that opacity, translucent in shots for a desktop to show through",
		),
		(
			"surface-play \"<file.jsonl>\" [from <frame>] [until <frame>]",
			"replay a surface protocol recording into the focused pane",
		),
		(
			"feed \"<file>\"",
			"print a file's text into the focused pane as if its program wrote it (\\e: ESC, \\a: BEL)",
		),
		(
			"remote loopback|state|identity|service|add|stage|peers|ssh-hosts|setup|setup-step|\
			 setup-fail|setup-offer|popover|hosts|switch|disconnect|rtt|hold|release|peer-join|\
			 peer-leave ...",
			"remote hosts, played by an in-process daemon",
		),
		(
			"prefs [<page>|search \"<query>\"|preview \"<theme>\"|known-hosts \"<file>\"|close]",
			"the preferences page",
		),
		(
			"browser open [\"<address>\"]|address",
			"browser blocks (their pages' reports are the scenario's `webview`)",
		),
		(
			"pip float|new|corner|fling|drag|release|focus|dock|stash|unstash|stash-all|expand|\
			 resize|fan|see|menu ...",
			"pictures in picture (`pip` alone: their arguments)",
		),
		(
			"files show|hide|toggle|focus|fixture|root|follow|expand|collapse|select|cursor|filter|\
			 touch|rm|storm|hold|release|poll|watch|width|reveal|model <n>|wait ...",
			"the Files pane",
		),
		(
			"file open|mode|goto|offset|select|zoom|find|save|disk|delete-on-disk|fixture|scratch|\
			 menu|choose|change|peek|autosave|wait ...",
			"file blocks",
		),
		(
			"procs open|sort|tree|filter|select|menu|quit ...",
			"task-manager blocks: sort, tree, filter, select and quit processes",
		),
		(
			"screen open|display|fit|actual|control|click|key|type|wait ...",
			"screen blocks: open one, pick its display and modes, send its host input (headless \
			 runs share the synthetic test pattern, never the real screen)",
		),
		(
			"git open|select|search|loading|diff|find|pick|context|set|whitespace|ai|tab|refs|\
			 dialog|menu|peek|wait ...",
			"git blocks and the Files pane's Changes and Refs tabs (desktop)",
		),
		(
			"sqlite fixture|open|new|memory|area|sheet|log|write|revert|undo|exec|close ..., sqlite \
			 structure|browse|execute|pragmas|cell|plot|dialogs|tools ...",
			"SQLite blocks: open databases (fixtures from goldens/fixtures/sqlite), drive their \
			 areas",
		),
		(
			"notebook fixture|new|open|select|edit|command|type|run|insert|kind|delete|undo|redo|\
			 move|merge|split|collapse|clear|interrupt|restart|save|wait|sheet|find|find-next|\
			 find-previous|replace|find-close|find-option|complete|accept|inspect|help ...",
			"notebook blocks: open notebooks (fixtures from goldens/fixtures/notebook), edit and \
			 run cells with the real kernel (desktop)",
		),
		(
			"board fixture|new|open|view|hide-done|select|lane|key|type|commit|filter|fold|menu|\
			 drag|write|wait ...",
			"board blocks: open task files (fixtures from goldens/fixtures/board), select, edit, \
			 move and drag cards",
		),
		(
			"canvas new|second|tool|draw|rect|text|key|select-all|look|wait ...",
			"canvas blocks: open a canvas, draw ink and shapes, write text, run canvas chords",
		),
		(
			"profile fixture|open|record|stop|zoom|select|hover|pick|find|invert|idle|thread|sort \
			 ...",
			"profile blocks: open a profile (fixtures from goldens/fixtures/profile) or record the \
			 selected process, zoom, select and search the flame graph",
		),
		(
			"account signed-out|waiting|waitlisted|failed|signed-in ...",
			"the closed-beta gate in that state",
		),
		(
			"update idle|checking|downloading <percent>|ready|installed|failed|unsupported ...",
			"the auto update in that status",
		),
		(
			"kickoff packing|starting|installing|connecting|uploading <sent> <total>|setting-up \
			 \"<line>\"|off",
			"the Kick off to cloud pill at that step (a stand-in job), or gone",
		),
		(
			"carly open|close|new|paste|ask|queue|stream|reply|step|command|fail|tool|lua|voice|\
			 heard|said|task|last|ok|context ...",
			"Carly, the assistant: her states without omp, or one of her Tern tools run for real",
		),
		(
			"plugins fixtures|run <action>|expect \"<text>\"",
			"plugins: load crates/plugins/fixtures (no daemon), run an action by name, or wait for a \
			 surface to show text",
		),
	],
};

/// Opens Tern with one tab in `--dir DIR` or the first positional.
///
/// The directory defaults to the current one. Headless: default settings
/// (never saved), the system appearance (driven by the `appearance`
/// command); `crates/tern/goldens` holds one scenario per screen. Other
/// flags (launch services' `-psn_…`) are ignored.
#[stencil_window::app(
	name = "tern",
	display_name = "Tern",
	icon = "assets/icon/tern",
	world = World,
	window = super::window::options,
	help = HELP,
	argv = exec_argv,
	value_flags = ["--dir"],
	default_shots = ["single", "split", "palette", "find", "tabs"],
	appearances = [false, true],
	goldens = "goldens",
	state = Tern::state,
	associations = super::file::associations,
	agents = [crate::daemon::AGENT],
	// Every program in a pane asks macOS as Tern (its responsible process), so
	// each protected resource needs a reason here or the request fails without
	// a prompt.
	usage = [
		(
			"NSMicrophoneUsageDescription",
			"A program running in Tern would like to use your microphone."
		),
		("NSCameraUsageDescription", "A program running in Tern would like to use the camera."),
		(
			"NSAudioCaptureUsageDescription",
			"A program running in Tern would like to access your system's audio."
		),
		(
			"NSSpeechRecognitionUsageDescription",
			"A program running in Tern would like to use speech recognition."
		),
		(
			"NSAppleEventsUsageDescription",
			"A program running in Tern would like to use AppleScript."
		),
		(
			"NSLocalNetworkUsageDescription",
			"A program running in Tern would like to access the local network."
		),
		(
			"NSBluetoothAlwaysUsageDescription",
			"A program running in Tern would like to use Bluetooth."
		),
		(
			"NSLocationUsageDescription",
			"A program running in Tern would like to access your location information."
		),
		(
			"NSContactsUsageDescription",
			"A program running in Tern would like to access your Contacts."
		),
		(
			"NSCalendarsUsageDescription",
			"A program running in Tern would like to access your Calendar."
		),
		(
			"NSRemindersUsageDescription",
			"A program running in Tern would like to access your reminders."
		),
		(
			"NSPhotoLibraryUsageDescription",
			"A program running in Tern would like to access your Photo Library."
		),
		("NSMotionUsageDescription", "A program running in Tern would like to access motion data."),
		(
			"NSSystemAdministrationUsageDescription",
			"A program running in Tern requires elevated privileges."
		)
	]
)]
pub fn boot(args: &[String], mode: Mode) -> Result<Tern, String> {
	let headless = mode == Mode::Headless;
	// `--dir DIR`, which a path argument overrides.
	let mut dir = None;
	// `tern DIR`, or `tern FILE`'s directory.
	let mut target = None;
	// `tern FILE[:LINE[:COL]]`: its directory, then the file in a tab.
	let mut file: Option<(PathBuf, Option<u32>, Option<u32>)> = None;
	// `tern -e COMMAND…` ([`exec_argv`]): the launch's tab runs it.
	let mut command = None;
	let mut it = args.iter();
	while let Some(arg) = it.next() {
		match arg.as_str() {
			"--dir" => dir = Some(PathBuf::from(it.next().ok_or("--dir needs a value")?)),
			flag if let Some(line) = flag.strip_prefix(EXEC_FLAG) => {
				command = Some(line.to_owned());
			},
			flag if flag.starts_with('-') => {},
			path => {
				if target.is_none() {
					let (bare, line, col) = stencil_editor::file::split_position(path);
					let candidate = PathBuf::from(bare);
					if std::fs::metadata(&candidate).is_ok_and(|m| m.is_file()) {
						let parent = candidate
							.parent()
							.filter(|p| !p.as_os_str().is_empty())
							.map_or_else(|| PathBuf::from("."), std::path::Path::to_path_buf);
						target = Some(parent);
						file = Some((candidate, line, col));
					} else {
						target = Some(PathBuf::from(path));
					}
				}
			},
		}
	}
	// A directory argument asks for a tab there, unlike `--dir` (where a
	// shell's `tern open` or Windows' console launcher starts a fresh
	// session) and `tern FILE`, whose file opens in a tab of its own.
	let (dir, asked) = match (target, dir) {
		(Some(target), _) => (target, file.is_none()),
		(None, Some(dir)) => (dir, false),
		(None, None) => launch_dir(headless),
	};
	let dir = dunce::canonicalize(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
	// Where this Tern is installed, before an update could rename it.
	#[cfg(not(target_os = "ios"))]
	if !headless {
		crate::update::locate();
	}
	let settings = if headless {
		// Shots follow the `appearance` command; goldens are written against
		// the default layout (tiles) and pick others with `layout`.
		Settings { theme: ThemePref::System, ..Settings::default() }
	} else {
		Settings::load()
	};
	// A bundle on a disk image, translocated or in Downloads offers to move
	// to Applications first ([`super::relocate`]).
	#[cfg(target_os = "macos")]
	let relocation = (!headless && settings.ask_to_move)
		.then(crate::firstrun::Relocation::current)
		.flatten();
	// Screen blocks in shots and `serve` share the synthetic test pattern,
	// in this process or through an in-process daemon: never the screen
	// these runs happen on.
	#[cfg(not(target_os = "ios"))]
	if headless {
		stencil_screen::source::force_synthetic();
	}
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	let integrate = !headless && settings.desktop_integration;
	let mut session = Session::new(settings, dir.clone(), headless);
	// A restart's replacement shows the windows that quit, as they were.
	#[cfg(not(target_os = "ios"))]
	if !headless && let Some(windows) = crate::update::restored_windows() {
		session.restore_windows(windows);
	}
	// Before the daemon's kept sessions replace the fresh tab.
	if asked || command.is_some() {
		session.launch_in(dir, command);
	}
	// Windows keep their programs in the session daemon; headless runs
	// never touch it. iOS runs none: its panes are remote hosts'. While
	// the move is offered it waits for the answer (no daemon from the
	// copy that is leaving).
	#[cfg(target_os = "macos")]
	if relocation.is_some() {
		session.defer_daemon();
	} else if !headless {
		session.attach_daemon();
	}
	#[cfg(not(any(target_os = "ios", target_os = "macos")))]
	if !headless {
		session.attach_daemon();
	}
	// A packaged macOS Tern links itself onto the shell's PATH; a packaged
	// Linux Tern runs wherever its tarball was extracted; a packaged
	// Windows Tern's updates skip the installer's registration. The
	// `desktop_integration` setting turns all of it off.
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	if integrate {
		crate::firstrun::integrate();
	}
	#[cfg(target_os = "ios")]
	if !headless {
		session.remote_only();
	}
	let mut app = Tern::new(session);
	// Offscreen frames have no desktop behind them to show through (nor do
	// iOS windows).
	if !headless && !cfg!(target_os = "ios") {
		stencil_kit::set_glass(&mut app.ui);
	}
	#[cfg(target_os = "ios")]
	if !headless {
		ios_launch(&mut app);
	}
	#[cfg(target_os = "macos")]
	if let Some(relocation) = relocation {
		super::relocate::ask(&mut app, relocation);
	}
	if let Some((path, line, col)) = file {
		let path = dunce::canonicalize(&path).map_err(|e| format!("{}: {e}", path.display()))?;
		let file = super::file::FileRef::local(path);
		super::file::open(&mut app, super::file::Open {
			file,
			line,
			col,
			how: super::file::Where::Tab,
		});
	}
	// After an update, the release notes since the version launched before
	// open as a note once the window settles (`Doc::tick`). Development
	// builds carry the crate's version, not a release's: they never record.
	if !headless && crate::commit().is_some() {
		app.whats_new = crate::changelog::launched(crate::VERSION).and_then(|seen| {
			crate::changelog::since(crate::changelog::CHANGELOG, &seen, crate::VERSION)
		});
	}
	// The closed beta: a desktop window needs a Stencil account with Tern
	// access (shots, goldens and `serve` render ungated).
	#[cfg(not(target_os = "ios"))]
	if !headless {
		super::gate::launch(&mut app);
	}
	Ok(app)
}

/// The window flag `tern -e COMMAND…` becomes ([`exec_argv`]): `--exec=`
/// and the command line.
const EXEC_FLAG: &str = "--exec=";

/// `tern -e COMMAND [ARGS…]` as one [`EXEC_FLAG`] argument, the command line
/// [`crate::browse::command_line`] makes of the words (one word is a line
/// as it is). The runtime's option parsing would otherwise mix the
/// command's own arguments into Tern's. Only a leading `-e` counts, as
/// desktops start terminals (`X-TerminalArgExec`, KDE's and XFCE's
/// terminal launchers); anywhere else it is an ordinary argument.
fn exec_argv(args: Vec<String>) -> Vec<String> {
	match args.split_first() {
		Some((flag, words)) if flag == "-e" && !words.is_empty() => {
			let line = crate::browse::command_line(words).unwrap_or_default();
			vec![format!("{EXEC_FLAG}{line}")]
		},
		_ => args,
	}
}

/// Where a window opened without a directory starts, and whether the
/// launch asked for it ([`Session::launch_in`]).
///
/// A shell's current directory (its standard input a terminal; on Windows
/// `tern.com` hands the console's down as `--dir`) and a headless run's
/// start a fresh session. On Linux a file manager's "Open Terminal Here"
/// (Dolphin, Nemo, Thunar, `xdg-terminal-exec`) starts Tern in the folder
/// without a terminal: any directory but `/` and home ([`file_manager_dir`])
/// asks for a tab there. Else home: the Dock, Finder, the Start menu and
/// desktop launchers start apps in `/`, home, `System32` or the app's own
/// folder.
fn launch_dir(headless: bool) -> (PathBuf, bool) {
	let cwd = std::env::current_dir().ok();
	let home = crate::session::home_dir();
	if headless || std::io::stdin().is_terminal() {
		return (cwd.unwrap_or(home), false);
	}
	match cwd.filter(|cwd| cfg!(target_os = "linux") && file_manager_dir(cwd, &home)) {
		Some(cwd) => (cwd, true),
		None => (home, false),
	}
}

/// Whether `cwd` (canonical, as the current directory is) is a folder a
/// file manager started Tern in rather than where a desktop launcher
/// starts apps: neither `/` nor `home` (compared canonical: home may be a
/// link, as `/home` to `/var/home` on Fedora's atomic desktops).
fn file_manager_dir(cwd: &Path, home: &Path) -> bool {
	cwd.parent().is_some() && dunce::canonicalize(home).map_or(true, |home| home != cwd)
}

/// Environment variable naming an OpenSSH private key file the iOS app takes as
/// its device key at launch.
///
/// For automation: a key a test host already trusts;
/// `SIMCTL_CHILD_TERN_DEVICE_KEY` through `simctl launch`.
pub const DEVICE_KEY_ENV: &str = "TERN_DEVICE_KEY";

/// iOS launch: takes the device key from [`DEVICE_KEY_ENV`] when set (else
/// makes or loads its own), publishes its public half beside the settings,
/// and opens Add remote host when no host was added yet.
#[cfg(target_os = "ios")]
fn ios_launch(app: &mut Tern) {
	let secrets = stencil_window::secrets();
	let key = match std::env::var_os(DEVICE_KEY_ENV) {
		Some(path) => crate::device::import(&secrets, std::path::Path::new(&path)),
		None => crate::device::key(&secrets),
	};
	match key {
		Ok(key) => {
			if let Some(dir) = crate::settings::config_dir()
				&& let Err(error) = crate::device::publish(&key, &dir)
			{
				tracing::warn!(error = %error, "cannot write device public key");
			}
		},
		Err(error) => {
			tracing::error!(error = %error, "cannot load device key");
			app.session.toasts.push(crate::session::Toast {
				level: stencil_kit::ToastLevel::Error,
				text:  String::from("No key for this device"),
				sub:   error.to_string(),
				pane:  None,
			});
		},
	}
	if crate::daemon::remote::hosts().is_empty() {
		super::hosts::open_dialog(app, "");
	}
}

impl Tern {
	/// What Tern shows: tabs, the focused pane, visible grid sizes, overlays,
	/// settings, viewport and the focused element (the control protocol's
	/// `state`, and Open logs and app state's snapshot).
	pub(super) fn state(&mut self) -> Value {
		let file_blocks = super::fileworld::state(self);
		let s = &self.session;
		let alert = |a: Option<Alert>| match a {
			None => Value::Null,
			Some(Alert::Bell) => json!("bell"),
			Some(Alert::Done(status)) => json!({ "done": status }),
			Some(Alert::Exited(status)) => json!({ "exited": status }),
			Some(Alert::Waiting) => json!("waiting"),
			Some(Alert::AgentDone) => json!("agent-done"),
		};
		let tabs: Vec<Value> = s
			.tabs
			.iter()
			.enumerate()
			.map(|(i, t)| {
				json!({
					"title": s.tab_title(t),
					"color": t.color.map(TabColor::key),
					"panes": t.root.leaves().len(),
					"active": i == s.active,
					"zoomed": t.zoomed,
					"busy": s.tab_busy(t),
					"alert": alert(s.tab_alert(t)),
				})
			})
			.collect();
		let focused = s.focused().map(|p| {
			json!({
				"id": p.id,
				"label": p.label(),
				"cwd": display_path(&p.cwd),
				"git": s.git_of(p.id).map(|g| json!({
					"branch": g.branch,
					"ahead": g.ahead,
					"behind": g.behind,
					"staged": g.staged,
					"modified": g.modified,
					"untracked": g.untracked,
					"conflicted": g.conflicted,
				})),
				"running": p.running.as_ref().map(|r| r.line.clone()),
				"busy": p.busy(),
				"last": p.last.as_ref().map(|l| json!({ "line": l.line, "status": l.status })),
				"exited": p.exited,
				"error": p.error,
				"prompt": p.at_prompt(),
				"selection": p.term.as_ref().and_then(|t| t.screen().selection_text()),
			})
		});
		let panes: Vec<Value> = stage::sizes(self)
			.into_iter()
			.map(|(id, cols, rows)| json!({ "id": id, "cols": cols, "rows": rows }))
			.collect();
		let mut state = json!({
			"tabs": tabs,
			"focused": focused,
			"panes": panes,
			"palette": palette::is_open(self).then(|| palette::query(self)),
			"palette_scope": palette::is_open(self).then(|| palette::scope(self).label()),
			"sessions": s.spaces.iter().map(|x| json!({
				"name": x.name,
				"tabs": s.space_tabs(x.id).len(),
				"current": x.id == s.space,
			})).collect::<Vec<_>>(),
			"find": find::state(self).map(|(query, hits, current, nudge)| {
				json!({ "query": query, "hits": hits, "current": current, "nudge": nudge })
			}),
			"theme_dark": s.themes.get(s.theme(true)).map(|t| t.name.clone()),
			"theme_light": s.themes.get(s.theme(false)).map(|t| t.name.clone()),
			"theme_preview": super::theme_picker::state(self),
			"menu": menus::is_open(self),
			"layout": s.settings.layout.label().to_lowercase(),
			"tab_orientation": if s.settings.tabs == crate::settings::TabOrientation::Vertical { "vertical" } else { "horizontal" },
			"tab_badges": super::tabbar::numbers(self),
			"status_bar": s.status_bar(),
			"pane_headers": s.settings.pane_headers.label(),
			"material": s.settings.material.label(),
			"opacity": s.settings.opacity,
			"blur": s.settings.blur,
			"glass_hud": super::glass::is_open(self),
			"density": s.settings.density.label(),
			"picker": super::picker::state(self),
			"pane_drag": self.pane_drag.dragging().map(|pane| json!({
				"pane": pane,
				"over": self.pane_drag.hover().map(|h| format!("{} {:?}", h.pane, h.place)),
			})),
			"decks": s.space_tabs(s.space).iter().map(|&i| super::deck::Deck::of(s, &s.tabs[i]).describe()).collect::<Vec<_>>(),
			"font": s.settings.font_size,
			"theme": format!("{:?}", self.theme).to_lowercase(),
			"viewport": self.ui.viewport,
			"csd": self.ui.has_class(self.ui.root(), "csd"),
			"focused_element": stencil_window::dump::focused_json(&self.ui),
			"inbox": super::inbox::state(self),
			"hosts": super::hosts::state(self),
			"prefs": super::prefs::state(self),
			"peek": super::peek::state(self),
			"pips": super::pip::state(self),
			"files": self.files_state(),
			"file_blocks": file_blocks,
			"pip_commits": self.pip.commits(),
			"melt": self.ui.effect_playing().map(|(effect, progress)| {
				json!({ "effect": format!("{effect:?}").to_lowercase(), "progress": progress })
			}),
		});
		let face =
			crate::profile::Face::resolve(&mut self.ui.fonts, &self.session.settings.font_family);
		// Past `json!`'s recursion limit: set on its own.
		state["quicklook"] = super::quicklook::state(self);
		state["lightbox"] = super::lightbox::state(self);
		state["term_link"] = super::termlinks::state(self);
		state["gate"] = super::gate::state(self);
		state["task_manager_blocks"] = super::procs::state(self);
		state["screen_blocks"] = super::screen::state(self);
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		{
			state["git_blocks"] = super::gitworld::state(self);
		}
		state["sqlite_blocks"] = super::sqlite::state(self);
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		{
			state["notebook_blocks"] = super::notebook::state(self);
		}
		state["board_blocks"] = super::board::state(self);
		state["canvas_blocks"] = super::canvas::state(self);
		state["profile_blocks"] = super::profiler::state(self);
		state["font_family"] = json!(self.session.settings.font_family);
		state["face"] = json!(face.used());
		let mut faces = serde_json::Map::new();
		for style in FontStyle::ALL.into_iter().skip(1) {
			let typed = style.typed(&self.session.settings);
			let grid = &self.session.settings.font_family;
			let styled = crate::profile::Face::styled(&mut self.ui.fonts, style, typed, grid);
			faces.insert(
				style.word().to_owned(),
				json!({ "font_family": typed, "face": styled.used() }),
			);
		}
		state["faces"] = Value::Object(faces);
		state["tabs_out"] = json!(super::sidebar::out(self));
		#[cfg(not(target_os = "ios"))]
		{
			state["update"] = super::update::state(self);
		}
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		{
			state["carly"] = super::carly::state(self);
		}
		state
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn strings(words: &[&str]) -> Vec<String> {
		words.iter().map(|w| (*w).to_owned()).collect()
	}

	#[test]
	fn a_leading_e_takes_the_rest_as_one_command_line() {
		assert_eq!(exec_argv(strings(&["-e", "htop", "-d", "5"])), ["--exec=htop -d 5"]);
		// One word is a command line already (XFCE's `-e "%s"`).
		assert_eq!(exec_argv(strings(&["-e", "vim 'a b'"])), ["--exec=vim 'a b'"]);
		assert_eq!(exec_argv(strings(&["-e", "less", "a b"])), ["--exec=less 'a b'"]);
		for untouched in [&["-e"][..], &["~/src", "-e", "ls"], &["shot", "-e"]] {
			assert_eq!(exec_argv(strings(untouched)), strings(untouched));
		}
	}

	#[test]
	fn font_commands_reject_extra_arguments_rather_than_reset_the_font() {
		let parsed = |line: &str| match scenario::parse_line::<World>(line) {
			Ok(Some(scenario::Command::World(world))) => Ok(world),
			other => Err(format!("{other:?}")),
		};
		let regular = |families: &str| -> Result<World, String> {
			Ok(World::FontFamily(FontStyle::Regular, families.into()))
		};
		assert_eq!(parsed("font-family"), regular(""));
		assert_eq!(parsed("font-family \"A, B\""), regular("A, B"));
		assert_eq!(parsed("font-family bold X"), Ok(World::FontFamily(FontStyle::Bold, "X".into())));
		assert_eq!(parsed("code-font"), Ok(World::CodeFont(String::new())));
		assert_eq!(parsed("ui-font Georgia"), Ok(World::UiFont("Georgia".into())));
		let extra = ["font-family bold X extra", "font-family A B C", "ui-font A B", "code-font A B"];
		for line in extra {
			assert!(parsed(line).is_err(), "{line} is a syntax error");
		}
	}

	#[cfg(unix)]
	#[test]
	fn only_a_folder_that_is_neither_root_nor_home_is_a_file_managers() {
		let tmp = tempfile::tempdir().expect("tmp");
		let home = tmp.path().join("home");
		let project = home.join("project");
		std::fs::create_dir_all(&project).expect("dirs");
		let home = dunce::canonicalize(&home).expect("home");
		let link = tmp.path().join("linked-home");
		std::os::unix::fs::symlink(&home, &link).expect("link");
		assert!(file_manager_dir(&home.join("project"), &home));
		assert!(!file_manager_dir(&home, &home));
		assert!(!file_manager_dir(&home, &link), "a home reached through a link");
		assert!(!file_manager_dir(Path::new("/"), &home));
	}
}
