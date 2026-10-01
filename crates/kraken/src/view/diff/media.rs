//! Media and binary changes: the old and new side side by side.
//!
//! Images show in two [`ImageView`]s linked for compare (PNG, JPEG, GIF,
//! WebP, animations and SVG at any zoom; LFS objects resolved from the local
//! store); binaries, files over the size guard and LFS objects that are not
//! fetched show as cards.
//!
//! The two views share one [`Link`]: pinching, scrolling, dragging or
//! stepping the zoom of either side moves both, so the same region of the
//! old and new image stays side by side. Each side's header carries its
//! zoom menu and `ⓘ` metadata; the line under it reads the file's facts and,
//! while the pointer is over the image, the pixel under it with its colour.
//! Keys work on the focused side (see `stencil_editor::media`); ⌘+ / ⌘− /
//! ⌘0 anywhere on the surface zoom the compare instead of the diff text.

use std::sync::Arc;

use stencil_editor::{
	EditorHost, FailureKind, ImageMut, ImageView, Zoom as ImageZoom,
	media::{self as editor_media, Link, link},
};
use stencil_icons::Icon;
use stencil_kit::MenuItem;
use stencil_ui::{Event, NodeId, PointerButton, ui};

use super::{Kraken, Zoom};
use crate::git::{
	asset::{Assets, MAX_FILE_BYTES, Side},
	model::{LfsOp, short},
	ops::Op,
};

/// [`EditorHost::image`] id of the old side's view.
pub const OLD: u64 = u64::MAX - 1;
/// [`EditorHost::image`] id of the new side's view.
pub const NEW: u64 = u64::MAX;

/// The shown change's image views (dropped, textures and all, when it
/// changes).
#[derive(Default)]
pub struct Media {
	/// The old side's view, when it is an image.
	old:    Option<Viewer>,
	/// The new side's view.
	new:    Option<Viewer>,
	/// Whether the shown change has an image side (its view may since have
	/// given way to a failure card).
	images: bool,
}

/// One side's image view and the nodes around it.
struct Viewer {
	/// The view.
	view:  ImageView,
	/// `.kd-mbox`, its frame (a card replaces the view if it cannot decode).
	frame: NodeId,
	/// `.kd-px`, the pixel readout in the facts line.
	px:    NodeId,
}

