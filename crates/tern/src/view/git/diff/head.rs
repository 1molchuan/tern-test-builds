//! The surface header, the find bar and the floating bar for picked lines.

use stencil_git::{
	model::{Scope, Whitespace},
	ops::Op,
	repo::{OpenMode, RowAction},
};
use stencil_ui::{Event, Key, NodeId, ui};

use super::{nodes, open, surface, surface_mut};
use crate::view::{
	Tern,
	git::{self, Origin, dialog, editor, fmt, menus},
};

/// What the header, find bar and picked-lines bar last showed.
#[derive(Default)]
pub struct Head {
	/// The header.
	shown: Option<HeadKey>,
	/// The find bar: open, query and hit position.
	find:  Option<FindKey>,
	/// The picked-lines bar.
	bar:   Option<BarKey>,
}

/// What the header shows.
#[derive(Clone, Debug, PartialEq, Eq)]
struct HeadKey {
	/// Path (new side).
	path:     String,
	/// Rename source.
	from:     Option<String>,
	/// Which trees.
	scope:    Scope,
	/// Diff, file or history.
	mode:     OpenMode,
	/// Added / removed lines once the diff loaded.
	stats:    Option<(u32, u32)>,
	/// Side by side.
	split:    bool,
	/// Working-tree files: whether the staged and unstaged sides exist.
	sides:    Option<(bool, bool)>,
	/// Current hunk and hunk count.
	hunks:    (usize, usize),
	/// A stage / unstage is running for this file.
	busy:     bool,
	/// Whitespace handling.
	ws:       Whitespace,
	/// Long lines wrap.
	wrap:     bool,
	/// One hunk at a time.
	one:      bool,
	/// The change is media or binary (`Media`, `Binary`, `LFS`).
	kind:     Option<&'static str>,
	/// The worktree file can be edited (in a file block).
	can_edit: bool,
}

/// What the find bar shows.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FindKey {
	/// Query.
	query: String,
	/// Current hit and hit count.
	at:    (usize, usize),
}

/// What the picked-lines bar shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BarKey {
	/// Picked change rows.
	lines:  usize,
	/// All picked rows (the copy count).
	rows:   usize,
	/// The pick is on the staged side.
	staged: bool,
}

/// Forgets what block `id`'s header showed (the surface closed).
pub fn reset(app: &mut Tern, id: u64) {
	let Some(n) = nodes(app, id) else {
		return;
	};
	if let Some(diff) = surface_mut(app, id) {
		diff.head = Head::default();
	}
	app.ui.clear_children(n.head);
	app.ui.clear_children(n.foot);
	app.ui.remove_class(n.find, "on");
	app.ui.set_input_value(n.input, "");
}

/// The header key for block `id`'s open file.
fn key(app: &Tern, id: u64) -> Option<HeadKey> {
	let repo = git::repo(app, id)?;
	let open = repo.open.as_ref()?;
	let req = &open.request;
	let doc = open.doc.as_ref().filter(|d| d.request == *req);
	let wip = matches!(req.scope, Scope::Staged | Scope::Unstaged);
	let sides = wip.then(|| {
		let file = repo.snap.working.files.iter().find(|f| f.path == req.path);
		file.map_or((false, false), |f| (f.staged.is_some(), f.unstaged.is_some()))
	});
	let busy = repo.running.iter().any(|p| {
		p.label.starts_with("Stage")
			|| p.label.starts_with("Unstage")
			|| p.label.starts_with("Discard")
	});
	let file_mode = open.mode == OpenMode::File;
	let hunks = if file_mode {
		editor::change_position(app, id).unwrap_or((0, 0))
	} else {
		(open.hunk, doc.map_or(0, |d| d.hunks.len()))
	};
	let settings = &app.session.settings.git;
	let origin = Origin::repo(repo.location());
	Some(HeadKey {
		path: req.path.clone(),
		from: req.old_path.clone().filter(|o| *o != req.path),
		scope: req.scope.clone(),
		mode: open.mode,
		stats: doc.filter(|d| !d.binary).map(|d| (d.adds, d.dels)),
		split: settings.diff_split,
		sides,
		hunks,
		busy,
		ws: repo.whitespace,
		wrap: settings.diff_wrap,
		one: settings.diff_hunk_view,
		kind: doc.and_then(|d| d.assets.as_deref()).map(|a| {
			if a.has_image() {
				"Media"
			} else if a.old.lfs_oid().is_some() || a.new.lfs_oid().is_some() {
				"LFS"
			} else {
				"Binary"
			}
		}),
		can_edit: open.home == Scope::Unstaged
			&& open.mode != OpenMode::History
			&& !open.file.as_ref().is_some_and(|f| f.binary)
			&& editor::can_edit(app, &origin, &req.path),
	})
}

