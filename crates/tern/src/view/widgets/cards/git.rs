//! The Branch widget's card: where the focused pane's checkout stands, in
//! full, and the way into it.
//!
//! The bar says `⎇ main ●1 +2 ↑1`; the card says what that means and what
//! comes next:
//!
//! - the head: the branch (or the commit a detached `HEAD` is at, or the branch
//!   a rebase is replaying), the repository and the upstream it tracks, and a
//!   button that copies the branch's name;
//! - how far the branch is from its upstream (`2 to push · 1 to pull`, up to
//!   date, or never published);
//! - an operation git stopped in the middle of (a rebase's step, a merge), its
//!   conflicts and the command that goes on;
//! - the changes, as one bar split by kind in the house git colors (`!`
//!   conflicted `--bad`, `+` staged `--ok`, `●` modified `--warn`, `?`
//!   untracked `--t3`) and their counts, or a clean tree;
//! - the last commits: the newest with its author and age, then the ones before
//!   it, each marked when it is not pushed yet;
//! - a footer with the stashes, the last fetch and Open in git, which shows the
//!   checkout in a git block.
//!
//! The branch and counts are the bar's own ([`crate::gitinfo`]). The rest is
//! read off the UI thread while the card shows, on this machine only: one
//! `git log` (plus a `rev-list` for what is unpushed), and files in the git
//! directory for the stash reflog, `FETCH_HEAD` and the operation's
//! markers. A new summary (a commit, a checkout, a stash) reads it again; a
//! result wakes the window ([`super::super::feeds::Feeds::wake`]) and the
//! next [`Card::read`] takes it.

use std::{fmt::Write as _, path::PathBuf};

use jiff::Timestamp;
use stencil_i18n::tr;
use stencil_tern_icons::Icon;
use stencil_ui::{EventKind, NodeId, Ui, ui};

use super::{Card, Cx, Tern, glyph_into};
use crate::{gitinfo::Summary, view::widgets::draw::Glyph};

/// How many commits the card lists, the newest first.
const RECENT: usize = 4;

/// How long (ms) the copy button shows its check.
const COPIED_MS: f64 = 1400.0;

/// The Branch widget's card.
pub fn card() -> Box<dyn Card> {
	Box::new(Branch::default())
}

/// What a background read found beside the summary.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Details {
	/// The newest commits of `HEAD`, newest first.
	commits:   Vec<Commit>,
	/// Stash entries.
	stashes:   usize,
	/// The operation git stopped in.
	operation: Option<Operation>,
	/// When the repository last fetched (`FETCH_HEAD`'s time).
	fetched:   Option<Timestamp>,
}

/// A commit, as the card lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Commit {
	/// Its full id.
	id:      String,
	/// Its subject.
	subject: String,
	/// Its author's name.
	author:  String,
	/// Its author time.
	time:    Timestamp,
	/// On the branch but not on its upstream yet.
	local:   bool,
}

/// An operation git stopped in the middle of.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Operation {
	/// `rebase`, `merge`, `cherry-pick`, `revert` (its git subcommand).
	kind:   &'static str,
	/// A rebase's step and steps.
	step:   Option<(u32, u32)>,
	/// The branch a rebase replays.
	branch: Option<String>,
	/// A merge's message (`Merge branch 'x' into main`).
	what:   Option<String>,
}

/// What the card draws, all of it text and flags, so a read compares it
/// with what it drew.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct View {
	/// The branch, the detached commit, or `HEAD`.
	title:    String,
	/// The title is a commit, not a branch.
	detached: bool,
	/// What the copy button copies (empty: no button).
	copy:     String,
	/// The repository's name.
	repo:     String,
	/// The upstream (`origin/main`).
	upstream: Option<String>,
	/// Commits to push and to pull.
	ahead:    u32,
	/// Commits to pull.
	behind:   u32,
	/// Conflicted, staged, modified and untracked paths.
	counts:   [u32; 4],
	/// The operation: its title, detail and the command that goes on.
	op:       Option<(String, String, String)>,
	/// The commits: id, subject, its line under the newest (author · age),
	/// age, unpushed, tooltip.
	commits:  Vec<CommitView>,
	/// The commits are being read for the first time.
	loading:  bool,
	/// Whether this machine reads the checkout (not a remote host's).
	here:     bool,
	/// The stash count.
	stashes:  usize,
	/// `Fetched 3h ago`.
	fetched:  Option<String>,
}

