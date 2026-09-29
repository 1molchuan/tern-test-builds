//! The ⌘K palette: one fuzzy finder over commands, branches, tabs and
//! recent repositories, loaded commits and changed files.
//!
//! Scopes narrow it ([`Scope`]): ⌘K opens everything, ⇧⌘P / F1 commands
//! only (the diff editor's commands first while a diff is open), the branch
//! crumb branches, ⇧⌘A tabs. Tab / ⇧Tab and the pills under the field
//! switch scope; Backspace in an empty field widens back to everything.
//! ↑/↓ (⌃N/⌃P) move, Enter runs, Esc or a press outside closes. What is
//! listed and how it ranks lives in [`source`]; this module renders it and
//! runs the chosen [`Action`].

mod source;

use stencil_kit::{Kbd, Kbds};
use stencil_ui::{Event, Key, NodeId, ScrollBlock, Tag, Ui, ui};

use self::source::{Action, Context, Hint, Lead, OpenCtx, RecentCtx, RepoCtx, Section, TabCtx};
use super::{Kraken, dialog, dialog::Form, menus, prefs};
use crate::{
	git::{
		model::{DiffRequest, ResetMode, Scope as DiffScope},
		ops::Op,
	},
	session::{
		notes::Level,
		repo::{OpenMode, RepoSession, RowAction, Selection, Travel},
	},
};

/// What the palette lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scope {
	/// Everything, a few of each group until a query narrows it.
	#[default]
	All,
	/// Commands only (the diff editor's first while a diff is open).
	Commands,
	/// Branches to check out.
	Branches,
	/// Open tabs and recent repositories.
	Tabs,
	/// Loaded commits.
	Commits,
	/// Changed working-tree files.
	Files,
}

impl Scope {
	/// Pill order (Tab cycles through it).
	const ALL: [Self; 6] =
		[Self::All, Self::Commands, Self::Branches, Self::Commits, Self::Files, Self::Tabs];

	/// Pill label.
	const fn label(self) -> &'static str {
		match self {
			Self::All => "All",
			Self::Commands => "Commands",
			Self::Branches => "Branches",
			Self::Tabs => "Tabs",
			Self::Commits => "Commits",
			Self::Files => "Changes",
		}
	}

	/// Field placeholder.
	const fn placeholder(self) -> &'static str {
		match self {
			Self::All => "Search commands, branches, commits and files…",
			Self::Commands => "Run a command…",
			Self::Branches => "Switch to a branch…",
			Self::Tabs => "Switch tab or open a recent repository…",
			Self::Commits => "Find a commit by message, author or SHA…",
			Self::Files => "Open a changed file…",
		}
	}

	/// The scope `step` pills away, wrapping.
	fn cycle(self, step: isize) -> Self {
		let at = Self::ALL.iter().position(|&s| s == self).unwrap_or(0);
		let n = Self::ALL.len() as isize;
		Self::ALL[(at as isize + step).rem_euclid(n) as usize]
	}
}

/// The mounted palette and its state.
#[derive(Default)]
pub struct Palette {
	/// `#pal`, the backdrop; `[hidden]` while closed.
	root:    NodeId,
	/// The query field.
	input:   NodeId,
	/// Scope pills, parallel to [`Scope::ALL`].
	pills:   Vec<NodeId>,
	/// The scrolling list.
	list:    NodeId,
	/// Result count in the footer.
	count:   NodeId,
	/// Showing.
	open:    bool,
	/// Current scope.
	scope:   Scope,
	/// Selected row.
	sel:     usize,
	/// Row actions in list order.
	actions: Vec<Action>,
	/// `.ck-item` rows, parallel to `actions`.
	rows:    Vec<NodeId>,
	/// Session and repository versions last rendered.
	shown:   (u64, u64),
}

/// Opens the palette at `scope` with an empty query (switches scope when
/// already open).
pub fn open(app: &mut Kraken, scope: Scope) {
	super::menus::close(app);
	let p = &mut app.palette;
	let (root, input, list) = (p.root, p.input, p.list);
	p.open = true;
	p.scope = scope;
	p.sel = 0;
	app.ui.remove_attr(root, "hidden");
	app.ui.set_input_value(input, "");
	app.ui.set_scroll(list, 0.0, 0.0);
	render(app);
	app.ui.focus(input);
}

