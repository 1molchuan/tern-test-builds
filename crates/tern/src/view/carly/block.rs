//! Carly blocks: the conversation with Carly as a chat, in Messages' shape.
//!
//! A Carly block (palette New Carly block) shows the window's whole
//! conversation with Carly ([`super::Carly`]'s turns): what omp kept from
//! before this window, asked for the first time a Carly block shows
//! ([`stencil_carly::Agent::history`]), then every exchange since, asked
//! here or in the pill. Questions are blue bubbles on the right, her answers
//! gray ones on the left; only the last bubble of a run from one side has a
//! tail, a time heads exchanges more than [`GAP`] after the one before, and
//! while she works a typing bubble waits for her answer. What Tern adds
//! around the conversation is folded away: her tool calls under one line
//! above her answer (the pill's steps), what Tern sent with a question
//! behind the ⓘ beside it, background runs that found nothing (heartbeats,
//! memory saves) as one quiet centered line. No directory, model or usage
//! shows anywhere, and the block names no place for the window's chrome.
//!
//! Its field asks her as the pill's does (↵, `/new`, pasted attachments,
//! [`super::attach`], Space held to dictate, [`super::dictate`]), about the
//! window rather than one block. Its button is
//! the waveform while the field is empty and she is idle (her voice, which
//! she answers here too; while it is on, its bars follow the sound), send
//! once it holds text, stop while she works. Her contact card and the field
//! float on glass over the transcript, which scrolls under them.
//!
//! ```text
//! div.tn-cy-block
//!   div.cb-link            why a hosted Carly is out of reach, Use here
//!   div.cb-log[role=log]   scrolls; follows its end while it shows the end
//!     div.cb-past          earlier messages loading, or why they didn't
//!     div.cb-list          one div.cb-turn per turn: time, quiet line,
//!                          question side, answer side (steps, bubble,
//!                          typing, error)
//!     div.cb-notice        a problem (omp missing, the voice failed)
//!   div.cb-who             Carly, as a conversation's contact card
//!   div.cb-bar             the field and its button
//! ```

use jiff::{SignedDuration, Timestamp, Zoned};
use serde_json::{Value, json};
use stencil_carly::prompt::MentionKind;
use stencil_kit::{Chip, Empty};
use stencil_tern_icons::Icon;
use stencil_ui::{Component as _, EventKind, NodeId, Ui, ui};

use super::{Carly, Kind, Past, Turn, TurnContent, attach};
use crate::view::{Tern, read::Caps};

/// The class of a Carly block's field ([`super::attach`] pastes into it).
pub const INPUT: &str = "cb-input";

/// Exchanges further apart than this get a time between them.
const GAP: SignedDuration = SignedDuration::from_mins(15);

/// Messages' tail under a bubble's right corner, in an 18×12 box whose top
/// 6px overlap the bubble ([`mount_tail`]; her side mirrors it).
const TAIL: &str = "M1.5 0H10.2V7.4C10.2 9.2 11 10.4 12.2 11.2 9.2 10.9 5 6.8 1.5 6Z";

/// One Carly block's view (a stage pane body).
pub struct CarlyView {
	/// `.tn-cy-block`.
	root:   NodeId,
	/// The transcript's scroller.
	log:    NodeId,
	/// Earlier messages' state line.
	past:   NodeId,
	/// The hint while there is nothing yet.
	empty:  NodeId,
	/// The turns' parent.
	list:   NodeId,
	/// The notice line.
	notice: NodeId,
	/// Why a hosted Carly is out of reach, its text and **Use here**.
	link:   NodeId,
	link_t: NodeId,
	take:   NodeId,
	/// The field.
	input:  NodeId,
	/// The field's buttons.
	mic:    NodeId,
	send:   NodeId,
	stop:   NodeId,
	/// The turns drawn, in the conversation's order.
	turns:  Vec<TurnView>,
	/// The conversation's [`Carly::epoch`] laid out.
	epoch:  u64,
	/// What the rest last showed.
	chrome: Option<Chrome>,
	/// The transcript follows its end: it shows the end, or the user just
	/// asked.
	follow: bool,
}

/// What a view's chrome shows, to redraw only on change.
#[derive(Clone, Debug, PartialEq)]
struct Chrome {
	past:      Past,
	empty:     bool,
	notice:    Option<String>,
	/// A hosted Carly's link notice, and whether it offers **Use here**.
	link:      Option<(String, bool)>,
	button:    Button,
	voice:     bool,
	/// The microphone is there (an in-process Carly).
	talks:     bool,
	/// omp's phase of the dictation writing into the field.
	dictation: Option<String>,
}

/// What the field's button is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Button {
	/// The microphone (pressed while the voice is on).
	Mic,
	/// Send what the field holds.
	Send,
	/// Stop her.
	Stop,
}

