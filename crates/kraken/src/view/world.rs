//! Kraken on the generic runtime ([`stencil_window::App`]): the window, the
//! headless boot, the `view <name>` world command scenario scripts (and
//! `kraken shot`) drive, and the `state` JSON.
//!
//! `view <name>` stages one of Kraken's screens over the loaded repository:
//! `welcome`, `graph` (HEAD selected, its detail open), `range`, `wip`,
//! `diff`, `file` (the whole file in the code view, its changes inline),
//! `file-find` (the whole file with its find bar and hits), `edit` (the
//! file edited, with an unsaved line typed), `edit-conflict` (the edited
//! file changed on disk: the conflict bar), `history`, `split`, `pick`
//! (three diff rows picked), `find` (find-in-diff with hits), `prefs`,
//! `palette`, `palette-commands`,
//! `palette-query` (⌘K with `sta` typed), `palette-editor` (commands over an
//! open diff), `palette-branches`, `palette-tabs`, `tabs` (the dock with
//! three scratch repositories built in the temp dir: changed, behind, busy),
//! `image` / `image-svg` (the badge PNG / the SVG mark of [`fixture::media`]'s
//! repository, added as a tab, compared old beside new), `terminal`, `stash`
//! (the newest stash inspected), `ai` / `ai-message` (HEAD with a canned AI
//! explanation / proposed message), `graph-loading`, `graph-search`,
//! `graph-deep`,
//! `welcome-busy`, `hunk` / `wrap` / `whitespace` (the diff in hunk view,
//! wrapped, ignoring formatting), `ai-staging` / `ai-staged` (the working
//! tree's AI staging banner running / finished), `prefs-<page>`
//! (`prefs::Page::slug`) and `dialog-<form>` (`dialog::demo`).
//!
//! `sidebar rail|expanded|fold <kind>|unfold <kind>|filter [text]` sets the
//! sidebar: its shape (collapsing and expanding morph as with `[`), a
//! section folded or unfolded (`branches`, `remotes`, `tags`, `stashes`,
//! `worktrees`, `submodules`) or the filter text; not persisted.
//!
//! `web ["<address>"]` opens the web panel ([`super::web`]) on the address,
//! or on the first remote's web page; what the page reports is the
//! scenario's `webview` (`webview ".k-web .kit-web-page" title "…"`).

use std::{
	fmt,
	path::PathBuf,
	time::{Duration, Instant},
};

use serde_json::{Value, json};
use stencil_kit::{DockPip, highlight};
use stencil_window::{
	CommandError, Mode, Settle,
	scenario::{self, Args},
};

use super::{Kraken, dialog, dock::TabStatus, fixture, palette, prefs};
use crate::{
	git::model::{DiffRequest, Head, RowKind, Scope},
	session::{
		Session, Waker,
		repo::{AiAsk, AiPanel, AiStaging, AiState, Open, OpenMode, Pending, Selection, Travel},
	},
	settings::Settings,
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
	/// `web ["<address>"]`: the web panel on the address (empty: the first
	/// remote's web page).
	Web(String),
}

impl scenario::World for World {
	type App = Kraken;

	fn parse(a: &Args<'_>) -> Option<Result<Self, String>> {
		match a.head {
			"view" => Some(a.text().map(Self::View)),
			"sidebar" => Some(a.rest(0).map(Self::Sidebar)),
			"web" => Some(match a.args {
				[] => Ok(Self::Web(String::new())),
				[url] => Ok(Self::Web(url.text.clone())),
				_ => Err(String::from("web: expected [\"<address>\"]")),
			}),
			_ => None,
		}
	}

