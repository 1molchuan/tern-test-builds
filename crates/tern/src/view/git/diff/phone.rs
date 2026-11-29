//! The diff surface on the phone (`html.tn-phone`): a pushed page of its
//! own over the Changes page (or a commit's files), the top bar naming the
//! file ([`super::super::phone_title`]).
//!
//! - One control row under the top bar: the working tree's Unstaged | Staged
//!   sides (the side without a change dims), the whole file or history chip
//!   while one shows, the stats, and View (the options sheet).
//! - A hunk bar pinned over the rows names the change at the top of the view
//!   with its Discard and Stage hunk (or Unstage hunk), 44 px tall, so a hunk's
//!   actions stay at hand while reading it.
//! - A floating thumb bar at the foot steps between the changes (⌃ `1/3` ⌄,
//!   rolling into the next file) beside the white Stage file (Unstage file)
//!   pill, which stages the file and opens the next unstaged one, back to the
//!   Changes page after the last. With lines picked (their −/+ chips), it
//!   becomes the pick's bar: clear, Discard…, Stage N lines.
//!
//! DOM: the row in `.kd-head` (`div.kp-dctl`), the pinned bar `.kp-hpin`
//! over `.kd-cols`, the thumb bar in `.kd-foot` (`div.kp-thumb`).

use stencil_i18n::tr;
use stencil_git::{
	model::{DiffRequest, Scope},
	ops::Op,
	repo::{OpenMode, PendingKind, RowAction},
};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, ui};

use super::{body, head, nodes, open, surface, surface_mut};
use crate::view::{
	Tern,
	git::{self, Origin, changes, fmt, patch_view},
	touch::{self, Haptic},
};

/// What the phone's parts of block `id`'s surface last showed.
#[derive(Default)]
pub struct Phone {
	/// The control row.
	head: Option<HeadKey>,
	/// The thumb bar.
	bar:  Option<BarKey>,
	/// The pinned hunk bar.
	pin:  Option<PinKey>,
}

/// What the control row shows.
#[derive(Clone, Debug, PartialEq, Eq)]
struct HeadKey {
	/// Which trees.
	scope: Scope,
	/// Diff, whole file or history.
	mode:  OpenMode,
	/// Working-tree files: whether the staged and unstaged sides exist.
	sides: Option<(bool, bool)>,
	/// Added / removed lines once the diff loaded.
	stats: Option<(u32, u32)>,
}

/// What the thumb bar shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BarKey {
	/// Reading: the change stepper and, for a working-tree side, the
	/// stage or unstage pill.
	Read {
		/// Current change and change count.
		hunks: (usize, usize),
		/// `Some(staged)` for a working-tree side.
		side:  Option<bool>,
		/// A stage, unstage or discard is running.
		busy:  bool,
	},
	/// Lines picked: clear, Discard… (unstaged), Stage (Unstage) N lines.
	Pick {
		/// Picked change lines.
		lines:  usize,
		/// The pick is on the staged side.
		staged: bool,
	},
}

/// What the pinned hunk bar shows.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PinKey {
	/// The hunk under the top of the view.
	hunk:   usize,
	/// Its header row.
	row:    usize,
	/// Its `@@ … @@` range and context.
	header: String,
	/// Its actions: `Some(staged)` on a working-tree side.
	side:   Option<bool>,
}

/// Forgets what block `id`'s phone parts showed (the surface closed, or
/// the desktop's header took over).
pub fn reset(app: &mut Tern, id: u64) {
	let Some(diff) = surface_mut(app, id) else {
		return;
	};
	let was = std::mem::take(&mut diff.phone);
	let n = diff.n;
	if was.head.is_some() {
		app.ui.clear_children(n.head);
	}
	if was.bar.is_some() {
		app.ui.clear_children(n.foot);
	}
	if was.pin.is_some() {
		app.ui.clear_children(n.pin);
		app.ui.add_class(n.pin, "none");
	}
}

/// The working-tree side block `id`'s open file shows (`Some(staged)`).
fn side(app: &Tern, id: u64) -> Option<bool> {
	match open(app, id)?.request.scope {
		Scope::Staged => Some(true),
		Scope::Unstaged => Some(false),
		_ => None,
	}
}

