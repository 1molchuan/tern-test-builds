//! The surface header, the find bar and the floating bar for picked lines.

use stencil_i18n::tr;
use stencil_code::find::{FindDirection, FindOption, FindTarget};
use stencil_git::{
	model::{Scope, Whitespace},
	ops::Op,
	repo::{OpenMode, PendingKind, RowAction},
};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, Key, NodeId, ui};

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
	/// The change is media or binary (`Media`, `Binary`, `LFS`).
	kind:     Option<std::borrow::Cow<'static, str>>,
	/// The worktree file can be edited (in a file block).
	can_edit: bool,
	/// The block is a review: its sheet switches sides, and closing the
	/// file closes the review.
	review:   bool,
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
	/// The pick is on the staged side (`Some(true)`) or the unstaged one;
	/// `None` in a commit or range, which stages nothing.
	staged: Option<bool>,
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
		file.map_or_default(|f| (f.staged.is_some(), f.unstaged.is_some()))
	});
	let busy = repo
		.running
		.iter()
		.any(|p| repo.pending_kind(p.ticket) == Some(PendingKind::Worktree));
	let file_mode = open.mode == OpenMode::File;
	let hunks = if file_mode {
		editor::change_position(app, id).unwrap_or((0, 0))
	} else {
		(open.hunk, doc.map_or_default(|d| d.hunks.len()))
	};
	let origin = Origin::repo(repo.location());
	Some(HeadKey {
		path: req.path.clone(),
		from: req.old_path.clone().filter(|o| *o != req.path),
		scope: req.scope.clone(),
		mode: open.mode,
		stats: doc.filter(|d| !d.binary).map(|d| (d.adds, d.dels)),
		split: super::splits(app),
		sides,
		hunks,
		busy,
		ws: repo.whitespace,
		wrap: super::wraps(app),
		kind: doc
			.and_then(|d| d.assets.as_deref())
			.map(|a| super::media::change_kind(a, &req.path)),
		can_edit: open.home == Scope::Unstaged
			&& open.mode != OpenMode::History
			&& !open.file.as_ref().is_some_and(|f| f.binary)
			&& editor::can_edit(app, &origin, &req.path),
		review: git::review::is(app, id),
	})
}

