//! `search.grep`: `rg`, `grep`, `ag`, `ack` and `git grep` results grouped by
//! file, each file a section of line-numbered code runs with the match lines
//! marked; `-l` becomes a list of paths and `-c` a count table.

use std::{
	ops::Range,
	path::{Path, PathBuf},
};

use regex::{Regex, RegexBuilder};
use serde_json::json;
use stencil_term::{Color, Lens, OutputLine};

use crate::{
	Builtin, Family, Incremental,
	build::{self, Align, Col, Item, MAX_ROWS, Node, NodeExt},
	command::Command,
	stream,
};

/// Options of `git` itself that take a value, so `git -C dir grep` finds
/// `grep`.
const GIT_VALUED: &[&str] = &["-C", "-c", "--git-dir", "--work-tree", "--namespace"];

/// Options of the search tools that take a separate value (`-e pat`, `-A 3`,
/// `--glob '*.rs'`).
const VALUED: &[&str] = &[
	"-e",
	"-f",
	"-g",
	"-t",
	"-T",
	"-A",
	"-B",
	"-C",
	"-m",
	"-M",
	"-j",
	"-d",
	"-D",
	"-E",
	"-r",
	"--regexp",
	"--file",
	"--glob",
	"--iglob",
	"--type",
	"--type-not",
	"--type-add",
	"--after-context",
	"--before-context",
	"--context",
	"--max-count",
	"--max-columns",
	"--max-depth",
	"--threads",
	"--replace",
	"--color",
	"--colors",
	"--sort",
	"--sortr",
	"--encoding",
	"--pre",
	"--pre-glob",
	"--path-separator",
	"--include",
	"--exclude",
	"--exclude-dir",
	"--label",
	"--devices",
	"--directories",
	"--binary-files",
	"--ignore-file",
	"--context-separator",
	"--field-match-separator",
	"--field-context-separator",
];

/// The search tool that ran; its defaults decide headings, line numbers and
/// file prefixes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
	Rg,
	Grep,
	Ag,
	Ack,
	GitGrep,
}

/// What the output lists.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Output {
	Matches,
	Files,
	Counts,
}

/// How the output of one invocation is laid out.
struct Mode {
	output:   Output,
	/// Files are announced on a line of their own, their lines following
	/// unprefixed (`rg` on a tty).
	heading:  bool,
	/// Lines carry `12:`/`12-` numbers.
	numbers:  bool,
	/// Match lines carry a `col:` after the line number (`--vimgrep`,
	/// `--column`).
	column:   bool,
	/// Lines start with their file's path.
	prefixed: bool,
	/// The file of unprefixed lines: the single file searched.
	single:   Option<String>,
	/// The searched pattern, to find matches in output that carries no match
	/// color.
	pattern:  Option<Regex>,
}

/// Search tools' matches.
pub const FAMILY: Family = Family {
	title: "Search",
	lenses: &[Builtin {
		id:       "search.grep",
		name:     "Matches",
		commands: "rg, grep, ag, ack, git grep",
	}],
	open,
};

/// Opens `search.grep` for a recognized search command.
pub fn open(cmd: &Command<'_>) -> Option<Box<dyn Lens>> {
	let mode = mode(cmd)?;
	let state = Search::new(mode, format!("{}: ", cmd.program), cmd.cwd.map(Path::to_path_buf));
	Some(stream("search.grep", state))
}

/// The tool behind `program`/`args`, and the options it was given (`git grep`'s
/// are the ones after `grep`).
fn tool<'a>(cmd: &'a Command<'a>) -> Option<(Tool, &'a [String])> {
	let tool = match cmd.program.as_str() {
		"rg" => Tool::Rg,
		"grep" | "egrep" | "fgrep" => Tool::Grep,
		"ag" => Tool::Ag,
		"ack" => Tool::Ack,
		"git" if cmd.sub(GIT_VALUED) == Some("grep") && !crate::git_tree::paged(cmd) => {
			return Some((Tool::GitGrep, cmd.rest(GIT_VALUED)));
		},
		_ => return None,
	};
	Some((tool, &cmd.args))
}

