//! One transient notice per window. App commands and hosted surfaces share
//! the same priority, lifetime, sheet avoidance and dismissal policy.

use stencil_ui::{EventKind, HasUi, NodeId, Tag, Ui, css::Length};

/// How long a success toast stays before fading, in ms.
const TOAST_MS: f64 = 2200.0;
/// How long an informational, warning or error toast stays, in ms.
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
	/// Something needs attention (amber warning icon).
	Warning,
	/// Something failed (red warning icon, assertive announcement).
	Error,
}

impl ToastLevel {
	/// Resolve the tone names used by surface programs and plugins.
	#[must_use]
	pub fn named(name: &str) -> Option<Self> {
		match name {
			"success" => Some(Self::Success),
			"info" | "accent" | "neutral" | "pending" | "muted" => Some(Self::Info),
			"warn" | "warning" => Some(Self::Warning),
			"error" => Some(Self::Error),
			_ => None,
		}
	}

	/// How long a toast of this level stays before fading, in ms: 6 s with
	/// an action button ([`toast_action`]).
	#[must_use]
	pub const fn stay(self, action: bool) -> f64 {
		match (self, action) {
			(_, true) => ACTION_TOAST_MS,
			(Self::Success, false) => TOAST_MS,
			(Self::Info | Self::Warning | Self::Error, false) => LONG_TOAST_MS,
		}
	}
}

/// A toast ready to present. A host replaying a live notice can supply its age,
/// a shorter lifetime, and the previous element of that same notice.
#[derive(Default)]
pub struct ToastSpec<'a> {
	/// The notice's importance and visual treatment.
	pub level:    ToastLevel,
	/// Main message.
	pub text:     &'a str,
	/// Optional detail; only its first line is shown.
	pub sub:      &'a str,
	/// Maximum lifetime from arrival, in milliseconds.
	pub ttl_ms:   Option<f64>,
	/// Milliseconds since the notice arrived in this window.
	pub age_ms:   f64,
	/// An update may replace its own previous action with an ordinary result.
	pub previous: Option<NodeId>,
}

/// Shows a success toast: [`toast_level`] with [`ToastLevel::Success`].
pub fn toast<A: HasUi>(ui: &mut Ui<A>, text: &str, sub: &str) {
	toast_level(ui, ToastLevel::Success, text, sub);
}

/// Shows a toast under `<body>`. Passive updates never displace a live
/// action, warning or error. There is no backlog of stale confirmations.
///
/// DOM: `<div class="toast [info|warn|err] [swap]" role="status|alert"
/// aria-live= "polite|assertive"><svg class="ico"
/// aria-hidden="true"/><span>text</span> <span class="toast-sub">sub</span></
/// div>`; `sub` keeps its first line (at most 120 characters, an ellipsis where
/// it is cut). In a window at most 600px wide the text stands over `sub`, both
/// wrapping, `sub` at body size. Errors are alerts, the others polite status
/// messages. It leaves after 2.2 s (successes) or 5.2 s with the exit its
/// stylesheet gives it ([`crate::motion::leave`]) and is then removed.
/// Replacing a toast still up swaps it in place (`.swap`: no second entrance),
/// so a notice updated in quick succession reads as one toast changing its
/// text. A host raises it over chrome at the window's bottom by setting
/// `--toast-bottom` on it; a sheet placing toasts at the top ignores that.
/// While a modal sheet (`[aria-modal=true]`, a kit dialog) covers where it
/// would land, it rises to sit 12px above the topmost one, never over its
/// action row (a sheet too tall for that holds it until the sheet leaves,
/// then it shows for its full time), and goes back down once the sheet leaves
/// ([`clear_sheet`], checked again while the toast is up, so a sheet opening
/// over a toast already shown lifts it too).
pub fn toast_level<A: HasUi>(ui: &mut Ui<A>, level: ToastLevel, text: &str, sub: &str) {
	let _ = ToastSpec { level, text, sub, ..ToastSpec::default() }.show(ui);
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
	let _ = ToastSpec { level, text, sub, ..ToastSpec::default() }.action(ui, label, keys, on_click);
}