/// A commit row's text.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CommitView {
	/// Short id.
	sha:     String,
	/// Subject.
	subject: String,
	/// `Ana Lopez · 2h ago` (the newest one's second line).
	by:      String,
	/// `2h`.
	age:     String,
	/// Not pushed yet.
	local:   bool,
	/// Full id, author and date.
	title:   String,
}

/// The card's nodes, mounted on its first paint.
#[derive(Clone, Copy)]
struct Nodes {
	/// The head's title.
	title:    NodeId,
	/// The repository's name.
	repo:     NodeId,
	/// `›` and the upstream after it.
	upstream: NodeId,
	/// The copy button.
	copy:     NodeId,
	/// The sync line: its parts.
	sync:     NodeId,
	/// The operation's callout.
	op:       NodeId,
	/// Its title, detail and hint.
	op_parts: [NodeId; 3],
	/// The changes heading's right side.
	total:    NodeId,
	/// The split bar's segments, in count order.
	segs:     [NodeId; 4],
	/// The legend's items, in count order, and their numbers.
	legend:   [(NodeId, NodeId); 4],
	/// The split bar and legend (hidden when clean).
	split:    NodeId,
	/// The clean line.
	clean:    NodeId,
	/// The commits section.
	log:      NodeId,
	/// Its list.
	list:     NodeId,
	/// The footer's hint: the stashes and the last fetch.
	hint:     NodeId,
}

/// The Branch card's state.
#[derive(Default)]
struct Branch {
	/// What it read last.
	view:    View,
	/// What it painted last.
	painted: Option<View>,
	/// The nodes.
	nodes:   Option<Nodes>,
	/// The checkout the details are of, and the summary they were read at.
	asked:   Option<(PathBuf, Summary)>,
	/// The details read.
	details: Option<Details>,
	/// The read under way.
	pending: Option<flume::Receiver<Details>>,
}

impl Card for Branch {
	fn read(&mut self, cx: &Cx<'_>) -> bool {
		if let Some(rx) = &self.pending
			&& let Ok(details) = rx.try_recv()
		{
			self.details = Some(details);
			self.pending = None;
		}
		let summary = cx.facts.and_then(|f| f.git.as_ref());
		let place = summary.and_then(|_| crate::view::git::focused_root(cx.app));
		let here = place
			.as_ref()
			.is_some_and(|p| crate::session::hosts::on_this_machine(p.host));
		if let (Some(summary), Some(place)) = (summary, place.as_ref().filter(|_| here)) {
			self.ask(cx, &place.root, summary);
		} else {
			self.asked = None;
			self.details = None;
			self.pending = None;
		}
		let view = view(cx, summary, place.as_ref().map(|p| &p.root), here, self);
		let changed = self.painted.as_ref() != Some(&view);
		self.view = view;
		changed
	}

	#[cfg(native)]
	fn busy(&self) -> bool {
		self.pending.is_some()
	}

	fn paint(&mut self, ui: &mut Ui<Tern>, body: NodeId) {
		let nodes = *self.nodes.get_or_insert_with(|| mount(ui, body));
		let was = self.painted.take();
		paint(ui, &nodes, &self.view, was.as_ref());
		self.painted = Some(self.view.clone());
	}
}

