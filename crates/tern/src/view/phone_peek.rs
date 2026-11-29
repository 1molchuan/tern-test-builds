//! Peeking at a split tab's other panes on the phone, and the toast a code
//! block's run ends with there (`styles/phone-peek.css`).
//!
//! The phone shows a split tab a pane at a time ([`super::phone`]), its title
//! counting them (`2/2`). A long press on that title ([`title_hold`]; a tap
//! stays the switcher), or the switcher's Peek at other panes row
//! ([`switch_row`]), raises the peek ([`open`]): a [`phone_sheet`] at its
//! Large detent over the chat, its header the peeked pane's icon and name,
//! Switch ↗ (that pane becomes the shown one) and Done, which closes it back
//! to the chat as it was, scroll and draft untouched, as does a drag down.
//! With more than one other pane, a row of their pills (icon and name; a tap
//! shows that pane, with a selection tick) heads the sheet's body.
//!
//! **Live, no remount.** The sheet's frame (`.pe-frame`) holds the peeked
//! pane's own `.tn-pane`, moved out of `.tn-stage` while it shows and back
//! to its place when it goes, as a picture in picture keeps its block's
//! element ([`super::pip`]): the stage keeps laying it out and drawing it
//! ([`peeked`]), so its grid scrolls, selects and follows its program, and
//! a press in it leaves the keyboard with the chat. The foot copies the
//! pane's last command output, or quotes it into the chat's composer as a
//! fenced block when the chat is an agent's (omp).
//!
//! **Runs.** A shell code block's Run ([`super::runs`]) taps a medium impact
//! as it starts; when it ends, a toast under the top bar says how (`Ran
//! snippet in stencil · zsh`, `Snippet failed · exit 1`) with a success or
//! error haptic, and its Peek scrolls the chat to the block's output.

use stencil_i18n::tr;
use stencil_kit::{
	ToastLevel,
	motion::{Frame, OUT, frames, timing},
};
use stencil_surface::{RunId, Shell};
use stencil_term::{CommandOutput, SurfaceId};
use stencil_termview::{Align, Target};
use stencil_tern_icons::Icon;
use stencil_ui::{NodeId, Ui, anim::Fill, css::Property as P, ui};

use super::{
	Tern,
	deck::{self, Card},
	phone,
	phone_sheet::{self, Parts, Spec},
	touch::{self, Haptic},
};
use crate::{
	program::Program,
	session::{Pane, Session},
};

/// How long a peeked pane cross-fades in when another is chosen (ms).
const SWAP_MS: f64 = 140.0;
/// How long Copy last output says it copied (ms).
const COPIED_MS: f64 = 1400.0;

/// The peek's state (a field of the app).
#[derive(Default)]
pub struct PhonePeek {
	/// The open peek.
	open: Option<Open>,
}

/// An open peek.
struct Open {
	/// Its tab.
	tab:    u64,
	/// The pane it peeks from (the chat), which keeps the focus.
	chat:   u64,
	/// The pane shown in the frame.
	pane:   Option<u64>,
	/// Where that pane's element came from: its parent and the sibling it
	/// went before.
	home:   Option<(NodeId, Option<NodeId>)>,
	/// `.pe-frame`.
	frame:  NodeId,
	/// The header's lead: the peeked pane's icon.
	lead:   NodeId,
	/// `.pe-tabs`, the panes' pills (hidden for one pane).
	tabs:   NodeId,
	/// The panes listed, with their pills.
	listed: Vec<(u64, NodeId)>,
	/// Copy last output's label.
	copied: NodeId,
}

/// The pane whose element the open peek shows, which the stage lays out
/// over its frame and whose presses leave the focus where it is; `None`
/// while no peek is open (always off the phone).
pub fn peeked(app: &Tern) -> Option<u64> {
	app.phone_ui.peek.open.as_ref().and_then(|o| o.pane)
}

/// Follows the session each render: an open peek follows its tab's panes
/// (one closed shows the next, none left or another tab shown closes it).
pub fn sync(app: &mut Tern) {
	follow(app);
}

