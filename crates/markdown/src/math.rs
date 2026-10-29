//! TeX math delimiters, following omp's shared delimiter grammar: inline and
//! display spans (`$…$`, `$$…$$`, `\(…\)`, `\[…\]`) with pandoc's
//! anti-currency rules, own-line display blocks, and bare `\begin{env}`
//! math environments.

use std::ops::Range;

/// A math span found in inline text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
	/// `$$` or `\[`.
	pub display: bool,
	/// The source between the delimiters.
	pub body:    Range<usize>,
	/// Offset one past the closing delimiter.
	pub end:     usize,
}

/// The math span opened at `s[at..]`, if any.
///
/// The caller has already consumed backslash escapes before `at`, so an
/// opener here is never escaped. `$` spans may not cross a line nor close
/// inside a `{…}` group, the opener may not be followed by whitespace, the
/// closer may not follow whitespace nor precede a digit (`$20 and $30` is
/// prose); `$$` bodies must not be blank. A body containing a backtick is
/// prose, not math.
pub fn span_at(s: &str, at: usize) -> Option<Span> {
	let b = s.as_bytes();
	let (display, width, close) = match (b.get(at), b.get(at + 1)) {
		(Some(b'$'), Some(b'$')) => (true, 2, None),
		(Some(b'$'), _) => (false, 1, None),
		(Some(b'\\'), Some(b'(')) => (false, 2, Some("\\)")),
		(Some(b'\\'), Some(b'[')) => (true, 2, Some("\\]")),
		_ => return None,
	};
	let start = at + width;
	let close_at = match (width, close) {
		(1, _) => dollar_closer(s, start)?,
		(_, Some(closer)) => closer_at(s, closer, start)?,
		_ => {
			let close_at = closer_at(s, "$$", start)?;
			if s[start..close_at].trim().is_empty() {
				return None;
			}
			close_at
		},
	};
	if s[start..close_at].contains('`') {
		return None;
	}
	Some(Span { display, body: start..close_at, end: close_at + width })
}

/// Offset of the first `closer` at or after `from` that an odd run of
/// backslashes (back to `from`) does not escape.
fn closer_at(s: &str, closer: &str, from: usize) -> Option<usize> {
	s[from..]
		.match_indices(closer)
		.map(|(i, _)| from + i)
		.find(|&i| {
			s.as_bytes()[from..i]
				.iter()
				.rev()
				.take_while(|&&c| c == b'\\')
				.count()
				.is_multiple_of(2)
		})
}

/// Offset of the `$` closing an inline span whose body starts at `from`.
///
/// A `$` inside an open `{…}` group belongs to the body, as `MathJax` scans it:
/// `$\colorbox{yellow}{$x$}$` is one span whose `\colorbox` text switches
/// back to math.
fn dollar_closer(s: &str, from: usize) -> Option<usize> {
	let b = s.as_bytes();
	if matches!(b.get(from), None | Some(b' ' | b'\t' | b'\n' | b'$')) {
		return None;
	}
	let mut depth = 0usize;
	let mut i = from;
	while i < b.len() {
		match b[i] {
			b'\\' => i += 1,
			b'\n' => return None,
			b'{' => depth += 1,
			b'}' => depth = depth.saturating_sub(1),
			b'$' if depth > 0 => {},
			b'$' => {
				if matches!(b[i - 1], b' ' | b'\t') {
					return None;
				}
				if !b.get(i + 1).is_some_and(u8::is_ascii_digit) {
					return (!s[from..i].trim().is_empty()).then_some(i);
				}
			},
			_ => {},
		}
		i += 1;
	}
	None
}

/// Delimiter lines of an own-line display block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fence {
	/// `$$` … `$$`.
	Dollars,
	/// `\[` … `\]`.
	Brackets,
}

impl Fence {
	/// The opener alone on `line` (up to three spaces of indentation, then
	/// the delimiter and trailing spaces or tabs), if any.
	pub fn open(line: &str) -> Option<Self> {
		let rest = unindent(line)?.trim_end_matches([' ', '\t']);
		match rest {
			"$$" => Some(Self::Dollars),
			"\\[" => Some(Self::Brackets),
			_ => None,
		}
	}

	/// Whether `line` is this block's closer alone on its line.
	pub fn closes(self, line: &str) -> bool {
		let closer = match self {
			Self::Dollars => "$$",
			Self::Brackets => "\\]",
		};
		unindent(line).is_some_and(|rest| rest.trim_end_matches([' ', '\t']) == closer)
	}
}

/// `line` without up to three leading spaces; `None` when indented further.
fn unindent(line: &str) -> Option<&str> {
	let rest = line.trim_start_matches(' ');
	(line.len() - rest.len() <= 3).then_some(rest)
}

/// Math environments that may stand bare (without `$$` / `\[`); the `*` of a
/// starred variant is ignored.
const BARE_ENVIRONMENTS: &[&str] = &[
	"matrix",
	"smallmatrix",
	"pmatrix",
	"bmatrix",
	"Bmatrix",
	"vmatrix",
	"Vmatrix",
	"cases",
	"dcases",
	"rcases",
	"drcases",
	"aligned",
	"alignedat",
	"align",
	"alignat",
	"split",
	"gathered",
	"gatheredat",
	"gather",
	"multline",
	"equation",
	"eqnarray",
	"array",
	"subarray",
];

/// The environment name (with its `*`) of a bare math environment opening
/// `line`: up to three spaces or tabs, then `\begin{name}`.
pub fn env_begin(line: &str) -> Option<&str> {
	let rest = line.trim_start_matches([' ', '\t']);
	if line.len() - rest.len() > 3 {
		return None;
	}
	let rest = rest.strip_prefix("\\begin{")?;
	let letters = rest.bytes().take_while(u8::is_ascii_alphabetic).count();
	let star = usize::from(rest.as_bytes().get(letters) == Some(&b'*'));
	let name = &rest[..letters + star];
	(letters > 0
		&& rest.as_bytes().get(letters + star) == Some(&b'}')
		&& BARE_ENVIRONMENTS.contains(&&name[..letters]))
	.then_some(name)
}

/// Whether `line` contains `\end{name}`.
pub fn env_ends(line: &str, name: &str) -> bool {
	line.match_indices("\\end{").any(|(i, _)| {
		line[i + 5..]
			.strip_prefix(name)
			.is_some_and(|r| r.starts_with('}'))
	})
}

/// Whether a paragraph line directly before a bare environment belongs to
/// it: it ends (before trailing whitespace) with `=`, `(`, `[` or `{`.
pub fn pulls_into_env(line: &str) -> bool {
	line.trim_end().ends_with(['=', '(', '[', '{'])
}
