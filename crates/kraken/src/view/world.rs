//! Kraken on the generic runtime ([`stencil_window::App`]): the window, the
//! headless boot, the `view <name>` world command scenario scripts (and
//! `kraken shot`) drive, and the `state` JSON.
//!
//! `view <name>` stages one of Kraken's screens over the loaded repository:
//! `welcome`, `graph` (HEAD selected, its detail open), `range`, `wip`,
//! `diff`, `file`, `history`, `split`, `pick` (three diff rows picked),
//! `find` (find-in-diff with hits), `prefs`, `palette`, `palette-commands`,
//! `palette-query` (⌘K with `sta` typed), `palette-editor` (commands over an
//! open diff), `palette-branches`, `tabs`, `terminal`, `stash` (the newest
//! stash inspected), `ai` / `ai-message` (HEAD with a canned AI explanation
//! / proposed message), `graph-loading`, `graph-search`, `graph-deep`,
//! `welcome-busy`, `hunk` / `wrap` / `whitespace` (the diff in hunk view,
//! wrapped, ignoring formatting), `ai-staging` / `ai-staged` (the working
//! tree's AI staging banner running / finished), `prefs-<page>`
//! (`prefs::Page::slug`) and `dialog-<form>` (`dialog::demo`).
//!
//! `sidebar rail|expanded|fold <kind>|unfold <kind>|filter [text]` sets the
//! sidebar: its shape (collapsing and expanding morph as with `[`), a
//! section folded or unfolded (`branches`, `remotes`, `tags`, `stashes`,
//! `worktrees`, `submodules`) or the filter text; not persisted.

use std::{
	fmt,
	path::PathBuf,
	time::{Duration, Instant},
};

use serde_json::{Value, json};
use stencil_window::{
	CommandError, Mode, Settle,
	scenario::{self, Args},
};

use super::{Kraken, dialog, palette, prefs};
use crate::{
	git::model::{DiffRequest, Head, RowKind, Scope},
	highlight,
	session::{
		Session, Waker,
		repo::{AiAsk, AiPanel, AiStaging, AiState, Open, OpenMode, Selection},
	},
	settings::{Settings, ThemePref},
};

/// Settle time after a view is staged (ms): 400 for animations, then 450
/// for the theme to apply before a shot.
const SETTLED_MS: f64 = 850.0;
/// How long `view terminal` lets the typed command print (real time).
const TERMINAL_OUTPUT: Duration = Duration::from_millis(2500);

/// A world command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum World {
	/// `view <name>`: stage a screen (see the module docs).
	View(String),
	/// `sidebar rail|expanded|fold <kind>|unfold <kind>|filter [text]`: the
	/// sidebar's shape, folded sections or filter.
	Sidebar(String),
}

impl scenario::World for World {
	type App = Kraken;

	fn parse(a: &Args<'_>) -> Option<Result<Self, String>> {
		match a.head {
			"view" => Some(a.text().map(Self::View)),
			"sidebar" => Some(a.text().map(Self::Sidebar)),
			_ => None,
		}
	}

	/// Stages a view, closing the palette, dialogs and preferences first;
	/// waits for the repository and background loads between steps.
	fn run(&self, app: &mut Kraken) -> Result<Settle<Kraken>, CommandError> {
		let view = match self {
			Self::View(view) => view,
			Self::Sidebar(arg) => return sidebar(app, arg),
		};
		let step = if app.stage.view == *view {
			app.stage.step
		} else {
			0
		};
		app.stage.step = 0;
		app.stage.until = None;
		if step == 0 {
			if app.stage.split {
				app.session.settings.diff_split = false;
				app.stage.split = false;
			}
			prefs::close(app);
			palette::close(app);
			dialog::close(app);
		}
		stage(app, view, step)
	}
}

/// Canonical DSL spelling; parses back to the same command.
impl fmt::Display for World {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::View(name) => write!(f, "view {name}"),
			Self::Sidebar(arg) => write!(f, "sidebar {arg}"),
		}
	}
}

/// Progress of a multi-step `view` across its [`Settle::Retry`] reruns.
#[derive(Debug, Default)]
pub struct Stage {
	/// The view being staged.
	view:  String,
	/// Its next step (0: from the start).
	step:  u8,
	/// A real-time deadline the current wait runs to.
	until: Option<Instant>,
	/// `view split` turned split diffs on (off again on the next view).
	split: bool,
}

