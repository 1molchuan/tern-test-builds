//! One commit (or stash entry) and ranges of commits.
//!
//! Commit: the message in a resizable box (drag the grip under it; double
//! click resets; "Show more" expands a long body), author and committer,
//! parents as jump chips, merge conflicts, the AI panel (explanation or a
//! proposed message, applied with a reword when the commit is `HEAD`), and
//! the files with the Path / Tree and All files toggles. Stash entries add
//! Apply / Pop / Drop. Range: the selected commits and their combined
//! files.

use std::rc::Rc;

use stencil_git::{
	model::{Commit, CommitDetail, Oid, RangeDetail, RefLabel, Stash, short},
	ops::Op,
	repo::{AiAsk, AiPanel, AiState, RepoSession},
};
use stencil_hash::HashSet;
use stencil_i18n::tr;
use stencil_markdown_view::MarkdownView;
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, NodeId,
	css::{Keyword as K, Property as P},
	ui,
};

use super::{
	super::changes::files::{self, Entry, ListKind, Sheet},
	Same,
};
use crate::view::{
	Tern,
	git::{self, Origin, avatar, commit_row, dialog, dialog::Form, fmt, menus, ref_label},
};

/// Shortest message box when dragged (px).
const MSG_MIN: f32 = 36.0;
/// Tallest message box when dragged (px).
const MSG_MAX: f32 = 900.0;

/// The commit message box: its nodes and the size the user gave it.
#[derive(Debug, Default)]
pub struct MessageBox {
	/// `.ki-body` (the scrolling body text).
	body:   Option<NodeId>,
	/// The Show more / Show less toggle.
	more:   Option<NodeId>,
	/// Height set by dragging the grip (kept across commits).
	height: Option<f32>,
	/// Expanded to the full body.
	open:   bool,
	/// Grip drag: pointer y, box height (px at the sheet's zoom) and the
	/// zoom at press.
	drag:   Option<(f32, f32, stencil_ui::Zoom)>,
}

impl MessageBox {
	/// Forgets the mounted nodes (the frame is rebuilding).
	pub const fn unmount(&mut self) {
		self.body = None;
		self.more = None;
		self.open = false;
		self.drag = None;
	}
}

/// Block `id`'s message box.
fn msg(app: &mut Tern, id: u64) -> Option<&mut MessageBox> {
	git::view_mut(app, id).map(|v| &mut v.inspector.msg)
}

/// What a commit frame shows.
#[derive(Clone, Debug, PartialEq)]
pub struct CommitFrame {
	/// The commit.
	pub id: Oid,
	/// Its detail, once loaded.
	detail: Option<Same<CommitDetail>>,
	/// Its graph row (refs, unpushed), when loaded.
	commit: Option<Commit>,
	/// The stash entry it is.
	stash:  Option<Stash>,
	/// It is `HEAD`.
	head:   bool,
	/// The AI panel about it.
	ai:     Option<AiPanel>,
	/// Files as a tree.
	tree:   bool,
	/// "All files".
	all:    bool,
}

/// The frame for commit `id`.
pub fn frame(repo: &RepoSession, id: &str, tree: bool) -> CommitFrame {
	CommitFrame {
		id: id.to_owned(),
		detail: repo
			.detail
			.as_ref()
			.filter(|d| d.id == id)
			.map(|d| Same(Rc::clone(d))),
		commit: repo.snap.commits.iter().find(|c| c.id == id).cloned(),
		stash: repo.snap.stashes.iter().find(|s| s.target == id).cloned(),
		head: repo.snap.head.oid() == Some(id),
		ai: repo
			.ai
			.clone()
			.filter(|a| a.commit.as_deref() == Some(id) && a.task != AiAsk::Compose),
		tree,
		all: repo.all_files,
	}
}