/// The layout of `cmd`'s output, or `None` for search commands whose output
/// this lens can't read.
fn mode(cmd: &Command<'_>) -> Option<Mode> {
	let (tool, args) = tool(cmd)?;
	let opts = Command {
		program: cmd.program.clone(),
		args:    args.to_vec(),
		env:     Vec::new(),
		cwd:     cmd.cwd,
		line:    cmd.line,
	};
	let declined: &[&str] = match tool {
		Tool::Rg => &[
			"--json",
			"-o",
			"--only-matching",
			"-0",
			"--null",
			"-q",
			"--quiet",
			"--stats",
			"-b",
			"--byte-offset",
			"-h",
			"--help",
			"-V",
			"--version",
			"--files",
			"--type-list",
			"--debug",
			"--trace",
			"--null-data",
			"--passthru",
		],
		Tool::Grep => &[
			"-o",
			"--only-matching",
			"-Z",
			"--null",
			"-z",
			"--null-data",
			"-q",
			"--quiet",
			"--silent",
			"-s",
			"-b",
			"--byte-offset",
			"-V",
			"--version",
			"--help",
			"-T",
			"--initial-tab",
		],
		Tool::Ag => &[
			"-o",
			"--only-matching",
			"-0",
			"--null",
			"--print0",
			"-q",
			"--silent",
			"-g",
			"--ackmate",
			"-h",
			"--help",
			"--version",
		],
		Tool::Ack => &["-o", "--output", "-f", "-g", "--print0", "-h", "--help", "--version", "-s"],
		Tool::GitGrep => &[
			"-o",
			"--only-matching",
			"-z",
			"--null",
			"-q",
			"--quiet",
			"-O",
			"--open-files-in-pager",
			"-W",
			"--function-context",
			"-p",
			"--show-function",
		],
	};
	if opts.flag(declined) {
		return None;
	}
	let files = match tool {
		Tool::Grep | Tool::Ack => &["-l", "--files-with-matches", "-L", "--files-without-match"][..],
		Tool::Rg => &["-l", "--files-with-matches", "--files-without-match"][..],
		Tool::Ag => &["-l", "--files-with-matches", "-L", "--files-without-matches"][..],
		Tool::GitGrep => {
			&["-l", "--files-with-matches", "--name-only", "-L", "--files-without-match"][..]
		},
	};
	let output = if opts.flag(files) {
		Output::Files
	} else if opts.flag(&["-c", "--count", "--count-matches"]) {
		Output::Counts
	} else {
		Output::Matches
	};
	let mut operands = operands(tool, args);
	if !opts.flag(&["-e", "--regexp", "-f", "--file"]) && !operands.is_empty() {
		operands.remove(0);
	}
	let pattern = pattern(tool, &cmd.program, args);
	let vimgrep = opts.flag(&["--vimgrep"]);
	let explicit = opts.flag(&["-H", "--with-filename", "--filename"]) || vimgrep;
	let hidden = match tool {
		Tool::Rg => opts.flag(&["-I", "--no-filename"]),
		Tool::Grep | Tool::Ack => opts.flag(&["-h", "--no-filename"]),
		Tool::Ag => opts.flag(&["--nofilename", "--no-filename"]),
		Tool::GitGrep => opts.flag(&["-h"]),
	};
	let prefixed = explicit
		|| (!hidden
			&& match tool {
				Tool::Grep => {
					opts.flag(&["-r", "-R", "--recursive", "--dereference-recursive"])
						|| operands.len() > 1
				},
				Tool::GitGrep => true,
				Tool::Rg | Tool::Ag | Tool::Ack => {
					!(operands.len() == 1 && is_file(operands[0], cmd.cwd))
				},
			});
	let heading = prefixed
		&& !vimgrep
		&& match tool {
			Tool::Rg => !opts.flag(&["--no-heading"]),
			Tool::Ag => !opts.flag(&["--nogroup", "--noheading", "--no-heading"]),
			Tool::Ack => !opts.flag(&["--nogroup", "--noheading", "--no-heading"]),
			Tool::GitGrep => opts.flag(&["--heading"]),
			Tool::Grep => false,
		};
	let numbers = vimgrep
		|| match tool {
			Tool::Rg => !opts.flag(&["-N", "--no-line-number"]),
			Tool::Ag | Tool::Ack => !opts.flag(&["--nonumbers", "--no-numbers"]),
			Tool::Grep | Tool::GitGrep => opts.flag(&["-n", "--line-number"]),
		};
	Some(Mode {
		output,
		heading,
		numbers,
		column: vimgrep || opts.flag(&["--column"]),
		prefixed,
		single: (!prefixed).then(|| operands.first().copied().unwrap_or("(stdin)").to_owned()),
		pattern,
	})
}

/// The pattern `args` search for, compiled with the case, word and fixed-string
/// options given; `None` for `-f` pattern files and patterns the `regex` crate
/// can't compile.
fn pattern(tool: Tool, program: &str, args: &[String]) -> Option<Regex> {
	let mut explicit = Vec::new();
	let (mut fixed, mut icase, mut smart, mut word) = (program == "fgrep", false, false, false);
	let mut it = args.iter();
	while let Some(arg) = it.next() {
		match arg.as_str() {
			"--" => break,
			"-e" | "--regexp" => explicit.push(it.next()?.clone()),
			"-f" | "--file" => return None,
			"-F" | "--fixed-strings" | "-Q" | "--literal" => fixed = true,
			"-i" | "--ignore-case" => icase = true,
			"-S" | "--smart-case" if tool != Tool::Grep => smart = true,
			"-w" | "--word-regexp" => word = true,
			a if a.starts_with("--regexp=") => explicit.push(a["--regexp=".len()..].to_owned()),
			a if a.starts_with("--file=") => return None,
			a if a.len() > 1 && a.starts_with('-') && !a.starts_with("--") => {
				// A cluster of short flags (`-rniw`); a valued flag ends it and
				// takes the rest or the next word.
				for (i, c) in a.char_indices().skip(1) {
					match c {
						'F' | 'Q' => fixed = true,
						'i' => icase = true,
						'S' if tool != Tool::Grep => smart = true,
						'w' => word = true,
						'e' => {
							let rest = &a[i + 1..];
							explicit.push(if rest.is_empty() {
								it.next()?.clone()
							} else {
								rest.to_owned()
							});
							break;
						},
						'f' => return None,
						_ if VALUED.contains(&format!("-{c}").as_str())
							&& (tool == Tool::Rg || !matches!(c, 'r' | 'E' | 'T')) =>
						{
							break;
						},
						_ => {},
					}
				}
			},
			_ => {},
		}
	}
	let pats = if explicit.is_empty() {
		vec![operands(tool, args).first()?.to_string()]
	} else {
		explicit
	};
	let pats: Vec<String> = pats
		.iter()
		.map(|p| {
			let p = if fixed { regex::escape(p) } else { p.clone() };
			if word {
				format!(r"\b(?:{p})\b")
			} else {
				format!("(?:{p})")
			}
		})
		.collect();
	let lower = !pats.iter().any(|p| p.chars().any(char::is_uppercase));
	RegexBuilder::new(&pats.join("|"))
		.case_insensitive(icase || (smart && lower))
		.build()
		.map_err(|e| tracing::debug!(error = %e, "cannot compile the search pattern"))
		.ok()
}