/// Rebuilds block `id`'s header when what it shows changed; syncs the
/// find bar.
pub fn sync(app: &mut Tern, id: u64) {
	sync_find(app, id);
	let Some(next) = key(app, id) else {
		return;
	};
	if surface(app, id).is_some_and(|d| d.head.shown.as_ref() == Some(&next)) {
		return;
	}
	let Some(head) = nodes(app, id).map(|n| n.head) else {
		return;
	};
	let ui = &mut app.ui;
	let kept = git::keep(ui, head);
	ui.clear_children(head);
	let (dir, name) = fmt::split_path(&next.path);
	let modes = [(OpenMode::Diff, "Diff"), (OpenMode::File, "File"), (OpenMode::History, "History")];
	let at = modes.iter().position(|(m, _)| *m == next.mode).unwrap_or(0);
	let r = ui!(ui, head =>
		<div class="kd-w">
			<div class="kd-h1">
				<div class="kd-id">
					<span class="kd-fic"><i:file/></span>
					<div class="kd-path" title={next.path.clone()}>
						<span class="dir">{dir.to_owned()}</span><span class="nm">{name.to_owned()}</span>
					</div>
					<span ref=from class="kd-from"/>
					<span ref=stat class="kd-stat"/>
				</div>
				<span class="spacer"/>
				<div ref=acts class="kd-acts"/>
			</div>
			<div class="kd-h2">
				<div ref=seg class="kd-seg" class={&format!("m{at}")} role="tablist" aria-label="View">
					<span class="th"/>
				</div>
				<div ref=tools class="kd-tools"/>
				<span class="spacer"/>
				<div ref=nav class="kd-grp"/>
			</div>
		</div>
	);
	if let Some(from) = &next.from {
		ui!(ui, r.from => <span class="kd-w"><span class="old" title={format!("Renamed from {from}")}>{from.clone()}</span><i:chev-r/></span>);
	}
	match (next.kind, next.stats) {
		(Some(kind), _) => {
			ui!(ui, r.stat => <span class="kd-kind">{kind}</span>);
		},
		(None, Some((a, d))) => {
			ui!(ui, r.stat => <span class="kd-w"><b class="a">{format!("+{a}")}</b><b class="d">{format!("−{d}")}</b></span>);
		},
		(None, None) => ui.add_class(r.stat, "none"),
	}
	for (mode, label) in modes {
		let on = mode == next.mode;
		ui!(ui, r.seg =>
			<button class:on={on} role="tab" aria-selected={if on { "true" } else { "false" }} on:click={move |app: &mut Tern, _| set_mode(app, id, mode)}>{label}</button>
		);
	}
	stencil_kit::focus::roving(ui, r.seg, stencil_kit::focus::Axis::Row);
	tools(app, id, r.tools, r.nav, &next);
	actions(app, id, r.acts, &next);
	git::refocus(&mut app.ui, head, kept);
	if let Some(diff) = surface_mut(app, id) {
		diff.head.shown = Some(next);
	}
}

