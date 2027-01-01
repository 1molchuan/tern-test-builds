//! Claude Code's settings (`settings.json`, 2.1.321 and the documentation of
//! 2026-12-30), on pages after its documentation's.
//!
//! Left out, as a chat in Tern doesn't go by them: `fastMode` (the SDK takes a
//! speed from the session alone), `alwaysThinkingEnabled` and
//! `showThinkingSummaries` (Tern sends the thinking it wants), the permission
//! mode `dontAsk` (the adapter starts such a chat in Manual), and what only
//! the terminal draws. `advisorModel` ends in January 2027.

use super::schema::{
	BLANK,
	Kind::{Absent, Choice, Code, List, Model, Number, Open, Raw, Rules, Switch, Unless},
	Names, Number as Bounds, Page, Section, Setting, Table, set,
};

/// The effort levels a file may hold; `max` and Ultracode are the session's.
const EFFORTS: &[(&str, &str)] =
	&[("low", "low"), ("medium", "medium"), ("high", "high"), ("xhigh", "xhigh")];

/// The same with the most a cap or a subagent may have.
const EFFORTS_TO_MAX: &[(&str, &str)] =
	&[("low", "low"), ("medium", "medium"), ("high", "high"), ("xhigh", "xhigh"), ("max", "max")];

/// On or off, where what stands unset depends on the plan or the version.
const EITHER: &[(&str, &str)] = &[("true", "on"), ("false", "off")];

/// How long a prompt cache lasts.
const CACHE: &[(&str, &str)] = &[("5m", "minutes5"), ("1h", "hour")];

/// What a list of auto mode's starts with, to add to its own rules rather than
/// replace them.
const DEFAULTS: &str = "$defaults";

