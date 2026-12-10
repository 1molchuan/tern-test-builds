//! Transcript entries as nodes of the `main` region, in the roles Tern's
//! chat styles are written against: `omp.user` cards, `omp.assistant`
//! columns holding `omp.thinking` sections, streamed `md` and `tool` nodes,
//! an `omp.turn.usage` footer, agent notices (`omp.notice.agent`) and
//! compactions (`omp.compaction`), plan documents (`plan_update`), notice
//! rows (`omp.notice.<tone>`, a turn's warning among them),
//! `omp.error` cards with `omp.btn` buttons and the `omp.custom` setup
//! card.

use jiff::{Timestamp, tz::TimeZone};
use tern_sdk::ui::{self, Actions, Node, Span};

use super::{Action, Context, attachment, compact, duration, grouped, money, tools};
use crate::{
	model::{
		Block, CardAction, Compaction, CompactionStatus, Entry, Notice, SetupState, Thinking, Tone,
		Tool, Turn, TurnStatus, User,
	},
	msg::Msg,
	transcript::{Item, Transcript},
};

/// The node id of call `id`'s card (for `Session::reveal`), when it is on
/// screen. A turn's call is `main.e<entry id>.tool:<toolCallId>` (`view::Main`
/// keys entries `e<id>` under the `main` region); a run of reads draws as
/// one card keyed by its first read; a subagent's call sits in its parent's
/// agent node (`<parent>/agent`, or `<parent>/<thread>` for a Codex collab
/// call with one receiver), a child of any other call (fast-agent's
/// `parentToolCallId`) directly in its parent's card. `None` for an unknown
/// call.
pub fn tool_node(transcript: &Transcript, id: &str) -> Option<String> {
	let tool = transcript.tool(id)?;
	if let Some(parent) = &tool.parent {
		let card = tool_node(transcript, parent)?;
		let parent = transcript.tool(parent)?;
		if parent.name != "task" {
			// Other calls draw their children after their own body.
			return Some(format!("{card}.{}", tools::key(id)));
		}
		let input = |key: &str| parent.raw_input.as_ref().and_then(|i| i.get(key));
		if input("receiverThreadIds").is_none() && input("agentThreadId").is_none() {
			return Some(format!("{card}.{}/agent.{}", parent.id, tools::key(id)));
		}
		let legacy = input("agentThreadId")
			.and_then(serde_json::Value::as_str)
			.filter(|t| !t.is_empty());
		let threads: Vec<&str> = match legacy {
			Some(thread) => vec![thread],
			None => input("receiverThreadIds")
				.and_then(serde_json::Value::as_array)
				.map_or_default(|ids| ids.iter().filter_map(serde_json::Value::as_str).collect()),
		};
		return Some(match threads[..] {
			[thread] => format!("{card}.{}/{thread}.{}", parent.id, tools::key(id)),
			_ => format!("{card}.{}", tools::key(id)),
		});
	}
	transcript.items().iter().find_map(|item| {
		let Entry::Turn(turn) = &item.entry else {
			return None;
		};
		let mut i = 0;
		while i < turn.blocks.len() {
			let run = read_run(&turn.blocks[i..]);
			if run.len() > 1 {
				if run.iter().any(|t| t.id == id) {
					return Some(format!("main.e{}.{}", item.id, tools::key(&run[0].id)));
				}
				i += run.len();
				continue;
			}
			if matches!(&turn.blocks[i], Block::Tool(t) if t.id == id) {
				return Some(format!("main.e{}.{}", item.id, tools::key(id)));
			}
			i += 1;
		}
		None
	})
}

/// The file reads `blocks` starts with (omp's read group draws a run of two
/// or more as one card).
fn read_run(blocks: &[Block]) -> Vec<&Tool> {
	blocks
		.iter()
		.map_while(|b| match b {
			Block::Tool(tool) if tool.groups_as_read() => Some(&**tool),
			_ => None,
		})
		.collect()
}

/// The node of entry `index` (`item`), keyed `key` (its id is `main.<key>`).
pub fn entry(
	transcript: &Transcript,
	index: usize,
	item: &Item,
	key: &str,
	cx: &Context<'_>,
) -> Node<Msg> {
	match &item.entry {
		Entry::Welcome => super::welcome::node(key, cx),
		Entry::User(user) => {
			let edit = cx.rewind || transcript.first_prompt() == Some(index);
			user_node(user, index, key, edit)
		},
		Entry::Turn(turn) => turn_node(transcript, turn, item.id, key, cx),
		Entry::Notice { tone, text, href } => {
			let mut span = Span::new(text.as_str());
			if let Some(href) = href {
				span = span.href(href.as_str());
			}
			notice_row(*tone, span).key(key).into()
		},
		Entry::Error { title, code, message, actions } => {
			error_card(key, &format!("main.{key}"), title, code.as_deref(), message, actions, cx.name)
		},
		Entry::Setup { name, step, output, state } => setup_card(key, name, step, output, *state),
	}
}

