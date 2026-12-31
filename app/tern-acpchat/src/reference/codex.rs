//! What can be typed in Codex's interfaces: codex-cli 0.180.0, the `ChatGPT`
//! desktop app and the documentation of 2026-12-30.
//!
//! Through the adapter (codex-acp 2.18.0) only `/plan`, `/mcp`, `/skills`,
//! `/status`, `/review`, `/review-branch`, `/review-commit`, `/compact`,
//! `/goal`, `/rename`, `/logout` and the skills (`$name`) exist. Codex would
//! take any other for a message.
//!
//! Left out: `$<app>`, which may not select an app here, and the skill
//! `$match-settings-to-the-task`, whose tools a chat may not have.

use super::{
	Command,
	Group::{
		Account, Agents, Context, Extensions, Help, Interface, Model, Permissions, Review, Session,
	},
	command, mark,
};

/// A part of the page on the command line's commands.
macro_rules! cli {
	($part:literal) => {
		concat!("https://learn.chatgpt.com/docs/developer-commands?surface=cli#", $part)
	};
}

/// The page on the desktop app's commands.
const DESKTOP: &str =
	"https://learn.chatgpt.com/docs/reference/slash-commands#available-slash-commands";
const SKILLS: &str = "https://learn.chatgpt.com/docs/build-skills#how-chatgpt-and-codex-use-skills";
const INSTALL_SKILLS: &str =
	"https://learn.chatgpt.com/docs/build-skills#install-curated-skills-for-local-use";

