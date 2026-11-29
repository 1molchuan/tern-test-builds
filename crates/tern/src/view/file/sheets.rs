//! The file page's sheets on the phone ([`super::super::phone_sheet`]):
//!
//! - **⋯** (the pane & tab sheet, [`super::super::phone_actions`]) starts with
//!   the file's own groups ([`phone_more`]): Keep as tab, Share…, Copy path,
//!   Show in Files; View: Wrap lines, View as hex; File: Line endings,
//!   Encoding, Auto-save and Revert to saved naming its scope, undoable from a
//!   toast. Phone words, no keycaps.
//! - **Jump** ([`jump`], a tap on the title): one field for a line number or a
//!   symbol, the path's folders as chips, and the outline with line numbers,
//!   the current symbol tinted. A pick closes the sheet and moves to the line.
//! - **Leaving unsaved** ([`ask_leave`], auto-save off): Save and go back ·
//!   Discard N edits · Keep editing.

use stencil_code::Mode;
use stencil_editor::FileAction;
use stencil_tern_icons::Icon;
use stencil_textbuf::encoding::Eol;
use stencil_ui::{Event, EventKind, Key, NodeId, ui};

use super::{Leave, outline};
use crate::{
	session::Pane,
	settings::AutoSave,
	view::{
		Tern,
		phone_sheet::{self, Detent, Dismiss, Row, Spec},
		touch::{self, Haptic},
	},
};

/// The phone's auto-save delay: a second after typing stops.
pub const AUTO_SAVE_MS: u32 = 1000;

/// The ⋯ sheet's title and line on file page `pane`: the file's name, and
/// its folder and size. `None` for any other pane.
pub fn phone_more_title(app: &Tern, pane: u64) -> Option<(String, String)> {
	let block = app.session.pane(pane).and_then(Pane::file)?;
	let size = app
		.files
		.doc_of_block(pane)
		.map(|d| stencil_editor::human_size(d.size));
	let folder = super::phone::folder(&block.file);
	let sub = size.map_or_else(|| folder.clone(), |s| format!("{folder} · {s}"));
	Some((block.name().to_owned(), sub))
}

