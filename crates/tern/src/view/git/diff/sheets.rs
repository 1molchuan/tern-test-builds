//! The diff page's sheets on the phone ([`crate::view::phone_sheet`]).
//!
//! - [`view_sheet`] (git-changes-09): Diff | Whole file | History, whitespace
//!   (Exact | Ignore space | Ignore format), Wrap long lines, One change at a
//!   time and Side by side (the phone's own wrap and split), then the file's
//!   actions: Find in diff, Edit file, Stash file and Copy path. Every change
//!   applies live under the sheet.
//! - [`files_sheet`] (git-changes-08): the top bar's file name opens every
//!   changed file, Unstaged | Staged with a filter; the open one is marked, a
//!   tap opens another.

use std::{cell::Cell, rc::Rc};

use stencil_git::{
	model::{DiffRequest, Scope, Whitespace},
	ops::Op,
	repo::OpenMode,
};
use stencil_i18n::tr;
use stencil_tern_icons::Icon;
use stencil_ui::{Component, EventKind, NodeId, ui};

use super::{head, open};
use crate::view::{
	Tern,
	git::{self, Origin, editor, fmt, menus},
	phone_sheet::{self, Detent, Row, Spec},
	touch::{self, Haptic},
};

/// A segmented control in a sheet row labelled `label`: `options` (value,
/// label), `value` selected, `f` runs with the new value and a tick.
fn segment(
	ui: &mut stencil_ui::Ui<Tern>,
	group: NodeId,
	label: &str,
	options: &[(&'static str, std::borrow::Cow<'static, str>)],
	value: &'static str,
	f: impl Fn(&mut Tern, &str) + 'static,
) {
	let row = phone_sheet::control_row(ui, group, label, None);
	let mut seg = stencil_kit::Segmented::default();
	for (v, l) in options {
		seg = seg.option(*v, l.as_ref());
	}
	let seg = seg
		.value(value)
		.on_change(move |app: &mut Tern, v| {
			touch::haptic(app, Haptic::Selection);
			f(app, v);
		})
		.mount(ui, row);
	ui.add_class(seg.root, "kp-seg");
	ui.add_class(seg.root, "mode-seg");
	ui.set_attr(seg.root, "aria-label", label.to_owned());
}

/// The View sheet of block `id`'s diff.
pub fn view_sheet(app: &mut Tern, id: u64) {
	let Some((path, mode, home)) =
		open(app, id).map(|o| (o.request.path.clone(), o.mode, o.home.clone()))
	else {
		return;
	};
	let origin = Origin::block(app, id);
	let wip = matches!(home, Scope::Staged | Scope::Unstaged);
	let can_edit = home == Scope::Unstaged
		&& origin
			.as_ref()
			.is_some_and(|o| editor::can_edit(app, o, &path));
	let settings = &app.session.settings.git;
	let ws = settings.diff_whitespace;
	let (wrap, split) = (super::wraps(app), super::splits(app));
	let spec = Spec::new(tr!("git.diff_sheets.view"))
		.sub(fmt::split_path(&path).1.to_owned())
		.at(Detent::Medium);
	phone_sheet::open(app, spec, move |app, parts| {
		let ui = &mut app.ui;
		let group = phone_sheet::group(ui, parts.page, &tr!("git.diff_sheets.show"));
		let shown = match mode {
			OpenMode::Diff => "diff",
			OpenMode::File => "file",
			OpenMode::History => "history",
		};
		segment(
			ui,
			group,
			&tr!("git.diff_sheets.show"),
			&[
				("diff", tr!("git.diff_sheets.diff")),
				("file", tr!("git.diff_sheets.whole_file")),
				("history", tr!("git.diff_sheets.history")),
			],
			shown,
			move |app, v| {
				let mode = match v {
					"file" => OpenMode::File,
					"history" => OpenMode::History,
					_ => OpenMode::Diff,
				};
				head::set_mode(app, id, mode);
			},
		);
		let shown = match ws {
			Whitespace::Exact => "exact",
			Whitespace::IgnoreSpace => "space",
			Whitespace::IgnoreFormatting => "format",
		};
		segment(
			ui,
			group,
			&tr!("git.diff_sheets.whitespace"),
			&[
				("exact", tr!("git.diff_sheets.exact")),
				("space", tr!("git.diff_sheets.ignore_space")),
				("format", tr!("git.diff_sheets.ignore_format")),
			],
			shown,
			move |app, v| {
				app.session.settings.git.diff_whitespace = match v {
					"space" => Whitespace::IgnoreSpace,
					"format" => Whitespace::IgnoreFormatting,
					_ => Whitespace::Exact,
				};
				app.session.save_settings();
				app.render();
			},
		);
		let group = phone_sheet::group(ui, parts.page, &tr!("git.diff_sheets.layout"));
		Row::new(tr!("git.diff_sheets.wrap_long_lines"))
			.switch(wrap, move |app: &mut Tern, _| head::toggle_wrap(app, id))
			.mount(ui, group);
		Row::new(tr!("git.diff_sheets.side_by_side"))
			.switch(split, move |app: &mut Tern, on| head::set_split(app, on))
			.mount(ui, group);
		let group = phone_sheet::group(ui, parts.page, &tr!("git.diff_sheets.file"));
		Row::new(tr!("git.diff_sheets.find_in_diff"))
			.icon(Icon::Search)
			.on_click(move |app: &mut Tern| {
				phone_sheet::close(app);
				super::open_search(app, id);
			})
			.mount(ui, group);
		if let (true, Some(o)) = (can_edit, origin.clone()) {
			let p = path.clone();
			Row::new(tr!("git.diff_sheets.edit_file"))
				.icon(Icon::Pen)
				.on_click(move |app: &mut Tern| {
					phone_sheet::close(app);
					editor::start(app, &o, &p);
				})
				.mount(ui, group);
		}
		if let (true, Some(o)) = (wip, origin.clone()) {
			let p = path.clone();
			Row::new(tr!("git.diff_sheets.stash_file"))
				.icon(Icon::Stash)
				.on_click(move |app: &mut Tern| {
					phone_sheet::close(app);
					git::run(app, &o, Op::StashFile(p.clone()));
					app.render();
				})
				.mount(ui, group);
		}
		if let Some(o) = origin {
			let abs = stencil_files::proto::join(&o.root.root, path.as_bytes())
				.display()
				.to_string();
			Row::new(tr!("git.diff_sheets.copy_file_path"))
				.icon(Icon::Copy)
				.on_click(move |app: &mut Tern| {
					phone_sheet::close(app);
					menus::copy(app, &abs);
				})
				.mount(ui, group);
		}
	});
}