/// A long press on the top bar's title (a secondary press, as a touch's
/// long press is) in a split tab raises the peek, with a medium impact; a
/// tab of one pane leaves the press alone.
pub fn title_hold(app: &mut Tern, ev: &mut stencil_ui::Event) {
	if ev.button != stencil_ui::PointerButton::Secondary || !phone::on(app) || others(app).is_none()
	{
		return;
	}
	ev.prevent();
	ev.stop();
	touch::haptic(app, Haptic::Medium);
	open(app);
}

/// The switcher's first row in a split tab: Peek at other panes, which
/// closes the switcher and raises the peek.
pub fn switch_row(app: &mut Tern, page: NodeId) {
	if others(app).is_none() {
		return;
	}
	let group = phone_sheet::group(&mut app.ui, page, &tr!("phone.peek.peek"));
	phone_sheet::Row::new(tr!("phone.peek.peek_at_other_panes"))
		.icon(Icon::Eye)
		.on_click(|app| {
			phone_sheet::close(app);
			open(app);
		})
		.mount(&mut app.ui, group);
}

/// The other panes of the focused tab, in reading order, and its shown pane.
fn others(app: &Tern) -> Option<(u64, u64, Vec<u64>)> {
	let tab = app.session.tab()?;
	let chat = tab.focused_leaf();
	let rest: Vec<u64> = tab
		.root
		.leaves()
		.into_iter()
		.filter(|&id| id != chat)
		.collect();
	(!rest.is_empty()).then_some((tab.id, chat, rest))
}

/// Raises the peek over the chat, showing the first other pane that runs a
/// command, else the first.
pub fn open(app: &mut Tern) {
	let Some((tab, chat, rest)) = others(app) else {
		return;
	};
	let first = rest
		.iter()
		.copied()
		.find(|&id| app.session.pane(id).is_some_and(Pane::busy))
		.or_else(|| rest.first().copied());
	let Some(first) = first else {
		return;
	};
	let quote = app
		.session
		.pane(chat)
		.map(Program::of)
		.filter(|p| p.is_chat_agent())
		.map(|p| tr!("phone.peek.quote_in", pane = p.label()));
	let spec = Spec::new(tr!("phone.peek.panes"))
		.class("pe-sheet")
		.on_close(unpeek);
	phone_sheet::open(app, spec, move |app, parts| {
		build(app, parts, tab, chat, &rest, quote);
	});
	if phone_sheet::is_open(app) && app.phone_ui.peek.open.is_some() {
		show(app, first);
		touch::haptic(app, Haptic::Light);
	}
}

/// Fills the sheet: Switch before Done, the panes' pills over the frame,
/// and the foot's actions.
fn build(app: &mut Tern, parts: Parts, tab: u64, chat: u64, rest: &[u64], quote: Option<String>) {
	let ui = &mut app.ui;
	let switch = ui!(ui, parts.root =>
		<button class="pe-switch tp-press tp-btn" type="button"
			title={tr!("phone.peek.show_this_pane_instead_of_the_chat")}
			on:click={|app: &mut Tern, _| switch(app)}>{tr!("phone.peek.switch")}<i:arrow-diag/></button>
	)
	.root;
	ui.insert_before(parts.end, switch, Some(parts.done));
	let tabs = ui!(ui, parts.page =>
		<div class="pe-tabs" role="tablist" aria-label={tr!("phone.peek.panes")}/>
	)
	.root;
	let frame = ui!(ui, parts.page =>
		<div class="pe-frame" role="tabpanel" aria-label={tr!("phone.peek.pane")}
			on:pointerdown={|_: &mut Tern, ev| ev.stop()}/>
	)
	.root;
	let r = ui!(ui, parts.foot =>
		<button class="pe-act tp-press tp-btn" type="button"
			on:click={|app: &mut Tern, _| copy(app)}>
			<i:copy/><span ref=copied>{tr!("phone.peek.copy_last_output")}</span>
		</button>
	);
	if let Some(label) = quote {
		ui!(ui, parts.foot =>
			<button class="pe-act pe-quote tp-press tp-btn" type="button"
				on:click={|app: &mut Tern, _| quote_in(app)}>
				<i:text-quote/><span>{label}</span>
			</button>
		);
	}
	app.phone_ui.peek.open = Some(Open {
		tab,
		chat,
		pane: None,
		home: None,
		frame,
		lead: parts.lead,
		tabs,
		listed: Vec::new(),
		copied: r.copied,
	});
	list(app, rest);
}

