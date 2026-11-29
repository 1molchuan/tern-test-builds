//! The path picker: the git forms' and Git preferences' replacement for
//! native file dialogs.
//!
//! A text field with live completion: as the user types, the directory the
//! path points into is listed below the field, filtered by the typed name
//! (case-insensitive prefix; dot-entries only when the prefix starts with
//! `.`), git repositories marked with a branch icon. `~` expands to the home
//! directory and relative paths resolve against it. ↑/↓ move through the
//! list, Tab completes the highlighted entry while there is something to
//! complete (a partly typed name, or a highlight the user moved; a
//! directory gains a trailing `/` so the next level lists at once; else
//! Tab moves focus on), Enter completes it once the user
//! moved the highlight (else it submits the surrounding form), a click
//! completes too.
//!
//! Inline pickers (dialogs) keep the list open under the field, like a
//! small browser; floating pickers (preferences) drop it down while the
//! field has focus. Hosts keep their [`Picker`]s (the git dialog's and the
//! Git preferences page's state) and hear about edits through
//! [`Picker::on_change`].
//!
//! A picker lists where its [`Source`] is: this machine's folders at once,
//! a remote host's through its daemon ([`poll`] shows them as they
//! arrive; `~` is that host's home, and repositories are not marked
//! there).

use std::{
	cell::RefCell,
	path::{Path, PathBuf},
	rc::Rc,
};

use stencil_i18n::tr;
use stencil_kit::{
	Completion, CompletionPointer, Empty, EmptySize, ListboxReveal, ListboxRow, TextField,
};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, EventKind, Key, NodeId, ui};

use crate::{browse::Source, daemon::client::Depth, view::Tern};

/// Most entries listed at once.
const LIMIT: usize = 120;

/// What the picker completes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
	/// Directories only (open, create, clone into).
	Dir,
	/// Files and the directories leading to them (patches, keys, programs).
	File,
}

/// One listed directory entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
	/// Its file name.
	pub name: String,
	/// A directory (following symlinks).
	pub dir:  bool,
	/// A directory holding a git repository (`.git` inside).
	pub repo: bool,
}

/// The path `text` names: `~` and `~/…` expand to `home`, relative paths
/// resolve against `home` (else the current directory), absolute paths stay.
pub fn expand(text: &str, home: Option<&Path>) -> PathBuf {
	let text = text.trim();
	let base = || home.map_or_else(|| PathBuf::from("."), Path::to_path_buf);
	if text.is_empty() || text == "~" {
		return base();
	}
	if let Some(rest) = text.strip_prefix("~/") {
		return base().join(rest);
	}
	let path = Path::new(text);
	if path.is_absolute() {
		path.to_path_buf()
	} else {
		base().join(path)
	}
}

/// `path` for display, with the home directory shortened to `~`.
pub fn tilde(path: &Path, home: Option<&Path>) -> String {
	if let Some(home) = home
		&& let Ok(rest) = path.strip_prefix(home)
	{
		if rest.is_empty() {
			return String::from("~");
		}
		return format!("~/{}", rest.display());
	}
	path.display().to_string()
}

/// Splits typed `text` into the directory part (through the last `/`) and
/// the name prefix after it; `""` and `"~"` list the home directory.
pub fn split(text: &str) -> (String, String) {
	let text = text.trim_start();
	if text.is_empty() || text == "~" {
		return (String::from("~/"), String::new());
	}
	text.rfind('/').map_or_else(
		|| (String::new(), text.to_owned()),
		|at| (text[..=at].to_owned(), text[at + 1..].to_owned()),
	)
}

/// Whether `dir` holds a git repository.
pub fn is_repo(dir: &Path) -> bool {
	dir.join(".git").exists()
}

