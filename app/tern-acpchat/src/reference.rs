//! What can be typed in the agents' own interfaces, and what of it works in a
//! chat of Tern's: commands with their arguments, words an agent acts on and
//! marks such as `!`.
//!
//! An agent tells a chat its commands' names and a line on each, but not the
//! ones that only its terminal interface has: those it takes for a message,
//! which costs a turn. So each built-in agent has a table of all of them,
//! after its documentation and its source. It says what to type here in place
//! of one that Tern has itself ([`Here::Tern`]), which one there is no use in
//! typing ([`Here::Terminal`]), and where the documentation is.
//!
//! The words are in `locales/commands-<agent>.toml`: `<agent>_commands.<id>`
//! says in a line what one does and `<id>_about` what to know to use it well;
//! the id is the name without its `/` ([`Command::id`]).

use std::borrow::Cow;

mod agy;
mod claude;
mod codex;
mod copilot;
mod opencode;
mod vibe;

/// Something to type.
#[derive(Clone, Copy, Debug)]
pub struct Command {
	/// What is typed: `/goal`, a word (`ultracode`) or a mark (`!`).
	pub name:    &'static str,
	/// The id of its texts where the name is none.
	mark:        &'static str,
	/// Its other names, typed alike.
	pub aliases: &'static [&'static str],
	/// What follows it, as the documentation writes it: `[on|off]`,
	/// `<objective>`.
	pub args:    &'static str,
	/// The part of the reference it is in.
	pub group:   Group,
	/// What it does typed here.
	pub here:    Here,
	/// Where the agent documents it; empty when it does not.
	pub docs:    &'static str,
}

/// What something to type does in a chat of Tern's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Here {
	/// What it does in the agent's own interface, while the agent tells the chat
	/// of it ([`Command::left_out`]).
	Works,
	/// The same, though the agent never tells of it.
	Untold,
	/// Tern does it: this runs in its place, with what was typed after it
	/// where it ends in `…`.
	Tern(&'static str),
	/// Nothing: only the agent's own interface has it, unless the agent tells
	/// the chat of it.
	Terminal,
	/// Nothing: the agent dropped it, though it may still tell of it.
	Gone,
}

/// A part of the reference, in its order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Group {
	/// Words and marks in a message.
	Typing,
	/// Starting, naming, leaving and going back in chats.
	Session,
	/// The model, how hard it thinks and how fast it answers.
	Model,
	/// What the model knows: files, memory, compaction, usage.
	Context,
	/// What the agent may do.
	Permissions,
	/// Plans, goals, subagents, workflows and what repeats.
	Agents,
	/// Reviewing, and working with Git.
	Review,
	/// Skills, plugins, hooks and MCP servers.
	Extensions,
	/// Signing in, plans and usage limits.
	Account,
	/// How the agent's own interface looks and is used.
	Interface,
	/// Help, diagnostics and news.
	Help,
}

impl Group {
	/// Every part, in order.
	pub const ALL: [Self; 11] = [
		Self::Typing,
		Self::Session,
		Self::Model,
		Self::Context,
		Self::Permissions,
		Self::Agents,
		Self::Review,
		Self::Extensions,
		Self::Account,
		Self::Interface,
		Self::Help,
	];

	/// Its id.
	pub const fn id(self) -> &'static str {
		match self {
			Self::Typing => "typing",
			Self::Session => "session",
			Self::Model => "model",
			Self::Context => "context",
			Self::Permissions => "permissions",
			Self::Agents => "agents",
			Self::Review => "review",
			Self::Extensions => "extensions",
			Self::Account => "account",
			Self::Interface => "interface",
			Self::Help => "help",
		}
	}

	/// Its name.
	pub fn label(self) -> Cow<'static, str> {
		crate::i18n::t(&format!("reference.group_{}", self.id()))
	}

	/// Its icon.
	pub const fn icon(self) -> &'static str {
		match self {
			Self::Typing => "keyboard",
			Self::Session => "message",
			Self::Model => "cpu",
			Self::Context => "layers",
			Self::Permissions => "shield",
			Self::Agents => "workflow",
			Self::Review => "diff",
			Self::Extensions => "puzzle",
			Self::Account => "user",
			Self::Interface => "terminal",
			Self::Help => "help",
		}
	}
}

/// Command `name` (`/goal`) of `group`, which works here.
const fn command(name: &'static str, group: Group) -> Command {
	Command { name, mark: "", aliases: &[], args: "", group, here: Here::Works, docs: "" }
}

/// A mark such as `!`, its texts under `id`.
const fn mark(name: &'static str, id: &'static str) -> Command {
	Command {
		name,
		mark: id,
		aliases: &[],
		args: "",
		group: Group::Typing,
		here: Here::Works,
		docs: "",
	}
}

