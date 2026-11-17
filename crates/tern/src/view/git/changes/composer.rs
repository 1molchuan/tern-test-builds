//! The commit composer docked under the working-tree lists: a borderless
//! summary (with its 72-character count) and description, then one action
//! row — "Write it" (compose with AI), the Amend toggle, and the Commit
//! button with its "Commit and push" menu (⌘⏎ commits from either field,
//! ⇧⌘⏎ commits and pushes). Both fields grow with their text (the summary
//! wraps to three lines, the description to ten) and scroll past that.
//! When the form keeps Commit off, the note under the fields says why:
//! nothing staged in a changed tree, or no summary.
//!
//! The fields are the user's: a render writes them when the repository's
//! composer stamp moved (prefill, AI, clearing after a commit), and a field
//! without focus when its text is not the repository's (the composer of
//! another sheet on the repository edited it), never the field being typed
//! in while the stamp is the one already shown.
//!
//! On the phone (git-changes-11, 12) it rests folded into a pill at the
//! foot of the Changes page, as omp's chat composer does: the draft's
//! summary (or "Commit summary…"), ✦ and the white Commit N, under a meter
//! line naming what is staged and what Amend would rewrite. A tap spreads it
//! over the keyboard into the card (summary with its count, description,
//! the ✦ Write it chip that reads Rewrite once there is a message, Amend,
//! and the split Commit N | ⌄ with Commit and push); ⌄ or a tap on the list
//! folds it back, the draft kept. A commit folds it, and its toast offers
//! Push.

use stencil_git::{
	ops::Op,
	repo::{AiAsk, AiState, RepoSession},
};
use stencil_kit::{KeyHandled, MenuItem, SubmitPolicy, TextArea, TextAreaHandle};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, Key, NodeId, ui};

use super::files::Sheet;
use crate::view::{
	Tern,
	git::{self, fmt, menus},
	keymap,
	touch::{self, Haptic},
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
	/// Summary field (one line, wrapped).
	summary: TextAreaHandle,
	/// Character counter.
	count:   NodeId,
	/// Description field.
	body:    TextAreaHandle,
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
	/// Write it's label (Rewrite on the phone once there is a message).
	ai_text: NodeId,
	/// The phone's parts, when it mounted on the phone.
	phone:   Option<Pill>,
}

/// The phone's folded composer: the meter line and the pill.
#[derive(Clone, Copy, Debug)]
struct Pill {
	/// The meter's staged part.
	staged: NodeId,
	/// The meter's amend part.
	amend:  NodeId,
	/// The pill's draft summary or placeholder.
	text:   NodeId,
	/// The pill's Commit button.
	go:     NodeId,
	/// Its label.
	label:  NodeId,
}

