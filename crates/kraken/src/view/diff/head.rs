//! The surface header, the find bar and the floating bar for picked lines.

use stencil_kit::Kbds;
use stencil_ui::{Event, Key, ui};

use super::{Kraken, open};
use crate::{
	git::{
		model::{Scope, Whitespace},
		ops::Op,
	},
	session::repo::{OpenMode, RowAction},
	view::{dialog, editor, fmt, menus},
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
	/// The worktree file can be edited here.
	can_edit: bool,
	/// Editing it: `(unsaved changes, saving)`.
	edit:     Option<(bool, bool)>,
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

/// Forgets what was shown (the surface closed).
pub fn reset(app: &mut Kraken) {
	let n = app.diff.n;
	app.diff.head = Head::default();
	app.ui.clear_children(n.head);
	app.ui.clear_children(n.foot);
	app.ui.remove_class(n.find, "on");
	app.ui.set_input_value(n.input, "");
}

/// The header key for the open file.
fn key(app: &Kraken) -> Option<HeadKey> {
	let repo = app.session.repo()?;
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
		editor::change_position(app).unwrap_or((0, 0))
	} else {
		(open.hunk, doc.map_or(0, |d| d.hunks.len()))
	};
	let edit = editor::editing(app).filter(|_| open.edit);
	Some(HeadKey {
		path: req.path.clone(),
		from: req.old_path.clone().filter(|o| *o != req.path),
		scope: req.scope.clone(),
		mode: open.mode,
		stats: doc.filter(|d| !d.binary).map(|d| (d.adds, d.dels)),
		split: app.session.settings.diff_split,
		sides,
		hunks,
		busy,
		ws: repo.whitespace,
		wrap: app.session.settings.diff_wrap,
		one: app.session.settings.diff_hunk_view,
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
			&& editor::can_edit(app, &req.path),
		edit,
	})
}

/// Rebuilds the header when what it shows changed; syncs the find bar.
pub fn sync(app: &mut Kraken) {
	sync_find(app);
	let Some(next) = key(app) else {
		return;
	};
	if app.diff.head.shown.as_ref() == Some(&next) {
		return;
	}
	let head = app.diff.n.head;
	let ui = &mut app.ui;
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
			<button class:on={on} role="tab" on:click={move |app: &mut Kraken, _| set_mode(app, mode)}>{label}</button>
		);
	}
	tools(app, r.tools, r.nav, &next);
	actions(app, r.acts, &next);
	app.diff.head.shown = Some(next);
}

