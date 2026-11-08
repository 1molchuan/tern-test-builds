//! The commit composer docked under the working-tree lists: a borderless
//! summary (with its 72-character count) and description, then one action
//! row — "Write it" (compose with AI), the Amend toggle, and the Commit
//! button with its "Commit and push" menu (⌘⏎ commits from either field,
//! ⇧⌘⏎ commits and pushes).
//!
//! The fields are the user's: a render writes them when the repository's
//! composer stamp moved (prefill, AI, clearing after a commit), and a field
//! without focus when its text is not the repository's (the composer of
//! another sheet on the repository edited it), never the field being typed
//! in while the stamp is the one already shown.

use stencil_git::repo::{AiAsk, AiState, RepoSession};
use stencil_kit::{KeyHandled, MenuItem, SubmitPolicy, TextArea};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, Key, NodeId, ui};

use super::files::Sheet;
use crate::view::{
	Tern,
	git::{self, fmt, menus},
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

/// Removes `sheet`'s composer (it shows another repository: the next sync
/// mounts a fresh one filled from it).
pub fn unmount(app: &mut Tern, sheet: Sheet) {
	if let Some(r) = sheet.panel_mut(app).and_then(|p| p.composer.take()) {
		app.ui.remove(r.root);
	}
}

/// Mounts, updates or removes `sheet`'s composer with its working-tree
/// frame.
pub fn sync(app: &mut Tern, sheet: Sheet) {
	if !super::shows_wip(app, sheet) {
		unmount(app, sheet);
		return;
	}
	let Some(repo) = sheet.repo(app) else {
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
	if sheet.panel(app).is_some_and(|p| p.composer.is_none()) {
		let refs = mount(app, sheet, stamp.wrapping_sub(1));
		if let Some(p) = sheet.panel_mut(app) {
			p.composer = Some(refs);
		}
	}
	let Some(fields) = sheet
		.panel(app)
		.and_then(|p| p.composer.as_ref())
		.map(|r| (r.stamp, r.summary, r.body))
	else {
		return;
	};
	let moved = fields.0 != stamp;
	let focused = app.ui.focused();
	for (field, text) in [(fields.1, &summary), (fields.2, &body)] {
		if moved || (focused != Some(field) && app.ui.input_value(field) != text.as_str()) {
			app.ui.set_input_value(field, text);
		}
	}
	let Some(r) = sheet.panel_mut(app).and_then(|p| p.composer.as_mut()) else {
		return;
	};
	r.stamp = stamp;
	if r.shown.as_ref() == Some(&state) {
		return;
	}
	r.shown = Some(state.clone());
	let r = Refs { shown: None, ..*r };
	apply(app, sheet, &r, &state);
}

/// Syncs every sheet's composer, so the others on the repository show what
/// was just typed in one.
fn sync_every(app: &mut Tern) {
	let blocks = git::mounted(app).into_iter().map(Sheet::Block);
	for sheet in blocks.chain([Sheet::Changes]) {
		sync(app, sheet);
	}
}

/// Writes `state` into `sheet`'s composer's chrome.
fn apply(app: &mut Tern, sheet: Sheet, r: &Refs, s: &State) {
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
			<button class="ki-mini" title="Dismiss" aria-label="Dismiss" on:click={move |app: &mut Tern, _| {
				if let Some(origin) = sheet.origin(app) {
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

/// Mounts the composer into `sheet`'s footer; `stamp` is the stamp treated
/// as shown (one behind the repository's, so the first sync fills the
/// fields).
fn mount(app: &mut Tern, sheet: Sheet, stamp: u64) -> Refs {
	let foot = sheet.panel(app).map_or_default(|p| p.foot);
	let r = ui!(&mut app.ui, foot =>
		<div class="ki-composer">
			<div class="ki-cm-sum">
				<input ref=summary class="ki-summary" placeholder="Summary" aria-label="Commit summary" spellcheck="false" autocomplete="off"
					on:input={move |app: &mut Tern, ev| {
						let text = app.ui.input_value(ev.target).to_owned();
						if let Some(origin) = sheet.origin(app) {
							app.session.repos.with(&origin.root, |repo, _| repo.set_summary(&text));
						}
						sync_every(app);
					}}
					on:keydown={move |app: &mut Tern, ev| keydown(app, sheet, ev, true)}/>
				<span ref=count class="ki-count72 zero" title="Summary length (72 is the convention)">"0"</span>
			</div>
			<div ref=body_host/>
			<div ref=note class="ki-cm-note"/>
			<div class="ki-cm-act">
				<button ref=ai class="ki-cm-t ai" title="Write the message from the staged changes"
					on:click={move |app: &mut Tern, _| {
						if let Some(origin) = sheet.origin(app) {
							app.session.repos.ask_ai_compose(&origin.root);
						}
						app.render();
					}}>
					<i:sparkle/><span class="ki-spin"/>"Write it"
				</button>
				<button ref=amend class="ki-cm-t amend" role="switch" aria-checked="false" title="Amend the last commit (its message is loaded)"
					on:click={move |app: &mut Tern, _| {
						if let Some(origin) = sheet.origin(app) {
							app.session.repos.with(&origin.root, |repo, _| repo.toggle_amend());
						}
						app.render();
					}}>
					<i:check/>"Amend"
				</button>
				<span class="grow"/>
				<div class="ki-split">
					<button ref=commit class="btn sm ki-commit" title="Commit  ⌘⏎ · Commit and push  ⇧⌘⏎"
						on:click={move |app: &mut Tern, _| commit(app, sheet, false)}>
						<span class="ki-spin"/><span ref=label>"Commit"</span><span class="kbd">"⌘⏎"</span>
					</button>
					<button ref=chev class="btn sm ki-chev" title="Commit options" aria-label="Commit options"
						on:click={move |app: &mut Tern, ev| options(app, sheet, ev.current)}><i:chev/></button>
				</div>
			</div>
		</div>
	);
	let body = TextArea::default()
		.placeholder("Why this change…")
		.label("Commit description")
		.spellcheck(false)
		.submit_policy(SubmitPolicy::Never)
		.on_input(move |app: &mut Tern, text| {
			if let Some(origin) = sheet.origin(app) {
				app.session
					.repos
					.with(&origin.root, |repo, _| repo.set_body(text));
			}
			sync_every(app);
		})
		.on_key(move |app: &mut Tern, ev| {
			if ev.key == Some(Key::Enter) && (ev.mods.primary || ev.mods.secondary) {
				commit(app, sheet, ev.mods.shift);
				KeyHandled::Handled
			} else {
				KeyHandled::Continue
			}
		})
		.mount(&mut app.ui, r.body_host);
	app.ui.add_class(body.root, "ki-desc-frame");
	app.ui.add_class(body.input, "ki-desc");
	Refs {
		root: r.root,
		amend: r.amend,
		summary: r.summary,
		count: r.count,
		body: body.input,
		ai: r.ai,
		commit: r.commit,
		label: r.label,
		chev: r.chev,
		note: r.note,
		stamp,
		shown: None,
	}
}

/// Field keys of `sheet`'s composer: ⌘⏎ commits (⇧ also pushes); Enter in
/// the summary moves to the description.
fn keydown(app: &mut Tern, sheet: Sheet, ev: &mut Event, summary: bool) {
	if ev.key != Some(Key::Enter) {
		return;
	}
	if ev.mods.primary || ev.mods.secondary {
		ev.prevent();
		ev.stop();
		commit(app, sheet, ev.mods.shift);
	} else if summary {
		ev.prevent();
		let body = sheet
			.panel(app)
			.and_then(|p| p.composer.as_ref())
			.map(|r| r.body);
		if let Some(body) = body {
			app.ui.focus(body);
		}
	}
}

/// Commits (and pushes when `push`); an empty form instead generates the
/// message (`omp git`'s empty commit form).
fn commit(app: &mut Tern, sheet: Sheet, push: bool) {
	let Some(origin) = sheet.origin(app) else {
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
fn options(app: &mut Tern, sheet: Sheet, anchor: NodeId) {
	let can = sheet.repo(app).is_some_and(RepoSession::can_commit);
	if !can {
		return;
	}
	let items = vec![
		MenuItem::new("Commit and push")
			.lead(Icon::Push)
			.on_click(move |app: &mut Tern| commit(app, sheet, true)),
		MenuItem::new("Commit")
			.lead(Icon::Check)
			.on_click(move |app: &mut Tern| commit(app, sheet, false)),
	];
	menus::toggle_below(app, anchor, items);
}
