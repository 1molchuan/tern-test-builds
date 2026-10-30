//! The `text` kind (`docs/src/elements/text.md`).
//!
//! Styled spans that wrap by word or character, or stay on one line
//! (`wrap:"none"`), clamped to `lines` and truncated at the end, the start or
//! the middle (path-aware).
//!
//! DOM: `div.sf-text[.nowrap|.char][.prose]` holding the spans
//! ([`crate::text::append`]). Wrapping is CSS; truncation and clamping are
//! computed in [`fit`] from the element's width in cells, since CSS can only
//! cut at the end of one line.

use stencil_term::Node;
use stencil_ui::HasUi;

use crate::{
	props::Props,
	text::{self, Span, Truncate, Wrap},
	view::{Cx, FitWhen, Mounted, Pass},
};

/// What a text node shows.
#[derive(Default)]
struct Shown {
	/// The node's full spans.
	full:  Vec<Span>,
	/// The spans in the DOM (cut or full).
	shown: Vec<Span>,
}

/// The fitting a text node asks for.
struct Fitting {
	/// How lines wrap.
	wrap:     Wrap,
	/// How overflow is cut.
	truncate: Truncate,
	/// Most lines shown.
	lines:    Option<usize>,
}

impl Fitting {
	/// The fitting `p` asks for; `None` when CSS wrapping is all it needs.
	fn of(p: Props<'_>) -> Option<Self> {
		let wrap = wrap_of(p);
		let lines = p.count("lines").filter(|&n| n > 0);
		(wrap == Wrap::None || lines.is_some() || p.str("truncate").is_some()).then(|| Self {
			wrap,
			truncate: Truncate::parse(p.str("truncate")),
			lines,
		})
	}
}

/// How `p` wraps: a `truncate` without `wrap` or `lines` keeps one line (a
/// wrapping text never overflows its width, so it would never be cut).
fn wrap_of(p: Props<'_>) -> Wrap {
	match p.str("wrap") {
		None if p.str("truncate").is_some() && p.count("lines").is_none_or(|n| n == 0) => Wrap::None,
		wrap => Wrap::parse(wrap),
	}
}

/// Builds or patches a text node.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if !pass.props {
		return;
	}
	let p = Props(node.props());
	let spans = p.spans_or_text();
	let wrap = wrap_of(p);
	let el = m.el;
	cx.ui
		.toggle_class(el, "nowrap", wrap == Wrap::None || p.count("lines") == Some(1));
	cx.ui.toggle_class(el, "char", wrap == Wrap::Char);
	cx.ui
		.toggle_class(el, "prose", p.str("measure") == Some("prose"));
	let s = m.state::<Shown>();
	if pass.first || s.full != spans || s.shown != spans {
		text::render(cx.ui, el, &spans);
		s.shown.clone_from(&spans);
	}
	s.full = spans;
	m.fit = Fitting::of(p).map(|_| FitWhen { resize: true, ..FitWhen::default() });
}

/// The fitting `node` gets now: `None` without one or before the cell is
/// measured.
fn fitting<A: HasUi>(cx: &Cx<'_, A>, node: &Node) -> Option<Fitting> {
	Fitting::of(Props(node.props())).filter(|_| cx.env.cell.0 > 0.0)
}

/// Shows the full spans again where [`fit`] cut them, so the next layout
/// measures the width the full text gets, not the cut text's.
pub fn unfit<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	if fitting(cx, node).is_none() {
		return;
	}
	let el = m.el;
	let s = m.state::<Shown>();
	if s.shown != s.full {
		text::render(cx.ui, el, &s.full);
		s.shown.clone_from(&s.full);
	}
}

/// Truncates or clamps the spans to the element's width, as laid out after
/// [`unfit`].
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let p = Props(node.props());
	let Some(fitting) = fitting(cx, node) else {
		return;
	};
	let cell = cx.env.cell.0;
	let el = m.el;
	let s = m.state::<Shown>();
	let stencil_ui::gfx::Size { w: width, h: _ } = cx.ui.client_size(el);
	let cut = match (fitting.wrap, fitting.lines) {
		(Wrap::None, _) | (_, Some(1)) => {
			// One line: cut only what really overflows, measured in the face
			// the text is set in (sans labels are narrower than terminal cells).
			let natural = cx.ui.scroll_size(el).w;
			if natural <= width + 0.5 {
				s.full.clone()
			} else {
				let total = text::width(&s.full).max(1);
				#[expect(
					clippy::cast_possible_truncation,
					clippy::cast_sign_loss,
					clippy::cast_precision_loss,
					reason = "a small positive character count"
				)]
				let cols = ((total as f32) * width / natural).floor().max(1.0) as usize;
				text::truncate(&s.full, cols, fitting.truncate)
			}
		},
		(wrap, Some(lines)) if cx.st.sans => {
			// Sans text has no cell: what the full text takes as laid out
			// says whether it fits, and its characters per line where to cut.
			let line = cx.st.text_line();
			let full = cx.ui.scroll_size(el).h;
			#[expect(clippy::cast_precision_loss, reason = "a small line count")]
			let room = lines as f32 * line;
			if full <= room + 0.5 {
				s.full.clone()
			} else {
				#[expect(
					clippy::cast_possible_truncation,
					clippy::cast_sign_loss,
					clippy::cast_precision_loss,
					reason = "a small positive character count"
				)]
				let cols = (text::width(&s.full) as f32 * line / full).floor().max(1.0) as usize;
				text::clamp_lines(&s.full, cols, lines, wrap)
			}
		},
		(wrap, Some(lines)) => {
			#[expect(
				clippy::cast_possible_truncation,
				clippy::cast_sign_loss,
				reason = "a small positive cell count"
			)]
			let cols = ((width + 0.5) / cell).floor().max(1.0) as usize;
			text::clamp_lines(&s.full, cols, lines, wrap)
		},
		(_, None) => s.full.clone(),
	};
	if cut != s.shown {
		text::render(cx.ui, el, &cut);
		// A cut text shows its whole value as the tooltip (unless the program
		// gave one).
		if p.str("title").is_none() {
			if cut == s.full {
				cx.ui.remove_attr(el, "title");
			} else {
				cx.ui.set_attr(el, "title", text::plain(&s.full));
			}
		}
		s.shown = cut;
	}
}

#[cfg(test)]
mod tests {
	use serde_json::{Value, json};

	use super::*;

	fn wrap(props: &Value) -> Wrap {
		wrap_of(Props(props.as_object().expect("props are an object")))
	}

	#[test]
	fn truncate_alone_keeps_one_line() {
		assert_eq!(wrap(&json!({"truncate": "end"})), Wrap::None);
		assert_eq!(wrap(&json!({"truncate": "middle", "lines": 0})), Wrap::None);
		assert_eq!(wrap(&json!({})), Wrap::Word);
	}

	#[test]
	fn explicit_wrap_or_lines_keep_wrapping_under_truncate() {
		assert_eq!(wrap(&json!({"truncate": "end", "wrap": "word"})), Wrap::Word);
		assert_eq!(wrap(&json!({"truncate": "end", "wrap": "char"})), Wrap::Char);
		assert_eq!(wrap(&json!({"truncate": "end", "lines": 3})), Wrap::Word);
	}
}
