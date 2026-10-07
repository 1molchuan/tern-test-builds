//! World commands for file blocks (see `world`).
//! Commands act on the focused file block, else the newest file block of
//! the current tab.
//!
//! - `file open <path> [split|beside|tab|preview] [<line>[:<col>]] [nowait]`:
//!   opens a file ([`file::open`]); a relative path names a fixture in
//!   `goldens/fixtures/files`, else resolves like other fixtures. Waits until
//!   it loaded and highlighted unless `nowait`.
//! - `file scratch <name> [split|…] [nowait]`: copies fixture `<name>` into a
//!   fresh temp directory and opens the copy (goldens that edit, save or change
//!   the file on disk never touch the committed fixture).
//! - `file fixture
//!   large|longline|mdlong|huge|bin4g|git|gitmd|editorconfig|readonly [split|…]
//!   [nowait]`: generates a fixture into the temp directory (large ones are
//!   cached) and opens it. `large`: 1 000 000 lines of Rust-ish code (~42 MB);
//!   `longline`: one 5 MB minified JavaScript line; `mdlong`: a long Markdown
//!   document; `huge`: a 600 MiB log (read-only past the editable limit);
//!   `bin4g`: a sparse 4 GiB binary (paged as hex; marked records every 256
//!   MiB, taking no disk space beyond them); `git`: `sample.rs` in a repository
//!   with added, changed and deleted lines; `gitmd`: `notes.md` there with a
//!   changed paragraph and table row, a deleted list item and an added task;
//!   `editorconfig`: a file under an `.editorconfig` asking for two-space
//!   indents; `readonly`: a file without write permission.
//! - `file mode rendered|source|hex|image|model|text`: [`EditorHost::mode`].
//! - `file goto <line>[:<col>]` (1-based).
//! - `file offset <byte>` (decimal or `0x…`): the hex view's ⌃G.
//! - `file select <a> <b> [<a> <b>…]`: byte-offset selections (the last is
//!   primary; `a == b` is a caret).
//! - `file zoom fit|100|actual|<pct> [<x> <y>]`: the image view's zoom,
//!   anchored at viewport point (`x`, `y`).
//! - `file find "<query>" [regex] [case]`: opens the find bar searching (the
//!   hex view's when the block shows hex; `file wait` then waits for its
//!   count).
//! - `file save`, `file disk "<text>"` (overwrites the file on disk: the
//!   watcher reloads it or raises a conflict), `file delete-on-disk`.
//! - `file menu more`: opens the block's `⋯` menu; `file choose <action>`: runs
//!   a `⋯` menu action (`wrap`, `view-hex`, …) as choosing it would.
//! - `file change <n> hover|toggle|revert|stage`: git change `n` (0-based) of
//!   the code view: its hover bar, its old lines shown or hidden inline,
//!   reverted (one undoable edit), or staged into the index (settles once the
//!   hub answered and the diff landed).
//! - `file peek <line>:<col>` (1-based): what a force click on the code view's
//!   text there does (the link or path under it peeks; see
//!   [`super::quicklook`]); fails when no link or path is there. Settles once
//!   the peek's text loaded and highlighted.
//! - `file wait saved`: settles once no save runs and no auto-save delay is
//!   pending (the hub answers on its own thread, in real time).
//! - `file autosave off|focus|<ms>`: the auto-save setting
//!   ([`crate::settings::AutoSave`]), as the preferences set it.
//! - `file wait`: settles once every file block of the tab loaded and
//!   highlighted, and its git changes are current.
//! - `file wait loaded`: runs one frame once every file block of the tab
//!   loaded, highlighted or not (a shot then shows what the capture's own wait
//!   for the viewport's highlighting brings). Both fail when the tab has no
//!   file block.

use std::{
	io::Write,
	path::{Path, PathBuf},
	time::{Duration, Instant},
};

use parking_lot::Mutex;
use serde_json::{Value, json};
use stencil_editor::{CodeMut, EditorHost, EditorMut, HexMut, Load, MenuContext, Mode, Zoom};
use stencil_textbuf::{Selection, Selections};
use stencil_window::{CommandError, Settle};

use super::{
	Tern,
	file::{self, FileRef, Open, Where},
};
use crate::session::Pane;

/// Settle after a command (ms).
const SETTLED_MS: f64 = 350.0;
/// How long a change on disk gets to reach the block (real time).
const DISK_WAIT: Duration = Duration::from_millis(1500);
/// Where the committed fixtures live, under the crate.
pub(super) const FIXTURES: &str = "goldens/fixtures/files";
/// When a disk change's wait ends ([`File::Disk`], [`File::DeleteOnDisk`]).
static UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

