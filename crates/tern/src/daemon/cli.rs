//! `tern ls`, `tern split`, `tern wait`, `tern open` …: the session daemon from
//! the command line.
//!
//! Built over [`super::script`] and [`super::open`] ([`SYNTAX`] lists them);
//! `tern plugin` over [`crate::plugins::cli`].
//! Blocks are named by id, `@focused`, title or program name, as
//! `session/block` to look in one session. Output is short and plain; `--json`
//! prints what any command found or did as JSON instead.

use std::{
	fmt::Write as _,
	io::{self, Write as _},
	path::Path,
	process::ExitCode,
	time::{Duration, Instant, SystemTime},
};

use serde::Serialize;
use stencil_term::{CaptureFormat, Mods, MouseAction, MouseButton};

use super::{
	client::{Client, Restarted},
	open::{self, Place, Target},
	script::{self, Block, Created, Inspection, Launch, Move, Script, Tree},
	wire::{self, ClientKind, Events, ProcessInfo, Until},
};
use crate::{
	layout::{Axis, Corner, Dir},
	plugins::cli as plugin,
};

/// The commands, as `tern <command>` (`crate::completion` completes each).
pub(crate) const COMMANDS: [&str; 29] = [
	"ls",
	"inspect",
	"new",
	"split",
	"run",
	"move",
	"pip",
	"dock",
	"rename",
	"focus",
	"close",
	"kill",
	"wait",
	"keep-open",
	"send",
	"capture",
	"process",
	"events",
	"open",
	"db",
	"browser",
	"plugin",
	"restart",
	"reopen",
	"quick",
	"copy",
	"download",
	"upload",
	"record",
];

/// Every command's syntax, a line each (some take two), as `tern <command>
/// --help` and a wrong call show them (`crate::completion` completes every
/// flag they name).
pub(crate) const SYNTAX: [(&str, &str); 41] = [
	("ls", "tern ls [--json]                          sessions, tabs and blocks"),
	("inspect", "tern inspect [--json]                     that, every pane and every client"),
	("new", "tern new session NAME [LAUNCH]            a session with one tab"),
	("new", "tern new tab [SESSION] [LAUNCH]           a tab (default: in the session shown)"),
	("split", "tern split BLOCK right|down [LAUNCH]      a block beside BLOCK"),
	("run", "tern run BLOCK COMMAND...                 types COMMAND and Enter"),
	("move", "tern move BLOCK below|above|left-of|right-of BLOCK"),
	("move", "tern move BLOCK tab N|new-tab"),
	("move", "tern move BLOCK window KEY [--whole-tab]"),
	("pip", "tern pip BLOCK [--over BLOCK] [--corner tl|tr|bl|br]"),
	("dock", "tern dock BLOCK [left|right|up|down]      a picture in picture back into the split"),
	("rename", "tern rename SESSION|BLOCK NAME            a session, or a block's tab"),
	("focus", "tern focus BLOCK                          its window shows it"),
	("close", "tern close BLOCK"),
	("kill", "tern kill session SESSION"),
	("wait", "tern wait BLOCK [--until exit|prompt|idle=MS] [--timeout SECONDS]"),
	("keep-open", "tern keep-open BLOCK on|off"),
	("send", "tern send BLOCK keys COMBO... | text TEXT | paste TEXT"),
	("send", "tern send BLOCK mouse press|release|move COL ROW [--button B] [--mods M]"),
	("capture", "tern capture BLOCK [--html|--ansi] [--scrollback] [--surfaces]"),
	("process", "tern process BLOCK [--json]"),
	("events", "tern events [--filter KIND,...]           JSON lines until interrupted"),
	("open", "tern open [--split right|down|--tab|--preview] [--wait] PATH[:LINE[:COL]]..."),
	(
		"db",
		"tern db PATH|--project FILE [--read-only] [--sql FILE]... [--table T] [--import-csv \
		 FILE]...",
	),
	(
		"browser",
		"tern browser JSON [--timeout SECONDS]     a browser automation op, its JSON answer",
	),
	("plugin", "tern plugin list                          plugins, how they loaded, problems"),
	("plugin", "tern plugin reload [ID]                   load every plugin again, or only ID"),
	("plugin", "tern plugin dir                           where plugins are installed"),
	("plugin", "tern plugin install SRC [--force]         from a git URL or a directory"),
	("plugin", "tern plugin remove ID"),
	("plugin", "tern plugin link DIR | unlink ID          use a plugin where it is"),
	("plugin", "tern plugin types DIR                     writes DIR/tern.d.luau for luau-lsp"),
	("plugin", "      every verb also takes [--json] [--window KEY]"),
	("restart", "tern restart [--json]                     Tern again, as installed now"),
	("reopen", "tern reopen [KEY...] [--json]             windows whose sessions Tern keeps"),
	("quick", "tern quick                                shows the quick terminal, or hides it"),
	(
		"copy",
		"tern copy [TEXT...]                       TEXT, else standard input, to the clipboard",
	),
	("download", "tern download PATH...                     into Downloads where you sit"),
	("upload", "tern upload [DIR]                         files you pick there into DIR here"),
	("record", "tern record [DIR]                         records this window's session into DIR"),
	("record", "tern record stop                          ends the recording, says where it is"),
];

