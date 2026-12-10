//! The folder's rows: 56px, the name over one fact, a status letter
//! chip, a chevron on folders (files-browse-03).
//!
//! ```text
//! div.fb-row[role=listitem]   (.m/.a/.c/.u: the status tone; .ig ignored;
//!                              .on: the file open in the tab; .pk picked)
//!   div.fb-slide              what a swipe moves (gesture.rs)
//!     span.fb-ck              the select check (selecting)
//!     span.fb-ic              the entry's icon
//!     span.fb-tx
//!       span.fb-n             the name (its extension dimmer)
//!       span.fb-sb            the fact: `+18 −6`, `5 changed · 76 items`, `ignored`
//!     span.fb-tr              the letter chip (M A D ? !), a folder's ●N, the chevron
//! ```
//!
//! The folder's rows are a virtual list over [`Entry`]s rebuilt when the
//! tree, the repository's status, the view settings or the page's marks
//! change; mounted rows refill in place.

use std::{
	collections::HashMap,
	hash::{Hash, Hasher},
};

use stencil_files::{
	kind::FileKind,
	listing::Flags,
	model::{Load, NodeIx},
	proto::listing_error_message,
	status::Status,
};
use stencil_git::{model::Change, repos::Place};
use stencil_icons::{Entry as IconEntry, Icon as FileIcon};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, NodeId, Tag, Ui, ui};

use super::{Over, Scope, Sort, gesture::Target};
use crate::{filetree, view::Tern};

/// One entry of the folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
	/// Its node in the root's tree.
	pub node:    NodeIx,
	/// Its name.
	pub name:    String,
	/// Its path relative to the root.
	pub rel:     Vec<u8>,
	/// A folder.
	pub dir:     bool,
	/// Ignored by git (dimmed).
	pub ignored: bool,
	/// Executable.
	pub exec:    bool,
	/// Its status (a folder's: the strongest under it).
	pub status:  Status,
	/// The letter chip: the letter and its tone.
	pub chip:    Option<(&'static str, &'static str)>,
	/// The line under the name.
	pub fact:    Fact,
	/// The file open in the tab, or the one the page opened onto.
	pub on:      bool,
}

/// What a row's fact line says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fact {
	/// Nothing known.
	None,
	/// A folder: its changed files and its entries, once listed.
	Folder {
		/// Changed files under it.
		changed: usize,
		/// Entries in it, once listed.
		items:   Option<usize>,
	},
	/// A changed file's lines.
	Lines(u32, u32),
	/// A new, untracked file.
	New,
	/// Ignored by git.
	Ignored,
	/// What it is (`source`, `markdown`…).
	Kind(&'static str),
	/// Why it can't be listed.
	Error(String),
}

/// What git says about a root-relative path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct GitFact {
	/// Added and removed lines, both sides.
	pub lines: Option<(u32, u32)>,
	/// The chip.
	pub chip:  Option<(&'static str, &'static str)>,
	/// Untracked.
	pub new:   bool,
}

/// The repository's working tree by root-relative path, and every changed
/// path (for folder counts).
#[derive(Default)]
pub(super) struct Git {
	/// Each changed file's facts.
	pub files: HashMap<String, GitFact>,
}

impl Git {
	/// Reads `repo`'s working tree, paths made relative to the files root.
	pub fn read(app: &Tern, repo: Option<&Place>) -> Self {
		let Some((repo, prefix)) =
			repo.and_then(|r| Some((app.session.repos.get(r)?, super::repo_prefix(app, r)?)))
		else {
			return Self::default();
		};
		let mut files = HashMap::new();
		for f in &repo.snap.working.files {
			let Some(rel) = f.path.strip_prefix(prefix.as_str()) else {
				continue;
			};
			let mut lines = None::<(u32, u32)>;
			for (a, d) in [f.unstaged_stat, f.staged_stat].into_iter().flatten() {
				let (aa, dd) = lines.unwrap_or_default();
				lines = Some((aa + a, dd + d));
			}
			let new = f.unstaged == Some(Change::Untracked);
			files.insert(rel.to_owned(), GitFact { lines, chip: chip_of(f), new });
		}
		Self { files }
	}

