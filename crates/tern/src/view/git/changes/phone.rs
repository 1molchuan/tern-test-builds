//! The working tree's Changes page on the phone (`html.tn-phone`): a
//! pushed page of the git block (its inspector, full width), the top bar
//! naming it over its branch ([`super::super::phone_title`]).
//!
//! - A tools strip at the top of the list: a filter over the changed paths and
//!   the Path | Tree switch (a tree compacts single-child folder chains, each
//!   folder staging or unstaging its files with its own button), with Stash
//!   beside them.
//! - Unstaged over Staged, each a section with its labelled actions (AI stage
//!   and Stage all; Unstage all); finger-sized rows ([`super::files`]) with a
//!   trailing + or − button, swipes ([`super::swipe`]) and a long press
//!   ([`super::sheets`]).
//! - A clean tree shows its one next step: Push when the branch is ahead, else
//!   Fetch, with a quiet Back to the history.

use stencil_git::{ops::Op, repo::PendingKind};
use stencil_i18n::tr;
use stencil_tern_icons::Icon;
use stencil_ui::{EventKind, NodeId, ui};

use super::files::{self, Sheet};
use crate::view::{
	Tern,
	git::{self, dialog},
	touch::{self, Haptic},
};

/// Mounts the tools strip into `sheet`'s list scroller `scroll`: the
/// filter (over `total` changes), Path | Tree and Stash.
pub fn tools(app: &mut Tern, sheet: Sheet, scroll: NodeId, total: usize) {
	let filter = sheet.panel(app).map_or_default(|p| p.lists.filter.clone());
	let r = ui!(&mut app.ui, scroll =>
		<div class="kp-tools">
			<label class="kp-filter">
				<i:search/>
				<input ref=input type="search" placeholder={tr!("git.changes_phone.filter_count", count = total)}
					aria-label={tr!("git.changes_phone.filter_changes")} spellcheck="false" autocomplete="off"/>
			</label>
			<div ref=mode class="kp-mode-seg"/>
			<button ref=stash class="kp-ib tp-press tp-btn" title={tr!("git.changes_phone.stash_changes")} aria-label={tr!("git.changes_phone.stash_changes_2")}><i:stash/></button>
		</div>
	);
	app.ui.set_input_value(r.input, &filter);
	app.ui
		.on(r.input, EventKind::Input, move |app: &mut Tern, ev| {
			let text = app.ui.input_value(ev.target).to_owned();
			if let Some(p) = sheet.panel_mut(app) {
				p.lists.filter = text;
			}
			files::relayout(app, sheet);
		});
	files::mount_mode(app, r.mode, true);
	app.ui
		.on(r.stash, EventKind::Click, move |app: &mut Tern, _| {
			if let Some(origin) = sheet.origin(app) {
				dialog::open(app, &origin, dialog::Form::Stash);
			}
		});
}

/// Mounts a clean tree's page into `scroll`: its one next step, Push
/// when the branch is ahead of its upstream (`next`: the commits ahead,
/// whether a remote exists), else Fetch, and a quiet Back from a git
/// block's page.
pub fn clean(app: &mut Tern, sheet: Sheet, scroll: NodeId, next: Option<(Option<u32>, bool)>) {
	let (ahead, remote) = next.unwrap_or_default();
	let busy = sheet.repo(app).is_some_and(|r| {
		r.running.iter().any(|p| {
			matches!(
				r.pending_kind(p.ticket),
				Some(PendingKind::Push | PendingKind::PushTag | PendingKind::Fetch)
			)
		})
	});
	let body = match ahead {
		Some(n) if n > 0 => {
			tr!("git.changes_phone.nothing_to_commit_count_not_pushed", count = n as usize)
		},
		Some(_) => tr!("git.changes_phone.nothing_to_commit_and_the_branch").into_owned(),
		None => tr!("git.changes_phone.nothing_to_commit_edits_new_files").into_owned(),
	};
	let r = ui!(&mut app.ui, scroll =>
		<div class="kp-clean">
			<span class="ring"><i:check/></span>
			<div class="t">{tr!("git.changes_phone.working_tree_clean")}</div>
			<div class="s">{body}</div>
			<div ref=acts class="kp-clean-acts"/>
		</div>
	);
	let ui = &mut app.ui;
	let primary = match ahead {
		Some(n) if n > 0 => {
			let label = if busy {
				tr!("git.changes_phone.pushing").into_owned()
			} else {
				tr!("git.changes_phone.push_n", n = n)
			};
			Some(
				ui!(ui, r.acts =>
					<button class="kp-primary tp-press tp-btn" on:click={move |app: &mut Tern, _| {
						if let Some(origin) = sheet.origin(app) {
							git::run(app, &origin, Op::Push { force: false });
						}
						touch::haptic(app, Haptic::Light);
						app.render();
					}}><i:push/>{label}</button>
				)
				.root,
			)
		},
		_ if remote => {
			let label = if busy {
				tr!("git.changes_phone.fetching")
			} else {
				tr!("git.changes_phone.fetch")
			};
			Some(
				ui!(ui, r.acts =>
					<button class="kp-primary tp-press tp-btn" on:click={move |app: &mut Tern, _| {
						if let Some(root) = sheet.root(app) {
							app.session.repos.fetch(&root);
						}
						touch::haptic(app, Haptic::Light);
						app.render();
					}}><i:fetch/>{label}</button>
				)
				.root,
			)
		},
		_ => None,
	};
	if let (Some(b), true) = (primary, busy) {
		ui.set_attr(b, "disabled", true);
	}
	if let Sheet::Block(id) = sheet {
		ui!(ui, r.acts =>
			<button class="kp-quiet tp-press tp-btn" on:click={move |app: &mut Tern, _| git::phone_pop(app, id, 1)}>{tr!("git.changes_phone.back")}</button>
		);
	}
}