/// A `file` world command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum File {
	/// `file open <path> [how] [line[:col]] [nowait]`.
	Open {
		/// The path as written.
		spec: String,
		/// The resolved path.
		path: PathBuf,
		/// Where it opens.
		how:  How,
		/// 1-based line and column.
		at:   Option<(u32, Option<u32>)>,
		/// Don't wait for the load.
		wait: bool,
	},
	/// `file scratch <name> [how] [nowait]`.
	Scratch(String, How, bool),
	/// `file fixture <name> [how] [nowait]`.
	Fixture(String, How, bool),
	/// `file mode <mode>`.
	Mode(Mode),
	/// `file goto <line>[:<col>]`.
	Goto(u32, Option<u32>),
	/// `file offset <byte>`.
	Offset(u64),
	/// `file select <a> <b>…`.
	Select(Vec<(usize, usize)>),
	/// `file zoom <zoom> [x y]`: the zoom as written.
	Zoom(String, Option<[i32; 2]>),
	/// `file find "<query>" [regex] [case]`.
	Find {
		/// The query.
		query: String,
		/// As a regular expression.
		regex: bool,
		/// Matching case.
		case:  bool,
	},
	/// `file save`.
	Save,
	/// `file disk "<text>"`.
	Disk(String),
	/// `file delete-on-disk`.
	DeleteOnDisk,
	/// `file menu more`.
	Menu,
	/// `file choose <action>`.
	Choose(String),
	/// `file change <n> <act>`.
	Change(usize, ChangeAct),
	/// `file wait`.
	Wait,
	/// `file wait loaded`.
	Loaded,
	/// `file wait saved`.
	Saved,
	/// `file autosave off|focus|<ms>`.
	AutoSave(crate::settings::AutoSave),
	/// `file peek <line>:<col>`.
	Peek(u32, u32),
}

/// What `file change` does with a git change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeAct {
	/// Shows its hover bar.
	Hover,
	/// Shows or hides its old lines inline.
	Toggle,
	/// Reverts it.
	Revert,
	/// Stages it.
	Stage,
}

impl ChangeAct {
	/// The word for it.
	const fn word(self) -> &'static str {
		match self {
			Self::Hover => "hover",
			Self::Toggle => "toggle",
			Self::Revert => "revert",
			Self::Stage => "stage",
		}
	}
}

/// Where `file open` puts the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
	/// The default place ([`Where::Default`]).
	Default,
	/// A split beside the focused pane (`split`, `beside`).
	Split,
	/// A new tab.
	Tab,
	/// The tab's preview block.
	Preview,
}

impl How {
	/// The word for it (`None` for the default).
	const fn word(self) -> Option<&'static str> {
		match self {
			Self::Default => None,
			Self::Split => Some("split"),
			Self::Tab => Some("tab"),
			Self::Preview => Some("preview"),
		}
	}

	/// The session's placement.
	const fn place(self) -> Where {
		match self {
			Self::Default => Where::Default,
			Self::Split => Where::Beside,
			Self::Tab => Where::Tab,
			Self::Preview => Where::Preview,
		}
	}
}

/// Canonical DSL spelling; parses back to the same command.
impl std::fmt::Display for File {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		let tail = |f: &mut std::fmt::Formatter<'_>, how: How, wait: bool| {
			if let Some(word) = how.word() {
				write!(f, " {word}")?;
			}
			if wait { Ok(()) } else { write!(f, " nowait") }
		};
		match self {
			Self::Open { spec, how, at, wait, .. } => {
				write!(f, "file open {spec:?}")?;
				if let Some(word) = how.word() {
					write!(f, " {word}")?;
				}
				match at {
					Some((line, Some(col))) => write!(f, " {line}:{col}")?,
					Some((line, None)) => write!(f, " {line}")?,
					None => {},
				}
				if *wait { Ok(()) } else { write!(f, " nowait") }
			},
			Self::Scratch(name, how, wait) => {
				write!(f, "file scratch {name:?}")?;
				tail(f, *how, *wait)
			},
			Self::Fixture(name, how, wait) => {
				write!(f, "file fixture {name}")?;
				tail(f, *how, *wait)
			},
			Self::Mode(mode) => write!(f, "file mode {}", mode.name()),
			Self::Goto(line, Some(col)) => write!(f, "file goto {line}:{col}"),
			Self::Goto(line, None) => write!(f, "file goto {line}"),
			Self::Offset(at) => write!(f, "file offset {at:#x}"),
			Self::Select(sels) => {
				write!(f, "file select")?;
				sels.iter().try_for_each(|(a, b)| write!(f, " {a} {b}"))
			},
			Self::Zoom(zoom, Some([x, y])) => write!(f, "file zoom {zoom} {x} {y}"),
			Self::Zoom(zoom, None) => write!(f, "file zoom {zoom}"),
			Self::Find { query, regex, case } => {
				write!(f, "file find {query:?}")?;
				if *regex {
					write!(f, " regex")?;
				}
				if *case {
					write!(f, " case")?;
				}
				Ok(())
			},
			Self::Save => write!(f, "file save"),
			Self::Disk(text) => write!(f, "file disk {text:?}"),
			Self::DeleteOnDisk => write!(f, "file delete-on-disk"),
			Self::Menu => write!(f, "file menu more"),
			Self::Choose(action) => write!(f, "file choose {action}"),
			Self::Change(n, act) => write!(f, "file change {n} {}", act.word()),
			Self::Wait => write!(f, "file wait"),
			Self::Loaded => write!(f, "file wait loaded"),
			Self::Saved => write!(f, "file wait saved"),
			Self::AutoSave(crate::settings::AutoSave::Off) => write!(f, "file autosave off"),
			Self::AutoSave(crate::settings::AutoSave::OnFocusChange) => {
				write!(f, "file autosave focus")
			},
			Self::AutoSave(crate::settings::AutoSave::AfterDelay(ms)) => {
				write!(f, "file autosave {ms}")
			},
			Self::Peek(line, col) => write!(f, "file peek {line}:{col}"),
		}
	}
}

