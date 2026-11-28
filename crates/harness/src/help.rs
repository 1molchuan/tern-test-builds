//! `<app> help` and `<app> help dev`: the app's own commands ([`Help`])
//! first, the runtime's after them, as wrapped two-column tables.
//!
//! `help` is for people running the app: its command lines and environment,
//! plus `register` / `unregister`. `help dev` is the developer tooling every
//! app shares: the control endpoint, `shot`, `serve`, `ctl`, `bundle`, and
//! the forms of every command set the app's drivers run
//! ([`Commands::of`]): the runtime's control and scenario commands, its
//! extensions' and its world commands.
//!
//! On a terminal ([`color`]) the pages are styled: titles and headers bold
//! magenta, command literals bold, flags yellow, placeholders (`DIR`,
//! `<name>`) and `code` spans cyan, grammar punctuation dim. Styles never
//! change the layout: widths count the plain text.

use std::{fmt::Write as _, io::IsTerminal as _};

use stencil_window::grammar::Form;

use crate::{
	Harness,
	commands::{Commands, Owner},
	control::Endpoint,
};

/// What an app tells `<app> help` about itself ([`Harness::HELP`],
/// `#[app(help = …)]`); [`page`] and [`dev`] add the runtime's commands and
/// lay the rows out.
#[derive(Clone, Copy, Debug)]
pub struct Help {
	/// What the app is, as a phrase (`a multiplexing terminal`).
	pub about:       &'static str,
	/// Its command lines (`app [DIR]`), each with what it does.
	pub commands:    &'static [(&'static str, &'static str)],
	/// Environment variables it reads (`APP_AUTH_URL=ORIGIN`), each with
	/// what it changes.
	pub environment: &'static [(&'static str, &'static str)],
}

impl Help {
	/// Nothing beyond the runtime's own help.
	pub const NONE: Self = Self { about: "", commands: &[], environment: &[] };
}

/// The width help wraps to.
const WIDTH: usize = 100;
/// The widest command a table keeps beside its description; a longer one
/// gets its description on the lines below.
const COLUMN: usize = 32;

/// SGR style of titles and section headers.
const ACCENT: &str = "1;35";
/// Command literals (`app`, `shot`).
const LITERAL: &str = "1";
/// Flags (`--out`).
const FLAG: &str = "33";
/// Placeholders (`DIR`, `<name>`) and `code` spans.
const PLACEHOLDER: &str = "36";
/// Grammar punctuation (`[`, `|`, `...`) and code spans' backticks.
const DIM: &str = "2";

/// Whether stdout takes styles: never under `NO_COLOR`, always under
/// `CLICOLOR_FORCE` (not `0`), else on a terminal whose `TERM` is not
/// `dumb` (on Windows, one that says it speaks VT: Windows Terminal's
/// `WT_SESSION`, or any `TERM`).
pub fn color() -> bool {
	let set = |key: &str| std::env::var_os(key).is_some_and(|v| !v.is_empty());
	if set("NO_COLOR") {
		return false;
	}
	if std::env::var_os("CLICOLOR_FORCE").is_some_and(|v| !v.is_empty() && v != "0") {
		return true;
	}
	std::io::stdout().is_terminal()
		&& std::env::var_os("TERM").is_none_or(|term| term != "dumb")
		&& (cfg!(not(windows)) || set("WT_SESSION") || set("TERM"))
}

/// `<app> help`: what the app's users run, styled when `color`.
pub fn page<A: Harness>(color: bool) -> String {
	let (name, help) = (A::NAME, A::HELP);
	let mut w = Writer { out: String::new(), color };
	if !help.about.is_empty() {
		w.put(ACCENT, A::DISPLAY_NAME);
		w.put(DIM, " — ");
		w.out.push_str(help.about);
		w.out.push_str("\n\n");
	}
	let register = format!("{name} register");
	let unregister = format!("{name} unregister");
	let handler =
		format!("make {} this user's handler of its URL schemes and file types", A::DISPLAY_NAME);
	let usage = format!("{name} help [dev]");
	let associations = (A::BUNDLE.associations)();
	let mut rows: Vec<(&str, &str)> = help.commands.to_vec();
	if !associations.schemes.is_empty() || !associations.file_types.is_empty() {
		rows.push((&register, &handler));
		rows.push((&unregister, "undo `register`"));
	}
	rows.push((
		&usage,
		"this help, or the developer tooling's: shots, headless sessions, the control endpoint and \
		 the scenario commands",
	));
	w.section("usage", &rows, Ink::Grammar);
	if !help.environment.is_empty() {
		w.out.push('\n');
		w.section("environment", help.environment, Ink::Env);
	}
	w.out
}

