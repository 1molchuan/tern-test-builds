//! A call that starts agents through Tern (`tern agents start …` in a shell,
//! or the `start` tool of Tern's MCP server) as a task card: which agent on
//! which machine, and its assignment. How the agent gets on is Tern's to show
//! (its card on the tray); the call ends once it runs.

use serde_json::Value;
use stencil_i18n::tr;
use tern_sdk::{
	Node,
	ui::{self, BadgeSpec, Span, Text},
};

use super::{Card, Cx, args, error_message, fail, output, shell};
use crate::{
	model::{Tool, ToolStatus},
	msg::Msg,
};

/// An agent a call starts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Start {
	/// The agent's id.
	agent:  String,
	/// The machine; none for the chat's own.
	host:   Option<String>,
	/// The task's name.
	title:  Option<String>,
	/// The assignment; empty when the call doesn't show it.
	prompt: String,
}

/// The task card of `tool` when all it does is start agents through Tern.
pub(super) fn card(tool: &Tool, cx: &Cx<'_>) -> Option<Card> {
	let (starts, command, failed) = if tool.name == "bash" {
		let command = shell::command(tool, cx.cwd)?;
		let starts = in_script(&command);
		if starts.is_empty() {
			return None;
		}
		(starts, Some(command), shell::failure(tool, cx.terminal))
	} else {
		(vec![in_arguments(tool)?], None, None)
	};
	let failed = failed.or_else(|| {
		(tool.status == ToolStatus::Error).then(|| error_message(tool).unwrap_or_default())
	});
	let mut card = Card::new(tr!("subagents.delegate"), "text");
	card.command = command;
	if let [start] = starts.as_slice() {
		card.target = start
			.title
			.clone()
			.or_else(|| {
				start
					.prompt
					.lines()
					.map(str::trim)
					.find(|l| !l.is_empty())
					.map(str::to_owned)
			})
			.or_else(|| Some(start.agent.clone()));
		card.badges = badges(start);
	} else {
		card.target = Some(tr!("counts.agents", count = starts.len()));
	}
	if let Some(message) = failed {
		card.tone = Some("error");
		card.body.extend(
			starts
				.iter()
				.enumerate()
				.filter_map(|(i, s)| assignment(i, s)),
		);
		let message = message.trim();
		if message.is_empty() {
			fail(&mut card, &tr!("view_tools_agents.task_failed"));
		} else {
			fail(&mut card, message);
		}
		return Some(card);
	}
	let several = starts.len() > 1;
	let printed = output(tool, cx.terminal).unwrap_or_default();
	let chats: Vec<Option<&str>> = starts
		.iter()
		.map(|start| chat_of(start, &printed, several))
		.collect();
	let state = match tool.status {
		ToolStatus::Pending | ToolStatus::Running => Some(tr!("subagents.starting")),
		ToolStatus::Done => Some(tr!("subagents.started")),
		ToolStatus::Error | ToolStatus::Cancelled => None,
	};
	card.meta.extend(state.map(|state| match chats.as_slice() {
		[Some(chat)] => Text::from(Span::new(state.into_owned()).href(link(chat))),
		_ => state.into_owned().into(),
	}));
	for (i, start) in starts.iter().enumerate() {
		if several {
			let mut head = ui::row()
				.key(format!("start{i}"))
				.gap("xs")
				.align("center")
				.child({
					let mut name = Span::new(start.title.as_deref().unwrap_or(&start.agent));
					if let Some(chat) = chats[i] {
						name = name.href(link(chat));
					}
					ui::text(name).key("name").wrap("none").truncate("end")
				});
			for (n, spec) in badges(start).into_iter().enumerate() {
				head = head.child(ui::badge(spec.text).key(format!("badge{n}")));
			}
			card.body.push(head.into());
		}
		card.body.extend(assignment(i, start));
	}
	Some(card)
}

/// The link that opens `chat`.
fn link(chat: &str) -> String {
	format!("tern://chat/{chat}")
}