/// Mounts file page `pane`'s own groups into the ⋯ sheet's page `page`
/// (before the pane's and the tab's); nothing for any other pane.
pub fn phone_more(app: &mut Tern, pane: u64, page: NodeId) {
	let Some(block) = app.session.pane(pane).and_then(Pane::file) else {
		return;
	};
	let file = block.file.clone();
	let mode = block.mode;
	let dirty = block.dirty;
	let note = block.is_note();
	let covered = app.session.covered(pane).is_some();
	let wraps = super::wraps_block(&app.session.settings, block);
	let stored = app
		.files
		.doc_of_block(pane)
		.and_then(|d| d.text.as_ref())
		.map(|t| t.borrow().meta.stored);
	let edits = edits(app, pane);
	let auto = app.session.settings.files.auto_save;
	let ui = &mut app.ui;

	let group =
		phone_sheet::group(ui, page, &stencil_i18n::tr!("files_carly.file_sheets.this_file"));
	if covered {
		Row::new(stencil_i18n::tr!("files_carly.file_sheets.keep_as_tab"))
			.icon(Icon::Pin)
			.value("in the drawer")
			.key("file-keep")
			.on_click(move |app| {
				phone_sheet::close(app);
				super::keep_as_tab(app, pane);
			})
			.mount(ui, group);
	}
	Row::new(stencil_i18n::tr!("files_carly.file_sheets.share"))
		.icon(Icon::Share)
		.key("file-share")
		.on_click(move |app| {
			phone_sheet::close(app);
			super::action(app, pane, FileAction::Share);
		})
		.mount(ui, group);
	if !note {
		Row::new(stencil_i18n::tr!("files_carly.file_sheets.copy_path"))
			.icon(Icon::Copy)
			.value("relative")
			.chevron()
			.key("file-copy-path")
			.on_click(move |app| copy_page(app, pane))
			.mount(ui, group);
		let shown = file;
		Row::new(stencil_i18n::tr!("files_carly.file_sheets.show_in_files"))
			.icon(Icon::Folder)
			.key("file-show")
			.on_click(move |app| {
				phone_sheet::close(app);
				super::phone::show_in_files(app, &shown);
			})
			.mount(ui, group);
	}

	phone_sheet::section(ui, page, &stencil_i18n::tr!("files_carly.file_sheets.view"));
	let view = phone_sheet::group(ui, page, &stencil_i18n::tr!("files_carly.file_sheets.view"));
	if mode.is_text() {
		Row::new(stencil_i18n::tr!("files_carly.file_sheets.wrap_lines"))
			.icon(Icon::AlignJustify)
			.key("file-wrap")
			.switch(wraps, move |app, _| {
				touch::haptic(app, Haptic::Selection);
				super::toggle_wrap(app, pane);
			})
			.mount(ui, view);
	}
	let (merging, raw) = app
		.stage
		.file(pane)
		.map_or((false, false), |v| (v.conflicts().is_some(), v.raw_conflicts()));
	let ui = &mut app.ui;
	if merging || raw {
		Row::new(if raw {
			stencil_i18n::tr!("files_carly.file_sheets.resolve_conflicts")
		} else {
			stencil_i18n::tr!("files_carly.file_sheets.edit_raw")
		})
		.icon(Icon::Code)
		.key("file-raw")
		.on_click(move |app| {
			phone_sheet::close(app);
			let Tern { ui, stage, .. } = app;
			if let Some(view) = stage.file_mut(pane) {
				view.set_raw_conflicts(ui, !raw);
			}
			app.render();
		})
		.mount(ui, view);
	}
	let (label, action) = if mode == Mode::Hex {
		(stencil_i18n::tr!("files_carly.file_sheets.view_as_text"), FileAction::ViewAsText)
	} else {
		(stencil_i18n::tr!("files_carly.file_sheets.view_as_hex"), FileAction::ViewAsHex)
	};
	Row::new(label)
		.icon(Icon::Binary)
		.key("file-hex")
		.on_click(move |app| {
			phone_sheet::close(app);
			super::action(app, pane, action);
		})
		.mount(ui, view);

	if let Some(stored) = stored.filter(|_| !note) {
		phone_sheet::section(ui, page, &stencil_i18n::tr!("files_carly.file_sheets.file"));
		let group = phone_sheet::group(ui, page, &stencil_i18n::tr!("files_carly.file_sheets.file"));
		let eol = match stored.eol {
			Eol::CrLf => "CRLF",
			Eol::Cr => "CR",
			_ => "LF",
		};
		Row::new(stencil_i18n::tr!("files_carly.file_sheets.line_endings"))
			.icon(Icon::CornerDownRight)
			.value(eol)
			.chevron()
			.key("file-eol")
			.on_click(move |app| entries_page(app, pane, true))
			.mount(ui, group);
		Row::new(stencil_i18n::tr!("files_carly.file_sheets.encoding"))
			.icon(Icon::Code)
			.value(stored.encoding.name())
			.chevron()
			.key("file-encoding")
			.on_click(move |app| entries_page(app, pane, false))
			.mount(ui, group);
		Row::new(stencil_i18n::tr!("files_carly.file_sheets.auto_save"))
			.icon(Icon::Check)
			.value(auto_save_text(auto))
			.chevron()
			.key("file-auto-save")
			.on_click(auto_save_page)
			.mount(ui, group);
		Row::new(stencil_i18n::tr!("files_carly.file_sheets.revert_to_saved"))
			.icon(Icon::Undo)
			.value(edits_text(edits))
			.destructive()
			.disabled(!dirty)
			.key("file-revert")
			.on_click(move |app| {
				phone_sheet::close(app);
				revert(app, pane);
			})
			.mount(ui, group);
	}
}

/// Auto-save's setting in a word.
fn auto_save_text(auto: AutoSave) -> String {
	match auto {
		AutoSave::Off => stencil_i18n::tr!("files_carly.file_sheets.off").into_owned(),
		AutoSave::AfterDelay(ms) if ms % 1000 == 0 => format!("after {} s", ms / 1000),
		AutoSave::AfterDelay(ms) => stencil_i18n::tr!("files_carly.file_sheets.after_ms_ms", ms = ms),
		AutoSave::OnFocusChange => String::from("on leaving"),
	}
}

/// `1 edit`, `3 edits`; nothing for none.
fn edits_text(n: usize) -> String {
	match n {
		0 => String::new(),
		1 => String::from("1 edit"),
		n => stencil_i18n::tr!("files_carly.file_sheets.n_edits", n = n),
	}
}

/// How many edits file block `id` holds since it was last saved (undo
/// steps; at least one while it is dirty).
fn edits(app: &Tern, id: u64) -> usize {
	let dirty = app
		.session
		.pane(id)
		.and_then(Pane::file)
		.is_some_and(|b| b.dirty);
	if !dirty {
		return 0;
	}
	app.files
		.doc_of_block(id)
		.and_then(|d| d.text.as_ref().map(|t| (t, d.saved_undo)))
		.map_or(1, |(t, saved)| t.borrow().history.undo_len().saturating_sub(saved).max(1))
}

