//! Mistral Vibe's commands (3.2.9 and the documentation of 2026-12-30).
//!
//! `vibe-acp` answers a dozen commands of its own and the skills a user may
//! start; any other `/word` goes to the model as a message. Three of the dozen
//! are leftovers: `/leanstall` and `/unleanstall` have nothing behind them, and
//! `/teleport` only says that it isn't there.

use super::{Command, Group, command, mark};

/// The documentation's list of commands.
const LIST: &str = "https://docs.mistral.ai/vibe/code/cli/commands-shortcuts#slash-commands";
const SESSIONS: &str =
	"https://docs.mistral.ai/vibe/code/cli/work-with-cli#continue-or-resume-sessions";
const AGENTS: &str = "https://docs.mistral.ai/vibe/code/cli/agents";
const PLUGINS: &str = "https://docs.mistral.ai/vibe/code/cli/plugins";

pub(super) const COMMANDS: &[Command] = &[
	mark("@", "mention")
		.args("<path>")
		.docs("https://docs.mistral.ai/vibe/code/cli/work-with-cli#reference-files-with"),
	mark("!", "shell")
		.args("<command>")
		.docs("https://docs.mistral.ai/vibe/code/cli/work-with-cli#run-shell-commands-with"),
	// Chats.
	command("/clear", Group::Session)
		.aka(&["/new"])
		.args("[prompt]")
		.tern("/new")
		.docs(LIST),
	command("/resume", Group::Session)
		.aka(&["/continue"])
		.tern("/sessions")
		.docs(SESSIONS),
	command("/sessions", Group::Session)
		.tern("/sessions")
		.docs(SESSIONS),
	command("/branch", Group::Session)
		.aka(&["/fork"])
		.tern("/fork")
		.docs(SESSIONS),
	command("/rewind", Group::Session)
		.tern("/rewind")
		.docs(SESSIONS),
	command("/retry", Group::Session)
		.args("[instructions]")
		.tern("/retry")
		.docs(LIST),
	command("/rename", Group::Session)
		.args("<title>")
		.tern("/rename …")
		.docs(LIST),
	command("/cd", Group::Session)
		.args("[path]")
		.tern("/move …")
		.docs(SESSIONS),
	command("/btw", Group::Session)
		.args("[question]")
		.tern("/btw …")
		.docs("https://docs.mistral.ai/vibe/code/cli/work-with-cli#ask-a-side-question-with-btw"),
	command("/storage", Group::Session).terminal().docs(LIST),
	command("/teleport", Group::Session).gone(),
	command("/exit", Group::Session).tern("/quit").docs(LIST),
	// The model.
	command("/model", Group::Model).tern("/model …").docs(LIST),
	command("/thinking", Group::Model)
		.aka(&["/effort"])
		.args("[level]")
		.tern("/effort …")
		.docs(LIST),
	// What it knows.
	command("/compact", Group::Context)
		.args("[instructions]")
		.docs(LIST),
	command("/context", Group::Context)
		.tern("/context")
		.docs(LIST),
	command("/scratchpad", Group::Context).terminal().docs(LIST),
	// What it may do.
	command("/trusted-folders", Group::Permissions)
		.terminal()
		.docs("https://docs.mistral.ai/vibe/code/safety-approvals-permissions#trusted-folders"),
	// Agents, goals and what repeats.
	command("/agent", Group::Agents)
		.args("[name]")
		.tern("/config")
		.docs(AGENTS),
	command("/goal", Group::Agents)
		.args("[<objective>|edit|pause|resume|clear]")
		.terminal()
		.docs("https://docs.mistral.ai/vibe/code/cli/work-with-cli#work-toward-a-goal"),
	command("/loop", Group::Agents)
		.args("[schedule] [prompt]")
		.terminal()
		.docs("https://docs.mistral.ai/vibe/code/cli/work-with-cli#schedule-loops"),
	command("/leanstall", Group::Agents).gone(),
	command("/unleanstall", Group::Agents).gone(),
	// Git.
	command("/pr", Group::Review)
		.terminal()
		.docs("https://docs.mistral.ai/vibe/code/cli/work-with-cli#status-rail"),
	command("/vibe:worktree", Group::Review).args("[request]"),
	// Skills, plugins, hooks and servers.
	command("/mcp", Group::Extensions)
		.args("[status|login|logout] [alias]")
		.docs("https://docs.mistral.ai/vibe/code/cli/mcp-servers#sign-in-to-oauth-servers"),
	command("/connectors", Group::Extensions)
		.tern("/settings extensions")
		.docs("https://docs.mistral.ai/vibe/code/cli/connectors#manage-connectors"),
	command("/skills", Group::Extensions)
		.terminal()
		.docs("https://docs.mistral.ai/vibe/code/cli/skills"),
	command("/plugins", Group::Extensions)
		.terminal()
		.docs(PLUGINS),
	command("/reload-plugins", Group::Extensions)
		.terminal()
		.docs("https://docs.mistral.ai/vibe/code/cli/plugins#pinned-plugins"),
	command("/hooks", Group::Extensions)
		.terminal()
		.docs("https://docs.mistral.ai/vibe/code/cli/hooks"),
	command("/reload", Group::Extensions).docs(LIST),
	command("/vibe:import", Group::Extensions).args("[request]"),
	command("/vibe:skill-creator", Group::Extensions).args("[request]"),
	command("/vibe:create-plugin", Group::Extensions)
		.args("[request]")
		.docs("https://docs.mistral.ai/vibe/code/cli/plugins#create-a-plugin"),
	// The account.
	command("/usage", Group::Account).tern("/usage").docs(LIST),
	command("/login", Group::Account)
		.tern("/login")
		.docs("https://docs.mistral.ai/vibe/code/cli#sign-in-or-use-an-api-key"),
	command("/logout", Group::Account)
		.tern("/logout")
		.docs(LIST),
	command("/whoami", Group::Account).terminal().docs(LIST),
	command("/org", Group::Account)
		.aka(&["/workspace"])
		.terminal()
		.docs(LIST),
	command("/data-retention", Group::Account).docs(LIST),
	// Its own interface.
	command("/config", Group::Interface)
		.tern("/settings")
		.docs("https://docs.mistral.ai/vibe/code/cli/configuration#open-your-configuration-file"),
	command("/copy", Group::Interface).tern("/copy").docs(LIST),
	command("/paste-image", Group::Interface)
		.terminal()
		.docs(LIST),
	command("/find", Group::Interface)
		.args("[query]")
		.terminal()
		.docs(LIST),
	command("/raw", Group::Interface)
		.args("[on|off]")
		.terminal()
		.docs(LIST),
	command("/theme", Group::Interface).terminal().docs(LIST),
	command("/voice", Group::Interface).terminal().docs(LIST),
	// Help.
	command("/help", Group::Help).tern("/help").docs(LIST),
	command("/status", Group::Help).tern("/session").docs(LIST),
	command("/release-notes", Group::Help)
		.aka(&["/whatsnew"])
		.tern("/changelog")
		.docs(LIST),
	command("/proxy-setup", Group::Help)
		.args("[KEY [value]]")
		.docs(LIST),
	// Tern's own `/log` hides the agent's, which goes by two slashes.
	command("/log", Group::Help).tern("//log").docs(LIST),
	command("/log-level", Group::Help)
		.tern("/settings privacy")
		.docs(LIST),
	command("/debug", Group::Help).terminal().docs(LIST),
	command("/stress", Group::Help)
		.args("[entries]")
		.terminal()
		.docs(LIST),
];
