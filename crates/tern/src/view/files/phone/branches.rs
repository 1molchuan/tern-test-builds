//! The Branches page (files-browse-05 A), pushed from the branch pill: the
//! repository's refs from git-repo's snapshot, acted on with its
//! operations (Files only presents them).
//!
//! Branches as 56px rows, a dim prefix and a strong leaf (`feature/`
//! `lanes`); the current one bold with a check and `↑2 ↓0`. Remotes are rows
//! that push their own list; tags are chips (36px, a 44px hit area), the
//! newest tinted; stashes are rows. Swipe left on a branch shows Check out ·
//! Delete (a stash: Apply · Drop); holding one adds Merge into… and Rebase
//! onto… (the desktop's ref drag). A tap shows its commits in the git
//! block. Filter and New Branch sit in the thumb zone.

use std::{fmt::Write as _, rc::Rc};

use stencil_git::{model::Branch, ops::Op, repos::Place};
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, NodeId, ui};

use super::{
	Over,
	gesture::{self, Target},
};
use crate::view::{
	Tern,
	git::{self, Origin, dialog::Form},
	phone_sheet::{self, Detent, Dismiss, Spec},
	touch::{self, Haptic},
};

/// Whether `name` matches the filter `q` (lowercased).
fn matches(name: &str, q: &str) -> bool {
	q.is_empty() || name.to_lowercase().contains(q)
}