/// The fixture generators `file fixture` knows.
const GENERATED: [&str; 9] =
	["large", "longline", "mdlong", "huge", "bin4g", "git", "gitmd", "editorconfig", "readonly"];

impl File {
	/// Parses `file …`; `resolve` finds fixture paths the way other world
	/// commands do.
	pub fn parse(
		words: &[&str],
		resolve: impl Fn(&str) -> Result<PathBuf, String>,
	) -> Result<Self, String> {
		let usage = || {
			String::from(
				"file takes open|scratch|fixture|mode|goto|offset|select|zoom|find|save|disk|\
				 delete-on-disk|menu|choose|change|peek|autosave|wait",
			)
		};
		let (head, rest) = words.split_first().ok_or_else(usage)?;
		let first = || {
			rest
				.first()
				.copied()
				.ok_or_else(|| format!("file {head} takes an argument"))
		};
		// Placement and `nowait` words after the first argument.
		let placement = |words: &[&str]| -> Result<(How, bool, Vec<String>), String> {
			let (mut how, mut wait, mut other) = (How::Default, true, Vec::new());
			for &w in words {
				match w {
					"split" | "beside" => how = How::Split,
					"tab" => how = How::Tab,
					"preview" => how = How::Preview,
					"nowait" => wait = false,
					_ => other.push(w.to_owned()),
				}
			}
			Ok((how, wait, other))
		};
		Ok(match *head {
			"open" => {
				let spec = first()?.to_owned();
				let (how, wait, other) = placement(&rest[1..])?;
				let at = match other.as_slice() {
					[] => None,
					[pos] => Some(position(pos).ok_or_else(|| format!("file open: bad line {pos:?}"))?),
					_ => {
						return Err(String::from(
							"file open takes <path> [split|tab|preview] [line[:col]] [nowait]",
						));
					},
				};
				let path = fixture_path(&spec, &resolve)?;
				Self::Open { spec, path, how, at, wait }
			},
			"scratch" => {
				let name = first()?.to_owned();
				let (how, wait, other) = placement(&rest[1..])?;
				if !other.is_empty() || name.contains('/') {
					return Err(String::from(
						"file scratch takes a fixture name [split|tab|preview] [nowait]",
					));
				}
				Self::Scratch(name, how, wait)
			},
			"fixture" => {
				let name = first()?;
				if !GENERATED.contains(&name) {
					return Err(format!("file fixture takes {}", GENERATED.join(", ")));
				}
				let (how, wait, other) = placement(&rest[1..])?;
				if !other.is_empty() {
					return Err(String::from("file fixture takes <name> [split|tab|preview] [nowait]"));
				}
				Self::Fixture(name.to_owned(), how, wait)
			},
			"mode" => Self::Mode(match first()? {
				"rendered" => Mode::Rendered,
				"source" => Mode::Source,
				"hex" => Mode::Hex,
				"image" => Mode::Image,
				"model" => Mode::Model,
				"text" => Mode::Text,
				_ => {
					return Err(String::from(
						"file mode takes rendered, source, hex, image, model or text",
					));
				},
			}),
			"goto" => {
				let (line, col) =
					position(first()?).ok_or_else(|| String::from("file goto takes <line>[:<col>]"))?;
				Self::Goto(line, col)
			},
			"offset" => {
				let word = first()?;
				let at = match word.strip_prefix("0x") {
					Some(hex) => u64::from_str_radix(hex, 16),
					None => word.parse(),
				};
				Self::Offset(at.map_err(|_| String::from("file offset takes a byte offset"))?)
			},
			"select" => {
				let n: Vec<usize> = rest
					.iter()
					.map(|w| w.parse())
					.collect::<Result<_, _>>()
					.map_err(|_| String::from("file select takes byte offsets"))?;
				if n.is_empty() || !n.len().is_multiple_of(2) {
					return Err(String::from("file select takes <a> <b> pairs"));
				}
				Self::Select(n.chunks(2).map(|p| (p[0], p[1])).collect())
			},
			"zoom" => {
				let zoom = first()?.to_owned();
				zoom_of(&zoom)
					.ok_or_else(|| String::from("file zoom takes fit, 100, actual or a percentage"))?;
				let at = match &rest[1..] {
					[] => None,
					[x, y] => Some([
						x.parse().map_err(|_| String::from("file zoom: bad x"))?,
						y.parse().map_err(|_| String::from("file zoom: bad y"))?,
					]),
					_ => return Err(String::from("file zoom takes <zoom> [<x> <y>]")),
				};
				Self::Zoom(zoom, at)
			},
			"find" => {
				let query = first()?.to_owned();
				let (mut regex, mut case) = (false, false);
				for &w in &rest[1..] {
					match w {
						"regex" => regex = true,
						"case" => case = true,
						_ => return Err(String::from("file find takes \"<query>\" [regex] [case]")),
					}
				}
				Self::Find { query, regex, case }
			},
			"save" => Self::Save,
			"disk" => Self::Disk(first()?.to_owned()),
			"delete-on-disk" => Self::DeleteOnDisk,
			"menu" => match first()? {
				"more" => Self::Menu,
				_ => return Err(String::from("file menu takes more")),
			},
			"choose" => {
				let action = first()?;
				if stencil_editor::FileAction::from_menu_id(action).is_none() {
					return Err(format!(
						"no file menu action {action:?}; file choose takes compare|keep-mine|\
						 use-disk|recreate|close|discard|reveal|open-outside|retry|save-as|\
						 view-hex|view-text|save|revert|wrap|copy-path|copy-relative-path|\
						 create-folders|copy-markdown|eol:lf|eol:crlf|eol:cr|mode:<mode>|\
						 reopen:<encoding>"
					));
				}
				Self::Choose(action.to_owned())
			},
			"change" => {
				let usage = || String::from("file change takes <n> hover|toggle|revert|stage");
				let [n, act] = rest else {
					return Err(usage());
				};
				let n = n.parse().map_err(|_| usage())?;
				let act = match *act {
					"hover" => ChangeAct::Hover,
					"toggle" => ChangeAct::Toggle,
					"revert" => ChangeAct::Revert,
					"stage" => ChangeAct::Stage,
					_ => return Err(usage()),
				};
				Self::Change(n, act)
			},
			"peek" => {
				let usage = || String::from("file peek takes <line>:<col>");
				match position(first()?) {
					Some((line, Some(col))) => Self::Peek(line, col),
					_ => return Err(usage()),
				}
			},
			"autosave" => {
				use crate::settings::AutoSave;
				Self::AutoSave(match first()? {
					"off" => AutoSave::Off,
					"focus" => AutoSave::OnFocusChange,
					ms => AutoSave::AfterDelay(
						ms.parse()
							.map_err(|_| String::from("file autosave takes off, focus or <ms>"))?,
					),
				})
			},
			"wait" => match rest.first().copied() {
				None => Self::Wait,
				Some("loaded") => Self::Loaded,
				Some("saved") => Self::Saved,
				Some(_) => return Err(String::from("file wait takes nothing, `loaded` or `saved`")),
			},
			_ => return Err(usage()),
		})
	}