/// One turn's nodes.
struct TurnView {
	/// The turn ([`Turn::id`]).
	id:      u64,
	/// Its [`Turn::rev`] drawn.
	rev:     u64,
	/// `.cb-turn`.
	root:    NodeId,
	/// The time heading it.
	time:    NodeId,
	/// A quiet turn's centered line, and its label.
	quiet:   NodeId,
	label:   NodeId,
	/// The question's side, its bubble, the bubble's text and the ⓘ beside
	/// it.
	out:     NodeId,
	ask:     NodeId,
	text:    NodeId,
	info:    NodeId,
	/// Its attachments.
	chips:   NodeId,
	/// What Tern sent with it.
	context: NodeId,
	/// "Waiting", "Stopped".
	meta:    NodeId,
	/// The answer's side, and a background run's origin over it.
	inc:     NodeId,
	head:    NodeId,
	headtxt: NodeId,
	/// Shared turn content and the answer bubble used for its tail.
	content: TurnContent,
	answer:  NodeId,
	/// The typing bubble.
	typing:  NodeId,
	/// Where the last layout put it.
	laid:    Option<Laid>,
}

/// Where a turn sits among its neighbors ([`lay`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Laid {
	/// The time heading it.
	time:     Option<String>,
	/// It heads a run of this many quiet turns (0: it heads none).
	run:      usize,
	/// It is a quiet turn folded into the run before it.
	folded:   bool,
	/// Its question's bubble ends a run from that side (tailed).
	out_tail: bool,
	/// Its answer's bubble ends a run from that side.
	in_tail:  bool,
}

/// A side of the conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
	/// The user's.
	Out,
	/// Carly's.
	In,
}

impl CarlyView {
	/// Whether keyboard focus is inside the block.
	pub fn holds_focus(&self, ui: &Ui<Tern>) -> bool {
		ui.focused()
			.is_some_and(|f| f == self.root || ui.ancestors(f).any(|a| a == self.root))
	}

	/// Gives the field keyboard focus.
	pub fn focus(&self, ui: &mut Ui<Tern>) {
		ui.focus(self.input);
	}
}

/// Mounts Carly block `id`'s view into its pane `body`; the conversation
/// fills it on the next [`sync`].
pub fn mount(ui: &mut Ui<Tern>, body: NodeId, id: u64) -> CarlyView {
	let r = ui!(ui, body =>
		<div class="tn-cy-block">
			<div ref=link class="cb-link" role="status" hidden>
				<span ref=link_t class="cb-link-t"/>
				<button ref=take class="btn sm cb-take" hidden
					on:click={|app: &mut Tern, _| super::use_here(app)}>{stencil_i18n::tr!("files_carly.carly_block.use_here")}</button>
			</div>
			<div ref=log class="cb-log" role="log" aria-live="polite" aria-label={stencil_i18n::tr!("files_carly.carly_block.conversation_with_carly")}>
				<div ref=past class="cb-past" hidden/>
				<div ref=empty class="cb-empty" hidden/>
				<div ref=list class="cb-list"/>
				<div ref=notice class="cb-notice" hidden/>
			</div>
			<div class="cb-who">
				<span class="cb-avatar" aria-hidden="true">
					<span class="cy-blob a"/><span class="cy-blob b"/><span class="cy-blob c"/>
				</span>
				<div class="cb-tag">
					<div class="cb-name">{stencil_i18n::tr!("files_carly.carly_block.carly")}</div>
					<div class="cb-sub">{stencil_i18n::tr!("files_carly.carly_block.your_assistant_in_tern")}</div>
				</div>
			</div>
			<div class="cb-bar">
				<div class="cb-field">
					<div ref=editor class="cb-editor"/>
					<button ref=mic class="cb-btn cb-mic" title={stencil_i18n::tr!("files_carly.carly_block.talk_to_carly")} aria-label={stencil_i18n::tr!("files_carly.carly_block.talk_to_carly")}
						aria-pressed="false" on:click={|app: &mut Tern, _| super::toggle_voice(app)}>
						<span class="cb-wave" aria-hidden="true"><span/><span/><span/><span/><span/></span>
					</button>
					<button ref=send class="cb-btn cb-send" title={stencil_i18n::tr!("files_carly.carly_block.send")} aria-label={stencil_i18n::tr!("files_carly.carly_block.send_2")} hidden
						on:click={move |app: &mut Tern, _| submit(app, id)}>
						<i:arrow-up/>
					</button>
					<button ref=stop class="cb-btn cb-stop" title={stencil_i18n::tr!("files_carly.carly_block.stop_carly")} aria-label={stencil_i18n::tr!("files_carly.carly_block.stop_carly")} hidden
						on:click={|app: &mut Tern, _| super::stop(app)}>
						<span class="cb-square" aria-hidden="true"/>
					</button>
				</div>
			</div>
		</div>
	);
	Empty::<Tern>::default()
		.skin(stencil_kit::EmptySkin { root: "cb-empty", ..Default::default() })
		.body(stencil_i18n::tr!(
			"files_carly.carly_block.ask_about_what_s_on_screen_or_have_her_open_read_and_ty"
		))
		.mount_into(ui, r.empty);
	let input = super::composer(ui, r.editor, Some(id));
	ui.on(r.log, EventKind::Scroll, move |app: &mut Tern, _| {
		let Some(log) = app.stage.carly(id).map(|v| v.log) else {
			return;
		};
		let end = app.ui.node(log).scroll[1] >= app.ui.max_scroll(log)[1] - 4.0;
		if let Some(view) = app.stage.carly_mut(id) {
			view.follow = end;
		}
	});
	super::links(ui, r.log, Some(id));
	CarlyView {
		root: r.root,
		log: r.log,
		past: r.past,
		empty: r.empty,
		list: r.list,
		notice: r.notice,
		link: r.link,
		link_t: r.link_t,
		take: r.take,
		input,
		mic: r.mic,
		send: r.send,
		stop: r.stop,
		turns: Vec::new(),
		epoch: u64::MAX,
		chrome: None,
		follow: true,
	}
}