/// The entries of `dir` whose names start with `prefix` (case-insensitive):
/// directories (and files for [`Kind::File`]), dot-entries only when
/// `prefix` starts with `.`, directories first, then by name; at most
/// [`LIMIT`].
pub fn list(dir: &Path, prefix: &str, kind: Kind) -> Vec<Entry> {
	let Ok(read) = std::fs::read_dir(dir) else {
		return Vec::new();
	};
	let want = prefix.to_lowercase();
	let hidden = prefix.starts_with('.');
	let mut entries: Vec<Entry> = read
		.filter_map(Result::ok)
		.filter_map(|item| {
			let name = item.file_name().to_string_lossy().into_owned();
			if (!hidden && name.starts_with('.')) || !name.to_lowercase().starts_with(&want) {
				return None;
			}
			let path = item.path();
			// `metadata` follows symlinks, so a linked directory lists as one.
			let dir = std::fs::metadata(&path).is_ok_and(|m| m.is_dir());
			if !dir && kind == Kind::Dir {
				return None;
			}
			Some(Entry { repo: dir && is_repo(&path), name, dir })
		})
		.collect();
	entries.sort_by(|a, b| {
		b.dir
			.cmp(&a.dir)
			.then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
	});
	entries.truncate(LIMIT);
	entries
}

/// The completions for typed `text`: [`list`] of the directory it points
/// into, filtered by the name prefix.
pub fn completions(text: &str, kind: Kind, home: Option<&Path>) -> Vec<Entry> {
	let (dir, prefix) = split(text);
	list(&expand(&dir, home), &prefix, kind)
}

/// `text` with its name part replaced by `entry` (directories end in `/`
/// so the next level lists at once).
pub fn complete(text: &str, entry: &Entry) -> String {
	let (dir, _) = split(text);
	format!("{dir}{}{}", entry.name, if entry.dir { "/" } else { "" })
}

/// Called after the user edits or completes a picker's text.
pub type OnChange = Rc<dyn Fn(&mut Tern, &str)>;

/// A remote listing a picker waits for.
struct Pending {
	/// The listing.
	listing: crate::daemon::client::Listing,
	/// The typed name prefix it filters by.
	prefix:  String,
	/// The entries that arrived so far.
	listed:  RefCell<Vec<crate::browse::Entry>>,
}

/// One mounted picker's state.
#[derive(Clone)]
pub struct Picker {
	/// The `<input>`.
	pub input:     NodeId,
	/// The wrapper (`.pp`).
	root:          NodeId,
	/// The completion list.
	list:          NodeId,
	/// The directory line above the inline list.
	here:          NodeId,
	/// The mounted completion list, shared across picker snapshots.
	completion:    Rc<RefCell<Option<Completion<Tern>>>>,
	/// What completes.
	kind:          Kind,
	/// The listed entries.
	entries:       Vec<Entry>,
	/// The highlighted entry.
	sel:           usize,
	/// The user moved the highlight (Enter then completes).
	navigated:     bool,
	/// Where it lists.
	source:        Source,
	/// The remote listing being waited for.
	pending:       Option<Rc<Pending>>,
	/// Hears edits and completions.
	pub on_change: OnChange,
}

/// How to mount a picker.
pub struct Opts<'a> {
	/// Initial text.
	pub value:       &'a str,
	/// Placeholder.
	pub placeholder: &'a str,
	/// What completes.
	pub kind:        Kind,
	/// Keep the list open under the field (dialogs) instead of dropping it
	/// down while focused (preferences).
	pub inline:      bool,
	/// Where it lists (the host the path is on).
	pub source:      Source,
	/// Hears edits and completions.
	pub on_change:   OnChange,
}

