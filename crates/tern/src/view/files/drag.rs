//! Files' drag and drop.
//!
//! **Out.** A primary press on a row arms ([`arm`]); past [`THRESHOLD`] px
//! of travel the rows leave as a system drag carrying the selection when
//! the pressed row is selected, else that row. A local root's drag carries
//! the absolute paths as files, `file://` URLs and shell-quoted text; a
//! remote root's only the text. [`DragState::session`] records what is
//! dragged until `DragEnd`, so drops inside the window know a Files drag
//! (and its host) from a Finder one.
//!
//! **Into the tree.** A folder row (a file row: its folder; the empty area:
//! the root) takes a Files drag of the same host (move, ⌥ copy) or files
//! from outside (same volume move, other volume copy, ⌥ copy, ⌘ move) as
//! one undoable operation ([`filetree::run_op`]). Files from outside onto
//! a remote host's tree are uploaded into that folder instead
//! ([`crate::view::transfer::upload`]: a copy, never overwriting; a host
//! whose Tern takes no files says why in a toast). The target folder's row
//! gets `.drop` (`.ft-body.drop` for the root); rows are never dropped on
//! themselves or into their own descendants. Resting 600 ms on a closed
//! folder opens it; within 24 px of the body's top or bottom edge it
//! scrolls.
//!
//! **Onto a terminal pane** ([`attach_pane_body`]). Files from anywhere,
//! or a Files drag of the pane's host, land in the zones a dragged pane
//! does ([`panedrag::edge_at`]): toward an edge they open in file blocks
//! split off that side; in the center they are typed at the prompt as
//! quoted paths (relative to the pane's directory inside it) plus a space,
//! and the pane takes focus; a browser block opens the first local file. A
//! terminal whose screen shows a live surface (omp's chat) attaches them in
//! the center and on its composer (the surface's dock, `.sf-dock`)
//! instead: the overlay reads *Attach* (*Attach N files*), and
//! the drop pastes the absolute paths, backslash-escaped as macOS terminals
//! type dropped files, so the program can attach them. While the drag is
//! over the pane, `panedrag`'s overlay (`.tn-drop`) shows where it lands:
//! the half a split takes (*Open right*), or the whole pane (*Attach*,
//! *Insert path*, *Open here*). This machine's files onto another host's
//! terminal are copied there first ([`crate::view::upload`]) and handed
//! over as their copies' paths. Any other drag from another host is
//! refused (as is one onto a host whose Tern takes no files), the pane
//! showing `.no-drop` and a `span.tn-nodrop` hint. Drags without files (a
//! pane's `tern-pane:`) pass by unanswered for `panedrag`.
//!
//! **Onto an editor block**, the same, except that the center opens the
//! files (*Open here*): the first in that block (a dirty one splits
//! instead), each next one split off the one before. A document that takes
//! drops itself (the Markdown editor links them) answers first and keeps
//! them.
//!
//! **Onto the New tab button** ([`attach_new_tab`]), files of the current
//! session's host open each in a tab of its own (the button gets `.drop`);
//! another host's are refused.

use std::path::{Path, PathBuf};

use stencil_files::{model::NodeIx, ops::Op};
use stencil_kit::{
	Selection,
	drag::{self, Arm, AutoScroll, Axis},
};
use stencil_ui::{
	DragData, DragOps, DropOp, Event, EventKind, Modifiers, NodeId, PointerButton, TimerId, Ui,
	gfx::Vec2, ui,
};

use super::{
	Tern,
	file::{self, FileRef, Open, Where},
};
use crate::{
	browse, filetree,
	layout::{Dir, Place},
	session::hosts::{self, HostId},
	view::panedrag,
};

/// Pointer travel (px) before a press on a row becomes a drag.
const THRESHOLD: f32 = 4.0;
/// How long a drag rests on a closed folder before it opens (ms).
const SPRING_MS: f64 = 600.0;
/// The band (the sheet's px: a row) at the body's top and bottom edges that
/// scrolls.
const EDGE: f32 = 24.0;
/// The fastest edge scroll (the sheet's px per tick).
const SCROLL_MAX: f32 = 14.0;
/// The most files one drop opens in blocks (the tree's multi-open cap).
const OPEN_MAX: usize = 20;

/// What a drag out of the tree carries, until it ends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DragSession {
	/// The dragged rows' host.
	pub host:  HostId,
	/// Their absolute paths on it.
	pub paths: Vec<PathBuf>,
}

/// An armed press on a row.
struct Press {
	/// Where it started.
	arm:     Arm,
	/// The root's host.
	host:    HostId,
	/// What a drag would carry.
	paths:   Vec<PathBuf>,
	/// The multi-selection the press collapsed, its root and shown tree.
	restore: Option<(Selection<NodeIx>, filetree::RootKey, bool)>,
}