/// The side toggle (into `tools`); the layout toggle, hunk navigation and
/// find (into the `g` group).
fn tools(app: &mut Kraken, tools: stencil_ui::NodeId, g: stencil_ui::NodeId, next: &HeadKey) {
	let ui = &mut app.ui;
	if let Some((staged, unstaged)) = next.sides {
		let on_staged = next.scope == Scope::Staged;
		let other = if on_staged { unstaged } else { staged };
		let r = ui!(ui, tools =>
			<div ref=sides class="kd-sides" class:locked={!other} title={if other { "Switch between the staged and unstaged change" } else { "This file has no change on the other side" }}>
				<button class:on={!on_staged} on:click={|app: &mut Kraken, _| toggle_scope(app, Scope::Unstaged)}>"Unstaged"</button>
				<button class:on={on_staged} on:click={|app: &mut Kraken, _| toggle_scope(app, Scope::Staged)}>"Staged"</button>
			</div>
		);
		if !other {
			ui.set_attr(r.sides, "aria-disabled", "true");
		}
	}
	if next.mode == OpenMode::File {
		ui!(ui, tools =>
			<button class="kd-chip" class:on={next.wrap} title="Wrap long lines  W" aria-label="Wrap long lines"
				on:click={|app: &mut Kraken, _| toggle_wrap(app)}>"Wrap"</button>
		);
	} else {
		let (split, one) = (next.split, next.one);
		let formatting = next.ws == Whitespace::IgnoreFormatting;
		let ws_title = format!("Whitespace: {}  B", next.ws.label());
		ui!(ui, tools =>
			<span class="kd-w">
				<button class="kd-chip" class:on={next.ws != Whitespace::Exact} title={ws_title}
					aria-label="Cycle whitespace handling"
					on:click={|app: &mut Kraken, _| cycle_whitespace(app)}>
					"¶"
					if formatting { <b>"+"</b> }
					<span class="lbl">{ws_short(next.ws)}</span>
				</button>
				<button class="kd-chip" class:on={next.wrap} title="Wrap long lines  W" aria-label="Wrap long lines"
					on:click={|app: &mut Kraken, _| toggle_wrap(app)}>"Wrap"</button>
			</span>
		);
		ui!(ui, g =>
			<span class="kd-w">
				<button class="icon-btn" class:on={!split} title="Unified" aria-label="Unified view"
					on:click={|app: &mut Kraken, _| set_split(app, false)}><i:unified/></button>
				<button class="icon-btn" class:on={split} title="Side by side" aria-label="Split view"
					on:click={|app: &mut Kraken, _| set_split(app, true)}><i:split/></button>
				<button class="icon-btn" class:on={one} title="One change at a time" aria-label="Hunk view"
					on:click={|app: &mut Kraken, _| toggle_hunk_view(app)}><i:layers/></button>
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
				on:click={|app: &mut Kraken, _| hunk(app, -1)}><i:chev-up/></button>
			<span class="kd-hn" title="Current change">{label}</span>
			<button class="icon-btn" title="Next change (rolls into the next file)  ⌥↓" aria-label="Next change"
				on:click={|app: &mut Kraken, _| hunk(app, 1)}><i:chev/></button>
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
				on:click={|app: &mut Kraken, _| super::open_search(app)}><i:search/></button>
		</span>
	);
}

/// Edit (or, while editing, the unsaved dot, Revert, Save and Done),
/// stage / unstage file, open in the editor, close.
fn actions(app: &mut Kraken, acts: stencil_ui::NodeId, next: &HeadKey) {
	let ui = &mut app.ui;
	let path = next.path.clone();
	match next.edit {
		Some((dirty, saving)) => {
			let r = ui!(ui, acts =>
				<span class="kd-edit" class:dirty={dirty} class:saving={saving}>
					<span class="kd-dot" role="img" aria-label={if saving { "Saving" } else if dirty { "Unsaved changes" } else { "Saved" }}
						title={if saving { "Saving…" } else if dirty { "Unsaved changes  ⌘S" } else { "Saved" }}/>
					<button ref=revert class="btn sm quiet" title="Revert to the saved file (undoable)"
						on:click={|app: &mut Kraken, _| editor::revert(app)}><i:revert/>"Revert"</button>
					<button ref=save class="btn sm" title="Save  ⌘S"
						on:click={|app: &mut Kraken, _| editor::save(app)}>"Save"<Kbds keys={&["⌘", "S"]}/></button>
					<button class="btn sm quiet" title="Stop editing  Esc"
						on:click={|app: &mut Kraken, _| editor::done(app)}>"Done"</button>
					<span class="kd-sep"/>
				</span>
			);
			if !dirty {
				ui.set_attr(r.revert, "disabled", true);
			}
			if !dirty || saving {
				ui.set_attr(r.save, "disabled", true);
			}
		},
		None if next.can_edit => {
			let p = path.clone();
			ui!(ui, acts =>
				<button class="btn sm kd-edit-btn" title="Edit the file here  E"
					on:click={move |app: &mut Kraken, _| editor::start(app, &p)}><i:pen/>"Edit"</button>
			);
		},
		None => {},
	}
	match next.scope {
		Scope::Unstaged => {
			let p = path.clone();
			let b = ui!(ui, acts =>
				<button class="btn sm kd-stage" title="Stage the whole file"
					on:click={move |app: &mut Kraken, _| run(app, Op::Stage(vec![p.clone()]))}><i:plus/>"Stage file"</button>
			)
			.root;
			if next.busy {
				ui.set_attr(b, "disabled", true);
			}
		},
		Scope::Staged => {
			let p = path.clone();
			let b = ui!(ui, acts =>
				<button class="btn sm kd-stage" title="Unstage the whole file"
					on:click={move |app: &mut Kraken, _| run(app, Op::Unstage(vec![p.clone()]))}><i:minus/>"Unstage file"</button>
			)
			.root;
			if next.busy {
				ui.set_attr(b, "disabled", true);
			}
		},
		_ => {},
	}
	ui!(ui, acts =>
		<span class="kd-w">
			<button class="icon-btn" title="Open in editor" aria-label="Open in editor"
				on:click={move |app: &mut Kraken, _| menus::external_editor(app, Some(&path))}><i:open/></button>
			<button class="icon-btn kd-x" title="Close  Esc" aria-label="Close"
				on:click={|app: &mut Kraken, _| { app.session.with_repo(|repo, _| repo.close_file()); app.render(); }}><i:x/></button>
		</span>
	);
}

/// Runs `op` on the active repository.
fn run(app: &mut Kraken, op: Op) {
	app.session.run(op);
	app.render();
}

/// Switches Diff / File / History (remembering Diff vs File).
fn set_mode(app: &mut Kraken, mode: OpenMode) {
	app.session.with_repo(|repo, _| repo.set_mode(mode));
	if mode != OpenMode::History {
		let file = mode == OpenMode::File;
		if app.session.settings.diff_file_view != file {
			app.session.settings.diff_file_view = file;
			app.session.save_settings();
		}
	}
	app.render();
}

/// Shows the `scope` side of a working-tree file.
fn toggle_scope(app: &mut Kraken, scope: Scope) {
	if open(app).is_some_and(|o| o.request.scope != scope) {
		app.session.with_repo(|repo, _| repo.toggle_scope());
		app.render();
	}
}

/// Sets and persists split / unified.
fn set_split(app: &mut Kraken, split: bool) {
	if app.session.settings.diff_split != split {
		app.session.settings.diff_split = split;
		app.session.save_settings();
		app.render();
	}
}

/// Steps to the next or previous hunk, rolling into the adjacent file at
/// either end.
pub fn hunk(app: &mut Kraken, delta: isize) {
	if open(app).is_some_and(|o| o.mode == OpenMode::File) && editor::shown(app) {
		// The whole file: its code view's changes; past either end, the
		// adjacent file.
		if !editor::step_change(app, delta) {
			app.session.with_repo(|repo, _| {
				repo.step_file(delta.signum(), delta < 0);
			});
			app.render();
		}
		return;
	}
	app.session.with_repo(|repo, _| repo.hunk_or_file(delta));
	app.render();
}

/// `]` / `[`: the next or previous changed file.
pub fn step_file(app: &mut Kraken, delta: isize) {
	app.session.with_repo(|repo, _| {
		repo.step_file(delta, false);
	});
	app.render();
}

/// Cycles exact → ignore whitespace → ignore formatting (persisted).
pub fn cycle_whitespace(app: &mut Kraken) {
	app.session.cycle_whitespace();
	app.render();
}

/// Toggles and persists wrapping long lines.
pub fn toggle_wrap(app: &mut Kraken) {
	app.session.settings.diff_wrap = !app.session.settings.diff_wrap;
	app.session.save_settings();
	app.render();
}

/// Toggles and persists the one-hunk-at-a-time view.
pub fn toggle_hunk_view(app: &mut Kraken) {
	app.session.settings.diff_hunk_view = !app.session.settings.diff_hunk_view;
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

/// Shows, hides and counts the find bar.
fn sync_find(app: &mut Kraken) {
	let next = open(app)
		.and_then(|o| o.search.as_ref())
		.map(|s| FindKey { query: s.query.clone(), at: (s.cur, s.hits.len()) });
	if app.diff.head.find == next {
		return;
	}
	let n = app.diff.n;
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
	app.diff.head.find = next;
}

/// The find field changed.
pub fn find_input(app: &mut Kraken, _: &mut Event) {
	let query = app.ui.input_value(app.diff.n.input).to_owned();
	app.session
		.with_repo(|repo, _| repo.set_diff_search(Some(&query)));
	app.render();
}

/// Enter / ⇧Enter / ↑ / ↓ step, Esc closes.
pub fn find_key(app: &mut Kraken, ev: &mut Event) {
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
			find_close(app);
			return;
		},
		_ => return,
	};
	ev.stop();
	ev.prevent();
	find_step(app, delta);
}

