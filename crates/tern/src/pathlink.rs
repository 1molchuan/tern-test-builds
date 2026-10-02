//! File paths in terminal output: the grammar that finds the path under a
//! cell ([`at`]), where it points ([`resolve`]) and whether it exists
//! ([`Exists`], read off the UI thread).
//!
//! The grammar works on one row's characters. A path is a run of
//! characters up to whitespace, quotes, the brackets paths seldom hold
//! (`()`, `{}`, `<>`), the separators tool output puts around paths (`|`,
//! `,`, `;`, `=`), box drawing and icon glyphs. Trailing sentence
//! punctuation and unbalanced `[`/`]` are not part of it. A position may
//! follow: `:line`, `:line:col` (the first such group, so grep's
//! `path:line:text` works), `(line)` / `(line,col)` (`MSBuild`, `tsc`) or
//! Python's `", line N"`. Numbers (`12:30:45`), flags (`-v`) and URLs are
//! not paths.
//!
//! Existence is one worker thread's job: the view asks for resolved paths
//! and the answers come back through [`Exists::poll`] on the window's wake;
//! the UI thread never touches the disk. A browser tab has no disk to ask.

use std::{
	collections::{HashMap, HashSet},
	ops::Range,
	path::{Component, Path, PathBuf},
};

#[cfg(not(target_arch = "wasm32"))]
use kanal::{Receiver, Sender};
#[cfg(not(target_arch = "wasm32"))]
use stencil_window::Wake;

/// A path found in a row: character ranges into the row's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
	/// What the link covers: the path and a position written with it.
	pub span: Range<usize>,
	/// The path itself.
	pub path: Range<usize>,
	/// The line it names (1-based).
	pub line: Option<u32>,
	/// The column on that line (1-based).
	pub col:  Option<u32>,
}

/// Longest path considered, in characters.
const MAX_PATH: usize = 4096;
/// How far left of the pointer a `(line,col)` suffix is looked through.
const SUFFIX_REACH: usize = 16;

/// Whether `c` ends a path.
fn breaks(c: char) -> bool {
	c.is_whitespace()
		|| c.is_control()
		|| matches!(c, '"' | '\'' | '`' | '(' | ')' | '{' | '}' | '<' | '>' | '|' | ',' | ';' | '=')
		// Box drawing and block elements (tables, tree views, gutters).
		|| ('\u{2500}'..='\u{259F}').contains(&c)
		// Private use: icon font glyphs (`eza --icons`, prompts).
		|| ('\u{E000}'..='\u{F8FF}').contains(&c)
}

/// The path under character `i` of `text` (a row), when there is one.
pub fn at(text: &[char], i: usize) -> Option<Found> {
	let &c = text.get(i)?;
	if !breaks(c)
		&& let Some(found) = link(text, token(text, i))
		&& found.span.contains(&i)
	{
		return Some(found);
	}
	// On a `(line,col)` suffix: the path before its `(`.
	let floor = i.saturating_sub(SUFFIX_REACH);
	let mut p = i;
	while p > floor && text[p] != '(' && matches!(text[p], '0'..='9' | ',' | ' ' | ')') {
		p -= 1;
	}
	if text[p] != '(' || p == 0 || breaks(text[p - 1]) {
		return None;
	}
	link(text, token(text, p - 1)).filter(|found| found.span.contains(&i))
}

/// The run of path characters around `i`.
fn token(text: &[char], i: usize) -> Range<usize> {
	let start = text[..i]
		.iter()
		.rposition(|&c| breaks(c))
		.map_or(0, |b| b + 1);
	let end = text[i..]
		.iter()
		.position(|&c| breaks(c))
		.map_or(text.len(), |b| i + b);
	start..end
}