impl Branch {
	/// Reads the details of the checkout at `root` again when it or its
	/// `summary` changed since they were asked for (the first read asks).
	fn ask(&mut self, cx: &Cx<'_>, root: &std::path::Path, summary: &Summary) {
		if self
			.asked
			.as_ref()
			.is_some_and(|(r, s)| r == root && s == summary)
		{
			return;
		}
		if self.asked.as_ref().is_none_or(|(r, _)| r != root) {
			// Another checkout: what was read is not its.
			self.details = None;
		}
		self.asked = Some((root.to_owned(), summary.clone()));
		self.pending = spawn(cx, root.to_owned(), summary.clone());
	}
}

/// Starts reading the details of the checkout at `root` on a pool thread;
/// the receiver gets them, and the window wakes.
#[cfg(desktop)]
#[expect(
	clippy::unnecessary_wraps,
	reason = "builds without git (the other `spawn`) start no read: `None`"
)]
fn spawn(cx: &Cx<'_>, root: PathBuf, summary: Summary) -> Option<flume::Receiver<Details>> {
	let (tx, rx) = flume::bounded(1);
	let wake = cx.app.widgets.feeds.wake().clone();
	let config = cx.app.session.settings.git.git_config();
	stencil_thread::pool(stencil_thread::Qos::User).spawn(move || {
		let details = read::details(&root, config, &summary);
		if tx.send(details).is_ok() {
			wake.wake();
		}
	});
	Some(rx)
}

/// This build runs no git: the card shows the summary alone.
#[cfg(not(desktop))]
fn spawn(_: &Cx<'_>, _: PathBuf, _: Summary) -> Option<flume::Receiver<Details>> {
	None
}

/// What the card shows now.
fn view(
	cx: &Cx<'_>,
	summary: Option<&Summary>,
	root: Option<&PathBuf>,
	here: bool,
	card: &Branch,
) -> View {
	// Outside a checkout the widget is blank, and its card closes.
	let Some(s) = summary else {
		return View::default();
	};
	let details = card.details.as_ref();
	let operation = details.and_then(|d| d.operation.as_ref());
	let short = |c: &str| c.chars().take(7).collect::<String>();
	let (title, detached) = match (s.branch.as_ref(), operation.and_then(|o| o.branch.as_ref())) {
		(Some(branch), _) | (None, Some(branch)) => (branch.clone(), false),
		(None, None) => (
			s.commit
				.as_deref()
				.map_or_else(|| String::from("HEAD"), short),
			true,
		),
	};
	let copy = match (&s.branch, &s.commit) {
		(Some(branch), _) => branch.clone(),
		(None, Some(commit)) => commit.clone(),
		(None, None) => String::new(),
	};
	let repo = root
		.and_then(|r| r.file_name())
		.map_or_default(|n| n.to_string_lossy().into_owned());
	let op = operation.map(|o| {
		let mut title = match o.kind {
			"rebase" => String::from("Rebasing"),
			"merge" => String::from("Merging"),
			"cherry-pick" => String::from("Cherry-picking"),
			_ => String::from("Reverting"),
		};
		if let Some((at, of)) = o.step {
			let _ = write!(title, " · step {at} of {of}");
		}
		let detail = match s.conflicted {
			0 => o
				.what
				.clone()
				.unwrap_or_else(|| tr!("widgets.cards_git.no_conflicts_left").into_owned()),
			1 => tr!("widgets.cards_git.label_1_conflict_to_resolve").into_owned(),
			n => tr!("widgets.cards_git.conflicts_to_resolve", n = stencil_i18n::Arg::display(&n)),
		};
		let hint = if s.conflicted > 0 {
			tr!("widgets.cards_git.then_git_continue", value = stencil_i18n::Arg::display(&o.kind))
		} else {
			tr!("widgets.cards_git.git_continue", value = stencil_i18n::Arg::display(&o.kind))
		};
		(title, detail, hint)
	});
	let commits = details.map_or_default(|d| {
		d.commits
			.iter()
			.map(|c| {
				let ago = ago(cx.now, c.time);
				let when = c
					.time
					.to_zoned(zone())
					.strftime("%a %-d %b %Y, %H:%M")
					.to_string();
				CommitView {
					sha:     short(&c.id),
					subject: c.subject.clone(),
					by:      if ago == "now" {
						tr!("widgets.cards_git.just_now", value = stencil_i18n::Arg::display(&c.author))
					} else {
						tr!(
							"widgets.cards_git.ago",
							value = stencil_i18n::Arg::display(&c.author),
							ago = stencil_i18n::Arg::display(&ago),
						)
					},
					title:   format!("{}\n{} · {when}", c.id, c.author),
					age:     ago,
					local:   c.local,
				}
			})
			.collect()
	});
	View {
		title,
		detached,
		copy,
		repo,
		upstream: s.upstream.clone(),
		ahead: s.ahead,
		behind: s.behind,
		counts: [s.conflicted, s.staged, s.modified, s.untracked],
		op,
		loading: here && details.is_none() && s.commit.is_some(),
		commits,
		here,
		stashes: details.map_or(0, |d| d.stashes),
		fetched: details
			.and_then(|d| d.fetched)
			.map(|at| match ago(cx.now, at).as_str() {
				"now" => tr!("widgets.cards_git.fetched_just_now").into_owned(),
				ago => tr!("widgets.cards_git.fetched_ago", ago = stencil_i18n::Arg::display(&ago)),
			}),
	}
}