/// Unmounts the views and releases their textures (the surface closed or
/// shows something else).
pub fn clear(app: &mut Kraken) {
	let media = &mut app.diff.media;
	media.images = false;
	for viewer in [media.old.take(), media.new.take()].into_iter().flatten() {
		viewer.view.unmount(&mut app.ui);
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

/// Mounts both sides of `assets` into `parent` (the state area); `labels`
/// name the old and new side. Image sides open fitted, linked.
pub fn mount(app: &mut Kraken, parent: NodeId, assets: &Assets, labels: (String, String)) {
	clear(app);
	let (old_name, new_name) = super::open(app).map_or_else(Default::default, |o| {
		let new = o.request.path.clone();
		(o.request.old_path.clone().unwrap_or_else(|| new.clone()), new)
	});
	let r = ui!(&mut app.ui, parent =>
		<div class="kd-media">
			<div ref=old class="kd-mcol o"/>
			<div ref=new class="kd-mcol n"/>
		</div>
	);
	let link = Link::new();
	app.diff.media.old = side(app, r.old, &assets.old, false, &labels.0, &old_name, &link);
	app.diff.media.new = side(app, r.new, &assets.new, true, &labels.1, &new_name, &link);
	app.diff.media.images = app.diff.media.old.is_some() || app.diff.media.new.is_some();
}

/// One side: its label with the view's tools, the image or card, and a
/// facts line; the side's view when it is an image.
fn side(
	app: &mut Kraken,
	col: NodeId,
	side: &Side,
	new: bool,
	label: &str,
	path: &str,
	link: &Link,
) -> Option<Viewer> {
	let waker = app.waker();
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
	let mut view = None;
	match side {
		Side::Empty => {
			let text = if new { "Deleted" } else { "Did not exist" };
			let hint = if new {
				"The file is gone on this side."
			} else {
				"The file is new on this side."
			};
			ui.add_class(r.frame, "none");
			ui!(ui, r.frame =>
				<div class="kd-mcard"><div class="t">{text}</div><div class="s">{hint}</div></div>
			);
		},
		Side::Text { size, .. } => {
			meta.push(String::from("Text"));
			meta.push(bytes(*size));
			ui!(ui, r.frame =>
				<div class="kd-mcard"><span class="kd-card-ic"><i:doc/></span><div class="t">"Text content"</div><div class="s">"Not comparable with the other side."</div></div>
			);
		},
		Side::Image { picture, size, .. } => {
			meta.push(picture.kind.label().to_owned());
			meta.push(format!("{}×{}", picture.width, picture.height));
			meta.push(bytes(*size));
			ui.add_class(r.frame, "img");
			let id = if new { NEW } else { OLD };
			let mut image = ImageView::mount(ui, r.frame, r.tools, id);
			image.link(Some(link));
			let name = path.rsplit('/').next().unwrap_or(path);
			image.load(ui, Arc::clone(&picture.bytes), name, &waker);
			view = Some(image);
		},
		Side::Binary { size, .. } => {
			meta.push(String::from("Binary"));
			meta.push(bytes(*size));
			ui!(ui, r.frame =>
				<div class="kd-mcard"><span class="kd-card-ic"><i:box/></span><div class="t">"Binary file"</div><div class="s">"No preview for this format."</div></div>
			);
		},
		Side::TooLarge { size, .. } => {
			meta.push(bytes(*size));
			ui!(ui, r.frame =>
				<div class="kd-mcard warn">
					<span class="kd-card-ic"><i:warn/></span>
					<div class="t">"Too large to show"</div>
					<div class="s">{format!("{} is over the {} limit.", bytes(*size), bytes(MAX_FILE_BYTES))}</div>
				</div>
			);
		},
		Side::LfsMissing { oid, size } => {
			meta.push(bytes(*size));
			ui!(ui, r.frame =>
				<div class="kd-mcard lfs">
					<span class="kd-card-ic"><i:database/></span>
					<div class="t">"LFS object not fetched"</div>
					<div class="s mono">{format!("{} · {}", short(oid), bytes(*size))}</div>
					<button class="btn sm" title="git lfs pull"
						on:click={|app: &mut Kraken, _| { app.session.run(Op::Lfs(LfsOp::Pull)); app.render(); }}><i:download/>"Pull LFS objects"</button>
				</div>
			);
		},
	}
	meta.extend(lfs);
	for (i, part) in meta.iter().enumerate() {
		if i > 0 {
			ui!(ui, r.meta => <span class="sep">"·"</span>);
		}
		ui!(ui, r.meta => <span class="mono">{part.clone()}</span>);
	}
	let px = ui!(ui, r.meta => <span class="kd-px mono" aria-live="polite"/>).root;
	view.map(|view| Viewer { view, frame: r.frame, px })
}

/// A secondary press on an image opened its context menu ([`menu`], through
/// the view): it goes no further, so the window's press-outside does not
/// close that menu at once.
fn context_press(_app: &mut Kraken, ev: &mut Event) {
	if ev.button == PointerButton::Secondary && ev.is_prevented() {
		ev.stop();
	}
}

/// Advances the image views (worker results, camera motion, the link) and
/// keeps the facts lines in step; true while they need frames.
pub fn tick(app: &mut Kraken, now: f64) -> bool {
	let Kraken { ui, diff, .. } = app;
	let media = &mut diff.media;
	let more = match (&mut media.old, &mut media.new) {
		(Some(a), Some(b)) => link::tick(ui, &mut [&mut a.view, &mut b.view], now),
		(Some(v), None) | (None, Some(v)) => v.view.tick(ui, now),
		(None, None) => return false,
	};
	for slot in [&mut media.old, &mut media.new] {
		let Some(viewer) = slot else {
			continue;
		};
		if let Some(failure) = viewer.view.failure() {
			let detail = failure.detail.clone();
			let title = match failure.kind {
				FailureKind::TooLarge(_) => "Too large to show",
				_ => "Can’t show this image",
			};
			if let Some(viewer) = slot.take() {
				let frame = viewer.frame;
				viewer.view.unmount(ui);
				ui.remove_class(frame, "img");
				ui!(ui, frame =>
					<div class="kd-mcard warn">
						<span class="kd-card-ic"><i:warn/></span>
						<div class="t">{title}</div>
						<div class="s mono">{detail}</div>
					</div>
				);
			}
			continue;
		}
		if viewer.view.take_facts_changed() {
			let readout = viewer.view.facts().readout().unwrap_or_default();
			ui.toggle_class(viewer.px, "on", !readout.is_empty());
			ui.set_text(viewer.px, &readout);
		}
	}
	more
}

/// Whether the shown change has image sides and each has its picture on
/// screen (or its failure card): scenarios settle on it.
pub fn ready(app: &Kraken) -> bool {
	let media = &app.diff.media;
	media.images
		&& [&media.old, &media.new]
			.into_iter()
			.flatten()
			.all(|v| v.view.timings().visible_ms.is_some())
}

/// The `state` JSON's `media`: each image side's zoom (percent) and the
/// image's rectangle in its view (`[x, y, w, h]`, CSS px); `null` sides
/// show no image.
pub fn state(app: &Kraken) -> serde_json::Value {
	let side = |v: &Option<Viewer>| {
		v.as_ref()
			.map(|v| serde_json::json!({ "zoom": v.view.facts().zoom, "rect": v.view.image_rect() }))
	};
	serde_json::json!({ "old": side(&app.diff.media.old), "new": side(&app.diff.media.new) })
}

/// Image view `id` ([`OLD`] or [`NEW`]) for [`EditorHost::image`].
pub fn image(app: &mut Kraken, id: u64) -> Option<ImageMut<'_, Kraken>> {
	let Kraken { ui, diff, .. } = app;
	let slot = match id {
		OLD => &mut diff.media.old,
		NEW => &mut diff.media.new,
		_ => return None,
	};
	Some(ImageMut { ui, view: &mut slot.as_mut()?.view })
}

/// ⌘+ / ⌘− / ⌘0 while the surface compares images: zooms the focused side
/// (else the new one; the link moves the other). False when no image
/// shows (the keys then size the diff text).
pub fn zoom(app: &mut Kraken, step: Zoom) -> bool {
	let Kraken { ui, diff, .. } = app;
	let media = &mut diff.media;
	let focused = |v: &Viewer| {
		ui.focused()
			.is_some_and(|f| ui.ancestors(f).any(|a| a == v.frame))
	};
	let viewer = match (&mut media.old, &mut media.new) {
		(Some(old), _) if focused(old) => old,
		(_, Some(new)) => new,
		(Some(old), None) => old,
		(None, None) => return false,
	};
	match step {
		Zoom::In => viewer.view.step_zoom(ui, true),
		Zoom::Out => viewer.view.step_zoom(ui, false),
		Zoom::Reset => viewer.view.zoom(ui, ImageZoom::Fit, None),
	}
	true
}

/// The context menu of image view `id` at viewport (`x`, `y`); `pixel`:
/// the pointer is over the image (Copy colour applies).
pub fn menu(app: &mut Kraken, id: u64, x: f32, y: f32, pixel: bool) {
	let mut items = vec![
		MenuItem::new("Copy image")
			.lead(Icon::Copy)
			.sub("⌘C")
			.on_click(move |app: &mut Kraken| editor_media::copy_image(app, id)),
	];
	if pixel {
		items.push(
			MenuItem::new("Copy colour")
				.lead(Icon::Image)
				.sub("⇧⌘C")
				.on_click(move |app: &mut Kraken| editor_media::copy_color(app, id)),
		);
	}
	items.push(MenuItem::separator());
	items.push(
		MenuItem::new("Fit")
			.lead(Icon::Fit)
			.sub("⌘0")
			.on_click(move |app: &mut Kraken| {
				if let Some(ImageMut { ui, view }) = image(app, id) {
					view.zoom(ui, ImageZoom::Fit, None);
				}
			}),
	);
	items.push(
		MenuItem::new("Actual size")
			.lead(Icon::ZoomIn)
			.on_click(move |app: &mut Kraken| {
				if let Some(ImageMut { ui, view }) = image(app, id) {
					view.zoom(ui, ImageZoom::Hundred, None);
				}
			}),
	);
	super::super::menus::open_at(app, x, y, items);
}

#[cfg(test)]
mod tests {
	use super::bytes;

	#[test]
	fn sizes_read_in_binary_units() {
		assert_eq!(bytes(512), "512 B");
		assert_eq!(bytes(1536), "1.5 KB");
		assert_eq!(bytes(40 * 1024 * 1024), "40 MB");
	}
}