impl Kraken {
	/// Records that `view` continues at `step` once `ready` holds.
	fn next(&mut self, view: &str, step: u8, ready: fn(&Self) -> bool) -> Settle<Self> {
		view.clone_into(&mut self.stage.view);
		self.stage.step = step;
		Settle::Retry(ready)
	}
}

/// Settles [`SETTLED_MS`] after `done` holds.
fn until(done: fn(&Kraken) -> bool) -> Settle<Kraken> {
	Settle::Until { done, then: SETTLED_MS }
}

/// Whether the active repository has its real snapshot.
fn loaded(app: &Kraken) -> bool {
	app.session.repo().is_some_and(|r| r.ready)
}

/// Whether the active repository shows a commit's detail.
fn detail(app: &Kraken) -> bool {
	app.session.repo().is_some_and(|r| r.detail.is_some())
}

/// Whether HEAD's detail arrived or the working tree has changes.
fn detail_or_dirty(app: &Kraken) -> bool {
	app.session
		.repo()
		.is_some_and(|r| r.detail.is_some() || r.snap.working.is_dirty())
}

/// Whether the open file's current mode has its content (or failed).
fn open_ready(app: &Kraken) -> bool {
	app.session
		.repo()
		.and_then(|r| r.open.as_ref())
		.is_some_and(open_loaded)
}

/// Whether the open file shows its content with the rows in view
/// highlighted (highlighting lands in the background).
fn highlighted(app: &Kraken) -> bool {
	open_ready(app) && super::diff::lit(app) != Some(false)
}

/// Whether the stage's real-time deadline passed.
fn deadline(app: &Kraken) -> bool {
	app.stage.until.is_none_or(|t| Instant::now() >= t)
}

/// Whether the open file's current mode has its content (or failed).
fn open_loaded(o: &Open) -> bool {
	o.error.is_some()
		|| match o.mode {
			OpenMode::Diff => o.doc.is_some(),
			OpenMode::File => o.file.is_some(),
			OpenMode::History => {
				o.history.as_ref().is_some_and(|h| h.is_empty())
					|| o.picked.as_ref().is_some_and(|id| {
						o.doc
							.as_ref()
							.is_some_and(|d| d.request.scope == Scope::Commit(id.clone()))
					})
			},
		}
}

/// Switches to the first tab holding a repository (after `welcome`).
fn repo_tab(app: &mut Kraken) {
	if let Some(at) = app.session.tabs.iter().position(|t| t.repo.is_some()) {
		app.session.select_tab(at);
		app.render();
	}
}

/// The first changed working-tree file (unstaged first), else the first
/// file of `HEAD`'s commit (selecting `HEAD` first when its detail is not
/// loaded, returning `None` meanwhile).
fn first_file(app: &mut Kraken) -> Option<DiffRequest> {
	let repo = app.session.repo()?;
	if let Some(f) = repo.snap.working.files.first() {
		let scope = if f.unstaged.is_some() {
			Scope::Unstaged
		} else {
			Scope::Staged
		};
		return Some(DiffRequest {
			path: f.path.clone(),
			old_path: f.old_path.clone(),
			scope,
			whitespace: Default::default(),
		});
	}
	let head = repo.snap.commits.first()?.id.clone();
	let detail = repo.detail.clone().filter(|d| d.id == head);
	if detail.is_none() {
		app.session
			.with_repo(|repo, _| repo.select_commit(&head, false, false));
		return None;
	}
	let file = detail?.files.first()?.clone();
	Some(DiffRequest {
		path:       file.path,
		old_path:   file.old_path,
		scope:      Scope::Commit(head),
		whitespace: Default::default(),
	})
}

/// `sidebar rail|expanded|fold <kind>|unfold <kind>|filter [text]`:
/// collapses or expands the sidebar, folds or unfolds a section, or filters
/// the refs (in memory only).
fn sidebar(app: &mut Kraken, arg: &str) -> Result<Settle<Kraken>, CommandError> {
	let (head, rest) = arg.split_once(' ').unwrap_or((arg, ""));
	let kind = || {
		super::sidebar::Kind::from_key(rest.trim()).ok_or_else(|| {
			CommandError::Failed(format!(
				"unknown sidebar kind {rest}: branches, remotes, tags, stashes, worktrees or \
				 submodules"
			))
		})
	};
	match head {
		"rail" => app.session.settings.sidebar_collapsed = true,
		"expanded" => app.session.settings.sidebar_collapsed = false,
		"fold" => super::sidebar::set_folded(app, kind()?, true),
		"unfold" => super::sidebar::set_folded(app, kind()?, false),
		"filter" => super::sidebar::filter(app, rest),
		_ => {
			return Err(CommandError::Failed(format!(
				"unknown sidebar {arg}: rail, expanded, fold <kind>, unfold <kind> or filter [text]"
			)));
		},
	}
	app.render();
	Ok(Settle::After(SETTLED_MS))
}