/// The zone times show in: UTC under the harness's pinned clock (shots
/// match everywhere), else the system's.
fn zone() -> jiff::tz::TimeZone {
	if stencil_time::clock::pinned().is_some() {
		jiff::tz::TimeZone::UTC
	} else {
		jiff::tz::TimeZone::system()
	}
}

/// How long before `now` `at` was, compactly: `now`, `5m`, `2h`, `3d`,
/// `4w`, `6mo`, `2y`.
fn ago(now: Timestamp, at: Timestamp) -> String {
	let s = now.as_second().saturating_sub(at.as_second()).max(0);
	match s {
		0..60 => String::from("now"),
		60..3_600 => tr!("widgets.cards_git.m", value = stencil_i18n::Arg::display(&(s / 60))),
		3_600..86_400 => tr!("widgets.cards_git.h", value = stencil_i18n::Arg::display(&(s / 3_600))),
		86_400..1_209_600 => {
			tr!("widgets.cards_git.d", value = stencil_i18n::Arg::display(&(s / 86_400)),)
		},
		1_209_600..2_419_200 => {
			tr!("widgets.cards_git.w", value = stencil_i18n::Arg::display(&(s / 604_800)),)
		},
		2_419_200..31_536_000 => {
			tr!("widgets.cards_git.mo", value = stencil_i18n::Arg::display(&((s / 2_629_800).max(1))),)
		},
		_ => tr!("widgets.cards_git.y", value = stencil_i18n::Arg::display(&(s / 31_536_000))),
	}
}

/// The counts' kinds, in [`View::counts`]' order: class and label.
const KINDS: [(&str, &str); 4] =
	[("bad", "conflicted"), ("stg", "staged"), ("mod", "modified"), ("new", "untracked")];