/// Closes the palette; focus leaves its field.
pub fn close(app: &mut Kraken) {
	let root = app.palette.root;
	app.palette.open = false;
	if app.ui.contains(root) {
		app.ui.set_attr(root, "hidden", true);
		if app
			.ui
			.focused()
			.is_some_and(|f| f == root || app.ui.ancestors(f).any(|a| a == root))
		{
			app.ui.blur();
		}
	}
}

/// Whether the palette shows.
pub const fn is_open(app: &Kraken) -> bool {
	app.palette.open
}

/// Types `query` into an open palette (replacing the field) and re-ranks.
pub fn set_query(app: &mut Kraken, query: &str) {
	let input = app.palette.input;
	app.ui.set_input_value(input, query);
	app.palette.sel = 0;
	render(app);
}

/// The current scope and query (automation state).
pub fn query(app: &Kraken) -> (Scope, String) {
	(app.palette.scope, app.ui.input_value(app.palette.input).to_owned())
}

/// Mounts the hidden palette into `<body>`.
pub fn mount(app: &mut Kraken) {
	let ui = &mut app.ui;
	let body = ui.body();
	let r = ui!(ui, body =>
		<div id="pal" class="k-pal" hidden on:pointerdown={|app: &mut Kraken, ev| if ev.target == app.palette.root { close(app); }}>
			<div class="cmdk k-cmdk" role="dialog" aria-label="Command palette">
				<div class="ck-top">
					<i:search/>
					<input ref=input class="pl-input" autocomplete="off" spellcheck="false"
						on:input={|app: &mut Kraken, _| { app.palette.sel = 0; render(app); }}
						on:keydown={keydown}/>
					<Kbd key="esc"/>
				</div>
				<div ref=pills class="pl-scopes" role="tablist"></div>
				<div ref=list class="ck-list pl-list" role="listbox"></div>
				<div class="ck-foot">
					<span><Kbd key="↑"/><Kbd key="↓"/>"navigate"</span>
					<span><Kbd key="↵"/>"run"</span>
					<span><Kbd key="tab"/>"scope"</span>
					<span ref=count class="grow mono pl-count"></span>
				</div>
			</div>
		</div>
	);
	let mut pills = Vec::with_capacity(Scope::ALL.len());
	for scope in Scope::ALL {
		let pill = ui!(ui, r.pills =>
			<button class="pl-pill" role="tab" on:click={move |app: &mut Kraken, _| set_scope(app, scope)}>{scope.label()}</button>
		);
		pills.push(pill.root);
	}
	app.palette = Palette {
		root: r.root,
		input: r.input,
		pills,
		list: r.list,
		count: r.count,
		..Palette::default()
	};
}

/// Re-renders an open palette when the session changed under it (new
/// commits, a checkout), keeping the selection.
pub fn sync(app: &mut Kraken) {
	if !app.palette.open {
		return;
	}
	if versions(app) != app.palette.shown {
		render(app);
	}
}

/// Session and active repository versions.
fn versions(app: &Kraken) -> (u64, u64) {
	(app.session.version, app.session.repo().map_or(0, |r| r.version))
}

/// Switches scope, keeping the query.
fn set_scope(app: &mut Kraken, scope: Scope) {
	app.palette.scope = scope;
	app.palette.sel = 0;
	let list = app.palette.list;
	app.ui.set_scroll(list, 0.0, 0.0);
	render(app);
	let input = app.palette.input;
	app.ui.focus(input);
}

// ---------------------------------------------------------------- context