/// Arguments that aren't options or option values, `--` ending the options.
fn operands(tool: Tool, args: &[String]) -> Vec<&str> {
	let mut out = Vec::new();
	let mut args = args.iter();
	let mut options = true;
	while let Some(arg) = args.next() {
		if options && arg == "--" {
			options = false;
		} else if options && arg.len() > 1 && arg.starts_with('-') {
			let rg_only = matches!(arg.as_str(), "-r" | "-E" | "-T");
			if VALUED.contains(&arg.as_str()) && (tool == Tool::Rg || !rg_only) {
				args.next();
			}
		} else {
			out.push(arg.as_str());
		}
	}
	out
}

/// Whether `path` names a file (not a directory), resolved against `cwd`;
/// guessed from an extension when unresolvable.
fn is_file(path: &str, cwd: Option<&Path>) -> bool {
	let p = Path::new(path);
	match (p.is_absolute(), cwd) {
		(true, _) => p.is_file(),
		(false, Some(cwd)) => cwd.join(p).is_file(),
		(false, None) => p.extension().is_some(),
	}
}

/// One contiguous stretch of lines of a file.
#[derive(Default, Clone)]
struct Run {
	start: Option<u32>,
	text:  Vec<String>,
	/// Match lines (absolute numbers, or 1-based indexes when the output has no
	/// line numbers) and the byte ranges of their matches.
	marks: Vec<(u32, Vec<Range<usize>>)>,
}

/// A file's hits.
#[derive(Clone)]
struct File {
	path:    String,
	runs:    Vec<Run>,
	matches: usize,
}

impl File {
	/// Appends `hit` (with its match `ranges` in `hit.text`) to this file.
	fn push(&mut self, broken: &mut bool, hit: &Hit<'_>, ranges: Vec<Range<usize>>) {
		let next = self
			.runs
			.last()
			.and_then(|r| Some(r.start? + r.text.len() as u32));
		let contiguous = !*broken && (hit.number.is_none() || next == hit.number);
		let run = match self.runs.last_mut() {
			Some(run) if contiguous => run,
			_ => self
				.runs
				.push_mut(Run { start: hit.number, ..Run::default() }),
		};
		*broken = false;
		run.text.push(hit.text.to_owned());
		if hit.matched {
			let line = match run.start {
				Some(start) => start + run.text.len() as u32 - 1,
				None => run.text.len() as u32,
			};
			self.matches += ranges.len().max(1);
			run.marks.push((line, ranges));
		}
	}
}

/// Sink for incremental match parsing: either committed [`Results`] or an
/// ephemeral [`ResultsOverlay`] for the live tail.
trait ResultsSink {
	/// Marks the current run broken (on `--` or a new file header).
	fn break_run(&mut self);
	/// Appends `hit` (with its match `ranges` in `hit.text`) to `path`.
	fn push(&mut self, path: &str, hit: &Hit<'_>, ranges: Vec<Range<usize>>);
}

/// Files and their runs, in output order.
#[derive(Default)]
struct Results {
	files:  Vec<File>,
	/// A `--` or a new file header ends the current run.
	broken: bool,
}

impl ResultsSink for Results {
	fn break_run(&mut self) {
		self.broken = true;
	}

	fn push(&mut self, path: &str, hit: &Hit<'_>, ranges: Vec<Range<usize>>) {
		let file = match self.files.last_mut() {
			Some(file) if file.path == path => file,
			_ => {
				self.broken = true;
				self
					.files
					.push_mut(File { path: path.to_owned(), runs: Vec::new(), matches: 0 })
			},
		};
		file.push(&mut self.broken, hit, ranges);
	}
}

/// Ephemeral overlay holding live `tail` match lines on top of committed
/// [`Results`], cloning at most the single last [`File`] when continued.
struct ResultsOverlay<'a> {
	base:    &'a Results,
	updated: Option<File>,
	extra:   Vec<File>,
	broken:  bool,
}

impl<'a> ResultsOverlay<'a> {
	/// Empty overlay starting from `base`'s run state.
	const fn new(base: &'a Results) -> Self {
		Self { base, updated: None, extra: Vec::new(), broken: base.broken }
	}
}