	/// Runs the command.
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		let fail = CommandError::Failed;
		let loaded = Settle::Until { done: settled, then: SETTLED_MS };
		match self {
			Self::Open { path, how, at, wait, .. } => {
				open(app, path, *how, *at)?;
				return Ok(if *wait { loaded } else { Settle::NONE });
			},
			Self::Scratch(name, how, wait) => {
				let path = scratch(name).map_err(|e| fail(format!("scratch {name}: {e}")))?;
				open(app, &path, *how, None)?;
				return Ok(if *wait { loaded } else { Settle::NONE });
			},
			Self::Fixture(name, how, wait) => {
				let path = generate(name).map_err(|e| fail(format!("fixture {name}: {e}")))?;
				open(app, &path, *how, None)?;
				return Ok(if *wait { loaded } else { Settle::NONE });
			},
			// Nothing to wait for passes vacuously: a golden whose block never
			// opened must fail here, not shoot the wrong screen.
			Self::Wait | Self::Loaded if blocks(app).is_empty() => {
				return Err(fail(String::from("file wait: no file block in the current tab")));
			},
			Self::Wait => return Ok(loaded),
			Self::Loaded => return Ok(Settle::Until { done: all_loaded, then: 0.0 }),
			Self::Saved => return Ok(Settle::Until { done: file::saves_settled, then: SETTLED_MS }),
			Self::AutoSave(auto_save) => {
				app.session.settings.files.auto_save = *auto_save;
				app.session.save_settings();
				app.render();
				return Ok(Settle::After(SETTLED_MS));
			},
			_ => {},
		}
		let id = target(app).ok_or_else(|| fail(String::from("no file block")))?;
		match self {
			Self::Mode(mode) => EditorHost::mode(app, id, *mode),
			Self::Goto(line, col) => {
				file::goto(app, id, line.saturating_sub(1), col.unwrap_or(1).saturating_sub(1));
			},
			Self::Offset(at) => {
				let HexMut { ui, view, .. } = app
					.hex(id)
					.ok_or_else(|| fail(String::from("no hex view")))?;
				view.goto(ui, *at);
			},
			Self::Select(sels) => {
				{
					let CodeMut { ui, view, doc } = app
						.code(id, 0)
						.ok_or_else(|| fail(String::from("no code view")))?;
					let len = doc.text.len();
					let primary = sels.len() - 1;
					let sels = sels
						.iter()
						.map(|&(a, b)| Selection::new(a.min(len), b.min(len)));
					view.set_selections(ui, &doc, Selections::new(sels, primary));
					view.focus(ui);
				}
				app.selection_changed(id);
			},
			Self::Zoom(zoom, at) => {
				let zoom = zoom_of(zoom).unwrap_or(Zoom::Fit);
				let EditorMut { ui, view, .. } = app
					.editor(id)
					.ok_or_else(|| fail(String::from("no file block")))?;
				let image = view
					.image_mut()
					.ok_or_else(|| fail(String::from("no image view")))?;
				image.zoom(ui, zoom, at.map(|[x, y]| [x as f32, y as f32]));
			},
			Self::Find { query, case, .. }
				if app
					.session
					.pane(id)
					.and_then(Pane::file)
					.is_some_and(|b| b.mode == Mode::Hex) =>
			{
				let HexMut { ui, view, .. } = app
					.hex(id)
					.ok_or_else(|| fail(String::from("no hex view")))?;
				view.find_mut().opts.case = *case;
				view
					.find_mut()
					.show(ui, stencil_editor::find::Mode::Find, false, Some(query));
				view.find_changed(ui);
			},
			Self::Find { query, regex, case } => {
				{
					let CodeMut { ui, view, doc } = app
						.code(id, 0)
						.ok_or_else(|| fail(String::from("no code view")))?;
					view.search(ui, &doc, query, *case, *regex);
				}
				app.selection_changed(id);
			},
			Self::Peek(line, col) => {
				let found = {
					let CodeMut { ui, view, doc } = app
						.code(id, 0)
						.ok_or_else(|| fail(String::from("no code view")))?;
					let at = stencil_editor::file::offset_at(
						&doc.text,
						line.saturating_sub(1),
						col.saturating_sub(1),
					);
					view.link_box(ui, &doc, at)
				};
				let (target, rect) =
					found.ok_or_else(|| fail(format!("no link or path at {line}:{col}")))?;
				if !app.peek(id, &target, rect) {
					return Err(fail(format!("nothing to peek at {line}:{col}")));
				}
				return Ok(Settle::Until { done: super::quicklook::settled, then: SETTLED_MS });
			},
			Self::Save => file::save(app, id),
			Self::Disk(text) => {
				let path = path_of(app, id)?;
				std::fs::write(&path, text).map_err(|e| fail(format!("{}: {e}", path.display())))?;
				return Ok(disk_wait());
			},
			Self::DeleteOnDisk => {
				let path = path_of(app, id)?;
				std::fs::remove_file(&path).map_err(|e| fail(format!("{}: {e}", path.display())))?;
				return Ok(disk_wait());
			},
			Self::Menu => {
				let bar = app.stage.file(id).map(stencil_editor::FileView::toolbar);
				let bar = bar.ok_or_else(|| fail(String::from("no file view")))?;
				let r = app.ui.rect(bar);
				file::menu(app, id, r.x + r.w - 8.0, r.y + r.h, &MenuContext::More);
			},
			Self::Choose(action) => {
				if !file::menu_action(app, &format!("file.{id}.act.{action}")) {
					return Err(fail(format!("no file menu action {action:?}")));
				}
			},
			Self::Change(n, act) => {
				let no = || fail(format!("no git change {n}"));
				match act {
					ChangeAct::Hover | ChangeAct::Toggle => {
						let CodeMut { ui, view, doc } = app
							.code(id, 0)
							.ok_or_else(|| fail(String::from("no code view")))?;
						if *n >= view.hunks().len() {
							return Err(no());
						}
						if *act == ChangeAct::Hover {
							view.hover_hunk(ui, &doc, Some(*n));
						} else {
							view.toggle_old_lines(ui, &doc, *n);
						}
					},
					ChangeAct::Revert => {
						let changes = {
							let CodeMut { view, doc, .. } = app
								.code(id, 0)
								.ok_or_else(|| fail(String::from("no code view")))?;
							view.revert_change(&doc, *n).ok_or_else(no)?
						};
						stencil_editor::apply_edit(app, id, changes, stencil_textbuf::EditKind::Replace);
					},
					ChangeAct::Stage => {
						let hunk = {
							let CodeMut { view, doc, .. } = app
								.code(id, 0)
								.ok_or_else(|| fail(String::from("no code view")))?;
							view
								.stage_change(&doc, *n)
								.ok_or_else(|| fail(format!("git change {n} cannot be staged")))?
						};
						app.stage(id, hunk);
					},
				}
				app.render();
				return Ok(if matches!(act, ChangeAct::Revert | ChangeAct::Stage) {
					loaded
				} else {
					Settle::After(SETTLED_MS)
				});
			},
			Self::Open { .. }
			| Self::Scratch(..)
			| Self::Fixture(..)
			| Self::Wait
			| Self::Loaded
			| Self::Saved
			| Self::AutoSave(_) => {},
		}
		app.render();
		Ok(Settle::After(SETTLED_MS))
	}
}

