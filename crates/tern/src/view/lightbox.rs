//! The image lightbox: a click on an image in a program's surface shows it
//! large over the dimmed window.
//!
//! Images come from omp's attachments and tools' screenshots
//! (`stencil_surface::Output::Zoom`), from figures' drawings in its
//! replies (`Output::Figure`, `Output::Diagram`), and from the Expand button
//! of (or a double-click on) a surface `media` node's picture
//! (`super::surface_media`).
//!
//! The image is the editor's [`ImageView`], hosted under [`BLOCK`]: it
//! opens fitted, pinches or takes the mouse wheel to zoom about the pointer,
//! two-finger scrolls or drags to pan (a drag with a fling), double-clicks
//! or smart-magnifies between fit and 100%, and takes the view's keys
//! (⌘+ / ⌘− / ⌘0, `f`, `i`, ⌘C). The images
//! beside the clicked one (a message's attachment row) come along: ←/→
//! and the side buttons step through them, the bar counting `2 / 3`. The
//! bar names the image and carries the view's zoom menu, Open (when the
//! program named the image's file or page) and Close. Esc, Close or a
//! press anywhere off the image (the margin, beside a fitted image) closes
//! it. Right-click: Copy image, Copy color, Fit, Actual size, Open. The
//! overlay is always dark (its own `data-theme`), as photo viewers are.
//!
//! DOM: `.tn-lb[role=dialog]` > `.tn-lb-bar` (`.tn-lb-name`, `.tn-lb-count`,
//! the view's tools, Open, Close), `.tn-lb-frame` (the view, or
//! `.tn-lb-err` when it cannot decode), `.tn-lb-nav.prev` / `.next`.

use std::sync::Arc;

use stencil_editor::{
	EditorHost, ImageMut, ImageView, Zoom,
	media::{copy_color, copy_image},
};
use stencil_kit::{MenuItem, Popover, PopoverDismiss, PopoverFocus, PopoverHandle};
use stencil_markdown_view::MarkdownView;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, Key, Modifiers, NodeId, ui};

use super::Tern;

/// The id the lightbox's image view is hosted under (no block has it).
pub const BLOCK: u64 = u64::MAX - 2;

/// One image the lightbox steps through.
#[derive(Clone)]
pub struct Shot {
	/// Its bytes (the surface blob).
	pub bytes: Arc<[u8]>,
	/// What the program calls it (may be empty).
	pub name:  String,
	/// Its file or page, which Open hands to the system.
	pub href:  Option<String>,
}

/// The open lightbox, if any.
#[derive(Default)]
pub struct Lightbox {
	/// The overlay.
	open:  Option<Shown>,
	/// The registered overlay.
	layer: Option<PopoverHandle>,
}

/// The overlay while it shows.
struct Shown {
	/// `.tn-lb`.
	root:  NodeId,
	/// `.tn-lb-frame`, the view's parent.
	frame: NodeId,
	/// The bar's slot for the view's tools.
	tools: NodeId,
	/// `.tn-lb-name`.
	name:  NodeId,
	/// `.tn-lb-count`.
	count: NodeId,
	/// The Open button.
	open:  NodeId,
	/// The image view (`None` once it failed and its card shows).
	view:  Option<ImageView>,
	/// The images.
	shots: Vec<Shot>,
	/// The one shown.
	at:    usize,
}

/// Whether the lightbox shows.
pub const fn is_open(app: &Tern) -> bool {
	app.lightbox.open.is_some()
}