/// Stages `view` from `step` on.
fn stage(app: &mut Kraken, view: &str, step: u8) -> Result<Settle<Kraken>, CommandError> {
	let unknown = || CommandError::Failed(format!("unknown view {view}"));
	Ok(match view {
		"welcome" | "welcome-busy" => {
			app.session.new_tab();
			if view == "welcome-busy" {
				app.session.creating =
					Some(String::from("Cloning https://github.com/rust-lang/rustlings.git"));
			}
			app.render();
			Settle::After(SETTLED_MS)
		},
		"prefs" => {
			prefs::open(app, None);
			Settle::After(SETTLED_MS)
		},
		"tabs" => {
			palette::open(app, palette::Scope::Tabs);
			Settle::After(SETTLED_MS)
		},
		page if page.starts_with("prefs-") => {
			let page = prefs::Page::from_slug(&page["prefs-".len()..]).ok_or_else(unknown)?;
			if page.repo() && step < 1 {
				repo_tab(app);
				if !loaded(app) {
					return Ok(app.next(view, 1, loaded));
				}
			}
			prefs::open(app, Some(page));
			if page.repo() {
				until(|app| app.session.repo().is_some_and(|r| r.prefs.is_some()))
			} else {
				Settle::After(SETTLED_MS)
			}
		},
		form if form.starts_with("dialog-") => {
			if step < 1 {
				repo_tab(app);
				if !loaded(app) {
					return Ok(app.next(view, 1, loaded));
				}
			}
			if !dialog::demo(app, &form["dialog-".len()..]) {
				return Err(unknown());
			}
			Settle::After(SETTLED_MS)
		},
		"graph" | "range" | "stash" | "ai" | "ai-message" | "graph-loading" | "graph-search"
		| "graph-deep" | "wip" | "palette" | "palette-commands" | "palette-query"
		| "palette-branches" | "palette-editor" | "terminal" | "diff" | "file" | "history"
		| "split" | "pick" | "find" | "hunk" | "wrap" | "whitespace" | "ai-staging" | "ai-staged" => {
			if step < 1 && !loaded(app) {
				return Ok(app.next(view, 1, loaded));
			}
			loaded_view(app, view, step)
		},
		_ => return Err(unknown()),
	})
}