/// The chat `printed` says `start` got: the one it tells of, or with `several`
/// started, whose lines come as each is done, the only one of that agent and
/// name.
fn chat_of<'a>(start: &Start, printed: &'a str, several: bool) -> Option<&'a str> {
	let name = start
		.title
		.as_deref()
		.or_else(|| start.prompt.trim().lines().next());
	let its = |line: &str| {
		let mut fields = line.split('\t').skip(3);
		fields.next() == Some(start.agent.as_str()) && fields.next() == name.map(str::trim)
	};
	let mut found = printed
		.lines()
		.filter(|line| !several || its(line))
		.filter_map(chat_in);
	let first = found.next()?;
	found.all(|chat| chat == first).then_some(first)
}

/// The chat a line of the command's output tells of: `chat=REF`, or as JSON
/// `"chat": "REF"`.
fn chat_in(line: &str) -> Option<&str> {
	line.match_indices("chat").find_map(|(at, name)| {
		let rest = &line[at + name.len()..];
		let rest = rest.strip_prefix('=').or_else(|| {
			let rest = rest.strip_prefix('"')?.trim_start().strip_prefix(':')?;
			rest.trim_start().strip_prefix('"')
		})?;
		let end = rest
			.find(|c: char| !matches!(c, '0'..='9' | 'a'..='f'))
			.unwrap_or(rest.len());
		(end == 32).then(|| &rest[..end])
	})
}

/// The agent and the machine of `start`.
fn badges(start: &Start) -> Vec<BadgeSpec> {
	[Some(&start.agent), start.host.as_ref()]
		.into_iter()
		.flatten()
		.map(|text| BadgeSpec { text: text.clone(), tone: None, title: None })
		.collect()
}

/// The assignment of the `i`th start, when the call shows it.
fn assignment(i: usize, start: &Start) -> Option<Node<Msg>> {
	(!start.prompt.trim().is_empty()).then(|| {
		ui::md(start.prompt.trim())
			.key(format!("assignment{i}"))
			.role("omp.task.assignment")
			.into()
	})
}

/// What else a start takes, which its card leaves out: the command's flags and
/// the tool's arguments by name (`options` is `--option`, given many times).
const SETUP: [&str; 8] = ["cwd", "model", "mode", "effort", "options", "worktree", "base", "note"];

/// The start an MCP `start` tool's arguments ask for: Tern's own takes an
/// agent and a prompt and nothing but these.
fn in_arguments(tool: &Tool) -> Option<Start> {
	let (_, name) = tool.name.strip_prefix("mcp__")?.split_once("__")?;
	let args = args(tool).filter(|_| name == "start")?.as_object()?;
	if !args.keys().all(|key| {
		matches!(key.as_str(), "agent" | "prompt" | "host" | "title" | "watch")
			|| SETUP.contains(&key.as_str())
	}) {
		return None;
	}
	let text = |key: &str| args.get(key).and_then(Value::as_str).map(str::to_owned);
	Some(Start {
		agent:  text("agent")?,
		prompt: text("prompt")?,
		host:   text("host"),
		title:  text("title"),
	})
}

/// The agents `script` starts; none when it does other work besides, whose
/// output the shell card shows.
fn in_script(script: &str) -> Vec<Start> {
	if !script.contains("agents start") {
		return Vec::new();
	}
	let mut found = Vec::new();
	let commands = Script { rest: script, found: &mut found }.commands(false);
	found.extend(commands);
	let mut starts = Vec::new();
	for (i, command) in found.iter().enumerate() {
		let words: Vec<&str> = command.words.iter().map(String::as_str).collect();
		match words.as_slice() {
			[program, "agents", "start", rest @ ..] if is_tern(program) => {
				let input = command.input.clone().or_else(|| {
					let before = i.checked_sub(1).filter(|_| command.piped)?;
					found[before].prints()
				});
				let Some(start) = start(rest, input) else {
					return Vec::new();
				};
				starts.push(start);
			},
			// They only prepare or feed a start.
			["cd" | "echo" | "printf" | "cat" | "export" | "set" | "sleep" | "wait" | "true", ..]
			| [] => {},
			_ => return Vec::new(),
		}
	}
	starts
}