/// Rebuilds the page when the refs, the filter or the level changed.
pub fn sync(app: &mut Tern, repo: Option<&Place>) {
	use std::hash::{Hash, Hasher};
	let list = app.tree.phone.dom.list;
	let Some(place) = repo.cloned() else {
		return;
	};
	let Some(r) = app.session.repos.get(&place) else {
		return;
	};
	let snap = &r.snap;
	let mut h = stencil_hash::hasher();
	3u8.hash(&mut h);
	app.tree.phone.over.hash(&mut h);
	app.tree.phone.refs_q.hash(&mut h);
	snap.refs_sig.hash(&mut h);
	(snap.head.branch(), snap.head.oid()).hash(&mut h);
	for b in &snap.branches {
		(&b.name, b.ahead, b.behind, b.current).hash(&mut h);
	}
	snap.stashes.len().hash(&mut h);
	let key = h.finish();
	if app.tree.phone.listed == Some(key) {
		return;
	}
	app.tree.phone.listed = Some(key);
	let q = app.tree.phone.refs_q.to_lowercase();
	let branches = snap.branches.clone();
	#[expect(
		clippy::needless_collect,
		reason = "`snap` borrows `app`, which the list building below mutates"
	)]
	let remotes: Vec<String> = snap.remotes.iter().map(|r| r.name.clone()).collect();
	let mut tags: Vec<String> = snap.tags.iter().map(|t| t.name.clone()).collect();
	#[expect(
		clippy::needless_collect,
		reason = "`snap` borrows `app`, which the list building below mutates"
	)]
	let stashes: Vec<(usize, String)> = snap
		.stashes
		.iter()
		.map(|s| (s.index, s.message.clone()))
		.collect();
	let extra = snap.worktrees.len() + snap.submodules.len();
	let over = app.tree.phone.over.clone();
	super::changed::clear(app, list);
	if let Over::Branches(Some(remote)) = over {
		let rows: Vec<&Branch> = branches
			.iter()
			.filter(|b| b.remote.as_deref() == Some(remote.as_str()) && matches(&b.name, &q))
			.collect();
		let group = section(app, list, &remote.clone(), rows.len());
		for b in rows {
			branch_row(app, group, b);
		}
		return;
	}
	let locals: Vec<&Branch> = branches
		.iter()
		.filter(|b| b.remote.is_none() && matches(&b.name, &q))
		.collect();
	let group = section(
		app,
		list,
		&stencil_i18n::tr!("files_carly.files_phone_branches.branches"),
		locals.len(),
	);
	for b in locals {
		branch_row(app, group, b);
	}
	let remotes: Vec<String> = remotes
		.into_iter()
		.filter(|r| matches(r, &q) || q.is_empty())
		.collect();
	if !remotes.is_empty() {
		let group = section(
			app,
			list,
			&stencil_i18n::tr!("files_carly.files_phone_branches.remotes"),
			remotes.len(),
		);
		for remote in remotes {
			let mine: Vec<&Branch> = branches
				.iter()
				.filter(|b| b.remote.as_deref() == Some(remote.as_str()))
				.collect();
			let sub = mine
				.iter()
				.take(3)
				.map(|b| b.short().to_owned())
				.collect::<Vec<_>>()
				.join(" · ");
			let node = row(app, group, Target::RemoteList(remote.clone()));
			let ui = &mut app.ui;
			let slide = ui!(ui, node => <div class="fb-slide"/>).root;
			ui!(ui, slide => <span class="fb-ic" aria-hidden="true"><i:globe/></span>);
			let tx = ui!(ui, slide => <span class="fb-tx"/>).root;
			ui!(ui, tx => <span class="fb-n">{remote.clone()}</span>);
			ui!(ui, tx => <span class="fb-sb">{sub}</span>);
			ui!(ui, slide => <span class="fb-tr"><span class="fb-chev" aria-hidden="true"><i:chev-r/></span></span>);
			ui.set_attr(node, "aria-label", format!("{remote}, {} branches", mine.len()));
		}
	}
	tags.retain(|t| matches(t, &q));
	if !tags.is_empty() {
		let ui = &mut app.ui;
		ui!(ui, list =>
			<div class="fb-sect"><span class="fb-sect-t">{stencil_i18n::tr!("files_carly.files_phone_branches.tags")}</span><span class="fb-sect-n">{tags.len().to_string()}</span></div>
		);
		let chips = ui!(ui, list => <div class="fb-tags" role="list" aria-label={stencil_i18n::tr!("files_carly.files_phone_branches.tags")}/>).root;
		// Newest first: the highest version-like name leads, tinted.
		tags.sort_by_key(|t| std::cmp::Reverse(natural(t)));
		for (k, tag) in tags.into_iter().enumerate() {
			let node = app.ui.create(stencil_ui::Tag::Div);
			let ui = &mut app.ui;
			ui.add_class(node, "fb-tag");
			ui.add_class(node, "tp-press");
			ui.set_attr(node, "role", "listitem");
			ui.set_attr(node, "tabindex", "0");
			ui.set_attr(
				node,
				"aria-label",
				stencil_i18n::tr!(
					"files_carly.files_phone_branches.tag_tag",
					tag = stencil_i18n::Arg::display(&tag)
				),
			);
			ui.toggle_class(node, "new", k == 0);
			ui.append(chips, node);
			ui!(ui, node => <span class="fb-tag-c"><i:tag/><span>{tag.clone()}</span></span>);
			app.tree.phone.targets.insert(node, Target::Tag(tag));
			gesture::bind(app, node);
		}
	}
	let stashes: Vec<(usize, String)> = stashes
		.into_iter()
		.filter(|(_, m)| matches(m, &q))
		.collect();
	if !stashes.is_empty() {
		let group = section(
			app,
			list,
			&stencil_i18n::tr!("files_carly.files_phone_branches.stashes"),
			stashes.len(),
		);
		for (i, message) in stashes {
			let (sub, title) = message
				.split_once(": ")
				.map_or((String::new(), message.clone()), |(a, b)| (a.to_owned(), b.to_owned()));
			let node = row(app, group, Target::Stash(i));
			let ui = &mut app.ui;
			let slide = ui!(ui, node => <div class="fb-slide"/>).root;
			ui!(ui, slide => <span class="fb-ic" aria-hidden="true"><i:stash/></span>);
			let tx = ui!(ui, slide => <span class="fb-tx"/>).root;
			ui!(ui, tx => <span class="fb-n">{title.clone()}</span>);
			let sub = if sub.is_empty() {
				format!("stash@{{{i}}}")
			} else {
				format!("stash@{{{i}}} · {}", sub.to_lowercase())
			};
			ui!(ui, tx => <span class="fb-sb">{sub}</span>);
			ui.set_attr(
				node,
				"aria-label",
				stencil_i18n::tr!(
					"files_carly.files_phone_branches.stash_i_title",
					i = stencil_i18n::Arg::display(&i),
					title = stencil_i18n::Arg::display(&title)
				),
			);
		}
	}
	if extra == 0 && q.is_empty() {
		let ui = &mut app.ui;
		ui!(ui, list => <p class="fb-hint">{stencil_i18n::tr!("files_carly.files_phone_branches.no_worktrees_or_submodules")}</p>);
	}
}

