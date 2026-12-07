//! The image lightbox: a click on an image in a program's surface shows it
//! large over the dimmed window.
//!
//! Images come from omp's attachments and tools' screenshots
//! (`stencil_surface::Output::Zoom`), from figures' drawings and Markdown
//! images in its replies (`Output::Figure`, `Output::Diagram`,
//! `Output::Image`) and in notebooks (`super::notebook::output::Images::wire`),
//! and from the Expand button of (or a double-click on) a surface `media`
//! node's picture (`super::surface_media`).
//!
//! The image is the editor's [`ImageView`], hosted under [`BLOCK`]: it
//! opens fitted, pinches or takes the mouse wheel to zoom about the pointer,
//! two-finger scrolls or drags to pan (a drag with a fling), double-clicks
//! or smart-magnifies between fit and 100%, and takes the view's keys
//! (⌘+ / ⌘− / ⌘0, `f`, `i`, ⌘C). The images
//! beside the clicked one (a message's attachment row) come along: ←/→
//! and the side buttons step through them, the bar counting `2 / 3`. The
//! bar names the image and carries the view's zoom menu, Open (when the
//! program named the image's file or page) and Close. Esc, Close, a
//! press anywhere off the image (the margin, beside a fitted image) or
//! pulling an image that is not zoomed in up or down (dragged, or two
//! fingers on the trackpad: [`pull`]) closes it. Right-click: Copy image,
//! Copy color, Fit, Actual size, Open. The overlay is always dark (its own
//! `data-theme`), as photo viewers are.
//!
//! On the phone the lightbox is a full-screen viewer with the chat's way
//! back, a figure's Diagram | Source switch and a glass bar of Fit, 100%,
//! Copy and Share… ([`phone`]); there it also shows a 3D model fence large
//! ([`open_model`], `Output::Model`: a tap on the figure), turning it in a
//! [`MediaView`]'s model view hosted under [`MODEL`].
//!
//! DOM: `.tn-lb[role=dialog]` > `.tn-lb-bar` (`.tn-lb-name`, `.tn-lb-count`,
//! the view's tools, Open, Close), `.tn-lb-frame` (the view, or
//! `.tn-lb-err` when it cannot decode), `.tn-lb-nav.prev` / `.next`.

use std::sync::Arc;

use stencil_editor::{
	EditorHost, ImageMut, ImageView, Media, MediaMut, MediaView, Zoom,
	media::{copy_color, copy_image},
};
use stencil_i18n::tr;
use stencil_kit::{MenuItem, Popover, PopoverDismiss, PopoverFocus, PopoverHandle};
use stencil_markdown_view::MarkdownView;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, Key, Modifiers, NodeId, Ui, ui};

use self::pull::Pull;
use super::Tern;

mod phone;
mod pull;

/// The id the lightbox's image view is hosted under (no block has it).
pub const BLOCK: u64 = u64::MAX - 2;

/// The id the phone's 3D viewer's model view is hosted under: Tern's
/// `EditorHost` routes its `media` and `asset` asks to [`media`] and
/// [`asset`].
pub const MODEL: u64 = u64::MAX - 3;

/// One image the lightbox steps through.
#[derive(Clone)]
pub struct Shot {
	/// Its bytes (the surface blob).
	pub bytes:  Arc<[u8]>,
	/// What the program calls it (may be empty).
	pub name:   String,
	/// Its file or page, which Open hands to the system.
	pub href:   Option<String>,
	/// The fence it was drawn from (a figure's), which the phone's Source
	/// shows.
	pub source: Option<Fence>,
}

/// A figure's fence: its language and source.
#[derive(Clone, Debug)]
pub struct Fence {
	/// The fence's language, lowercased (`mermaid`, `svg`, `obj`).
	pub lang: String,
	/// Its source.
	pub text: String,
}

/// The open lightbox, if any.
#[derive(Default)]
pub struct Lightbox {
	/// The overlay.
	open:  Option<Shown>,
	/// The registered overlay.
	layer: Option<PopoverHandle>,
	/// How many times the phone's 3D viewer opened (its hint shows the
	/// first few).
	hints: u8,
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
	/// `.tn-lb-count` (the phone's sub-line).
	count: NodeId,
	/// The Open button (the desktop's bar).
	open:  Option<NodeId>,
	/// The image view (`None` once it failed and its card shows, or for a
	/// model).
	view:  Option<ImageView>,
	/// The phone's 3D viewer's model view.
	model: Option<MediaView>,
	/// The model's fence.
	fence: Option<Fence>,
	/// The phone's chrome.
	phone: Option<phone::Chrome>,
	/// The images (none for a model).
	shots: Vec<Shot>,
	/// The one shown.
	at:    usize,
	/// A gesture pulling the picture away.
	pull:  Pull,
}

