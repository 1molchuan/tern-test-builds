//! A git block on the phone: the repository as a stack of pages.
//!
//! The block's root is one of two segments under a History | Refs switch
//! (`.gp-top`, in the toolbar's region): History is the graph
//! ([`super::graph`], two-line rows with the lanes as a gutter), Refs a
//! full-width digest of every ref kind under one filter (`.gp-refs`, in the
//! graph's region): branches (folders fold), stashes, tags and remotes,
//! each a touch row. A thumb-zone sync bar floats at the foot (`.gp-bar`):
//! the branch (it opens the branch switcher), Pull (a long press picks its
//! mode), Push (the white primary while commits wait to go up) and ⋯, the
//! repository's actions.
//!
//! Every object pushes its own page. A commit, stash or range is the
//! block's selection, shown full width in the inspector
//! ([`super::inspector`]); a branch is a page of its own here (`.gp-page`):
//! what is only on it, what is only on the checked-out branch, and a pill
//! to check it out or merge it. Pages stack: a commit's parent, a range's
//! commit or a branch page's commit push over the page they came from, and
//! Back ([`super::phone_pop`]) returns to it. [`levels`] names what lies
//! under the top page for the phone's Back.
//!
//! Select (History) enters range mode: tap the first and the last commit of
//! a span, the lanes staying beside the checks; the bar then copies the
//! range or opens its page.
//!
//! A long press opens an object's grouped action menu ([`menu`]; on a
//! commit, under its peek card), and what cannot be undone confirms in a
//! bottom action sheet naming its exact scope, with the safer choice beside
//! it ([`confirm`]).
//!
//! Phone shell only: on the desktop nothing here mounts.

use std::{fmt::Write as _, rc::Rc};

use stencil_git::{
	model::{Commit, Head, Oid, PullMode, ResetMode, WorktreeKind, short},
	ops::Op,
	repo::{PendingKind, Selection},
};
use stencil_hash::{HashMap, HashSet};
use stencil_i18n::tr;
use stencil_math::Vec2;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, NodeId, PointerButton, ScrollBehavior, gfx, ui};

use super::{Origin, dialog::Form, fmt, menus};
use crate::view::{
	Tern,
	phone_sheet::{self, Detent, Row, Spec},
	touch::{self, Haptic},
};

/// The two roots of a git block on the phone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
	/// The commit graph.
	#[default]
	History,
	/// Branches, stashes, tags and remotes.
	Refs,
}

impl Tab {
	/// Back's name for it.
	fn label(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::History => tr!("git.pages.history"),
			Self::Refs => tr!("git.pages.refs"),
		}
	}
}

/// A branch a page shows: local, or remote-tracking on `remote`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchRef {
	/// Its short name (`main`, `feature/lanes`).
	pub name:   String,
	/// The remote of a remote-tracking branch.
	pub remote: Option<String>,
}

impl BranchRef {
	/// A local branch.
	pub fn local(name: &str) -> Self {
		Self { name: name.to_owned(), remote: None }
	}

	/// What git calls it (`origin/main` for a remote-tracking one).
	pub fn full(&self) -> String {
		match &self.remote {
			Some(r) if !self.name.starts_with(&format!("{r}/")) => format!("{r}/{}", self.name),
			_ => self.name.clone(),
		}
	}
}

/// The phone pages of one git block (a field of its graph).
#[derive(Default)]
pub struct State {
	/// Which root shows.
	pub(super) tab:   Tab,
	/// Range mode: the commits tapped so far (first, then last).
	pub(super) range: Option<Vec<Oid>>,
	/// Selections under the shown one, oldest first: Back restores them.
	stack:            Vec<Vec<Oid>>,
	/// The branch page over Refs.
	branch:           Option<BranchRef>,
	/// The refs digest's filter.
	filter:           String,
	/// Folded branch folders and remotes (by name) and sections.
	folded:           HashSet<String>,
	/// Mounted nodes, once on the phone.
	nodes:            Option<Nodes>,
	/// What the bar and header last showed.
	shown_bar:        Option<Bar>,
	/// What the refs digest last showed.
	shown_refs:       Option<RefsModel>,
	/// What the branch page last showed.
	shown_page:       Option<PageModel>,
	/// Operations that were running at the last sync (their end plays a
	/// haptic).
	busy:             Vec<u64>,
}

/// The phone nodes of a block.
#[derive(Clone, Copy, Debug)]
struct Nodes {
	/// `.gp-top`: the segment and Select, or the range header.
	top:    NodeId,
	/// `.gp-seg`.
	seg:    NodeId,
	/// The Refs tab's count.
	count:  NodeId,
	/// Select.
	select: NodeId,
	/// `.gp-rhead`: the range header.
	rhead:  NodeId,
	/// `.gp-bar`: the sync bar.
	bar:    NodeId,
	/// `.gp-rbar`: the range bar.
	rbar:   NodeId,
	/// `.gp-refs`: the refs digest.
	refs:   NodeId,
	/// The digest's rows (under its filter).
	list:   NodeId,
	/// `.gp-page`: the branch page.
	page:   NodeId,
}

fn state(app: &Tern, id: u64) -> Option<&State> {
	super::view(app, id).map(|v| &v.graph.pages)
}

fn state_mut(app: &mut Tern, id: u64) -> Option<&mut State> {
	super::view_mut(app, id).map(|v| &mut v.graph.pages)
}

/// Whether git block `id` shows History's commits (not Refs, a branch
/// page or range mode's taps): what the graph's rows do on a tap.
pub fn ranging(app: &Tern, id: u64) -> bool {
	phone(app) && state(app, id).is_some_and(|s| s.range.is_some())
}

/// The phone shell is on.
const fn phone(app: &Tern) -> bool {
	crate::view::phone::on(app)
}

// ------------------------------------------------------------------ levels

/// What a stacked selection is called (`abaa79b`, `3 commits`).
fn sel_label(ids: &[Oid]) -> String {
	match ids {
		[one] => short(one).to_owned(),
		many => tr!("git.pages.count_commits", count = many.len()),
	}
}

/// The levels under git block `id`'s top page, root first: the segment,
/// the branch page under a selection, then the stacked selections. Empty at
/// a root.
pub fn levels(app: &Tern, id: u64) -> Vec<String> {
	let Some(repo) = super::repo(app, id) else {
		return Vec::new();
	};
	let s = state(app, id);
	let tab = s.map_or_default(|s| s.tab);
	let branch = s.and_then(|s| s.branch.as_ref());
	let paged = repo.sel != Selection::None || repo.open.is_some();
	if !paged && branch.is_none() {
		return Vec::new();
	}
	let mut out = vec![String::from(tab.label())];
	if paged {
		if let Some(b) = branch {
			out.push(b.full());
		}
		if let Some(s) = s {
			out.extend(s.stack.iter().map(|ids| sel_label(ids)));
		}
	}
	out
}

/// Goes up `levels` of git block `id`'s pages below an open file: the
/// selection (back to the one under it, else to the root or the branch
/// page), then the branch page.
pub fn pop(app: &mut Tern, id: u64, levels: usize) {
	for _ in 0..levels {
		let selected = super::repo(app, id).is_some_and(|r| r.sel != Selection::None);
		if selected {
			let under = state_mut(app, id).and_then(|s| s.stack.pop());
			super::with_repo(app, id, |repo, _| match &under {
				Some(ids) => select_ids(repo, ids),
				None => repo.clear_selection(),
			});
		} else if let Some(s) = state_mut(app, id).filter(|s| s.branch.is_some()) {
			s.branch = None;
		} else {
			break;
		}
	}
	app.render();
}

/// Selects `ids` (one commit, or a span of graph rows) in `repo`.
fn select_ids(repo: &mut stencil_git::repo::RepoSession, ids: &[Oid]) {
	match ids {
		[] => repo.clear_selection(),
		[one] if !repo.snap.commits.iter().any(|c| &c.id == one) => repo.inspect(one),
		[one] => repo.select_commit(one, false, false),
		[first, .., last] => {
			repo.select_commit(first, false, false);
			repo.select_commit(last, true, false);
		},
	}
}

/// Pushes the page of commit `commit` over git block `id`'s current one:
/// what shows now (a commit or range) stays under it, for Back.
pub fn push_commit(app: &mut Tern, id: u64, commit: &str) {
	let under = super::repo(app, id).and_then(|r| match &r.sel {
		Selection::Commits { ids, .. } => Some(ids.clone()),
		_ => None,
	});
	if let (Some(ids), Some(s)) = (under, state_mut(app, id)) {
		s.stack.push(ids);
	}
	super::with_repo(app, id, |repo, _| repo.jump(commit));
	app.render();
}

// -------------------------------------------------------------------- sync

/// What the header and the bar show.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Bar {
	tab:   Tab,
	/// Refs count.
	refs:  usize,
	/// Branch name (detached: the short SHA) and whether detached.
	head:  Option<(String, bool)>,
	/// Ahead / behind.
	ab:    (u32, u32),
	/// Running: fetch, pull, push.
	busy:  (bool, bool, bool),
	/// Range mode's picks.
	range: Option<Vec<Oid>>,
	/// The span the picks cover (newest first).
	span:  Vec<Oid>,
	/// A page covers the root.
	paged: bool,
}

/// Keeps git block `id`'s phone pages in step (from the toolbar's sync):
/// mounts them on the phone, removes them off it.
pub fn sync(app: &mut Tern, id: u64) {
	let on = phone(app);
	let mounted = state(app, id).is_some_and(|s| s.nodes.is_some());
	if !on {
		if mounted {
			unmount(app, id);
		}
		return;
	}
	if !mounted {
		mount(app, id);
	}
	sync_busy(app, id);
	sync_bar(app, id);
	sync_refs(app, id);
	sync_page(app, id);
}

/// Mounts git block `id`'s header, bar, refs digest and branch page.
fn mount(app: &mut Tern, id: u64) {
	let Some(regions) = super::view(app, id).map(|v| v.regions) else {
		return;
	};
	let ui = &mut app.ui;
	let top = ui!(ui, regions.toolbar =>
		<div class="gp-top">
			<div ref=seg class="gp-seg" role="tablist" aria-label={tr!("git.pages.repository")}>
				<span class="gp-thumb" aria-hidden="true"/>
				<button class="gp-tab" role="tab" data-tab="history" aria-selected="true"
					on:click={move |app: &mut Tern, _| set_tab(app, id, Tab::History)}>{tr!("git.pages.history")}</button>
				<button class="gp-tab" role="tab" data-tab="refs" aria-selected="false"
					on:click={move |app: &mut Tern, _| set_tab(app, id, Tab::Refs)}>
					{tr!("git.pages.refs")}<span ref=count class="gp-n"/>
				</button>
			</div>
			<button ref=select class="gp-select tp-press tp-btn" title={tr!("git.pages.select_a_range_of_commits")}
				on:click={move |app: &mut Tern, _| start_range(app, id, None)}>{tr!("git.pages.select")}</button>
			<div ref=rhead class="gp-rhead" hidden>
				<b class="gp-rn"/>
				<span class="gp-rspan"/>
				<button class="gp-cancel tp-press tp-btn"
					on:click={move |app: &mut Tern, _| end_range(app, id)}>{tr!("git.pages.cancel")}</button>
			</div>
		</div>
	);
	let bar = ui!(ui, regions.toolbar =>
		<div class="gp-bar" role="toolbar" aria-label={tr!("git.pages.sync")}>
			<button class="gp-b gp-branch tp-press tp-btn" title={tr!("git.pages.switch_branch")}
				on:click={move |app: &mut Tern, _| act(app, id, branch_switcher)}/>
			<button class="gp-b gp-pull tp-press tp-btn" title={tr!("git.pages.pull_hold_for_its_mode")}
				on:click={move |app: &mut Tern, _| act(app, id, |app, o| {
					app.session.repos.pull(&o.root, None);
					app.render();
				})}
				on:pointerdown={move |app: &mut Tern, ev| hold_pull(app, id, ev)}/>
			<button class="gp-b gp-push tp-press tp-btn" title={tr!("git.pages.push")}
				on:click={move |app: &mut Tern, _| act(app, id, |app, o| {
					super::run(app, o, Op::Push { force: false });
					app.render();
				})}/>
			<button class="gp-b gp-more tp-press tp-btn" aria-label={tr!("git.pages.repository_actions")} title={tr!("git.pages.repository_actions")}
				on:click={move |app: &mut Tern, _| act(app, id, actions_sheet)}><i:more/></button>
		</div>
	);
	let rbar = ui!(ui, regions.toolbar =>
		<div class="gp-rbar" role="toolbar" aria-label={tr!("git.pages.range")} hidden>
			<button class="gp-b gp-copy tp-press tp-btn"
				on:click={move |app: &mut Tern, _| copy_range(app, id)}><i:copy/>{tr!("git.pages.copy_range")}</button>
			<button class="gp-b gp-view tp-press tp-btn"
				on:click={move |app: &mut Tern, _| view_range(app, id)}><i:layers/><span class="gp-vl"/></button>
		</div>
	);
	let refs = ui!(ui, regions.graph =>
		<div class="gp-refs" role="region" aria-label={tr!("git.pages.refs")}>
			<label class="gp-filter">
				<i:search/>
				<input ref=input placeholder={tr!("git.pages.filter_branches_tags_stashes")} autocomplete="off" spellcheck="false"
					aria-label={tr!("git.pages.filter_refs")}/>
			</label>
			<div ref=list class="gp-list"/>
		</div>
	);
	ui.on(refs.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let text = app.ui.input_value(ev.target).to_owned();
		if let Some(s) = state_mut(app, id) {
			s.filter = text;
		}
		sync_refs(app, id);
	});
	let page =
		ui!(ui, regions.graph => <div class="gp-page" role="region" aria-label={tr!("git.pages.branch")}/>).root;
	let nodes = Nodes {
		top: top.root,
		seg: top.seg,
		count: top.count,
		select: top.select,
		rhead: top.rhead,
		bar: bar.root,
		rbar: rbar.root,
		refs: refs.root,
		list: refs.list,
		page,
	};
	app.ui.add_class(regions.root, "gp");
	if let Some(s) = state_mut(app, id) {
		s.nodes = Some(nodes);
		s.shown_bar = None;
		s.shown_refs = None;
		s.shown_page = None;
	}
}