/// `<line>[:<col>]`.
fn position(word: &str) -> Option<(u32, Option<u32>)> {
	let (line, col) = word
		.split_once(':')
		.map_or((word, None), |(l, c)| (l, Some(c)));
	let col = match col {
		Some(c) => Some(c.parse().ok()?),
		None => None,
	};
	Some((line.parse().ok()?, col))
}

/// `fit|100|actual|<pct>[%]`.
fn zoom_of(word: &str) -> Option<Zoom> {
	match word {
		"fit" => Some(Zoom::Fit),
		"100" => Some(Zoom::Hundred),
		"actual" => Some(Zoom::Actual),
		_ => word
			.trim_end_matches('%')
			.parse::<f32>()
			.ok()
			.filter(|p| *p > 0.0)
			.map(Zoom::Percent),
	}
}

/// A path as written: absolute as is, else a committed fixture when one
/// has that name, else resolved like other fixtures.
fn fixture_path(
	spec: &str,
	resolve: impl Fn(&str) -> Result<PathBuf, String>,
) -> Result<PathBuf, String> {
	if !Path::new(spec).is_absolute()
		&& let Ok(root) = stencil_window::fixture_root!()
	{
		let committed = root.join(FIXTURES).join(spec);
		if committed.exists() {
			return Ok(committed);
		}
	}
	resolve(spec)
}