/// The palette's view of the app.
fn context(app: &Kraken) -> Context<'_> {
	let s = &app.session;
	let repo = s.repo().map(|r| {
		let open = r.open.as_ref().map(|o| OpenCtx {
			mode:     o.mode,
			wip:      match o.request.scope {
				DiffScope::Staged => Some(true),
				DiffScope::Unstaged => Some(false),
				_ => None,
			},
			picked:   !o.rows.is_empty(),
			has_hunk: if o.mode == OpenMode::File {
				super::editor::counts(app).is_some_and(|(_, changes)| changes > 0)
			} else {
				o.doc.as_ref().is_some_and(|d| !d.hunks.is_empty())
			},
			can_edit: o.home == DiffScope::Unstaged
				&& o.mode != OpenMode::History
				&& super::editor::can_edit(app, &o.request.path),
			editing:  o.edit,
		});
		RepoCtx {
			head: &r.snap.head,
			branches: &r.snap.branches,
			commits: &r.snap.commits,
			files: &r.snap.working.files,
			stashes: r.snap.stashes.len(),
			operation: r.snap.operation.as_ref().map(|o| o.kind.as_str()),
			open,
			selected: r.sel.commit(),
			amend: r.composer.amend,
			undo: r.undo.last().map(|x| x.undo_label()),
			redo: r.redo.last().map(|x| x.redo_label()),
			back: r.can_travel(Travel::Back),
			forward: r.can_travel(Travel::Forward),
			file: context_file(r),
		}
	});
	let tabs = s
		.tabs
		.iter()
		.enumerate()
		.map(|(i, t)| TabCtx {
			title:  t.title(),
			path:   t.repo.as_ref().map(|r| r.root.clone()),
			active: i == s.active,
		})
		.collect::<Vec<_>>();
	let recent = s
		.settings
		.recent
		.iter()
		.filter(|r| !tabs.iter().any(|t| t.path.as_ref() == Some(&r.path)))
		.map(|r| RecentCtx {
			name:   r.name.clone(),
			path:   r.path.clone(),
			opened: r.opened / 1000,
		})
		.collect();
	Context {
		repo,
		tabs,
		recent,
		theme: s.settings.theme,
		collapsed: s.settings.sidebar_collapsed,
		terminal: s.tab().term_open,
		split: s.settings.diff_split,
		tree: s.settings.path_tree,
		now: super::fmt::now(),
	}
}

/// The file View diff / View file / File history open when no diff is
/// open: the selected commit's first file, else the first changed file.
fn context_file(repo: &RepoSession) -> Option<DiffRequest> {
	if let (Some(id), Some(detail)) = (repo.sel.commit(), &repo.detail)
		&& detail.id == id
		&& let Some(f) = detail.files.first()
	{
		return Some(DiffRequest {
			path:       f.path.clone(),
			old_path:   f.old_path.clone(),
			scope:      DiffScope::Commit(id.to_owned()),
			whitespace: Default::default(),
		});
	}
	let f = repo.snap.working.files.first()?;
	let scope = if f.unstaged.is_some() {
		DiffScope::Unstaged
	} else {
		DiffScope::Staged
	};
	Some(DiffRequest {
		path: f.path.clone(),
		old_path: f.old_path.clone(),
		scope,
		whitespace: Default::default(),
	})
}

// ----------------------------------------------------------------- render

/// Rebuilds the list for the current scope and query.
fn render(app: &mut Kraken) {
	let p = &app.palette;
	let (scope, input, list_el, count) = (p.scope, p.input, p.list, p.count);
	let query = app.ui.input_value(input).trim().to_owned();
	let sections = source::search(&context(app), scope, &query);
	app.palette.shown = versions(app);
	for (i, &pill) in app.palette.pills.clone().iter().enumerate() {
		let on = Scope::ALL[i] == scope;
		app.ui.toggle_class(pill, "on", on);
		app.ui.set_attr(pill, "aria-selected", selected(on));
	}
	app.ui.set_attr(input, "placeholder", scope.placeholder());
	app.ui.clear_children(list_el);
	let total: usize = sections.iter().map(|s| s.hits.len() + s.more).sum();
	let shown: usize = sections.iter().map(|s| s.hits.len()).sum();
	let sel = app.palette.sel.min(shown.saturating_sub(1));
	app.palette.sel = sel;
	let mut actions = Vec::with_capacity(shown);
	let mut rows = Vec::with_capacity(shown);
	if sections.is_empty() {
		empty(&mut app.ui, list_el, scope, &query);
	}
	for section in sections {
		header(app, list_el, scope, &section);
		for hit in section.hits {
			let i = rows.len();
			rows.push(row(app, list_el, &hit, i == sel, section.group == source::Group::Files));
			actions.push(hit.item.action);
		}
	}
	let text = match total {
		0 => String::new(),
		1 => String::from("1 result"),
		n => format!("{n} results"),
	};
	app.ui.set_text(count, &text);
	app.ui.clamp_scroll(list_el);
	app.palette.actions = actions;
	app.palette.rows = rows;
	if let Some(&row) = app.palette.rows.get(sel) {
		app.ui.scroll_into_view(row, ScrollBlock::Nearest);
	}
}

