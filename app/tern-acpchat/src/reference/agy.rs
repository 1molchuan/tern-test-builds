//! What can be typed in Antigravity's terminal interface (`agy` 1.6.4 and the
//! documentation of 2026-12-30).
//!
//! `agy acp` tells a chat fewer of the commands the smaller the plan is:
//! `/boost` and `/teamwork` need a paid one.

use super::{
	Command,
	Group::{
		Account, Agents, Context, Extensions, Help, Interface, Model, Permissions, Review, Session,
	},
	command, mark,
};

pub(super) const COMMANDS: &[Command] = &[
	mark("@", "file").docs("https://antigravity.google/docs/at-mentions?tab=cli"),
	mark("!", "shell").docs("https://antigravity.google/docs/cli/using#quick-tips"),
	mark("?", "shortcuts")
		.tern("/help")
		.docs("https://antigravity.google/docs/cli/using#quick-tips"),
	command("/clear", Session)
		.aka(&["/new"])
		.tern("/new")
		.docs("https://antigravity.google/docs/cli/reference#core-slash-commands"),
	command("/resume", Session)
		.args("[id]")
		.aka(&["/switch", "/conversation"])
		.tern("/sessions")
		.docs("https://antigravity.google/docs/cli/commands/resume"),
	command("/fork", Session)
		.args("[project_id]")
		.aka(&["/branch"])
		.tern("/fork")
		.docs("https://antigravity.google/docs/fork?tab=cli"),
	command("/rewind", Session)
		.aka(&["/undo"])
		.tern("/rewind")
		.docs(
			"https://antigravity.google/docs/cli/conversations#rewinding-a-conversation-with-rewind",
		),
	command("/rename", Session)
		.args("<name>")
		.tern("/rename …")
		.docs(UTILITIES),
	command("/projects", Session)
		.terminal()
		.docs("https://antigravity.google/docs/projects?tab=cli"),
	command("/detach", Session)
		.terminal()
		.docs("https://antigravity.google/docs/cli/agent-view#detach-and-reattach"),
	command("/exit", Session)
		.aka(&["/quit"])
		.tern("/quit")
		.docs("https://antigravity.google/docs/cli/reference#core-slash-commands"),
	command("/model", Model)
		.args("[model] [prompt]")
		.tern("/model …")
		.docs("https://antigravity.google/docs/models"),
	command("/effort", Model)
		.args("[low|medium|high|xhigh|max]")
		.tern("/effort …")
		.docs("https://antigravity.google/docs/cli/commands/effort"),
	command("/compact", Context)
		.args("[message]")
		.docs("https://antigravity.google/docs/commands/compact"),
	command("/context", Context)
		.tern("/context")
		.docs("https://antigravity.google/docs/cli/commands/context"),
	command("/add-dir", Context)
		.args("<path>")
		.tern("/add-dir …")
		.docs(TOOLS),
	command("/learn", Context)
		.args("[instruction]")
		.docs("https://antigravity.google/docs/commands/learn"),
	command("/permissions", Permissions)
		.tern("/settings permissions")
		.docs("https://antigravity.google/docs/cli/commands/permissions"),
	command("/plan", Agents)
		.args("[task]")
		.docs("https://antigravity.google/docs/plan"),
	command("/grill-me", Agents)
		.args("[task]")
		.docs("https://antigravity.google/docs/commands/grill-me"),
	command("/goal", Agents)
		.args("<objective>")
		.docs("https://antigravity.google/docs/commands/goal"),
	command("/boost", Agents)
		.args("<task>")
		.docs("https://antigravity.google/docs/boost"),
	command("/swarm", Agents)
		.args("<task>")
		.docs("https://antigravity.google/docs/swarm"),
	command("/teamwork", Agents)
		.args("<task>")
		.docs("https://antigravity.google/docs/teamwork"),
	command("/run-workflow", Agents)
		.args("[task]")
		.docs("https://antigravity.google/docs/dynamic-workflows"),
	command("/schedule", Agents)
		.args("<when> <task>")
		.docs("https://antigravity.google/docs/commands/schedule"),
	command("/browser", Agents)
		.args("<task>")
		.docs("https://antigravity.google/docs/commands/browser"),
	command("/agents", Agents)
		.tern("/agents")
		.docs("https://antigravity.google/docs/cli/commands/agents"),
	command("/tasks", Agents).tern("/jobs").docs(TOOLS),
	command("/btw", Agents)
		.args("<query>")
		.tern("/btw …")
		.docs("https://antigravity.google/docs/commands/btw"),
	command("/diff", Review)
		.tern("/git")
		.docs("https://antigravity.google/docs/cli/commands/diff"),
	command("/artifact", Review)
		.tern("/plan-review")
		.docs(TOOLS),
	command("/skills", Extensions)
		.args("[reload]")
		.terminal()
		.docs("https://antigravity.google/docs/skills?tab=cli#slash-commands-and-live-reload"),
	command("/plugin", Extensions)
		.args("[install|uninstall|enable|disable|list]")
		.aka(&["/plugins"])
		.tern("!agy plugin …")
		.docs("https://antigravity.google/docs/plugins?tab=cli"),
	command("/hooks", Extensions)
		.terminal()
		.docs("https://antigravity.google/docs/hooks?tab=cli"),
	command("/mcp", Extensions)
		.tern("/settings mcp")
		.docs("https://antigravity.google/docs/mcp?tab=cli"),
	command("/agy-customizations", Extensions)
		.args("[request]")
		.docs("https://antigravity.google/docs/commands/agy-customizations"),
	command("/migrate-agent-settings", Extensions)
		.terminal()
		.docs(UTILITIES),
	command("/usage", Account)
		.aka(&["/quota"])
		.tern("/usage")
		.docs("https://antigravity.google/docs/cli/commands/usage"),
	command("/credits", Account)
		.terminal()
		.docs("https://antigravity.google/docs/cli/commands/credits"),
	command("/upgrade", Account).terminal(),
	command("/logout", Account).tern("/logout").docs(UTILITIES),
	command("/credentials", Account)
		.args("[list|delete <credential-id>]")
		.aka(&["/creds"])
		.terminal()
		.docs("https://antigravity.google/docs/remote-agents?tab=cli"),
	command("/config", Interface)
		.aka(&["/settings"])
		.tern("/settings")
		.docs("https://antigravity.google/docs/settings?tab=cli"),
	command("/keybindings", Interface)
		.terminal()
		.docs("https://antigravity.google/docs/settings?tab=cli#keybindings-configuration"),
	command("/statusline", Interface)
		.args("[on|off|delete|help|<command>]")
		.terminal()
		.docs("https://antigravity.google/docs/cli/commands/statusline"),
	command("/theme", Interface)
		.args("[<scheme>|import|new|delete]")
		.terminal()
		.docs("https://antigravity.google/docs/themes?tab=cli"),
	command("/thinking", Interface)
		.args("[on|off]")
		.terminal()
		.docs(UTILITIES),
	command("/title", Interface)
		.args("[on|off]")
		.terminal()
		.docs("https://antigravity.google/docs/cli/commands/title"),
	command("/copy", Interface)
		.args("[<n>|btw]")
		.tern("/copy")
		.docs(UTILITIES),
	command("/open", Interface)
		.args("<path>")
		.terminal()
		.docs(TOOLS),
	command("/remote-control", Interface)
		.args("[on|off]")
		.terminal()
		.docs("https://antigravity.google/docs/remote-control?tab=cli"),
	command("/voice", Interface)
		.args("[live|dictate]")
		.terminal()
		.docs("https://antigravity.google/docs/cli/commands/voice"),
	command("/record", Interface)
		.terminal()
		.docs("https://antigravity.google/docs/cli/commands/voice#dictating-a-prompt"),
	command("/antigravity-guide", Help)
		.args("[question]")
		.docs("https://antigravity.google/docs/commands/antigravity-guide"),
	command("/help", Help)
		.tern("/help")
		.docs("https://antigravity.google/docs/cli/reference#core-slash-commands"),
	command("/changelog", Help)
		.tern("/changelog")
		.docs("https://antigravity.google/docs/cli/commands/changelog"),
	command("/feedback", Help).terminal().docs(UTILITIES),
];

/// The part of its reference on tools and the workspace.
const TOOLS: &str =
	"https://antigravity.google/docs/cli/reference#tools-workspace-and-automation-slash-commands";

/// The part of its reference on the account, looks and the rest.
const UTILITIES: &str = "https://antigravity.google/docs/cli/reference#account-appearance-voice-and-utility-slash-commands";