/// Opens `path` per `how` at `at`.
fn open(
	app: &mut Tern,
	path: &Path,
	how: How,
	at: Option<(u32, Option<u32>)>,
) -> Result<(), CommandError> {
	let open = Open {
		file: FileRef::local(path),
		line: at.map(|a| a.0),
		col:  at.and_then(|a| a.1),
		how:  how.place(),
	};
	file::open_from(app, open, crate::plugins::Origin::Palette)
		.ok_or_else(|| CommandError::Failed(format!("{} did not open", path.display())))?;
	app.render();
	Ok(())
}

/// The file block commands act on: the focused one, else the newest file
/// block of the current tab.
fn target(app: &Tern) -> Option<u64> {
	file::focused(app).or_else(|| {
		blocks(app)
			.into_iter()
			.max_by_key(|&(_, at)| at)
			.map(|(id, _)| id)
	})
}

/// The current tab's file blocks, with when each was focused.
fn blocks(app: &Tern) -> Vec<(u64, u64)> {
	let s = &app.session;
	s.tabs.get(s.active).map_or_else(Vec::new, |tab| {
		tab.root
			.leaves()
			.into_iter()
			.filter_map(|id| s.pane(id).and_then(Pane::file).map(|b| (id, b.focused_at)))
			.collect()
	})
}

/// Whether every file block of the current tab loaded and highlighted.
fn settled(app: &Tern) -> bool {
	blocks(app).iter().all(|&(id, _)| file::settled(app, id))
}

/// Whether every file block of the current tab loaded (or failed).
fn all_loaded(app: &Tern) -> bool {
	blocks(app).iter().all(|&(id, _)| {
		file::load(app, id).is_some_and(|l| !matches!(l, Load::Opening | Load::Loading { .. }))
	})
}

/// The path block `id` shows.
fn path_of(app: &Tern, id: u64) -> Result<PathBuf, CommandError> {
	app.session
		.pane(id)
		.and_then(Pane::file)
		.map(|b| b.file.path.clone())
		.ok_or_else(|| CommandError::Failed(String::from("no file block")))
}

/// Waits (real time) for a change on disk to reach the block.
fn disk_wait() -> Settle<Tern> {
	*UNTIL.lock() = Some(Instant::now() + DISK_WAIT);
	Settle::Until { done: disk_done, then: SETTLED_MS }
}

/// Whether the disk change's wait ended.
fn disk_done(_app: &Tern) -> bool {
	UNTIL.lock().is_none_or(|t| Instant::now() >= t)
}

/// The temp directory fixtures are generated into.
fn temp(sub: &str) -> std::io::Result<PathBuf> {
	let dir = std::env::temp_dir().join(sub);
	std::fs::create_dir_all(&dir)?;
	Ok(dir)
}

/// A fresh directory for this process under `tern-scratch` (emptied).
fn fresh(name: &str) -> std::io::Result<PathBuf> {
	let dir = temp("tern-scratch")?.join(format!("{}-{name}", std::process::id()));
	if dir.exists() {
		let _ = make_writable(&dir);
		std::fs::remove_dir_all(&dir)?;
	}
	std::fs::create_dir_all(&dir)?;
	Ok(dir)
}

/// Gives every file under `dir` write permission back (so it can be
/// removed after `readonly`).
fn make_writable(dir: &Path) -> std::io::Result<()> {
	for entry in std::fs::read_dir(dir)? {
		let path = entry?.path();
		let mut perms = std::fs::metadata(&path)?.permissions();
		#[allow(
			clippy::permissions_set_readonly_false,
			reason = "fixtures are made writable on purpose; they are throwaway scratch files"
		)]
		perms.set_readonly(false);
		std::fs::set_permissions(&path, perms)?;
	}
	Ok(())
}

/// Copies committed fixture `name` into a fresh directory; returns the
/// copy.
fn scratch(name: &str) -> std::io::Result<PathBuf> {
	let from = stencil_window::fixture_root!()?.join(FIXTURES).join(name);
	let to = fresh(name)?.join(name);
	std::fs::copy(&from, &to)?;
	Ok(to)
}

