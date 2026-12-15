//! The `dock` region (← Hermes `view/dock.tsx`), top to bottom as omp's:
//! the running-subagents pill, the steering and queued prompts, the working
//! row while a turn runs, and the composer (`omp.editor`) with its
//! context meter, attachment chips, the model chip (the thought level's
//! ring folded in) and mode chip, the session cost, and Send / Stop.
//! Roles match omp's so
//! Tern's composer styles apply.

use stencil_acp::ext::{AuthKind, AuthStatus, LimitStatus, RateLimit};
use tern_sdk::{
	Node,
	ui::{self, Actions},
	wire::Edit,
};

use crate::{
	composer::{Attachment, Composer},
	msg::Msg,
	transcript::{Cost, Observed, Transcript},
	view::{self, compact},
};

/// A prompt waiting to be sent, with the images pasted for it.
#[derive(Clone, Debug)]
pub struct Queued {
	/// What the user wrote.
	pub text:        String,
	/// The images it carries.
	pub attachments: Vec<Attachment>,
	/// When it reaches the agent.
	pub delivery:    Delivery,
}

/// When a prompt submitted while a turn runs reaches the agent, as omp's
/// defaults have it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
	/// Enter: now. The agent takes it into the turn as a steer when it can,
	/// else the turn stops and the prompt goes next.
	Interrupt,
	/// Ctrl+Enter or Ctrl+Q: once the turn ends, behind every prompt that
	/// interrupts it.
	FollowUp,
}

/// What a dock node asks of the app.
#[derive(Clone, Debug)]
pub enum Action {
	/// Native editing replaced a range of the composer's text.
	Edit(Edit),
	/// Undo in the composer.
	Undo,
	/// Tern submitted this text through the composer (`send`).
	Send(String),
	/// The Send button.
	Submit,
	/// Stop the turn.
	Stop,
	/// Open the model switcher.
	Model,
	/// Step the thought level.
	Effort,
	/// Open the mode picker.
	Mode,
	/// Pull the last queued prompt back into the composer.
	Unqueue,
	/// Remove attachment `.0`.
	Detach(usize),
	/// Open the subagent roster.
	Agents,
	/// Open the transcript of this launch call.
	View(String),
	/// Reveal the launch in the main transcript.
	Task(String),
	/// Switch by the unique name the tray and composer show.
	Focus(String),
	/// Return to the parent's draft.
	Back,
}

/// The working row's state.
pub struct Busy<'a> {
	/// What the agent is doing.
	pub label: &'a str,
	/// Ms the turn had run when the row first showed (Tern clocks it on).
	pub age:   i64,
}

/// What the dock shows.
pub struct Dock<'a> {
	/// The composer.
	pub composer:    &'a Composer,
	/// The placeholder (the session's title when named, else the ask hint).
	pub placeholder: ui::Text,
	/// Whether Tern may submit through the composer.
	pub sendable:    bool,
	/// Whether the composer is read-only (no session, signed out, exited).
	pub readonly:    bool,
	/// The working row, while a turn runs.
	pub busy:        Option<Busy<'a>>,
	/// Prompts waiting for the turn to end.
	pub queued:      &'a [Queued],
	/// The steer sent into the running turn, not yet answered.
	pub steering:    Option<&'a str>,
	/// Who the agent is signed in as, when it said.
	pub account:     Option<&'a AuthStatus>,
	/// The latest rate-limit state.
	pub limit:       Option<&'a RateLimit>,
	/// The parent, whose subagents stay accessible in a child.
	pub transcript:  &'a Transcript,
	/// The host can display a live tray above the composer.
	pub tray:        bool,
	/// The read-only child being viewed, if any.
	pub child:       Option<Observed<'a>>,
	/// Wall-clock time for the tray's elapsed clocks.
	pub now:         u64,
	/// The model chip's text.
	pub model:       &'a str,
	/// The thought level, when the agent has one.
	pub effort:      Option<&'a str>,
	/// The mode's name, when there are two or more.
	pub mode:        Option<&'a str>,
	/// Context tokens used and the window, when known.
	pub context:     Option<(u64, u64)>,
	/// What the session cost so far, in its currency.
	pub cost:        Option<&'a Cost>,
	/// The completion's ghost text.
	pub ghost:       &'a str,
	/// The composer folds to its one row: a docked question over it holds
	/// the keys.
	pub folded:      bool,
}

/// The message dock nodes send.
const fn msg(action: Action) -> Msg {
	Msg::Dock(action)
}