/// Mounts a picker into `parent` and lists the initial completions; the
/// host stores the returned [`Picker`] where [`find`] looks.
pub fn mount(app: &mut Tern, parent: NodeId, opts: &Opts<'_>) -> Picker {
	let ui = &mut app.ui;
	let r = ui!(ui, parent =>
		<div class="pp" class:inline={opts.inline} class:float={!opts.inline}>
			<div ref=field class="pp-field">
				<i:folder/>
			</div>
			<div ref=pop class="pp-pop">
				<div ref=here class="pp-here"/>
				<div ref=list class="pp-list"/>
			</div>
		</div>
	);
	let field = TextField::default()
		.value(opts.value)
		.placeholder(opts.placeholder)
		.mount(ui, r.field);
	ui.on(field.input, EventKind::Input, input);
	ui.on(field.input, EventKind::KeyDown, keydown);
	ui!(ui, r.field => <span class="pp-git" title={tr!("git.pathpick.a_git_repository")}><i:branch/>{tr!("git.pathpick.git")}</span>);
	let _ = r.pop;
	let mut picker = Picker {
		input:      field.input,
		root:       r.root,
		list:       r.list,
		here:       r.here,
		completion: Rc::new(RefCell::new(None)),
		kind:       opts.kind,
		entries:    Vec::new(),
		sel:        0,
		navigated:  false,
		source:     opts.source.clone(),
		pending:    None,
		on_change:  Rc::clone(&opts.on_change),
	};
	fill(app, &mut picker);
	picker
}

/// The picker whose `<input>` is `input` (dialog or preferences).
fn find(app: &mut Tern, input: NodeId) -> Option<&mut Picker> {
	let at = app.git.dialog.pickers.iter().position(|p| p.input == input);
	if let Some(at) = at {
		return app.git.dialog.pickers.get_mut(at);
	}
	app.prefs.git.pickers.iter_mut().find(|p| p.input == input)
}

/// What an empty list says: why the folder could not be listed
/// (`missing`), else why nothing matches `prefix`.
fn empty_note(kind: Kind, prefix: &str, missing: Option<String>) -> String {
	if let Some(missing) = missing {
		missing
	} else if prefix.is_empty() {
		tr!("git.pathpick.empty_folder").into_owned()
	} else if kind == Kind::File {
		tr!("git.pathpick.prefix_is_a_new_file", prefix = stencil_i18n::Arg::display(&prefix))
	} else {
		tr!(
			"git.pathpick.nothing_named_prefix_here_yet",
			prefix = stencil_i18n::Arg::display(&prefix)
		)
	}
}

/// Re-lists `picker`'s completions from its text: at once on this
/// machine, as they arrive from a remote host ([`poll`]).
fn fill(app: &mut Tern, picker: &mut Picker) {
	let text = app.ui.input_value(picker.input).to_owned();
	picker.sel = 0;
	picker.navigated = false;
	let (dir, prefix) = split(&text);
	if let Source::Remote(client) = &picker.source {
		let dir_path = expand(&dir, Some(Path::new("~")));
		let depth = Depth::Children { hidden: prefix.starts_with('.') };
		let listing = client.list_dir(&dir_path.to_string_lossy(), depth, picker.kind == Kind::Dir);
		picker.entries = Vec::new();
		picker.pending =
			Some(Rc::new(Pending { listing, prefix: prefix.clone(), listed: RefCell::default() }));
		app.ui.toggle_class(picker.root, "repo", false);
		app.ui
			.set_text(picker.here, &dir_path.display().to_string());
		render(app, picker, &prefix, || tr!("git.pathpick.listing").into_owned());
		return;
	}
	let home = Some(crate::session::home_dir());
	picker.entries = completions(&text, picker.kind, home.as_deref());
	picker.pending = None;
	let dir_path = expand(&dir, home.as_deref());
	let target = expand(&text, home.as_deref());
	app.ui
		.toggle_class(picker.root, "repo", target.is_dir() && is_repo(&target));
	app.ui
		.set_text(picker.here, &tilde(&dir_path, home.as_deref()));
	let missing = (!dir_path.is_dir())
		.then(|| tr!("git.pathpick.value_does_not_exist", value = tilde(&dir_path, home.as_deref())));
	render(app, picker, &prefix, || empty_note(picker.kind, &prefix, missing));
}