/// The overlay's parts a lightbox keeps, whichever chrome it wears.
struct Parts {
	/// `.tn-lb`.
	root:  NodeId,
	/// `.tn-lb-frame`.
	frame: NodeId,
	/// The view's tools slot.
	tools: NodeId,
	/// `.tn-lb-name`.
	name:  NodeId,
	/// `.tn-lb-count`.
	count: NodeId,
	/// The Open button.
	open:  Option<NodeId>,
}

/// Whether the lightbox shows.
pub const fn is_open(app: &Tern) -> bool {
	app.lightbox.open.is_some()
}

/// Shows `shots[at]` over the window, replacing any lightbox.
pub fn open(app: &mut Tern, shots: Vec<Shot>, at: usize) {
	open_on(app, shots, at, false);
}

/// Shows `shots[at]`, on the phone on its Source when `source` (a diagram
/// that does not draw).
fn open_on(app: &mut Tern, shots: Vec<Shot>, at: usize, source: bool) {
	if shots.is_empty() {
		return;
	}
	close(app);
	super::menus::close(app);
	let at = at.min(shots.len() - 1);
	let gallery = shots.len() > 1;
	let on_phone = super::phone::on(app);
	let ui = &mut app.ui;
	let layer = layer(ui);
	let (parts, chrome) = if on_phone {
		let (parts, chrome) = phone::mount(ui, layer.root, false, false);
		(parts, Some(chrome))
	} else {
		(desktop(ui, layer.root), None)
	};
	pull::wire(ui, parts.root);
	ui.toggle_class(parts.root, "gallery", gallery);
	stencil_kit::focus::contain(ui, parts.root);
	app.lightbox.layer = Some(layer);
	app.lightbox.open = Some(Shown {
		root: parts.root,
		frame: parts.frame,
		tools: parts.tools,
		name: parts.name,
		count: parts.count,
		open: parts.open,
		view: None,
		model: None,
		fence: None,
		phone: chrome,
		shots,
		at,
		pull: Pull::Idle,
	});
	show(app, at);
	if source {
		phone::set_source(app, true, false);
	}
	app.render();
}

/// The modal layer a lightbox lives in, closing it when dismissed.
fn layer(ui: &mut Ui<Tern>) -> PopoverHandle {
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
	layer
}

/// The desktop's overlay: the bar over the frame, the side buttons.
fn desktop(ui: &mut Ui<Tern>, host: NodeId) -> Parts {
	let r = ui!(ui, host =>
		<div class="tn-lb" data-theme="dark" role="dialog" aria-label={tr!("stage.lightbox.image")} tabindex="-1"
			on:keydown={key}
			on:pointerdown={backdrop}>
			<div class="tn-lb-bar" on:pointerdown={bar_press}>
				<span ref=name class="tn-lb-name"/>
				<span ref=count class="tn-lb-count"/>
				<span ref=tools class="tn-lb-tools"/>
				<button ref=open class="btn sm tn-lb-open" title={tr!("stage.lightbox.open_in_its_app")}
					on:click={|app: &mut Tern, _| open_outside(app)}><i:open/>{tr!("stage.lightbox.open")}</button>
				<button class="icon-btn tn-lb-close" title={tr!("stage.lightbox.close_esc")} aria-label={tr!("stage.lightbox.close")}
					on:click={|app: &mut Tern, _| { close(app); }}><i:x/></button>
			</div>
			<div ref=frame class="tn-lb-frame"/>
			<button class="icon-btn tn-lb-nav prev" title={tr!("stage.lightbox.previous_image")} aria-label={tr!("stage.lightbox.previous_image_2")}
				on:pointerdown={|_app: &mut Tern, ev: &mut Event| ev.stop()}
				on:click={|app: &mut Tern, _| step(app, false)}><i:chev-r/></button>
			<button class="icon-btn tn-lb-nav next" title={tr!("stage.lightbox.next_image")} aria-label={tr!("stage.lightbox.next_image_2")}
				on:pointerdown={|_app: &mut Tern, ev: &mut Event| ev.stop()}
				on:click={|app: &mut Tern, _| step(app, true)}><i:chev-r/></button>
		</div>
	);
	Parts {
		root:  r.root,
		frame: r.frame,
		tools: r.tools,
		name:  r.name,
		count: r.count,
		open:  Some(r.open),
	}
}

