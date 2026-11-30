//! The link card: a link's target with Edit, Open and Copy, under the link.
//!
//! It shows once the pointer has rested on a link for [`HOVER_MS`] and
//! hides when the pointer has been off both the link and the card for
//! [`AWAY_MS`] (time to cross the gap). ⇧⌘K (the editor's
//! [`EditorEvent::LinkCard`](stencil_markdown::edit::EditorEvent::LinkCard)),
//! the bubble bar's Link ([`open`]) and the card's Edit show it as a
//! field: ⏎ links the whole link (or the selection) to what was typed, an
//! empty field unlinks, Esc cancels. Open asks the host to open the
//! target; Copy puts it on the clipboard. Input outside the card closes it
//! ([`Ui::light_dismiss`]).

use stencil_markdown::edit::{
	Cx, MarkAttrs, MarkType, Selection,
	commands::{
		blocks::{set_link, unset_link},
		core::{extend_mark_range, set_text_selection},
	},
};
use stencil_ui::{
	Event, EventKind, Key, KeyPress, Modifiers, NodeId, Tag, Ui, gfx::Rect, placement::Side, ui,
};

use super::source::{inside, put};
use crate::{
	EditorHost,
	markdown::{
		MarkdownEditor,
		input::{report, target_of, with},
	},
};

/// How long the pointer rests on a link before its card shows (ms).
pub(in crate::markdown) const HOVER_MS: f64 = 400.0;
/// How long the pointer may be off the link and the card before the card
/// hides (ms).
pub(in crate::markdown) const AWAY_MS: f64 = 200.0;

/// The link under the pointer, waiting for its card.
#[derive(Clone, Copy, Debug)]
struct Hover {
	/// The link's element.
	a:     NodeId,
	/// Since when the pointer rests on it.
	since: f64,
}

/// The card on screen.
struct Card {
	/// `div.mde-card`.
	pop:   NodeId,
	/// The field while editing.
	input: Option<NodeId>,
	/// The link's target (empty: the selection is not linked).
	href:  String,
	/// The link's title, kept by an edit.
	title: Option<String>,
	/// A position at the hovered link's start (`None`: the link at the
	/// selection, or the selection to link).
	at:    Option<usize>,
	/// What it is placed under (viewport px).
	under: Rect,
}

/// The link card's state.
#[derive(Default)]
pub(in crate::markdown) struct LinkCard {
	/// A link the pointer rests on.
	hover: Option<Hover>,
	/// Since when the pointer is off the link and the card.
	away:  Option<f64>,
	/// The card.
	card:  Option<Card>,
}

impl LinkCard {
	/// Whether the card shows.
	pub(in crate::markdown) const fn is_open(&self) -> bool {
		self.card.is_some()
	}

	/// Whether it shows as a field.
	pub(in crate::markdown) const fn is_editing(&self) -> bool {
		matches!(&self.card, Some(Card { input: Some(_), .. }))
	}

	/// The card's element.
	pub(in crate::markdown) fn pop(&self) -> Option<NodeId> {
		self.card.as_ref().map(|c| c.pop)
	}
}

/// The target and title of the link drawn by `a`, and the position at its
/// start.
fn link_at<A: 'static>(
	ed: &MarkdownEditor,
	ui: &Ui<A>,
	a: NodeId,
) -> Option<(String, Option<String>, usize)> {
	let pos = ed.editor.view().pos_from_dom(ui, a, 0, 1)?;
	let node = ed.editor.state().doc.resolve(pos).node_after()?;
	match &node.marks().get(MarkType::Link)?.attrs {
		MarkAttrs::Link { href, title } => {
			Some((href.to_string(), title.as_ref().map(ToString::to_string), pos))
		},
		MarkAttrs::None => None,
	}
}

/// The pointer is over `target`: a link starts its card's delay; off the
/// link and the card, a showing card starts hiding.
pub(super) fn hover<A: EditorHost>(ed: &mut MarkdownEditor, ui: &mut Ui<A>, target: NodeId) {
	let st = &ed.chrome.card;
	if st.card.as_ref().is_some_and(|c| inside(ui, target, c.pop)) {
		ed.chrome.card.away = None;
		return;
	}
	let root = ed.editor.root();
	let a = ui
		.closest(target, "a")
		.filter(|&a| inside(ui, a, root) && link_at(ed, ui, a).is_some());
	let now = ui.now;
	let st = &mut ed.chrome.card;
	if let Some(a) = a {
		st.away = None;
		if st.hover.is_none_or(|h| h.a != a) {
			st.hover = Some(Hover { a, since: now });
			ui.wake_at(now + HOVER_MS);
		}
	} else {
		st.hover = None;
		if st.card.is_some() && !st.is_editing() && st.away.is_none() {
			st.away = Some(now);
			ui.wake_at(now + AWAY_MS);
		}
	}
}

