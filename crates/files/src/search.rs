//! Project search: the lines of the files under a root that hold a piece of
//! text.
//!
//! [`run`] walks the root as the filter's index does ([`crate::index::build`]:
//! in parallel; `.git`, dotfiles and what git ignores left out; symlinks
//! listed, never descended) and reads the files it finds on the shared pool
//! while the walk goes on, handing over the files with matching lines as
//! they come. Files larger than [`MAX_FILE`] and binary ones (a NUL in their
//! first 8 KiB) are skipped. A query with an uppercase letter matches its
//! case exactly; otherwise ASCII letters match either case (smart case).
//! [`project_root`] is the folder a search covers for a working directory.
//!
//! The results ([`File`], [`Line`]) build on every target: a browser client
//! shows a remote host's.

use std::ops::Range;

/// The most lines one search reports.
pub const MAX_LINES: usize = 1000;
/// The most lines reported for one file.
pub const MAX_FILE_LINES: usize = 100;
/// Files larger than this (bytes) are not read.
pub const MAX_FILE: u64 = 1 << 20;
/// The most paths a search walks.
pub const MAX_PATHS: usize = 200_000;

/// A file with lines that matched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
	/// Its path below the searched root, `/`-separated.
	pub path:  String,
	/// The lines that matched, in order (at most [`MAX_FILE_LINES`]).
	pub lines: Vec<Line>,
}

/// A line that matched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
	/// Its number (1-based).
	pub number: u32,
	/// The first match's column (1-based, in characters).
	pub column: u32,
	/// Its text without leading whitespace, cut around the first match when
	/// long (invalid UTF-8 replaced).
	pub text:   String,
	/// The matches in `text`, as byte ranges.
	pub ranges: Vec<Range<u32>>,
}

/// How a search ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
	/// Every file was searched.
	Done,
	/// A bound was reached ([`MAX_LINES`], [`MAX_PATHS`]): the results are
	/// the first ones found.
	Capped,
	/// The cancel flag was raised.
	Canceled,
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::{project_root, run};

#[cfg(not(target_arch = "wasm32"))]
mod native {
	use std::{
		io::{self, Read},
		ops::Range,
		path::{Path, PathBuf},
		sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
	};

	use memchr::memmem::Finder;
	use parking_lot::Mutex;
	use stencil_thread::Qos;
	use stencil_vcs::Repo;

	use super::{End, File, Line, MAX_FILE, MAX_FILE_LINES, MAX_LINES, MAX_PATHS};
	use crate::{
		index::{self, BuildEnd, Ignore, IgnoreFactory, PathIndex, WalkOpts},
		proto::{join, rel_of},
	};

	/// A file with a NUL in its first this many bytes is binary.
	const SNIFF: usize = 8192;
	/// A preview keeps at most this many bytes of a long line.
	const PREVIEW: usize = 200;
	/// How far before its first match a cut preview starts, in bytes.
	const LEAD: usize = 40;
	/// Files one pool job reads.
	const JOB_FILES: usize = 32;

	/// The folder a search from `dir` covers: the root of the repository
	/// holding it (git or Jujutsu), else `dir` itself.
	pub fn project_root(dir: &Path) -> PathBuf {
		match stencil_vcs::detect(dir) {
			Ok(Some(Repo::Git(git))) => git.root().to_path_buf(),
			Ok(Some(Repo::Jj(jj))) => jj.root().to_path_buf(),
			_ => dir.to_path_buf(),
		}
	}

