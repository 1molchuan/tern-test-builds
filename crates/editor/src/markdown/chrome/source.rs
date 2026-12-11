//! Atom source popovers: a click on (or ⏎ at) a typeset formula, a diagram,
//! SVG, TikZ or 3D-model figure, a math fence, an image or drawn README HTML
//! opens its source in a text area under it, edited live (raw HTML the view
//! shows as source is edited in place).
//!
//! Every keystroke rewrites the atom (its attributes, or the figure's code
//! block text) so the typeset formula or figure follows the source as it is
//! typed; math that does not typeset shows its error inline. The edits of
//! one opening make one undo step: the first breaks the history group and
//! all of them are recorded with the same time and caret ([`edit_group`]).
//! ⌘⏎ (or leaving the field, or input outside the popover:
//! [`Ui::light_dismiss`]) keeps them; Esc undoes them, restoring the
//! original. Either way the atom stays selected and the document gets its
//! focus back.
//!
//! [`put`] and [`run`] are the placing and editing helpers the link card and
//! the language menu share.

use std::sync::Arc;

use stencil_code::Document;
use stencil_markdown::edit::{
	Attrs, Cx, Fragment, MarkSet, Node, NodeType, Selection, commands::core::set_node_selection,
	source,
};
use stencil_markdown_view::Drawing;
use stencil_ui::{
	Event, EventKind, Key, KeyPress, NodeId, Ui,
	css::Property as P,
	gfx::Rect,
	placement::{Placement, Side, place},
	ui,
};

use crate::{
	EditorHost,
	markdown::{
		MarkdownEditor, hooks,
		input::{Did, report, with},
		overlay,
	},
};

/// The gap between a popover and its anchor (px).
pub(super) const GAP: f32 = 6.0;
/// The room kept between a popover and the pane's edges (px).
pub(super) const MARGIN: f32 = 8.0;

/// What an atom's source is, and how it is written back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
	/// TeX, typeset in this style (errors shown inline).
	Math(stencil_tex::Style),
	/// An image, as `![alt](src "title")`.
	Image,
	/// A figure fence (mermaid, SVG, math, TikZ, model): its code block's
	/// text.
	Figure,
	/// An HTML block drawn as README HTML: its text.
	Html,
}

/// The open source popover.
pub(in crate::markdown) struct Source {
	/// `div.mde-src`.
	pop:    NodeId,
	/// Its text area.
	input:  NodeId,
	/// The error line.
	error:  NodeId,
	/// The position before the atom.
	pos:    usize,
	/// The atom's node type.
	node:   NodeType,
	/// Its kind of source.
	kind:   Kind,
	/// Whether a live edit was made.
	edited: bool,
	/// When it opened: the time its edits are recorded at.
	since:  f64,
	/// The atom's start (text offset): the caret its edits are recorded
	/// with.
	at:     usize,
}

/// The source of the node at `pos` and its kind, when it opens a source
/// popover (`unit`: only as a drawn unit, as a click finds it).
fn source_of(ed: &MarkdownEditor, pos: usize, unit: bool) -> Option<(NodeType, Kind, String)> {
	let node = ed.editor.state().doc.node_at(pos)?;
	let kind = node.kind();
	Some(match (kind, node.attrs()) {
		(NodeType::MathBlock, Attrs::Tex(t)) => {
			(kind, Kind::Math(stencil_tex::Style::Display), t.to_string())
		},
		(NodeType::InlineMath, Attrs::Tex(t)) => {
			(kind, Kind::Math(stencil_tex::Style::Inline), t.to_string())
		},
		(NodeType::Image, Attrs::Image(img)) => (kind, Kind::Image, image_source(img)),
		(NodeType::CodeBlock, attrs) if !unit || ed.editor.view().is_unit(pos) => {
			let text = node.text_content();
			if !attrs.language().is_some_and(|lang| is_figure(lang, &text)) {
				return None;
			}
			(kind, Kind::Figure, text)
		},
		(NodeType::HtmlBlock, _) if ed.editor.view().is_unit(pos) => {
			(kind, Kind::Html, node.text_content())
		},
		_ => return None,
	})
}