/// Generates fixture `name` (see the module docs); returns the file to
/// open.
fn generate(name: &str) -> std::io::Result<PathBuf> {
	let sample =
		|| stencil_window::fixture_root!().map(|root| root.join(FIXTURES).join("sample.rs"));
	match name {
		"large" => cached("large.rs", large),
		"longline" => cached("longline.min.js", longline),
		"mdlong" => cached("long.md", mdlong),
		"huge" => {
			let path = temp("tern-fixtures")?.join("huge-600m.log");
			if !path.exists() {
				// Text over the 512 MiB limit: numbered log lines.
				let part = path.with_extension("part");
				let mut out = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&part)?);
				let (mut written, mut n) = (0u64, 0u64);
				while written < 600 << 20 {
					let line = format!(
						"{n:09}  INFO worker-{} request served in {} ms, cache hit\n",
						n % 64,
						n % 997
					);
					out.write_all(line.as_bytes())?;
					written += line.len() as u64;
					n += 1;
				}
				out.flush()?;
				drop(out);
				std::fs::rename(&part, &path)?;
			}
			Ok(path)
		},
		"bin4g" => {
			let path = temp("tern-fixtures")?.join("sparse-4g.bin");
			if !path.exists() {
				// Past the 2 GiB text limit: a hole with a record every
				// 256 MiB (and one at the very end).
				let part = path.with_extension("part");
				let mut out = std::fs::File::create(&part)?;
				let size: u64 = 4 << 30;
				out.set_len(size)?;
				let mut at = 0;
				while at < size {
					let record = format!("\0\u{1}STENCIL-MARK @{at:#011x}\u{2}\0");
					std::io::Seek::seek(&mut out, std::io::SeekFrom::Start(at))?;
					out.write_all(record.as_bytes())?;
					at += 256 << 20;
				}
				std::io::Seek::seek(&mut out, std::io::SeekFrom::Start(size - 16))?;
				out.write_all(b"\0\0\0\0STENCIL-END\0")?;
				drop(out);
				std::fs::rename(&part, &path)?;
			}
			Ok(path)
		},
		"git" => committed("git", &sample()?, |lines| {
			// Changed (line 24), added (after 40) and deleted (45–47) lines.
			lines[23] = "pub const WORKERS: usize = 8; // changed";
			lines.drain(44..47);
			lines.splice(40..40, ["// Added line one.", "// Added line two."]);
		}),
		"gitmd" => {
			let notes = stencil_window::fixture_root!()?
				.join(FIXTURES)
				.join("notes.md");
			committed("gitmd", &notes, |lines| {
				// A changed paragraph line (11), a deleted list item (17), an
				// added task (after 28) and a changed table row (36).
				lines[35] = "| Markdown  | Rendered     | yes   | 6 KB   |";
				lines.insert(28, "- [ ] Write the release notes");
				lines.remove(16);
				lines[10] = "inline math $e^{i\\pi} + 1 = 0$, all in one paragraph.";
			})
		},
		"editorconfig" => {
			let dir = fresh("editorconfig")?;
			std::fs::write(
				dir.join(".editorconfig"),
				"root = true\n\n[*]\nindent_style = space\nindent_size = 2\nend_of_line = \
				 lf\ninsert_final_newline = true\n",
			)?;
			let path = dir.join("config.rs");
			std::fs::write(
				&path,
				"fn main() {\n  let indent = \"two spaces\";\n  if true {\n    \
				 println!(\"{indent}\");\n  }\n}\n",
			)?;
			Ok(path)
		},
		"readonly" => {
			let path = fresh("readonly")?.join("sample.rs");
			std::fs::copy(sample()?, &path)?;
			let mut perms = std::fs::metadata(&path)?.permissions();
			perms.set_readonly(true);
			std::fs::set_permissions(&path, perms)?;
			Ok(path)
		},
		_ => Err(std::io::Error::other("unknown fixture")),
	}
}

/// Fixture `from` committed in a fresh repository `name`, then changed in
/// the worktree by `edit` (on its lines); returns the file to open.
fn committed(
	name: &str,
	from: &Path,
	edit: impl FnOnce(&mut Vec<&str>),
) -> std::io::Result<PathBuf> {
	let dir = fresh(name)?;
	let path = dir.join(from.file_name().unwrap_or_default());
	std::fs::copy(from, &path)?;
	let git = |args: &[&str]| -> std::io::Result<()> {
		let ok = std::process::Command::new("git")
			.args([
				"-c",
				"user.name=Tern",
				"-c",
				"user.email=tern@example.com",
				"-c",
				"commit.gpgsign=false",
			])
			.args(args)
			.current_dir(&dir)
			.stdout(std::process::Stdio::null())
			.stderr(std::process::Stdio::null())
			.status()?
			.success();
		if ok {
			Ok(())
		} else {
			Err(std::io::Error::other(format!("git {}", args.join(" "))))
		}
	};
	git(&["init", "-q"])?;
	git(&["add", "."])?;
	git(&["commit", "-q", "-m", "fixture"])?;
	let text = std::fs::read_to_string(&path)?;
	let mut lines: Vec<&str> = text.lines().collect();
	edit(&mut lines);
	std::fs::write(&path, lines.join("\n") + "\n")?;
	Ok(path)
}

/// `tern-fixtures/<file>` in the temp directory, written by `write` unless
/// it is there already.
fn cached(
	file: &str,
	write: fn(&mut dyn Write) -> std::io::Result<()>,
) -> std::io::Result<PathBuf> {
	let path = temp("tern-fixtures")?.join(file);
	if path.metadata().is_ok_and(|m| m.len() > 0) {
		return Ok(path);
	}
	let part = path.with_extension("part");
	let mut out = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&part)?);
	write(&mut out)?;
	out.flush()?;
	drop(out);
	std::fs::rename(&part, &path)?;
	Ok(path)
}