/// The `dock` region's nodes: the agents pill, the queue, the working row
/// and the composer's column: the `dialog` (a docked question) over the
/// composer. The status line under the pill stays (empty) while subagents
/// outlive the turn, so the pill never sits on the composer's top edge,
/// where the context meter's labels are.
pub fn nodes(cx: &Dock<'_>, dialog: Option<Node<Msg>>) -> Vec<Node<Msg>> {
	let mut nodes = Vec::new();
	let observed = cx.transcript.observed().next().is_some();
	let tray = cx.tray && observed;
	let running = cx.transcript.running_subagents();
	if !tray && (running > 0 || observed) {
		nodes.push(agents(running));
	}
	if cx.child.is_none() && (!cx.queued.is_empty() || cx.steering.is_some()) {
		nodes.push(queue(cx.steering, cx.queued));
	}
	if cx.busy.is_some() || running > 0 || observed {
		let mut status = ui::col().key("hud").role("omp.hud.status");
		if cx.child.is_none()
			&& let Some(busy) = &cx.busy
		{
			status = status.child(working(busy));
		}
		if tray {
			nodes.push(
				ui::row()
					.key("activity")
					.role("omp.hud.activity")
					.align("center")
					.child(status)
					.into(),
			);
			nodes.push(super::tray::node(cx.transcript, cx.now));
		} else {
			nodes.push(status.into());
		}
	}
	nodes.push(column(cx, dialog));
	nodes
}

/// The composer's column (a layout transition, so the dialog fades in over
/// the composer and, answered, sinks back into it): the question the agent
/// waits on in `omp.dock.dialog`, then the composer.
fn column(cx: &Dock<'_>, dialog: Option<Node<Msg>>) -> Node<Msg> {
	let mut col = ui::col().key("composer").transition(ui::Transition::Layout);
	if let Some(dialog) = dialog {
		col = col.child(
			ui::col()
				.key("dialog")
				.role("omp.dock.dialog")
				.motion_key("dialog")
				.child(dialog),
		);
	}
	col.child(composer(cx)).into()
}

/// The running-work counter (`omp.hud.pill`) with its agents segment, opening
/// the roster.
fn agents(count: usize) -> Node<Msg> {
	let label = if count == 0 {
		stencil_i18n::tr!("overlays_roster.agents").into_owned()
	} else {
		stencil_i18n::tr!("view_dock.running_agents", count = count)
	};
	ui::row()
		.gap("sm")
		.justify("end")
		.key("agents-hud")
		.role("omp.hud")
		.child(
			ui::row()
				.align("center")
				.key("running")
				.role("omp.hud.pill")
				.child(
					ui::row()
						.align("center")
						.gap("xs")
						.key("agents")
						.role("omp.hud.seg")
						.title(label.clone())
						.aria(label)
						.actions(Actions::new().click("agents.open"))
						.on_click(msg(Action::Agents))
						.child(ui::icon("users").key("icon").tone("accent"))
						.child(
							ui::text(count.to_string())
								.key("count")
								.hidden(count == 0)
								.wrap("none"),
						),
				),
		)
		.into()
}

/// The working row: spinner, elapsed time, label and Stop.
fn working(busy: &Busy<'_>) -> Node<Msg> {
	ui::row()
		.align("center")
		.gap("sm")
		.key("working")
		.role("omp.working")
		.child(
			ui::spinner()
				.key("spinner")
				.style("starburst")
				.tone("accent"),
		)
		.child(ui::elapsed().key("elapsed").age(busy.age).format("short"))
		.child(ui::text("·").key("sep").role("omp.working.sep"))
		.child(
			ui::shimmer(ui::span(busy.label).style("muted"))
				.key("label")
				.mode("classic")
				.prop("palette", serde_json::json!({"high": "accent", "low": "dim", "mid": "muted"}))
				.role("omp.working.label"),
		)
		.child(ui::row().grow(1.0).key("fill"))
		.child(
			ui::row()
				.align("center")
				.gap("xs")
				.key("stop")
				.role("omp.working.stop")
				.title(stencil_i18n::tr!("view_dock.stop_esc").into_owned())
				.on_click(msg(Action::Stop))
				.child(ui::kbd(["esc"]).key("k"))
				.child(ui::text(stencil_i18n::tr!("view_dock.stop").into_owned()).key("t")),
		)
		.into()
}