/// Rebuilds block `id`'s control row when what it shows changed.
pub fn sync_head(app: &mut Tern, id: u64) {
	let Some(repo) = git::repo(app, id) else {
		return;
	};
	let Some(open) = repo.open.as_ref() else {
		return;
	};
	let req = &open.request;
	let doc = open.doc.as_ref().filter(|d| d.request == *req);
	let next = HeadKey {
		scope: req.scope.clone(),
		mode:  open.mode,
		sides: matches!(req.scope, Scope::Staged | Scope::Unstaged).then(|| {
			let file = repo.snap.working.files.iter().find(|f| f.path == req.path);
			file.map_or_default(|f| (f.staged.is_some(), f.unstaged.is_some()))
		}),
		stats: doc.filter(|d| !d.binary).map(|d| (d.adds, d.dels)),
	};
	if surface(app, id).is_some_and(|d| d.phone.head.as_ref() == Some(&next)) {
		return;
	}
	let Some(head) = nodes(app, id).map(|n| n.head) else {
		return;
	};
	let ui = &mut app.ui;
	ui.clear_children(head);
	let r = ui!(ui, head =>
		<div class="kp-dctl">
			<div ref=sides class="kp-sides"/>
			<span class="spacer"/>
			<span ref=stat class="kp-dstat"/>
			<button class="kp-vbtn tp-press tp-btn" title={tr!("git.diff_phone.view_options")} aria-label={tr!("git.diff_phone.view_options")}
				on:click={move |app: &mut Tern, _| super::view_sheet(app, id)}><i:sliders/></button>
		</div>
	);
	if let Some((staged, unstaged)) = next.sides {
		let on_staged = next.scope == Scope::Staged;
		let other = if on_staged { unstaged } else { staged };
		let seg = stencil_kit::Segmented::default()
			.option("unstaged", tr!("git.diff_phone.unstaged"))
			.option("staged", tr!("git.diff_phone.staged"))
			.value(if on_staged { "staged" } else { "unstaged" })
			.on_change(move |app: &mut Tern, value| {
				touch::haptic(app, Haptic::Selection);
				let scope = if value == "staged" {
					Scope::Staged
				} else {
					Scope::Unstaged
				};
				head::toggle_scope(app, id, scope);
			})
			.mount(ui, r.sides);
		ui.add_class(seg.root, "kd-sides");
		ui.toggle_class(seg.root, "locked", !other);
		ui.set_attr(seg.root, "aria-label", tr!("git.diff_phone.side"));
		if !other {
			ui.set_attr(seg.root, "aria-disabled", "true");
			ui.set_attr(seg.root, "title", tr!("git.diff_phone.this_file_has_no_change_on"));
		}
	}
	let mode = match next.mode {
		OpenMode::Diff => None,
		OpenMode::File => Some(tr!("git.diff_phone.whole_file")),
		OpenMode::History => Some(tr!("git.diff_phone.history")),
	};
	if let Some(mode) = mode {
		ui!(ui, r.sides =>
			<button class="kp-mode tp-press tp-btn" title={tr!("git.diff_phone.back_to_the_diff")} aria-label={tr!("git.diff_phone.mode_back_to_the_diff", mode = &mode)}
				on:click={move |app: &mut Tern, _| head::set_mode(app, id, OpenMode::Diff)}>
				{mode}<i:x/>
			</button>
		);
	}
	if let Some((a, d)) = next.stats {
		patch_view::diffstat(
			ui,
			r.stat,
			stencil_diff::patch::Diffstat { added: a as usize, removed: d as usize },
			patch_view::Zeros::Show,
		);
	}
	if let Some(diff) = surface_mut(app, id) {
		diff.phone.head = Some(next);
	}
}