/// Rebuilds block `id`'s header when what it shows changed; syncs the
/// find bar.
pub fn sync(app: &mut Tern, id: u64) {
	sync_find(app, id);
	if crate::view::phone::on(app) {
		if let Some(diff) = surface_mut(app, id) {
			diff.head.shown = None;
		}
		super::phone::sync_head(app, id);
		return;
	}
	super::phone::reset(app, id);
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
				<div ref=seg/>
				<div ref=tools class="kd-tools"/>
				<span class="spacer"/>
				<div ref=nav class="kd-grp"/>
			</div>
		</div>
	);
	if let Some(from) = &next.from {
		ui!(ui, r.from => <span class="kd-w"><span class="old" title={tr!("git.diff_head.renamed_from_from", from = from)}>{from.clone()}</span><i:chev-r/></span>);
	}
	match (next.kind.as_deref(), next.stats) {
		(Some(kind), _) => {
			ui!(ui, r.stat => <span class="kd-kind">{kind}</span>);
		},
		(None, Some((a, d))) => {
			let stat = ui!(ui, r.stat => <span class="kd-w"/>);
			super::super::patch_view::diffstat(
				ui,
				stat.root,
				stencil_diff::patch::Diffstat {
					added:   usize::try_from(a).expect("diffstat count fits usize"),
					removed: usize::try_from(d).expect("diffstat count fits usize"),
				},
				super::super::patch_view::Zeros::Show,
			);
		},
		(None, None) => ui.add_class(r.stat, "none"),
	}
	let selected = modes
		.iter()
		.find(|(mode, _)| *mode == next.mode)
		.map_or("Diff", |(_, label)| *label);
	let seg = stencil_kit::Segmented::default()
		.option("Diff", tr!("git.diff_head.diff"))
		.option("File", tr!("git.diff_head.file"))
		.option("History", tr!("git.diff_head.history"))
		.value(selected)
		.on_change(move |app: &mut Tern, value| {
			let mode = match value {
				"File" => OpenMode::File,
				"History" => OpenMode::History,
				_ => OpenMode::Diff,
			};
			set_mode(app, id, mode);
		})
		.mount(ui, r.seg);
	ui.add_class(seg.root, "kd-seg");
	ui.set_attr(seg.root, "aria-label", tr!("git.diff_head.view"));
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
	if let Some((staged, unstaged)) = next.sides.filter(|_| !next.review) {
		let on_staged = next.scope == Scope::Staged;
		let other = if on_staged { unstaged } else { staged };
		let sides = stencil_kit::Segmented::default()
			.option("unstaged", tr!("git.diff_head.unstaged"))
			.option("staged", tr!("git.diff_head.staged"))
			.value(if on_staged { "staged" } else { "unstaged" })
			.on_change(move |app: &mut Tern, value| {
				if other {
					toggle_scope(
						app,
						id,
						if value == "staged" {
							Scope::Staged
						} else {
							Scope::Unstaged
						},
					);
				}
			})
			.mount(ui, tools);
		ui.add_class(sides.root, "kd-sides");
		ui.toggle_class(sides.root, "locked", !other);
		ui.set_attr(sides.root, "aria-label", tr!("git.diff_head.side"));
		ui.set_attr(
			sides.root,
			"title",
			if other {
				tr!("git.diff_head.switch_between_the_staged_and_unstaged")
			} else {
				tr!("git.diff_head.this_file_has_no_change_on")
			},
		);
		if !other {
			ui.set_attr(sides.root, "aria-disabled", "true");
		}
	}
	if next.mode == OpenMode::File {
		ui!(ui, tools =>
			<button class="kd-chip" class:on={next.wrap} aria-pressed={if next.wrap { "true" } else { "false" }} title={tr!("git.diff_head.wrap_long_lines_w")} aria-label={tr!("git.diff_head.wrap_long_lines")}
				on:click={move |app: &mut Tern, _| toggle_wrap(app, id)}>{tr!("git.diff_head.wrap")}</button>
		);
	} else {
		let split = next.split;
		let formatting = next.ws == Whitespace::IgnoreFormatting;
		let ws_title = tr!("git.diff_head.whitespace_value_b", value = next.ws.label());
		ui!(ui, tools =>
			<span class="kd-w">
				<button class="kd-chip" class:on={next.ws != Whitespace::Exact} title={ws_title}
					aria-label={tr!("git.diff_head.cycle_whitespace_handling")}
					on:click={move |app: &mut Tern, _| cycle_whitespace(app, id)}>
					"¶"
					if formatting { <b>"+"</b> }
					<span class="lbl">{ws_short(next.ws)}</span>
				</button>
				<button class="kd-chip" class:on={next.wrap} aria-pressed={if next.wrap { "true" } else { "false" }} title={tr!("git.diff_head.wrap_long_lines_w")} aria-label={tr!("git.diff_head.wrap_long_lines")}
					on:click={move |app: &mut Tern, _| toggle_wrap(app, id)}>{tr!("git.diff_head.wrap")}</button>
			</span>
		);
		ui!(ui, g =>
			<span class="kd-w">
				<button class="icon-btn kd-lay-u" class:on={!split} aria-pressed={if split { "false" } else { "true" }} title={tr!("git.diff_head.unified")} aria-label={tr!("git.diff_head.unified_view")}
					on:click={move |app: &mut Tern, _| set_split(app, false)}><i:unified/></button>
				<button class="icon-btn kd-lay-s" class:on={split} aria-pressed={if split { "true" } else { "false" }} title={tr!("git.diff_head.side_by_side")} aria-label={tr!("git.diff_head.split_view")}
					on:click={move |app: &mut Tern, _| set_split(app, true)}><i:split/></button>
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
			<button class="icon-btn" title={crate::view::git::titled(
				&tr!("git.diff_head.previous_change_rolls_into_the_previous"),
				crate::view::keymap::GitKey::PrevHunk,
			)} aria-label={tr!("git.diff_head.previous_change")}
				on:click={move |app: &mut Tern, _| hunk(app, id, -1)}><i:chev-up/></button>
			<span class="kd-hn" title={tr!("git.diff_head.current_change")}>{label}</span>
			<button class="icon-btn" title={crate::view::git::titled(
				&tr!("git.diff_head.next_change_rolls_into_the_next"),
				crate::view::keymap::GitKey::NextHunk,
			)} aria-label={tr!("git.diff_head.next_change")}
				on:click={move |app: &mut Tern, _| hunk(app, id, 1)}><i:chev/></button>
		</span>
	);
	let find_label = if next.mode == OpenMode::File {
		tr!("git.diff_head.find_in_file")
	} else {
		tr!("git.diff_head.find_in_diff")
	};
	ui!(ui, g =>
		<span class="kd-w">
			<span class="kd-sep"/>
			<button class="icon-btn" title={crate::view::git::titled(&find_label, crate::view::keymap::GitKey::Find)} aria-label={find_label}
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
			<button class="btn sm kd-edit-btn" title={tr!("git.diff_head.edit_the_file_in_a_file")}
				on:click={move |app: &mut Tern, _| editor::start(app, &o, &p)}><i:pen/>{tr!("git.diff_head.edit")}</button>
		);
	}
	match next.scope {
		Scope::Unstaged => {
			let (o, p) = (origin.clone(), path.clone());
			let b = ui!(ui, acts =>
				<button class="btn sm kd-stage" title={tr!("git.diff_head.stage_the_whole_file")}
					on:click={move |app: &mut Tern, _| run(app, &o, Op::Stage(vec![p.clone()]))}><i:plus/>{tr!("git.diff_head.stage_file")}</button>
			)
			.root;
			if next.busy {
				ui.set_attr(b, "disabled", true);
			}
		},
		Scope::Staged => {
			let (o, p) = (origin.clone(), path.clone());
			let b = ui!(ui, acts =>
				<button class="btn sm kd-stage" title={tr!("git.diff_head.unstage_the_whole_file")}
					on:click={move |app: &mut Tern, _| run(app, &o, Op::Unstage(vec![p.clone()]))}><i:minus/>{tr!("git.diff_head.unstage_file")}</button>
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
	#[cfg(desktop)]
	if menus::here(&origin) {
		ui!(ui, w =>
			<button class="icon-btn" title={tr!("git.diff_head.open_in_editor")} aria-label={tr!("git.diff_head.open_in_editor")}
				on:click={move |app: &mut Tern, _| menus::external_editor(app, &origin, Some(&path))}><i:open/></button>
		);
	}
	#[cfg(not(desktop))]
	let _ = (origin, path);
	if !next.review {
		ui!(ui, w =>
			<button class="icon-btn kd-x" title={tr!("git.diff_head.close_esc")} aria-label={tr!("git.diff_head.close")}
				on:click={move |app: &mut Tern, _| { git::with_repo(app, id, |repo, _| repo.close_file()); app.render(); }}><i:x/></button>
		);
	}
}

/// Runs `op` in `origin`'s repository.
fn run(app: &mut Tern, origin: &Origin, op: Op) {
	git::run(app, origin, op);
	app.render();
}

/// Switches block `id`'s file between Diff / File / History (remembering
/// Diff vs File).
pub(super) fn set_mode(app: &mut Tern, id: u64, mode: OpenMode) {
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
pub(super) fn toggle_scope(app: &mut Tern, id: u64, scope: Scope) {
	if open(app, id).is_some_and(|o| o.request.scope != scope) {
		git::with_repo(app, id, |repo, _| repo.toggle_scope());
		app.render();
	}
}

/// Sets and persists split / unified.
pub(super) fn set_split(app: &mut Tern, split: bool) {
	let phone = crate::view::phone::on(app);
	let git = &mut app.session.settings.git;
	let on = if phone {
		&mut git.phone_diff_split
	} else {
		&mut git.diff_split
	};
	if *on != split {
		*on = split;
		app.session.save_settings();
		app.render();
	}
}

/// Steps block `id` to the next or previous hunk, rolling into the
/// adjacent file at either end (a review's: of its side,
/// [`git::review::step_change`]).
pub fn hunk(app: &mut Tern, id: u64, delta: isize) {
	let review = git::review::is(app, id);
	if open(app, id).is_some_and(|o| o.mode == OpenMode::File) && editor::shown(app, id) {
		// The whole file: its code view's changes; past either end, the
		// adjacent file.
		if editor::step_change(app, id, delta) {
			return;
		}
		if review {
			git::review::step_file(app, id, delta);
			return;
		}
		git::with_repo(app, id, |repo, _| {
			repo.step_file(delta.signum(), delta < 0);
		});
		app.render();
		return;
	}
	if review {
		git::review::step_change(app, id, delta);
		return;
	}
	git::with_repo(app, id, |repo, _| repo.hunk_or_file(delta));
	app.render();
}

/// `]` / `[`: block `id`'s next or previous changed file (a review's: of
/// its side).
pub fn step_file(app: &mut Tern, id: u64, delta: isize) {
	if git::review::is(app, id) {
		git::review::step_file(app, id, delta);
		return;
	}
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
	let phone = crate::view::phone::on(app);
	let settings = &mut app.session.settings.git;
	let on = if phone {
		&mut settings.phone_diff_wrap
	} else {
		&mut settings.diff_wrap
	};
	*on = !*on;
	app.session.save_settings();
	app.render();
}

/// The whitespace chip's short label.
fn ws_short(ws: Whitespace) -> std::borrow::Cow<'static, str> {
	match ws {
		Whitespace::Exact => tr!("git.diff_head.exact"),
		Whitespace::IgnoreSpace => tr!("git.diff_head.no_ws"),
		Whitespace::IgnoreFormatting => tr!("git.diff_head.no_fmt"),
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
			0 => tr!("git.diff_head.no_matches").into_owned(),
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

/// The diff search engine behind the shared find bar.
#[derive(Clone, Copy)]
pub(super) struct DiffFind;

impl FindTarget<Tern> for DiffFind {
	type Id = u64;

	fn changed(self, app: &mut Tern, id: u64) {
		find_input(app, id);
	}

	fn toggle(self, _app: &mut Tern, _id: u64, _option: FindOption) {}

	fn step(self, app: &mut Tern, id: u64, direction: FindDirection) {
		find_step(
			app,
			id,
			if direction == FindDirection::Next {
				1
			} else {
				-1
			},
		);
	}

	fn close(self, app: &mut Tern, id: u64) {
		find_close(app, id);
	}
}

/// Block `id`'s find field changed.
fn find_input(app: &mut Tern, id: u64) {
	let Some(input) = nodes(app, id).map(|n| n.input) else {
		return;
	};
	let query = app.ui.input_value(input).to_owned();
	git::with_repo(app, id, |repo, _| repo.set_diff_search(Some(&query)));
	app.render();
}

/// Arrow keys step through block `id`'s find results.
pub(super) fn find_arrow(app: &mut Tern, id: u64, ev: &mut Event) {
	let delta = match ev.key {
		Some(Key::Down) => 1,
		Some(Key::Up) => -1,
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
	if crate::view::phone::on(app) {
		if let Some(diff) = surface_mut(app, id) {
			diff.head.bar = None;
		}
		super::phone::sync_bar(app, id);
		return;
	}
	// The composer of a comment on them stands in its place.
	let composing = super::comments::drafting(app, id);
	let review = git::review::is(app, id);
	let next = open(app, id).filter(|_| !composing).and_then(|o| {
		let staged = match o.request.scope {
			Scope::Staged => Some(true),
			Scope::Unstaged => Some(false),
			Scope::Commit(_) | Scope::Range { .. } | Scope::Compare { .. } => None,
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
	let lines = tr!("git.diff_head.count_plural_one_line_other_lines", count = k.lines);
	let r = ui!(ui, foot =>
		<div ref=bar class="kd-bar" class:again={was}>
			<span class="kd-bar-n"><b>{k.lines.to_string()}</b>{tr!("git.diff_head.line_picked", count = k.lines)}</span>
			<span ref=acts class="kd-bar-acts"/>
		</div>
	);
	if let Some(staged) = k.staged.filter(|_| k.lines > 0) {
		if staged {
			ui!(ui, r.acts =>
				<button class="btn sm" title={tr!("git.diff_head.unstage_lines_2", lines = &lines)}
					on:click={move |app: &mut Tern, _| apply(app, id, RowAction::Unstage)}><i:minus/>{tr!("git.diff_head.unstage_lines")}</button>
			);
		} else {
			ui!(ui, r.acts =>
				<span class="kd-w">
					<button class="btn sm" title={tr!("git.diff_head.stage_lines_2", lines = &lines)}
						on:click={move |app: &mut Tern, _| apply(app, id, RowAction::Stage)}><i:plus/>{tr!("git.diff_head.stage_lines")}</button>
					<button class="btn sm quiet kd-bad" title={tr!("git.diff_head.discard_lines_from_the_working_tree", lines = &lines)}
						on:click={move |app: &mut Tern, _| dialog::open(app, &origin, dialog::Form::DiscardRows)}><i:revert/>{tr!("git.diff_head.discard")}</button>
				</span>
			);
		}
	}
	if review {
		ui!(ui, r.acts =>
			<button class="btn sm quiet" title={tr!("git.diff_head.comment_on_the_picked_lines_c")}
				on:click={move |app: &mut Tern, _| super::comment(app, id)}><i:message/>{tr!("git.diff_head.comment")}</button>
		);
	}
	ui!(ui, r.acts =>
		<span class="kd-w">
			<button class="btn sm quiet" title={tr!("git.diff_head.copy_the_picked_lines")}
				on:click={move |app: &mut Tern, _| { let text = super::picked_text(app, id); menus::copy(app, &text); }}><i:copy/>{tr!("git.diff_head.copy")}</button>
			<span class="kd-sep"/>
			<button class="icon-btn" title={tr!("git.diff_head.clear_the_pick")} aria-label={tr!("git.diff_head.clear_the_pick")}
				on:click={move |app: &mut Tern, _| { git::with_repo(app, id, |repo, _| repo.clear_rows()); app.render(); }}><i:x/></button>
		</span>
	);
}

/// Applies `action` to block `id`'s picked rows.
fn apply(app: &mut Tern, id: u64, action: RowAction) {
	git::with_repo(app, id, |repo, notes| repo.apply_rows(action, notes));
	app.render();
}