/// Removes git block `id`'s phone pages (the window left the phone shell).
fn unmount(app: &mut Tern, id: u64) {
	let Some(nodes) = state_mut(app, id).and_then(|s| s.nodes.take()) else {
		return;
	};
	for node in [nodes.top, nodes.bar, nodes.rbar, nodes.refs, nodes.page] {
		app.ui.remove(node);
	}
	if let Some(root) = super::view(app, id).map(|v| v.regions.root) {
		for class in ["gp", "gp-refs-on", "gp-paged", "gp-ranging"] {
			app.ui.remove_class(root, class);
		}
	}
	if let Some(s) = state_mut(app, id) {
		s.range = None;
	}
}

/// Runs `f` with git block `id`'s repository, from that block.
fn act(app: &mut Tern, id: u64, f: impl FnOnce(&mut Tern, &Origin)) {
	if let Some(origin) = Origin::block(app, id) {
		f(app, &origin);
	}
}

/// Plays a success haptic as each sync operation of git block `id` lands.
fn sync_busy(app: &mut Tern, id: u64) {
	let now: Vec<u64> = super::repo(app, id).map_or_default(|r| {
		r.running
			.iter()
			.filter(|p| {
				matches!(
					r.pending_kind(p.ticket),
					Some(
						PendingKind::Fetch | PendingKind::Pull | PendingKind::Push | PendingKind::PushTag
					)
				)
			})
			.map(|p| p.ticket)
			.collect()
	});
	let Some(s) = state_mut(app, id) else {
		return;
	};
	let landed = s.busy.iter().any(|ticket| !now.contains(ticket));
	s.busy = now;
	if landed {
		touch::haptic(app, Haptic::Success);
	}
}

/// The span range mode's picks cover in git block `id`'s graph, newest
/// first.
fn span(app: &Tern, id: u64, picks: &[Oid]) -> Vec<Oid> {
	let Some(repo) = super::repo(app, id) else {
		return Vec::new();
	};
	let rows: Vec<usize> = picks
		.iter()
		.filter_map(|p| repo.snap.commits.iter().position(|c| &c.id == p))
		.collect();
	match (rows.iter().min(), rows.iter().max()) {
		(Some(&lo), Some(&hi)) => repo.snap.commits[lo..=hi]
			.iter()
			.map(|c| c.id.clone())
			.collect(),
		_ => Vec::new(),
	}
}

/// The commits git block `id`'s range mode marks (its span).
pub fn picked(app: &Tern, id: u64) -> Vec<Oid> {
	match state(app, id).and_then(|s| s.range.as_ref()) {
		Some(picks) => span(app, id, picks),
		None => Vec::new(),
	}
}

/// What git block `id`'s header and bar show now.
fn bar_model(app: &Tern, id: u64) -> Option<Bar> {
	let repo = super::repo(app, id)?;
	let s = state(app, id)?;
	let head = Some(match &repo.snap.head {
		Head::Branch { name, .. } => (name.clone(), false),
		Head::Detached { oid } => (short(oid).to_owned(), true),
	});
	let ab = repo
		.snap
		.branches
		.iter()
		.find(|b| b.current)
		.map_or_default(|b| (b.ahead, b.behind));
	let refs = repo
		.snap
		.branches
		.iter()
		.filter(|b| b.remote.is_none())
		.count()
		+ repo.snap.tags.len()
		+ repo.snap.stashes.len()
		+ repo.snap.remotes.len();
	let range = s.range.clone();
	let span = range.as_deref().map_or_default(|p| span(app, id, p));
	let paged = repo.sel != Selection::None || repo.open.is_some() || s.branch.is_some();
	Some(Bar {
		tab: s.tab,
		refs,
		head,
		ab,
		busy: super::toolbar::sync_running(repo),
		range,
		span,
		paged,
	})
}

/// How long range mode's slide-in lasts (ms; git-repo-phone.css
/// `gpRangeIn`).
const RANGE_IN_MS: f64 = 500.0;

/// Syncs git block `id`'s header and bar.
fn sync_bar(app: &mut Tern, id: u64) {
	let Some(next) = bar_model(app, id) else {
		return;
	};
	let Some(s) = state(app, id) else {
		return;
	};
	let (Some(n), true) = (s.nodes, s.shown_bar.as_ref() != Some(&next)) else {
		return;
	};
	let root = super::view(app, id).map(|v| v.regions.root);
	let ui = &mut app.ui;
	if let Some(root) = root {
		ui.toggle_class(root, "gp-refs-on", next.tab == Tab::Refs);
		ui.toggle_class(root, "gp-paged", next.paged);
		let entering = next.range.is_some() && !ui.has_class(root, "gp-ranging");
		ui.toggle_class(root, "gp-ranging", next.range.is_some());
		// Range mode slides the rows' content in once (git-repo-phone.css
		// `.gp-range-in`); rows mounted afterwards don't replay it.
		if entering {
			ui.add_class(root, "gp-range-in");
			ui.after(RANGE_IN_MS, move |app: &mut Tern| {
				if app.ui.contains(root) {
					app.ui.remove_class(root, "gp-range-in");
				}
			});
		}
	}
	ui.toggle_class(n.seg, "refs", next.tab == Tab::Refs);
	for tab in ui.children(n.seg).to_vec() {
		let Some(which) = ui
			.attr(tab, "data-tab")
			.and_then(|v| v.text().map(|t| t.into_owned()))
		else {
			continue;
		};
		let on = (which == "refs") == (next.tab == Tab::Refs);
		ui.set_attr(tab, "aria-selected", if on { "true" } else { "false" });
	}
	ui.set_text(n.count, &next.refs.to_string());
	ui.toggle_class(n.count, "gone", next.refs == 0);
	let ranging = next.range.is_some();
	ui.toggle_class(n.select, "gone", next.tab != Tab::History || ranging);
	ui.toggle_class(n.seg, "gone", ranging);
	ui.set_attr(n.rhead, "hidden", !ranging);
	ui.set_attr(n.rbar, "hidden", !ranging);
	ui.set_attr(n.bar, "hidden", ranging);
	if let Some(picks) = &next.range {
		let kids = ui.children(n.rhead).to_vec();
		let count = next.span.len();
		let label = match (picks.len(), count) {
			(0, _) => tr!("git.pages.tap_the_first_commit").into_owned(),
			(1, _) => tr!("git.pages.tap_the_last_commit").into_owned(),
			(_, n) => tr!("git.pages.n_selected", n = stencil_i18n::Arg::display(&n)),
		};
		if let [nn, sp, ..] = kids[..] {
			ui.set_text(nn, &label);
			let text = match next.span.as_slice() {
				[newest, .., oldest] => format!("{}..{}", short(oldest), short(newest)),
				[one] => short(one).to_owned(),
				[] => String::new(),
			};
			ui.set_text(sp, &text);
		}
		let kids = ui.children(n.rbar).to_vec();
		if let [copy, view, ..] = kids[..] {
			let ready = count > 1;
			ui.set_attr(copy, "disabled", count == 0);
			ui.set_attr(view, "disabled", !ready);
			if let Some(vl) = ui.children(view).last().copied() {
				ui.set_text(
					vl,
					&if ready {
						tr!("git.pages.view_count_commits", count = count)
					} else {
						tr!("git.pages.view_commits").into_owned()
					},
				);
			}
		}
	}
	// The bar: branch · Pull · Push · ⋯.
	let kids = ui.children(n.bar).to_vec();
	if let [branch, pull, push, ..] = kids[..] {
		ui.clear_children(branch);
		if let Some((name, detached)) = &next.head {
			ui!(ui, branch => <i:branch/>);
			ui!(ui, branch => <span class="nm">{name.clone()}</span>);
			ui.toggle_class(branch, "detached", *detached);
			if next.ab.0 > 0 {
				ui!(ui, branch => <span class="ab">{format!("↑{}", next.ab.0)}</span>);
			}
			ui.set_attr(
				branch,
				"aria-label",
				tr!("git.pages.branch_name_switch_branch", name = stencil_i18n::Arg::display(&name)),
			);
		}
		ui.clear_children(pull);
		ui!(ui, pull => <span class="gp-ic"><i:pull/></span>);
		ui!(ui, pull => <span class="lb">{tr!("git.pages.pull")}</span>);
		if next.ab.1 > 0 {
			ui!(ui, pull => <span class="gp-c">{next.ab.1.to_string()}</span>);
		}
		ui.toggle_class(pull, "busy", next.busy.1);
		ui.clear_children(push);
		ui!(ui, push => <span class="gp-ic"><i:push/></span>);
		ui!(ui, push => <span class="lb">{tr!("git.pages.push")}</span>);
		if next.ab.0 > 0 {
			ui!(ui, push => <span class="gp-c">{next.ab.0.to_string()}</span>);
		}
		ui.toggle_class(push, "busy", next.busy.2);
		ui.toggle_class(push, "primary", next.ab.0 > 0);
		ui.set_attr(push, "aria-label", tr!("git.pages.push_value_commits", value = next.ab.0));
	}
	if let Some(s) = state_mut(app, id) {
		s.shown_bar = Some(next);
	}
}

/// Switches git block `id` to `tab`.
fn set_tab(app: &mut Tern, id: u64, tab: Tab) {
	let Some(s) = state_mut(app, id) else {
		return;
	};
	if s.tab == tab {
		return;
	}
	s.tab = tab;
	s.range = None;
	touch::haptic(app, Haptic::Selection);
	app.render();
}

/// Long press on Pull: its mode menu.
fn hold_pull(app: &mut Tern, id: u64, ev: &mut Event) {
	if !(ev.button == PointerButton::Secondary
		|| (ev.button == PointerButton::Primary && ev.mods.secondary))
	{
		return;
	}
	ev.prevent();
	ev.stop();
	let Some(origin) = Origin::block(app, id) else {
		return;
	};
	let current = app.session.settings.git.pull_mode;
	let acts = PullMode::ALL
		.into_iter()
		.map(|mode| {
			let o = origin.clone();
			let icon = if mode == current {
				Icon::Check
			} else {
				Icon::Pull
			};
			Act::new(mode.label(), icon, move |app| {
				touch::haptic(app, Haptic::Selection);
				app.session.settings.git.pull_mode = mode;
				app.session.save_settings();
				app.session.repos.pull(&o.root, Some(mode));
				app.render();
			})
		})
		.collect();
	let rect = app.ui.rect(ev.current);
	touch::haptic(app, Haptic::Medium);
	menu(app, Anchor::Above(rect), None, vec![acts]);
}

// --------------------------------------------------------------- range mode

/// Enters range mode in git block `id`, `first` already picked (Select
/// range from here).
pub fn start_range(app: &mut Tern, id: u64, first: Option<Oid>) {
	let Some(s) = state_mut(app, id) else {
		return;
	};
	s.tab = Tab::History;
	s.range = Some(first.into_iter().collect());
	if super::repo(app, id).is_some_and(|r| r.sel != Selection::None) {
		super::with_repo(app, id, |repo, _| repo.clear_selection());
	}
	app.render();
}

/// Leaves range mode.
fn end_range(app: &mut Tern, id: u64) {
	if let Some(s) = state_mut(app, id) {
		s.range = None;
	}
	app.render();
}

/// A tap on commit `commit` in range mode: the first, then the last of the
/// span (a third tap starts over from it).
pub fn range_tap(app: &mut Tern, id: u64, commit: &str) {
	let Some(picks) = state_mut(app, id).and_then(|s| s.range.as_mut()) else {
		return;
	};
	if picks.len() >= 2 {
		picks.clear();
	}
	picks.push(commit.to_owned());
	let closed = picks.len() == 2;
	touch::haptic(
		app,
		if closed {
			Haptic::Light
		} else {
			Haptic::Selection
		},
	);
	app.render();
}