/// Mounts a commit's header and body into block `id`'s inspector.
pub fn mount(app: &mut Tern, id: u64, c: &CommitFrame) {
	let (Some(origin), Some(scroll)) =
		(Origin::block(app, id), git::view(app, id).map(|v| v.inspector.panel.lists.scroll))
	else {
		return;
	};
	let (icon, label, tag) = match &c.stash {
		Some(s) => (Icon::Stash, tr!("git.inspector_detail.stash"), format!("stash@{{{}}}", s.index)),
		None => (Icon::Commit, tr!("git.inspector_detail.commit"), short(&c.id).to_owned()),
	};
	let acts = super::mount_head(app, id, icon, &label, &tag);
	mount_head_actions(app, id, acts, c);
	let detail = c.detail.as_ref().map(|d| Rc::clone(&d.0));

	let (subject, body) = match (&detail, &c.commit, &c.stash) {
		(Some(d), ..) => (d.subject.clone(), d.body.clone()),
		(None, Some(commit), _) => (commit.subject.clone(), commit.summary.clone()),
		(None, None, Some(s)) => (s.message.clone(), String::new()),
		(None, None, None) => (String::new(), String::new()),
	};
	let sec = ui!(&mut app.ui, scroll => <section class="ki-sec ki-msg"/>).root;
	if let Some(commit) = c.commit.as_ref().filter(|c| !c.refs.is_empty()) {
		mount_refs(app, sec, &commit.refs);
	}
	if let Some(stash) = &c.stash {
		mount_stash_actions(app, &origin, sec, stash.index);
	}
	ui!(&mut app.ui, sec => <h2 class="ki-subject">{subject}</h2>);
	if c.commit.as_ref().is_some_and(|c| c.local) {
		ui!(&mut app.ui, sec => <div class="ki-local"><i:push/>{tr!("git.inspector_detail.not_pushed_yet")}</div>);
	}
	if !body.trim().is_empty() {
		mount_body(app, id, sec, body.trim_end());
	}

	match &detail {
		Some(d) => {
			mount_people(app, scroll, d);
			mount_meta(app, id, scroll, d, c.stash.is_some());
			if !d.conflicts.is_empty() {
				mount_conflicts(app, scroll, &d.conflicts);
			}
		},
		None => {
			if let Some(commit) = &c.commit {
				let people = ui!(&mut app.ui, scroll => <section class="ki-sec ki-people"/>).root;
				person(app, people, &commit.author, &commit.email, commit.time, "lg");
			}
		},
	}
	if let Some(ai) = &c.ai {
		mount_ai(app, id, scroll, ai, c.head);
	}
	match &detail {
		Some(d) => {
			let mut entries: Vec<Entry> = d.files.iter().map(Entry::committed).collect();
			if c.all
				&& let Some(tree) = &d.tree
			{
				let changed: HashSet<&str> = d.files.iter().map(|f| f.path.as_str()).collect();
				entries.extend(
					tree
						.iter()
						.filter(|p| !changed.contains(p.as_str()))
						.map(|p| Entry::unchanged(p)),
				);
			}
			let loading_tree = c.all && d.tree.is_none();
			mount_files_head(app, id, scroll, &entries, d.files.len(), Some((c.all, loading_tree)));
			files::mount(app, Sheet::Block(id), scroll, ListKind::Commit(c.id.clone()), entries);
		},
		None => mount_skeleton(app, scroll),
	}
}