/// Whether `program` is Tern, by its name or the variable a pane has it in.
fn is_tern(program: &str) -> bool {
	matches!(program, "$TERN_EXE" | "${TERN_EXE}" | "$env:TERN_EXE" | "%TERN_EXE%")
		|| matches!(program.rsplit(['/', '\\']).next(), Some("tern" | "tern.com" | "tern.exe"))
}

/// The start the arguments after `agents start` ask for, `-` standing for
/// `input`.
fn start(args: &[&str], input: Option<String>) -> Option<Start> {
	let mut start = Start::default();
	let mut prompt: Vec<&str> = Vec::new();
	let mut args = args.iter().copied();
	while let Some(arg) = args.next() {
		let Some(flag) = arg.strip_prefix("--").filter(|flag| !flag.is_empty()) else {
			if arg != "--" {
				prompt.push(arg);
			}
			continue;
		};
		let (flag, value) = flag
			.split_once('=')
			.map_or((flag, None), |(flag, value)| (flag, Some(value)));
		if matches!(flag, "watch" | "json") {
			continue;
		}
		let value = value.or_else(|| args.next())?.to_owned();
		match flag {
			"agent" => start.agent = value,
			"host" => start.host = Some(value),
			"title" => start.title = Some(value),
			"option" => {},
			flag if SETUP.contains(&flag) => {},
			_ => return None,
		}
	}
	start.prompt = match prompt.as_slice() {
		["-"] => input.unwrap_or_default(),
		words => words.join(" "),
	};
	(!start.agent.is_empty()).then_some(start)
}

/// A simple command of a script.
#[derive(Debug, Default)]
struct Command {
	/// Its words, quotes taken off and substitutions filled in as far as the
	/// script shows them.
	words: Vec<String>,
	/// What a here-document or here-string feeds it.
	input: Option<String>,
	/// The command before it feeds it.
	piped: bool,
}

impl Command {
	/// What it prints, as far as the script shows it.
	fn prints(&self) -> Option<String> {
		match self.words.first()?.as_str() {
			"cat" => self.input.clone(),
			"echo" | "printf" if self.words.len() > 1 => self.words.last().cloned(),
			_ => None,
		}
	}
}

/// Reads the simple commands of a POSIX shell script, as far as telling them
/// apart and their words takes; PowerShell and cmd lines that only call a
/// program read the same.
struct Script<'a, 'b> {
	/// What is left to read.
	rest:  &'a str,
	/// The commands of the substitutions read.
	found: &'b mut Vec<Command>,
}

impl Script<'_, '_> {
	/// The next character.
	fn next(&mut self) -> Option<char> {
		let c = self.rest.chars().next()?;
		self.rest = &self.rest[c.len_utf8()..];
		Some(c)
	}

	/// Takes `text` if it is next.
	fn take(&mut self, text: &str) -> bool {
		let rest = self.rest.strip_prefix(text);
		self.rest = rest.unwrap_or(self.rest);
		rest.is_some()
	}

	/// Takes what comes before `end`, and `end`.
	fn until(&mut self, end: char) -> String {
		let (text, rest) = self.rest.split_once(end).unwrap_or((self.rest, ""));
		self.rest = rest;
		text.to_owned()
	}