/// Copies the range (`oldest..newest`).
fn copy_range(app: &mut Tern, id: u64) {
	let span = picked(app, id);
	let text = match span.as_slice() {
		[newest, .., oldest] => format!("{oldest}..{newest}"),
		[one] => one.clone(),
		[] => return,
	};
	menus::copy(app, &text);
	touch::haptic(app, Haptic::Success);
}

/// Opens the range's page.
fn view_range(app: &mut Tern, id: u64) {
	let span = picked(app, id);
	if span.len() < 2 {
		return;
	}
	if let Some(s) = state_mut(app, id) {
		s.range = None;
		s.stack.clear();
	}
	super::with_repo(app, id, |repo, _| select_ids(repo, &span));
	app.render();
}

// --------------------------------------------------------------------- refs

/// One row of the refs digest.
#[derive(Clone, Debug, PartialEq, Eq)]
enum RefRow {
	/// A branch folder (its prefix, its branch count, folded).
	Folder(String, usize, bool),
	/// A local branch.
	Branch {
		name:     String,
		target:   Oid,
		current:  bool,
		upstream: Option<String>,
		ab:       (u32, u32),
		gone:     bool,
		nested:   bool,
	},
	/// A stash entry.
	Stash { index: usize, message: String, target: Oid, on: String },
	/// A tag (the newest is tinted).
	Tag { name: String, target: Oid, date: Option<i64>, newest: bool },
	/// A remote, with its branch count, folded.
	Remote { name: String, url: String, branches: usize, folded: bool },
	/// A remote's branch.
	RemoteBranch { remote: String, name: String, target: Oid },
	/// A linked worktree, or an ovnfs checkout (`checkout`).
	Worktree { name: String, path: String, checkout: bool },
}

/// One section of the digest.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RefSection {
	kind:   &'static str,
	title:  std::borrow::Cow<'static, str>,
	count:  usize,
	folded: bool,
	rows:   Vec<RefRow>,
}

/// What the digest shows.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RefsModel {
	sections: Vec<RefSection>,
	/// Kinds with nothing in them, folded into one line.
	empty:    Vec<std::borrow::Cow<'static, str>>,
	/// Filtering.
	filtered: bool,
}

/// The digest of git block `id`.
fn refs_model(app: &Tern, id: u64) -> Option<RefsModel> {
	let repo = super::repo(app, id)?;
	let s = state(app, id)?;
	let snap = &repo.snap;
	let q = s.filter.trim().to_lowercase();
	let hit = |t: &str| q.is_empty() || t.to_lowercase().contains(&q);
	let folded = |k: &str| s.folded.contains(k) && q.is_empty();
	let time_of = |oid: &str| snap.commits.iter().find(|c| c.id == oid).map(|c| c.time);
	let mut sections = Vec::new();
	let mut empty = Vec::new();

	// Branches, one level of folders.
	let local: Vec<_> = snap
		.branches
		.iter()
		.filter(|b| b.remote.is_none())
		.collect();
	let mut rows = Vec::new();
	let mut seen_folders = HashSet::default();
	for b in local.iter().filter(|b| hit(&b.name)) {
		let folder = b.name.split_once('/').map(|(f, _)| format!("{f}/"));
		if let Some(f) = &folder {
			if seen_folders.insert(f.clone()) {
				let n = local
					.iter()
					.filter(|o| o.name.starts_with(f.as_str()) && hit(&o.name))
					.count();
				rows.push(RefRow::Folder(f.clone(), n, folded(&format!("dir:{f}"))));
			}
			if folded(&format!("dir:{f}")) {
				continue;
			}
		}
		rows.push(RefRow::Branch {
			name:     b.name.clone(),
			target:   b.target.clone(),
			current:  b.current,
			upstream: b.upstream.clone(),
			ab:       (b.ahead, b.behind),
			gone:     b.gone,
			nested:   folder.is_some(),
		});
	}
	// Folders after the top-level branches, as the mock reads: current
	// first, then plain names, then folders.
	rows.sort_by_key(|r| match r {
		RefRow::Branch { current: true, .. } => (0, String::new()),
		RefRow::Branch { name, nested: false, .. } => (1, name.clone()),
		RefRow::Folder(f, ..) => (2, f.clone()),
		RefRow::Branch { name, .. } => (2, name.clone()),
		_ => (3, String::new()),
	});
	push_section(
		&mut sections,
		&mut empty,
		"branches",
		tr!("git.pages.branches"),
		local.len(),
		folded("sec:branches"),
		rows,
	);

	let rows = snap
		.stashes
		.iter()
		.filter(|st| hit(&st.message) || hit(&format!("stash@{{{}}}", st.index)))
		.map(|st| {
			let (on, message) = split_stash(&st.message);
			RefRow::Stash { index: st.index, message, target: st.target.clone(), on }
		})
		.collect();
	push_section(
		&mut sections,
		&mut empty,
		"stashes",
		tr!("git.pages.stashes"),
		snap.stashes.len(),
		folded("sec:stashes"),
		rows,
	);

	let mut tags: Vec<_> = snap.tags.iter().collect();
	tags.sort_by_key(|t| std::cmp::Reverse(time_of(&t.target).unwrap_or_default()));
	let rows = tags
		.iter()
		.enumerate()
		.filter(|(_, t)| hit(&t.name))
		.map(|(i, t)| RefRow::Tag {
			name:   t.name.clone(),
			target: t.target.clone(),
			date:   time_of(&t.target),
			newest: i == 0,
		})
		.collect();
	push_section(
		&mut sections,
		&mut empty,
		"tags",
		tr!("git.pages.tags"),
		snap.tags.len(),
		folded("sec:tags"),
		rows,
	);

	let mut rows = Vec::new();
	for r in &snap.remotes {
		let branches: Vec<_> = snap
			.branches
			.iter()
			.filter(|b| b.remote.as_deref() == Some(r.name.as_str()) && b.name != "HEAD")
			.collect();
		let any = hit(&r.name) || branches.iter().any(|b| hit(&b.name));
		if !any {
			continue;
		}
		let shut = !s.folded.contains(&format!("open:{}", r.name)) && q.is_empty();
		rows.push(RefRow::Remote {
			name:     r.name.clone(),
			url:      r.url.clone(),
			branches: branches.len(),
			folded:   shut,
		});
		if !shut {
			rows.extend(
				branches
					.iter()
					.filter(|b| hit(&b.name) || hit(&r.name))
					.map(|b| RefRow::RemoteBranch {
						remote: r.name.clone(),
						name:   b.name.clone(),
						target: b.target.clone(),
					}),
			);
		}
	}
	push_section(
		&mut sections,
		&mut empty,
		"remotes",
		tr!("git.pages.remotes"),
		snap.remotes.len(),
		folded("sec:remotes"),
		rows,
	);

	let rows = snap
		.worktrees
		.iter()
		.filter(|w| hit(&w.name))
		.map(|w| RefRow::Worktree {
			name:     w.name.clone(),
			path:     w.path.display().to_string(),
			checkout: w.kind == WorktreeKind::Checkout,
		})
		.collect();
	push_section(
		&mut sections,
		&mut empty,
		"worktrees",
		tr!("git.pages.worktrees"),
		snap.worktrees.len(),
		false,
		rows,
	);
	if snap.submodules.is_empty() {
		empty.push(tr!("git.pages.empty_submodules"));
	}
	Some(RefsModel { sections, empty, filtered: !q.is_empty() })
}

/// Adds a section, or names its kind among the empty ones.
fn push_section(
	sections: &mut Vec<RefSection>,
	empty: &mut Vec<std::borrow::Cow<'static, str>>,
	kind: &'static str,
	title: impl Into<std::borrow::Cow<'static, str>>,
	count: usize,
	folded: bool,
	rows: Vec<RefRow>,
) {
	if count == 0 {
		empty.push(match kind {
			"branches" => tr!("git.pages.empty_branches"),
			"stashes" => tr!("git.pages.empty_stashes"),
			"tags" => tr!("git.pages.empty_tags"),
			"remotes" => tr!("git.pages.empty_remotes"),
			"worktrees" => tr!("git.pages.empty_worktrees"),
			_ => kind.into(),
		});
		return;
	}
	sections.push(RefSection { kind, title: title.into(), count, folded, rows });
}

/// A stash message's branch and text: `On main: Try fuzzy matching` →
/// (`main`, `Try fuzzy matching`); `WIP on main: abaa79b Explain…` keeps
/// the subject.
fn split_stash(message: &str) -> (String, String) {
	let rest = message
		.strip_prefix("WIP on ")
		.or_else(|| message.strip_prefix("On "));
	match rest.and_then(|r| r.split_once(": ")) {
		Some((branch, text)) => (branch.to_owned(), text.to_owned()),
		None => (String::new(), message.to_owned()),
	}
}

/// Rebuilds git block `id`'s refs digest when it changed.
fn sync_refs(app: &mut Tern, id: u64) {
	let Some(next) = refs_model(app, id) else {
		return;
	};
	let Some(s) = state(app, id) else {
		return;
	};
	let (Some(n), true) = (s.nodes, s.shown_refs.as_ref() != Some(&next)) else {
		return;
	};
	app.ui.clear_children(n.list);
	for sec in &next.sections {
		if next.filtered && sec.rows.is_empty() {
			continue;
		}
		mount_section(app, id, n.list, sec);
	}
	if !next.empty.is_empty() && !next.filtered {
		let line = tr!("git.pages.no_value", value = next.empty.join(" · "));
		ui!(&mut app.ui, n.list => <div class="gp-none">{line}</div>);
	}
	if let Some(s) = state_mut(app, id) {
		s.shown_refs = Some(next);
	}
}

/// Mounts one section of the digest.
fn mount_section(app: &mut Tern, id: u64, list: NodeId, sec: &RefSection) {
	let kind = sec.kind;
	let ui = &mut app.ui;
	let r = ui!(ui, list =>
		<section class="gp-sec" data-kind={kind}>
			<header class="gp-sh">
				<button ref=head class="gp-shb tp-press" aria-expanded={if sec.folded { "false" } else { "true" }}
					on:click={move |app: &mut Tern, _| fold(app, id, &format!("sec:{kind}"))}>
					<span class="gp-tw"><i:chev/></span>
					<span class="t">{sec.title.as_ref()}</span>
					<span class="gp-n">{sec.count.to_string()}</span>
				</button>
			</header>
			<div ref=card class="gp-card"/>
		</section>
	);
	ui.toggle_class(r.root, "folded", sec.folded);
	let add = match kind {
		"branches" => Some((tr!("git.pages.new_branch"), Form::CreateBranch { at: None })),
		"stashes" => Some((tr!("git.pages.stash_changes"), Form::Stash)),
		"tags" => {
			Some((tr!("git.pages.new_tag_at_head"), Form::CreateTag { at: String::from("HEAD") }))
		},
		"remotes" => Some((tr!("git.pages.add_remote"), Form::AddRemote)),
		_ => None,
	};
	if let Some((label, form)) = add {
		let header = ui.parent(r.head).unwrap_or(r.root);
		let b = ui!(ui, header =>
			<button class="gp-add tp-press tp-btn" aria-label={label.clone()} title={label}><i:plus/></button>
		)
		.root;
		ui.on(b, EventKind::Click, move |app: &mut Tern, _| {
			let form = match &form {
				Form::CreateTag { .. } => {
					let head = super::repo(app, id).and_then(|r| r.snap.head.oid().map(str::to_owned));
					match head {
						Some(at) => Form::CreateTag { at },
						None => return,
					}
				},
				other => other.clone(),
			};
			act(app, id, |app, o| super::dialog::open(app, o, form));
		});
	}
	if sec.folded {
		return;
	}
	for row in &sec.rows {
		mount_ref_row(app, id, r.card, row);
	}
}

/// Folds or unfolds `key` (a section, a branch folder, a remote).
fn fold(app: &mut Tern, id: u64, key: &str) {
	if let Some(s) = state_mut(app, id)
		&& !s.folded.remove(key)
	{
		s.folded.insert(key.to_owned());
	}
	sync_refs(app, id);
}

/// A name with its folders dim and its leaf strong.
fn leaf_name(ui: &mut stencil_ui::Ui<Tern>, parent: NodeId, name: &str) {
	match name.rsplit_once('/') {
		Some((dir, leaf)) => {
			ui!(ui, parent => <span class="dim">{format!("{dir}/")}</span>);
			ui!(ui, parent => <span class="lf">{leaf.to_owned()}</span>);
		},
		None => {
			ui!(ui, parent => <span class="lf">{name.to_owned()}</span>);
		},
	}
}

/// Whether a pointer down is a long press (a touch's long press arrives as
/// a secondary press) or a right click.
fn is_hold(ev: &Event) -> bool {
	ev.button == PointerButton::Secondary
		|| (ev.button == PointerButton::Primary && ev.mods.secondary)
}

