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
//!
//! Citations: `cite` picks how cited spans look (`.cite-chip`, `.cite-pill`,
//! `.cite-note` on the element, `styles/cite.css`) and which part hosts the
//! sources' hover card: a chip each, the pill, or the cited run. `sources`
//! (on by default for `note`) appends `div.sf-cite-list`, the numbered
//! sources, under an unfitted text.

use stencil_term::Node;
use stencil_ui::{HasUi, NodeId};

use crate::{
	hovercard::Hover,
	props::Props,
	text::{self, Span, Truncate, Wrap},
	view::{Cx, FitWhen, Mounted, Pass},
};

/// How cited spans look (`cite`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Look {
	/// A numbered accent chip after the run, a card on hover.
	#[default]
	Chip,
	/// The source's domain in a pill, `+N` for more.
	Pill,
	/// The run underlined with a superscript number.
	Note,
}

impl Look {
	/// The look `p` asks for; unknown values read as `Chip`.
	fn of(p: Props<'_>) -> Self {
		match p.str("cite") {
			Some("pill") => Self::Pill,
			Some("note") => Self::Note,
			_ => Self::Chip,
		}
	}

	/// The element's class.
	const fn class(self) -> &'static str {
		match self {
			Self::Chip => "cite-chip",
			Self::Pill => "cite-pill",
			Self::Note => "cite-note",
		}
	}
}

/// What a text node shows.
#[derive(Default)]
struct TextState {
	/// The node's full spans.
	full:  Vec<Span>,
	/// The spans in the DOM (cut or full).
	shown: Vec<Span>,
	/// The elements hosting citation cards.
	hosts: Vec<NodeId>,
	/// The citation look drawn.
	look:  Look,
	/// Whether the sources list is drawn.
	list:  bool,
}

/// Draws `spans` into node `id`'s element `el`, the sources list under them
/// when `list`, and hosts the citation cards by `look`.
fn draw<A: HasUi>(
	cx: &mut Cx<'_, A>,
	id: &str,
	el: NodeId,
	spans: &[Span],
	look: Look,
	list: bool,
	hosts: &mut Vec<NodeId>,
) {
	for host in hosts.drain(..) {
		cx.st.hover.forget(host);
	}
	cx.ui.clear_children(el);
	let cited = text::append_cited(cx.ui, el, spans);
	if list {
		text::append_sources(cx.ui, el, spans);
	}
	for c in cited {
		match look {
			Look::Chip => {
				for (chip, cite) in c.chips {
					cx.st.hover.host_cite(chip, id, std::slice::from_ref(&cite));
					hosts.push(chip);
				}
			},
			Look::Pill => {
				cx.st.hover.host_cite(c.pill, id, &c.cites);
				hosts.push(c.pill);
			},
			Look::Note => {
				cx.st.hover.host_cite(c.el, id, &c.cites);
				hosts.push(c.el);
			},
		}
	}
}

/// Lets go of the card hosts among node `m`'s cited spans as it goes.
pub(crate) fn unhost(hover: &mut Hover, m: &Mounted) {
	if let Some(s) = m.get::<TextState>() {
		for &host in &s.hosts {
			hover.forget(host);
		}
	}
}

/// Whether `p` asks for the sources list: `sources`, by default on for the
/// `note` look; never under fitting (the list would be cut with the text).
fn lists(p: Props<'_>, look: Look) -> bool {
	Fitting::of(p).is_none() && p.bool("sources").unwrap_or(look == Look::Note)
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
	let look = Look::of(p);
	// Only a text citing something carries a look class.
	let cited = spans.iter().any(|s| !s.cite.is_empty());
	for l in [Look::Chip, Look::Pill, Look::Note] {
		cx.ui.toggle_class(el, l.class(), cited && l == look);
	}
	let list = lists(p, look);
	let s = m.state::<TextState>();
	// A change of look moves the card hosts; of `sources`, the list.
	if pass.first || s.full != spans || s.shown != spans || s.look != look || s.list != list {
		let mut hosts = std::mem::take(&mut s.hosts);
		draw(cx, node.id(), el, &spans, look, list, &mut hosts);
		let s = m.state::<TextState>();
		s.hosts = hosts;
		s.shown.clone_from(&spans);
		s.look = look;
		s.list = list;
	}
	let s = m.state::<TextState>();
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
	let p = Props(node.props());
	let look = Look::of(p);
	let s = m.state::<TextState>();
	if s.shown != s.full {
		let (full, mut hosts) = (s.full.clone(), std::mem::take(&mut s.hosts));
		draw(cx, node.id(), el, &full, look, false, &mut hosts);
		let s = m.state::<TextState>();
		s.hosts = hosts;
		s.shown = full;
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
	let s = m.state::<TextState>();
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
		let mut hosts = std::mem::take(&mut s.hosts);
		draw(cx, node.id(), el, &cut, Look::of(p), false, &mut hosts);
		let s = m.state::<TextState>();
		s.hosts = hosts;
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