/// Mounts the card's parts into `body`.
fn mount(ui: &mut Ui<Tern>, body: NodeId) -> Nodes {
	let h = ui!(ui, body =>
		<div class="wgc-head wgc-git-head">
			<span ref=ico class="wgc-ico" aria-hidden="true"/>
			<div class="wgc-name">
				<span ref=title class="wgc-title wgc-git-br"/>
				<span class="wgc-sub wgc-git-where">
					<span ref=repo class="wgc-git-repo"/>
					<span ref=upstream class="wgc-git-up"/>
				</span>
			</div>
			<div class="wgc-tools">
				<button ref=copy class="wgc-act" title={tr!("widgets.cards_git.copy_branch_name")} aria-label={tr!("widgets.cards_git.copy_branch_name")}>
					<span ref=copied class="wgc-git-glyph"><i:copy/></span>
				</button>
			</div>
		</div>
	);
	glyph_into(ui, h.ico, &Glyph::Icon(Icon::Branch));
	let slot = h.copied;
	ui.on(h.copy, EventKind::Click, move |app: &mut Tern, _| copy(app, slot));
	let sync = ui!(ui, body => <div class="wgc-git-sync"/>).root;
	let o = ui!(ui, body =>
		<div class="wgc-git-op" hidden>
			<span class="wgc-git-op-ico" aria-hidden="true"><i:merge/></span>
			<div class="wgc-git-op-text">
				<span ref=title class="wgc-git-op-title"/>
				<span ref=detail class="wgc-git-op-detail"/>
				<span ref=hint class="wgc-git-op-hint"/>
			</div>
		</div>
	);
	let c = ui!(ui, body =>
		<div class="wgc-sec wgc-git-changes">
			<div class="wgc-sh"><span>{tr!("widgets.cards_git.changes")}</span><span ref=total class="wgc-git-total"/></div>
			<div ref=split class="wgc-git-split">
				<div ref=bar class="wgc-git-bar"/>
				<div ref=legend class="wgc-git-legend"/>
			</div>
			<div ref=clean class="wgc-git-clean">
				<span class="wgc-git-clean-ico" aria-hidden="true"><i:check/></span>
				<span>{tr!("widgets.cards_git.nothing_to_commit")}</span>
			</div>
		</div>
	);
	let segs = KINDS.map(|(kind, _)| {
		let seg = ui!(ui, c.bar => <span class="wgc-git-seg"/>).root;
		ui.add_class(seg, kind);
		seg
	});
	let legend = KINDS.map(|(kind, label)| {
		let l = ui!(ui, c.legend =>
			<span ref=item class="wgc-git-count">
				<span ref=n class="wgc-git-n"/>
				<span class="wgc-git-what">{label.to_owned()}</span>
			</span>
		);
		ui.add_class(l.item, kind);
		(l.item, l.n)
	});
	let l = ui!(ui, body =>
		<div class="wgc-sec wgc-git-log">
			<div class="wgc-sh"><span>{tr!("widgets.cards_git.recent_commits")}</span></div>
			<div ref=list class="wgc-git-list"/>
		</div>
	);
	let f = ui!(ui, body =>
		<div class="wgc-foot">
			<span ref=hint class="wgc-hint"/>
			<button ref=open class="wgc-btn"><i:open/><span>{tr!("widgets.cards_git.open_in_git")}</span></button>
		</div>
	);
	let command = crate::view::commands::Command::NewGitBlock;
	ui.set_attr(f.open, "title", command.title());
	ui.on(f.open, EventKind::Click, move |app: &mut Tern, _| {
		super::close(app);
		crate::view::git::open(app);
	});
	Nodes {
		title: h.title,
		repo: h.repo,
		upstream: h.upstream,
		copy: h.copy,
		sync,
		op: o.root,
		op_parts: [o.title, o.detail, o.hint],
		total: c.total,
		segs,
		legend,
		split: c.split,
		clean: c.clean,
		log: l.root,
		list: l.list,
		hint: f.hint,
	}
}

/// The copy button: puts the branch's name (a detached `HEAD`'s commit) on
/// the clipboard, its glyph (in `slot`) turning to a check for a moment.
fn copy(app: &mut Tern, slot: NodeId) {
	let Some(s) = app.widgets.facts.as_ref().and_then(|f| f.git.as_ref()) else {
		return;
	};
	let Some(text) = s.branch.clone().or_else(|| s.commit.clone()) else {
		return;
	};
	app.ui.copy(text);
	app.ui.clear_children(slot);
	ui!(&mut app.ui, slot => <i:check/>);
	app.ui.add_class(slot, "done");
	app.ui.after(COPIED_MS, move |app: &mut Tern| {
		if !app.ui.contains(slot) {
			return;
		}
		app.ui.clear_children(slot);
		ui!(&mut app.ui, slot => <i:copy/>);
		app.ui.remove_class(slot, "done");
	});
}