/// `<app> help dev`: the runtime's developer tooling and every command set
/// of the app ([`Commands::of`]), styled when `color`.
pub fn dev<A: Harness>(color: bool) -> String {
	let name = A::NAME;
	let shots = if A::DEFAULT_SHOTS.is_empty() {
		String::from("every golden")
	} else {
		A::DEFAULT_SHOTS.join(", ")
	};
	let commands = [
		format!("{name} --control EP [ARGS]"),
		format!("{name} --exit-after-first-frame [ARGS]"),
		format!(
			"{name} shot [SCENARIO...] [--out DIR] [--size WxH[@S]] [--scale S] [--theme \
			 light|dark|both] [--flat] [--css DIR] [ARGS]"
		),
		format!(
			"{name} audit [SCENARIO...] [--out DIR] [--size WxH[@S]] [--scale S] [--theme \
			 light|dark|both] [--prelude FILE] [--jobs N] [ARGS]"
		),
		format!("{name} serve [--control EP] [--out DIR] [--css DIR] [ARGS]"),
		format!("{name} ctl [--control EP] COMMAND..."),
		format!("{name} ctl [--control EP] --file SCENARIO"),
		format!("{name} bundle [--out DIR] [--version V] [--exe PATH] [--helper PATH] [--icns FILE]"),
	];
	let shot = format!(
		"render scenarios offscreen: a PNG and its layout JSON per `shot` command, into \
		 DIR/<scenario>/ (--flat: DIR itself). SCENARIO is a .txt file, a directory of them or a \
		 goldens name (default: {shots}); --theme both shoots each light, then dark (`-dark` \
		 names); --css DIR reads the style sheets of the app's documents (companions included) \
		 again before each scenario, each file looked up from DIR and its parents (CSS edited since \
		 the build, as `css reload DIR`)"
	);
	let bundle = format!(
		"write DIR/{}.app around this executable, versioned V (defaults: target/bundle, the \
		 workspace version); off macOS around the macOS build PATH, with the app icon FILE; \
		 --helper PATH: the executable of the app's helper app",
		A::DISPLAY_NAME
	);
	let descriptions = [
		"open the window with a control endpoint `ctl` talks to",
		"open the window, print the launch marks (JSON, ms since main) and exit 0 once the first \
		 frame is presented and input is taken",
		&shot,
		"play scenarios as shot does (default: every golden) and report, at every shot, what a \
		 finger can't use: covered, cut-off, tiny and invisible controls, colliding and tiny text, \
		 keycaps, resize handles. FILE plays first in every scenario (a phone to emulate); N \
		 sessions (default: the cores, at most 8) play side by side on threads of this process. \
		 Each shot gets <shot>.touch.png outlining its findings and <shot>.touch.json; DIR (default \
		 target/audit/<app>) gets touch.json and the ranked summary touch.txt",
		"a headless session on a control endpoint, until `quit`; --css DIR reads the style sheets \
		 again from DIR as it starts, as shot does",
		"send one command to `serve` or a window",
		"send a scenario's commands, paced by the replies",
		&bundle,
	];
	let rows: Vec<(&str, &str)> = commands
		.iter()
		.map(String::as_str)
		.zip(descriptions)
		.collect();

	let mut w = Writer { out: String::new(), color };
	w.put(ACCENT, A::DISPLAY_NAME);
	w.out.push_str(" developer tooling\n\n");
	w.section("usage", &rows, Ink::Grammar);
	w.out.push('\n');
	w.paragraph(&format!(
		"EP is a Unix-domain socket path or a TCP port on 127.0.0.1 (0: any free port); serve \
		 defaults to {}, and so does ctl unless the app routes it elsewhere (`{name} help` says \
		 where). ctl sends css paths absolute, against the directory it runs in. Shots go to \
		 target/shots/{name} unless --out says otherwise. ARGS go to the app. The window, shot and \
		 serve take --open-url URL and --open-file PATH, delivered to the app as system events once \
		 it runs: how registered links and files launch it.",
		Endpoint::socket(name)
	));
	w.out.push('\n');
	w.paragraph(
		"Scenarios hold one command per line (`#` comments, \"quoted\" strings): the scenario \
		 commands (documented in crates/harness/src/scenario.rs), the extensions' and the app's \
		 world commands. ctl takes those and the control commands.",
	);
	w.out.push('\n');
	w.paragraph(
		"`record start NAME [fps N] [speed X]` films the target document into NAME.mp4 beside the \
		 shots (shot and serve; ffmpeg encodes it): a frame every X × 1000 / N ms of app time \
		 (default 60 fps at speed 1, real time; speed 20 is a time-lapse, 0.25 slow motion). \
		 `record speed X` changes the pace, `record stop` (or the scenario's end) finishes the \
		 file. A served session leaves its quiet time between commands out.",
	);
	w.out.push('\n');
	w.paragraph(
		"Time: `shot` waits, while the timeline runs, for finite CSS/WAAPI motion that ends within \
		 2 s, the timers ending exits and (up to 600 ms) the app's ticked motion; endless \
		 animations and later-ending motion are shot as they stand. `wait MS` moves the app clock \
		 and the document timeline together. `freeze-anims` stops the timeline (style motion, the \
		 app's tick motion and its timers stand still). `motion-at MS` holds every CSS and WAAPI \
		 animation and screen effect MS into its run; headless, the app's own motion and timers \
		 first move to MS past the last input or world command (forward only). `advance MS` moves \
		 the app clock and its timers on with style motion held still: delayed states (skeletons, \
		 busy indicators) arrive. `record` films every kind of motion at its real pace.",
	);
	for (owner, set) in Commands::of::<A>().sets() {
		let forms: Vec<(String, &str)> = Form::lines(set.forms)
			.map(|form| (form.to_string(), form.help()))
			.collect();
		if forms.is_empty() {
			continue;
		}
		let rows: Vec<(&str, &str)> = forms
			.iter()
			.map(|(form, help)| (form.as_str(), *help))
			.collect();
		let title = match owner {
			Owner::Control => String::from("control commands (ctl only)"),
			Owner::Scenario => String::from("scenario commands"),
			Owner::Extension(set) => format!("{set} commands"),
			Owner::World => format!("{name} world commands"),
		};
		w.out.push('\n');
		w.section(&title, &rows, Ink::Grammar);
	}
	w.out.push('\n');
	w.section("environment", ENVIRONMENT, Ink::Env);
	w.out
}