/// The drag's view state (on [`super::TreeView::drag`]).
#[derive(Default)]
pub struct DragState {
	/// An armed press.
	press:       Option<Press>,
	/// The drag out of the tree in progress.
	pub session: Option<DragSession>,
	/// The highlighted target (a row or the body).
	lit:         Option<NodeId>,
	/// A closed folder waiting to spring open, and its timer.
	spring:      Option<(NodeIx, TimerId)>,
	/// Edge scroll state.
	scroll:      AutoScroll,
	/// A drag is over the tree.
	over:        bool,
	/// The pointer, at the last `DragOver`.
	pointer:     Vec2,
	/// The modifiers at the last `DragOver` (a `Drop` carries none).
	mods:        Modifiers,
}

/// Where a drag comes from.
enum Source {
	/// Rows of this window's tree.
	Files(DragSession),
	/// Files from another app (Finder, Mail…): paths on this machine.
	Outside,
}

/// Where a drop into the tree lands.
struct Target {
	/// The folder that receives it.
	dir:    PathBuf,
	/// What highlights: its row, the body for the root, nothing when its
	/// row is scrolled away.
	lit:    Option<NodeId>,
	/// The hovered folder when closed (springs open).
	closed: Option<NodeIx>,
}

/// Mounts drop handling on the tree and the document-level listeners of a
/// drag out.
pub fn attach(app: &mut Tern) {
	let (root, doc) = (app.tree.root, app.ui.body());
	app.ui.on(doc, EventKind::PointerMove, pointermove);
	app.ui
		.on(doc, EventKind::PointerUp, |app: &mut Tern, _: &mut Event| app.tree.drag.press = None);
	app.ui
		.on(doc, EventKind::DragEnd, |app: &mut Tern, _: &mut Event| end(app));
	app.ui.on(root, EventKind::DragEnter, tree_over);
	app.ui.on(root, EventKind::DragOver, tree_over);
	app.ui
		.on(root, EventKind::DragLeave, |app: &mut Tern, _: &mut Event| {
			app.tree.drag.over = false;
			clear_hover(app);
		});
	app.ui.on(root, EventKind::Drop, tree_drop);
}

/// A primary press on row `row`: arms a drag of the selection (when the
/// row is in it) or of the row.
pub fn arm(app: &mut Tern, row: usize, ev: &Event) {
	if ev.button != PointerButton::Primary || ev.mods.secondary {
		return;
	}
	let Some(root) = app.session.files.root() else {
		return;
	};
	let (_, flat, sel) = root.shown();
	let selected = flat.get(row).is_some_and(|r| sel.contains(&r.tail));
	let paths = if selected {
		filetree::paths_of(root, filetree::top_most(root))
	} else {
		filetree::paths_of(root, [row])
	};
	if paths.is_empty() {
		return;
	}
	let restore = (selected && sel.len() > 1)
		.then(|| (sel.clone(), root.key.clone(), root.filter.as_ref().is_some_and(|f| f.answered)));
	app.tree.drag.press = Some(Press {
		arm: Arm::new(Vec2::new(ev.x, ev.y), THRESHOLD, Axis::Both),
		host: root.key.host,
		paths,
		restore,
	});
}

/// Past the threshold, an armed press starts the system drag.
fn pointermove(app: &mut Tern, ev: &mut Event) {
	let Some(press) = &mut app.tree.drag.press else {
		return;
	};
	if !press.arm.advance(Vec2::new(ev.x, ev.y)) {
		return;
	}
	let Some(Press { host, paths, restore, .. }) = app.tree.drag.press.take() else {
		return;
	};
	// The press selected its row alone; the drag carries (and shows) the
	// selection it was part of.
	if let Some((mut sel, key, filtering)) = restore
		&& let Some(root) = app.session.files.root_mut()
		&& root.key == key
		&& root.filter.as_ref().is_some_and(|f| f.answered) == filtering
	{
		let (tree, _, current) = root.shown_mut();
		sel.retain(|key| tree.is_live(*key));
		*current = sel;
		app.session.files.generation += 1;
		super::sync_rows(app, true);
	}
	let text = paths
		.iter()
		.map(|p| browse::shell_quote(&p.to_string_lossy()))
		.collect::<Vec<_>>()
		.join(" ");
	let (data, allowed) = if hosts::on_this_machine(host) {
		let urls = paths
			.iter()
			.filter_map(|p| stencil_os::path::file_url(p))
			.collect();
		(
			DragData { files: paths.clone(), text: Some(text), urls, ..DragData::default() },
			DragOps::ALL,
		)
	} else {
		(DragData { text: Some(text), ..DragData::default() }, DragOps::COPY.with(DropOp::Move))
	};
	app.tree.drag.session = Some(DragSession { host, paths });
	super::flyout::dismiss(app);
	app.ui.start_drag(data, None, allowed);
}

