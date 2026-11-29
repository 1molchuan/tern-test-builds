//! The exchange as a TSP flow surface: output among the shell's rows, in the
//! UI face, that stays in the scrollback once the exchange is over.
//!
//! While omp works, one line says what it does and updates itself: omp's
//! starburst, a shimmering verb, the tail of its reasoning in dim italics
//! (eaten from the start as it grows), the trail of tools it ran (the
//! running one with its target, each one's target on hover) and the time.
//! The line goes once the model hands the turn back; what stays is the
//! exchange alone.
//!
//! Everything is set on one grid, at most a readable measure wide and
//! without boxes: a glyph column (omp's starburst, at rest, on what it says
//! once its spinner stops; `?` on its questions; an arrow on the user's
//! answers) and a text column, so alignment and indentation do the grouping
//! a border would. A proposal is its sentence, the command under it in mono
//! (the only mono there is, unboxed and in plain ink: it reads like the
//! prompt line it will become) and, while it is open, the composer: a
//! prompt line (`›` and the field, in the interface face, no well) with
//! Esc's and Enter's buttons at its end, the one filled button doing what
//! Enter does (Use, Revise, Answer, Ask). A taken, revised or dismissed
//! proposal keeps its sentence and command, its glyph saying the verdict. omp's
//! question carries the composer the same way; a bare `?` gets it alone.
//! The model's name is the starburst's tooltip. All of it sits right under
//! the transcript, not at the pane's foot: the exchange is the prompt
//! line's output.

use std::borrow::Cow;

use tern_sdk::ui::{self, Node, Span, View};

use crate::{
	field::Field,
	transcript::{Ask, Doing, Entry, Live, Phase, Proposal, Step, StepState, Verdict},
};

/// The bytes of reasoning the live line is sent: more than the widest pane
/// shows, so the line cuts it, not this.
const TAIL: usize = 480;

/// The tools the live line's trail shows, the latest last.
const TRAIL: usize = 8;

/// The widest the exchange gets, in cells: a readable measure, keeping the
/// composer's buttons near what they answer.
const MEASURE: f64 = 96.0;

/// omp's mark: the starburst its spinner rests on.
const MARK: &str = "✻";

/// The surface's sheet: the live line's reasoning in dim italics (text it
/// writes dim); the command and the field without their wells, the field
/// in the interface face; a past command faded; questions in bold; no gap
/// above a said line's first paragraph or below its last.
pub const CSS: &str = "\
[data-role='ask.thought'] { font-style: italic; color: var(--sf-c-muted); }
[data-role='ask.text'] { color: var(--sf-c-muted); }
.sf-code[data-role^='ask.command'] { background: none; box-shadow: none; border-radius: 0; }
.sf-code[data-role^='ask.command'] > .sf-code-body { padding: 0; }
.sf-code[data-role^='ask.command'] .sf-lt { padding: 0; }
[data-role='ask.mark'] { flex: none; width: 16px; display: flex; justify-content: center; }
.sf-text[data-role='ask.mark'] { color: var(--sf-c-accent); }
.sf-code[data-role='ask.command.past'] { opacity: 0.5; }
.sf-input[data-role='ask.field'], .sf-input[data-role='ask.field'].focused { --sf-lh: 18px; \
                       height: 24px; padding: 0; background: none; box-shadow: none; font: 400 \
                       13px/18px var(--sans); letter-spacing: -0.003em; }
[data-role='ask.why'] { color: var(--sf-c-muted); }
.sf-md[data-role='ask.asked'] { font-weight: 600; }
.sf-md[data-role='ask.asked'] .md > :first-child, .sf-md[data-role='ask.reply'] .md > :first-child \
                       { margin-top: 0; }
.sf-md[data-role='ask.asked'] .md > :last-child, .sf-md[data-role='ask.reply'] .md > :last-child { \
                       margin-bottom: 0; }
";

/// What the view's handlers report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Msg {
	/// The filled button: what Enter in the field does.
	Submit,
	/// The quiet button: what Esc does (stop, clear, dismiss, cancel).
	Escape,
	/// A click asked for the keys.
	Focus,
}

/// The view of `ask`, ending in the live line while omp works and in the
/// composer (around `field`) while the exchange waits for the user.
pub fn view(ask: &Ask, field: &Field) -> View<Msg> {
	View::new().main(vec![column(ask, field).into()])
}

/// `main`'s one column, `ask`.
fn column(ask: &Ask, field: &Field) -> ui::Col<Msg> {
	let column = ui::col()
		.key("ask")
		.gap("sm")
		.max(ui::Bound::w(ui::Extent::Ch(MEASURE)))
		.children(
			ask.entries
				.iter()
				.enumerate()
				.map(|(at, entry)| self::entry(ask, at, entry, field)),
		);
	match &ask.phase {
		Phase::Prompting => column.child(composer(ask, field)),
		Phase::Working => column.child(live(ask)),
		Phase::Answering { .. } | Phase::Deciding { .. } | Phase::Over(_) => column,
	}
}

