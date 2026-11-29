//! The Files pane's keyboard and pointer: navigation, selection,
//! type-ahead, opening and the tree-scoped chords (the table is
//! `view/keys.rs`'s module doc).
//!
//! Handlers are attached once to the pane (delegation): a row is found
//! from the event target through the rows' virtual container
//! (`Ui::item_index`), so rows carry no closures of their own.

use stencil_files::{
	listing::Flags,
	model::{Load, NodeIx},
	proto::Prio,
};
use stencil_kit::TYPE_AHEAD_MS;
use stencil_ui::{Event, EventKind, Key, Modifiers, NodeId, PointerButton};

use super::{FileRef, Tern, activate, file::Where, focus_rows, has_focus, scroll_to};
use crate::filetree::{self, DEEP_LIMIT, set_row_open};

/// Attaches the pane's handlers.
pub fn attach(app: &mut Tern) {
	let (root, body, input) = (app.tree.root, app.tree.body, app.tree.input);
	app.ui
		.on(body, EventKind::Scroll, |app: &mut Tern, _| super::rows::scrolled(app));
	app.ui.on(body, EventKind::PointerDown, press);
	app.ui.on(body, EventKind::DblClick, double_click);
	app.ui.on(body, EventKind::Click, click);
	app.ui.on(body, EventKind::PointerMove, hover);
	super::flyout::attach(app);
	app.ui
		.on(body, EventKind::ForceClick, |app: &mut Tern, ev: &mut Event| {
			if let Some(i) = row_at(app, ev) {
				ev.prevent();
				select_only(app, i);
				activate(app, i, Where::Glimpse, false);
			}
		});
	let sticky = app.tree.sticky;
	app.ui
		.on(sticky, EventKind::PointerDown, |app: &mut Tern, ev: &mut Event| {
			let num = |app: &Tern, n: NodeId, key: &str| {
				app.ui
					.attr(n, key)
					.and_then(|v| v.text())
					.and_then(|t| t.parse::<usize>().ok())
			};
			let Some(stuck) = app.ui.closest(ev.target, ".ft-stuck") else {
				return;
			};
			let (Some(i), Some(k)) = (num(app, stuck, "data-row"), num(app, stuck, "data-k")) else {
				return;
			};
			// VS Code: the folder scrolls back to where it sits in the stack,
			// its first rows right below; it doesn't fold.
			ev.prevent();
			select_only(app, i);
			let body = app.tree.body;
			let to = (i.saturating_sub(k)) as f32 * stencil_kit::TREE_ROW * super::zoom::factor(app);
			app.ui.set_scroll(body, 0.0, to);
			focus_rows(app);
		});
	app.ui.on(root, EventKind::KeyDown, keydown);
	app.ui
		.on(root, EventKind::FocusIn, |app: &mut Tern, _| super::sync_rows(app, false));
	app.ui.on(root, EventKind::FocusOut, |app: &mut Tern, _| {
		let root = app.tree.root;
		if app
			.ui
			.focused()
			.is_some_and(|f| f == root || app.ui.ancestors(f).any(|a| a == root))
		{
			return;
		}
		end_type_ahead(app);
		app.tree.filter_on = false;
		super::sync(app);
	});
	app.ui
		.on(input, EventKind::Input, |app: &mut Tern, ev: &mut Event| {
			let query = app.ui.input_value(ev.target).to_owned();
			filetree::set_filter(&mut app.session, &query);
			super::sync(app);
		});
	app.ui.on(input, EventKind::KeyDown, filter_key);
}

/// The row an event is over.
fn row_at(app: &Tern, ev: &Event) -> Option<usize> {
	app.ui.item_index(app.tree.items?, ev.target)
}

/// The element showing row `i`, when mounted.
fn row_node(app: &Tern, i: usize) -> Option<NodeId> {
	app.ui.item_element(app.tree.items?, i)
}

/// Rows shown now.
fn len(app: &Tern) -> usize {
	app.session
		.files
		.root()
		.map_or_default(|r| r.shown().1.len())
}