/// Rebuilds block `id`'s thumb bar when what it shows changed.
pub fn sync_bar(app: &mut Tern, id: u64) {
	let next = open(app, id).filter(|o| o.mode == OpenMode::Diff).map(|o| {
		let side = side(app, id);
		if let (false, Some(staged)) = (o.rows.is_empty(), side) {
			return BarKey::Pick { lines: o.line_selection().len(), staged };
		}
		let hunks = o
			.doc
			.as_ref()
			.filter(|d| d.request == o.request)
			.map_or((0, 0), |d| (o.hunk, d.hunks.len()));
		let busy = git::repo(app, id).is_some_and(|r| {
			r.running
				.iter()
				.any(|p| r.pending_kind(p.ticket) == Some(PendingKind::Worktree))
		});
		BarKey::Read { hunks, side, busy }
	});
	let Some(diff) = surface_mut(app, id) else {
		return;
	};
	if diff.phone.bar == next {
		return;
	}
	let (foot, was) = (diff.n.foot, diff.phone.bar);
	diff.phone.bar = next;
	let ui = &mut app.ui;
	ui.clear_children(foot);
	let Some(k) = next else {
		return;
	};
	let morphed = matches!(
		(was, k),
		(Some(BarKey::Read { .. }), BarKey::Pick { .. })
			| (Some(BarKey::Pick { .. }), BarKey::Read { .. })
	);
	let bar = ui!(ui, foot => <div class="kp-thumb" class:morph={morphed} role="toolbar" aria-label={tr!("git.diff_phone.diff_actions")}/>).root;
	match k {
		BarKey::Read { hunks: (cur, n), side, busy } => {
			let label = if n == 0 {
				String::from("0/0")
			} else {
				format!("{}/{n}", cur + 1)
			};
			ui!(ui, bar =>
				<span class="kp-step">
					<button class="kp-tb tp-press tp-btn" title={tr!("git.diff_phone.previous_change")} aria-label={tr!("git.diff_phone.previous_change")}
						on:click={move |app: &mut Tern, _| step(app, id, -1)}><i:chev-up/></button>
					<span class="kp-hn" title={tr!("git.diff_phone.current_change")}>{label}</span>
					<button class="kp-tb tp-press tp-btn" title={tr!("git.diff_phone.next_change_rolls_into_the_next")} aria-label={tr!("git.diff_phone.next_change")}
						on:click={move |app: &mut Tern, _| step(app, id, 1)}><i:chev/></button>
				</span>
			);
			ui!(ui, bar => <span class="spacer"/>);
			if let Some(staged) = side {
				let b = if staged {
					ui!(ui, bar =>
						<button class="kp-primary tp-press tp-btn" title={tr!("git.diff_phone.unstage_the_whole_file_and_open")}
							on:click={move |app: &mut Tern, _| stage_file(app, id)}><i:minus/>{tr!("git.diff_phone.unstage_file")}</button>
					)
					.root
				} else {
					ui!(ui, bar =>
						<button class="kp-primary tp-press tp-btn" title={tr!("git.diff_phone.stage_the_whole_file_and_open")}
							on:click={move |app: &mut Tern, _| stage_file(app, id)}><i:plus/>{tr!("git.diff_phone.stage_file")}</button>
					)
					.root
				};
				if busy {
					ui.set_attr(b, "disabled", true);
				}
			}
		},
		BarKey::Pick { lines, staged } => {
			let count = tr!("git.diff_phone.count_plural_one_line_other_lines", count = lines);
			ui!(ui, bar =>
				<button class="kp-tb tp-press tp-btn" title={tr!("git.diff_phone.clear_the_pick")} aria-label={tr!("git.diff_phone.clear_the_pick")}
					on:click={move |app: &mut Tern, _| {
						git::with_repo(app, id, |repo, _| repo.clear_rows());
						touch::haptic(app, Haptic::Selection);
						app.render();
					}}><i:x/></button>
			);
			if !staged {
				ui!(ui, bar =>
					<button class="kp-quiet bad tp-press tp-btn" title={tr!("git.diff_phone.discard_count_from_the_working_tree", count = &count)}
						on:click={move |app: &mut Tern, _| changes::confirm_rows(app, id)}>{tr!("git.diff_phone.discard")}</button>
				);
			}
			ui!(ui, bar => <span class="spacer"/>);
			let (verb, action) = if staged {
				(tr!("git.diff_phone.unstage"), RowAction::Unstage)
			} else {
				(tr!("git.diff_phone.stage"), RowAction::Stage)
			};
			let b = ui!(ui, bar =>
				<button class="kp-primary tp-press tp-btn" title={format!("{verb} {count}")}
					on:click={move |app: &mut Tern, _| {
						git::with_repo(app, id, |repo, notes| repo.apply_rows(action, notes));
						touch::haptic(app, Haptic::Light);
						app.render();
					}}>{format!("{verb} {count}")}</button>
			)
			.root;
			if lines == 0 {
				ui.set_attr(b, "disabled", true);
			}
		},
	}
}

/// The thumb bar's ⌃ / ⌄: block `id`'s previous or next change, rolling
/// into the adjacent file (a light impact then, a tick otherwise).
fn step(app: &mut Tern, id: u64, delta: isize) {
	let path = open(app, id).map(|o| o.request.path.clone());
	head::hunk(app, id, delta);
	let moved = open(app, id).map(|o| o.request.path.clone()) != path;
	touch::haptic(
		app,
		if moved {
			Haptic::Light
		} else {
			Haptic::Selection
		},
	);
}

