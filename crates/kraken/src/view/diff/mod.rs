//! The diff surface: one file's change, whole content or history, expanded
//! over the graph column while `RepoSession::open` is set.
//!
//! - [`head`]: the header (path, stats, Diff / File / History, staged /
//!   unstaged, split / unified, hunk navigation, find, stage, editor, close),
//!   the find bar and the floating bar for picked lines.
//! - [`body`]: the virtualized rows (unified, split, whole file, or the
//!   provisional file view of a diff still streaming in) with background
//!   syntax highlighting ([`syntax`]), intraline marks, find hits, line
//!   picking and the load / binary / error states; [`model`] maps visual rows
//!   to diff rows.
//! - [`media`]: old / new previews of images and the binary, too-large
//!   and missing-LFS cards.
//! - [`minimap`]: the change rail beside the rows.
//! - [`history`]: the file's commits (History mode).
//!
//! Every part keeps a key of what it last rendered and rebuilds only when
//! it changes, so [`sync`] is cheap on unrelated renders.

mod body;
mod head;
mod history;
mod media;
mod minimap;
mod model;
mod syntax;

use stencil_ui::{NodeId, ui};

pub use self::head::{cycle_whitespace, hunk, step_file, toggle_hunk_view, toggle_wrap};
use super::Kraken;
use crate::session::repo::{Open, OpenMode};

/// Mounted nodes of the surface.
#[derive(Clone, Copy, Debug, Default)]
struct Nodes {
	/// `.kd`, the surface root.
	root:   NodeId,
	/// `.kd-head`.
	head:   NodeId,
	/// `.kd-find`, the find bar.
	find:   NodeId,
	/// The find input.
	input:  NodeId,
	/// The find hit count.
	count:  NodeId,
	/// `.kd-body`: history list, rows and minimap side by side.
	body:   NodeId,
	/// The history list scroller.
	hscr:   NodeId,
	/// The history list spacer.
	hspace: NodeId,
	/// `.kd-view`: the column header, rows and state card.
	view:   NodeId,
	/// `.kd-cols`: old / new labels.
	cols:   NodeId,
	/// `.kd-scroll`, the row scroller.
	scroll: NodeId,
	/// `.kd-space`, the full-height spacer holding the rows.
	space:  NodeId,
	/// `.kd-state`: loading, binary, error and empty cards.
	state:  NodeId,
	/// `.kd-mini`, the minimap rail.
	mini:   NodeId,
	/// `.kd-foot`: the picked-lines bar host.
	foot:   NodeId,
}

/// The mounted diff surface and what each part last rendered.
#[derive(Default)]
pub struct Diff {
	/// Mounted nodes.
	n:       Nodes,
	/// Whether a file was open at the last sync (enter animation).
	open:    bool,
	/// Header state.
	head:    head::Head,
	/// Row state.
	body:    body::Body,
	/// History list state.
	history: history::History,
	/// Uploaded image previews.
	media:   media::Media,
}