/// The views over a loaded repository, from `step` (≥ 1) on.
fn loaded_view(app: &mut Kraken, view: &str, step: u8) -> Settle<Kraken> {
	match view {
		"graph" | "range" => {
			let ids: Vec<String> = app
				.session
				.repo()
				.map(|r| {
					r.snap
						.commits
						.iter()
						.take(3)
						.map(|c| c.id.clone())
						.collect()
				})
				.unwrap_or_default();
			app.session.with_repo(|repo, _| {
				repo.close_file();
				if let Some(first) = ids.first() {
					repo.select_commit(first, false, false);
				}
				if view == "range"
					&& let Some(last) = ids.last()
				{
					repo.select_commit(last, true, false);
				}
			});
			app.render();
			until(|app| {
				app.session
					.repo()
					.is_some_and(|r| r.detail.is_some() || r.range.is_some())
			})
		},
		"stash" => {
			let target = app
				.session
				.repo()
				.and_then(|r| r.snap.stashes.first().map(|s| s.target.clone()));
			app.session.with_repo(|repo, _| {
				repo.close_file();
				if let Some(target) = &target {
					repo.inspect(target);
				}
			});
			app.render();
			until(detail)
		},
		"ai" | "ai-message" => {
			let head = app
				.session
				.repo()
				.and_then(|r| r.snap.head.oid().map(str::to_owned));
			let state = if view == "ai" {
				AiState::Text(String::from(
					"This commit **moves the graph layout** off the UI thread.\n\n- `layout()` now \
					 runs in the worker\n- rows are cached per snapshot\n\nNo behavior changes for \
					 users.",
				))
			} else {
				AiState::Message {
					summary: String::from("refactor(graph): compute lane layout on the worker"),
					body:    String::from(
						"Move layout() into the worker so large histories\nno longer block the UI \
						 thread.",
					),
				}
			};
			app.session.with_repo(|repo, _| {
				repo.close_file();
				if let Some(head) = &head {
					repo.select_commit(head, false, false);
					repo.ai =
						Some(AiPanel { task: AiAsk::Recompose, commit: Some(head.clone()), state });
				}
			});
			app.render();
			until(detail)
		},
		"graph-loading" => {
			app.session.with_repo(|repo, _| {
				repo.clear_selection();
				repo.snap = std::rc::Rc::new(crate::git::model::Snapshot::default());
				repo.ready = false;
			});
			app.render();
			// 300 ms of the skeleton, then the theme's 450.
			Settle::After(750.0)
		},
		"graph-search" | "graph-deep" => {
			app.session.with_repo(|repo, _| {
				repo.close_file();
				if view == "graph-search" {
					repo.open_search();
					repo.set_search("fix");
				} else if let Some(deep) = repo.snap.commits.get(repo.snap.commits.len() * 3 / 5) {
					let id = deep.id.clone();
					repo.jump(&id);
				}
			});
			app.render();
			if view == "graph-search" {
				super::graph::focus_search(app);
			}
			until(detail)
		},
		"wip" => {
			app.session.with_repo(|repo, _| {
				repo.close_file();
				repo.select_wip();
			});
			app.render();
			Settle::After(SETTLED_MS)
		},
		"ai-staging" | "ai-staged" => {
			let instruction = String::from("the login redirect fix and its tests");
			let staging = if view == "ai-staging" {
				AiStaging::shown(instruction, String::from("Judging 7/12 changes…"), None)
			} else {
				let outcome = crate::ai_stage::Outcome {
					matched_files: 2,
					total_files:   5,
					staged_hunks:  3,
					total_hunks:   11,
					whole_files:   1,
				};
				AiStaging::shown(instruction, String::new(), Some(Ok(outcome)))
			};
			app.session.with_repo(|repo, _| {
				repo.close_file();
				repo.select_wip();
				repo.staging = Some(staging);
			});
			app.render();
			Settle::After(SETTLED_MS)
		},
		"palette" => {
			palette::open(app, palette::Scope::All);
			Settle::After(SETTLED_MS)
		},
		"palette-commands" | "palette-query" | "palette-branches" => {
			let (scope, query) = match view {
				"palette-commands" => (palette::Scope::Commands, ""),
				"palette-branches" => (palette::Scope::Branches, ""),
				_ => (palette::Scope::All, "sta"),
			};
			palette::open(app, scope);
			palette::set_query(app, query);
			Settle::After(SETTLED_MS)
		},
		"palette-editor" => {
			if step < 3 {
				let Some(request) = first_file(app) else {
					return if step < 2 {
						app.next(view, 2, detail_or_dirty)
					} else {
						Settle::After(SETTLED_MS)
					};
				};
				app.session
					.with_repo(|repo, _| repo.open_file(request, OpenMode::Diff));
				app.render();
				return app.next(view, 3, |app| {
					app.session
						.repo()
						.and_then(|r| r.open.as_ref())
						.is_some_and(|o| o.doc.is_some() || o.error.is_some())
				});
			}
			palette::open(app, palette::Scope::Commands);
			Settle::After(SETTLED_MS)
		},
		"terminal" => {
			if step < 2 {
				app.session.settings.terminal_height = 380.0;
				app.session.set_terminal(true);
				app.render();
				// The prompt: the cursor sits after some text.
				return app.next(view, 2, |app| {
					app.session.tab().term.as_ref().is_some_and(|t| {
						let screen = t.screen();
						screen
							.cursor()
							.is_some_and(|(row, col)| col > 0 && !screen.runs(row).is_empty())
					})
				});
			}
			if let Some(term) = &mut app.session.tab_mut().term {
				term
					.write(b"git log --oneline --decorate --graph -6 --color=always && command ls -G\r");
			}
			app.stage.until = Some(Instant::now() + TERMINAL_OUTPUT);
			until(deadline)
		},
		_ => diff_view(app, view, step),
	}
}

