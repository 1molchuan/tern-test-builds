//! Media and binary changes: the old and new side side by side.
//!
//! Each side that has something to show opens in a
//! [`MediaView`](stencil_editor::MediaView), the media viewer file blocks use:
//! its bytes are classified by content ([`stencil_editor::sniff`]) and drawn as
//! what they are (PNG, JPEG, GIF, WebP, animations and SVG at any zoom, 3D
//! models, PDF, video and audio; LFS objects resolved from the store where the
//! repository is). Empty sides, text beside media, files over the size
//! guard and LFS objects that are not fetched show as cards; a worktree PDF,
//! video or audio file over the guard on this machine still plays from its
//! path.
//!
//! The two viewers share one [`Link`]: pinching, scrolling, dragging or
//! stepping the zoom of either picture moves both, so the same region of
//! the old and new image stays side by side. Each side's header carries its
//! viewer's controls (zoom menu, `ⓘ`); the line under it reads the file's
//! facts and, while the pointer is over a picture, the pixel under it with
//! its color. Keys work on the focused side (see `stencil_editor::media`);
//! ⌘+ / ⌘− / ⌘0 anywhere on the surface zoom the compare instead of the
//! diff text.
//!
//! A 3D model asks for the files it names (materials, textures) by paths
//! relative to its own ([`asset`]): they are read at the side's revision,
//! from the worktree through the file service, from git where the
//! repository is ([`stencil_git::repo::RepoSession::read_blob`]) otherwise.
//! A PDF, video or audio side that is no file on this machine plays from a
//! [`LocalCopy`] kept while it shows.
//!
//! Each git block's two sides have viewer ids of their own ([`ids`]),
//! which [`owner`] maps back to the block for Tern's
//! [`EditorHost`](stencil_editor::EditorHost).

use std::{path::Path, sync::Arc};

use stencil_code::Kind;
use stencil_editor::{
	FailureKind, ImageMut, Media as Content, MediaFacts, MediaMut, MediaView, SNIFF_LEN,
	Zoom as ImageZoom,
	media::{self as editor_media, Link},
};
use stencil_git::{
	asset::{Assets, Blob, MAX_BLOB_BYTES, MAX_FILE_BYTES, Side, side_rev},
	model::{LfsOp, short},
	ops::Op,
};
use stencil_i18n::tr;
use stencil_kit::{Empty, MenuItem};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, NodeId, PointerButton, Ui, ui};

use super::{Zoom, split, surface, surface_mut};
use crate::view::{
	Tern,
	file::{FileRef, LocalCopy},
	git::{self, Origin, menus},
};

/// Viewer ids start here (no block or other view has one this high):
/// block `id`'s old side is `IMAGES + 2 id`, its new side the next one.
const IMAGES: u64 = 1 << 62;

/// The viewer ids of git block `block`'s old and new side.
const fn ids(block: u64) -> (u64, u64) {
	let old = IMAGES + 2 * block;
	(old, old + 1)
}

/// The git block a viewer id belongs to and whether it is the new side.
///
/// `None`: not a side's id. Only `[IMAGES, 2 IMAGES)` belongs to git, less
/// the surface media viewers' `0b0111` top nibble
/// ([`crate::view::surface_media::owns`]): ids with the top bit set are the
/// SQLite and notebook blocks' editors, so the schemes never overlap.
pub const fn owner(image: u64) -> Option<(u64, bool)> {
	if image >> 62 != 1 || crate::view::surface_media::owns(image) {
		return None;
	}
	let at = image - IMAGES;
	Some((at / 2, at % 2 == 1))
}