/// The drag out ended (dropped, refused or canceled).
fn end(app: &mut Tern) {
	let d = &mut app.tree.drag;
	d.press = None;
	d.session = None;
	d.over = false;
	clear_hover(app);
}

/// The host of the files `ev` drags (a Files drag's, else this machine's
/// for files from outside); `None` when it drags none.
fn files_host(app: &Tern, ev: &Event) -> Option<HostId> {
	match &app.tree.drag.session {
		Some(s) => Some(s.host),
		None => (ev.kinds.files > 0).then_some(hosts::LOCAL),
	}
}

/// The files drop `ev` carries and their host.
fn dropped(app: &Tern, ev: &Event) -> (HostId, Vec<PathBuf>) {
	match &app.tree.drag.session {
		Some(s) => (s.host, s.paths.clone()),
		None => (hosts::LOCAL, ev.data.as_ref().map_or_default(|d| d.files.clone())),
	}
}

/// What drags `ev`: a Files drag, files from outside, or nothing this
/// module answers.
fn source(app: &Tern, ev: &Event) -> Option<Source> {
	match &app.tree.drag.session {
		Some(s) => Some(Source::Files(s.clone())),
		None if ev.kinds.files > 0 => Some(Source::Outside),
		None => None,
	}
}

/// `want` when the source allows it, else another move or copy it does.
fn pick(want: DropOp, allowed: DragOps) -> Option<DropOp> {
	[want, DropOp::Copy, DropOp::Move]
		.into_iter()
		.find(|&op| allowed.contains(op))
}

/// The operation ⌥ (copy) or ⌘ (move) asks for.
const fn forced(mods: Modifiers) -> Option<DropOp> {
	if mods.alt {
		Some(DropOp::Copy)
	} else if mods.primary {
		Some(DropOp::Move)
	} else {
		None
	}
}

/// Whether `items` may go into `dir` by `op`: never into themselves or
/// their descendants, and a move must move something.
fn valid(items: &[PathBuf], dir: &Path, op: DropOp) -> bool {
	!items.is_empty()
		&& !items.iter().any(|p| dir.starts_with(p))
		&& (op != DropOp::Move || items.iter().any(|p| p.parent() != Some(dir)))
}

// ------------------------------------------------------------ into the tree

/// A drag over the tree: answers it, highlights the target folder, springs
/// closed folders open and scrolls near the edges.
fn tree_over(app: &mut Tern, ev: &mut Event) {
	let Some(src) = source(app, ev) else { return };
	ev.stop();
	let d = &mut app.tree.drag;
	d.over = true;
	d.pointer = Vec2::new(ev.x, ev.y);
	d.mods = ev.mods;
	edge_scroll(app, ev.y);
	let target = target_at(app, ev.target);
	let op = target
		.as_ref()
		.and_then(|t| answer(app, &src, t, ev.allowed, ev.mods));
	ev.set_drop_operation(op);
	let target = target.filter(|_| op.is_some());
	light(app, target.as_ref().and_then(|t| t.lit));
	spring(app, target.and_then(|t| t.closed));
}

/// The operation a drop of `src` on `target` would perform, `None` when
/// refused.
fn answer(
	app: &Tern,
	src: &Source,
	target: &Target,
	allowed: DragOps,
	mods: Modifiers,
) -> Option<DropOp> {
	let root = app.session.files.root()?;
	match src {
		Source::Files(s) => {
			if s.host != root.key.host {
				return None;
			}
			let op = pick(forced(mods).unwrap_or(DropOp::Move), allowed)?;
			valid(&s.paths, &target.dir, op).then_some(op)
		},
		Source::Outside => {
			if !hosts::on_this_machine(root.key.host) {
				// An upload: a copy (the drop says why a host can't).
				return uploads().then(|| pick(DropOp::Copy, allowed)).flatten();
			}
			// Paths show only on drop: the volume check comes then.
			pick(forced(mods).unwrap_or(DropOp::Move), allowed)
		},
	}
}

/// Whether files from outside dropped on a remote host's tree upload there
/// (desktop windows).
const fn uploads() -> bool {
	cfg!(desktop)
}