impl ResultsSink for ResultsOverlay<'_> {
	fn break_run(&mut self) {
		self.broken = true;
	}

	fn push(&mut self, path: &str, hit: &Hit<'_>, ranges: Vec<Range<usize>>) {
		let file = if self.extra.last().is_some_and(|f| f.path == path) {
			self.extra.last_mut().expect("checked non-empty")
		} else if self.extra.is_empty() && self.updated.as_ref().is_some_and(|f| f.path == path) {
			self.updated.as_mut().expect("checked Some")
		} else if self.extra.is_empty()
			&& self.updated.is_none()
			&& self.base.files.last().is_some_and(|f| f.path == path)
		{
			let cloned = self.base.files.last().expect("checked Some").clone();
			self.updated.insert(cloned)
		} else {
			self.broken = true;
			self
				.extra
				.push_mut(File { path: path.to_owned(), runs: Vec::new(), matches: 0 })
		};
		file.push(&mut self.broken, hit, ranges);
	}
}

/// A parsed output line.
struct Hit<'a> {
	path:    Option<&'a str>,
	number:  Option<u32>,
	text:    &'a str,
	/// Byte offset of `text` in the line, for match styles.
	at:      usize,
	matched: bool,
}

/// Whether `color` is the red search tools paint matches with.
const fn red(color: Color) -> bool {
	matches!(color, Color::Indexed(1 | 9))
}

/// Whether `color` is the magenta search tools paint paths with.
const fn magenta(color: Color) -> bool {
	matches!(color, Color::Indexed(5 | 13))
}

/// Match ranges of `hit` in `line`, relative to `hit.text`: the tool's red
/// highlights (adjacent ones merged), or, when it printed none, the matches of
/// the searched pattern.
fn match_ranges(mode: &Mode, line: &OutputLine, hit: &Hit<'_>) -> Vec<Range<usize>> {
	let mut out: Vec<Range<usize>> = Vec::new();
	for (range, pen) in &line.styles {
		if range.start < hit.at || !red(pen.fg) {
			continue;
		}
		let r = range.start - hit.at..range.end - hit.at;
		match out.last_mut() {
			Some(last) if last.end == r.start => last.end = r.end,
			_ => out.push(r),
		}
	}
	if out.is_empty()
		&& hit.matched
		&& let Some(re) = &mode.pattern
	{
		out = re
			.find_iter(hit.text)
			.filter(|m| !m.is_empty())
			.map(|m| m.range())
			.collect();
	}
	out
}

/// The path at the start of `line` painted magenta, when the tool colored it.
fn styled_path(line: &OutputLine) -> Option<&str> {
	let (range, _) = line
		.styles
		.iter()
		.find(|(r, pen)| r.start == 0 && magenta(pen.fg))?;
	line.text.get(range.clone()).filter(|p| !p.is_empty())
}

/// Splits leading digits followed by `:` or `-`: `(number, separator, rest)`.
fn number(s: &str) -> Option<(u32, char, &str)> {
	let digits = s.bytes().take_while(u8::is_ascii_digit).count();
	let n = s.get(..digits)?.parse().ok()?;
	let sep = s[digits..]
		.chars()
		.next()
		.filter(|c| matches!(c, ':' | '-'))?;
	Some((n, sep, &s[digits + 1..]))
}

/// The end of the path in a `path:12:…`/`path-12-…` line: the first separator
/// followed by digits and the same separator.
fn numbered_path_end(s: &str) -> Option<usize> {
	s.char_indices()
		.filter(|&(i, c)| i > 0 && matches!(c, ':' | '-'))
		.find_map(|(i, c)| {
			let (_, sep, _) = number(&s[i + 1..])?;
			(sep == c).then_some(i)
		})
}

/// Parses the part of a line after its path (or the whole unprefixed line)
/// starting at byte `at`.
fn body<'a>(mode: &Mode, text: &'a str, at: usize, sep: Option<char>) -> Hit<'a> {
	let rest = &text[at..];
	if mode.numbers
		&& let Some((n, sep, mut content)) = number(rest)
	{
		if mode.column
			&& sep == ':'
			&& let Some((_, ':', after)) = number(content)
		{
			content = after;
		}
		return Hit {
			path:    None,
			number:  Some(n),
			text:    content,
			at:      text.len() - content.len(),
			matched: sep == ':',
		};
	}
	Hit { path: None, number: None, text: rest, at, matched: sep.is_none_or(|c| c == ':') }
}

/// Parses a `path:…` line of prefixed output; `last` is the previous line's
/// path, which disambiguates dashed paths.
fn prefixed<'a>(mode: &Mode, line: &'a OutputLine, last: Option<&str>) -> Option<Hit<'a>> {
	let text = line.text.as_str();
	let known =
		|p: &str| text.starts_with(p) && matches!(text[p.len()..].chars().next(), Some(':' | '-'));
	let end = if let Some(p) = styled_path(line) {
		p.len()
	} else if let Some(p) = last.filter(|p| known(p)) {
		p.len()
	} else if mode.numbers {
		numbered_path_end(text)?
	} else {
		text.find(':')?
	};
	let sep = text[end..]
		.chars()
		.next()
		.filter(|c| matches!(c, ':' | '-'))?;
	let hit = body(mode, text, end + 1, Some(sep));
	(!mode.numbers || hit.number.is_some()).then_some(Hit { path: Some(&text[..end]), ..hit })
}

/// Incremental parser state for `search.grep`, specialized by output mode.
enum SearchState {
	/// `-l` file path list.
	Files { paths: Vec<String> },
	/// `-c` per-file match count rows plus running totals.
	Counts { rows: Vec<(String, u64)>, total: u64, hit: usize },
	/// Grouped match and context runs plus the current heading/prefixed path.
	Matches { results: Results, current: Option<String> },
}

