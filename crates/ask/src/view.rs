//! The exchange as a TSP flow surface: output among the shell's rows, in the
//! UI face, that stays in the scrollback once the exchange is over.
//!
//! Thoughts stream in italics, then sit under a "Thought for 1.2s" fold
//! (folded when long); file tools are inline tool rows; the model's
//! questions and replies are set in bold; a proposed command is a card with
//! its sentence for a head, the command below and Use (⏎) at its right, the
//! verdict in its place once given. While the exchange lasts, it ends in the
//! field (the question, an answer, or a change to the proposal) or, while
//! omp works, a bar saying what it does, with the keys and the model's name.
//! Both sit right under the transcript, not at the pane's foot: the
//! exchange is the prompt line's output.

use tern_sdk::ui::{self, Node, Span, View};

use crate::{
	field::Field,
	transcript::{Activity, Ask, Entry, Phase, Proposal, Step, StepState, Thought, Verdict},
};

/// The field's id: `main` region, key `field`.
pub const FIELD: &str = "main.field";

/// A finished thought longer than this (in bytes) starts folded.
const LONG_THOUGHT: usize = 400;

/// The surface's sheet: thoughts in italics, questions and replies in bold.
pub const CSS: &str = "\
.sf-md[data-role='ask.thought'] { font-style: italic; color: var(--sf-c-muted); }
.sf-md[data-role='ask.reply'], .sf-md[data-role='ask.asked'] { font-weight: 600; }
";

/// What the view's handlers report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Msg {
	/// Use (the proposal's button).
	Use,
	/// A click asked for the keys.
	Focus,
}

/// The view of `ask`, ending in `field` while it waits for the user.
pub fn view(ask: &Ask, field: &Field, shell: Option<&str>) -> View<Msg> {
	let mut main: Vec<Node<Msg>> = ask
		.entries
		.iter()
		.enumerate()
		.map(|(at, entry)| self::entry(ask, at, entry, shell))
		.collect();
	match &ask.phase {
		Phase::Over(_) => {},
		Phase::Working => main.push(working(ask).into()),
		phase => {
			main.push(self::field(phase, field).into());
			main.push(legend(ask, phase, field).into());
		},
	}
	View::new().main(main)
}

/// Entry `at`.
fn entry(ask: &Ask, at: usize, entry: &Entry, shell: Option<&str>) -> Node<Msg> {
	match entry {
		Entry::Prompt(question) => {
			ui::text(vec![Span::new("? ").style("accent strong"), Span::new(question).style("strong")])
				.key(at)
				.into()
		},
		Entry::Thought(thought) => self::thought(thought, ask.live(at)).key(at),
		Entry::Step(step) => self::step(step).key(at).into(),
		Entry::Text(text) => ui::md(text).key(at).stream(ask.live(at)).into(),
		Entry::Asked(question) => {
			let open = matches!(ask.phase, Phase::Answering { .. }) && at + 1 == ask.entries.len();
			let tone = if open { "accent" } else { "muted" };
			said("help", tone, ui::md(question).role("ask.asked").into())
				.key(at)
				.into()
		},
		Entry::Answer(answer) => said("corner-down-right", "muted", ui::text(answer.as_str()).into())
			.key(at)
			.into(),
		Entry::Change(change) => said("pen", "muted", ui::text(change.as_str()).into())
			.key(at)
			.into(),
		Entry::Proposal(proposal) => self::proposal(proposal, shell).key(at).into(),
		Entry::Reply(reply) => ui::md(reply).key(at).role("ask.reply").into(),
		Entry::Failed(why) => {
			said("x-circle", "error", ui::text(Span::new(why).style("error")).into())
				.key(at)
				.into()
		},
		Entry::Stopped => ui::text(Span::new("Stopped").style("muted")).key(at).into(),
	}
}

/// A thought: its italics alone while it streams (the bar says the model
/// thinks), then under a fold that says how long it took.
fn thought(thought: &Thought, live: bool) -> Node<Msg> {
	let body = ui::md(thought.text.as_str())
		.key("body")
		.role("ask.thought");
	if live {
		return body.stream(true).into();
	}
	let took = thought.took.unwrap_or_default();
	let label = if took.as_millis() >= 1000 {
		format!("Thought for {:.1}s", took.as_secs_f64())
	} else {
		String::from("Thought")
	};
	ui::section()
		.collapsible(true)
		.collapsed(thought.text.len() > LONG_THOUGHT)
		.head(ui::text(Span::new(label).style("muted")).key("head"))
		.child(body)
		.into()
}

/// A file tool as an inline tool row.
fn step(step: &Step) -> ui::Tool<Msg> {
	let (title, kind) = match step.name.as_str() {
		"read" => ("Read", "path"),
		"grep" => ("Search", "pattern"),
		"glob" => ("Find", "pattern"),
		other => (other, "text"),
	};
	let status = match step.state {
		StepState::Running => "running",
		StepState::Done => "done",
		StepState::Failed => "error",
	};
	ui::tool(step.name.as_str())
		.frame("inline")
		.title(title)
		.target(step.target.as_str())
		.target_kind(kind)
		.intent(step.intent.as_str())
		.status(status)
}