/// Shows remote listings that finished in the pickers waiting for them.
pub fn poll(app: &mut Tern) {
	let waiting: Vec<NodeId> = app
		.git
		.dialog
		.pickers
		.iter()
		.chain(&app.prefs.git.pickers)
		.filter(|p| p.pending.is_some())
		.map(|p| p.input)
		.collect();
	for input in waiting {
		let Some(mut picker) = find(app, input).cloned() else {
			continue;
		};
		let Some(pending) = picker.pending.take() else {
			continue;
		};
		let (more, done) = pending.listing.drain();
		pending.listed.borrow_mut().extend(more);
		if !done {
			continue;
		}
		let want = pending.prefix.to_lowercase();
		let mut entries: Vec<Entry> = pending
			.listed
			.take()
			.into_iter()
			.filter(|e| e.name().to_lowercase().starts_with(&want))
			.filter(|e| e.dir || picker.kind == Kind::File)
			.map(|e| Entry { name: e.name().to_owned(), dir: e.dir, repo: false })
			.collect();
		entries.sort_by(|a, b| {
			b.dir
				.cmp(&a.dir)
				.then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
		});
		entries.truncate(LIMIT);
		picker.entries = entries;
		if let Some(root) = pending.listing.root() {
			app.ui.set_text(picker.here, &root);
		}
		let note = || empty_note(picker.kind, &pending.prefix, pending.listing.error());
		render(app, &picker, &pending.prefix, note);
		if let Some(slot) = find(app, input) {
			*slot = picker;
		}
	}
}

/// Lists `picker`'s entries (the typed `prefix` in bold), or `note` when
/// there are none.
fn render(app: &mut Tern, picker: &Picker, prefix: &str, note: impl FnOnce() -> String) {
	let ui = &mut app.ui;
	ui.toggle_class(picker.root, "has", !picker.entries.is_empty());
	let old = picker.completion.borrow_mut().take();
	if let Some(old) = old {
		old.remove(ui);
	}
	ui.clear_children(picker.list);
	let list = picker.list;
	if picker.entries.is_empty() {
		Empty::default()
			.body(note())
			.size(EmptySize::Inline)
			.skin(stencil_kit::EmptySkin { root: "pp-empty", ..Default::default() })
			.mount(ui, list);
		return;
	}
	let cut = prefix.chars().count();
	let rows: Vec<_> = picker
		.entries
		.iter()
		.map(|entry| ListboxRow {
			label: entry.name.clone(),
			marks: Some((0..cut).collect()),
			detail: if entry.repo {
				tr!("git.pathpick.repository").into_owned()
			} else {
				String::new()
			},
			..Default::default()
		})
		.collect();
	let input = picker.input;
	let mut completion = Completion::mount_in(
		ui,
		list,
		"pp-completion",
		&tr!("git.pathpick.paths"),
		&rows,
		LIMIT,
		move |app: &mut Tern, i| apply(app, input, i),
		|_: &mut Tern, _| {},
		CompletionPointer::KeepFocus,
	);
	completion.attach_anchor(ui, input);
	for (i, entry) in picker.entries.iter().enumerate() {
		let icon = if entry.repo {
			Icon::Branch
		} else if entry.dir {
			Icon::Folder
		} else {
			Icon::File
		};
		if let Some(row) = completion.row(i).map(|parts| parts.root) {
			ui.add_class(row, "pp-item");
			ui.toggle_class(row, "dir", entry.dir);
			ui.toggle_class(row, "repo", entry.repo);
		}
		if let Some(lead) = completion.lead_slot(ui, i) {
			ui!(ui, lead => <span>{icon}</span>);
		}
		if entry.dir
			&& let Some(row) = completion.row(i).map(|parts| parts.root)
		{
			ui!(ui, row => <i:chev-r/>);
		}
	}
	*picker.completion.borrow_mut() = Some(completion);
}

/// Re-lists the completions of the picker at `input` (after the host set
/// its text).
pub fn refresh(app: &mut Tern, input: NodeId) {
	let _span = tracing::trace_span!("git_path_complete").entered();
	let Some(mut picker) = find(app, input).cloned() else {
		return;
	};
	fill(app, &mut picker);
	if let Some(slot) = find(app, input) {
		*slot = picker;
	}
}