/// Brings the card's parts up to `v` (`was`: what they showed).
fn paint(ui: &mut Ui<Tern>, n: &Nodes, v: &View, was: Option<&View>) {
	ui.set_attr(n.copy, "hidden", v.copy.is_empty());
	ui.set_text(n.title, &v.title);
	ui.toggle_class(n.title, "det", v.detached);
	ui.set_text(n.repo, &v.repo);
	ui.set_text(n.upstream, v.upstream.as_deref().unwrap_or_default());
	ui.set_attr(n.upstream, "hidden", v.upstream.is_none());
	let same = |w: &View| w.upstream == v.upstream && w.ahead == v.ahead && w.behind == v.behind;
	if !was.is_some_and(same) {
		sync_line(ui, n.sync, v);
	}
	// The operation.
	match &v.op {
		Some((title, detail, hint)) => {
			ui.set_attr(n.op, "hidden", false);
			ui.toggle_class(n.op, "bad", v.counts[0] > 0);
			for (node, text) in n.op_parts.into_iter().zip([title, detail, hint]) {
				ui.set_text(node, text);
			}
		},
		None => ui.set_attr(n.op, "hidden", true),
	}
	// The changes.
	let total: u32 = v.counts.iter().sum();
	ui.set_attr(n.split, "hidden", total == 0);
	ui.set_attr(n.clean, "hidden", total != 0);
	ui.set_text(n.total, &match total {
		0 => String::from(tr!("widgets.cards_git.clean")),
		1 => tr!("widgets.cards_git.label_1_path").into_owned(),
		t => tr!("widgets.cards_git.paths", t = stencil_i18n::Arg::display(&t)),
	});
	// Each segment spans the bar and shows only [--a, --b] (clip), so shares
	// move without relayout.
	let mut at = 0.0_f32;
	for (i, &count) in v.counts.iter().enumerate() {
		let (item, num) = n.legend[i];
		ui.set_attr(item, "hidden", count == 0);
		ui.set_attr(n.segs[i], "hidden", count == 0);
		if count > 0 {
			ui.set_text(num, &count.to_string());
			#[expect(clippy::cast_precision_loss, reason = "path counts")]
			let share = count as f32 / total as f32;
			let end = (at + share).min(1.0);
			ui.style(n.segs[i]).var("--a", at).var("--b", end);
			at = end;
		}
	}
	// The commits.
	if was.is_none_or(|w| w.commits != v.commits || w.loading != v.loading || w.here != v.here) {
		commits(ui, n.list, v);
	}
	ui.set_attr(n.log, "hidden", v.commits.is_empty() && !v.loading && v.here);
	// The footer.
	let stashes = match v.stashes {
		0 => None,
		1 => Some(tr!("widgets.cards_git.label_1_stash").into_owned()),
		s => Some(tr!("widgets.cards_git.stashes", s = stencil_i18n::Arg::display(&s))),
	};
	let hint: Vec<&str> = stashes
		.as_deref()
		.into_iter()
		.chain(v.fetched.as_deref())
		.collect();
	ui.set_text(n.hint, &hint.join(" · "));
}

