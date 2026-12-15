//! The Files pane's views in the title bar, over the pane.
//!
//! Tiles with horizontal tabs keep the band of the tab bar over the Files
//! pane free (the lead's `--ft-free`, files-layout.css). The pane's views
//! sit there as a small segmented control (`.tb-fv`, files.css), right
//! aligned a gap before the pane's edge, gliding with it: Files, then in a
//! git checkout Changes and Branches & tags (`file_tree.view_tabs`). A click
//! on another view shows it; on the one shown, it hides the pane. While the
//! pane is hidden the control is its Files segment alone, after the session
//! button: the pane's opener, in place of the pane tools' Files toggle.
//!
//! Where the band has no room for it beside the session button's name, the
//! name folds away and the button keeps its glyph (its name still its
//! tooltip and accessible name). Where it has no room even so (a narrow
//! pane, a large avatar: [`fit`] measures each frame), it leaves the band,
//! the name comes back and the header's title drops the views down instead
//! ([`super::switch`]), as in every other layout, where the control never
//! shows. While it shows, the
//! header leaves out what it says: the folder glyph, and the Changes
//! sheet's ± (`.ft.band`, `.ft.tabs`).
//!
//! DOM (the tab bar's `.tb-lead`, after the session button):
//!
//! ```text
//! div.tb-fv[role=group]  (.open: the pane shows; .out: no room in the band, inert;
//!                         the lead .fv-out with it, or .st-icon: the session name folded)
//!   button.fv-b ×3       Files · Changes · Branches & tags (.on: shown)
//! span.tb-fv-at          where the control ends while the pane shows ([`fit`])
//! ```

use stencil_tern_icons::Icon;
use stencil_ui::{NodeId, ui};

use super::{FilesTab, Tern};
use crate::view::{tabbar, zoom};

/// Room (CSS px, the tab bar's zoom) kept between the lead's last button
/// and the control (`--fv-to`, files-layout.css).
const TO: f32 = 4.0;

/// The session name's room (CSS px) beyond the name: 6 before it, 2 after
/// (files-layout.css, `.tn-session-tab .nm`).
const NAME_ROOM: f32 = 8.0;

/// The control in the band ([`mount`], [`fit`]).
#[derive(Debug, Default)]
pub struct Band {
	/// `div.tb-fv`.
	root: NodeId,
	/// `span.tb-fv-at`.
	at:   NodeId,
	/// The layout has the band: the control shows (as measured).
	here: bool,
	/// How the control stands beside the shown pane.
	fit:  Fit,
	/// The session name's frame width last given (`--st-nm`, CSS px).
	name: f32,
}

/// Whether the band beside the shown pane has room for the control.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Fit {
	/// Beside the session button whole.
	#[default]
	Full,
	/// Only with the session button's name folded away.
	Icon,
	/// Not at all: the header's title drops the views down.
	Out,
}

#[derive(Clone, Copy)]
struct Pick(FilesTab);

/// The views, in their segments' order.
const VIEWS: [FilesTab; 3] = [FilesTab::Files, FilesTab::Changes, FilesTab::Refs];

fn view_name(tab: FilesTab) -> std::borrow::Cow<'static, str> {
	match tab {
		FilesTab::Files => stencil_i18n::tr!("files_carly.files_mod.files"),
		FilesTab::Changes => stencil_i18n::tr!("files_carly.files_mod.changes"),
		FilesTab::Refs => stencil_i18n::tr!("files_carly.files_mod.branches_and_tags"),
	}
}

/// Mounts the control at the end of the tab bar's lead (after the session
/// button, [`crate::view::sessions::mount`]).
pub fn mount(app: &mut Tern) {
	let lead = tabbar::lead(app);
	let ui = &mut app.ui;
	let root = ui!(retain ui, lead =>
		<div class="tb-fv" role="group"
			aria-label={stencil_i18n::tr!("files_carly.files_mod.files_pane")}>
			<button class="fv-b" type="button" aria-label={view_name(FilesTab::Files)}
				on:click={Pick(FilesTab::Files)}><i:files/></button>
			<button class="fv-b" type="button" aria-label={view_name(FilesTab::Changes)}
				on:click={Pick(FilesTab::Changes)}><i:diff/></button>
			<button class="fv-b" type="button" aria-label={view_name(FilesTab::Refs)}
				on:click={Pick(FilesTab::Refs)}><i:branch/></button>
		</div>
	);
	let at = ui!(retain ui, lead => <span class="tb-fv-at" aria-hidden="true"/>);
	ui.on_action::<Pick>(root, |doc, pick| {
		let tab = pick.0;
		crate::view::defer(doc, move |app| self::pick(app, tab));
		true
	});
	app.tree.band = Band { root, at, ..Band::default() };
	sync(app);
}

/// A click on `tab`'s segment: the pane opens on its last view while hidden;
/// shown, the view it shows hides it and another view shows.
fn pick(app: &mut Tern, tab: FilesTab) {
	if !super::shows(app) || tab == super::tab(app) {
		super::toggle(app);
	} else {
		super::switch::choose(app, tab);
	}
}

/// Whether the control shows in the band beside the shown pane.
pub(super) fn holds(app: &Tern) -> bool {
	let band = &app.tree.band;
	band.here && band.fit != Fit::Out && super::shows(app)
}

