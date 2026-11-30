//! Transient toasts (`.toast`): a check for successes, and info and error
//! toasts that stay longer with their own icon and tint.

use stencil_ui::{EventKind, HasUi, NodeId, Tag, Ui};

/// How long a success toast stays before fading, in ms (the page's
/// `setTimeout`).
const TOAST_MS: f64 = 2200.0;
/// How long an info or error toast stays, in ms.
const LONG_TOAST_MS: f64 = 5200.0;
/// How long a toast with an action button stays, in ms.
const ACTION_TOAST_MS: f64 = 6000.0;
/// Gap between a toast and a modal sheet it clears, CSS px.
const SHEET_GAP: f32 = 12.0;
/// Closest a toast raised over a sheet comes to the window's top, CSS px:
/// clear of a block's header; with less room it stays at the bottom.
const TOP_EDGE: f32 = 80.0;
/// How often a toast still up checks for a modal sheet opening or leaving
/// under it, ms.
const SHEET_CHECK_MS: f64 = 150.0;
/// Longest sub-line kept (chars); the first line of a multi-line detail.
const SUB_MAX: usize = 120;

/// What a toast reports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToastLevel {
	/// Something happened as asked (check icon, 2.2 s).
	#[default]
	Success,
	/// Worth knowing (`.toast.info`, info icon, 5.2 s).
	Info,
	/// Something failed (`.toast.err`, warn icon, `--bad` ring, 5.2 s).
	Error,
}

impl ToastLevel {
	/// How long a toast of this level stays before fading, in ms: 6 s with
	/// an action button ([`toast_action`]).
	#[must_use]
	pub const fn stay(self, action: bool) -> f64 {
		match (self, action) {
			(_, true) => ACTION_TOAST_MS,
			(Self::Success, false) => TOAST_MS,
			(Self::Info | Self::Error, false) => LONG_TOAST_MS,
		}
	}
}

/// Shows a success toast: [`toast_level`] with [`ToastLevel::Success`].
pub fn toast<A: HasUi>(ui: &mut Ui<A>, text: &str, sub: &str) {
	toast_level(ui, ToastLevel::Success, text, sub);
}

/// Shows a toast under `<body>`, replacing any previous one.
///
/// DOM: `<div class="toast [info|err] [swap]" role="status|alert" aria-live=
/// "polite|assertive"><svg class="ico" aria-hidden="true"/><span>text</span>
/// <span class="toast-sub">sub</span></div>`; `sub` keeps its first line (at
/// most 120 characters, an ellipsis where it is cut). In a window at most 600px
/// wide the text stands over `sub`, both wrapping, `sub` at body size.
/// Errors are alerts, the others polite status messages. It
/// leaves after 2.2 s (successes) or 5.2 s with the exit its stylesheet
/// gives it ([`crate::motion::leave`]) and is then removed. Replacing a
/// toast still up swaps it in place (`.swap`: no second entrance), so a
/// notice updated in quick succession reads as one toast changing its text.
/// A host raises it over chrome at the window's bottom by setting
/// `--toast-bottom` on it; a sheet placing toasts at the top ignores that.
/// While a modal sheet (`[aria-modal=true]`, a kit dialog) covers where it
/// would land, it rises to sit 12px above the topmost one, never over its
/// action row (a sheet too tall for that holds it until the sheet leaves,
/// then it shows for its full time), and goes back down once the sheet leaves
/// ([`clear_sheet`], checked again while the toast is up, so a sheet opening
/// over a toast already shown lifts it too).
pub fn toast_level<A: HasUi>(ui: &mut Ui<A>, level: ToastLevel, text: &str, sub: &str) {
	show(ui, level, text, sub, None);
}