/// Shows mermaid diagram `source` large (a figure's Open).
///
/// Drawn for the overlay's dark theme as a vector, so it pans and zooms sharp.
/// On the phone it is named by its kind and its source is a segment away; a
/// source mermaid cannot draw opens on that segment.
pub fn open_diagram(app: &mut Tern, source: &str) {
	let on_phone = super::phone::on(app);
	let fence = Fence { lang: String::from("mermaid"), text: source.to_owned() };
	match stencil_diagram_view::diagram_svg(source, stencil_kit::Theme::Dark) {
		Some(svg) => {
			let name = if on_phone {
				phone::diagram_title(source)
			} else {
				tr!("stage.lightbox.mermaid_diagram").into_owned()
			};
			let shot =
				Shot { bytes: Arc::from(svg.into_bytes()), name, href: None, source: Some(fence) };
			open(app, vec![shot], 0);
		},
		None if on_phone => {
			let name = phone::diagram_title(source);
			let shot = Shot { bytes: Arc::from(Vec::new()), name, href: None, source: Some(fence) };
			open_on(app, vec![shot], 0, true);
		},
		None => {},
	}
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

/// Shows standalone SVG figure `svg`, drawn from fence `source`, large (a
/// click on a figure's drawing): a vector, so it pans and zooms sharp.
pub fn open_figure(app: &mut Tern, svg: String, source: String) {
	let name = if super::phone::on(app) {
		stencil_diagram_view::figure::label(&source)
			.unwrap_or_else(|| tr!("stage.lightbox.svg_figure").into_owned())
	} else {
		tr!("stage.lightbox.svg_figure").into_owned()
	};
	let fence = Fence { lang: String::from("svg"), text: source };
	let shot = Shot { bytes: Arc::from(svg.into_bytes()), name, href: None, source: Some(fence) };
	open(app, vec![shot], 0);
}

/// Shows 3D model fence `source` (in `lang`) in the phone's 3D viewer (a
/// tap on its figure).
///
/// Drag turns it, pinch zooms; Reset, Spin, Source and
/// Copy below ([`phone`]). Nothing off the phone, where the figure turns in
/// place.
pub fn open_model(app: &mut Tern, lang: &str, source: String) {
	if !super::phone::on(app) {
		return;
	}
	close(app);
	super::menus::close(app);
	let hint = app.lightbox.hints < phone::HINTS;
	app.lightbox.hints = app.lightbox.hints.saturating_add(1);
	let waker = EditorHost::waker(app);
	let ui = &mut app.ui;
	let layer = layer(ui);
	let (parts, chrome) = phone::mount(ui, layer.root, true, hint);
	let bytes: Arc<[u8]> = Arc::from(source.as_bytes());
	let mut view = MediaView::new(parts.frame, parts.tools, MODEL);
	view.show(ui, Media::Model(&bytes), &format!("fence.{lang}"), &waker);
	if let Some(model) = view.model() {
		model.focus(ui);
	}
	let title = phone::model_title(lang, &source);
	ui.set_text(parts.name, &title);
	ui.set_attr(parts.root, "aria-label", tr!("stage.lightbox.model_label", title = &title));
	stencil_kit::focus::contain(ui, parts.root);
	app.lightbox.layer = Some(layer);
	app.lightbox.open = Some(Shown {
		root:  parts.root,
		frame: parts.frame,
		tools: parts.tools,
		name:  parts.name,
		count: parts.count,
		open:  parts.open,
		view:  None,
		model: Some(view),
		fence: Some(Fence { lang: lang.to_owned(), text: source }),
		phone: Some(chrome),
		shots: Vec::new(),
		at:    0,
		pull:  Pull::Idle,
	});
	app.render();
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
	pull::reset(ui, lb);
	if let Some(view) = lb.view.take() {
		view.unmount(ui);
	}
	ui.clear_children(lb.frame);
	ui.clear_children(lb.tools);
	let mut view = ImageView::mount(ui, lb.frame, lb.tools, BLOCK);
	view.set_wheel_zoom(true);
	let name = if shot.name.is_empty() {
		tr!("stage.lightbox.image")
	} else {
		std::borrow::Cow::Borrowed(shot.name.as_str())
	};
	view.load(ui, shot.bytes, &name, &waker);
	view.focus(ui);
	lb.view = Some(view);
	ui.set_text(lb.name, &name);
	ui.set_attr(
		lb.root,
		"aria-label",
		tr!("stage.lightbox.image_2", name = AsRef::<str>::as_ref(&name),),
	);
	if lb.phone.is_some() {
		phone::shown(app);
		return;
	}
	let count = if lb.shots.len() > 1 {
		format!("{} / {}", at + 1, lb.shots.len())
	} else {
		String::new()
	};
	ui.set_text(lb.count, &count);
	if let Some(open) = lb.open {
		ui.toggle_class(open, "off", shot.href.is_none());
	}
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

/// The phone's 3D viewer's model view, for [`EditorHost::media`] (id
/// [`MODEL`]).
pub fn media(app: &mut Tern) -> Option<MediaMut<'_, Tern>> {
	let Tern { ui, lightbox, .. } = app;
	let view = lightbox.open.as_mut()?.model.as_mut()?;
	Some(MediaMut { ui, view })
}

/// A file the 3D viewer's model names beside itself ([`EditorHost::asset`]
/// for [`MODEL`]): a fence loads none, as the chat's figure does, so the
/// parts it names keep their fallback colors.
pub fn asset(app: &mut Tern, path: &str) {
	if let Some(MediaMut { ui, view }) = media(app) {
		view.asset(ui, path, Err(tr!("stage.lightbox.avatar_no_files").into_owned()));
	}
}

/// Advances the view (decodes landing, camera motion); a view that cannot
/// show its image gives way to a card saying why. True while it needs
/// frames.
pub fn tick(app: &mut Tern) -> bool {
	let now = app.ui.now;
	let more = {
		let Tern { ui, lightbox, .. } = app;
		let Some(lb) = lightbox.open.as_mut() else {
			return false;
		};
		let mut more = false;
		if let Some(view) = lb.view.as_mut() {
			more |= view.tick(ui, now);
			if let Some(failure) = view.failure() {
				let detail = failure.detail.clone();
				if let Some(view) = lb.view.take() {
					view.unmount(ui);
				}
				let mermaid = lb.phone.is_some()
					&& lb
						.shots
						.get(lb.at)
						.and_then(|s| s.source.as_ref())
						.is_some_and(|f| f.lang == "mermaid");
				let (title, detail) = if mermaid {
					(
						tr!("stage.lightbox.mermaid_failed"),
						tr!("stage.lightbox.mermaid_source").into_owned(),
					)
				} else {
					(tr!("stage.lightbox.image_failed"), detail)
				};
				ui!(ui, lb.frame =>
					<div class="tn-lb-err" role="status">
						<span class="tn-lb-err-t">{title}</span>
						<span class="tn-lb-err-s">{detail}</span>
					</div>
				);
				more = false;
			}
		}
		if let Some(model) = lb.model.as_mut() {
			more |= stencil_editor::media::tick(ui, &mut [model], now);
		}
		more
	};
	phone::tick(app) | more
}

/// The image's context menu at viewport (`x`, `y`); `pixel`: the pointer
/// is over the image (Copy color applies).
pub fn menu(app: &mut Tern, x: f32, y: f32, pixel: bool) {
	let mut items = vec![
		MenuItem::new(tr!("stage.lightbox.copy_image"))
			.lead(Icon::Copy)
			.sub(crate::view::menus::glyphs("⌘C"))
			.on_click(|app: &mut Tern| copy_image(app, BLOCK)),
	];
	if pixel {
		items.push(
			MenuItem::new(tr!("stage.lightbox.copy_color"))
				.lead(Icon::Image)
				.sub(crate::view::menus::glyphs("⇧⌘C"))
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
		MenuItem::new(tr!("stage.lightbox.fit"))
			.lead(Icon::Fit)
			.sub(crate::view::menus::glyphs("⌘0"))
			.on_click(zoom(Zoom::Fit)),
	);
	items.push(
		MenuItem::new(tr!("stage.lightbox.actual_size"))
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
			MenuItem::new(tr!("stage.lightbox.open_in_its_app_2"))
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
	pull::stop(&mut app.ui, &lb.pull);
	if let Some(view) = lb.view.take() {
		view.unmount(&mut app.ui);
	}
	if let Some(model) = lb.model.take() {
		model.unmount(&mut app.ui);
	}
	if let Some(layer) = app.lightbox.layer.take() {
		layer.close(&mut app.ui);
	}
	let focused = app.ui.focused();
	super::stage::return_focus(app, focused);
	app.render();
	true
}

/// Whether the shown image (or model) is on screen, or its card is: what
/// scenarios settle on; true without a lightbox.
pub fn settled(app: &Tern) -> bool {
	app.lightbox.open.as_ref().is_none_or(|lb| {
		lb.view.as_ref().is_none_or(ImageView::settled)
			&& lb.model.as_ref().is_none_or(MediaView::settled)
	})
}

/// What the lightbox shows, for `state`.
pub fn state(app: &Tern) -> serde_json::Value {
	let Some(lb) = app.lightbox.open.as_ref() else {
		return serde_json::Value::Null;
	};
	let mut state = serde_json::json!({
		"at": lb.at,
		"count": lb.shots.len(),
		"name": lb.shots.get(lb.at).map(|s| s.name.clone()),
		"zoom": lb.view.as_ref().map(|v| v.facts().zoom),
		"rect": lb.view.as_ref().and_then(ImageView::image_rect),
		"failed": lb.view.is_none() && lb.model.is_none(),
	});
	if let Some(chrome) = &lb.phone {
		state["phone"] = phone::state(chrome, lb);
	}
	state
}
