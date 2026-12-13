//! Keyboard navigation and shortcuts for the Files (Explorer) block.

use stencil_ui::{Event, Key};

use super::ops;
use crate::{session::explorer::ViewMode, view::Tern};

/// Handles `KeyDown` inside an Explorer block.
pub fn on_key(app: &mut Tern, pane_id: u64, ev: &mut Event) {
	let Some(key) = ev.key else {
		return;
	};

	// While an inline input (path bar, filter/search, or inline rename) has
	// focus, let it own normal typing keys and only intercept Escape / global
	// view-chrome shortcuts if appropriate.
	let input_focused = app
		.stage
		.explorer(pane_id)
		.is_some_and(|v| v.input_has_focus(&app.ui));
	if input_focused {
		if key == Key::Escape {
			if let Some(view) = app.stage.explorer_mut(pane_id) {
				if view.renaming.is_some() {
					ops::cancel_rename(app, pane_id);
					super::focus_content(app, pane_id);
					ev.prevent();
					ev.stop();
					return;
				}
				if view.editing_path {
					view.editing_path = false;
					app.render();
					super::focus_content(app, pane_id);
					ev.prevent();
					ev.stop();
					return;
				}
			}
			// Clear filter if focused on filter box.
			super::clear_filter(app, pane_id);
			super::focus_content(app, pane_id);
			ev.prevent();
			ev.stop();
		}
		return;
	}

	let primary = ev.mods.primary;
	let shift = ev.mods.shift;
	let alt = ev.mods.alt;

	// Full-pane Quick Look overlay shortcuts
	let ql_open = app
		.stage
		.explorer(pane_id)
		.is_some_and(|v| v.quicklook_open);
	if ql_open {
		match key {
			Key::Escape | Key::Char(' ') if !primary => {
				super::toggle_quicklook(app, pane_id);
				ev.prevent();
				ev.stop();
				return;
			},
			Key::Down | Key::Right if !primary => {
				move_selection(app, pane_id, 1, false);
				ev.prevent();
				ev.stop();
				return;
			},
			Key::Up | Key::Left if !primary => {
				move_selection(app, pane_id, -1, false);
				ev.prevent();
				ev.stop();
				return;
			},
			Key::Enter if !primary => {
				if let Some(entry) = app
					.stage
					.explorer(pane_id)
					.and_then(|v| v.primary_selected().cloned())
				{
					super::toggle_quicklook(app, pane_id);
					ops::activate_entry(app, pane_id, &entry, alt);
				}
				ev.prevent();
				ev.stop();
				return;
			},
			_ => {},
		}
	}

	// Primary-modifier (⌘ / ⌃) shortcuts
	if primary {
		match key {
			Key::Char('1') => set_mode(app, pane_id, ViewMode::List),
			Key::Char('2') => set_mode(app, pane_id, ViewMode::Grid),
			Key::Char('3') => set_mode(app, pane_id, ViewMode::Columns),
			Key::Char('4') => set_mode(app, pane_id, ViewMode::Gallery),
			Key::Char('f') | Key::Char('F') => super::focus_filter(app, pane_id),
			Key::Char('l') | Key::Char('L') => super::start_path_edit(app, pane_id),
			Key::Char('[') => ops::go_back(app, pane_id),
			Key::Char(']') => ops::go_forward(app, pane_id),
			Key::Up => ops::go_up(app, pane_id),
			Key::Char('a') | Key::Char('A') => select_all(app, pane_id),
			Key::Char('c') | Key::Char('C') => ops::copy_selected(app, pane_id),
			Key::Char('x') | Key::Char('X') => ops::cut_selected(app, pane_id),
			Key::Char('v') | Key::Char('V') => ops::paste_into(app, pane_id, None),
			Key::Char('d') | Key::Char('D') => ops::duplicate_selected(app, pane_id),
			Key::Char('n') | Key::Char('N') if shift => ops::create_new(app, pane_id, true),
			Key::Char('z') | Key::Char('Z') if shift => ops::redo(app, pane_id),
			Key::Char('z') | Key::Char('Z') => ops::undo(app, pane_id),
			Key::Char('r') | Key::Char('R') => {
				if let Some(v) = app.stage.explorer_mut(pane_id) {
					v.backend.refresh();
				}
				app.render();
			},
			Key::Char('.') => {
				app.session.update_explorer(pane_id, |b| {
					b.show_hidden = !b.show_hidden;
				});
				app.render();
			},
			Key::Char('p') | Key::Char('P') if alt => {
				app.session.update_explorer(pane_id, |b| {
					b.preview_open = !b.preview_open;
				});
				app.render();
			},
			Key::Char('s') | Key::Char('S') if alt => {
				app.session.update_explorer(pane_id, |b| {
					b.sidebar_open = !b.sidebar_open;
				});
				app.render();
			},
			Key::Backspace | Key::Delete => ops::trash_selected(app, pane_id),
			_ => return,
		}
		ev.prevent();
		ev.stop();
		return;
	}

	// Unmodified navigation & actions
	let mode = app
		.session
		.pane(pane_id)
		.and_then(|p| p.explorer())
		.map_or(ViewMode::List, |b| b.mode);

	match key {
		Key::Down => {
			let step = if mode == ViewMode::Grid {
				grid_columns(app, pane_id) as isize
			} else {
				1
			};
			move_selection(app, pane_id, step, shift);
		},
		Key::Up => {
			let step = if mode == ViewMode::Grid {
				-(grid_columns(app, pane_id) as isize)
			} else {
				-1
			};
			move_selection(app, pane_id, step, shift);
		},
		Key::Right => match mode {
			ViewMode::Grid | ViewMode::Gallery => move_selection(app, pane_id, 1, shift),
			ViewMode::Columns | ViewMode::List => {
				if let Some(entry) = app
					.stage
					.explorer(pane_id)
					.and_then(|v| v.primary_selected().cloned())
					&& entry.is_dir()
				{
					ops::navigate(app, pane_id, entry.path);
				}
			},
		},
		Key::Left => match mode {
			ViewMode::Grid | ViewMode::Gallery => move_selection(app, pane_id, -1, shift),
			ViewMode::Columns | ViewMode::List => ops::go_up(app, pane_id),
		},
		Key::Home => jump_selection(app, pane_id, true, shift),
		Key::End => jump_selection(app, pane_id, false, shift),
		Key::Enter => {
			if let Some(entry) = app
				.stage
				.explorer(pane_id)
				.and_then(|v| v.primary_selected().cloned())
			{
				ops::activate_entry(app, pane_id, &entry, alt);
			}
		},
		Key::Char(' ') => super::toggle_quicklook(app, pane_id),
		Key::Backspace => ops::go_up(app, pane_id),
		Key::F(2) => ops::start_rename(app, pane_id, None),
		Key::Char('/') => super::focus_filter(app, pane_id),
		Key::Escape => {
			if let Some(view) = app.stage.explorer_mut(pane_id) {
				if !view.filter.is_empty() {
					super::clear_filter(app, pane_id);
				} else {
					view.selected.clear();
					app.render();
				}
			}
		},
		// Type-ahead jump by starting character
		Key::Char(ch) if !ch.is_control() && !alt => {
			type_ahead(app, pane_id, ch);
		},
		_ => return,
	}
	ev.prevent();
	ev.stop();
}

