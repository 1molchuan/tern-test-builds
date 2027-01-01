//! Mistral Vibe's settings (`config.toml`, 3.2.9 and the documentation of
//! 2026-12-30), on pages after its `/config` screen's; what it has under
//! *Tools & MCP* is on two of them.
//!
//! Left out, as a chat in Tern doesn't go by them: `auto_worktree` (needs a
//! client that says it does worktrees), `worktree_limit` (Vibe's desktop app
//! clears them away), `enable_pr_monitoring` (nothing of it is sent),
//! `max_goal_token_budget` (there is no `/goal`), and what only the terminal
//! draws, rings or listens to (its Interface and Voice pages). `sandbox` and
//! `experimental_enable_registry_skills` are experiments not known to work
//! here.
//!
//! `enable_update_checks` is no chat's either, but Tern goes by it before it
//! updates Vibe.
//!
//! Left out, as they can keep new chats from opening: `enabled_agents` and
//! `disabled_agents` (without the default policy Vibe refuses to start; the
//! switch for Auto Approve does what they are mostly for),
//! `enable_builtin_models` (off with no other model), `strict_config`, and
//! `max_timeout_seconds` of a shell without its `default_timeout`.
//!
//! Left to the file: `allowlist`, `sensitive_file_patterns` and the file
//! tools' `sensitive_patterns`, where a first entry replaces a whole list that
//! guards `.env` files, and `client_key_passphrase`, a secret. Hooks are in a
//! `hooks.toml` beside it. A default thinking level is a field of an entry of
//! `models`, which is a list.

use stencil_acp::config::Scope;

use super::schema::{
	Kind::{Choice, Code, List, Model, Number, Open, Raw, Switch},
	Names, Number as Bounds, Page, Section, Setting, Table, set,
};

/// On or off, where a project may only say off.
const EITHER: &[(&str, &str)] = &[("true", "on"), ("false", "off")];

/// The tools with a permission of their own. Asking the user a question needs
/// none, and searching goes through the shell.
const TOOLS: &[&str] = if cfg!(windows) {
	&[
		"git_bash",
		"powershell",
		"edit",
		"write_file",
		"read_file",
		"web_fetch",
		"web_search",
		"skill",
		"todo",
	]
} else {
	&["bash", "edit", "write_file", "read_file", "web_fetch", "web_search", "skill", "todo"]
};

/// Up to an hour in minutes, told in seconds.
const fn seconds(unset: u32, from: u32) -> Bounds {
	Bounds { unset: Some(unset), from, to: 3_600, step: 60, unit: "seconds" }
}

/// How many subagents: Vibe has no upper bound.
const SUBAGENTS: Bounds = Bounds { unset: Some(32), from: 1, to: 100, step: 1, unit: "" };

/// The most tokens of an answer; 0 for no cap.
const CAP: Bounds =
	Bounds { unset: Some(0), from: 0, to: 1_000_000, step: 1, unit: "tokens" };

