//! The rewind page, as omp's (`omp.rewind`): the conversation again, the
//! place to go on from outlined under its caption (`omp.rewind.here`),
//! what goes dimmed, and the bar (`omp.rewind.bar`) that Tern shows as touch
//! controls on a phone.

use tern_sdk::ui::{self, Actions, Node, Span};

use super::{Action, Context, Main};
use crate::{
	model::{Entry, TurnStatus},
	msg::Msg,
	transcript::Transcript,
};

/// The caption's node id.
pub const HERE: &str = "main.here";

/// The glyph omp leads the page's texts with (a history arrow).
const GLYPH: &str = "";

/// A place the chat can go back to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
	/// The prompt's or answer's entry index.
	pub entry:   usize,
	/// Whether it is a prompt, which goes back to the composer; else an
	/// answer, kept.
	pub prompt:  bool,
	/// How many entries stay.
	pub keep:    usize,
	/// How many turns go.
	pub dropped: usize,
}

/// Where `transcript` can go back to, oldest first: each prompt, and each
/// answer something follows.
pub fn targets(transcript: &Transcript) -> Vec<Target> {
	let items = transcript.items();
	let mut out = Vec::new();
	let mut dropped = 0;
	// The entries from here on belong to later prompts.
	let mut keep = items.len();
	let mut answered = false;
	for (entry, item) in items.iter().enumerate().rev() {
		match &item.entry {
			Entry::User(user) if tern_mentions::wake(&user.text).is_none() => {
				dropped += 1;
				out.push(Target { entry, prompt: true, keep: entry, dropped });
				keep = entry;
				answered = false;
			},
			Entry::Turn(turn) if !answered && turn.status != TurnStatus::Live => {
				answered = true;
				if dropped > 0 {
					out.push(Target { entry, prompt: false, keep, dropped });
				}
			},
			_ => {},
		}
	}
	out.reverse();
	out
}

/// The page's `main`: every entry's blocks from `cache`, `picked` outlined
/// under its caption, what follows it dimmed. A click on a prompt or an
/// answer picks it.
pub fn main(
	cache: &mut Main,
	transcript: &Transcript,
	targets: &[Target],
	picked: Target,
	cx: &Context<'_>,
) -> Node<Msg> {
	let mut nodes = Vec::new();
	for (index, blocks) in cache.entries(transcript, cx).iter().enumerate() {
		// An answer's outline is around its last reply.
		let outlined = (index == picked.entry).then(|| {
			let reply = |node: &Node<Msg>| {
				node.props().get("role").and_then(serde_json::Value::as_str) == Some("omp.assistant")
			};
			blocks.iter().rposition(reply).unwrap_or(0)
		});
		let pickable = targets.iter().any(|target| target.entry == index);
		for (at, block) in blocks.iter().enumerate() {
			let mut block = block.clone();
			if outlined == Some(at) {
				nodes.push(here(picked));
				block = block.prop("mark", "pick");
			} else if index >= picked.keep {
				block = block.prop("mark", "drop");
			}
			if pickable {
				block = block
					.prop("actions", Actions::new().click("rewind-pick"))
					.on_action("rewind-pick", Msg::Transcript(Action::Pick(index)));
			}
			nodes.push(block);
		}
	}
	Node::from(nodes)
}

/// The caption over the pick: what going back to it does.
fn here(picked: Target) -> Node<Msg> {
	let what = if picked.prompt {
		stencil_i18n::tr!("app_rewind.to_prompt")
	} else {
		stencil_i18n::tr!("app_rewind.after_answer")
	};
	let mut spans = vec![
		Span::new(format!("{GLYPH} ")).style("accent icon"),
		Span::new(what.into_owned()).style("accent strong"),
	];
	if picked.prompt {
		spans
			.push(Span::new(stencil_i18n::tr!("app_rewind.prompt_returns").into_owned()).style("dim"));
	}
	spans.push(
		Span::new(stencil_i18n::tr!("app_rewind.dropped", count = picked.dropped)).style("dim"),
	);
	ui::text(spans)
		.key("here")
		.role("omp.rewind.here")
		.wrap("none")
		.into()
}

/// What the bar shows.
pub struct Bar<'a> {
	/// The pick's place among the targets shown, unless the filter leaves it
	/// out.
	pub at:     Option<usize>,
	/// How many targets are shown.
	pub count:  usize,
	/// The filter's text, while its field shows.
	pub filter: Option<&'a str>,
}

/// The bar docked under the page: the position, the keys, Cancel and Rewind
/// here.
pub fn bar(bar: &Bar<'_>) -> Node<Msg> {
	let at = bar
		.at
		.map_or_else(|| "-".to_owned(), |at| (at + 1).to_string());
	let hint = |key: &str, keys: &[&str], label: std::borrow::Cow<'static, str>| {
		ui::row()
			.key(key)
			.gap("xs")
			.align("center")
			.children(keys.iter().map(|k| ui::kbd([*k]).key(*k)))
			.child(ui::text(Span::new(label.into_owned()).style("muted")).key("label"))
	};
	let button = |act: &str, label: std::borrow::Cow<'static, str>, key: &str, action: Action| {
		ui::row()
			.key(act)
			.role("omp.btn")
			.gap("xs")
			.align("center")
			.actions(Actions::new().click(act))
			.on_click(Msg::Transcript(action))
			.child(ui::text(label.into_owned()).key("label"))
			.child(ui::kbd([key]).key("keys"))
	};
	let mut row = ui::row()
		.key("bar")
		.role("omp.rewind.bar")
		.gap("md")
		.align("center")
		.wrap(true)
		.child(
			ui::text(vec![
				Span::new(format!("{GLYPH} ")).style("accent icon"),
				Span::new(stencil_i18n::tr!("app_rewind.rewind").into_owned()).style("strong"),
			])
			.key("title")
			.wrap("none"),
		)
		.child(
			ui::text(Span::new(format!("{at}/{}", bar.count)).style("dim"))
				.key("at")
				.wrap("none"),
		);
	if let Some(filter) = bar.filter {
		row = row.child(
			ui::input()
				.key("filter")
				.text(filter)
				.cursor(filter.encode_utf16().count())
				.placeholder(stencil_i18n::tr!("app_rewind.filter_prompts").into_owned()),
		);
	}
	row.child(
		ui::row()
			.key("hints")
			.role("omp.overlay.hints")
			.gap("md")
			.wrap(true)
			.child(hint("step", &["up", "down"], stencil_i18n::tr!("app_rewind.step")))
			.child(hint("prompts", &["left", "right"], stencil_i18n::tr!("app_rewind.prompts")))
			.child(hint("filter", &["f"], stencil_i18n::tr!("app_rewind.filter"))),
	)
	.child(
		ui::row()
			.key("actions")
			.role("omp.actions")
			.gap("sm")
			.align("center")
			.child(ui::spacer().grow(1.0).key("fill"))
			.child(button(
				"cancel",
				stencil_i18n::tr!("app_rewind.cancel"),
				"escape",
				Action::CloseRewind,
			))
			.child(
				button(
					"rewind",
					stencil_i18n::tr!("app_rewind.rewind_here"),
					"enter",
					Action::RewindHere,
				)
				.tone("accent"),
			),
	)
	.into()
}