	/// Changed files under folder `rel` (root-relative, `/`-joined).
	pub fn under(&self, rel: &str) -> usize {
		if rel.is_empty() {
			return self.files.len();
		}
		self
			.files
			.keys()
			.filter(|p| p.len() > rel.len() && p.starts_with(rel) && p.as_bytes()[rel.len()] == b'/')
			.count()
	}
}

/// A working file's letter chip.
pub(super) fn chip_of(f: &stencil_git::model::WorkingFile) -> Option<(&'static str, &'static str)> {
	if f.conflict.is_some()
		|| f.unstaged == Some(Change::Conflicted)
		|| f.staged == Some(Change::Conflicted)
	{
		return Some(("!", "c"));
	}
	Some(match f.unstaged.or(f.staged)? {
		Change::Untracked => ("?", "u"),
		Change::Added | Change::Copied => ("A", "a"),
		Change::Deleted => ("D", "d"),
		Change::Renamed => ("R", "m"),
		Change::TypeChanged => ("T", "m"),
		Change::Modified => ("M", "m"),
		Change::Conflicted => ("!", "c"),
	})
}

/// The chip a status alone gives (no repository read yet).
const fn status_chip(status: Status) -> Option<(&'static str, &'static str)> {
	match status {
		Status::Clean => None,
		Status::Untracked => Some(("?", "u")),
		Status::Staged => Some(("A", "a")),
		Status::Modified => Some(("M", "m")),
		Status::Conflicted => Some(("!", "c")),
	}
}

/// A clean file's kind word.
const fn kind_word(kind: FileKind) -> &'static str {
	match kind {
		FileKind::Folder => "folder",
		FileKind::Code => "source",
		FileKind::Markdown => "markdown",
		FileKind::Data => "config",
		FileKind::Lock => "lock file",
		FileKind::Image => "image",
		FileKind::Model => "3D model",
		FileKind::Archive => "archive",
		FileKind::Script => "script",
		FileKind::Docker => "docker",
		FileKind::Build => "build file",
		FileKind::Node => "package",
		FileKind::Git => "git config",
		FileKind::Text => "text",
		FileKind::Font => "font",
		FileKind::Other => "file",
	}
}

/// `dir` joined with `name`.
pub(super) fn join(dir: &[u8], name: &[u8]) -> Vec<u8> {
	let mut rel = Vec::with_capacity(dir.len() + 1 + name.len());
	rel.extend_from_slice(dir);
	if !dir.is_empty() {
		rel.push(b'/');
	}
	rel.extend_from_slice(name);
	rel
}

/// The folder's entries: shown ones in the page's order, with their git
/// facts.
fn build(app: &Tern, git: &Git) -> Vec<Entry> {
	let p = &app.tree.phone;
	let Some(root) = app.session.files.root() else {
		return Vec::new();
	};
	let tree = &root.tree;
	let node = if p.dir.is_empty() {
		tree.root()
	} else {
		match tree.resolve(&p.dir) {
			Some(n) => n,
			None => return Vec::new(),
		}
	};
	if !tree.is_live(node) || !tree.kind(node).is_dir() || tree.load(node) != Load::Loaded {
		return Vec::new();
	}
	let view = filetree::view_of(&app.session.settings.file_tree);
	let active = app
		.session
		.active_file()
		.and_then(|f| filetree::under_root(root, f.host, &f.path));
	let mut out = Vec::with_capacity(tree.kids(node).len());
	for &kid in tree.kids(node) {
		if !view.shows(tree, kid) {
			continue;
		}
		let raw = tree.name(kid);
		let rel = join(&p.dir, raw);
		let dir = tree.kind(kid).is_dir();
		let flags = tree.flags(kid);
		let ignored = flags.has(Flags::IGNORED);
		let exec = flags.has(Flags::EXEC);
		let rel_s = String::from_utf8_lossy(&rel).into_owned();
		let status = if dir {
			tree.aggregate(kid)
		} else {
			tree.status(kid)
		};
		let gf = git.files.get(&rel_s).copied();
		let fact = if let Some(err) = tree.error(kid) {
			Fact::Error(listing_error_message(err).into_owned())
		} else if ignored {
			Fact::Ignored
		} else if dir {
			let items = (tree.load(kid) == Load::Loaded).then(|| {
				tree
					.kids(kid)
					.iter()
					.filter(|&&k| view.shows(tree, k))
					.count()
			});
			Fact::Folder { changed: git.under(&rel_s), items }
		} else {
			match gf {
				Some(g) if g.new => Fact::New,
				Some(GitFact { lines: Some((a, d)), .. }) => Fact::Lines(a, d),
				_ => Fact::Kind(kind_word(FileKind::of(raw, false, exec))),
			}
		};
		let chip = if dir {
			None
		} else {
			gf.and_then(|g| g.chip).or_else(|| status_chip(status))
		};
		let on =
			active.as_deref() == Some(rel.as_slice()) || p.mark.as_deref() == Some(rel.as_slice());
		out.push(Entry {
			node: kid,
			name: String::from_utf8_lossy(raw).into_owned(),
			rel,
			dir,
			ignored,
			exec,
			status,
			chip,
			fact,
			on,
		});
	}
	match p.sort {
		Sort::Name => {},
		Sort::Kind => out.sort_by(|a, b| {
			b.dir
				.cmp(&a.dir)
				.then_with(|| ext(&a.name).cmp(ext(&b.name)))
				.then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
		}),
		Sort::Changes => out.sort_by_key(|e| e.status == Status::Clean),
	}
	out
}

