//! Settings on the phone shell ([`crate::view::phone`]): what the kit's
//! stacked sheet ([`stencil_kit::prefs::set_stacked`]) leaves to Tern.
//!
//! - **The root list** ([`groups`]): Connections first — Computers and hosts
//!   (who is connected, a warn chip counting hosts that need you: a key to
//!   verify, a failed connection; [`nav_row`]) and Pair a computer, which opens
//!   the scanner ([`nav_group`]) — then the app's pages. Keyboard holds only
//!   the key row and the input method there: a phone has no keys to bind.
//! - **Feel** ([`feel`]): a switch flipped, a choice or a step taken tick
//!   (selection); a stepper stopping at its bound is a rigid impact.
//! - **Suggestions** for the text editors ([`suggest`]): the login shells the
//!   machine lists in `/etc/shells` for Shell, the folders in the one typed so
//!   far for Start folder.
//! - **The edge pull**, Back's twin ([`mount`]): on a pushed page a finger from
//!   the left edge drags the page off to the right 1:1; past halfway (a light
//!   impact) or flung it goes back, short of it it springs home.

use stencil_kit::prefs::{self as kit, Feel};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, EventKind, NodeId,
	css::{Property as P, TransformFn},
	ui,
};

use super::{Page, Tern};
use crate::{
	session::hosts::HostState,
	view::{
		edge_panel::Drag,
		touch::{self, Haptic},
	},
};

/// How far from the left edge a press pulls the page (px).
const EDGE: f32 = 20.0;
/// How fast a released pull must move to go back however far it went, or
/// to spring home however far (px/ms).
const FLING: f32 = 0.35;

/// The edge pull under way (a field of [`super::Prefs`]).
#[derive(Default)]
pub(super) struct Edge {
	/// The drag, while a finger pulls.
	drag: Option<Drag>,
	/// Whether it is past halfway (the impact plays once on the way).
	past: bool,
}

/// Listens on the sheet's root `root` for the edge pull.
pub(super) fn mount(app: &mut Tern, root: NodeId) {
	app.ui.on_capture(root, EventKind::PointerDown, edge_down);
	app.ui.on(root, EventKind::PointerMove, edge_move);
	app.ui.on(root, EventKind::PointerUp, edge_up);
	app.ui
		.on(root, EventKind::PointerCancel, |app: &mut Tern, _| {
			if app.prefs.edge.drag.take().is_some() {
				home(app);
			}
		});
}

/// A press near the left edge of a pushed page starts the pull.
fn edge_down(app: &mut Tern, ev: &mut Event) {
	let k = &app.prefs.kit;
	if !crate::view::phone::on(app) || ev.x > EDGE || k.listing() || !k.query().is_empty() {
		return;
	}
	let Some(scroll) = super::scroller(app) else {
		return;
	};
	ev.prevent();
	ev.stop();
	app.ui.set_pointer_capture(ev.current);
	let width = app.ui.viewport.w.max(1.0);
	app.prefs.edge = Edge { drag: Some(Drag::new(0.0, ev.x, width, ev.time)), past: false };
	app.ui.remove_class(scroll, "tn-pf-home");
}

/// The finger moving: the page follows it.
fn edge_move(app: &mut Tern, ev: &mut Event) {
	let Some(mut drag) = app.prefs.edge.drag else {
		return;
	};
	drag.follow(ev.x, ev.time);
	app.prefs.edge.drag = Some(drag);
	let past = drag.at >= 0.5;
	let crossed = past && !app.prefs.edge.past;
	app.prefs.edge.past = past;
	if let Some(scroll) = super::scroller(app) {
		app.ui
			.style(scroll)
			.set(P::Transform, TransformFn::translate_x(drag.at * drag.width));
	}
	if crossed {
		touch::haptic(app, Haptic::Light);
	}
}

/// The finger let go: past halfway or flung right, back; else home.
fn edge_up(app: &mut Tern, _: &mut Event) {
	let Some(drag) = app.prefs.edge.drag.take() else {
		return;
	};
	if drag.settles_open(FLING) {
		if let Some(scroll) = super::scroller(app) {
			app.ui.style(scroll).clear(P::Transform);
		}
		kit::back(app);
	} else {
		home(app);
	}
}

/// The page springs back home (`.tn-pf-home` runs the transition).
fn home(app: &mut Tern) {
	if let Some(scroll) = super::scroller(app) {
		app.ui.add_class(scroll, "tn-pf-home");
		app.ui.style(scroll).clear(P::Transform);
	}
}