/// Lists panes `rest` as the pills over the frame, which show for two or
/// more.
fn list(app: &mut Tern, rest: &[u64]) {
	let Tern { ui, session, phone_ui: super::PhoneUi { peek: phone_peek, .. }, .. } = app;
	let Some(o) = phone_peek.open.as_mut() else {
		return;
	};
	ui.clear_children(o.tabs);
	o.listed.clear();
	for &id in rest {
		let Some(p) = session.pane(id) else {
			continue;
		};
		let (card, name) = named(session, p);
		let r = ui!(ui, o.tabs =>
			<button class="pe-tab tp-press tp-btn" type="button" role="tab"
				aria-selected={(o.pane == Some(id)).to_string()}
				on:click={move |app: &mut Tern, _| pick(app, id)}>
				<span ref=dot class="pe-dot" aria-hidden="true"/>
				<span ref=icon class="pe-ic"/>
				<span class="pe-tn">{name.clone()}</span>
			</button>
		);
		ui.toggle_class(r.dot, "live", p.busy());
		deck::face(ui, r.icon, &card);
		ui.set_attr(r.root, "title", name);
		ui.toggle_class(r.root, "on", o.pane == Some(id));
		o.listed.push((id, r.root));
	}
	ui.set_attr(o.tabs, "hidden", o.listed.len() < 2);
}

/// Pane `p`'s card and the name its pill and the header show.
fn named(session: &Session, p: &Pane) -> (Card, String) {
	let card = Card::of(session, p);
	let name = card.beside(p.label());
	(card, name)
}

/// A pane's pill: shows it with a selection tick.
fn pick(app: &mut Tern, pane: u64) {
	if peeked(app) == Some(pane) {
		return;
	}
	touch::haptic(app, Haptic::Selection);
	show(app, pane);
	let Some(o) = app.phone_ui.peek.open.as_ref() else {
		return;
	};
	// The pane cross-fades in.
	let keys = frames([Frame::new().set(P::Opacity, "0"), Frame::new().set(P::Opacity, "1")]);
	app.ui
		.animate(o.frame, keys, timing(SWAP_MS, OUT, Fill::None));
}

/// Shows pane `pane`'s own element in the frame, the one shown before going
/// back to its place in the stage, and its icon and name in the header.
fn show(app: &mut Tern, pane: u64) {
	let Some(root) = app.stage.pane_root(pane) else {
		return;
	};
	let Some(o) = app.phone_ui.peek.open.as_mut() else {
		return;
	};
	let ui = &mut app.ui;
	ui.clear_children(o.lead);
	let name = app.session.pane(pane).map(|p| {
		let (card, name) = named(&app.session, p);
		deck::face(ui, o.lead, &card);
		name
	});
	put_back(ui, o, &app.stage);
	let home = ui.parent(root).map(|parent| {
		let kids = ui.children(parent);
		let next = kids
			.iter()
			.position(|&k| k == root)
			.and_then(|i| kids.get(i + 1).copied());
		(parent, next)
	});
	ui.append(o.frame, root);
	ui.add_class(root, "pe-peeked");
	o.pane = Some(pane);
	o.home = home;
	for &(id, el) in &o.listed {
		ui.toggle_class(el, "on", id == pane);
		ui.set_attr(el, "aria-selected", (id == pane).to_string());
	}
	if let Some(name) = name {
		phone_sheet::retitle(app, name, None);
	}
	app.render();
}

/// Puts the peeked pane's element back where it came from in the stage.
fn put_back(ui: &mut Ui<Tern>, o: &mut Open, stage: &super::stage::Stage) {
	let Some(pane) = o.pane.take() else {
		return;
	};
	let Some(root) = stage.pane_root(pane) else {
		return;
	};
	ui.remove_class(root, "pe-peeked");
	// The stage, its home, outlives every pane.
	let home = o
		.home
		.take()
		.filter(|(parent, _)| ui.contains(*parent))
		.or_else(|| {
			let stage = *ui.query_all(".tn-stage").ok()?.first()?;
			Some((stage, None))
		});
	let Some((parent, next)) = home else {
		return;
	};
	let next = next.filter(|&n| ui.parent(n) == Some(parent));
	ui.insert_before(parent, root, next);
}