/// The folder a drop on element `node` lands in.
fn target_at(app: &Tern, node: NodeId) -> Option<Target> {
	let root = app.session.files.root()?;
	let items = app.tree.items?;
	let body = app.tree.body;
	let row = app.ui.item_index(items, node).or_else(|| {
		app.ui.closest(node, ".ft-stuck").and_then(|n| {
			app.ui
				.attr(n, "data-row")
				.and_then(|v| v.text())
				.and_then(|t| t.parse().ok())
		})
	});
	let (tree, flat, _) = root.shown();
	let Some(r) = row.and_then(|i| flat.get(i)) else {
		return Some(Target { dir: root.key.path.clone(), lit: Some(body), closed: None });
	};
	if tree.kind(r.tail).is_dir() {
		let i = row?;
		return Some(Target {
			dir:    root.abs(&tree.rel(r.tail)),
			lit:    app.ui.item_element(items, i),
			closed: (!tree.is_open(r.tail)).then_some(r.tail),
		});
	}
	let parent = tree.parent(r.node);
	let lit = if parent == tree.root() {
		Some(body)
	} else {
		flat
			.find(tree, parent)
			.and_then(|p| app.ui.item_element(items, p))
	};
	Some(Target { dir: root.abs(&tree.rel(parent)), lit, closed: None })
}

/// Moves the `.drop` highlight to `node` (a row or the body), or clears it.
fn light(app: &mut Tern, node: Option<NodeId>) {
	let d = &mut app.tree.drag;
	if d.lit == node {
		return;
	}
	if let Some(old) = std::mem::replace(&mut d.lit, node) {
		app.ui.remove_class(old, "drop");
	}
	if let Some(new) = node {
		app.ui.add_class(new, "drop");
	}
}

/// Clears the highlight, the spring and the edge scroll.
fn clear_hover(app: &mut Tern) {
	light(app, None);
	spring(app, None);
	app.tree.drag.scroll.stop(&mut app.ui);
}

/// Keeps closed folder `node` waiting to open, or cancels the wait.
fn spring(app: &mut Tern, node: Option<NodeIx>) {
	if app.tree.drag.spring.map(|(n, _)| n) == node {
		return;
	}
	if let Some((_, timer)) = app.tree.drag.spring.take() {
		app.ui.cancel_timer(timer);
	}
	let Some(node) = node else { return };
	let timer = app.ui.after(SPRING_MS, move |app: &mut Tern| {
		if app.tree.drag.spring.is_none_or(|(n, _)| n != node) || !app.tree.drag.over {
			return;
		}
		app.tree.drag.spring = None;
		let row = app.session.files.root().and_then(|r| {
			let (tree, flat, _) = r.shown();
			flat.find(tree, node).filter(|_| !tree.is_open(node))
		});
		if let Some(i) = row {
			super::input::toggle_row(app, i, false);
		}
	});
	app.tree.drag.spring = Some((node, timer));
}

/// Sets the edge scroll speed for a pointer at `y`, starting the tick.
fn edge_scroll(app: &mut Tern, y: f32) {
	let r = app.ui.rect(app.tree.body);
	let z = super::zoom::factor(app);
	let speed = drag::edge_speed(y, r.y, r.h, z, EDGE, SCROLL_MAX);
	app.tree.drag.scroll.update(&mut app.ui, speed, tick);
}

/// One edge scroll step; the highlight follows the row now under the
/// pointer.
fn tick(app: &mut Tern) {
	let speed = app.tree.drag.scroll.tick();
	if speed == 0.0 || !app.tree.drag.over {
		return;
	}
	let body = app.tree.body;
	if drag::scroll(&mut app.ui, body, speed) {
		super::rows::scrolled(app);
		let (x, y) = (app.tree.drag.pointer.x, app.tree.drag.pointer.y);
		let lit = app
			.ui
			.hit_test(x, y)
			.and_then(|n| target_at(app, n))
			.and_then(|t| t.lit);
		if app.tree.drag.lit.is_some() {
			light(app, lit);
		}
	}
	app.tree.drag.scroll.update(&mut app.ui, speed, tick);
}