/// Fills the sync line: what to push and pull, else up to date, else that
/// the branch has no upstream.
fn sync_line(ui: &mut Ui<Tern>, host: NodeId, v: &View) {
	ui.clear_children(host);
	if v.upstream.is_none() {
		ui!(ui, host =>
			<span class="wgc-git-state quiet">
				<span class="wgc-git-state-ico" aria-hidden="true"><i:push/></span>
				<span>{tr!("widgets.cards_git.not_published_no_upstream_branch")}</span>
			</span>
		);
		return;
	}
	if v.ahead == 0 && v.behind == 0 {
		ui!(ui, host =>
			<span class="wgc-git-state ok">
				<span class="wgc-git-state-ico" aria-hidden="true"><i:check/></span>
				<span>{tr!("widgets.cards_git.up_to_date_with_its_upstream")}</span>
			</span>
		);
		return;
	}
	for (n, what, push) in [
		(v.ahead, tr!("widgets.cards_git.to_push"), true),
		(v.behind, tr!("widgets.cards_git.to_pull"), false),
	] {
		if n == 0 {
			continue;
		}
		let r = ui!(ui, host =>
			<span class="wgc-git-ab">
				<span ref=ico class="wgc-git-state-ico" aria-hidden="true"/>
				<span class="wgc-git-ab-n">{n.to_string()}</span>
				<span class="wgc-git-ab-what">{what.clone()}</span>
			</span>
		);
		ui.add_class(r.root, if push { "up" } else { "dn" });
		glyph_into(ui, r.ico, &Glyph::Icon(if push { Icon::Push } else { Icon::Pull }));
	}
}

/// Rebuilds the commit list: the newest with its author and age under its
/// subject, then the ones before it; placeholders while they load; a line
/// for a branch with no commits or a checkout on another machine.
fn commits(ui: &mut Ui<Tern>, list: NodeId, v: &View) {
	ui.clear_children(list);
	if !v.here {
		ui!(ui, list => <div class="wgc-git-none">{tr!("widgets.cards_git.history_reads_on_the_machine_it_is_on")}</div>);
		return;
	}
	if v.loading && v.commits.is_empty() {
		for _ in 0..RECENT {
			ui!(ui, list => <div class="wgc-git-commit skel"><span class="wgc-git-bone"/></div>);
		}
		return;
	}
	if v.commits.is_empty() {
		ui!(ui, list => <div class="wgc-git-none">{tr!("widgets.cards_git.no_commits_yet")}</div>);
		return;
	}
	for (i, c) in v.commits.iter().enumerate() {
		let r = ui!(ui, list =>
			<div class="wgc-git-commit">
				<span class="wgc-git-dot" aria-hidden="true"/>
				<span class="wgc-git-sha">{c.sha.clone()}</span>
				<span class="wgc-git-subj">{c.subject.clone()}</span>
				<span ref=age class="wgc-git-age">{c.age.clone()}</span>
			</div>
		);
		ui.set_attr(r.root, "title", c.title.clone());
		ui.toggle_class(r.root, "local", c.local);
		if i == 0 {
			ui.add_class(r.root, "head");
			ui.set_attr(r.age, "hidden", true);
			ui!(ui, list => <div class="wgc-git-by">{c.by.clone()}</div>);
		}
	}
}

/// The background read.
#[cfg(desktop)]
mod read {
	use std::{collections::HashSet, path::Path};

	use jiff::Timestamp;
	use stencil_git::{GitConfig, Repo};

	use super::{Commit, Details, Operation, RECENT, Summary};

	/// What the checkout at `root` shows beside `summary`. Whatever cannot
	/// be read is left out (logged).
	pub(super) fn details(root: &Path, config: GitConfig, summary: &Summary) -> Details {
		let _span = tracing::debug_span!("git_card", path = %root.display()).entered();
		let info = match stencil_vcs::git::discover_info(root) {
			Ok(Some(info)) => info,
			Ok(None) => return Details::default(),
			Err(error) => {
				tracing::debug!(error = %error, "cannot find the git directory");
				return Details::default();
			},
		};
		let repo = Repo { root: root.to_owned(), config };
		Details {
			commits:   if summary.commit.is_some() {
				commits(&repo, summary)
			} else {
				Vec::new()
			},
			stashes:   std::fs::read_to_string(info.common_dir.join("logs/refs/stash"))
				.map_or(0, |log| log.lines().filter(|l| !l.trim().is_empty()).count()),
			operation: operation(&info.git_dir),
			fetched:   std::fs::metadata(info.common_dir.join("FETCH_HEAD"))
				.and_then(|m| m.modified())
				.ok()
				.and_then(|t| Timestamp::try_from(t).ok()),
		}
	}