impl Command {
	/// It takes `args`, as the documentation writes them.
	const fn args(mut self, args: &'static str) -> Self {
		self.args = args;
		self
	}

	/// It is typed so too.
	const fn aka(mut self, aliases: &'static [&'static str]) -> Self {
		self.aliases = aliases;
		self
	}

	/// Tern does it: `line` runs in its place.
	const fn tern(mut self, line: &'static str) -> Self {
		self.here = Here::Tern(line);
		self
	}

	/// It works, though the agent does not tell a chat of it.
	const fn untold(mut self) -> Self {
		self.here = Here::Untold;
		self
	}

	/// Only the agent's own interface has it.
	const fn terminal(mut self) -> Self {
		self.here = Here::Terminal;
		self
	}

	/// The agent dropped it.
	const fn gone(mut self) -> Self {
		self.here = Here::Gone;
		self
	}

	/// It is documented at `url`.
	const fn docs(mut self, url: &'static str) -> Self {
		self.docs = url;
		self
	}

	/// The id of its texts.
	pub fn id(&self) -> &'static str {
		if self.mark.is_empty() {
			self.name.trim_start_matches('/')
		} else {
			self.mark
		}
	}

	/// Whether it is typed as `name` (`/quit`).
	pub fn is(&self, name: &str) -> bool {
		self.name == name || self.aliases.contains(&name)
	}

	/// Whether the agent told the chat of it, by any of its names: `told` are
	/// the commands it told of, without their `/`.
	pub fn told<'t>(&self, told: impl IntoIterator<Item = &'t str>) -> bool {
		let mut names = told.into_iter();
		names.any(|told| {
			let mut own = std::iter::once(&self.name).chain(self.aliases);
			own.any(|own| own.strip_prefix('/') == Some(told))
		})
	}

	/// Whether the agent has it but not now: it is none of the commands it
	/// `told` the chat of. It needs another version, plan or sign-in then, and
	/// the agent would take it for a message.
	pub fn left_out<'t>(&self, told: impl IntoIterator<Item = &'t str>) -> bool {
		let pattern = self.name.contains('<') || self.name.ends_with(':');
		if self.here != Here::Works || !self.name.starts_with('/') || pattern {
			return false;
		}
		let mut told = told.into_iter().peekable();
		// Nothing yet: the list comes after the session opened.
		told.peek().is_some() && !self.told(told)
	}

	/// Why it does nothing in a chat with the agent called `agent`, which
	/// `told` it of these; `None` when it does something.
	pub fn refusal<'t>(
		&self,
		agent: &str,
		told: impl IntoIterator<Item = &'t str>,
	) -> Option<String> {
		match self.here {
			Here::Gone => Some(stencil_i18n::tr!("reference.dropped", agent = agent)),
			Here::Terminal => {
				(!self.told(told)).then(|| stencil_i18n::tr!("reference.only_there", agent = agent))
			},
			Here::Works => self
				.left_out(told)
				.then(|| stencil_i18n::tr!("reference.left_out", agent = agent)),
			Here::Untold | Here::Tern(_) => None,
		}
	}
}

/// The words a command's first argument can be, where `args` lists them
/// (`[on|off]`): those between bars that are words, not `<something>`.
pub fn words(args: &str) -> Vec<&str> {
	let first = args.split_whitespace().next().unwrap_or_default();
	if !first.contains('|') {
		return Vec::new();
	}
	first
		.trim_matches(['[', ']', '(', ')', '…'])
		.split('|')
		.filter(|word| {
			let plain = |c: char| c.is_ascii_alphanumeric() || "-_.:".contains(c);
			!word.is_empty() && word.chars().all(plain)
		})
		.collect()
}

/// What can be typed in the interface of built-in agent `agent`.
pub fn commands(agent: &str) -> &'static [Command] {
	match agent {
		"claude" => claude::COMMANDS,
		"codex" => codex::COMMANDS,
		"copilot" => copilot::COMMANDS,
		"agy" => agy::COMMANDS,
		"opencode" => opencode::COMMANDS,
		"vibe" => vibe::COMMANDS,
		_ => &[],
	}
}

/// What typing `name` (`/goal`) means to built-in agent `agent`, when its
/// table has it.
pub fn find(agent: &str, name: &str) -> Option<&'static Command> {
	commands(agent).iter().find(|command| command.is(name))
}

/// What `command` of `agent` does, in a line.
pub fn summary(agent: &str, command: &Command) -> Cow<'static, str> {
	crate::i18n::t(&format!("{agent}_commands.{}", command.id()))
}