/// A section header: its title and, when rows are cut, a link widening to
/// the section's scope.
fn header(app: &mut Kraken, list: NodeId, scope: Scope, section: &Section) {
	let ui = &mut app.ui;
	let head =
		ui!(ui, list => <div class="ck-group pl-head"><span>{section.group.title()}</span></div>)
			.root;
	if section.more == 0 {
		return;
	}
	let target = match section.group {
		source::Group::Editor | source::Group::Commands => Scope::Commands,
		source::Group::Branches => Scope::Branches,
		source::Group::Tabs => Scope::Tabs,
		source::Group::Commits => Scope::Commits,
		source::Group::Files => Scope::Files,
	};
	let more = format!("+{} more", section.more);
	if target == scope {
		ui!(ui, head => <span class="pl-more">{more}</span>);
	} else {
		ui!(ui, head =>
			<button class="pl-more link" title={format!("Show all {}", section.group.title().to_lowercase())}
				on:click={move |app: &mut Kraken, _| set_scope(app, target)}>{more}<i:chev-r/></button>
		);
	}
}

/// One `.ck-item` row.
fn row(app: &mut Kraken, list: NodeId, hit: &source::Hit, on: bool, path: bool) -> NodeId {
	let item = &hit.item;
	let ui = &mut app.ui;
	let r = ui!(ui, list =>
		<div class="ck-item pl-item" class:danger={item.danger} role="option" aria-selected={selected(on)}/>
	);
	let root = r.root;
	app.ui
		.on(root, stencil_ui::EventKind::PointerMove, move |app: &mut Kraken, _| {
			if let Some(i) = row_index(app, root)
				&& app.palette.sel != i
			{
				app.palette.sel = i;
				sync_sel(app, false);
			}
		});
	app.ui
		.on(root, stencil_ui::EventKind::Click, move |app: &mut Kraken, _| {
			if let Some(i) = row_index(app, root) {
				choose(app, i);
			}
		});
	match &item.lead {
		Lead::Icon(icon) => {
			let ui = &mut app.ui;
			ui!(ui, root => <span class="ck-ic">{*icon}</span>);
		},
		Lead::Status(marker, kind) => {
			let ui = &mut app.ui;
			let pill = ui!(ui, root => <span class="ck-ic pl-st">{*marker}</span>).root;
			ui.add_class(pill, kind);
		},
		Lead::Avatar { name, email } => {
			let tile = {
				let ui = &mut app.ui;
				ui!(ui, root => <span class="ck-ic pl-avatar"/>).root
			};
			super::avatar::mount(app, tile, name, email, "sm");
		},
	}
	let ui = &mut app.ui;
	let label = ui!(ui, root => <span class="ck-label"/>).root;
	let dim = if path {
		item
			.label
			.rfind('/')
			.map_or(0, |at| item.label[..=at].chars().count())
	} else {
		0
	};
	mark_hits(ui, label, &item.label, &hit.marks, dim);
	if let Some(sub) = &item.sub {
		ui!(ui, label => <span class="ck-sub">{sub.as_str()}</span>);
	}
	match &item.hint {
		Hint::None => {},
		Hint::Text(text) => {
			ui!(ui, root => <span class="ck-hint">{text.as_str()}</span>);
		},
		Hint::Keys(keys) => {
			ui!(ui, root => <span class="pl-keys"><Kbds keys={*keys}/></span>);
		},
	}
	root
}

/// The empty state.
fn empty(ui: &mut Ui<Kraken>, list: NodeId, scope: Scope, query: &str) {
	let (title, tip) = if query.is_empty() {
		let title = match scope {
			Scope::Branches => "No branches",
			Scope::Commits => "No commits loaded",
			Scope::Files => "The working tree is clean",
			_ => "Nothing here yet",
		};
		(title.to_owned(), "Open a repository to see more here.")
	} else {
		(format!("Nothing matches “{query}”"), "Press Tab to search another scope.")
	};
	ui!(ui, list =>
		<div class="ck-empty pl-empty">
			<span class="pl-empty-ic"><i:search/></span>
			<div class="pl-empty-t">{title}</div>
			<div class="pl-empty-s">{tip}</div>
		</div>
	);
}