/// Incremental `search.grep` lens state: compiles `Mode` (including its regex)
/// once in `open` and parses each committed line once in [`Incremental::push`].
struct Search {
	mode:         Mode,
	error:        String,
	cwd:          Option<PathBuf>,
	state:        SearchState,
	#[cfg(test)]
	parsed_lines: usize,
}

impl Search {
	/// Creates incremental state for `mode`.
	fn new(mode: Mode, error: String, cwd: Option<PathBuf>) -> Self {
		let state = match mode.output {
			Output::Files => SearchState::Files { paths: Vec::new() },
			Output::Counts => SearchState::Counts { rows: Vec::new(), total: 0, hit: 0 },
			Output::Matches => SearchState::Matches { results: Results::default(), current: None },
		};
		Self {
			mode,
			error,
			cwd,
			state,
			#[cfg(test)]
			parsed_lines: 0,
		}
	}
}

impl Incremental for Search {
	fn push(&mut self, line: &OutputLine) {
		if line.text.starts_with(&self.error) {
			return;
		}
		#[cfg(test)]
		{
			self.parsed_lines += 1;
		}
		match &mut self.state {
			SearchState::Files { paths } => {
				if !line.text.is_empty() {
					paths.push(line.text.clone());
				}
			},
			SearchState::Counts { rows, total, hit } => {
				if let Some((path, n)) = parse_count(&self.mode, &line.text) {
					*total += n;
					if n > 0 {
						*hit += 1;
					}
					rows.push((path.to_owned(), n));
				}
			},
			SearchState::Matches { results, current } => {
				feed_match(&self.mode, line, results, current);
			},
		}
	}

	fn view(&mut self, tail: &[OutputLine], status: Option<i32>) -> Option<Node> {
		let cwd = self.cwd.as_deref();
		let node = match &self.state {
			SearchState::Files { paths } => {
				let extra: Vec<&str> = tail
					.iter()
					.map(|l| l.text.as_str())
					.filter(|t| !t.is_empty() && !t.starts_with(&self.error))
					.collect();
				render_files(paths, &extra, cwd)
			},
			SearchState::Counts { rows, total, hit } => {
				let mut extra = Vec::new();
				let mut extra_total = 0;
				let mut extra_hit = 0;
				for l in tail {
					if l.text.starts_with(&self.error) {
						continue;
					}
					if let Some((path, n)) = parse_count(&self.mode, &l.text) {
						extra_total += n;
						if n > 0 {
							extra_hit += 1;
						}
						extra.push((path, n));
					}
				}
				render_counts(rows, *total + extra_total, *hit + extra_hit, &extra, cwd)
			},
			SearchState::Matches { results, current } => {
				if tail.is_empty() {
					render_matches(results.files.iter(), results.files.len(), cwd)
				} else {
					let mut overlay = ResultsOverlay::new(results);
					let mut cur = current.clone();
					for l in tail {
						if !l.text.starts_with(&self.error) {
							feed_match(&self.mode, l, &mut overlay, &mut cur);
						}
					}
					let keep = results.files.len() - usize::from(overlay.updated.is_some());
					let count = keep + usize::from(overlay.updated.is_some()) + overlay.extra.len();
					let files = results.files[..keep]
						.iter()
						.chain(overlay.updated.iter())
						.chain(overlay.extra.iter());
					render_matches(files, count, cwd)
				}
			},
		};
		match (node, status) {
			(Some(node), _) => Some(node),
			(None, Some(1)) => Some(build::text(vec![build::span("No matches", "muted")])),
			(None, _) => None,
		}
	}
}

/// Parses one `-c` count line into `(path, count)`.
fn parse_count<'a>(mode: &'a Mode, text: &'a str) -> Option<(&'a str, u64)> {
	match (mode.prefixed, text.rsplit_once(':')) {
		(true, Some((path, n))) => Some((path, n.parse().ok()?)),
		(false, _) => Some((mode.single.as_deref()?, text.parse().ok()?)),
		(true, None) => None,
	}
}

/// Feeds one match/context/header line into `sink`, updating `current`.
fn feed_match(
	mode: &Mode,
	line: &OutputLine,
	sink: &mut impl ResultsSink,
	current: &mut Option<String>,
) {
	let text = line.text.as_str();
	if text == "--" {
		sink.break_run();
		return;
	}
	if mode.heading {
		if text.is_empty() {
			*current = None;
			return;
		}
		let numbered = mode.numbers && number(text).is_some();
		let path = match current.take() {
			Some(path) if styled_path(line).is_none_or(|p| p != text) => path,
			_ if numbered => mode.single.clone().unwrap_or_default(),
			_ => {
				*current = Some(text.to_owned());
				sink.break_run();
				return;
			},
		};
		let hit = body(mode, text, 0, None);
		sink.push(&path, &hit, match_ranges(mode, line, &hit));
		*current = Some(path);
	} else if mode.prefixed {
		let Some(hit) = prefixed(mode, line, current.as_deref()) else {
			return;
		};
		let path = hit.path.unwrap_or_default();
		sink.push(path, &hit, match_ranges(mode, line, &hit));
		*current = Some(path.to_owned());
	} else {
		if text.is_empty() {
			return;
		}
		let hit = body(mode, text, 0, None);
		sink.push(mode.single.as_deref().unwrap_or_default(), &hit, match_ranges(mode, line, &hit));
	}
}