/// The pointer left the document: a card waiting shows no more, one
/// showing hides.
pub(super) fn leave<A: EditorHost>(ed: &mut MarkdownEditor, ui: &mut Ui<A>) {
	let now = ui.now;
	let st = &mut ed.chrome.card;
	st.hover = None;
	if st.card.is_some() && !st.is_editing() && st.away.is_none() {
		st.away = Some(now);
		ui.wake_at(now + AWAY_MS);
	}
}

/// Per frame: the rest delay and the hide delay; whether either still
/// waits.
pub(super) fn tick<A: EditorHost>(ed: &mut MarkdownEditor, ui: &mut Ui<A>, now: f64) -> bool {
	if let Some(t) = ed.chrome.card.away
		&& now - t >= AWAY_MS
	{
		close(ed, ui);
	}
	if let Some(h) = ed.chrome.card.hover
		&& !ed.chrome.card.is_editing()
		&& now - h.since >= HOVER_MS
	{
		ed.chrome.card.hover = None;
		show_hovered(ed, ui, h.a);
	}
	ed.chrome.card.hover.is_some() || ed.chrome.card.away.is_some()
}

/// Shows the card of the link drawn by `a`.
fn show_hovered<A: EditorHost>(ed: &mut MarkdownEditor, ui: &mut Ui<A>, a: NodeId) {
	if !ui.contains(a) {
		return;
	}
	let Some((href, title, at)) = link_at(ed, ui, a) else {
		return;
	};
	ui.flush();
	let under = ui.rect_now(a);
	show(ed, ui, Shown { href, title, at: Some(at), under }, false);
}

/// The editor asks for the link card (⇧⌘K): consumed.
pub(super) fn event<A: EditorHost>(ed: &mut MarkdownEditor, ui: &mut Ui<A>) -> bool {
	open(ed, ui);
	true
}

/// Opens the card as a field for the link at the selection, or to link
/// the selection (⇧⌘K, the bubble bar's Link), under the selection.
pub(in crate::markdown) fn open<A: EditorHost>(ed: &mut MarkdownEditor, ui: &mut Ui<A>) {
	let (href, title) = match ed.editor.mark_attributes(MarkType::Link) {
		Some(MarkAttrs::Link { href, title }) => (href.to_string(), title.map(|t| t.to_string())),
		_ => (String::new(), None),
	};
	ui.flush();
	let mut rects = Vec::new();
	ed.editor.selection_rects(ui, &mut rects);
	let under = rects
		.iter()
		.copied()
		.reduce(|a, b| a.union(&b))
		.or_else(|| ed.editor.caret_rect(ui))
		.or_else(|| ed.editor.node_selection_rect(ui));
	let Some(under) = under else {
		return;
	};
	ed.chrome.card.hover = None;
	show(ed, ui, Shown { href, title, at: None, under }, true);
}

/// What a card shows.
struct Shown {
	/// See [`Card::href`].
	href:  String,
	/// See [`Card::title`].
	title: Option<String>,
	/// See [`Card::at`].
	at:    Option<usize>,
	/// See [`Card::under`].
	under: Rect,
}

/// Builds the card of `shown` (a field with `editing`) in place of any
/// other.
fn show<A: EditorHost>(ed: &mut MarkdownEditor, ui: &mut Ui<A>, shown: Shown, editing: bool) {
	close(ed, ui);
	let id = ed.id;
	let pop = ui!(ui, ed.col => <div class="pop mde-card" role="dialog" aria-label={stencil_i18n::tr!("markdown_link.link")}/>).root;
	let Shown { href, title, at, under } = shown;
	let mut card = Card { pop, input: None, href, title, at, under };
	if editing {
		let input = ui.create(Tag::Input);
		ui.add_class(input, "mde-card-in");
		ui.set_attr(input, "placeholder", stencil_i18n::tr!("markdown_link.paste_or_type_a_link"));
		ui.set_attr(input, "spellcheck", "false");
		ui.set_attr(input, "aria-label", stencil_i18n::tr!("markdown_link.link_address"));
		ui.append(pop, input);
		ui.set_input_value(input, &card.href);
		card.input = Some(input);
	} else {
		ui!(ui, pop => <span class="mde-card-url" title={card.href.clone()}>{card.href.clone()}</span>);
		for (label, title, act) in [
			(
				stencil_i18n::tr!("markdown_link.edit"),
				stencil_i18n::tr!("markdown_link.edit_title"),
				Act::Edit,
			),
			(
				stencil_i18n::tr!("markdown_link.open"),
				stencil_i18n::tr!("markdown_link.open_title"),
				Act::Open,
			),
			(
				stencil_i18n::tr!("markdown_link.copy"),
				stencil_i18n::tr!("markdown_link.copy_title"),
				Act::Copy,
			),
		] {
			let b = ui!(ui, pop => <button class="btn sm quiet" title={title}>{label}</button>).root;
			ui.on(b, EventKind::Click, move |app: &mut A, ev| {
				ev.prevent();
				button(app, id, act);
			});
		}
	}
	ui.on(pop, EventKind::KeyDown, move |app: &mut A, ev| keydown(app, id, ev));
	ui.light_dismiss(pop, None, move |app: &mut A| {
		let _ = with(app, id, |ed, ui, _| close(ed, ui));
	});
	let input = card.input;
	ed.chrome.card.card = Some(card);
	ed.chrome.card.away = None;
	put(ed, ui, pop, under, Side::Below);
	if let Some(input) = input {
		ui.focus(input);
	}
	tracing::debug!(editing = input.is_some(), "md_link_card");
}