/// Whether fence `text` of language `lang` draws a figure (mermaid, SVG,
/// math, TikZ, a registered renderer's: a model).
fn is_figure(lang: &str, text: &str) -> bool {
	lang.eq_ignore_ascii_case("mermaid")
		|| lang.eq_ignore_ascii_case("svg")
		|| stencil_markdown_view::is_embed(lang)
		|| Drawing::of(lang, text).is_some()
}

/// Image `img` as written: its `<img>` tag, else Markdown.
fn image_source(img: &stencil_markdown::edit::Image) -> String {
	if let Some(tag) = &img.tag {
		return tag.clone();
	}
	match &img.title {
		Some(t) => format!("![{}]({} \"{}\")", img.alt, img.src, t.replace('"', "\\\"")),
		None => format!("![{}]({})", img.alt, img.src),
	}
}

/// The image `text` writes, when it is one image (`![…](…)` or an `<img>`
/// tag) and nothing else.
fn parse_image(text: &str) -> Option<stencil_markdown::edit::Image> {
	if let Some(img) = stencil_markdown::edit::Image::from_tag(text.trim()) {
		return Some(img);
	}
	let doc = source::parse(text.trim()).doc;
	let para = (doc.child_count() == 1).then(|| doc.child(0))?;
	let img = (para.child_count() == 1).then(|| para.child(0))?;
	match img.attrs() {
		Attrs::Image(i) if img.kind() == NodeType::Image => Some((**i).clone()),
		_ => None,
	}
}

/// The popover's title and its field's name.
fn labels_of(kind: Kind, node: &Node) -> (&'static str, &'static str) {
	match kind {
		Kind::Math(_) => ("markdown_block.math", "markdown_source.math_source"),
		Kind::Image => ("markdown_block.image", "markdown_source.image_source"),
		Kind::Html => ("markdown_block.html", "markdown_source.html_source"),
		Kind::Figure => match node.attrs().language() {
			Some(l) if l.eq_ignore_ascii_case("mermaid") => {
				("markdown_block.diagram", "markdown_source.diagram_source")
			},
			Some(l) if l.eq_ignore_ascii_case("svg") => {
				("markdown_block.svg", "markdown_source.svg_source")
			},
			Some(l) => match Drawing::of(l, &node.text_content()) {
				Some(Drawing::Math) => ("markdown_block.math", "markdown_source.math_source"),
				Some(Drawing::Tikz) => ("markdown_block.tikz", "markdown_source.tikz_source"),
				None => ("markdown_block.model", "markdown_source.model_source"),
			},
			None => ("markdown_block.model", "markdown_source.model_source"),
		},
	}
}

