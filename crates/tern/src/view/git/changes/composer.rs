//! The commit composer docked under the working-tree lists: a borderless
//! summary (with its 72-character count) and description, then one action
//! row — "Write it" (compose with AI), the Amend toggle, and the Commit
//! button with its "Commit and push" menu (⌘⏎ commits from either field,
//! ⇧⌘⏎ commits and pushes).
//!
//! The fields are the user's: a render writes them only when the
//! repository's composer stamp moved (prefill, AI, clearing after a
//! commit), never while the stamp is the one already shown.

use stencil_git::repo::{AiAsk, AiState, RepoSession};
use stencil_kit::MenuItem;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, Key, NodeId, ui};

use super::{View, origin};
use crate::view::{
	Tern,
	git::{fmt, menus},
};

/// The conventional subject length limit.
const LIMIT: usize = 72;

/// The mounted composer.
#[derive(Debug)]
pub struct Refs {
	/// `.ki-composer`.
	root:    NodeId,
	/// The amend switch row.
	amend:   NodeId,
	/// Summary `<input>`.
	summary: NodeId,
	/// Character counter.
	count:   NodeId,
	/// Description `<textarea>`.
	body:    NodeId,
	/// Compose with AI.
	ai:      NodeId,
	/// Commit button.
	commit:  NodeId,
	/// Its label.
	label:   NodeId,
	/// The options chevron.
	chev:    NodeId,
	/// Over-limit / AI error line.
	note:    NodeId,
	/// The composer stamp the fields show.
	stamp:   u64,
	/// What the chrome last showed.
	shown:   Option<State>,
}

impl Refs {
	/// The summary `<input>`.
	pub const fn summary(&self) -> NodeId {
		self.summary
	}
}

/// Everything the composer shows besides the field text.
#[derive(Clone, Debug, PartialEq, Eq)]
struct State {
	/// Amend is on.
	amend:    bool,
	/// Summary length in characters.
	len:      usize,
	/// Commit is possible.
	can:      bool,
	/// Staged paths.
	staged:   usize,
	/// A commit is running.
	busy:     bool,
	/// Compose with AI is running.
	ai:       bool,
	/// Compose with AI failed with this message.
	error:    Option<String>,
	/// The form is empty with changes to commit: Commit generates the
	/// message (staging everything when nothing is staged).
	generate: bool,
}

/// Removes the composer (the tab shows another repository: the next sync
/// mounts a fresh one filled from it).
pub fn unmount(app: &mut Tern) {
	if let Some(r) = app.git.changes.composer.take() {
		app.ui.remove(r.root);
	}
}

/// Mounts, updates or removes the composer with the working-tree frame.
pub fn sync(app: &mut Tern) {
	let wip = matches!(app.git.changes.shown, Some((_, View::Wip(_))));
	if !wip {
		unmount(app);
		return;
	}
	let Some(repo) = origin(app).and_then(|o| app.session.repos.get(&o.root)) else {
		return;
	};
	let c = &repo.composer;
	let (summary, body, stamp) = (c.summary.clone(), c.body.clone(), c.stamp);
	let ai = repo.ai.as_ref().filter(|a| a.task == AiAsk::Compose);
	let state = State {
		amend:    c.amend,
		len:      c.summary.trim_end().chars().count(),
		can:      repo.can_commit(),
		staged:   repo.snap.working.staged().count(),
		busy:     repo.running.iter().any(|p| p.label.starts_with("Commit")),
		ai:       ai.is_some_and(|a| a.state == AiState::Loading),
		error:    ai.and_then(|a| match &a.state {
			AiState::Failed(e) => Some(e.clone()),
			_ => None,
		}),
		generate: empty_form(repo) && repo.snap.working.is_dirty(),
	};
	if app.git.changes.composer.is_none() {
		let refs = mount(app, stamp.wrapping_sub(1));
		app.git.changes.composer = Some(refs);
	}
	let Some(r) = app.git.changes.composer.as_mut() else {
		return;
	};
	if r.stamp != stamp {
		r.stamp = stamp;
		let (s, b) = (r.summary, r.body);
		app.ui.set_input_value(s, &summary);
		app.ui.set_input_value(b, &body);
	}
	if r.shown.as_ref() == Some(&state) {
		return;
	}
	r.shown = Some(state.clone());
	let r = Refs { shown: None, ..*r };
	apply(app, &r, &state);
}