/// The diff-surface views (`diff`, `file`, `history`, `split`, `pick`,
/// `find`) from `step` (≥ 1) on: open the first changed file, then `file`
/// switches to the whole file (with the diff's changes marked), `pick`
/// picks the first three changed rows, `find` searches for a word of the
/// first changed line.
fn diff_view(app: &mut Kraken, view: &str, step: u8) -> Settle<Kraken> {
	if step < 3 {
		if view == "split" {
			app.session.settings.diff_split = true;
			app.stage.split = true;
		}
		match view {
			"hunk" => app.session.settings.diff_hunk_view = true,
			"wrap" => app.session.settings.diff_wrap = true,
			"whitespace" => {
				let ws = crate::git::model::Whitespace::IgnoreFormatting;
				app.session.settings.diff_whitespace = ws;
				app.session.with_repo(|repo, _| repo.set_whitespace(ws));
			},
			_ => {},
		}
		let Some(request) = first_file(app) else {
			return if step < 2 {
				app.next(view, 2, detail_or_dirty)
			} else {
				Settle::After(SETTLED_MS)
			};
		};
		let mode = if view == "history" {
			OpenMode::History
		} else {
			OpenMode::Diff
		};
		let wip = matches!(request.scope, Scope::Staged | Scope::Unstaged);
		app.session.with_repo(|repo, _| {
			if wip {
				repo.select_wip();
			}
			repo.open_file(request, mode);
		});
		app.render();
		return app.next(view, 3, open_ready);
	}
	let doc = app
		.session
		.repo()
		.and_then(|r| r.open.as_ref())
		.and_then(|o| o.doc.clone());
	match view {
		"file" => {
			app.session
				.with_repo(|repo, _| repo.set_mode(OpenMode::File));
			app.render();
			until(highlighted)
		},
		"pick" => {
			let rows: Vec<usize> = doc.map_or_else(Vec::new, |d| {
				d.rows
					.iter()
					.enumerate()
					.filter(|(_, r)| {
						matches!(r.kind, RowKind::Added | RowKind::Deleted | RowKind::Changed)
					})
					.map(|(i, _)| i)
					.take(3)
					.collect()
			});
			app.session.with_repo(|repo, _| {
				for row in rows {
					repo.pick_row(row, false, true);
				}
			});
			app.render();
			Settle::After(SETTLED_MS)
		},
		"find" => {
			let word = doc.and_then(|d| {
				let line = d
					.rows
					.iter()
					.find_map(|r| r.new.as_ref().filter(|_| r.kind != RowKind::Context))?;
				line
					.text
					.split(|c: char| !c.is_alphanumeric() && c != '_')
					.find(|w| w.len() >= 4)
					.map(str::to_owned)
			});
			super::diff::open_search(app);
			app.session
				.with_repo(|repo, _| repo.set_diff_search(word.as_deref()));
			app.render();
			Settle::After(SETTLED_MS)
		},
		_ => until(highlighted),
	}
}

/// `commit:<id>`, `range`, `staged`, `unstaged`.
fn scope_name(scope: &Scope) -> String {
	match scope {
		Scope::Commit(id) => format!("commit:{id}"),
		Scope::Staged => String::from("staged"),
		Scope::Unstaged => String::from("unstaged"),
		other => format!("{other:?}").to_lowercase(),
	}
}

/// Usage of Kraken's own arguments and world command.
const USAGE: &str =
	"kraken [DIR] [--repo DIR]: open the repository containing DIR (default: the current \
	 directory; headless: the welcome screen without one)\n\nworld command: view <name>, name one \
	 of welcome, welcome-busy, graph, graph-loading, graph-search, graph-deep, range, wip, stash, \
	 ai, ai-message, diff, file, history, split, pick, find, hunk, wrap, whitespace, ai-staging, \
	 ai-staged, prefs, prefs-<page>, palette, palette-commands, palette-query, palette-branches, \
	 palette-editor, tabs, terminal, dialog-<form>; sidebar rail|expanded|fold <kind>|unfold \
	 <kind>|filter [text], kind one of branches, remotes, tags, stashes, worktrees, submodules";

