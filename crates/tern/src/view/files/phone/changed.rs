//! The Changed scope (files-browse-04 A): the folder's changed files,
//! grouped Conflicted · Unstaged · Staged, from the repository's working
//! tree (git-changes' data and operations; Files only presents them).
//!
//! Each section's title carries its count and Stage All / Unstage All. Rows
//! are the folder's row anatomy with the file's folder (below the shown one)
//! and `+13 −4` on the fact line. Swipe right stages (Unstage on the Staged
//! side); swipe left shows Discard (asks, files-browse-13) and More (the
//! long-press menu: Stage, Discard…, Show Diff, Open, Copy Path). A tap
//! opens the file's diff in a git block (the git slices' page). While
//! anything is staged the thumb zone's white pill is Commit N files…, which
//! goes to the git block's commit page.

use std::rc::Rc;

use stencil_git::{
	model::{Change, DiffRequest, Scope, WorkingFile},
	ops::Op,
	repo::OpenMode,
	repos::Place,
};
use stencil_tern_icons::Icon;
use stencil_ui::{NodeId, ui};

use super::{
	gesture::{self, Target},
	rows::{self, Entry, Fact},
};
use crate::view::{
	Tern,
	git::{self, Origin},
	phone_sheet::{self, Detent, Dismiss, Spec},
	touch::{self, Haptic},
};

/// The repository-relative prefix of the shown folder (`crates/tern/`;
/// empty at the repository's root), `None` outside it.
fn here(app: &Tern, repo: &Place) -> Option<String> {
	let mut prefix = super::repo_prefix(app, repo)?;
	let dir = String::from_utf8_lossy(&app.tree.phone.dir);
	if !dir.is_empty() {
		prefix.push_str(&dir);
		prefix.push('/');
	}
	Some(prefix)
}

/// The changed files under the shown folder.
fn under<'a>(files: &'a [WorkingFile], prefix: &'a str) -> impl Iterator<Item = &'a WorkingFile> {
	files.iter().filter(move |f| f.path.starts_with(prefix))
}

/// Whether `f` is unmerged.
fn conflicted(f: &WorkingFile) -> bool {
	f.conflict.is_some()
		|| f.unstaged == Some(Change::Conflicted)
		|| f.staged == Some(Change::Conflicted)
}

/// The shown folder's changed files, and everything staged in the
/// repository (what a commit takes).
pub fn counts(app: &Tern, place: &Place) -> (usize, usize) {
	let Some(repo) = app.session.repos.get(place) else {
		return (0, 0);
	};
	let files = &repo.snap.working.files;
	let staged = files
		.iter()
		.filter(|f| f.staged.is_some() && !conflicted(f))
		.count();
	let Some(prefix) = here(app, place) else {
		return (0, staged);
	};
	(under(files, &prefix).count(), staged)
}