/// Shows `shots[at]` over the window, replacing any lightbox.
pub fn open(app: &mut Tern, shots: Vec<Shot>, at: usize) {
	if shots.is_empty() {
		return;
	}
	close(app);
	super::menus::close(app);
	let at = at.min(shots.len() - 1);
	let gallery = shots.len() > 1;
	let ui = &mut app.ui;
	let layer = Popover::new()
		.dismiss(PopoverDismiss::Modal)
		.focus(PopoverFocus::Restore)
		.on_close(|app: &mut Tern| {
			close(app);
		})
		.open(ui);
	ui.add_class(layer.root, "tn-lb-host");
	if let Some(backdrop) = ui.parent(layer.root) {
		ui.add_class(backdrop, "tn-lb-layer");
	}
	let r = ui!(ui, layer.root =>
		<div class="tn-lb" data-theme="dark" role="dialog" aria-label="Image" tabindex="-1"
			on:keydown={key}
			on:pointerdown={backdrop}>
			<div class="tn-lb-bar" on:pointerdown={bar_press}>
				<span ref=name class="tn-lb-name"/>
				<span ref=count class="tn-lb-count"/>
				<span ref=tools class="tn-lb-tools"/>
				<button ref=open class="btn sm tn-lb-open" title="Open in its app"
					on:click={|app: &mut Tern, _| open_outside(app)}><i:open/>"Open"</button>
				<button class="icon-btn tn-lb-close" title="Close  Esc" aria-label="Close"
					on:click={|app: &mut Tern, _| { close(app); }}><i:x/></button>
			</div>
			<div ref=frame class="tn-lb-frame"/>
			<button ref=prev class="icon-btn tn-lb-nav prev" title="Previous image  ←" aria-label="Previous image"
				on:pointerdown={|_app: &mut Tern, ev: &mut Event| ev.stop()}
				on:click={|app: &mut Tern, _| step(app, false)}><i:chev-r/></button>
			<button ref=next class="icon-btn tn-lb-nav next" title="Next image  →" aria-label="Next image"
				on:pointerdown={|_app: &mut Tern, ev: &mut Event| ev.stop()}
				on:click={|app: &mut Tern, _| step(app, true)}><i:chev-r/></button>
		</div>
	);
	ui.toggle_class(r.root, "gallery", gallery);
	stencil_kit::focus::contain(ui, r.root);
	app.lightbox.layer = Some(layer);
	app.lightbox.open = Some(Shown {
		root: r.root,
		frame: r.frame,
		tools: r.tools,
		name: r.name,
		count: r.count,
		open: r.open,
		view: None,
		shots,
		at,
	});
	show(app, at);
	app.render();
}

/// Shows mermaid diagram `source` large (a figure's Open): drawn for the
/// overlay's dark theme as a vector, so it pans and zooms sharp.
pub fn open_diagram(app: &mut Tern, source: &str) {
	let Some(svg) = stencil_diagram_view::diagram_svg(source, stencil_kit::Theme::Dark) else {
		return;
	};
	let name = String::from("Mermaid diagram");
	open(app, vec![Shot { bytes: Arc::from(svg.into_bytes()), name, href: None }], 0);
}

/// Wires `view`'s Copy buttons and mermaid figures to Tern.
///
/// Copy buttons go to the clipboard and its mermaid figures'
/// Open and drawings to [`open_diagram`], as program surfaces do: for
/// Tern's own markdown (Carly's answers, notebooks), whose buttons else
/// say "Copied" and copy nothing.
pub fn hooked(view: MarkdownView<Tern>) -> MarkdownView<Tern> {
	view
		.on_copy(|app: &mut Tern, text: &str| app.ui.copy(text.to_owned()))
		.on_open(|app: &mut Tern, _, source: &str, _| {
			// After the click finishes bubbling, as surfaces' figures open
			// it (their asks run after the event).
			let source = source.to_owned();
			app.ui
				.after(0.0, move |app: &mut Tern| open_diagram(app, &source));
		})
}

/// Shows standalone SVG figure `svg` large (a click on a figure's drawing):
/// a vector, so it pans and zooms sharp.
pub fn open_figure(app: &mut Tern, svg: String) {
	let name = String::from("SVG figure");
	open(app, vec![Shot { bytes: Arc::from(svg.into_bytes()), name, href: None }], 0);
}