/// A name's extension (empty without one).
fn ext(name: &str) -> &str {
	match name.rfind('.') {
		Some(0) | None => "",
		Some(i) => &name[i + 1..],
	}
}

/// What the rows show, as a comparable key.
fn key(app: &Tern, repo: Option<&Place>) -> u64 {
	let mut h = stencil_hash::hasher();
	let p = &app.tree.phone;
	p.dir.hash(&mut h);
	(p.sort as u8).hash(&mut h);
	p.mark.hash(&mut h);
	p.picked.hash(&mut h);
	p.rename.as_ref().map(|r| &r.rel).hash(&mut h);
	if let Some(root) = app.session.files.root() {
		root.key.hash(&mut h);
		root.tree.generation().hash(&mut h);
	}
	let s = &app.session.settings.file_tree;
	(s.hidden, s.ignored).hash(&mut h);
	app.session.active_file().hash(&mut h);
	if let Some(repo) = repo.and_then(|r| app.session.repos.get(r)) {
		for f in &repo.snap.working.files {
			f.path.hash(&mut h);
			f.staged.hash(&mut h);
			f.unstaged.hash(&mut h);
			f.staged_stat.hash(&mut h);
			f.unstaged_stat.hash(&mut h);
		}
	}
	h.finish()
}

/// Rebuilds the folder's entries when anything they show changed and
/// refills the mounted rows; the folder's rows show in the All scope.
pub(super) fn sync(app: &mut Tern, repo: Option<&Place>) {
	let p = &app.tree.phone;
	let folder = p.over == Over::Folder && p.scope == Scope::All && p.search.is_none();
	let (items, list) = (p.dom.items, p.dom.list);
	app.ui.set_attr(items, "hidden", !folder);
	app.ui.set_attr(list, "hidden", folder);
	let k = key(app, repo);
	if app.tree.phone.built == Some(k) {
		return;
	}
	app.tree.phone.built = Some(k);
	let git = Git::read(app, repo);
	let list = build(app, &git);
	let len = list.len();
	app.tree.phone.list = list;
	app.ui.set_uniform_items_css(items, len, super::ROW);
	refill(app);
	super::prefetch(app);
	if let Some(flash) = app.tree.phone.flash.take() {
		flash_row(app, &flash);
	}
	// A file just created opens once it lists (its row flashed first).
	let fresh = app.tree.phone.fresh.clone();
	if let Some(rel) = fresh
		&& app.tree.phone.list.iter().any(|e| e.rel == rel && !e.dir)
	{
		app.tree.phone.fresh = None;
		app.ui.after(400.0, move |app: &mut Tern| {
			if super::is_open(app) {
				super::acts::open_file(app, &rel);
			}
		});
	}
}

/// Refills every mounted folder row.
pub(super) fn refill(app: &mut Tern) {
	let slots: Vec<(NodeId, usize)> = app.tree.phone.slots.iter().map(|(&n, &i)| (n, i)).collect();
	for (node, i) in slots {
		fill(app, node, i);
	}
}

