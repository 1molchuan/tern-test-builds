//! History mode's commit list: the commits touching the file, newest
//! first, virtualized like the rows; picking one shows its change.

use std::rc::Rc;

use stencil_git::model::{Commit, short};
use stencil_ui::{NodeId, Tag, ui};

use super::Kraken;
use crate::{
	session::repo::OpenMode,
	view::{avatar, fmt},
};

/// Height of one commit row (px).
const ROW_H: f32 = 58.0;
/// Rows built beyond each edge of the list's viewport.
const OVERSCAN: usize = 6;

/// One built commit row.
#[derive(Clone, Copy, Debug)]
struct Slot {
	/// Commit index.
	idx:  usize,
	/// `.kd-hr`.
	node: NodeId,
	/// Built as the picked commit.
	on:   bool,
}

/// What the history list shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Shown {
	/// Nothing built yet.
	#[default]
	Nothing,
	/// The loading skeleton.
	Skeleton,
	/// This commit list (by pointer).
	List(usize),
}

/// History list state.
#[derive(Default)]
pub struct History {
	/// What the list shows.
	shown:   Shown,
	/// The commits.
	commits: Option<Rc<Vec<Commit>>>,
	/// The list is showing (History mode).
	on:      bool,
	/// Built rows.
	slots:   Vec<Slot>,
	/// Scroller size at the last fill.
	size:    [f32; 2],
}

/// Hides the list and drops its rows.
pub fn reset(app: &mut Kraken) {
	let n = app.diff.n;
	for s in app.diff.history.slots.drain(..) {
		app.ui.remove(s.node);
	}
	app.diff.history = History::default();
	app.ui.remove_class(n.body, "hist");
	app.ui.clear_children(n.hspace);
}

/// Shows the list in History mode and rebuilds it when the commits
/// changed.
pub fn sync(app: &mut Kraken) {
	let n = app.diff.n;
	let (on, commits) =
		super::open(app).map_or((false, None), |o| (o.mode == OpenMode::History, o.history.clone()));
	if on != app.diff.history.on {
		app.diff.history.on = on;
		app.ui.toggle_class(n.body, "hist", on);
	}
	if !on {
		return;
	}
	let key = commits
		.as_ref()
		.map_or(Shown::Skeleton, |c| Shown::List(Rc::as_ptr(c) as usize));
	if app.diff.history.shown != key {
		for s in app.diff.history.slots.drain(..) {
			app.ui.remove(s.node);
		}
		app.ui.clear_children(n.hspace);
		if let Some(list) = &commits {
			app.ui
				.set_style_prop(n.hspace, "height", &format!("{}px", list.len() as f32 * ROW_H));
			app.ui
				.scroll_to(n.hscr, 0.0, 0.0, stencil_ui::ScrollBehavior::Instant);
		} else {
			app.ui.set_style_prop(n.hspace, "height", "auto");
			let ui = &mut app.ui;
			for i in 0..8 {
				let r = ui!(ui, n.hspace => <div class="kd-hr sk"><span class="av"/><span class="l"><span ref=a/><span/></span></div>);
				ui.set_style_prop(r.a, "width", &format!("{}%", 50 + (i * 17) % 40));
				ui.set_style_prop(r.root, "animation-delay", &format!("{}ms", i * 60));
			}
		}
		app.diff.history.shown = key;
		app.diff.history.commits = commits;
	}
	fill(app);
}

/// Refills when the list's scroller changed size.
pub fn refit(app: &mut Kraken) {
	if app.diff.history.on && app.ui.client_size(app.diff.n.hscr) != app.diff.history.size {
		fill(app);
	}
}

/// Builds the commit rows in view, dropping the rest.
pub fn fill(app: &mut Kraken) {
	let n = app.diff.n;
	let Some(commits) = app.diff.history.commits.clone() else {
		return;
	};
	let picked = super::open(app).and_then(|o| o.picked.clone());
	let rect = app.ui.rect(n.hscr);
	let top = app.ui.node(n.hscr).scroll[1];
	app.diff.history.size = app.ui.client_size(n.hscr);
	let len = commits.len();
	let first = ((top / ROW_H).floor() as usize)
		.saturating_sub(OVERSCAN)
		.min(len);
	let last = (((top + rect.h.max(200.0)) / ROW_H).ceil() as usize + OVERSCAN).min(len);
	let mut keep = Vec::new();
	for s in std::mem::take(&mut app.diff.history.slots) {
		let on = picked.as_deref() == Some(commits[s.idx].id.as_str());
		if (first..last).contains(&s.idx) && s.on == on {
			keep.push(s);
		} else {
			app.ui.remove(s.node);
		}
	}
	app.diff.history.slots = keep;
	let now = fmt::now();
	for idx in first..last {
		if app.diff.history.slots.iter().any(|s| s.idx == idx) {
			continue;
		}
		let c = &commits[idx];
		let on = picked.as_deref() == Some(c.id.as_str());
		let node = row(app, n.hspace, c, idx, on, now);
		app.diff.history.slots.push(Slot { idx, node, on });
	}
}

/// Builds the row of commit `c` at index `idx`.
fn row(app: &mut Kraken, space: NodeId, c: &Commit, idx: usize, on: bool, now: i64) -> NodeId {
	let id = c.id.clone();
	let ui = &mut app.ui;
	let node = ui.create(Tag::Div);
	ui.append(space, node);
	let r = ui!(ui, node =>
		<button class="kd-hr" class:on={on} title={format!("{}\n{} · {}", c.subject, c.author, fmt::date(c.time))}
			on:click={move |app: &mut Kraken, _| { app.session.with_repo(|repo, _| repo.pick_history(&id)); app.render(); }}>
			<span ref=av class="kd-hr-av"/>
			<span class="kd-hr-t">
				<span class="s">{c.subject.clone()}</span>
				<span class="m">{c.author.clone()}<span class="dot">"·"</span>{fmt::short_date(c.time, now)}</span>
			</span>
			<span class="kd-hr-sha">{short(&c.id).to_owned()}</span>
		</button>
	);
	ui.add_class(node, "kd-hs");
	ui.set_style_prop(node, "top", &format!("{}px", idx as f32 * ROW_H));
	avatar::mount(app, r.av, &c.author, &c.email, "sm");
	node
}