/// The sheet closed (Done, a drag down, the scrim, Esc, Switch, Quote):
/// the peeked pane goes back to the stage, which hides it again.
fn unpeek(app: &mut Tern) {
	let Some(mut o) = app.phone_ui.peek.open.take() else {
		return;
	};
	put_back(&mut app.ui, &mut o, &app.stage);
	app.render();
}

/// Follows an open peek's tab: a peeked pane that closed gives way to the
/// next, and the peek closes once its tab has no other pane, another tab
/// shows or another pane took the focus.
fn follow(app: &mut Tern) {
	let Some(o) = app.phone_ui.peek.open.as_ref() else {
		return;
	};
	let here = others(app).filter(|(tab, chat, _)| *tab == o.tab && *chat == o.chat);
	let Some((_, _, rest)) = here.filter(|_| phone_sheet::is_open(app)) else {
		phone_sheet::close(app);
		unpeek(app);
		return;
	};
	let listed: Vec<u64> = o.listed.iter().map(|&(id, _)| id).collect();
	let peeked = o.pane;
	if listed != rest {
		list(app, &rest);
	}
	if let Some(pane) = peeked
		.filter(|p| !rest.contains(p))
		.and_then(|_| rest.first().copied())
	{
		if let Some(o) = app.phone_ui.peek.open.as_mut() {
			// Its element went with the pane.
			o.pane = None;
			o.home = None;
		}
		show(app, pane);
	}
	sync_dots(app);
}

/// The panes' pills' dots follow what their panes run.
fn sync_dots(app: &mut Tern) {
	let Some(o) = app.phone_ui.peek.open.as_ref() else {
		return;
	};
	for &(id, el) in &o.listed {
		let busy = app.session.pane(id).is_some_and(Pane::busy);
		if let Some(&dot) = app.ui.children(el).first() {
			app.ui.toggle_class(dot, "live", busy);
		}
	}
}

/// Switch: the peeked pane becomes the tab's shown pane.
fn switch(app: &mut Tern) {
	let Some(pane) = peeked(app) else {
		return;
	};
	phone_sheet::close(app);
	app.session.focus(pane);
	app.render();
}

/// The peeked pane's last command output (a terminal's, by its shell's
/// prompt marks), trailing blank lines dropped.
fn last_output(app: &Tern) -> Option<String> {
	let term = app.session.pane(peeked(app)?)?.term.as_ref()?;
	let out = term.screen().command_output(CommandOutput::LastNonEmpty)?;
	let out = out.trim_end();
	(!out.trim().is_empty()).then(|| out.to_owned())
}

/// Copy last output: to the clipboard, the label saying so for a moment; a
/// warning tick when there is none.
fn copy(app: &mut Tern) {
	let Some(out) = last_output(app) else {
		touch::haptic(app, Haptic::Warning);
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Info,
			&tr!("phone.peek.no_command_output_yet"),
			"",
		);
		return;
	};
	app.ui.copy(out);
	touch::haptic(app, Haptic::Light);
	let Some(label) = app.phone_ui.peek.open.as_ref().map(|o| o.copied) else {
		return;
	};
	app.ui.set_text(label, &tr!("phone.peek.copied"));
	app.ui.after(COPIED_MS, move |app: &mut Tern| {
		if app.ui.contains(label) {
			app.ui.set_text(label, &tr!("phone.peek.copy_last_output"));
		}
	});
}

/// Quote in omp: the peeked pane's last output into the chat's composer as
/// a fenced block (its draft, not sent), the peek closing onto it.
fn quote_in(app: &mut Tern) {
	let Some(chat) = app.phone_ui.peek.open.as_ref().map(|o| o.chat) else {
		return;
	};
	let Some(out) = last_output(app) else {
		touch::haptic(app, Haptic::Warning);
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Info,
			&tr!("phone.peek.no_command_output_yet"),
			"",
		);
		return;
	};
	touch::haptic(app, Haptic::Light);
	phone_sheet::close(app);
	super::composer::reply(app, chat, &fenced(&out));
}