/// Mounts a commit's (or stash entry's) page into block `id`'s inspector on
/// the phone: a header naming it (`abaa79b`, with ↑ ↓ to step to the newer
/// and older commit), its refs and push state, the subject, Explain with AI
/// (the answer in place under it), the people, a card of the SHA (a tap
/// copies it) and the parents (a tap pushes one's page), then the files
/// (each pushes its diff). A pill at the foot holds what fits the commit:
/// Branch · Tag · Reword on an unpushed `HEAD`, Checkout · Branch ·
/// Cherry-pick on another, Apply · Pop · Drop on a stash, and ⋯ for the
/// rest of its menu.
pub fn mount_phone(app: &mut Tern, id: u64, c: &CommitFrame) {
	let (Some(origin), Some((head, scroll, sheet))) = (
		Origin::block(app, id),
		git::view(app, id)
			.map(|v| (v.inspector.panel.head, v.inspector.panel.lists.scroll, v.inspector.sheet)),
	) else {
		return;
	};
	let detail = c.detail.as_ref().map(|d| Rc::clone(&d.0));
	// The header.
	let tag = match &c.stash {
		Some(s) => format!("stash@{{{}}}", s.index),
		None => short(&c.id).to_owned(),
	};
	let ui = &mut app.ui;
	let h = ui!(ui, head => <div class="gp-chead"><span class="gp-ctag">{tag}</span></div>).root;
	if c.stash.is_none() && c.commit.is_some() {
		for (label, icon, delta) in [
			(tr!("git.inspector_detail.newer_commit"), Icon::ChevUp, -1),
			(tr!("git.inspector_detail.older_commit"), Icon::Chev, 1),
		] {
			let b = ui!(ui, h => <button class="gp-step tp-press tp-btn" aria-label={label.clone()} title={label}/>).root;
			stencil_kit::decorative_icon(ui, icon, b);
			ui.on(b, EventKind::Click, move |app: &mut Tern, _| {
				git::with_repo(app, id, |repo, _| repo.step(delta));
				crate::view::touch::haptic(app, crate::view::touch::Haptic::Selection);
				app.render();
			});
		}
	}
	// Refs, push state, subject, body.
	let (subject, body) = match (&detail, &c.commit, &c.stash) {
		(Some(d), ..) => (d.subject.clone(), d.body.clone()),
		(None, Some(commit), _) => (commit.subject.clone(), commit.summary.clone()),
		(None, None, Some(s)) => (s.message.clone(), String::new()),
		(None, None, None) => (String::new(), String::new()),
	};
	let sec = ui!(&mut app.ui, scroll => <section class="ki-sec ki-msg gp-cmsg"/>).root;
	let chips = ui!(&mut app.ui, sec => <div class="ki-refs"/>).root;
	if let Some(commit) = &c.commit {
		for label in &commit.refs {
			ref_label::mount(app, chips, label, ref_label::Style::Inspector);
		}
	}
	if let Some(stash) = &c.stash {
		let on = stash
			.message
			.strip_prefix("WIP on ")
			.or_else(|| stash.message.strip_prefix("On "))
			.and_then(|r| r.split_once(": "))
			.map(|(b, _)| b.to_owned());
		if let Some(on) = on {
			ui!(&mut app.ui, chips => <span class="gp-np st">{format!("on {on}")}</span>);
		}
	}
	if c.commit.as_ref().is_some_and(|c| c.local) {
		ui!(&mut app.ui, chips => <span class="gp-np"><i:push/>{tr!("git.inspector_detail.not_pushed")}</span>);
	}
	if app.ui.children(chips).is_empty() {
		app.ui.remove(chips);
	}
	let subject = match &c.stash {
		Some(_) => subject
			.split_once(": ")
			.filter(|(lead, _)| lead.starts_with("On ") || lead.starts_with("WIP on "))
			.map_or_else(|| subject.clone(), |(_, s)| s.to_owned()),
		None => subject,
	};
	ui!(&mut app.ui, sec => <h2 class="ki-subject">{subject}</h2>);
	if !body.trim().is_empty() {
		mount_body(app, id, sec, body.trim_end());
	}
	if c.stash.is_none() {
		let loading = c.ai.as_ref().is_some_and(|a| a.state == AiState::Loading);
		let label = if loading {
			tr!("git.inspector_detail.explaining")
		} else {
			tr!("git.inspector_detail.explain_with_ai")
		};
		ui!(&mut app.ui, sec =>
			<button class="gp-explain tp-press" class:busy={loading}
				on:click={move |app: &mut Tern, _| {
					if let Some(root) = git::root(app, id) {
						app.session.repos.ask_ai_commit(&root);
					}
					app.render();
				}}><i:sparkle/><span>{label}</span></button>
		);
		if let Some(ai) = c.ai.as_ref().filter(|a| a.state != AiState::Loading) {
			mount_ai(app, id, sec, ai, c.head);
		}
	}
	// People, SHA and parents.
	match &detail {
		Some(d) => {
			mount_people(app, scroll, d);
			mount_phone_meta(app, id, scroll, d, c.stash.is_some());
			if !d.conflicts.is_empty() {
				mount_conflicts(app, scroll, &d.conflicts);
			}
		},
		None => {
			if let Some(commit) = &c.commit {
				let people = ui!(&mut app.ui, scroll => <section class="ki-sec ki-people"/>).root;
				person(app, people, &commit.author, &commit.email, commit.time, "lg");
			}
		},
	}
	// Files.
	match &detail {
		Some(d) => {
			let entries: Vec<Entry> = d.files.iter().map(Entry::committed).collect();
			mount_files_head(app, id, scroll, &entries, d.files.len(), None);
			files::mount(app, Sheet::Block(id), scroll, ListKind::Commit(c.id.clone()), entries);
		},
		None => mount_skeleton(app, scroll),
	}
	// The pill.
	let pill = ui!(&mut app.ui, sheet =>
		<div class="gp-pill gp-cpill" role="toolbar" aria-label={tr!("git.inspector_detail.value_actions", value = short(&c.id))}/>
	)
	.root;
	if let Some(stash) = &c.stash {
		let index = stash.index;
		let (o1, o2) = (origin.clone(), origin);
		ui!(&mut app.ui, pill =>
			<button class="gp-b tp-press tp-btn" on:click={move |app: &mut Tern, _| {
				git::run(app, &o1, Op::StashApply(index));
				crate::view::touch::haptic(app, crate::view::touch::Haptic::Success);
				app.render();
			}}><i:download/>{tr!("git.inspector_detail.apply")}</button>
		);
		ui!(&mut app.ui, pill =>
			<button class="gp-b gp-prim tp-press tp-btn" on:click={move |app: &mut Tern, _| {
				git::run(app, &o2, Op::StashPop(index));
				crate::view::touch::haptic(app, crate::view::touch::Haptic::Success);
				git::phone_pop(app, id, 1);
			}}><i:rewind/>{tr!("git.inspector_detail.pop")}</button>
		);
		ui!(&mut app.ui, pill =>
			<button class="gp-b gp-bad tp-press tp-btn"
				on:click={move |app: &mut Tern, _| git::pages::drop_stash(app, id, index)}>{tr!("git.inspector_detail.drop")}</button>
		);
	} else {
		// Three peer actions don't fit the island as words beside glyphs:
		// each stands as a glyph over its caption (`.gp-tools`).
		app.ui.add_class(pill, "gp-tools");
		let local = c.commit.as_ref().is_some_and(|c| c.local);
		let commit = c.id.clone();
		let o = origin;
		let branch = {
			let (o, at) = (o.clone(), commit.clone());
			move |app: &mut Tern, _: &mut Event| {
				dialog::open(app, &o, Form::CreateBranch { at: Some(at.clone()) });
			}
		};
		if c.head && local {
			let tag = {
				let (o, at) = (o.clone(), commit.clone());
				move |app: &mut Tern, _: &mut Event| {
					dialog::open(app, &o, Form::CreateTag { at: at.clone() });
				}
			};
			let reword = {
				let d = detail.clone();
				move |app: &mut Tern, _: &mut Event| {
					let (summary, body) = d
						.as_ref()
						.map_or_default(|d| (d.subject.clone(), d.body.clone()));
					dialog::open(app, &o, Form::EditMessage { summary, body });
				}
			};
			phone_btn(app, pill, Icon::Branch, &tr!("git.inspector_detail.branch"), branch);
			phone_btn(app, pill, Icon::Tag, &tr!("git.inspector_detail.tag"), tag);
			phone_btn(app, pill, Icon::Pen, &tr!("git.inspector_detail.reword"), reword);
		} else {
			let checkout = {
				let (o, at) = (o.clone(), commit.clone());
				move |app: &mut Tern, _: &mut Event| {
					git::run(app, &o, Op::CheckoutDetached(at.clone()));
					crate::view::touch::haptic(app, crate::view::touch::Haptic::Success);
					app.render();
				}
			};
			let pick = {
				let (o, at) = (o, commit.clone());
				move |app: &mut Tern, _: &mut Event| {
					git::run(app, &o, Op::CherryPick(at.clone()));
					crate::view::touch::haptic(app, crate::view::touch::Haptic::Success);
					app.render();
				}
			};
			if !c.head {
				phone_btn(app, pill, Icon::Commit, &tr!("git.inspector_detail.checkout"), checkout);
			}
			phone_btn(app, pill, Icon::Branch, &tr!("git.inspector_detail.branch"), branch);
			if !c.head {
				phone_btn(app, pill, Icon::Cherry, &tr!("git.inspector_detail.cherry_pick"), pick);
			}
		}
		ui!(&mut app.ui, pill =>
			<button class="gp-b gp-dots tp-press tp-btn" aria-label={tr!("git.inspector_detail.more_actions")} title={tr!("git.inspector_detail.more_actions")}
				on:click={move |app: &mut Tern, ev| {
					let rect = app.ui.rect(ev.current);
					let groups = git::pages::commit_actions(app, id, &commit);
					git::pages::menu(app, git::pages::Anchor::Above(rect), None, groups);
				}}><i:more/></button>
		);
	}
	if let Some(view) = git::view_mut(app, id) {
		view.inspector.pill = Some(pill);
	}
}