/// Shows image `at` in a fresh view (opening fitted).
fn show(app: &mut Tern, at: usize) {
	let waker = EditorHost::waker(app);
	let Tern { ui, lightbox, .. } = app;
	let Some(lb) = lightbox.open.as_mut() else {
		return;
	};
	let Some(shot) = lb.shots.get(at).cloned() else {
		return;
	};
	lb.at = at;
	if let Some(view) = lb.view.take() {
		view.unmount(ui);
	}
	ui.clear_children(lb.frame);
	ui.clear_children(lb.tools);
	let mut view = ImageView::mount(ui, lb.frame, lb.tools, BLOCK);
	view.set_wheel_zoom(true);
	let name = if shot.name.is_empty() {
		"Image"
	} else {
		shot.name.as_str()
	};
	view.load(ui, shot.bytes, name, &waker);
	view.focus(ui);
	lb.view = Some(view);
	ui.set_text(lb.name, name);
	ui.set_attr(lb.root, "aria-label", format!("Image: {name}"));
	let count = if lb.shots.len() > 1 {
		format!("{} / {}", at + 1, lb.shots.len())
	} else {
		String::new()
	};
	ui.set_text(lb.count, &count);
	ui.toggle_class(lb.open, "off", shot.href.is_none());
}

/// Steps to the next (`forward`) or previous image, wrapping around.
fn step(app: &mut Tern, forward: bool) {
	let Some(lb) = app.lightbox.open.as_ref() else {
		return;
	};
	let n = lb.shots.len();
	if n < 2 {
		return;
	}
	let at = if forward {
		(lb.at + 1) % n
	} else {
		(lb.at + n - 1) % n
	};
	show(app, at);
	app.render();
}

/// Hands the shown image's file or page to the system.
fn open_outside(app: &mut Tern) {
	let Some(href) = app
		.lightbox
		.open
		.as_ref()
		.and_then(|lb| lb.shots.get(lb.at))
		.and_then(|s| s.href.clone())
	else {
		return;
	};
	close(app);
	app.system.open_url(&href);
}

/// Keys the image view leaves: Esc closes, ←/→ step through the images
/// (the view gives them up while there are several, [`keeps`]).
fn key(app: &mut Tern, ev: &mut Event) {
	let plain = !ev.mods.primary && !ev.mods.secondary && !ev.mods.alt;
	match ev.key {
		Some(Key::Left) if plain => step(app, false),
		Some(Key::Right) if plain => step(app, true),
		_ => return,
	}
	ev.prevent();
	ev.stop();
}

/// Whether the lightbox's view gives `key` up to it
/// ([`CodeHost::keeps`](stencil_code::CodeHost::keeps)): plain ←/→ while there
/// are images to step to.
pub fn keeps(app: &Tern, key: &Key, mods: Modifiers) -> bool {
	let plain = !mods.primary && !mods.secondary && !mods.alt;
	plain
		&& matches!(key, Key::Left | Key::Right)
		&& app
			.lightbox
			.open
			.as_ref()
			.is_some_and(|lb| lb.shots.len() > 1)
}

/// A press on the bar's own empty space closes the lightbox like the margin;
/// one on its name or buttons stays.
fn bar_press(app: &mut Tern, ev: &mut Event) {
	if ev.target == ev.current {
		close(app);
	}
	ev.stop();
}

/// A press anywhere that is not the image (the dimmed margin, the frame
/// around a fitted image, the stage beside it) closes the lightbox; the
/// bar, buttons and popovers stop their own presses or are not bare.
fn backdrop(app: &mut Tern, ev: &mut Event) {
	let Some(lb) = app.lightbox.open.as_ref() else {
		return;
	};
	let bare = ev.target == lb.root
		|| ev.target == lb.frame
		|| lb
			.view
			.as_ref()
			.is_some_and(|v| v.bare_at(&app.ui, ev.target, ev.x, ev.y));
	if bare {
		close(app);
		ev.stop();
	}
}

/// The lightbox's image view, for [`EditorHost::image`].
pub fn image(app: &mut Tern) -> Option<ImageMut<'_, Tern>> {
	let Tern { ui, lightbox, .. } = app;
	let view = lightbox.open.as_mut()?.view.as_mut()?;
	Some(ImageMut { ui, view })
}