/// The runtime's environment variables.
const ENVIRONMENT: &[(&str, &str)] = &[
	(
		"STENCIL_GPU=high-performance|low-power|cpu",
		"adapter preference (default: the system's pick); cpu draws without the GPU (not on macOS; \
		 on Linux with Mesa's lavapipe or llvmpipe)",
	),
	(
		"STENCIL_GPU_API=d3d11|vulkan|gl[,...]",
		"the graphics APIs, in order of preference, with no fallback to others: vulkan or gl on \
		 Linux and Android (default: a hardware adapter on either; on Linux OpenGL for Intel \
		 integrated GPUs, else Vulkan), d3d11, vulkan or gl on Windows (default: Direct3D 11; \
		 Vulkan, then OpenGL, only without a Direct3D 11 adapter; windows are translucent only with \
		 Direct3D 11)",
	),
	("STENCIL_PERF=1|N", "the GPU adapter, then frame timing reports every 120 (N) frames"),
	(
		"STENCIL_PERF_NODES=1",
		"`perf since` names the elements each frame restyled, laid out and wrote (headless)",
	),
	(
		"STENCIL_LOG=DIRECTIVES",
		"what the log file and stderr show, e.g. debug or warn,stencil_term=trace (default \
		 warn,stencil=info to the file, warnings to stderr)",
	),
	(
		"STENCIL_TRACE=1|DIRECTIVES",
		"record a Chrome trace from launch into the log directory (`trace start` at run time)",
	),
	(
		"STENCIL_LOG_DIR=DIR",
		"where logs and traces go (default ~/Library/Logs/<App> on macOS, \
		 %LOCALAPPDATA%\\<App>\\Logs on Windows, $XDG_STATE_HOME/<app>/logs elsewhere)",
	),
];

/// How [`Writer::wrap`] paints a text.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ink {
	/// Command grammar (`app shot [--out DIR] <name>`).
	Grammar,
	/// `NAME=VALUE`: the name bold, the value as grammar.
	Env,
	/// Sentences, with `code` spans.
	Prose,
}

/// Where [`Writer::wrap`] is within a text.
#[derive(Default)]
struct State {
	/// Inside a `code` span ([`Ink::Prose`]).
	code:  bool,
	/// Past the `=` of `NAME=VALUE` ([`Ink::Env`]).
	value: bool,
}

/// A help page being written, styled when `color`.
struct Writer {
	/// The text so far.
	out:   String,
	/// Whether to write SGR styles.
	color: bool,
}

impl Writer {
	/// Appends `text` in style `sgr` (empty: plain).
	fn put(&mut self, sgr: &str, text: &str) {
		if self.color && !sgr.is_empty() && !text.is_empty() {
			let _ = write!(self.out, "\x1b[{sgr}m{text}\x1b[0m");
		} else {
			self.out.push_str(text);
		}
	}