/// The shown change's viewers (dropped, textures, local copies and all,
/// when it changes) and the sibling files they asked of the repository.
#[derive(Default)]
pub struct Media {
	/// The old side's viewer, when it shows media.
	old:   Option<Viewer>,
	/// The new side's viewer.
	new:   Option<Viewer>,
	/// Sibling files read from git for a side ([`asset`]): the read's
	/// ticket, whether the new side asked, and the path as asked.
	asks:  Vec<(u64, bool, String)>,
	/// Wakes the window as the viewers' background work lands (the
	/// repositories' waker).
	waker: stencil_thread::Wake,
}

/// One side's viewer, where its file is stored and the nodes around it.
struct Viewer {
	/// The viewer.
	view:    MediaView,
	/// `.kd-mbox`, its frame.
	frame:   NodeId,
	/// `.kd-mmeta`, the facts line.
	meta:    NodeId,
	/// `.kd-px`, the pixel readout at the facts line's end.
	px:      NodeId,
	/// The file's repository-relative path on this side.
	path:    String,
	/// The revision it is stored at (`<rev>:<path>`); `None`: the worktree.
	rev:     Option<String>,
	/// What it is.
	kind:    Kind,
	/// Its size.
	size:    u64,
	/// `LFS <oid>` when it was resolved from LFS.
	lfs:     Option<String>,
	/// A picture shows (its failure swaps in a card).
	picture: bool,
	/// The copy a PDF, video or audio side that is no local file plays
	/// from.
	_copy:   Option<LocalCopy>,
	/// The facts line's parts last shown.
	facts:   Vec<String>,
}

/// Unmounts block `id`'s viewers, releasing their textures and local copies,
/// and forgets the sibling files they asked for (the surface closed or shows
/// something else).
pub fn clear(app: &mut Tern, id: u64) {
	let asks = surface_mut(app, id).map(|d| std::mem::take(&mut d.media.asks));
	if let Some(asks) = asks.filter(|a| !a.is_empty())
		&& let Some(repo) = git::repo_mut(app, id)
	{
		for (ticket, ..) in asks {
			repo.cancel_blob(ticket);
		}
	}
	let Some((ui, diff)) = split(app, id) else {
		return;
	};
	let media = &mut diff.media;
	for viewer in [media.old.take(), media.new.take()].into_iter().flatten() {
		viewer.view.unmount(ui);
	}
}

/// `1.2 KB`-style size.
pub fn bytes(n: u64) -> String {
	const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
	if n < 1024 {
		return format!("{n} B");
	}
	#[expect(clippy::cast_precision_loss, reason = "a display approximation")]
	let mut value = n as f64 / 1024.0;
	let mut unit = 0;
	while value >= 1024.0 && unit + 1 < UNITS.len() {
		value /= 1024.0;
		unit += 1;
	}
	if value < 10.0 {
		format!("{value:.1} {}", UNITS[unit])
	} else {
		format!("{value:.0} {}", UNITS[unit])
	}
}

/// What change of `path` `assets` are, for the diff header: `Media` when a
/// side previews (a picture, 3D model, PDF, video or audio by its content),
/// else `LFS` for LFS objects, else `Binary`.
pub fn change_kind(assets: &Assets, path: &str) -> std::borrow::Cow<'static, str> {
	let previews = |side: &Side| match side {
		Side::Media { bytes, .. } => matches!(
			stencil_editor::sniff(Path::new(path), &bytes[..bytes.len().min(SNIFF_LEN)]),
			Kind::Image | Kind::Vector | Kind::Model | Kind::External
		),
		_ => false,
	};
	if previews(&assets.old) || previews(&assets.new) {
		tr!("git.diff_media.media")
	} else if assets.old.lfs_oid().is_some() || assets.new.lfs_oid().is_some() {
		"LFS".into()
	} else {
		tr!("git.diff_media.binary")
	}
}