/// The path token `t` of `text` holds, with its position.
fn link(text: &[char], t: Range<usize>) -> Option<Found> {
	let (s, e) = trim(text, t.start, t.end)?;
	let (path_end, span_end, line, col) = colon_position(text, s, e).unwrap_or_else(|| {
		let (line, col, end) = after(text, e).unwrap_or((None, None, e));
		(e, end, line, col)
	});
	let path = &text[s..path_end];
	let plausible = path.len() <= MAX_PATH
		&& path.first() != Some(&'-')
		&& path.iter().any(|c| c.is_alphanumeric())
		&& path
			.iter()
			.any(|c| !matches!(c, '0'..='9' | '.' | ':' | '-' | '+' | '%'))
		&& !path.windows(3).any(|w| w == [':', '/', '/']);
	plausible.then_some(Found { span: s..span_end, path: s..path_end, line, col })
}

/// `s..e` without trailing punctuation or unbalanced brackets; `None` when
/// nothing is left.
fn trim(text: &[char], mut s: usize, mut e: usize) -> Option<(usize, usize)> {
	loop {
		if s >= e {
			return None;
		}
		let t = &text[s..e];
		let opens = t.iter().filter(|&&c| c == '[').count();
		let closes = t.iter().filter(|&&c| c == ']').count();
		match (text[s], text[e - 1]) {
			(_, '.' | ',' | ':' | ';' | '!' | '?') => e -= 1,
			// `[path:4]`: a note's brackets around the path.
			('[', ']') if e - s > 2 => {
				s += 1;
				e -= 1;
			},
			(_, ']') if closes > opens => e -= 1,
			('[', _) if opens > closes => s += 1,
			_ => return Some((s, e)),
		}
	}
}

/// The first `:line[:col]` group in `s..e` that ends the token or is
/// followed by `:` (grep's `path:line:text`): where the path ends, where the
/// link ends, the line and the column.
fn colon_position(
	text: &[char],
	s: usize,
	e: usize,
) -> Option<(usize, usize, Option<u32>, Option<u32>)> {
	let ends = |k: usize| k == e || text[k] == ':';
	(s + 1..e).filter(|&j| text[j] == ':').find_map(|j| {
		let k = digits(text, j + 1, e);
		if k == j + 1 || !ends(k) {
			return None;
		}
		let line = number(&text[j + 1..k])?;
		let m = if k < e { digits(text, k + 1, e) } else { k };
		let col = (m > k + 1 && ends(m))
			.then(|| number(&text[k + 1..m]))
			.flatten();
		Some((j, if col.is_some() { m } else { k }, Some(line), col))
	})
}

/// A position written right after a path ending at `e`: `(line)`,
/// `(line,col)`, `(line, col)` or Python's `", line N"`; the line, the
/// column and where the link ends.
fn after(text: &[char], e: usize) -> Option<(Option<u32>, Option<u32>, usize)> {
	match text.get(e)? {
		'(' => {
			let k = digits(text, e + 1, text.len());
			let line = number(&text[e + 1..k])?;
			match text.get(k)? {
				')' => Some((Some(line), None, k + 1)),
				',' => {
					let from = k + 1 + usize::from(text.get(k + 1) == Some(&' '));
					let m = digits(text, from, text.len());
					let col = number(&text[from..m])?;
					(text.get(m) == Some(&')')).then_some((Some(line), Some(col), m + 1))
				},
				_ => None,
			}
		},
		'"' => {
			const LINE: &[char] = &[',', ' ', 'l', 'i', 'n', 'e', ' '];
			let from = e + 1 + LINE.len();
			if text.get(e + 1..from)? != LINE {
				return None;
			}
			let k = digits(text, from, text.len());
			Some((Some(number(&text[from..k])?), None, e))
		},
		_ => None,
	}
}

/// Where the ASCII digits from `from` (before `end`) stop.
fn digits(text: &[char], from: usize, end: usize) -> usize {
	text[from..end]
		.iter()
		.position(|c| !c.is_ascii_digit())
		.map_or(end, |n| from + n)
}

/// `digits` as a number; `None` when empty, zero-led beyond one digit
/// (`007`: not a line) or too big.
fn number(digits: &[char]) -> Option<u32> {
	if digits.is_empty() || (digits.len() > 1 && digits[0] == '0') {
		return None;
	}
	digits
		.iter()
		.try_fold(0u32, |n, c| n.checked_mul(10)?.checked_add(c.to_digit(10)?))
}

