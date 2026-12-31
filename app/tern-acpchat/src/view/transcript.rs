//! Transcript entries as blocks of the `main` region, in the roles Tern's
//! chat styles are written against and laid out as omp lays out its turns:
//! `omp.user` cards; a turn's `omp.assistant` replies holding its
//! `omp.thinking` sections and streamed `md`, with its `tool` nodes, plan
//! documents (`plan_update`), agent notices (`omp.notice.agent`) and
//! compactions (`omp.compaction`) as blocks of their own between them (Tern's
//! work fold folds the calls and thought-only replies among `main`'s blocks);
//! the finished turn's `omp.turn.usage` footer, notice rows
//! (`omp.notice.<tone>`, a turn's warning among them) and `omp.error` cards
//! with `omp.btn` buttons in its last reply; the `omp.custom` setup card.

use jiff::{Timestamp, tz::TimeZone};
use serde_json::json;
use stencil_acp::RpcError;
use stencil_filetype::{Class, FileType};
use tern_sdk::ui::{self, Actions, MenuItem, Node, Span};

use super::{Action, Context, attachment, compact, dock, duration, grouped, money, tools};
use crate::{
	composer::{Folded, image_label, image_labels},
	model::{
		Attachment, Block, CardAction, Compaction, CompactionStatus, Divider, Entry, Notice,
		PlanBody, Receipt, Retry, SetupState, Tokens, Tone, Tool, ToolStatus, Try, Turn, TurnStatus,
		User,
	},
	msg::Msg,
	transcript::{Item, Transcript, local_path},
};

/// The node id of call `id`'s card (for `Session::reveal`), when it is on
/// screen. A turn's call is a block of `main`, `main.tool:<toolCallId>`
/// (call ids are unique in a session); a run of reads draws as one card
/// keyed by its first read; a subagent's call sits in its parent's
/// agent node (`<parent>/agent`), which for the thread of a Codex collab
/// call or an agent of a workflow is all there is of its card, a child of any
/// other call (fast-agent's `parentToolCallId`) directly in its parent's card.
/// A call nested past `MAX_NESTING` sits in the innermost card that nests.
/// `None` for an unknown call.
pub fn tool_node(transcript: &Transcript, id: &str) -> Option<String> {
	let path = transcript.card_path(id);
	let mut node = block_node(transcript, &path.first()?.id)?;
	// Whether `node` is an agent's own, with no card around it.
	let mut bare = false;
	for [parent, call] in path.array_windows() {
		let task = parent.name == "task";
		let listed = task && parent.lists_agents();
		node.push('.');
		if listed {
			node.push_str(&call.id);
			node.push_str("/agent");
		} else {
			// Calls other than an agent's draw their children after their own
			// body.
			if task && !bare {
				node.push_str(&parent.id);
				node.push_str("/agent.");
			}
			node.push_str(&tools::key(&call.id));
		}
		bare = listed;
	}
	Some(node)
}