/// Opens the source popover of the atom or figure at `pos` (any figure
/// fence, drawn or not), focused; false when the node there has none.
pub(in crate::markdown) fn open_at<A: EditorHost>(
	ed: &mut MarkdownEditor,
	ui: &mut Ui<A>,
	pos: usize,
) -> bool {
	if !ed.editor.editable() {
		return false;
	}
	let Some((node_type, kind, text)) = source_of(ed, pos, false) else {
		return false;
	};
	let _span = tracing::debug_span!("md_source_open", pos).entered();
	remove(ed, ui);
	let node = ed.editor.state().doc.node_at(pos).expect("found above");
	let (label_key, source_key) = labels_of(kind, &node);
	let label = stencil_i18n::tr!(label_key);
	let source = stencil_i18n::tr!(source_key);
	let id = ed.id;
	let r = ui!(ui, ed.col =>
		<div class="pop mde-src" role="dialog" aria-label={source.clone()}>
			<div class="mde-src-head">{label}<span class="mde-src-keys">{stencil_i18n::tr!("markdown_source.shortcuts")}</span></div>
			<textarea ref=input class="mde-src-in" spellcheck="false" aria-label={source}/>
			<div ref=error class="mde-src-err" role="status"/>
		</div>
	);
	ui.set_input_value(r.input, &text);
	ui.on(r.input, EventKind::Input, move |app: &mut A, _| changed(app, id));
	ui.on(r.root, EventKind::KeyDown, move |app: &mut A, ev| keydown(app, id, ev));
	ui.on(r.input, EventKind::Blur, move |app: &mut A, _| {
		let mut out = Vec::new();
		let _ = with(app, id, |ed, ui, doc| {
			let away = ed
				.chrome
				.source
				.as_ref()
				.is_some_and(|s| ui.focused().is_none_or(|f| !inside(ui, f, s.pop)));
			if away {
				finish(ed, ui, doc, false, false, &mut out);
			}
		});
		report(app, id, out);
	});
	ui.light_dismiss(r.root, None, move |app: &mut A| {
		let mut out = Vec::new();
		let _ = with(app, id, |ed, ui, doc| finish(ed, ui, doc, false, false, &mut out));
		report(app, id, out);
	});
	let at = ed.editor.offset_of(pos);
	ed.chrome.source = Some(Source {
		pop: r.root,
		input: r.input,
		error: r.error,
		pos,
		node: node_type,
		kind,
		edited: false,
		since: ui.now,
		at,
	});
	check(ed, ui, &text);
	follow(ed, ui);
	ui.focus(r.input);
	true
}

/// A press on `target`: an atom opens its source once the editor has
/// selected it (the press goes on to the editor).
pub(super) fn press<A: EditorHost>(ed: &MarkdownEditor, ui: &mut Ui<A>, target: NodeId) -> bool {
	if !ed.editor.editable() {
		return false;
	}
	// A README `<details>`' summary toggles it, not its source.
	if ui.closest(target, ".md-summary").is_some() {
		return false;
	}
	let Some(pos) = ed.editor.view().node_from_dom(ui, target) else {
		return false;
	};
	// Math unpacks inline as editable `$$…$$` text on click
	// (`Editor::pointer_down`), rather than opening a floating popover.
	if let Some((_, kind, _)) = source_of(ed, pos, true)
		&& !matches!(kind, Kind::Math(_))
	{
		let id = ed.id;
		ui.after(0.0, move |app: &mut A| {
			let _ = with(app, id, |ed, ui, _| open_at(ed, ui, pos));
		});
	}
	false
}

/// ⏎ on a selected atom opens its source.
pub(super) fn key<A: EditorHost>(
	ed: &mut MarkdownEditor,
	ui: &mut Ui<A>,
	press: &KeyPress,
) -> bool {
	let plain = !(press.mods.shift || press.mods.secondary || press.mods.alt || press.mods.primary);
	if press.key != Key::Enter || !plain {
		return false;
	}
	match ed.editor.state().selection {
		Selection::Node { from, .. } if source_of(ed, from, true).is_some() => open_at(ed, ui, from),
		_ => false,
	}
}

/// The scroller scrolled: the popover stays beside its atom.
pub(super) fn scrolled<A: EditorHost>(ed: &MarkdownEditor, ui: &mut Ui<A>) {
	follow(ed, ui);
}

/// Places the popover under its atom (above when there is more room).
fn follow<A: 'static>(ed: &MarkdownEditor, ui: &mut Ui<A>) {
	let Some(s) = &ed.chrome.source else {
		return;
	};
	let (pop, pos) = (s.pop, s.pos);
	let Some(dom) = ed.editor.view().node_dom(pos) else {
		return;
	};
	ui.flush();
	let anchor = ui.rect_now(dom);
	put(ed, ui, pop, anchor, Side::Below);
}