pub(super) const COMMANDS: &[Command] = &[
	mark("$", "skill").args("<skill> [text]").docs(SKILLS),
	mark("@", "file")
		.args("<file>")
		.docs(cli!("interactive-shortcuts")),
	mark("!", "shell")
		.args("<command>")
		.docs(cli!("interactive-shortcuts")),
	mark("$imagegen", "imagegen").args("[text]").docs(SKILLS),
	mark("$openai-docs", "openai_docs")
		.args("[text]")
		.docs(SKILLS),
	mark("$skill-creator", "skill_creator")
		.args("[text]")
		.docs(SKILLS),
	mark("$skill-installer", "skill_installer")
		.args("[text]")
		.docs(INSTALL_SKILLS),
	mark("$review-agent", "review_agent")
		.args("[text]")
		.docs(SKILLS),
	mark("$create-statusline", "create_statusline")
		.args("[text]")
		.terminal()
		.docs(SKILLS),
	mark("/prompts:", "prompts")
		.args("<name>")
		.gone()
		.docs("https://learn.chatgpt.com/docs/custom-prompts"),
	command("/new", Session)
		.args("[name]")
		.tern("/new")
		.docs(cli!("start-a-new-chat-with-new")),
	command("/clear", Session)
		.args("[name]")
		.tern("/new")
		.docs(cli!("clear-the-terminal-and-start-a-new-chat-with-clear")),
	command("/resume", Session)
		.tern("/sessions")
		.docs(cli!("resume-a-saved-chat-with-resume")),
	command("/agents", Session)
		.tern("/sessions")
		.docs(cli!("manage-chats-with-agents")),
	command("/fork", Session)
		.tern("/fork")
		.docs(cli!("fork-the-current-chat-with-fork")),
	command("/side", Session)
		.args("[prompt]")
		.aka(&["/btw"])
		.tern("/btw …")
		.docs(cli!("start-a-side-chat-with-side")),
	command("/rename", Session)
		.args("[name]")
		.tern("/rename …")
		.docs(cli!("rename-the-current-chat-with-rename")),
	command("/archive", Session)
		.tern("/delete")
		.docs(cli!("archive-the-current-session-with-archive")),
	command("/delete", Session)
		.tern("/delete")
		.docs(cli!("delete-the-current-session-with-delete")),
	command("/copy", Session)
		.tern("/copy")
		.docs(cli!("copy-the-latest-response-with-copy")),
	command("/export", Session)
		.args("[file]")
		.tern("/export …")
		.docs(cli!("export-a-conversation-with-export")),
	command("/cd", Session)
		.args("[path]")
		.tern("/move …")
		.docs(cli!("change-directories-with-cd")),
	command("/pwd", Session)
		.aka(&["/cwd"])
		.tern("/session")
		.docs(cli!("change-directories-with-cd")),
	command("/worktree", Session)
		.terminal()
		.docs(cli!("continue-in-a-worktree-with-worktree")),
	command("/app", Session)
		.terminal()
		.docs(cli!("continue-in-the-desktop-app-with-app")),
	command("/quit", Session)
		.aka(&["/exit"])
		.tern("/quit")
		.docs(cli!("exit-the-cli-with-quit-or-exit")),
	command("/model", Model)
		.args("[model]")
		.tern("/model …")
		.docs(cli!("set-the-active-model-with-model")),
	command("/reasoning", Model)
		.args("[low|medium|high|xhigh|max|ultra]")
		.tern("/effort …")
		.docs(DESKTOP),
	command("/persistent", Model)
		.tern("/effort persistent")
		.docs("https://learn.chatgpt.com/docs/long-running-work#use-persistent-mode"),
	command("/fast", Model)
		.args("[on|off]")
		.tern("/fast …")
		.docs(cli!("toggle-fast-mode-with-fast")),
	command("/ultrafast", Model)
		.args("[on|off]")
		.tern("/ultrafast …")
		.docs("https://learn.chatgpt.com/docs/agent-configuration/speed#codex-cli-controls"),
	command("/daybreak", Model)
		.terminal()
		.docs(cli!("toggle-daybreak")),
	command("/compact", Context).docs(cli!("keep-transcripts-lean-with-compact")),
	command("/status", Context).docs(cli!("inspect-the-session-with-status")),
	command("/recap", Context)
		.terminal()
		.docs(cli!("summarize-the-chat-with-recap")),
	command("/init", Context)
		.terminal()
		.docs(cli!("generate-agentsmd-with-init")),
	command("/memories", Context)
		.tern("/settings personal")
		.docs(cli!("configure-memories-with-memories")),
	command("/mention", Context)
		.terminal()
		.docs(cli!("highlight-files-with-mention")),
	command("/ide", Context)
		.args("[on|off|status]")
		.terminal()
		.docs(cli!("include-ide-context-with-ide")),
	command("/ide-context", Context).terminal().docs(DESKTOP),
	command("/permissions", Permissions)
		.tern("/mode")
		.docs(cli!("update-permissions-with-permissions")),
	command("/approve", Permissions)
		.terminal()
		.docs(cli!("approve-an-auto-review-denial-with-approve")),
	command("/setup-default-sandbox", Permissions)
		.terminal()
		.docs(cli!("set-up-the-elevated-windows-sandbox-with-setup-default-sandbox")),
	command("/plan", Agents).docs(cli!("switch-to-plan-mode-with-plan")),
	command("/goal", Agents)
		.args("[<objective>|pause|resume|clear]")
		.docs(cli!("set-or-view-a-task-goal-with-goal")),
	command("/subagents", Agents)
		.tern("/agents")
		.docs(cli!("switch-agent-threads-with-subagents")),
	command("/ps", Agents)
		.tern("/jobs")
		.docs(cli!("check-background-terminals-with-ps")),
	command("/stop", Agents)
		.aka(&["/clean"])
		.tern("/jobs")
		.docs(cli!("stop-background-terminals-with-stop")),
	command("/review", Review)
		.args("[instructions]")
		.docs(cli!("ask-for-a-working-tree-review-with-review")),
	command("/review-branch", Review).args("<branch>"),
	command("/review-commit", Review).args("<commit>"),
	command("/diff", Review)
		.tern("/git")
		.docs(cli!("review-changes-with-diff")),
	command("/skills", Extensions).docs(cli!("use-skills-with-skills")),
	command("/plugins", Extensions)
		.tern("/settings plugins")
		.docs(cli!("browse-plugins-with-plugins")),
	command("/apps", Extensions)
		.terminal()
		.docs(cli!("browse-apps-with-apps")),
	command("/hooks", Extensions)
		.tern("/settings skills")
		.docs(cli!("view-and-manage-lifecycle-hooks-with-hooks")),
	command("/mcp", Extensions)
		.args("[reconnect]")
		.docs(cli!("list-mcp-tools-with-mcp")),
	command("/import", Extensions)
		.terminal()
		.docs(cli!("import-claude-code-or-cursor-setup-with-import")),
	command("/usage", Account)
		.tern("/usage")
		.docs(cli!("view-account-usage-with-usage")),
	command("/logout", Account)
		.tern("/logout")
		.docs(cli!("sign-out-with-logout")),
	command("/config", Interface)
		.terminal()
		.docs(cli!("change-terminal-preferences-with-config")),
	command("/theme", Interface)
		.terminal()
		.docs(cli!("choose-a-syntax-theme-with-theme")),
	command("/vim", Interface)
		.terminal()
		.docs(cli!("toggle-vim-mode-with-vim")),
	command("/keymap", Interface)
		.args("[debug]")
		.terminal()
		.docs(cli!("remap-tui-shortcuts-with-keymap")),
	command("/statusline", Interface)
		.args("[items...] [--clear] [--colors|--no-colors]")
		.terminal()
		.docs(cli!("configure-footer-items-with-statusline")),
	command("/title", Interface)
		.args("[items...] [--clear]")
		.terminal()
		.docs(cli!("configure-terminal-title-items-with-title")),
	command("/raw", Interface)
		.args("[on|off]")
		.terminal()
		.docs(cli!("toggle-raw-scrollback-with-raw")),
	command("/tui", Interface)
		.terminal()
		.docs(cli!("choose-the-terminal-mode-with-tui")),
	command("/pets", Interface)
		.args("[<pet>|off]")
		.aka(&["/pet"])
		.terminal()
		.docs(cli!("choose-a-terminal-pet-with-pets")),
	command("/presets", Interface)
		.terminal()
		.docs(cli!("reuse-prompts-and-commands-with-presets")),
	command("/voice", Interface)
		.args("[settings|mute|stop]")
		.terminal()
		.docs(cli!("talk-to-codex-with-voice")),
	command("/rc", Interface)
		.aka(&["/remote"])
		.terminal()
		.docs(cli!("codex-remote-control")),
	command("/daemon", Interface)
		.terminal()
		.docs(cli!("manage-the-background-server-with-daemon")),
	command("/dot", Interface).terminal(),
	command("/chat", Interface).terminal().docs(DESKTOP),
	command("/project", Interface).terminal().docs(DESKTOP),
	command("/pin", Interface).terminal().docs(DESKTOP),
	command("/local", Interface).terminal().docs(DESKTOP),
	command("/cloud", Interface).terminal().docs(DESKTOP),
	command("/cloud-environment", Interface)
		.terminal()
		.docs(DESKTOP),
	command("/experimental", Help)
		.tern("/settings configuration")
		.docs(cli!("toggle-experimental-features-with-experimental")),
	command("/debug-config", Help)
		.terminal()
		.docs(cli!("inspect-config-layers-with-debug-config")),
	command("/warnings", Help)
		.terminal()
		.docs(cli!("inspect-warnings-with-warnings")),
	command("/feedback", Help)
		.terminal()
		.docs(cli!("send-feedback-with-feedback")),
];