	/// Searches the files under `root` for `query`.
	///
	/// See the [module docs](super). Hands each batch of files with matching
	/// lines to `found` as the walk goes, in Files' order within a batch.
	/// Raising `cancel` stops it soon after. An empty query finds nothing.
	///
	/// # Errors
	/// When `root` can't be listed.
	pub fn run(
		root: &Path,
		query: &str,
		cancel: &AtomicBool,
		found: &mut dyn FnMut(Vec<File>),
	) -> io::Result<End> {
		let _span = tracing::debug_span!("project_search", root = %root.display()).entered();
		if query.is_empty() {
			drop(std::fs::read_dir(root)?);
			return Ok(End::Done);
		}
		let exact = query.chars().any(char::is_uppercase);
		let needle = if exact {
			query.as_bytes().to_vec()
		} else {
			query.as_bytes().to_ascii_lowercase()
		};
		let finder = Finder::new(&needle);
		let repo = repo_of(root);
		let excluding = move || -> Ignore {
			let Some((mut excludes, prefix)) = repo
				.as_ref()
				.and_then(|(git, prefix)| Some((git.excludes().ok()?, prefix.clone())))
			else {
				return Box::new(|_: &[u8], _: bool| false);
			};
			let mut path = Vec::new();
			Box::new(move |rel: &[u8], is_dir: bool| {
				path.clear();
				path.extend_from_slice(&prefix);
				path.extend_from_slice(rel);
				excludes.is_ignored(&path, is_dir)
			})
		};
		let ignore: &IgnoreFactory = &excluding;
		let stop = AtomicBool::new(false);
		let read = Reads { root, finder: &finder, fold: !exact, cancel, stop: &stop };
		let mut searched = 0;
		let mut reported = 0;
		let mut capped = false;
		let opts =
			WalkOpts { hidden: false, search_ignored: false, cap: MAX_PATHS };
		let built = index::build(root, opts, Some(ignore), &stop, &mut |index: &PathIndex| {
			if cancel.load(Relaxed) {
				stop.store(true, Relaxed);
				return;
			}
			if stop.load(Relaxed) {
				return;
			}
			let paths: Vec<&[u8]> = (searched..index.len())
				.filter(|&i| !index.is_dir(i))
				.map(|i| index.path(i))
				.collect();
			searched = index.len();
			let mut files = Vec::new();
			for mut file in read.batch(&paths, reported) {
				let room = MAX_LINES - reported;
				file.lines.truncate(room);
				reported += file.lines.len();
				files.push(file);
				if reported == MAX_LINES {
					break;
				}
			}
			if reported == MAX_LINES {
				capped = true;
				stop.store(true, Relaxed);
			}
			if !files.is_empty() {
				found(files);
			}
		})?;
		Ok(if cancel.load(Relaxed) {
			End::Canceled
		} else if capped || built.end == BuildEnd::Capped {
			End::Capped
		} else {
			End::Done
		})
	}

	/// The git repository holding `root` and `root`'s path in it
	/// (`/`-terminated, empty at its top), for git's excludes.
	fn repo_of(root: &Path) -> Option<(std::sync::Arc<stencil_vcs::git::GitRepo>, Vec<u8>)> {
		let Ok(Some(Repo::Git(git))) = stencil_vcs::detect(root) else {
			return None;
		};
		let canonical = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
		let mut prefix =
			rel_of(git.root(), root).or_else(|| rel_of(&canonical(git.root()), &canonical(root)))?;
		if !prefix.is_empty() {
			prefix.push(b'/');
		}
		Some((git, prefix))
	}