/// The node id of the block drawing top-level call `id`.
fn block_node(transcript: &Transcript, id: &str) -> Option<String> {
	transcript.items().iter().find_map(|item| {
		let Entry::Turn(turn) = &item.entry else {
			return None;
		};
		let mut i = 0;
		while i < turn.blocks.len() {
			let run = read_run(&turn.blocks[i..]);
			if run.len() > 1 {
				if run.iter().any(|t| t.id == id) {
					return Some(format!("main.{}", tools::key(&run[0].id)));
				}
				i += run.len();
				continue;
			}
			if matches!(&turn.blocks[i], Block::Tool(t) if t.id == id) {
				return Some(format!("main.{}", tools::key(id)));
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

/// The `main` blocks of entry `index` (`item`): one keyed `key` (its id is
/// `main.<key>`), or a turn's ([`turn`]). On the rewind `page` prompts and
/// answers carry no actions.
pub fn entry(
	transcript: &Transcript,
	index: usize,
	item: &Item,
	key: &str,
	cx: &Context<'_>,
	page: bool,
	assignments: impl Iterator<Item = (usize, Node<Msg>)>,
) -> Vec<Node<Msg>> {
	let node = match &item.entry {
		Entry::Turn(turn) => {
			let menu = (!page && turn.status != TurnStatus::Live).then_some(index);
			return self::turn(transcript, turn, item.id, key, cx, menu, assignments);
		},
		// Keep the wake receipt for the window's delivery ledger, even on replay.
		Entry::User(user) if let Some(receipt) = tern_mentions::wake(&user.text) => {
			let receipt = ui::card()
				.key(key)
				.role("omp.user")
				.hidden(true)
				.child(ui::text(format!("[tern wake {receipt}]")).key("receipt"))
				.into();
			return assignments
				.map(|(_, node)| node)
				.chain([receipt, news_line(&user.text, key)])
				.collect();
		},
		Entry::User(user) if page => user_card(user, key, None, cx).into(),
		Entry::Divider(divider) => divider_line(*divider, key, page),
		Entry::Welcome => super::welcome::node(key, cx),
		Entry::Aside(aside) => super::note::node(aside, item.id, key),
		Entry::News(None) => return assignments.map(|(_, node)| node).collect(),
		Entry::News(Some(notes)) => super::news::node(transcript, notes, item.id, key),
		Entry::User(user) => user_node(user, index, key, cx),
		// In a column of its own: the user's work, which the agent's never
		// folds.
		Entry::Shell(tool) => ui::col()
			.key(key)
			.child(tools::node(tool, &tools::Cx::new(cx, transcript, &transcript.folds)))
			.into(),
		Entry::Notice { tone, text, href } => {
			let mut span = Span::new(text.as_str());
			if let Some(href) = href {
				span = span.href(href.as_str());
			}
			let mut row = notice_row(*tone, span).key(key);
			// Written once the turn ended, it is no part of its work, which
			// would fold it out of sight.
			let ended = transcript.items()[..index]
				.iter()
				.rev()
				.find_map(|item| match &item.entry {
					Entry::Turn(turn) => Some(turn.took.is_some()),
					_ => None,
				});
			if ended == Some(true) {
				row = row.prop("chatPart", "none");
			}
			row.into()
		},
		Entry::Error { title, code, message, actions } => error_card(
			key,
			&format!("main.{key}"),
			title,
			code.as_deref(),
			message,
			actions,
			cx.name,
			Action::Card,
		),
		Entry::Receipt(r) => receipt(transcript, r, key),
		Entry::Setup { name, step, output, state } => setup_card(key, name, step, output, *state),
	};
	assignments
		.map(|(_, node)| node)
		.chain(std::iter::once(node))
		.collect()
}

/// Why the agent works though nobody wrote: the agents it started that the
/// wake `text` tells of, each a link to its chat.
fn news_line(text: &str, key: &str) -> Node<Msg> {
	let label = stencil_i18n::tr!("view_transcript.agents_reported").into_owned();
	let mut spans = vec![Span::new(label).style("muted")];
	for (i, (title, id)) in tern_mentions::news(text).into_iter().enumerate() {
		spans.push(Span::new(if i == 0 { " " } else { " · " }).style("muted"));
		spans.push(Span::new(title).href(format!("tern://chat/{id}")));
	}
	notice_row(Tone::Info, spans)
		.key(format!("{key}-news"))
		// It stands before the turn it starts, and is no part of the last one's
		// work, which would fold it out of sight.
		.prop("chatPart", "none")
		.into()
}

/// The line where the conversation was cut, as omp draws one where it
/// branched (`omp.branch`): what happened there, and Undo while a rewind can
/// be undone.
fn divider_line(divider: Divider, key: &str, page: bool) -> Node<Msg> {
	let (icon, label, undo) = match divider {
		Divider::Rewound { turns: 0, undo } => {
			("rewind", stencil_i18n::tr!("view_transcript.rewound").into_owned(), undo)
		},
		Divider::Rewound { turns, undo } => {
			("rewind", stencil_i18n::tr!("view_transcript.rewound_turns", count = turns), undo)
		},
		Divider::Branched => {
			("branch", stencil_i18n::tr!("view_transcript.branched").into_owned(), false)
		},
	};
	let mut head = ui::row()
		.key("head")
		.gap("sm")
		.align("center")
		.child(ui::icon(icon).key("icon"))
		.child(ui::text(Span::new(label).style("muted")).key("label"));
	if undo && !page {
		head = head.child(
			ui::text(
				Span::new(stencil_i18n::tr!("view_transcript.undo").into_owned()).style("accent"),
			)
			.key("undo")
			.actions(Actions::new().click("undo-rewind"))
			.on_click(Msg::Transcript(Action::UndoRewind)),
		);
	}
	ui::section()
		.key(key)
		.role("omp.branch")
		.head(format!("main.{key}.head"))
		.child(head)
		.into()
}

/// What a right click or a long press on the prompt or answer of entry
/// `index` offers, as omp lists it: `copy` leads with its own act and label,
/// a prompt can be edited too.
fn turn_menu(copy: (&str, String), edit: bool) -> Actions {
	let mut actions = Actions::new().hold(MenuItem::new(copy.0, copy.1).icon("copy"));
	if edit {
		actions = actions.hold(
			MenuItem::new(
				"edit-turn",
				stencil_i18n::tr!("view_transcript.edit_and_resend").into_owned(),
			)
			.icon("edit")
			.detail(stencil_i18n::tr!("view_transcript.to_composer").into_owned()),
		);
	}
	actions
		.hold(
			MenuItem::new("retry-turn", stencil_i18n::tr!("view_transcript.retry_turn").into_owned())
				.icon("refresh"),
		)
		.hold(
			MenuItem::new(
				"rewind-turn",
				stencil_i18n::tr!("view_transcript.rewind_to_here").into_owned(),
			)
			.icon("rewind"),
		)
		.hold(
			MenuItem::new(
				"fork-turn",
				stencil_i18n::tr!("view_transcript.fork_from_here").into_owned(),
			)
			.icon("branch")
			.detail(stencil_i18n::tr!("view_transcript.new_pane").into_owned()),
		)
}

/// A prompt's card offers Edit (rewinding to it), Retry (sending it again
/// from there) and Fork (a copy of the chat until there) beside Copy.
fn user_node(user: &User, index: usize, key: &str, cx: &Context<'_>) -> Node<Msg> {
	// The hover footer: `⧉ ✎ ↻ ⑂ · 09:45 PM`, Copy, Edit, Retry and Fork then
	// the time sent.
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
		)
		.child(
			ui::icon("pencil")
				.key("edit")
				.role("omp.user.tool")
				.title(stencil_i18n::tr!("view_transcript.edit_message").into_owned())
				.aria(stencil_i18n::tr!("view_transcript.edit_message").into_owned())
				.actions(Actions::new().click("edit-message"))
				.on_click(Msg::Transcript(Action::Edit(index))),
		)
		.child(
			ui::icon("refresh")
				.key("retry")
				.role("omp.user.tool")
				.title(stencil_i18n::tr!("view_transcript.retry_turn").into_owned())
				.aria(stencil_i18n::tr!("view_transcript.retry_turn").into_owned())
				.actions(Actions::new().click("retry-turn"))
				.on_click(Msg::Transcript(Action::Retry(index))),
		)
		.child(
			ui::icon("branch")
				.key("fork")
				.role("omp.user.tool")
				.title(stencil_i18n::tr!("view_transcript.fork_from_here").into_owned())
				.aria(stencil_i18n::tr!("view_transcript.fork_from_here").into_owned())
				.actions(Actions::new().click("fork-turn"))
				.on_click(Msg::Transcript(Action::Fork(index))),
		);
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
	let copy = stencil_i18n::tr!("view_transcript.copy_message").into_owned();
	user_card(user, key, Some(tools), cx)
		.actions(turn_menu(("copy-message", copy), true))
		.on_action("copy-message", Msg::Transcript(Action::Copy(index)))
		.on_action("edit-turn", Msg::Transcript(Action::Edit(index)))
		.on_action("retry-turn", Msg::Transcript(Action::Retry(index)))
		.on_action("rewind-turn", Msg::Transcript(Action::Rewind(index)))
		.on_action("fork-turn", Msg::Transcript(Action::Fork(index)))
		.into()
}

/// A prompt's card: its hover `tools`, the text, pictures and files.
fn user_card(
	user: &User,
	key: &str,
	tools: Option<ui::Row<Msg>>,
	cx: &Context<'_>,
) -> ui::Card<Msg> {
	let mut card = ui::card()
		.key(key)
		.role("omp.user")
		.tone("user")
		.children(tools)
		.child(body(user));
	if user.steer {
		card = card.prop("steer", true);
	}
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
						.prop("alt", format!("#{}", i + 1))
						.blob(blob.as_str())
				})),
		);
	}
	// Images that are only counted (a typed path's, a failed upload).
	let counted = user.images.saturating_sub(user.blobs.len());
	if counted > 0 {
		card = card.child(
			ui::badge(stencil_i18n::tr!("view_transcript.images", count = counted)).key("images"),
		);
	}
	let (played, files): (Vec<_>, Vec<_>) = user
		.attachments
		.iter()
		.enumerate()
		.partition(|(_, a)| cx.media && player(a).is_some());
	if !played.is_empty() {
		card = card.child(
			ui::row()
				.key("media")
				.role("omp.user.images")
				.gap("sm")
				.wrap(true)
				.children(played.iter().filter_map(|(i, a)| {
					let (path, role) = player(a)?;
					Some(ui::media(path).key(format!("m{i}")).role(role))
				})),
		);
	}
	if !files.is_empty() {
		card = card.child(
			ui::row()
				.key("attachments")
				.role("omp.user.attachments")
				.gap("sm")
				.wrap(true)
				.children(
					files
						.into_iter()
						.map(|(i, a)| attachment(a, format!("a{i}"))),
				),
		);
	}
	card
}