/// The cursor row.
pub fn cursor(app: &Tern) -> Option<usize> {
	app.session.files.root().and_then(|r| {
		let (tree, flat, sel) = r.shown();
		sel.cursor().and_then(|&key| flat.find(tree, key))
	})
}

/// Selects row `i` alone (cursor and anchor).
pub fn select_only(app: &mut Tern, i: usize) {
	if let Some(root) = app.session.files.root_mut() {
		let (_, flat, sel) = root.shown_mut();
		if let Some(row) = flat.get(i) {
			sel.select_only(row.tail);
		}
	}
	after_move(app, i);
}

/// After the cursor moved to `i`: redraw, keep it in view and focused.
fn after_move(app: &mut Tern, i: usize) {
	super::sync(app);
	let focus = has_focus(app) || app.ui.focused().is_none();
	// A shown row takes focus before `scroll_to` flushes styles, so its
	// focus and its selection restyle it once, not in two passes.
	if focus && let Some(node) = row_node(app, i) {
		app.ui.focus(node);
	}
	scroll_to(app, i, false);
	if focus {
		super::rows::fill(app, false, false);
		stencil_ui::settle_items(app);
		if let Some(node) = row_node(app, i) {
			app.ui.focus(node);
		}
	}
}

/// A press on a row: select (⌘ toggles, ⇧ extends), folders toggle, the
/// chevron toggles without selecting; secondary opens the menu; middle
/// opens in the background.
fn press(app: &mut Tern, ev: &mut Event) {
	let Some(i) = row_at(app, ev) else {
		// Empty area: focus the tree; a secondary press opens its menu.
		if ev.button == PointerButton::Secondary {
			ev.stop();
			super::menu::area(app, ev.x, ev.y);
		} else {
			focus_rows(app);
		}
		return;
	};
	let secondary =
		ev.button == PointerButton::Secondary || (cfg!(target_os = "macos") && ev.mods.secondary);
	if secondary {
		ev.stop();
		ev.prevent();
		let selected = app.session.files.root().is_some_and(|r| {
			let (_, flat, sel) = r.shown();
			flat.get(i).is_some_and(|row| sel.contains(&row.tail))
		});
		if !selected {
			select_only(app, i);
		}
		super::menu::rows(app, ev.x, ev.y);
		return;
	}
	if ev.button == PointerButton::Auxiliary {
		ev.prevent();
		activate(app, i, Where::Default, false);
		return;
	}
	if ev.button != PointerButton::Primary {
		return;
	}
	super::drag::arm(app, i, ev);
	let on_chevron = app.ui.closest(ev.target, ".tw").is_some();
	let segment = app.ui.closest(ev.target, ".seg").and_then(|n| {
		app.ui
			.attr(n, "data-seg")
			.and_then(|v| v.text())
			.and_then(|t| t.parse::<u16>().ok())
	});
	let m = ev.mods;
	if on_chevron {
		ev.prevent();
		toggle_row(app, i, m.alt);
		focus_rows(app);
		return;
	}
	if m.primary {
		if let Some(root) = app.session.files.root_mut() {
			let (_, flat, sel) = root.shown_mut();
			if let Some(row) = flat.get(i) {
				sel.toggle(row.tail);
			}
		}
		after_move(app, i);
		return;
	}
	if m.shift {
		if let Some(root) = app.session.files.root_mut() {
			let (_, flat, sel) = root.shown_mut();
			if let Some(row) = flat.get(i) {
				let keys: Vec<_> = flat.rows().iter().map(|r| r.tail).collect();
				sel.extend_to(row.tail, &keys);
			}
		}
		after_move(app, i);
		return;
	}
	select_only(app, i);
	if let Some(k) = segment {
		// A compact chain's segment: act on that folder.
		segment_click(app, i, k);
		return;
	}
	// Folders toggle and files preview on the click: a press that turns
	// into a drag must neither fold its folder nor show its file first.
	focus_rows(app);
}