/// `text` as a fenced code block to paste into a composer, with a fence
/// longer than any backtick run inside it.
fn fenced(text: &str) -> String {
	let mut run = 0;
	let mut longest = 0;
	for c in text.chars() {
		run = if c == '`' { run + 1 } else { 0 };
		longest = longest.max(run);
	}
	let fence = "`".repeat((longest + 1).max(3));
	format!("{fence}\n{text}\n{fence}\n")
}

// ------------------------------------------------------------------ runs

/// How a code block's run ended ([`RunEnd`]).
pub enum RunHow {
	/// It exited with this code (`None`: a signal ended it, Stop).
	Exited(Option<i32>),
	/// It could not start: why.
	Failed(String),
}

/// A code block's run that ended ([`super::runs::poll`]).
pub struct RunEnd {
	/// Its pane.
	pub pane:    u64,
	/// The surface whose code block ran.
	pub surface: SurfaceId,
	/// What its view knows it as.
	pub id:      RunId,
	/// What ran it.
	pub shell:   Shell,
	/// Its folder's name.
	pub dir:     String,
	/// How it ended.
	pub how:     RunHow,
}

/// A code block's Run started: a medium impact on the phone.
pub fn run_started(app: &mut Tern) {
	touch::haptic(app, Haptic::Medium);
}

/// A code block's run ended: on the phone, a toast says how, with Peek, and
/// a success, warning (stopped) or error haptic.
pub fn run_ended(app: &mut Tern, end: RunEnd) {
	if !phone::on(app) {
		return;
	}
	let RunEnd { pane, surface, id, shell, dir, how } = end;
	let place = format!("{dir} · {}", shell.program());
	let (level, text, sub, feel) = match how {
		RunHow::Exited(Some(0)) => (
			ToastLevel::Success,
			tr!("phone.peek.ran_snippet", place = &place),
			String::new(),
			Haptic::Success,
		),
		RunHow::Exited(Some(code)) => {
			(ToastLevel::Error, tr!("phone.peek.snippet_exit", code = code), place, Haptic::Error)
		},
		RunHow::Exited(None) => {
			(ToastLevel::Info, tr!("phone.peek.snippet_stopped").into_owned(), place, Haptic::Warning)
		},
		RunHow::Failed(why) => {
			(ToastLevel::Error, tr!("phone.peek.snippet_failed").into_owned(), why, Haptic::Error)
		},
	};
	touch::haptic(app, feel);
	stencil_kit::toast_action(
		&mut app.ui,
		level,
		&text,
		&sub,
		&tr!("phone.peek.peek"),
		"",
		move |app: &mut Tern| {
			reveal_run(app, pane, surface, id);
		},
	);
	// One row under the top bar, Peek a thumb's target at its end.
	if let Some(&toast) = app
		.ui
		.query_all("body > .toast")
		.ok()
		.as_deref()
		.and_then(<[NodeId]>::last)
	{
		app.ui.add_class(toast, "pe-ran");
	}
}

/// Peek on a run's toast: the chat scrolls to the code block's output.
fn reveal_run(app: &mut Tern, pane: u64, surface: SurfaceId, id: RunId) {
	if app.session.focus_id() != Some(pane) {
		app.session.focus(pane);
		app.render();
	}
	touch::haptic(app, Haptic::Light);
	let Tern { ui, session, stage, .. } = app;
	let (Some(term), Some((grid, views))) =
		(session.pane_mut(pane).and_then(|p| p.term.as_mut()), stage.surfaces_mut(pane))
	else {
		return;
	};
	if let Some((top, h)) = views.run_offset(ui, term, surface, id) {
		grid.reveal(ui, term, Target::Block { key: surface, top, h }, Align::Third);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn quoted_output_is_fenced_past_its_own_backticks() {
		assert_eq!(fenced("ok"), "```\nok\n```\n");
		assert_eq!(fenced("a ```` b"), "`````\na ```` b\n`````\n");
	}
}