/// Mounts one row of the digest into `card`.
fn mount_ref_row(app: &mut Tern, id: u64, card: NodeId, row: &RefRow) {
	let ui = &mut app.ui;
	match row {
		RefRow::Folder(prefix, n, folded) => {
			let key = format!("dir:{prefix}");
			let el = ui!(ui, card =>
				<button class="gp-row gp-dir tp-press" aria-expanded={if *folded { "false" } else { "true" }}>
					<span class="gp-tw"><i:chev/></span>
					<span class="gp-ri"><i:folder/></span>
					<span class="gp-nm">{prefix.clone()}</span>
					<span class="gp-n">{n.to_string()}</span>
				</button>
			)
			.root;
			ui.toggle_class(el, "folded", *folded);
			ui.on(el, EventKind::Click, move |app: &mut Tern, _| fold(app, id, &key));
		},
		RefRow::Branch { name, target, current, upstream, ab, gone, nested } => {
			let r = ui!(ui, card =>
				<button class="gp-row gp-brow tp-press">
					<span ref=ic class="gp-ri"/>
					<span class="gp-two">
						<span ref=nm class="gp-nm"/>
						<span ref=sub class="gp-sub"/>
					</span>
				</button>
			);
			ui.toggle_class(r.root, "cur", *current);
			ui.toggle_class(r.root, "nested", *nested);
			if *current {
				ui!(ui, r.ic => <i:check/>);
			} else {
				ui!(ui, r.ic => <i:branch/>);
			}
			leaf_name(ui, r.nm, name);
			let track = match (upstream, gone) {
				(_, true) => tr!("git.pages.upstream_gone").into_owned(),
				(Some(u), false) => tr!("git.pages.tracks_u", u = stencil_i18n::Arg::display(&u)),
				(None, false) => tr!("git.pages.local").into_owned(),
			};
			ui.set_text(r.sub, &format!("{} · {track}", short(target)));
			if *ab != (0, 0) {
				let mut t = String::new();
				if ab.0 > 0 {
					let _ = write!(t, "↑{}", ab.0);
				}
				if ab.1 > 0 {
					if !t.is_empty() {
						t.push(' ');
					}
					let _ = write!(t, "↓{}", ab.1);
				}
				ui!(ui, r.root => <span class="gp-ab">{t}</span>);
			}
			ui!(ui, r.root => <span class="gp-chev"><i:chev-r/></span>);
			let b = BranchRef::local(name);
			wire_branch(app, id, r.root, b);
		},
		RefRow::Stash { index, message, target, on } => {
			let index = *index;
			let stash = format!("stash@{{{index}}}");
			let sub = if on.is_empty() {
				stash
			} else {
				tr!("git.pages.stash_on_branch", stash = stash, branch = on)
			};
			let r = ui!(ui, card =>
				<div class="gp-row gp-stash tp-press" role="button" tabindex="0">
					<span class="gp-ri ok"><i:stash/></span>
					<span class="gp-two">
						<span class="gp-nm">{message.clone()}</span>
						<span class="gp-sub">{sub}</span>
					</span>
					<button ref=pop class="gp-mini tp-press tp-btn" title={tr!("git.pages.apply_and_drop_this_stash")}>{tr!("git.pages.pop")}</button>
					<span class="gp-chev"><i:chev-r/></span>
				</div>
			);
			ui.on(r.pop, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
				ev.stop();
				act(app, id, |app, o| super::run(app, o, Op::StashPop(index)));
				touch::haptic(app, Haptic::Success);
				app.render();
			});
			let t = target.clone();
			ui.on(r.root, EventKind::Click, move |app: &mut Tern, _| {
				super::with_repo(app, id, |repo, _| repo.inspect(&t));
				app.render();
			});
			ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
				if is_hold(ev) {
					ev.prevent();
					ev.stop();
					let groups = stash_actions(app, id, index);
					touch::haptic(app, Haptic::Medium);
					menu(app, Anchor::Point(Vec2::new(ev.x, ev.y)), None, groups);
				}
			});
		},
		RefRow::Tag { name, target, date, newest } => {
			let r = ui!(ui, card =>
				<button class="gp-row gp-tag tp-press">
					<span ref=chip class="gp-chip tg"><i:tag/>{name.clone()}</span>
					<span ref=sub class="gp-sub"/>
					<span class="gp-chev"><i:chev-r/></span>
				</button>
			);
			ui.toggle_class(r.chip, "new", *newest);
			let when = date.map(|d| format!(" · {}", fmt::short_date(d, fmt::now())));
			let latest = if *newest {
				tr!("git.pages.latest")
			} else {
				"".into()
			};
			ui.set_text(r.sub, &format!("{}{latest}{}", short(target), when.unwrap_or_default()));
			let t = target.clone();
			ui.on(r.root, EventKind::Click, move |app: &mut Tern, _| {
				super::with_repo(app, id, |repo, _| repo.jump(&t));
				app.render();
			});
			let n = name.clone();
			ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
				if is_hold(ev) {
					ev.prevent();
					ev.stop();
					let groups = tag_actions(app, id, &n);
					touch::haptic(app, Haptic::Medium);
					menu(app, Anchor::Point(Vec2::new(ev.x, ev.y)), None, groups);
				}
			});
		},
		RefRow::Remote { name, url, branches, folded } => {
			let key = format!("open:{name}");
			let r = ui!(ui, card =>
				<button class="gp-row gp-remote tp-press" aria-expanded={if *folded { "false" } else { "true" }}>
					<span class="gp-chip rm"><i:globe/>{name.clone()}</span>
					<span class="gp-sub">{format!("{} · {}", short_url(url), tr!("git.pages.count_plural_one_branch_other_branches", count = *branches))}</span>
					<span class="gp-tw"><i:chev/></span>
				</button>
			);
			ui.toggle_class(r.root, "folded", *folded);
			ui.on(r.root, EventKind::Click, move |app: &mut Tern, _| fold(app, id, &key));
		},
		RefRow::RemoteBranch { remote, name, target } => {
			let r = ui!(ui, card =>
				<button class="gp-row gp-brow nested tp-press">
					<span class="gp-ri"><i:globe/></span>
					<span class="gp-two">
						<span ref=nm class="gp-nm"/>
						<span class="gp-sub">{short(target).to_owned()}</span>
					</span>
					<span class="gp-chev"><i:chev-r/></span>
				</button>
			);
			if !name.starts_with(&format!("{remote}/")) {
				ui!(ui, r.nm => <span class="dim">{format!("{remote}/")}</span>);
			}
			leaf_name(ui, r.nm, name);
			let b = BranchRef { name: name.clone(), remote: Some(remote.clone()) };
			wire_branch(app, id, r.root, b);
		},
		RefRow::Worktree { name, path, checkout } => {
			let icon = if *checkout {
				super::ref_label::CHECKOUT
			} else {
				Icon::Layers
			};
			ui!(ui, card =>
				<div class="gp-row gp-wt">
					<span class="gp-ri">{icon}</span>
					<span class="gp-two">
						<span class="gp-nm">{name.clone()}</span>
						<span class="gp-sub">{path.clone()}</span>
					</span>
				</div>
			);
		},
	}
}

/// `github.com/owner/repo` for a remote URL.
fn short_url(url: &str) -> String {
	let s = url
		.trim_end_matches(".git")
		.trim_start_matches("https://")
		.trim_start_matches("http://")
		.trim_start_matches("ssh://")
		.trim_start_matches("git@");
	s.replacen(':', "/", 1)
}

/// A branch row: a tap pushes its page, a long press opens its actions.
fn wire_branch(app: &mut Tern, id: u64, row: NodeId, b: BranchRef) {
	let tap = b.clone();
	app.ui
		.on(row, EventKind::Click, move |app: &mut Tern, _| open_branch(app, id, tap.clone()));
	app.ui
		.on(row, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
			if is_hold(ev) {
				ev.prevent();
				ev.stop();
				let groups = branch_actions(app, id, &b);
				touch::haptic(app, Haptic::Medium);
				menu(app, Anchor::Point(Vec2::new(ev.x, ev.y)), None, groups);
			}
		});
}

// -------------------------------------------------------------- branch page

/// What the branch page shows.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PageModel {
	branch:   BranchRef,
	/// It is checked out.
	current:  bool,
	/// Its upstream, or None (local only).
	upstream: Option<String>,
	/// The checked-out branch's name.
	head:     String,
	/// Its tip.
	tip:      Option<Oid>,
	/// Commits only on it (graph order).
	here:     Vec<Commit>,
	/// Commits only on the checked-out branch.
	there:    Vec<Commit>,
	/// Where the two meet.
	base:     Option<Oid>,
	/// Its newest commit's time.
	last:     Option<i64>,
}

/// Most commits each side of the branch page lists.
const PAGE_ROWS: usize = 50;

/// Pushes branch `b`'s page in git block `id`.
pub fn open_branch(app: &mut Tern, id: u64, b: BranchRef) {
	if let Some(s) = state_mut(app, id) {
		s.branch = Some(b);
		s.tab = Tab::Refs;
	}
	if super::repo(app, id).is_some_and(|r| r.sel != Selection::None) {
		super::with_repo(app, id, |repo, _| repo.clear_selection());
	}
	if let Some(page) = state(app, id).and_then(|s| s.nodes).map(|n| n.page) {
		app.ui.scroll_to(page, 0.0, 0.0, ScrollBehavior::Instant);
	}
	app.render();
}

/// The rows reachable from `tip` among `commits` (by `index` of id).
fn reach(commits: &[Commit], index: &HashMap<&str, usize>, tip: &str) -> HashSet<usize> {
	let mut seen = HashSet::default();
	let mut todo: Vec<usize> = index.get(tip).copied().into_iter().collect();
	while let Some(i) = todo.pop() {
		if !seen.insert(i) {
			continue;
		}
		for p in &commits[i].parents {
			if let Some(&j) = index.get(p.as_str()) {
				todo.push(j);
			}
		}
	}
	seen
}

/// The branch page of git block `id`, while one shows.
fn page_model(app: &Tern, id: u64) -> Option<PageModel> {
	let b = state(app, id)?.branch.clone()?;
	let repo = super::repo(app, id)?;
	let snap = &repo.snap;
	let found = snap
		.branches
		.iter()
		.find(|x| x.name == b.name && x.remote == b.remote)?;
	let head = snap.head.branch().unwrap_or("HEAD").to_owned();
	let commits = &snap.commits;
	let index: HashMap<&str, usize> = commits
		.iter()
		.enumerate()
		.map(|(i, c)| (c.id.as_str(), i))
		.collect();
	let mine = reach(commits, &index, &found.target);
	let theirs = snap
		.head
		.oid()
		.map_or_default(|h| reach(commits, &index, h));
	let pick = |a: &HashSet<usize>, b: &HashSet<usize>| {
		let mut rows: Vec<usize> = a.difference(b).copied().collect();
		rows.sort_unstable();
		rows
			.into_iter()
			.take(PAGE_ROWS)
			.map(|i| commits[i].clone())
			.collect::<Vec<_>>()
	};
	let base = mine
		.intersection(&theirs)
		.min()
		.map(|&i| commits[i].id.clone());
	Some(PageModel {
		current: found.current,
		upstream: found.upstream.clone(),
		head,
		tip: Some(found.target.clone()),
		here: pick(&mine, &theirs),
		there: pick(&theirs, &mine),
		base,
		last: index.get(found.target.as_str()).map(|&i| commits[i].time),
		branch: b,
	})
}

/// Rebuilds git block `id`'s branch page when it changed.
fn sync_page(app: &mut Tern, id: u64) {
	let next = page_model(app, id);
	let Some(s) = state(app, id) else {
		return;
	};
	let Some(n) = s.nodes else {
		return;
	};
	if s.branch.is_some() && next.is_none() {
		// The branch is gone (deleted, renamed): back to Refs.
		if let Some(s) = state_mut(app, id) {
			s.branch = None;
			s.shown_page = None;
		}
		clear_page(app, n.page);
		return;
	}
	if s.shown_page == next {
		return;
	}
	clear_page(app, n.page);
	if let Some(m) = &next {
		mount_page(app, id, n.page, m);
	}
	if let Some(s) = state_mut(app, id) {
		s.shown_page = next;
	}
}

/// Empties the branch page `page` and removes its pill.
fn clear_page(app: &mut Tern, page: NodeId) {
	app.ui.clear_children(page);
	if let Some(host) = app.ui.parent(page) {
		for pill in app.ui.children(host).to_vec() {
			if app.ui.has_class(pill, "gp-bpill") {
				app.ui.remove(pill);
			}
		}
	}
}