	/// The commands up to the end, or to the `)` closing a substitution.
	fn commands(&mut self, nested: bool) -> Vec<Command> {
		let mut done: Vec<Command> = Vec::new();
		let mut command = Command::default();
		let mut word: Option<String> = None;
		// Here-documents whose text starts on the next line: the place of
		// their command, the closing word, and whether tabs are cut.
		let mut documents: Vec<(usize, String, bool)> = Vec::new();
		// The next word is a redirection's file, or the here-string.
		let mut file = false;
		let mut string = false;
		loop {
			let c = self.next();
			let ends = matches!(
				c,
				None | Some(' ' | '\t' | '\r' | '\n' | ';' | '&' | '|' | '(' | ')' | '<' | '>')
			);
			if ends && let Some(word) = word.take() {
				let number = matches!(c, Some('<' | '>')) && word.bytes().all(|b| b.is_ascii_digit());
				if string {
					command.input = Some(word);
				} else if !(file || number || command.words.is_empty() && prefix(&word)) {
					command.words.push(word);
				}
				(file, string) = (false, false);
			}
			match c {
				None => break,
				Some(')') if nested => break,
				Some(' ' | '\t' | '\r') => {},
				Some('>') => {
					// `>&2` names no file.
					self.take(">");
					file = !self.take("&");
					if !file {
						self.rest = self
							.rest
							.trim_start_matches(|c: char| c.is_ascii_digit() || c == '-');
					}
				},
				Some('<') => {
					if self.take("<<") {
						string = true;
					} else if self.take("<") {
						let tabs = self.take("-");
						self.rest = self.rest.trim_start_matches([' ', '\t']);
						let end = self
							.rest
							.find(|c: char| {
								c.is_whitespace() || matches!(c, ';' | '&' | '|' | ')' | '<' | '>')
							})
							.unwrap_or(self.rest.len());
						let (tag, rest) = self.rest.split_at(end);
						documents.push((done.len(), tag.replace(['\'', '"', '\\'], ""), tabs));
						self.rest = rest;
					} else {
						file = true;
					}
				},
				Some(c @ ('\n' | ';' | '&' | '|' | '(' | ')')) => {
					let pipe = c == '|' && !self.take("|");
					done.push(std::mem::take(&mut command));
					command.piped = pipe;
					if c == '\n' {
						for (at, tag, tabs) in std::mem::take(&mut documents) {
							let text = self.document(&tag, tabs);
							done[at].input = Some(text);
						}
					}
				},
				Some('#') if word.is_none() => {
					let line = self.rest.find('\n').unwrap_or(self.rest.len());
					self.rest = &self.rest[line..];
				},
				Some(c) => {
					let word = word.get_or_insert_default();
					match c {
						'\\' => match self.next() {
							Some('\n') | None => {},
							Some(c) => word.push(c),
						},
						'\'' => word.push_str(&self.until('\'')),
						'"' => self.quoted(word),
						'$' if self.take("(") => word.push_str(&self.substitution()),
						c => word.push(c),
					}
				},
			}
		}
		done.push(command);
		done.retain(|command| !command.words.is_empty() || command.piped);
		done
	}

	/// Reads on to the end of a double-quoted part of `word`.
	fn quoted(&mut self, word: &mut String) {
		while let Some(c) = self.next() {
			match c {
				'"' => break,
				'\\' => match self.next() {
					Some('\n') | None => {},
					Some(c @ ('"' | '\\' | '$' | '`')) => word.push(c),
					Some(c) => word.extend(['\\', c]),
				},
				'$' if self.take("(") => word.push_str(&self.substitution()),
				c => word.push(c),
			}
		}
	}

	/// What the `$(…)` just entered prints, as far as the script shows it.
	fn substitution(&mut self) -> String {
		let commands = self.commands(true);
		let printed = commands.last().and_then(Command::prints);
		self.found.extend(commands);
		printed.map_or_default(|text| text.trim_end().to_owned())
	}

	/// A here-document's text, up to the line `tag`.
	fn document(&mut self, tag: &str, tabs: bool) -> String {
		let mut text = String::new();
		while !self.rest.is_empty() {
			let (line, rest) = self.rest.split_once('\n').unwrap_or((self.rest, ""));
			let line = if tabs {
				line.trim_start_matches('\t')
			} else {
				line
			};
			self.rest = rest;
			if line == tag {
				break;
			}
			text.push_str(line);
			text.push('\n');
		}
		text
	}
}

