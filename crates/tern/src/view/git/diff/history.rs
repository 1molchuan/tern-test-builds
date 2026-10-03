//! History mode's commit list: the commits touching the file, newest
//! first, virtualized like the rows; picking one shows its change.

use std::{rc::Rc, time::Duration};

use stencil_git::{
	model::{Commit, short},
	repo::OpenMode,
};
use stencil_ui::{
	NodeId, ScrollBehavior, Tag,
	css::{Keyword as K, Length, Property as P},
	ui,
};

use super::{nodes, open, split, surface, surface_mut};
use crate::view::{
	Tern,
	git::{self, avatar, fmt},
};

/// Height of one commit row (px).
const ROW_H: f32 = 48.0;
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

/// Hides block `id`'s list and drops its rows.
pub fn reset(app: &mut Tern, id: u64) {
	let Some((ui, diff)) = split(app, id) else {
		return;
	};
	for s in std::mem::take(&mut diff.history).slots {
		ui.remove(s.node);
	}
	ui.remove_class(diff.n.body, "hist");
	ui.clear_children(diff.n.hspace);
}

/// Shows block `id`'s list in History mode and rebuilds it when the
/// commits changed.
pub fn sync(app: &mut Tern, id: u64) {
	let Some(n) = nodes(app, id) else {
		return;
	};
	let (on, commits) =
		open(app, id).map_or((false, None), |o| (o.mode == OpenMode::History, o.history.clone()));
	let Some((ui, diff)) = split(app, id) else {
		return;
	};
	let h = &mut diff.history;
	if on != h.on {
		h.on = on;
		ui.toggle_class(n.body, "hist", on);
	}
	if !on {
		return;
	}
	let key = commits
		.as_ref()
		.map_or(Shown::Skeleton, |c| Shown::List(Rc::as_ptr(c) as usize));
	if h.shown != key {
		for s in h.slots.drain(..) {
			ui.remove(s.node);
		}
		h.shown = key;
		h.commits.clone_from(&commits);
		ui.clear_children(n.hspace);
		if let Some(list) = &commits {
			ui.style(n.hspace).set(P::Height, list.len() as f32 * ROW_H);
			ui.scroll_to(n.hscr, 0.0, 0.0, ScrollBehavior::Instant);
		} else {
			ui.style(n.hspace).set(P::Height, K::Auto);
			for i in 0..8_u16 {
				let r = ui!(ui, n.hspace => <div class="kd-hr sk"><span class="av"/><span class="l"><span ref=a/><span/></span></div>);
				ui.style(r.a)
					.set(P::Width, Length::Percent(f32::from(50 + (i * 17) % 40)));
				ui.style(r.root)
					.set(P::AnimationDelay, Duration::from_millis(u64::from(i) * 60));
			}
		}
	}
	fill(app, id);
}

/// Refills block `id`'s list when its scroller changed size.
pub fn refit(app: &mut Tern, id: u64) {
	let Some(diff) = surface(app, id) else {
		return;
	};
	if diff.history.on && app.ui.client_size(diff.n.hscr) != diff.history.size {
		fill(app, id);
	}
}

/// Builds the commit rows of block `id`'s list in view, dropping the rest.
pub fn fill(app: &mut Tern, id: u64) {
	let _span = tracing::trace_span!("diff_history_fill", id).entered();
	let Some(diff) = surface(app, id) else {
		return;
	};
	let n = diff.n;
	let Some(commits) = diff.history.commits.clone() else {
		return;
	};
	let picked = open(app, id).and_then(|o| o.picked.clone());
	let rect = app.ui.rect(n.hscr);
	let top = app.ui.node(n.hscr).scroll[1];
	let size = app.ui.client_size(n.hscr);
	// Rows are `ROW_H` px at the list's zoom (`--tn-zoom`); offsets are
	// window px.
	let row_h = ROW_H * app.ui.current_zoom(n.hscr);
	let len = commits.len();
	let first = ((top / row_h).floor() as usize)
		.saturating_sub(OVERSCAN)
		.min(len);
	let last = (((top + rect.h.max(200.0)) / row_h).ceil() as usize + OVERSCAN).min(len);
	let Some((ui, diff)) = split(app, id) else {
		return;
	};
	diff.history.size = size;
	let mut keep = Vec::new();
	for s in std::mem::take(&mut diff.history.slots) {
		let on = picked.as_deref() == Some(commits[s.idx].id.as_str());
		if (first..last).contains(&s.idx) && s.on == on {
			keep.push(s);
		} else {
			ui.remove(s.node);
		}
	}
	let now = fmt::now();
	for idx in first..last {
		if keep.iter().any(|s| s.idx == idx) {
			continue;
		}
		let c = &commits[idx];
		let on = picked.as_deref() == Some(c.id.as_str());
		let node = row(app, id, n.hspace, c, idx, on, now);
		keep.push(Slot { idx, node, on });
	}
	if let Some(diff) = surface_mut(app, id) {
		diff.history.slots = keep;
	}
}

/// Builds the row of commit `c` at index `idx` in block `id`'s list.
fn row(
	app: &mut Tern,
	id: u64,
	space: NodeId,
	c: &Commit,
	idx: usize,
	on: bool,
	now: i64,
) -> NodeId {
	let commit = c.id.clone();
	let ui = &mut app.ui;
	let node = ui.create(Tag::Div);
	ui.append(space, node);
	let r = ui!(ui, node =>
		<button class="kd-hr" class:on={on} title={format!("{}\n{} · {}", c.subject, c.author, fmt::date(c.time))}
			on:click={move |app: &mut Tern, _| { git::with_repo(app, id, |repo, _| repo.pick_history(&commit)); app.render(); }}>
			<span ref=av class="kd-hr-av"/>
			<span class="kd-hr-t">
				<span class="s">{c.subject.clone()}</span>
				<span class="m">{c.author.clone()}<span class="dot">"·"</span>{fmt::short_date(c.time, now)}</span>
			</span>
			<span class="kd-hr-sha">{short(&c.id).to_owned()}</span>
		</button>
	);
	ui.add_class(node, "kd-hs");
	ui.style(node).set(P::Top, idx as f32 * ROW_H);
	avatar::mount(app, r.av, &c.author, &c.email, "sm");
	node
}