/// 1 000 000 lines of varied Rust-ish code (~42 MB).
fn large(out: &mut dyn Write) -> std::io::Result<()> {
	const SHAPES: [&str; 8] = [
		"\t/// Returns the {i}th value, doubled when it is even.",
		"\tpub fn value_{i}(&self, x: u64) -> Option<u64> {{ self.items.get({i} % 64).map(|v| v * \
		 x) }}",
		"\tlet name_{i}: &str = \"item {i} of the large fixture\"; // a string",
		"\tif count_{i} >= 0x{i:x} && flag {{ total += {i}.5_f64 as u64; }} else {{ total -= 1; }}",
		"\t#[inline] const LIMIT_{i}: usize = {i} << 2; /* block comment */",
		"\tmatch state {{ State::Ready => run({i}), State::Busy(n) => wait(n + {i}), _ => {{}} }}",
		"\tfor (k, v) in map_{i}.iter().filter(|(k, _)| k.len() > 3) {{ println!(\"{{k}}={{v}}\"); \
		 }}",
		"",
	];
	for i in 0..1_000_000u32 {
		if i % 40 == 0 {
			writeln!(out, "impl Block{} {{", i / 40)?;
			continue;
		}
		if i % 40 == 39 {
			writeln!(out, "}}")?;
			continue;
		}
		let shape = SHAPES[(i as usize * 7 + (i as usize / 40)) % SHAPES.len()];
		#[allow(
			clippy::literal_string_with_formatting_args,
			reason = "`{i}` and `{i:x}` are the shape templates' own placeholders"
		)]
		writeln!(
			out,
			"{}",
			shape
				.replace("{i}", &i.to_string())
				.replace("{i:x}", &format!("{i:x}"))
				.replace("{{", "{")
				.replace("}}", "}")
		)?;
	}
	Ok(())
}

/// One 5 MB line of minified JavaScript.
fn longline(out: &mut dyn Write) -> std::io::Result<()> {
	let mut n = 0usize;
	let mut i = 0u32;
	while n < 5_000_000 {
		let chunk = format!(
			"function f{i}(a,b){{var c=a+b*{i};if(c>{i}){{return\"v{i}\"+c}}for(var \
			 k=0;k<a.length;k++){{b[k]=a[k]^{i}}}return c}};"
		);
		out.write_all(chunk.as_bytes())?;
		n += chunk.len();
		i += 1;
	}
	out.write_all(b"\n")
}

/// A long Markdown document (sections of prose, lists, code and tables).
fn mdlong(out: &mut dyn Write) -> std::io::Result<()> {
	writeln!(out, "# A long document\n")?;
	for i in 1..=600 {
		writeln!(
			out,
			"## Section {i}\n\nParagraph {i} runs long enough to wrap in a narrow block, with *emphasis*, **strong** text, \
			 `code {i}` and a [link](https://example.com/{i}).\n\n- point {i}.1\n- point {i}.2\n- [ ] task {i}\n\n```rust\nfn \
			 section_{i}() -> u32 {{ {i} }}\n```\n\n| n | square |\n|---|---:|\n| {i} | {} |\n",
			i * i
		)?;
	}
	Ok(())
}

/// Reads a file block's current document window or its media and byte-selection
/// facts.
pub fn read(app: &Tern, id: u64, caps: &super::read::Caps) -> Value {
	let Some(block) = app.session.pane(id).and_then(Pane::file) else {
		return json!({});
	};
	let mut value = file::read_content(app, id, caps);
	value["path"] = json!(block.file.path.to_string_lossy());
	value["host"] = json!(block.file.host);
	value["kind"] = json!(format!("{:?}", block.kind).to_lowercase());
	value["mode"] = json!(block.mode.name());
	value["dirty"] = json!(block.dirty);
	value
}

/// The file blocks for `state.file_blocks[]`:
/// every tab's, with what the views know cheaply.
pub fn state(app: &mut Tern) -> Value {
	let ids: Vec<u64> = app
		.session
		.tabs
		.iter()
		.flat_map(|t| t.root.leaves())
		.filter(|&id| app.session.pane(id).and_then(Pane::file).is_some())
		.collect();
	ids.into_iter()
		.filter_map(|id| {
			let block = app.session.pane(id).and_then(Pane::file)?;
			let mode = block.mode;
			let mut row = json!({
				"id": id,
				"path": block.file.path.to_string_lossy(),
				"host": block.file.host,
				"kind": format!("{:?}", block.kind).to_lowercase(),
				"mode": block.mode.name(),
				"dirty": block.dirty,
				"bar": file::bar_name(app, id),
				"preview": block.preview,
				"load": match file::load(app, id) {
					None | Some(Load::Opening) => json!("opening"),
					Some(Load::Loading { done, total }) => json!({ "done": done, "total": total }),
					Some(Load::Ready) => json!("ready"),
					Some(Load::Failed(_)) => json!("failed"),
				},
			});
			if let Some(CodeMut { view, doc, .. }) = app.code(id, 0) {
				let facts = view.facts(&doc);
				row["caret"] = json!([facts.line, facts.col]);
				row["selections"] = json!(facts.selections);
			}
			if let Some(EditorMut { view, .. }) = app.editor(id)
				&& let Some(image) = view.image_mut()
			{
				row["zoom"] = json!(image.facts().zoom);
			}
			if mode == Mode::Hex
				&& let Some(HexMut { view, .. }) = app.hex(id)
			{
				let sel = view.selection();
				let hits = &view.find_mut().hits;
				row["hex"] = json!({
					"selection": [sel.start, sel.end],
					"matches": hits.starts.len(),
					"counted": hits.done,
					"current": hits.current.as_ref().map(|r| r.start),
				});
			}
			Some(row)
		})
		.collect()
}
