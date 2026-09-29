//! The `text` kind (spec §7): styled spans that wrap by word or character,
//! or stay on one line (`wrap:"none"`), clamped to `lines` and truncated at
//! the end, the start or the middle (path-aware).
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
		let wrap = Wrap::parse(p.str("wrap"));
		let lines = p.count("lines").filter(|&n| n > 0);
		(wrap == Wrap::None || lines.is_some() || p.str("truncate").is_some()).then(|| Self {
			wrap,
			truncate: Truncate::parse(p.str("truncate")),
			lines,
		})
	}
}

/// Builds or patches a text node.
pub fn render<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if !pass.props {
		return;
	}
	let p = Props(node.props());
	let spans = p.spans_or_text();
	let wrap = Wrap::parse(p.str("wrap"));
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
	m.fit = Fitting::of(p).map(|_| FitWhen { resize: true, scroll: false, always: false });
}

/// Truncates or clamps the spans to the element's width.
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted) {
	let p = Props(node.props());
	let Some(fitting) = Fitting::of(p) else {
		return;
	};
	let cell = cx.env.cell.0;
	if cell <= 0.0 {
		return;
	}
	let el = m.el;
	let s = m.state::<Shown>();
	// Measure the width the full text gets, not the cut text's.
	if s.shown != s.full {
		text::render(cx.ui, el, &s.full);
		s.shown.clone_from(&s.full);
		cx.ui.flush();
	}
	let [width, _] = cx.ui.client_size(el);
	let cut = match (fitting.wrap, fitting.lines) {
		(Wrap::None, _) | (_, Some(1)) => {
			// One line: cut only what really overflows, measured in the face
			// the text is set in (sans labels are narrower than terminal cells).
			let natural = cx.ui.scroll_size(el)[0];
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