/// The changed-files sheet of block `id`'s working-tree diff.
pub fn files_sheet(app: &mut Tern, id: u64) {
	let Some(staged) = open(app, id).map(|o| o.request.scope == Scope::Staged) else {
		return;
	};
	let n = git::repo(app, id).map_or_default(|r| r.snap.working.files.len());
	let spec = Spec::new(tr!("git.diff_sheets.changed_files"))
		.sub(tr!("git.diff_sheets.count_plural_one_file_other_files", count = n))
		.at(Detent::Large);
	phone_sheet::open(app, spec, move |app, parts| {
		let side = Rc::new(Cell::new(staged));
		let ui = &mut app.ui;
		let r = ui!(ui, parts.page =>
			<div class="kp-fs">
				<label class="kp-filter">
					<i:search/>
					<input ref=input type="search" placeholder={tr!("git.diff_sheets.filter_changed_files")} aria-label={tr!("git.diff_sheets.filter_changed_files")}
						spellcheck="false" autocomplete="off"/>
				</label>
				<div ref=seg class="kp-fs-seg"/>
				<div ref=list class="kp-fs-list"/>
			</div>
		);
		let (input, list) = (r.input, r.list);
		let s = Rc::clone(&side);
		let seg = stencil_kit::Segmented::default()
			.option("unstaged", tr!("git.diff_sheets.unstaged"))
			.option("staged", tr!("git.diff_sheets.staged"))
			.value(if staged { "staged" } else { "unstaged" })
			.on_change(move |app: &mut Tern, v| {
				touch::haptic(app, Haptic::Selection);
				s.set(v == "staged");
				fill(app, id, list, s.get(), input);
			})
			.mount(ui, r.seg);
		ui.add_class(seg.root, "kp-seg");
		ui.add_class(seg.root, "mode-seg");
		ui.set_attr(seg.root, "aria-label", tr!("git.diff_sheets.side"));
		ui.on(input, EventKind::Input, move |app: &mut Tern, _| {
			fill(app, id, list, side.get(), input);
		});
		fill(app, id, list, staged, input);
	});
}

/// Lists the files of block `id`'s working tree on one side (`staged`)
/// whose paths hold the filter in `input`, into `list`.
fn fill(app: &mut Tern, id: u64, list: NodeId, staged: bool, input: NodeId) {
	let query = app.ui.input_value(input).trim().to_lowercase();
	let Some(repo) = git::repo(app, id) else {
		return;
	};
	let current = repo
		.open
		.as_ref()
		.map(|o| (o.request.path.clone(), o.request.scope.clone()));
	let mut files: Vec<(String, Option<(u32, u32)>)> = repo
		.snap
		.working
		.files
		.iter()
		.filter_map(|f| {
			let (change, stat) = if staged {
				(f.staged, f.staged_stat)
			} else {
				(f.unstaged, f.unstaged_stat)
			};
			change?;
			(query.is_empty() || f.path.to_lowercase().contains(&query))
				.then(|| (f.path.clone(), stat))
		})
		.collect();
	files.sort_unstable();
	let scope = if staged {
		Scope::Staged
	} else {
		Scope::Unstaged
	};
	let ui = &mut app.ui;
	ui.clear_children(list);
	if files.is_empty() {
		ui!(ui, list => <p class="kp-fs-none">{tr!("git.diff_sheets.no_files")}</p>);
		return;
	}
	let group = phone_sheet::group(ui, list, &tr!("git.diff_sheets.files"));
	for (path, stat) in files {
		let (dir, name) = fmt::split_path(&path);
		let on = current.as_ref() == Some(&(path.clone(), scope.clone()));
		let mut row = Row::new(name.to_owned()).tall();
		let value = match stat {
			Some((a, d)) if dir.is_empty() => format!("+{a} −{d}"),
			Some((a, d)) => format!("{dir} · +{a} −{d}"),
			None => dir.to_owned(),
		};
		if !value.is_empty() {
			row = row.value(value);
		}
		if on {
			row = row.icon(Icon::Check);
		}
		let scope = scope.clone();
		let node = row
			.on_click(move |app: &mut Tern| {
				phone_sheet::close(app);
				touch::haptic(app, Haptic::Selection);
				let request = DiffRequest {
					path:       path.clone(),
					old_path:   None,
					scope:      scope.clone(),
					whitespace: Default::default(),
				};
				git::with_repo(app, id, |repo, _| repo.open_file(request, OpenMode::Diff));
				app.render();
			})
			.mount(ui, group);
		ui.toggle_class(node, "kp-cur", on);
	}
}