/// A drop on the tree: moves or copies into the target folder.
fn tree_drop(app: &mut Tern, ev: &mut Event) {
	let src = match &app.tree.drag.session {
		Some(s) => Source::Files(s.clone()),
		None => Source::Outside,
	};
	let files = ev.data.as_ref().map_or_default(|d| d.files.clone());
	if matches!(src, Source::Outside) && files.is_empty() {
		return;
	}
	ev.stop();
	let node = app.ui.hit_test(ev.x, ev.y).unwrap_or(ev.target);
	let target = target_at(app, node);
	let mods = app.tree.drag.mods;
	app.tree.drag.over = false;
	clear_hover(app);
	let (Some(target), Some(performed)) = (target, ev.drop_operation()) else {
		finish_tree(app, drag::Finish::Cancel(None));
		return;
	};
	let Some(root) = app.session.files.root() else {
		return;
	};
	let single = [DropOp::Copy, DropOp::Move]
		.into_iter()
		.filter(|&op| ev.allowed.contains(op))
		.count()
		== 1;
	let (items, op) = match src {
		Source::Files(s) => {
			if s.host != root.key.host {
				return;
			}
			let op = if single {
				performed
			} else {
				forced(mods).unwrap_or(DropOp::Move)
			};
			(s.paths, op)
		},
		Source::Outside => {
			if !hosts::on_this_machine(root.key.host) {
				let host = root.key.host;
				#[cfg(desktop)]
				crate::view::transfer::upload(
					app,
					host,
					files,
					target.dir.to_string_lossy().into_owned(),
					None,
				);
				#[cfg(not(desktop))]
				let _ = (host, files);
				return;
			}
			let op = match forced(mods) {
				_ if single => performed,
				Some(op) => op,
				None if same_volume(&files, &target.dir) => DropOp::Move,
				None => DropOp::Copy,
			};
			(files, op)
		},
	};
	if !valid(&items, &target.dir, op) {
		return;
	}
	let label = label(op, &items, &target.dir);
	let into = target.dir;
	let op = match op {
		DropOp::Copy | DropOp::Link => Op::Copy { items, into },
		DropOp::Move => Op::Move { items, into },
	};
	finish_tree(app, drag::Finish::Commit(Some((op, label))));
}

/// Applies a validated file drop or clears a refused target.
fn finish_tree(app: &mut Tern, outcome: drag::Finish<Option<(Op, String)>>) {
	drag::finish(
		app,
		outcome,
		|app, operation| {
			if let Some((op, label)) = operation {
				filetree::run_op(&mut app.session, op, label, false, false);
				app.render_files();
			}
		},
		|app, _| clear_hover(app),
		None,
	);
}

/// The toast's headline: "Moved 3 items to src", "Copied a.rs to src".
fn label(op: DropOp, items: &[PathBuf], dir: &Path) -> String {
	let verb = if op == DropOp::Move {
		"Moved"
	} else {
		"Copied"
	};
	let what = match items {
		[one] => one
			.file_name()
			.map_or_else(|| one.display().to_string(), |n| n.to_string_lossy().into_owned()),
		many => format!("{} items", many.len()),
	};
	let to = dir
		.file_name()
		.map_or_else(|| dir.display().to_string(), |n| n.to_string_lossy().into_owned());
	stencil_i18n::tr!(
		"files_carly.files_drag.verb_what_to_to",
		verb = stencil_i18n::Arg::display(&verb),
		what = stencil_i18n::Arg::display(&what),
		to = stencil_i18n::Arg::display(&to)
	)
}

/// Whether every one of `items` is on `dir`'s volume (Finder's rule: a
/// drop there moves, from another volume copies).
#[cfg(unix)]
fn same_volume(items: &[PathBuf], dir: &Path) -> bool {
	use std::os::unix::fs::MetadataExt;
	let Ok(dev) = std::fs::metadata(dir).map(|m| m.dev()) else {
		return false;
	};
	items
		.iter()
		.all(|p| std::fs::symlink_metadata(p).is_ok_and(|m| m.dev() == dev))
}

/// Whether every one of `items` is on `dir`'s volume (its drive or share).
#[cfg(not(unix))]
fn same_volume(items: &[PathBuf], dir: &Path) -> bool {
	fn volume(p: &Path) -> Option<std::path::Component<'_>> {
		p.components().next()
	}
	items.iter().all(|p| volume(p) == volume(dir))
}

// ------------------------------------------------------------ onto a pane

/// Makes pane `pane`'s body (`.tn-body`) take dropped files: typed at a
/// terminal's prompt, opened by a browser block.
pub fn attach_pane_body(ui: &mut Ui<Tern>, body: NodeId, pane: u64) {
	ui.on(body, EventKind::DragEnter, move |app: &mut Tern, ev: &mut Event| {
		pane_over(app, pane, body, ev);
	});
	ui.on(body, EventKind::DragOver, move |app: &mut Tern, ev: &mut Event| {
		pane_over(app, pane, body, ev);
	});
	ui.on(body, EventKind::DragLeave, move |app: &mut Tern, _: &mut Event| pane_leave(app, pane));
	ui.on(body, EventKind::Drop, move |app: &mut Tern, ev: &mut Event| {
		pane_drop(app, pane, body, ev);
	});
}