/// Opens a Carly block beside the focused pane; its field takes the keys.
pub fn open(app: &mut Tern) {
	tracing::debug!("carly block opening");
	// A hosted Carly another window holds comes here.
	super::take(app);
	app.session.new_carly();
	app.render();
}

/// Whether a Carly block shows in the current tab: it shows what Carly
/// says, so the pill need not peek or toast.
pub fn shows(app: &Tern) -> bool {
	app.session.tab().is_some_and(|t| {
		t.visible().into_iter().any(|id| {
			app.session
				.pane(id)
				.is_some_and(crate::session::Pane::is_carly)
		})
	})
}

/// Brings every Carly block's view up to the conversation; the first one
/// in sight asks omp for what it kept from before this window.
pub fn sync(app: &mut Tern) {
	if app.stage.carly_views_ref().next().is_none() {
		return;
	}
	// A hosted Carly is asked once this window holds her.
	let ready = app
		.carly
		.brain
		.as_ref()
		.and_then(super::brain::Brain::host)
		.is_none_or(super::brain::HostBrain::held);
	if app.carly.past == Past::Unasked && shows(app) && ready {
		match &mut app.carly.brain {
			Some(brain) => {
				brain.history();
				app.carly.past = Past::Loading;
				// With nothing to load, the answer is ready already.
				app.ui.after(0.0, super::poll);
			},
			// Headless windows play it with `carly history`.
			None => app.carly.past = Past::Loaded,
		}
	}
	let around = around(app);
	let now = stencil_time::clock::zoned();
	let Tern { ui, stage, carly, .. } = app;
	for view in stage.carly_views() {
		sync_view(ui, view, carly, &around, &now);
	}
}

/// What Carly blocks show of her beyond the conversation, now.
fn around(app: &Tern) -> Around {
	Around {
		working: working(app),
		link:    super::link(app).map(|n| (n.text(), n.offers_take())),
		talks:   super::thinks_here(app),
	}
}

/// What every Carly block shows of Carly beyond her conversation.
struct Around {
	/// She works ([`working`]).
	working: bool,
	/// A hosted Carly's link notice, and whether it offers **Use here**.
	link:    Option<(String, bool)>,
	/// The microphone is there (an in-process Carly).
	talks:   bool,
}

/// Whether she works: as the pill has it, or on a turn under way.
fn working(app: &Tern) -> bool {
	super::working(app) || app.carly.turns.iter().any(|t| t.started && !t.done)
}

/// Shows the voice's loudness `level` (0–1) on every Carly block's waveform
/// ([`super::show_level`]); only the button restyles, not the transcript.
pub fn show_level(app: &mut Tern, level: f32) {
	let Tern { ui, stage, .. } = app;
	for view in stage.carly_views() {
		ui.style(view.mic).var("--cy-level", level);
	}
}

/// Keeps every following transcript at its end once the frame is laid out.
///
/// Every frame, as its scroll range follows the heights of whatever the log
/// holds (streamed text, decoded images, notes shown and hidden) rather than
/// one box a size observer could watch; two reads per following block.
pub fn fit(app: &mut Tern) {
	let Tern { ui, stage, .. } = app;
	for view in stage.carly_views() {
		if !view.follow {
			continue;
		}
		let end = ui.max_scroll(view.log)[1];
		if ui.node(view.log).scroll[1] < end - 0.5 {
			ui.set_scroll(view.log, 0.0, end);
		}
	}
}