/// `N noun(s)`.
fn plural(n: usize, noun: &str) -> String {
	format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

/// `N matches in M files`.
fn tally(matches: usize, files: usize) -> String {
	format!(
		"{matches} {} in {}",
		if matches == 1 { "match" } else { "matches" },
		plural(files, "file")
	)
}

/// `-l`: the paths as a list.
fn render_files(committed: &[String], extra: &[&str], cwd: Option<&Path>) -> Option<Node> {
	let total = committed.len() + extra.len();
	if total == 0 {
		return None;
	}
	let shown = total.min(MAX_ROWS);
	let items = committed
		.iter()
		.map(String::as_str)
		.chain(extra.iter().copied())
		.take(shown)
		.map(|p| Item {
			label: vec![build::path(p, cwd)],
			icon: Some("file".into()),
			..Item::default()
		})
		.collect();
	let mut c =
		vec![build::text(vec![build::span(plural(total, "file"), "muted")]), build::list(items)];
	if shown < total {
		c.push(build::overflow(total - shown));
	}
	Some(build::col(c))
}

/// `-c`: path and count per line as a table.
fn render_counts(
	committed: &[(String, u64)],
	total: u64,
	hit: usize,
	extra: &[(&str, u64)],
	cwd: Option<&Path>,
) -> Option<Node> {
	let count = committed.len() + extra.len();
	if count == 0 {
		return None;
	}
	let shown = count.min(MAX_ROWS);
	let cols = vec![Col { grow: 1.0, ..Col::new("path", "Path") }, Col {
		align: Align::End,
		priority: 1,
		..Col::new("count", "Matches")
	}];
	let table = build::table(
		cols,
		committed
			.iter()
			.map(|(p, n)| (p.as_str(), *n))
			.chain(extra.iter().copied())
			.take(shown)
			.map(|(p, n)| {
				vec![vec![build::path(p, cwd)], vec![build::span(
					n.to_string(),
					if n > 0 { "num" } else { "muted" },
				)]]
			})
			.collect(),
	);
	let mut c = vec![build::text(vec![build::span(tally(total as usize, hit), "muted")]), table];
	if shown < count {
		c.push(build::overflow(count - shown));
	}
	Some(build::col(c))
}

/// Match and context lines grouped by file into code runs.
fn render_matches<'a>(
	files: impl Iterator<Item = &'a File> + Clone,
	file_count: usize,
	cwd: Option<&Path>,
) -> Option<Node> {
	if file_count == 0 {
		return None;
	}
	// A lone file's section head already says how many matches it holds.
	let mut c = Vec::new();
	if file_count > 1 {
		let total: usize = files.clone().map(|f| f.matches).sum();
		c.push(build::text(vec![build::span(tally(total, file_count), "muted")]));
	}
	let mut budget = MAX_ROWS;
	let mut hidden = 0;
	for file in files {
		let shown: usize = file.runs.iter().map(|r| r.text.len()).sum();
		if budget == 0 {
			hidden += shown;
			continue;
		}
		c.push(section(file, cwd, &mut budget, &mut hidden));
	}
	if hidden > 0 {
		c.push(build::overflow(hidden));
	}
	Some(build::col(c))
}

/// One file's section: path and match count in the head, code runs separated by
/// `⋯` rules.
fn section(file: &File, cwd: Option<&Path>, budget: &mut usize, hidden: &mut usize) -> Node {
	let lang = build::lang_of(&file.path);
	let lang = Some(lang.as_str());
	let mut body = Vec::new();
	for run in &file.runs {
		if *budget == 0 {
			*hidden += run.text.len();
			continue;
		}
		if !body.is_empty() {
			body.push(build::rule(vec![build::span("⋯", "muted")]));
		}
		let take = run.text.len().min(*budget);
		*hidden += run.text.len() - take;
		*budget -= take;
		let base = run.start.unwrap_or(1);
		let marks: Vec<_> = run
			.marks
			.iter()
			.filter(|(m, _)| ((m - base) as usize) < take)
			.map(|(m, ranges)| {
				let ranges: Vec<[usize; 2]> = ranges.iter().map(|r| [r.start, r.end]).collect();
				json!({"line": m, "tone": "accent", "ranges": ranges})
			})
			.collect();
		body.push(
			build::code(run.text[..take].join("\n"), lang, Some(base))
				.prop("numbers", run.start.is_some())
				.prop("marks", marks),
		);
	}
	let count = if file.matches == 1 {
		"1 match".to_owned()
	} else {
		format!("{} matches", file.matches)
	};
	build::section(
		vec![build::path(file.path.as_str(), cwd), build::span(format!("  {count}"), "muted")],
		body,
	)
	.prop("collapsible", true)
	.key(file.path.clone())
}

#[cfg(test)]
mod tests {
	use std::path::Path;

	use serde_json::Value;
	use stencil_term::{Invocation, Lenses};

	use super::{Search, mode};
	use crate::{
		Command, Registry,
		build::Node,
		collect::Incremental,
		testing::{find, recognize, view},
	};