/// Whether pane `pane` takes the drag (`Err`: the refusal's hint); `None`
/// when the drag is not one for it to answer (no files, an editor block).
fn pane_verdict(app: &Tern, pane: u64, ev: &Event) -> Option<Result<(), String>> {
	let p = app.session.pane(pane)?;
	// The document inside answered (and takes the drop) itself; a canvas
	// takes images, image files and text wherever they land on it.
	if (p.file().is_some() && ev.is_prevented()) || p.canvas().is_some() {
		return None;
	}
	let from = files_host(app, ev)?;
	let at = hosts::host_of(pane);
	if p.page().is_some() {
		return hosts::on_this_machine(from).then_some(Ok(()));
	}
	match reach(from, at, app.tree.drag.session.is_some(), p.term.is_some()) {
		Some(Reach::There) => Some(Ok(())),
		#[cfg(native)]
		Some(Reach::Upload) => Some(crate::view::upload::client(app, at, "attach").map(drop)),
		_ => {
			Some(Err(format!("Files on {} aren't on {}", host_label(app, from), host_label(app, at))))
		},
	}
}

/// How dropped files reach a pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reach {
	/// By their paths: they are on the pane's host.
	There,
	/// Copied to the pane's host first ([`crate::view::upload`]).
	Upload,
}

/// How files on host `from` (`tree`: a Files drag's, else another app's)
/// reach a pane on host `at` (`term`: a terminal): on its host by their
/// paths, those of a remote host only from its own tree; this machine's
/// onto another host's terminal by an upload. `None`: they can't.
const fn reach(from: HostId, at: HostId, tree: bool, term: bool) -> Option<Reach> {
	let local = hosts::on_this_machine(from);
	if from == at && (local || tree) {
		Some(Reach::There)
	} else if local && term {
		Some(Reach::Upload)
	} else {
		None
	}
}

/// How a hint names `host`.
fn host_label(app: &Tern, host: HostId) -> String {
	if hosts::on_this_machine(host) {
		return String::from(hosts::THIS_MACHINE);
	}
	app.session
		.host(host)
		.map_or_else(|| String::from("the other host"), |h| h.name.clone())
}

/// The edge of pane `pane` a drop at `ev`'s point splits (`None`: the pane
/// takes it), as a dragged pane's would ([`panedrag::edge_at`]). Only a
/// pane on the files' host splits (a tab holds one host's blocks), a
/// picture in picture never does, and neither does a drop on omp's
/// composer.
fn pane_edge(app: &mut Tern, pane: u64, body: NodeId, ev: &Event) -> Option<Dir> {
	if files_host(app, ev) != Some(hosts::host_of(pane))
		|| app.session.is_pip(pane)
		|| on_composer(app, pane, ev.target)
	{
		return None;
	}
	let r = app.ui.rect(app.stage.pane_root(pane).unwrap_or(body));
	(r.w > 0.0 && r.h > 0.0)
		.then(|| panedrag::edge_at((ev.x - r.x) / r.w, (ev.y - r.y) / r.h))
		.flatten()
}

/// The text handing pane `pane`'s program `paths`, dropped or pasted.
///
/// Attachments for a TSP program such as omp ([`browse::attach_text`]),
/// else the paths typed at its prompt, shell-quoted, a space after
/// ([`browse::insert_text`]). `None` when the pane is gone.
pub fn paths_text(app: &Tern, pane: u64, paths: &[PathBuf]) -> Option<String> {
	let cwd = &app.session.pane(pane)?.dir.path;
	Some(if has_surface(app, pane) {
		browse::attach_text(cwd, paths)
	} else {
		let mut text = browse::insert_text(cwd, paths);
		text.push(' ');
		text
	})
}

/// Whether `node` is in the dock of pane `pane`'s live surface (omp's
/// composer, at the pane's bottom edge): files dropped there attach
/// wherever it sits, as they would dropped on any chat's input.
fn on_composer(app: &Tern, pane: u64, node: NodeId) -> bool {
	has_surface(app, pane)
		&& app
			.ui
			.inclusive_ancestors(node)
			.any(|n| app.ui.has_class(n, "sf-dock"))
}

/// Whether pane `pane` is a terminal whose screen shows a live surface (a
/// TSP program such as omp owns it): its center and composer take drops as
/// attachments.
fn has_surface(app: &Tern, pane: u64) -> bool {
	app.session
		.pane(pane)
		.and_then(|p| p.term.as_ref())
		.is_some_and(|t| t.screen().surfaces().live().is_some())
}