/// A click on segment `k` of compact row `i`: the last segment acts as
/// the row (toggles it); an earlier one becomes what the row's menu and
/// operations act on (that folder), with the segment highlighted.
fn segment_click(app: &mut Tern, i: usize, k: u16) {
	let target = app.session.files.root().and_then(|root| {
		let row = root.flat.get(i)?;
		let mut at = row.tail;
		for _ in k..row.span {
			at = root.tree.parent(at);
		}
		(k < row.span).then_some(at)
	});
	if let Some(node) = target {
		app.tree.segment = Some((i, node, k));
		super::sync_rows(app, true);
	} else {
		app.tree.segment = None;
		toggle_row(app, i, false);
	}
	focus_rows(app);
}

/// A click on a row (not its chevron or a compact segment, which the
/// press handled): a folder toggles (⌥ recursively); a file glimpses
/// (with Click opens files on).
fn click(app: &mut Tern, ev: &mut Event) {
	if ev.button != PointerButton::Primary
		|| ev.clicks > 1
		|| ev.mods.primary
		|| ev.mods.shift
		|| ev.mods.secondary
	{
		return;
	}
	if app.ui.closest(ev.target, ".tw").is_some() || app.ui.closest(ev.target, ".seg").is_some() {
		return;
	}
	let Some(i) = row_at(app, ev) else { return };
	match super::row_path(app, i) {
		Some((_, _, true)) => toggle_row(app, i, ev.mods.alt),
		Some((host, path, false)) if app.session.settings.file_tree.preview_click => {
			// Its hover card, when one shows, grows into the glimpse.
			super::flyout::promote(app, &FileRef { host, path });
			activate(app, i, Where::Glimpse, false);
			focus_rows(app);
		},
		Some((_, _, false)) => super::flyout::dismiss(app),
		None => {},
	}
}

/// Double click: a file opens pinned and takes focus.
fn double_click(app: &mut Tern, ev: &mut Event) {
	let Some(i) = row_at(app, ev) else { return };
	if app.ui.closest(ev.target, ".tw").is_some() {
		return;
	}
	if let Some((_, _, false)) = super::row_path(app, i) {
		activate(app, i, Where::Default, true);
	}
}

/// The pointer resting on a closed folder prefetches its listing.
fn hover(app: &mut Tern, ev: &mut Event) {
	let Some(i) = row_at(app, ev) else {
		app.tree.hover = None;
		return;
	};
	let node = app.session.files.root().and_then(|r| {
		let (tree, flat, _) = r.shown();
		flat
			.get(i)
			.map(|row| row.tail)
			.filter(|&n| tree.kind(n).is_dir() && tree.load(n) == Load::Unloaded)
	});
	let now = app.ui.now;
	match (node, app.tree.hover) {
		(Some(n), Some((h, _))) if n == h => {},
		(Some(n), _) => {
			app.tree.hover = Some((n, now));
			app.ui.after(250.0, move |app: &mut Tern| {
				if app.tree.hover.is_some_and(|(h, _)| h == n) {
					super::prefetch(app, n);
				}
			});
		},
		(None, _) => app.tree.hover = None,
	}
	// Tooltip: the full relative path, set on hover only; a file's hover
	// card names it instead.
	if let Some(node) = row_node(app, i) {
		if let Some(old) = app.tree.titled.replace(node).filter(|&old| old != node) {
			app.ui.remove_attr(old, "title");
		}
		let card =
			!super::flyout::blocked(app) && matches!(super::row_path(app, i), Some((.., false)));
		if card {
			app.ui.remove_attr(node, "title");
		} else {
			set_title(app, node, i);
		}
	}
}

/// Sets row `i`'s tooltip on its element `node`: the entry's relative path
/// and git state.
pub(super) fn set_title(app: &mut Tern, node: NodeId, i: usize) {
	let title = app.session.files.root().and_then(|r| {
		let (tree, flat, _) = r.shown();
		flat.get(i).map(|row| {
			let mut t = String::from_utf8_lossy_owned(tree.rel(row.tail));
			if tree.flags(row.node).has(Flags::IGNORED) {
				t.push_str(" · ignored");
			}
			let st = if tree.kind(row.tail).is_dir() {
				tree.aggregate(row.tail)
			} else {
				tree.status(row.tail)
			};
			let word = st.localized_word();
			if !word.is_empty() {
				t.push_str(" · ");
				t.push_str(&word);
			}
			t
		})
	});
	match title {
		Some(title) => app.ui.set_attr(node, "title", title),
		None => app.ui.remove_attr(node, "title"),
	}
}