/// Appends `s` to `parent` with the chars at `hits` in `<mark>` runs and
/// the first `dim` chars (a path's directory) dimmed.
fn mark_hits(ui: &mut Ui<Kraken>, parent: NodeId, s: &str, hits: &[usize], dim: usize) {
	let mut run = String::new();
	let mut state = (false, false);
	let flush = |ui: &mut Ui<Kraken>, run: &mut String, (marked, dimmed): (bool, bool)| {
		if run.is_empty() {
			return;
		}
		let host = if dimmed {
			let span = ui.create(Tag::Span);
			ui.add_class(span, "pl-dir");
			ui.append(parent, span);
			span
		} else {
			parent
		};
		if marked {
			let mark = ui.create(Tag::Mark);
			ui.append_text(mark, run);
			ui.append(host, mark);
		} else {
			ui.append_text(host, run);
		}
		run.clear();
	};
	for (i, c) in s.chars().enumerate() {
		let next = (hits.contains(&i), i < dim);
		if next != state {
			flush(ui, &mut run, state);
			state = next;
		}
		run.push(c);
	}
	flush(ui, &mut run, state);
}

/// `aria-selected` value.
const fn selected(on: bool) -> &'static str {
	if on { "true" } else { "false" }
}

/// The index of row `node`.
fn row_index(app: &Kraken, node: NodeId) -> Option<usize> {
	app.palette.rows.iter().position(|&r| r == node)
}

/// Moves `aria-selected` to the selection, scrolling it into view when the
/// keyboard moved it.
fn sync_sel(app: &mut Kraken, reveal: bool) {
	let p = &app.palette;
	for (i, &row) in p.rows.iter().enumerate() {
		app.ui.set_attr(row, "aria-selected", selected(i == p.sel));
	}
	if reveal && let Some(&row) = p.rows.get(p.sel) {
		app.ui.scroll_into_view(row, ScrollBlock::Nearest);
	}
}

/// Moves the selection `delta` rows, wrapping.
fn step(app: &mut Kraken, delta: isize) {
	let n = app.palette.rows.len() as isize;
	if n == 0 {
		return;
	}
	app.palette.sel = (app.palette.sel as isize + delta).rem_euclid(n) as usize;
	sync_sel(app, true);
}

/// The field's keydown: navigation, Enter, Esc, Tab scopes, ⌘K closes.
fn keydown(app: &mut Kraken, ev: &mut Event) {
	let Some(key) = ev.key.clone() else {
		return;
	};
	let m = ev.mods;
	match key {
		Key::Down => step(app, 1),
		Key::Up => step(app, -1),
		Key::Char('n') if m.ctrl => step(app, 1),
		Key::Char('p') if m.ctrl => step(app, -1),
		Key::PageDown => step(app, 8),
		Key::PageUp => step(app, -8),
		Key::Enter => {
			let sel = app.palette.sel;
			choose(app, sel);
		},
		Key::Escape => close(app),
		Key::Char('k') if m.meta || m.ctrl => close(app),
		Key::Tab => {
			let scope = app.palette.scope.cycle(if m.shift { -1 } else { 1 });
			set_scope(app, scope);
		},
		Key::Backspace
			if app.palette.scope != Scope::All && app.ui.input_value(app.palette.input).is_empty() =>
		{
			set_scope(app, Scope::All);
		},
		_ => return,
	}
	ev.prevent();
	ev.stop();
}

/// Runs row `i`'s action after closing the palette.
fn choose(app: &mut Kraken, i: usize) {
	let Some(action) = app.palette.actions.get(i).cloned() else {
		return;
	};
	if let Action::Scope(scope) = action {
		set_scope(app, scope);
		return;
	}
	close(app);
	run(app, action);
	app.render();
}

// ---------------------------------------------------------------- actions

/// Runs `op` in the active repository.
fn git(app: &mut Kraken, op: Op) {
	app.session.run(op);
}

/// Opens `request` in `mode` (selecting the working tree for its scopes).
fn open_file(app: &mut Kraken, request: DiffRequest, mode: OpenMode) {
	let wip = matches!(request.scope, DiffScope::Staged | DiffScope::Unstaged);
	app.session.with_repo(|repo, _| {
		if wip && repo.sel != Selection::Wip {
			repo.select_wip();
		}
		repo.open_file(request, mode);
	});
}

/// Shows the open file in `mode`, or opens the context file in it.
fn view(app: &mut Kraken, mode: OpenMode) {
	let Some(repo) = app.session.repo() else {
		return;
	};
	if repo.open.is_some() {
		app.session.with_repo(|repo, _| repo.set_mode(mode));
	} else if let Some(request) = context_file(repo) {
		open_file(app, request, mode);
	}
}