/// Opens the repository of `--repo DIR` or the first positional (else,
/// windowed, the current directory).
///
/// The window has the traffic lights in its 56 px topbar. Headless: no
/// remembered tabs, the system theme (driven by the `appearance` command),
/// the sidebar expanded with every section open, the welcome screen without a
/// repository; `crates/kraken/goldens` holds one scenario per view. Other
/// flags (launch services' `-psn_…`) are ignored.
#[stencil_window::app(
	name = "kraken",
	world = World,
	window = super::window::options,
	usage = USAGE,
	value_flags = ["--repo"],
	default_shots = ["welcome", "graph", "wip", "diff", "prefs", "palette"],
	appearances = [false, true],
	goldens = "goldens",
	state = Kraken::state
)]
pub fn boot(args: &[String], mode: Mode) -> Result<Kraken, String> {
	// Grammar regexes compile off the UI thread while the GPU comes up.
	highlight::warm();
	let mut dir = None;
	let mut it = args.iter();
	while let Some(arg) = it.next() {
		match arg.as_str() {
			"--repo" => dir = Some(PathBuf::from(it.next().ok_or("--repo needs a value")?)),
			flag if flag.starts_with('-') => {},
			path => {
				if dir.is_none() {
					dir = Some(PathBuf::from(path));
				}
			},
		}
	}
	let mut settings = Settings::load();
	if mode == Mode::Headless {
		settings.remember_tabs = false;
		settings.theme = ThemePref::System;
		settings.sidebar_collapsed = false;
		settings.sidebar_folded.clear();
	} else if dir.is_none() {
		dir = Some(std::env::current_dir().unwrap_or_default());
	}
	Ok(Kraken::new(Session::new(settings, Waker::default(), dir.as_deref())))
}

impl Kraken {
	/// What the app shows: active repository (head, selection, open file,
	/// counts, running operations), tabs, notes, overlays, the sidebar
	/// (collapsed, filter, folded kinds, sections), theme, viewport and the
	/// focused element.
	fn state(&self) -> Value {
		let s = &self.session;
		let repo = s.repo().map(|r| {
			let snap = &r.snap;
			let head = match &snap.head {
				Head::Branch { name, oid } => json!({ "branch": name, "oid": oid, "detached": false }),
				Head::Detached { oid } => json!({ "branch": null, "oid": oid, "detached": true }),
			};
			let selection = match &r.sel {
				Selection::None => json!({ "kind": "none" }),
				Selection::Wip => json!({ "kind": "wip" }),
				Selection::Commits { ids, .. } => json!({ "kind": "commits", "ids": ids }),
			};
			let open = r.open.as_ref().map(|o| {
				json!({
					"path": o.request.path,
					"scope": scope_name(&o.request.scope),
					"mode": format!("{:?}", o.mode).to_lowercase(),
					"loaded": o.doc.is_some() || o.file.is_some() || o.history.is_some(),
					"error": o.error,
					"picked": o.rows.len(),
				})
			});
			json!({
				"name": snap.name,
				"path": r.root.display().to_string(),
				"ready": r.ready,
				"head": head,
				"commits": snap.commits.len(),
				"has_more": snap.has_more,
				"branches": snap.branches.iter().filter(|b| b.remote.is_none()).count(),
				"remote_branches": snap.branches.iter().filter(|b| b.remote.is_some()).count(),
				"tags": snap.tags.len(),
				"stashes": snap.stashes.len(),
				"staged": snap.working.staged().count(),
				"unstaged": snap.working.unstaged().count(),
				"operation": snap.operation.as_ref().map(|o| o.kind.as_str()),
				"selection": selection,
				"open": open,
				"search": r.search.as_ref().map(|q| q.query.clone()),
				"running": r.running.iter().map(|p| p.label.clone()).collect::<Vec<_>>(),
				"undo": r.undo.len(),
				"redo": r.redo.len(),
			})
		});
		let notes: Vec<Value> = s
			.notes
			.list
			.iter()
			.rev()
			.take(10)
			.map(
				|n| json!({ "level": format!("{:?}", n.level).to_lowercase(), "text": n.text, "sub": n.sub }),
			)
			.collect();
		let (scope, query) = palette::query(self);
		json!({
			"repo": repo,
			"tabs": s.tabs.iter().enumerate().map(|(i, t)| json!({ "title": t.title(), "active": i == s.active })).collect::<Vec<_>>(),
			"notes": notes,
			"palette": { "open": palette::is_open(self), "scope": format!("{scope:?}").to_lowercase(), "query": query },
			"dialog": dialog::is_open(self),
			"prefs": prefs::is_open(self),
			"terminal": s.tab().term_open,
			"sidebar": super::sidebar::state(self),
			"theme": format!("{:?}", self.theme).to_lowercase(),
			"viewport": self.ui.viewport,
			"focused": stencil_window::dump::focused_json(&self.ui),
		})
	}
}