/// Opens or closes row `i`'s folder (`deep`: its folders too, not into
/// ignored ones, at most [`DEEP_LIMIT`] new rows).
pub fn toggle_row(app: &mut Tern, i: usize, deep: bool) {
	let now = app.ui.now;
	let view = filetree::view_of(&app.session.settings.file_tree);
	let files = &mut app.session.files;
	let Some(root) = files.root_mut() else { return };
	let filtering = root.filtering();
	let (tree, flat, _) = root.shown_mut();
	let Some(row) = flat.get(i) else { return };
	if !tree.kind(row.tail).is_dir() {
		return;
	}
	let open = tree.is_open(row.tail);
	if filtering {
		// Filter results are all open: toggling hides a folder's results.
		set_row_open(tree, row, !open);
		if open {
			flat.collapse(i);
		} else {
			flat.expand(tree, view, i);
		}
		root.follow_splices();
		files.generation += 1;
		app.render_files();
		return;
	}
	if open {
		set_row_open(&mut root.tree, row, false);
		if deep {
			close_deep(&mut root.tree, row.tail);
		}
		root.collapsed_at.insert(row.tail, now);
		root.flat.collapse(i);
		root.follow_splices();
	} else {
		set_row_open(&mut root.tree, row, true);
		if deep {
			root.deep = (std::collections::HashSet::from([row.tail]), DEEP_LIMIT);
			open_deep(root, row.tail, view);
		}
		if root.tree.load(row.tail) == Load::Loaded {
			let n = root.flat.expand(&root.tree, view, i);
			root.follow_splices();
			if deep && n >= DEEP_LIMIT {
				let (text, sub) = filetree::DEEP_STOPPED;
				stencil_kit::toast_level(&mut app.ui, stencil_kit::ToastLevel::Info, text, sub);
			}
		} else {
			let tail = row.tail;
			files.list(tail, Prio::Visible);
		}
		// Unlisted folders the deep open reached.
		if deep {
			let asks: Vec<NodeIx> = app.session.files.root().map_or_default(|r| {
				r.deep
					.0
					.iter()
					.copied()
					.filter(|&n| r.tree.load(n) != Load::Loaded)
					.collect()
			});
			for n in asks {
				app.session.files.list(n, Prio::Visible);
			}
		}
	}
	app.session.files.generation += 1;
	app.render_files();
}

/// Opens every listed, not ignored folder under `dir` (⌥→), marking the
/// unlisted ones to cascade as they list.
fn open_deep(root: &mut filetree::Root, dir: NodeIx, view: stencil_files::model::View) {
	let mut stack = vec![dir];
	let mut budget = DEEP_LIMIT;
	while let Some(at) = stack.pop() {
		root.tree.set_open(at, true);
		if root.tree.load(at) != Load::Loaded {
			root.deep.0.insert(at);
			continue;
		}
		let kids = root.tree.kids(at).len();
		if kids > budget {
			break;
		}
		budget -= kids;
		for &k in root.tree.kids(at) {
			if root.tree.kind(k).is_dir()
				&& view.shows(&root.tree, k)
				&& !root.tree.flags(k).has(Flags::IGNORED)
			{
				stack.push(k);
			}
		}
	}
	root.deep.1 = budget;
}

/// Closes every folder under `dir` (⌥←).
fn close_deep(tree: &mut stencil_files::model::Tree, dir: NodeIx) {
	let mut stack = vec![dir];
	while let Some(at) = stack.pop() {
		tree.set_open(at, false);
		for &k in tree.kids(at) {
			if tree.is_open(k) {
				stack.push(k);
			}
		}
	}
}