/// What to know of `command` of `agent` to use it well.
pub fn about(agent: &str, command: &Command) -> Option<Cow<'static, str>> {
	let key = format!("{agent}_commands.{}_about", command.id());
	crate::i18n::has(&key).then(|| crate::i18n::t(&key))
}

#[cfg(test)]
mod tests {
	use std::collections::{HashMap, HashSet};

	use super::*;

	/// The agents with a table, and the file of its words.
	const AGENTS: [(&str, &str); 6] = [
		("claude", include_str!("../locales/commands-claude.toml")),
		("codex", include_str!("../locales/commands-codex.toml")),
		("copilot", include_str!("../locales/commands-copilot.toml")),
		("agy", include_str!("../locales/commands-agy.toml")),
		("opencode", include_str!("../locales/commands-opencode.toml")),
		("vibe", include_str!("../locales/commands-vibe.toml")),
	];

	/// The keys of `file` and the languages each is in.
	fn texts(file: &str) -> HashMap<String, Vec<&str>> {
		let mut texts: HashMap<String, Vec<&str>> = HashMap::new();
		let mut key = String::new();
		for line in file.lines() {
			if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
				key = name.replace('"', "");
			} else if let Some((language, _)) = line.split_once(" = ") {
				texts.entry(key.clone()).or_default().push(language);
			}
		}
		texts
	}

	#[test]
	fn every_command_is_told_in_the_three_languages_and_no_text_is_left_over() {
		for (agent, file) in AGENTS {
			let mut texts = texts(file);
			for command in commands(agent) {
				let id = command.id();
				for (id, needed) in [(id.to_owned(), true), (format!("{id}_about"), false)] {
					let Some(languages) = texts.remove(&format!("{agent}_commands.{id}")) else {
						assert!(!needed, "{agent}: nothing says what {id} does");
						continue;
					};
					for language in ["en", "zh-Hans", "zh-Hant"] {
						assert!(languages.contains(&language), "{agent} {id}: no {language}");
					}
				}
			}
			assert!(texts.is_empty(), "{agent}: {:?}", texts.keys());
		}
	}

	#[test]
	fn the_tables_are_sound() {
		for (agent, _) in AGENTS {
			let mut names = HashSet::new();
			for command in commands(agent) {
				for name in std::iter::once(&command.name).chain(command.aliases) {
					assert!(names.insert(*name), "{agent}: {name} twice");
				}
				let slash = command.name.starts_with('/');
				assert!(slash || command.group == Group::Typing, "{agent}: {}", command.name);
				assert!(!command.name.contains(' '), "{agent}: {}", command.name);
				let documented = command.docs.is_empty() || command.docs.starts_with("https://");
				assert!(documented, "{agent}: {}", command.docs);
				if let Here::Tern(line) = command.here {
					assert!(line.starts_with('/') || line.starts_with('!'), "{agent}: {line}");
				}
			}
		}
	}

	#[test]
	fn a_command_the_agent_does_not_tell_of_is_left_out_once_it_told_of_others() {
		let ship = command("/ship", Group::Review).aka(&["/send"]);
		assert!(!ship.left_out([]), "the list has not come yet");
		assert!(ship.left_out(["init"]));
		assert!(!ship.left_out(["init", "send"]));
		assert!(!ship.untold().left_out(["init"]));
		assert!(!mark("/mcp:", "prompt").left_out(["init"]), "a name to fill in");
		assert!(!mark("!", "shell").left_out(["init"]));
	}

	#[test]
	fn what_the_agent_tells_of_works_but_for_what_it_dropped() {
		let there = command("/vim", Group::Interface).terminal();
		assert!(there.refusal("Agent", ["init"]).is_some());
		assert!(there.refusal("Agent", ["vim"]).is_none(), "a newer agent has it");
		assert!(there.gone().refusal("Agent", ["vim"]).is_some());
		let works = command("/init", Group::Context).aka(&["/setup"]);
		assert!(works.refusal("Agent", []).is_none(), "the list has not come yet");
		assert!(works.refusal("Agent", ["vim"]).is_some());
		assert!(works.refusal("Agent", ["setup"]).is_none(), "by another name");
		assert!(works.tern("/setup").refusal("Agent", ["vim"]).is_none());
	}

	#[test]
	fn an_arguments_words_are_those_the_documentation_lists() {
		assert_eq!(words("[on|off]"), ["on", "off"]);
		assert_eq!(words("[low|medium|high] [now]"), ["low", "medium", "high"]);
		assert_eq!(words("<name>|--all"), ["--all"]);
		assert!(words("[objective]").is_empty());
	}
}