	/// The final view of `line` fed `ansi`.
	fn run(line: &str, ansi: &str, status: i32) -> Node {
		let lens = Registry::default()
			.open(&Invocation { line, typed: line, cwd: Some(std::path::Path::new("/tmp")) })
			.expect("recognized");
		view(lens, ansi, status).expect("a view")
	}

	/// Concatenated span texts of a section's head.
	fn head(section: &Value) -> String {
		section["p"]["head"]
			.as_array()
			.unwrap()
			.iter()
			.map(|s| s["t"].as_str().unwrap())
			.collect()
	}

	fn summary(node: &Value) -> String {
		find(node, "text")[0]["p"]["spans"][0]["t"]
			.as_str()
			.unwrap()
			.to_owned()
	}

	/// `(start, text, marked lines)` of every code node.
	fn codes(node: &Value) -> Vec<(u64, String, Vec<u64>)> {
		find(node, "code")
			.into_iter()
			.map(|c| {
				let p = &c["p"];
				let marks = p["marks"]
					.as_array()
					.unwrap()
					.iter()
					.map(|m| m["line"].as_u64().unwrap())
					.collect();
				(p["start"].as_u64().unwrap_or(1), p["text"].as_str().unwrap().to_owned(), marks)
			})
			.collect()
	}

	#[test]
	fn rg_heading_groups_runs_and_counts_styled_matches() {
		let v = run(
			"rg -C1 'pub struct|pub use' crates/term/src",
			include_str!("../tests/fixtures/search/rg_heading.txt"),
			0,
		);
		let sections = find(&v, "section");
		assert_eq!(sections.len(), 2);
		assert_eq!(head(sections[0]), "crates/term/src/cell.rs  2 matches");
		// Line 41 highlights `pub use` and the `pub` of `pty`.
		assert_eq!(head(sections[1]), "crates/term/src/lib.rs  2 matches");
		assert_eq!(summary(&v), "4 matches in 2 files");
		let c = codes(&v);
		assert_eq!(c.len(), 3);
		assert_eq!(c[0].0, 111);
		assert_eq!(c[0].2, vec![112]);
		assert!(c[0].1.starts_with("#[derive"));
		assert_eq!((c[1].0, c[1].2.clone()), (136, vec![137]));
		// Context line 138 is empty: `split`, not `lines`, which drops a trailing
		// empty line.
		assert_eq!(c[1].1.split('\n').count(), 3);
		assert_eq!((c[2].0, c[2].2.clone()), (40, vec![41]));
		assert_eq!(find(&v, "rule").len(), 1);
	}

	#[test]
	fn rg_no_heading_splits_dashed_paths_and_non_contiguous_lines() {
		let v = run(
			"rg --no-heading 'pub enum' crates/term/src",
			include_str!("../tests/fixtures/search/rg_no_heading.txt"),
			0,
		);
		let sections = find(&v, "section");
		assert_eq!(sections.len(), 2);
		assert_eq!(head(sections[1]), "crates/term/src/cell-x.rs  1 match");
		let c = codes(&v);
		assert_eq!(c.iter().map(|c| c.0).collect::<Vec<_>>(), vec![11, 82, 9]);
		assert_eq!(c[2].1, "// context\npub enum ColorSpace {");
		assert_eq!(c[2].2, vec![10]);
	}

	#[test]
	fn grep_rn_reads_grep_colors() {
		let v = run(
			"grep -rn Surface crates/term/src/surface",
			include_str!("../tests/fixtures/search/grep_rn.txt"),
			0,
		);
		assert_eq!(summary(&v), "3 matches in 2 files");
		let c = codes(&v);
		assert_eq!((c[0].0, c[0].2.clone()), (3, vec![3, 4]));
		assert_eq!(c[0].1, "use crate::SurfaceEnv;\npub struct Surface {");
	}

	#[test]
	fn uncolored_grep_context_uses_separators() {
		let v = run(
			"grep -rn -C1 'let x' src",
			include_str!("../tests/fixtures/search/grep_plain_context.txt"),
			0,
		);
		assert_eq!(summary(&v), "3 matches in 2 files");
		let c = codes(&v);
		assert_eq!(c.len(), 3);
		assert_eq!((c[0].0, c[0].2.clone()), (1, vec![2]));
		assert_eq!(c[0].1.lines().count(), 3);
		assert_eq!((c[1].0, c[1].2.clone()), (9, vec![9]));
	}

	#[test]
	fn uncolored_output_marks_pattern_matches() {
		let ranges = |v: &Node| -> Vec<Value> {
			find(v, "code")[0]["p"]["marks"]
				.as_array()
				.unwrap()
				.iter()
				.map(|m| m["ranges"].clone())
				.collect()
		};
		let v = run(
			"grep -rn -C1 'let x' src",
			include_str!("../tests/fixtures/search/grep_plain_context.txt"),
			0,
		);
		let text = find(&v, "code")[0]["p"]["text"]
			.as_str()
			.unwrap()
			.lines()
			.nth(1)
			.unwrap()
			.to_owned();
		let r = &ranges(&v)[0][0];
		let (s, e) = (r[0].as_u64().unwrap() as usize, r[1].as_u64().unwrap() as usize);
		assert_eq!(&text[s..e], "let x");
		// Case, fixed strings and an uncompilable pattern.
		let v = run(
			"grep -rniF -C1 'LET X' src",
			include_str!("../tests/fixtures/search/grep_plain_context.txt"),
			0,
		);
		assert_eq!(ranges(&v)[0][0], serde_json::json!([s, e]));
		let v = run(
			"grep -rn -C1 '(let x' src",
			include_str!("../tests/fixtures/search/grep_plain_context.txt"),
			0,
		);
		assert_eq!(ranges(&v)[0], serde_json::json!([]));
	}