/// A name's version-like order key (`v0.10.0` after `v0.9.0`).
fn natural(name: &str) -> Vec<(u64, String)> {
	let mut out = Vec::new();
	let mut num = String::new();
	let mut text = String::new();
	for c in name.chars() {
		if c.is_ascii_digit() {
			if !text.is_empty() {
				out.push((0, std::mem::take(&mut text)));
			}
			num.push(c);
		} else {
			if !num.is_empty() {
				out.push((num.parse().unwrap_or(0), String::new()));
				num.clear();
			}
			text.push(c);
		}
	}
	if !num.is_empty() {
		out.push((num.parse().unwrap_or(0), String::new()));
	}
	if !text.is_empty() {
		out.push((0, text));
	}
	out
}

/// A section title over a list group; returns the group.
fn section(app: &mut Tern, list: NodeId, title: &str, n: usize) -> NodeId {
	let ui = &mut app.ui;
	ui!(ui, list =>
		<div class="fb-sect"><span class="fb-sect-t">{title.to_owned()}</span><span class="fb-sect-n">{n.to_string()}</span></div>
	);
	let group = ui!(ui, list => <div class="fb-grp" role="list"/>).root;
	ui.set_attr(group, "aria-label", title.to_owned());
	group
}

/// A row standing for `target` in `group`.
fn row(app: &mut Tern, group: NodeId, target: Target) -> NodeId {
	let ui = &mut app.ui;
	let node = ui.create(stencil_ui::Tag::Div);
	ui.add_class(node, "fb-row");
	ui.add_class(node, "tp-press");
	ui.set_attr(node, "role", "listitem");
	ui.set_attr(node, "tabindex", "0");
	ui.append(group, node);
	app.tree.phone.targets.insert(node, target);
	gesture::bind(app, node);
	node
}

/// A branch's row: a dim prefix and a strong leaf, its upstream and how far
/// apart they are; the current one bold with a check.
fn branch_row(app: &mut Tern, group: NodeId, b: &Branch) {
	let target = match &b.remote {
		Some(_) => Target::Remote(b.name.clone()),
		None => Target::Branch { name: b.name.clone(), current: b.current },
	};
	let node = row(app, group, target);
	let short = b.short().to_owned();
	let (prefix, leaf) = short
		.rsplit_once('/')
		.map_or((String::new(), short.clone()), |(p, l)| (format!("{p}/"), l.to_owned()));
	let sub = match (&b.upstream, b.gone) {
		(Some(up), true) => stencil_i18n::tr!(
			"files_carly.files_phone_branches.up_gone",
			up = stencil_i18n::Arg::display(&up)
		),
		(Some(up), false) => up.clone(),
		(None, _) if b.remote.is_some() => b.name.clone(),
		(None, _) => String::from("no upstream"),
	};
	let ui = &mut app.ui;
	ui.toggle_class(node, "cur", b.current);
	let slide = ui!(ui, node => <div class="fb-slide"/>).root;
	let ic = ui!(ui, slide => <span class="fb-ic" aria-hidden="true"/>).root;
	if b.current {
		ui!(ui, ic => <span class="fb-check"><i:check/></span>);
	} else {
		ui!(ui, ic => <i:branch/>);
	}
	let tx = ui!(ui, slide => <span class="fb-tx"/>).root;
	let n = ui!(ui, tx => <span class="fb-n"/>).root;
	if !prefix.is_empty() {
		ui!(ui, n => <span class="dim">{prefix}</span>);
	}
	ui.append_text(n, &leaf);
	ui!(ui, tx => <span class="fb-sb">{sub}</span>);
	let tr = ui!(ui, slide => <span class="fb-tr"/>).root;
	if b.ahead > 0 || b.behind > 0 {
		ui!(ui, tr => <span class="fb-abn">{format!("↑{} ↓{}", b.ahead, b.behind)}</span>);
	}
	let mut label = short;
	if b.current {
		label.push_str(", current");
	}
	if b.ahead > 0 {
		let _ = write!(label, ", {} ahead", b.ahead);
	}
	if b.behind > 0 {
		let _ = write!(label, ", {} behind", b.behind);
	}
	ui.set_attr(node, "aria-label", label);
}

