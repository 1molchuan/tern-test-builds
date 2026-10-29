//! Code blocks' language chip: the language label in a code block's head
//! is a chip; pressing it opens a menu of languages under it, and choosing
//! one rewrites the block's info string (its first word; the rest of the
//! info string stays).
//!
//! The menu is clipped glass placed inside the pane with its own scroller:
//! ↑↓ move the highlight without wrapping, Home/End go to the ends, ⏎
//! chooses, Esc (or input outside it and its chip's head, a scroll of the
//! document) closes; the pointer highlights the row it moves over.

use std::sync::Arc;

use stencil_markdown::edit::{Attrs, Cx, Fence, NodeType};
use stencil_ui::{Event, EventKind, Key, NodeId, ScrollBlock, Ui, paint, ui};

use super::{
	place::Side,
	source::{inside, put, run},
};
use crate::{
	EditorHost,
	markdown::{
		MarkdownEditor,
		input::{report, with},
	},
};

/// The languages the menu offers (the info string written; empty: plain
/// text).
pub(in crate::markdown) const LANGS: &[&str] = &[
	"",
	"bash",
	"c",
	"cpp",
	"csharp",
	"css",
	"diff",
	"go",
	"html",
	"java",
	"javascript",
	"json",
	"kotlin",
	"lua",
	"markdown",
	"mermaid",
	"php",
	"python",
	"ruby",
	"rust",
	"sql",
	"swift",
	"toml",
	"tsx",
	"typescript",
	"xml",
	"yaml",
];

/// The open language menu.
pub(in crate::markdown) struct Menu {
	/// `div.mde-langs`.
	pop:   NodeId,
	/// Its rows, in [`Self::langs`] order.
	rows:  Vec<NodeId>,
	/// The languages listed.
	langs: Vec<String>,
	/// The highlighted row.
	index: usize,
	/// The position before the code block.
	pos:   usize,
}

/// The label of language `lang`.
const fn label(lang: &str) -> &str {
	if lang.is_empty() { "Plain text" } else { lang }
}

/// A press in the document: on a code block's chip it opens the menu, or
/// closes it when it is that block's; on the menu it is the menu's.
pub(super) fn press<A: EditorHost>(
	ed: &mut MarkdownEditor,
	ui: &mut Ui<A>,
	target: NodeId,
) -> bool {
	if let Some(m) = &ed.chrome.language {
		if inside(ui, target, m.pop) {
			return true;
		}
		if chip_block(ed, ui, target) == Some(m.pos) {
			close(ed, ui);
			return true;
		}
	}
	let Some(pos) = chip_block(ed, ui, target) else {
		return false;
	};
	if !ed.editor.editable() {
		return true;
	}
	let chip = ui.closest(target, ".code-head > span").unwrap_or(target);
	open(ed, ui, pos, chip);
	true
}

/// The code block whose chip is `target` (the position before it).
fn chip_block<A: 'static>(ed: &MarkdownEditor, ui: &Ui<A>, target: NodeId) -> Option<usize> {
	let head = ui.closest(target, ".code-head")?;
	if !inside(ui, head, ed.editor.root()) {
		return None;
	}
	let pos = ed.editor.view().node_from_dom(ui, head)?;
	let node = ed.editor.state().doc.node_at(pos)?;
	(node.kind() == NodeType::CodeBlock).then_some(pos)
}

/// The pointer is over `target`: a chip gets its button look and name.
pub(super) fn hover<A: EditorHost>(ed: &MarkdownEditor, ui: &mut Ui<A>, target: NodeId) {
	if !ed.editor.editable() || chip_block(ed, ui, target).is_none() {
		return;
	}
	if let Some(chip) = ui
		.closest(target, ".code-head")
		.and_then(|h| ui.children(h).first().copied())
	{
		let lang = ui.text_content(chip);
		ui.add_class(chip, "mde-chip");
		ui.set_attr(chip, "role", "button");
		ui.set_attr(chip, "aria-haspopup", "listbox");
		ui.set_attr(chip, "aria-label", format!("Language: {lang}"));
		ui.set_attr(chip, "title", "Language");
	}
}