pub(super) const TABLE: Table = Table {
	pages:           &[
		Page {
			id:       "models",
			group:    "agent",
			aliases:  &[],
			icon:     "brain",
			docs:     "https://docs.mistral.ai/vibe/code/cli/configuration#providers-and-models",
			sections: &[
				Section {
					id:       "",
					settings: &[
						set("active_model", "model", Model),
						set("enable_model_catalog", "catalog", Switch(true)),
						set("models", "models", Raw),
						set("providers", "providers", Raw),
						set("allowed_models", "allowed_models", List).like("mistral-large-*"),
					],
				},
				Section {
					id:       "compaction",
					settings: &[
						// 0 is refused, and no chat opens then.
						set(
							"auto_compact_threshold",
							"compact_at",
							Number(Bounds {
								unset: None,
								from:  1_000,
								to:    10_000_000,
								step:  1_000,
								unit:  "tokens",
							}),
						),
						set("compaction_model", "compaction_model", Raw),
					],
				},
				Section {
					id:       "helpers",
					settings: &[
						set("utility_models.title", "title_model", Model),
						set("utility_models.smart_approve", "approve_model", Model),
						set("vision_model", "vision_model", Raw),
					],
				},
			],
		},
		Page {
			id:       "agents",
			group:    "agent",
			aliases:  &["git"],
			icon:     "workflow",
			docs:     "https://docs.mistral.ai/vibe/code/cli/agents",
			sections: &[
				Section {
					id:       "",
					settings: &[
						set("default_agent", "agent", Open(&[("default", "agent_default")])),
						set("agent_paths", "agent_folders", List).like("/srv/shared/agents"),
					],
				},
				Section {
					id:       "subagents",
					settings: &[
						set("enable_subagents", "subagents_on", Switch(true)),
						set("max_concurrent_subagents", "running", Number(SUBAGENTS)),
						set("max_subagents", "alive", Number(SUBAGENTS)),
					],
				},
				Section {
					id:       "background",
					settings: &[
						set("enable_background_processes", "processes", Switch(true)),
						set("keep_awake", "awake", Switch(false)),
					],
				},
				Section {
					id:       "git",
					settings: &[
						set("include_commit_signature", "credit", Switch(true)),
						set("include_project_context", "context", Switch(true)),
					],
				},
			],
		},
		Page {
			id:       "permissions",
			group:    "safety",
			aliases:  &[],
			icon:     "shield",
			docs:
				"https://docs.mistral.ai/vibe/code/safety-approvals-permissions#approval-policies",
			sections: &[
				Section {
					id:       "",
					settings: &[
						// Mistral's experiments may give an account another default.
						set(
							"default_approval_policy",
							"policy",
							Choice(None, &[
								("ask", "policy_ask"),
								("accept-edits", "policy_edits"),
								("smart-approve", "policy_smart"),
								("auto-approve", "policy_auto"),
							]),
						)
						.cards()
						.tones(&[
							("ask", "ok"),
							("accept-edits", "ok"),
							("smart-approve", "accent"),
							("auto-approve", "bad"),
						])
						.metas(&[
							("ask", "ask every call"),
							("accept-edits", "edits auto"),
							("smart-approve", "auto classify"),
							("auto-approve", "no prompts"),
						])
						.risks(&[("auto-approve", "unasked")]),
						set(
							"outside_workdir",
							"outside",
							Choice(Some("ask"), &[("ask", "ask"), ("deny", "deny")]),
						),
						set(
							"approval_timeout_seconds",
							"timeout",
							Number(Bounds {
								unset: None,
								from:  0,
								to:    86_400,
								step:  1,
								unit:  "seconds",
							}),
						),
					],
				},
				Section {
					id:       "auto",
					settings: &[
						set("enable_auto_approve", "offer_auto", Switch(true)),
						set("bypass_tool_permissions", "bypass", Switch(false))
							.risks(&[("true", "unasked")]),
					],
				},
			],
		},
		Page {
			id:       "tools",
			group:    "safety",
			aliases:  &[],
			icon:     "terminal",
			docs:
				"https://docs.mistral.ai/vibe/code/safety-approvals-permissions#per-tool-permissions",
			sections: &[
				Section {
					id:       "",
					settings: &[set(
						"tools.*.permission",
						"permission",
						Choice(None, &[("always", "allow"), ("ask", "ask"), ("never", "deny")]),
					)
					.segmented()
					.tones(&[("always", "ok"), ("ask", "warn"), ("never", "bad")])
					.each(Names::Known(TOOLS))
					.risks(&[("always", "tool")])],
				},
				Section {
					id:       "commands",
					settings: &[
						// Above 300 it takes a maximum too, or no chat opens.
						set(
							"tools.bash.default_timeout",
							"command_time",
							Number(Bounds {
								unset: None,
								from:  1,
								to:    300,
								step:  1,
								unit:  "seconds",
							}),
						)
						.unless("tools.bash.max_timeout_seconds", "command_time"),
						set("tools.bash.allowlist_extra", "commands_allowed", List).like("npm test"),
						set("tools.bash.denylist", "commands_denied", List).like("rm -rf"),
						set("tools.bash.sensitive_patterns", "commands_asked", List)
							.like("docker")
							.seed("sudo"),
					],
				},
				Section {
					id:       "web",
					settings: &[
						set(
							"tools.web_fetch.source",
							"fetch",
							Choice(None, &[
								("auto", "fetch_auto"),
								("local", "fetch_local"),
								("connector", "fetch_connector"),
								("off", "fetch_off"),
							]),
						)
						.held(&["auto", "local", "connector"]),
						set("tools.web_fetch.allow_loopback", "loopback", Switch(false))
							.users()
							.risks(&[("true", "loopback")]),
						set("tools.web_fetch.denied_domains", "sites_denied", List)
							.like("ads.example.com"),
						set("tools.web_fetch.allowed_domains", "sites_allowed", List)
							.like("**.example.com"),
						set("tools.web_fetch.private_hosts", "hosts_private", List)
							.like("wiki.internal.example.com")
							.users(),
					],
				},
				Section {
					id:       "",
					settings: &[
						set("disabled_tools", "tools_off", List).like("web_search"),
						set("enabled_tools", "tools_only", List).like("read_file"),
					],
				},
			],
		},
		Page {
			id:       "extensions",
			group:    "capabilities",
			aliases:  &[],
			icon:     "extension",
			docs:     "https://docs.mistral.ai/vibe/code/cli/skills#enable-disable-or-filter-skills",
			sections: &[Section {
				id:       "",
				settings: &[
					set("disabled_skills", "skills_off", List).like("deploy-*"),
					set("enabled_skills", "skills_only", List).like("review"),
					set("skill_paths", "skill_folders", List).like("~/shared/skills"),
					set("disabled_plugins", "plugins_off", List).like("my-plugin"),
					set("enabled_plugins", "plugins_on", List).like("my-plugin"),
				],
			}],
		},
		Page {
			id:       "network",
			group:    "system",
			aliases:  &[],
			icon:     "globe",
			docs:
				"https://docs.mistral.ai/vibe/code/cli/configuration#corporate-certificate-authorities",
			sections: &[
				Section {
					id:       "certificates",
					settings: &[
						set("enable_system_trust_store", "trust", Switch(true)),
						set("client_cert", "certificate", Code).like("~/certs/vibe.pem"),
						set("client_key", "certificate_key", Code).like("~/certs/vibe.key"),
					],
				},
				Section {
					id:       "requests",
					settings: &[
						set("api_timeout", "wait", Number(seconds(720, 60))),
						set("api_retry_max_elapsed_time", "retry", Number(seconds(300, 0))),
						set("api_stream_idle_timeout", "silence", Number(seconds(300, 0))),
					],
				},
			],
		},
		Page {
			id:       "privacy",
			group:    "system",
			aliases:  &["advanced"],
			icon:     "lock",
			docs:
				"https://docs.mistral.ai/vibe/code/cli/configuration#update-and-telemetry-settings",
			sections: &[
				Section {
					id:       "",
					settings: &[
						set("enable_telemetry", "telemetry", Choice(None, EITHER)).held(&["true"]),
						set("experiments.enable", "experiments", Switch(true)).users(),
					],
				},
				Section {
					id:       "sessions",
					settings: &[
						set("session_logging.enabled", "saved", Switch(true)),
						set("session_logging.generate_titles", "titles", Switch(true)),
						set("session_logging.save_dir", "saved_in", Code).like("~/.vibe/logs/session"),
						set(
							"log_level",
							"log",
							Choice(Some("WARNING"), &[
								("DEBUG", "debug"),
								("INFO", "info"),
								("WARNING", "warning"),
								("ERROR", "error"),
								("CRITICAL", "critical"),
							]),
						),
					],
				},
				Section {
					id:       "traces",
					settings: &[
						set("enable_otel", "traces", Switch(false))
							.users()
							.risks(&[("true", "traces")]),
						set(
							"otel_redaction",
							"redaction",
							Choice(Some("default"), &[
								("default", "redact_values"),
								("strict", "redact_all"),
								("none", "redact_nothing"),
							]),
						)
						.users()
						.risks(&[("none", "unredacted")]),
						set("otel_endpoint", "collector", Code)
							.like("https://collector.example.com")
							.users(),
					],
				},
				Section {
					id:       "advanced",
					settings: &[
						set("system_prompt_id", "prompt", Open(&[("cli", "prompt_own")])),
						set("agent_max_output_tokens", "answer_cap", Number(CAP)),
						set("compaction_max_output_tokens", "summary_cap", Number(CAP)),
						set(
							"output_limit_retries",
							"cut_off",
							Number(Bounds { unset: Some(6), from: 0, to: 20, step: 1, unit: "" }),
						),
					],
				},
			],
		},
	],
	mcp_group:       "capabilities",
	mcp_settings:    MCP,
	instructions_on: "",
	scope_notes:     &[(Scope::Project, "trusted_folder")],
	updates:         UPDATES,
	older:           &[],
};

const MCP: &[Setting] = &[
	set("enable_mcp", "mcp_on", Switch(true)),
	set("enable_connectors", "connectors_on", Switch(true)),
	set("connectors", "connectors", Raw),
];

const UPDATES: &[Setting] = &[set("enable_update_checks", "updates", Switch(true)).users()];