/// Copy path's page: the absolute and the relative path, each copied by a
/// tap.
fn copy_page(app: &mut Tern, pane: u64) {
	let Some(file) = app
		.session
		.pane(pane)
		.and_then(Pane::file)
		.map(|b| b.file.clone())
	else {
		return;
	};
	let base = super::relative_base(app, &file);
	let rel = file
		.path
		.strip_prefix(&base)
		.unwrap_or(&file.path)
		.to_string_lossy()
		.into_owned();
	let abs = file.path.to_string_lossy().into_owned();
	phone_sheet::push(
		app,
		stencil_i18n::tr!("files_carly.file_sheets.copy_path"),
		move |app, page| {
			let ui = &mut app.ui;
			let group =
				phone_sheet::group(ui, page, &stencil_i18n::tr!("files_carly.file_sheets.copy_path"));
			for (label, path) in [
				(stencil_i18n::tr!("files_carly.file_sheets.relative"), rel),
				(stencil_i18n::tr!("files_carly.file_sheets.absolute"), abs),
			] {
				let copy = path.clone();
				Row::new(label)
					.value(path)
					.tall()
					.on_click(move |app| {
						phone_sheet::close(app);
						touch::haptic(app, Haptic::Success);
						super::copy_text(app, &copy);
					})
					.mount(ui, group);
			}
		},
	);
}

/// Line endings' (`eol`) or Encoding's page: the choices, the current one
/// checked.
fn entries_page(app: &mut Tern, pane: u64, eol: bool) {
	let title = if eol {
		stencil_i18n::tr!("files_carly.file_sheets.line_endings")
	} else {
		stencil_i18n::tr!("files_carly.file_sheets.encoding")
	};
	let stored = app
		.files
		.doc_of_block(pane)
		.and_then(|d| d.text.as_ref())
		.map(|t| t.borrow().meta.stored);
	let entries = if eol {
		stencil_editor::line_ending_entries(stored.map(|m| m.eol))
	} else {
		stencil_editor::encoding_entries(stored.map(|m| m.encoding))
	};
	phone_sheet::push(app, title.clone(), move |app, page| {
		let ui = &mut app.ui;
		let group = phone_sheet::group(ui, page, &title);
		for entry in entries {
			let Some(action) = entry.action else {
				continue;
			};
			let mut row = Row::new(entry.label).on_click(move |app| {
				phone_sheet::close(app);
				touch::haptic(app, Haptic::Selection);
				super::action(app, pane, action);
			});
			if entry.checked {
				row = row.value("✓");
			}
			row.mount(ui, group);
		}
	});
}

/// Auto-save's page: Off, after a second, on leaving the file.
fn auto_save_page(app: &mut Tern) {
	let now = app.session.settings.files.auto_save;
	phone_sheet::push(
		app,
		stencil_i18n::tr!("files_carly.file_sheets.auto_save"),
		move |app, page| {
			let ui = &mut app.ui;
			let group =
				phone_sheet::group(ui, page, &stencil_i18n::tr!("files_carly.file_sheets.auto_save"));
			for (label, value) in [
				(stencil_i18n::tr!("files_carly.file_sheets.off"), AutoSave::Off),
				(
					stencil_i18n::tr!("files_carly.file_sheets.a_second_after_typing_stops"),
					AutoSave::AfterDelay(AUTO_SAVE_MS),
				),
				(
					stencil_i18n::tr!("files_carly.file_sheets.on_leaving_the_file"),
					AutoSave::OnFocusChange,
				),
			] {
				let mut row = Row::new(label).on_click(move |app| {
					touch::haptic(app, Haptic::Selection);
					app.session.settings.files.auto_save = value;
					phone_sheet::pop(app);
					app.render();
				});
				if now == value {
					row = row.value("✓");
				}
				row.mount(ui, group);
			}
		},
	);
}

/// Reverts file block `id` to the saved file (one undoable edit) and offers
/// it back from an Undo toast naming the scope.
pub fn revert(app: &mut Tern, id: u64) {
	let n = edits(app, id);
	if n == 0 {
		touch::haptic(app, Haptic::Error);
		return;
	}
	let name = app
		.session
		.pane(id)
		.and_then(Pane::file)
		.map_or_default(|b| b.name().to_owned());
	touch::haptic(app, Haptic::Warning);
	super::action(app, id, FileAction::Revert);
	let text = stencil_i18n::tr!(
		"files_carly.file_sheets.reverted_edits_in_name",
		edits = edits_text(n),
		name = stencil_i18n::Arg::display(&name)
	);
	phone_sheet::undo_toast(app, &text, move |app| {
		stencil_editor::file::undo(app, id, false);
		app.render();
	});
}