/// Mounts folder row `i` (the virtual list's builder).
pub(super) fn mount(app: &mut Tern, i: usize) -> NodeId {
	let node = app.ui.create(Tag::Div);
	app.ui.add_class(node, "fb-row");
	app.tree.phone.slots.insert(node, i);
	fill(app, node, i);
	super::gesture::bind(app, node);
	node
}

/// Releases a folder row.
pub(super) fn unmount(app: &mut Tern, node: NodeId) {
	let p = &mut app.tree.phone;
	p.slots.remove(&node);
	p.targets.remove(&node);
	if p.rename.as_ref().is_some_and(|r| r.row == node) {
		p.rename = None;
	}
	app.ui.remove(node);
}

/// Fills row `node` with entry `i`.
fn fill(app: &mut Tern, node: NodeId, i: usize) {
	let Some(e) = app.tree.phone.list.get(i).cloned() else {
		app.ui.clear_children(node);
		return;
	};
	let picked = app.tree.phone.picked.as_ref().map(|p| p.contains(&e.rel));
	let renaming = app
		.tree
		.phone
		.rename
		.as_ref()
		.is_some_and(|r| r.rel == e.rel);
	app.tree
		.phone
		.targets
		.insert(node, Target::Entry { rel: e.rel.clone(), dir: e.dir });
	let ui = &mut app.ui;
	paint(ui, node, &e, picked);
	if renaming {
		ui.add_class(node, "renaming");
	} else {
		ui.remove_class(node, "renaming");
	}
	if renaming {
		super::acts::mount_rename(app, node);
	}
}

/// Paints `e` into row `node` (cleared): `picked` is its check while
/// selecting.
pub(super) fn paint(ui: &mut Ui<Tern>, node: NodeId, e: &Entry, picked: Option<bool>) {
	ui.clear_children(node);
	for (class, on) in [
		("m", e.chip.is_some_and(|c| c.1 == "m")),
		("a", e.chip.is_some_and(|c| c.1 == "a")),
		("c", e.chip.is_some_and(|c| c.1 == "c" || c.1 == "d")),
		("u", e.chip.is_some_and(|c| c.1 == "u")),
		("ig", e.ignored),
		("on", e.on),
		("dir", e.dir),
		("sel", picked.is_some()),
		("pk", picked == Some(true)),
	] {
		ui.toggle_class(node, class, on);
	}
	ui.add_class(node, "tp-press");
	ui.set_attr(node, "role", "listitem");
	ui.set_attr(node, "tabindex", "0");
	let slide = ui!(ui, node => <div class="fb-slide"/>).root;
	if let Some(on) = picked {
		let ck = ui!(ui, slide => <span class="fb-ck" aria-hidden="true"/>).root;
		if on {
			Component::<Tern>::mount(Icon::Check, ui, ck);
		}
	}
	let ic = ui!(ui, slide => <span class="fb-ic" aria-hidden="true"/>).root;
	let icon = FileIcon::for_entry(
		&e.name,
		if e.dir {
			IconEntry::Folder { open: false }
		} else {
			IconEntry::File { exec: e.exec }
		},
	);
	Component::<Tern>::mount(icon, ui, ic);
	let tx = ui!(ui, slide => <span class="fb-tx"/>).root;
	name(ui, tx, &e.name, e.dir);
	let sb = ui!(ui, tx => <span class="fb-sb"/>).root;
	fact(ui, sb, &e.fact);
	let tr = ui!(ui, slide => <span class="fb-tr"/>).root;
	if let Some((letter, tone)) = e.chip {
		let st = ui!(ui, tr => <span class="fb-st">{letter}</span>).root;
		ui.add_class(st, tone);
	}
	if let Fact::Folder { changed, .. } = e.fact
		&& changed > 0
	{
		ui!(ui, tr => <span class="fb-roll">{format!("●{changed}")}</span>);
	}
	if e.dir {
		ui!(ui, tr => <span class="fb-chev" aria-hidden="true"><i:chev-r/></span>);
	}
	let mut label = e.name.clone();
	if e.dir {
		label.push_str(", folder");
	}
	if e.status != Status::Clean {
		label.push_str(", ");
		label.push_str(&e.status.localized_word());
	}
	if e.on {
		label.push_str(", open");
	}
	ui.set_attr(node, "aria-label", label);
	ui.set_attr(node, "data-name", e.name.clone());
}