/// Mounts branch page `m` into `page`.
fn mount_page(app: &mut Tern, id: u64, page: NodeId, m: &PageModel) {
	let full = m.branch.full();
	let now = fmt::now();
	let state_chip = match (&m.branch.remote, m.current, &m.upstream) {
		(Some(_), ..) => tr!("git.pages.remote").into_owned(),
		(None, true, _) => tr!("git.pages.checked_out").into_owned(),
		(None, false, Some(u)) => tr!("git.pages.tracks_u", u = stencil_i18n::Arg::display(&u)),
		(None, false, None) => tr!("git.pages.local_only").into_owned(),
	};
	let ui = &mut app.ui;
	let r = ui!(ui, page =>
		<div class="gp-pbody">
			<div class="gp-chips">
				<span class="gp-chip br"><i:branch/>{full.clone()}</span>
				<span class="gp-chip st">{state_chip}</span>
			</div>
			<h1 ref=title class="gp-title"/>
			<p ref=lead class="gp-lead"/>
			<div ref=lists/>
		</div>
	);
	leaf_name(ui, r.title, &full);
	if let Some(base) = &m.base {
		ui!(ui, r.lead => <span>{tr!("git.pages.branched_from")}</span>);
		let b = ui!(ui, r.lead => <button class="gp-shalink">{short(base).to_owned()}</button>).root;
		let to = base.clone();
		ui.on(b, EventKind::Click, move |app: &mut Tern, _| push_commit(app, id, &to));
	}
	if let Some(t) = m.last {
		let sep = if m.base.is_some() { " · " } else { "" };
		ui!(ui, r.lead => <span>{tr!("git.pages.sep_last_commit_value", sep = sep, value = fmt::short_date(t, now))}</span>);
	}
	if !m.current {
		page_list(
			app,
			id,
			r.lists,
			&tr!("git.pages.only_on_full", full = stencil_i18n::Arg::display(&full)),
			&m.here,
		);
		page_list(app, id, r.lists, &tr!("git.pages.only_on_value", value = &m.head), &m.there);
	}
	let ui = &mut app.ui;
	let shared = ui!(ui, r.lists =>
		<section class="gp-psec">
			<h3 class="gp-ph">{tr!("git.pages.shared_history")}</h3>
			<button ref=show class="gp-prow tp-press">
				<span class="gp-ri"><i:layers/></span>
				<span class="gp-two">
					<span class="gp-nm">{tr!("git.pages.show_in_history")}</span>
					<span class="gp-sub">{m.tip.as_deref().map_or_default(|t| tr!("git.pages.tip_value", value = short(t)))}</span>
				</span>
				<span class="gp-chev"><i:chev-r/></span>
			</button>
		</section>
	);
	let tip = m.tip.clone();
	ui.on(shared.show, EventKind::Click, move |app: &mut Tern, _| {
		if let Some(s) = state_mut(app, id) {
			s.branch = None;
			s.tab = Tab::History;
		}
		if let Some(tip) = &tip {
			super::with_repo(app, id, |repo, _| {
				repo.jump(tip);
				repo.clear_selection();
			});
		}
		app.render();
	});
	// The pill: Checkout · Merge into <head> · ⋯.
	// The pill floats over the page from the graph's region, clear of its
	// scroll.
	let host = ui.parent(page).unwrap_or(page);
	let pill =
		ui!(ui, host => <div class="gp-pill gp-bpill gp-tools" role="toolbar" aria-label={tr!("git.pages.full_actions", full = stencil_i18n::Arg::display(&full))}/>)
			.root;
	if !m.current {
		let (b1, b2, into) = (m.branch.clone(), m.branch.clone(), m.head.clone());
		ui!(ui, pill =>
			<button class="gp-b gp-prim tp-press tp-btn"
				on:click={move |app: &mut Tern, _| checkout(app, id, &b1.full())}><i:check/><span>{tr!("git.pages.checkout")}</span></button>
		);
		ui!(ui, pill =>
			<button class="gp-b tp-press tp-btn"
				on:click={move |app: &mut Tern, _| {
					act(app, id, |app, o| {
						let text = tr!("git.pages.merged_value_into_into", value = b2.full(), into = stencil_i18n::Arg::display(&into));
						super::run_undoable(app, o, Op::Merge(b2.full()), text);
					});
					touch::haptic(app, Haptic::Success);
					app.render();
				}}><i:merge/><span>{tr!("git.pages.merge_into_value", value = &m.head)}</span></button>
		);
	}
	let b3 = m.branch.clone();
	ui!(ui, pill =>
		<button class="gp-b gp-dots tp-press tp-btn" aria-label={tr!("git.pages.more_for_full", full = stencil_i18n::Arg::display(&full))} title={tr!("git.pages.more")}
			on:click={move |app: &mut Tern, ev| {
				let rect = app.ui.rect(ev.current);
				let groups = branch_actions(app, id, &b3);
				menu(app, Anchor::Above(rect), None, groups);
			}}><i:more/></button>
	);
}

/// A titled list of commit rows on the branch page (none: no section).
fn page_list(app: &mut Tern, id: u64, parent: NodeId, title: &str, commits: &[Commit]) {
	let ui = &mut app.ui;
	let r = ui!(ui, parent =>
		<section class="gp-psec">
			<h3 class="gp-ph">{title.to_owned()}<span class="gp-n">{commits.len().to_string()}</span></h3>
			<div ref=list class="gp-plist"/>
		</section>
	);
	if commits.is_empty() {
		ui!(ui, r.list => <div class="gp-pnone">{tr!("git.pages.nothing")}</div>);
	}
	for c in commits {
		commit_row(app, id, r.list, c);
	}
}

/// A commit row on a page: author disc, subject, `sha · author · date`; a
/// tap pushes its page.
pub fn commit_row(app: &mut Tern, id: u64, parent: NodeId, c: &Commit) -> NodeId {
	let now = fmt::now();
	let ui = &mut app.ui;
	let r = ui!(ui, parent =>
		<button class="gp-prow gp-crow tp-press" title={c.subject.clone()}>
			<span ref=av class="gp-av"/>
			<span class="gp-two">
				<span class="gp-nm">{c.subject.clone()}</span>
				<span class="gp-sub">{format!("{} · {} · {}", short(&c.id), c.author, fmt::short_date(c.time, now))}</span>
			</span>
			<span class="gp-chev"><i:chev-r/></span>
		</button>
	);
	super::avatar::mount(app, r.av, &c.author, &c.email, "md");
	let to = c.id.clone();
	app.ui
		.on(r.root, EventKind::Click, move |app: &mut Tern, _| push_commit(app, id, &to));
	r.root
}

/// Checks out `name` (a branch, or a remote branch: git makes the local
/// one), with a success haptic.
fn checkout(app: &mut Tern, id: u64, name: &str) {
	let name = name.to_owned();
	act(app, id, |app, o| super::run(app, o, Op::Checkout(name)));
	touch::haptic(app, Haptic::Success);
	app.render();
}

// -------------------------------------------------------------------- menus

/// One action of a phone menu.
pub struct Act {
	/// Its label (names its target: “Reset main here”).
	label:  String,
	/// Its icon.
	icon:   Icon,
	/// A dim note at its end (a SHA, a mode).
	note:   Option<String>,
	/// The destructive tone.
	bad:    bool,
	/// Dimmed, with why.
	off:    Option<String>,
	/// What it does.
	run:    Option<Run>,
	/// Choices it unfolds into in place (Reset's modes).
	unfold: Vec<Self>,
}

impl Act {
	/// An action labeled `label` doing `f`.
	pub fn new(label: impl Into<String>, icon: Icon, f: impl Fn(&mut Tern) + 'static) -> Self {
		Self {
			label: label.into(),
			icon,
			note: None,
			bad: false,
			off: None,
			run: Some(Rc::new(f)),
			unfold: Vec::new(),
		}
	}

	/// An action unfolding into `choices`.
	pub fn unfold(label: impl Into<String>, icon: Icon, choices: Vec<Self>) -> Self {
		Self {
			label: label.into(),
			icon,
			note: None,
			bad: false,
			off: None,
			run: None,
			unfold: choices,
		}
	}

	/// A note at its end.
	#[must_use]
	pub fn note(mut self, note: impl Into<String>) -> Self {
		self.note = Some(note.into());
		self
	}

	/// The destructive tone.
	#[must_use]
	pub const fn bad(mut self) -> Self {
		self.bad = true;
		self
	}

	/// Dimmed when `why` is `Some`.
	#[must_use]
	pub fn off(mut self, why: Option<String>) -> Self {
		self.off = why;
		self
	}
}

/// Where a menu opens.
#[derive(Clone, Copy, Debug)]
pub enum Anchor {
	/// Under a peek card at the top of the screen.
	Peek,
	/// Above (or under, without room) the control at this rect, its trailing
	/// edges aligned.
	Above(gfx::Rect),
	/// By a finger at this point.
	Point(Vec2),
}

/// Closes an open menu or confirm sheet; returns whether one was open.
pub fn close_layer(app: &mut Tern) -> bool {
	let open = app.ui.query_all(".gp-layer").unwrap_or_default();
	let any = !open.is_empty();
	for node in open {
		app.ui.remove(node);
	}
	any
}

/// A card a menu shows over its actions (a commit's peek), built into the
/// menu's stack.
pub type Card = Box<dyn FnOnce(&mut Tern, NodeId)>;

/// Opens a phone menu of `groups` (hairline gaps between them) at
/// `anchor`, `card` (a peek) above it; a press outside closes it.
pub fn menu(app: &mut Tern, anchor: Anchor, card: Option<Card>, groups: Vec<Vec<Act>>) {
	close_layer(app);
	crate::view::menus::close(app);
	let body = app.ui.body();
	let ui = &mut app.ui;
	let r = ui!(ui, body =>
		<div class="gp-layer gp-mlayer">
			<div class="gp-dim" on:click={|app: &mut Tern, _| { close_layer(app); }}/>
			<div ref=stack class="gp-stack"/>
		</div>
	);
	if let Some(card) = card {
		card(app, r.stack);
	}
	let ui = &mut app.ui;
	let menu = ui!(ui, r.stack => <div class="gp-menu" role="menu"/>).root;
	for group in groups {
		if group.is_empty() {
			continue;
		}
		let g = ui!(&mut app.ui, menu => <div class="gp-mg" role="group"/>).root;
		for a in group {
			mount_act(app, g, a);
		}
	}
	place_menu(app, r.root, r.stack, anchor);
	if let Some(first) = stencil_kit::focus::focusables(&mut app.ui, menu).first() {
		app.ui.focus(*first);
	}
	app.ui
		.on(r.root, EventKind::KeyDown, |app: &mut Tern, ev: &mut Event| {
			if ev.key == Some(stencil_ui::Key::Escape) {
				ev.prevent();
				close_layer(app);
			}
		});
}

/// Mounts action `a` into menu group `g`.
fn mount_act(app: &mut Tern, g: NodeId, a: Act) {
	let ui = &mut app.ui;
	let el = ui!(ui, g => <button class="gp-mi tp-press" role="menuitem"/>).root;
	stencil_kit::decorative_icon(ui, a.icon, el);
	ui!(ui, el => <span class="lb">{a.label.clone()}</span>);
	if let Some(note) = &a.note {
		ui!(ui, el => <span class="nt">{note.clone()}</span>);
	}
	ui.toggle_class(el, "bad", a.bad);
	if let Some(why) = &a.off {
		ui.set_attr(el, "disabled", true);
		ui.set_attr(el, "title", why.clone());
		return;
	}
	if !a.unfold.is_empty() {
		ui!(ui, el => <span class="gp-tw"><i:chev-r/></span>);
		ui.set_attr(el, "aria-expanded", "false");
		let sub = ui!(ui, g => <div class="gp-unfold"><div ref=inner class="gp-ui"/></div>);
		for choice in a.unfold {
			mount_act(app, sub.inner, choice);
		}
		app.ui.on(el, EventKind::Click, move |app: &mut Tern, _| {
			let open = !app.ui.has_class(sub.root, "open");
			app.ui.toggle_class(sub.root, "open", open);
			app.ui.toggle_class(el, "open", open);
			app.ui
				.set_attr(el, "aria-expanded", if open { "true" } else { "false" });
			touch::haptic(app, Haptic::Selection);
		});
		return;
	}
	if let Some(f) = a.run {
		app.ui.on(el, EventKind::Click, move |app: &mut Tern, _| {
			close_layer(app);
			f(app);
		});
	}
}

/// Positions a menu's stack for `anchor`: anchored by the edge nearest the
/// control or finger, so it needs no measuring before its first layout.
fn place_menu(app: &mut Tern, layer: NodeId, stack: NodeId, anchor: Anchor) {
	use stencil_ui::css::Property as P;
	let (vw, vh) = (app.ui.viewport.w, app.ui.viewport.h);
	let edge = 12.0;
	let width = (vw - 2.0 * edge).min(300.0);
	let style = |app: &mut Tern, side: P, v: f32| {
		app.ui.style(stack).set(side, v);
	};
	match anchor {
		Anchor::Peek => {
			app.ui.add_class(layer, "peeking");
		},
		Anchor::Above(r) => {
			style(app, P::Right, (vw - (r.x + r.w)).max(edge));
			if r.y > vh / 2.0 {
				style(app, P::Bottom, vh - r.y + 8.0);
			} else {
				style(app, P::Top, r.y + r.h + 8.0);
			}
		},
		Anchor::Point(p) => {
			style(app, P::Left, (p.x - width / 2.0).clamp(edge, (vw - width - edge).max(edge)));
			if p.y > vh / 2.0 {
				style(app, P::Bottom, vh - p.y + 12.0);
			} else {
				style(app, P::Top, p.y + 12.0);
			}
		},
	}
}

