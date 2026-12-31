//! What is typed in GitHub Copilot CLI (1.0.129): the marks and commands of
//! its command reference and of its own `/help`.
//!
//! The ones that work are those of its runtime, which it also runs over ACP;
//! what it announces to a chat is the last word, and any other it sends to
//! the model as text. Its session options (the model, the custom agent, the
//! permission mode) go through Tern's own controls.
//!
//! Left out: `/clikit`, `/tuikit`, `/ahp`, `/code` and `/code-insiders`,
//! which are GitHub's own or in no documentation, and the skills it comes
//! with, which only the model starts.

use super::{Command, Group, command, mark};

const REFERENCE: &str = "https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-command-reference#slash-commands-in-the-interactive-interface";
const KEYS: &str = "https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-command-reference#global-shortcuts-in-the-interactive-interface";
const SCHEDULES: &str =
	"https://docs.github.com/en/copilot/how-tos/copilot-cli/automate-copilot-cli/schedule-prompts";
const DELEGATE: &str =
	"https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/delegate-tasks-to-cca";
const TOOLS: &str =
	"https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/allowing-tools";
const SETTINGS: &str =
	"https://docs.github.com/en/copilot/how-tos/copilot-cli/customize-copilot/change-settings";

pub(super) const COMMANDS: &[Command] = &[
	mark("@", "file").args("FILENAME").docs(KEYS),
	mark("!", "shell").args("COMMAND").docs(KEYS),
	mark("#", "issue").args("NUMBER").terminal().docs(KEYS),
	mark("&", "hand_off").args("PROMPT").terminal().docs(DELEGATE),
	mark("$", "real_shell").terminal().docs(KEYS),
	mark("?", "quick_help").tern("/help").docs(KEYS),
	// Chats.
	command("/new", Group::Session)
		.args("[PROMPT]")
		.tern("/new")
		.docs(REFERENCE),
	command("/clear", Group::Session)
		.aka(&["/reset"])
		.args("[PROMPT]")
		.tern("/new")
		.docs(REFERENCE),
	command("/resume", Group::Session)
		.aka(&["/continue"])
		.args("[SESSION-ID]")
		.tern("/sessions")
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/chronicle#resuming-a-previous-session"),
	command("/fork", Group::Session)
		.aka(&["/branch"])
		.args("[NAME]")
		.tern("/fork")
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/chronicle#forking-a-session"),
	command("/rewind", Group::Session)
		.aka(&["/undo"])
		.tern("/rewind")
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/roll-back-changes"),
	command("/ask", Group::Session)
		.aka(&["/btw"])
		.args("[QUESTION]")
		.tern("/btw …")
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/ask-a-side-question"),
	command("/rename", Group::Session)
		.args("[NAME]")
		.tern("/rename …")
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/chronicle#renaming-a-session"),
	command("/session", Group::Session)
		.aka(&["/sessions"])
		.args("[info|checkpoints|files|plan|rename|cleanup|prune|delete|delete-all]")
		.tern("/session")
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/chronicle#viewing-details-of-a-session"),
	command("/share", Group::Session)
		.args("[link|off]")
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/chronicle#sharing-a-session"),
	command("/export", Group::Session)
		.args("[file|html|gist] [PATH]")
		.tern("/export")
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/chronicle#sharing-a-session"),
	command("/copy", Group::Session).tern("/copy").docs(REFERENCE),
	command("/remote", Group::Session)
		.args("[on|off|show]")
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/steer-remotely"),
	command("/chronicle", Group::Session)
		.args("[standup|search|tips|cost-tips|improve|reindex|skills]")
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/chronicle#using-the-chronicle-slash-command"),
	command("/cwd", Group::Session)
		.aka(&["/cd"])
		.args("[PATH]")
		.tern("/move …")
		.docs(REFERENCE),
	command("/worktree", Group::Session)
		.args("[<branch>|<task>]")
		.terminal()
		.docs(REFERENCE),
	command("/move", Group::Session)
		.args("[<branch>|<task>]")
		.terminal()
		.docs(REFERENCE),
	command("/restart", Group::Session)
		.tern("/restart")
		.docs(REFERENCE),
	command("/exit", Group::Session)
		.aka(&["/quit"])
		.args("[print]")
		.tern("/quit")
		.docs(REFERENCE),
	// The model.
	command("/model", Group::Model)
		.aka(&["/models"])
		.args("[MODEL]")
		.tern("/model …")
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/choose-a-model"),
	command("/escalate", Group::Model).args("[NOTE]"),
	// What it knows.
	command("/compact", Group::Context)
		.args("[FOCUS-INSTRUCTIONS]")
		.docs("https://docs.github.com/en/copilot/concepts/prompting-and-context/context-management#compaction"),
	command("/context", Group::Context)
		.tern("/context")
		.docs("https://docs.github.com/en/copilot/concepts/prompting-and-context/context-management#checking-your-context-usage"),
	command("/init", Group::Context)
		.args("[suppress|<instructions>]")
		.docs("https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-command-reference#project-initialization-for-copilot"),
	command("/instructions", Group::Context)
		.tern("/settings files")
		.docs(REFERENCE),
	command("/memory", Group::Context).args("[on|off|show]"),
	command("/subconscious", Group::Context).args("[run]"),
	command("/index", Group::Context).args("[status|remote]"),
	// What it may do.
	command("/permissions", Group::Permissions)
		.args("[default|assisted|allow-all|show]")
		.tern("/config")
		.docs(TOOLS),
	command("/allow-all", Group::Permissions)
		.aka(&["/yolo"])
		.args("[on|off|show]")
		.tern("/config")
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/allowing-tools#permissive-options"),
	command("/reset-allowed-tools", Group::Permissions)
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/allowing-tools#resetting-permissions"),
	command("/sandbox", Group::Permissions)
		.args("[status|policy|enable|disable|ca|config]")
		.docs("https://docs.github.com/en/copilot/how-tos/cloud-and-local-sandboxes/configuring-local-sandbox-settings#configuring-copilot-cli"),
	command("/add-dir", Group::Permissions)
		.args("PATH [--save]")
		.docs(REFERENCE),
	command("/list-dirs", Group::Permissions)
		.tern("/dirs")
		.docs(REFERENCE),
	command("/remove-dir", Group::Permissions).args("PATH"),
	// Plans and work of its own.
	command("/plan", Group::Agents).args("[PROMPT]").docs(REFERENCE),
	command("/autopilot", Group::Agents)
		.aka(&["/goal"])
		.args("[on|off|<objective>] [--max-ai-credits N]")
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/use-autopilot-mode"),
	command("/fleet", Group::Agents)
		.args("[PROMPT]")
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/speed-up-task-completion"),
	command("/delegate", Group::Agents)
		.args("[--base BRANCH] [PROMPT]")
		.terminal()
		.docs(DELEGATE),
	command("/research", Group::Agents)
		.args("TOPIC")
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/research-with-copilot-cli"),
	command("/every", Group::Agents)
		.aka(&["/loop"])
		.args("[INTERVAL] PROMPT")
		.docs(SCHEDULES),
	command("/after", Group::Agents)
		.args("DELAY PROMPT")
		.docs(SCHEDULES),
	command("/agent", Group::Agents)
		.args("[NAME]")
		.tern("/config")
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/invoke-custom-agents"),
	command("/subagents", Group::Agents)
		.aka(&["/agents"])
		.tern("/settings subagents")
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/choose-a-model#choosing-a-specific-model-for-a-subagent"),
	command("/tasks", Group::Agents).tern("/jobs").docs(REFERENCE),
	command("/workflows", Group::Agents)
		.terminal()
		.docs("https://docs.github.com/en/copilot/how-tos/use-copilot-agents/use-dynamic-workflows"),
	command("/sidekicks", Group::Agents)
		.terminal()
		.docs("https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-command-reference#sidekick-agents"),
	// Reviews and Git.
	command("/review", Group::Review)
		.args("[PROMPT]")
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/agentic-code-review"),
	command("/security-review", Group::Review)
		.args("[PROMPT]")
		.docs(REFERENCE),
	command("/rubber-duck", Group::Review)
		.args("[PROMPT]")
		.docs("https://docs.github.com/en/copilot/concepts/agent-capabilities/choosing-and-delegating-agent-work/getting-a-second-opinion"),
	command("/diff", Group::Review).tern("/git").docs(REFERENCE),
	command("/blame", Group::Review).args("<text>|<pull request>|<commit>"),
	command("/pr", Group::Review)
		.args("[view|create|fix|auto|automerge]")
		.terminal()
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/manage-pull-requests"),
	// Skills, plugins and servers.
	command("/skills", Group::Extensions)
		.args("[list|info|reload|add|remove]")
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/customize-copilot/add-skills"),
	command("/plugin", Group::Extensions)
		.args("[list]")
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/customize-copilot/plugins-finding-installing"),
	command("/mcp", Group::Extensions)
		.args("[list|show|enable|disable|reload] [SERVER-NAME]")
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/customize-copilot/add-mcp-servers#managing-mcp-servers"),
	command("/computer", Group::Extensions)
		.args("[on|off|show]")
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/computer-use"),
	command("/extensions", Group::Extensions)
		.aka(&["/extension"])
		.args("[manage|mode]")
		.terminal()
		.docs(REFERENCE),
	command("/lsp", Group::Extensions)
		.args("[show|test|reload|logs|help] [SERVER-NAME]")
		.terminal()
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/set-up-copilot-cli/add-lsp-servers"),
	command("/ide", Group::Extensions)
		.terminal()
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/connecting-vs-code#managing-the-connection-with-the-ide-slash-command"),
	// The account.
	command("/usage", Group::Account).tern("/usage").docs(REFERENCE),
	command("/limits", Group::Account)
		.args("[set max-ai-credits VALUE|unset]")
		.terminal()
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/set-session-limit"),
	command("/login", Group::Account)
		.tern("/login")
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/set-up-copilot-cli/authenticate-copilot-cli"),
	command("/logout", Group::Account)
		.tern("/logout")
		.docs(REFERENCE),
	command("/user", Group::Account)
		.args("[show|list|switch]")
		.terminal()
		.docs(REFERENCE),
	// Its own interface.
	command("/settings", Group::Interface)
		.args("[KEY]")
		.tern("/settings …")
		.docs(SETTINGS),
	command("/config", Group::Interface)
		.args("[NAME]")
		.tern("/settings …")
		.docs(SETTINGS),
	command("/experimental", Group::Interface)
		.args("[on|off|show]")
		.tern("/settings experimental")
		.docs(REFERENCE),
	command("/refine", Group::Interface)
		.args("TEXT")
		.terminal()
		.docs(REFERENCE),
	command("/voice", Group::Interface)
		.args("[on|off|models|devices]")
		.terminal()
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/voice-input"),
	command("/search", Group::Interface)
		.aka(&["/find"])
		.args("[QUERY]")
		.terminal()
		.docs(REFERENCE),
	command("/theme", Group::Interface)
		.args("[default|github|dim|high-contrast|colorblind]")
		.terminal()
		.docs(REFERENCE),
	command("/statusline", Group::Interface)
		.aka(&["/footer"])
		.terminal()
		.docs(REFERENCE),
	command("/vim", Group::Interface).terminal().docs(REFERENCE),
	command("/terminal-setup", Group::Interface)
		.terminal()
		.docs(REFERENCE),
	command("/streamer-mode", Group::Interface)
		.aka(&["/on-air"])
		.terminal()
		.docs(REFERENCE),
	command("/keep-alive", Group::Interface)
		.aka(&["/caffeinate"])
		.args("[on|off|busy|<duration>]")
		.terminal()
		.docs(REFERENCE),
	command("/environments", Group::Interface)
		.terminal()
		.docs("https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/steer-remotely"),
	command("/app", Group::Interface).terminal().docs(REFERENCE),
	// Help.
	command("/help", Group::Help).tern("/help").docs(REFERENCE),
	command("/env", Group::Help).docs(REFERENCE),
	command("/changelog", Group::Help)
		.aka(&["/release-notes"])
		.args("[summarize] [<version>|last N|since VERSION]")
		.tern("/changelog")
		.docs(REFERENCE),
	command("/version", Group::Help)
		.tern("/settings updates")
		.docs(REFERENCE),
	command("/update", Group::Help)
		.aka(&["/upgrade"])
		.args("[stable|prerelease]")
		.tern("/settings updates")
		.docs(REFERENCE),
	command("/downgrade", Group::Help)
		.args("VERSION")
		.terminal()
		.docs(REFERENCE),
	command("/feedback", Group::Help)
		.aka(&["/bug"])
		.terminal()
		.docs(REFERENCE),
	command("/diagnose", Group::Help)
		.args("[PROMPT]")
		.terminal()
		.docs(REFERENCE),
	command("/collect-debug-logs", Group::Help)
		.args("[file|gist|share] [PATH]")
		.terminal()
		.docs("https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-command-reference#collecting-and-sharing-debug-logs"),
];