	/// Stages a view, closing the palette, dialogs and preferences first;
	/// waits for the repository and background loads between steps.
	fn run(&self, app: &mut Kraken) -> Result<Settle<Kraken>, CommandError> {
		let view = match self {
			Self::View(view) => view,
			Self::Sidebar(arg) => return sidebar(app, arg),
			Self::Web(url) => return web(app, url),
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
			Self::Web(url) if url.is_empty() => write!(f, "web"),
			Self::Web(url) => {
				f.write_str("web ")?;
				scenario::quoted(f, url)
			},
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

/// `view tabs`, from `step` on: the dock over the three [`fixture::tabs`]
/// after the loaded repository (kept active; without one, the first fixture
/// fills the welcome tab and is active), the last shown busy (a canned
/// running fetch).
fn tabs_view(app: &mut Kraken, step: u8) -> Result<Settle<Kraken>, CommandError> {
	let has_repo = app.session.tabs.iter().any(|t| t.repo.is_some());
	if step < 1 && has_repo {
		repo_tab(app);
		if !loaded(app) {
			return Ok(app.next("tabs", 1, loaded));
		}
	}
	if step < 2 {
		let kept = has_repo.then(|| app.session.tab().id);
		let dir = fixture::tabs_dir();
		let staged = app
			.session
			.tabs
			.iter()
			.any(|t| t.repo.as_ref().is_some_and(|r| r.root.starts_with(&dir)));
		if !staged {
			// Staging leaves the recent repositories as they were.
			let recent = app.session.settings.recent.clone();
			for root in fixture::tabs(&dir).map_err(CommandError::Failed)? {
				app.session.open(&root).map_err(CommandError::Failed)?;
			}
			app.session.settings.recent = recent;
		}
		let tabs = &app.session.tabs;
		let first = kept
			.and_then(|id| tabs.iter().position(|t| t.id == id))
			.or_else(|| tabs.iter().position(|t| t.repo.is_some()))
			.unwrap_or(0);
		app.session.select_tab(first);
		app.render();
		return Ok(app.next("tabs", 2, |app| {
			app.session
				.tabs
				.iter()
				.all(|t| t.repo.as_ref().is_none_or(|r| r.ready))
		}));
	}
	if let Some(repo) = app.session.tabs.last_mut().and_then(|t| t.repo.as_mut())
		&& repo.running.is_empty()
	{
		repo
			.running
			.push(Pending { ticket: u64::MAX, label: String::from("Fetching…") });
	}
	app.render();
	Ok(Settle::After(SETTLED_MS))
}

/// Shows [`fixture::media`]'s repository, built and opened as a tab the
/// first time.
fn media_tab(app: &mut Kraken) -> Result<(), String> {
	let root = fixture::media()?;
	let at = |app: &Kraken| {
		app.session
			.tabs
			.iter()
			.position(|t| t.repo.as_ref().is_some_and(|r| r.root == root))
	};
	if at(app).is_none() {
		let recent = app.session.settings.recent.clone();
		app.session.open(&root)?;
		app.session.settings.recent = recent;
	}
	if let Some(i) = at(app) {
		app.session.select_tab(i);
	}
	app.render();
	Ok(())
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

/// `web ["<address>"]`: opens the web panel on `url`, or on the first
/// remote's web page.
fn web(app: &mut Kraken, url: &str) -> Result<Settle<Kraken>, CommandError> {
	let url = if url.is_empty() {
		app.session
			.repo()
			.and_then(|r| {
				r.snap
					.remotes
					.iter()
					.find_map(|x| super::web::remote_page(&x.url))
			})
			.ok_or_else(|| CommandError::Failed(String::from("web: no remote has a web page")))?
	} else {
		url.to_owned()
	};
	super::web::open(app, &url);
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
		"tabs" => tabs_view(app, step)?,
		"image" | "image-svg" => {
			if step < 1 {
				media_tab(app).map_err(CommandError::Failed)?;
				return Ok(app.next(view, 1, loaded));
			}
			loaded_view(app, view, step)
		},
		"palette-tabs" => {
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
		| "palette-branches" | "palette-editor" | "terminal" | "diff" | "file" | "file-find"
		| "edit" | "edit-conflict" | "history" | "split" | "pick" | "find" | "hunk" | "wrap"
		| "whitespace" | "ai-staging" | "ai-staged" => {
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
			// A repository without commits has nothing to select.
			until(|app| {
				app.session.repo().is_some_and(|r| {
					r.snap.commits.is_empty() || r.detail.is_some() || r.range.is_some()
				})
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
				repo.set_snapshot(std::rc::Rc::new(crate::git::model::Snapshot::default()));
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
		let media = |path: &str| DiffRequest {
			path:       path.to_owned(),
			old_path:   None,
			scope:      Scope::Unstaged,
			whitespace: Default::default(),
		};
		let request = match view {
			"image" => Some(media("assets/badge.png")),
			"image-svg" => Some(media("icons/mark.svg")),
			_ => first_file(app),
		};
		let Some(request) = request else {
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
	let open_path = app
		.session
		.repo()
		.and_then(|r| r.open.as_ref())
		.map(|o| o.request.path.clone());
	match view {
		"file" | "file-find" if step < 4 => {
			app.session
				.with_repo(|repo, _| repo.set_mode(OpenMode::File));
			app.render();
			if view == "file" {
				until(super::editor::settled)
			} else {
				app.next(view, 4, super::editor::settled)
			}
		},
		"file-find" => {
			let word = first_word(doc.as_deref());
			super::editor::search(app, word.as_deref().unwrap_or("fn"));
			Settle::After(SETTLED_MS)
		},
		"edit" | "edit-conflict" if step < 4 => {
			if let Some(path) = open_path {
				super::editor::start(app, &path);
			}
			app.next(view, 4, |app| super::editor::edit_shown(app) && super::editor::settled(app))
		},
		"edit" | "edit-conflict" if step < 5 => {
			super::editor::type_at(app, 2, "// A quick fix, typed in Kraken.\n");
			if view == "edit-conflict"
				&& let Some((root, path)) = app.session.repo().map(|r| r.root.clone()).zip(open_path)
			{
				let abs = root.join(path);
				if let Ok(text) = std::fs::read_to_string(&abs) {
					let _ = std::fs::write(&abs, format!("// Changed on disk meanwhile.\n{text}"));
				}
				super::editor::check_now(app);
				return app.next(view, 5, super::editor::conflicted);
			}
			app.next(view, 5, super::editor::settled)
		},
		"edit" | "edit-conflict" => Settle::After(SETTLED_MS),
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
			let word = first_word(doc.as_deref());
			super::diff::open_search(app);
			app.session
				.with_repo(|repo, _| repo.set_diff_search(word.as_deref()));
			app.render();
			Settle::After(SETTLED_MS)
		},
		"image" | "image-svg" => until(|app| open_ready(app) && super::diff::media::ready(app)),
		_ => until(highlighted),
	}
}

/// A word of at least four characters on the first changed line of `doc`.
fn first_word(doc: Option<&crate::git::model::DiffDoc>) -> Option<String> {
	let line = doc?
		.rows
		.iter()
		.find_map(|r| r.new.as_ref().filter(|_| r.kind != RowKind::Context))?;
	line
		.text
		.split(|c: char| !c.is_alphanumeric() && c != '_')
		.find(|w| w.len() >= 4)
		.map(str::to_owned)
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

/// What `kraken help` says about Kraken's arguments and world commands.
const HELP: stencil_window::Help = stencil_window::Help {
	about:       "a git client",
	commands:    &[(
		"kraken [DIR]",
		"open the repository containing DIR (default: the current directory; headless: a built-in \
		 fixture repository; also --repo DIR)",
	)],
	environment: &[],
	world:       &[
		(
			"view <name>",
			"show a view: welcome, welcome-busy, graph, graph-loading, graph-search, graph-deep, \
			 range, wip, stash, ai, ai-message, diff, file, file-find, edit, edit-conflict, history, \
			 split, pick, find, hunk, wrap, whitespace, ai-staging, ai-staged, prefs, prefs-<page>, \
			 palette, palette-commands, palette-query, palette-branches, palette-tabs, \
			 palette-editor, tabs, image, image-svg, terminal or dialog-<form>",
		),
		(
			"sidebar rail|expanded|fold <kind>|unfold <kind>|filter [text]",
			"the sidebar; kind: branches, remotes, tags, stashes, worktrees or submodules",
		),
		("web [\"<address>\"]", "the web panel"),
	],
};

/// Opens the repository of `--repo DIR` or the first positional (else,
/// windowed, the current directory; headless, [`fixture::repo`]).
///
/// The window has the traffic lights in its 56 px topbar. Headless: default
/// settings, never saved (so the system theme, driven by the `appearance`
/// command, and the sidebar expanded with every section open);
/// `crates/kraken/goldens` holds one scenario per view. Other flags (launch
/// services' `-psn_…`) are ignored.
#[stencil_window::app(
	name = "kraken",
	world = World,
	window = super::window::options,
	help = HELP,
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
	let headless = mode == Mode::Headless;
	let settings = if headless {
		Settings::default()
	} else {
		Settings::load()
	};
	if dir.is_none() {
		dir = Some(if headless {
			fixture::repo()?
		} else {
			std::env::current_dir().unwrap_or_default()
		});
	}
	let mut app = Kraken::new(Session::new(settings, Waker::default(), dir.as_deref(), headless));
	// Offscreen frames have no desktop behind them to show through.
	if !headless {
		stencil_kit::set_glass(&mut app.ui);
	}
	Ok(app)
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
				"back": r.can_travel(Travel::Back),
				"forward": r.can_travel(Travel::Forward),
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
			"tabs": s.tabs.iter().enumerate().map(|(i, t)| {
				let pip = match TabStatus::of(t).pip() {
					DockPip::None => Value::Null,
					DockPip::Attention(n) | DockPip::Accent(n) => json!(n),
					DockPip::Live => json!("live"),
				};
				json!({ "id": t.id, "title": t.title(), "active": i == s.active, "pip": pip })
			}).collect::<Vec<_>>(),
			"notes": notes,
			"palette": { "open": palette::is_open(self), "scope": format!("{scope:?}").to_lowercase(), "query": query },
			"dialog": dialog::is_open(self),
			"peek": super::peek::root(self).is_some_and(|p| self.ui.contains(p)),
			"diff_font": s.settings.editor_font_size,
			"editor": super::editor::state(self),
			"media": super::diff::media::state(self),
			"prefs": prefs::is_open(self),
			"terminal": s.tab().term_open,
			"sidebar": super::sidebar::state(self),
			"theme": format!("{:?}", self.theme).to_lowercase(),
			"viewport": self.ui.viewport,
			"focused": stencil_window::dump::focused_json(&self.ui),
		})
	}
}