/// The side toggle (into `tools`); the layout toggle, hunk navigation and
/// find (into the `g` group) of block `id`'s header.
fn tools(app: &mut Tern, id: u64, tools: NodeId, g: NodeId, next: &HeadKey) {
	let ui = &mut app.ui;
	if let Some((staged, unstaged)) = next.sides {
		let on_staged = next.scope == Scope::Staged;
		let other = if on_staged { unstaged } else { staged };
		let r = ui!(ui, tools =>
			<div ref=sides class="kd-sides" class:locked={!other} title={if other { "Switch between the staged and unstaged change" } else { "This file has no change on the other side" }}>
				<button class:on={!on_staged} role="radio" aria-checked={if on_staged { "false" } else { "true" }} on:click={move |app: &mut Tern, _| toggle_scope(app, id, Scope::Unstaged)}>"Unstaged"</button>
				<button class:on={on_staged} role="radio" aria-checked={if on_staged { "true" } else { "false" }} on:click={move |app: &mut Tern, _| toggle_scope(app, id, Scope::Staged)}>"Staged"</button>
			</div>
		);
		ui.set_attr(r.sides, "role", "radiogroup");
		ui.set_attr(r.sides, "aria-label", "Side");
		if other {
			stencil_kit::focus::roving(ui, r.sides, stencil_kit::focus::Axis::Row);
		} else {
			ui.set_attr(r.sides, "aria-disabled", "true");
		}
	}
	if next.mode == OpenMode::File {
		ui!(ui, tools =>
			<button class="kd-chip" class:on={next.wrap} aria-pressed={if next.wrap { "true" } else { "false" }} title="Wrap long lines  W" aria-label="Wrap long lines"
				on:click={move |app: &mut Tern, _| toggle_wrap(app, id)}>"Wrap"</button>
		);
	} else {
		let (split, one) = (next.split, next.one);
		let formatting = next.ws == Whitespace::IgnoreFormatting;
		let ws_title = format!("Whitespace: {}  B", next.ws.label());
		ui!(ui, tools =>
			<span class="kd-w">
				<button class="kd-chip" class:on={next.ws != Whitespace::Exact} title={ws_title}
					aria-label="Cycle whitespace handling"
					on:click={move |app: &mut Tern, _| cycle_whitespace(app, id)}>
					"¶"
					if formatting { <b>"+"</b> }
					<span class="lbl">{ws_short(next.ws)}</span>
				</button>
				<button class="kd-chip" class:on={next.wrap} aria-pressed={if next.wrap { "true" } else { "false" }} title="Wrap long lines  W" aria-label="Wrap long lines"
					on:click={move |app: &mut Tern, _| toggle_wrap(app, id)}>"Wrap"</button>
			</span>
		);
		ui!(ui, g =>
			<span class="kd-w">
				<button class="icon-btn" class:on={!split} aria-pressed={if split { "false" } else { "true" }} title="Unified" aria-label="Unified view"
					on:click={move |app: &mut Tern, _| set_split(app, false)}><i:unified/></button>
				<button class="icon-btn" class:on={split} aria-pressed={if split { "true" } else { "false" }} title="Side by side" aria-label="Split view"
					on:click={move |app: &mut Tern, _| set_split(app, true)}><i:split/></button>
				<button class="icon-btn" class:on={one} aria-pressed={if one { "true" } else { "false" }} title="One change at a time" aria-label="Hunk view"
					on:click={move |app: &mut Tern, _| toggle_hunk_view(app, id)}><i:layers/></button>
				<span class="kd-sep"/>
			</span>
		);
	}
	let (cur, n) = next.hunks;
	let label = match (n, next.mode) {
		(0, _) => String::from("0/0"),
		// The whole file: changes at or above the caret (– above the first).
		(_, OpenMode::File) if cur == 0 => format!("–/{n}"),
		(_, OpenMode::File) => format!("{cur}/{n}"),
		_ => format!("{}/{n}", cur + 1),
	};
	ui!(ui, g =>
		<span class="kd-w">
			<button class="icon-btn" title="Previous change (rolls into the previous file)  ⌥↑" aria-label="Previous change"
				on:click={move |app: &mut Tern, _| hunk(app, id, -1)}><i:chev-up/></button>
			<span class="kd-hn" title="Current change">{label}</span>
			<button class="icon-btn" title="Next change (rolls into the next file)  ⌥↓" aria-label="Next change"
				on:click={move |app: &mut Tern, _| hunk(app, id, 1)}><i:chev/></button>
		</span>
	);
	let (find_title, find_label) = if next.mode == OpenMode::File {
		("Find in file  ⌘F", "Find in file")
	} else {
		("Find in diff  ⌘F", "Find in diff")
	};
	ui!(ui, g =>
		<span class="kd-w">
			<span class="kd-sep"/>
			<button class="icon-btn" title={find_title} aria-label={find_label}
				on:click={move |app: &mut Tern, _| super::open_search(app, id)}><i:search/></button>
		</span>
	);
}