/// The field changed: re-list and tell the host.
fn input(app: &mut Tern, ev: &mut Event) {
	let node = ev.current;
	refresh(app, node);
	let Some(on_change) = find(app, node).map(|p| Rc::clone(&p.on_change)) else {
		return;
	};
	let text = app.ui.input_value(node).to_owned();
	on_change(app, &text);
}

/// Replaces the name part with entry `i` and re-lists.
fn apply(app: &mut Tern, input: NodeId, i: usize) {
	let Some(entry) = find(app, input).and_then(|p| p.entries.get(i).cloned()) else {
		return;
	};
	let text = complete(app.ui.input_value(input), &entry);
	app.ui.set_input_value(input, &text);
	app.ui.focus(input);
	refresh(app, input);
	if let Some(on_change) = find(app, input).map(|p| Rc::clone(&p.on_change)) {
		on_change(app, &text);
	}
}

/// Moves the highlight down (`forward`) or up, wrapping.
fn step(app: &mut Tern, input: NodeId, forward: bool) {
	let Some(picker) = find(app, input) else {
		return;
	};
	let n = picker.entries.len();
	if n == 0 {
		return;
	}
	let sel = picker
		.completion
		.borrow()
		.as_ref()
		.map_or(picker.sel, |completion| completion.step_to(if forward { 1 } else { -1 }));
	picker.sel = sel;
	picker.navigated = true;
	let completion = Rc::clone(&picker.completion);
	if let Some(completion) = completion.borrow_mut().as_mut() {
		completion.select(&mut app.ui, sel, ListboxReveal::Nearest);
	}
}

/// ↑/↓ highlight, Tab completes a partial name or the moved highlight (else
/// moves focus on), Enter completes after navigating.
fn keydown(app: &mut Tern, ev: &mut Event) {
	let input = ev.current;
	let Some((n, sel, navigated)) = find(app, input).map(|p| (p.entries.len(), p.sel, p.navigated))
	else {
		return;
	};
	let m = ev.mods;
	let plain = !m.primary && !m.secondary && !m.alt;
	// Tab completes a partly typed name (or the highlight the user moved
	// to); with nothing to complete it moves focus on, as everywhere.
	let completes = navigated || {
		let value = app.ui.input_value(input).to_owned();
		let entry = find(app, input).and_then(|p| p.entries.get(sel).cloned());
		!split(&value).1.is_empty() && entry.is_some_and(|e| complete(&value, &e) != value)
	};
	let handled = match ev.key {
		Some(Key::Down) if n > 0 => {
			step(app, input, true);
			true
		},
		Some(Key::Up) if n > 0 => {
			step(app, input, false);
			true
		},
		Some(Key::Tab) if plain && !m.shift && n > 0 && completes => {
			apply(app, input, sel);
			true
		},
		Some(Key::Enter) if plain && navigated && n > 0 => {
			apply(app, input, sel);
			true
		},
		_ => false,
	};
	if handled {
		ev.prevent();
		ev.stop();
	}
}

#[cfg(test)]
mod tests {
	use std::path::{Path, PathBuf};

	use super::{Entry, Kind, complete, completions, expand, list, split, tilde};

	/// A directory tree under the temp dir, removed on drop.
	struct Tree(PathBuf);

	impl Tree {
		/// Creates `dirs` (with `repos` holding a `.git`) and `files`.
		fn new(tag: &str, dirs: &[&str], repos: &[&str], files: &[&str]) -> Self {
			let root = std::env::temp_dir().join(format!("git-pathpick-{tag}-{}", std::process::id()));
			let _ = std::fs::remove_dir_all(&root);
			for dir in dirs.iter().chain(repos) {
				std::fs::create_dir_all(root.join(dir)).unwrap();
			}
			for repo in repos {
				std::fs::create_dir_all(root.join(repo).join(".git")).unwrap();
			}
			for file in files {
				std::fs::write(root.join(file), b"x").unwrap();
			}
			Self(root)
		}
	}