/// Which window's sessions a command works on.
const WINDOW_NOTE: &str = "\
Every command works on one window's sessions: --window KEY's, else the
window of the pane it runs in (the window whose sessions hold $TERN_PANE
now, else $TERN_WINDOW_KEY's), else the first window. `tern inspect`
shows each window's key after its kind (window 2); the first window's key
is empty: --window \"\".";

/// What LAUNCH means, for commands that start a block.
const LAUNCH_NOTE: &str = "\
LAUNCH is [--cwd DIR] [--keep-open] [--end-on-success] [-- COMMAND...]; as
in a window, a block whose program succeeds closes unless kept open. With
--end-on-success its program exiting with status 0 ends its whole session,
and windows showing it go back to the session they showed before; another
status leaves the block to read.";

/// What BLOCK means, for commands that name one.
const BLOCK_NOTE: &str = "\
BLOCK is an id, @focused, a title or a program name, as SESSION/BLOCK to
look in one session. --json prints what a command found or did as JSON.";

/// Details of the commands that have more to say than their syntax.
const DETAILS: [(&str, &str); 16] = [
	(
		"record",
		"\
`tern record` has the Tern window showing this terminal record what it
takes in until `tern record stop`: everything each daemon sends it and it
sends them, for every tab, pane and host, each pane as it was when the
recording started (its whole scrollback, from a daemon that can say), your
input (pointer, clicks, scrolls, keys) and window
resizes, and the widgets' meters, usage and git facts it measures itself.
DIR defaults to recordings/<time> in Tern's state directory. The recording
holds whatever the panes showed and every key typed, passwords included:
share it only with whom you would show your screen.",
	),
	(
		"move",
		"\
`tern move BLOCK window KEY` moves the block (with its pictures in
picture) into a new tab of the window with that key (\"\" is the first),
in the session it shows, and shows it there; --whole-tab moves its whole
tab. Its programs keep running.",
	),
	(
		"download",
		"\
`tern download` copies the files and folders at PATH (relative to this
directory) to the Downloads folder of the machine whose Tern window shows
this terminal: in a block on a remote host, the machine you sit at. Taken
names get a number, nothing is overwritten. It prints where each went.",
	),
	(
		"upload",
		"\
`tern upload` asks, in the Tern window showing this terminal, for files
and folders of that window's machine and copies them into DIR on this host
(default: this directory), under free names. It prints where each went;
exit 1 when nothing was picked or a file failed.",
	),
	(
		"copy",
		"\
`tern copy` puts TEXT, else what it reads from standard input, on the
clipboard of the machine whose Tern window shows this terminal: in a
block on a remote host, or over ssh, that is the machine you sit at, not
the host. In blocks a remote connection opens on a macOS or Linux host,
pbcopy does the same.",
	),
	("capture", "--surfaces includes surface main-region text in text and HTML; ANSI stays raw."),
	(
		"quick",
		"\
`tern quick` shows the quick terminal, or hides it while it has focus, as
its shortcut (Settings › Keyboard) does; with no Tern running it starts
one. Bind it to a key where that shortcut can't reach (Linux).",
	),
	("wait", "`tern wait` exits with the program's status (124: out of time)."),
	(
		"pip",
		"\
`tern pip` floats a block of a split as a picture in picture over another
(by default the one taking its place, in its corner nearest it), or places
one again.",
	),
	("dock", "`tern dock` with no side puts it back where it floated from."),
	(
		"open",
		"\
`tern open` shows files in file blocks beside the block it runs in (else
the focused one), the caret at LINE and COL; a file already open is
focused instead, unless --split or --tab asks for a new block. --preview
puts one file in the tab's preview block and keeps the focus. With no
Tern running it starts one. --wait returns once every block it opened
closes (or the last window does): 0 when each was saved or clean, 1 when
unsaved changes were discarded; so EDITOR='tern open --wait' edits a git
commit message beside the shell.",
	),
	(
		"db",
		"\
`tern db` opens a SQLite database (or a .sqbpro project) in a database
block: read-only with --read-only; then each --sql file runs against it
in order, --table shows that table in Browse, and --import-csv opens
Import CSV with the files. --split right|down or --tab place it; a block
already showing the database the same way takes the request instead.",
	),
	(
		"browser",
		"\
`tern browser` hands an op to a Tern window's browser automation and
prints its answer: {\"ok\": …}, or {\"error\": {\"kind\", \"message\"}} and exit
1; 124 when --timeout runs out. '{\"op\":\"open\",\"owner\":BLOCK,\"url\":URL}'
opens a browser picture in picture over BLOCK and answers its block
(\"show\":false opens it parked: never on screen, live at its page size;
\"how\":\"beside\"|\"below\" docks it in a split by BLOCK and \"over\" in
BLOCK's place until it closes, focused);
{\"op\":\"blocks\"} lists every browser block of the window, the user's
too ({block,url,title,owner,shown,driven}). state, goto, nav, events,
close, eval, capture, input … take any of them; release hands one back
(its settings reset, the block stays). A driven page out of sight stays
live at its page size. snapshot reads its DOM without enabling Tern's
dialog policy:
{op:\"snapshot\",block,root?:REF_OR_CSS,depth?,nodes?:400,mode?:\"outline\",
format?:\"tree\"}; mode also accepts \"text\", format also accepts \"text\".
It returns URL/title, tree or text, omitted-node count and iframe addresses;
password values are masked, element refs stay stable until navigation.
act uses a snapshot ref: {op:\"act\",block,action,ref,text?,keys?,dx?,dy?}.
Actions: click, fill (text), press (keys: a chord or array, e.g. \"Meta+a\"),
select (text: option value), check, uncheck, hover, scroll (dy defaults 600).
It returns {done:true,url,title}; a stale ref answers not_found.
pick waits for the user to click an element of the page ({op:\"pick\",block};
Escape cancels) and answers {picked:{ref,selector,tag,role,name?,text?,value?,
box},url,title} or {cancelled:true,url,title}; act takes the picked ref.
Both snapshot and act use native page calls: headless returns failed, other
unsupported platforms return unsupported. Native calls install the platform
browser driver even for a snapshot.",
	),
	(
		"plugin",
		"\
`tern plugin` manages the plugins in the plugins directory (`tern plugin
dir`). list shows the \
		 running daemon's plugins, else the directory's.
install copies a package there: SRC is an https://, \
		 http://, git@ or
ssh:// URL or github.com/OWNER/REPO[/PATH] (cloned with git; the package
is directory \
		 PATH of the clone, and the commit installed is printed and
recorded in the copy; plain http:// \
		 warns), else a directory (a leading
~ is the home directory); --force replaces an installed copy,
never a linked one. link uses a package where it is (a <id>.path file
names it). Each change reloads the daemon's plugins; reload does so alone
and exits 1 when a plugin fails or the directory has problems. --window
KEY picks the window whose daemon list and reload ask; --json prints
what a verb found or did as JSON.",
	),
	(
		"reopen",
		"\
`tern reopen KEY` opens the window of key KEY (\"\" is the first window's)
again, in place: its sessions, tabs and programs as the session daemon
keeps them while no window shows them, as the tray's Reopen Window does.
Without KEY it reopens every window kept so; a window that shows KEY
already comes to the front. `tern inspect --window KEY` shows what a key
holds. With no Tern window open it starts Tern, which reopens every kept
window itself. --json: reopened (the keys), started.",
	),
	(
		"restart",
		"\
`tern restart` restarts Tern as it is installed now: every window quits
and opens again as Restart Tern does, its programs running on in the
session daemon, beside every window whose sessions the daemon kept with
no window open (`tern reopen`). A window that hangs, still open 10
seconds later, is closed and counted apart (--json: relaunched, failed);
start Tern to open it again. When a build was installed over the one the
daemon started from (an update, a reinstall), the daemon then becomes it
in place and every program keeps running (on Windows it keeps its build).
With no Tern running it does nothing.",
	),
];

/// `tern <name>`'s usage: its syntax, what its words mean and its details,
/// then where every command is listed. An unknown `name` gets the commands'
/// names instead of a syntax.
fn usage(name: &str) -> String {
	if name == "debug" {
		return String::from(
			"tern debug crash-pane\n\nCrashes this pane's surface view through its normal panic \
			 boundary. Panes without a screen surface mount a full-pane view first. Reload restores \
			 the view; the crashed page also offers a dino runner.\n\nDeveloper scenario: crash-pane \
			 [PANE] (focused pane by default).",
		);
	}
	let lines: Vec<&str> = SYNTAX
		.iter()
		.filter(|(n, _)| *n == name)
		.map(|(_, l)| *l)
		.collect();
	let mut text = if lines.is_empty() {
		format!("tern COMMAND, a COMMAND of {}", COMMANDS.join(", "))
	} else {
		lines.join("\n")
	};
	if lines.iter().any(|l| l.contains("LAUNCH")) {
		text.push_str("\n\n");
		text.push_str(LAUNCH_NOTE);
	}
	if lines
		.iter()
		.any(|l| l.contains("BLOCK") || l.contains("SESSION"))
	{
		text.push_str("\n\n");
		text.push_str(BLOCK_NOTE);
	}
	if let Some((_, details)) = DETAILS.iter().find(|(n, _)| *n == name) {
		text.push_str("\n\n");
		text.push_str(details);
	}
	// The plugins directory, restarts and the quick terminal are the
	// machine's, not a window's, and reopen names its windows itself;
	// transfers go to the window showing the pane.
	if !matches!(name, "plugin" | "restart" | "reopen" | "quick" | "download" | "upload") {
		text.push_str("\n\n");
		text.push_str(WINDOW_NOTE);
	}
	text.push_str("\n\n`tern help` lists every command; `tern COMMAND --help` shows one.");
	text
}

/// Flags that take a value.
const VALUED: [&str; 14] = [
	"--window",
	"--cwd",
	"--until",
	"--timeout",
	"--filter",
	"--button",
	"--mods",
	"--over",
	"--corner",
	"--split",
	"--sql",
	"--table",
	"--import-csv",
	"--project",
];
/// The flags of a block's launch.
const LAUNCH: [&str; 3] = ["--cwd", "--keep-open", "--end-on-success"];

/// Whether `tern <name>` is one of these commands.
pub fn handles(name: &str) -> bool {
	name == "debug" || COMMANDS.contains(&name)
}

/// Runs `tern <command> …` (the process's arguments).
pub fn main() -> ExitCode {
	let mut raw = std::env::args().skip(1);
	let name = raw.next().unwrap_or_default();
	let _span = tracing::debug_span!("script_command", kind = %name).entered();
	let outcome = Args::parse(raw).map_err(Fail::Usage).and_then(|args| {
		if args.has("--help") || args.words.iter().any(|w| w == "-h") {
			out(&usage(&name));
			return Ok(ExitCode::SUCCESS);
		}
		run(&name, &args)
	});
	finish(&name, outcome)
}

/// `tern <name>`'s exit code for `outcome`, saying on standard error why it
/// failed.
fn finish(name: &str, outcome: Result<ExitCode, Fail>) -> ExitCode {
	match outcome {
		Ok(code) => code,
		Err(Fail::Usage(why)) => {
			eprintln!("tern {name}: {why}\n\n{}", usage(name));
			ExitCode::from(2)
		},
		Err(Fail::Io(error)) => {
			eprintln!("tern {name}: {error}");
			ExitCode::from(if error.kind() == io::ErrorKind::TimedOut {
				124
			} else {
				1
			})
		},
	}
}

/// Why a command failed.
#[derive(Debug)]
enum Fail {
	/// It was called wrong (exit code 2, with the usage).
	Usage(String),
	/// It could not be done.
	Io(io::Error),
}

impl From<io::Error> for Fail {
	fn from(error: io::Error) -> Self {
		Self::Io(error)
	}
}

/// A command's words, flags and what follows `--`.
#[derive(Debug, Default)]
struct Args {
	/// Words, in order.
	words:   Vec<String>,
	/// `--name` or `--name value` flags.
	flags:   Vec<(String, Option<String>)>,
	/// The words after `--`.
	command: Vec<String>,
}

impl Args {
	/// Sorts `raw` into words, flags (`--name=value` or, for [`VALUED`]
	/// ones, `--name value`) and the words after `--`.
	fn parse(raw: impl IntoIterator<Item = String>) -> Result<Self, String> {
		let mut args = Self::default();
		let mut raw = raw.into_iter();
		while let Some(arg) = raw.next() {
			if arg == "--" {
				args.command.extend(raw);
				break;
			}
			if !arg.starts_with("--") {
				args.words.push(arg);
			} else if let Some((name, value)) = arg.split_once('=') {
				args.flags.push((name.to_owned(), Some(value.to_owned())));
			} else if VALUED.contains(&arg.as_str()) {
				let value = raw.next().ok_or_else(|| format!("{arg} takes a value"))?;
				args.flags.push((arg, Some(value)));
			} else {
				args.flags.push((arg, None));
			}
		}
		Ok(args)
	}

	/// Fails for flags other than `allowed`, `--json` and `--window`.
	fn allow(&self, allowed: &[&str]) -> Result<(), Fail> {
		self
			.flags
			.iter()
			.find(|(name, _)| {
				name != "--json" && name != "--window" && !allowed.contains(&name.as_str())
			})
			.map_or(Ok(()), |(name, _)| Err(Fail::Usage(format!("unknown flag {name}"))))
	}

	/// The window key to work on: `--window`, else the [`script::window`]
	/// of the pane this runs in.
	fn window(&self) -> String {
		self
			.value("--window")
			.map_or_else(script::window, str::to_owned)
	}

	/// A script connected for the window key to work on: `--window`'s (a
	/// key that has no window fails, naming the keys that do,
	/// [`Script::check_window`]), else the window of the pane this runs in
	/// ([`Script::connect_here`]).
	fn script(&self) -> Result<Script, Fail> {
		let Some(key) = self.value("--window") else {
			return Ok(Script::connect_here()?);
		};
		let script = Script::connect(key)?;
		script.check_window(key)?;
		Ok(script)
	}

	/// Fails when `--window` names a key that has no window of a daemon
	/// that answers ([`Self::script`]); with no daemon there is nothing to
	/// check (opening starts Tern).
	fn check_window(&self) -> Result<(), Fail> {
		if let Some(key) = self.value("--window")
			&& let Ok(script) = Script::connect(key)
		{
			script.check_window(key)?;
		}
		Ok(())
	}

	/// Whether flag `name` is given.
	fn has(&self, name: &str) -> bool {
		self.flags.iter().any(|(n, _)| n == name)
	}

	/// Every value of repeatable flag `name`, in order.
	fn values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
		self
			.flags
			.iter()
			.filter(move |(n, _)| n == name)
			.filter_map(|(_, v)| v.as_deref())
	}

	/// Flag `name`'s value.
	fn value(&self, name: &str) -> Option<&str> {
		self
			.flags
			.iter()
			.find(|(n, _)| n == name)
			.and_then(|(_, v)| v.as_deref())
	}

	/// The block to start: the command after `--`, `--cwd` (else, with
	/// `here`, this process's directory), `--keep-open` and
	/// `--end-on-success`.
	fn launch(&self, here: bool) -> Launch {
		let cwd = self.value("--cwd").map(str::to_owned).or_else(|| {
			here
				.then(|| std::env::current_dir().ok())
				.flatten()
				.map(|d| d.to_string_lossy().into_owned())
		});
		Launch {
			// Quoted for the shell the block runs in, the configured one.
			command: match super::state::Flavor::of(&crate::settings::Settings::load().shell_program())
			{
				Some(shell) => shell.command_line(&self.command),
				None => crate::browse::command_line(&self.command),
			},
			cwd,
			keep_open: self.has("--keep-open"),
			end_on_success: self.has("--end-on-success"),
		}
	}

	/// `--timeout`'s seconds, if given.
	fn timeout(&self) -> Result<Option<Duration>, Fail> {
		self
			.value("--timeout")
			.map(|s| {
				s.parse::<f64>()
					.ok()
					.and_then(|secs| Duration::try_from_secs_f64(secs).ok())
					.ok_or_else(|| Fail::Usage(format!("--timeout takes seconds, not {s}")))
			})
			.transpose()
	}

	/// The text a command types: its words from `from` on, else the words
	/// after `--`, joined by spaces.
	fn text(&self, from: usize) -> String {
		let words = self.words.get(from..).unwrap_or_default();
		if words.is_empty() {
			self.command.join(" ")
		} else {
			words.join(" ")
		}
	}
}

/// Runs command `name` with `args`.
fn run(name: &str, args: &Args) -> Result<ExitCode, Fail> {
	let json = args.has("--json");
	let words: Vec<&str> = args.words.iter().map(String::as_str).collect();
	match (name, words.as_slice()) {
		("debug", ["crash-pane"]) => {
			if !args.flags.is_empty() || !args.command.is_empty() {
				return Err(Fail::Usage(String::from("crash-pane takes no flags or arguments")));
			}
			open::crash_pane()?;
			Ok(ExitCode::SUCCESS)
		},
		("ls", []) => {
			args.allow(&[])?;
			let tree = args.script()?.tree();
			if json {
				print_json(&tree)?;
			} else {
				out(&tree_text(&tree, false));
			}
			Ok(ExitCode::SUCCESS)
		},
		("inspect", []) => {
			args.allow(&[])?;
			let inspection = args.script()?.inspect();
			if json {
				print_json(&inspection)?;
			} else {
				out(&inspection_text(&inspection));
			}
			Ok(ExitCode::SUCCESS)
		},
		("new", ["session", session]) => {
			args.allow(&LAUNCH)?;
			let created = args.script()?.new_session(session, &args.launch(true))?;
			print_created(created, json)?;
			Ok(ExitCode::SUCCESS)
		},
		("new", ["tab", rest @ ..]) if rest.len() <= 1 => {
			args.allow(&LAUNCH)?;
			let mut script = args.script()?;
			let session = match rest {
				[session] => script.session(session)?,
				_ => script.shown_session()?,
			};
			let created = script.new_tab(session, &args.launch(true))?;
			print_created(created, json)?;
			Ok(ExitCode::SUCCESS)
		},
		("split", [block, dir]) => {
			args.allow(&LAUNCH)?;
			let axis = match *dir {
				"right" => Axis::Row,
				"down" => Axis::Column,
				_ => return Err(Fail::Usage(format!("split goes right or down, not {dir}"))),
			};
			let mut script = args.script()?;
			let block = script.resolve(block)?;
			let created = script.split(block, axis, &args.launch(false))?;
			print_created(created, json)?;
			Ok(ExitCode::SUCCESS)
		},
		("run", [block, ..]) => {
			args.allow(&[])?;
			let command = args.text(1);
			if command.is_empty() {
				return Err(Fail::Usage(String::from("run takes a command")));
			}
			let script = args.script()?;
			let block = script.resolve(block)?;
			script.run(block, &command)?;
			done(json, "block", block)?;
			Ok(ExitCode::SUCCESS)
		},
		("move", [block, to @ ..]) => {
			args.allow(&["--whole-tab"])?;
			let mut script = args.script()?;
			let pane = script.resolve(block)?;
			let to = match to {
				["tab", n] => Move::Tab(
					n.parse()
						.map_err(|_| Fail::Usage(format!("no tab number {n}")))?,
				),
				["new-tab"] => Move::NewTab,
				["window", key] => {
					Move::Window { key: (*key).to_owned(), tab: args.has("--whole-tab") }
				},
				[side, target] => {
					let dir = match *side {
						"below" => Dir::Down,
						"above" => Dir::Up,
						"left-of" => Dir::Left,
						"right-of" => Dir::Right,
						_ => {
							let why =
								format!("a block goes below, above, left-of or right-of, not {side}");
							return Err(Fail::Usage(why));
						},
					};
					Move::Beside(dir, script.resolve_near(target, Some(pane))?)
				},
				_ => return Err(Fail::Usage(String::from("move takes where the block goes"))),
			};
			script.move_block(pane, to)?;
			done(json, "block", pane)?;
			Ok(ExitCode::SUCCESS)
		},
		("pip", [block]) => {
			args.allow(&["--over", "--corner"])?;
			let corner = args
				.value("--corner")
				.map(|c| {
					let why = || Fail::Usage(format!("a corner is tl, tr, bl or br, not {c}"));
					Corner::parse(c).ok_or_else(why)
				})
				.transpose()?;
			let mut script = args.script()?;
			let pane = script.resolve(block)?;
			let over = args
				.value("--over")
				.map(|over| script.resolve_near(over, Some(pane)))
				.transpose()?;
			script.pip(pane, over, corner)?;
			done(json, "block", pane)?;
			Ok(ExitCode::SUCCESS)
		},
		("dock", [block, side @ ..]) if side.len() <= 1 => {
			args.allow(&[])?;
			let dir = side
				.first()
				.map(|side| match *side {
					"left" => Ok(Dir::Left),
					"right" => Ok(Dir::Right),
					"up" => Ok(Dir::Up),
					"down" => Ok(Dir::Down),
					_ => {
						let why = format!("a block docks left, right, up or down, not {side}");
						Err(Fail::Usage(why))
					},
				})
				.transpose()?;
			let mut script = args.script()?;
			let pane = script.resolve(block)?;
			script.dock(pane, dir)?;
			done(json, "block", pane)?;
			Ok(ExitCode::SUCCESS)
		},
		("rename", ["session", session, name]) => {
			args.allow(&[])?;
			let mut script = args.script()?;
			let session = script.session(session)?;
			script.rename_session(session, name)?;
			done(json, "session", session)?;
			Ok(ExitCode::SUCCESS)
		},
		("rename", ["tab", block, name]) => {
			args.allow(&[])?;
			let mut script = args.script()?;
			let block = script.resolve(block)?;
			script.rename_tab(block, Some(*name))?;
			done(json, "block", block)?;
			Ok(ExitCode::SUCCESS)
		},
		("rename", [target, name]) => {
			args.allow(&[])?;
			let mut script = args.script()?;
			if let Ok(session) = script.session(target) {
				script.rename_session(session, name)?;
				done(json, "session", session)?;
				return Ok(ExitCode::SUCCESS);
			}
			let block = script.resolve(target)?;
			script.rename_tab(block, Some(*name))?;
			done(json, "block", block)?;
			Ok(ExitCode::SUCCESS)
		},
		("focus", [block]) => {
			args.allow(&[])?;
			let mut script = args.script()?;
			let block = script.resolve(block)?;
			script.focus(block)?;
			done(json, "block", block)?;
			Ok(ExitCode::SUCCESS)
		},
		("close", [block]) => {
			args.allow(&[])?;
			let mut script = args.script()?;
			let block = script.resolve(block)?;
			script.close(block)?;
			done(json, "block", block)?;
			Ok(ExitCode::SUCCESS)
		},
		("kill", ["session", session]) => {
			args.allow(&[])?;
			let mut script = args.script()?;
			let session = script.session(session)?;
			script.kill_session(session)?;
			done(json, "session", session)?;
			Ok(ExitCode::SUCCESS)
		},
		("wait", [block]) => {
			args.allow(&["--until", "--timeout"])?;
			let until = until(args.value("--until").unwrap_or("exit"))?;
			let timeout = args.timeout()?;
			let script = args.script()?;
			let block = script.resolve(block)?;
			let status = script.wait(block, until, timeout)?;
			if json {
				print_json(&serde_json::json!({ "block": block, "status": status }))?;
			}
			Ok(status.map_or(ExitCode::SUCCESS, |s| ExitCode::from(u8::try_from(s).unwrap_or(1))))
		},
		("browser", [op]) => {
			args.allow(&["--timeout"])?;
			let timeout = args.timeout()?;
			let answer = args.script()?.browser(op, timeout)?;
			out(&answer);
			let ok =
				serde_json::from_str::<serde_json::Value>(&answer).is_ok_and(|a| a.get("ok").is_some());
			Ok(if ok {
				ExitCode::SUCCESS
			} else {
				ExitCode::FAILURE
			})
		},
		("keep-open", [block, on]) => {
			args.allow(&[])?;
			let on = match *on {
				"on" => true,
				"off" => false,
				_ => return Err(Fail::Usage(format!("keep-open is on or off, not {on}"))),
			};
			let script = args.script()?;
			let block = script.resolve(block)?;
			script.keep_open(block, on)?;
			done(json, "block", block)?;
			Ok(ExitCode::SUCCESS)
		},
		("send", [block, "keys", combos @ ..]) if !combos.is_empty() => {
			args.allow(&[])?;
			let script = args.script()?;
			let block = script.resolve(block)?;
			script.send_keys(block, combos)?;
			done(json, "block", block)?;
			Ok(ExitCode::SUCCESS)
		},
		("send", [block, how @ ("text" | "paste"), ..]) => {
			args.allow(&[])?;
			let text = args.text(2);
			let script = args.script()?;
			let block = script.resolve(block)?;
			if *how == "text" {
				script.type_text(block, &text)?;
			} else {
				script.paste(block, &text)?;
			}
			done(json, "block", block)?;
			Ok(ExitCode::SUCCESS)
		},
		("send", [block, "mouse", action, col, row]) => {
			args.allow(&["--button", "--mods"])?;
			let (action, button, cell, mods) = mouse(args, action, (*col, *row))?;
			let script = args.script()?;
			let block = script.resolve(block)?;
			script.mouse(block, action, button, cell, mods)?;
			done(json, "block", block)?;
			Ok(ExitCode::SUCCESS)
		},
		("open", _) => {
			args.allow(&["--wait", "--split", "--tab", "--preview"])?;
			let place = match (args.value("--split"), args.has("--tab"), args.has("--preview")) {
				(None, false, false) => Place::Default,
				(Some("right"), false, false) => Place::Right,
				(Some("down"), false, false) => Place::Down,
				(Some(dir), false, false) => {
					return Err(Fail::Usage(format!("split goes right or down, not {dir}")));
				},
				(None, true, false) => Place::Tab,
				(None, false, true) => Place::Preview,
				_ => return Err(Fail::Usage(String::from("pick one of --split, --tab and --preview"))),
			};
			let cwd = std::env::current_dir()?;
			let files: Vec<Target> = args
				.words
				.iter()
				.chain(&args.command)
				.map(|word| Target::parse(word, &cwd))
				.collect();
			if files.is_empty() {
				return Err(Fail::Usage(String::from("open takes a file")));
			}
			args.check_window()?;
			let opened = open::open(&files, place, args.has("--wait"), args.value("--window"))?;
			if json {
				print_json(&opened)?;
			}
			Ok(if opened.discarded {
				ExitCode::FAILURE
			} else {
				ExitCode::SUCCESS
			})
		},
		("db", words) => {
			args.allow(&[
				"--read-only",
				"--sql",
				"--table",
				"--import-csv",
				"--project",
				"--split",
				"--tab",
			])?;
			let place = match (args.value("--split"), args.has("--tab")) {
				(None, false) => Place::Default,
				(Some("right"), false) => Place::Right,
				(Some("down"), false) => Place::Down,
				(Some(dir), false) => {
					return Err(Fail::Usage(format!("split goes right or down, not {dir}")));
				},
				(None, true) => Place::Tab,
				_ => return Err(Fail::Usage(String::from("pick one of --split and --tab"))),
			};
			let cwd = std::env::current_dir()?;
			let absolute = |p: &str| {
				let path = cwd.join(p);
				dunce::canonicalize(&path).unwrap_or(path)
			};
			let path = match (words, args.value("--project")) {
				([path], None) => absolute(path),
				([], Some(project)) => absolute(project),
				([], None) => return Err(Fail::Usage(String::from("db takes a database file"))),
				_ => {
					return Err(Fail::Usage(String::from(
						"db takes one database file, or --project FILE",
					)));
				},
			};
			let files =
				|flag: &str| -> Vec<std::path::PathBuf> { args.values(flag).map(&absolute).collect() };
			let db = open::Database {
				path:      path.to_string_lossy().into_owned(),
				read_only: args.has("--read-only"),
				startup:   crate::session::sqlite::Startup {
					project:    false,
					sql:        files("--sql"),
					table:      args.value("--table").map(str::to_owned),
					import_csv: files("--import-csv"),
				},
			};
			args.check_window()?;
			let opened = open::open_database(&db, place, args.value("--window"))?;
			if json {
				print_json(&opened)?;
			}
			Ok(ExitCode::SUCCESS)
		},
		("capture", [block]) => {
			args.allow(&["--html", "--ansi", "--scrollback", "--surfaces"])?;
			let format = match (args.has("--html"), args.has("--ansi")) {
				(true, true) => return Err(Fail::Usage(String::from("pick --html or --ansi"))),
				(true, false) => CaptureFormat::Html,
				(false, true) => CaptureFormat::Ansi,
				(false, false) => CaptureFormat::Text,
			};
			let script = args.script()?;
			let block = script.resolve(block)?;
			let text = script.capture(block, format, stencil_term::Capture {
				scrollback: args.has("--scrollback"),
				surfaces:   args.has("--surfaces"),
			})?;
			if json {
				print_json(&serde_json::json!({ "block": block, "text": text }))?;
			} else {
				out(&text);
			}
			Ok(ExitCode::SUCCESS)
		},
		("process", [block]) => {
			args.allow(&[])?;
			let script = args.script()?;
			let block = script.resolve(block)?;
			let process = script.process(block)?;
			if json {
				print_json(&process)?;
			} else {
				out(&process_text(&process));
			}
			Ok(ExitCode::SUCCESS)
		},
		("events", []) => {
			args.allow(&["--filter"])?;
			let events = match args.value("--filter") {
				Some(names) => names.split(',').try_fold(Events::NONE, |set, name| {
					Events::named(name.trim())
						.map(|kind| set.with(kind))
						.ok_or_else(|| Fail::Usage(format!("no event is called {name}")))
				})?,
				None => Events::ALL,
			};
			let script = args.script()?;
			let feed = script.events(events);
			let mut stdout = io::stdout().lock();
			while let Some(event) = feed.recv() {
				let line = serde_json::to_string(&event).map_err(io::Error::other)?;
				// Whoever reads stopped reading.
				if writeln!(stdout, "{line}")
					.and_then(|()| stdout.flush())
					.is_err()
				{
					return Ok(ExitCode::SUCCESS);
				}
			}
			Err(Fail::Io(io::Error::new(
				io::ErrorKind::ConnectionAborted,
				"the session daemon stopped",
			)))
		},
		("restart", []) => {
			args.allow(&[])?;
			restart(json)
		},
		("record", ["stop"]) => {
			args.allow(&[])?;
			record(args, None, true)
		},
		("record", rest) if rest.len() <= 1 => {
			args.allow(&[])?;
			let cwd = std::env::current_dir()?;
			let dir = rest.first().map(|dir| cwd.join(dir));
			record(args, dir.as_deref(), false)
		},
		("quick", []) => {
			args.allow(&[])?;
			quick()
		},
		("reopen", keys) => {
			args.allow(&[])?;
			let keys = keys
				.iter()
				.copied()
				.chain(args.value("--window"))
				.map(str::to_owned)
				.collect();
			reopen(keys, json)
		},
		("download", _) => {
			args.allow(&[])?;
			let cwd = std::env::current_dir()?;
			let files = args
				.words
				.iter()
				.chain(&args.command)
				.map(|word| remote(&cwd, word))
				.collect::<Result<Vec<_>, _>>()?;
			if files.is_empty() {
				return Err(Fail::Usage(String::from("download takes a file or folder")));
			}
			let paths = open::transfer(open::Transfer::Download { files })?;
			transferred(&paths, json)
		},
		("upload", words) if words.len() <= 1 && args.command.is_empty() => {
			args.allow(&[])?;
			let cwd = std::env::current_dir()?;
			let dir = words.first().map_or_else(|| cwd.clone(), |w| cwd.join(w));
			let dir = dunce::canonicalize(&dir)
				.map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", dir.display())))?;
			if !dir.is_dir() {
				return Err(Fail::Usage(format!("{} is not a folder", dir.display())));
			}
			let dir = dir.to_string_lossy().into_owned();
			let paths = open::transfer(open::Transfer::Upload { dir })?;
			transferred(&paths, json)
		},
		("copy", _) => {
			args.allow(&[])?;
			let text = (!args.words.is_empty() || !args.command.is_empty()).then(|| args.text(0));
			super::copy::copy(text.as_deref())?;
			Ok(ExitCode::SUCCESS)
		},
		("plugin", ["list"]) => {
			args.allow(&[])?;
			let catalog = plugin::catalog(&args.window());
			if json {
				print_json(&catalog)?;
			} else {
				out(&plugin::text(&catalog));
			}
			Ok(ExitCode::SUCCESS)
		},
		("plugin", ["reload", rest @ ..]) if rest.len() <= 1 => {
			args.allow(&[])?;
			let id = rest.first().map_or_default(|id| *id);
			let catalog = plugin::reload(&args.window(), id)?;
			if json {
				print_json(&catalog)?;
			} else {
				out(&plugin::text(&catalog));
			}
			Ok(if plugin::healthy(&catalog) {
				ExitCode::SUCCESS
			} else {
				ExitCode::FAILURE
			})
		},
		("plugin", ["dir"]) => {
			args.allow(&[])?;
			let dir = plugin::plugins_dir()?;
			if json {
				print_json(&serde_json::json!({ "dir": dir }))?;
			} else {
				out(&dir.display().to_string());
			}
			Ok(ExitCode::SUCCESS)
		},
		("plugin", ["install", source]) => {
			args.allow(&["--force"])?;
			let added = plugin::install(source, args.has("--force"))?;
			if let Some(warning) = &added.warning {
				eprintln!("tern {name}: warning: {warning}");
			}
			if json {
				print_json(&added)?;
			} else {
				let commit = added
					.commit
					.as_deref()
					.map_or_default(|c| format!(" ({})", crate::short_commit(c)));
				out(&format!(
					"installed {} {}{commit} → {}",
					added.id,
					added.version,
					added.dir.display()
				));
			}
			reloaded(&args.window(), json);
			Ok(ExitCode::SUCCESS)
		},
		("plugin", ["remove", id]) => {
			args.allow(&[])?;
			let dir = plugin::remove(id)?;
			if json {
				print_json(&serde_json::json!({ "removed": dir }))?;
			} else {
				out(&format!("removed {id} ({})", dir.display()));
			}
			reloaded(&args.window(), json);
			Ok(ExitCode::SUCCESS)
		},
		("plugin", ["link", dir]) => {
			args.allow(&[])?;
			let added = plugin::link(dir)?;
			if json {
				print_json(&added)?;
			} else {
				out(&format!("linked {} {} → {}", added.id, added.version, added.dir.display()));
			}
			reloaded(&args.window(), json);
			Ok(ExitCode::SUCCESS)
		},
		("plugin", ["unlink", id]) => {
			args.allow(&[])?;
			let file = plugin::unlink(id)?;
			if json {
				print_json(&serde_json::json!({ "removed": file }))?;
			} else {
				out(&format!("unlinked {id} ({})", file.display()));
			}
			reloaded(&args.window(), json);
			Ok(ExitCode::SUCCESS)
		},
		("plugin", ["types", dir]) => {
			args.allow(&[])?;
			let file = plugin::types(dir)?;
			if json {
				print_json(&serde_json::json!({ "file": file }))?;
			} else {
				out(&format!("wrote {}", file.display()));
			}
			Ok(ExitCode::SUCCESS)
		},
		_ => Err(Fail::Usage(if handles(name) {
			format!("{name} takes other arguments")
		} else {
			format!("no command {name}")
		})),
	}
}

/// After a change to the plugins directory: reloads the daemon serving
/// `window` and says what came of it (to standard error under `--json`).
fn reloaded(window: &str, json: bool) {
	let note = plugin::apply(window);
	if json {
		if !note.is_empty() {
			eprintln!("{note}");
		}
	} else {
		out(&note);
	}
}

/// What `--until` names: `exit`, `prompt` or `idle=MS`.
fn until(word: &str) -> Result<Until, Fail> {
	wire::until_named(word)
		.ok_or_else(|| Fail::Usage(format!("--until is exit, prompt or idle=MS, not {word}")))
}

/// A mouse request's action, button, cell and modifiers.
type MouseArgs = (MouseAction, Option<MouseButton>, (u16, u16), Mods);

/// The pointer event `tern send BLOCK mouse ACTION COL ROW` describes: a
/// press or release of `--button` (default left), or a move holding it
/// (default none), with `--mods`.
fn mouse(args: &Args, action: &str, (col, row): (&str, &str)) -> Result<MouseArgs, Fail> {
	let action = wire::mouse_action_named(action)
		.ok_or_else(|| Fail::Usage(format!("a mouse can press, release or move, not {action}")))?;
	let button = match args.value("--button") {
		None if action == MouseAction::Motion => None,
		None => Some(MouseButton::Left),
		Some(name) => Some(
			wire::mouse_button_named(name)
				.ok_or_else(|| Fail::Usage(format!("no mouse button {name}")))?,
		),
	};
	let mods = args.value("--mods").unwrap_or_default();
	let mods = wire::parse_mods(mods).ok_or_else(|| Fail::Usage(format!("no modifiers {mods}")))?;
	let cell = |s: &str| {
		s.parse::<u16>()
			.map_err(|_| Fail::Usage(format!("no cell {s}")))
	};
	Ok((action, button, (cell(col)?, cell(row)?), mods))
}

/// How long the session daemon's new image gets to answer once a restart
/// handed it over.
const RESTARTED: Duration = Duration::from_secs(10);

/// `tern restart`: has this machine's daemon restart Tern
/// ([`Client::restart`]) and says what restarted, or that no Tern runs.
fn restart(json: bool) -> Result<ExitCode, Fail> {
	let socket = script::socket().ok_or_else(|| {
		io::Error::new(io::ErrorKind::NotFound, "no directory for the daemon's socket")
	})?;
	let (client, welcome) = match Client::connect_as(&socket, ClientKind::Cli, "") {
		Ok(connected) => connected,
		Err(error)
			if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) =>
		{
			if json {
				print_json(&serde_json::json!({ "running": false }))?;
			} else {
				out("Tern isn't running");
			}
			return Ok(ExitCode::SUCCESS);
		},
		Err(error) => return Err(error.into()),
	};
	if welcome.version < wire::RESTART_LEVEL {
		return Err(Fail::Io(io::Error::new(
			io::ErrorKind::Unsupported,
			"the session daemon predates `tern restart`: run Restart session daemon from Tern's \
			 palette first",
		)));
	}
	// An older daemon answers at once, with how many windows it told.
	let counts = welcome.version >= wire::RELAUNCHED_LEVEL;
	let Restarted { windows, failed, kept } = client.restart()?;
	if kept.is_none() {
		reconnect(&socket)?;
	}
	let told = windows.saturating_add(failed);
	if json {
		let (relaunched, failed) = if counts {
			(Some(windows), Some(failed))
		} else {
			(None, None)
		};
		print_json(&serde_json::json!({
			"running": true,
			"windows": told,
			"relaunched": relaunched,
			"failed": failed,
			"kept": kept,
		}))?;
		return Ok(ExitCode::SUCCESS);
	}
	let count = |n: u32| {
		if n == 1 {
			String::from("1 window")
		} else {
			format!("{n} windows")
		}
	};
	let mut said = Vec::new();
	if told == 0 {
		said.push(String::from("no window to restart"));
	} else if !counts {
		said.push(format!("restarting {}", count(told)));
	} else {
		if windows > 0 {
			said.push(format!("restarted {}", count(windows)));
		}
		if failed > 0 {
			let (were, them) = if failed == 1 {
				("was", "it")
			} else {
				("were", "them")
			};
			said.push(format!(
				"{} didn't respond and {were} closed: start Tern to open {them} again",
				count(failed)
			));
		}
	}
	said.push(match kept {
		None => {
			String::from("the session daemon runs the build installed now, every program kept running")
		},
		Some(why) => format!("the session daemon kept its build: {why}"),
	});
	out(&said.join("; "));
	Ok(ExitCode::SUCCESS)
}

/// `tern record [DIR]` (`stop`: `tern record stop`): starts (or stops) the
/// recording of the window `--window` names, else the window showing the
/// pane it runs in, through the daemon's control relay
/// ([`crate::record`]), and says where it goes.
fn record(args: &Args, dir: Option<&Path>, stop: bool) -> Result<ExitCode, Fail> {
	let socket = script::socket().ok_or_else(|| {
		io::Error::new(io::ErrorKind::NotFound, "no directory for the daemon's socket")
	})?;
	let key = args
		.value("--window")
		.map_or_else(script::window, str::to_owned);
	let (client, welcome) = Client::connect_as(&socket, ClientKind::Cli, &key)?;
	if welcome.version < wire::CONTROL_LEVEL {
		return Err(Fail::Io(io::Error::new(
			io::ErrorKind::Unsupported,
			"the session daemon predates `tern record`: run Restart session daemon from Tern's \
			 palette first",
		)));
	}
	// Each answer is the control protocol's JSON: `ok`, else its `error`.
	let ask = |line: &str| -> Result<serde_json::Value, Fail> {
		let reply: serde_json::Value =
			serde_json::from_str(&client.control(line)?).map_err(io::Error::other)?;
		if reply["ok"] == true {
			return Ok(reply);
		}
		let why = reply["error"].as_str().unwrap_or("the window refused");
		Err(Fail::Io(io::Error::other(why.to_owned())))
	};
	let recording =
		|state: &serde_json::Value| state["recording"]["dir"].as_str().map(str::to_owned);
	if stop {
		let dir = recording(&ask("state")?);
		ask("session-record stop")?;
		let dir = dir.unwrap_or_default();
		if args.has("--json") {
			print_json(&serde_json::json!({ "dir": dir }))?;
		} else {
			out(&format!("recorded into {dir}"));
		}
		return Ok(ExitCode::SUCCESS);
	}
	let line = match dir {
		Some(dir) => format!(
			"session-record start {}",
			std::fmt::from_fn(|f| stencil_window::grammar::word(f, &dir.to_string_lossy()))
		),
		None => String::from("session-record start"),
	};
	ask(&line)?;
	let dir = recording(&ask("state")?).unwrap_or_default();
	if args.has("--json") {
		print_json(&serde_json::json!({ "dir": dir }))?;
	} else {
		out(&format!("recording into {dir}; `tern record stop` ends it"));
	}
	Ok(ExitCode::SUCCESS)
}

/// How long `tern reopen` waits for the daemon to say which windows it
/// keeps.
const SUMMARY_WAIT: Duration = Duration::from_secs(10);

/// `tern reopen [KEY]...`: has a window on this machine open the windows
/// of keys `keys` again, in place, their sessions as the daemon keeps them
/// while no window shows them (every window kept so when `keys` names
/// none), as the tray's Reopen Window does ([`wire::Show::Window`]); a key
/// a window shows already brings that window forward. A key the daemon
/// keeps nothing for fails, naming the keys it has. With no window to ask,
/// starts Tern ([`launched`]), whose first window reopens every kept window
/// itself.
fn reopen(keys: Vec<String>, json: bool) -> Result<ExitCode, Fail> {
	let socket = script::socket().ok_or_else(|| {
		io::Error::new(io::ErrorKind::NotFound, "no directory for the daemon's socket")
	})?;
	let (client, welcome) = match Client::connect_as(&socket, ClientKind::Cli, "") {
		Ok(connected) => connected,
		Err(error)
			if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) =>
		{
			return Err(Fail::Io(io::Error::new(
				io::ErrorKind::NotFound,
				"Tern isn't running: the session daemon keeps no window's sessions",
			)));
		},
		Err(error) => return Err(error.into()),
	};
	if welcome.version < wire::TRAY_LEVEL {
		return Err(Fail::Io(io::Error::new(
			io::ErrorKind::Unsupported,
			"the session daemon predates `tern reopen`: run Restart session daemon from Tern's \
			 palette first",
		)));
	}
	let summary = client
		.attend()
		.and_then(|feed| feed.recv_timeout(SUMMARY_WAIT))
		.ok_or_else(|| {
			io::Error::new(
				io::ErrorKind::TimedOut,
				"the session daemon did not say which windows it keeps",
			)
		})?;
	let held = |key: &String| summary.kept.contains(key) || summary.attached.contains(key);
	let mut wanted = if keys.is_empty() {
		summary.kept.clone()
	} else {
		keys
	};
	// Each window once: asked twice, one key would open two windows.
	wanted.sort_unstable();
	wanted.dedup();
	if let Some(unknown) = wanted.iter().find(|&key| !held(key)) {
		let mut known: Vec<String> = summary
			.kept
			.iter()
			.chain(&summary.attached)
			.map(|key| format!("{key:?}"))
			.collect();
		known.sort_unstable();
		known.dedup();
		return Err(Fail::Io(io::Error::new(
			io::ErrorKind::NotFound,
			format!(
				"no window of key {unknown:?}: the session daemon keeps windows {}",
				known.join(", ")
			),
		)));
	}
	let mut reopened = Vec::new();
	// Tern's start, when no window could be asked: how it went.
	let mut started = None;
	for key in &wanted {
		if client
			.show(wire::Show::Window(key.clone()))
			.map_err(io::Error::other)?
		{
			reopened.push(key.clone());
			continue;
		}
		// No window to ask: Tern starting reopens every kept window.
		started = Some(launched(&socket, |daemon: &Client| {
			daemon.show(wire::Show::Front).map_err(io::Error::other)
		})?);
		reopened.clone_from(&wanted);
		break;
	}
	let code = started.unwrap_or(ExitCode::SUCCESS);
	if json {
		let started = started.is_some();
		print_json(&serde_json::json!({ "reopened": reopened, "started": started }))?;
		return Ok(code);
	}
	let names: Vec<String> = reopened
		.iter()
		.map(|key| {
			if key.is_empty() {
				String::from("window 1")
			} else {
				format!("window {key}")
			}
		})
		.collect();
	if names.is_empty() {
		out("every window whose sessions Tern keeps is open");
	} else if started.is_some() {
		out(&format!("started Tern, which reopens {}", names.join(", ")));
	} else {
		out(&format!("reopening {}", names.join(", ")));
	}
	Ok(code)
}

/// `tern quick`: has a window on this machine show the quick terminal, or
/// hide it while it has focus ([`wire::Show::Quick`]). With none to ask,
/// starts Tern ([`crate::tray::launch`]) and asks its window once one
/// attaches (within [`crate::tray::LAUNCH_WAIT`]).
fn quick() -> Result<ExitCode, Fail> {
	let socket = script::socket().ok_or_else(|| {
		io::Error::new(io::ErrorKind::NotFound, "no directory for the daemon's socket")
	})?;
	let asked = |client: &Client| client.show(wire::Show::Quick).map_err(io::Error::other);
	match Client::connect_as(&socket, ClientKind::Cli, "") {
		Ok((client, welcome)) => {
			if welcome.version < wire::QUICK_LEVEL {
				return Err(Fail::Io(io::Error::new(
					io::ErrorKind::Unsupported,
					"the session daemon predates `tern quick`: run Restart session daemon from Tern's \
					 palette first",
				)));
			}
			if asked(&client)? {
				return Ok(ExitCode::SUCCESS);
			}
		},
		Err(error)
			if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => {},
		Err(error) => return Err(error.into()),
	}
	launched(&socket, asked)
}

/// Starts Tern for `tern quick` and asks (`asked`) the window that
/// attaches to the daemon on `socket` (the daemon too, when it was not
/// running).
///
/// # Errors
/// When Tern cannot start, or no window attaches in time.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn launched(socket: &Path, asked: impl Fn(&Client) -> io::Result<bool>) -> Result<ExitCode, Fail> {
	crate::tray::launch().map_err(io::Error::other)?;
	let deadline = Instant::now() + crate::tray::LAUNCH_WAIT;
	let mut client = None;
	while Instant::now() < deadline {
		if client.is_none() {
			client = Client::connect_as(socket, ClientKind::Cli, "")
				.ok()
				.map(|(client, _)| client);
		}
		if let Some(client) = &client
			&& asked(client)?
		{
			return Ok(ExitCode::SUCCESS);
		}
		std::thread::sleep(Duration::from_millis(50));
	}
	Err(Fail::Io(io::Error::new(io::ErrorKind::TimedOut, "no Tern window attached in time")))
}

/// Without a tray's launcher, `tern quick` with no window to ask only
/// says so.
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn launched(
	_socket: &Path,
	_asked: impl Fn(&Client) -> io::Result<bool>,
) -> Result<ExitCode, Fail> {
	Err(Fail::Io(io::Error::new(io::ErrorKind::NotFound, "Tern isn't running")))
}

/// `tern daemon stop`: stops the session daemon on `socket` for its user
/// ([`stop_daemon`]); a failure, or why the daemon refused, goes to
/// standard error as any command's here does ([`finish`]).
pub(super) fn stop(socket: &Path) -> ExitCode {
	finish("daemon stop", stop_daemon(socket))
}

/// Has the session daemon on `socket` stop for its user
/// ([`Client::shutdown`], confirmed: typing the command is the
/// confirmation), says what stops with it and waits for it to be gone
/// ([`Client::await_stop`]); with none running there it only says so.
///
/// # Errors
/// When the daemon refuses (its reason), cannot be asked, or is still
/// there after the wait.
fn stop_daemon(socket: &Path) -> Result<ExitCode, Fail> {
	let client = match Client::connect_as(socket, ClientKind::Cli, "") {
		Ok((client, _)) => client,
		Err(error)
			if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) =>
		{
			out("No session daemon is running");
			return Ok(ExitCode::SUCCESS);
		},
		Err(error) => return Err(error.into()),
	};
	match client.shutdown(true).map_err(io::Error::other)? {
		wire::Stop::Stopping { programs, working } => out(&stops(programs, working)),
		// A confirmed request is never asked to confirm.
		wire::Stop::Confirm { .. } => {
			return Err(io::Error::other("the session daemon asked again whether to stop").into());
		},
		wire::Stop::Refused { reason } => return Err(io::Error::other(reason).into()),
	}
	client.await_stop(socket).map_err(io::Error::other)?;
	Ok(ExitCode::SUCCESS)
}

/// What stopping a daemon with `running` programs, `working` of them
/// agents mid-turn, ends: the line `tern daemon stop` prints.
fn stops(running: u32, working: u32) -> String {
	let counted = |n: u32, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
	match (running, working) {
		(0, _) => String::from("Stops the session daemon; no program is running."),
		(_, 0) => format!("Stops {}.", counted(running, "program", "programs")),
		_ => format!(
			"Stops {}, {} mid-turn.",
			counted(running, "program", "programs"),
			counted(working, "agent", "agents")
		),
	}
}

/// Waits, up to [`RESTARTED`], for the daemon's new image on `socket` to
/// answer.
///
/// # Errors
/// When it never does.
fn reconnect(socket: &Path) -> io::Result<()> {
	let deadline = Instant::now() + RESTARTED;
	loop {
		match Client::connect_as(socket, ClientKind::Cli, "") {
			Ok(_) => return Ok(()),
			Err(error) if Instant::now() >= deadline => {
				let why = format!("the session daemon did not come back: {error}");
				return Err(io::Error::new(error.kind(), why));
			},
			Err(_) => std::thread::sleep(Duration::from_millis(20)),
		}
	}
}

/// Writes `text` to standard output (a reader that went away is fine).
fn out(text: &str) {
	let mut stdout = io::stdout().lock();
	let newline = if text.is_empty() || text.ends_with('\n') {
		""
	} else {
		"\n"
	};
	let _ = write!(stdout, "{text}{newline}").and_then(|()| stdout.flush());
}

/// The file or folder `word` names (relative to `cwd`) for `tern
/// download`: absolute, and whether a folder.
fn remote(cwd: &Path, word: &str) -> Result<open::Remote, Fail> {
	let path = cwd.join(word);
	let path = dunce::canonicalize(&path)
		.map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
	Ok(open::Remote { dir: path.is_dir(), path: path.to_string_lossy().into_owned() })
}

/// What a transfer put where: a path a line, or them as JSON.
fn transferred(paths: &[String], json: bool) -> Result<ExitCode, Fail> {
	if json {
		print_json(&paths)?;
	} else {
		out(&paths.join("\n"));
	}
	Ok(ExitCode::SUCCESS)
}

/// Prints `value` as JSON.
fn print_json(value: &impl Serialize) -> Result<(), Fail> {
	out(&serde_json::to_string_pretty(value).map_err(io::Error::other)?);
	Ok(())
}

/// What a new session, tab or split made: the new block's id, or all of
/// it as JSON.
fn print_created(created: Created, json: bool) -> Result<(), Fail> {
	if json {
		print_json(&created)
	} else {
		out(&created.block.to_string());
		Ok(())
	}
}

/// A command that changed `what` (`block`, `session`) `id`: nothing to
/// say, or which one as JSON.
fn done(json: bool, what: &str, id: u64) -> Result<(), Fail> {
	if json {
		print_json(&serde_json::json!({ what: id }))
	} else {
		Ok(())
	}
}

/// `path` with the home directory as `~`.
fn tilde(path: &str) -> String {
	let home = crate::session::home_dir();
	let home = home.to_string_lossy();
	match path.strip_prefix(&*home) {
		Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => {
			format!("~{rest}")
		},
		_ => path.to_owned(),
	}
}

/// One block's line: id, label, directory, size, state; with `detail` its
/// program too.
fn block_line(block: &Block, detail: bool) -> String {
	let mut line = format!("    {:>4}  {}  {}", block.id, block.label(), tilde(&block.cwd));
	if detail && !block.program.is_empty() {
		let mut argv = vec![block.program.clone()];
		argv.extend(block.args.iter().cloned());
		line.push_str("  $ ");
		line.push_str(&crate::browse::command_line(&argv).unwrap_or_default());
	}
	if block.cols > 0 {
		write!(line, "  {}×{}", block.cols, block.rows).ok();
	}
	if let Some(pip) = &block.pip {
		write!(line, "  pip {} over {}", pip.corner, pip.owner).ok();
		if let Some(side) = pip.stashed {
			write!(line, "  stashed {side}").ok();
		}
	}
	if block.focused {
		line.push_str("  focused");
	}
	if let Some(status) = block.exited {
		write!(line, "  exited {status}").ok();
	}
	if block.keep_open {
		line.push_str("  keep-open");
	}
	if block.end_on_success {
		line.push_str("  end-on-success");
	}
	if !block.live
		&& block.browser.is_none()
		&& !block.procs
		&& block.git.is_none()
		&& block.sqlite.is_none()
		&& block.notebook.is_none()
		&& block.board.is_none()
		&& block.screen.is_none()
		&& block.profile.is_none()
		&& !block.chooser
	{
		line.push_str("  gone");
	}
	line
}

/// The sessions, tabs and blocks, indented; `(shown)` marks the session and
/// tab the last window to publish showed.
fn tree_text(tree: &Tree, detail: bool) -> String {
	let mut lines = Vec::new();
	for session in &tree.sessions {
		let shown = if session.shown { " (shown)" } else { "" };
		lines.push(format!("{}{shown}", session.name));
		for tab in &session.tabs {
			let name = tab.name.as_ref().map_or_default(|n| format!(" \"{n}\""));
			let shown = if tab.shown { " (shown)" } else { "" };
			let zoomed = if tab.zoomed { " (zoomed)" } else { "" };
			lines.push(format!("  tab {}{name}{shown}{zoomed}", tab.number));
			lines.extend(tab.blocks.iter().map(|b| block_line(b, detail)));
		}
	}
	if !tree.detached.is_empty() {
		lines.push(String::from("in no tab"));
		lines.extend(tree.detached.iter().map(|b| block_line(b, detail)));
	}
	if lines.is_empty() {
		lines.push(String::from("no sessions"));
	}
	lines.join("\n")
}

/// The tree with every block's program, then every client.
fn inspection_text(inspection: &Inspection) -> String {
	let now = SystemTime::now()
		.duration_since(SystemTime::UNIX_EPOCH)
		.map_or_default(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
	let mut text = tree_text(&inspection.tree, true);
	text.push_str("\nclients");
	for client in &inspection.clients {
		let kind = match client.kind {
			ClientKind::Window => "window",
			ClientKind::Cli => "script",
			ClientKind::Remote => "remote",
			ClientKind::Tray => "tray",
		};
		let secs = now.saturating_sub(client.since) / 1000;
		let age = match secs {
			0..60 => format!("{secs}s"),
			60..3600 => format!("{}m{}s", secs / 60, secs % 60),
			_ => format!("{}h{}m", secs / 3600, secs / 60 % 60),
		};
		// The window key, as `--window` takes it.
		let key = client
			.window
			.as_deref()
			.map_or_default(|k| format!(" {}", script::spell_window(k)));
		write!(text, "\n    {:>4}  {kind}{key}  {}  for {age}", client.conn, client.identity).ok();
	}
	text
}

/// A block's program and the job in front of it, a line each.
fn process_text(process: &ProcessInfo) -> String {
	let line = |label: &str, p: Option<&wire::Proc>| {
		p.map_or_else(
			|| format!("{label}  none"),
			|p| {
				let argv = if p.argv.is_empty() {
					p.name.clone()
				} else {
					p.argv.join(" ")
				};
				let cwd = p
					.cwd
					.as_deref()
					.map_or_default(|c| format!("  {}", tilde(c)));
				format!("{label}  {:>6}  {argv}{cwd}", p.pid)
			},
		)
	};
	format!(
		"{}\n{}",
		line("program", process.child.as_ref()),
		line("front  ", process.foreground.as_ref())
	)
}

#[cfg(test)]
mod tests {
	use super::*;

	/// `words` as owned strings.
	fn strings(words: &[&str]) -> Vec<String> {
		words.iter().map(|w| (*w).to_owned()).collect()
	}
	#[test]
	fn usage_shows_only_the_command() {
		for name in COMMANDS {
			assert!(SYNTAX.iter().any(|(n, _)| *n == name), "{name} has no syntax");
		}
		let send = usage("send");
		assert!(send.contains("tern send BLOCK keys") && send.contains("tern send BLOCK mouse"));
		assert!(!send.contains("tern split") && !send.contains("LAUNCH is"));
		assert!(usage("split").contains("LAUNCH is"));
		assert!(usage("nope").starts_with("tern COMMAND, a COMMAND of ls, inspect"));
	}

	#[test]
	fn db_takes_repeated_sql_and_csv_files_in_order() {
		let args = Args::parse(strings(&[
			"app.db",
			"--sql",
			"a.sql",
			"--table",
			"t",
			"--sql=b.sql",
			"--import-csv",
			"x.csv",
			"--read-only",
		]))
		.expect("parse");
		assert_eq!(args.words, ["app.db"]);
		assert_eq!(args.values("--sql").collect::<Vec<_>>(), ["a.sql", "b.sql"]);
		assert_eq!(args.values("--import-csv").collect::<Vec<_>>(), ["x.csv"]);
		assert_eq!(args.value("--table"), Some("t"));
		assert!(args.has("--read-only"));
	}

	#[test]
	fn flags_values_and_the_command_after_the_separator_are_told_apart() {
		let args = Args::parse(strings(&[
			"shell",
			"right",
			"--cwd",
			"/tmp",
			"--keep-open",
			"--json",
			"--",
			"make",
			"--cwd",
			"it's",
		]))
		.expect("parses");
		assert_eq!(args.words, ["shell", "right"]);
		assert_eq!(args.value("--cwd"), Some("/tmp"));
		assert!(args.has("--keep-open") && args.has("--json"));
		let launch = args.launch(false);
		assert_eq!(launch.command.as_deref(), Some(r"make --cwd 'it'\''s'"));
		assert!(launch.keep_open);
		assert!(Args::parse(strings(&["x", "--until"])).is_err(), "a valued flag needs its value");
		assert!(args.allow(&["--cwd"]).is_err(), "--keep-open is not allowed there");
	}
}