/// The phone's list: Connections (hosts), then the app's pages; in a
/// phone's browser, which draws no key row and keeps its input method,
/// Keyboard has nothing to set.
pub(super) fn groups() -> Vec<stencil_kit::prefs::Group<Page>> {
	use stencil_kit::prefs::Group;
	let app = Page::ALL
		.into_iter()
		.filter(|&p| p != Page::Hosts && !(cfg!(wasm) && p == Page::Keyboard))
		.collect();
	vec![
		Group::new(stencil_i18n::tr!("prefs.phone.connections"), vec![Page::Hosts]),
		Group::new(stencil_i18n::tr!("prefs.phone.app"), app),
	]
}

/// A list row was built: Hosts reads as Computers and hosts, with who is
/// connected under it and a chip counting the hosts that need you.
pub(super) fn nav_row(app: &mut Tern, page: Page, row: NodeId) {
	if page != Page::Hosts {
		return;
	}
	let hosts = app.session.hosts();
	let connected: Vec<&str> = hosts
		.iter()
		.filter(|h| h.link.state == HostState::Connected && !(h.is_local() && cfg!(not(hosts))))
		.map(|h| h.name.as_str())
		.collect();
	let verify = hosts
		.iter()
		.filter(|h| matches!(h.link.state, HostState::Verify(_)))
		.count();
	let failed = hosts
		.iter()
		.filter(|h| matches!(h.link.state, HostState::Failed(_)))
		.count();
	let sub = match connected.as_slice() {
		[] => stencil_i18n::tr!("prefs.phone.no_computer_connected").into_owned(),
		names => stencil_i18n::tr!("prefs.phone.hosts_connected", names = names.join(", ")),
	};
	let chip = if verify > 0 {
		Some((stencil_i18n::tr!("prefs.phone.verify_to_verify", verify = verify), "warn"))
	} else if failed > 0 {
		Some((stencil_i18n::tr!("prefs.phone.failed_not_connected", failed = failed), "bad"))
	} else {
		None
	};
	let ui = &mut app.ui;
	for n in ui.query_all(".lbl").unwrap_or_default() {
		if ui.ancestors(n).any(|a| a == row) {
			ui.set_text(n, &stencil_i18n::tr!("prefs.phone.computers_and_hosts"));
		}
	}
	for n in ui.query_all(".pf-sub").unwrap_or_default() {
		if ui.ancestors(n).any(|a| a == row) {
			ui.set_text(n, &sub);
		}
	}
	ui.set_attr(row, "aria-label", stencil_i18n::tr!("prefs.phone.computers_and_hosts"));
	ui.set_attr(row, "title", stencil_i18n::tr!("prefs.phone.computers_and_hosts"));
	if let Some((text, tone)) = chip {
		let chev = ui
			.children(row)
			.iter()
			.copied()
			.find(|&n| ui.has_class(n, "pf-chev"));
		let c =
			ui!(ui, row => <span class="tn-pf-chip" data-tone={tone}><span class="d"/>{text}</span>)
				.root;
		ui.insert_before(row, c, chev);
	}
}

/// A list group was built: Connections ends with Pair a computer.
pub(super) fn nav_group(app: &mut Tern, label: &str, items: NodeId) {
	if label != stencil_i18n::tr!("prefs.phone.connections") {
		return;
	}
	let ui = &mut app.ui;
	ui!(ui, items =>
		<button class="nav-row tn-pf-pair" aria-label={stencil_i18n::tr!("prefs.phone.pair_a_computer")}
			on:click={|app: &mut Tern, _| pair(app)}>
			{Icon::ScanQr.any()}
			<span class="pf-txt"><span class="lbl">{stencil_i18n::tr!("prefs.phone.pair_a_computer")}</span><span class="pf-sub">{stencil_i18n::tr!("prefs.phone.scan_the_code_tern_shows_on_your")}</span></span>
			<span class="pf-chev" aria-hidden="true"><i:chev-r/></span>
		</button>
	);
}

/// Pair a computer: the scanner, which reads the code Connect from mobile
/// shows on the computer.
#[cfg_attr(
	wasm,
	expect(
		clippy::needless_pass_by_ref_mut,
		clippy::missing_const_for_fn,
		reason = "an action's signature; native opens the scanner"
	)
)]
fn pair(app: &mut Tern) {
	#[cfg(native)]
	crate::view::scan::open(app);
	#[cfg(wasm)]
	let _ = app;
}

/// Plays what a control's change feels like (the phone only).
pub(super) fn feel(app: &mut Tern, feel: Feel) {
	touch::haptic(app, match feel {
		Feel::Tick => Haptic::Selection,
		Feel::Bound => Haptic::Rigid,
	});
}