/// The actions on branch `b` of git block `id` (its long press, its
/// page's ⋯): check out, merge, rebase, fast-forward; make, rename, copy;
/// delete.
pub fn branch_actions(app: &Tern, id: u64, b: &BranchRef) -> Vec<Vec<Act>> {
	let Some(origin) = Origin::block(app, id) else {
		return Vec::new();
	};
	branch_actions_for(app, &origin, b, Some(id))
}

/// [`branch_actions`] for `origin`'s repository from any surface (the
/// Files pane's Branches page): `block` is the git block whose branch page
/// a delete closes, if any.
pub fn branch_actions_for(
	app: &Tern,
	origin: &Origin,
	b: &BranchRef,
	block: Option<u64>,
) -> Vec<Vec<Act>> {
	let Some(repo) = app.session.repos.get(&origin.root) else {
		return Vec::new();
	};
	let snap = &repo.snap;
	let head = snap.head.branch().unwrap_or("HEAD").to_owned();
	let full = b.full();
	let found = snap
		.branches
		.iter()
		.find(|x| x.name == b.name && x.remote == b.remote);
	let current = found.is_some_and(|x| x.current) && b.remote.is_none();
	let tip = found.map(|x| x.target.clone());
	let run = |op: Op| {
		let o = origin.clone();
		move |app: &mut Tern| {
			super::run(app, &o, op.clone());
			touch::haptic(app, Haptic::Success);
			app.render();
		}
	};
	let mut first = Vec::new();
	if !current {
		first.push(Act::new(tr!("git.pages.checkout"), Icon::Check, run(Op::Checkout(full.clone()))));
		first.push(Act::new(
			tr!("git.pages.merge_into_head", head = stencil_i18n::Arg::display(&head)),
			Icon::Merge,
			merge(origin, &full, &head),
		));
	}
	let mut second = Vec::new();
	if !current {
		second.push(Act::new(
			tr!("git.pages.rebase_head_onto_it", head = stencil_i18n::Arg::display(&head)),
			Icon::Rebase,
			run(Op::Rebase(full.clone())),
		));
		// Fast-forward only when the checked-out branch is an ancestor.
		let behind_only = snap.head.oid().is_some_and(|h| {
			tip.as_deref().is_some_and(|t| {
				let index: HashMap<&str, usize> = snap
					.commits
					.iter()
					.enumerate()
					.map(|(i, c)| (c.id.as_str(), i))
					.collect();
				reach(&snap.commits, &index, t).contains(&index.get(h).copied().unwrap_or(usize::MAX))
			})
		});
		let why = (!behind_only).then(|| {
			tr!(
				"git.pages.head_has_commits_full_doesn_t",
				head = stencil_i18n::Arg::display(&head),
				full = stencil_i18n::Arg::display(&full)
			)
		});
		second.push(
			Act::new(
				tr!("git.pages.fast_forward_head_to_it", head = stencil_i18n::Arg::display(&head)),
				Icon::Push,
				run(Op::FastForward(full.clone())),
			)
			.off(why),
		);
	}
	{
		let (o, at) = (origin.clone(), tip);
		second.push(Act::new(tr!("git.pages.create_branch_here"), Icon::Branch, move |app| {
			super::dialog::open(app, &o, Form::CreateBranch { at: at.clone() });
		}));
	}
	if b.remote.is_none() {
		let (o, n) = (origin.clone(), b.name.clone());
		second.push(Act::new(tr!("git.pages.rename"), Icon::Pen, move |app| {
			super::dialog::open(app, &o, Form::RenameBranch { name: n.clone() });
		}));
	}
	{
		let f = full;
		second
			.push(Act::new(tr!("git.pages.copy_name"), Icon::Copy, move |app| menus::copy(app, &f)));
	}
	let mut third = Vec::new();
	if b.remote.is_none() && !current {
		let (o, n) = (origin.clone(), b.name.clone());
		third.push(
			Act::new(tr!("git.pages.delete_branch"), Icon::Trash, move |app| {
				let op = Op::DeleteBranches(vec![n.clone()]);
				super::run_undoable(
					app,
					&o,
					op,
					tr!("git.pages.deleted_n", n = stencil_i18n::Arg::display(&n)),
				);
				if let Some(id) = block
					&& let Some(s) = state_mut(app, id)
					&& s
						.branch
						.as_ref()
						.is_some_and(|b| b.remote.is_none() && b.name == n)
				{
					s.branch = None;
				}
				touch::haptic(app, Haptic::Success);
				app.render();
			})
			.bad(),
		);
	} else if let Some(r) = &b.remote {
		let (o, r, n) = (origin.clone(), r.clone(), b.name.clone());
		third.push(
			Act::new(
				tr!("git.pages.delete_on_r", r = stencil_i18n::Arg::display(&r)),
				Icon::Trash,
				move |app| {
					let op = Op::DeleteRemoteBranch { remote: r.clone(), name: n.clone() };
					confirm(app, Confirm {
						title:  tr!(
							"git.pages.delete_r_n",
							r = stencil_i18n::Arg::display(&r),
							n = stencil_i18n::Arg::display(&n)
						),
						body:   tr!(
							"git.pages.runs_git_push_r_delete_n",
							r = stencil_i18n::Arg::display(&r),
							n = stencil_i18n::Arg::display(&n)
						),
						lines:  Vec::new(),
						action: tr!(
							"git.pages.delete_r_n_2",
							r = stencil_i18n::Arg::display(&r),
							n = stencil_i18n::Arg::display(&n)
						),
						op:     (o.clone(), op),
						safer:  None,
					});
				},
			)
			.bad(),
		);
	}
	vec![first, second, third]
}

/// Merges `rev` into `head` in `origin`'s repository, offering Undo once it
/// lands.
fn merge(origin: &Origin, rev: &str, head: &str) -> impl Fn(&mut Tern) + 'static {
	let (o, rev, text) = (
		origin.clone(),
		rev.to_owned(),
		tr!(
			"git.pages.merged_rev_into_head",
			rev = stencil_i18n::Arg::display(&rev),
			head = stencil_i18n::Arg::display(&head)
		),
	);
	move |app: &mut Tern| {
		super::run_undoable(app, &o, Op::Merge(rev.clone()), text.clone());
		touch::haptic(app, Haptic::Success);
		app.render();
	}
}

/// The actions on tag `name`.
fn tag_actions(app: &Tern, id: u64, name: &str) -> Vec<Vec<Act>> {
	let Some(origin) = Origin::block(app, id) else {
		return Vec::new();
	};
	let remotes: Vec<String> = super::repo(app, id)
		.map_or_default(|r| r.snap.remotes.iter().map(|r| r.name.clone()).collect());
	let run = |op: Op| {
		let o = origin.clone();
		move |app: &mut Tern| {
			super::run(app, &o, op.clone());
			touch::haptic(app, Haptic::Success);
			app.render();
		}
	};
	let n = name.to_owned();
	let head = super::repo(app, id)
		.and_then(|r| r.snap.head.branch().map(str::to_owned))
		.unwrap_or_else(|| String::from("HEAD"));
	let mut first = vec![
		Act::new(tr!("git.pages.checkout"), Icon::Tag, run(Op::CheckoutDetached(n.clone()))),
		Act::new(tr!("git.pages.merge_into_current_branch"), Icon::Merge, merge(&origin, &n, &head)),
	];
	for r in remotes {
		first.push(Act::new(
			tr!("git.pages.push_to_r", r = stencil_i18n::Arg::display(&r)),
			Icon::Push,
			run(Op::PushTag { remote: r, name: n.clone() }),
		));
	}
	let copy = n.clone();
	vec![first, vec![
		Act::new(tr!("git.pages.copy_name"), Icon::Copy, move |app| menus::copy(app, &copy)),
		Act::new(tr!("git.pages.delete_tag"), Icon::Trash, run(Op::DeleteTag(n))).bad(),
	]]
}

/// The actions on stash `index`.
fn stash_actions(app: &Tern, id: u64, index: usize) -> Vec<Vec<Act>> {
	let Some(origin) = Origin::block(app, id) else {
		return Vec::new();
	};
	let run = |op: Op| {
		let o = origin.clone();
		move |app: &mut Tern| {
			super::run(app, &o, op.clone());
			touch::haptic(app, Haptic::Success);
			app.render();
		}
	};
	vec![
		vec![
			Act::new(tr!("git.pages.apply"), Icon::Download, run(Op::StashApply(index))),
			Act::new(tr!("git.pages.pop"), Icon::Rewind, run(Op::StashPop(index))),
		],
		vec![
			Act::new(tr!("git.pages.drop"), Icon::Trash, move |app| drop_stash(app, id, index)).bad(),
		],
	]
}

/// The commit actions of commit `commit` in git block `id`, grouped: make
/// refs, rewrite, copy and share.
pub fn commit_actions(app: &Tern, id: u64, commit: &str) -> Vec<Vec<Act>> {
	let (Some(origin), Some(repo)) = (Origin::block(app, id), super::repo(app, id)) else {
		return Vec::new();
	};
	let is_head = repo.snap.head.oid() == Some(commit);
	let branch = repo.snap.head.branch().unwrap_or("HEAD").to_owned();
	let c = commit.to_owned();
	let run = |op: Op| {
		let o = origin.clone();
		move |app: &mut Tern| {
			super::run(app, &o, op.clone());
			touch::haptic(app, Haptic::Success);
			app.render();
		}
	};
	let open = |form: Form| {
		let o = origin.clone();
		move |app: &mut Tern| super::dialog::open(app, &o, form.clone())
	};
	let make = vec![
		Act::new(
			tr!("git.pages.checkout_this_commit"),
			Icon::Commit,
			run(Op::CheckoutDetached(c.clone())),
		)
		.off(is_head.then(|| tr!("git.pages.it_is_checked_out").into_owned())),
		Act::new(
			tr!("git.pages.create_branch_here"),
			Icon::Branch,
			open(Form::CreateBranch { at: Some(c.clone()) }),
		),
		Act::new(
			tr!("git.pages.create_tag_here"),
			Icon::Tag,
			open(Form::CreateTag { at: c.clone() }),
		),
	];
	let mut rewrite = Vec::new();
	if is_head {
		let o = origin.clone();
		rewrite.push(Act::new(tr!("git.pages.edit_message"), Icon::Pen, move |app| {
			let detail = app
				.session
				.repos
				.get(&o.root)
				.and_then(|r| r.detail.clone());
			let (summary, body) = detail.map_or_default(|d| (d.subject.clone(), d.body.clone()));
			super::dialog::open(app, &o, Form::EditMessage { summary, body });
		}));
	}
	rewrite.push(Act::new(
		tr!("git.pages.cherry_pick"),
		Icon::Cherry,
		run(Op::CherryPick(c.clone())),
	));
	rewrite.push(Act::new(tr!("git.pages.revert_commit"), Icon::Revert, run(Op::Revert(c.clone()))));
	let hard = c.clone();
	rewrite.push(Act::unfold(
		tr!("git.pages.reset_branch_here", branch = stencil_i18n::Arg::display(&branch)),
		Icon::Rewind,
		vec![
			Act::new(
				tr!("git.pages.keep_all_changes"),
				Icon::Check,
				run(Op::Reset { to: c.clone(), mode: ResetMode::Soft }),
			)
			.note("soft"),
			Act::new(
				tr!("git.pages.keep_working_copy"),
				Icon::File,
				run(Op::Reset { to: c.clone(), mode: ResetMode::Mixed }),
			)
			.note("mixed"),
			Act::new(tr!("git.pages.discard_all_changes"), Icon::Trash, move |app| {
				reset_hard(app, id, &hard);
			})
			.note("hard")
			.bad(),
		],
	));
	let share = vec![
		{
			let c = c.clone();
			Act::new(tr!("git.pages.select_range_from_here"), Icon::Check, move |app| {
				start_range(app, id, Some(c.clone()));
			})
		},
		{
			let c = c.clone();
			Act::new(tr!("git.pages.copy_sha"), Icon::Hash, move |app| {
				menus::copy(app, &c);
				touch::haptic(app, Haptic::Success);
			})
			.note(short(commit).to_owned())
		},
		Act::new(
			tr!("git.pages.save_as_patch"),
			Icon::Download,
			open(Form::SavePatch { id: c.clone() }),
		),
		{
			let o = origin.clone();
			Act::new(tr!("git.pages.explain_with_ai"), Icon::Sparkle, move |app| {
				app.session
					.repos
					.with(&o.root, |repo, _| repo.select_commit(&c, false, false));
				app.session.repos.ask_ai_commit(&o.root);
				app.render();
			})
		},
	];
	vec![make, rewrite, share]
}

// ----------------------------------------------------------------- confirms

/// A line of a confirm's scope: a file and what happens to it.
#[derive(Clone, Debug)]
pub struct ScopeLine {
	/// Status letter (`M`, `A`, `D`, `?`).
	pub letter: &'static str,
	/// Its path.
	pub path:   String,
	/// Lines added and removed.
	pub stat:   Option<(u32, u32)>,
	/// Its state, dim after it (`staged`, `untracked`).
	pub note:   Option<std::borrow::Cow<'static, str>>,
}