/// Writes `state` into the composer's chrome.
fn apply(app: &mut Tern, r: &Refs, s: &State) {
	let ui = &mut app.ui;
	ui.toggle_class(r.amend, "on", s.amend);
	ui.set_attr(r.amend, "aria-checked", if s.amend { "true" } else { "false" });
	ui.set_text(r.count, s.len.format_into(&mut std::fmt::NumBuffer::new()));
	ui.toggle_class(r.count, "warn", s.len > LIMIT);
	ui.toggle_class(r.count, "zero", s.len == 0);
	ui.toggle_class(r.ai, "busy", s.ai);
	ui.set_attr(r.ai, "disabled", s.ai || (!s.generate && s.staged == 0 && !s.amend));
	let label = if s.busy {
		String::from("Committing…")
	} else if s.ai {
		String::from("Writing message…")
	} else if s.generate {
		String::from("Generate message")
	} else if s.amend {
		String::from("Amend commit")
	} else if s.staged == 0 {
		String::from("Nothing to commit")
	} else {
		format!("Commit {}", fmt::count(s.staged, "file", "files"))
	};
	ui.set_text(r.label, &label);
	ui.toggle_class(r.commit, "busy", s.busy || s.ai);
	let off = !(s.can || s.generate) || s.busy || s.ai;
	ui.set_attr(r.commit, "disabled", off);
	ui.set_attr(r.chev, "disabled", off);
	ui.clear_children(r.note);
	ui.remove_class(r.note, "err");
	ui.add_class(r.note, "show");
	if let Some(error) = &s.error {
		ui.add_class(r.note, "err");
		ui!(ui, r.note =>
			<span class="t"><i:warn/>{error.clone()}</span>
		);
		ui!(ui, r.note =>
			<button class="ki-mini" title="Dismiss" aria-label="Dismiss" on:click={|app: &mut Tern, _| {
				if let Some(origin) = origin(app) {
					app.session.repos.with(&origin.root, |repo, _| repo.dismiss_ai());
				}
				app.render();
			}}><i:x/></button>
		);
	} else if s.len > LIMIT {
		ui!(ui, r.note => <span class="t warn">{format!("Summary is {} characters over {LIMIT}.", s.len - LIMIT)}</span>);
	} else {
		ui.remove_class(r.note, "show");
	}
}

