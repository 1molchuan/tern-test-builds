//! History mode's commit list: the commits touching the file, newest
//! first, virtualized like the rows; picking one shows its change.

use std::{rc::Rc, time::Duration};

use stencil_git::{
	model::{Commit, short},
	repo::OpenMode,
};
use stencil_ui::{
	Items, NodeId, ScrollBehavior, Tag,
	css::{Length, Property as P},
	ui,
};

use super::{nodes, open, split, surface};
use crate::view::{
	Tern,
	git::{self, avatar, fmt},
};

/// Height of one commit row (px).
const ROW_H: f32 = 48.0;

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
	/// The picked commit the mounted rows show.
	picked:  Option<String>,
}

/// Hides block `id`'s list and drops its rows.
pub fn reset(app: &mut Tern, id: u64) {
	let Some((ui, diff)) = split(app, id) else {
		return;
	};
	diff.history = History::default();
	ui.remove_class(diff.n.body, "hist");
	let list = diff.n.hspace;
	ui.clear_items(list);
	ui.take_items(list);
	ui.clear_children(list);
}

/// Shows block `id`'s list in History mode and rebuilds it when the
/// commits changed.
pub fn sync(app: &mut Tern, id: u64) {
	let Some(n) = nodes(app, id) else {
		return;
	};
	let (on, commits, picked) = open(app, id).map_or((false, None, None), |o| {
		(o.mode == OpenMode::History, o.history.clone(), o.picked.clone())
	});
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
		h.shown = key;
		h.commits.clone_from(&commits);
		h.picked.clone_from(&picked);
		ui.clear_items(n.hspace);
		ui.take_items(n.hspace);
		ui.clear_children(n.hspace);
		if let Some(list) = &commits {
			let stride = ROW_H * ui.current_zoom(n.hspace);
			ui.set_uniform_items(n.hspace, list.len(), stride);
			ui.set_items(n.hspace, Items {
				mount:   Box::new(move |app: &mut Tern, i| row(app, id, i)),
				unmount: Box::new(|app: &mut Tern, _, el| app.ui.remove(el)),
			});
			ui.scroll_to(n.hscr, 0.0, 0.0, ScrollBehavior::Instant);
		} else {
			for i in 0..8_u16 {
				let r = ui!(ui, n.hspace => <div class="kd-hr sk"><span class="av"/><span class="l"><span ref=a/><span/></span></div>);
				ui.style(r.a)
					.set(P::Width, Length::Percent(f32::from(50 + (i * 17) % 40)));
				ui.style(r.root)
					.set(P::AnimationDelay, Duration::from_millis(u64::from(i) * 60));
			}
		}
	} else if h.picked != picked {
		h.picked.clone_from(&picked);
		let Some(list) = &h.commits else {
			return;
		};
		for i in ui.mounted_items(n.hspace) {
			let (Some(el), Some(c)) = (ui.item_element(n.hspace, i), list.get(i)) else {
				continue;
			};
			if let Some(&button) = ui.children(el).first() {
				ui.toggle_class(button, "on", picked.as_deref() == Some(c.id.as_str()));
			}
		}
	}
}

/// Keeps block `id`'s row stride in step with the list's zoom.
pub fn refit(app: &mut Tern, id: u64) {
	let Some(diff) = surface(app, id) else {
		return;
	};
	let (list, len) = (diff.n.hspace, diff.history.commits.as_ref().map(|c| c.len()));
	if diff.history.on
		&& let Some(len) = len
	{
		let stride = ROW_H * app.ui.current_zoom(list);
		app.ui.set_uniform_items(list, len, stride);
	}
}

/// Builds the (detached) row of commit `idx` in block `id`'s list.
fn row(app: &mut Tern, id: u64, idx: usize) -> NodeId {
	let ui = &mut app.ui;
	let node = ui.create(Tag::Div);
	ui.add_class(node, "kd-hs");
	let Some(h) = surface(app, id).map(|d| &d.history) else {
		return node;
	};
	let Some(c) = h.commits.as_ref().and_then(|l| l.get(idx)).cloned() else {
		return node;
	};
	let on = h.picked.as_deref() == Some(c.id.as_str());
	let now = fmt::now();
	let commit = c.id.clone();
	let ui = &mut app.ui;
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
	avatar::mount(app, r.av, &c.author, &c.email, "sm");
	node
}