/// The edits of an open popover share one undo step: the caret offset
/// they are recorded with (before and after) and their time.
pub(in crate::markdown) fn edit_group(ed: &MarkdownEditor) -> Option<(usize, f64)> {
	ed.chrome.source.as_ref().map(|s| (s.at, s.since))
}

/// The text area changed: the atom follows.
fn changed<A: EditorHost>(app: &mut A, id: u64) {
	let mut out = Vec::new();
	let _ = with(app, id, |ed, ui, doc| {
		let Some(s) = &ed.chrome.source else {
			return;
		};
		let text = ui.input_value(s.input).to_owned();
		let (pos, node, kind) = (s.pos, s.node, s.kind);
		if ed
			.editor
			.state()
			.doc
			.node_at(pos)
			.is_none_or(|n| n.kind() != node)
		{
			// The atom went away under the popover (an outside change).
			remove(ed, ui);
			return;
		}
		let attrs = match kind {
			Kind::Math(_) => Some(Attrs::Tex(Arc::from(text.as_str()))),
			Kind::Image => parse_image(&text).map(|img| Attrs::Image(Arc::new(img))),
			Kind::Figure | Kind::Html => None,
		};
		check(ed, ui, &text);
		if kind == Kind::Image && attrs.is_none() {
			return;
		}
		if !ed.chrome.source.as_ref().is_some_and(|s| s.edited) {
			doc.history.break_group();
		}
		let ran = match attrs {
			Some(attrs) => run(ed, ui, doc, &mut out, move |cx: &mut Cx<'_>| {
				cx.apply(|tr| tr.set_node_attrs(pos, attrs.clone()).map(|_| ()))
			}),
			None => run(ed, ui, doc, &mut out, move |cx: &mut Cx<'_>| set_text(cx, pos, &text)),
		};
		if ran && let Some(s) = &mut ed.chrome.source {
			s.edited = true;
		}
		follow(ed, ui);
	});
	report(app, id, out);
}

/// Replaces the text of the code or HTML block at `pos` with `text`.
fn set_text(cx: &mut Cx<'_>, pos: usize, text: &str) -> bool {
	let Some(node) = cx.doc().node_at(pos) else {
		return false;
	};
	if !matches!(node.kind(), NodeType::CodeBlock | NodeType::HtmlBlock)
		|| node.text_content() == text
	{
		return false;
	}
	let (from, to) = (pos + 1, pos + 1 + node.content().size());
	cx.apply(|tr| {
		if text.is_empty() {
			tr.delete(from, to).map(|_| ())
		} else {
			let t = Node::text_node(text, MarkSet::none());
			tr.replace_with(from, to, Fragment::from_vec(vec![t]))
				.map(|_| ())
		}
	})
}

/// Shows why the source does not make its atom: math that does not
/// typeset, an image that is not one.
fn check<A: 'static>(ed: &MarkdownEditor, ui: &mut Ui<A>, text: &str) {
	let Some(s) = &ed.chrome.source else {
		return;
	};
	let error = match s.kind {
		Kind::Math(style) => stencil_tex::render(text, style)
			.err()
			.map(|e| e.to_string()),
		Kind::Image if parse_image(text).is_none() => {
			Some(stencil_i18n::tr!("markdown_source.invalid_image").into_owned())
		},
		_ => None,
	};
	ui.clear_children(s.error);
	ui.toggle_class(s.pop, "bad", error.is_some());
	if let Some(e) = error {
		ui.append_text(s.error, &e);
	}
}

/// Keys in the popover: ⌘⏎ keeps the source, Esc reverts it; the rest
/// stays the field's (never the document's).
fn keydown<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let Some(press) = ev.key_press() else {
		return;
	};
	ev.stop();
	let done = press.key == Key::Enter && (press.mods.primary || press.mods.secondary);
	let revert = press.key == Key::Escape;
	if !done && !revert {
		return;
	}
	ev.prevent();
	let mut out = Vec::new();
	let _ = with(app, id, |ed, ui, doc| finish(ed, ui, doc, revert, true, &mut out));
	report(app, id, out);
}