/// What a Carly block shows, for `read_block`: the last `caps.rows`
/// exchanges, each as who said what.
pub fn read(app: &Tern, caps: &Caps) -> Value {
	let turns = &app.carly.turns;
	let more = turns.len().saturating_sub(caps.rows);
	let messages: Vec<Value> = turns[more..]
		.iter()
		.flat_map(|t| {
			let asked = asks(t).then(|| json!({ "from": "you", "text": t.asked }));
			let answered =
				(!t.answer().is_empty()).then(|| json!({ "from": "carly", "text": t.answer() }));
			asked.into_iter().chain(answered)
		})
		.collect();
	json!({ "title": crate::session::carly::TITLE, "messages": messages, "more": more })
}

/// Brings `view` up to `carly`'s conversation.
fn sync_view(ui: &mut Ui<Tern>, view: &mut CarlyView, carly: &Carly, around: &Around, now: &Zoned) {
	let turns = &carly.turns;
	let mut moved = false;
	if view.epoch != carly.epoch {
		view.epoch = carly.epoch;
		moved = true;
		let kept =
			view.turns.len() <= turns.len() && view.turns.iter().zip(turns).all(|(v, t)| v.id == t.id);
		if !kept {
			// Earlier turns arrived, or the conversation started over: each
			// turn drawn keeps its nodes, in the new order.
			let mut old = std::mem::take(&mut view.turns);
			for turn in turns {
				let drawn = old
					.iter()
					.position(|v| v.id == turn.id)
					.map(|at| old.swap_remove(at));
				let drawn = drawn.unwrap_or_else(|| mount_turn(ui, view.list, turn.id));
				ui.append(view.list, drawn.root);
				view.turns.push(drawn);
			}
			for gone in old {
				ui.remove(gone.root);
			}
		}
		// Turns that arrive while the view shows come in (a question rises
		// from the field, her bubbles pop); the ones it opens on are there.
		let shown = view.chrome.is_some();
		for turn in &turns[view.turns.len()..] {
			let drawn = mount_turn(ui, view.list, turn.id);
			ui.toggle_class(drawn.root, "arrive", shown && !turn.past);
			view.turns.push(drawn);
		}
	}
	for (drawn, turn) in view.turns.iter_mut().zip(turns) {
		if drawn.rev != turn.rev {
			draw_turn(ui, drawn, turn);
			moved = true;
		}
	}
	if moved {
		for ((drawn, turn), laid) in view.turns.iter_mut().zip(turns).zip(lay(turns, now)) {
			place(ui, drawn, turn, laid);
		}
	}
	let text = ui.input_value(view.input);
	let typed = !text.trim().is_empty();
	let dictation = carly.dictation.phase(view.input).map(str::to_owned);
	let chrome = Chrome {
		past: carly.past.clone(),
		empty: turns.is_empty(),
		notice: carly.notice.clone(),
		link: around.link.clone(),
		// The microphone stays while dictation fills the field.
		button: if dictation.is_some() {
			Button::Mic
		} else if typed {
			Button::Send
		} else if around.working && !carly.voice.on {
			Button::Stop
		} else {
			Button::Mic
		},
		voice: carly.voice.on,
		talks: around.talks,
		dictation,
	};
	if view.chrome.as_ref() != Some(&chrome) {
		draw_chrome(ui, view, &chrome);
		view.chrome = Some(chrome);
	}
}

/// Draws what surrounds the turns: earlier messages' state, the hint, the
/// notice and the field's button.
fn draw_chrome(ui: &mut Ui<Tern>, view: &CarlyView, chrome: &Chrome) {
	let past = match &chrome.past {
		Past::Loading => {
			Some(stencil_i18n::tr!("files_carly.carly_block.loading_earlier_messages").into_owned())
		},
		Past::Failed(why) => Some(stencil_i18n::tr!(
			"files_carly.carly_block.earlier_messages_didn_t_load_why",
			why = stencil_i18n::Arg::display(&why)
		)),
		Past::Unasked | Past::Loaded => None,
	};
	ui.set_attr(view.past, "hidden", past.is_none());
	ui.set_text(view.past, past.as_deref().unwrap_or_default());
	ui.set_attr(
		view.empty,
		"hidden",
		!chrome.empty || matches!(chrome.past, Past::Unasked | Past::Loading),
	);
	ui.set_attr(view.notice, "hidden", chrome.notice.is_none());
	ui.set_text(view.notice, chrome.notice.as_deref().unwrap_or_default());
	// Out of reach, she takes no questions.
	ui.set_attr(view.link, "hidden", chrome.link.is_none());
	ui.set_attr(view.input, "disabled", chrome.link.is_some());
	let (link, take) = chrome.link.clone().unwrap_or_default();
	ui.set_text(view.link_t, &link);
	ui.set_attr(view.take, "hidden", !take);
	ui.set_attr(view.mic, "hidden", chrome.button != Button::Mic || !chrome.talks);
	ui.set_attr(view.send, "hidden", chrome.button != Button::Send);
	ui.set_attr(view.stop, "hidden", chrome.button != Button::Stop);
	ui.set_attr(view.mic, "aria-pressed", if chrome.voice { "true" } else { "false" });
	match &chrome.dictation {
		Some(phase) => ui.set_attr(view.mic, "data-dictation", phase.clone()),
		None => ui.remove_attr(view.mic, "data-dictation"),
	}
	ui.set_attr(
		view.mic,
		"title",
		if chrome.voice {
			stencil_i18n::tr!("files_carly.carly_block.stop_talking")
		} else {
			stencil_i18n::tr!("files_carly.carly_block.talk_to_carly")
		},
	);
}