	/// What reading files for one search shares.
	struct Reads<'a> {
		/// The searched root.
		root:   &'a Path,
		/// The query's matcher (over folded text with `fold`).
		finder: &'a Finder<'a>,
		/// ASCII letters match either case.
		fold:   bool,
		/// The caller's cancel flag.
		cancel: &'a AtomicBool,
		/// Raised at a bound or on cancel.
		stop:   &'a AtomicBool,
	}

	impl Reads<'_> {
		/// Reads `paths` (below the root) on the pool, `before` lines
		/// reported already: the ones with matching lines, in Files' order.
		fn batch(&self, paths: &[&[u8]], before: usize) -> Vec<File> {
			let found = Mutex::new(Vec::new());
			let lines = AtomicUsize::new(0);
			stencil_thread::pool(Qos::User).scope(|s| {
				for chunk in paths.chunks(JOB_FILES) {
					let (found, lines) = (&found, &lines);
					s.spawn(move |_| {
						let (mut bytes, mut folded) = (Vec::new(), Vec::new());
						for rel in chunk {
							if self.cancel.load(Relaxed)
								|| self.stop.load(Relaxed)
								|| before + lines.load(Relaxed) >= MAX_LINES
							{
								return;
							}
							if let Some(file) = self.file(rel, &mut bytes, &mut folded) {
								lines.fetch_add(file.lines.len(), Relaxed);
								found.lock().push(file);
							}
						}
					});
				}
			});
			let mut files = found.into_inner();
			files
				.sort_by(|a, b| crate::sort::order(false, a.path.as_bytes(), false, b.path.as_bytes()));
			files
		}

		/// File `rel`'s matching lines, `None` when it has none or is
		/// skipped (unreadable, too large, binary). `bytes` and `folded` are
		/// scratch.
		fn file(&self, rel: &[u8], bytes: &mut Vec<u8>, folded: &mut Vec<u8>) -> Option<File> {
			let file = std::fs::File::open(join(self.root, rel)).ok()?;
			let meta = file.metadata().ok()?;
			if !meta.is_file() || meta.len() > MAX_FILE {
				return None;
			}
			bytes.clear();
			file.take(MAX_FILE + 1).read_to_end(bytes).ok()?;
			let head = &bytes[..bytes.len().min(SNIFF)];
			if bytes.len() as u64 > MAX_FILE || memchr::memchr(0, head).is_some() {
				return None;
			}
			let hay = if self.fold {
				folded.clear();
				folded.extend(bytes.iter().map(u8::to_ascii_lowercase));
				&folded[..]
			} else {
				&bytes[..]
			};
			let lines = lines(&bytes[..], hay, self.finder);
			(!lines.is_empty())
				.then(|| File { path: String::from_utf8_lossy(rel).into_owned(), lines })
		}
	}

	/// The lines of `text` where `finder` matches `hay` (`text`, or `text`
	/// case-folded byte for byte), at most [`MAX_FILE_LINES`].
	fn lines(text: &[u8], hay: &[u8], finder: &Finder<'_>) -> Vec<Line> {
		let len = finder.needle().len();
		let mut out = Vec::new();
		// The line being gathered: its start, its end (before `\r\n` or
		// `\n`), where its `\n` is, its number and its matches.
		type OpenLine = (usize, usize, usize, u32, Vec<Range<usize>>);
		let mut open: Option<OpenLine> = None;
		let (mut number, mut counted) = (1_u32, 0_usize);
		for at in finder.find_iter(hay) {
			if let Some((start, end, newline, _, ranges)) = &mut open
				&& at < *newline
			{
				ranges.push(at.min(*end) - *start..(at + len).min(*end) - *start);
				continue;
			}
			if let Some((start, end, _, n, ranges)) = open.take() {
				out.push(line(&text[start..end], n, ranges));
				if out.len() == MAX_FILE_LINES {
					return out;
				}
			}
			number += memchr::memchr_iter(b'\n', &hay[counted..at]).count() as u32;
			counted = at;
			let start = memchr::memrchr(b'\n', &hay[..at]).map_or(0, |i| i + 1);
			let newline = memchr::memchr(b'\n', &hay[at..]).map_or(hay.len(), |i| at + i);
			let end = if newline > start && hay[newline - 1] == b'\r' {
				newline - 1
			} else {
				newline
			};
			let range = at.min(end) - start..(at + len).min(end) - start;
			open = Some((start, end, newline, number, vec![range]));
		}
		if let Some((start, end, _, n, ranges)) = open {
			out.push(line(&text[start..end], n, ranges));
		}
		out
	}

	/// Whether `b` starts a UTF-8 character (is no continuation byte).
	const fn starts_char(b: u8) -> bool {
		b & 0xc0 != 0x80
	}

	/// Line `number`, `bytes`, with its matches `ranges` (byte ranges into
	/// it, ascending), as a search reports it.
	fn line(bytes: &[u8], number: u32, mut ranges: Vec<Range<usize>>) -> Line {
		let first = ranges[0].start;
		let column = 1 + bytes[..first].iter().filter(|&&b| starts_char(b)).count() as u32;
		// Rust's ASCII whitespace excludes vertical tab.
		const WHITESPACE: xutf::UnitSet = xutf::UnitSet::new(b"\t\n\x0c\r ");
		let mut from = WHITESPACE
			.find_not::<xutf::Utf8>(bytes)
			.unwrap_or(bytes.len())
			.min(first);
		if bytes.len() - from > PREVIEW {
			from = from.max(first.saturating_sub(LEAD));
			while from < first && !starts_char(bytes[from]) {
				from += 1;
			}
		}
		let mut to = bytes.len().min(from + PREVIEW);
		while to > from && to < bytes.len() && !starts_char(bytes[to]) {
			to -= 1;
		}
		ranges.retain(|r| r.start < to);
		for r in &mut ranges {
			*r = r.start - from..r.end.min(to) - from;
		}
		let text = lossy(&bytes[from..to], &mut ranges);
		let ranges = ranges
			.into_iter()
			.map(|r| r.start as u32..r.end as u32)
			.collect();
		Line { number, column, text, ranges }
	}

	/// `bytes` as text, invalid UTF-8 replaced, `ranges` (byte ranges into
	/// `bytes`) moved to the same places in it.
	fn lossy(bytes: &[u8], ranges: &mut [Range<usize>]) -> String {
		if let Ok(text) = std::str::from_utf8(bytes) {
			return text.to_owned();
		}
		let mut text = String::with_capacity(bytes.len() + 2);
		let mut at = Vec::with_capacity(bytes.len() + 1);
		for chunk in bytes.utf8_chunks() {
			let valid = chunk.valid();
			at.extend((0..valid.len()).map(|i| text.len() + i));
			text.push_str(valid);
			if !chunk.invalid().is_empty() {
				at.extend(std::iter::repeat_n(text.len(), chunk.invalid().len()));
				text.push(char::REPLACEMENT_CHARACTER);
			}
		}
		at.push(text.len());
		for r in ranges {
			*r = at[r.start]..at[r.end];
		}
		text
	}

	#[cfg(test)]
	mod tests {
		use std::fs;

		use super::*;

		/// Every file `query` finds under `root`, and how the search ended.
		fn search(root: &Path, query: &str) -> (Vec<File>, End) {
			let mut files = Vec::new();
			let end =
				run(root, query, &AtomicBool::new(false), &mut |found: Vec<File>| files.extend(found))
					.expect("search");
			files.sort_by(|a, b| a.path.cmp(&b.path));
			(files, end)
		}

		/// The paths of `files`.
		fn paths(files: &[File]) -> Vec<&str> {
			files.iter().map(|f| f.path.as_str()).collect()
		}

		#[test]
		fn finds_lines_with_their_numbers_columns_and_matches() {
			let dir = tempfile::tempdir().expect("tempdir");
			fs::create_dir_all(dir.path().join("src")).expect("mkdir");
			let text = "fn main() {\n\tlet needle = 1;\n}\r\n// Needle, needle\r\nnone\n";
			fs::write(dir.path().join("src/a.rs"), text).expect("write");
			fs::write(dir.path().join("b.txt"), "no match here\n").expect("write");
			let (files, end) = search(dir.path(), "needle");
			assert_eq!(end, End::Done);
			assert_eq!(files, [File {
				path:  String::from("src/a.rs"),
				lines: vec![
					Line {
						number: 2,
						column: 6,
						text:   String::from("let needle = 1;"),
						ranges: vec![Range { start: 4, end: 10 }],
					},
					Line {
						number: 4,
						column: 4,
						text:   String::from("// Needle, needle"),
						ranges: vec![3..9, 11..17],
					},
				],
			}]);
			// An uppercase letter makes the case count.
			let (files, _) = search(dir.path(), "Needle");
			assert_eq!(files[0].lines.len(), 1);
			assert_eq!(files[0].lines[0].number, 4);
			assert_eq!(files[0].lines[0].ranges, [Range { start: 3, end: 9 }]);
		}

		#[test]
		fn preview_keeps_vertical_tab_but_trims_other_ascii_whitespace() {
			let hit = line(b" \t\x0c\r\x0bneedle", 1, vec![Range { start: 5, end: 11 }]);
			assert_eq!(hit.text, "\x0bneedle");
			assert_eq!(hit.ranges, [Range { start: 1, end: 7 }]);
		}

		#[test]
		fn long_lines_are_cut_around_the_match_on_character_boundaries() {
			let dir = tempfile::tempdir().expect("tempdir");
			let line = format!("{}needle{}\n", "é".repeat(150), "x".repeat(300));
			fs::write(dir.path().join("long.txt"), line).expect("write");
			let (files, _) = search(dir.path(), "needle");
			let hit = &files[0].lines[0];
			assert_eq!(hit.column, 151);
			assert!(hit.text.len() <= PREVIEW, "{}", hit.text.len());
			let r = hit.ranges[0].start as usize..hit.ranges[0].end as usize;
			assert_eq!(&hit.text[r], "needle");
			assert!(hit.text.starts_with('é'));
		}

		#[test]
		fn binary_large_hidden_and_git_ignored_files_are_skipped() {
			let dir = tempfile::tempdir().expect("tempdir");
			let root = dir.path();
			for folder in ["src", "target", ".hidden"] {
				fs::create_dir_all(root.join(folder)).expect("mkdir");
			}
			fs::write(root.join("src/kept.rs"), "needle\n").expect("write");
			fs::write(root.join("target/out.rs"), "needle\n").expect("write");
			fs::write(root.join("x.log"), "needle\n").expect("write");
			fs::write(root.join(".hidden/h.rs"), "needle\n").expect("write");
			fs::write(root.join("bin.dat"), b"needle\0\x01\x02").expect("write");
			let mut large = b"needle\n".repeat(1 + MAX_FILE as usize / 7);
			large.truncate(MAX_FILE as usize + 1);
			fs::write(root.join("large.txt"), large).expect("write");
			fs::write(root.join(".gitignore"), "target/\n*.log\n").expect("write");
			let (files, _) = search(root, "needle");
			assert_eq!(paths(&files), ["src/kept.rs", "target/out.rs", "x.log"]);
			let git = std::process::Command::new("git")
				.args(["init", "-q"])
				.current_dir(root)
				.status();
			assert!(git.expect("git").success());
			assert_eq!(project_root(&root.join("src")), project_root(root));
			let (files, end) = search(root, "needle");
			assert_eq!((paths(&files), end), (vec!["src/kept.rs"], End::Done));
			let (files, _) = search(&root.join("src"), "needle");
			assert_eq!(paths(&files), ["kept.rs"]);
		}

		#[test]
		fn a_search_stops_at_its_bounds_and_on_cancel() {
			let dir = tempfile::tempdir().expect("tempdir");
			fs::write(dir.path().join("many.txt"), "needle\n".repeat(MAX_FILE_LINES + 5))
				.expect("write");
			let (files, end) = search(dir.path(), "needle");
			assert_eq!((files[0].lines.len(), end), (MAX_FILE_LINES, End::Done));
			for n in 0..MAX_LINES / MAX_FILE_LINES {
				let text = "needle\n".repeat(MAX_FILE_LINES);
				fs::write(dir.path().join(format!("more{n}.txt")), text).expect("write");
			}
			let (files, end) = search(dir.path(), "needle");
			let lines: usize = files.iter().map(|f| f.lines.len()).sum();
			assert_eq!((lines, end), (MAX_LINES, End::Capped));
			let canceled = run(dir.path(), "needle", &AtomicBool::new(true), &mut |_: Vec<File>| {});
			assert_eq!(canceled.expect("search"), End::Canceled);
		}
	}
}
