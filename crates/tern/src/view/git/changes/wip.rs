//! The working tree: unstaged and staged changes.
//!
//! Each list has a header with its count and bulk actions (Stage all /
//! Stage selected, Unstage all); rows carry a checkbox (unstaged), the
//! status pill and hover actions (Stage / discard, Unstage). An operation
//! in progress (merge, rebase…) shows as a banner with its conflicts; a
//! clean tree shows a calm empty state. The composer sits under the lists
//! ([`super::composer`]).

use std::hash::{Hash, Hasher};

use stencil_git::{
	model::{Change, Operation, Scope, Working},
	ops::Op,
	repo::{Only, RepoSession},
};
use stencil_i18n::tr;
use stencil_kit::Empty;
use stencil_tern_icons::Icon;
use stencil_ui::{Component, EventKind, NodeId, ui};

use super::files::{self, Entry, ListKind, Pick, Sheet};
use crate::view::{
	Tern,
	git::{self, dialog, dialog::Form, fmt},
	touch::{self, Haptic},
};

/// What the working-tree frame shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WipFrame {
	/// Fingerprint of the status.
	status:  u64,
	/// Checked paths.
	checked: usize,
	/// Every unstaged path the list shows is checked.
	all:     bool,
	/// The kind of change each list shows alone.
	only:    Only,
	/// The operation in progress.
	op:      Option<Operation>,
	/// Files as a tree.
	tree:    bool,
	/// AI staging: running, or its outcome line (`Err`: the failure).
	staging: Option<Staging>,
	/// A clean tree's next step: commits ahead of the upstream (`None`
	/// without one), and whether there is a remote to fetch.
	next:    Option<(Option<u32>, bool)>,
}

/// What the AI staging banner shows (its progress line updates in place).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Staging {
	/// The instruction.
	instruction: String,
	/// `None` while running; the outcome message or the error.
	done:        Option<Result<String, String>>,
	/// It staged something (Undo takes it back).
	staged:      bool,
}

/// A cheap fingerprint of `working` (paths, renames and both sides).
pub(in crate::view::git) fn fingerprint(working: &Working) -> u64 {
	let mut h = stencil_hash::hasher();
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
	let only = repo.only.unstaged;
	let shown = || {
		working
			.unstaged()
			.filter(move |f| only.is_none_or(|k| f.unstaged == Some(k)))
	};
	WipFrame {
		status: fingerprint(working),
		checked: repo.checked.len(),
		all: shown().next().is_some() && shown().all(|f| repo.checked.contains(&f.path)),
		only: repo.only,
		op: repo.snap.operation.clone(),
		tree,
		next: (!working.is_dirty()).then(|| {
			let snap = &repo.snap;
			let ahead = snap
				.branches
				.iter()
				.find(|b| b.current && b.upstream.is_some())
				.map(|b| b.ahead);
			(ahead, !snap.remotes.is_empty())
		}),
		staging: repo.staging.as_ref().map(|s| Staging {
			staged:      matches!(&s.done, Some(Ok(o)) if o.any()),
			instruction: s.instruction.clone(),
			done:        s.done.as_ref().map(|d| match d {
				Ok(outcome) => Ok(outcome.message(&s.instruction)),
				Err(e) => Err(e.clone()),
			}),
		}),
	}
}