/// The page's thumb zone: the refs filter and New Branch.
pub fn bar(app: &mut Tern) {
	let bar = app.tree.phone.dom.bar;
	let q = app.tree.phone.refs_q.clone();
	let ui = &mut app.ui;
	let pill = ui!(ui, bar => <label class="fb-spill field"><i:search/></label>).root;
	let input = ui.create(stencil_ui::Tag::Input);
	ui.add_class(input, "fb-sin");
	ui.set_attr(input, "type", "search");
	ui.set_attr(
		input,
		"placeholder",
		stencil_i18n::tr!("files_carly.files_phone_branches.filter_refs"),
	);
	ui.set_attr(
		input,
		"aria-label",
		stencil_i18n::tr!("files_carly.files_phone_branches.filter_refs"),
	);
	ui.set_attr(input, "spellcheck", "false");
	ui.set_attr(input, "autocapitalize", "off");
	ui.append(pill, input);
	ui.set_input_value(input, &q);
	ui.on(input, EventKind::Input, move |app: &mut Tern, _: &mut Event| {
		app.tree.phone.refs_q = app.ui.input_value(input).to_owned();
		app.render();
	});
	ui!(ui, bar =>
		<button class="fb-fab tp-press tp-btn" type="button" aria-label={stencil_i18n::tr!("files_carly.files_phone_branches.new_branch")} title={stencil_i18n::tr!("files_carly.files_phone_branches.new_branch")}
			on:click={|app: &mut Tern, _| new_branch(app)}><i:plus/></button>
	);
}

/// The repository as an action's origin.
fn origin(app: &mut Tern) -> Option<Origin> {
	super::repo(app).map(Origin::repo)
}

/// New Branch: git-repo's dialog, at HEAD and checked out.
fn new_branch(app: &mut Tern) {
	if let Some(o) = origin(app) {
		git::dialog::open(app, &o, Form::CreateBranch { at: None });
	}
}

/// Checks `name` out (a success tick; the check draws on its row).
pub fn checkout(app: &mut Tern, name: &str) {
	if let Some(o) = origin(app) {
		git::run(app, &o, Op::Checkout(name.to_owned()));
		touch::haptic(app, Haptic::Success);
		app.render();
	}
}

/// Asks before deleting branch `name`, naming what isn't on its upstream.
pub fn confirm_delete(app: &mut Tern, name: &str) {
	let Some(o) = origin(app) else {
		return;
	};
	let b = app.session.repos.get(&o.root).and_then(|r| {
		r.snap
			.branches
			.iter()
			.find(|b| b.name == name && b.remote.is_none())
			.cloned()
	});
	let body = match &b {
		Some(b) if b.upstream.is_some() && b.ahead > 0 => format!(
			"{} on it {} not on {}: deleting the branch loses {}.",
			super::rows::count(b.ahead as usize, "commit", "commits"),
			if b.ahead == 1 { "is" } else { "are" },
			b.upstream.as_deref().unwrap_or_default(),
			if b.ahead == 1 { "it" } else { "them" },
		),
		Some(b) if b.upstream.is_some() => {
			format!("Everything on it is on {}.", b.upstream.as_deref().unwrap_or_default())
		},
		_ => stencil_i18n::tr!(
			"files_carly.files_phone_branches.it_has_no_upstream_commits_only_on_it_can_be_lost"
		)
		.into_owned(),
	};
	let name = name.to_owned();
	confirm(
		app,
		stencil_i18n::tr!(
			"files_carly.files_phone_branches.delete_branch_name",
			name = stencil_i18n::Arg::display(&name)
		),
		body,
		stencil_i18n::tr!(
			"files_carly.files_phone_branches.delete_name",
			name = stencil_i18n::Arg::display(&name)
		),
		move |app| {
			git::run(app, &o, Op::DeleteBranches(vec![name.clone()]));
		},
	);
}