/// A prompt's card; `edit` offers Edit (rewinding to it) beside Copy.
fn user_node(user: &User, index: usize, key: &str, edit: bool) -> Node<Msg> {
	// The hover footer: `⧉ ✎ · 09:45 PM`, Copy and Edit then the time sent.
	let mut tools = ui::row()
		.key("tools")
		.role("omp.user.tools")
		.gap("xs")
		.align("center")
		.child(
			ui::icon("copy")
				.key("copy")
				.role("omp.user.tool")
				.title(stencil_i18n::tr!("view_transcript.copy_message").into_owned())
				.aria(stencil_i18n::tr!("view_transcript.copy_message").into_owned())
				.actions(Actions::new().click("copy-message"))
				.on_click(Msg::Transcript(Action::Copy(index))),
		);
	if edit {
		tools = tools.child(
			ui::icon("pencil")
				.key("edit")
				.role("omp.user.tool")
				.title(stencil_i18n::tr!("view_transcript.edit_message").into_owned())
				.aria(stencil_i18n::tr!("view_transcript.edit_message").into_owned())
				.actions(Actions::new().click("edit-message"))
				.on_click(Msg::Transcript(Action::Edit(index))),
		);
	}
	if let Ok(at) = Timestamp::from_millisecond(i64::try_from(user.at).unwrap_or(i64::MAX))
		&& user.at > 0
	{
		let at = at.to_zoned(TimeZone::system());
		tools = tools.child(ui::text("·").key("dot")).child(
			ui::text(Span::new(at.strftime("%I:%M %p").to_string()).style("dim"))
				.key("time")
				.role("omp.user.time")
				.title(at.strftime("%-m/%-d/%Y, %-I:%M:%S %p").to_string()),
		);
	}
	let mut card = ui::card()
		.key(key)
		.role("omp.user")
		.tone("user")
		.child(tools)
		.child(ui::md(user.text.as_str()).key("body"));
	if !user.blobs.is_empty() {
		card = card.child(
			ui::row()
				.key("thumbs")
				.role("omp.user.images")
				.gap("xs")
				.wrap(true)
				.children(user.blobs.iter().enumerate().map(|(i, blob)| {
					ui::image()
						.key(format!("i{i}"))
						.role("omp.user.image")
						.blob(blob.as_str())
				})),
		);
	}
	// Images that are only counted (a live prompt's, a failed upload).
	let counted = user.images.saturating_sub(user.blobs.len());
	if counted > 0 {
		card = card.child(
			ui::badge(stencil_i18n::tr!("view_transcript.images", count = counted)).key("images"),
		);
	}
	if !user.attachments.is_empty() {
		card = card.child(
			ui::row()
				.key("attachments")
				.role("omp.user.attachments")
				.gap("sm")
				.wrap(true)
				.children(
					user
						.attachments
						.iter()
						.enumerate()
						.map(|(i, a)| attachment(a, format!("a{i}"))),
				),
		);
	}
	card.into()
}