impl Refs {
	/// The summary `<textarea>`.
	pub const fn summary(&self) -> NodeId {
		self.summary.input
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
	/// The working tree has changes, staged or not.
	dirty:    bool,
	/// A commit is running.
	busy:     bool,
	/// Compose with AI is running.
	ai:       bool,
	/// Compose with AI failed with this message.
	error:    Option<String>,
	/// The form is empty with changes to commit: Commit generates the
	/// message (staging everything when nothing is staged).
	generate: bool,
	/// The phone's meter and pill: the staged lines' counts, `HEAD`'s short
	/// SHA and whether it is on the upstream (what Amend rewrites), and the
	/// draft's summary.
	phone:    Option<Meter>,
}

/// What the phone's meter and pill show.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Meter {
	/// Staged lines added and removed.
	lines:   (u32, u32),
	/// `HEAD`'s short SHA.
	head:    Option<String>,
	/// `HEAD` is on its upstream already (amending needs a force push).
	pushed:  bool,
	/// The draft's summary.
	summary: String,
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
	let phone = crate::view::phone::on(app);
	let state = State {
		amend:    c.amend,
		len:      c.summary.trim_end().chars().count(),
		can:      repo.can_commit(),
		staged:   repo.snap.working.staged().count(),
		dirty:    repo.snap.working.is_dirty(),
		busy:     repo
			.running
			.iter()
			.any(|p| p.label.starts_with("Commit") || p.label.starts_with("Amend")),
		ai:       ai.is_some_and(|a| a.state == AiState::Loading),
		error:    ai.and_then(|a| match &a.state {
			AiState::Failed(e) => Some(e.clone()),
			_ => None,
		}),
		generate: empty_form(repo) && repo.snap.working.is_dirty(),
		phone:    phone.then(|| meter(repo)),
	};
	// Mounted the other shell's way (the window crossed the phone's width):
	// mount afresh.
	if sheet
		.panel(app)
		.and_then(|p| p.composer.as_ref())
		.is_some_and(|r| r.phone.is_some() != phone)
	{
		unmount(app, sheet);
	}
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
		if moved || (focused != Some(field.input) && app.ui.input_value(field.input) != text.as_str())
		{
			field.set_value(&mut app.ui, text);
		}
	}
	let Some(r) = sheet.panel_mut(app).and_then(|p| p.composer.as_mut()) else {
		return;
	};
	r.stamp = stamp;
	if r.shown.as_ref() == Some(&state) {
		return;
	}
	let was = r.shown.replace(state.clone());
	let r = Refs { shown: None, ..*r };
	apply(app, sheet, &r, &state);
	if phone && was.is_some_and(|w| w.busy) && !state.busy {
		committed(app, sheet);
	}
}

/// The phone's meter and pill for `repo`.
fn meter(repo: &RepoSession) -> Meter {
	let lines = repo
		.snap
		.working
		.files
		.iter()
		.filter_map(|f| f.staged_stat)
		.fold((0, 0), |(a, d), (fa, fd)| (a + fa, d + fd));
	let snap = &repo.snap;
	let pushed = snap
		.branches
		.iter()
		.any(|b| b.current && b.upstream.is_some() && b.ahead == 0);
	Meter {
		lines,
		head: snap
			.head
			.oid()
			.map(|o| stencil_git::model::short(o).to_owned()),
		pushed,
		summary: repo.composer.summary.trim().to_owned(),
	}
}

/// A commit (or amend) ran on the phone: on success, the composer folds and
/// the plain "Committed abc1234" note becomes a toast offering Push; a
/// failure keeps the draft (its error toast says why).
fn committed(app: &mut Tern, sheet: Sheet) {
	let Some(at) = app
		.session
		.toasts
		.iter()
		.position(|t| t.text.starts_with("Committed ") || t.text.starts_with("Amended "))
	else {
		touch::haptic(app, Haptic::Error);
		return;
	};
	let note = app.session.toasts.remove(at);
	touch::haptic(app, Haptic::Success);
	spread(app, sheet, false);
	let Some(repo) = sheet.repo(app) else {
		return;
	};
	let branch = repo.snap.head.branch().unwrap_or("HEAD").to_owned();
	let (verb, sha) = note.text.split_once(' ').unwrap_or((&note.text, ""));
	let title = if note.text.contains("and pushed") {
		format!("{verb} and pushed to {branch}")
	} else {
		format!("{verb} to {branch}")
	};
	let sha = sha.split([' ', ',']).next().unwrap_or_default().to_owned();
	let subject = repo
		.snap
		.commits
		.first()
		.filter(|c| c.id.starts_with(&sha))
		.map_or_default(|c| c.summary.clone());
	let sub = format!("{sha} {subject}").trim().to_owned();
	if note.text.contains("and pushed") || note.text.contains("push failed") {
		stencil_kit::toast_level(&mut app.ui, stencil_kit::ToastLevel::Success, &title, &sub);
		return;
	}
	stencil_kit::toast_action(
		&mut app.ui,
		stencil_kit::ToastLevel::Success,
		&title,
		&sub,
		"Push",
		"",
		move |app: &mut Tern| {
			if let Some(origin) = sheet.origin(app) {
				git::run(app, &origin, Op::Push { force: false });
			}
			touch::haptic(app, Haptic::Light);
			app.render();
		},
	);
}