/// Keys in the filter field: ↓ into the results, ⏎ opens the best match,
/// Esc clears then leaves.
fn filter_key(app: &mut Tern, ev: &mut Event) {
	let Some(key) = ev.key else { return };
	match key {
		Key::Down => {
			ev.prevent();
			ev.stop();
			focus_rows(app);
		},
		Key::Enter => {
			ev.prevent();
			ev.stop();
			if let Some(i) = cursor(app) {
				let how = if ev.mods.primary {
					Where::Beside
				} else {
					Where::Default
				};
				activate(app, i, how, true);
			}
		},
		Key::Escape => {
			ev.prevent();
			ev.stop();
			escape_filter(app);
		},
		_ => {},
	}
}

/// Esc in the filter: clears the query (the real tree reveals the result
/// that had the cursor), else leaves the field.
fn escape_filter(app: &mut Tern) {
	let input = app.tree.input;
	if app.ui.input_value(input).is_empty() {
		app.tree.filter_on = false;
		focus_rows(app);
		return;
	}
	let target = app.session.files.root().and_then(|r| {
		let f = r.filter.as_ref().filter(|f| f.answered)?;
		let key = *f.sel.cursor()?;
		Some(f.tree.rel(key))
	});
	app.ui.set_input_value(input, "");
	filetree::set_filter(&mut app.session, "");
	if let Some(rel) = target {
		filetree::reveal(&mut app.session, rel, true);
	} else if let Some(scroll) = app.session.files.root().map(|r| r.scroll) {
		let (body, to) = (app.tree.body, scroll * super::zoom::factor(app));
		app.ui.set_scroll(body, 0.0, to);
	}
	app.tree.filter_on = true;
	super::sync(app);
}

/// Opens the filter (⌘F or /).
pub fn open_filter(app: &mut Tern) {
	end_type_ahead(app);
	app.tree.filter_on = true;
	super::sync(app);
	let input = app.tree.input;
	app.ui.focus(input);
	app.ui.select_input(input);
}

/// Keys with focus in the pane (not in the filter field or rename), on
/// the Files tab (a git tab's body handles its own).
fn keydown(app: &mut Tern, ev: &mut Event) {
	let Some(key) = ev.key else { return };
	if app.ui.closest(ev.target, "input").is_some()
		|| super::tab(app) != crate::filetree::FilesTab::Files
	{
		return;
	}
	// A header button or page tab keeps its own keys (⏎/Space click it, the
	// tab strip's arrows rove); Esc still leaves the pane.
	if app.ui.closest(ev.target, "button").is_some() {
		if key == Key::Escape && ev.mods == Modifiers::default() {
			ev.prevent();
			ev.stop();
			escape(app);
		}
		return;
	}
	// The keymap's focus keys (⌥⌘ arrows) move focus out of the pane, not
	// the tree's cursor (`commands::focus_dir`).
	if let Some(press) = ev.key_press()
		&& matches!(
			crate::view::keys::resolve(app, &press),
			Some(crate::view::keys::Resolved::Run(crate::view::keymap::Action::Focus(_)))
		) {
		return;
	}
	// Keys never animate: the rows a key folds just show (`sync_rows`).
	app.tree.keyed = true;
	let handled = tree_key(app, key, ev.mods, ev.time);
	app.tree.keyed = false;
	if handled {
		ev.prevent();
		ev.stop();
	}
}