/// The steer in flight then the queued prompts; the first pill counts them
/// all, the last queued one is editable.
fn queue(steering: Option<&str>, queued: &[Queued]) -> Node<Msg> {
	let steers = usize::from(steering.is_some());
	let total = steers + queued.len();
	let last = queued.len().checked_sub(1).map(|i| steers + i);
	let pills = steering
		.into_iter()
		.map(|t| (t, stencil_i18n::tr!("view_dock.steering").into_owned()))
		.chain(
			queued
				.iter()
				.map(|q| (q.text.as_str(), stencil_i18n::tr!("view_dock.queued").into_owned())),
		);
	ui::col()
		.gap("xs")
		.key("queue")
		.role("omp.queue")
		.children(pills.enumerate().map(|(i, (text, group))| {
			let flat = text
				.split('\n')
				.map(str::trim)
				.collect::<Vec<_>>()
				.join(" ↵ ");
			let mut row = ui::row()
				.align("center")
				.gap("sm")
				.key(format!("q{i}"))
				.role("omp.queue.item")
				.title(group)
				.child(ui::icon("corner-down-right").key("icon"))
				.child(
					ui::text(flat)
						.grow(1.0)
						.key("text")
						.truncate("end")
						.wrap("none"),
				);
			if i == 0 && total > 1 {
				row = row.child(
					ui::badge(stencil_i18n::tr!("view_dock.queued_count", count = total))
						.key("n")
						.role("omp.queue.count")
						.title(stencil_i18n::tr!("view_dock.queued_title", count = total)),
				);
			}
			if Some(i) == last {
				row = row.child(
					ui::row()
						.align("center")
						.gap("xs")
						.key("edit")
						.role("omp.queue.edit")
						.title(stencil_i18n::tr!("view_dock.edit").into_owned())
						.on_click(msg(Action::Unqueue))
						.child(ui::kbd(["alt", "up"]).key("k"))
						.child(ui::text(stencil_i18n::tr!("view_dock.edit").into_owned()).key("t")),
				);
			}
			row
		}))
		.into()
}

/// The composer: meter, chips, editor and bar.
fn composer(cx: &Dock<'_>) -> Node<Msg> {
	let mut col = ui::col()
		.key("editor")
		.role("omp.editor")
		.prop("composerPart", "composer")
		.prop("markdown", true)
		.prop("foldUnfocused", true);
	if cx.folded {
		col = col.prop("folded", true);
	}
	for agent in cx.transcript.observed() {
		col =
			col.on_action(format!("focus:{}", agent.name), msg(Action::View(agent.tool.id.clone())));
	}
	if let Some(child) = cx.child {
		return col.child(super::tray::header(child)).into();
	}
	if let Some((used, size)) = cx.context.filter(|(_, size)| *size > 0) {
		let share = used as f64 / size as f64;
		let percent = (share * 100.0).round();
		col = col.child(
			ui::meter()
				.key("context")
				.role("omp.composer.context")
				.style("bar")
				.prop("value", share)
				.label(format!("{percent}%"))
				.total(compact(size))
				.prop("thresholds", serde_json::json!({"warn": 0.6, "bad": 0.85}))
				.prop(
					"title",
					format!("Context {percent}% used\n{} of {} tokens", compact(used), compact(size)),
				),
		);
	}
	let attachments = cx.composer.attachments();
	col = col.child(
		ui::row()
			.gap("sm")
			.hidden(attachments.is_empty())
			.key("chips")
			.role("omp.composer.chips")
			.prop("composerPart", "attachments")
			.wrap(true)
			.children((0..attachments.len()).map(|i| {
				ui::attachment(stencil_i18n::tr!("view_dock.image_number", number = i + 1))
					.key(format!("a{i}"))
					.prop("variant", "pill")
					.prop("mime", attachments[i].mime.as_str())
					.prop("removable", true)
					.on_action("remove", msg(Action::Detach(i)))
			})),
	);
	let mut editor = ui::editor()
		.key("input")
		.text(cx.composer.text.as_str())
		.cursor(cx.composer.cursor)
		.placeholder(cx.placeholder.clone())
		.sendable(cx.sendable)
		.readonly(cx.readonly)
		.prop("maxLines", 18)
		.on_edit(|e| msg(Action::Edit(e.clone())))
		.on_undo(msg(Action::Undo))
		.on_send(|text| msg(Action::Send(text.to_owned())));
	if !cx.ghost.is_empty() {
		editor = editor.ghost(cx.ghost);
	}
	col = col.child(
		ui::row()
			.align("start")
			.gap("sm")
			.key("line")
			.role("omp.composer.line")
			.prop("composerPart", "fold-row")
			.child(editor),
	);
	col.child(bar(cx)).into()
}