fn set_mode(app: &mut Tern, pane_id: u64, mode: ViewMode) {
	app.session.update_explorer(pane_id, |b| b.mode = mode);
	app.render();
}

fn select_all(app: &mut Tern, pane_id: u64) {
	if let Some(view) = app.stage.explorer_mut(pane_id) {
		view.selected.clear();
		for entry in &view.visible {
			view.selected.insert(entry.path.clone());
		}
		if view.cursor.is_none() && !view.visible.is_empty() {
			view.cursor = Some(0);
		}
	}
	app.render();
}

fn move_selection(app: &mut Tern, pane_id: u64, delta: isize, extend: bool) {
	let Some(view) = app.stage.explorer_mut(pane_id) else {
		return;
	};
	let len = view.visible.len();
	if len == 0 {
		return;
	}
	let next = match view.cursor {
		Some(cur) => {
			let target = cur as isize + delta;
			target.clamp(0, (len - 1) as isize) as usize
		},
		None => {
			if delta >= 0 {
				0
			} else {
				len - 1
			}
		},
	};
	apply_cursor(view, next, extend);
	app.render();
}

fn jump_selection(app: &mut Tern, pane_id: u64, start: bool, extend: bool) {
	let Some(view) = app.stage.explorer_mut(pane_id) else {
		return;
	};
	let len = view.visible.len();
	if len == 0 {
		return;
	}
	let next = if start { 0 } else { len - 1 };
	apply_cursor(view, next, extend);
	app.render();
}

fn apply_cursor(view: &mut super::ExplorerView, next: usize, extend: bool) {
	if extend {
		let anchor = view.anchor.unwrap_or(view.cursor.unwrap_or(next));
		view.anchor = Some(anchor);
		view.selected.clear();
		let (lo, hi) = if anchor <= next {
			(anchor, next)
		} else {
			(next, anchor)
		};
		for i in lo..=hi {
			if let Some(e) = view.visible.get(i) {
				view.selected.insert(e.path.clone());
			}
		}
	} else {
		view.selected.clear();
		view.anchor = Some(next);
		if let Some(e) = view.visible.get(next) {
			view.selected.insert(e.path.clone());
		}
	}
	view.cursor = Some(next);
	view.scroll_cursor_into_view = true;
}

fn type_ahead(app: &mut Tern, pane_id: u64, ch: char) {
	let now = app.ui.now;
	let Some(view) = app.stage.explorer_mut(pane_id) else {
		return;
	};
	if now - view.type_ahead_at > 750.0 {
		view.type_ahead.clear();
	}
	view.type_ahead_at = now;
	view.type_ahead.push(ch.to_ascii_lowercase());
	let prefix = view.type_ahead.clone();
	let found = view
		.visible
		.iter()
		.position(|e| e.name.to_ascii_lowercase().starts_with(&prefix));
	if let Some(idx) = found {
		apply_cursor(view, idx, false);
		app.render();
	}
}

fn grid_columns(app: &mut Tern, pane_id: u64) -> usize {
	let Some(stage_el) = app.stage.explorer(pane_id).map(|v| v.stage_el) else {
		return 1;
	};
	let stage_w = app.ui.rect(stage_el).w;
	let tile = app
		.session
		.pane(pane_id)
		.and_then(|p| p.explorer())
		.map_or(108.0, |b| f32::from(b.grid_size));
	let zoom = crate::view::zoom::factor(app);
	let stride = (tile + 10.0) * zoom;
	if stride <= 0.0 || stage_w <= 0.0 {
		return 4;
	}
	((stage_w - 24.0 * zoom) / stride).floor().max(1.0) as usize
}
