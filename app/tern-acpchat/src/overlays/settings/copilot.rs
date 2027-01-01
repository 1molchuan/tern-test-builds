//! Copilot's settings (`~/.copilot/settings.json` and a repository's
//! `.github/copilot/settings.json` and `settings.local.json`, 1.0.129), on
//! pages after the groups of its own `/settings`: Assistant (here Model,
//! Behavior and Subagents), Capabilities, Security (Permissions and the
//! sandbox's two), System and Maintenance.
//!
//! A repository's files take twenty keys and drop the others in silence, so
//! nearly everything is the user's alone. `deniedUrls` and `disabledSkills`
//! are among the twenty, but over ACP Copilot ignores a repository's
//! (github/copilot-cli#5756); `disabledMcpServers` was never seen to count
//! there either.
//!
//! Left out, as a chat in Tern doesn't go by them:
//! - `defaultMode` and `defaultPermissionMode`, which Copilot reads for its
//!   terminal alone, and `fusionTier` (github/copilot-cli#5604);
//! - `contextTier` and `planContextTier`: the saved size was measured not to
//!   reach a chat (github/copilot-cli#4275), the session's own option does;
//! - `mergeStrategy`, `worktreeBaseRef` and `worktreePathTemplate`, which only
//!   commands of the terminal use, `keepAlive`, `respectGitignore` and what the
//!   terminal draws (the group Interface, but for `reasoningSummary`).
//!
//! `connectors` is internal to GitHub, and `permissions.allow`, `ask` and
//! `deny` count in an organization's policy only.

use stencil_acp::config::Scope;

use super::schema::{
	Kind::{Choice, Code, List, Model, Number, Raw, Switch, Text, Unless},
	Number as Bounds, Page, Section, Setting, Table, set,
};

/// The effort levels a file may hold; which a model has depends on it.
const EFFORTS: &[(&str, &str)] = &[
	("none", "none"),
	("minimal", "minimal"),
	("low", "low"),
	("medium", "medium"),
	("high", "high"),
	("xhigh", "xhigh"),
	("max", "max"),
];

/// On or off, where what stands unset depends on the model or the version, or
/// isn't documented.
const EITHER: &[(&str, &str)] = &[("true", "on"), ("false", "off")];

/// A limit without a default of its own.
const fn limit(to: u32, unit: &'static str) -> Bounds {
	Bounds { unset: None, from: 1, to, step: 1, unit }
}