/// Mounts the (hidden) surface into the surface region.
pub fn mount(app: &mut Kraken) {
	let surface = app.regions.surface;
	let ui = &mut app.ui;
	let r = ui!(ui, surface =>
		<div class="kd">
			<header ref=head class="kd-head"/>
			<div ref=body class="kd-body">
				<aside class="kd-hist">
					<div class="kd-hist-h">"History"</div>
					<div ref=hscr class="kd-hscr" on:scroll={|app: &mut Kraken, _| history::fill(app)}>
						<div ref=hspace class="kd-hspace"/>
					</div>
				</aside>
				<div ref=view class="kd-view">
					<div ref=cols class="kd-cols"/>
					<div ref=scroll class="kd-scroll"
						on:scroll={|app: &mut Kraken, _| body::scrolled(app)}
						on:wheel={body::wheel}
						on:pointerdown={body::press}
						on:pointermove={body::drag}
						on:pointerup={body::release}>
						<div ref=space class="kd-space"/>
					</div>
					<div ref=state class="kd-state"/>
					<div ref=find class="kd-find">
						<i:search/>
						<input ref=input class="kd-q" placeholder="Find in diff" spellcheck="false"
							on:input={head::find_input} on:keydown={head::find_key}/>
						<span ref=count class="kd-n"/>
						<button class="icon-btn" title="Previous match  ⇧⏎"
							on:click={|app: &mut Kraken, _| head::find_step(app, -1)}><i:chev-up/></button>
						<button class="icon-btn" title="Next match  ⏎"
							on:click={|app: &mut Kraken, _| head::find_step(app, 1)}><i:chev/></button>
						<button class="icon-btn" title="Close  Esc"
							on:click={|app: &mut Kraken, _| head::find_close(app)}><i:x/></button>
					</div>
				</div>
				<div ref=mini class="kd-mini" title="Changes — click to jump"
					on:pointerdown={minimap::press}
					on:pointermove={minimap::drag}
					on:pointerup={minimap::release}/>
			</div>
			<div ref=foot class="kd-foot"/>
		</div>
	);
	app.diff.n = Nodes {
		root:   r.root,
		head:   r.head,
		find:   r.find,
		input:  r.input,
		count:  r.count,
		body:   r.body,
		hscr:   r.hscr,
		hspace: r.hspace,
		view:   r.view,
		cols:   r.cols,
		scroll: r.scroll,
		space:  r.space,
		state:  r.state,
		mini:   r.mini,
		foot:   r.foot,
	};
	minimap::install(app);
}

/// Syncs the surface with the open file.
pub fn sync(app: &mut Kraken) {
	let open = app.session.repo().and_then(|r| r.open.as_ref()).is_some();
	if !open {
		if app.diff.open {
			app.diff.open = false;
			head::reset(app);
			body::reset(app);
			history::reset(app);
			media::clear(app);
		}
		return;
	}
	if !app.diff.open {
		app.diff.open = true;
		let root = app.diff.n.root;
		app.ui.add_class(root, "enter");
		app.ui
			.after(450.0, move |app: &mut Kraken| app.ui.remove_class(root, "enter"));
	}
	head::sync(app);
	history::sync(app);
	body::sync(app);
	head::sync_bar(app);
}

/// Applies highlighting that landed in the background: re-renders the rows
/// in view that gained spans.
pub fn poll(app: &mut Kraken) {
	if app.diff.open {
		body::poll(app);
	}
}

/// Whether every row in view shows its syntax highlighting (or gets none);
/// `None` while no row shows.
pub fn lit(app: &Kraken) -> Option<bool> {
	body::lit(app)
}

/// Re-fills the rows when the scroller changed size (window resize,
/// inspector or drawer drag); cheap when nothing changed.
pub fn refit(app: &mut Kraken) {
	if app.diff.open {
		body::refit(app);
		history::refit(app);
	}
}

/// The picked rows' text for copying: one line per picked change or
/// context row (the new side, the old side for deletions).
pub fn picked_text(app: &Kraken) -> String {
	let Some(open) = app.session.repo().and_then(|r| r.open.as_ref()) else {
		return String::new();
	};
	let Some(doc) = &open.doc else {
		return String::new();
	};
	open
		.rows
		.iter()
		.filter_map(|&i| doc.rows.get(i).and_then(model::row_text))
		.collect::<Vec<_>>()
		.join("\n")
}

/// Opens find-in-diff (switching a whole-file view back to the diff) and
/// focuses its field.
pub fn open_search(app: &mut Kraken) {
	let Some(open) = open(app) else {
		return;
	};
	let (mode, query) = (open.mode, open.search.as_ref().map(|s| s.query.clone()));
	app.session.with_repo(|repo, _| {
		if mode == OpenMode::File {
			repo.set_mode(OpenMode::Diff);
		}
		repo.set_diff_search(Some(query.as_deref().unwrap_or("")));
	});
	app.render();
	let input = app.diff.n.input;
	if let Some(query) = query {
		app.ui.set_input_value(input, &query);
	}
	app.ui.focus(input);
}

/// The open file of the active repository.
fn open(app: &Kraken) -> Option<&Open> {
	app.session.repo().and_then(|r| r.open.as_ref())
}