/// Mounts turn `id`'s empty nodes at the end of `list`.
fn mount_turn(ui: &mut Ui<Tern>, list: NodeId, id: u64) -> TurnView {
	let r = ui!(ui, list =>
		<div class="cb-turn">
			<div ref=time class="cb-time" hidden/>
			<button ref=quiet class="cb-quiet" aria-expanded="false" hidden
				on:click={move |app: &mut Tern, _| toggle(app, id, Fold::Steps)}>
				<span ref=label class="lbl"/>
				<span class="chev" aria-hidden="true"><i:chev/></span>
			</button>
			<div ref=out class="cb-side out" hidden>
				<div class="cb-row">
					<button ref=info class="cb-info" title={stencil_i18n::tr!("files_carly.carly_block.what_tern_sent_with_it")}
						aria-label={stencil_i18n::tr!("files_carly.carly_block.show_what_tern_sent_with_it")} aria-expanded="false" hidden
						on:click={move |app: &mut Tern, _| toggle(app, id, Fold::Context)}>
						<i:info/>
					</button>
					<div ref=ask class="cb-bubble"><span ref=text/></div>
				</div>
				<div ref=chips class="cb-chips" hidden/>
				<pre ref=context class="cb-context" hidden/>
				<div ref=meta class="cb-meta" hidden/>
			</div>
			<div ref=inc class="cb-side in" hidden>
				<div ref=head class="cb-head" hidden>
					<span class="cb-ic" aria-hidden="true"><i:bell/></span>
					<span ref=headtxt/>
				</div>
			</div>
		</div>
	);
	mount_tail(ui, r.ask);
	let (content, (answer, typing)) = TurnContent::mount(ui, r.inc, false, |ui, parent| {
		let answer = ui!(ui, parent => <div class="cb-bubble cb-reply" hidden/>).root;
		mount_tail(ui, answer);
		let typing = ui!(ui, parent =>
			<div class="cb-bubble cb-typing" role="status" aria-label={stencil_i18n::tr!("files_carly.carly_block.carly_is_typing")} hidden>
				<span/><span/><span/>
			</div>
		)
		.root;
		let error = ui!(ui, parent => <div class="cb-error" hidden/>).root;
		(answer, error, true, Some(answer), (answer, typing))
	});
	ui.on(content.steps.head, EventKind::Click, move |app: &mut Tern, _| {
		toggle(app, id, Fold::Steps);
	});
	TurnView {
		id,
		rev: 0,
		root: r.root,
		time: r.time,
		quiet: r.quiet,
		label: r.label,
		out: r.out,
		ask: r.ask,
		text: r.text,
		info: r.info,
		chips: r.chips,
		context: r.context,
		meta: r.meta,
		inc: r.inc,
		head: r.head,
		headtxt: r.headtxt,
		content,
		answer,
		typing,
		laid: None,
	}
}

/// Mounts Messages' tail into `bubble`; it shows while the bubble ends a run
/// from its side (`.tail`).
fn mount_tail(ui: &mut Ui<Tern>, bubble: NodeId) {
	ui!(ui, bubble =>
		<svg class="cb-tail" viewBox="0 0 18 12" aria-hidden="true">
			<path fill="currentColor" d={TAIL}/>
		</svg>
	);
}