/// Spreads (`open`) or folds `sheet`'s phone composer; spreading focuses
/// the summary, the draft staying either way.
pub fn spread(app: &mut Tern, sheet: Sheet, open: bool) {
	let Some((root, summary, phone)) = sheet
		.panel(app)
		.and_then(|p| p.composer.as_ref())
		.map(|r| (r.root, r.summary.input, r.phone.is_some()))
	else {
		return;
	};
	if !phone || app.ui.has_class(root, "fold") != open {
		return;
	}
	app.ui.toggle_class(root, "fold", !open);
	if open {
		app.ui.focus(summary);
	} else if app
		.ui
		.focused()
		.is_some_and(|f| app.ui.ancestors(f).any(|a| a == root))
	{
		app.ui.blur();
	}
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
	if let (Some(p), Some(m)) = (r.phone, &s.phone) {
		pill(ui, p, s, m);
		ui.set_text(
			r.ai_text,
			if m.summary.is_empty() {
				"Write it"
			} else {
				"Rewrite"
			},
		);
	}
	let label = if s.busy {
		String::from("Committing…")
	} else if s.ai {
		String::from("Writing message…")
	} else if s.generate {
		String::from("Generate message")
	} else if s.amend {
		String::from(if s.phone.is_some() {
			"Amend"
		} else {
			"Amend commit"
		})
	} else if s.staged == 0 {
		String::from("Nothing to commit")
	} else if s.phone.is_some() {
		format!("Commit {}", s.staged)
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
	} else if let Some(why) = blocked(s) {
		ui!(ui, r.note => <span class="t">{why}</span>);
	} else if s.len > LIMIT {
		ui!(ui, r.note => <span class="t warn">{format!("Summary is {} characters over {LIMIT}.", s.len - LIMIT)}</span>);
	} else {
		ui.remove_class(r.note, "show");
	}
}

/// Why the form keeps Commit off (never while a commit or Write it runs):
/// nothing staged in a changed tree, or a staged commit (or an amend)
/// without a summary. `None` when Commit is on or the tree is clean (its
/// label then reads "Nothing to commit").
const fn blocked(s: &State) -> Option<&'static str> {
	let unstaged = s.staged == 0 && !s.amend;
	if s.can || s.generate || s.busy || s.ai || (unstaged && !s.dirty) {
		None
	} else if unstaged {
		Some("Stage changes to commit them.")
	} else {
		Some("Add a summary to commit.")
	}
}

/// Writes the phone's meter line and pill for `s` (`m`, its phone part).
fn pill(ui: &mut stencil_ui::Ui<Tern>, p: Pill, s: &State, m: &Meter) {
	let staged = if s.staged == 0 {
		String::from("Nothing staged")
	} else {
		format!("● {} staged · +{} −{}", s.staged, m.lines.0, m.lines.1)
	};
	ui.set_text(p.staged, &staged);
	ui.toggle_class(p.staged, "on", s.staged > 0);
	let amend = match (&m.head, s.amend) {
		(Some(sha), true) if m.pushed => format!("Amending {sha} · pushed, needs a force push"),
		(Some(sha), true) => format!("Amending {sha} · not pushed yet"),
		_ => String::from("Amend off"),
	};
	ui.set_text(p.amend, &amend);
	ui.toggle_class(p.amend, "on", s.amend);
	ui.toggle_class(p.amend, "warn", s.amend && m.pushed);
	if m.summary.is_empty() {
		ui.set_text(p.text, "Commit summary…");
		ui.add_class(p.text, "ph");
	} else {
		ui.set_text(p.text, &m.summary);
		ui.remove_class(p.text, "ph");
	}
	let label = if s.busy {
		String::from("Committing…")
	} else if s.ai {
		String::from("Writing…")
	} else if s.amend {
		String::from("Amend")
	} else if s.generate {
		String::from("Generate")
	} else {
		format!("Commit {}", s.staged)
	};
	ui.set_text(p.label, &label);
	ui.toggle_class(p.go, "busy", s.busy || s.ai);
	let off = !(s.can || s.generate) || s.busy || s.ai;
	ui.set_attr(p.go, "disabled", off);
}

