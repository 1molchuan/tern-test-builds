//! `OpenCode`'s commands (2.4.0 to 2.7.0). Few of them reach it over ACP:
//! `init`, `review`, `goal`, `automation`, `compact`, the user's own, MCP
//! prompts and, from 2.4.3, skills. The others are its terminal interface's.

use super::{Command, Group, command, mark};

pub(super) const COMMANDS: &[Command] = &[
	mark("!", "shell")
		.args("<command>")
		.docs("https://opencode.ai/docs/cli/tui/#shell"),
	mark("@", "file")
		.args("<path>")
		.docs("https://opencode.ai/docs/cli/tui/#context"),
	command("/new", Group::Session)
		.tern("/new")
		.docs("https://opencode.ai/docs/cli/tui/#sessions"),
	command("/clear", Group::Session).tern("/new"),
	command("/sessions", Group::Session)
		.aka(&["/resume", "/continue"])
		.tern("/sessions")
		.docs("https://opencode.ai/docs/cli/tui/#sessions"),
	command("/open", Group::Session)
		.aka(&["/projects", "/project"])
		.tern("/sessions")
		.docs("https://opencode.ai/docs/cli/tui/#projects-and-directories"),
	command("/fork", Group::Session).tern("/fork"),
	command("/rename", Group::Session)
		.args("[title]")
		.tern("/rename …"),
	command("/undo", Group::Session)
		.tern("/rewind")
		.docs("https://opencode.ai/docs/snapshots/"),
	command("/redo", Group::Session)
		.terminal()
		.docs("https://opencode.ai/docs/snapshots/"),
	command("/timeline", Group::Session).terminal(),
	command("/find", Group::Session).terminal(),
	command("/btw", Group::Session)
		.aka(&["/side"])
		.args("<question>")
		.tern("/btw …")
		.docs("https://opencode.ai/docs/cli/tui/#side-questions"),
	command("/copy", Group::Session).tern("/copy"),
	command("/export", Group::Session).tern("/export"),
	command("/cd", Group::Session)
		.args("<directory>")
		.tern("/move …"),
	command("/exit", Group::Session)
		.aka(&["/quit", "/q"])
		.tern("/quit"),
	command("/models", Group::Model)
		.tern("/model")
		.docs("https://opencode.ai/docs/models/"),
	command("/variants", Group::Model)
		.aka(&["/thinking", "/effort"])
		.tern("/effort")
		.docs("https://opencode.ai/docs/models/#variants"),
	command("/compact", Group::Context).docs("https://opencode.ai/docs/compaction/"),
	command("/init", Group::Context)
		.args("[instructions]")
		.docs("https://opencode.ai/docs/instructions/"),
	command("/agents", Group::Agents)
		.tern("/mode")
		.docs("https://opencode.ai/docs/agents/"),
	command("/goal", Group::Agents).args("[<objective>|pause|resume|clear]"),
	command("/automation", Group::Agents).args("[request]"),
	command("/review", Group::Review).args("[commit, branch or pull request]"),
	command("/diff", Group::Review).tern("/git"),
	command("/worktrees", Group::Review).terminal(),
	Command { group: Group::Extensions, ..mark("/<command>", "custom") }
		.args("[arguments]")
		.docs("https://opencode.ai/docs/commands/"),
	Command { group: Group::Extensions, ..mark("/<skill>", "skill") }
		.args("[prompt]")
		.docs("https://opencode.ai/docs/cli/acp/#commands"),
	Command { group: Group::Extensions, ..mark("/<server>:<prompt>", "prompt") }.args("[arguments]"),
	command("/skills", Group::Extensions)
		.terminal()
		.docs("https://opencode.ai/docs/skills/"),
	command("/mcps", Group::Extensions)
		.tern("/settings mcp")
		.docs("https://opencode.ai/docs/mcp-servers/"),
	command("/plugins", Group::Extensions)
		.tern("/settings extensions")
		.docs("https://opencode.ai/docs/plugins/"),
	command("/connect", Group::Account)
		.aka(&["/login", "/auth"])
		.tern("/login")
		.docs("https://opencode.ai/docs/cli/providers/"),
	command("/usage", Group::Account).tern("/usage"),
	command("/stats", Group::Account)
		.terminal()
		.docs("https://opencode.ai/docs/cli/commands/#stats"),
	command("/settings", Group::Interface)
		.tern("/settings")
		.docs("https://opencode.ai/docs/cli/config/"),
	command("/editor", Group::Interface)
		.terminal()
		.docs("https://opencode.ai/docs/cli/tui/#editor"),
	command("/themes", Group::Interface).terminal(),
	command("/terminal", Group::Interface).terminal(),
	command("/pair", Group::Interface)
		.aka(&["/web"])
		.terminal()
		.docs("https://opencode.ai/docs/cli/commands/#pair"),
	command("/help", Group::Help).tern("/help"),
	command("/status", Group::Help)
		.terminal()
		.docs("https://opencode.ai/docs/cli/commands/#mcp"),
	command("/debug", Group::Help).tern("/session"),
	command("/highlights", Group::Help)
		.tern("/changelog")
		.docs("https://opencode.ai/docs/cli/tui/#commands"),
	command("/update", Group::Help)
		.tern("/settings updates")
		.docs("https://opencode.ai/docs/cli/commands/#upgrade"),
	command("/reload", Group::Help)
		.terminal()
		.docs("https://opencode.ai/docs/cli/commands/#reload"),
	command("/restart", Group::Help).tern("/restart"),
];