/// Shows a toast with one action button (e.g. **Undo ⌘Z**) that stays 6 s.
///
/// It is [`toast_level`]'s toast plus `<button class="toast-act">label<kbd>keys
/// </kbd></button>` (no `kbd` when `keys` is empty). Clicking the button
/// removes the toast and runs `on_click`.
pub fn toast_action<A: HasUi>(
	ui: &mut Ui<A>,
	level: ToastLevel,
	text: &str,
	sub: &str,
	label: &str,
	keys: &str,
	on_click: impl Fn(&mut A) + 'static,
) {
	let root = show(ui, level, text, sub, Some(level.stay(true)));
	let btn = ui.create(Tag::Button);
	ui.add_class(btn, "toast-act");
	ui.set_attr(btn, "type", "button");
	ui.append_text(btn, label);
	if !keys.is_empty() {
		let kbd = ui.create(Tag::Kbd);
		ui.append_text(kbd, keys);
		ui.append(btn, kbd);
	}
	ui.append(root, btn);
	ui.on(btn, EventKind::Click, move |app: &mut A, _| {
		go(app.ui(), root);
		on_click(app);
	});
	clear_sheet(ui, root);
}

/// Takes toast `root` away with its exit ([`crate::motion::leave`]),
/// unless it is gone or going already.
fn go<A: HasUi>(ui: &mut Ui<A>, root: NodeId) {
	if !ui.contains(root) || crate::motion::leaving(ui, root) {
		return;
	}
	crate::motion::leave(ui, root, move |ui| {
		if ui.contains(root) {
			ui.remove(root);
		}
	});
}

/// Places toast `root`: back where its sheet puts it, then raised to sit
/// [`SHEET_GAP`] above the topmost open modal sheet (`[aria-modal=true]`
/// not leaving) when it would land on it: a toast over a sheet's action
/// row hides the buttons it reports on. Only ever raises it from there, so
/// a host's `--toast-bottom` (clearing a status bar) holds; stays at the
/// bottom when the sheet leaves no room above it ([`TOP_EDGE`]). The raise
/// is the toast's own inline `--toast-bottom` (`.raised`), cleared first.
///
/// A sheet too tall to clear (less than [`TOP_EDGE`] above it) holds the
/// toast instead (`.held`: hidden, its time not running, [`expire`]) until
/// the sheet leaves: a toast never covers a sheet's buttons.
fn clear_sheet<A: 'static>(ui: &mut Ui<A>, root: NodeId) {
	if ui.has_class(root, "raised") {
		ui.remove_class(root, "raised");
		ui.style(root).clear_var("--toast-bottom");
	}
	ui.remove_class(root, "held");
	let Ok(modals) = ui.query_all("[aria-modal=\"true\"]") else {
		return;
	};
	ui.flush();
	let Some(sheet) = modals
		.into_iter()
		.rev()
		.filter(|&n| ui.closest(n, ".closing").is_none())
		// A sheet kept in the DOM while closed (hidden, or hidden from
		// assistive tech) covers nothing.
		.filter(|&n| {
			ui.closest(n, "[hidden], [aria-hidden=\"true\"], [inert]")
				.is_none()
		})
		.map(|n| (n, ui.rect_now(n)))
		// Kept laid out but `visibility: hidden`, it covers nothing either.
		.find(|&(n, r)| r.w > 0.0 && r.h > 0.0 && ui.visible(n))
		.map(|(_, r)| r)
	else {
		return;
	};
	let toast = ui.rect_now(root);
	if !toast.intersects(&sheet) {
		return;
	}
	if sheet.y - SHEET_GAP - toast.h < TOP_EDGE {
		ui.add_class(root, "held");
		return;
	}
	let vh = ui.viewport.h;
	let bottom = vh - (sheet.y - SHEET_GAP);
	let zoom = ui.current_zoom(root);
	let css = format!("{:.2}px", bottom / zoom);
	ui.style(root).var("--toast-bottom", css.as_str());
	ui.add_class(root, "raised");
}

/// Takes toast `root` away `stay` ms from now; held then ([`clear_sheet`]),
/// it waits for its sheet to leave and then stays its full `stay` shown.
fn expire<A: HasUi>(ui: &mut Ui<A>, root: NodeId, stay: f64) {
	ui.after(stay, move |app: &mut A| {
		let ui = app.ui();
		if ui.contains(root) && ui.has_class(root, "held") {
			wait_shown(ui, root, stay);
		} else {
			go(ui, root);
		}
	});
}