/// Mounts the composer into `sheet`'s footer; `stamp` is the stamp treated
/// as shown (one behind the repository's, so the first sync fills the
/// fields).
fn mount(app: &mut Tern, sheet: Sheet, stamp: u64) -> Refs {
	let foot = sheet.panel(app).map_or_default(|p| p.foot);
	let phone = crate::view::phone::on(app);
	let r = ui!(&mut app.ui, foot =>
		<div class="ki-composer">
			<div ref=sum class="ki-cm-sum">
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
					<i:sparkle/><span class="ki-spin"/><span ref=ai_text>"Write it"</span>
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
					<button ref=commit class="btn sm ki-commit" title={commit_title()}
						on:click={move |app: &mut Tern, _| commit(app, sheet, false)}>
						<span class="ki-spin"/><span ref=label>"Commit"</span><span class="kbd">{keymap::chord_label("cmd+enter")}</span>
					</button>
					<button ref=chev class="btn sm ki-chev" title="Commit options" aria-label="Commit options"
						on:click={move |app: &mut Tern, ev| options(app, sheet, ev.current)}><i:chev/></button>
				</div>
			</div>
		</div>
	);
	let summary = TextArea::default()
		.placeholder("Summary")
		.label("Commit summary")
		.spellcheck(false)
		.max_rows(3)
		.submit_policy(SubmitPolicy::Never)
		.on_input(move |app: &mut Tern, text| typed_summary(app, sheet, text))
		.on_key(move |app: &mut Tern, ev| key(app, sheet, ev, true))
		.mount(&mut app.ui, r.sum);
	app.ui.insert_before(r.sum, summary.root, Some(r.count));
	app.ui.add_class(summary.root, "ki-sum-frame");
	app.ui.add_class(summary.input, "ki-summary");
	let body = TextArea::default()
		.placeholder("Why this change…")
		.label("Commit description")
		.spellcheck(false)
		.min_rows(2)
		.max_rows(10)
		.submit_policy(SubmitPolicy::Never)
		.on_input(move |app: &mut Tern, text| {
			if let Some(origin) = sheet.origin(app) {
				app.session
					.repos
					.with(&origin.root, |repo, _| repo.set_body(text));
			}
			sync_every(app);
		})
		.on_key(move |app: &mut Tern, ev| key(app, sheet, ev, false))
		.mount(&mut app.ui, r.body_host);
	app.ui.add_class(body.root, "ki-desc-frame");
	app.ui.add_class(body.input, "ki-desc");
	let phone = phone.then(|| mount_pill(app, sheet, r.root));
	Refs {
		phone,
		ai_text: r.ai_text,
		root: r.root,
		amend: r.amend,
		summary,
		count: r.count,
		body,
		ai: r.ai,
		commit: r.commit,
		label: r.label,
		chev: r.chev,
		note: r.note,
		stamp,
		shown: None,
	}
}