/// What a card button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
	/// Show the field.
	Edit,
	/// Open the target.
	Open,
	/// Copy the target.
	Copy,
}

/// A card button.
fn button<A: EditorHost>(app: &mut A, id: u64, act: Act) {
	let href = with(app, id, |ed, ui, _| {
		let card = ed.chrome.card.card.take()?;
		ui.remove(card.pop);
		let href = card.href.clone();
		match act {
			Act::Edit => {
				let Card { href, title, at, under, .. } = card;
				show(ed, ui, Shown { href, title, at, under }, true);
				None
			},
			Act::Open => Some(href),
			Act::Copy => {
				ui.copy(href);
				ed.focus(ui);
				None
			},
		}
	});
	if let Some(Some(href)) = href {
		app.open(id, &target_of(&href), Modifiers { primary: true, ..Modifiers::default() });
	}
}

/// Keys in the card: ⏎ in the field applies it, Esc closes the card; none
/// reaches the document.
fn keydown<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let Some(press) = ev.key_press() else {
		return;
	};
	ev.stop();
	match press.key {
		Key::Escape => {
			ev.prevent();
			let _ = with(app, id, |ed, ui, _| {
				close(ed, ui);
				ed.focus(ui);
			});
		},
		Key::Enter => {
			let mut out = Vec::new();
			let applied = with(app, id, |ed, ui, doc| {
				let card = ed.chrome.card.card.as_ref()?;
				let input = card.input?;
				let url = ui.input_value(input).trim().to_owned();
				let (at, title) = (card.at, card.title.clone());
				let keep = ed.editor.state().selection;
				close(ed, ui);
				super::source::run(ed, ui, doc, &mut out, move |cx: &mut Cx<'_>| {
					relink(cx, at, &url, title.as_deref(), keep)
				});
				ed.focus(ui);
				Some(())
			});
			if applied.flatten().is_some() {
				ev.prevent();
			}
			report(app, id, out);
		},
		_ => {},
	}
}

/// Links the link at `at` (else the link at the selection, or the
/// selection) to `url`, or unlinks it when `url` is empty; a hovered link's
/// edit keeps the selection `keep`.
fn relink(
	cx: &mut Cx<'_>,
	at: Option<usize>,
	url: &str,
	title: Option<&str>,
	keep: Selection,
) -> bool {
	if let Some(p) = at {
		set_text_selection(p, p)(cx);
	}
	extend_mark_range(MarkType::Link, None)(cx);
	let done = if url.is_empty() {
		unset_link(cx)
	} else {
		set_link(url, title)(cx)
	};
	if done && at.is_some() && !cx.dry {
		cx.tr.set_selection(keep);
	}
	done
}

/// A key in the document while the card shows: Esc closes it.
pub(super) fn key<A: EditorHost>(
	ed: &mut MarkdownEditor,
	ui: &mut Ui<A>,
	press: &KeyPress,
) -> bool {
	if press.key == Key::Escape && ed.chrome.card.is_open() {
		close(ed, ui);
		return true;
	}
	false
}

/// A press in the document: one on the card (not its controls) is the
/// card's.
pub(super) fn press<A: 'static>(ed: &MarkdownEditor, ui: &Ui<A>, target: NodeId) -> bool {
	ed.chrome
		.card
		.pop()
		.is_some_and(|pop| inside(ui, target, pop))
}

/// The scroller scrolled: a hovered card hides, a field follows the text.
pub(super) fn scrolled<A: EditorHost>(ed: &mut MarkdownEditor, ui: &mut Ui<A>) {
	ed.chrome.card.hover = None;
	if !ed.chrome.card.is_editing() {
		close(ed, ui);
	}
}

/// Closes the card (and forgets a pending one).
pub(in crate::markdown) fn close<A: 'static>(ed: &mut MarkdownEditor, ui: &mut Ui<A>) {
	let st = &mut ed.chrome.card;
	st.away = None;
	if let Some(c) = st.card.take() {
		ui.remove(c.pop);
	}
}

#[cfg(test)]
mod tests;