/// The field's id while the exchange waits for the user, as [`view`] nests
/// it: in the composer of the open question or proposal (the last entry,
/// the one at `at`), or in the column for the question itself.
pub fn field_id(ask: &Ask) -> Option<String> {
	match ask.phase {
		Phase::Prompting => Some(String::from("main.ask.composer.field")),
		Phase::Answering { .. } => {
			Some(format!("main.ask.{}.body.composer.field", ask.entries.len().checked_sub(1)?))
		},
		Phase::Deciding { at, .. } => Some(format!("main.ask.{at}.body.composer.field")),
		Phase::Working | Phase::Over(_) => None,
	}
}

/// Entry `at`, holding the composer when it is what the user answers now.
fn entry(ask: &Ask, at: usize, entry: &Entry, field: &Field) -> Node<Msg> {
	match entry {
		Entry::Prompt(question) => {
			ui::text(vec![Span::new("? ").style("accent strong"), Span::new(question).style("strong")])
				.key(at)
				.into()
		},
		Entry::Asked(question) => {
			let question = ui::md(question).key("text").role("ask.asked");
			if matches!(ask.phase, Phase::Answering { .. }) && at + 1 == ask.entries.len() {
				let body = ui::col()
					.gap("xs")
					.child(question)
					.child(composer(ask, field));
				said(glyph("help", "accent"), body.into()).key(at).into()
			} else {
				said(glyph("help", "muted"), question.into()).key(at).into()
			}
		},
		Entry::Answer(answer) => {
			said(glyph("corner-down-right", "muted"), ui::text(answer.as_str()).into())
				.key(at)
				.into()
		},
		Entry::Change(change) => said(glyph("pen", "muted"), ui::text(change.as_str()).into())
			.key(at)
			.into(),
		Entry::Proposal(proposal) => {
			let open = matches!(ask.phase, Phase::Deciding { at: deciding, .. } if deciding == at);
			let composer = open.then(|| composer(ask, field));
			self::proposal(ask, proposal, composer).key(at).into()
		},
		Entry::Reply(reply) => said(mark(ask), ui::md(reply).role("ask.reply").into())
			.key(at)
			.into(),
		Entry::Failed(why) => {
			said(glyph("x-circle", "error"), ui::text(Span::new(why).style("error")).into())
				.key(at)
				.into()
		},
		Entry::Stopped => {
			let stopped = ui::text(Span::new(stencil_i18n::tr!("view.stopped")).style("muted"));
			said(glyph("x-circle", "muted"), stopped.into())
				.key(at)
				.into()
		},
	}
}

/// While omp works: the one line that says what it does.
fn live(ask: &Ask) -> ui::Row<Msg> {
	let status = status(&ask.live);
	let tail = ui::text(self::tail(status.said))
		.key("tail")
		.role(if status.thought {
			"ask.thought"
		} else {
			"ask.text"
		})
		.wrap("none")
		.truncate("start")
		.grow(1.0)
		.shrink(1.0);
	ui::row()
		.key("live")
		.gap("sm")
		.align("center")
		.child(
			ui::spinner()
				.key("spin")
				.role("ask.mark")
				.style("starburst"),
		)
		.child(
			ui::shimmer(status.verb.into_owned())
				.key("verb")
				.shrink(0.0),
		)
		.child(tail)
		.child(trail(&ask.live.steps).key("trail").shrink(0.0))
		.child(
			ui::elapsed()
				.key("age")
				.format("short")
				.since(ask.since)
				.shrink(0.0),
		)
		.child(escape(stencil_i18n::tr!("view.stop")).shrink(0.0))
}

/// What the live line says omp does.
#[derive(Debug)]
pub struct Status<'a> {
	/// What it does: "Thinking", "Reading" …
	pub verb:    Cow<'static, str>,
	/// What the tool running reads or searches.
	pub target:  Option<&'a str>,
	/// What follows the verb: its reasoning, the running tool's reason or
	/// the text it writes.
	pub said:    &'a str,
	/// `said` is reasoning (or a tool's reason), not text it writes.
	pub thought: bool,
}

/// What the live line says of `live`.
pub fn status(live: &Live) -> Status<'_> {
	let thought = |verb| Status { verb, target: None, said: live.thought.as_str(), thought: true };
	match live.doing() {
		Doing::Step(step) => {
			let said = if step.intent.trim().is_empty() {
				live.thought.as_str()
			} else {
				step.intent.as_str()
			};
			let target = Some(step.target.as_str()).filter(|target| !target.is_empty());
			Status { verb: verb(step), target, said, thought: true }
		},
		Doing::Thinking => thought(stencil_i18n::tr!("view.thinking")),
		Doing::Writing => Status {
			verb:    stencil_i18n::tr!("view.writing"),
			target:  None,
			said:    live.text.as_str(),
			thought: false,
		},
		Doing::Waiting => thought(stencil_i18n::tr!("view.working")),
	}
}