/// The open file's path and scope.
fn open_path(app: &Kraken) -> Option<(String, Option<String>, DiffScope)> {
	let open = app.session.repo()?.open.as_ref()?;
	let r = &open.request;
	Some((r.path.clone(), r.old_path.clone(), r.scope.clone()))
}

/// Runs a chosen palette action.
fn run(app: &mut Kraken, action: Action) {
	match action {
		Action::NextChange => app.session.with_repo(|repo, _| repo.hunk_step(1)),
		Action::PrevChange => app.session.with_repo(|repo, _| repo.hunk_step(-1)),
		Action::NextFile => super::diff::step_file(app, 1),
		Action::PrevFile => super::diff::step_file(app, -1),
		Action::ToggleWrap => super::diff::toggle_wrap(app),
		Action::CycleWhitespace => super::diff::cycle_whitespace(app),
		Action::ToggleHunkView => super::diff::toggle_hunk_view(app),
		Action::AiStage => {
			app.session.with_repo(|repo, _| repo.select_wip());
			dialog::open(app, Form::AiStage);
		},
		Action::ToggleSplit => {
			app.session.settings.diff_split = !app.session.settings.diff_split;
			app.session.save_settings();
		},
		Action::View(mode) => view(app, mode),
		Action::ToggleHistory => {
			let history = app
				.session
				.repo()
				.and_then(|r| r.open.as_ref())
				.is_some_and(|o| o.mode == OpenMode::History);
			view(
				app,
				if history {
					OpenMode::Diff
				} else {
					OpenMode::History
				},
			);
		},
		Action::CloseDiff => app.session.with_repo(|repo, _| repo.close_file()),
		Action::Zoom(step) => super::diff::zoom(app, step),
		Action::Travel(way) => {
			super::travel::go(app, way);
		},
		Action::FindInDiff => super::diff::open_search(app),
		Action::StageOpen(stage) => {
			if let Some((path, old, _)) = open_path(app) {
				let op = if stage {
					Op::Stage(vec![path])
				} else {
					Op::Unstage(std::iter::once(path).chain(old).collect())
				};
				git(app, op);
			}
		},
		Action::EditOpen => {
			if let Some((path, ..)) = open_path(app) {
				menus::external_editor(app, Some(&path));
			}
		},
		Action::EditFile => {
			if let Some((path, ..)) = open_path(app) {
				super::editor::start(app, &path);
			}
		},
		Action::SaveFile => super::editor::save(app),
		Action::RevertFile => super::editor::revert(app),
		Action::DoneEditing => super::editor::done(app),
		Action::Rows(RowAction::Discard) => dialog::open(app, Form::DiscardRows),
		Action::Rows(action) => app
			.session
			.with_repo(|repo, notes| repo.apply_rows(action, notes)),
		Action::Commit { push } => commit(app, push),
		Action::CreateBranch => super::topbar::new_branch(app),
		Action::Fetch => app.session.fetch(),
		Action::Pull(mode) => app.session.pull(mode),
		Action::Push => git(app, Op::Push { force: false }),
		Action::ForcePush => dialog::open(app, Form::Confirm {
			title:  String::from("Force push?"),
			body:   String::from(
				"Overwrites the remote branch, unless someone pushed to it since your last fetch \
				 (--force-with-lease).",
			),
			action: String::from("Force push"),
			danger: true,
			op:     Op::Push { force: true },
		}),
		Action::StageAll => git(app, Op::StageAll),
		Action::UnstageAll => git(app, Op::UnstageAll),
		Action::Stash => git(app, Op::Stash(None)),
		Action::StashMessage => dialog::open(app, Form::Stash),
		Action::PopStash => git(app, Op::StashPop(0)),
		Action::ApplyStash => git(app, Op::StashApply(0)),
		Action::ToggleAmend => app.session.with_repo(|repo, _| {
			repo.select_wip();
			repo.toggle_amend();
		}),
		Action::TogglePathTree => {
			app.session.settings.path_tree = !app.session.settings.path_tree;
			app.session.save_settings();
		},
		Action::SelectWip => app.session.with_repo(|repo, _| {
			repo.close_file();
			repo.select_wip();
		}),
		Action::Undo => super::topbar::undo(app),
		Action::Redo => super::topbar::redo(app),
		Action::ToggleTerminal => app.session.toggle_terminal(),
		Action::ExternalEditor => menus::external_editor(app, None),
		Action::ExternalTerminal => menus::external_terminal(app),
		Action::SearchCommits => {
			app.session.with_repo(|repo, _| {
				repo.close_file();
				repo.open_search();
			});
			app.render();
			super::graph::focus_search(app);
		},
		Action::ExplainAi => app.session.ask_ai_commit(),
		Action::ComposeAi => {
			app.session.with_repo(|repo, _| repo.select_wip());
			app.session.ask_ai_compose();
		},
		Action::AddRemote => dialog::open(app, Form::AddRemote),
		Action::Continue => git(app, Op::Continue),
		Action::Abort => git(app, Op::Abort),
		Action::CheckoutCommit(id) => git(app, Op::CheckoutDetached(id)),
		Action::BranchHere(id) => dialog::open(app, Form::CreateBranch { at: Some(id) }),
		Action::TagHere(id) => dialog::open(app, Form::CreateTag { at: id }),
		Action::CherryPick(id) => git(app, Op::CherryPick(id)),
		Action::Revert(id) => git(app, Op::Revert(id)),
		Action::Reset(to, ResetMode::Hard) => dialog::open(app, Form::Confirm {
			title:  String::from("Reset hard?"),
			body:   String::from(
				"Every uncommitted change in the working tree and index is discarded.",
			),
			action: String::from("Reset hard"),
			danger: true,
			op:     Op::Reset { to, mode: ResetMode::Hard },
		}),
		Action::Reset(to, mode) => git(app, Op::Reset { to, mode }),
		Action::EditMessage => {
			let detail = app.session.repo().and_then(|r| r.detail.clone());
			let (summary, body) = detail.map_or_else(
				|| (String::new(), String::new()),
				|d| (d.subject.clone(), d.body.clone()),
			);
			dialog::open(app, Form::EditMessage { summary, body });
		},
		Action::CopySha(id) => menus::copy(app, &id),
		Action::CopyBranch(name) => menus::copy(app, &name),
		Action::SavePatch(id) => dialog::open(app, Form::SavePatch { id }),
		Action::Lfs(op) => git(app, Op::Lfs(op)),
		Action::Refresh => app.session.refresh(),
		Action::JumpHead => {
			let head = app
				.session
				.repo()
				.and_then(|r| r.snap.head.oid().map(str::to_owned));
			if let Some(id) = head {
				app.session.with_repo(|repo, _| {
					repo.close_file();
					repo.jump(&id);
				});
			}
		},
		Action::NewTab => app.session.new_tab(),
		Action::CloseTab => {
			let active = app.session.active;
			app.session.close_tab(active);
		},
		Action::OpenRepo => dialog::open(app, Form::OpenRepo),
		Action::CloneRepo => dialog::open(app, Form::Clone),
		Action::InitRepo => dialog::open(app, Form::InitRepo),
		Action::ToggleSidebar => super::topbar::toggle_sidebar(app),
		Action::Theme(theme) => {
			app.session.settings.theme = theme;
			app.session.save_settings();
		},
		Action::Prefs(page) => prefs::open(app, page),
		Action::Quit => app.request_quit(),
		Action::Scope(scope) => open(app, scope),
		Action::Checkout(name) => git(app, Op::Checkout(name)),
		Action::SelectTab(i) => app.session.select_tab(i),
		Action::OpenPath(path) => super::welcome::open_path(app, &path),
		Action::Jump(id) => app.session.with_repo(|repo, _| {
			repo.close_file();
			repo.jump(&id);
		}),
		Action::OpenFile(request) => open_file(app, request, OpenMode::Diff),
	}
}

/// Commits the composer, or shows the working tree with a hint when it
/// cannot commit yet.
fn commit(app: &mut Kraken, push: bool) {
	let ready = app.session.repo().is_some_and(RepoSession::can_commit);
	if ready {
		app.session
			.with_repo(|repo, notes| repo.commit(push, notes));
		return;
	}
	app.session.with_repo(|repo, _| {
		repo.close_file();
		repo.select_wip();
	});
	app.session.notes.push(
		Level::Info,
		"Write a commit summary first",
		"then run Commit again, or press ⌘↵ in the composer",
	);
}

#[cfg(test)]
mod tests {
	use super::Scope;

	#[test]
	fn tab_cycles_scopes_both_ways() {
		assert_eq!(Scope::All.cycle(1), Scope::Commands);
		assert_eq!(Scope::All.cycle(-1), Scope::Tabs);
		assert_eq!(Scope::Tabs.cycle(1), Scope::All);
	}
}