/// Checks every [`SHEET_CHECK_MS`] whether held toast `root` shows again,
/// then gives it its `stay` ([`expire`]).
fn wait_shown<A: HasUi>(ui: &mut Ui<A>, root: NodeId, stay: f64) {
	ui.after(SHEET_CHECK_MS, move |app: &mut A| {
		let ui = app.ui();
		if !ui.contains(root) || crate::motion::leaving(ui, root) {
			return;
		}
		if ui.has_class(root, "held") {
			wait_shown(ui, root, stay);
		} else {
			expire(ui, root, stay);
		}
	});
}

/// While toast `root` is up, places it again every [`SHEET_CHECK_MS`]
/// ([`clear_sheet`]): it follows a sheet opening over it or leaving.
fn watch_sheets<A: HasUi>(ui: &mut Ui<A>, root: NodeId) {
	ui.after(SHEET_CHECK_MS, move |app: &mut A| {
		let ui = app.ui();
		if !ui.contains(root) || crate::motion::leaving(ui, root) {
			return;
		}
		clear_sheet(ui, root);
		watch_sheets(ui, root);
	});
}

/// Shows a clickable toast (e.g. "the command finished" leading to its
/// pane): [`toast_level`]'s toast plus `.click`; clicking anywhere on it
/// removes it and runs `on_click`.
pub fn toast_click<A: HasUi>(
	ui: &mut Ui<A>,
	level: ToastLevel,
	text: &str,
	sub: &str,
	on_click: impl Fn(&mut A) + 'static,
) {
	let root = show(ui, level, text, sub, None);
	ui.add_class(root, "click");
	ui.on(root, EventKind::Click, move |app: &mut A, _| {
		go(app.ui(), root);
		on_click(app);
	});
}

/// Builds and shows a toast (see [`toast_level`]), staying `stay` ms when
/// given; returns its root.
fn show<A: HasUi>(
	ui: &mut Ui<A>,
	level: ToastLevel,
	text: &str,
	sub: &str,
	stay: Option<f64>,
) -> NodeId {
	let body = ui.body();
	let old: Vec<NodeId> = ui
		.children(body)
		.iter()
		.copied()
		.filter(|&n| ui.has_class(n, "toast"))
		.collect();
	let swap = old.iter().any(|&n| !crate::motion::leaving(ui, n));
	for n in old {
		ui.remove(n);
	}
	let glyphs = crate::Glyphs::of(ui);
	let (icon, class) = match level {
		ToastLevel::Success => (glyphs.check, None),
		ToastLevel::Info => (glyphs.info, Some("info")),
		ToastLevel::Error => (glyphs.warn, Some("err")),
	};
	let (role, live) = match level {
		ToastLevel::Success | ToastLevel::Info => ("status", "polite"),
		ToastLevel::Error => ("alert", "assertive"),
	};
	let stay = stay.unwrap_or_else(|| level.stay(false));
	let root = ui.create(Tag::Div);
	ui.add_class(root, "toast");
	ui.toggle_class(root, "swap", swap);
	if let Some(class) = class {
		ui.add_class(root, class);
	}
	ui.set_attr(root, "role", role);
	ui.set_attr(root, "aria-live", live);
	super::decorative_icon(ui, icon, root);
	let main = ui.create(Tag::Span);
	ui.append_text(main, text);
	ui.append(root, main);
	let detail = ui.create(Tag::Span);
	ui.add_class(detail, "toast-sub");
	let line = sub.lines().next().unwrap_or_default();
	let sub = match line.char_indices().nth(SUB_MAX) {
		Some((cut, _)) => format!("{}…", line[..cut].trim_end()),
		None => line.to_owned(),
	};
	ui.append_text(detail, &sub);
	ui.append(root, detail);
	ui.append(body, root);
	clear_sheet(ui, root);
	watch_sheets(ui, root);
	expire(ui, root, stay);
	root
}