/// A key the tree handles; `false` leaves it to the global table.
fn tree_key(app: &mut Tern, key: Key, m: Modifiers, now: f64) -> bool {
	let n = len(app);
	let cur = cursor(app);
	let (cmd, shift, alt, ctrl) = (m.primary, m.shift, m.alt, m.secondary);
	let step = |app: &mut Tern, to: usize, extend: bool| {
		if let Some(root) = app.session.files.root_mut() {
			let (_, flat, sel) = root.shown_mut();
			if let Some(row) = flat.get(to) {
				if extend {
					let keys: Vec<_> = flat.rows().iter().map(|r| r.tail).collect();
					sel.extend_to(row.tail, &keys);
				} else {
					sel.select_only(row.tail);
				}
			}
		}
		after_move(app, to);
		if !extend {
			super::follow_glimpse(app, to);
		}
	};
	match key {
		Key::Down if !cmd && !alt => {
			let to = cur.map_or_default(|c| (c + 1).min(n.saturating_sub(1)));
			if n > 0 {
				step(app, to, shift);
			}
			true
		},
		Key::Up if !cmd && !alt => {
			let to = cur.map_or_default(|c| c.saturating_sub(1));
			if n > 0 {
				step(app, to, shift);
			}
			true
		},
		Key::Down | Key::Up if alt && !cmd => {
			if let Some(c) = cur
				&& let Some(to) = sibling(app, c, matches!(key, Key::Down))
			{
				step(app, to, shift);
			}
			true
		},
		Key::Up if cmd => {
			if let Some(c) = cur
				&& let Some(p) = parent_row(app, c)
			{
				step(app, p, false);
			}
			true
		},
		Key::Down if cmd => {
			if let Some(c) = cur {
				open_selection(app, Where::Default, true);
				let _ = c;
			}
			true
		},
		Key::Right if cmd => {
			expand_all(app);
			true
		},
		Key::Left if cmd => {
			super::collapse_all(app);
			true
		},
		Key::Right => {
			let Some(c) = cur else { return true };
			let Some((_, _, dir)) = super::row_path(app, c) else {
				return true;
			};
			if !dir {
				return true;
			}
			let open = row_open(app, c);
			if alt || !open {
				if !open || alt {
					toggle_row(app, c, alt);
				}
			} else if c + 1 < len(app) && is_child(app, c) {
				step(app, c + 1, false);
			}
			true
		},
		Key::Left => {
			let Some(c) = cur else { return true };
			if row_open(app, c) {
				toggle_row(app, c, alt);
			} else if let Some(p) = parent_row(app, c) {
				step(app, p, false);
			}
			true
		},
		Key::Home => {
			if n > 0 {
				step(app, 0, shift);
			}
			true
		},
		Key::End => {
			if n > 0 {
				step(app, n - 1, shift);
			}
			true
		},
		Key::PageDown | Key::PageUp => {
			let page = app.tree.items.map_or(10, |items| {
				stencil_kit::rows::visible(&app.ui, items, app.tree.body)
					.len()
					.max(2)
					- 1
			});
			let to = match key {
				Key::PageDown => cur.map_or_default(|c| (c + page).min(n.saturating_sub(1))),
				_ => cur.map_or_default(|c| c.saturating_sub(page)),
			};
			if n > 0 {
				step(app, to, shift);
			}
			true
		},
		Key::Enter if cmd && alt => {
			open_selection(app, Where::Tab, true);
			true
		},
		Key::Enter if cmd => {
			open_selection(app, Where::Beside, true);
			true
		},
		Key::Enter if alt => {
			super::ops::insert_paths(app);
			true
		},
		Key::Enter if shift => {
			super::ops::cd_here(app);
			true
		},
		Key::Enter => {
			if let Some(c) = cur {
				match super::row_path(app, c) {
					Some((_, _, true)) => toggle_row(app, c, false),
					Some(_) => open_selection(app, Where::Default, true),
					None => {},
				}
			}
			true
		},
		Key::Escape => escape(app),
		Key::Backspace if cmd => {
			super::ops::trash_selection(app);
			true
		},
		Key::F(2) if !cmd => {
			super::ops::rename_cursor(app);
			true
		},
		Key::Char(c) if cmd => cmd_char(app, c, shift, alt, ctrl),
		Key::Space | Key::Char(' ') if app.tree.ta_buf.buffer().is_empty() => {
			if let Some(c) = cur {
				super::ops::toggle_glimpse(app, c);
			}
			true
		},
		Key::Space if !ctrl && !alt => {
			type_ahead(app, ' ', now);
			true
		},
		Key::Char('/') if app.tree.ta_buf.buffer().is_empty() && !ctrl => {
			open_filter(app);
			true
		},
		Key::Char(ch) if !ctrl && !alt => {
			type_ahead(app, ch, now);
			true
		},
		_ => false,
	}
}