/// What a destructive confirm asks.
pub struct Confirm {
	/// The question, naming the target.
	pub title:  String,
	/// The consequence, in a sentence or two.
	pub body:   String,
	/// The exact scope.
	pub lines:  Vec<ScopeLine>,
	/// The red action, named in full.
	pub action: String,
	/// What it runs.
	pub op:     (Origin, Op),
	/// The safer neighbor: its label and what it runs.
	pub safer:  Option<(String, Op)>,
}

/// Opens a destructive confirm as a bottom action sheet: the question, its
/// consequence and scope, the red action, the safer choice under it and
/// Cancel apart (a warning haptic as it rises).
pub fn confirm(app: &mut Tern, c: Confirm) {
	close_layer(app);
	crate::view::menus::close(app);
	let body = app.ui.body();
	let Confirm { title, body: text, lines, action, op, safer } = c;
	let ui = &mut app.ui;
	let r = ui!(ui, body =>
		<div class="gp-layer gp-confirm" role="alertdialog" aria-label={title.clone()}>
			<div class="gp-dim" on:click={|app: &mut Tern, _| { close_layer(app); }}/>
			<div class="gp-sheet">
				<div class="gp-cgroup">
					<div class="gp-cq">
						<h2 class="gp-ct">{title}</h2>
						<p class="gp-cb">{text}</p>
						<div ref=scope class="gp-scope"/>
					</div>
					<button ref=go class="gp-ca bad tp-press">{action}</button>
					<div ref=alt/>
				</div>
				<button ref=cancel class="gp-ca gp-cancelb tp-press"
					on:click={|app: &mut Tern, _| { close_layer(app); }}>{tr!("git.pages.cancel")}</button>
			</div>
		</div>
	);
	if lines.is_empty() {
		ui.remove(r.scope);
	}
	for l in &lines {
		let row = ui!(ui, r.scope =>
			<div class="gp-sl">
				<span class="gp-st">{l.letter}</span>
				<span class="p">{l.path.clone()}</span>
			</div>
		)
		.root;
		ui.toggle_class(row, l.letter, true);
		if let Some((a, d)) = l.stat {
			if a > 0 {
				ui!(ui, row => <span class="add">{format!("+{a}")}</span>);
			}
			if d > 0 {
				ui!(ui, row => <span class="del">{format!("−{d}")}</span>);
			}
		}
		if let Some(note) = l.note.as_deref() {
			ui!(ui, row => <span class="nt">{note}</span>);
		}
	}
	let (o, run) = op.clone();
	ui.on(r.go, EventKind::Click, move |app: &mut Tern, _| {
		close_layer(app);
		super::run(app, &o, run.clone());
		touch::haptic(app, Haptic::Success);
		app.render();
	});
	match safer {
		Some((label, run)) => {
			let b = ui!(ui, r.alt => <button class="gp-ca tp-press">{label}</button>).root;
			let o = op.0;
			ui.on(b, EventKind::Click, move |app: &mut Tern, _| {
				close_layer(app);
				super::run(app, &o, run.clone());
				touch::haptic(app, Haptic::Success);
				app.render();
			});
		},
		None => ui.remove(r.alt),
	}
	app.ui.focus(r.cancel);
	app.ui
		.on(r.root, EventKind::KeyDown, |app: &mut Tern, ev: &mut Event| {
			if ev.key == Some(stencil_ui::Key::Escape) {
				ev.prevent();
				close_layer(app);
			}
		});
	touch::haptic(app, Haptic::Warning);
}

/// The working tree's changes a hard reset deletes, as scope lines.
fn working_lines(repo: &stencil_git::repo::RepoSession) -> Vec<ScopeLine> {
	repo
		.snap
		.working
		.files
		.iter()
		.map(|f| {
			let change = f.unstaged.or(f.staged);
			let untracked = f.staged.is_none()
				&& f
					.unstaged
					.is_some_and(|c| c == stencil_git::model::Change::Added);
			let stat = match (f.staged_stat, f.unstaged_stat) {
				(Some(a), Some(b)) => Some((a.0 + b.0, a.1 + b.1)),
				(a, b) => a.or(b),
			};
			ScopeLine {
				letter: change.map_or("M", |c| c.marker()),
				path: f.path.clone(),
				stat,
				note: if untracked {
					Some(tr!("git.pages.untracked"))
				} else if f.staged.is_some() && f.unstaged.is_none() {
					Some(tr!("git.pages.staged"))
				} else {
					None
				},
			}
		})
		.collect()
}

/// Confirms a hard reset of the checked-out branch to `to`, listing what it
/// deletes, with Reset, keep my changes beside it.
pub fn reset_hard(app: &mut Tern, id: u64, to: &str) {
	let (Some(origin), Some(repo)) = (Origin::block(app, id), super::repo(app, id)) else {
		return;
	};
	let branch = repo.snap.head.branch().unwrap_or("HEAD").to_owned();
	let lines = working_lines(repo);
	let index = |c: &str| repo.snap.commits.iter().position(|x| x.id == c);
	let back = match (repo.snap.head.oid().and_then(index), index(to)) {
		(Some(h), Some(t)) if t > h => Some(t - h),
		_ => None,
	};
	let moves = back.map_or_else(
		|| {
			tr!(
				"git.pages.branch_moves_to_value",
				branch = stencil_i18n::Arg::display(&branch),
				value = short(to)
			)
		},
		|n| {
			tr!(
				"git.pages.branch_moves_back_count_undo_can",
				branch = stencil_i18n::Arg::display(&branch),
				count = n
			)
		},
	);
	let (title, body, action) = if lines.is_empty() {
		(
			tr!(
				"git.pages.reset_branch_to_value",
				branch = stencil_i18n::Arg::display(&branch),
				value = short(to)
			),
			moves,
			tr!(
				"git.pages.reset_branch_to_value_2",
				branch = stencil_i18n::Arg::display(&branch),
				value = short(to)
			),
		)
	} else {
		(
			tr!(
				"git.pages.reset_branch_to_value_and_discard",
				branch = stencil_i18n::Arg::display(&branch),
				value = short(to)
			),
			tr!("git.pages.moves_these_uncommitted_changes_are_deleted", moves = &moves),
			tr!("git.pages.discard_count_and_reset", count = lines.len()),
		)
	};
	confirm(app, Confirm {
		title,
		body,
		lines,
		action,
		op: (origin, Op::Reset { to: to.to_owned(), mode: ResetMode::Hard }),
		safer: Some((tr!("git.pages.reset_keep_my_changes").into_owned(), Op::Reset {
			to:   to.to_owned(),
			mode: ResetMode::Mixed,
		})),
	});
}

/// Confirms dropping stash `index`, naming its message and files, with Pop
/// as the safer choice.
pub fn drop_stash(app: &mut Tern, id: u64, index: usize) {
	let (Some(origin), Some(repo)) = (Origin::block(app, id), super::repo(app, id)) else {
		return;
	};
	let Some(stash) = repo.snap.stashes.iter().find(|s| s.index == index) else {
		return;
	};
	let (on, message) = split_stash(&stash.message);
	let lines = repo
		.detail
		.as_ref()
		.filter(|d| d.id == stash.target)
		.map_or_default(|d| {
			d.files
				.iter()
				.map(|f| ScopeLine {
					letter: f.change.marker(),
					path:   f.path.clone(),
					stat:   Some((f.adds, f.dels)),
					note:   None,
				})
				.collect()
		});
	let on = if on.is_empty() {
		String::new()
	} else {
		tr!("git.pages.stashed_on_on", on = stencil_i18n::Arg::display(&on))
	};
	confirm(app, Confirm {
		title: tr!("git.pages.drop_stash_2", stash = format!("stash@{{{index}}}")),
		body: tr!(
			"git.pages.message_on_dropping_deletes_it_for",
			message = stencil_i18n::Arg::display(&message),
			on = stencil_i18n::Arg::display(&on)
		),
		lines,
		action: tr!("git.pages.drop_stash", stash = format!("stash@{{{index}}}")),
		op: (origin, Op::StashDrop(index)),
		safer: Some((tr!("git.pages.apply_then_drop_pop").into_owned(), Op::StashPop(index))),
	});
}

/// What a sheet row does when tapped.
type Run = Rc<dyn Fn(&mut Tern)>;

// ------------------------------------------------------------------- sheets

/// The branch switcher (the bar's branch, a sheet at Medium).
///
/// One field finds or creates a branch (a name with no match offers “Create …
/// from main”); a tap selects a row (a selection tick), and the white primary
/// names what it will do (“Checkout lanes”). New branch in its foot opens
/// the form. Done or a swipe down closes it.
pub fn branch_switcher(app: &mut Tern, origin: &Origin) {
	let Some(repo) = app.session.repos.get(&origin.root) else {
		return;
	};
	let head = repo.snap.head.branch().unwrap_or("HEAD").to_owned();
	let ab = repo
		.snap
		.branches
		.iter()
		.find(|b| b.current)
		.map_or_default(|b| (b.ahead, b.behind));
	let mut sub = tr!(
		"git.pages.value_on_head",
		value = &repo.snap.name,
		head = stencil_i18n::Arg::display(&head)
	);
	if ab.0 > 0 {
		let _ = write!(sub, " ↑{}", ab.0);
	}
	let origin = origin.clone();
	phone_sheet::open(
		app,
		Spec::new(tr!("git.pages.branches"))
			.sub(sub)
			.at(Detent::Medium)
			.class("gp-bsheet"),
		move |app, parts| {
			let ui = &mut app.ui;
			let r = ui!(ui, parts.page =>
				<div class="gp-bs">
					<label class="gp-filter">
						<i:search/>
						<input ref=input placeholder={tr!("git.pages.find_or_create_a_branch")} autocomplete="off"
							spellcheck="false" aria-label={tr!("git.pages.find_or_create_a_branch")}/>
					</label>
					<div ref=list class="gp-bslist" role="listbox" aria-label={tr!("git.pages.branches")}/>
				</div>
			);
			let foot = parts.foot;
			let quiet = ui!(ui, foot =>
				<button class="gp-bsnew tp-press tp-btn"><i:plus/>{tr!("git.pages.new_branch")}</button>
			)
			.root;
			let go = phone_sheet::primary(ui, foot, &tr!("git.pages.checkout"), |_| {});
			let picked: Rc<std::cell::RefCell<Option<String>>> = Rc::default();
			{
				let o = origin.clone();
				app.ui
					.on(quiet, EventKind::Click, move |app: &mut Tern, _| {
						phone_sheet::close(app);
						super::dialog::open(app, &o, Form::CreateBranch { at: None });
					});
			}
			{
				let (o, picked) = (origin.clone(), Rc::clone(&picked));
				app.ui.on(go, EventKind::Click, move |app: &mut Tern, _| {
					let Some(name) = picked.borrow().clone() else {
						return;
					};
					phone_sheet::close(app);
					super::run(app, &o, Op::Checkout(name));
					touch::haptic(app, Haptic::Success);
					app.render();
				});
			}
			let list = r.list;
			let input = r.input;
			fill_switcher(app, &origin, list, go, &picked, "");
			let (o, picked2) = (origin.clone(), Rc::clone(&picked));
			app.ui
				.on(input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
					let q = app.ui.input_value(ev.target).to_owned();
					fill_switcher(app, &o, list, go, &picked2, &q);
				});
		},
	);
}

/// A switcher group: its title and its rows (label, branch, current, note).
type BranchGroup = (String, Vec<(String, String, bool, String)>);