/// Mounts the composer into the footer; `stamp` is the stamp treated as
/// shown (one behind the repository's, so the first sync fills the
/// fields).
fn mount(app: &mut Tern, stamp: u64) -> Refs {
	let foot = app.git.changes.foot;
	let r = ui!(&mut app.ui, foot =>
		<div class="ki-composer">
			<div class="ki-cm-sum">
				<input ref=summary class="ki-summary" placeholder="Summary" aria-label="Commit summary" spellcheck="false" autocomplete="off"
					on:input={|app: &mut Tern, ev| {
						let text = app.ui.input_value(ev.target).to_owned();
						if let Some(origin) = origin(app) {
							app.session.repos.with(&origin.root, |repo, _| repo.set_summary(&text));
						}
						sync(app);
					}}
					on:keydown={|app: &mut Tern, ev| keydown(app, ev, true)}/>
				<span ref=count class="ki-count72 zero" title="Summary length (72 is the convention)">"0"</span>
			</div>
			<textarea ref=body class="ki-desc" placeholder="Why this change…" aria-label="Commit description" spellcheck="false"
				on:input={|app: &mut Tern, ev| {
					let text = app.ui.input_value(ev.target).to_owned();
					if let Some(origin) = origin(app) {
						app.session.repos.with(&origin.root, |repo, _| repo.set_body(&text));
					}
					sync(app);
				}}
				on:keydown={|app: &mut Tern, ev| keydown(app, ev, false)}/>
			<div ref=note class="ki-cm-note"/>
			<div class="ki-cm-act">
				<button ref=ai class="ki-cm-t ai" title="Write the message from the staged changes"
					on:click={|app: &mut Tern, _| {
						if let Some(origin) = origin(app) {
							app.session.repos.ask_ai_compose(&origin.root);
						}
						app.render();
					}}>
					<i:sparkle/><span class="ki-spin"/>"Write it"
				</button>
				<button ref=amend class="ki-cm-t amend" role="switch" aria-checked="false" title="Amend the last commit (its message is loaded)"
					on:click={|app: &mut Tern, _| {
						if let Some(origin) = origin(app) {
							app.session.repos.with(&origin.root, |repo, _| repo.toggle_amend());
						}
						app.render();
					}}>
					<i:check/>"Amend"
				</button>
				<span class="grow"/>
				<div class="ki-split">
					<button ref=commit class="btn sm ki-commit" title="Commit  ⌘⏎ · Commit and push  ⇧⌘⏎"
						on:click={|app: &mut Tern, _| commit(app, false)}>
						<span class="ki-spin"/><span ref=label>"Commit"</span><span class="kbd">"⌘⏎"</span>
					</button>
					<button ref=chev class="btn sm ki-chev" title="Commit options" aria-label="Commit options"
						on:click={|app: &mut Tern, ev| options(app, ev.current)}><i:chev/></button>
				</div>
			</div>
		</div>
	);
	Refs {
		root: r.root,
		amend: r.amend,
		summary: r.summary,
		count: r.count,
		body: r.body,
		ai: r.ai,
		commit: r.commit,
		label: r.label,
		chev: r.chev,
		note: r.note,
		stamp,
		shown: None,
	}
}

/// Field keys: ⌘⏎ commits (⇧ also pushes); Enter in the summary moves to
/// the description.
fn keydown(app: &mut Tern, ev: &mut Event, summary: bool) {
	if ev.key != Some(Key::Enter) {
		return;
	}
	if ev.mods.primary || ev.mods.secondary {
		ev.prevent();
		ev.stop();
		commit(app, ev.mods.shift);
	} else if summary {
		ev.prevent();
		if let Some(r) = &app.git.changes.composer {
			let body = r.body;
			app.ui.focus(body);
		}
	}
}

/// Commits (and pushes when `push`); an empty form instead generates the
/// message (`omp git`'s empty commit form).
fn commit(app: &mut Tern, push: bool) {
	let Some(origin) = origin(app) else {
		return;
	};
	if app.session.repos.get(&origin.root).is_some_and(empty_form) {
		app.session.repos.ask_ai_compose(&origin.root);
	} else {
		app.session
			.repos
			.with(&origin.root, |repo, notes| repo.commit(push, notes));
	}
	app.render();
}

/// Whether the composer is empty (no summary, no body, not amending).
fn empty_form(repo: &RepoSession) -> bool {
	let c = &repo.composer;
	!c.amend && c.summary.trim().is_empty() && c.body.trim().is_empty()
}

/// The Commit button's options menu.
fn options(app: &mut Tern, anchor: NodeId) {
	let can = origin(app)
		.and_then(|o| app.session.repos.get(&o.root))
		.is_some_and(RepoSession::can_commit);
	if !can {
		return;
	}
	let items = vec![
		MenuItem::new("Commit and push")
			.lead(Icon::Push)
			.on_click(|app: &mut Tern| commit(app, true)),
		MenuItem::new("Commit")
			.lead(Icon::Check)
			.on_click(|app: &mut Tern| commit(app, false)),
	];
	menus::toggle_below(app, anchor, items);
}