/// Advances the view (decodes landing, camera motion); a view that cannot
/// show its image gives way to a card saying why. True while it needs
/// frames.
pub fn tick(app: &mut Tern) -> bool {
	let now = app.ui.now;
	let Tern { ui, lightbox, .. } = app;
	let Some(lb) = lightbox.open.as_mut() else {
		return false;
	};
	let Some(view) = lb.view.as_mut() else {
		return false;
	};
	let more = view.tick(ui, now);
	if let Some(failure) = view.failure() {
		let detail = failure.detail.clone();
		if let Some(view) = lb.view.take() {
			view.unmount(ui);
		}
		ui!(ui, lb.frame =>
			<div class="tn-lb-err" role="status">
				<span class="tn-lb-err-t">"Can’t show this image"</span>
				<span class="tn-lb-err-s">{detail}</span>
			</div>
		);
		return false;
	}
	more
}

/// The image's context menu at viewport (`x`, `y`); `pixel`: the pointer
/// is over the image (Copy color applies).
pub fn menu(app: &mut Tern, x: f32, y: f32, pixel: bool) {
	let mut items = vec![
		MenuItem::new("Copy Image")
			.lead(Icon::Copy)
			.sub("⌘C")
			.on_click(|app: &mut Tern| copy_image(app, BLOCK)),
	];
	if pixel {
		items.push(
			MenuItem::new("Copy Color")
				.lead(Icon::Image)
				.sub("⇧⌘C")
				.on_click(|app: &mut Tern| copy_color(app, BLOCK)),
		);
	}
	let zoom = |to: Zoom| {
		move |app: &mut Tern| {
			if let Some(ImageMut { ui, view }) = image(app) {
				view.zoom(ui, to, None);
			}
		}
	};
	items.push(MenuItem::separator());
	items.push(
		MenuItem::new("Fit")
			.lead(Icon::Fit)
			.sub("⌘0")
			.on_click(zoom(Zoom::Fit)),
	);
	items.push(
		MenuItem::new("Actual Size")
			.lead(Icon::ZoomIn)
			.on_click(zoom(Zoom::Hundred)),
	);
	let href = app
		.lightbox
		.open
		.as_ref()
		.is_some_and(|lb| lb.shots.get(lb.at).is_some_and(|s| s.href.is_some()));
	if href {
		items.push(MenuItem::separator());
		items.push(
			MenuItem::new("Open in Its App")
				.lead(Icon::Open)
				.on_click(open_outside),
		);
	}
	super::menus::open_at(app, x, y, items);
}

/// Closes the lightbox and gives focus back to what had it before (else
/// the grid); whether it was open.
pub fn close(app: &mut Tern) -> bool {
	let Some(mut lb) = app.lightbox.open.take() else {
		return false;
	};
	if let Some(view) = lb.view.take() {
		view.unmount(&mut app.ui);
	}
	if let Some(layer) = app.lightbox.layer.take() {
		layer.close(&mut app.ui);
	}
	let focused = app.ui.focused();
	super::stage::return_focus(app, focused);
	app.render();
	true
}

/// Whether the shown image is on screen (or its card is): what scenarios
/// settle on; true without a lightbox.
pub fn settled(app: &Tern) -> bool {
	app.lightbox
		.open
		.as_ref()
		.is_none_or(|lb| lb.view.as_ref().is_none_or(ImageView::settled))
}

/// What the lightbox shows, for `state`.
pub fn state(app: &Tern) -> serde_json::Value {
	let Some(lb) = app.lightbox.open.as_ref() else {
		return serde_json::Value::Null;
	};
	serde_json::json!({
		"at": lb.at,
		"count": lb.shots.len(),
		"name": lb.shots.get(lb.at).map(|s| s.name.clone()),
		"zoom": lb.view.as_ref().map(|v| v.facts().zoom),
		"rect": lb.view.as_ref().and_then(ImageView::image_rect),
		"failed": lb.view.is_none(),
	})
}