/// Inline images and folded pastes keep their places in the draft. Only
/// images without a label, such as older attachments, get a prefix.
fn body(user: &User) -> ui::Md<Msg> {
	let (draft, instructions) = tern_mentions::split(&user.text);
	let mut marks = Vec::new();
	if let Some(instructions) = instructions {
		for name in tern_mentions::delegated(draft, instructions) {
			marks.push(json!({"t": name, "s": "accent strong agent"}));
		}
	}
	let mut text = String::new();
	let placed = image_labels(draft)
		.map(|(_, number)| number)
		.collect::<Vec<_>>();
	for n in 1..=user.blobs.len() {
		let label = image_label(n);
		if !placed.contains(&n) {
			if !text.is_empty() {
				text.push(' ');
			}
			text.push_str(&label);
		}
		marks.push(json!({"t": label, "s": "accent strong"}));
	}
	if !text.is_empty() && !draft.is_empty() {
		// Text that opens a list, a heading or a fence keeps its line.
		let inline = draft.starts_with(char::is_alphabetic);
		text.push_str(if inline { " " } else { "\n\n" });
	}
	let mut rest = draft;
	for (i, paste) in user.pastes.iter().enumerate() {
		let Some(at) = rest.find(paste.trim()) else {
			continue;
		};
		let label = Folded::label_of(i + 1);
		text.push_str(&rest[..at]);
		text.push_str(&label);
		rest = &rest[at + paste.trim().len()..];
		marks.push(json!({"t": label, "s": "accent strong", "expansion": paste}));
	}
	text.push_str(rest);
	let md = ui::md(text).key("body");
	if marks.is_empty() {
		md
	} else {
		md.prop("marks", marks)
	}
}