/// The small destructive confirm: `title`, `body`, one red row `action`
/// (a warning tick as it asks).
fn confirm(
	app: &mut Tern,
	title: String,
	body: String,
	action: String,
	run: impl Fn(&mut Tern) + 'static,
) {
	let spec = Spec::new(title)
		.dismiss(Dismiss::Cancel)
		.at(Detent::Medium)
		.class("fb-confirm");
	phone_sheet::open(app, spec, move |app: &mut Tern, parts| {
		let ui = &mut app.ui;
		ui!(ui, parts.page => <p class="fb-cf-body">{body}</p>);
		let group = phone_sheet::group(
			ui,
			parts.page,
			&stencil_i18n::tr!("files_carly.files_phone_branches.confirm"),
		);
		phone_sheet::Row::new(action)
			.icon(Icon::Trash)
			.destructive()
			.on_click(move |app: &mut Tern| {
				phone_sheet::close(app);
				run(app);
				app.render();
			})
			.mount(ui, group);
	});
	touch::haptic(app, Haptic::Warning);
}

/// Applies stash `i`.
pub fn stash_apply(app: &mut Tern, i: usize) {
	if let Some(o) = origin(app) {
		git::run(app, &o, Op::StashApply(i));
		touch::haptic(app, Haptic::Success);
		app.render();
	}
}

/// Asks before dropping stash `i`.
pub fn stash_drop(app: &mut Tern, i: usize) {
	let Some(o) = origin(app) else {
		return;
	};
	confirm(
		app,
		format!("Drop stash@{{{i}}}?"),
		stencil_i18n::tr!("files_carly.files_phone_branches.its_changes_go_with_it").into_owned(),
		stencil_i18n::tr!("files_carly.files_phone_branches.drop_stash").into_owned(),
		move |app| git::run(app, &o, Op::StashDrop(i)),
	);
}

/// Shows the commits of ref `name` in the git block (its tip selected).
pub fn show_commits(app: &mut Tern, name: &str) {
	let Some(root) = super::repo(app) else {
		return;
	};
	let target = app.session.repos.get(&root).and_then(|r| {
		let s = &r.snap;
		s.branches
			.iter()
			.find(|b| b.name == name)
			.map(|b| b.target.clone())
			.or_else(|| {
				s.tags
					.iter()
					.find(|t| t.name == name)
					.map(|t| t.target.clone())
			})
	});
	select(app, root, target);
}

/// Shows stash `i`'s commit in the git block.
pub fn show_stash(app: &mut Tern, i: usize) {
	let Some(root) = super::repo(app) else {
		return;
	};
	let target = app.session.repos.get(&root).and_then(|r| {
		r.snap
			.stashes
			.iter()
			.find(|s| s.index == i)
			.map(|s| s.target.clone())
	});
	select(app, root, target);
}

/// Opens a git block on `root` with `commit` selected; the page goes with
/// the pane it covered.
fn select(app: &mut Tern, root: Place, commit: Option<stencil_git::model::Oid>) {
	let Some(id) = git::reveal(app, &root) else {
		return;
	};
	super::close(app);
	if let Some(commit) = commit {
		app.session
			.repos
			.with(&root, |repo, _| repo.select_commit(&commit, false, false));
	}
	app.session.focus(id);
	app.render();
}

/// One long-press menu row of a ref: label, icon, tone and action.
type LiftItem = (String, Icon, bool, Rc<dyn Fn(&mut Tern)>);