/// Leaving file page `id` with unsaved text while auto-save is off: asks
/// once, naming the scope: Save and go back · Discard N edits · Keep
/// editing.
pub fn ask_leave(app: &mut Tern, id: u64) {
	let Some(name) = app
		.session
		.pane(id)
		.and_then(Pane::file)
		.map(|b| b.name().to_owned())
	else {
		return;
	};
	let n = edits(app, id).max(1);
	let title = if n == 1 {
		stencil_i18n::tr!("files_carly.file_sheets.leave_with_1_unsaved_edit").into_owned()
	} else {
		stencil_i18n::tr!("files_carly.file_sheets.leave_with_n_unsaved_edits", n = n)
	};
	touch::haptic(app, Haptic::Warning);
	let spec = Spec::new(title)
		.sub(stencil_i18n::tr!(
			"files_carly.file_sheets.name_auto_save_is_off",
			name = stencil_i18n::Arg::display(&name)
		))
		.dismiss(Dismiss::Cancel)
		.class("fp-leave")
		.at(Detent::Medium);
	phone_sheet::open(app, spec, move |app, parts| {
		let ui = &mut app.ui;
		let group =
			phone_sheet::group(ui, parts.page, &stencil_i18n::tr!("files_carly.file_sheets.leave"));
		Row::new(stencil_i18n::tr!("files_carly.file_sheets.save_and_go_back"))
			.icon(Icon::Save)
			.key("leave-save")
			.on_click(move |app| {
				phone_sheet::close(app);
				super::save_then(app, id, Leave::Close);
				app.render();
			})
			.mount(ui, group);
		Row::new(stencil_i18n::tr!("files_carly.file_sheets.discard_edits", edits = edits_text(n)))
			.icon(Icon::Trash)
			.destructive()
			.key("leave-discard")
			.on_click(move |app| {
				phone_sheet::close(app);
				touch::haptic(app, Haptic::Medium);
				super::action(app, id, FileAction::Revert);
				app.session.close_pane(id);
				app.render();
			})
			.mount(ui, group);
		Row::new(stencil_i18n::tr!("files_carly.file_sheets.keep_editing"))
			.icon(Icon::Pen)
			.key("leave-keep")
			.on_click(phone_sheet::close)
			.mount(ui, group);
	});
}