/// Writes where `path` (as written) points into `into`: `~` is `home`, a
/// relative path is under `cwd`; `.` and `..` are folded lexically (as
/// editors and terminals do).
pub fn resolve(into: &mut PathBuf, path: &str, cwd: &Path, home: &Path) {
	into.as_mut_os_string().clear();
	let rest = if path == "~" {
		into.push(home);
		""
	} else if let Some(rest) = path.strip_prefix("~/") {
		into.push(home);
		rest
	} else {
		if Path::new(path).is_relative() {
			into.push(cwd);
		}
		path
	};
	for part in Path::new(rest).components() {
		match part {
			Component::CurDir => {},
			Component::ParentDir => {
				into.pop();
			},
			other => into.push(other),
		}
	}
}

/// The path and position a link target names when it is a path rather than a
/// URL.
///
/// The path is as written, `%XX`-decoded: an OSC 8 or Markdown link such as
/// `./README.md`, `../b.md#L3`, `docs/x.md:12`, `~/notes.md` or
/// `C:\x\y.md`. `None` for a target with a URL scheme (`https:`, `file:`,
/// `mailto:`), an in-document `#anchor` or nothing; resolve the path with
/// [`resolve`].
pub fn linked(target: &str) -> Option<(String, Option<u32>, Option<u32>)> {
	if target.is_empty() || target.starts_with('#') || stencil_editor::file::has_scheme(target) {
		return None;
	}
	let (path, line, col) = stencil_editor::file::path_link(target);
	(!path.is_empty()).then_some((path, line, col))
}

/// What a path names on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
	/// A file (or anything not a directory).
	File,
	/// A directory.
	Dir,
	/// Nothing (or nothing readable).
	Missing,
}

/// Past this many remembered answers, all are forgotten.
#[cfg(not(target_arch = "wasm32"))]
const KEEP: usize = 256;

/// Whether paths exist: the answers so far and the line to the worker.
#[derive(Default)]
pub struct Exists {
	/// Answers, by resolved path.
	known: HashMap<PathBuf, Kind>,
	/// Paths asked and not answered yet.
	asked: HashSet<PathBuf>,
	/// Questions to the worker, once it runs.
	#[cfg(not(target_arch = "wasm32"))]
	tx:    Option<Sender<PathBuf>>,
	/// Its answers.
	#[cfg(not(target_arch = "wasm32"))]
	rx:    Option<Receiver<(PathBuf, Kind)>>,
}

impl Exists {
	/// Starts the worker (once); `wake` wakes the window when answers
	/// arrive.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn start(&mut self, wake: Wake) {
		if self.tx.is_some() {
			return;
		}
		let (tx, asks) = kanal::unbounded();
		let (answers, rx) = kanal::unbounded();
		let spawned = std::thread::Builder::new()
			.name(String::from("tern-links"))
			.spawn(move || work(&asks, &answers, &wake));
		match spawned {
			Ok(_) => {
				self.tx = Some(tx);
				self.rx = Some(rx);
			},
			Err(error) => tracing::error!(error = %error, "cannot start path link worker"),
		}
	}

	/// Whether the worker runs.
	#[cfg(not(target_arch = "wasm32"))]
	pub const fn started(&self) -> bool {
		self.tx.is_some()
	}

	/// What `path` is, when known.
	pub fn get(&self, path: &Path) -> Option<Kind> {
		self.known.get(path).copied()
	}

	/// Asks about `path` unless it is known or asked already.
	pub fn ask(&mut self, path: &Path) {
		if self.known.contains_key(path) || self.asked.contains(path) {
			return;
		}
		#[cfg(not(target_arch = "wasm32"))]
		if let Some(tx) = &self.tx
			&& tx.send(path.to_path_buf()).is_ok()
		{
			self.asked.insert(path.to_path_buf());
		}
	}

	/// Forgets the answers (a new hover asks afresh; questions in flight
	/// still land).
	pub fn forget(&mut self) {
		self.known.clear();
	}

	/// Takes the worker's answers; true when any arrived.
	pub fn poll(&mut self) -> bool {
		#[cfg(not(target_arch = "wasm32"))]
		if let Some(rx) = &self.rx {
			let mut any = false;
			while let Ok(Some((path, kind))) = rx.try_recv() {
				if self.known.len() >= KEEP {
					self.known.clear();
				}
				self.asked.remove(&path);
				self.known.insert(path, kind);
				any = true;
			}
			return any;
		}
		false
	}
}