/// Edit (the worktree file in a file block), stage / unstage file, open
/// in the external editor, close: block `id`'s header actions.
fn actions(app: &mut Tern, id: u64, acts: NodeId, next: &HeadKey) {
	let Some(origin) = Origin::block(app, id) else {
		return;
	};
	let ui = &mut app.ui;
	let path = next.path.clone();
	if next.can_edit {
		let (o, p) = (origin.clone(), path.clone());
		ui!(ui, acts =>
			<button class="btn sm kd-edit-btn" title="Edit the file in a file block  E"
				on:click={move |app: &mut Tern, _| editor::start(app, &o, &p)}><i:pen/>"Edit"</button>
		);
	}
	match next.scope {
		Scope::Unstaged => {
			let (o, p) = (origin.clone(), path.clone());
			let b = ui!(ui, acts =>
				<button class="btn sm kd-stage" title="Stage the whole file"
					on:click={move |app: &mut Tern, _| run(app, &o, Op::Stage(vec![p.clone()]))}><i:plus/>"Stage file"</button>
			)
			.root;
			if next.busy {
				ui.set_attr(b, "disabled", true);
			}
		},
		Scope::Staged => {
			let (o, p) = (origin.clone(), path.clone());
			let b = ui!(ui, acts =>
				<button class="btn sm kd-stage" title="Unstage the whole file"
					on:click={move |app: &mut Tern, _| run(app, &o, Op::Unstage(vec![p.clone()]))}><i:minus/>"Unstage file"</button>
			)
			.root;
			if next.busy {
				ui.set_attr(b, "disabled", true);
			}
		},
		_ => {},
	}
	let w = ui!(ui, acts => <span class="kd-w"/>).root;
	// The external editor runs on this machine, for its repositories.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	if menus::here(&origin) {
		ui!(ui, w =>
			<button class="icon-btn" title="Open in editor" aria-label="Open in editor"
				on:click={move |app: &mut Tern, _| menus::external_editor(app, &origin, Some(&path))}><i:open/></button>
		);
	}
	#[cfg(any(target_arch = "wasm32", target_os = "ios"))]
	let _ = (origin, path);
	ui!(ui, w =>
		<button class="icon-btn kd-x" title="Close  Esc" aria-label="Close"
			on:click={move |app: &mut Tern, _| { git::with_repo(app, id, |repo, _| repo.close_file()); app.render(); }}><i:x/></button>
	);
}

/// Runs `op` in `origin`'s repository.
fn run(app: &mut Tern, origin: &Origin, op: Op) {
	git::run(app, origin, op);
	app.render();
}

/// Switches block `id`'s file between Diff / File / History (remembering
/// Diff vs File).
fn set_mode(app: &mut Tern, id: u64, mode: OpenMode) {
	git::with_repo(app, id, |repo, _| repo.set_mode(mode));
	if mode != OpenMode::History {
		let file = mode == OpenMode::File;
		if app.session.settings.git.diff_file_view != file {
			app.session.settings.git.diff_file_view = file;
			app.session.save_settings();
		}
	}
	app.render();
}

/// Shows the `scope` side of block `id`'s working-tree file.
fn toggle_scope(app: &mut Tern, id: u64, scope: Scope) {
	if open(app, id).is_some_and(|o| o.request.scope != scope) {
		git::with_repo(app, id, |repo, _| repo.toggle_scope());
		app.render();
	}
}

/// Sets and persists split / unified.
fn set_split(app: &mut Tern, split: bool) {
	if app.session.settings.git.diff_split != split {
		app.session.settings.git.diff_split = split;
		app.session.save_settings();
		app.render();
	}
}

