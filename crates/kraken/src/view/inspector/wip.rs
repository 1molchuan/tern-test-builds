//! The working tree: unstaged and staged changes.
//!
//! Each list has a header with its count and bulk actions (Stage all /
//! Stage selected, Unstage all); rows carry a checkbox (unstaged), the
//! status pill and hover actions (Stage / discard, Unstage). An operation
//! in progress (merge, rebase…) shows as a banner with its conflicts; a
//! clean tree shows a calm empty state. The composer sits under the lists
//! ([`super::composer`]).

use std::hash::{Hash, Hasher};

use rustc_hash::FxHasher;
use stencil_git::{
	model::{Operation, Working},
	ops::Op,
};
use stencil_icons::Icon;
use stencil_ui::{EventKind, NodeId, ui};

use super::{
	super::{Kraken, dialog::Form, fmt},
	files::{self, Entry, ListKind},
};
use crate::session::repo::RepoSession;

/// What the working-tree frame shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WipFrame {
	/// Fingerprint of the status.
	status:  u64,
	/// Checked paths.
	checked: usize,
	/// Every unstaged path is checked.
	all:     bool,
	/// The operation in progress.
	op:      Option<Operation>,
	/// Files as a tree.
	tree:    bool,
	/// Checked-out branch (or short detached id).
	branch:  String,
	/// AI staging: running, or its outcome line (`Err`: the failure).
	staging: Option<Staging>,
}

/// What the AI staging banner shows (its progress line updates in place).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Staging {
	/// The instruction.
	instruction: String,
	/// `None` while running; the outcome message or the error.
	done:        Option<Result<String, String>>,
}

/// A cheap fingerprint of `working` (paths, renames and both sides).
fn fingerprint(working: &Working) -> u64 {
	let mut h = FxHasher::default();
	for f in &working.files {
		f.path.hash(&mut h);
		f.old_path.hash(&mut h);
		f.staged.hash(&mut h);
		f.unstaged.hash(&mut h);
		f.staged_stat.hash(&mut h);
		f.unstaged_stat.hash(&mut h);
	}
	working.files.len().hash(&mut h);
	h.finish()
}

/// The working-tree frame.
pub fn frame(repo: &RepoSession, tree: bool) -> WipFrame {
	let working = &repo.snap.working;
	let unstaged = working.unstaged().count();
	WipFrame {
		status: fingerprint(working),
		checked: repo.checked.len(),
		all: unstaged > 0 && working.unstaged().all(|f| repo.checked.contains(&f.path)),
		op: repo.snap.operation.clone(),
		tree,
		staging: repo.staging.as_ref().map(|s| Staging {
			instruction: s.instruction.clone(),
			done:        s.done.as_ref().map(|d| match d {
				Ok(outcome) => Ok(outcome.message(&s.instruction)),
				Err(e) => Err(e.clone()),
			}),
		}),
		branch: repo.snap.head.branch().map_or_else(
			|| {
				repo
					.snap
					.head
					.oid()
					.map(|o| stencil_git::model::short(o).to_owned())
					.unwrap_or_default()
			},
			str::to_owned,
		),
	}
}

/// Mounts the working tree's header and lists.
pub fn mount(app: &mut Kraken, f: &WipFrame) {
	let acts = super::mount_head(app, Icon::Diff, "Working tree", &f.branch);
	let Some(repo) = app.session.repo() else {
		return;
	};
	let working = &repo.snap.working;
	let unstaged: Vec<Entry> = working
		.files
		.iter()
		.filter_map(|w| w.unstaged.map(|c| Entry::working(w, c, w.unstaged_stat)))
		.collect();
	let staged: Vec<Entry> = working
		.files
		.iter()
		.filter_map(|w| w.staged.map(|c| Entry::working(w, c, w.staged_stat)))
		.collect();
	let checked: Vec<String> = repo.checked.iter().cloned().collect();
	let dirty = working.is_dirty();
	if dirty {
		files::mount_mode(app, acts, true);
		ui!(&mut app.ui, acts =>
			<button class="icon-btn" title="Stash changes…" aria-label="Stash changes"
				on:click={|app: &mut Kraken, _| super::super::dialog::open(app, Form::Stash)}><i:stash/></button>
		);
	}
	let scroll = app.inspector.scroll;
	if let Some(op) = &f.op {
		mount_operation(app, scroll, op);
	}
	if let Some(staging) = &f.staging {
		mount_staging(app, scroll, staging);
	}
	if !dirty {
		ui!(&mut app.ui, scroll =>
			<section class="ki-empty">
				<div class="ring"><i:check/></div>
				<div class="t">"Working tree clean"</div>
				<div class="s">"Nothing to commit. Edits, new files and deletions show up here as you make them."</div>
			</section>
		);
		return;
	}

	// Unstaged.
	let n = unstaged.len();
	let r = ui!(&mut app.ui, scroll =>
		<section class="ki-sec ki-group">
			<div class="ki-ghead">
				<span ref=all class="ki-cb" class:on={f.all} class:some={!f.all && f.checked > 0}
					title="Select all" role="checkbox"><i:check/></span>
				<span class="ki-gtitle">"Unstaged"</span>
				<span class="ki-fn">{n.to_string()}</span>
				<span class="grow"/>
				<span ref=tools class="ki-gtools"/>
			</div>
			<div ref=counts class="ki-counts"/>
		</section>
	);
	let everything = files::paths(&unstaged);
	let all_on = f.all;
	app.ui
		.on(r.all, EventKind::Click, move |app: &mut Kraken, _| {
			app.session.with_repo(|repo, _| {
				for p in &everything {
					if repo.checked.contains(p) == all_on {
						repo.toggle_checked(p);
					}
				}
			});
			app.render();
		});
	if n == 0 {
		app.ui.add_class(r.all, "off");
	}
	if !checked.is_empty() {
		let k = checked.len();
		ui!(&mut app.ui, r.tools =>
			<button class="btn sm on" title="Stage the checked files" on:click={move |app: &mut Kraken, _| {
				app.session.run(Op::Stage(checked.clone()));
				app.render();
			}}><i:plus/>{format!("Stage selected ({k})")}</button>
		);
	}
	if n > 0 {
		let busy = f.staging.as_ref().is_some_and(|s| s.done.is_none());
		let ai = ui!(&mut app.ui, r.tools =>
			<button class="btn sm ki-aistage" title="Stage only the changes a description matches"
				on:click={|app: &mut Kraken, _| super::super::dialog::open(app, Form::AiStage)}><i:wand/>"AI stage…"</button>
		)
		.root;
		if busy {
			app.ui.set_attr(ai, "disabled", true);
		}
		ui!(&mut app.ui, r.tools =>
			<button class="btn sm" title="Stage every change" on:click={|app: &mut Kraken, _| {
				app.session.run(Op::StageAll);
				app.render();
			}}>"Stage all"</button>
		);
		files::mount_counts(app, r.counts, &unstaged);
		files::mount(app, scroll, ListKind::Unstaged, unstaged);
	} else {
		ui!(&mut app.ui, r.counts => <span class="ki-none">"No unstaged changes"</span>);
	}

	// Staged.
	let n = staged.len();
	let r = ui!(&mut app.ui, scroll =>
		<section class="ki-sec ki-group staged">
			<div class="ki-ghead">
				<span class="ki-gdot"/>
				<span class="ki-gtitle">"Staged"</span>
				<span class="ki-fn">{n.to_string()}</span>
				<span class="grow"/>
				<span ref=tools class="ki-gtools"/>
			</div>
			<div ref=counts class="ki-counts"/>
		</section>
	);
	if n > 0 {
		ui!(&mut app.ui, r.tools =>
			<button class="btn sm" title="Unstage everything" on:click={|app: &mut Kraken, _| {
				app.session.run(Op::UnstageAll);
				app.render();
			}}>"Unstage all"</button>
		);
		files::mount_counts(app, r.counts, &staged);
		files::mount(app, scroll, ListKind::Staged, staged);
	} else {
		ui!(&mut app.ui, r.counts => <span class="ki-none">"Stage files to include them in the next commit"</span>);
	}
}