/// The local file and the role a sent recording or video plays with; `None`
/// for other files and one that is gone.
fn player(a: &Attachment) -> Option<(String, &'static str)> {
	let kind = FileType::from_mime(a.mime.as_deref()?)?;
	let role = match kind.class() {
		Class::Audio => "omp.user.audio",
		Class::Video => "omp.user.video",
		_ => return None,
	};
	let path = local_path(&a.uri)?;
	std::path::Path::new(&path)
		.is_file()
		.then_some((path, role))
}

/// Assistant turn `turn` (entry id `entry`, keyed `key`) as omp lays out its
/// turns in `main`: replies (`omp.assistant`: thoughts, text, pictures,
/// attachments), each call, plan, notice and compaction a block of its own
/// between them, so the work fold folds the calls and thought-only replies.
/// The turn opens with a reply, empty when a call comes first (the calls
/// after a reply are its tools to `cx.agents`); its last reply, a new one
/// after trailing calls, closes it with its error or abort, warning, the
/// ended turn's footer (which ends its work for the fold) and status line. A
/// reply is keyed `<key>-<index of its first block>`, the turn's source row
/// `<key>-source`, a notice `<key>-n<its block index>`. Replies that say
/// something carry the turn's menu, as entry `menu`'s.
fn turn(
	transcript: &Transcript,
	turn: &Turn,
	entry: u64,
	key: &str,
	cx: &Context<'_>,
	menu: Option<usize>,
	assignments: impl Iterator<Item = (usize, Node<Msg>)>,
) -> Vec<Node<Msg>> {
	let live = turn.status == TurnStatus::Live;
	let tcx = tools::Cx::new(cx, transcript, &transcript.folds);
	let mut out = Layout {
		turn:   key,
		blocks: Vec::with_capacity(turn.blocks.len() + 2),
		reply:  Some(Reply::new(key, 0)),
		menu:   menu.map(|index| (index, entry)),
	};
	if let Some(source) = &turn.source {
		let started = if turn.own {
			stencil_i18n::tr!("view_transcript.started_by_tern")
		} else {
			stencil_i18n::tr!("view_transcript.started_by_the_agent")
		};
		out.blocks.push(
			ui::row()
				.key(format!("{key}-source"))
				.role("omp.turn.source")
				.gap("xs")
				.align("center")
				.title(started.into_owned())
				.child(ui::icon("info").key("icon"))
				.child(ui::text(Span::new(source.as_str()).style("muted")).key("label"))
				.into(),
		);
	}
	let mut assignments = assignments.peekable();
	let mut i = 0;
	while i < turn.blocks.len() {
		let at = i;
		if assignments.peek().is_some_and(|(block, _)| *block == at) {
			// A tool-first answer needs an assistant row for cx.agents. Reuse
			// the empty opening reply at zero, before any blocks were laid out.
			if at != 0 {
				out.close();
			}
			while let Some((_, node)) = assignments.next_if(|(block, _)| *block == at) {
				out.blocks.push(node);
			}
			out.reply(at);
		}
		// A run of file reads draws as one group (omp's read group).
		let end = assignments
			.peek()
			.map_or(turn.blocks.len(), |(block, _)| *block);
		let run = read_run(&turn.blocks[i..end]);
		if run.len() > 1 {
			i += run.len();
			if !cx.hidden.tools {
				out.block(tools::reads(&run, &tcx));
			}
			continue;
		}
		i += 1;
		let block_key = format!("b{at}");
		match &turn.blocks[at] {
			Block::Text(text, _) => {
				let mut md = ui::md(text.as_str()).key(block_key);
				// Only the turn's last block is still being written.
				if live && i == turn.blocks.len() {
					md = md.stream(true);
				}
				out.reply(at).says = true;
				out.part(at, md.into());
			},
			Block::Thinking(_) if cx.hidden.thinking => {},
			Block::Tool(_) if cx.hidden.tools => {},
			Block::Thinking(t) => {
				let reply = out.reply(at);
				if reply.parts.is_empty() {
					reply.at = Some(t.started);
				}
				let id = format!("{}.{block_key}", reply.id());
				let node = thinking(&t.text, t.started, t.took, live, &id, &block_key, cx);
				out.part(at, node);
			},
			Block::Image(blob) => out.part(at, ui::image().key(block_key).blob(blob.as_str()).into()),
			Block::Attachment(a) if a.is_audio() => out.part(
				at,
				ui::row()
					.key(block_key)
					.role("omp.user.audios")
					.child(attachment(a, "audio".to_owned()))
					.into(),
			),
			Block::Attachment(a) => out.part(at, attachment(a, block_key)),
			Block::Tool(tool) => out.block(tools::node(tool, &tcx)),
			Block::Plan(entries) => {
				if !entries.is_empty() {
					out.block(tools::plan(entries, format!("plan-{entry}"), live, tcx.folds));
				}
			},
			Block::PlanDoc(doc) if doc.removed => {},
			Block::PlanDoc(doc) if matches!(&doc.body, PlanBody::Items(items) if items.is_empty()) => {
			},
			Block::PlanDoc(doc) => {
				out.block(tools::plan_doc(doc, live, tcx.folds));
			},
			Block::Notice(n) => out.block(notice(n, &format!("{key}-n{at}"))),
			Block::Compaction(c) => out.block(compaction(transcript, c, cx)),
			Block::Receipt(r) => out.block(receipt(transcript, r, &format!("{key}-r{at}"))),
			Block::Retry(r) => {
				out.block(retries(transcript, r, format!("retry-{entry}/{at}"), live));
			},
		}
	}
	for (_, node) in assignments {
		out.block(node);
	}
	let end = turn.blocks.len();
	match turn.status {
		TurnStatus::Error => {
			let used_up = turn
				.error
				.as_ref()
				.is_some_and(|e| e.code == RpcError::QUOTA_EXCEEDED);
			let title = if used_up {
				stencil_i18n::tr!("view_transcript.quota_used_up")
			} else {
				stencil_i18n::tr!("view_transcript.request_failed")
			};
			let (code, message) = turn
				.error
				.as_ref()
				.map_or_default(|e| ((!used_up).then(|| e.code.to_string()), e.message.as_str()));
			let id = format!("{}.error", out.reply(end).id());
			out.part(
				end,
				error_card(
					"error",
					&id,
					&title,
					code.as_deref(),
					message,
					if menu.is_some() {
						&[CardAction::Retry, CardAction::CopyError, CardAction::ChangeModel]
					} else {
						&[]
					},
					cx.name,
					|action| Action::Failed(action, entry),
				),
			);
		},
		TurnStatus::Interrupted => out.part(
			end,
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
	if let Some((answered, chosen)) = &turn.answered {
		let note = stencil_i18n::tr!(
			"view_transcript.answered_by",
			model = answered.as_str(),
			chosen = chosen.as_str()
		);
		out.part(
			end,
			notice_row(Tone::Warning, Span::new(note))
				.key("answered")
				.into(),
		);
	}
	if let Some(warning) = &turn.warning {
		out.part(
			end,
			notice_row(Tone::Warning, Span::new(warning.as_str()))
				.key("warning")
				.into(),
		);
	}
	// A turn ends once it took its time; a steer's segment never does.
	if turn.took.is_some() {
		out.part(end, footer(turn, entry));
	}
	if let Some(line) = turn.status_line.as_deref().filter(|l| !l.trim().is_empty()) {
		out.part(
			end,
			ui::text(Span::new(line).style("muted"))
				.key("status")
				.role("omp.turn.status")
				.wrap("word")
				.into(),
		);
	}
	out.close();
	out.blocks
}

/// A turn's `main` blocks as [`turn`] lays them out: those placed and the
/// reply still gathering parts.
struct Layout<'k> {
	/// The turn's key.
	turn:   &'k str,
	/// The blocks placed.
	blocks: Vec<Node<Msg>>,
	/// The reply parts go to.
	reply:  Option<Reply>,
	/// The turn's entry index and id, when its replies carry a menu.
	menu:   Option<(usize, u64)>,
}

impl Layout<'_> {
	/// The reply parts go to, opening one at block `at` when none is.
	fn reply(&mut self, at: usize) -> &mut Reply {
		self.reply.get_or_insert_with(|| Reply::new(self.turn, at))
	}

	/// Adds `node` to the reply, opening one at block `at` when none is.
	fn part(&mut self, at: usize, node: Node<Msg>) {
		self.reply(at).parts.push(node);
	}

	/// Places `node` as a block of its own, after the reply it closes.
	fn block(&mut self, node: Node<Msg>) {
		self.close();
		self.blocks.push(node);
	}

	/// Places the reply.
	fn close(&mut self) {
		let Some(reply) = self.reply.take() else {
			return;
		};
		let mut col = ui::col()
			.key(reply.key)
			.role("omp.assistant")
			.children(reply.parts);
		if let Some(at) = reply.at {
			col = col.prop("at", at);
		}
		if let Some((index, entry)) = self.menu.filter(|_| reply.says) {
			let copy = stencil_i18n::tr!("view_transcript.copy_reply").into_owned();
			col = col
				.actions(turn_menu(("copy-answer", copy), false))
				.on_action("copy-answer", Msg::Transcript(Action::CopyReply(entry)))
				.on_action("retry-turn", Msg::Transcript(Action::Retry(index)))
				.on_action("rewind-turn", Msg::Transcript(Action::Rewind(index)))
				.on_action("fork-turn", Msg::Transcript(Action::Fork(index)));
		}
		self.blocks.push(col.into());
	}
}