/// What the live line says omp does while `step` runs.
fn verb(step: &Step) -> Cow<'static, str> {
	match step.name.as_str() {
		"read" => stencil_i18n::tr!("view.reading"),
		"grep" => stencil_i18n::tr!("view.searching"),
		"glob" => stencil_i18n::tr!("view.finding"),
		crate::docs::NAME => stencil_i18n::tr!("view.reading_docs"),
		_ => stencil_i18n::tr!("view.looking"),
	}
}

/// `text`'s end as one line: at most [`TAIL`] bytes, whitespace runs as one
/// space, Markdown's `*` and `` ` `` gone, "…" before it when it was cut.
pub fn tail(text: &str) -> String {
	let start = text.ceil_char_boundary(text.len().saturating_sub(TAIL));
	let mut line = String::with_capacity(text.len() - start + '…'.len_utf8());
	if start > 0 {
		line.push('…');
	}
	let cut = line.len();
	let mut space = false;
	for c in text[start..].chars() {
		if c.is_whitespace() {
			space = line.len() > cut;
		} else if c != '*' && c != '`' {
			if space {
				line.push(' ');
				space = false;
			}
			line.push(c);
		}
	}
	line
}

/// The tools omp ran, as icons (the latest [`TRAIL`], after how many came
/// before): the running one in the accent with its target, a failed one in
/// red, each one's target on hover.
fn trail(steps: &[Step]) -> ui::Row<Msg> {
	let shown = steps.len().saturating_sub(TRAIL);
	let mut row = ui::row().gap("xs").align("center").transition("layout");
	if shown > 0 {
		row = row.child(ui::text(Span::new(format!("+{shown}")).style("dim")).key("more"));
	}
	for (at, step) in steps.iter().enumerate().skip(shown) {
		let tone = match step.state {
			StepState::Running => "accent",
			StepState::Done => "muted",
			StepState::Failed => "error",
		};
		let icon = ui::icon(icon(step))
			.key("icon")
			.tone(tone)
			.title(step.target.as_str());
		let mut chip = ui::row()
			.key(at)
			.motion_key(at.to_string())
			.gap("xs")
			.align("center")
			.child(icon);
		if step.state == StepState::Running && !step.target.is_empty() {
			chip = chip.child(
				ui::text(Span::new(step.target.as_str()).style("path"))
					.key("target")
					.wrap("none")
					.truncate("middle"),
			);
		}
		row = row.child(chip);
	}
	row
}

/// `step`'s icon.
fn icon(step: &Step) -> &'static str {
	match step.name.as_str() {
		"read" => "file",
		"grep" => "search",
		"glob" => "folder",
		crate::docs::NAME => "doc",
		_ => "bolt",
	}
}

/// A proposal: its sentence for a head and the command for a body, then the
/// composer while it is open, the verdict at the head's end once given.
fn proposal(ask: &Ask, proposal: &Proposal, composer: Option<ui::Row<Msg>>) -> ui::Row<Msg> {
	let (sign, verdict) = match proposal.state {
		Verdict::Open => (mark(ask), None),
		Verdict::Used => (glyph("check", "success"), Some(stencil_i18n::tr!("view.used"))),
		Verdict::Revised => (glyph("pen", "muted"), Some(stencil_i18n::tr!("view.revised"))),
		Verdict::Dismissed => (glyph("x", "muted"), Some(stencil_i18n::tr!("view.dismissed"))),
	};
	let mut why = vec![Span::new(proposal.why.as_str())];
	if let Some(verdict) = verdict {
		why.push(Span::new(format!("  ·  {verdict}")).style("dim"));
	}
	let past = !matches!(proposal.state, Verdict::Open | Verdict::Used);
	let command = ui::code(proposal.command.as_str())
		.key("command")
		.role(if past {
			"ask.command.past"
		} else {
			"ask.command"
		})
		.wrap(true);
	let mut body = ui::col()
		.gap("xs")
		.child(ui::text(why).key("why").role("ask.why"))
		.child(command);
	if let Some(composer) = composer {
		body = body.child(composer);
	}
	said(sign, body.into())
}

/// A line someone said: its `sign` in the glyph column, `body` in the text
/// column.
fn said(sign: Node<Msg>, body: Node<Msg>) -> ui::Row<Msg> {
	ui::row()
		.gap("sm")
		.align("start")
		.child(sign.key("icon"))
		.child(body.key("body").grow(1.0).shrink(1.0))
}