	/// Appends `title:` and its rows as a table, the commands in `ink`.
	fn section(&mut self, title: &str, rows: &[(&str, &str)], ink: Ink) {
		self.put(ACCENT, &format!("{title}:"));
		self.out.push('\n');
		self.table(rows, ink);
	}

	/// Appends `rows` indented by two: descriptions start in one column
	/// after the commands up to [`COLUMN`] wide; a wider command's goes
	/// below it.
	fn table(&mut self, rows: &[(&str, &str)], ink: Ink) {
		let column = rows
			.iter()
			.map(|(command, _)| width(command))
			.filter(|&w| w <= COLUMN)
			.max()
			.unwrap_or(0);
		let indent = 2 + column + 2;
		for &(command, what) in rows {
			self.out.push_str("  ");
			let end = self.wrap(command, 2, 6, ink);
			if width(command) <= column {
				self.pad(indent - end);
			} else {
				self.out.push('\n');
				self.pad(indent);
			}
			self.wrap(what, indent, indent, Ink::Prose);
			self.out.push('\n');
		}
	}

	/// Appends a paragraph wrapped to [`WIDTH`].
	fn paragraph(&mut self, text: &str) {
		self.wrap(text, 0, 0, Ink::Prose);
		self.out.push('\n');
	}

	/// Appends `text`'s words in `ink` from column `at`, continuing lines
	/// at `indent`, within [`WIDTH`]; the column it ends at. A word wider
	/// than a whole line (`a|b|c|…` alternatives) breaks after its `|`s.
	fn wrap(&mut self, text: &str, at: usize, indent: usize, ink: Ink) -> usize {
		let mut col = at;
		let mut state = State::default();
		for (i, word) in text.split_whitespace().enumerate() {
			let w = width(word);
			if i > 0 {
				// A word no line holds starts here and breaks as it goes.
				if col + 1 + w <= WIDTH || w > WIDTH.saturating_sub(indent) {
					self.out.push(' ');
					col += 1;
				} else {
					col = self.newline(indent);
				}
			}
			if col + w <= WIDTH {
				self.paint(word, ink, &mut state);
				col += w;
				continue;
			}
			for piece in word.split_inclusive('|') {
				let w = width(piece);
				if col + w > WIDTH && col > indent {
					col = self.newline(indent);
				}
				self.paint(piece, ink, &mut state);
				col += w;
			}
		}
		col
	}

	/// Appends `text` (a word or a piece of one) in `ink`.
	fn paint(&mut self, text: &str, ink: Ink, state: &mut State) {
		match ink {
			Ink::Grammar => self.grammar(text),
			Ink::Env if state.value => self.grammar(text),
			Ink::Env => match text.split_once('=') {
				Some((name, value)) => {
					self.put(LITERAL, name);
					self.put(DIM, "=");
					state.value = true;
					self.grammar(value);
				},
				None => self.put(LITERAL, text),
			},
			Ink::Prose => {
				for (i, part) in text.split('`').enumerate() {
					if i > 0 {
						self.put(DIM, "`");
						state.code = !state.code;
					}
					self.put(if state.code { PLACEHOLDER } else { "" }, part);
				}
			},
		}
	}

	/// Appends command grammar: `<name>`s and words with capitals
	/// (`DIR`) as placeholders, `-`-words as flags, other words as
	/// literals, the rest (`[`, `|`, `"`, `...`) dim.
	fn grammar(&mut self, mut text: &str) {
		let word = |c: char| c.is_alphanumeric() || "-_/+#".contains(c);
		while let Some(c) = text.chars().next() {
			let (len, sgr) = if c == '<' {
				(text.find('>').map_or(text.len(), |end| end + 1), PLACEHOLDER)
			} else if word(c) {
				let len = text.find(|c| !word(c)).unwrap_or(text.len());
				let run = &text[..len];
				let sgr = if run.len() > 1 && run.starts_with('-') {
					FLAG
				} else if run.chars().any(|c| c.is_uppercase()) {
					PLACEHOLDER
				} else {
					LITERAL
				};
				(len, sgr)
			} else {
				(text.find(|c| c == '<' || word(c)).unwrap_or(text.len()), DIM)
			};
			self.put(sgr, &text[..len]);
			text = &text[len..];
		}
	}

	/// Starts a line at column `indent`; that column.
	fn newline(&mut self, indent: usize) -> usize {
		self.out.push('\n');
		self.pad(indent);
		indent
	}