/// Draws `turn`'s own content into `drawn` (its place among the others is
/// [`place`]'s).
fn draw_turn(ui: &mut Ui<Tern>, drawn: &mut TurnView, turn: &Turn) {
	drawn.rev = turn.rev;
	// What depends on its neighbors goes back on after this.
	drawn.laid = None;
	let quiet = quiet(turn);
	// A quiet turn: one line, its steps under it while unfolded.
	ui.toggle_class(drawn.root, "quiet", quiet);
	ui.set_attr(drawn.quiet, "hidden", !quiet);
	// The question.
	let asks = asks(turn);
	ui.set_attr(drawn.out, "hidden", !asks);
	if asks {
		ui.set_text(drawn.text, &turn.asked);
		ui.toggle_class(drawn.ask, "live", turn.kind == Kind::Spoken && !turn.heard);
		let context = !turn.context.is_empty();
		ui.set_attr(drawn.info, "hidden", !context);
		ui.set_attr(drawn.info, "aria-expanded", if turn.revealed { "true" } else { "false" });
		ui.toggle_class(drawn.info, "on", turn.revealed);
		ui.set_attr(drawn.context, "hidden", !(context && turn.revealed));
		if context && turn.revealed {
			ui.set_text(drawn.context, &turn.context);
		}
		draw_chips(ui, drawn.chips, turn);
		let meta = match turn.error.as_deref() {
			Some("Stopped") => Some(stencil_i18n::tr!("files_carly.carly_block.stopped")),
			_ if !turn.started && !turn.done => {
				Some(stencil_i18n::tr!("files_carly.carly_block.waiting"))
			},
			_ => None,
		};
		ui.set_attr(drawn.meta, "hidden", meta.is_none());
		ui.set_text(drawn.meta, meta.as_deref().unwrap_or_default());
	}
	// The answer.
	let alert = matches!(turn.kind, Kind::Task | Kind::Alert) && !quiet;
	ui.set_attr(drawn.head, "hidden", !alert);
	if alert {
		ui.set_text(drawn.headtxt, &turn.asked);
	}
	// A quiet turn's steps show whole once its line shows them ([`place`]).
	let answer = turn.answer();
	let error = turn.error.as_deref().filter(|e| *e != "Stopped");
	drawn
		.content
		.draw(ui, turn, turn.unfolded || quiet, quiet, error);
	ui.set_attr(drawn.typing, "hidden", !typing(turn));
	if !quiet {
		let inc =
			alert || !turn.steps.is_empty() || !answer.is_empty() || typing(turn) || error.is_some();
		ui.set_attr(drawn.inc, "hidden", !inc);
	}
}

/// Lists `turn`'s attachments as chips under its question.
fn draw_chips(ui: &mut Ui<Tern>, chips: NodeId, turn: &Turn) {
	ui.clear_children(chips);
	ui.set_attr(chips, "hidden", turn.mentions.is_empty());
	for mention in &turn.mentions {
		let (icon, label, title) = match mention.kind {
			MentionKind::Image => (Icon::Image, format!("Image #{}", mention.n), String::new()),
			MentionKind::Text => {
				(Icon::Doc, format!("Pasted text #{}", mention.n), clip(&mention.body, 400))
			},
			MentionKind::File => {
				let name = std::path::Path::new(&mention.body)
					.file_name()
					.map_or_else(|| mention.body.clone(), |n| n.to_string_lossy().into_owned());
				(Icon::File, format!("{name} #{}", mention.n), mention.body.clone())
			},
		};
		Chip::<Tern>::default()
			.class("cb-chip")
			.icon(icon)
			.label(label)
			.title(title)
			.mount(ui, chips);
	}
}

/// Puts `drawn` where `laid` says among its neighbors: the time over it,
/// a quiet run folded or open, the bubbles' tails.
fn place(ui: &mut Ui<Tern>, drawn: &mut TurnView, turn: &Turn, laid: Laid) {
	if drawn.laid.as_ref() == Some(&laid) {
		return;
	}
	ui.set_attr(drawn.time, "hidden", laid.time.is_none());
	ui.set_text(drawn.time, laid.time.as_deref().unwrap_or_default());
	ui.set_attr(drawn.root, "hidden", laid.folded);
	if quiet(turn) {
		// A folded run reads as one line; open, each of its turns reads as
		// its own, with its steps, the first one folding it again.
		let open = turn.unfolded;
		let label = match (turn.kind, laid.run) {
			(_, n @ 2..) if !open => {
				stencil_i18n::tr!("files_carly.carly_block.n_background_runs", n = n)
			},
			(Kind::Flush, _) => {
				stencil_i18n::tr!("files_carly.carly_block.saved_what_matters_to_memory").into_owned()
			},
			_ => format!("{} · nothing new", turn.asked),
		};
		ui.set_text(drawn.label, &label);
		ui.set_attr(drawn.quiet, "aria-expanded", if open { "true" } else { "false" });
		ui.toggle_class(drawn.quiet, "member", laid.run == 0);
		let steps = open || laid.run == 0;
		ui.set_attr(drawn.inc, "hidden", !steps || turn.steps.is_empty());
	}
	ui.toggle_class(drawn.ask, "tail", laid.out_tail);
	ui.toggle_class(drawn.answer, "tail", laid.in_tail);
	drawn.laid = Some(laid);
}