/// ⌘ chords with tree focus.
fn cmd_char(app: &mut Tern, c: char, shift: bool, alt: bool, ctrl: bool) -> bool {
	if ctrl {
		return false;
	}
	match c.to_ascii_lowercase() {
		'a' => {
			if let Some(root) = app.session.files.root_mut() {
				let (_, flat, sel) = root.shown_mut();
				let keys: Vec<_> = flat.rows().iter().map(|r| r.tail).collect();
				sel.select_all(&keys);
			}
			super::sync(app);
			true
		},
		'f' => {
			open_filter(app);
			true
		},
		'c' if alt => {
			super::ops::copy_paths(app, shift);
			true
		},
		'c' => {
			super::ops::copy(app, false);
			true
		},
		'x' => {
			super::ops::copy(app, true);
			true
		},
		'v' => {
			super::ops::paste(app);
			true
		},
		'z' => {
			super::ops::undo(app, shift);
			true
		},
		'n' => {
			super::ops::new_entry(app, shift);
			true
		},
		't' if !shift => {
			super::ops::new_tab_here(app);
			true
		},
		'r' if alt => {
			super::ops::reveal_in_finder(app);
			true
		},
		'o' if shift => {
			super::open_folder(app);
			true
		},
		'.' | '>' if shift => {
			app.session.settings.file_tree.hidden = !app.session.settings.file_tree.hidden;
			app.session.save_settings();
			app.render();
			true
		},
		'w' if !shift && !alt => {
			super::toggle(app);
			true
		},
		_ => false,
	}
}

/// Esc: one layer at a time — a pane's drag, the glimpse, the cut,
/// multi-selection to the cursor, the filter, then focus back to the
/// focused block.
fn escape(app: &mut Tern) -> bool {
	if crate::view::panedrag::cancel(app) || crate::view::glimpse::escape(app) {
		return true;
	}
	if app.session.files.cut.take().is_some() {
		app.session.files.generation += 1;
		super::sync(app);
		return true;
	}
	let many = app
		.session
		.files
		.root()
		.is_some_and(|r| r.shown().2.len() > 1);
	if many {
		if let Some(root) = app.session.files.root_mut() {
			root.shown_mut().2.clear_to_cursor();
		}
		super::sync(app);
		return true;
	}
	if app.session.files.root().is_some_and(|r| r.filter.is_some()) {
		escape_filter(app);
		return true;
	}
	app.ui.blur();
	app.render();
	super::super::stage::focus_grid(app);
	true
}

/// Types into the type-ahead buffer and moves to the next matching row.
fn type_ahead(app: &mut Tern, ch: char, now: f64) {
	app.tree.ta_buf.expire(now);
	let buffer = app.tree.ta_buf.push(ch, now).to_owned();
	let cur = cursor(app).unwrap_or(0);
	let found = app.session.files.root().and_then(|r| {
		let (tree, flat, _) = r.shown();
		find_prefix(&app.tree.ta_buf, flat.len(), cur, |i| {
			flat.get(i).map(|row| tree.name_str(row.node))
		})
	});
	let ta = app.tree.ta;
	app.ui.set_text(ta, &buffer);
	app.ui.add_class(ta, "on");
	if let Some(i) = found {
		app.ui.remove_class(ta, "miss");
		select_only(app, i);
	} else {
		app.ui.add_class(ta, "miss");
		app.system.beep();
	}
	// The last key's timer ends the buffer (a later key re-arms it); the
	// frame clock may lag the timer, so the deadline decides, not `now`.
	let deadline = app.tree.ta_buf.deadline();
	app.ui.after(TYPE_AHEAD_MS, move |app: &mut Tern| {
		if app.tree.ta_buf.deadline() == deadline {
			end_type_ahead(app);
		}
	});
}

/// Empties the type-ahead buffer and hides its chip.
fn end_type_ahead(app: &mut Tern) {
	app.tree.ta_buf.clear();
	let ta = app.tree.ta;
	app.ui.remove_class(ta, "on");
	app.ui.remove_class(ta, "miss");
}