/// What the text setting labeled `label` might hold, given `value`: Shell
/// offers the machine's login shells, Start folder the folders in the one
/// typed so far.
pub(super) fn suggest(label: &str, value: &str) -> Vec<String> {
	match label {
		label if label == stencil_i18n::tr!("prefs.pages.shell") => {
			#[cfg(native)]
			let listed = std::fs::read_to_string("/etc/shells").unwrap_or_default();
			#[cfg(wasm)]
			let listed = String::new();
			shells(&listed, value)
		},
		label if label == stencil_i18n::tr!("prefs.pages.start_folder") => {
			folders(value, &crate::session::home_dir(), subfolders)
		},
		_ => Vec::new(),
	}
}

/// The most folders Start folder suggests.
const FOLDERS: usize = 8;

/// The folders under `dir` by name, sorted (none where it cannot be read).
fn subfolders(dir: &std::path::Path) -> Vec<String> {
	let Ok(entries) = std::fs::read_dir(dir) else {
		return Vec::new();
	};
	let mut names: Vec<String> = entries
		.filter_map(Result::ok)
		.filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
		.filter_map(|e| e.file_name().into_string().ok())
		.collect();
	names.sort_unstable_by_key(|n| n.to_lowercase());
	names
}

/// The folders Start folder (`value`, read as
/// [`crate::settings::start_folder_in`] reads it: `~` and relative paths
/// under `home`) may go on to: those in the folder typed up to its last `/`
/// (home before one) whose names start with the rest, case aside, hidden
/// ones only once a `.` is typed; spelled as typed, `~/` before a bare
/// name. `list` names a folder's folders.
fn folders(
	value: &str,
	home: &std::path::Path,
	list: impl Fn(&std::path::Path) -> Vec<String>,
) -> Vec<String> {
	let value = value.trim();
	let (dir, leaf) = match value.rfind('/') {
		Some(at) => value.split_at(at + 1),
		None if value == "~" => ("~/", ""),
		None => ("~/", value),
	};
	let path = match dir.strip_prefix('~') {
		Some(rest) => home.join(rest.trim_start_matches('/')),
		// An absolute path replaces `home`.
		None => home.join(dir),
	};
	let leaf = leaf.to_lowercase();
	list(&path)
		.into_iter()
		.filter(|name| {
			let lower = name.to_lowercase();
			lower.starts_with(&leaf) && (leaf.starts_with('.') || !name.starts_with('.'))
		})
		.take(FOLDERS)
		.map(|name| format!("{dir}{name}"))
		.collect()
}

/// The shells `/etc/shells` (`listed`) names that contain `value`
/// (all of them for an empty one), in its order, without repeats.
fn shells(listed: &str, value: &str) -> Vec<String> {
	let value = value.trim();
	let mut out: Vec<String> = Vec::new();
	for line in listed.lines().map(str::trim) {
		if line.is_empty() || line.starts_with('#') || out.iter().any(|s| s == line) {
			continue;
		}
		if value.is_empty() || line.contains(value) || value.contains(line) {
			out.push(line.to_owned());
		}
	}
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn shell_suggestions_narrow_as_you_type_and_skip_comments() {
		let listed =
			"# List of acceptable shells\n/bin/bash\n/bin/zsh\n\n/usr/local/bin/fish\n/bin/zsh\n";
		assert_eq!(shells(listed, ""), ["/bin/bash", "/bin/zsh", "/usr/local/bin/fish"]);
		assert_eq!(shells(listed, "zs"), ["/bin/zsh"]);
		assert_eq!(shells(listed, "/bin/zsh"), ["/bin/zsh"]);
		assert!(shells(listed, "nu").is_empty());
	}

	#[test]
	fn folder_suggestions_list_the_typed_folder_narrowed_by_its_rest() {
		let home = std::path::Path::new("/home/can");
		let list = |dir: &std::path::Path| match dir.to_str() {
			Some("/home/can/") => {
				vec![String::from(".config"), String::from("code"), String::from("Downloads")]
			},
			Some("/home/can/code/") => vec![String::from("stencil"), String::from("site")],
			Some("/usr/") => vec![String::from("bin"), String::from("lib")],
			_ => Vec::new(),
		};
		assert_eq!(folders("", home, list), ["~/code", "~/Downloads"]);
		assert_eq!(folders("~", home, list), ["~/code", "~/Downloads"]);
		assert_eq!(folders("d", home, list), ["~/Downloads"]);
		assert_eq!(folders("~/.c", home, list), ["~/.config"]);
		assert_eq!(folders("~/code/st", home, list), ["~/code/stencil"]);
		assert_eq!(folders("code/", home, list), ["code/stencil", "code/site"]);
		assert_eq!(folders("/usr/", home, list), ["/usr/bin", "/usr/lib"]);
		assert!(folders("/nowhere/x", home, list).is_empty());
	}
}