/// Mounts both sides of `assets` into `parent` (block `id`'s state area);
/// `labels` name the old and new side. Pictures open fitted, linked.
pub fn mount(app: &mut Tern, id: u64, parent: NodeId, assets: &Assets, labels: (String, String)) {
	clear(app, id);
	let Some((old_name, new_name, scope)) = super::open(app, id).map(|o| {
		let new = o.request.path.clone();
		(o.request.old_path.clone().unwrap_or_else(|| new.clone()), new, o.request.scope.clone())
	}) else {
		return;
	};
	let r = ui!(&mut app.ui, parent =>
		<div class="kd-media">
			<div ref=old class="kd-mcol o"/>
			<div ref=new class="kd-mcol n"/>
		</div>
	);
	let link = Link::new();
	let waker = stencil_thread::Wake::Later(app.session.repos.waker().clone());
	let (old_id, new_id) = ids(id);
	let old = At { view: old_id, path: old_name, rev: side_rev(&scope, false) };
	let new = At { view: new_id, path: new_name, rev: side_rev(&scope, true) };
	let old = side(app, id, r.old, &assets.old, old, &labels.0, &link, &waker);
	let new = side(app, id, r.new, &assets.new, new, &labels.1, &link, &waker);
	if let Some(diff) = surface_mut(app, id) {
		diff.media.old = old;
		diff.media.new = new;
		diff.media.waker = waker;
	}
}