/// The name, its extension dimmer (`.ext`).
pub(super) fn name(ui: &mut Ui<Tern>, parent: NodeId, name: &str, dir: bool) -> NodeId {
	let n = ui!(ui, parent => <span class="fb-n"/>).root;
	match (dir, name.rfind('.')) {
		(false, Some(i)) if i > 0 => {
			ui.append_text(n, &name[..i]);
			ui!(ui, n => <span class="ext">{name[i..].to_owned()}</span>);
		},
		_ => {
			ui.append_text(n, name);
		},
	}
	n
}

/// The fact line.
pub(super) fn fact(ui: &mut Ui<Tern>, sb: NodeId, fact: &Fact) {
	match fact {
		Fact::None => {},
		Fact::Folder { changed, items } => {
			if *changed > 0 {
				ui!(ui, sb => <span class="w">{stencil_i18n::tr!("files_carly.files_phone_rows.changed_changed", changed = stencil_i18n::Arg::display(&changed))}</span>);
			}
			if let Some(n) = items {
				if *changed > 0 {
					ui.append_text(sb, " · ");
				}
				ui.append_text(sb, &count(*n, "item", "items"));
			}
		},
		Fact::Lines(a, d) => lines(ui, sb, *a, *d),
		Fact::New => {
			ui.append_text(sb, &stencil_i18n::tr!("files_carly.files_phone_rows.new_untracked"));
		},
		Fact::Ignored => {
			ui.append_text(sb, &stencil_i18n::tr!("files_carly.files_phone_rows.ignored"));
		},
		Fact::Kind(word) => {
			ui.append_text(sb, word);
		},
		Fact::Error(e) => {
			ui!(ui, sb => <span class="d">{e.clone()}</span>);
		},
	}
}

/// `+a −d` in their tones.
pub(super) fn lines(ui: &mut Ui<Tern>, sb: NodeId, a: u32, d: u32) {
	ui!(ui, sb => <span class="a">{format!("+{a}")}</span>);
	ui.append_text(sb, " ");
	ui!(ui, sb => <span class="d">{format!("−{d}")}</span>);
}

/// `1 item`, `3 items`.
pub(super) fn count(n: usize, one: &str, many: &str) -> String {
	if n == 1 {
		format!("1 {one}")
	} else {
		format!("{n} {many}")
	}
}

/// Flashes the row of `rel` (accent 12% → 0 over .6s), the one a pop came
/// back from.
fn flash_row(app: &mut Tern, rel: &[u8]) {
	let Some(i) = app.tree.phone.list.iter().position(|e| e.rel == rel) else {
		return;
	};
	let items = app.tree.phone.dom.items;
	app.ui
		.reveal_item(items, i, stencil_ui::ScrollBlock::Nearest);
	stencil_ui::settle_items(app);
	if let Some(node) = app.ui.item_element(items, i) {
		let ui = &mut app.ui;
		ui.remove_class(node, "fb-flash");
		ui.flush();
		ui.add_class(node, "fb-flash");
		app.ui.after(700.0, move |app: &mut Tern| {
			app.ui.remove_class(node, "fb-flash");
		});
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_folder_counts_the_changes_under_it_alone() {
		let mut git = Git::default();
		for p in ["src/a.rs", "src/view/b.rs", "srcs/c.rs", "d.rs"] {
			git.files.insert(p.to_owned(), GitFact::default());
		}
		assert_eq!(git.under("src"), 2);
		assert_eq!(git.under("src/view"), 1);
		assert_eq!(git.under(""), 4);
		assert_eq!(git.under("lib"), 0);
	}

	#[test]
	fn names_join_under_their_folder() {
		assert_eq!(join(b"", b"a.rs"), b"a.rs");
		assert_eq!(join(b"src", b"a.rs"), b"src/a.rs");
		assert_eq!(ext(".env"), "");
		assert_eq!(ext("a.tar.gz"), "gz");
	}
}