/// A labeled button of the phone's commit pill.
fn phone_btn(
	app: &mut Tern,
	pill: NodeId,
	icon: Icon,
	label: &str,
	f: impl Fn(&mut Tern, &mut Event) + 'static,
) {
	let ui = &mut app.ui;
	let b = ui!(ui, pill => <button class="gp-b tp-press tp-btn"/>).root;
	stencil_kit::decorative_icon(ui, icon, b);
	ui!(ui, b => <span>{label.to_owned()}</span>);
	ui.on(b, EventKind::Click, f);
}

/// The phone's card of the SHA (a tap copies it, its glyph drawing a check)
/// and the parents (or a stash's base): a tap pushes one's page.
fn mount_phone_meta(app: &mut Tern, id: u64, parent: NodeId, d: &CommitDetail, stash: bool) {
	let sha = d.id.clone();
	let r = ui!(&mut app.ui, parent =>
		<section class="ki-sec gp-kv">
			<button ref=sha class="gp-kvr tp-press" aria-label={tr!("git.inspector_detail.copy_sha")}>
				<span class="k">{tr!("git.inspector_detail.sha")}</span>
				<span class="v">{d.id.clone()}</span>
				<span ref=glyph class="gp-kvi"><i:copy/></span>
			</button>
		</section>
	);
	let glyph = r.glyph;
	app.ui
		.on(r.sha, EventKind::Click, move |app: &mut Tern, _| {
			menus::copy(app, &sha);
			crate::view::touch::haptic(app, crate::view::touch::Haptic::Success);
			app.ui.clear_children(glyph);
			ui!(&mut app.ui, glyph => <i:check/>);
			app.ui.add_class(glyph, "done");
			app.ui.after(1500.0, move |app: &mut Tern| {
				if app.ui.contains(glyph) {
					app.ui.clear_children(glyph);
					ui!(&mut app.ui, glyph => <i:copy/>);
					app.ui.remove_class(glyph, "done");
				}
			});
		});
	let shown = if stash {
		&d.parents[..d.parents.len().min(1)]
	} else {
		&d.parents[..]
	};
	let key = if stash {
		tr!("git.inspector_detail.base")
	} else {
		tr!("git.inspector_detail.parent")
	};
	let subjects: Vec<String> = shown
		.iter()
		.map(|p| {
			git::repo(app, id)
				.and_then(|r| r.snap.commits.iter().find(|c| &c.id == p))
				.map_or_default(|c| c.subject.clone())
		})
		.collect();
	for (p, subject) in shown.iter().zip(subjects) {
		let to = p.clone();
		ui!(&mut app.ui, r.root =>
			<button class="gp-kvr tp-press" title={tr!("git.inspector_detail.open_p", p = p)}
				on:click={move |app: &mut Tern, _| git::pages::push_commit(app, id, &to)}>
				<span class="k">{key.as_ref()}</span>
				<span class="v"><b>{short(p).to_owned()}</b>{subject}</span>
				<span class="gp-kvi"><i:chev-r/></span>
			</button>
		);
	}
}