impl ToastSpec<'_> {
	/// Show a passive notice, returning its element unless expired or
	/// superseded.
	pub fn show<A: HasUi>(self, ui: &mut Ui<A>) -> Option<NodeId> {
		self.mount(ui, Interaction::Passive)
	}

	/// Show a notice with a button, returning its element unless already
	/// expired.
	pub fn action<A: HasUi>(
		self,
		ui: &mut Ui<A>,
		label: &str,
		keys: &str,
		on_click: impl Fn(&mut A) + 'static,
	) -> Option<NodeId> {
		let root = self.mount(ui, Interaction::Button)?;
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
		Some(root)
	}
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
/// uses `--toast-raised` so it never overwrites the host's dock offset.
///
/// A sheet too tall to clear (less than [`TOP_EDGE`] above it) holds the
/// toast instead (`.held`: hidden, its time not running, [`expire`]) until
/// the sheet leaves: a toast never covers a sheet's buttons.
fn clear_sheet<A: 'static>(ui: &mut Ui<A>, root: NodeId) {
	if ui.has_class(root, "raised") {
		ui.remove_class(root, "raised");
		ui.style(root).clear_var("--toast-raised");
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
	ui.style(root)
		.var("--toast-raised", Length::Px(bottom / zoom));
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
	let spec = ToastSpec { level, text, sub, ..ToastSpec::default() };
	let Some(root) = spec.mount(ui, Interaction::Click) else {
		return;
	};
	ui.add_class(root, "click");
	ui.on(root, EventKind::Click, move |app: &mut A, _| {
		go(app.ui(), root);
		on_click(app);
	});
}

#[derive(PartialEq, Eq)]
enum Interaction {
	Passive,
	Click,
	Button,
}

impl ToastSpec<'_> {
	fn mount<A: HasUi>(self, ui: &mut Ui<A>, interaction: Interaction) -> Option<NodeId> {
		let Self { level, text, sub, ttl_ms, age_ms, previous } = self;
		let limit = level.stay(interaction == Interaction::Button);
		let stay = ttl_ms.map_or(limit, |ttl| ttl.min(limit)) - age_ms;
		if stay <= 0.0 {
			return None;
		}
		let body = ui.body();
		let old = ui
			.children(body)
			.iter()
			.rev()
			.copied()
			.find(|&n| ui.has_class(n, "toast"));
		let swap = old.is_some_and(|n| !crate::motion::leaving(ui, n));
		let protected = interaction == Interaction::Button
			|| matches!(level, ToastLevel::Warning | ToastLevel::Error);
		if let Some(n) = old {
			if swap && !protected && Some(n) != previous && ui.has_class(n, "protected") {
				return None;
			}
			ui.remove(n);
		}
		let glyphs = crate::Glyphs::of(ui);
		let (icon, class) = match level {
			ToastLevel::Success => (glyphs.check, None),
			ToastLevel::Info => (glyphs.info, Some("info")),
			ToastLevel::Warning => (glyphs.warn, Some("warn")),
			ToastLevel::Error => (glyphs.warn, Some("err")),
		};
		let (role, live) = match level {
			ToastLevel::Success | ToastLevel::Info | ToastLevel::Warning => ("status", "polite"),
			ToastLevel::Error => ("alert", "assertive"),
		};
		let root = ui.create(Tag::Div);
		ui.add_class(root, "toast");
		ui.toggle_class(root, "protected", protected);
		ui.toggle_class(
			root,
			"receipt",
			!protected && interaction == Interaction::Passive && sub.is_empty(),
		);
		ui.toggle_class(root, "swap", swap);
		if let Some(class) = class {
			ui.add_class(root, class);
		}
		ui.set_attr(root, "role", role);
		ui.set_attr(root, "aria-live", live);
		ui.set_attr(root, "aria-atomic", "true");
		super::decorative_icon(ui, icon, root);
		let main = ui.create(Tag::Span);
		ui.append_text(main, text);
		ui.append(root, main);
		if let Some(line) = sub.lines().next().filter(|line| !line.is_empty()) {
			let detail = ui.create(Tag::Span);
			ui.add_class(detail, "toast-sub");
			if let Some((cut, _)) = line.char_indices().nth(SUB_MAX) {
				ui.append_text(detail, line[..cut].trim_end());
				ui.append_text(detail, "…");
			} else {
				ui.append_text(detail, line);
			}
			ui.append(root, detail);
		}
		ui.append(body, root);
		clear_sheet(ui, root);
		watch_sheets(ui, root);
		expire(ui, root, stay);
		Some(root)
	}
}