/// Steps block `id` to the next or previous hunk, rolling into the
/// adjacent file at either end.
pub fn hunk(app: &mut Tern, id: u64, delta: isize) {
	if open(app, id).is_some_and(|o| o.mode == OpenMode::File) && editor::shown(app, id) {
		// The whole file: its code view's changes; past either end, the
		// adjacent file.
		if !editor::step_change(app, id, delta) {
			git::with_repo(app, id, |repo, _| {
				repo.step_file(delta.signum(), delta < 0);
			});
			app.render();
		}
		return;
	}
	git::with_repo(app, id, |repo, _| repo.hunk_or_file(delta));
	app.render();
}

/// `]` / `[`: block `id`'s next or previous changed file.
pub fn step_file(app: &mut Tern, id: u64, delta: isize) {
	git::with_repo(app, id, |repo, _| {
		repo.step_file(delta, false);
	});
	app.render();
}

/// Cycles exact → ignore whitespace → ignore formatting (persisted; every
/// repository follows when the settings are saved).
pub fn cycle_whitespace(app: &mut Tern, _id: u64) {
	let settings = &mut app.session.settings.git;
	settings.diff_whitespace = settings.diff_whitespace.next();
	app.session.save_settings();
	app.render();
}

/// Toggles and persists wrapping long lines.
pub fn toggle_wrap(app: &mut Tern, _id: u64) {
	let settings = &mut app.session.settings.git;
	settings.diff_wrap = !settings.diff_wrap;
	app.session.save_settings();
	app.render();
}

/// Toggles and persists the one-hunk-at-a-time view.
pub fn toggle_hunk_view(app: &mut Tern, _id: u64) {
	let settings = &mut app.session.settings.git;
	settings.diff_hunk_view = !settings.diff_hunk_view;
	app.session.save_settings();
	app.render();
}

/// The whitespace chip's short label.
const fn ws_short(ws: Whitespace) -> &'static str {
	match ws {
		Whitespace::Exact => "Exact",
		Whitespace::IgnoreSpace => "No WS",
		Whitespace::IgnoreFormatting => "No fmt",
	}
}

// ------------------------------------------------------------------ find

/// Shows, hides and counts block `id`'s find bar.
fn sync_find(app: &mut Tern, id: u64) {
	let next = open(app, id)
		.and_then(|o| o.search.as_ref())
		.map(|s| FindKey { query: s.query.clone(), at: (s.cur, s.hits.len()) });
	let Some(diff) = surface(app, id) else {
		return;
	};
	if diff.head.find == next {
		return;
	}
	let n = diff.n;
	let ui = &mut app.ui;
	ui.toggle_class(n.find, "on", next.is_some());
	if let Some(k) = &next {
		if ui.input_value(n.input) != k.query {
			ui.set_input_value(n.input, &k.query);
		}
		let (cur, total) = k.at;
		let label = match total {
			_ if k.query.is_empty() => String::new(),
			0 => String::from("No matches"),
			_ => format!("{}/{total}", cur + 1),
		};
		ui.set_text(n.count, &label);
		ui.toggle_class(n.find, "miss", total == 0 && !k.query.is_empty());
	} else if ui.focused() == Some(n.input) {
		ui.blur();
	}
	if let Some(diff) = surface_mut(app, id) {
		diff.head.find = next;
	}
}

/// Block `id`'s find field changed.
pub fn find_input(app: &mut Tern, id: u64, _: &mut Event) {
	let Some(input) = nodes(app, id).map(|n| n.input) else {
		return;
	};
	let query = app.ui.input_value(input).to_owned();
	git::with_repo(app, id, |repo, _| repo.set_diff_search(Some(&query)));
	app.render();
}

/// Enter / ⇧Enter / ↑ / ↓ step, Esc closes block `id`'s find bar.
pub fn find_key(app: &mut Tern, id: u64, ev: &mut Event) {
	let delta = match ev.key {
		Some(Key::Enter) => {
			if ev.mods.shift {
				-1
			} else {
				1
			}
		},
		Some(Key::Down) => 1,
		Some(Key::Up) => -1,
		Some(Key::Escape) => {
			ev.stop();
			ev.prevent();
			find_close(app, id);
			return;
		},
		_ => return,
	};
	ev.stop();
	ev.prevent();
	find_step(app, id, delta);
}

