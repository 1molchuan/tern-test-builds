//! Backtick runs and the code spans they close, for text read without the
//! rest of Markdown (a streaming source's cut, a commit message).

use std::ops::Range;

/// A backtick run that opens a code span, or that nothing closes.
pub struct BacktickRun {
	/// The code span, backticks included; the run itself when nothing closes
	/// it.
	pub span: Range<usize>,
	/// What the span shows: between its backticks, less one space at each end
	/// when both have one and more than spaces lie between. `None` when
	/// nothing closes the run.
	pub body: Option<Range<usize>>,
}

/// The backtick runs of `text`, in order: a run closes at the next run of
/// the same length, and a single backtick after a backslash opens nothing.
/// `text` is one paragraph: a span may run across its lines.
pub fn backtick_runs(text: &str) -> impl Iterator<Item = BacktickRun> {
	let b = text.as_bytes();
	let run = |at: usize| b[at..].iter().take_while(|&&c| c == b'`').count();
	let mut at = 0;
	std::iter::from_fn(move || {
		loop {
			let start = at + text[at..].find('`')?;
			let len = run(start);
			at = start + len;
			if len == 1 && escaped(b, start) {
				continue;
			}
			let mut from = at;
			while let Some(found) = text[from..].find('`') {
				let close = from + found;
				let n = run(close);
				from = close + n;
				if n == len {
					let mut body = at..close;
					let inner = &b[body.clone()];
					let spacey = |c: &u8| matches!(c, b' ' | b'\n');
					if inner.len() >= 2
						&& inner.first().is_some_and(spacey)
						&& inner.last().is_some_and(spacey)
						&& !inner.iter().all(spacey)
					{
						body = body.start + 1..body.end - 1;
					}
					at = from;
					return Some(BacktickRun { span: start..from, body: Some(body) });
				}
			}
			return Some(BacktickRun { span: start..at, body: None });
		}
	})
}

/// Whether the byte at `at` follows an odd run of backslashes.
fn escaped(b: &[u8], at: usize) -> bool {
	!b[..at]
		.iter()
		.rev()
		.take_while(|&&c| c == b'\\')
		.count()
		.is_multiple_of(2)
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Each closed span of `text` as it is written and as it shows.
	fn spans(text: &str) -> Vec<[&str; 2]> {
		backtick_runs(text)
			.filter_map(|run| Some([&text[run.span], &text[run.body?]]))
			.collect()
	}

	#[test]
	fn closed_spans_are_found_and_the_rest_is_literal() {
		assert_eq!(spans("é `a` 漢 `b c`"), [["`a`", "a"], ["`b c`", "b c"]]);
		assert_eq!(spans("`` `a` `` and ``b`c``"), [["`` `a` ``", "`a`"], ["``b`c``", "b`c"]]);
		assert_eq!(spans(r"\`a` `b\`"), [["` `", " "]]);
		assert_eq!(spans("``` open, then `x`"), [["`x`", "x"]]);
		assert!(spans("").is_empty());
		assert!(spans("`` and `").is_empty());
	}
}