/// The header's AI, jump-to-graph and copy actions.
fn mount_head_actions(app: &mut Tern, id: u64, acts: NodeId, c: &CommitFrame) {
	let loading = c.ai.as_ref().is_some_and(|a| a.state == AiState::Loading);
	let local = c.commit.as_ref().is_some_and(|c| c.local);
	let title = if local {
		tr!("git.inspector_detail.improve_this_message_with_ai")
	} else {
		tr!("git.inspector_detail.explain_this_commit_with_ai")
	};
	let ui = &mut app.ui;
	ui!(ui, acts =>
		<button class="icon-btn ki-ai-btn" class:busy={loading} title={title.clone()} aria-label={title}
			on:click={move |app: &mut Tern, _| {
				if let Some(root) = git::root(app, id) {
					app.session.repos.ask_ai_commit(&root);
				}
				app.render();
			}}>
			<i:sparkle/>
			if loading { <span class="ki-spin"/> }
		</button>
	);
	if c.stash.is_none() && c.commit.is_some() {
		let commit = c.id.clone();
		ui!(ui, acts =>
			<button class="icon-btn" title={tr!("git.inspector_detail.show_in_graph")} aria-label={tr!("git.inspector_detail.show_in_graph")}
				on:click={move |app: &mut Tern, _| {
					git::with_repo(app, id, |repo, _| {
						repo.close_file();
						repo.jump(&commit);
					});
					app.render();
				}}><i:commit/></button>
		);
	}
	let commit = c.id.clone();
	ui!(ui, acts =>
		<button class="icon-btn" title={tr!("git.inspector_detail.copy_commit_sha")} aria-label={tr!("git.inspector_detail.copy_commit_sha")}
			on:click={move |app: &mut Tern, _| menus::copy(app, &commit)}><i:copy/></button>
	);
}

/// Branch, tag and worktree chips of the commit.
fn mount_refs(app: &mut Tern, parent: NodeId, refs: &[RefLabel]) {
	let row = ui!(&mut app.ui, parent => <div class="ki-refs"/>).root;
	for label in refs {
		ref_label::mount(app, row, label, ref_label::Style::Inspector);
	}
}

/// Apply / Pop / Drop for stash `index`.
fn mount_stash_actions(app: &mut Tern, origin: &Origin, parent: NodeId, index: usize) {
	let (apply, pop, remove) = (origin.clone(), origin.clone(), origin.clone());
	ui!(&mut app.ui, parent =>
		<div class="ki-stash-acts">
			<button class="btn sm tint" title={tr!("git.inspector_detail.apply_the_stash_keeping_it")}
				on:click={move |app: &mut Tern, _| {
					git::run(app, &apply, Op::StashApply(index));
					app.render();
				}}><i:download/>{tr!("git.inspector_detail.apply")}</button>
			<button class="btn sm tint" title={tr!("git.inspector_detail.apply_the_stash_and_drop_it")}
				on:click={move |app: &mut Tern, _| {
					git::run(app, &pop, Op::StashPop(index));
					app.render();
				}}><i:rewind/>{tr!("git.inspector_detail.pop")}</button>
			<button class="btn sm bad" title={tr!("git.inspector_detail.delete_the_stash")}
				on:click={move |app: &mut Tern, _| {
					dialog::open(app, &remove, Form::Confirm {
						title:  tr!("git.inspector_detail.drop_stash", stash = format!("stash@{{{index}}}")),
						body:   tr!("git.inspector_detail.the_stashed_changes_are_deleted").into_owned(),
						action: tr!("git.inspector_detail.drop_2").into_owned(),
						danger: true,
						op:     Op::StashDrop(index),
					});
				}}><i:trash/>{tr!("git.inspector_detail.drop")}</button>
		</div>
	);
}

/// The message body box with its expand toggle and resize grip.
fn mount_body(app: &mut Tern, id: u64, parent: NodeId, body: &str) {
	let r = ui!(&mut app.ui, parent =>
		<div class="ki-bodybox">
			<pre ref=body class="ki-body">{body.to_owned()}</pre>
			<div class="ki-msg-foot">
				<button ref=more class="ki-more" on:click={move |app: &mut Tern, _| {
					let Some(m) = msg(app, id) else {
						return;
					};
					m.open = !m.open;
					if m.open {
						m.height = None;
					}
					sync_message(app, id);
				}}>{tr!("git.inspector_detail.show_more")}</button>
				<div ref=grip class="ki-grip" title={tr!("git.inspector_detail.drag_to_resize_double_click_to")}><i/></div>
			</div>
		</div>
	);
	let grip = r.grip;
	app.ui
		.on(grip, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
			let Some(body) = msg(app, id).and_then(|m| m.body) else {
				return;
			};
			// Heights are px at the sheet's zoom (`--tn-zoom`), the pointer
			// moves in window px.
			let z = app.ui.zoom_of(body);
			let h = z.local(app.ui.rect(body).h);
			app.ui.set_pointer_capture(ev.current);
			app.ui.add_class(ev.current, "dragging");
			if let Some(m) = msg(app, id) {
				m.drag = Some((ev.y, h, z));
				m.open = false;
			}
			ev.prevent();
		});
	app.ui
		.on(grip, EventKind::PointerMove, move |app: &mut Tern, ev: &mut Event| {
			let Some(m) = msg(app, id) else {
				return;
			};
			let Some((y0, h0, z)) = m.drag else {
				return;
			};
			m.height = Some((h0 + z.local(ev.y - y0)).clamp(MSG_MIN, MSG_MAX).round());
			sync_message(app, id);
		});
	app.ui
		.on(grip, EventKind::PointerUp, move |app: &mut Tern, ev: &mut Event| {
			if msg(app, id).and_then(|m| m.drag.take()).is_some() {
				app.ui.remove_class(ev.current, "dragging");
				files::refill(app, Sheet::Block(id));
			}
		});
	app.ui
		.on(grip, EventKind::DblClick, move |app: &mut Tern, _| {
			if let Some(m) = msg(app, id) {
				m.height = None;
				m.open = false;
			}
			sync_message(app, id);
		});
	if let Some(m) = msg(app, id) {
		m.body = Some(r.body);
		m.more = Some(r.more);
	}
}

