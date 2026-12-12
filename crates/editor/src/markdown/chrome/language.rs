//! Code blocks' language chip: the language label in a code block's head
//! is a chip; pressing it opens a menu of languages under it, and choosing
//! one rewrites the block's info string (its first word; the rest of the
//! info string stays).
//!
//! A host that can give the menu more languages
//! ([`EditorHost::adds_languages`]) gets an "Add a language…" last row,
//! which closes the menu and asks it ([`EditorHost::add_language`]).
//!
//! The menu is clipped glass placed inside the pane with its own scroller:
//! ↑↓ move the highlight without wrapping, Home/End go to the ends, ⏎
//! chooses, Esc (or input outside it and its chip's head, a scroll of the
//! document) closes; the pointer highlights the row it moves over.

use std::sync::Arc;

use stencil_kit::{
	AttachedPopover, Listbox, ListboxHandle, ListboxReveal, ListboxRow, Popover, PopoverDismiss,
};
use stencil_markdown::edit::{Attrs, Cx, Fence, NodeType};
use stencil_ui::{Component, Event, EventKind, Key, NodeId, Ui, placement::Side, ui};

use super::source::{inside, put, run};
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
	/// Registered overlay.
	layer: AttachedPopover,
	/// The languages listed.
	langs: Vec<String>,
	/// "Add a language…" follows them.
	add:   bool,
	/// The highlighted row.
	index: usize,
	/// The position before the code block.
	pos:   usize,
}

/// A press in the document: on a code block's chip it opens the menu, or
/// closes it when it is that block's; on the menu it is the menu's.
pub(super) fn press<A: EditorHost>(
	ed: &mut MarkdownEditor,
	ui: &mut Ui<A>,
	target: NodeId,
	adds: bool,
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
	open(ed, ui, pos, chip, adds);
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
		ui.set_attr(chip, "aria-label", stencil_i18n::tr!("markdown_language.current", lang = lang));
		ui.set_attr(chip, "title", stencil_i18n::tr!("markdown_language.language"));
	}
}

/// Opens the menu of the code block at `pos` under `chip`, ending with
/// "Add a language…" when `add`. Input outside it and the block's head
/// (whose press toggles it) closes it ([`Ui::light_dismiss`]).
pub(in crate::markdown) fn open<A: EditorHost>(
	ed: &mut MarkdownEditor,
	ui: &mut Ui<A>,
	pos: usize,
	chip: NodeId,
	add: bool,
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
		<div class="pop mde-langs" role="dialog" aria-label={stencil_i18n::tr!("markdown_language.language")}>
			<div ref=list class="mde-langs-list" role="listbox" aria-label={stencil_i18n::tr!("markdown_language.language")} tabindex="-1"/>
		</div>
	);
	ui.remove(r.list);
	let index = langs
		.iter()
		.position(|lang| lang.eq_ignore_ascii_case(&current))
		.unwrap_or(0);
	let mut rows: Vec<ListboxRow> = langs
		.iter()
		.map(|lang| ListboxRow {
			label: if lang.is_empty() {
				stencil_i18n::tr!("markdown_language.plain_text").into_owned()
			} else {
				lang.clone()
			},
			selected: lang.eq_ignore_ascii_case(&current),
			..ListboxRow::default()
		})
		.collect();
	let adder = langs.len();
	if add {
		rows.push(ListboxRow {
			label: stencil_i18n::tr!("markdown_language.add_language").into_owned(),
			..ListboxRow::default()
		});
	}
	let list = Listbox::new(rows)
		.class("mde-langs-list")
		.row_class("mi")
		.row_slot(move |ui, row, k| {
			ui.toggle_class(row, "on", k == index);
			ui.toggle_class(row, "mde-langs-add", k == adder);
		})
		.on_activate(move |app: &mut A, k, _activation| choose(app, id, *k))
		.on_select(move |app: &mut A, k| {
			let _ = with(app, id, |ed, _, _| {
				if let Some(menu) = &mut ed.chrome.language {
					menu.index = *k;
				}
			});
		})
		.mount(ui, r.root);
	ui.set_attr(list.root, "aria-label", stencil_i18n::tr!("markdown_language.language"));
	ui.set_attr(list.root, "tabindex", "-1");
	ui.on(r.root, EventKind::KeyDown, move |app: &mut A, ev| keydown(app, id, list, ev));
	let head = ui.closest(chip, ".code-head").unwrap_or(chip);
	let layer = Popover::new()
		.dismiss(PopoverDismiss::Light { invoker: Some(head) })
		.on_close(move |app: &mut A| {
			let _ = with(app, id, |ed, ui, _| close(ed, ui));
		})
		.attach(ui, r.root);
	ed.chrome.language = Some(Menu { pop: r.root, layer, langs, add, index, pos });
	ui.flush();
	let under = ui.rect_now(chip);
	put(ed, ui, r.root, under, Side::Below);
	// After the press that opened it, which focuses the document.
	ui.after(0.0, move |app: &mut A| {
		if app.ui().contains(list.root) {
			list.select(app, Some(index), ListboxReveal::Nearest);
			app.ui().focus(list.root);
		}
	});
	tracing::debug!(pos, "md_language_menu");
}

/// Keys in the menu: ↑↓ (no wrap), Home/End, PageUp/PageDown, ⏎, Esc;
/// none reaches the document.
fn keydown<A: EditorHost>(app: &mut A, id: u64, list: ListboxHandle<A>, ev: &mut Event) {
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
	let to = with(app, id, |ed, ui, _| {
		let m = ed.chrome.language.as_ref()?;
		let (i, last) = (m.index, (m.langs.len() + usize::from(m.add)).saturating_sub(1));
		match press.key {
			Key::Up => Some(i.saturating_sub(1)),
			Key::Down => Some((i + 1).min(last)),
			Key::Home => Some(0),
			Key::End => Some(last),
			Key::PageUp => Some(i.saturating_sub(8)),
			Key::PageDown => Some((i + 8).min(last)),
			Key::Escape => {
				close(ed, ui);
				ed.focus(ui);
				None
			},
			_ => None,
		}
	})
	.flatten();
	if let Some(to) = to {
		list.select(app, Some(to), ListboxReveal::Nearest);
	}
}

/// Sets the language of row `k` and closes the menu; the row after the
/// languages ("Add a language…") asks the host instead.
fn choose<A: EditorHost>(app: &mut A, id: u64, k: usize) {
	let mut out = Vec::new();
	let adding = with(app, id, |ed, ui, doc| {
		let m = ed.chrome.language.as_ref()?;
		let (pos, lang, adding) = (m.pos, m.langs.get(k).cloned(), m.add && k == m.langs.len());
		close(ed, ui);
		if let Some(lang) = lang {
			run(ed, ui, doc, &mut out, move |cx: &mut Cx<'_>| set_language(cx, pos, &lang));
		}
		ed.focus(ui);
		Some(adding)
	})
	.flatten();
	report(app, id, out);
	if adding == Some(true) {
		app.add_language(id);
	}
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
		m.layer.close(ui);
		ui.remove(m.pop);
	}
}

/// The scroller scrolled: the menu closes.
pub(super) fn scrolled<A: EditorHost>(ed: &mut MarkdownEditor, ui: &mut Ui<A>) {
	close(ed, ui);
}

#[cfg(test)]
mod tests;