/// What a side's viewer shows from.
#[derive(Clone, Copy)]
enum Source<'a> {
	/// The side's bytes.
	Bytes(&'a Arc<[u8]>),
	/// The worktree file on this machine (too large to read).
	File(&'a Path),
}

/// Where one side's file is: its viewer id, repository-relative path and
/// revision (`None`: the worktree).
struct At {
	/// The side's viewer id ([`ids`]).
	view: u64,
	/// The file's path on this side.
	path: String,
	/// The revision it is stored at.
	rev:  Option<String>,
}

/// One side of block `id`'s change: its label with the viewer's tools, the
/// viewer or a card, and a facts line; the side's viewer when it shows
/// media.
#[expect(clippy::too_many_arguments, reason = "one side's rendering inputs")]
fn side(
	app: &mut Tern,
	id: u64,
	col: NodeId,
	side: &Side,
	at: At,
	label: &str,
	link: &Link,
	waker: &stencil_thread::Wake,
) -> Option<Viewer> {
	let new = owner(at.view).is_some_and(|(_, new)| new);
	let origin = Origin::block(app, id);
	// The worktree file on this machine, when this side is it.
	let local = git::root(app, id)
		.filter(|p| at.rev.is_none() && crate::session::hosts::on_this_machine(p.host))
		.map(|p| p.root.join(&at.path));
	let ui = &mut app.ui;
	let pm = if new { "+" } else { "−" };
	let r = ui!(ui, col =>
		<div class="kd-w">
			<div class="kd-mlab">
				<span class="pm">{pm}</span><span class="lb" title={label.to_owned()}>{label.to_owned()}</span>
				<span ref=tools class="kd-mtools"/>
			</div>
			<div ref=frame class="kd-mbox" on:pointerdown={context_press}/>
			<div ref=meta class="kd-mmeta"/>
		</div>
	);
	let lfs = side.lfs_oid().map(|oid| format!("LFS {}", short(oid)));
	let mut meta: Vec<String> = Vec::new();
	let path = Path::new(&at.path);
	let shown = match (side, local.as_deref()) {
		(Side::Media { bytes, size, .. }, _) if !bytes.is_empty() => {
			let kind = stencil_editor::sniff(path, &bytes[..bytes.len().min(SNIFF_LEN)]);
			Some((kind, *size, Source::Bytes(bytes)))
		},
		// Too large to read, but a player streams it from the file itself.
		(Side::TooLarge { size, .. }, Some(file)) if Kind::guess(path) == Kind::External => {
			Some((Kind::External, *size, Source::File(file)))
		},
		_ => None,
	};
	if let Some((kind, size, source)) = shown {
		let mut view = MediaView::new(r.frame, r.tools, at.view).with_readout();
		view.link(Some(link));
		// A PDF, video or audio file plays from a path on this machine: the
		// worktree file itself, else a copy of the bytes.
		let copy = match (kind, source) {
			(Kind::External, Source::Bytes(bytes)) if local.is_none() => {
				let name = path.file_name().unwrap_or(path.as_os_str());
				LocalCopy::write(at.view, name, bytes)
					.inspect_err(
						|error| tracing::warn!(path = %at.path, %error, "no local copy of a git side"),
					)
					.ok()
			},
			_ => None,
		};
		let file = copy.as_ref().map(LocalCopy::path).or(local.as_deref());
		let content = match source {
			Source::Bytes(bytes) => Content::of(kind, bytes, file),
			Source::File(file) => Content::External(file),
		};
		let picture = matches!(content, Content::Picture(_));
		let drawn = matches!(content, Content::Picture(_) | Content::Model(_) | Content::External(_));
		ui.toggle_class(r.frame, "img", drawn);
		view.show(ui, content, &at.path, waker);
		let px = ui!(ui, r.meta => <span class="kd-px" aria-live="polite"/>).root;
		let mut viewer = Viewer {
			view,
			frame: r.frame,
			meta: r.meta,
			px,
			path: at.path,
			rev: at.rev,
			kind,
			size,
			lfs,
			picture,
			_copy: copy,
			facts: Vec::new(),
		};
		facts_line(ui, &mut viewer);
		return Some(viewer);
	}
	match side {
		Side::Empty => {
			let text = if new {
				tr!("git.diff_media.deleted")
			} else {
				tr!("git.diff_media.did_not_exist")
			};
			let hint = if new {
				tr!("git.diff_media.the_file_is_gone_on_this")
			} else {
				tr!("git.diff_media.the_file_is_new_on_this")
			};
			ui.add_class(r.frame, "none");
			Empty::default()
				.title(text)
				.body(hint)
				.skin(stencil_kit::EmptySkin {
					root: "kd-mcard",
					title: "t",
					body: "s",
					..Default::default()
				})
				.mount(ui, r.frame);
		},
		Side::Text { size, .. } => {
			meta.push(tr!("git.diff_media.text").into_owned());
			meta.push(bytes(*size));
			Empty::default()
				.icon(Icon::Doc)
				.title(tr!("git.diff_media.text_content"))
				.body(tr!("git.diff_media.not_comparable_with_the_other_side"))
				.skin(stencil_kit::EmptySkin {
					root: "kd-mcard",
					icon: "kd-card-ic",
					title: "t",
					body: "s",
					..Default::default()
				})
				.mount(ui, r.frame);
		},
		// An older host sends a binary side's size only.
		Side::Media { size, .. } => {
			meta.push(tr!("git.diff_media.binary").into_owned());
			meta.push(bytes(*size));
			Empty::default()
				.icon(Icon::Box)
				.title(tr!("git.diff_media.binary_file"))
				.body(tr!("git.diff_media.no_preview_for_this_format"))
				.skin(stencil_kit::EmptySkin {
					root: "kd-mcard",
					icon: "kd-card-ic",
					title: "t",
					body: "s",
					..Default::default()
				})
				.mount(ui, r.frame);
		},
		Side::TooLarge { size, .. } => {
			meta.push(bytes(*size));
			let card = Empty::default()
				.icon(Icon::Warn)
				.title(tr!("git.diff_media.too_large_to_show"))
				.body(tr!(
					"git.diff_media.value_is_over_the_value2_limit",
					value = bytes(*size),
					value2 = bytes(MAX_FILE_BYTES)
				))
				.skin(stencil_kit::EmptySkin {
					root: "kd-mcard",
					icon: "kd-card-ic",
					title: "t",
					body: "s",
					..Default::default()
				})
				.mount(ui, r.frame);
			ui.add_class(card.root, "warn");
		},
		Side::LfsMissing { oid, size } => {
			meta.push(bytes(*size));
			let card = Empty::default()
				.icon(Icon::Database)
				.title(tr!("git.diff_media.lfs_object_not_fetched"))
				.body(format!("{} · {}", short(oid), bytes(*size)))
				.skin(stencil_kit::EmptySkin {
					root: "kd-mcard",
					icon: "kd-card-ic",
					title: "t",
					body: "s",
					..Default::default()
				})
				.mount(ui, r.frame);
			ui.add_class(card.root, "lfs");
			if let Some(origin) = origin {
				ui!(ui, card.actions =>
					<button class="btn sm" title="git lfs pull"
						on:click={move |app: &mut Tern, _| { git::run(app, &origin, Op::Lfs(LfsOp::Pull)); app.render(); }}><i:download/>{tr!("git.diff_media.pull_lfs_objects")}</button>
				);
			}
		},
	}
	meta.extend(lfs);
	parts(ui, r.meta, &meta);
	None
}

/// Fills facts line `meta` with `parts` (`·`-separated).
fn parts(ui: &mut Ui<Tern>, meta: NodeId, parts: &[String]) {
	for (i, part) in parts.iter().enumerate() {
		if i > 0 {
			ui!(ui, meta => <span class="sep">"·"</span>);
		}
		ui!(ui, meta => <span>{part.clone()}</span>);
	}
}

/// Brings `viewer`'s facts line up to what it shows: the format and size
/// a picture or model reports once read (else the kind), the file's size
/// and LFS object, then the pixel under the pointer.
fn facts_line(ui: &mut Ui<Tern>, viewer: &mut Viewer) {
	let facts = viewer.view.facts();
	let mut now = Vec::new();
	match &facts {
		Some(MediaFacts::Image(f)) if f.width > 0 => {
			now.push(f.format.to_owned());
			now.push(format!("{}×{}", f.width, f.height));
		},
		Some(MediaFacts::Model(f)) if !f.format.is_empty() => {
			now.push(f.format.to_owned());
			now.extend(Some(f.primitives()).filter(|p| !p.is_empty()));
		},
		_ => now.push(viewer.kind.label().into_owned()),
	}
	now.push(bytes(viewer.size));
	now.extend(viewer.lfs.clone());
	if now != viewer.facts {
		ui.clear_children(viewer.meta);
		parts(ui, viewer.meta, &now);
		viewer.px = ui!(ui, viewer.meta => <span class="kd-px" aria-live="polite"/>).root;
		viewer.facts = now;
	}
	let readout = match &facts {
		Some(MediaFacts::Image(f)) => f.readout().unwrap_or_default(),
		_ => String::new(),
	};
	ui.toggle_class(viewer.px, "on", !readout.is_empty());
	ui.set_text(viewer.px, &readout);
}

/// A secondary press on an image opened its context menu ([`menu`], through
/// the view): it goes no further, so the window's press-outside does not
/// close that menu at once.
fn context_press(_app: &mut Tern, ev: &mut Event) {
	if ev.button == PointerButton::Secondary && ev.is_prevented() {
		ev.stop();
	}
}

/// Advances block `id`'s viewers (worker results, camera motion, the link,
/// models and players), swaps a picture that cannot decode for a card and
/// keeps the facts lines in step; true while they need frames.
pub fn tick(app: &mut Tern, id: u64, now: f64) -> bool {
	let Some((ui, diff)) = split(app, id) else {
		return false;
	};
	let media = &mut diff.media;
	let more = match (&mut media.old, &mut media.new) {
		(Some(a), Some(b)) => editor_media::tick(ui, &mut [&mut a.view, &mut b.view], now),
		(Some(v), None) | (None, Some(v)) => editor_media::tick(ui, &mut [&mut v.view], now),
		(None, None) => return false,
	};
	for viewer in [&mut media.old, &mut media.new].into_iter().flatten() {
		let failure = viewer
			.view
			.image()
			.filter(|_| viewer.picture)
			.and_then(|i| i.failure())
			.map(|f| (matches!(f.kind, FailureKind::TooLarge(_)), f.detail.clone()));
		if let Some((large, detail)) = failure {
			let title = if large {
				tr!("git.diff_media.too_large_to_show")
			} else {
				tr!("git.diff_media.can_t_show_this_image")
			};
			viewer.picture = false;
			ui.remove_class(viewer.frame, "img");
			let card = Content::Card { icon: Icon::Warn.any(), title: &title, detail: &detail };
			viewer.view.show(ui, card, &viewer.path, &media.waker);
		}
		if viewer.view.take_facts_changed() {
			facts_line(ui, viewer);
		}
	}
	more
}

/// Answers the sibling files block `id`'s viewers asked of git that arrived
/// (after the repositories' poll).
pub fn poll(app: &mut Tern, id: u64) {
	let Some(diff) = surface_mut(app, id) else {
		return;
	};
	if diff.media.asks.is_empty() {
		return;
	}
	let mut asks = std::mem::take(&mut diff.media.asks);
	let mut answers = Vec::new();
	if let Some(repo) = git::repo_mut(app, id) {
		asks.retain(|(ticket, new, path)| {
			let Some(blob) = repo.take_blob(*ticket) else {
				return true;
			};
			answers.push((*new, path.clone(), answer(blob)));
			false
		});
	}
	let Some((ui, diff)) = split(app, id) else {
		return;
	};
	diff.media.asks = asks;
	for (new, path, bytes) in answers {
		let slot = if new {
			&mut diff.media.new
		} else {
			&mut diff.media.old
		};
		if let Some(viewer) = slot {
			viewer.view.asset(ui, &path, bytes);
		}
	}
}

/// A sibling file read from git as a viewer takes it.
fn answer(blob: Blob) -> Result<Arc<[u8]>, String> {
	match blob {
		Blob::Bytes { bytes, .. } => Ok(bytes),
		Blob::Missing => Err(tr!("git.diff_media.not_in_this_revision").into_owned()),
		Blob::TooLarge { size } => Err(tr!(
			"git.diff_media.value_is_over_the_value2_limit_2",
			value = bytes(size),
			value2 = bytes(MAX_BLOB_BYTES)
		)),
		Blob::LfsMissing { oid, .. } => {
			Err(tr!("git.diff_media.lfs_object_value_not_fetched", value = short(&oid)))
		},
		Blob::Failed(error) => Err(error),
	}
}

/// `rel` (a model's sibling file, relative to the model) beside
/// repository-relative `path`, normalized; `None` when it leaves the
/// repository.
fn sibling(path: &str, rel: &str) -> Option<String> {
	if rel.starts_with('/') {
		return None;
	}
	let mut parts: Vec<&str> = path.split('/').collect();
	parts.pop();
	for part in rel.split(['/', '\\']) {
		match part {
			"" | "." => {},
			".." => {
				parts.pop()?;
			},
			part => parts.push(part),
		}
	}
	(!parts.is_empty()).then(|| parts.join("/"))
}

/// Answers a viewer's request for the file `rel` beside its own.
///
/// Viewer `view` (a side's id, see [`owner`]) is served through
/// [`EditorHost::asset`](stencil_editor::EditorHost::asset): read at the
/// side's revision, from the worktree through the file service, else from
/// git where the repository is ([`poll`] answers).
pub fn asset(app: &mut Tern, view: u64, rel: &str) {
	let Some((block, new)) = owner(view) else {
		return;
	};
	let Some(viewer) = surface(app, block).and_then(|d| {
		if new {
			d.media.new.as_ref()
		} else {
			d.media.old.as_ref()
		}
	}) else {
		return;
	};
	let (path, rev) = (sibling(&viewer.path, rel), viewer.rev.clone());
	let place = git::root(app, block);
	let fail = |app: &mut Tern, why| {
		if let Some(MediaMut { ui, view }) = media(app, view) {
			view.asset(ui, rel, Err(why));
		}
	};
	let (Some(path), Some(place)) = (path, place) else {
		return fail(app, tr!("git.diff_media.outside_the_repository").into_owned());
	};
	let Some(rev) = rev else {
		let file = FileRef {
			host: place.host,
			path: stencil_files::proto::join(&place.root, path.as_bytes()),
		};
		return crate::view::file::fetch_asset(app, view, &file, rel);
	};
	let Some(repo) = git::repo_mut(app, block) else {
		return fail(app, tr!("git.diff_media.the_repository_is_not_open").into_owned());
	};
	let ticket = repo.read_blob(format!("{rev}:{path}"));
	if let Some(diff) = surface_mut(app, block) {
		diff.media.asks.push((ticket, new, rel.to_owned()));
	}
}

/// Whether block `id`'s open change is fully presented as far as media go.
///
/// Its content is decided (no loading skeleton or streaming diff) and
/// every viewer finished its background work (pictures on screen or
/// failed, models parsed with their files, players loaded). Scenarios
/// settle on it for text and media changes alike.
pub fn settled(app: &Tern, id: u64) -> bool {
	super::body::decided(app, id)
		&& surface(app, id).is_some_and(|d| {
			[&d.media.old, &d.media.new]
				.into_iter()
				.flatten()
				.all(|v| v.view.settled())
		})
}

/// The `state` JSON's `media` of block `id`.
///
/// Each viewer side's kind and, for a picture, its zoom (percent) and
/// rectangle in its view (`[x, y, w, h]`, CSS px), for a model its format
/// and triangles; `null` sides show no viewer.
pub fn state(app: &Tern, id: u64) -> serde_json::Value {
	let side = |v: &Option<Viewer>| {
		v.as_ref().map(|v| match v.view.facts() {
			Some(MediaFacts::Image(f)) => serde_json::json!({
				"kind": v.kind.label(),
				"zoom": f.zoom,
				"rect": v.view.image().and_then(|i| i.image_rect()),
			}),
			Some(MediaFacts::Model(f)) => serde_json::json!({
				"kind": v.kind.label(),
				"format": f.format,
				"triangles": f.triangles,
			}),
			None => serde_json::json!({ "kind": v.kind.label() }),
		})
	};
	surface(app, id).map_or(
		serde_json::Value::Null,
		|d| serde_json::json!({ "old": side(&d.media.old), "new": side(&d.media.new) }),
	)
}

/// Viewer `view` (a side's id, see [`owner`]) for
/// [`EditorHost::media`](stencil_editor::EditorHost::media).
pub fn media(app: &mut Tern, view: u64) -> Option<MediaMut<'_, Tern>> {
	let (block, new) = owner(view)?;
	let (ui, diff) = split(app, block)?;
	let slot = if new {
		&mut diff.media.new
	} else {
		&mut diff.media.old
	};
	Some(MediaMut { ui, view: &mut slot.as_mut()?.view })
}