/// Fills the branch switcher's `list` for query `q`: local branches, then
/// each remote's; a name nothing matches offers to create it.
fn fill_switcher(
	app: &mut Tern,
	origin: &Origin,
	list: NodeId,
	go: NodeId,
	picked: &Rc<std::cell::RefCell<Option<String>>>,
	q: &str,
) {
	let Some(repo) = app.session.repos.get(&origin.root) else {
		return;
	};
	let ql = q.trim().to_lowercase();
	let hit = |n: &str| ql.is_empty() || n.to_lowercase().contains(&ql);
	let head = repo.snap.head.branch().unwrap_or("HEAD").to_owned();
	let mut groups: Vec<BranchGroup> = Vec::new();
	let local: Vec<_> = repo
		.snap
		.branches
		.iter()
		.filter(|b| b.remote.is_none() && hit(&b.name))
		.map(|b| {
			let note = match (b.ahead, b.behind, &b.upstream) {
				(0, 0, Some(_)) => tr!("git.pages.synced").into_owned(),
				(a, d, Some(_)) => format!("↑{a} ↓{d}"),
				(_, _, None) => tr!("git.pages.local").into_owned(),
			};
			(b.name.clone(), b.name.clone(), b.current, note)
		})
		.collect();
	groups.push((tr!("git.pages.local_2").into_owned(), local));
	for r in &repo.snap.remotes {
		let rows: Vec<_> = repo
			.snap
			.branches
			.iter()
			.filter(|b| b.remote.as_deref() == Some(r.name.as_str()) && b.name != "HEAD")
			.map(|b| {
				let full = if b.name.starts_with(&format!("{}/", r.name)) {
					b.name.clone()
				} else {
					format!("{}/{}", r.name, b.name)
				};
				(full, String::new(), false, String::new())
			})
			.filter(|row| hit(&row.0))
			.collect();
		groups.push((r.name.clone(), rows));
	}
	let exact = repo.snap.branches.iter().any(|b| b.name == q.trim());
	let ui = &mut app.ui;
	ui.clear_children(list);
	let create = q.trim().replace(' ', "-");
	if !create.is_empty() && !exact && super::dialog::ref_name_error(&create).is_none() {
		let b = ui!(ui, list =>
			<button class="gp-bsrow gp-bscreate tp-press"><i:plus/>
				<span class="gp-nm">{tr!("git.pages.create_create_from_head", create = stencil_i18n::Arg::display(&create), head = stencil_i18n::Arg::display(&head))}</span></button>
		)
		.root;
		let (o, name) = (origin.clone(), create);
		ui.on(b, EventKind::Click, move |app: &mut Tern, _| {
			phone_sheet::close(app);
			super::run(app, &o, Op::CreateBranch { name: name.clone(), at: None });
			super::run(app, &o, Op::Checkout(name.clone()));
			touch::haptic(app, Haptic::Success);
			app.render();
		});
	}
	for (title, rows) in groups {
		if rows.is_empty() {
			continue;
		}
		ui!(ui, list => <h3 class="gp-bsh">{title}<span class="gp-n">{rows.len().to_string()}</span></h3>);
		for (full, leaf, current, note) in rows {
			let row = ui!(ui, list =>
				<button class="gp-bsrow tp-press" role="option" aria-selected="false">
					<span class="gp-ri"/>
					<span ref=nm class="gp-nm"/>
					<span class="gp-sub">{note}</span>
				</button>
			);
			let icon = ui.children(row.root)[0];
			if current {
				ui!(ui, icon => <i:check/>);
				ui.add_class(row.root, "cur");
			} else if !leaf.is_empty() {
				ui!(ui, icon => <i:branch/>);
			} else {
				ui!(ui, icon => <i:globe/>);
			}
			leaf_name(ui, row.nm, &full);
			if current {
				continue;
			}
			let (picked, name) = (Rc::clone(picked), full.clone());
			ui.on(row.root, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
				for n in app.ui.query_all(".gp-bsrow.sel").unwrap_or_default() {
					app.ui.remove_class(n, "sel");
					app.ui.set_attr(n, "aria-selected", "false");
				}
				app.ui.add_class(ev.current, "sel");
				app.ui.set_attr(ev.current, "aria-selected", "true");
				*picked.borrow_mut() = Some(name.clone());
				let leaf = name.rsplit('/').next().unwrap_or(&name).to_owned();
				app.ui.set_text(
					go,
					&tr!("git.pages.checkout_leaf", leaf = stencil_i18n::Arg::display(&leaf)),
				);
				app.ui.remove_attr(go, "disabled");
				app.ui.add_class(go, "on");
				touch::haptic(app, Haptic::Selection);
			});
		}
	}
	let ui = &mut app.ui;
	if picked.borrow().is_none() {
		ui.set_attr(go, "disabled", true);
	}
}

/// The repository's actions (the bar's ⋯, a sheet at Large): Fetch all,
/// New branch, Stash and a named Undo as tiles; the pull strategy as a
/// four-way segment; then tag, remote, LFS, a terminal here, clone or
/// create, and Force push with lease in red, which confirms naming what it
/// overwrites.
fn actions_sheet(app: &mut Tern, origin: &Origin) {
	let Some(repo) = app.session.repos.get(&origin.root) else {
		return;
	};
	let snap = &repo.snap;
	let head = snap.head.branch().unwrap_or("HEAD").to_owned();
	let ab = snap
		.branches
		.iter()
		.find(|b| b.current)
		.map_or_default(|b| (b.ahead, b.behind));
	let upstream = snap
		.branches
		.iter()
		.find(|b| b.current)
		.and_then(|b| b.upstream.clone());
	let sub = tr!(
		"git.pages.value_head_value3_ahead_value4_behind",
		value = &snap.name,
		head = stencil_i18n::Arg::display(&head),
		value3 = ab.0,
		value4 = ab.1
	);
	let remotes = snap.remotes.len();
	let dirty = snap.working.files.len();
	let undo = repo
		.undo
		.last()
		.map(|r| r.undo_label().trim_start_matches("Undid ").to_owned());
	let head_oid = snap.head.oid().map(str::to_owned);
	let origin = origin.clone();
	phone_sheet::open(
		app,
		Spec::new(tr!("git.pages.repository_actions"))
			.sub(sub)
			.class("gp-asheet")
			.at(Detent::Medium),
		move |app, parts| {
			let page = parts.page;
			let tiles = phone_sheet::tiles(&mut app.ui, page);
			let o = origin.clone();
			phone_sheet::Tile::new(tr!("git.pages.fetch_all"), Icon::Fetch)
				.meta(tr!("git.pages.count_plural_one_remote_other_remotes", count = remotes))
				.on_click(move |app| {
					phone_sheet::close(app);
					app.session.repos.fetch(&o.root);
					app.render();
				})
				.mount(&mut app.ui, tiles);
			let o = origin.clone();
			phone_sheet::Tile::new(tr!("git.pages.new_branch_2"), Icon::Branch)
				.meta(tr!("git.pages.from_head", head = stencil_i18n::Arg::display(&head)))
				.on_click(move |app| {
					phone_sheet::close(app);
					super::dialog::open(app, &o, Form::CreateBranch { at: None });
				})
				.mount(&mut app.ui, tiles);
			let o = origin.clone();
			phone_sheet::Tile::new(tr!("git.pages.stash"), Icon::Stash)
				.meta(tr!("git.pages.count_plural_one_changed_file_other", count = dirty))
				.disabled(dirty == 0)
				.on_click(move |app| {
					phone_sheet::close(app);
					super::dialog::open(app, &o, Form::Stash);
				})
				.mount(&mut app.ui, tiles);
			let o = origin.clone();
			phone_sheet::Tile::new(tr!("git.pages.undo"), Icon::Undo)
				.meta(
					undo
						.clone()
						.unwrap_or_else(|| tr!("git.pages.nothing_to_undo").into_owned()),
				)
				.disabled(undo.is_none())
				.on_click(move |app| {
					phone_sheet::close(app);
					super::toolbar::undo(app, &o);
					touch::haptic(app, Haptic::Success);
				})
				.mount(&mut app.ui, tiles);
			// The pull strategy.
			phone_sheet::section(&mut app.ui, page, &tr!("git.pages.pull_integration_strategy"));
			let current = app.session.settings.git.pull_mode;
			let seg = ui!(&mut app.ui, page =>
				<div class="gp-pseg" role="radiogroup" aria-label={tr!("git.pages.pull_integration_strategy")}/>
			)
			.root;
			for mode in PullMode::ALL {
				let label = match mode {
					PullMode::FetchAll => tr!("git.pages.fetch_only"),
					PullMode::FastForward => tr!("git.pages.fast_fwd"),
					PullMode::FastForwardOnly => tr!("git.pages.ff_only"),
					PullMode::Rebase => tr!("git.pages.rebase"),
				};
				let on = mode == current;
				let b = ui!(&mut app.ui, seg =>
					<button class="gp-pm tp-press" role="radio" aria-checked={if on { "true" } else { "false" }}
						title={mode.label()}>{label}</button>
				)
				.root;
				app.ui.toggle_class(b, "on", on);
				app.ui
					.on(b, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
						app.session.settings.git.pull_mode = mode;
						app.session.save_settings();
						let parent = app.ui.parent(ev.current);
						if let Some(parent) = parent {
							for k in app.ui.children(parent).to_vec() {
								app.ui.remove_class(k, "on");
								app.ui.set_attr(k, "aria-checked", "false");
							}
						}
						app.ui.add_class(ev.current, "on");
						app.ui.set_attr(ev.current, "aria-checked", "true");
						touch::haptic(app, Haptic::Selection);
					});
			}
			// The rest.
			let group = phone_sheet::group(&mut app.ui, page, &tr!("git.pages.repository"));
			let o = origin.clone();
			let at = head_oid.clone();
			Row::new(tr!("git.pages.create_tag_at_head"))
				.icon(Icon::Tag)
				.value(at.as_deref().map_or_default(|h| short(h).to_owned()))
				.disabled(at.is_none())
				.on_click(move |app| {
					if let Some(at) = &at {
						phone_sheet::close(app);
						super::dialog::open(app, &o, Form::CreateTag { at: at.clone() });
					}
				})
				.mount(&mut app.ui, group);
			let o = origin.clone();
			Row::new(tr!("git.pages.add_remote_2"))
				.icon(Icon::Globe)
				.value(tr!("git.pages.github_url"))
				.on_click(move |app| {
					phone_sheet::close(app);
					super::dialog::open(app, &o, Form::AddRemote);
				})
				.mount(&mut app.ui, group);
			let o = origin.clone();
			Row::new(tr!("git.pages.git_lfs"))
				.icon(Icon::Database)
				.value(tr!("git.pages.pull_push_prune"))
				.chevron()
				.on_click(move |app| lfs_page(app, &o))
				.mount(&mut app.ui, group);
			let o = origin.clone();
			Row::new(tr!("git.pages.open_terminal_here"))
				.icon(Icon::Terminal)
				.value(
					o.root
						.root
						.file_name()
						.map_or_default(|n| n.to_string_lossy().into_owned()),
				)
				.on_click(move |app| {
					phone_sheet::close(app);
					app.session.new_tab_in(o.root.root.clone());
					app.render();
				})
				.mount(&mut app.ui, group);
			let o = origin.clone();
			Row::new(tr!("git.pages.clone_or_create_repository"))
				.icon(Icon::Download)
				.on_click(move |app| {
					phone_sheet::close(app);
					super::dialog::open(app, &o, Form::Clone);
				})
				.mount(&mut app.ui, group);
			let o = origin.clone();
			let target = upstream.clone().unwrap_or_else(|| format!("origin/{head}"));
			Row::new(tr!("git.pages.force_push_with_lease"))
				.icon(Icon::Push)
				.value(if ab.0 > 0 {
					format!("↑{}", ab.0)
				} else {
					String::new()
				})
				.destructive()
				.on_click(move |app| {
					phone_sheet::close(app);
					confirm(app, Confirm {
						title:  tr!("git.pages.force_push_to_target", target = &target),
						body:   tr!("git.pages.force_push_warning", target = &target, head = &head),
						lines:  Vec::new(),
						action: tr!("git.pages.force_push_to_target_2", target = &target),
						op:     (o.clone(), Op::Push { force: true }),
						safer:  Some((tr!("git.pages.push_normally").into_owned(), Op::Push {
							force: false,
						})),
					});
				})
				.mount(&mut app.ui, group);
		},
	);
}

/// On the phone, Git asked for in a folder that isn't a repository.
///
/// A sheet says so, with the white Create repository and a quiet Clone
/// repository…; returns false off the phone (a toast says why there).
pub fn no_repo(app: &mut Tern, dir: &stencil_git::repos::Place) -> bool {
	if !phone(app) {
		return false;
	}
	let origin = Origin::repo(dir.clone());
	let shown = fmt::root(dir);
	phone_sheet::open(
		app,
		Spec::new(tr!("git.pages.no_repository_here"))
			.at(Detent::Medium)
			.class("gp-norepo"),
		move |app, parts| {
			let ui = &mut app.ui;
			ui!(ui, parts.page =>
				<div class="gp-empty">
					<span class="gp-ering"><i:branch/></span>
					<p class="gp-etext"><span>{shown}</span>{tr!("git.pages.isn_t_tracked_by_git_yet")}</p>
				</div>
			);
			let o = origin.clone();
			phone_sheet::primary(ui, parts.foot, &tr!("git.pages.create_repository"), move |app| {
				phone_sheet::close(app);
				super::dialog::open(app, &o, Form::InitRepo);
			});
			let o = origin;
			ui!(ui, parts.foot =>
				<button class="gp-bsnew tp-press tp-btn" on:click={move |app: &mut Tern, _| {
					phone_sheet::close(app);
					super::dialog::open(app, &o, Form::Clone);
				}}><i:download/>{tr!("git.pages.clone_repository")}</button>
			);
		},
	);
	true
}

/// The actions sheet's Git LFS page: pull, push, prune and the rest.
fn lfs_page(app: &mut Tern, origin: &Origin) {
	let origin = origin.clone();
	phone_sheet::push(app, tr!("git.pages.git_lfs"), move |app, page| {
		let group = phone_sheet::group(&mut app.ui, page, &tr!("git.pages.git_lfs"));
		for lfs in stencil_git::model::LfsOp::ALL {
			let o = origin.clone();
			Row::new(format!("LFS {}", lfs.as_str()))
				.icon(Icon::Database)
				.on_click(move |app| {
					phone_sheet::close(app);
					super::run(app, &o, Op::Lfs(lfs));
					app.render();
				})
				.mount(&mut app.ui, group);
		}
	});
}