/// An assistant turn, entry id `entry`.
fn turn_node(
	transcript: &Transcript,
	turn: &Turn,
	entry: u64,
	key: &str,
	cx: &Context<'_>,
) -> Node<Msg> {
	let live = turn.status == TurnStatus::Live;
	let id = format!("main.{key}");
	let last_text = turn
		.blocks
		.iter()
		.rposition(|b| matches!(b, Block::Text(..)));
	let tcx = tools::Cx { view: cx, transcript };
	let mut children = Vec::with_capacity(turn.blocks.len() + 4);
	if let Some(source) = &turn.source {
		children.push(
			ui::row()
				.key("source")
				.role("omp.turn.source")
				.gap("xs")
				.align("center")
				.title(stencil_i18n::tr!("view_transcript.started_by_the_agent").into_owned())
				.child(ui::icon("info").key("icon"))
				.child(ui::text(Span::new(source.as_str()).style("muted")).key("label"))
				.into(),
		);
	}
	let mut i = 0;
	while i < turn.blocks.len() {
		let at = i;
		let block = &turn.blocks[i];
		let block_key = format!("b{i}");
		// A run of file reads draws as one group (omp's read group).
		let run = read_run(&turn.blocks[i..]);
		if run.len() > 1 {
			i += run.len();
			children.push(tools::reads(&run, &tcx));
			continue;
		}
		i += 1;
		let node: Node<Msg> = match block {
			Block::Text(text, _) => {
				let mut md = ui::md(text.as_str()).key(block_key);
				if live && last_text == Some(at) {
					md = md.stream(true);
				}
				md.into()
			},
			Block::Thinking(t) => thinking(t, live, &format!("{id}.{block_key}"), &block_key, cx),
			Block::Tool(tool) => tools::node(tool, &tcx),
			Block::Plan(entries) => {
				tools::plan(entries, entry, live, transcript.fold(&format!("plan-{entry}")))
			},
			Block::PlanDoc(doc) if doc.removed => continue,
			Block::PlanDoc(doc) => {
				tools::plan_doc(doc, live, transcript.fold(&format!("{}/plan", doc.id)))
			},
			Block::Image(blob) => ui::image().key(block_key).blob(blob.as_str()).into(),
			Block::Notice(n) => notice(n, &format!("{id}.{block_key}"), &block_key),
			Block::Compaction(c) => compaction(transcript, c, &id, cx),
			Block::Attachment(a) => attachment(a, block_key),
		};
		children.push(node);
	}
	match turn.status {
		TurnStatus::Error => {
			let (code, message) = turn
				.error
				.as_ref()
				.map_or_default(|e| (Some(e.code.to_string()), e.message.as_str()));
			children.push(error_card(
				"error",
				&format!("{id}.error"),
				&stencil_i18n::tr!("view_transcript.request_failed"),
				code.as_deref(),
				message,
				&[],
				cx.name,
			));
		},
		TurnStatus::Interrupted => children.push(
			ui::text(
				Span::new(stencil_i18n::tr!("view_transcript.interrupted").into_owned()).style("error"),
			)
			.key("abort")
			.role("omp.assistant.abort")
			.wrap("word")
			.into(),
		),
		TurnStatus::Live | TurnStatus::Done => {},
	}
	if let Some(warning) = &turn.warning {
		children.push(
			notice_row(Tone::Warning, Span::new(warning.as_str()))
				.key("warning")
				.into(),
		);
	}
	if !live && let Some(usage) = usage(turn) {
		children.push(usage);
	}
	if let Some(line) = turn.status_line.as_deref().filter(|l| !l.trim().is_empty()) {
		children.push(
			ui::text(Span::new(line).style("muted"))
				.key("status")
				.role("omp.turn.status")
				.wrap("word")
				.into(),
		);
	}
	ui::col()
		.key(key)
		.role("omp.assistant")
		.children(children)
		.into()
}

/// A thought: `omp.thinking.live` while it streams, else a folded
/// `omp.thinking` carrying `took` (Tern chains consecutive thoughts by it).
fn thinking(t: &Thinking, live: bool, id: &str, key: &str, cx: &Context<'_>) -> Node<Msg> {
	let head = format!("{id}.head");
	match t.took {
		None if live => ui::section()
			.key(key)
			.role("omp.thinking.live")
			.collapsible(true)
			.collapsed(false)
			.head(head)
			.child(
				ui::row()
					.key("head")
					.gap("sm")
					.child(
						ui::spinner()
							.key("spin")
							.role("omp.thinking.spin")
							.style("starburst"),
					)
					.child(
						ui::text(
							Span::new(stencil_i18n::tr!("view_transcript.thinking").into_owned())
								.style("muted"),
						)
						.key("label"),
					)
					.child(
						ui::elapsed()
							.key("age")
							.format("short")
							.age(i64::try_from(cx.now.saturating_sub(t.started)).unwrap_or(i64::MAX)),
					),
			)
			.child(ui::md(t.text.as_str()).key("body").stream(true))
			.into(),
		took => {
			let took = took.unwrap_or(0);
			let label = if took >= 1000 {
				stencil_i18n::tr!("view_transcript.thought_for", duration = duration(took))
			} else {
				stencil_i18n::tr!("view_transcript.thought").into_owned()
			};
			let mut section = ui::section()
				.key(key)
				.role("omp.thinking")
				.collapsible(true)
				.collapsed(true)
				.head(head)
				.child(ui::text(Span::new(label).style("muted")).key("head"))
				.child(ui::md(t.text.as_str()).key("body"));
			if took > 0 {
				section = section.prop("took", took);
			}
			section.into()
		},
	}
}