/// Viewer `image`'s picture (a side's id, see [`owner`]) for
/// [`EditorHost::image`](stencil_editor::EditorHost::image).
pub fn image(app: &mut Tern, image: u64) -> Option<ImageMut<'_, Tern>> {
	let MediaMut { ui, view } = media(app, image)?;
	Some(ImageMut { ui, view: view.image_mut()? })
}

/// ⌘+ / ⌘− / ⌘0 while block `id`'s surface compares pictures: zooms the
/// focused side's (else the new one's; the link moves the other). False
/// when no picture shows (the keys then size the diff text).
pub fn zoom(app: &mut Tern, id: u64, step: Zoom) -> bool {
	let Some((ui, diff)) = split(app, id) else {
		return false;
	};
	let media = &mut diff.media;
	let focused = |v: &Viewer| {
		ui.focused()
			.is_some_and(|f| ui.ancestors(f).any(|a| a == v.frame))
	};
	let old = media.old.as_mut().filter(|v| v.picture);
	let new = media.new.as_mut().filter(|v| v.picture);
	let viewer = match (old, new) {
		(Some(old), _) if focused(old) => old,
		(_, Some(new)) => new,
		(Some(old), None) => old,
		(None, None) => return false,
	};
	let Some(view) = viewer.view.image_mut() else {
		return false;
	};
	match step {
		Zoom::In => view.step_zoom(ui, true),
		Zoom::Out => view.step_zoom(ui, false),
		Zoom::Reset => view.zoom(ui, ImageZoom::Fit, None),
	}
	true
}