/// Where a drop on pane `pane` lands (an edge, or the pane: `Swap`) and
/// what the overlay calls it.
fn pane_zone(app: &mut Tern, pane: u64, body: NodeId, ev: &Event) -> (Place, String) {
	if let Some(dir) = pane_edge(app, pane, body, ev) {
		let side = match dir {
			Dir::Left => "left",
			Dir::Right => "right",
			Dir::Up => "above",
			Dir::Down => "below",
		};
		return (
			Place::Edge(dir),
			stencil_i18n::tr!(
				"files_carly.files_drag.open_side",
				side = stencil_i18n::Arg::display(&side)
			),
		);
	}
	if app
		.session
		.pane(pane)
		.is_some_and(|p| p.page().is_some() || p.file().is_some())
	{
		return (Place::Swap, stencil_i18n::tr!("files_carly.files_drag.open_here").into_owned());
	}
	let n = app
		.tree
		.drag
		.session
		.as_ref()
		.map_or(ev.kinds.files, |s| s.paths.len());
	let attach = has_surface(app, pane);
	(
		Place::Swap,
		if attach && n > 1 {
			stencil_i18n::tr!("files_carly.files_drag.attach_n_files", n = n)
		} else if attach {
			stencil_i18n::tr!("files_carly.files_drag.attach").into_owned()
		} else if n > 1 {
			stencil_i18n::tr!("files_carly.files_drag.insert_n_paths", n = n)
		} else {
			stencil_i18n::tr!("files_carly.files_drag.insert_path").into_owned()
		},
	)
}

/// A drag over pane `pane`'s body: accepts files, showing where they land
/// (the `panedrag` overlay), or refuses another host's with a hint.
fn pane_over(app: &mut Tern, pane: u64, body: NodeId, ev: &mut Event) {
	let Some(verdict) = pane_verdict(app, pane, ev) else {
		return;
	};
	ev.stop();
	match verdict {
		Ok(()) => {
			ev.set_drop_operation(pick(DropOp::Copy, ev.allowed));
			refusing(app, pane, false);
			let (place, label) = pane_zone(app, pane, body, ev);
			panedrag::show_on_pane(app, Some((pane, place, &label)));
		},
		Err(hint) => {
			ev.set_drop_operation(None);
			panedrag::show_on_pane(app, None);
			let span = app
				.ui
				.children(body)
				.iter()
				.copied()
				.find(|&n| app.ui.has_class(n, "tn-nodrop"));
			let span = span.unwrap_or_else(|| {
				let ui = &mut app.ui;
				ui!(ui, body => <span class="tn-nodrop" aria-live="polite"/>).root
			});
			app.ui.set_text(span, &hint);
			refusing(app, pane, true);
		},
	}
}

/// Shows pane `pane` refusing the drag (its `.no-drop` hint) or not.
fn refusing(app: &mut Tern, pane: u64, on: bool) {
	if let Some(root) = app.stage.pane_root(pane) {
		app.ui.toggle_class(root, "no-drop", on);
	}
}

/// The drag left pane `pane`'s body: its hint goes, and the overlay when
/// it shows this pane's zone (the next pane's enter comes first and its
/// over re-shows one).
fn pane_leave(app: &mut Tern, pane: u64) {
	refusing(app, pane, false);
	if panedrag::zone_pane(app) == Some(pane) {
		panedrag::show_on_pane(app, None);
	}
}

/// A drop on pane `pane`: on an edge, opens the files in blocks split off
/// that side (the last one focused); else types the paths (a browser block
/// opens the first) and focuses the pane. The keys follow (see
/// [`keys_to_pane`]).
fn pane_drop(app: &mut Tern, pane: u64, body: NodeId, ev: &mut Event) {
	let Some(verdict) = pane_verdict(app, pane, ev) else {
		return;
	};
	ev.stop();
	refusing(app, pane, false);
	panedrag::show_on_pane(app, None);
	if verdict.is_err() {
		return;
	}
	let (host, paths) = dropped(app, ev);
	let edge = pane_edge(app, pane, body, ev);
	let Some(p) = app.session.pane(pane) else {
		return;
	};
	let editor = p.file().is_some();
	// An edge splits; an editor block's center shows the first file itself.
	let opens = edge
		.map(|dir| Where::Split(pane, dir))
		.or_else(|| editor.then_some(Where::Replace(pane)));
	if let Some(first) = opens {
		// Relative paths read from the pane's directory, as its shell would
		// read them typed.
		let files: Vec<PathBuf> = paths
			.iter()
			.map(|path| crate::pathlink::join(&p.dir.path, path))
			.collect();
		let dir = edge.unwrap_or(Dir::Right);
		if open_files(app, host, &files, |last| last.map_or(first, |l| Where::Split(l, dir))) {
			keys_to_pane(app);
			return;
		}
	}
	if editor {
		return;
	}
	let Some(first) = paths.first() else { return };
	let Some(p) = app.session.pane(pane) else {
		return;
	};
	if p.page().is_some() {
		if let Some(url) = stencil_os::path::file_url(first) {
			app.session.navigate(pane, &url);
		}
	} else if host != hosts::host_of(pane) {
		// This machine's files onto another host's terminal (the verdict
		// lets no other through): their copies there are handed over.
		#[cfg(native)]
		{
			use crate::view::upload::{self, Target};
			upload::start(app, hosts::host_of(pane), paths, Target::Pane { pane, paste: false });
		}
		crate::view::stage::drop_ripple(app, pane, ev.x, ev.y);
	} else if let Some(text) = paths_text(app, pane, &paths) {
		app.paste_into(pane, &text, Vec::new());
		crate::view::stage::drop_ripple(app, pane, ev.x, ev.y);
	}
	app.session.focus(pane);
	keys_to_pane(app);
}