	impl Drop for Tree {
		fn drop(&mut self) {
			let _ = std::fs::remove_dir_all(&self.0);
		}
	}

	/// The names of `entries`.
	fn names(entries: &[Entry]) -> Vec<&str> {
		entries.iter().map(|e| e.name.as_str()).collect()
	}

	#[test]
	fn split_keeps_the_typed_directory_part() {
		assert_eq!(split(""), (String::from("~/"), String::new()));
		assert_eq!(split("~"), (String::from("~/"), String::new()));
		assert_eq!(split("~/wo"), (String::from("~/"), String::from("wo")));
		assert_eq!(split("/usr/lo"), (String::from("/usr/"), String::from("lo")));
		assert_eq!(split("/usr/"), (String::from("/usr/"), String::new()));
		assert_eq!(split("proj"), (String::new(), String::from("proj")));
	}

	#[test]
	fn expand_resolves_tilde_and_relative_paths_against_home() {
		let home = Path::new("/home/ada");
		assert_eq!(expand("~", Some(home)), home);
		assert_eq!(expand("", Some(home)), home);
		assert_eq!(expand("~/src/x", Some(home)), home.join("src/x"));
		assert_eq!(expand("src", Some(home)), home.join("src"));
		assert_eq!(expand("/tmp/a", Some(home)), Path::new("/tmp/a"));
		assert_eq!(tilde(&home.join("src"), Some(home)), "~/src");
		assert_eq!(tilde(home, Some(home)), "~");
		assert_eq!(tilde(Path::new("/tmp"), Some(home)), "/tmp");
	}

	#[test]
	fn lists_matching_directories_first_and_marks_repositories() {
		let tree = Tree::new("list", &["alpha", "Apps", "beta", ".hidden"], &["api"], &[
			"archive.txt",
			"b.txt",
		]);
		let dirs = list(&tree.0, "a", Kind::Dir);
		assert_eq!(
			names(&dirs),
			["alpha", "api", "Apps"],
			"case-insensitive, files excluded, sorted"
		);
		assert!(
			dirs
				.iter()
				.find(|e| e.name == "api")
				.is_some_and(|e| e.repo)
		);
		assert!(dirs.iter().all(|e| e.name == "api" || !e.repo));
		let files = list(&tree.0, "a", Kind::File);
		assert_eq!(
			names(&files),
			["alpha", "api", "Apps", "archive.txt"],
			"directories before files"
		);
		assert!(
			names(&list(&tree.0, "", Kind::Dir))
				.iter()
				.all(|n| !n.starts_with('.')),
			"dot entries hidden"
		);
		assert_eq!(names(&list(&tree.0, ".h", Kind::Dir)), [".hidden"], "shown when asked for");
		assert!(list(&tree.0.join("missing"), "", Kind::Dir).is_empty());
	}

	#[test]
	fn completion_descends_through_typed_paths() {
		let tree = Tree::new(
			"complete",
			&["work/stencil/crates", "work/scratch", "music"],
			&["work/tools"],
			&[],
		);
		let root = tree.0.display().to_string();
		let typed = format!("{root}/wo");
		let found = completions(&typed, Kind::Dir, None);
		assert_eq!(names(&found), ["work"]);
		let next = complete(&typed, &found[0]);
		assert_eq!(next, format!("{root}/work/"));
		let found = completions(&next, Kind::Dir, None);
		assert_eq!(names(&found), ["scratch", "stencil", "tools"]);
		assert!(found[2].repo);
		let home = tree.0.clone();
		let found = completions("~/mu", Kind::Dir, Some(&home));
		assert_eq!(complete("~/mu", &found[0]), "~/music/", "keeps the tilde form");
		let file = Entry { name: String::from("a.patch"), dir: false, repo: false };
		assert_eq!(complete("~/x/a.p", &file), "~/x/a.patch", "files get no slash");
	}
}