/// Whether the control in the band shows the views: it [`holds`] the pane's
/// opener and, in a git checkout, its views (unless View tabs is off).
pub(super) fn holds_views(app: &Tern) -> bool {
	holds(app) && super::in_repo(app) && app.session.settings.file_tree.view_tabs
}

/// Brings the control up to the pane: hidden, its Files segment alone; shown,
/// its views with the one shown marked, or out of the band without room.
pub fn sync(app: &mut Tern) {
	let root = app.tree.band.root;
	if root == NodeId::default() {
		return;
	}
	let open = super::shows(app);
	let views = open && super::in_repo(app) && app.session.settings.file_tree.view_tabs;
	let shown = super::tab(app);
	let out = open && app.tree.band.fit == Fit::Out;
	let lead = tabbar::lead(app);
	app.ui.toggle_class(lead, "fv-out", out);
	app.ui
		.toggle_class(lead, "st-icon", open && app.tree.band.fit == Fit::Icon);
	app.ui
		.memo::<Band, _>(root, (open, views, shown, out, stencil_i18n::revision()), |doc, root| {
			doc.toggle_class(root, "open", open);
			doc.toggle_class(root, "out", out);
			if out {
				doc.set_attr(root, "inert", true);
			} else {
				doc.remove_attr(root, "inert");
			}
			let buttons = doc.children(root).to_vec();
			for (&button, tab) in buttons.iter().zip(VIEWS) {
				let on = open && (tab == shown || !views);
				let title = if on || !open {
					super::toggle_title(open)
				} else {
					view_name(tab).into_owned()
				};
				if tab == FilesTab::Files || views {
					doc.remove_attr(button, "hidden");
				} else {
					doc.set_attr(button, "hidden", true);
				}
				doc.toggle_class(button, "on", on);
				doc.set_attr(button, "aria-pressed", if on { "true" } else { "false" });
				doc.set_attr(button, "title", title);
			}
		});
}

/// Measures whether the control has room in the band beside the shown pane
/// (each frame, after layout): from the lead's last button and [`TO`] to
/// where it ends (`.tb-fv-at`, a gap before the pane's edge), counted as if
/// the session button showed its name whole, then as if it showed none
/// ([`Fit`]). The lead keeps the opener's room only while the control is in
/// the band, and the name keeps its width however much of it shows, so the
/// room measured is the same whatever the answer: no answer flips the next.
pub fn fit(app: &mut Tern) {
	let Band { root, at, here, fit, .. } = app.tree.band;
	if root == NodeId::default() {
		return;
	}
	let now_here = app.ui.rendered(root);
	let mut now_fit = fit;
	let zoom = zoom::factor(app);
	let name = now_here.then(|| session_name(app)).flatten();
	// The name's frame is as wide as the name and its room, so its fold
	// glides from there.
	if let Some((_, full)) = name {
		let px = full / zoom;
		if (px - app.tree.band.name).abs() > 0.01 {
			app.tree.band.name = px;
			let lead = tabbar::lead(app);
			app.ui
				.style(lead)
				.var("--st-nm", stencil_ui::css::Length::Px(px));
		}
	}
	// Measured once the pane's room is the stage's (`sync_width`), not in
	// a frame between the pane turning on and its sync.
	if now_here && app.tree.open && super::shows(app) {
		let lead = tabbar::lead(app);
		let children = app.ui.children(lead).to_vec();
		let mut start = app.ui.rect(lead).raw().x;
		// Its buttons, not the session hairline (`::after`), which stands
		// past the room.
		for n in children {
			if n != root && n != at && app.ui.node(n).pseudo.is_none() && app.ui.rendered(n) {
				let r = app.ui.rect(n).raw();
				if r.w > 0.0 {
					start = start.max(r.x + r.w);
				}
			}
		}
		let end = app.ui.rect(at).raw().x;
		let need = app.ui.rect(root).raw().w - 0.5;
		// The name's frame shows `shown` of its `full` width now.
		let (shown, full) = name.unwrap_or_default();
		let whole = end - start - TO * zoom - (full - shown);
		now_fit = if whole >= need {
			Fit::Full
		} else if whole + full >= need {
			Fit::Icon
		} else {
			Fit::Out
		};
	}
	if (now_here, now_fit) == (here, fit) {
		return;
	}
	app.tree.band.here = now_here;
	app.tree.band.fit = now_fit;
	sync(app);
	app.render();
}

/// The session button's name frame (`.nmw`, files-layout.css): the width
/// it shows now and the name's own with its room, viewport px; `None` while
/// the button is hidden (one session).
fn session_name(app: &mut Tern) -> Option<(f32, f32)> {
	let bar = crate::view::sessions::bar(app);
	if !app.ui.rendered(bar) {
		return None;
	}
	let frame = app
		.ui
		.children(bar)
		.iter()
		.copied()
		.find(|&n| app.ui.has_class(n, "nmw"))?;
	let name = app.ui.children(frame).first().copied()?;
	let shown = app.ui.rect(frame).raw().w;
	let full = app.ui.rect(name).raw().w + NAME_ROOM * zoom::factor(app);
	Some((shown, full))
}
