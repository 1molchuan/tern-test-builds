//! What can be typed in Claude Code (2.1.321, through claude-agent-acp
//! 0.120.1, and the documentation of 2026-12-30).
//!
//! What newer versions or some accounts alone have says so in its text. The
//! commands known only from the documentation, and those that need what the
//! Agent SDK leaves out (artifacts, the browser), count as the terminal's. The
//! adapter keeps some that work from the chat's list (`untold`).
//! Removed ones are in here because Claude Code sends a name it doesn't know
//! to the model, which costs a turn.
//!
//! Left out: the forms `/design consent` and `/design revoke` (removed in
//! 2.1.349), and what only the program's own code names, undocumented.
//! `/effort ultracode` is told of under `/effort`.

use super::{Command, Group, command, mark};

/// The list of all commands, for those without a place of their own.
const ALL: &str = "https://code.claude.com/docs/en/commands#all-commands";

pub(super) const COMMANDS: &[Command] = &[
	mark("@", "mention")
		.args("<path>")
		.docs("https://code.claude.com/docs/en/interactive-mode#quick-commands"),
	mark("@agent-", "mention_agent")
		.args("<name>")
		.docs("https://code.claude.com/docs/en/sub-agents#invoke-subagents-explicitly"),
	mark("@server:", "mention_resource")
		.args("<protocol>://<resource>")
		.terminal()
		.docs("https://code.claude.com/docs/en/mcp#use-mcp-resources"),
	mark("/mcp:", "mcp_prompt")
		.args("<server>:<prompt> [arguments]")
		.docs("https://code.claude.com/docs/en/mcp#use-mcp-prompts-as-commands"),
	mark("!", "shell")
		.args("<command>")
		.tern("! …")
		.docs("https://code.claude.com/docs/en/interactive-mode#shell-mode-with-prefix"),
	command("ultracode", Group::Typing)
		.docs("https://code.claude.com/docs/en/workflows#ask-for-a-workflow-in-your-prompt"),
	command("ultrathink", Group::Typing).docs(
		"https://code.claude.com/docs/en/model-config#use-ultrathink-for-one-off-deep-reasoning",
	),
	mark("?", "shortcuts")
		.tern("/help")
		.docs("https://code.claude.com/docs/en/interactive-mode#quick-commands"),
	mark(":", "emoji")
		.args("<name>:")
		.terminal()
		.docs("https://code.claude.com/docs/en/interactive-mode#emoji-shortcodes"),
	mark("#", "remember").gone().docs("https://code.claude.com/docs/en/changelog"),
	// Chats.
	command("/clear", Group::Session).aka(&["/new", "/reset"]).args("[name]").tern("/new").docs(ALL),
	command("/resume", Group::Session)
		.aka(&["/continue"])
		.args("[session]")
		.tern("/sessions")
		.docs("https://code.claude.com/docs/en/sessions#resume-a-session"),
	command("/branch", Group::Session)
		.args("[name]")
		.tern("/fork")
		.docs("https://code.claude.com/docs/en/sessions#branch-a-session"),
	command("/fork", Group::Session)
		.args("[prompt]")
		.tern("/fork")
		.docs("https://code.claude.com/docs/en/agent-view#copy-the-session-with-/fork"),
	command("/rewind", Group::Session)
		.aka(&["/checkpoint", "/undo"])
		.tern("/rewind")
		.docs("https://code.claude.com/docs/en/checkpointing#rewind-and-summarize"),
	command("/btw", Group::Session)
		.args("[question]")
		.tern("/btw …")
		.docs("https://code.claude.com/docs/en/interactive-mode#side-questions-with-/btw"),
	command("/rename", Group::Session)
		.aka(&["/name"])
		.args("[name]")
		.tern("/rename …")
		.docs("https://code.claude.com/docs/en/sessions#name-your-sessions"),
	command("/recap", Group::Session)
		.docs("https://code.claude.com/docs/en/interactive-mode#session-recap"),
	command("/copy", Group::Session).args("[N]").tern("/copy").docs(ALL),
	command("/export", Group::Session).args("[filename]").tern("/export …").docs(ALL),
	command("/cd", Group::Session)
		.args("<path>")
		.tern("/move …")
		.docs("https://code.claude.com/docs/en/permissions#move-the-session-to-another-directory"),
	command("/add-dir", Group::Session)
		.args("<path>")
		.tern("/add-dir …")
		.docs("https://code.claude.com/docs/en/permissions#working-directories"),
	command("/remote-control", Group::Session)
		.aka(&["/rc"])
		.args("[<name>|off]")
		.docs("https://code.claude.com/docs/en/remote-control#start-a-remote-control-session"),
	command("/background", Group::Session)
		.aka(&["/bg"])
		.args("[prompt]")
		.terminal()
		.docs("https://code.claude.com/docs/en/agent-view"),
	command("/stop", Group::Session)
		.terminal()
		.docs("https://code.claude.com/docs/en/agent-view"),
	command("/teleport", Group::Session)
		.aka(&["/tp"])
		.terminal()
		.docs("https://code.claude.com/docs/en/claude-code-on-the-web"),
	command("/desktop", Group::Session)
		.aka(&["/app"])
		.terminal()
		.docs("https://code.claude.com/docs/en/desktop#coming-from-the-cli"),
	command("/mobile", Group::Session).aka(&["/ios", "/android"]).terminal().docs(ALL),
	command("/web-setup", Group::Session)
		.terminal()
		.docs("https://code.claude.com/docs/en/web-quickstart#connect-from-your-terminal"),
	command("/remote-env", Group::Session).terminal().docs(
		"https://code.claude.com/docs/en/cloud-environments#select-an-environment-from-the-cli",
	),
	command("/restart", Group::Session).aka(&["/update"]).tern("/restart").docs(ALL),
	command("/exit", Group::Session).aka(&["/quit"]).tern("/quit").docs(ALL),
	// The model.
	command("/model", Group::Model)
		.args("[model]")
		.tern("/model …")
		.docs("https://code.claude.com/docs/en/model-config#setting-your-model"),
	command("/effort", Group::Model)
		.args("[low|medium|high|xhigh|max|auto|status|ultracode [on|off]]")
		.tern("/effort …")
		.docs("https://code.claude.com/docs/en/model-config#set-the-effort-level"),
	command("/fast", Group::Model)
		.args("[on|off]")
		.tern("/fast …")
		.docs("https://code.claude.com/docs/en/fast-mode#toggle-fast-mode"),
	command("/output-style", Group::Model)
		.args("[style]")
		.docs("https://code.claude.com/docs/en/output-styles#change-your-output-style"),
	command("/advisor", Group::Model)
		.args("[fable|opus|sonnet|off]")
		.docs("https://code.claude.com/docs/en/advisor#use-the-/advisor-command"),
	// What it knows.
	command("/context", Group::Context)
		.args("[all]")
		.tern("/context")
		.docs("https://code.claude.com/docs/en/context-window#check-your-own-session"),
	command("/compact", Group::Context)
		.args("[instructions]")
		.docs("https://code.claude.com/docs/en/context-window#what-survives-compaction"),
	command("/autocompact", Group::Context)
		.args("[auto|<tokens>]")
		.docs("https://code.claude.com/docs/en/model-config#set-the-auto-compact-window"),
	command("/init", Group::Context)
		.docs("https://code.claude.com/docs/en/memory#set-up-a-project-claude-md"),
	command("/memory", Group::Context)
		.tern("/settings files")
		.docs("https://code.claude.com/docs/en/memory#view-and-edit-with-/memory"),
	// What it may do.
	command("/permissions", Group::Permissions)
		.aka(&["/allowed-tools"])
		.tern("/settings permissions")
		.docs("https://code.claude.com/docs/en/permissions#manage-permissions"),
	command("/sandbox", Group::Permissions)
		.tern("/settings sandbox")
		.docs("https://code.claude.com/docs/en/sandboxing#start-using-bash-sandboxing"),
	command("/fewer-permission-prompts", Group::Permissions).docs(ALL),
	command("/auto-mode-setup", Group::Permissions)
		.terminal()
		.docs("https://code.claude.com/docs/en/auto-mode-config#generate-environment-entries"),
	command("/claude-approvals", Group::Permissions)
		.args("[what to change or explain]")
		.docs("https://code.claude.com/docs/en/approvals"),
	// Longer work.
	command("/plan", Group::Agents)
		.args("[open|<description>]")
		.tern("/mode plan")
		.docs("https://code.claude.com/docs/en/permission-modes#analyze-before-you-edit-with-plan-mode"),
	command("/goal", Group::Agents)
		.args("[<condition>|clear]")
		.docs("https://code.claude.com/docs/en/goal#use-/goal"),
	command("/loop", Group::Agents)
		.aka(&["/proactive"])
		.args("[interval] [prompt]")
		.docs("https://code.claude.com/docs/en/scheduled-tasks#run-a-prompt-repeatedly-with-/loop"),
	command("/schedule", Group::Agents)
		.aka(&["/routines"])
		.args("[description]")
		.docs("https://code.claude.com/docs/en/routines#manage-scheduled-tasks-from-the-cli"),
	command("/batch", Group::Agents).args("<instruction>").docs(ALL),
	command("/deep-research", Group::Agents)
		.args("<question>")
		.docs("https://code.claude.com/docs/en/workflows#bundled-workflows"),
	command("/workflows", Group::Agents)
		.tern("/jobs")
		.docs("https://code.claude.com/docs/en/workflows#watch-the-run"),
	command("/workflow-authoring", Group::Agents)
		.docs("https://code.claude.com/docs/en/workflows#edit-a-saved-script"),
	command("/agents", Group::Agents)
		.tern("/agents")
		.docs("https://code.claude.com/docs/en/sub-agents#configure-subagents"),
	command("/subtask", Group::Agents)
		.args("<task>")
		.terminal()
		.docs("https://code.claude.com/docs/en/sub-agents#fork-the-current-conversation"),
	command("/tasks", Group::Agents).aka(&["/bashes"]).tern("/jobs").docs(ALL),
	command("/list-agents", Group::Agents).aka(&["/peers"]).docs(
		"https://code.claude.com/docs/en/cross-session-messaging#see-which-sessions-claude-can-reach",
	),
	command("/big-bets", Group::Agents)
		.args("[area or idea]")
		.terminal()
		.docs("https://code.claude.com/docs/en/claude-code-on-the-web#big-bets"),
	command("/ultraplan", Group::Agents).args("<prompt>").tern("/mode plan").docs(ALL),
	// Reviewing.
	command("/code-review", Group::Review)
		.aka(&["/review", "/ship:review"])
		.args(
			"[low|medium|high|xhigh|max|ultra] [--fix] [--comment] [--include-nits] \
			 [--include-pre-existing] [--max-findings n|all|default] [pr#|branch|path]",
		)
		.docs("https://code.claude.com/docs/en/code-review-local#tune-effort-and-arguments"),
	command("/ultrareview", Group::Review)
		.args("[PR or branch]")
		.docs("https://code.claude.com/docs/en/ultrareview#pricing-and-free-runs"),
	command("/security-review", Group::Review).docs(ALL),
	command("/simplify", Group::Review).args("[target]").docs(ALL),
	command("/verify", Group::Review)
		.docs("https://code.claude.com/docs/en/skills#run-and-verify-your-app"),
	command("/run", Group::Review)
		.docs("https://code.claude.com/docs/en/skills#run-and-verify-your-app"),
	command("/run-skill-generator", Group::Review)
		.docs("https://code.claude.com/docs/en/skills#run-and-verify-your-app"),
	command("/diff", Group::Review)
		.tern("/git")
		.docs("https://code.claude.com/docs/en/interactive-mode#review-changes-with-/diff"),
	command("/ship", Group::Review)
		.args("[low|medium|high|xhigh|max|stop|terms] [pr] [+bot]")
		.docs("https://code.claude.com/docs/en/ship-command#arguments-for-/ship-and-/steward"),
	command("/steward", Group::Review)
		.aka(&["/ship:steward"])
		.args("[<pr>|stop|terms] [+bot]")
		.docs("https://code.claude.com/docs/en/ship-command#start-a-watch-with-/steward"),
	command("/autofix-pr", Group::Review)
		.args("[prompt]")
		.terminal()
		.docs("https://code.claude.com/docs/en/claude-code-on-the-web#auto-fix-pull-requests"),
	command("/eval-builder", Group::Review)
		.args("[question]")
		.docs("https://code.claude.com/docs/en/eval-builder"),
	command("/install-github-app", Group::Review)
		.terminal()
		.docs("https://code.claude.com/docs/en/github-actions#quick-setup"),
	command("/pr-comments", Group::Review).args("[PR]").gone().docs(ALL),
	// Extensions.
	command("/mcp", Group::Extensions)
		.args("[reconnect|enable|disable] [<server>|all]")
		.docs("https://code.claude.com/docs/en/mcp#managing-your-servers"),
	command("/plugin", Group::Extensions)
		.aka(&["/plugins", "/marketplace"])
		.args("[list|install|uninstall|enable|disable|update|marketplace] [plugin]")
		.docs("https://code.claude.com/docs/en/plugins/install#manage-installed-plugins"),
	command("/skills", Group::Extensions)
		.tern("/settings extensions")
		.docs("https://code.claude.com/docs/en/skills#override-skill-visibility-from-settings"),
	command("/hooks", Group::Extensions)
		.tern("/settings extensions")
		.docs("https://code.claude.com/docs/en/hooks#the-/hooks-menu"),
	command("/reload-skills", Group::Extensions)
		.docs("https://code.claude.com/docs/en/skills#live-change-detection"),
	command("/reload-plugins", Group::Extensions).untold()
		.args("[--force]")
		.docs("https://code.claude.com/docs/en/plugins/cli-reference#reload-plugins"),
	command("/skill-doctor", Group::Extensions)
		.docs("https://code.claude.com/docs/en/skills#find-unused-skills"),
	command("/import", Group::Extensions)
		.args("[codex|gemini|cursor] [--dry-run] [--yes]")
		.docs(ALL),
	command("/claude-api", Group::Extensions)
		.args(
			"[migrate|upgrade|api-version|managed-agents-onboard|managed-agents-secure|prompt-audit|\
			 harness-audit|cost-optimize|latency-optimize|build-eval|hillclimb|\
			 preserved-thinking-migration]",
		)
		.docs("https://code.claude.com/docs/en/skills#work-on-claude-api-projects"),
	command("/dataviz", Group::Extensions).args("[request]").docs(ALL),
	command("/plugin-authoring", Group::Extensions)
		.docs("https://code.claude.com/docs/en/plugins/mods/create#ask-claude-for-a-mod"),
	command("/artifacts", Group::Extensions)
		.terminal()
		.docs("https://code.claude.com/docs/en/artifacts#find-an-artifact-again"),
	command("/design", Group::Extensions)
		.args("[brief]")
		.terminal()
		.docs("https://code.claude.com/docs/en/artifacts#draft-a-design-canvas"),
	command("/design-sync", Group::Extensions).args("[hint]").terminal().docs(
		"https://code.claude.com/docs/en/artifacts#sync-a-design-system-from-your-repository",
	),
	command("/slides", Group::Extensions).args("[brief]").terminal().docs(
		"https://code.claude.com/docs/en/artifacts#start-from-a-slides-design-or-docs-template",
	),
	command("/whiteboard", Group::Extensions).args("[brief]").terminal().docs(
		"https://code.claude.com/docs/en/artifacts#start-from-a-slides-design-or-docs-template",
	),
	command("/motion", Group::Extensions).args("[brief]").terminal().docs(
		"https://code.claude.com/docs/en/artifacts#start-from-a-slides-design-or-docs-template",
	),
	command("/artifact-capabilities", Group::Extensions)
		.terminal()
		.docs("https://code.claude.com/docs/en/artifacts"),
	command("/artifact-diagramming", Group::Extensions)
		.terminal()
		.docs("https://code.claude.com/docs/en/artifacts"),
	command("/chrome", Group::Extensions)
		.terminal()
		.docs("https://code.claude.com/docs/en/chrome#get-started-in-the-cli"),
	command("/claude-in-chrome", Group::Extensions)
		.args("[task]")
		.terminal()
		.docs("https://code.claude.com/docs/en/chrome"),
	command("/install-slack-app", Group::Extensions).terminal().docs(ALL),
	command("/design-login", Group::Extensions).gone().docs(ALL),
	// The account.
	command("/usage", Group::Account)
		.aka(&["/cost", "/stats"])
		.tern("/usage")
		.docs("https://code.claude.com/docs/en/costs#using-the-/usage-command"),
	command("/login", Group::Account).tern("/login").docs(ALL),
	command("/logout", Group::Account).tern("/logout").docs(ALL),
	command("/usage-credits", Group::Account).untold().aka(&["/extra-usage"]).docs(
		"https://code.claude.com/docs/en/costs#add-usage-credits-to-your-subscription",
	),
	command("/insights", Group::Account)
		.docs("https://code.claude.com/docs/en/costs#analyze-your-usage-patterns"),
	command("/rate-limit-options", Group::Account)
		.terminal()
		.docs("https://code.claude.com/docs/en/interactive-mode#start-a-wait-yourself"),
	command("/upgrade", Group::Account).terminal().docs(ALL),
	command("/privacy-settings", Group::Account).terminal().docs(ALL),
	command("/passes", Group::Account).terminal().docs(ALL),
	command("/access", Group::Account).terminal().docs(ALL),
	command("/project", Group::Account).args("[<id>|<address>|clear] [--save]").docs(
		"https://code.claude.com/docs/en/settings-reference#set-the-claude-ai-project-for-a-session",
	),
	command("/tags", Group::Account).args("[<tag>=<value> ...|clear]").terminal().docs(ALL),
	command("/setup-bedrock", Group::Account)
		.terminal()
		.docs("https://code.claude.com/docs/en/amazon-bedrock"),
	command("/setup-vertex", Group::Account)
		.terminal()
		.docs("https://code.claude.com/docs/en/google-vertex-ai"),
	// Its own interface.
	command("/config", Group::Interface)
		.aka(&["/settings"])
		.args("[key=value ...]")
		.tern("/settings")
		.docs(ALL),
	command("/update-config", Group::Interface).args("[request]").docs(ALL),
	command("/theme", Group::Interface)
		.terminal()
		.docs("https://code.claude.com/docs/en/terminal-config#match-the-color-theme"),
	command("/color", Group::Interface)
		.args("[red|blue|green|yellow|purple|orange|pink|cyan|default]")
		.terminal()
		.docs(ALL),
	command("/statusline", Group::Interface)
		.args("[description]")
		.terminal()
		.docs("https://code.claude.com/docs/en/statusline#use-the-/statusline-command"),
	command("/keybindings", Group::Interface)
		.terminal()
		.docs("https://code.claude.com/docs/en/keybindings#configuration-file"),
	command("/voice", Group::Interface)
		.args("[hold|tap|off]")
		.terminal()
		.docs("https://code.claude.com/docs/en/voice-dictation#enable-voice-dictation"),
	command("/focus", Group::Interface).args("[on|off]").terminal().docs(ALL),
	command("/tui", Group::Interface)
		.args("[classic|fullscreen]")
		.terminal()
		.docs("https://code.claude.com/docs/en/fullscreen#enable-fullscreen-rendering"),
	command("/scroll-speed", Group::Interface)
		.terminal()
		.docs("https://code.claude.com/docs/en/fullscreen#mouse-wheel-scrolling"),
	command("/terminal-setup", Group::Interface)
		.terminal()
		.docs("https://code.claude.com/docs/en/terminal-config#enter-multiline-prompts"),
	command("/ide", Group::Interface).terminal().docs(ALL),
	command("/vim", Group::Interface).gone().docs(ALL),
	command("/buddy", Group::Interface)
		.terminal()
		.docs("https://code.claude.com/docs/en/buddy"),
	command("/radio", Group::Interface).terminal().docs(ALL),
	command("/stickers", Group::Interface).terminal().docs(ALL),
	// Help.
	command("/help", Group::Help)
		.tern("/help")
		.docs("https://code.claude.com/docs/en/commands"),
	command("/status", Group::Help).tern("/session").docs(ALL),
	command("/doctor", Group::Help).untold()
		.aka(&["/checkup"])
		.args("[prompt-audit [path]]")
		.docs("https://code.claude.com/docs/en/skills#check-your-setup-with-/doctor"),
	command("/debug", Group::Help).args("[description]").docs(ALL),
	command("/changelog", Group::Help)
		.aka(&["/release-notes"])
		.tern("/changelog")
		.docs("https://code.claude.com/docs/en/changelog"),
	command("/team-onboarding", Group::Help).docs(ALL),
	command("/powerup", Group::Help).terminal().docs(ALL),
	command("/notifications", Group::Help).terminal().docs(ALL),
	command("/bug", Group::Help).aka(&["/share"]).args("[report]").terminal().docs(ALL),
	command("/feedback", Group::Help).args("[report]").terminal().docs(ALL),
	command("/heapdump", Group::Help).untold()
		.docs("https://code.claude.com/docs/en/troubleshooting#high-cpu-or-memory-usage"),
];