	#[test]
	fn single_file_grep_uses_the_file_argument() {
		let v = run(
			"grep -n 'let' src/main.rs",
			include_str!("../tests/fixtures/search/grep_single.txt"),
			0,
		);
		assert_eq!(head(find(&v, "section")[0]), "src/main.rs  2 matches");
		assert_eq!(codes(&v)[0].0, 12);
	}

	#[test]
	fn vimgrep_drops_columns() {
		let v = run("rg --vimgrep foo", include_str!("../tests/fixtures/search/vimgrep.txt"), 0);
		let c = codes(&v);
		assert_eq!(c.len(), 2);
		assert_eq!(c[0].1, "let foo = 1;");
	}

	#[test]
	fn git_grep() {
		let v = run(
			"git grep -n Screen -- crates/term/src/lib.rs",
			include_str!("../tests/fixtures/search/git_grep.txt"),
			0,
		);
		let c = codes(&v);
		assert_eq!(c[0].0, 67);
		assert!(c[0].1.trim_start().starts_with("Screen, SelectionMode,"));
	}

	#[test]
	fn files_mode_lists_paths() {
		let v = run("rg -l 'pub enum'", include_str!("../tests/fixtures/search/rg_l.txt"), 0);
		assert_eq!(find(&v, "list").len(), 1);
		assert_eq!(summary(&v), "2 files");
	}

	#[test]
	fn count_mode_tables_counts() {
		let v = run("rg -c 'pub '", include_str!("../tests/fixtures/search/rg_c.txt"), 0);
		assert_eq!(find(&v, "table").len(), 1);
		assert_eq!(summary(&v), "61 matches in 2 files");
	}

	#[test]
	fn no_matches_shows_a_note_but_errors_stay_raw() {
		let lens = Registry::default()
			.open(&Invocation { line: "rg nope", typed: "rg nope", cwd: None })
			.unwrap();
		assert_eq!(summary(&view(lens, "", 1).unwrap()), "No matches");
		let lens = Registry::default()
			.open(&Invocation { line: "rg nope x", typed: "rg nope x", cwd: None })
			.unwrap();
		assert!(view(lens, "rg: x: No such file or directory (os error 2)\n", 2).is_none());
	}

	#[test]
	fn recognizes_and_declines() {
		assert_eq!(recognize("rg foo").as_deref(), Some("search.grep"));
		assert_eq!(recognize("grep -rn foo .").as_deref(), Some("search.grep"));
		assert_eq!(recognize("egrep foo a b").as_deref(), Some("search.grep"));
		assert_eq!(recognize("git -C x grep -n foo").as_deref(), Some("search.grep"));
		assert_eq!(recognize("ag foo").as_deref(), Some("search.grep"));
		assert_eq!(recognize("rg --json foo").as_deref(), None);
		assert_eq!(recognize("rg -o foo").as_deref(), None);
		assert_eq!(recognize("grep -Z -r foo .").as_deref(), None);
		assert_eq!(recognize("rg --null foo").as_deref(), None);
		assert_eq!(recognize("grep -q foo x").as_deref(), None);
	}
	#[test]
	fn streaming_matches_batch_and_parses_each_line_once() {
		let cases = [
			("rg -C 1 'pub '", include_str!("../tests/fixtures/search/rg_heading.txt")),
			("rg -l 'pub enum'", include_str!("../tests/fixtures/search/rg_l.txt")),
			("rg -c 'pub '", include_str!("../tests/fixtures/search/rg_c.txt")),
			("grep -rn 'pub '", include_str!("../tests/fixtures/search/grep_rn.txt")),
		];
		for (line, fixture) in cases {
			let all = crate::testing::lines(fixture);
			let batch = run(line, fixture, 0);
			let mut lens = Registry::default()
				.open(&Invocation { line, typed: line, cwd: Some(Path::new("/tmp")) })
				.expect("recognized");
			for (i, l) in all.iter().enumerate() {
				lens.line(l);
				let tail = all[i + 1..(i + 3).min(all.len())].to_vec();
				lens.tail(tail);
				let _ = lens.view();
			}
			lens.finish(0);
			assert_eq!(lens.view().expect("streamed view"), batch, "{line}");
		}

		// Verify Search parses every committed line once across repeated live
		// ticks.
		let cmd = Command::parse(&Invocation {
			line:  "rg -C 1 'pub '",
			typed: "rg -C 1 'pub '",
			cwd:   Some(Path::new("/tmp")),
		})
		.expect("cmd");
		let mut state = Search::new(mode(&cmd).expect("mode"), "rg: ".into(), None);
		let all = crate::testing::lines(include_str!("../tests/fixtures/search/rg_heading.txt"));
		for (i, l) in all.iter().enumerate() {
			state.push(l);
			let _ = state.view(&all[i + 1..(i + 3).min(all.len())], None);
		}
		assert_eq!(state.parsed_lines, all.len());
	}
}