	/// Appends `n` spaces.
	fn pad(&mut self, n: usize) {
		self.out.extend(std::iter::repeat_n(' ', n));
	}
}

/// Display width of `text` (its characters: help is ASCII but for `…`
/// and `—`).
fn width(text: &str) -> usize {
	text.chars().count()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn tables_wrap_within_the_width_and_put_a_wide_commands_description_below_it() {
		let long = "word ".repeat(40);
		let wide = "app a command far wider than the column it would sit in";
		let alternatives = format!("pip {}", "choice|".repeat(30));
		let mut w = Writer { out: String::new(), color: false };
		w.table(&[("short", &long), (&alternatives, "alternatives"), (wide, "below")], Ink::Grammar);
		let out = w.out;
		let lines: Vec<&str> = out.lines().collect();
		assert!(lines.iter().all(|l| width(l) <= WIDTH), "{out}");
		assert!(out.contains("\n  pip choice|choice|"), "{out}");
		assert!(out.contains("|\n      choice|"), "{out}");
		assert!(lines[0].starts_with("  short  word"), "{out}");
		assert!(lines[1].starts_with("         word"), "{out}");
		let command = format!("  {wide}");
		assert_eq!(lines[lines.len() - 2..], [command.as_str(), "         below"]);
	}

	/// An app without commands of its own.
	struct Bare {
		/// The UI.
		ui: stencil_ui::Ui<Self>,
	}

	impl stencil_ui::HasUi for Bare {
		fn ui(&mut self) -> &mut stencil_ui::Ui<Self> {
			&mut self.ui
		}
	}

	impl stencil_window::Doc for Bare {}

	impl stencil_window::App for Bare {
		const ID: &'static str = "com.example.bare";
		const NAME: &'static str = "bare";

		fn window() -> stencil_platform::WindowOptions {
			stencil_platform::WindowOptions::default()
		}

		fn boot(_: &[String], _: stencil_window::Mode) -> Result<Self, String> {
			Ok(Self { ui: stencil_ui::Ui::new() })
		}
	}

	impl Harness for Bare {
		type World = crate::scenario::NoWorld<Self>;
	}

	#[test]
	fn help_dev_lists_every_command_sets_forms() {
		let page = dev::<Bare>(false);
		for part in [
			"control commands (ctl only):\n  dump [SEL]",
			"scenario commands:\n  size W H [SCALE]",
			"  resize W H",
			"  clipboard [text",
		] {
			assert!(page.contains(part), "{part:?} in {page}");
		}
		assert!(!page.contains("bare world commands:"), "an app without its own: {page}");
	}

	/// `text` without SGR sequences.
	fn plain(text: &str) -> String {
		let mut out = String::new();
		let mut rest = text;
		while let Some(at) = rest.find("\x1b[") {
			out.push_str(&rest[..at]);
			rest = &rest[at..];
			rest = &rest[rest.find('m').map_or(rest.len(), |m| m + 1)..];
		}
		out + rest
	}

	#[test]
	fn styles_paint_the_grammar_without_moving_anything() {
		let rows: &[(&str, &str)] = &[
			("app shot [SCENARIO...] [--out DIR] \"<name>\" a|b", "see `perf mark` here"),
			(
				"app ls|inspect|new|split|run|move|pip|dock|rename|focus|close|kill|wait|keep-open|send|\
				 capture",
				"long",
			),
		];
		let table = |color, ink| {
			let mut w = Writer { out: String::new(), color };
			w.table(rows, ink);
			w.out
		};
		let styled = table(true, Ink::Grammar);
		assert_eq!(plain(&styled), table(false, Ink::Grammar));
		for part in [
			"\x1b[1mapp\x1b[0m \x1b[1mshot\x1b[0m \
			 \x1b[2m[\x1b[0m\x1b[36mSCENARIO\x1b[0m\x1b[2m...]\x1b[0m",
			"\x1b[33m--out\x1b[0m",
			"\x1b[2m\"\x1b[0m\x1b[36m<name>\x1b[0m\x1b[2m\"\x1b[0m",
			"\x1b[2m`\x1b[0m\x1b[36mperf\x1b[0m \x1b[36mmark\x1b[0m\x1b[2m`\x1b[0m here",
		] {
			assert!(styled.contains(part), "{part:?} in {styled:?}");
		}
		let mut w = Writer { out: String::new(), color: true };
		w.table(&[("APP_X=ORIGIN|none", "x")], Ink::Env);
		assert!(
			w.out
				.starts_with("  \x1b[1mAPP_X\x1b[0m\x1b[2m=\x1b[0m\x1b[36mORIGIN\x1b[0m"),
			"{:?}",
			w.out
		);
	}
}