/// Applies block `id`'s message box size and shows the expand toggle
/// when the body overflows (or is expanded).
pub fn sync_message(app: &mut Tern, id: u64) {
	let Some(m) = git::view(app, id).map(|v| &v.inspector.msg) else {
		return;
	};
	let (Some(body), Some(more)) = (m.body, m.more) else {
		return;
	};
	let (open, height) = (m.open, m.height);
	let ui = &mut app.ui;
	match (open, height) {
		(true, _) => {
			ui.style(body)
				.set(P::MaxHeight, K::None)
				.set(P::Height, K::Auto);
		},
		(false, Some(h)) => {
			ui.style(body).set(P::MaxHeight, K::None).set(P::Height, h);
		},
		(false, None) => {
			ui.style(body).clear(P::MaxHeight).clear(P::Height);
		},
	}
	let _ = ui.rect(body);
	let overflow = ui.max_scroll(body)[1] > 0.5;
	ui.toggle_class(body, "cut", !open && overflow);
	ui.toggle_class(more, "show", open || overflow);
	ui.set_text(
		more,
		&if open {
			tr!("git.inspector_detail.show_less")
		} else {
			tr!("git.inspector_detail.show_more")
		},
	);
	ui.set_attr(more, "aria-expanded", if open { "true" } else { "false" });
}

/// A person line: avatar, name, email and date.
fn person(app: &mut Tern, parent: NodeId, name: &str, email: &str, time: i64, size: &str) {
	let row = ui!(&mut app.ui, parent => <div class="ki-person"/>).root;
	avatar::mount(app, row, name, email, size);
	let now = fmt::now();
	ui!(&mut app.ui, row =>
		<div class="who">
			<div class="nm"><b>{name.to_owned()}</b><span class="em">{email.to_owned()}</span></div>
			<div class="when" title={fmt::date(time)}>{tr!("git.inspector_detail.value_value2_ago", value = fmt::date(time), value2 = stencil_time::ago(now, time, stencil_time::Format::COMPACT))}</div>
		</div>
	);
}

/// Author, and the committer when it differs.
fn mount_people(app: &mut Tern, parent: NodeId, d: &CommitDetail) {
	let sec = ui!(&mut app.ui, parent => <section class="ki-sec ki-people"/>).root;
	person(app, sec, &d.author, &d.email, d.time, "lg");
	if d.committer != d.author || d.committer_email != d.email {
		let row = ui!(&mut app.ui, sec => <div class="ki-committer"><span class="k">{tr!("git.inspector_detail.committed_by")}</span></div>).root;
		avatar::mount(app, row, &d.committer, &d.committer_email, "sm");
		ui!(&mut app.ui, row =>
			<span class="v" title={format!("{} <{}>", d.committer, d.committer_email)}>
				<b>{d.committer.clone()}</b>{format!(" · {}", fmt::date(d.commit_time))}
			</span>
		);
	} else if d.commit_time != d.time {
		ui!(&mut app.ui, sec =>
			<div class="ki-committer"><span class="k">{tr!("git.inspector_detail.committed")}</span><span class="v">{fmt::date(d.commit_time)}</span></div>
		);
	}
}

/// The SHA and parents.
fn mount_meta(app: &mut Tern, id: u64, parent: NodeId, d: &CommitDetail, stash: bool) {
	let sha = d.id.clone();
	let r = ui!(&mut app.ui, parent =>
		<section class="ki-sec ki-meta">
			<div class="ki-kv">
				<span class="k">{tr!("git.inspector_detail.sha")}</span>
				<span class="v sha">{d.id.clone()}</span>
				<button class="ki-mini" title={tr!("git.inspector_detail.copy_sha")} aria-label={tr!("git.inspector_detail.copy_sha")}
					on:click={move |app: &mut Tern, _| menus::copy(app, &sha)}><i:copy/></button>
			</div>
			<div class="ki-kv">
				<span class="k">{if stash { tr!("git.inspector_detail.base") } else if d.parents.len() > 1 { tr!("git.inspector_detail.parents") } else { tr!("git.inspector_detail.parent") }}</span>
				<span ref=parents class="v chips"/>
			</div>
		</section>
	);
	if d.parents.is_empty() {
		ui!(&mut app.ui, r.parents => <span class="ki-none">{tr!("git.inspector_detail.none_root_commit")}</span>);
	}
	let shown = if stash {
		&d.parents[..d.parents.len().min(1)]
	} else {
		&d.parents[..]
	};
	for p in shown {
		let to = p.clone();
		ui!(&mut app.ui, r.parents =>
			<button class="ki-sha" title={tr!("git.inspector_detail.jump_to_p", p = p)} on:click={move |app: &mut Tern, _| {
				git::with_repo(app, id, |repo, _| {
					repo.close_file();
					repo.jump(&to);
				});
				app.render();
			}}><i:commit/>{short(p).to_owned()}</button>
		);
	}
}