/// A proposal: its sentence for a head, the command for a body, and Use or
/// the verdict at the head's end.
fn proposal(proposal: &Proposal, shell: Option<&str>) -> ui::Card<Msg> {
	let mut code = ui::code(proposal.command.as_str()).key("code").wrap(true);
	if let Some(grammar) = grammar(shell) {
		code = code.lang(grammar);
	}
	let card = ui::card()
		.role("ask.proposal")
		.icon("terminal")
		.head(proposal.why.as_str())
		.child(code);
	let verdict = |text: &str, tone: &str| ui::badge(text).key("end").tone(tone);
	match proposal.state {
		Verdict::Open => card.selected(true).end(
			ui::button("Use")
				.key("end")
				.variant("primary")
				.size("sm")
				.keys(["enter"])
				.on_click(Msg::Use),
		),
		Verdict::Used => card.tone("success").end(verdict("Used", "success")),
		Verdict::Revised => card.tone("muted").end(verdict("Revised", "muted")),
		Verdict::Dismissed => card.tone("muted").end(verdict("Dismissed", "muted")),
	}
}

/// The grammar a command for `shell` (`tern ask --shell`) is highlighted in:
/// sh's for the POSIX-like shells, none for nushell, which has none here.
fn grammar(shell: Option<&str>) -> Option<&'static str> {
	match shell {
		Some("powershell") => Some("powershell"),
		Some("xonsh") => Some("python"),
		Some("nushell") => None,
		_ => Some("sh"),
	}
}

/// A line someone said, after an icon in `tone`.
fn said(icon: &str, tone: &str, body: Node<Msg>) -> ui::Row<Msg> {
	ui::row()
		.gap("sm")
		.align("start")
		.child(ui::icon(icon).key("icon").tone(tone))
		.child(body.key("body").grow(1.0).shrink(1.0))
}

/// The field for `phase`.
fn field(phase: &Phase, field: &Field) -> ui::Input<Msg> {
	let placeholder = match phase {
		Phase::Prompting => "Ask omp anything",
		Phase::Answering { .. } => "Your answer",
		_ => "Or say what to change",
	};
	let mut input = ui::input()
		.key("field")
		.text(field.text.as_str())
		.cursor(field.cursor())
		.placeholder(placeholder)
		.on_focus(Msg::Focus);
	if *phase == Phase::Prompting {
		input = input.prompt(Span::new("? ").style("accent strong"));
	}
	input
}

/// Under the field: what its keys do now, and the model.
fn legend(ask: &Ask, phase: &Phase, field: &Field) -> ui::Row<Msg> {
	let typed = !field.text.is_empty();
	let enter = match phase {
		Phase::Prompting => " ask",
		Phase::Answering { .. } => " answer",
		_ if typed => " revise",
		_ => " use",
	};
	let esc = match phase {
		_ if typed => " clear",
		Phase::Deciding { .. } => " dismiss",
		_ => " cancel",
	};
	let keys = ui::text(vec![
		Span::new("enter").style("key"),
		Span::new(enter).style("muted"),
		Span::new("   "),
		Span::new("esc").style("key"),
		Span::new(esc).style("muted"),
	]);
	bar(ask, "legend", keys.key("keys").into())
}

/// While omp works: what it does and for how long, how to stop it, and the
/// model.
fn working(ask: &Ask) -> ui::Row<Msg> {
	let doing = match ask.activity() {
		Activity::Thinking => "Thinking",
		Activity::Writing => "Writing",
		Activity::Step(intent) if !intent.trim().is_empty() => intent,
		Activity::Step(_) => "Looking around",
		Activity::Waiting => "Working",
	};
	let status = ui::row()
		.key("doing")
		.gap("sm")
		.align("center")
		.child(ui::spinner().key("spin").style("starburst"))
		.child(ui::shimmer(doing).key("label"))
		.child(ui::elapsed().key("age").format("short").since(ask.since))
		.child(
			ui::text(vec![Span::new("esc").style("key"), Span::new(" stop").style("muted")])
				.key("keys"),
		);
	bar(ask, "working", status.into())
}

/// A bar keyed `key`: `left`, and the model's name at the right once known.
fn bar(ask: &Ask, key: &str, left: Node<Msg>) -> ui::Row<Msg> {
	let mut row = ui::row()
		.key(key)
		.gap("md")
		.align("center")
		.justify("between")
		.child(left);
	if let Some(model) = &ask.model {
		let name = model.rsplit('/').next().unwrap_or(model);
		row = row.child(
			ui::text(Span::new(name).style("dim mono"))
				.key("model")
				.truncate("start"),
		);
	}
	row
}