pub(super) const TABLE: Table = Table {
	pages:           &[
		Page {
			id:       "model",
			group:    "agent",
			aliases:  &[],
			icon:     "brain",
			docs:     "https://code.claude.com/docs/en/model-config",
			sections: &[
				Section {
					id:       "",
					settings: &[
						set("model", "model", Model),
						set(
							"switchModelsOnFlag",
							"flagged",
							Choice(None, &[("true", "switch"), ("false", "ask_first")]),
						),
						set("fallbackModel", "fallback", List).like("claude-sonnet-5-5"),
					],
				},
				Section {
					id:       "effort",
					settings: &[
						set("ultracode", "ultracode", Switch(false)).risks(&[("true", "ultracode")]),
						// The newer models take this one from a project's files only.
						set("effortLevel", "effort", Choice(None, EFFORTS)).projects(),
						// The lowest cap counts, and `max` is none.
						set("maxEffortLevel", "effort_cap", Choice(None, EFFORTS_TO_MAX))
							.strictest(&["low", "medium", "high", "xhigh"]),
						set("modelSettings.*.effortLevel", "effort_each", Choice(None, EFFORTS))
							.each(Names::Models),
					],
				},
				Section {
					id:       "answers",
					settings: &[
						set(
							"language",
							"language",
							Open(&[
								("chinese", "chinese"),
								("english", "english"),
								("japanese", "japanese"),
								("korean", "korean"),
								("french", "french"),
								("german", "german"),
								("spanish", "spanish"),
							]),
						),
						set(
							"outputStyle",
							"style",
							Open(&[
								("Concise", "concise"),
								("Explanatory", "explanatory"),
								("Learning", "learning"),
								("Proactive", "proactive"),
							]),
						),
					],
				},
			],
		},
		Page {
			id:       "context",
			group:    "agent",
			aliases:  &[],
			icon:     "context",
			docs:     "https://code.claude.com/docs/en/memory",
			sections: &[
				Section {
					id:       "memory",
					settings: &[
						set(
							"pluginConfigs.cc-plugin-agents-md@builtin.options.instructionFiles",
							"instructions",
							Choice(Some("claude-md-or-agents-md"), &[
								("claude-md-or-agents-md", "claude_else_agents"),
								("claude-md-and-agents-md", "claude_and_agents"),
								("claude-md", "claude_alone"),
								("managed-only", "managed"),
							]),
						)
						.users(),
						set("autoMemoryEnabled", "memory", Switch(true)),
						set("autoMemoryDirectory", "memory_folder", Code).like("~/notes/claude"),
						set("claudeMdExcludes", "skipped", List).like("**/vendor/**/CLAUDE.md"),
					],
				},
				Section {
					id:       "compaction",
					settings: &[
						set("autoCompactEnabled", "compact", Switch(true)),
						set(
							"autoCompactWindow",
							"compact_at",
							Number(Bounds {
								unset: None,
								from:  100_000,
								to:    1_000_000,
								step:  1_000,
								unit:  "tokens",
							}),
						),
						set("idleCompaction", "compact_idle", Switch(true)),
					],
				},
				Section {
					id:       "cache",
					settings: &[
						set("promptCacheTtl", "cache", Choice(None, CACHE)),
						set("subagentPromptCacheTtl", "cache_subagents", Choice(None, CACHE)),
						set(
							"bashOutputMaxChars",
							"output",
							Number(Bounds {
								unset: Some(30_000),
								from:  4_000,
								to:    128_000,
								step:  1_000,
								unit:  "characters",
							}),
						),
					],
				},
			],
		},
		Page {
			id:       "agents",
			group:    "agent",
			aliases:  &[],
			icon:     "workflow",
			docs:     "https://code.claude.com/docs/en/workflows",
			sections: &[
				Section {
					id:       "workflows",
					settings: &[
						set("enableWorkflows", "workflows", Choice(None, EITHER)),
						set(
							"workflowSizeGuideline",
							"workflow_size",
							Choice(None, &[
								("small", "small"),
								("medium", "medium_size"),
								("large", "large"),
								("unrestricted", "unrestricted"),
							]),
						),
						set("workflowKeywordTriggerEnabled", "workflow_word", Switch(true)),
					],
				},
				Section {
					id:       "subagents",
					settings: &[
						set("env.CLAUDE_CODE_SUBAGENT_MODEL", "subagent_model", Model),
						set(
							"env.CLAUDE_CODE_SUBAGENT_EFFORT",
							"subagent_effort",
							Choice(None, EFFORTS_TO_MAX),
						),
						set("agent", "agent", Code).like("code-reviewer"),
					],
				},
				Section {
					id:       "worktrees",
					settings: &[
						set(
							"worktree.baseRef",
							"worktree_base",
							Choice(Some("fresh"), &[("fresh", "remote"), ("head", "head")]),
						),
						set("worktree.symlinkDirectories", "worktree_links", List).like("node_modules"),
						set("worktree.sparsePaths", "worktree_sparse", List).like("packages/app"),
					],
				},
				Section {
					id:       "messages",
					settings: &[
						set(
							"crossSessionInbound",
							"inbound",
							Choice(None, &[("accept", "deliver"), ("hold", "hold"), ("refuse", "refuse")]),
						)
						.held(&["accept"])
						.strictest(&["refuse", "hold"])
						.risks(&[("accept", "inbound")]),
						set("isolatePeerMachines", "other_machines", Switch(false)).strictest(&["true"]),
					],
				},
			],
		},
		Page {
			id:       "git",
			group:    "agent",
			aliases:  &[],
			icon:     "branch",
			docs:     "https://code.claude.com/docs/en/settings-reference#attribution",
			sections: &[Section {
				id:       "",
				settings: &[
					set("includeGitInstructions", "git_context", Switch(true)),
					set("attribution.commit", "credit_commit", Open(&[(BLANK, "no_credit")])),
					set("attribution.pr", "credit_pr", Open(&[(BLANK, "no_credit")])),
				],
			}],
		},
		Page {
			id:       "permissions",
			group:    "security",
			aliases:  &[],
			icon:     "shield",
			docs:     "https://code.claude.com/docs/en/permissions",
			sections: &[
				Section {
					id:       "",
					settings: &[
						set(
							"permissions.defaultMode",
							"mode",
							Choice(None, &[
								("default", "manual"),
								("acceptEdits", "accept_edits"),
								("plan", "plan"),
								("auto", "auto"),
								("bypassPermissions", "bypass"),
							]),
						)
						.cards()
						.tones(&[
							("default", "ok"),
							("acceptEdits", "ok"),
							("plan", "accent"),
							("auto", "warn"),
							("bypassPermissions", "bad"),
						])
						.metas(&[
							("default", "ask all"),
							("acceptEdits", "edits auto"),
							("plan", "read & plan"),
							("auto", "auto classify"),
							("bypassPermissions", "no prompts"),
						])
						.held(&["auto", "bypassPermissions"])
						.apart(&["acceptEdits"])
						.risks(&[("bypassPermissions", "unasked")]),
						set("permissions.denyInsteadOfPrompting", "deny_unasked", Switch(false)).users(),
						set(
							"",
							"rules",
							Rules(&[
								("permissions.deny", "deny"),
								("permissions.ask", "ask"),
								("permissions.allow", "allow"),
							]),
						)
						.like("Bash(npm run test *)"),
						set("permissions.additionalDirectories", "folders", List).like("~/notes"),
					],
				},
				Section {
					id:       "outside",
					settings: &[
						set(
							"permissions.blockReadsOutsideWorkingDirectories",
							"block_reads",
							Switch(false),
						)
						.strictest(&["true"]),
						set(
							"permissions.blockWritesOutsideWorkingDirectories",
							"block_writes",
							Switch(false),
						)
						.strictest(&["true"]),
					],
				},
				Section {
					id:       "modes",
					settings: &[
						set("disableAutoMode", "auto_mode", Unless("disable")),
						set("useAutoModeDuringPlan", "auto_plan", Switch(true))
							.unshared()
							.strictest(&["false"]),
						set("autoMode.classifyAllShell", "auto_shell", Switch(false)).users(),
						set("permissions.disableBypassPermissionsMode", "bypass_mode", Unless("disable")),
						set("autoMode.environment", "auto_environment", List)
							.like("Our GitHub organization: github.com/acme")
							.seed(DEFAULTS)
							.users(),
						set("autoMode.allow", "auto_allow", List)
							.like("Pushing to branches that start with my name")
							.seed(DEFAULTS)
							.users(),
						set("autoMode.soft_deny", "auto_soft", List)
							.like("Deleting anything in the staging bucket")
							.seed(DEFAULTS)
							.users(),
						set("autoMode.hard_deny", "auto_hard", List)
							.like("Changing production DNS records")
							.seed(DEFAULTS)
							.users(),
					],
				},
			],
		},
		Page {
			id:       "sandbox",
			group:    "security",
			aliases:  &[],
			icon:     "lock",
			docs:     "https://code.claude.com/docs/en/sandboxing",
			sections: &[
				Section {
					id:       "",
					settings: &[
						set("sandbox.enabled", "sandbox_on", Switch(false)),
						set("sandbox.autoAllowBashIfSandboxed", "sandbox_unasked", Choice(None, EITHER)),
						set("sandbox.allowUnsandboxedCommands", "sandbox_leave", Switch(true))
							.strictest(&["false"]),
						set("sandbox.failIfUnavailable", "sandbox_required", Switch(false)),
						set("sandbox.excludedCommands", "sandbox_outside", List).like("docker *"),
					],
				},
				Section {
					id:       "network",
					settings: &[
						set("sandbox.network.strictAllowlist", "hosts_strict", Switch(false)).users(),
						set("sandbox.network.allowLocalBinding", "localhost", Switch(false)),
						set("sandbox.network.allowedDomains", "hosts_allowed", List)
							.like("*.example.com"),
						set("sandbox.network.deniedDomains", "hosts_denied", List)
							.like("ads.example.com"),
						set("sandbox.network.allowUnixSockets", "sockets", List)
							.like("~/.ssh/agent.sock"),
					],
				},
				Section {
					id:       "paths",
					settings: &[
						set(
							"sandbox.credentials.preset",
							"credentials",
							Choice(None, &[("standard", "hidden"), ("none", "readable")]),
						)
						.users()
						.risks(&[("none", "credentials")]),
						set("sandbox.filesystem.allowWrite", "write_allowed", List)
							.like("~/.cache/build"),
						set("sandbox.filesystem.denyWrite", "write_denied", List).like("./config"),
						set("sandbox.filesystem.denyRead", "read_denied", List).like("~/.config/secrets"),
						set("sandbox.filesystem.allowRead", "read_allowed", List)
							.like("~/.config/public"),
					],
				},
			],
		},
		Page {
			id:       "extensions",
			group:    "capabilities",
			aliases:  &[],
			icon:     "extension",
			docs:     "https://code.claude.com/docs/en/plugins",
			sections: &[
				Section {
					id:       "hooks",
					settings: &[
						set("disableAllHooks", "hooks_on", Unless("true")).risks(&[("false", "hooks")]),
						set("hooks", "hooks", Raw),
					],
				},
				Section {
					id:       "skills",
					settings: &[
						set("disableBundledSkills", "skills_bundled", Unless("true")),
						set("syncClaudeAiSkills", "skills_synced", Switch(true)).unshared(),
						set("disableSkillShellExecution", "skills_shell", Unless("true")),
						set(
							"skillOverrides.*",
							"skills",
							Choice(Some("on"), &[
								("on", "skill_on"),
								("name-only", "skill_name"),
								("user-invocable-only", "skill_typed"),
								("off", "skill_off"),
							]),
						)
						.like("deploy=off"),
					],
				},
				Section {
					id:       "plugins",
					settings: &[
						set("syncClaudeAiPlugins", "plugins_synced", Switch(true)).unshared(),
						set("extraKnownMarketplaces", "marketplaces", Raw),
						set("enabledPlugins.*", "plugins", Switch(false)).like("formatter@my-market"),
					],
				},
			],
		},
		Page {
			id:       "privacy",
			group:    "system",
			aliases:  &[],
			icon:     "globe",
			docs:     "https://code.claude.com/docs/en/data-usage",
			sections: &[
				Section {
					id:       "",
					settings: &[
						set("env.DISABLE_TELEMETRY", "telemetry", Absent("1")),
						set("env.DISABLE_ERROR_REPORTING", "errors", Absent("1")),
						set("env.CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "traffic", Absent("1")),
						set("skipWebFetchPreflight", "blocklist", Unless("true"))
							.risks(&[("false", "blocklist")]),
						set(
							"cleanupPeriodDays",
							"retention",
							Number(Bounds {
								unset: Some(30),
								from:  1,
								to:    36_500,
								step:  1,
								unit:  "days",
							}),
						),
					],
				},
				Section {
					id:       "connection",
					settings: &[
						set("remoteControlAtStartup", "remote", Choice(None, EITHER)).held(&["true"]),
						set("env.ANTHROPIC_BASE_URL", "address", Code)
							.like("https://gateway.example.com"),
						set("env.HTTPS_PROXY", "proxy", Code).like("http://127.0.0.1:7890"),
						set("apiKeyHelper", "key_helper", Code).like("~/bin/print-key.sh"),
						set("env.*", "env", Code).like("BASH_DEFAULT_TIMEOUT_MS=300000"),
					],
				},
			],
		},
	],
	mcp_group:       "capabilities",
	mcp_settings:    MCP,
	instructions_on: "context",
	scope_notes:     &[],
	updates:         UPDATES,
	older:           &[],
};

const MCP: &[Setting] = &[
	set("disableClaudeAiConnectors", "connectors", Unless("true")).strictest(&["true"]),
	set("disabledMcpjsonServers", "servers_refused", List).like("github"),
];

const UPDATES: &[Setting] = &[
	set("env.DISABLE_AUTOUPDATER", "auto_update", Unless("1")).users(),
	set(
		"autoUpdatesChannel",
		"channel",
		Choice(Some("latest"), &[("latest", "latest"), ("stable", "stable")]),
	)
	.users(),
];