/// Stage file (Unstage file): block `id`'s open file goes to the other side
/// with an Undo toast, and the next file of the side it left opens (the
/// Changes page again after the last).
fn stage_file(app: &mut Tern, id: u64) {
	let Some(origin) = Origin::block(app, id) else {
		return;
	};
	let Some((path, scope)) =
		open(app, id).map(|o| (o.request.path.clone(), o.request.scope.clone()))
	else {
		return;
	};
	let staged = scope == Scope::Staged;
	let next = git::repo(app, id).and_then(|repo| {
		let mut side: Vec<&str> = repo
			.snap
			.working
			.files
			.iter()
			.filter(|f| {
				if staged {
					f.staged.is_some()
				} else {
					f.unstaged.is_some()
				}
			})
			.map(|f| f.path.as_str())
			.collect();
		side.sort_unstable();
		let at = side.iter().position(|p| *p == path)?;
		side
			.get(at + 1)
			.or_else(|| at.checked_sub(1).and_then(|i| side.get(i)))
			.map(|p| (*p).to_owned())
	});
	let op = if staged {
		Op::Unstage(vec![path.clone()])
	} else {
		Op::Stage(vec![path.clone()])
	};
	git::run(app, &origin, op);
	touch::haptic(app, Haptic::Light);
	git::with_repo(app, id, |repo, _| match next {
		Some(next) => repo.open_file(
			DiffRequest { path: next, old_path: None, scope, whitespace: Default::default() },
			OpenMode::Diff,
		),
		None => repo.close_file(),
	});
	let (verb, undo) = if staged {
		(tr!("git.diff_phone.unstaged"), Op::Stage(vec![path.clone()]))
	} else {
		(tr!("git.diff_phone.staged"), Op::Unstage(vec![path.clone()]))
	};
	let name = fmt::split_path(&path).1;
	crate::view::phone_sheet::undo_toast(app, &format!("{verb} {name}"), move |app: &mut Tern| {
		git::run(app, &origin, undo.clone());
		app.render();
	});
	app.render();
}

/// Shows the hunk under the top of block `id`'s rows in its pinned bar.
pub fn sync_pin(app: &mut Tern, id: u64) {
	let side = side(app, id);
	let pick = surface(app, id).is_some_and(body::picks);
	let next = body::top_hunk(app, id).map(|(hunk, row, header)| PinKey {
		hunk,
		row,
		header,
		side: side.filter(|_| pick),
	});
	let Some(diff) = surface_mut(app, id) else {
		return;
	};
	if diff.phone.pin == next {
		return;
	}
	let pin = diff.n.pin;
	diff.phone.pin.clone_from(&next);
	let ui = &mut app.ui;
	ui.clear_children(pin);
	ui.toggle_class(pin, "none", next.is_none());
	let Some(k) = next else {
		return;
	};
	let (range, context) = patch_view::hunk_header(&k.header);
	let r = ui!(ui, pin =>
		<div class="kp-hbar">
			<span class="kd-hh">{range}</span>
			<span class="kd-hx">{context.to_owned()}</span>
			<span class="spacer"/>
			<span ref=acts class="kp-hacts"/>
		</div>
	);
	let row = k.row;
	match k.side {
		Some(false) => {
			ui!(ui, r.acts =>
				<button class="kp-hb bad tp-press tp-btn" title={tr!("git.diff_phone.discard_this_hunk_from_the_working")}
					on:click={move |app: &mut Tern, _| body::apply_hunk(app, id, row, RowAction::Discard)}>{tr!("git.diff_phone.discard_2")}</button>
			);
			ui!(ui, r.acts =>
				<button class="kp-hb tp-press tp-btn" title={tr!("git.diff_phone.stage_this_hunk")}
					on:click={move |app: &mut Tern, _| {
						body::apply_hunk(app, id, row, RowAction::Stage);
						touch::haptic(app, Haptic::Light);
					}}>{tr!("git.diff_phone.stage_hunk")}</button>
			);
		},
		Some(true) => {
			ui!(ui, r.acts =>
				<button class="kp-hb tp-press tp-btn" title={tr!("git.diff_phone.unstage_this_hunk")}
					on:click={move |app: &mut Tern, _| {
						body::apply_hunk(app, id, row, RowAction::Unstage);
						touch::haptic(app, Haptic::Light);
					}}>{tr!("git.diff_phone.unstage_hunk")}</button>
			);
		},
		None => {},
	}
}