pub(super) const TABLE: Table = Table {
	pages:           &[
		Page {
			id:       "model",
			group:    "assistant",
			aliases:  &[],
			icon:     "brain",
			docs:     "https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/choose-a-model",
			sections: &[
				Section {
					id:       "",
					settings: &[
						set("model", "model", Model),
						set("effortLevel", "effort", Choice(None, EFFORTS)),
						set(
							"autoTier",
							"auto_tier",
							Choice(None, &[
								("efficiency", "efficiency"),
								("balance", "balance"),
								("intelligence", "intelligence"),
							]),
						)
						.segmented(),
						set(
							"reasoningSummary",
							"summary",
							Choice(Some("auto"), &[
								("auto", "automatic"),
								("concise", "concise"),
								("detailed", "detailed"),
								("none", "none"),
							]),
						)
						.users(),
					],
				},
				Section {
					id:       "plan",
					settings: &[
						set("planModel", "plan_model", Model).users(),
						set("planEffortLevel", "plan_effort", Choice(None, EFFORTS)).users(),
					],
				},
			],
		},
		Page {
			id:       "behavior",
			group:    "assistant",
			aliases:  &[],
			icon:     "settings",
			docs:     "https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-config-dir-reference#user-settings-copilotsettingsjson",
			sections: &[
				Section {
					id:       "",
					settings: &[
						set("askUser", "questions", Switch(true)).users(),
						set("memory", "memory", Switch(true)).users(),
						set("continueOnAutoMode", "auto_on_limit", Switch(false)).users(),
						set("stayInAutopilot", "stay_autopilot", Switch(true)).users(),
					],
				},
				Section {
					id:       "tools",
					settings: &[
						set("toolSearch", "tool_search", Choice(None, EITHER)).users(),
						set("programmaticToolCalling", "tool_programs", Switch(false)).users(),
						set("contextManagementTools", "context_tools", Choice(None, EITHER)).users(),
						set("imageGeneration", "images", Switch(true)).users(),
						set("imageGenerationWatermark", "watermark", Switch(false)).users(),
					],
				},
				Section {
					id:       "sessions",
					settings: &[
						set("sessionManagementTools.enabled", "session_tools", Switch(false)).users(),
						set("sessionDirectoryTool", "directory_tool", Switch(false)).users(),
					],
				},
			],
		},
		Page {
			id:       "subagents",
			group:    "assistant",
			aliases:  &[],
			icon:     "workflow",
			docs:     "https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-command-reference#subagent-limits",
			sections: &[
				Section {
					id:       "",
					settings: &[
						set("subagents.agents", "agents_each", Raw).users(),
						set("subagents.maxConcurrency", "concurrency", Number(limit(32, ""))).users(),
						// No default: the documentation says 6 of at most 256, the
						// changelog of 1.0.71 4 of at most 128.
						set("subagents.maxDepth", "depth", Number(limit(128, ""))).users(),
						set("subagents.contextManagementTools", "agents_context", Choice(None, EITHER))
							.users(),
						set("subagents.disabledSubagents", "agents_off", List)
							.like("explore")
							.users(),
					],
				},
				Section {
					id:       "workflows",
					settings: &[
						set(
							"workflows.maxConcurrentRuns",
							"runs",
							Number(Bounds { unset: Some(4), from: 1, to: 16, step: 1, unit: "" }),
						)
						.users(),
						set(
							"workflows.defaultLimits.maxConcurrentSubagents",
							"run_at_once",
							Number(limit(4_096, "")),
						)
						.users(),
						set(
							"workflows.defaultLimits.maxTotalSubagents",
							"run_total",
							Number(limit(100_000, "")),
						)
						.users(),
						set(
							"workflows.defaultLimits.timeoutSeconds",
							"run_time",
							Number(limit(2_147_483, "seconds")),
						)
						.users(),
						set(
							"workflows.defaultLimits.maxAiCredits",
							"run_credits",
							Number(limit(1_000_000, "credits")),
						)
						.users(),
					],
				},
			],
		},
		Page {
			id:       "permissions",
			group:    "security",
			aliases:  &[],
			icon:     "shield",
			docs:     "https://docs.github.com/en/copilot/how-tos/copilot-cli/use-copilot-cli/allowing-tools",
			sections: &[
				Section {
					id:       "",
					settings: &[
						// Not a switch: older files say "disable" for `true`, which
						// a choice shows as it is.
						set(
							"permissions.disableBypassPermissionsMode",
							"allow_all",
							Choice(None, &[("false", "available"), ("true", "blocked")]),
						)
						.users(),
						set("assistedApprovalInstructions", "assisted", Text)
							.like("Never approve anything that touches production")
							.users(),
					],
				},
				Section {
					id:       "trust",
					settings: &[
						set("storeTokenPlaintext", "token_plain", Switch(false))
							.risks(&[("true", "token_plain")])
							.users(),
						set("allowedUrls", "urls_allowed", List)
							.like("*.github.com")
							.users(),
						set("deniedUrls", "urls_denied", List)
							.like("ads.example.com")
							.users(),
					],
				},
			],
		},
		Page {
			id:       "sandbox",
			group:    "security",
			aliases:  &["access"],
			icon:     "lock",
			docs:     "https://docs.github.com/en/copilot/how-tos/cloud-and-local-sandboxes/configuring-local-sandbox-settings#configuring-general-settings",
			sections: &[
				Section {
					id:       "",
					settings: &[
						set("sandbox.enabled", "sandbox_on", Switch(false)).users(),
						set("sandbox.allowBypass", "sandbox_leave", Switch(true)).users(),
					],
				},
				Section {
					id:       "inside",
					settings: &[
						set("sandbox.sandboxMcpServers", "inside_mcp", Switch(true))
							.risks(&[("false", "outside")])
							.users(),
						set("sandbox.sandboxLspServers", "inside_lsp", Switch(true))
							.risks(&[("false", "outside")])
							.users(),
						set("sandbox.sandboxExtensions", "inside_extensions", Switch(true))
							.risks(&[("false", "outside")])
							.users(),
						set("sandbox.computerUseBypass", "computer_outside", Switch(false))
							.risks(&[("true", "computer")])
							.users(),
					],
				},
				Section {
					id:       "credentials",
					settings: &[
						set("sandbox.auth.git", "auth_git", Switch(true)).users(),
						set("sandbox.auth.gh", "auth_gh", Switch(true)).users(),
						set("sandbox.userPolicy.seatbelt.keychainAccess", "keychain", Switch(false))
							.risks(&[("true", "keychain")])
							.users(),
						set("sandbox.credentials.envVars", "masked", Raw).users(),
					],
				},
				Section {
					id:       "files",
					settings: &[
						set("sandbox.addCurrentWorkingDirectory", "project_folder", Switch(true)).users(),
						set("sandbox.allowDevToolAccess", "dev_tools", Switch(true)).users(),
						set("sandbox.userPolicy.filesystem.readwritePaths", "paths_write", List)
							.like("~/.cache/build")
							.users(),
						set("sandbox.userPolicy.filesystem.readonlyPaths", "paths_read", List)
							.like("~/notes")
							.users(),
						set("sandbox.userPolicy.filesystem.deniedPaths", "paths_denied", List)
							.like("~/.config/secrets")
							.users(),
					],
				},
				Section {
					id:       "network",
					settings: &[
						set("sandbox.userPolicy.network.allowOutbound", "sandbox_network", Switch(true))
							.users(),
						// Off by default in the documentation, on in what 1.0.129
						// says of itself.
						set(
							"sandbox.userPolicy.network.allowLocalNetwork",
							"localhost",
							Choice(None, EITHER),
						)
						.users(),
						set("sandbox.userPolicy.network.proxy.url", "sandbox_proxy", Code)
							.like("http://proxy.example.com:8080")
							.users(),
						set("sandbox.userPolicy.network.allowedHosts", "hosts_allowed", List)
							.like("*.example.com")
							.users(),
						set("sandbox.userPolicy.network.blockedHosts", "hosts_blocked", List)
							.like("ads.example.com")
							.users(),
						set("sandbox.userPolicy.network.extraCaCertificates", "certificates", List)
							.like("/etc/ssl/company-ca.pem")
							.users(),
					],
				},
			],
		},
		Page {
			id:       "capabilities",
			group:    "capabilities",
			aliases:  &[],
			icon:     "extension",
			docs:     "https://docs.github.com/en/copilot/how-tos/copilot-cli/customize-copilot/overview",
			sections: &[
				Section {
					id:       "plugins",
					settings: &[
						set("extraKnownMarketplaces", "marketplaces", Raw),
						set("enabledPlugins.*", "plugins", Switch(false)).like("formatter@my-market"),
					],
				},
				Section {
					id:       "",
					settings: &[
						set("disabledSkills", "skills_off", List)
							.like("deploy")
							.users(),
						set("skillDirectories", "skill_folders", List)
							.like("~/notes/skills")
							.users(),
						set("ignoredSkillsLocations", "skills_ignored", List)
							.like("~/.agents/skills")
							.users(),
					],
				},
				Section {
					id:       "agents",
					settings: &[
						set("customAgents.defaultLocalOnly", "local_agents", Switch(false)).users()
					],
				},
				Section {
					id:       "hooks",
					settings: &[
						set("disableAllHooks", "hooks_on", Unless("true")).risks(&[("false", "hooks")]),
						set("hooks", "hooks", Raw),
					],
				},
			],
		},
		Page {
			id:       "system",
			group:    "system",
			aliases:  &["maintenance"],
			icon:     "terminal",
			docs:     "https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-config-dir-reference#user-settings-copilotsettingsjson",
			sections: &[
				Section {
					id:       "git",
					settings: &[set("includeCoAuthoredBy", "credit", Switch(true))],
				},
				Section {
					id:       "shell",
					settings: &[
						set("bashEnv", "bash_env", Switch(false)).users(),
						set("env.*", "env", Code)
							.like("NODE_ENV=development")
							.users(),
					],
				},
				Section {
					id:       "network",
					settings: &[set("proxyUrl", "proxy", Code)
						.like("http://127.0.0.1:7890")
						.users()],
				},
				Section {
					id:       "sharing",
					settings: &[set("remoteExport", "sync", Switch(true)).users()],
				},
				Section {
					id:       "maintenance",
					settings: &[
						set("experimental", "experimental", Switch(false)).users(),
						set(
							"logLevel",
							"log_level",
							Choice(None, &[
								("none", "log_none"),
								("error", "log_error"),
								("warning", "log_warning"),
								("info", "log_info"),
								("debug", "log_debug"),
								("all", "log_all"),
							]),
						)
						.users(),
					],
				},
				Section {
					id:       "telemetry",
					settings: &[
						set("telemetry.capture.prompts", "otel_prompts", Choice(None, EITHER)).users(),
						set("telemetry.capture.responses", "otel_responses", Choice(None, EITHER)).users(),
						set("telemetry.capture.toolArguments", "otel_calls", Choice(None, EITHER)).users(),
						set("telemetry.capture.toolOutput", "otel_results", Choice(None, EITHER)).users(),
						set("telemetry.capture.identity", "otel_identity", Switch(false)).users(),
					],
				},
			],
		},
	],
	mcp_group:       "capabilities",
	mcp_settings:    MCP,
	instructions_on: "",
	scope_notes:     &[(Scope::Project, "repo_subset"), (Scope::Local, "repo_subset")],
	updates:         UPDATES,
	older:           &[
		("include_coauthor", "includeCoAuthoredBy"),
		("reasoning_effort", "effortLevel"),
		("sub_agents", "subagents"),
	],
};

const MCP: &[Setting] = &[
	set("enableAllGithubMcpTools", "github_all", Switch(false)).users(),
	set("githubMcpToolsets", "github_sets", List)
		.like("projects")
		.users(),
	set("disabledMcpServers", "servers_off", List)
		.like("github-mcp-server")
		.users(),
	set("enabledMcpServers", "servers_on", List)
		.like("computer-use")
		.users(),
];

const UPDATES: &[Setting] = &[
	set("autoUpdate", "auto_update", Switch(true)).users(),
	// Unset is not quite stable: a prerelease stays on its channel.
	set(
		"autoUpdatesChannel",
		"channel",
		Choice(None, &[("stable", "stable"), ("prerelease", "prerelease")]),
	)
	.users(),
];