/// A reply of a turn being laid out.
struct Reply {
	/// Its key in `main`.
	key:   String,
	/// When it began (wall-clock ms), for the work fold's clock: its
	/// opening thought's start, unknown for text.
	at:    Option<u64>,
	/// Whether it holds text.
	says:  bool,
	/// Its children.
	parts: Vec<Node<Msg>>,
}

impl Reply {
	/// The reply of turn `turn` opening at block `at`.
	fn new(turn: &str, at: usize) -> Self {
		Self { key: format!("{turn}-{at}"), at: None, says: false, parts: Vec::new() }
	}

	/// Its node id.
	fn id(&self) -> String {
		format!("main.{}", self.key)
	}
}

/// A thought: `omp.thinking.live` while it streams, else a folded
/// `omp.thinking` carrying `took` (Tern chains consecutive thoughts by it).
pub(super) fn thinking(
	text: &str,
	started: u64,
	took: Option<u64>,
	live: bool,
	id: &str,
	key: &str,
	cx: &Context<'_>,
) -> Node<Msg> {
	let head = format!("{id}.head");
	match took {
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
							.age(i64::try_from(cx.now.saturating_sub(started)).unwrap_or(i64::MAX)),
					),
			)
			.child(ui::md(text).key("body").stream(true))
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
				.child(ui::md(text).key("body"));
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
fn notice_row(tone: Tone, message: impl Into<ui::Text>) -> ui::Row<Msg> {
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

/// An agent notice, a block of `main` keyed `key`: omp's inline notice
/// (`omp.notice.agent` in its tone), the tone icon and title, the
/// description under them as muted body text. A warning or error colors its
/// icon and title in its tone (omp's TTSR head: `Rule applied: ` in
/// `warning`); an info notice stays quiet.
fn notice(n: &Notice, key: &str) -> Node<Msg> {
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
		.head(format!("main.{key}.head"))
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

/// How a background subagent or command ended (omp's `omp.fleet.receipt`):
/// its glyph, name and how, how long it ran, what a subagent was asked, and
/// View, which opens a subagent's conversation or shows a command's card.
fn receipt(transcript: &Transcript, r: &Receipt, key: &str) -> Node<Msg> {
	let (glyph, status, verb) = match r.ended {
		ToolStatus::Error => ("▲", "failed", stencil_i18n::tr!("view_transcript.receipt_failed")),
		ToolStatus::Cancelled => {
			("■", "stopped", stencil_i18n::tr!("view_transcript.receipt_stopped"))
		},
		_ => ("✓", "done", stencil_i18n::tr!("view_transcript.receipt_finished")),
	};
	let tool = transcript.tool(&r.call);
	let mut meta = duration(r.took);
	if let Some(code) = tool
		.filter(|_| !r.agent)
		.and_then(|tool| tool.term.as_ref()?.exit)
		.filter(|&code| code != 0)
	{
		meta.push_str(" · ");
		meta.push_str(&stencil_i18n::tr!("view_transcript.receipt_exit", code = code));
	}
	let line = tool
		.filter(|_| r.agent)
		.and_then(|tool| tool.raw_input.as_ref()?.get("prompt")?.as_str())
		.map(crate::activity::line)
		.filter(|line| !line.is_empty() && *line != r.name);
	let mut card = ui::col()
		.key("r")
		.role("omp.fleet.receipt")
		.prop("ref", r.name.as_str())
		.prop("status", status)
		.gap("xs")
		.aria(format!("{glyph} {} {verb} · {meta}", r.name))
		.child(
			ui::row()
				.key("head")
				.role("omp.fleet.receipt.head")
				.gap("xs")
				.align("baseline")
				.child(
					ui::text(glyph)
						.key("glyph")
						.role("omp.fleet.receipt.glyph")
						.wrap("none"),
				)
				.child(
					ui::text(r.name.as_str())
						.key("name")
						.role("omp.fleet.receipt.name")
						.wrap("none"),
				)
				.child(
					ui::text(verb.into_owned())
						.key("verb")
						.role("omp.fleet.receipt.verb")
						.wrap("none"),
				)
				.child(
					ui::text(Span::new(meta).style("dim"))
						.key("meta")
						.role("omp.fleet.receipt.meta")
						.wrap("none"),
				),
		);
	if let Some(line) = line {
		card = card.child(
			ui::text(line)
				.key("line")
				.role("omp.fleet.receipt.line")
				.wrap("none"),
		);
	}
	let view = if r.agent {
		dock::Action::View(r.call.clone())
	} else {
		dock::Action::Task(r.call.clone())
	};
	ui::col()
		.key(key)
		.role("omp.status-block")
		.child(
			card.child(
				ui::row()
					.key("acts")
					.role("omp.fleet.receipt.acts")
					.gap("xs")
					.align("center")
					.child(
						ui::button(stencil_i18n::tr!("view_transcript.receipt_view").into_owned())
							.key("view")
							.prop("size", "sm")
							.on_click(Msg::Dock(view)),
					),
			),
		)
		.into()
}

/// Which retry comes, as omp's working row says it.
pub fn retry_label(retry: &Try) -> String {
	match (retry.attempt, retry.of) {
		(Some(attempt), Some(of)) => {
			stencil_i18n::tr!("view_transcript.retrying_of", attempt = attempt, of = of)
		},
		(Some(attempt), None) => {
			stencil_i18n::tr!("view_transcript.retrying_attempt", attempt = attempt)
		},
		_ => stencil_i18n::tr!("view_transcript.retrying").into_owned(),
	}
}

/// The failures the agent retried after on its own, one notice however many
/// they are: what comes next while it waits (`live`: the turn runs), else how
/// often it tried, folded over each failure and why.
fn retries(transcript: &Transcript, retry: &Retry, key: String, live: bool) -> Node<Msg> {
	let waits = live && !retry.over;
	let last = retry.tries.last();
	let label = match last {
		Some(last) if waits => retry_label(last),
		_ => stencil_i18n::tr!("view_transcript.retried", count = retry.tries.len()),
	};
	let mut icon = ui::icon("loop").key("icon");
	if waits {
		icon = icon.tone("warning");
	}
	let mut head = ui::row()
		.key("head")
		.gap("sm")
		.align("center")
		.child(icon)
		.child(
			ui::text(Span::new(label).style(if waits { "warning" } else { "muted" })).key("title"),
		);
	if let Some(last) = last.filter(|_| waits) {
		head = head.child(
			ui::text(Span::new(crate::activity::line(&last.reason)).style("muted"))
				.key("reason")
				.truncate("end"),
		);
	}
	let id = format!("main.{key}.head");
	let collapsed = transcript.fold(&key).unwrap_or(true);
	ui::section()
		.key(key.as_str())
		.role("omp.notice.agent")
		.head(id)
		.child(head)
		.collapsible(true)
		.collapsed(collapsed)
		.on_toggle(move |collapsed| Msg::Transcript(Action::Toggle { key: key.clone(), collapsed }))
		.children(retry.tries.iter().enumerate().map(|(i, one)| {
			let mut line = format!("{}  {}", one.attempt.unwrap_or(i as u32 + 1), one.reason.trim());
			if let Some(until) = one.until.filter(|&until| until > one.at) {
				line.push_str(" · ");
				line.push_str(&duration(until - one.at));
			}
			ui::text(Span::new(line).style("muted"))
				.key(format!("t{i}"))
				.wrap("word")
		}))
		.into()
}

/// What a compaction left of the context, after its label: ` · 184K → 22K
/// tokens`, or the part known, and a mark when it is still nearly full.
fn compacted(c: &Compaction) -> Vec<Span> {
	let Some(after) = c.after else {
		return Vec::new();
	};
	let after = stencil_i18n::tr!("view_transcript.tokens", count = compact(after));
	let mut spans = match c.before {
		Some(before) => vec![
			Span::new(format!(" · {}", compact(before))).style("muted"),
			Span::new(" → ").style("dim"),
			Span::new(after).style("muted"),
		],
		None => vec![Span::new(format!(" · {after}")).style("muted")],
	};
	if c.still_full() {
		spans.push(Span::new(" ⚠").style("warning"));
	}
	spans
}

/// A context compaction (omp's `omp.compaction` divider), a block of `main`
/// keyed by its fold key `<compactionId>/compaction` (compaction ids are
/// unique in a session): a spinner while it runs, the summary streaming open
/// under it once text arrives; once done a folded section holding the
/// summary; without a summary no fold and no body; failed in the error tone
/// with the reason; cancelled muted.
fn compaction(transcript: &Transcript, c: &Compaction, cx: &Context<'_>) -> Node<Msg> {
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
	let mut said = vec![label];
	if c.status == CompactionStatus::Done {
		said.extend(compacted(c));
	}
	head = head.child(ui::text(said).key("label"));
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
		.head(format!("main.{key}.head"))
		.child(head);
	let summary = c.summary.trim();
	if c.status == CompactionStatus::Done && c.still_full() {
		section = section.child(
			ui::text(
				Span::new(stencil_i18n::tr!("view_transcript.still_full").into_owned())
					.style("warning"),
			)
			.key("warning")
			.wrap("word"),
		);
	}
	match c.status {
		CompactionStatus::Running | CompactionStatus::Done if !summary.is_empty() => {
			let running = c.status == CompactionStatus::Running;
			let mut md = ui::md(summary).key("summary");
			if running {
				md = md.stream(true);
			}
			section = section
				.collapsible(true)
				.collapsed(
					transcript
						.fold(&key)
						.unwrap_or_else(|| !running && !c.still_full()),
				)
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

/// The finished turn's footer (`omp.turn.usage`, what tells the work fold
/// the turn's work is over): duration and tokens (and cost when it moved),
/// its title adding cached tokens and, for two or more models, each model's
/// tokens (`PromptResponse._meta.quota`); the duration alone when the agent
/// reported no tokens, nothing when it is unknown too (a loaded turn).
/// As omp's, it leads with Copy (`omp.turn.copy`), which a long press offers
/// too, and the visible line ends with the output rate and when the reply
/// finished; the title adds the cache and the time to first output.
fn footer(turn: &Turn, entry: u64) -> Node<Msg> {
	let row = ui::row()
		.key("usage")
		.role("omp.turn.usage")
		.gap("xs")
		.align("center");
	let ms = turn.took.unwrap_or(0);
	if ms == 0 && turn.usage.is_none() {
		return row.into();
	}
	let copy = stencil_i18n::tr!("view_transcript.copy_reply").into_owned();
	let row = row
		.child(
			ui::icon("copy")
				.key("copy")
				.role("omp.turn.copy")
				.title(copy.clone())
				.aria(copy)
				.actions(Actions::new().click("copy-answer"))
				.on_click(Msg::Transcript(Action::CopyReply(entry))),
		)
		.child(ui::text("·").key("dot"));
	let mut tail = String::new();
	let measured = || turn.usage.and_then(|t| output_rate(turn, t.output));
	if let Some(rate) = turn.rate.or_else(measured) {
		tail.push_str(&format!(" · {rate:.1} tok/s"));
	}
	if let Ok(at) = Timestamp::from_millisecond(
		i64::try_from(turn.started.saturating_add(ms)).unwrap_or(i64::MAX),
	) && turn.started > 0
	{
		let at = at.to_zoned(TimeZone::system());
		tail.push_str(" · ");
		tail.push_str(&at.strftime("%I:%M %p").to_string());
	}
	let Some(tokens) = turn.usage else {
		return row
			.child(ui::text(format!("{}{tail}", duration(ms))).key("text"))
			.into();
	};
	let cost = turn
		.cost
		.as_ref()
		.map_or_default(|c| format!(" · {}", money(c)));
	let read = tokens
		.cache_read
		.max(turn.quota.as_ref().map_or(0, |q| q.cached));
	let cached = if read > 0 {
		stencil_i18n::tr!("view_transcript.cached_tokens", count = grouped(read))
	} else {
		String::new()
	};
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
	let reasoning = tokens
		.reasoning
		.max(turn.quota.as_ref().map_or(0, |q| q.reasoning));
	if reasoning > 0 {
		title.push_str(&stencil_i18n::tr!(
			"view_transcript.reasoning_line",
			count = grouped(reasoning)
		));
	}
	if let Some(hit) = (Tokens { cache_read: read, ..tokens }).cache_hit() {
		title.push_str(&stencil_i18n::tr!(
			"view_transcript.cache_line",
			read = grouped(read),
			written = grouped(tokens.cache_write),
			hit = hit,
		));
	}
	if let Some(first) = turn.first.filter(|&f| f >= turn.started) {
		title.push_str(&stencil_i18n::tr!(
			"view_transcript.first_output",
			duration = duration(first - turn.started),
		));
	}
	let text = stencil_i18n::tr!(
		"view_transcript.turn_tokens",
		duration = duration(ms),
		count = compact(tokens.total),
		cost = cost.as_str(),
	);
	row.title(title)
		.child(ui::text(format!("{text}{tail}")).key("text"))
		.into()
}

/// Output tokens per second of generation: from the first output to the
/// end, so the wait for the model to start doesn't dilute it. `None` when
/// that took less than a second: an answer that came in one piece tells
/// nothing about it.
pub(super) fn output_rate(turn: &Turn, output: u64) -> Option<f64> {
	let end = turn.started.checked_add(turn.took?)?;
	let from = turn
		.first
		.filter(|&f| f >= turn.started)
		.unwrap_or(turn.started);
	let ms = end.checked_sub(from).filter(|&ms| ms >= 1_000)?;
	(output > 0).then(|| output as f64 * 1000.0 / ms as f64)
}

/// An `omp.error` card (node id `id`): title with a code badge, the
/// message, buttons sending what `act` makes of them.
fn error_card(
	key: &str,
	id: &str,
	title: &str,
	code: Option<&str>,
	message: &str,
	actions: &[CardAction],
	name: &str,
	act: impl Fn(CardAction) -> Action,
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
		card = card.child(buttons(actions, name, act));
	}
	card.into()
}

/// An error card's ways out (`omp.error.actions`), keyed `actions`; `name`
/// (the agent's) goes into their labels.
fn buttons(actions: &[CardAction], name: &str, act: impl Fn(CardAction) -> Action) -> Node<Msg> {
	ui::row()
		.key("actions")
		.role("omp.error.actions")
		.gap("sm")
		.children(actions.iter().map(|&a| {
			let button = ui::row()
				.key(a.key())
				.role("omp.error.action")
				.gap("xs")
				.align("center")
				.actions(Actions::new().click(a.key()))
				.on_click(Msg::Transcript(act(a)))
				.child(ui::text(a.label(name)).key("label"));
			match a.keys() {
				Some(keys) => button.child(ui::kbd([keys]).key("keys")),
				None => button,
			}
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