/// Whether `word` stands before a command's program without being one: an
/// assignment or a word of the shell's grammar.
fn prefix(word: &str) -> bool {
	matches!(word, "do" | "then" | "else" | "{" | "}" | "!" | "time" | "nohup" | "env" | "command")
		|| word.split_once('=').is_some_and(|(name, _)| {
			!name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
		})
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The spellings agents use, from Tern's own guide to a here-document fed
	/// through a substitution.
	#[test]
	fn a_script_that_starts_agents_tells_agent_and_assignment() {
		let one = |script: &str| {
			let mut starts = in_script(script);
			assert_eq!(starts.len(), 1, "{script}");
			let start = starts.remove(0);
			(start.agent, start.host, start.title, start.prompt)
		};
		let some = |text: &str| Some(text.to_owned());
		assert_eq!(
			one(
				r#""$TERN_EXE" agents start --agent codex --host mini --title "Port it" --watch 'Port the "build"' 2>&1"#
			),
			("codex".into(), some("mini"), some("Port it"), "Port the \"build\"".into())
		);
		assert_eq!(
			one(
				"cd /work && tern agents start --agent=claude --watch - <<'EOF'\nFind it; don't fix \
				 it\n$(rm x)\nEOF\n"
			),
			("claude".into(), None, None, "Find it; don't fix it\n$(rm x)\n".into())
		);
		assert_eq!(
			one(
				"ref=$(\"$TERN_EXE\" agents start --agent codex \"$(cat <<'EOF'\nOne \
				 (1)\nTwo\nEOF\n)\")\necho \"$ref\""
			),
			("codex".into(), None, None, "One (1)\nTwo".into())
		);
		assert_eq!(
			one("printf '%s' 'Look' | tern agents start --agent codex -"),
			("codex".into(), None, None, "Look".into())
		);
		assert_eq!(
			one(r#"& "$env:TERN_EXE" agents start --agent codex "Look""#),
			("codex".into(), None, None, "Look".into())
		);
		assert_eq!(
			one(
				"tern agents start --agent claude --model opus --mode auto --effort high --option a=b \
				 --option c=d --worktree fix/a --base main --note 'then merge' --watch --title Fix \
				 'Go'"
			),
			("claude".into(), None, some("Fix"), "Go".into())
		);
		let two = "tern agents start --agent codex A &\ntern agents start --agent claude B\nwait";
		assert_eq!(in_script(two).len(), 2);
	}

	#[test]
	fn a_start_finds_the_chat_it_got_in_what_was_printed() {
		let (a, b) = ("0123456789abcdef0123456789abcdef", "fedcba9876543210fedcba9876543210");
		let line = |agent: &str, title: &str, chat: &str| {
			format!("4f\tstarting\tlocal\t{agent}\t{title}\tchat={chat} parent={b} cwd=/w\n")
		};
		let start = |agent: &str, title: Option<&str>| Start {
			agent: agent.into(),
			title: title.map(str::to_owned),
			prompt: "Fix chat=1\nand test".into(),
			..Start::default()
		};
		let (one, two) = (start("codex", None), start("claude", Some("Look")));
		assert_eq!(chat_of(&one, &line("codex", "Fix chat=1", a), false), Some(a));
		let json = format!("{{\"title\": \"chat\", \"chat\": \"{a}\"}}");
		assert_eq!(chat_of(&one, &json, false), Some(a));
		// The second was done first.
		let both = line("claude", "Look", b) + &line("codex", "Fix chat=1", a);
		assert_eq!((chat_of(&one, &both, true), chat_of(&two, &both, true)), (Some(a), Some(b)));
		let same = line("claude", "Look", b) + &line("claude", "Look", a);
		assert_eq!(chat_of(&two, &same, true), None, "whose is whose is not to be told");
		assert_eq!(chat_of(&one, "chat=12 chat=, no chat", false), None);
	}

	/// Naming the command isn't running it, and a script doing other work
	/// keeps its output in the shell card.
	#[test]
	fn a_script_that_does_something_else_stays_a_command() {
		for script in [
			"echo 'tern agents start --agent codex hi'",
			"rg 'tern agents start' docs",
			"cargo test && tern agents start --agent codex 'Fix it'",
			"tern agents start --help",
		] {
			assert_eq!(in_script(script), [], "{script}");
		}
	}
}