/// The Jump sheet of file page `pane`: a field for a line number (an
/// offset in hex) or a symbol, the folders as chips, the outline.
pub fn jump(app: &mut Tern, pane: u64) {
	let Some(block) = app.session.pane(pane).and_then(Pane::file) else {
		return;
	};
	let name = block.name().to_owned();
	let file = block.file.clone();
	let markdown = block.kind == stencil_code::Kind::Markdown;
	let hex = block.mode == Mode::Hex;
	let (symbols, line, lines) = app
		.files
		.doc_of_block(pane)
		.and_then(|d| d.text.clone())
		.map_or_else(
			|| (Vec::new(), 0, 0),
			|t| {
				let t = t.borrow();
				let line = app
					.stage
					.file(pane)
					.and_then(stencil_editor::FileView::text_selection)
					.map_or(0, |(sel, _)| t.text.byte_to_line(sel.head));
				(outline::outline(&t.text, markdown), line, t.text.len_lines())
			},
		);
	let current = outline::current(&symbols, line);
	let crumbs: Vec<String> = app
		.crumbs
		.trail(&file)
		.into_iter()
		.map(|s| s.label)
		.collect();
	let sub = if hex {
		name
	} else {
		stencil_i18n::tr!(
			"files_carly.file_sheets.name_line_line_of_lines",
			name = stencil_i18n::Arg::display(&name),
			line = line + 1,
			lines = lines
		)
	};
	let spec = Spec::new(stencil_i18n::tr!("files_carly.file_sheets.jump"))
		.sub(sub)
		.class("fp-jump")
		.at(Detent::Large);
	phone_sheet::open(app, spec, move |app, parts| {
		let ui = &mut app.ui;
		let placeholder = if hex {
			stencil_i18n::tr!("files_carly.file_sheets.offset_0x1f00")
		} else {
			stencil_i18n::tr!("files_carly.file_sheets.line_number_or_symbol")
		};
		let r = ui!(ui, parts.page =>
			<div class="fp-jump-f">
				<span class="fp-jump-h" aria-hidden="true">"#"</span>
				<input ref=field class="fp-jump-in" type="text" autocomplete="off" spellcheck="false"
					aria-label={stencil_i18n::tr!("files_carly.file_sheets.line_number_or_symbol")} placeholder={placeholder.clone()}/>
			</div>
		);
		let field = r.field;
		if !crumbs.is_empty() {
			let chips = ui!(ui, parts.page => <div class="fp-chips" role="list"/>).root;
			for label in crumbs {
				let shown = file.clone();
				ui!(ui, chips =>
					<button class="fp-chip tp-press tp-btn" role="listitem"
						on:click={move |app: &mut Tern, _| {
							phone_sheet::close(app);
							super::phone::show_in_files(app, &shown);
						}}><i:folder/>{label}</button>
				);
			}
		}
		let mut rows = Vec::new();
		if !symbols.is_empty() {
			phone_sheet::section(ui, parts.page, &format!("Outline {}", symbols.len()));
			let group = phone_sheet::group(
				ui,
				parts.page,
				&stencil_i18n::tr!("files_carly.file_sheets.outline"),
			);
			for (i, s) in symbols.iter().enumerate() {
				let at = s.line;
				let row = ui!(ui, group =>
					<button class="ps-row fp-sym tp-press" type="button" class:on={current == Some(i)}
						on:click={move |app: &mut Tern, _| pick(app, pane, at)}>
						<span class="fp-sym-k">{s.kind}</span>
						<span class="ps-lbl">{s.name.clone()}</span>
						<span class="ps-val">{(s.line + 1).to_string()}</span>
					</button>
				)
				.root;
				rows.push((row, s.name.to_lowercase(), s.line));
			}
		}
		let filter = rows.clone();
		ui.on(field, EventKind::Input, move |app: &mut Tern, _| {
			let q = app.ui.input_value(field).trim().to_lowercase();
			let numeric = q.chars().all(|c| c.is_ascii_digit());
			for (row, name, _) in &filter {
				let shown = q.is_empty() || numeric || name.contains(&q);
				app.ui.set_attr(*row, "hidden", !shown);
			}
		});
		ui.on(field, EventKind::KeyDown, move |app: &mut Tern, ev: &mut Event| {
			if ev.key != Some(Key::Enter) {
				return;
			}
			ev.prevent();
			let q = app.ui.input_value(field).trim().to_owned();
			if hex {
				if let Some(at) = parse_offset(&q) {
					pick_offset(app, pane, at);
				}
				return;
			}
			if let Ok(n) = q.parse::<usize>() {
				pick(app, pane, n.saturating_sub(1));
				return;
			}
			let q = q.to_lowercase();
			if let Some(&(_, _, line)) = rows.iter().find(|(_, name, _)| name.contains(&q)) {
				pick(app, pane, line);
			}
		});
	});
}

/// A Jump pick: the sheet goes, the caret moves to `line` (0-based) and
/// shows it.
fn pick(app: &mut Tern, pane: u64, line: usize) {
	phone_sheet::close(app);
	touch::haptic(app, Haptic::Selection);
	super::goto(app, pane, u32::try_from(line).unwrap_or(u32::MAX), 0);
	app.render();
}

/// A Jump pick in hex: the sheet goes, the view moves to byte `at`.
fn pick_offset(app: &mut Tern, pane: u64, at: u64) {
	phone_sheet::close(app);
	touch::haptic(app, Haptic::Selection);
	let Tern { ui, stage, .. } = app;
	if let Some(view) = stage.file_mut(pane) {
		view.hex_goto(ui, at);
	}
	app.render();
}

/// An offset as Jump takes it: decimal, or hex with `0x`.
fn parse_offset(s: &str) -> Option<u64> {
	s.strip_prefix("0x")
		.or_else(|| s.strip_prefix("0X"))
		.map_or_else(|| s.parse().ok(), |h| u64::from_str_radix(h, 16).ok())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn offsets_read_as_decimal_or_hex() {
		assert_eq!(parse_offset("4096"), Some(4096));
		assert_eq!(parse_offset("0x1f00"), Some(0x1f00));
		assert_eq!(parse_offset("0Xff"), Some(255));
		assert_eq!(parse_offset("zz"), None);
	}

	#[test]
	fn auto_save_reads_in_words() {
		assert_eq!(auto_save_text(AutoSave::Off), "Off");
		assert_eq!(auto_save_text(AutoSave::AfterDelay(1000)), "after 1 s");
		assert_eq!(auto_save_text(AutoSave::AfterDelay(800)), "after 800 ms");
		assert_eq!(edits_text(1), "1 edit");
		assert_eq!(edits_text(3), "3 edits");
	}
}