/// The model chip (its click opens the model switcher), the thought level
/// folded in as omp's compact one: the level's ring stands in for the model
/// icon, its own target (a click steps the level).
fn model(cx: &Dock<'_>) -> Node<Msg> {
	let chip = ui::row()
		.align("center")
		.gap("xs")
		.key("model")
		.role("omp.composer.model")
		.prop("composerPart", "model")
		.title(stencil_i18n::tr!("view_dock.model_title", model = cx.model))
		.on_click(msg(Action::Model));
	let lead: Node<Msg> = match cx.effort {
		Some(effort) => ui::effort(effort.to_ascii_lowercase())
			.key("effort")
			.role("omp.composer.model.effort")
			.title(stencil_i18n::tr!("view_dock.thinking_title", effort = effort))
			.on_click(msg(Action::Effort))
			.into(),
		None => ui::icon("model").key("icon").into(),
	};
	chip
		.child(lead)
		.child(ui::text(cx.model).key("name").wrap("none"))
		.child(ui::icon("chev").key("chev"))
		.into()
}

/// The composer's bottom bar.
fn bar(cx: &Dock<'_>) -> Node<Msg> {
	let mut bar = ui::row()
		.align("center")
		.gap("sm")
		.key("bar")
		.role("omp.composer.bar")
		.prop("composerPart", "bar")
		.prop("responsive", true)
		.child(model(cx));
	if let Some(mode) = cx.mode {
		bar = bar.child(
			ui::row()
				.align("center")
				.gap("xs")
				.key("mode")
				.role("omp.composer.mode")
				.title(stencil_i18n::tr!("view_dock.mode_title", mode = mode))
				.on_click(msg(Action::Mode))
				.child(ui::text(mode).key("name").wrap("none")),
		);
	}
	let mut extras = ui::status()
		.grow(1.0)
		.key("extras")
		.role("omp.composer.extras")
		.prop("composerPart", "extras")
		.transparent(true);
	if let Some(account) = cx.account {
		let (label, style) = match account.kind {
			AuthKind::None => (stencil_i18n::tr!("view_dock.not_signed_in").into_owned(), "warning"),
			_ => (account.label.clone(), "muted"),
		};
		let known: Vec<&str> = account
			.account
			.iter()
			.flat_map(|a| [&a.email, &a.organization, &a.plan])
			.filter_map(|f| f.as_deref())
			.collect();
		let title = if known.is_empty() {
			account.detail.clone().unwrap_or_else(|| label.clone())
		} else {
			known.join(" · ")
		};
		extras = extras.child(
			ui::seg(ui::span(label).style(style))
				.icon("user")
				.key("account")
				.prop("priority", 3)
				.role("omp.composer.fact")
				.title(title),
		);
	}
	if let Some((text, style)) = cx.limit.and_then(limit_fact) {
		let mut seg = ui::seg(ui::span(text).style(style))
			.icon("gauge")
			.key(stencil_i18n::tr!("view_dock.limit").into_owned())
			.prop("priority", 5)
			.role("omp.composer.fact");
		if let Some(at) = cx.limit.and_then(|l| l.resets_at).and_then(reset_time) {
			seg = seg.title(stencil_i18n::tr!("view_dock.resets_at", time = at));
		}
		extras = extras.child(seg);
	}
	bar = bar.child(extras);
	if let Some(cost) = cx.cost.filter(|c| c.amount > 0.0) {
		bar = bar.child(
			ui::text(view::money(cost))
				.key("usage")
				.role("omp.composer.usage")
				.prop("composerPart", "usage")
				.title(stencil_i18n::tr!("view_dock.session_cost").into_owned())
				.wrap("none"),
		);
	}
	if cx.busy.is_some() {
		bar = bar.child(
			ui::text(stencil_i18n::tr!("view_dock.stop").into_owned())
				.key("stop")
				.role("omp.composer.stop")
				.title(stencil_i18n::tr!("view_dock.stop_esc").into_owned())
				.tone("error")
				.on_click(msg(Action::Stop)),
		);
	} else {
		bar = bar.child(
			ui::kbd(["enter"])
				.key("send")
				.role("omp.composer.send")
				.title(stencil_i18n::tr!("view_dock.send").into_owned())
				.on_click(msg(Action::Submit)),
		);
	}
	bar.into()
}