/// An inline notice row as omp draws its warnings, errors and status lines
/// (`omp.notice.<tone>`): the tone's icon beside the wrapped message. The
/// icon takes the tone's color unless it is info; a warning's or error's
/// icon is named for screen readers, the word a terminal would lead with.
fn notice_row(tone: Tone, message: Span) -> ui::Row<Msg> {
	let name = tone.name();
	let mut icon = ui::icon(name).key("icon");
	if tone != Tone::Info {
		icon = icon.tone(name);
	}
	match tone {
		Tone::Warning => icon = icon.aria(stencil_i18n::tr!("view_transcript.warning").into_owned()),
		Tone::Error => icon = icon.aria(stencil_i18n::tr!("view_transcript.error").into_owned()),
		Tone::Info | Tone::Success => {},
	}
	ui::row()
		.role(format!("omp.notice.{name}"))
		.tone(name)
		.gap("sm")
		.align("start")
		.child(icon)
		.child(
			ui::text(message)
				.key("text")
				.wrap("word")
				.grow(1.0)
				.shrink(1.0),
		)
}

/// An agent notice: omp's inline notice (`omp.notice.agent` in its tone),
/// the tone icon and title, the description under them as muted body text.
/// A warning or error colors its icon and title in its tone (omp's TTSR
/// head: `Rule applied: ` in `warning`); an info notice stays quiet.
fn notice(n: &Notice, id: &str, key: &str) -> Node<Msg> {
	let tone = n.tone.name();
	let loud = matches!(n.tone, Tone::Warning | Tone::Error);
	let mut icon = ui::icon(tone).key("icon");
	let title = if loud {
		icon = icon.tone(tone);
		Span::new(n.title.as_str()).style(tone)
	} else {
		Span::new(n.title.as_str())
	};
	let mut section = ui::section()
		.key(key)
		.role("omp.notice.agent")
		.tone(tone)
		.head(format!("{id}.head"))
		.child(
			ui::row()
				.key("head")
				.gap("sm")
				.align("center")
				.child(icon)
				.child(ui::text(title).key("title").truncate("end")),
		);
	if let Some(description) = &n.description {
		section = section.child(ui::md(description.trim()).key("body").tone("muted"));
	}
	section.into()
}

/// A context compaction (omp's `omp.compaction` divider), keyed by its fold
/// key `<compactionId>/compaction`: a spinner while it runs, the summary
/// streaming open under it once text arrives; once done a folded section
/// holding the summary; without a summary no fold and no body; failed in
/// the error tone with the reason; cancelled muted.
fn compaction(transcript: &Transcript, c: &Compaction, id: &str, cx: &Context<'_>) -> Node<Msg> {
	let key = format!("{}/compaction", c.id);
	let mut head = ui::row().key("head").gap("sm").align("center");
	let label = match c.status {
		CompactionStatus::Running => {
			head = head.child(ui::spinner().key("spin").style("starburst"));
			Span::new(stencil_i18n::tr!("view_transcript.compacting_context").into_owned())
				.style("muted")
		},
		CompactionStatus::Done => {
			Span::new(stencil_i18n::tr!("view_transcript.compacted").into_owned()).style("muted")
		},
		CompactionStatus::Failed => {
			Span::new(stencil_i18n::tr!("view_transcript.compaction_failed").into_owned())
				.style("error")
		},
		CompactionStatus::Cancelled => {
			Span::new(stencil_i18n::tr!("view_transcript.compaction_cancelled").into_owned())
				.style("muted")
		},
	};
	head = head.child(ui::text(label).key("label"));
	if c.status == CompactionStatus::Running {
		head = head.child(
			ui::elapsed()
				.key("age")
				.format("short")
				.age(i64::try_from(cx.now.saturating_sub(c.started)).unwrap_or(i64::MAX)),
		);
	}
	let mut section = ui::section()
		.key(key.as_str())
		.role("omp.compaction")
		.head(format!("{id}.{key}.head"))
		.child(head);
	let summary = c.summary.trim();
	match c.status {
		CompactionStatus::Running | CompactionStatus::Done if !summary.is_empty() => {
			let running = c.status == CompactionStatus::Running;
			let mut md = ui::md(summary).key("summary");
			if running {
				md = md.stream(true);
			}
			section = section
				.collapsible(true)
				.collapsed(transcript.fold(&key).unwrap_or(!running))
				.on_toggle(move |collapsed| {
					Msg::Transcript(Action::Toggle { key: key.clone(), collapsed })
				})
				.child(
					ui::text(
						Span::new(
							stencil_i18n::tr!("view_transcript.summary_of_the_earlier_conversation")
								.into_owned(),
						)
						.style("muted"),
					)
					.key("caption")
					.role("omp.compaction.caption"),
				)
				.child(md);
		},
		CompactionStatus::Failed => {
			section = section.tone("error");
			if let Some(error) = c.error.as_deref().filter(|e| !e.trim().is_empty()) {
				section = section.child(
					ui::text(Span::new(error).style("error"))
						.key("error")
						.wrap("word"),
				);
			}
		},
		_ => {},
	}
	section.into()
}