/// Moves block `id`'s find to the next or previous hit.
pub fn find_step(app: &mut Tern, id: u64, delta: isize) {
	git::with_repo(app, id, |repo, _| repo.diff_search_step(delta));
	app.render();
}

/// Closes block `id`'s find bar.
pub fn find_close(app: &mut Tern, id: u64) {
	git::with_repo(app, id, |repo, _| repo.set_diff_search(None));
	let in_bar = nodes(app, id).is_some_and(|n| {
		app.ui
			.focused()
			.is_some_and(|f| f == n.find || app.ui.ancestors(f).any(|a| a == n.find))
	});
	app.render();
	// Focus in the closed bar goes to the diff it searched.
	if in_bar && let Some(scroll) = nodes(app, id).map(|n| n.scroll) {
		stencil_kit::focus::focus(&mut app.ui, scroll);
	}
}

// ------------------------------------------------------------ picked bar

/// Shows block `id`'s floating bar while lines are picked.
pub fn sync_bar(app: &mut Tern, id: u64) {
	let next = open(app, id).and_then(|o| {
		let staged = match o.request.scope {
			Scope::Staged => true,
			Scope::Unstaged => false,
			_ => return None,
		};
		(o.mode == OpenMode::Diff && !o.rows.is_empty()).then(|| BarKey {
			lines: o.line_selection().len(),
			rows: o.rows.len(),
			staged,
		})
	});
	let Some(origin) = Origin::block(app, id) else {
		return;
	};
	let Some(diff) = surface_mut(app, id) else {
		return;
	};
	if diff.head.bar == next {
		return;
	}
	let (foot, was) = (diff.n.foot, diff.head.bar.is_some());
	diff.head.bar = next;
	let ui = &mut app.ui;
	ui.clear_children(foot);
	let Some(k) = next else {
		return;
	};
	let lines = fmt::count(k.lines, "line", "lines");
	let r = ui!(ui, foot =>
		<div ref=bar class="kd-bar" class:again={was}>
			<span class="kd-bar-n"><b>{k.lines.to_string()}</b>{if k.lines == 1 { " line picked" } else { " lines picked" }}</span>
			<span ref=acts class="kd-bar-acts"/>
		</div>
	);
	if k.lines > 0 {
		if k.staged {
			ui!(ui, r.acts =>
				<button class="btn sm accent" title={format!("Unstage {lines}")}
					on:click={move |app: &mut Tern, _| apply(app, id, RowAction::Unstage)}><i:minus/>"Unstage lines"</button>
			);
		} else {
			ui!(ui, r.acts =>
				<span class="kd-w">
					<button class="btn sm accent" title={format!("Stage {lines}")}
						on:click={move |app: &mut Tern, _| apply(app, id, RowAction::Stage)}><i:plus/>"Stage lines"</button>
					<button class="btn sm quiet kd-bad" title={format!("Discard {lines} from the working tree")}
						on:click={move |app: &mut Tern, _| dialog::open(app, &origin, dialog::Form::DiscardRows)}><i:revert/>"Discard"</button>
				</span>
			);
		}
	}
	ui!(ui, r.acts =>
		<span class="kd-w">
			<button class="btn sm quiet" title="Copy the picked lines"
				on:click={move |app: &mut Tern, _| { let text = super::picked_text(app, id); menus::copy(app, &text); }}><i:copy/>"Copy"</button>
			<span class="kd-sep"/>
			<button class="icon-btn" title="Clear the pick" aria-label="Clear the pick"
				on:click={move |app: &mut Tern, _| { git::with_repo(app, id, |repo, _| repo.clear_rows()); app.render(); }}><i:x/></button>
		</span>
	);
}

/// Applies `action` to block `id`'s picked rows.
fn apply(app: &mut Tern, id: u64, action: RowAction) {
	git::with_repo(app, id, |repo, notes| repo.apply_rows(action, notes));
	app.render();
}