/// The rate-limit fact and its style, shown only near or at the limit
/// (warning, rejected, or ≥ 80% used).
fn limit_fact(limit: &RateLimit) -> Option<(String, &'static str)> {
	let window = limit.window.as_deref().map(window_name);
	let named = |what: &str| match &window {
		Some(w) => format!("{w} {what}"),
		None => what.to_owned(),
	};
	if limit.status == LimitStatus::Rejected {
		return Some((named(&stencil_i18n::tr!("view_dock.limit_reached")), "error"));
	}
	let used = limit.utilization.filter(|u| *u >= 0.8);
	if limit.status != LimitStatus::Warning && used.is_none() {
		return None;
	}
	let text = match limit.utilization {
		Some(u) => {
			format!("{}% of {}", (u * 100.0).round(), named(&stencil_i18n::tr!("view_dock.limit")))
		},
		None => format!("Near {}", named(&stencil_i18n::tr!("view_dock.limit"))),
	};
	Some((text, "warning"))
}

/// A short name for a rate-limit window (`five_hour` → `5h`).
fn window_name(window: &str) -> String {
	match window {
		"five_hour" => "5h".to_owned(),
		"seven_day" => "7d".to_owned(),
		"seven_day_opus" => "7d Opus".to_owned(),
		"seven_day_sonnet" => "7d Sonnet".to_owned(),
		other => other.replace('_', " "),
	}
}

/// `HH:MM` local time of Unix second `at`.
fn reset_time(at: i64) -> Option<String> {
	let at = jiff::Timestamp::from_second(at).ok()?;
	Some(
		at.to_zoned(jiff::tz::TimeZone::system())
			.strftime("%H:%M")
			.to_string(),
	)
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A five-hour limit with `status` and `utilization`.
	fn limit(status: LimitStatus, utilization: Option<f64>) -> RateLimit {
		RateLimit { status, window: Some("five_hour".into()), utilization, resets_at: None }
	}

	#[test]
	fn limit_fact_shows_only_near_or_at_the_limit() {
		assert_eq!(limit_fact(&limit(LimitStatus::Allowed, Some(0.79))), None);
		assert_eq!(
			limit_fact(&limit(LimitStatus::Allowed, Some(0.82))),
			Some(("82% of 5h limit".to_owned(), "warning"))
		);
		assert_eq!(
			limit_fact(&limit(LimitStatus::Warning, Some(0.5))),
			Some(("50% of 5h limit".to_owned(), "warning"))
		);
		assert_eq!(
			limit_fact(&limit(LimitStatus::Rejected, Some(1.0))),
			Some(("5h limit reached".to_owned(), "error"))
		);
	}

	/// Each queue pill's `omp.queue.count` badge text, `None` where it has none.
	fn queue_counts(steering: Option<&str>, queued: &[&str]) -> Vec<Option<String>> {
		let queued: Vec<Queued> = queued
			.iter()
			.map(|text| Queued {
				text:        (*text).to_owned(),
				attachments: Vec::new(),
				delivery:    Delivery::Interrupt,
			})
			.collect();
		queue(steering, &queued)
			.child_nodes()
			.iter()
			.map(|pill| {
				pill
					.child_nodes()
					.iter()
					.find(|c| {
						c.props().get("role").and_then(serde_json::Value::as_str)
							== Some("omp.queue.count")
					})
					.and_then(|c| {
						c.props()
							.get("text")
							.and_then(serde_json::Value::as_str)
							.map(str::to_owned)
					})
			})
			.collect()
	}

	#[test]
	fn queue_count_reads_as_a_total_not_a_position() {
		assert_eq!(queue_counts(None, &["one"]), [None]);
		assert_eq!(queue_counts(None, &["one", "two"]), [Some("2 queued".to_owned()), None]);
		assert_eq!(queue_counts(Some("steer"), &["one", "two"]), [
			Some("3 queued".to_owned()),
			None,
			None
		]);
	}

	#[test]
	fn window_names_shorten_known_windows_and_humanize_others() {
		assert_eq!(window_name("seven_day_opus"), "7d Opus");
		assert_eq!(window_name("seven_day"), "7d");
		assert_eq!(window_name("overage_monthly"), "overage monthly");
	}

	#[test]
	fn working_row_orders_spinner_elapsed_sep_then_label() {
		let row = working(&Busy { label: "Working", age: 2_400 });
		let children: Vec<(&str, Option<&str>)> = row
			.child_nodes()
			.iter()
			.map(|n| (n.kind(), n.props().get("role").and_then(serde_json::Value::as_str)))
			.collect();
		assert_eq!(children, [
			("spinner", None),
			("elapsed", None),
			("text", Some("omp.working.sep")),
			("shimmer", Some("omp.working.label")),
			("row", None),
			("row", Some("omp.working.stop")),
		]);
	}
}