/// The context menu of image view `image` at viewport (`x`, `y`); `pixel`:
/// the pointer is over the image (Copy color applies).
pub fn menu(app: &mut Tern, image: u64, x: f32, y: f32, pixel: bool) {
	let mut items = vec![
		MenuItem::new(tr!("git.diff_media.copy_image"))
			.lead(Icon::Copy)
			.sub(crate::view::menus::spelled("cmd+c"))
			.on_click(move |app: &mut Tern| editor_media::copy_image(app, image)),
	];
	if pixel {
		items.push(
			MenuItem::new(tr!("git.diff_media.copy_color"))
				.lead(Icon::Image)
				.sub(crate::view::menus::spelled("shift+cmd+c"))
				.on_click(move |app: &mut Tern| editor_media::copy_color(app, image)),
		);
	}
	items.push(MenuItem::separator());
	items.push(
		MenuItem::new(tr!("git.diff_media.fit"))
			.lead(Icon::Fit)
			.sub(crate::view::menus::spelled("cmd+0"))
			.on_click(move |app: &mut Tern| {
				if let Some(ImageMut { ui, view }) = self::image(app, image) {
					view.zoom(ui, ImageZoom::Fit, None);
				}
			}),
	);
	items.push(
		MenuItem::new(tr!("git.diff_media.actual_size"))
			.lead(Icon::ZoomIn)
			.on_click(move |app: &mut Tern| {
				if let Some(ImageMut { ui, view }) = self::image(app, image) {
					view.zoom(ui, ImageZoom::Hundred, None);
				}
			}),
	);
	menus::open_at(app, x, y, items);
}