/// The glyph `icon` in `tone`.
fn glyph(icon: &str, tone: &str) -> Node<Msg> {
	ui::icon(icon).role("ask.mark").tone(tone).into()
}

/// omp's mark on what it says ([`MARK`]), the model's name on hover.
fn mark(ask: &Ask) -> Node<Msg> {
	let mark = ui::text(MARK).role("ask.mark");
	match &ask.model {
		Some(model) => mark.title(model.rsplit('/').next().unwrap_or(model)).into(),
		None => mark.into(),
	}
}

/// The quiet button doing what Esc does, named `what`.
fn escape(what: Cow<'static, str>) -> ui::Button<Msg> {
	ui::button(what.into_owned())
		.key("esc")
		.variant("quiet")
		.size("sm")
		.keys(["escape"])
		.on_click(Msg::Escape)
}

/// The composer for `phase`: `field` and the button doing what Enter in it
/// does.
fn composer(ask: &Ask, field: &Field) -> ui::Row<Msg> {
	let typed = !field.text.is_empty();
	let (sign, placeholder, action) = match ask.phase {
		Phase::Prompting => {
			("? ", stencil_i18n::tr!("view.prompt"), stencil_i18n::tr!("view.send_ask"))
		},
		Phase::Answering { .. } => {
			("› ", stencil_i18n::tr!("view.answer"), stencil_i18n::tr!("view.send_answer"))
		},
		_ if typed => ("› ", stencil_i18n::tr!("view.change"), stencil_i18n::tr!("view.revise")),
		_ => ("› ", stencil_i18n::tr!("view.change"), stencil_i18n::tr!("view.use")),
	};
	let esc = match ask.phase {
		_ if typed => stencil_i18n::tr!("view.clear"),
		Phase::Deciding { .. } => stencil_i18n::tr!("view.dismiss"),
		_ => stencil_i18n::tr!("view.cancel"),
	};
	let input = ui::input()
		.key("field")
		.role("ask.field")
		.prompt(Span::new(sign).style("accent strong"))
		.text(field.text.as_str())
		.cursor(field.cursor())
		.placeholder(placeholder.into_owned())
		.on_focus(Msg::Focus)
		.grow(1.0)
		.shrink(1.0);
	// Enter on an empty field takes the proposal; it asks or answers nothing.
	let idle = !typed && !matches!(ask.phase, Phase::Deciding { .. });
	ui::row()
		.key("composer")
		.gap("sm")
		.align("center")
		.child(input)
		.child(escape(esc))
		.child(
			ui::button(action)
				.key("go")
				.variant("primary")
				.size("sm")
				.keys(["enter"])
				.disabled(idle)
				.on_click(Msg::Submit),
		)
}

#[cfg(test)]
mod tests {
	use serde_json::{Value, json};

	use super::*;

	/// The node `id` names in `ask`'s view (`main.` and then keys), if any.
	fn node(ask: &Ask, id: &str) -> Option<Value> {
		let root = Node::from(column(ask, &Field::default())).to_json();
		let mut path = id.strip_prefix("main.")?.split('.');
		let key = |node: &Value| match &node["p"]["key"] {
			Value::String(key) => key.clone(),
			other => other.to_string(),
		};
		(key(&root) == path.next()?).then_some(())?;
		path.try_fold(root, |node, step| {
			node["c"]
				.as_array()?
				.iter()
				.find(|child| key(child) == step)
				.cloned()
		})
	}

	#[test]
	fn the_field_id_names_the_input_wherever_the_composer_sits() {
		let drive = |args: Value| json!({"type": "host_tool_call", "id": "c", "toolName": "drive", "arguments": args});
		let mut ask = Ask::new();
		let mut seen = Vec::new();
		let mut check = |ask: &Ask| {
			let id = field_id(ask).expect("the exchange waits for the user");
			let input = node(ask, &id).unwrap_or_else(|| panic!("no node {id}"));
			assert_eq!(input["k"], "input", "{id}");
			seen.push(id);
		};
		check(&ask);
		ask.submit("why?");
		assert_eq!(field_id(&ask), None, "omp works");
		ask.frame(&drive(json!({"action": "ask", "text": "Which one?"})));
		check(&ask);
		ask.submit("the first");
		ask.frame(&drive(json!({"action": "propose", "text": "Lists it", "command": "ls"})));
		check(&ask);
		assert_eq!(seen.len(), 3);
	}

	#[test]
	fn tail_is_one_line_cut_at_a_char_boundary() {
		assert_eq!(
			tail("  **Plan**\n\nread `Cargo.toml`,\tthen  grep "),
			"Plan read Cargo.toml, then grep"
		);
		let long = format!("{}ü end", "é".repeat(TAIL));
		let cut = tail(&long);
		assert!(cut.starts_with('…') && cut.ends_with("ü end"), "{cut}");
		assert!(cut.len() <= TAIL + '…'.len_utf8());
	}
}