/// Moves to the next or previous hit.
pub fn find_step(app: &mut Kraken, delta: isize) {
	app.session
		.with_repo(|repo, _| repo.diff_search_step(delta));
	app.render();
}

/// Closes the find bar.
pub fn find_close(app: &mut Kraken) {
	app.session.with_repo(|repo, _| repo.set_diff_search(None));
	app.render();
}

// ------------------------------------------------------------ picked bar

/// Shows the floating bar while lines are picked.
pub fn sync_bar(app: &mut Kraken) {
	let next = open(app).and_then(|o| {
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
	if app.diff.head.bar == next {
		return;
	}
	let foot = app.diff.n.foot;
	let ui = &mut app.ui;
	let was = app.diff.head.bar.is_some();
	ui.clear_children(foot);
	app.diff.head.bar = next;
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
					on:click={|app: &mut Kraken, _| apply(app, RowAction::Unstage)}><i:minus/>"Unstage lines"</button>
			);
		} else {
			ui!(ui, r.acts =>
				<span class="kd-w">
					<button class="btn sm accent" title={format!("Stage {lines}")}
						on:click={|app: &mut Kraken, _| apply(app, RowAction::Stage)}><i:plus/>"Stage lines"</button>
					<button class="btn sm quiet kd-bad" title={format!("Discard {lines} from the working tree")}
						on:click={|app: &mut Kraken, _| dialog::open(app, dialog::Form::DiscardRows)}><i:revert/>"Discard"</button>
				</span>
			);
		}
	}
	ui!(ui, r.acts =>
		<span class="kd-w">
			<button class="btn sm quiet" title="Copy the picked lines"
				on:click={|app: &mut Kraken, _| { let text = super::picked_text(app); menus::copy(app, &text); }}><i:copy/>"Copy"</button>
			<span class="kd-sep"/>
			<button class="icon-btn" title="Clear the pick" aria-label="Clear the pick"
				on:click={|app: &mut Kraken, _| { app.session.with_repo(|repo, _| repo.clear_rows()); app.render(); }}><i:x/></button>
		</span>
	);
}

/// Applies `action` to the picked rows.
fn apply(app: &mut Kraken, action: RowAction) {
	app.session
		.with_repo(|repo, notes| repo.apply_rows(action, notes));
	app.render();
}