/// Gives the focused pane the keys after a drop: a tree that held them
/// (a drag out of it) lets go, so typing goes where the files went.
fn keys_to_pane(app: &mut Tern) {
	if super::has_focus(app) {
		app.ui.blur();
	}
	app.render();
	crate::view::stage::focus_grid(app);
}

/// Opens the files among `paths` (on `host`) in file blocks, each where
/// `how` says given the block the one before opened in (`None` for the
/// first). At most [`OPEN_MAX`] (the tree's multi-open); false when none
/// opened (folders never open in blocks); one a plugin's route took
/// counts as opened.
fn open_files(
	app: &mut Tern,
	host: HostId,
	paths: &[PathBuf],
	how: impl Fn(Option<u64>) -> Where,
) -> bool {
	let (mut last, mut taken) = (None, false);
	for path in paths.iter().filter(|p| !is_folder(host, p)).take(OPEN_MAX) {
		let open = Open::new(FileRef { host, path: path.clone() }, how(last));
		let opened = file::open_from(app, open, crate::plugins::Origin::Drop);
		taken |= opened != file::Opened::Failed;
		last = opened.block().or(last);
	}
	taken
}

// ------------------------------------------------- onto the New tab button

/// Makes the New tab button `node` take dropped files: each opens in a tab
/// of its own (panes dropped on it are `panedrag`'s).
pub fn attach_new_tab(ui: &mut Ui<Tern>, node: NodeId) {
	let over = move |app: &mut Tern, ev: &mut Event| {
		let Some(fits) = tab_verdict(app, ev) else {
			return;
		};
		ev.stop();
		ev.set_drop_operation(pick(DropOp::Copy, ev.allowed).filter(|_| fits));
		app.ui.toggle_class(node, "drop", fits);
	};
	ui.on(node, EventKind::DragEnter, over);
	ui.on(node, EventKind::DragOver, over);
	ui.on(node, EventKind::DragLeave, move |app: &mut Tern, _: &mut Event| {
		app.ui.remove_class(node, "drop");
	});
	ui.on(node, EventKind::Drop, move |app: &mut Tern, ev: &mut Event| {
		app.ui.remove_class(node, "drop");
		let Some(fits) = tab_verdict(app, ev) else {
			return;
		};
		ev.stop();
		let (host, paths) = dropped(app, ev);
		if fits && open_files(app, host, &paths, |_| Where::Tab) {
			keys_to_pane(app);
		}
	});
}

/// Whether the New tab button takes the files `ev` drags: those on the
/// current session's host (its tabs hold that host's blocks); `None` when
/// it drags none.
fn tab_verdict(app: &Tern, ev: &Event) -> Option<bool> {
	files_host(app, ev).map(|host| host == app.session.current_host())
}

/// Whether `path` on `host` is a folder, as far as this machine can tell.
#[cfg(native)]
fn is_folder(host: HostId, path: &Path) -> bool {
	host == hosts::LOCAL && path.is_dir()
}

/// Never: a browser tab can't tell.
#[cfg(wasm)]
const fn is_folder(_: HostId, _: &Path) -> bool {
	false
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A remote host's slot.
	const BOX: HostId = 2;

	#[test]
	fn this_machines_files_reach_another_hosts_terminal_by_upload() {
		// Finder's files and this machine's Files drag alike.
		assert_eq!(reach(hosts::LOCAL, BOX, false, true), Some(Reach::Upload));
		assert_eq!(reach(hosts::LOCAL, BOX, true, true), Some(Reach::Upload));
		// A remote editor block opens its own host's files only.
		assert_eq!(reach(hosts::LOCAL, BOX, false, false), None);
		assert_eq!(reach(hosts::LOCAL, hosts::LOCAL, false, true), Some(Reach::There));
	}

	#[test]
	fn a_remote_hosts_files_reach_only_its_own_panes() {
		assert_eq!(reach(BOX, BOX, true, true), Some(Reach::There));
		assert_eq!(reach(BOX, 3, true, true), None);
		assert_eq!(reach(BOX, hosts::LOCAL, true, true), None);
	}
}
