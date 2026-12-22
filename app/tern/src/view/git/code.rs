//! Commit messages with their code spans drawn as chips; all other Markdown
//! stays literal.

use std::ops::Range;

use stencil_markdown::backtick_runs;
use stencil_ui::{Document, NodeId, Tag};

/// The text whose chips [`set_text`] drew in an element.
struct Source(Box<str>);

/// Sets element `el`'s content to `text`, each closed code span as a
/// `code.git-code` chip that copies with its backticks. Writing the text the
/// element holds keeps its nodes, and so a selection in them.
pub(super) fn set_text(doc: &mut Document, el: NodeId, text: &str) {
	if doc
		.state::<Source>(el)
		.is_some_and(|source| *source.0 == *text)
	{
		return;
	}
	if !text.contains('`') {
		doc.take_state::<Source>(el);
		doc.set_text(el, text);
		return;
	}
	doc.set_text(el, "");
	let mut at = 0;
	for_paragraphs(text, |paragraph| {
		let start = paragraph.start;
		for run in backtick_runs(&text[paragraph]) {
			let Some(body) = run.body else {
				continue;
			};
			let span = start + run.span.start..start + run.span.end;
			if at < span.start {
				doc.append_text(el, &text[at..span.start]);
			}
			let chip = doc.create(Tag::Code);
			doc.append(el, chip);
			doc.add_classes(chip, "git-code");
			doc.append_text(chip, &text[start + body.start..start + body.end]);
			doc.set_copy_text(chip, Some(text[span.clone()].into()));
			at = span.end;
		}
	});
	if at < text.len() {
		doc.append_text(el, &text[at..]);
	}
	doc.set_state(el, Source(text.into()));
}

/// Calls `each` with the ranges of `text` a code span can lie in: its
/// paragraphs, leaving out fenced code blocks.
fn for_paragraphs(text: &str, mut each: impl FnMut(Range<usize>)) {
	let (mut start, mut at) = (0, 0);
	// The backtick or tilde run that opened the fenced block `at` is in.
	let mut fence: Option<&str> = None;
	for line in text.split_inclusive('\n') {
		let end = at + line.len();
		let trimmed = line.trim();
		if let Some(open) = fence {
			if trimmed.starts_with(open) && trimmed.bytes().all(|c| c == open.as_bytes()[0]) {
				fence = None;
			}
			start = end;
		} else {
			fence = fence_open(trimmed);
			if trimmed.is_empty() || fence.is_some() {
				if start < at {
					each(start..at);
				}
				start = end;
			}
		}
		at = end;
	}
	if start < at {
		each(start..at);
	}
}

/// The run opening a fenced block on `line` (trimmed): three or more
/// backticks with none after them, or three or more tildes.
fn fence_open(line: &str) -> Option<&str> {
	let mark = line.chars().next().filter(|&c| c == '`' || c == '~')?;
	let rest = line.trim_start_matches(mark);
	let run = &line[..line.len() - rest.len()];
	(run.len() >= 3 && (mark == '~' || !rest.contains('`'))).then_some(run)
}