/// Mounts the working tree's lists into `sheet`'s body and its header
/// buttons into `acts`.
pub fn mount(app: &mut Tern, sheet: Sheet, acts: NodeId, f: &WipFrame) {
	let (Some(origin), Some(scroll)) = (sheet.origin(app), sheet.panel(app).map(|p| p.lists.scroll))
	else {
		return;
	};
	let Some(repo) = app.session.repos.get(&origin.root) else {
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
	let phone = crate::view::phone::on(app);
	if dirty && phone {
		super::phone::tools(app, sheet, scroll, unstaged.len() + staged.len());
	} else if dirty {
		files::mount_mode(app, acts, true);
		let o = origin.clone();
		ui!(&mut app.ui, acts =>
			<button class="icon-btn" title={tr!("git.changes_wip.stash_changes")} aria-label={tr!("git.changes_wip.stash_changes_2")}
				on:click={move |app: &mut Tern, _| dialog::open(app, &o, Form::Stash)}><i:stash/></button>
		);
	}
	if let Some(op) = &f.op {
		mount_operation(app, scroll, op);
	}
	if let Some(staging) = &f.staging {
		mount_staging(app, sheet, scroll, staging);
	}
	if !dirty && phone {
		super::phone::clean(app, sheet, scroll, f.next);
		return;
	}
	if !dirty {
		Empty::default()
			.icon(Icon::Check)
			.title(tr!("git.changes_wip.working_tree_clean"))
			.body(tr!("git.changes_wip.nothing_to_commit_edits_new_files"))
			.skin(stencil_kit::EmptySkin {
				root: "ki-empty",
				icon: "ring",
				title: "t",
				body: "s",
				..Default::default()
			})
			.mount(&mut app.ui, scroll);
		return;
	}

	// Unstaged.
	let n = unstaged.len();
	let r = ui!(&mut app.ui, scroll =>
		<section class="ki-sec ki-group">
			<div class="ki-ghead">
				if !phone {
					<button ref=all class="ki-cb" class:on={f.all} class:some={!f.all && f.checked > 0}
						title={tr!("git.changes_wip.select_all")} aria-label={tr!("git.changes_wip.select_all")} role="checkbox"
						aria-checked={if f.all { "true" } else if f.checked > 0 { "mixed" } else { "false" }}><i:check/></button>
				}
				<span class="ki-gtitle">{tr!("git.changes_wip.unstaged")}</span>
				<span class="ki-fn">{n.to_string()}</span>
				<span class="grow"/>
				<span ref=tools class="ki-gtools"/>
			</div>
			<div ref=counts class="ki-counts"/>
		</section>
	);
	let only = f.only.unstaged;
	if n > 0 {
		let pick = Pick { root: origin.root.clone(), scope: Scope::Unstaged, only };
		files::mount_counts(app, r.counts, &unstaged, Some(&pick));
	} else {
		ui!(&mut app.ui, r.counts => <span class="ki-none">{tr!("git.changes_wip.no_unstaged_changes")}</span>);
	}
	let unstaged = narrow(unstaged, only);
	if let Some(all) = r.all {
		let everything = files::paths(&unstaged);
		let all_on = f.all;
		let root = origin.root.clone();
		app.ui.on(all, EventKind::Click, move |app: &mut Tern, _| {
			app.session.repos.with(&root, |repo, _| {
				for p in &everything {
					if repo.checked.contains(p) == all_on {
						repo.toggle_checked(p);
					}
				}
			});
			app.render();
		});
		if n == 0 {
			app.ui.add_class(all, "off");
			app.ui.set_attr(all, "disabled", true);
		}
	}
	if !checked.is_empty() && !phone {
		let k = checked.len();
		let o = origin.clone();
		ui!(&mut app.ui, r.tools =>
			<button class="btn sm on" title={tr!("git.changes_wip.stage_the_checked_files")} on:click={move |app: &mut Tern, _| {
				git::run(app, &o, Op::Stage(checked.clone()));
				app.render();
			}}><i:plus/>{tr!("git.changes_wip.stage_selected_k", k = k)}</button>
		);
	}
	if n > 0 {
		let busy = f.staging.as_ref().is_some_and(|s| s.done.is_none());
		let o = origin.clone();
		let ai = if phone {
			ui!(&mut app.ui, r.tools =>
				<button class="kp-pill ai tp-press tp-btn" title={tr!("git.changes_wip.stage_only_the_changes_a_description")}
					on:click={move |app: &mut Tern, _| super::sheets::ai_stage(app, sheet)}><i:sparkle/>{tr!("git.changes_wip.ai_stage")}</button>
			)
			.root
		} else {
			ui!(&mut app.ui, r.tools =>
				<button class="icon-btn ki-aistage" title={tr!("git.changes_wip.ai_stage_stage_only_the_changes")} aria-label={tr!("git.changes_wip.ai_stage")}
					on:click={move |app: &mut Tern, _| dialog::open(app, &o, Form::AiStage)}><i:wand/></button>
			)
			.root
		};
		if busy {
			app.ui.set_attr(ai, "disabled", true);
		}
		let o = origin.clone();
		let (op, label, title) = match only {
			Some(kind) => {
				let label = kind.label();
				(
					Op::Stage(files::paths(&unstaged)),
					tr!("git.changes_wip.stage_count_label", count = unstaged.len(), label = &label),
					tr!("git.changes_wip.stage_every_label_file", label = &label),
				)
			},
			None => (
				Op::StageAll,
				tr!("git.changes_wip.stage_all").into_owned(),
				tr!("git.changes_wip.stage_every_change").into_owned(),
			),
		};
		ui!(&mut app.ui, r.tools =>
			<button class="btn sm kp-pill tp-press tp-btn" title={title} on:click={move |app: &mut Tern, _| {
				git::run(app, &o, op.clone());
				touch::haptic(app, Haptic::Medium);
				app.render();
			}}>{label}</button>
		);
		files::mount(app, sheet, scroll, ListKind::Unstaged, unstaged);
	}

	// Staged.
	let n = staged.len();
	let r = ui!(&mut app.ui, scroll =>
		<section class="ki-sec ki-group staged">
			<div class="ki-ghead">
				<span class="ki-gdot"/>
				<span class="ki-gtitle">{tr!("git.changes_wip.staged")}</span>
				<span class="ki-fn">{n.to_string()}</span>
				<span class="grow"/>
				<span ref=tools class="ki-gtools"/>
			</div>
			<div ref=counts class="ki-counts"/>
		</section>
	);
	let only = f.only.staged;
	if n == 0 {
		ui!(&mut app.ui, r.counts => <span class="ki-none">{tr!("git.changes_wip.stage_files_to_include_them_in")}</span>);
		return;
	}
	let pick = Pick { root: origin.root.clone(), scope: Scope::Staged, only };
	files::mount_counts(app, r.counts, &staged, Some(&pick));
	let staged = narrow(staged, only);
	let (op, label, title) = match only {
		Some(kind) => {
			let label = kind.label();
			(
				Op::Unstage(files::paths(&staged)),
				tr!("git.changes_wip.unstage_count_label", count = staged.len(), label = &label),
				tr!("git.changes_wip.unstage_every_label_file", label = &label),
			)
		},
		None => (
			Op::UnstageAll,
			tr!("git.changes_wip.unstage_all").into_owned(),
			tr!("git.changes_wip.unstage_everything").into_owned(),
		),
	};
	ui!(&mut app.ui, r.tools =>
		<button class="btn sm kp-pill tp-press tp-btn" title={title} on:click={move |app: &mut Tern, _| {
			git::run(app, &origin, op.clone());
			touch::haptic(app, Haptic::Medium);
			app.render();
		}}>{label}</button>
	);
	files::mount(app, sheet, scroll, ListKind::Staged, staged);
}

/// `entries` as a list showing only `only` changes shows them (`None`:
/// all of them).
fn narrow(mut entries: Vec<Entry>, only: Option<Change>) -> Vec<Entry> {
	if let Some(kind) = only {
		entries.retain(|e| e.change == Some(kind));
	}
	entries
}

/// The AI staging banner of `sheet`: progress (updated by
/// [`sync_progress`]) with Cancel, or the outcome with Dismiss.
fn mount_staging(app: &mut Tern, sheet: Sheet, parent: NodeId, s: &Staging) {
	let quoted = format!("\u{201c}{}\u{201d}", s.instruction);
	let ui = &mut app.ui;
	let r = ui!(ui, parent =>
		<section ref=card class="ki-sec ki-ai">
			<span ref=ic class="ki-ai-ic"/>
			<div class="ki-ai-t">
				<div ref=title class="ttl"/>
				<div ref=sub class="sub"/>
			</div>
			<button ref=x class="icon-btn" on:click={move |app: &mut Tern, _| {
				if let Some(origin) = sheet.origin(app) {
					app.session.repos.with(&origin.root, |repo, _| repo.dismiss_ai_stage());
				}
				app.render();
			}}><i:x/></button>
		</section>
	);
	match &s.done {
		None => {
			ui!(ui, r.ic => <span class="ki-spin"/>);
			ui.set_text(r.title, &tr!("git.changes_wip.staging_with_ai_quoted", quoted = &quoted));
			ui.add_class(r.card, "run");
			ui.set_attr(r.x, "title", tr!("git.changes_wip.cancel"));
			ui.set_attr(r.x, "aria-label", tr!("git.changes_wip.cancel_ai_staging"));
			if let Some(p) = sheet.panel_mut(app) {
				p.stage_line = Some(r.sub);
				p.stage_text.clear();
			}
			sync_progress(app, sheet);
			return;
		},
		Some(Ok(message)) => {
			ui!(ui, r.ic => <span class="ico-w">{Icon::Wand}</span>);
			ui.set_text(r.title, message);
			ui.set_text(r.sub, &quoted);
			ui.add_class(r.card, "ok");
			if s.staged && crate::view::phone::on(app) {
				// git-changes-13: take the AI's staging back (the journal's
				// newest record).
				let undo = ui!(&mut app.ui, r.card =>
					<button class="kp-pill tp-press tp-btn" on:click={move |app: &mut Tern, _| {
						if let Some(origin) = sheet.origin(app) {
							app.session.repos.with(&origin.root, |repo, notes| {
								repo.undo(notes);
								repo.dismiss_ai_stage();
							});
						}
						touch::haptic(app, Haptic::Light);
						app.render();
					}}>{tr!("git.changes_wip.undo")}</button>
				)
				.root;
				app.ui.insert_before(r.card, undo, Some(r.x));
			}
			let ui = &mut app.ui;
			ui.set_attr(r.x, "title", tr!("git.changes_wip.dismiss"));
			ui.set_attr(r.x, "aria-label", tr!("git.changes_wip.dismiss"));
			return;
		},
		Some(Err(error)) => {
			ui!(ui, r.ic => <span class="ico-w">{Icon::Warn}</span>);
			ui.set_text(r.title, &tr!("git.changes_wip.ai_staging_failed"));
			ui.set_text(r.sub, error);
			ui.add_class(r.card, "err");
		},
	}
	ui.set_attr(r.x, "title", tr!("git.changes_wip.dismiss"));
	ui.set_attr(r.x, "aria-label", tr!("git.changes_wip.dismiss"));
}

/// Writes the running AI staging's progress line into `sheet`'s banner.
pub fn sync_progress(app: &mut Tern, sheet: Sheet) {
	let Some(line) = sheet
		.panel(app)
		.and_then(|p| p.stage_line)
		.filter(|&n| app.ui.contains(n))
	else {
		return;
	};
	let progress = sheet
		.repo(app)
		.and_then(|r| r.staging.as_ref())
		.map_or_default(|s| s.progress.clone());
	if sheet.panel(app).is_some_and(|p| p.stage_text == progress) {
		return;
	}
	app.ui.set_text(line, &progress);
	if let Some(p) = sheet.panel_mut(app) {
		p.stage_text = progress;
	}
}

/// The in-progress operation banner.
fn mount_operation(app: &mut Tern, parent: NodeId, op: &Operation) {
	let title = tr!("git.changes_wip.value_in_progress", value = fmt::capitalize(&op.kind.label()));
	let r = ui!(&mut app.ui, parent =>
		<section class="ki-sec ki-conf ki-op">
			<div class="ttl"><i:warn/>{title}</div>
			<div ref=sub class="sub"/>
		</section>
	);
	let text = if op.conflicts.is_empty() {
		tr!("git.changes_wip.all_conflicts_resolved_commit_to_finish").into_owned()
	} else {
		tr!("git.changes_wip.count_to_resolve_stage_a_file", count = op.conflicts.len())
	};
	app.ui.set_text(r.sub, &text);
}