/// The sections of the shown folder: (title, staged side, files).
fn sections(
	files: &[WorkingFile],
	prefix: &str,
) -> [(std::borrow::Cow<'static, str>, bool, Vec<WorkingFile>); 3] {
	let mut c = Vec::new();
	let mut u = Vec::new();
	let mut s = Vec::new();
	for f in under(files, prefix) {
		if conflicted(f) {
			c.push(f.clone());
			continue;
		}
		if f.unstaged.is_some() {
			u.push(f.clone());
		}
		if f.staged.is_some() {
			s.push(f.clone());
		}
	}
	[
		(stencil_i18n::tr!("files_carly.files_phone_changed.conflicted"), false, c),
		(stencil_i18n::tr!("files_carly.files_phone_changed.unstaged"), false, u),
		(stencil_i18n::tr!("files_carly.files_phone_changed.staged"), true, s),
	]
}

/// Rebuilds the scope's list when the working tree or the folder changed.
pub fn sync(app: &mut Tern, repo: Option<&Place>) {
	use std::hash::{Hash, Hasher};
	let Some(place) = repo.cloned() else {
		empty(app, &stencil_i18n::tr!("files_carly.files_phone_changed.not_a_git_checkout"));
		return;
	};
	let Some(prefix) = here(app, &place) else {
		empty(app, &stencil_i18n::tr!("files_carly.files_phone_changed.not_a_git_checkout"));
		return;
	};
	let mut h = stencil_hash::hasher();
	2u8.hash(&mut h);
	prefix.hash(&mut h);
	let Some(snap) = app
		.session
		.repos
		.get(&place)
		.map(|r| r.snap.working.files.clone())
	else {
		empty(app, &stencil_i18n::tr!("files_carly.files_phone_changed.reading_the_repository"));
		return;
	};
	for f in &snap {
		(&f.path, f.staged, f.unstaged, f.staged_stat, f.unstaged_stat, f.conflict.is_some())
			.hash(&mut h);
	}
	let key = h.finish();
	if app.tree.phone.listed == Some(key) {
		return;
	}
	app.tree.phone.listed = Some(key);
	let groups = sections(&snap, &prefix);
	let list = app.tree.phone.dom.list;
	clear(app, list);
	if groups.iter().all(|g| g.2.is_empty()) {
		let ui = &mut app.ui;
		ui!(ui, list => <div class="fb-calm">{stencil_i18n::tr!("files_carly.files_phone_changed.no_changes_here")}</div>);
		return;
	}
	for (index, (title, staged, files)) in groups.into_iter().enumerate() {
		if files.is_empty() {
			continue;
		}
		let paths: Vec<String> = files.iter().map(|f| f.path.clone()).collect();
		let ui = &mut app.ui;
		let head = ui!(ui, list =>
			<div class="fb-sect"><span class="fb-sect-t">{title.clone()}</span><span class="fb-sect-n">{files.len().to_string()}</span></div>
		)
		.root;
		if index != 0 {
			let label = if staged {
				stencil_i18n::tr!("files_carly.files_phone_changed.unstage_all")
			} else {
				stencil_i18n::tr!("files_carly.files_phone_changed.stage_all")
			};
			let all = place.clone();
			ui!(ui, head =>
				<button class="fb-sect-a tp-press" type="button" on:click={move |app: &mut Tern, _| {
					touch::haptic(app, Haptic::Medium);
					let op = if staged { Op::Unstage(paths.clone()) } else { Op::Stage(paths.clone()) };
					git::run(app, &Origin::repo(all.clone()), op);
					app.render();
				}}>{label}</button>
			);
		}
		let group = ui!(ui, list => <div class="fb-grp" role="list"/>).root;
		ui.set_attr(group, "aria-label", title);
		for f in files {
			row(app, group, &prefix, &f, staged);
		}
	}
	let ui = &mut app.ui;
	ui!(ui, list =>
		<p class="fb-hint">{stencil_i18n::tr!("files_carly.files_phone_changed.tap_a_file_for_its_diff_hold_it_for_stage_discard_open")}</p>
	);
}

/// Clears the list host and forgets its rows' targets.
pub(super) fn clear(app: &mut Tern, list: NodeId) {
	let gone: Vec<NodeId> = app.tree.phone.targets.keys().copied().collect();
	for node in gone {
		if !app.tree.phone.slots.contains_key(&node) {
			app.tree.phone.targets.remove(&node);
		}
	}
	app.ui.clear_children(list);
}

/// A calm line in place of the list.
fn empty(app: &mut Tern, text: &str) {
	let list = app.tree.phone.dom.list;
	let key = text.len() as u64 | 1 << 40;
	if app.tree.phone.listed == Some(key) {
		return;
	}
	app.tree.phone.listed = Some(key);
	clear(app, list);
	let ui = &mut app.ui;
	ui!(ui, list => <div class="fb-calm">{text.to_owned()}</div>);
}

/// One changed file's row.
fn row(app: &mut Tern, group: NodeId, prefix: &str, f: &WorkingFile, staged: bool) {
	let rel = f.path.strip_prefix(prefix).unwrap_or(&f.path);
	let (dir, name) = rel.rsplit_once('/').map_or(("", rel), |(d, n)| (d, n));
	let stat = if staged {
		f.staged_stat
	} else {
		f.unstaged_stat
	};
	let new = !staged && f.unstaged == Some(Change::Untracked);
	let chip = if staged {
		f.staged.map(|c| match c {
			Change::Added | Change::Copied => ("A", "a"),
			Change::Deleted => ("D", "d"),
			_ => ("M", "a"),
		})
	} else {
		rows::chip_of(&WorkingFile { staged: None, ..f.clone() })
	};
	let e = Entry {
		node: stencil_files::model::NodeIx::NONE,
		name: name.to_owned(),
		rel: Vec::new(),
		dir: false,
		ignored: false,
		exec: false,
		status: stencil_files::status::Status::Modified,
		chip,
		fact: Fact::None,
		on: false,
	};
	let node = app.ui.create(stencil_ui::Tag::Div);
	app.ui.add_class(node, "fb-row");
	app.ui.append(group, node);
	rows::paint(&mut app.ui, node, &e, None);
	// The fact line: the file's folder under the shown one, its lines.
	let ui = &mut app.ui;
	if let Some(sb) = ui.query_all(".fb-sb").ok().and_then(|all| {
		all.into_iter()
			.find(|&n| ui.ancestors(n).any(|a| a == node))
	}) {
		if !dir.is_empty() {
			ui!(ui, sb => <span class="dd">{format!("{dir}/")}</span>);
			ui.append_text(sb, " · ");
		}
		match stat {
			_ if new => {
				ui.append_text(sb, &stencil_i18n::tr!("files_carly.files_phone_changed.new_untracked"));
			},
			Some((a, d)) => rows::lines(ui, sb, a, d),
			None => {
				ui.append_text(sb, f.unstaged.or(f.staged).map_or("changed", Change::as_str));
			},
		}
	}
	ui.set_attr(
		node,
		"aria-label",
		format!("{name}, {}", if staged { "staged" } else { "unstaged" }),
	);
	app.tree
		.phone
		.targets
		.insert(node, Target::Change { path: f.path.clone(), staged });
	gesture::bind(app, node);
}

/// Stages (`on`) or unstages `path`.
pub fn stage(app: &mut Tern, path: &str, on: bool) {
	let Some(root) = super::repo(app) else {
		return;
	};
	let op = if on {
		Op::Stage(vec![path.to_owned()])
	} else {
		Op::Unstage(vec![path.to_owned()])
	};
	git::run(app, &Origin::repo(root), op);
	app.render();
}

/// Asks before discarding `path`'s unstaged changes, naming exactly what
/// goes (a warning tick as it asks).
pub fn confirm_discard(app: &mut Tern, path: &str) {
	let Some(root) = super::repo(app) else {
		return;
	};
	let Some(f) = app.session.repos.get(&root).and_then(|r| {
		r.snap
			.working
			.files
			.iter()
			.find(|f| f.path == path)
			.cloned()
	}) else {
		return;
	};
	let name = path.rsplit('/').next().unwrap_or(path).to_owned();
	let new = f.unstaged == Some(Change::Untracked);
	let (body, action) = match f.unstaged_stat {
		_ if new => (
			format!(
				"{name} is new and untracked: discarding deletes it. The Trash can't bring it back."
			),
			stencil_i18n::tr!(
				"files_carly.files_phone_changed.delete_name",
				name = stencil_i18n::Arg::display(&name)
			),
		),
		Some((a, d)) => (
			format!(
				"{} added and {} removed go back to the last commit. The Trash can't bring them back.",
				rows::count(a as usize, "line", "lines"),
				rows::count(d as usize, "line", "lines"),
			),
			format!("Discard {} in {name}", rows::count((a + d) as usize, "line", "lines")),
		),
		None => (
			stencil_i18n::tr!(
				"files_carly.files_phone_changed.\
				 its_changes_go_back_to_the_last_commit_the_trash_can_t"
			)
			.into_owned(),
			stencil_i18n::tr!(
				"files_carly.files_phone_changed.discard_changes_to_name",
				name = stencil_i18n::Arg::display(&name)
			),
		),
	};
	let spec = Spec::new(stencil_i18n::tr!(
		"files_carly.files_phone_changed.discard_changes_to_path",
		path = stencil_i18n::Arg::display(&path)
	))
	.dismiss(Dismiss::Cancel)
	.at(Detent::Medium)
	.class("fb-confirm");
	let path = path.to_owned();
	phone_sheet::open(app, spec, move |app: &mut Tern, parts| {
		let ui = &mut app.ui;
		ui!(ui, parts.page => <p class="fb-cf-body">{body}</p>);
		let group = phone_sheet::group(
			ui,
			parts.page,
			&stencil_i18n::tr!("files_carly.files_phone_changed.discard"),
		);
		let root = root.clone();
		phone_sheet::Row::new(action)
			.icon(Icon::Undo)
			.destructive()
			.on_click(move |app: &mut Tern| {
				phone_sheet::close(app);
				git::run(app, &Origin::repo(root.clone()), Op::Discard(vec![path.clone()]));
				app.render();
			})
			.mount(ui, group);
	});
	touch::haptic(app, Haptic::Warning);
}

/// Opens `path`'s diff (its staged or worktree side) in a git block on the
/// repository, the page going with the pane it covered.
pub fn show_diff(app: &mut Tern, path: &str, staged: bool) {
	let Some(root) = super::repo(app) else {
		return;
	};
	let old_path = app
		.session
		.repos
		.get(&root)
		.and_then(|r| r.snap.working.files.iter().find(|f| f.path == path))
		.and_then(|f| f.old_path.clone());
	let Some(id) = git::reveal(app, &root) else {
		return;
	};
	super::close(app);
	let request = DiffRequest {
		path: path.to_owned(),
		old_path,
		scope: if staged {
			Scope::Staged
		} else {
			Scope::Unstaged
		},
		whitespace: Default::default(),
	};
	app.session.repos.with(&root, |repo, _| {
		repo.select_wip();
		repo.open_file(request, OpenMode::Diff);
	});
	app.session.focus(id);
	app.render();
}

/// Commit N files…: the git block's commit page (the git slices'), with
/// what is staged.
pub fn commit(app: &mut Tern) {
	let Some(root) = super::repo(app) else {
		return;
	};
	if counts(app, &root).1 == 0 {
		return;
	}
	let Some(id) = git::reveal(app, &root) else {
		return;
	};
	super::close(app);
	git::changes::focus_composer(app, &Origin { root, block: Some(id) });
}

/// One long-press menu row of a changed file: label, icon, tone and action.
type LiftItem = (String, Icon, bool, Rc<dyn Fn(&mut Tern)>);

/// The long-press menu of a changed file.
pub fn lift_items(path: &str, staged: bool) -> Vec<LiftItem> {
	let p = path.to_owned();
	let mut v: Vec<LiftItem> = Vec::new();
	{
		let p = p.clone();
		v.push(if staged {
			(
				stencil_i18n::tr!("files_carly.files_phone_changed.unstage").into_owned(),
				Icon::Minus,
				false,
				Rc::new(move |app: &mut Tern| stage(app, &p, false)),
			)
		} else {
			(
				stencil_i18n::tr!("files_carly.files_phone_changed.stage").into_owned(),
				Icon::Plus,
				false,
				Rc::new(move |app: &mut Tern| stage(app, &p, true)),
			)
		});
	}
	{
		let p = p.clone();
		v.push((
			stencil_i18n::tr!("files_carly.files_phone_changed.show_diff").into_owned(),
			Icon::Diff,
			false,
			Rc::new(move |app: &mut Tern| show_diff(app, &p, staged)),
		));
	}
	{
		let p = p.clone();
		v.push((
			stencil_i18n::tr!("files_carly.files_phone_changed.open").into_owned(),
			Icon::Open,
			false,
			Rc::new(move |app: &mut Tern| {
				if let Some(root) = super::repo(app) {
					let path = root.root.join(&p);
					let file = crate::session::file::FileRef { host: root.host, path };
					let (label, restore) = super::back_to(app);
					let back = crate::view::file::phone::Return { label, restore: Some(restore) };
					crate::view::file::phone::open_page(
						app,
						file,
						None,
						crate::plugins::Origin::Files,
						Some(back),
					);
					app.render();
				}
			}),
		));
	}
	{
		let p = p.clone();
		v.push((
			stencil_i18n::tr!("files_carly.files_phone_changed.copy_path").into_owned(),
			Icon::Copy,
			false,
			Rc::new(move |app: &mut Tern| {
				app.system.set_clipboard(stencil_window::ClipboardData {
					text: Some(p.clone()),
					..Default::default()
				});
				touch::haptic(app, Haptic::Success);
				stencil_kit::toast(
					&mut app.ui,
					&stencil_i18n::tr!("files_carly.files_phone_changed.copied_path"),
					&p,
				);
			}),
		));
	}
	if !staged {
		v.push((
			stencil_i18n::tr!("files_carly.files_phone_changed.discard_2").into_owned(),
			Icon::Undo,
			true,
			Rc::new(move |app: &mut Tern| confirm_discard(app, &p)),
		));
	}
	v
}

#[cfg(test)]
mod tests {
	use super::*;

	fn file(path: &str, staged: Option<Change>, unstaged: Option<Change>) -> WorkingFile {
		WorkingFile {
			path: path.to_owned(),
			old_path: None,
			staged,
			unstaged,
			staged_stat: None,
			unstaged_stat: None,
			conflict: None,
			staged_stamp: 0,
			unstaged_stamp: 0,
		}
	}

	#[test]
	fn a_file_changed_on_both_sides_shows_in_both_and_a_conflict_alone() {
		let files = vec![
			file("src/a.rs", Some(Change::Modified), Some(Change::Modified)),
			file("src/b.rs", Some(Change::Conflicted), Some(Change::Conflicted)),
			file("lib/c.rs", None, Some(Change::Untracked)),
		];
		let [(_, _, c), (_, _, u), (_, _, s)] = sections(&files, "src/");
		assert_eq!(c.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["src/b.rs"]);
		assert_eq!(u.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["src/a.rs"]);
		assert_eq!(s.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["src/a.rs"]);
		let [_, (_, _, all), _] = sections(&files, "");
		assert_eq!(all.len(), 2, "untracked counts as unstaged, the conflict stays apart");
	}
}