/// Opens the menu of the code block at `pos` under `chip`. Input outside
/// it and the block's head (whose press toggles it) closes it
/// ([`Ui::light_dismiss`]).
pub(in crate::markdown) fn open<A: EditorHost>(
	ed: &mut MarkdownEditor,
	ui: &mut Ui<A>,
	pos: usize,
	chip: NodeId,
) {
	let Some(node) = ed.editor.state().doc.node_at(pos) else {
		return;
	};
	let current = node.attrs().language().unwrap_or("").to_owned();
	let mut langs: Vec<String> = LANGS.iter().map(|&l| l.to_owned()).collect();
	if !langs.iter().any(|l| l.eq_ignore_ascii_case(&current)) {
		langs.insert(1, current.clone());
	}
	let id = ed.id;
	let r = ui!(ui, ed.col =>
		<div class="pop mde-langs" role="dialog" aria-label="Language">
			<div ref=list class="mde-langs-list" role="listbox" aria-label="Language" tabindex="-1"/>
		</div>
	);
	let mut rows = Vec::with_capacity(langs.len());
	let mut index = 0;
	for (k, lang) in langs.iter().enumerate() {
		let on = lang.eq_ignore_ascii_case(&current);
		if on {
			index = k;
		}
		let row = ui!(ui, r.list =>
			<div class="mi" role="option" aria-selected={if on { "true" } else { "false" }}>{label(lang).to_owned()}</div>
		)
		.root;
		ui.toggle_class(row, "on", on);
		ui.on(row, EventKind::Click, move |app: &mut A, ev| {
			ev.prevent();
			choose(app, id, k);
		});
		ui.on(row, EventKind::PointerMove, move |app: &mut A, _| {
			let _ = with(app, id, |ed, ui, _| highlight(ed, ui, k));
		});
		rows.push(row);
	}
	ui.on(r.root, EventKind::KeyDown, move |app: &mut A, ev| keydown(app, id, ev));
	let head = ui.closest(chip, ".code-head").unwrap_or(chip);
	ui.light_dismiss(r.root, Some(head), move |app: &mut A| {
		let _ = with(app, id, |ed, ui, _| close(ed, ui));
	});
	ed.chrome.language = Some(Menu { pop: r.root, rows, langs, index, pos });
	ui.flush();
	let under = paint::client_rect(ui, chip);
	put(ed, ui, r.root, under, Side::Below);
	highlight(ed, ui, index);
	// After the press that opened it, which focuses the document.
	let list = r.list;
	ui.after(0.0, move |app: &mut A| {
		if app.ui().contains(list) {
			app.ui().focus(list);
		}
	});
	tracing::debug!(pos, "md_language_menu");
}

/// Highlights row `index`, scrolled into view as little as needed.
fn highlight<A: 'static>(ed: &mut MarkdownEditor, ui: &mut Ui<A>, index: usize) {
	let Some(m) = &mut ed.chrome.language else {
		return;
	};
	let Some(&row) = m.rows.get(index) else {
		return;
	};
	if let Some(&old) = m.rows.get(m.index) {
		ui.remove_class(old, "sel");
	}
	m.index = index;
	ui.add_class(row, "sel");
	ui.scroll_into_view(row, ScrollBlock::Nearest);
}

/// Keys in the menu: ↑↓ (no wrap), Home/End, PageUp/PageDown, ⏎, Esc;
/// none reaches the document.
fn keydown<A: EditorHost>(app: &mut A, id: u64, ev: &mut Event) {
	let Some(press) = ev.key_press() else {
		return;
	};
	ev.stop();
	ev.prevent();
	if press.key == Key::Enter {
		if let Some(Some(k)) = with(app, id, |ed, _, _| ed.chrome.language.as_ref().map(|m| m.index))
		{
			choose(app, id, k);
		}
		return;
	}
	let _ = with(app, id, |ed, ui, _| {
		let Some(m) = &ed.chrome.language else {
			return;
		};
		let (i, last) = (m.index, m.rows.len().saturating_sub(1));
		let to = match press.key {
			Key::Up => i.saturating_sub(1),
			Key::Down => (i + 1).min(last),
			Key::Home => 0,
			Key::End => last,
			Key::PageUp => i.saturating_sub(8),
			Key::PageDown => (i + 8).min(last),
			Key::Escape => {
				close(ed, ui);
				ed.focus(ui);
				return;
			},
			_ => return,
		};
		highlight(ed, ui, to);
	});
}

/// Sets the language of row `k` and closes the menu.
fn choose<A: EditorHost>(app: &mut A, id: u64, k: usize) {
	let mut out = Vec::new();
	let _ = with(app, id, |ed, ui, doc| {
		let Some(m) = &ed.chrome.language else {
			return;
		};
		let (pos, lang) = (m.pos, m.langs.get(k).cloned().unwrap_or_default());
		close(ed, ui);
		run(ed, ui, doc, &mut out, move |cx: &mut Cx<'_>| set_language(cx, pos, &lang));
		ed.focus(ui);
	});
	report(app, id, out);
}

/// Sets the language (the info string's first word) of the code block at
/// `pos` to `lang`; an indented block becomes fenced.
fn set_language(cx: &mut Cx<'_>, pos: usize, lang: &str) -> bool {
	let Some(node) = cx.doc().node_at(pos) else {
		return false;
	};
	let Attrs::Code { info, fence } = node.attrs() else {
		return false;
	};
	let rest = info.trim_start();
	let rest = rest
		.find(char::is_whitespace)
		.map_or_default(|k| &rest[k..]);
	let new = format!("{lang}{rest}");
	if *info.as_ref() == new {
		return false;
	}
	let fence = match fence {
		Fence::Indented => Fence::Backtick(3),
		f => *f,
	};
	let attrs = Attrs::Code { info: Arc::from(new.trim()), fence };
	cx.apply(|tr| tr.set_node_attrs(pos, attrs.clone()).map(|_| ()))
}

/// Closes the menu.
pub(in crate::markdown) fn close<A: 'static>(ed: &mut MarkdownEditor, ui: &mut Ui<A>) {
	if let Some(m) = ed.chrome.language.take() {
		ui.remove(m.pop);
	}
}

/// The scroller scrolled: the menu closes.
pub(super) fn scrolled<A: EditorHost>(ed: &mut MarkdownEditor, ui: &mut Ui<A>) {
	close(ed, ui);
}

#[cfg(test)]
mod tests;