/// The turn's footer: duration and tokens (and cost when it moved); its
/// title adds cached tokens and, for two or more models, each model's
/// tokens (`PromptResponse._meta.quota`).
fn usage(turn: &Turn) -> Option<Node<Msg>> {
	let tokens = turn.usage?;
	let ms = turn.took.unwrap_or(0);
	let cost = turn
		.cost
		.as_ref()
		.map_or_default(|c| format!(" · {}", money(c)));
	let cached = turn
		.quota
		.as_ref()
		.filter(|q| q.cached > 0)
		.map_or_default(|q| {
			stencil_i18n::tr!("view_transcript.cached_tokens", count = grouped(q.cached))
		});
	let mut title = stencil_i18n::tr!(
		"view_transcript.token_title",
		duration = duration(ms),
		count = grouped(tokens.total),
		input = grouped(tokens.input),
		cached = cached.as_str(),
		output = grouped(tokens.output),
		cost = cost.as_str(),
	);
	if let Some(quota) = turn.quota.as_ref().filter(|q| q.models.len() > 1) {
		for model in &quota.models {
			title.push_str(&stencil_i18n::tr!(
				"view_transcript.model_tokens",
				model = model.model.as_str(),
				count = grouped(model.total),
			));
		}
	}
	Some(
		ui::row()
			.key("usage")
			.role("omp.turn.usage")
			.gap("xs")
			.align("center")
			.title(title)
			.child(ui::icon("time").key("icon"))
			.child(
				ui::text(stencil_i18n::tr!(
					"view_transcript.turn_tokens",
					duration = duration(ms),
					count = compact(tokens.total),
					cost = cost.as_str(),
				))
				.key("text"),
			)
			.into(),
	)
}

/// An `omp.error` card (node id `id`): title with a code badge, the
/// message, buttons.
fn error_card(
	key: &str,
	id: &str,
	title: &str,
	code: Option<&str>,
	message: &str,
	actions: &[CardAction],
	name: &str,
) -> Node<Msg> {
	let mut head = ui::row()
		.key("head")
		.gap("sm")
		.child(ui::text(Span::new(title).style("error strong")).key("title"));
	if let Some(code) = code {
		head = head.child(
			ui::badge(code)
				.key("code")
				.role("omp.error.code")
				.tone("error"),
		);
	}
	let mut card = ui::card()
		.key(key)
		.role("omp.error")
		.tone("error")
		.head(format!("{id}.head"))
		.child(head);
	if !message.is_empty() {
		card = card.child(
			ui::text(Span::new(message).style(""))
				.key("message")
				.role("omp.error.message")
				.wrap("word"),
		);
	}
	if !actions.is_empty() {
		card = card.child(buttons(actions, name));
	}
	card.into()
}

/// A row of card buttons (`omp.actions` of `omp.btn`s), keyed `actions`;
/// `name` (the agent's) goes into their labels.
fn buttons(actions: &[CardAction], name: &str) -> Node<Msg> {
	ui::row()
		.key("actions")
		.role("omp.actions")
		.gap("sm")
		.children(actions.iter().map(|&a| {
			ui::row()
				.key(a.key())
				.role("omp.btn")
				.gap("xs")
				.align("center")
				.actions(Actions::new().click(a.key()))
				.on_click(Msg::Transcript(Action::Card(a)))
				.child(ui::text(a.label(name)).key("label"))
		}))
		.into()
}

/// The adapter install card: a spinner and the step while it runs, the
/// installer's output under it.
fn setup_card(
	key: &str,
	name: &str,
	step: &str,
	output: &[String],
	state: SetupState,
) -> Node<Msg> {
	let running = state == SetupState::Running;
	let mut card = ui::card()
		.key(key)
		.role("omp.custom")
		.head(
			Span::new(stencil_i18n::tr!("view_transcript.setting_up", agent = name)).style("strong"),
		)
		.status(match state {
			SetupState::Running => "running",
			SetupState::Done => "done",
			SetupState::Failed => "error",
		});
	if state == SetupState::Failed {
		card = card.tone("error");
	}
	if running || !step.is_empty() {
		let mut row = ui::row().key("step").gap("sm").align("center");
		if running {
			row = row.child(ui::spinner().key("spin").style("starburst"));
		}
		card = card.child(row.child(ui::text(Span::new(step).style("muted")).key("text")));
	}
	if !output.is_empty() {
		card = card.child(ui::ansi(output.join("\n")).key("out").follow(running));
	}
	card.into()
}
