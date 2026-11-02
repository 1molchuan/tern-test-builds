//! Transient toasts (`.toast`): a check for successes, and info and error
//! toasts that stay longer with their own icon and tint.

use stencil_ui::{
	EventKind, HasUi, NodeId, Tag, Ui,
	anim::{Fill, KeyframeSpec, Timing},
	css::Property,
};

/// How long a success toast stays before fading, in ms (the page's
/// `setTimeout`).
const TOAST_MS: f64 = 2200.0;
/// How long an info or error toast stays, in ms.
const LONG_TOAST_MS: f64 = 5200.0;
/// How long a toast with an action button stays, in ms.
const ACTION_TOAST_MS: f64 = 6000.0;
/// Fade-out duration in ms.
const FADE_MS: f64 = 260.0;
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

/// Shows a success toast: [`toast_level`] with [`ToastLevel::Success`].
pub fn toast<A: HasUi>(ui: &mut Ui<A>, text: &str, sub: &str) {
	toast_level(ui, ToastLevel::Success, text, sub);
}

/// Shows a toast under `<body>`, replacing any previous one.
///
/// DOM: `<div class="toast [info|err] [swap]" role="status|alert" aria-live=
/// "polite|assertive"><svg class="ico" aria-hidden="true"/><span>text</span>
/// <span class="mono">sub</span></div>`; `sub` keeps its first line (at most
/// 120 characters, an ellipsis where it is cut). In a window at most 600px
/// wide the text stands over `sub`, both wrapping, `sub` in the body face.
/// Errors are alerts, the others polite status messages. It
/// fades after 2.2 s (successes) or 5.2 s and is then removed. Replacing a
/// toast still up swaps it in place (`.swap`: no second entrance), so a
/// notice updated in quick succession reads as one toast changing its text.
/// A host raises it over chrome at the window's bottom by setting
/// `--toast-bottom` on it; a sheet placing toasts at the top ignores that.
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
	let root = show(ui, level, text, sub, Some(ACTION_TOAST_MS));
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
		let ui = app.ui();
		if ui.contains(root) {
			ui.remove(root);
		}
		on_click(app);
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
		let ui = app.ui();
		if ui.contains(root) {
			ui.remove(root);
		}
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
	let swap = !old.is_empty();
	for n in old {
		ui.remove(n);
	}
	let glyphs = crate::Glyphs::of(ui);
	let (icon, class, stay_default) = match level {
		ToastLevel::Success => (glyphs.check, None, TOAST_MS),
		ToastLevel::Info => (glyphs.info, Some("info"), LONG_TOAST_MS),
		ToastLevel::Error => (glyphs.warn, Some("err"), LONG_TOAST_MS),
	};
	let (role, live) = match level {
		ToastLevel::Success | ToastLevel::Info => ("status", "polite"),
		ToastLevel::Error => ("alert", "assertive"),
	};
	let stay = stay.unwrap_or(stay_default);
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
	let mono = ui.create(Tag::Span);
	ui.add_class(mono, "mono");
	let line = sub.lines().next().unwrap_or_default();
	let sub = match line.char_indices().nth(SUB_MAX) {
		Some((cut, _)) => format!("{}…", line[..cut].trim_end()),
		None => line.to_owned(),
	};
	ui.append_text(mono, &sub);
	ui.append(root, mono);
	ui.append(body, root);
	ui.after(stay, move |app: &mut A| {
		let ui = app.ui();
		if !ui.contains(root) {
			return;
		}
		let frames = vec![
			KeyframeSpec {
				offset: None,
				easing: None,
				props:  vec![(Property::Opacity, "1".to_owned())],
			},
			KeyframeSpec {
				offset: None,
				easing: None,
				props:  vec![
					(Property::Opacity, "0".to_owned()),
					(Property::Transform, "translate(-50%,6px)".to_owned()),
				],
			},
		];
		let anim = ui.animate(root, frames, Timing {
			duration: FADE_MS,
			fill: Fill::Forwards,
			..Timing::default()
		});
		ui.on_finish(anim, move |app: &mut A| {
			let ui = app.ui();
			if ui.contains(root) {
				ui.remove(root);
			}
		});
	});
	root
}