/// The long-press menu of a ref.
pub fn lift_items(app: &Tern, target: &Target) -> Vec<LiftItem> {
	let current = app
		.session
		.files
		.root()
		.and_then(|r| r.summary.as_ref())
		.and_then(|s| s.branch.clone())
		.unwrap_or_else(|| String::from("HEAD"));
	let mut v: Vec<LiftItem> = Vec::new();
	match target {
		Target::Branch { name, current: false } | Target::Remote(name) => {
			let (a, b, c, d) = (name.clone(), name.clone(), name.clone(), name.clone());
			v.push((
				stencil_i18n::tr!("files_carly.files_phone_branches.check_out").into_owned(),
				Icon::Branch,
				false,
				Rc::new(move |app| checkout(app, &a)),
			));
			v.push((
				stencil_i18n::tr!(
					"files_carly.files_phone_branches.merge_into_current",
					current = stencil_i18n::Arg::display(&current)
				),
				Icon::Merge,
				false,
				Rc::new(move |app| {
					if let Some(o) = origin(app) {
						git::run(app, &o, Op::Merge(b.clone()));
						app.render();
					}
				}),
			));
			v.push((
				stencil_i18n::tr!(
					"files_carly.files_phone_branches.rebase_current_onto",
					current = stencil_i18n::Arg::display(&current)
				),
				Icon::Rebase,
				false,
				Rc::new(move |app| {
					if let Some(o) = origin(app) {
						git::run(app, &o, Op::Rebase(c.clone()));
						app.render();
					}
				}),
			));
			v.push((
				stencil_i18n::tr!("files_carly.files_phone_branches.show_commits").into_owned(),
				Icon::History,
				false,
				Rc::new({
					let n = name.clone();
					move |app| show_commits(app, &n)
				}),
			));
			if matches!(target, Target::Branch { .. }) {
				v.push((
					stencil_i18n::tr!("files_carly.files_phone_branches.delete").into_owned(),
					Icon::Trash,
					true,
					Rc::new(move |app| confirm_delete(app, &d)),
				));
			}
		},
		Target::Branch { name, current: true } => {
			let n = name.clone();
			v.push((
				stencil_i18n::tr!("files_carly.files_phone_branches.show_commits").into_owned(),
				Icon::History,
				false,
				Rc::new(move |app| show_commits(app, &n)),
			));
		},
		Target::Tag(name) => {
			let (a, b) = (name.clone(), name.clone());
			v.push((
				stencil_i18n::tr!("files_carly.files_phone_branches.show_commits").into_owned(),
				Icon::History,
				false,
				Rc::new(move |app| show_commits(app, &a)),
			));
			v.push((
				stencil_i18n::tr!("files_carly.files_phone_branches.delete_tag").into_owned(),
				Icon::Trash,
				true,
				Rc::new(move |app| {
					let Some(o) = origin(app) else {
						return;
					};
					let n = b.clone();
					confirm(
						app,
						stencil_i18n::tr!(
							"files_carly.files_phone_branches.delete_tag_n",
							n = n.as_str()
						),
						stencil_i18n::tr!(
							"files_carly.files_phone_branches.\
							 only_this_repository_s_tag_goes_a_pushed_tag_stays_on_i"
						)
						.into_owned(),
						stencil_i18n::tr!("files_carly.files_phone_branches.delete_n", n = n.as_str()),
						move |app| git::run(app, &o, Op::DeleteTag(n.clone())),
					);
				}),
			));
		},
		Target::Stash(i) => {
			let i = *i;
			v.push((
				stencil_i18n::tr!("files_carly.files_phone_branches.apply").into_owned(),
				Icon::Stash,
				false,
				Rc::new(move |app| stash_apply(app, i)),
			));
			v.push((
				stencil_i18n::tr!("files_carly.files_phone_branches.pop").into_owned(),
				Icon::Stash,
				false,
				Rc::new(move |app| {
					if let Some(o) = origin(app) {
						git::run(app, &o, Op::StashPop(i));
						touch::haptic(app, Haptic::Success);
						app.render();
					}
				}),
			));
			v.push((
				stencil_i18n::tr!("files_carly.files_phone_branches.show_changes").into_owned(),
				Icon::Diff,
				false,
				Rc::new(move |app| show_stash(app, i)),
			));
			v.push((
				stencil_i18n::tr!("files_carly.files_phone_branches.drop").into_owned(),
				Icon::Trash,
				true,
				Rc::new(move |app| stash_drop(app, i)),
			));
		},
		Target::RemoteList(remote) => {
			let r = remote.clone();
			v.push((
				stencil_i18n::tr!(
					"files_carly.files_phone_branches.show_remote_s_branches",
					remote = stencil_i18n::Arg::display(&remote)
				),
				Icon::Globe,
				false,
				Rc::new(move |app| {
					super::push_over(app, Over::Branches(Some(r.clone())));
				}),
			));
		},
		Target::Entry { .. } | Target::Change { .. } => {},
	}
	v
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn versions_order_by_their_numbers() {
		let mut tags = vec!["v0.9.0", "v0.10.0", "v0.2.0"];
		tags.sort_by_key(|t| std::cmp::Reverse(natural(t)));
		assert_eq!(tags, ["v0.10.0", "v0.9.0", "v0.2.0"]);
	}
}