/// Closes the popover, undoing its edits with `revert`: the atom stays
/// selected; `refocus` gives the document its focus back.
fn finish<A: EditorHost>(
	ed: &mut MarkdownEditor,
	ui: &mut Ui<A>,
	doc: &mut Document,
	revert: bool,
	refocus: bool,
	out: &mut Vec<Did>,
) {
	let Some(s) = ed.chrome.source.take() else {
		return;
	};
	tracing::debug!(revert, edited = s.edited, "md_source_close");
	ui.remove(s.pop);
	if s.edited {
		if revert {
			out.push(ed.history(ui, doc, false));
		}
		doc.history.break_group();
	}
	let pos = s.pos;
	if ed
		.editor
		.state()
		.doc
		.node_at(pos)
		.is_some_and(|n| n.kind() == s.node)
	{
		run(ed, ui, doc, out, move |cx: &mut Cx<'_>| set_node_selection(pos)(cx));
	}
	if refocus {
		ed.focus(ui);
	}
}

/// Removes the popover without touching the document.
fn remove<A: 'static>(ed: &mut MarkdownEditor, ui: &mut Ui<A>) {
	if let Some(s) = ed.chrome.source.take() {
		ui.remove(s.pop);
	}
}

/// Whether `node` is `outer` or inside it.
pub(super) fn inside<A: 'static>(ui: &Ui<A>, node: NodeId, outer: NodeId) -> bool {
	node == outer || ui.ancestors(node).any(|a| a == outer)
}

/// Places popover `pop` (a child of the column) [`GAP`] px beside `anchor`
/// (viewport px) inside the pane, preferring `prefer`: its natural size
/// is measured, then [`place`] picks the side, caps its height
/// (`max-height`) and shifts it sideways. `.above` marks a flipped one.
pub(super) fn put<A: 'static>(
	ed: &MarkdownEditor,
	ui: &mut Ui<A>,
	pop: NodeId,
	anchor: Rect,
	prefer: Side,
) -> Placement {
	ui.style(pop).clear(P::MaxHeight).clear(P::MaxWidth);
	ui.flush();
	let mut size = ui.rect_now(pop);
	let bounds = super::place::pane(ui, ed.root);
	let zoom = ui.current_zoom(ed.col);
	let room = bounds.w - 2.0 * MARGIN;
	if size.w > room {
		// Narrower than its natural width: its contents wrap or ellipsize.
		let z = if zoom > 0.0 { zoom } else { 1.0 };
		ui.style(pop).set(P::MaxWidth, (room / z).floor());
		ui.flush();
		size = ui.rect_now(pop);
	}
	let p = place(anchor, [size.w, size.h].into(), bounds, GAP, MARGIN, prefer);
	let col = ui.rect_now(ed.col);
	let z = ui.current_zoom(ed.col);
	let stencil_ui::gfx::Vec2 { x, y } = p.local(col, z);
	let z = if z > 0.0 { z } else { 1.0 };
	ui.style(pop)
		.set(P::Left, x)
		.set(P::Top, y)
		.set(P::MaxHeight, (p.max_h / z).floor());
	ui.toggle_class(pop, "above", p.side == Side::Above);
	ui.flush();
	p
}

/// Runs `cmd` in the editor and hands its changes to `doc` (and the host,
/// through `out`); whether it applied.
pub(super) fn run<A: EditorHost>(
	ed: &mut MarkdownEditor,
	ui: &mut Ui<A>,
	doc: &mut Document,
	out: &mut Vec<Did>,
	cmd: impl Fn(&mut Cx<'_>) -> bool,
) -> bool {
	let hooks = hooks::<A>(ed.id);
	let ran = ed.editor.run(ui, cmd, &mut ed.kit.views(&hooks)).is_some();
	ed.drain(ui, doc, out);
	overlay::update(ed, ui);
	ran
}

#[cfg(test)]
mod tests;