/// A merge's conflicted paths.
fn mount_conflicts(app: &mut Tern, parent: NodeId, conflicts: &[String]) {
	let r = ui!(&mut app.ui, parent =>
		<section class="ki-sec ki-conf">
			<div class="ttl"><i:warn/>{tr!("git.inspector_detail.conflicts_resolved_in_merge", count = conflicts.len())}</div>
			<ul ref=list/>
		</section>
	);
	for path in conflicts {
		ui!(&mut app.ui, r.list => <li>{path.clone()}</li>);
	}
}

/// The AI panel: spinner, explanation, proposed message or error.
fn mount_ai(app: &mut Tern, id: u64, parent: NodeId, ai: &AiPanel, head: bool) {
	let title = match ai.task {
		AiAsk::Explain => tr!("git.inspector_detail.explanation"),
		AiAsk::Recompose | AiAsk::Compose => tr!("git.inspector_detail.suggested_message"),
	};
	let explanation = match &ai.state {
		AiState::Text(text) => Some(text.clone()),
		_ => None,
	};
	let r = ui!(&mut app.ui, parent =>
		<section class="ki-sec ki-ai">
			<div class="ki-ai-head">
				<i:sparkle/><span class="ttl">{title}</span>
				if let Some(text) = explanation {
					<button class="ki-mini" title={tr!("git.inspector_detail.copy_explanation_as_markdown")} aria-label={tr!("git.inspector_detail.copy_explanation")}
						on:click={move |app: &mut Tern, _| menus::copy(app, &text)}><i:copy/></button>
				}
				<button class="ki-mini" title={tr!("git.inspector_detail.dismiss")} aria-label={tr!("git.inspector_detail.dismiss")} on:click={move |app: &mut Tern, _| {
					git::with_repo(app, id, |repo, _| repo.dismiss_ai());
					app.render();
				}}><i:x/></button>
			</div>
			<div ref=body class="ki-ai-body"/>
		</section>
	);
	let body = r.body;
	match &ai.state {
		AiState::Loading => {
			ui!(&mut app.ui, body =>
				<div class="ki-ai-wait">
					<div class="row"><span class="ki-spin"/>{tr!("git.inspector_detail.reading_the_change")}</div>
					<i class="bar w1"/><i class="bar w2"/><i class="bar w3"/>
				</div>
			);
		},
		AiState::Text(text) => {
			let md = MarkdownView::<Tern>::default()
				.source(text.clone())
				.on_copy(|app: &mut Tern, code: &str| {
					menus::copy(app, code);
				});
			let _ = md.mount(&mut app.ui, body);
		},
		AiState::Message { summary, body: text } => {
			let full = if text.trim().is_empty() {
				summary.clone()
			} else {
				format!("{summary}\n\n{text}")
			};
			let (summary, text) = (summary.clone(), text.clone());
			let r = ui!(&mut app.ui, body =>
				<div class="ki-ai-msg">
					<div class="sum">{summary.clone()}</div>
					if !text.trim().is_empty() { <pre class="bd">{text.clone()}</pre> }
					<div ref=acts class="acts"/>
				</div>
			);
			if head && let Some(origin) = Origin::block(app, id) {
				ui!(&mut app.ui, r.acts =>
					<button class="btn sm accent" title={tr!("git.inspector_detail.reword_head_with_this_message")} on:click={move |app: &mut Tern, _| {
						git::run(app, &origin, Op::Reword { summary: summary.clone(), body: text.clone() });
						app.render();
					}}><i:check/>{tr!("git.inspector_detail.apply")}</button>
				);
			}
			ui!(&mut app.ui, r.acts =>
				<button class="btn sm" on:click={move |app: &mut Tern, _| menus::copy(app, &full)}><i:copy/>{tr!("git.inspector_detail.copy")}</button>
			);
			if !head {
				ui!(&mut app.ui, r.acts => <span class="note">{tr!("git.inspector_detail.only_head_can_be_reworded_here")}</span>);
			}
		},
		AiState::Failed(error) => {
			ui!(&mut app.ui, body => <div class="ki-ai-err"><i:warn/><span>{error.clone()}</span></div>);
		},
	}
}