/// Type-ahead's next row among `n` from `from` whose name starts with the
/// buffer, case-insensitively (Finder: a repeated single character cycles
/// from the row after the cursor; longer buffers include the cursor).
/// Visible rows only: type-ahead never loads anything.
fn find_prefix<'a>(
	ta: &stencil_kit::TypeAhead,
	n: usize,
	from: usize,
	name: impl Fn(usize) -> Option<std::borrow::Cow<'a, str>>,
) -> Option<usize> {
	let buffer = ta.buffer();
	let cycle = ta.is_cycle();
	let first = buffer.chars().next()?;
	let starts = |label: &str| {
		if cycle {
			return label
				.chars()
				.next()
				.is_some_and(|c| c.to_lowercase().eq(first.to_lowercase()));
		}
		let mut l = label.chars().flat_map(char::to_lowercase);
		buffer
			.chars()
			.flat_map(char::to_lowercase)
			.all(|b| l.next() == Some(b))
	};
	(0..n)
		.map(|k| (from + k + usize::from(cycle)) % n)
		.find(|&i| name(i).is_some_and(|label| starts(&label)))
}

/// Whether row `i`'s folder shows open.
fn row_open(app: &Tern, i: usize) -> bool {
	app.session.files.root().is_some_and(|r| {
		let (tree, flat, _) = r.shown();
		flat
			.get(i)
			.is_some_and(|row| tree.kind(row.tail).is_dir() && tree.is_open(row.tail))
	})
}

/// Whether row `i + 1` is inside row `i`.
fn is_child(app: &Tern, i: usize) -> bool {
	app.session.files.root().is_some_and(|r| {
		let flat = r.shown().1;
		matches!((flat.get(i), flat.get(i + 1)), (Some(a), Some(b)) if b.depth > a.depth)
	})
}

/// The row of row `i`'s folder.
fn parent_row(app: &Tern, i: usize) -> Option<usize> {
	let flat = app.session.files.root()?.shown().1;
	let depth = flat.get(i)?.depth;
	(0..i)
		.rev()
		.find(|&j| flat.get(j).is_some_and(|r| r.depth < depth))
}

/// The next (`down`) or previous sibling of row `i`, skipping subtrees.
fn sibling(app: &Tern, i: usize, down: bool) -> Option<usize> {
	let flat = app.session.files.root()?.shown().1;
	let depth = flat.get(i)?.depth;
	if down {
		let end = flat.subtree_end(i);
		flat.get(end).filter(|r| r.depth == depth).map(|_| end)
	} else {
		(0..i)
			.rev()
			.find(|&j| flat.get(j).is_some_and(|r| r.depth <= depth))
			.filter(|&j| flat.get(j).is_some_and(|r| r.depth == depth))
	}
}

/// ⌘→: opens every listed folder.
fn expand_all(app: &mut Tern) {
	let view = filetree::view_of(&app.session.settings.file_tree);
	if let Some(root) = app.session.files.root_mut() {
		let mut stack = vec![root.tree.root()];
		while let Some(at) = stack.pop() {
			for j in 0..root.tree.kids(at).len() {
				let k = root.tree.kids(at)[j];
				if root.tree.kind(k).is_dir() && root.tree.load(k) == Load::Loaded {
					root.tree.set_open(k, true);
					stack.push(k);
				}
			}
		}
		root.rebuild(view);
		root.sel.clear();
	}
	app.session.files.generation += 1;
	app.render_files();
}

/// Opens the selected files (at most 20) per `how`.
pub fn open_selection(app: &mut Tern, how: Where, focus_editor: bool) {
	let rows = app.session.files.root().map_or_default(filetree::top_most);
	let files: Vec<usize> = rows
		.into_iter()
		.filter(|&i| super::row_path(app, i).is_some_and(|(_, _, d)| !d))
		.collect();
	if files.len() > 20 {
		stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Info,
			&stencil_i18n::tr!("files_carly.files_input.opened_the_first_20_files"),
			"",
		);
	}
	for (k, i) in files.into_iter().take(20).enumerate() {
		let how = if k == 0 { how } else { Where::Beside };
		activate(app, i, how, focus_editor);
	}
}

impl Tern {
	/// Re-syncs only the Files pane (its own changes don't re-render the
	/// chrome).
	pub fn render_files(&mut self) {
		super::sync(self);
	}
}