/// Mounts the phone's folded parts into composer `root` (folded): the
/// meter line and the pill over the card, and the card's fold button.
fn mount_pill(app: &mut Tern, sheet: Sheet, root: NodeId) -> Pill {
	// A press on the list folds the card back into the pill.
	if let Some(scroll) = sheet.panel(app).map(|p| p.lists.scroll) {
		app.ui
			.on(scroll, stencil_ui::EventKind::PointerDown, move |app: &mut Tern, _| {
				spread(app, sheet, false);
			});
	}
	let ui = &mut app.ui;
	ui.add_class(root, "kp-cm");
	ui.add_class(root, "fold");
	let first = ui.children(root).first().copied();
	let r = ui!(ui, root =>
		<div ref=meter class="kp-cm-meter" aria-hidden="true">
			<span ref=staged class="st"/>
			<span ref=amend class="am"/>
		</div>
	);
	ui.insert_before(root, r.meter, first);
	let p = ui!(ui, root =>
		<div ref=pill class="kp-cm-pill">
			<button class="kp-cm-open" aria-label="Write the commit message"
				on:click={move |app: &mut Tern, _| spread(app, sheet, true)}>
				<span ref=text class="kp-cm-text ph">"Commit summary…"</span>
			</button>
			<button class="kp-cm-ai tp-press tp-btn" title="Write the message from the staged changes" aria-label="Write the message with AI"
				on:click={move |app: &mut Tern, _| {
					if let Some(origin) = sheet.origin(app) {
						app.session.repos.ask_ai_compose(&origin.root);
					}
					app.render();
				}}><i:sparkle/></button>
			<button ref=go class="kp-cm-go tp-press tp-btn" on:click={move |app: &mut Tern, _| {
				let ready = sheet
					.repo(app)
					.is_some_and(|r| r.composer.amend || !r.composer.summary.trim().is_empty());
				if ready {
					commit(app, sheet, false);
				} else {
					spread(app, sheet, true);
				}
			}}><span class="ki-spin"/><span ref=label>"Commit"</span></button>
		</div>
	);
	ui.insert_before(root, p.pill, first);
	let top = ui!(ui, root =>
		<div class="kp-cm-top">
			<span class="t">"Commit"</span>
			<button class="kp-cm-fold tp-press tp-btn" title="Fold (the draft stays)" aria-label="Fold the composer"
				on:click={move |app: &mut Tern, _| spread(app, sheet, false)}><i:chev/></button>
		</div>
	)
	.root;
	ui.insert_before(root, top, first);
	Pill { staged: r.staged, amend: r.amend, text: p.text, go: p.go, label: p.label }
}

/// The commit button's title: its field keys ([`key`]) for the keyboard in
/// effect.
fn commit_title() -> String {
	let commit = keymap::chord_label("cmd+enter");
	let push = keymap::chord_label("shift+cmd+enter");
	format!("Commit  {commit} · Commit and push  {push}")
}

/// Field keys of `sheet`'s composer: ⌘⏎ commits (⇧ also pushes); Enter in
/// the summary moves to the description.
fn key(app: &mut Tern, sheet: Sheet, ev: &Event, summary: bool) -> KeyHandled {
	if ev.key != Some(Key::Enter) {
		return KeyHandled::Continue;
	}
	if ev.mods.primary || ev.mods.secondary {
		commit(app, sheet, ev.mods.shift);
		KeyHandled::Handled
	} else if summary {
		let body = sheet
			.panel(app)
			.and_then(|p| p.composer.as_ref())
			.map(|r| r.body);
		if let Some(body) = body {
			body.focus(&mut app.ui);
		}
		KeyHandled::Handled
	} else {
		KeyHandled::Continue
	}
}

/// The summary typed into `sheet`'s composer: a subject is one line, so a
/// pasted line break becomes a space (in the field too).
fn typed_summary(app: &mut Tern, sheet: Sheet, text: &str) {
	let flat = text.contains('\n').then(|| text.replace('\n', " "));
	if let Some(flat) = &flat
		&& let Some(field) = sheet
			.panel(app)
			.and_then(|p| p.composer.as_ref())
			.map(|r| r.summary)
	{
		field.set_value(&mut app.ui, flat);
	}
	let text = flat.as_deref().unwrap_or(text);
	if let Some(origin) = sheet.origin(app) {
		app.session
			.repos
			.with(&origin.root, |repo, _| repo.set_summary(text));
	}
	sync_every(app);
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