/// The AI staging banner: progress (updated by [`sync_progress`]) with
/// Cancel, or the outcome with Dismiss.
fn mount_staging(app: &mut Kraken, parent: NodeId, s: &Staging) {
	let quoted = format!("\u{201c}{}\u{201d}", s.instruction);
	let ui = &mut app.ui;
	let r = ui!(ui, parent =>
		<section ref=card class="ki-sec ki-ai">
			<span ref=ic class="ki-ai-ic"/>
			<div class="ki-ai-t">
				<div ref=title class="ttl"/>
				<div ref=sub class="sub"/>
			</div>
			<button ref=x class="icon-btn" on:click={|app: &mut Kraken, _| {
				app.session.with_repo(|repo, _| repo.dismiss_ai_stage());
				app.render();
			}}><i:x/></button>
		</section>
	);
	match &s.done {
		None => {
			ui!(ui, r.ic => <span class="ki-spin"/>);
			ui.set_text(r.title, &format!("Staging with AI · {quoted}"));
			ui.add_class(r.card, "run");
			ui.set_attr(r.x, "title", "Cancel");
			ui.set_attr(r.x, "aria-label", "Cancel AI staging");
			app.inspector.stage_line = Some(r.sub);
			app.inspector.stage_text.clear();
			sync_progress(app);
			return;
		},
		Some(Ok(message)) => {
			ui!(ui, r.ic => <span class="ico-w">{Icon::Wand}</span>);
			ui.set_text(r.title, message);
			ui.set_text(r.sub, &quoted);
			ui.add_class(r.card, "ok");
		},
		Some(Err(error)) => {
			ui!(ui, r.ic => <span class="ico-w">{Icon::Warn}</span>);
			ui.set_text(r.title, "AI staging failed");
			ui.set_text(r.sub, error);
			ui.add_class(r.card, "err");
		},
	}
	ui.set_attr(r.x, "title", "Dismiss");
	ui.set_attr(r.x, "aria-label", "Dismiss");
}

/// Writes the running AI staging's progress line into its banner.
pub fn sync_progress(app: &mut Kraken) {
	let Some(line) = app.inspector.stage_line.filter(|&n| app.ui.contains(n)) else {
		return;
	};
	let progress = app
		.session
		.repo()
		.and_then(|r| r.staging.as_ref())
		.map(|s| s.progress.clone())
		.unwrap_or_default();
	if progress != app.inspector.stage_text {
		app.ui.set_text(line, &progress);
		app.inspector.stage_text = progress;
	}
}

/// The in-progress operation banner.
fn mount_operation(app: &mut Kraken, parent: NodeId, op: &Operation) {
	let kind = op.kind.as_str();
	let title = format!("{}{} in progress", kind[..1].to_uppercase(), &kind[1..]);
	let r = ui!(&mut app.ui, parent =>
		<section class="ki-sec ki-conf ki-op">
			<div class="ttl"><i:warn/>{title}</div>
			<div ref=sub class="sub"/>
		</section>
	);
	let text = if op.conflicts.is_empty() {
		String::from("All conflicts resolved — commit to finish.")
	} else {
		format!(
			"{} to resolve: stage a file to mark it resolved.",
			fmt::count(op.conflicts.len(), "conflicted file", "conflicted files")
		)
	};
	app.ui.set_text(r.sub, &text);
}