/// Where each of `turns` sits among its neighbors, `now` naming times: a
/// time over a turn more than [`GAP`] after the one before (and over the
/// first), quiet turns in a row folded into the first while it is folded
/// (however far apart: a run's later ones get no time), and a tail on each
/// bubble that ends a run from its side (a time or a quiet line ends a
/// run).
fn lay(turns: &[Turn], now: &Zoned) -> Vec<Laid> {
	let mut laid = vec![Laid::default(); turns.len()];
	let mut before: Option<Timestamp> = None;
	// The last bubble and its side, while a run goes on.
	let mut last: Option<(usize, Side)> = None;
	// The quiet run going on: its first turn.
	let mut run: Option<usize> = None;
	for (i, turn) in turns.iter().enumerate() {
		let time = turn
			.at
			.filter(|&at| before.is_none_or(|b| at.duration_since(b) > GAP))
			.map(|at| when(at, now));
		before = turn.at.or(before);
		if quiet(turn) {
			last = None;
			if let Some(head) = run {
				laid[head].run += 1;
				laid[i].folded = !turns[head].unfolded;
			} else {
				run = Some(i);
				laid[i].run = 1;
				laid[i].time = time;
			}
			continue;
		}
		run = None;
		if time.is_some() {
			laid[i].time = time;
			last = None;
		}
		let sides = [(asks(turn), Side::Out), (bubbles(turn), Side::In)];
		for side in sides
			.into_iter()
			.filter_map(|(on, side)| on.then_some(side))
		{
			if let Some((j, was)) = last.filter(|&(_, was)| was == side) {
				match was {
					Side::Out => laid[j].out_tail = false,
					Side::In => laid[j].in_tail = false,
				}
			}
			match side {
				Side::Out => laid[i].out_tail = true,
				Side::In => laid[i].in_tail = true,
			}
			last = Some((i, side));
		}
	}
	laid
}

/// When `at` was, as Messages heads a stretch of messages: `Today 15:12`,
/// `Yesterday 09:01`, `Tuesday 15:12` within the week, else
/// `Tue, 1 Sep at 15:12`.
fn when(at: Timestamp, now: &Zoned) -> String {
	let at = at.to_zoned(now.time_zone().clone());
	let days = now
		.date()
		.since(at.date())
		.map_or(i64::MAX, |s| i64::from(s.get_days()));
	match days {
		0 => stencil_i18n::tr!(
			"files_carly.carly_block.today_time",
			time = at.strftime("%H:%M").to_string()
		),
		1 => stencil_i18n::tr!(
			"files_carly.carly_block.yesterday_time",
			time = at.strftime("%H:%M").to_string()
		),
		2..=6 => at.strftime("%A %H:%M").to_string(),
		_ => at.strftime("%a, %-d %b at %H:%M").to_string(),
	}
}

/// Whether `turn` is a quiet line: a memory save, or a background run that
/// found nothing for the user.
fn quiet(turn: &Turn) -> bool {
	turn.kind == Kind::Flush
		|| (turn.kind == Kind::Task && turn.done && turn.reply.is_empty() && turn.error.is_none())
}

/// Whether `turn` has a question bubble: the user typed or said it.
fn asks(turn: &Turn) -> bool {
	matches!(turn.kind, Kind::Asked | Kind::Spoken) && !turn.asked.trim().is_empty()
}

/// Whether `turn` has an answer bubble: her answer, or her typing.
fn bubbles(turn: &Turn) -> bool {
	!quiet(turn) && (!turn.answer().is_empty() || typing(turn))
}

/// Whether she is still answering `turn` with nothing said yet.
fn typing(turn: &Turn) -> bool {
	turn.started && !turn.done && turn.answer().is_empty()
}

/// What a click in a turn folds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fold {
	/// Its steps (a quiet turn: its run).
	Steps,
	/// What Tern sent with its question.
	Context,
}

/// Folds or unfolds `what` of turn `id`, in every view.
fn toggle(app: &mut Tern, id: u64, what: Fold) {
	let Some(turn) = app.carly.turns.iter_mut().find(|t| t.id == id) else {
		return;
	};
	match what {
		Fold::Steps => turn.unfolded = !turn.unfolded,
		Fold::Context => turn.revealed = !turn.revealed,
	}
	turn.touch();
	super::sync(app);
}

/// The field changed: its button follows.
pub(super) fn refresh(app: &mut Tern, id: u64) {
	let around = around(app);
	let now = stencil_time::clock::zoned();
	let Tern { ui, stage, carly, .. } = app;
	if let Some(view) = stage.carly_mut(id) {
		sync_view(ui, view, carly, &around, &now);
	}
}