/// The worker: answers each path asked, a batch at a time, waking the
/// window after each batch; stops when the view goes.
#[cfg(not(target_arch = "wasm32"))]
fn work(asks: &Receiver<PathBuf>, answers: &Sender<(PathBuf, Kind)>, wake: &Wake) {
	while let Ok(first) = asks.recv() {
		let mut batch = vec![first];
		while let Ok(Some(path)) = asks.try_recv() {
			batch.push(path);
		}
		let _span = tracing::trace_span!("path_link_batch", count = batch.len()).entered();
		for path in batch {
			let kind = match std::fs::metadata(&path) {
				Ok(meta) if meta.is_dir() => Kind::Dir,
				Ok(_) => Kind::File,
				Err(_) => Kind::Missing,
			};
			if answers.send((path, kind)).is_err() {
				return;
			}
		}
		wake();
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The link under the first character of `marker` in `line`, as `span
	/// | path | line:col` (`-` for no position), or `none`.
	fn find(line: &str, marker: &str) -> String {
		let text: Vec<char> = line.chars().collect();
		let byte = line.find(marker).expect("the marker is in the line");
		let Some(found) = at(&text, line[..byte].chars().count()) else {
			return String::from("none");
		};
		let s = |r: Range<usize>| text[r].iter().collect::<String>();
		let n = |v: Option<u32>| v.map_or_else(|| String::from("-"), |v| v.to_string());
		format!("{} | {} | {}:{}", s(found.span), s(found.path), n(found.line), n(found.col))
	}

	#[test]
	fn compiler_and_grep_positions_are_parsed() {
		assert_eq!(find("  --> src/main.rs:10:5", "main"), "src/main.rs:10:5 | src/main.rs | 10:5");
		assert_eq!(
			find("src/lib.rs:42:7: error: nope", "lib"),
			"src/lib.rs:42:7 | src/lib.rs | 42:7"
		);
		// grep -n: the text after the line is not part of the link.
		assert_eq!(find("src/lib.rs:42:fn main() {", "42"), "src/lib.rs:42 | src/lib.rs | 42:-");
		assert_eq!(find("src/lib.rs:42:fn main() {", "fn"), "none");
		assert_eq!(find("see a.rs:3", "a.rs"), "a.rs:3 | a.rs | 3:-");
	}

	#[test]
	fn parenthesised_and_python_positions_are_parsed() {
		assert_eq!(find("src/a.ts(12,5): error TS2322", "a.ts"), "src/a.ts(12,5) | src/a.ts | 12:5");
		// The pointer on the suffix still finds the path.
		assert_eq!(find("src/a.ts(12, 5): error", "5)"), "src/a.ts(12, 5) | src/a.ts | 12:5");
		assert_eq!(find("x/b.cs(7): warning", "b.cs"), "x/b.cs(7) | x/b.cs | 7:-");
		assert_eq!(
			find(r#"  File "/tmp/x.py", line 7, in <module>"#, "x.py"),
			"/tmp/x.py | /tmp/x.py | 7:-"
		);
		// Not a position: the path alone.
		assert_eq!(find("call(a.rs)", "a.rs"), "a.rs | a.rs | -:-");
	}

	#[test]
	fn boundaries_and_trailing_punctuation_are_not_the_path() {
		assert_eq!(find("see ./docs/a.md.", "docs"), "./docs/a.md | ./docs/a.md | -:-");
		assert_eq!(find("at f (../x/y.js:3:9)", "y.js"), "../x/y.js:3:9 | ../x/y.js | 3:9");
		assert_eq!(find(r#"open "~/notes.txt","#, "notes"), "~/notes.txt | ~/notes.txt | -:-");
		assert_eq!(find("│src/x.rs│", "src"), "src/x.rs | src/x.rs | -:-");
		assert_eq!(find("wrote src/x.rs: 3 lines", "x.rs"), "src/x.rs | src/x.rs | -:-");
		assert_eq!(find("[src/x.rs:4]", "x.rs"), "src/x.rs:4 | src/x.rs | 4:-");
		// Brackets inside a path stay (route folders).
		assert_eq!(
			find("app/[slug]/page.tsx", "page"),
			"app/[slug]/page.tsx | app/[slug]/page.tsx | -:-"
		);
		assert_eq!(find("--path=conf/a.toml", "conf"), "conf/a.toml | conf/a.toml | -:-");
		assert_eq!(find("a b", " "), "none");
	}

	#[test]
	fn numbers_flags_and_urls_are_not_paths() {
		assert_eq!(find("at 12:30:45 done", "12"), "none");
		assert_eq!(find("v 1.2.3", "1.2"), "none");
		assert_eq!(find("ls -la", "-la"), "none");
		assert_eq!(find("see https://example.com/a.rs", "example"), "none");
		// A zero-led or oversized number is no line: the path takes it.
		assert_eq!(find("a.rs:007", "a.rs"), "a.rs:007 | a.rs:007 | -:-");
		assert_eq!(find("a.rs:99999999999", "a.rs"), "a.rs:99999999999 | a.rs:99999999999 | -:-");
	}

	#[test]
	fn paths_resolve_against_the_directory_and_home() {
		let (cwd, home) = (Path::new("/w/proj"), Path::new("/home/me"));
		let mut out = PathBuf::from("stale");
		resolve(&mut out, "src/../lib/./a.rs", cwd, home);
		assert_eq!(out, Path::new("/w/proj/lib/a.rs"));
		resolve(&mut out, "~/notes.txt", cwd, home);
		assert_eq!(out, Path::new("/home/me/notes.txt"));
		resolve(&mut out, "~", cwd, home);
		assert_eq!(out, Path::new("/home/me"));
		resolve(&mut out, "/etc/hosts", cwd, home);
		assert_eq!(out, Path::new("/etc/hosts"));
		resolve(&mut out, "../../../x", cwd, home);
		assert_eq!(out, Path::new("/x"));
	}

	#[test]
	fn link_targets_without_a_scheme_are_paths() {
		let (cwd, home) = (Path::new("/w/proj"), Path::new("/home/me"));
		let at = |target: &str| {
			let (path, line, col) = linked(target)?;
			let mut out = PathBuf::new();
			resolve(&mut out, &path, cwd, home);
			Some((out, line, col))
		};
		assert_eq!(at("./a.md"), Some(("/w/proj/a.md".into(), None, None)));
		assert_eq!(at("../b.md#L3"), Some(("/w/b.md".into(), Some(3), None)));
		assert_eq!(at("docs/x.md:12"), Some(("/w/proj/docs/x.md".into(), Some(12), None)));
		assert_eq!(at("my%20docs/x.md"), Some(("/w/proj/my docs/x.md".into(), None, None)));
		assert_eq!(at("~/x"), Some(("/home/me/x".into(), None, None)));
		assert_eq!(at("/etc/hosts"), Some(("/etc/hosts".into(), None, None)));
		// A drive letter is a path (`C:/x` is not a URL scheme).
		assert_eq!(linked("C:/x/y.md"), Some(("C:/x/y.md".into(), None, None)));
		assert_eq!(linked("C:\\x\\y.md"), Some(("C:\\x\\y.md".into(), None, None)));
		// URLs and in-document anchors are not.
		for url in ["https://stencil.so/a", "mailto:a@b.c", "file:///a.md", "#heading", ""] {
			assert_eq!(linked(url), None, "{url}");
		}
	}
}