/// The files header: title and count, the list toggles, then the counts
/// by change kind. `all` is the All files toggle state and whether the tree
/// is still loading (`None`: no toggle).
fn mount_files_head(
	app: &mut Tern,
	id: u64,
	parent: NodeId,
	entries: &[Entry],
	changed: usize,
	all: Option<(bool, bool)>,
) {
	let r = ui!(&mut app.ui, parent =>
		<section class="ki-sec ki-fsec">
			<div class="ki-fhead">
				<span class="ki-ftitle">{tr!("git.inspector_detail.files")}</span>
				<span class="ki-fn">{changed.to_string()}</span>
				<span class="grow"/>
				<span ref=tools class="ki-ftools"/>
			</div>
			<div ref=counts class="ki-counts"/>
		</section>
	);
	if let Some((on, loading)) = all {
		ui!(&mut app.ui, r.tools =>
			<button class="ki-toggle" class:on={on} title={tr!("git.inspector_detail.show_every_file_of_the_commit")}
				on:click={move |app: &mut Tern, _| {
					git::with_repo(app, id, |repo, _| repo.toggle_all_files());
					app.render();
				}}>
				<span class="ki-cb" class:on={on}><i:check/></span>{tr!("git.inspector_detail.all_files")}
				if loading { <span class="ki-spin"/> }
			</button>
		);
	}
	files::mount_mode(app, r.tools, false);
	files::mount_counts(app, r.counts, entries, None);
}

/// Placeholder rows while the detail loads.
fn mount_skeleton(app: &mut Tern, parent: NodeId) {
	ui!(&mut app.ui, parent =>
		<section class="ki-sec ki-skel">
			<i class="bar w2"/><i class="bar w1"/><i class="bar w3"/><i class="bar w2"/>
		</section>
	);
}

// ------------------------------------------------------------------ range

/// What a range frame shows.
#[derive(Clone, Debug, PartialEq)]
pub struct RangeFrame {
	/// Selected ids, newest first.
	pub ids: Vec<Oid>,
	/// The combined detail, once loaded.
	range:   Option<Same<RangeDetail>>,
	/// The selected commits' graph rows.
	commits: Vec<Commit>,
	/// Files as a tree.
	tree:    bool,
}

/// The frame for the selected `ids`.
pub fn range_frame(repo: &RepoSession, ids: &[Oid], tree: bool) -> RangeFrame {
	let newest = ids.first().map(String::as_str);
	let oldest = ids.last().map(String::as_str);
	RangeFrame {
		ids: ids.to_vec(),
		range: repo
			.range
			.as_ref()
			.filter(|r| Some(r.newest.as_str()) == newest && Some(r.oldest.as_str()) == oldest)
			.map(|r| Same(Rc::clone(r))),
		commits: ids
			.iter()
			.filter_map(|id| repo.snap.commits.iter().find(|c| &c.id == id).cloned())
			.collect(),
		tree,
	}
}

/// Mounts a range's header and body into block `id`'s inspector.
pub fn mount_range(app: &mut Tern, id: u64, f: &RangeFrame) {
	let Some(scroll) = git::view(app, id).map(|v| v.inspector.panel.lists.scroll) else {
		return;
	};
	let n = f.ids.len();
	let (newest, oldest) = (f.ids[0].clone(), f.ids[n - 1].clone());
	let span = format!("{}..{}", short(&oldest), short(&newest));
	super::mount_head(app, id, Icon::Layers, &tr!("git.inspector_detail.n_commits", n = n), &span);
	let authors: HashSet<&str> = f.commits.iter().map(|c| c.email.as_str()).collect();
	let (first, last) = (
		f.commits.iter().map(|c| c.time).min().unwrap_or_default(),
		f.commits.iter().map(|c| c.time).max().unwrap_or_default(),
	);
	let now = fmt::now();
	let when = if fmt::short_date(first, now) == fmt::short_date(last, now) {
		fmt::short_date(first, now)
	} else {
		format!("{} – {}", fmt::short_date(first, now), fmt::short_date(last, now))
	};
	let r = ui!(&mut app.ui, scroll =>
		<section class="ki-sec ki-msg ki-range">
			<h2 class="ki-subject">{tr!("git.inspector_detail.n_commits_selected", n = n)}</h2>
			<div class="ki-range-meta">
				<span>{span.clone()}</span>
				<span class="dot">"·"</span>
				<span>{tr!("git.inspector_detail.count_plural_one_author_other_authors", count = authors.len())}</span>
				<span class="dot">"·"</span>
				<span>{when}</span>
			</div>
			<div ref=list class="ki-commits"/>
		</section>
	);
	for c in &f.commits {
		let row =
			ui!(&mut app.ui, r.list => <button class="ki-crow" title={c.subject.clone()}/>).root;
		commit_row::author(app, row, c, "sm");
		commit_row::subject(app, row, c, "s");
		commit_row::sha(app, row, c, "h");
		let commit = c.id.clone();
		app.ui.on(row, EventKind::Click, move |app: &mut Tern, _| {
			// On the phone the commit's page pushes over the range's.
			if crate::view::phone::on(app) {
				git::pages::push_commit(app, id, &commit);
				return;
			}
			git::with_repo(app, id, |repo, _| repo.select_commit(&commit, false, false));
			app.render();
		});
	}
	match &f.range {
		Some(range) => {
			let entries: Vec<Entry> = range.0.files.iter().map(Entry::committed).collect();
			mount_files_head(app, id, scroll, &entries, entries.len(), None);
			files::mount(app, Sheet::Block(id), scroll, ListKind::Range { oldest, newest }, entries);
		},
		None => mount_skeleton(app, scroll),
	}
}