/// Asks what block `id`'s field holds with the attachments of its tokens,
/// about the window, and empties it; `/new` starts a new conversation.
pub(super) fn submit(app: &mut Tern, id: u64) {
	let Some(input) = app.stage.carly(id).map(|v| v.input) else {
		return;
	};
	let (text, attached) = attach::take(app, input);
	let text = text.trim().to_owned();
	if text.is_empty() && attached.is_empty() {
		return;
	}
	app.ui.set_input_value(input, "");
	if text == "/new" {
		super::new_conversation(app);
		return;
	}
	app.carly.history.push(text.clone());
	app.carly.recall = None;
	if let Some(view) = app.stage.carly_mut(id) {
		view.follow = true;
	}
	super::send(app, text, attached, None);
}

/// `text` cut to `max` characters with an ellipsis.
fn clip(text: &str, max: usize) -> String {
	super::clip(text, max)
}

#[cfg(test)]
mod tests {
	use jiff::{civil::date, tz::TimeZone};

	use super::*;

	fn at(hour: i8, minute: i8) -> Timestamp {
		date(2026, 10, 7)
			.at(hour, minute, 0, 0)
			.to_zoned(TimeZone::UTC)
			.unwrap()
			.timestamp()
	}

	fn turn(kind: Kind, asked: &str, reply: &str, at: Timestamp) -> Turn {
		let mut turn = Turn::new(kind, asked.to_owned());
		turn.reply = reply.to_owned();
		turn.at = Some(at);
		turn.started = true;
		turn.done = true;
		turn
	}

	fn now() -> Zoned {
		date(2026, 10, 7)
			.at(18, 0, 0, 0)
			.to_zoned(TimeZone::UTC)
			.unwrap()
	}

	#[test]
	fn times_head_stretches_and_only_the_last_bubble_of_a_side_has_a_tail() {
		let turns = [
			turn(Kind::Asked, "hi", "Hello", at(9, 0)),
			// Asked again before she answered: two questions in a row.
			turn(Kind::Asked, "are you there", "", at(9, 1)),
			turn(Kind::Asked, "ok", "Yes", at(9, 2)),
			// A background result alone, more than the gap later.
			turn(Kind::Alert, "Build", "It failed", at(9, 40)),
		];
		let laid = lay(&turns, &now());
		let times: Vec<_> = laid.iter().map(|l| l.time.as_deref()).collect();
		assert_eq!(times, [Some("Today 09:00"), None, None, Some("Today 09:40")]);
		let tails: Vec<_> = laid.iter().map(|l| (l.out_tail, l.in_tail)).collect();
		assert_eq!(tails, [
			// A question follows her "Hello": it ends her run.
			(true, true),
			// The unanswered question runs on into the next one.
			(false, false),
			(true, true),
			// The alert follows a time: a run of its own.
			(false, true),
		]);
	}

	#[test]
	fn quiet_runs_fold_into_their_first_until_it_unfolds() {
		let mut turns = vec![
			turn(Kind::Task, "Heartbeat", "", at(10, 0)),
			turn(Kind::Flush, "Memory saved", "", at(10, 1)),
			turn(Kind::Task, "Heartbeat", "", at(10, 2)),
			turn(Kind::Asked, "hi", "Hello", at(10, 3)),
		];
		let laid = lay(&turns, &now());
		assert_eq!(laid.iter().map(|l| l.run).collect::<Vec<_>>(), [3, 0, 0, 0]);
		assert_eq!(laid.iter().map(|l| l.folded).collect::<Vec<_>>(), [false, true, true, false]);
		// A quiet line ends nothing on either side: the question still tails.
		assert!(laid[3].out_tail && laid[3].in_tail);
		turns[0].unfolded = true;
		let open = lay(&turns, &now());
		assert!(open.iter().all(|l| !l.folded));
	}

	#[test]
	fn a_task_with_something_to_say_is_no_quiet_line() {
		let mut turns = [turn(Kind::Task, "Heartbeat", "", at(10, 0))];
		assert!(quiet(&turns[0]));
		turns[0].reply = String::from("Disk is almost full");
		assert!(!quiet(&turns[0]) && bubbles(&turns[0]));
		turns[0].reply.clear();
		turns[0].error = Some(String::from("omp stopped answering"));
		assert!(!quiet(&turns[0]), "a failed run says so");
	}

	#[test]
	fn times_read_relative_to_today_then_as_dates() {
		let now = now();
		let day = |m: i8, d: i8| {
			date(2026, m, d)
				.at(15, 12, 0, 0)
				.to_zoned(TimeZone::UTC)
				.unwrap()
				.timestamp()
		};
		assert_eq!(when(day(10, 7), &now), "Today 15:12");
		assert_eq!(when(day(10, 6), &now), "Yesterday 15:12");
		assert_eq!(when(day(10, 1), &now), "Thursday 15:12");
		// A week back reads as a date.
		assert_eq!(when(day(9, 30), &now), "Wed, 30 Sep at 15:12");
	}
}