	/// The newest [`RECENT`] commits of `HEAD`, those its upstream lacks
	/// marked.
	fn commits(repo: &Repo, summary: &Summary) -> Vec<Commit> {
		let n = RECENT.to_string();
		let out = match repo.git(&[
			"log",
			"-z",
			"--no-show-signature",
			"--format=%H%x1f%s%x1f%an%x1f%at",
			"-n",
			&n,
			"HEAD",
			"--",
		]) {
			Ok(out) => out,
			Err(error) => {
				tracing::debug!(error = %error, "cannot read the recent commits");
				return Vec::new();
			},
		};
		let unpushed: HashSet<String> = if summary.upstream.is_some() && summary.ahead > 0 {
			repo
				.git(&["rev-list", "-n", "64", "@{upstream}..HEAD", "--"])
				.map_or_default(|out| out.lines().map(str::to_owned).collect())
		} else {
			HashSet::new()
		};
		out.split('\0')
			.filter_map(|record| {
				let mut f = record.trim_start_matches('\n').split('\x1f');
				let id = f.next()?.to_owned();
				let subject = f.next()?.to_owned();
				let author = f.next()?.to_owned();
				let time = Timestamp::from_second(f.next()?.trim().parse().ok()?).ok()?;
				let local = unpushed.contains(&id);
				(!id.is_empty()).then_some(Commit { id, subject, author, time, local })
			})
			.collect()
	}

	/// The operation git stopped in, from the markers in `git_dir`: a
	/// rebase's step and branch, a merge's message.
	fn operation(git_dir: &Path) -> Option<Operation> {
		let read = |name: &str| {
			std::fs::read_to_string(git_dir.join(name))
				.ok()
				.map(|s| s.trim().to_owned())
		};
		let has = |name: &str| git_dir.join(name).exists();
		let rebase = if has("rebase-merge") {
			Some(("rebase-merge/msgnum", "rebase-merge/end", "rebase-merge/head-name"))
		} else if has("rebase-apply") && !has("rebase-apply/applying") {
			Some(("rebase-apply/next", "rebase-apply/last", "rebase-apply/head-name"))
		} else {
			None
		};
		if let Some((at, of, head)) = rebase {
			let num = |name| read(name).and_then(|s| s.parse::<u32>().ok());
			return Some(Operation {
				kind:   "rebase",
				step:   num(at).zip(num(of)).filter(|&(a, o)| a > 0 && o > 0),
				branch: read(head).map(|h| h.strip_prefix("refs/heads/").unwrap_or(&h).to_owned()),
				what:   None,
			});
		}
		let kind = if has("MERGE_HEAD") {
			"merge"
		} else if has("CHERRY_PICK_HEAD") {
			"cherry-pick"
		} else if has("REVERT_HEAD") {
			"revert"
		} else {
			return None;
		};
		let what = (kind == "merge")
			.then(|| read("MERGE_MSG"))
			.flatten()
			.and_then(|m| m.lines().next().map(str::to_owned));
		Some(Operation { kind, step: None, branch: None, what })
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn ages_read_compactly() {
		let now = Timestamp::from_second(1_790_510_400).unwrap();
		let at = |s: i64| Timestamp::from_second(1_790_510_400 - s).unwrap();
		let cases = [
			(5, "now"),
			(300, "5m"),
			(7_200, "2h"),
			(3 * 86_400, "3d"),
			(20 * 86_400, "2w"),
			(90 * 86_400, "2mo"),
			(800 * 86_400, "2y"),
		];
		for (s, want) in cases {
			assert_eq!(ago(now, at(s)), want, "{s}s");
		}
	}
}