#[cfg(test)]
mod tests {
	use super::{bytes, ids, owner, sibling};

	#[test]
	fn sizes_read_in_binary_units() {
		assert_eq!(bytes(512), "512 B");
		assert_eq!(bytes(1536), "1.5 KB");
		assert_eq!(bytes(40 * 1024 * 1024), "40 MB");
	}

	#[test]
	fn viewer_ids_map_back_to_their_block_and_side() {
		let (old, new) = ids(7);
		assert_eq!(owner(old), Some((7, false)));
		assert_eq!(owner(new), Some((7, true)));
		assert_eq!(owner(7), None);
		// Surface media viewers' ids are theirs.
		assert_eq!(owner(0b0111 << 60 | 3), None);
		assert_eq!(owner(1 << 63), None);
	}

	#[test]
	fn siblings_resolve_beside_the_file_inside_the_repository() {
		assert_eq!(sibling("models/house.obj", "house.mtl").as_deref(), Some("models/house.mtl"));
		assert_eq!(
			sibling("models/house.obj", "./tex/brick.png").as_deref(),
			Some("models/tex/brick.png")
		);
		assert_eq!(sibling("models/house.obj", "../brick.png").as_deref(), Some("brick.png"));
		assert_eq!(sibling("house.obj", "tex\\brick.png").as_deref(), Some("tex/brick.png"));
		assert_eq!(sibling("house.obj", "../brick.png"), None);
		assert_eq!(sibling("models/house.obj", "/etc/passwd"), None);
	}
}
